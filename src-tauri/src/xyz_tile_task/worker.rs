//! Bounded `sync_channel` worker pool for async XYZ / Wayback tile downloads.
//!
//! Features:
//! - Configurable concurrency (shared `reqwest::blocking::Client`)
//! - Self-contained SSRF + DNS-rebinding + manual redirect guard
//! - Interruptible token-bucket QPS limiter
//! - Instant Pause (`Condvar` wait + sidecar flush) and Cancel (`<500 ms` join)
//! - Cross-platform disk-space headroom watchdog via `insar_download::disk_guard`

use std::io::Read;
use std::net::ToSocketAddrs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use insar_download::disk_guard::{default_free_space_probe, FreeSpaceProbe};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};

use crate::geodata_tools::{
    build_http_client_with_timeout, build_xyz_tile_url, inspect_xyz_tile_header, is_tianditu_host,
    is_valid_tile_image_bytes, redact_tile_url_secrets, resolve_tianditu_tokens, TiandituTokenPool,
    EOSTAGE_TILE_USER_AGENT,
};
use crate::xyz_tile_task::cursor::XyzTileCursor;
use crate::xyz_tile_task::registry::XyzTileControl;
use crate::xyz_tile_task::spec::{is_blocked_ip, validate_url_ssrf, ResolvedXyzTileSpec};
use crate::xyz_tile_task::telemetry::{TileDownloadPhase, TileProgressTracker};
use crate::xyz_tile_task::writers::{WriterFinalizeSummary, XyzTileWriterSession};

const MAX_REDIRECT_HOPS: usize = 5;
const MAX_TILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_FETCH_ATTEMPTS: usize = 3;
const HTTP_TIMEOUT_SECS: u64 = 25;
const DISK_CHECK_INTERVAL_TILES: u64 = 256;
pub const DEFAULT_MIN_FREE_DISK_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
pub enum WorkerRunOutcome {
    Completed(WriterFinalizeSummary),
    Cancelled,
    Failed(String),
}

enum WorkerEvent {
    Fetched {
        z: u32,
        x: u32,
        y: u32,
        bytes: Vec<u8>,
        ext: Option<&'static str>,
    },
    Failed {
        reason: String,
    },
}

/// Simple interruptible token-bucket / spacing rate limiter shared across
/// worker threads.
struct QpsRateLimiter {
    interval: Duration,
    next_slot: Mutex<Instant>,
}

impl QpsRateLimiter {
    fn new(max_qps: f64) -> Self {
        let clamped = max_qps.max(0.5);
        let interval = Duration::from_secs_f64(1.0 / clamped);
        Self {
            interval,
            next_slot: Mutex::new(Instant::now()),
        }
    }

    fn acquire(&self, control: &XyzTileControl) -> bool {
        if control.is_cancelled() {
            return false;
        }
        let wait_for = {
            let mut slot = match self.next_slot.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let now = Instant::now();
            if *slot <= now {
                *slot = now + self.interval;
                Duration::ZERO
            } else {
                let target = *slot;
                *slot = target + self.interval;
                target.saturating_duration_since(now)
            }
        };
        if wait_for.is_zero() {
            return !control.is_cancelled();
        }
        control.wait_interruptible(wait_for)
    }
}

