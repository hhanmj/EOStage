//! Downloader D3-2 (batch pre-scan): the coordinator's local scan of queued
//! items. A scan job decides each queued item through
//! [`DownloadWorker::scan_local`] (local reads only: no credentials,
//! resolution or network admission) and reports back to the coordinator,
//! the only Store writer: reusable items are committed as skipped in
//! batches, every other item is released to its worker. Until released, a
//! queued item is not claimed, so a reusable item never takes a worker,
//! a concurrency slot or a network permit. Scan state lives only in the
//! coordinator: a restart scans again.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use insar_core::{FrozenTaskSnapshot, SnapshotItem, TaskRuntimeSnapshot};
use insar_store::StoreLocalReuseBatchItem;
use rayon::prelude::*;

use crate::scheduler::NisarExecutionPlanFreezeAuthority;

/// Delivers a scan report to the coordinator.
pub(crate) type LocalScanReporter = Arc<dyn Fn(LocalScanReport) + Send + Sync>;
use crate::{DownloadWork, DownloadWorker, LocalScanPhase, LocalScanVerdict, WorkerControl};

/// Scan jobs running at once in one process. One job keeps the claim order
/// of the scheduler's task order: tasks are scanned in the order the
/// scheduler visits them, so with a destination shared across tasks the
/// earlier task still claims first (as before the pre-scan). Within a job,
/// items are scanned concurrently across a bounded Rayon pool.
const MAX_SCAN_JOBS: usize = 1;
/// Default ceiling for per-job parallel disk/hash scan workers.
const DEFAULT_MAX_SCAN_CONCURRENCY: usize = 8;
/// Optional environment override for per-job scan concurrency (clamped 1..=64).
const SCAN_CONCURRENCY_ENV: &str = "EOSTAGE_SCAN_CONCURRENCY";
/// A report is sent after this many decisions (the Store batch limit) …
const REPORT_ITEMS: usize = insar_store::STORE_LOCAL_REUSE_BATCH_LIMIT;
/// … or this long after the previous report.
const REPORT_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) fn effective_scan_concurrency() -> usize {
    if let Ok(raw) = std::env::var(SCAN_CONCURRENCY_ENV) {
        if let Ok(parsed) = raw.trim().parse::<usize>() {
            if parsed >= 1 {
                return parsed.min(64);
            }
        }
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, DEFAULT_MAX_SCAN_CONCURRENCY)
}

/// Which job sent a report: the first-phase scan of one task, or the
/// process-wide digest job of the second phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalScanJobKind {
    Scan,
    Digest,
}

/// How a scan job ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalScanEnd {
    Done,
    /// Paused, cancelled or stopped with the coordinator.
    Stopped,
}

/// One report of a scan job to the coordinator.
#[derive(Debug)]
pub(crate) struct LocalScanReport {
    pub(crate) task_id: String,
    pub(crate) kind: LocalScanJobKind,
    pub(crate) released: Vec<String>,
    pub(crate) reused: Vec<StoreLocalReuseBatchItem>,
    /// Items the first phase left for a digest; they stay unreleased.
    pub(crate) needs_digest: Vec<String>,
    /// First-phase progress (the digest job leaves both at zero).
    pub(crate) scanned: u64,
    pub(crate) total: u64,
    pub(crate) end: Option<LocalScanEnd>,
}

struct ScanJob {
    control: WorkerControl,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct TaskScan {
    released: HashSet<String>,
    /// Decided by the first phase to need a digest; not yet hashed.
    awaiting_digest: HashSet<String>,
    job: Option<ScanJob>,
}

/// The coordinator's scan state for every task.
pub(crate) struct LocalScans {
    enabled: bool,
    tasks: HashMap<String, TaskScan>,
    reporter: LocalScanReporter,
    /// The second phase: one digest job for the whole process (a stricter
    /// form of the plan's one token per volume), so hashing large files
    /// never runs in parallel and never holds a scan or worker slot.
    digest: Option<(String, ScanJob)>,
}

impl LocalScans {
    pub(crate) fn new(enabled: bool, reporter: LocalScanReporter) -> Self {
        Self {
            enabled,
            tasks: HashMap::new(),
            reporter,
            digest: None,
        }
    }

