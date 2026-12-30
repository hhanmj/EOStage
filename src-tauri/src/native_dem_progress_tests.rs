use super::*;
use insar_application_service::DemTransferEvent;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn product_owned_dem_reads_current_route_at_each_execution_start() {
    let root = std::env::temp_dir().join(format!(
        "insar-dem-proxy-policy-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let store_path = root.join("tasks.sqlite3");
    let payload = serde_json::json!({
        "proxy_policy": "product_owned",
        "proxy_enabled": false,
        "proxy_url": "",
    });
    let write_settings = |enabled: bool| {
        let settings = insar_application_service::ApplicationNetworkSettings {
            proxy_enabled: enabled,
            proxy_url: String::new(),
            cache_enabled: true,
            cache_dir: String::new(),
            cache_limit_mb: 1024,
            tianditu_token: String::new(),
            asf_ssl_verify: true,
            ..insar_application_service::ApplicationNetworkSettings::default()
        };
        std::fs::write(
            root.join("network-settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
    };

    write_settings(false);
    assert_eq!(
        super::current_dem_proxy_policy(Some(&store_path), &payload),
        Some(insar_core::ProxyPolicy::Direct)
    );
    write_settings(true);
    assert_eq!(
        super::current_dem_proxy_policy(Some(&store_path), &payload),
        Some(insar_core::ProxyPolicy::System)
    );

    let legacy = serde_json::json!({ "proxy_enabled": false, "proxy_url": "" });
    assert_eq!(
        super::current_dem_proxy_policy(Some(&store_path), &legacy),
        None
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn native_dem_http_body_reports_activity_before_raster_validation() {
    exercise_http_body(false);
}

#[test]
fn native_dem_http_body_stops_activity_on_truncated_response() {
    exercise_http_body(true);
}

#[test]
fn online_dem_vertical_datum_follows_dataset_truth_and_rejects_conflicts() {
    for dataset in ["COP30", "COP90"] {
        assert_eq!(
            native_dem_source_vertical_datum(&serde_json::json!({ "dataset": dataset })).unwrap(),
            "EGM2008"
        );
        assert_eq!(
            native_dem_source_vertical_datum(&serde_json::json!({
                "dataset": dataset,
                "source_vertical_datum": "auto"
            }))
            .unwrap(),
            "EGM2008"
        );
        assert!(native_dem_source_vertical_datum(&serde_json::json!({
            "dataset": dataset,
            "source_vertical_datum": "EGM96"
        }))
        .unwrap_err()
        .starts_with("NATIVE_GIS_VERTICAL_DATUM_MISMATCH:"));
    }
    assert_eq!(
        native_dem_source_vertical_datum(&serde_json::json!({ "dataset": "NASADEM" })).unwrap(),
        "EGM96"
    );
    assert_eq!(
        native_dem_source_vertical_datum(&serde_json::json!({
            "dataset": "SRTM_GL1_ELLIPSOIDAL"
        }))
        .unwrap(),
        "WGS84_ELLIPSOID"
    );
}

fn exercise_http_body(truncated: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (first_chunk_tx, first_chunk_rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buffer = [0; 4096];
        assert!(stream.read(&mut buffer).unwrap() > 0, "request must arrive");
        // Header-shaped fixture, deliberately not an accepted raster. The test
        // covers real HTTP body activity and stop-before-validation, not GIS acceptance.
        let declared_length = if truncated { 16 } else { 8 };
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {declared_length}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        stream.write_all(b"II*").unwrap();
        stream.flush().unwrap();
        first_chunk_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        stream.write_all(b"\0\0\0\0\0").unwrap();
    });
    let root = std::env::temp_dir().join(format!(
        "insar-dem-body-{}-{}",
        std::process::id(),
        address.port()
    ));
    std::fs::create_dir(&root).unwrap();
    let mut events = Vec::new();
    let result = download_native_dem_geotiff(
        &LazyNativeGisEngine::unavailable(),
        &reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
        None,
        &format!("http://{address}/fixture.tif"),
        &root.join("tile.tif"),
        NativeDemTransferPolicy {
            provider: "COPERNICUS_AWS",
            remaining_bytes: 1024,
        },
        &|| false,
        &mut |event| {
            if event == DemTransferEvent::BytesReceived(3) {
                let _ = first_chunk_tx.send(());
            }
            events.push(event);
        },
    );
    server.join().unwrap();
    assert!(
        result.is_err(),
        "the fixture must not count as an accepted raster"
    );
    assert_eq!(events.first(), Some(&DemTransferEvent::BodyStarted));
    assert_eq!(events.last(), Some(&DemTransferEvent::BodyStopped));
    assert!(events.contains(&DemTransferEvent::BytesReceived(3)));
    assert!(events.contains(&DemTransferEvent::BytesReceived(8)));
    assert!(!events.contains(&DemTransferEvent::BytesReceived(5)));
    if truncated {
        assert!(result
            .unwrap_err()
            .starts_with("NATIVE_DEM_NETWORK_FAILED:"));
    } else {
        assert!(result
            .unwrap_err()
            .starts_with("NATIVE_DEM_INVALID_RASTER:"));
    }
    assert!(!root.join("tile.tif").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn aws_pause_preserves_a_validated_part_and_resumes_with_range_and_if_range() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        first
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = [0; 4096];
        assert!(first.read(&mut request).unwrap() > 0);
        first
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nETag: \"fixture-v1\"\r\nConnection: close\r\n\r\nII*\0AAAA",
            )
            .unwrap();
        drop(first);

        let (mut second, _) = listener.accept().unwrap();
        second
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = [0; 4096];
        let count = second.read(&mut request).unwrap();
        let request = String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
        assert!(request.contains("range: bytes=8-"));
        assert!(request.contains("if-range: \"fixture-v1\""));
        second
            .write_all(
                b"HTTP/1.1 206 Partial Content\r\nContent-Length: 8\r\nContent-Range: bytes 8-15/16\r\nETag: \"fixture-v1\"\r\nConnection: close\r\n\r\nBBBBBBBB",
            )
            .unwrap();
    });
    let root = std::env::temp_dir().join(format!(
        "insar-dem-resume-{}-{}",
        std::process::id(),
        address.port()
    ));
    std::fs::create_dir(&root).unwrap();
    let destination = root.join("tile.tif");
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let paused = AtomicBool::new(false);
    let pause_start = std::time::Instant::now();
    let first = download_native_dem_geotiff(
        &LazyNativeGisEngine::unavailable(),
        &client,
        None,
        &format!("http://{address}/fixture.tif"),
        &destination,
        NativeDemTransferPolicy {
            provider: "COPERNICUS_AWS",
            remaining_bytes: 1024,
        },
        &|| paused.load(Ordering::Acquire),
        &mut |event| {
            if matches!(event, DemTransferEvent::BytesReceived(8)) {
                paused.store(true, Ordering::Release);
            }
        },
    );
    let pause_elapsed = pause_start.elapsed();
    assert!(first.unwrap_err().starts_with("NATIVE_DEM_INTERRUPTED:"));
    assert!(
        pause_elapsed < Duration::from_millis(500),
        "pause must abort in-flight DEM transfer within 500ms, took {pause_elapsed:?}"
    );
    let (task_id, item_id) = native_dem_direct_transfer_ids("COPERNICUS_AWS", None, &destination);
    let staging = insar_download::deterministic_staging_path_for(&destination, &task_id, &item_id);
    let part = insar_download::part_path(&staging);
    assert_eq!(std::fs::metadata(&part).unwrap().len(), 8);
    let part_meta = PathBuf::from(format!("{}.meta.json", part.display()));
    assert!(part_meta.is_file());

    paused.store(false, Ordering::Release);
    let resumed = download_native_dem_geotiff(
        &LazyNativeGisEngine::unavailable(),
        &client,
        None,
        &format!("http://{address}/fixture.tif"),
        &destination,
        NativeDemTransferPolicy {
            provider: "COPERNICUS_AWS",
            remaining_bytes: 1024,
        },
        &|| false,
        &mut |_| {},
    );
    assert!(
        resumed
            .unwrap_err()
            .starts_with("NATIVE_DEM_INVALID_RASTER:"),
        "synthetic truncated TIFF must fail structural validation even without native GIS"
    );
    assert!(!destination.exists());
    assert!(!staging.exists());
    assert!(!part.exists());
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn opentopography_pause_discards_non_resumable_partial_response() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4096];
        assert!(stream.read(&mut request).unwrap() > 0);
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\nII*\0AAAA",
            )
            .unwrap();
    });
    let root = std::env::temp_dir().join(format!(
        "insar-dem-opentopo-pause-{}-{}",
        std::process::id(),
        address.port()
    ));
    std::fs::create_dir(&root).unwrap();
    let destination = root.join("tile.tif");
    let paused = AtomicBool::new(false);
    let result = download_native_dem_geotiff(
        &LazyNativeGisEngine::unavailable(),
        &reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
        None,
        &format!("http://{address}/fixture.tif"),
        &destination,
        NativeDemTransferPolicy {
            provider: "OPENTOPOGRAPHY",
            remaining_bytes: 1024,
        },
        &|| paused.load(Ordering::Acquire),
        &mut |event| {
            if matches!(event, DemTransferEvent::BytesReceived(8)) {
                paused.store(true, Ordering::Release);
            }
        },
    );
    assert!(result.unwrap_err().starts_with("NATIVE_DEM_INTERRUPTED:"));
    assert!(!destination
        .with_file_name(".tile.tif.download.part")
        .exists());
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(root);
}

