//! Bounded detection of a connection that used to be fast and then collapsed.
//! The clock is injected so cooldown/cap behavior is deterministic.

use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SpeedCollapseConfig {
    pub minimum_baseline_bps: u64,
    pub collapse_ratio: f64,
    pub sustained_window: Duration,
    pub cooldown: Duration,
    pub max_reconnects: u32,
    pub minimum_remaining_bytes: u64,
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
        }
    }
}

#[derive(Debug)]
pub(crate) struct SpeedCollapseWatchdog {
    config: SpeedCollapseConfig,
    baseline_bps: f64,
    collapsed_since: Option<Duration>,
    last_reconnect: Option<Duration>,
    reconnects: u32,
}

impl SpeedCollapseWatchdog {
    pub(crate) fn new(config: SpeedCollapseConfig) -> Self {
        Self {
            config,
            baseline_bps: 0.0,
            collapsed_since: None,
            last_reconnect: None,
            reconnects: 0,
        }
    }

    /// Record one completed body read. `elapsed` is time spent obtaining those
    /// bytes, excluding deliberate bandwidth pacing and user pauses.
    pub(crate) fn observe(
        &mut self,
        bytes: u64,
        elapsed: Duration,
        remaining_bytes: u64,
        now: Duration,
    ) -> bool {
        if bytes == 0 || elapsed.is_zero() || remaining_bytes < self.config.minimum_remaining_bytes
        {
            self.collapsed_since = None;
            return false;
        }
        let rate = bytes as f64 / elapsed.as_secs_f64();
        if rate >= self.config.minimum_baseline_bps as f64 {
            self.baseline_bps = self.baseline_bps.max(rate);
        }
        let collapsed =
            self.baseline_bps > 0.0 && rate <= self.baseline_bps * self.config.collapse_ratio;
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
        // Require a new high baseline after each reconnect. This prevents a
        // permanently slow circuit from consuming the cap repeatedly.
        self.baseline_bps = 0.0;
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
        assert!(!watchdog.observe(256 * 1024, Duration::from_secs(1), 4096, Duration::ZERO));
        for second in 1..=11 {
            assert_eq!(
                watchdog.observe(1, Duration::from_secs(1), 4096, Duration::from_secs(second)),
                second == 11,
                "unexpected collapse decision at second {second}"
            );
        }
        // A new baseline is required; repeated collapse during cooldown/cap
        // cannot thrash the connection.
        for second in 12..=100 {
            assert!(!watchdog.observe(
                1,
                Duration::from_secs(1),
                4096,
                Duration::from_secs(second)
            ));
        }
    }

    #[test]
    fn steady_slow_stream_is_never_thrashed() {
        let mut watchdog = SpeedCollapseWatchdog::new(config());
        for second in 0..1000 {
            assert!(!watchdog.observe(
                1,
                Duration::from_secs(1),
                4096,
                Duration::from_secs(second)
            ));
        }
    }
}
