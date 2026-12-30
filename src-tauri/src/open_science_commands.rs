use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use insar_agent::session::StoreAccess;
use insar_core::ProxyPolicy;
use insar_provider::network_proxy::blocking_builder_with_proxy;
use insar_provider::open_science::{
    resolve_open_science_files, search_open_science, validate_public_https_url,
    OpenScienceClientConfig, OpenScienceError, OpenScienceFilesRequest, OpenScienceFilesResponse,
    OpenScienceSearchRequest, OpenScienceSearchResponse,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{Manager, State, WebviewWindow};

use crate::agent::{agent_error, AgentHostState};
use crate::application::ApplicationServiceState;
use crate::commands::validate_application_window;
use crate::error::ShellError;

const DOWNLOAD_USER_AGENT: &str = concat!("EOStage/", env!("CARGO_PKG_VERSION"));
const MAX_DOWNLOAD_REDIRECT_HOPS: usize = 5;
const MAX_OPEN_SCIENCE_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB
const DEFAULT_OPEN_SCIENCE_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_FILENAME_BYTES: usize = 180;
const MAX_COLLISION_ATTEMPTS: u32 = 10_000;
static PARTIAL_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenScienceDownloadFileRequest {
    pub download_url: String,
    pub filename: String,
    #[serde(default)]
    pub checksum: Option<String>,
    #[serde(default)]
    pub expected_size_bytes: Option<u64>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub dataset_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenScienceDownloadFileResult {
    pub workspace_id: String,
    pub saved_path: String,
    pub relative_path: String,
    pub filename: String,
    pub bytes_written: u64,
    pub checksum_status: String,
    pub computed_sha256: String,
    pub computed_md5: Option<String>,
    pub expected_checksum: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExpectedChecksum {
    Sha256(String),
    Md5(String),
}

fn open_science_err(
    code: &'static str,
    key: &'static str,
    detail: impl Into<String>,
) -> ShellError {
    let mut err = ShellError::with_code(code, key);
    err.context = Some(detail.into());
    err
}

/// Self-contained RFC 1321 streaming MD5 implementation so Open Science
/// repository checksums (`md5:<32hex>`) are verified without adding crate deps.
struct Md5Hasher {
    state: [u32; 4],
    total_len: u64,
    buffer: [u8; 64],
    buffer_len: usize,
}

impl Md5Hasher {
    fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
            total_len: 0,
            buffer: [0u8; 64],
            buffer_len: 0,
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        self.total_len = self.total_len.wrapping_add(input.len() as u64);
        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(input.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&input[..take]);
            self.buffer_len += take;
            input = &input[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
        while input.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&input[..64]);
            self.compress(&block);
            input = &input[64..];
        }
        if !input.is_empty() {
            self.buffer[..input.len()].copy_from_slice(input);
            self.buffer_len = input.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        let pad_len = if self.buffer_len <= 56 {
            56 - self.buffer_len
        } else {
            120 - self.buffer_len
        };
        let zeros = [0u8; 64];
        let mut rem = pad_len;
        while rem > 0 {
            let n = rem.min(64);
            self.update(&zeros[..n]);
            rem -= n;
        }
        self.update(&bit_len.to_le_bytes());

        let mut digest = [0u8; 16];
        for (i, word) in self.state.iter().enumerate() {
            digest[i * 4..(i + 1) * 4].copy_from_slice(&word.to_le_bytes());
        }
        let mut out = String::with_capacity(32);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        const K: [u32; 64] = [
            0xd76a_a478,
            0xe8c7_b756,
            0x2420_70db,
            0xc1bd_ceee,
            0xf57c_0faf,
            0x4787_c62a,
            0xa830_4613,
            0xfd46_9501,
            0x6980_98d8,
            0x8b44_f7af,
            0xffff_5bb1,
            0x895c_d7be,
            0x6b90_1122,
            0xfd98_7193,
            0xa679_438e,
            0x49b4_0821,
            0xf61e_2562,
            0xc040_b340,
            0x265e_5a51,
            0xe9b6_c7aa,
            0xd62f_105d,
            0x0244_1453,
            0xd8a1_e681,
            0xe7d3_fbc8,
            0x21e1_cde6,
            0xc337_07d6,
            0xf4d5_0d87,
            0x455a_14ed,
            0xa9e3_e905,
            0xfcef_a3f8,
            0x676f_02d9,
            0x8d2a_4c8a,
            0xfffa_3942,
            0x8771_f681,
            0x6d9d_6122,
            0xfde5_380c,
            0xa4be_ea44,
            0x4bde_cfa9,
            0xf6bb_4b60,
            0xbebf_bc70,
            0x289b_7ec6,
            0xeaa1_27fa,
            0xd4ef_3085,
            0x0488_1d05,
            0xd9d4_d039,
            0xe6db_99e5,
            0x1fa2_7cf8,
            0xc4ac_5665,
            0xf429_2244,
            0x432a_ff97,
            0xab94_23a7,
            0xfc93_a039,
            0x655b_59c3,
            0x8f0c_cc92,
            0xffef_f47d,
            0x8584_5dd1,
            0x6fa8_7e4f,
            0xfe2c_e6e0,
            0xa301_4314,
            0x4e08_11a1,
            0xf753_7e82,
            0xbd3a_f235,
            0x2ad7_d2bb,
            0xeb86_d391,
        ];
        let mut m = [0u32; 16];
        for (i, &chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            m[i] = u32::from_le_bytes(chunk);
        }
        let [mut a, mut b, mut c, mut d] = self.state;
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
    }
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn sanitize_open_science_filename(raw: &str) -> Result<String, ShellError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(|c| c.is_control() || c == '\0')
    {
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_FILENAME",
            "open_science.invalid_request",
            format!("unsafe or invalid download filename: '{raw}'"),
        ));
    }
    let sanitized: String = trimmed
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = sanitized.trim_end_matches(['.', ' ']).trim();
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.len() > MAX_FILENAME_BYTES
        || is_windows_reserved_device_name(cleaned)
    {
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_FILENAME",
            "open_science.invalid_request",
            format!("filename rejected after sanitization: '{raw}'"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn parse_expected_checksum(raw: Option<&str>) -> Result<Option<ExpectedChecksum>, ShellError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let lower = trimmed.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix("sha256:") {
        let hex = hex.trim();
        if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(Some(ExpectedChecksum::Sha256(hex.to_owned())));
        }
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_CHECKSUM",
            "open_science.invalid_request",
            format!("malformed sha256 checksum '{trimmed}'"),
        ));
    }
    if let Some(hex) = lower.strip_prefix("md5:") {
        let hex = hex.trim();
        if hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(Some(ExpectedChecksum::Md5(hex.to_owned())));
        }
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_CHECKSUM",
            "open_science.invalid_request",
            format!("malformed md5 checksum '{trimmed}'"),
        ));
    }
    if lower.len() == 64 && lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(Some(ExpectedChecksum::Sha256(lower)));
    }
    if lower.len() == 32 && lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(Some(ExpectedChecksum::Md5(lower)));
    }
    Err(open_science_err(
        "OPEN_SCIENCE_INVALID_CHECKSUM",
        "open_science.invalid_request",
        format!("unsupported checksum format '{trimmed}'"),
    ))
}

fn is_public_ip(ip: IpAddr) -> bool {
    insar_provider::declarative_catalog::security::is_public_ip(ip)
}

fn is_tun_fake_ip(ip: IpAddr) -> bool {
    insar_provider::declarative_catalog::security::is_tun_fake_ip(ip)
}

fn validate_resolved_addrs_for_hop(
    url: &reqwest::Url,
    host: &str,
    resolved: &[SocketAddr],
) -> Result<(), ShellError> {
    if resolved.is_empty() {
        return Err(open_science_err(
            "OPEN_SCIENCE_UPSTREAM_ERROR",
            "open_science.upstream_error",
            format!("DNS resolution returned no addresses for '{host}'"),
        ));
    }
    let is_literal_ip = host.parse::<IpAddr>().is_ok();
    let allow_tun_fake_ip = !is_literal_ip && url.scheme() == "https";
    for addr in resolved {
        if !(is_public_ip(addr.ip()) || (allow_tun_fake_ip && is_tun_fake_ip(addr.ip()))) {
            return Err(open_science_err(
                "OPEN_SCIENCE_BLOCKED_URL",
                "open_science.blocked_url",
                format!(
                    "resolved IP '{}' for host '{host}' is not publicly routable",
                    addr.ip()
                ),
            ));
        }
    }
    Ok(())
}

fn is_loopback_url(url: &reqwest::Url) -> bool {
    let Some(raw_host) = url.host_str() else {
        return false;
    };
    let trimmed = raw_host.trim_end_matches('.');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if let Ok(ip) = stripped.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback(),
            IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
        };
    }
    false
}

