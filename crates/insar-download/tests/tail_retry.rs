//! Item 49: end-of-batch tail retry for isolated remote hiccups.
//!
//! A batch where 1–3 scenes exhaust their in-place retries with a transient
//! `timeout` / `stream_interrupted` must not pause the healthy siblings: the
//! hiccuping item is deferred for exactly ONE automatic retry at the batch
//! tail (after every other item finished), keeping its `.part` checkpoint,
//! and settles through the existing network-pause / failed state when the tail
//! retry also fails. Auth, 404, disk and manual pause/cancel never defer, and
//! global `connect` / `dns` / `proxy` outages keep PR #45's task-wide network
//! pause.
//!
//! Every scenario drives a real loopback HTTP server on 127.0.0.1: the
//! hiccuping item's first request is genuinely stalled (the client times
//! out), then the server recovers.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_core::{
    DownloadFailure, DownloadItemResult, DownloadLayout, DownloadOutcome, FrozenSearchBatch,
    SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest, StoreSearchBatchRequest,
    StoreTaskCommand, StoreUpdateTaskRequest, TaskStateCommandKind,
};
use insar_download::{DownloadScheduler, DownloadWork, DownloadWorker, WorkerControl};
use insar_store::TaskStore;
use rusqlite::Connection;
use serde_json::Map;

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("tail-retry-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What one loopback attempt produced.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AttemptOutcome {
    Payload(String),
    Timeout,
    Connect,
    Unauthorized,
    NotFound,
}

/// A real loopback HTTP server on 127.0.0.1. It stalls (holds the socket
/// without responding) the first `stall_first` requests of a flaky item and
/// every request of a sick item, so the worker's client genuinely times out;
/// it serves everything else, and it can be flipped "down" to simulate a
/// local route outage (connect failures, no HTTP at all).
struct LoopbackServer {
    addr: SocketAddr,
    stalled_items: Arc<Mutex<std::collections::HashSet<String>>>,
    sick: Arc<AtomicBool>,
    sick_item: Arc<Mutex<String>>,
    down: Arc<AtomicBool>,
    auth_item: String,
    notfound_item: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl LoopbackServer {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = Self {
            addr,
            stalled_items: Arc::new(Mutex::new(std::collections::HashSet::new())),
            sick: Arc::new(AtomicBool::new(false)),
            sick_item: Arc::new(Mutex::new(String::new())),
            down: Arc::new(AtomicBool::new(false)),
            auth_item: "auth-item".to_owned(),
            notfound_item: "notfound-item".to_owned(),
            requests: Arc::new(Mutex::new(Vec::new())),
            stop: Arc::new(AtomicBool::new(false)),
        };
        let handle = server.spawn(listener);
        thread::spawn(move || {
            let _ = handle;
        });
        server
    }

    fn spawn(&self, listener: TcpListener) -> JoinHandle<()> {
        let stalled_items = Arc::clone(&self.stalled_items);
        let sick = Arc::clone(&self.sick);
        let sick_item = self.sick_item.clone();
        let auth_item = self.auth_item.clone();
        let notfound_item = self.notfound_item.clone();
        let requests = Arc::clone(&self.requests);
        let stop = Arc::clone(&self.stop);
        thread::spawn(move || {
            for connection in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = connection else {
                    continue;
                };
                let requests = Arc::clone(&requests);
                let sick = Arc::clone(&sick);
                let sick_item = sick_item.clone();
                let stalled_items = Arc::clone(&stalled_items);
                let auth_item = auth_item.clone();
                let notfound_item = notfound_item.clone();
                thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buffer = [0u8; 1024];
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                    let path = request
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .trim_start_matches('/')
                        .to_owned();
                    requests.lock().unwrap().push(path.clone());
                    if path == auth_item {
                        let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    if path == notfound_item {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    let stall = if sick.load(Ordering::SeqCst) && path == *sick_item.lock().unwrap()
                    {
                        true
                    } else {
                        // Stall only the first request of a flaky item: the
                        // request consumes the item's single stall slot.
                        stalled_items.lock().unwrap().remove(&path)
                    };
                    if stall {
                        // Hold the socket without responding: the client's
                        // read timeout is the genuine failure.
                        thread::sleep(Duration::from_secs(5));
                        return;
                    }
                    // A realistic transfer beat so a mid-batch user pause
                    // deterministically lands while siblings are in flight.
                    thread::sleep(Duration::from_millis(600));
                    let body = format!("payload-{path}");
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                });
            }
        })
    }

    fn url(&self, item_id: &str) -> String {
        format!("http://{}/{}", self.addr, item_id)
    }

    /// Whether the local route is down (connect failures without HTTP).
    fn is_down(&self) -> bool {
        self.down.load(Ordering::SeqCst)
    }

    fn set_down(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
    }

    fn stall_first_request_of(&self, item_id: &str) {
        // One stall for this item only; every other request is served.
        self.stalled_items
            .lock()
            .unwrap()
            .insert(item_id.to_owned());
        self.sick.store(false, Ordering::SeqCst);
    }

    fn keep_stalling(&self, item_id: &str) {
        self.sick.store(true, Ordering::SeqCst);
        *self.sick_item.lock().unwrap() = item_id.to_owned();
        self.stalled_items.lock().unwrap().clear();
    }

    fn drop_server(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.drop_server();
    }
}

