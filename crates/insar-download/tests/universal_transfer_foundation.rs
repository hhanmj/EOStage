//! Comprehensive deterministic unit and high-RTT loopback A/B tests for
//! the universal transfer foundation (credential-isolated redirects, single-flight
//! presigned 401/403 re-sign, CDSE domain hard caps + AIMD 429 backoff, unlocked
//! strict checksummed segmented concurrency, legacy checkpoint upgrade, and
//! non-sparse ExFAT zero-fill-freeze protection).

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use insar_core::DownloadOutcome;
use insar_download::{
    part_path, DiskStagingMode, DomainProfile, ExpectedChecksum, HostConcurrencyTracker,
    HttpTransfer, PresignedCacheKey, PresignedUrlCache, TransferAuth, TransferOptions,
    TransferRequest, TransferUpdate,
};
use reqwest::header::HeaderMap;
use reqwest::Url;
use sha2::{Digest, Sha256};

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn make_payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 17) % 251) as u8).collect()
}

fn parse_range(req: &str, total: usize) -> Option<(usize, usize)> {
    let line = req
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("range:"))?;
    let spec = line
        .split_once(':')?
        .1
        .trim()
        .strip_prefix("bytes=")?
        .trim();
    let (s, e) = spec.split_once('-')?;
    let start: usize = s.parse().ok()?;
    let end = if e.is_empty() {
        total - 1
    } else {
        e.parse::<usize>().ok()?.min(total - 1)
    };
    (start <= end && start < total).then_some((start, end))
}

fn read_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0_u8; 1024];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16 * 1024 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "insar-universal-xfer-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// High-RTT Range loopback server simulating cross-ocean latency per request and per chunk.
struct HighRttRangeServer {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    range_requests: Arc<AtomicUsize>,
    max_concurrent: Arc<AtomicUsize>,
}

impl HighRttRangeServer {
    fn start(
        payload: Arc<Vec<u8>>,
        etag: &'static str,
        rtt_per_chunk: Duration,
        chunk_bytes: usize,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let range_requests = Arc::new(AtomicUsize::new(0));
        let rr_bg = Arc::clone(&range_requests);
        let max_concurrent = Arc::new(AtomicUsize::new(0));
        let mc_bg = Arc::clone(&max_concurrent);
        let cur_concurrent = Arc::new(AtomicUsize::new(0));
        let cc_bg = Arc::clone(&cur_concurrent);

        let handle = thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let req = read_request(&mut stream);
                        if req.is_empty() {
                            continue;
                        }
                        let data = Arc::clone(&payload);
                        let rr = Arc::clone(&rr_bg);
                        let mc = Arc::clone(&mc_bg);
                        let cc = Arc::clone(&cc_bg);
                        workers.push(thread::spawn(move || {
                            let active = cc.fetch_add(1, Ordering::SeqCst) + 1;
                            mc.fetch_max(active, Ordering::SeqCst);
                            let total = data.len();
                            if let Some((start, end)) = parse_range(&req, total) {
                                rr.fetch_add(1, Ordering::SeqCst);
                                let slice = &data[start..=end];
                                let hdr = format!(
                                    "HTTP/1.1 206 Partial Content\r\n\
                                     ETag: \"{etag}\"\r\n\
                                     Accept-Ranges: bytes\r\n\
                                     Content-Range: bytes {start}-{end}/{total}\r\n\
                                     Content-Length: {}\r\n\
                                     Connection: close\r\n\r\n",
                                    slice.len()
                                );
                                let _ = stream.write_all(hdr.as_bytes());
                                for chunk in slice.chunks(chunk_bytes.max(1)) {
                                    thread::sleep(rtt_per_chunk);
                                    if stream.write_all(chunk).is_err() {
                                        break;
                                    }
                                }
                            } else {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\n\
                                     ETag: \"{etag}\"\r\n\
                                     Accept-Ranges: bytes\r\n\
                                     Content-Length: {total}\r\n\
                                     Connection: close\r\n\r\n"
                                );
                                let _ = stream.write_all(hdr.as_bytes());
                                for chunk in data.chunks(chunk_bytes.max(1)) {
                                    thread::sleep(rtt_per_chunk);
                                    if stream.write_all(chunk).is_err() {
                                        break;
                                    }
                                }
                            }
                            let _ = stream.flush();
                            cc.fetch_sub(1, Ordering::SeqCst);
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });
        Self {
            url: format!("http://{addr}/swot_l2.nc"),
            stop,
            handle: Some(handle),
            range_requests,
            max_concurrent,
        }
    }

    fn finish(mut self) -> (usize, usize) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        (
            self.range_requests.load(Ordering::SeqCst),
            self.max_concurrent.load(Ordering::SeqCst),
        )
    }
}

