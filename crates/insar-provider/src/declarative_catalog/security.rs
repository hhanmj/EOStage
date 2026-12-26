use std::fs;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};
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
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let segments = ip.segments();
    // Deprecated IPv4-compatible IPv6 (::/96)
    if segments[0..6] == [0; 6] {
        let embedded = Ipv4Addr::from(((segments[6] as u32) << 16) | (segments[7] as u32));
        return is_public_ipv4(embedded);
    }
    // Local-use NAT64 (64:ff9b:1::/48, RFC 8215)
    if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001 {
        return false;
    }
    // Well-known NAT64 (64:ff9b::/96, RFC 6052)
    if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2..6] == [0; 4] {
        let embedded = Ipv4Addr::from(((segments[6] as u32) << 16) | (segments[7] as u32));
        return is_public_ipv4(embedded);
    }
    // 6to4 (2002::/16, RFC 3056)
    if segments[0] == 0x2002 {
        let embedded = Ipv4Addr::from(((segments[1] as u32) << 16) | (segments[2] as u32));
        return is_public_ipv4(embedded);
    }
    let is_unique_local = (segments[0] & 0xfe00) == 0xfc00;
    let is_unicast_link_local = (segments[0] & 0xffc0) == 0xfe80;
    let is_documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_unique_local
        || is_unicast_link_local
        || is_documentation)
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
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
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).map_err(|err| {
        DeclarativeCatalogError::SecurityViolation(format!("malformed URL '{trimmed}': {err}"))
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
        return Ok(parsed);
    }

    if parsed.scheme() != "https" {
        return Err(DeclarativeCatalogError::SecurityViolation(format!(
            "only https URLs are permitted, got '{}'",
            parsed.scheme()
        )));
    }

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
                let addrs = (domain_lc.as_str(), port)
                    .to_socket_addrs()
                    .map_err(|err| {
                        DeclarativeCatalogError::SecurityViolation(format!(
                            "DNS resolution failed for '{domain_lc}': {err}"
                        ))
                    })?;
                let mut resolved_any = false;
                for addr in addrs {
                    resolved_any = true;
                    if !is_public_ip(addr.ip()) {
                        return Err(DeclarativeCatalogError::SecurityViolation(format!(
                            "host '{domain_lc}' resolved to non-public IP '{}'",
                            addr.ip()
                        )));
                    }
                }
                if !resolved_any {
                    return Err(DeclarativeCatalogError::SecurityViolation(format!(
                        "DNS resolution returned no addresses for '{domain_lc}'"
                    )));
                }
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

    Ok(parsed)
}

pub fn redirect_target_allowed(
    initial: Option<&Url>,
    target: &Url,
    allow_loopback_http: bool,
    allowed_hosts: &[String],
    check_dns: bool,
) -> Result<(), DeclarativeCatalogError> {
    if allow_loopback_http && is_loopback_host(target.host()) {
        let initial_is_loopback = initial.is_some_and(|u| is_loopback_host(u.host()));
        if !initial_is_loopback {
            return Err(DeclarativeCatalogError::SecurityViolation(
                "redirect from public host to loopback host is blocked".to_owned(),
            ));
        }
    }
    validate_url(
        target.as_str(),
        allow_loopback_http,
        allowed_hosts,
        check_dns,
    )
    .map(|_| ())
}

pub fn build_hardened_client(
    config: &SecurityConfig,
    allowed_hosts: Vec<String>,
) -> Result<reqwest::blocking::Client, DeclarativeCatalogError> {
    let allow_loopback = config.allow_loopback_http;
    let resolve_dns = config.resolve_dns;
    let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECT_HOPS {
            return attempt.error("HTTP redirect limit exceeded");
        }
        match redirect_target_allowed(
            attempt.previous().first(),
            attempt.url(),
            allow_loopback,
            &allowed_hosts,
            resolve_dns,
        ) {
            Ok(()) => attempt.follow(),
            Err(err) => attempt.error(err),
        }
    });

    let connect_timeout = config.timeout.min(Duration::from_secs(10));
    let builder = reqwest::blocking::Client::builder()
        .timeout(config.timeout)
        .connect_timeout(connect_timeout)
        .referer(false)
        .redirect(redirect_policy)
        .user_agent(USER_AGENT);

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

/// Rejects any symlink at `path` or any of its ancestor directories.
pub fn check_no_symlink_ancestors(path: &Path) -> Result<(), DeclarativeCatalogError> {
    let mut prefix = PathBuf::new();
    for component in path.components() {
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

/// Reads a catalog plugin manifest file with strict symlink rejection and size cap.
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
    let file = fs::File::open(path)?;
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