/// One HTTP attempt against the loopback server, classified like the real
/// transfer engine classifies transport failures.
fn loopback_attempt(server: &LoopbackServer, item_id: &str) -> AttemptOutcome {
    if server.is_down() {
        return AttemptOutcome::Connect;
    }
    let result: Result<AttemptOutcome, reqwest::Error> = (|| {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_millis(800))
            .build()
            .unwrap();
        let response = client.get(server.url(item_id)).send()?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Ok(AttemptOutcome::Unauthorized);
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(AttemptOutcome::NotFound);
        }
        let body = response.text()?;
        Ok(AttemptOutcome::Payload(body))
    })();
    match result {
        Ok(outcome) => outcome,
        Err(error) if error.is_timeout() => AttemptOutcome::Timeout,
        Err(_) => AttemptOutcome::Connect,
    }
}

struct TailRetryWorker {
    server: Arc<LoopbackServer>,
    attempts: Mutex<HashMap<String, usize>>,
    sequence: Mutex<Vec<String>>,
}

impl TailRetryWorker {
    fn attempts_of(&self, item_id: &str) -> usize {
        self.attempts
            .lock()
            .unwrap()
            .get(item_id)
            .copied()
            .unwrap_or(0)
    }

    fn sequence(&self) -> Vec<String> {
        self.sequence.lock().unwrap().clone()
    }
}

impl DownloadWorker for TailRetryWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
    ) -> DownloadItemResult {
        let attempt = {
            let mut attempts = self.attempts.lock().unwrap();
            let count = attempts.entry(work.item.item_id.clone()).or_default();
            *count += 1;
            *count
        };
        self.sequence
            .lock()
            .unwrap()
            .push(format!("{}:{}", work.item.item_id, attempt));
        let outcome = loopback_attempt(&self.server, &work.item.item_id);
        let (result_outcome, code, reason_zh, retryable) = match outcome {
            AttemptOutcome::Payload(body) => {
                fs::write(work.task.output_root.join(&work.item.item_id), body).unwrap();
                (DownloadOutcome::Completed, None, String::new(), false)
            }
            AttemptOutcome::Timeout => (
                DownloadOutcome::Failed,
                Some("DL005"),
                "远端响应超时，已保留断点，请稍后重试。 network_cause=timeout [source=network]"
                    .to_owned(),
                true,
            ),
            AttemptOutcome::Connect => (
                DownloadOutcome::Failed,
                Some("DL005"),
                "本地网络或代理连接失败 network_cause=connect [source=network]".to_owned(),
                true,
            ),
            AttemptOutcome::Unauthorized => (
                DownloadOutcome::Failed,
                Some("DL004"),
                "远端拒绝认证（401）".to_owned(),
                false,
            ),
            AttemptOutcome::NotFound => (
                DownloadOutcome::Failed,
                Some("DL004"),
                "远端未找到该条目（404）".to_owned(),
                false,
            ),
        };
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id.clone(),
            outcome: result_outcome,
            destination: work.task.output_root.join(&work.item.item_id),
            bytes_written: 0,
            attempt_count: attempt as u64,
            failure: code.map(|code| DownloadFailure {
                code: code.to_owned(),
                reason_zh: reason_zh.to_owned(),
                retryable,
            }),
            finished_at: "2026-12-09T00:00:00Z".to_owned(),
        }
    }
}

