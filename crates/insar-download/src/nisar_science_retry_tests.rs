//! Bounded automatic retry of one science Range after a transient failure
//! (design 2026-10-17 §3 and §6). Loopback responses only: the real executor,
//! the real HTTP 206 validation path and the in-memory checkpoint anchor.
use super::*;
use crate::nisar_science_transfer_v2::{
    advance_legacy_science_state_v2_for_test, wait_for_science_retry_with_clock,
    LegacyScienceChangeV2ForTest, NisarScienceFailureDiagnosticV2,
    NisarScienceTransferProgressV2 as Progress, NisarSubsetScienceRangeExecutorV2,
    NisarSubsetScienceRemoteSourceV2, NisarSubsetScienceTransferErrorV2 as Error,
    ScienceRetryClock,
};
use std::sync::atomic::AtomicBool;

/// Serves the scripted responses in order and records every request. Extra
/// connections are recorded and closed without a reply, so a missing request
/// never blocks the test and an unexpected one is visible.
struct RetryScienceServer {
    url_root: String,
    done: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<String>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl RetryScienceServer {
    fn start(responses: Vec<Vec<u8>>) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url_root = format!("http://{}", listener.local_addr().unwrap());
        let done = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (worker_done, captured) = (Arc::clone(&done), Arc::clone(&requests));
        let worker = thread::spawn(move || {
            let mut script = responses.into_iter();
            let deadline = Instant::now() + Duration::from_secs(120);
            while !worker_done.load(Ordering::SeqCst) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream.set_nodelay(true).unwrap();
                        captured
                            .lock()
                            .unwrap()
                            .push(read_science_request(&mut stream));
                        if let Some(response) = script.next() {
                            let _ = stream.write_all(&response);
                            let _ = stream.flush();
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("retry science server accept failed: {error}"),
                }
            }
        });
        Self {
            url_root,
            done,
            requests,
            worker: Some(worker),
        }
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn finish(mut self) -> Vec<String> {
        self.done.store(true, Ordering::SeqCst);
        self.worker.take().unwrap().join().unwrap();
        self.requests.lock().unwrap().clone()
    }
}

struct RetryCase {
    _case: ReadyCase,
    work: DownloadWork,
    completed: NisarSubsetPlanningCompleteV2,
    bootstrap: Arc<NisarSubsetLocalHdf5MetadataBootstrapV2>,
    source_path: PathBuf,
    ranges: Vec<NisarSubsetPhysicalRangeV2>,
    /// Shared so a test hook can inject a later Store failpoint.
    anchor: Arc<ScienceCheckpointAnchorFixture>,
}

fn retry_case(label: &str) -> RetryCase {
    let (case, intent, bootstrap, source_path) =
        concrete_fixture(label, NisarSubsetFrequency::A, &["HH"]);
    let mut work = work(&case, &intent);
    let completed = plan_and_freeze_nisar_subset_v2_with(
        &work,
        &WorkerControl::default(),
        bootstrap.as_ref(),
        |ready, _| Ok(ready.proposed_plan),
    )
    .unwrap();
    embed_nisar_subset_plan_v2_envelope(&mut work.item.metadata, completed.frozen_plan()).unwrap();
    let ranges = completed
        .physical_execution_plan()
        .execution_transfer_ranges()
        .unwrap();
    assert!(ranges.len() >= 5, "the retry cases need several Ranges");
    RetryCase {
        _case: case,
        work,
        completed,
        bootstrap,
        source_path,
        ranges,
        anchor: Arc::new(ScienceCheckpointAnchorFixture::default()),
    }
}

impl RetryCase {
    fn physical(&self) -> &NisarSubsetPhysicalExecutionPlanV2 {
        self.completed.physical_execution_plan()
    }

    fn ok(&self, index: usize) -> Vec<u8> {
        let range = &self.ranges[index];
        exact_science_response(
            range,
            self.physical().source_size(),
            &self.physical().source_validator().value,
            &source_range_bytes(&self.source_path, range),
        )
    }

    fn ok_from(&self, first: usize) -> Vec<Vec<u8>> {
        (first..self.ranges.len())
            .map(|index| self.ok(index))
            .collect()
    }

    /// Full 206 headers, then the connection closes after half of the body.
    fn truncated(&self, index: usize) -> Vec<u8> {
        let mut response = self.ok(index);
        let body = self.ranges[index].len().unwrap() as usize;
        assert!(body >= 2);
        response.truncate(response.len() - body / 2);
        response
    }

    fn executor(&self, server: &RetryScienceServer) -> NisarSubsetScienceRangeExecutorV2 {
        NisarSubsetScienceRangeExecutorV2::new(science_http(), self.asset(server))
            .unwrap()
            .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO))
    }

    fn asset(&self, server: &RetryScienceServer) -> ResolvedAsset {
        science_asset(
            &server.url_root,
            self.physical(),
            Some(&self.physical().source_validator().value),
            None,
            None,
        )
    }

    fn authority(&self, server: &RetryScienceServer) -> StaticScienceAuthorityFixture<'_> {
        StaticScienceAuthorityFixture {
            plan: self.physical().clone(),
            statistics: self.completed.bootstrap_statistics().clone(),
            workspace: self.bootstrap.science_workspace_v2(),
            remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
                self.asset(server).effective_url(),
                &self.work,
                &self.completed,
                self.physical(),
            )
            .unwrap(),
            anchor: &self.anchor,
        }
    }

    fn checkpoint(&self) -> Value {
        serde_json::from_str(
            &self
                .bootstrap
                .science_workspace_v2()
                .load_science_checkpoint_v2()
                .unwrap()
                .unwrap(),
        )
        .unwrap()
    }

    fn requests_for(&self, requests: &[String], index: usize) -> usize {
        let range = &self.ranges[index];
        let expected = format!("bytes={}-{}", range.start(), range.end_exclusive() - 1);
        requests
            .iter()
            .filter(|request| science_request_header(request, "Range") == Some(expected.as_str()))
            .count()
    }
}

fn status_only(status: &str) -> Vec<u8> {
    science_response(status, &[("Content-Length", "0".to_owned())], &[])
}

fn counter(checkpoint: &Value, key: &str) -> u64 {
    checkpoint[key].as_u64().unwrap_or_else(|| panic!("{key}"))
}

/// A transient failure of one Range is retried once and the Range then
/// completes: two requests with the identical Range, one failed attempt charged
/// (never refunded) and every Range committed exactly once.
#[test]
fn science_retry_v2_recovers_from_503_connection_reset_and_truncated_body() {
    for kind in ["503", "reset", "truncated"] {
        let case = retry_case(&format!("science-retry-v2-recover-{kind}"));
        let failed = match kind {
            "503" => status_only("503 Service Unavailable"),
            "reset" => Vec::new(),
            "truncated" => case.truncated(1),
            _ => unreachable!(),
        };
        let mut script = vec![case.ok(0), failed];
        script.extend(case.ok_from(1));
        let server = RetryScienceServer::start(script);
        let executor = case.executor(&server);
        let result = executor
            .execute(
                &case.work,
                &case.completed,
                &case.authority(&server),
                &WorkerControl::default(),
            )
            .unwrap_or_else(|error| panic!("{kind}: {error:?}"));
        assert!(result.complete(), "{kind}");
        let requests = server.finish();
        assert_eq!(requests.len(), case.ranges.len() + 1, "{kind}");
        assert_eq!(
            case.requests_for(&requests, 1),
            2,
            "{kind}: same Range retried"
        );
        for index in (0..case.ranges.len()).filter(|index| *index != 1) {
            assert_eq!(
                case.requests_for(&requests, index),
                1,
                "{kind}: Range {index}"
            );
        }
        let checkpoint = case.checkpoint();
        assert_eq!(
            counter(&checkpoint, "failed_science_request_count"),
            1,
            "{kind}"
        );
        assert_eq!(
            counter(&checkpoint, "indeterminate_science_request_count"),
            0
        );
        assert_eq!(
            counter(&checkpoint, "committed_science_request_count"),
            case.ranges.len() as u64,
            "{kind}"
        );
        let total: u64 = case.ranges.iter().map(|range| range.len().unwrap()).sum();
        assert_eq!(
            counter(&checkpoint, "committed_science_response_body_bytes"),
            total,
            "{kind}"
        );
        assert_eq!(
            executor.last_failure_diagnostic(),
            None,
            "{kind}: success clears it"
        );
    }
}

