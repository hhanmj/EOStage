use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use insar_core::CatalogSearchQuery;
use insar_provider::cdse::loopback_client::LoopbackODataClient;
use serde_json::json;
use url::Url;

struct ScriptedODataServer {
    endpoint: Url,
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ScriptedODataServer {
    fn new(responses: Vec<(Duration, Vec<u8>)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener
            .set_nonblocking(true)
            .expect("configure nonblocking loopback listener");
        let addr = listener.local_addr().expect("loopback addr");
        let endpoint = Url::parse(&format!("http://{addr}/odata/v1/")).expect("loopback url");
        let requests = Arc::new(AtomicUsize::new(0));
        let requests_clone = Arc::clone(&requests);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let mut index = 0;
            while index < responses.len() && !stop_worker.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        requests_clone.fetch_add(1, Ordering::SeqCst);
                        let _ = drain_http_request(&mut stream);
                        let (delay, raw_response) = &responses[index];
                        if !delay.is_zero() {
                            let deadline = std::time::Instant::now() + *delay;
                            while !stop_worker.load(Ordering::Acquire) {
                                let now = std::time::Instant::now();
                                if now >= deadline {
                                    break;
                                }
                                let remaining = deadline.saturating_duration_since(now);
                                thread::sleep(remaining.min(Duration::from_millis(10)));
                            }
                        }
                        if stop_worker.load(Ordering::Acquire) {
                            break;
                        }
                        let _ = stream.write_all(raw_response);
                        let _ = stream.flush();
                        index += 1;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn endpoint(&self) -> &str {
        self.endpoint.as_str()
    }

    fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    fn finish(mut self) -> usize {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.requests.load(Ordering::SeqCst)
    }
}

impl Drop for ScriptedODataServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn drain_http_request(stream: &mut TcpStream) -> Vec<u8> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buf.extend_from_slice(&chunk[..read]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    buf
}

fn http_response(status: &str, extra_headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    raw.push_str("\r\n");
    let mut bytes = raw.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn sentinel2_query(limit: u64) -> CatalogSearchQuery {
    serde_json::from_value(json!({
        "logical_dataset": "optical.sentinel-2.l2a",
        "provider_id": "copernicus.dataspace.odata",
        "native_collection_id": "SENTINEL-2",
        "aoi_geojson": {
            "type": "Polygon",
            "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 30.0]]]
        },
        "cursor": null,
        "result_limit": limit,
        "filters": {
            "product_type": "S2MSI2A",
            "cloud_cover_lte": 20.0,
            "datetime": {
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-01-31T23:59:59Z"
            }
        }
    }))
    .expect("valid Sentinel-2 query")
}

fn sample_odata_record(uuid: &str, name: &str) -> serde_json::Value {
    json!({
        "Id": uuid,
        "Name": name,
        "Collection": "SENTINEL-2",
        "ContentLength": 1048576,
        "ContentDate": {
            "Start": "2026-01-10T03:00:01.000Z",
            "End": "2026-01-10T03:05:01.000Z"
        },
        "GeoFootprint": {
            "type": "Polygon",
            "coordinates": [[[110.1, 30.1], [110.9, 30.1], [110.9, 30.9], [110.1, 30.9], [110.1, 30.1]]]
        },
        "Checksum": [
            { "Algorithm": "MD5", "Value": "0123456789abcdef0123456789abcdef" }
        ],
        "Attributes": [
            { "Name": "productType", "Value": "S2MSI2A" },
            { "Name": "cloudCover", "Value": 3.5 }
        ]
    })
}

#[test]
fn cdse_odata_429_preserves_bounded_retry_after_and_is_cancellable() {
    let server = ScriptedODataServer::new(vec![
        (
            Duration::ZERO,
            http_response("429 Too Many Requests", &[("Retry-After", "7")], b"{}"),
        ),
        (
            Duration::ZERO,
            http_response("429 Too Many Requests", &[("Retry-After", "9999")], b"{}"),
        ),
    ]);
    let client =
        LoopbackODataClient::new(server.endpoint(), Duration::from_secs(2)).expect("client");

    let bounded = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect_err("429 must fail with rate limited");
    assert_eq!(bounded.code, "CDSE_ODATA_HTTP_RATE_LIMITED");
    assert_eq!(bounded.debug_context.get("status_code"), Some(&json!(429)));
    assert_eq!(
        bounded.debug_context.get("retry_after_seconds"),
        Some(&json!(7))
    );

    let oversized = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect_err("429 with oversized Retry-After");
    assert_eq!(oversized.code, "CDSE_ODATA_HTTP_RATE_LIMITED");
    assert!(
        oversized.debug_context.get("retry_after_seconds").is_none(),
        "Retry-After above upper bound must not be propagated"
    );
    assert_eq!(server.finish(), 2);

    // Pre-request and in-flight cancellation must terminate promptly.
    let slow_server = ScriptedODataServer::new(vec![(
        Duration::from_secs(3),
        http_response("429 Too Many Requests", &[("Retry-After", "10")], b"{}"),
    )]);
    let slow_client =
        LoopbackODataClient::new(slow_server.endpoint(), Duration::from_secs(5)).expect("client");
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&cancel_flag);
    let cancel_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        trigger.store(true, Ordering::SeqCst);
    });
    let cancelled = slow_client
        .search_all(&sentinel2_query(2), &|| cancel_flag.load(Ordering::SeqCst))
        .expect_err("in-flight cancellation must abort");
    assert_eq!(cancelled.code, "CDSE_ODATA_CANCELLED");
    cancel_thread.join().expect("join cancel thread");
}

