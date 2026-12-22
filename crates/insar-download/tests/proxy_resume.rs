use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_core::{
    DownloadItemResult, DownloadLayout, DownloadOutcome, FrozenSearchBatch, SearchWorkbenchState,
    SnapshotItem, StoreCreateTaskRequest, StoreSearchBatchRequest, StoreTaskCommand,
    StoreUpdateTaskRequest, TaskStateCommandKind,
};
use insar_download::{DownloadScheduler, DownloadWork, DownloadWorker, WorkerControl};
use insar_store::TaskStore;
use serde_json::Map;

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("proxy-resume-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct FailureWorker(Mutex<HashMap<String, usize>>);
impl DownloadWorker for FailureWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
    ) -> DownloadItemResult {
        let mut counts = self.0.lock().unwrap();
        let count = counts.entry(work.task.task_id.clone()).or_default();
        *count += 1;
        let failure = match work.task.task_id.as_str() {
            "network-task" if *count == 1 => Some((
                "DL005",
                "connect failed network_cause=connect [source=network]",
            )),
            "auth-task" => Some(("DL004", "credentials rejected")),
            _ => None,
        };
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id.clone(),
            outcome: if failure.is_some() {
                DownloadOutcome::Failed
            } else {
                DownloadOutcome::Completed
            },
            destination: work.task.output_root.join(work.item.item_id),
            bytes_written: 0,
            attempt_count: 1,
            failure: failure.map(|(code, reason)| insar_core::DownloadFailure {
                code: code.to_owned(),
                reason_zh: reason.to_owned(),
                retryable: code == "DL005",
            }),
            finished_at: "2026-12-09T00:00:00Z".to_owned(),
        }
    }
}

fn seed(store: &mut TaskStore, root: &std::path::Path) {
    let ids = ["network-task", "manual-task", "auth-task"];
    let candidates = ids
        .iter()
        .map(|id| SnapshotItem {
            item_id: (*id).to_owned(),
            provider_id: "fixture.provider".to_owned(),
            display_name: (*id).to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            metadata: Map::new(),
            payload: Map::new(),
            asset_access: None,
            execution_policy: None,
        })
        .collect();
    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "proxy-batch".to_owned(),
                provider_id: "fixture.provider".to_owned(),
                created_at: "2026-12-09T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: None,
                query: Map::new(),
                search_stats: None,
                candidates,
            },
            workbench: SearchWorkbenchState {
                batch_id: "proxy-batch".to_owned(),
                checked_item_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
                page_index: 0,
                page_size: 25,
                revision: 0,
            },
            activate_workbench: false,
        })
        .unwrap();
    for id in ids {
        store
            .create_task(&StoreCreateTaskRequest {
                task_id: id.to_owned(),
                batch_id: "proxy-batch".to_owned(),
                selected_item_ids: vec![id.to_owned()],
                checked_item_ids: vec![id.to_owned()],
                page_index: 0,
                page_size: 25,
                output_root: root.to_path_buf(),
                layout: DownloadLayout::Direct,
                concurrency: 1,
                created_at: "2026-12-09T00:00:00Z".to_owned(),
            })
            .unwrap();
    }
    let revision = store
        .load_task("manual-task")
        .unwrap()
        .unwrap()
        .runtime
        .revision;
    store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "manual-task".to_owned(),
            expected_revision: revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::PauseTask,
                item_ids: vec![],
            },
            event_id: "manual-pause".to_owned(),
            occurred_at: "2026-12-09T00:00:01Z".to_owned(),
        })
        .unwrap();
}

struct SiblingWorker {
    barrier: Arc<Barrier>,
    calls: AtomicUsize,
}

