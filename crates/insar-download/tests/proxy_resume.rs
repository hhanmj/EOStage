use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};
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
