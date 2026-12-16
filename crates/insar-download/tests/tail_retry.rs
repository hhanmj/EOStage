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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_core::{
    DownloadFailure, DownloadItemResult, DownloadLayout, DownloadOutcome, FrozenSearchBatch,
    SearchWorkbenchState, SnapshotItem, StoreCreateTaskRequest, StoreSearchBatchRequest,
    StoreTaskCommand, StoreTaskPageRequest, StoreUpdateTaskRequest, TaskStateCommandKind,
};
use insar_download::{
    part_path, DownloadScheduler, DownloadWork, DownloadWorker, HttpTransfer, TransferOptions,
    TransferRequest, TransferUpdate, WorkerControl,
};
use insar_store::TaskStore;
use rusqlite::Connection;
use serde_json::Map;

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("tail-retry-{}-{nonce}-{seq}", std::process::id()));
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
    override_outcome: Arc<Mutex<std::collections::HashMap<String, AttemptOutcome>>>,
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
            override_outcome: Arc::new(Mutex::new(std::collections::HashMap::new())),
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
        let override_outcome = Arc::clone(&self.override_outcome);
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
                let override_outcome = Arc::clone(&override_outcome);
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
                    if let Some(outcome) = override_outcome.lock().unwrap().get(&path).cloned() {
                        let status: &[u8] = match outcome {
                            AttemptOutcome::Unauthorized => b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            AttemptOutcome::NotFound => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            _ => b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        };
                        let _ = stream.write_all(status);
                        return;
                    }
                    if path == auth_item {
                        let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    if path == notfound_item {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    // Major-2: the engine's resume request is answered 206 for
                    // the remaining range; ordinary items are served whole.
                    let lower = request.to_ascii_lowercase();
                    if lower.contains("range:") && path == "big" {
                        let body = vec![b'y'; 60];
                        let response = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes 40-99/100\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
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
                    thread::sleep(Duration::from_millis(400));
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
        // One stall for this item only; every other request is served. Does
        // not touch the sick flag: a caller may combine "one flaky item" with
        // "one permanently broken item".
        self.stalled_items
            .lock()
            .unwrap()
            .insert(item_id.to_owned());
    }

    /// Answer every request of `item_id` with a fixed outcome (e.g. 401).
    fn set_override(&self, item_id: &str, outcome: AttemptOutcome) {
        self.override_outcome
            .lock()
            .unwrap()
            .insert(item_id.to_owned(), outcome);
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
            .timeout(Duration::from_millis(1500))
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
    wait_for("terminal settle after the tail retry", || {
        task_status(&store, "sick-task") == insar_core::TaskLifecycleStatus::Failed
    });
    assert_eq!(
        worker.attempts_of("sick"),
        2,
        "one in-place attempt plus exactly one tail retry"
    );
    assert_eq!(
        task_status(&store, "sick-task"),
        insar_core::TaskLifecycleStatus::Failed,
        "the spent tail retry settles terminally with the honest diagnostic"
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
        1,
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
            && task.runtime.active_item_ids.contains(&"ok-2".to_owned())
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
        1,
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
            && task.runtime.active_item_ids.contains(&"ok-2".to_owned())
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

/// A tail-retry worker whose in-flight retry observes a cooperative pause:
/// when the test arms `pause_during_tail` and the task pauses, the worker
/// returns `Interrupted` instead of completing its attempt.
struct PausableTailWorker {
    server: Arc<LoopbackServer>,
    attempts: Mutex<HashMap<String, usize>>,
    outcomes: Arc<AtomicU64>,
}

impl PausableTailWorker {
    fn attempts_of(&self, item_id: &str) -> usize {
        self.attempts
            .lock()
            .unwrap()
            .get(item_id)
            .copied()
            .unwrap_or(0)
    }

    fn outcome_of(&self, _item_id: &str) -> Option<DownloadOutcome> {
        match self.outcomes.load(Ordering::SeqCst) {
            0 => None,
            1 => Some(DownloadOutcome::Completed),
            2 => Some(DownloadOutcome::Failed),
            _ => Some(DownloadOutcome::Interrupted),
        }
    }
}

impl DownloadWorker for PausableTailWorker {
    fn execute(
        &self,
        work: DownloadWork,
        control: WorkerControl,
        _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
    ) -> DownloadItemResult {
        let attempt = {
            let mut attempts = self.attempts.lock().unwrap();
            let count = attempts.entry(work.item.item_id.clone()).or_default();
            *count += 1;
            *count
        };
        if attempt == 2 {
            // The tail retry is in flight: a user pause during it must
            // interrupt it (returning Interrupted) instead of burning the
            // retry. Only attempt 2 watches for the pause; attempt 3 (the
            // resumed retry) proceeds straight to its request.
            let deadline = Instant::now() + Duration::from_secs(4000);
            while !control.is_paused() && !control.is_cancelled() {
                if Instant::now() >= deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            if control.is_paused() {
                self.outcomes.store(3, Ordering::SeqCst);
                return DownloadItemResult {
                    task_id: work.task.task_id,
                    item_id: work.item.item_id.clone(),
                    outcome: DownloadOutcome::Interrupted,
                    destination: work.task.output_root.join(&work.item.item_id),
                    bytes_written: 0,
                    attempt_count: attempt as u64,
                    failure: None,
                    finished_at: "2026-12-09T00:00:00Z".to_owned(),
                };
            }
        }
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
        let outcome_code = match result_outcome {
            DownloadOutcome::Completed => 1u64,
            DownloadOutcome::Failed => 2u64,
            _ => 3u64,
        };
        self.outcomes.store(outcome_code, Ordering::SeqCst);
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

/// Major-1: multi-item tail-retry isolation. Three flaky + two ok items under
/// `concurrency = 2`: flaky-1 stays broken while flaky-2 and flaky-3 recover on
/// their tail retry. flaky-1's spent retry must NOT pause/abort the task while
/// its sibling tail retries are still awaiting their turn — they all run to
/// completion first, and only then does flaky-1 settle terminally.
#[test]
fn sibling_tail_retries_run_to_completion_before_settlement() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    // keep_stalling first (it clears the stall slots), then re-arm one stall
    // per flaky item: flaky-1 stays broken, flaky-2/3 recover on their retry.
    // flaky-1 stays broken on every request; flaky-2/3 hiccup once and
    // recover on their tail retry.
    server.keep_stalling("flaky-1");
    server.stall_first_request_of("flaky-2");
    server.stall_first_request_of("flaky-3");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "multi-task",
        &["flaky-1", "flaky-2", "flaky-3", "ok-1", "ok-2"],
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
    wait_for("terminal settle", || {
        task_status(&store, "multi-task") == insar_core::TaskLifecycleStatus::Failed
    });
    let worker = worker.clone();
    assert_eq!(
        worker.attempts_of("flaky-1"),
        2,
        "one in-place attempt + one tail retry"
    );
    assert_eq!(
        worker.attempts_of("flaky-2"),
        2,
        "flaky-2 must get its tail retry"
    );
    assert_eq!(
        worker.attempts_of("flaky-3"),
        2,
        "flaky-3 must get its tail retry"
    );
    assert_eq!(worker.attempts_of("ok-1"), 1);
    assert_eq!(worker.attempts_of("ok-2"), 1);
    let task = store
        .lock()
        .unwrap()
        .load_task("multi-task")
        .unwrap()
        .unwrap();
    assert!(task
        .runtime
        .completed_item_ids
        .contains(&"flaky-2".to_owned()));
    assert!(task
        .runtime
        .completed_item_ids
        .contains(&"flaky-3".to_owned()));
    assert!(task.runtime.failed_item_ids.contains(&"flaky-1".to_owned()));
    let reason = {
        let connection = Connection::open(&database).unwrap();
        connection
            .query_row(
                "SELECT result_json FROM download_results WHERE task_id = ?1 AND item_id = ?2",
                rusqlite::params!["multi-task", "flaky-1"],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_default()
    };
    assert!(
        reason.contains("批次末尾自动重试"),
        "flaky-1's settle must record the spent tail retry: {reason}"
    );
    scheduler.shutdown();
    server.drop_server();
}

/// Major-3b: a user pause during an ACTIVE tail retry reverts the entry to
/// pending — the one retry is not burned — and runs after the resume.
#[test]
fn pause_during_active_tail_retry_does_not_burn_the_retry() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    // flaky stays broken on every request: attempt 1 hiccups (deferral),
    // attempt 2 (the tail retry) is interrupted by a user pause, and the
    // resumed retry (attempt 3) fails again and settles terminally.
    server.keep_stalling("flaky");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "pause-tail-task",
        &["flaky", "ok-2", "ok-3"],
        &dir.0.join("out"),
        2,
    );
    drop(store.lock().unwrap());
    let store = Arc::clone(&store);
    let worker = Arc::new(PausableTailWorker {
        server: Arc::clone(&server),
        attempts: Mutex::new(HashMap::new()),
        outcomes: Arc::new(AtomicU64::new(0)),
    });
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    // The hiccup defers flaky; the healthy siblings finish; flaky's ONE
    // tail retry is claimed and in flight (attempt 2, active).
    wait_for("flaky's tail retry in flight", || {
        let task = store
            .lock()
            .unwrap()
            .load_task("pause-tail-task")
            .unwrap()
            .unwrap();
        worker.attempts_of("flaky") == 2
            && task.runtime.active_item_ids.contains(&"flaky".to_owned())
    });
    // The user pauses mid-retry: the worker cooperatively interrupts.
    // The server recovers right after the pause, so the resumed retry
    // (attempt 3) succeeds deterministically.
    server.set_override("flaky", AttemptOutcome::Payload("payload-flaky".to_owned()));
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("pause-tail-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "pause-tail-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::PauseTask,
                    item_ids: vec![],
                },
                event_id: "user-pause-mid-tail".to_owned(),
                occurred_at: "2026-12-09T00:00:01Z".to_owned(),
            })
            .unwrap();
    }
    // Nudge one scheduling pass so the live worker control observes the
    // user hold (an external store write does not wake the coordinator).
    scheduler.set_network_policy(insar_core::ProxyPolicy::System);
    // The worker observes the pause and returns Interrupted.
    wait_for("the tail retry interrupted", || {
        worker.outcome_of("flaky") == Some(DownloadOutcome::Interrupted)
    });
    wait_for("task paused mid-retry", || {
        store
            .lock()
            .unwrap()
            .load_task("pause-tail-task")
            .unwrap()
            .unwrap()
            .runtime
            .task_paused
    });
    // Multi-tick reconcile: the reverted entry survives while the item is
    // user-paused (a deleted entry would let the resume bypass the cap).
    thread::sleep(Duration::from_millis(1200));
    let paused = store
        .lock()
        .unwrap()
        .load_task("pause-tail-task")
        .unwrap()
        .unwrap();
    assert!(paused.runtime.task_paused);
    assert!(
        paused.runtime.paused_item_ids.contains(&"flaky".to_owned()),
        "the interrupted retry must sit in paused_item_ids"
    );
    assert_eq!(
        worker.attempts_of("flaky"),
        2,
        "the reconcile ticks must not re-dispatch the paused retry"
    );
    // A manual resume runs the still-pending tail retry once more; it
    // succeeds (the server recovered) and the strict 1-retry cap holds.
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("pause-tail-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "pause-tail-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::ResumeTask,
                    item_ids: vec![],
                },
                event_id: "user-resume-mid-tail".to_owned(),
                occurred_at: "2026-12-09T00:00:02Z".to_owned(),
            })
            .unwrap();
        let revision = store
            .load_task("pause-tail-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "pause-tail-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::ResumeItems,
                    item_ids: vec!["flaky".to_owned()],
                },
                event_id: "user-resume-item-mid-tail".to_owned(),
                occurred_at: "2026-12-09T00:00:02Z".to_owned(),
            })
            .unwrap();
    }
    wait_for("the resumed tail retry completed", || {
        worker.attempts_of("flaky") == 3
            && worker.outcome_of("flaky") == Some(DownloadOutcome::Completed)
    });
    assert_eq!(
        worker.attempts_of("flaky"),
        3,
        "the interrupted retry re-ran exactly once after the resume"
    );
    let reason = {
        let connection = Connection::open(&database).unwrap();
        connection
            .query_row(
                "SELECT result_json FROM download_results WHERE task_id = ?1 AND item_id = ?2",
                rusqlite::params!["pause-tail-task", "flaky"],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_default()
    };
    assert!(
        !reason.contains("批次末尾自动重试"),
        "a successful resumed retry carries no tail-retry marker: {reason}"
    );
    scheduler.shutdown();
    server.drop_server();
}