impl DownloadWorker for SiblingWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
    ) -> DownloadItemResult {
        self.barrier.wait();
        let failed = self.calls.fetch_add(1, Ordering::SeqCst) < 2;
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id.clone(),
            outcome: if failed {
                DownloadOutcome::Failed
            } else {
                DownloadOutcome::Completed
            },
            destination: work.task.output_root.join(work.item.item_id),
            bytes_written: 0,
            attempt_count: 1,
            failure: failed.then(|| insar_core::DownloadFailure {
                code: "DL005".to_owned(),
                reason_zh: "connect failed network_cause=connect [source=network]".to_owned(),
                retryable: true,
            }),
            finished_at: "2026-12-09T00:00:00Z".to_owned(),
        }
    }
}

#[test]
fn concurrent_sibling_network_failures_append_to_the_same_recoverable_hold() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let mut store = TaskStore::open(&database).unwrap();
    let items = ["sibling-a", "sibling-b"].map(|item_id| SnapshotItem {
        item_id: item_id.to_owned(),
        provider_id: "fixture.provider".to_owned(),
        display_name: item_id.to_owned(),
        acquisition_datetime: None,
        footprint_geojson: None,
        metadata: Map::new(),
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    });
    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "sibling-batch".to_owned(),
                provider_id: "fixture.provider".to_owned(),
                created_at: "2026-12-09T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: None,
                query: Map::new(),
                search_stats: None,
                candidates: items.to_vec(),
            },
            workbench: SearchWorkbenchState {
                batch_id: "sibling-batch".to_owned(),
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
            task_id: "sibling-task".to_owned(),
            batch_id: "sibling-batch".to_owned(),
            selected_item_ids: vec!["sibling-a".to_owned(), "sibling-b".to_owned()],
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 25,
            output_root: dir.0.join("out"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-09T00:00:00Z".to_owned(),
        })
        .unwrap();
    drop(store);
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    let worker = Arc::new(SiblingWorker {
        barrier: Arc::new(Barrier::new(2)),
        calls: AtomicUsize::new(0),
    });
    let scheduler =
        DownloadScheduler::start_with_store(Arc::clone(&store), worker, Duration::from_millis(20));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let paused = store.lock().unwrap().load_network_paused_tasks().unwrap();
        if paused
            .get("sibling-task")
            .is_some_and(|pause| pause.item_ids.len() == 2)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "both sibling failures must join the network hold"
        );
        thread::sleep(Duration::from_millis(20));
    }
    scheduler.set_network_policy(insar_core::ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 9).unwrap(),
    ));
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if store
            .lock()
            .unwrap()
            .load_task("sibling-task")
            .unwrap()
            .unwrap()
            .runtime
            .status
            == insar_core::TaskLifecycleStatus::Completed
        {
            break;
        }
        assert!(Instant::now() < deadline, "sibling task did not recover");
        thread::sleep(Duration::from_millis(25));
    }
    scheduler.shutdown();
}

struct PolicyCountingWorker(AtomicUsize);
impl DownloadWorker for PolicyCountingWorker {
    fn set_network_policy(&self, _policy: insar_core::ProxyPolicy) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn execute(
        &self,
        _work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
    ) -> DownloadItemResult {
        panic!("exhausted network task must not execute")
    }
}

struct OneItemWorker(AtomicUsize);
impl DownloadWorker for OneItemWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
    ) -> DownloadItemResult {
        let failed = self.0.fetch_add(1, Ordering::SeqCst) == 0;
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id.clone(),
            outcome: if failed {
                DownloadOutcome::Failed
            } else {
                DownloadOutcome::Completed
            },
            destination: work.task.output_root.join(work.item.item_id),
            bytes_written: 0,
            attempt_count: 1,
            failure: failed.then(|| insar_core::DownloadFailure {
                code: "DL005".to_owned(),
                reason_zh: "connect failed network_cause=connect [source=network]".to_owned(),
                retryable: true,
            }),
            finished_at: "2026-12-09T00:00:00Z".to_owned(),
        }
    }
}