#[test]
fn cdse_odata_503_maintenance_is_classified_as_server_error_never_auth_error() {
    let server = ScriptedODataServer::new(vec![(
        Duration::ZERO,
        http_response(
            "503 Service Unavailable",
            &[("Retry-After", "15")],
            b"{\"detail\":\"maintenance window\"}",
        ),
    )]);
    let client =
        LoopbackODataClient::new(server.endpoint(), Duration::from_secs(2)).expect("client");

    let err = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect_err("503 must return server error");
    assert_eq!(err.code, "CDSE_ODATA_HTTP_SERVER");
    assert_ne!(err.code, "CDSE_ODATA_HTTP_UNAUTHORIZED");
    assert_ne!(err.code, "CDSE_ODATA_HTTP_FORBIDDEN");
    assert_eq!(err.debug_context.get("status_code"), Some(&json!(503)));
    assert_eq!(
        err.debug_context.get("retry_after_seconds"),
        Some(&json!(15))
    );
    assert_eq!(server.finish(), 1);
}

#[test]
fn cdse_odata_401_and_403_do_not_retry_and_do_not_leak_secrets() {
    let server = ScriptedODataServer::new(vec![
        (
            Duration::ZERO,
            http_response(
                "401 Unauthorized",
                &[],
                b"{\"error\":\"invalid bearer token=super-secret-value\"}",
            ),
        ),
        (
            Duration::ZERO,
            http_response(
                "403 Forbidden",
                &[],
                b"{\"error\":\"forbidden password=top-secret-password\"}",
            ),
        ),
    ]);
    let client =
        LoopbackODataClient::new(server.endpoint(), Duration::from_secs(2)).expect("client");

    let err_401 = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect_err("401 must fail immediately");
    assert_eq!(err_401.code, "CDSE_ODATA_HTTP_UNAUTHORIZED");
    assert_eq!(server.request_count(), 1, "401 must not retry");
    let serialized_401 = format!("{err_401:?}");
    assert!(!serialized_401.contains("super-secret-value"));

    let err_403 = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect_err("403 must fail immediately");
    assert_eq!(err_403.code, "CDSE_ODATA_HTTP_FORBIDDEN");
    assert_eq!(server.finish(), 2, "403 must not retry");
    let serialized_403 = format!("{err_403:?}");
    assert!(!serialized_403.contains("top-secret-password"));
}

