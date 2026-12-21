use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use insar_core::{
    AssetExecutionAuthority, AssetExecutionPolicy, DownloadFailure, DownloadItemProgress,
    DownloadItemResult, DownloadItemStatus, DownloadLayout, DownloadOutcome, FrozenSearchBatch,
    ProxyPolicy, SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest,
    StoreSearchBatchRequest, TaskLifecycleStatus,
};
use insar_download::{
    AuthRefreshPolicyId, BurstPrewarmOutcome, CredentialMaterial, DownloadScheduler, DownloadWork,
    DownloadWorker, HttpTransfer, ProductionDownloadWorker, ResolvedAsset, ResolvedMethod,
    ResolvedTransferResult, TransferOptions, TransferRequest, TransferUpdate, WorkerControl,
};
use insar_store::TaskStore;
use serde_json::{json, Map};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "burst-ms-prewarm-{}-{nonce}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tempdir() -> Result<TempDir, std::io::Error> {
    Ok(TempDir::new())
}

fn make_local_url(addr: std::net::SocketAddr, path: &str) -> String {
    format!("{}://{}{}", "http", addr, path)
}

fn parse_http_request(stream: &mut std::net::TcpStream) -> (String, Vec<(String, String)>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0_u8; 512];
    while let Ok(n) = stream.read(&mut chunk) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let raw = String::from_utf8_lossy(&buf);
    let mut lines = raw.split("\r\n");
    let req_line = lines.next().unwrap_or_default().to_owned();
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
        }
    }
    (req_line, headers)
}

fn parse_range_bounds(headers: &[(String, String)], total_len: usize) -> Option<(usize, usize)> {
    let raw = headers
        .iter()
        .find(|(k, _)| k == "range")
        .map(|(_, v)| v.as_str())?;
    let spec = raw.strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    let start: usize = start_s.parse().ok()?;
    let end_inclusive: usize = end_s.parse().ok()?;
    if start >= total_len || end_inclusive < start {
        return None;
    }
    Some((start, end_inclusive.min(total_len - 1)))
}

