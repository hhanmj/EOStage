use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use insar_agent::session::StoreAccess;
use insar_core::ProxyPolicy;
use insar_provider::network_proxy::blocking_builder_with_proxy;
use insar_provider::open_science::{
    embedded_arcgis_layers, embedded_ckan_portals, embedded_curated_picks, owid_inspect_chart,
    owid_sidecar_json, query_arcgis_layer, resolve_open_science_files, search_open_science,
    validate_owid_slug, validate_public_https_url, ArcgisLayerQueryRequest, ArcgisLayerQueryResult,
    ArcgisLayerSpec, CkanPortalSpec, CuratedGeosciencePick, OpenScienceClientConfig,
    OpenScienceError, OpenScienceFilesRequest, OpenScienceFilesResponse, OpenScienceSearchRequest,
    OpenScienceSearchResponse, OwidChartMetadata,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenScienceCuratedProviderSummary {
    pub provider_id: String,
    pub publisher: String,
    pub pick_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenScienceRegistriesResponse {
    pub ckan_portals: Vec<CkanPortalSpec>,
    pub arcgis_layers: Vec<ArcgisLayerSpec>,
    pub curated_providers: Vec<OpenScienceCuratedProviderSummary>,
    pub curated_picks: Vec<CuratedGeosciencePick>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwidMaterializedResult {
    pub workspace_id: String,
    pub slug: String,
    pub title: String,
    pub citation: String,
    pub units: Vec<String>,
    pub csv_saved_path: String,
    pub csv_relative_path: String,
    pub meta_saved_path: String,
    pub meta_relative_path: String,
    pub csv_bytes_written: u64,
    pub csv_sha256: String,
    pub meta_bytes_written: u64,
    pub retrieved_at_utc: String,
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

fn ensure_confined_subdir(workspace_root: &Path, subdirs: &[&str]) -> Result<PathBuf, ShellError> {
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
    for &seg in subdirs {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains(':')
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(open_science_err(
                "OPEN_SCIENCE_INVALID_FILENAME",
                "open_science.invalid_request",
                format!("unsafe download subdirectory segment '{seg}'"),
            ));
        }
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

#[allow(dead_code)]
fn ensure_confined_download_dir(workspace_root: &Path) -> Result<PathBuf, ShellError> {
    ensure_confined_subdir(workspace_root, &["downloads", "open_science"])
}

#[derive(Debug, Clone)]
pub(crate) struct DownloadLimits {
    pub(crate) max_bytes: u64,
    pub(crate) idle_timeout: Duration,
    pub(crate) allow_loopback: bool,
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
    "catalog.data.gov",
    "open.canada.ca",
    "ourworldindata.org",
    "services.arcgis.com",
    "geo.dot.gov",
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

pub(crate) fn download_open_science_file_core(
    request: &OpenScienceDownloadFileRequest,
    workspace_id: &str,
    workspace_root: &Path,
    proxy_policy: ProxyPolicy,
    limits: &DownloadLimits,
) -> Result<OpenScienceDownloadFileResult, ShellError> {
    download_open_science_file_to_subdir_core(
        request,
        workspace_id,
        workspace_root,
        &["downloads", "open_science"],
        false,
        proxy_policy,
        limits,
    )
}

fn validate_csv_partial_file(partial_path: &Path, bytes_written: u64) -> Result<(), ShellError> {
    if bytes_written == 0 {
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_CSV",
            "open_science.upstream_error",
            "downloaded OWID CSV payload is empty",
        ));
    }
    let mut file = fs::File::open(partial_path).map_err(|err| {
        open_science_err(
            "OPEN_SCIENCE_IO_ERROR",
            "open_science.invalid_request",
            format!("failed to inspect downloaded CSV file: {err}"),
        )
    })?;
    let mut head = [0u8; 8192];
    let n = file.read(&mut head).map_err(|err| {
        open_science_err(
            "OPEN_SCIENCE_IO_ERROR",
            "open_science.invalid_request",
            format!("failed to read downloaded CSV header: {err}"),
        )
    })?;
    let slice = &head[..n];
    if slice.contains(&0) {
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_CSV",
            "open_science.upstream_error",
            "downloaded OWID CSV contains binary NUL bytes",
        ));
    }
    // Trim trailing partial UTF-8 sequence only when we hit the 8 KiB probe cap.
    let valid_text = match std::str::from_utf8(slice) {
        Ok(s) => s,
        Err(err) if n == head.len() && err.error_len().is_none() => {
            std::str::from_utf8(&slice[..err.valid_up_to()]).map_err(|_| {
                open_science_err(
                    "OPEN_SCIENCE_INVALID_CSV",
                    "open_science.upstream_error",
                    "downloaded OWID CSV is not valid UTF-8",
                )
            })?
        }
        Err(_) => {
            return Err(open_science_err(
                "OPEN_SCIENCE_INVALID_CSV",
                "open_science.upstream_error",
                "downloaded OWID CSV is not valid UTF-8",
            ));
        }
    };
    let trimmed = valid_text.trim_start_matches('\u{feff}').trim_start();
    let head_lc = trimmed.get(..32).unwrap_or(trimmed).to_ascii_lowercase();
    if head_lc.starts_with("<!doctype") || head_lc.starts_with("<html") {
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_CSV",
            "open_science.upstream_error",
            "downloaded OWID CSV endpoint returned an HTML page instead of CSV",
        ));
    }
    let first_line = trimmed.lines().next().unwrap_or("").trim();
    if first_line.is_empty() || !first_line.contains(',') {
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_CSV",
            "open_science.upstream_error",
            "downloaded OWID CSV is missing a valid comma-separated header row",
        ));
    }
    Ok(())
}