#[test]
fn cdse_odata_distinguishes_genuine_empty_results_from_503_and_timeout() {
    let empty_body = serde_json::to_vec(&json!({
        "@odata.count": 0,
        "value": []
    }))
    .expect("empty json");
    let server = ScriptedODataServer::new(vec![
        (Duration::ZERO, http_response("200 OK", &[], &empty_body)),
        (
            Duration::ZERO,
            http_response("503 Service Unavailable", &[], b"{}"),
        ),
        (
            Duration::from_millis(400),
            http_response("200 OK", &[], &empty_body),
        ),
    ]);
    let client =
        LoopbackODataClient::new(server.endpoint(), Duration::from_millis(150)).expect("client");

    let empty_ok = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect("genuine empty response must succeed");
    assert!(empty_ok.products.is_empty());
    assert!(empty_ok.next_cursor.is_none());
    assert_eq!(empty_ok.stats.matched_count, Some(0));
    assert_eq!(empty_ok.stats.fetched_record_count, 0);

    let err_503 = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect_err("503 must never be confused with empty results");
    assert_eq!(err_503.code, "CDSE_ODATA_HTTP_SERVER");

    let err_timeout = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect_err("timeout must never be confused with empty results");
    assert_eq!(err_timeout.code, "CDSE_ODATA_TIMEOUT");
    assert_eq!(server.finish(), 3);
}

#[test]
fn cdse_odata_multipage_page_two_failure_is_never_marked_complete() {
    struct StopOnDrop {
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    listener
        .set_nonblocking(true)
        .expect("configure nonblocking multipage listener");
    let addr = listener.local_addr().expect("loopback addr");
    let endpoint = Url::parse(&format!("http://{addr}/odata/v1/")).expect("loopback url");
    let origin = format!("http://{addr}");
    let page2_503 = http_response("503 Service Unavailable", &[("Retry-After", "5")], b"{}");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);

    let accept_next = |listener: &TcpListener, stop_flag: &AtomicBool| -> Option<TcpStream> {
        while !stop_flag.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    return Some(stream);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => return None,
            }
        }
        None
    };

    let server_handle = thread::spawn(move || {
        // Page 1: echo the incoming query scope with $skip=1 so OData continuation validation passes.
        if let Some(mut stream) = accept_next(&listener, &stop_worker) {
            let req = drain_http_request(&mut stream);
            let req_str = String::from_utf8_lossy(&req);
            let target = req_str
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .nth(1)
                .unwrap_or("/odata/v1/Products");
            let parsed = Url::parse(&format!("{origin}{target}")).expect("req url");
            let mut next_url = parsed.clone();
            next_url.query_pairs_mut().clear().extend_pairs(
                parsed
                    .query_pairs()
                    .filter(|(k, _)| k != "$skip")
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .chain(std::iter::once(("$skip".to_owned(), "1".to_owned()))),
            );
            let page1_body = serde_json::to_vec(&json!({
                "@odata.count": 2,
                "@odata.nextLink": next_url.as_str(),
                "value": [
                    sample_odata_record(
                        "00000000-0000-4000-8000-000000000011",
                        "S2A_MSIL2A_20260110T030001_N0511_R032_T50TMK_20260110T060000.SAFE"
                    )
                ]
            }))
            .expect("page1 json");
            let page1_200 = http_response("200 OK", &[], &page1_body);
            let _ = stream.write_all(&page1_200);
            let _ = stream.flush();
        }
        // Page 2: fail with 503 maintenance.
        if let Some(mut stream) = accept_next(&listener, &stop_worker) {
            let _ = drain_http_request(&mut stream);
            let _ = stream.write_all(&page2_503);
            let _ = stream.flush();
        }
    });
    let _server_guard = StopOnDrop {
        stop,
        handle: Some(server_handle),
    };

    let client =
        LoopbackODataClient::new(endpoint.as_str(), Duration::from_secs(2)).expect("client");
    let err = client
        .search_all(&sentinel2_query(2), &|| false)
        .expect_err("page 2 failure must fail and never return a complete result");
    assert_eq!(err.code, "CDSE_ODATA_HTTP_SERVER");
    assert_eq!(err.debug_context.get("status_code"), Some(&json!(503)));
}