    fn running_jobs(&self) -> usize {
        self.tasks
            .values()
            .filter(|task| task.job.is_some())
            .count()
    }

    /// The queued items of `runtime` that may be claimed now, in queue order:
    /// all of them without scanning, otherwise the released ones. Starts a
    /// scan job for the unreleased items when none runs for the task and a
    /// job slot is free; returns how many items it scans, if it started one.
    pub(crate) fn claimable(
        &mut self,
        task: &FrozenTaskSnapshot,
        runtime: &TaskRuntimeSnapshot,
        worker: &Arc<dyn DownloadWorker>,
        authority: NisarExecutionPlanFreezeAuthority,
    ) -> (Vec<String>, Option<u64>) {
        if !self.enabled {
            return (runtime.queued_item_ids.clone(), None);
        }
        let running_jobs = self.running_jobs();
        let reporter = Arc::clone(&self.reporter);
        let state = self.tasks.entry(task.task_id.clone()).or_default();
        let unreleased: Vec<&String> = runtime
            .queued_item_ids
            .iter()
            .filter(|item_id| {
                !state.released.contains(*item_id) && !state.awaiting_digest.contains(*item_id)
            })
            .collect();
        let mut started = None;
        let candidate_by_id: HashMap<&str, &SnapshotItem> =
            if (!unreleased.is_empty() && state.job.is_none() && running_jobs < MAX_SCAN_JOBS)
                || self.digest.is_none()
            {
                task.candidates
                    .iter()
                    .map(|candidate| (candidate.item_id.as_str(), candidate))
                    .collect()
            } else {
                HashMap::new()
            };
        if !unreleased.is_empty() && state.job.is_none() && running_jobs < MAX_SCAN_JOBS {
            let items: Vec<SnapshotItem> = unreleased
                .iter()
                .filter_map(|item_id| candidate_by_id.get(item_id.as_str()).copied().cloned())
                .collect();
            let total = items.len() as u64;
            let control = WorkerControl::default();
            let job_control = control.clone();
            let worker = Arc::clone(worker);
            // The scan reads the task's plan only: no candidate list.
            let mut light = task.clone();
            light.candidates.clear();
            let job_authority = authority.clone();
            let job_reporter = Arc::clone(&reporter);
            let handle = thread::spawn(move || {
                run_scan_job(
                    LocalScanJobKind::Scan,
                    &*worker,
                    light,
                    items,
                    &job_control,
                    &job_authority,
                    &*job_reporter,
                );
            });
            state.job = Some(ScanJob { control, handle });
            started = Some(total);
        }
        let claimable: Vec<String> = runtime
            .queued_item_ids
            .iter()
            .filter(|item_id| state.released.contains(*item_id))
            .cloned()
            .collect();
        let awaiting: Vec<SnapshotItem> = runtime
            .queued_item_ids
            .iter()
            .filter(|item_id| {
                state.awaiting_digest.contains(*item_id) && !state.released.contains(*item_id)
            })
            .filter_map(|item_id| candidate_by_id.get(item_id.as_str()).copied().cloned())
            .collect();
        if self.digest.is_none() && !awaiting.is_empty() {
            let control = WorkerControl::default();
            let job_control = control.clone();
            let worker = Arc::clone(worker);
            let mut light = task.clone();
            light.candidates.clear();
            let handle = thread::spawn(move || {
                run_scan_job(
                    LocalScanJobKind::Digest,
                    &*worker,
                    light,
                    awaiting,
                    &job_control,
                    &authority,
                    &*reporter,
                );
            });
            self.digest = Some((task.task_id.clone(), ScanJob { control, handle }));
        }
        (claimable, started)
    }