/// HTTP 200 for a Range is never retried and never falls back to a full scene.
#[test]
fn science_retry_v2_treats_http_200_as_terminal_without_retry() {
    let case = retry_case("science-retry-v2-http-200");
    let full = science_response(
        "200 OK",
        &[
            ("ETag", case.physical().source_validator().value.clone()),
            ("Content-Length", "1".to_owned()),
        ],
        b"x",
    );
    let server = RetryScienceServer::start(vec![full]);
    let executor = case.executor(&server);
    let error = executor
        .execute(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(error, Error::RangeUnsupported);
    assert_eq!(server.finish().len(), 1);
    let diagnostic = executor.last_failure_diagnostic().unwrap();
    assert_eq!(diagnostic.http_status, Some(200));
    assert_eq!(diagnostic.attempts, 1);
    assert!(!diagnostic.transient);
}

/// A Range still rejected with 401 after one successful refresh is terminal and
/// keeps the real HTTP status; it is not retried as a transient failure.
#[test]
fn science_retry_v2_rejection_after_refresh_is_terminal_with_its_status() {
    let case = retry_case("science-retry-v2-401-after-refresh");
    let server = RetryScienceServer::start(vec![
        status_only("401 Unauthorized"),
        status_only("401 Unauthorized"),
    ]);
    let executor = case.executor(&server);
    let mut refreshes = 0;
    let error = executor
        .execute_with_progress_and_auth_refresh(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
            &mut |_| {},
            &mut |_, _| {
                refreshes += 1;
                Ok(case.asset(&server))
            },
        )
        .unwrap_err();
    assert_eq!(error, Error::ResponseInvalid);
    assert_eq!(refreshes, 1);
    assert_eq!(server.finish().len(), 2);
    let diagnostic = executor.last_failure_diagnostic().unwrap();
    assert_eq!(diagnostic.http_status, Some(401));
    assert_eq!(diagnostic.attempts, 1);
    assert!(!diagnostic.transient);
}

/// Three attempts of one Range all answered 503: the Range fails after the
/// first attempt plus two automatic retries, with the real status and count.
#[test]
fn science_retry_v2_three_503_attempts_end_with_status_and_attempt_count() {
    let case = retry_case("science-retry-v2-503-exhausted");
    let server = RetryScienceServer::start(vec![
        status_only("503 Service Unavailable"),
        status_only("503 Service Unavailable"),
        status_only("503 Service Unavailable"),
    ]);
    let executor = case.executor(&server);
    let error = executor
        .execute(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(error, Error::Transport);
    let requests = server.finish();
    assert_eq!(requests.len(), 3);
    assert_eq!(case.requests_for(&requests, 0), 3);
    assert_eq!(
        executor.last_failure_diagnostic(),
        Some(NisarScienceFailureDiagnosticV2 {
            range_index: 0,
            range_count: case.ranges.len(),
            attempts: 3,
            automatic_retries: 2,
            http_status: Some(503),
            transport_cause: Some("retryable_http_status"),
            transient: true,
            auth_refresh_failure: false,
            budget_stopped: false,
        })
    );
    let checkpoint = case.checkpoint();
    assert_eq!(counter(&checkpoint, "failed_science_request_count"), 3);
    assert!(checkpoint["pending_attempt"].is_null());
    assert_eq!(checkpoint["state"], "Interrupted");
}

/// At most eight automatic retries per execution: four Ranges that each need
/// two retries use them all, so the next Range's first failure is terminal.
#[test]
fn science_retry_v2_execution_wide_retry_cap_is_eight() {
    let case = retry_case("science-retry-v2-execution-cap");
    let mut script = Vec::new();
    for index in 0..4 {
        script.push(status_only("503 Service Unavailable"));
        script.push(status_only("502 Bad Gateway"));
        script.push(case.ok(index));
    }
    script.push(status_only("503 Service Unavailable"));
    let server = RetryScienceServer::start(script);
    let executor = case.executor(&server);
    let error = executor
        .execute(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(error, Error::Transport);
    assert_eq!(server.finish().len(), 13);
    let diagnostic = executor.last_failure_diagnostic().unwrap();
    assert_eq!(diagnostic.range_index, 4);
    assert_eq!(diagnostic.attempts, 1);
    assert_eq!(diagnostic.automatic_retries, 8);
    assert_eq!(
        counter(&case.checkpoint(), "committed_science_request_count"),
        4
    );
}

/// A pause or cancel during the retry backoff takes effect at once (well within
/// 200 ms of the request) and a later continue fetches only the remaining Ranges.
#[test]
fn science_retry_v2_pause_or_cancel_during_backoff_is_immediate_and_resume_fetches_remaining() {
    for cancel in [false, true] {
        let case = retry_case(&format!("science-retry-v2-backoff-stop-{cancel}"));
        let mut script = vec![case.ok(0), status_only("503 Service Unavailable")];
        script.extend(case.ok_from(1));
        let server = RetryScienceServer::start(script);
        // The real 5 s backoff: only an immediate stop keeps this test fast.
        let executor =
            NisarSubsetScienceRangeExecutorV2::new(science_http(), case.asset(&server)).unwrap();
        let control = WorkerControl::default();
        let stop_control = control.clone();
        let requests = Arc::clone(&server.requests);
        let stopper = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            while requests.lock().unwrap().len() < 2 {
                assert!(
                    Instant::now() < deadline,
                    "the failed attempt never arrived"
                );
                thread::sleep(Duration::from_millis(2));
            }
            thread::sleep(Duration::from_millis(300));
            if cancel {
                stop_control.cancel_for_test();
            } else {
                stop_control.set_paused_for_test(true);
            }
            Instant::now()
        });
        let error = executor
            .execute(
                &case.work,
                &case.completed,
                &case.authority(&server),
                &control,
            )
            .unwrap_err();
        let returned = Instant::now();
        let stopped_at = stopper.join().unwrap();
        assert_eq!(
            error,
            if cancel {
                Error::Cancelled
            } else {
                Error::Paused
            }
        );
        assert!(
            returned.duration_since(stopped_at) < Duration::from_millis(200),
            "stop took {:?}",
            returned.duration_since(stopped_at)
        );
        assert_eq!(server.request_count(), 2, "nothing is sent after the stop");
        let checkpoint = case.checkpoint();
        assert!(checkpoint["pending_attempt"].is_null());
        assert_eq!(checkpoint["completed_ranges"].as_array().unwrap().len(), 1);
        if !cancel {
            let resumed = case.executor(&server);
            let result = resumed
                .execute(
                    &case.work,
                    &case.completed,
                    &case.authority(&server),
                    &WorkerControl::default(),
                )
                .unwrap();
            assert!(result.complete());
        }
        let requests = server.finish();
        assert_eq!(
            case.requests_for(&requests, 0),
            1,
            "a completed Range is never refetched"
        );
        if !cancel {
            assert_eq!(requests.len(), case.ranges.len() + 1);
        }
    }
}

/// When the remaining request budget covers only the failed attempt, the retry
/// stops before anything is sent and keeps the last real cause.
#[test]
fn science_retry_v2_stops_before_sending_when_the_budget_cannot_cover_a_retry() {
    let case = retry_case("science-retry-v2-budget-stop");
    // One server keeps the frozen URL identity across both executions.
    let server =
        RetryScienceServer::start(vec![case.ok(0), status_only("503 Service Unavailable")]);
    // First execution: commit Range 0, then pause so a checkpoint exists.
    let control = WorkerControl::default();
    let paused = control.clone();
    let first = case
        .executor(&server)
        .with_after_commit_hook_for_test(Arc::new(move |_| paused.set_paused_for_test(true)));
    assert_eq!(
        first
            .execute(
                &case.work,
                &case.completed,
                &case.authority(&server),
                &control
            )
            .unwrap_err(),
        Error::Paused
    );
    assert_eq!(server.request_count(), 1);
    // Charge already-spent failed requests so exactly one request slot remains.
    let checkpoint = case.checkpoint();
    let budget = case.physical().budget_projection();
    let limit = budget
        .max_science_request_count()
        .min(budget.max_request_count() - counter(&checkpoint, "committed_planning_request_count"));
    let spent = counter(&checkpoint, "reserved_science_request_count");
    let (lineage, record) = case.anchor.state.lock().unwrap().clone().unwrap();
    let advanced = advance_legacy_science_state_v2_for_test(
        case.bootstrap.science_workspace_v2(),
        &record,
        &[LegacyScienceChangeV2ForTest::ChargeFailedRequests(
            limit - spent - 1,
        )],
        false,
    );
    *case.anchor.state.lock().unwrap() = Some((lineage, advanced));
    let executor = case.executor(&server);
    let error = executor
        .execute(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(error, Error::CombinedBudgetExceeded);
    assert_eq!(server.finish().len(), 2, "the retry is never sent");
    let diagnostic = executor.last_failure_diagnostic().unwrap();
    assert!(diagnostic.budget_stopped);
    assert_eq!(diagnostic.http_status, Some(503));
    assert_eq!(diagnostic.range_index, 1);
    assert_eq!(diagnostic.attempts, 1);
}

/// Commits Range 0 in a first execution, then charges already-spent failed
/// requests so exactly `remaining` request slots are left for the next one.
fn leave_request_slots(case: &RetryCase, server: &RetryScienceServer, remaining: u64) {
    let control = WorkerControl::default();
    let paused = control.clone();
    let first = case
        .executor(server)
        .with_after_commit_hook_for_test(Arc::new(move |_| paused.set_paused_for_test(true)));
    assert_eq!(
        first
            .execute(
                &case.work,
                &case.completed,
                &case.authority(server),
                &control
            )
            .unwrap_err(),
        Error::Paused
    );
    let checkpoint = case.checkpoint();
    let budget = case.physical().budget_projection();
    let limit = budget
        .max_science_request_count()
        .min(budget.max_request_count() - counter(&checkpoint, "committed_planning_request_count"));
    let spent = counter(&checkpoint, "reserved_science_request_count");
    let (lineage, record) = case.anchor.state.lock().unwrap().clone().unwrap();
    let advanced = advance_legacy_science_state_v2_for_test(
        case.bootstrap.science_workspace_v2(),
        &record,
        &[LegacyScienceChangeV2ForTest::ChargeFailedRequests(
            limit - spent - remaining,
        )],
        false,
    );
    *case.anchor.state.lock().unwrap() = Some((lineage, advanced));
}

/// Review 2026-10-17 round 2, P1-1 (recover, then exhaust): Range 1 recovers
/// after one 503; Range 2 then cannot reserve its first request. That budget
/// stop has no cause of its own, so no diagnostic of the recovered Range may
/// remain to be reported as "Range 2/N HTTP 503, retry later".
#[test]
fn science_retry_v2_recovered_range_leaves_no_diagnostic_for_a_later_budget_stop() {
    let case = retry_case("science-retry-v2-recover-then-exhaust");
    let server = RetryScienceServer::start(vec![
        case.ok(0),
        status_only("503 Service Unavailable"),
        case.ok(1),
    ]);
    leave_request_slots(&case, &server, 2);
    let executor = case.executor(&server);
    let error = executor
        .execute(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(error, Error::CombinedBudgetExceeded);
    let requests = server.finish();
    assert_eq!(requests.len(), 3, "Range 2 is never sent");
    assert_eq!(case.requests_for(&requests, 1), 2, "Range 1 recovered");
    assert_eq!(
        counter(&case.checkpoint(), "committed_science_request_count"),
        2
    );
    assert_eq!(executor.last_failure_diagnostic(), None);
    assert_eq!(executor.failure_diagnostic_for(error), None);
}

/// Review 2026-10-17 round 2, P1-1 (recover, then a local error): after Range 1
/// recovers, a local Store failure on Range 2's reservation ends the execution.
/// The returned local error keeps no diagnostic of the earlier remote failure.
#[test]
fn science_retry_v2_recovered_range_leaves_no_diagnostic_for_a_later_local_error() {
    let case = retry_case("science-retry-v2-recover-then-local");
    let mut script = vec![case.ok(0), status_only("503 Service Unavailable")];
    script.extend(case.ok_from(1));
    let server = RetryScienceServer::start(script);
    let anchor = Arc::clone(&case.anchor);
    let executor = case
        .executor(&server)
        .with_after_commit_hook_for_test(Arc::new(move |index| {
            if index == 1 {
                anchor.fail_after_pending_cas(ScienceAnchorPendingFailpoint::Reservation);
            }
        }));
    let error = executor
        .execute(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(error, Error::Persistence);
    let requests = server.finish();
    assert_eq!(requests.len(), 3, "Range 2 is never sent");
    assert_eq!(case.requests_for(&requests, 1), 2, "Range 1 recovered");
    assert_eq!(executor.last_failure_diagnostic(), None);
    assert_eq!(executor.failure_diagnostic_for(error), None);
}

/// Review 2026-10-17 round 2, P1-1 (same Range, other class): a transient 503
/// is due for a retry, but the retry's durable reservation fails locally. The
/// local error is reported as itself, never with the 503's retryable summary.
#[test]
fn science_retry_v2_transient_cause_is_not_reported_for_a_local_error_of_the_same_range() {
    let case = retry_case("science-retry-v2-transient-then-local");
    let server =
        RetryScienceServer::start(vec![case.ok(0), status_only("503 Service Unavailable")]);
    let anchor = Arc::clone(&case.anchor);
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), case.asset(&server))
        .unwrap()
        .with_retry_backoff_for_test(Arc::new(move |_, _| {
            anchor.fail_after_pending_cas(ScienceAnchorPendingFailpoint::Reservation);
            Duration::ZERO
        }));
    let error = executor
        .execute(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(error, Error::Persistence);
    assert_eq!(server.finish().len(), 2, "the retry is never sent");
    assert_eq!(executor.last_failure_diagnostic(), None);
    assert_eq!(executor.failure_diagnostic_for(error), None);
    assert_eq!(executor.failure_diagnostic_for(Error::Transport), None);
}

/// The diagnostic of a failure that did end the execution is reported only for
/// that exact error.
#[test]
fn science_retry_v2_diagnostic_is_bound_to_the_error_it_describes() {
    let case = retry_case("science-retry-v2-diagnostic-binding");
    let server = RetryScienceServer::start(vec![
        status_only("503 Service Unavailable"),
        status_only("503 Service Unavailable"),
        status_only("503 Service Unavailable"),
    ]);
    let executor = case.executor(&server);
    let error = executor
        .execute(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(error, Error::Transport);
    server.finish();
    let diagnostic = executor.failure_diagnostic_for(Error::Transport).unwrap();
    assert_eq!((diagnostic.range_index, diagnostic.attempts), (0, 3));
    for other in [
        Error::Persistence,
        Error::RecoveryInvalid,
        Error::CombinedBudgetExceeded,
    ] {
        assert_eq!(executor.failure_diagnostic_for(other), None, "{other:?}");
    }
}

/// Review 2026-10-17 round 2, P2-2: the end of the science transfer is
/// reported right after the last Range commit, before the final verification,
/// so the task card shows the output phase at once instead of after that
/// verification. A continue whose science is already complete reports only
/// the end of the transfer, without any byte.
#[test]
fn science_transfer_v2_reports_transfer_complete_before_the_final_verification() {
    let case = retry_case("science-transfer-complete-event");
    let server = RetryScienceServer::start(case.ok_from(0));
    let events = Arc::new(Mutex::new(Vec::new()));
    let at_final = Arc::new(Mutex::new(None));
    let (hook_events, hook_at_final) = (Arc::clone(&events), Arc::clone(&at_final));
    let executor = case
        .executor(&server)
        .with_before_final_revalidation_hook_for_test(Arc::new(move || {
            *hook_at_final.lock().unwrap() = Some(hook_events.lock().unwrap().clone());
        }));
    let result = executor
        .execute_with_progress(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
            &mut |event| events.lock().unwrap().push(event),
        )
        .unwrap();
    assert!(result.complete());
    let at_final: Vec<Progress> = at_final.lock().unwrap().clone().unwrap();
    assert_eq!(at_final.last(), Some(&Progress::TransferComplete));
    assert_eq!(
        at_final
            .iter()
            .filter(|event| **event == Progress::TransferComplete)
            .count(),
        1
    );
    let bytes: u64 = at_final
        .iter()
        .map(|event| match event {
            Progress::Bytes(bytes) => *bytes,
            Progress::Stalled | Progress::TransferComplete | Progress::Committed(_) => 0,
        })
        .sum();
    let total: u64 = case.ranges.iter().map(|range| range.len().unwrap()).sum();
    assert_eq!(bytes, total);
    assert_eq!(
        *events.lock().unwrap(),
        at_final,
        "nothing is reported after the final verification starts"
    );
    let mut resumed = Vec::new();
    let result = case
        .executor(&server)
        .execute_with_progress(
            &case.work,
            &case.completed,
            &case.authority(&server),
            &WorkerControl::default(),
            &mut |event| resumed.push(event),
        )
        .unwrap();
    assert!(result.complete());
    assert_eq!(resumed, vec![Progress::TransferComplete]);
    assert_eq!(server.finish().len(), case.ranges.len());
}

/// Review 2026-10-17 round 2, P2-4: with the real backoff the first automatic
/// retry of a Range waits 5 s and the second 20 s; an HTTP 429 waits at least
/// 30 s for both. The waits are observed through an injected wait, so the
/// test never sleeps.
#[test]
fn science_retry_v2_backoff_waits_5_then_20_seconds_and_429_at_least_30() {
    for (label, status, expected) in [
        (
            "science-retry-v2-backoff-503",
            "503 Service Unavailable",
            [5, 20],
        ),
        (
            "science-retry-v2-backoff-429",
            "429 Too Many Requests",
            [30, 30],
        ),
    ] {
        let case = retry_case(label);
        let mut script = vec![status_only(status), status_only(status)];
        script.extend(case.ok_from(0));
        let server = RetryScienceServer::start(script);
        let waits = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&waits);
        let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), case.asset(&server))
            .unwrap()
            .with_retry_wait_for_test(Arc::new(move |delay, _| {
                recorded.lock().unwrap().push(delay);
                false
            }));
        // The injected wait replaces the interruptible sleep entirely.
        let result = executor
            .execute(
                &case.work,
                &case.completed,
                &case.authority(&server),
                &WorkerControl::default(),
            )
            .unwrap();
        assert!(result.complete(), "{label}");
        assert_eq!(
            *waits.lock().unwrap(),
            expected.map(Duration::from_secs).to_vec(),
            "{label}"
        );
        assert_eq!(case.requests_for(&server.finish(), 0), 3, "{label}");
    }
}

/// Sleeping advances virtual time at once; the hook runs after every sleep.
struct VirtualRetryClock {
    start: Instant,
    elapsed: Mutex<Duration>,
    after_sleep: Box<dyn Fn(Duration) + Send + Sync>,
}

impl VirtualRetryClock {
    fn new(after_sleep: impl Fn(Duration) + Send + Sync + 'static) -> Self {
        Self {
            start: Instant::now(),
            elapsed: Mutex::new(Duration::ZERO),
            after_sleep: Box::new(after_sleep),
        }
    }

    fn elapsed(&self) -> Duration {
        *self.elapsed.lock().unwrap()
    }
}

impl ScienceRetryClock for VirtualRetryClock {
    fn now(&self) -> Instant {
        self.start + self.elapsed()
    }

    fn sleep(&self, duration: Duration) {
        let elapsed = {
            let mut elapsed = self.elapsed.lock().unwrap();
            *elapsed += duration;
            *elapsed
        };
        (self.after_sleep)(elapsed);
    }
}

/// Review 2026-10-17 round 2, P2-4: the interruptible wait spends the full
/// backoff on its clock (20 s; 30 s for a 429) and ends at once when a pause
/// arrives, measured on an injected clock without sleeping.
#[test]
fn science_retry_v2_backoff_wait_spends_the_full_delay_and_stops_on_pause() {
    for seconds in [20, 30] {
        let clock = VirtualRetryClock::new(|_| {});
        let real = Instant::now();
        assert!(!wait_for_science_retry_with_clock(
            Duration::from_secs(seconds),
            &WorkerControl::default(),
            &clock
        ));
        assert_eq!(clock.elapsed(), Duration::from_secs(seconds));
        assert!(real.elapsed() < Duration::from_secs(1));
    }
    let control = WorkerControl::default();
    let pausing = control.clone();
    let clock = VirtualRetryClock::new(move |elapsed| {
        if elapsed >= Duration::from_secs(10) {
            pausing.set_paused_for_test(true);
        }
    });
    assert!(wait_for_science_retry_with_clock(
        Duration::from_secs(20),
        &control,
        &clock
    ));
    let elapsed = clock.elapsed();
    assert!(
        elapsed >= Duration::from_secs(10)
            && elapsed <= Duration::from_secs(10) + Duration::from_millis(20),
        "{elapsed:?}"
    );
}

#[test]
fn coalesced_science_execution_fetches_500_plus_chunks_across_26_clusters_and_executes_single_cluster_http(
) {
    // 1. Verify cluster partitioning reduces 533 planned ranges (1 huge dependency band + 25 ~40 MiB
    // contiguous HH chunk bands) down to exact 26 coalesced HTTP Range clusters without skipping a range.
    let mib = 1024_u64 * 1024;
    let owner = |index: u64| NisarSubsetPhysicalLogicalOwnerV2 {
        dataset_path: "/science/SSAR/RSLC/swaths/frequencyA/HH".to_owned(),
        polarization: Some("HH".to_owned()),
        component_id: Some(0),
        window_sha256: Some("a".repeat(64)),
        logical_chunk: Some([index, 0]),
    };
    let mut planned_533 = vec![NisarSubsetPhysicalRangeV2::for_cluster_prefetch(
        1_412_792_320,
        1_930_526_720,
        vec![owner(0)],
    )];
    let mut band_cursor = 5_121_069_720_u64;
    let mut next_idx = 1_u64;
    for _band in 0..25 {
        for _chunk in 0..21 {
            let chunk_len = 1_806_000_u64;
            planned_533.push(NisarSubsetPhysicalRangeV2::for_cluster_prefetch(
                band_cursor,
                band_cursor + chunk_len,
                vec![owner(next_idx)],
            ));
            band_cursor += chunk_len;
            next_idx += 1;
        }
        // Leave 128 MiB unrequested gap between bands; 1 + 25*21 = 526 ranges, add 7 in band 25 tail.
        band_cursor += 128 * mib;
    }
    for _extra in 0..7 {
        let last_end = planned_533.last().unwrap().end_exclusive();
        planned_533.push(NisarSubsetPhysicalRangeV2::for_cluster_prefetch(
            last_end,
            last_end + 1_806_000,
            vec![owner(next_idx)],
        ));
        next_idx += 1;
    }
    assert_eq!(planned_533.len(), 533);

    let mut cluster_count = 0_usize;
    let mut covered_indices = Vec::new();
    let empty_handled = std::collections::BTreeSet::new();
    let mut idx = 0_usize;
    while idx < planned_533.len() {
        if let Some(cluster) = crate::nisar_science_transfer_v2::select_science_coalesced_cluster_v2(
            &planned_533,
            &empty_handled,
            idx,
            crate::nisar_science_transfer_v2::NISAR_BHOONIDHI_SCIENCE_COALESCE_MAX_SPAN_BYTES_V2,
            crate::nisar_science_transfer_v2::NISAR_SCIENCE_COALESCE_MAX_GAP_BYTES_V2,
            1000,
            64 * mib,
        ) {
            let cluster_start = cluster[0].1.start();
            let cluster_end = cluster[cluster.len() - 1].1.end_exclusive();
            assert!(
                cluster_end - cluster_start
                    <= crate::nisar_science_transfer_v2::NISAR_BHOONIDHI_SCIENCE_COALESCE_MAX_SPAN_BYTES_V2
            );
            for (slice_idx, _) in &cluster {
                covered_indices.push(*slice_idx);
            }
            cluster_count += 1;
            idx += cluster.len();
        } else {
            covered_indices.push(idx);
            cluster_count += 1;
            idx += 1;
        }
    }
    assert_eq!(covered_indices, (0..533).collect::<Vec<_>>());
    assert!(
        cluster_count <= 27,
        "expected <= 27 HTTP clusters across 533 chunks (26..27), got {cluster_count}"
    );

    // 2. Execute end-to-end over loopback HTTP with coalescing enabled on a multi-range fixture.
    let case = retry_case("coalesced-science-exec");
    let source = fs::read(&case.source_path).unwrap();
    let physical = case.physical().clone();
    let ranges = case.ranges.clone();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url_root = format!("http://{}", listener.local_addr().unwrap());
    let done = Arc::new(AtomicBool::new(false));
    let request_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_done = Arc::clone(&done);
    let req_counter = Arc::clone(&request_count);
    let source_bytes = source.clone();
    let source_len = source_bytes.len();
    let etag = physical.source_validator().value.clone();
    let handle = thread::spawn(move || {
        while !worker_done.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let req = read_science_request(&mut stream);
                    req_counter.fetch_add(1, Ordering::SeqCst);
                    let range_hdr = science_request_header(&req, "Range").unwrap();
                    let span = range_hdr.strip_prefix("bytes=").unwrap();
                    let (s_str, e_str) = span.split_once('-').unwrap();
                    let start: usize = s_str.parse().unwrap();
                    let end_incl: usize = e_str.parse().unwrap();
                    let end_excl = end_incl + 1;
                    let slice = &source_bytes[start..end_excl];
                    let body = science_response(
                        "206 Partial Content",
                        &[
                            ("ETag", etag.clone()),
                            ("Content-Length", slice.len().to_string()),
                            (
                                "Content-Range",
                                format!("bytes {start}-{end_incl}/{source_len}"),
                            ),
                        ],
                        slice,
                    );
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
    });

    let server_asset = science_asset(
        &url_root,
        &physical,
        Some(&physical.source_validator().value),
        None,
        None,
    );
    let authority = StaticScienceAuthorityFixture {
        plan: physical.clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            server_asset.effective_url(),
            &case.work,
            &case.completed,
            &physical,
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), server_asset)
        .unwrap()
        .with_science_coalesce_max_span_bytes(
            crate::nisar_science_transfer_v2::NISAR_BHOONIDHI_SCIENCE_COALESCE_MAX_SPAN_BYTES_V2,
        )
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let mut progress_events = Vec::new();
    let result = executor
        .execute_with_progress(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
            &mut |event| progress_events.push(event),
        )
        .expect("coalesced execution must succeed");
    done.store(true, Ordering::SeqCst);
    handle.join().unwrap();

    let committed_events: Vec<u64> = progress_events
        .iter()
        .filter_map(|event| match event {
            crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Committed(bytes) => {
                Some(*bytes)
            }
            _ => None,
        })
        .collect();
    assert!(
        !committed_events.is_empty(),
        "coalesced range commits must emit NisarScienceTransferProgressV2::Committed"
    );
    assert!(
        committed_events.windows(2).all(|w| w[0] <= w[1]),
        "Committed progress must be monotonically non-decreasing: {committed_events:?}"
    );
    let expected_committed_total: u64 = ranges.iter().map(|r| r.len().unwrap()).sum();
    assert_eq!(
        committed_events.last().copied(),
        Some(expected_committed_total),
        "last Committed event must equal total committed science bytes"
    );

    let actual_requests = request_count.load(Ordering::SeqCst) as u64;
    assert_eq!(result.completed_range_request_counts().len(), ranges.len());
    assert_eq!(
        result.completed_range_request_counts().iter().sum::<u64>(),
        actual_requests,
        "1 actual HTTP request must count as 1 request without fabricating per-slice requests"
    );
    assert_eq!(
        result.accounting().committed_science_request_count(),
        actual_requests
    );
    assert_eq!(result.accounting().science_request_count(), actual_requests);
    assert!(
        actual_requests < ranges.len() as u64,
        "expected coalesced requests ({actual_requests}) < total planned ranges ({})",
        ranges.len()
    );
    assert!(
        result.accounting().coalesced_follower_range_count() > 0,
        "expected coalesced follower ranges"
    );
    let expected_committed_bytes: u64 = ranges.iter().map(|r| r.len().unwrap()).sum();
    assert_eq!(
        result.accounting().committed_science_response_body_bytes(),
        expected_committed_bytes
    );
    assert_eq!(
        result.accounting().observed_science_response_body_bytes(),
        expected_committed_bytes + result.accounting().coalesced_gap_response_body_bytes()
    );
    assert_eq!(
        result.accounting().reserved_science_response_body_bytes(),
        result.accounting().observed_science_response_body_bytes()
    );
    let part = fs::read(case.bootstrap.science_workspace_v2().part_path()).unwrap();
    for range in &ranges {
        let s = range.start() as usize;
        let e = range.end_exclusive() as usize;
        assert_eq!(&part[s..e], &source[s..e], "corrupted bytes in [{s}, {e})");
    }
}