#[test]
fn automatic_recovery_never_resumes_a_user_paused_item() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let mut store = TaskStore::open(&database).unwrap();
    let items = ["active-a", "manual-b"].map(|item_id| SnapshotItem {
        item_id: item_id.to_owned(),
        provider_id: "fixture.provider".to_owned(),
        display_name: item_id.to_owned(),
        acquisition_datetime: None,
        footprint_geojson: None,
        metadata: Map::new(),
        payload: Map::new(),
        asset_access: None,
        execution_policy: None,
    });
    store
        .save_search_batch(&StoreSearchBatchRequest {
            batch: FrozenSearchBatch {
                schema_version: 1,
                batch_id: "manual-batch".to_owned(),
                provider_id: "fixture.provider".to_owned(),
                created_at: "2026-12-09T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: None,
                query: Map::new(),
                search_stats: None,
                candidates: items.to_vec(),
            },
            workbench: SearchWorkbenchState {
                batch_id: "manual-batch".to_owned(),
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
            task_id: "manual-task".to_owned(),
            batch_id: "manual-batch".to_owned(),
            selected_item_ids: vec!["active-a".to_owned(), "manual-b".to_owned()],
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 25,
            output_root: dir.0.join("out"),
            layout: DownloadLayout::Direct,
            concurrency: 2,
            created_at: "2026-12-09T00:00:00Z".to_owned(),
        })
        .unwrap();
    let revision = store
        .load_task("manual-task")
        .unwrap()
        .unwrap()
        .runtime
        .revision;
    store
        .update_task(&StoreUpdateTaskRequest {
            task_id: "manual-task".to_owned(),
            expected_revision: revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::PauseItems,
                item_ids: vec!["manual-b".to_owned()],
            },
            event_id: "user-pause-item".to_owned(),
            occurred_at: "2026-12-09T00:00:01Z".to_owned(),
        })
        .unwrap();
    drop(store);
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        Arc::new(OneItemWorker(AtomicUsize::new(0))),
        Duration::from_millis(20),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !store
        .lock()
        .unwrap()
        .load_network_paused_tasks()
        .unwrap()
        .contains_key("manual-task")
    {
        assert!(Instant::now() < deadline, "network pause was not recorded");
        thread::sleep(Duration::from_millis(20));
    }
    scheduler.set_network_policy(insar_core::ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 9).unwrap(),
    ));
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let task = store
            .lock()
            .unwrap()
            .load_task("manual-task")
            .unwrap()
            .unwrap();
        if task
            .runtime
            .completed_item_ids
            .contains(&"active-a".to_owned())
        {
            assert!(task
                .runtime
                .paused_item_ids
                .contains(&"manual-b".to_owned()));
            assert!(!task.runtime.task_paused);
            break;
        }
        assert!(Instant::now() < deadline, "active item did not recover");
        thread::sleep(Duration::from_millis(25));
    }
    scheduler.shutdown();
}

