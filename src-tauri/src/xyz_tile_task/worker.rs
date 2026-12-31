//! Bounded `sync_channel` worker pool for async XYZ / Wayback / NASA GIBS tile downloads.
//!
//! Features:
//! - Configurable concurrency with DNS-pinned per-`(host, port)` HTTP clients
//! - Fail-closed SSRF + DNS-rebinding + HTTPS-downgrade + cross-origin redirect header stripping
//! - Interruptible token-bucket QPS limiter
//! - Resumable WAL SQLite tile cache (`tiles.sqlite`) with zero-duplicate-HTTP resume
//! - Dedicated low-concurrency missing-tile repair pass (`phase: repairing_missing`)
//! - Pure-Rust GCJ-02 rectification (`phase: rectifying`) + overlay compositing
//! - Instant Pause (`Condvar` wait + cache flush) and Cancel (`<500 ms` join)
//! - Cross-platform disk-space headroom watchdog
//! - Sparse coverage (404/204) vs. hard transport/auth failure separation

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use insar_core::ProxyPolicy;
use insar_download::disk_guard::{default_free_space_probe, FreeSpaceProbe};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};

use crate::direct_download_bridge::proxy_policy_for_app_dir;
use crate::geodata_tools::{
    inspect_xyz_tile_header, is_valid_tile_image_bytes, plan_gcj02_source_tiles,
    redact_tile_url_secrets, resolve_tianditu_tokens, TiandituTokenPool, EOSTAGE_TILE_USER_AGENT,
};
use crate::xyz_tile_task::cursor::{zoom_tile_range, XyzTileCursor};
use crate::xyz_tile_task::overlay::{
    build_overlay_tile_url, map_base_tile_to_overlay, overlay_is_gcj02,
    overlay_needs_datum_alignment, plan_datum_aligned_overlay_tiles,
    warp_overlay_tiles_for_base_tile_rgba,
};
use crate::xyz_tile_task::pmtiles_v2::MAX_PMTILES_TILE_BYTES;
use crate::xyz_tile_task::registry::XyzTileControl;
use crate::xyz_tile_task::spec::{
    build_async_xyz_tile_url_with_date, is_blocked_ip, is_custom_xyz_source_key, is_tun_fake_ip,
    validate_url_ssrf, ResolvedXyzTileSpec, XyzExportFormat, XYZ_GRID_SPLIT_MAX_TILES,
};
use crate::xyz_tile_task::telemetry::{TileDownloadPhase, TileProgressTracker};
use crate::xyz_tile_task::tile_cache::{
    TileCacheDb, TILE_LAYER_BASE, TILE_LAYER_OVERLAY, TILE_LAYER_RECTIFIED_BASE,
    TILE_LAYER_RECTIFIED_OVERLAY,
};
use crate::xyz_tile_task::writers::{
    export_from_tile_cache, FinalizeOutcome, WriterFinalizeSummary, XyzTargetLockGuard,
    XyzTileWriterSession,
};

const MAX_REDIRECT_HOPS: usize = 5;
const MAX_TILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_FETCH_ATTEMPTS: usize = 3;
const REPAIR_MAX_PASSES: usize = 2;
const HTTP_TIMEOUT_SECS: u64 = 25;
const DISK_CHECK_INTERVAL_TILES: u64 = 256;
const DISK_CHECK_INTERVAL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PINNED_CLIENT_CACHE_ENTRIES: usize = 32;
pub const DEFAULT_MIN_FREE_DISK_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
pub enum WorkerRunOutcome {
    Completed(WriterFinalizeSummary),
    Paused(String),
    Cancelled,
    Failed(String),
}

#[derive(Clone, Copy, Debug)]
enum TileFetchKind {
    Base,
    Overlay,
}

#[derive(Clone, Copy, Debug)]
struct FetchJob {
    z: u32,
    x: u32,
    y: u32,
    kind: TileFetchKind,
}

enum WorkerEvent {
    Fetched {
        z: u32,
        x: u32,
        y: u32,
        kind: TileFetchKind,
        bytes: Vec<u8>,
        ext: Option<&'static str>,
        http_status: u16,
    },
    /// Sparse coverage miss (HTTP 404 or 204) — does not corrupt the archive.
    Missing {
        z: u32,
        x: u32,
        y: u32,
        kind: TileFetchKind,
        http_status: u16,
    },
    /// Hard transport, auth, SSRF, or invalid-payload failure after retries.
    HardFailed {
        z: u32,
        x: u32,
        y: u32,
        kind: TileFetchKind,
        http_status: Option<u16>,
        reason: String,
    },
}

type PinnedClientEntry = (Vec<SocketAddr>, Arc<reqwest::blocking::Client>);
type PinnedClientMap = HashMap<(String, u16, String), PinnedClientEntry>;

/// Transport route resolved for a single XYZ tile HTTP hop.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum XyzHopTransport {
    Direct {
        pinned_addrs: Vec<SocketAddr>,
    },
    BuiltinHttpsProxy {
        proxy_url: String,
    },
    CustomPinnedProxy {
        proxy_url: String,
        public_addrs: Vec<SocketAddr>,
    },
}

fn is_same_official_domain(initial_host: &str, next_host: &str) -> bool {
    let init = initial_host.trim_end_matches('.').to_ascii_lowercase();
    let next = next_host.trim_end_matches('.').to_ascii_lowercase();
    if init.is_empty() || next.is_empty() {
        return false;
    }
    if init == next {
        return true;
    }
    let init_labels: Vec<&str> = init.split('.').collect();
    let next_labels: Vec<&str> = next.split('.').collect();
    if init_labels.len() < 2 || next_labels.len() < 2 {
        return false;
    }
    let init_base = (
        init_labels[init_labels.len() - 2],
        init_labels[init_labels.len() - 1],
    );
    let next_base = (
        next_labels[next_labels.len() - 2],
        next_labels[next_labels.len() - 1],
    );
    if matches!(
        init_base.0,
        "co" | "com" | "org" | "net" | "gov" | "edu" | "ac"
    ) && init_base.1.len() == 2
    {
        return init_labels.len() >= 3
            && next_labels.len() >= 3
            && init_labels[init_labels.len() - 3..] == next_labels[next_labels.len() - 3..];
    }
    init_base == next_base
}

type SystemProxyLookupFn = dyn Fn(&str, &str, u16) -> Result<Option<String>, String>;
type DnsLookupFn = dyn Fn(&str, u16) -> std::io::Result<Vec<SocketAddr>>;

/// Resolve the SSRF-enforced transport plan for a single XYZ tile hop.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_xyz_hop_transport_with(
    current_url: &reqwest::Url,
    source_key: &str,
    unknown_cross_origin_redirect: bool,
    proxy_policy: ProxyPolicy,
    allow_loopback: bool,
    system_proxy_lookup: &SystemProxyLookupFn,
    dns_lookup: &DnsLookupFn,
) -> Result<XyzHopTransport, String> {
    let host = current_url
        .host_str()
        .ok_or_else(|| "XYZ_SSRF_MISSING_HOST".to_owned())?;
    let port = current_url.port_or_known_default().unwrap_or(443);

    let active_proxy: Option<String> = if allow_loopback {
        None
    } else {
        match proxy_policy {
            ProxyPolicy::Direct => None,
            ProxyPolicy::Manual(manual) => Some(manual.url().to_owned()),
            ProxyPolicy::System => system_proxy_lookup(current_url.scheme(), host, port)
                .map_err(|e| format!("XYZ_HTTP_PROXY_INVALID: {e}"))?,
        }
    };

    if let Some(proxy_url) = active_proxy {
        let is_builtin_official_https = !is_custom_xyz_source_key(source_key)
            && !unknown_cross_origin_redirect
            && current_url.scheme() == "https";
        if is_builtin_official_https {
            return Ok(XyzHopTransport::BuiltinHttpsProxy { proxy_url });
        }

        if current_url.scheme() != "https" {
            return Err(format!(
                "XYZ_SSRF_PROXY_HTTPS_REQUIRED: custom or cross-origin proxied tile URL must use https ({})",
                redact_tile_url_secrets(current_url.as_str())
            ));
        }
        let addrs =
            verify_dns_ssrf_strict_public_with_resolver(current_url, allow_loopback, |h, p| {
                dns_lookup(h, p)
            })?;
        return Ok(XyzHopTransport::CustomPinnedProxy {
            proxy_url,
            public_addrs: addrs,
        });
    }

    let addrs =
        verify_dns_ssrf_with_resolver(current_url, allow_loopback, |h, p| dns_lookup(h, p))?;
    let has_tun_fake_ip = addrs.iter().any(|a| is_tun_fake_ip(a.ip()));
    let pinned_addrs = if has_tun_fake_ip { Vec::new() } else { addrs };
    Ok(XyzHopTransport::Direct { pinned_addrs })
}

struct PinnedClientCache {
    app_data_dir: PathBuf,
    entries: Mutex<PinnedClientMap>,
}

