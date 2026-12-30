use std::fs;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use insar_core::ProxyPolicy;
use url::{Host, Url};

use crate::network_proxy::blocking_builder_with_proxy;

use super::DeclarativeCatalogError;

pub const MAX_CATALOG_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_REDIRECT_HOPS: usize = 5;

const USER_AGENT: &str = concat!("EOStage-DeclarativeCatalog/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone)]
pub struct SecurityConfig {
    /// Strictly for localhost/127.0.0.1/::1 loopback tests. Must remain `false` in production.
    pub allow_loopback_http: bool,
    pub max_response_bytes: usize,
    pub timeout: Duration,
    pub proxy_policy: ProxyPolicy,
    /// When `true`, resolves domain names and verifies every resolved IP is publicly routable.
    pub resolve_dns: bool,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            allow_loopback_http: false,
            max_response_bytes: MAX_CATALOG_RESPONSE_BYTES,
            timeout: Duration::from_secs(30),
            proxy_policy: ProxyPolicy::System,
            resolve_dns: true,
        }
    }
}

/// A validated URL together with any DNS-resolved socket addresses that must be
/// pinned into the HTTP client to eliminate DNS rebinding TOCTOU windows.
#[derive(Debug, Clone)]
pub struct ValidatedUrl {
    pub url: Url,
    pub resolved_addrs: Vec<SocketAddr>,
}

pub fn is_loopback_host(host: Option<Host<&str>>) -> bool {
    match host {
        Some(Host::Domain(domain)) => domain
            .trim_end_matches('.')
            .eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

pub fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_this_network = octets[0] == 0;
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 0b0100_0000;
    let is_benchmark = octets[0] == 198 && matches!(octets[1], 18 | 19);
    let is_reserved = octets[0] >= 240;
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_this_network
        || is_cgnat
        || is_benchmark
        || is_reserved)
}

pub fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    // Handle IPv4-mapped IPv6 (::ffff:0:0/96) via IPv4 rules first.
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let segments = ip.segments();
    // Require IANA Global Unicast (2000::/3). This rejects unspecified (::),
    // loopback (::1), deprecated IPv4-compatible (::/96), IPv4-translated
    // (::ffff:0:0:0/96), NAT64 (64:ff9b::/96, 64:ff9b:1::/48), Discard-Only
    // (100::/64), ULA (fc00::/7), link-local (fe80::/10), site-local
    // (fec0::/10), and multicast (ff00::/8) by default.
    if (segments[0] & 0xe000) != 0x2000 {
        return false;
    }
    // Teredo (2001:0000::/32, RFC 4380)
    if segments[0] == 0x2001 && segments[1] == 0x0000 {
        return false;
    }
    // Benchmarking (2001:0002:0000::/48, RFC 5180)
    if segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0x0000 {
        return false;
    }
    // ORCHID (2001:0010::/28, RFC 4843) and ORCHIDv2 (2001:0020::/28, RFC 7343)
    if segments[0] == 0x2001
        && ((segments[1] & 0xfff0) == 0x0010 || (segments[1] & 0xfff0) == 0x0020)
    {
        return false;
    }
    // Documentation (2001:0db8::/32, RFC 3849)
    if segments[0] == 0x2001 && segments[1] == 0x0db8 {
        return false;
    }
    // 6to4 (2002::/16, RFC 3056): reject non-public embedded IPv4 addresses
    if segments[0] == 0x2002 {
        let embedded = Ipv4Addr::from(((segments[1] as u32) << 16) | (segments[2] as u32));
        return is_public_ipv4(embedded);
    }
    // 6bone (3ffe::/16, RFC 3701)
    segments[0] != 0x3ffe
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

/// Returns `true` when `ip` falls in RFC 2544 (`198.18.0.0/15`, or IPv4-mapped
/// IPv6 equivalent), widely used by Clash/Mihomo/Sing-box TUN Fake-IP DNS.
/// Permitted ONLY for DNS answers of validated non-literal HTTPS domain names —
/// never for literal IP URLs.
pub fn is_tun_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 198 && (b == 18 || b == 19)
        }
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some_and(|v4| {
            let [a, b, ..] = v4.octets();
            a == 198 && (b == 18 || b == 19)
        }),
    }
}

