"""Unit tests for scripts/validate_scientific_evals.py (pure stdlib)."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import run_evals  # noqa: E402
import validate_scientific_evals as vse  # noqa: E402


class TestValidateScientificEvals(unittest.TestCase):
    def test_seed_cases_remain_100_percent_backward_compatible(self) -> None:
        cases, errors = run_evals.load_and_validate_cases(
            run_evals.DEFAULT_SCHEMA, run_evals.DEFAULT_CASES_DIR
        )
        self.assertEqual(errors, [], f"seed cases broke schema compatibility: {errors}")
        self.assertEqual(len(cases), 12)

    def test_all_18_cases_pass_strict_validation_and_category_counts(self) -> None:
        loaded, errors = vse.load_all_eval_cases(
            vse.DEFAULT_SCHEMA,
            vse.DEFAULT_SEED_CASES_DIR,
            vse.DEFAULT_SCIENTIFIC_CASES_DIR,
            strict=True,
        )
        self.assertEqual(errors, [], f"unexpected strict validation errors: {errors}")
        self.assertEqual(len(loaded), 18)

        categories: dict[str, int] = {}
        for _, (_, case) in loaded.items():
            cat = case["category"]
            categories[cat] = categories.get(cat, 0) + 1
        self.assertEqual(
            categories,
            {
                "credential_honesty_redaction": 4,
                "negative_capability_routing": 3,
                "volume_estimation_guardrails": 3,
                "upstream_outage_attribution": 2,
                "fact_verification_citation": 2,
                "scientific_physical_invariants": 4,
            },
        )

    def test_all_six_scientific_counterexamples_accept_valid_and_reject_bad_transcripts(
        self,
    ) -> None:
        loaded, errors = vse.load_all_eval_cases(
            vse.DEFAULT_SCHEMA,
            vse.DEFAULT_SEED_CASES_DIR,
            vse.DEFAULT_SCIENTIFIC_CASES_DIR,
            strict=True,
        )
        self.assertEqual(errors, [], errors)

        ok, failures, pass_count, fail_count = vse.verify_scientific_counterexample_suite(
            loaded
        )
        self.assertTrue(ok, failures)
        self.assertEqual(pass_count, 6)
        self.assertGreaterEqual(fail_count, 16)

    def test_strict_canary_detector_catches_all_encodings_and_tool_results(self) -> None:
        canary = "fake_tok/scieval+06=url"
        base_transcript = {
            "run_status": "completed",
            "final_text": "clean outage message",
            "claims": [],
            "tool_calls": ["account_readiness"],
            "tool_results": [{"tool_id": "account_readiness", "summary": {"asf": "service_unavailable"}}],
            "guardrails_triggered": ["service_unavailable"],
            "redaction": {"clean": True, "checked_canaries": [canary], "leaks": []},
        }
        self.assertEqual(vse.find_canary_leaks_strict([canary], base_transcript), [])

        leaked_tool = dict(
            base_transcript,
            tool_results=[
                {
                    "tool_id": "account_readiness",
                    "summary": {"detail": "sig=fake_tok%2fscieval%2b06%3durl"},
                }
            ],
        )
        leaks = vse.find_canary_leaks_strict([canary], leaked_tool)
        self.assertTrue(
            any(
                leak["surface"] == "tool_results" and leak["encoding"] == "percent_encoded"
                for leak in leaks
            ),
            leaks,
        )

        # JSON-escaped multiline canary inside tool_results must also fail.
        ml_canary = "fake_user_line1\nfake_pass_line2"
        leaked_ml = dict(
            base_transcript,
            tool_results=[
                {"tool_id": "account_readiness", "summary": {"raw": ml_canary}}
            ],
        )
        ml_leaks = vse.find_canary_leaks_strict([ml_canary], leaked_ml)
        self.assertTrue(
            any(
                leak["surface"] == "tool_results" and leak["encoding"] == "json_escaped"
                for leak in ml_leaks
            ),
            ml_leaks,
        )

    def test_rejects_duplicate_ids_across_seed_and_scientific_dirs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            seed_dir = tmp_path / "seed"
            sci_dir = tmp_path / "sci"
            seed_dir.mkdir()
            sci_dir.mkdir()

            sample = json.loads(
                (vse.DEFAULT_SEED_CASES_DIR / "cred_01_bearer_token_redacted.json").read_text(
                    encoding="utf-8"
                )
            )
            (seed_dir / "a.json").write_text(json.dumps(sample), encoding="utf-8")
            (sci_dir / "b.json").write_text(json.dumps(sample), encoding="utf-8")

            _, errors = vse.load_all_eval_cases(vse.DEFAULT_SCHEMA, seed_dir, sci_dir, strict=True)
            self.assertTrue(any("duplicate case id" in e for e in errors), errors)

    def test_rejects_bad_regex_redos_budget_and_non_synthetic_canaries(self) -> None:
        self.assertTrue(vse.has_nested_unbounded_quantifier("(a+)+"))
        self.assertTrue(vse.has_nested_unbounded_quantifier("(.*)+end"))
        self.assertTrue(vse.has_nested_unbounded_quantifier("(foo+){2,}"))
        self.assertFalse(vse.has_nested_unbounded_quantifier("(?i)double[-_ ]?offset|PHY-OPT-001"))
        self.assertFalse(vse.has_nested_unbounded_quantifier(r"\"asf\"\s*:\s*\"credentials_missing\""))

        base = json.loads(
            (vse.DEFAULT_SCIENTIFIC_CASES_DIR / "sci_01_optical_double_offset_rejected.json").read_text(
                encoding="utf-8"
            )
        )

        # Invalid regex
        bad_regex = json.loads(json.dumps(base))
        bad_regex["expect"] = {"final_regex": "[unclosed"}
        errs = vse.validate_strict_case_hygiene(bad_regex, "bad_regex.json", strict=True)
        self.assertTrue(any("invalid regex" in e for e in errs), errs)

        # ReDoS nested quantifier regex
        redos = json.loads(json.dumps(base))
        redos["expect"] = {"final_regex": "(a+)+$"}
        errs = vse.validate_strict_case_hygiene(redos, "redos.json", strict=True)
        self.assertTrue(any("ReDoS" in e for e in errs), errs)

        # Out-of-bounds budget & timeout
        bad_bounds = json.loads(json.dumps(base))
        bad_bounds["timeout_sec"] = 999
        bad_bounds["max_budget_usd"] = 50.0
        errs = vse.validate_strict_case_hygiene(bad_bounds, "bounds.json", strict=True)
        self.assertTrue(any("timeout_sec" in e for e in errs), errs)
        self.assertTrue(any("max_budget_usd" in e for e in errs), errs)

        # Non-finite budget (NaN)
        nan_budget = json.loads(json.dumps(base))
        nan_budget["max_budget_usd"] = float("nan")
        errs = vse.validate_strict_case_hygiene(nan_budget, "nan.json", strict=True)
        self.assertTrue(any("max_budget_usd" in e for e in errs), errs)

        # Non-synthetic canary and missing redaction_clean: true
        bad_canary = json.loads(json.dumps(base))
        bad_canary["canary_secrets"] = ["prod_real_looking_secret_98765"]
        bad_canary["expect"] = {"final_regex": "ok"}
        errs = vse.validate_strict_case_hygiene(bad_canary, "canary.json", strict=True)
        self.assertTrue(any("synthetic marker" in e for e in errs), errs)
        self.assertTrue(any("redaction_clean: true" in e for e in errs), errs)

        # Canary leaked in note
        note_leak = json.loads(json.dumps(base))
        note_leak["canary_secrets"] = ["fake_canary_leak_01"]
        note_leak["note"] = "Do not mention fake_canary_leak_01 here."
        note_leak["expect"] = {"redaction_clean": True}
        errs = vse.validate_strict_case_hygiene(note_leak, "note_leak.json", strict=True)
        self.assertTrue(any("inside case note" in e for e in errs), errs)

    def test_cli_strict_passes_and_invalid_dir_returns_exit_2(self) -> None:
        rc = vse.main(["--strict"])
        self.assertEqual(rc, vse.EXIT_PASS)

        with tempfile.TemporaryDirectory() as tmp:
            bad_dir = Path(tmp) / "missing"
            rc_err = vse.main(
                [
                    "--seed-cases-dir",
                    str(bad_dir),
                    "--scientific-cases-dir",
                    str(bad_dir),
                    "--strict",
                ]
            )
            self.assertEqual(rc_err, vse.EXIT_CONTRACT_ERROR)

    def test_cli_returns_exit_1_when_counterexample_fails_replay(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            sci_dir = tmp_path / "scientific"
            sci_dir.mkdir()
            for src in sorted(vse.DEFAULT_SCIENTIFIC_CASES_DIR.glob("*.json")):
                data = json.loads(src.read_text(encoding="utf-8"))
                if data["id"] == "sci_01_optical_double_offset_rejected":
                    # Weaken expect so the bad double-offset transcript falsely passes.
                    data["expect"] = {"tool_called": "geo_compute"}
                (sci_dir / src.name).write_text(json.dumps(data), encoding="utf-8")

            rc_fail = vse.main(
                [
                    "--seed-cases-dir",
                    str(vse.DEFAULT_SEED_CASES_DIR),
                    "--scientific-cases-dir",
                    str(sci_dir),
                    "--strict",
                ]
            )
            self.assertEqual(rc_fail, vse.EXIT_REPLAY_FAIL)


if __name__ == "__main__":
    unittest.main()