impl PinnedClientCache {
    fn new(app_data_dir: PathBuf) -> Self {
        Self {
            app_data_dir,
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn effective_proxy_policy(&self, url: &str, allow_loopback: bool) -> ProxyPolicy {
        if allow_loopback {
            ProxyPolicy::Direct
        } else {
            proxy_policy_for_app_dir(&self.app_data_dir, url)
        }
    }

    fn get_or_build_direct(
        &self,
        host: &str,
        port: u16,
        addrs: &[SocketAddr],
    ) -> Result<Arc<reqwest::blocking::Client>, String> {
        let key = (host.to_ascii_lowercase(), port, "direct".to_owned());
        {
            let guard = match self.entries.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some((cached_addrs, client)) = guard.get(&key) {
                if cached_addrs.as_slice() == addrs {
                    return Ok(Arc::clone(client));
                }
            }
        }

        let mut builder = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .user_agent(EOSTAGE_TILE_USER_AGENT)
            .no_proxy();
        if !addrs.is_empty() {
            builder = builder.resolve_to_addrs(host, addrs);
        }
        let built = Arc::new(
            builder
                .build()
                .map_err(|e| format!("XYZ_HTTP_CLIENT_INIT_FAILED: {e}"))?,
        );

        let mut guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.len() >= MAX_PINNED_CLIENT_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, (addrs.to_vec(), Arc::clone(&built)));
        Ok(built)
    }

    fn get_or_build_proxy(
        &self,
        host: &str,
        port: u16,
        proxy_url: &str,
    ) -> Result<Arc<reqwest::blocking::Client>, String> {
        let key = (
            host.to_ascii_lowercase(),
            port,
            format!("proxy:{proxy_url}"),
        );
        {
            let guard = match self.entries.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some((_, client)) = guard.get(&key) {
                return Ok(Arc::clone(client));
            }
        }

        let proxy =
            reqwest::Proxy::all(proxy_url).map_err(|e| format!("XYZ_HTTP_PROXY_INVALID: {e}"))?;
        let built = Arc::new(
            reqwest::blocking::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(20))
                .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
                .user_agent(EOSTAGE_TILE_USER_AGENT)
                .no_proxy()
                .proxy(proxy)
                .build()
                .map_err(|e| format!("XYZ_HTTP_CLIENT_INIT_FAILED: {e}"))?,
        );

        let mut guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.len() >= MAX_PINNED_CLIENT_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, (Vec::new(), Arc::clone(&built)));
        Ok(built)
    }
}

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

/// Execute the full bounded-memory async download + repair + export pipeline
/// across all 10 `XyzExportFormat` variants.
pub fn run_tile_download_pipeline(
    spec: &ResolvedXyzTileSpec,
    app_data_dir: &Path,
    control: Arc<XyzTileControl>,
    tracker: Arc<TileProgressTracker>,
    min_free_disk_bytes: u64,
) -> WorkerRunOutcome {
    if spec.uses_sqlite_tile_cache() {
        run_sqlite_cached_pipeline(spec, app_data_dir, control, tracker, min_free_disk_bytes)
    } else {
        run_direct_container_pipeline(spec, app_data_dir, control, tracker, min_free_disk_bytes)
    }
}

// ============================================================================
// Path A: Direct-Streaming Container Pipeline (pmtiles / mbtiles / raw_folder
// without overlay or GCJ-02 rectification)
// ============================================================================

