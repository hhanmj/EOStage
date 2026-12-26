use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::net::{Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use insar_core::ProxyPolicy;
use insar_provider::declarative_catalog::{
    builtin_catalog_manifests, compute_remote_bboxes, local_polygon_intersects_item, security,
    AoiPolygon, AuthSpec, CatalogPluginRegistry, CatalogProtocol, DeclarativeCatalogEngine,
    DeclarativeCatalogError, DeclarativeCatalogManifest, DeclarativeCatalogQuery, EndpointSpec,
    HttpMethod, PaginationSpec, PaginationStyle, QueryPolicy, ResultMapping, SecurityConfig,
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
    headers: String,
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
    let headers = match header_end {
        Some(end) if raw.len() >= end => String::from_utf8_lossy(&raw[..end]).into_owned(),
        _ => text,
    };
    let body = match header_end {
        Some(end) if raw.len() >= end => {
            let body_end = (end + content_length).min(raw.len());
            String::from_utf8_lossy(&raw[end..body_end]).into_owned()
        }
        _ => String::new(),
    };
    CapturedHttpRequest {
        request_line,
        headers,
        body,
    }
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
///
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

    let aoi =
        AoiPolygon::from_exterior(vec![[10.0, 20.0], [11.0, 20.0], [11.0, 21.0], [10.0, 21.0]])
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

// ==========================================================================
// Carbon Round-1 Regression Tests (P0-1 through P2-3)
// ==========================================================================

#[test]
fn p0_1_antimeridian_local_intersection_fiji_and_chukotka() {
    // Fiji antimeridian AOI: 178E -> 178W (4 deg wide, NOT 356 deg across 0 deg)
    let fiji_aoi = AoiPolygon::from_exterior(vec![
        [178.0, -18.0],
        [-178.0, -18.0],
        [-178.0, -16.0],
        [178.0, -16.0],
    ])
    .expect("valid Fiji AOI");

    // Eastern-half interior scene
    let east_geom = json!({
        "type": "Polygon",
        "coordinates": [[[178.5, -17.5], [179.5, -17.5], [179.5, -16.5], [178.5, -16.5], [178.5, -17.5]]]
    });
    let east_res = local_polygon_intersects_item(
        &fiji_aoi,
        Some([178.5, -17.5, 179.5, -16.5]),
        Some(&east_geom),
    );
    assert!(
        east_res.intersects,
        "Fiji eastern-half scene must intersect"
    );
    assert!(east_res.overlap_ratio > 0.0);

    // Western-half interior scene
    let west_geom = json!({
        "type": "Polygon",
        "coordinates": [[[-179.5, -17.5], [-178.5, -17.5], [-178.5, -16.5], [-179.5, -16.5], [-179.5, -17.5]]]
    });
    let west_res = local_polygon_intersects_item(
        &fiji_aoi,
        Some([-179.5, -17.5, -178.5, -16.5]),
        Some(&west_geom),
    );
    assert!(
        west_res.intersects,
        "Fiji western-half scene must intersect"
    );
    assert!(west_res.overlap_ratio > 0.0);

    // Antimeridian-straddling bbox-only item (west > east)
    let straddle_bbox_res =
        local_polygon_intersects_item(&fiji_aoi, Some([179.0, -17.5, -179.0, -16.5]), None);
    assert!(
        straddle_bbox_res.intersects,
        "antimeridian-straddling bbox item must intersect"
    );
    assert!(straddle_bbox_res.overlap_ratio > 0.0);

    // Scene outside AOI in the complement (175E..177.5E) MUST NOT intersect
    let outside_geom = json!({
        "type": "Polygon",
        "coordinates": [[[175.0, -17.5], [177.5, -17.5], [177.5, -16.5], [175.0, -16.5], [175.0, -17.5]]]
    });
    let outside_res = local_polygon_intersects_item(
        &fiji_aoi,
        Some([175.0, -17.5, 177.5, -16.5]),
        Some(&outside_geom),
    );
    assert!(
        !outside_res.intersects,
        "scene in [175E..177.5E] outside Fiji AOI must NOT intersect"
    );

    // Chukotka antimeridian AOI: 179E -> 179W (2 deg wide)
    let chukotka_aoi = AoiPolygon::from_exterior(vec![
        [179.0, 65.0],
        [-179.0, 65.0],
        [-179.0, 67.0],
        [179.0, 67.0],
    ])
    .expect("valid Chukotka AOI");
    let chukotka_straddle = json!({
        "type": "Polygon",
        "coordinates": [[[179.5, 65.5], [-179.5, 65.5], [-179.5, 66.5], [179.5, 66.5], [179.5, 65.5]]]
    });
    assert!(
        local_polygon_intersects_item(&chukotka_aoi, None, Some(&chukotka_straddle)).intersects
    );
    let prime_meridian_scene = json!({
        "type": "Polygon",
        "coordinates": [[[0.0, 65.5], [1.0, 65.5], [1.0, 66.5], [0.0, 66.5], [0.0, 65.5]]]
    });
    assert!(
        !local_polygon_intersects_item(&chukotka_aoi, None, Some(&prime_meridian_scene)).intersects,
        "Prime Meridian scene must NOT intersect Chukotka AOI"
    );
}

#[test]
fn p0_1_antimeridian_e2e_search_keeps_east_west_straddling_and_filters_outside() {
    let east_resp = json!({
        "type": "FeatureCollection",
        "features": [
            {
                "id": "fiji-east-hit",
                "bbox": [178.5, -17.5, 179.5, -16.5],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[178.5, -17.5], [179.5, -17.5], [179.5, -16.5], [178.5, -16.5], [178.5, -17.5]]]
                }
            },
            {
                "id": "fiji-outside-miss",
                "bbox": [175.0, -17.5, 177.5, -16.5],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[175.0, -17.5], [177.5, -17.5], [177.5, -16.5], [175.0, -16.5], [175.0, -17.5]]]
                }
            }
        ]
    });
    let west_resp = json!({
        "type": "FeatureCollection",
        "features": [
            {
                "id": "fiji-west-hit",
                "bbox": [-179.5, -17.5, -178.5, -16.5],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[-179.5, -17.5], [-178.5, -17.5], [-178.5, -16.5], [-179.5, -16.5], [-179.5, -17.5]]]
                }
            },
            {
                "id": "fiji-straddle-hit",
                "bbox": [179.2, -17.2, -179.2, -16.8],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[179.2, -17.2], [-179.2, -17.2], [-179.2, -16.8], [179.2, -16.8], [179.2, -17.2]]]
                }
            }
        ]
    });

    let (addr, server_handle) = spawn_tokio_loopback_server(vec![
        http_json_response(&east_resp.to_string()),
        http_json_response(&west_resp.to_string()),
    ]);

    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(
            loopback_stac_manifest("fiji-stac", mk_url("http", &addr.to_string(), "")),
            true,
        )
        .expect("register fiji plugin");
    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );

    let fiji_aoi = AoiPolygon::from_exterior(vec![
        [178.0, -18.0],
        [-178.0, -18.0],
        [-178.0, -16.0],
        [178.0, -16.0],
    ])
    .expect("valid Fiji AOI");

    let result = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "fiji-stac".to_owned(),
            aoi: fiji_aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(10),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("antimeridian search");

    let captured = server_handle.join().expect("join server");
    assert_eq!(captured.len(), 2);
    assert_eq!(result.filtered_out_count, 1);
    let ids: Vec<&str> = result.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["fiji-east-hit", "fiji-west-hit", "fiji-straddle-hit"]
    );
    assert!(result.next_cursor.is_none());
}