#[test]
fn cross_host_redirect_strips_authorization_and_cookie_completely() {
    let temp = TempDir::new("redirect-strip");
    let payload = Arc::new(make_payload(64 * 1024));
    let expected_sha = sha256_hex(&payload);

    // "CDN" server on a distinct loopback port records every header it receives.
    let cdn_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let cdn_addr = cdn_listener.local_addr().unwrap();
    let cdn_headers = Arc::new(Mutex::new(Vec::<String>::new()));
    let cdn_hdrs_bg = Arc::clone(&cdn_headers);
    let cdn_body = Arc::clone(&payload);
    let cdn_stop = Arc::new(AtomicBool::new(false));
    let cdn_stop_bg = Arc::clone(&cdn_stop);
    cdn_listener.set_nonblocking(true).unwrap();
    let cdn_srv = thread::spawn(move || {
        let mut workers = Vec::new();
        while !cdn_stop_bg.load(Ordering::Relaxed) {
            match cdn_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let req = read_request(&mut stream);
                    if req.is_empty() {
                        continue;
                    }
                    cdn_hdrs_bg.lock().unwrap().push(req.clone());
                    let data = Arc::clone(&cdn_body);
                    workers.push(thread::spawn(move || {
                        let total = data.len();
                        let Some((s, e)) = parse_range(&req, total) else {
                            return;
                        };
                        let slice = &data[s..=e];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\n\
                             ETag: \"cdn-v1\"\r\n\
                             Content-Range: bytes {s}-{e}/{total}\r\n\
                             Content-Length: {}\r\n\
                             Connection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(slice);
                        let _ = stream.flush();
                    }));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    // Origin server issues Set-Cookie + 307 redirect to distinct CDN port.
    let origin_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin_addr = origin_listener.local_addr().unwrap();
    let origin_stop = Arc::new(AtomicBool::new(false));
    let origin_stop_bg = Arc::clone(&origin_stop);
    origin_listener.set_nonblocking(true).unwrap();
    let origin_srv = thread::spawn(move || {
        while !origin_stop_bg.load(Ordering::Relaxed) {
            match origin_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let req = read_request(&mut stream);
                    if req.is_empty() {
                        continue;
                    }
                    let resp = format!(
                        "HTTP/1.1 307 Temporary Redirect\r\n\
                         Set-Cookie: session=topsecret-cookie-value; Path=/\r\n\
                         Location: http://{cdn_addr}/object.bin?Expires=4102444800\r\n\
                         Content-Length: 0\r\n\
                         Connection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });

    let dest = temp.0.join("redirected.bin");
    let transfer = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(4)
    .with_segment_threshold_bytes(16 * 1024)
    .with_ssd_staging(false, false, None);

    let req = TransferRequest::new(
        "t-redir",
        "i-redir",
        &format!("http://{origin_addr}/granule.bin"),
        dest.clone(),
        Some(payload.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(
        ExpectedChecksum::new("sha256", &expected_sha).unwrap(),
    ))
    .with_strict_part_context(true);

    let auth = TransferAuth::bearer("topsecret-bearer-token").unwrap();
    let result = transfer.download_authenticated(&req, &auth, &|| false, &|| false, &mut |_| {});

    origin_stop.store(true, Ordering::Relaxed);
    cdn_stop.store(true, Ordering::Relaxed);
    let _ = origin_srv.join();
    let _ = cdn_srv.join();

    assert_eq!(
        result.outcome,
        DownloadOutcome::Completed,
        "{:?}",
        result.failure
    );
    assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);

    let seen_cdn = cdn_headers.lock().unwrap();
    assert!(
        !seen_cdn.is_empty(),
        "CDN must receive redirected Range requests"
    );
    for req_text in seen_cdn.iter() {
        let lower = req_text.to_ascii_lowercase();
        assert!(
            !lower.contains("authorization:"),
            "Authorization header leaked to third-party CDN: {req_text}"
        );
        assert!(
            !lower.contains("topsecret-bearer-token"),
            "Bearer secret leaked to third-party CDN: {req_text}"
        );
        assert!(
            !lower.contains("cookie:"),
            "Cookie header leaked to third-party CDN: {req_text}"
        );
        assert!(
            !lower.contains("topsecret-cookie-value"),
            "Session cookie leaked to third-party CDN: {req_text}"
        );
    }
}

#[test]
fn strict_part_context_unlocks_segmented_concurrency_and_achieves_3x_speedup_over_single_stream() {
    let temp = TempDir::new("swot-ab");
    let payload = Arc::new(make_payload(1024 * 1024));
    let expected_sha = sha256_hex(&payload);
    let checksum = ExpectedChecksum::new("sha256", &expected_sha).unwrap();

    // Baseline A: single-stream (1 segment) under high RTT (16ms per 32 KiB chunk => ~512ms).
    let srv_a = HighRttRangeServer::start(
        Arc::clone(&payload),
        "swot-etag",
        Duration::from_millis(16),
        32 * 1024,
    );
    let dest_a = temp.0.join("single.nc");
    let engine_a = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(10),
        chunk_size: 32 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(1)
    .with_segment_threshold_bytes(64 * 1024)
    .with_ssd_staging(false, false, None);
    let req_a = TransferRequest::new(
        "t-a",
        "i-a",
        &srv_a.url,
        dest_a.clone(),
        Some(payload.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum.clone()))
    .with_strict_part_context(true);
    let t0 = Instant::now();
    let res_a = engine_a.download(&req_a, &|| false, &|| false, &mut |_| {});
    let dur_a = t0.elapsed();
    let _ = srv_a.finish();
    assert_eq!(
        res_a.outcome,
        DownloadOutcome::Completed,
        "{:?}",
        res_a.failure
    );
    assert_eq!(sha256_hex(&fs::read(&dest_a).unwrap()), expected_sha);

    // Candidate B: strict_part_context = true unlocked to 8 segments!
    let srv_b = HighRttRangeServer::start(
        Arc::clone(&payload),
        "swot-etag",
        Duration::from_millis(16),
        32 * 1024,
    );
    let dest_b = temp.0.join("segmented.nc");
    let engine_b = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(10),
        chunk_size: 32 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(8)
    .with_segment_threshold_bytes(64 * 1024)
    .with_ssd_staging(false, false, None);
    let req_b = TransferRequest::new(
        "t-b",
        "i-b",
        &srv_b.url,
        dest_b.clone(),
        Some(payload.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum))
    .with_strict_part_context(true);
    let t1 = Instant::now();
    let res_b = engine_b.download(&req_b, &|| false, &|| false, &mut |_| {});
    let dur_b = t1.elapsed();
    let (range_reqs, max_conc) = srv_b.finish();
    assert_eq!(
        res_b.outcome,
        DownloadOutcome::Completed,
        "{:?}",
        res_b.failure
    );
    assert_eq!(sha256_hex(&fs::read(&dest_b).unwrap()), expected_sha);
    assert_eq!(engine_b.segmented_transfers_count(), 1);
    assert!(
        range_reqs >= 8,
        "expected >=8 Range requests, got {range_reqs}"
    );
    assert!(
        max_conc >= 4,
        "expected >=4 concurrent Range streams, got {max_conc}"
    );

    // Verify `.sha256` sidecar written cleanly for strict transfer.
    let sidecar_path = PathBuf::from(format!("{}.sha256", dest_b.display()));
    let sidecar = fs::read_to_string(sidecar_path).unwrap();
    assert!(sidecar.starts_with(&expected_sha));

    let speedup = dur_a.as_secs_f64() / dur_b.as_secs_f64().max(1e-6);
    eprintln!(
        "HIGH_RTT_AB_BENCHMARK single_ms={} segmented_8_ms={} speedup={speedup:.2}x max_conc={max_conc} range_reqs={range_reqs}",
        dur_a.as_millis(),
        dur_b.as_millis(),
    );
    assert!(
        speedup >= 3.0,
        "expected >=3.0x speedup for strict segmented 8-way vs single-stream, got {speedup:.2}x (single={}ms, seg={}ms)",
        dur_a.as_millis(),
        dur_b.as_millis()
    );
}

#[test]
fn non_sparse_exfat_skips_set_len_and_completes_with_exact_sha256_and_resume() {
    let temp = TempDir::new("exfat-seq");
    let payload = Arc::new(make_payload(512 * 1024));
    let expected_sha = sha256_hex(&payload);
    let checksum = ExpectedChecksum::new("sha256", &expected_sha).unwrap();
    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "exfat-etag",
        Duration::from_millis(8),
        32 * 1024,
    );

    let dest = temp.0.join("nisar_exfat.h5");
    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(4)
    .with_segment_threshold_bytes(64 * 1024)
    .with_volume_sparse_override(Some(false))
    .with_ssd_staging(false, false, None);

    let req = TransferRequest::new(
        "t-exfat",
        "i-exfat",
        &srv.url,
        dest.clone(),
        Some(payload.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum))
    .with_strict_part_context(true);

    let cancel = Arc::new(AtomicBool::new(false));
    let saw_zero_len_part = Arc::new(AtomicBool::new(false));
    let cancel_cb = Arc::clone(&cancel);
    let zero_cb = Arc::clone(&saw_zero_len_part);
    let dest_cb = dest.clone();

    let first = engine.download(
        &req,
        &|| cancel_cb.load(Ordering::Relaxed),
        &|| false,
        &mut |upd| {
            if let TransferUpdate::Progress(p) = upd {
                if p.bytes_completed >= 64 * 1024 {
                    if let Ok(meta) = fs::metadata(part_path(&dest_cb)) {
                        if meta.len() == 0 {
                            zero_cb.store(true, Ordering::Release);
                        }
                    }
                    cancel_cb.store(true, Ordering::Release);
                }
            }
        },
    );
    assert_eq!(first.outcome, DownloadOutcome::Interrupted);
    assert!(
        saw_zero_len_part.load(Ordering::Acquire),
        "non-sparse ExFAT path must NEVER preallocate .part via set_len(total_length)"
    );
    assert_eq!(
        engine.last_disk_staging_mode(),
        DiskStagingMode::SequentialExfatSafe
    );
    assert!(engine.set_len_skipped_non_sparse_count() >= 1);

    // Resume to completion and verify exact SHA-256!
    let second = engine.download(&req, &|| false, &|| false, &mut |_| {});
    let _ = srv.finish();
    assert_eq!(
        second.outcome,
        DownloadOutcome::Completed,
        "{:?}",
        second.failure
    );
    assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);
}

#[test]
fn cdse_domain_profile_never_exceeds_four_concurrent_connections_across_tasks() {
    let temp = TempDir::new("cdse-cap");
    let payload = Arc::new(make_payload(256 * 1024));
    let expected_sha = sha256_hex(&payload);
    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "cdse-etag",
        Duration::from_millis(20),
        32 * 1024,
    );
    let tracker = Arc::new(HostConcurrencyTracker::default());
    let mut handles = Vec::new();
    for idx in 0..4 {
        let dest = temp.0.join(format!("cdse_item_{idx}.zip"));
        let url = srv.url.clone();
        let tracker = Arc::clone(&tracker);
        let expected_sha = expected_sha.clone();
        let len = payload.len() as u64;
        handles.push(thread::spawn(move || {
            let engine = HttpTransfer::new(TransferOptions {
                max_attempts: 2,
                backoff: Duration::from_millis(10),
                timeout: Duration::from_secs(10),
                chunk_size: 32 * 1024,
                ..TransferOptions::default()
            })
            .unwrap()
            .with_per_file_segments(8) // Intentionally over-requested!
            .with_segment_threshold_bytes(64 * 1024)
            .with_domain_profile_override(Some(DomainProfile::CdseCopernicus))
            .with_host_concurrency_tracker(tracker)
            .with_ssd_staging(false, false, None);
            let req =
                TransferRequest::new("t-cdse", format!("i-{idx}"), &url, dest.clone(), Some(len))
                    .unwrap();
            let res = engine.download(&req, &|| false, &|| false, &mut |_| {});
            assert_eq!(res.outcome, DownloadOutcome::Completed, "{:?}", res.failure);
            assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let (_reqs, max_conc) = srv.finish();
    assert!(
        max_conc <= 4,
        "CDSE hard guardrail breached: observed {max_conc} concurrent connections (limit is 4)"
    );
}

#[test]
fn single_flight_presigned_cache_prevents_resign_stampede_on_403() {
    let cache = Arc::new(PresignedUrlCache::new());
    let src = Url::parse("https://datapool.asf.alaska.edu/swot.nc").unwrap();
    let key = PresignedCacheKey::new(&src, "asf_earthdata");
    let initial = cache.put(
        key.clone(),
        Url::parse("https://d123.cloudfront.net/swot.nc?Expires=4102444800").unwrap(),
        &HeaderMap::new(),
        Some("\"e1\"".to_owned()),
        Some(1024),
        SystemTime::now(),
    );
    let hits = Arc::new(AtomicUsize::new(0));
    let mut threads = Vec::new();
    for _ in 0..6 {
        let c = Arc::clone(&cache);
        let k = key.clone();
        let h = Arc::clone(&hits);
        threads.push(thread::spawn(move || {
            c.resign_on_auth_rejection::<_, ()>(&k, initial.generation, &|| false, || {
                h.fetch_add(1, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(50));
                Ok(Some((
                    Url::parse("https://d123.cloudfront.net/swot.nc?Expires=4102448400").unwrap(),
                    HeaderMap::new(),
                    Some("\"e1\"".to_owned()),
                    Some(1024),
                )))
            })
            .unwrap()
            .unwrap()
        }));
    }
    let out: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(out.iter().all(|u| u.generation == initial.generation + 1));
}

#[test]
fn legacy_single_stream_checkpoint_upgrades_seamlessly_into_segmented_download() {
    let temp = TempDir::new("legacy-upgrade");
    let payload = Arc::new(make_payload(512 * 1024));
    let expected_sha = sha256_hex(&payload);
    let prefix_len = 128 * 1024;
    let prefix_sha = sha256_hex(&payload[..prefix_len]);
    let checksum = ExpectedChecksum::new("sha256", &expected_sha).unwrap();

    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "legacy-v1",
        Duration::from_millis(4),
        32 * 1024,
    );
    let dest = temp.0.join("legacy_scene.bin");
    let p_path = part_path(&dest);
    fs::write(&p_path, &payload[..prefix_len]).unwrap();
    let mtime = fs::metadata(&p_path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    let meta_path = PathBuf::from(format!("{}.meta.json", p_path.display()));
    let sidecar = serde_json::json!({
        "schema_version": 1,
        "file_len": prefix_len,
        "mtime_secs": mtime.as_secs(),
        "mtime_nanos": mtime.subsec_nanos(),
        "url_sha256": sha256_hex(srv.url.as_bytes()),
        "etag": "\"legacy-v1\"",
        "last_modified": null,
        "segmented": null,
        "expected_size": payload.len(),
        "expected_checksum": ["sha256", expected_sha],
        "part_sha256": prefix_sha,
    });
    fs::write(meta_path, serde_json::to_vec(&sidecar).unwrap()).unwrap();

    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(4)
    .with_segment_threshold_bytes(64 * 1024)
    .with_ssd_staging(false, false, None);

    let req = TransferRequest::new(
        "t-legacy-up",
        "i-legacy-up",
        &srv.url,
        dest.clone(),
        Some(payload.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum))
    .with_strict_part_context(true);

    let res = engine.download(&req, &|| false, &|| false, &mut |_| {});
    let (range_reqs, max_conc) = srv.finish();
    assert_eq!(res.outcome, DownloadOutcome::Completed, "{:?}", res.failure);
    assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);
    assert_eq!(
        engine.segmented_transfers_count(),
        1,
        "legacy single-stream checkpoint must upgrade into segmented concurrency"
    );
    assert!(
        range_reqs >= 2 && max_conc >= 2,
        "range_reqs={range_reqs} max_conc={max_conc}"
    );
}

#[test]
fn truncated_legacy_single_stream_part_is_never_upgraded_or_zero_filled() {
    let temp = TempDir::new("legacy-truncated");
    let payload = Arc::new(make_payload(256 * 1024));
    let expected_sha = sha256_hex(&payload);
    // Sidecar claims 128 KiB, while disk file only holds 64 KiB (corrupt/truncated).
    let claimed_prefix = 128 * 1024;
    let actual_disk_len = 64 * 1024;
    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "legacy-trunc",
        Duration::from_millis(2),
        32 * 1024,
    );
    let dest = temp.0.join("non_strict_scene.bin");
    let p_path = part_path(&dest);
    fs::write(&p_path, &payload[..actual_disk_len]).unwrap();
    let mtime = fs::metadata(&p_path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    let meta_path = PathBuf::from(format!("{}.meta.json", p_path.display()));
    let sidecar = serde_json::json!({
        "schema_version": 1,
        "file_len": claimed_prefix,
        "mtime_secs": mtime.as_secs(),
        "mtime_nanos": mtime.subsec_nanos(),
        "url_sha256": sha256_hex(srv.url.as_bytes()),
        "etag": "\"legacy-trunc\"",
        "last_modified": null,
        "segmented": null,
        "expected_size": payload.len(),
        "expected_checksum": null,
        "part_sha256": null,
    });
    fs::write(meta_path, serde_json::to_vec(&sidecar).unwrap()).unwrap();

    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(4)
    .with_segment_threshold_bytes(64 * 1024)
    .with_ssd_staging(false, false, None);

    let req = TransferRequest::new(
        "t-trunc",
        "i-trunc",
        &srv.url,
        dest.clone(),
        Some(payload.len() as u64),
    )
    .unwrap();
    let res = engine.download(&req, &|| false, &|| false, &mut |_| {});
    let _ = srv.finish();
    assert_eq!(res.outcome, DownloadOutcome::Completed, "{:?}", res.failure);
    assert_eq!(
        engine.segmented_transfers_count(),
        0,
        "truncated legacy .part must fail closed and NOT upgrade to segmented with set_len"
    );
    assert_eq!(
        sha256_hex(&fs::read(&dest).unwrap()),
        expected_sha,
        "file must have exact bytes with zero silent zero-fill corruption"
    );
}

#[test]
fn exfat_pre_merge_complete_segments_recover_without_dl002() {
    let temp = TempDir::new("exfat-premerge");
    let payload = Arc::new(make_payload(256 * 1024));
    let expected_sha = sha256_hex(&payload);
    let checksum = ExpectedChecksum::new("sha256", &expected_sha).unwrap();
    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "exfat-premerge-v1",
        Duration::from_millis(1),
        32 * 1024,
    );
    let dest = temp.0.join("complete_unmerged.h5");
    let p_path = part_path(&dest);
    // Simulate crash right after all .part.seg-* files finished, while .part is still 0 bytes.
    fs::write(&p_path, b"").unwrap();
    let half = payload.len() / 2;
    fs::write(format!("{}.seg-0", p_path.display()), &payload[..half]).unwrap();
    fs::write(format!("{}.seg-{half}", p_path.display()), &payload[half..]).unwrap();
    let mtime = fs::metadata(&p_path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    let meta_path = PathBuf::from(format!("{}.meta.json", p_path.display()));
    let sidecar = serde_json::json!({
        "schema_version": 1,
        "file_len": 0,
        "mtime_secs": mtime.as_secs(),
        "mtime_nanos": mtime.subsec_nanos(),
        "url_sha256": sha256_hex(srv.url.as_bytes()),
        "etag": "\"exfat-premerge-v1\"",
        "last_modified": null,
        "segmented": {
            "total_length": payload.len(),
            "segments": [
                { "start": 0, "end": half, "written": half },
                { "start": half, "end": payload.len(), "written": payload.len() - half }
            ]
        },
        "expected_size": payload.len(),
        "expected_checksum": ["sha256", expected_sha],
        "part_sha256": null,
    });
    fs::write(meta_path, serde_json::to_vec(&sidecar).unwrap()).unwrap();

    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(4)
    .with_segment_threshold_bytes(64 * 1024)
    .with_volume_sparse_override(Some(false))
    .with_ssd_staging(false, false, None);

    let req = TransferRequest::new(
        "t-premerge",
        "i-premerge",
        &srv.url,
        dest.clone(),
        Some(payload.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(checksum))
    .with_strict_part_context(true);
    let res = engine.download(&req, &|| false, &|| false, &mut |_| {});
    let (range_reqs, _) = srv.finish();
    assert_eq!(res.outcome, DownloadOutcome::Completed, "{:?}", res.failure);
    assert_eq!(
        range_reqs, 0,
        "complete segments must merge locally without re-downloading"
    );
    assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);
    assert!(!PathBuf::from(format!("{}.seg-0", p_path.display())).exists());
    assert!(!PathBuf::from(format!("{}.seg-{half}", p_path.display())).exists());
}

#[test]
fn aimd_cap_governs_live_permits_and_mixed_single_stream_cdse_stays_within_four() {
    use insar_core::ProxyPolicy;

    // 1) Proxy change clears cached presigned URLs.
    let transfer = HttpTransfer::new(TransferOptions::default()).unwrap();
    let cache = Arc::clone(transfer.presigned_cache());
    let src = Url::parse("https://datapool.asf.alaska.edu/test.h5").unwrap();
    let key = PresignedCacheKey::new(&src, "asf_earthdata:p=old:a=old");
    cache.put(
        key.clone(),
        Url::parse("https://d123.cloudfront.net/test.h5?Expires=4102444800").unwrap(),
        &HeaderMap::new(),
        None,
        Some(1024),
        SystemTime::now(),
    );
    assert!(cache.get_fresh(&key, SystemTime::now()).is_some());
    assert!(transfer.set_proxy_policy(ProxyPolicy::Direct));
    assert!(cache.get_fresh(&key, SystemTime::now()).is_none());

    // 2) AIMD state.cap strictly governs live acquire_profile_permit (not just max_total_conns).
    let tracker = Arc::new(HostConcurrencyTracker::with_timings(
        Duration::from_millis(1),
        Duration::from_secs(60),
        Duration::from_secs(300),
    ));
    let _ = tracker.aimd_record_rate_limit(DomainProfile::CdseCopernicus, Some(Duration::ZERO));
    assert_eq!(
        tracker.profile_effective_cap(DomainProfile::CdseCopernicus),
        1
    );
    let p1 = tracker
        .acquire_profile_permit(DomainProfile::CdseCopernicus, &|| false)
        .unwrap();
    let t_wait = Arc::clone(&tracker);
    let acquired_second = Arc::new(AtomicBool::new(false));
    let acq_flag = Arc::clone(&acquired_second);
    let waiter = thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        let cancel_bg = Arc::new(cancel);
        let _ = t_wait.acquire_profile_permit(DomainProfile::CdseCopernicus, &|| {
            cancel_bg.load(Ordering::Relaxed)
        });
        acq_flag.store(true, Ordering::Release);
    });
    thread::sleep(Duration::from_millis(60));
    assert!(
        !acquired_second.load(Ordering::Acquire),
        "second permit must stay blocked while AIMD state.cap == 1"
    );
    drop(p1);
    waiter.join().unwrap();
    assert!(acquired_second.load(Ordering::Acquire));

    // 3) Mixed single-stream + segmented CDSE load never exceeds 4 active connections.
    let temp = TempDir::new("cdse-mixed");
    let payload = Arc::new(make_payload(256 * 1024));
    let expected_sha = sha256_hex(&payload);
    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "cdse-mixed-v1",
        Duration::from_millis(15),
        32 * 1024,
    );
    let cdse_tracker = Arc::new(HostConcurrencyTracker::default());
    let mut handles = Vec::new();
    for idx in 0..6 {
        let dest = temp.0.join(format!("mixed_{idx}.zip"));
        let url = srv.url.clone();
        let tracker = Arc::clone(&cdse_tracker);
        let expected_sha = expected_sha.clone();
        let len = payload.len() as u64;
        let segs = if idx < 3 { 8 } else { 1 }; // mix segmented + single-stream!
        handles.push(thread::spawn(move || {
            let engine = HttpTransfer::new(TransferOptions {
                max_attempts: 2,
                backoff: Duration::from_millis(10),
                timeout: Duration::from_secs(10),
                chunk_size: 32 * 1024,
                ..TransferOptions::default()
            })
            .unwrap()
            .with_per_file_segments(segs)
            .with_segment_threshold_bytes(64 * 1024)
            .with_domain_profile_override(Some(DomainProfile::CdseCopernicus))
            .with_host_concurrency_tracker(tracker)
            .with_ssd_staging(false, false, None);
            let req =
                TransferRequest::new("t-mix", format!("i-{idx}"), &url, dest.clone(), Some(len))
                    .unwrap();
            let res = engine.download(&req, &|| false, &|| false, &mut |_| {});
            assert_eq!(res.outcome, DownloadOutcome::Completed, "{:?}", res.failure);
            assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let (_reqs, max_conc) = srv.finish();
    assert!(
        max_conc <= 4,
        "CDSE mixed segmented+single-stream breached hard cap 4: observed {max_conc}"
    );
}

#[test]
fn unknown_size_non_sparse_target_skips_auto_ssd_staging_and_completes_cleanly() {
    let temp = TempDir::new("unknown-size-exfat");
    let staging = TempDir::new("unknown-size-stage");
    let payload = Arc::new(make_payload(256 * 1024));
    let expected_sha = sha256_hex(&payload);
    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "unknown-sz-v1",
        Duration::from_millis(2),
        32 * 1024,
    );
    let dest = temp.0.join("unknown_size.h5");
    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(4)
    .with_segment_threshold_bytes(64 * 1024)
    .with_volume_sparse_override(Some(false))
    .with_ssd_staging(false, true, Some(staging.0.clone()));

    let req = TransferRequest::new("t-unk", "i-unk", &srv.url, dest.clone(), None).unwrap();
    let res = engine.download(&req, &|| false, &|| false, &mut |_| {});
    let _ = srv.finish();
    assert_eq!(res.outcome, DownloadOutcome::Completed, "{:?}", res.failure);
    assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);
    assert_eq!(
        engine.ssd_staging_promotions_count(),
        0,
        "unknown-size non-sparse target must NOT auto-stage onto system SSD without known headroom"
    );
}

#[test]
fn unknown_size_explicit_ssd_staging_aborts_on_oversized_content_length() {
    use insar_download::disk_guard::{FreeSpaceProbe, VolumeSpace};
    use std::path::Path;

    struct FixedFreeSpace(u64);
    impl FreeSpaceProbe for FixedFreeSpace {
        fn volume_space(&self, _path: &Path) -> Option<VolumeSpace> {
            Some(VolumeSpace {
                free_bytes: self.0,
                total_bytes: 100 * 1024 * 1024 * 1024,
            })
        }
    }

    // Server advertises a 2 GiB Content-Length on a single-stream response, then closes early.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = read_request(&mut stream);
            let two_gib = 2_u64 * 1024 * 1024 * 1024;
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {two_gib}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.flush();
        }
    });

    let temp = TempDir::new("explicit-stage-oversized");
    let staging = TempDir::new("explicit-stage-dir");
    let dest = temp.0.join("giant.bin");
    // 5 GiB passes initial 4 GiB floor for size==None, but fails 2 GiB + 4 GiB = 6 GiB recheck!
    let probe = Arc::new(FixedFreeSpace(5 * 1024 * 1024 * 1024));
    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 1,
        backoff: Duration::ZERO,
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(1)
    .with_ssd_staging(true, false, Some(staging.0.clone()))
    .with_staging_free_space_probe(probe);

    let req = TransferRequest::new(
        "t-oversize",
        "i-oversize",
        &format!("http://{addr}/giant.bin"),
        dest.clone(),
        None,
    )
    .unwrap();
    let res = engine.download(&req, &|| false, &|| false, &mut |_| {});
    let _ = srv.join();
    assert_eq!(res.outcome, DownloadOutcome::Failed);
    assert!(!dest.exists());
    let failure = res.failure.as_ref().expect("expected DL005 failure");
    assert_eq!(failure.code, "DL005", "{failure:?}");
    assert!(!failure.retryable, "{failure:?}");
    let staged_bytes: u64 = fs::read_dir(&staging.0)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum();
    assert_eq!(
        staged_bytes, 0,
        "oversized unknown-size explicit staging transfer must abort before writing body bytes"
    );
}

#[test]
fn pausing_single_stream_bhoonidhi_releases_domain_permits_for_sibling() {
    use insar_core::ProxyPolicy;

    let temp = TempDir::new("bhoonidhi-pause-permit");
    let payload = Arc::new(make_payload(128 * 1024));
    let expected_sha = sha256_hex(&payload);
    // Slow chunk pacing so the first single-stream transfer stays mid-body when paused.
    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "bh-pause-v1",
        Duration::from_millis(60),
        16 * 1024,
    );
    let tracker = Arc::new(HostConcurrencyTracker::default());
    let engine = Arc::new(
        HttpTransfer::new(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(10),
            chunk_size: 16 * 1024,
            ..TransferOptions::default()
        })
        .unwrap()
        .with_per_file_segments(1)
        .with_domain_profile_override(Some(DomainProfile::IsroBhoonidhi))
        .with_host_concurrency_tracker(Arc::clone(&tracker))
        .with_ssd_staging(false, false, None),
    );
    let _ = engine.set_proxy_policy(ProxyPolicy::Direct);

    // Bhoonidhi starts at AIMD initial cap 1; one active single-stream download saturates it.
    let paused_flag = Arc::new(AtomicBool::new(false));
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicBool::new(false));

    let dest = temp.0.join("bh_paused_0.h5");
    let url = srv.url.clone();
    let p_flag = Arc::clone(&paused_flag);
    let c_flag = Arc::clone(&cancel_flag);
    let entered_bg = Arc::clone(&entered);
    let engine_bg = Arc::clone(&engine);
    let len = payload.len() as u64;
    let paused_handle = thread::spawn(move || {
        let req = TransferRequest::new("t-bh-p", "i-0", &url, dest, Some(len)).unwrap();
        let _ = engine_bg.download(
            &req,
            &|| c_flag.load(Ordering::Acquire),
            &|| p_flag.load(Ordering::Acquire),
            &mut |upd| {
                if let TransferUpdate::Progress(p) = upd {
                    if p.bytes_completed > 0 {
                        entered_bg.store(true, Ordering::Release);
                    }
                }
            },
        );
    });

    // Wait until the Bhoonidhi single-stream download is actively holding the permit, then pause.
    let wait_start = Instant::now();
    while !entered.load(Ordering::Acquire) && wait_start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(entered.load(Ordering::Acquire));
    assert_eq!(
        tracker.profile_active_connections(DomainProfile::IsroBhoonidhi),
        1
    );
    paused_flag.store(true, Ordering::Release);
    let release_start = Instant::now();
    while tracker.profile_active_connections(DomainProfile::IsroBhoonidhi) > 0
        && release_start.elapsed() < Duration::from_secs(5)
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        tracker.profile_active_connections(DomainProfile::IsroBhoonidhi),
        0,
        "paused single-stream Bhoonidhi download must release its domain permit immediately"
    );

    // Sibling active task MUST acquire the released permit and finish while the first stays paused!
    let sibling_dest = temp.0.join("bh_sibling.h5");
    let sibling_req = TransferRequest::new(
        "t-bh-sib",
        "i-sib",
        &srv.url,
        sibling_dest.clone(),
        Some(payload.len() as u64),
    )
    .unwrap();
    let sib_res = engine.download(&sibling_req, &|| false, &|| false, &mut |_| {});
    assert_eq!(
        sib_res.outcome,
        DownloadOutcome::Completed,
        "{:?}",
        sib_res.failure
    );
    assert_eq!(sha256_hex(&fs::read(&sibling_dest).unwrap()), expected_sha);

    cancel_flag.store(true, Ordering::Release);
    paused_flag.store(false, Ordering::Release);
    paused_handle.join().unwrap();
    let _ = srv.finish();
}