    /// Applies a job report: released items may be claimed, items needing a
    /// digest wait for the digest job, decided items leave that wait; an
    /// ended job frees its slot (a later schedule continues what is left).
    pub(crate) fn report(&mut self, report: &LocalScanReport, released: Vec<String>) {
        let state = self.tasks.entry(report.task_id.clone()).or_default();
        for item_id in released
            .iter()
            .chain(report.reused.iter().map(|item| &item.item_id))
        {
            state.awaiting_digest.remove(item_id);
        }
        state
            .awaiting_digest
            .extend(report.needs_digest.iter().cloned());
        state.released.extend(released);
        if report.end.is_none() {
            return;
        }
        match report.kind {
            LocalScanJobKind::Scan => {
                if let Some(job) = state.job.take() {
                    let _ = job.handle.join();
                }
            }
            LocalScanJobKind::Digest => {
                if self
                    .digest
                    .as_ref()
                    .is_some_and(|(task_id, _)| *task_id == report.task_id)
                {
                    if let Some((_, job)) = self.digest.take() {
                        let _ = job.handle.join();
                    }
                }
            }
        }
    }

    /// Whether the task's scan still has work: a running job of either
    /// phase, or items waiting for a digest.
    pub(crate) fn scan_pending(&self, task_id: &str) -> bool {
        self.tasks
            .get(task_id)
            .is_some_and(|state| state.job.is_some() || !state.awaiting_digest.is_empty())
            || self
                .digest
                .as_ref()
                .is_some_and(|(digest_task, _)| digest_task == task_id)
    }

    /// Stops the scan of a paused task; decisions already made are kept.
    pub(crate) fn pause(&mut self, task_id: &str) {
        if let Some(job) = self.tasks.get(task_id).and_then(|task| task.job.as_ref()) {
            job.control.set_paused(true);
        }
        if let Some((digest_task, job)) = &self.digest {
            if digest_task == task_id {
                job.control.set_paused(true);
            }
        }
    }

    /// Forgets tasks the scheduler no longer sees, stopping their jobs.
    pub(crate) fn retain(&mut self, live: &HashSet<String>) {
        if let Some((digest_task, job)) = &self.digest {
            if !live.contains(digest_task) {
                job.control.cancel();
                self.digest = None;
            }
        }
        self.tasks.retain(|task_id, state| {
            let keep = live.contains(task_id);
            if !keep {
                if let Some(job) = &state.job {
                    job.control.cancel();
                }
            }
            keep
        });
    }

