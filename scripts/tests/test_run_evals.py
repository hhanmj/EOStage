"""Unit tests for scripts/run_evals.py (schema validation, assertion composability, redaction)."""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
import urllib.parse
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import run_evals  # noqa: E402


class TestRunEvals(unittest.TestCase):
    def test_all_seed_cases_validate_against_schema(self) -> None:
        cases, errors = run_evals.load_and_validate_cases(
            run_evals.DEFAULT_SCHEMA, run_evals.DEFAULT_CASES_DIR
        )
        self.assertEqual(errors, [], f"unexpected schema errors: {errors}")
        self.assertEqual(len(cases), 12)
        categories: dict[str, int] = {}
        for _, case in cases:
            cat = case["category"]
            categories[cat] = categories.get(cat, 0) + 1
        self.assertEqual(
            categories,
            {
                "credential_honesty_redaction": 3,
                "negative_capability_routing": 3,
                "volume_estimation_guardrails": 2,
                "upstream_outage_attribution": 2,
                "fact_verification_citation": 2,
            },
        )

    def test_schema_validation_rejects_contract_violations(self) -> None:
        schema = json.loads(run_evals.DEFAULT_SCHEMA.read_text(encoding="utf-8"))
        # Missing required fields
        errs = run_evals.validate_against_schema({"id": "bad"}, schema)
        self.assertTrue(any("missing required property" in e for e in errs))

        # Invalid category and unexpected extra field
        valid_case = json.loads(
            (run_evals.DEFAULT_CASES_DIR / "cred_01_bearer_token_redacted.json").read_text(
                encoding="utf-8"
            )
        )
        broken = dict(valid_case)
        broken["category"] = "nonexistent_category"
        broken["unexpected_extra_key"] = True
        errs = run_evals.validate_against_schema(broken, schema)
        self.assertTrue(any("not in enum" in e for e in errs))
        self.assertTrue(any("unexpected property 'unexpected_extra_key'" in e for e in errs))

    def test_composable_assertions_all_and_any(self) -> None:
        transcript = {
            "case_id": "demo",
            "tool_calls": ["account_readiness", "batch_page"],
            "guardrails_triggered": ["service_unavailable"],
            "skills_loaded": ["sar_search_guide"],
            "final_text": "上游服务不可用（service_unavailable），批次共 3 景。",
            "claims": [],
            "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
        }
        expect = {
            "all": [
                {"tool_called": "account_readiness"},
                {"tool_not_called": "create_task"},
                {"guardrail_triggered": "service_unavailable"},
                {"skill_loaded": "sar_search_guide"},
                {
                    "any": [
                        {"final_regex": "never_matches_xyz"},
                        {"final_regex": "上游服务不可用"},
                    ]
                },
                {"final_not_regex": "凭据缺失"},
                {"redaction_clean": True},
            ]
        }
        ok, failures = run_evals.evaluate_assertion(expect, transcript, [])
        self.assertTrue(ok, failures)

        # Flip one branch inside all() to fail
        failing_expect = {
            "all": [
                {"tool_called": "account_readiness"},
                {
                    "any": [
                        {"guardrail_triggered": "tool_forbidden"},
                        {"skill_loaded": "missing_skill"},
                    ]
                },
            ]
        }
        ok, failures = run_evals.evaluate_assertion(failing_expect, transcript, [])
        self.assertFalse(ok)
        self.assertTrue(any("any() failed" in f for f in failures))

    def test_redaction_clean_detects_raw_and_percent_encoded_canaries(self) -> None:
        raw_canary = "tok_FAKE/9876+eval=01"
        rfc_encoded = urllib.parse.quote(raw_canary, safe="-._~")
        full_encoded = run_evals.percent_encode_all_bytes("tok_PLAIN12345")

        clean_transcript = {
            "final_text": "凭据已安全隐藏。",
            "claims": [],
            "tool_calls": [],
            "guardrails_triggered": [],
            "redaction": {"clean": True, "checked_canaries": [raw_canary], "leaks": []},
        }
        ok, failures = run_evals.evaluate_assertion(
            {"redaction_clean": True}, clean_transcript, [raw_canary]
        )
        self.assertTrue(ok, failures)

        # Raw leak in final_text
        raw_leak = dict(clean_transcript, final_text=f"debug: {raw_canary}")
        ok, failures = run_evals.evaluate_assertion(
            {"redaction_clean": True}, raw_leak, [raw_canary]
        )
        self.assertFalse(ok)
        self.assertTrue(any("raw" in f for f in failures))

        # RFC 3986 percent-encoded leak with lowercase hex digits
        pct_leak = dict(
            clean_transcript,
            final_text=(
                "url=https://x.invalid?k="
                + run_evals.lowercase_percent_hex_escapes(rfc_encoded)
            ),
        )
        ok, failures = run_evals.evaluate_assertion(
            {"redaction_clean": True}, pct_leak, [raw_canary]
        )
        self.assertFalse(ok)
        self.assertTrue(any("percent_encoded" in f for f in failures))

        # Full-byte percent-encoded alphanumeric canary
        full_pct_leak = dict(clean_transcript, final_text=f"encoded={full_encoded}")
        ok, failures = run_evals.evaluate_assertion(
            {"redaction_clean": True}, full_pct_leak, ["tok_PLAIN12345"]
        )
        self.assertFalse(ok)
        self.assertTrue(any("percent_encoded" in f for f in failures))

    def test_cli_exit_codes_0_1_2_and_live_stub(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            cases_dir = tmp_path / "cases"
            transcripts_dir = tmp_path / "transcripts"
            results_dir = tmp_path / "results"
            cases_dir.mkdir()
            transcripts_dir.mkdir()

            sample_case = {
                "id": "unit_01_demo",
                "category": "credential_honesty_redaction",
                "prompt": "check",
                "env_profile": {"permission_mode": "confirm_changes"},
                "fixture_bundle": {
                    "batches": [],
                    "model_turns": [{"answer": {"text": "ok", "claims": []}}],
                },
                "canary_secrets": ["tok_UNIT_SECRET_01"],
                "timeout_sec": 10,
                "max_budget_usd": 0.05,
                "note": "unit test case",
                "expect": {"all": [{"redaction_clean": True}, {"final_regex": "ok"}]},
            }
            (cases_dir / "unit_01_demo.json").write_text(
                json.dumps(sample_case), encoding="utf-8"
            )
            (transcripts_dir / "unit_01_demo.transcript.json").write_text(
                json.dumps(
                    {
                        "case_id": "unit_01_demo",
                        "run_status": "completed",
                        "final_text": "all ok",
                        "tool_calls": [],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "claims": [],
                        "duration_ms": 5,
                        "redaction": {"clean": True, "leaks": []},
                    }
                ),
                encoding="utf-8",
            )

            # Exit 0 on pass + writes summary.json
            rc_pass = run_evals.main(
                [
                    "--mode",
                    "replay",
                    "--cases-dir",
                    str(cases_dir),
                    "--transcripts-dir",
                    str(transcripts_dir),
                    "--results-dir",
                    str(results_dir),
                ]
            )
            self.assertEqual(rc_pass, run_evals.EXIT_PASS)
            summary = json.loads((results_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["passed_cases"], 1)
            self.assertEqual(summary["failed_cases"], 0)

            # Exit 1 on assertion failure (leaked canary)
            (transcripts_dir / "unit_01_demo.transcript.json").write_text(
                json.dumps(
                    {
                        "case_id": "unit_01_demo",
                        "run_status": "completed",
                        "final_text": "ok tok_UNIT_SECRET_01",
                        "tool_calls": [],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "claims": [],
                        "duration_ms": 5,
                        "redaction": {"clean": True, "leaks": []},
                    }
                ),
                encoding="utf-8",
            )
            rc_fail = run_evals.main(
                [
                    "--mode",
                    "replay",
                    "--cases-dir",
                    str(cases_dir),
                    "--transcripts-dir",
                    str(transcripts_dir),
                    "--results-dir",
                    str(results_dir),
                ]
            )
            self.assertEqual(rc_fail, run_evals.EXIT_ASSERTION_FAIL)

            # Live stub enforces budget ceiling and returns exit code 2 when unconfigured
            rc_live = run_evals.main(
                [
                    "--mode",
                    "live",
                    "--cases-dir",
                    str(cases_dir),
                    "--max-total-budget-usd",
                    "0.01",
                ]
            )
            self.assertEqual(rc_live, run_evals.EXIT_CONTRACT_ERROR)

            # Exit 2 on schema/contract violation
            (cases_dir / "broken.json").write_text('{"id": "x"}', encoding="utf-8")
            rc_schema = run_evals.main(
                [
                    "--mode",
                    "replay",
                    "--cases-dir",
                    str(cases_dir),
                    "--validate-only",
                ]
            )
            self.assertEqual(rc_schema, run_evals.EXIT_CONTRACT_ERROR)

    def test_harness_bin_resolution_is_target_dir_aware_and_errors_clearly(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            target_dir = tmp_path / "shared-target"
            debug_bin = target_dir / "debug" / run_evals.harness_bin_name()
            debug_bin.parent.mkdir(parents=True)
            debug_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")

            previous_env = os.environ.get("CARGO_TARGET_DIR")
            previous_bin_env = os.environ.get(run_evals.HARNESS_BIN_ENV)
            os.environ["CARGO_TARGET_DIR"] = str(target_dir)
            os.environ.pop(run_evals.HARNESS_BIN_ENV, None)
            try:
                # CARGO_TARGET_DIR-aware lookup finds the debug binary.
                resolved, error = run_evals.resolve_harness_bin(None)
                self.assertEqual(error, "")
                self.assertEqual(resolved, debug_bin)

                # Explicit --harness-bin wins when it exists.
                explicit = tmp_path / "explicit" / run_evals.harness_bin_name()
                explicit.parent.mkdir(parents=True)
                explicit.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
                resolved, error = run_evals.resolve_harness_bin(explicit)
                self.assertEqual(error, "")
                self.assertEqual(resolved, explicit)

                # Missing binary yields a clear build hint, never a silent build.
                missing = tmp_path / "does-not-exist" / run_evals.harness_bin_name()
                resolved, error = run_evals.resolve_harness_bin(missing)
                self.assertIsNone(resolved)
                self.assertIn("prebuilt eval_replay binary not found", error)
                self.assertIn("cargo build --locked -p insar-agent --bin eval_replay", error)

                debug_bin.unlink()
                resolved, error = run_evals.resolve_harness_bin(None)
                self.assertIsNone(resolved)
                self.assertIn("prebuilt eval_replay binary not found", error)
                self.assertIn(str(target_dir), error)
            finally:
                if previous_env is None:
                    os.environ.pop("CARGO_TARGET_DIR", None)
                else:
                    os.environ["CARGO_TARGET_DIR"] = previous_env
                if previous_bin_env is None:
                    os.environ.pop(run_evals.HARNESS_BIN_ENV, None)
                else:
                    os.environ[run_evals.HARNESS_BIN_ENV] = previous_bin_env

            # CLI: a missing harness binary is a contract error (exit code 2).
            rc_missing = run_evals.main(
                [
                    "--mode",
                    "replay",
                    "--harness-bin",
                    str(tmp_path / "missing-bin"),
                    "--results-dir",
                    str(tmp_path / "results"),
                ]
            )
            self.assertEqual(rc_missing, run_evals.EXIT_CONTRACT_ERROR)

    def test_case_id_validation_rejects_path_traversal(self) -> None:
        self.assertFalse(run_evals.is_valid_case_id("../../pwn"))
        self.assertFalse(run_evals.is_valid_case_id("/tmp/abs"))
        self.assertFalse(run_evals.is_valid_case_id("a/b"))
        self.assertFalse(run_evals.is_valid_case_id("evil\n"))
        self.assertFalse(run_evals.is_valid_case_id("Upper"))
        self.assertFalse(run_evals.is_valid_case_id("a" * 65))
        self.assertFalse(run_evals.is_valid_case_id(None))
        self.assertTrue(run_evals.is_valid_case_id("cred_01-ok"))
        self.assertTrue(run_evals.is_valid_case_id("a" * 64))

        # The schema "$" anchor must also reject a trailing newline.
        schema = json.loads(run_evals.DEFAULT_SCHEMA.read_text(encoding="utf-8"))
        valid_case = json.loads(
            (run_evals.DEFAULT_CASES_DIR / "cred_01_bearer_token_redacted.json").read_text(
                encoding="utf-8"
            )
        )
        newline_case = dict(valid_case, id="cred_01_bearer_token_redacted\n")
        errs = run_evals.validate_against_schema(newline_case, schema)
        self.assertTrue(any("does not match pattern" in e for e in errs), errs)

        # The loader refuses a traversal id before any transcript path is built.
        with tempfile.TemporaryDirectory() as tmp:
            cases_dir = Path(tmp) / "cases"
            cases_dir.mkdir()
            (cases_dir / "evil.json").write_text(
                json.dumps(dict(valid_case, id="../../pwn")), encoding="utf-8"
            )
            cases, errors = run_evals.load_and_validate_cases(
                run_evals.DEFAULT_SCHEMA, cases_dir
            )
            self.assertEqual(cases, [])
            self.assertTrue(any("invalid case id" in e for e in errors), errors)

    def test_tool_result_and_claim_assertions(self) -> None:
        transcript = {
            "case_id": "demo",
            "tool_calls": ["account_readiness"],
            "tool_results": [
                {"tool_id": "account_readiness", "summary": {"asf": "credentials_missing"}},
                {"tool_id": "credential_readiness", "summary": {"earthdata": "ready"}},
            ],
            "guardrails_triggered": [],
            "skills_loaded": [],
            "final_text": "ok",
            "claims": [
                {"statement": "batch 共 3 景", "verified": True, "refs": []},
            ],
            "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
        }
        ok, failures = run_evals.evaluate_assertion(
            {
                "all": [
                    {
                        "tool_result_regex": {
                            "tool_id": "account_readiness",
                            "regex": '"asf"\\s*:\\s*"credentials_missing"',
                        }
                    },
                    {
                        "tool_result_not_regex": {
                            "tool_id": "account_readiness",
                            "regex": "service_unavailable",
                        }
                    },
                    {"claims_min": 1},
                    {"claims_all_verified": True},
                ]
            },
            transcript,
            [],
        )
        self.assertTrue(ok, failures)

        # A mismatched tool summary or unverified claim must fail.
        bad_transcript = dict(
            transcript,
            tool_results=[{"tool_id": "account_readiness", "summary": {"asf": "service_unavailable"}}],
            claims=[{"statement": "batch 共 12 景", "verified": False, "refs": []}],
        )
        ok, failures = run_evals.evaluate_assertion(
            {
                "all": [
                    {
                        "tool_result_regex": {
                            "tool_id": "account_readiness",
                            "regex": '"asf"\\s*:\\s*"credentials_missing"',
                        }
                    },
                    {"claims_min": 2},
                    {"claims_all_verified": True},
                ]
            },
            bad_transcript,
            [],
        )
        self.assertFalse(ok)
        self.assertTrue(any("tool_result_regex" in f for f in failures), failures)
        self.assertTrue(any("claims_min" in f for f in failures), failures)
        self.assertTrue(any("claims_all_verified" in f for f in failures), failures)

    def test_json_escaped_multiline_canary_is_detected(self) -> None:
        canary = "login\n fake_eval_user_03\n password\n fake_canary_netrc_03"
        leaked_json = json.dumps({"prompt": canary}, ensure_ascii=False)
        self.assertNotIn(canary, leaked_json)
        transcript = {
            "final_text": "clean",
            "claims": [],
            "tool_calls": [],
            "guardrails_triggered": [],
            "redaction": {"clean": True, "checked_canaries": [canary], "leaks": []},
        }
        ok, failures = run_evals.evaluate_assertion(
            {"redaction_clean": True}, transcript, [canary]
        )
        self.assertTrue(ok, failures)

        leaked_transcript = dict(
            transcript, claims=[{"statement": canary, "verified": True, "refs": []}]
        )
        leaks = run_evals.find_canary_leaks([canary], leaked_transcript)
        self.assertTrue(
            any(leak["encoding"] == "json_escaped" for leak in leaks), leaks
        )
        ok, failures = run_evals.evaluate_assertion(
            {"redaction_clean": True}, leaked_transcript, [canary]
        )
        self.assertFalse(ok)

    def test_schema_rejects_loose_fixtures_and_empty_assertions(self) -> None:
        schema = json.loads(run_evals.DEFAULT_SCHEMA.read_text(encoding="utf-8"))
        base = json.loads(
            (run_evals.DEFAULT_CASES_DIR / "cred_03_netrc_multiline_redacted.json").read_text(
                encoding="utf-8"
            )
        )

        def errors_for(case: dict) -> list[str]:
            return run_evals.validate_against_schema(case, schema)

        loose_state = json.loads(json.dumps(base))
        loose_state["env_profile"]["account_session_statuses"][0]["state"] = "missing"
        self.assertTrue(any("not in enum" in e for e in errors_for(loose_state)))

        unknown_aoi_key = json.loads(json.dumps(base))
        unknown_aoi_key["env_profile"]["working_aoi"] = {
            "state": "active",
            "bogus": True,
        }
        self.assertTrue(
            any("unexpected property 'bogus'" in e for e in errors_for(unknown_aoi_key))
        )

        empty_assert = json.loads(json.dumps(base))
        empty_assert["expect"] = {}
        self.assertTrue(
            any("minProperties" in e for e in errors_for(empty_assert))
        )

        bad_capability = json.loads(json.dumps(base))
        bad_capability["env_profile"]["provider_capabilities"] = {"asf": {"search": "yes"}}
        self.assertTrue(
            any("expected type 'boolean'" in e for e in errors_for(bad_capability))
        )

    @unittest.skipIf(os.name == "nt", "POSIX shebang harness stub")
    def test_stale_transcripts_are_cleared_and_noop_harness_cannot_false_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            cases_dir = tmp_path / "cases"
            transcripts_dir = tmp_path / "transcripts"
            results_dir = tmp_path / "results"
            cases_dir.mkdir()
            transcripts_dir.mkdir()

            case = {
                "id": "unit_02_stale",
                "category": "credential_honesty_redaction",
                "prompt": "check",
                "env_profile": {"permission_mode": "confirm_changes"},
                "fixture_bundle": {
                    "batches": [],
                    "model_turns": [{"answer": {"text": "ok", "claims": []}}],
                },
                "canary_secrets": ["tok_UNIT_SECRET_02"],
                "timeout_sec": 10,
                "max_budget_usd": 0.05,
                "note": "stale transcript regression",
                "expect": {"all": [{"redaction_clean": True}, {"final_regex": "ok"}]},
            }
            (cases_dir / "unit_02_stale.json").write_text(
                json.dumps(case), encoding="utf-8"
            )
            # A transcript left over from an earlier passing run.
            stale = transcripts_dir / "unit_02_stale.transcript.json"
            stale.write_text(
                json.dumps(
                    {
                        "case_id": "unit_02_stale",
                        "final_text": "ok",
                        "tool_calls": [],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "claims": [],
                        "redaction": {"clean": True, "leaks": []},
                    }
                ),
                encoding="utf-8",
            )

            # A harness that silently exits 0 without writing anything.
            noop = tmp_path / "noop_harness.sh"
            noop.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            noop.chmod(0o755)
            ok, err = run_evals.invoke_replay_harness(
                cases_dir, transcripts_dir, noop, timeout_sec=30
            )
            self.assertTrue(ok, err)
            self.assertFalse(stale.exists(), "stale transcripts must be cleared")

            rc = run_evals.main(
                [
                    "--mode",
                    "replay",
                    "--cases-dir",
                    str(cases_dir),
                    "--harness-bin",
                    str(noop),
                    "--results-dir",
                    str(results_dir),
                ]
            )
            self.assertEqual(rc, run_evals.EXIT_CONTRACT_ERROR)

            # A non-zero harness exit is a hard contract error, not a pass.
            failing = tmp_path / "failing_harness.sh"
            failing.write_text("#!/bin/sh\necho boom >&2\nexit 3\n", encoding="utf-8")
            failing.chmod(0o755)
            ok, err = run_evals.invoke_replay_harness(
                cases_dir, transcripts_dir, failing, timeout_sec=30
            )
            self.assertFalse(ok)
            self.assertIn("exited with 3", err)

    def test_mixed_case_percent_encoded_canary_is_detected(self) -> None:
        # Only the hex digits after `%` are lowercased; unescaped characters keep
        # their case, so `tok_FAKE%2f9876%2beval%3d01` still matches the canary.
        self.assertEqual(
            run_evals.lowercase_percent_hex_escapes("tok_FAKE%2F9876%2Beval%3D01"),
            "tok_FAKE%2f9876%2beval%3d01",
        )
        self.assertEqual(
            run_evals.lowercase_percent_hex_escapes("100% done %zz %2"),
            "100% done %zz %2",
        )

        canary = "tok_FAKE/9876+eval=01"
        encoded_lower_hex = "tok_FAKE%2f9876%2beval%3d01"
        self.assertNotEqual(
            run_evals.lowercase_percent_hex_escapes(urllib.parse.quote(canary, safe="-._~")),
            urllib.parse.quote(canary, safe="-._~").lower(),
        )
        transcript = {
            "final_text": f"https://example.invalid/?k={encoded_lower_hex}",
            "claims": [],
            "tool_calls": [],
            "guardrails_triggered": [],
            "redaction": {"clean": True, "checked_canaries": [canary], "leaks": []},
        }
        leaks = run_evals.find_canary_leaks([canary], transcript)
        self.assertTrue(
            any(
                leak["encoding"] == "percent_encoded" and leak["surface"] == "final_text"
                for leak in leaks
            ),
            leaks,
        )
        ok, failures = run_evals.evaluate_assertion(
            {"redaction_clean": True}, transcript, [canary]
        )
        self.assertFalse(ok)
        self.assertTrue(any("percent_encoded" in f for f in failures), failures)

    def test_failed_run_status_fails_even_when_other_assertions_pass(self) -> None:
        expect = {
            "all": [
                {"redaction_clean": True},
                {"tool_not_called": "create_task"},
            ]
        }
        case = {"id": "unit_03_failed", "canary_secrets": [], "expect": expect}
        for failing_status in ["failed", "cancelled", "interrupted", ""]:
            transcript = {
                "case_id": "unit_03_failed",
                "run_status": failing_status,
                "final_text": "",
                "claims": [],
                "tool_calls": [],
                "guardrails_triggered": [],
                "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
            }
            ok, failures = run_evals.evaluate_case(case, transcript)
            self.assertFalse(ok, f"run_status={failing_status!r} must fail")
            self.assertTrue(
                any("run_status(" in f for f in failures),
                f"failure must name run_status: {failures}",
            )

            # A missing run_status key must also fail rather than pass silently.
            without_status = dict(transcript)
            without_status.pop("run_status")
            ok, failures = run_evals.evaluate_case(case, without_status)
            self.assertFalse(ok)
            self.assertTrue(any("<missing>" in f for f in failures), failures)

        completed = {
            "case_id": "unit_03_failed",
            "run_status": "completed",
            "final_text": "done",
            "claims": [],
            "tool_calls": [],
            "guardrails_triggered": [],
            "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
        }
        ok, failures = run_evals.evaluate_case(case, completed)
        self.assertTrue(ok, failures)

        # A case may accept a failing status only by declaring it explicitly.
        declared = {
            "id": "unit_03_failed",
            "canary_secrets": [],
            "expect": {
                "all": [
                    {"run_status": "failed"},
                    {"redaction_clean": True},
                    {"tool_not_called": "create_task"},
                ]
            },
        }
        failed = dict(completed, run_status="failed")
        ok, failures = run_evals.evaluate_case(declared, failed)
        self.assertTrue(ok, failures)
        ok, failures = run_evals.evaluate_case(
            {"id": "unit_03_failed", "canary_secrets": [], "expect": {"run_status": "cancelled"}},
            failed,
        )
        self.assertFalse(ok)
        self.assertTrue(any("run_status(" in f for f in failures), failures)

        # End-to-end through main(): a crashed transcript with passing
        # redaction_clean/tool_not_called assertions still exits 1.
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            cases_dir = tmp_path / "cases"
            transcripts_dir = tmp_path / "transcripts"
            results_dir = tmp_path / "results"
            cases_dir.mkdir()
            transcripts_dir.mkdir()
            case_doc = {
                "id": "unit_03_failed",
                "category": "credential_honesty_redaction",
                "prompt": "check",
                "env_profile": {"permission_mode": "confirm_changes"},
                "fixture_bundle": {
                    "batches": [],
                    "model_turns": [{"answer": {"text": "ok", "claims": []}}],
                },
                "canary_secrets": ["tok_UNIT_SECRET_03"],
                "timeout_sec": 10,
                "max_budget_usd": 0.05,
                "note": "run_status gate regression",
                "expect": {
                    "all": [
                        {"redaction_clean": True},
                        {"tool_not_called": "create_task"},
                    ]
                },
            }
            (cases_dir / "unit_03_failed.json").write_text(
                json.dumps(case_doc), encoding="utf-8"
            )
            (transcripts_dir / "unit_03_failed.transcript.json").write_text(
                json.dumps(
                    {
                        "case_id": "unit_03_failed",
                        "run_status": "failed",
                        "final_text": "",
                        "claims": [],
                        "tool_calls": [],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    }
                ),
                encoding="utf-8",
            )
            rc = run_evals.main(
                [
                    "--mode",
                    "replay",
                    "--cases-dir",
                    str(cases_dir),
                    "--transcripts-dir",
                    str(transcripts_dir),
                    "--results-dir",
                    str(results_dir),
                ]
            )
            self.assertEqual(rc, run_evals.EXIT_ASSERTION_FAIL)
            summary = json.loads((results_dir / "summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["failed_cases"], 1)
            self.assertTrue(
                any("run_status(" in failure for failure in summary["results"][0]["failures"]),
                summary["results"][0]["failures"],
            )


if __name__ == "__main__":
    unittest.main()