#[test]
fn coalesced_science_cluster_persists_durable_reservation_before_send_and_records_gap_bytes() {
    let case = retry_case("coalesced-science-durable-reservation");
    let source = fs::read(&case.source_path).unwrap();
    let physical = case.physical().clone();
    let ranges = case.ranges.clone();
    let budget = physical.budget_projection();
    let total_planned_bytes: u64 = ranges.iter().map(|r| r.len().unwrap()).sum();
    let initial_extra_gap_slack = budget
        .max_response_body_bytes()
        .saturating_sub(budget.committed_planning_response_body_bytes())
        .saturating_sub(total_planned_bytes);
    let remaining_req_slots = budget.remaining_science_request_count().min(
        budget
            .max_request_count()
            .saturating_sub(budget.committed_planning_request_count()),
    );
    let empty_handled = std::collections::BTreeSet::new();
    let first_cluster = crate::nisar_science_transfer_v2::select_science_coalesced_cluster_v2(
        &ranges,
        &empty_handled,
        0,
        crate::nisar_science_transfer_v2::NISAR_BHOONIDHI_SCIENCE_COALESCE_MAX_SPAN_BYTES_V2,
        crate::nisar_science_transfer_v2::NISAR_SCIENCE_COALESCE_MAX_GAP_BYTES_V2,
        remaining_req_slots,
        initial_extra_gap_slack,
    )
    .expect("fixture ranges must form at least one coalesced cluster");
    let expected_cluster_start = first_cluster[0].1.start();
    let expected_cluster_end = first_cluster.last().unwrap().1.end_exclusive();
    let expected_cluster_len = expected_cluster_end - expected_cluster_start;
    let planned_sum: u64 = first_cluster.iter().map(|(_, r)| r.len().unwrap()).sum();
    let expected_gap_bytes = expected_cluster_len - planned_sum;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url_root = format!("http://{}", listener.local_addr().unwrap());
    let done = Arc::new(AtomicBool::new(false));
    let worker_done = Arc::clone(&done);
    let source_bytes = source.clone();
    let source_len = source_bytes.len();
    let etag = physical.source_validator().value.clone();
    let workspace_for_server = case.bootstrap.science_workspace_v2().clone();
    let saw_durable_reservation_before_reply = Arc::new(AtomicBool::new(false));
    let saw_flag = Arc::clone(&saw_durable_reservation_before_reply);
    let handle = thread::spawn(move || {
        let mut req_idx = 0_usize;
        while !worker_done.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let req = read_science_request(&mut stream);
                    if req_idx == 0 {
                        let cp: Value = serde_json::from_str(
                            &workspace_for_server
                                .load_science_checkpoint_v2()
                                .unwrap()
                                .unwrap(),
                        )
                        .unwrap();
                        let pending = cp["pending_attempt"].as_object();
                        if let Some(p) = pending {
                            let ok = p["state"].as_str() == Some("Reserved")
                                && p["start"].as_u64() == Some(expected_cluster_start)
                                && p["end_exclusive"].as_u64() == Some(expected_cluster_end)
                                && p["reserved_response_body_bytes"].as_u64()
                                    == Some(expected_cluster_len)
                                && p["coalesced_cluster_indices"]
                                    .as_array()
                                    .is_some_and(|arr| arr.len() == first_cluster.len())
                                && cp["reserved_science_response_body_bytes"].as_u64()
                                    == Some(expected_cluster_len)
                                && cp["reserved_science_request_count"].as_u64().unwrap_or(0) >= 1;
                            saw_flag.store(ok, Ordering::SeqCst);
                        }
                    }
                    req_idx += 1;
                    let range_hdr = science_request_header(&req, "Range").unwrap();
                    let span = range_hdr.strip_prefix("bytes=").unwrap();
                    let (s_str, e_str) = span.split_once('-').unwrap();
                    let start: usize = s_str.parse().unwrap();
                    let end_incl: usize = e_str.parse().unwrap();
                    let end_excl = end_incl + 1;
                    let slice = &source_bytes[start..end_excl];
                    let body = science_response(
                        "206 Partial Content",
                        &[
                            ("ETag", etag.clone()),
                            ("Content-Length", slice.len().to_string()),
                            (
                                "Content-Range",
                                format!("bytes {start}-{end_incl}/{source_len}"),
                            ),
                        ],
                        slice,
                    );
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
    });

    let server_asset = science_asset(
        &url_root,
        &physical,
        Some(&physical.source_validator().value),
        None,
        None,
    );
    let authority = StaticScienceAuthorityFixture {
        plan: physical.clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            server_asset.effective_url(),
            &case.work,
            &case.completed,
            &physical,
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), server_asset)
        .unwrap()
        .with_science_coalesce_max_span_bytes(
            crate::nisar_science_transfer_v2::NISAR_BHOONIDHI_SCIENCE_COALESCE_MAX_SPAN_BYTES_V2,
        )
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let mut progress_events = Vec::new();
    let result = executor
        .execute_with_progress(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
            &mut |event| progress_events.push(event),
        )
        .expect("coalesced execution must succeed");
    done.store(true, Ordering::SeqCst);
    handle.join().unwrap();

    let committed_events: Vec<u64> = progress_events
        .iter()
        .filter_map(|event| match event {
            crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Committed(bytes) => {
                Some(*bytes)
            }
            _ => None,
        })
        .collect();
    assert!(
        !committed_events.is_empty(),
        "coalesced range commits must emit NisarScienceTransferProgressV2::Committed"
    );
    assert!(
        committed_events.windows(2).all(|w| w[0] <= w[1]),
        "Committed progress must be monotonically non-decreasing: {committed_events:?}"
    );
    let expected_committed_total: u64 = ranges.iter().map(|r| r.len().unwrap()).sum();
    assert_eq!(
        committed_events.last().copied(),
        Some(expected_committed_total),
        "last Committed event must equal total committed science bytes"
    );

    assert!(
        saw_durable_reservation_before_reply.load(Ordering::SeqCst),
        "cluster reservation must be durably persisted before HTTP send"
    );
    assert!(
        result.accounting().coalesced_gap_response_body_bytes() >= expected_gap_bytes,
        "bridged gap bytes must be preserved in accounting"
    );
    assert_eq!(
        result.completed_http_spans()[0],
        (expected_cluster_start, expected_cluster_end, 1)
    );
    #[cfg(feature = "nisar-subset-live-acceptance")]
    {
        let evidence_root = case._case._root.0.join("coalesced-evidence-check");
        let sink = crate::NisarLiveAcceptanceEvidenceSink::new_for_scene_generic_acceptance(
            &evidence_root,
            "test-baseline",
            "test-harness",
            "v2",
            "science",
        )
        .unwrap();
        sink.record_scope(
            physical
                .source_product_identity()
                .provider_product_id
                .as_str(),
            physical.source_size(),
            "none",
            "",
            physical.selected_frequency().clone(),
            "HH",
        )
        .unwrap();
        crate::production_worker::record_nisar_v2_science_evidence_for_test(
            &sink,
            &case.completed,
            &result,
        )
        .expect("coalesced science evidence recording must succeed");
        let ev = sink.snapshot();
        assert_eq!(ev.range_observations[0].start, expected_cluster_start);
        assert_eq!(ev.range_observations[0].end_exclusive, expected_cluster_end);
        assert_eq!(
            ev.range_observations[0].response_body_bytes,
            expected_cluster_end - expected_cluster_start
        );
        assert_eq!(
            ev.science_response_bytes,
            result.accounting().committed_science_response_body_bytes()
                + result.accounting().coalesced_gap_response_body_bytes()
        );
    }
}

