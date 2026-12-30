//! Unified HTTP redirect host-allowlist and SSRF validation for `insar-download`.

use insar_core::{dns_name_matches, ProxyPolicy};
use reqwest::Url;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// Explicitly allowed public science, provider, and cloud object-storage domain
/// suffixes when following redirects for unpolicied or generic transfer paths.
const PUBLIC_REDIRECT_ALLOWLIST_DOMAINS: &[&str] = &[
    "earthdata.nasa.gov",
    "earthdatacloud.nasa.gov",
    "eosdis.nasa.gov",
    "nasa.gov",
    "asf.alaska.edu",
    "amazonaws.com",
    "cloudfront.net",
    "blob.core.windows.net",
    "storage.googleapis.com",
    "storage.googleusercontent.com",
    "dataspace.copernicus.eu",
    "copernicus.eu",
    "usgs.gov",
    "nrsc.gov.in",
    "isro.gov.in",
    "esa.int",
    "gacos.net",
    "leeds.ac.uk",
    "jasmin.ac.uk",
    "nerc.ac.uk",
    "dlr.de",
    "opentopography.org",
    "geoboundaries.org",
    "unr.edu",
    "github.com",
    "githubusercontent.com",
    "huggingface.co",
    "hf.co",
];

const EARTHDATA_REDIRECT_ALLOWLIST_DOMAINS: &[&str] = &[
    "earthdata.nasa.gov",
    "earthdatacloud.nasa.gov",
    "eosdis.nasa.gov",
    "nasa.gov",
    "asf.alaska.edu",
    "amazonaws.com",
    "cloudfront.net",
];

const BHOONIDHI_ALLOWLIST_DOMAINS: &[&str] = &["nrsc.gov.in", "isro.gov.in"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NisarRangeRedirectAuth {
    None,
    Earthdata,
    Bhoonidhi,
}

fn normalized_domain(domain: &str) -> String {
    domain.trim_end_matches('.').to_ascii_lowercase()
}

pub(crate) fn dns_domain_matches(host: &str, allowed_suffix: &str) -> bool {
    let host = normalized_domain(host);
    let suffix = normalized_domain(allowed_suffix);
    if host.is_empty() || suffix.is_empty() {
        return false;
    }
    dns_name_matches(&host, &suffix)
}

fn parse_url_ip(url: &Url) -> Option<IpAddr> {
    let raw = url.host_str()?;
    let stripped = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw);
    stripped.parse::<IpAddr>().ok()
}

pub(crate) fn host_equals_normalized(a: &Url, b: &Url) -> bool {
    match (parse_url_ip(a), parse_url_ip(b)) {
        (Some(ia), Some(ib)) => ia == ib,
        (None, None) => match (a.host_str(), b.host_str()) {
            (Some(da), Some(db)) => normalized_domain(da) == normalized_domain(db),
            _ => false,
        },
        _ => false,
    }
}

pub(crate) fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && host_equals_normalized(a, b)
        && a.port_or_known_default() == b.port_or_known_default()
}

pub(crate) fn is_loopback_url(url: &Url) -> bool {
    if let Some(ip) = parse_url_ip(url) {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback(),
            IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
        };
    }
    url.host_str()
        .is_some_and(|d| normalized_domain(d) == "localhost")
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let [o0, o1, ..] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || ip.is_unspecified()
        || o0 == 0
        || (o0 == 100 && (64..=127).contains(&o1))
        || (o0 == 198 && (18..=19).contains(&o1))
        || o0 >= 240
}

fn is_disallowed_ipv6(v6: std::net::Ipv6Addr) -> bool {
    let segs = v6.segments();
    let is_documentation = segs[0] == 0x2001 && segs[1] == 0x0db8;
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_unique_local()
        || v6.is_unicast_link_local()
        || v6.is_multicast()
        || is_documentation
        || v6.to_ipv4_mapped().is_some_and(is_disallowed_ipv4)
}

pub(crate) fn is_disallowed_non_public_host(url: &Url) -> bool {
    if let Some(ip) = parse_url_ip(url) {
        return match ip {
            IpAddr::V4(v4) => is_disallowed_ipv4(v4),
            IpAddr::V6(v6) => is_disallowed_ipv6(v6),
        };
    }
    let Some(d) = url.host_str() else {
        return true;
    };
    let norm = normalized_domain(d);
    norm.is_empty()
        || !norm.contains('.')
        || norm == "localhost"
        || norm.ends_with(".localhost")
        || norm.ends_with(".local")
        || norm.ends_with(".internal")
}

fn redirect_base_checks(initial: &Url, candidate: &Url) -> bool {
    if !matches!(initial.scheme(), "http" | "https")
        || !matches!(candidate.scheme(), "http" | "https")
    {
        return false;
    }
    if initial.scheme() == "https" && candidate.scheme() != "https" {
        return false;
    }
    candidate.username().is_empty() && candidate.password().is_none()
}

fn candidate_uses_standard_port(candidate: &Url) -> bool {
    let expected_port = match candidate.scheme() {
        "https" => Some(443),
        "http" => Some(80),
        _ => None,
    };
    candidate.port_or_known_default() == expected_port
}

fn candidate_domain_in(candidate: &Url, allowlist: &[&str]) -> bool {
    if parse_url_ip(candidate).is_some() {
        return false;
    }
    let Some(domain) = candidate.host_str() else {
        return false;
    };
    allowlist
        .iter()
        .any(|allowed| dns_domain_matches(domain, allowed))
}

pub fn default_redirect_target_allowed(initial: &Url, candidate: &Url) -> bool {
    if !redirect_base_checks(initial, candidate) {
        return false;
    }
    if is_loopback_url(initial) {
        return is_loopback_url(candidate);
    }
    if is_disallowed_non_public_host(candidate) || !candidate_uses_standard_port(candidate) {
        return false;
    }
    host_equals_normalized(initial, candidate)
        || candidate_domain_in(candidate, PUBLIC_REDIRECT_ALLOWLIST_DOMAINS)
}

fn is_standard_https(url: &Url) -> bool {
    url.scheme() == "https" && url.port_or_known_default() == Some(443)
}

pub(crate) fn is_bhoonidhi_host(url: &Url) -> bool {
    is_standard_https(url) && candidate_domain_in(url, BHOONIDHI_ALLOWLIST_DOMAINS)
}

pub(crate) fn is_ip_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !is_disallowed_ipv4(v4),
        IpAddr::V6(v6) => !is_disallowed_ipv6(v6),
    }
}

pub(crate) fn is_allowed_upstream_proxy_ip(ip: IpAddr, allow_private_upstream: bool) -> bool {
    if ip.is_loopback() || is_ip_public(ip) {
        return true;
    }
    if let IpAddr::V6(v6) = ip {
        if v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()) {
            return true;
        }
    }
    if !allow_private_upstream {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => {
            let [o0, o1, ..] = v4.octets();
            // Explicitly allow RFC 1918 LAN/campus/WSL2 and RFC 6598 CGNAT/Tailscale
            // proxy addresses when configured via Manual/System proxy policy, while
            // continuing to reject link-local cloud metadata (169.254.0.0/16),
            // unspecified (0.0.0.0/8), broadcast, multicast, documentation, TUN fake-IP,
            // and reserved ranges.
            v4.is_private() || (o0 == 100 && (64..=127).contains(&o1))
        }
        IpAddr::V6(v6) => {
            v6.is_unique_local()
                || v6.to_ipv4_mapped().is_some_and(|v4| {
                    let [o0, o1, ..] = v4.octets();
                    v4.is_private() || (o0 == 100 && (64..=127).contains(&o1))
                })
        }
    }
}

fn is_tun_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [o0, o1, ..] = v4.octets();
            o0 == 198 && (o1 == 18 || o1 == 19)
        }
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some_and(|v4| {
            let [o0, o1, ..] = v4.octets();
            o0 == 198 && (o1 == 18 || o1 == 19)
        }),
    }
}

fn is_resolved_addr_allowed(ip: IpAddr, allow_tun_fake_ip: bool) -> bool {
    is_ip_public(ip) || (allow_tun_fake_ip && is_tun_fake_ip(ip))
}

fn allows_tun_fake_ip_dns(url: &Url) -> bool {
    is_public_initial_host_allowed(url)
        || (is_standard_https(url)
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some_and(is_earthdata_auth_host_str))
}