fn validate_download_hop_url(
    raw: &str,
    initial_is_loopback: bool,
    allow_loopback: bool,
) -> Result<reqwest::Url, ShellError> {
    if allow_loopback {
        let parsed = reqwest::Url::parse(raw.trim()).map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_BLOCKED_URL",
                "open_science.blocked_url",
                format!("malformed URL '{raw}': {err}"),
            )
        })?;
        if is_loopback_url(&parsed) {
            if !initial_is_loopback {
                return Err(open_science_err(
                    "OPEN_SCIENCE_BLOCKED_URL",
                    "open_science.blocked_url",
                    "redirect from public host to loopback host is blocked",
                ));
            }
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(open_science_err(
                    "OPEN_SCIENCE_BLOCKED_URL",
                    "open_science.blocked_url",
                    format!("disallowed scheme '{}'", parsed.scheme()),
                ));
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(open_science_err(
                    "OPEN_SCIENCE_BLOCKED_URL",
                    "open_science.blocked_url",
                    "URLs with embedded credentials are not permitted",
                ));
            }
            return Ok(parsed);
        }
    }
    validate_public_https_url(raw).map_err(map_open_science_error)
}

fn ensure_confined_download_dir(workspace_root: &Path) -> Result<PathBuf, ShellError> {
    let root_meta = fs::symlink_metadata(workspace_root).map_err(|err| {
        open_science_err(
            "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
            "open_science.invalid_request",
            format!("workspace root unavailable: {err}"),
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(open_science_err(
            "OPEN_SCIENCE_SYMLINK_REJECTED",
            "open_science.invalid_request",
            "workspace root must be a real non-symlink directory",
        ));
    }
    let root_canon = fs::canonicalize(workspace_root).map_err(|err| {
        open_science_err(
            "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
            "open_science.invalid_request",
            format!("failed to canonicalize workspace root: {err}"),
        )
    })?;

    let mut cursor = root_canon.clone();
    for seg in ["downloads", "open_science"] {
        cursor.push(seg);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(open_science_err(
                        "OPEN_SCIENCE_SYMLINK_REJECTED",
                        "open_science.invalid_request",
                        format!("download path segment '{seg}' must not be a symlink"),
                    ));
                }
                if !meta.is_dir() {
                    return Err(open_science_err(
                        "OPEN_SCIENCE_IO_ERROR",
                        "open_science.invalid_request",
                        format!("download path segment '{seg}' exists and is not a directory"),
                    ));
                }
            }
            Err(_) => {
                fs::create_dir(&cursor).map_err(|err| {
                    open_science_err(
                        "OPEN_SCIENCE_IO_ERROR",
                        "open_science.invalid_request",
                        format!("failed to create download directory '{seg}': {err}"),
                    )
                })?;
            }
        }
    }
    let dest_dir_canon = fs::canonicalize(&cursor).map_err(|err| {
        open_science_err(
            "OPEN_SCIENCE_IO_ERROR",
            "open_science.invalid_request",
            format!("failed to canonicalize download directory: {err}"),
        )
    })?;
    if !dest_dir_canon.starts_with(&root_canon) {
        return Err(open_science_err(
            "OPEN_SCIENCE_SYMLINK_REJECTED",
            "open_science.invalid_request",
            "download directory escapes workspace root",
        ));
    }
    Ok(dest_dir_canon)
}

#[derive(Debug, Clone)]
struct DownloadLimits {
    max_bytes: u64,
    idle_timeout: Duration,
    allow_loopback: bool,
}

impl Default for DownloadLimits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_OPEN_SCIENCE_DOWNLOAD_BYTES,
            idle_timeout: DEFAULT_OPEN_SCIENCE_IDLE_TIMEOUT,
            allow_loopback: false,
        }
    }
}

const OPEN_SCIENCE_TRUSTED_PROXY_HOSTS: &[&str] = &[
    "zenodo.org",
    "figshare.com",
    "osf.io",
    "pangaea.de",
    "datadryad.org",
    "dataverse.harvard.edu",
    "ess-dive.lbl.gov",
];

const OPEN_SCIENCE_TRUSTED_STORAGE_SUFFIXES: &[&str] =
    &["cloudfront.net", "digitaloceanspaces.com"];

fn host_matches_domain_or_subdomain(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len() + 1
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn host_is_strict_subdomain(host: &str, suffix: &str) -> bool {
    host.len() > suffix.len() + 1
        && host.ends_with(suffix)
        && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
}

fn is_valid_aws_region_label(label: &str) -> bool {
    !label.is_empty()
        && label.contains('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && label
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && label
            .bytes()
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Strictly match public AWS S3 object storage endpoints while excluding VPC
/// interface endpoints (`.vpce.`) and arbitrary EC2/ELB/API hosts under `amazonaws.com`.
fn is_trusted_aws_s3_host(host: &str) -> bool {
    if host.contains(".vpce.") {
        return false;
    }
    let Some(prefix) = host.strip_suffix(".amazonaws.com") else {
        return false;
    };
    if prefix.is_empty() {
        return false;
    }
    let labels: Vec<&str> = prefix.split('.').collect();
    if labels.iter().any(|l| l.is_empty()) {
        return false;
    }
    match labels.as_slice() {
        ["s3"] | ["s3-accelerate"] => true,
        [.., "s3"] | [.., "s3-accelerate"] => labels.len() >= 2,
        ["s3", region] => is_valid_aws_region_label(region),
        [.., "s3", region] => labels.len() >= 3 && is_valid_aws_region_label(region),
        [.., s3_region] => s3_region
            .strip_prefix("s3-")
            .is_some_and(is_valid_aws_region_label),
        [] => false,
    }
}

fn is_trusted_open_science_proxy_host(url: &reqwest::Url) -> bool {
    if url.scheme() != "https" || url.port_or_known_default() != Some(443) {
        return false;
    }
    let Some(raw_host) = url.host_str() else {
        return false;
    };
    let host = raw_host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.parse::<IpAddr>().is_ok() {
        return false;
    }
    OPEN_SCIENCE_TRUSTED_PROXY_HOSTS
        .iter()
        .any(|domain| host_matches_domain_or_subdomain(&host, domain))
        || is_trusted_aws_s3_host(&host)
        || OPEN_SCIENCE_TRUSTED_STORAGE_SUFFIXES
            .iter()
            .any(|suffix| host_is_strict_subdomain(&host, suffix))
}

fn build_hop_client(
    url: &reqwest::Url,
    proxy_policy: ProxyPolicy,
    idle_timeout: Duration,
    allow_loopback: bool,
) -> Result<
    (
        reqwest::blocking::Client,
        Option<insar_download::IpPinnedConnectProxyGuard>,
    ),
    ShellError,
> {
    build_hop_client_with_resolvers(
        url,
        proxy_policy,
        idle_timeout,
        allow_loopback,
        &crate::app_update::resolve_effective_system_proxy_url,
        &|host, port| (host, port).to_socket_addrs().map(|it| it.collect()),
    )
}

type SystemProxyLookupFn = dyn Fn(&str, &str, u16) -> Result<Option<String>, String>;
type DnsLookupFn = dyn Fn(&str, u16) -> std::io::Result<Vec<SocketAddr>>;

fn build_hop_client_with_resolvers(
    url: &reqwest::Url,
    proxy_policy: ProxyPolicy,
    idle_timeout: Duration,
    allow_loopback: bool,
    system_proxy_lookup: &SystemProxyLookupFn,
    dns_lookup: &DnsLookupFn,
) -> Result<
    (
        reqwest::blocking::Client,
        Option<insar_download::IpPinnedConnectProxyGuard>,
    ),
    ShellError,
> {
    // Explicitly set `.timeout(idle_timeout)` on `reqwest::blocking::Client::builder()`
    // (which in reqwest 0.12 applies to `send()` and each individual `Response::read()` call,
    // overriding the default 30s timeout that would otherwise undercut our 45s `idle_timeout`
    // or stall fast unit-test reader threads).
    let builder = reqwest::blocking::Client::builder()
        .timeout(idle_timeout)
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT.min(idle_timeout.max(Duration::from_secs(1))))
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(DOWNLOAD_USER_AGENT);

    if !allow_loopback {
        let raw_host = url.host_str().ok_or_else(|| {
            open_science_err(
                "OPEN_SCIENCE_BLOCKED_URL",
                "open_science.blocked_url",
                "URL missing host",
            )
        })?;
        // Strip brackets for IPv6 literals so DNS lookup and `resolve_to_addrs`
        // handle both domain names and IPv6 literals cleanly.
        let host = raw_host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(raw_host);
        let port = url.port_or_known_default().unwrap_or(443);

        // Resolve active proxy uniformly across Direct, Manual, and OS System proxy
        // (including Windows Registry / macOS SCDynamicStore, never silently falling back
        // to an unpinned reqwest system proxy).
        let active_proxy: Option<String> = match proxy_policy {
            ProxyPolicy::Direct => None,
            ProxyPolicy::Manual(manual) => Some(manual.url().to_owned()),
            ProxyPolicy::System => {
                system_proxy_lookup(url.scheme(), host, port).map_err(|err| {
                    open_science_err(
                        "OPEN_SCIENCE_BLOCKED_URL",
                        "open_science.blocked_url",
                        format!("invalid system proxy configuration: {err}"),
                    )
                })?
            }
        };

        if let Some(upstream_proxy) = active_proxy {
            // Tier 1 (trusted open-science & S3/CDN HTTPS:443 hosts):
            // Skip local DNS and IpPinnedConnectProxyGuard, sending domain CONNECT
            // directly to the upstream proxy so ISP/GFW DNS poisoning (sinkhole IPs or
            // loopback/0.0.0.0), TUN Fake-IP, proxy-only networks, and LAN/https proxies
            // cannot stall or break official science downloads.
            if is_trusted_open_science_proxy_host(url) {
                let proxy = reqwest::Proxy::all(&upstream_proxy).map_err(|err| {
                    open_science_err(
                        "OPEN_SCIENCE_BLOCKED_URL",
                        "open_science.blocked_url",
                        format!("invalid proxy URL: {err}"),
                    )
                })?;
                let client = builder.no_proxy().proxy(proxy).build().map_err(|err| {
                    open_science_err(
                        "OPEN_SCIENCE_UPSTREAM_ERROR",
                        "open_science.upstream_error",
                        format!("failed to build download HTTP client: {err}"),
                    )
                })?;
                return Ok((client, None));
            }

            // Tier 2 (non-allowlisted third-party hosts under an active proxy):
            // Require local DNS to resolve strictly to pure public non-TUN IPs and
            // enforce IP pinning via `IpPinnedConnectProxyGuard`, failing closed with
            // `OPEN_SCIENCE_BLOCKED_URL` on DNS failure, non-public/TUN IPs, or unpinnable proxy.
            let addrs = dns_lookup(host, port).map_err(|err| {
                open_science_err(
                    "OPEN_SCIENCE_BLOCKED_URL",
                    "open_science.blocked_url",
                    format!(
                        "DNS resolution failed for non-allowlisted proxied host '{host}': {err}"
                    ),
                )
            })?;
            if addrs.is_empty() || addrs.iter().any(|a| !is_public_ip(a.ip())) {
                return Err(open_science_err(
                    "OPEN_SCIENCE_BLOCKED_URL",
                    "open_science.blocked_url",
                    format!(
                        "non-allowlisted proxied host '{host}' resolved to non-public or empty IPs"
                    ),
                ));
            }
            let (guard, local_proxy_url) = insar_download::IpPinnedConnectProxyGuard::spawn(
                &upstream_proxy,
                host,
                port,
                &addrs,
                idle_timeout.as_secs().max(5),
            )
            .map_err(|err| {
                open_science_err(
                    "OPEN_SCIENCE_BLOCKED_URL",
                    "open_science.blocked_url",
                    format!("failed to pin upstream proxy connection for '{host}': {err}"),
                )
            })?;
            let proxy = reqwest::Proxy::all(&local_proxy_url).map_err(|err| {
                open_science_err(
                    "OPEN_SCIENCE_UPSTREAM_ERROR",
                    "open_science.upstream_error",
                    format!("failed to configure pinned proxy client: {err}"),
                )
            })?;
            let client = builder.no_proxy().proxy(proxy).build().map_err(|err| {
                open_science_err(
                    "OPEN_SCIENCE_UPSTREAM_ERROR",
                    "open_science.upstream_error",
                    format!("failed to build download HTTP client: {err}"),
                )
            })?;
            return Ok((client, Some(guard)));
        }

        // Direct route (`ProxyPolicy::Direct`, or `ProxyPolicy::System` with no active proxy):
        // resolve & validate local DNS fail-closed, pin public IPs (never pin TUN Fake-IP),
        // and explicitly disable reqwest implicit proxy lookup via `.no_proxy()`.
        let resolved: Vec<SocketAddr> = dns_lookup(host, port).map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_UPSTREAM_ERROR",
                "open_science.upstream_error",
                format!("DNS resolution failed for '{host}': {err}"),
            )
        })?;
        validate_resolved_addrs_for_hop(url, host, &resolved)?;

        let has_tun_fake_ip = resolved.iter().any(|a| is_tun_fake_ip(a.ip()));
        let direct_builder = if has_tun_fake_ip {
            builder.no_proxy()
        } else {
            builder.resolve_to_addrs(host, &resolved).no_proxy()
        };
        let client = direct_builder.build().map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_UPSTREAM_ERROR",
                "open_science.upstream_error",
                format!("failed to build download HTTP client: {err}"),
            )
        })?;
        return Ok((client, None));
    }

    let client = blocking_builder_with_proxy(builder, proxy_policy)
        .build()
        .map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_UPSTREAM_ERROR",
                "open_science.upstream_error",
                format!("failed to build download HTTP client: {err}"),
            )
        })?;
    Ok((client, None))
}