#[test]
fn p0_2_empty_allowlist_pins_to_base_host_and_blocks_cross_host_redirect() {
    let (target_addr, _target_handle) = spawn_tokio_loopback_server(vec![http_json_response(
        &json!({"features": []}).to_string(),
    )]);
    // Redirect from 127.0.0.1 -> localhost (different host) with empty allowed_hosts.
    let target_loc = mk_url(
        "http",
        &format!("localhost:{}", target_addr.port()),
        "/search",
    );
    let redirect_resp = format!(
        "HTTP/1.1 302 Found\r\nLocation: {target_loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (origin_addr, origin_handle) = spawn_tokio_loopback_server(vec![redirect_resp]);

    let mut manifest = loopback_stac_manifest(
        "empty-allowlist",
        mk_url("http", &origin_addr.to_string(), ""),
    );
    manifest.endpoint.allowed_hosts.clear();

    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(manifest, true)
        .expect("register empty allowlist manifest");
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
            plugin_id: "empty-allowlist".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect_err("cross-host redirect with empty allowed_hosts must be blocked");
    let _ = origin_handle.join();
    assert!(matches!(err, DeclarativeCatalogError::SecurityViolation(_)));
}

#[test]
fn p0_2_cross_origin_redirect_strips_custom_header_env_and_query_param_env() {
    let hdr_val = ["hdr", "fixture", "val", "98765"].join("-");
    let qp_val = ["qp", "fixture", "val", "54321"].join("-");
    std::env::set_var("EOSTAGE_TEST_P02_HDR_KEY", &hdr_val);
    std::env::set_var("EOSTAGE_TEST_P02_QP_KEY", &qp_val);

    // Case 1: HeaderEnv across cross-origin redirect (different port on 127.0.0.1)
    let ok_body = json!({"features": []}).to_string();
    let (dest_addr, dest_handle) = spawn_tokio_loopback_server(vec![http_json_response(&ok_body)]);
    let dest_loc = mk_url("http", &dest_addr.to_string(), "/redirected");
    let redirect_resp = format!(
        "HTTP/1.1 302 Found\r\nLocation: {dest_loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (origin_addr, origin_handle) = spawn_tokio_loopback_server(vec![redirect_resp]);

    let mut manifest =
        loopback_stac_manifest("hdr-redirect", mk_url("http", &origin_addr.to_string(), ""));
    manifest.auth = AuthSpec::HeaderEnv {
        header_name: "X-Api-Key".to_owned(),
        env_var: "EOSTAGE_TEST_P02_HDR_KEY".to_owned(),
        prefix: Some("Key ".to_owned()),
    };
    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(manifest, true)
        .expect("register hdr redirect manifest");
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
    engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "hdr-redirect".to_owned(),
            aoi: aoi.clone(),
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("cross-origin redirect within allowlist succeeds with auth stripped");

    let origin_reqs = origin_handle.join().expect("origin join");
    let dest_reqs = dest_handle.join().expect("dest join");
    assert_eq!(origin_reqs.len(), 1);
    assert_eq!(dest_reqs.len(), 1);
    assert!(
        origin_reqs[0].headers.contains(&hdr_val),
        "origin request must carry HeaderEnv value"
    );
    assert!(
        !dest_reqs[0].headers.contains(&hdr_val)
            && !dest_reqs[0]
                .headers
                .to_ascii_lowercase()
                .contains("x-api-key"),
        "cross-origin redirect target MUST NOT receive HeaderEnv value: {}",
        dest_reqs[0].headers
    );
    // 302 from POST must also downgrade method to GET
    assert!(dest_reqs[0].request_line.starts_with("GET /redirected "));

    // Case 2: QueryParamEnv across cross-origin redirect
    let (dest2_addr, dest2_handle) =
        spawn_tokio_loopback_server(vec![http_json_response(&ok_body)]);
    let dest2_loc = mk_url("http", &dest2_addr.to_string(), "/redirected");
    let redirect2_resp = format!(
        "HTTP/1.1 302 Found\r\nLocation: {dest2_loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (origin2_addr, origin2_handle) = spawn_tokio_loopback_server(vec![redirect2_resp]);

    let mut qp_manifest =
        loopback_stac_manifest("qp-redirect", mk_url("http", &origin2_addr.to_string(), ""));
    qp_manifest.auth = AuthSpec::QueryParamEnv {
        param_name: "api_key".to_owned(),
        env_var: "EOSTAGE_TEST_P02_QP_KEY".to_owned(),
    };
    let mut reg2 = CatalogPluginRegistry::new();
    reg2.register_with_options(qp_manifest, true)
        .expect("register qp redirect manifest");
    let engine2 = DeclarativeCatalogEngine::new(
        reg2,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );
    engine2
        .search(&DeclarativeCatalogQuery {
            plugin_id: "qp-redirect".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("qp cross-origin redirect succeeds with secret stripped");
    let origin2_reqs = origin2_handle.join().expect("origin2 join");
    let dest2_reqs = dest2_handle.join().expect("dest2 join");
    assert!(origin2_reqs[0].request_line.contains(&qp_val));
    assert!(
        !dest2_reqs[0].request_line.contains(&qp_val),
        "cross-origin redirect target MUST NOT receive QueryParamEnv value"
    );

    std::env::remove_var("EOSTAGE_TEST_P02_HDR_KEY");
    std::env::remove_var("EOSTAGE_TEST_P02_QP_KEY");
}

#[test]
fn p0_2_query_param_secret_is_redacted_from_transport_errors() {
    let fixture_val = ["qp", "redact", "fixture", "777"].join("_");
    std::env::set_var("EOSTAGE_TEST_P02_REDACT_KEY", &fixture_val);

    // Bind and immediately drop a loopback listener to obtain an unused closed port.
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        listener.local_addr().expect("local addr").port()
    };

    let mut manifest = loopback_stac_manifest(
        "redact-qp",
        mk_url("http", &format!("127.0.0.1:{closed_port}"), ""),
    );
    manifest.auth = AuthSpec::QueryParamEnv {
        param_name: "custom_secret_param".to_owned(),
        env_var: "EOSTAGE_TEST_P02_REDACT_KEY".to_owned(),
    };
    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(manifest, true)
        .expect("register redact manifest");
    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            timeout: Duration::from_secs(2),
            ..Default::default()
        },
    );
    let aoi = AoiPolygon::from_exterior(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        .expect("aoi");
    let err = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "redact-qp".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect_err("closed port must fail");
    std::env::remove_var("EOSTAGE_TEST_P02_REDACT_KEY");

    let err_text = err.to_string();
    assert!(
        !err_text.contains(&fixture_val),
        "QueryParamEnv value leaked into error string: {err_text}"
    );
}

#[test]
fn p1_1_stac_6_element_3d_bbox_parsed_and_bad_lengths_rejected() {
    let resp = json!({
        "type": "FeatureCollection",
        "features": [
            {
                "id": "3dep-tile-3d-bbox",
                "bbox": [-123.0, 37.0, -10.0, -122.0, 38.0, 800.0],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[-123.0, 37.0], [-122.0, 37.0], [-122.0, 38.0], [-123.0, 38.0], [-123.0, 37.0]]]
                }
            },
            {
                "id": "bad-5-elem-bbox",
                "bbox": [-123.0, 37.0, 0.0, -122.0, 38.0],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[-123.0, 37.0], [-122.0, 37.0], [-122.0, 38.0], [-123.0, 38.0], [-123.0, 37.0]]]
                }
            }
        ]
    });
    let (addr, server_handle) =
        spawn_tokio_loopback_server(vec![http_json_response(&resp.to_string())]);

    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(
            loopback_stac_manifest("stac-3d-bbox", mk_url("http", &addr.to_string(), "")),
            true,
        )
        .expect("register 3d bbox plugin");
    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );
    let aoi = AoiPolygon::from_exterior(vec![
        [-122.8, 37.2],
        [-122.2, 37.2],
        [-122.2, 37.8],
        [-122.8, 37.8],
    ])
    .expect("valid Bay Area AOI");
    let result = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "stac-3d-bbox".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(10),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("3d bbox search");
    let _ = server_handle.join();
    assert_eq!(result.items.len(), 2);
    assert_eq!(result.items[0].id, "3dep-tile-3d-bbox");
    assert_eq!(result.items[0].bbox, Some([-123.0, 37.0, -122.0, 38.0]));
    assert!(result.items[0].intersects_aoi);
    // 5-element bbox must be rejected (parsed as None) rather than misparsed
    assert_eq!(result.items[1].id, "bad-5-elem-bbox");
    assert_eq!(result.items[1].bbox, None);
}

