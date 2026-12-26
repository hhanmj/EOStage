//! Comprehensive offline loopback benchmark and regression suite for
//! `DirectTransferFacade` (universal direct transfer convergence).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use insar_download::{
    try_acquire_bhoonidhi_execution_permit, DirectTransferFacade, DirectTransferRequest,
    DomainProfile, HostConcurrencyTracker, PresignedUrlCache, TransferAuth, TransferOptions,
};
use sha2::{Digest, Sha256};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(1);
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "eostage_direct_transfer_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("create temp dir");
        Self { path: p }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn sha256_file_hex(path: &Path) -> String {
    let data = fs::read(path).expect("read file for sha256");
    sha256_hex(&data)
}

fn make_deterministic_payload(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    let mut x: u64 = 0x517c_c1b7_2722_0a95;
    for chunk in out.chunks_mut(8) {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let bytes = x.to_le_bytes();
        let take = chunk.len();
        chunk.copy_from_slice(&bytes[..take]);
    }
    out
}

#[derive(Clone, Debug)]
struct RecordedReq {
    _path: String,
    range: Option<String>,
    authorization: Option<String>,
    cookie: Option<String>,
}

fn parse_http_headers(stream: &std::net::TcpStream) -> Option<RecordedReq> {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    if reader.read_line(&mut first).ok()? == 0 {
        return None;
    }
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let mut range = None;
    let mut authorization = None;
    let mut cookie = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            match key.as_str() {
                "range" => range = Some(val),
                "authorization" => authorization = Some(val),
                "cookie" => cookie = Some(val),
                _ => {}
            }
        }
    }
    Some(RecordedReq {
        _path: path,
        range,
        authorization,
        cookie,
    })
}

fn parse_byte_range(header: &str, total: usize) -> Option<(usize, usize)> {
    let spec = header.strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    let start: usize = start_s.parse().ok()?;
    let end: usize = if end_s.is_empty() {
        total.checked_sub(1)?
    } else {
        end_s.parse::<usize>().ok()?.min(total.checked_sub(1)?)
    };
    if start > end || start >= total {
        return None;
    }
    Some((start, end))
}

struct LoopbackServer {
    url: String,
    reqs: Arc<Mutex<Vec<RecordedReq>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(self.url.trim_start_matches("http://"));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn spawn_range_server(
    payload: Arc<Vec<u8>>,
    etag: &'static str,
    chunk_size: usize,
    chunk_delay: Duration,
    active: Option<Arc<AtomicUsize>>,
    peak: Option<Arc<AtomicUsize>>,
) -> LoopbackServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let reqs = Arc::new(Mutex::new(Vec::new()));
    let reqs_bg = Arc::clone(&reqs);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        for stream in listener.incoming() {
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let Ok(stream) = stream else {
                break;
            };
            let payload = Arc::clone(&payload);
            let reqs_conn = Arc::clone(&reqs_bg);
            let active_conn = active.clone();
            let peak_conn = peak.clone();
            thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Some(req) = parse_http_headers(&stream) else {
                    return;
                };
                reqs_conn.lock().unwrap().push(req.clone());

                if let (Some(ref a), Some(ref p)) = (&active_conn, &peak_conn) {
                    let cur = a.fetch_add(1, Ordering::SeqCst) + 1;
                    p.fetch_max(cur, Ordering::SeqCst);
                }
                struct ActiveDec(Option<Arc<AtomicUsize>>);
                impl Drop for ActiveDec {
                    fn drop(&mut self) {
                        if let Some(a) = &self.0 {
                            a.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                }
                let _dec = ActiveDec(active_conn);

                let total = payload.len();
                let mut stream = stream;
                let (status_line, start, end, extra_headers) = match req.range.as_deref() {
                    Some(range_hdr) => match parse_byte_range(range_hdr, total) {
                        Some((s, e)) => (
                            "HTTP/1.1 206 Partial Content",
                            s,
                            e,
                            format!(
                                "Content-Range: bytes {s}-{e}/{total}\r\nAccept-Ranges: bytes\r\n"
                            ),
                        ),
                        None => {
                            let hdr = format!(
                                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            return;
                        }
                    },
                    None => (
                        "HTTP/1.1 200 OK",
                        0,
                        total.saturating_sub(1),
                        "Accept-Ranges: bytes\r\n".to_owned(),
                    ),
                };
                let slice = if total == 0 {
                    &[][..]
                } else {
                    &payload[start..=end]
                };
                let hdr = format!(
                    "{status_line}\r\nContent-Length: {}\r\nETag: {etag}\r\n{extra_headers}Connection: close\r\n\r\n",
                    slice.len()
                );
                if stream.write_all(hdr.as_bytes()).is_err() {
                    return;
                }
                let mut offset = 0usize;
                while offset < slice.len() {
                    let next = (offset + chunk_size).min(slice.len());
                    if !chunk_delay.is_zero() {
                        thread::sleep(chunk_delay);
                    }
                    if stream.write_all(&slice[offset..next]).is_err() {
                        return;
                    }
                    offset = next;
                }
            });
        }
    });

    LoopbackServer {
        url: format!("http://{addr}"),
        reqs,
        stop,
        handle: Some(handle),
    }
}