#[test]
fn coalesced_science_cluster_revalidates_authority_and_part_identity_before_retry() {
    struct CountingRevalidateAuthority<'a> {
        inner: StaticScienceAuthorityFixture<'a>,
        revalidate_calls: Arc<AtomicUsize>,
        reject_on_second_call: bool,
    }
    impl crate::nisar_science_transfer_v2::science_authority_sealed::Sealed
        for CountingRevalidateAuthority<'_>
    {
    }
    impl crate::nisar_science_transfer_v2::NisarSubsetScienceAuthorityV2
        for CountingRevalidateAuthority<'_>
    {
        fn revalidate(
            &self,
            work: &DownloadWork,
            completed: &NisarSubsetPlanningCompleteV2,
            control: &WorkerControl,
        ) -> Result<
            (
                NisarSubsetPhysicalExecutionPlanV2,
                NisarSubsetBootstrapStatisticsV2,
            ),
            NisarSubsetPlanningErrorV2,
        > {
            self.inner.revalidate(work, completed, control)
        }
        fn revalidate_before_range(
            &self,
            work: &DownloadWork,
            completed: &NisarSubsetPlanningCompleteV2,
            plan: &NisarSubsetPhysicalExecutionPlanV2,
            control: &WorkerControl,
        ) -> Result<(), NisarSubsetPlanningErrorV2> {
            let call = self.revalidate_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.reject_on_second_call && call >= 2 {
                return Err(NisarSubsetPlanningErrorV2::SourceValidatorChanged);
            }
            self.inner
                .revalidate_before_range(work, completed, plan, control)
        }
        fn workspace(&self) -> &Hdf5RangeWorkspaceV1 {
            self.inner.workspace()
        }
        fn remote_source(
            &self,
        ) -> &crate::nisar_science_transfer_v2::NisarSubsetScienceRemoteSourceV2 {
            self.inner.remote_source()
        }
        fn checkpoint_anchor(
            &self,
        ) -> &dyn crate::nisar_science_transfer_v2::NisarSubsetScienceCheckpointAnchorV2 {
            self.inner.checkpoint_anchor()
        }
    }

    // 1. Authority change on retry aborts cleanly before sending a 2nd HTTP request.
    let case = retry_case("coalesced-cluster-revalidate-on-retry-auth");
    let ranges = case.ranges.clone();
    let server = RetryScienceServer::start(vec![status_only("503 Service Unavailable")]);
    let server_asset = case.asset(&server);
    let revalidate_calls = Arc::new(AtomicUsize::new(0));
    let authority = CountingRevalidateAuthority {
        inner: case.authority(&server),
        revalidate_calls: Arc::clone(&revalidate_calls),
        reject_on_second_call: true,
    };
    let two_chunk_span_cap = ranges[1].end_exclusive() - ranges[0].start();
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), server_asset)
        .unwrap()
        .with_science_coalesce_max_span_bytes(two_chunk_span_cap)
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let err = executor
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(err, Error::StrongValidatorChanged);
    assert_eq!(revalidate_calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        server.finish().len(),
        1,
        "authority revalidation on cluster retry must block before 2nd HTTP request"
    );

    // 2. Replacing the part file during backoff is caught by reopened part identity check before 2nd send.
    let case2 = retry_case("coalesced-cluster-revalidate-on-retry-part-swap");
    let physical2 = case2.physical().clone();
    let ranges2 = case2.ranges.clone();
    let server2 = RetryScienceServer::start(vec![status_only("503 Service Unavailable")]);
    let server_asset2 = case2.asset(&server2);
    let revalidate_calls2 = Arc::new(AtomicUsize::new(0));
    let authority2 = CountingRevalidateAuthority {
        inner: case2.authority(&server2),
        revalidate_calls: Arc::clone(&revalidate_calls2),
        reject_on_second_call: false,
    };
    let part_path = case2
        .bootstrap
        .science_workspace_v2()
        .part_path()
        .to_path_buf();
    let replacement_path = case2._case._root.0.join("swapped-part.h5");
    let source_size = physical2.source_size();
    let two_chunk_span_cap2 = ranges2[1].end_exclusive() - ranges2[0].start();
    let executor2 = NisarSubsetScienceRangeExecutorV2::new(science_http(), server_asset2)
        .unwrap()
        .with_science_coalesce_max_span_bytes(two_chunk_span_cap2)
        .with_retry_backoff_for_test(Arc::new(move |attempt, _| {
            if attempt == 1 {
                let f = fs::File::create(&replacement_path).unwrap();
                f.set_len(source_size).unwrap();
                f.sync_all().unwrap();
                fs::rename(&replacement_path, &part_path).unwrap();
            }
            Duration::ZERO
        }));
    let err2 = executor2
        .execute(
            &case2.work,
            &case2.completed,
            &authority2,
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(err2, Error::RecoveryInvalid);
    assert_eq!(revalidate_calls2.load(Ordering::SeqCst), 2);
    assert_eq!(
        server2.finish().len(),
        1,
        "part identity swap before cluster retry must fail before 2nd HTTP send"
    );
}

