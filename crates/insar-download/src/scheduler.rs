use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_core::{
    DownloadFailure, DownloadItemProgress, DownloadItemResult, DownloadOutcome, FrozenTaskSnapshot,
    NisarSubsetPlanV2, SnapshotItem, StoreTaskCommand, StoreUpdateTaskRequest, TaskLifecycleStatus,
    TaskRuntimeSnapshot, TaskStateCommandKind,
};
use insar_store::{
    parse_nisar_subset_plan_v2_envelope, parse_nisar_subset_prepared_intent_v2_envelope,
    SchedulerCancelledFinish, SchedulerPendingCancelledFinish,
    StoreAttachNisarSubsetExecutionPlanV2Request, StoreError,
    StoreFreezeNisarSubsetSourceSizeV2Request, StoreTaskTransferTelemetryUpdate, StoredTask,
    TaskStore,
};
#[cfg(feature = "nisar-subset-production")]
use insar_store::{
    StoreCompareAndSwapNisarSubsetExecutionAnchorV2Request, StoredNisarSubsetExecutionAnchorV2,
};

use crate::disk_guard::{
    default_free_space_probe, stderr_disk_probe_log, CachedDiskVerdict, CoordinatorDiskGuard,
    DiskProbeLogSink, FreeSpaceProbe, DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
};
use crate::transfer_engine_prefs::{
    active_transfer_engine_prefs, active_transfer_engine_prefs_override, SmartConcurrencyInputs,
    SmartConcurrencyTuner,
};
use crate::TaskTransferSample;
use insar_core::TaskPauseReason;

const PROGRESS_PERSIST_INTERVAL: Duration = Duration::from_secs(1);
const PROGRESS_BATCH_COALESCE_WINDOW: Duration = Duration::from_millis(200);
const TRANSFER_CHECKPOINT_RETRY_INITIAL: Duration = Duration::from_millis(25);
const TRANSFER_CHECKPOINT_RETRY_MAX: Duration = Duration::from_millis(500);

// Orbit scheduled-fetch S3 (task contract 2026-11-01 §2.4): the first recheck
// waits for the expected publication moment, then the backoff grows from
// each finished check, all capped by the waiting deadline.
const ORBIT_RECHECK_FIRST_DELAY: u64 = 20 * 86_400;
const ORBIT_RECHECK_DEADLINE: u64 = 60 * 86_400;
const ORBIT_RECHECK_BACKOFF_INITIAL: u64 = 12 * 3_600;
const ORBIT_RECHECK_BACKOFF_MAX: u64 = 7 * 86_400;

/// The wall clock the orbit recheck schedule is computed against. Production
/// uses the system clock; tests substitute a controllable one so no test ever
/// sleeps for a real backoff duration.
pub trait OrbitRecheckClock: Send + Sync + 'static {
    fn now_utc_seconds(&self) -> u64;
}

/// The production wall clock (whole UTC seconds).
#[derive(Default)]
pub struct SystemOrbitRecheckClock;

impl OrbitRecheckClock for SystemOrbitRecheckClock {
    fn now_utc_seconds(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }
}

/// One in-memory view of a persisted `orbit_recheck_schedule` row, kept
/// nearest-due-first by `load_orbit_rechecks`. Only `Waiting` rows gate
/// dispatch; `Exhausted`/`Cancelled` rows stay persisted for their audit
/// trail and never release work. The deadline is recomputed from the frozen
/// acquisition time (§2.4) rather than carried, so a clock change cannot
/// strand an item past its deadline without a decision.
#[derive(Clone, Debug)]
struct OrbitRecheckEntry {
    task_id: String,
    item_id: String,
    scene_id: String,
    acquisition_at: String,
    attempt: u64,
    next_check_at: u64,
    waiting: bool,
}

impl OrbitRecheckEntry {
    fn from_row(row: insar_store::StoreOrbitRecheckRow) -> Option<Self> {
        // A row the Store cannot order as text is a fact about the row, not a
        // reason to block unrelated tasks: it is skipped (and stays durable).
        let next_check_at = parse_utc_seconds(&row.next_check_at)?;
        parse_utc_seconds(&row.deadline_at)?;
        Some(Self {
            task_id: row.task_id,
            item_id: row.item_id,
            scene_id: row.scene_id,
            acquisition_at: row.acquisition_at,
            attempt: row.attempt,
            next_check_at,
            waiting: row.state == insar_store::StoreOrbitRecheckState::Waiting,
        })
    }

    fn key(&self) -> (String, String) {
        (self.task_id.clone(), self.item_id.clone())
    }
}

/// Whole-second canonical UTC timestamps (`YYYY-MM-DDTHH:MM:SSZ`), the exact
/// form `orbit_recheck_schedule` orders as text.
fn parse_utc_seconds(timestamp: &str) -> Option<u64> {
    let bytes = timestamp.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return None;
    }
    let year: i64 = timestamp.get(0..4)?.parse().ok()?;
    let month: i64 = timestamp.get(5..7)?.parse().ok()?;
    let day: i64 = timestamp.get(8..10)?.parse().ok()?;
    let hour: i64 = timestamp.get(11..13)?.parse().ok()?;
    let minute: i64 = timestamp.get(14..16)?.parse().ok()?;
    let second: i64 = timestamp.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    u64::try_from(days * 86_400 + hour * 3_600 + minute * 60 + second).ok()
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

/// Epoch seconds → `YYYY-MM-DDTHH:MM:SSZ` (reuses the file's civil calendar).
fn format_utc_seconds(seconds: u64) -> String {
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX / 2);
    let second_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        second_of_day / 3_600,
        (second_of_day % 3_600) / 60,
        second_of_day % 60
    )
}

/// The backoff of the schedule row after the `attempt`-th unfinished check
/// (§2.4): the row with attempt 2 waits 12 h, doubling to 24 h, 48 h, 96 h,
/// and every row from attempt 6 on waits the 7 d cap.
fn orbit_recheck_backoff(attempt: u64) -> u64 {
    let exponent = attempt.saturating_sub(2).min(4);
    ORBIT_RECHECK_BACKOFF_INITIAL
        .saturating_mul(1_u64 << exponent)
        .min(ORBIT_RECHECK_BACKOFF_MAX)
}

/// The schedule state the coordinator keeps in memory between Store passes.
#[derive(Default)]
struct OrbitRecheckGate {
    /// `attempt`-th check rows, keyed by (task_id, item_id).
    entries: HashMap<(String, String), OrbitRecheckEntry>,
}

impl OrbitRecheckGate {
    /// Reload every row in one query. Callers hold the Store lock; a read
    /// failure is logged and keeps the previous view (fail-open, like the
    /// cancelled-finish restore: a broken Store must not block unrelated
    /// tasks).
    fn refresh(&mut self, store: &TaskStore) {
        let rows = match store.load_orbit_rechecks() {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!(
                    "orbit recheck schedule reload failed: code={}; the previous gate view is kept",
                    error.code()
                );
                return;
            }
        };
        self.entries.clear();
        for row in rows {
            if let Some(entry) = OrbitRecheckEntry::from_row(row) {
                self.entries.insert(entry.key(), entry);
            }
        }
    }

    /// A waiting row whose next check is still in the future holds its item
    /// (§3.4: per item, no capacity, no worker, no local scan).
    fn holds(&self, task_id: &str, item_id: &str, now: u64) -> bool {
        self.entries
            .get(&(task_id.to_owned(), item_id.to_owned()))
            .is_some_and(|entry| entry.waiting && entry.next_check_at > now)
    }

    /// The nearest future next-check of the whole table, for the receive
    /// timeout (§3.4: the poll interval constant stays untouched).
    fn next_due(&self, now: u64) -> Option<u64> {
        self.entries
            .values()
            .filter(|entry| entry.waiting && entry.next_check_at > now)
            .map(|entry| entry.next_check_at)
            .min()
    }
}

#[derive(Default)]
struct ProgressForwardingGate {
    last_sent_at: Option<Instant>,
    last_status: Option<insar_core::DownloadItemStatus>,
    last_total_bytes: Option<u64>,
    last_rate_positive: bool,
}

impl ProgressForwardingGate {
    fn should_forward(&mut self, progress: &DownloadItemProgress, now: Instant) -> bool {
        let first = self.last_sent_at.is_none();
        let status_changed = self.last_status.as_ref() != Some(&progress.status);
        let total_appeared_or_changed =
            progress.total_bytes.is_some() && self.last_total_bytes != progress.total_bytes;
        let terminal_bytes = progress
            .total_bytes
            .is_some_and(|total| progress.bytes_completed >= total);
        // Review 2026-10-17 round 2, P2-2: a transfer that stopped (a zero rate
        // after a forwarded positive rate) is a phase change the task card
        // shows at once, for example the end of a NISAR science transfer.
        let transfer_stopped = self.last_rate_positive && progress.bytes_per_second <= 0.0;
        let interval_elapsed = self
            .last_sent_at
            .is_some_and(|last| now.saturating_duration_since(last) >= PROGRESS_PERSIST_INTERVAL);
        let forward = first
            || status_changed
            || total_appeared_or_changed
            || terminal_bytes
            || transfer_stopped
            || interval_elapsed;
        if forward {
            self.last_sent_at = Some(now);
            self.last_status = Some(progress.status.clone());
            self.last_total_bytes = progress.total_bytes;
            self.last_rate_positive = progress.bytes_per_second > 0.0;
        }
        forward
    }
}

/// Coordinator-side 200ms write-coalescing buffer for high-concurrency
/// download progress updates. Steady-state active progress samples from
/// concurrent workers are deduplicated per `(task_id, item_id)` and committed
/// in a single `BEGIN IMMEDIATE ... COMMIT` SQLite transaction at most once
/// per `PROGRESS_BATCH_COALESCE_WINDOW`, while state transitions, terminal
/// byte counts, total-size updates, stopped transfers, disk-low pauses, and
/// shutdown flush immediately.
#[derive(Default)]
struct CoalescedProgressBuffer {
    pending: HashMap<(String, String), DownloadItemProgress>,
    first_buffered_at: Option<Instant>,
    last_observed: HashMap<(String, String), (insar_core::DownloadItemStatus, Option<u64>, bool)>,
}

impl CoalescedProgressBuffer {
    /// Buffers `progress` (replacing any older buffered sample for the same
    /// `(task_id, item_id)`) and returns `true` if the buffer should flush
    /// immediately rather than waiting for the 200ms coalesce window.
    fn push(&mut self, progress: DownloadItemProgress, now: Instant) -> bool {
        let key = (progress.task_id.clone(), progress.item_id.clone());
        let prev = self.last_observed.get(&key);
        let status_changed = prev.is_none_or(|(status, _, _)| status != &progress.status);
        let total_appeared_or_changed = progress.total_bytes.is_some()
            && prev.is_none_or(|(_, total, _)| total != &progress.total_bytes);
        let non_active = progress.status != insar_core::DownloadItemStatus::Active;
        let terminal_bytes = progress
            .total_bytes
            .is_some_and(|total| progress.bytes_completed >= total);
        let transfer_stopped =
            prev.is_some_and(|(_, _, rate_pos)| *rate_pos) && progress.bytes_per_second <= 0.0;

        self.last_observed.insert(
            key.clone(),
            (
                progress.status.clone(),
                progress.total_bytes,
                progress.bytes_per_second > 0.0,
            ),
        );
        self.pending.insert(key, progress);
        self.first_buffered_at.get_or_insert(now);

        non_active
            || status_changed
            || total_appeared_or_changed
            || terminal_bytes
            || transfer_stopped
    }

    fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    fn is_due(&self, now: Instant) -> bool {
        self.first_buffered_at.is_some_and(|first| {
            now.saturating_duration_since(first) >= PROGRESS_BATCH_COALESCE_WINDOW
        })
    }

    fn next_flush_delay(&self, now: Instant) -> Option<Duration> {
        self.first_buffered_at.map(|first| {
            PROGRESS_BATCH_COALESCE_WINDOW.saturating_sub(now.saturating_duration_since(first))
        })
    }

    /// Drops any stale buffered progress for a finished item so it can never
    /// overwrite the terminal `download_results` row.
    fn remove_item(&mut self, task_id: &str, item_id: &str) {
        let key = (task_id.to_owned(), item_id.to_owned());
        self.pending.remove(&key);
        self.last_observed.remove(&key);
        if self.pending.is_empty() {
            self.first_buffered_at = None;
        }
    }

    /// Drops any buffered `Active` progress for a task that has been archived,
    /// deleted, or moved into a terminal lifecycle state.
    fn prune_task_active(&mut self, task_id: &str) {
        self.pending.retain(|(tid, _), p| {
            tid != task_id || p.status != insar_core::DownloadItemStatus::Active
        });
        if self.pending.is_empty() {
            self.first_buffered_at = None;
        }
    }

    /// Drops buffered `Active` progress for items that are paused, cancelled,
    /// or already terminal so delayed coalesced flushes never overwrite newer
    /// runtime state.
    fn prune_task_non_active_items(&mut self, runtime: &TaskRuntimeSnapshot) {
        let terminal_task = matches!(
            runtime.status,
            TaskLifecycleStatus::Completed
                | TaskLifecycleStatus::Failed
                | TaskLifecycleStatus::Cancelled
        );
        if terminal_task {
            self.prune_task_active(&runtime.task_id);
            return;
        }
        self.pending.retain(|(tid, iid), p| {
            if tid != &runtime.task_id || p.status != insar_core::DownloadItemStatus::Active {
                return true;
            }
            if runtime.task_paused {
                return false;
            }
            !(runtime.paused_item_ids.iter().any(|id| id == iid)
                || runtime.cancelled_item_ids.iter().any(|id| id == iid)
                || runtime.completed_item_ids.iter().any(|id| id == iid)
                || runtime.failed_item_ids.iter().any(|id| id == iid)
                || runtime.skipped_item_ids.iter().any(|id| id == iid))
        });
        if self.pending.is_empty() {
            self.first_buffered_at = None;
        }
    }

    fn drain_batch(&mut self) -> Vec<DownloadItemProgress> {
        self.first_buffered_at = None;
        let mut batch: Vec<DownloadItemProgress> = self.pending.drain().map(|(_, p)| p).collect();
        batch.sort_by(|a, b| {
            a.task_id
                .cmp(&b.task_id)
                .then_with(|| a.item_id.cmp(&b.item_id))
        });
        batch
    }

    fn flush(&mut self, store: &mut TaskStore) -> usize {
        if self.pending.is_empty() {
            self.first_buffered_at = None;
            return 0;
        }
        let batch = self.drain_batch();
        match persist_progress_batch(store, &batch) {
            Ok(persisted) => persisted,
            Err(err) if err.is_database_busy() => {
                // Retain undrained items for retry on transient SQLite lock contention.
                let now = Instant::now();
                for progress in batch {
                    let key = (progress.task_id.clone(), progress.item_id.clone());
                    self.pending.entry(key).or_insert(progress);
                }
                if !self.pending.is_empty() {
                    self.first_buffered_at.get_or_insert(now);
                }
                0
            }
            Err(err) => {
                log_scheduler_error("save_scheduler_download_progress_batch", None, err.code());
                0
            }
        }
    }
}

/// Review 2026-10-17 round 4 (fixed in Issue #8 slice 6, extended in slice 7):
/// when the terminal result of a finished item cannot be recorded (a
/// budget-migration refusal whose evidence transaction and unretained
/// fallback both fail, or an ordinary result whose runtime transition the
/// Store refuses, for example when it is unwritable), the item stays Active
/// in the Store and `schedule` would dispatch the same work again at once, in
/// a loop. Such an item now waits before its next dispatch, 1 s doubling to
/// 60 s, so a failing Store is retried at a bounded rate; a recorded result
/// clears the wait.
#[derive(Default)]
struct UnrecordedFinishBackoff {
    waits: HashMap<(String, String), (Instant, u32)>,
    blocked: BTreeSet<(String, String)>,
}

impl UnrecordedFinishBackoff {
    const INITIAL: Duration = Duration::from_secs(1);
    const MAX: Duration = Duration::from_secs(60);

    fn delay(failures: u32) -> Duration {
        Self::INITIAL
            .saturating_mul(1_u32 << failures.min(6))
            .min(Self::MAX)
    }

    /// The number of waits is not capped: a Store that stays unwritable is
    /// retried every 60 s for as long as the coordinator runs, which costs one
    /// dispatch a minute and recovers on its own once the Store accepts the
    /// result. The first unrecorded finish of a streak is reported once on
    /// the local diagnostic stream (no Store write, which is failing).
    fn observe(&mut self, key: (String, String), recorded: bool, now: Instant) {
        if recorded {
            self.waits.remove(&key);
            return;
        }
        let failures = self.waits.get(&key).map_or(0, |(_, failures)| *failures);
        if failures == 0 {
            eprintln!(
                "download result could not be recorded; retrying with backoff: task_id={} item_id={}",
                key.0, key.1
            );
        }
        self.waits.insert(
            key,
            (now + Self::delay(failures), failures.saturating_add(1)),
        );
    }

    fn holds(&self, key: &(String, String), now: Instant) -> bool {
        self.blocked.contains(key) || self.waits.get(key).is_some_and(|(until, _)| now < *until)
    }
}

/// Item 49: appended once to a failure that settles after its one
/// end-of-batch tail retry was already spent, so the diagnostic records the
/// automatic retry honestly instead of looking like a first failure.
const TAIL_RETRY_EXHAUSTED_MARKER: &str = "；已尝试过 1 次批次末尾自动重试";

/// Item 49: the lifecycle of the one end-of-batch tail retry an item owns
/// after it exhausted its in-place retries with an isolated remote-server
/// hiccup (`timeout` / `stream_interrupted`).
/// - `Pending`: re-enqueued and held out of ordinary claims until every
///   healthy sibling has finished;
/// - `Dispatched`: claimed for its one tail retry and in flight;
/// - `Exhausted`: the one tail retry was spent and failed; the item is
///   never claimed again and settles terminally at the batch tail.
///
/// Coordinator-lifetime bookkeeping: a restart loses the deferral, and the
/// re-enqueued item is claimed by the ordinary queue path (an immediate
/// retry, which is safe — the cap only binds within one coordinator
/// lifetime, and no restart happens on its own).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TailRetryState {
    #[default]
    Pending,
    Dispatched,
    Exhausted,
}

struct TailRetryEntry {
    state: TailRetryState,
    /// The failed result of the spent tail retry (marker stamped), persisted
    /// when the item settles terminally at the batch tail. Popped only once
    /// the settlement transition has committed.
    settle_result: Option<DownloadItemResult>,
    /// The task's latest user retry/cancel event sequence observed when
    /// this entry was created. A later explicit user retry/cancel (even one
    /// that happens entirely between two reconcile ticks) starts a fresh
    /// retry generation: the entry predating it must be cleared, or the
    /// fresh user-retried item could be marked failed with the stale
    /// exhausted result without ever downloading.
    user_action_seq: Option<u64>,
}

#[derive(Default)]
struct TailRetryBookkeeping {
    entries: HashMap<(String, String), TailRetryEntry>,
}

impl TailRetryBookkeeping {
    fn state_of(&self, key: &(String, String)) -> Option<TailRetryState> {
        self.entries.get(key).map(|entry| entry.state)
    }

    fn is_pending(&self, key: &(String, String)) -> bool {
        self.state_of(key) == Some(TailRetryState::Pending)
    }

    fn is_dispatched(&self, key: &(String, String)) -> bool {
        self.state_of(key) == Some(TailRetryState::Dispatched)
    }

    fn is_exhausted(&self, key: &(String, String)) -> bool {
        self.state_of(key) == Some(TailRetryState::Exhausted)
    }

    fn defer(&mut self, key: (String, String), user_action_seq: Option<u64>) {
        self.entries.insert(
            key,
            TailRetryEntry {
                state: TailRetryState::Pending,
                settle_result: None,
                user_action_seq,
            },
        );
    }

    /// Clone the saved settlement result without removing it: the entry is
    /// dropped only once the Store transition commits, so a transient
    /// SQLite busy error never strands the task in Exhausted.
    fn peek_settle_result(&self, key: &(String, String)) -> Option<DownloadItemResult> {
        self.entries
            .get(key)
            .and_then(|entry| entry.settle_result.clone())
    }