fn run_direct_container_pipeline(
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
        control.mark_exiting();
        tracker.set_phase(TileDownloadPhase::Paused, Some(err.clone()));
        return WorkerRunOutcome::Paused(err);
    }

    let mut writer = match XyzTileWriterSession::open(
        spec.export_format,
        &spec.output_path,
        &spec.resume_fingerprint,
        spec.resume || spec.repair_missing_only,
    ) {
        Ok(w) => w,
        Err(err) => {
            control.mark_exiting();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    if spec.resume || spec.repair_missing_only {
        tracker.seed_bytes_downloaded(writer.staging_bytes_written());
    }

    let header_map = match build_header_map(&spec.validated_headers) {
        Ok(h) => Arc::new(h),
        Err(err) => {
            control.mark_exiting();
            writer.abort_and_cleanup();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    let tianditu_pool = match init_tianditu_pool(spec, app_data_dir) {
        Ok(pool) => pool,
        Err(reason) => {
            control.mark_exiting();
            writer.abort_and_cleanup();
            tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
            return WorkerRunOutcome::Failed(reason);
        }
    };

    let initial_phase = if spec.repair_missing_only {
        TileDownloadPhase::RepairingMissing
    } else {
        TileDownloadPhase::Downloading
    };
    tracker.set_phase(initial_phase, None);

    let concurrency = spec.concurrency.max(1);
    let channel_cap = (concurrency * 4).clamp(8, 64);
    let (job_tx, job_rx) = mpsc::sync_channel::<FetchJob>(channel_cap);
    let (res_tx, res_rx) = mpsc::sync_channel::<WorkerEvent>(channel_cap);
    let shared_job_rx = Arc::new(Mutex::new(job_rx));
    let rate_limiter = Arc::new(QpsRateLimiter::new(spec.max_qps));
    let client_cache = Arc::new(PinnedClientCache::new(app_data_dir.to_path_buf()));
    let max_tile_bytes = if spec.export_format == XyzExportFormat::Pmtiles {
        MAX_PMTILES_TILE_BYTES
    } else {
        MAX_TILE_BYTES
    };
    let allow_vector_tiles = spec.export_format != XyzExportFormat::Pmtiles;

    let worker_handles = spawn_fetch_workers(
        concurrency,
        shared_job_rx,
        res_tx,
        Arc::clone(&control),
        rate_limiter,
        Arc::clone(&client_cache),
        Arc::clone(&header_map),
        tianditu_pool.clone(),
        spec,
        max_tile_bytes,
        allow_vector_tiles,
        MAX_FETCH_ATTEMPTS,
    );

    let cursor = XyzTileCursor::new_with_polygons(
        spec.bbox,
        spec.aoi_polygons.clone(),
        spec.zoom_levels.clone(),
    );

    let mut tiles_since_disk_check: u64 = 0;
    let mut bytes_since_disk_check: u64 = 0;
    let mut inflight: usize = 0;
    let mut fatal_error: Option<String> = None;
    let mut low_disk_pause_reason: Option<String> = None;
    let mut last_failure_reason: Option<String> = None;
    let mut failed_coords: Vec<(u32, u32, u32)> = Vec::new();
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
            tracker.set_phase(initial_phase, None);
        }

        while inflight < channel_cap {
            if control.is_cancelled() || control.is_paused() {
                break;
            }
            let Some((z, x, y)) = cursor_iter.next() else {
                break;
            };
            if spec.resume || spec.repair_missing_only {
                match writer.contains_tile(z, x, y) {
                    Ok(true) => {
                        any_tile_present = true;
                        tracker.record_cached_tile();
                        continue;
                    }
                    Ok(false) => {}
                    Err(err) => {
                        fatal_error = Some(err);
                        break;
                    }
                }
            }
            if job_tx
                .send(FetchJob {
                    z,
                    x,
                    y,
                    kind: TileFetchKind::Base,
                })
                .is_err()
            {
                fatal_error = Some("XYZ_WORKER_CHANNEL_CLOSED".to_owned());
                break;
            }
            inflight += 1;
        }

        if fatal_error.is_some() || low_disk_pause_reason.is_some() || control.is_cancelled() {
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
                    ..
                }) => {
                    inflight = inflight.saturating_sub(1);
                    let byte_len = bytes.len() as u64;
                    if let Err(err) = writer.write_tile(z, x, y, &bytes, ext) {
                        fatal_error = Some(err);
                        break;
                    }
                    any_tile_present = true;
                    if spec.repair_missing_only {
                        tracker.record_repaired(byte_len);
                    } else {
                        tracker.record_completed(byte_len);
                    }
                    tiles_since_disk_check += 1;
                    bytes_since_disk_check = bytes_since_disk_check.saturating_add(byte_len);
                    if tiles_since_disk_check >= DISK_CHECK_INTERVAL_TILES
                        || bytes_since_disk_check >= DISK_CHECK_INTERVAL_BYTES
                    {
                        tiles_since_disk_check = 0;
                        bytes_since_disk_check = 0;
                        if let Err(err) = check_disk_headroom(
                            free_probe.as_ref(),
                            &spec.output_dir,
                            min_free_disk_bytes,
                        ) {
                            low_disk_pause_reason = Some(err);
                            break;
                        }
                    }
                }
                Ok(WorkerEvent::Missing { .. }) => {
                    inflight = inflight.saturating_sub(1);
                    tracker.record_skipped();
                }
                Ok(WorkerEvent::HardFailed {
                    z, x, y, reason, ..
                }) => {
                    inflight = inflight.saturating_sub(1);
                    failed_coords.push((z, x, y));
                    last_failure_reason = Some(reason);
                    tracker.record_failed();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    drop(job_tx);
    for handle in worker_handles {
        let _ = handle.join();
    }

    // Dedicated low-concurrency missing-tile repair pass if any tiles failed
    // during the primary download sweep.
    if fatal_error.is_none()
        && low_disk_pause_reason.is_none()
        && !control.is_cancelled()
        && !control.is_paused()
        && !failed_coords.is_empty()
    {
        let mut remaining = failed_coords;
        let repair_qps = (spec.max_qps * 0.5).max(0.5);
        let repair_limiter = QpsRateLimiter::new(repair_qps);
        let total_to_repair = remaining.len() as u64;
        let mut repaired_count = 0u64;
        tracker.set_stage_progress(
            TileDownloadPhase::RepairingMissing,
            0,
            total_to_repair,
            None,
        );

        for pass in 0..REPAIR_MAX_PASSES {
            if remaining.is_empty() || control.is_cancelled() || control.is_paused() {
                break;
            }
            if pass > 0 && !control.wait_interruptible(Duration::from_millis(150 * (pass as u64))) {
                break;
            }
            let mut next_remaining = Vec::new();
            for (z, x, y) in remaining {
                if control.is_cancelled() || !control.wait_while_paused() {
                    next_remaining.push((z, x, y));
                    break;
                }
                if !repair_limiter.acquire(&control) {
                    next_remaining.push((z, x, y));
                    break;
                }
                match fetch_tile_with_retries(
                    &client_cache,
                    spec,
                    FetchJob {
                        z,
                        x,
                        y,
                        kind: TileFetchKind::Base,
                    },
                    tianditu_pool.as_deref(),
                    &header_map,
                    &control,
                    max_tile_bytes,
                    allow_vector_tiles,
                    1,
                ) {
                    Ok(FetchedTilePayload { bytes, ext, .. }) => {
                        let byte_len = bytes.len() as u64;
                        if let Err(err) = writer.write_tile(z, x, y, &bytes, ext) {
                            fatal_error = Some(err);
                            break;
                        }
                        any_tile_present = true;
                        repaired_count = repaired_count.saturating_add(1);
                        tracker.record_repaired(byte_len);
                        tracker.set_stage_progress(
                            TileDownloadPhase::RepairingMissing,
                            repaired_count,
                            total_to_repair,
                            None,
                        );
                    }
                    Err(TileFetchOutcome::Missing(_)) => {
                        tracker.record_skipped();
                    }
                    Err(TileFetchOutcome::HardError(_, reason)) => {
                        last_failure_reason = Some(reason);
                        next_remaining.push((z, x, y));
                    }
                }
            }
            remaining = next_remaining;
            if fatal_error.is_some() {
                break;
            }
        }
        failed_coords = remaining;
    }

    control.mark_exiting();

    if control.is_cancelled() {
        writer.abort_and_cleanup();
        tracker.set_phase(TileDownloadPhase::Cancelled, None);
        return WorkerRunOutcome::Cancelled;
    }

    if let Some(reason) = low_disk_pause_reason {
        let _ = writer.pause_and_flush();
        tracker.set_phase(TileDownloadPhase::Paused, Some(reason.clone()));
        return WorkerRunOutcome::Paused(reason);
    }

    if let Some(err) = fatal_error {
        let _ = writer.pause_and_flush();
        tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
        return WorkerRunOutcome::Failed(err);
    }

    if !failed_coords.is_empty() && !spec.allow_missing_tiles {
        let _ = writer.pause_and_flush();
        let hard_failed_tiles = failed_coords.len() as u64;
        tracker.set_failed_tiles(hard_failed_tiles);
        let detail =
            last_failure_reason.unwrap_or_else(|| "transport or upstream tile error".to_owned());
        let reason = format!(
            "XYZ_INCOMPLETE_TILES: {hard_failed_tiles} tile(s) failed after repair (sidecars preserved for resume/retry): {detail}"
        );
        tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
        return WorkerRunOutcome::Failed(reason);
    }

    if !any_tile_present {
        let reason = last_failure_reason
            .unwrap_or_else(|| "XYZ_ALL_TILES_FAILED: no valid tiles were downloaded".to_owned());
        writer.abort_and_cleanup();
        tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
        return WorkerRunOutcome::Failed(reason);
    }

    let packaging_required_bytes = if spec.export_format == XyzExportFormat::Pmtiles {
        writer
            .staging_bytes_written()
            .saturating_add(min_free_disk_bytes)
    } else {
        min_free_disk_bytes
    };
    if let Err(err) = check_disk_headroom(
        free_probe.as_ref(),
        &spec.output_dir,
        packaging_required_bytes,
    ) {
        let _ = writer.pause_and_flush();
        tracker.set_phase(TileDownloadPhase::Paused, Some(err.clone()));
        return WorkerRunOutcome::Paused(err);
    }

    if control.is_paused() {
        let _ = writer.pause_and_flush();
        tracker.set_phase(TileDownloadPhase::Paused, None);
        return WorkerRunOutcome::Paused("paused before packaging".to_owned());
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
        Some(control.as_ref()),
    ) {
        Ok(FinalizeOutcome::Completed(summary)) => {
            tracker.set_phase(TileDownloadPhase::Completed, None);
            WorkerRunOutcome::Completed(summary)
        }
        Ok(FinalizeOutcome::Paused) => {
            tracker.set_phase(TileDownloadPhase::Paused, None);
            WorkerRunOutcome::Paused("paused during packaging".to_owned())
        }
        Ok(FinalizeOutcome::Cancelled) => {
            tracker.set_phase(TileDownloadPhase::Cancelled, None);
            WorkerRunOutcome::Cancelled
        }
        Err(_) if control.is_cancelled() => {
            tracker.set_phase(TileDownloadPhase::Cancelled, None);
            WorkerRunOutcome::Cancelled
        }
        Err(err) => {
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            WorkerRunOutcome::Failed(err)
        }
    }
}

// ============================================================================
// Path B: Unified SQLite-Cached Pipeline (All Raster/Archive Formats + Overlay
// + GCJ-02 Rectification)
// ============================================================================

fn run_sqlite_cached_pipeline(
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
        control.mark_exiting();
        tracker.set_phase(TileDownloadPhase::Paused, Some(err.clone()));
        return WorkerRunOutcome::Paused(err);
    }

    // Fail fast if Native GIS runtime is required and missing.
    if spec.requires_native_gis
        && !crate::geodata_tools::discover_native_gis_engine().is_discovered()
    {
        let code = if spec.is_gcj02 && spec.rectify_gcj02 {
            "GCJ02_RECTIFICATION_UNAVAILABLE"
        } else {
            "XYZ_STITCH_UNAVAILABLE"
        };
        let reason = format!(
            "{code}: Native GIS runtime is required for format '{}' (CRS '{}', rectify_gcj02={})",
            spec.export_format.as_str(),
            spec.output_crs,
            spec.rectify_gcj02
        );
        control.mark_exiting();
        tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
        return WorkerRunOutcome::Failed(reason);
    }

    let _target_lock = match XyzTargetLockGuard::acquire(&spec.output_path) {
        Ok(g) => g,
        Err(err) => {
            control.mark_exiting();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    let header_map = match build_header_map(&spec.validated_headers) {
        Ok(h) => Arc::new(h),
        Err(err) => {
            control.mark_exiting();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    let tianditu_pool = match init_tianditu_pool(spec, app_data_dir) {
        Ok(pool) => pool,
        Err(reason) => {
            control.mark_exiting();
            tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
            return WorkerRunOutcome::Failed(reason);
        }
    };

    let mut cache = match TileCacheDb::open_or_resume(
        &spec.tile_cache_dir,
        &spec.resume_fingerprint,
        spec.resume || spec.repair_missing_only,
    ) {
        Ok(c) => c,
        Err(err) => {
            control.mark_exiting();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    // Determine source base tiles (GCJ-02 source tiles if rectifying, else direct cursor).
    let gcj02_source_tiles: Option<Vec<(u32, u32, u32)>> = if spec.is_gcj02 && spec.rectify_gcj02 {
        let mut zoom_grids = Vec::with_capacity(spec.zoom_levels.len());
        for &z in &spec.zoom_levels {
            let (x_min, x_max, y_min, y_max) = zoom_tile_range(spec.wgs84_bbox, z);
            zoom_grids.push((z, x_min, x_max, y_min, y_max));
        }
        match plan_gcj02_source_tiles(&zoom_grids, XYZ_GRID_SPLIT_MAX_TILES as usize) {
            Ok(tiles) => Some(tiles),
            Err(err) => {
                control.mark_exiting();
                cache.close_preserving_files();
                tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
                return WorkerRunOutcome::Failed(err);
            }
        }
    } else {
        None
    };

    if let Some(ref src_tiles) = gcj02_source_tiles {
        let src_count = src_tiles.len() as u64;
        tracker.set_total_tiles(src_count, src_count.saturating_mul(24 * 1024).max(1024));
    }

    // Load cached `status = 1` tiles and sparse 404s so resume / repair performs
    // ZERO duplicate HTTP requests for already-cached tiles.
    let cached_base_ok = match cache.load_ok_coords(TILE_LAYER_BASE) {
        Ok(set) => set,
        Err(err) => {
            control.mark_exiting();
            cache.close_preserving_files();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };
    let cached_base_sparse = cache
        .load_sparse_missing_coords(TILE_LAYER_BASE)
        .unwrap_or_default();

    let cached_overlay_ok = if spec.overlay_source.is_some() {
        cache.load_ok_coords(TILE_LAYER_OVERLAY).unwrap_or_default()
    } else {
        HashSet::new()
    };
    let cached_overlay_sparse = if spec.overlay_source.is_some() {
        cache
            .load_sparse_missing_coords(TILE_LAYER_OVERLAY)
            .unwrap_or_default()
    } else {
        HashSet::new()
    };

    let cached_count = cached_base_ok.len() as u64;
    if cached_count > 0 || !cached_overlay_ok.is_empty() {
        tracker.seed_bytes_downloaded(cache.cached_raw_bytes());
    }
    if cached_count > 0 {
        tracker.record_cached_batch(cached_count);
    }

    // Build deduplicated job list for missing base tiles + missing overlay tiles.
    let mut base_jobs: Vec<FetchJob> = Vec::new();
    let mut overlay_coords_seen: HashSet<(u32, u32, u32)> = HashSet::new();
    let mut overlay_jobs: Vec<FetchJob> = Vec::new();

    let mut enqueue_coord = |z: u32, x: u32, y: u32| {
        if !cached_base_ok.contains(&(z, x, y)) && !cached_base_sparse.contains(&(z, x, y)) {
            base_jobs.push(FetchJob {
                z,
                x,
                y,
                kind: TileFetchKind::Base,
            });
        }
        if let Some(ref ov_key) = spec.overlay_source {
            let ov_is_gcj = overlay_is_gcj02(ov_key);
            if overlay_needs_datum_alignment(spec.is_gcj02, spec.rectify_gcj02, ov_key) {
                let effective_base_is_gcj02 = spec.is_gcj02 && !spec.rectify_gcj02;
                for ov_coord in
                    plan_datum_aligned_overlay_tiles(ov_key, effective_base_is_gcj02, z, x, y)
                {
                    if overlay_coords_seen.insert(ov_coord)
                        && !cached_overlay_ok.contains(&ov_coord)
                        && !cached_overlay_sparse.contains(&ov_coord)
                    {
                        overlay_jobs.push(FetchJob {
                            z: ov_coord.0,
                            x: ov_coord.1,
                            y: ov_coord.2,
                            kind: TileFetchKind::Overlay,
                        });
                    }
                }
            } else if !(spec.is_gcj02 && spec.rectify_gcj02 && !ov_is_gcj) {
                // If rectifying GCJ-02 and overlay is WGS-84, overlay coords come from WGS-84 grid below.
                let m = map_base_tile_to_overlay(ov_key, z, x, y);
                let ov_coord = (m.ov_z, m.ov_x, m.ov_y);
                if overlay_coords_seen.insert(ov_coord)
                    && !cached_overlay_ok.contains(&ov_coord)
                    && !cached_overlay_sparse.contains(&ov_coord)
                {
                    overlay_jobs.push(FetchJob {
                        z: m.ov_z,
                        x: m.ov_x,
                        y: m.ov_y,
                        kind: TileFetchKind::Overlay,
                    });
                }
            }
        }
    };

    if let Some(ref src_tiles) = gcj02_source_tiles {
        for &(z, x, y) in src_tiles {
            enqueue_coord(z, x, y);
        }
        // Enqueue WGS-84 overlay tiles if overlay is WGS-84 on a rectified GCJ-02 base.
        if let Some(ref ov_key) = spec.overlay_source {
            if !overlay_is_gcj02(ov_key) {
                let wgs_cursor = XyzTileCursor::new_with_polygons(
                    spec.wgs84_bbox,
                    spec.wgs84_aoi_polygons.clone(),
                    spec.zoom_levels.clone(),
                );
                for (z, x, y) in wgs_cursor {
                    let m = map_base_tile_to_overlay(ov_key, z, x, y);
                    let ov_coord = (m.ov_z, m.ov_x, m.ov_y);
                    if overlay_coords_seen.insert(ov_coord)
                        && !cached_overlay_ok.contains(&ov_coord)
                        && !cached_overlay_sparse.contains(&ov_coord)
                    {
                        overlay_jobs.push(FetchJob {
                            z: m.ov_z,
                            x: m.ov_x,
                            y: m.ov_y,
                            kind: TileFetchKind::Overlay,
                        });
                    }
                }
            }
        }
    } else {
        let cursor = XyzTileCursor::new_with_polygons(
            spec.bbox,
            spec.aoi_polygons.clone(),
            spec.zoom_levels.clone(),
        );
        for (z, x, y) in cursor {
            enqueue_coord(z, x, y);
        }
    }

    let client_cache = Arc::new(PinnedClientCache::new(app_data_dir.to_path_buf()));
    let max_tile_bytes = if spec.export_format == XyzExportFormat::Pmtiles {
        MAX_PMTILES_TILE_BYTES
    } else {
        MAX_TILE_BYTES
    };
    let allow_vector_tiles = matches!(
        spec.export_format,
        XyzExportFormat::Mbtiles | XyzExportFormat::RawFolder
    ) && spec.overlay_source.is_none()
        && !spec.rectify_gcj02;

    let mut last_failure_reason: Option<String> = None;
    let mut fatal_error: Option<String> = None;
    let mut low_disk_pause_reason: Option<String> = None;

    // Primary download sweep (or direct `repairing_missing` when invoked via repair command).
    let mut all_jobs = base_jobs;
    all_jobs.extend(overlay_jobs);

    if !all_jobs.is_empty() {
        let active_phase = if spec.repair_missing_only {
            TileDownloadPhase::RepairingMissing
        } else {
            TileDownloadPhase::Downloading
        };
        let repair_stage_total = all_jobs.len() as u64;
        if spec.repair_missing_only {
            tracker.set_stage_progress(
                TileDownloadPhase::RepairingMissing,
                0,
                repair_stage_total,
                None,
            );
        } else {
            tracker.set_phase(TileDownloadPhase::Downloading, None);
        }

        let concurrency = if spec.repair_missing_only {
            spec.concurrency.clamp(1, 2)
        } else {
            spec.concurrency.max(1)
        };
        let qps = if spec.repair_missing_only {
            (spec.max_qps * 0.5).max(0.5)
        } else {
            spec.max_qps
        };
        let channel_cap = (concurrency * 4).clamp(8, 64);
        let (job_tx, job_rx) = mpsc::sync_channel::<FetchJob>(channel_cap);
        let (res_tx, res_rx) = mpsc::sync_channel::<WorkerEvent>(channel_cap);
        let shared_job_rx = Arc::new(Mutex::new(job_rx));
        let rate_limiter = Arc::new(QpsRateLimiter::new(qps));

        let worker_handles = spawn_fetch_workers(
            concurrency,
            shared_job_rx,
            res_tx,
            Arc::clone(&control),
            rate_limiter,
            Arc::clone(&client_cache),
            Arc::clone(&header_map),
            tianditu_pool.clone(),
            spec,
            max_tile_bytes,
            allow_vector_tiles,
            MAX_FETCH_ATTEMPTS,
        );

        let mut job_iter = all_jobs.into_iter().peekable();
        let mut inflight: usize = 0;
        let mut tiles_since_disk_check: u64 = 0;
        let mut bytes_since_disk_check: u64 = 0;
        let mut repair_done: u64 = 0;

        loop {
            if control.is_cancelled() {
                break;
            }
            if control.is_paused() {
                if let Err(err) = cache.pause_and_flush() {
                    fatal_error = Some(err);
                    break;
                }
                tracker.set_phase(TileDownloadPhase::Paused, None);
                if !control.wait_while_paused() {
                    break;
                }
                tracker.set_phase(active_phase, None);
            }

            while inflight < channel_cap {
                if control.is_cancelled() || control.is_paused() {
                    break;
                }
                let Some(job) = job_iter.next() else {
                    break;
                };
                if job_tx.send(job).is_err() {
                    fatal_error = Some("XYZ_WORKER_CHANNEL_CLOSED".to_owned());
                    break;
                }
                inflight += 1;
            }

            if fatal_error.is_some() || low_disk_pause_reason.is_some() || control.is_cancelled() {
                break;
            }
            if inflight == 0 && job_iter.peek().is_none() {
                break;
            }

            if inflight > 0 {
                match res_rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(WorkerEvent::Fetched {
                        z,
                        x,
                        y,
                        kind,
                        bytes,
                        ext,
                        http_status,
                    }) => {
                        inflight = inflight.saturating_sub(1);
                        let byte_len = bytes.len() as u64;
                        let layer = match kind {
                            TileFetchKind::Base => TILE_LAYER_BASE,
                            TileFetchKind::Overlay => TILE_LAYER_OVERLAY,
                        };
                        if let Err(err) =
                            cache.put_ok(z, x, y, layer, bytes, ext, Some(http_status))
                        {
                            fatal_error = Some(err);
                            break;
                        }
                        if spec.repair_missing_only {
                            repair_done = repair_done.saturating_add(1);
                            if matches!(kind, TileFetchKind::Base) {
                                tracker.record_repaired(byte_len);
                            } else {
                                tracker.record_overlay_network_bytes(byte_len);
                            }
                            tracker.set_stage_progress(
                                TileDownloadPhase::RepairingMissing,
                                repair_done,
                                repair_stage_total,
                                None,
                            );
                        } else if matches!(kind, TileFetchKind::Base) {
                            tracker.record_completed(byte_len);
                        } else {
                            tracker.record_overlay_network_bytes(byte_len);
                        }
                        tiles_since_disk_check += 1;
                        bytes_since_disk_check = bytes_since_disk_check.saturating_add(byte_len);
                        if tiles_since_disk_check >= DISK_CHECK_INTERVAL_TILES
                            || bytes_since_disk_check >= DISK_CHECK_INTERVAL_BYTES
                        {
                            tiles_since_disk_check = 0;
                            bytes_since_disk_check = 0;
                            if let Err(err) = check_disk_headroom(
                                free_probe.as_ref(),
                                &spec.output_dir,
                                min_free_disk_bytes,
                            ) {
                                low_disk_pause_reason = Some(err);
                                break;
                            }
                        }
                    }
                    Ok(WorkerEvent::Missing {
                        z,
                        x,
                        y,
                        kind,
                        http_status,
                    }) => {
                        inflight = inflight.saturating_sub(1);
                        let layer = match kind {
                            TileFetchKind::Base => TILE_LAYER_BASE,
                            TileFetchKind::Overlay => TILE_LAYER_OVERLAY,
                        };
                        let _ = cache.put_missing_sparse(z, x, y, layer, Some(http_status));
                        if matches!(kind, TileFetchKind::Base) {
                            tracker.record_skipped();
                        }
                        if spec.repair_missing_only {
                            repair_done = repair_done.saturating_add(1);
                            tracker.set_stage_progress(
                                TileDownloadPhase::RepairingMissing,
                                repair_done,
                                repair_stage_total,
                                None,
                            );
                        }
                    }
                    Ok(WorkerEvent::HardFailed {
                        z,
                        x,
                        y,
                        kind,
                        http_status,
                        reason,
                    }) => {
                        inflight = inflight.saturating_sub(1);
                        let layer = match kind {
                            TileFetchKind::Base => TILE_LAYER_BASE,
                            TileFetchKind::Overlay => TILE_LAYER_OVERLAY,
                        };
                        let _ = cache.put_failed(z, x, y, layer, http_status);
                        if matches!(kind, TileFetchKind::Base) {
                            last_failure_reason = Some(reason);
                            tracker.record_failed();
                        } else if last_failure_reason.is_none() {
                            last_failure_reason = Some(reason);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }

        drop(job_tx);
        for handle in worker_handles {
            let _ = handle.join();
        }
    }

    // Automatic low-concurrency `RepairingMissing` pass for any failed tiles in `tiles.sqlite`.
    if fatal_error.is_none()
        && low_disk_pause_reason.is_none()
        && !control.is_cancelled()
        && !control.is_paused()
    {
        let failed_base = cache
            .load_failed_coords(TILE_LAYER_BASE)
            .unwrap_or_default();
        let failed_overlay = if spec.overlay_source.is_some() {
            cache
                .load_failed_coords(TILE_LAYER_OVERLAY)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut repair_queue: Vec<FetchJob> = failed_base
            .into_iter()
            .map(|(z, x, y)| FetchJob {
                z,
                x,
                y,
                kind: TileFetchKind::Base,
            })
            .chain(failed_overlay.into_iter().map(|(z, x, y)| FetchJob {
                z,
                x,
                y,
                kind: TileFetchKind::Overlay,
            }))
            .collect();

        if !repair_queue.is_empty() {
            let total_to_repair = repair_queue.len() as u64;
            let mut repaired_done = 0u64;
            let repair_limiter = QpsRateLimiter::new((spec.max_qps * 0.5).max(0.5));
            tracker.set_stage_progress(
                TileDownloadPhase::RepairingMissing,
                0,
                total_to_repair,
                None,
            );

            for pass in 0..REPAIR_MAX_PASSES {
                if repair_queue.is_empty() || control.is_cancelled() || control.is_paused() {
                    break;
                }
                if pass > 0
                    && !control.wait_interruptible(Duration::from_millis(150 * (pass as u64)))
                {
                    break;
                }
                let mut next_queue = Vec::new();
                for job in repair_queue {
                    if control.is_cancelled() || !control.wait_while_paused() {
                        next_queue.push(job);
                        break;
                    }
                    if !repair_limiter.acquire(&control) {
                        next_queue.push(job);
                        break;
                    }
                    let layer = match job.kind {
                        TileFetchKind::Base => TILE_LAYER_BASE,
                        TileFetchKind::Overlay => TILE_LAYER_OVERLAY,
                    };
                    match fetch_tile_with_retries(
                        &client_cache,
                        spec,
                        job,
                        tianditu_pool.as_deref(),
                        &header_map,
                        &control,
                        max_tile_bytes,
                        allow_vector_tiles,
                        1,
                    ) {
                        Ok(FetchedTilePayload {
                            bytes,
                            ext,
                            http_status,
                        }) => {
                            let byte_len = bytes.len() as u64;
                            if let Err(err) = cache.put_ok(
                                job.z,
                                job.x,
                                job.y,
                                layer,
                                bytes,
                                ext,
                                Some(http_status),
                            ) {
                                fatal_error = Some(err);
                                break;
                            }
                            repaired_done = repaired_done.saturating_add(1);
                            if matches!(job.kind, TileFetchKind::Base) {
                                tracker.record_repaired(byte_len);
                            } else {
                                tracker.record_overlay_network_bytes(byte_len);
                            }
                            tracker.set_stage_progress(
                                TileDownloadPhase::RepairingMissing,
                                repaired_done,
                                total_to_repair,
                                None,
                            );
                        }
                        Err(TileFetchOutcome::Missing(code)) => {
                            let _ =
                                cache.put_missing_sparse(job.z, job.x, job.y, layer, Some(code));
                            repaired_done = repaired_done.saturating_add(1);
                            if matches!(job.kind, TileFetchKind::Base) {
                                tracker.record_skipped();
                            }
                            tracker.set_stage_progress(
                                TileDownloadPhase::RepairingMissing,
                                repaired_done,
                                total_to_repair,
                                None,
                            );
                        }
                        Err(TileFetchOutcome::HardError(code_opt, reason)) => {
                            let _ = cache.put_failed(job.z, job.x, job.y, layer, code_opt);
                            if matches!(job.kind, TileFetchKind::Base)
                                || last_failure_reason.is_none()
                            {
                                last_failure_reason = Some(reason);
                            }
                            next_queue.push(job);
                        }
                    }
                }
                repair_queue = next_queue;
                if fatal_error.is_some() {
                    break;
                }
            }
        }
    }

    if let Err(err) = cache.flush_batch() {
        fatal_error.get_or_insert(err);
    }

    control.mark_exiting();

    if control.is_cancelled() {
        if control.is_deleted() {
            cache.close_and_delete();
        } else {
            cache.close_preserving_files();
        }
        tracker.set_phase(TileDownloadPhase::Cancelled, None);
        return WorkerRunOutcome::Cancelled;
    }

    if let Some(reason) = low_disk_pause_reason {
        cache.close_preserving_files();
        tracker.set_phase(TileDownloadPhase::Paused, Some(reason.clone()));
        return WorkerRunOutcome::Paused(reason);
    }

    if let Some(err) = fatal_error {
        cache.close_preserving_files();
        tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
        return WorkerRunOutcome::Failed(err);
    }

    if control.is_paused() {
        cache.close_preserving_files();
        tracker.set_phase(TileDownloadPhase::Paused, None);
        return WorkerRunOutcome::Paused("paused before export".to_owned());
    }

    let (ok_base_count, failed_base_count, _sparse_count) =
        match cache.count_by_status(TILE_LAYER_BASE) {
            Ok(counts) => counts,
            Err(err) => {
                cache.close_preserving_files();
                tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
                return WorkerRunOutcome::Failed(err);
            }
        };

    let failed_overlay_count = if spec.overlay_source.is_some() {
        match cache.count_by_status(TILE_LAYER_OVERLAY) {
            Ok((_, failed_ov, _)) => failed_ov,
            Err(err) => {
                cache.close_preserving_files();
                tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
                return WorkerRunOutcome::Failed(err);
            }
        }
    } else {
        0
    };

    let total_hard_failed = failed_base_count.saturating_add(failed_overlay_count);
    if total_hard_failed > 0 && !spec.allow_missing_tiles {
        tracker.set_failed_tiles(total_hard_failed);
        cache.close_preserving_files();
        let detail =
            last_failure_reason.unwrap_or_else(|| "transport or upstream tile error".to_owned());
        let reason = if failed_overlay_count > 0 && failed_base_count > 0 {
            format!(
                "XYZ_INCOMPLETE_TILES: {failed_base_count} base tile(s) and {failed_overlay_count} overlay tile(s) failed after repair (tiles.sqlite preserved for resume/repair): {detail}"
            )
        } else if failed_overlay_count > 0 {
            format!(
                "XYZ_INCOMPLETE_TILES: {failed_overlay_count} overlay tile(s) failed after repair (tiles.sqlite preserved for resume/repair): {detail}"
            )
        } else {
            format!(
                "XYZ_INCOMPLETE_TILES: {failed_base_count} tile(s) failed after repair (tiles.sqlite preserved for resume/repair): {detail}"
            )
        };
        tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
        return WorkerRunOutcome::Failed(reason);
    }

    if ok_base_count == 0 {
        let reason = last_failure_reason
            .unwrap_or_else(|| "XYZ_ALL_TILES_FAILED: no valid tiles were downloaded".to_owned());
        cache.close_and_delete();
        tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
        return WorkerRunOutcome::Failed(reason);
    }

    // Optional pure-Rust GCJ-02 -> WGS84 base rectification or datum-mismatched
    // overlay alignment phase (`phase = rectifying`).
    let (active_base_layer, active_overlay_layer) = if spec.is_gcj02 && spec.rectify_gcj02 {
        match rectify_gcj02_cache_to_wgs84(spec, &mut cache, &control, &tracker) {
            Ok(FinalizeOutcome::Completed(())) => {
                let ov_after = spec
                    .overlay_source
                    .as_deref()
                    .filter(|k| !overlay_is_gcj02(k))
                    .map(|_| TILE_LAYER_OVERLAY);
                (TILE_LAYER_RECTIFIED_BASE, ov_after)
            }
            Ok(FinalizeOutcome::Paused) => {
                cache.close_preserving_files();
                tracker.set_phase(TileDownloadPhase::Paused, None);
                return WorkerRunOutcome::Paused("paused during rectification".to_owned());
            }
            Ok(FinalizeOutcome::Cancelled) => {
                if control.is_deleted() {
                    cache.close_and_delete();
                } else {
                    cache.close_preserving_files();
                }
                tracker.set_phase(TileDownloadPhase::Cancelled, None);
                return WorkerRunOutcome::Cancelled;
            }
            Err(err) => {
                cache.close_preserving_files();
                tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
                return WorkerRunOutcome::Failed(err);
            }
        }
    } else if let Some(ref ov_key) = spec.overlay_source {
        if overlay_needs_datum_alignment(spec.is_gcj02, spec.rectify_gcj02, ov_key) {
            match rectify_overlay_cache_to_base_datum(spec, ov_key, &mut cache, &control, &tracker)
            {
                Ok(FinalizeOutcome::Completed(())) => {
                    (TILE_LAYER_BASE, Some(TILE_LAYER_RECTIFIED_OVERLAY))
                }
                Ok(FinalizeOutcome::Paused) => {
                    cache.close_preserving_files();
                    tracker.set_phase(TileDownloadPhase::Paused, None);
                    return WorkerRunOutcome::Paused("paused during overlay alignment".to_owned());
                }
                Ok(FinalizeOutcome::Cancelled) => {
                    if control.is_deleted() {
                        cache.close_and_delete();
                    } else {
                        cache.close_preserving_files();
                    }
                    tracker.set_phase(TileDownloadPhase::Cancelled, None);
                    return WorkerRunOutcome::Cancelled;
                }
                Err(err) => {
                    cache.close_preserving_files();
                    tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
                    return WorkerRunOutcome::Failed(err);
                }
            }
        } else {
            (TILE_LAYER_BASE, Some(TILE_LAYER_OVERLAY))
        }
    } else {
        (TILE_LAYER_BASE, None)
    };

    // Export from `tiles.sqlite` into final output format.
    match export_from_tile_cache(
        spec,
        &mut cache,
        active_base_layer,
        active_overlay_layer,
        &control,
        &tracker,
    ) {
        Ok(FinalizeOutcome::Completed(summary)) => {
            // Close all SQLite handles FIRST, then remove `tiles.sqlite` (Windows-safe).
            cache.close_and_delete();
            tracker.set_phase(TileDownloadPhase::Completed, None);
            WorkerRunOutcome::Completed(summary)
        }
        Ok(FinalizeOutcome::Paused) => {
            cache.close_preserving_files();
            tracker.set_phase(TileDownloadPhase::Paused, None);
            WorkerRunOutcome::Paused("paused during export".to_owned())
        }
        Ok(FinalizeOutcome::Cancelled) => {
            if control.is_deleted() {
                cache.close_and_delete();
            } else {
                cache.close_preserving_files();
            }
            tracker.set_phase(TileDownloadPhase::Cancelled, None);
            WorkerRunOutcome::Cancelled
        }
        Err(_) if control.is_cancelled() => {
            if control.is_deleted() {
                cache.close_and_delete();
            } else {
                cache.close_preserving_files();
            }
            tracker.set_phase(TileDownloadPhase::Cancelled, None);
            WorkerRunOutcome::Cancelled
        }
        Err(err) => {
            cache.close_preserving_files();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            WorkerRunOutcome::Failed(err)
        }
    }
}

/// Rectify cached GCJ-02 base tiles (and optional GCJ-02 overlay) into true
/// WGS-84 Web Mercator tiles stored in `TILE_LAYER_RECTIFIED_BASE`.
fn rectify_gcj02_cache_to_wgs84(
    spec: &ResolvedXyzTileSpec,
    cache: &mut TileCacheDb,
    control: &XyzTileControl,
    tracker: &TileProgressTracker,
) -> Result<FinalizeOutcome<()>, String> {
    const MAX_DECODED_LRU: usize = 16;

    let wgs_cursor = XyzTileCursor::new_with_polygons(
        spec.wgs84_bbox,
        spec.wgs84_aoi_polygons.clone(),
        spec.zoom_levels.clone(),
    );
    let total_target = wgs_cursor.count_total_tiles();
    tracker.set_stage_progress(TileDownloadPhase::Rectifying, 0, total_target, None);

    let gcj_overlay_key = spec
        .overlay_source
        .as_deref()
        .filter(|k| overlay_is_gcj02(k))
        .map(ToOwned::to_owned);

    type DecodedGcjTileEntry = (u32, u32, Arc<insar_gis::ReservedByteBuffer>);
    let mut lru_map: HashMap<(u32, u32, u32), DecodedGcjTileEntry> =
        HashMap::with_capacity(MAX_DECODED_LRU);
    let mut lru_order: VecDeque<(u32, u32, u32)> = VecDeque::with_capacity(MAX_DECODED_LRU);

    let mut done = 0u64;
    for (z, tx, ty) in wgs_cursor {
        if control.is_cancelled() {
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_paused() {
            return Ok(FinalizeOutcome::Paused);
        }

        let warped = insar_gis::warp_gcj02_tiles_to_wgs84_tile_rgba(
            z,
            tx,
            ty,
            insar_gis::BIGTIFF_TILE_SIZE as u32,
            |gx, gy| {
                let key = (z, gx, gy);
                if let Some(hit) = lru_map.get(&key) {
                    return Some((hit.0, hit.1, Arc::clone(&hit.2)));
                }
                let (base_bytes, _) = cache.get_ok_tile(z, gx, gy, TILE_LAYER_BASE).ok()??;
                let ov_opt = gcj_overlay_key.as_deref().and_then(|ov_k| {
                    let m = map_base_tile_to_overlay(ov_k, z, gx, gy);
                    cache
                        .get_ok_tile(m.ov_z, m.ov_x, m.ov_y, TILE_LAYER_OVERLAY)
                        .ok()
                        .flatten()
                        .map(|(b, _)| (b, m))
                });
                let ov_ref = ov_opt.as_ref().map(|(b, m)| (b.as_slice(), *m));
                let rgba = crate::xyz_tile_task::overlay::decode_and_composite_256_rgba(
                    &base_bytes,
                    ov_ref,
                )
                .ok()?;
                let reserved = Arc::new(insar_gis::ReservedByteBuffer::try_from_vec(rgba).ok()?);
                if lru_order.len() >= MAX_DECODED_LRU {
                    if let Some(oldest) = lru_order.pop_front() {
                        lru_map.remove(&oldest);
                    }
                }
                let dim = insar_gis::BIGTIFF_TILE_SIZE as u32;
                lru_order.push_back(key);
                lru_map.insert(key, (dim, dim, Arc::clone(&reserved)));
                Some((dim, dim, reserved))
            },
        )
        .map_err(|e| format!("GCJ02_RECTIFICATION_FAILED: {e}"))?;

        if let Some((rgba_buf, _has_alpha)) = warped {
            let png_bytes = insar_gis::encode_rgba_png_bytes(
                insar_gis::BIGTIFF_TILE_SIZE as u32,
                insar_gis::BIGTIFF_TILE_SIZE as u32,
                &rgba_buf,
                true,
            )
            .map_err(|e| format!("GCJ02_RECTIFIED_PNG_ENCODE_FAILED: {e}"))?;
            cache.put_ok(
                z,
                tx,
                ty,
                TILE_LAYER_RECTIFIED_BASE,
                png_bytes,
                Some("png"),
                Some(200),
            )?;
        }

        done = done.saturating_add(1);
        tracker.set_stage_progress(TileDownloadPhase::Rectifying, done, total_target, None);
    }

    cache.flush_batch()?;
    Ok(FinalizeOutcome::Completed(()))
}

/// Resample datum-mismatched overlay tiles from `TILE_LAYER_OVERLAY` onto the
/// base tile grid and store aligned 256x256 PNGs in `TILE_LAYER_RECTIFIED_OVERLAY`.
fn rectify_overlay_cache_to_base_datum(
    spec: &ResolvedXyzTileSpec,
    overlay_key: &str,
    cache: &mut TileCacheDb,
    control: &XyzTileControl,
    tracker: &TileProgressTracker,
) -> Result<FinalizeOutcome<()>, String> {
    const MAX_DECODED_OVERLAY_LRU: usize = 16;

    let base_cursor = XyzTileCursor::new_with_polygons(
        spec.bbox,
        spec.aoi_polygons.clone(),
        spec.zoom_levels.clone(),
    );
    let total_target = base_cursor.count_total_tiles();
    tracker.set_stage_progress(TileDownloadPhase::Rectifying, 0, total_target, None);

    let effective_base_is_gcj02 = spec.is_gcj02 && !spec.rectify_gcj02;
    let mut lru_map: HashMap<(u32, u32, u32), Arc<Vec<u8>>> =
        HashMap::with_capacity(MAX_DECODED_OVERLAY_LRU);
    let mut lru_order: VecDeque<(u32, u32, u32)> = VecDeque::with_capacity(MAX_DECODED_OVERLAY_LRU);

    let mut done = 0u64;
    for (z, tx, ty) in base_cursor {
        if control.is_cancelled() {
            return Ok(FinalizeOutcome::Cancelled);
        }
        if control.is_paused() {
            return Ok(FinalizeOutcome::Paused);
        }

        let aligned_rgba = warp_overlay_tiles_for_base_tile_rgba(
            overlay_key,
            effective_base_is_gcj02,
            z,
            tx,
            ty,
            |ov_z, ox, oy| {
                let key = (ov_z, ox, oy);
                if let Some(hit) = lru_map.get(&key) {
                    return Some(Arc::clone(hit));
                }
                let (ov_bytes, _) = cache.get_ok_tile(ov_z, ox, oy, TILE_LAYER_OVERLAY).ok()??;
                let (w, h, rgba) = insar_gis::decode_tile_image_to_rgba(&ov_bytes).ok()?;
                let dim_u32 = insar_gis::BIGTIFF_TILE_SIZE as u32;
                let canonical = if w == dim_u32 && h == dim_u32 {
                    rgba
                } else {
                    insar_gis::resize_rgba_bilinear(&rgba, w, h, dim_u32, dim_u32).ok()?
                };
                let arc = Arc::new(canonical);
                if lru_order.len() >= MAX_DECODED_OVERLAY_LRU {
                    if let Some(oldest) = lru_order.pop_front() {
                        lru_map.remove(&oldest);
                    }
                }
                lru_order.push_back(key);
                lru_map.insert(key, Arc::clone(&arc));
                Some(arc)
            },
        )?;

        if let Some(rgba) = aligned_rgba {
            let png_bytes = insar_gis::encode_rgba_png_bytes(
                insar_gis::BIGTIFF_TILE_SIZE as u32,
                insar_gis::BIGTIFF_TILE_SIZE as u32,
                &rgba,
                true,
            )
            .map_err(|e| format!("XYZ_OVERLAY_ALIGN_PNG_ENCODE_FAILED: {e}"))?;
            cache.put_ok(
                z,
                tx,
                ty,
                TILE_LAYER_RECTIFIED_OVERLAY,
                png_bytes,
                Some("png"),
                Some(200),
            )?;
        }

        done = done.saturating_add(1);
        tracker.set_stage_progress(TileDownloadPhase::Rectifying, done, total_target, None);
    }

    cache.flush_batch()?;
    Ok(FinalizeOutcome::Completed(()))
}

fn init_tianditu_pool(
    spec: &ResolvedXyzTileSpec,
    app_data_dir: &Path,
) -> Result<Option<Arc<TiandituTokenPool>>, String> {
    if !spec.requires_tianditu_token() {
        return Ok(None);
    }
    let tokens = resolve_tianditu_tokens(app_data_dir);
    if tokens.is_empty() {
        return Err(
            "XYZ_MISSING_TIANDITU_TOKEN: Tianditu tile sources require at least one configured Tianditu API token"
                .to_owned(),
        );
    }
    Ok(Some(Arc::new(TiandituTokenPool::new(tokens))))
}

#[allow(clippy::too_many_arguments)]
fn spawn_fetch_workers(
    concurrency: usize,
    shared_job_rx: Arc<Mutex<Receiver<FetchJob>>>,
    res_tx: mpsc::SyncSender<WorkerEvent>,
    control: Arc<XyzTileControl>,
    rate_limiter: Arc<QpsRateLimiter>,
    client_cache: Arc<PinnedClientCache>,
    header_map: Arc<HeaderMap>,
    tianditu_pool: Option<Arc<TiandituTokenPool>>,
    spec: &ResolvedXyzTileSpec,
    max_tile_bytes: usize,
    allow_vector_tiles: bool,
    max_attempts: usize,
) -> Vec<thread::JoinHandle<()>> {
    let mut handles = Vec::with_capacity(concurrency);
    for worker_idx in 0..concurrency {
        let rx = Arc::clone(&shared_job_rx);
        let tx = res_tx.clone();
        let ctrl = Arc::clone(&control);
        let limiter = Arc::clone(&rate_limiter);
        let clients = Arc::clone(&client_cache);
        let headers = Arc::clone(&header_map);
        let tdt_pool = tianditu_pool.clone();
        let spec_clone = spec.clone();

        let builder = thread::Builder::new().name(format!("xyz-tile-worker-{worker_idx}"));
        if let Ok(handle) = builder.spawn(move || {
            worker_loop(
                rx,
                tx,
                ctrl,
                limiter,
                clients,
                headers,
                tdt_pool,
                &spec_clone,
                max_tile_bytes,
                allow_vector_tiles,
                max_attempts,
            );
        }) {
            handles.push(handle);
        }
    }
    drop(res_tx);
    handles
}

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    rx: Arc<Mutex<Receiver<FetchJob>>>,
    tx: mpsc::SyncSender<WorkerEvent>,
    control: Arc<XyzTileControl>,
    rate_limiter: Arc<QpsRateLimiter>,
    client_cache: Arc<PinnedClientCache>,
    headers: Arc<HeaderMap>,
    tianditu_pool: Option<Arc<TiandituTokenPool>>,
    spec: &ResolvedXyzTileSpec,
    max_tile_bytes: usize,
    allow_vector_tiles: bool,
    max_attempts: usize,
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
        let job = match job {
            Ok(j) => j,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };

        if !rate_limiter.acquire(&control) {
            return;
        }
        if !control.wait_while_paused() {
            return;
        }

        let fetch_result = fetch_tile_with_retries(
            &client_cache,
            spec,
            job,
            tianditu_pool.as_deref(),
            &headers,
            &control,
            max_tile_bytes,
            allow_vector_tiles,
            max_attempts,
        );

        match fetch_result {
            Ok(FetchedTilePayload {
                bytes,
                ext,
                http_status,
            }) => {
                if tx
                    .send(WorkerEvent::Fetched {
                        z: job.z,
                        x: job.x,
                        y: job.y,
                        kind: job.kind,
                        bytes,
                        ext,
                        http_status,
                    })
                    .is_err()
                {
                    return;
                }
            }
            Err(TileFetchOutcome::Missing(http_status)) => {
                if tx
                    .send(WorkerEvent::Missing {
                        z: job.z,
                        x: job.x,
                        y: job.y,
                        kind: job.kind,
                        http_status,
                    })
                    .is_err()
                {
                    return;
                }
            }
            Err(TileFetchOutcome::HardError(http_status, reason)) => {
                if control.is_cancelled() {
                    return;
                }
                if tx
                    .send(WorkerEvent::HardFailed {
                        z: job.z,
                        x: job.x,
                        y: job.y,
                        kind: job.kind,
                        http_status,
                        reason,
                    })
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

struct FetchedTilePayload {
    bytes: Vec<u8>,
    ext: Option<&'static str>,
    http_status: u16,
}

enum TileFetchOutcome {
    Missing(u16),
    HardError(Option<u16>, String),
}

#[allow(clippy::too_many_arguments)]
fn fetch_tile_with_retries(
    client_cache: &PinnedClientCache,
    spec: &ResolvedXyzTileSpec,
    job: FetchJob,
    tianditu_pool: Option<&TiandituTokenPool>,
    headers: &HeaderMap,
    control: &XyzTileControl,
    max_tile_bytes: usize,
    allow_vector_tiles: bool,
    max_attempts: usize,
) -> Result<FetchedTilePayload, TileFetchOutcome> {
    let mut last_err = String::new();
    let mut last_code: Option<u16> = None;
    let attempts = max_attempts.max(1);
    for attempt in 0..attempts {
        if control.is_cancelled() {
            return Err(TileFetchOutcome::HardError(
                None,
                "XYZ_CANCELLED".to_owned(),
            ));
        }
        if !control.wait_while_paused() {
            return Err(TileFetchOutcome::HardError(
                None,
                "XYZ_CANCELLED".to_owned(),
            ));
        }
        let token_choice = tianditu_pool.and_then(TiandituTokenPool::next_token);
        let (token_idx, token_str) = match &token_choice {
            Some((idx, tok)) => (Some(*idx), tok.as_str()),
            None => (None, ""),
        };

        let (url, effective_source_key) = match job.kind {
            TileFetchKind::Base => (
                build_async_xyz_tile_url_with_date(
                    &spec.effective_source_key,
                    &spec.custom_url_template,
                    &spec.date,
                    job.z,
                    job.x,
                    job.y,
                    token_str,
                ),
                spec.effective_source_key.as_str(),
            ),
            TileFetchKind::Overlay => {
                let Some(ov_key) = spec.overlay_source.as_deref() else {
                    return Err(TileFetchOutcome::Missing(404));
                };
                let Some(ov_url) = build_overlay_tile_url(ov_key, job.z, job.x, job.y, token_str)
                else {
                    return Err(TileFetchOutcome::Missing(404));
                };
                (ov_url, ov_key)
            }
        };

        let req_headers = match job.kind {
            TileFetchKind::Base => headers,
            TileFetchKind::Overlay => &HeaderMap::new(),
        };

        match fetch_tile_ssrf_guarded(
            client_cache,
            effective_source_key,
            &url,
            req_headers,
            spec.allow_loopback_for_test,
            max_tile_bytes,
        ) {
            Ok((bytes, http_status)) => {
                if is_valid_tile_image_bytes(&bytes) {
                    let ext = inspect_xyz_tile_header(&bytes).detected_ext;
                    return Ok(FetchedTilePayload {
                        bytes,
                        ext,
                        http_status,
                    });
                }
                let lower = url.to_ascii_lowercase();
                if allow_vector_tiles
                    && matches!(job.kind, TileFetchKind::Base)
                    && (lower.contains(".pbf") || lower.contains(".mvt"))
                    && !bytes.is_empty()
                {
                    return Ok(FetchedTilePayload {
                        bytes,
                        ext: Some("pbf"),
                        http_status,
                    });
                }
                if let (Some(pool), Some(idx)) = (tianditu_pool, token_idx) {
                    pool.mark_exhausted(idx);
                }
                last_code = Some(http_status);
                last_err = format!(
                    "XYZ_INVALID_TILE_PAYLOAD: invalid tile image bytes from {}",
                    redact_tile_url_secrets(&url)
                );
            }
            Err(FetchError::Missing(code)) => return Err(TileFetchOutcome::Missing(code)),
            Err(FetchError::RateLimited(code, msg)) => {
                if let (Some(pool), Some(idx)) = (tianditu_pool, token_idx) {
                    pool.mark_rate_limited(idx, Duration::from_secs(30));
                }
                last_code = Some(code);
                last_err = msg;
            }
            Err(FetchError::AuthOrQuota(code, msg)) => {
                if let (Some(pool), Some(idx)) = (tianditu_pool, token_idx) {
                    pool.mark_exhausted(idx);
                    last_code = Some(code);
                    last_err = msg;
                } else {
                    return Err(TileFetchOutcome::HardError(Some(code), msg));
                }
            }
            Err(FetchError::Permanent(code_opt, msg)) => {
                return Err(TileFetchOutcome::HardError(code_opt, msg));
            }
            Err(FetchError::Retryable(code_opt, msg)) => {
                last_code = code_opt;
                last_err = msg;
            }
        }
        if attempt + 1 < attempts {
            let backoff = Duration::from_millis(150u64 << attempt);
            if !control.wait_interruptible(backoff) {
                return Err(TileFetchOutcome::HardError(
                    None,
                    "XYZ_CANCELLED".to_owned(),
                ));
            }
        }
    }
    Err(TileFetchOutcome::HardError(last_code, last_err))
}

enum FetchError {
    Missing(u16),
    RateLimited(u16, String),
    AuthOrQuota(u16, String),
    Retryable(Option<u16>, String),
    Permanent(Option<u16>, String),
}

fn fetch_tile_ssrf_guarded(
    client_cache: &PinnedClientCache,
    source_key: &str,
    raw_url: &str,
    headers: &HeaderMap,
    allow_loopback: bool,
    max_tile_bytes: usize,
) -> Result<(Vec<u8>, u16), FetchError> {
    let mut current_url = reqwest::Url::parse(raw_url).map_err(|e| {
        FetchError::Permanent(
            None,
            format!("XYZ_INVALID_URL: {}: {e}", redact_tile_url_secrets(raw_url)),
        )
    })?;

    let initial_scheme = current_url.scheme().to_owned();
    let initial_host = current_url
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let initial_port = current_url.port_or_known_default();
    let mut cross_origin_redirected = false;
    let mut unknown_cross_origin_redirect = false;

    for _hop in 0..=MAX_REDIRECT_HOPS {
        validate_url_ssrf(&current_url, allow_loopback)
            .map_err(|e| FetchError::Permanent(None, e))?;
        let proxy_policy =
            client_cache.effective_proxy_policy(current_url.as_str(), allow_loopback);
        let host = current_url
            .host_str()
            .ok_or_else(|| FetchError::Permanent(None, "XYZ_SSRF_MISSING_HOST".to_owned()))?;
        let port = current_url.port_or_known_default().unwrap_or(443);

        let transport = resolve_xyz_hop_transport_with(
            &current_url,
            source_key,
            unknown_cross_origin_redirect,
            proxy_policy,
            allow_loopback,
            &crate::app_update::resolve_effective_system_proxy_url,
            &|h, p| (h, p).to_socket_addrs().map(|it| it.collect()),
        )
        .map_err(|e| FetchError::Permanent(None, e))?;

        let mut _pinned_proxy_guard: Option<insar_download::IpPinnedConnectProxyGuard> = None;
        let client: Arc<reqwest::blocking::Client> = match transport {
            XyzHopTransport::Direct { pinned_addrs } => client_cache
                .get_or_build_direct(host, port, &pinned_addrs)
                .map_err(|e| FetchError::Permanent(None, e))?,
            XyzHopTransport::BuiltinHttpsProxy { proxy_url } => client_cache
                .get_or_build_proxy(host, port, &proxy_url)
                .map_err(|e| FetchError::Permanent(None, e))?,
            XyzHopTransport::CustomPinnedProxy {
                proxy_url,
                public_addrs,
            } => {
                let (guard, local_bridge_url) = insar_download::IpPinnedConnectProxyGuard::spawn(
                    &proxy_url,
                    host,
                    port,
                    &public_addrs,
                    HTTP_TIMEOUT_SECS,
                )
                .map_err(|e| {
                    FetchError::Permanent(
                        None,
                        format!(
                            "XYZ_SSRF_PROXY_PIN_FAILED: cannot pin custom/redirect tile proxy connection: {e}"
                        ),
                    )
                })?;
                let proxy = reqwest::Proxy::all(&local_bridge_url).map_err(|e| {
                    FetchError::Permanent(None, format!("XYZ_HTTP_PROXY_INVALID: {e}"))
                })?;
                let built = reqwest::blocking::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(Duration::from_secs(20))
                    .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
                    .user_agent(EOSTAGE_TILE_USER_AGENT)
                    .no_proxy()
                    .proxy(proxy)
                    .build()
                    .map_err(|e| {
                        FetchError::Permanent(None, format!("XYZ_HTTP_CLIENT_INIT_FAILED: {e}"))
                    })?;
                _pinned_proxy_guard = Some(guard);
                Arc::new(built)
            }
        };

        let req_headers = if cross_origin_redirected || headers.is_empty() {
            let mut safe = HeaderMap::new();
            safe.insert(
                USER_AGENT,
                HeaderValue::from_static(EOSTAGE_TILE_USER_AGENT),
            );
            safe
        } else {
            headers.clone()
        };

        let resp = client
            .get(current_url.clone())
            .headers(req_headers)
            .send()
            .map_err(|e| {
                FetchError::Retryable(
                    None,
                    format!(
                        "XYZ_HTTP_ERROR: {}: {e}",
                        redact_tile_url_secrets(current_url.as_str())
                    ),
                )
            })?;

        let status = resp.status();
        if status.is_redirection() {
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    FetchError::Permanent(None, "XYZ_REDIRECT_MISSING_LOCATION".to_owned())
                })?;
            let next_url = current_url.join(location).map_err(|e| {
                FetchError::Permanent(None, format!("XYZ_REDIRECT_INVALID_URL: {e}"))
            })?;
            if current_url.scheme() == "https" && next_url.scheme() == "http" {
                return Err(FetchError::Permanent(
                    None,
                    "XYZ_SSRF_HTTPS_DOWNGRADE: refusing redirect from https to http".to_owned(),
                ));
            }
            let next_host = next_url
                .host_str()
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if next_url.scheme() != initial_scheme
                || next_host != initial_host
                || next_url.port_or_known_default() != initial_port
            {
                cross_origin_redirected = true;
                if !is_same_official_domain(&initial_host, &next_host) {
                    unknown_cross_origin_redirect = true;
                }
            }
            current_url = next_url;
            continue;
        }

        let code = status.as_u16();
        if code == 204 || code == 404 {
            return Err(FetchError::Missing(code));
        }

        if status.is_success() {
            let mut buf = Vec::with_capacity(32 * 1024);
            let mut limited = resp.take((max_tile_bytes + 1) as u64);
            limited.read_to_end(&mut buf).map_err(|e| {
                FetchError::Retryable(Some(code), format!("XYZ_BODY_READ_FAILED: {e}"))
            })?;
            if buf.len() > max_tile_bytes {
                return Err(FetchError::Permanent(
                    Some(code),
                    format!(
                        "XYZ_TILE_TOO_LARGE: response exceeded {} bytes",
                        max_tile_bytes
                    ),
                ));
            }
            return Ok((buf, code));
        }

        let msg = format!(
            "XYZ_HTTP_{code}: {}",
            redact_tile_url_secrets(current_url.as_str())
        );
        if code == 429 {
            return Err(FetchError::RateLimited(code, msg));
        }
        if code == 401 || code == 403 {
            return Err(FetchError::AuthOrQuota(code, msg));
        }
        if code == 408 || code >= 500 {
            return Err(FetchError::Retryable(Some(code), msg));
        }
        return Err(FetchError::Permanent(Some(code), msg));
    }

    Err(FetchError::Permanent(
        None,
        "XYZ_TOO_MANY_REDIRECTS: exceeded 5 redirect hops".to_owned(),
    ))
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn verify_dns_ssrf(
    url: &reqwest::Url,
    allow_loopback: bool,
) -> Result<Vec<SocketAddr>, String> {
    verify_dns_ssrf_with_resolver(url, allow_loopback, |host, port| {
        (host, port).to_socket_addrs().map(|it| it.collect())
    })
}

pub(crate) fn verify_dns_ssrf_strict_public_with_resolver<F>(
    url: &reqwest::Url,
    allow_loopback: bool,
    resolve: F,
) -> Result<Vec<SocketAddr>, String>
where
    F: FnOnce(&str, u16) -> std::io::Result<Vec<SocketAddr>>,
{
    let host = url
        .host_str()
        .ok_or_else(|| "XYZ_SSRF_MISSING_HOST".to_owned())?;
    let port = url.port_or_known_default().unwrap_or(443);
    let clean = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if is_blocked_ip(ip, allow_loopback) {
            return Err(format!(
                "XYZ_SSRF_DNS_BLOCKED: host '{host}' is a blocked IP '{ip}'"
            ));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let addrs = resolve(host, port)
        .map_err(|e| format!("XYZ_SSRF_DNS_RESOLUTION_FAILED: cannot resolve '{host}': {e}"))?;
    if addrs.is_empty() {
        return Err(format!(
            "XYZ_SSRF_DNS_RESOLUTION_FAILED: host '{host}' resolved to zero addresses"
        ));
    }
    for addr in &addrs {
        if is_blocked_ip(addr.ip(), allow_loopback) {
            return Err(format!(
                "XYZ_SSRF_DNS_BLOCKED: host '{host}' resolved to non-public IP '{}'",
                addr.ip()
            ));
        }
    }
    Ok(addrs)
}

pub(crate) fn verify_dns_ssrf_with_resolver<F>(
    url: &reqwest::Url,
    allow_loopback: bool,
    resolve: F,
) -> Result<Vec<SocketAddr>, String>
where
    F: FnOnce(&str, u16) -> std::io::Result<Vec<SocketAddr>>,
{
    let host = url
        .host_str()
        .ok_or_else(|| "XYZ_SSRF_MISSING_HOST".to_owned())?;
    let port = url.port_or_known_default().unwrap_or(443);
    let clean = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = clean.parse::<IpAddr>() {
        if is_blocked_ip(ip, allow_loopback) {
            return Err(format!(
                "XYZ_SSRF_DNS_BLOCKED: host '{host}' is a blocked IP '{ip}'"
            ));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let addrs = resolve(host, port)
        .map_err(|e| format!("XYZ_SSRF_DNS_RESOLUTION_FAILED: cannot resolve '{host}': {e}"))?;
    if addrs.is_empty() {
        return Err(format!(
            "XYZ_SSRF_DNS_RESOLUTION_FAILED: host '{host}' resolved to zero addresses"
        ));
    }
    let allow_tun_fake_ip = url.scheme() == "https";
    for addr in &addrs {
        if is_blocked_ip(addr.ip(), allow_loopback)
            && !(allow_tun_fake_ip && is_tun_fake_ip(addr.ip()))
        {
            return Err(format!(
                "XYZ_SSRF_DNS_BLOCKED: host '{host}' resolved to blocked IP '{}'",
                addr.ip()
            ));
        }
    }
    Ok(addrs)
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