#[test]
fn three_resume_cap_marks_exhausted_once_without_rebuilding_clients_every_tick() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    seed(&mut TaskStore::open(&database).unwrap(), &dir.0.join("out"));
    let mut store = TaskStore::open(&database).unwrap();
    let mut pause = StoreUpdateTaskRequest {
        task_id: "network-task".to_owned(),
        expected_revision: store
            .load_task("network-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision,
        command: StoreTaskCommand {
            kind: TaskStateCommandKind::PauseTask,
            item_ids: vec![],
        },
        event_id: "network-pause-seed".to_owned(),
        occurred_at: "2026-12-09T00:00:00Z".to_owned(),
    };
    store
        .pause_task_for_network(
            &pause,
            "connect",
            "network-task",
            &["network-task".to_owned()],
            123,
        )
        .unwrap();
    for count in 1..=3 {
        let revision = store
            .load_task("network-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        let resume = StoreUpdateTaskRequest {
            task_id: "network-task".to_owned(),
            expected_revision: revision,
            command: StoreTaskCommand {
                kind: TaskStateCommandKind::ResumeTask,
                item_ids: vec![],
            },
            event_id: format!("resume-{count}"),
            occurred_at: "2026-12-09T00:00:00Z".to_owned(),
        };
        store
            .resume_network_paused_task(&resume, count, &[])
            .unwrap();
        pause.expected_revision = store
            .load_task("network-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        pause.event_id = format!("network-pause-{count}");
        store
            .pause_task_for_network(
                &pause,
                "connect",
                "network-task",
                &["network-task".to_owned()],
                123,
            )
            .unwrap();
    }
    assert_eq!(
        store
            .load_network_paused_tasks()
            .unwrap()
            .get("network-task")
            .unwrap()
            .resume_count,
        3
    );
    drop(store);
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    let worker = Arc::new(PolicyCountingWorker(AtomicUsize::new(0)));
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    scheduler.set_network_policy(insar_core::ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 9).unwrap(),
    ));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !store
        .lock()
        .unwrap()
        .load_network_paused_tasks()
        .unwrap()
        .is_empty()
    {
        assert!(
            Instant::now() < deadline,
            "exhausted task was not removed from active recovery polling"
        );
        thread::sleep(Duration::from_millis(25));
    }
    let calls_after_exhaustion = worker.0.load(Ordering::SeqCst);
    thread::sleep(Duration::from_secs(5));
    assert_eq!(
        worker.0.load(Ordering::SeqCst),
        calls_after_exhaustion,
        "coordinator must not rebuild clients on every poll"
    );
    let event = store
        .lock()
        .unwrap()
        .list_task_events("network-task")
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(event.payload["network_resume_exhausted"], true);
    scheduler.shutdown();
}

#[test]
fn cooldown_does_not_rebuild_clients_on_every_poll() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    seed(&mut TaskStore::open(&database).unwrap(), &dir.0.join("out"));
    let mut store = TaskStore::open(&database).unwrap();
    let mut pause = StoreUpdateTaskRequest {
        task_id: "network-task".to_owned(),
        expected_revision: store
            .load_task("network-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision,
        command: StoreTaskCommand {
            kind: TaskStateCommandKind::PauseTask,
            item_ids: vec![],
        },
        event_id: "network-pause-seed".to_owned(),
        occurred_at: "2026-12-09T00:00:00Z".to_owned(),
    };
    store
        .pause_task_for_network(
            &pause,
            "connect",
            "network-task",
            &["network-task".to_owned()],
            123,
        )
        .unwrap();
    let resume = StoreUpdateTaskRequest {
        task_id: "network-task".to_owned(),
        expected_revision: store
            .load_task("network-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision,
        command: StoreTaskCommand {
            kind: TaskStateCommandKind::ResumeTask,
            item_ids: vec![],
        },
        event_id: "resume-1".to_owned(),
        occurred_at: "9999-12-31T23:59:59Z".to_owned(),
    };
    store.resume_network_paused_task(&resume, 1, &[]).unwrap();
    pause.expected_revision = store
        .load_task("network-task")
        .unwrap()
        .unwrap()
        .runtime
        .revision;
    pause.event_id = "network-pause-after-resume".to_owned();
    pause.occurred_at = "9999-12-31T23:59:59Z".to_owned();
    store
        .pause_task_for_network(
            &pause,
            "connect",
            "network-task",
            &["network-task".to_owned()],
            123,
        )
        .unwrap();
    drop(store);
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    let worker = Arc::new(PolicyCountingWorker(AtomicUsize::new(0)));
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    scheduler.set_network_policy(insar_core::ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 9).unwrap(),
    ));
    thread::sleep(Duration::from_secs(5));
    let calls_after_startup = worker.0.load(Ordering::SeqCst);
    thread::sleep(Duration::from_secs(5));
    assert_eq!(worker.0.load(Ordering::SeqCst), calls_after_startup);
    assert!(
        store
            .lock()
            .unwrap()
            .load_task("network-task")
            .unwrap()
            .unwrap()
            .runtime
            .task_paused
    );
    scheduler.shutdown();
}