#[test]
fn p1_2_stac_api_v1_get_serializes_bbox_collections_datetime_limit_and_cursor() {
    let resp = json!({"type": "FeatureCollection", "features": []});
    let (addr, server_handle) =
        spawn_tokio_loopback_server(vec![http_json_response(&resp.to_string())]);

    let mut manifest = loopback_stac_manifest("stac-get", mk_url("http", &addr.to_string(), ""));
    manifest.endpoint.method = Some(HttpMethod::Get);

    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(manifest, true)
        .expect("register GET stac plugin");
    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );
    let aoi =
        AoiPolygon::from_exterior(vec![[10.0, 20.0], [11.0, 20.0], [11.0, 21.0], [10.0, 21.0]])
            .expect("aoi");
    engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "stac-get".to_owned(),
            aoi,
            start_datetime: Some("2025-01-01".to_owned()),
            end_datetime: Some("2025-01-31".to_owned()),
            collections: vec!["col-a".to_owned(), "col-b".to_owned()],
            limit: Some(7),
            cursor: Some("next_tok_42".to_owned()),
            strict_local_intersection: true,
        })
        .expect("STAC GET search");

    let captured = server_handle.join().expect("join");
    assert_eq!(captured.len(), 1);
    let line = &captured[0].request_line;
    assert!(line.starts_with("GET /search?"), "got: {line}");
    let req_target = line.split_whitespace().nth(1).unwrap_or("");
    let parsed = Url::parse(&mk_url("http", "127.0.0.1", req_target)).expect("parse GET target");
    let params: BTreeMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(params.get("bbox").map(String::as_str), Some("10,20,11,21"));
    assert_eq!(params.get("limit").map(String::as_str), Some("7"));
    assert_eq!(
        params.get("collections").map(String::as_str),
        Some("col-a,col-b")
    );
    assert_eq!(
        params.get("datetime").map(String::as_str),
        Some("2025-01-01T00:00:00Z/2025-01-31T23:59:59Z")
    );
    assert_eq!(params.get("token").map(String::as_str), Some("next_tok_42"));
}

