//! Deterministic loopback E2E and 7-case negative security matrix for the
//! EOStage signed remote control-plane overlay (`control-plane-overlay.v1.json`).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
use eostage_desktop::control_plane::{
    load_cached_overlay_on_startup_with_keys, refresh_with_config, reset_runtime_for_tests,
    ControlPlaneEndpointConfig, CONTROL_PLANE_OVERLAY_PATH, CONTROL_PLANE_SIG_PATH,
    OVERLAY_CACHE_FILENAME, OVERLAY_META_CACHE_FILENAME, OVERLAY_SIG_CACHE_FILENAME,
};
use insar_core::control_plane_overlay::CONTROL_PLANE_ARTIFACT_TYPE;
use insar_core::ed25519_trust::{
    TrustedEd25519Key, KEY_ID_PRIMARY, KEY_ID_STANDBY, MAX_SIGNED_JSON_BYTES,
};
use insar_core::{
    provider_product_key, stable_asset_key, AssetAccessDescriptor, AssetAccessScheme,
    AssetExecutionAuthority, AssetExecutionPolicy, AssetResolverParameters, AssetRole,
    CatalogSearchQuery, FrozenAssetAccess, ResourceRegistry, SnapshotItem, StableAssetReference,
};
use insar_download::{
    evaluate_nisar_overlay_remote_subset_eligibility, evaluate_resolver_cutover_eligibility,
    AsfCollectionProfileRegistry, AssetExecutionPolicyRegistry, ResolverCutoverEligibility,
    NISAR_SUBSET_V2_DELIVERY_KIND,
};
use insar_provider::asf::nisar::{
    build_nisar_rslc_query_for_active, map_nisar_rslc_umm_granule_for_active,
};
use insar_provider::asf::nisar_catalog::{
    build_cmr_umm_search_url, clear_test_baseline_override, filter_nisar_items_by_release_tier,
    install_test_baseline_provisional_only, lookup_nisar_l_band_entries,
    nisar_product_catalog_active, parse_nisar_l_band_umm_items, resolve_active_nisar_rslc_route,
    resolve_nisar_l_band_cmr_short_names_for_tiers, NisarProductType,
};
use insar_provider::asf::CmrGranuleEnvelope;
use insar_provider::catalog::{
    DatasetRoutePolicyRegistry, NISAR_PROVIDER_ID, NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID,
    NISAR_VALIDATED_COLLECTION_SHORT_NAME, NISAR_VALIDATED_LOGICAL_DATASET,
    NISAR_VALIDATED_NATIVE_COLLECTION_ID, NISAR_VALIDATED_PROFILE_ID,
    NISAR_VALIDATED_QUALITY_STATUS,
};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

static GLOBAL_REGISTRY_TEST_LOCK: Mutex<()> = Mutex::new(());

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let unique = format!(
            "eostage-cp-e2e-{}-{}-{}",
            label,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).expect("create temp app data dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct MockRoutePayload {
    status: u16,
    json_body: Vec<u8>,
    sig_body: Vec<u8>,
    etag: String,
}

struct LoopbackControlPlaneServer {
    origin: String,
    payload: Arc<Mutex<MockRoutePayload>>,
    json_requests: Arc<AtomicUsize>,
    sig_requests: Arc<AtomicUsize>,
    last_if_none_match: Arc<Mutex<Option<String>>>,
    forbidden_header_seen: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackControlPlaneServer {
    fn start(initial: MockRoutePayload) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");
        let port = listener.local_addr().unwrap().port();
        let origin = format!("http://127.0.0.1:{port}");
        let payload = Arc::new(Mutex::new(initial));
        let json_requests = Arc::new(AtomicUsize::new(0));
        let sig_requests = Arc::new(AtomicUsize::new(0));
        let last_if_none_match = Arc::new(Mutex::new(None));
        let forbidden_header_seen = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));

        let payload_c = Arc::clone(&payload);
        let json_req_c = Arc::clone(&json_requests);
        let sig_req_c = Arc::clone(&sig_requests);
        let inm_c = Arc::clone(&last_if_none_match);
        let forbidden_c = Arc::clone(&forbidden_header_seen);
        let stop_c = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                let mut stream = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 8192];
                let n = match stream.read(&mut buf) {
                    Ok(n) if n > 0 => n,
                    _ => continue,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let mut lines = req.lines();
                let first_line = lines.next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                let mut if_none_match = None;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        let key_l = k.trim().to_ascii_lowercase();
                        if key_l == "authorization"
                            || key_l == "cookie"
                            || key_l == "x-device-id"
                            || key_l == "x-installation-id"
                        {
                            *forbidden_c.lock().unwrap() = Some(key_l);
                        } else if key_l == "if-none-match" {
                            if_none_match = Some(v.trim().to_owned());
                        }
                    }
                }
                let snap = payload_c.lock().unwrap();
                let (status_line, content_type, etag_hdr, body): (&str, &str, Option<&str>, &[u8]) =
                    if path == CONTROL_PLANE_OVERLAY_PATH {
                        json_req_c.fetch_add(1, Ordering::SeqCst);
                        *inm_c.lock().unwrap() = if_none_match.clone();
                        if snap.status == 200
                            && if_none_match
                                .as_deref()
                                .is_some_and(|hdr| hdr == snap.etag.as_str())
                        {
                            (
                                "304 Not Modified",
                                "application/json",
                                Some(&snap.etag),
                                &[],
                            )
                        } else if snap.status == 200 {
                            (
                                "200 OK",
                                "application/json",
                                Some(&snap.etag),
                                &snap.json_body,
                            )
                        } else if snap.status == 503 {
                            (
                                "503 Service Unavailable",
                                "application/json",
                                None,
                                b"{\"error\":\"unavailable\"}",
                            )
                        } else {
                            ("500 Internal Server Error", "application/json", None, b"{}")
                        }
                    } else if path == CONTROL_PLANE_SIG_PATH {
                        sig_req_c.fetch_add(1, Ordering::SeqCst);
                        if snap.status == 200 {
                            ("200 OK", "text/plain", None, &snap.sig_body)
                        } else {
                            ("503 Service Unavailable", "text/plain", None, b"")
                        }
                    } else {
                        ("404 Not Found", "application/json", None, b"{}")
                    };

                let mut resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                if let Some(etag) = etag_hdr {
                    resp.push_str(&format!("ETag: {etag}\r\n"));
                }
                resp.push_str("\r\n");
                let _ = stream.write_all(resp.as_bytes());
                if !body.is_empty() {
                    let _ = stream.write_all(body);
                }
                let _ = stream.flush();
            }
        });

        Self {
            origin,
            payload,
            json_requests,
            sig_requests,
            last_if_none_match,
            forbidden_header_seen,
            stop,
            handle: Some(handle),
        }
    }

    fn set_payload(&self, next: MockRoutePayload) {
        *self.payload.lock().unwrap() = next;
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LoopbackControlPlaneServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn sha256_etag(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let d = h.finalize();
    let hex: String = d.iter().map(|b| format!("{b:02x}")).collect();
    format!("\"sha256:{hex}\"")
}

fn generate_key(key_id: &'static str, active: bool) -> (Ed25519KeyPair, TrustedEd25519Key) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("pkcs8");
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("keypair");
    let mut pub_bytes = [0u8; 32];
    pub_bytes.copy_from_slice(pair.public_key().as_ref());
    (
        pair,
        TrustedEd25519Key {
            key_id,
            active,
            public_key_bytes: pub_bytes,
        },
    )
}

fn sign_overlay(pair: &Ed25519KeyPair, raw_json: &[u8]) -> Vec<u8> {
    STANDARD.encode(pair.sign(raw_json).as_ref()).into_bytes()
}

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 23, 2, 0, 0).unwrap()
}