pub(crate) fn download_open_science_file_to_subdir_core(
    request: &OpenScienceDownloadFileRequest,
    workspace_id: &str,
    workspace_root: &Path,
    subdirs: &[&str],
    require_valid_csv_header: bool,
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

    // Create confined `<workspace_root>/<subdirs...>/` only after HTTP 2xx.
    let dest_dir = ensure_confined_subdir(workspace_root, subdirs)?;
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

    if require_valid_csv_header {
        if let Err(err) = validate_csv_partial_file(&partial_path, bytes_written) {
            let _ = fs::remove_file(&partial_path);
            return Err(err);
        }
    }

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
        relative_path: format!("{}/{published_filename}", subdirs.join("/")),
        filename: published_filename,
        bytes_written,
        checksum_status,
        computed_sha256,
        computed_md5,
        expected_checksum: request.checksum.clone(),
    })
}

fn write_bytes_atomic_confined(
    dest_dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<(PathBuf, String), ShellError> {
    let clean_name = sanitize_open_science_filename(filename)?;
    let seq = PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let partial_path = dest_dir.join(format!(
        ".{clean_name}.{}.{seq}.partial",
        std::process::id()
    ));
    let write_res = (|| -> Result<(), ShellError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial_path)
            .map_err(|err| {
                open_science_err(
                    "OPEN_SCIENCE_IO_ERROR",
                    "open_science.invalid_request",
                    format!("failed to create staging file: {err}"),
                )
            })?;
        file.write_all(bytes).map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_IO_ERROR",
                "open_science.invalid_request",
                format!("failed to write staging file: {err}"),
            )
        })?;
        file.sync_all().map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_IO_ERROR",
                "open_science.invalid_request",
                format!("failed to sync staging file: {err}"),
            )
        })?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&partial_path);
        return Err(err);
    }
    match publish_partial_file_without_clobber(dest_dir, &partial_path, &clean_name) {
        Ok(published) => Ok(published),
        Err(err) => {
            let _ = fs::remove_file(&partial_path);
            Err(err)
        }
    }
}

pub(crate) fn list_open_science_registries_core(
) -> Result<OpenScienceRegistriesResponse, ShellError> {
    let ckan_portals = embedded_ckan_portals().map_err(map_open_science_error)?;
    let arcgis_layers = embedded_arcgis_layers().map_err(map_open_science_error)?;
    let curated_picks = embedded_curated_picks().map_err(map_open_science_error)?;

    let mut provider_map: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for pick in &curated_picks {
        let entry = provider_map
            .entry(pick.provider_id.clone())
            .or_insert_with(|| (pick.publisher.clone(), 0));
        entry.1 = entry.1.saturating_add(1);
    }
    let curated_providers = provider_map
        .into_iter()
        .map(
            |(provider_id, (publisher, pick_count))| OpenScienceCuratedProviderSummary {
                provider_id,
                publisher,
                pick_count,
            },
        )
        .collect();

    Ok(OpenScienceRegistriesResponse {
        ckan_portals,
        arcgis_layers,
        curated_providers,
        curated_picks,
    })
}

