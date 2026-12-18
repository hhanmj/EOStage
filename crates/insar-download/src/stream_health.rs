//! Bounded detection of a connection that used to be fast and then collapsed.
//! Throughput is measured over cumulative multi-second network-read windows so
//! buffered syscalls cannot manufacture a huge baseline.

use std::io::Read;
use std::time::{Duration, Instant};

pub(crate) const DEFAULT_NO_BYTE_STALL_TIMEOUT: Duration = Duration::from_secs(25);
pub(crate) const STALL_SPEED_RESET_INTERVAL: Duration = Duration::from_secs(2);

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

/// Non-blocking-poll wrapper around a blocking `reqwest::blocking::Response`
/// body reader. Decouples slow or hung socket reads from consumer loops so stall
/// timeouts and cancellations trigger within a bounded interval even on a
/// half-open TCP socket.
pub(crate) enum WatchdogStreamReader {
    Direct(reqwest::blocking::Response),
    Channel {
        rx: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
        pending: Vec<u8>,
        pending_offset: usize,
        poll_interval: Duration,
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
        let read_cap = buf_cap.clamp(4 * 1024, 1024 * 1024);
        std::thread::spawn(move || {
            let mut resp = response;
            let mut local = vec![0_u8; read_cap];
            loop {
                match resp.read(&mut local) {
                    Ok(0) => {
                        let _ = tx.send(Ok(Vec::new()));
                        break;
                    }
                    Ok(n) => {
                        if tx.send(Ok(local[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                        break;
                    }
                }
            }
        });
        let poll_interval =
            (window / 3).clamp(Duration::from_millis(15), Duration::from_millis(250));
        Self::Channel {
            rx,
            pending: Vec::new(),
            pending_offset: 0,
            poll_interval,
        }
    }

    pub(crate) fn is_direct(&self) -> bool {
        matches!(self, Self::Direct(_))
    }
}

impl Read for WatchdogStreamReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Direct(resp) => resp.read(out),
            Self::Channel {
                rx,
                pending,
                pending_offset,
                poll_interval,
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
                match rx.recv_timeout(*poll_interval) {
                    Ok(Ok(chunk)) => {
                        if chunk.is_empty() {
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
                        "watchdog poll interval elapsed",
                    )),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(0),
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
}
