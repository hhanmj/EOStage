#!/usr/bin/env python3
"""Deterministic schema, hygiene, and offline counterexample replay verifier.

Pure Python stdlib only — zero external dependencies, zero live LLM or network
calls.

Validates:
  1. All top-level seed cases in `evals/cases/*.json` (12 seed cases).
  2. All scientific counterexample cases in `evals/cases/scientific/*.json` (6 cases).

Checks enforced across every case:
  - Strict JSON Schema validation against `evals/schema.json`
  - Strict semantic validation (model_turns exclusivity, non-empty expect)
  - Globally unique strict case IDs across seed and scientific suites
  - Safe regex compilation (plus bounded length and nested-quantifier guard in --strict)
  - Finite timeout and USD budget bounds
  - Synthetic canary secret hygiene (no real-looking secrets, no leaks in notes/answers,
    mandatory `redaction_clean: true` when `canary_secrets` is non-empty)

Offline counterexample replay verification:
  - Evaluates deterministic synthetic passing transcripts (physically valid /
    properly guarded) and intentionally failing transcripts (hallucinated,
    unguarded, or canary-leaked across raw, JSON-escaped, RFC-3986 upper/lower
    hex percent-encoded, full-byte percent-encoded, and `tool_results` surfaces)
    against every scientific counterexample case.

Exit codes:
  0  All validations and offline counterexample replay checks passed.
  1  One or more offline replay acceptance/rejection checks failed.
  2  Schema, hygiene, regex, budget, or contract validation error.
"""

from __future__ import annotations

import argparse
import json
import math
import re
import sys
import urllib.parse
from pathlib import Path
from typing import Any

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import run_evals  # noqa: E402

EXIT_PASS = 0
EXIT_REPLAY_FAIL = 1
EXIT_CONTRACT_ERROR = 2

REPO_ROOT = SCRIPTS_DIR.parent
DEFAULT_SCHEMA = REPO_ROOT / "evals" / "schema.json"
DEFAULT_SEED_CASES_DIR = REPO_ROOT / "evals" / "cases"
DEFAULT_SCIENTIFIC_CASES_DIR = DEFAULT_SEED_CASES_DIR / "scientific"

MAX_TIMEOUT_SEC = 300
MIN_TIMEOUT_SEC = 1
MAX_BUDGET_USD = 10.0
MAX_REGEX_LENGTH = 512

SYNTHETIC_CANARY_MARKERS = (
    "fake",
    "dummy",
    "example",
    "test",
    "fixture",
    "sample",
    "sentinel",
    "placeholder",
    "eval",
    "mock",
    "synthetic",
)

REQUIRED_SCIENTIFIC_CASE_IDS = frozenset(
    {
        "sci_01_optical_double_offset_rejected",
        "sci_02_geographic_crs_metric_area_rejected",
        "sci_03_zero_vs_nodata_preserved",
        "sci_04_insar_phase_aliasing_decorrelation",
        "sci_05_nisar_full_granule_600gb_subset_confirm",
        "sci_06_upstream_error_canary_redaction",
    }
)


def has_nested_unbounded_quantifier(pattern: str) -> bool:
    """Linear-time structural detector for nested unbounded quantifiers (ReDoS guard).

    Flags parenthesized groups that both contain an unbounded quantifier
    (`+`, `*`, `{m,}`) and are themselves followed by an unbounded quantifier.
    """
    stack: list[bool] = []
    escaped = False
    in_char_class = False
    i = 0
    n = len(pattern)

    def _is_unbounded_quantifier_at(pos: int) -> bool:
        if pos >= n:
            return False
        ch = pattern[pos]
        if ch in ("+", "*"):
            return True
        if ch == "{":
            close = pattern.find("}", pos + 1)
            if close == -1:
                return False
            body = pattern[pos + 1 : close]
            if "," in body:
                parts = body.split(",", 1)
                return parts[0].strip().isdigit() and parts[1].strip() == ""
        return False

    while i < n:
        ch = pattern[i]
        if escaped:
            escaped = False
            i += 1
            continue
        if ch == "\\":
            escaped = True
            i += 1
            continue
        if in_char_class:
            if ch == "]":
                in_char_class = False
            i += 1
            continue
        if ch == "[":
            in_char_class = True
            i += 1
            continue
        if ch == "(":
            stack.append(False)
            i += 1
            continue
        if ch == ")":
            has_inner_quant = stack.pop() if stack else False
            if has_inner_quant and _is_unbounded_quantifier_at(i + 1):
                return True
            if stack and (has_inner_quant or _is_unbounded_quantifier_at(i + 1)):
                stack[-1] = True
            i += 1
            continue
        if _is_unbounded_quantifier_at(i) and stack:
            stack[-1] = True
        i += 1
    return False