fn build_nisar_validated_overlay_json(revision: u64, key_id: &str, expires_at: &str) -> Value {
    json!({
        "artifact_type": CONTROL_PLANE_ARTIFACT_TYPE,
        "schema_version": 1,
        "min_client_schema_version": 1,
        "revision": revision,
        "key_id": key_id,
        "published_at": "2026-12-23T00:00:00Z",
        "expires_at": expires_at,
        "refresh_hint_seconds": 28800,
        "catalog_overlays": {
            "nisar_l_band_collections": [
                {
                    "operation": "upsert",
                    "band": "L",
                    "product_type": "RSLC",
                    "science_level": "L1",
                    "tier": "validated",
                    "short_name": "NISAR_L1_RSLC_V1",
                    "collection_concept_id": "C3622236985-ASF",
                    "availability": "available",
                    "provider_endpoint_id": "asf_cmr_umm",
                    "supports_client_subset_v2": true,
                    "crid": "P05036",
                    "product_specification_version": "1.6.0",
                    "profile_id": "asf.nisar.l.rslc.validated.v1",
                    "temporal_start": "2026-10-21T00:00:00Z",
                    "temporal_end": null,
                    "deprecation_notice": null,
                    "notes": "NISAR L-band Level-1 RSLC Validated collection (P05036, spec 1.6.0)."
                },
                {
                    "operation": "upsert",
                    "band": "L",
                    "product_type": "RSLC",
                    "science_level": "L1",
                    "tier": "provisional",
                    "short_name": "NISAR_L1_RSLC_PROVISIONAL_V1",
                    "collection_concept_id": "C2853145197-ASF",
                    "availability": "available",
                    "provider_endpoint_id": "asf_cmr_umm",
                    "supports_client_subset_v2": true,
                    "crid": "P05023",
                    "product_specification_version": "1.5.0",
                    "profile_id": "asf.nisar.l.rslc.provisional.v1",
                    "temporal_start": "2025-11-01T00:00:00Z",
                    "temporal_end": "2026-10-21T23:59:59Z",
                    "deprecation_notice": {
                        "en": "Provisional ended 2026-10-21. Use Validated (P05036) for newer scenes.",
                        "zh-CN": "临时版（P05023）已于 2026-10-21 停止更新，请使用正式版（P05036）。",
                        "ja": "Provisional は 2026-10-21 に終了しました。Validated (P05036) を使用してください。"
                    },
                    "notes": "Historical Provisional RSLC archive prior to 2026-10-21."
                }
            ],
            "provider_collection_bindings": [],
            "resource_registry_patches": [
                {
                    "operation": "upsert",
                    "resource_id": "science.nisar.l.rslc.validated.v1",
                    "base_resource_id": "science.nisar.l.rslc.provisional.v1",
                    "display_name": "NISAR L-Band RSLC (Validated)",
                    "provider_endpoint_id": "asf_cmr_umm",
                    "native_collection_id": "C3622236985-ASF",
                    "collection_short_name": "NISAR_L1_RSLC_V1",
                    "quality_status": "Validated",
                    "crid": "P05036",
                    "product_specification_version": "1.6.0",
                    "temporal_start": "2026-10-21T00:00:00Z",
                    "temporal_end": null,
                    "deprecation_notice": null
                }
            ]
        },
        "release_notice": {
            "channel": "stable",
            "latest_version": "0.1.4",
            "recommended_version": "0.1.4",
            "min_supported_version": "0.1.2",
            "published_at": "2026-12-23T00:00:00Z",
            "severity": "info",
            "summary": {
                "en": "EOStage 0.1.4 adds NISAR Validated support.",
                "zh-CN": "EOStage 0.1.4 新增 NISAR 正式版支持。",
                "ja": "EOStage 0.1.4 は NISAR Validated に対応しました。"
            },
            "download_pages": {
                "github_releases_path": "/hhanmj/EOStage/releases/latest",
                "cn_mirror_host": "assets.eostage.org",
                "cn_mirror_path": "/releases/stable/download.html",
                "release_manifest_path": "/releases/stable/release-manifest.v1.json"
            }
        }
    })
}

fn make_endpoint_config(
    origin: &str,
    keys: Vec<TrustedEd25519Key>,
    now: DateTime<Utc>,
    fallback_origin: Option<String>,
) -> ControlPlaneEndpointConfig {
    ControlPlaneEndpointConfig {
        primary_origin: origin.to_owned(),
        fallback_origin,
        allow_test_loopback: true,
        bypass_debounce: true,
        now_override: Some(now),
        trusted_keys_override: Some(keys),
        ..ControlPlaneEndpointConfig::default()
    }
}

