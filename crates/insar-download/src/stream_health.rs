//! Bounded detection of a connection that used to be fast and then collapsed.
//! Throughput is measured over cumulative multi-second network-read windows so
//! buffered syscalls cannot manufacture a huge baseline.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) const DEFAULT_NO_BYTE_STALL_TIMEOUT: Duration = Duration::from_secs(25);
pub(crate) const STALL_SPEED_RESET_INTERVAL: Duration = Duration::from_secs(2);
pub(crate) const NISAR_RANGE_STALL_SPEED_RESET_INTERVAL: Duration = Duration::from_secs(5);
pub(crate) const NISAR_RATE_SAMPLE_WINDOW: Duration = Duration::from_millis(250);
pub(crate) const NISAR_SPEED_EWMA_ALPHA: f64 = 0.35;

/// Computes EWMA throughput using an independent sampling window so fast
/// sub-50 ms progress emissions (e.g. 256 KiB chunks at 50+ MiB/s) never clamp
/// elapsed time and under-report speed. Returns `(bytes_per_second, reset_window)`.
pub(crate) fn sample_nisar_ewma_bps(
    window_bytes: u64,
    elapsed: Duration,
    prev_bps: Option<f64>,
) -> (f64, bool) {
    if elapsed >= NISAR_RATE_SAMPLE_WINDOW {
        let instant_bps = window_bytes as f64 / elapsed.as_secs_f64();
        let bps = match prev_bps {
            Some(prev) if elapsed <= NISAR_RANGE_STALL_SPEED_RESET_INTERVAL => {
                prev * (1.0 - NISAR_SPEED_EWMA_ALPHA) + instant_bps * NISAR_SPEED_EWMA_ALPHA
            }
            _ => instant_bps,
        };
        (bps, true)
    } else {
        let estimate =
            prev_bps.unwrap_or_else(|| window_bytes as f64 / elapsed.as_secs_f64().max(1e-6));
        (estimate, false)
    }
}
const WATCHDOG_POLL_TIMEOUT_MSG: &str = "watchdog poll interval elapsed";

/// Tracks sustained 0-byte stalls on an active HTTP response body stream so a
/// half-open TCP socket (for example when a proxy or TUN drops mid-stream)
/// fails fast into checkpointed reconnect instead of hanging silently.
#[derive(Debug)]
pub(crate) struct NoByteStallWatchdog {
    enabled: bool,
    timeout: Duration,
    last_byte_at: Instant,
}

impl NoByteStallWatchdog {
    pub(crate) fn new(enabled: bool, timeout: Duration) -> Self {
        Self::new_at(enabled, timeout, Instant::now())
    }