fn split_filename_stem_ext(filename: &str) -> (&str, &str) {
    match filename.rfind('.') {
        Some(dot_idx) if dot_idx > 0 => (&filename[..dot_idx], &filename[dot_idx..]),
        _ => (filename, ""),
    }
}

fn build_disambiguated_filename(base_filename: &str, attempt: u32) -> String {
    if attempt <= 1 {
        return base_filename.to_owned();
    }
    let (stem, ext) = split_filename_stem_ext(base_filename);
    let suffix = format!("_{attempt}");
    let max_stem_bytes = MAX_FILENAME_BYTES
        .saturating_sub(ext.len())
        .saturating_sub(suffix.len())
        .max(1);
    let truncated_stem = if stem.len() > max_stem_bytes {
        let mut end = max_stem_bytes;
        while end > 0 && !stem.is_char_boundary(end) {
            end -= 1;
        }
        if end == 0 {
            "f"
        } else {
            &stem[..end]
        }
    } else {
        stem
    };
    format!("{truncated_stem}{suffix}{ext}")
}

fn copy_partial_into_new_file(partial_path: &Path, dest_path: &Path) -> std::io::Result<()> {
    let mut dst = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest_path)?;
    let copy_res = (|| -> std::io::Result<()> {
        let mut src = fs::File::open(partial_path)?;
        std::io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        Ok(())
    })();
    drop(dst);
    if let Err(err) = copy_res {
        let _ = fs::remove_file(dest_path);
        return Err(err);
    }
    Ok(())
}

fn publish_partial_file_without_clobber(
    dest_dir: &Path,
    partial_path: &Path,
    base_filename: &str,
) -> Result<(PathBuf, String), ShellError> {
    for attempt in 1..=MAX_COLLISION_ATTEMPTS {
        let candidate_name = build_disambiguated_filename(base_filename, attempt);
        let candidate_path = dest_dir.join(&candidate_name);

        if let Ok(meta) = fs::symlink_metadata(&candidate_path) {
            if meta.file_type().is_symlink() || meta.is_dir() {
                return Err(open_science_err(
                    "OPEN_SCIENCE_SYMLINK_REJECTED",
                    "open_science.invalid_request",
                    "destination file path must not be a symlink or directory",
                ));
            }
            continue;
        }

        match fs::hard_link(partial_path, &candidate_path) {
            Ok(()) => {
                let _ = fs::remove_file(partial_path);
                return Ok((candidate_path, candidate_name));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Ok(meta) = fs::symlink_metadata(&candidate_path) {
                    if meta.file_type().is_symlink() || meta.is_dir() {
                        return Err(open_science_err(
                            "OPEN_SCIENCE_SYMLINK_REJECTED",
                            "open_science.invalid_request",
                            "destination file path must not be a symlink or directory",
                        ));
                    }
                }
                continue;
            }
            Err(_) => match copy_partial_into_new_file(partial_path, &candidate_path) {
                Ok(()) => {
                    let _ = fs::remove_file(partial_path);
                    return Ok((candidate_path, candidate_name));
                }
                Err(copy_err) if copy_err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = fs::symlink_metadata(&candidate_path) {
                        if meta.file_type().is_symlink() || meta.is_dir() {
                            return Err(open_science_err(
                                "OPEN_SCIENCE_SYMLINK_REJECTED",
                                "open_science.invalid_request",
                                "destination file path must not be a symlink or directory",
                            ));
                        }
                    }
                    continue;
                }
                Err(copy_err) => {
                    return Err(open_science_err(
                        "OPEN_SCIENCE_IO_ERROR",
                        "open_science.invalid_request",
                        format!("failed to publish downloaded file into place: {copy_err}"),
                    ));
                }
            },
        }
    }
    Err(open_science_err(
        "OPEN_SCIENCE_IO_ERROR",
        "open_science.invalid_request",
        format!("too many existing files colliding with '{base_filename}'"),
    ))
}