#[test]
fn pause_during_429_cooldown_and_resign_never_emits_dl002() {
    let temp = TempDir::new("pause-429-no-dl002");
    let payload = Arc::new(make_payload(256 * 1024));
    let expected_sha = sha256_hex(&payload);
    let tracker = Arc::new(HostConcurrencyTracker::default());
    // Seed a 1s cooldown on CdseCopernicus so workers hit cooldown immediately on send.
    let _ = tracker.aimd_record_rate_limit(
        DomainProfile::CdseCopernicus,
        Some(Duration::from_millis(800)),
    );
    let srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "pause-cdse-v1",
        Duration::from_millis(2),
        32 * 1024,
    );
    let dest = temp.0.join("paused_during_cooldown.zip");
    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 2,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        chunk_size: 32 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(2)
    .with_segment_threshold_bytes(64 * 1024)
    .with_domain_profile_override(Some(DomainProfile::CdseCopernicus))
    .with_host_concurrency_tracker(tracker)
    .with_ssd_staging(false, false, None);
    let req = TransferRequest::new(
        "t-p429",
        "i-p429",
        &srv.url,
        dest.clone(),
        Some(payload.len() as u64),
    )
    .unwrap();
    let paused = Arc::new(AtomicBool::new(true));
    let paused_bg = Arc::clone(&paused);
    let unpauser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        paused_bg.store(false, Ordering::Release);
    });
    let res = engine.download(
        &req,
        &|| false,
        &|| paused.load(Ordering::Acquire),
        &mut |_| {},
    );
    unpauser.join().unwrap();
    let _ = srv.finish();
    // Must return Interrupted (paused), NEVER non-retryable DL002 BodyFinalSizeMismatch!
    assert_eq!(
        res.outcome,
        DownloadOutcome::Interrupted,
        "pause during cooldown must never fail with DL002: {:?}",
        res.failure
    );
    // Resume after cooldown completes cleanly with exact SHA-256.
    let srv2 = HighRttRangeServer::start(
        Arc::clone(&payload),
        "pause-cdse-v1",
        Duration::from_millis(2),
        32 * 1024,
    );
    let req2 = TransferRequest::new(
        "t-p429",
        "i-p429",
        &srv2.url,
        dest.clone(),
        Some(payload.len() as u64),
    )
    .unwrap();
    let res2 = engine.download(&req2, &|| false, &|| false, &mut |_| {});
    let _ = srv2.finish();
    assert_eq!(
        res2.outcome,
        DownloadOutcome::Completed,
        "{:?}",
        res2.failure
    );
    assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);
}