#[test]
fn p1_3_antimeridian_split_pagination_respects_limit_and_advances_halves_independently() {
    let mk_feat = |id: &str, bbox: [f64; 4]| {
        json!({
            "id": id,
            "bbox": bbox,
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[bbox[0], bbox[1]], [bbox[2], bbox[1]], [bbox[2], bbox[3]], [bbox[0], bbox[3]], [bbox[0], bbox[1]]]]
            }
        })
    };

    // Request 1 (Page 1, East): returns 2 items + east-p2 (fills limit=2, West not queried yet)
    let r1_east_p1 = json!({
        "features": [
            mk_feat("e1", [178.1, -17.5, 178.5, -16.5]),
            mk_feat("e2", [178.6, -17.5, 179.0, -16.5])
        ],
        "context": {"next": "east-p2"}
    });
    // Request 2 (Page 2, East with east-p2): returns 1 item + no next (East exhausted)
    let r2_east_p2 = json!({
        "features": [mk_feat("e3", [179.1, -17.5, 179.5, -16.5])]
    });
    // Request 3 (Page 2, West initial with limit=1): returns 1 item + west-p2
    let r3_west_p1 = json!({
        "features": [mk_feat("w1", [-179.5, -17.5, -179.1, -16.5])],
        "context": {"next": "west-p2"}
    });
    // Request 4 (Page 3, West with west-p2; East skipped!): returns final item + no next
    let r4_west_p2 = json!({
        "features": [mk_feat("w2", [-179.0, -17.5, -178.5, -16.5])]
    });

    let (addr, server_handle) = spawn_tokio_loopback_server(vec![
        http_json_response(&r1_east_p1.to_string()),
        http_json_response(&r2_east_p2.to_string()),
        http_json_response(&r3_west_p1.to_string()),
        http_json_response(&r4_west_p2.to_string()),
    ]);

    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(
            loopback_stac_manifest("split-pag", mk_url("http", &addr.to_string(), "")),
            true,
        )
        .expect("register split pag plugin");
    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );
    let fiji_aoi = AoiPolygon::from_exterior(vec![
        [178.0, -18.0],
        [-178.0, -18.0],
        [-178.0, -16.0],
        [178.0, -16.0],
    ])
    .expect("valid Fiji AOI");

    // Page 1
    let p1 = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "split-pag".to_owned(),
            aoi: fiji_aoi.clone(),
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(2),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("page 1");
    assert_eq!(p1.items.len(), 2);
    assert_eq!(p1.items[0].id, "e1");
    assert_eq!(p1.items[1].id, "e2");
    let c1 = p1.next_cursor.expect("page 1 composite cursor");
    assert!(c1.starts_with("eostage-split-v1:"));

    // Page 2
    let p2 = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "split-pag".to_owned(),
            aoi: fiji_aoi.clone(),
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(2),
            cursor: Some(c1),
            strict_local_intersection: true,
        })
        .expect("page 2");
    assert_eq!(p2.items.len(), 2);
    assert_eq!(p2.items[0].id, "e3");
    assert_eq!(p2.items[1].id, "w1");
    let c2 = p2.next_cursor.expect("page 2 composite cursor");

    // Page 3
    let p3 = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "split-pag".to_owned(),
            aoi: fiji_aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(2),
            cursor: Some(c2),
            strict_local_intersection: true,
        })
        .expect("page 3");
    assert_eq!(p3.items.len(), 1);
    assert_eq!(p3.items[0].id, "w2");
    assert!(p3.next_cursor.is_none(), "both halves exhausted");

    let captured = server_handle.join().expect("join");
    assert_eq!(captured.len(), 4);
    let b2: Value = serde_json::from_str(&captured[1].body).expect("b2");
    assert_eq!(b2.get("token").and_then(Value::as_str), Some("east-p2"));
    let b3: Value = serde_json::from_str(&captured[2].body).expect("b3");
    assert!(
        b3.get("token").is_none(),
        "west initial must not receive east cursor"
    );
    assert_eq!(b3.get("limit").and_then(Value::as_u64), Some(1));
    let b4: Value = serde_json::from_str(&captured[3].body).expect("b4");
    assert_eq!(b4.get("token").and_then(Value::as_str), Some("west-p2"));
}

