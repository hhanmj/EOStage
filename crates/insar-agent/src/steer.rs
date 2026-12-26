//! Thread-safe three-channel `SteerQueue` integrated with `TurnExecutionGuard`
//! and `AbortWriteFence`.
//!
//! - `SteerChannel::Steer`: mid-turn soft guidance injected at the next safe
//!   step/tool boundary without wiping partial state or tripping `AbortWriteFence`.
//!   Calls `turn_guard.request_soft_steer(...)` and `turn_guard.record_progress()`.
//! - `SteerChannel::Aside`: non-destructive side question/note injected passively
//!   on the next step without interrupting an in-flight tool plan.
//! - `SteerChannel::FollowUp`: queued for automatic dispatch after the active
//!   turn finishes cleanly.

use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::turn_guard::TurnExecutionGuard;

/// Hard cap on pending unapplied items across all three channels per run.
pub const MAX_PENDING_STEER_ITEMS: usize = 8;
/// Maximum UTF-8 character length allowed for a single steer/aside/follow-up note.
pub const MAX_STEER_TEXT_CHARS: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerChannel {
    Steer,
    Aside,
    FollowUp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerItem {
    pub steer_id: String,
    pub channel: SteerChannel,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimistic_id: Option<String>,
    pub enqueued_at_ms: i64,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SteerError {
    #[error("steer text must not be empty")]
    EmptyText,
    #[error("steer text exceeds maximum length ({max_chars} chars)")]
    TextTooLong { max_chars: usize },
    #[error("steer queue is full ({max_items} pending items)")]
    QueueFull { max_items: usize },
    #[error("cannot enqueue steer item: run is already aborted")]
    RunAborted,
}

/// Thread-safe bounded three-channel queue attached to a single live run.
#[derive(Debug)]
pub struct SteerQueue {
    items: Mutex<VecDeque<SteerItem>>,
    turn_guard: Arc<TurnExecutionGuard>,
    next_seq: AtomicU64,
}

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl SteerQueue {
    pub fn new(turn_guard: Arc<TurnExecutionGuard>) -> Self {
        Self {
            items: Mutex::new(VecDeque::new()),
            turn_guard,
            next_seq: AtomicU64::new(1),
        }
    }

    /// Enqueues a guidance item into the requested channel.
    ///
    /// For `SteerChannel::Steer`, signals `TurnExecutionGuard::request_soft_steer`
    /// and resets watchdog idle progress via `record_progress()`. Never trips
    /// `AbortWriteFence`.
    pub fn enqueue(
        &self,
        channel: SteerChannel,
        text: String,
        optimistic_id: Option<String>,
    ) -> Result<SteerItem, SteerError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(SteerError::EmptyText);
        }
        if trimmed.chars().count() > MAX_STEER_TEXT_CHARS {
            return Err(SteerError::TextTooLong {
                max_chars: MAX_STEER_TEXT_CHARS,
            });
        }
        let clean_opt_id = optimistic_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control));

        if self.turn_guard.is_hard_cancelled() {
            return Err(SteerError::RunAborted);
        }

        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let item = SteerItem {
            steer_id: format!("steer-{seq}"),
            channel,
            text: trimmed.to_owned(),
            optimistic_id: clean_opt_id,
            enqueued_at_ms: current_epoch_ms(),
        };

        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.turn_guard.is_hard_cancelled() {
            return Err(SteerError::RunAborted);
        }
        if guard.len() >= MAX_PENDING_STEER_ITEMS {
            return Err(SteerError::QueueFull {
                max_items: MAX_PENDING_STEER_ITEMS,
            });
        }
        guard.push_back(item.clone());
        drop(guard);

        if channel == SteerChannel::Steer {
            // Reset watchdog progress on user mid-turn steering without tripping AbortWriteFence.
            self.turn_guard.record_progress();
            let _ = self.turn_guard.request_soft_steer(Some(item.text.clone()));
        }

        Ok(item)
    }

    /// Lists pending unapplied items in FIFO order, optionally filtered by channel.
    pub fn list(&self, channel: Option<SteerChannel>) -> Vec<SteerItem> {
        let guard = self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .filter(|item| channel.is_none_or(|ch| item.channel == ch))
            .cloned()
            .collect()
    }

    /// Withdraws a single unapplied item by `steer_id`. Returns `true` if removed.
    pub fn withdraw(&self, steer_id: &str) -> bool {
        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pos) = guard.iter().position(|item| item.steer_id == steer_id) else {
            return false;
        };
        let removed = guard.remove(pos);
        let has_remaining_steer = guard.iter().any(|item| item.channel == SteerChannel::Steer);
        drop(guard);

        if removed.is_some_and(|r| r.channel == SteerChannel::Steer) && !has_remaining_steer {
            let _ = self.turn_guard.take_steer();
        }
        true
    }

    /// Clears pending items (all channels when `channel` is `None`), returning
    /// the number of removed items.
    pub fn clear(&self, channel: Option<SteerChannel>) -> usize {
        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = guard.len();
        match channel {
            None => guard.clear(),
            Some(target) => guard.retain(|item| item.channel != target),
        }
        let removed = before.saturating_sub(guard.len());
        let has_remaining_steer = guard.iter().any(|item| item.channel == SteerChannel::Steer);
        drop(guard);

        if !has_remaining_steer && matches!(channel, None | Some(SteerChannel::Steer)) {
            let _ = self.turn_guard.take_steer();
        }
        removed
    }

    /// Drains all pending `Steer` items at a safe step boundary without
    /// touching `Aside` or `FollowUp`.
    pub fn drain_steer(&self) -> Vec<SteerItem> {
        let drained = self.drain_channel_inner(SteerChannel::Steer);
        if !drained.is_empty() {
            let _ = self.turn_guard.take_steer();
        }
        drained
    }

    /// Drains all pending `Aside` items passively without altering `steer_requested`.
    pub fn drain_aside(&self) -> Vec<SteerItem> {
        self.drain_channel_inner(SteerChannel::Aside)
    }

    /// Atomically drains `(steer_items, aside_items)` at the next safe step
    /// boundary while leaving `FollowUp` items queued for post-turn execution.
    pub fn drain_step_guidance(&self) -> (Vec<SteerItem>, Vec<SteerItem>) {
        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut steer = Vec::new();
        let mut aside = Vec::new();
        let mut retained = VecDeque::with_capacity(guard.len());
        while let Some(item) = guard.pop_front() {
            match item.channel {
                SteerChannel::Steer => steer.push(item),
                SteerChannel::Aside => aside.push(item),
                SteerChannel::FollowUp => retained.push_back(item),
            }
        }
        *guard = retained;
        drop(guard);

        if !steer.is_empty() {
            let _ = self.turn_guard.take_steer();
        }
        (steer, aside)
    }

    /// Drains queued `FollowUp` items once the active turn reaches a clean
    /// terminal state.
    pub fn drain_follow_ups(&self) -> Vec<SteerItem> {
        self.drain_channel_inner(SteerChannel::FollowUp)
    }

    /// Fences and drains every pending item when a hard abort is triggered.
    pub fn clear_on_abort(&self) -> Vec<SteerItem> {
        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let drained: Vec<SteerItem> = guard.drain(..).collect();
        drop(guard);
        let _ = self.turn_guard.take_steer();
        drained
    }

    fn drain_channel_inner(&self, target: SteerChannel) -> Vec<SteerItem> {
        let mut guard = self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = Vec::new();
        let mut retained = VecDeque::with_capacity(guard.len());
        while let Some(item) = guard.pop_front() {
            if item.channel == target {
                out.push(item);
            } else {
                retained.push_back(item);
            }
        }
        *guard = retained;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::AbortWriteFence;
    use crate::turn_guard::WatchdogState;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    fn make_queue(
        soft_ms: u64,
        hard_ms: u64,
    ) -> (
        Arc<SteerQueue>,
        Arc<TurnExecutionGuard>,
        Arc<AbortWriteFence>,
    ) {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let fence = Arc::new(AbortWriteFence::new(0));
        let guard = Arc::new(
            TurnExecutionGuard::new(cancel_flag, Arc::clone(&fence), 100, 2)
                .with_stall_thresholds(soft_ms, hard_ms),
        );
        let queue = Arc::new(SteerQueue::new(Arc::clone(&guard)));
        (queue, guard, fence)
    }

    #[test]
    fn three_channels_preserve_fifo_order_and_separate_drain_semantics() {
        let (queue, guard, fence) = make_queue(5_000, 10_000);

        let a1 = queue
            .enqueue(SteerChannel::Aside, "note 1".into(), Some("opt-a1".into()))
            .unwrap();
        assert!(!guard.is_steer_requested());
        let f1 = queue
            .enqueue(
                SteerChannel::FollowUp,
                "after turn".into(),
                Some("opt-f1".into()),
            )
            .unwrap();
        assert!(!guard.is_steer_requested());
        let s1 = queue
            .enqueue(
                SteerChannel::Steer,
                "switch DEM".into(),
                Some("opt-s1".into()),
            )
            .unwrap();
        let s2 = queue
            .enqueue(SteerChannel::Steer, "keep VV".into(), None)
            .unwrap();

        assert!(guard.is_steer_requested());
        assert!(!guard.is_hard_cancelled());
        assert!(fence.allow_streaming_flush());

        let (steers, asides) = queue.drain_step_guidance();
        assert_eq!(
            steers
                .iter()
                .map(|i| i.steer_id.as_str())
                .collect::<Vec<_>>(),
            vec![s1.steer_id.as_str(), s2.steer_id.as_str()]
        );
        assert_eq!(
            asides
                .iter()
                .map(|i| i.steer_id.as_str())
                .collect::<Vec<_>>(),
            vec![a1.steer_id.as_str()]
        );
        assert!(!guard.is_steer_requested());

        // FollowUp remains intact for post-turn dispatch.
        let remaining = queue.list(None);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].steer_id, f1.steer_id);
        let follow_ups = queue.drain_follow_ups();
        assert_eq!(follow_ups.len(), 1);
        assert_eq!(follow_ups[0].optimistic_id.as_deref(), Some("opt-f1"));
    }

    #[test]
    fn steer_resets_watchdog_progress_without_tripping_abort_fence() {
        let (queue, guard, fence) = make_queue(25, 100);
        std::thread::sleep(Duration::from_millis(35));
        assert_eq!(guard.evaluate_watchdog(), WatchdogState::SoftStalled);

        queue
            .enqueue(SteerChannel::Steer, "redirect gently".into(), None)
            .unwrap();
        assert_eq!(guard.evaluate_watchdog(), WatchdogState::Healthy);
        assert!(!guard.is_hard_cancelled());
        assert!(fence.allow_streaming_flush());
    }

    #[test]
    fn hard_abort_fences_queue_drains_all_and_rejects_new_items() {
        let (queue, guard, fence) = make_queue(5_000, 10_000);
        queue
            .enqueue(SteerChannel::Steer, "mid turn".into(), None)
            .unwrap();
        queue
            .enqueue(SteerChannel::FollowUp, "next turn".into(), None)
            .unwrap();

        guard.trigger_hard_cancel();
        assert!(fence.is_aborted());
        assert!(!fence.allow_streaming_flush());

        let cleared = queue.clear_on_abort();
        assert_eq!(cleared.len(), 2);
        assert!(queue.list(None).is_empty());
        assert!(!guard.is_steer_requested());

        assert_eq!(
            queue.enqueue(SteerChannel::Steer, "too late".into(), None),
            Err(SteerError::RunAborted)
        );
        assert_eq!(
            queue.enqueue(SteerChannel::FollowUp, "too late".into(), None),
            Err(SteerError::RunAborted)
        );
    }

    #[test]
    fn withdraw_clear_validation_and_cap_enforcement() {
        let (queue, guard, _) = make_queue(5_000, 10_000);
        assert_eq!(
            queue.enqueue(SteerChannel::Steer, "   ".into(), None),
            Err(SteerError::EmptyText)
        );
        assert_eq!(
            queue.enqueue(
                SteerChannel::Steer,
                "x".repeat(MAX_STEER_TEXT_CHARS + 1),
                None,
            ),
            Err(SteerError::TextTooLong {
                max_chars: MAX_STEER_TEXT_CHARS
            })
        );

        let first = queue
            .enqueue(SteerChannel::Steer, "item 1".into(), None)
            .unwrap();
        assert!(guard.is_steer_requested());
        assert!(queue.withdraw(&first.steer_id));
        assert!(!queue.withdraw(&first.steer_id));
        assert!(!guard.is_steer_requested());

        for i in 0..MAX_PENDING_STEER_ITEMS {
            queue
                .enqueue(SteerChannel::Aside, format!("note {i}"), None)
                .unwrap();
        }
        assert_eq!(
            queue.enqueue(SteerChannel::Aside, "overflow".into(), None),
            Err(SteerError::QueueFull {
                max_items: MAX_PENDING_STEER_ITEMS
            })
        );
        assert_eq!(
            queue.clear(Some(SteerChannel::Aside)),
            MAX_PENDING_STEER_ITEMS
        );
        assert!(queue.list(None).is_empty());
    }

    #[test]
    fn concurrent_enqueue_and_drain_is_thread_safe_and_bounded() {
        let (queue, _, _) = make_queue(5_000, 10_000);
        let mut handles = Vec::new();
        for t in 0..8 {
            let q = Arc::clone(&queue);
            handles.push(std::thread::spawn(move || {
                let mut accepted = 0usize;
                for i in 0..4 {
                    if q.enqueue(SteerChannel::Steer, format!("t{t}-{i}"), None)
                        .is_ok()
                    {
                        accepted += 1;
                    }
                }
                accepted
            }));
        }
        let total_accepted: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total_accepted, MAX_PENDING_STEER_ITEMS);
        let (steers, asides) = queue.drain_step_guidance();
        assert_eq!(steers.len(), MAX_PENDING_STEER_ITEMS);
        assert!(asides.is_empty());
        assert!(queue.list(None).is_empty());
    }
}