#[test]
fn follower_cdn_403_never_overrides_leader_origin_401() {
    use insar_download::{
        AuthRefreshPolicyId, ResolvedAsset, ResolvedMethod, ResolvedTransferResult,
        ResolvedTransferSession,
    };

    let temp = TempDir::new("origin-401-priority");
    let payload = Arc::new(make_payload(256 * 1024));
    let expected_sha = sha256_hex(&payload);

    // CDN returns 206 for the initial probe/first request, then 403 for all subsequent requests.
    let cdn_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    cdn_listener.set_nonblocking(true).unwrap();
    let cdn_addr = cdn_listener.local_addr().unwrap();
    let cdn_stop = Arc::new(AtomicBool::new(false));
    let cdn_stop_bg = Arc::clone(&cdn_stop);
    let cdn_reqs = Arc::new(AtomicUsize::new(0));
    let cdn_reqs_bg = Arc::clone(&cdn_reqs);
    let cdn_body = Arc::clone(&payload);
    let cdn_srv = thread::spawn(move || {
        let mut workers = Vec::new();
        while !cdn_stop_bg.load(Ordering::Relaxed) {
            match cdn_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let req = read_request(&mut stream);
                    if req.is_empty() {
                        continue;
                    }
                    let n = cdn_reqs_bg.fetch_add(1, Ordering::SeqCst);
                    let data = Arc::clone(&cdn_body);
                    workers.push(thread::spawn(move || {
                        let total = data.len();
                        if n == 0 {
                            if let Some((s, e)) = parse_range(&req, total) {
                                let slice = &data[s..=e];
                                let hdr = format!(
                                    "HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes {s}-{e}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    slice.len()
                                );
                                let _ = stream.write_all(hdr.as_bytes());
                                let _ = stream.write_all(slice);
                                let _ = stream.flush();
                                return;
                            }
                        }
                        let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    // Origin redirects on the 1st call (caching CDN URL), then returns 401 Unauthorized on re-sign!
    let origin_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    origin_listener.set_nonblocking(true).unwrap();
    let origin_addr = origin_listener.local_addr().unwrap();
    let origin_stop = Arc::new(AtomicBool::new(false));
    let origin_stop_bg = Arc::clone(&origin_stop);
    let origin_reqs = Arc::new(AtomicUsize::new(0));
    let origin_reqs_bg = Arc::clone(&origin_reqs);
    let origin_srv = thread::spawn(move || {
        while !origin_stop_bg.load(Ordering::Relaxed) {
            match origin_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let req = read_request(&mut stream);
                    if req.is_empty() {
                        continue;
                    }
                    let n = origin_reqs_bg.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        let resp = format!(
                            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{cdn_addr}/obj.h5?Expires=4102444800\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else {
                        thread::sleep(Duration::from_millis(40));
                        let resp = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer error=\"invalid_token\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });

    let origin_url = format!("http://{origin_addr}/granule.h5");
    let dest = temp.0.join("origin401.h5");
    let shared_cache = Arc::new(PresignedUrlCache::new());
    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 1,
        backoff: Duration::ZERO,
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(4)
    .with_segment_threshold_bytes(64 * 1024)
    .with_presigned_cache(shared_cache)
    .with_ssd_staging(false, false, None);

    let asset = ResolvedAsset::new(&origin_url, ResolvedMethod::Get)
        .unwrap()
        .with_expected_size(Some(payload.len() as u64));
    let req = TransferRequest::new(
        "t-401",
        "i-401",
        &origin_url,
        dest,
        Some(payload.len() as u64),
    )
    .unwrap()
    .with_checksum(Some(
        ExpectedChecksum::new("sha256", &expected_sha).unwrap(),
    ));
    let mut session = ResolvedTransferSession::new(1).unwrap();
    let res = engine.download_resolved(
        &req,
        &asset,
        AuthRefreshPolicyId::EarthdataStandardV1,
        &mut session,
        &|| false,
        &|| false,
        &mut |_| {},
    );

    origin_stop.store(true, Ordering::Relaxed);
    cdn_stop.store(true, Ordering::Relaxed);
    let _ = origin_srv.join();
    let _ = cdn_srv.join();

    // Leader's origin 401 MUST win over any follower's stale CDN 403!
    assert_eq!(
        origin_reqs.load(Ordering::SeqCst),
        2,
        "single-flight wave must hit origin exactly once for re-sign (1 initial + 1 re-sign)"
    );
    match res {
        ResolvedTransferResult::AuthRejected(rejection) => {
            assert_eq!(rejection.status_code, 401);
        }
        ResolvedTransferResult::Finished(other) => {
            panic!("expected AuthRejected from authoritative origin 401, got Finished: {other:?}");
        }
    }
}

#[test]
fn cookie_session_switch_and_logout_miss_presigned_cache() {
    use insar_download::{
        AuthRefreshPolicyId, ResolvedAsset, ResolvedMethod, ResolvedTransferResult,
        ResolvedTransferSession,
    };

    let temp = TempDir::new("cookie-cache-isolation");
    let payload = Arc::new(make_payload(256 * 1024));
    let expected_sha = sha256_hex(&payload);

    let cdn_srv = HighRttRangeServer::start(
        Arc::clone(&payload),
        "ck-v1",
        Duration::from_millis(1),
        32 * 1024,
    );
    let cdn_url = cdn_srv.url.clone();

    let origin_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    origin_listener.set_nonblocking(true).unwrap();
    let origin_addr = origin_listener.local_addr().unwrap();
    let origin_stop = Arc::new(AtomicBool::new(false));
    let origin_stop_bg = Arc::clone(&origin_stop);
    let origin_reqs = Arc::new(AtomicUsize::new(0));
    let origin_reqs_bg = Arc::clone(&origin_reqs);
    let origin_srv = thread::spawn(move || {
        while !origin_stop_bg.load(Ordering::Relaxed) {
            match origin_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let req = read_request(&mut stream);
                    if req.is_empty() {
                        continue;
                    }
                    origin_reqs_bg.fetch_add(1, Ordering::SeqCst);
                    let resp = format!(
                        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {cdn_url}?Expires=4102444800\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });

    let origin_url = format!("http://{origin_addr}/burst.tiff");
    let shared_cache = Arc::new(PresignedUrlCache::new());
    let engine = HttpTransfer::new(TransferOptions {
        max_attempts: 1,
        backoff: Duration::ZERO,
        timeout: Duration::from_secs(5),
        chunk_size: 32 * 1024,
        ..TransferOptions::default()
    })
    .unwrap()
    .with_per_file_segments(2)
    .with_segment_threshold_bytes(64 * 1024)
    .with_presigned_cache(shared_cache)
    .with_ssd_staging(false, false, None);

    let run = |label: &str, cookie: Option<&str>| {
        let dest = temp.0.join(format!("{label}.tiff"));
        let mut asset = ResolvedAsset::new(&origin_url, ResolvedMethod::Get)
            .unwrap()
            .with_expected_size(Some(payload.len() as u64));
        if let Some(val) = cookie {
            asset.insert_cookie("asf-urs", val).unwrap();
        }
        let req = TransferRequest::new(
            "t-ck",
            format!("i-{label}"),
            &origin_url,
            dest.clone(),
            Some(payload.len() as u64),
        )
        .unwrap()
        .with_checksum(Some(
            ExpectedChecksum::new("sha256", &expected_sha).unwrap(),
        ));
        let mut session = ResolvedTransferSession::new(1).unwrap();
        let res = engine.download_resolved(
            &req,
            &asset,
            AuthRefreshPolicyId::EarthdataStandardV1,
            &mut session,
            &|| false,
            &|| false,
            &mut |_| {},
        );
        match res {
            ResolvedTransferResult::Finished(r) => {
                assert_eq!(
                    r.outcome,
                    DownloadOutcome::Completed,
                    "{label}: {:?}",
                    r.failure
                );
            }
            ResolvedTransferResult::AuthRejected(rej) => {
                panic!("{label}: unexpected auth rejection {rej:?}");
            }
        }
        assert_eq!(sha256_hex(&fs::read(&dest).unwrap()), expected_sha);
    };

    run("cookie_a", Some("session-account-a"));
    assert_eq!(origin_reqs.load(Ordering::SeqCst), 1);

    // Switching Cookie A -> Cookie B MUST miss the presigned cache.
    run("cookie_b", Some("session-account-b"));
    assert_eq!(origin_reqs.load(Ordering::SeqCst), 2);

    // Same Cookie B MUST hit the presigned cache.
    run("cookie_b_repeat", Some("session-account-b"));
    assert_eq!(origin_reqs.load(Ordering::SeqCst), 2);

    // Logging out (None) MUST miss the presigned cache.
    run("logged_out", None);
    assert_eq!(origin_reqs.load(Ordering::SeqCst), 3);

    origin_stop.store(true, Ordering::Relaxed);
    let _ = origin_srv.join();
    let _ = cdn_srv.finish();
}