#[test]
fn p1_4_path_traversal_query_fragment_and_ipv6_hardening() {
    let base = builtin_catalog_manifests().expect("builtins")[0].clone();

    // base_url with query or fragment rejected
    let mut bad_query_base = base.clone();
    bad_query_base.endpoint.base_url = mk_url("https", "earth-search.aws.element84.com", "/v1?x=1");
    assert!(bad_query_base.validate().is_err());

    let mut bad_frag_base = base.clone();
    bad_frag_base.endpoint.base_url = mk_url("https", "earth-search.aws.element84.com", "/v1#frag");
    assert!(bad_frag_base.validate().is_err());

    // search_path with .. traversal, percent-encoded .., backslash, or fragment rejected
    for bad_path in [
        "/../../../internal/admin",
        "/%2e%2e/internal",
        "/search\\internal",
        "/search#frag",
        "//evil.example/search",
    ] {
        let mut m = base.clone();
        m.endpoint.search_path = Some(bad_path.to_owned());
        assert!(
            m.validate().is_err(),
            "search_path '{bad_path}' must be rejected"
        );
    }

    // IPv6 special-purpose non-global ranges must all be rejected
    let blocked_v6 = [
        "::",
        "::1",
        "fc00::1",
        "fd12:3456:789a::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
        "100::1",
        "64:ff9b::127.0.0.1",
        "64:ff9b:1::1",
        "::ffff:127.0.0.1",
        "::ffff:0:127.0.0.1",
        "2001:db8::1",
        "2001:0000::1",
        "2001:2::1",
        "2001:10::1",
        "2001:20::1",
        "2002:7f00:0001::1",
        "2002:c0a8:0101::1",
        "3ffe::1",
    ];
    for addr_str in blocked_v6 {
        let ip: Ipv6Addr = addr_str.parse().expect("parse ipv6");
        assert!(
            !security::is_public_ipv6(ip),
            "non-global IPv6 '{addr_str}' must be rejected"
        );
    }

    // Real global unicast IPv6 must be allowed
    let public_v6: Ipv6Addr = "2606:4700:4700::1111".parse().expect("parse public ipv6");
    assert!(security::is_public_ipv6(public_v6));
}