/// Execute the full bounded-memory async download pipeline on the calling
/// coordinator thread (which spawns bounded worker threads and joins them
/// deterministically before returning).
pub fn run_tile_download_pipeline(
    spec: &ResolvedXyzTileSpec,
    app_data_dir: &Path,
    control: Arc<XyzTileControl>,
    tracker: Arc<TileProgressTracker>,
    min_free_disk_bytes: u64,
) -> WorkerRunOutcome {
    let free_probe = default_free_space_probe();
    if let Err(err) =
        check_disk_headroom(free_probe.as_ref(), &spec.output_dir, min_free_disk_bytes)
    {
        tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
        return WorkerRunOutcome::Failed(err);
    }

    let mut writer = match XyzTileWriterSession::open(
        spec.export_format,
        &spec.output_path,
        &spec.resume_fingerprint,
        spec.resume,
    ) {
        Ok(w) => w,
        Err(err) => {
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    let client = match build_http_client_with_timeout(app_data_dir, HTTP_TIMEOUT_SECS) {
        Ok(c) => Arc::new(c),
        Err(err) => {
            writer.abort_and_cleanup();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    let header_map = match build_header_map(&spec.validated_headers) {
        Ok(h) => Arc::new(h),
        Err(err) => {
            writer.abort_and_cleanup();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    let needs_tianditu = spec
        .effective_source_key
        .to_ascii_lowercase()
        .starts_with("tianditu_")
        || (!spec.custom_url_template.is_empty() && is_tianditu_host(&spec.custom_url_template));
    let tianditu_pool = if needs_tianditu {
        let tokens = resolve_tianditu_tokens(app_data_dir);
        if tokens.is_empty() {
            None
        } else {
            Some(Arc::new(TiandituTokenPool::new(tokens)))
        }
    } else {
        None
    };

    tracker.set_phase(TileDownloadPhase::Downloading, None);

    let concurrency = spec.concurrency.max(1);
    let channel_cap = (concurrency * 4).clamp(8, 64);
    let (job_tx, job_rx) = mpsc::sync_channel::<(u32, u32, u32)>(channel_cap);
    let (res_tx, res_rx) = mpsc::sync_channel::<WorkerEvent>(channel_cap);
    let shared_job_rx = Arc::new(Mutex::new(job_rx));
    let rate_limiter = Arc::new(QpsRateLimiter::new(spec.max_qps));

    // Spawn HTTP worker pool.
    let mut worker_handles = Vec::with_capacity(concurrency);
    for worker_idx in 0..concurrency {
        let rx = Arc::clone(&shared_job_rx);
        let tx = res_tx.clone();
        let ctrl = Arc::clone(&control);
        let limiter = Arc::clone(&rate_limiter);
        let http = Arc::clone(&client);
        let headers = Arc::clone(&header_map);
        let tdt_pool = tianditu_pool.clone();
        let source_key = spec.effective_source_key.clone();
        let custom_tpl = spec.custom_url_template.clone();
        let allow_loopback = spec.allow_loopback_for_test;

        let builder = thread::Builder::new().name(format!("xyz-tile-worker-{worker_idx}"));
        let spawn_res = builder.spawn(move || {
            worker_loop(
                rx,
                tx,
                ctrl,
                limiter,
                http,
                headers,
                tdt_pool,
                &source_key,
                &custom_tpl,
                allow_loopback,
            );
        });
        if let Ok(handle) = spawn_res {
            worker_handles.push(handle);
        }
    }
    drop(res_tx);

    // Coordinate streaming cursor -> bounded job channel -> writer session
    // using a single producer/writer pump so `writer.contains_tile(...)` stays
    // single-threaded (zero SQLite lock contention across workers).
    let cursor = XyzTileCursor::new(
        spec.bbox,
        spec.polygon_rings.clone(),
        spec.zoom_levels.clone(),
    );

    let mut tiles_since_disk_check: u64 = 0;
    let mut inflight: usize = 0;
    let mut fatal_error: Option<String> = None;
    let mut last_failure_reason: Option<String> = None;
    let mut any_tile_present = false;
    let mut cursor_iter = cursor.into_iter().peekable();

    loop {
        if control.is_cancelled() {
            break;
        }
        if control.is_paused() {
            if let Err(err) = writer.pause_and_flush() {
                fatal_error = Some(err);
                break;
            }
            tracker.set_phase(TileDownloadPhase::Paused, None);
            if !control.wait_while_paused() {
                break;
            }
            tracker.set_phase(TileDownloadPhase::Downloading, None);
        }

        // Fill bounded worker queue up to `channel_cap` without blocking writer drain.
        while inflight < channel_cap {
            if control.is_cancelled() || control.is_paused() {
                break;
            }
            let Some((z, x, y)) = cursor_iter.next() else {
                break;
            };
            if spec.resume {
                match writer.contains_tile(z, x, y) {
                    Ok(true) => {
                        any_tile_present = true;
                        tracker.record_skipped();
                        continue;
                    }
                    Ok(false) => {}
                    Err(err) => {
                        fatal_error = Some(err);
                        break;
                    }
                }
            }
            if job_tx.send((z, x, y)).is_err() {
                fatal_error = Some("XYZ_WORKER_CHANNEL_CLOSED".to_owned());
                break;
            }
            inflight += 1;
        }

        if fatal_error.is_some() || control.is_cancelled() {
            break;
        }

        if inflight == 0 && cursor_iter.peek().is_none() {
            break;
        }

        if inflight > 0 {
            match res_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(WorkerEvent::Fetched {
                    z,
                    x,
                    y,
                    bytes,
                    ext,
                }) => {
                    inflight = inflight.saturating_sub(1);
                    let byte_len = bytes.len() as u64;
                    if let Err(err) = writer.write_tile(z, x, y, &bytes, ext) {
                        fatal_error = Some(err);
                        break;
                    }
                    any_tile_present = true;
                    tracker.record_completed(byte_len);
                    tiles_since_disk_check += 1;
                    if tiles_since_disk_check >= DISK_CHECK_INTERVAL_TILES {
                        tiles_since_disk_check = 0;
                        if let Err(err) = check_disk_headroom(
                            free_probe.as_ref(),
                            &spec.output_dir,
                            min_free_disk_bytes,
                        ) {
                            fatal_error = Some(err);
                            break;
                        }
                    }
                }
                Ok(WorkerEvent::Failed { reason }) => {
                    inflight = inflight.saturating_sub(1);
                    last_failure_reason = Some(reason);
                    tracker.record_failed();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break;
                }
            }
        }
    }

    // Signal workers to exit cleanly and join them before touching final files.
    drop(job_tx);
    for handle in worker_handles {
        let _ = handle.join();
    }

    if control.is_cancelled() {
        writer.abort_and_cleanup();
        tracker.set_phase(TileDownloadPhase::Cancelled, None);
        return WorkerRunOutcome::Cancelled;
    }

    if let Some(err) = fatal_error {
        let _ = writer.pause_and_flush();
        tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
        return WorkerRunOutcome::Failed(err);
    }

    if !any_tile_present {
        let reason = last_failure_reason
            .unwrap_or_else(|| "XYZ_ALL_TILES_FAILED: no valid tiles were downloaded".to_owned());
        writer.abort_and_cleanup();
        tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
        return WorkerRunOutcome::Failed(reason);
    }

    tracker.set_phase(TileDownloadPhase::Packaging, None);
    let center_zoom = spec
        .zoom_levels
        .get(spec.zoom_levels.len() / 2)
        .copied()
        .unwrap_or(10);
    let description = format!(
        "EOStage XYZ tile archive (source={}, zooms={:?})",
        spec.effective_source_key, spec.zoom_levels
    );
    match writer.finalize(
        &spec.display_name,
        &description,
        spec.bbox,
        center_zoom,
        "png",
    ) {
        Ok(summary) => {
            tracker.set_phase(TileDownloadPhase::Completed, None);
            WorkerRunOutcome::Completed(summary)
        }
        Err(err) => {
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            WorkerRunOutcome::Failed(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    rx: Arc<Mutex<Receiver<(u32, u32, u32)>>>,
    tx: mpsc::SyncSender<WorkerEvent>,
    control: Arc<XyzTileControl>,
    rate_limiter: Arc<QpsRateLimiter>,
    client: Arc<reqwest::blocking::Client>,
    headers: Arc<HeaderMap>,
    tianditu_pool: Option<Arc<TiandituTokenPool>>,
    source_key: &str,
    custom_tpl: &str,
    allow_loopback: bool,
) {
    loop {
        if !control.wait_while_paused() {
            return;
        }
        let job = {
            let guard = match rx.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.recv_timeout(Duration::from_millis(50))
        };
        let (z, x, y) = match job {
            Ok(coords) => coords,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };

        if !rate_limiter.acquire(&control) {
            return;
        }
        if !control.wait_while_paused() {
            return;
        }

        let token = tianditu_pool
            .as_ref()
            .and_then(|pool| pool.next_token().map(|(_, tok)| tok))
            .unwrap_or_default();
        let url = build_xyz_tile_url(source_key, custom_tpl, z, x, y, &token);

        let fetch_result =
            fetch_tile_with_retries(&client, &url, &headers, &control, allow_loopback);

        match fetch_result {
            Ok(bytes) => {
                let info = inspect_xyz_tile_header(&bytes);
                let ext = info.detected_ext;
                if tx
                    .send(WorkerEvent::Fetched {
                        z,
                        x,
                        y,
                        bytes,
                        ext,
                    })
                    .is_err()
                {
                    return;
                }
            }
            Err(reason) => {
                if control.is_cancelled() {
                    return;
                }
                if tx.send(WorkerEvent::Failed { reason }).is_err() {
                    return;
                }
            }
        }
    }
}

fn fetch_tile_with_retries(
    client: &reqwest::blocking::Client,
    url: &str,
    headers: &HeaderMap,
    control: &XyzTileControl,
    allow_loopback: bool,
) -> Result<Vec<u8>, String> {
    let mut last_err = String::new();
    for attempt in 0..MAX_FETCH_ATTEMPTS {
        if control.is_cancelled() {
            return Err("XYZ_CANCELLED".to_owned());
        }
        if !control.wait_while_paused() {
            return Err("XYZ_CANCELLED".to_owned());
        }
        match fetch_tile_ssrf_guarded(client, url, headers, allow_loopback) {
            Ok(bytes) => {
                if is_valid_tile_image_bytes(&bytes) {
                    return Ok(bytes);
                }
                // Accept non-empty PBF/MVT payloads if template clearly serves vector tiles.
                let lower = url.to_ascii_lowercase();
                if (lower.contains(".pbf") || lower.contains(".mvt")) && !bytes.is_empty() {
                    return Ok(bytes);
                }
                last_err = format!(
                    "XYZ_INVALID_TILE_PAYLOAD: invalid tile image bytes from {}",
                    redact_tile_url_secrets(url)
                );
            }
            Err(FetchError::Permanent(msg)) => return Err(msg),
            Err(FetchError::Retryable(msg)) => {
                last_err = msg;
            }
        }
        if attempt + 1 < MAX_FETCH_ATTEMPTS {
            let backoff = Duration::from_millis(150u64 << attempt);
            if !control.wait_interruptible(backoff) {
                return Err("XYZ_CANCELLED".to_owned());
            }
        }
    }
    Err(last_err)
}

enum FetchError {
    Retryable(String),
    Permanent(String),
}

fn fetch_tile_ssrf_guarded(
    client: &reqwest::blocking::Client,
    raw_url: &str,
    headers: &HeaderMap,
    allow_loopback: bool,
) -> Result<Vec<u8>, FetchError> {
    let mut current_url = reqwest::Url::parse(raw_url).map_err(|e| {
        FetchError::Permanent(format!(
            "XYZ_INVALID_URL: {}: {e}",
            redact_tile_url_secrets(raw_url)
        ))
    })?;

    for _hop in 0..=MAX_REDIRECT_HOPS {
        validate_url_ssrf(&current_url, allow_loopback).map_err(FetchError::Permanent)?;
        verify_dns_ssrf(&current_url, allow_loopback).map_err(FetchError::Permanent)?;

        let resp = client
            .get(current_url.clone())
            .headers(headers.clone())
            .send()
            .map_err(|e| {
                FetchError::Retryable(format!(
                    "XYZ_HTTP_ERROR: {}: {e}",
                    redact_tile_url_secrets(current_url.as_str())
                ))
            })?;

        let status = resp.status();
        if status.is_redirection() {
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| FetchError::Permanent("XYZ_REDIRECT_MISSING_LOCATION".to_owned()))?;
            current_url = current_url
                .join(location)
                .map_err(|e| FetchError::Permanent(format!("XYZ_REDIRECT_INVALID_URL: {e}")))?;
            continue;
        }

        if status.is_success() {
            let mut buf = Vec::with_capacity(32 * 1024);
            let mut limited = resp.take((MAX_TILE_BYTES + 1) as u64);
            limited
                .read_to_end(&mut buf)
                .map_err(|e| FetchError::Retryable(format!("XYZ_BODY_READ_FAILED: {e}")))?;
            if buf.len() > MAX_TILE_BYTES {
                return Err(FetchError::Permanent(
                    "XYZ_TILE_TOO_LARGE: response exceeded 16 MiB".to_owned(),
                ));
            }
            return Ok(buf);
        }

        let code = status.as_u16();
        let msg = format!(
            "XYZ_HTTP_{code}: {}",
            redact_tile_url_secrets(current_url.as_str())
        );
        if code == 429 || code == 408 || code >= 500 {
            return Err(FetchError::Retryable(msg));
        }
        return Err(FetchError::Permanent(msg));
    }

    Err(FetchError::Permanent(
        "XYZ_TOO_MANY_REDIRECTS: exceeded 5 redirect hops".to_owned(),
    ))
}

fn verify_dns_ssrf(url: &reqwest::Url, allow_loopback: bool) -> Result<(), String> {
    let host = url
        .host_str()
        .ok_or_else(|| "XYZ_SSRF_MISSING_HOST".to_owned())?;
    let port = url.port_or_known_default().unwrap_or(443);
    if let Ok(addrs) = (host, port).to_socket_addrs() {
        for addr in addrs {
            if is_blocked_ip(addr.ip(), allow_loopback) {
                return Err(format!(
                    "XYZ_SSRF_DNS_BLOCKED: host '{host}' resolved to blocked IP '{}'",
                    addr.ip()
                ));
            }
        }
    }
    Ok(())
}

fn build_header_map(validated_headers: &[(String, String)]) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    let ua = HeaderValue::from_static(EOSTAGE_TILE_USER_AGENT);
    map.insert(USER_AGENT, ua);
    for (k, v) in validated_headers {
        let name = HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| format!("XYZ_INVALID_HEADER_NAME: {e}"))?;
        let val = HeaderValue::from_str(v).map_err(|e| format!("XYZ_INVALID_HEADER_VALUE: {e}"))?;
        map.insert(name, val);
    }
    Ok(map)
}

pub fn check_disk_headroom(
    probe: &dyn FreeSpaceProbe,
    output_dir: &Path,
    min_free_bytes: u64,
) -> Result<(), String> {
    if min_free_bytes == 0 {
        return Ok(());
    }
    // Walk up to the nearest existing ancestor if `output_dir` hasn't been created yet.
    let mut target = output_dir;
    while !target.exists() {
        let Some(parent) = target.parent() else {
            break;
        };
        target = parent;
    }
    if let Some(space) = probe.volume_space(target) {
        if space.free_bytes < min_free_bytes {
            return Err(format!(
                "XYZ_DISK_SPACE_LOW: free space {} MiB is below required headroom {} MiB",
                space.free_bytes / (1024 * 1024),
                min_free_bytes / (1024 * 1024),
            ));
        }
    }
    Ok(())
}