#[test]
fn coalesced_science_cluster_retries_after_transient_failure_and_records_failed_attempt() {
    let case = retry_case("coalesced-science-retry-503");
    let source = fs::read(&case.source_path).unwrap();
    let physical = case.physical().clone();
    let ranges = case.ranges.clone();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url_root = format!("http://{}", listener.local_addr().unwrap());
    let done = Arc::new(AtomicBool::new(false));
    let request_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_done = Arc::clone(&done);
    let req_counter = Arc::clone(&request_count);
    let source_bytes = source.clone();
    let source_len = source_bytes.len();
    let etag = physical.source_validator().value.clone();
    let handle = thread::spawn(move || {
        while !worker_done.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let req = read_science_request(&mut stream);
                    let n = req_counter.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        let _ = stream.write_all(&status_only("503 Service Unavailable"));
                        let _ = stream.flush();
                        continue;
                    }
                    let range_hdr = science_request_header(&req, "Range").unwrap();
                    let span = range_hdr.strip_prefix("bytes=").unwrap();
                    let (s_str, e_str) = span.split_once('-').unwrap();
                    let start: usize = s_str.parse().unwrap();
                    let end_incl: usize = e_str.parse().unwrap();
                    let end_excl = end_incl + 1;
                    let slice = &source_bytes[start..end_excl];
                    let body = science_response(
                        "206 Partial Content",
                        &[
                            ("ETag", etag.clone()),
                            ("Content-Length", slice.len().to_string()),
                            (
                                "Content-Range",
                                format!("bytes {start}-{end_incl}/{source_len}"),
                            ),
                        ],
                        slice,
                    );
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
    });

    let server_asset = science_asset(
        &url_root,
        &physical,
        Some(&physical.source_validator().value),
        None,
        None,
    );
    let authority = StaticScienceAuthorityFixture {
        plan: physical.clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            server_asset.effective_url(),
            &case.work,
            &case.completed,
            &physical,
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let two_chunk_span_cap = ranges[1].end_exclusive() - ranges[0].start();
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), server_asset)
        .unwrap()
        .with_science_coalesce_max_span_bytes(two_chunk_span_cap)
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let result = executor
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .expect("coalesced cluster must succeed on retry after 503");
    done.store(true, Ordering::SeqCst);
    handle.join().unwrap();

    let total_http = request_count.load(Ordering::SeqCst) as u64;
    assert_eq!(result.accounting().failed_science_request_count(), 1);
    assert_eq!(result.accounting().science_request_count(), total_http);
    assert_eq!(
        result.accounting().committed_science_request_count(),
        total_http - 1
    );
    assert_eq!(
        result.completed_range_request_counts().iter().sum::<u64>(),
        result.accounting().committed_science_request_count()
    );
    let part = fs::read(case.bootstrap.science_workspace_v2().part_path()).unwrap();
    for range in &ranges {
        let s = range.start() as usize;
        let e = range.end_exclusive() as usize;
        assert_eq!(&part[s..e], &source[s..e]);
    }
}

#[test]
fn coalesced_science_cluster_aborts_on_validator_mismatch_without_falling_through() {
    let case = retry_case("coalesced-science-validator-mismatch");
    let source = fs::read(&case.source_path).unwrap();
    let physical = case.physical().clone();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url_root = format!("http://{}", listener.local_addr().unwrap());
    let done = Arc::new(AtomicBool::new(false));
    let request_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_done = Arc::clone(&done);
    let req_counter = Arc::clone(&request_count);
    let source_bytes = source;
    let source_len = source_bytes.len();
    let handle = thread::spawn(move || {
        while !worker_done.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let req = read_science_request(&mut stream);
                    req_counter.fetch_add(1, Ordering::SeqCst);
                    let range_hdr = science_request_header(&req, "Range").unwrap();
                    let span = range_hdr.strip_prefix("bytes=").unwrap();
                    let (s_str, e_str) = span.split_once('-').unwrap();
                    let start: usize = s_str.parse().unwrap();
                    let end_incl: usize = e_str.parse().unwrap();
                    let end_excl = end_incl + 1;
                    let slice = &source_bytes[start..end_excl];
                    let body = science_response(
                        "206 Partial Content",
                        &[
                            ("ETag", "\"mutated-cluster-etag\"".to_owned()),
                            ("Content-Length", slice.len().to_string()),
                            (
                                "Content-Range",
                                format!("bytes {start}-{end_incl}/{source_len}"),
                            ),
                        ],
                        slice,
                    );
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
    });

    let server_asset = science_asset(
        &url_root,
        &physical,
        Some(&physical.source_validator().value),
        None,
        None,
    );
    let authority = StaticScienceAuthorityFixture {
        plan: physical.clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            server_asset.effective_url(),
            &case.work,
            &case.completed,
            &physical,
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), server_asset)
        .unwrap()
        .with_science_coalesce_max_span_bytes(
            crate::nisar_science_transfer_v2::NISAR_BHOONIDHI_SCIENCE_COALESCE_MAX_SPAN_BYTES_V2,
        )
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let err = executor
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .unwrap_err();
    done.store(true, Ordering::SeqCst);
    handle.join().unwrap();

    assert_eq!(err, Error::StrongValidatorChanged);
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        1,
        "validator mismatch on cluster must abort immediately instead of falling through"
    );
    let cp = case.checkpoint();
    assert_eq!(counter(&cp, "failed_science_request_count"), 1);
    assert_eq!(counter(&cp, "issued_science_request_count"), 1);
}