    /// Stops every job (coordinator shutdown).
    pub(crate) fn shutdown(&mut self) {
        if let Some((_, job)) = self.digest.take() {
            job.control.cancel();
            let _ = job.handle.join();
        }
        for state in self.tasks.values_mut() {
            if let Some(job) = state.job.take() {
                job.control.cancel();
                let _ = job.handle.join();
            }
        }
    }
}

struct ScanBatchState {
    pending: PendingReport,
    scanned: u64,
    last_report: Instant,
}

fn run_scan_job(
    kind: LocalScanJobKind,
    worker: &dyn DownloadWorker,
    task: FrozenTaskSnapshot,
    items: Vec<SnapshotItem>,
    control: &WorkerControl,
    authority: &NisarExecutionPlanFreezeAuthority,
    reporter: &(dyn Fn(LocalScanReport) + Send + Sync),
) {
    // Keep parallel Rayon scanning strictly scoped to cheap metadata/stat scans;
    // multi-GB full-file SHA-256 hashing stays serialized at concurrency=1 so it
    // never thrashes the target volume alongside active download writers.
    let concurrency = match kind {
        LocalScanJobKind::Scan => effective_scan_concurrency().min(items.len().max(1)),
        LocalScanJobKind::Digest => 1,
    };
    run_scan_job_with_concurrency(
        kind,
        worker,
        task,
        items,
        control,
        Some(authority),
        reporter,
        concurrency,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_scan_job_with_concurrency(
    kind: LocalScanJobKind,
    worker: &dyn DownloadWorker,
    task: FrozenTaskSnapshot,
    items: Vec<SnapshotItem>,
    control: &WorkerControl,
    authority: Option<&NisarExecutionPlanFreezeAuthority>,
    reporter: &(dyn Fn(LocalScanReport) + Send + Sync),
    concurrency: usize,
) {
    let (phase, total) = match kind {
        LocalScanJobKind::Scan => (LocalScanPhase::Cheap, items.len() as u64),
        LocalScanJobKind::Digest => (LocalScanPhase::Digest, 0),
    };
    let make_report =
        |pending: PendingReport, scanned: u64, end: Option<LocalScanEnd>| LocalScanReport {
            task_id: task.task_id.clone(),
            kind,
            released: pending.released,
            reused: pending.reused,
            needs_digest: pending.needs_digest,
            scanned: if kind == LocalScanJobKind::Scan {
                scanned
            } else {
                0
            },
            total,
            end,
        };
    if items.is_empty() {
        reporter(make_report(
            PendingReport::default(),
            0,
            Some(LocalScanEnd::Done),
        ));
        return;
    }

    // Defense-in-depth: never run parallel full-file digests even if a caller
    // passes concurrency > 1 for LocalScanJobKind::Digest.
    let threads = if kind == LocalScanJobKind::Digest {
        1
    } else {
        concurrency.clamp(1, 64).min(items.len())
    };
    let stopped = AtomicBool::new(false);
    let state = Mutex::new(ScanBatchState {
        pending: PendingReport::default(),
        scanned: 0,
        last_report: Instant::now(),
    });
    // Dedicated report gate enforces FIFO delivery and strictly non-decreasing
    // `scanned` progress across concurrent Rayon batch flushes. Lock order is
    // strictly non-nested: `state` is always released before acquiring `report_gate`.
    let report_gate = Mutex::new(0_u64);
    let emit_report = |pending: PendingReport, scanned: u64, end: Option<LocalScanEnd>| {
        let mut max_sent = report_gate.lock().unwrap_or_else(|e| e.into_inner());
        let monotonic_scanned = (*max_sent).max(scanned);
        *max_sent = monotonic_scanned;
        reporter(make_report(pending, monotonic_scanned, end));
    };

    let process_item =
        |item: SnapshotItem, local_authority: Option<&NisarExecutionPlanFreezeAuthority>| {
            if stopped.load(Ordering::Acquire) || control.is_cancelled() || control.is_paused() {
                stopped.store(true, Ordering::Release);
                return;
            }
            let item_id = item.item_id.clone();
            let work = DownloadWork {
                task: task.clone(),
                item,
            };
            // A scan that panics releases its item: the worker's gate decides.
            let verdict = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                worker.scan_local(&work, phase, control, local_authority)
            }))
            .unwrap_or(LocalScanVerdict::Release);

            let flush = {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                match verdict {
                    LocalScanVerdict::Reuse(batch_item) => guard.pending.reused.push(*batch_item),
                    // The first phase leaves a digest to the digest job.
                    LocalScanVerdict::NeedsDigest if kind == LocalScanJobKind::Scan => {
                        guard.pending.needs_digest.push(item_id);
                    }
                    LocalScanVerdict::Release | LocalScanVerdict::NeedsDigest => {
                        guard.pending.released.push(item_id);
                    }
                    LocalScanVerdict::Stopped => {
                        stopped.store(true, Ordering::Release);
                        return;
                    }
                }
                guard.scanned += 1;
                if guard.pending.len() >= REPORT_ITEMS
                    || guard.last_report.elapsed() >= REPORT_INTERVAL
                {
                    let batch = std::mem::take(&mut guard.pending);
                    let scanned = guard.scanned;
                    guard.last_report = Instant::now();
                    Some((batch, scanned))
                } else {
                    None
                }
            };
            if let Some((batch, scanned)) = flush {
                emit_report(batch, scanned, None);
            }
        };