    fn mark_dispatched(&mut self, key: &(String, String)) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.state = TailRetryState::Dispatched;
        }
    }

    /// A cooperative pause (user or disk-low) during an in-flight tail retry
    /// never burns the retry: the entry reverts to pending and the item is
    /// claimed again after the pause is lifted.
    fn revert_to_pending(&mut self, key: &(String, String)) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.state = TailRetryState::Pending;
        }
    }

    fn mark_exhausted(&mut self, key: &(String, String), result: DownloadItemResult) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.state = TailRetryState::Exhausted;
            entry.settle_result = Some(result);
        }
    }

    /// Take the failed result of the spent tail retry (marker stamped) for
    /// terminal settlement at the batch tail.
    fn remove(&mut self, key: &(String, String)) {
        self.entries.remove(key);
    }

    /// A settled (terminal) item no longer owns a tail-retry entry.
    fn remove_if_terminal(&mut self, store: &TaskStore, result: &DownloadItemResult) {
        let key = (result.task_id.clone(), result.item_id.clone());
        let Ok(Some(runtime)) = store.load_scheduler_control_runtime(&result.task_id) else {
            return;
        };
        let terminal = runtime.completed_item_ids.contains(&result.item_id)
            || runtime.failed_item_ids.contains(&result.item_id)
            || runtime.skipped_item_ids.contains(&result.item_id)
            || runtime.cancelled_item_ids.contains(&result.item_id);
        if terminal {
            self.entries.remove(&key);
        }
    }

    /// Drop entries whose task left the schedulable set or whose item is no
    /// longer active/queued (terminal, or explicitly user-paused mid-retry —
    /// which reverts to pending instead). A user `RetryTask`/`RetryItems`
    /// always starts from clean tail-retry state: its items left the
    /// terminal set first, so their entries are gone before the retry.
    fn reconcile(&mut self, store: &TaskStore, tasks: &[StoredTask]) {
        if self.entries.is_empty() {
            return;
        }
        let live: HashMap<&str, &TaskRuntimeSnapshot> = tasks
            .iter()
            .map(|task| (task.runtime.task_id.as_str(), &task.runtime))
            .collect();
        // The current retry generation per live task: any explicit user
        // retry/cancel event after an entry was created starts a fresh
        // generation and clears that entry — even when the cancel + retry
        // happened entirely between two ticks (a snapshot-only check would
        // never see the intermediate cancelled state, and the stale entry
        // could mark the fresh user-retried item failed without downloading).
        let generations: HashMap<&str, Option<u64>> = tasks
            .iter()
            .map(|task| {
                (
                    task.runtime.task_id.as_str(),
                    latest_user_retry_sequence(store, &task.runtime.task_id),
                )
            })
            .collect();
        let mut reverted: Vec<(String, String)> = Vec::new();
        let keys: Vec<(String, String)> = self.entries.keys().cloned().collect();
        for key in keys {
            let Some(runtime) = live.get(key.0.as_str()) else {
                self.entries.remove(&key);
                continue;
            };
            if runtime.paused_item_ids.contains(&key.1)
                && self
                    .entries
                    .get(&key)
                    .is_some_and(|entry| entry.state == TailRetryState::Dispatched)
            {
                reverted.push(key);
                continue;
            }
            let terminal = runtime.completed_item_ids.contains(&key.1)
                || runtime.failed_item_ids.contains(&key.1)
                || runtime.skipped_item_ids.contains(&key.1)
                || runtime.cancelled_item_ids.contains(&key.1);
            // A user-paused item still owns its entry: the pause reverted a
            // dispatched retry to pending, and deleting the entry here would
            // let a later ResumeItems re-run the item without the 1-retry cap.
            let owns_state = runtime.active_item_ids.contains(&key.1)
                || runtime.queued_item_ids.contains(&key.1)
                || runtime.paused_item_ids.contains(&key.1);
            // A user retry/cancel after this entry was created starts a fresh
            // retry generation: the stale entry must go, or it could settle
            // the fresh user-retried item with its outdated exhausted result.
            let stale_generation = match self.entries.get(&key) {
                Some(entry) => match generations.get(key.0.as_str()) {
                    Some(&current) => entry.user_action_seq != current,
                    None => false,
                },
                None => false,
            };
            if terminal || !owns_state || stale_generation {
                self.entries.remove(&key);
            }
        }
        for key in reverted {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.state = TailRetryState::Pending;
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct DownloadWork {
    pub task: FrozenTaskSnapshot,
    pub item: SnapshotItem,
}

/// Exact durable boundaries inside the one-time NISAR budget migration where a
/// test may simulate a crash, a lifecycle race or a concurrent Store writer.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NisarBudgetMigrationStageForTest {
    /// Proof and target are derived; the Store transaction has not started.
    BeforeStorePrepare,
    /// Proof and pending anchor are durable; local bytes are still the predecessor.
    AfterStorePrepare,
    /// The target checkpoint is durable locally; the Store anchor is still pending.
    AfterLocalTarget,
    /// The final anchor CAS committed the target; reconciliation has not returned.
    AfterCommit,
    /// The coordinator read the runtime revision for a refused migration and
    /// has not started the Store refusal transaction yet.
    RefusalRevisionRead,
}

#[cfg(test)]
pub(crate) type NisarBudgetMigrationHookForTest =
    Arc<dyn Fn(NisarBudgetMigrationStageForTest, &WorkerControl) + Send + Sync>;

#[derive(Clone, Default)]
pub struct WorkerControl {
    paused: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    // A one-worker completion disposition, never durable lifecycle authority.
    preserve_prior_result_during_budget_migration: Arc<AtomicBool>,
    #[cfg(test)]
    budget_migration_hook: Arc<Mutex<Option<NisarBudgetMigrationHookForTest>>>,
}

impl WorkerControl {
    #[cfg(test)]
    pub(crate) fn set_budget_migration_hook_for_test(&self, hook: NisarBudgetMigrationHookForTest) {
        *self
            .budget_migration_hook
            .lock()
            .expect("test migration hook lock") = Some(hook);
    }

    #[cfg(test)]
    pub(crate) fn run_budget_migration_hook_for_test(
        &self,
        stage: NisarBudgetMigrationStageForTest,
    ) {
        // Clone first so a simulated crash cannot poison the hook slot.
        let hook = self
            .budget_migration_hook
            .lock()
            .expect("test migration hook lock")
            .clone();
        if let Some(hook) = hook {
            hook(stage, self);
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn begin_nisar_budget_migration(&self) {
        self.preserve_prior_result_during_budget_migration
            .store(true, Ordering::SeqCst);
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn complete_nisar_budget_migration(&self) {
        self.preserve_prior_result_during_budget_migration
            .store(false, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub(crate) fn set_paused(&self, value: bool) {
        self.paused.store(value, Ordering::SeqCst);
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_paused_for_test(&self, value: bool) {
        self.set_paused(value);
    }

    #[cfg(test)]
    pub(crate) fn cancel_for_test(&self) {
        self.cancel();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NisarExecutionPlanReadyV2 {
    pub task_id: String,
    pub item_id: String,
    pub prepared_intent_sha256: String,
    pub proposed_plan: NisarSubsetPlanV2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NisarSourceSizeReadyV2 {
    pub task_id: String,
    pub item_id: String,
    pub provider_id: String,
    pub collection_id: String,
    pub provider_product_id: String,
    pub provider_product_key: String,
    pub asset_key: String,
    pub stable_asset_key: String,
    pub prepared_intent_sha256: String,
    pub expected_size_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum NisarExecutionPlanFreezeError {
    #[error("NISAR execution plan Store freeze failed: {0}")]
    Store(#[from] StoreError),
    #[error("NISAR execution plan coordinator is unavailable")]
    CoordinatorUnavailable,
    #[error("NISAR execution plan freeze stopped before acknowledgement")]
    ExecutionStopped,
}

#[derive(Debug, thiserror::Error)]
pub enum NisarSourceSizeFreezeError {
    #[error("NISAR source-size Store freeze failed: {0}")]
    Store(#[from] StoreError),
    #[error("NISAR source-size coordinator is unavailable")]
    CoordinatorUnavailable,
    #[error("NISAR source-size freeze stopped before acknowledgement")]
    ExecutionStopped,
}

#[cfg(feature = "nisar-subset-production")]
#[derive(Debug, thiserror::Error)]
pub(crate) enum NisarExecutionAnchorAuthorityError {
    #[error("NISAR execution anchor Store operation failed: {0}")]
    Store(#[from] StoreError),
    #[error("NISAR execution anchor coordinator is unavailable")]
    CoordinatorUnavailable,
    #[error("NISAR execution anchor operation stopped with the worker lifecycle")]
    ExecutionStopped,
}

/// Downloader D3: why a local reuse Store operation did not complete.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LocalReuseAuthorityError {
    #[error("local reuse Store operation failed: {0}")]
    Store(#[from] StoreError),
    #[error("local reuse coordinator is unavailable")]
    CoordinatorUnavailable,
    #[error("local reuse operation stopped with the worker lifecycle")]
    ExecutionStopped,
}

/// Downloader D3: the ledger row of a planned destination and the item's
/// earlier local reuse decision.
pub(crate) type LocalReuseLoaded = (
    Option<insar_store::StoreLandedArtifact>,
    Option<insar_store::StoreTaskItemLocalReuse>,
);

/// Downloader D3: local reuse facts the coordinator writes, in this order:
/// ledger invalidation, ledger row, decision removal, decision row.
#[derive(Debug, Clone, Default)]
pub(crate) struct LocalReuseRecord {
    pub(crate) invalidate: Option<(String, String)>,
    pub(crate) landed: Option<insar_store::StoreLandedArtifact>,
    pub(crate) clear_decision: Option<(String, String)>,
    pub(crate) decision: Option<insar_store::StoreTaskItemLocalReuse>,
}

fn apply_local_reuse_record(
    store: &mut TaskStore,
    record: &LocalReuseRecord,
) -> Result<(), LocalReuseAuthorityError> {
    if let Some((path_key, reason)) = &record.invalidate {
        store.invalidate_landed_artifact(path_key, reason)?;
    }
    if let Some(landed) = &record.landed {
        store.record_landed_artifact(landed)?;
    }
    if let Some((task_id, item_id)) = &record.clear_decision {
        store.clear_task_item_local_reuse(task_id, item_id)?;
    }
    if let Some(decision) = &record.decision {
        store.record_task_item_local_reuse(decision)?;
    }
    Ok(())
}

fn receive_local_reuse<T>(
    receiver: &Receiver<Result<T, LocalReuseAuthorityError>>,
    stopped: &dyn Fn() -> bool,
) -> Result<T, LocalReuseAuthorityError> {
    loop {
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) if stopped() => {
                return Err(LocalReuseAuthorityError::ExecutionStopped)
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(LocalReuseAuthorityError::CoordinatorUnavailable)
            }
        }
    }
}

#[derive(Clone)]
pub struct NisarExecutionPlanFreezeAuthority {
    sender: Sender<Message>,
    coordinator_stopping: Arc<AtomicBool>,
}

impl NisarExecutionPlanFreezeAuthority {
    /// True once the scheduler coordinator is stopping/shutting down.
    pub(crate) fn is_stopping(&self) -> bool {
        self.coordinator_stopping.load(Ordering::SeqCst)
    }

    /// Downloader D3: reads the ledger row of a planned destination and the
    /// item's earlier local reuse decision; a pause or cancellation stops it.
    pub(crate) fn load_local_reuse(
        &self,
        path_key: &str,
        task_id: &str,
        item_id: &str,
        control: &WorkerControl,
    ) -> Result<LocalReuseLoaded, LocalReuseAuthorityError> {
        let stopped = || {
            self.coordinator_stopping.load(Ordering::SeqCst)
                || control.is_cancelled()
                || control.is_paused()
        };
        if stopped() {
            return Err(LocalReuseAuthorityError::ExecutionStopped);
        }
        let (response_sender, response_receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::LocalReuseLoad {
                path_key: path_key.to_owned(),
                task_id: task_id.to_owned(),
                item_id: item_id.to_owned(),
                response: response_sender,
            })
            .map_err(|_| LocalReuseAuthorityError::CoordinatorUnavailable)?;
        receive_local_reuse(&response_receiver, &stopped)
    }

    /// Downloader D3: writes local reuse facts. A pause or cancellation does
    /// not stop the write: the reuse or rename it describes already happened.
    pub(crate) fn record_local_reuse(
        &self,
        record: LocalReuseRecord,
    ) -> Result<(), LocalReuseAuthorityError> {
        let stopped = || self.coordinator_stopping.load(Ordering::SeqCst);
        if stopped() {
            return Err(LocalReuseAuthorityError::ExecutionStopped);
        }
        let (response_sender, response_receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::LocalReuseRecord {
                record: Box::new(record),
                response: response_sender,
            })
            .map_err(|_| LocalReuseAuthorityError::CoordinatorUnavailable)?;
        receive_local_reuse(&response_receiver, &stopped)
    }
}

impl NisarExecutionPlanFreezeAuthority {
    pub fn freeze(
        &self,
        request: NisarExecutionPlanReadyV2,
        control: &WorkerControl,
    ) -> Result<NisarSubsetPlanV2, NisarExecutionPlanFreezeError> {
        if control.is_cancelled()
            || control.is_paused()
            || self.coordinator_stopping.load(Ordering::SeqCst)
        {
            return Err(NisarExecutionPlanFreezeError::ExecutionStopped);
        }
        let (response_sender, response_receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::NisarExecutionPlanReady {
                request: Box::new(request),
                response: response_sender,
            })
            .map_err(|_| NisarExecutionPlanFreezeError::CoordinatorUnavailable)?;
        loop {
            match response_receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(_result)
                    if control.is_cancelled()
                        || control.is_paused()
                        || self.coordinator_stopping.load(Ordering::SeqCst) =>
                {
                    return Err(NisarExecutionPlanFreezeError::ExecutionStopped);
                }
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout)
                    if control.is_cancelled()
                        || control.is_paused()
                        || self.coordinator_stopping.load(Ordering::SeqCst) =>
                {
                    return Err(NisarExecutionPlanFreezeError::ExecutionStopped);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(NisarExecutionPlanFreezeError::CoordinatorUnavailable);
                }
            }
        }
    }

    pub(crate) fn freeze_source_size(
        &self,
        request: NisarSourceSizeReadyV2,
        control: &WorkerControl,
    ) -> Result<u64, NisarSourceSizeFreezeError> {
        if control.is_cancelled()
            || control.is_paused()
            || self.coordinator_stopping.load(Ordering::SeqCst)
        {
            return Err(NisarSourceSizeFreezeError::ExecutionStopped);
        }
        let (response_sender, response_receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::NisarSourceSizeReady {
                request: Box::new(request),
                response: response_sender,
            })
            .map_err(|_| NisarSourceSizeFreezeError::CoordinatorUnavailable)?;
        loop {
            match response_receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(_result)
                    if control.is_cancelled()
                        || control.is_paused()
                        || self.coordinator_stopping.load(Ordering::SeqCst) =>
                {
                    return Err(NisarSourceSizeFreezeError::ExecutionStopped);
                }
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout)
                    if control.is_cancelled()
                        || control.is_paused()
                        || self.coordinator_stopping.load(Ordering::SeqCst) =>
                {
                    return Err(NisarSourceSizeFreezeError::ExecutionStopped);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(NisarSourceSizeFreezeError::CoordinatorUnavailable)
                }
            }
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    fn receive_execution_anchor_result<T>(
        &self,
        response_receiver: Receiver<Result<T, NisarExecutionAnchorAuthorityError>>,
        control: &WorkerControl,
        allow_worker_stop: bool,
    ) -> Result<T, NisarExecutionAnchorAuthorityError> {
        loop {
            match response_receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout)
                    if self.coordinator_stopping.load(Ordering::SeqCst)
                        || (!allow_worker_stop
                            && (control.is_cancelled() || control.is_paused())) =>
                {
                    return Err(NisarExecutionAnchorAuthorityError::ExecutionStopped);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable)
                }
            }
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn load_execution_anchor_v2(
        &self,
        task_id: &str,
        item_id: &str,
        anchor_kind: &str,
        control: &WorkerControl,
    ) -> Result<Option<StoredNisarSubsetExecutionAnchorV2>, NisarExecutionAnchorAuthorityError>
    {
        // Science checkpoints must persist Interrupted after a worker stop.
        // Source access, plan freezing, and writer anchors remain stopped.
        let allow_worker_stop =
            anchor_kind == insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND;
        if self.coordinator_stopping.load(Ordering::SeqCst)
            || (!allow_worker_stop && (control.is_cancelled() || control.is_paused()))
        {
            return Err(NisarExecutionAnchorAuthorityError::ExecutionStopped);
        }
        let (response_sender, response_receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::NisarExecutionAnchorLoad {
                task_id: task_id.to_owned(),
                item_id: item_id.to_owned(),
                anchor_kind: anchor_kind.to_owned(),
                response: response_sender,
            })
            .map_err(|_| NisarExecutionAnchorAuthorityError::CoordinatorUnavailable)?;
        self.receive_execution_anchor_result(response_receiver, control, allow_worker_stop)
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn load_archived_recovery_v2(
        &self,
        task_id: &str,
        item_id: &str,
        control: &WorkerControl,
    ) -> Result<
        Option<insar_store::StoredNisarArchivedRecoveryV2>,
        NisarExecutionAnchorAuthorityError,
    > {
        if self.coordinator_stopping.load(Ordering::SeqCst)
            || control.is_cancelled()
            || control.is_paused()
        {
            return Err(NisarExecutionAnchorAuthorityError::ExecutionStopped);
        }
        let (response, receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::NisarArchivedRecoveryLoad {
                task_id: task_id.to_owned(),
                item_id: item_id.to_owned(),
                response,
            })
            .map_err(|_| NisarExecutionAnchorAuthorityError::CoordinatorUnavailable)?;
        self.receive_execution_anchor_result(receiver, control, false)
    }

    /// Records an accepted workspace rebinding as one Store task event
    /// (design 2026-10-17 §4); returns whether a new event was written.
    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn record_workspace_rebinding_v2(
        &self,
        request: insar_store::StoreNisarWorkspaceRebindingEventV2Request,
        control: &WorkerControl,
    ) -> Result<bool, NisarExecutionAnchorAuthorityError> {
        if self.coordinator_stopping.load(Ordering::SeqCst)
            || control.is_cancelled()
            || control.is_paused()
        {
            return Err(NisarExecutionAnchorAuthorityError::ExecutionStopped);
        }
        let (response, receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::NisarWorkspaceRebindingObserved {
                request: Box::new(request),
                response,
            })
            .map_err(|_| NisarExecutionAnchorAuthorityError::CoordinatorUnavailable)?;
        self.receive_execution_anchor_result(receiver, control, false)
    }

    /// Records a NISAR V2 writer's long output wait as one Store task event
    /// (downloader enhancement D1b); returns whether a new event was written.
    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn record_output_wait_v2(
        &self,
        request: insar_store::StoreNisarOutputWaitEventV2Request,
        control: &WorkerControl,
    ) -> Result<bool, NisarExecutionAnchorAuthorityError> {
        if self.coordinator_stopping.load(Ordering::SeqCst)
            || control.is_cancelled()
            || control.is_paused()
        {
            return Err(NisarExecutionAnchorAuthorityError::ExecutionStopped);
        }
        let (response, receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::NisarOutputWaitObserved {
                request: Box::new(request),
                response,
            })
            .map_err(|_| NisarExecutionAnchorAuthorityError::CoordinatorUnavailable)?;
        self.receive_execution_anchor_result(receiver, control, false)
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn compare_and_swap_execution_anchor_v2(
        &self,
        request: StoreCompareAndSwapNisarSubsetExecutionAnchorV2Request,
        control: &WorkerControl,
    ) -> Result<bool, NisarExecutionAnchorAuthorityError> {
        let allow_worker_stop =
            request.anchor_kind == insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND;
        if self.coordinator_stopping.load(Ordering::SeqCst)
            || (!allow_worker_stop && (control.is_cancelled() || control.is_paused()))
        {
            return Err(NisarExecutionAnchorAuthorityError::ExecutionStopped);
        }
        let (response_sender, response_receiver) = mpsc::sync_channel(1);
        self.sender
            .send(Message::NisarExecutionAnchorCompareAndSwap {
                request: Box::new(request),
                response: response_sender,
            })
            .map_err(|_| NisarExecutionAnchorAuthorityError::CoordinatorUnavailable)?;
        self.receive_execution_anchor_result(response_receiver, control, allow_worker_stop)
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn science_checkpoint_anchor_v2(
        &self,
        task_id: &str,
        item_id: &str,
        control: &WorkerControl,
    ) -> Arc<dyn crate::nisar_science_transfer_v2::NisarSubsetScienceCheckpointAnchorV2> {
        Arc::new(StoreBackedScienceCheckpointAnchorV2 {
            authority: self.clone(),
            task_id: task_id.to_owned(),
            item_id: item_id.to_owned(),
            control: control.clone(),
        })
    }

    #[cfg(feature = "nisar-subset-production")]
    pub(crate) fn writer_recovery_anchor_v2(
        &self,
        task_id: &str,
        item_id: &str,
        control: &WorkerControl,
    ) -> Arc<dyn crate::nisar_subset_writer::NisarSubsetWriterRecoveryAnchorV2> {
        Arc::new(StoreBackedWriterRecoveryAnchorV2 {
            authority: self.clone(),
            task_id: task_id.to_owned(),
            item_id: item_id.to_owned(),
            control: control.clone(),
        })
    }

    #[cfg(test)]
    pub(crate) fn disconnected_for_test() -> Self {
        let (sender, receiver) = mpsc::channel();
        drop(receiver);
        Self {
            sender,
            coordinator_stopping: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[cfg(feature = "nisar-subset-production")]
struct StoreBackedScienceCheckpointAnchorV2 {
    authority: NisarExecutionPlanFreezeAuthority,
    task_id: String,
    item_id: String,
    control: WorkerControl,
}

#[cfg(feature = "nisar-subset-production")]
impl crate::nisar_science_transfer_v2::science_checkpoint_anchor_sealed::Sealed
    for StoreBackedScienceCheckpointAnchorV2
{
}

#[cfg(feature = "nisar-subset-production")]
impl crate::nisar_science_transfer_v2::NisarSubsetScienceCheckpointAnchorV2
    for StoreBackedScienceCheckpointAnchorV2
{
    fn load_budget_upgrade_proof(
        &self,
    ) -> Result<
        Option<insar_store::StoredNisarBudgetUpgradeProofV2>,
        crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2,
    > {
        let (response, receiver) = mpsc::sync_channel(1);
        self.authority
            .sender
            .send(Message::NisarBudgetUpgradeProofLoad {
                task_id: self.task_id.clone(),
                item_id: self.item_id.clone(),
                response,
            })
            .map_err(|_| {
                crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::RecoveryInvalid
            })?;
        self.authority
            .receive_execution_anchor_result(receiver, &self.control, true)
            .map_err(|error| science_anchor_authority_error(error, &self.control))
    }

    fn load_budget_upgrade_context(
        &self,
    ) -> Result<
        insar_store::StoreNisarBudgetUpgradeContextV2,
        crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2,
    > {
        let (response, receiver) = mpsc::sync_channel(1);
        self.authority
            .sender
            .send(Message::NisarBudgetUpgradeContextLoad {
                task_id: self.task_id.clone(),
                item_id: self.item_id.clone(),
                response,
            })
            .map_err(|_| {
                crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::RecoveryInvalid
            })?;
        self.authority
            .receive_execution_anchor_result(receiver, &self.control, false)
            .map_err(|error| science_anchor_authority_error(error, &self.control))
    }

    fn prepare_budget_upgrade(
        &self,
        proof: &insar_store::StoredNisarBudgetUpgradeProofV2,
        replacement: &crate::nisar_science_transfer_v2::NisarSubsetScienceCheckpointAnchorRecordV2,
    ) -> Result<bool, crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2> {
        if self.control.is_cancelled() || self.control.is_paused() {
            return Err(science_anchor_authority_error(
                NisarExecutionAnchorAuthorityError::ExecutionStopped,
                &self.control,
            ));
        }
        if proof.context().task_id != self.task_id || proof.context().item_id != self.item_id {
            return Err(crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::RecoveryInvalid);
        }
        let next = StoreCompareAndSwapNisarSubsetExecutionAnchorV2Request {
            task_id: self.task_id.clone(),
            item_id: self.item_id.clone(),
            anchor_kind: insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND.to_owned(),
            lineage_key_sha256: replacement.lineage_key_sha256().to_owned(),
            expected_record_sha256: Some(proof.context().science_anchor.record_sha256.clone()),
            record_sha256: replacement.record_sha256().to_owned(),
            canonical_json: replacement.canonical_json()?,
        };
        let (response, receiver) = mpsc::sync_channel(1);
        self.authority
            .sender
            .send(Message::NisarBudgetUpgradePrepare {
                proof: Box::new(proof.clone()),
                next: Box::new(next),
                response,
            })
            .map_err(|_| {
                crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::RecoveryInvalid
            })?;
        self.authority
            .receive_execution_anchor_result(receiver, &self.control, true)
            .map_err(|error| science_anchor_authority_error(error, &self.control))
    }

    fn load(
        &self,
        lineage_key_sha256: &str,
    ) -> Result<
        Option<crate::nisar_science_transfer_v2::NisarSubsetScienceCheckpointAnchorRecordV2>,
        crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2,
    > {
        let stored = self
            .authority
            .load_execution_anchor_v2(
                &self.task_id,
                &self.item_id,
                insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND,
                &self.control,
            )
            .map_err(|error| science_anchor_authority_error(error, &self.control))?;
        stored
            .map(|stored| {
                let record = crate::nisar_science_transfer_v2::NisarSubsetScienceCheckpointAnchorRecordV2::from_canonical_json(
                    &stored.canonical_json,
                )?;
                if stored.lineage_key_sha256 != lineage_key_sha256
                    || record.lineage_key_sha256() != lineage_key_sha256
                    || record.record_sha256() != stored.record_sha256
                {
                    return Err(crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::RecoveryInvalid);
                }
                Ok(record)
            })
            .transpose()
    }

    fn compare_and_swap(
        &self,
        lineage_key_sha256: &str,
        expected: Option<
            &crate::nisar_science_transfer_v2::NisarSubsetScienceCheckpointAnchorRecordV2,
        >,
        replacement: &crate::nisar_science_transfer_v2::NisarSubsetScienceCheckpointAnchorRecordV2,
    ) -> Result<bool, crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2> {
        if replacement.lineage_key_sha256() != lineage_key_sha256
            || expected.is_some_and(|record| record.lineage_key_sha256() != lineage_key_sha256)
        {
            return Err(crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2::RecoveryInvalid);
        }
        self.authority
            .compare_and_swap_execution_anchor_v2(
                StoreCompareAndSwapNisarSubsetExecutionAnchorV2Request {
                    task_id: self.task_id.clone(),
                    item_id: self.item_id.clone(),
                    anchor_kind: insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND
                        .to_owned(),
                    lineage_key_sha256: lineage_key_sha256.to_owned(),
                    expected_record_sha256: expected
                        .map(|record| record.record_sha256().to_owned()),
                    record_sha256: replacement.record_sha256().to_owned(),
                    canonical_json: replacement.canonical_json()?,
                },
                &self.control,
            )
            .map_err(|error| science_anchor_authority_error(error, &self.control))
    }
}

/// Review 2026-10-17 round 2, P1-2: only a revision conflict, a busy or
/// locked database and an unavailable coordinator are transient
/// (`Persistence`); a stopped coordinator or worker is a lifecycle stop. Every
/// other Store refusal (an unsupported proof version, a corrupt or invalid
/// row, a missing task or item, another database refusal) keeps the Store's own
/// code and is terminal. Review 2026-10-17 round 3, P2-2: a full disk, an I/O
/// error, a database file SQLite cannot open and a file-system error are local
/// storage failures that clear once disk space is freed or the disk repaired:
/// transient (`LocalStorageFailure`) with a local diagnostic, never terminal.
#[cfg(feature = "nisar-subset-production")]
pub(crate) fn science_anchor_authority_error(
    error: NisarExecutionAnchorAuthorityError,
    control: &WorkerControl,
) -> crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 {
    use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;
    match error {
        NisarExecutionAnchorAuthorityError::Store(
            StoreError::NisarSubsetExecutionAnchorInvalid
            | StoreError::NisarSubsetExecutionAnchorLineageConflict,
        ) => ScienceError::RecoveryInvalid,
        NisarExecutionAnchorAuthorityError::ExecutionStopped if control.is_cancelled() => {
            ScienceError::Cancelled
        }
        NisarExecutionAnchorAuthorityError::ExecutionStopped => ScienceError::Paused,
        NisarExecutionAnchorAuthorityError::CoordinatorUnavailable
        | NisarExecutionAnchorAuthorityError::Store(StoreError::RevisionConflict) => {
            ScienceError::Persistence
        }
        NisarExecutionAnchorAuthorityError::Store(error) if error.is_database_busy() => {
            ScienceError::Persistence
        }
        NisarExecutionAnchorAuthorityError::Store(error) => match error.local_storage_failure() {
            Some(cause) => ScienceError::LocalStorageFailure {
                store_code: error.code(),
                cause,
            },
            None => ScienceError::StoreRecordRejected {
                store_code: error.code(),
            },
        },
    }
}

#[cfg(feature = "nisar-subset-production")]
struct StoreBackedWriterRecoveryAnchorV2 {
    authority: NisarExecutionPlanFreezeAuthority,
    task_id: String,
    item_id: String,
    control: WorkerControl,
}

#[cfg(feature = "nisar-subset-production")]
impl crate::nisar_subset_writer::writer_recovery_anchor_sealed::Sealed
    for StoreBackedWriterRecoveryAnchorV2
{
}

#[cfg(feature = "nisar-subset-production")]
impl crate::nisar_subset_writer::NisarSubsetWriterRecoveryAnchorV2
    for StoreBackedWriterRecoveryAnchorV2
{
    fn load(
        &self,
        lineage_key_sha256: &str,
    ) -> Result<
        Option<crate::nisar_subset_writer::NisarSubsetWriterRecoveryAnchorRecordV2>,
        crate::nisar_subset_writer::NisarSubsetWriteError,
    > {
        let stored = self
            .authority
            .load_execution_anchor_v2(
                &self.task_id,
                &self.item_id,
                insar_store::NISAR_SUBSET_WRITER_RECOVERY_ANCHOR_V2_KIND,
                &self.control,
            )
            .map_err(|error| match error {
                NisarExecutionAnchorAuthorityError::ExecutionStopped => {
                    crate::nisar_subset_writer::NisarSubsetWriteError::Cancelled
                }
                _ => crate::nisar_subset_writer::NisarSubsetWriteError::Persistence,
            })?;
        stored
            .map(|stored| {
                let record = crate::nisar_subset_writer::NisarSubsetWriterRecoveryAnchorRecordV2::from_canonical_json(
                    &stored.canonical_json,
                )?;
                if stored.lineage_key_sha256 != lineage_key_sha256
                    || record.lineage_key_sha256() != lineage_key_sha256
                    || record.record_sha256() != stored.record_sha256
                {
                    return Err(crate::nisar_subset_writer::NisarSubsetWriteError::RecoveryInvalid);
                }
                Ok(record)
            })
            .transpose()
    }

    fn compare_and_swap(
        &self,
        lineage_key_sha256: &str,
        expected: Option<&crate::nisar_subset_writer::NisarSubsetWriterRecoveryAnchorRecordV2>,
        replacement: &crate::nisar_subset_writer::NisarSubsetWriterRecoveryAnchorRecordV2,
    ) -> Result<bool, crate::nisar_subset_writer::NisarSubsetWriteError> {
        if replacement.lineage_key_sha256() != lineage_key_sha256
            || expected.is_some_and(|record| record.lineage_key_sha256() != lineage_key_sha256)
        {
            return Err(crate::nisar_subset_writer::NisarSubsetWriteError::RecoveryInvalid);
        }
        self.authority
            .compare_and_swap_execution_anchor_v2(
                StoreCompareAndSwapNisarSubsetExecutionAnchorV2Request {
                    task_id: self.task_id.clone(),
                    item_id: self.item_id.clone(),
                    anchor_kind: insar_store::NISAR_SUBSET_WRITER_RECOVERY_ANCHOR_V2_KIND
                        .to_owned(),
                    lineage_key_sha256: lineage_key_sha256.to_owned(),
                    expected_record_sha256: expected
                        .map(|record| record.record_sha256().to_owned()),
                    record_sha256: replacement.record_sha256().to_owned(),
                    canonical_json: replacement.canonical_json()?,
                },
                &self.control,
            )
            .map_err(|error| match error {
                NisarExecutionAnchorAuthorityError::Store(
                    StoreError::NisarSubsetExecutionAnchorInvalid
                    | StoreError::NisarSubsetExecutionAnchorLineageConflict,
                ) => crate::nisar_subset_writer::NisarSubsetWriteError::RecoveryInvalid,
                NisarExecutionAnchorAuthorityError::ExecutionStopped => {
                    crate::nisar_subset_writer::NisarSubsetWriteError::Cancelled
                }
                NisarExecutionAnchorAuthorityError::Store(_)
                | NisarExecutionAnchorAuthorityError::CoordinatorUnavailable => {
                    crate::nisar_subset_writer::NisarSubsetWriteError::Persistence
                }
            })
    }
}

/// Downloader D3-2: how much local work one pre-scan call may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalScanPhase {
    /// stat, ledger and bounded format checks; no digest.
    Cheap,
    /// May compute a digest (checksum or ledger re-hash).
    Digest,
}

/// Downloader D3-2: what the local pre-scan found for one queued item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalScanVerdict {
    /// The worker decides: no local plan, nothing there, a conflict to
    /// rename, a busy destination, an asset with a validator...
    Release,
    /// A digest is needed to decide.
    NeedsDigest,
    /// Reusable now; the coordinator commits it in a batch.
    Reuse(Box<insar_store::StoreLocalReuseBatchItem>),
    /// A pause or cancellation stopped the scan.
    Stopped,
}

pub trait DownloadWorker: Send + Sync + 'static {
    /// Downloader D3-2: decides a queued item locally, without credentials,
    /// resolution, network admission, renames or Store writes. The default
    /// leaves every item to the worker.
    fn scan_local(
        &self,
        work: &DownloadWork,
        phase: LocalScanPhase,
        control: &WorkerControl,
        store: Option<&NisarExecutionPlanFreezeAuthority>,
    ) -> LocalScanVerdict {
        let _ = (work, phase, control, store);
        LocalScanVerdict::Release
    }

    /// Downloader D3-2: whether the coordinator pre-scans this worker's
    /// queued items. The default keeps every queued item claimable at once.
    fn supports_local_scan(&self) -> bool {
        false
    }

    /// Publish binding-specific local readiness to the owning application
    /// service. The default keeps existing fixture workers source-compatible;
    /// an empty result means that this worker owns no declared capability.
    fn capability_runtime_observations(&self) -> Vec<(String, insar_core::RuntimeReadinessState)> {
        Vec::new()
    }

    /// Fixed task-level telemetry sampled by the one scheduler coordinator.
    /// Fixture and non-network workers own no transfer clock by default.
    fn task_transfer_sample(&self, _task_id: &str) -> Option<TaskTransferSample> {
        None
    }

    /// Recent stall reconnect events recorded for `task_id`, used by smart concurrency throttling.
    fn task_recent_stall_count(&self, _task_id: &str) -> u32 {
        0
    }

    /// Apply a changed effective route to clients shared with running workers.
    fn set_network_policy(&self, _policy: insar_core::ProxyPolicy) {}

    /// Apply per-channel proxy policies to clients shared with running workers.
    fn set_channel_proxy_policies(&self, policies: insar_core::ChannelProxyPolicies) {
        self.set_network_policy(policies.fallback.route());
    }

    /// Execute with access to the Scheduler-owned NISAR V2 plan-freeze handshake.
    /// Existing workers remain unchanged until they explicitly enter V2 planning.
    fn execute_with_authority(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        plan_freeze: &NisarExecutionPlanFreezeAuthority,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult {
        let _ = plan_freeze;
        self.execute(work, control, progress)
    }

    /// Bounded lookahead notification for queued items waiting behind active
    /// workers (such as cold ASF Burst 202 S3 extraction pre-warming).
    fn notify_queued_lookahead(&self, _task_id: &str, _queued_work: &[DownloadWork]) {}

    /// Cancels any background lookahead activity for `task_id` on pause/cancel/shutdown.
    fn cancel_task_lookahead(&self, _task_id: &str) {}

    fn execute(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        progress: &mut dyn FnMut(DownloadItemProgress),
    ) -> DownloadItemResult;
}

/// The one durable Store lease used by a downloads-enabled desktop runtime.
/// The scheduler serializes its Store reads/writes through this mutex rather than
/// reopening a competing SQLite connection for the same runtime.
pub type SharedTaskStore = Arc<Mutex<TaskStore>>;

enum Message {
    Wake,
    NetworkPolicyChanged,
    EnterVerifying {
        task_id: String,
        item_id: String,
    },
    Progress(DownloadItemProgress),
    /// Downloader D3-2: a pre-scan job reports decisions and progress.
    LocalScanReport(Box<crate::local_scan::LocalScanReport>),
    /// Downloader D3: a worker reads local reuse facts.
    LocalReuseLoad {
        path_key: String,
        task_id: String,
        item_id: String,
        response: mpsc::SyncSender<Result<LocalReuseLoaded, LocalReuseAuthorityError>>,
    },
    /// Downloader D3: a worker records local reuse facts.
    LocalReuseRecord {
        record: Box<LocalReuseRecord>,
        response: mpsc::SyncSender<Result<(), LocalReuseAuthorityError>>,
    },
    #[cfg(feature = "nisar-subset-production")]
    NisarBudgetUpgradeProofLoad {
        task_id: String,
        item_id: String,
        response: mpsc::SyncSender<
            Result<
                Option<insar_store::StoredNisarBudgetUpgradeProofV2>,
                NisarExecutionAnchorAuthorityError,
            >,
        >,
    },
    #[cfg(feature = "nisar-subset-production")]
    NisarBudgetUpgradeContextLoad {
        task_id: String,
        item_id: String,
        response: mpsc::SyncSender<
            Result<
                insar_store::StoreNisarBudgetUpgradeContextV2,
                NisarExecutionAnchorAuthorityError,
            >,
        >,
    },
    #[cfg(feature = "nisar-subset-production")]
    NisarBudgetUpgradePrepare {
        proof: Box<insar_store::StoredNisarBudgetUpgradeProofV2>,
        next: Box<StoreCompareAndSwapNisarSubsetExecutionAnchorV2Request>,
        response: mpsc::SyncSender<Result<bool, NisarExecutionAnchorAuthorityError>>,
    },
    NisarExecutionPlanReady {
        request: Box<NisarExecutionPlanReadyV2>,
        response: mpsc::SyncSender<Result<NisarSubsetPlanV2, NisarExecutionPlanFreezeError>>,
    },
    NisarSourceSizeReady {
        request: Box<NisarSourceSizeReadyV2>,
        response: mpsc::SyncSender<Result<u64, NisarSourceSizeFreezeError>>,
    },
    #[cfg(feature = "nisar-subset-production")]
    NisarWorkspaceRebindingObserved {
        request: Box<insar_store::StoreNisarWorkspaceRebindingEventV2Request>,
        response: mpsc::SyncSender<Result<bool, NisarExecutionAnchorAuthorityError>>,
    },
    #[cfg(feature = "nisar-subset-production")]
    NisarOutputWaitObserved {
        request: Box<insar_store::StoreNisarOutputWaitEventV2Request>,
        response: mpsc::SyncSender<Result<bool, NisarExecutionAnchorAuthorityError>>,
    },
    #[cfg(feature = "nisar-subset-production")]
    NisarArchivedRecoveryLoad {
        task_id: String,
        item_id: String,
        response: mpsc::SyncSender<
            Result<
                Option<insar_store::StoredNisarArchivedRecoveryV2>,
                NisarExecutionAnchorAuthorityError,
            >,
        >,
    },
    #[cfg(feature = "nisar-subset-production")]
    NisarExecutionAnchorLoad {
        task_id: String,
        item_id: String,
        anchor_kind: String,
        response: mpsc::SyncSender<
            Result<Option<StoredNisarSubsetExecutionAnchorV2>, NisarExecutionAnchorAuthorityError>,
        >,
    },
    #[cfg(feature = "nisar-subset-production")]
    NisarExecutionAnchorCompareAndSwap {
        request: Box<StoreCompareAndSwapNisarSubsetExecutionAnchorV2Request>,
        response: mpsc::SyncSender<Result<bool, NisarExecutionAnchorAuthorityError>>,
    },
    Finished(DownloadItemResult),
    S1SafeFinished(String),
    Shutdown,
}

struct PendingCancelledFinish {
    result: DownloadItemResult,
    started_revision: u64,
    preserve: bool,
    retry_at: Instant,
    failures: u32,
    last_diagnostic: Option<Instant>,
    /// The Store holds this result, so a restart picks it up again.
    persisted: bool,
    /// Loaded from the Store at startup: its worker belonged to an earlier
    /// process and can no longer write.
    restored: bool,
}

impl PendingCancelledFinish {
    fn new(result: DownloadItemResult, started_revision: u64, preserve: bool) -> Self {
        Self {
            result,
            started_revision,
            preserve,
            retry_at: Instant::now(),
            failures: 0,
            last_diagnostic: None,
            persisted: false,
            restored: false,
        }
    }
}

/// Checks shutdown & per-task in-flight guard under a brief Store lock and
/// extracts immutable Sentinel-1 Burst -> `.SAFE` synthesis inputs so heavy
/// XML/TIFF assembly can run completely outside `store.lock()`.
fn try_prepare_s1_safe_for_task(
    store: &TaskStore,
    task_id: &str,
    stopping: &AtomicBool,
    in_flight: &Mutex<std::collections::HashSet<String>>,
) -> Option<crate::s1_burst_safe::PreparedS1BurstSafeSynthesis> {
    if stopping.load(Ordering::SeqCst) {
        return None;
    }
    {
        let guard = in_flight.lock().ok()?;
        if guard.contains(task_id) {
            return None;
        }
    }
    match crate::s1_burst_safe::prepare_s1_burst_safe_synthesis(store, task_id) {
        Ok(Some(prepared)) => {
            let mut guard = in_flight.lock().ok()?;
            if guard.insert(prepared.task_id.clone()) {
                Some(prepared)
            } else {
                None
            }
        }
        Ok(None) | Err(_) => None,
    }
}

/// Spawns a bounded background thread to run Sentinel-1 Burst -> `.SAFE`
/// synthesis completely outside `store.lock()` and off the coordinator thread.
fn spawn_s1_safe_synthesis_worker(
    store: SharedTaskStore,
    prepared: crate::s1_burst_safe::PreparedS1BurstSafeSynthesis,
    stopping: Arc<AtomicBool>,
    in_flight: Arc<Mutex<std::collections::HashSet<String>>>,
    workers: &mut HashMap<String, JoinHandle<()>>,
    sender: Sender<Message>,
) {
    let task_id = prepared.task_id.clone();
    let task_id_for_worker = task_id.clone();
    let handle = thread::spawn(move || {
        let _ = crate::s1_burst_safe::run_prepared_synthesis_off_lock(
            &store, prepared, &stopping, &in_flight,
        );
        let _ = sender.send(Message::S1SafeFinished(task_id_for_worker));
    });
    if let Some(prev) = workers.insert(task_id, handle) {
        let _ = prev.join();
    }
}

/// On scheduler startup, recovers any `Completed` task with
/// `s1_reconstruct_safe = true` that still lacks a terminal synthesis event so
/// a crash or shutdown right after the last burst item finishes never strands
/// `stitch_outcome` in `Planned`.
fn recover_pending_s1_safe_tasks(
    store: &SharedTaskStore,
    stopping: &Arc<AtomicBool>,
    in_flight: &Arc<Mutex<std::collections::HashSet<String>>>,
    workers: &mut HashMap<String, JoinHandle<()>>,
    sender: &Sender<Message>,
) {
    if stopping.load(Ordering::SeqCst) {
        return;
    }
    let prepared_batch: Vec<crate::s1_burst_safe::PreparedS1BurstSafeSynthesis> = {
        let Ok(store_guard) = store.lock() else {
            return;
        };
        let Ok(task_ids) = store_guard.list_completed_tasks_pending_s1_burst_safe_synthesis()
        else {
            return;
        };
        task_ids
            .into_iter()
            .filter_map(|task_id| {
                try_prepare_s1_safe_for_task(&store_guard, &task_id, stopping, in_flight)
            })
            .collect()
    };
    for prepared in prepared_batch {
        spawn_s1_safe_synthesis_worker(
            Arc::clone(store),
            prepared,
            Arc::clone(stopping),
            Arc::clone(in_flight),
            workers,
            sender.clone(),
        );
    }
}

/// Picks up the cancelled results an earlier run could not settle. Their
/// items stay blocked until each one is settled or given up.
fn restore_pending_cancelled_finishes(
    store: &Mutex<TaskStore>,
    pending_cancelled: &mut HashMap<(String, String), PendingCancelledFinish>,
    finish_backoff: &mut UnrecordedFinishBackoff,
) {
    let loaded = match store.lock() {
        Ok(store) => store.load_scheduler_pending_cancelled_finishes(),
        Err(_) => {
            eprintln!(
                "download cancelled finish restore skipped: the Store lock is unavailable; unsettled cancelled results from the previous run were not loaded"
            );
            return;
        }
    };
    let rows = match loaded {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!(
                "download cancelled finish restore failed: code={}; unsettled cancelled results from the previous run were not loaded",
                error.code()
            );
            return;
        }
    };
    for row in rows {
        let key = (row.result.task_id.clone(), row.result.item_id.clone());
        let mut pending =
            PendingCancelledFinish::new(row.result, row.started_revision, row.preserve_result);
        pending.persisted = true;
        pending.restored = true;
        finish_backoff.blocked.insert(key.clone());
        pending_cancelled.insert(key, pending);
    }
}

/// A Store that could not be read or written may recover; anything else is
/// a fact about the evidence that retrying will not change.
fn store_error_is_transient(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::Database(_) | StoreError::Filesystem(_) | StoreError::RevisionConflict
    )
}

struct RunningWorker {
    control: WorkerControl,
    handle: JoinHandle<()>,
    snapshot: FrozenTaskSnapshot,
    runtime_revision: u64,
}

#[cfg(test)]
pub(crate) struct NisarPlanFreezeHandlerGate {
    entered: AtomicBool,
    released: AtomicBool,
}

#[cfg(test)]
impl NisarPlanFreezeHandlerGate {
    pub(crate) fn wait_until_entered(&self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.entered.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < deadline,
                "scheduler freeze handler did not receive the queued request"
            );
            thread::yield_now();
        }
    }

    pub(crate) fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }

    fn enter_and_wait(&self) {
        self.entered.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.released.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < deadline,
                "scheduler freeze handler gate was not released"
            );
            thread::yield_now();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransferCheckpointDiagnosticStatus {
    Failed,
    Recovered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TransferCheckpointDiagnostic {
    checkpoint_id: u64,
    status: TransferCheckpointDiagnosticStatus,
    error_code: &'static str,
    terminal: bool,
    retry_count: u32,
}

trait TransferCheckpointDiagnosticSink: Send + Sync + 'static {
    fn record(&self, diagnostic: TransferCheckpointDiagnostic);
}

struct StderrTransferCheckpointDiagnosticSink;

impl TransferCheckpointDiagnosticSink for StderrTransferCheckpointDiagnosticSink {
    fn record(&self, diagnostic: TransferCheckpointDiagnostic) {
        match diagnostic.status {
            TransferCheckpointDiagnosticStatus::Failed => eprintln!(
                "download transfer checkpoint failed: checkpoint_id={} error_code={} terminal={} retry_count={}",
                diagnostic.checkpoint_id,
                diagnostic.error_code,
                diagnostic.terminal,
                diagnostic.retry_count,
            ),
            TransferCheckpointDiagnosticStatus::Recovered => eprintln!(
                "download transfer checkpoint recovered: checkpoint_id={} prior_error_code={} terminal={} retry_count={}",
                diagnostic.checkpoint_id,
                diagnostic.error_code,
                diagnostic.terminal,
                diagnostic.retry_count,
            ),
        }
    }
}

struct PendingTransferCheckpoint {
    checkpoint_id: u64,
    terminal: bool,
    retry_count: u32,
    next_retry_at: Instant,
    last_error_code: Option<&'static str>,
}

struct TransferCheckpointSampleState {
    lifetime_baseline: (u64, u64),
    last_successful_raw: Option<(u64, u64)>,
}

#[derive(Default)]
struct TransferCheckpointTracker {
    next_checkpoint_id: u64,
    pending: HashMap<String, PendingTransferCheckpoint>,
}

impl TransferCheckpointTracker {
    fn request(&mut self, task_id: &str, terminal: bool, now: Instant) {
        if let Some(pending) = self.pending.get_mut(task_id) {
            pending.terminal |= terminal;
            if pending.retry_count == 0 {
                pending.next_retry_at = now;
            }
            return;
        }
        self.next_checkpoint_id = self.next_checkpoint_id.saturating_add(1);
        self.pending.insert(
            task_id.to_owned(),
            PendingTransferCheckpoint {
                checkpoint_id: self.next_checkpoint_id,
                terminal,
                retry_count: 0,
                next_retry_at: now,
                last_error_code: None,
            },
        );
    }

    fn due_task_ids(&self, now: Instant) -> Vec<String> {
        self.pending
            .iter()
            .filter(|(_, pending)| pending.next_retry_at <= now)
            .map(|(task_id, _)| task_id.clone())
            .collect()
    }

    fn observe_result(
        &mut self,
        task_id: &str,
        result: Result<(), StoreError>,
        now: Instant,
        diagnostics: &dyn TransferCheckpointDiagnosticSink,
    ) {
        match result {
            Ok(()) => {
                let Some(recovered) = self.pending.remove(task_id) else {
                    return;
                };
                if let Some(error_code) = recovered.last_error_code {
                    diagnostics.record(TransferCheckpointDiagnostic {
                        checkpoint_id: recovered.checkpoint_id,
                        status: TransferCheckpointDiagnosticStatus::Recovered,
                        error_code,
                        terminal: recovered.terminal,
                        retry_count: recovered.retry_count,
                    });
                }
            }
            Err(error) => {
                let Some(pending) = self.pending.get_mut(task_id) else {
                    return;
                };
                let error_code = error.code();
                pending.retry_count = pending.retry_count.saturating_add(1);
                if pending.last_error_code != Some(error_code) {
                    diagnostics.record(TransferCheckpointDiagnostic {
                        checkpoint_id: pending.checkpoint_id,
                        status: TransferCheckpointDiagnosticStatus::Failed,
                        error_code,
                        terminal: pending.terminal,
                        retry_count: pending.retry_count,
                    });
                }
                pending.last_error_code = Some(error_code);
                pending.next_retry_at = now + transfer_checkpoint_retry_delay(pending.retry_count);
            }
        }
    }

    fn receive_timeout(&self, now: Instant, poll_interval: Duration) -> Duration {
        self.pending
            .values()
            .map(|pending| pending.next_retry_at.saturating_duration_since(now))
            .min()
            .map_or(poll_interval, |retry_delay| retry_delay.min(poll_interval))
    }
}

fn transfer_checkpoint_retry_delay(retry_count: u32) -> Duration {
    let exponent = retry_count.saturating_sub(1).min(8);
    let multiplier = 1_u32 << exponent;
    TRANSFER_CHECKPOINT_RETRY_INITIAL
        .saturating_mul(multiplier)
        .min(TRANSFER_CHECKPOINT_RETRY_MAX)
}

#[derive(Clone, Copy)]
struct LiveNetworkPolicy {
    policy: insar_core::ProxyPolicy,
    policies: Option<insar_core::ChannelProxyPolicies>,
    fingerprint: insar_provider::network_proxy::ProxyFingerprint,
    generation: u64,
}

/// Lightweight handle that lets `ApplicationService::shutdown_with_timeout`
/// signal the scheduler coordinator to stop even while `ApplicationService`'s
/// outer `runtime` mutex is held by a slow call.
#[derive(Clone)]
pub struct SchedulerStopToken {
    stopping: Arc<AtomicBool>,
    fast_drop: Arc<AtomicBool>,
    sender: Sender<Message>,
}

impl SchedulerStopToken {
    pub fn signal_stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = self.sender.send(Message::Shutdown);
    }

    /// Marks the scheduler for fast bounded teardown (`100ms`) inside `Drop`
    /// after an interactive shutdown timeout has already expired, and signals
    /// stop. Normal drops without this flag wait up to `2s` so healthy
    /// coordinators finish cleanly and release SQLite handles.
    pub fn signal_fast_drop(&self) {
        self.fast_drop.store(true, Ordering::SeqCst);
        self.signal_stop();
    }
}

pub struct DownloadScheduler {
    sender: Sender<Message>,
    coordinator: Option<JoinHandle<()>>,
    coordinator_stopping: Arc<AtomicBool>,
    coordinator_fast_drop: Arc<AtomicBool>,
    coordinator_done: Arc<(Mutex<bool>, Condvar)>,
    dem_limits: Arc<AtomicU64>,
    worker: Arc<dyn DownloadWorker>,
    network_policy: Arc<RwLock<Option<LiveNetworkPolicy>>>,
}

static ACTIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Whole-task admission limits, independent of each task's item concurrency.
/// Persistence belongs to ApplicationService; this is its current runtime projection.
#[derive(Clone, Copy, Debug)]
pub struct DemTaskLimits {
    max_tasks: u64,
    max_conversions: u64,
}

impl Default for DemTaskLimits {
    fn default() -> Self {
        Self {
            max_tasks: 2,
            max_conversions: 1,
        }
    }
}

impl DemTaskLimits {
    pub fn new(max_tasks: u64, max_conversions: u64) -> Option<Self> {
        ((1..=10).contains(&max_tasks) && max_conversions == 1).then_some(Self {
            max_tasks,
            max_conversions,
        })
    }

    fn packed(self) -> u64 {
        self.max_tasks | (self.max_conversions << 8)
    }
    fn load(value: &AtomicU64) -> Self {
        let value = value.load(Ordering::Acquire);
        Self {
            max_tasks: value & 0xff,
            max_conversions: value >> 8,
        }
    }
}

fn is_dem_task(task: &FrozenTaskSnapshot) -> bool {
    task.operation
        .as_ref()
        .is_some_and(|operation| operation.kind == "dem")
}

fn is_dem_conversion(task: &FrozenTaskSnapshot) -> bool {
    task.operation.as_ref().is_some_and(|operation| {
        operation.kind == "dem" && operation.approved_worker_operation != "dem_download"
    })
}

fn dem_task_has_slot(
    task: &FrozenTaskSnapshot,
    running: &HashMap<(String, String), RunningWorker>,
    limits: DemTaskLimits,
) -> bool {
    if !is_dem_task(task) {
        return true;
    }
    // Keep a slot until every worker actually exits, even if Store already says
    // paused/cancelled. Never park extra native threads merely to wait for a slot.
    let active: BTreeSet<&str> = running
        .values()
        .filter(|worker| is_dem_task(&worker.snapshot))
        .map(|worker| worker.snapshot.task_id.as_str())
        .collect();
    if active.contains(task.task_id.as_str()) {
        return true;
    }
    if active.len() >= limits.max_tasks as usize {
        return false;
    }
    !is_dem_conversion(task)
        || running
            .values()
            .filter(|worker| is_dem_conversion(&worker.snapshot))
            .map(|worker| worker.snapshot.task_id.as_str())
            .collect::<BTreeSet<_>>()
            .len()
            < limits.max_conversions as usize
}

impl DownloadScheduler {
    pub fn start(
        store_path: impl AsRef<Path>,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
    ) -> Result<Self, StoreError> {
        let store = Arc::new(Mutex::new(TaskStore::open(store_path)?));
        Ok(Self::start_with_store(store, worker, poll_interval))
    }

    /// Start against a Store connection supplied by the owning application
    /// runtime. The scheduler never opens that path itself.
    pub fn start_with_store(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
    ) -> Self {
        Self::start_with_checkpoint_diagnostics(
            store,
            worker,
            poll_interval,
            Arc::new(StderrTransferCheckpointDiagnosticSink),
        )
    }

    fn start_with_checkpoint_diagnostics(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
        diagnostics: Arc<dyn TransferCheckpointDiagnosticSink>,
    ) -> Self {
        Self::start_internal(
            store,
            worker,
            poll_interval,
            diagnostics,
            DemTaskLimits::default(),
            default_free_space_probe(),
            DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
            stderr_disk_probe_log(),
            #[cfg(test)]
            None,
            Arc::new(SystemOrbitRecheckClock),
        )
    }

    /// Start with a substituted free-space probe (tests and embedders that
    /// measure storage themselves); every other constructor uses
    /// `disk_guard::default_free_space_probe`, the operating system's view in
    /// production builds.
    pub fn start_with_store_and_free_space_probe(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
        probe: Arc<dyn FreeSpaceProbe>,
    ) -> Self {
        Self::start_with_store_free_space_probe_and_log(
            store,
            worker,
            poll_interval,
            probe,
            stderr_disk_probe_log(),
        )
    }

    /// Start with a substituted free-space probe and custom soft timeout for
    /// bounded single-flight probe tests.
    pub fn start_with_store_free_space_probe_and_timeout(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
        probe: Arc<dyn FreeSpaceProbe>,
        probe_timeout: Duration,
    ) -> Self {
        Self::start_internal(
            store,
            worker,
            poll_interval,
            Arc::new(StderrTransferCheckpointDiagnosticSink),
            DemTaskLimits::default(),
            probe,
            probe_timeout,
            stderr_disk_probe_log(),
            #[cfg(test)]
            None,
            Arc::new(SystemOrbitRecheckClock),
        )
    }

    /// `start_with_store_and_free_space_probe` with a substituted sink for the
    /// one-per-task "volume cannot be measured" diagnostic line.
    pub fn start_with_store_free_space_probe_and_log(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
        probe: Arc<dyn FreeSpaceProbe>,
        log: DiskProbeLogSink,
    ) -> Self {
        Self::start_internal(
            store,
            worker,
            poll_interval,
            Arc::new(StderrTransferCheckpointDiagnosticSink),
            DemTaskLimits::default(),
            probe,
            DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
            log,
            #[cfg(test)]
            None,
            Arc::new(SystemOrbitRecheckClock),
        )
    }

    /// Load persisted limits before the coordinator can admit recovered work.
    pub fn start_with_store_and_dem_task_limits(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
        limits: DemTaskLimits,
    ) -> Self {
        Self::start_internal(
            store,
            worker,
            poll_interval,
            Arc::new(StderrTransferCheckpointDiagnosticSink),
            limits,
            default_free_space_probe(),
            DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
            stderr_disk_probe_log(),
            #[cfg(test)]
            None,
            Arc::new(SystemOrbitRecheckClock),
        )
    }

    /// Orbit scheduled-fetch S3 (task contract 2026-11-01 §3.4): start with a
    /// substituted orbit recheck clock. Production keeps the system clock via
    /// the other constructors; tests use a controllable one so no test sleeps
    /// for a real backoff duration. The poll interval itself is unchanged.
    pub fn start_with_store_and_orbit_recheck_clock(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
        orbit_clock: Arc<dyn OrbitRecheckClock>,
    ) -> Self {
        Self::start_internal(
            store,
            worker,
            poll_interval,
            Arc::new(StderrTransferCheckpointDiagnosticSink),
            DemTaskLimits::default(),
            default_free_space_probe(),
            DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
            stderr_disk_probe_log(),
            #[cfg(test)]
            None,
            orbit_clock,
        )
    }

    /// Raising the limit wakes queued tasks; lowering drains existing work without
    /// aborting downloads or changing any immutable task/file parameters.
    pub fn update_dem_task_limits(&self, limits: DemTaskLimits) {
        self.dem_limits.store(limits.packed(), Ordering::Release);
        self.wake();
    }

    /// Apply a saved product route immediately, including to clients shared
    /// with running workers. The coordinator separately watches ambient OS/env
    /// changes while work or network-paused tasks exist.
    pub fn has_running_workers(&self) -> bool {
        ACTIVE_WORKERS.load(Ordering::Acquire) > 0
    }

    pub fn set_network_policy(&self, policy: insar_core::ProxyPolicy) {
        let fingerprint = insar_provider::network_proxy::ProxyFingerprint::for_policy(policy);
        let mut slot = self
            .network_policy
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let previous = slot.as_ref().copied();
        let generation = slot.map_or(1, |current| current.generation.saturating_add(1));
        let changed = previous.is_some_and(|current| {
            current.policy != policy
                || current.policies.is_some()
                || current.fingerprint != fingerprint
        });
        *slot = Some(LiveNetworkPolicy {
            policy,
            policies: None,
            fingerprint,
            generation,
        });
        drop(slot);
        // Startup workers are already constructed with the saved policy. Only
        // live changes rebuild clients, preserving controlled/custom resolver
        // registries installed by embedders and loopback acceptance tests.
        if changed {
            self.worker.set_network_policy(policy);
        }
        let _ = self.sender.send(Message::NetworkPolicyChanged);
    }

    pub fn set_channel_proxy_policies(&self, policies: insar_core::ChannelProxyPolicies) {
        let fingerprint =
            insar_provider::network_proxy::ProxyFingerprint::for_channel_policies(policies);
        let mut slot = self
            .network_policy
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let previous = slot.as_ref().copied();
        let generation = slot.map_or(1, |current| current.generation.saturating_add(1));
        let changed = previous.is_some_and(|current| {
            current.policies != Some(policies) || current.fingerprint != fingerprint
        });
        *slot = Some(LiveNetworkPolicy {
            policy: policies.fallback.route(),
            policies: Some(policies),
            fingerprint,
            generation,
        });
        drop(slot);
        if changed {
            self.worker.set_channel_proxy_policies(policies);
        }
        let _ = self.sender.send(Message::NetworkPolicyChanged);
    }

    #[cfg(test)]
    pub(crate) fn start_with_store_and_nisar_freeze_handler_gate_for_test(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
    ) -> (Self, Arc<NisarPlanFreezeHandlerGate>) {
        let gate = Arc::new(NisarPlanFreezeHandlerGate {
            entered: AtomicBool::new(false),
            released: AtomicBool::new(false),
        });
        let scheduler = Self::start_internal(
            store,
            worker,
            poll_interval,
            Arc::new(StderrTransferCheckpointDiagnosticSink),
            DemTaskLimits::default(),
            default_free_space_probe(),
            DEFAULT_FREE_SPACE_PROBE_TIMEOUT,
            stderr_disk_probe_log(),
            Some(Arc::clone(&gate)),
            Arc::new(SystemOrbitRecheckClock),
        );
        (scheduler, gate)
    }

    #[allow(clippy::too_many_arguments)]
    fn start_internal(
        store: SharedTaskStore,
        worker: Arc<dyn DownloadWorker>,
        poll_interval: Duration,
        diagnostics: Arc<dyn TransferCheckpointDiagnosticSink>,
        limits: DemTaskLimits,
        disk_probe: Arc<dyn FreeSpaceProbe>,
        disk_probe_timeout: Duration,
        disk_log: DiskProbeLogSink,
        #[cfg(test)] freeze_handler_gate: Option<Arc<NisarPlanFreezeHandlerGate>>,
        orbit_clock: Arc<dyn OrbitRecheckClock>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let worker_sender = sender.clone();
        let scheduler_worker = Arc::clone(&worker);
        let coordinator_stopping = Arc::new(AtomicBool::new(false));
        let worker_coordinator_stopping = Arc::clone(&coordinator_stopping);
        let coordinator_fast_drop = Arc::new(AtomicBool::new(false));
        let coordinator_done = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_coordinator_done = Arc::clone(&coordinator_done);
        let dem_limits = Arc::new(AtomicU64::new(limits.packed()));
        let coordinator_dem_limits = Arc::clone(&dem_limits);
        let network_policy = Arc::new(RwLock::new(None));
        let coordinator_network_policy = Arc::clone(&network_policy);
        let coordinator = thread::Builder::new()
            .name("insar-download-coordinator".to_string())
            .spawn(move || {
                struct CoordinatorDoneGuard(Arc<(Mutex<bool>, Condvar)>);
                impl Drop for CoordinatorDoneGuard {
                    fn drop(&mut self) {
                        let (lock, cvar) = &*self.0;
                        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        cvar.notify_all();
                    }
                }
                let _done_guard = CoordinatorDoneGuard(worker_coordinator_done);
                coordinate(
                    store,
                    worker,
                    worker_sender,
                    receiver,
                    poll_interval,
                    diagnostics,
                    orbit_clock,
                    CoordinatorControl {
                        stopping: worker_coordinator_stopping,
                        dem_limits: coordinator_dem_limits,
                        disk_probe,
                        disk_probe_timeout,
                        disk_log,
                        network_policy: coordinator_network_policy,
                        #[cfg(test)]
                        freeze_handler_gate,
                    },
                )
            })
            .expect("download coordinator thread creation must succeed");
        Self {
            sender,
            coordinator: Some(coordinator),
            coordinator_stopping,
            coordinator_fast_drop,
            coordinator_done,
            dem_limits,
            worker: scheduler_worker,
            network_policy,
        }
    }

    pub fn stop_token(&self) -> SchedulerStopToken {
        SchedulerStopToken {
            stopping: Arc::clone(&self.coordinator_stopping),
            fast_drop: Arc::clone(&self.coordinator_fast_drop),
            sender: self.sender.clone(),
        }
    }

    pub fn wake(&self) {
        let _ = self.sender.send(Message::Wake);
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    /// Signals shutdown and waits up to `timeout` for the coordinator and its
    /// workers to exit cleanly. Returns `true` if joined within `timeout`, or
    /// `false` if wedged SMB/network threads were detached after the deadline.
    pub fn shutdown_with_timeout(mut self, timeout: Duration) -> bool {
        self.stop_with_timeout(timeout)
    }

    fn stop(&mut self) {
        self.coordinator_stopping.store(true, Ordering::SeqCst);
        let _ = self.sender.send(Message::Shutdown);
        if let Some(coordinator) = self.coordinator.take() {
            let _ = coordinator.join();
        }
    }

    fn stop_with_timeout(&mut self, timeout: Duration) -> bool {
        self.coordinator_stopping.store(true, Ordering::SeqCst);
        let _ = self.sender.send(Message::Shutdown);
        let Some(coordinator) = self.coordinator.take() else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.coordinator_done;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                drop(done);
                drop(coordinator);
                eprintln!(
                    "download coordinator shutdown timed out after {}ms; detaching",
                    timeout.as_millis()
                );
                return false;
            }
            done = cvar
                .wait_timeout(done, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        drop(done);
        let _ = coordinator.join();
        true
    }
}

const DEFAULT_DROP_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const FAST_DROP_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(100);

impl Drop for DownloadScheduler {
    fn drop(&mut self) {
        // Never block indefinitely inside Drop. After an interactive shutdown
        // timeout has already expired (`signal_fast_drop`), bail out within
        // 100ms so UI-thread teardown never stalls. Normal drops wait up to 2s
        // so healthy coordinators exit cleanly and release SQLite handles.
        let timeout = if self.coordinator_fast_drop.load(Ordering::Acquire) {
            FAST_DROP_SHUTDOWN_TIMEOUT
        } else {
            DEFAULT_DROP_SHUTDOWN_TIMEOUT
        };
        let _ = self.stop_with_timeout(timeout);
    }
}

struct CoordinatorControl {
    stopping: Arc<AtomicBool>,
    dem_limits: Arc<AtomicU64>,
    disk_probe: Arc<dyn FreeSpaceProbe>,
    disk_probe_timeout: Duration,
    disk_log: DiskProbeLogSink,
    network_policy: Arc<RwLock<Option<LiveNetworkPolicy>>>,
    #[cfg(test)]
    freeze_handler_gate: Option<Arc<NisarPlanFreezeHandlerGate>>,
}

#[allow(clippy::too_many_arguments)]
fn coordinate(
    store: SharedTaskStore,
    worker: Arc<dyn DownloadWorker>,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    poll_interval: Duration,
    diagnostics: Arc<dyn TransferCheckpointDiagnosticSink>,
    orbit_clock: Arc<dyn OrbitRecheckClock>,
    control: CoordinatorControl,
) {
    let mut running: HashMap<(String, String), RunningWorker> = HashMap::new();
    let mut scans = {
        let sender = sender.clone();
        crate::local_scan::LocalScans::new(
            worker.supports_local_scan(),
            Arc::new(move |report| {
                let _ = sender.send(Message::LocalScanReport(Box::new(report)));
            }),
        )
    };
    let mut checkpoints = TransferCheckpointTracker::default();
    let mut transfer_samples = HashMap::new();
    let mut finish_backoff = UnrecordedFinishBackoff::default();
    // Item 49: end-of-batch tail-retry deferral bookkeeping (one automatic
    // tail retry per item that exhausted in-place retries with an isolated
    // remote hiccup).
    let mut tail_retries = TailRetryBookkeeping::default();
    let mut pending_cancelled: HashMap<(String, String), PendingCancelledFinish> = HashMap::new();
    restore_pending_cancelled_finishes(&store, &mut pending_cancelled, &mut finish_backoff);
    let s1_safe_in_flight: Arc<Mutex<std::collections::HashSet<String>>> =
        Arc::new(Mutex::new(std::collections::HashSet::new()));
    let mut s1_safe_workers: HashMap<String, JoinHandle<()>> = HashMap::new();
    recover_pending_s1_safe_tasks(
        &store,
        &control.stopping,
        &s1_safe_in_flight,
        &mut s1_safe_workers,
        &sender,
    );
    let mut orbit_gate = OrbitRecheckGate::default();
    let mut disk = CoordinatorDiskGuard::new_with_timeout(
        Arc::clone(&control.disk_probe),
        Arc::clone(&control.disk_log),
        control.disk_probe_timeout,
    );
    let mut last_remaining: HashMap<(String, String), Option<u64>> = HashMap::new();
    let mut live_item_rates: HashMap<(String, String), f64> = HashMap::new();
    let mut active_lookahead_tasks: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut verify_pool = VerifyPoolState::default();
    let mut last_network_check = Instant::now();
    let mut observed_network_generation = control
        .network_policy
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, |current| current.generation);
    // One startup pass discovers persisted network pauses; once neither active
    // nor network-paused work exists, fingerprint polling stops completely.
    let mut network_watch_active = true;
    let mut progress_batch = CoalescedProgressBuffer::default();
    loop {
        // §3.4: the nearest future orbit recheck folds into the existing
        // receive-timeout computation so a due check wakes the coordinator
        // without touching the poll interval constant.
        let loop_now = Instant::now();
        let orbit_wake = orbit_wake_duration(&orbit_gate, orbit_clock.now_utc_seconds());
        let timeout = orbit_wake
            .map_or_else(
                || checkpoints.receive_timeout(loop_now, poll_interval),
                |wake| {
                    checkpoints
                        .receive_timeout(loop_now, poll_interval)
                        .min(wake)
                },
            )
            .max(Duration::from_millis(1));
        let timeout = progress_batch
            .next_flush_delay(loop_now)
            .map_or(timeout, |delay| timeout.min(delay));
        let receive_timeout = pending_cancelled
            .values()
            .map(|pending| pending.retry_at.saturating_duration_since(loop_now))
            .fold(timeout, Duration::min);
        let message = receiver.recv_timeout(receive_timeout);

        disk.begin_iteration();
        let mut run_schedule = match message {
            Ok(Message::Shutdown) => {
                if !progress_batch.is_empty() {
                    if let Ok(mut store) = store.lock() {
                        let _ = reconcile_live_controls_and_prune(
                            &store,
                            &mut running,
                            Some(&mut progress_batch),
                        );
                        progress_batch.flush(&mut store);
                    }
                }
                control.stopping.store(true, Ordering::SeqCst);
                scans.shutdown();
                for (tid, _) in running.keys() {
                    worker.cancel_task_lookahead(tid);
                }
                running.values().for_each(|worker| worker.control.cancel());
                for task_id in active_lookahead_tasks.drain() {
                    worker.cancel_task_lookahead(&task_id);
                }
                for (_, worker) in running.drain() {
                    let _ = worker.handle.join();
                }
                for (_, handle) in s1_safe_workers.drain() {
                    let _ = handle.join();
                }
                return;
            }
            Ok(Message::S1SafeFinished(task_id)) => {
                if let Some(handle) = s1_safe_workers.remove(&task_id) {
                    let _ = handle.join();
                }
                false
            }
            Ok(Message::EnterVerifying { task_id, item_id }) => {
                let key = (task_id, item_id);
                if running.contains_key(&key) && !verify_pool.prestarted.contains(&key) {
                    verify_pool.verifying.insert(key.clone());
                    live_item_rates.remove(&key);
                    true
                } else {
                    false
                }
            }
            Ok(Message::Progress(progress)) => {
                let progress_key = (progress.task_id.clone(), progress.item_id.clone());
                let is_prestarted = verify_pool.prestarted.contains(&progress_key);
                // Evaluated strictly from cached free space (no blocking probe
                // on the coordinator thread); stale/missing roots are queued
                // for the bounded single-flight refresh below.
                if progress.status == insar_core::DownloadItemStatus::Active {
                    last_remaining.insert(
                        progress_key.clone(),
                        progress
                            .total_bytes
                            .map(|total| total.saturating_sub(progress.bytes_completed)),
                    );
                    if !is_prestarted && progress.bytes_per_second > 0.0 {
                        live_item_rates.insert(progress_key.clone(), progress.bytes_per_second);
                    } else {
                        live_item_rates.remove(&progress_key);
                    }
                } else {
                    live_item_rates.remove(&progress_key);
                }
                let low = disk_reason_while_writing(&mut disk, &running, &progress);
                let now = Instant::now();
                let task_id = progress.task_id.clone();
                if is_prestarted {
                    // Suppress only the SQLite progress write for unactivated
                    // queued prestarted items while preserving disk-low pauses
                    // and end-of-iteration coordinator maintenance.
                    if let Some(reason) = low {
                        if let Ok(mut store) = store.lock() {
                            if pause_unless_paused(&mut store, &task_id, &reason) {
                                let _ = reconcile_live_controls_and_prune(
                                    &store,
                                    &mut running,
                                    Some(&mut progress_batch),
                                );
                            }
                        }
                    }
                } else {
                    let flush_now = progress_batch.push(progress, now)
                        || low.is_some()
                        || progress_batch.is_due(now);
                    if flush_now {
                        if let Ok(mut store) = store.lock() {
                            progress_batch.flush(&mut store);
                            if let Some(reason) = low {
                                if pause_unless_paused(&mut store, &task_id, &reason) {
                                    let _ = reconcile_live_controls_and_prune(
                                        &store,
                                        &mut running,
                                        Some(&mut progress_batch),
                                    );
                                }
                            }
                        }
                    }
                    checkpoints.request(&task_id, false, now);
                }
                false
            }
            Ok(Message::LocalScanReport(report)) => {
                let prepared_s1_safe = if let Ok(mut store_guard) = store.lock() {
                    let released = commit_local_scan_report(&mut store_guard, &report);
                    scans.report(&report, released);
                    record_local_scan_progress(
                        &mut store_guard,
                        &report,
                        scans.scan_pending(&report.task_id),
                    );
                    match store_guard
                        .load_scheduler_control_runtime(&report.task_id)
                        .ok()
                        .flatten()
                    {
                        Some(rt) => {
                            progress_batch.prune_task_non_active_items(&rt);
                            if matches!(
                                rt.status,
                                TaskLifecycleStatus::Completed
                                    | TaskLifecycleStatus::Failed
                                    | TaskLifecycleStatus::Cancelled
                            ) {
                                worker.cancel_task_lookahead(&report.task_id);
                                active_lookahead_tasks.remove(&report.task_id);
                                if rt.status == TaskLifecycleStatus::Completed {
                                    try_prepare_s1_safe_for_task(
                                        &store_guard,
                                        &report.task_id,
                                        &control.stopping,
                                        &s1_safe_in_flight,
                                    )
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        }
                        None => {
                            progress_batch.prune_task_active(&report.task_id);
                            None
                        }
                    }
                } else {
                    None
                };
                if let Some(prepared) = prepared_s1_safe {
                    spawn_s1_safe_synthesis_worker(
                        Arc::clone(&store),
                        prepared,
                        Arc::clone(&control.stopping),
                        Arc::clone(&s1_safe_in_flight),
                        &mut s1_safe_workers,
                        sender.clone(),
                    );
                }
                true
            }
            Ok(Message::LocalReuseLoad {
                path_key,
                task_id,
                item_id,
                response,
            }) => {
                let result = store.lock().map_or_else(
                    |_| Err(LocalReuseAuthorityError::CoordinatorUnavailable),
                    |store| -> Result<LocalReuseLoaded, LocalReuseAuthorityError> {
                        Ok((
                            store.current_landed_artifact(&path_key)?,
                            store.task_item_local_reuse(&task_id, &item_id)?,
                        ))
                    },
                );
                let _ = response.send(result);
                false
            }
            Ok(Message::LocalReuseRecord { record, response }) => {
                let result = store.lock().map_or_else(
                    |_| Err(LocalReuseAuthorityError::CoordinatorUnavailable),
                    |mut store| apply_local_reuse_record(&mut store, &record),
                );
                let _ = response.send(result);
                false
            }
            Ok(Message::NisarExecutionPlanReady { request, response }) => {
                #[cfg(test)]
                if let Some(gate) = control.freeze_handler_gate.as_ref() {
                    gate.enter_and_wait();
                }
                let result = match store.lock() {
                    Ok(mut store) => {
                        let result =
                            freeze_nisar_execution_plan_v2(&mut store, *request, &verify_pool);
                        let _ = reconcile_live_controls(&store, &mut running);
                        result
                    }
                    Err(_) => Err(NisarExecutionPlanFreezeError::CoordinatorUnavailable),
                };
                let _ = response.send(result);
                false
            }
            Ok(Message::NisarSourceSizeReady { request, response }) => {
                let result = match store.lock() {
                    Ok(mut store) => {
                        let result =
                            freeze_nisar_source_size_v2(&mut store, *request, &verify_pool);
                        let _ = reconcile_live_controls(&store, &mut running);
                        result
                    }
                    Err(_) => Err(NisarSourceSizeFreezeError::CoordinatorUnavailable),
                };
                let _ = response.send(result);
                false
            }
            #[cfg(feature = "nisar-subset-production")]
            Ok(Message::NisarWorkspaceRebindingObserved { request, response }) => {
                let result = store.lock().map_or_else(
                    |_| Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable),
                    |mut store| {
                        store
                            .record_nisar_workspace_rebinding_event_v2(&request)
                            .map_err(Into::into)
                    },
                );
                let _ = response.send(result);
                false
            }
            #[cfg(feature = "nisar-subset-production")]
            Ok(Message::NisarOutputWaitObserved { request, response }) => {
                let result = store.lock().map_or_else(
                    |_| Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable),
                    |mut store| {
                        store
                            .record_nisar_output_wait_event_v2(&request)
                            .map_err(Into::into)
                    },
                );
                let _ = response.send(result);
                false
            }
            #[cfg(feature = "nisar-subset-production")]
            Ok(Message::NisarArchivedRecoveryLoad {
                task_id,
                item_id,
                response,
            }) => {
                let result = store.lock().map_or_else(
                    |_| Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable),
                    |store| {
                        store
                            .load_nisar_archived_recovery_v2(&task_id, &item_id)
                            .map_err(Into::into)
                    },
                );
                let _ = response.send(result);
                false
            }
            #[cfg(feature = "nisar-subset-production")]
            Ok(Message::NisarExecutionAnchorLoad {
                task_id,
                item_id,
                anchor_kind,
                response,
            }) => {
                let result = store.lock().map_or_else(
                    |_| Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable),
                    |store| {
                        store
                            .load_nisar_subset_execution_anchor_v2(&task_id, &item_id, &anchor_kind)
                            .map_err(Into::into)
                    },
                );
                let _ = response.send(result);
                false
            }
            #[cfg(feature = "nisar-subset-production")]
            Ok(Message::NisarExecutionAnchorCompareAndSwap { request, response }) => {
                let result = store.lock().map_or_else(
                    |_| Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable),
                    |mut store| {
                        store
                            .compare_and_swap_nisar_subset_execution_anchor_v2(&request)
                            .map_err(Into::into)
                    },
                );
                let _ = response.send(result);
                false
            }
            #[cfg(feature = "nisar-subset-production")]
            Ok(Message::NisarBudgetUpgradeProofLoad {
                task_id,
                item_id,
                response,
            }) => {
                let result = store.lock().map_or_else(
                    |_| Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable),
                    |store| {
                        store
                            .load_nisar_budget_upgrade_proof_v2(&task_id, &item_id)
                            .map_err(Into::into)
                    },
                );
                let _ = response.send(result);
                false
            }
            #[cfg(feature = "nisar-subset-production")]
            Ok(Message::NisarBudgetUpgradeContextLoad {
                task_id,
                item_id,
                response,
            }) => {
                let result = store.lock().map_or_else(
                    |_| Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable),
                    |store| {
                        store
                            .load_nisar_budget_upgrade_context_v2(&task_id, &item_id)
                            .map_err(Into::into)
                    },
                );
                let _ = response.send(result);
                false
            }
            #[cfg(feature = "nisar-subset-production")]
            Ok(Message::NisarBudgetUpgradePrepare {
                proof,
                next,
                response,
            }) => {
                let result = store.lock().map_or_else(
                    |_| Err(NisarExecutionAnchorAuthorityError::CoordinatorUnavailable),
                    |mut store| {
                        store
                            .prepare_nisar_budget_upgrade_v2(&proof, &next)
                            .map_err(Into::into)
                    },
                );
                let _ = response.send(result);
                false
            }
            Ok(Message::Finished(result)) => {
                let finished_key = (result.task_id.clone(), result.item_id.clone());
                verify_pool.verifying.remove(&finished_key);
                progress_batch.remove_item(&result.task_id, &result.item_id);
                last_remaining.remove(&finished_key);
                live_item_rates.remove(&finished_key);
                if verify_pool.prestarted.contains(&finished_key) {
                    let worker_snapshot = running.remove(&finished_key).map(|worker| {
                        let _ = worker.handle.join();
                        worker.snapshot
                    });
                    if matches!(
                        result.outcome,
                        DownloadOutcome::Cancelled | DownloadOutcome::Interrupted
                    ) {
                        verify_pool.prestarted.remove(&finished_key);
                        verify_pool.deferred_finishes.remove(&finished_key);
                        verify_pool.replayed_snapshots.remove(&finished_key);
                    } else {
                        verify_pool.deferred_finishes.insert(
                            finished_key,
                            DeferredPrestartedFinish {
                                result,
                                snapshot: worker_snapshot,
                            },
                        );
                    }
                    true
                } else {
                    let aborted_for_pause = verify_pool.aborted_for_pause.remove(&finished_key);
                    let replayed_snapshot = verify_pool.replayed_snapshots.remove(&finished_key);
                    verify_pool.pending_replays.remove(&finished_key);
                    let finished_worker = running
                        .remove(&(result.task_id.clone(), result.item_id.clone()))
                        .map(|worker| {
                            let _ = worker.handle.join();
                            // Read after join, including when the worker panicked.
                            let preserve = worker
                                .control
                                .preserve_prior_result_during_budget_migration
                                .load(Ordering::SeqCst);
                            (
                                worker.snapshot,
                                preserve,
                                worker.control,
                                worker.runtime_revision,
                            )
                        });
                    if aborted_for_pause
                        && matches!(
                            result.outcome,
                            DownloadOutcome::Cancelled | DownloadOutcome::Interrupted
                        )
                    {
                        // Prestarted worker was internally aborted for PauseTask /
                        // PauseItems; never persist CancelItems or block retry.
                        true
                    } else {
                        let preserve = finished_worker
                            .as_ref()
                            .is_some_and(|(_, preserve, _, _)| *preserve);
                        let finished_control = finished_worker
                            .as_ref()
                            .map(|(_, _, control, _)| control.clone());
                        let finished_revision = finished_worker
                            .as_ref()
                            .map(|(_, _, _, revision)| *revision);
                        let cached_snapshot = finished_worker
                            .map(|(snapshot, _, _, _)| snapshot)
                            .or(replayed_snapshot);
                        let (scheduled_directly, prepared_s1_safe) = if result.outcome
                            == DownloadOutcome::Cancelled
                        {
                            if let Some(started_revision) = finished_revision {
                                let key = (result.task_id.clone(), result.item_id.clone());
                                finish_backoff.blocked.insert(key.clone());
                                pending_cancelled.insert(
                                    key,
                                    PendingCancelledFinish::new(
                                        result.clone(),
                                        started_revision,
                                        preserve,
                                    ),
                                );
                            } else {
                                // The worker bookkeeping vanished unexpectedly. Do not
                                // infer a generation or allow this key to be respawned.
                                finish_backoff
                                    .blocked
                                    .insert((result.task_id.clone(), result.item_id.clone()));
                            }
                            (false, None)
                        } else if let Ok(mut store) = store.lock() {
                            // Orbit scheduled-fetch S3 (§3.4): an ORB002 finish is a
                            // "not published yet" verdict, not a failure. When the
                            // source's auto-fetch preference is on, the item is
                            // requeued with a persisted recheck row in one pass; with
                            // auto-fetch off it keeps today's failure behavior. ORB003
                            // and every other code use the existing paths below.
                            if result.outcome == DownloadOutcome::Failed
                                && result.failure.as_ref().is_some_and(|f| f.code == "ORB002")
                                && cached_snapshot.as_ref().is_some_and(|snapshot| {
                                    snapshot.layout
                                        == insar_core::DownloadLayout::SentinelOrbitAuxPoeorb
                                        || snapshot.provider_id == "sentinel1.orbit"
                                })
                                && store
                                    .load_companion_preferences(
                                        cached_snapshot
                                            .as_ref()
                                            .expect("snapshot checked above")
                                            .provider_id
                                            .as_str(),
                                    )
                                    .map(|preferences| preferences.auto_fetch_orbit)
                                    .unwrap_or(true)
                                && finish_orbit_recheck(
                                    &mut store,
                                    &result,
                                    &mut orbit_gate,
                                    orbit_clock.now_utc_seconds(),
                                    &mut finish_backoff,
                                )
                            {
                                checkpoints.request(&result.task_id, true, Instant::now());
                                let _ = sender.send(Message::Wake);
                                (false, None)
                            } else {
                                let updated_runtime = if preserve {
                                    let runtime = finish_budget_migration(
                                        &mut store,
                                        &result,
                                        finished_control.as_ref(),
                                    );
                                    if result.outcome == DownloadOutcome::Failed {
                                        finish_backoff.observe(
                                            (result.task_id.clone(), result.item_id.clone()),
                                            runtime.is_some(),
                                            Instant::now(),
                                        );
                                    }
                                    runtime
                                } else {
                                    // Item 49: an isolated remote hiccup (timeout /
                                    // stream_interrupted) whose item still owns its
                                    // one end-of-batch tail retry is deferred to the
                                    // batch tail — healthy siblings keep flowing and
                                    // the item's .part checkpoint survives — instead
                                    // of pausing the whole task mid-batch.
                                    let has_live_sibling_throughput =
                                        running.keys().any(|(tid, iid)| {
                                            tid == &result.task_id
                                                && iid != &result.item_id
                                                && live_item_rates
                                                    .get(&(tid.clone(), iid.clone()))
                                                    .copied()
                                                    .unwrap_or(0.0)
                                                    > 0.0
                                        });
                                    let tail_deferred = defer_tail_retry_for_hiccup_with_siblings(
                                        &mut store,
                                        &result,
                                        &mut tail_retries,
                                        has_live_sibling_throughput,
                                    );
                                    let key = (result.task_id.clone(), result.item_id.clone());
                                    if let Some(requeued) = tail_deferred {
                                        // The item is re-enqueued (pending) or kept
                                        // queued (exhausted); the re-enqueued runtime
                                        // re-enters scheduling so healthy siblings keep
                                        // flowing and the batch tail settles it.
                                        finish_backoff.observe(key, true, Instant::now());
                                        Some(requeued)
                                    } else {
                                        // Keep the transient item Active under a task hold.
                                        // It resumes from .part without becoming terminal.
                                        let mut network_paused = false;
                                        if let Some(cause) = transient_network_pause_cause(&result)
                                        {
                                            let existing =
                                                store.load_network_paused_tasks().ok().and_then(
                                                    |mut tasks| tasks.remove(&result.task_id),
                                                );
                                            if existing.is_some() {
                                                network_paused = store
                                                    .append_network_pause_item(
                                                        &result.task_id,
                                                        &result.item_id,
                                                    )
                                                    .is_ok();
                                            } else if let Ok(Some(runtime)) = store
                                                .load_scheduler_control_runtime(&result.task_id)
                                            {
                                                if !runtime.task_paused {
                                                    let request = StoreUpdateTaskRequest {
                                                        task_id: result.task_id.clone(),
                                                        expected_revision: runtime.revision,
                                                        command: StoreTaskCommand {
                                                            kind: TaskStateCommandKind::PauseTask,
                                                            item_ids: vec![],
                                                        },
                                                        event_id: event_id(
                                                            &result.task_id,
                                                            &format!(
                                                                "network-pause-{}",
                                                                result.item_id
                                                            ),
                                                        ),
                                                        occurred_at: result.finished_at.clone(),
                                                    };
                                                    let fingerprint = control
                                            .network_policy
                                            .read()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .as_ref()
                                            .map_or_else(
                                                || insar_provider::network_proxy::ProxyFingerprint::for_policy(insar_core::ProxyPolicy::System).token(),
                                                |current| match current.policies {
                                                    Some(policies) => insar_provider::network_proxy::ProxyFingerprint::for_channel_policies(policies).token(),
                                                    None => insar_provider::network_proxy::ProxyFingerprint::for_policy(current.policy).token(),
                                                },
                                            );
                                                    if store
                                                        .pause_task_for_network(
                                                            &request,
                                                            cause,
                                                            &result.item_id,
                                                            &runtime.active_item_ids,
                                                            fingerprint,
                                                        )
                                                        .is_ok()
                                                    {
                                                        network_paused = true;
                                                        network_watch_active = true;
                                                        // A failure settling into the network
                                                        // pause carries its tail-retry note
                                                        // on the pause event; persist_result
                                                        // would delete download_progress.
                                                        if result.failure.as_ref().is_some_and(
                                                            |failure| {
                                                                failure.reason_zh.contains(
                                                                    TAIL_RETRY_EXHAUSTED_MARKER,
                                                                )
                                                            },
                                                        ) {
                                                            let _ = store
                                                                .append_network_pause_diagnostic(
                                                                    &result.task_id,
                                                                    TAIL_RETRY_EXHAUSTED_MARKER,
                                                                );
                                                        }
                                                        worker
                                                            .cancel_task_lookahead(&result.task_id);
                                                        let _ = reconcile_live_controls(
                                                            &store,
                                                            &mut running,
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        if !network_paused {
                                            persist_result(&mut store, &result);
                                        }
                                        let runtime = if network_paused {
                                            store
                                                .load_scheduler_control_runtime(&result.task_id)
                                                .ok()
                                                .flatten()
                                        } else {
                                            finish_runtime(&mut store, &result)
                                        };
                                        if result.outcome != DownloadOutcome::Interrupted {
                                            let recorded = runtime.is_some()
                                                || !finished_item_still_active(&store, &result);
                                            finish_backoff.observe(
                                                (result.task_id.clone(), result.item_id.clone()),
                                                recorded,
                                                Instant::now(),
                                            );
                                        }
                                        runtime
                                    }
                                };
                                tail_retries.remove_if_terminal(&store, &result);
                                if let Some(updated_runtime) = updated_runtime {
                                    if matches!(
                                        updated_runtime.status,
                                        TaskLifecycleStatus::Completed
                                            | TaskLifecycleStatus::Failed
                                            | TaskLifecycleStatus::Cancelled
                                    ) {
                                        worker.cancel_task_lookahead(&result.task_id);
                                        active_lookahead_tasks.remove(&result.task_id);
                                    }
                                    let prepared = if updated_runtime.status
                                        == TaskLifecycleStatus::Completed
                                    {
                                        try_prepare_s1_safe_for_task(
                                            &store,
                                            &result.task_id,
                                            &control.stopping,
                                            &s1_safe_in_flight,
                                        )
                                    } else {
                                        None
                                    };
                                    let scheduled = if let Some(updated_task) =
                                        stored_task_for_updated_runtime(
                                            &store,
                                            cached_snapshot,
                                            updated_runtime,
                                        ) {
                                        let other_bhoonidhi_active =
                                            if is_bhoonidhi_task_snapshot(&updated_task.snapshot) {
                                                count_other_active_bhoonidhi_items(
                                                    &store,
                                                    &updated_task.snapshot.task_id,
                                                )
                                            } else {
                                                0
                                            };
                                        schedule_stored_task(
                                            &mut store,
                                            updated_task,
                                            &worker,
                                            &sender,
                                            &control.stopping,
                                            &mut running,
                                            DemTaskLimits::load(&control.dem_limits),
                                            &finish_backoff,
                                            &mut scans,
                                            &mut disk,
                                            &orbit_gate,
                                            orbit_clock.now_utc_seconds(),
                                            &mut tail_retries,
                                            &mut verify_pool,
                                            other_bhoonidhi_active,
                                        );
                                        sync_burst_lookahead_for_tasks(
                                            &store,
                                            worker.as_ref(),
                                            &mut active_lookahead_tasks,
                                        );
                                        true
                                    } else {
                                        false
                                    };
                                    (scheduled, prepared)
                                } else {
                                    if store
                                        .load_scheduler_control_runtime(&result.task_id)
                                        .ok()
                                        .flatten()
                                        .is_none_or(|rt| {
                                            matches!(
                                                rt.status,
                                                TaskLifecycleStatus::Completed
                                                    | TaskLifecycleStatus::Failed
                                                    | TaskLifecycleStatus::Cancelled
                                            )
                                        })
                                    {
                                        worker.cancel_task_lookahead(&result.task_id);
                                        active_lookahead_tasks.remove(&result.task_id);
                                    }
                                    (false, None)
                                }
                            }
                        } else {
                            (false, None)
                        };
                        if let Some(prepared) = prepared_s1_safe {
                            spawn_s1_safe_synthesis_worker(
                                Arc::clone(&store),
                                prepared,
                                Arc::clone(&control.stopping),
                                Arc::clone(&s1_safe_in_flight),
                                &mut s1_safe_workers,
                                sender.clone(),
                            );
                        }
                        checkpoints.request(&result.task_id, true, Instant::now());
                        !scheduled_directly
                    }
                }
            }
            Ok(Message::Wake) => true,
            Ok(Message::NetworkPolicyChanged) => {
                network_watch_active = true;
                true
            }
            Err(RecvTimeoutError::Timeout) => true,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Volumes a scheduling pass or progress sample asked about are measured
        // here on a bounded single-flight probe thread outside the Store lock,
        // and that pass is repeated.
        let disk_refreshed = disk.refresh_wanted_until(&control.stopping);
        if disk_refreshed {
            run_schedule = true;
        }
        if let Ok(mut store) = store.lock() {
            if !progress_batch.is_empty() && (run_schedule || progress_batch.is_due(Instant::now()))
            {
                let _ = reconcile_live_controls_and_prune(
                    &store,
                    &mut running,
                    Some(&mut progress_batch),
                );
                progress_batch.flush(&mut store);
            }
            if disk_refreshed && !running.is_empty() {
                let eval_now = Instant::now();
                let mut low_tasks: Vec<(String, TaskPauseReason)> = Vec::new();
                for ((task_id, item_id), worker) in &running {
                    let remaining = last_remaining
                        .get(&(task_id.clone(), item_id.clone()))
                        .copied()
                        .flatten();
                    if let Some(reason) = disk.evaluate_cached_for_active(
                        &worker.snapshot.output_root,
                        remaining,
                        eval_now,
                    ) {
                        low_tasks.push((task_id.clone(), reason));
                    }
                }
                let mut paused_any = false;
                for (task_id, reason) in low_tasks {
                    paused_any |= pause_unless_paused(&mut store, &task_id, &reason);
                }
                if paused_any {
                    let _ = reconcile_live_controls_and_prune(
                        &store,
                        &mut running,
                        Some(&mut progress_batch),
                    );
                }
            }
            let now = Instant::now();
            if !running.is_empty() {
                network_watch_active = true;
            }
            if network_watch_active
                && now.duration_since(last_network_check) >= Duration::from_secs(4)
            {
                let paused = store.load_network_paused_tasks().unwrap_or_default();
                network_watch_active = !running.is_empty() || !paused.is_empty();
                let current = control
                    .network_policy
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .copied();
                if let Some(current) = current {
                    let fingerprint = match current.policies {
                        Some(policies) => {
                            insar_provider::network_proxy::ProxyFingerprint::for_channel_policies(
                                policies,
                            )
                        }
                        None => insar_provider::network_proxy::ProxyFingerprint::for_policy(
                            current.policy,
                        ),
                    };
                    let route_changed = fingerprint != current.fingerprint
                        || current.generation != observed_network_generation;
                    let mut eligible_pauses = HashMap::new();
                    for (task_id, pause) in paused {
                        if pause.resume_count >= 3 {
                            let _ = store.mark_network_resume_exhausted(&task_id);
                            continue;
                        }
                        if network_resume_in_cooldown(&pause, &timestamp_now())
                            || pause.fingerprint == fingerprint.token()
                        {
                            continue;
                        }
                        eligible_pauses.insert(task_id, pause);
                    }
                    let paused_route_changed = !eligible_pauses.is_empty();
                    if route_changed {
                        match current.policies {
                            Some(policies) => worker.set_channel_proxy_policies(policies),
                            None => worker.set_network_policy(current.policy),
                        }
                        if let Some(slot) = control
                            .network_policy
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_mut()
                        {
                            slot.fingerprint = fingerprint;
                        }
                        observed_network_generation = current.generation;
                    }
                    if route_changed || paused_route_changed {
                        for (task_id, network_pause) in eligible_pauses {
                            resume_network_paused_task(
                                &mut store,
                                &task_id,
                                &network_pause,
                                fingerprint.token(),
                            );
                        }
                        run_schedule = true;
                    }
                }
                last_network_check = now;
            }
            if retry_pending_cancelled_finishes_with_lookahead(
                &mut store,
                Some((worker.as_ref(), &mut active_lookahead_tasks)),
                &mut pending_cancelled,
                &mut finish_backoff,
                now,
            ) {
                run_schedule = true;
            }
            let task_ids = running
                .keys()
                .map(|(task_id, _)| task_id.clone())
                .collect::<BTreeSet<_>>();
            for task_id in task_ids {
                checkpoints.request(&task_id, false, Instant::now());
            }
            let checkpoint_now = Instant::now();
            for task_id in checkpoints.due_task_ids(checkpoint_now) {
                let result = checkpoint_task_transfer_activity(
                    &mut store,
                    worker.as_ref(),
                    &task_id,
                    &mut transfer_samples,
                );
                checkpoints.observe_result(&task_id, result, checkpoint_now, diagnostics.as_ref());
            }
            // Orbit scheduled-fetch S3 (§3.4): the gate view is refreshed once
            // per scheduling pass, alongside the scheduler tasks — never one
            // table query per tick. Waiting rows whose item left the
            // schedulable set (item cancel, whole-task cancel, archive) are
            // cleared here; a due row is claimed exactly once by the pass.
            orbit_gate.refresh(&store);
            reconcile_orbit_recheck_cancellations(&mut store, &orbit_gate);
            // Progress changes bytes, not available concurrency. Re-scanning every
            // task after each persisted progress sample can backlog Finished messages
            // under active transfers. Wake/Finished/idle ticks remain the scheduling
            // authority for claiming new work.
            if run_schedule {
                network_watch_active = true;
                schedule(
                    &mut store,
                    &worker,
                    &sender,
                    &control.stopping,
                    &mut running,
                    DemTaskLimits::load(&control.dem_limits),
                    &finish_backoff,
                    &mut scans,
                    &mut disk,
                    &orbit_gate,
                    orbit_clock.now_utc_seconds(),
                    &mut tail_retries,
                    &mut verify_pool,
                );
                sync_burst_lookahead_for_tasks(
                    &store,
                    worker.as_ref(),
                    &mut active_lookahead_tasks,
                );
            }
        }
        if disk.has_wanted() {
            let _ = sender.send(Message::Wake);
        }
    }
}

#[cfg(test)]
fn retry_pending_cancelled_finishes(
    store: &mut TaskStore,
    pending_cancelled: &mut HashMap<(String, String), PendingCancelledFinish>,
    finish_backoff: &mut UnrecordedFinishBackoff,
    now: Instant,
) -> bool {
    retry_pending_cancelled_finishes_with_lookahead(
        store,
        None,
        pending_cancelled,
        finish_backoff,
        now,
    )
}

fn retry_pending_cancelled_finishes_with_lookahead(
    store: &mut TaskStore,
    mut lookahead: Option<(&dyn DownloadWorker, &mut std::collections::HashSet<String>)>,
    pending_cancelled: &mut HashMap<(String, String), PendingCancelledFinish>,
    finish_backoff: &mut UnrecordedFinishBackoff,
    now: Instant,
) -> bool {
    let mut run_schedule = false;
    let ready = pending_cancelled
        .iter()
        .filter(|(_, pending)| pending.retry_at <= now)
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    for key in ready {
        let Some(pending) = pending_cancelled.get_mut(&key) else {
            continue;
        };
        let outcome = match store.load_scheduler_control_runtime(&pending.result.task_id) {
            Ok(runtime) => store.finish_scheduler_cancelled_result_with_legacy_policy(
                &pending.result,
                pending.started_revision,
                runtime.as_ref().map_or(0, |runtime| runtime.revision),
                &event_id(&pending.result.task_id, &pending.result.item_id),
                pending.preserve,
            ),
            Err(error) => match store.confirm_scheduler_task_tombstone(&pending.result.task_id) {
                Ok(true) => Ok(SchedulerCancelledFinish::Tombstoned),
                _ => Err(error),
            },
        };
        match outcome {
            Ok(SchedulerCancelledFinish::Retried(_)) => {
                pending_cancelled.remove(&key);
                finish_backoff.blocked.remove(&key);
                finish_backoff.observe(key, true, now);
                run_schedule = true;
            }
            Ok(SchedulerCancelledFinish::Settled(runtime)) => {
                if runtime.is_none_or(|rt| {
                    matches!(
                        rt.status,
                        TaskLifecycleStatus::Completed
                            | TaskLifecycleStatus::Failed
                            | TaskLifecycleStatus::Cancelled
                    )
                }) {
                    if let Some((worker, active_tasks)) = lookahead.as_mut() {
                        worker.cancel_task_lookahead(&key.0);
                        active_tasks.remove(&key.0);
                    }
                }
                pending_cancelled.remove(&key);
                finish_backoff.blocked.remove(&key);
                finish_backoff.observe(key, true, now);
                run_schedule = true;
            }
            Ok(SchedulerCancelledFinish::Tombstoned) => {
                // The settle transaction clears the row, but a tombstone found
                // after a failed runtime read did not run it.
                if pending.persisted
                    && store
                        .forget_scheduler_pending_cancelled_finish(&key.0, &key.1)
                        .is_err()
                {
                    pending.retry_at = now + UnrecordedFinishBackoff::delay(pending.failures);
                    pending.failures = pending.failures.saturating_add(1);
                    continue;
                }
                if let Some((worker, active_tasks)) = lookahead.as_mut() {
                    worker.cancel_task_lookahead(&key.0);
                    active_tasks.remove(&key.0);
                }
                pending_cancelled.remove(&key);
                finish_backoff.blocked.remove(&key);
                finish_backoff.observe(key, true, now);
                run_schedule = true;
            }
            // A previous process left this result, and its evidence cannot
            // settle it. That worker is gone and can no longer write, so the
            // item is released to run as a new generation instead of staying
            // blocked across every restart. The old result is not recorded.
            Err(error)
                if pending.restored
                    && !store_error_is_transient(&error)
                    && store
                        .forget_scheduler_pending_cancelled_finish(&key.0, &key.1)
                        .is_ok() =>
            {
                eprintln!(
                    "download cancelled finish released after restart: task_id={} item_id={} code={}; the earlier run's cancelled result could not be settled and was not recorded",
                    key.0,
                    key.1,
                    error.code(),
                );
                pending_cancelled.remove(&key);
                finish_backoff.blocked.remove(&key);
                run_schedule = true;
            }
            Err(error) => {
                if !pending.persisted {
                    pending.persisted = store
                        .record_scheduler_pending_cancelled_finish(
                            &SchedulerPendingCancelledFinish {
                                result: pending.result.clone(),
                                started_revision: pending.started_revision,
                                preserve_result: pending.preserve,
                            },
                        )
                        .is_ok();
                }
                let next = now + UnrecordedFinishBackoff::delay(pending.failures);
                let failures = pending.failures.saturating_add(1);
                pending.retry_at = next;
                pending.failures = failures;
                if pending
                    .last_diagnostic
                    .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(60))
                {
                    eprintln!(
                        "download cancelled finish pending: task_id={} item_id={} code={} retry_count={} kept_across_restart={}; evidence may need repair",
                        key.0,
                        key.1,
                        error.code(),
                        failures,
                        pending.persisted,
                    );
                    pending.last_diagnostic = Some(now);
                }
            }
        }
    }
    run_schedule
}

/// Orbit scheduled-fetch S3 (§3.4): settle one ORB002 "not published yet"
/// finish. Returns true when the item was requeued with an updated schedule
/// row; false keeps the existing failure handling (auto-fetch off, or a
/// Store refusal whose ordinary backoff path is the right answer).
///
/// One pass under the Store lock:
/// - the schedule row is upserted with `attempt + 1`, the first check at
///   `max(now, acquisition + 20 d)` and later checks backed off 12 h → 24 h
///   → 48 h → 96 h → 7 d cap from the check that just finished;
/// - when the next check would pass the `acquisition + 60 d` deadline, the
///   item instead fails terminally as ORB003 and the row is exhausted;
/// - the item is put back to queued with the user-facing `RetryItems`
///   transition, so pause/cancel/restart semantics stay untouched;
/// - the key is explicitly removed from `finish_backoff` (§3.1: the most
///   easily missed spot — a key left blocked there would never be
///   dispatched again, deadline or not).
fn finish_orbit_recheck(
    store: &mut TaskStore,
    result: &DownloadItemResult,
    orbit_gate: &mut OrbitRecheckGate,
    now: u64,
    finish_backoff: &mut UnrecordedFinishBackoff,
) -> bool {
    let key = (result.task_id.clone(), result.item_id.clone());
    let previous = orbit_gate.entries.get(&key).cloned();
    let acquisition_at = previous
        .as_ref()
        .map(|entry| entry.acquisition_at.clone())
        .or_else(|| {
            store
                .load_scheduler_task(&result.task_id)
                .ok()
                .flatten()
                .and_then(|stored| {
                    stored
                        .snapshot
                        .candidates
                        .into_iter()
                        .find(|item| item.item_id == result.item_id)
                        .and_then(|item| item.acquisition_datetime)
                })
        });
    let Some(acquisition_at) = acquisition_at else {
        eprintln!(
            "orbit recheck finish without a scene acquisition time: task_id={} item_id={}; keeping the failure path",
            result.task_id, result.item_id
        );
        return false;
    };
    let acquisition = parse_utc_seconds(&acquisition_at);
    let deadline = acquisition.map(|seconds| seconds + ORBIT_RECHECK_DEADLINE);
    if acquisition.is_none() || deadline.is_none() {
        eprintln!(
            "orbit recheck acquisition timestamp is not a whole-second UTC value: task_id={} item_id={}; keeping the failure path",
            result.task_id, result.item_id
        );
        return false;
    }
    let acquisition = acquisition.unwrap_or_default();
    let deadline = deadline.unwrap_or_default();
    let attempt = previous.as_ref().map_or(1, |entry| entry.attempt + 1);
    let updated_at = format_utc_seconds(now);
    // A recheck whose next interval would pass the deadline fails as ORB003
    // instead: the wait is over, only a manual retry can revive the item.
    let next_check_at = previous
        .as_ref()
        .map(|_| now.saturating_add(orbit_recheck_backoff(attempt)))
        .unwrap_or_else(|| now.max(acquisition + ORBIT_RECHECK_FIRST_DELAY));
    if next_check_at > deadline {
        let orb003 = DownloadItemResult {
            task_id: result.task_id.clone(),
            item_id: result.item_id.clone(),
            outcome: DownloadOutcome::Failed,
            destination: result.destination.clone(),
            bytes_written: 0,
            attempt_count: result.attempt_count,
            failure: Some(DownloadFailure {
                code: "ORB003".to_owned(),
                reason_zh: "精密轨道等待已超上限，请手动补下（等待发布已超过 60 天）".to_owned(),
                retryable: true,
            }),
            finished_at: updated_at.clone(),
        };
        let exhausted = insar_store::StoreOrbitRecheckRequest {
            task_id: result.task_id.clone(),
            item_id: result.item_id.clone(),
            scene_id: previous
                .as_ref()
                .map(|entry| entry.scene_id.clone())
                .unwrap_or_else(|| result.item_id.clone()),
            orbit_type: "POEORB".to_owned(),
            acquisition_at: acquisition_at.clone(),
            attempt,
            next_check_at: format_utc_seconds(next_check_at),
            deadline_at: format_utc_seconds(deadline),
            state: insar_store::StoreOrbitRecheckState::Exhausted,
            last_error_code: Some("ORB003".to_owned()),
            updated_at: updated_at.clone(),
        };
        if persist_result_and_orbit_recheck(store, &orb003, Some(&exhausted))
            .and_then(|runtime| {
                apply_command_with_revision(
                    store,
                    &runtime,
                    TaskStateCommandKind::MarkFailed,
                    &exhausted,
                    "orbit-exhausted",
                    &updated_at,
                )
            })
            .is_some()
        {
            orbit_gate.refresh(store);
            finish_backoff.observe(key, true, Instant::now());
            return true;
        }
        return false;
    }
    let request = insar_store::StoreOrbitRecheckRequest {
        task_id: result.task_id.clone(),
        item_id: result.item_id.clone(),
        scene_id: previous
            .as_ref()
            .map(|entry| entry.scene_id.clone())
            .unwrap_or_else(|| result.item_id.clone()),
        orbit_type: "POEORB".to_owned(),
        acquisition_at: acquisition_at.clone(),
        attempt,
        next_check_at: format_utc_seconds(next_check_at),
        deadline_at: format_utc_seconds(deadline),
        state: insar_store::StoreOrbitRecheckState::Waiting,
        last_error_code: Some("ORB002".to_owned()),
        updated_at: updated_at.clone(),
    };
    // The ORB002 diagnostic itself is recorded as the item's current result
    // row (§2.2: overwritten by the later success). The item is still Active
    // at finish time, so the requeue is the same pair of transitions a
    // user-facing retry uses: MarkFailed (Active → Failed, with the ORB002
    // row visible in between), then RetryItems (Failed → Queued).
    let requeued = persist_result_and_orbit_recheck(store, result, Some(&request))
        .and_then(|runtime| {
            apply_command_with_revision(
                store,
                &runtime,
                TaskStateCommandKind::MarkFailed,
                &request,
                "orbit-recheck-failed",
                &updated_at,
            )
        })
        .and_then(|runtime| {
            apply_command_with_revision(
                store,
                &runtime,
                TaskStateCommandKind::RetryItems,
                &request,
                "orbit-recheck-requeue",
                &updated_at,
            )
        })
        .is_some();
    if requeued {
        orbit_gate.refresh(store);
        finish_backoff.blocked.remove(&key);
        finish_backoff.observe(key, true, Instant::now());
    }
    requeued
}

/// Persist the item result and upsert one schedule row, then return the
/// current runtime revision (an immediate re-read keeps the requeue honest
/// against a concurrent transition).
fn persist_result_and_orbit_recheck(
    store: &mut TaskStore,
    result: &DownloadItemResult,
    recheck: Option<&insar_store::StoreOrbitRecheckRequest>,
) -> Option<TaskRuntimeSnapshot> {
    persist_result(store, result);
    if let Some(recheck) = recheck {
        if let Err(error) = store.upsert_orbit_recheck(recheck) {
            eprintln!(
                "orbit recheck schedule write failed: task_id={} item_id={} code={}",
                result.task_id,
                result.item_id,
                error.code()
            );
            return None;
        }
    }
    store
        .load_scheduler_control_runtime(&result.task_id)
        .ok()
        .flatten()
}

/// Apply one runtime command against the revision just read, retrying once
/// on a lost revision race (a concurrent pause or cancellation wins and is
/// respected). Returns the runtime after the applied command.
fn apply_runtime_command_with_retry(
    store: &mut TaskStore,
    task_id: &str,
    item_id: &str,
    runtime: &TaskRuntimeSnapshot,
    kind: TaskStateCommandKind,
    label: &str,
    occurred_at: &str,
) -> Option<TaskRuntimeSnapshot> {
    let mut request = StoreUpdateTaskRequest {
        task_id: task_id.to_owned(),
        expected_revision: runtime.revision,
        command: StoreTaskCommand {
            kind,
            item_ids: vec![item_id.to_owned()],
        },
        event_id: event_id(task_id, &format!("{item_id}:{label}")),
        occurred_at: occurred_at.to_owned(),
    };
    let mut attempts = 0;
    loop {
        match store.update_task(&request) {
            Ok(_) => {
                return store.load_scheduler_control_runtime(task_id).ok().flatten();
            }
            Err(StoreError::RevisionConflict) if attempts == 0 => {
                // A concurrent transition advanced the revision; re-read and
                // retry once so the Store applies the current state.
                attempts += 1;
                let runtime = store
                    .load_scheduler_control_runtime(task_id)
                    .ok()
                    .flatten()?;
                request.expected_revision = runtime.revision;
            }
            Err(_) => return None,
        }
    }
}

/// Orbit scheduled-fetch S3 (§3.4) wrapper over the shared retry applier.
fn apply_command_with_revision(
    store: &mut TaskStore,
    runtime: &TaskRuntimeSnapshot,
    kind: TaskStateCommandKind,
    recheck: &insar_store::StoreOrbitRecheckRequest,
    label: &str,
    occurred_at: &str,
) -> Option<TaskRuntimeSnapshot> {
    apply_runtime_command_with_retry(
        store,
        &recheck.task_id,
        &recheck.item_id,
        runtime,
        kind,
        label,
        occurred_at,
    )
}

/// Item 49: re-enqueue an item that just exhausted its in-place retries with
/// an isolated remote hiccup, so its ONE end-of-batch tail retry runs after
/// every healthy sibling has finished instead of pausing the whole task
/// mid-batch. The failure is recorded truthfully first, then the same
/// Active → Failed → Queued pair a user-facing retry uses requeues the item
/// Item 49: atomically re-enqueue an active item as queued for its single
/// end-of-batch tail retry — or, for an item whose retry just failed, keep it
/// queued awaiting terminal settlement. One Store transaction (no terminal
/// result row, no timeline events, `download_progress` untouched); a
/// concurrent user pause refuses the deferral instead of forcing it.
fn requeue_for_tail_retry(
    store: &mut TaskStore,
    result: &DownloadItemResult,
) -> Option<TaskRuntimeSnapshot> {
    store
        .defer_scheduler_item_for_tail_retry(&result.task_id, &result.item_id, &result.finished_at)
        .ok()?;
    store
        .load_scheduler_control_runtime(&result.task_id)
        .ok()
        .flatten()
}

/// The task's latest explicit user retry/cancel event sequence, if any. A
/// user retry/cancel starts a fresh retry generation: tail-retry entries
/// predating it must be cleared even when the cancel + retry happened
/// entirely between two reconcile ticks (a snapshot-only membership check
/// would never see the intermediate cancelled state).
fn latest_user_retry_sequence(store: &TaskStore, task_id: &str) -> Option<u64> {
    store
        .latest_user_retry_event_sequence(task_id)
        .ok()
        .flatten()
}

/// Item 49 deferral decision for one finished item. Returns the re-enqueued
/// runtime when the item is deferred for its single end-of-batch tail retry
/// (a fresh hiccup), or kept queued for terminal settlement (a spent retry);
/// None otherwise, and the caller keeps the existing PR #45 network-pause /
/// failed path.
const BURST_LOOKAHEAD_WINDOW: usize = 6;

fn is_burst_primary_snapshot_item(item: &insar_core::SnapshotItem) -> bool {
    let is_burst = item
        .execution_policy
        .as_ref()
        .is_some_and(|p| p.policy_id == "asf.sentinel-1.burst.asset.v1")
        || item
            .payload
            .get("burst_asset")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    let is_primary = item
        .asset_access
        .as_ref()
        .is_some_and(|a| a.role == insar_core::AssetRole::Primary)
        || item
            .payload
            .get("asset_role")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|r| r == "primary");
    is_burst && is_primary
}

fn sync_burst_lookahead_for_tasks(
    store: &TaskStore,
    worker: &dyn DownloadWorker,
    active_lookahead_tasks: &mut std::collections::HashSet<String>,
) {
    let Ok(tasks) = store.load_scheduler_tasks() else {
        return;
    };
    let mut still_running_with_queue: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    for stored in tasks {
        let task_id = stored.snapshot.task_id.clone();
        if stored.runtime.task_paused
            || stored.runtime.status != insar_core::TaskLifecycleStatus::Running
        {
            worker.cancel_task_lookahead(&task_id);
            active_lookahead_tasks.remove(&task_id);
            continue;
        }
        if stored.runtime.active_item_ids.is_empty() || stored.runtime.queued_item_ids.is_empty() {
            continue;
        }
        let by_id: HashMap<&str, &insar_core::SnapshotItem> = stored
            .snapshot
            .candidates
            .iter()
            .map(|c| (c.item_id.as_str(), c))
            .collect();
        let mut lookahead = Vec::with_capacity(BURST_LOOKAHEAD_WINDOW);
        for item_id in &stored.runtime.queued_item_ids {
            if let Some(item) = by_id.get(item_id.as_str()) {
                if is_burst_primary_snapshot_item(item) {
                    lookahead.push(DownloadWork {
                        task: stored.snapshot.clone(),
                        item: (*item).clone(),
                    });
                    if lookahead.len() >= BURST_LOOKAHEAD_WINDOW {
                        break;
                    }
                }
            }
        }
        if !lookahead.is_empty() {
            still_running_with_queue.insert(task_id.clone());
            active_lookahead_tasks.insert(task_id.clone());
            worker.notify_queued_lookahead(&task_id, &lookahead);
        }
    }
    let stale_tasks: Vec<String> = active_lookahead_tasks
        .iter()
        .filter(|task_id| !still_running_with_queue.contains(*task_id))
        .cloned()
        .collect();
    for stale_task_id in stale_tasks {
        worker.cancel_task_lookahead(&stale_task_id);
        active_lookahead_tasks.remove(&stale_task_id);
    }
}

#[allow(dead_code)]
fn defer_tail_retry_for_hiccup(
    store: &mut TaskStore,
    result: &DownloadItemResult,
    tail_retries: &mut TailRetryBookkeeping,
) -> Option<TaskRuntimeSnapshot> {
    defer_tail_retry_for_hiccup_with_siblings(store, result, tail_retries, false)
}

fn defer_tail_retry_for_hiccup_with_siblings(
    store: &mut TaskStore,
    result: &DownloadItemResult,
    tail_retries: &mut TailRetryBookkeeping,
    has_live_sibling_throughput: bool,
) -> Option<TaskRuntimeSnapshot> {
    let key = (result.task_id.clone(), result.item_id.clone());
    match tail_retries.state_of(&key) {
        Some(TailRetryState::Dispatched) => {
            // This finish completes the item's one tail-retry attempt.
            if result.outcome == DownloadOutcome::Failed {
                // The one automatic retry is spent: stamp the honest
                // diagnostic, move the entry to exhausted and keep the item
                // queued. It settles terminally at the batch tail — once
                // every sibling (including sibling tail retries) finished.
                let mut settle_result = result.clone();
                if let Some(failure) = settle_result.failure.as_mut() {
                    stamp_tail_retry_exhausted(&mut failure.reason_zh);
                }
                tail_retries.mark_exhausted(&key, settle_result);
                requeue_for_tail_retry(store, result)
            } else if result.outcome == DownloadOutcome::Interrupted {
                // A cooperative pause during the retry never burns the retry.
                tail_retries.revert_to_pending(&key);
                None
            } else {
                // The tail retry succeeded; the entry is done.
                tail_retries.remove(&key);
                None
            }
        }
        _ => {
            // A fresh hiccup: defer only when no user pause/cancel/terminal
            // transition is in force.
            if isolated_remote_hiccup_cause(result).is_none() {
                let isolated_connect_with_live_siblings = has_live_sibling_throughput
                    && transient_network_pause_cause(result) == Some("connect");
                if !isolated_connect_with_live_siblings {
                    return None;
                }
            }
            let Ok(Some(runtime)) = store.load_scheduler_control_runtime(&result.task_id) else {
                return None;
            };
            if runtime.task_paused
                || runtime
                    .paused_item_ids
                    .iter()
                    .any(|item| item == &result.item_id)
                || matches!(
                    runtime.status,
                    TaskLifecycleStatus::Failed
                        | TaskLifecycleStatus::Cancelled
                        | TaskLifecycleStatus::Completed
                )
            {
                return None;
            }
            let requeued = requeue_for_tail_retry(store, result)?;
            // Record the retry generation this deferral belongs to: any later
            // explicit user retry/cancel starts a fresh generation and clears
            // this entry in reconcile.
            let user_action_seq = latest_user_retry_sequence(store, &result.task_id);
            tail_retries.defer(key, user_action_seq);
            Some(requeued)
        }
    }
}

/// Item 49 settle gate: any active or claimable batch work at all — including
/// sibling tail retries still running or awaiting their one retry — must
/// finish before an exhausted item settles.
fn tail_batch_work_remains(
    runtime: &TaskRuntimeSnapshot,
    task_id: &str,
    tail_retries: &TailRetryBookkeeping,
    orbit_gate: &OrbitRecheckGate,
    finish_backoff: &UnrecordedFinishBackoff,
    orbit_now: u64,
) -> bool {
    if !runtime.active_item_ids.is_empty() {
        return true;
    }
    runtime.queued_item_ids.iter().any(|item_id| {
        if orbit_gate.holds(task_id, item_id, orbit_now)
            || finish_backoff
                .blocked
                .contains(&(task_id.to_owned(), item_id.clone()))
        {
            return false;
        }
        match tail_retries.state_of(&(task_id.to_owned(), (*item_id).clone())) {
            // A sibling retry still awaits its turn; ordinary queued work
            // obviously keeps the batch open.
            Some(TailRetryState::Pending) | None => true,
            // An exhausted item settles at the tail; a dispatched one is
            // active and covered above.
            _ => false,
        }
    })
}

/// Item 49 claim gate: healthy sibling work ahead of the deferred tail
/// retries. Active healthy items (an item already running ITS tail retry is
/// not new work — claiming a sibling retry alongside it uses free slots) and
/// ordinary queued items keep the batch open; queued items held by the orbit
/// recheck gate or the finish backoff are not batch work; a pending tail
/// retry is the deferred set itself and never blocks a sibling retry.
fn tail_sibling_work_remains(
    runtime: &TaskRuntimeSnapshot,
    task_id: &str,
    tail_retries: &TailRetryBookkeeping,
    orbit_gate: &OrbitRecheckGate,
    finish_backoff: &UnrecordedFinishBackoff,
    orbit_now: u64,
) -> bool {
    if runtime
        .active_item_ids
        .iter()
        .any(|item_id| !tail_retries.is_dispatched(&(task_id.to_owned(), item_id.clone())))
    {
        return true;
    }
    runtime.queued_item_ids.iter().any(|item_id| {
        if orbit_gate.holds(task_id, item_id, orbit_now)
            || finish_backoff
                .blocked
                .contains(&(task_id.to_owned(), item_id.clone()))
        {
            return false;
        }
        !matches!(
            tail_retries.state_of(&(task_id.to_owned(), (*item_id).clone())),
            Some(TailRetryState::Pending) | Some(TailRetryState::Exhausted)
        )
    })
}

/// Item 49: settle exhausted tail-retry items once no sibling batch work
/// remains — sibling tail retries all ran to completion first. An exhausted
/// item can never succeed on its own again (its one automatic retry is
/// spent), so it settles terminally with the honest diagnostic instead of a
/// network pause that could only re-dispatch it.
fn settle_exhausted_tail_retries(
    store: &mut TaskStore,
    task: &FrozenTaskSnapshot,
    runtime: &TaskRuntimeSnapshot,
    tail_retries: &mut TailRetryBookkeeping,
    orbit_gate: &OrbitRecheckGate,
    finish_backoff: &UnrecordedFinishBackoff,
    orbit_now: u64,
) -> bool {
    if runtime.task_paused {
        // A user hold always wins; the entries survive for later.
        return false;
    }
    let exhausted: Vec<String> = runtime
        .queued_item_ids
        .iter()
        .filter(|item_id| tail_retries.is_exhausted(&(task.task_id.clone(), (*item_id).clone())))
        .cloned()
        .collect();
    if exhausted.is_empty() {
        return false;
    }
    if tail_batch_work_remains(
        runtime,
        &task.task_id,
        tail_retries,
        orbit_gate,
        finish_backoff,
        orbit_now,
    ) {
        return false;
    }
    let mut settled = false;
    for item_id in exhausted {
        let key = (task.task_id.clone(), item_id.clone());
        // Peek (never pop): the entry is dropped only once the settlement
        // transition commits, so a transient SQLite busy error retries the
        // settlement next tick instead of stranding the task in Exhausted.
        let Some(settle_result) = tail_retries.peek_settle_result(&key) else {
            continue;
        };
        let Ok(Some(current)) = store.load_scheduler_control_runtime(&task.task_id) else {
            continue;
        };
        if let Some(_updated) = apply_runtime_command_with_retry(
            store,
            &task.task_id,
            &item_id,
            &current,
            TaskStateCommandKind::MarkFailed,
            "tail-retry-settle",
            &timestamp_now(),
        ) {
            // Truthful terminal record: the failure row carries the
            // tail-retry-exhausted note. Only now, with the transition
            // committed, is the entry dropped.
            persist_result(store, &settle_result);
            tail_retries.remove(&key);
            settled = true;
        }
    }
    settled
}

/// Waiting rows whose item is no longer in the schedulable, queued state are
/// terminal for this engine: clear them (TASK-REG-012). `RetryItems` and
/// `ReacquireItems` move items back to queued, so their rows survive and keep
/// gating. A task that left the scheduler set entirely (cancel/archive) has
/// its remaining rows removed in one call.
fn reconcile_orbit_recheck_cancellations(store: &mut TaskStore, orbit_gate: &OrbitRecheckGate) {
    let mut item_clears: Vec<(String, String)> = Vec::new();
    let mut task_clears: Vec<String> = Vec::new();
    for entry in orbit_gate.entries.values() {
        if !entry.waiting {
            continue;
        }
        match store.load_scheduler_task(&entry.task_id) {
            Ok(Some(stored)) => {
                // A pause (task-level keeps items queued; item-level moves
                // them to paused) is a scheduling hold, not a cancellation,
                // and an active in-flight recheck still owns its row until its
                // finish updates or clears it: the row survives so a later
                // resume or finish keeps the attempt and backoff instead of
                // resetting to attempt 1. Only an item that left the
                // active/schedulable sets entirely (cancelled, terminal, task
                // removed) clears it.
                if !stored.runtime.queued_item_ids.contains(&entry.item_id)
                    && !stored.runtime.paused_item_ids.contains(&entry.item_id)
                    && !stored.runtime.active_item_ids.contains(&entry.item_id)
                {
                    item_clears.push((entry.task_id.clone(), entry.item_id.clone()));
                }
            }
            Ok(None) => task_clears.push(entry.task_id.clone()),
            Err(_) => {}
        }
    }
    for (task_id, item_id) in item_clears {
        if let Err(error) = store.clear_orbit_recheck(&task_id, &item_id) {
            eprintln!(
                "orbit recheck clear failed: task_id={} item_id={} code={}",
                task_id,
                item_id,
                error.code()
            );
        }
    }
    for task_id in task_clears {
        if let Err(error) = store.cancel_orbit_rechecks_for_task(&task_id) {
            eprintln!(
                "orbit recheck task clear failed: task_id={} code={}",
                task_id,
                error.code()
            );
        }
    }
}

fn is_legacy_nisar_subset_v1_item(task: &FrozenTaskSnapshot, item_id: &str) -> bool {
    task.candidates
        .iter()
        .find(|item| item.item_id == item_id)
        .and_then(|item| item.metadata.get("delivery_kind"))
        .and_then(serde_json::Value::as_str)
        == Some("remote_derived_subset")
}

fn is_active_or_prestarted_item_for_nisar_freeze(
    runtime: &TaskRuntimeSnapshot,
    verify_pool: &VerifyPoolState,
    task_id: &str,
    item_id: &str,
) -> bool {
    if runtime.status != insar_core::TaskLifecycleStatus::Running
        || runtime.task_paused
        || !runtime.selected_item_ids.iter().any(|id| id == item_id)
    {
        return false;
    }
    if runtime.active_item_ids.iter().any(|id| id == item_id) {
        return true;
    }
    verify_pool
        .prestarted
        .contains(&(task_id.to_owned(), item_id.to_owned()))
        && runtime.queued_item_ids.iter().any(|id| id == item_id)
        && !runtime.paused_item_ids.iter().any(|id| id == item_id)
        && !runtime.cancelled_item_ids.iter().any(|id| id == item_id)
        && !runtime.completed_item_ids.iter().any(|id| id == item_id)
        && !runtime.failed_item_ids.iter().any(|id| id == item_id)
        && !runtime.skipped_item_ids.iter().any(|id| id == item_id)
}

fn freeze_nisar_source_size_v2(
    store: &mut TaskStore,
    request: NisarSourceSizeReadyV2,
    verify_pool: &VerifyPoolState,
) -> Result<u64, NisarSourceSizeFreezeError> {
    let current = store
        .load_scheduler_task(&request.task_id)?
        .ok_or(StoreError::NotFound)?;
    if !is_active_or_prestarted_item_for_nisar_freeze(
        &current.runtime,
        verify_pool,
        &request.task_id,
        &request.item_id,
    ) {
        return Err(StoreError::NisarSubsetSourceSizeStateInvalid.into());
    }
    store.freeze_nisar_subset_source_size_v2(&StoreFreezeNisarSubsetSourceSizeV2Request {
        task_id: request.task_id.clone(),
        item_id: request.item_id.clone(),
        provider_id: request.provider_id,
        collection_id: request.collection_id,
        provider_product_id: request.provider_product_id,
        provider_product_key: request.provider_product_key,
        asset_key: request.asset_key,
        stable_asset_key: request.stable_asset_key,
        prepared_intent_sha256: request.prepared_intent_sha256,
        expected_revision: current.runtime.revision,
        occurred_at: timestamp_now(),
        expected_size_bytes: request.expected_size_bytes,
    })?;
    let reloaded = store
        .load_scheduler_task(&request.task_id)?
        .ok_or(StoreError::NotFound)?;
    if !is_active_or_prestarted_item_for_nisar_freeze(
        &reloaded.runtime,
        verify_pool,
        &request.task_id,
        &request.item_id,
    ) {
        return Err(StoreError::NisarSubsetSourceSizeStateInvalid.into());
    }
    reloaded
        .snapshot
        .candidates
        .iter()
        .find(|item| item.item_id == request.item_id)
        .and_then(|item| item.asset_access.as_ref())
        .and_then(|access| access.expected_size_bytes)
        .filter(|size| *size == request.expected_size_bytes)
        .ok_or(StoreError::NisarSubsetSourceSizeIdentityMismatch.into())
}

fn freeze_nisar_execution_plan_v2(
    store: &mut TaskStore,
    request: NisarExecutionPlanReadyV2,
    verify_pool: &VerifyPoolState,
) -> Result<NisarSubsetPlanV2, NisarExecutionPlanFreezeError> {
    let current = store
        .load_scheduler_task(&request.task_id)?
        .ok_or(StoreError::NotFound)?;
    if !is_active_or_prestarted_item_for_nisar_freeze(
        &current.runtime,
        verify_pool,
        &request.task_id,
        &request.item_id,
    ) {
        return Err(StoreError::NisarSubsetExecutionPlanAttachStateInvalid.into());
    }
    let current_item = current
        .snapshot
        .candidates
        .iter()
        .find(|item| item.item_id == request.item_id)
        .ok_or(StoreError::NisarSubsetPreparedIntentIdentityMismatch)?;
    let intent = parse_nisar_subset_prepared_intent_v2_envelope(&current_item.metadata)?
        .ok_or(StoreError::NisarSubsetPreparedIntentMissing)?;
    if intent.canonical_intent_sha256 != request.prepared_intent_sha256
        || request.proposed_plan.prepared_intent_sha256 != request.prepared_intent_sha256
    {
        return Err(StoreError::NisarSubsetExecutionPlanIntentMismatch.into());
    }

    store.attach_nisar_subset_execution_plan_v2(&StoreAttachNisarSubsetExecutionPlanV2Request {
        task_id: request.task_id.clone(),
        item_id: request.item_id.clone(),
        prepared_intent_sha256: request.prepared_intent_sha256.clone(),
        expected_revision: current.runtime.revision,
        occurred_at: timestamp_now(),
        plan: request.proposed_plan.clone(),
    })?;

    let reloaded = store
        .load_scheduler_task(&request.task_id)?
        .ok_or(StoreError::NotFound)?;
    if !is_active_or_prestarted_item_for_nisar_freeze(
        &reloaded.runtime,
        verify_pool,
        &request.task_id,
        &request.item_id,
    ) {
        return Err(StoreError::NisarSubsetExecutionPlanAttachStateInvalid.into());
    }
    let frozen_item = reloaded
        .snapshot
        .candidates
        .iter()
        .find(|item| item.item_id == request.item_id)
        .ok_or(StoreError::NisarSubsetPreparedIntentIdentityMismatch)?;
    let frozen = parse_nisar_subset_plan_v2_envelope(&frozen_item.metadata)?
        .ok_or(StoreError::NisarSubsetExecutionPlanInvalid)?;
    let plan = frozen.plan()?;
    if frozen.prepared_intent_sha256 != request.prepared_intent_sha256
        || frozen.canonical_semantic_plan_digest
            != request.proposed_plan.canonical_semantic_plan_digest
    {
        return Err(StoreError::NisarSubsetExecutionPlanAlreadyFrozenConflict.into());
    }
    Ok(plan)
}

struct DeferredPrestartedFinish {
    result: DownloadItemResult,
    snapshot: Option<FrozenTaskSnapshot>,
}

#[derive(Default)]
struct VerifyPoolState {
    /// Active items that finished network transfer and entered disk verification/merge/hash/promote.
    verifying: std::collections::HashSet<(String, String)>,
    /// Queued items whose network transfer was started early using a slot freed by `verifying`.
    prestarted: std::collections::HashSet<(String, String)>,
    /// Prestarted workers internally cancelled/paused due to `PauseTask` or `PauseItems`,
    /// so their exit must NOT be persisted as user `CancelItems`.
    aborted_for_pause: std::collections::HashSet<(String, String)>,
    /// Deferred `Message::Finished` replays currently in flight in the coordinator channel;
    /// fenced against active-item recovery spawns until dequeued by `Message::Finished`.
    pending_replays: std::collections::HashSet<(String, String)>,
    /// Completed results for `prestarted` items that finished before SQLite promotion,
    /// retaining their worker task snapshot so ORB002 orbit recheck survives replay.
    deferred_finishes: HashMap<(String, String), DeferredPrestartedFinish>,
    /// Snapshots handed off from `deferred_finishes` when replaying `Message::Finished`.
    replayed_snapshots: HashMap<(String, String), FrozenTaskSnapshot>,
}

impl VerifyPoolState {
    fn retain_tasks(
        &mut self,
        active_task_ids: &std::collections::HashSet<String>,
        running: &HashMap<(String, String), RunningWorker>,
    ) {
        self.verifying
            .retain(|(task_id, _)| active_task_ids.contains(task_id));
        let orphaned: Vec<(String, String)> = self
            .prestarted
            .iter()
            .filter(|(task_id, _)| !active_task_ids.contains(task_id))
            .cloned()
            .collect();
        for key in orphaned {
            if let Some(worker) = running.get(&key) {
                worker.control.cancel();
            }
            self.prestarted.remove(&key);
            self.deferred_finishes.remove(&key);
            self.replayed_snapshots.remove(&key);
        }
        self.aborted_for_pause
            .retain(|(task_id, _)| active_task_ids.contains(task_id));
        self.pending_replays
            .retain(|(task_id, _)| active_task_ids.contains(task_id));
        self.deferred_finishes
            .retain(|(task_id, _), _| active_task_ids.contains(task_id));
        self.replayed_snapshots
            .retain(|(task_id, _), _| active_task_ids.contains(task_id));
    }

    fn cancel_task_prestarted(
        &mut self,
        task_id: &str,
        running: &HashMap<(String, String), RunningWorker>,
    ) {
        let keys: Vec<(String, String)> = self
            .prestarted
            .iter()
            .filter(|(tid, _)| tid == task_id)
            .cloned()
            .collect();
        for key in keys {
            if let Some(worker) = running.get(&key) {
                self.aborted_for_pause.insert(key.clone());
                worker.control.cancel();
            }
            self.prestarted.remove(&key);
            self.deferred_finishes.remove(&key);
            self.replayed_snapshots.remove(&key);
        }
    }

    /// Reconciles single-item PauseItems / CancelItems / terminal transitions
    /// so prestarted entries no longer in `queued_item_ids` release their
    /// `prestart_budget` immediately and never replay stale deferred results on retry.
    fn reconcile_task_runtime(
        &mut self,
        task_id: &str,
        runtime: &TaskRuntimeSnapshot,
        running: &HashMap<(String, String), RunningWorker>,
    ) {
        self.aborted_for_pause.retain(|(tid, item_id)| {
            tid != task_id || !runtime.cancelled_item_ids.contains(item_id)
        });
        let stale_prestarted: Vec<(String, String)> = self
            .prestarted
            .iter()
            .filter(|(tid, item_id)| tid == task_id && !runtime.queued_item_ids.contains(item_id))
            .cloned()
            .collect();
        for key in stale_prestarted {
            self.prestarted.remove(&key);
            self.deferred_finishes.remove(&key);
            self.replayed_snapshots.remove(&key);
            if let Some(worker) = running.get(&key) {
                if runtime.cancelled_item_ids.contains(&key.1) {
                    worker.control.cancel();
                } else if runtime.paused_item_ids.contains(&key.1) {
                    self.aborted_for_pause.insert(key.clone());
                    worker.control.set_paused(true);
                } else if !runtime.active_item_ids.contains(&key.1) {
                    worker.control.cancel();
                }
            }
        }
        self.deferred_finishes.retain(|(tid, item_id), _| {
            tid != task_id || runtime.queued_item_ids.contains(item_id)
        });
    }

    fn verifying_count_in_task(&self, task_id: &str, active_item_ids: &[String]) -> usize {
        active_item_ids
            .iter()
            .filter(|item_id| {
                self.verifying
                    .contains(&(task_id.to_owned(), (*item_id).clone()))
            })
            .count()
    }

    fn prestarted_in_task(&self, task_id: &str) -> Vec<String> {
        let mut items: Vec<String> = self
            .prestarted
            .iter()
            .filter(|(tid, _)| tid == task_id)
            .map(|(_, item_id)| item_id.clone())
            .collect();
        items.sort();
        items
    }
}

thread_local! {
    static VERIFY_PHASE_NOTIFIER: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Signals the scheduler coordinator that the current worker thread's item has
/// completed its network transfer and entered the synchronous disk verify /
/// merge / hash / promote tail phase.
pub(crate) fn notify_current_item_verifying() {
    VERIFY_PHASE_NOTIFIER.with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut() {
            if let Some(notify) = guard.as_mut() {
                notify();
            }
        }
    });
}

#[cfg(test)]
pub(crate) fn with_verify_phase_notifier_for_test<R>(
    notifier: impl FnMut() + 'static,
    body: impl FnOnce() -> R,
) -> R {
    let previous = VERIFY_PHASE_NOTIFIER.with(|slot| slot.borrow_mut().replace(Box::new(notifier)));
    let result = body();
    VERIFY_PHASE_NOTIFIER.with(|slot| {
        *slot.borrow_mut() = previous;
    });
    result
}

#[allow(clippy::too_many_arguments)]
fn schedule(
    store: &mut TaskStore,
    worker: &Arc<dyn DownloadWorker>,
    sender: &Sender<Message>,
    coordinator_stopping: &Arc<AtomicBool>,
    running: &mut HashMap<(String, String), RunningWorker>,
    dem_limits: DemTaskLimits,
    finish_backoff: &UnrecordedFinishBackoff,
    scans: &mut crate::local_scan::LocalScans,
    disk: &mut CoordinatorDiskGuard,
    orbit_gate: &OrbitRecheckGate,
    orbit_now: u64,
    tail_retries: &mut TailRetryBookkeeping,
    verify_pool: &mut VerifyPoolState,
) {
    if reconcile_live_controls(store, running).is_err() {
        return;
    }
    let stored = match store.load_scheduler_tasks() {
        Ok(stored) => stored,
        Err(error) => {
            log_scheduler_error("load_scheduler_tasks", None, error.code());
            return;
        }
    };
    let active_task_ids: std::collections::HashSet<String> = stored
        .iter()
        .map(|task| task.runtime.task_id.clone())
        .collect();
    scans.retain(&active_task_ids);
    verify_pool.retain_tasks(&active_task_ids, running);
    // Item 49: drop tail-retry entries whose task left the schedulable set or
    // whose item settled or was user-held; a user retry starts clean.
    tail_retries.reconcile(store, &stored);
    // Cross-task Bhoonidhi serialization gate: count active items across ALL
    // Bhoonidhi tasks so two separate S-Band tasks never run concurrent HDF5
    // Range discovery streams against APISIX.
    let mut bhoonidhi_active_total: usize = stored
        .iter()
        .filter(|t| is_bhoonidhi_task_snapshot(&t.snapshot))
        .map(|t| t.runtime.active_item_ids.len())
        .sum();
    for stored_task in stored {
        let task_is_bhoonidhi = is_bhoonidhi_task_snapshot(&stored_task.snapshot);
        let other_bhoonidhi_active = if task_is_bhoonidhi {
            bhoonidhi_active_total.saturating_sub(stored_task.runtime.active_item_ids.len())
        } else {
            0
        };
        let newly_activated = schedule_stored_task(
            store,
            stored_task,
            worker,
            sender,
            coordinator_stopping,
            running,
            dem_limits,
            finish_backoff,
            scans,
            disk,
            orbit_gate,
            orbit_now,
            tail_retries,
            verify_pool,
            other_bhoonidhi_active,
        );
        if task_is_bhoonidhi {
            bhoonidhi_active_total = bhoonidhi_active_total.saturating_add(newly_activated);
        }
    }
}

/// Downloader D3-2: commits the reusable items of a scan report (one Store
/// batch). Returns the items released to their workers: the report's
/// releases, plus reusable items whose batch the Store refused (their
/// workers' gates decide them instead).
fn commit_local_scan_report(
    store: &mut TaskStore,
    report: &crate::local_scan::LocalScanReport,
) -> Vec<String> {
    let mut released = report.released.clone();
    if !report.reused.is_empty() {
        let batch = insar_store::StoreLocalReuseBatch {
            task_id: report.task_id.clone(),
            items: report.reused.clone(),
            event_id: event_id(&report.task_id, "local-reuse"),
            occurred_at: timestamp_now(),
        };
        if store.apply_local_reuse_batch(&batch).is_err() {
            released.extend(report.reused.iter().map(|item| item.item_id.clone()));
        }
    }
    released
}

fn is_bhoonidhi_task_snapshot(task: &insar_core::FrozenTaskSnapshot) -> bool {
    task.provider_id == insar_provider::catalog::BHOONIDHI_PROVIDER_ID
        || task
            .candidates
            .iter()
            .any(|item| item.provider_id == insar_provider::catalog::BHOONIDHI_PROVIDER_ID)
}

fn count_other_active_bhoonidhi_items(store: &TaskStore, exclude_task_id: &str) -> usize {
    match store.load_scheduler_tasks() {
        Ok(tasks) => tasks
            .iter()
            .filter(|t| {
                t.snapshot.task_id != exclude_task_id && is_bhoonidhi_task_snapshot(&t.snapshot)
            })
            .map(|t| t.runtime.active_item_ids.len())
            .sum(),
        Err(_) => 1,
    }
}

#[cfg(test)]
fn effective_base_concurrency(is_bhoonidhi_task: bool, raw_ceiling: u64) -> u64 {
    effective_bhoonidhi_base_concurrency(is_bhoonidhi_task, raw_ceiling, 0)
}

fn effective_bhoonidhi_base_concurrency(
    is_bhoonidhi_task: bool,
    raw_ceiling: u64,
    other_bhoonidhi_active: usize,
) -> u64 {
    if is_bhoonidhi_task {
        if other_bhoonidhi_active > 0 {
            0
        } else {
            raw_ceiling.min(1)
        }
    } else {
        raw_ceiling
    }
}

/// Downloader D3-2: records the scan progress after a report. The first
/// phase reports k/N; the digest job keeps the recorded counts. The scan is
/// done only when neither phase has work left for the task.
fn record_local_scan_progress(
    store: &mut TaskStore,
    report: &crate::local_scan::LocalScanReport,
    scan_pending: bool,
) {
    use crate::local_scan::{LocalScanEnd, LocalScanJobKind};
    use insar_store::StoreLocalScanState;
    let (scanned_items, total_items) = match report.kind {
        LocalScanJobKind::Scan => (report.scanned.min(report.total), report.total),
        LocalScanJobKind::Digest => match store.task_local_scan(&report.task_id) {
            Ok(Some(row)) => (row.scanned_items, row.total_items),
            _ => return,
        },
    };
    let state = match report.end {
        Some(LocalScanEnd::Stopped) => StoreLocalScanState::Stopped,
        Some(LocalScanEnd::Done) if !scan_pending => StoreLocalScanState::Done,
        Some(LocalScanEnd::Done) | None => StoreLocalScanState::Scanning,
    };
    let _ = store.record_task_local_scan(&insar_store::StoreTaskLocalScan {
        task_id: report.task_id.clone(),
        state,
        scanned_items,
        total_items,
        updated_at: timestamp_now(),
    });
}

#[allow(clippy::too_many_arguments)]
fn schedule_stored_task(
    store: &mut TaskStore,
    stored_task: StoredTask,
    worker: &Arc<dyn DownloadWorker>,
    sender: &Sender<Message>,
    coordinator_stopping: &Arc<AtomicBool>,
    running: &mut HashMap<(String, String), RunningWorker>,
    dem_limits: DemTaskLimits,
    finish_backoff: &UnrecordedFinishBackoff,
    scans: &mut crate::local_scan::LocalScans,
    disk: &mut CoordinatorDiskGuard,
    orbit_gate: &OrbitRecheckGate,
    orbit_now: u64,
    tail_retries: &mut TailRetryBookkeeping,
    verify_pool: &mut VerifyPoolState,
    other_bhoonidhi_active: usize,
) -> usize {
    let runtime = stored_task.runtime;
    let task = stored_task.snapshot;
    if runtime.task_paused {
        scans.pause(&task.task_id);
        verify_pool.cancel_task_prestarted(&task.task_id, running);
        return 0;
    }
    verify_pool.reconcile_task_runtime(&task.task_id, &runtime, running);
    if !dem_task_has_slot(&task, running, dem_limits) {
        return 0;
    }
    let is_bhoonidhi_task = is_bhoonidhi_task_snapshot(&task);
    if is_bhoonidhi_task && other_bhoonidhi_active > 0 && runtime.active_item_ids.is_empty() {
        return 0;
    }
    if would_open_item(&runtime, running) {
        // Before any item is opened for writing: no worker starts on a low
        // drive. This pass holds the Store lock, so it only reads a
        // measurement younger than one second; otherwise one is taken outside
        // the lock and the task is scheduled again right after.
        match disk.cached_verdict(&task.task_id, &task.output_root, Instant::now()) {
            CachedDiskVerdict::Pending => return 0,
            CachedDiskVerdict::Allow => {}
            CachedDiskVerdict::Low(reason) => {
                if pause_for_disk_low(store, &runtime.task_id, runtime.revision, &reason) {
                    let _ = reconcile_live_controls(store, running);
                }
                return 0;
            }
        }
    }
    for item_id in &runtime.active_item_ids {
        let key = (task.task_id.clone(), item_id.clone());
        if verify_pool.pending_replays.contains(&key) {
            continue;
        }
        spawn_if_missing(
            &task,
            item_id,
            runtime.revision,
            worker,
            sender,
            coordinator_stopping,
            running,
            finish_backoff,
        );
    }
    let engine_prefs = active_transfer_engine_prefs();
    let raw_ceiling: u64 = match active_transfer_engine_prefs_override() {
        Some(prefs) => runtime
            .concurrency
            .min(u64::from(prefs.max_concurrent_tasks.max(1))),
        None => runtime.concurrency,
    };
    // Bhoonidhi APISIX strictly rate-limits concurrent HDF5 Range discovery
    // requests; serialize Bhoonidhi tasks globally to 1 active scene at a time
    // across ALL tasks (including already-persisted tasks created with higher
    // concurrency).
    let base_ceiling: u64 = effective_bhoonidhi_base_concurrency(
        is_bhoonidhi_task,
        raw_ceiling,
        other_bhoonidhi_active,
    );
    let effective_concurrency: u64 = if !engine_prefs.smart_concurrency || base_ceiling <= 1 {
        base_ceiling
    } else {
        let configured_u32 = u32::try_from(base_ceiling).unwrap_or(u32::MAX);
        // TASK-REG-016: read cached volume space only (never probe under the Store lock);
        // missing/stale roots are marked wanted and refreshed outside the Store lock.
        let now = Instant::now();
        let free_space = disk.cached_free_space(&task.output_root, now);
        let sample = worker.task_transfer_sample(&task.task_id);
        let observed_throughput_bps = sample
            .map(|s| {
                s.network_bytes_received
                    .saturating_mul(1000)
                    .checked_div(s.active_millis)
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        let recent_stall_count = worker.task_recent_stall_count(&task.task_id);
        let recommended = SmartConcurrencyTuner::recommend_concurrency(&SmartConcurrencyInputs {
            configured_concurrency: configured_u32,
            smart_concurrency_enabled: engine_prefs.smart_concurrency,
            free_space,
            observed_throughput_bps,
            recent_stall_count,
        });
        // TaskRuntimeSnapshot::validate enforces active_item_ids.len() <= runtime.concurrency,
        // so adaptive concurrency and runtime Tier-1 overrides may throttle below
        // runtime.concurrency, never exceed the task's persisted concurrency ceiling.
        u64::from(recommended).min(base_ceiling)
    };
    let capacity = usize::try_from(effective_concurrency)
        .unwrap_or(usize::MAX)
        .saturating_sub(runtime.active_item_ids.len());
    if is_bhoonidhi_task
        && (other_bhoonidhi_active > 0
            || crate::asset_resolver::bhoonidhi::is_bhoonidhi_execution_permit_held())
    {
        return 0;
    }
    // Downloader D3-2: only queued items the pre-scan released are claimed.
    let (claimable, scanning) = scans.claimable(
        &task,
        &runtime,
        worker,
        NisarExecutionPlanFreezeAuthority {
            sender: sender.clone(),
            coordinator_stopping: Arc::clone(coordinator_stopping),
        },
    );
    if let Some(total) = scanning {
        let _ = store.record_task_local_scan(&insar_store::StoreTaskLocalScan {
            task_id: task.task_id.clone(),
            state: insar_store::StoreLocalScanState::Scanning,
            scanned_items: 0,
            total_items: total,
            updated_at: timestamp_now(),
        });
    }
    // Item 49: settle exhausted tail-retry items once no sibling batch work
    // remains — sibling tail retries all ran to completion first. This runs
    // before the claims so a settled item is no longer queued.
    // Item 49: settle exhausted tail-retry items once no sibling batch work
    // remains. When this settles the task, no redundant scheduling work
    // runs in this tick.
    if settle_exhausted_tail_retries(
        store,
        &task,
        &runtime,
        tail_retries,
        orbit_gate,
        finish_backoff,
        orbit_now,
    ) {
        return 0;
    }
    // Item 49 claim gate: while healthy sibling work remains, a deferred
    // (pending) tail-retry item stays out of the ordinary claims; once the
    // batch tail is reached it is claimed for its strictly-once retry. An
    // exhausted item is never claimed again.
    let sibling_work_remains = tail_sibling_work_remains(
        &runtime,
        &task.task_id,
        tail_retries,
        orbit_gate,
        finish_backoff,
        orbit_now,
    );
    let prestarted_for_task: Vec<String> = verify_pool
        .prestarted_in_task(&task.task_id)
        .into_iter()
        .filter(|item_id| runtime.queued_item_ids.contains(item_id))
        .collect();
    let eligible_claimable: Vec<String> = claimable
        .into_iter()
        .filter(|item_id| {
            !finish_backoff
                .blocked
                .contains(&(task.task_id.clone(), item_id.clone()))
        })
        // Orbit scheduled-fetch S3 (§3.4): the claim gate. A waiting recheck
        // row whose next check is in the future stays out of the claims, so
        // it occupies no capacity slot, triggers no ActivateItems and no
        // local scan, and cannot delay another task's items.
        .filter(|item_id| !orbit_gate.holds(&task.task_id, item_id, orbit_now))
        .filter(|item_id| {
            match tail_retries.state_of(&(task.task_id.clone(), item_id.clone())) {
                // Never claimed again: its one automatic retry is spent.
                Some(TailRetryState::Exhausted) => false,
                // Held for the batch tail while healthy siblings remain.
                Some(TailRetryState::Pending) => !sibling_work_remains,
                // Ordinary item (or a racing entry reconcile should have
                // removed): claimable as usual.
                _ => true,
            }
        })
        .collect();
    let mut claims: Vec<String> = prestarted_for_task.iter().take(capacity).cloned().collect();
    for item_id in &eligible_claimable {
        if claims.len() >= capacity {
            break;
        }
        if !claims.contains(item_id) {
            claims.push(item_id.clone());
        }
    }
    let mut claim_count = 0usize;
    if !claims.is_empty() {
        claim_count = claims.len();
        let request = StoreUpdateTaskRequest {
            task_id: runtime.task_id.clone(),
            expected_revision: runtime.revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ActivateItems,
                item_ids: claims.clone(),
            },
            event_id: event_id(&runtime.task_id, "activate"),
            occurred_at: timestamp_now(),
        };
        let activated = match store.update_scheduler_runtime(&request) {
            Ok(activated) => activated,
            Err(error) => {
                log_scheduler_error("activate_items", Some(&runtime.task_id), error.code());
                return 0;
            }
        };
        for item_id in &claims {
            let key = (task.task_id.clone(), item_id.clone());
            // Item 49: a claimed pending tail-retry item is now in flight for its
            // one automatic retry.
            if tail_retries.is_pending(&key) {
                tail_retries.mark_dispatched(&key);
            }
            if verify_pool.prestarted.remove(&key) {
                if let Some(deferred) = verify_pool.deferred_finishes.remove(&key) {
                    if let Some(snapshot) = deferred.snapshot {
                        verify_pool.replayed_snapshots.insert(key.clone(), snapshot);
                    }
                    verify_pool.pending_replays.insert(key.clone());
                    let _ = sender.send(Message::Finished(deferred.result));
                    continue;
                }
                if let Some(worker_entry) = running.get_mut(&key) {
                    worker_entry.runtime_revision = activated.revision;
                    worker_entry.control.set_paused(false);
                    continue;
                }
            }
            if let Some(worker) = running.get(&key) {
                worker.control.set_paused(false);
            } else {
                spawn_if_missing(
                    &task,
                    item_id,
                    activated.revision,
                    worker,
                    sender,
                    coordinator_stopping,
                    running,
                    finish_backoff,
                );
            }
        }
    }
    // Decouple network transfer concurrency from synchronous disk verification:
    // while an active item is in its verify/merge/hash/promote tail phase (and
    // within `max_verifying`), start the next queued item's network transfer
    // early without exceeding SQLite's `active_item_ids.len() <= concurrency`
    // invariant.
    let verifying_in_task =
        verify_pool.verifying_count_in_task(&task.task_id, &runtime.active_item_ids);
    let max_verifying = usize::try_from(effective_concurrency)
        .unwrap_or(usize::MAX)
        .max(2);
    if !is_bhoonidhi_task
        && !coordinator_stopping.load(Ordering::SeqCst)
        && verifying_in_task > 0
        && verifying_in_task < max_verifying
    {
        let remaining_prestarted = verify_pool.prestarted_in_task(&task.task_id).len();
        let active_total = runtime.active_item_ids.len().saturating_add(claim_count);
        let network_in_flight = active_total
            .saturating_add(remaining_prestarted)
            .saturating_sub(verifying_in_task);
        let prestart_budget = usize::try_from(effective_concurrency)
            .unwrap_or(usize::MAX)
            .saturating_sub(network_in_flight);
        if prestart_budget > 0
            && matches!(
                disk.cached_verdict(&task.task_id, &task.output_root, Instant::now()),
                CachedDiskVerdict::Allow
            )
        {
            let mut started = 0usize;
            for item_id in eligible_claimable {
                if started >= prestart_budget {
                    break;
                }
                let key = (task.task_id.clone(), item_id.clone());
                if claims.contains(&item_id)
                    || runtime.active_item_ids.contains(&item_id)
                    || running.contains_key(&key)
                    || verify_pool.prestarted.contains(&key)
                    || is_legacy_nisar_subset_v1_item(&task, &item_id)
                {
                    continue;
                }
                if tail_retries.is_pending(&key) {
                    tail_retries.mark_dispatched(&key);
                }
                verify_pool.prestarted.insert(key);
                spawn_if_missing(
                    &task,
                    &item_id,
                    runtime.revision,
                    worker,
                    sender,
                    coordinator_stopping,
                    running,
                    finish_backoff,
                );
                started += 1;
            }
        }
    }
    claim_count
}

/// Whether scheduling this task would start a worker: an active item without
/// one (recovery) or a queued item with a free concurrency slot.
fn would_open_item(
    runtime: &TaskRuntimeSnapshot,
    running: &HashMap<(String, String), RunningWorker>,
) -> bool {
    let unstarted_active = runtime
        .active_item_ids
        .iter()
        .any(|item_id| !running.contains_key(&(runtime.task_id.clone(), item_id.clone())));
    let free_slot =
        usize::try_from(runtime.concurrency).unwrap_or(usize::MAX) > runtime.active_item_ids.len();
    unstarted_active || (free_slot && !runtime.queued_item_ids.is_empty())
}

/// The narrow failure set eligible for proxy-triggered recovery. Retryable
/// alone is insufficient: auth, disk and invalid-request failures must stay put.
fn transient_network_pause_cause(result: &DownloadItemResult) -> Option<&'static str> {
    if result.outcome != DownloadOutcome::Failed {
        return None;
    }
    let failure = result.failure.as_ref()?;
    if !failure.retryable {
        return None;
    }
    if failure.code == "S2_L1C_NETWORK_FAILED" {
        return Some("connect");
    }
    if failure.code != "DL005" {
        return None;
    }
    network_cause_token(result).and_then(is_transient_network_pause_cause_token)
}

/// Item 49: the isolated remote-server hiccup set eligible for end-of-batch
/// tail retry. `connect` / `dns` / `proxy` are deliberately absent: they
/// mean the local route itself is down (a global outage, not one sick
/// remote), which keeps PR #45's task-wide network pause intact.
fn isolated_remote_hiccup_cause(result: &DownloadItemResult) -> Option<&'static str> {
    if result.outcome != DownloadOutcome::Failed {
        return None;
    }
    let failure = result.failure.as_ref()?;
    if !failure.retryable || failure.code != "DL005" {
        return None;
    }
    network_cause_token(result).and_then(|cause| match cause {
        "timeout" | "stream_interrupted" => Some(cause),
        "tls" if result.bytes_written > 0 => Some("tls"),
        _ => None,
    })
}

fn network_cause_token(result: &DownloadItemResult) -> Option<&'static str> {
    let failure = result.failure.as_ref()?;
    let marker = "network_cause=";
    let start = failure.reason_zh.find(marker)? + marker.len();
    // The cause token ends at whitespace or a diagnostic delimiter: reasons
    // such as `network_cause=timeout [source=network]` or
    // `...；network_cause=stream_interrupted` must not swallow the suffix.
    let cause = match failure.reason_zh[start..]
        .find(|c: char| c.is_whitespace() || matches!(c, ';' | '；' | '[' | ']'))
    {
        Some(relative) => &failure.reason_zh[start..start + relative],
        None => &failure.reason_zh[start..],
    };
    match cause {
        "connect" => Some("connect"),
        "proxy" => Some("proxy"),
        "dns" => Some("dns"),
        "timeout" => Some("timeout"),
        "stream_interrupted" => Some("stream_interrupted"),
        "tls" => Some("tls"),
        _ => None,
    }
}

/// Item 49: stamp the tail-retry-exhausted note into the human-readable
/// Chinese sentence (before the first `。`, or before the machine-readable
/// ` HTTP transport error:` / ` network_cause=` / ` [source=` suffix) so
/// `failureFirstSentence` keeps it visible on task cards instead of hiding
/// it behind the transport diagnostic.
fn stamp_tail_retry_exhausted(reason: &mut String) {
    if reason.contains(TAIL_RETRY_EXHAUSTED_MARKER) {
        return;
    }
    let earliest = [
        "。",
        " HTTP transport error:",
        " network_cause=",
        " [source=",
    ]
    .iter()
    .filter_map(|marker| reason.find(marker))
    .min();
    match earliest {
        Some(position) => reason.insert_str(position, TAIL_RETRY_EXHAUSTED_MARKER),
        None => reason.push_str(TAIL_RETRY_EXHAUSTED_MARKER),
    }
}

fn is_transient_network_pause_cause_token(cause: &str) -> Option<&'static str> {
    match cause {
        "connect" => Some("connect"),
        "proxy" => Some("proxy"),
        "dns" => Some("dns"),
        "timeout" => Some("timeout"),
        "stream_interrupted" => Some("stream_interrupted"),
        "tls" => Some("tls"),
        _ => None,
    }
}

fn network_resume_in_cooldown(pause: &insar_store::StoreNetworkPause, now: &str) -> bool {
    pause.last_resume_at.as_ref().is_some_and(|last| {
        parse_utc_seconds(last)
            .zip(parse_utc_seconds(now))
            .is_some_and(|(last, now)| now.saturating_sub(last) < 30)
    })
}

fn resume_network_paused_task(
    store: &mut TaskStore,
    task_id: &str,
    pause: &insar_store::StoreNetworkPause,
    fingerprint: u64,
) -> bool {
    if pause.fingerprint == fingerprint {
        return false;
    }
    if pause.exhausted || pause.resume_count >= 3 {
        return false;
    }
    let now = timestamp_now();
    if network_resume_in_cooldown(pause, &now) {
        return false;
    }
    let Ok(Some(runtime)) = store.load_scheduler_control_runtime(task_id) else {
        return false;
    };
    if !runtime.task_paused {
        return false;
    }
    let request = StoreUpdateTaskRequest {
        task_id: task_id.to_owned(),
        expected_revision: runtime.revision,
        command: StoreTaskCommand {
            kind: TaskStateCommandKind::ResumeTask,
            item_ids: vec![],
        },
        event_id: event_id(task_id, &format!("proxy-recovery-{fingerprint}")),
        occurred_at: now,
    };
    // Only items paused cooperatively by this network hold are resumed.
    // Explicit user PauseItems entries are not in active_item_ids.
    let recover = runtime
        .paused_item_ids
        .iter()
        .filter(|item_id| pause.active_item_ids.contains(item_id))
        .cloned()
        .collect::<Vec<_>>();
    store
        .resume_network_paused_task(&request, pause.resume_count + 1, &recover)
        .is_ok()
}

/// The user's pause transition with the typed reason on its event. A lost
/// revision race is retried at the next check, not forced.
fn pause_for_disk_low(
    store: &mut TaskStore,
    task_id: &str,
    expected_revision: u64,
    reason: &TaskPauseReason,
) -> bool {
    store
        .pause_task_with_reason(
            &StoreUpdateTaskRequest {
                task_id: task_id.to_owned(),
                expected_revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::PauseTask,
                    item_ids: vec![],
                },
                event_id: event_id(task_id, "disk-low-pause"),
                occurred_at: timestamp_now(),
            },
            reason,
        )
        .is_ok()
}

fn orbit_wake_duration(orbit_gate: &OrbitRecheckGate, orbit_now: u64) -> Option<Duration> {
    orbit_gate
        .next_due(orbit_now)
        .map(|due| Duration::from_secs(due.saturating_sub(orbit_now)))
}

fn log_scheduler_error(op: &str, task_id: Option<&str>, code: &str) {
    static LAST_LOGGED: std::sync::OnceLock<Mutex<HashMap<String, Instant>>> =
        std::sync::OnceLock::new();
    const INTERVAL: Duration = Duration::from_secs(60);
    let key = match task_id {
        Some(task_id) => format!("{op}:{task_id}:{code}"),
        None => format!("{op}:{code}"),
    };
    let now = Instant::now();
    let map = LAST_LOGGED.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|err| err.into_inner());
    let should_log = guard
        .get(&key)
        .is_none_or(|last| now.saturating_duration_since(*last) >= INTERVAL);
    if should_log {
        guard.insert(key, now);
        match task_id {
            Some(task_id) => {
                eprintln!("download scheduler {op} failed: task_id={task_id} code={code}")
            }
            None => eprintln!("download scheduler {op} failed: code={code}"),
        }
    }
}

/// At the forwarded progress cadence of a writing item, before the Store
/// lock: checks the cached free-space reading (never probing synchronously)
/// and queues an async single-flight refresh if stale or missing.
fn disk_reason_while_writing(
    disk: &mut CoordinatorDiskGuard,
    running: &HashMap<(String, String), RunningWorker>,
    progress: &DownloadItemProgress,
) -> Option<TaskPauseReason> {
    if progress.status != insar_core::DownloadItemStatus::Active {
        return None;
    }
    let worker = running.get(&(progress.task_id.clone(), progress.item_id.clone()))?;
    let remaining = progress
        .total_bytes
        .map(|total| total.saturating_sub(progress.bytes_completed));
    disk.cached_verdict_while_writing(
        &progress.task_id,
        &worker.snapshot.output_root,
        remaining,
        Instant::now(),
    )
}

/// Under the Store lock: pause through the user's transition unless the task
/// is already paused.
fn pause_unless_paused(store: &mut TaskStore, task_id: &str, reason: &TaskPauseReason) -> bool {
    match store.load_scheduler_control_runtime(task_id) {
        Ok(Some(runtime)) if !runtime.task_paused => {
            pause_for_disk_low(store, task_id, runtime.revision, reason)
        }
        _ => false,
    }
}

/// Synchronize controls that are already live before deciding whether new work
/// may be claimed. The runtime-only Store query intentionally sees terminal
/// rows, while `load_scheduler_tasks` remains the separate scheduling authority.
fn reconcile_live_controls(
    store: &TaskStore,
    running: &mut HashMap<(String, String), RunningWorker>,
) -> Result<(), StoreError> {
    reconcile_live_controls_and_prune(store, running, None)
}

fn reconcile_live_controls_and_prune(
    store: &TaskStore,
    running: &mut HashMap<(String, String), RunningWorker>,
    mut progress_batch: Option<&mut CoalescedProgressBuffer>,
) -> Result<(), StoreError> {
    let mut task_ids: BTreeSet<String> =
        running.keys().map(|(task_id, _)| task_id.clone()).collect();
    if let Some(batch) = progress_batch.as_deref() {
        for (task_id, _) in batch.pending.keys() {
            task_ids.insert(task_id.clone());
        }
    }
    let mut runtimes = Vec::with_capacity(task_ids.len());
    for task_id in task_ids {
        runtimes.push((
            task_id.clone(),
            store.load_scheduler_control_runtime(&task_id)?,
        ));
    }

    for (task_id, runtime) in runtimes {
        match runtime {
            Some(runtime) => {
                update_controls(&runtime, running);
                if let Some(batch) = progress_batch.as_deref_mut() {
                    batch.prune_task_non_active_items(&runtime);
                }
            }
            None => {
                cancel_controls_for_task(&task_id, running);
                if let Some(batch) = progress_batch.as_deref_mut() {
                    batch.prune_task_active(&task_id);
                }
            }
        }
    }
    Ok(())
}

fn update_controls(
    runtime: &TaskRuntimeSnapshot,
    running: &mut HashMap<(String, String), RunningWorker>,
) {
    for ((task_id, item_id), worker) in running.iter() {
        if task_id == &runtime.task_id {
            worker
                .control
                .set_paused(runtime.task_paused || runtime.paused_item_ids.contains(item_id));
            if runtime.cancelled_item_ids.contains(item_id) {
                worker.control.cancel();
            }
        }
    }
}

fn cancel_controls_for_task(task_id: &str, running: &HashMap<(String, String), RunningWorker>) {
    for ((running_task_id, _), worker) in running {
        if running_task_id == task_id {
            worker.control.cancel();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_if_missing(
    task: &FrozenTaskSnapshot,
    item_id: &str,
    runtime_revision: u64,
    worker: &Arc<dyn DownloadWorker>,
    sender: &Sender<Message>,
    coordinator_stopping: &Arc<AtomicBool>,
    running: &mut HashMap<(String, String), RunningWorker>,
    finish_backoff: &UnrecordedFinishBackoff,
) {
    let key = (task.task_id.clone(), item_id.to_string());
    if running.contains_key(&key) || finish_backoff.holds(&key, Instant::now()) {
        return;
    }
    let Some(item) = task
        .candidates
        .iter()
        .find(|item| item.item_id == item_id)
        .cloned()
    else {
        return;
    };
    let control = WorkerControl::default();
    let worker_control = control.clone();
    let worker = Arc::clone(worker);
    let sender = sender.clone();
    let plan_freeze = NisarExecutionPlanFreezeAuthority {
        sender: sender.clone(),
        coordinator_stopping: Arc::clone(coordinator_stopping),
    };
    let cached_snapshot = task.clone();
    let work = DownloadWork {
        task: cached_snapshot.clone(),
        item,
    };
    ACTIVE_WORKERS.fetch_add(1, Ordering::AcqRel);
    let handle = thread::spawn(move || {
        struct ActiveWorkerGuard;
        impl Drop for ActiveWorkerGuard {
            fn drop(&mut self) {
                ACTIVE_WORKERS.fetch_sub(1, Ordering::AcqRel);
            }
        }
        let _active_guard = ActiveWorkerGuard;
        let task_id = work.task.task_id.clone();
        let item_id = work.item.item_id.clone();
        struct VerifyNotifierGuard;
        impl Drop for VerifyNotifierGuard {
            fn drop(&mut self) {
                VERIFY_PHASE_NOTIFIER.with(|slot| {
                    let _ = slot.try_borrow_mut().map(|mut g| g.take());
                });
            }
        }
        {
            let tx = sender.clone();
            let tid = task_id.clone();
            let iid = item_id.clone();
            let mut sent = false;
            VERIFY_PHASE_NOTIFIER.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    *guard = Some(Box::new(move || {
                        if !sent {
                            sent = true;
                            let _ = tx.send(Message::EnterVerifying {
                                task_id: tid.clone(),
                                item_id: iid.clone(),
                            });
                        }
                    }));
                }
            });
        }
        let _verify_guard = VerifyNotifierGuard;
        let destination = work.task.output_root.clone();
        let mut progress_gate = ProgressForwardingGate::default();
        let mut report = |progress| {
            if progress_gate.should_forward(&progress, Instant::now()) {
                let _ = sender.send(Message::Progress(progress));
            }
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            worker.execute_with_authority(work, worker_control, &plan_freeze, &mut report)
        }))
        .unwrap_or_else(|_| DownloadItemResult {
            task_id,
            item_id,
            outcome: DownloadOutcome::Failed,
            destination,
            bytes_written: 0,
            attempt_count: 0,
            failure: Some(DownloadFailure {
                code: "DL005".to_string(),
                reason_zh: "Rust 下载工作线程异常终止".to_string(),
                retryable: true,
            }),
            finished_at: timestamp_now(),
        });
        let _ = sender.send(Message::Finished(result));
    });
    running.insert(
        key,
        RunningWorker {
            control,
            handle,
            snapshot: cached_snapshot,
            runtime_revision,
        },
    );
}