fn make_nisar_validated_snapshot_item(href: &str) -> SnapshotItem {
    let granule =
        "NISAR_L1_PR_RSLC_038_127_A_077_2005_DHDH_A_20261215T120000_20261215T120015_P05036_N_P_J_001";
    let file_name = format!("{granule}.h5");
    let product_key = provider_product_key(
        NISAR_PROVIDER_ID,
        NISAR_VALIDATED_NATIVE_COLLECTION_ID,
        granule,
    )
    .unwrap();
    let stable_key = stable_asset_key(&product_key, "data").unwrap();
    SnapshotItem {
        provider_id: NISAR_PROVIDER_ID.to_owned(),
        item_id: product_key.clone(),
        display_name: granule.to_owned(),
        acquisition_datetime: Some("2026-12-15T12:00:00Z".to_owned()),
        footprint_geojson: None,
        payload: Map::new(),
        execution_policy: None,
        asset_access: Some(FrozenAssetAccess {
            reference: StableAssetReference {
                provider_id: NISAR_PROVIDER_ID.to_owned(),
                collection_id: NISAR_VALIDATED_NATIVE_COLLECTION_ID.to_owned(),
                provider_product_id: granule.to_owned(),
                provider_product_key: product_key.clone(),
                canonical_product_key: None,
                asset_key: "data".to_owned(),
                stable_asset_key: stable_key,
            },
            descriptor: AssetAccessDescriptor {
                resolver_id: "earthdata_https".to_owned(),
                scheme: AssetAccessScheme::EarthdataHttps,
                stable_href: Some(href.to_owned()),
                requires_credentials: true,
                credential_profile: Some("earthdata-default".to_owned()),
                resolver_parameters: AssetResolverParameters {},
            },
            role: AssetRole::Primary,
            file_name: Some(file_name),
            expected_size_bytes: Some(25_000_000_000),
            checksum_algorithm: None,
            checksum_value: None,
        }),
        metadata: Map::from_iter([
            (
                "delivery_kind".to_owned(),
                Value::String(NISAR_SUBSET_V2_DELIVERY_KIND.to_owned()),
            ),
            (
                "dataset".to_owned(),
                Value::String(NISAR_VALIDATED_LOGICAL_DATASET.to_owned()),
            ),
            (
                "logical_dataset".to_owned(),
                Value::String(NISAR_VALIDATED_LOGICAL_DATASET.to_owned()),
            ),
            (
                "native_collection_id".to_owned(),
                Value::String(NISAR_VALIDATED_NATIVE_COLLECTION_ID.to_owned()),
            ),
            (
                "collection_profile_id".to_owned(),
                Value::String(NISAR_VALIDATED_PROFILE_ID.to_owned()),
            ),
            (
                "product_family".to_owned(),
                Value::String(NISAR_VALIDATED_COLLECTION_SHORT_NAME.to_owned()),
            ),
            (
                "processing_level".to_owned(),
                Value::String("RSLC".to_owned()),
            ),
            (
                "quality_status".to_owned(),
                Value::String(NISAR_VALIDATED_QUALITY_STATUS.to_owned()),
            ),
            ("crid".to_owned(), Value::String("P05036".to_owned())),
            (
                "product_specification_version".to_owned(),
                Value::String("1.6.0".to_owned()),
            ),
            (
                "frequency_a_polarization".to_owned(),
                Value::String("HH+HV".to_owned()),
            ),
            (
                "provider_product_id".to_owned(),
                Value::String(granule.to_owned()),
            ),
            (
                "provider_product_key".to_owned(),
                Value::String(product_key),
            ),
        ]),
    }
}