    pub(crate) fn new_at(enabled: bool, timeout: Duration, now: Instant) -> Self {
        Self {
            enabled: enabled && !timeout.is_zero(),
            timeout,
            last_byte_at: now,
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn timeout(&self) -> Duration {
        self.timeout
    }

    pub(crate) fn reset(&mut self, now: Instant) {
        self.last_byte_at = now;
    }

    pub(crate) fn extend_for_pacing(&mut self, elapsed: Duration) {
        if !self.enabled || elapsed.is_zero() {
            return;
        }
        let now = Instant::now();
        self.last_byte_at = self
            .last_byte_at
            .checked_add(elapsed)
            .unwrap_or(now)
            .min(now);
    }

    pub(crate) fn record_bytes(&mut self, bytes: usize, now: Instant) {
        if bytes > 0 {
            self.last_byte_at = now;
        }
    }

    pub(crate) fn is_stalled(&self, now: Instant) -> bool {
        self.enabled && now.saturating_duration_since(self.last_byte_at) >= self.timeout
    }
}

pub(crate) fn is_io_timeout(err: &std::io::Error) -> bool {
    if matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        return true;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = err
        .get_ref()
        .map(|inner| inner as &(dyn std::error::Error + 'static));
    while let Some(inner) = source {
        if let Some(req_err) = inner.downcast_ref::<reqwest::Error>() {
            if req_err.is_timeout() {
                return true;
            }
        }
        source = inner.source();
    }
    false
}

pub(crate) fn is_watchdog_poll_timeout(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::TimedOut && err.to_string() == WATCHDOG_POLL_TIMEOUT_MSG
}

/// Non-blocking-poll wrapper around a blocking `reqwest::blocking::Response`
/// body reader. Decouples slow or hung socket reads from consumer loops so stall
/// timeouts and cancellations trigger within a bounded interval even on a
/// half-open TCP socket. Callers MUST also configure the underlying HTTP client's
/// `read_timeout` / `.timeout(...)` to match `stall_timeout` so the background
/// socket read unblocks cleanly with `TimedOut` instead of remaining blocked.
pub(crate) enum WatchdogStreamReader {
    Direct(reqwest::blocking::Response),
    Channel {
        rx: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
        shutdown: Arc<AtomicBool>,
        eof_seen: bool,
        pending: Vec<u8>,
        pending_offset: usize,
        poll_interval: Duration,
        #[cfg(test)]
        reader_handle: Option<std::thread::JoinHandle<()>>,
    },
}

impl WatchdogStreamReader {
    pub(crate) fn new(
        response: reqwest::blocking::Response,
        watchdog_enabled: bool,
        buf_cap: usize,
        window: Duration,
    ) -> Self {
        if !watchdog_enabled {
            return Self::Direct(response);
        }
        let (tx, rx) = std::sync::mpsc::sync_channel::<std::io::Result<Vec<u8>>>(2);
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_shutdown = Arc::clone(&shutdown);
        let read_cap = buf_cap.clamp(4 * 1024, 1024 * 1024);
        let _handle = std::thread::spawn(move || {
            let mut resp = response;
            let mut local = vec![0_u8; read_cap];
            loop {
                if worker_shutdown.load(Ordering::Acquire) {
                    break;
                }
                match resp.read(&mut local) {
                    Ok(0) => {
                        if !worker_shutdown.load(Ordering::Acquire) {
                            let _ = tx.send(Ok(Vec::new()));
                        }
                        break;
                    }
                    Ok(n) => {
                        if worker_shutdown.load(Ordering::Acquire)
                            || tx.send(Ok(local[..n].to_vec())).is_err()
                        {
                            break;
                        }
                    }
                    Err(err) => {
                        if !worker_shutdown.load(Ordering::Acquire) {
                            let _ = tx.send(Err(err));
                        }
                        break;
                    }
                }
            }
        });
        let poll_interval =
            (window / 3).clamp(Duration::from_millis(15), Duration::from_millis(250));
        Self::Channel {
            rx,
            shutdown,
            eof_seen: false,
            pending: Vec::new(),
            pending_offset: 0,
            poll_interval,
            #[cfg(test)]
            reader_handle: Some(_handle),
        }
    }

    pub(crate) fn is_direct(&self) -> bool {
        matches!(self, Self::Direct(_))
    }

    #[cfg(test)]
    pub(crate) fn take_reader_handle_for_test(&mut self) -> Option<std::thread::JoinHandle<()>> {
        match self {
            Self::Direct(_) => None,
            Self::Channel { reader_handle, .. } => reader_handle.take(),
        }
    }
}

impl Drop for WatchdogStreamReader {
    fn drop(&mut self) {
        if let Self::Channel { shutdown, .. } = self {
            shutdown.store(true, Ordering::Release);
        }
    }
}

impl Read for WatchdogStreamReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Direct(resp) => resp.read(out),
            Self::Channel {
                rx,
                shutdown: _,
                eof_seen,
                pending,
                pending_offset,
                poll_interval,
                ..
            } => {
                if *pending_offset < pending.len() {
                    let avail = &pending[*pending_offset..];
                    let take = avail.len().min(out.len());
                    out[..take].copy_from_slice(&avail[..take]);
                    *pending_offset += take;
                    if *pending_offset >= pending.len() {
                        pending.clear();
                        *pending_offset = 0;
                    }
                    return Ok(take);
                }
                if *eof_seen {
                    return Ok(0);
                }
                match rx.recv_timeout(*poll_interval) {
                    Ok(Ok(chunk)) => {
                        if chunk.is_empty() {
                            *eof_seen = true;
                            return Ok(0);
                        }
                        let take = chunk.len().min(out.len());
                        out[..take].copy_from_slice(&chunk[..take]);
                        if take < chunk.len() {
                            *pending = chunk;
                            *pending_offset = take;
                        }
                        Ok(take)
                    }
                    Ok(Err(err)) => Err(err),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        WATCHDOG_POLL_TIMEOUT_MSG,
                    )),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        if *eof_seen {
                            Ok(0)
                        } else {
                            Err(std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                "stream reader disconnected unexpectedly",
                            ))
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SpeedCollapseConfig {
    pub minimum_baseline_bps: u64,
    pub collapse_ratio: f64,
    pub sustained_window: Duration,
    pub cooldown: Duration,
    pub max_reconnects: u32,
    pub minimum_remaining_bytes: u64,
    pub rate_window: Duration,
}

impl Default for SpeedCollapseConfig {
    fn default() -> Self {
        Self {
            minimum_baseline_bps: 256 * 1024,
            collapse_ratio: 0.2,
            sustained_window: Duration::from_secs(10),
            cooldown: Duration::from_secs(60),
            max_reconnects: 2,
            minimum_remaining_bytes: 16 * 1024 * 1024,
            rate_window: Duration::from_secs(2),
        }
    }
}

#[derive(Debug)]
pub(crate) struct SpeedCollapseWatchdog {
    config: SpeedCollapseConfig,
    started_at: Instant,
    network_elapsed: Duration,
    window_started: Duration,
    window_bytes: u64,
    baseline_bps: Option<f64>,
    collapsed_since: Option<Duration>,
    last_reconnect: Option<Duration>,
    reconnects: u32,
}

impl SpeedCollapseWatchdog {
    pub(crate) fn new(config: SpeedCollapseConfig) -> Self {
        Self::new_at(config, Instant::now())
    }

    fn new_at(config: SpeedCollapseConfig, started_at: Instant) -> Self {
        Self {
            config,
            started_at,
            network_elapsed: Duration::ZERO,
            window_started: Duration::ZERO,
            window_bytes: 0,
            baseline_bps: None,
            collapsed_since: None,
            last_reconnect: None,
            reconnects: 0,
        }
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// Record bytes and the cumulative network time spent obtaining them,
    /// including timed-out reader polls. `now` comes from [`Self::elapsed`], so
    /// reconnects share one cooldown clock.
    pub(crate) fn observe(
        &mut self,
        bytes: u64,
        network_elapsed: Duration,
        remaining_bytes: u64,
        now: Duration,
    ) -> bool {
        self.network_elapsed = self.network_elapsed.saturating_add(network_elapsed);
        if bytes > 0 {
            self.window_bytes = self.window_bytes.saturating_add(bytes);
        }
        if self.network_elapsed.saturating_sub(self.window_started) < self.config.rate_window {
            return false;
        }
        let window = self.network_elapsed.saturating_sub(self.window_started);
        if window.is_zero() {
            return false;
        }
        let rate = self.window_bytes as f64 / window.as_secs_f64();
        self.window_started = self.network_elapsed;
        self.window_bytes = 0;
        if rate >= self.config.minimum_baseline_bps as f64 {
            self.baseline_bps = Some(
                self.baseline_bps
                    .map_or(rate, |baseline| baseline.max(rate)),
            );
        }
        let collapsed = remaining_bytes >= self.config.minimum_remaining_bytes
            && self
                .baseline_bps
                .is_some_and(|baseline| rate <= baseline * self.config.collapse_ratio);
        if !collapsed {
            self.collapsed_since = None;
            return false;
        }
        let since = self.collapsed_since.get_or_insert(now);
        if now.saturating_sub(*since) < self.config.sustained_window
            || self.reconnects >= self.config.max_reconnects
            || self
                .last_reconnect
                .is_some_and(|last| now.saturating_sub(last) < self.config.cooldown)
        {
            return false;
        }
        self.reconnects += 1;
        self.last_reconnect = Some(now);
        self.collapsed_since = None;
        self.baseline_bps = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SpeedCollapseConfig {
        SpeedCollapseConfig {
            sustained_window: Duration::from_secs(10),
            cooldown: Duration::from_secs(60),
            max_reconnects: 2,
            minimum_remaining_bytes: 1024,
            ..SpeedCollapseConfig::default()
        }
    }

    #[test]
    fn sustained_collapse_reconnects_with_cooldown_and_cap() {
        let mut watchdog = SpeedCollapseWatchdog::new(config());
        assert!(!watchdog.observe(512 * 1024, Duration::from_secs(2), 4096, Duration::ZERO));
        for second in 2..=13 {
            assert_eq!(
                watchdog.observe(1, Duration::from_secs(1), 4096, Duration::from_secs(second)),
                second == 13,
                "unexpected collapse decision at second {second}"
            );
        }
        for second in 14..=100 {
            assert!(!watchdog.observe(
                1,
                Duration::from_secs(1),
                4096,
                Duration::from_secs(second)
            ));
        }
    }

    #[test]
    fn cooldown_and_cap_survive_reconnected_stream_boundaries() {
        let mut watchdog = SpeedCollapseWatchdog::new(config());
        assert!(!watchdog.observe(512 * 1024, Duration::from_secs(2), 4096, Duration::ZERO));
        for second in 2..=13 {
            if watchdog.observe(1, Duration::from_secs(1), 4096, Duration::from_secs(second)) {
                assert_eq!(second, 13);
            }
        }
        // A new stream immediately establishes another high baseline. Its
        // collapse is still inside the session cooldown and must not reconnect.
        assert!(!watchdog.observe(
            512 * 1024,
            Duration::from_secs(2),
            4096,
            Duration::from_secs(15)
        ));
        for second in 16..=25 {
            assert!(!watchdog.observe(
                1,
                Duration::from_secs(1),
                4096,
                Duration::from_secs(second)
            ));
        }
        // After cooldown one more reconnect is allowed, then the cap holds.
        assert!(!watchdog.observe(
            512 * 1024,
            Duration::from_secs(2),
            4096,
            Duration::from_secs(80)
        ));
        let mut reconnects = 0;
        for second in 81..=110 {
            if watchdog.observe(1, Duration::from_secs(1), 4096, Duration::from_secs(second)) {
                reconnects += 1;
            }
        }
        assert_eq!(
            reconnects, 1,
            "the second reconnect is allowed but the cap then holds"
        );
    }

    #[test]
    fn steady_slow_stream_and_buffered_spikes_are_never_thrashed() {
        let mut watchdog = SpeedCollapseWatchdog::new(config());
        let mut now = Duration::ZERO;
        for _ in 0..100 {
            // Simulate a buffered 64 KiB syscall followed by 255 ms polls.
            assert!(!watchdog.observe(64 * 1024, Duration::from_millis(5), 4096, now));
            now += Duration::from_millis(5);
            assert!(!watchdog.observe(0, Duration::from_millis(255), 4096, now));
            now += Duration::from_millis(255);
            assert!(!watchdog.observe(140_800, Duration::from_millis(90), 4096, now));
            now += Duration::from_millis(90);
            assert!(!watchdog.observe(0, Duration::from_millis(160), 4096, now));
            now += Duration::from_millis(160);
        }
    }

    #[test]
    fn no_byte_stall_watchdog_triggers_on_zero_byte_timeout_and_resets_on_progress() {
        let start = Instant::now();
        let mut wd = NoByteStallWatchdog::new_at(true, Duration::from_secs(25), start);
        assert!(!wd.is_stalled(start + Duration::from_secs(24)));
        assert!(wd.is_stalled(start + Duration::from_secs(25)));
        wd.record_bytes(0, start + Duration::from_secs(26));
        assert!(wd.is_stalled(start + Duration::from_secs(26)));
        wd.record_bytes(1, start + Duration::from_secs(26));
        assert!(!wd.is_stalled(start + Duration::from_secs(40)));
        assert!(wd.is_stalled(start + Duration::from_secs(51)));
    }

    #[test]
    fn watchdog_stream_reader_exits_cleanly_on_peer_close_and_bounded_socket_stall() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            // Conn 1: send headers + full body and close cleanly (EOF).
            if let Ok((mut s, _)) = listener.accept() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nHELLO",
                );
                let _ = s.flush();
            }
            // Conn 2: send partial body then stall past bounded socket timeout.
            if let Ok((mut s, _)) = listener.accept() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nHALF",
                );
                let _ = s.flush();
                std::thread::sleep(Duration::from_millis(350));
            }
        });

        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(120))
            .build()
            .unwrap();

        // 1. Peer close returns EOF cleanly and worker exits.
        let resp1 = client.get(format!("http://{addr}/eof")).send().unwrap();
        let mut reader1 = WatchdogStreamReader::new(resp1, true, 4096, Duration::from_millis(120));
        let handle1 = reader1.take_reader_handle_for_test().unwrap();
        let mut body1 = Vec::new();
        reader1.read_to_end(&mut body1).unwrap();
        assert_eq!(&body1, b"HELLO");
        drop(reader1);
        handle1
            .join()
            .expect("peer close must finish reader thread cleanly");

        // 2. Half-open stall unblocks within bounded socket timeout and terminates reader thread without leaking.
        let resp2 = client.get(format!("http://{addr}/stall")).send().unwrap();
        let mut reader2 = WatchdogStreamReader::new(resp2, true, 4096, Duration::from_millis(120));
        let handle2 = reader2.take_reader_handle_for_test().unwrap();
        let mut buf = [0u8; 32];
        let first = reader2.read(&mut buf).unwrap();
        assert_eq!(&buf[..first], b"HALF");
        loop {
            match reader2.read(&mut buf) {
                Ok(0) => panic!("unexpected clean EOF on stalled truncated body"),
                Ok(_) => {}
                Err(err) if is_watchdog_poll_timeout(&err) => continue,
                Err(err) => {
                    assert!(
                        is_io_timeout(&err),
                        "expected socket timeout error, got {err}"
                    );
                    break;
                }
            }
        }
        drop(reader2);
        handle2
            .join()
            .expect("stalled socket read must exit cleanly without leaking blocked thread");
        let _ = server.join();
    }

    #[test]
    fn dropping_watchdog_stream_reader_while_blocked_on_silent_peer_terminates_cleanly_on_read_timeout(
    ) {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\nABCD",
                );
                let _ = s.flush();
                // Keep socket silently idle much longer than the client read timeout.
                std::thread::sleep(Duration::from_millis(600));
            }
        });

        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(120))
            .build()
            .unwrap();
        let resp = client
            .get(format!("http://{addr}/drop-while-blocked"))
            .send()
            .unwrap();
        let mut reader = WatchdogStreamReader::new(resp, true, 4096, Duration::from_millis(120));
        let handle = reader.take_reader_handle_for_test().unwrap();

        let mut buf = [0_u8; 16];
        let first = reader.read(&mut buf).unwrap();
        assert_eq!(&buf[..first], b"ABCD");

        // Drop reader immediately while the background reader is blocked on the silent socket
        // without polling until timeout; shutdown + bounded socket timeout must terminate
        // the worker thread promptly without waiting for the peer's 600ms sleep.
        let dropped_at = Instant::now();
        drop(reader);
        handle
            .join()
            .expect("dropped WatchdogStreamReader worker must terminate cleanly");
        assert!(
            dropped_at.elapsed() < Duration::from_millis(350),
            "dropped reader thread must exit via bounded socket read_timeout before server sleep ends (elapsed={:?})",
            dropped_at.elapsed()
        );
        let _ = server.join();
    }

    #[test]
    fn stall_speed_reset_intervals_keep_http_at_2s_and_nisar_range_at_5s() {
        assert_eq!(STALL_SPEED_RESET_INTERVAL, Duration::from_secs(2));
        assert_eq!(
            NISAR_RANGE_STALL_SPEED_RESET_INTERVAL,
            Duration::from_secs(5)
        );
    }

    #[test]
    fn sample_nisar_ewma_bps_keeps_50_mib_per_sec_accurate_on_sub_50ms_emissions() {
        let target_bps = 50.0 * 1024.0 * 1024.0;
        let chunk_bytes: u64 = 256 * 1024;
        // Simulate 256 KiB emissions every 5 ms (50 MiB/s) across 600 ms.
        let mut window_bytes: u64 = 0;
        let mut window_elapsed = Duration::ZERO;
        let mut smoothed_bps: Option<f64> = None;
        let mut emitted = Vec::new();
        for _ in 0..120 {
            window_bytes += chunk_bytes;
            window_elapsed += Duration::from_millis(5);
            let (bps, reset_window) =
                sample_nisar_ewma_bps(window_bytes, window_elapsed, smoothed_bps);
            emitted.push(bps);
            if reset_window {
                smoothed_bps = Some(bps);
                window_bytes = 0;
                window_elapsed = Duration::ZERO;
            }
        }
        assert!(emitted.len() == 120);
        // Must stay near 50 MiB/s and never collapse to the old 5 MiB/s (256 KiB / 50 ms) cap.
        let last_bps = *emitted.last().unwrap();
        assert!(
            last_bps > target_bps * 0.9 && last_bps < target_bps * 1.1,
            "expected ~50 MiB/s ({target_bps:.0} B/s), got {last_bps:.0} B/s"
        );
        for bps in emitted {
            assert!(
                bps > target_bps * 0.85,
                "sub-50ms emission under-reported speed: {bps:.0} B/s (target {target_bps:.0} B/s)"
            );
        }
    }
}