#[test]
fn loopback_ab_benchmark_segmented_achieves_4x_speedup_with_exact_sha256() {
    // 20 MiB simulated OPERA/MPC/Keyhole/AWS payload with per-connection BDP latency.
    let size = 20 * 1024 * 1024;
    let payload = Arc::new(make_deterministic_payload(size));
    let expected_sha = sha256_hex(&payload);
    // 256 KiB chunks with 25 ms per-stream delay => ~10 MiB/s per stream => ~2.0 s single-stream.
    // 8 concurrent Range segments => ~0.35 s => >= 4x speedup while staying fast in CI.
    let server = spawn_range_server(
        Arc::clone(&payload),
        "\"ab-bench-etag-v1\"",
        256 * 1024,
        Duration::from_millis(25),
        None,
        None,
    );
    let tmp = TempDir::new("ab_bench");

    let facade_single = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));
    let single_dest = tmp.path().join("single.tif");
    let req_single = DirectTransferRequest::new(
        "bench-single",
        "asset-1",
        format!("{}/opera_rtc.tif", server.url),
        single_dest.clone(),
    )
    .with_expected_size(Some(size as u64))
    .with_domain_profile(Some(DomainProfile::AwsOpenData))
    .with_per_file_segments(Some(1))
    .with_segment_threshold_bytes(Some(2 * 1024 * 1024))
    .with_allow_loopback(true);

    let t0 = Instant::now();
    let res_single = facade_single
        .transfer_to_dest(
            &req_single,
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect("single-stream transfer");
    let single_elapsed = t0.elapsed();
    assert!(!res_single.segmented);
    assert_eq!(res_single.bytes_written, size as u64);
    assert_eq!(sha256_file_hex(&single_dest), expected_sha);

    // Unknown expected_size on the segmented run proves `bytes=0-0` discovery unlocks segmentation.
    let facade_seg = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));
    let seg_dest = tmp.path().join("segmented.tif");
    let req_seg = DirectTransferRequest::new(
        "bench-seg",
        "asset-1",
        format!("{}/opera_rtc.tif", server.url),
        seg_dest.clone(),
    )
    .with_domain_profile(Some(DomainProfile::AwsOpenData))
    .with_per_file_segments(Some(8))
    .with_segment_threshold_bytes(Some(2 * 1024 * 1024))
    .with_probe_unknown_size_for_segmented(true)
    .with_allow_loopback(true);

    let t1 = Instant::now();
    let res_seg = facade_seg
        .transfer_to_dest(
            &req_seg,
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect("segmented transfer");
    let seg_elapsed = t1.elapsed();
    let speedup = single_elapsed.as_secs_f64() / seg_elapsed.as_secs_f64().max(0.001);
    eprintln!(
        "LOOPBACK_AB_20MIB: single={:.0}ms ({:.2} MiB/s), segmented={:.0}ms ({:.2} MiB/s), speedup={:.2}x",
        single_elapsed.as_secs_f64() * 1000.0,
        20.0 / single_elapsed.as_secs_f64(),
        seg_elapsed.as_secs_f64() * 1000.0,
        20.0 / seg_elapsed.as_secs_f64(),
        speedup
    );
    assert!(
        res_seg.segmented,
        "unknown-size probe must unlock segmented transfer"
    );
    assert_eq!(res_seg.bytes_written, size as u64);
    assert_eq!(sha256_file_hex(&seg_dest), expected_sha);
    assert!(
        speedup >= 4.0,
        "expected >= 4.0x speedup, got {speedup:.2}x (single={single_elapsed:?}, seg={seg_elapsed:?})"
    );
}

