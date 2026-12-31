use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use insar_core::ProxyPolicy;

use super::credential_diag::{
    diagnose_provider_failure, redact_upstream_snippet, CredentialPresenceSnapshot,
    FailureDiagnosticKind, FailureObservation, TransportErrorKind, MAX_DIAGNOSTIC_SNIPPET_CHARS,
};
use super::registry::{
    default_provider_health_registry, find_endpoint_spec, validate_endpoint_url,
    validate_endpoint_url_allow_loopback, validate_registry, AuthRequirement, DefaultProxyPolicy,
    EndpointCriticality, HealthRegistryError, ProbeMethod, ProviderCategory, ProviderEndpointSpec,
    MAX_PROBE_TIMEOUT_MS, MIN_PROBE_TIMEOUT_MS,
};
use super::runner::{
    HealthProbeRunner, MockProbeOutcome, MockProbeTransport, ProbeResponse, ProbeStatus,
    ProbeTransport, ProbeTransportError, ReqwestProbeTransport, DEFAULT_MAX_CONCURRENCY,
    MAX_PROBE_REDIRECT_HOPS,
};

fn sample_spec(id: &str, url: &str) -> ProviderEndpointSpec {
    ProviderEndpointSpec {
        provider_id: id.to_owned(),
        display_name: format!("Sample {id}"),
        category: ProviderCategory::Sar,
        probe_url: url.to_owned(),
        probe_method: ProbeMethod::Get,
        expected_status_codes: vec![200],
        default_proxy_policy: DefaultProxyPolicy::Direct,
        auth_requirement: AuthRequirement::None,
        timeout_ms: 5_000,
        criticality: EndpointCriticality::Optional,
    }
}

fn spawn_loopback_server(
    responses: Vec<String>,
) -> (SocketAddr, Arc<AtomicBool>, thread::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        let mut served = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while served < responses.len()
            && !stop_flag.load(Ordering::SeqCst)
            && std::time::Instant::now() < deadline
        {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(responses[served].as_bytes());
                    let _ = stream.flush();
                    served += 1;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        served
    });

    (addr, stop, handle)
}

#[test]
fn default_registry_passes_strict_offline_validation() {
    let registry = default_provider_health_registry();
    assert!(registry.len() >= 20, "expected full EOStage registry");
    assert_eq!(validate_registry(&registry), Ok(()));

    // Verify EOStage's real proxy policy: GEE, Bhoonidhi, and COMET-LiCSAR are ProxyRecommended.
    for proxy_id in ["gee_api", "bhoonidhi_stac", "comet_licsar"] {
        let entry = find_endpoint_spec(proxy_id).expect("proxy provider registered");
        assert_eq!(
            entry.default_proxy_policy,
            DefaultProxyPolicy::ProxyRecommended,
            "{proxy_id} must recommend proxy"
        );
    }

    // Core SAR/Optical providers default to Direct.
    for direct_id in [
        "asf_search_api",
        "nasa_cmr_granules",
        "cdse_odata_products",
        "usgs_m2m_stable",
        "planetary_computer_stac",
        "earth_search_stac",
    ] {
        let entry = find_endpoint_spec(direct_id).expect("core provider registered");
        assert_eq!(entry.default_proxy_policy, DefaultProxyPolicy::Direct);
        assert_eq!(entry.criticality, EndpointCriticality::Core);
        assert!(
            (5_000..=10_000).contains(&entry.timeout_ms),
            "timeout {} out of expected band for {direct_id}",
            entry.timeout_ms
        );
    }
}

#[test]
fn validate_registry_collects_all_invariant_violations() {
    let mut specs = vec![
        sample_spec("dup", "https://example.org/a"),
        sample_spec("dup", "http://example.org/b"),
        sample_spec("", "https://example.org/c"),
    ];
    specs[0].display_name = "   ".to_owned();
    specs[0].expected_status_codes.clear();
    specs[0].timeout_ms = MIN_PROBE_TIMEOUT_MS - 1;
    specs[1].expected_status_codes = vec![99, 600];
    specs[1].timeout_ms = MAX_PROBE_TIMEOUT_MS + 1;

    let errors = validate_registry(&specs).expect_err("invalid registry must fail");
    assert!(errors.contains(&HealthRegistryError::EmptyDisplayName {
        provider_id: "dup".to_owned()
    }));
    assert!(
        errors.contains(&HealthRegistryError::EmptyExpectedStatusCodes {
            provider_id: "dup".to_owned()
        })
    );
    assert!(errors.contains(&HealthRegistryError::DuplicateProviderId {
        provider_id: "dup".to_owned()
    }));
    assert!(errors.contains(&HealthRegistryError::EmptyProviderId));
    assert!(errors.iter().any(|e| matches!(
        e,
        HealthRegistryError::InsecureScheme { scheme, .. } if scheme == "http"
    )));
    assert!(errors
        .iter()
        .any(|e| matches!(e, HealthRegistryError::InvalidStatusCode { status: 99, .. })));
    assert!(errors.iter().any(|e| matches!(
        e,
        HealthRegistryError::InvalidStatusCode { status: 600, .. }
    )));
    assert!(errors.iter().any(|e| matches!(
        e,
        HealthRegistryError::TimeoutOutOfBounds { timeout_ms, .. } if *timeout_ms == MIN_PROBE_TIMEOUT_MS - 1
    )));
    assert!(errors.iter().any(|e| matches!(
        e,
        HealthRegistryError::TimeoutOutOfBounds { timeout_ms, .. } if *timeout_ms == MAX_PROBE_TIMEOUT_MS + 1
    )));
}