fn persist_progress_batch(
    store: &mut TaskStore,
    batch: &[DownloadItemProgress],
) -> Result<usize, StoreError> {
    store.save_scheduler_download_progress_batch(batch)
}

fn persist_result(store: &mut TaskStore, result: &DownloadItemResult) {
    let _ = store.save_scheduler_download_result(result);
}

fn checkpoint_task_transfer_activity(
    store: &mut TaskStore,
    worker: &dyn DownloadWorker,
    task_id: &str,
    samples: &mut HashMap<String, TransferCheckpointSampleState>,
) -> Result<(), StoreError> {
    let Some(sample) = worker.task_transfer_sample(task_id) else {
        return Ok(());
    };
    let raw = (sample.active_millis, sample.network_bytes_received);
    // Anchor RPCs also visit this path. During non-network work the raw sample
    // is stable; do not hydrate the full task or rewrite identical telemetry.
    // Cache only successful commits, in the same coordinator lifetime as its
    // baseline, so failures/terminal retries and process restarts retain truth.
    if samples
        .get(task_id)
        .is_some_and(|state| state.last_successful_raw == Some(raw))
    {
        return Ok(());
    }
    let Some(expected_revision) = store.scheduler_transfer_checkpoint_revision(task_id)? else {
        samples.remove(task_id);
        return Ok(());
    };
    let state = match samples.entry(task_id.to_owned()) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(TransferCheckpointSampleState {
                lifetime_baseline: store.task_transfer_checkpoint_baseline(task_id)?,
                last_successful_raw: None,
            })
        }
    };
    let baseline = state.lifetime_baseline;
    let active_millis = baseline
        .0
        .checked_add(sample.active_millis)
        .ok_or_else(|| StoreError::InvalidSnapshot {
            reason: "transfer time overflow".into(),
        })?;
    let received = baseline
        .1
        .checked_add(sample.network_bytes_received)
        .ok_or_else(|| StoreError::InvalidSnapshot {
            reason: "network byte counter overflow".into(),
        })?;
    store.save_task_transfer_telemetry_with_network(
        &StoreTaskTransferTelemetryUpdate {
            task_id: task_id.to_owned(),
            expected_revision,
            transfer_active_millis: active_millis,
            updated_at: timestamp_now(),
        },
        Some(received),
    )?;
    state.last_successful_raw = Some(raw);
    Ok(())
}