#[test]
fn max_bytes_aborts_on_content_length_and_unbounded_stream_without_corrupting_dest() {
    let tmp = TempDir::new("max_bytes");
    let dest = tmp.path().join("target.bin");
    fs::write(&dest, b"GOOD_EXISTING").expect("seed existing dest");

    // Case A: Content-Length > max_bytes.
    let big_payload = Arc::new(vec![0xABu8; 2 * 1024 * 1024]);
    let cl_server = spawn_range_server(
        Arc::clone(&big_payload),
        "\"max-bytes-cl\"",
        64 * 1024,
        Duration::ZERO,
        None,
        None,
    );
    let facade = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));
    let req_cl = DirectTransferRequest::new(
        "max-cl",
        "item-1",
        format!("{}/too_big.bin", cl_server.url),
        dest.clone(),
    )
    .with_max_bytes(Some(512 * 1024))
    .with_allow_loopback(true);
    let err_cl = facade
        .transfer_validated(
            &req_cl,
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
            |_| Ok(()),
        )
        .expect_err("must abort on Content-Length > max_bytes");
    assert_eq!(err_cl.code, "PAYLOAD_TOO_LARGE");
    assert_eq!(fs::read(&dest).unwrap(), b"GOOD_EXISTING");

    // Case B: Unbounded / chunked stream (no Content-Length) exceeding max_bytes.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = parse_http_headers(&stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            let chunk = vec![0xCDu8; 128 * 1024];
            for _ in 0..16 {
                let hdr = format!("{:x}\r\n", chunk.len());
                if stream.write_all(hdr.as_bytes()).is_err()
                    || stream.write_all(&chunk).is_err()
                    || stream.write_all(b"\r\n").is_err()
                {
                    break;
                }
            }
            let _ = stream.write_all(b"0\r\n\r\n");
        }
    });
    let req_chunked = DirectTransferRequest::new(
        "max-chunked",
        "item-2",
        format!("http://{addr}/stream.bin"),
        dest.clone(),
    )
    .with_max_bytes(Some(256 * 1024))
    .with_probe_unknown_size_for_segmented(false)
    .with_allow_loopback(true);
    let err_chunked = facade
        .transfer_validated(
            &req_chunked,
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
            |_| Ok(()),
        )
        .expect_err("must abort on chunked body > max_bytes");
    assert_eq!(err_chunked.code, "PAYLOAD_TOO_LARGE");
    assert_eq!(fs::read(&dest).unwrap(), b"GOOD_EXISTING");
}