/// Whether local DNS lookup failures / empty answers may be delegated to an
/// active explicit HTTP proxy (proxy-only network with no local DNS).
/// Note: when local DNS *does* resolve under `ProxyPolicy::Manual`, every
/// returned IP is still strictly screened against non-public/non-TUN targets so
/// `*.nip.io`, `localtest.me`, loopback, RFC1918, and metadata domains fail closed.
pub fn allow_unresolved_local_dns_for_proxy(config: &SecurityConfig) -> bool {
    matches!(config.proxy_policy, ProxyPolicy::Manual(_))
}

/// Validates a domain's local DNS resolution result against SSRF rules.
/// - Any resolved IP that is neither `is_public_ip` nor `is_tun_fake_ip` ALWAYS
///   fails closed with `SecurityViolation`, even under `ProxyPolicy::Manual`.
/// - Only when local DNS returns `Err(_)` or empty under `allow_unresolved_for_proxy`
///   is remote proxy resolution permitted (`Ok(Vec::new())`).
pub fn validate_resolved_domain_addrs(
    domain_lc: &str,
    lookup: Result<Vec<SocketAddr>, String>,
    allow_unresolved_for_proxy: bool,
) -> Result<Vec<SocketAddr>, DeclarativeCatalogError> {
    match lookup {
        Ok(addrs) if !addrs.is_empty() => {
            for addr in &addrs {
                if !(is_public_ip(addr.ip()) || is_tun_fake_ip(addr.ip())) {
                    return Err(DeclarativeCatalogError::SecurityViolation(format!(
                        "host '{domain_lc}' resolved to non-public IP '{}'",
                        addr.ip()
                    )));
                }
            }
            Ok(addrs)
        }
        Ok(_) => {
            if allow_unresolved_for_proxy {
                Ok(Vec::new())
            } else {
                Err(DeclarativeCatalogError::SecurityViolation(format!(
                    "DNS resolution returned no addresses for '{domain_lc}'"
                )))
            }
        }
        Err(err) => {
            if allow_unresolved_for_proxy {
                Ok(Vec::new())
            } else {
                Err(DeclarativeCatalogError::SecurityViolation(format!(
                    "DNS resolution failed for '{domain_lc}': {err}"
                )))
            }
        }
    }
}

/// Computes the effective host allowlist for a manifest endpoint.
/// When `allowed_hosts` is empty, pins to the `base_url` host so redirects
/// cannot escape to arbitrary third-party hosts.
pub fn effective_allowed_hosts(
    base_url: &str,
    allowed_hosts: &[String],
) -> Result<Vec<String>, DeclarativeCatalogError> {
    if !allowed_hosts.is_empty() {
        return Ok(allowed_hosts.to_vec());
    }
    let parsed = Url::parse(base_url.trim()).map_err(|err| {
        DeclarativeCatalogError::SecurityViolation(format!(
            "malformed base_url for host allowlist derivation: {err}"
        ))
    })?;
    let host_str = parsed.host_str().ok_or_else(|| {
        DeclarativeCatalogError::SecurityViolation("base_url is missing host".to_owned())
    })?;
    let normalized = host_str
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(DeclarativeCatalogError::SecurityViolation(
            "base_url host is empty".to_owned(),
        ));
    }
    Ok(vec![normalized])
}

fn check_host_allowlist(
    parsed: &Url,
    allowed_hosts: &[String],
) -> Result<(), DeclarativeCatalogError> {
    if allowed_hosts.is_empty() {
        return Ok(());
    }
    let host_str = parsed.host_str().ok_or_else(|| {
        DeclarativeCatalogError::SecurityViolation("URL is missing host".to_owned())
    })?;
    let normalized = host_str
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let matched = allowed_hosts.iter().any(|allowed| {
        allowed
            .trim()
            .trim_matches(|c| c == '[' || c == ']')
            .trim_end_matches('.')
            .eq_ignore_ascii_case(&normalized)
    });
    if !matched {
        return Err(DeclarativeCatalogError::SecurityViolation(format!(
            "host '{host_str}' is not in the manifest allowed_hosts list"
        )));
    }
    Ok(())
}

