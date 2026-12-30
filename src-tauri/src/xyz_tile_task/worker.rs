//! Bounded `sync_channel` worker pool for async XYZ / Wayback tile downloads.
//!
//! Features:
//! - Configurable concurrency with DNS-pinned per-`(host, port)` HTTP clients
//! - Fail-closed SSRF + DNS-rebinding + HTTPS-downgrade + cross-origin redirect header stripping
//! - Interruptible token-bucket QPS limiter
//! - Instant Pause (`Condvar` wait + sidecar flush) and Cancel (`<500 ms` join)
//! - Cross-platform disk-space headroom watchdog (tile count + 64 MiB byte delta + 2x PMTiles peak)
//! - Sparse coverage (404/204) vs. hard transport/auth failure separation

use std::collections::HashMap;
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
    inspect_xyz_tile_header, is_valid_tile_image_bytes, redact_tile_url_secrets,
    resolve_tianditu_tokens, TiandituTokenPool, EOSTAGE_TILE_USER_AGENT,
};
use crate::xyz_tile_task::cursor::XyzTileCursor;
use crate::xyz_tile_task::pmtiles_v2::MAX_PMTILES_TILE_BYTES;
use crate::xyz_tile_task::registry::XyzTileControl;
use crate::xyz_tile_task::spec::{
    build_async_xyz_tile_url, is_blocked_ip, is_custom_xyz_source_key, is_tianditu_source_spec,
    is_tun_fake_ip, validate_url_ssrf, ResolvedXyzTileSpec, XyzExportFormat,
};
use crate::xyz_tile_task::telemetry::{TileDownloadPhase, TileProgressTracker};
use crate::xyz_tile_task::writers::{FinalizeOutcome, WriterFinalizeSummary, XyzTileWriterSession};

const MAX_REDIRECT_HOPS: usize = 5;
const MAX_TILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_FETCH_ATTEMPTS: usize = 3;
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

enum WorkerEvent {
    Fetched {
        z: u32,
        x: u32,
        y: u32,
        bytes: Vec<u8>,
        ext: Option<&'static str>,
    },
    /// Sparse coverage miss (HTTP 404 or 204) — does not corrupt the archive.
    Missing,
    /// Hard transport, auth, SSRF, or invalid-payload failure after retries.
    HardFailed { reason: String },
}

type PinnedClientEntry = (Vec<SocketAddr>, Arc<reqwest::blocking::Client>);
type PinnedClientMap = HashMap<(String, u16, String), PinnedClientEntry>;

/// Transport route resolved for a single XYZ tile HTTP hop.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum XyzHopTransport {
    /// Direct connection (explicit `.no_proxy()`) with optional pinned public IPs
    /// (`pinned_addrs` is empty when connecting via domain-resolved TUN Fake-IP).
    Direct { pinned_addrs: Vec<SocketAddr> },
    /// Builtin official HTTPS basemap routed directly through an active HTTP proxy
    /// (`.no_proxy().proxy(...)`) so proxy-only networks (PIT-006) and TUN Fake-IP work.
    BuiltinHttpsProxy { proxy_url: String },
    /// Custom source or unknown cross-origin redirect routed through an active HTTP
    /// proxy MUST pass strict public DNS screening and pin via `IpPinnedConnectProxyGuard`.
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
    // Avoid treating multi-level public suffixes (e.g. `.co.uk`, `.com.cn`, `.gov.cn`)
    // as a single shared registrable domain.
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

        // Custom source or unknown cross-origin redirect under active proxy:
        // fail closed on local DNS screening and require strictly public (non-TUN)
        // HTTPS targets that can be pinned through `IpPinnedConnectProxyGuard`.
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

    // Direct route (`ProxyPolicy::Direct` or `ProxyPolicy::System` with no active proxy):
    // validate local DNS fail-closed, allow domain-resolved TUN Fake-IP without pinning it,
    // pin strictly public IPs, and always build with `.no_proxy()`.
    let addrs =
        verify_dns_ssrf_with_resolver(current_url, allow_loopback, |h, p| dns_lookup(h, p))?;
    let has_tun_fake_ip = addrs.iter().any(|a| is_tun_fake_ip(a.ip()));
    let pinned_addrs = if has_tun_fake_ip { Vec::new() } else { addrs };
    Ok(XyzHopTransport::Direct { pinned_addrs })
}