pub(crate) fn inspect_owid_with_policy(
    slug: &str,
    proxy_policy: ProxyPolicy,
) -> Result<OwidChartMetadata, ShellError> {
    let clean_slug = validate_owid_slug(slug).map_err(map_open_science_error)?;
    let config = OpenScienceClientConfig::default().with_proxy_policy(proxy_policy);
    owid_inspect_chart(&clean_slug, &config).map_err(map_open_science_error)
}

pub(crate) fn materialize_owid_to_workspace_core(
    slug: &str,
    workspace_id: &str,
    workspace_root: &Path,
    config: &OpenScienceClientConfig,
    limits: &DownloadLimits,
) -> Result<OwidMaterializedResult, ShellError> {
    // Redline 1: validate slug & workspace root before any network or disk side effect.
    let clean_slug = validate_owid_slug(slug).map_err(map_open_science_error)?;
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

    let meta = owid_inspect_chart(&clean_slug, config).map_err(map_open_science_error)?;
    let csv_req = OpenScienceDownloadFileRequest {
        download_url: meta.csv_url.clone(),
        filename: format!("{clean_slug}.csv"),
        checksum: None,
        expected_size_bytes: None,
        workspace_id: Some(workspace_id.to_owned()),
        dataset_id: Some(format!("owid:{clean_slug}")),
    };
    let csv_res = download_open_science_file_to_subdir_core(
        &csv_req,
        workspace_id,
        workspace_root,
        &["downloads", "open_science", "owid"],
        true,
        config.proxy_policy,
        limits,
    )?;

    let retrieved_at_utc = Utc::now().to_rfc3339();
    let sidecar_val = owid_sidecar_json(&meta, &csv_res.computed_sha256, &retrieved_at_utc);
    let sidecar_bytes = serde_json::to_vec_pretty(&sidecar_val).map_err(|err| {
        let _ = fs::remove_file(&csv_res.saved_path);
        open_science_err(
            "OPEN_SCIENCE_IO_ERROR",
            "open_science.invalid_request",
            format!("failed to serialize OWID sidecar metadata: {err}"),
        )
    })?;

    let dest_dir = ensure_confined_subdir(workspace_root, &["downloads", "open_science", "owid"])?;
    let meta_stem = csv_res.filename.strip_suffix(".csv").unwrap_or(&clean_slug);
    let meta_filename = format!("{meta_stem}.meta.json");
    let (meta_published_path, meta_published_name) =
        match write_bytes_atomic_confined(&dest_dir, &meta_filename, &sidecar_bytes) {
            Ok(pair) => pair,
            Err(err) => {
                let _ = fs::remove_file(&csv_res.saved_path);
                return Err(err);
            }
        };

    let mut units = Vec::new();
    for col in &meta.columns {
        if let Some(u) = col.unit.as_deref().filter(|s| !s.is_empty()) {
            if !units
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(u))
            {
                units.push(u.to_owned());
            }
        }
    }

    let meta_display_path = crate::local_file_actions::windows_display_path(&meta_published_path);
    Ok(OwidMaterializedResult {
        workspace_id: workspace_id.to_owned(),
        slug: meta.slug,
        title: meta.title,
        citation: meta.citation,
        units,
        csv_saved_path: csv_res.saved_path,
        csv_relative_path: csv_res.relative_path,
        meta_saved_path: meta_display_path.to_string_lossy().into_owned(),
        meta_relative_path: format!("downloads/open_science/owid/{meta_published_name}"),
        csv_bytes_written: csv_res.bytes_written,
        csv_sha256: csv_res.computed_sha256,
        meta_bytes_written: sidecar_bytes.len() as u64,
        retrieved_at_utc,
    })
}