fn seed_task(
    store: &mut TaskStore,
    task_id: &str,
    item_ids: &[&str],
    output_root: &std::path::Path,
    concurrency: u64,
) {
    let candidates = item_ids
        .iter()
        .map(|item_id| SnapshotItem {
            item_id: (*item_id).to_owned(),
            provider_id: "fixture.provider".to_owned(),
            display_name: (*item_id).to_owned(),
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
                batch_id: format!("batch-{task_id}"),
                provider_id: "fixture.provider".to_owned(),
                created_at: "2026-12-09T00:00:00Z".to_owned(),
                aoi_name: "fixture".to_owned(),
                aoi_geojson: None,
                query: Map::new(),
                search_stats: None,
                candidates,
            },
            workbench: SearchWorkbenchState {
                batch_id: format!("batch-{task_id}"),
                checked_item_ids: vec![],
                page_index: 0,
                page_size: 25,
                revision: 0,
            },
            activate_workbench: false,
        })
        .unwrap();
    fs::create_dir_all(output_root).unwrap();
    store
        .create_task(&StoreCreateTaskRequest {
            task_id: task_id.to_owned(),
            batch_id: format!("batch-{task_id}"),
            selected_item_ids: item_ids.iter().map(|id| (*id).to_owned()).collect(),
            checked_item_ids: vec![],
            page_index: 0,
            page_size: 25,
            output_root: output_root.to_path_buf(),
            layout: DownloadLayout::Direct,
            concurrency,
            created_at: "2026-12-09T00:00:00Z".to_owned(),
        })
        .unwrap();
}

fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn task_status(store: &Arc<Mutex<TaskStore>>, task_id: &str) -> insar_core::TaskLifecycleStatus {
    store
        .lock()
        .unwrap()
        .load_task(task_id)
        .unwrap()
        .unwrap()
        .runtime
        .status
}

/// Happy path: item 1 times out on its first attempt, items 2 & 3 succeed;
/// item 1 is retried exactly once at the batch tail (after items 2 & 3
/// finished, when the loopback server recovered) and the whole task
/// transitions cleanly to completed — no network pause ever fires.
#[test]
fn hiccuping_item_is_retried_once_at_batch_tail() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    server.stall_first_request_of("flaky");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "tail-task",
        &["flaky", "ok-2", "ok-3"],
        &dir.0.join("out"),
        2,
    );
    drop(store.lock().unwrap());
    let store = Arc::clone(&store);
    let worker = Arc::new(TailRetryWorker {
        server: Arc::clone(&server),
        attempts: Mutex::new(HashMap::new()),
        sequence: Mutex::new(Vec::new()),
    });
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    wait_for("task completion", || {
        task_status(&store, "tail-task") == insar_core::TaskLifecycleStatus::Completed
    });
    assert_eq!(
        worker.attempts_of("flaky"),
        2,
        "flaky must retry exactly once"
    );
    assert_eq!(worker.attempts_of("ok-2"), 1);
    assert_eq!(worker.attempts_of("ok-3"), 1);
    let sequence = worker.sequence();
    let flaky_tail = sequence
        .iter()
        .position(|entry| entry == "flaky:2")
        .expect("flaky's tail retry must run");
    assert!(
        sequence[..flaky_tail].contains(&"ok-2:1".to_owned())
            && sequence[..flaky_tail].contains(&"ok-3:1".to_owned()),
        "flaky's tail retry must follow both healthy siblings: {sequence:?}"
    );
    assert!(
        store
            .lock()
            .unwrap()
            .load_network_paused_tasks()
            .unwrap()
            .is_empty(),
        "a deferred hiccup must never pause the healthy batch"
    );
    scheduler.shutdown();
    server.drop_server();
}

