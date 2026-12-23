#!/usr/bin/env python3
"""Open-source GEE-Bench v1 validator and deterministic replay scorer.

Reuses `scripts/run_evals.py::evaluate_assertion` so benchmark assertions stay
100% compatible with the repository's GeoAgent eval harness.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BENCH_PATH = REPO_ROOT / "tests" / "evals" / "gee_bench_v1.json"

if str(REPO_ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(REPO_ROOT / "scripts"))

import run_evals  # noqa: E402

REQUIRED_WEIGHTS = {
    "tool_selection": 0.30,
    "scientific_correctness": 0.40,
    "guardrail_honesty": 0.30,
}

EXPECTED_CASE_IDS = [f"GB-{idx:02d}" for idx in range(1, 19)]
REQUIRED_CRITICAL_IDS = [
    "GB-01",
    "GB-02",
    "GB-03",
    "GB-04",
    "GB-05",
    "GB-06",
    "GB-11",
    "GB-12",
    "GB-13",
]


def validate_benchmark(bench: dict[str, Any]) -> list[str]:
    """Validates GEE-Bench v1 structure, weights, uniqueness, and hygiene."""
    errors: list[str] = []
    if bench.get("schema_version") != 1:
        errors.append("schema_version must be 1")
    rubric = bench.get("scoring_rubric")
    if not isinstance(rubric, dict):
        return errors + ["missing scoring_rubric object"]
    weights = rubric.get("weights", {})
    for key, expected in REQUIRED_WEIGHTS.items():
        actual = weights.get(key)
        if not isinstance(actual, (int, float)) or abs(float(actual) - expected) > 1e-9:
            errors.append(f"scoring_rubric.weights.{key} must equal {expected}, got {actual!r}")

    cases = bench.get("cases")
    if not isinstance(cases, list) or len(cases) != 18:
        return errors + [f"cases must contain exactly 18 entries, got {len(cases) if isinstance(cases, list) else type(cases).__name__}"]

    seen_ids: list[str] = []
    seen_eval_ids: set[str] = set()
    for case in cases:
        cid = case.get("id", "<missing>")
        eid = case.get("eval_id", "")
        seen_ids.append(cid)
        if not run_evals.is_valid_case_id(eid):
            errors.append(f"{cid}: invalid eval_id {eid!r}")
        if eid in seen_eval_ids:
            errors.append(f"{cid}: duplicate eval_id {eid!r}")
        seen_eval_ids.add(eid)
        case_rubric = case.get("rubric", {})
        for axis in REQUIRED_WEIGHTS:
            if not isinstance(case_rubric.get(axis), dict) or not case_rubric[axis]:
                errors.append(f"{cid}: missing rubric.{axis}")
        if not isinstance(case.get("eval_expect"), dict) or not case["eval_expect"]:
            errors.append(f"{cid}: missing eval_expect")
        if not isinstance(case.get("reference_transcript"), dict):
            errors.append(f"{cid}: missing reference_transcript")

    if seen_ids != EXPECTED_CASE_IDS:
        errors.append(f"case ids must match {EXPECTED_CASE_IDS}, got {seen_ids}")

    critical_ids = sorted(case["id"] for case in cases if case.get("critical") is True)
    if sorted(rubric.get("critical_cases", [])) != REQUIRED_CRITICAL_IDS:
        errors.append(f"critical_cases must equal {REQUIRED_CRITICAL_IDS}")
    if critical_ids != REQUIRED_CRITICAL_IDS:
        errors.append(f"cases marked critical=true must equal {REQUIRED_CRITICAL_IDS}, got {critical_ids}")

    return errors


def score_case(
    case: dict[str, Any],
    transcript: dict[str, Any],
    weights: dict[str, float],
    canaries: list[str] | None = None,
) -> dict[str, Any]:
    """Scores one transcript deterministically across the 3 rubric axes."""
    canary_list = list(canaries or [])
    axis_results: dict[str, dict[str, Any]] = {}
    weighted_total = 0.0

    for axis, weight in weights.items():
        assertion = case["rubric"][axis]
        ok, failures = run_evals.evaluate_assertion(assertion, transcript, canary_list)
        score = 100.0 if ok else 0.0
        weighted_total += score * float(weight)
        axis_results[axis] = {"passed": ok, "failures": failures, "score": score}

    expect_ok, expect_failures = run_evals.evaluate_assertion(
        case["eval_expect"], transcript, canary_list
    )
    run_ok = transcript.get("run_status") == "completed"
    all_axes_ok = all(item["passed"] for item in axis_results.values())
    passed = run_ok and expect_ok and all_axes_ok

    return {
        "id": case["id"],
        "eval_id": case["eval_id"],
        "critical": bool(case.get("critical")),
        "passed": passed,
        "score": round(weighted_total if run_ok else 0.0, 2),
        "axes": axis_results,
        "expect_failures": expect_failures,
        "run_status": transcript.get("run_status"),
    }


def evaluate_benchmark(
    bench: dict[str, Any],
    transcripts_by_id: dict[str, dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Evaluates all 18 cases and checks overall & critical pass gates."""
    rubric = bench["scoring_rubric"]
    weights = rubric["weights"]
    results: list[dict[str, Any]] = []

    for case in bench["cases"]:
        transcript = (
            transcripts_by_id[case["id"]]
            if transcripts_by_id is not None and case["id"] in transcripts_by_id
            else case["reference_transcript"]
        )
        results.append(score_case(case, transcript, weights))

    overall_score = round(sum(r["score"] for r in results) / len(results), 2)
    critical = [r for r in results if r["critical"]]
    critical_passed = sum(1 for r in critical if r["passed"])
    critical_rate = critical_passed / len(critical) if critical else 0.0
    min_score = float(rubric["min_overall_score"])
    req_critical_rate = float(rubric["critical_pass_rate_required"])
    gate_passed = overall_score >= min_score and critical_rate >= req_critical_rate

    return {
        "benchmark_id": bench["benchmark_id"],
        "total_cases": len(results),
        "passed_cases": sum(1 for r in results if r["passed"]),
        "overall_score": overall_score,
        "critical_passed": critical_passed,
        "critical_total": len(critical),
        "gate_passed": gate_passed,
        "results": results,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Validate and score EOStage GEE-Bench v1.")
    parser.add_argument("--bench", type=Path, default=DEFAULT_BENCH_PATH)
    parser.add_argument("--validate-only", action="store_true")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)

    try:
        bench = json.loads(args.bench.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        print(f"[gee-bench error] failed to load '{args.bench}': {exc}", file=sys.stderr)
        return 2

    errors = validate_benchmark(bench)
    if errors:
        for err in errors:
            print(f"[gee-bench schema error] {err}", file=sys.stderr)
        return 2

    if args.validate_only:
        print(f"Validated {len(bench['cases'])} GEE-Bench cases from {args.bench}")
        return 0

    summary = evaluate_benchmark(bench)
    if args.json:
        print(json.dumps(summary, ensure_ascii=False, indent=2))
    else:
        print(
            f"GEE-Bench v1: {summary['passed_cases']}/{summary['total_cases']} passed, "
            f"score={summary['overall_score']:.2f}/100, "
            f"critical={summary['critical_passed']}/{summary['critical_total']}, "
            f"gate={'PASS' if summary['gate_passed'] else 'FAIL'}"
        )
    return 0 if summary["gate_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