#[test]
fn mid_transfer_cancellation_resumes_from_part_without_restarting_at_zero() {
    let size = 12 * 1024 * 1024;
    let payload = Arc::new(make_deterministic_payload(size));
    let expected_sha = sha256_hex(&payload);
    let server = spawn_range_server(
        Arc::clone(&payload),
        "\"resume-etag-v1\"",
        128 * 1024,
        Duration::from_millis(8),
        None,
        None,
    );
    let tmp = TempDir::new("resume");
    let dest = tmp.path().join("resumable.tif");
    let facade = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_cb = Arc::clone(&cancel);
    let req = DirectTransferRequest::new(
        "resume-task",
        "asset-resume",
        format!("{}/scene.tif", server.url),
        dest.clone(),
    )
    .with_expected_size(Some(size as u64))
    .with_per_file_segments(Some(1))
    .with_segment_threshold_bytes(Some(100 * 1024 * 1024))
    .with_allow_loopback(true);

    let err = facade
        .transfer_to_dest(
            &req,
            &TransferAuth::None,
            &|| cancel_cb.load(Ordering::Relaxed),
            &|| false,
            &mut |p| {
                if p.bytes_completed >= 3 * 1024 * 1024 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect_err("first attempt must cancel mid-transfer");
    assert!(err.cancelled);
    let part = PathBuf::from(format!("{}.part", dest.display()));
    assert!(part.is_file(), ".part must be preserved on cancellation");
    let partial_len = fs::metadata(&part).unwrap().len();
    assert!(partial_len >= 2 * 1024 * 1024 && partial_len < size as u64);
    assert!(!dest.exists());

    server.reqs.lock().unwrap().clear();

    let done = facade
        .transfer_to_dest(&req, &TransferAuth::None, &|| false, &|| false, &mut |_| {})
        .expect("second attempt must resume from .part");
    assert_eq!(done.bytes_written, size as u64);
    assert_eq!(sha256_file_hex(&dest), expected_sha);

    let recorded = server.reqs.lock().unwrap().clone();
    assert!(
        recorded.iter().any(|r| {
            r.range.as_deref().is_some_and(|hdr| {
                parse_byte_range(hdr, size).is_some_and(|(s, _)| s >= 2 * 1024 * 1024)
            })
        }),
        "resume request must start from saved .part offset, saw: {recorded:?}"
    );
}

#[test]
fn cdse_domain_enforces_at_most_4_concurrent_connections_across_callers() {
    let size = 4 * 1024 * 1024;
    let payload = Arc::new(make_deterministic_payload(size));
    let expected_sha = sha256_hex(&payload);
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let server = spawn_range_server(
        Arc::clone(&payload),
        "\"cdse-cap-etag\"",
        256 * 1024,
        Duration::from_millis(12),
        Some(Arc::clone(&active)),
        Some(Arc::clone(&peak)),
    );
    let tmp = TempDir::new("cdse_cap");
    let tracker = Arc::new(HostConcurrencyTracker::default());
    let facade = Arc::new(
        DirectTransferFacade::new()
            .with_host_concurrency_tracker(Arc::clone(&tracker))
            .with_presigned_cache(Arc::new(PresignedUrlCache::new())),
    );

    let mut handles = Vec::new();
    for i in 0..6 {
        let facade = Arc::clone(&facade);
        let url = format!("{}/band_{i}.jp2", server.url);
        let dest = tmp.path().join(format!("band_{i}.jp2"));
        handles.push(thread::spawn(move || {
            let req = DirectTransferRequest::new(format!("cdse-{i}"), format!("b-{i}"), url, dest)
                .with_expected_size(Some(size as u64))
                .with_domain_profile(Some(DomainProfile::CdseCopernicus))
                .with_per_file_segments(Some(8))
                .with_segment_threshold_bytes(Some(1024 * 1024))
                .with_allow_loopback(true);
            facade.transfer_to_dest(&req, &TransferAuth::None, &|| false, &|| false, &mut |_| {})
        }));
    }
    for h in handles {
        let res = h.join().expect("thread join").expect("cdse download");
        assert_eq!(res.bytes_written, size as u64);
        assert_eq!(sha256_file_hex(&res.destination), expected_sha);
    }
    let observed_peak = peak.load(Ordering::SeqCst);
    assert!(
        observed_peak <= 4,
        "cdse_copernicus concurrency exceeded 4: peak={observed_peak}"
    );
}

#[test]
fn bhoonidhi_shares_execution_permit_cooldown_and_clamps_to_single_segment() {
    let tmp = TempDir::new("bhoonidhi_shared");
    let tracker = Arc::new(HostConcurrencyTracker::default());
    let facade = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::clone(&tracker))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));

    // While queue holds the shared Bhoonidhi permit, a direct transfer must wait and cancel cleanly.
    let permit = try_acquire_bhoonidhi_execution_permit().expect("acquire queue permit");
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        cancel_bg.store(true, Ordering::Relaxed);
    });
    let req = DirectTransferRequest::new(
        "bh-1",
        "item-1",
        "http://127.0.0.1:9/scene.zip",
        tmp.path().join("scene.zip"),
    )
    .with_domain_profile(Some(DomainProfile::IsroBhoonidhi))
    .with_per_file_segments(Some(8))
    .with_allow_loopback(true);
    let err = facade
        .transfer_to_dest(
            &req,
            &TransferAuth::None,
            &|| cancel.load(Ordering::Relaxed),
            &|| false,
            &mut |_| {},
        )
        .expect_err("must block on shared permit and cancel");
    assert!(err.cancelled);
    drop(permit);

    // After permit release, verify 1-segment enforcement even when 8 segments are requested.
    let size = 4 * 1024 * 1024;
    let payload = Arc::new(make_deterministic_payload(size));
    let expected_sha = sha256_hex(&payload);
    let server = spawn_range_server(
        Arc::clone(&payload),
        "\"bh-etag\"",
        256 * 1024,
        Duration::ZERO,
        None,
        None,
    );
    let req_ok = DirectTransferRequest::new(
        "bh-2",
        "item-2",
        format!("{}/scene.zip", server.url),
        tmp.path().join("scene_ok.zip"),
    )
    .with_expected_size(Some(size as u64))
    .with_domain_profile(Some(DomainProfile::IsroBhoonidhi))
    .with_per_file_segments(Some(8))
    .with_segment_threshold_bytes(Some(512 * 1024))
    .with_allow_loopback(true);
    let done = facade
        .transfer_to_dest(
            &req_ok,
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect("bhoonidhi transfer succeeds after permit release");
    assert!(!done.segmented, "bhoonidhi must remain strictly 1-segment");
    assert_eq!(sha256_file_hex(&done.destination), expected_sha);

    // Shared AIMD cooldown must block direct transfer until cancelled.
    let (_cap, _delay) =
        tracker.aimd_record_rate_limit(DomainProfile::IsroBhoonidhi, Some(Duration::from_secs(10)));
    let cancel2 = Arc::new(AtomicBool::new(false));
    let cancel2_bg = Arc::clone(&cancel2);
    let t0 = Instant::now();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        cancel2_bg.store(true, Ordering::Relaxed);
    });
    let err_cd = facade
        .transfer_to_dest(
            &DirectTransferRequest::new(
                "bh-3",
                "item-3",
                format!("{}/scene2.zip", server.url),
                tmp.path().join("scene2.zip"),
            )
            .with_domain_profile(Some(DomainProfile::IsroBhoonidhi))
            .with_allow_loopback(true),
            &TransferAuth::None,
            &|| cancel2.load(Ordering::Relaxed),
            &|| false,
            &mut |_| {},
        )
        .expect_err("cooldown must wait and cancel cleanly");
    assert!(err_cd.cancelled);
    assert!(t0.elapsed() >= Duration::from_millis(70));
}