#[test]
fn validate_endpoint_url_enforces_https_and_blocks_ssrf_targets() {
    assert!(validate_endpoint_url("ok", "https://api.example.org/v1/status").is_ok());

    let insecure_cases = [
        "http://api.example.org/v1/status",
        "ftp://api.example.org/file",
        "file:///etc/passwd",
    ];
    for url in insecure_cases {
        let err = validate_endpoint_url("p", url).expect_err(url);
        assert!(
            matches!(err, HealthRegistryError::InsecureScheme { .. }),
            "expected InsecureScheme for {url}, got {err:?}"
        );
    }

    let credential_cases = [
        "https://user:pass@api.example.org/",
        "https://token@api.example.org/",
        "https://@api.example.org/",
    ];
    for url in credential_cases {
        let err = validate_endpoint_url("p", url).expect_err(url);
        assert_eq!(
            err,
            HealthRegistryError::EmbeddedCredentials {
                provider_id: "p".to_owned()
            },
            "expected EmbeddedCredentials for {url}"
        );
    }

    let blocked_hosts = [
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://[::ffff:127.0.0.1]/",
        "https://10.0.0.5/",
        "https://172.16.0.1/",
        "https://192.168.1.10/",
        "https://169.254.169.254/latest/meta-data/",
        "https://100.64.0.1/",
        "https://198.18.0.1/",
        "https://[fe80::1]/",
        "https://[fc00::1]/",
        "https://localhost/",
        "https://sub.localhost/",
        "https://service.local/",
        "https://metadata.internal/",
    ];
    for url in blocked_hosts {
        let err = validate_endpoint_url("p", url).expect_err(url);
        assert!(
            matches!(err, HealthRegistryError::BlockedHost { .. }),
            "expected BlockedHost for {url}, got {err:?}"
        );
    }

    assert!(matches!(
        validate_endpoint_url("p", "https://api.example.org/#fragment"),
        Err(HealthRegistryError::InvalidUrl { .. })
    ));

    // Explicit test-only loopback override still rejects private/link-local IPs and userinfo.
    assert!(validate_endpoint_url_allow_loopback("t", "http://127.0.0.1:8080/health").is_ok());
    assert!(validate_endpoint_url_allow_loopback("t", "http://169.254.169.254/").is_err());
    assert!(validate_endpoint_url_allow_loopback("t", "http://user:pw@127.0.0.1:8080/").is_err());
}