pub fn validate_url(
    raw: &str,
    allow_loopback_http: bool,
    allowed_hosts: &[String],
    check_dns: bool,
) -> Result<Url, DeclarativeCatalogError> {
    validate_url_with_addrs(raw, allow_loopback_http, allowed_hosts, check_dns)
        .map(|validated| validated.url)
}

/// Validates a URL against scheme, SSRF, and host-allowlist policies, returning
/// both the parsed `Url` and any DNS-resolved `SocketAddr`s for connection pinning.
pub fn validate_url_with_addrs(
    raw: &str,
    allow_loopback_http: bool,
    allowed_hosts: &[String],
    check_dns: bool,
) -> Result<ValidatedUrl, DeclarativeCatalogError> {
    validate_url_with_policy_and_addrs(raw, allow_loopback_http, allowed_hosts, check_dns, false)
}

/// Same as `validate_url_with_addrs`, with an explicit `allow_unresolved_for_proxy`
/// flag for `ProxyPolicy::Manual`: local DNS is still screened when reachable (so
/// `*.nip.io`, `localtest.me`, loopback, RFC1918, and metadata domains fail closed),
/// while pure-proxy networks where local DNS fails or returns empty may delegate
/// hostname resolution to the proxy.
pub fn validate_url_with_policy_and_addrs(
    raw: &str,
    allow_loopback_http: bool,
    allowed_hosts: &[String],
    check_dns: bool,
    allow_unresolved_for_proxy: bool,
) -> Result<ValidatedUrl, DeclarativeCatalogError> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).map_err(|err| {
        DeclarativeCatalogError::SecurityViolation(format!("malformed URL: {err}"))
    })?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DeclarativeCatalogError::SecurityViolation(
            "URLs with embedded credentials are not permitted".to_owned(),
        ));
    }

    let host = parsed.host().ok_or_else(|| {
        DeclarativeCatalogError::SecurityViolation("URL is missing host".to_owned())
    })?;

    let is_loopback = is_loopback_host(parsed.host());

    if allow_loopback_http && is_loopback {
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(DeclarativeCatalogError::SecurityViolation(format!(
                "disallowed URL scheme '{}'",
                parsed.scheme()
            )));
        }
        check_host_allowlist(&parsed, allowed_hosts)?;
        let mut resolved_addrs = Vec::new();
        if check_dns {
            if let Host::Domain(domain) = host {
                let domain_lc = domain.trim_end_matches('.').to_ascii_lowercase();
                let port = parsed.port_or_known_default().unwrap_or(80);
                let addrs = (domain_lc.as_str(), port)
                    .to_socket_addrs()
                    .map_err(|err| {
                        DeclarativeCatalogError::SecurityViolation(format!(
                            "DNS resolution failed for '{domain_lc}': {err}"
                        ))
                    })?;
                for addr in addrs {
                    let is_addr_loopback = match addr.ip() {
                        IpAddr::V4(v4) => v4.is_loopback(),
                        IpAddr::V6(v6) => {
                            v6.is_loopback()
                                || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
                        }
                    };
                    if !is_addr_loopback {
                        return Err(DeclarativeCatalogError::SecurityViolation(format!(
                            "loopback host '{domain_lc}' resolved to non-loopback IP '{}'",
                            addr.ip()
                        )));
                    }
                    resolved_addrs.push(addr);
                }
                if resolved_addrs.is_empty() {
                    return Err(DeclarativeCatalogError::SecurityViolation(format!(
                        "DNS resolution returned no addresses for '{domain_lc}'"
                    )));
                }
            }
        }
        return Ok(ValidatedUrl {
            url: parsed,
            resolved_addrs,
        });
    }

    if parsed.scheme() != "https" {
        return Err(DeclarativeCatalogError::SecurityViolation(format!(
            "only https URLs are permitted, got '{}'",
            parsed.scheme()
        )));
    }

    let mut resolved_addrs = Vec::new();

    match host {
        Host::Domain(domain) => {
            let domain_lc = domain.trim_end_matches('.').to_ascii_lowercase();
            if domain_lc.is_empty()
                || !domain_lc.contains('.')
                || domain_lc == "localhost"
                || domain_lc.ends_with(".localhost")
                || domain_lc.ends_with(".local")
                || domain_lc.ends_with(".internal")
            {
                return Err(DeclarativeCatalogError::SecurityViolation(format!(
                    "host '{domain}' is not a public domain"
                )));
            }
            check_host_allowlist(&parsed, allowed_hosts)?;
            if check_dns {
                let port = parsed.port_or_known_default().unwrap_or(443);
                let lookup = (domain_lc.as_str(), port)
                    .to_socket_addrs()
                    .map(|it| it.collect::<Vec<_>>())
                    .map_err(|err| err.to_string());
                resolved_addrs =
                    validate_resolved_domain_addrs(&domain_lc, lookup, allow_unresolved_for_proxy)?;
            }
        }
        Host::Ipv4(ip) => {
            if !is_public_ipv4(ip) {
                return Err(DeclarativeCatalogError::SecurityViolation(format!(
                    "IPv4 address '{ip}' is not publicly routable"
                )));
            }
            check_host_allowlist(&parsed, allowed_hosts)?;
        }
        Host::Ipv6(ip) => {
            if !is_public_ipv6(ip) {
                return Err(DeclarativeCatalogError::SecurityViolation(format!(
                    "IPv6 address '{ip}' is not publicly routable"
                )));
            }
            check_host_allowlist(&parsed, allowed_hosts)?;
        }
    }

    Ok(ValidatedUrl {
        url: parsed,
        resolved_addrs,
    })
}

