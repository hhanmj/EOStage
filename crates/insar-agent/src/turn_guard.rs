//! Dual-mode turn execution guard separating hard abort from soft steer
//! signals, with bounded retry tracking and a 10-second child termination
//! grace period.
//!
//! Independent Download Center transfer tasks are explicitly outside this
//! guard's scope and are never cancelled when a turn is aborted or steered.

use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::ledger::AbortWriteFence;

/// Grace period given to a compute subprocess group after receiving a soft
/// termination signal before escalating to a forced kill.
pub const DEFAULT_CANCEL_GRACE_MS: u64 = 10_000;

/// Default bounded retry cap per guarded turn or compute step.
pub const DEFAULT_MAX_RETRIES: u32 = 2;

/// Default soft-stall watchdog threshold (90 seconds without progress).
pub const DEFAULT_SOFT_STALL_MS: u64 = 90_000;

/// Default hard-stall watchdog threshold (180 seconds without progress).
pub const DEFAULT_HARD_STALL_MS: u64 = 180_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogState {
    Healthy,
    SoftStalled,
    HardTimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelMode {
    /// Cancels the active turn, trips the write fence, and terminates any
    /// attached compute subprocess group (never touching Download Center jobs).
    HardCancel,
    /// Signals the turn to yield gracefully at the next safe checkpoint with
    /// updated user guidance without aborting in-flight atomic writes.
    SoftSteer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraceWaitResult {
    ExitedCleanly,
    EscalatedAfterGrace,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("turn retry limit exceeded ({attempts}/{max_retries})")]
pub struct RetryLimitExceeded {
    pub attempts: u32,
    pub max_retries: u32,
}

/// RAII guard that suspends the idle watchdog while a synchronous tool or
/// approved plan step is actively executing on its own timeout budget.
pub struct ToolOrPlanGuard {
    guard: Arc<TurnExecutionGuard>,
}

impl Drop for ToolOrPlanGuard {
    fn drop(&mut self) {
        self.guard.in_flight_tools.fetch_sub(1, Ordering::SeqCst);
        self.guard.record_progress();
    }
}

/// Shared execution guard for a single active Agent turn.
#[derive(Debug)]
pub struct TurnExecutionGuard {
    cancel_flag: Arc<AtomicBool>,
    abort_fence: Arc<AbortWriteFence>,
    steer_requested: AtomicBool,
    steer_message: Mutex<Option<String>>,
    cancel_grace_ms: u64,
    retry_count: AtomicU32,
    max_retries: u32,
    soft_stall_ms: u64,
    hard_stall_ms: u64,
    last_progress_at: Mutex<Instant>,
    soft_stall_notified: AtomicBool,
    hard_timeout_notified: AtomicBool,
    in_flight_tools: AtomicU32,
    /// Independent transfer/download tasks are never cancelled by this guard.
    download_tasks_isolated: bool,
}

impl TurnExecutionGuard {
    pub fn new(
        cancel_flag: Arc<AtomicBool>,
        abort_fence: Arc<AbortWriteFence>,
        cancel_grace_ms: u64,
        max_retries: u32,
    ) -> Self {
        Self {
            cancel_flag,
            abort_fence,
            steer_requested: AtomicBool::new(false),
            steer_message: Mutex::new(None),
            cancel_grace_ms,
            retry_count: AtomicU32::new(0),
            max_retries,
            soft_stall_ms: DEFAULT_SOFT_STALL_MS,
            hard_stall_ms: DEFAULT_HARD_STALL_MS,
            last_progress_at: Mutex::new(Instant::now()),
            soft_stall_notified: AtomicBool::new(false),
            hard_timeout_notified: AtomicBool::new(false),
            in_flight_tools: AtomicU32::new(0),
            download_tasks_isolated: true,
        }
    }

    pub fn with_stall_thresholds(mut self, soft_stall_ms: u64, hard_stall_ms: u64) -> Self {
        self.soft_stall_ms = soft_stall_ms;
        self.hard_stall_ms = hard_stall_ms.max(soft_stall_ms);
        self
    }

    /// Marks the start of a synchronous tool or plan execution scope,
    /// suspending the idle watchdog until the returned guard is dropped.
    pub fn begin_tool_or_plan(self: &Arc<Self>) -> ToolOrPlanGuard {
        self.in_flight_tools.fetch_add(1, Ordering::SeqCst);
        self.record_progress();
        ToolOrPlanGuard {
            guard: Arc::clone(self),
        }
    }

    /// Returns `true` while any tool or plan step holds an active guard.
    pub fn is_tool_or_plan_in_flight(&self) -> bool {
        self.in_flight_tools.load(Ordering::SeqCst) > 0
    }

    /// Updates the monotonic progress timestamp and clears the soft-stall
    /// notification latch for the next idle window.
    pub fn record_progress(&self) {
        if let Ok(mut slot) = self.last_progress_at.lock() {
            *slot = Instant::now();
        }
        self.soft_stall_notified.store(false, Ordering::SeqCst);
    }

    /// One-shot latch for non-terminal soft-stall notifications per stall window.
    pub fn claim_soft_stall_notification(&self) -> bool {
        !self.soft_stall_notified.swap(true, Ordering::SeqCst)
    }

    /// One-shot latch ensuring a hard-timeout terminal event is emitted at most once.
    pub fn claim_hard_timeout_notification(&self) -> bool {
        !self.hard_timeout_notified.swap(true, Ordering::SeqCst)
    }

    /// Evaluates elapsed idle time since the last recorded progress.
    /// Returns `Healthy` whenever a tool or plan step is actively in flight.
    pub fn evaluate_watchdog(&self) -> WatchdogState {
        if self.is_tool_or_plan_in_flight() {
            return WatchdogState::Healthy;
        }
        let elapsed_ms = self
            .last_progress_at
            .lock()
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or(0);
        if elapsed_ms >= self.hard_stall_ms {
            WatchdogState::HardTimedOut
        } else if elapsed_ms >= self.soft_stall_ms {
            WatchdogState::SoftStalled
        } else {
            WatchdogState::Healthy
        }
    }

    pub fn with_defaults(cancel_flag: Arc<AtomicBool>, abort_fence: Arc<AbortWriteFence>) -> Self {
        Self::new(
            cancel_flag,
            abort_fence,
            DEFAULT_CANCEL_GRACE_MS,
            DEFAULT_MAX_RETRIES,
        )
    }

    pub fn cancel_flag(&self) -> &Arc<AtomicBool> {
        &self.cancel_flag
    }

    pub fn abort_fence(&self) -> &Arc<AbortWriteFence> {
        &self.abort_fence
    }

    pub fn cancel_grace(&self) -> Duration {
        Duration::from_millis(self.cancel_grace_ms)
    }

    pub fn max_retries(&self) -> u32 {
        self.max_retries
    }

    pub fn retry_count(&self) -> u32 {
        self.retry_count.load(Ordering::SeqCst)
    }

    /// Always `true`: Download Center transfers have their own lifecycle.
    pub fn isolates_download_tasks(&self) -> bool {
        self.download_tasks_isolated
    }

    /// Triggers a hard abort: sets the cooperative cancel flag and trips the
    /// abort write fence so late streaming flushes are discarded.
    pub fn trigger_hard_cancel(&self) -> bool {
        let first = !self.cancel_flag.swap(true, Ordering::SeqCst);
        let fence_tripped = self.abort_fence.trip_abort();
        first || fence_tripped
    }

    /// Requests a soft steer at the next safe checkpoint without cancelling
    /// active atomic writes or tripping the abort write fence.
    /// Returns `true` if this call queued a fresh steer signal.
    pub fn request_soft_steer(&self, message: Option<String>) -> bool {
        if self.is_hard_cancelled() {
            return false;
        }
        let was_requested = self.steer_requested.swap(true, Ordering::SeqCst);
        if let Some(msg) = message {
            if let Ok(mut slot) = self.steer_message.lock() {
                *slot = Some(msg);
            }
        }
        !was_requested
    }

    pub fn is_hard_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst) || self.abort_fence.is_aborted()
    }

    pub fn is_steer_requested(&self) -> bool {
        self.steer_requested.load(Ordering::SeqCst)
    }

    /// Consumes a pending soft steer signal and optional message once.
    pub fn take_steer(&self) -> Option<Option<String>> {
        if !self.steer_requested.swap(false, Ordering::SeqCst) {
            return None;
        }
        let msg = self.steer_message.lock().ok().and_then(|mut s| s.take());
        Some(msg)
    }

    /// Records one retry attempt and fails closed once `max_retries` is hit.
    pub fn record_retry(&self) -> Result<u32, RetryLimitExceeded> {
        let next = self
            .retry_count
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        if next > self.max_retries {
            return Err(RetryLimitExceeded {
                attempts: next,
                max_retries: self.max_retries,
            });
        }
        Ok(next)
    }

    /// Waits up to `cancel_grace` for `is_exited` to become `true`; if still
    /// running when the grace period expires, invokes `on_force_kill` once.
    pub fn wait_or_escalate<F, K>(
        &self,
        poll_interval: Duration,
        mut is_exited: F,
        mut on_force_kill: K,
    ) -> GraceWaitResult
    where
        F: FnMut() -> bool,
        K: FnMut(),
    {
        let start = Instant::now();
        let grace = self.cancel_grace();
        loop {
            if is_exited() {
                return GraceWaitResult::ExitedCleanly;
            }
            if start.elapsed() >= grace {
                on_force_kill();
                return GraceWaitResult::EscalatedAfterGrace;
            }
            let remaining = grace.saturating_sub(start.elapsed());
            std::thread::sleep(poll_interval.min(remaining));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_cancel_and_soft_steer_remain_strictly_separated() {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let fence = Arc::new(AbortWriteFence::new(0));
        let guard = TurnExecutionGuard::with_defaults(Arc::clone(&cancel_flag), Arc::clone(&fence));

        assert!(guard.isolates_download_tasks());
        assert_eq!(guard.cancel_grace(), Duration::from_millis(10_000));
        assert!(!guard.is_hard_cancelled());
        assert!(!guard.is_steer_requested());

        // Soft steer must NOT cancel or trip the abort write fence.
        assert!(guard.request_soft_steer(Some("switch to band 2".into())));
        assert!(!guard.request_soft_steer(Some("latest guidance".into())));
        assert!(guard.is_steer_requested());
        assert!(!guard.is_hard_cancelled());
        assert!(fence.allow_streaming_flush());
        assert_eq!(guard.take_steer(), Some(Some("latest guidance".into())));
        assert_eq!(guard.take_steer(), None);

        // Hard cancel trips both the flag and the write fence and rejects new steers.
        assert!(guard.trigger_hard_cancel());
        assert!(!guard.trigger_hard_cancel());
        assert!(guard.is_hard_cancelled());
        assert!(!fence.allow_streaming_flush());
        assert!(!guard.request_soft_steer(Some("too late".into())));
    }

    #[test]
    fn retry_counter_enforces_bounded_cap() {
        let guard = TurnExecutionGuard::new(
            Arc::new(AtomicBool::new(false)),
            Arc::new(AbortWriteFence::new(0)),
            100,
            2,
        );
        assert_eq!(guard.record_retry(), Ok(1));
        assert_eq!(guard.record_retry(), Ok(2));
        assert_eq!(
            guard.record_retry(),
            Err(RetryLimitExceeded {
                attempts: 3,
                max_retries: 2,
            })
        );
    }

    #[test]
    fn grace_wait_exits_cleanly_or_escalates_once() {
        let guard = TurnExecutionGuard::new(
            Arc::new(AtomicBool::new(false)),
            Arc::new(AbortWriteFence::new(0)),
            60,
            1,
        );

        let mut checks = 0;
        let mut killed = 0;
        let clean = guard.wait_or_escalate(
            Duration::from_millis(5),
            || {
                checks += 1;
                checks >= 2
            },
            || {
                killed += 1;
            },
        );
        assert_eq!(clean, GraceWaitResult::ExitedCleanly);
        assert_eq!(killed, 0);

        let mut escalated = 0;
        let forced = guard.wait_or_escalate(
            Duration::from_millis(10),
            || false,
            || {
                escalated += 1;
            },
        );
        assert_eq!(forced, GraceWaitResult::EscalatedAfterGrace);
        assert_eq!(escalated, 1);
    }

    #[test]
    fn watchdog_tracks_progress_and_stall_thresholds() {
        let guard = TurnExecutionGuard::new(
            Arc::new(AtomicBool::new(false)),
            Arc::new(AbortWriteFence::new(0)),
            100,
            2,
        )
        .with_stall_thresholds(20, 50);

        assert_eq!(guard.evaluate_watchdog(), WatchdogState::Healthy);
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(guard.evaluate_watchdog(), WatchdogState::SoftStalled);
        guard.record_progress();
        assert_eq!(guard.evaluate_watchdog(), WatchdogState::Healthy);
        std::thread::sleep(Duration::from_millis(55));
        assert_eq!(guard.evaluate_watchdog(), WatchdogState::HardTimedOut);
    }

    #[test]
    fn in_flight_tool_guard_suspends_watchdog_and_latches_fire_once() {
        let guard = Arc::new(
            TurnExecutionGuard::new(
                Arc::new(AtomicBool::new(false)),
                Arc::new(AbortWriteFence::new(0)),
                100,
                2,
            )
            .with_stall_thresholds(20, 50),
        );

        {
            let _tool = guard.begin_tool_or_plan();
            assert!(guard.is_tool_or_plan_in_flight());
            std::thread::sleep(Duration::from_millis(65));
            assert_eq!(guard.evaluate_watchdog(), WatchdogState::Healthy);
        }
        assert!(!guard.is_tool_or_plan_in_flight());
        // Dropping the guard resets progress so the new idle window starts fresh.
        assert_eq!(guard.evaluate_watchdog(), WatchdogState::Healthy);

        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(guard.evaluate_watchdog(), WatchdogState::SoftStalled);
        assert!(guard.claim_soft_stall_notification());
        assert!(!guard.claim_soft_stall_notification());

        // Progress resets the soft-stall latch.
        guard.record_progress();
        std::thread::sleep(Duration::from_millis(25));
        assert!(guard.claim_soft_stall_notification());

        // Hard timeout notification fires strictly once.
        std::thread::sleep(Duration::from_millis(35));
        assert_eq!(guard.evaluate_watchdog(), WatchdogState::HardTimedOut);
        assert!(guard.claim_hard_timeout_notification());
        assert!(!guard.claim_hard_timeout_notification());
    }
}