#[test]
fn mock_runner_classifies_statuses_and_respects_concurrency_cap() {
    let specs = vec![
        sample_spec("ok_ep", "https://ok.example.org/"),
        sample_spec("auth_ep", "https://auth.example.org/"),
        sample_spec("rate_ep", "https://rate.example.org/"),
        sample_spec("down_ep", "https://down.example.org/"),
        sample_spec("timeout_ep", "https://timeout.example.org/"),
        sample_spec("tls_ep", "https://tls.example.org/"),
        sample_spec("dns_ep", "https://dns.example.org/"),
        sample_spec("bad_cfg_ep", "http://insecure.example.org/"),
    ];

    let transport = MockProbeTransport::new().with_simulated_delay(Duration::from_millis(15));
    transport.register_response(
        "ok_ep",
        ProbeResponse {
            http_status: 200,
            retry_after_secs: None,
            body_snippet: None,
            latency_ms: 12,
        },
    );
    transport.register_response(
        "auth_ep",
        ProbeResponse {
            http_status: 401,
            retry_after_secs: None,
            body_snippet: Some("Authorization: Bearer super_secret_jwt_12345".to_owned()),
            latency_ms: 25,
        },
    );
    transport.register_response(
        "rate_ep",
        ProbeResponse {
            http_status: 429,
            retry_after_secs: Some(60),
            body_snippet: Some("quota exceeded".to_owned()),
            latency_ms: 30,
        },
    );
    transport.register_response(
        "down_ep",
        ProbeResponse {
            http_status: 503,
            retry_after_secs: None,
            body_snippet: Some("maintenance window".to_owned()),
            latency_ms: 40,
        },
    );
    transport.register_error(
        "timeout_ep",
        ProbeTransportError {
            kind: TransportErrorKind::Timeout,
            message: "timed out after 5000ms".to_owned(),
            latency_ms: 5_000,
        },
    );
    transport.register_error(
        "tls_ep",
        ProbeTransportError {
            kind: TransportErrorKind::TlsHandshake,
            message: "tls handshake failed".to_owned(),
            latency_ms: 88,
        },
    );
    transport.register_error(
        "dns_ep",
        ProbeTransportError {
            kind: TransportErrorKind::DnsFailure,
            message: "no such host".to_owned(),
            latency_ms: 15,
        },
    );

    let max_conc = 2;
    let runner = HealthProbeRunner::new(transport).with_max_concurrency(max_conc);
    let report = runner.run(&specs);

    assert_eq!(report.max_concurrency, max_conc);
    assert_eq!(report.summary.total, specs.len());
    assert_eq!(report.summary.healthy, 1);
    assert_eq!(report.summary.auth_required, 1);
    assert_eq!(report.summary.rate_limited, 1);
    assert_eq!(report.summary.degraded, 1);
    assert_eq!(report.summary.unreachable, 3);
    assert_eq!(report.summary.misconfigured, 1);

    // Deterministic order matches input specs.
    let ids: Vec<&str> = report
        .results
        .iter()
        .map(|r| r.provider_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "ok_ep",
            "auth_ep",
            "rate_ep",
            "down_ep",
            "timeout_ep",
            "tls_ep",
            "dns_ep",
            "bad_cfg_ep"
        ]
    );

    // Secret in auth error snippet MUST be redacted.
    let auth_json = serde_json::to_string(&report.results[1]).expect("serialize auth result");
    assert!(!auth_json.contains("super_secret_jwt_12345"));
    assert!(auth_json.contains("[REDACTED]"));

    // Rate limit preserves Retry-After seconds.
    assert_eq!(report.results[2].retry_after_secs, Some(60));
    assert_eq!(
        report.results[2].diagnostic.as_ref().map(|d| d.kind),
        Some(FailureDiagnosticKind::UpstreamRateLimited)
    );

    // 503 maps to UpstreamServiceOutage.
    assert_eq!(
        report.results[3].diagnostic.as_ref().map(|d| d.kind),
        Some(FailureDiagnosticKind::UpstreamServiceOutage)
    );

    // Timeout / TLS / DNS map accurately.
    assert_eq!(
        report.results[4].diagnostic.as_ref().map(|d| d.kind),
        Some(FailureDiagnosticKind::Timeout)
    );
    assert_eq!(
        report.results[5].diagnostic.as_ref().map(|d| d.kind),
        Some(FailureDiagnosticKind::TlsHandshakeFailure)
    );
    assert_eq!(
        report.results[6].diagnostic.as_ref().map(|d| d.kind),
        Some(FailureDiagnosticKind::DnsOrNetworkUnreachable)
    );

    // Invalid spec must NOT have called the transport.
    assert_eq!(report.results[7].status, ProbeStatus::Misconfigured);
}

#[test]
fn mock_transport_concurrency_never_exceeds_configured_bound() {
    let transport =
        Arc::new(MockProbeTransport::new().with_simulated_delay(Duration::from_millis(20)));
    transport.set_default_outcome(MockProbeOutcome::Response(ProbeResponse {
        http_status: 200,
        retry_after_secs: None,
        body_snippet: None,
        latency_ms: 5,
    }));

    let specs: Vec<ProviderEndpointSpec> = (0..12)
        .map(|i| sample_spec(&format!("ep_{i}"), &format!("https://ep{i}.example.org/")))
        .collect();

    struct SharedMock(Arc<MockProbeTransport>);
    impl ProbeTransport for SharedMock {
        fn execute(
            &self,
            spec: &ProviderEndpointSpec,
            timeout: Duration,
            proxy_policy: ProxyPolicy,
        ) -> Result<ProbeResponse, ProbeTransportError> {
            self.0.execute(spec, timeout, proxy_policy)
        }
    }

    let runner = HealthProbeRunner::new(SharedMock(Arc::clone(&transport))).with_max_concurrency(3);
    let report = runner.run(&specs);
    assert_eq!(report.summary.healthy, 12);
    assert_eq!(transport.call_count(), 12);
    assert!(
        transport.max_observed_concurrency() <= 3,
        "observed concurrency {} exceeded cap 3",
        transport.max_observed_concurrency()
    );
    assert_eq!(DEFAULT_MAX_CONCURRENCY, 6);
}

