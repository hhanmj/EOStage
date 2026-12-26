use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use insar_core::ProxyPolicy;
use insar_provider::declarative_catalog::{
    builtin_catalog_manifests, compute_remote_bboxes, security, AoiPolygon, AuthSpec,
    CatalogPluginRegistry, CatalogProtocol, DeclarativeCatalogEngine, DeclarativeCatalogError,
    DeclarativeCatalogManifest, DeclarativeCatalogQuery, EndpointSpec, HttpMethod, PaginationSpec,
    PaginationStyle, QueryPolicy, ResultMapping, SecurityConfig,
    DECLARATIVE_CATALOG_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

fn mk_url(scheme: &str, host: &str, path: &str) -> String {
    format!("{scheme}://{host}{path}")
}

struct CapturedHttpRequest {
    request_line: String,
    body: String,
}

async fn read_http_request(stream: &TcpStream) -> CapturedHttpRequest {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_length: usize = 0;

    loop {
        if stream.readable().await.is_err() {
            break;
        }
        match stream.try_read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none() {
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let end = pos + 4;
                        header_end = Some(end);
                        let headers_str = String::from_utf8_lossy(&raw[..pos]);
                        for line in headers_str.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_length = v.trim().parse::<usize>().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if raw.len() >= end + content_length {
                        break;
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => continue,
            Err(_) => break,
        }
    }

    let text = String::from_utf8_lossy(&raw).into_owned();
    let request_line = text.lines().next().unwrap_or_default().to_owned();
    let body = match header_end {
        Some(end) if raw.len() >= end => {
            let body_end = (end + content_length).min(raw.len());
            String::from_utf8_lossy(&raw[end..body_end]).into_owned()
        }
        _ => String::new(),
    };
    CapturedHttpRequest { request_line, body }
}

async fn write_all_async(stream: &TcpStream, data: &[u8]) {
    let mut offset = 0usize;
    while offset < data.len() {
        if stream.writable().await.is_err() {
            break;
        }
        match stream.try_write(&data[offset..]) {
            Ok(0) => break,
            Ok(n) => offset += n,
            Err(err) if err.kind() == ErrorKind::WouldBlock => continue,
            Err(_) => break,
        }
    }
}

/// Spins up a real local loopback TCP/HTTP server using `tokio::net::TcpListener`
/// on `127.0.0.1:0` and returns the bound address and captured requests.
fn spawn_tokio_loopback_server(
    responses: Vec<String>,
) -> (SocketAddr, JoinHandle<Vec<CapturedHttpRequest>>) {
    let (addr_tx, addr_rx) = mpsc::channel::<SocketAddr>();
    let handle = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current_thread tokio runtime");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind loopback TcpListener");
            let addr = listener.local_addr().expect("listener local_addr");
            let _ = addr_tx.send(addr);

            let mut captured = Vec::with_capacity(responses.len());
            for response in responses {
                let accept_res =
                    tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
                let Ok(Ok((stream, _peer))) = accept_res else {
                    break;
                };
                let req = read_http_request(&stream).await;
                write_all_async(&stream, response.as_bytes()).await;
                captured.push(req);
            }
            captured
        })
    });
    let addr = addr_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("receive loopback address");
    (addr, handle)
}

