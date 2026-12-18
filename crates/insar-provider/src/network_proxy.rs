//! The one place that turns a provider network policy into reqwest proxy
//! settings. Every provider and transfer client builder goes through here so
//! a saved manual proxy reaches all ordinary data-source requests.

use std::hash::{Hash, Hasher};

use insar_core::{ChannelProxyPolicies, ManualProxy, NetworkSourceChannel, ProxyPolicy};

/// Identity of the route a newly built client will use. It includes both the
/// product policy and the effective ambient route, because a System client
/// captures environment/OS proxy discovery when its connection pool is built.
/// The digest is only an equality token; it is never logged. Network pause
/// records persist it solely to reject unchanged-route recovery after restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProxyFingerprint(u64);

/// Stable FNV-1a equality token: persisted pause evidence must compare equal
/// across process restarts and application upgrades.
#[derive(Default)]
struct StableHasher(u64);

impl Hasher for StableHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        if self.0 == 0 {
            self.0 = 0xcbf29ce484222325;
        }
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
}

impl ProxyFingerprint {
    pub fn token(&self) -> u64 {
        self.0
    }

    pub fn for_policy(policy: ProxyPolicy) -> Self {
        let mut hash = StableHasher::default();
        Self::hash_policy(&mut hash, policy);
        Self(hash.finish())
    }

    pub fn for_channel_policies(policies: ChannelProxyPolicies) -> Self {
        let mut hash = StableHasher::default();
        for ch in NetworkSourceChannel::ALL {
            ch.as_str().hash(&mut hash);
            Self::hash_policy(&mut hash, policies.for_channel(ch).route());
        }
        "fallback".hash(&mut hash);
        Self::hash_policy(&mut hash, policies.fallback.route());
        Self(hash.finish())
    }

    fn hash_policy(hash: &mut StableHasher, policy: ProxyPolicy) {
        format!("{policy:?}").hash(hash);
        if policy == ProxyPolicy::System {
            for key in [
                "HTTP_PROXY",
                "http_proxy",
                "HTTPS_PROXY",
                "https_proxy",
                "ALL_PROXY",
                "all_proxy",
                "NO_PROXY",
                "no_proxy",
            ] {
                key.hash(hash);
                std::env::var_os(key).hash(hash);
            }
            #[cfg(target_os = "macos")]
            {
                "macos-system-configuration".hash(hash);
                macos_proxy_state().hash(hash);
            }
            #[cfg(target_os = "windows")]
            {
                "windows-wininet".hash(hash);
                windows_proxy_state().hash(hash);
            }
            // Linux system clients follow the environment variables above.
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_proxy_state() -> String {
    use system_configuration::dynamic_store::SCDynamicStoreBuilder;
    SCDynamicStoreBuilder::new("EOStage proxy fingerprint")
        .build()
        .and_then(|store| store.get_proxies())
        .map(|proxies| format!("{proxies:?}"))
        .unwrap_or_else(|| "unavailable".to_owned())
}

#[cfg(target_os = "windows")]
fn windows_proxy_state() -> String {
    let Ok(key) = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
    else {
        return "unavailable".to_owned();
    };
    [
        "ProxyEnable",
        "ProxyServer",
        "AutoConfigURL",
        "ProxyOverride",
    ]
    .iter()
    .map(|name| {
        if key.get_type(name).ok() == Some(windows_registry::Type::U32) {
            format!("{name}={:?}", key.get_u32(name))
        } else {
            match key.get_string(name) {
                Ok(value) => format!("{name}={value}"),
                Err(error) => format!("{name}=missing:{error:?}"),
            }
        }
    })
    .collect::<Vec<_>>()
    .join(";")
}

pub fn blocking_builder_with_proxy(
    builder: reqwest::blocking::ClientBuilder,
    policy: ProxyPolicy,
) -> reqwest::blocking::ClientBuilder {
    match policy {
        ProxyPolicy::System => builder,
        ProxyPolicy::Direct => builder.no_proxy(),
        ProxyPolicy::Manual(proxy) => builder.no_proxy().proxy(manual_proxy(proxy)),
    }
}

pub fn async_builder_with_proxy(
    builder: reqwest::ClientBuilder,
    policy: ProxyPolicy,
) -> reqwest::ClientBuilder {
    match policy {
        ProxyPolicy::System => builder,
        ProxyPolicy::Direct => builder.no_proxy(),
        ProxyPolicy::Manual(proxy) => builder.no_proxy().proxy(manual_proxy(proxy)),
    }
}

fn manual_proxy(proxy: ManualProxy) -> reqwest::Proxy {
    // ManualProxy only holds a validated DNS name or IP literal and a nonzero
    // port, so the URL always parses.
    reqwest::Proxy::all(proxy.url()).expect("validated manual proxy authority forms a URL")
}

#[cfg(test)]
pub(crate) mod loopback {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    /// Accept one connection within three seconds, answer with `response`
    /// and return the request line. `None` means nothing connected.
    pub(crate) fn serve_once(response: &'static str) -> (SocketAddr, JoinHandle<Option<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback fixture");
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let handle = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut input = [0u8; 2048];
                        let size = stream.read(&mut input).unwrap_or(0);
                        let _ = stream.write_all(response.as_bytes());
                        let request = String::from_utf8_lossy(&input[..size]).into_owned();
                        return request.lines().next().map(str::to_owned);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() > deadline {
                            return None;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return None,
                }
            }
        });
        (address, handle)
    }
}

