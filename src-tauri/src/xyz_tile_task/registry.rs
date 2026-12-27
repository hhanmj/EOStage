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
    cancelled: AtomicBool,
    deleted: AtomicBool,
    wake_lock: Mutex<()>,
    wake_cv: Condvar,
}

impl XyzTileControl {
    pub fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            deleted: AtomicBool::new(false),
            wake_lock: Mutex::new(()),
            wake_cv: Condvar::new(),
        }
    }

    #[inline]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.deleted.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_deleted(&self) -> bool {
        self.deleted.load(Ordering::Acquire)
    }

    pub fn request_pause(&self) {
        self.paused.store(true, Ordering::Release);
        let _guard = self.wake_lock.lock();
        self.wake_cv.notify_all();
    }

    pub fn request_resume(&self) {
        self.paused.store(false, Ordering::Release);
        let _guard = self.wake_lock.lock();
        self.wake_cv.notify_all();
    }

    pub fn request_cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.paused.store(false, Ordering::Release);
        let _guard = self.wake_lock.lock();
        self.wake_cv.notify_all();
    }

    pub fn request_delete(&self) {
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
        let control = self.get_control(task_id);
        let Some(control) = control else {
            return false;
        };
        match signal {
            ExternalDownloadControlSignal::Pause => control.request_pause(),
            ExternalDownloadControlSignal::Resume => control.request_resume(),
            ExternalDownloadControlSignal::Cancel => control.request_cancel(),
            ExternalDownloadControlSignal::Delete => control.request_delete(),
        }
        true
    }

    /// Remove a finished task from the registry only if its generation matches
    /// the caller's token so an exiting run never evicts a newly re-armed run.
    pub fn mark_finished(&self, task_id: &str, generation: u64) {
        let mut guard = match self.entries.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard
            .get(task_id)
            .is_some_and(|entry| entry.generation == generation)
        {
            guard.remove(task_id);
        }
    }

    /// Detach and join the coordinator thread for a task (used in tests).
    #[cfg(test)]
    pub fn join_task(&self, task_id: &str) {
        let handle = {
            let mut guard = match self.entries.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.get_mut(task_id).and_then(|entry| entry.handle.take())
        };
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

impl Default for XyzTileTaskRegistry {
    fn default() -> Self {
        Self::new()
    }
}