#[test]
fn science_range_stall_watchdog_aborts_half_open_stream_and_recovers_on_retry() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    struct StallServerGuard {
        done: Arc<AtomicBool>,
        worker: Option<thread::JoinHandle<()>>,
    }
    impl StallServerGuard {
        fn stop(&mut self) {
            self.done.store(true, Ordering::SeqCst);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }
    impl Drop for StallServerGuard {
        fn drop(&mut self) {
            self.stop();
        }
    }

    struct HeldStalledGuard(Option<thread::JoinHandle<()>>);
    impl Drop for HeldStalledGuard {
        fn drop(&mut self) {
            if let Some(handle) = self.0.take() {
                let _ = handle.join();
            }
        }
    }

    fn read_http_head_and_range(stream: &mut std::net::TcpStream) -> Option<String> {
        let mut buf = Vec::with_capacity(512);
        let mut byte = [0_u8; 4096];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
            match stream.read(&mut byte) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&byte[..n]),
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buf).lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("range")
                .then(|| value.trim().to_owned())
        })
    }

    let case = retry_case("stall-watchdog");
    let range0_ok = case.ok(0);
    let rest_ok = case.ok_from(1);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();

    let range0_partial = {
        let mut p = range0_ok.clone();
        let split = p.len().saturating_sub(32);
        p.truncate(split.max(1));
        p
    };
    let done = Arc::new(AtomicBool::new(false));
    let done_srv = Arc::clone(&done);
    let requests = Arc::new(Mutex::new(Vec::<(Instant, Option<String>)>::new()));
    let requests_srv = Arc::clone(&requests);
    let worker = thread::spawn(move || {
        let mut idx = 0usize;
        let mut stalled_once = false;
        let mut held_stalled = HeldStalledGuard(None);
        while !done_srv.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let arrived_at = Instant::now();
                    let range_header = read_http_head_and_range(&mut stream);
                    requests_srv
                        .lock()
                        .unwrap()
                        .push((arrived_at, range_header));
                    if !stalled_once {
                        stalled_once = true;
                        let _ = stream.write_all(&range0_partial);
                        let _ = stream.flush();
                        // Hold the half-open Attempt 1 socket silent for 15s (or until stop)
                        // on a background thread so Attempt 2's accept loop is never blocked.
                        let done_hold = Arc::clone(&done_srv);
                        held_stalled.0 = Some(thread::spawn(move || {
                            let _keep_open = stream;
                            let hold_deadline = Instant::now() + Duration::from_secs(15);
                            while !done_hold.load(Ordering::SeqCst)
                                && Instant::now() < hold_deadline
                            {
                                thread::sleep(Duration::from_millis(10));
                            }
                        }));
                    } else if idx == 0 {
                        let _ = stream.write_all(&range0_ok);
                        let _ = stream.flush();
                        idx += 1;
                    } else if let Some(resp) = rest_ok.get(idx - 1) {
                        let _ = stream.write_all(resp);
                        let _ = stream.flush();
                        idx += 1;
                    }
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    let mut server_guard = StallServerGuard {
        done,
        worker: Some(worker),
    };

    let server_url = format!("http://{addr}/science/nisar.h5");
    let asset = science_asset(
        &server_url,
        case.physical(),
        Some(&case.physical().source_validator().value),
        None,
        None,
    );
    let authority = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &case.work,
            &case.completed,
            case.physical(),
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let long_timeout_http = HttpTransfer::new_with_proxy_policy(
        TransferOptions {
            max_attempts: 1,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(30),
            chunk_size: 8,
            ..TransferOptions::default()
        },
        ProxyPolicy::Direct,
    )
    .unwrap();
    let executor = NisarSubsetScienceRangeExecutorV2::new(long_timeout_http, asset)
        .unwrap()
        .with_no_byte_stall_timeout_for_test(Duration::from_millis(100))
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let started = std::time::Instant::now();
    let mut stalled_at: Option<Duration> = None;
    executor
        .execute_with_progress(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
            &mut |progress| {
                if matches!(progress, Progress::Stalled) && stalled_at.is_none() {
                    stalled_at = Some(started.elapsed());
                }
            },
        )
        .expect("stalled science range must abort quickly and succeed on retry");
    let total_elapsed = started.elapsed();
    server_guard.stop();

    let recorded = requests.lock().unwrap().clone();
    assert!(
        recorded.len() >= 2,
        "expected at least Request 1 (stalled) and Request 2 (retry), got {}",
        recorded.len()
    );
    let (req1_at, ref req1_range) = recorded[0];
    let (req2_at, ref req2_range) = recorded[1];
    assert!(
        req1_range.is_some(),
        "Request 1 must send a Range header, got None"
    );
    assert_eq!(
        req2_range, req1_range,
        "retry Request 2 must repeat the exact Range header of stalled Request 1"
    );
    let retry_arrival_elapsed = req2_at.saturating_duration_since(req1_at);
    assert!(
        retry_arrival_elapsed < Duration::from_secs(5),
        "retry Request 2 must arrive well before the 15s stall hold / 30s HTTP timeout (retry_arrival_elapsed={retry_arrival_elapsed:?})"
    );
    let stalled_elapsed = stalled_at.expect("stall watchdog must emit Stalled progress event");
    assert!(
        stalled_elapsed < Duration::from_secs(5),
        "science stall watchdog must trip in ~100ms rather than waiting for 15s stall / 30s HTTP timeout (stalled_elapsed={stalled_elapsed:?})"
    );
    assert!(
        total_elapsed < Duration::from_secs(15),
        "stalled science recovery must complete far below the 15s stall hold / 30s HTTP timeout (total_elapsed={total_elapsed:?})"
    );
}

/// Multi-threaded loopback server for Item 187 streaming queue end-to-end tests.
struct ConcurrentScienceServer {
    url_root: String,
    done: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl ConcurrentScienceServer {
    fn start(handler: impl Fn(&str, &mut std::net::TcpStream) + Send + Sync + 'static) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url_root = format!("http://{}", listener.local_addr().unwrap());
        let done = Arc::new(AtomicBool::new(false));
        let worker_done = Arc::clone(&done);
        let handler = Arc::new(handler);
        let worker = thread::spawn(move || {
            let mut conns = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(60);
            while !worker_done.load(Ordering::SeqCst) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = Arc::clone(&handler);
                        conns.push(thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_nodelay(true);
                            let req = read_science_request(&mut stream);
                            if !req.is_empty() {
                                handler(&req, &mut stream);
                            }
                        }));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
            for c in conns {
                let _ = c.join();
            }
        });
        Self {
            url_root,
            done,
            worker: Some(worker),
        }
    }

    fn stop(mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn parse_request_range(request: &str) -> Option<(u64, u64)> {
    let header = science_request_header(request, "Range")?;
    let spec = header.strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    let start = start_s.parse::<u64>().ok()?;
    let end_inclusive = end_s.parse::<u64>().ok()?;
    Some((start, end_inclusive + 1))
}

#[test]
fn streaming_parallel_workers_coalesce_batch_commit_and_match_bytes() {
    let case = retry_case("streaming-parallel-e2e");
    let source = Arc::new(fs::read(&case.source_path).unwrap());
    let etag = case.physical().source_validator().value.clone();
    let total_size = case.physical().source_size();
    let server_source = Arc::clone(&source);
    let server_etag = etag.clone();
    let req_count = Arc::new(AtomicUsize::new(0));
    let server_req_count = Arc::clone(&req_count);
    let server = ConcurrentScienceServer::start(move |req, stream| {
        server_req_count.fetch_add(1, Ordering::AcqRel);
        let (start, end_exclusive) = parse_request_range(req).expect("Range header");
        thread::sleep(Duration::from_millis(20));
        let body = &server_source[start as usize..end_exclusive as usize];
        let resp = science_response(
            "206 Partial Content",
            &[
                ("ETag", server_etag.clone()),
                (
                    "Content-Range",
                    format!("bytes {start}-{}/{total_size}", end_exclusive - 1),
                ),
                ("Content-Length", body.len().to_string()),
            ],
            body,
        );
        let _ = stream.write_all(&resp);
        let _ = stream.flush();
    });

    let asset = science_asset(&server.url_root, case.physical(), Some(&etag), None, None);
    let authority = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &case.work,
            &case.completed,
            case.physical(),
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), asset)
        .unwrap()
        .with_parallel_range_workers(4)
        .with_science_coalesce_max_span_bytes(0);
    let result = executor
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .expect("multi-worker streaming queue must complete");
    let metrics = executor.metrics_snapshot();
    server.stop();

    assert!(result.complete());
    assert!(
        metrics.max_in_flight_workers >= 2,
        "expected >= 2 concurrent workers, got {}",
        metrics.max_in_flight_workers
    );
    assert!(
        metrics.sqlite_cas_commits <= 15,
        "expected batch commits <= 15, got {}",
        metrics.sqlite_cas_commits
    );
    assert_eq!(req_count.load(Ordering::Acquire), case.ranges.len());

    let part_bytes = fs::read(case.bootstrap.science_workspace_v2().part_path()).unwrap();
    for range in &case.ranges {
        let s = range.start() as usize;
        let e = range.end_exclusive() as usize;
        assert_eq!(&part_bytes[s..e], &source[s..e]);
    }

    // Item 187 P1-2: verify EntryRevalidation uses Identity on matching mutation
    // marker and fails closed back to full digest if the part mutates.
    let ws = case.bootstrap.science_workspace_v2();
    let ws_key = ws.bound_workspace_identity_v2().unwrap().0;
    let total_science_bytes: u64 = case.ranges.iter().map(|r| r.len().unwrap()).sum();
    let fresh_marker = executor
        .last_verified_part_mutation_marker_sha256()
        .expect("executor must capture mutation marker under workspace lock");
    let before_hit = crate::nisar_science_transfer_v2::completed_material_hash_ledger::hashed_bytes(
        &ws_key,
        "writer_science_revalidation",
    );
    let _reval_hit =
        crate::nisar_science_transfer_v2::revalidate_complete_science_for_writer_v2_with_check(
            &case.work,
            &case.completed,
            &result,
            &authority,
            &WorkerControl::default(),
            Some(fresh_marker.as_str()),
        )
        .expect("matching mutation marker must validate via Identity");
    let after_hit = crate::nisar_science_transfer_v2::completed_material_hash_ledger::hashed_bytes(
        &ws_key,
        "writer_science_revalidation",
    );
    assert_eq!(
        after_hit - before_hit,
        0,
        "matching mutation marker must skip redundant EntryRevalidation digest"
    );
    drop(_reval_hit);

    // Mutate one byte in ranges.part to simulate corruption during an unlocked wait window.
    let first_start = case.ranges[0].start();
    let mut part_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(ws.part_path())
        .unwrap();
    let mut orig = [0_u8; 1];
    part_file.seek(SeekFrom::Start(first_start)).unwrap();
    part_file.read_exact(&mut orig).unwrap();
    part_file.seek(SeekFrom::Start(first_start)).unwrap();
    part_file.write_all(&[orig[0] ^ 0xaa]).unwrap();
    part_file.sync_all().unwrap();
    drop(part_file);

    let err =
        crate::nisar_science_transfer_v2::revalidate_complete_science_for_writer_v2_with_check(
            &case.work,
            &case.completed,
            &result,
            &authority,
            &WorkerControl::default(),
            Some(fresh_marker.as_str()),
        )
        .err()
        .expect("mutated part must fail closed instead of trusting stale Identity marker");
    assert_eq!(err, Error::RecoveryInvalid);
    // Also verify cold call with None always digests full material.
    let before_cold =
        crate::nisar_science_transfer_v2::completed_material_hash_ledger::hashed_bytes(
            &ws_key,
            "writer_science_revalidation",
        );
    let _ = crate::nisar_science_transfer_v2::revalidate_complete_science_for_writer_v2_with_check(
        &case.work,
        &case.completed,
        &result,
        &authority,
        &WorkerControl::default(),
        None,
    );
    let after_cold = crate::nisar_science_transfer_v2::completed_material_hash_ledger::hashed_bytes(
        &ws_key,
        "writer_science_revalidation",
    );
    assert!(
        after_cold > before_cold || total_science_bytes == 0,
        "None mutation marker must always execute full digest check"
    );
}

