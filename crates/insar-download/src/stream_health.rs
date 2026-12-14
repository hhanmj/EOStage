//! Bounded detection of a connection that used to be fast and then collapsed.
//! Throughput is measured over cumulative multi-second network-read windows so
//! buffered syscalls cannot manufacture a huge baseline.

use std::time::{Duration, Instant};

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
}