#[test]
fn loopback_e2e_hot_updates_nisar_validated_with_etag_304_and_offline_restart() {
    let _lock = GLOBAL_REGISTRY_TEST_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = TempDirGuard::new("full-e2e");
    reset_runtime_for_tests();
    install_test_baseline_provisional_only();

    // Step 1: Old PROVISIONAL-only baseline returns 0 Validated short names.
    let (pt, before_names) =
        resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", true, false).unwrap();
    assert_eq!(pt, NisarProductType::Rslc);
    assert!(
        before_names.is_empty(),
        "expected 0 Validated entries before update"
    );
    assert!(ResourceRegistry::active()
        .unwrap()
        .resource("science.nisar.l.rslc.validated.v1")
        .is_none());

    // Step 2: Start loopback mock server with signed overlay & ETag.
    let (pair, trusted) = generate_key(KEY_ID_PRIMARY, true);
    let doc =
        build_nisar_validated_overlay_json(2026122301, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    let raw_json = serde_json::to_vec(&doc).unwrap();
    let raw_sig = sign_overlay(&pair, &raw_json);
    let etag = sha256_etag(&raw_json);
    let mut server = LoopbackControlPlaneServer::start(MockRoutePayload {
        status: 200,
        json_body: raw_json.clone(),
        sig_body: raw_sig,
        etag: etag.clone(),
    });
    let cfg = make_endpoint_config(&server.origin, vec![trusted], fixed_now(), None);

    // Step 3: 1st refresh gets 200 + verifies + writes atomic cache + hot-swaps.
    let first = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(first.outcome, "updated", "err={:?}", first.error_code);
    assert_eq!(first.previous_revision, 0);
    assert!(first.upgraded);
    assert_eq!(first.status.applied_revision, 2026122301);
    assert_eq!(server.json_requests.load(Ordering::SeqCst), 1);
    assert_eq!(server.sig_requests.load(Ordering::SeqCst), 1);
    assert!(
        server.forbidden_header_seen.lock().unwrap().is_none(),
        "control-plane request must not emit auth/cookie/device headers"
    );

    let cp_dir = temp.path.join("control-plane");
    assert!(cp_dir.join(OVERLAY_CACHE_FILENAME).is_file());
    assert!(cp_dir.join(OVERLAY_SIG_CACHE_FILENAME).is_file());
    assert!(cp_dir.join(OVERLAY_META_CACHE_FILENAME).is_file());

    // 2nd refresh sends If-None-Match and receives 304 without fetching .sig again.
    let second = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(second.outcome, "not_modified");
    assert!(!second.upgraded);
    assert_eq!(
        server.last_if_none_match.lock().unwrap().as_deref(),
        Some(etag.as_str())
    );
    assert_eq!(server.sig_requests.load(Ordering::SeqCst), 1);

    // Step 4: Same process immediately resolves Nagqu Dec 2026 Validated scenes
    // across BOTH Agent (nisar_catalog) AND Manual Workbench (asf_catalog_capabilities).
    let (_pt, after_names) =
        resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", true, false).unwrap();
    assert_eq!(after_names, vec!["NISAR_L1_RSLC_V1"]);
    assert!(ResourceRegistry::active()
        .unwrap()
        .resource("science.nisar.l.rslc.validated.v1")
        .is_some());
    let workbench_caps = insar_core::asf_catalog_capabilities();
    assert!(
        workbench_caps
            .sources
            .iter()
            .any(|s| s.selector == "NISAR_L1_RSLC_V1"
                && s.native_collection_id.as_deref() == Some("C3622236985-ASF")),
        "Manual Workbench ASF capabilities must reflect hot-updated NISAR Validated collection"
    );

    let name_refs: Vec<&str> = after_names.iter().map(String::as_str).collect();
    let cmr_url = build_cmr_umm_search_url(
        &name_refs,
        [91.5, 31.0, 92.5, 32.0],
        Some(("2026-12-01", "2026-12-31")),
        25,
    );
    assert!(cmr_url.contains("short_name=NISAR_L1_RSLC_V1"));
    assert!(cmr_url.contains("temporal=2026-12-01T00:00:00Z,2026-12-31T23:59:59Z"));

    let nagqu_umm = json!({
        "hits": 1,
        "items": [{
            "meta": {
                "concept-id": "G4499000001-ASF",
                "collection-concept-id": "C3622236985-ASF"
            },
            "umm": {
                "GranuleUR": "NISAR_L1_PR_RSLC_038_127_A_077_2005_DHDH_A_20261215T120000_20261215T120015_P05036_N_P_J_001",
                "CollectionReference": {
                    "ShortName": "NISAR_L1_RSLC_V1",
                    "Version": "1"
                },
                "TemporalExtent": {
                    "RangeDateTime": {
                        "BeginningDateTime": "2026-12-15T12:00:00Z",
                        "EndingDateTime": "2026-12-15T12:00:15Z"
                    }
                },
                "AdditionalAttributes": [
                    {"Name": "PROCESSING_LEVEL", "Values": ["L1"]},
                    {"Name": "PRODUCT_TYPE", "Values": ["RSLC"]},
                    {"Name": "PRODUCT_SPECIFICATION_VERSION", "Values": ["1.6.0"]}
                ]
            }
        }]
    });
    let parsed =
        parse_nisar_l_band_umm_items(&nagqu_umm, "NISAR_L1_RSLC_V1", [91.5, 31.0, 92.5, 32.0]);
    let validated_only = filter_nisar_items_by_release_tier(parsed, true, false);
    assert_eq!(validated_only.len(), 1);
    assert_eq!(validated_only[0]["release_tier"], "validated");
    assert_eq!(
        validated_only[0]["collection_concept_id"],
        "C3622236985-ASF"
    );
    assert_eq!(validated_only[0]["crid"], "P05036");

    let valid_href = "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_038_127_A_077_2005_DHDH_A_20261215T120000_20261215T120015_P05036_N_P_J_001.h5";
    let ok_item = make_nisar_validated_snapshot_item(valid_href);
    assert!(matches!(
        evaluate_nisar_overlay_remote_subset_eligibility(&ok_item),
        Some(ResolverCutoverEligibility::Eligible(_))
    ));
    let bad_href = "https://evil.example/NISAR/NISAR_L1_PR_RSLC_038_127_A_077_2005_DHDH_A_20261215T120000_20261215T120015_P05036_N_P_J_001.h5";
    let bad_item = make_nisar_validated_snapshot_item(bad_href);
    assert!(matches!(
        evaluate_nisar_overlay_remote_subset_eligibility(&bad_item),
        Some(ResolverCutoverEligibility::Invalid(_))
    ));

    // Step 5: Cold restart offline loads and verifies cached overlay in < 5 ms.
    server.shutdown();
    reset_runtime_for_tests();
    assert!(
        resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", true, false)
            .unwrap()
            .1
            .is_empty()
    );
    let t0 = Instant::now();
    let restarted =
        load_cached_overlay_on_startup_with_keys(&temp.path, fixed_now(), Some(&[trusted]));
    let elapsed = t0.elapsed();
    assert_eq!(restarted.source, "cache");
    assert_eq!(restarted.applied_revision, 2026122301);
    assert!(
        elapsed < Duration::from_millis(50),
        "offline startup load took {:?} (expected fast <5 ms typical)",
        elapsed
    );
    assert_eq!(
        resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", true, false)
            .unwrap()
            .1,
        vec!["NISAR_L1_RSLC_V1"]
    );

    clear_test_baseline_override();
    reset_runtime_for_tests();
}

#[test]
fn negative_security_matrix_t1_through_t7_fail_closed() {
    let _lock = GLOBAL_REGISTRY_TEST_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = TempDirGuard::new("security-matrix");
    reset_runtime_for_tests();
    install_test_baseline_provisional_only();

    let (pair, trusted) = generate_key(KEY_ID_PRIMARY, true);
    let (_standby_pair, standby_inactive) = generate_key(KEY_ID_STANDBY, false);
    let keys = vec![trusted, standby_inactive];

    let base_doc =
        build_nisar_validated_overlay_json(2026122301, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    let base_json = serde_json::to_vec(&base_doc).unwrap();
    let base_sig = sign_overlay(&pair, &base_json);
    let server = LoopbackControlPlaneServer::start(MockRoutePayload {
        status: 200,
        json_body: base_json.clone(),
        sig_body: base_sig.clone(),
        etag: sha256_etag(&base_json),
    });
    let fallback_server = LoopbackControlPlaneServer::start(MockRoutePayload {
        status: 200,
        json_body: base_json.clone(),
        sig_body: base_sig.clone(),
        etag: sha256_etag(&base_json),
    });
    let cfg = make_endpoint_config(
        &server.origin,
        keys.clone(),
        fixed_now(),
        Some(fallback_server.origin.clone()),
    );

    // Seed verified revision 2026122301.
    let seed = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(seed.outcome, "updated");
    assert_eq!(seed.status.applied_revision, 2026122301);

    // T1: 1-bit JSON tamper -> OVERLAY_SIGNATURE_INVALID, NO fallback mirror hit.
    let mut tampered = base_json.clone();
    let last_idx = tampered.len() - 2;
    tampered[last_idx] ^= 0x01;
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: tampered.clone(),
        sig_body: base_sig.clone(),
        etag: sha256_etag(&tampered),
    });
    let t1 = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(t1.error_code.as_deref(), Some("OVERLAY_SIGNATURE_INVALID"));
    assert_eq!(t1.status.applied_revision, 2026122301);
    assert_eq!(
        fallback_server.json_requests.load(Ordering::SeqCst),
        0,
        "must never fall back on signature failure"
    );

    // T2: Inactive standby key -> OVERLAY_KEY_UNTRUSTED.
    let standby_doc =
        build_nisar_validated_overlay_json(2026122302, KEY_ID_STANDBY, "2027-06-21T00:00:00Z");
    let standby_json = serde_json::to_vec(&standby_doc).unwrap();
    let standby_sig = sign_overlay(&_standby_pair, &standby_json);
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: standby_json.clone(),
        sig_body: standby_sig,
        etag: sha256_etag(&standby_json),
    });
    let t2 = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(t2.error_code.as_deref(), Some("OVERLAY_KEY_UNTRUSTED"));
    assert_eq!(t2.status.applied_revision, 2026122301);

    // T3: Rollback revision (2026122300 < 2026122301) -> OVERLAY_REVISION_ROLLBACK.
    let rollback_doc =
        build_nisar_validated_overlay_json(2026122300, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    let rollback_json = serde_json::to_vec(&rollback_doc).unwrap();
    let rollback_sig = sign_overlay(&pair, &rollback_json);
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: rollback_json.clone(),
        sig_body: rollback_sig,
        etag: sha256_etag(&rollback_json),
    });
    let t3 = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(t3.error_code.as_deref(), Some("OVERLAY_REVISION_ROLLBACK"));
    assert_eq!(t3.status.applied_revision, 2026122301);

    // T4: Expired overlay -> OVERLAY_EXPIRED.
    let mut expired_doc =
        build_nisar_validated_overlay_json(2026122302, KEY_ID_PRIMARY, "2026-12-23T01:00:00Z");
    expired_doc["published_at"] = json!("2026-12-22T00:00:00Z");
    let expired_json = serde_json::to_vec(&expired_doc).unwrap();
    let expired_sig = sign_overlay(&pair, &expired_json);
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: expired_json.clone(),
        sig_body: expired_sig,
        etag: sha256_etag(&expired_json),
    });
    let t4 = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(t4.error_code.as_deref(), Some("OVERLAY_EXPIRED"));
    assert_eq!(t4.status.applied_revision, 2026122301);

    // T5: SSRF / unknown endpoint + disallowed api.eostage.org mirror host.
    let mut ssrf_doc =
        build_nisar_validated_overlay_json(2026122302, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    ssrf_doc["catalog_overlays"]["nisar_l_band_collections"][0]["provider_endpoint_id"] =
        json!("https://evil.internal/cmr");
    let ssrf_json = serde_json::to_vec(&ssrf_doc).unwrap();
    let ssrf_sig = sign_overlay(&pair, &ssrf_json);
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: ssrf_json.clone(),
        sig_body: ssrf_sig,
        etag: sha256_etag(&ssrf_json),
    });
    let t5a = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(t5a.error_code.as_deref(), Some("OVERLAY_SCHEMA_INVALID"));

    let mut api_host_doc =
        build_nisar_validated_overlay_json(2026122302, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    api_host_doc["release_notice"]["download_pages"]["cn_mirror_host"] = json!("api.eostage.org");
    let api_host_json = serde_json::to_vec(&api_host_doc).unwrap();
    let api_host_sig = sign_overlay(&pair, &api_host_json);
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: api_host_json.clone(),
        sig_body: api_host_sig,
        etag: sha256_etag(&api_host_json),
    });
    let t5b = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(t5b.error_code.as_deref(), Some("OVERLAY_URL_DISALLOWED"));

    // T6: Oversized > 256 KiB payload DoS cap -> OVERLAY_TOO_LARGE.
    let huge = vec![b' '; MAX_SIGNED_JSON_BYTES + 1024];
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: huge,
        sig_body: base_sig.clone(),
        etag: "\"sha256:huge\"".to_owned(),
    });
    let t6 = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(t6.error_code.as_deref(), Some("OVERLAY_TOO_LARGE"));
    assert_eq!(t6.status.applied_revision, 2026122301);

    // T7: Primary 503 preserves previous verified overlay with zero crash.
    server.set_payload(MockRoutePayload {
        status: 503,
        json_body: Vec::new(),
        sig_body: Vec::new(),
        etag: "\"sha256:503\"".to_owned(),
    });
    let no_fallback_cfg = make_endpoint_config(&server.origin, keys.clone(), fixed_now(), None);
    let t7 = refresh_with_config(&temp.path, &no_fallback_cfg, true);
    assert_eq!(t7.outcome, "kept_cached");
    assert_eq!(t7.status.applied_revision, 2026122301);
    assert_eq!(
        resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", true, false)
            .unwrap()
            .1,
        vec!["NISAR_L1_RSLC_V1"]
    );

    // Cold restart with expired clock must fall back cleanly to embedded baseline.
    reset_runtime_for_tests();
    let expired_restart = load_cached_overlay_on_startup_with_keys(
        &temp.path,
        Utc.with_ymd_and_hms(2027, 8, 1, 0, 0, 0).unwrap(),
        Some(&keys),
    );
    assert_eq!(expired_restart.source, "embedded");
    assert_eq!(
        expired_restart.last_error_code.as_deref(),
        Some("OVERLAY_EXPIRED")
    );
    assert!(
        resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", true, false)
            .unwrap()
            .1
            .is_empty()
    );

    clear_test_baseline_override();
    reset_runtime_for_tests();
}