#[test]
fn streaming_parallel_out_of_order_error_persists_completed_and_failed_charges_then_resumes() {
    let case = retry_case("streaming-parallel-ooo-resume");
    let source = Arc::new(fs::read(&case.source_path).unwrap());
    let etag = case.physical().source_validator().value.clone();
    let total_size = case.physical().source_size();
    let range0_start = case.ranges[0].start();
    let fail_range0 = Arc::new(AtomicBool::new(true));
    let server_fail_range0 = Arc::clone(&fail_range0);
    let server_source = Arc::clone(&source);
    let server_etag = etag.clone();
    let fast_served = Arc::new(AtomicUsize::new(0));
    let server_fast_served = Arc::clone(&fast_served);

    let server = ConcurrentScienceServer::start(move |req, stream| {
        let (start, end_exclusive) = parse_request_range(req).expect("Range header");
        if start == range0_start && server_fail_range0.load(Ordering::Acquire) {
            // Wait until at least one higher-index range finished out-of-order,
            // then return a terminal 404 so range 0 fails while 1..N are already done.
            let deadline = Instant::now() + Duration::from_secs(2);
            while server_fast_served.load(Ordering::Acquire) < 2 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            let resp = status_only("404 Not Found");
            let _ = stream.write_all(&resp);
            let _ = stream.flush();
            return;
        }
        let body = &server_source[start as usize..end_exclusive as usize];
        let resp = science_response(
            "206 Partial Content",
            &[
                ("ETag", server_etag.clone()),
                (
                    "Content-Range",
                    format!("bytes {start}-{}/{total_size}", end_exclusive - 1),
                ),
                ("Content-Length", body.len().to_string()),
            ],
            body,
        );
        let _ = stream.write_all(&resp);
        let _ = stream.flush();
        if start != range0_start {
            server_fast_served.fetch_add(1, Ordering::AcqRel);
        }
    });

    let asset = science_asset(&server.url_root, case.physical(), Some(&etag), None, None);
    let authority = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &case.work,
            &case.completed,
            case.physical(),
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(
        science_http(),
        science_asset(&server.url_root, case.physical(), Some(&etag), None, None),
    )
    .unwrap()
    .with_parallel_range_workers(4)
    .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let first_err = executor
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .unwrap_err();
    assert_eq!(first_err, Error::ResponseInvalid);

    // P1-1: failed request charge must be persisted (never refunded) AND
    // out-of-order completed ranges must be committed in strictly ascending order!
    let cp_after_fail = case.checkpoint();
    assert!(
        counter(&cp_after_fail, "failed_science_request_count") >= 1,
        "failed request must be durably charged in checkpoint: {cp_after_fail}"
    );
    let committed_after_fail = cp_after_fail["completed_ranges"].as_array().unwrap();
    assert!(
        !committed_after_fail.is_empty(),
        "out-of-order completed ranges must not be dropped by HOL blocking"
    );
    let idxs: Vec<u64> = committed_after_fail
        .iter()
        .map(|r| r["index"].as_u64().unwrap())
        .collect();
    assert!(
        idxs.windows(2).all(|w| w[0] < w[1]),
        "completed_ranges must stay strictly ascending: {idxs:?}"
    );

    // Now fix Range 0 and resume — must fill the gap, stay sorted, keep failed charge, and match bytes!
    fail_range0.store(false, Ordering::Release);
    let resume_executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), asset)
        .unwrap()
        .with_parallel_range_workers(4)
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let resumed = resume_executor
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .expect("resumed multi-worker execution must fill gap and complete");
    server.stop();

    assert!(resumed.complete());
    assert!(resumed.accounting().failed_science_request_count() >= 1);
    let cp_final = case.checkpoint();
    let final_idxs: Vec<u64> = cp_final["completed_ranges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["index"].as_u64().unwrap())
        .collect();
    assert_eq!(
        final_idxs,
        (0..case.ranges.len() as u64).collect::<Vec<_>>()
    );
    let part_bytes = fs::read(case.bootstrap.science_workspace_v2().part_path()).unwrap();
    for range in &case.ranges {
        let s = range.start() as usize;
        let e = range.end_exclusive() as usize;
        assert_eq!(&part_bytes[s..e], &source[s..e]);
    }
}

#[test]
fn streaming_parallel_terminal_error_wakes_sleeping_429_workers_immediately() {
    let case = retry_case("streaming-parallel-429-wake");
    let etag = case.physical().source_validator().value.clone();
    let range0_start = case.ranges[0].start();
    let saw_429 = Arc::new(AtomicBool::new(false));
    let server_saw_429 = Arc::clone(&saw_429);
    let server = ConcurrentScienceServer::start(move |req, stream| {
        let (start, _) = parse_request_range(req).expect("Range header");
        if start == range0_start {
            // Wait until another worker got 429 and entered the 30s backoff sleep,
            // then trigger a terminal 404 to wake all sleeping workers via stop_flag.
            let deadline = Instant::now() + Duration::from_secs(2);
            while !server_saw_429.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(40));
            let _ = stream.write_all(&status_only("404 Not Found"));
        } else {
            server_saw_429.store(true, Ordering::Release);
            let resp = science_response(
                "429 Too Many Requests",
                &[
                    ("Retry-After", "30".to_owned()),
                    ("Content-Length", "0".to_owned()),
                ],
                &[],
            );
            let _ = stream.write_all(&resp);
        }
        let _ = stream.flush();
    });

    let asset = science_asset(&server.url_root, case.physical(), Some(&etag), None, None);
    let authority = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &case.work,
            &case.completed,
            case.physical(),
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), asset)
        .unwrap()
        .with_parallel_range_workers(4);
    let started = Instant::now();
    let err = executor
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .unwrap_err();
    let elapsed = started.elapsed();
    server.stop();

    assert_eq!(err, Error::ResponseInvalid);
    assert!(
        elapsed < Duration::from_secs(3),
        "terminal error must wake 30s-sleeping 429 sibling workers immediately (elapsed={elapsed:?})"
    );
    let cp = case.checkpoint();
    assert!(
        counter(&cp, "failed_science_request_count") >= 2,
        "both 429 and terminal 404 requests must be charged: {cp}"
    );
}

#[test]
fn streaming_parallel_single_flight_auth_refresh_recovers_401() {
    let case = retry_case("streaming-parallel-auth-refresh");
    let source = Arc::new(fs::read(&case.source_path).unwrap());
    let etag = case.physical().source_validator().value.clone();
    let total_size = case.physical().source_size();
    let server_source = Arc::clone(&source);
    let server_etag = etag.clone();
    let server = ConcurrentScienceServer::start(move |req, stream| {
        if science_request_header(req, "Authorization") == Some("Bearer refreshed-token") {
            let (start, end_exclusive) = parse_request_range(req).expect("Range header");
            let body = &server_source[start as usize..end_exclusive as usize];
            let resp = science_response(
                "206 Partial Content",
                &[
                    ("ETag", server_etag.clone()),
                    (
                        "Content-Range",
                        format!("bytes {start}-{}/{total_size}", end_exclusive - 1),
                    ),
                    ("Content-Length", body.len().to_string()),
                ],
                body,
            );
            let _ = stream.write_all(&resp);
        } else {
            let _ = stream.write_all(&status_only("401 Unauthorized"));
        }
        let _ = stream.flush();
    });

    let asset = science_asset_with_bearer(&server.url_root, case.physical(), &etag, "stale-token");
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&refresh_calls);
    let phys_clone = case.physical().clone();
    let etag_clone = etag.clone();
    let refresh_root = server.url_root.clone();
    let hook: Arc<crate::nisar_science_transfer_v2::SharedScienceAssetRefreshHook> =
        Arc::new(move |_, _| {
            calls_ref.fetch_add(1, Ordering::AcqRel);
            thread::sleep(Duration::from_millis(30));
            Ok(Arc::new(science_asset_with_bearer(
                &refresh_root,
                &phys_clone,
                &etag_clone,
                "refreshed-token",
            )))
        });
    let authority = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &case.work,
            &case.completed,
            case.physical(),
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), asset)
        .unwrap()
        .with_parallel_range_workers(4)
        .with_auth_refresh_hook(hook);
    let result = executor
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .expect("single-flight auth refresh under 4 workers must succeed");
    server.stop();

    assert!(result.complete());
    assert_eq!(
        refresh_calls.load(Ordering::Acquire),
        1,
        "concurrent 401 must trigger exactly 1 single-flight auth refresh"
    );
    let part_bytes = fs::read(case.bootstrap.science_workspace_v2().part_path()).unwrap();
    for range in &case.ranges {
        let s = range.start() as usize;
        let e = range.end_exclusive() as usize;
        assert_eq!(&part_bytes[s..e], &source[s..e]);
    }
}

/// Regression test for Item 187 R2-P1-1:
/// When prior partial-body failures leave `remaining_response_budget_bytes <
/// total_unit_span_bytes` across >= 2 uncompleted Ranges entering
/// `execute_streaming_work_queue` (`workers = 4`), the executor MUST gate even
/// `attempts == 1` against the unified byte budget pool, return
/// `CombinedBudgetExceeded` (never `RecoveryInvalid`), never exceed
/// `max_response_body_bytes`, and leave a valid checkpoint on disk.
#[test]
fn streaming_parallel_partial_body_deficit_fails_with_combined_budget_exceeded_without_poisoning_checkpoint(
) {
    let case = retry_case("streaming-parallel-r2-budget-deficit");
    let source = Arc::new(fs::read(&case.source_path).unwrap());
    let etag = case.physical().source_validator().value.clone();
    let total_size = case.physical().source_size();
    let server_source = Arc::clone(&source);
    let server_etag = etag.clone();
    let round2_mode = Arc::new(AtomicBool::new(false));
    let server_round2 = Arc::clone(&round2_mode);
    let round2_served_bytes = Arc::new(AtomicUsize::new(0));
    let server_r2_bytes = Arc::clone(&round2_served_bytes);

    let server = ConcurrentScienceServer::start(move |req, stream| {
        let (start, end_exclusive) = parse_request_range(req).expect("Range header");
        let full = &server_source[start as usize..end_exclusive as usize];
        if !server_round2.load(Ordering::Acquire) {
            // Round 1: serve half of the body then close so partial observed
            // bytes are durably charged under the never-refund invariant.
            let half = full.len() / 2;
            let header = format!(
                "HTTP/1.1 206 Partial Content\r\nETag: {}\r\nContent-Range: bytes {start}-{}/{total_size}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                server_etag,
                end_exclusive - 1,
                full.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&full[..half]);
            let _ = stream.flush();
        } else {
            server_r2_bytes.fetch_add(full.len(), Ordering::AcqRel);
            let resp = science_response(
                "206 Partial Content",
                &[
                    ("ETag", server_etag.clone()),
                    (
                        "Content-Range",
                        format!("bytes {start}-{}/{total_size}", end_exclusive - 1),
                    ),
                    ("Content-Length", full.len().to_string()),
                ],
                full,
            );
            let _ = stream.write_all(&resp);
            let _ = stream.flush();
        }
    });

    let asset = science_asset(&server.url_root, case.physical(), Some(&etag), None, None);
    let authority = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &case.work,
            &case.completed,
            case.physical(),
        )
        .unwrap(),
        anchor: &case.anchor,
    };

    // Round 1: partial-body failures persist observed byte charges & Interrupted state.
    let round1 = NisarSubsetScienceRangeExecutorV2::new(
        science_http(),
        science_asset(&server.url_root, case.physical(), Some(&etag), None, None),
    )
    .unwrap()
    .with_parallel_range_workers(4)
    .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let _r1_err = round1
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .unwrap_err();
    let cp_r1 = case.checkpoint();
    assert!(
        counter(&cp_r1, "observed_science_response_body_bytes") > 0,
        "round 1 must persist partial observed bytes: {cp_r1}"
    );
    assert!(
        counter(&cp_r1, "failed_science_request_count") >= 1,
        "round 1 must persist failed request count: {cp_r1}"
    );

    // Tighten remaining response byte budget so `remaining < total_unit_span_bytes`
    // (leaving strictly less than even 1 single remaining Range so NO over-budget
    // request may be sent in Round 2).
    let budget = case.physical().budget_projection();
    let completed_indices: std::collections::BTreeSet<usize> = cp_r1["completed_ranges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["index"].as_u64().unwrap() as usize)
        .collect();
    let uncompleted_lens: Vec<u64> = case
        .ranges
        .iter()
        .enumerate()
        .filter(|(idx, _)| !completed_indices.contains(idx))
        .map(|(_, r)| r.len().unwrap())
        .collect();
    assert!(
        uncompleted_lens.len() >= 2,
        "need >= 2 uncompleted ranges to enter execute_streaming_work_queue"
    );
    let min_uncompleted = *uncompleted_lens.iter().min().unwrap();
    let planning_bytes = counter(&cp_r1, "committed_planning_response_body_bytes");
    let current_reserved = counter(&cp_r1, "reserved_science_response_body_bytes");
    let remaining_now = budget
        .max_response_body_bytes()
        .saturating_sub(planning_bytes)
        .saturating_sub(current_reserved);
    let keep_allowance = (min_uncompleted / 2).min(remaining_now);
    let extra_charge = remaining_now.saturating_sub(keep_allowance);
    if extra_charge > 0 {
        let (lineage, record) = case.anchor.state.lock().unwrap().clone().unwrap();
        let advanced = advance_legacy_science_state_v2_for_test(
            case.bootstrap.science_workspace_v2(),
            &record,
            &[LegacyScienceChangeV2ForTest::ChargeFailedBodyBytes(
                extra_charge,
            )],
            false,
        );
        *case.anchor.state.lock().unwrap() = Some((lineage, advanced));
    }

    // Round 2: must enter streaming queue (`workers = 4`), refuse BEFORE sending
    // over-budget requests, return CombinedBudgetExceeded, and keep checkpoint valid.
    round2_mode.store(true, Ordering::Release);
    let round2 = NisarSubsetScienceRangeExecutorV2::new(science_http(), asset)
        .unwrap()
        .with_parallel_range_workers(4)
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let r2_err = round2
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .unwrap_err();

    assert_eq!(
        r2_err,
        Error::CombinedBudgetExceeded,
        "must fail with CombinedBudgetExceeded instead of RecoveryInvalid"
    );
    assert_eq!(
        round2_served_bytes.load(Ordering::Acquire),
        0,
        "no over-budget HTTP Range request may be sent when remaining_response_bytes < unit_span"
    );
    let cp_r2 = case.checkpoint();
    assert!(
        counter(&cp_r2, "committed_planning_response_body_bytes")
            + counter(&cp_r2, "reserved_science_response_body_bytes")
            <= budget.max_response_body_bytes(),
        "persisted checkpoint must never exceed max_response_body_bytes: {cp_r2}"
    );
    assert!(
        cp_r2["state"].as_str() == Some("Interrupted")
            || cp_r2["state"].as_str() == Some("InProgress"),
        "checkpoint state must remain valid for budget upgrade/recovery: {cp_r2}"
    );
    // Verify checkpoint is NOT poisoned: re-executing still validates cleanly
    // and returns CombinedBudgetExceeded (never RecoveryInvalid).
    let r3_err = round2
        .execute(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
        )
        .unwrap_err();
    server.stop();
    assert_eq!(r3_err, Error::CombinedBudgetExceeded);
}