fn stored_task_for_updated_runtime(
    store: &TaskStore,
    cached_snapshot: Option<FrozenTaskSnapshot>,
    runtime: TaskRuntimeSnapshot,
) -> Option<StoredTask> {
    if let Some(snapshot) = cached_snapshot {
        let candidate_ids = snapshot
            .candidates
            .iter()
            .map(|item| item.item_id.as_str())
            .collect::<BTreeSet<_>>();
        if runtime
            .selected_item_ids
            .iter()
            .all(|item_id| candidate_ids.contains(item_id.as_str()))
        {
            return Some(StoredTask { snapshot, runtime });
        }
    }
    store.load_scheduler_task(&runtime.task_id).ok().flatten()
}

fn finish_budget_migration(
    store: &mut TaskStore,
    result: &DownloadItemResult,
    #[cfg_attr(not(test), allow(unused_variables))] control: Option<&WorkerControl>,
) -> Option<TaskRuntimeSnapshot> {
    match result.outcome {
        DownloadOutcome::Failed => {
            let request = |revision, label: &str| StoreUpdateTaskRequest {
                task_id: result.task_id.clone(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::MarkFailed,
                    item_ids: vec![result.item_id.clone()],
                },
                event_id: event_id(&result.task_id, &format!("{}:{label}", result.item_id)),
                occurred_at: result.finished_at.clone(),
            };
            // The Store first retains the exact rows this local failure
            // replaces, then shows it, in one transaction. Review 2026-10-17
            // round 2, P2-1: a concurrent pause, cancellation or sibling
            // transition can advance the runtime revision after it was read.
            // That conflict is not a reason to fall back: re-read the revision
            // and retry once, so the Store applies the current state (a
            // task-level pause becomes PauseItems and replaces nothing).
            let finish_retained = |store: &mut TaskStore| {
                let revision = store
                    .load_scheduler_control_runtime(&result.task_id)
                    .ok()??
                    .revision;
                #[cfg(test)]
                if let Some(control) = control {
                    control.run_budget_migration_hook_for_test(
                        NisarBudgetMigrationStageForTest::RefusalRevisionRead,
                    );
                }
                Some(store.finish_nisar_budget_upgrade_rejection(
                    &request(revision, "budget-migration"),
                    result,
                ))
            };
            let outcome = match finish_retained(store)? {
                Err(StoreError::RevisionConflict) => finish_retained(store)?,
                outcome => outcome,
            };
            match outcome {
                Ok(runtime) => Some(runtime),
                // That transaction rolled back as a whole. Leaving the item
                // Active would let `schedule` dispatch the same migration again
                // in a loop, so finish it without the evidence: no download row
                // is replaced (the row the evidence should have retained stays
                // as it is), the diagnostic goes to the task event and a
                // concurrent pause or cancellation still wins.
                Err(error) => {
                    let fallback = unretained_rejection_result(result, &error);
                    let revision = store
                        .load_scheduler_control_runtime(&result.task_id)
                        .ok()??
                        .revision;
                    store
                        .finish_nisar_budget_upgrade_rejection_unretained(
                            &request(revision, "budget-migration-unretained"),
                            &fallback,
                        )
                        .ok()
                }
            }
        }
        DownloadOutcome::Interrupted | DownloadOutcome::Cancelled => finish_runtime(store, result),
        // A success while still guarded is an implementation invariant violation.
        DownloadOutcome::Completed | DownloadOutcome::Skipped => None,
    }
}