fn is_allowlisted_tun_fake_ip_host(host: &str) -> bool {
    PUBLIC_REDIRECT_ALLOWLIST_DOMAINS
        .iter()
        .any(|allowed| dns_domain_matches(host, allowed))
        || is_earthdata_auth_host_str(host)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DnsPolicyRejectionKind {
    LoopbackHost,
    NonPublicLiteralIp,
    NonPublicResolvedIp,
    MissingHostOrPort,
}

impl DnsPolicyRejectionKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::LoopbackHost => "loopback_host",
            Self::NonPublicLiteralIp => "non_public_literal_ip",
            Self::NonPublicResolvedIp => "non_public_resolved_ip",
            Self::MissingHostOrPort => "missing_host_or_port",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DnsValidationError {
    /// Transient DNS lookup timeout, OS lookup error, or empty DNS answer.
    /// Callers should retry with backoff and preserve `.part`.
    Transient(String),
    /// Security/SSRF policy rejection (loopback, missing host/port, or
    /// non-public literal/resolved IP). Callers must fail closed.
    PolicyRejected {
        kind: DnsPolicyRejectionKind,
        message: String,
    },
}

impl std::fmt::Display for DnsValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transient(msg) => f.write_str(msg),
            Self::PolicyRejected { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for DnsValidationError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProxyPolicyRejectionKind {
    InvalidProxyUrl,
    InvalidProxyHost,
    ForbiddenProxyIp,
    EmptyPinnedAddrs,
    UnpinnableProxyScheme,
}

impl ProxyPolicyRejectionKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidProxyUrl => "invalid_proxy_url",
            Self::InvalidProxyHost => "invalid_proxy_host",
            Self::ForbiddenProxyIp => "forbidden_proxy_ip",
            Self::EmptyPinnedAddrs => "empty_pinned_addrs",
            Self::UnpinnableProxyScheme => "unpinnable_proxy_scheme",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProxyBridgeError {
    /// Transient DNS failure resolving the upstream proxy hostname.
    TransientProxyDns(String),
    /// Transient failure binding or initializing the local loopback CONNECT bridge.
    TransientBridgeInit(String),
    /// Non-retryable proxy configuration or SSRF policy rejection.
    PolicyRejected {
        kind: ProxyPolicyRejectionKind,
        message: String,
    },
}

impl std::fmt::Display for ProxyBridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TransientProxyDns(msg) | Self::TransientBridgeInit(msg) => f.write_str(msg),
            Self::PolicyRejected { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for ProxyBridgeError {}

pub(crate) type HostResolverFn =
    Arc<dyn Fn(&str, u16, Duration) -> Result<Vec<SocketAddr>, String> + Send + Sync>;

fn system_resolve_host_bounded(
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Vec<SocketAddr>, String> {
    let host = host.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::net::ToSocketAddrs;
        let res = (host.as_str(), port)
            .to_socket_addrs()
            .map(|iter| iter.collect::<Vec<_>>());
        let _ = tx.send(res);
    });
    rx.recv_timeout(timeout)
        .map_err(|_| "dns lookup timed out".to_owned())?
        .map_err(|e| format!("dns lookup failed: {e}"))
}

pub(crate) fn resolve_and_validate_public_host_with<F>(
    url: &Url,
    timeout: Duration,
    resolver: F,
) -> Result<Vec<SocketAddr>, DnsValidationError>
where
    F: FnOnce(&str, u16, Duration) -> Result<Vec<SocketAddr>, String>,
{
    if is_loopback_url(url) {
        return Err(DnsValidationError::PolicyRejected {
            kind: DnsPolicyRejectionKind::LoopbackHost,
            message: "loopback host blocked".to_owned(),
        });
    }
    let port = url
        .port_or_known_default()
        .ok_or_else(|| DnsValidationError::PolicyRejected {
            kind: DnsPolicyRejectionKind::MissingHostOrPort,
            message: "missing port".to_owned(),
        })?;
    if let Some(ip) = parse_url_ip(url) {
        return if is_ip_public(ip) {
            Ok(vec![SocketAddr::new(ip, port)])
        } else {
            Err(DnsValidationError::PolicyRejected {
                kind: DnsPolicyRejectionKind::NonPublicLiteralIp,
                message: "non-public literal IP blocked".to_owned(),
            })
        };
    }
    let allow_tun_fake_ip = allows_tun_fake_ip_dns(url);
    let host = url
        .host_str()
        .ok_or_else(|| DnsValidationError::PolicyRejected {
            kind: DnsPolicyRejectionKind::MissingHostOrPort,
            message: "missing host".to_owned(),
        })?;
    let addrs = resolver(host, port, timeout).map_err(DnsValidationError::Transient)?;
    if addrs.is_empty() {
        return Err(DnsValidationError::Transient(
            "dns returned no addresses".to_owned(),
        ));
    }
    for addr in &addrs {
        if !is_resolved_addr_allowed(addr.ip(), allow_tun_fake_ip) {
            return Err(DnsValidationError::PolicyRejected {
                kind: DnsPolicyRejectionKind::NonPublicResolvedIp,
                message: "hostname resolved to non-public IP".to_owned(),
            });
        }
    }
    Ok(addrs)
}

/// Resolves `url` (bounded by `timeout`), rejects any loopback, private,
/// link-local, or reserved IP address to defend against DNS rebinding, and
/// returns the validated `Vec<SocketAddr>` so callers can pin connections to
/// those exact addresses without an unvalidated second DNS lookup. For
/// allowlisted standard-HTTPS provider hostnames, RFC 2544 TUN fake-IP
/// responses (`198.18.0.0/15`) are permitted while literal IPs and all
/// non-public/loopback/private/link-local addresses stay rejected.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn resolve_and_validate_public_host(
    url: &Url,
    timeout: Duration,
) -> Result<Vec<SocketAddr>, DnsValidationError> {
    resolve_and_validate_public_host_with(url, timeout, system_resolve_host_bounded)
}

const PINNED_DNS_MAX_ENTRIES: usize = 128;
const PINNED_DNS_TTL: Duration = Duration::from_secs(60);

struct PinnedHostEntry {
    addrs: Vec<SocketAddr>,
    expires_at: Instant,
}

/// Custom `reqwest::dns::Resolve` implementation that pins pre-validated
/// `SocketAddr` sets per host (eliminating DNS rebinding TOCTOU between URL
/// validation and TCP connect) and fails closed on any unpinned non-public IP.
pub(crate) struct SsrfPinnedDnsResolver {
    pins: RwLock<HashMap<String, PinnedHostEntry>>,
    resolver: HostResolverFn,
}

impl SsrfPinnedDnsResolver {
    pub(crate) fn new() -> Self {
        Self {
            pins: RwLock::new(HashMap::new()),
            resolver: Arc::new(system_resolve_host_bounded),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_resolver(resolver: HostResolverFn) -> Self {
        Self {
            pins: RwLock::new(HashMap::new()),
            resolver,
        }
    }

    pub(crate) fn pin_host(&self, host: &str, addrs: Vec<SocketAddr>) {
        if addrs.is_empty() {
            return;
        }
        let key = normalized_domain(host.trim_matches(['[', ']']));
        if key.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut guard = self.pins.write().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= PINNED_DNS_MAX_ENTRIES && !guard.contains_key(&key) {
            guard.retain(|_, entry| entry.expires_at > now);
            if guard.len() >= PINNED_DNS_MAX_ENTRIES {
                if let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest);
                }
            }
        }
        guard.insert(
            key,
            PinnedHostEntry {
                addrs,
                expires_at: now + PINNED_DNS_TTL,
            },
        );
    }

    fn unpin_host(&self, host: &str) {
        let key = normalized_domain(host.trim_matches(['[', ']']));
        if !key.is_empty() {
            let mut guard = self.pins.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(&key);
        }
    }

    fn lookup_pinned(&self, host: &str) -> Option<Vec<SocketAddr>> {
        let key = normalized_domain(host.trim_matches(['[', ']']));
        let now = Instant::now();
        let guard = self.pins.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&key)
            .filter(|entry| entry.expires_at > now)
            .map(|entry| entry.addrs.clone())
    }

    /// Resolves and validates `url` using this resolver's backend, pins the
    /// validated `SocketAddr`s so subsequent `reqwest` connects reuse them
    /// without a second DNS lookup, and unpins on failure.
    pub(crate) fn resolve_and_validate_url(
        &self,
        url: &Url,
        timeout: Duration,
    ) -> Result<Vec<SocketAddr>, DnsValidationError> {
        let result =
            resolve_and_validate_public_host_with(url, timeout, |h, p, t| (self.resolver)(h, p, t));
        match &result {
            Ok(addrs) => {
                if parse_url_ip(url).is_none() {
                    if let Some(host) = url.host_str() {
                        self.pin_host(host, addrs.clone());
                    }
                }
            }
            Err(_) => {
                if let Some(host) = url.host_str() {
                    self.unpin_host(host);
                }
            }
        }
        result
    }
}

impl reqwest::dns::Resolve for SsrfPinnedDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = normalized_domain(name.as_str().trim_matches(['[', ']']));
        if let Some(pinned) = self.lookup_pinned(&host) {
            return Box::pin(async move {
                let iter: reqwest::dns::Addrs = Box::new(pinned.into_iter());
                Ok(iter)
            });
        }
        let resolver = Arc::clone(&self.resolver);
        Box::pin(async move {
            let addrs = resolver(&host, 0, Duration::from_secs(5)).map_err(|msg| {
                Box::new(std::io::Error::other(msg)) as Box<dyn std::error::Error + Send + Sync>
            })?;
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::other("dns returned no addresses"))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            if host == "localhost" {
                let loopback: Vec<SocketAddr> = addrs
                    .into_iter()
                    .filter(|sa| match sa.ip() {
                        IpAddr::V4(v4) => v4.is_loopback(),
                        IpAddr::V6(v6) => {
                            v6.is_loopback()
                                || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
                        }
                    })
                    .collect();
                if loopback.is_empty() {
                    return Err(Box::new(std::io::Error::other(
                        "localhost resolved to non-loopback address",
                    ))
                        as Box<dyn std::error::Error + Send + Sync>);
                }
                let iter: reqwest::dns::Addrs = Box::new(loopback.into_iter());
                return Ok(iter);
            }
            let allow_tun = is_allowlisted_tun_fake_ip_host(&host);
            for sa in &addrs {
                if !is_resolved_addr_allowed(sa.ip(), allow_tun) {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "hostname resolved to non-public IP",
                    ))
                        as Box<dyn std::error::Error + Send + Sync>);
                }
            }
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Connect-time `reqwest::dns::Resolve` wrapper that pins a single already-validated
/// upstream proxy hostname to its validated `SocketAddr`s (supporting RFC 1918 /
/// RFC 6598 / IPv6 ULA campus, LAN, WSL2, or Tailscale proxy hostnames without DNS
/// rebinding TOCTOU) while delegating every other hostname to the strict fail-closed
/// `SsrfPinnedDnsResolver`.
pub(crate) struct ProxyScopedDnsResolver {
    proxy_host: String,
    proxy_addrs: Vec<SocketAddr>,
    inner: Arc<SsrfPinnedDnsResolver>,
}