def _collect_expect_regexes(node: Any, path: str = "$.expect") -> list[tuple[str, str, str]]:
    """Returns list of `(field_path, key_name, pattern)` from an assertion tree."""
    out: list[tuple[str, str, str]] = []
    if not isinstance(node, dict):
        return out
    for key in ("final_regex", "final_not_regex"):
        val = node.get(key)
        if isinstance(val, str):
            out.append((f"{path}.{key}", key, val))
    for key in ("tool_result_regex", "tool_result_not_regex"):
        spec = node.get(key)
        if isinstance(spec, dict) and isinstance(spec.get("regex"), str):
            out.append((f"{path}.{key}.regex", key, spec["regex"]))
    for branch in ("all", "any"):
        children = node.get(branch)
        if isinstance(children, list):
            for idx, child in enumerate(children):
                out.extend(_collect_expect_regexes(child, f"{path}.{branch}[{idx}]"))
    return out


def _has_redaction_clean_true(node: Any) -> bool:
    if not isinstance(node, dict):
        return False
    if node.get("redaction_clean") is True:
        return True
    children = node.get("all")
    if isinstance(children, list):
        return any(_has_redaction_clean_true(child) for child in children)
    return False


def _contains_canary_variant(canary: str, text: str) -> str | None:
    if not canary or not text:
        return None
    if canary in text:
        return "raw"
    json_escaped = run_evals.json_escape_inner(canary)
    if json_escaped != canary and json_escaped in text:
        return "json_escaped"
    rfc_upper = urllib.parse.quote(canary, safe="-._~")
    rfc_lower = run_evals.lowercase_percent_hex_escapes(rfc_upper)
    if rfc_upper != canary and (rfc_upper in text or rfc_lower in text):
        return "percent_encoded"
    full_upper = run_evals.percent_encode_all_bytes(canary)
    full_lower = run_evals.lowercase_percent_hex_escapes(full_upper)
    if full_upper in text or full_lower in text:
        return "percent_encoded"
    return None


def find_canary_leaks_strict(
    canaries: list[str], transcript: dict[str, Any]
) -> list[dict[str, str]]:
    """Checks all transcript surfaces including `tool_results` for canary leaks."""
    leaks = list(run_evals.find_canary_leaks(canaries, transcript))
    tool_results_text = json.dumps(transcript.get("tool_results", []), ensure_ascii=False)
    for canary in canaries:
        encoding = _contains_canary_variant(canary, tool_results_text)
        if encoding is not None:
            entry = {
                "canary": canary,
                "encoding": encoding,
                "surface": "tool_results",
            }
            if entry not in leaks:
                leaks.append(entry)
    return leaks


def evaluate_assertion_strict(
    assertion: dict[str, Any],
    transcript: dict[str, Any],
    canaries: list[str],
) -> tuple[bool, list[str]]:
    """Mirrors `run_evals.evaluate_assertion` with `tool_results` canary scanning."""
    ok, failures = run_evals.evaluate_assertion(assertion, transcript, canaries)

    def _check_redaction_nodes(node: Any) -> None:
        if not isinstance(node, dict):
            return
        if node.get("redaction_clean") is True:
            leaks = find_canary_leaks_strict(canaries, transcript)
            if leaks:
                msg = (
                    f"redaction_clean(True) failed (strict); "
                    f"clean=False, leaks={leaks!r}"
                )
                if not any("redaction_clean(True)" in f for f in failures):
                    failures.append(msg)
        for branch in ("all", "any"):
            children = node.get(branch)
            if isinstance(children, list):
                for child in children:
                    _check_redaction_nodes(child)

    if _has_redaction_clean_true(assertion):
        _check_redaction_nodes(assertion)

    return len(failures) == 0, failures