/// Strict 1-retry cap: item 1 times out initially AND still times out on its
/// one tail retry -> exactly one batch-tail retry, then a clean settle into
/// the existing network-pause state with truthful metadata. No looping.
#[test]
fn tail_retry_is_capped_at_one_then_settles_cleanly() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    server.keep_stalling("sick");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "sick-task",
        &["sick", "ok-2", "ok-3"],
        &dir.0.join("out"),
        2,
    );
    drop(store.lock().unwrap());
    let store = Arc::clone(&store);
    let worker = Arc::new(TailRetryWorker {
        server: Arc::clone(&server),
        attempts: Mutex::new(HashMap::new()),
        sequence: Mutex::new(Vec::new()),
    });
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    wait_for("network pause after the tail retry", || {
        !store
            .lock()
            .unwrap()
            .load_network_paused_tasks()
            .unwrap()
            .is_empty()
    });
    assert_eq!(
        worker.attempts_of("sick"),
        2,
        "one in-place attempt plus exactly one tail retry"
    );
    assert_eq!(
        task_status(&store, "sick-task"),
        insar_core::TaskLifecycleStatus::Paused,
        "the tail retry must settle into the existing network-pause state"
    );
    let reason = {
        let connection = Connection::open(&database).unwrap();
        let result_json: String = connection
            .query_row(
                "SELECT result_json FROM download_results WHERE task_id = ?1 AND item_id = ?2",
                rusqlite::params!["sick-task", "sick"],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_default();
        result_json
    };
    assert!(
        reason.contains("批次末尾自动重试"),
        "the settle metadata must record the spent tail retry: {reason}"
    );
    // No third attempt: the cap holds and nothing loops.
    let after_cap = worker.attempts_of("sick");
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        worker.attempts_of("sick"),
        after_cap,
        "the one tail retry must never repeat"
    );
    scheduler.shutdown();
    server.drop_server();
}

/// Manual pause: the user pauses the task while item 1 is deferred -> the
/// tail retry never fires; a manual resume later runs it once.
#[test]
fn manual_pause_blocks_the_tail_retry() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    server.stall_first_request_of("flaky");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "pause-task",
        &["flaky", "ok-2", "ok-3"],
        &dir.0.join("out"),
        2,
    );
    drop(store.lock().unwrap());
    let store = Arc::clone(&store);
    let worker = Arc::new(TailRetryWorker {
        server: Arc::clone(&server),
        attempts: Mutex::new(HashMap::new()),
        sequence: Mutex::new(Vec::new()),
    });
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    // Item 1's first attempt failed and the item is deferred while the
    // healthy siblings are still in flight.
    wait_for("flaky deferred", || {
        let task = store
            .lock()
            .unwrap()
            .load_task("pause-task")
            .unwrap()
            .unwrap();
        worker.attempts_of("flaky") >= 1
            && task.runtime.queued_item_ids.contains(&"flaky".to_owned())
            && !task.runtime.task_paused
    });
    // The user pauses the task: no tail retry may fire.
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("pause-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "pause-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::PauseTask,
                    item_ids: vec![],
                },
                event_id: "user-pause".to_owned(),
                occurred_at: "2026-12-09T00:00:01Z".to_owned(),
            })
            .unwrap();
    }
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        worker.attempts_of("flaky"),
        1,
        "a user pause must block the automatic tail retry"
    );
    assert!(
        store
            .lock()
            .unwrap()
            .load_task("pause-task")
            .unwrap()
            .unwrap()
            .runtime
            .task_paused
    );
    // A manual resume runs the deferred item's one tail retry.
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("pause-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "pause-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::ResumeTask,
                    item_ids: vec![],
                },
                event_id: "user-resume".to_owned(),
                occurred_at: "2026-12-09T00:00:02Z".to_owned(),
            })
            .unwrap();
    }
    wait_for("task completion after manual resume", || {
        task_status(&store, "pause-task") == insar_core::TaskLifecycleStatus::Completed
    });
    assert_eq!(worker.attempts_of("flaky"), 2);
    scheduler.shutdown();
    server.drop_server();
}