/// Major-3a: cancel + user retry starts from clean tail-retry state: the
/// cancelled deferral leaves no marker and the retried item gets a fresh
/// tail retry (it succeeds here, so no marker at all).
#[test]
fn cancel_then_user_retry_gets_a_fresh_tail_retry() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    server.stall_first_request_of("flaky");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "retry-task",
        &["flaky", "ok-2", "ok-3"],
        &dir.0.join("out"),
        1,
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
    // flaky's first attempt hiccups and is deferred.
    wait_for("flaky deferred", || {
        let task = store
            .lock()
            .unwrap()
            .load_task("retry-task")
            .unwrap()
            .unwrap();
        worker.attempts_of("flaky") >= 1
            && task.runtime.queued_item_ids.contains(&"flaky".to_owned())
            && task.runtime.active_item_ids.contains(&"ok-2".to_owned())
    });
    // The user cancels just that item; the deferral is dropped.
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("retry-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "retry-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelItems,
                    item_ids: vec!["flaky".to_owned()],
                },
                event_id: "user-cancel-item".to_owned(),
                occurred_at: "2026-12-09T00:00:01Z".to_owned(),
            })
            .unwrap();
    }
    wait_for("flaky cancelled", || {
        store
            .lock()
            .unwrap()
            .load_task("retry-task")
            .unwrap()
            .unwrap()
            .runtime
            .cancelled_item_ids
            .contains(&"flaky".to_owned())
    });
    // The user retries the item; the server has recovered, so the fresh tail
    // retry succeeds — with no inherited marker and no false attribution.
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("retry-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "retry-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::RetryItems,
                    item_ids: vec!["flaky".to_owned()],
                },
                event_id: "user-retry-item".to_owned(),
                occurred_at: "2026-12-09T00:00:02Z".to_owned(),
            })
            .unwrap();
    }
    wait_for("task completion after user retry", || {
        task_status(&store, "retry-task") == insar_core::TaskLifecycleStatus::Completed
    });
    assert_eq!(worker.attempts_of("flaky"), 2, "a fresh tail retry ran");
    let reason = {
        let connection = Connection::open(&database).unwrap();
        connection
            .query_row(
                "SELECT result_json FROM download_results WHERE task_id = ?1 AND item_id = ?2",
                rusqlite::params!["retry-task", "flaky"],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_default()
    };
    assert!(
        !reason.contains("批次末尾自动重试"),
        "a user retry that succeeds must not inherit any tail-retry marker: {reason}"
    );
    scheduler.shutdown();
    server.drop_server();
}