#[test]
fn burst_202_to_307_s3_runs_multisegment_despite_cmr_size_mismatch_and_reuses_direct_s3_url() {
    // 18 MiB S3 payload (> 16 MiB segment threshold), while CMR advisory size differs by +43_210 bytes.
    let s3_total: usize = 18 * 1024 * 1024 + 321;
    let cmr_advisory_size: u64 = (s3_total as u64) + 43_210;
    let mut payload = vec![0_u8; s3_total];
    payload[0..8].copy_from_slice(&[b'I', b'I', 42, 0, 8, 0, 0, 0]);
    for (idx, b) in payload[16..].iter_mut().enumerate() {
        *b = ((idx * 31 + 7) & 0xff) as u8;
    }
    let payload = Arc::new(payload);

    let s3_listener = TcpListener::bind("127.0.0.1:0").expect("bind s3");
    let s3_addr = s3_listener.local_addr().unwrap();
    let s3_range_hits = Arc::new(AtomicUsize::new(0));
    let s3_saw_leaked_auth = Arc::new(AtomicBool::new(false));
    let s3_stop = Arc::new(AtomicBool::new(false));

    let s3_payload = Arc::clone(&payload);
    let s3_hits_cl = Arc::clone(&s3_range_hits);
    let s3_leak_cl = Arc::clone(&s3_saw_leaked_auth);
    let s3_stop_cl = Arc::clone(&s3_stop);
    let s3_thread = thread::spawn(move || {
        let _ = s3_listener.set_nonblocking(true);
        while !s3_stop_cl.load(Ordering::Acquire) {
            match s3_listener.accept() {
                Ok((mut stream, _)) => {
                    let body_ref = Arc::clone(&s3_payload);
                    let hits_ref = Arc::clone(&s3_hits_cl);
                    let leak_ref = Arc::clone(&s3_leak_cl);
                    thread::spawn(move || {
                        let (_req_line, headers) = parse_http_request(&mut stream);
                        if headers
                            .iter()
                            .any(|(k, _)| k == "authorization" || k == "cookie")
                        {
                            leak_ref.store(true, Ordering::Release);
                        }
                        let total = body_ref.len();
                        if let Some((start, end_inc)) = parse_range_bounds(&headers, total) {
                            hits_ref.fetch_add(1, Ordering::AcqRel);
                            let slice = &body_ref[start..=end_inc];
                            let head = format!(
                                "HTTP/1.1 206 Partial Content\r\n\
                                 Accept-Ranges: bytes\r\n\
                                 ETag: \"s3-burst-etag-v1\"\r\n\
                                 Content-Range: bytes {start}-{end_inc}/{total}\r\n\
                                 Content-Length: {}\r\n\
                                 Connection: close\r\n\r\n",
                                slice.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(slice);
                        } else {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&body_ref);
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let asf_listener = TcpListener::bind("127.0.0.1:0").expect("bind asf");
    let asf_addr = asf_listener.local_addr().unwrap();
    let asf_hits = Arc::new(AtomicUsize::new(0));
    let asf_stop = Arc::new(AtomicBool::new(false));
    let asf_hits_cl = Arc::clone(&asf_hits);
    let asf_stop_cl = Arc::clone(&asf_stop);
    let asf_thread = thread::spawn(move || {
        let _ = asf_listener.set_nonblocking(true);
        while !asf_stop_cl.load(Ordering::Acquire) {
            match asf_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = parse_http_request(&mut stream);
                    let n = asf_hits_cl.fetch_add(1, Ordering::AcqRel) + 1;
                    if n == 1 {
                        let resp = "HTTP/1.1 202 Accepted\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                    } else {
                        let loc =
                            make_local_url(s3_addr, "/extracted/S1_BURST.tiff?X-Amz-Signature=ok");
                        let resp = format!(
                            "HTTP/1.1 307 Temporary Redirect\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let dir = tempdir().unwrap();
    let dest = dir.path().join("S1_BURST.tiff");
    let asf_url_str = make_local_url(asf_addr, "/S1_BURST.tiff");

    let mut asset = ResolvedAsset::new(&asf_url_str, ResolvedMethod::Get)
        .unwrap()
        .with_expected_size(Some(cmr_advisory_size));
    CredentialMaterial::bearer("fixture-earthdata-token")
        .unwrap()
        .apply_to(&mut asset)
        .unwrap();

    let transfer = HttpTransfer::new_with_proxy_policy(
        TransferOptions {
            timeout: Duration::from_secs(10),
            max_attempts: 2,
            backoff: Duration::from_millis(20),
            max_accepted_polls: 4,
            accepted_poll_timeout: Duration::from_secs(5),
            ..TransferOptions::default()
        },
        ProxyPolicy::Direct,
    )
    .unwrap();

    let req = TransferRequest::new(
        "burst-seg-task",
        "burst-seg-item",
        &asf_url_str,
        dest.clone(),
        Some(cmr_advisory_size),
    )
    .unwrap();
    let mut session = transfer.resolved_session();
    let observed_totals: Arc<Mutex<Vec<Option<u64>>>> = Arc::new(Mutex::new(Vec::new()));
    let totals_cl = Arc::clone(&observed_totals);

    let outcome = transfer.download_resolved(
        &req,
        &asset,
        AuthRefreshPolicyId::EarthdataBurstSessionV1,
        &mut session,
        &|| false,
        &|| false,
        &mut move |upd| {
            if let TransferUpdate::Progress(prog) = upd {
                totals_cl.lock().unwrap().push(prog.total_bytes);
            }
        },
    );

    asf_stop.store(true, Ordering::Release);
    s3_stop.store(true, Ordering::Release);
    let _ = asf_thread.join();
    let _ = s3_thread.join();

    let ResolvedTransferResult::Finished(res) = outcome else {
        panic!("expected Finished, got {outcome:?}");
    };
    assert_eq!(
        res.outcome,
        DownloadOutcome::Completed,
        "failure={:?}",
        res.failure
    );
    assert_eq!(res.bytes_written, s3_total as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), *payload);
    assert!(
        !s3_saw_leaked_auth.load(Ordering::Acquire),
        "must not leak Earthdata credentials to S3"
    );
    assert!(
        s3_range_hits.load(Ordering::Acquire) >= 5,
        "expected multi-segment S3 Range requests >= 5, got {}",
        s3_range_hits.load(Ordering::Acquire)
    );
    assert_eq!(
        asf_hits.load(Ordering::Acquire),
        2,
        "segment workers must reuse direct S3 presigned URL instead of re-hitting ASF gateway"
    );
    assert!(
        observed_totals
            .lock()
            .unwrap()
            .contains(&Some(s3_total as u64)),
        "progress updates must report authoritative S3 total_bytes"
    );
}

#[test]
fn bounded_burst_lookahead_prewarm_coordinator_respects_window_429_circuit_breaker_and_cancel() {
    let s3_listener = TcpListener::bind("127.0.0.1:0").expect("bind s3");
    let s3_addr = s3_listener.local_addr().unwrap();
    let s3_hits = Arc::new(AtomicUsize::new(0));
    let s3_stop = Arc::new(AtomicBool::new(false));
    let s3_hits_cl = Arc::clone(&s3_hits);
    let s3_stop_cl = Arc::clone(&s3_stop);
    let s3_thread = thread::spawn(move || {
        let _ = s3_listener.set_nonblocking(true);
        while !s3_stop_cl.load(Ordering::Acquire) {
            if let Ok((mut stream, _)) = s3_listener.accept() {
                let _ = parse_http_request(&mut stream);
                s3_hits_cl.fetch_add(1, Ordering::AcqRel);
                let _ =
                    stream.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\n\r\nX");
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    });

    let asf_listener = TcpListener::bind("127.0.0.1:0").expect("bind asf");
    let asf_addr = asf_listener.local_addr().unwrap();
    let asf_hits = Arc::new(AtomicUsize::new(0));
    let asf_stop = Arc::new(AtomicBool::new(false));
    let asf_hits_cl = Arc::clone(&asf_hits);
    let asf_stop_cl = Arc::clone(&asf_stop);
    let asf_thread = thread::spawn(move || {
        let _ = asf_listener.set_nonblocking(true);
        while !asf_stop_cl.load(Ordering::Acquire) {
            if let Ok((mut stream, _)) = asf_listener.accept() {
                let _ = parse_http_request(&mut stream);
                let n = asf_hits_cl.fetch_add(1, Ordering::AcqRel) + 1;
                let resp = match n {
                    1 | 2 => "HTTP/1.1 202 Accepted\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                    3 => {
                        let warm = make_local_url(s3_addr, "/warm.tiff");
                        format!(
                            "HTTP/1.1 307 Temporary Redirect\r\nLocation: {warm}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                    }
                    _ => "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 30\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                };
                let _ = stream.write_all(resp.as_bytes());
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    });

    let worker = ProductionDownloadWorker::new(TransferOptions::default()).unwrap();
    worker.configure_burst_prewarm_for_testing(Duration::from_millis(5), true);

    let dir = tempdir().unwrap();
    let mut store = TaskStore::open(dir.path().join("prewarm.sqlite")).unwrap();
    let mut items = Vec::new();
    for idx in 0..8 {
        let href = make_local_url(asf_addr, &format!("/S1_BURST_{idx}.tiff"));
        items.push(SnapshotItem {
            item_id: format!("S1_BURST_{idx}::tiff"),
            provider_id: "asf.catalog".to_owned(),
            display_name: format!("S1_BURST_{idx}.tiff"),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: Map::from_iter([("official_href".to_owned(), json!(href))]),
            payload: Map::from_iter([
                ("burst_asset".to_owned(), json!(true)),
                ("asset_role".to_owned(), json!("primary")),
                ("download_url".to_owned(), json!(href)),
                ("file_size_remote".to_owned(), json!(151_000_000_u64)),
            ]),
            asset_access: None,
            execution_policy: Some(AssetExecutionPolicy {
                authority: AssetExecutionAuthority::ResolverAuthoritative,
                policy_id: "asf.sentinel-1.burst.asset.v1".to_owned(),
                collection_profile_id: Some("asf.sentinel-1.burst.v1".to_owned()),
            }),
        });
    }
    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "batch-burst-prewarm".to_owned(),
                provider_id: "asf.catalog".to_owned(),
                created_at: "2026-12-21T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: None,
                query: Map::new(),
                search_stats: None,
                candidates: items.clone(),
            },
            workbench: SearchWorkbenchState {
                batch_id: "batch-burst-prewarm".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 25,
                revision: 0,
            },
            activate_workbench: false,
        })
        .unwrap();
    let out_dir = dir.path().join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let stored = store
        .create_task(&StoreCreateTaskRequest {
            task_id: "task-burst-prewarm".to_owned(),
            batch_id: "batch-burst-prewarm".to_owned(),
            selected_item_ids: items.iter().map(|i| i.item_id.clone()).collect(),
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 25,
            output_root: out_dir,
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-21T00:00:00Z".to_owned(),
        })
        .unwrap();

    let queued: Vec<DownloadWork> = items
        .into_iter()
        .map(|item| DownloadWork {
            task: stored.snapshot.clone(),
            item,
        })
        .collect();

    worker.notify_queued_lookahead("task-burst-prewarm", &queued);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let stats = worker.burst_prewarm_stats();
        if stats.rate_limited_count >= 1 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    let stats = worker.burst_prewarm_stats();
    assert_eq!(stats.triggered_count, 2);
    assert_eq!(stats.already_warm_count, 1);
    assert_eq!(stats.rate_limited_count, 1);
    assert_eq!(
        s3_hits.load(Ordering::Acquire),
        0,
        "307 prewarm probe must never fetch body bytes from S3"
    );
    let hits_after_breaker = asf_hits.load(Ordering::Acquire);
    assert_eq!(
        hits_after_breaker, 4,
        "429 circuit breaker must stop remaining queued items immediately"
    );

    worker.notify_queued_lookahead("task-burst-prewarm", &queued);
    thread::sleep(Duration::from_millis(40));
    assert_eq!(asf_hits.load(Ordering::Acquire), hits_after_breaker);

    worker.cancel_task_lookahead("task-burst-prewarm");

    let transfer =
        HttpTransfer::new_with_proxy_policy(TransferOptions::default(), ProxyPolicy::Direct)
            .unwrap();
    let cancel_asset = ResolvedAsset::new(
        &make_local_url(asf_addr, "/S1_CANCELLED.tiff"),
        ResolvedMethod::Get,
    )
    .unwrap();
    assert_eq!(
        transfer
            .prewarm_burst_extraction_once(&cancel_asset, None, &|| true)
            .unwrap(),
        BurstPrewarmOutcome::Cancelled
    );

    asf_stop.store(true, Ordering::Release);
    s3_stop.store(true, Ordering::Release);
    let _ = asf_thread.join();
    let _ = s3_thread.join();
}

struct SiblingStreamingWorker {
    first_item_attempts: AtomicUsize,
}

impl DownloadWorker for SiblingStreamingWorker {
    fn execute(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let dest = work.task.output_root.join(&work.item.display_name);
        if work.item.item_id == "S1_B2::tiff" {
            // Active sibling emits live positive throughput while S1_B1::tiff experiences a single-socket drop.
            progress(DownloadItemProgress {
                task_id: work.task.task_id.clone(),
                item_id: work.item.item_id.clone(),
                status: DownloadItemStatus::Active,
                bytes_completed: 64 * 1024 * 1024,
                total_bytes: Some(151_253_812),
                bytes_per_second: 12_000_000.0,
                attempt: 1,
                updated_at: "2026-12-21T00:00:02Z".to_owned(),
            });
            let wait_until = Instant::now() + Duration::from_millis(260);
            while Instant::now() < wait_until && !control.is_cancelled() && !control.is_paused() {
                thread::sleep(Duration::from_millis(15));
            }
            if control.is_paused() {
                return DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Interrupted,
                    destination: dest,
                    bytes_written: 64 * 1024 * 1024,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-12-21T00:00:03Z".to_owned(),
                };
            }
            std::fs::write(&dest, b"ok-b2").unwrap();
            return DownloadItemResult {
                task_id: work.task.task_id,
                item_id: work.item.item_id,
                outcome: DownloadOutcome::Completed,
                destination: dest,
                bytes_written: 151_253_812,
                attempt_count: 1,
                failure: None,
                finished_at: "2026-12-21T00:00:04Z".to_owned(),
            };
        }

        if work.item.item_id == "S1_B1::tiff" {
            let attempt = self.first_item_attempts.fetch_add(1, Ordering::AcqRel) + 1;
            if attempt == 1 {
                thread::sleep(Duration::from_millis(80));
                return DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Failed,
                    destination: dest,
                    bytes_written: 1024,
                    attempt_count: 1,
                    failure: Some(DownloadFailure {
                        code: "DL005".to_owned(),
                        reason_zh: "单连接瞬断 network_cause=connect [source=network]".to_owned(),
                        retryable: true,
                    }),
                    finished_at: "2026-12-21T00:00:02Z".to_owned(),
                };
            }
        }

        std::fs::write(&dest, b"ok").unwrap();
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id.clone(),
            outcome: DownloadOutcome::Completed,
            destination: dest,
            bytes_written: if work.item.item_id.ends_with("::xml") {
                24_576
            } else {
                151_253_812
            },
            attempt_count: 1,
            failure: None,
            finished_at: "2026-12-21T00:00:05Z".to_owned(),
        }
    }
}

#[test]
fn burst_task_telemetry_preserves_total_bytes_with_unmeasured_xml_and_defers_isolated_hiccup_when_sibling_streams(
) {
    let dir = tempdir().unwrap();
    let store_path = dir.path().join("store.sqlite");
    let mut store = TaskStore::open(&store_path).unwrap();

    let tiff_item = SnapshotItem {
        item_id: "S1_B1::tiff".to_owned(),
        provider_id: "asf.catalog".to_owned(),
        display_name: "S1_B1.tiff".to_owned(),
        acquisition_datetime: None,
        footprint_geojson: None,
        metadata: Map::new(),
        payload: Map::from_iter([
            ("burst_asset".to_owned(), json!(true)),
            ("asset_role".to_owned(), json!("primary")),
            ("file_size_remote".to_owned(), json!(151_253_812_u64)),
        ]),
        asset_access: None,
        execution_policy: Some(AssetExecutionPolicy {
            authority: AssetExecutionAuthority::ResolverAuthoritative,
            policy_id: "asf.sentinel-1.burst.asset.v1".to_owned(),
            collection_profile_id: Some("asf.sentinel-1.burst.v1".to_owned()),
        }),
    };
    let xml_item = SnapshotItem {
        item_id: "S1_B1::xml".to_owned(),
        provider_id: "asf.catalog".to_owned(),
        display_name: "S1_B1.xml".to_owned(),
        acquisition_datetime: None,
        footprint_geojson: None,
        metadata: Map::new(),
        payload: Map::from_iter([
            ("burst_asset".to_owned(), json!(true)),
            ("asset_role".to_owned(), json!("metadata")),
        ]),
        asset_access: None,
        execution_policy: Some(AssetExecutionPolicy {
            authority: AssetExecutionAuthority::ResolverAuthoritative,
            policy_id: "asf.sentinel-1.burst.asset.v1".to_owned(),
            collection_profile_id: Some("asf.sentinel-1.burst.v1".to_owned()),
        }),
    };
    let tiff_item_2 = SnapshotItem {
        item_id: "S1_B2::tiff".to_owned(),
        display_name: "S1_B2.tiff".to_owned(),
        ..tiff_item.clone()
    };

    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "batch-burst-total".to_owned(),
                provider_id: "asf.catalog".to_owned(),
                created_at: "2026-12-21T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: None,
                query: Map::new(),
                search_stats: None,
                candidates: vec![tiff_item, tiff_item_2, xml_item],
            },
            workbench: SearchWorkbenchState {
                batch_id: "batch-burst-total".to_owned(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 25,
                revision: 0,
            },
            activate_workbench: false,
        })
        .unwrap();
    let out_dir = dir.path().join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let created = store
        .create_task(&StoreCreateTaskRequest {
            task_id: "task-burst-total".to_owned(),
            batch_id: "batch-burst-total".to_owned(),
            selected_item_ids: vec![
                "S1_B1::tiff".to_owned(),
                "S1_B2::tiff".to_owned(),
                "S1_B1::xml".to_owned(),
            ],
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 25,
            output_root: out_dir,
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-21T00:00:00Z".to_owned(),
        })
        .unwrap();

    // 1) core_restore reports concrete total_bytes & source_total_bytes (NOT None / 总量未知)!
    let restored = store.core_restore(true).unwrap();
    let summary = restored
        .tasks
        .iter()
        .find(|s| s.task_id == created.snapshot.task_id)
        .expect("burst task summary");
    assert_eq!(summary.total_bytes, Some(151_253_812 * 2));
    assert_eq!(summary.source_total_bytes, Some(151_253_812 * 2));

    // 2) Start real DownloadScheduler: while S1_B2::tiff streams at 12 MB/s, S1_B1::tiff's isolated
    //    connect drop must defer to tail retry and finish the task without triggering network auto-pause!
    let shared_store = Arc::new(Mutex::new(store));
    let worker = Arc::new(SiblingStreamingWorker {
        first_item_attempts: AtomicUsize::new(0),
    });
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&shared_store),
        Arc::clone(&worker) as Arc<dyn DownloadWorker>,
        Duration::from_millis(20),
    );

    let deadline = Instant::now() + Duration::from_secs(6);
    let mut final_status = TaskLifecycleStatus::Running;
    while Instant::now() < deadline {
        let guard = shared_store.lock().unwrap();
        let network_paused = guard.load_network_paused_tasks().unwrap();
        assert!(
            !network_paused.contains_key("task-burst-total"),
            "task must not enter network auto-pause while sibling S1_B2::tiff has live throughput"
        );
        final_status = guard
            .load_task("task-burst-total")
            .unwrap()
            .unwrap()
            .runtime
            .status;
        if final_status == TaskLifecycleStatus::Completed {
            break;
        }
        drop(guard);
        thread::sleep(Duration::from_millis(25));
    }

    scheduler.shutdown();
    assert_eq!(final_status, TaskLifecycleStatus::Completed);
    assert_eq!(worker.first_item_attempts.load(Ordering::Acquire), 2);
}