#[test]
fn streaming_parallel_exhausted_request_budget_exits_promptly_without_deadlock() {
    let case = retry_case("streaming-req-budget-exhaust");
    let source = fs::read(&case.source_path).unwrap();
    let etag = case.physical().source_validator().value.clone();
    assert!(
        case.ranges.len() >= 2,
        "fixture must contain >= 2 ranges so multiple workers enter slot reservation"
    );

    let served_requests = Arc::new(AtomicUsize::new(0));
    let server_served = Arc::clone(&served_requests);
    let server_etag = etag.clone();
    let total_size = source.len();
    let server = ConcurrentScienceServer::start(move |req, stream| {
        server_served.fetch_add(1, Ordering::AcqRel);
        let (start, end_exclusive) = parse_request_range(req).expect("Range header");
        // Briefly hold the sole in-flight request so sibling workers park in
        // the slot-reservation wait loop and verify they wake cleanly on exit.
        thread::sleep(Duration::from_millis(40));
        let slice = &source[start as usize..end_exclusive as usize];
        let resp = science_response(
            "206 Partial Content",
            &[
                ("ETag", server_etag.clone()),
                (
                    "Content-Range",
                    format!("bytes {start}-{}/{total_size}", end_exclusive - 1),
                ),
                ("Content-Length", slice.len().to_string()),
            ],
            slice,
        );
        let _ = stream.write_all(&resp);
        let _ = stream.flush();
    });

    // Seed the checkpoint against the SAME server URL with all but 1 science
    // request slot already spent so multiple concurrent workers collide on
    // `remaining_req_slots == 0` while one worker holds the sole remaining
    // reservation (PRRT_kwDOV-KneM7IltFT).
    let seed_asset = science_asset(&server.url_root, case.physical(), Some(&etag), None, None);
    let seed_remote_source = NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
        seed_asset.effective_url(),
        &case.work,
        &case.completed,
        case.physical(),
    )
    .unwrap();
    let init_executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), seed_asset)
        .unwrap()
        .with_parallel_range_workers(4)
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));
    let seed_control = WorkerControl::default();
    seed_control.set_paused_for_test(true);
    let seed_auth = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: seed_remote_source,
        anchor: &case.anchor,
    };
    let _ = init_executor.execute(&case.work, &case.completed, &seed_auth, &seed_control);

    let cp_init = case.checkpoint();
    let budget = case.physical().budget_projection();
    let max_sci_reqs = budget.max_science_request_count().min(
        budget
            .max_request_count()
            .saturating_sub(counter(&cp_init, "committed_planning_request_count")),
    );
    let already_reserved = counter(&cp_init, "reserved_science_request_count");
    let to_charge = max_sci_reqs
        .saturating_sub(already_reserved)
        .saturating_sub(1);
    assert!(to_charge > 0 || max_sci_reqs == 1);
    if to_charge > 0 {
        let (lineage, record) = case.anchor.state.lock().unwrap().clone().unwrap();
        let advanced = advance_legacy_science_state_v2_for_test(
            case.bootstrap.science_workspace_v2(),
            &record,
            &[LegacyScienceChangeV2ForTest::ChargeFailedRequests(
                to_charge,
            )],
            false,
        );
        *case.anchor.state.lock().unwrap() = Some((lineage, advanced));
    }

    let asset = science_asset(&server.url_root, case.physical(), Some(&etag), None, None);
    let authority = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &case.work,
            &case.completed,
            case.physical(),
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), asset)
        .unwrap()
        .with_parallel_range_workers(4)
        .with_science_coalesce_max_span_bytes(0)
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let err = thread::scope(|s| {
        let exec_ref = &executor;
        let work_ref = &case.work;
        let completed_ref = &case.completed;
        let auth_ref = &authority;
        s.spawn(move || {
            let res =
                exec_ref.execute(work_ref, completed_ref, auth_ref, &WorkerControl::default());
            let _ = done_tx.send(res);
        });
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("workers deadlocked waiting for exhausted request slots")
    })
    .unwrap_err();
    server.stop();

    assert_eq!(err, Error::CombinedBudgetExceeded);
    assert!(
        served_requests.load(Ordering::Acquire) <= 1,
        "at most 1 request may be served with 1 remaining request slot"
    );
    let cp_after = case.checkpoint();
    assert!(
        counter(&cp_after, "reserved_science_request_count") <= max_sci_reqs,
        "persisted reserved_science_request_count must stay within budget: {cp_after}"
    );
}

#[test]
fn streaming_parallel_shutdown_persists_queued_and_in_flight_success_charges() {
    let case = retry_case("streaming-shutdown-charge");
    let source = fs::read(&case.source_path).unwrap();
    let etag = case.physical().source_validator().value.clone();
    assert!(case.ranges.len() >= 2, "fixture must contain >= 2 ranges");

    let served_requests = Arc::new(AtomicUsize::new(0));
    let served_bytes = Arc::new(AtomicUsize::new(0));
    let fail_once_idx = Arc::new(AtomicUsize::new(0));
    let server_reqs = Arc::clone(&served_requests);
    let server_bytes = Arc::clone(&served_bytes);
    let server_seq = Arc::clone(&fail_once_idx);
    let server_etag = etag.clone();
    let total_size = source.len();
    let fail_seq = case.ranges.len().saturating_sub(1).min(2);

    let server = ConcurrentScienceServer::start(move |req, stream| {
        let seq = server_seq.fetch_add(1, Ordering::AcqRel);
        server_reqs.fetch_add(1, Ordering::AcqRel);
        if seq == fail_seq {
            // Non-transient 404 triggers shutdown while concurrent workers
            // finish serving 206 responses and hit `rx.try_recv()` or
            // `tx.send(...)` Err(SendError) (PRRT_kwDOV-KneM7IltFb).
            thread::sleep(Duration::from_millis(10));
            let body = b"missing";
            let resp = science_response(
                "404 Not Found",
                &[("Content-Length", body.len().to_string())],
                body,
            );
            let _ = stream.write_all(&resp);
            let _ = stream.flush();
            return;
        }
        let (start, end_exclusive) = parse_request_range(req).expect("Range header");
        let slice = &source[start as usize..end_exclusive as usize];
        server_bytes.fetch_add(slice.len(), Ordering::AcqRel);
        let resp = science_response(
            "206 Partial Content",
            &[
                ("ETag", server_etag.clone()),
                (
                    "Content-Range",
                    format!("bytes {start}-{}/{total_size}", end_exclusive - 1),
                ),
                ("Content-Length", slice.len().to_string()),
            ],
            slice,
        );
        let _ = stream.write_all(&resp);
        let _ = stream.flush();
    });

    let asset = science_asset(&server.url_root, case.physical(), Some(&etag), None, None);
    let authority = StaticScienceAuthorityFixture {
        plan: case.physical().clone(),
        statistics: case.completed.bootstrap_statistics().clone(),
        workspace: case.bootstrap.science_workspace_v2(),
        remote_source: NisarSubsetScienceRemoteSourceV2::from_frozen_authority(
            asset.effective_url(),
            &case.work,
            &case.completed,
            case.physical(),
        )
        .unwrap(),
        anchor: &case.anchor,
    };
    let executor = NisarSubsetScienceRangeExecutorV2::new(science_http(), asset)
        .unwrap()
        .with_parallel_range_workers(4)
        .with_science_coalesce_max_span_bytes(0)
        .with_retry_backoff_for_test(Arc::new(|_, _| Duration::ZERO));

    let mut observed_progress_bytes = 0_u64;
    let err = executor
        .execute_with_progress(
            &case.work,
            &case.completed,
            &authority,
            &WorkerControl::default(),
            &mut |evt| {
                if let crate::nisar_science_transfer_v2::NisarScienceTransferProgressV2::Bytes(
                    delta,
                ) = evt
                {
                    observed_progress_bytes = observed_progress_bytes.saturating_add(delta);
                }
            },
        )
        .unwrap_err();
    server.stop();

    assert!(
        !matches!(err, Error::Paused | Error::Cancelled),
        "expected terminal non-transient failure, got {err:?}"
    );
    let cp = case.checkpoint();
    let actual_reqs = served_requests.load(Ordering::Acquire) as u64;
    let _server_bytes_attempted = served_bytes.load(Ordering::Acquire) as u64;
    assert_eq!(
        counter(&cp, "issued_science_request_count"),
        actual_reqs,
        "shutdown must persist EVERY issued request including discarded/queued Ok outcomes: {cp}"
    );
    assert_eq!(
        counter(&cp, "reserved_science_request_count"),
        actual_reqs,
        "reserved_science_request_count must match actual issued requests: {cp}"
    );
    assert_eq!(
        counter(&cp, "committed_science_request_count")
            + counter(&cp, "failed_science_request_count"),
        actual_reqs,
        "committed + failed request counts must equal total issued requests: {cp}"
    );
    assert!(
        counter(&cp, "observed_science_response_body_bytes") >= observed_progress_bytes,
        "shutdown must persist ALL client-observed bytes (progress={observed_progress_bytes}) including discarded/queued Ok outcomes: {cp}"
    );
    assert_eq!(
        counter(&cp, "reserved_science_response_body_bytes"),
        counter(&cp, "observed_science_response_body_bytes"),
        "reserved_science_response_body_bytes must match observed_science_response_body_bytes: {cp}"
    );
}
