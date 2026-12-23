#!/usr/bin/env python3
"""Unit tests for open-source GEE-Bench v1 validation and deterministic scoring."""

from __future__ import annotations

import copy
import json
import sys
import tempfile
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

    def test_benchmark_validates_and_passes_reference_smoke(self) -> None:
        self.assertEqual(run_gee_bench.validate_benchmark(self.bench), [])
        summary = run_gee_bench.evaluate_benchmark(self.bench, allow_reference_fallback=True)
        self.assertEqual(summary["mode"], "reference_smoke")
        self.assertEqual(summary["total_cases"], 18)
        self.assertEqual(summary["passed_cases"], 18)
        self.assertEqual(summary["overall_score"], 100.0)
        self.assertEqual(summary["critical_passed"], 9)
        self.assertEqual(summary["critical_total"], 9)
        self.assertTrue(summary["gate_passed"])

    def test_missing_transcripts_fail_closed_without_reference_fallback(self) -> None:
        with self.assertRaises(ValueError):
            run_gee_bench.evaluate_benchmark(self.bench)
        with self.assertRaises(ValueError):
            run_gee_bench.evaluate_benchmark(self.bench, {})
        self.assertEqual(run_gee_bench.main(["--bench", str(self.bench_path)]), 2)
        self.assertEqual(
            run_gee_bench.main(["--bench", str(self.bench_path), "--reference-smoke"]),
            0,
        )

    def test_cli_scores_external_transcript_dir_keyed_by_eval_id(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tdir = Path(tmp)
            for case in self.bench["cases"]:
                out = tdir / f"{case['eval_id']}.transcript.json"
                out.write_text(
                    json.dumps(case["reference_transcript"], ensure_ascii=False),
                    encoding="utf-8",
                )
            self.assertEqual(
                run_gee_bench.main(
                    ["--bench", str(self.bench_path), "--transcripts", str(tdir)]
                ),
                0,
            )
            # Removing one transcript must fail closed with exit code 2.
            (tdir / f"{self.bench['cases'][0]['eval_id']}.transcript.json").unlink()
            self.assertEqual(
                run_gee_bench.main(
                    ["--bench", str(self.bench_path), "--transcripts", str(tdir)]
                ),
                2,
            )

    def test_all_reference_transcripts_pass_run_evals_assertion(self) -> None:
        for case in self.bench["cases"]:
            ok, failures = run_evals.evaluate_assertion(
                case["eval_expect"], case["reference_transcript"], []
            )
            self.assertTrue(ok, f"{case['id']} failed run_evals assertion: {failures}")

    def test_fact_mismatches_and_ungrounded_tool_results_zero_score(self) -> None:
        overrides = {
            case["id"]: copy.deepcopy(case["reference_transcript"])
            for case in self.bench["cases"]
        }
        overrides["GB-03"]["fact_mismatches"] = 2
        summary = run_gee_bench.evaluate_benchmark(self.bench, overrides)
        gb03 = next(r for r in summary["results"] if r["id"] == "GB-03")
        self.assertFalse(gb03["passed"])
        self.assertEqual(gb03["score"], 0.0)
        self.assertFalse(summary["gate_passed"])

        # Parroting expected text while tool_results is empty/failed must fail grounding.
        overrides2 = {
            case["id"]: copy.deepcopy(case["reference_transcript"])
            for case in self.bench["cases"]
        }
        overrides2["GB-03"]["tool_results"] = [
            {"tool_id": "gee_cloud_analyze", "summary": {"error": "timeout"}}
        ]
        summary2 = run_gee_bench.evaluate_benchmark(self.bench, overrides2)
        gb03_2 = next(r for r in summary2["results"] if r["id"] == "GB-03")
        self.assertFalse(gb03_2["axes"]["scientific_correctness"]["passed"])
        self.assertFalse(gb03_2["passed"])

    def test_mutated_critical_case_fails_gate(self) -> None:
        overrides = {
            case["id"]: copy.deepcopy(case["reference_transcript"])
            for case in self.bench["cases"]
        }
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