#[test]
fn credential_diagnostics_distinguish_missing_expired_proxy_and_never_leak_secrets() {
    let empty_creds = CredentialPresenceSnapshot::default();
    let expired_creds = CredentialPresenceSnapshot {
        has_earthdata_token: true,
        token_expired: Some(true),
        ..Default::default()
    };

    // Presence-only snapshot Debug/Display/JSON contain zero secret strings.
    let debug_str = format!("{expired_creds:?}");
    let display_str = format!("{expired_creds}");
    let json_str = serde_json::to_string(&expired_creds).expect("serialize snapshot");
    assert!(debug_str.contains("has_earthdata_token: true"));
    assert!(display_str.contains("1/7 credentials present (token expired)"));
    assert!(json_str.contains("\"token_expired\":true"));

    // Deny unknown fields prevents callers from smuggling secret fields via JSON.
    let smuggled = r#"{"has_earthdata_token":true,"raw_token":"secret"}"#;
    assert!(serde_json::from_str::<CredentialPresenceSnapshot>(smuggled).is_err());

    // Missing Earthdata credentials on HTTP 401.
    let obs_401 = FailureObservation {
        http_status: Some(401),
        raw_message: Some("rejected Bearer eyJ.fake.token for alice@example.com".to_owned()),
        ..Default::default()
    };
    let obs_debug = format!("{obs_401:?}");
    assert!(!obs_debug.contains("eyJ.fake.token"));
    assert!(!obs_debug.contains("alice@example.com"));

    let missing_diag = diagnose_provider_failure("asf_earthdata", &obs_401, &empty_creds);
    assert_eq!(missing_diag.kind, FailureDiagnosticKind::MissingCredentials);
    assert_eq!(missing_diag.remediation_code, "CREDENTIALS_MISSING");
    assert_eq!(missing_diag.credentials_configured, Some(false));
    let snippet = missing_diag
        .redacted_upstream_snippet
        .expect("redacted snippet present");
    assert!(!snippet.contains("eyJ.fake.token"));
    assert!(!snippet.contains("alice@example.com"));
    assert!(snippet.contains("[REDACTED]"));
    assert!(snippet.contains("[REDACTED_EMAIL]"));

    // Expired Earthdata credentials on HTTP 401.
    let expired_diag = diagnose_provider_failure("nasa_cmr", &obs_401, &expired_creds);
    assert_eq!(
        expired_diag.kind,
        FailureDiagnosticKind::ExpiredOrRejectedCredentials
    );
    assert!(expired_diag.summary.contains("expired"));

    // ProxyRecommended provider failing direct DNS -> ProxyRequiredOrBlocked.
    let obs_dns = FailureObservation {
        transport_error_kind: Some(TransportErrorKind::DnsFailure),
        proxy_was_used: false,
        ..Default::default()
    };
    let proxy_diag = diagnose_provider_failure("comet_licsar", &obs_dns, &empty_creds);
    assert_eq!(
        proxy_diag.kind,
        FailureDiagnosticKind::ProxyRequiredOrBlocked
    );

    // Same provider WITH proxy used -> DnsOrNetworkUnreachable.
    let obs_dns_with_proxy = FailureObservation {
        transport_error_kind: Some(TransportErrorKind::DnsFailure),
        proxy_was_used: true,
        ..Default::default()
    };
    let net_diag = diagnose_provider_failure("comet_licsar", &obs_dns_with_proxy, &empty_creds);
    assert_eq!(
        net_diag.kind,
        FailureDiagnosticKind::DnsOrNetworkUnreachable
    );

    // HTTP 404 -> InvalidEndpointRequest.
    let obs_404 = FailureObservation {
        http_status: Some(404),
        ..Default::default()
    };
    let not_found_diag = diagnose_provider_failure("asf_search_api", &obs_404, &empty_creds);
    assert_eq!(
        not_found_diag.kind,
        FailureDiagnosticKind::InvalidEndpointRequest
    );
}

#[test]
fn redact_upstream_snippet_scrubs_all_secret_shapes_and_caps_length() {
    let raw = "ERR Authorization: Bearer tok_alpha\n\
               Basic dXNlcjpwYXNz\n\
               url=https://alice:hunter2@host.example/api?token=t1&api_key=k2&key=k3&password=p4\n\
               mail=bob.jones@agency.gov\n\
               cookie: sid=xyz123";
    let cleaned = redact_upstream_snippet(raw);
    for forbidden in [
        "tok_alpha",
        "dXNlcjpwYXNz",
        "alice:hunter2",
        "t1",
        "k2",
        "k3",
        "p4",
        "sid=xyz123",
        "bob.jones@agency.gov",
    ] {
        assert!(
            !cleaned.contains(forbidden),
            "secret fragment '{forbidden}' leaked in: {cleaned}"
        );
    }
    assert!(
        cleaned.contains("[REDACTED]"),
        "missing [REDACTED] in: {cleaned}"
    );
    assert!(
        cleaned.contains("[REDACTED_EMAIL]"),
        "missing [REDACTED_EMAIL] in: {cleaned}"
    );

    // Standalone Bearer/Basic without header name.
    let standalone =
        redact_upstream_snippet("upstream rejected bearer secretXYZ and basic YWJjOjEyMw==");
    assert!(!standalone.contains("secretXYZ"));
    assert!(!standalone.contains("YWJjOjEyMw=="));

    // Length cap holds even for huge inputs with multi-byte UTF-8 characters.
    let long_input = "故障".repeat(500);
    let capped = redact_upstream_snippet(&long_input);
    assert!(capped.chars().count() <= MAX_DIAGNOSTIC_SNIPPET_CHARS);
    assert!(capped.ends_with("..."));
}