pub fn redirect_target_allowed(
    initial: Option<&Url>,
    target: &Url,
    allow_loopback_http: bool,
    allowed_hosts: &[String],
    check_dns: bool,
) -> Result<(), DeclarativeCatalogError> {
    redirect_target_allowed_with_addrs(
        initial,
        target,
        allow_loopback_http,
        allowed_hosts,
        check_dns,
    )
    .map(|_| ())
}

pub fn redirect_target_allowed_with_addrs(
    initial: Option<&Url>,
    target: &Url,
    allow_loopback_http: bool,
    allowed_hosts: &[String],
    check_dns: bool,
) -> Result<ValidatedUrl, DeclarativeCatalogError> {
    redirect_target_allowed_with_policy_and_addrs(
        initial,
        target,
        allow_loopback_http,
        allowed_hosts,
        check_dns,
        false,
    )
}

pub fn redirect_target_allowed_with_policy_and_addrs(
    initial: Option<&Url>,
    target: &Url,
    allow_loopback_http: bool,
    allowed_hosts: &[String],
    check_dns: bool,
    allow_unresolved_for_proxy: bool,
) -> Result<ValidatedUrl, DeclarativeCatalogError> {
    if allow_loopback_http && is_loopback_host(target.host()) {
        let initial_is_loopback = initial.is_some_and(|u| is_loopback_host(u.host()));
        if !initial_is_loopback {
            return Err(DeclarativeCatalogError::SecurityViolation(
                "redirect from public host to loopback host is blocked".to_owned(),
            ));
        }
    }
    let effective_hosts = if allowed_hosts.is_empty() {
        if let Some(init) = initial {
            effective_allowed_hosts(init.as_str(), allowed_hosts)?
        } else {
            Vec::new()
        }
    } else {
        allowed_hosts.to_vec()
    };
    validate_url_with_policy_and_addrs(
        target.as_str(),
        allow_loopback_http,
        &effective_hosts,
        check_dns,
        allow_unresolved_for_proxy,
    )
}