/// The failure recorded when the refusal evidence transaction failed. The
/// original local diagnostic is kept and the Store error is appended, so the
/// record never claims that evidence was retained; no download row is
/// overwritten in this case.
fn unretained_rejection_result(
    result: &DownloadItemResult,
    error: &StoreError,
) -> DownloadItemResult {
    let mut fallback = result.clone();
    if let Some(failure) = fallback.failure.as_mut() {
        failure.reason_zh = format!(
            "{}（本地存储未能写入拒绝证据，原下载记录未被覆盖 [store_error={}]）",
            failure.reason_zh,
            error.code()
        );
    }
    fallback
}

/// Whether an item whose worker just returned a terminal result is still
/// Active in the Store (or the runtime cannot be read): its result was not
/// recorded and dispatching it again at once would loop.
fn finished_item_still_active(store: &TaskStore, result: &DownloadItemResult) -> bool {
    match store.load_scheduler_control_runtime(&result.task_id) {
        Ok(Some(runtime)) => runtime.active_item_ids.contains(&result.item_id),
        Ok(None) => false,
        Err(_) => true,
    }
}

fn finish_runtime(
    store: &mut TaskStore,
    result: &DownloadItemResult,
) -> Option<TaskRuntimeSnapshot> {
    finish_runtime_with_hook(store, result, |_| {})
}