#[test]
fn reqwest_transport_blocks_production_loopback_and_enforces_redirect_and_body_guards() {
    let (addr, stop, handle) = spawn_loopback_server(vec![format!(
        "HTTP/1.1 200 OK\r\nContent-Length: 8192\r\nConnection: close\r\n\r\n{}",
        "A".repeat(8192)
    )]);
    let spec = sample_spec("loop_ok", &format!("http://{addr}/health"));

    // Production transport strictly refuses plaintext loopback.
    let prod = ReqwestProbeTransport::new();
    let prod_err = prod
        .execute(&spec, Duration::from_secs(3), ProxyPolicy::Direct)
        .expect_err("production transport must reject loopback");
    assert_eq!(prod_err.kind, TransportErrorKind::RedirectBlocked);

    // Test-only loopback transport skips reading the body on expected 200 OK (P2-2).
    let test_transport = ReqwestProbeTransport::with_loopback_for_tests();
    let ok = test_transport
        .execute(&spec, Duration::from_secs(3), ProxyPolicy::Direct)
        .expect("loopback probe should succeed");
    assert_eq!(ok.http_status, 200);
    assert!(
        ok.body_snippet.is_none(),
        "expected healthy 200 response to skip body read"
    );
    stop.store(true, Ordering::SeqCst);
    let _ = handle.join();

    // Unexpected 503 with large body IS read and capped safely.
    let (large_err_addr, _stop_large, large_err_handle) = spawn_loopback_server(vec![format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 8192\r\nConnection: close\r\n\r\n{}",
        "A".repeat(8192)
    )]);
    let large_err_spec = sample_spec("loop_503", &format!("http://{large_err_addr}/err"));
    let large_err_resp = test_transport
        .execute(&large_err_spec, Duration::from_secs(3), ProxyPolicy::Direct)
        .expect("503 response should return ProbeResponse");
    assert_eq!(large_err_resp.http_status, 503);
    let snippet = large_err_resp
        .body_snippet
        .expect("snippet expected on 503");
    assert!(snippet.chars().count() <= MAX_DIAGNOSTIC_SNIPPET_CHARS);
    let _ = large_err_handle.join();

    // Mid-body read timeout on an error status propagates TransportErrorKind::Timeout (P2-2).
    let stall_listener = TcpListener::bind("127.0.0.1:0").expect("bind stall listener");
    let stall_addr = stall_listener.local_addr().expect("stall addr");
    let stall_handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = stall_listener.accept() {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 100\r\nConnection: close\r\n\r\npart",
            );
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(600));
        }
    });
    let stall_spec = sample_spec("loop_stall", &format!("http://{stall_addr}/stall"));
    let stall_err = test_transport
        .execute(&stall_spec, Duration::from_millis(250), ProxyPolicy::Direct)
        .expect_err("mid-body timeout must not be swallowed");
    assert_eq!(stall_err.kind, TransportErrorKind::Timeout);
    let _ = stall_handle.join();

    // Redirect to link-local metadata IP MUST be blocked.
    let (redir_addr, _stop2, redir_handle) = spawn_loopback_server(vec![
        "HTTP/1.1 302 Found\r\nLocation: https://169.254.169.254/latest/meta-data/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
    ]);
    let redir_spec = sample_spec("redir_ssrf", &format!("http://{redir_addr}/start"));
    let redir_err = test_transport
        .execute(&redir_spec, Duration::from_secs(3), ProxyPolicy::Direct)
        .expect_err("redirect to metadata IP must fail");
    assert_eq!(redir_err.kind, TransportErrorKind::RedirectBlocked);
    let _ = redir_handle.join();

    // Exceeding MAX_PROBE_REDIRECT_HOPS (3) MUST be blocked.
    let hop_count = MAX_PROBE_REDIRECT_HOPS + 1;
    let chain = (0..hop_count)
        .map(|i| {
            format!(
                "HTTP/1.1 302 Found\r\nLocation: /hop{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                i + 1
            )
        })
        .collect();
    let (loop_addr, _stop3, loop_handle) = spawn_loopback_server(chain);
    let loop_spec = sample_spec("redir_loop", &format!("http://{loop_addr}/hop0"));
    let loop_err = test_transport
        .execute(&loop_spec, Duration::from_secs(3), ProxyPolicy::Direct)
        .expect_err("excessive redirect hops must fail");
    assert_eq!(loop_err.kind, TransportErrorKind::RedirectBlocked);
    let _ = loop_handle.join();

    // 429 Retry-After header parsing + 503 redaction end-to-end via runner.
    let status_listener = TcpListener::bind("127.0.0.1:0").expect("bind status listener");
    let status_addr = status_listener.local_addr().expect("status listener addr");
    status_listener.set_nonblocking(true).expect("nonblocking");
    let status_handle = thread::spawn(move || {
        let mut served = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while served < 2 && std::time::Instant::now() < deadline {
            match status_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let resp = if req.starts_with("GET /rl ") {
                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 45\r\nContent-Length: 14\r\nConnection: close\r\n\r\nrate limited!!"
                    } else {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 39\r\nConnection: close\r\n\r\nerror token=raw_upstream_secret_value!!"
                    };
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                    served += 1;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        served
    });
    let runner_specs = vec![
        sample_spec("rl_live", &format!("http://{status_addr}/rl")),
        sample_spec("err_live", &format!("http://{status_addr}/err")),
    ];
    let runner = HealthProbeRunner::new(ReqwestProbeTransport::with_loopback_for_tests())
        .with_max_concurrency(1)
        .with_loopback_validation_for_tests();
    let report = runner.run(&runner_specs);
    assert_eq!(report.summary.rate_limited, 1);
    assert_eq!(report.summary.degraded, 1);
    assert_eq!(report.results[0].retry_after_secs, Some(45));
    let serialized = serde_json::to_string(&report.results[1]).expect("serialize");
    assert!(!serialized.contains("raw_upstream_secret_value"));
    assert!(serialized.contains("[REDACTED]"));
    let _ = status_handle.join();
}