impl ProxyScopedDnsResolver {
    pub(crate) fn new(
        proxy_host: &str,
        proxy_addrs: Vec<SocketAddr>,
        inner: Arc<SsrfPinnedDnsResolver>,
    ) -> Self {
        Self {
            proxy_host: normalized_domain(proxy_host.trim_matches(['[', ']'])),
            proxy_addrs,
            inner,
        }
    }
}

impl reqwest::dns::Resolve for ProxyScopedDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = normalized_domain(name.as_str().trim_matches(['[', ']']));
        if !self.proxy_host.is_empty() && host == self.proxy_host && !self.proxy_addrs.is_empty() {
            let addrs = self.proxy_addrs.clone();
            return Box::pin(async move {
                let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
                Ok(iter)
            });
        }
        self.inner.resolve(name)
    }
}

fn encode_base64_standard(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    match input.len() - i {
        1 => {
            let n = (input[i] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

fn no_proxy_matches(no_proxy_raw: &str, host: &str, port: u16) -> bool {
    let clean_host = normalized_domain(host.trim_matches(['[', ']']));
    for entry in no_proxy_raw.split(',') {
        let token = entry.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token == "*" {
            return true;
        }
        let (pattern_host, pattern_port) = if let Some(rest) = token.strip_prefix('[') {
            if let Some((h, after)) = rest.split_once(']') {
                let p = after.strip_prefix(':').and_then(|s| s.parse::<u16>().ok());
                (h, p)
            } else {
                (token.as_str(), None)
            }
        } else if let Some((h, p_str)) = token.rsplit_once(':') {
            if let Ok(p) = p_str.parse::<u16>() {
                (h, Some(p))
            } else {
                (token.as_str(), None)
            }
        } else {
            (token.as_str(), None)
        };
        if let Some(p) = pattern_port {
            if p != port {
                continue;
            }
        }
        let suffix = pattern_host.trim_start_matches('.');
        if !suffix.is_empty() && dns_domain_matches(&clean_host, suffix) {
            return true;
        }
    }
    false
}

fn resolve_env_proxy_with_lookup<F>(url: &Url, lookup: F) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    let host = url.host_str().unwrap_or("");
    let port = url.port_or_known_default().unwrap_or(443);
    if let Some(np) = lookup("NO_PROXY").or_else(|| lookup("no_proxy")) {
        if no_proxy_matches(&np, host, port) {
            return None;
        }
    }
    let keys: &[&str] = match url.scheme() {
        "https" => &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"],
        "http" => &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"],
        _ => return None,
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

/// Resolves the effective upstream HTTP proxy URL for `url` under `policy`,
/// returning `None` when the request connects directly (no proxy).
pub(crate) fn resolve_effective_http_proxy_for_url(
    policy: ProxyPolicy,
    url: &Url,
) -> Option<String> {
    match policy {
        ProxyPolicy::Direct => None,
        ProxyPolicy::Manual(manual) => Some(manual.url()),
        ProxyPolicy::System => resolve_env_proxy_with_lookup(url, |k| std::env::var(k).ok()),
    }
}

/// Local loopback HTTP CONNECT bridge that rewrites `CONNECT <hostname>:<port>`
/// into `CONNECT <pinned_ip>:<port>` toward a validated upstream HTTP proxy,
/// preventing proxy-side DNS rebinding while keeping TLS SNI and certificate
/// verification bound to `<hostname>`.
#[derive(Debug)]
pub(crate) struct IpPinnedConnectProxyGuard {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for IpPinnedConnectProxyGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub(crate) fn validate_upstream_proxy_url_with_resolver<F>(
    upstream_proxy_url: &str,
    allow_private_upstream: bool,
    resolver: F,
) -> Result<(Url, Vec<SocketAddr>), ProxyBridgeError>
where
    F: FnOnce(&str, u16, Duration) -> Result<Vec<SocketAddr>, String>,
{
    let parsed_proxy =
        Url::parse(upstream_proxy_url.trim()).map_err(|_| ProxyBridgeError::PolicyRejected {
            kind: ProxyPolicyRejectionKind::InvalidProxyUrl,
            message: "INVALID_PROXY_URL".to_owned(),
        })?;
    let scheme = parsed_proxy.scheme().to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
    ) {
        return Err(ProxyBridgeError::PolicyRejected {
            kind: ProxyPolicyRejectionKind::UnpinnableProxyScheme,
            message: format!(
                "SSRF_REJECTED_UNPINNABLE_PROXY_SCHEME: unsupported proxy scheme {scheme}"
            ),
        });
    }
    let up_host = parsed_proxy
        .host_str()
        .unwrap_or("")
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    if up_host.is_empty() {
        return Err(ProxyBridgeError::PolicyRejected {
            kind: ProxyPolicyRejectionKind::InvalidProxyHost,
            message: "INVALID_PROXY_HOST".to_owned(),
        });
    }
    let up_port = parsed_proxy.port_or_known_default().unwrap_or(8080);
    let up_addrs: Vec<SocketAddr> = if let Ok(ip) = up_host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, up_port)]
    } else if up_host == "localhost" {
        vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), up_port)]
    } else {
        let resolved = resolver(&up_host, up_port, Duration::from_secs(5))
            .map_err(ProxyBridgeError::TransientProxyDns)?;
        if resolved.is_empty() {
            return Err(ProxyBridgeError::TransientProxyDns(
                "dns returned no addresses".to_owned(),
            ));
        }
        resolved
    };
    if up_addrs
        .iter()
        .any(|sa| !is_allowed_upstream_proxy_ip(sa.ip(), allow_private_upstream))
    {
        return Err(ProxyBridgeError::PolicyRejected {
            kind: ProxyPolicyRejectionKind::ForbiddenProxyIp,
            message: "SSRF_REJECTED_FORBIDDEN_PROXY_IP: proxy host resolves to forbidden address"
                .to_owned(),
        });
    }
    Ok((parsed_proxy, up_addrs))
}

#[cfg(test)]
pub(crate) fn validate_upstream_proxy_url_with<F>(
    upstream_proxy_url: &str,
    resolver: F,
) -> Result<(Url, Vec<SocketAddr>), ProxyBridgeError>
where
    F: FnOnce(&str, u16, Duration) -> Result<Vec<SocketAddr>, String>,
{
    validate_upstream_proxy_url_with_resolver(upstream_proxy_url, false, resolver)
}

pub(crate) fn validate_upstream_proxy_url_with_options(
    upstream_proxy_url: &str,
    allow_private_upstream: bool,
) -> Result<(Url, Vec<SocketAddr>), ProxyBridgeError> {
    validate_upstream_proxy_url_with_resolver(
        upstream_proxy_url,
        allow_private_upstream,
        system_resolve_host_bounded,
    )
}

#[cfg(test)]
pub(crate) fn validate_upstream_proxy_url(
    upstream_proxy_url: &str,
) -> Result<(Url, Vec<SocketAddr>), ProxyBridgeError> {
    validate_upstream_proxy_url_with_options(upstream_proxy_url, false)
}

impl IpPinnedConnectProxyGuard {
    #[cfg(test)]
    pub(crate) fn spawn(
        upstream_proxy_url: &str,
        expected_host: &str,
        expected_port: u16,
        pinned_addrs: &[SocketAddr],
        timeout_secs: u64,
    ) -> Result<(Self, String), ProxyBridgeError> {
        Self::spawn_with_options(
            upstream_proxy_url,
            expected_host,
            expected_port,
            pinned_addrs,
            timeout_secs,
            false,
        )
    }