#[test]
fn p1_5_stac_links_next_extracts_token_from_href_and_custom_body_param() {
    let next_path = format!(
        "/api/stac/v1/search?{}={}&limit=10",
        "token", "page2_href_99"
    );
    let next_href = mk_url("https", "planetarycomputer.microsoft.com", &next_path);
    let body_href = mk_url(
        "https",
        "planetarycomputer.microsoft.com",
        "/api/stac/v1/search",
    );
    let resp_href_token = json!({
        "type": "FeatureCollection",
        "features": [],
        "links": [
            {
                "rel": "next",
                "href": next_href
            }
        ]
    });
    let resp_custom_body = json!({
        "type": "FeatureCollection",
        "features": [],
        "links": [
            {
                "rel": "next",
                "href": body_href,
                "body": {
                    "cursor_key": "tok_from_body_77"
                }
            }
        ]
    });
    let (addr, server_handle) = spawn_tokio_loopback_server(vec![
        http_json_response(&resp_href_token.to_string()),
        http_json_response(&resp_custom_body.to_string()),
    ]);

    let mut m1 = loopback_stac_manifest("links-href", mk_url("http", &addr.to_string(), ""));
    m1.result_mapping.next_cursor_path = None;
    m1.pagination = Some(PaginationSpec {
        style: PaginationStyle::StacToken,
        cursor_param: Some("token".to_owned()),
    });

    let mut m2 = loopback_stac_manifest("links-body", mk_url("http", &addr.to_string(), ""));
    m2.result_mapping.next_cursor_path = None;
    m2.pagination = Some(PaginationSpec {
        style: PaginationStyle::StacToken,
        cursor_param: Some("cursor_key".to_owned()),
    });

    let mut registry = CatalogPluginRegistry::new();
    registry.register_with_options(m1, true).expect("reg m1");
    registry.register_with_options(m2, true).expect("reg m2");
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

    let r1 = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "links-href".to_owned(),
            aoi: aoi.clone(),
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("r1");
    assert_eq!(r1.next_cursor.as_deref(), Some("page2_href_99"));

    let r2 = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "links-body".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("r2");
    assert_eq!(r2.next_cursor.as_deref(), Some("tok_from_body_77"));
    let _ = server_handle.join();
}

#[test]
fn p2_1_schema_alignment_pagination_omitted_and_bounds_enforced() {
    let mut manifest = builtin_catalog_manifests().expect("builtins")[0].clone();
    manifest.pagination = None;
    let serialized = serde_json::to_value(&manifest).expect("serialize");
    assert!(
        serialized.get("pagination").is_none(),
        "pagination: None must be omitted during serialization"
    );

    // Exceeding maxLength / maxItems bounds must be rejected by validate_with_options
    let mut too_many_cols = manifest.clone();
    too_many_cols.collections = (0..65).map(|i| format!("col-{i}")).collect();
    assert!(too_many_cols.validate().is_err());

    let mut too_many_hosts = manifest.clone();
    too_many_hosts.endpoint.allowed_hosts =
        (0..33).map(|i| format!("host{i}.example.com")).collect();
    assert!(too_many_hosts.validate().is_err());

    let mut too_long_name = manifest.clone();
    too_long_name.name = "A".repeat(121);
    assert!(too_long_name.validate().is_err());

    let mut too_many_keys = manifest;
    too_many_keys.result_mapping.download_asset_keys =
        (0..33).map(|i| format!("key_{i}")).collect();
    assert!(too_many_keys.validate().is_err());
}

#[test]
fn p2_2_parse_geojson_geometry_fails_closed_on_invalid_coords_and_holes() {
    let aoi = AoiPolygon::from_exterior(vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]])
        .expect("aoi");

    // Polygon with out-of-bounds longitude vertex (999.0) must fail closed
    let bad_vertex = json!({
        "type": "Polygon",
        "coordinates": [[[1.0, 1.0], [999.0, 1.0], [5.0, 5.0], [1.0, 5.0], [1.0, 1.0]]]
    });
    assert!(
        !local_polygon_intersects_item(&aoi, Some([1.0, 1.0, 5.0, 5.0]), Some(&bad_vertex))
            .intersects,
        "geometry with out-of-bounds vertex must fail closed"
    );

    // Polygon with malformed hole ring (only 2 vertices) must fail closed instead of dropping hole
    let bad_hole = json!({
        "type": "Polygon",
        "coordinates": [
            [[1.0, 1.0], [5.0, 1.0], [5.0, 5.0], [1.0, 5.0], [1.0, 1.0]],
            [[2.0, 2.0], [3.0, 3.0]]
        ]
    });
    assert!(
        !local_polygon_intersects_item(&aoi, Some([1.0, 1.0, 5.0, 5.0]), Some(&bad_hole))
            .intersects,
        "geometry with malformed hole ring must fail closed"
    );
}