#[test]
fn cross_host_redirect_strips_authorization_and_cookie_headers() {
    let payload = Arc::new(make_deterministic_payload(128 * 1024));
    let expected_sha = sha256_hex(&payload);
    let target = spawn_range_server(
        Arc::clone(&payload),
        "\"redirect-target-etag\"",
        64 * 1024,
        Duration::ZERO,
        None,
        None,
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin_addr = listener.local_addr().unwrap();
    let origin_reqs = Arc::new(Mutex::new(Vec::new()));
    let origin_reqs_bg = Arc::clone(&origin_reqs);
    let target_url = format!("{}/signed/object.tif?X-Amz-Expires=300", target.url);
    thread::spawn(move || {
        for stream in listener.incoming().take(4) {
            let Ok(mut stream) = stream else { break };
            let Some(req) = parse_http_headers(&stream) else {
                continue;
            };
            origin_reqs_bg.lock().unwrap().push(req);
            let reply = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {target_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });

    let tmp = TempDir::new("redirect_strip");
    let facade = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));
    let req = DirectTransferRequest::new(
        "redir-1",
        "obj-1",
        format!("http://{origin_addr}/download/object.tif"),
        tmp.path().join("object.tif"),
    )
    .with_allow_loopback(true);
    let auth = TransferAuth::bearer("EOSTAGE_TEST_SECRET_TOKEN_XYZ").unwrap();
    let done = facade
        .transfer_to_dest(&req, &auth, &|| false, &|| false, &mut |_| {})
        .expect("redirected download succeeds");
    assert_eq!(sha256_file_hex(&done.destination), expected_sha);

    let o_reqs = origin_reqs.lock().unwrap();
    assert!(!o_reqs.is_empty());
    assert_eq!(
        o_reqs[0].authorization.as_deref(),
        Some("Bearer EOSTAGE_TEST_SECRET_TOKEN_XYZ")
    );
    let t_reqs = target.reqs.lock().unwrap();
    assert!(!t_reqs.is_empty());
    for r in t_reqs.iter() {
        assert!(
            r.authorization.is_none(),
            "Authorization header leaked to redirected host: {r:?}"
        );
        assert!(
            r.cookie.is_none(),
            "Cookie header leaked to redirected host: {r:?}"
        );
    }
}

#[test]
fn validator_failure_preserves_existing_dest_and_403_resign_succeeds() {
    let payload = Arc::new(make_deterministic_payload(64 * 1024));
    let expected_sha = sha256_hex(&payload);
    let target = spawn_range_server(
        Arc::clone(&payload),
        "\"valid-etag\"",
        64 * 1024,
        Duration::ZERO,
        None,
        None,
    );

    // Expired SAS returns 403.
    let expired_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let expired_addr = expired_listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in expired_listener.incoming().take(2) {
            let Ok(mut stream) = stream else { break };
            let _ = parse_http_headers(&stream);
            let _ = stream.write_all(
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });

    let tmp = TempDir::new("validate_and_resign");
    let dest = tmp.path().join("asset.tif");
    fs::write(&dest, b"ORIGINAL_VALID_DATA").unwrap();
    let facade = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));

    // Validator failure keeps existing destination intact.
    let err = facade
        .transfer_validated(
            &DirectTransferRequest::new(
                "val-fail",
                "a1",
                format!("{}/bad.tif", target.url),
                dest.clone(),
            )
            .with_allow_loopback(true),
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
            |_| Err("corrupt IFD".to_owned()),
        )
        .expect_err("validator error must fail transfer");
    assert_eq!(err.code, "VALIDATION_FAILED");
    assert_eq!(fs::read(&dest).unwrap(), b"ORIGINAL_VALID_DATA");

    // 403 triggers resign closure once and succeeds.
    let resigned_url = format!("{}/fresh.tif", target.url);
    let done = facade
        .transfer_validated_with_resign(
            &DirectTransferRequest::new(
                "resign-ok",
                "a2",
                format!("http://{expired_addr}/expired.tif"),
                dest.clone(),
            )
            .with_options(Some(TransferOptions {
                max_attempts: 1,
                backoff: Duration::from_millis(10),
                timeout: Duration::from_secs(10),
                chunk_size: 64 * 1024,
                max_accepted_polls: 5,
                accepted_poll_timeout: Duration::from_secs(10),
            }))
            .with_allow_loopback(true),
            &TransferAuth::None,
            || Ok(resigned_url.clone()),
            &|| false,
            &|| false,
            &mut |_| {},
            |_| Ok(()),
        )
        .expect("resign retry must succeed");
    assert_eq!(sha256_file_hex(&done.destination), expected_sha);

    // SSRF & symlink rejection before touching disk.
    let ssrf_err = facade
        .transfer_to_dest(
            &DirectTransferRequest::new(
                "ssrf",
                "a3",
                "http://127.0.0.1:9/secret",
                tmp.path().join("nope.tif"),
            )
            .with_allow_loopback(false),
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect_err("loopback must be rejected when allow_loopback=false");
    assert_eq!(ssrf_err.code, "SSRF_REJECTED_URL");
    assert!(!tmp.path().join("nope.tif").exists());

    #[cfg(unix)]
    {
        let link_dest = tmp.path().join("sym.tif");
        std::os::unix::fs::symlink(tmp.path().join("elsewhere.tif"), &link_dest).unwrap();
        let sym_err = facade
            .transfer_to_dest(
                &DirectTransferRequest::new(
                    "sym",
                    "a4",
                    format!("{}/x.tif", target.url),
                    link_dest,
                )
                .with_allow_loopback(true),
                &TransferAuth::None,
                &|| false,
                &|| false,
                &mut |_| {},
            )
            .expect_err("symlink dest must be rejected");
        assert_eq!(sym_err.code, "SYMLINK_REJECTED");
    }
}