/// Major-3c: a post-pause recovery failure (401) never inherits the
/// tail-retry-exhausted marker — the entry was cleared at settlement.
#[test]
fn post_pause_auth_failure_never_inherits_the_marker() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    server.keep_stalling("sick");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "auth-after-task",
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
    // The tail retry fails; the item settles terminally WITH the marker.
    // Under parallel-suite load the settle can be slow; allow headroom.
    let settle_deadline = Instant::now() + Duration::from_secs(40);
    while task_status(&store, "auth-after-task") != insar_core::TaskLifecycleStatus::Failed {
        assert!(
            Instant::now() < settle_deadline,
            "timed out waiting for terminal settle"
        );
        thread::sleep(Duration::from_millis(100));
    }
    assert!(worker.attempts_of("sick") == 2);
    // The user retries the item; the server now answers 401. The new failure
    // must carry no tail-retry marker.
    server.set_override("sick", AttemptOutcome::Unauthorized);
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("auth-after-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "auth-after-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::RetryItems,
                    item_ids: vec!["sick".to_owned()],
                },
                event_id: "user-retry-after-settle".to_owned(),
                occurred_at: "2026-12-09T00:00:02Z".to_owned(),
            })
            .unwrap();
    }
    wait_for("auth failure after retry", || {
        let task = store
            .lock()
            .unwrap()
            .load_task("auth-after-task")
            .unwrap()
            .unwrap();
        task.runtime.failed_item_ids.contains(&"sick".to_owned())
            && !task.runtime.queued_item_ids.contains(&"sick".to_owned())
    });
    thread::sleep(Duration::from_millis(500));
    let reason = {
        let connection = Connection::open(&database).unwrap();
        connection
            .query_row(
                "SELECT result_json FROM download_results WHERE task_id = ?1 AND item_id = ?2",
                rusqlite::params!["auth-after-task", "sick"],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_default()
    };
    assert!(
        !reason.contains("批次末尾自动重试"),
        "a post-settle 401 failure must never inherit the marker: {reason}"
    );
    scheduler.shutdown();
    server.drop_server();
}