#[test]
fn p2_3_manifest_loader_rejects_parent_dir_traversal_components() {
    let err = security::check_no_symlink_ancestors(Path::new("../outside.json"))
        .expect_err("relative path with '..' must be rejected");
    assert!(matches!(err, DeclarativeCatalogError::SecurityViolation(_)));

    let mut reg = CatalogPluginRegistry::new();
    let err = reg
        .load_dir(Path::new("sub/../dir"))
        .expect_err("load_dir with '..' component must be rejected");
    assert!(matches!(err, DeclarativeCatalogError::SecurityViolation(_)));
}

// ==========================================================================
// Codex P2 Review Regression Tests
// ==========================================================================

#[test]
fn codex_p2_1_http_template_validates_bbox_placeholders_on_executed_template_only() {
    let mut base = builtin_catalog_manifests().expect("builtins")[0].clone();
    base.protocol = CatalogProtocol::HttpJsonTemplate;
    base.endpoint.method = Some(HttpMethod::Get);

    // 1. search_path has bbox placeholders, but executed query_template omits them -> MUST FAIL
    let mut bypassed = base.clone();
    bypassed.endpoint.search_path = Some("/legacy?bbox={west},{south},{east},{north}".to_owned());
    bypassed.endpoint.query_template = Some("/catalog?limit={limit}".to_owned());
    let err = bypassed.validate().expect_err(
        "query_template without bbox placeholders must fail even if search_path has them",
    );
    assert!(matches!(err, DeclarativeCatalogError::InvalidManifest(_)));

    // 2. query_template has bbox placeholders, search_path has none -> MUST PASS
    let mut valid_qt = base.clone();
    valid_qt.endpoint.search_path = Some("/legacy".to_owned());
    valid_qt.endpoint.query_template =
        Some("/catalog?bbox={west},{south},{east},{north}&limit={limit}".to_owned());
    valid_qt
        .validate()
        .expect("valid query_template with bbox placeholders should pass");

    // 3. query_template omitted, search_path has bbox placeholders -> MUST PASS
    let mut valid_sp = base.clone();
    valid_sp.endpoint.search_path =
        Some("/catalog?bbox={west},{south},{east},{north}&limit={limit}".to_owned());
    valid_sp.endpoint.query_template = None;
    valid_sp
        .validate()
        .expect("search_path fallback with bbox placeholders should pass");

    // 4. Unsafe search_path still rejected even when query_template is valid
    let mut unsafe_sp = base;
    unsafe_sp.endpoint.search_path = Some("/../escape".to_owned());
    unsafe_sp.endpoint.query_template =
        Some("/catalog?bbox={west},{south},{east},{north}".to_owned());
    let err = unsafe_sp
        .validate()
        .expect_err("path traversal in search_path must still be rejected");
    assert!(matches!(err, DeclarativeCatalogError::InvalidManifest(_)));
}

#[test]
fn codex_p2_2_stac_deduplicates_by_collection_and_id_after_intersection_filter() {
    // AOI covers [0..2, 0..2].
    let aoi = AoiPolygon::from_exterior(vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]])
        .expect("valid AOI");

    let stac_response = json!({
        "type": "FeatureCollection",
        "features": [
            {
                // Non-intersecting item in col-a sharing id "shared-01" MUST NOT suppress col-b
                "id": "shared-01",
                "collection": "col-a",
                "bbox": [5.0, 5.0, 6.0, 6.0],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[5.0, 5.0], [6.0, 5.0], [6.0, 6.0], [5.0, 6.0], [5.0, 5.0]]]
                }
            },
            {
                // Intersecting item in col-b with the same id "shared-01" MUST be kept
                "id": "shared-01",
                "collection": "col-b",
                "bbox": [0.5, 0.5, 1.5, 1.5],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[0.5, 0.5], [1.5, 0.5], [1.5, 1.5], [0.5, 1.5], [0.5, 0.5]]]
                }
            },
            {
                // Intersecting item in col-a with id "shared-02"
                "id": "shared-02",
                "collection": "col-a",
                "bbox": [0.2, 0.2, 1.0, 1.0],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[0.2, 0.2], [1.0, 0.2], [1.0, 1.0], [0.2, 1.0], [0.2, 0.2]]]
                }
            },
            {
                // Distinct collection col-b sharing id "shared-02" MUST also be kept
                "id": "shared-02",
                "collection": "col-b",
                "bbox": [1.0, 1.0, 1.8, 1.8],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[1.0, 1.0], [1.8, 1.0], [1.8, 1.8], [1.0, 1.8], [1.0, 1.0]]]
                }
            },
            {
                // Exact duplicate (col-b, "shared-02") MUST be deduplicated
                "id": "shared-02",
                "collection": "col-b",
                "bbox": [1.0, 1.0, 1.8, 1.8],
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[1.0, 1.0], [1.8, 1.0], [1.8, 1.8], [1.0, 1.8], [1.0, 1.0]]]
                }
            }
        ]
    });

    let (addr, server_handle) =
        spawn_tokio_loopback_server(vec![http_json_response(&stac_response.to_string())]);

    let mut manifest = loopback_stac_manifest("multi-col-dedup", format!("http://{addr}"));
    manifest.collections = vec!["col-a".to_owned(), "col-b".to_owned()];

    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(manifest, true)
        .expect("register multi-col plugin");

    let engine = DeclarativeCatalogEngine::new(
        registry,
        SecurityConfig {
            allow_loopback_http: true,
            proxy_policy: ProxyPolicy::Direct,
            ..Default::default()
        },
    );

    let result = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "multi-col-dedup".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec!["col-a".to_owned(), "col-b".to_owned()],
            limit: Some(10),
            cursor: None,
            strict_local_intersection: true,
        })
        .expect("execute multi-collection search");
    let _ = server_handle.join();

    assert_eq!(result.filtered_out_count, 1);
    let pairs: Vec<(Option<&str>, &str)> = result
        .items
        .iter()
        .map(|i| (i.collection.as_deref(), i.id.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (Some("col-b"), "shared-01"),
            (Some("col-a"), "shared-02"),
            (Some("col-b"), "shared-02"),
        ]
    );
}