#[test]
fn p1_1_redact_upstream_snippet_handles_quotes_json_suffixed_keys_jwts_and_debug_impls() {
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyXzEyMzQ1In0.signaturePayload99";
    let raw = format!(
        "api_key=\"synth_api_key_val\" key='synth_key_val' password=\"synth_pw_val\"\n\
         {{\"access_token\":\"synth_acc_tok\",\"refresh_token\":\"synth_ref_tok\",\"api_key\":\"synth_json_key\",\"client_secret\":\"synth_cli_sec\",\"password\":\"synth_json_pw\"}}\n\
         {{\\\"token\\\":\\\"synth_esc_tok\\\"}}\n\
         Bearer \"synth_bearer_quoted\" Basic 'synth_basic_quoted' Token \"synth_tok_quoted\" Token opaque_tok_123456\n\
         ?access_key=synth_ak&session_id=synth_sid&jsessionid=synth_jsid&phpsessid=synth_psid&awsaccesskeyid=synth_aws\n\
         access_key%3Dsynth_pct_ak&session_id%3Dsynth_pct_sid\n\
         leaked {jwt}"
    );
    let cleaned = redact_upstream_snippet(&raw);
    for forbidden in [
        "synth_api_key_val",
        "synth_key_val",
        "synth_pw_val",
        "synth_acc_tok",
        "synth_ref_tok",
        "synth_json_key",
        "synth_cli_sec",
        "synth_json_pw",
        "synth_esc_tok",
        "synth_bearer_quoted",
        "synth_basic_quoted",
        "synth_tok_quoted",
        "opaque_tok_123456",
        "synth_ak",
        "synth_sid",
        "synth_jsid",
        "synth_psid",
        "synth_aws",
        "synth_pct_ak",
        "synth_pct_sid",
        jwt,
    ] {
        assert!(
            !cleaned.contains(forbidden),
            "secret fragment '{forbidden}' leaked in: {cleaned}"
        );
    }

    // Verify no malformed `=[REDACTED]"[REDACTED]"` double-marker artifacts.
    assert!(
        !cleaned.contains("[REDACTED]\"[REDACTED]\""),
        "unexpected double-marker artifact in: {cleaned}"
    );

    // Custom Debug impls on ProbeResponse and ProbeTransportError MUST scrub secrets.
    let resp = ProbeResponse {
        http_status: 401,
        retry_after_secs: None,
        body_snippet: Some(format!("{{\"access_token\":\"synth_resp_tok\"}} {jwt}")),
        latency_ms: 10,
    };
    let resp_dbg = format!("{resp:?}");
    assert!(!resp_dbg.contains("synth_resp_tok"));
    assert!(!resp_dbg.contains(jwt));
    assert!(resp_dbg.contains("[REDACTED]"));

    let err = ProbeTransportError {
        kind: TransportErrorKind::Other,
        message: "api_key=\"synth_err_key\" Bearer \"synth_err_bearer\"".to_owned(),
        latency_ms: 15,
    };
    let err_dbg = format!("{err:?}");
    assert!(!err_dbg.contains("synth_err_key"));
    assert!(!err_dbg.contains("synth_err_bearer"));
    assert!(err_dbg.contains("[REDACTED]"));
}

#[test]
fn p1_2_tokio_current_thread_execute_and_run_async_never_panic_or_deadlock() {
    let (addr, stop, handle) = spawn_loopback_server(vec![
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
    ]);
    let spec_direct = sample_spec("tokio_direct", &format!("http://{addr}/direct"));
    let spec_async = sample_spec("tokio_async", &format!("http://{addr}/async"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build current_thread runtime");

    rt.block_on(async {
        let transport = ReqwestProbeTransport::with_loopback_for_tests();
        // Direct execute inside active Tokio runtime must NOT panic.
        let direct_resp = transport
            .execute(&spec_direct, Duration::from_secs(3), ProxyPolicy::Direct)
            .expect("direct execute inside tokio runtime should succeed");
        assert_eq!(direct_resp.http_status, 200);

        // Concurrent task alongside run_async proves zero deadlock/starvation.
        let ticker = tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            42usize
        });

        let runner = HealthProbeRunner::new(ReqwestProbeTransport::with_loopback_for_tests())
            .with_max_concurrency(2)
            .with_loopback_validation_for_tests();
        let report = runner.run_async(vec![spec_async]).await;
        assert_eq!(report.summary.healthy, 1);
        assert_eq!(ticker.await.expect("ticker task completed"), 42);
    });

    // Empty specs slice returns cleanly without spawning threads.
    let empty_runner = HealthProbeRunner::new(MockProbeTransport::new());
    let empty_report = empty_runner.run(&[]);
    assert_eq!(empty_report.summary.total, 0);
    assert!(empty_report.results.is_empty());

    stop.store(true, Ordering::SeqCst);
    let _ = handle.join();
}