/// A worker that wraps the real `HttpTransfer` engine: its items are plain
/// HTTP downloads against the loopback server, with progress forwarded so
/// the scheduler persists `download_progress` like a production transfer.
struct EngineWorker {
    server: Arc<LoopbackServer>,
    engine: HttpTransfer,
    attempts: Mutex<HashMap<String, usize>>,
    part_written: AtomicBool,
}

impl EngineWorker {
    fn new(server: Arc<LoopbackServer>) -> Self {
        let engine = HttpTransfer::new(TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_millis(800),
            chunk_size: 8,
            ..TransferOptions::default()
        })
        .unwrap();
        Self {
            server,
            engine,
            attempts: Mutex::new(HashMap::new()),
            part_written: AtomicBool::new(false),
        }
    }
}

impl DownloadWorker for EngineWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
    ) -> DownloadItemResult {
        let destination = work.task.output_root.join(&work.item.item_id);
        let attempt = {
            let mut attempts = self.attempts.lock().unwrap();
            let count = attempts.entry(work.item.item_id.clone()).or_default();
            *count += 1;
            *count
        };
        if attempt == 1 && work.item.item_id == "big" {
            // The simulated mid-stream hiccup: 40 real bytes are on disk
            // (a genuine .part checkpoint) and the transfer fails with a
            // transport timeout, exactly like an interrupted stream.
            fs::create_dir_all(&work.task.output_root).unwrap();
            let part = part_path(&destination);
            fs::write(&part, vec![b'x'; 40]).unwrap();
            self.part_written.store(true, Ordering::SeqCst);
            progress(insar_core::DownloadItemProgress {
                task_id: work.task.task_id.clone(),
                item_id: work.item.item_id.clone(),
                status: insar_core::DownloadItemStatus::Active,
                bytes_completed: 40,
                total_bytes: Some(100),
                bytes_per_second: 0.0,
                attempt: 1,
                updated_at: "2026-12-09T00:00:00Z".to_owned(),
            });
            return DownloadItemResult {
                task_id: work.task.task_id,
                item_id: work.item.item_id.clone(),
                outcome: DownloadOutcome::Failed,
                destination,
                bytes_written: 40,
                attempt_count: 1,
                failure: Some(DownloadFailure {
                    code: "DL005".to_owned(),
                    reason_zh: "远端响应超时，已保留断点，请稍后重试。 network_cause=timeout [source=network]".to_owned(),
                    retryable: true,
                }),
                finished_at: "2026-12-09T00:00:00Z".to_owned(),
            };
        }
        let request = TransferRequest::new(
            &work.task.task_id,
            &work.item.item_id,
            &self.server.url(&work.item.item_id),
            destination.clone(),
            None,
        )
        .unwrap();
        let result = self
            .engine
            .download(&request, &|| false, &|| false, &mut |update| {
                let (bytes_completed, total_bytes) = match update {
                    TransferUpdate::Progress(progress) => {
                        (progress.bytes_completed, progress.total_bytes)
                    }
                    TransferUpdate::BodyStarted {
                        bytes_completed, ..
                    } => (bytes_completed, Some(100)),
                    TransferUpdate::ThroughputStalled {
                        bytes_completed, ..
                    } => (bytes_completed, Some(100)),
                    _ => return,
                };
                progress(insar_core::DownloadItemProgress {
                    task_id: work.task.task_id.clone(),
                    item_id: work.item.item_id.clone(),
                    status: insar_core::DownloadItemStatus::Active,
                    bytes_completed,
                    total_bytes: total_bytes.or(Some(100)),
                    bytes_per_second: 0.0,
                    attempt: 1,
                    updated_at: "2026-12-09T00:00:00Z".to_owned(),
                });
            });
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id.clone(),
            outcome: result.outcome,
            destination,
            bytes_written: result.bytes_written,
            attempt_count: result.attempt_count as u64,
            failure: result.failure,
            finished_at: "2026-12-09T00:00:00Z".to_owned(),
        }
    }
}

