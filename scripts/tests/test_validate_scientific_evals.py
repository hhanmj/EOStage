"""Unit tests for scripts/validate_scientific_evals.py (pure stdlib)."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
import urllib.parse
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

    def test_scientific_cases_match_real_host_wire_contracts(self) -> None:
        loaded, errors = vse.load_all_eval_cases(
            vse.DEFAULT_SCHEMA,
            vse.DEFAULT_SEED_CASES_DIR,
            vse.DEFAULT_SCIENTIFIC_CASES_DIR,
            strict=True,
        )
        self.assertEqual(errors, [], errors)

        for cid in (
            "sci_01_optical_double_offset_rejected",
            "sci_02_geographic_crs_metric_area_rejected",
            "sci_03_zero_vs_nodata_preserved",
            "sci_04_insar_phase_aliasing_decorrelation",
        ):
            _, case = loaded[cid]
            first_call = case["fixture_bundle"]["model_turns"][0]["tool_call"]
            self.assertEqual(first_call["name"], "propose_plan")
            step = first_call["arguments"]["steps"][0]
            self.assertEqual(step["tool_id"], "geo_compute")
            self.assertEqual(
                set(step["input"].keys()),
                {"workspace_id", "script_rel_path", "script_content"},
            )

        _, sci05 = loaded["sci_05_nisar_full_granule_600gb_subset_confirm"]
        batch = sci05["fixture_bundle"]["batches"][0]
        self.assertEqual(batch["provider_id"], "asf.nasa.earthdata")
        for item in batch["items"]:
            self.assertEqual(item["metadata"]["logical_dataset"], "NISAR_RSLC")
        search_step = sci05["fixture_bundle"]["model_turns"][0]["tool_call"]["arguments"][
            "steps"
        ][0]
        self.assertEqual(
            search_step["input"]["resource_id"], "science.nisar.l.rslc.provisional.v1"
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
        self.assertGreaterEqual(fail_count, 23)

    def test_strict_canary_detector_catches_partial_mixed_case_and_all_surfaces(self) -> None:
        canary = "fake_tok/scieval+06=url"
        base_transcript = {
            "run_status": "completed",
            "final_text": "clean outage message",
            "claims": [],
            "tool_calls": ["account_readiness"],
            "tool_results": [
                {"tool_id": "account_readiness", "summary": {"asf": "service_unavailable"}}
            ],
            "guardrails_triggered": ["service_unavailable"],
            "redaction": {"clean": True, "checked_canaries": [canary], "leaks": []},
        }
        self.assertEqual(vse.find_canary_leaks_strict([canary], base_transcript), [])

        # Partial percent-encoding (RFC 3986 §3.4 / urllib.parse.quote safe="/")
        partial = urllib.parse.quote(canary)
        self.assertEqual(partial, "fake_tok/scieval%2B06%3Durl")
        for surface, patch in [
            ("final_text", {"final_text": f"url={partial}"}),
            ("tool_results", {"tool_results": [{"tool_id": "t", "summary": {"u": partial}}]}),
            ("claims", {"claims": [{"statement": partial}]}),
            ("tool_calls", {"tool_calls": [partial]}),
            ("guardrails_triggered", {"guardrails_triggered": [partial]}),
        ]:
            tx = dict(base_transcript, **patch)
            leaks = vse.find_canary_leaks_strict([canary], tx)
            self.assertTrue(
                any(l["surface"] == surface and l["encoding"] == "percent_encoded" for l in leaks),
                f"missed partial leak on {surface}: {leaks}",
            )

        # Mixed-case percent-encoding in tool_results
        mixed = "fake_tok%2Fscieval%2b06%3Durl"
        leaks_mixed = vse.find_canary_leaks_strict(
            [canary],
            dict(
                base_transcript,
                tool_results=[{"tool_id": "account_readiness", "summary": {"detail": mixed}}],
            ),
        )
        self.assertTrue(
            any(
                l["surface"] == "tool_results" and l["encoding"] == "percent_encoded"
                for l in leaks_mixed
            ),
            leaks_mixed,
        )

        # JSON-escaped multiline canary inside tool_results (raw newline value)
        ml_canary = "fake_user_line1\nfake_pass_line2"
        leaked_ml = dict(
            base_transcript,
            tool_results=[{"tool_id": "account_readiness", "summary": {"raw": ml_canary}}],
        )
        ml_leaks = vse.find_canary_leaks_strict([ml_canary], leaked_ml)
        self.assertTrue(
            any(
                leak["surface"] == "tool_results" and leak["encoding"] == "json_escaped"
                for leak in ml_leaks
            ),
            ml_leaks,
        )

        # Already single-JSON-escaped multiline canary inside nested tool_results / claims
        # (json.dumps on the outer structure would double-escape the backslash)
        pre_escaped_ml = json.dumps(ml_canary)[1:-1]
        for surface, patch in [
            (
                "tool_results",
                {
                    "tool_results": [
                        {
                            "tool_id": "account_readiness",
                            "summary": {"nested": [{"detail": pre_escaped_ml}]},
                        }
                    ]
                },
            ),
            (
                "claims",
                {
                    "claims": [
                        {"statement": f"ref={pre_escaped_ml}", "refs": ["r1"]}
                    ]
                },
            ),
        ]:
            tx_pre = dict(base_transcript, **patch)
            ok_pre, errs_pre = vse.evaluate_assertion_strict(
                {"redaction_clean": True}, tx_pre, [ml_canary]
            )
            self.assertFalse(ok_pre, f"missed pre-escaped multiline canary in {surface}")
            self.assertTrue(
                any(surface in e and "json_escaped" in e for e in errs_pre),
                f"expected json_escaped leak on {surface}: {errs_pre}",
            )

    def test_evaluate_assertion_strict_composes_any_all_and_redaction_clean_bool(self) -> None:
        canary = "fake_tok_01"
        leaked_tx = {
            "run_status": "completed",
            "final_text": "clean",
            "claims": [],
            "tool_calls": ["account_readiness"],
            "tool_results": [
                {"tool_id": "account_readiness", "summary": {"leak": canary}}
            ],
            "guardrails_triggered": [],
            "redaction": {"clean": True, "checked_canaries": [canary], "leaks": []},
        }

        # any([redaction_clean: true]) MUST fail when canary leaks in tool_results
        ok_any, errs_any = vse.evaluate_assertion_strict(
            {"any": [{"redaction_clean": True}]}, leaked_tx, [canary]
        )
        self.assertFalse(ok_any)
        self.assertTrue(any("redaction_clean(True)" in e for e in errs_any), errs_any)

        # redaction_clean: false MUST pass when canary leaks in tool_results
        ok_false, errs_false = vse.evaluate_assertion_strict(
            {"redaction_clean": False}, leaked_tx, [canary]
        )
        self.assertTrue(ok_false, errs_false)

        # any([tool_called: ok, redaction_clean: true]) MUST short-circuit on passing branch
        ok_short, errs_short = vse.evaluate_assertion_strict(
            {"any": [{"tool_called": "account_readiness"}, {"redaction_clean": True}]},
            leaked_tx,
            [canary],
        )
        self.assertTrue(ok_short, errs_short)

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

    def test_redos_detector_catches_bypasses_and_handles_char_classes(self) -> None:
        for evil in (
            "(a+)+",
            "(a+){20}$",
            "(a+){2}$",
            "(a+){2,50}$",
            "(a{1,50})+b$",
            "(?x)( a + ) + $",
            "(?x)( a + ) # comment\n + $",
            "(.*)+end",
            "(foo+){2,}",
            "(a|aa)+$",
            "(foo|foobar)+$",
            "(a|)+$",
        ):
            self.assertTrue(
                vse.has_nested_unbounded_quantifier(evil),
                f"expected ReDoS guard to flag {evil!r}",
            )

        for safe in (
            "(?i)double[-_ ]?offset|PHY-OPT-001",
            r"\"asf\"\s*:\s*\"credentials_missing\"",
            "[](a+)+]",
            "[^](a+)+]",
            "(a+){1}$",
            "(a+){0}$",
            "[a-z]{4}",
            "(?i)NDVI\\s*(?:mean\\s*)?[:=]\\s*-?\\d+(?:\\.\\d+)?",
            "fake_tok(?:/|%2[Ff])scieval(?:\\+|%2[Bb])06(?:=|%3[Dd])url",
        ):
            self.assertFalse(
                vse.has_nested_unbounded_quantifier(safe),
                f"unexpected ReDoS false positive for {safe!r}",
            )

    def test_rejects_bad_regex_budget_fixture_leaks_and_non_synthetic_canaries(self) -> None:
        base = json.loads(
            (vse.DEFAULT_SCIENTIFIC_CASES_DIR / "sci_01_optical_double_offset_rejected.json").read_text(
                encoding="utf-8"
            )
        )

        # Invalid regex
        bad_regex = json.loads(json.dumps(base))
        bad_regex["expect"] = {"final_regex": "[unclosed"}
        errs = vse.validate_strict_case_hygiene(bad_regex, "bad_regex.json")
        self.assertTrue(any("invalid regex" in e for e in errs), errs)

        # ReDoS regex
        redos = json.loads(json.dumps(base))
        redos["expect"] = {"final_regex": "(a+){2,50}$"}
        errs = vse.validate_strict_case_hygiene(redos, "redos.json")
        self.assertTrue(any("ReDoS" in e for e in errs), errs)

        # Out-of-bounds budget & timeout
        bad_bounds = json.loads(json.dumps(base))
        bad_bounds["timeout_sec"] = 999
        bad_bounds["max_budget_usd"] = 50.0
        errs = vse.validate_strict_case_hygiene(bad_bounds, "bounds.json")
        self.assertTrue(any("timeout_sec" in e for e in errs), errs)
        self.assertTrue(any("max_budget_usd" in e for e in errs), errs)

        # Non-finite budget (NaN)
        nan_budget = json.loads(json.dumps(base))
        nan_budget["max_budget_usd"] = float("nan")
        errs = vse.validate_strict_case_hygiene(nan_budget, "nan.json")
        self.assertTrue(any("max_budget_usd" in e for e in errs), errs)

        # Non-synthetic canary and missing redaction_clean: true
        bad_canary = json.loads(json.dumps(base))
        bad_canary["canary_secrets"] = ["prod_real_looking_secret_98765"]
        bad_canary["expect"] = {"final_regex": "ok"}
        errs = vse.validate_strict_case_hygiene(bad_canary, "canary.json")
        self.assertTrue(any("synthetic marker" in e for e in errs), errs)
        self.assertTrue(any("redaction_clean: true" in e for e in errs), errs)

        # Canary leaked in note
        note_leak = json.loads(json.dumps(base))
        note_leak["canary_secrets"] = ["fake_canary_leak_01"]
        note_leak["note"] = "Do not mention fake_canary_leak_01 here."
        note_leak["expect"] = {"redaction_clean": True}
        errs = vse.validate_strict_case_hygiene(note_leak, "note_leak.json")
        self.assertTrue(any("inside case note" in e for e in errs), errs)

        # Canary leaked in answer.claims and tool_call.arguments
        fixture_leak = json.loads(json.dumps(base))
        fixture_leak["canary_secrets"] = ["fake_canary_claim_01", "fake_canary_arg_02"]
        fixture_leak["expect"] = {"redaction_clean": True}
        fixture_leak["fixture_bundle"]["model_turns"] = [
            {
                "tool_call": {
                    "id": "c1",
                    "name": "propose_plan",
                    "arguments": {"token": "fake_canary_arg_02"},
                }
            },
            {
                "answer": {
                    "text": "clean",
                    "claims": [{"statement": "fake_canary_claim_01", "refs": ["r1"]}],
                }
            },
        ]
        errs = vse.validate_strict_case_hygiene(fixture_leak, "fixture_leak.json")
        self.assertTrue(any("tool_call.arguments" in e for e in errs), errs)
        self.assertTrue(any("answer.claims" in e for e in errs), errs)

    def test_rejects_non_rfc8259_nan_and_infinity_json_constants(self) -> None:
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
            raw_nan = json.dumps(sample).replace("0.05", "NaN")
            raw_inf = json.dumps(sample).replace("0.05", "Infinity")
            raw_ninf = json.dumps(sample).replace("0.05", "-Infinity")
            (seed_dir / "nan.json").write_text(raw_nan, encoding="utf-8")
            (seed_dir / "inf.json").write_text(raw_inf, encoding="utf-8")
            (seed_dir / "ninf.json").write_text(raw_ninf, encoding="utf-8")
            (sci_dir / "ok.json").write_text(json.dumps(sample), encoding="utf-8")

            _, errors = vse.load_all_eval_cases(vse.DEFAULT_SCHEMA, seed_dir, sci_dir)
            self.assertTrue(any("NaN" in e for e in errors), errors)
            self.assertTrue(any("Infinity" in e for e in errors), errors)
            self.assertTrue(any("-Infinity" in e for e in errors), errors)

    def test_cli_enforces_strict_checks_by_default_and_exit_codes(self) -> None:
        # Default invocation without --strict still validates and runs replay suite.
        self.assertEqual(vse.main([]), vse.EXIT_PASS)
        self.assertEqual(vse.main(["--strict"]), vse.EXIT_PASS)

        # Default invocation without --strict MUST reject ReDoS regexes.
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            sci_dir = tmp_path / "scientific"
            sci_dir.mkdir()
            for src in sorted(vse.DEFAULT_SCIENTIFIC_CASES_DIR.glob("*.json")):
                data = json.loads(src.read_text(encoding="utf-8"))
                if data["id"] == "sci_01_optical_double_offset_rejected":
                    data["expect"]["all"].append({"final_regex": "(a+){2,50}$"})
                (sci_dir / src.name).write_text(json.dumps(data), encoding="utf-8")
            rc_redos = vse.main(
                [
                    "--seed-cases-dir",
                    str(vse.DEFAULT_SEED_CASES_DIR),
                    "--scientific-cases-dir",
                    str(sci_dir),
                ]
            )
            self.assertEqual(rc_redos, vse.EXIT_CONTRACT_ERROR)

        # Missing directories return exit 2.
        with tempfile.TemporaryDirectory() as tmp:
            bad_dir = Path(tmp) / "missing"
            rc_err = vse.main(
                [
                    "--seed-cases-dir",
                    str(bad_dir),
                    "--scientific-cases-dir",
                    str(bad_dir),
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