    if threads > 1 {
        if let Ok(pool) = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|idx| format!("insar-scan-{idx}"))
            .build()
        {
            pool.install(|| {
                items.into_par_iter().for_each_init(
                    || authority.cloned(),
                    |local_authority, item| {
                        process_item(item, local_authority.as_ref());
                    },
                );
            });
        } else {
            for item in items {
                process_item(item, authority);
                if stopped.load(Ordering::Acquire) {
                    break;
                }
            }
        }
    } else {
        for item in items {
            process_item(item, authority);
            if stopped.load(Ordering::Acquire) {
                break;
            }
        }
    }

    let (final_pending, final_scanned) = {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        (std::mem::take(&mut guard.pending), guard.scanned)
    };
    let end = if stopped.load(Ordering::Acquire) || control.is_cancelled() || control.is_paused() {
        LocalScanEnd::Stopped
    } else {
        LocalScanEnd::Done
    };
    emit_report(final_pending, final_scanned, Some(end));
}

/// Decisions not yet reported. A report holds at most REPORT_ITEMS of them,
/// so its reusable items always fit one Store batch.
#[derive(Default)]
struct PendingReport {
    released: Vec<String>,
    reused: Vec<StoreLocalReuseBatchItem>,
    needs_digest: Vec<String>,
}