/// Major-2: a real `HttpTransferEngine` integration — partial bytes are on
/// the wire, a mid-stream timeout preserves the `.part` checkpoint, and the
/// batch-tail retry resumes over `206 Partial Content` Range. The persisted
/// `download_progress` (task `transferred_bytes` / `load_task_page` item
/// `bytes_completed`) never drops back to 0.
#[test]
fn engine_tail_retry_resumes_range_without_zeroing_progress() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    // Concurrency 1 serializes the batch: "big" hiccuped and sits deferred
    // while "slow-2" is still in flight, so the preserved-progress window is
    // observable before the tail retry.
    seed_task(
        &mut store.lock().unwrap(),
        "engine-task",
        &["big", "slow-2"],
        &dir.0.join("out"),
        1,
    );
    drop(store.lock().unwrap());
    let store = Arc::clone(&store);
    let worker = Arc::new(EngineWorker::new(Arc::clone(&server)));
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    // The mid-stream timeout defers "big" after its 40-byte .part checkpoint
    // was written; the deferral must not delete the persisted progress row
    // (the resume restarts from the checkpoint, never from 0 B).
    wait_for("task completion", || {
        task_status(&store, "engine-task") == insar_core::TaskLifecycleStatus::Completed
    });
    let revision = store
        .lock()
        .unwrap()
        .load_task("engine-task")
        .unwrap()
        .unwrap()
        .runtime
        .revision;
    let page = store
        .lock()
        .unwrap()
        .load_task_page(&StoreTaskPageRequest {
            task_id: "engine-task".to_owned(),
            expected_revision: revision,
            page_index: 0,
            page_size: 25,
        })
        .unwrap();
    let big = page
        .items
        .iter()
        .find(|item| item.item.item_id == "big")
        .unwrap_or_else(|| panic!("big item missing from task page"));
    assert_eq!(
        big.bytes_completed, 100,
        "the resumed transfer must finish at the full size, never 0"
    );
    assert_eq!(
        fs::read(dir.0.join("out").join("big")).unwrap().len(),
        100,
        "the Range resume must produce the full file"
    );
    assert!(
        !part_path(&dir.0.join("out").join("big")).exists(),
        ".part finalized on success"
    );

    scheduler.shutdown();
    server.drop_server();
}