fn build_valid_geotiff_fixture(width: u32, height: u32) -> Vec<u8> {
    let pixel_bytes = (width as usize) * (height as usize) * 2;
    let ifd_offset: u32 = 8;
    let entry_count: u16 = 11;
    let extra_start: u32 = ifd_offset + 2 + u32::from(entry_count) * 12 + 4;
    let scale_offset = extra_start;
    let tiepoint_offset = scale_offset + 3 * 8;
    let geokey_offset = tiepoint_offset + 6 * 8;
    let pixel_offset = geokey_offset + 12 * 2;

    let mut out = Vec::with_capacity(pixel_offset as usize + pixel_bytes);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&ifd_offset.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());

    let push_entry = |buf: &mut Vec<u8>, tag: u16, ty: u16, count: u32, value: u32| {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&ty.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&value.to_le_bytes());
    };
    push_entry(&mut out, 256, 4, 1, width);
    push_entry(&mut out, 257, 4, 1, height);
    push_entry(&mut out, 258, 3, 1, 16);
    push_entry(&mut out, 259, 3, 1, 1);
    push_entry(&mut out, 273, 4, 1, pixel_offset);
    push_entry(&mut out, 277, 3, 1, 1);
    push_entry(&mut out, 278, 4, 1, height);
    push_entry(&mut out, 279, 4, 1, pixel_bytes as u32);
    push_entry(&mut out, 33550, 12, 3, scale_offset);
    push_entry(&mut out, 33922, 12, 6, tiepoint_offset);
    push_entry(&mut out, 34735, 3, 12, geokey_offset);
    out.extend_from_slice(&0u32.to_le_bytes());

    for val in [1.0_f64 / 3600.0, 1.0_f64 / 3600.0, 0.0_f64] {
        out.extend_from_slice(&val.to_le_bytes());
    }
    for val in [0.0_f64, 0.0, 0.0, 100.0, 31.0, 0.0] {
        out.extend_from_slice(&val.to_le_bytes());
    }
    let geokeys: [u16; 12] = [1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326];
    for key in geokeys {
        out.extend_from_slice(&key.to_le_bytes());
    }
    debug_assert_eq!(out.len(), pixel_offset as usize);
    for idx in 0..((width as usize) * (height as usize)) {
        let sample = ((idx.wrapping_mul(37) ^ (idx >> 5)) & 0x1FFF) as u16 + 100;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn sha256_hex_bytes(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn parse_http_range_header(req_text: &str, total: usize) -> Option<(usize, usize)> {
    for line in req_text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("range: bytes=") {
            let (s, e) = rest.trim().split_once('-')?;
            let start = s.parse::<usize>().ok()?;
            let end = if e.is_empty() {
                total.checked_sub(1)?
            } else {
                e.parse::<usize>().ok()?.min(total.checked_sub(1)?)
            };
            if start <= end && start < total {
                return Some((start, end));
            }
        }
    }
    None
}

fn test_url(scheme: &str, host: &str, path: &str) -> reqwest::Url {
    reqwest::Url::parse(&format!("{scheme}://{host}{path}")).unwrap()
}

#[test]
fn synthetic_geotiff_fixtures_pass_raw_structure_validation() {
    let root = std::env::temp_dir().join(format!("insar-dem-fixture-valid-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    for (name, w, h) in [("small.tif", 64, 64), ("bench.tif", 2048, 1152)] {
        let bytes = build_valid_geotiff_fixture(w, h);
        let path = root.join(name);
        std::fs::write(&path, &bytes).unwrap();
        validate_native_dem_geotiff_file(&LazyNativeGisEngine::unavailable(), &path)
            .unwrap_or_else(|e| panic!("fixture {name} failed validation: {e}"));
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn map_native_dem_direct_transfer_error_preserves_provider_error_codes() {
    let make_err = |code: &str, reason: &str, status: Option<u16>, paused: bool| {
        insar_download::DirectTransferError {
            code: code.to_owned(),
            reason_zh: reason.to_owned(),
            retryable: false,
            cancelled: false,
            paused,
            http_status: status,
            bytes_written: 0,
        }
    };
    assert!(map_native_dem_direct_transfer_error(
        "COPERNICUS_AWS",
        make_err("PAUSED", "paused", None, true)
    )
    .starts_with("NATIVE_DEM_INTERRUPTED:"));
    assert_eq!(
        map_native_dem_direct_transfer_error(
            "COPERNICUS_AWS",
            make_err(
                "VALIDATION_FAILED",
                "NATIVE_DEM_INVALID_RASTER: bad tiff",
                None,
                false
            )
        ),
        "NATIVE_DEM_INVALID_RASTER: bad tiff"
    );
    assert!(map_native_dem_direct_transfer_error(
        "COPERNICUS_AWS",
        make_err("PAYLOAD_TOO_LARGE", "too large", None, false)
    )
    .starts_with("NATIVE_DEM_SIZE_LIMIT:"));
    assert!(map_native_dem_direct_transfer_error(
        "NISAR_DEM_ASF",
        make_err("HTTP_401", "unauthorized", Some(401), false)
    )
    .starts_with("NATIVE_DEM_CREDENTIAL_REQUIRED:"));
    assert!(map_native_dem_direct_transfer_error(
        "FABDEM_PUBLIC",
        make_err("HTTP_404", "not found", Some(404), false)
    )
    .starts_with("NATIVE_DEM_TILE_NOT_FOUND_404:"));
    assert!(map_native_dem_direct_transfer_error(
        "GEM15_PUBLIC",
        make_err("HTTP_404", "not found", Some(404), false)
    )
    .starts_with("NATIVE_DEM_TILE_NOT_FOUND_404:"));
    assert!(map_native_dem_direct_transfer_error(
        "NISAR_DEM_ASF",
        make_err("HTTP_404", "not found", Some(404), false)
    )
    .starts_with("NATIVE_DEM_PROVIDER_FAILED:"));
    assert!(map_native_dem_direct_transfer_error(
        "COPERNICUS_AWS",
        make_err("SSRF_REJECTED_URL", "blocked", None, false)
    )
    .starts_with("NATIVE_DEM_PROVIDER_FAILED:"));
    assert!(map_native_dem_direct_transfer_error(
        "COPERNICUS_AWS",
        make_err("PROMOTE_FAILED", "io error", None, false)
    )
    .starts_with("NATIVE_DEM_OUTPUT_UNAVAILABLE:"));
    assert!(map_native_dem_direct_transfer_error(
        "COPERNICUS_AWS",
        make_err("NETWORK_IO", "connection reset", None, false)
    )
    .starts_with("NATIVE_DEM_NETWORK_FAILED:"));
}

#[test]
fn accelerated_dem_providers_map_to_expected_profiles_and_allowlists() {
    for provider in [
        "COPERNICUS_AWS",
        "NISAR_DEM_ASF",
        "FABDEM_PUBLIC",
        "GEM15_PUBLIC",
    ] {
        assert!(native_dem_uses_direct_transfer(provider));
        assert!(native_dem_domain_profile(provider).is_some());
    }
    for provider in ["OPENTOPOGRAPHY", "EARTHDATA", "LPDAAC", "ASF"] {
        assert!(!native_dem_uses_direct_transfer(provider));
        assert!(native_dem_domain_profile(provider).is_none());
    }

    assert_eq!(
        native_dem_domain_profile("COPERNICUS_AWS"),
        Some(insar_download::DomainProfile::AwsOpenData)
    );
    assert_eq!(
        native_dem_domain_profile("NISAR_DEM_ASF"),
        Some(insar_download::DomainProfile::AsfEarthdata)
    );
    assert_eq!(
        native_dem_domain_profile("FABDEM_PUBLIC"),
        Some(insar_download::DomainProfile::FabdemPublic)
    );
    assert_eq!(
        native_dem_domain_profile("GEM15_PUBLIC"),
        Some(insar_download::DomainProfile::Gem15Gcs)
    );

    // COPERNICUS_AWS: Hop-0 restricted to official S3 buckets; redirect allows amazonaws.com.
    assert!(native_dem_hop0_url_allowed(
        "COPERNICUS_AWS",
        &test_url(
            "https",
            "copernicus-dem-30m.s3.eu-central-1.amazonaws.com",
            "/tile.tif"
        )
    ));
    assert!(native_dem_hop0_url_allowed(
        "COPERNICUS_AWS",
        &test_url(
            "https",
            "copernicus-dem-90m.s3.eu-central-1.amazonaws.com",
            "/tile.tif"
        )
    ));
    assert!(!native_dem_hop0_url_allowed(
        "COPERNICUS_AWS",
        &test_url(
            "http",
            "copernicus-dem-30m.s3.eu-central-1.amazonaws.com",
            "/tile.tif"
        )
    ));
    assert!(!native_dem_hop0_url_allowed(
        "COPERNICUS_AWS",
        &test_url("https", "untrusted-bucket.s3.amazonaws.com", "/tile.tif")
    ));
    assert!(native_dem_redirect_url_allowed(
        "COPERNICUS_AWS",
        &test_url(
            "https",
            "s3.eu-central-1.amazonaws.com",
            "/copernicus-dem-30m/tile.tif"
        )
    ));
    assert!(!native_dem_redirect_url_allowed(
        "COPERNICUS_AWS",
        &test_url("https", "untrusted.example.test", "/tile.tif")
    ));

    // NISAR_DEM_ASF: Hop-0 restricted to nisar.asf.earthdatacloud.nasa.gov; redirects allow EDL/CDN.
    assert!(native_dem_hop0_url_allowed(
        "NISAR_DEM_ASF",
        &test_url("https", "nisar.asf.earthdatacloud.nasa.gov", "/tile.tif")
    ));
    assert!(!native_dem_hop0_url_allowed(
        "NISAR_DEM_ASF",
        &test_url("https", "d1234.cloudfront.net", "/tile.tif")
    ));
    assert!(native_dem_redirect_url_allowed(
        "NISAR_DEM_ASF",
        &test_url("https", "urs.earthdata.nasa.gov", "/oauth/authorize")
    ));
    assert!(native_dem_redirect_url_allowed(
        "NISAR_DEM_ASF",
        &test_url("https", "d1234.cloudfront.net", "/tile.tif")
    ));
    assert!(!native_dem_redirect_url_allowed(
        "NISAR_DEM_ASF",
        &test_url("https", "untrusted.example.test", "/tile.tif")
    ));

    // FABDEM_PUBLIC: Hop-0 huggingface.co; redirects allow hf.co / xethub / cloudfront / s3.
    assert!(native_dem_hop0_url_allowed(
        "FABDEM_PUBLIC",
        &test_url(
            "https",
            "huggingface.co",
            "/buckets/links-ads/fabdem/resolve/tiles/a.tif"
        )
    ));
    assert!(!native_dem_hop0_url_allowed(
        "FABDEM_PUBLIC",
        &test_url("https", "cas-bridge.xethub.hf.co", "/obj")
    ));
    assert!(native_dem_redirect_url_allowed(
        "FABDEM_PUBLIC",
        &test_url("https", "cas-bridge.xethub.hf.co", "/obj")
    ));
    assert!(!native_dem_redirect_url_allowed(
        "FABDEM_PUBLIC",
        &test_url("https", "untrusted.example.test", "/obj")
    ));

    // GEM15_PUBLIC: Hop-0 storage.googleapis.com; redirects allow googleusercontent.com.
    assert!(native_dem_hop0_url_allowed(
        "GEM15_PUBLIC",
        &test_url(
            "https",
            "storage.googleapis.com",
            "/climate-and-sustainability/gem-15/a.tif"
        )
    ));
    assert!(!native_dem_hop0_url_allowed(
        "GEM15_PUBLIC",
        &test_url("https", "storage.googleusercontent.com", "/a.tif")
    ));
    let gem15_hop0 = test_url(
        "https",
        "storage.googleapis.com",
        "/climate-and-sustainability/gem-15/a.tif",
    );
    let gem15_gcs_redirect = test_url("https", "storage.googleusercontent.com", "/a.tif");
    let gem15_evil_redirect = test_url("https", "evil.googleusercontent.com", "/a.tif");
    assert!(insar_download::default_redirect_target_allowed(
        &gem15_hop0,
        &gem15_gcs_redirect
    ));
    assert!(native_dem_redirect_url_allowed(
        "GEM15_PUBLIC",
        &gem15_gcs_redirect
    ));
    assert!(!insar_download::default_redirect_target_allowed(
        &gem15_hop0,
        &gem15_evil_redirect
    ));
    assert!(!native_dem_redirect_url_allowed(
        "GEM15_PUBLIC",
        &gem15_evil_redirect
    ));
    assert!(!native_dem_redirect_url_allowed(
        "GEM15_PUBLIC",
        &test_url("https", "untrusted.example.test", "/a.tif")
    ));
}

#[test]
fn resolve_effective_dem_proxy_policy_handles_channels_and_legacy_modes() {
    assert_eq!(
        resolve_dem_channel_from_payload(&serde_json::json!({ "provider": "COPERNICUS_AWS" })),
        insar_core::NetworkSourceChannel::Dem
    );
    assert_eq!(
        resolve_dem_channel_from_payload(&serde_json::json!({ "provider": "NISAR_DEM_ASF" })),
        insar_core::NetworkSourceChannel::Earthdata
    );
    assert_eq!(
        resolve_dem_channel_from_payload(&serde_json::json!({ "provider": "FABDEM_PUBLIC" })),
        insar_core::NetworkSourceChannel::PublicData
    );
    assert_eq!(
        resolve_dem_channel_from_payload(&serde_json::json!({ "provider": "GEM15_PUBLIC" })),
        insar_core::NetworkSourceChannel::Gee
    );

    assert_eq!(
        resolve_effective_dem_proxy_policy(
            None,
            &serde_json::json!({ "proxy_enabled": false, "proxy_url": "" })
        )
        .unwrap(),
        insar_core::ProxyPolicy::Direct
    );
    assert_eq!(
        resolve_effective_dem_proxy_policy(
            None,
            &serde_json::json!({ "proxy_enabled": true, "proxy_url": "" })
        )
        .unwrap(),
        insar_core::ProxyPolicy::System
    );
    let proxy_addr = format!("http://{}:7890", "127.0.0.1");
    let manual = resolve_effective_dem_proxy_policy(
        None,
        &serde_json::json!({ "proxy_enabled": true, "proxy_url": proxy_addr }),
    )
    .unwrap();
    assert!(matches!(manual, insar_core::ProxyPolicy::Manual(_)));

    let invalid = resolve_effective_dem_proxy_policy(
        None,
        &serde_json::json!({ "proxy_enabled": true, "proxy_url": "not-a-valid-proxy-url" }),
    );
    assert!(invalid
        .unwrap_err()
        .starts_with("NATIVE_DEM_PROXY_INVALID:"));
}

#[test]
fn accelerated_dem_range_unsupported_200_falls_back_cleanly_with_sha256_parity() {
    let fixture = std::sync::Arc::new(build_valid_geotiff_fixture(64, 64));
    let expected_sha = sha256_hex_bytes(&fixture);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let body = fixture.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut req_buf = [0_u8; 4096];
        assert!(stream.read(&mut req_buf).unwrap() > 0);
        // Deliberately ignore Range header and return HTTP 200 without Accept-Ranges.
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
        stream.flush().unwrap();
    });

    let root = std::env::temp_dir().join(format!(
        "insar-dem-200-fallback-{}-{}",
        std::process::id(),
        address.port()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let destination = root.join("tile-200.tif");
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let mut events = Vec::new();
    let bytes = download_native_dem_geotiff(
        &LazyNativeGisEngine::unavailable(),
        &client,
        None,
        &format!("http://{address}/tile.tif"),
        &destination,
        NativeDemTransferPolicy {
            provider: "COPERNICUS_AWS",
            remaining_bytes: 16 * 1024 * 1024,
        },
        &|| false,
        &mut |ev| events.push(ev),
    )
    .expect("HTTP 200 fallback must succeed cleanly");

    server.join().unwrap();
    assert_eq!(bytes, fixture.len() as u64);
    assert_eq!(events.first(), Some(&DemTransferEvent::BodyStarted));
    assert_eq!(events.last(), Some(&DemTransferEvent::BodyStopped));
    let actual_bytes = std::fs::read(&destination).unwrap();
    assert_eq!(sha256_hex_bytes(&actual_bytes), expected_sha);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn accelerated_dem_high_rtt_loopback_ab_benchmark_achieves_4x_speedup_and_sha256_parity() {
    // 2048 x 2048 x 2 bytes ~= 8 MiB valid uncompressed GeoTIFF (> 2 MiB segment threshold).
    let fixture = std::sync::Arc::new(build_valid_geotiff_fixture(2048, 2048));
    assert!(
        fixture.len() as u64 > NATIVE_DEM_SEGMENT_THRESHOLD_BYTES,
        "fixture must exceed 2 MiB segmented threshold"
    );
    let expected_sha = sha256_hex_bytes(&fixture);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_server = stop.clone();
    let data_server = fixture.clone();

    let server_handle = std::thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_server.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = data_server.clone();
                    workers.push(std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let mut buf = [0_u8; 4096];
                        let n = match stream.read(&mut buf) {
                            Ok(n) if n > 0 => n,
                            _ => return,
                        };
                        let req_text = String::from_utf8_lossy(&buf[..n]);
                        let total = payload.len();
                        let (status_line, start, end) =
                            if let Some((s, e)) = parse_http_range_header(&req_text, total) {
                                ("HTTP/1.1 206 Partial Content", s, e)
                            } else {
                                ("HTTP/1.1 200 OK", 0, total - 1)
                            };
                        let slice = &payload[start..=end];
                        let mut headers = format!(
                            "{status_line}\r\nAccept-Ranges: bytes\r\nETag: \"cog-bench-v1\"\r\nContent-Length: {}\r\nConnection: close\r\n",
                            slice.len()
                        );
                        if status_line.contains("206") {
                            headers.push_str(&format!(
                                "Content-Range: bytes {start}-{end}/{total}\r\n"
                            ));
                        }
                        headers.push_str("\r\n");
                        if stream.write_all(headers.as_bytes()).is_err() {
                            return;
                        }
                        // Simulate high-RTT per-chunk pacing (256 KiB chunks, 75 ms each).
                        // A single-stream 8 MiB transfer takes ~32 * 75ms ~= 2400ms;
                        // 8 concurrent Range segments complete in ~4 * 75ms ~= 300ms plus
                        // shared local disk write, fsync, and GeoTIFF validation (~5x-7x speedup).
                        const CHUNK_SIZE: usize = 256 * 1024;
                        let is_probe = slice.len() <= 1;
                        for chunk in slice.chunks(CHUNK_SIZE) {
                            if !is_probe {
                                std::thread::sleep(Duration::from_millis(75));
                            }
                            if stream.write_all(chunk).is_err() {
                                return;
                            }
                        }
                        let _ = stream.flush();
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let url = format!("http://{address}/copernicus-tile.tif");
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();

    let root = std::env::temp_dir().join(format!(
        "insar-dem-bench-{}-{}",
        std::process::id(),
        address.port()
    ));
    std::fs::create_dir_all(&root).unwrap();

    // Baseline A: apples-to-apples single-stream HTTP GET + disk write + fsync + GeoTIFF validation.
    let baseline_dest = root.join("baseline-tile.tif");
    let baseline_start = std::time::Instant::now();
    let mut baseline_resp = client.get(&url).send().unwrap();
    let mut baseline_file = std::fs::File::create(&baseline_dest).unwrap();
    let baseline_written = std::io::copy(&mut baseline_resp, &mut baseline_file).unwrap();
    baseline_file.sync_all().unwrap();
    drop(baseline_file);
    validate_raw_geotiff_structure(&baseline_dest)
        .expect("baseline DEM must pass raw GeoTIFF validation");
    let baseline_elapsed = baseline_start.elapsed();
    assert_eq!(baseline_written, fixture.len() as u64);
    let baseline_bytes = std::fs::read(&baseline_dest).unwrap();
    assert_eq!(sha256_hex_bytes(&baseline_bytes), expected_sha);

    // Accelerated B: DirectTransferFacade multi-segment Range path via COPERNICUS_AWS.
    let destination = root.join("copernicus-tile.tif");
    let mut events = Vec::new();
    let accel_start = std::time::Instant::now();
    let written = download_native_dem_geotiff(
        &LazyNativeGisEngine::unavailable(),
        &client,
        None,
        &url,
        &destination,
        NativeDemTransferPolicy {
            provider: "COPERNICUS_AWS",
            remaining_bytes: 64 * 1024 * 1024,
        },
        &|| false,
        &mut |ev| events.push(ev),
    )
    .expect("accelerated DEM download must succeed");
    let accel_elapsed = accel_start.elapsed();

    stop.store(true, Ordering::Release);
    server_handle.join().unwrap();

    assert_eq!(written, fixture.len() as u64);
    assert_eq!(events.first(), Some(&DemTransferEvent::BodyStarted));
    assert_eq!(events.last(), Some(&DemTransferEvent::BodyStopped));
    assert!(events
        .iter()
        .any(|ev| matches!(ev, DemTransferEvent::BytesReceived(n) if *n > 0)));
    let actual = std::fs::read(&destination).unwrap();
    assert_eq!(sha256_hex_bytes(&actual), expected_sha);

    let speedup = baseline_elapsed.as_secs_f64() / accel_elapsed.as_secs_f64().max(0.001);
    assert!(
        speedup >= 4.0,
        "expected >= 4.0x speedup over single-stream baseline (baseline={baseline_elapsed:?}, accel={accel_elapsed:?}, speedup={speedup:.2}x)"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn multitile_dem_concurrent_pipeline_avoids_inter_tile_body_stopped_and_preserves_order() {
    use std::sync::atomic::AtomicUsize;

    let fixture = std::sync::Arc::new(build_valid_geotiff_fixture(128, 128));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_server = stop.clone();
    let data_server = fixture.clone();
    let in_flight = std::sync::Arc::new(AtomicUsize::new(0));
    let max_in_flight = std::sync::Arc::new(AtomicUsize::new(0));
    let in_flight_srv = in_flight.clone();
    let max_in_flight_srv = max_in_flight.clone();

    let server_handle = std::thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_server.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = data_server.clone();
                    let active = in_flight_srv.clone();
                    let peak = max_in_flight_srv.clone();
                    workers.push(std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let mut buf = [0_u8; 4096];
                        let n = match stream.read(&mut buf) {
                            Ok(n) if n > 0 => n,
                            _ => return,
                        };
                        let req_text = String::from_utf8_lossy(&buf[..n]);
                        let path = req_text
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("");

                        let current = active.fetch_add(1, Ordering::AcqRel) + 1;
                        peak.fetch_max(current, Ordering::AcqRel);

                        if path.contains("/w11s20/") {
                            std::thread::sleep(Duration::from_millis(30));
                            let _ = stream.write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                            let _ = stream.flush();
                            active.fetch_sub(1, Ordering::AcqRel);
                            return;
                        }

                        // Deliberately make the first tile (w10s20) slowest so it finishes last,
                        // proving deterministic output tile ordering despite out-of-order completion.
                        let delay_ms = if path.contains("/w10s20/") {
                            180
                        } else if path.contains("/w10s21/") {
                            60
                        } else {
                            40
                        };
                        let total = payload.len();
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        if stream.write_all(header.as_bytes()).is_ok() {
                            let half = total / 2;
                            let _ = stream.write_all(&payload[..half]);
                            let _ = stream.flush();
                            std::thread::sleep(Duration::from_millis(delay_ms));
                            let _ = stream.write_all(&payload[half..]);
                            let _ = stream.flush();
                        }
                        active.fetch_sub(1, Ordering::AcqRel);
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let root = std::env::temp_dir().join(format!(
        "insar-dem-multitile-pipeline-{}-{}",
        std::process::id(),
        addr.port()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let raw_path = root.join("gem15_multitile.tif");

    let mut events = Vec::new();
    let result = super::native_dem_download_with_progress(
        &LazyNativeGisEngine::unavailable(),
        None,
        &serde_json::json!({
            "output_root": root,
            "input_path": raw_path,
            "dataset": "GEM15_DTM",
            "provider": "GEM15_PUBLIC",
            "bbox": { "west": 10.1, "south": 20.1, "east": 11.9, "north": 21.9 },
            "test_gem15_base_url": format!("http://{addr}"),
        }),
        &|| false,
        &mut |ev| events.push(ev),
    )
    .expect("concurrent multi-tile GEM-15 download must succeed");

    stop.store(true, Ordering::Release);
    server_handle.join().unwrap();

    assert!(
        max_in_flight.load(Ordering::Acquire) >= 2,
        "expected >= 2 concurrent tile transfers in flight, observed {}",
        max_in_flight.load(Ordering::Acquire)
    );
    assert_eq!(events.first(), Some(&DemTransferEvent::BodyStarted));
    assert_eq!(
        events.last(),
        Some(&DemTransferEvent::TransferPhaseFinished),
        "raw-only multi-tile pipeline must finish with TransferPhaseFinished after BodyStopped"
    );
    assert_eq!(
        events.get(events.len().saturating_sub(2)),
        Some(&DemTransferEvent::BodyStopped),
        "BodyStopped must immediately precede TransferPhaseFinished"
    );
    let body_started_count = events
        .iter()
        .filter(|ev| matches!(ev, DemTransferEvent::BodyStarted))
        .count();
    let body_stopped_count = events
        .iter()
        .filter(|ev| matches!(ev, DemTransferEvent::BodyStopped))
        .count();
    let transfer_finished_count = events
        .iter()
        .filter(|ev| matches!(ev, DemTransferEvent::TransferPhaseFinished))
        .count();
    assert_eq!(
        body_started_count, 1,
        "multi-tile pipeline must emit BodyStarted exactly once"
    );
    assert_eq!(
        body_stopped_count, 1,
        "multi-tile pipeline must not emit intermediate BodyStopped stalls between tiles"
    );
    assert_eq!(
        transfer_finished_count, 1,
        "raw-only multi-tile pipeline must emit TransferPhaseFinished exactly once"
    );
    assert!(
        !events.contains(&DemTransferEvent::PostProcessingStarted),
        "raw-only multi-tile pipeline must not emit PostProcessingStarted"
    );

    let mut prev_bytes = 0_u64;
    for ev in &events {
        if let DemTransferEvent::BytesReceived(n) = *ev {
            assert!(
                n > prev_bytes,
                "cumulative BytesReceived must be strictly increasing"
            );
            prev_bytes = n;
        }
    }
    assert_eq!(prev_bytes, (fixture.len() as u64) * 3);

    assert_eq!(result["preparation"]["tile_count"], 3);
    let tile_paths: Vec<String> = result["preparation"]["tile_paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(tile_paths.len(), 3);
    assert!(
        tile_paths[0].contains("w10_s20"),
        "first tile must be w10_s20, got {}",
        tile_paths[0]
    );
    assert!(
        tile_paths[1].contains("w10_s21"),
        "second tile must be w10_s21, got {}",
        tile_paths[1]
    );
    assert!(
        tile_paths[2].contains("w11_s21"),
        "third tile must be w11_s21, got {}",
        tile_paths[2]
    );
    let source_root = raw_path.with_file_name(format!(
        ".{}.source-tiles",
        raw_path.file_name().unwrap().to_str().unwrap()
    ));
    assert!(
        !source_root.exists(),
        "source_root must be cleanly removed after promotion with no .sha256 sidecars blocking rmdir: {}",
        source_root.display()
    );
    for entry in std::fs::read_dir(&root).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.contains(".eostage-stage") && !name.ends_with(".sha256"),
            "unexpected staging or sha256 residue left in output dir: {name}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn native_dem_direct_transfer_ids_threads_task_id_to_isolate_staging_paths() {
    let dest = PathBuf::from("/tmp/dem-out/tile_a.tif");
    let (t1, i1) = native_dem_direct_transfer_ids("COPERNICUS_AWS", Some("task-alpha"), &dest);
    let (t2, i2) = native_dem_direct_transfer_ids("COPERNICUS_AWS", Some("task-beta"), &dest);
    let (t_default, i_default) = native_dem_direct_transfer_ids("COPERNICUS_AWS", None, &dest);
    let (t_blank, _) = native_dem_direct_transfer_ids("COPERNICUS_AWS", Some("   "), &dest);
    assert_eq!(t1, "task-alpha");
    assert_eq!(t2, "task-beta");
    assert_eq!(t_default, "native-dem-copernicus_aws");
    assert_eq!(t_blank, "native-dem-copernicus_aws");
    assert_eq!(i1, "tile_a.tif");
    assert_eq!(i2, "tile_a.tif");
    assert_eq!(i_default, "tile_a.tif");
    let s1 = insar_download::deterministic_staging_path_for(&dest, &t1, &i1);
    let s2 = insar_download::deterministic_staging_path_for(&dest, &t2, &i2);
    assert_ne!(
        s1, s2,
        "concurrent DEM tasks targeting the same directory must get distinct staging paths"
    );
}

#[test]
fn multitile_dem_size_limit_abort_enforces_concurrent_budget_and_cleans_all_residue() {
    // Each tile is ~33 KiB (valid GeoTIFF), well under the 60 KiB cap individually,
    // but 3 concurrent tiles total ~99 KiB > 60 KiB and must abort atomically with zero residue.
    let fixture = std::sync::Arc::new(build_valid_geotiff_fixture(128, 128));
    let tile_len = fixture.len() as u64;
    let cap = tile_len + (tile_len / 2);
    assert!(tile_len < cap && tile_len * 2 > cap);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_server = stop.clone();
    let data_server = fixture.clone();

    let server_handle = std::thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_server.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = data_server.clone();
                    workers.push(std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut buf = [0_u8; 4096];
                        let Ok(n) = stream.read(&mut buf) else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        let total = payload.len();
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nETag: \"sz-lim-v1\"\r\nConnection: close\r\n\r\n"
                        );
                        if stream.write_all(header.as_bytes()).is_ok() {
                            for chunk in payload.chunks(4096) {
                                if stream.write_all(chunk).is_err() {
                                    break;
                                }
                                let _ = stream.flush();
                                std::thread::sleep(Duration::from_millis(15));
                            }
                        }
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let root = std::env::temp_dir().join(format!(
        "insar-dem-size-limit-clean-{}-{}",
        std::process::id(),
        addr.port()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let source_root = root.join(".dem.source-tiles");
    std::fs::create_dir_all(&source_root).unwrap();

    let sources = vec![
        NativeDemDownloadSource {
            id: "tile_0".to_owned(),
            url: format!("http://{addr}/tile_0.tif"),
        },
        NativeDemDownloadSource {
            id: "tile_1".to_owned(),
            url: format!("http://{addr}/tile_1.tif"),
        },
        NativeDemDownloadSource {
            id: "tile_2".to_owned(),
            url: format!("http://{addr}/tile_2.tif"),
        },
    ];

    let err = download_native_dem_tiles_concurrent_with_limit(
        &LazyNativeGisEngine::unavailable(),
        insar_core::ProxyPolicy::Direct,
        None,
        "COPERNICUS_AWS",
        Some("task-size-limit"),
        &sources,
        &source_root,
        cap,
        &|| false,
        &mut |_| {},
    )
    .expect_err("concurrent tiles exceeding cap must abort with NATIVE_DEM_SIZE_LIMIT");

    stop.store(true, Ordering::Release);
    server_handle.join().unwrap();

    assert!(
        err.starts_with("NATIVE_DEM_SIZE_LIMIT:"),
        "expected NATIVE_DEM_SIZE_LIMIT error, got: {err}"
    );
    if source_root.exists() {
        let leftovers: Vec<String> = std::fs::read_dir(&source_root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            leftovers.is_empty(),
            "size-limit abort must leave zero .part / .sha256 / staging residue, found: {leftovers:?}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn multitile_dem_retry_restart_from_zero_does_not_trip_size_limit() {
    use std::sync::atomic::AtomicUsize;

    // Two valid GeoTIFF tiles (~33 KiB each). The retained total (2 * tile_len)
    // fits comfortably below `cap`, while `tile_1` is truncated at 75% without a
    // strong ETag and restarts from byte 0 so cumulative network traffic
    // (`tile_len + truncated_len + tile_len`) exceeds `cap`.
    let fixture = std::sync::Arc::new(build_valid_geotiff_fixture(128, 128));
    let expected_sha = sha256_hex_bytes(&fixture);
    let tile_len = fixture.len() as u64;
    let truncated_len = (fixture.len() * 3) / 4;
    let cap = tile_len * 2 + 4096;
    assert!(tile_len * 2 < cap);
    assert!(tile_len * 2 + (truncated_len as u64) > cap);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_server = stop.clone();
    let data_server = fixture.clone();
    let tile_1_attempts = std::sync::Arc::new(AtomicUsize::new(0));
    let tile_1_attempts_srv = tile_1_attempts.clone();
    let tile_1_restarted_from_zero = std::sync::Arc::new(AtomicBool::new(false));
    let tile_1_restarted_srv = tile_1_restarted_from_zero.clone();

    let server_handle = std::thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_server.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = data_server.clone();
                    let attempts = tile_1_attempts_srv.clone();
                    let restarted = tile_1_restarted_srv.clone();
                    workers.push(std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let mut buf = [0_u8; 4096];
                        let Ok(n) = stream.read(&mut buf) else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        let req_text = String::from_utf8_lossy(&buf[..n]);
                        let path = req_text
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("");
                        let total = payload.len();

                        if path.contains("/tile_1.tif") {
                            let attempt = attempts.fetch_add(1, Ordering::AcqRel) + 1;
                            if attempt == 1 {
                                // Truncate mid-body without ETag so strict_part_context
                                // discards the partial attempt and restarts from byte 0.
                                // Pause >200ms before the final byte so DirectTransferFacade's
                                // progress throttle deterministically flushes attempt 1 bytes.
                                let header = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                                );
                                if stream.write_all(header.as_bytes()).is_ok() {
                                    let _ = stream.write_all(&payload[..truncated_len - 1]);
                                    let _ = stream.flush();
                                    std::thread::sleep(Duration::from_millis(220));
                                    let _ = stream
                                        .write_all(&payload[truncated_len - 1..truncated_len]);
                                    let _ = stream.flush();
                                }
                                return;
                            }
                            let range_value = req_text.lines().find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.trim()
                                    .eq_ignore_ascii_case("range")
                                    .then(|| value.trim().to_ascii_lowercase())
                            });
                            // A clean restart from byte 0 sends either no Range header or the
                            // initial `bytes=0-0` unknown-size discovery probe, never a non-zero
                            // resume offset.
                            if matches!(range_value.as_deref(), None | Some("bytes=0-0")) {
                                restarted.store(true, Ordering::Release);
                            }
                        }

                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        if stream.write_all(header.as_bytes()).is_ok() {
                            let _ = stream.write_all(&payload);
                            let _ = stream.flush();
                        }
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let root = std::env::temp_dir().join(format!(
        "insar-dem-retry-budget-{}-{}",
        std::process::id(),
        addr.port()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let source_root = root.join(".dem.source-tiles");
    std::fs::create_dir_all(&source_root).unwrap();

    let sources = vec![
        NativeDemDownloadSource {
            id: "tile_0".to_owned(),
            url: format!("http://{addr}/tile_0.tif"),
        },
        NativeDemDownloadSource {
            id: "tile_1".to_owned(),
            url: format!("http://{addr}/tile_1.tif"),
        },
    ];

    let mut events = Vec::new();
    let paths = download_native_dem_tiles_concurrent_with_limit(
        &LazyNativeGisEngine::unavailable(),
        insar_core::ProxyPolicy::Direct,
        None,
        "COPERNICUS_AWS",
        Some("task-retry-budget"),
        &sources,
        &source_root,
        cap,
        &|| false,
        &mut |ev| events.push(ev),
    )
    .expect("restarted tile whose retained size fits below cap must succeed");

    stop.store(true, Ordering::Release);
    server_handle.join().unwrap();

    assert_eq!(
        tile_1_attempts.load(Ordering::Acquire),
        2,
        "tile_1 must perform exactly 2 attempts (1 truncated + 1 fresh restart)"
    );
    assert!(
        tile_1_restarted_from_zero.load(Ordering::Acquire),
        "tile_1 retry without strong ETag must restart cleanly from byte 0"
    );
    assert_eq!(paths.len(), 2);
    for path in &paths {
        assert!(path.is_file(), "completed tile must remain intact on disk");
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(sha256_hex_bytes(&bytes), expected_sha);
    }

    assert_eq!(events.first(), Some(&DemTransferEvent::BodyStarted));
    assert_eq!(events.last(), Some(&DemTransferEvent::BodyStopped));
    let mut prev_bytes = 0_u64;
    for ev in &events {
        if let DemTransferEvent::BytesReceived(n) = *ev {
            assert!(
                n > prev_bytes,
                "cumulative network progress must remain strictly increasing across restarts"
            );
            prev_bytes = n;
        }
    }
    assert!(
        prev_bytes > cap,
        "cumulative network bytes ({prev_bytes}) must exceed cap ({cap}) while retained bytes stay below cap"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn multitile_dem_oversized_retained_tiles_after_retry_still_trigger_size_limit() {
    use std::sync::atomic::AtomicUsize;

    // Complementary negative check: after `tile_0` completes and `tile_1`
    // truncates and restarts from byte 0 (so retained bytes for those two tiles
    // stay below `cap`), `tile_2` pushing retained bytes over `cap` must still
    // trip NATIVE_DEM_SIZE_LIMIT and remove all residue (including already
    // committed tiles).
    let fixture = std::sync::Arc::new(build_valid_geotiff_fixture(128, 128));
    let tile_len = fixture.len() as u64;
    let truncated_len = (fixture.len() * 3) / 4;
    let cap = tile_len * 2 + (tile_len / 2);
    assert!(tile_len * 2 < cap && tile_len * 3 > cap);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop_server = stop.clone();
    let data_server = fixture.clone();
    let tile_1_attempts = std::sync::Arc::new(AtomicUsize::new(0));
    let tile_1_attempts_srv = tile_1_attempts.clone();
    let tile_1_retry_done = std::sync::Arc::new(AtomicBool::new(false));
    let tile_1_retry_done_srv = tile_1_retry_done.clone();

    let server_handle = std::thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_server.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let payload = data_server.clone();
                    let attempts = tile_1_attempts_srv.clone();
                    let retry_done = tile_1_retry_done_srv.clone();
                    let stop_worker = stop_server.clone();
                    workers.push(std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let mut buf = [0_u8; 4096];
                        let Ok(n) = stream.read(&mut buf) else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        let req_text = String::from_utf8_lossy(&buf[..n]);
                        let path = req_text
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("");
                        let total = payload.len();

                        if path.contains("/tile_1.tif") {
                            let attempt = attempts.fetch_add(1, Ordering::AcqRel) + 1;
                            if attempt == 1 {
                                let header = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                                );
                                if stream.write_all(header.as_bytes()).is_ok() {
                                    let _ = stream.write_all(&payload[..truncated_len]);
                                    let _ = stream.flush();
                                }
                                return;
                            }
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            if stream.write_all(header.as_bytes()).is_ok() {
                                let _ = stream.write_all(&payload);
                                let _ = stream.flush();
                            }
                            retry_done.store(true, Ordering::Release);
                            return;
                        }

                        if path.contains("/tile_2.tif") {
                            // Hold `tile_2`'s response headers until `tile_1` has retried
                            // and committed so all 3 workers start concurrently with
                            // `remaining == cap` and the shared TileBudgetReservation is
                            // what enforces the post-retry retained budget.
                            let deadline = std::time::Instant::now() + Duration::from_secs(5);
                            while !retry_done.load(Ordering::Acquire)
                                && !stop_worker.load(Ordering::Acquire)
                                && std::time::Instant::now() < deadline
                            {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            if stream.write_all(header.as_bytes()).is_ok() {
                                for chunk in payload.chunks(4096) {
                                    if stream.write_all(chunk).is_err() {
                                        break;
                                    }
                                    let _ = stream.flush();
                                    std::thread::sleep(Duration::from_millis(10));
                                }
                            }
                            return;
                        }

                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        if stream.write_all(header.as_bytes()).is_ok() {
                            let _ = stream.write_all(&payload);
                            let _ = stream.flush();
                        }
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let root = std::env::temp_dir().join(format!(
        "insar-dem-oversized-after-retry-{}-{}",
        std::process::id(),
        addr.port()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let source_root = root.join(".dem.source-tiles");
    std::fs::create_dir_all(&source_root).unwrap();

    let sources = vec![
        NativeDemDownloadSource {
            id: "tile_0".to_owned(),
            url: format!("http://{addr}/tile_0.tif"),
        },
        NativeDemDownloadSource {
            id: "tile_1".to_owned(),
            url: format!("http://{addr}/tile_1.tif"),
        },
        NativeDemDownloadSource {
            id: "tile_2".to_owned(),
            url: format!("http://{addr}/tile_2.tif"),
        },
    ];

    let err = download_native_dem_tiles_concurrent_with_limit(
        &LazyNativeGisEngine::unavailable(),
        insar_core::ProxyPolicy::Direct,
        None,
        "COPERNICUS_AWS",
        Some("task-oversized-after-retry"),
        &sources,
        &source_root,
        cap,
        &|| false,
        &mut |_| {},
    )
    .expect_err("genuinely oversized retained tiles after a retry must abort");

    stop.store(true, Ordering::Release);
    server_handle.join().unwrap();

    assert_eq!(
        tile_1_attempts.load(Ordering::Acquire),
        2,
        "tile_1 must complete its restart-from-zero retry before tile_2 trips the retained budget"
    );
    assert!(
        err.starts_with("NATIVE_DEM_SIZE_LIMIT:"),
        "expected NATIVE_DEM_SIZE_LIMIT error, got: {err}"
    );
    if source_root.exists() {
        let leftovers: Vec<String> = std::fs::read_dir(&source_root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            leftovers.is_empty(),
            "size-limit abort must leave zero residue (including already committed tiles), found: {leftovers:?}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