fn http_json_response(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

fn make_temp_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "eostage_decl_cat_{tag}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

/// Generates a 500-vertex concave L-shaped AOI polygon covering:
/// - bottom arm: lon in [0.0, 10.0], lat in [0.0, 2.0]
/// - left arm:   lon in [0.0, 2.0],  lat in [0.0, 10.0]
/// Upper-right corner [2.0..10.0, 2.0..10.0] is INSIDE the bbox [0,0,10,10]
/// but OUTSIDE the concave L-polygon.
fn build_500_vertex_l_polygon() -> AoiPolygon {
    let corners: &[[f64; 2]] = &[
        [0.0, 0.0],
        [10.0, 0.0],
        [10.0, 2.0],
        [2.0, 2.0],
        [2.0, 10.0],
        [0.0, 10.0],
    ];
    // Distribute 500 vertices across the 6 edges (84+84+83+83+83+83 = 500).
    let edge_counts = [84usize, 84, 83, 83, 83, 83];
    let mut ring = Vec::with_capacity(500);
    for (edge_idx, &steps) in edge_counts.iter().enumerate() {
        let start = corners[edge_idx];
        let end = corners[(edge_idx + 1) % corners.len()];
        for s in 0..steps {
            let t = (s as f64) / (steps as f64);
            let lon = start[0] + (end[0] - start[0]) * t;
            let lat = start[1] + (end[1] - start[1]) * t;
            ring.push([lon, lat]);
        }
    }
    assert_eq!(ring.len(), 500);
    AoiPolygon::from_exterior(ring).expect("valid 500-vertex L-polygon")
}

fn loopback_stac_manifest(id: &str, base_url: String) -> DeclarativeCatalogManifest {
    DeclarativeCatalogManifest {
        schema_version: DECLARATIVE_CATALOG_SCHEMA_VERSION.to_owned(),
        id: id.to_owned(),
        name: "Loopback STAC Fixture".to_owned(),
        provider: "TestProvider".to_owned(),
        domain: "optical".to_owned(),
        vertical_datum: Some("WGS84".to_owned()),
        license: "CC-BY-4.0".to_owned(),
        description: None,
        protocol: CatalogProtocol::StacApiV1,
        endpoint: EndpointSpec {
            base_url,
            search_path: Some("/search".to_owned()),
            method: Some(HttpMethod::Post),
            allowed_hosts: vec!["127.0.0.1".to_owned()],
            query_template: None,
            headers: BTreeMap::new(),
        },
        auth: AuthSpec::None,
        query_policy: QueryPolicy {
            bbox_first: true,
            max_limit: 50,
            supports_datetime: true,
            supports_collections: true,
        },
        result_mapping: ResultMapping {
            items_path: "features".to_owned(),
            id: "id".to_owned(),
            collection: Some("collection".to_owned()),
            datetime: Some("properties.datetime".to_owned()),
            bbox: Some("bbox".to_owned()),
            geometry: Some("geometry".to_owned()),
            assets_path: Some("assets".to_owned()),
            download_asset_keys: vec!["visual".to_owned(), "data".to_owned()],
            cloud_cover: Some("properties.eo:cloud_cover".to_owned()),
            next_cursor_path: Some("context.next".to_owned()),
        },
        pagination: Some(PaginationSpec {
            style: PaginationStyle::StacToken,
            cursor_param: Some("token".to_owned()),
        }),
        collections: vec!["test-collection".to_owned()],
    }
}

#[test]
fn builtin_manifests_validate_and_register_uniquely() {
    let manifests = builtin_catalog_manifests().expect("parse built-in manifests");
    assert_eq!(manifests.len(), 5);
    for manifest in &manifests {
        manifest
            .validate()
            .expect("built-in manifest must satisfy strict validation");
        assert!(manifest.query_policy.bbox_first);
    }

    let registry = CatalogPluginRegistry::with_builtins().expect("register built-ins");
    assert_eq!(registry.len(), 5);

    assert!(registry.get("earth-search-s2-l2a").is_some());
    assert_eq!(
        registry
            .get("mpc-cop-dem-glo-30")
            .and_then(|m| m.vertical_datum.as_deref()),
        Some("EGM2008")
    );
    assert!(registry.get("mpc-landsat-c2-l2").is_some());
    assert!(registry.get("cdse-stac-s1-grd").is_some());
    assert_eq!(
        registry
            .get("usgs-stac-3dep")
            .and_then(|m| m.vertical_datum.as_deref()),
        Some("NAVD88")
    );
}

#[test]
fn stac_v1_bbox_first_500_vertex_l_polygon_filters_false_positive_locally() {
    let inside_href = mk_url(
        "https",
        "earth-search.aws.element84.com",
        "/v1/items/scene-inside-l-arm.tif",
    );
    let outside_href = mk_url(
        "https",
        "earth-search.aws.element84.com",
        "/v1/items/false-positive.tif",
    );
    let stac_response = json!({
        "type": "FeatureCollection",
        "features": [
            {
                "id": "scene-inside-l-arm",
                "collection": "test-collection",
                "bbox": [4.0, 0.5, 6.0, 1.5],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[4.0, 0.5], [6.0, 0.5], [6.0, 1.5], [4.0, 1.5], [4.0, 0.5]]]
                },
                "properties": {
                    "datetime": "2025-06-15T10:30:00Z",
                    "eo:cloud_cover": 3.5
                },
                "assets": {
                    "visual": {
                        "href": inside_href,
                        "type": "image/tiff; application=geotiff"
                    }
                }
            },
            {
                "id": "scene-bbox-corner-false-positive",
                "collection": "test-collection",
                "bbox": [5.0, 5.0, 8.0, 8.0],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[5.0, 5.0], [8.0, 5.0], [8.0, 8.0], [5.0, 8.0], [5.0, 5.0]]]
                },
                "properties": {
                    "datetime": "2025-06-16T10:30:00Z",
                    "eo:cloud_cover": 1.0
                },
                "assets": {
                    "visual": {
                        "href": outside_href,
                        "type": "image/tiff; application=geotiff"
                    }
                }
            }
        ],
        "context": {
            "next": "page-token-2"
        }
    });

    let (addr, server_handle) =
        spawn_tokio_loopback_server(vec![http_json_response(&stac_response.to_string())]);

    let mut registry = CatalogPluginRegistry::new();
    let manifest = loopback_stac_manifest("loopback-stac", format!("http://{addr}"));
    registry
        .register_with_options(manifest, true)
        .expect("register loopback plugin");

    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );

    let aoi = build_500_vertex_l_polygon();
    let result = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "loopback-stac".to_owned(),
            aoi,
            start_datetime: Some("2025-06-01".to_owned()),
            end_datetime: Some("2025-06-30".to_owned()),
            collections: vec![],
            limit: Some(10),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("execute loopback STAC search");

    let captured = server_handle.join().expect("server thread join");
    assert_eq!(captured.len(), 1);
    assert!(captured[0].request_line.starts_with("POST /search "));

    // Verify remote payload transmitted ONLY 4-number bbox and ZERO raw intersects polygon!
    let sent_body: Value = serde_json::from_str(&captured[0].body).expect("parse sent STAC JSON");
    assert!(
        sent_body.get("intersects").is_none(),
        "raw multi-vertex AOI polygon must NEVER be transmitted remotely"
    );
    let sent_bbox = sent_body
        .get("bbox")
        .and_then(Value::as_array)
        .expect("bbox array");
    assert_eq!(sent_bbox.len(), 4);
    assert_eq!(sent_bbox[0].as_f64(), Some(0.0));
    assert_eq!(sent_bbox[1].as_f64(), Some(0.0));
    assert_eq!(sent_bbox[2].as_f64(), Some(10.0));
    assert_eq!(sent_bbox[3].as_f64(), Some(10.0));

    // Verify local exact intersection filtered out the bbox corner false positive.
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.filtered_out_count, 1);
    assert_eq!(result.items[0].id, "scene-inside-l-arm");
    assert!(result.items[0].intersects_aoi);
    assert!(result.items[0].overlap_ratio > 0.0);
    assert_eq!(result.items[0].cloud_cover, Some(3.5));
    assert_eq!(
        result.items[0].primary_download_href.as_deref(),
        Some(inside_href.as_str())
    );
    assert_eq!(result.next_cursor.as_deref(), Some("page-token-2"));
}