/// Bounded per-`(host, port, route_key)` cache of DNS-pinned `reqwest::blocking::Client`
/// instances so direct TCP connections are strictly bound to SSRF-validated
/// `SocketAddr`s (preventing TOCTOU DNS-rebinding attacks) with explicit `.no_proxy()`,
/// while builtin official HTTPS basemaps reuse proxy-routed clients cleanly.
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
        control.mark_exiting();
        tracker.set_phase(TileDownloadPhase::Paused, Some(err.clone()));
        return WorkerRunOutcome::Paused(err);
    }

    let mut writer = match XyzTileWriterSession::open(
        spec.export_format,
        &spec.output_path,
        &spec.resume_fingerprint,
        spec.resume,
    ) {
        Ok(w) => w,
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
            writer.abort_and_cleanup();
            tracker.set_phase(TileDownloadPhase::Failed, Some(err.clone()));
            return WorkerRunOutcome::Failed(err);
        }
    };

    let needs_tianditu =
        is_tianditu_source_spec(&spec.effective_source_key, &spec.custom_url_template);
    let tianditu_pool = if needs_tianditu {
        let tokens = resolve_tianditu_tokens(app_data_dir);
        if tokens.is_empty() {
            let reason =
                "XYZ_MISSING_TIANDITU_TOKEN: Tianditu tile sources require at least one configured Tianditu API token"
                    .to_owned();
            control.mark_exiting();
            writer.abort_and_cleanup();
            tracker.set_phase(TileDownloadPhase::Failed, Some(reason.clone()));
            return WorkerRunOutcome::Failed(reason);
        }
        Some(Arc::new(TiandituTokenPool::new(tokens)))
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
    let client_cache = Arc::new(PinnedClientCache::new(app_data_dir.to_path_buf()));
    let max_tile_bytes = if spec.export_format == XyzExportFormat::Pmtiles {
        MAX_PMTILES_TILE_BYTES
    } else {
        MAX_TILE_BYTES
    };
    let allow_vector_tiles = spec.export_format != XyzExportFormat::Pmtiles;

    // Spawn HTTP worker pool.
    let mut worker_handles = Vec::with_capacity(concurrency);
    for worker_idx in 0..concurrency {
        let rx = Arc::clone(&shared_job_rx);
        let tx = res_tx.clone();
        let ctrl = Arc::clone(&control);
        let limiter = Arc::clone(&rate_limiter);
        let clients = Arc::clone(&client_cache);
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
                clients,
                headers,
                tdt_pool,
                &source_key,
                &custom_tpl,
                allow_loopback,
                max_tile_bytes,
                allow_vector_tiles,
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
    let mut bytes_since_disk_check: u64 = 0;
    let mut inflight: usize = 0;
    let mut fatal_error: Option<String> = None;
    let mut low_disk_pause_reason: Option<String> = None;
    let mut last_failure_reason: Option<String> = None;
    let mut hard_failed_tiles: u64 = 0;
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
                Ok(WorkerEvent::Missing) => {
                    inflight = inflight.saturating_sub(1);
                    tracker.record_skipped();
                }
                Ok(WorkerEvent::HardFailed { reason }) => {
                    inflight = inflight.saturating_sub(1);
                    hard_failed_tiles = hard_failed_tiles.saturating_add(1);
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

    // Mark exiting BEFORE any post-loop `writer.pause_and_flush()`, `writer.finalize()`,
    // or terminal return so a concurrent `Resume` arriving during disk flush/packaging
    // schedules a fresh coordinator re-arm instead of being overwritten back to `Paused`.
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

    if hard_failed_tiles > 0 {
        let _ = writer.pause_and_flush();
        let detail =
            last_failure_reason.unwrap_or_else(|| "transport or upstream tile error".to_owned());
        let reason = format!(
            "XYZ_INCOMPLETE_TILES: {hard_failed_tiles} tile(s) failed after retries (sidecars preserved for resume/retry): {detail}"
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

    // Pre-Packaging disk headroom check: PMTiles finalization copies
    // `.part.tiles` into `.part.final` before atomic replace, requiring
    // `staging_bytes_written + min_free_disk_bytes` of free space.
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

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    rx: Arc<Mutex<Receiver<(u32, u32, u32)>>>,
    tx: mpsc::SyncSender<WorkerEvent>,
    control: Arc<XyzTileControl>,
    rate_limiter: Arc<QpsRateLimiter>,
    client_cache: Arc<PinnedClientCache>,
    headers: Arc<HeaderMap>,
    tianditu_pool: Option<Arc<TiandituTokenPool>>,
    source_key: &str,
    custom_tpl: &str,
    allow_loopback: bool,
    max_tile_bytes: usize,
    allow_vector_tiles: bool,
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

        let fetch_result = fetch_tile_with_retries(
            &client_cache,
            source_key,
            custom_tpl,
            z,
            x,
            y,
            tianditu_pool.as_deref(),
            &headers,
            &control,
            allow_loopback,
            max_tile_bytes,
            allow_vector_tiles,
        );

        match fetch_result {
            Ok(FetchedTilePayload { bytes, ext }) => {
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
            Err(TileFetchOutcome::Missing) => {
                if tx.send(WorkerEvent::Missing).is_err() {
                    return;
                }
            }
            Err(TileFetchOutcome::HardError(reason)) => {
                if control.is_cancelled() {
                    return;
                }
                if tx.send(WorkerEvent::HardFailed { reason }).is_err() {
                    return;
                }
            }
        }
    }
}

struct FetchedTilePayload {
    bytes: Vec<u8>,
    ext: Option<&'static str>,
}

enum TileFetchOutcome {
    Missing,
    HardError(String),
}

#[allow(clippy::too_many_arguments)]
fn fetch_tile_with_retries(
    client_cache: &PinnedClientCache,
    source_key: &str,
    custom_tpl: &str,
    z: u32,
    x: u32,
    y: u32,
    tianditu_pool: Option<&TiandituTokenPool>,
    headers: &HeaderMap,
    control: &XyzTileControl,
    allow_loopback: bool,
    max_tile_bytes: usize,
    allow_vector_tiles: bool,
) -> Result<FetchedTilePayload, TileFetchOutcome> {
    let mut last_err = String::new();
    for attempt in 0..MAX_FETCH_ATTEMPTS {
        if control.is_cancelled() {
            return Err(TileFetchOutcome::HardError("XYZ_CANCELLED".to_owned()));
        }
        if !control.wait_while_paused() {
            return Err(TileFetchOutcome::HardError("XYZ_CANCELLED".to_owned()));
        }
        let token_choice = tianditu_pool.and_then(TiandituTokenPool::next_token);
        let (token_idx, token_str) = match &token_choice {
            Some((idx, tok)) => (Some(*idx), tok.as_str()),
            None => (None, ""),
        };
        let url = build_async_xyz_tile_url(source_key, custom_tpl, z, x, y, token_str);

        match fetch_tile_ssrf_guarded(
            client_cache,
            source_key,
            &url,
            headers,
            allow_loopback,
            max_tile_bytes,
        ) {
            Ok(bytes) => {
                if is_valid_tile_image_bytes(&bytes) {
                    let ext = inspect_xyz_tile_header(&bytes).detected_ext;
                    return Ok(FetchedTilePayload { bytes, ext });
                }
                // Accept non-empty PBF/MVT payloads only for formats that allow
                // vector tiles (MBTiles / RawFolder) when URL clearly serves them,
                // preserving the `"pbf"` format hint so writers never mislabel them as PNG.
                let lower = url.to_ascii_lowercase();
                if allow_vector_tiles
                    && (lower.contains(".pbf") || lower.contains(".mvt"))
                    && !bytes.is_empty()
                {
                    return Ok(FetchedTilePayload {
                        bytes,
                        ext: Some("pbf"),
                    });
                }
                // Tianditu returns JSON/HTML quota responses with HTTP 200 on
                // exhausted tokens — mark that token exhausted and rotate.
                if let (Some(pool), Some(idx)) = (tianditu_pool, token_idx) {
                    pool.mark_exhausted(idx);
                }
                last_err = format!(
                    "XYZ_INVALID_TILE_PAYLOAD: invalid tile image bytes from {}",
                    redact_tile_url_secrets(&url)
                );
            }
            Err(FetchError::Missing) => return Err(TileFetchOutcome::Missing),
            Err(FetchError::RateLimited(msg)) => {
                if let (Some(pool), Some(idx)) = (tianditu_pool, token_idx) {
                    pool.mark_rate_limited(idx, Duration::from_secs(30));
                }
                last_err = msg;
            }
            Err(FetchError::AuthOrQuota(msg)) => {
                if let (Some(pool), Some(idx)) = (tianditu_pool, token_idx) {
                    pool.mark_exhausted(idx);
                    last_err = msg;
                } else {
                    return Err(TileFetchOutcome::HardError(msg));
                }
            }
            Err(FetchError::Permanent(msg)) => return Err(TileFetchOutcome::HardError(msg)),
            Err(FetchError::Retryable(msg)) => {
                last_err = msg;
            }
        }
        if attempt + 1 < MAX_FETCH_ATTEMPTS {
            let backoff = Duration::from_millis(150u64 << attempt);
            if !control.wait_interruptible(backoff) {
                return Err(TileFetchOutcome::HardError("XYZ_CANCELLED".to_owned()));
            }
        }
    }
    Err(TileFetchOutcome::HardError(last_err))
}

enum FetchError {
    Missing,
    RateLimited(String),
    AuthOrQuota(String),
    Retryable(String),
    Permanent(String),
}

fn fetch_tile_ssrf_guarded(
    client_cache: &PinnedClientCache,
    source_key: &str,
    raw_url: &str,
    headers: &HeaderMap,
    allow_loopback: bool,
    max_tile_bytes: usize,
) -> Result<Vec<u8>, FetchError> {
    let mut current_url = reqwest::Url::parse(raw_url).map_err(|e| {
        FetchError::Permanent(format!(
            "XYZ_INVALID_URL: {}: {e}",
            redact_tile_url_secrets(raw_url)
        ))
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
        validate_url_ssrf(&current_url, allow_loopback).map_err(FetchError::Permanent)?;
        let proxy_policy =
            client_cache.effective_proxy_policy(current_url.as_str(), allow_loopback);
        let host = current_url
            .host_str()
            .ok_or_else(|| FetchError::Permanent("XYZ_SSRF_MISSING_HOST".to_owned()))?;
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
        .map_err(FetchError::Permanent)?;

        let mut _pinned_proxy_guard: Option<insar_download::IpPinnedConnectProxyGuard> = None;
        let client: Arc<reqwest::blocking::Client> = match transport {
            XyzHopTransport::Direct { pinned_addrs } => client_cache
                .get_or_build_direct(host, port, &pinned_addrs)
                .map_err(FetchError::Permanent)?,
            XyzHopTransport::BuiltinHttpsProxy { proxy_url } => client_cache
                .get_or_build_proxy(host, port, &proxy_url)
                .map_err(FetchError::Permanent)?,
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
                    FetchError::Permanent(format!(
                        "XYZ_SSRF_PROXY_PIN_FAILED: cannot pin custom/redirect tile proxy connection: {e}"
                    ))
                })?;
                let proxy = reqwest::Proxy::all(&local_bridge_url)
                    .map_err(|e| FetchError::Permanent(format!("XYZ_HTTP_PROXY_INVALID: {e}")))?;
                let built = reqwest::blocking::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(Duration::from_secs(20))
                    .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
                    .user_agent(EOSTAGE_TILE_USER_AGENT)
                    .no_proxy()
                    .proxy(proxy)
                    .build()
                    .map_err(|e| {
                        FetchError::Permanent(format!("XYZ_HTTP_CLIENT_INIT_FAILED: {e}"))
                    })?;
                _pinned_proxy_guard = Some(guard);
                Arc::new(built)
            }
        };

        let req_headers = if cross_origin_redirected {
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
            let next_url = current_url
                .join(location)
                .map_err(|e| FetchError::Permanent(format!("XYZ_REDIRECT_INVALID_URL: {e}")))?;
            if current_url.scheme() == "https" && next_url.scheme() == "http" {
                return Err(FetchError::Permanent(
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
            return Err(FetchError::Missing);
        }

        if status.is_success() {
            let mut buf = Vec::with_capacity(32 * 1024);
            let mut limited = resp.take((max_tile_bytes + 1) as u64);
            limited
                .read_to_end(&mut buf)
                .map_err(|e| FetchError::Retryable(format!("XYZ_BODY_READ_FAILED: {e}")))?;
            if buf.len() > max_tile_bytes {
                return Err(FetchError::Permanent(format!(
                    "XYZ_TILE_TOO_LARGE: response exceeded {} bytes",
                    max_tile_bytes
                )));
            }
            return Ok(buf);
        }

        let msg = format!(
            "XYZ_HTTP_{code}: {}",
            redact_tile_url_secrets(current_url.as_str())
        );
        if code == 429 {
            return Err(FetchError::RateLimited(msg));
        }
        if code == 401 || code == 403 {
            return Err(FetchError::AuthOrQuota(msg));
        }
        if code == 408 || code >= 500 {
            return Err(FetchError::Retryable(msg));
        }
        return Err(FetchError::Permanent(msg));
    }

    Err(FetchError::Permanent(
        "XYZ_TOO_MANY_REDIRECTS: exceeded 5 redirect hops".to_owned(),
    ))
}

/// Fail-closed DNS SSRF validator returning the exact validated `SocketAddr`s
/// to pin on the HTTP client.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn verify_dns_ssrf(
    url: &reqwest::Url,
    allow_loopback: bool,
) -> Result<Vec<SocketAddr>, String> {
    verify_dns_ssrf_with_resolver(url, allow_loopback, |host, port| {
        (host, port).to_socket_addrs().map(|it| it.collect())
    })
}

/// Strict fail-closed DNS validator for proxied `"custom"` sources and unknown
/// cross-origin redirects: rejects ALL blocked IPs including TUN Fake-IP (`198.18.0.0/15`)
/// so only genuine public IPs can be passed to `IpPinnedConnectProxyGuard`.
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

/// Core fail-closed DNS SSRF validator with injectable resolver so unit tests
/// can deterministically verify NXDOMAIN/empty/rebind failure modes even on
/// hosts using FakeIP TUN proxies.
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