fn finish_runtime_with_hook(
    store: &mut TaskStore,
    result: &DownloadItemResult,
    mut after_load_hook: impl FnMut(&mut TaskStore),
) -> Option<TaskRuntimeSnapshot> {
    if result.outcome == DownloadOutcome::Interrupted {
        for attempt in 0..4 {
            let Ok(Some(runtime)) = store.load_scheduler_control_runtime(&result.task_id) else {
                return None;
            };
            after_load_hook(store);
            let terminal = runtime.completed_item_ids.contains(&result.item_id)
                || runtime.failed_item_ids.contains(&result.item_id)
                || runtime.skipped_item_ids.contains(&result.item_id)
                || runtime.cancelled_item_ids.contains(&result.item_id);
            if terminal || runtime.paused_item_ids.contains(&result.item_id) {
                return None;
            }
            if !(runtime.task_paused && runtime.active_item_ids.contains(&result.item_id)) {
                return None;
            }
            match store.update_scheduler_runtime(&StoreUpdateTaskRequest {
                task_id: result.task_id.clone(),
                expected_revision: runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::PauseItems,
                    item_ids: vec![result.item_id.clone()],
                },
                event_id: event_id(&result.task_id, &format!("{}:pause", result.item_id)),
                occurred_at: result.finished_at.clone(),
            }) {
                Ok(updated) => return Some(updated),
                Err(insar_store::StoreError::RevisionConflict) if attempt + 1 < 4 => continue,
                Err(_) => return None,
            }
        }
        return None;
    }

    let kind = match result.outcome {
        DownloadOutcome::Completed => TaskStateCommandKind::MarkCompleted,
        DownloadOutcome::Skipped => TaskStateCommandKind::MarkSkipped,
        DownloadOutcome::Failed => TaskStateCommandKind::MarkFailed,
        DownloadOutcome::Cancelled => TaskStateCommandKind::CancelItems,
        DownloadOutcome::Interrupted => return None,
    };
    for attempt in 0..4 {
        let Ok(Some(runtime)) = store.load_scheduler_control_runtime(&result.task_id) else {
            return None;
        };
        after_load_hook(store);
        let terminal = runtime.completed_item_ids.contains(&result.item_id)
            || runtime.failed_item_ids.contains(&result.item_id)
            || runtime.skipped_item_ids.contains(&result.item_id)
            || runtime.cancelled_item_ids.contains(&result.item_id);
        if terminal {
            return None;
        }
        match store.update_scheduler_runtime(&StoreUpdateTaskRequest {
            task_id: result.task_id.clone(),
            expected_revision: runtime.revision,
            command: StoreTaskCommand {
                kind: kind.clone(),
                item_ids: vec![result.item_id.clone()],
            },
            event_id: event_id(&result.task_id, &result.item_id),
            occurred_at: result.finished_at.clone(),
        }) {
            Ok(updated) => return Some(updated),
            Err(insar_store::StoreError::RevisionConflict) if attempt + 1 < 4 => continue,
            Err(_) => return None,
        }
    }
    None
}

fn event_id(task_id: &str, label: &str) -> String {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("engine:{task_id}:{label}:{nonce}")
}

pub(crate) fn timestamp_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX / 2);
    let seconds_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    (year, month, day)
}

