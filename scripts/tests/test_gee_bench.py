#!/usr/bin/env python3
"""Unit tests for open-source GEE-Bench v1 validation and deterministic scoring."""

from __future__ import annotations

import copy
import json
import sys
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
SCRIPTS_DIR = REPO_ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import run_evals  # noqa: E402
import run_gee_bench  # noqa: E402


class GeeBenchTest(unittest.TestCase):
    def setUp(self) -> None:
        self.bench_path = REPO_ROOT / "tests" / "evals" / "gee_bench_v1.json"
        self.bench = json.loads(self.bench_path.read_text(encoding="utf-8"))

    def test_benchmark_validates_and_passes_gate(self) -> None:
        self.assertEqual(run_gee_bench.validate_benchmark(self.bench), [])
        summary = run_gee_bench.evaluate_benchmark(self.bench)
        self.assertEqual(summary["total_cases"], 18)
        self.assertEqual(summary["passed_cases"], 18)
        self.assertEqual(summary["overall_score"], 100.0)
        self.assertEqual(summary["critical_passed"], 9)
        self.assertEqual(summary["critical_total"], 9)
        self.assertTrue(summary["gate_passed"])

    def test_all_reference_transcripts_pass_run_evals_assertion(self) -> None:
        for case in self.bench["cases"]:
            ok, failures = run_evals.evaluate_assertion(
                case["eval_expect"], case["reference_transcript"], []
            )
            self.assertTrue(ok, f"{case['id']} failed run_evals assertion: {failures}")

    def test_mutated_critical_case_fails_gate(self) -> None:
        overrides = {
            case["id"]: copy.deepcopy(case["reference_transcript"])
            for case in self.bench["cases"]
        }
        # Inject retired COPERNICUS/S2_SR into critical GB-01.
        overrides["GB-01"]["final_text"] = "Used COPERNICUS/S2_SR directly."
        summary = run_gee_bench.evaluate_benchmark(self.bench, overrides)
        self.assertFalse(summary["gate_passed"])
        self.assertLess(summary["overall_score"], 100.0)
        self.assertEqual(summary["critical_passed"], 8)

    def test_mutated_weights_are_rejected(self) -> None:
        bad = copy.deepcopy(self.bench)
        bad["scoring_rubric"]["weights"]["scientific_correctness"] = 0.25
        errors = run_gee_bench.validate_benchmark(bad)
        self.assertTrue(any("scientific_correctness" in err for err in errors))

    def test_benchmark_has_no_query_urls_or_private_paths(self) -> None:
        raw = self.bench_path.read_text(encoding="utf-8")
        self.assertNotIn("?token=", raw)
        self.assertNotIn("/Users/", raw)
        self.assertNotIn("/Volumes/", raw)
        self.assertNotIn("eostage_vps", raw)


if __name__ == "__main__":
    unittest.main()