#[test]
fn unallowlisted_external_fqdn_rejected_and_http_401_vs_403_preserved() {
    let tmp = TempDir::new("ssrf_and_status");
    let facade = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));

    // Non-loopback unallowlisted external FQDN MUST be rejected at Hop 0 (no tautology).
    let evil_err = facade
        .transfer_to_dest(
            &DirectTransferRequest::new(
                "evil-hop0",
                "e1",
                "https://evil.example/payload.tif",
                tmp.path().join("evil.tif"),
            )
            .with_allow_loopback(false),
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect_err("unallowlisted external FQDN must be rejected");
    assert_eq!(evil_err.code, "SSRF_REJECTED_URL");
    assert!(!tmp.path().join("evil.tif").exists());

    // 403 resign returning an unallowlisted external FQDN MUST also be rejected.
    let listener_403 = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr_403 = listener_403.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener_403.incoming().take(2) {
            let Ok(mut stream) = stream else { break };
            let _ = parse_http_headers(&stream);
            let _ = stream.write_all(
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let err_403 = facade
        .transfer_validated_with_resign(
            &DirectTransferRequest::new(
                "status-403",
                "s403",
                format!("http://{addr_403}/forbidden.tif"),
                tmp.path().join("f403.tif"),
            )
            .with_options(Some(TransferOptions {
                max_attempts: 1,
                backoff: Duration::from_millis(10),
                timeout: Duration::from_secs(10),
                chunk_size: 64 * 1024,
                max_accepted_polls: 5,
                accepted_poll_timeout: Duration::from_secs(10),
            }))
            .with_allow_loopback(true),
            &TransferAuth::None,
            || Ok("https://evil.example/resigned.tif".to_owned()),
            &|| false,
            &|| false,
            &mut |_| {},
            |_| Ok(()),
        )
        .expect_err("403 with evil resign must fail with HTTP 403");
    assert_eq!(
        err_403.http_status,
        Some(403),
        "403 must NOT be conflated to 401: {err_403:?}"
    );

    // 401 must remain distinctly Some(401).
    let listener_401 = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr_401 = listener_401.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener_401.incoming().take(2) {
            let Ok(mut stream) = stream else { break };
            let _ = parse_http_headers(&stream);
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    let err_401 = facade
        .transfer_to_dest(
            &DirectTransferRequest::new(
                "status-401",
                "s401",
                format!("http://{addr_401}/unauth.tif"),
                tmp.path().join("f401.tif"),
            )
            .with_options(Some(TransferOptions {
                max_attempts: 1,
                backoff: Duration::from_millis(10),
                timeout: Duration::from_secs(10),
                chunk_size: 64 * 1024,
                max_accepted_polls: 5,
                accepted_poll_timeout: Duration::from_secs(10),
            }))
            .with_allow_loopback(true),
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect_err("401 must fail with HTTP 401");
    assert_eq!(err_401.http_status, Some(401));
}

#[test]
fn loopback_redirect_short_circuit_and_segmented_resume_preserves_metadata() {
    let tmp = TempDir::new("r2_meta_and_redirect");
    let facade = DirectTransferFacade::new();

    // Part A: Loopback -> loopback cross-origin 302 redirect succeeds even with a strict
    // custom host_allowlist, and strips Authorization/Cookie on the cross-origin hop.
    let payload_small = make_deterministic_payload(128 * 1024);
    let cdn_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let cdn_addr = cdn_listener.local_addr().unwrap();
    let seen_cdn = Arc::new(Mutex::new(Vec::<RecordedReq>::new()));
    let seen_cdn_bg = Arc::clone(&seen_cdn);
    let small_bg = payload_small.clone();
    thread::spawn(move || {
        for stream in cdn_listener.incoming().take(4) {
            let Ok(mut stream) = stream else { break };
            let Some(req) = parse_http_headers(&stream) else {
                continue;
            };
            seen_cdn_bg.lock().unwrap().push(req);
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"cf_redirected.tif\"\r\nConnection: close\r\n\r\n",
                small_bg.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.write_all(&small_bg);
        }
    });

    let origin_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin_addr = origin_listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in origin_listener.incoming().take(4) {
            let Ok(mut stream) = stream else { break };
            let _ = parse_http_headers(&stream);
            let hdr = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{cdn_addr}/signed.tif?sig=ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(hdr.as_bytes());
        }
    });

    let strict_deny: insar_download::HostAllowlistFn = Arc::new(|_| false);
    let redir_dest = tmp.path().join("redir.tif");
    let redir_res = facade
        .transfer_to_dest(
            &DirectTransferRequest::new(
                "r2-loopback-redir",
                "lr1",
                format!("http://{origin_addr}/granule.tif"),
                redir_dest.clone(),
            )
            .with_allow_loopback(true)
            .with_host_allowlist(Some(strict_deny))
            .with_probe_unknown_size_for_segmented(false),
            &TransferAuth::bearer("secret-earthdata-token").unwrap(),
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect("loopback redirect must short-circuit custom host_allowlist");
    assert_eq!(redir_res.bytes_written, payload_small.len() as u64);
    assert_eq!(
        redir_res.content_disposition.as_deref(),
        Some("attachment; filename=\"cf_redirected.tif\"")
    );
    assert_eq!(
        redir_res.final_url.as_deref(),
        Some(format!("http://{cdn_addr}/signed.tif?sig=ok").as_str())
    );
    let cdn_reqs = seen_cdn.lock().unwrap();
    assert!(!cdn_reqs.is_empty());
    for req in cdn_reqs.iter() {
        assert!(
            req.authorization.is_none(),
            "cross-origin redirect leaked Authorization: {req:?}"
        );
        assert!(
            req.cookie.is_none(),
            "cross-origin redirect leaked Cookie: {req:?}"
        );
    }
    drop(cdn_reqs);

    // Part B: Segmented resume preserves final_url and Content-Disposition metadata even
    // when the initial Range=0-0 probe is skipped on the second call.
    let total_len = 4 * 1024 * 1024usize;
    let payload_big = Arc::new(make_deterministic_payload(total_len));
    let seg_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let seg_addr = seg_listener.local_addr().unwrap();
    let stop_seg = Arc::new(AtomicBool::new(false));
    let stop_seg_bg = Arc::clone(&stop_seg);
    let big_bg = Arc::clone(&payload_big);
    thread::spawn(move || {
        for stream in seg_listener.incoming() {
            if stop_seg_bg.load(Ordering::Relaxed) {
                break;
            }
            let Ok(mut stream) = stream else { break };
            let data = Arc::clone(&big_bg);
            thread::spawn(move || {
                let Some(req) = parse_http_headers(&stream) else {
                    return;
                };
                if let Some(range) = req.range {
                    let spec = range.trim_start_matches("bytes=");
                    let mut parts = spec.split('-');
                    let start: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                    let end: usize = parts
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(data.len().saturating_sub(1))
                        .min(data.len().saturating_sub(1));
                    let slice = &data[start..=end];
                    let hdr = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nETag: \"seg-resume-v1\"\r\nContent-Disposition: attachment; filename=\"resumed_scene.tif\"\r\nContent-Type: image/tiff\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        data.len(),
                        slice.len()
                    );
                    if stream.write_all(hdr.as_bytes()).is_err() {
                        return;
                    }
                    for chunk in slice.chunks(32 * 1024) {
                        if stream.write_all(chunk).is_err() {
                            return;
                        }
                        thread::sleep(Duration::from_millis(8));
                    }
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"seg-resume-v1\"\r\nContent-Disposition: attachment; filename=\"resumed_scene.tif\"\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&data);
                }
            });
        }
    });

    let seg_dest = tmp.path().join("resumed.tif");
    let seg_req = DirectTransferRequest::new(
        "r2-seg-resume",
        "sr1",
        format!("http://{seg_addr}/resumed.tif"),
        seg_dest.clone(),
    )
    .with_expected_size(Some(total_len as u64))
    .with_allow_loopback(true)
    .with_per_file_segments(Some(4))
    .with_segment_threshold_bytes(Some(512 * 1024));

    let stop_flag = AtomicBool::new(false);
    let stop_err = facade
        .transfer_to_dest(
            &seg_req,
            &TransferAuth::None,
            &|| stop_flag.load(Ordering::Relaxed),
            &|| false,
            &mut |p| {
                if p.bytes_completed >= 128 * 1024 {
                    stop_flag.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect_err("first transfer must interrupt mid-stream");
    assert!(
        stop_err.cancelled,
        "expected cancelled error, got {stop_err:?}"
    );
    assert!(
        insar_download::part_path(&seg_dest).exists(),
        "interrupted segmented transfer must keep .part checkpoint for resume"
    );

    let resumed = facade
        .transfer_to_dest(
            &seg_req,
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
        )
        .expect("resumed segmented transfer must complete");
    stop_seg.store(true, Ordering::Relaxed);
    assert_eq!(resumed.bytes_written, total_len as u64);
    assert_eq!(
        resumed.content_disposition.as_deref(),
        Some("attachment; filename=\"resumed_scene.tif\""),
        "segmented resume must preserve Content-Disposition metadata"
    );
    assert_eq!(
        resumed.final_url.as_deref(),
        Some(format!("http://{seg_addr}/resumed.tif").as_str()),
        "segmented resume must preserve final_url metadata"
    );
    assert_eq!(sha256_file_hex(&seg_dest), sha256_hex(&payload_big));
}

#[test]
fn truncated_unknown_size_transfer_does_not_fabricate_100_percent_total_bytes() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = parse_http_headers(&stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            // First chunk triggers initial reported_once=true callback.
            let chunk1 = vec![0x41u8; 32 * 1024];
            let _ = stream.write_all(format!("{:x}\r\n", chunk1.len()).as_bytes());
            let _ = stream.write_all(&chunk1);
            let _ = stream.write_all(b"\r\n");
            let _ = stream.flush();
            // Second chunk arrives within < 200ms so it accumulates in pending_delta,
            // then connection closes mid-chunked-stream (no terminating 0\r\n\r\n).
            thread::sleep(Duration::from_millis(20));
            let chunk2 = vec![0x42u8; 16 * 1024];
            let _ = stream.write_all(format!("{:x}\r\n", chunk2.len()).as_bytes());
            let _ = stream.write_all(&chunk2);
            let _ = stream.write_all(b"\r\n");
            let _ = stream.flush();
            // Abruptly drop without final 0\r\n\r\n chunk terminator -> truncated/failed transfer.
        }
    });

    let tmp = TempDir::new("truncated_unknown_size");
    let dest = tmp.path().join("unknown_size.bin");
    let facade = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));
    let req = DirectTransferRequest::new(
        "trunc-unknown",
        "item-1",
        format!("http://{addr}/chunked.bin"),
        dest,
    )
    .with_expected_size(None)
    .with_probe_unknown_size_for_segmented(false)
    .with_options(Some(TransferOptions {
        max_attempts: 1,
        backoff: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        chunk_size: 16 * 1024,
        max_accepted_polls: 2,
        accepted_poll_timeout: Duration::from_secs(5),
    }))
    .with_allow_loopback(true);

    let mut progress_events = Vec::new();
    let err = facade
        .transfer_to_dest(&req, &TransferAuth::None, &|| false, &|| false, &mut |p| {
            progress_events.push(p)
        })
        .expect_err("truncated chunked transfer must fail");
    server.join().unwrap();
    assert!(!err.code.is_empty());
    assert!(
        progress_events.iter().any(|p| p.bytes_completed > 0),
        "expected at least one non-zero progress event"
    );
    for ev in &progress_events {
        assert_eq!(
            ev.total_bytes, None,
            "truncated unknown-size transfer must never fabricate total_bytes == Some(prev_bytes): {ev:?}"
        );
    }
}