/// Builds a single-hop hardened `reqwest::blocking::Client` with automatic redirects
/// disabled (`Policy::none()`) and DNS pinned via `resolve_to_addrs` when validated
/// non-TUN public addresses were resolved under non-Manual routing.
pub fn build_pinned_hop_client(
    config: &SecurityConfig,
    validated: &ValidatedUrl,
) -> Result<reqwest::blocking::Client, DeclarativeCatalogError> {
    let connect_timeout = config.timeout.min(Duration::from_secs(10));
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(config.timeout)
        .connect_timeout(connect_timeout)
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(USER_AGENT);

    let has_tun_fake_ip = validated
        .resolved_addrs
        .iter()
        .any(|addr| is_tun_fake_ip(addr.ip()));
    if !matches!(config.proxy_policy, ProxyPolicy::Manual(_)) && !has_tun_fake_ip {
        if let Some(Host::Domain(domain)) = validated.url.host() {
            if !validated.resolved_addrs.is_empty() {
                let domain_lc = domain.trim_end_matches('.').to_ascii_lowercase();
                builder = builder.resolve_to_addrs(&domain_lc, &validated.resolved_addrs);
            }
        }
    }

    blocking_builder_with_proxy(builder, config.proxy_policy)
        .build()
        .map_err(|err| {
            DeclarativeCatalogError::SecurityViolation(format!(
                "failed to construct hardened HTTP client: {err}"
            ))
        })
}

pub fn read_bounded_bytes(
    response: reqwest::blocking::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, DeclarativeCatalogError> {
    if let Some(content_length) = response.content_length() {
        if content_length > max_bytes as u64 {
            return Err(DeclarativeCatalogError::ResponseTooLarge {
                limit_bytes: max_bytes,
                actual_bytes: usize::try_from(content_length).ok(),
            });
        }
    }
    let mut buffer = Vec::new();
    response
        .take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buffer)
        .map_err(|err| {
            DeclarativeCatalogError::DecodeError(format!(
                "failed to read HTTP response body: {err}"
            ))
        })?;
    if buffer.len() > max_bytes {
        return Err(DeclarativeCatalogError::ResponseTooLarge {
            limit_bytes: max_bytes,
            actual_bytes: Some(buffer.len()),
        });
    }
    Ok(buffer)
}

fn is_macos_os_root_symlink(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        path == Path::new("/var") || path == Path::new("/tmp") || path == Path::new("/etc")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

/// Rejects `..` parent-directory traversal and any symlink at `path` or any of its
/// ancestor directories (anchoring relative paths against the current working directory).
pub fn check_no_symlink_ancestors(path: &Path) -> Result<(), DeclarativeCatalogError> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(DeclarativeCatalogError::SecurityViolation(format!(
            "manifest path '{}' must not contain '..' parent directory components",
            path.display()
        )));
    }
    let anchored: PathBuf = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut prefix = PathBuf::new();
    for component in anchored.components() {
        prefix.push(component);
        if matches!(
            component,
            Component::Prefix(_) | Component::RootDir | Component::CurDir
        ) {
            continue;
        }
        if is_macos_os_root_symlink(&prefix) {
            continue;
        }
        let meta = fs::symlink_metadata(&prefix)?;
        if meta.file_type().is_symlink() {
            return Err(DeclarativeCatalogError::SymlinkRejected(format!(
                "path component '{}' is a symbolic link",
                prefix.display()
            )));
        }
    }
    Ok(())
}

/// Reads a catalog plugin manifest file with strict symlink rejection, post-open
/// file identity verification against symlink-swap TOCTOU, and size cap.
pub fn read_bounded_manifest_file(path: &Path) -> Result<String, DeclarativeCatalogError> {
    check_no_symlink_ancestors(path)?;
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(DeclarativeCatalogError::SymlinkRejected(format!(
            "manifest '{}' is a symbolic link",
            path.display()
        )));
    }
    if !meta.is_file() {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "manifest path '{}' is not a regular file",
            path.display()
        )));
    }
    if meta.len() > MAX_MANIFEST_BYTES as u64 {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "manifest '{}' exceeds maximum size of {} bytes",
            path.display(),
            MAX_MANIFEST_BYTES
        )));
    }

    let file = open_verified_manifest_file(path, &meta)?;

    let mut bytes = Vec::with_capacity(meta.len().min(MAX_MANIFEST_BYTES as u64) as usize);
    file.take((MAX_MANIFEST_BYTES as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(DeclarativeCatalogError::InvalidManifest(format!(
            "manifest '{}' exceeded maximum size of {} bytes during read",
            path.display(),
            MAX_MANIFEST_BYTES
        )));
    }
    String::from_utf8(bytes).map_err(|err| {
        DeclarativeCatalogError::DecodeError(format!(
            "manifest '{}' is not valid UTF-8: {err}",
            path.display()
        ))
    })
}

