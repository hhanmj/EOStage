//! Integration tests for `EOStage-Bench` Pilot 20 deterministic scientific
//! agent benchmark & scorer.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use insar_agent::bench_pilot::{
    pilot20_catalog, run_pilot20_suite, BenchDomain, PilotScorecard, PILOT20_CASES_PER_DOMAIN,
    PILOT20_SCHEMA_VERSION, PILOT20_TOTAL_CASES,
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "eostage-bench-pilot20-{tag}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create temp benchmark workspace");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn pilot20_catalog_has_20_unique_cases_balanced_across_5_domains() {
    let catalog = pilot20_catalog();
    assert_eq!(catalog.len(), PILOT20_TOTAL_CASES);

    let mut seen_ids = BTreeSet::new();
    for case in &catalog {
        assert!(
            seen_ids.insert(case.case_id.clone()),
            "duplicate benchmark case_id: {}",
            case.case_id
        );
        assert!(!case.title.trim().is_empty());
        assert!(!case.description.trim().is_empty());
    }

    for domain in BenchDomain::all() {
        let count = catalog.iter().filter(|c| c.domain == domain).count();
        assert_eq!(
            count,
            PILOT20_CASES_PER_DOMAIN,
            "domain {} should have exactly {} cases",
            domain.as_str(),
            PILOT20_CASES_PER_DOMAIN
        );
    }
}

#[test]
fn pilot20_suite_passes_all_20_cases_roundtrips_json_and_is_deterministic() {
    let ws1 = TempWorkspace::new("run1");
    let scorecard1 = run_pilot20_suite(ws1.path());

    assert_eq!(scorecard1.schema_version, PILOT20_SCHEMA_VERSION);
    assert_eq!(scorecard1.total_cases, PILOT20_TOTAL_CASES);
    assert_eq!(scorecard1.domains.len(), 5);
    assert_eq!(scorecard1.cases.len(), PILOT20_TOTAL_CASES);

    for case in &scorecard1.cases {
        assert!(
            case.passed,
            "case {} ({}) failed: {:?}",
            case.case_id,
            case.domain.as_str(),
            case.diagnostic
        );
        assert!(case.assertions_total > 0);
        assert_eq!(case.assertions_passed, case.assertions_total);
        assert!(case.diagnostic.is_none());
    }

    assert_eq!(scorecard1.passed_cases, PILOT20_TOTAL_CASES);
    assert!((scorecard1.pass_rate - 1.0).abs() < f64::EPSILON);

    for rollup in &scorecard1.domains {
        assert_eq!(rollup.total_cases, PILOT20_CASES_PER_DOMAIN);
        assert_eq!(rollup.passed_cases, PILOT20_CASES_PER_DOMAIN);
        assert!((rollup.pass_rate - 1.0).abs() < f64::EPSILON);
        assert!(rollup.assertions_total > 0);
        assert_eq!(rollup.assertions_passed, rollup.assertions_total);
    }

    // Pretty JSON serialization round-trip for CI/artifact tracking.
    let json_text = scorecard1
        .to_json_pretty()
        .expect("serialize PilotScorecard to pretty JSON");
    let decoded: PilotScorecard =
        serde_json::from_str(&json_text).expect("deserialize PilotScorecard from JSON");
    assert_eq!(decoded, scorecard1);

    // Deterministic repeatability across two consecutive runs (ignoring wall-clock elapsed_ms).
    let ws2 = TempWorkspace::new("run2");
    let scorecard2 = run_pilot20_suite(ws2.path());
    assert_eq!(scorecard2.schema_version, scorecard1.schema_version);
    assert_eq!(scorecard2.total_cases, scorecard1.total_cases);
    assert_eq!(scorecard2.passed_cases, scorecard1.passed_cases);
    assert!((scorecard2.pass_rate - scorecard1.pass_rate).abs() < f64::EPSILON);
    assert_eq!(scorecard2.domains, scorecard1.domains);

    for (c1, c2) in scorecard1.cases.iter().zip(scorecard2.cases.iter()) {
        assert_eq!(c1.case_id, c2.case_id);
        assert_eq!(c1.domain, c2.domain);
        assert_eq!(c1.passed, c2.passed);
        assert_eq!(c1.assertions_passed, c2.assertions_passed);
        assert_eq!(c1.assertions_total, c2.assertions_total);
        assert_eq!(c1.diagnostic, c2.diagnostic);
    }
}

#[test]
fn pilot20_suite_isolates_consecutive_runs_on_same_temp_root_with_zero_leftovers() {
    let same_ws = TempWorkspace::new("same-root");
    let first = run_pilot20_suite(same_ws.path());
    let second = run_pilot20_suite(same_ws.path());

    assert_eq!(first.passed_cases, PILOT20_TOTAL_CASES);
    assert_eq!(second.passed_cases, PILOT20_TOTAL_CASES);
    assert!((first.pass_rate - 1.0).abs() < f64::EPSILON);
    assert!((second.pass_rate - 1.0).abs() < f64::EPSILON);
    assert_eq!(first.domains, second.domains);

    for (c1, c2) in first.cases.iter().zip(second.cases.iter()) {
        assert_eq!(c1.case_id, c2.case_id);
        assert_eq!(c1.domain, c2.domain);
        assert!(c1.passed && c2.passed);
        assert_eq!(c1.assertions_passed, c2.assertions_passed);
        assert_eq!(c1.assertions_total, c2.assertions_total);
        assert_eq!(c1.diagnostic, c2.diagnostic);
    }

    let leftovers: Vec<_> = fs::read_dir(same_ws.path())
        .expect("read shared temp_root directory")
        .collect();
    assert!(
        leftovers.is_empty(),
        "expected zero leftover run directories under shared temp_root, found: {leftovers:?}"
    );
}

#[test]
fn pilot20_suite_fails_closed_without_panicking_when_temp_root_is_unwritable_file() {
    let ws = TempWorkspace::new("unwritable-root");
    let regular_file = ws.path().join("not_a_directory");
    fs::write(&regular_file, b"regular-file-blocker").expect("create regular file temp_root");

    let scorecard = run_pilot20_suite(&regular_file);
    assert_eq!(scorecard.schema_version, PILOT20_SCHEMA_VERSION);
    assert_eq!(scorecard.total_cases, PILOT20_TOTAL_CASES);
    assert_eq!(scorecard.passed_cases, 0);
    assert!((scorecard.pass_rate - 0.0).abs() < f64::EPSILON);

    for rollup in &scorecard.domains {
        assert_eq!(rollup.total_cases, PILOT20_CASES_PER_DOMAIN);
        assert_eq!(rollup.passed_cases, 0);
        assert!((rollup.pass_rate - 0.0).abs() < f64::EPSILON);
    }
    for case in &scorecard.cases {
        assert!(!case.passed);
        assert_eq!(case.assertions_passed, 0);
        assert!(case.assertions_total > 0);
        assert!(case.diagnostic.is_some());
    }
}