fn arcgis_query_short_hash(request: &ArcgisLayerQueryRequest) -> String {
    let key = serde_json::json!({
        "layer_id": request.layer_id.trim().to_ascii_lowercase(),
        "bbox": request.bbox,
        "aoi_geojson": request.aoi_geojson,
        "where_clause": request.where_clause.as_deref().map(str::trim),
        "out_fields": request.out_fields,
        "max_features": request.max_features,
    });
    let bytes = serde_json::to_vec(&key).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(12);
    for b in &digest[..6] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub(crate) fn query_and_persist_arcgis_layer_core(
    request: &ArcgisLayerQueryRequest,
    workspace_root: Option<&Path>,
    config: &OpenScienceClientConfig,
) -> Result<(ArcgisLayerQueryResult, Option<PathBuf>), ShellError> {
    // Redline 1: validate workspace_root upfront when persistence is requested.
    if request.save_to_workspace {
        let Some(ws_root) = workspace_root else {
            return Err(open_science_err(
                "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                "open_science.invalid_request",
                "workspace root required to persist ArcGIS GeoJSON",
            ));
        };
        let meta = fs::symlink_metadata(ws_root).map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                "open_science.invalid_request",
                format!("workspace root unavailable: {err}"),
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(open_science_err(
                "OPEN_SCIENCE_SYMLINK_REJECTED",
                "open_science.invalid_request",
                "workspace root must be a real non-symlink directory",
            ));
        }
    }

    let mut result = query_arcgis_layer(request, config).map_err(map_open_science_error)?;
    if !request.save_to_workspace {
        return Ok((result, None));
    }

    let ws_root = workspace_root.ok_or_else(|| {
        open_science_err(
            "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
            "open_science.invalid_request",
            "workspace root required to persist ArcGIS GeoJSON",
        )
    })?;
    let dest_dir = ensure_confined_subdir(ws_root, &["downloads", "open_science", "arcgis"])?;
    let short_hash = arcgis_query_short_hash(request);
    let safe_layer_id = sanitize_open_science_filename(&result.layer_id)?;
    let filename = format!("{safe_layer_id}_{short_hash}.geojson");
    let geojson_bytes = serde_json::to_vec(&result.feature_collection).map_err(|err| {
        open_science_err(
            "OPEN_SCIENCE_IO_ERROR",
            "open_science.invalid_request",
            format!("failed to serialize ArcGIS GeoJSON: {err}"),
        )
    })?;
    let (published_path, published_name) =
        write_bytes_atomic_confined(&dest_dir, &filename, &geojson_bytes)?;
    result.workspace_relative_path =
        Some(format!("downloads/open_science/arcgis/{published_name}"));
    Ok((result, Some(published_path)))
}