/// Codex P2 #2: a rapid user cancel + retry of an exhausted item between two
/// coordinator reconcile ticks must clear the stale tail-retry entry — the
/// fresh user retry then actually executes (a snapshot-only membership check
/// would never see the intermediate cancelled state and would settle the fresh
/// item with the stale exhausted result without downloading it).
#[test]
fn rapid_cancel_retry_clears_the_stale_entry() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let server = Arc::new(LoopbackServer::new());
    // flaky-1 and flaky-2 hiccup once (stalled first request); ok-3 is
    // healthy. flaky-1's RETRY fails immediately (override), flaky-2's
    // retry stalls for seconds — a wide, deterministic window where
    // flaky-1 sits Exhausted/queued while flaky-2's retry is in flight.
    server.keep_stalling("flaky-1");
    server.keep_stalling("flaky-2");
    server.stall_first_request_of("flaky-1");
    server.stall_first_request_of("flaky-2");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "gen-task",
        &["flaky-1", "flaky-2", "ok-3"],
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
    // Both flaky items hiccup on attempt 1 and are deferred; ok-3 completes.
    wait_for("both flaky items deferred", || {
        let task = store
            .lock()
            .unwrap()
            .load_task("gen-task")
            .unwrap()
            .unwrap();
        worker.attempts_of("flaky-1") >= 1
            && worker.attempts_of("flaky-2") >= 1
            && task.runtime.queued_item_ids.contains(&"flaky-1".to_owned())
            && task.runtime.queued_item_ids.contains(&"flaky-2".to_owned())
    });
    // flaky-1's tail retry failed first: flaky-1 sits Exhausted/queued while
    // flaky-2's retry is still pending (its settle waits for flaky-2 — a
    // wide window between two reconcile ticks).
    // Both tail retries are claimed once ok-3 finished: flaky-1's retry
    // fails at once (override) while flaky-2's retry is still in flight
    // (its request stalls for seconds — a wide window).
    // flaky-1's retry fails at once (a 401), while flaky-2's retry is
    // still in flight (its request stalls for seconds — a wide window).
    server.set_override("flaky-1", AttemptOutcome::Unauthorized);
    wait_for(
        "flaky-1 exhausted while flaky-2's retry is in flight",
        || {
            let task = store
                .lock()
                .unwrap()
                .load_task("gen-task")
                .unwrap()
                .unwrap();
            worker.attempts_of("flaky-1") == 2
                && task.runtime.queued_item_ids.contains(&"flaky-1".to_owned())
                && task.runtime.active_item_ids.contains(&"flaky-2".to_owned())
        },
    );
    // Rapid user cancel + retry of flaky-1 between two reconcile ticks.
    {
        let mut store = store.lock().unwrap();
        let revision = store
            .load_task("gen-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "gen-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::CancelItems,
                    item_ids: vec!["flaky-1".to_owned()],
                },
                event_id: "rapid-cancel".to_owned(),
                occurred_at: "2026-12-09T00:00:01Z".to_owned(),
            })
            .unwrap();
        let revision = store
            .load_task("gen-task")
            .unwrap()
            .unwrap()
            .runtime
            .revision;
        store
            .update_task(&StoreUpdateTaskRequest {
                task_id: "gen-task".to_owned(),
                expected_revision: revision,
                command: StoreTaskCommand {
                    kind: TaskStateCommandKind::RetryItems,
                    item_ids: vec!["flaky-1".to_owned()],
                },
                event_id: "rapid-retry".to_owned(),
                occurred_at: "2026-12-09T00:00:01Z".to_owned(),
            })
            .unwrap();
    }
    // The server recovers flaky-1 right after the retry.
    server.set_override(
        "flaky-1",
        AttemptOutcome::Payload("payload-flaky-1".to_owned()),
    );
    // The stale entry must be cleared by reconcile: flaky-1's fresh user retry
    // actually executes (attempt 3) instead of being settled with the stale
    // exhausted result without downloading.
    wait_for("flaky-1's fresh user retry completed", || {
        worker.attempts_of("flaky-1") == 3 && fs::read(dir.0.join("out").join("flaky-1")).is_ok()
    });
    // flaky-2's spent tail retry settles terminally with its honest marker.
    wait_for("flaky-2 settled terminally", || {
        task_status(&store, "gen-task") == insar_core::TaskLifecycleStatus::Failed
    });
    let reason = {
        let connection = Connection::open(&database).unwrap();
        connection
            .query_row(
                "SELECT result_json FROM download_results WHERE task_id = ?1 AND item_id = ?2",
                rusqlite::params!["gen-task", "flaky-2"],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_default()
    };
    assert!(
        reason.contains("批次末尾自动重试"),
        "flaky-2's settle must record its spent tail retry: {reason}"
    );
    // flaky-1's fresh retry carries no stale marker.
    let reason = {
        let connection = Connection::open(&database).unwrap();
        connection
            .query_row(
                "SELECT result_json FROM download_results WHERE task_id = ?1 AND item_id = ?2",
                rusqlite::params!["gen-task", "flaky-1"],
                |row| row.get::<_, String>(0),
            )
            .unwrap_or_default()
    };
    assert!(
        !reason.contains("批次末尾自动重试"),
        "flaky-1's fresh user retry must not inherit the stale marker: {reason}"
    );
    scheduler.shutdown();
    server.drop_server();
}

