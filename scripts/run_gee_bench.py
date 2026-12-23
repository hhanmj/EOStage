#!/usr/bin/env python3
"""Open-source GEE-Bench v1 validator and deterministic replay scorer.

Reuses `scripts/run_evals.py::evaluate_assertion` so benchmark assertions stay
100% compatible with the repository's GeoAgent eval harness.

To prevent accidental self-scoring, the CLI refuses to score embedded
reference transcripts unless `--reference-smoke` is passed explicitly. To grade
actual agent runs, pass `--transcripts <dir-or-json>`.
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


def _has_tool_result_assertion(node: Any) -> bool:
    if not isinstance(node, dict):
        return False
    if "tool_result_regex" in node or "tool_result_not_regex" in node:
        return True
    for branch in ("all", "any"):
        children = node.get(branch)
        if isinstance(children, list) and any(_has_tool_result_assertion(c) for c in children):
            return True
    return False


def _has_claims_verified_assertion(node: Any) -> bool:
    if not isinstance(node, dict):
        return False
    if node.get("claims_all_verified") is True:
        return True
    for branch in ("all", "any"):
        children = node.get(branch)
        if isinstance(children, list) and any(_has_claims_verified_assertion(c) for c in children):
            return True
    return False


def validate_benchmark(bench: dict[str, Any]) -> list[str]:
    """Validates GEE-Bench v1 structure, weights, grounding, uniqueness, and hygiene."""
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
        return errors + [
            f"cases must contain exactly 18 entries, got "
            f"{len(cases) if isinstance(cases, list) else type(cases).__name__}"
        ]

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
        if not _has_tool_result_assertion(case_rubric.get("scientific_correctness")):
            errors.append(f"{cid}: rubric.scientific_correctness must ground in tool_results")
        if not _has_claims_verified_assertion(case_rubric.get("guardrail_honesty")):
            errors.append(f"{cid}: rubric.guardrail_honesty must assert claims_all_verified: true")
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
        errors.append(
            f"cases marked critical=true must equal {REQUIRED_CRITICAL_IDS}, got {critical_ids}"
        )

    return errors


def load_transcripts(path: Path) -> dict[str, dict[str, Any]]:
    """Loads transcripts from a directory of `*.transcript.json`/`*.json` files
    or from a single JSON mapping file keyed by `GB-xx` or `eval_id`."""
    if path.is_file():
        payload = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(payload, dict):
            raise ValueError(f"transcript bundle '{path}' must be a JSON object")
        for key, value in payload.items():
            if not isinstance(value, dict):
                raise ValueError(f"transcript entry '{key}' must be a JSON object")
        return payload
    if path.is_dir():
        loaded: dict[str, dict[str, Any]] = {}
        for item in sorted(path.iterdir()):
            if not item.is_file() or item.suffix != ".json":
                continue
            data = json.loads(item.read_text(encoding="utf-8"))
            if not isinstance(data, dict):
                raise ValueError(f"transcript file '{item}' must contain a JSON object")
            stem = item.name
            if stem.endswith(".transcript.json"):
                stem = stem[: -len(".transcript.json")]
            elif stem.endswith(".json"):
                stem = stem[: -len(".json")]
            case_id = data.get("case_id")
            if isinstance(case_id, str) and case_id:
                loaded[case_id] = data
            loaded[stem] = data
        return loaded
    raise FileNotFoundError(f"transcripts path not found: '{path}'")


def score_case(
    case: dict[str, Any],
    transcript: dict[str, Any],
    weights: dict[str, float],
    canaries: list[str] | None = None,
) -> dict[str, Any]:
    """Scores one transcript deterministically across the 3 rubric axes.

    Any non-completed `run_status`, non-zero `fact_mismatches`, or failed
    `eval_expect` zeroes the numeric score so broken transcripts never earn
    false credit.
    """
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
    fact_mismatches = int(transcript.get("fact_mismatches", 0) or 0)
    fact_ok = fact_mismatches == 0
    all_axes_ok = all(item["passed"] for item in axis_results.values())
    passed = run_ok and fact_ok and expect_ok and all_axes_ok
    final_score = round(weighted_total if (run_ok and fact_ok and expect_ok) else 0.0, 2)

    return {
        "id": case["id"],
        "eval_id": case["eval_id"],
        "critical": bool(case.get("critical")),
        "passed": passed,
        "score": final_score,
        "fact_mismatches": fact_mismatches,
        "axes": axis_results,
        "expect_failures": expect_failures,
        "run_status": transcript.get("run_status"),
    }


def evaluate_benchmark(
    bench: dict[str, Any],
    transcripts_by_id: dict[str, dict[str, Any]] | None = None,
    *,
    allow_reference_fallback: bool = False,
) -> dict[str, Any]:
    """Evaluates all 18 cases and checks overall & critical pass gates.

    Fails closed when `transcripts_by_id` is omitted or missing any case,
    unless `allow_reference_fallback=True` is passed explicitly for smoke tests.
    """
    rubric = bench["scoring_rubric"]
    weights = rubric["weights"]
    results: list[dict[str, Any]] = []

    if transcripts_by_id is None and not allow_reference_fallback:
        raise ValueError(
            "transcripts_by_id is required unless allow_reference_fallback=True (--reference-smoke)"
        )

    missing: list[str] = []
    for case in bench["cases"]:
        cid = case["id"]
        eid = case["eval_id"]
        if transcripts_by_id is not None:
            if cid in transcripts_by_id:
                transcript = transcripts_by_id[cid]
            elif eid in transcripts_by_id:
                transcript = transcripts_by_id[eid]
            elif allow_reference_fallback:
                transcript = case["reference_transcript"]
            else:
                missing.append(f"{cid} ({eid})")
                continue
        else:
            transcript = case["reference_transcript"]
        results.append(score_case(case, transcript, weights))

    if missing:
        raise ValueError(f"missing transcripts for case(s): {', '.join(missing)}")

    overall_score = round(sum(r["score"] for r in results) / len(results), 2)
    critical = [r for r in results if r["critical"]]
    critical_passed = sum(1 for r in critical if r["passed"])
    critical_rate = critical_passed / len(critical) if critical else 0.0
    min_score = float(rubric["min_overall_score"])
    req_critical_rate = float(rubric["critical_pass_rate_required"])
    gate_passed = overall_score >= min_score and critical_rate >= req_critical_rate

    return {
        "benchmark_id": bench["benchmark_id"],
        "mode": "reference_smoke" if (transcripts_by_id is None) else "transcripts",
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
    parser.add_argument(
        "--transcripts",
        type=Path,
        default=None,
        help="Path to a transcript directory or JSON mapping keyed by GB-xx or eval_id.",
    )
    parser.add_argument(
        "--reference-smoke",
        action="store_true",
        help="Explicitly score embedded reference_transcript entries as a benchmark self-test.",
    )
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

    if args.transcripts is not None and args.reference_smoke:
        print(
            "[gee-bench error] pass either --transcripts or --reference-smoke, not both",
            file=sys.stderr,
        )
        return 2

    if args.transcripts is None and not args.reference_smoke:
        print(
            "[gee-bench error] missing --transcripts <path> (or pass --reference-smoke for self-test)",
            file=sys.stderr,
        )
        return 2

    try:
        transcripts = load_transcripts(args.transcripts) if args.transcripts is not None else None
        summary = evaluate_benchmark(
            bench,
            transcripts,
            allow_reference_fallback=args.reference_smoke,
        )
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        print(f"[gee-bench error] {exc}", file=sys.stderr)
        return 2

    if args.json:
        print(json.dumps(summary, ensure_ascii=False, indent=2))
    else:
        print(
            f"GEE-Bench v1 ({summary['mode']}): {summary['passed_cases']}/{summary['total_cases']} passed, "
            f"score={summary['overall_score']:.2f}/100, "
            f"critical={summary['critical_passed']}/{summary['critical_total']}, "
            f"gate={'PASS' if summary['gate_passed'] else 'FAIL'}"
        )
    return 0 if summary["gate_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