#[test]
fn http_json_template_get_encodes_parameters_safely_and_extracts_next_cursor() {
    let dem_href = mk_url(
        "https",
        "planetarycomputer.microsoft.com",
        "/api/stac/v1/items/G-1001.tif",
    );
    let resp_body = json!({
        "results": [
            {
                "granule_id": "G-1001",
                "acquired": "2025-05-10T00:00:00Z",
                "bounds": [10.0, 20.0, 11.0, 21.0],
                "files": {
                    "dem": {
                        "href": dem_href
                    }
                }
            }
        ],
        "pagination": {
            "next_cursor": "cur_page_2"
        }
    });

    let (addr, server_handle) =
        spawn_tokio_loopback_server(vec![http_json_response(&resp_body.to_string())]);

    let manifest = DeclarativeCatalogManifest {
        schema_version: DECLARATIVE_CATALOG_SCHEMA_VERSION.to_owned(),
        id: "loopback-http-template".to_owned(),
        name: "Loopback HTTP JSON Template".to_owned(),
        provider: "TestHttp".to_owned(),
        domain: "elevation".to_owned(),
        vertical_datum: Some("EGM2008".to_owned()),
        license: "CC-BY-4.0".to_owned(),
        description: None,
        protocol: CatalogProtocol::HttpJsonTemplate,
        endpoint: EndpointSpec {
            base_url: format!("http://{addr}"),
            search_path: None,
            method: Some(HttpMethod::Get),
            allowed_hosts: vec!["127.0.0.1".to_owned()],
            query_template: Some(
                "/catalog?col={collection}&bbox={west},{south},{east},{north}&limit={limit}&cursor={cursor}"
                    .to_owned(),
            ),
            headers: BTreeMap::new(),
        },
        auth: AuthSpec::None,
        query_policy: QueryPolicy {
            bbox_first: true,
            max_limit: 25,
            supports_datetime: false,
            supports_collections: true,
        },
        result_mapping: ResultMapping {
            items_path: "results".to_owned(),
            id: "granule_id".to_owned(),
            collection: None,
            datetime: Some("acquired".to_owned()),
            bbox: Some("bounds".to_owned()),
            geometry: None,
            assets_path: Some("files".to_owned()),
            download_asset_keys: vec!["dem".to_owned()],
            cloud_cover: None,
            next_cursor_path: Some("pagination.next_cursor".to_owned()),
        },
        pagination: Some(PaginationSpec {
            style: PaginationStyle::Cursor,
            cursor_param: Some("cursor".to_owned()),
        }),
        collections: vec!["dem-v1".to_owned()],
    };

    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(manifest, true)
        .expect("register http template manifest");

    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );

    let aoi = AoiPolygon::from_exterior(vec![
        [10.0, 20.0],
        [11.0, 20.0],
        [11.0, 21.0],
        [10.0, 21.0],
    ])
    .expect("valid AOI");

    let result = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "loopback-http-template".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            // Injection attempt must be strictly percent-encoded!
            cursor: Some("tok 1&admin=true".to_owned()),
            strict_local_intersection: true,
        })
        .expect("execute HTTP template search");

    let captured = server_handle.join().expect("server thread join");
    assert_eq!(captured.len(), 1);
    assert!(
        captured[0]
            .request_line
            .contains("cursor=tok%201%26admin%3Dtrue"),
        "expected percent-encoded cursor in request line, got: {}",
        captured[0].request_line
    );
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].id, "G-1001");
    assert_eq!(result.items[0].vertical_datum.as_deref(), Some("EGM2008"));
    assert_eq!(result.next_cursor.as_deref(), Some("cur_page_2"));
}