#[test]
fn codex_p2_3_omitted_pagination_disables_cursor_extraction_and_transmission() {
    let next_href = mk_url(
        "https",
        "planetarycomputer.microsoft.com",
        "/api/stac/v1/search?token=should_not_emit",
    );
    let stac_response = json!({
        "type": "FeatureCollection",
        "features": [],
        "context": {
            "next": "context_tok_2"
        },
        "links": [
            {
                "rel": "next",
                "href": next_href,
                "body": {
                    "token": "body_tok_2"
                }
            }
        ]
    });
    let http_response = json!({
        "results": [],
        "pagination": {
            "next_cursor": "http_tok_2"
        }
    });

    let (addr, server_handle) = spawn_tokio_loopback_server(vec![
        http_json_response(&stac_response.to_string()),
        http_json_response(&http_response.to_string()),
    ]);

    let mut stac_manifest = loopback_stac_manifest("no-pag-stac", format!("http://{addr}"));
    stac_manifest.pagination = None;

    let http_manifest = DeclarativeCatalogManifest {
        schema_version: DECLARATIVE_CATALOG_SCHEMA_VERSION.to_owned(),
        id: "no-pag-http".to_owned(),
        name: "No Pagination HTTP Template".to_owned(),
        provider: "TestHttp".to_owned(),
        domain: "elevation".to_owned(),
        vertical_datum: None,
        license: "CC-BY-4.0".to_owned(),
        description: None,
        protocol: CatalogProtocol::HttpJsonTemplate,
        endpoint: EndpointSpec {
            base_url: format!("http://{addr}"),
            search_path: None,
            method: Some(HttpMethod::Get),
            allowed_hosts: vec!["127.0.0.1".to_owned()],
            query_template: Some(
                "/catalog?bbox={west},{south},{east},{north}&cursor={cursor}".to_owned(),
            ),
            headers: BTreeMap::new(),
        },
        auth: AuthSpec::None,
        query_policy: QueryPolicy {
            bbox_first: true,
            max_limit: 25,
            supports_datetime: false,
            supports_collections: false,
        },
        result_mapping: ResultMapping {
            items_path: "results".to_owned(),
            id: "id".to_owned(),
            collection: None,
            datetime: None,
            bbox: None,
            geometry: None,
            assets_path: None,
            download_asset_keys: vec![],
            cloud_cover: None,
            next_cursor_path: Some("pagination.next_cursor".to_owned()),
        },
        pagination: None,
        collections: vec!["dem".to_owned()],
    };

    let mut registry = CatalogPluginRegistry::new();
    registry
        .register_with_options(stac_manifest, true)
        .expect("reg stac");
    registry
        .register_with_options(http_manifest, true)
        .expect("reg http");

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

    let stac_res = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "no-pag-stac".to_owned(),
            aoi: aoi.clone(),
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: Some("ignored_tok".to_owned()),
            strict_local_intersection: true,
        })
        .expect("stac search with omitted pagination");
    assert!(
        stac_res.next_cursor.is_none(),
        "omitted pagination must not advertise next_cursor even when links[rel=next] and context.next exist"
    );

    let http_res = engine
        .search(&DeclarativeCatalogQuery {
            plugin_id: "no-pag-http".to_owned(),
            aoi,
            start_datetime: None,
            end_datetime: None,
            collections: vec![],
            limit: Some(5),
            cursor: Some("ignored_tok".to_owned()),
            strict_local_intersection: true,
        })
        .expect("http search with omitted pagination");
    assert!(
        http_res.next_cursor.is_none(),
        "omitted pagination must not advertise next_cursor for http_json_template"
    );

    let captured = server_handle.join().expect("join server");
    assert_eq!(captured.len(), 2);
    let stac_body: Value = serde_json::from_str(&captured[0].body).expect("stac body");
    assert!(stac_body.get("token").is_none());
    assert!(
        !captured[1].request_line.contains("ignored_tok"),
        "omitted pagination must not serialize cursor into http_json_template request: {}",
        captured[1].request_line
    );
}