/// Manual cancel: the user cancels the task while item 1 is deferred -> the
/// tail retry never fires.
#[test]
fn manual_cancel_blocks_the_tail_retry() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    server.stall_first_request_of("flaky");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "cancel-task",
        &["flaky", "ok-2", "ok-3"],
        &dir.0.join("out"),
        2,
    );
    drop(store.lock().unwrap());
    let store = Arc::clone(&store);
    let worker = Arc::new(TailRetryWorker {
        server: Arc::clone(&server),
        attempts: Mutex::new(HashMap::new()),
        sequence: Mutex::new(Vec::new()),
    });
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    wait_for("flaky deferred", || {
        let task = store
            .lock()
            .unwrap()
            .load_task("cancel-task")
            .unwrap()
            .unwrap();
        worker.attempts_of("flaky") >= 1
            && task.runtime.queued_item_ids.contains(&"flaky".to_owned())
            && !task.runtime.task_paused
    });
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("cancel-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "cancel-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelTask,
                    item_ids: vec![],
                },
                event_id: "user-cancel".to_owned(),
                occurred_at: "2026-12-09T00:00:01Z".to_owned(),
            })
            .unwrap();
    }
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        worker.attempts_of("flaky"),
        1,
        "a user cancel must block the automatic tail retry"
    );
    assert_eq!(
        task_status(&store, "cancel-task"),
        insar_core::TaskLifecycleStatus::Cancelled
    );
    scheduler.shutdown();
    server.drop_server();
}

/// Non-transient failures never defer: auth (401) and 404 settle through
/// the existing failed path with no tail retry at all.
#[test]
fn auth_and_notfound_failures_never_defer() {
    for (task_id, hiccup_item) in [
        ("auth-task", "auth-item"),
        ("notfound-task", "notfound-item"),
    ] {
        let dir = TempDir::new();
        let database = dir.0.join("store.sqlite3");
        let server = Arc::new(LoopbackServer::new());
        let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
        seed_task(
            &mut store.lock().unwrap(),
            task_id,
            &[hiccup_item, "ok-2", "ok-3"],
            &dir.0.join("out"),
            2,
        );
        drop(store.lock().unwrap());
        let store = Arc::clone(&store);
        let worker = Arc::new(TailRetryWorker {
            server: Arc::clone(&server),
            attempts: Mutex::new(HashMap::new()),
            sequence: Mutex::new(Vec::new()),
        });
        let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
        let scheduler = DownloadScheduler::start_with_store(
            Arc::clone(&store),
            trait_worker,
            Duration::from_millis(20),
        );
        wait_for("task failure", || {
            task_status(&store, task_id) == insar_core::TaskLifecycleStatus::Failed
        });
        assert_eq!(
            worker.attempts_of(hiccup_item),
            1,
            "non-transient failures never defer"
        );
        assert!(store
            .lock()
            .unwrap()
            .load_network_paused_tasks()
            .unwrap()
            .is_empty());
        scheduler.shutdown();
        server.drop_server();
    }
}

/// Global outage: connect failures (local route down) never defer — PR #45's
/// task-wide network pause fires at once, and only a route change recovers
/// the batch (no automatic batch-tail retry while paused).
#[test]
fn connect_failures_keep_the_network_pause_without_deferral() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    server.set_down(true);
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "down-task",
        &["down-item", "ok-2", "ok-3"],
        &dir.0.join("out"),
        2,
    );
    drop(store.lock().unwrap());
    let store = Arc::clone(&store);
    let worker = Arc::new(TailRetryWorker {
        server: Arc::clone(&server),
        attempts: Mutex::new(HashMap::new()),
        sequence: Mutex::new(Vec::new()),
    });
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    // PR #45: the first connect failure pauses the whole task at once.
    wait_for("immediate network pause", || {
        !store
            .lock()
            .unwrap()
            .load_network_paused_tasks()
            .unwrap()
            .is_empty()
    });
    assert_eq!(worker.attempts_of("down-item"), 1);
    // While the task is network-paused, no automatic tail retry fires.
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(worker.attempts_of("down-item"), 1);
    // A route change recovers the batch; the down item is retried through
    // the network-pause recovery path, not through a deferral.
    server.set_down(false);
    scheduler.set_network_policy(insar_core::ProxyPolicy::Manual(
        insar_core::ManualProxy::new("127.0.0.1", 9).unwrap(),
    ));
    wait_for("task recovery", || {
        task_status(&store, "down-task") == insar_core::TaskLifecycleStatus::Completed
    });
    assert_eq!(
        worker.attempts_of("down-item"),
        2,
        "recovered via route change"
    );
    scheduler.shutdown();
    server.drop_server();
}