#[test]
fn validated_strict_transfer_cleans_up_staging_sha256_sidecar_on_promote_and_failure() {
    let payload = Arc::new(make_deterministic_payload(64 * 1024));
    let expected_sha = sha256_hex(&payload);
    let server = spawn_range_server(
        Arc::clone(&payload),
        "\"sidecar-clean-v1\"",
        32 * 1024,
        Duration::ZERO,
        None,
        None,
    );
    let tmp = TempDir::new("sidecar_cleanup");
    let facade = DirectTransferFacade::new()
        .with_host_concurrency_tracker(Arc::new(HostConcurrencyTracker::default()))
        .with_presigned_cache(Arc::new(PresignedUrlCache::new()));

    // Case 1: Promotion cleans up `<staging>.sha256`.
    let ok_dest = tmp.path().join("promoted.tif");
    let ok_req = DirectTransferRequest::new(
        "sidecar-ok",
        "tile-1",
        format!("{}/ok.tif", server.url),
        ok_dest.clone(),
    )
    .with_strict_part_context(true)
    .with_allow_loopback(true);
    let ok_staging =
        insar_download::deterministic_staging_path_for(&ok_dest, "sidecar-ok", "tile-1");
    let done = facade
        .transfer_validated(
            &ok_req,
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
            |_| Ok(()),
        )
        .expect("validated strict transfer must succeed");
    assert_eq!(sha256_file_hex(&done.destination), expected_sha);
    assert!(!ok_staging.exists());
    let ok_sidecar = PathBuf::from(format!("{}.sha256", ok_staging.display()));
    assert!(
        !ok_sidecar.exists(),
        "staging .sha256 sidecar must be removed after promotion: {}",
        ok_sidecar.display()
    );

    // Case 2: Validation failure cleans up `<staging>.sha256`.
    let fail_dest = tmp.path().join("rejected.tif");
    let fail_req = DirectTransferRequest::new(
        "sidecar-fail",
        "tile-2",
        format!("{}/bad.tif", server.url),
        fail_dest.clone(),
    )
    .with_strict_part_context(true)
    .with_allow_loopback(true);
    let fail_staging =
        insar_download::deterministic_staging_path_for(&fail_dest, "sidecar-fail", "tile-2");
    let err = facade
        .transfer_validated(
            &fail_req,
            &TransferAuth::None,
            &|| false,
            &|| false,
            &mut |_| {},
            |_| Err("invalid raster".to_owned()),
        )
        .expect_err("validation failure must return error");
    assert_eq!(err.code, "VALIDATION_FAILED");
    assert!(!fail_dest.exists());
    assert!(!fail_staging.exists());
    let fail_sidecar = PathBuf::from(format!("{}.sha256", fail_staging.display()));
    assert!(
        !fail_sidecar.exists(),
        "staging .sha256 sidecar must be removed on validation failure: {}",
        fail_sidecar.display()
    );
}