    #[cfg(test)]
    pub(crate) fn spawn_with_options(
        upstream_proxy_url: &str,
        expected_host: &str,
        expected_port: u16,
        pinned_addrs: &[SocketAddr],
        timeout_secs: u64,
        allow_private_upstream: bool,
    ) -> Result<(Self, String), ProxyBridgeError> {
        if pinned_addrs.is_empty() {
            return Err(ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::EmptyPinnedAddrs,
                message: "SSRF_REJECTED_EMPTY_PINNED_ADDRS".to_owned(),
            });
        }
        // Check scheme before DNS lookup so unpinnable schemes (e.g. socks5://
        // with an unreachable hostname) fail closed immediately without retrying.
        let prelim = Url::parse(upstream_proxy_url.trim()).map_err(|_| {
            ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::InvalidProxyUrl,
                message: "INVALID_PROXY_URL".to_owned(),
            }
        })?;
        let prelim_scheme = prelim.scheme().to_ascii_lowercase();
        if prelim_scheme != "http" {
            return Err(ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::UnpinnableProxyScheme,
                message: format!(
                    "SSRF_REJECTED_UNPINNABLE_PROXY_SCHEME: HTTP CONNECT IP-pinning requires an http:// proxy, got {prelim_scheme}"
                ),
            });
        }
        let (parsed_proxy, up_addrs) =
            validate_upstream_proxy_url_with_options(upstream_proxy_url, allow_private_upstream)?;
        Self::spawn_validated(
            parsed_proxy,
            up_addrs,
            expected_host,
            expected_port,
            pinned_addrs,
            timeout_secs,
        )
    }

    pub(crate) fn spawn_validated(
        parsed_proxy: Url,
        up_addrs: Vec<SocketAddr>,
        expected_host: &str,
        expected_port: u16,
        pinned_addrs: &[SocketAddr],
        timeout_secs: u64,
    ) -> Result<(Self, String), ProxyBridgeError> {
        if pinned_addrs.is_empty() {
            return Err(ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::EmptyPinnedAddrs,
                message: "SSRF_REJECTED_EMPTY_PINNED_ADDRS".to_owned(),
            });
        }
        let scheme = parsed_proxy.scheme().to_ascii_lowercase();
        if scheme != "http" {
            return Err(ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::UnpinnableProxyScheme,
                message: format!(
                    "SSRF_REJECTED_UNPINNABLE_PROXY_SCHEME: HTTP CONNECT IP-pinning requires an http:// proxy, got {scheme}"
                ),
            });
        }
        let upstream_auth_header =
            if !parsed_proxy.username().is_empty() || parsed_proxy.password().is_some() {
                let creds = format!(
                    "{}:{}",
                    parsed_proxy.username(),
                    parsed_proxy.password().unwrap_or("")
                );
                Some(format!(
                    "Proxy-Authorization: Basic {}\r\n",
                    encode_base64_standard(creds.as_bytes())
                ))
            } else {
                None
            };

        let secret_hex = {
            use sha2::{Digest as _, Sha256};
            use std::collections::hash_map::RandomState;
            use std::hash::{BuildHasher as _, Hasher as _};
            use std::sync::atomic::AtomicU64;
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let mut hasher = Sha256::new();
            for _ in 0..4 {
                let mut rs = RandomState::new().build_hasher();
                rs.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
                hasher.update(rs.finish().to_le_bytes());
            }
            hasher.update(std::process::id().to_le_bytes());
            if let Ok(dur) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                hasher.update(dur.as_nanos().to_le_bytes());
            }
            let digest = hasher.finalize();
            let mut hex = String::with_capacity(48);
            for b in &digest[..24] {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{b:02x}");
            }
            hex
        };
        let expected_local_auth = format!(
            "basic {}",
            encode_base64_standard(format!("eostage-pin:{secret_hex}").as_bytes())
        );

        let clean_expected_host = expected_host.trim_matches(['[', ']']).to_ascii_lowercase();
        let expected_auth_plain = format!("{clean_expected_host}:{expected_port}");
        let expected_auth_bracket = format!("[{clean_expected_host}]:{expected_port}");
        let pinned_list: Vec<SocketAddr> = pinned_addrs.to_vec();
        let io_timeout = Duration::from_secs(timeout_secs.clamp(5, 1800));
        let connect_timeout = Duration::from_secs(30.min(timeout_secs).max(5));

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| {
            ProxyBridgeError::TransientBridgeInit(format!("SSRF_PROXY_PIN_BRIDGE_BIND_FAILED: {e}"))
        })?;
        listener.set_nonblocking(true).map_err(|e| {
            ProxyBridgeError::TransientBridgeInit(format!("SSRF_PROXY_PIN_BRIDGE_INIT_FAILED: {e}"))
        })?;
        let local_addr = listener.local_addr().map_err(|e| {
            ProxyBridgeError::TransientBridgeInit(format!("SSRF_PROXY_PIN_BRIDGE_ADDR_FAILED: {e}"))
        })?;
        let local_proxy_url = format!("http://eostage-pin:{secret_hex}@{local_addr}");

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut client, _)) => {
                        let up_addrs = up_addrs.clone();
                        let pinned_list = pinned_list.clone();
                        let expected_local_auth = expected_local_auth.clone();
                        let expected_auth_plain = expected_auth_plain.clone();
                        let expected_auth_bracket = expected_auth_bracket.clone();
                        let upstream_auth_header = upstream_auth_header.clone();
                        std::thread::spawn(move || {
                            let _ = client.set_nonblocking(false);
                            let _ = client.set_read_timeout(Some(Duration::from_secs(10)));
                            let _ = client.set_write_timeout(Some(io_timeout));
                            let mut req_buf = Vec::with_capacity(2048);
                            let mut chunk = [0u8; 1024];
                            let mut hdr_end = None;
                            while req_buf.len() < 16_384 {
                                match client.read(&mut chunk) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        req_buf.extend_from_slice(&chunk[..n]);
                                        if let Some(pos) =
                                            req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                                        {
                                            hdr_end = Some(pos + 4);
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let Some(end_idx) = hdr_end else {
                                let _ = client.write_all(
                                    b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n",
                                );
                                return;
                            };
                            let req_str = String::from_utf8_lossy(&req_buf[..end_idx]);
                            let mut lines = req_str.lines();
                            let first_line = lines.next().unwrap_or("");
                            let parts: Vec<&str> = first_line.split_whitespace().collect();
                            if parts.len() < 3 || !parts[0].eq_ignore_ascii_case("CONNECT") {
                                let _ = client.write_all(
                                    b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n",
                                );
                                return;
                            }
                            let target_auth = parts[1].trim().to_ascii_lowercase();
                            if target_auth != expected_auth_plain
                                && target_auth != expected_auth_bracket
                            {
                                let _ = client.write_all(
                                    b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n",
                                );
                                return;
                            }
                            let has_valid_auth = lines.any(|line| {
                                line.split_once(':').is_some_and(|(k, v)| {
                                    k.trim().eq_ignore_ascii_case("proxy-authorization")
                                        && v.trim().eq_ignore_ascii_case(&expected_local_auth)
                                })
                            });
                            if !has_valid_auth {
                                let _ = client.write_all(
                                    b"HTTP/1.1 407 Proxy Authentication Required\r\nConnection: close\r\n\r\n",
                                );
                                return;
                            }

                            let mut established: Option<(TcpStream, Vec<u8>)> = None;
                            'outer: for dest_sa in &pinned_list {
                                let dest_literal = match dest_sa.ip() {
                                    IpAddr::V4(v4) => format!("{v4}:{}", dest_sa.port()),
                                    IpAddr::V6(v6) => format!("[{v6}]:{}", dest_sa.port()),
                                };
                                for up_sa in &up_addrs {
                                    let Ok(mut upstream) =
                                        TcpStream::connect_timeout(up_sa, connect_timeout)
                                    else {
                                        continue;
                                    };
                                    let _ = upstream.set_read_timeout(Some(connect_timeout));
                                    let _ = upstream.set_write_timeout(Some(io_timeout));
                                    let connect_req = format!(
                                        "CONNECT {dest_literal} HTTP/1.1\r\nHost: {dest_literal}\r\n{}Proxy-Connection: Keep-Alive\r\n\r\n",
                                        upstream_auth_header.as_deref().unwrap_or("")
                                    );
                                    if upstream.write_all(connect_req.as_bytes()).is_err() {
                                        continue;
                                    }
                                    let mut up_buf = Vec::with_capacity(1024);
                                    let mut u_chunk = [0u8; 1024];
                                    let mut u_hdr_end = None;
                                    while up_buf.len() < 16_384 {
                                        match upstream.read(&mut u_chunk) {
                                            Ok(0) => break,
                                            Ok(n) => {
                                                up_buf.extend_from_slice(&u_chunk[..n]);
                                                if let Some(pos) =
                                                    up_buf.windows(4).position(|w| w == b"\r\n\r\n")
                                                {
                                                    u_hdr_end = Some(pos + 4);
                                                    break;
                                                }
                                            }
                                            Err(_) => break,
                                        }
                                    }
                                    let Some(u_end) = u_hdr_end else {
                                        continue;
                                    };
                                    let status_line = String::from_utf8_lossy(&up_buf[..u_end])
                                        .lines()
                                        .next()
                                        .unwrap_or("")
                                        .to_owned();
                                    let status_ok = status_line
                                        .split_whitespace()
                                        .nth(1)
                                        .and_then(|c| c.parse::<u16>().ok())
                                        .is_some_and(|c| c == 200);
                                    if status_ok {
                                        let leftover = up_buf[u_end..].to_vec();
                                        established = Some((upstream, leftover));
                                        break 'outer;
                                    }
                                }
                            }
                            let Some((mut upstream, up_leftover)) = established else {
                                let _ = client.write_all(
                                    b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n",
                                );
                                return;
                            };
                            if client
                                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                                .is_err()
                            {
                                return;
                            }
                            if !up_leftover.is_empty() && client.write_all(&up_leftover).is_err() {
                                return;
                            }
                            let client_leftover = &req_buf[end_idx..];
                            if !client_leftover.is_empty()
                                && upstream.write_all(client_leftover).is_err()
                            {
                                return;
                            }
                            let _ = client.set_read_timeout(Some(io_timeout));
                            let _ = upstream.set_read_timeout(Some(io_timeout));
                            let Ok(mut client_w) = client.try_clone() else {
                                return;
                            };
                            let Ok(mut upstream_r) = upstream.try_clone() else {
                                return;
                            };
                            let t_up = std::thread::spawn(move || {
                                let _ = std::io::copy(&mut client, &mut upstream);
                                let _ = upstream.shutdown(std::net::Shutdown::Write);
                            });
                            let _ = std::io::copy(&mut upstream_r, &mut client_w);
                            let _ = client_w.shutdown(std::net::Shutdown::Write);
                            let _ = t_up.join();
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok((
            Self {
                stop,
                handle: Some(handle),
            },
            local_proxy_url,
        ))
    }
}

pub(crate) fn is_public_initial_host_allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && !is_disallowed_non_public_host(url)
        && candidate_domain_in(url, PUBLIC_REDIRECT_ALLOWLIST_DOMAINS)
}

pub(crate) fn is_earthdata_auth_host_str(host: &str) -> bool {
    const EARTHDATA_AUTH_DOMAINS: &[&str] = &[
        "earthdata.nasa.gov",
        "earthdatacloud.nasa.gov",
        "eosdis.nasa.gov",
        "nasa.gov",
        "asf.alaska.edu",
        "nsidc.org",
        "ornl.gov",
    ];
    EARTHDATA_AUTH_DOMAINS
        .iter()
        .any(|allowed| dns_domain_matches(host, allowed))
}

pub(crate) fn is_earthdata_auth_host(url: &Url) -> bool {
    is_standard_https(url)
        && parse_url_ip(url).is_none()
        && url.host_str().is_some_and(is_earthdata_auth_host_str)
}

pub(crate) fn nisar_range_redirect_allowed(
    initial: &Url,
    candidate: &Url,
    auth: NisarRangeRedirectAuth,
) -> bool {
    match auth {
        NisarRangeRedirectAuth::None => default_redirect_target_allowed(initial, candidate),
        NisarRangeRedirectAuth::Bhoonidhi => {
            if !redirect_base_checks(initial, candidate) {
                return false;
            }
            if is_loopback_url(initial) {
                return is_loopback_url(candidate);
            }
            !is_disallowed_non_public_host(candidate)
                && candidate_uses_standard_port(candidate)
                && candidate_domain_in(candidate, BHOONIDHI_ALLOWLIST_DOMAINS)
        }
        NisarRangeRedirectAuth::Earthdata => {
            if !redirect_base_checks(initial, candidate) {
                return false;
            }
            if is_loopback_url(initial) {
                return is_loopback_url(candidate);
            }
            !is_disallowed_non_public_host(candidate)
                && candidate_uses_standard_port(candidate)
                && (host_equals_normalized(initial, candidate)
                    || candidate_domain_in(candidate, EARTHDATA_REDIRECT_ALLOWLIST_DOMAINS))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_https_rejects_ssrf_downgrade_userinfo_and_unknown_hosts() {
        let initial = Url::parse("https://datapool.asf.alaska.edu/file.zip").unwrap();
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://127.0.0.1/secret").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://169.254.169.254/latest/meta-data/").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://10.0.0.1/internal").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://100.64.0.1/cgnat").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://[::1]/loopback").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://[::ffff:127.0.0.1]/mapped").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://[::ffff:169.254.169.254]/mapped-meta").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://metadata.google.internal/computeMetadata").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://nas.local/share").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("http://datapool.asf.alaska.edu/downgrade.zip").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://user:pass@d1bctmng8vmwga.cloudfront.net/file.zip").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://evil.example.com/payload.zip").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &initial,
            &Url::parse("https://cloudfront.net:8443/nonstd-port.zip").unwrap()
        ));
        assert!(default_redirect_target_allowed(
            &initial,
            &Url::parse("https://urs.earthdata.nasa.gov/oauth/authorize").unwrap()
        ));
        assert!(default_redirect_target_allowed(
            &initial,
            &Url::parse("https://d1bctmng8vmwga.cloudfront.net/file.zip").unwrap()
        ));
    }

    #[test]
    fn gcs_redirect_allows_storage_googleusercontent_and_rejects_arbitrary_subdomains() {
        let scheme = "https";
        let make = |host: &str| Url::parse(&format!("{scheme}://{host}/gem-15/a.tif")).unwrap();
        let gcs = make("storage.googleapis.com");
        assert!(default_redirect_target_allowed(
            &gcs,
            &make("storage.googleusercontent.com")
        ));
        assert!(!default_redirect_target_allowed(
            &gcs,
            &make("evil.googleusercontent.com")
        ));
    }

    #[test]
    fn http_initial_still_blocks_ssrf_but_allows_gacos_https_upgrade() {
        let gacos = Url::parse("http://www.gacos.net/M/example.tar.gz").unwrap();
        assert!(default_redirect_target_allowed(
            &gacos,
            &Url::parse("https://www.gacos.net/M/example.tar.gz").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &gacos,
            &Url::parse("http://127.0.0.1:8080/steal").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &gacos,
            &Url::parse("http://192.168.1.10/router").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &gacos,
            &Url::parse("http://metadata.google.internal/").unwrap()
        ));
    }

    #[test]
    fn loopback_initial_allows_cross_port_loopback_and_blocks_external() {
        let local_http = Url::parse("http://127.0.0.1:18080/a").unwrap();
        assert!(default_redirect_target_allowed(
            &local_http,
            &Url::parse("http://127.0.0.1:19090/b").unwrap()
        ));
        assert!(default_redirect_target_allowed(
            &local_http,
            &Url::parse("http://[::1]:19090/b").unwrap()
        ));
        assert!(default_redirect_target_allowed(
            &local_http,
            &Url::parse("http://localhost:19090/b").unwrap()
        ));
        assert!(!default_redirect_target_allowed(
            &local_http,
            &Url::parse("https://evil.example.com/c").unwrap()
        ));
    }

    #[test]
    fn nisar_range_redirect_respects_per_provider_boundaries() {
        let bhoonidhi = Url::parse("https://bhoonidhi.nrsc.gov.in/data.h5").unwrap();
        assert!(nisar_range_redirect_allowed(
            &bhoonidhi,
            &Url::parse("https://cdn.isro.gov.in/data.h5").unwrap(),
            NisarRangeRedirectAuth::Bhoonidhi
        ));
        assert!(!nisar_range_redirect_allowed(
            &bhoonidhi,
            &Url::parse("https://evil.amazonaws.com/data.h5").unwrap(),
            NisarRangeRedirectAuth::Bhoonidhi
        ));

        let edl = Url::parse("https://nisar.asf.earthdatacloud.nasa.gov/granule.h5").unwrap();
        assert!(nisar_range_redirect_allowed(
            &edl,
            &Url::parse("https://urs.earthdata.nasa.gov/oauth/authorize").unwrap(),
            NisarRangeRedirectAuth::Earthdata
        ));
        assert!(nisar_range_redirect_allowed(
            &edl,
            &Url::parse("https://s3.us-west-2.amazonaws.com/bucket/granule.h5").unwrap(),
            NisarRangeRedirectAuth::Earthdata
        ));
        assert!(!nisar_range_redirect_allowed(
            &edl,
            &Url::parse("https://evil.example.com/granule.h5").unwrap(),
            NisarRangeRedirectAuth::Earthdata
        ));

        assert!(is_bhoonidhi_host(
            &Url::parse("https://bhoonidhi-api.nrsc.gov.in/download").unwrap()
        ));
        assert!(!is_bhoonidhi_host(
            &Url::parse("http://bhoonidhi-api.nrsc.gov.in/download").unwrap()
        ));
        assert!(!is_bhoonidhi_host(
            &Url::parse("https://bhoonidhi-api.nrsc.gov.in:8443/download").unwrap()
        ));
        assert!(is_earthdata_auth_host(
            &Url::parse("https://urs.earthdata.nasa.gov/oauth/authorize").unwrap()
        ));
        assert!(!is_earthdata_auth_host(
            &Url::parse("http://urs.earthdata.nasa.gov/oauth/authorize").unwrap()
        ));
        assert!(!is_earthdata_auth_host(
            &Url::parse("https://urs.earthdata.nasa.gov:8443/oauth/authorize").unwrap()
        ));
    }

    #[test]
    fn tun_fake_ip_allowed_only_for_allowlisted_https_hostnames() {
        let fake_v4: IpAddr = "198.18.1.46".parse().unwrap();
        let fake_v4_hi: IpAddr = "198.19.255.1".parse().unwrap();
        let fake_mapped: IpAddr = "::ffff:198.18.1.46".parse().unwrap();
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let private_10: IpAddr = "10.0.0.1".parse().unwrap();
        let link_local: IpAddr = "169.254.169.254".parse().unwrap();

        let cumulus = Url::parse("https://cumulus.asf.earthdatacloud.nasa.gov/a.tif").unwrap();
        let cf = Url::parse("https://d1bctmng8vmwga.cloudfront.net/a.tif").unwrap();
        let evil = Url::parse("https://evil.example/a.tif").unwrap();
        let http_cumulus = Url::parse("http://cumulus.asf.earthdatacloud.nasa.gov/a.tif").unwrap();
        let literal_fake = Url::parse("https://198.18.1.46/a.tif").unwrap();

        assert!(allows_tun_fake_ip_dns(&cumulus));
        assert!(allows_tun_fake_ip_dns(&cf));
        assert!(!allows_tun_fake_ip_dns(&evil));
        assert!(!allows_tun_fake_ip_dns(&http_cumulus));

        assert!(is_resolved_addr_allowed(fake_v4, true));
        assert!(is_resolved_addr_allowed(fake_v4_hi, true));
        assert!(is_resolved_addr_allowed(fake_mapped, true));
        assert!(!is_resolved_addr_allowed(fake_v4, false));
        assert!(!is_resolved_addr_allowed(loopback, true));
        assert!(!is_resolved_addr_allowed(private_10, true));
        assert!(!is_resolved_addr_allowed(link_local, true));
        assert!(
            resolve_and_validate_public_host(&literal_fake, std::time::Duration::from_secs(1))
                .is_err()
        );
    }

    fn poll_ready_once<F: std::future::Future>(fut: F) -> F::Output {
        use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
        fn noop(_: *const ()) {}
        fn clone(p: *const ()) -> RawWaker {
            RawWaker::new(p, &VTABLE)
        }
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
        let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
        let mut cx = Context::from_waker(&waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(out) => out,
            Poll::Pending => panic!("expected immediately-ready DNS future"),
        }
    }

    #[test]
    fn resolve_and_validate_returns_pinned_addrs_and_blocks_private_and_rebinding() {
        use reqwest::dns::Resolve as _;
        use std::sync::atomic::AtomicUsize;

        let public_addr: SocketAddr = "93.184.216.34:443".parse().unwrap();
        let private_addr: SocketAddr = "127.0.0.1:443".parse().unwrap();
        let fake_tun_addr: SocketAddr = "198.18.1.46:443".parse().unwrap();

        let cumulus_host = "cumulus.asf.earthdatacloud.nasa.gov";
        let url = Url::parse(&format!("https://{cumulus_host}/granule.tif")).unwrap();

        // TUN fake-IP is returned and preserved for allowlisted standard-HTTPS hosts.
        let tun_addrs =
            resolve_and_validate_public_host_with(&url, Duration::from_secs(1), |_, _, _| {
                Ok(vec![fake_tun_addr])
            })
            .expect("allowlisted https host should allow TUN fake-IP");
        assert_eq!(tun_addrs, vec![fake_tun_addr]);

        // Unallowlisted host resolving to TUN fake-IP fails closed.
        let untrusted_host = "untrusted.example.invalid";
        let untrusted = Url::parse(&format!("https://{untrusted_host}/payload.tif")).unwrap();
        assert!(resolve_and_validate_public_host_with(
            &untrusted,
            Duration::from_secs(1),
            |_, _, _| Ok(vec![fake_tun_addr])
        )
        .is_err());

        // DNS rebinding simulation: call #1 returns public IP, call #2 returns 127.0.0.1.
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cl = Arc::clone(&calls);
        let resolver = SsrfPinnedDnsResolver::with_resolver(Arc::new(move |_host, _port, _t| {
            let n = calls_cl.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Ok(vec![public_addr])
            } else {
                Ok(vec![private_addr])
            }
        }));

        let validated = resolver
            .resolve_and_validate_url(&url, Duration::from_secs(1))
            .expect("first lookup should succeed and pin public IP");
        assert_eq!(validated, vec![public_addr]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // reqwest connect-time Resolve MUST use the pinned IP without a second DNS lookup.
        let name: reqwest::dns::Name = cumulus_host.parse().unwrap();
        let resolved: Vec<SocketAddr> = poll_ready_once(resolver.resolve(name))
            .expect("pinned host must resolve from pin cache")
            .collect();
        assert_eq!(resolved, vec![public_addr]);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "pinned connect must not perform a second unvalidated DNS lookup"
        );

        // If a subsequent validation observes DNS rebinding to 127.0.0.1, it fails closed and unpins.
        assert!(
            resolver
                .resolve_and_validate_url(&url, Duration::from_secs(1))
                .is_err(),
            "rebinding to loopback must fail closed"
        );
        let name_after: reqwest::dns::Name = cumulus_host.parse().unwrap();
        assert!(
            poll_ready_once(resolver.resolve(name_after)).is_err(),
            "unpinned host resolving to loopback must fail closed at connect time"
        );
    }

    #[test]
    fn http_transfer_manual_proxy_pins_connect_target_to_validated_ip_and_blocks_private() {
        use crate::{HttpTransfer, TransferOptions, TransferRequest};
        use insar_core::ManualProxy;
        use std::sync::atomic::AtomicUsize;

        // 1. Spawn a mock upstream HTTP proxy that records the CONNECT request line and replies 502.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock proxy");
        let proxy_port = listener.local_addr().unwrap().port();
        let seen_connect = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_connect_bg = Arc::clone(&seen_connect);
        let stop_proxy = Arc::new(AtomicBool::new(false));
        let stop_proxy_bg = Arc::clone(&stop_proxy);
        listener.set_nonblocking(true).unwrap();
        let proxy_thread = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !stop_proxy_bg.load(Ordering::Acquire) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 2048];
                        if let Ok(n) = stream.read(&mut buf) {
                            let req = String::from_utf8_lossy(&buf[..n]);
                            if let Some(first_line) = req.lines().next() {
                                seen_connect_bg.lock().unwrap().push(first_line.to_owned());
                            }
                        }
                        let _ = stream.write_all(
                            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let cumulus_host = "cumulus.asf.earthdatacloud.nasa.gov";
        let pinned_ip: SocketAddr = "93.184.216.34:443".parse().unwrap();
        let dns_calls = Arc::new(AtomicUsize::new(0));
        let dns_calls_cl = Arc::clone(&dns_calls);
        let resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_host, _port, _t| {
                let n = dns_calls_cl.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Ok(vec![pinned_ip])
                } else {
                    Ok(vec!["127.0.0.1:443".parse().unwrap()])
                }
            },
        )));

        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("pinned.tif");
        let transfer = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Manual(ManualProxy::new("127.0.0.1", proxy_port).unwrap()),
        )
        .unwrap()
        .with_dns_resolver_for_test(resolver);

        let url_str = format!("https://{cumulus_host}/granule.tif");
        let request = TransferRequest::new("t-pin", "i-pin", &url_str, dest, None).unwrap();
        let _ = transfer.download(&request, &|| false, &|| false, &mut |_| {});

        let recorded = seen_connect.lock().unwrap().clone();
        assert_eq!(
            recorded.len(),
            1,
            "mock upstream proxy should receive exactly one CONNECT tunnel attempt"
        );
        assert_eq!(
            recorded[0], "CONNECT 93.184.216.34:443 HTTP/1.1",
            "upstream proxy must receive pinned literal IP, never unpinned hostname"
        );
        assert_eq!(
            dns_calls.load(Ordering::SeqCst),
            1,
            "single attempt must not re-resolve DNS a second time"
        );

        // 2. Private IP DNS resolution under ManualProxy must fail closed before contacting proxy.
        let private_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_host, _port, _t| Ok(vec!["10.0.0.5:443".parse().unwrap()]),
        )));
        let transfer_priv = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Manual(ManualProxy::new("127.0.0.1", proxy_port).unwrap()),
        )
        .unwrap()
        .with_dns_resolver_for_test(private_resolver);
        let dest_priv = tmp.path().join("priv.tif");
        let priv_url_str = format!("https://{cumulus_host}/priv.tif");
        let request_priv =
            TransferRequest::new("t-priv", "i-priv", &priv_url_str, dest_priv, None).unwrap();
        let res_priv = transfer_priv.download(&request_priv, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_priv.outcome, insar_core::DownloadOutcome::Failed);
        assert_eq!(
            seen_connect.lock().unwrap().len(),
            1,
            "private IP must be rejected before connecting to upstream proxy"
        );

        stop_proxy.store(true, Ordering::Release);
        let _ = proxy_thread.join();
    }

    #[test]
    fn manual_proxy_rejects_private_ip_before_connect_and_guard_validates_proxy_settings() {
        use crate::{HttpTransfer, TransferOptions, TransferRequest};
        use insar_core::ManualProxy;

        let cumulus_host = "cumulus.asf.earthdatacloud.nasa.gov";
        let pinned_ip: SocketAddr = "93.184.216.34:443".parse().unwrap();

        // Private IP DNS resolution under ManualProxy fails closed before spawning bridge or connecting.
        let private_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_host, _port, _t| Ok(vec!["10.0.0.5:443".parse().unwrap()]),
        )));
        let tmp = tempfile::tempdir().unwrap();
        let transfer_priv = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Manual(ManualProxy::new("127.0.0.1", 9).unwrap()),
        )
        .unwrap()
        .with_dns_resolver_for_test(private_resolver);
        let dest_priv = tmp.path().join("priv.tif");
        let priv_url_str = format!("https://{cumulus_host}/priv.tif");
        let request_priv =
            TransferRequest::new("t-priv", "i-priv", &priv_url_str, dest_priv, None).unwrap();
        let res_priv = transfer_priv.download(&request_priv, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_priv.outcome, insar_core::DownloadOutcome::Failed);

        // Guard rejects unpinnable proxy schemes, empty pinned addrs, and private non-loopback proxies.
        let socks_proxy = format!("{}://127.0.0.1:1080", "socks5");
        let http_local_proxy = format!("{}://127.0.0.1:8080", "http");
        let http_priv_proxy = format!("{}://10.0.0.1:8080", "http");
        assert!(matches!(
            IpPinnedConnectProxyGuard::spawn(&socks_proxy, cumulus_host, 443, &[pinned_ip], 10),
            Err(ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::UnpinnableProxyScheme,
                ..
            })
        ));
        assert!(matches!(
            IpPinnedConnectProxyGuard::spawn(&http_local_proxy, cumulus_host, 443, &[], 10),
            Err(ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::EmptyPinnedAddrs,
                ..
            })
        ));
        assert!(matches!(
            IpPinnedConnectProxyGuard::spawn(&http_priv_proxy, cumulus_host, 443, &[pinned_ip], 10),
            Err(ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::ForbiddenProxyIp,
                ..
            })
        ));
    }

    #[test]
    fn dns_and_proxy_validation_classify_transient_vs_policy_rejected() {
        let cf_url = Url::parse(
            "https://dy4owt9f80bz7.cloudfront.net/S1A_IW_SLC__1SDV_TEST.zip?Expires=1767225600",
        )
        .unwrap();

        // Transient DNS timeout, lookup failure, and empty answer -> Transient.
        assert!(matches!(
            resolve_and_validate_public_host_with(&cf_url, Duration::from_secs(1), |_, _, _| {
                Err("dns lookup timed out".to_owned())
            }),
            Err(DnsValidationError::Transient(msg)) if msg.contains("timed out")
        ));
        assert!(matches!(
            resolve_and_validate_public_host_with(&cf_url, Duration::from_secs(1), |_, _, _| {
                Err("dns lookup failed: temporary failure in name resolution".to_owned())
            }),
            Err(DnsValidationError::Transient(msg)) if msg.contains("dns lookup failed")
        ));
        assert!(matches!(
            resolve_and_validate_public_host_with(&cf_url, Duration::from_secs(1), |_, _, _| {
                Ok(Vec::new())
            }),
            Err(DnsValidationError::Transient(msg)) if msg.contains("no addresses")
        ));

        // SSRF / non-public IP resolutions -> PolicyRejected (never Transient).
        for blocked in [
            "127.0.0.1:443",
            "10.0.0.5:443",
            "169.254.169.254:443",
            "[::1]:443",
        ] {
            let sa: SocketAddr = blocked.parse().unwrap();
            let err = resolve_and_validate_public_host_with(
                &cf_url,
                Duration::from_secs(1),
                |_, _, _| Ok(vec![sa]),
            )
            .expect_err("non-public resolved IP must fail closed");
            assert!(
                matches!(
                    err,
                    DnsValidationError::PolicyRejected {
                        kind: DnsPolicyRejectionKind::NonPublicResolvedIp,
                        ..
                    }
                ),
                "unexpected error for {blocked}: {err:?}"
            );
            assert!(
                !err.to_string().contains(&sa.ip().to_string()),
                "error message must not leak raw resolved private IP"
            );
        }

        let loopback_url = Url::parse("https://127.0.0.1/secret.zip").unwrap();
        assert!(matches!(
            resolve_and_validate_public_host_with(
                &loopback_url,
                Duration::from_secs(1),
                |_, _, _| Ok(Vec::new())
            ),
            Err(DnsValidationError::PolicyRejected {
                kind: DnsPolicyRejectionKind::LoopbackHost,
                ..
            })
        ));

        let private_literal_url = Url::parse("https://10.0.0.5/secret.zip").unwrap();
        assert!(matches!(
            resolve_and_validate_public_host_with(
                &private_literal_url,
                Duration::from_secs(1),
                |_, _, _| Ok(Vec::new())
            ),
            Err(DnsValidationError::PolicyRejected {
                kind: DnsPolicyRejectionKind::NonPublicLiteralIp,
                ..
            })
        ));

        // Upstream proxy DNS timeout/empty -> TransientProxyDns; bad URL never leaks credentials.
        assert!(matches!(
            validate_upstream_proxy_url_with("http://proxy.example.invalid:8080", |_, _, _| {
                Err("dns lookup timed out".to_owned())
            }),
            Err(ProxyBridgeError::TransientProxyDns(_))
        ));
        assert!(matches!(
            validate_upstream_proxy_url_with("http://proxy.example.invalid:8080", |_, _, _| {
                Ok(Vec::new())
            }),
            Err(ProxyBridgeError::TransientProxyDns(_))
        ));
        let bad_proxy_err = validate_upstream_proxy_url("://secret-user:secret-pass@proxy:8080")
            .expect_err("malformed proxy URL must fail");
        assert!(matches!(
            bad_proxy_err,
            ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::InvalidProxyUrl,
                ..
            }
        ));
        assert!(!bad_proxy_err.to_string().contains("secret-pass"));
    }

    #[test]
    fn transient_dns_failure_on_same_url_retries_and_succeeds_without_false_redirect_rejection() {
        use crate::{HttpTransfer, TransferOptions, TransferRequest};
        use insar_core::ManualProxy;
        use std::sync::atomic::AtomicUsize;

        let payload = b"SENTINEL1_SLC_CLOUDFRONT_RETRY_PAYLOAD_OK".to_vec();
        let payload_srv = payload.clone();

        // Local mock HTTP proxy that serves 200 OK once DNS succeeds on retry attempt #2.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock proxy");
        let proxy_port = listener.local_addr().unwrap().port();
        let proxy_hits = Arc::new(AtomicUsize::new(0));
        let proxy_hits_srv = Arc::clone(&proxy_hits);
        let stop_proxy = Arc::new(AtomicBool::new(false));
        let stop_proxy_srv = Arc::clone(&stop_proxy);
        listener.set_nonblocking(true).unwrap();
        let proxy_thread = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !stop_proxy_srv.load(Ordering::Acquire) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 2048];
                        let _ = stream.read(&mut buf);
                        proxy_hits_srv.fetch_add(1, Ordering::SeqCst);
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload_srv.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&payload_srv);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let cf_host = "dy4owt9f80bz7.cloudfront.net";
        let dns_calls = Arc::new(AtomicUsize::new(0));
        let dns_calls_cl = Arc::clone(&dns_calls);
        let resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_host, port, _t| {
                let n = dns_calls_cl.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Err("dns lookup timed out".to_owned())
                } else {
                    Ok(vec![SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                        port,
                    )])
                }
            },
        )));

        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("S1A_IW_SLC_retry.zip");
        let transfer = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 2,
                backoff: Duration::from_millis(10),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Manual(ManualProxy::new("127.0.0.1", proxy_port).unwrap()),
        )
        .unwrap()
        .with_dns_resolver_for_test(resolver);

        let url_str = format!("http://{cf_host}/S1A_IW_SLC__1SDV_TEST.zip");
        let request =
            TransferRequest::new("t-dns-retry", "i-dns-retry", &url_str, dest.clone(), None)
                .unwrap();
        let res = transfer.download(&request, &|| false, &|| false, &mut |_| {});

        stop_proxy.store(true, Ordering::Release);
        let _ = proxy_thread.join();

        // Active HTTP proxy delegates DNS when local DNS fails transiently on a valid public host.
        assert_eq!(
            res.outcome,
            insar_core::DownloadOutcome::Completed,
            "transient local DNS timeout under active HTTP proxy must delegate to proxy and complete: {:?}",
            res.failure
        );
        assert_eq!(res.attempt_count, 1);
        assert_eq!(dns_calls.load(Ordering::SeqCst), 1);
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
    }

    #[test]
    fn lan_campus_wsl2_tailscale_upstream_proxies_are_allowed_while_metadata_and_bad_schemes_fail_closed(
    ) {
        use crate::{HttpTransfer, TransferOptions, TransferRequest};
        use insar_core::ManualProxy;
        use std::sync::atomic::AtomicUsize;

        let pinned_ip: SocketAddr = "93.184.216.34:443".parse().unwrap();
        let host = "dy4owt9f80bz7.cloudfront.net";

        // 1. RFC 1918 LAN/campus/WSL2, RFC 6598 CGNAT/Tailscale, and IPv6 ULA upstream proxies
        //    are accepted with `allow_private_upstream = true` (both http:// bridge and https/socks validation).
        for allowed_proxy in [
            "http://192.168.1.10:7890",
            "http://10.0.0.5:7890",
            "http://172.16.0.5:8080",
            "http://100.64.1.2:7890",
            "http://[fd00::1]:7890",
            "http://[::ffff:127.0.0.1]:7890",
            "http://[::ffff:192.168.1.10]:7890",
        ] {
            let (_guard, bridge_url) = IpPinnedConnectProxyGuard::spawn_with_options(
                allowed_proxy,
                host,
                443,
                &[pinned_ip],
                10,
                true,
            )
            .unwrap_or_else(|e| {
                panic!("LAN/campus/Tailscale proxy {allowed_proxy} must be accepted: {e}")
            });
            assert!(bridge_url.starts_with("http://eostage-pin:"));
        }

        for non_http_allowed in [
            "https://192.168.1.10:8443",
            "https://100.64.1.2:8443",
            "socks5://127.0.0.1:1080",
            "socks5h://192.168.1.10:1080",
            "socks5://10.0.0.5:1080",
            "socks4a://100.64.1.2:1080",
        ] {
            assert!(
                validate_upstream_proxy_url_with_options(non_http_allowed, true).is_ok(),
                "non-http LAN/loopback proxy {non_http_allowed} must pass upstream IP validation"
            );
        }

        // 2. Link-local cloud metadata, unspecified, broadcast, multicast, documentation,
        //    TUN fake-IP, and reserved proxy IPs remain strictly blocked even with `allow_private_upstream = true`.
        for forbidden_proxy in [
            "http://169.254.169.254:80",
            "http://[::ffff:169.254.169.254]:80",
            "http://[fe80::1]:8080",
            "http://0.0.0.0:8080",
            "http://[::]:8080",
            "http://224.0.0.1:8080",
            "http://255.255.255.255:8080",
            "http://192.0.2.1:8080",
            "http://198.18.1.1:8080",
            "http://240.0.0.1:8080",
            "http://[2001:db8::1]:8080",
            "https://169.254.169.254:443",
            "socks5://169.254.169.254:1080",
        ] {
            let err = validate_upstream_proxy_url_with_options(forbidden_proxy, true).expect_err(
                &format!("forbidden proxy {forbidden_proxy} must fail closed"),
            );
            assert!(
                matches!(
                    err,
                    ProxyBridgeError::PolicyRejected {
                        kind: ProxyPolicyRejectionKind::ForbiddenProxyIp,
                        ..
                    }
                ),
                "unexpected error for {forbidden_proxy}: {err:?}"
            );
        }

        // 3. Unpinnable / unsupported proxy schemes fail closed immediately BEFORE DNS lookup
        //    in both `validate_upstream_proxy_url_with_options` and `IpPinnedConnectProxyGuard`.
        for bad_scheme_proxy in ["ftp://127.0.0.1:21", "ftp://unresolvable.proxy.invalid:21"] {
            assert!(
                matches!(
                    validate_upstream_proxy_url_with_options(bad_scheme_proxy, true),
                    Err(ProxyBridgeError::PolicyRejected {
                        kind: ProxyPolicyRejectionKind::UnpinnableProxyScheme,
                        ..
                    })
                ),
                "unsupported scheme {bad_scheme_proxy} must fail closed immediately as UnpinnableProxyScheme"
            );
        }
        assert!(matches!(
            IpPinnedConnectProxyGuard::spawn_with_options(
                "socks5://unresolvable.proxy.invalid:1080",
                host,
                443,
                &[pinned_ip],
                10,
                true,
            ),
            Err(ProxyBridgeError::PolicyRejected {
                kind: ProxyPolicyRejectionKind::UnpinnableProxyScheme,
                ..
            })
        ));

        // 3b. ProxyScopedDnsResolver resolves a validated LAN/campus proxy hostname to its
        //     pinned private IP while keeping target hostnames strictly fail-closed on private IPs.
        {
            use reqwest::dns::Resolve as _;
            let inner = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
                move |_, _, _| Ok(vec!["10.0.0.5:443".parse().unwrap()]),
            )));
            let scoped = ProxyScopedDnsResolver::new(
                "proxy.campus.invalid",
                vec!["10.0.0.5:8443".parse().unwrap()],
                inner,
            );
            let proxy_name: reqwest::dns::Name = "proxy.campus.invalid".parse().unwrap();
            let resolved_proxy: Vec<SocketAddr> = poll_ready_once(scoped.resolve(proxy_name))
                .expect("validated proxy hostname must resolve to pinned LAN IP")
                .collect();
            assert_eq!(resolved_proxy, vec!["10.0.0.5:8443".parse().unwrap()]);

            let target_name: reqwest::dns::Name = host.parse().unwrap();
            assert!(
                poll_ready_once(scoped.resolve(target_name)).is_err(),
                "target hostname resolving to private IP must stay fail-closed even under ProxyScopedDnsResolver"
            );
        }

        // 4. End-to-end: metadata proxy (169.254.169.254) fails closed EVEN when local DNS
        //    fails transiently, with truthful proxy diagnostic (never false `redirect_rejected same_url=true`).
        let tmp = tempfile::tempdir().unwrap();
        let timeout_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_, _, _| Err("dns lookup timed out".to_owned()),
        )));
        let transfer_meta = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 2,
                backoff: Duration::from_millis(5),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Manual(ManualProxy::new("169.254.169.254", 80).unwrap()),
        )
        .unwrap()
        .with_dns_resolver_for_test(timeout_resolver);
        let req_meta = TransferRequest::new(
            "t-meta-proxy",
            "i-meta-proxy",
            "https://dy4owt9f80bz7.cloudfront.net/S1A_IW_SLC__1SDV_TEST.zip",
            tmp.path().join("meta.zip"),
            None,
        )
        .unwrap();
        let res_meta = transfer_meta.download(&req_meta, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_meta.outcome, insar_core::DownloadOutcome::Failed);
        assert_eq!(res_meta.attempt_count, 1);
        let fail_meta = res_meta.failure.expect("metadata proxy failure");
        assert_eq!(fail_meta.code, "DL005");
        assert!(!fail_meta.retryable);
        assert!(fail_meta.reason_zh.contains("forbidden_proxy_ip"));
        assert!(!fail_meta.reason_zh.contains("重定向目标主机"));
        assert!(!fail_meta.reason_zh.contains("same_url=true"));

        // 5. Direct mode (Smart Split default for ASF/CDSE/USGS) retries transient DNS timeouts
        //    across `max_attempts` with truthful `network_cause=dns` diagnostic.
        let direct_dns_calls = Arc::new(AtomicUsize::new(0));
        let direct_dns_calls_cl = Arc::clone(&direct_dns_calls);
        let direct_timeout_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_, _, _| {
                direct_dns_calls_cl.fetch_add(1, Ordering::SeqCst);
                Err("dns lookup timed out".to_owned())
            },
        )));
        let transfer_direct = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 2,
                backoff: Duration::from_millis(5),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Direct,
        )
        .unwrap()
        .with_dns_resolver_for_test(direct_timeout_resolver);
        let req_direct = TransferRequest::new(
            "t-direct-dns",
            "i-direct-dns",
            "https://dy4owt9f80bz7.cloudfront.net/S1A_IW_SLC__1SDV_TEST.zip",
            tmp.path().join("direct_dns.zip"),
            None,
        )
        .unwrap();
        let res_direct = transfer_direct.download(&req_direct, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_direct.outcome, insar_core::DownloadOutcome::Failed);
        assert_eq!(res_direct.attempt_count, 2);
        assert_eq!(direct_dns_calls.load(Ordering::SeqCst), 2);
        let fail_direct = res_direct.failure.expect("direct transient DNS failure");
        assert_eq!(fail_direct.code, "DL005");
        assert!(fail_direct.retryable);
        assert!(fail_direct.reason_zh.contains("network_cause=dns"));
        assert!(!fail_direct.reason_zh.contains("重定向目标主机"));
    }

    #[test]
    fn transient_dns_error_and_non_public_ip_report_truthful_retryability_and_messages() {
        use crate::{HttpTransfer, TransferOptions, TransferRequest};
        use std::sync::atomic::AtomicUsize;

        let cf_url = "https://dy4owt9f80bz7.cloudfront.net/S1A_IW_SLC__1SDV_TEST.zip";
        let tmp = tempfile::tempdir().unwrap();

        // 1. Transient DNS timeout with max_attempts=1 reports retryable DL005 with truthful DNS wording.
        let timeout_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_host, _port, _t| Err("dns lookup timed out".to_owned()),
        )));
        let transfer_timeout = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                backoff: Duration::from_millis(5),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Direct,
        )
        .unwrap()
        .with_dns_resolver_for_test(timeout_resolver);
        let req_timeout = TransferRequest::new(
            "t-dns-to",
            "i-dns-to",
            cf_url,
            tmp.path().join("timeout.zip"),
            None,
        )
        .unwrap();
        let res_timeout =
            transfer_timeout.download(&req_timeout, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_timeout.outcome, insar_core::DownloadOutcome::Failed);
        assert_eq!(res_timeout.attempt_count, 1);
        let fail_timeout = res_timeout.failure.expect("transient DNS failure");
        assert_eq!(fail_timeout.code, "DL005");
        assert!(
            fail_timeout.retryable,
            "transient DNS timeout must be retryable"
        );
        assert!(fail_timeout
            .reason_zh
            .contains("dy4owt9f80bz7.cloudfront.net"));
        assert!(fail_timeout.reason_zh.contains("network_cause=dns"));
        assert!(fail_timeout.reason_zh.contains("[source=network]"));
        assert!(
            !fail_timeout.reason_zh.contains("重定向目标主机"),
            "transient DNS failure must never claim redirect rejection: {}",
            fail_timeout.reason_zh
        );
        assert!(
            !fail_timeout.reason_zh.contains("被冻结的远程主机策略拒绝"),
            "transient DNS failure must never claim frozen host policy rejection: {}",
            fail_timeout.reason_zh
        );

        // 1b. Empty DNS response with max_attempts=1 also reports retryable DL005 with truthful DNS wording.
        let empty_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_host, _port, _t| Ok(Vec::new()),
        )));
        let transfer_empty = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 1,
                backoff: Duration::from_millis(5),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Direct,
        )
        .unwrap()
        .with_dns_resolver_for_test(empty_resolver);
        let req_empty = TransferRequest::new(
            "t-dns-empty",
            "i-dns-empty",
            cf_url,
            tmp.path().join("empty.zip"),
            None,
        )
        .unwrap();
        let res_empty = transfer_empty.download(&req_empty, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_empty.outcome, insar_core::DownloadOutcome::Failed);
        let fail_empty = res_empty.failure.expect("empty DNS response failure");
        assert_eq!(fail_empty.code, "DL005");
        assert!(fail_empty.retryable);
        assert!(fail_empty.reason_zh.contains("network_cause=dns"));
        assert!(!fail_empty.reason_zh.contains("重定向目标主机"));

        // 2. Private IP DNS resolution stays fail-closed (retryable=false, stops at attempt 1, no raw IP leak).
        let private_calls = Arc::new(AtomicUsize::new(0));
        let private_calls_cl = Arc::clone(&private_calls);
        let private_resolver = Arc::new(SsrfPinnedDnsResolver::with_resolver(Arc::new(
            move |_host, _port, _t| {
                private_calls_cl.fetch_add(1, Ordering::SeqCst);
                Ok(vec!["10.0.0.5:443".parse().unwrap()])
            },
        )));
        let transfer_priv = HttpTransfer::new_with_proxy_policy(
            TransferOptions {
                max_attempts: 3,
                backoff: Duration::from_millis(5),
                timeout: Duration::from_secs(3),
                ..TransferOptions::default()
            },
            ProxyPolicy::Direct,
        )
        .unwrap()
        .with_dns_resolver_for_test(private_resolver);
        let req_priv = TransferRequest::new(
            "t-dns-priv",
            "i-dns-priv",
            cf_url,
            tmp.path().join("private.zip"),
            None,
        )
        .unwrap();
        let res_priv = transfer_priv.download(&req_priv, &|| false, &|| false, &mut |_| {});
        assert_eq!(res_priv.outcome, insar_core::DownloadOutcome::Failed);
        assert_eq!(
            res_priv.attempt_count, 1,
            "SSRF policy rejection must fail closed without retrying"
        );
        assert_eq!(private_calls.load(Ordering::SeqCst), 1);
        let fail_priv = res_priv.failure.expect("private IP rejection failure");
        assert_eq!(fail_priv.code, "DL005");
        assert!(!fail_priv.retryable);
        assert!(fail_priv.reason_zh.contains("dy4owt9f80bz7.cloudfront.net"));
        assert!(fail_priv.reason_zh.contains("non_public_resolved_ip"));
        assert!(
            !fail_priv.reason_zh.contains("10.0.0.5"),
            "private IP rejection must not leak raw private IP: {}",
            fail_priv.reason_zh
        );
        assert!(
            !fail_priv.reason_zh.contains("重定向目标主机"),
            "DNS SSRF rejection must not claim redirect rejection: {}",
            fail_priv.reason_zh
        );
    }
}