pub(crate) fn resolve_open_science_download_root(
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

/// Unified workspace Open Science base-root resolver shared across desktop IPC
/// (`open_science_download_file_to_workspace`, `open_science_download_owid_to_workspace`,
/// `open_science_query_arcgis_layer`), Agent materialization (`open_science_materialize`),
/// and `geo_compute` Zone-R read-only mounts so Default Workspace (`root_dir == None`)
/// and named project workspaces always target the exact same `downloads/open_science` root.
pub(crate) fn resolve_workspace_open_science_root(
    ws: &insar_agent::WorkspaceRecord,
    default_export_root: Option<&str>,
) -> Result<PathBuf, ShellError> {
    let clean_default = default_export_root.map(str::trim).filter(|s| !s.is_empty());
    resolve_open_science_download_root(ws.root_dir.as_deref(), clean_default)
}

pub(crate) fn map_open_science_error(err: OpenScienceError) -> ShellError {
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
                let root =
                    resolve_workspace_open_science_root(&ws, default_export_root.as_deref())?;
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

fn resolve_and_prepare_workspace_for_ipc(
    app: &tauri::AppHandle,
    requested_workspace_id: Option<&str>,
    requested_workspace_root: Option<&str>,
    default_export_root: Option<&str>,
) -> Result<(String, PathBuf), ShellError> {
    let agent_state = app.state::<AgentHostState>();
    let data_root = agent_state.application().data_root();
    let preferred_ws_id = requested_workspace_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            agent_state
                .host()
                .ok()
                .and_then(|h| h.active_workspace_id())
        });

    let (ws_id, authorized_root, all_authorized_roots) = agent_state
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
            let primary_root = resolve_workspace_open_science_root(&ws, default_export_root)?;
            let mut allowed = vec![primary_root.clone()];
            if let Ok(all_ws) = store.list_workspaces(false) {
                for item in all_ws {
                    if let Some(dir) = item
                        .root_dir
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let p = PathBuf::from(dir);
                        if !crate::local_file_actions::sensitive_reason(&p) {
                            allowed.push(p);
                        }
                    }
                }
            }
            if let Ok(fallback) = crate::local_file_actions::resolve_workbench_export_directory(
                None,
                default_export_root,
            ) {
                allowed.push(fallback);
            }
            Ok::<_, ShellError>((ws_id, primary_root, allowed))
        })
        .map_err(agent_error)??;

    let workspace_root = if let Some(explicit_raw) = requested_workspace_root
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let candidate = PathBuf::from(explicit_raw);
        if crate::local_file_actions::sensitive_reason(&candidate) {
            return Err(open_science_err(
                "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                "open_science.invalid_request",
                "explicit workspace_root points to a restricted directory",
            ));
        }
        let cand_meta = fs::symlink_metadata(&candidate).map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                "open_science.invalid_request",
                format!("explicit workspace_root unavailable: {err}"),
            )
        })?;
        if cand_meta.file_type().is_symlink() || !cand_meta.is_dir() {
            return Err(open_science_err(
                "OPEN_SCIENCE_SYMLINK_REJECTED",
                "open_science.invalid_request",
                "workspace root must be a real non-symlink directory",
            ));
        }
        let cand_canon = fs::canonicalize(&candidate).map_err(|err| {
            open_science_err(
                "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                "open_science.invalid_request",
                format!("failed to canonicalize explicit workspace_root: {err}"),
            )
        })?;
        let is_authorized = all_authorized_roots.iter().any(|allowed_root| {
            fs::canonicalize(allowed_root)
                .map(|c| c == cand_canon)
                .unwrap_or(false)
        });
        if !is_authorized {
            return Err(open_science_err(
                "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                "open_science.invalid_request",
                "explicit workspace_root is outside authorized project workspaces",
            ));
        }
        cand_canon
    } else {
        match fs::symlink_metadata(&authorized_root) {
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
                fs::create_dir_all(&authorized_root).map_err(|err| {
                    open_science_err(
                        "OPEN_SCIENCE_WORKSPACE_UNAVAILABLE",
                        "open_science.invalid_request",
                        format!("failed to prepare workspace directory: {err}"),
                    )
                })?;
            }
        }
        authorized_root
    };

    Ok((ws_id, workspace_root))
}

fn record_exported_output(app: &tauri::AppHandle, saved_path: &Path) {
    let agent_state = app.state::<AgentHostState>();
    agent_state.record_exported_file(saved_path.to_path_buf());
    if let (Some(parent), Some(verified_dirs)) = (
        saved_path.parent(),
        app.try_state::<crate::local_file_actions::VerifiedLocalOutputDirectories>(),
    ) {
        verified_dirs.record(parent);
    }
}

