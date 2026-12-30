//! Active XYZ tile task registry and instant Pause / Resume / Cancel / Delete
//! signaling via atomics + `Condvar` (<500 ms worker reaction without SQLite
//! polling).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use insar_application_service::ExternalDownloadControlSignal;

/// Per-task cooperative control handle shared by coordinator, HTTP workers,
/// and writers. All state transitions wake parked workers immediately.
#[derive(Debug)]
pub struct XyzTileControl {
    paused: AtomicBool,
    resumed_since_pause: AtomicBool,
    cancelled: AtomicBool,
    deleted: AtomicBool,
    exiting: AtomicBool,
    rearm_pending: AtomicBool,
    wake_lock: Mutex<()>,
    wake_cv: Condvar,
}

/// Result of attempting to resume or re-arm a task against `XyzTileTaskRegistry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeOrRearmAction {
    /// Active non-cancelled worker was woken via `Resume`.
    Resumed,
    /// Active worker is already cancelled/draining; `rearm_pending` was set so
    /// a fresh coordinator will be spawned immediately after it exits.
    ScheduledAfterExit,
    /// No active worker is registered; caller should spawn a coordinator now.
    SpawnNow,
}

impl XyzTileControl {
    pub fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            resumed_since_pause: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            deleted: AtomicBool::new(false),
            exiting: AtomicBool::new(false),
            rearm_pending: AtomicBool::new(false),
            wake_lock: Mutex::new(()),
            wake_cv: Condvar::new(),
        }
    }

    #[inline]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    #[inline]
    pub fn was_resumed_since_pause(&self) -> bool {
        self.resumed_since_pause.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.deleted.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_deleted(&self) -> bool {
        self.deleted.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_exiting(&self) -> bool {
        self.exiting.load(Ordering::Acquire)
    }

    pub fn mark_exiting(&self) {
        self.exiting.store(true, Ordering::Release);
    }

    #[inline]
    pub fn is_rearm_pending(&self) -> bool {
        self.rearm_pending.load(Ordering::Acquire)
    }

    pub fn schedule_rearm(&self) {
        self.rearm_pending.store(true, Ordering::Release);
    }

    pub fn take_rearm_pending(&self) -> bool {
        self.rearm_pending.swap(false, Ordering::AcqRel)
    }

    pub fn request_pause(&self) {
        self.resumed_since_pause.store(false, Ordering::Release);
        self.paused.store(true, Ordering::Release);
        let _guard = self.wake_lock.lock();
        self.wake_cv.notify_all();
    }

    pub fn request_resume(&self) {
        self.resumed_since_pause.store(true, Ordering::Release);
        self.paused.store(false, Ordering::Release);
        let _guard = self.wake_lock.lock();
        self.wake_cv.notify_all();
    }

    pub fn clear_resumed_since_pause(&self) {
        self.resumed_since_pause.store(false, Ordering::Release);
    }

    pub fn request_cancel(&self) {
        self.rearm_pending.store(false, Ordering::Release);
        self.cancelled.store(true, Ordering::Release);
        self.paused.store(false, Ordering::Release);
        let _guard = self.wake_lock.lock();
        self.wake_cv.notify_all();
    }

    pub fn request_delete(&self) {
        self.rearm_pending.store(false, Ordering::Release);
        self.deleted.store(true, Ordering::Release);
        self.cancelled.store(true, Ordering::Release);
        self.paused.store(false, Ordering::Release);
        let _guard = self.wake_lock.lock();
        self.wake_cv.notify_all();
    }

    /// Block while the task is paused, waking instantaneously on Resume or
    /// Cancel/Delete. Returns `true` if the worker should continue, or `false`
    /// if the task was cancelled/deleted.
    pub fn wait_while_paused(&self) -> bool {
        if self.is_cancelled() {
            return false;
        }
        if !self.is_paused() {
            return true;
        }
        let mut guard = match self.wake_lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        while self.is_paused() && !self.is_cancelled() {
            guard = match self.wake_cv.wait_timeout(guard, Duration::from_millis(100)) {
                Ok((g, _)) => g,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        !self.is_cancelled()
    }

    /// Sleep for up to `duration`, waking immediately on Cancel/Delete or
    /// Pause. Returns `true` if the full duration elapsed without cancellation,
    /// or `false` if cancelled/deleted.
    pub fn wait_interruptible(&self, duration: Duration) -> bool {
        if self.is_cancelled() {
            return false;
        }
        if duration.is_zero() {
            return true;
        }
        let deadline = Instant::now() + duration;
        let mut guard = match self.wake_lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        loop {
            if self.is_cancelled() {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            let remaining = deadline.saturating_duration_since(now);
            guard = match self.wake_cv.wait_timeout(guard, remaining) {
                Ok((g, _)) => g,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }
}

impl Default for XyzTileControl {
    fn default() -> Self {
        Self::new()
    }
}

struct RegistryEntry {
    generation: u64,
    control: Arc<XyzTileControl>,
    handle: Option<JoinHandle<()>>,
}

/// Process-wide registry mapping `task_id` to active `XyzTileControl` handles
/// and coordinator thread handles.
pub struct XyzTileTaskRegistry {
    next_generation: AtomicU64,
    entries: Mutex<HashMap<String, RegistryEntry>>,
}

impl XyzTileTaskRegistry {
    pub fn new() -> Self {
        Self {
            next_generation: AtomicU64::new(0),
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn global() -> &'static Self {
        static REGISTRY: OnceLock<XyzTileTaskRegistry> = OnceLock::new();
        REGISTRY.get_or_init(XyzTileTaskRegistry::new)
    }

    /// Register a new active task with a monotonic generation token. Returns
    /// `None` if the task is already actively running.
    pub fn try_register(&self, task_id: &str) -> Option<(u64, Arc<XyzTileControl>)> {
        let mut guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.contains_key(task_id) {
            return None;
        }
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let control = Arc::new(XyzTileControl::new());
        guard.insert(
            task_id.to_owned(),
            RegistryEntry {
                generation,
                control: Arc::clone(&control),
                handle: None,
            },
        );
        Some((generation, control))
    }

    pub fn attach_handle(&self, task_id: &str, generation: u64, handle: JoinHandle<()>) {
        let mut guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(entry) = guard.get_mut(task_id) {
            if entry.generation == generation {
                entry.handle = Some(handle);
            }
        }
    }

    pub fn get_control(&self, task_id: &str) -> Option<Arc<XyzTileControl>> {
        let guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.get(task_id).map(|e| Arc::clone(&e.control))
    }

    pub fn is_active(&self, task_id: &str) -> bool {
        let guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.contains_key(task_id)
    }

    /// Apply a Download Center control signal to a registered task. Returns
    /// `true` if the task was found in the registry.
    pub fn handle_signal(&self, task_id: &str, signal: ExternalDownloadControlSignal) -> bool {
        let guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(entry) = guard.get(task_id) else {
            return false;
        };
        match signal {
            ExternalDownloadControlSignal::Pause => entry.control.request_pause(),
            ExternalDownloadControlSignal::Resume => entry.control.request_resume(),
            ExternalDownloadControlSignal::Cancel => entry.control.request_cancel(),
            ExternalDownloadControlSignal::Delete => entry.control.request_delete(),
        }
        true
    }

    /// Atomically mark a registered task as exiting its pipeline loop so any
    /// concurrent `request_resume_or_schedule_rearm` during post-pipeline
    /// teardown schedules a fresh coordinator re-arm instead of returning
    /// `Resumed` against an already-exiting worker.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn mark_exiting(&self, task_id: &str, generation: u64) {
        let _ = self.mark_exiting_for_outcome(task_id, generation, false);
    }

    /// Atomically mark a registered task as exiting under `entries.lock()`.
    /// When `exited_paused` is true (worker exited via `WorkerRunOutcome::Paused`),
    /// if a concurrent `Resume` already cleared `paused` (`!is_paused() && was_resumed_since_pause()`)
    /// before `mark_exiting` was observed, schedule a fresh coordinator re-arm so
    /// the resumed task is never overwritten back to `Paused`. Returns `true` if
    /// re-arm is pending.
    pub fn mark_exiting_for_outcome(
        &self,
        task_id: &str,
        generation: u64,
        exited_paused: bool,
    ) -> bool {
        let guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(entry) = guard.get(task_id) {
            if entry.generation == generation {
                entry.control.mark_exiting();
                if exited_paused
                    && !entry.control.is_cancelled()
                    && !entry.control.is_paused()
                    && entry.control.was_resumed_since_pause()
                {
                    entry.control.schedule_rearm();
                }
                return entry.control.is_rearm_pending();
            }
        }
        false
    }

    /// Atomically decide whether a Resume/Retry request should wake an active
    /// worker (`Resumed`), queue a fresh coordinator spawn after a cancelled or
    /// exiting worker finishes draining (`ScheduledAfterExit`), or spawn
    /// immediately (`SpawnNow`). Serialized under `entries` so it never races
    /// with `mark_exiting` or `mark_finished`.
    pub fn request_resume_or_schedule_rearm(&self, task_id: &str) -> ResumeOrRearmAction {
        let guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(entry) = guard.get(task_id) else {
            return ResumeOrRearmAction::SpawnNow;
        };
        if entry.control.is_cancelled() || entry.control.is_exiting() {
            entry.control.schedule_rearm();
            ResumeOrRearmAction::ScheduledAfterExit
        } else {
            entry.control.request_resume();
            ResumeOrRearmAction::Resumed
        }
    }

    /// Remove a finished task from the registry only if its generation matches
    /// the caller's token so an exiting run never evicts a newly re-armed run.
    /// Returns `true` if a Retry/re-arm arrived while this cancelled run was
    /// draining and a fresh coordinator must now be spawned.
    pub fn mark_finished(&self, task_id: &str, generation: u64) -> bool {
        let mut guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard
            .get(task_id)
            .is_some_and(|entry| entry.generation == generation)
        {
            if let Some(entry) = guard.remove(task_id) {
                return entry.control.take_rearm_pending();
            }
        }
        false
    }

    /// Detach and join the coordinator thread(s) for a task (used in tests).
    /// Loops so if a cancelled coordinator spawns a re-armed successor before
    /// exiting, the successor is joined as well.
    #[cfg(test)]
    pub fn join_task(&self, task_id: &str) {
        loop {
            let handle = {
                let mut guard = match self.entries.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.get_mut(task_id).and_then(|entry| entry.handle.take())
            };
            let Some(h) = handle else {
                break;
            };
            let _ = h.join();
        }
    }
}

impl Default for XyzTileTaskRegistry {
    fn default() -> Self {
        Self::new()
    }
}