fn download_open_science_file_core(
    request: &OpenScienceDownloadFileRequest,
    workspace_id: &str,
    workspace_root: &Path,
    proxy_policy: ProxyPolicy,
    limits: &DownloadLimits,
) -> Result<OpenScienceDownloadFileResult, ShellError> {
    // Redline 1: validate ALL inputs BEFORE any network call or filesystem side effect.
    let filename = sanitize_open_science_filename(&request.filename)?;
    let expected_checksum = parse_expected_checksum(request.checksum.as_deref())?;
    if let Some(expected_sz) = request.expected_size_bytes {
        if expected_sz > limits.max_bytes {
            return Err(open_science_err(
                "OPEN_SCIENCE_FILE_TOO_LARGE",
                "open_science.invalid_request",
                format!(
                    "file size {expected_sz} exceeds maximum allowed {} bytes",
                    limits.max_bytes
                ),
            ));
        }
    }

    let initial_is_loopback = limits.allow_loopback
        && reqwest::Url::parse(request.download_url.trim())
            .ok()
            .is_some_and(|u| is_loopback_url(&u));
    let mut current_url = validate_download_hop_url(
        &request.download_url,
        initial_is_loopback,
        limits.allow_loopback,
    )?;

    // Also confirm workspace_root exists & is not a symlink before network fetch.
    let ws_meta = fs::symlink_metadata(workspace_root).map_err(|err| {
        open_science_err(
            "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
            "open_science.invalid_request",
            format!("workspace root unavailable: {err}"),
        )
    })?;
    if ws_meta.file_type().is_symlink() || !ws_meta.is_dir() {
        return Err(open_science_err(
            "OPEN_SCIENCE_SYMLINK_REJECTED",
            "open_science.invalid_request",
            "workspace root must be a real non-symlink directory",
        ));
    }

    let mut response = None;
    let mut _active_proxy_guard: Option<insar_download::IpPinnedConnectProxyGuard> = None;
    for hop in 0..=MAX_DOWNLOAD_REDIRECT_HOPS {
        let (client, hop_proxy_guard) = build_hop_client(
            &current_url,
            proxy_policy,
            limits.idle_timeout,
            limits.allow_loopback,
        )?;
        _active_proxy_guard = hop_proxy_guard;
        let resp = client.get(current_url.clone()).send().map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_UPSTREAM_ERROR",
                "open_science.upstream_error",
                format!("download request failed: {err}"),
            )
        })?;
        let status = resp.status();
        if status.is_redirection() {
            if hop >= MAX_DOWNLOAD_REDIRECT_HOPS {
                return Err(open_science_err(
                    "OPEN_SCIENCE_BLOCKED_URL",
                    "open_science.blocked_url",
                    "HTTP redirect limit exceeded",
                ));
            }
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    open_science_err(
                        "OPEN_SCIENCE_UPSTREAM_ERROR",
                        "open_science.upstream_error",
                        "redirect response missing Location header",
                    )
                })?;
            let next_url = current_url.join(location).map_err(|err| {
                open_science_err(
                    "OPEN_SCIENCE_BLOCKED_URL",
                    "open_science.blocked_url",
                    format!("invalid redirect Location '{location}': {err}"),
                )
            })?;
            current_url = validate_download_hop_url(
                next_url.as_str(),
                initial_is_loopback,
                limits.allow_loopback,
            )?;
            continue;
        }
        if !status.is_success() {
            return Err(open_science_err(
                "OPEN_SCIENCE_UPSTREAM_ERROR",
                "open_science.upstream_error",
                format!("download endpoint returned HTTP {}", status.as_u16()),
            ));
        }
        response = Some(resp);
        break;
    }

    let mut resp = response.ok_or_else(|| {
        open_science_err(
            "OPEN_SCIENCE_UPSTREAM_ERROR",
            "open_science.upstream_error",
            "download failed without HTTP response",
        )
    })?;

    if let Some(content_len) = resp.content_length() {
        if content_len > limits.max_bytes {
            return Err(open_science_err(
                "OPEN_SCIENCE_FILE_TOO_LARGE",
                "open_science.invalid_request",
                format!(
                    "Content-Length {content_len} exceeds maximum allowed {} bytes",
                    limits.max_bytes
                ),
            ));
        }
    }

    // Create confined `<workspace_root>/downloads/open_science/` only after HTTP 2xx.
    let dest_dir = ensure_confined_download_dir(workspace_root)?;
    let final_path = dest_dir.join(&filename);
    if let Ok(meta) = fs::symlink_metadata(&final_path) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Err(open_science_err(
                "OPEN_SCIENCE_SYMLINK_REJECTED",
                "open_science.invalid_request",
                "destination file path must not be a symlink or directory",
            ));
        }
    }

    let seq = PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let partial_path = dest_dir.join(format!(".{filename}.{}.{seq}.partial", std::process::id()));

    let stream_outcome = (|| -> Result<(u64, String, Option<String>), ShellError> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial_path)
            .map_err(|err| {
                open_science_err(
                    "OPEN_SCIENCE_IO_ERROR",
                    "open_science.invalid_request",
                    format!("failed to create partial download file: {err}"),
                )
            })?;
        let mut writer = BufWriter::new(file);
        let mut sha256 = Sha256::new();
        let need_md5 = matches!(expected_checksum, Some(ExpectedChecksum::Md5(_)));
        let mut md5 = if need_md5 {
            Some(Md5Hasher::new())
        } else {
            None
        };
        let mut total_bytes: u64 = 0;
        let (chunk_tx, chunk_rx) =
            std::sync::mpsc::sync_channel::<Result<Vec<u8>, std::io::Error>>(2);
        let _reader_thread = std::thread::spawn(move || {
            let mut local_buf = vec![0u8; STREAM_CHUNK_BYTES];
            loop {
                match resp.read(&mut local_buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if chunk_tx.send(Ok(local_buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = chunk_tx.send(Err(err));
                        break;
                    }
                }
            }
        });
        let mut last_chunk_at = Instant::now();
        let poll_slice = limits.idle_timeout.min(Duration::from_millis(50));

        loop {
            let chunk = match chunk_rx.recv_timeout(poll_slice) {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(err)) => {
                    return Err(if err.kind() == std::io::ErrorKind::TimedOut {
                        open_science_err(
                            "OPEN_SCIENCE_DOWNLOAD_TIMEOUT",
                            "open_science.upstream_error",
                            format!("download stream idle read timeout: {err}"),
                        )
                    } else {
                        open_science_err(
                            "OPEN_SCIENCE_UPSTREAM_ERROR",
                            "open_science.upstream_error",
                            format!("error reading download stream: {err}"),
                        )
                    });
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if last_chunk_at.elapsed() > limits.idle_timeout {
                        return Err(open_science_err(
                            "OPEN_SCIENCE_DOWNLOAD_TIMEOUT",
                            "open_science.upstream_error",
                            "download stream stalled past idle timeout",
                        ));
                    }
                    continue;
                }
            };
            let n = chunk.len();
            last_chunk_at = Instant::now();
            total_bytes = total_bytes.checked_add(n as u64).ok_or_else(|| {
                open_science_err(
                    "OPEN_SCIENCE_FILE_TOO_LARGE",
                    "open_science.invalid_request",
                    "download byte counter overflow",
                )
            })?;
            if total_bytes > limits.max_bytes {
                return Err(open_science_err(
                    "OPEN_SCIENCE_FILE_TOO_LARGE",
                    "open_science.invalid_request",
                    format!(
                        "download stream exceeded maximum allowed {} bytes",
                        limits.max_bytes
                    ),
                ));
            }
            writer.write_all(&chunk).map_err(|err| {
                open_science_err(
                    "OPEN_SCIENCE_IO_ERROR",
                    "open_science.invalid_request",
                    format!("failed writing download chunk: {err}"),
                )
            })?;
            sha256.update(&chunk);
            if let Some(ref mut md5_hasher) = md5 {
                md5_hasher.update(&chunk);
            }
        }

        writer.flush().map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_IO_ERROR",
                "open_science.invalid_request",
                format!("failed flushing partial file: {err}"),
            )
        })?;
        let inner = writer.into_inner().map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_IO_ERROR",
                "open_science.invalid_request",
                format!("failed finalizing partial file buffer: {err}"),
            )
        })?;
        inner.sync_all().map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_IO_ERROR",
                "open_science.invalid_request",
                format!("failed syncing partial file: {err}"),
            )
        })?;
        drop(inner);

        let computed_sha256 = {
            let digest = sha256.finalize();
            let mut hex = String::with_capacity(64);
            for b in digest {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{b:02x}");
            }
            hex
        };
        let computed_md5 = md5.map(Md5Hasher::finalize_hex);
        Ok((total_bytes, computed_sha256, computed_md5))
    })();

    let (bytes_written, computed_sha256, computed_md5) = match stream_outcome {
        Ok(res) => res,
        Err(err) => {
            let _ = fs::remove_file(&partial_path);
            return Err(err);
        }
    };

    if let Some(expected_sz) = request.expected_size_bytes {
        if expected_sz > 0 && bytes_written != expected_sz {
            let _ = fs::remove_file(&partial_path);
            return Err(open_science_err(
                "OPEN_SCIENCE_SIZE_MISMATCH",
                "open_science.invalid_request",
                format!(
                    "download size mismatch: expected {expected_sz} bytes, got {bytes_written} bytes"
                ),
            ));
        }
    }

    let checksum_status = match &expected_checksum {
        Some(ExpectedChecksum::Sha256(expected)) => {
            if !computed_sha256.eq_ignore_ascii_case(expected) {
                let _ = fs::remove_file(&partial_path);
                return Err(open_science_err(
                    "OPEN_SCIENCE_CHECKSUM_MISMATCH",
                    "open_science.invalid_request",
                    format!("SHA-256 mismatch: expected {expected}, got {computed_sha256}"),
                ));
            }
            "verified_sha256".to_owned()
        }
        Some(ExpectedChecksum::Md5(expected)) => {
            let actual = computed_md5.as_deref().unwrap_or("");
            if !actual.eq_ignore_ascii_case(expected) {
                let _ = fs::remove_file(&partial_path);
                return Err(open_science_err(
                    "OPEN_SCIENCE_CHECKSUM_MISMATCH",
                    "open_science.invalid_request",
                    format!("MD5 mismatch: expected {expected}, got {actual}"),
                ));
            }
            "verified_md5".to_owned()
        }
        None => "unverified".to_owned(),
    };

    let (published_path, published_filename) =
        match publish_partial_file_without_clobber(&dest_dir, &partial_path, &filename) {
            Ok(published) => published,
            Err(err) => {
                let _ = fs::remove_file(&partial_path);
                return Err(err);
            }
        };

    let display_saved_path = crate::local_file_actions::windows_display_path(&published_path);
    Ok(OpenScienceDownloadFileResult {
        workspace_id: workspace_id.to_owned(),
        saved_path: display_saved_path.to_string_lossy().into_owned(),
        relative_path: format!("downloads/open_science/{published_filename}"),
        filename: published_filename,
        bytes_written,
        checksum_status,
        computed_sha256,
        computed_md5,
        expected_checksum: request.checksum.clone(),
    })
}