#[tauri::command]
pub async fn open_science_list_registries(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
) -> Result<OpenScienceRegistriesResponse, ShellError> {
    validate_application_window(&window)?;
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = proxy_policy;
        list_open_science_registries_core()
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn open_science_inspect_owid(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    slug: String,
) -> Result<OwidChartMetadata, ShellError> {
    validate_application_window(&window)?;
    let clean_slug = validate_owid_slug(&slug).map_err(map_open_science_error)?;
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || {
        inspect_owid_with_policy(&clean_slug, proxy_policy)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn open_science_download_owid_to_workspace(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    slug: String,
    workspace_root: Option<String>,
    workspace_id: Option<String>,
) -> Result<OwidMaterializedResult, ShellError> {
    validate_application_window(&window)?;
    // Redline 1: validate slug before any network, store, or disk side effect.
    let clean_slug = validate_owid_slug(&slug).map_err(map_open_science_error)?;
    let proxy_policy = state.ordinary_proxy_policy();
    let default_export_root = crate::agent::default_agent_export_root(&state);
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, resolved_root) = resolve_and_prepare_workspace_for_ipc(
            &app,
            workspace_id.as_deref(),
            workspace_root.as_deref(),
            default_export_root.as_deref(),
        )?;
        let config = OpenScienceClientConfig::default().with_proxy_policy(proxy_policy);
        let res = materialize_owid_to_workspace_core(
            &clean_slug,
            &ws_id,
            &resolved_root,
            &config,
            &DownloadLimits::default(),
        )?;
        record_exported_output(&app, Path::new(&res.csv_saved_path));
        record_exported_output(&app, Path::new(&res.meta_saved_path));
        Ok(res)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn open_science_query_arcgis_layer(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: ArcgisLayerQueryRequest,
) -> Result<ArcgisLayerQueryResult, ShellError> {
    validate_application_window(&window)?;
    // Redline 1: validate basic request fields before spawning any work.
    if request.layer_id.trim().is_empty() {
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_REQUEST",
            "open_science.invalid_request",
            "ArcGIS layer_id must not be empty",
        ));
    }
    if request.bbox.is_none() && request.aoi_geojson.is_none() {
        return Err(open_science_err(
            "OPEN_SCIENCE_INVALID_REQUEST",
            "open_science.invalid_request",
            "ArcGIS spatial query requires bbox or aoi_geojson",
        ));
    }
    let proxy_policy = state.ordinary_proxy_policy();
    let default_export_root = crate::agent::default_agent_export_root(&state);
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let workspace_root = if request.save_to_workspace {
            let (_ws_id, resolved_root) = resolve_and_prepare_workspace_for_ipc(
                &app,
                request.workspace_id.as_deref(),
                None,
                default_export_root.as_deref(),
            )?;
            Some(resolved_root)
        } else {
            None
        };
        let config = OpenScienceClientConfig::default().with_proxy_policy(proxy_policy);
        let (result, persisted_path) =
            query_and_persist_arcgis_layer_core(&request, workspace_root.as_deref(), &config)?;
        if let Some(saved_path) = persisted_path {
            record_exported_output(&app, &saved_path);
        }
        Ok(result)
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

    #[test]
    fn phase2_trusted_proxy_allowlist_and_embedded_registries_valid() {
        for host in [
            "https://catalog.data.gov/api/3/action/package_search",
            "https://open.canada.ca/data/api/3/action/package_search",
            "https://ourworldindata.org/grapher/co2.csv",
            "https://services.arcgis.com/xOi1kZaI0eWDREZv/ArcGIS/rest/services/NTAD_National_Bridge_Inventory/FeatureServer/0/query",
            "https://geo.dot.gov/server/rest/services/Hosted/Natural_Gas_Pipelines_US_EIA/FeatureServer/0/query",
        ] {
            let url = reqwest::Url::parse(host).unwrap();
            assert!(
                is_trusted_open_science_proxy_host(&url),
                "expected Tier-1 HTTPS:443 host to be trusted: {host}"
            );
        }

        for blocked in [
            "http://catalog.data.gov/api/3/action/package_search",
            "https://catalog.data.gov:8443/api/3/action/package_search",
            "https://127.0.0.1/grapher/co2.csv",
            "https://10.0.0.5/FeatureServer/0/query",
            "https://vpce-abc123.s3.us-east-1.vpce.amazonaws.com/file.tif",
        ] {
            let url = reqwest::Url::parse(blocked).unwrap();
            assert!(
                !is_trusted_open_science_proxy_host(&url),
                "expected non-Tier-1/private/vpce URL to be rejected: {blocked}"
            );
        }

        let registries = list_open_science_registries_core().expect("embedded registries");
        assert!(registries
            .ckan_portals
            .iter()
            .any(|p| p.id == "data_gov_us"));
        assert!(registries
            .arcgis_layers
            .iter()
            .any(|l| l.id == "ntad_bridges"));
        assert!(registries
            .arcgis_layers
            .iter()
            .any(|l| l.id == "ntad_railways"));
        assert!(registries
            .curated_providers
            .iter()
            .any(|p| p.provider_id == "pangaea"));
        assert!(registries
            .curated_providers
            .iter()
            .any(|p| p.provider_id == "bodc"));
        assert!(registries
            .curated_providers
            .iter()
            .any(|p| p.provider_id == "fao"));
    }

    #[test]
    fn open_science_owid_materialize_writes_csv_and_meta_sidecar_confined() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let ws = std::env::temp_dir().join(format!(
            "eostage-os-owid-{}-{}",
            std::process::id(),
            PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&ws).unwrap();

        let limits = DownloadLimits {
            max_bytes: 1024 * 1024,
            idle_timeout: Duration::from_secs(10),
            allow_loopback: true,
        };

        // 1. Invalid slug fails closed with ZERO disk side effects
        let bad_err = materialize_owid_to_workspace_core(
            "../evil",
            "ws-owid",
            &ws,
            &OpenScienceClientConfig::default(),
            &limits,
        )
        .expect_err("traversal slug must fail closed");
        assert_eq!(bad_err.code, "OPEN_SCIENCE_INVALID_REQUEST");
        assert!(!ws.join("downloads").exists());

        // 2. Valid OWID metadata + CSV materializes atomic paired files
        let meta_body = r#"{
            "chart": {
                "title": "Annual CO2 Emissions",
                "subtitle": "Measured in tonnes",
                "citation": "Global Carbon Project (2025)",
                "license": "CC-BY-4.0"
            },
            "dateDownloaded": "2026-01-15",
            "columns": {
                "co2": {
                    "titleShort": "Annual CO2",
                    "unit": "tonnes",
                    "shortUnit": "t",
                    "timespan": "1950-2024"
                }
            }
        }"#;
        let csv_body = "Entity,Code,Year,co2\nWorld,OWID_WRL,2024,37000000000\n";
        let meta_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            meta_body.len(),
            meta_body
        );
        let csv_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            csv_body.len(),
            csv_body
        );
        let html_resp = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 26\r\nConnection: close\r\n\r\n<!DOCTYPE html><html></html>";

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let meta_resp_2 = meta_resp.clone();
        let server = thread::spawn(move || {
            let responses = [meta_resp, csv_resp, meta_resp_2, html_resp.to_owned()];
            for resp in responses {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            }
        });

        let config = OpenScienceClientConfig {
            owid_base_url: format!("http://{addr}"),
            allow_loopback_base_urls: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        };

        let result = materialize_owid_to_workspace_core(
            "annual-co2-emissions",
            "ws-owid",
            &ws,
            &config,
            &limits,
        )
        .expect("OWID materialization succeeds");

        assert_eq!(
            result.csv_relative_path,
            "downloads/open_science/owid/annual-co2-emissions.csv"
        );
        assert_eq!(
            result.meta_relative_path,
            "downloads/open_science/owid/annual-co2-emissions.meta.json"
        );
        assert_eq!(result.citation, "Global Carbon Project (2025)");
        assert_eq!(result.units, vec!["tonnes".to_owned()]);
        assert_eq!(result.csv_bytes_written, csv_body.len() as u64);

        let csv_disk = fs::read_to_string(&result.csv_saved_path).unwrap();
        assert_eq!(csv_disk, csv_body);
        let meta_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&result.meta_saved_path).unwrap()).unwrap();
        assert_eq!(meta_disk["schema_version"], "eostage.owid_sidecar.v1");
        assert_eq!(meta_disk["sha256"], result.csv_sha256);
        assert_eq!(meta_disk["citation"], "Global Carbon Project (2025)");

        // 3. HTML masquerading as CSV is rejected before publish
        let html_err = materialize_owid_to_workspace_core(
            "html-error-chart",
            "ws-owid",
            &ws,
            &config,
            &limits,
        )
        .expect_err("HTML payload must be rejected");
        assert_eq!(html_err.code, "OPEN_SCIENCE_INVALID_CSV");
        assert!(!ws
            .join("downloads/open_science/owid/html-error-chart.csv")
            .exists());
        assert!(!ws
            .join("downloads/open_science/owid/html-error-chart.meta.json")
            .exists());

        server.join().unwrap();
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn open_science_arcgis_query_persists_confined_geojson_and_reports_truncation() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let ws = std::env::temp_dir().join(format!(
            "eostage-os-arcgis-{}-{}",
            std::process::id(),
            PARTIAL_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&ws).unwrap();

        let geojson_body = r#"{
            "type": "FeatureCollection",
            "exceededTransferLimit": true,
            "features": [
                {
                    "type": "Feature",
                    "id": 101,
                    "geometry": {"type": "Point", "coordinates": [-122.25, 37.80]},
                    "properties": {"OBJECTID": 101, "FACILITY_CARRIED_007": "BAY BRIDGE"}
                },
                {
                    "type": "Feature",
                    "id": 102,
                    "geometry": {"type": "Point", "coordinates": [-122.24, 37.81]},
                    "properties": {"OBJECTID": 102, "FACILITY_CARRIED_007": "OAKLAND SPAN"}
                }
            ]
        }"#;
        let http_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/geo+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            geojson_body.len(),
            geojson_body
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let resp2 = http_resp.clone();
        let server = thread::spawn(move || {
            for r in [http_resp, resp2] {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(r.as_bytes());
                    let _ = stream.flush();
                }
            }
        });

        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: ProxyPolicy::Direct,
            arcgis_metadata_cache_ttl: Duration::ZERO,
            arcgis_layers_override: Some(vec![ArcgisLayerSpec {
                id: "ntad_bridges".into(),
                portal_id: "bts_ntad".into(),
                display_name: "NTAD Bridges".into(),
                publisher: "BTS".into(),
                category: "linear_infrastructure".into(),
                geometry_type: "Point".into(),
                service_url: format!("http://{addr}/FeatureServer/0"),
                out_fields: vec!["OBJECTID".into(), "FACILITY_CARRIED_007".into()],
                default_max_record_count: 1000,
                default_style: insar_provider::open_science::ArcgisLayerStyle {
                    color: "#f59e0b".into(),
                    radius: Some(4.0),
                    width: None,
                },
            }]),
            ..Default::default()
        };

        // 1. Read-only query (save_to_workspace = false) creates zero files
        let (preview_res, preview_path) = query_and_persist_arcgis_layer_core(
            &ArcgisLayerQueryRequest {
                layer_id: "ntad_bridges".into(),
                bbox: Some([-122.5, 37.5, -122.0, 38.0]),
                max_features: Some(1),
                save_to_workspace: false,
                ..Default::default()
            },
            None,
            &config,
        )
        .expect("read-only ArcGIS query succeeds");
        assert!(preview_path.is_none());
        assert!(preview_res.workspace_relative_path.is_none());
        assert_eq!(preview_res.feature_count, 1);
        assert!(preview_res.truncated);
        assert!(preview_res.truncation_reason.is_some());
        assert!(!ws.join("downloads").exists());

        // 2. Persisted query (save_to_workspace = true) writes confined GeoJSON
        let (saved_res, saved_path) = query_and_persist_arcgis_layer_core(
            &ArcgisLayerQueryRequest {
                layer_id: "ntad_bridges".into(),
                bbox: Some([-122.5, 37.5, -122.0, 38.0]),
                max_features: Some(1),
                save_to_workspace: true,
                ..Default::default()
            },
            Some(&ws),
            &config,
        )
        .expect("persisted ArcGIS query succeeds");
        let persisted = saved_path.expect("persisted geojson path");
        assert!(persisted.exists());
        let rel = saved_res
            .workspace_relative_path
            .as_deref()
            .expect("relative path set");
        assert!(rel.starts_with("downloads/open_science/arcgis/ntad_bridges_"));
        assert!(rel.ends_with(".geojson"));
        assert!(saved_res.truncated);
        assert_eq!(saved_res.default_style.color, "#f59e0b");

        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&persisted).unwrap()).unwrap();
        assert_eq!(parsed["type"], "FeatureCollection");
        assert_eq!(parsed["features"].as_array().unwrap().len(), 1);

        server.join().unwrap();
        let _ = fs::remove_dir_all(&ws);
    }
}