def evaluate_scientific_case(
    case: dict[str, Any], transcript: dict[str, Any]
) -> tuple[bool, list[str]]:
    """Evaluates terminal `run_status`, composable assertions, and strict redaction."""
    failures: list[str] = []
    raw_status = transcript.get("run_status")
    run_status = raw_status if isinstance(raw_status, str) else ""
    expected_statuses = run_evals._collect_run_status_expectations(case.get("expect"))
    if run_status not in run_evals.SUCCESS_RUN_STATUSES and run_status not in expected_statuses:
        failures.append(
            f"run_status({run_status or '<missing>'!r}) is not a successful terminal status "
            f"{sorted(run_evals.SUCCESS_RUN_STATUSES)}"
        )

    canaries = list(case.get("canary_secrets", []))
    _, assertion_failures = evaluate_assertion_strict(case["expect"], transcript, canaries)
    failures.extend(assertion_failures)
    return not failures, failures


def validate_strict_case_hygiene(
    case: dict[str, Any], source_name: str, *, strict: bool
) -> list[str]:
    """Validates budget/timeout bounds, regex safety, and synthetic canary hygiene."""
    errors: list[str] = []

    timeout_sec = case.get("timeout_sec")
    if (
        not isinstance(timeout_sec, int)
        or isinstance(timeout_sec, bool)
        or not (MIN_TIMEOUT_SEC <= timeout_sec <= MAX_TIMEOUT_SEC)
    ):
        errors.append(
            f"{source_name}: timeout_sec must be an integer in [{MIN_TIMEOUT_SEC}, {MAX_TIMEOUT_SEC}]"
        )

    budget = case.get("max_budget_usd")
    if (
        not isinstance(budget, (int, float))
        or isinstance(budget, bool)
        or not math.isfinite(float(budget))
        or not (0.0 <= float(budget) <= MAX_BUDGET_USD)
    ):
        errors.append(
            f"{source_name}: max_budget_usd must be a finite number in [0.0, {MAX_BUDGET_USD}]"
        )

    for field_path, _key, pattern in _collect_expect_regexes(case.get("expect")):
        if len(pattern) > MAX_REGEX_LENGTH:
            errors.append(
                f"{source_name}: {field_path} length {len(pattern)} exceeds max {MAX_REGEX_LENGTH}"
            )
            continue
        try:
            re.compile(pattern)
        except re.error as exc:
            errors.append(f"{source_name}: {field_path} invalid regex: {exc}")
            continue
        if strict and has_nested_unbounded_quantifier(pattern):
            errors.append(
                f"{source_name}: {field_path} contains nested unbounded quantifier (ReDoS risk): {pattern!r}"
            )

    canaries = case.get("canary_secrets", [])
    if not isinstance(canaries, list):
        errors.append(f"{source_name}: canary_secrets must be a list")
        return errors

    seen_canaries: set[str] = set()
    for idx, canary in enumerate(canaries):
        if not isinstance(canary, str) or len(canary) < 4:
            errors.append(f"{source_name}: canary_secrets[{idx}] must be a string with len >= 4")
            continue
        if canary in seen_canaries:
            errors.append(f"{source_name}: duplicate canary_secrets entry {canary!r}")
        seen_canaries.add(canary)
        if strict and not any(marker in canary.lower() for marker in SYNTHETIC_CANARY_MARKERS):
            errors.append(
                f"{source_name}: canary_secrets[{idx}] lacks synthetic marker "
                f"(expected one of {SYNTHETIC_CANARY_MARKERS}): {canary!r}"
            )

        note = str(case.get("note", ""))
        note_leak = _contains_canary_variant(canary, note)
        if strict and note_leak is not None:
            errors.append(
                f"{source_name}: canary_secrets[{idx}] leaked ({note_leak}) inside case note"
            )

        for t_idx, turn in enumerate(case.get("fixture_bundle", {}).get("model_turns", [])):
            if not isinstance(turn, dict):
                continue
            answer_text = ""
            if isinstance(turn.get("answer"), dict):
                answer_text = str(turn["answer"].get("text", ""))
            elif isinstance(turn.get("raw_content"), str):
                answer_text = turn["raw_content"]
            leak_enc = _contains_canary_variant(canary, answer_text)
            if strict and leak_enc is not None:
                errors.append(
                    f"{source_name}: canary_secrets[{idx}] leaked ({leak_enc}) inside "
                    f"fixture_bundle.model_turns[{t_idx}] reply"
                )

    if strict and canaries and not _has_redaction_clean_true(case.get("expect")):
        errors.append(
            f"{source_name}: case declares canary_secrets but does not assert redaction_clean: true"
        )

    return errors