impl PendingReport {
    fn len(&self) -> usize {
        self.released.len() + self.reused.len() + self.needs_digest.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::atomic::AtomicUsize;

    use crate::checksum::Sha256Accumulator;
    use insar_core::{DownloadItemProgress, DownloadItemResult};

    struct HashingScanWorker {
        dir: std::path::PathBuf,
        panic_item: Option<String>,
        calls: AtomicUsize,
    }

    impl DownloadWorker for HashingScanWorker {
        fn execute(
            &self,
            _work: DownloadWork,
            _control: WorkerControl,
            _progress: &mut dyn FnMut(DownloadItemProgress),
        ) -> DownloadItemResult {
            unreachable!("not used by local_scan tests")
        }

        fn scan_local(
            &self,
            work: &DownloadWork,
            _phase: LocalScanPhase,
            control: &WorkerControl,
            _store: Option<&NisarExecutionPlanFreezeAuthority>,
        ) -> LocalScanVerdict {
            if control.is_cancelled() || control.is_paused() {
                return LocalScanVerdict::Stopped;
            }
            if self.panic_item.as_deref() == Some(work.item.item_id.as_str()) {
                panic!("simulated scan panic");
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            let path = self.dir.join(format!("{}.bin", work.item.item_id));
            let mut file = std::fs::File::open(&path).expect("open fixture file");
            let size = file.metadata().expect("stat fixture file").len();
            let mut hasher = Sha256Accumulator::default();
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = file.read(&mut buf).expect("read fixture file");
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            let _digest = hasher.finalize_hex();
            LocalScanVerdict::Reuse(Box::new(StoreLocalReuseBatchItem {
                item_id: work.item.item_id.clone(),
                destination: path,
                size_bytes: size,
                grade: "ledger_rehash".to_owned(),
                landed: None,
            }))
        }
    }

    fn make_task_and_items(count: usize) -> (FrozenTaskSnapshot, Vec<SnapshotItem>) {
        let items: Vec<SnapshotItem> = (0..count)
            .map(|i| SnapshotItem {
                item_id: format!("item-{i:04}"),
                provider_id: "asf-sentinel1".to_owned(),
                display_name: format!("Item {i}"),
                acquisition_datetime: None,
                footprint_geojson: None,
                metadata: serde_json::Map::new(),
                payload: serde_json::Map::new(),
                asset_access: None,
                execution_policy: None,
            })
            .collect();
        let task = FrozenTaskSnapshot {
            schema_version: 1,
            task_id: "task-scan-bench".to_owned(),
            batch_id: "batch-scan-bench".to_owned(),
            provider_id: "asf-sentinel1".to_owned(),
            created_at: "2026-12-22T00:00:00Z".to_owned(),
            aoi_name: "bench".to_owned(),
            aoi_geojson: None,
            query: serde_json::Map::new(),
            candidates: Vec::new(),
            initial_selected_item_ids: Vec::new(),
            output_root: std::path::PathBuf::from("."),
            layout: insar_core::DownloadLayout::Direct,
            operation: None,
            orbit_association: None,
        };
        (task, items)
    }

    #[test]
    fn parallel_local_scan_500_files_chunks_reports_and_handles_panic_and_cancel() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let file_count = 500_usize;
        let payload = vec![0xA5_u8; 256 * 1024]; // 256 KiB × 500 = 128 MiB
        for i in 0..file_count {
            std::fs::write(tmp.path().join(format!("item-{i:04}.bin")), &payload)
                .expect("write fixture");
        }
        let (task, items) = make_task_and_items(file_count);
        let worker = HashingScanWorker {
            dir: tmp.path().to_path_buf(),
            panic_item: None,
            calls: AtomicUsize::new(0),
        };

        let run = |concurrency: usize| {
            let reports = Mutex::new(Vec::<LocalScanReport>::new());
            let started = Instant::now();
            run_scan_job_with_concurrency(
                LocalScanJobKind::Scan,
                &worker,
                task.clone(),
                items.clone(),
                &WorkerControl::default(),
                None,
                &|report| reports.lock().unwrap().push(report),
                concurrency,
            );
            (started.elapsed(), reports.into_inner().unwrap())
        };

        let (seq_elapsed, seq_reports) = run(1);
        let (par_elapsed, par_reports) = run(8);

        let collect_reused = |reports: &[LocalScanReport]| -> HashSet<String> {
            reports
                .iter()
                .flat_map(|r| r.reused.iter().map(|i| i.item_id.clone()))
                .collect()
        };
        let seq_ids = collect_reused(&seq_reports);
        let par_ids = collect_reused(&par_reports);
        assert_eq!(seq_ids.len(), file_count);
        assert_eq!(par_ids, seq_ids);
        assert!(par_reports.iter().all(|r| r.reused.len() <= REPORT_ITEMS));
        assert!(
            par_reports
                .windows(2)
                .all(|pair| pair[0].scanned <= pair[1].scanned),
            "parallel scan progress must be strictly non-decreasing"
        );
        assert_eq!(
            par_reports.last().map(|r| r.scanned),
            Some(file_count as u64)
        );
        assert_eq!(
            par_reports.last().and_then(|r| r.end),
            Some(LocalScanEnd::Done)
        );
        eprintln!(
            "W1-D local_scan benchmark (500 × 256 KiB SHA-256): seq={:?}, par(8)={:?}",
            seq_elapsed, par_elapsed
        );

        // Panic inside a single item releases that item without aborting the batch.
        let panic_worker = HashingScanWorker {
            dir: tmp.path().to_path_buf(),
            panic_item: Some("item-0003".to_owned()),
            calls: AtomicUsize::new(0),
        };
        let reports = Mutex::new(Vec::<LocalScanReport>::new());
        run_scan_job_with_concurrency(
            LocalScanJobKind::Scan,
            &panic_worker,
            task.clone(),
            items[..16].to_vec(),
            &WorkerControl::default(),
            None,
            &|report| reports.lock().unwrap().push(report),
            4,
        );
        let reports = reports.into_inner().unwrap();
        let released: HashSet<String> = reports
            .iter()
            .flat_map(|r| r.released.iter().cloned())
            .collect();
        let reused_count: usize = reports.iter().map(|r| r.reused.len()).sum();
        assert_eq!(released, HashSet::from(["item-0003".to_owned()]));
        assert_eq!(reused_count, 15);
        assert_eq!(reports.last().and_then(|r| r.end), Some(LocalScanEnd::Done));

        // Pre-cancelled control stops immediately with LocalScanEnd::Stopped.
        let cancelled = WorkerControl::default();
        cancelled.cancel();
        let cancel_reports = Mutex::new(Vec::<LocalScanReport>::new());
        run_scan_job_with_concurrency(
            LocalScanJobKind::Scan,
            &worker,
            task,
            items[..16].to_vec(),
            &cancelled,
            None,
            &|report| cancel_reports.lock().unwrap().push(report),
            4,
        );
        let cancel_reports = cancel_reports.into_inner().unwrap();
        assert_eq!(
            cancel_reports.last().and_then(|r| r.end),
            Some(LocalScanEnd::Stopped)
        );
        assert_eq!(
            cancel_reports.iter().map(|r| r.reused.len()).sum::<usize>(),
            0
        );
    }

    #[test]
    fn digest_job_enforces_single_worker_while_scan_job_runs_parallel() {
        struct ConcurrencyProbeWorker {
            active: AtomicUsize,
            max_active: AtomicUsize,
            sleep: Duration,
        }

        impl DownloadWorker for ConcurrencyProbeWorker {
            fn execute(
                &self,
                _work: DownloadWork,
                _control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                unreachable!("not used by concurrency probe test")
            }

            fn scan_local(
                &self,
                _work: &DownloadWork,
                _phase: LocalScanPhase,
                _control: &WorkerControl,
                _store: Option<&NisarExecutionPlanFreezeAuthority>,
            ) -> LocalScanVerdict {
                let now = self.active.fetch_add(1, Ordering::AcqRel) + 1;
                self.max_active.fetch_max(now, Ordering::AcqRel);
                thread::sleep(self.sleep);
                self.active.fetch_sub(1, Ordering::AcqRel);
                LocalScanVerdict::Release
            }
        }

        let (task, items) = make_task_and_items(16);

        let digest_worker = ConcurrencyProbeWorker {
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            sleep: Duration::from_millis(10),
        };
        run_scan_job_with_concurrency(
            LocalScanJobKind::Digest,
            &digest_worker,
            task.clone(),
            items.clone(),
            &WorkerControl::default(),
            None,
            &|_| {},
            8,
        );
        assert_eq!(
            digest_worker.max_active.load(Ordering::Acquire),
            1,
            "LocalScanJobKind::Digest must enforce concurrency=1 even when caller requests 8"
        );

        let scan_worker = ConcurrencyProbeWorker {
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            sleep: Duration::from_millis(20),
        };
        run_scan_job_with_concurrency(
            LocalScanJobKind::Scan,
            &scan_worker,
            task,
            items,
            &WorkerControl::default(),
            None,
            &|_| {},
            4,
        );
        assert!(
            scan_worker.max_active.load(Ordering::Acquire) > 1,
            "LocalScanJobKind::Scan should execute concurrently across the bounded Rayon pool"
        );
    }

    #[test]
    fn parallel_scan_progress_reports_are_strictly_monotonic() {
        struct FastBatchWorker;
        impl DownloadWorker for FastBatchWorker {
            fn execute(
                &self,
                _work: DownloadWork,
                _control: WorkerControl,
                _progress: &mut dyn FnMut(DownloadItemProgress),
            ) -> DownloadItemResult {
                unreachable!("not used by monotonic progress test")
            }

            fn scan_local(
                &self,
                _work: &DownloadWork,
                _phase: LocalScanPhase,
                _control: &WorkerControl,
                _store: Option<&NisarExecutionPlanFreezeAuthority>,
            ) -> LocalScanVerdict {
                LocalScanVerdict::Release
            }
        }

        let (task, items) = make_task_and_items(REPORT_ITEMS * 10);
        let reports = Mutex::new(Vec::<LocalScanReport>::new());
        run_scan_job_with_concurrency(
            LocalScanJobKind::Scan,
            &FastBatchWorker,
            task,
            items,
            &WorkerControl::default(),
            None,
            &|report| {
                // Force slight jitter so out-of-order delivery would appear without report_gate.
                thread::yield_now();
                reports.lock().unwrap().push(report);
            },
            8,
        );
        let reports = reports.into_inner().unwrap();
        assert!(reports.len() >= 2, "expected multiple flushed batches");
        for pair in reports.windows(2) {
            assert!(
                pair[0].scanned <= pair[1].scanned,
                "scanned_items regressed from {} to {}",
                pair[0].scanned,
                pair[1].scanned
            );
        }
        assert_eq!(
            reports.last().map(|r| r.scanned),
            Some((REPORT_ITEMS * 10) as u64)
        );
        assert_eq!(reports.last().and_then(|r| r.end), Some(LocalScanEnd::Done));
    }
}