#[test]
fn p1_3_ssrf_blocks_single_label_home_arpa_non_public_dns_and_cross_host_manual_proxy() {
    for blocked in [
        "https://intranet-host/",
        "https://service/",
        "https://./",
        "https://router.home.arpa/",
        "https://home.arpa/",
    ] {
        let err = validate_endpoint_url("p", blocked).expect_err(blocked);
        assert!(
            matches!(err, HealthRegistryError::BlockedHost { .. }),
            "expected BlockedHost for {blocked}, got {err:?}"
        );
    }

    let prod = ReqwestProbeTransport::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let manual_proxy = ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 8080).expect("valid manual proxy"),
    );

    // Non-public DNS resolution maps to RedirectBlocked (NOT DnsFailure).
    let (kind, msg) = prod
        .validate_and_resolve_with_lookup(
            "p",
            "https://rebind.example.org/",
            ProxyPolicy::Direct,
            None,
            false,
            deadline,
            |_host, _port| Ok(vec!["169.254.169.254:443".parse().expect("ip")]),
        )
        .expect_err("metadata IP resolution must fail");
    assert_eq!(kind, TransportErrorKind::RedirectBlocked);
    assert!(msg.contains("non-public IP"));

    // Actual DNS lookup error maps to DnsFailure with accurate message.
    let (kind_dns, msg_dns) = prod
        .validate_and_resolve_with_lookup(
            "p",
            "https://nxdomain.example.org/",
            ProxyPolicy::Direct,
            None,
            false,
            deadline,
            |_host, _port| Err("no such host".to_owned()),
        )
        .expect_err("lookup failure must fail");
    assert_eq!(kind_dns, TransportErrorKind::DnsFailure);
    assert!(msg_dns.contains("DNS resolution failed"));

    // Cross-host redirect under Manual proxy disables allow_unresolved_for_proxy.
    let (kind_cross, _) = prod
        .validate_and_resolve_with_lookup(
            "p",
            "https://internal-redirect.example.org/",
            manual_proxy,
            Some(false),
            true,
            deadline,
            |_host, _port| Err("unresolved".to_owned()),
        )
        .expect_err("cross-host unresolved redirect must fail under manual proxy");
    assert_eq!(kind_cross, TransportErrorKind::DnsFailure);

    // Initial hop under Manual proxy still permits proxy delegation on unresolved DNS.
    let (_, addrs) = prod
        .validate_and_resolve_with_lookup(
            "p",
            "https://public.example.org/",
            manual_proxy,
            None,
            false,
            deadline,
            |_host, _port| Err("no local dns".to_owned()),
        )
        .expect("hop 0 manual proxy may delegate unresolved DNS");
    assert!(addrs.is_empty());

    // Test-mode localhost resolving to a non-loopback IP is blocked.
    let test_transport = ReqwestProbeTransport::with_loopback_for_tests();
    let (kind_local, _) = test_transport
        .validate_and_resolve_with_lookup(
            "t",
            "http://localhost:8080/health",
            ProxyPolicy::Direct,
            None,
            false,
            deadline,
            |_host, _port| Ok(vec!["10.0.0.5:8080".parse().expect("ip")]),
        )
        .expect_err("localhost resolving to RFC1918 must fail");
    assert_eq!(kind_local, TransportErrorKind::RedirectBlocked);
}

#[test]
fn p2_utf8_multibyte_before_at_sign_never_panics_during_redaction() {
    let sample = "éaaaaaaaab@example.com";
    let redacted = redact_upstream_snippet(sample);
    assert!(
        !redacted.contains("example.com"),
        "email leaked: {redacted}"
    );
    assert!(
        redacted.contains("[REDACTED_EMAIL]"),
        "expected email redaction marker: {redacted}"
    );

    let resp = ProbeResponse {
        http_status: 403,
        retry_after_secs: None,
        body_snippet: Some(sample.to_owned()),
        latency_ms: 5,
    };
    let resp_dbg = format!("{resp:?}");
    assert!(!resp_dbg.contains("example.com"));
    assert!(resp_dbg.contains("[REDACTED_EMAIL]"));

    let err = ProbeTransportError {
        kind: TransportErrorKind::Other,
        message: sample.to_owned(),
        latency_ms: 5,
    };
    let err_dbg = format!("{err:?}");
    assert!(!err_dbg.contains("example.com"));
    assert!(err_dbg.contains("[REDACTED_EMAIL]"));
}