struct MidStreamTlsWorker {
    attempts: Mutex<HashMap<String, usize>>,
    sequence: Mutex<Vec<String>>,
}

impl MidStreamTlsWorker {
    fn new() -> Self {
        Self {
            attempts: Mutex::new(HashMap::new()),
            sequence: Mutex::new(Vec::new()),
        }
    }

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

impl DownloadWorker for MidStreamTlsWorker {
    fn execute(
        &self,
        work: DownloadWork,
        _control: WorkerControl,
        _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
    ) -> DownloadItemResult {
        let attempt = {
            let mut map = self.attempts.lock().unwrap();
            let entry = map.entry(work.item.item_id.clone()).or_insert(0);
            *entry += 1;
            *entry
        };
        self.sequence
            .lock()
            .unwrap()
            .push(format!("{}:{attempt}", work.item.item_id));
        let dest = work.task.output_root.join(&work.item.item_id);
        if work.item.item_id == "tls-midstream" && attempt == 1 {
            // Simulate a 10 GB partial checkpoint hitting transient network_cause=tls mid-stream.
            fs::write(format!("{}.part", dest.display()), b"partial-10gb").unwrap();
            return DownloadItemResult {
                task_id: work.task.task_id,
                item_id: work.item.item_id,
                outcome: DownloadOutcome::Failed,
                destination: dest,
                bytes_written: 10_200_000_000,
                attempt_count: 3,
                failure: Some(DownloadFailure {
                    code: "DL005".to_owned(),
                    reason_zh: "安全连接（TLS 握手或证书校验）失败，已保留断点，请检查网络环境或代理证书设置。HTTP transport error: error sending request network_cause=tls [source=network]".to_owned(),
                    retryable: true,
                }),
                finished_at: "2026-12-15T08:36:09Z".to_owned(),
            };
        }
        if work.item.item_id == "tls-cert-invalid" {
            return DownloadItemResult {
                task_id: work.task.task_id,
                item_id: work.item.item_id,
                outcome: DownloadOutcome::Failed,
                destination: dest,
                bytes_written: 0,
                attempt_count: 1,
                failure: Some(DownloadFailure {
                    code: "DL005".to_owned(),
                    reason_zh: "无法验证服务器证书（本机证书库无法读取或网络被拦截），断点已保留。HTTP transport error: invalid peer certificate: UnknownIssuer [transport_cause=tls_certificate source=tls_certificate]".to_owned(),
                    retryable: true,
                }),
                finished_at: "2026-12-15T08:36:09Z".to_owned(),
            };
        }
        if work.item.item_id == "tls-midstream" {
            // Must resume with the existing .part intact and complete.
            assert!(
                fs::read(format!("{}.part", dest.display())).is_ok(),
                ".part checkpoint must survive into the automatic tail retry"
            );
            let _ = fs::remove_file(format!("{}.part", dest.display()));
        }
        fs::write(&dest, format!("completed-{}", work.item.item_id)).unwrap();
        DownloadItemResult {
            task_id: work.task.task_id,
            item_id: work.item.item_id,
            outcome: DownloadOutcome::Completed,
            destination: dest,
            bytes_written: 14_000_000_000,
            attempt_count: 1,
            failure: None,
            finished_at: "2026-12-15T08:57:00Z".to_owned(),
        }
    }
}

#[test]
fn mid_stream_tls_network_failure_is_retried_at_batch_tail_resuming_from_part() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "tls-tail-task",
        &["tls-midstream", "ok-sibling"],
        &dir.0.join("out"),
        2,
    );
    drop(store.lock().unwrap());
    let worker = Arc::new(MidStreamTlsWorker::new());
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    wait_for("mid-stream tls task completion", || {
        let status = task_status(&store, "tls-tail-task");
        status == insar_core::TaskLifecycleStatus::Completed
            || status == insar_core::TaskLifecycleStatus::Failed
    });
    assert_eq!(
        task_status(&store, "tls-tail-task"),
        insar_core::TaskLifecycleStatus::Completed,
        "mid-stream network_cause=tls must auto-retry from .part and complete"
    );
    assert_eq!(worker.attempts_of("tls-midstream"), 2);
    assert_eq!(worker.attempts_of("ok-sibling"), 1);
    let seq = worker.sequence();
    let retry_idx = seq
        .iter()
        .position(|entry| entry == "tls-midstream:2")
        .expect("tls-midstream tail retry must execute");
    assert!(
        seq[..retry_idx].contains(&"ok-sibling:1".to_owned()),
        "healthy sibling finishes before tail retry: {seq:?}"
    );
    scheduler.shutdown();
}

#[test]
fn tls_certificate_verification_failure_never_defers_for_tail_retry() {
    let dir = TempDir::new();
    let database = dir.0.join("store.sqlite3");
    let store = Arc::new(Mutex::new(TaskStore::open(&database).unwrap()));
    seed_task(
        &mut store.lock().unwrap(),
        "tls-cert-task",
        &["tls-cert-invalid", "ok-sibling"],
        &dir.0.join("out"),
        2,
    );
    drop(store.lock().unwrap());
    let worker = Arc::new(MidStreamTlsWorker::new());
    let trait_worker: Arc<dyn DownloadWorker> = worker.clone();
    let scheduler = DownloadScheduler::start_with_store(
        Arc::clone(&store),
        trait_worker,
        Duration::from_millis(20),
    );
    wait_for("tls cert task failure", || {
        task_status(&store, "tls-cert-task") == insar_core::TaskLifecycleStatus::Failed
    });
    assert_eq!(
        worker.attempts_of("tls-cert-invalid"),
        1,
        "tls_certificate errors must fail without tail retry"
    );
    assert_eq!(worker.attempts_of("ok-sibling"), 1);
    scheduler.shutdown();
}