fn resolve_open_science_download_root(
    ws_root_dir: Option<&str>,
    default_export_root: Option<&str>,
) -> Result<PathBuf, ShellError> {
    if let Some(root) = ws_root_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(root);
        if !crate::local_file_actions::sensitive_reason(&candidate) {
            return Ok(candidate);
        }
    }
    crate::local_file_actions::resolve_workbench_export_directory(None, default_export_root)
        .map_err(|code| {
            open_science_err(
                "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                "open_science.invalid_request",
                format!("failed to resolve authorized download root: {code}"),
            )
        })
}

fn map_open_science_error(err: OpenScienceError) -> ShellError {
    let (code, key) = match &err {
        OpenScienceError::InvalidRequest(_) => (
            "OPEN_SCIENCE_INVALID_REQUEST",
            "open_science.invalid_request",
        ),
        OpenScienceError::UnsupportedRepository(_) => (
            "OPEN_SCIENCE_UNSUPPORTED_REPO",
            "open_science.unsupported_repository",
        ),
        OpenScienceError::InvalidUrl(_) => ("OPEN_SCIENCE_BLOCKED_URL", "open_science.blocked_url"),
        OpenScienceError::Http(_) | OpenScienceError::Parse(_) => {
            ("OPEN_SCIENCE_UPSTREAM_ERROR", "open_science.upstream_error")
        }
    };
    let mut shell_err = ShellError::with_code(code, key);
    shell_err.context = Some(err.to_string());
    shell_err
}

fn execute_search_with_policy(
    request: OpenScienceSearchRequest,
    proxy_policy: ProxyPolicy,
) -> Result<OpenScienceSearchResponse, ShellError> {
    let config = OpenScienceClientConfig::default().with_proxy_policy(proxy_policy);
    search_open_science(&request, &config).map_err(map_open_science_error)
}

fn execute_resolve_files_with_policy(
    request: OpenScienceFilesRequest,
    proxy_policy: ProxyPolicy,
) -> Result<OpenScienceFilesResponse, ShellError> {
    let config = OpenScienceClientConfig::default().with_proxy_policy(proxy_policy);
    resolve_open_science_files(&request, &config).map_err(map_open_science_error)
}