#[cfg(test)]
mod tests {
    use super::loopback::serve_once;
    use super::*;
    use std::time::Duration;

    const NOT_FOUND: &str =
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const BAD_GATEWAY: &str =
        "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_proxy_state_is_captured_in_process() {
        let state = super::macos_proxy_state();
        assert!(!state.is_empty());
        assert_ne!(state, "unavailable");
    }

    #[test]
    fn manual_policy_sends_ordinary_requests_through_the_configured_proxy() {
        let (origin, origin_seen) = serve_once(NOT_FOUND);
        let (proxy, proxy_seen) = serve_once(BAD_GATEWAY);
        let policy =
            ProxyPolicy::Manual(ManualProxy::new(&proxy.ip().to_string(), proxy.port()).unwrap());
        let client = blocking_builder_with_proxy(
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(5))
                .tls_built_in_root_certs(false),
            policy,
        )
        .build()
        .unwrap();
        let response = client.get(format!("http://{origin}/probe")).send();
        let proxy_line = proxy_seen.join().unwrap();
        let _ = origin_seen.join();
        assert_eq!(
            proxy_line.as_deref(),
            Some(format!("GET http://{origin}/probe HTTP/1.1").as_str()),
            "request must reach the manual proxy"
        );
        assert_eq!(response.unwrap().status().as_u16(), 502);
    }

    #[test]
    fn orbit_resolver_built_from_a_manual_policy_resolves_through_the_proxy() {
        use crate::orbit_download::{OrbitHttpClient, OrbitResolverEndpoint};
        let (origin, origin_seen) = serve_once(NOT_FOUND);
        let (proxy, proxy_seen) = serve_once(BAD_GATEWAY);
        let endpoint =
            OrbitResolverEndpoint::loopback_for_tests(&format!("http://{origin}/scene/")).unwrap();
        let client = OrbitHttpClient::with_test_endpoint_and_network_policy(
            endpoint,
            insar_core::ProviderNetworkPolicy::manual(
                ManualProxy::new(&proxy.ip().to_string(), proxy.port()).unwrap(),
            ),
        )
        .unwrap();
        let scene = "S1A_IW_SLC__1SDV_20200101T000000_20200101T000025_030000_036000_ABCD";
        assert!(client.resolve(scene, None, &|| false).is_err());
        assert_eq!(
            proxy_seen.join().unwrap(),
            Some(format!("GET http://{origin}/scene/{scene} HTTP/1.1"))
        );
        let _ = origin_seen.join();
    }

    #[test]
    fn direct_policy_never_uses_a_proxy() {
        let (origin, origin_seen) = serve_once(NOT_FOUND);
        let client = blocking_builder_with_proxy(
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(5))
                .tls_built_in_root_certs(false),
            ProxyPolicy::Direct,
        )
        .build()
        .unwrap();
        let status = client
            .get(format!("http://{origin}/probe"))
            .send()
            .unwrap()
            .status();
        assert_eq!(status.as_u16(), 404);
        assert_eq!(
            origin_seen.join().unwrap().as_deref(),
            Some("GET /probe HTTP/1.1")
        );
    }
}