fn open_verified_manifest_file(
    path: &Path,
    lstat_meta: &fs::Metadata,
) -> Result<fs::File, DeclarativeCatalogError> {
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT (0x0020_0000): do not follow reparse points/symlinks.
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x0020_0000)
            .open(path)?
    };
    #[cfg(not(windows))]
    let file = fs::File::open(path)?;

    let open_meta = file.metadata()?;
    if !open_meta.is_file() {
        return Err(DeclarativeCatalogError::SymlinkRejected(format!(
            "opened manifest '{}' is not a regular file",
            path.display()
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (lstat_meta.dev(), lstat_meta.ino()) != (open_meta.dev(), open_meta.ino()) {
            return Err(DeclarativeCatalogError::SymlinkRejected(format!(
                "manifest '{}' changed identity between lstat and open (possible symlink swap)",
                path.display()
            )));
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (open_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(DeclarativeCatalogError::SymlinkRejected(format!(
                "manifest '{}' is a Windows reparse point / symbolic link",
                path.display()
            )));
        }
        let _ = lstat_meta;
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = lstat_meta;
    }

    Ok(file)
}

#[cfg(test)]
mod tun_and_proxy_tests {
    use super::*;

    #[test]
    fn tun_fake_ip_helper_and_manual_proxy_local_dns_policy() {
        assert!(is_tun_fake_ip("198.18.0.1".parse().unwrap()));
        assert!(is_tun_fake_ip("198.19.255.254".parse().unwrap()));
        assert!(!is_tun_fake_ip("198.20.0.1".parse().unwrap()));
        assert!(!is_tun_fake_ip("127.0.0.1".parse().unwrap()));

        // Literal IP 198.18.0.1 URL MUST remain blocked
        assert!(validate_url("https://198.18.0.1/stac", false, &[], false).is_err());

        // Manual proxy permits unresolved local DNS (proxy-only network), while STILL
        // screening resolved non-public IPs (blocking *.nip.io / localtest.me / metadata)!
        let mut cfg = SecurityConfig::default();
        assert!(!allow_unresolved_local_dns_for_proxy(&cfg));
        cfg.proxy_policy =
            ProxyPolicy::Manual(insar_core::ManualProxy::new("127.0.0.1", 7890).unwrap());
        assert!(allow_unresolved_local_dns_for_proxy(&cfg));

        let loopback = SocketAddr::from(([127, 0, 0, 1], 443));
        let metadata = SocketAddr::from(([169, 254, 169, 254], 443));
        let rfc1918 = SocketAddr::from(([192, 168, 1, 1], 443));
        let tun_ip = SocketAddr::from(([198, 18, 0, 42], 443));

        // Even with allow_unresolved_for_proxy=true (Manual proxy), resolved private/loopback/metadata IPs MUST fail closed
        assert!(
            validate_resolved_domain_addrs("127.0.0.1.nip.io", Ok(vec![loopback]), true).is_err()
        );
        assert!(
            validate_resolved_domain_addrs("169.254.169.254.nip.io", Ok(vec![metadata]), true)
                .is_err()
        );
        assert!(
            validate_resolved_domain_addrs("corp.example.com", Ok(vec![rfc1918]), true).is_err()
        );

        // TUN Fake-IP for validated domain is allowed
        assert_eq!(
            validate_resolved_domain_addrs("stac.example.org", Ok(vec![tun_ip]), true).unwrap(),
            vec![tun_ip]
        );

        // Local DNS failure / empty allowed ONLY when allow_unresolved_for_proxy=true
        assert!(
            validate_resolved_domain_addrs("stac.example.org", Err("NXDOMAIN".into()), true)
                .unwrap()
                .is_empty()
        );
        assert!(
            validate_resolved_domain_addrs("stac.example.org", Ok(vec![]), true)
                .unwrap()
                .is_empty()
        );
        assert!(
            validate_resolved_domain_addrs("stac.example.org", Err("NXDOMAIN".into()), false)
                .is_err()
        );
    }
}