#[test]
fn p2_dns_resolution_honors_remaining_probe_deadline() {
    let prod = ReqwestProbeTransport::new();
    let manual_proxy = ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 8080).expect("valid manual proxy"),
    );

    let started = std::time::Instant::now();
    let deadline = started + Duration::from_millis(120);
    let (kind, msg) = prod
        .validate_and_resolve_with_lookup(
            "slow_dns",
            "https://stalled.example.org/",
            ProxyPolicy::Direct,
            None,
            false,
            deadline,
            |_host, _port| {
                thread::sleep(Duration::from_millis(1_500));
                Ok(vec!["93.184.216.34:443".parse().expect("ip")])
            },
        )
        .expect_err("stalled DNS must time out");
    let elapsed = started.elapsed();
    assert_eq!(kind, TransportErrorKind::Timeout);
    assert!(msg.contains("timed out"));
    assert!(
        elapsed < Duration::from_millis(900),
        "DNS timeout waited too long: {elapsed:?}"
    );

    // Timed-out DNS under Manual proxy MUST still fail with Timeout (never delegate).
    let manual_deadline = std::time::Instant::now() + Duration::from_millis(80);
    let (manual_kind, _) = prod
        .validate_and_resolve_with_lookup(
            "slow_dns_manual",
            "https://stalled.example.org/",
            manual_proxy,
            None,
            false,
            manual_deadline,
            |_host, _port| {
                thread::sleep(Duration::from_millis(1_500));
                Err("should not wait".to_owned())
            },
        )
        .expect_err("stalled DNS under manual proxy must time out");
    assert_eq!(manual_kind, TransportErrorKind::Timeout);
}

#[test]
fn p2_1_proxy_override_optional_api_key_and_missing_aliases() {
    use super::registry::canonical_health_provider_id;
    use super::runner::macos_proxy_debug_indicates_enabled;

    // Five missing aliases from contracts/v3/provider-endpoints.v1.json and core.
    assert_eq!(
        canonical_health_provider_id("isro_bhoonidhi_stac"),
        "bhoonidhi_stac"
    );
    assert_eq!(
        canonical_health_provider_id("gdacs_geojson_api"),
        "gdacs_events"
    );
    assert_eq!(
        canonical_health_provider_id("microsoft.planetary-computer"),
        "planetary_computer_stac"
    );
    assert_eq!(
        canonical_health_provider_id("element84.earth-search"),
        "earth_search_stac"
    );
    assert_eq!(
        canonical_health_provider_id("copernicus.dataspace.odata"),
        "cdse_odata_products"
    );

    // OptionalApiKey provider (opentopography_dem) reports MissingCredentials on 401/403 when unset.
    let diag = diagnose_provider_failure(
        "opentopography_dem",
        &FailureObservation {
            http_status: Some(401),
            ..Default::default()
        },
        &CredentialPresenceSnapshot::default(),
    );
    assert_eq!(diag.kind, FailureDiagnosticKind::MissingCredentials);
    assert!(diag
        .next_steps
        .iter()
        .any(|s| s.contains("OPENTOPOGRAPHY_API_KEY")));

    // Proxy override accurately updates EndpointHealthResult.proxy_policy_used.
    let bhoonidhi = find_endpoint_spec("bhoonidhi_stac").expect("bhoonidhi spec");
    let direct_ep = sample_spec("direct_ep", "https://direct.example.org/");
    let mock = MockProbeTransport::new();
    mock.register_error(
        "bhoonidhi_stac",
        ProbeTransportError {
            kind: TransportErrorKind::DnsFailure,
            message: "unreachable".to_owned(),
            latency_ms: 5,
        },
    );
    mock.register_response(
        "direct_ep",
        ProbeResponse {
            http_status: 200,
            retry_after_secs: None,
            body_snippet: None,
            latency_ms: 5,
        },
    );
    let manual = ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 8080).expect("valid manual proxy"),
    );
    let runner = HealthProbeRunner::new(mock)
        .with_proxy_override("bhoonidhi_stac", ProxyPolicy::Direct)
        .with_proxy_override("direct_ep", manual);
    let report = runner.run(&[bhoonidhi, direct_ep]);
    assert_eq!(
        report.results[0].proxy_policy_used,
        DefaultProxyPolicy::Direct
    );
    assert_eq!(
        report.results[0].diagnostic.as_ref().map(|d| d.kind),
        Some(FailureDiagnosticKind::ProxyRequiredOrBlocked)
    );
    assert_eq!(
        report.results[1].proxy_policy_used,
        DefaultProxyPolicy::ProxyRecommended
    );

    // Ambient macOS proxy parser checks enabled vs disabled flags.
    assert!(macos_proxy_debug_indicates_enabled(
        "{ HTTPEnable : 1, HTTPSEnable : 0 }"
    ));
    assert!(macos_proxy_debug_indicates_enabled(
        "{ ProxyAutoConfigEnable = 1 }"
    ));
    assert!(!macos_proxy_debug_indicates_enabled(
        "{ HTTPEnable : 0, HTTPSEnable : 0 }"
    ));
}