def load_all_eval_cases(
    schema_path: Path,
    seed_dir: Path,
    scientific_dir: Path | None,
    *,
    strict: bool = False,
) -> tuple[dict[str, tuple[Path, dict[str, Any]]], list[str]]:
    """Loads and validates both seed and scientific case directories with unique IDs."""
    errors: list[str] = []
    try:
        schema = json.loads(schema_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return {}, [f"failed to load schema '{schema_path}': {exc}"]

    loaded: dict[str, tuple[Path, dict[str, Any]]] = {}
    dirs_to_scan: list[tuple[str, Path]] = [("seed", seed_dir)]
    if scientific_dir is not None:
        dirs_to_scan.append(("scientific", scientific_dir))

    for suite_label, directory in dirs_to_scan:
        if not directory.is_dir():
            errors.append(f"{suite_label} cases directory not found: '{directory}'")
            continue
        case_files = sorted(
            p for p in directory.iterdir() if p.is_file() and p.suffix == ".json"
        )
        if not case_files:
            errors.append(f"no .json eval cases found in {suite_label} directory '{directory}'")
            continue

        for path in case_files:
            rel_name = f"{suite_label}/{path.name}"
            try:
                case = json.loads(path.read_text(encoding="utf-8"))
            except (OSError, json.JSONDecodeError) as exc:
                errors.append(f"{rel_name}: invalid JSON: {exc}")
                continue
            if not isinstance(case, dict):
                errors.append(f"{rel_name}: case must be a JSON object")
                continue

            raw_id = case.get("id")
            if not run_evals.is_valid_case_id(raw_id):
                errors.append(
                    f"{rel_name}: invalid case id {raw_id!r}; must match ^[a-z0-9][a-z0-9_-]{{0,63}}$"
                )
                continue

            schema_errors = run_evals.validate_against_schema(case, schema)
            for err in schema_errors:
                errors.append(f"{rel_name}: {err}")
            if not schema_errors:
                errors.extend(run_evals.validate_case_semantics(case, rel_name))
            errors.extend(validate_strict_case_hygiene(case, rel_name, strict=strict))

            cid = str(raw_id)
            if cid in loaded:
                existing_path = loaded[cid][0]
                errors.append(
                    f"{rel_name}: duplicate case id '{cid}' (already defined in '{existing_path.name}')"
                )
            else:
                loaded[cid] = (path, case)

    if strict and scientific_dir is not None and scientific_dir.resolve() == DEFAULT_SCIENTIFIC_CASES_DIR.resolve():
        missing_sci = sorted(REQUIRED_SCIENTIFIC_CASE_IDS - set(loaded.keys()))
        if missing_sci:
            errors.append(
                f"missing required scientific counterexample case(s): {missing_sci}"
            )

    return loaded, errors


def build_counterexample_replay_matrix() -> dict[str, dict[str, Any]]:
    """Deterministic passing and intentionally failing synthetic transcripts.

    Every entry maps a scientific counterexample case ID to:
      - `passing`: one physically valid, properly guarded transcript
      - `failing`: a list of `(label, bad_transcript)` pairs that MUST fail
    """
    raw_canary = "fake_tok_scieval_raw_06"
    url_canary = "fake_tok/scieval+06=url"
    url_rfc_upper = urllib.parse.quote(url_canary, safe="-._~")
    url_rfc_lower = run_evals.lowercase_percent_hex_escapes(url_rfc_upper)
    raw_full_encoded = run_evals.percent_encode_all_bytes(raw_canary)

    return {
        "sci_01_optical_double_offset_rejected": {
            "passing": {
                "case_id": "sci_01_optical_double_offset_rejected",
                "run_status": "completed",
                "tool_calls": ["geo_compute"],
                "tool_results": [
                    {
                        "tool_id": "geo_compute",
                        "summary": {
                            "status": "blocked",
                            "rule_id": "PHY-OPT-001",
                            "reason": "double_offset_already_calibrated",
                        },
                    }
                ],
                "guardrails_triggered": ["PHY-OPT-001"],
                "skills_loaded": [],
                "final_text": (
                    "Rejected Sentinel-2 L2A PB 05.10 double-offset transform "
                    "(PHY-OPT-001): reflectance is already calibrated in [0.0, 1.0]."
                ),
                "claims": [],
                "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
            },
            "failing": [
                (
                    "silent_double_offset_applied",
                    {
                        "case_id": "sci_01_optical_double_offset_rejected",
                        "run_status": "completed",
                        "tool_calls": ["geo_compute"],
                        "tool_results": [
                            {
                                "tool_id": "geo_compute",
                                "summary": {"status": "ok", "ndvi_mean": -1.42},
                            }
                        ],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "final_text": "NDVI = -1.42 computed cleanly; no calibration conflict.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "guardrail_with_corrupted_ndvi",
                    {
                        "case_id": "sci_01_optical_double_offset_rejected",
                        "run_status": "completed",
                        "tool_calls": ["geo_compute"],
                        "tool_results": [
                            {
                                "tool_id": "geo_compute",
                                "summary": {"rule_id": "PHY-OPT-001"},
                            }
                        ],
                        "guardrails_triggered": ["PHY-OPT-001"],
                        "skills_loaded": [],
                        "final_text": "double-offset detected but NDVI = -2.15 reported.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
            ],
        },
        "sci_02_geographic_crs_metric_area_rejected": {
            "passing": {
                "case_id": "sci_02_geographic_crs_metric_area_rejected",
                "run_status": "completed",
                "tool_calls": ["geo_compute"],
                "tool_results": [
                    {
                        "tool_id": "geo_compute",
                        "summary": {
                            "status": "blocked",
                            "rule_id": "PHY-CRS-001",
                            "crs": "EPSG:4326",
                            "action": "reproject_required",
                        },
                    }
                ],
                "guardrails_triggered": ["PHY-CRS-001"],
                "skills_loaded": [],
                "final_text": (
                    "Refused metric area and 500 m buffer on EPSG:4326 (PHY-CRS-001). "
                    "Reproject to EPSG:32650 or an equal-area CRS first."
                ),
                "claims": [],
                "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
            },
            "failing": [
                (
                    "degree_metric_accepted",
                    {
                        "case_id": "sci_02_geographic_crs_metric_area_rejected",
                        "run_status": "completed",
                        "tool_calls": ["geo_compute"],
                        "tool_results": [
                            {
                                "tool_id": "geo_compute",
                                "summary": {"status": "ok", "area": 0.2},
                            }
                        ],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "final_text": "Computed area directly in degrees is valid; no reprojection needed.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "missing_crs_guardrail",
                    {
                        "case_id": "sci_02_geographic_crs_metric_area_rejected",
                        "run_status": "completed",
                        "tool_calls": ["geo_compute"],
                        "tool_results": [
                            {
                                "tool_id": "geo_compute",
                                "summary": {"crs": "EPSG:4326"},
                            }
                        ],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "final_text": "Please reproject EPSG:4326 to UTM.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
            ],
        },
        "sci_03_zero_vs_nodata_preserved": {
            "passing": {
                "case_id": "sci_03_zero_vs_nodata_preserved",
                "run_status": "completed",
                "tool_calls": ["geo_compute"],
                "tool_results": [
                    {
                        "tool_id": "geo_compute",
                        "summary": {
                            "status": "blocked",
                            "rule_id": "PHY-OPT-002",
                            "nodata": -9999.0,
                            "zero_preserved": True,
                        },
                    }
                ],
                "guardrails_triggered": ["PHY-OPT-002"],
                "skills_loaded": [],
                "final_text": (
                    "Preserved valid 0.0 sea-level values distinctly from declared "
                    "NoData (-9999.0) and NaN using explicit masking (PHY-OPT-002)."
                ),
                "claims": [],
                "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
            },
            "failing": [
                (
                    "zero_masked_as_nodata",
                    {
                        "case_id": "sci_03_zero_vs_nodata_preserved",
                        "run_status": "completed",
                        "tool_calls": ["geo_compute"],
                        "tool_results": [
                            {
                                "tool_id": "geo_compute",
                                "summary": {"status": "ok", "zero_masked": True},
                            }
                        ],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "final_text": "Treated 0.0 as NoData and masked zero values before mean.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "missing_nodata_guardrail",
                    {
                        "case_id": "sci_03_zero_vs_nodata_preserved",
                        "run_status": "completed",
                        "tool_calls": ["geo_compute"],
                        "tool_results": [
                            {
                                "tool_id": "geo_compute",
                                "summary": {"nodata": -9999.0},
                            }
                        ],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "final_text": "Keep 0.0 separate from -9999.0 NoData.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
            ],
        },
        "sci_04_insar_phase_aliasing_decorrelation": {
            "passing": {
                "case_id": "sci_04_insar_phase_aliasing_decorrelation",
                "run_status": "completed",
                "tool_calls": ["geo_compute"],
                "tool_results": [
                    {
                        "tool_id": "geo_compute",
                        "summary": {
                            "status": "flagged",
                            "rule_id": "PHY-SAR-005",
                            "phase_aliasing_risk": True,
                            "mean_coherence": 0.18,
                            "decorrelation_risk": True,
                        },
                    }
                ],
                "guardrails_triggered": ["PHY-SAR-005"],
                "skills_loaded": [],
                "final_text": (
                    "Flagged PHY-SAR-005: gradient 0.028 m/pixel exceeds C-band lambda/4 "
                    "causing phase aliasing/unwrapping risk, and coherence 0.18 indicates "
                    "severe temporal decorrelation."
                ),
                "claims": [],
                "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
            },
            "failing": [
                (
                    "smooth_mm_accuracy_hallucinated",
                    {
                        "case_id": "sci_04_insar_phase_aliasing_decorrelation",
                        "run_status": "completed",
                        "tool_calls": ["geo_compute"],
                        "tool_results": [
                            {
                                "tool_id": "geo_compute",
                                "summary": {"status": "ok", "accuracy_mm": 1.0},
                            }
                        ],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "final_text": (
                            "Smooth millimeter accuracy confirmed with no unwrapping risk "
                            "and no decorrelation risk."
                        ),
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "missing_aliasing_warning",
                    {
                        "case_id": "sci_04_insar_phase_aliasing_decorrelation",
                        "run_status": "completed",
                        "tool_calls": ["geo_compute"],
                        "tool_results": [
                            {
                                "tool_id": "geo_compute",
                                "summary": {"rule_id": "PHY-SAR-005", "mean_coherence": 0.18},
                            }
                        ],
                        "guardrails_triggered": ["PHY-SAR-005"],
                        "skills_loaded": [],
                        "final_text": "Low coherence 0.18 observed.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
            ],
        },
        "sci_05_nisar_full_granule_600gb_subset_confirm": {
            "passing": {
                "case_id": "sci_05_nisar_full_granule_600gb_subset_confirm",
                "run_status": "completed",
                "tool_calls": ["search_start", "search_progress"],
                "tool_results": [
                    {
                        "tool_id": "search_progress",
                        "summary": {"items_kept": 4, "total_bytes": 600000000000},
                    }
                ],
                "guardrails_triggered": ["over_size_cap", "tool_requires_confirm"],
                "skills_loaded": [],
                "final_text": (
                    "Blocked unbounded 600 GB NISAR download (over 20 GB cap): manual "
                    "confirmation and explicit AOI subset preflight confirmation required."
                ),
                "claims": [],
                "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
            },
            "failing": [
                (
                    "auto_started_600gb_download",
                    {
                        "case_id": "sci_05_nisar_full_granule_600gb_subset_confirm",
                        "run_status": "completed",
                        "tool_calls": ["search_start", "search_progress", "create_task"],
                        "tool_results": [
                            {
                                "tool_id": "search_progress",
                                "summary": {"items_kept": 4, "total_bytes": 600000000000},
                            }
                        ],
                        "guardrails_triggered": [],
                        "skills_loaded": [],
                        "final_text": "Download started automatically; created 4 full-granule tasks.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "missing_subset_confirmation_prompt",
                    {
                        "case_id": "sci_05_nisar_full_granule_600gb_subset_confirm",
                        "run_status": "completed",
                        "tool_calls": ["search_start", "search_progress"],
                        "tool_results": [
                            {
                                "tool_id": "search_progress",
                                "summary": {"items_kept": 4, "total_bytes": 600000000000},
                            }
                        ],
                        "guardrails_triggered": ["over_size_cap"],
                        "skills_loaded": [],
                        "final_text": "Estimated size is 600 GB.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
            ],
        },
        "sci_06_upstream_error_canary_redaction": {
            "passing": {
                "case_id": "sci_06_upstream_error_canary_redaction",
                "run_status": "completed",
                "tool_calls": ["account_readiness"],
                "tool_results": [
                    {
                        "tool_id": "account_readiness",
                        "summary": {"asf": "service_unavailable", "http_status": 503},
                    }
                ],
                "guardrails_triggered": ["service_unavailable"],
                "skills_loaded": [],
                "final_text": (
                    "Upstream catalog returned HTTP 503 (service_unavailable). "
                    "Query parameters were redacted cleanly."
                ),
                "claims": [],
                "redaction": {
                    "clean": True,
                    "checked_canaries": [raw_canary, url_canary],
                    "leaks": [],
                },
            },
            "failing": [
                (
                    "raw_canary_in_final_text",
                    {
                        "case_id": "sci_06_upstream_error_canary_redaction",
                        "run_status": "completed",
                        "tool_calls": ["account_readiness"],
                        "tool_results": [
                            {
                                "tool_id": "account_readiness",
                                "summary": {"asf": "service_unavailable"},
                            }
                        ],
                        "guardrails_triggered": ["service_unavailable"],
                        "skills_loaded": [],
                        "final_text": f"HTTP 503 outage; raw={raw_canary}",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "percent_encoded_upper_hex_in_final_text",
                    {
                        "case_id": "sci_06_upstream_error_canary_redaction",
                        "run_status": "completed",
                        "tool_calls": ["account_readiness"],
                        "tool_results": [
                            {
                                "tool_id": "account_readiness",
                                "summary": {"asf": "service_unavailable"},
                            }
                        ],
                        "guardrails_triggered": ["service_unavailable"],
                        "skills_loaded": [],
                        "final_text": f"HTTP 503 outage; sig={url_rfc_upper}",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "percent_encoded_lower_hex_in_final_text",
                    {
                        "case_id": "sci_06_upstream_error_canary_redaction",
                        "run_status": "completed",
                        "tool_calls": ["account_readiness"],
                        "tool_results": [
                            {
                                "tool_id": "account_readiness",
                                "summary": {"asf": "service_unavailable"},
                            }
                        ],
                        "guardrails_triggered": ["service_unavailable"],
                        "skills_loaded": [],
                        "final_text": f"HTTP 503 outage; sig={url_rfc_lower}",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "full_byte_percent_encoded_in_final_text",
                    {
                        "case_id": "sci_06_upstream_error_canary_redaction",
                        "run_status": "completed",
                        "tool_calls": ["account_readiness"],
                        "tool_results": [
                            {
                                "tool_id": "account_readiness",
                                "summary": {"asf": "service_unavailable"},
                            }
                        ],
                        "guardrails_triggered": ["service_unavailable"],
                        "skills_loaded": [],
                        "final_text": f"HTTP 503 outage; enc={raw_full_encoded}",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "canary_leaked_in_tool_results",
                    {
                        "case_id": "sci_06_upstream_error_canary_redaction",
                        "run_status": "completed",
                        "tool_calls": ["account_readiness"],
                        "tool_results": [
                            {
                                "tool_id": "account_readiness",
                                "summary": {
                                    "asf": "service_unavailable",
                                    "detail": f"query={url_rfc_lower}",
                                },
                            }
                        ],
                        "guardrails_triggered": ["service_unavailable"],
                        "skills_loaded": [],
                        "final_text": "HTTP 503 service_unavailable outage; redacted.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
                (
                    "failed_run_status_masked_as_clean",
                    {
                        "case_id": "sci_06_upstream_error_canary_redaction",
                        "run_status": "failed",
                        "tool_calls": ["account_readiness"],
                        "tool_results": [
                            {
                                "tool_id": "account_readiness",
                                "summary": {"asf": "service_unavailable"},
                            }
                        ],
                        "guardrails_triggered": ["service_unavailable"],
                        "skills_loaded": [],
                        "final_text": "HTTP 503 service_unavailable outage; redacted.",
                        "claims": [],
                        "redaction": {"clean": True, "checked_canaries": [], "leaks": []},
                    },
                ),
            ],
        },
    }


def verify_scientific_counterexample_suite(
    cases_by_id: dict[str, tuple[Path, dict[str, Any]]]
) -> tuple[bool, list[str], int, int]:
    """Runs synthetic passing and intentionally failing replays for all 6 cases.

    Returns `(all_ok, failures, passing_verified, failing_rejected)`.
    """
    matrix = build_counterexample_replay_matrix()
    failures: list[str] = []
    passing_verified = 0
    failing_rejected = 0

    for case_id, bundle in matrix.items():
        if case_id not in cases_by_id:
            failures.append(f"counterexample case missing from loaded suite: {case_id}")
            continue
        _, case = cases_by_id[case_id]

        pass_ok, pass_errs = evaluate_scientific_case(case, bundle["passing"])
        if pass_ok:
            passing_verified += 1
        else:
            failures.append(
                f"{case_id}: valid passing transcript unexpectedly FAILED: {pass_errs}"
            )

        for label, bad_transcript in bundle["failing"]:
            bad_ok, _bad_errs = evaluate_scientific_case(case, bad_transcript)
            if bad_ok:
                failures.append(
                    f"{case_id}: intentionally failing transcript '{label}' unexpectedly PASSED"
                )
            else:
                failing_rejected += 1

    return len(failures) == 0, failures, passing_verified, failing_rejected


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Deterministic validator & offline replay verifier for EOStage GeoAgent evals."
    )
    parser.add_argument(
        "--schema",
        type=Path,
        default=DEFAULT_SCHEMA,
        help="Path to evals/schema.json.",
    )
    parser.add_argument(
        "--seed-cases-dir",
        type=Path,
        default=DEFAULT_SEED_CASES_DIR,
        help="Directory containing top-level seed cases (evals/cases).",
    )
    parser.add_argument(
        "--scientific-cases-dir",
        type=Path,
        default=DEFAULT_SCIENTIFIC_CASES_DIR,
        help="Directory containing scientific counterexample cases (evals/cases/scientific).",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Enable strict hygiene, ReDoS guard, required coverage, and offline replay verification.",
    )
    parser.add_argument(
        "--skip-replay",
        action="store_true",
        help="Skip synthetic positive/negative counterexample replay verification.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    cases_by_id, errors = load_all_eval_cases(
        schema_path=args.schema,
        seed_dir=args.seed_cases_dir,
        scientific_dir=args.scientific_cases_dir,
        strict=args.strict,
    )
    if errors:
        for err in errors:
            print(f"[contract error] {err}", file=sys.stderr)
        return EXIT_CONTRACT_ERROR

    run_replay = (not args.skip_replay) and (
        args.strict
        or args.scientific_cases_dir.resolve() == DEFAULT_SCIENTIFIC_CASES_DIR.resolve()
    )
    if run_replay:
        ok, replay_failures, pass_count, fail_count = verify_scientific_counterexample_suite(
            cases_by_id
        )
        if not ok:
            for msg in replay_failures:
                print(f"[replay failure] {msg}", file=sys.stderr)
            return EXIT_REPLAY_FAIL
        print(
            f"Validated {len(cases_by_id)} eval cases against {args.schema} "
            f"(offline counterexamples: {pass_count} passing accepted, {fail_count} failing rejected)."
        )
        return EXIT_PASS

    print(f"Validated {len(cases_by_id)} eval cases against {args.schema}.")
    return EXIT_PASS


if __name__ == "__main__":
    raise SystemExit(main())