#[test]
fn ssrf_protections_block_plaintext_private_metadata_and_disallowed_redirects() {
    // 1. Plain HTTP to non-loopback host
    let plain_http = mk_url("http", "earth-search.aws.element84.com", "/v1/search");
    let err = security::validate_url(&plain_http, false, &[], false)
        .expect_err("plain HTTP non-loopback must fail");
    assert!(matches!(err, DeclarativeCatalogError::SecurityViolation(_)));

    // 2. Private IP 10.0.0.1
    let private_ip = mk_url("https", "10.0.0.1", "/v1/search");
    let err = security::validate_url(&private_ip, false, &[], false)
        .expect_err("private IP 10.0.0.1 must fail");
    assert!(matches!(err, DeclarativeCatalogError::SecurityViolation(_)));

    // 3. Cloud metadata IP 169.254.169.254
    let metadata_ip = mk_url("https", "169.254.169.254", "/latest/meta-data/");
    let err = security::validate_url(&metadata_ip, false, &[], false)
        .expect_err("metadata IP 169.254.169.254 must fail");
    assert!(matches!(err, DeclarativeCatalogError::SecurityViolation(_)));

    // 4. Redirect to 127.0.0.1 when loopback is disallowed
    let public_initial = Url::parse(&mk_url(
        "https",
        "earth-search.aws.element84.com",
        "/v1/search",
    ))
    .expect("public url");
    let loopback_target =
        Url::parse(&mk_url("http", "127.0.0.1:8080", "/internal")).expect("loopback url");
    let err = security::redirect_target_allowed(
        Some(&public_initial),
        &loopback_target,
        false,
        &[],
        false,
    )
    .expect_err("redirect to 127.0.0.1 when disallowed must fail");
    assert!(matches!(err, DeclarativeCatalogError::SecurityViolation(_)));

    // 5. End-to-end HTTP 302 redirect from loopback server to metadata IP 169.254.169.254 is blocked
    let redirect_resp = format!(
        "HTTP/1.1 302 Found\r\nLocation: {metadata_ip}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (addr, server_handle) = spawn_tokio_loopback_server(vec![redirect_resp]);

    let mut registry = CatalogPluginRegistry::new();
    let manifest = loopback_stac_manifest("loopback-redirect", format!("http://{addr}"));
    registry
        .register_with_options(manifest, true)
        .expect("register redirect test plugin");

    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );
    let aoi = AoiPolygon::from_exterior(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        .expect("aoi");
    let err = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "loopback-redirect".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect_err("302 redirect to metadata IP must be blocked");
    let _ = server_handle.join();
    assert!(matches!(err, DeclarativeCatalogError::SecurityViolation(_)));
}

#[test]
fn oversized_response_body_is_rejected() {
    let huge_body = format!("{{\"features\":[{{\"id\":\"{}\"}}]}}", "a".repeat(2048));
    let (addr, server_handle) = spawn_tokio_loopback_server(vec![http_json_response(&huge_body)]);

    let mut registry = CatalogPluginRegistry::new();
    let manifest = loopback_stac_manifest("loopback-oversize", format!("http://{addr}"));
    registry
        .register_with_options(manifest, true)
        .expect("register oversize plugin");

    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            max_response_bytes: 512,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );
    let aoi = AoiPolygon::from_exterior(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        .expect("aoi");
    let err = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "loopback-oversize".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect_err("oversized body must be rejected");
    let _ = server_handle.join();
    assert!(matches!(
        err,
        DeclarativeCatalogError::ResponseTooLarge {
            limit_bytes: 512,
            ..
        }
    ));
}

#[test]
fn load_dir_rejects_duplicates_unknown_fields_bad_placeholders_and_traversal_ids() {
    let base_url = mk_url("https", "earth-search.aws.element84.com", "/v1");
    let valid_json = |id: &str| {
        json!({
            "schema_version": DECLARATIVE_CATALOG_SCHEMA_VERSION,
            "id": id,
            "name": "Custom Plugin",
            "provider": "Example",
            "domain": "optical",
            "license": "CC-BY-4.0",
            "protocol": "stac_api_v1",
            "endpoint": {
                "base_url": base_url.as_str(),
                "search_path": "/search",
                "method": "POST",
                "allowed_hosts": ["earth-search.aws.element84.com"]
            },
            "auth": { "type": "none" },
            "query_policy": {
                "bbox_first": true,
                "max_limit": 50,
                "supports_datetime": true,
                "supports_collections": true
            },
            "result_mapping": {
                "items_path": "features",
                "id": "id"
            },
            "collections": ["sentinel-2-l2a"]
        })
    };

    // 1. Duplicate plugin ID rejected
    let dup_dir = make_temp_test_dir("dup");
    fs::write(dup_dir.join("a.json"), valid_json("custom-dup").to_string()).expect("write a");
    fs::write(dup_dir.join("b.json"), valid_json("custom-dup").to_string()).expect("write b");
    let mut reg = CatalogPluginRegistry::new();
    let err = reg.load_dir(&dup_dir).expect_err("duplicate id must fail");
    assert!(matches!(err, DeclarativeCatalogError::DuplicatePluginId(_)));
    let _ = fs::remove_dir_all(&dup_dir);

    // 2. Unknown JSON field rejected (#[serde(deny_unknown_fields)])
    let unknown_dir = make_temp_test_dir("unknown");
    let mut bad_obj = valid_json("custom-unknown");
    bad_obj["unexpected_extra_field"] = json!(true);
    fs::write(unknown_dir.join("bad.json"), bad_obj.to_string()).expect("write bad");
    let mut reg = CatalogPluginRegistry::new();
    let err = reg
        .load_dir(&unknown_dir)
        .expect_err("unknown field must fail");
    assert!(matches!(err, DeclarativeCatalogError::DecodeError(_)));
    let _ = fs::remove_dir_all(&unknown_dir);

    // 3. Disallowed template placeholder rejected
    let tmpl_dir = make_temp_test_dir("tmpl");
    let mut bad_tmpl = valid_json("custom-tmpl");
    bad_tmpl["protocol"] = json!("http_json_template");
    bad_tmpl["endpoint"]["query_template"] =
        json!("/search?bbox={west},{south},{east},{north}&cmd={shell}");
    fs::write(tmpl_dir.join("bad_tmpl.json"), bad_tmpl.to_string()).expect("write bad_tmpl");
    let mut reg = CatalogPluginRegistry::new();
    let err = reg
        .load_dir(&tmpl_dir)
        .expect_err("invalid placeholder must fail");
    assert!(matches!(err, DeclarativeCatalogError::InvalidManifest(_)));
    let _ = fs::remove_dir_all(&tmpl_dir);

    // 4. Path-traversal plugin ID `../escape` rejected
    let trav_dir = make_temp_test_dir("trav");
    fs::write(
        trav_dir.join("trav.json"),
        valid_json("../escape").to_string(),
    )
    .expect("write trav");
    let mut reg = CatalogPluginRegistry::new();
    let err = reg
        .load_dir(&trav_dir)
        .expect_err("path traversal plugin id must fail");
    assert!(matches!(err, DeclarativeCatalogError::InvalidManifest(_)));
    let _ = fs::remove_dir_all(&trav_dir);
}

#[cfg(unix)]
#[test]
fn load_dir_rejects_symlink_manifest_and_symlink_ancestor() {
    use std::os::unix::fs::symlink;

    let root = make_temp_test_dir("symlink");
    let real_dir = root.join("real");
    let target_file = root.join("outside.json");
    fs::create_dir_all(&real_dir).expect("create real_dir");
    fs::write(&target_file, "{}").expect("write outside target");

    // 1. Symlink manifest file inside real_dir
    let link_manifest = real_dir.join("linked.json");
    symlink(&target_file, &link_manifest).expect("create manifest symlink");
    let mut reg = CatalogPluginRegistry::new();
    let err = reg
        .load_dir(&real_dir)
        .expect_err("symlink manifest file must be rejected");
    assert!(matches!(err, DeclarativeCatalogError::SymlinkRejected(_)));
    let _ = fs::remove_file(&link_manifest);

    // 2. Symlink ancestor directory
    let real_sub = real_dir.join("sub");
    fs::create_dir_all(&real_sub).expect("create real_sub");
    let link_ancestor = root.join("ancestor_link");
    symlink(&real_dir, &link_ancestor).expect("create ancestor symlink");
    let through_symlink = link_ancestor.join("sub");
    let mut reg = CatalogPluginRegistry::new();
    let err = reg
        .load_dir(&through_symlink)
        .expect_err("symlink ancestor directory must be rejected");
    assert!(matches!(err, DeclarativeCatalogError::SymlinkRejected(_)));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn antimeridian_polygon_splits_into_two_remote_bboxes() {
    let aoi = AoiPolygon::from_exterior(vec![
        [178.0, -18.0],
        [-178.0, -18.0],
        [-178.0, -16.0],
        [178.0, -16.0],
    ])
    .expect("valid antimeridian polygon");
    let bboxes = compute_remote_bboxes(&aoi).expect("compute split bboxes");
    assert_eq!(bboxes.len(), 2);
    assert_eq!(bboxes[0], [178.0, -18.0, 180.0, -16.0]);
    assert_eq!(bboxes[1], [-180.0, -18.0, -178.0, -16.0]);
}

#[test]
fn auth_env_var_validation_rejects_lowercase_and_accepts_uppercase() {
    let mut manifest = builtin_catalog_manifests().expect("builtins")[0].clone();
    manifest.auth = AuthSpec::BearerEnv {
        env_var: "bad_lowercase_var".to_owned(),
    };
    let err = manifest
        .validate()
        .expect_err("lowercase env_var must be rejected");
    assert!(matches!(err, DeclarativeCatalogError::InvalidManifest(_)));

    manifest.auth = AuthSpec::BearerEnv {
        env_var: "EOSTAGE_CATALOG_TOKEN".to_owned(),
    };
    manifest
        .validate()
        .expect("uppercase env_var must be accepted");
}