#[tauri::command]
pub async fn open_science_search(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: OpenScienceSearchRequest,
) -> Result<OpenScienceSearchResponse, ShellError> {
    validate_application_window(&window)?;
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || execute_search_with_policy(request, proxy_policy))
        .await
        .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn open_science_resolve_files(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: OpenScienceFilesRequest,
) -> Result<OpenScienceFilesResponse, ShellError> {
    validate_application_window(&window)?;
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || {
        execute_resolve_files_with_policy(request, proxy_policy)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn open_science_download_file_to_workspace(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: OpenScienceDownloadFileRequest,
) -> Result<OpenScienceDownloadFileResult, ShellError> {
    validate_application_window(&window)?;
    // Fail closed with zero store/disk side effects before spawning work.
    let _ = sanitize_open_science_filename(&request.filename)?;
    let _ = parse_expected_checksum(request.checksum.as_deref())?;
    if let Some(expected_sz) = request.expected_size_bytes {
        if expected_sz > MAX_OPEN_SCIENCE_DOWNLOAD_BYTES {
            return Err(open_science_err(
                "OPEN_SCIENCE_FILE_TOO_LARGE",
                "open_science.invalid_request",
                format!(
                    "file size {expected_sz} exceeds maximum allowed {MAX_OPEN_SCIENCE_DOWNLOAD_BYTES} bytes"
                ),
            ));
        }
    }
    let _ = validate_public_https_url(&request.download_url).map_err(map_open_science_error)?;

    let proxy_policy = state.ordinary_proxy_policy();
    let default_export_root = crate::agent::default_agent_export_root(&state);
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let agent_state = app.state::<AgentHostState>();
        let data_root = agent_state.application().data_root();
        let preferred_ws_id = request
            .workspace_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                agent_state
                    .host()
                    .ok()
                    .and_then(|h| h.active_workspace_id())
            });

        // Acquire store briefly ONLY to resolve workspace root, then release
        // the mutex before performing any network or disk I/O.
        let (ws_id, workspace_root) = agent_state
            .application()
            .with_store(|store| {
                let ws_id = crate::workspace_commands::resolve_active_workspace_id_for_aoi(
                    store,
                    data_root.as_deref(),
                    preferred_ws_id.as_deref(),
                )
                .ok_or_else(|| {
                    open_science_err(
                        "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                        "open_science.invalid_request",
                        "no active project workspace available for download",
                    )
                })?;
                let ws = store
                    .get_workspace(&ws_id)
                    .map_err(|err| {
                        open_science_err(
                            "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                            "open_science.invalid_request",
                            err.to_string(),
                        )
                    })?
                    .ok_or_else(|| {
                        open_science_err(
                            "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                            "open_science.invalid_request",
                            format!("workspace '{ws_id}' not found"),
                        )
                    })?;
                let root = resolve_open_science_download_root(
                    ws.root_dir.as_deref(),
                    default_export_root.as_deref(),
                )?;
                Ok::<_, ShellError>((ws_id, root))
            })
            .map_err(agent_error)??;

        match fs::symlink_metadata(&workspace_root) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(open_science_err(
                        "OPEN_SCIENCE_SYMLINK_REJECTED",
                        "open_science.invalid_request",
                        "workspace root must be a real non-symlink directory",
                    ));
                }
            }
            Err(_) => {
                fs::create_dir_all(&workspace_root).map_err(|err| {
                    open_science_err(
                        "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                        "open_science.invalid_request",
                        format!("failed to prepare workspace directory: {err}"),
                    )
                })?;
            }
        }
        let res = download_open_science_file_core(
            &request,
            &ws_id,
            &workspace_root,
            proxy_policy,
            &DownloadLimits::default(),
        )?;
        let saved_path = PathBuf::from(&res.saved_path);
        agent_state.record_exported_file(saved_path.clone());
        if let (Some(parent), Some(verified_dirs)) = (
            saved_path.parent(),
            app.try_state::<crate::local_file_actions::VerifiedLocalOutputDirectories>(),
        ) {
            verified_dirs.record(parent);
        }
        Ok(res)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_search_request_maps_to_invalid_request_error_code() {
        let err =
            execute_search_with_policy(OpenScienceSearchRequest::default(), ProxyPolicy::Direct)
                .expect_err("empty search should fail validation");
        assert_eq!(err.code, "OPEN_SCIENCE_INVALID_REQUEST");
        assert_eq!(err.message_key, "open_science.invalid_request");
        assert!(err.context.is_some());
    }

    #[test]
    fn unsupported_doi_maps_to_unsupported_repo_error_code() {
        let err = execute_resolve_files_with_policy(
            OpenScienceFilesRequest {
                doi_or_id: "10.1594/PANGAEA.900001".to_owned(),
                source: None,
            },
            ProxyPolicy::Direct,
        )
        .expect_err("unknown DOI should return unsupported repo");
        assert_eq!(err.code, "OPEN_SCIENCE_UNSUPPORTED_REPO");
        assert_eq!(err.message_key, "open_science.unsupported_repository");
        assert!(err.context.is_some());
    }

    #[test]
    fn blocked_url_error_maps_to_blocked_url_error_code() {
        let err =
            map_open_science_error(OpenScienceError::InvalidUrl("non-https blocked".to_owned()));
        assert_eq!(err.code, "OPEN_SCIENCE_BLOCKED_URL");
        assert_eq!(err.message_key, "open_science.blocked_url");
    }

    #[test]
    fn rfc1321_md5_vectors_match_standard() {
        let vectors = [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
        ];
        for (input, expected) in vectors {
            let mut hasher = Md5Hasher::new();
            hasher.update(input.as_bytes());
            assert_eq!(hasher.finalize_hex(), expected, "input={input:?}");
        }
    }

    #[test]
    fn filename_guard_rejects_traversal_separators_and_windows_reserved_names() {
        for bad in [
            "",
            "   ",
            ".",
            "..",
            "../escape.tif",
            "a/../b.tif",
            "/etc/passwd",
            "sub/file.tif",
            r"sub\file.tif",
            "C:evil.tif",
            "CON",
            "nul.txt",
            "COM1.tif",
            "bad\0name.tif",
            "bad\nname.tif",
            "...",
        ] {
            let err = sanitize_open_science_filename(bad)
                .expect_err(&format!("expected filename rejection for {bad:?}"));
            assert_eq!(err.code, "OPEN_SCIENCE_INVALID_FILENAME");
        }
        assert_eq!(
            sanitize_open_science_filename("beijing_los_velocity (v2).tif").unwrap(),
            "beijing_los_velocity (v2).tif"
        );
    }

    #[test]
    fn ssrf_and_ip_guards_reject_non_https_private_nat64_and_credentials_without_disk_writes() {
        let ws = std::env::temp_dir().join(format!(
            "eostage-os-ssrf-{}-{}",
            std::process::id(),
            PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&ws).unwrap();

        for bad_url in [
            "http://zenodo.org/records/1/files/a.tif",
            "file:///etc/passwd",
            "https://127.0.0.1/secret.tif",
            "https://localhost/secret.tif",
            "https://169.254.169.254/latest/meta-data",
            "https://10.0.0.1/internal.tif",
            "https://100.64.0.1/cgnat.tif",
            "https://[::1]/secret.tif",
            "https://[::ffff:127.0.0.1]/secret.tif",
            "https://[64:ff9b::10.0.0.1]/nat64.tif",
            "https://[64:ff9b:1::1]/nat64-local.tif",
            "https://user:pass@zenodo.org/records/1/files/a.tif",
        ] {
            let req = OpenScienceDownloadFileRequest {
                download_url: bad_url.to_owned(),
                filename: "sample.tif".to_owned(),
                checksum: None,
                expected_size_bytes: None,
                workspace_id: None,
                dataset_id: None,
            };
            let err = download_open_science_file_core(
                &req,
                "ws-ssrf",
                &ws,
                ProxyPolicy::Direct,
                &DownloadLimits::default(),
            )
            .expect_err(&format!("SSRF URL must be blocked: {bad_url}"));
            assert_eq!(err.code, "OPEN_SCIENCE_BLOCKED_URL", "url={bad_url}");
        }
        assert!(
            !ws.join("downloads").exists(),
            "rejected URLs must leave zero disk side effects"
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn download_file_to_workspace_streams_atomically_verifies_sha256_and_md5_and_cleans_partial() {
        use std::net::TcpListener;
        use std::thread;

        let spawn_http_once = |response: Vec<u8>| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 2048];
                    let _ = stream.read(&mut req_buf);
                    let _ = stream.write_all(&response);
                    let _ = stream.flush();
                }
            });
            (format!("http://{addr}/data.tif"), handle)
        };

        let ws = std::env::temp_dir().join(format!(
            "eostage-os-dl-{}-{}",
            std::process::id(),
            PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&ws).unwrap();

        let payload = b"EOSTAGE-OPEN-SCIENCE-RASTER-PAYLOAD-1234567890";
        let expected_sha256 = {
            let mut h = Sha256::new();
            h.update(payload);
            let mut hex = String::with_capacity(64);
            for b in h.finalize() {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{b:02x}");
            }
            hex
        };
        let expected_md5 = {
            let mut h = Md5Hasher::new();
            h.update(payload);
            h.finalize_hex()
        };

        let make_ok_resp = |body: &[u8]| {
            let mut out = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            out.extend_from_slice(body);
            out
        };

        let limits = DownloadLimits {
            max_bytes: 1024 * 1024,
            idle_timeout: Duration::from_secs(10),
            allow_loopback: true,
        };

        // 1. SHA-256 verified atomic download
        let (url1, h1) = spawn_http_once(make_ok_resp(payload));
        let res1 = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url1,
                filename: "vel_sha256.tif".into(),
                checksum: Some(format!("sha256:{expected_sha256}")),
                expected_size_bytes: Some(payload.len() as u64),
                workspace_id: None,
                dataset_id: Some("10.5281/zenodo.1".into()),
            },
            "ws-dl",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .unwrap();
        h1.join().unwrap();
        assert_eq!(res1.checksum_status, "verified_sha256");
        assert_eq!(res1.bytes_written, payload.len() as u64);
        assert_eq!(res1.relative_path, "downloads/open_science/vel_sha256.tif");
        assert_eq!(fs::read(&res1.saved_path).unwrap(), payload);

        // 2. MD5 verified atomic download
        let (url2, h2) = spawn_http_once(make_ok_resp(payload));
        let res2 = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url2,
                filename: "vel_md5.tif".into(),
                checksum: Some(format!("md5:{expected_md5}")),
                expected_size_bytes: None,
                workspace_id: None,
                dataset_id: None,
            },
            "ws-dl",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .unwrap();
        h2.join().unwrap();
        assert_eq!(res2.checksum_status, "verified_md5");
        assert_eq!(res2.computed_md5.as_deref(), Some(expected_md5.as_str()));
        assert_eq!(fs::read(&res2.saved_path).unwrap(), payload);

        // 3. Checksum mismatch fails closed and deletes .partial
        let (url3, h3) = spawn_http_once(make_ok_resp(payload));
        let err3 = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url3,
                filename: "corrupt.tif".into(),
                checksum: Some(format!("sha256:{}", "0".repeat(64))),
                expected_size_bytes: None,
                workspace_id: None,
                dataset_id: None,
            },
            "ws-dl",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .unwrap_err();
        h3.join().unwrap();
        assert_eq!(err3.code, "OPEN_SCIENCE_CHECKSUM_MISMATCH");
        assert!(!ws.join("downloads/open_science/corrupt.tif").exists());

        // 4. Streaming byte cap overflow fails closed and deletes .partial
        let (url4, h4) = spawn_http_once(make_ok_resp(payload));
        let tiny_limits = DownloadLimits {
            max_bytes: 12,
            idle_timeout: Duration::from_secs(10),
            allow_loopback: true,
        };
        let err4 = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url4,
                filename: "too_big.tif".into(),
                checksum: None,
                expected_size_bytes: None,
                workspace_id: None,
                dataset_id: None,
            },
            "ws-dl",
            &ws,
            ProxyPolicy::Direct,
            &tiny_limits,
        )
        .unwrap_err();
        h4.join().unwrap();
        assert_eq!(err4.code, "OPEN_SCIENCE_FILE_TOO_LARGE");
        assert!(!ws.join("downloads/open_science/too_big.tif").exists());

        // Confirm zero leftover .partial files in downloads/open_science/
        let leftovers: Vec<_> = fs::read_dir(ws.join("downloads/open_science"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".partial"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover .partial files: {leftovers:?}"
        );

        // 5. Symlink escape in downloads/open_science is rejected
        #[cfg(unix)]
        {
            let ws_sym = std::env::temp_dir().join(format!(
                "eostage-os-sym-{}-{}",
                std::process::id(),
                PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let outside = std::env::temp_dir().join(format!(
                "eostage-os-out-{}-{}",
                std::process::id(),
                PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(ws_sym.join("downloads")).unwrap();
            fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, ws_sym.join("downloads/open_science")).unwrap();
            let (url5, h5) = spawn_http_once(make_ok_resp(payload));
            let err5 = download_open_science_file_core(
                &OpenScienceDownloadFileRequest {
                    download_url: url5,
                    filename: "escape.tif".into(),
                    checksum: None,
                    expected_size_bytes: None,
                    workspace_id: None,
                    dataset_id: None,
                },
                "ws-sym",
                &ws_sym,
                ProxyPolicy::Direct,
                &limits,
            )
            .unwrap_err();
            h5.join().unwrap();
            assert_eq!(err5.code, "OPEN_SCIENCE_SYMLINK_REJECTED");
            assert!(!outside.join("escape.tif").exists());
            let _ = fs::remove_dir_all(&ws_sym);
            let _ = fs::remove_dir_all(&outside);
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn default_workspace_download_root_uses_authorized_export_dir_and_is_revealable() {
        let tmp_export = std::env::temp_dir().join(format!(
            "eostage-os-default-root-{}-{}",
            std::process::id(),
            PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&tmp_export).unwrap();
        let export_str = tmp_export.to_string_lossy().to_string();

        // Default workspace (root_dir = None) resolves to authorized export root,
        // never to ~/Library/Application Support/... scratch_root.
        let resolved_none = resolve_open_science_download_root(None, Some(&export_str)).unwrap();
        assert!(!crate::local_file_actions::sensitive_reason(&resolved_none));
        assert_eq!(
            resolved_none,
            crate::local_file_actions::windows_display_path(
                &fs::canonicalize(&tmp_export).unwrap()
            )
        );

        // A sensitive workspace root_dir falls back to the authorized export root.
        let resolved_sensitive = resolve_open_science_download_root(
            Some("/Users/alice/Library/Application Support/EOStage/workspaces/default"),
            Some(&export_str),
        )
        .unwrap();
        assert!(!crate::local_file_actions::sensitive_reason(
            &resolved_sensitive
        ));
        assert_eq!(resolved_sensitive, resolved_none);

        // A file written under downloads/open_science passes reveal validation.
        let dl_dir = ensure_confined_download_dir(&resolved_none).unwrap();
        let sample = dl_dir.join("dataset.tif");
        fs::write(&sample, b"data").unwrap();
        let revealed = crate::local_file_actions::validate_local_file_action_target(
            &crate::local_file_actions::windows_display_path(&sample).to_string_lossy(),
            false,
            Some(&export_str),
            &[],
        );
        assert!(
            revealed.is_ok(),
            "default-workspace open-science download must be revealable: {revealed:?}"
        );

        let _ = fs::remove_dir_all(&tmp_export);
    }

    #[test]
    fn ipv6_allowlist_and_proxy_ssrf_pinning_fail_closed() {
        // IPv6 uses repository 2000::/3 global unicast allowlist.
        assert!(!is_public_ip("2001:db8::1".parse().unwrap()));
        assert!(!is_public_ip("2001:10::1".parse().unwrap()));
        assert!(!is_public_ip("2001:20::1".parse().unwrap()));
        assert!(!is_public_ip("100::1".parse().unwrap()));
        assert!(!is_public_ip("fec0::1".parse().unwrap()));
        assert!(!is_public_ip("fc00::1".parse().unwrap()));
        assert!(is_public_ip(
            "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
        ));

        // Unresolvable host MUST fail closed even under ProxyPolicy::System
        // (OPEN_SCIENCE_UPSTREAM_ERROR when no OS system proxy is active;
        // OPEN_SCIENCE_BLOCKED_URL when an OS system proxy is active and the
        // unknown host is rejected by the proxy allowlist).
        let scheme = "https";
        let unresolvable =
            reqwest::Url::parse(&format!("{scheme}://nonexistent.invalid/data.tif")).unwrap();
        let err_sys = build_hop_client(
            &unresolvable,
            ProxyPolicy::System,
            Duration::from_secs(5),
            false,
        )
        .expect_err("System proxy must fail closed when DNS fails");
        assert!(
            matches!(
                err_sys.code.as_str(),
                "OPEN_SCIENCE_UPSTREAM_ERROR" | "OPEN_SCIENCE_BLOCKED_URL"
            ),
            "unexpected error code for unresolvable host under System proxy: {}",
            err_sys.code
        );
        let err_direct = build_hop_client(
            &unresolvable,
            ProxyPolicy::Direct,
            Duration::from_secs(5),
            false,
        )
        .expect_err("Direct policy must fail closed when DNS fails");
        assert_eq!(err_direct.code, "OPEN_SCIENCE_UPSTREAM_ERROR");

        // Manual proxy with private non-loopback proxy host fails closed via
        // IpPinnedConnectProxyGuard.
        let public_url =
            reqwest::Url::parse(&format!("{scheme}://93.184.216.34/data.tif")).unwrap();
        let manual_private =
            ProxyPolicy::Manual(insar_core::ManualProxy::new("10.0.0.1", 8080).unwrap());
        let err_manual =
            build_hop_client(&public_url, manual_private, Duration::from_secs(5), false)
                .expect_err("Manual private proxy must be rejected by IP-pinned CONNECT guard");
        assert_eq!(err_manual.code, "OPEN_SCIENCE_BLOCKED_URL");
    }

    #[test]
    fn colliding_filenames_across_datasets_preserve_existing_files_without_overwrite() {
        use std::net::TcpListener;
        use std::thread;

        let spawn_http_once = |body: &'static [u8]| {
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            response.extend_from_slice(body);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 2048];
                    let _ = stream.read(&mut req_buf);
                    let _ = stream.write_all(&response);
                    let _ = stream.flush();
                }
            });
            (format!("http://{addr}/velocity.tif"), handle)
        };

        let ws = std::env::temp_dir().join(format!(
            "eostage-os-collide-{}-{}",
            std::process::id(),
            PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&ws).unwrap();

        let limits = DownloadLimits {
            max_bytes: 1024 * 1024,
            idle_timeout: Duration::from_secs(10),
            allow_loopback: true,
        };

        let payload_a: &'static [u8] = b"DATASET-A-VELOCITY-ORIGINAL-BYTES";
        let payload_b: &'static [u8] = b"DATASET-B-VELOCITY-DIFFERENT-BYTES-2";
        let payload_c: &'static [u8] = b"DATASET-C-VELOCITY-THIRD-COPY";

        let (url_a, h_a) = spawn_http_once(payload_a);
        let res_a = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url_a,
                filename: "velocity.tif".into(),
                checksum: None,
                expected_size_bytes: Some(payload_a.len() as u64),
                workspace_id: None,
                dataset_id: Some("10.5281/zenodo.1001".into()),
            },
            "ws-collide",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .unwrap();
        h_a.join().unwrap();
        assert_eq!(res_a.filename, "velocity.tif");
        assert_eq!(res_a.relative_path, "downloads/open_science/velocity.tif");

        let (url_b, h_b) = spawn_http_once(payload_b);
        let res_b = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url_b,
                filename: "velocity.tif".into(),
                checksum: None,
                expected_size_bytes: Some(payload_b.len() as u64),
                workspace_id: None,
                dataset_id: Some("10.5281/zenodo.2002".into()),
            },
            "ws-collide",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .unwrap();
        h_b.join().unwrap();
        assert_eq!(res_b.filename, "velocity_2.tif");
        assert_eq!(res_b.relative_path, "downloads/open_science/velocity_2.tif");
        assert_ne!(res_a.saved_path, res_b.saved_path);

        let (url_c, h_c) = spawn_http_once(payload_c);
        let res_c = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url_c,
                filename: "velocity.tif".into(),
                checksum: None,
                expected_size_bytes: Some(payload_c.len() as u64),
                workspace_id: None,
                dataset_id: None,
            },
            "ws-collide",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .unwrap();
        h_c.join().unwrap();
        assert_eq!(res_c.filename, "velocity_3.tif");
        assert_eq!(res_c.relative_path, "downloads/open_science/velocity_3.tif");

        // All three files must remain intact with their exact original contents.
        assert_eq!(fs::read(&res_a.saved_path).unwrap(), payload_a);
        assert_eq!(fs::read(&res_b.saved_path).unwrap(), payload_b);
        assert_eq!(fs::read(&res_c.saved_path).unwrap(), payload_c);

        let leftovers: Vec<_> = fs::read_dir(ws.join("downloads/open_science"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".partial"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover .partial files: {leftovers:?}"
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn expected_size_mismatch_rejects_truncated_download_without_publishing_or_leaking_partial() {
        use std::net::TcpListener;
        use std::thread;

        let spawn_http_once = |body: &'static [u8]| {
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            response.extend_from_slice(body);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 2048];
                    let _ = stream.read(&mut req_buf);
                    let _ = stream.write_all(&response);
                    let _ = stream.flush();
                }
            });
            (format!("http://{addr}/truncated.tif"), handle)
        };

        let ws = std::env::temp_dir().join(format!(
            "eostage-os-size-{}-{}",
            std::process::id(),
            PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&ws).unwrap();

        let limits = DownloadLimits {
            max_bytes: 1024 * 1024,
            idle_timeout: Duration::from_secs(10),
            allow_loopback: true,
        };

        // Cleanly-ended response with fewer bytes than expected_size_bytes and no checksum.
        let truncated_body: &'static [u8] = b"0123456789";
        let (url_short, h_short) = spawn_http_once(truncated_body);
        let err_short = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url_short,
                filename: "truncated.tif".into(),
                checksum: None,
                expected_size_bytes: Some(64),
                workspace_id: None,
                dataset_id: Some("10.5281/zenodo.3003".into()),
            },
            "ws-size",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .expect_err("truncated download must be rejected when expected_size_bytes mismatches");
        h_short.join().unwrap();
        assert_eq!(err_short.code, "OPEN_SCIENCE_SIZE_MISMATCH");
        assert!(!ws.join("downloads/open_science/truncated.tif").exists());

        // Cleanly-ended response with more bytes than expected_size_bytes and no checksum.
        let oversized_body: &'static [u8] = b"0123456789ABCDEFGHIJ";
        let (url_long, h_long) = spawn_http_once(oversized_body);
        let err_long = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: url_long,
                filename: "oversized.tif".into(),
                checksum: None,
                expected_size_bytes: Some(10),
                workspace_id: None,
                dataset_id: None,
            },
            "ws-size",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .expect_err("oversized download must be rejected when expected_size_bytes mismatches");
        h_long.join().unwrap();
        assert_eq!(err_long.code, "OPEN_SCIENCE_SIZE_MISMATCH");
        assert!(!ws.join("downloads/open_science/oversized.tif").exists());

        let leftovers: Vec<_> = fs::read_dir(ws.join("downloads/open_science"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".partial"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover .partial files: {leftovers:?}"
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn open_science_allows_tun_fake_ip_for_https_domains_blocks_literals_and_uses_idle_timeout() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let domain_url = reqwest::Url::parse("https://zenodo.org/records/1/files/a.tif").unwrap();
        let tun_addr = SocketAddr::from(([198, 18, 0, 42], 443));
        assert!(
            validate_resolved_addrs_for_hop(&domain_url, "zenodo.org", &[tun_addr]).is_ok(),
            "TUN Fake-IP 198.18.0.0/15 must be allowed for validated HTTPS domain names"
        );

        let literal_tun_url = reqwest::Url::parse("https://198.18.0.42/files/a.tif").unwrap();
        let err_lit = validate_resolved_addrs_for_hop(&literal_tun_url, "198.18.0.42", &[tun_addr])
            .expect_err("literal 198.18.0.0/15 URL must remain blocked");
        assert_eq!(err_lit.code, "OPEN_SCIENCE_BLOCKED_URL");

        let loopback_addr = SocketAddr::from(([127, 0, 0, 1], 443));
        let err_priv = validate_resolved_addrs_for_hop(&domain_url, "zenodo.org", &[loopback_addr])
            .expect_err("loopback/private resolved IP must remain blocked");
        assert_eq!(err_priv.code, "OPEN_SCIENCE_BLOCKED_URL");

        // Slow-but-steady streaming exceeding idle_timeout total time must succeed.
        let ws =
            std::env::temp_dir().join(format!("eostage_open_science_idle_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut req = [0u8; 512];
                let _ = s.read(&mut req);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 24\r\nConnection: close\r\n\r\n",
                );
                let _ = s.flush();
                for chunk in [b"ABCDEF", b"GHIJKL", b"MNOPQR", b"STUVWX"] {
                    thread::sleep(Duration::from_millis(80));
                    let _ = s.write_all(chunk);
                    let _ = s.flush();
                }
            }
        });

        let limits = DownloadLimits {
            max_bytes: 1024 * 1024,
            idle_timeout: Duration::from_millis(200),
            allow_loopback: true,
        };
        let res = download_open_science_file_core(
            &OpenScienceDownloadFileRequest {
                download_url: format!("http://{addr}/slow.bin"),
                filename: "slow.bin".into(),
                checksum: None,
                expected_size_bytes: Some(24),
                workspace_id: None,
                dataset_id: None,
            },
            "ws-idle",
            &ws,
            ProxyPolicy::Direct,
            &limits,
        )
        .expect("steady chunked download exceeding idle_timeout total time must succeed");
        server.join().unwrap();
        assert_eq!(res.bytes_written, 24);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn open_science_proxy_routing_enforces_local_dns_screen_and_trusted_allowlist() {
        let zenodo = reqwest::Url::parse("https://zenodo.org/records/1/files/a.tif").unwrap();
        let s3 = reqwest::Url::parse("https://my-bucket.s3.us-west-2.amazonaws.com/a.tif").unwrap();
        let unknown = reqwest::Url::parse("https://evil.example.com/a.tif").unwrap();
        let nip_io = reqwest::Url::parse("https://127.0.0.1.nip.io/a.tif").unwrap();
        let lan_proxy =
            ProxyPolicy::Manual(insar_core::ManualProxy::new("192.168.1.2", 7890).unwrap());

        let no_sys_proxy =
            |_: &str, _: &str, _: u16| -> Result<Option<String>, String> { Ok(None) };
        let os_sys_proxy = |_: &str, _: &str, _: u16| -> Result<Option<String>, String> {
            Ok(Some("http://192.168.1.2:7890".to_owned()))
        };
        let dns_unavailable = |_: &str, _: u16| -> std::io::Result<Vec<SocketAddr>> {
            Err(std::io::Error::other("proxy-only network"))
        };
        let dns_tun = |_: &str, port: u16| -> std::io::Result<Vec<SocketAddr>> {
            Ok(vec![SocketAddr::from(([198, 18, 0, 99], port))])
        };
        let dns_loopback = |_: &str, port: u16| -> std::io::Result<Vec<SocketAddr>> {
            Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
        };

        // 1. OS System proxy + unreachable local DNS (PIT-006) succeeds for trusted open-science & storage hosts
        assert!(build_hop_client_with_resolvers(
            &zenodo,
            ProxyPolicy::System,
            Duration::from_secs(5),
            false,
            &os_sys_proxy,
            &dns_unavailable,
        )
        .is_ok());
        assert!(build_hop_client_with_resolvers(
            &s3,
            ProxyPolicy::System,
            Duration::from_secs(5),
            false,
            &os_sys_proxy,
            &dns_tun,
        )
        .is_ok());

        // 2. LAN ManualProxy + TUN Fake-IP succeeds for trusted zenodo.org
        assert!(build_hop_client_with_resolvers(
            &zenodo,
            lan_proxy,
            Duration::from_secs(5),
            false,
            &no_sys_proxy,
            &dns_tun,
        )
        .is_ok());

        // 3. Unknown host under unpinnable LAN ManualProxy MUST fail closed
        let err_unknown = build_hop_client_with_resolvers(
            &unknown,
            lan_proxy,
            Duration::from_secs(5),
            false,
            &no_sys_proxy,
            &dns_unavailable,
        )
        .expect_err("unknown host under unpinned proxy must be blocked");
        assert_eq!(err_unknown.code, "OPEN_SCIENCE_BLOCKED_URL");

        // 4. Local DNS returning loopback/private IP MUST fail closed even under active proxy
        let err_nip = build_hop_client_with_resolvers(
            &nip_io,
            lan_proxy,
            Duration::from_secs(5),
            false,
            &no_sys_proxy,
            &dns_loopback,
        )
        .expect_err("domain resolving to 127.0.0.1 must be blocked even under proxy");
        assert_eq!(err_nip.code, "OPEN_SCIENCE_BLOCKED_URL");

        // 5. Direct route (System with no active proxy) + TUN Fake-IP succeeds without pinning Fake-IP
        assert!(build_hop_client_with_resolvers(
            &zenodo,
            ProxyPolicy::System,
            Duration::from_secs(5),
            false,
            &no_sys_proxy,
            &dns_tun,
        )
        .is_ok());

        // 6. PIT-006: under 127.0.0.1:7890 proxy with poisoned local DNS (loopback OR public sinkhole IP),
        //    trusted zenodo.org MUST bypass local DNS & IpPinnedConnectProxyGuard (guard.is_none()) so
        //    the upstream proxy receives the real domain name in CONNECT.
        let local_clash =
            ProxyPolicy::Manual(insar_core::ManualProxy::new("127.0.0.1", 7890).unwrap());
        let dns_sinkhole = |_: &str, port: u16| -> std::io::Result<Vec<SocketAddr>> {
            Ok(vec![SocketAddr::from(([31, 13, 66, 1], port))])
        };
        let (_c1, g1) = build_hop_client_with_resolvers(
            &zenodo,
            local_clash,
            Duration::from_secs(5),
            false,
            &no_sys_proxy,
            &dns_loopback,
        )
        .expect(
            "trusted zenodo.org under 127.0.0.1:7890 proxy must tolerate loopback-poisoned DNS",
        );
        assert!(
            g1.is_none(),
            "trusted zenodo.org under proxy must use domain CONNECT (guard.is_none())"
        );
        let (_c2, g2) = build_hop_client_with_resolvers(
            &zenodo,
            local_clash,
            Duration::from_secs(5),
            false,
            &no_sys_proxy,
            &dns_sinkhole,
        )
        .expect(
            "trusted zenodo.org under 127.0.0.1:7890 proxy must tolerate sinkhole-poisoned DNS",
        );
        assert!(
            g2.is_none(),
            "trusted zenodo.org under proxy must not pin sinkhole IP via IpPinnedConnectProxyGuard"
        );

        // 7. Strict S3 & HTTPS:443 allowlist checks: `.vpce.amazonaws.com`, non-S3 AWS hosts, and non-443 MUST NOT match
        assert!(is_trusted_open_science_proxy_host(&s3));
        assert!(is_trusted_open_science_proxy_host(
            &reqwest::Url::parse("https://s3.amazonaws.com/bucket/key.tif").unwrap()
        ));
        assert!(is_trusted_open_science_proxy_host(
            &reqwest::Url::parse("https://bucket.s3-accelerate.amazonaws.com/key.tif").unwrap()
        ));
        assert!(is_trusted_open_science_proxy_host(
            &reqwest::Url::parse("https://bucket.s3-us-west-2.amazonaws.com/key.tif").unwrap()
        ));
        let vpce = reqwest::Url::parse(
            "https://vpce-0123456789abcdef-abc.s3.us-east-1.vpce.amazonaws.com/key.tif",
        )
        .unwrap();
        assert!(
            !is_trusted_open_science_proxy_host(&vpce),
            ".vpce.amazonaws.com must NOT be admitted by open-science proxy allowlist"
        );
        assert!(
            !is_trusted_open_science_proxy_host(
                &reqwest::Url::parse("https://ec2-10-0-0-1.compute-1.amazonaws.com/key.tif")
                    .unwrap()
            ),
            "non-S3 amazonaws.com host must NOT be admitted"
        );
        assert!(
            !is_trusted_open_science_proxy_host(
                &reqwest::Url::parse("https://zenodo.org:8443/records/1/files/a.tif").unwrap()
            ),
            "non-443 port must NOT be admitted by open-science proxy allowlist"
        );
    }
}