#[cfg(all(test, feature = "nisar-subset-production"))]
#[path = "scheduler_budget_migration_tests.rs"]
mod budget_migration_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use insar_core::DownloadItemStatus;

    #[derive(Default)]
    struct RecordingTransferCheckpointDiagnostics {
        events: Mutex<Vec<TransferCheckpointDiagnostic>>,
    }

    impl TransferCheckpointDiagnosticSink for RecordingTransferCheckpointDiagnostics {
        fn record(&self, diagnostic: TransferCheckpointDiagnostic) {
            self.events.lock().unwrap().push(diagnostic);
        }
    }

    fn progress(status: DownloadItemStatus, completed: u64, total: u64) -> DownloadItemProgress {
        DownloadItemProgress {
            task_id: "task".to_owned(),
            item_id: "item".to_owned(),
            status,
            bytes_completed: completed,
            total_bytes: Some(total),
            bytes_per_second: 1.0,
            attempt: 1,
            updated_at: "2026-07-29T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn progress_forwarding_preserves_first_state_change_interval_and_terminal_updates() {
        let started = Instant::now();
        let mut gate = ProgressForwardingGate::default();
        assert!(gate.should_forward(&progress(DownloadItemStatus::Active, 1, 100), started));
        assert!(!gate.should_forward(
            &progress(DownloadItemStatus::Active, 2, 100),
            started + Duration::from_millis(10),
        ));
        assert!(gate.should_forward(
            &progress(DownloadItemStatus::Paused, 2, 100),
            started + Duration::from_millis(20),
        ));
        assert!(gate.should_forward(
            &progress(DownloadItemStatus::Active, 3, 100),
            started + Duration::from_millis(30),
        ));
        assert!(!gate.should_forward(
            &progress(DownloadItemStatus::Active, 4, 100),
            started + Duration::from_millis(280),
        ));
        assert!(gate.should_forward(
            &progress(DownloadItemStatus::Active, 5, 100),
            started + Duration::from_millis(1_030),
        ));
        assert!(gate.should_forward(
            &progress(DownloadItemStatus::Active, 100, 100),
            started + Duration::from_millis(1_031),
        ));
    }

    #[test]
    fn checkpoint_diagnostics_preserve_store_error_code_without_retry_spam() {
        let started = Instant::now();
        let diagnostics = RecordingTransferCheckpointDiagnostics::default();
        let mut checkpoints = TransferCheckpointTracker::default();
        checkpoints.request("private-task-id", false, started);
        checkpoints.observe_result(
            "private-task-id",
            Err(StoreError::Database(rusqlite::Error::InvalidQuery)),
            started,
            &diagnostics,
        );
        checkpoints.request(
            "private-task-id",
            true,
            started + TRANSFER_CHECKPOINT_RETRY_INITIAL,
        );
        checkpoints.observe_result(
            "private-task-id",
            Err(StoreError::Database(rusqlite::Error::InvalidQuery)),
            started + TRANSFER_CHECKPOINT_RETRY_INITIAL,
            &diagnostics,
        );
        checkpoints.observe_result(
            "private-task-id",
            Ok(()),
            started + Duration::from_millis(100),
            &diagnostics,
        );

        assert_eq!(
            *diagnostics.events.lock().unwrap(),
            vec![
                TransferCheckpointDiagnostic {
                    checkpoint_id: 1,
                    status: TransferCheckpointDiagnosticStatus::Failed,
                    error_code: "V3_STORE_DATABASE_ERROR",
                    terminal: false,
                    retry_count: 1,
                },
                TransferCheckpointDiagnostic {
                    checkpoint_id: 1,
                    status: TransferCheckpointDiagnosticStatus::Recovered,
                    error_code: "V3_STORE_DATABASE_ERROR",
                    terminal: true,
                    retry_count: 2,
                },
            ]
        );
        assert!(checkpoints.pending.is_empty());
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn stopped_worker_anchor_rpc_finishes_science_checkpoint_but_rejects_writer_anchor() {
        for cancelled in [false, true] {
            let (sender, receiver) = mpsc::channel();
            let authority = NisarExecutionPlanFreezeAuthority {
                sender,
                coordinator_stopping: Arc::new(AtomicBool::new(false)),
            };
            let control = WorkerControl::default();
            if cancelled {
                control.cancel();
            } else {
                control.set_paused(true);
            }
            assert!(matches!(
                authority.load_execution_anchor_v2(
                    "task",
                    "item",
                    insar_store::NISAR_SUBSET_WRITER_RECOVERY_ANCHOR_V2_KIND,
                    &control,
                ),
                Err(NisarExecutionAnchorAuthorityError::ExecutionStopped)
            ));
            assert!(matches!(
                receiver.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
            let (result_sender, result_receiver) = mpsc::sync_channel(1);
            let worker = thread::spawn(move || {
                result_sender
                    .send(authority.load_execution_anchor_v2(
                        "task",
                        "item",
                        insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND,
                        &control,
                    ))
                    .unwrap();
            });
            let response = match receiver.recv_timeout(Duration::from_secs(1)).unwrap() {
                Message::NisarExecutionAnchorLoad { response, .. } => response,
                _ => panic!("expected science checkpoint anchor RPC"),
            };
            // Cross multiple RPC polling intervals while the worker is stopped.
            assert!(matches!(
                result_receiver.recv_timeout(Duration::from_millis(150)),
                Err(RecvTimeoutError::Timeout)
            ));
            response.send(Ok(None)).unwrap();
            assert!(matches!(
                result_receiver
                    .recv_timeout(Duration::from_secs(1))
                    .unwrap(),
                Ok(None)
            ));
            worker.join().unwrap();
        }
    }

    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn active_anchor_rpc_observes_scheduler_shutdown_without_coordinator_response() {
        let (sender, receiver) = mpsc::channel();
        let coordinator_stopping = Arc::new(AtomicBool::new(false));
        let authority = NisarExecutionPlanFreezeAuthority {
            sender,
            coordinator_stopping: Arc::clone(&coordinator_stopping),
        };
        let control = WorkerControl::default();
        let worker_control = control.clone();
        let (result_sender, result_receiver) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let result = authority.load_execution_anchor_v2(
                "task",
                "item",
                insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND,
                &worker_control,
            );
            result_sender.send(result).unwrap();
        });
        let pending_response = match receiver.recv_timeout(Duration::from_secs(1)).unwrap() {
            Message::NisarExecutionAnchorLoad {
                task_id,
                item_id,
                anchor_kind,
                response,
            } => {
                assert_eq!(task_id, "task");
                assert_eq!(item_id, "item");
                assert_eq!(
                    anchor_kind,
                    insar_store::NISAR_SUBSET_SCIENCE_CHECKPOINT_ANCHOR_V2_KIND
                );
                response
            }
            _ => panic!("expected active execution-anchor RPC"),
        };
        coordinator_stopping.store(true, Ordering::SeqCst);
        assert!(matches!(
            result_receiver
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            Err(NisarExecutionAnchorAuthorityError::ExecutionStopped)
        ));
        drop(pending_response);
        worker.join().unwrap();
    }

    /// Review 2026-10-17 round 2, P1-2: only a revision conflict, a busy or
    /// locked database and an unavailable coordinator are transient. Every
    /// other Store refusal is terminal and keeps the Store's own code.
    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn science_anchor_store_refusals_keep_their_code_and_only_conflict_busy_or_coordinator_are_transient(
    ) {
        use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;
        let sqlite = |code| {
            StoreError::Database(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(code),
                None,
            ))
        };
        let control = WorkerControl::default();
        for transient in [
            NisarExecutionAnchorAuthorityError::CoordinatorUnavailable,
            NisarExecutionAnchorAuthorityError::Store(StoreError::RevisionConflict),
            NisarExecutionAnchorAuthorityError::Store(sqlite(rusqlite::ffi::SQLITE_BUSY)),
            NisarExecutionAnchorAuthorityError::Store(sqlite(rusqlite::ffi::SQLITE_LOCKED)),
        ] {
            assert_eq!(
                science_anchor_authority_error(transient, &control),
                ScienceError::Persistence
            );
        }
        let corrupt = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        for (error, code) in [
            (
                StoreError::NisarBudgetUpgradeProofVersionUnsupported { found: 3 },
                "V3_STORE_NISAR_BUDGET_UPGRADE_PROOF_VERSION_UNSUPPORTED",
            ),
            (StoreError::Corrupt(corrupt), "V3_STORE_CORRUPT_ROW"),
            (StoreError::NotFound, "V3_STORE_NOT_FOUND"),
            (
                StoreError::InvalidSnapshot {
                    reason: "invalid".into(),
                },
                "V3_STORE_INVALID_SNAPSHOT",
            ),
            (
                sqlite(rusqlite::ffi::SQLITE_CONSTRAINT),
                "V3_STORE_DATABASE_ERROR",
            ),
        ] {
            let mapped = science_anchor_authority_error(
                NisarExecutionAnchorAuthorityError::Store(error),
                &control,
            );
            assert_eq!(
                mapped,
                ScienceError::StoreRecordRejected { store_code: code }
            );
            assert_eq!(mapped.code(), code);
        }
        assert_eq!(
            science_anchor_authority_error(
                NisarExecutionAnchorAuthorityError::Store(
                    StoreError::NisarSubsetExecutionAnchorInvalid
                ),
                &control,
            ),
            ScienceError::RecoveryInvalid
        );
        let paused = WorkerControl::default();
        paused.set_paused(true);
        assert_eq!(
            science_anchor_authority_error(
                NisarExecutionAnchorAuthorityError::ExecutionStopped,
                &paused
            ),
            ScienceError::Paused
        );
        let cancelled = WorkerControl::default();
        cancelled.cancel();
        assert_eq!(
            science_anchor_authority_error(
                NisarExecutionAnchorAuthorityError::ExecutionStopped,
                &cancelled
            ),
            ScienceError::Cancelled
        );
    }

    /// Review 2026-10-17 round 3, P2-2: a full disk, an I/O error, a database
    /// file SQLite cannot open and a file-system error clear once disk space is
    /// freed or the disk is repaired, so they are transient with a local cause.
    /// Corruption and schema or version refusals stay terminal with their code.
    #[cfg(feature = "nisar-subset-production")]
    #[test]
    fn science_anchor_local_storage_failures_are_transient_and_corruption_or_schema_stay_terminal()
    {
        use crate::nisar_science_transfer_v2::NisarSubsetScienceTransferErrorV2 as ScienceError;
        let sqlite = |code| {
            StoreError::Database(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(code),
                None,
            ))
        };
        let control = WorkerControl::default();
        for (local, store_code, cause) in [
            (
                sqlite(rusqlite::ffi::SQLITE_FULL),
                "V3_STORE_DATABASE_ERROR",
                "disk_full",
            ),
            (
                sqlite(rusqlite::ffi::SQLITE_IOERR),
                "V3_STORE_DATABASE_ERROR",
                "io_error",
            ),
            (
                sqlite(rusqlite::ffi::SQLITE_IOERR_WRITE),
                "V3_STORE_DATABASE_ERROR",
                "io_error",
            ),
            (
                sqlite(rusqlite::ffi::SQLITE_CANTOPEN),
                "V3_STORE_DATABASE_ERROR",
                "cannot_open",
            ),
            (
                StoreError::Filesystem(std::io::Error::other("injected file-system failure")),
                "V3_STORE_FILESYSTEM_ERROR",
                "filesystem",
            ),
        ] {
            let mapped = science_anchor_authority_error(
                NisarExecutionAnchorAuthorityError::Store(local),
                &control,
            );
            assert!(
                !matches!(mapped, ScienceError::StoreRecordRejected { .. }),
                "{mapped:?}"
            );
            assert_eq!(
                mapped.code(),
                ScienceError::Persistence.code(),
                "{mapped:?}"
            );
            assert_eq!(
                mapped,
                ScienceError::LocalStorageFailure { store_code, cause }
            );
        }
        for (error, code) in [
            (
                sqlite(rusqlite::ffi::SQLITE_CORRUPT),
                "V3_STORE_DATABASE_ERROR",
            ),
            (
                sqlite(rusqlite::ffi::SQLITE_NOTADB),
                "V3_STORE_DATABASE_ERROR",
            ),
            (
                StoreError::NewerSchema {
                    found: 31,
                    supported: 30,
                },
                "V3_STORE_SCHEMA_NEWER",
            ),
            (
                StoreError::UnsupportedSnapshotVersion,
                "V3_STORE_UNSUPPORTED_SNAPSHOT_VERSION",
            ),
        ] {
            assert_eq!(
                science_anchor_authority_error(
                    NisarExecutionAnchorAuthorityError::Store(error),
                    &control,
                ),
                ScienceError::StoreRecordRejected { store_code: code }
            );
        }
    }

    /// Review 2026-10-17 round 2, P2-2: the end of a transfer (a zero rate after
    /// a forwarded positive rate) is forwarded at once, so the task card leaves
    /// the transfer phase without waiting for the next throttle interval.
    #[test]
    fn progress_gate_forwards_a_stopped_transfer_at_once() {
        let progress = |bytes_completed, bytes_per_second| DownloadItemProgress {
            task_id: "task".to_owned(),
            item_id: "item".to_owned(),
            status: insar_core::DownloadItemStatus::Active,
            bytes_completed,
            total_bytes: None,
            bytes_per_second,
            attempt: 1,
            updated_at: "2026-10-17T00:00:00Z".to_owned(),
        };
        let mut gate = ProgressForwardingGate::default();
        let start = Instant::now();
        assert!(gate.should_forward(&progress(10, 5.0), start));
        assert!(
            !gate.should_forward(&progress(20, 5.0), start + Duration::from_millis(100)),
            "throttled"
        );
        assert!(
            gate.should_forward(&progress(20, 0.0), start + Duration::from_millis(200)),
            "a stopped transfer is forwarded at once"
        );
        assert!(
            !gate.should_forward(&progress(20, 0.0), start + Duration::from_millis(300)),
            "an unchanged idle state stays throttled"
        );
    }

    #[test]
    fn checkpoint_retry_backoff_is_exponential_and_capped() {
        assert_eq!(
            transfer_checkpoint_retry_delay(1),
            TRANSFER_CHECKPOINT_RETRY_INITIAL
        );
        assert_eq!(
            transfer_checkpoint_retry_delay(2),
            Duration::from_millis(50)
        );
        assert_eq!(
            transfer_checkpoint_retry_delay(u32::MAX),
            TRANSFER_CHECKPOINT_RETRY_MAX
        );
    }

    #[test]
    fn finish_runtime_retries_on_concurrent_revision_conflict_and_settles_parent() {
        use insar_core::{
            DownloadItemResult, DownloadLayout, DownloadOutcome, FrozenSearchBatch, SnapshotItem,
            StoreCreateTaskRequest, StoreSearchBatchRequest, TaskLifecycleStatus,
        };
        use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, AtomicOrdering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "insar-sched-rev-conflict-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("store.sqlite3");
        let mut store = TaskStore::open(&db_path).unwrap();
        let make_cand = |item_id: &str| SnapshotItem {
            item_id: item_id.to_owned(),
            provider_id: "asf.catalog".to_owned(),
            display_name: item_id.to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: serde_json::Map::new(),
            payload: serde_json::Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        store
            .save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-rev".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-12-15T00:00:00Z".to_owned(),
                    aoi_name: "fixture".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: vec![make_cand("item-1"), make_cand("item-2")],
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "batch-rev".to_owned(),
                    checked_item_ids: vec![],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .unwrap();
        let out_dir = dir.join("out");
        std::fs::create_dir_all(&out_dir).unwrap();
        store
            .create_task(&StoreCreateTaskRequest {
                task_id: "task-rev".to_owned(),
                batch_id: "batch-rev".to_owned(),
                selected_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 25,
                output_root: out_dir.clone(),
                layout: DownloadLayout::Direct,
                concurrency: 2,
                created_at: "2026-12-15T00:00:00Z".to_owned(),
            })
            .unwrap();
        store
            .update_scheduler_runtime(&StoreUpdateTaskRequest {
                task_id: "task-rev".to_owned(),
                expected_revision: 0,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::ActivateItems,
                    item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                },
                event_id: "activate-both".to_owned(),
                occurred_at: "2026-12-15T00:00:01Z".to_owned(),
            })
            .unwrap();
        store
            .update_scheduler_runtime(&StoreUpdateTaskRequest {
                task_id: "task-rev".to_owned(),
                expected_revision: 1,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::MarkFailed,
                    item_ids: vec!["item-2".to_owned()],
                },
                event_id: "fail-item-2".to_owned(),
                occurred_at: "2026-12-15T00:00:02Z".to_owned(),
            })
            .unwrap();

        // Simulate a concurrent writer bumping revision right between
        // `load_scheduler_control_runtime` and `update_scheduler_runtime`
        // (for instance, a sibling item update or IPC command landing first).
        let mut bumped = false;
        let result = DownloadItemResult {
            task_id: "task-rev".to_owned(),
            item_id: "item-1".to_owned(),
            outcome: DownloadOutcome::Completed,
            destination: out_dir.join("item-1.h5"),
            bytes_written: 100,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-12-15T00:00:03Z".to_owned(),
        };
        let updated = finish_runtime_with_hook(&mut store, &result, |hook_store| {
            if !bumped {
                bumped = true;
                hook_store
                    .update_scheduler_runtime(&StoreUpdateTaskRequest {
                        task_id: "task-rev".to_owned(),
                        expected_revision: 2,
                        command: StoreTaskCommand {
                            kind: TaskStateCommandKind::PauseItems,
                            item_ids: vec!["item-1".to_owned()],
                        },
                        event_id: "concurrent-pause".to_owned(),
                        occurred_at: "2026-12-15T00:00:02.500Z".to_owned(),
                    })
                    .unwrap();
            }
        })
        .expect("finish_runtime must retry RevisionConflict and settle item-1");
        assert_eq!(updated.completed_item_ids, vec!["item-1".to_owned()]);
        assert_eq!(updated.failed_item_ids, vec!["item-2".to_owned()]);
        assert!(updated.active_item_ids.is_empty());
        assert_eq!(updated.status, TaskLifecycleStatus::Failed);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_gate_forwards_immediately_when_planned_total_bytes_appears() {
        let mut gate = ProgressForwardingGate::default();
        let t0 = Instant::now();
        let pre_plan = DownloadItemProgress {
            task_id: "t-plan".to_owned(),
            item_id: "i-plan".to_owned(),
            status: DownloadItemStatus::Active,
            bytes_completed: 195_035_136,
            total_bytes: None,
            bytes_per_second: 1_500_000.0,
            attempt: 1,
            updated_at: "2026-12-16T00:00:00Z".to_owned(),
        };
        assert!(gate.should_forward(&pre_plan, t0));

        // Same millisecond: without total_bytes, throttled.
        let pre_plan_second = DownloadItemProgress {
            bytes_completed: 197_856_346,
            ..pre_plan.clone()
        };
        assert!(!gate.should_forward(&pre_plan_second, t0));

        // Same millisecond: execution plan attaches total_bytes -> must forward immediately.
        let post_plan = DownloadItemProgress {
            bytes_completed: 197_856_346,
            total_bytes: Some(1_591_956_265),
            ..pre_plan
        };
        assert!(gate.should_forward(&post_plan, t0));
        // Duplicate unchanged total_bytes inside interval stays throttled cleanly.
        assert!(!gate.should_forward(&post_plan, t0));
    }

    #[test]
    fn bhoonidhi_tasks_cap_effective_base_concurrency_to_one() {
        assert_eq!(effective_base_concurrency(true, 4), 1);
        assert_eq!(effective_base_concurrency(true, 2), 1);
        assert_eq!(effective_base_concurrency(true, 1), 1);
        assert_eq!(effective_base_concurrency(true, 0), 0);
        assert_eq!(effective_base_concurrency(false, 4), 4);
        assert_eq!(effective_base_concurrency(false, 2), 2);
        // Cross-task serialization: second Bhoonidhi task gets 0 slots while another is active.
        assert_eq!(effective_bhoonidhi_base_concurrency(true, 4, 1), 0);
        assert_eq!(effective_bhoonidhi_base_concurrency(true, 4, 2), 0);
        assert_eq!(effective_bhoonidhi_base_concurrency(true, 4, 0), 1);
        // Non-Bhoonidhi tasks remain unaffected by active Bhoonidhi work.
        assert_eq!(effective_bhoonidhi_base_concurrency(false, 4, 1), 4);
    }

    #[test]
    fn orbit_wake_duration_saturates_when_clock_advances() {
        let mut gate = OrbitRecheckGate::default();
        gate.entries.insert(
            ("task-1".to_owned(), "item-1".to_owned()),
            OrbitRecheckEntry {
                task_id: "task-1".to_owned(),
                item_id: "item-1".to_owned(),
                scene_id: "scene-1".to_owned(),
                acquisition_at: "2026-10-01T00:00:00Z".to_owned(),
                attempt: 1,
                next_check_at: 100,
                waiting: true,
            },
        );
        assert_eq!(orbit_wake_duration(&gate, 95), Some(Duration::from_secs(5)));
        assert_eq!(orbit_wake_duration(&gate, 100), None);
        assert_eq!(orbit_wake_duration(&gate, 105), None);
        assert_eq!(orbit_wake_duration(&gate, u64::MAX), None);
    }

    #[test]
    fn tail_retries_reconcile_short_circuits_when_empty_and_uses_scalar_query() {
        let db = std::env::temp_dir().join(format!(
            "insar-tail-retry-empty-{}-{}.sqlite3",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = TaskStore::open(&db).expect("open store");
        let mut book = TailRetryBookkeeping::default();
        assert!(book.entries.is_empty());
        // Must return immediately without touching any task rows or task_events.
        book.reconcile(&store, &[]);
        assert_eq!(latest_user_retry_sequence(&store, "nonexistent-task"), None);
        drop(store);
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn drop_on_wedged_scheduler_is_bounded_and_stop_token_signals_independently() {
        struct BlockingWorker {
            started: Mutex<Option<std::sync::mpsc::Sender<()>>>,
            cancelled: Arc<AtomicBool>,
            release: Arc<(Mutex<bool>, Condvar)>,
        }
        impl DownloadWorker for BlockingWorker {
            fn execute(
                &self,
                work: DownloadWork,
                control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                if let Some(tx) = self.started.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let (m, cv) = &*self.release;
                let mut done = m.lock().unwrap();
                while !*done {
                    if control.is_cancelled() {
                        self.cancelled.store(true, Ordering::SeqCst);
                    }
                    let (guard, _) = cv.wait_timeout(done, Duration::from_millis(10)).unwrap();
                    done = guard;
                }
                DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Interrupted,
                    destination: work.task.output_root.join("item-1"),
                    bytes_written: 0,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-10-01T00:00:02Z".to_owned(),
                }
            }
        }

        let db = std::env::temp_dir().join(format!(
            "insar-drop-bounded-{}-{}.sqlite3",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = std::env::temp_dir().join(format!(
            "insar-drop-bounded-out-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = TaskStore::open(&db).expect("open store");
        let item = insar_core::SnapshotItem {
            item_id: "item-1".to_owned(),
            provider_id: "test.provider".to_owned(),
            display_name: "item-1".to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: serde_json::Map::new(),
            payload: serde_json::Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "b1".to_owned(),
                    provider_id: "test.provider".to_owned(),
                    created_at: "2026-10-01T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: vec![item],
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "b1".to_owned(),
                    checked_item_ids: vec!["item-1".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .expect("save batch");
        store
            .create_task(&insar_core::StoreCreateTaskRequest {
                task_id: "t1".to_owned(),
                batch_id: "b1".to_owned(),
                selected_item_ids: vec!["item-1".to_owned()],
                checked_item_ids: vec!["item-1".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.clone(),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-10-01T00:00:01Z".to_owned(),
            })
            .expect("create task");
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let worker = Arc::new(BlockingWorker {
            started: Mutex::new(Some(started_tx)),
            cancelled: Arc::clone(&cancelled),
            release: Arc::clone(&release),
        });
        let scheduler = DownloadScheduler::start_with_store(
            Arc::new(Mutex::new(store)),
            worker,
            Duration::from_millis(10),
        );
        scheduler.wake();
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker started");

        let token = scheduler.stop_token();
        token.signal_stop();
        let cancel_deadline = Instant::now() + Duration::from_secs(1);
        while !cancelled.load(Ordering::SeqCst) && Instant::now() < cancel_deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            cancelled.load(Ordering::SeqCst),
            "stop_token must cancel worker independently of runtime mutex"
        );

        // Timed-out shutdown paths mark fast_drop so Drop exits within ~100ms.
        token.signal_fast_drop();
        let drop_start = Instant::now();
        drop(scheduler);
        let drop_elapsed = drop_start.elapsed();
        assert!(
            drop_elapsed < Duration::from_millis(500),
            "fast Drop on wedged DownloadScheduler must be bounded ({drop_elapsed:?})"
        );

        {
            let (m, cv) = &*release;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        let _ = std::fs::remove_file(db);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn normal_drop_waits_past_fast_budget_without_detaching() {
        struct DelayedCancelWorker {
            started: Mutex<Option<std::sync::mpsc::Sender<()>>>,
            exited: Arc<AtomicBool>,
        }
        impl DownloadWorker for DelayedCancelWorker {
            fn execute(
                &self,
                work: DownloadWork,
                control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                if let Some(tx) = self.started.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                while !control.is_cancelled() {
                    thread::sleep(Duration::from_millis(10));
                }
                // Exceed the 100ms fast-drop timeout so normal Drop must use
                // its bounded 2s budget and wait cleanly instead of detaching.
                thread::sleep(Duration::from_millis(200));
                self.exited.store(true, Ordering::SeqCst);
                DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Interrupted,
                    destination: work.task.output_root.join("item-1"),
                    bytes_written: 0,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-10-01T00:00:02Z".to_owned(),
                }
            }
        }

        let db = std::env::temp_dir().join(format!(
            "insar-normal-drop-{}-{}.sqlite3",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = std::env::temp_dir().join(format!(
            "insar-normal-drop-out-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = TaskStore::open(&db).expect("open store");
        let item = insar_core::SnapshotItem {
            item_id: "item-1".to_owned(),
            provider_id: "test.provider".to_owned(),
            display_name: "item-1".to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: serde_json::Map::new(),
            payload: serde_json::Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "b1".to_owned(),
                    provider_id: "test.provider".to_owned(),
                    created_at: "2026-10-01T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: vec![item],
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "b1".to_owned(),
                    checked_item_ids: vec!["item-1".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .expect("save batch");
        store
            .create_task(&insar_core::StoreCreateTaskRequest {
                task_id: "t1".to_owned(),
                batch_id: "b1".to_owned(),
                selected_item_ids: vec!["item-1".to_owned()],
                checked_item_ids: vec!["item-1".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.clone(),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-10-01T00:00:01Z".to_owned(),
            })
            .expect("create task");
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let exited = Arc::new(AtomicBool::new(false));
        let worker = Arc::new(DelayedCancelWorker {
            started: Mutex::new(Some(started_tx)),
            exited: Arc::clone(&exited),
        });
        let scheduler = DownloadScheduler::start_with_store(
            Arc::new(Mutex::new(store)),
            worker,
            Duration::from_millis(10),
        );
        scheduler.wake();
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker started");
        let done = Arc::clone(&scheduler.coordinator_done);

        let drop_start = Instant::now();
        drop(scheduler);
        let drop_elapsed = drop_start.elapsed();
        assert!(
            exited.load(Ordering::SeqCst),
            "normal Drop must wait for worker exit instead of detaching after 100ms ({drop_elapsed:?})"
        );
        assert!(
            *done.0.lock().unwrap(),
            "normal Drop must wait for coordinator completion ({drop_elapsed:?})"
        );
        assert!(
            drop_elapsed < Duration::from_secs(2),
            "normal Drop must stay within the 2s bounded budget ({drop_elapsed:?})"
        );
        std::fs::remove_file(&db).expect("remove db immediately after clean Drop");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scheduler_cleans_up_task_lookahead_tokens_on_completed_failed_and_cancelled_terminal_states()
    {
        struct LookaheadLifecycleWorker {
            tokens: Mutex<std::collections::HashSet<String>>,
            cancelled_calls: Mutex<Vec<String>>,
            cancel_gate_started: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        }

        impl DownloadWorker for LookaheadLifecycleWorker {
            fn notify_queued_lookahead(&self, task_id: &str, queued_work: &[DownloadWork]) {
                if !queued_work.is_empty() {
                    self.tokens.lock().unwrap().insert(task_id.to_owned());
                }
            }

            fn cancel_task_lookahead(&self, task_id: &str) {
                self.tokens.lock().unwrap().remove(task_id);
                self.cancelled_calls
                    .lock()
                    .unwrap()
                    .push(task_id.to_owned());
            }

            fn execute(
                &self,
                work: DownloadWork,
                control: WorkerControl,
                _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
            ) -> DownloadItemResult {
                let destination = work.task.output_root.join(&work.item.item_id);
                if work.task.task_id == "task-cancel" {
                    if let Some(tx) = self.cancel_gate_started.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while !control.is_cancelled() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    return DownloadItemResult {
                        task_id: work.task.task_id,
                        item_id: work.item.item_id,
                        outcome: DownloadOutcome::Cancelled,
                        destination,
                        bytes_written: 0,
                        attempt_count: 1,
                        failure: None,
                        finished_at: timestamp_now(),
                    };
                }
                if work.task.task_id == "task-fail" {
                    // Give coordinator one scheduling tick to observe queued item 2 before failing.
                    std::thread::sleep(Duration::from_millis(15));
                    return DownloadItemResult {
                        task_id: work.task.task_id,
                        item_id: work.item.item_id,
                        outcome: DownloadOutcome::Failed,
                        destination,
                        bytes_written: 0,
                        attempt_count: 1,
                        failure: Some(insar_core::DownloadFailure {
                            code: "DL004".to_owned(),
                            reason_zh: "non-retryable test failure".to_owned(),
                            retryable: false,
                        }),
                        finished_at: timestamp_now(),
                    };
                }
                std::thread::sleep(Duration::from_millis(10));
                DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Completed,
                    destination,
                    bytes_written: 128,
                    attempt_count: 1,
                    failure: None,
                    finished_at: timestamp_now(),
                }
            }
        }

        fn make_burst_item(id: &str) -> insar_core::SnapshotItem {
            insar_core::SnapshotItem {
                item_id: id.to_owned(),
                provider_id: "asf.catalog".to_owned(),
                display_name: id.to_owned(),
                acquisition_datetime: None,
                footprint_geojson: None,
                metadata: serde_json::Map::new(),
                payload: serde_json::json!({
                    "burst_asset": true,
                    "asset_role": "primary",
                })
                .as_object()
                .unwrap()
                .clone(),
                asset_access: None,
                execution_policy: Some(insar_core::AssetExecutionPolicy {
                    authority: insar_core::AssetExecutionAuthority::ResolverAuthoritative,
                    policy_id: "asf.sentinel-1.burst.asset.v1".to_owned(),
                    collection_profile_id: Some("asf.sentinel-1.burst.v1".to_owned()),
                }),
            }
        }

        let root = std::env::temp_dir().join(format!(
            "insar-sched-lookahead-cleanup-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db = root.join("tasks.sqlite3");
        let mut store = TaskStore::open(&db).expect("open store");
        let candidates = vec![make_burst_item("b1"), make_burst_item("b2")];
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-burst".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-12-21T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates,
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "batch-burst".to_owned(),
                    checked_item_ids: vec!["b1".to_owned(), "b2".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .expect("save batch");

        for (idx, task_id) in ["task-complete", "task-fail", "task-cancel"]
            .iter()
            .enumerate()
        {
            store
                .create_task(&insar_core::StoreCreateTaskRequest {
                    task_id: (*task_id).to_owned(),
                    batch_id: "batch-burst".to_owned(),
                    selected_item_ids: vec!["b1".to_owned(), "b2".to_owned()],
                    checked_item_ids: vec!["b1".to_owned(), "b2".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    output_root: root.join(task_id),
                    layout: insar_core::DownloadLayout::Direct,
                    concurrency: 1,
                    created_at: format!("2026-12-21T00:00:0{}Z", idx + 1),
                })
                .expect("create task");
        }

        let shared_store = Arc::new(Mutex::new(store));
        let (cancel_started_tx, cancel_started_rx) = std::sync::mpsc::channel();
        let worker = Arc::new(LookaheadLifecycleWorker {
            tokens: Mutex::new(std::collections::HashSet::new()),
            cancelled_calls: Mutex::new(Vec::new()),
            cancel_gate_started: Mutex::new(Some(cancel_started_tx)),
        });
        let scheduler = DownloadScheduler::start_with_store(
            Arc::clone(&shared_store),
            Arc::clone(&worker) as Arc<dyn DownloadWorker>,
            Duration::from_millis(10),
        );
        scheduler.wake();

        cancel_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("task-cancel item started");
        {
            let mut guard = shared_store.lock().unwrap();
            let rt = guard
                .load_scheduler_control_runtime("task-cancel")
                .expect("load runtime")
                .expect("runtime exists");
            guard
                .update_task(&StoreUpdateTaskRequest {
                    task_id: "task-cancel".to_owned(),
                    expected_revision: rt.revision,
                    command: StoreTaskCommand {
                        kind: TaskStateCommandKind::CancelTask,
                        item_ids: vec![],
                    },
                    event_id: "evt-cancel-task".to_owned(),
                    occurred_at: timestamp_now(),
                })
                .expect("cancel task");
        }
        scheduler.wake();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let all_terminal = {
                let guard = shared_store.lock().unwrap();
                [
                    ("task-complete", TaskLifecycleStatus::Completed),
                    ("task-fail", TaskLifecycleStatus::Failed),
                    ("task-cancel", TaskLifecycleStatus::Cancelled),
                ]
                .iter()
                .all(|(tid, expected)| {
                    guard
                        .load_scheduler_control_runtime(tid)
                        .ok()
                        .flatten()
                        .is_some_and(|rt| rt.status == *expected)
                })
            };
            let leaked = worker.tokens.lock().unwrap().clone();
            if all_terminal && leaked.is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for terminal lookahead cleanup; all_terminal={all_terminal}, leaked_tokens={leaked:?}"
            );
            std::thread::sleep(Duration::from_millis(15));
        }

        let cancelled_calls = worker.cancelled_calls.lock().unwrap().clone();
        for tid in ["task-complete", "task-fail", "task-cancel"] {
            assert!(
                cancelled_calls.iter().any(|c| c == tid),
                "expected cancel_task_lookahead({tid}) on terminal transition, got {cancelled_calls:?}"
            );
        }
        assert!(worker.tokens.lock().unwrap().is_empty());

        drop(scheduler);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn coalesced_progress_buffer_deduplicates_within_200ms_and_flushes_immediately_on_transitions()
    {
        let mut buffer = CoalescedProgressBuffer::default();
        let t0 = Instant::now();

        let make = |task: &str,
                    item: &str,
                    status: DownloadItemStatus,
                    bytes: u64,
                    total: Option<u64>,
                    bps: f64| DownloadItemProgress {
            task_id: task.to_owned(),
            item_id: item.to_owned(),
            status,
            bytes_completed: bytes,
            total_bytes: total,
            bytes_per_second: bps,
            attempt: 1,
            updated_at: "2026-12-23T00:00:00Z".to_owned(),
        };

        // First observation for an item flushes immediately (status/total appeared).
        assert!(buffer.push(
            make("t1", "i1", DownloadItemStatus::Active, 10, Some(100), 100.0),
            t0
        ));
        let drained = buffer.drain_batch();
        assert_eq!(drained.len(), 1);
        assert!(buffer.is_empty());

        // Steady-state Active updates within 200ms coalesce without immediate flush.
        assert!(!buffer.push(
            make("t1", "i1", DownloadItemStatus::Active, 20, Some(100), 100.0),
            t0 + Duration::from_millis(50)
        ));
        assert!(!buffer.push(
            make("t1", "i1", DownloadItemStatus::Active, 35, Some(100), 120.0),
            t0 + Duration::from_millis(120)
        ));
        assert!(!buffer.is_due(t0 + Duration::from_millis(249)));
        assert!(buffer.is_due(t0 + Duration::from_millis(250)));
        assert_eq!(
            buffer.next_flush_delay(t0 + Duration::from_millis(150)),
            Some(Duration::from_millis(100))
        );

        let drained = buffer.drain_batch();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].bytes_completed, 35);

        // Terminal bytes (bytes_completed >= total_bytes) flush immediately.
        assert!(buffer.push(
            make(
                "t1",
                "i1",
                DownloadItemStatus::Active,
                100,
                Some(100),
                100.0
            ),
            t0 + Duration::from_millis(300)
        ));
        let _ = buffer.drain_batch();

        // Transfer stopped (positive -> 0.0) flushes immediately.
        assert!(buffer.push(
            make("t1", "i1", DownloadItemStatus::Active, 100, Some(100), 0.0),
            t0 + Duration::from_millis(310)
        ));
        let _ = buffer.drain_batch();

        // Non-Active status flushes immediately.
        assert!(buffer.push(
            make("t1", "i1", DownloadItemStatus::Paused, 50, Some(100), 0.0),
            t0 + Duration::from_millis(320)
        ));
        let _ = buffer.drain_batch();

        // remove_item discards stale buffered progress so it cannot race Finished.
        assert!(buffer.push(
            make("t1", "i2", DownloadItemStatus::Active, 10, Some(100), 50.0),
            t0 + Duration::from_millis(330)
        ));
        let _ = buffer.drain_batch();
        assert!(!buffer.push(
            make("t1", "i2", DownloadItemStatus::Active, 40, Some(100), 50.0),
            t0 + Duration::from_millis(340)
        ));
        buffer.remove_item("t1", "i2");
        assert!(buffer.is_empty());
        assert_eq!(
            buffer.next_flush_delay(t0 + Duration::from_millis(350)),
            None
        );
    }

    #[test]
    fn save_scheduler_download_progress_batch_commits_multiple_items_and_skips_stale_tasks() {
        use insar_core::{
            DownloadLayout, FrozenSearchBatch, SnapshotItem, StoreCreateTaskRequest,
            StoreSearchBatchRequest,
        };
        let dir = std::env::temp_dir().join(format!(
            "insar-progress-batch-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("store.sqlite3");
        let mut store = TaskStore::open(&db_path).unwrap();
        let make_cand = |item_id: &str| SnapshotItem {
            item_id: item_id.to_owned(),
            provider_id: "asf.catalog".to_owned(),
            display_name: item_id.to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: serde_json::Map::new(),
            payload: serde_json::Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        let items: Vec<String> = (1..=8).map(|idx| format!("item-{idx}")).collect();
        store
            .save_search_batch(&StoreSearchBatchRequest {
                batch: FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "batch-coalesce".to_owned(),
                    provider_id: "asf.catalog".to_owned(),
                    created_at: "2026-12-23T00:00:00Z".to_owned(),
                    aoi_name: "fixture".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: items.iter().map(|id| make_cand(id)).collect(),
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "batch-coalesce".to_owned(),
                    checked_item_ids: vec![],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .unwrap();
        store
            .create_task(&StoreCreateTaskRequest {
                task_id: "task-coalesce".to_owned(),
                batch_id: "batch-coalesce".to_owned(),
                selected_item_ids: items.clone(),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 25,
                output_root: dir.join("out"),
                layout: DownloadLayout::Direct,
                concurrency: 8,
                created_at: "2026-12-23T00:00:00Z".to_owned(),
            })
            .unwrap();

        let mut buffer = CoalescedProgressBuffer::default();
        let now = Instant::now();
        for (idx, item_id) in items.iter().enumerate() {
            let _ = buffer.push(
                DownloadItemProgress {
                    task_id: "task-coalesce".to_owned(),
                    item_id: item_id.clone(),
                    status: DownloadItemStatus::Active,
                    bytes_completed: (idx as u64 + 1) * 1024,
                    total_bytes: Some(16_384),
                    bytes_per_second: 512_000.0,
                    attempt: 1,
                    updated_at: "2026-12-23T00:00:01Z".to_owned(),
                },
                now,
            );
        }
        // Include a stale/missing task entry to confirm it never aborts healthy siblings.
        let _ = buffer.push(
            DownloadItemProgress {
                task_id: "missing-task".to_owned(),
                item_id: "item-1".to_owned(),
                status: DownloadItemStatus::Active,
                bytes_completed: 512,
                total_bytes: Some(1024),
                bytes_per_second: 100.0,
                attempt: 1,
                updated_at: "2026-12-23T00:00:01Z".to_owned(),
            },
            now,
        );

        let persisted = buffer.flush(&mut store);
        assert_eq!(persisted, 8);
        assert!(buffer.is_empty());

        let snapshot = store.load_download_snapshot("task-coalesce").unwrap();
        assert_eq!(snapshot.progress.len(), 8);
        assert_eq!(snapshot.revision, 8);
        assert_eq!(snapshot.progress[0].item_id, "item-1");
        assert_eq!(snapshot.progress[0].bytes_completed, 1024);
        assert_eq!(snapshot.progress[7].item_id, "item-8");
        assert_eq!(snapshot.progress[7].bytes_completed, 8192);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn coalesced_progress_batch_never_overwrites_paused_cancelled_archived_or_results() {
        use insar_core::{
            DownloadLayout, DownloadOutcome, FrozenSearchBatch, SnapshotItem,
            StoreCreateTaskRequest, StoreSearchBatchRequest,
        };
        let dir = std::env::temp_dir().join(format!(
            "insar-progress-race-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("store.sqlite3");
        let mut store = TaskStore::open(&db_path).unwrap();
        let make_cand = |item_id: &str| SnapshotItem {
            item_id: item_id.to_owned(),
            provider_id: "asf.catalog".to_owned(),
            display_name: item_id.to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: serde_json::Map::new(),
            payload: serde_json::Map::new(),
            asset_access: None,
            execution_policy: None,
        };
        let create_task = |store: &mut TaskStore, task_id: &str, items: &[&str]| {
            let batch_id = format!("batch-{task_id}");
            store
                .save_search_batch(&StoreSearchBatchRequest {
                    batch: FrozenSearchBatch {
                        schema_version: 1,
                        batch_id: batch_id.clone(),
                        provider_id: "asf.catalog".to_owned(),
                        created_at: "2026-12-23T00:00:00Z".to_owned(),
                        aoi_name: "fixture".to_owned(),
                        aoi_geojson: None,
                        query: serde_json::Map::new(),
                        search_stats: None,
                        candidates: items.iter().map(|id| make_cand(id)).collect(),
                    },
                    workbench: insar_core::SearchWorkbenchState {
                        batch_id: batch_id.clone(),
                        checked_item_ids: vec![],
                        page_index: 0,
                        page_size: 25,
                        revision: 0,
                    },
                    activate_workbench: false,
                })
                .unwrap();
            store
                .create_task(&StoreCreateTaskRequest {
                    task_id: task_id.to_owned(),
                    batch_id,
                    selected_item_ids: items.iter().map(|s| (*s).to_owned()).collect(),
                    checked_item_ids: vec![],
                    page_index: 0,
                    page_size: 25,
                    output_root: dir.join(task_id),
                    layout: DownloadLayout::Direct,
                    concurrency: 2,
                    created_at: "2026-12-23T00:00:00Z".to_owned(),
                })
                .unwrap();
        };

        // task-healthy stays active; task-paused is paused; task-completed has a terminal result.
        create_task(&mut store, "task-healthy", &["i1"]);
        create_task(&mut store, "task-paused", &["i1"]);
        create_task(&mut store, "task-done", &["i1"]);
        let paused_snap = store.load_task("task-paused").unwrap().unwrap();
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "task-paused".to_owned(),
                expected_revision: paused_snap.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::PauseTask,
                    item_ids: vec![],
                },
                event_id: "race-pause-task".to_owned(),
                occurred_at: "2026-12-23T00:00:01Z".to_owned(),
            })
            .unwrap();
        store
            .save_scheduler_download_result(&DownloadItemResult {
                task_id: "task-done".to_owned(),
                item_id: "i1".to_owned(),
                outcome: DownloadOutcome::Completed,
                destination: dir.join("task-done/i1.zip"),
                bytes_written: 4096,
                attempt_count: 1,
                failure: None,
                finished_at: "2026-12-23T00:00:01Z".to_owned(),
            })
            .unwrap();

        let make_prog = |task: &str, item: &str, bytes: u64| DownloadItemProgress {
            task_id: task.to_owned(),
            item_id: item.to_owned(),
            status: DownloadItemStatus::Active,
            bytes_completed: bytes,
            total_bytes: Some(4096),
            bytes_per_second: 1024.0,
            attempt: 1,
            updated_at: "2026-12-23T00:00:02Z".to_owned(),
        };
        let batch = vec![
            make_prog("task-done", "i1", 100),
            make_prog("task-healthy", "i1", 2048),
            make_prog("task-paused", "i1", 512),
        ];
        let persisted = store
            .save_scheduler_download_progress_batch(&batch)
            .unwrap();
        assert_eq!(persisted, 1, "only healthy active task should persist");

        let done_snap = store.load_download_snapshot("task-done").unwrap();
        assert_eq!(
            done_snap.results.len(),
            1,
            "terminal result must not be deleted"
        );
        assert!(done_snap.progress.is_empty());

        let paused_dl = store.load_download_snapshot("task-paused").unwrap();
        assert!(
            paused_dl.progress.is_empty(),
            "paused task must not accept stale active progress"
        );

        let healthy_dl = store.load_download_snapshot("task-healthy").unwrap();
        assert_eq!(healthy_dl.progress.len(), 1);
        assert_eq!(healthy_dl.progress[0].bytes_completed, 2048);

        // Cancel + archive task-healthy via Store API and confirm batch skips it cleanly.
        let healthy_snap = store.load_task("task-healthy").unwrap().unwrap();
        let cancelled = store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "task-healthy".to_owned(),
                expected_revision: healthy_snap.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelItems,
                    item_ids: vec!["i1".to_owned()],
                },
                event_id: "race-cancel-task".to_owned(),
                occurred_at: "2026-12-23T00:00:03Z".to_owned(),
            })
            .unwrap();
        store
            .archive_task(&insar_core::StoreArchiveTaskRequest {
                task_id: "task-healthy".to_owned(),
                expected_revision: cancelled.runtime.revision,
                archived_at: "2026-12-23T00:00:04Z".to_owned(),
            })
            .unwrap();
        let persisted_after_archive = store
            .save_scheduler_download_progress_batch(&[make_prog("task-healthy", "i1", 3000)])
            .unwrap();
        assert_eq!(persisted_after_archive, 0);
        // Deleting history (tombstone) must also keep batch skipping cleanly.
        store
            .delete_history(&insar_core::StoreDeleteHistoryRequest {
                task_id: "task-healthy".to_owned(),
                deleted_at: "2026-12-23T00:00:05Z".to_owned(),
            })
            .unwrap();
        let persisted_after_delete = store
            .save_scheduler_download_progress_batch(&[make_prog("task-healthy", "i1", 3500)])
            .unwrap();
        assert_eq!(persisted_after_delete, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entering_verifying_frees_network_slot_without_completing_task_early() {
        use std::sync::Condvar;

        let root = std::env::temp_dir().join(format!(
            "insar-verify-slot-decouple-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let db = root.join("tasks.sqlite3");
        let mut store = TaskStore::open(&db).expect("open store");
        let items: Vec<insar_core::SnapshotItem> = ["item-1", "item-2"]
            .into_iter()
            .map(|id| insar_core::SnapshotItem {
                item_id: id.to_owned(),
                provider_id: "test.provider".to_owned(),
                display_name: id.to_owned(),
                acquisition_datetime: None,
                footprint_geojson: None,
                metadata: serde_json::Map::new(),
                payload: serde_json::Map::new(),
                asset_access: None,
                execution_policy: None,
            })
            .collect();
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "b1".to_owned(),
                    provider_id: "test.provider".to_owned(),
                    created_at: "2026-10-01T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: items,
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "b1".to_owned(),
                    checked_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .expect("save batch");
        store
            .create_task(&insar_core::StoreCreateTaskRequest {
                task_id: "t-verify".to_owned(),
                batch_id: "b1".to_owned(),
                selected_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                checked_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.clone(),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-10-01T00:00:01Z".to_owned(),
            })
            .expect("create task");
        drop(store);

        let item2_started = Arc::new((Mutex::new(false), Condvar::new()));
        let release_item1 = Arc::new((Mutex::new(false), Condvar::new()));
        let both_overlapped = Arc::new(AtomicBool::new(false));
        let item2_done_while_item1_verifying = Arc::new(AtomicBool::new(false));

        struct VerifyOverlapWorker {
            item2_started: Arc<(Mutex<bool>, Condvar)>,
            release_item1: Arc<(Mutex<bool>, Condvar)>,
            both_overlapped: Arc<AtomicBool>,
            item2_done_while_item1_verifying: Arc<AtomicBool>,
            store_path: std::path::PathBuf,
        }

        impl DownloadWorker for VerifyOverlapWorker {
            fn execute(
                &self,
                work: DownloadWork,
                _control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                if work.item.item_id == "item-1" {
                    // Signal that network transfer is complete and we entered disk verification.
                    notify_current_item_verifying();
                    // Wait until item-2 has actually started using the freed network slot.
                    let (lock, cv) = &*self.item2_started;
                    let mut started = lock.lock().unwrap();
                    let waited = cv
                        .wait_timeout_while(started, Duration::from_secs(5), |flag| !*flag)
                        .unwrap();
                    started = waited.0;
                    if *started {
                        self.both_overlapped.store(true, Ordering::SeqCst);
                    }
                    drop(started);
                    // Wait briefly so item-2 finishes first while item-1 is still verifying.
                    let (rlock, rcv) = &*self.release_item1;
                    let rel = rlock.lock().unwrap();
                    let _ = rcv
                        .wait_timeout_while(rel, Duration::from_secs(2), |flag| !*flag)
                        .unwrap();
                    if let Ok(store) = TaskStore::open(&self.store_path) {
                        if let Ok(Some(rt)) = store.load_scheduler_control_runtime("t-verify") {
                            if rt.status != TaskLifecycleStatus::Completed {
                                self.item2_done_while_item1_verifying
                                    .store(true, Ordering::SeqCst);
                            }
                        }
                    }
                } else {
                    {
                        let (lock, cv) = &*self.item2_started;
                        *lock.lock().unwrap() = true;
                        cv.notify_all();
                    }
                    {
                        let (rlock, rcv) = &*self.release_item1;
                        *rlock.lock().unwrap() = true;
                        rcv.notify_all();
                    }
                }
                DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Completed,
                    destination: work.task.output_root,
                    bytes_written: 128,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-10-01T00:00:02Z".to_owned(),
                }
            }
        }

        let shared_store = Arc::new(Mutex::new(TaskStore::open(&db).expect("reopen store")));
        let scheduler = DownloadScheduler::start_with_store(
            Arc::clone(&shared_store),
            Arc::new(VerifyOverlapWorker {
                item2_started: Arc::clone(&item2_started),
                release_item1: Arc::clone(&release_item1),
                both_overlapped: Arc::clone(&both_overlapped),
                item2_done_while_item1_verifying: Arc::clone(&item2_done_while_item1_verifying),
                store_path: db.clone(),
            }),
            Duration::from_millis(20),
        );
        scheduler.wake();

        let deadline = Instant::now() + Duration::from_secs(6);
        let final_status = loop {
            let status = shared_store
                .lock()
                .unwrap()
                .load_scheduler_control_runtime("t-verify")
                .unwrap()
                .map(|rt| rt.status);
            if status == Some(TaskLifecycleStatus::Completed) {
                break status;
            }
            if Instant::now() >= deadline {
                break status;
            }
            thread::sleep(Duration::from_millis(20));
        };
        drop(scheduler);

        assert!(
            both_overlapped.load(Ordering::SeqCst),
            "item-2 must start transferring while item-1 is blocked in verify phase despite concurrency=1"
        );
        assert!(
            item2_done_while_item1_verifying.load(Ordering::SeqCst),
            "task must not complete while item-1 is still verifying"
        );
        assert_eq!(final_status, Some(TaskLifecycleStatus::Completed));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reconcile_task_runtime_clears_single_item_cancelled_and_paused_prestarted_entries() {
        let mut pool = VerifyPoolState::default();
        let running = HashMap::new();
        let make_result = |item_id: &str| DownloadItemResult {
            task_id: "t-reconcile".to_owned(),
            item_id: item_id.to_owned(),
            outcome: DownloadOutcome::Failed,
            destination: std::path::PathBuf::from("/tmp/out"),
            bytes_written: 0,
            attempt_count: 1,
            failure: Some(DownloadFailure {
                code: "DL005".to_owned(),
                reason_zh: "stale failure".to_owned(),
                retryable: true,
            }),
            finished_at: "2026-12-29T00:00:00Z".to_owned(),
        };

        for id in ["c", "p", "q"] {
            let key = ("t-reconcile".to_owned(), id.to_owned());
            pool.prestarted.insert(key.clone());
            pool.deferred_finishes.insert(
                key,
                DeferredPrestartedFinish {
                    result: make_result(id),
                    snapshot: None,
                },
            );
        }

        let runtime = TaskRuntimeSnapshot {
            task_id: "t-reconcile".to_owned(),
            revision: 3,
            status: TaskLifecycleStatus::Running,
            concurrency: 2,
            task_paused: false,
            selected_item_ids: vec![
                "a".to_owned(),
                "c".to_owned(),
                "p".to_owned(),
                "q".to_owned(),
            ],
            checked_item_ids: vec![
                "a".to_owned(),
                "c".to_owned(),
                "p".to_owned(),
                "q".to_owned(),
            ],
            page_index: 0,
            page_size: 25,
            active_item_ids: vec!["a".to_owned()],
            paused_item_ids: vec!["p".to_owned()],
            queued_item_ids: vec!["q".to_owned()],
            completed_item_ids: vec![],
            failed_item_ids: vec![],
            skipped_item_ids: vec![],
            cancelled_item_ids: vec!["c".to_owned()],
            updated_at: "2026-12-29T00:00:00Z".to_owned(),
        };

        pool.reconcile_task_runtime("t-reconcile", &runtime, &running);

        assert_eq!(pool.prestarted_in_task("t-reconcile"), vec!["q".to_owned()]);
        assert!(!pool
            .deferred_finishes
            .contains_key(&("t-reconcile".to_owned(), "c".to_owned())));
        assert!(!pool
            .deferred_finishes
            .contains_key(&("t-reconcile".to_owned(), "p".to_owned())));
        assert!(pool
            .deferred_finishes
            .contains_key(&("t-reconcile".to_owned(), "q".to_owned())));
    }

    #[test]
    fn prestarted_orb002_finish_preserves_orbit_recheck_on_replay() {
        use std::sync::Condvar;

        let root = std::env::temp_dir().join(format!(
            "insar-prestarted-orb002-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let db = root.join("tasks.sqlite3");
        let mut store = TaskStore::open(&db).expect("open store");
        let items: Vec<insar_core::SnapshotItem> = ["orb-1", "orb-2"]
            .into_iter()
            .map(|id| insar_core::SnapshotItem {
                item_id: id.to_owned(),
                provider_id: "sentinel1.orbit".to_owned(),
                display_name: id.to_owned(),
                acquisition_datetime: Some(timestamp_now()),
                footprint_geojson: None,
                metadata: serde_json::Map::new(),
                payload: serde_json::Map::new(),
                asset_access: None,
                execution_policy: None,
            })
            .collect();
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "b-orb".to_owned(),
                    provider_id: "sentinel1.orbit".to_owned(),
                    created_at: "2026-10-01T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: items,
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "b-orb".to_owned(),
                    checked_item_ids: vec!["orb-1".to_owned(), "orb-2".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .expect("save batch");
        store
            .create_task(&insar_core::StoreCreateTaskRequest {
                task_id: "t-orb-prestart".to_owned(),
                batch_id: "b-orb".to_owned(),
                selected_item_ids: vec!["orb-1".to_owned(), "orb-2".to_owned()],
                checked_item_ids: vec!["orb-1".to_owned(), "orb-2".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.clone(),
                layout: insar_core::DownloadLayout::SentinelOrbitAuxPoeorb,
                concurrency: 1,
                created_at: "2026-10-01T00:00:01Z".to_owned(),
            })
            .expect("create orbit task");
        drop(store);

        let orb2_finished = Arc::new((Mutex::new(false), Condvar::new()));
        struct OrbPrestartWorker {
            orb2_finished: Arc<(Mutex<bool>, Condvar)>,
        }
        impl DownloadWorker for OrbPrestartWorker {
            fn execute(
                &self,
                work: DownloadWork,
                _control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                if work.item.item_id == "orb-1" {
                    notify_current_item_verifying();
                    let (lock, cv) = &*self.orb2_finished;
                    let guard = lock.lock().unwrap();
                    let _ = cv
                        .wait_timeout_while(guard, Duration::from_secs(5), |done| !*done)
                        .unwrap();
                    // Give coordinator a brief window to buffer orb-2 into deferred_finishes.
                    thread::sleep(Duration::from_millis(80));
                    DownloadItemResult {
                        task_id: work.task.task_id,
                        item_id: work.item.item_id,
                        outcome: DownloadOutcome::Completed,
                        destination: work.task.output_root,
                        bytes_written: 64,
                        attempt_count: 1,
                        failure: None,
                        finished_at: "2026-10-01T00:00:03Z".to_owned(),
                    }
                } else {
                    let (lock, cv) = &*self.orb2_finished;
                    *lock.lock().unwrap() = true;
                    cv.notify_all();
                    DownloadItemResult {
                        task_id: work.task.task_id,
                        item_id: work.item.item_id,
                        outcome: DownloadOutcome::Failed,
                        destination: work.task.output_root,
                        bytes_written: 0,
                        attempt_count: 1,
                        failure: Some(DownloadFailure {
                            code: "ORB002".to_owned(),
                            reason_zh: "精密轨道尚未发布".to_owned(),
                            retryable: true,
                        }),
                        finished_at: "2026-10-01T00:00:02Z".to_owned(),
                    }
                }
            }
        }

        let shared_store = Arc::new(Mutex::new(TaskStore::open(&db).expect("reopen store")));
        let scheduler = DownloadScheduler::start_with_store(
            Arc::clone(&shared_store),
            Arc::new(OrbPrestartWorker {
                orb2_finished: Arc::clone(&orb2_finished),
            }),
            Duration::from_millis(20),
        );
        scheduler.wake();

        let deadline = Instant::now() + Duration::from_secs(6);
        let final_rt = loop {
            let rt = shared_store
                .lock()
                .unwrap()
                .load_scheduler_control_runtime("t-orb-prestart")
                .unwrap();
            if let Some(ref snap) = rt {
                if snap.completed_item_ids.contains(&"orb-1".to_owned())
                    && (snap.queued_item_ids.contains(&"orb-2".to_owned())
                        || snap.failed_item_ids.contains(&"orb-2".to_owned()))
                {
                    break rt;
                }
            }
            if Instant::now() >= deadline {
                break rt;
            }
            thread::sleep(Duration::from_millis(20));
        };
        drop(scheduler);

        let rt = final_rt.expect("runtime must exist");
        assert!(
            rt.completed_item_ids.contains(&"orb-1".to_owned()),
            "orb-1 must complete"
        );
        assert!(
            !rt.failed_item_ids.contains(&"orb-2".to_owned()),
            "prestarted ORB002 replay must not permanently fail orb-2: {:?}",
            rt
        );
        assert!(
            rt.queued_item_ids.contains(&"orb-2".to_owned()),
            "prestarted ORB002 replay must requeue orb-2 for orbit_recheck: {:?}",
            rt
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prestarted_nisar_v2_freeze_eligibility_and_legacy_v1_skip() {
        let mut pool = VerifyPoolState::default();
        pool.prestarted
            .insert(("t-nisar".to_owned(), "q-prestarted".to_owned()));
        pool.prestarted
            .insert(("t-nisar".to_owned(), "p-paused".to_owned()));
        pool.prestarted
            .insert(("t-nisar".to_owned(), "c-cancelled".to_owned()));

        let base_runtime = TaskRuntimeSnapshot {
            task_id: "t-nisar".to_owned(),
            revision: 3,
            status: TaskLifecycleStatus::Running,
            concurrency: 1,
            task_paused: false,
            selected_item_ids: vec![
                "a-active".to_owned(),
                "q-prestarted".to_owned(),
                "q-plain".to_owned(),
                "p-paused".to_owned(),
                "c-cancelled".to_owned(),
                "done".to_owned(),
            ],
            checked_item_ids: vec![
                "a-active".to_owned(),
                "q-prestarted".to_owned(),
                "q-plain".to_owned(),
                "p-paused".to_owned(),
                "c-cancelled".to_owned(),
                "done".to_owned(),
            ],
            page_index: 0,
            page_size: 25,
            active_item_ids: vec!["a-active".to_owned()],
            queued_item_ids: vec!["q-prestarted".to_owned(), "q-plain".to_owned()],
            paused_item_ids: vec!["p-paused".to_owned()],
            cancelled_item_ids: vec!["c-cancelled".to_owned()],
            completed_item_ids: vec!["done".to_owned()],
            failed_item_ids: vec![],
            skipped_item_ids: vec![],
            updated_at: "2026-12-29T00:00:00Z".to_owned(),
        };

        assert!(is_active_or_prestarted_item_for_nisar_freeze(
            &base_runtime,
            &pool,
            "t-nisar",
            "a-active"
        ));
        assert!(is_active_or_prestarted_item_for_nisar_freeze(
            &base_runtime,
            &pool,
            "t-nisar",
            "q-prestarted"
        ));
        // Queued item NOT registered in verify_pool.prestarted stays rejected.
        assert!(!is_active_or_prestarted_item_for_nisar_freeze(
            &base_runtime,
            &pool,
            "t-nisar",
            "q-plain"
        ));
        // Paused, cancelled, completed items stay strictly rejected even if in prestarted.
        assert!(!is_active_or_prestarted_item_for_nisar_freeze(
            &base_runtime,
            &pool,
            "t-nisar",
            "p-paused"
        ));
        assert!(!is_active_or_prestarted_item_for_nisar_freeze(
            &base_runtime,
            &pool,
            "t-nisar",
            "c-cancelled"
        ));
        assert!(!is_active_or_prestarted_item_for_nisar_freeze(
            &base_runtime,
            &pool,
            "t-nisar",
            "done"
        ));
        // Task pause rejects both active and prestarted items.
        let mut paused_task = base_runtime.clone();
        paused_task.task_paused = true;
        assert!(!is_active_or_prestarted_item_for_nisar_freeze(
            &paused_task,
            &pool,
            "t-nisar",
            "q-prestarted"
        ));
        assert!(!is_active_or_prestarted_item_for_nisar_freeze(
            &paused_task,
            &pool,
            "t-nisar",
            "a-active"
        ));

        // Legacy V1 delivery_kind check matches only "remote_derived_subset", not V2.
        let make_item = |id: &str, delivery_kind: Option<&str>| {
            let mut metadata = serde_json::Map::new();
            if let Some(kind) = delivery_kind {
                metadata.insert("delivery_kind".to_owned(), serde_json::json!(kind));
            }
            insar_core::SnapshotItem {
                item_id: id.to_owned(),
                provider_id: "asf.nasa.earthdata".to_owned(),
                display_name: id.to_owned(),
                acquisition_datetime: None,
                footprint_geojson: None,
                metadata,
                payload: serde_json::Map::new(),
                asset_access: None,
                execution_policy: None,
            }
        };
        let task = FrozenTaskSnapshot {
            schema_version: 1,
            task_id: "t-nisar".to_owned(),
            batch_id: "b-nisar".to_owned(),
            provider_id: "asf.nasa.earthdata".to_owned(),
            created_at: "2026-12-29T00:00:00Z".to_owned(),
            aoi_name: "aoi".to_owned(),
            aoi_geojson: None,
            query: serde_json::Map::new(),
            output_root: std::env::temp_dir(),
            layout: insar_core::DownloadLayout::Direct,
            operation: None,
            orbit_association: None,
            candidates: vec![
                make_item("v1", Some("remote_derived_subset")),
                make_item("v2", Some("remote_derived_subset_v2")),
                make_item("plain", None),
            ],
            initial_selected_item_ids: vec!["v1".to_owned(), "v2".to_owned(), "plain".to_owned()],
        };
        assert!(is_legacy_nisar_subset_v1_item(&task, "v1"));
        assert!(!is_legacy_nisar_subset_v1_item(&task, "v2"));
        assert!(!is_legacy_nisar_subset_v1_item(&task, "plain"));
    }

    #[test]
    fn legacy_nisar_v1_does_not_prestart_concurrently_while_verifying() {
        let root = std::env::temp_dir().join(format!(
            "insar-legacy-v1-no-prestart-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("tasks.sqlite");
        let mut store = TaskStore::open(&db).unwrap();
        let items: Vec<insar_core::SnapshotItem> = ["v1-1", "v1-2"]
            .into_iter()
            .map(|id| {
                let mut metadata = serde_json::Map::new();
                metadata.insert(
                    "delivery_kind".to_owned(),
                    serde_json::json!("remote_derived_subset"),
                );
                insar_core::SnapshotItem {
                    item_id: id.to_owned(),
                    provider_id: "asf.nasa.earthdata".to_owned(),
                    display_name: id.to_owned(),
                    acquisition_datetime: None,
                    footprint_geojson: None,
                    metadata,
                    payload: serde_json::Map::new(),
                    asset_access: None,
                    execution_policy: None,
                }
            })
            .collect();
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "b-v1".to_owned(),
                    provider_id: "asf.nasa.earthdata".to_owned(),
                    created_at: "2026-12-29T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: items,
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "b-v1".to_owned(),
                    checked_item_ids: vec!["v1-1".to_owned(), "v1-2".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .unwrap();
        store
            .create_task(&insar_core::StoreCreateTaskRequest {
                task_id: "t-v1-serial".to_owned(),
                batch_id: "b-v1".to_owned(),
                selected_item_ids: vec!["v1-1".to_owned(), "v1-2".to_owned()],
                checked_item_ids: vec!["v1-1".to_owned(), "v1-2".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.clone(),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-12-29T00:00:01Z".to_owned(),
            })
            .unwrap();
        drop(store);

        let active_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        struct SerialV1Worker {
            active_count: Arc<std::sync::atomic::AtomicUsize>,
            max_concurrent: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl DownloadWorker for SerialV1Worker {
            fn execute(
                &self,
                work: DownloadWork,
                _control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                let now = self.active_count.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_concurrent.fetch_max(now, Ordering::SeqCst);
                if work.item.item_id == "v1-1" {
                    // Even if notifying verifying, legacy V1 must NOT prestart v1-2.
                    notify_current_item_verifying();
                    thread::sleep(Duration::from_millis(250));
                }
                self.active_count.fetch_sub(1, Ordering::SeqCst);
                DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Completed,
                    destination: work.task.output_root,
                    bytes_written: 128,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-12-29T00:00:02Z".to_owned(),
                }
            }
        }

        let shared_store = Arc::new(Mutex::new(TaskStore::open(&db).unwrap()));
        let scheduler = DownloadScheduler::start_with_store(
            Arc::clone(&shared_store),
            Arc::new(SerialV1Worker {
                active_count: Arc::clone(&active_count),
                max_concurrent: Arc::clone(&max_concurrent),
            }),
            Duration::from_millis(20),
        );
        scheduler.wake();

        let deadline = Instant::now() + Duration::from_secs(6);
        let completed = loop {
            let rt = shared_store
                .lock()
                .unwrap()
                .load_scheduler_control_runtime("t-v1-serial")
                .unwrap();
            if let Some(ref snap) = rt {
                if snap.status == TaskLifecycleStatus::Completed {
                    break true;
                }
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(20));
        };
        drop(scheduler);
        assert!(completed, "legacy V1 task must complete");
        assert_eq!(
            max_concurrent.load(Ordering::SeqCst),
            1,
            "legacy V1 task must never prestart concurrently"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn paused_task_with_prestarted_worker_exits_quietly_and_resumes_cleanly() {
        let root = std::env::temp_dir().join(format!(
            "insar-pause-prestarted-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("tasks.sqlite");
        let mut store = TaskStore::open(&db).unwrap();
        let items: Vec<insar_core::SnapshotItem> = ["item-1", "item-2"]
            .into_iter()
            .map(|id| insar_core::SnapshotItem {
                item_id: id.to_owned(),
                provider_id: "test.provider".to_owned(),
                display_name: id.to_owned(),
                acquisition_datetime: None,
                footprint_geojson: None,
                metadata: serde_json::Map::new(),
                payload: serde_json::Map::new(),
                asset_access: None,
                execution_policy: None,
            })
            .collect();
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "b-pause".to_owned(),
                    provider_id: "test.provider".to_owned(),
                    created_at: "2026-12-29T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: items,
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "b-pause".to_owned(),
                    checked_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .unwrap();
        store
            .create_task(&insar_core::StoreCreateTaskRequest {
                task_id: "t-pause-pre".to_owned(),
                batch_id: "b-pause".to_owned(),
                selected_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                checked_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.clone(),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-12-29T00:00:01Z".to_owned(),
            })
            .unwrap();
        drop(store);

        let item1_paused_once = Arc::new(AtomicBool::new(false));
        let item2_started = Arc::new(AtomicBool::new(false));
        let item2_first_cancelled = Arc::new(AtomicBool::new(false));
        struct PausePrestartedWorker {
            item1_paused_once: Arc<AtomicBool>,
            item2_started: Arc<AtomicBool>,
            item2_first_cancelled: Arc<AtomicBool>,
        }
        impl DownloadWorker for PausePrestartedWorker {
            fn execute(
                &self,
                work: DownloadWork,
                control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                if work.item.item_id == "item-1" {
                    if !self.item1_paused_once.swap(true, Ordering::SeqCst) {
                        notify_current_item_verifying();
                        while !control.is_cancelled() && !control.is_paused() {
                            thread::sleep(Duration::from_millis(10));
                        }
                        let outcome = if control.is_cancelled() {
                            DownloadOutcome::Cancelled
                        } else {
                            DownloadOutcome::Interrupted
                        };
                        return DownloadItemResult {
                            task_id: work.task.task_id,
                            item_id: work.item.item_id,
                            outcome,
                            destination: work.task.output_root,
                            bytes_written: 64,
                            attempt_count: 1,
                            failure: None,
                            finished_at: "2026-12-29T00:00:02Z".to_owned(),
                        };
                    }
                    return DownloadItemResult {
                        task_id: work.task.task_id,
                        item_id: work.item.item_id,
                        outcome: DownloadOutcome::Completed,
                        destination: work.task.output_root,
                        bytes_written: 64,
                        attempt_count: 2,
                        failure: None,
                        finished_at: "2026-12-29T00:00:03Z".to_owned(),
                    };
                }
                if !self.item2_started.swap(true, Ordering::SeqCst) {
                    while !control.is_cancelled() {
                        thread::sleep(Duration::from_millis(10));
                    }
                    self.item2_first_cancelled.store(true, Ordering::SeqCst);
                    return DownloadItemResult {
                        task_id: work.task.task_id,
                        item_id: work.item.item_id,
                        outcome: DownloadOutcome::Cancelled,
                        destination: work.task.output_root,
                        bytes_written: 0,
                        attempt_count: 1,
                        failure: None,
                        finished_at: "2026-12-29T00:00:02Z".to_owned(),
                    };
                }
                DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Completed,
                    destination: work.task.output_root,
                    bytes_written: 128,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-12-29T00:00:03Z".to_owned(),
                }
            }
        }

        let shared_store = Arc::new(Mutex::new(TaskStore::open(&db).unwrap()));
        let scheduler = DownloadScheduler::start_with_store(
            Arc::clone(&shared_store),
            Arc::new(PausePrestartedWorker {
                item1_paused_once: Arc::clone(&item1_paused_once),
                item2_started: Arc::clone(&item2_started),
                item2_first_cancelled: Arc::clone(&item2_first_cancelled),
            }),
            Duration::from_millis(15),
        );
        scheduler.wake();

        let started_deadline = Instant::now() + Duration::from_secs(5);
        while !item2_started.load(Ordering::SeqCst) {
            assert!(Instant::now() < started_deadline, "item-2 must prestart");
            thread::sleep(Duration::from_millis(10));
        }

        // User pauses the task while item-2 is prestarted.
        let rev = {
            let mut s = shared_store.lock().unwrap();
            let rt = s
                .load_scheduler_control_runtime("t-pause-pre")
                .unwrap()
                .unwrap();
            s.update_task(&StoreUpdateTaskRequest {
                task_id: "t-pause-pre".to_owned(),
                expected_revision: rt.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::PauseTask,
                    item_ids: vec![],
                },
                event_id: "t-pause-pre:pause".to_owned(),
                occurred_at: "2026-12-29T00:00:02Z".to_owned(),
            })
            .unwrap()
            .runtime
            .revision
        };
        scheduler.wake();

        let cancel_deadline = Instant::now() + Duration::from_secs(5);
        while !item2_first_cancelled.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < cancel_deadline,
                "pause must abort prestarted item-2 worker"
            );
            thread::sleep(Duration::from_millis(10));
        }
        // Allow coordinator to process the aborted prestart worker's Cancelled exit.
        thread::sleep(Duration::from_millis(120));

        let resume_rev = {
            let s = shared_store.lock().unwrap();
            let rt = s
                .load_scheduler_control_runtime("t-pause-pre")
                .unwrap()
                .unwrap();
            assert!(
                !rt.cancelled_item_ids.contains(&"item-2".to_owned()),
                "PauseTask must NEVER permanently cancel prestarted item-2: {rt:?}"
            );
            assert!(
                !rt.completed_item_ids.contains(&"item-2".to_owned()),
                "PauseTask must leave prestarted item-2 resumable: {rt:?}"
            );
            assert!(rt.task_paused);
            assert!(rt.revision >= rev);
            rt.revision
        };

        // Resuming the task (and item-1 if its Interrupted finish paused it)
        // must run and complete both item-1 and item-2 cleanly.
        {
            let mut s = shared_store.lock().unwrap();
            let rt = s
                .update_task(&StoreUpdateTaskRequest {
                    task_id: "t-pause-pre".to_owned(),
                    expected_revision: resume_rev,
                    command: StoreTaskCommand {
                        kind: TaskStateCommandKind::ResumeTask,
                        item_ids: vec![],
                    },
                    event_id: "t-pause-pre:resume".to_owned(),
                    occurred_at: "2026-12-29T00:00:03Z".to_owned(),
                })
                .unwrap()
                .runtime;
            if !rt.paused_item_ids.is_empty() {
                s.update_task(&StoreUpdateTaskRequest {
                    task_id: "t-pause-pre".to_owned(),
                    expected_revision: rt.revision,
                    command: StoreTaskCommand {
                        kind: TaskStateCommandKind::ResumeItems,
                        item_ids: rt.paused_item_ids.clone(),
                    },
                    event_id: "t-pause-pre:resume-items".to_owned(),
                    occurred_at: "2026-12-29T00:00:04Z".to_owned(),
                })
                .unwrap();
            }
        }
        scheduler.wake();

        let done_deadline = Instant::now() + Duration::from_secs(6);
        let completed = loop {
            let rt = shared_store
                .lock()
                .unwrap()
                .load_scheduler_control_runtime("t-pause-pre")
                .unwrap();
            if let Some(ref snap) = rt {
                if snap.status == TaskLifecycleStatus::Completed {
                    break true;
                }
            }
            if Instant::now() >= done_deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(20));
        };
        drop(scheduler);
        assert!(completed, "resumed task must complete both items");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_deferred_replay_fences_active_item_recovery_against_duplicate_spawn() {
        let root = std::env::temp_dir().join(format!(
            "insar-replay-fence-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("tasks.sqlite");
        let mut store = TaskStore::open(&db).unwrap();
        let items: Vec<insar_core::SnapshotItem> = ["item-1"]
            .into_iter()
            .map(|id| insar_core::SnapshotItem {
                item_id: id.to_owned(),
                provider_id: "test.provider".to_owned(),
                display_name: id.to_owned(),
                acquisition_datetime: None,
                footprint_geojson: None,
                metadata: serde_json::Map::new(),
                payload: serde_json::Map::new(),
                asset_access: None,
                execution_policy: None,
            })
            .collect();
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "b-fence".to_owned(),
                    provider_id: "test.provider".to_owned(),
                    created_at: "2026-12-29T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: items,
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "b-fence".to_owned(),
                    checked_item_ids: vec!["item-1".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .unwrap();
        store
            .create_task(&insar_core::StoreCreateTaskRequest {
                task_id: "t-fence".to_owned(),
                batch_id: "b-fence".to_owned(),
                selected_item_ids: vec!["item-1".to_owned()],
                checked_item_ids: vec!["item-1".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.clone(),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-12-29T00:00:01Z".to_owned(),
            })
            .unwrap();
        let stored = store.load_scheduler_task("t-fence").unwrap().unwrap();
        store
            .update_scheduler_runtime(&StoreUpdateTaskRequest {
                task_id: "t-fence".to_owned(),
                expected_revision: stored.runtime.revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::ActivateItems,
                    item_ids: vec!["item-1".to_owned()],
                },
                event_id: "t-fence:activate".to_owned(),
                occurred_at: "2026-12-29T00:00:02Z".to_owned(),
            })
            .unwrap();
        let active_stored = store.load_scheduler_task("t-fence").unwrap().unwrap();

        let spawn_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        struct CountingWorker {
            spawn_count: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl DownloadWorker for CountingWorker {
            fn execute(
                &self,
                work: DownloadWork,
                _control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                self.spawn_count.fetch_add(1, Ordering::SeqCst);
                DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Completed,
                    destination: work.task.output_root,
                    bytes_written: 1,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-12-29T00:00:03Z".to_owned(),
                }
            }
        }

        let worker: Arc<dyn DownloadWorker> = Arc::new(CountingWorker {
            spawn_count: Arc::clone(&spawn_count),
        });
        let (tx, _rx) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let mut running = HashMap::new();
        let finish_backoff = UnrecordedFinishBackoff::default();
        let mut scans = crate::local_scan::LocalScans::new(false, Arc::new(|_| {}));
        struct PlentyProbe;
        impl crate::disk_guard::FreeSpaceProbe for PlentyProbe {
            fn volume_space(&self, _path: &Path) -> Option<crate::disk_guard::VolumeSpace> {
                Some(crate::disk_guard::VolumeSpace {
                    free_bytes: 1 << 50,
                    total_bytes: 1 << 51,
                })
            }
            fn freshness_ttl(&self) -> Duration {
                Duration::from_secs(1)
            }
        }
        let mut disk = CoordinatorDiskGuard::new(Arc::new(PlentyProbe), stderr_disk_probe_log());
        let orbit_gate = OrbitRecheckGate::default();
        let mut tail_retries = TailRetryBookkeeping::default();
        let mut verify_pool = VerifyPoolState::default();
        verify_pool
            .pending_replays
            .insert(("t-fence".to_owned(), "item-1".to_owned()));

        // While item-1 has an in-flight deferred Finished replay, recovery must NOT spawn a duplicate.
        schedule_stored_task(
            &mut store,
            active_stored,
            &worker,
            &tx,
            &stopping,
            &mut running,
            DemTaskLimits::default(),
            &finish_backoff,
            &mut scans,
            &mut disk,
            &orbit_gate,
            0,
            &mut tail_retries,
            &mut verify_pool,
            0,
        );
        assert!(
            running.is_empty(),
            "active item with pending deferred replay must not spawn a duplicate worker"
        );
        assert_eq!(spawn_count.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prestarted_progress_preserves_disk_low_pause_without_sqlite_progress_write() {
        let root = std::env::temp_dir().join(format!(
            "insar-prestart-disk-low-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("tasks.sqlite");
        let mut store = TaskStore::open(&db).unwrap();
        let items: Vec<insar_core::SnapshotItem> = ["item-1", "item-2"]
            .into_iter()
            .map(|id| insar_core::SnapshotItem {
                item_id: id.to_owned(),
                provider_id: "test.provider".to_owned(),
                display_name: id.to_owned(),
                acquisition_datetime: None,
                footprint_geojson: None,
                metadata: serde_json::Map::new(),
                payload: serde_json::Map::new(),
                asset_access: None,
                execution_policy: None,
            })
            .collect();
        store
            .save_search_batch(&insar_core::StoreSearchBatchRequest {
                batch: insar_core::FrozenSearchBatch {
                    schema_version: 1,
                    batch_id: "b-disk".to_owned(),
                    provider_id: "test.provider".to_owned(),
                    created_at: "2026-12-29T00:00:00Z".to_owned(),
                    aoi_name: "aoi".to_owned(),
                    aoi_geojson: None,
                    query: serde_json::Map::new(),
                    search_stats: None,
                    candidates: items,
                },
                workbench: insar_core::SearchWorkbenchState {
                    batch_id: "b-disk".to_owned(),
                    checked_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                    page_index: 0,
                    page_size: 25,
                    revision: 0,
                },
                activate_workbench: false,
            })
            .unwrap();
        store
            .create_task(&insar_core::StoreCreateTaskRequest {
                task_id: "t-prestart-disk".to_owned(),
                batch_id: "b-disk".to_owned(),
                selected_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                checked_item_ids: vec!["item-1".to_owned(), "item-2".to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.clone(),
                layout: insar_core::DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-12-29T00:00:01Z".to_owned(),
            })
            .unwrap();
        drop(store);

        let low_flag = Arc::new(AtomicBool::new(false));
        struct SwitchableProbe {
            low: Arc<AtomicBool>,
        }
        impl crate::disk_guard::FreeSpaceProbe for SwitchableProbe {
            fn volume_space(&self, _path: &Path) -> Option<crate::disk_guard::VolumeSpace> {
                if self.low.load(Ordering::SeqCst) {
                    Some(crate::disk_guard::VolumeSpace {
                        free_bytes: 1024,
                        total_bytes: 1 << 40,
                    })
                } else {
                    Some(crate::disk_guard::VolumeSpace {
                        free_bytes: 1 << 50,
                        total_bytes: 1 << 51,
                    })
                }
            }
            fn freshness_ttl(&self) -> Duration {
                Duration::from_millis(20)
            }
        }

        let item2_started = Arc::new(AtomicBool::new(false));
        struct PrestartProgressWorker {
            item2_started: Arc<AtomicBool>,
            low_flag: Arc<AtomicBool>,
        }
        impl DownloadWorker for PrestartProgressWorker {
            fn execute(
                &self,
                work: DownloadWork,
                control: WorkerControl,
                progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                if work.item.item_id == "item-1" {
                    notify_current_item_verifying();
                    while !control.is_cancelled() && !control.is_paused() {
                        thread::sleep(Duration::from_millis(10));
                    }
                    return DownloadItemResult {
                        task_id: work.task.task_id,
                        item_id: work.item.item_id,
                        outcome: if control.is_cancelled() {
                            DownloadOutcome::Cancelled
                        } else {
                            DownloadOutcome::Interrupted
                        },
                        destination: work.task.output_root,
                        bytes_written: 0,
                        attempt_count: 1,
                        failure: None,
                        finished_at: "2026-12-29T00:00:02Z".to_owned(),
                    };
                }
                self.item2_started.store(true, Ordering::SeqCst);
                self.low_flag.store(true, Ordering::SeqCst);
                // Let the probe cache expire so coordinator refreshes the low value.
                while !control.is_cancelled() && !control.is_paused() {
                    progress(DownloadItemProgress {
                        task_id: work.task.task_id.clone(),
                        item_id: work.item.item_id.clone(),
                        bytes_completed: 64,
                        total_bytes: Some(1 << 30),
                        bytes_per_second: 1024.0,
                        status: insar_core::DownloadItemStatus::Active,
                        attempt: 1,
                        updated_at: "2026-12-29T00:00:02Z".to_owned(),
                    });
                    thread::sleep(Duration::from_millis(25));
                }
                DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id,
                    outcome: DownloadOutcome::Cancelled,
                    destination: work.task.output_root,
                    bytes_written: 0,
                    attempt_count: 1,
                    failure: None,
                    finished_at: "2026-12-29T00:00:03Z".to_owned(),
                }
            }
        }

        let shared_store = Arc::new(Mutex::new(TaskStore::open(&db).unwrap()));
        let scheduler = DownloadScheduler::start_with_store_and_free_space_probe(
            Arc::clone(&shared_store),
            Arc::new(PrestartProgressWorker {
                item2_started: Arc::clone(&item2_started),
                low_flag: Arc::clone(&low_flag),
            }),
            Duration::from_millis(15),
            Arc::new(SwitchableProbe {
                low: Arc::clone(&low_flag),
            }),
        );
        scheduler.wake();

        let deadline = Instant::now() + Duration::from_secs(5);
        let paused = loop {
            let rt = shared_store
                .lock()
                .unwrap()
                .load_scheduler_control_runtime("t-prestart-disk")
                .unwrap();
            if let Some(ref snap) = rt {
                if snap.task_paused {
                    break true;
                }
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(15));
        };
        drop(scheduler);
        assert!(item2_started.load(Ordering::SeqCst), "item-2 must prestart");
        assert!(
            paused,
            "prestarted item progress must still trigger disk-low pause"
        );
        let progress_rows = shared_store
            .lock()
            .unwrap()
            .load_download_snapshot("t-prestart-disk")
            .unwrap()
            .progress;
        assert!(
            progress_rows.iter().all(|row| row.item_id != "item-2"),
            "unactivated prestarted item progress must NOT persist to SQLite: {progress_rows:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