#[test]
fn idle_watcher_rearms_for_an_immediate_transient_failure() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    let worker = Arc::new(FailureWorker(Mutex::new(HashMap::new())));
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    scheduler.set_network_policy(insar_core::ProxyPolicy::Direct);
    // Let the coordinator complete its startup network-watch pass and go idle.
    thread::sleep(Duration::from_secs(5));
    seed(&mut store.lock().unwrap(), &dir.0.join("out"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !store
        .lock()
        .unwrap()
        .load_network_paused_tasks()
        .unwrap()
        .contains_key("network-task")
    {
        assert!(
            Instant::now() < deadline,
            "immediate failure did not re-arm network watching"
        );
        thread::sleep(Duration::from_millis(20));
    }
    scheduler.set_network_policy(insar_core::ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 9).unwrap(),
    ));
    let deadline = Instant::now() + Duration::from_secs(12);
    while store
        .lock()
        .unwrap()
        .load_task("network-task")
        .unwrap()
        .unwrap()
        .runtime
        .status
        != insar_core::TaskLifecycleStatus::Completed
    {
        assert!(
            Instant::now() < deadline,
            "re-armed watcher did not auto-resume"
        );
        thread::sleep(Duration::from_millis(25));
    }
    scheduler.shutdown();
}

#[test]
fn restart_with_unchanged_proxy_does_not_auto_resume_network_pause() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    seed(&mut TaskStore::open(&database).unwrap(), &dir.0.join("out"));
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    let first_worker = Arc::new(FailureWorker(Mutex::new(HashMap::new())));
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        first_worker,
        Duration::from_millis(20),
    );
    scheduler.set_network_policy(insar_core::ProxyPolicy::System);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !store
        .lock()
        .unwrap()
        .load_network_paused_tasks()
        .unwrap()
        .contains_key("network-task")
    {
        assert!(
            Instant::now() < deadline,
            "initial network pause was not recorded"
        );
        thread::sleep(Duration::from_millis(20));
    }
    scheduler.shutdown();
    let second_worker = Arc::new(FailureWorker(Mutex::new(HashMap::new())));
    let second_trait_worker: Arc<dyn DownloadWorker> = second_worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        second_trait_worker,
        Duration::from_millis(20),
    );
    scheduler.set_network_policy(insar_core::ProxyPolicy::System);
    thread::sleep(Duration::from_secs(5));
    assert!(
        store
            .lock()
            .unwrap()
            .load_task("network-task")
            .unwrap()
            .unwrap()
            .runtime
            .task_paused
    );
    assert!(
        second_worker.0.lock().unwrap().is_empty(),
        "unchanged route must not restart the worker"
    );
    scheduler.shutdown();
}

#[test]
fn proxy_change_resumes_only_transient_network_paused_tasks() {
    let dir = TempDir::new();
    let store = Arc::new(Mutex::new(
        TaskStore::open(dir.0.join("store.sqlite3")).unwrap(),
    ));
    seed(&mut store.lock().unwrap(), &dir.0.join("out"));
    let worker = Arc::new(FailureWorker(Mutex::new(HashMap::new())));
    let scheduler =
        DownloadScheduler::start_with_store(Arc::clone(&store), worker, Duration::from_millis(20));
    fn wait(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }
    wait("network pause", || {
        store
            .lock()
            .unwrap()
            .load_network_paused_tasks()
            .unwrap()
            .contains_key("network-task")
    });
    scheduler.set_network_policy(insar_core::ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 9).unwrap(),
    ));
    wait("automatic network resume", || {
        let store = store.lock().unwrap();
        store
            .load_task("network-task")
            .unwrap()
            .unwrap()
            .runtime
            .status
            == insar_core::TaskLifecycleStatus::Completed
    });
    let store = store.lock().unwrap();
    assert!(
        store
            .load_task("manual-task")
            .unwrap()
            .unwrap()
            .runtime
            .task_paused
    );
    assert!(
        !store
            .load_task("auth-task")
            .unwrap()
            .unwrap()
            .runtime
            .task_paused
    );
    assert!(store.load_network_paused_tasks().unwrap().is_empty());
    drop(store);
    scheduler.shutdown();
}
