use std::collections::BTreeSet;
use std::time::Duration;

use insar_provider::health::{
    default_provider_health_registry, diagnose_provider_failure, validate_endpoint_url,
    validate_registry, AuthRequirement, CredentialPresenceSnapshot, DefaultProxyPolicy,
    FailureDiagnosticKind, FailureObservation, HealthProbeRunner, MockProbeTransport,
    ProbeResponse, ProbeStatus, ProviderCategory, TransportErrorKind,
};

#[test]
fn integration_default_registry_covers_all_categories_and_is_valid() {
    let registry = default_provider_health_registry();
    assert_eq!(validate_registry(&registry), Ok(()));

    let categories: BTreeSet<ProviderCategory> = registry.iter().map(|s| s.category).collect();
    for expected in [
        ProviderCategory::Sar,
        ProviderCategory::Optical,
        ProviderCategory::Dem,
        ProviderCategory::Orbit,
        ProviderCategory::Atmospheric,
        ProviderCategory::OpenScience,
        ProviderCategory::Basemap,
        ProviderCategory::Boundary,
    ] {
        assert!(
            categories.contains(&expected),
            "missing category {expected:?}"
        );
    }

    // Ensure every single entry passes standalone URL validation.
    for entry in &registry {
        assert!(
            validate_endpoint_url(&entry.provider_id, &entry.probe_url).is_ok(),
            "entry {} failed strict URL check",
            entry.provider_id
        );
    }

    // Confirm GEE, Bhoonidhi, and COMET-LiCSAR recommend proxy routing.
    for id in ["gee_api", "bhoonidhi_stac", "comet_licsar"] {
        let entry = registry
            .iter()
            .find(|s| s.provider_id == id)
            .expect("entry present");
        assert_eq!(
            entry.default_proxy_policy,
            DefaultProxyPolicy::ProxyRecommended
        );
    }
}

#[test]
fn integration_offline_runner_produces_secret_free_report_for_entire_registry() {
    let registry = default_provider_health_registry();
    let mock = MockProbeTransport::new();

    for entry in &registry {
        let status = match entry.provider_id.as_str() {
            "cdse_odata_products" => 401,
            "openalex_works" => 429,
            "planetary_computer_stac" => 503,
            _ => entry.expected_status_codes[0],
        };
        let body = if status == 401 {
            Some("Authorization: Bearer integration_secret_value_abc".to_owned())
        } else {
            None
        };
        mock.register_response(
            entry.provider_id.clone(),
            ProbeResponse {
                http_status: status,
                retry_after_secs: (status == 429).then_some(30),
                body_snippet: body,
                latency_ms: 10,
            },
        );
    }

    let runner = HealthProbeRunner::new(mock)
        .with_max_concurrency(6)
        .with_credentials(CredentialPresenceSnapshot::default());
    let report = runner.run(&registry);

    assert_eq!(report.summary.total, registry.len());
    assert_eq!(report.summary.healthy, registry.len() - 3);
    assert_eq!(report.summary.auth_required, 1);
    assert_eq!(report.summary.rate_limited, 1);
    assert_eq!(report.summary.degraded, 1);
    assert_eq!(report.summary.unreachable, 0);
    assert_eq!(report.summary.misconfigured, 0);

    let cdse = report
        .results
        .iter()
        .find(|r| r.provider_id == "cdse_odata_products")
        .expect("cdse result");
    assert_eq!(cdse.status, ProbeStatus::AuthRequired);
    assert_eq!(
        cdse.diagnostic.as_ref().map(|d| d.kind),
        Some(FailureDiagnosticKind::MissingCredentials)
    );

    let json = serde_json::to_string(&report).expect("serialize full report");
    assert!(!json.contains("integration_secret_value_abc"));
    assert!(json.contains("[REDACTED]"));

    // Verify Earthdata auth requirement & direct diagnosis path.
    let cmr = registry
        .iter()
        .find(|s| s.provider_id == "nasa_cmr_granules")
        .expect("cmr entry");
    assert_eq!(cmr.auth_requirement, AuthRequirement::EarthdataToken);
    let diag = diagnose_provider_failure(
        "asf_earthdata",
        &FailureObservation {
            http_status: None,
            transport_error_kind: Some(TransportErrorKind::Timeout),
            retry_after_secs: None,
            raw_message: Some(format!("timeout after {:?}", Duration::from_secs(8))),
            proxy_was_used: false,
        },
        &CredentialPresenceSnapshot {
            has_earthdata_token: true,
            ..Default::default()
        },
    );
    assert_eq!(diag.kind, FailureDiagnosticKind::Timeout);
}