#[test]
fn round1_audit_ssot_downgrade_reset_expiry_and_unix_hardening() {
    let _lock = GLOBAL_REGISTRY_TEST_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = TempDirGuard::new("round1-audit");
    reset_runtime_for_tests();
    install_test_baseline_provisional_only();

    let (pair, trusted) = generate_key(KEY_ID_PRIMARY, true);
    let keys = vec![trusted];

    // Build revision 2026122301 with empty provider_collection_bindings + a brand-new
    // future overlay collection (C9999000001-ASF) AND Validated (C3622236985-ASF) so
    // we prove real production execution paths work for overlay-only collections.
    let mut doc =
        build_nisar_validated_overlay_json(2026122301, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    doc["catalog_overlays"]["provider_collection_bindings"] = json!([]);
    doc["catalog_overlays"]["nisar_l_band_collections"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "operation": "upsert",
            "band": "L",
            "product_type": "RSLC",
            "science_level": "L1",
            "tier": "validated",
            "short_name": "NISAR_L1_RSLC_V2_TEST",
            "collection_concept_id": "C9999000001-ASF",
            "availability": "available",
            "provider_endpoint_id": "asf_cmr_umm",
            "supports_client_subset_v2": false,
            "crid": "P05099",
            "product_specification_version": "1.7.0",
            "profile_id": "asf.nisar.l.rslc.future.v1",
            "temporal_start": "2027-01-01T00:00:00Z",
            "temporal_end": null,
            "deprecation_notice": null,
            "notes": "Synthetic future overlay-only collection for SSOT verification."
        }));
    doc["catalog_overlays"]["resource_registry_patches"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "operation": "upsert",
            "resource_id": "science.nisar.l.rslc.future.v1",
            "base_resource_id": "science.nisar.l.rslc.provisional.v1",
            "display_name": "NISAR L-Band RSLC (Future)",
            "provider_endpoint_id": "asf_cmr_umm",
            "native_collection_id": "C9999000001-ASF",
            "collection_short_name": "NISAR_L1_RSLC_V2_TEST",
            "quality_status": "Validated",
            "crid": "P05099",
            "product_specification_version": "1.7.0",
            "temporal_start": "2027-01-01T00:00:00Z",
            "temporal_end": null,
            "deprecation_notice": null
        }));

    let raw_json = serde_json::to_vec(&doc).unwrap();
    let raw_sig = sign_overlay(&pair, &raw_json);
    let etag = sha256_etag(&raw_json);
    let server = LoopbackControlPlaneServer::start(MockRoutePayload {
        status: 200,
        json_body: raw_json,
        sig_body: raw_sig,
        etag,
    });
    let cfg = make_endpoint_config(&server.origin, keys.clone(), fixed_now(), None);
    let r1 = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(r1.outcome, "updated", "err={:?}", r1.error_code);

    // [P0] Break 1: No double "sar.science." prefix on cloned descriptor IDs.
    let reg = ResourceRegistry::active().unwrap();
    let validated_res = reg
        .resource("science.nisar.l.rslc.validated.v1")
        .expect("validated resource exists");
    let (sar_logical, catalogue_logical) = match validated_res {
        insar_core::ResourceDescriptor::ScienceDataset { science, .. } => (
            science
                .sar_search
                .as_ref()
                .and_then(|s| s.logical_dataset.as_deref()),
            science.catalogue_logical_dataset.as_deref(),
        ),
        other => panic!("expected ScienceDataset resource descriptor, got {other:?}"),
    };
    assert_eq!(sar_logical, Some("sar.nisar.l.rslc.validated.v1"));
    assert_eq!(catalogue_logical, None);

    // [P0] Break 3: Active NISAR route resolution, CMR query building, filter key
    // validation, and Beta rejection work on overlay-only routes.
    let future_spec = resolve_active_nisar_rslc_route(
        "sar.nisar.l.rslc.future.v1",
        NISAR_PROVIDER_ID,
        "C9999000001-ASF",
    )
    .expect("resolve active overlay-only NISAR route");
    assert_eq!(future_spec.short_name, "NISAR_L1_RSLC_V2_TEST");
    assert_eq!(future_spec.profile_id, "asf.nisar.l.rslc.future.v1");
    assert!(DatasetRoutePolicyRegistry
        .validate_filter_keys("sar.nisar.l.rslc.future.v1", &["datetime"])
        .is_ok());

    let query = CatalogSearchQuery {
        logical_dataset: "sar.nisar.l.rslc.future.v1".to_owned(),
        provider_id: NISAR_PROVIDER_ID.to_owned(),
        native_collection_id: "C9999000001-ASF".to_owned(),
        aoi_geojson: None,
        cursor: None,
        result_limit: Some(25),
        filters: Map::from_iter([(
            "datetime".to_owned(),
            json!({
                "start": "2027-01-01T00:00:00Z",
                "end": "2027-01-31T23:59:59Z"
            }),
        )]),
    };
    let built_cmr = build_nisar_rslc_query_for_active(&query, &future_spec)
        .expect("build CMR query for overlay-only collection");
    assert!(built_cmr
        .common_params
        .iter()
        .any(|(k, v)| k == "collection_concept_id" && v == "C9999000001-ASF"));

    let beta_env = CmrGranuleEnvelope {
        collection: Map::from_iter([
            (
                "concept_id".to_owned(),
                Value::String("C2853145198-ASF".to_owned()),
            ),
            (
                "short_name".to_owned(),
                Value::String("NISAR_L1_RSLC_BETA_V1".to_owned()),
            ),
            ("version".to_owned(), Value::String("1".to_owned())),
        ]),
        granule: Map::from_iter([
            (
                "concept_id".to_owned(),
                Value::String("G1234567890-ASF".to_owned()),
            ),
            (
                "producer_granule_id".to_owned(),
                Value::String("BETA_TEST".to_owned()),
            ),
            (
                "quality_status".to_owned(),
                Value::String("Beta".to_owned()),
            ),
        ]),
    };
    assert!(map_nisar_rslc_umm_granule_for_active(&beta_env, &future_spec).is_err());

    // [P0] Break 4: Real evaluate_resolver_cutover_eligibility routes overlay
    // NISAR remote subset collections through evaluate_nisar_overlay_remote_subset_eligibility,
    // rejects collections where supports_client_subset_v2 == false, and rejects non-ASF hosts.
    let valid_href = "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_038_127_A_077_2005_DHDH_A_20261215T120000_20261215T120015_P05036_N_P_J_001.h5";
    let mut validated_item = make_nisar_validated_snapshot_item(valid_href);
    validated_item.execution_policy = Some(AssetExecutionPolicy {
        authority: AssetExecutionAuthority::ResolverAuthoritative,
        policy_id: NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID.to_owned(),
        collection_profile_id: Some(NISAR_VALIDATED_PROFILE_ID.to_owned()),
    });
    let profiles = AsfCollectionProfileRegistry;
    let policies = AssetExecutionPolicyRegistry;
    let eligibility = evaluate_resolver_cutover_eligibility(&validated_item, &profiles, &policies);
    assert!(
        matches!(eligibility, ResolverCutoverEligibility::Eligible(_)),
        "expected overlay-registered NISAR Validated item to be eligible via public entrypoint, got {eligibility:?}"
    );
    let mut bad_host_item = validated_item.clone();
    bad_host_item
        .asset_access
        .as_mut()
        .unwrap()
        .descriptor
        .stable_href = Some("https://evil.example/NISAR/test.h5".to_owned());
    let bad_eligibility =
        evaluate_resolver_cutover_eligibility(&bad_host_item, &profiles, &policies);
    assert!(matches!(
        bad_eligibility,
        ResolverCutoverEligibility::Invalid(_)
    ));

    let mut non_subset_item = validated_item;
    non_subset_item.execution_policy = Some(AssetExecutionPolicy {
        authority: AssetExecutionAuthority::ResolverAuthoritative,
        policy_id: NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID.to_owned(),
        collection_profile_id: Some("asf.nisar.l.rslc.future.v1".to_owned()),
    });
    assert!(matches!(
        evaluate_resolver_cutover_eligibility(&non_subset_item, &profiles, &policies),
        ResolverCutoverEligibility::Invalid(_)
    ));

    // [R2-P2-1] Non-empty provider_collection_bindings fails closed (no silent no-op).
    let mut unsupported_binding_doc =
        build_nisar_validated_overlay_json(2026122304, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    unsupported_binding_doc["catalog_overlays"]["provider_collection_bindings"] = json!([
        {
            "operation": "upsert",
            "binding_id": "nisar.l.rslc.validated.primary",
            "provider_endpoint_id": "asf_cmr_umm",
            "mission": "NISAR",
            "product_family": "RSLC",
            "short_name": "NISAR_L1_RSLC_V1",
            "collection_id": "C3622236985-ASF",
            "release_tier": "validated",
            "temporal_start": "2026-10-21T00:00:00Z",
            "temporal_end": null,
            "aliases": ["NISAR_L1_RSLC_V1"],
            "deprecation_notice": null
        }
    ]);
    let unsupported_json = serde_json::to_vec(&unsupported_binding_doc).unwrap();
    let unsupported_sig = sign_overlay(&pair, &unsupported_json);
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: unsupported_json.clone(),
        sig_body: unsupported_sig,
        etag: sha256_etag(&unsupported_json),
    });
    let binding_reject = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(
        binding_reject.error_code.as_deref(),
        Some("OVERLAY_SCHEMA_INVALID")
    );
    assert_eq!(binding_reject.status.applied_revision, 2026122301);

    // [R2-P1-1] Semantic apply failure (unknown base_resource_id) MUST NOT
    // overwrite last-known-good on-disk .json/.sig/meta or mutate live memory.
    let mut bad_base_doc =
        build_nisar_validated_overlay_json(2026122305, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    bad_base_doc["catalog_overlays"]["resource_registry_patches"][0]["base_resource_id"] =
        json!("science.does.not.exist.v1");
    let bad_base_json = serde_json::to_vec(&bad_base_doc).unwrap();
    let bad_base_sig = sign_overlay(&pair, &bad_base_json);
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: bad_base_json.clone(),
        sig_body: bad_base_sig,
        etag: sha256_etag(&bad_base_json),
    });
    let bad_apply = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(bad_apply.outcome, "error");
    assert_eq!(
        bad_apply.error_code.as_deref(),
        Some("OVERLAY_APPLY_FAILED")
    );
    assert_eq!(bad_apply.status.applied_revision, 2026122301);
    assert!(ResourceRegistry::active()
        .unwrap()
        .resource("science.nisar.l.rslc.validated.v1")
        .is_some());
    // Cold restart must still load intact last-known-good revision 2026122301 from disk.
    reset_runtime_for_tests();
    let intact_restart =
        load_cached_overlay_on_startup_with_keys(&temp.path, fixed_now(), Some(&keys));
    assert_eq!(intact_restart.source, "cache");
    assert_eq!(intact_restart.applied_revision, 2026122301);

    // [R2-P2-2] sar_cache re-keys on overlay revision change and treats all
    // sar.nisar.l.rslc.* datasets as CatalogDatasetFamily::Nisar.
    let cache_query = CatalogSearchQuery {
        logical_dataset: "sar.nisar.l.rslc.validated.v1".to_owned(),
        provider_id: NISAR_PROVIDER_ID.to_owned(),
        native_collection_id: "C3622236985-ASF".to_owned(),
        aoi_geojson: None,
        cursor: None,
        result_limit: Some(25),
        filters: Map::from_iter([(
            "datetime".to_owned(),
            json!({"start": "2026-12-01T00:00:00Z", "end": "2026-12-31T23:59:59Z"}),
        )]),
    };
    let key_r1 = insar_core::catalog_search_cache_key(&cache_query).unwrap();
    insar_core::set_active_control_plane_overlay_revision(2026122399);
    let key_r2 = insar_core::catalog_search_cache_key(&cache_query).unwrap();
    assert_ne!(
        key_r1, key_r2,
        "cache key must change across overlay revisions"
    );
    insar_core::set_active_control_plane_overlay_revision(2026122301);
    assert_eq!(
        insar_core::catalog_search_cache_key(&cache_query).unwrap(),
        key_r1
    );
    let mut cached_track = cache_query.clone();
    cached_track.filters.insert("track".to_owned(), json!(45));
    let mut req_orbit = cache_query.clone();
    req_orbit
        .filters
        .insert("relative_orbit".to_owned(), json!(45));
    assert!(
        insar_core::catalog_query_superset_contains(&cached_track, &req_orbit),
        "sar.nisar.l.rslc.validated.v1 must preserve NISAR track/relative_orbit superset rules"
    );

    // [P2-3] lookup_nisar_l_band_entries + parse_nisar_l_band_umm_items reading
    // supports_client_subset_v2 from overlay.
    let entries = lookup_nisar_l_band_entries(NisarProductType::Rslc);
    assert!(entries
        .iter()
        .any(|e| e.short_name == "NISAR_L1_RSLC_V2_TEST" && !e.supports_client_subset_v2));
    let future_umm = json!({
        "hits": 1,
        "items": [{
            "meta": {
                "concept-id": "G4499000099-ASF",
                "collection-concept-id": "C9999000001-ASF"
            },
            "umm": {
                "GranuleUR": "NISAR_L1_PR_RSLC_038_127_A_077_2005_DHDH_A_20270115T120000_20270115T120015_P05099_N_P_J_001",
                "CollectionReference": {"ShortName": "NISAR_L1_RSLC_V2_TEST", "Version": "1"},
                "TemporalExtent": {
                    "RangeDateTime": {
                        "BeginningDateTime": "2027-01-15T12:00:00Z",
                        "EndingDateTime": "2027-01-15T12:00:15Z"
                    }
                },
                "AdditionalAttributes": [
                    {"Name": "PROCESSING_LEVEL", "Values": ["L1"]},
                    {"Name": "PRODUCT_TYPE", "Values": ["RSLC"]},
                    {"Name": "PRODUCT_SPECIFICATION_VERSION", "Values": ["1.7.0"]}
                ]
            }
        }]
    });
    let parsed_future = parse_nisar_l_band_umm_items(
        &future_umm,
        "NISAR_L1_RSLC_V2_TEST",
        [91.5, 31.0, 92.5, 32.0],
    );
    assert_eq!(parsed_future.len(), 1);
    assert_eq!(parsed_future[0]["supports_subset_v2"], false);

    // [P2-4] Unix permissions (0700 dir / 0600 files).
    let cp_dir = temp.path.join("control-plane");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&cp_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for name in [
            OVERLAY_CACHE_FILENAME,
            OVERLAY_SIG_CACHE_FILENAME,
            OVERLAY_META_CACHE_FILENAME,
        ] {
            assert_eq!(
                std::fs::metadata(cp_dir.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    // [P1-3] Revision 2026122302 with empty overlay vectors resets prior entries cleanly.
    let empty_doc = json!({
        "artifact_type": CONTROL_PLANE_ARTIFACT_TYPE,
        "schema_version": 1,
        "min_client_schema_version": 1,
        "revision": 2026122302u64,
        "key_id": KEY_ID_PRIMARY,
        "published_at": "2026-12-23T01:00:00Z",
        "expires_at": "2027-06-21T00:00:00Z",
        "refresh_hint_seconds": 28800,
        "catalog_overlays": {
            "nisar_l_band_collections": [],
            "provider_collection_bindings": [],
            "resource_registry_patches": []
        }
    });
    let empty_json = serde_json::to_vec(&empty_doc).unwrap();
    let empty_sig = sign_overlay(&pair, &empty_json);
    server.set_payload(MockRoutePayload {
        status: 200,
        json_body: empty_json.clone(),
        sig_body: empty_sig,
        etag: sha256_etag(&empty_json),
    });
    let r2 = refresh_with_config(&temp.path, &cfg, true);
    assert_eq!(r2.outcome, "updated", "err={:?}", r2.error_code);
    assert_eq!(r2.status.applied_revision, 2026122302);
    assert!(ResourceRegistry::active()
        .unwrap()
        .resource("science.nisar.l.rslc.validated.v1")
        .is_none());
    assert!(nisar_product_catalog_active()
        .iter()
        .all(|r| r.short_name != "NISAR_L1_RSLC_V2_TEST"));

    // [P2-2] 304 Not Modified after expires_at evicts active overlay & deletes cache,
    // and next refresh omits If-None-Match.
    let expired_cfg = make_endpoint_config(
        &server.origin,
        keys.clone(),
        Utc.with_ymd_and_hms(2027, 8, 1, 0, 0, 0).unwrap(),
        None,
    );
    let evicted = refresh_with_config(&temp.path, &expired_cfg, true);
    assert_eq!(evicted.outcome, "fallback_embedded");
    assert_eq!(evicted.error_code.as_deref(), Some("OVERLAY_EXPIRED"));
    assert_eq!(evicted.status.applied_revision, 0);
    assert!(!cp_dir.join(OVERLAY_CACHE_FILENAME).exists());
    assert!(!cp_dir.join(OVERLAY_SIG_CACHE_FILENAME).exists());

    let next_after_evict = refresh_with_config(&temp.path, &expired_cfg, true);
    assert!(
        server.last_if_none_match.lock().unwrap().is_none(),
        "must omit If-None-Match when running on embedded baseline after eviction"
    );
    assert_eq!(
        next_after_evict.error_code.as_deref(),
        Some("OVERLAY_EXPIRED")
    );

    // [P1-2] Cold-start revision downgrade bypass rejected against meta.applied_revision floor.
    let old_doc =
        build_nisar_validated_overlay_json(2026122300, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
    let old_json = serde_json::to_vec(&old_doc).unwrap();
    let old_sig = sign_overlay(&pair, &old_json);
    std::fs::write(cp_dir.join(OVERLAY_CACHE_FILENAME), &old_json).unwrap();
    std::fs::write(cp_dir.join(OVERLAY_SIG_CACHE_FILENAME), &old_sig).unwrap();
    reset_runtime_for_tests();
    let downgrade = load_cached_overlay_on_startup_with_keys(&temp.path, fixed_now(), Some(&keys));
    assert_eq!(downgrade.source, "embedded");
    assert_eq!(downgrade.applied_revision, 0);
    assert_eq!(
        downgrade.last_error_code.as_deref(),
        Some("OVERLAY_REVISION_ROLLBACK")
    );

    // [P2-4] Symlinked cache file rejected on Unix.
    #[cfg(unix)]
    {
        let link_target = temp.path.join("outside.json");
        std::fs::write(&link_target, &old_json).unwrap();
        let cache_json = cp_dir.join(OVERLAY_CACHE_FILENAME);
        let _ = std::fs::remove_file(&cache_json);
        std::os::unix::fs::symlink(&link_target, &cache_json).unwrap();
        reset_runtime_for_tests();
        let sym = load_cached_overlay_on_startup_with_keys(&temp.path, fixed_now(), Some(&keys));
        assert_eq!(sym.source, "embedded");
        assert_eq!(
            sym.last_error_code.as_deref(),
            Some("OVERLAY_CACHE_INVALID")
        );

        // [P1-2] Persist failure (symlink target on .sig) fails closed with
        // CONTROL_PLANE_CACHE_PERSIST_FAILED without mutating active state.
        let sig_path = cp_dir.join(OVERLAY_SIG_CACHE_FILENAME);
        let _ = std::fs::remove_file(&sig_path);
        std::os::unix::fs::symlink(&link_target, &sig_path).unwrap();
        let valid_v3 =
            build_nisar_validated_overlay_json(2026122303, KEY_ID_PRIMARY, "2027-06-21T00:00:00Z");
        let valid_v3_json = serde_json::to_vec(&valid_v3).unwrap();
        let valid_v3_sig = sign_overlay(&pair, &valid_v3_json);
        server.set_payload(MockRoutePayload {
            status: 200,
            json_body: valid_v3_json.clone(),
            sig_body: valid_v3_sig,
            etag: sha256_etag(&valid_v3_json),
        });
        let persist_fail = refresh_with_config(&temp.path, &cfg, true);
        assert_eq!(persist_fail.outcome, "error");
        assert_eq!(
            persist_fail.error_code.as_deref(),
            Some("CONTROL_PLANE_CACHE_PERSIST_FAILED")
        );
        assert_eq!(persist_fail.status.applied_revision, 0);
        assert!(ResourceRegistry::active()
            .unwrap()
            .resource("science.nisar.l.rslc.validated.v1")
            .is_none());
    }

    clear_test_baseline_override();
    reset_runtime_for_tests();
}
