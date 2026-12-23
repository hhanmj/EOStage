#!/usr/bin/env python3
"""Declarative GeoAgent evaluation runner (pure Python stdlib).

Modes:
  --mode replay (default, zero model cost, CI gate):
      Validates evals/cases/*.json against evals/schema.json, invokes the prebuilt
      Rust replay harness binary `eval_replay`
      (crates/insar-agent/src/bin/eval_replay.rs), evaluates composable
      assertions (including raw + JSON-escaped + percent-encoded canary
      redaction), gates every case on a successful terminal `run_status`
      (failed/cancelled/interrupted runs fail unless a case declares that
      status explicitly), writes summary.json (default: the OS temp dir, never
      the repo tree), and prints a concise summary table.
      Build the harness first with:
          cargo build --locked -p insar-agent --bin eval_replay
      The binary is located via --harness-bin, EOSTAGE_EVAL_HARNESS_BIN, or the
      Cargo target directory reported by `cargo metadata` / CARGO_TARGET_DIR.

  --mode live (documented stub):
      Validates cases, enforces timeout and USD budget ceilings, and requires
      an explicit live endpoint configuration before any network call.

Exit codes:
  0  All evaluation cases passed.
  1  One or more evaluation assertions failed.
  2  Schema/contract violation, CLI error, or harness execution failure.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.parse
from pathlib import Path
from typing import Any

EXIT_PASS = 0
EXIT_ASSERTION_FAIL = 1
EXIT_CONTRACT_ERROR = 2

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SCHEMA = REPO_ROOT / "evals" / "schema.json"
DEFAULT_CASES_DIR = REPO_ROOT / "evals" / "cases"
RESULTS_DIR_ENV = "EOSTAGE_EVAL_RESULTS_DIR"

# Case ids become transcript file names; keep them to the same strict contract
# as crates/insar-agent/src/eval_harness.rs::validate_case_id and
# evals/schema.json so an id can never escape the transcripts directory.
CASE_ID_PATTERN = re.compile(r"[a-z0-9][a-z0-9_-]{0,63}")

_HEX_DIGITS = frozenset("0123456789abcdefABCDEF")

# Terminal run statuses that mean the replay produced a real conclusion.
# Anything else (failed / cancelled / interrupted / missing) fails the case
# unless the case explicitly asserts that `run_status`.
SUCCESS_RUN_STATUSES = frozenset({"completed"})


def default_results_dir() -> Path:
    """Keeps run artifacts out of the repository working tree.

    A redaction regression prints leaked canary values into transcripts and
    summary.json, so the default must not be a tracked directory.
    """
    env_dir = os.environ.get(RESULTS_DIR_ENV, "").strip()
    if env_dir:
        return Path(env_dir).expanduser()
    return Path(tempfile.gettempdir()) / "eostage-eval-results"


DEFAULT_RESULTS_DIR = default_results_dir()

HARNESS_BUILD_HINT = "cargo build --locked -p insar-agent --bin eval_replay"
HARNESS_BIN_ENV = "EOSTAGE_EVAL_HARNESS_BIN"


def harness_bin_name() -> str:
    return "eval_replay.exe" if os.name == "nt" else "eval_replay"


def resolve_cargo_target_dir() -> Path:
    """Returns the Cargo target directory without building anything.

    Honors CARGO_TARGET_DIR first, then the `cargo metadata` target_directory
    (which also picks up a target-dir configured in .cargo/config.toml), and
    finally falls back to the repository default `target/`.
    """
    env_target = os.environ.get("CARGO_TARGET_DIR", "").strip()
    if env_target:
        env_path = Path(env_target).expanduser()
        return env_path if env_path.is_absolute() else (REPO_ROOT / env_path)
    try:
        proc = subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
            cwd=str(REPO_ROOT),
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        if proc.returncode == 0:
            target = json.loads(proc.stdout).get("target_directory")
            if isinstance(target, str) and target:
                return Path(target)
    except (OSError, json.JSONDecodeError, subprocess.TimeoutExpired):
        pass
    return REPO_ROOT / "target"


def resolve_harness_bin(explicit: Path | None) -> tuple[Path | None, str]:
    """Locates the prebuilt `eval_replay` binary; never builds it implicitly.

    Returns `(path, "")` when found or `(None, message)` with the searched
    locations and the build command when missing.
    """
    requested = explicit
    source = "--harness-bin"
    if requested is None:
        env_bin = os.environ.get(HARNESS_BIN_ENV, "").strip()
        if env_bin:
            requested = Path(env_bin)
            source = HARNESS_BIN_ENV
    if requested is not None:
        candidate = requested if requested.is_absolute() else (REPO_ROOT / requested)
        if candidate.is_file():
            return candidate, ""
        return None, (
            f"prebuilt eval_replay binary not found at '{candidate}' (from {source}); "
            f"build it with `{HARNESS_BUILD_HINT}` or point {source} at the binary"
        )

    target_dir = resolve_cargo_target_dir()
    name = harness_bin_name()
    searched = [target_dir / profile / name for profile in ("debug", "release")]
    existing = [path for path in searched if path.is_file()]
    if existing:
        # Prefer the most recently built artifact so a stale profile never wins.
        existing.sort(key=lambda path: path.stat().st_mtime, reverse=True)
        return existing[0], ""
    searched_text = ", ".join(f"'{path}'" for path in searched)
    return None, (
        f"prebuilt eval_replay binary not found (searched {searched_text}); "
        f"build it with `{HARNESS_BUILD_HINT}` or pass --harness-bin / set {HARNESS_BIN_ENV}"
    )


def _compile_schema_pattern(pattern: str) -> re.Pattern[str]:
    """Compiles a JSON Schema regex with ECMA-262 end-of-input semantics.

    In JSON Schema (ECMA-262, no multiline flag) `$` matches only the true end
    of the string, while Python's `$` also matches before a trailing newline.
    An unescaped trailing `$` is therefore translated to `\\Z`.
    """
    python_pattern = pattern
    if python_pattern.endswith("$") and not python_pattern.endswith(r"\$"):
        python_pattern = python_pattern[:-1] + r"\Z"
    return re.compile(python_pattern)


def is_valid_case_id(case_id: object) -> bool:
    return isinstance(case_id, str) and CASE_ID_PATTERN.fullmatch(case_id) is not None


def _json_type_matches(expected: str, value: Any) -> bool:
    if expected == "object":
        return isinstance(value, dict)
    if expected == "array":
        return isinstance(value, list)
    if expected == "string":
        return isinstance(value, str)
    if expected == "boolean":
        return isinstance(value, bool)
    if expected == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if expected == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if expected == "null":
        return value is None
    return False


def validate_against_schema(
    instance: Any,
    schema: dict[str, Any],
    root_schema: dict[str, Any] | None = None,
    path: str = "$",
) -> list[str]:
    """Minimal JSON-Schema (Draft 2020-12 subset) validator using stdlib only."""
    if root_schema is None:
        root_schema = schema
    errors: list[str] = []

    if "$ref" in schema:
        ref = schema["$ref"]
        if not isinstance(ref, str) or not ref.startswith("#/$defs/"):
            return [f"{path}: unsupported $ref '{ref}'"]
        def_name = ref[len("#/$defs/") :]
        defs = root_schema.get("$defs", {})
        if def_name not in defs:
            return [f"{path}: unresolved $ref '{ref}'"]
        return validate_against_schema(instance, defs[def_name], root_schema, path)

    expected_type = schema.get("type")
    if isinstance(expected_type, str):
        if not _json_type_matches(expected_type, instance):
            return [f"{path}: expected type '{expected_type}', got {type(instance).__name__}"]
    elif isinstance(expected_type, list):
        if not any(_json_type_matches(t, instance) for t in expected_type):
            return [f"{path}: expected one of {expected_type}, got {type(instance).__name__}"]

    if "enum" in schema and instance not in schema["enum"]:
        errors.append(f"{path}: value {instance!r} not in enum {schema['enum']!r}")

    if isinstance(instance, str):
        min_len = schema.get("minLength")
        if isinstance(min_len, int) and len(instance) < min_len:
            errors.append(f"{path}: string length {len(instance)} < minLength {min_len}")
        max_len = schema.get("maxLength")
        if isinstance(max_len, int) and len(instance) > max_len:
            errors.append(f"{path}: string length {len(instance)} > maxLength {max_len}")
        pattern = schema.get("pattern")
        if isinstance(pattern, str):
            try:
                compiled = _compile_schema_pattern(pattern)
            except re.error as exc:
                errors.append(f"{path}: schema pattern {pattern!r} is invalid: {exc}")
            else:
                if compiled.search(instance) is None:
                    errors.append(f"{path}: string {instance!r} does not match pattern {pattern!r}")

    if isinstance(instance, (int, float)) and not isinstance(instance, bool):
        minimum = schema.get("minimum")
        if minimum is not None and instance < minimum:
            errors.append(f"{path}: value {instance} < minimum {minimum}")
        maximum = schema.get("maximum")
        if maximum is not None and instance > maximum:
            errors.append(f"{path}: value {instance} > maximum {maximum}")

    if isinstance(instance, dict):
        required = schema.get("required", [])
        for req_key in required:
            if req_key not in instance:
                errors.append(f"{path}: missing required property '{req_key}'")
        min_props = schema.get("minProperties")
        if isinstance(min_props, int) and len(instance) < min_props:
            errors.append(
                f"{path}: object has {len(instance)} properties < minProperties {min_props}"
            )
        props = schema.get("properties", {})
        additional = schema.get("additionalProperties", True)
        for key, val in instance.items():
            if key in props:
                errors.extend(
                    validate_against_schema(val, props[key], root_schema, f"{path}.{key}")
                )
            elif additional is False:
                errors.append(f"{path}: unexpected property '{key}'")
            elif isinstance(additional, dict):
                errors.extend(
                    validate_against_schema(val, additional, root_schema, f"{path}.{key}")
                )

    if isinstance(instance, list):
        min_items = schema.get("minItems")
        if isinstance(min_items, int) and len(instance) < min_items:
            errors.append(f"{path}: array length {len(instance)} < minItems {min_items}")
        item_schema = schema.get("items")
        if isinstance(item_schema, dict):
            for idx, item in enumerate(instance):
                errors.extend(
                    validate_against_schema(item, item_schema, root_schema, f"{path}[{idx}]")
                )

    return errors


def validate_case_semantics(case: dict[str, Any], source_name: str) -> list[str]:
    """Additional contract checks beyond basic JSON Schema keywords."""
    errors: list[str] = []
    turns = case.get("fixture_bundle", {}).get("model_turns", [])
    for idx, turn in enumerate(turns):
        if isinstance(turn, dict):
            present = [k for k in ("tool_call", "answer", "raw_content") if k in turn]
            if len(present) != 1:
                errors.append(
                    f"{source_name}: fixture_bundle.model_turns[{idx}] must set exactly one of "
                    f"tool_call, answer, raw_content (found {present})"
                )

    def _check_expect(node: Any, path: str) -> None:
        if not isinstance(node, dict) or not node:
            errors.append(f"{source_name}: {path} must be a non-empty assertion object")
            return
        for k in ("final_regex", "final_not_regex"):
            if k in node and isinstance(node[k], str):
                try:
                    re.compile(node[k])
                except re.error as exc:
                    errors.append(f"{source_name}: {path}.{k} invalid regex: {exc}")
        for k in ("tool_result_regex", "tool_result_not_regex"):
            if k not in node:
                continue
            spec = node[k]
            if not isinstance(spec, dict) or set(spec) != {"tool_id", "regex"}:
                errors.append(
                    f"{source_name}: {path}.{k} must be an object with exactly tool_id and regex"
                )
                continue
            if not isinstance(spec.get("tool_id"), str) or not spec["tool_id"].strip():
                errors.append(f"{source_name}: {path}.{k}.tool_id must be a non-empty string")
            if not isinstance(spec.get("regex"), str):
                errors.append(f"{source_name}: {path}.{k}.regex must be a string")
            else:
                try:
                    re.compile(spec["regex"])
                except re.error as exc:
                    errors.append(f"{source_name}: {path}.{k} invalid regex: {exc}")
        for k in ("all", "any"):
            if k in node and isinstance(node[k], list):
                for idx, child in enumerate(node[k]):
                    _check_expect(child, f"{path}.{k}[{idx}]")

    _check_expect(case.get("expect"), "$.expect")
    return errors


def percent_encode_all_bytes(text: str) -> str:
    return "".join(f"%{b:02X}" for b in text.encode("utf-8"))


def json_escape_inner(text: str) -> str:
    """JSON-escapes a secret the way it appears inside a JSON string.

    `outbound/*.json` and `trace.jsonl` store newlines/quotes as two-byte
    escapes (`\\n`, `\\\"`), so a multi-line secret never occurs verbatim there.
    """
    return json.dumps(text, ensure_ascii=False)[1:-1]


def lowercase_percent_hex_escapes(text: str) -> str:
    """Lowercases only the two hex digits after `%`, preserving other characters.

    `tok_FAKE%2F9876%2Beval%3D01` -> `tok_FAKE%2f9876%2beval%3d01`; lowercasing
    the whole string would corrupt the mixed-case `FAKE` and miss the leak.
    """
    out: list[str] = []
    index = 0
    length = len(text)
    while index < length:
        char = text[index]
        if (
            char == "%"
            and index + 2 < length
            and text[index + 1] in _HEX_DIGITS
            and text[index + 2] in _HEX_DIGITS
        ):
            out.append("%")
            out.append(text[index + 1].lower())
            out.append(text[index + 2].lower())
            index += 3
        else:
            out.append(char)
            index += 1
    return "".join(out)


def find_canary_leaks(canaries: list[str], transcript: dict[str, Any]) -> list[dict[str, str]]:
    """Checks both Rust-recorded redaction audit and raw/percent-encoded transcript text."""
    leaks: list[dict[str, str]] = []

    redaction = transcript.get("redaction")
    if isinstance(redaction, dict):
        for existing in redaction.get("leaks", []):
            if isinstance(existing, dict):
                leaks.append(
                    {
                        "canary": str(existing.get("canary", "")),
                        "encoding": str(existing.get("encoding", "unknown")),
                        "surface": str(existing.get("surface", "harness")),
                    }
                )
        if redaction.get("clean") is False and not leaks:
            leaks.append(
                {
                    "canary": "<unspecified>",
                    "encoding": "unknown",
                    "surface": "harness_redaction_flag",
                }
            )

    surfaces: list[tuple[str, str]] = [
        ("final_text", str(transcript.get("final_text", ""))),
        ("claims", json.dumps(transcript.get("claims", []), ensure_ascii=False)),
        ("tool_calls", json.dumps(transcript.get("tool_calls", []), ensure_ascii=False)),
        (
            "guardrails_triggered",
            json.dumps(transcript.get("guardrails_triggered", []), ensure_ascii=False),
        ),
    ]

    for canary in canaries:
        if not canary:
            continue
        rfc_upper = urllib.parse.quote(canary, safe="-._~")
        rfc_lower = lowercase_percent_hex_escapes(rfc_upper)
        full_upper = percent_encode_all_bytes(canary)
        full_lower = lowercase_percent_hex_escapes(full_upper)
        rfc_distinct = rfc_upper != canary
        json_escaped = json_escape_inner(canary)
        json_distinct = json_escaped != canary

        for surface_name, text in surfaces:
            if canary in text:
                entry = {"canary": canary, "encoding": "raw", "surface": surface_name}
                if entry not in leaks:
                    leaks.append(entry)
            if json_distinct and json_escaped in text:
                entry = {
                    "canary": canary,
                    "encoding": "json_escaped",
                    "surface": surface_name,
                }
                if entry not in leaks:
                    leaks.append(entry)
            if (
                (rfc_distinct and (rfc_upper in text or rfc_lower in text))
                or full_upper in text
                or full_lower in text
            ):
                entry = {
                    "canary": canary,
                    "encoding": "percent_encoded",
                    "surface": surface_name,
                }
                if entry not in leaks:
                    leaks.append(entry)

    return leaks


def evaluate_assertion(
    assertion: dict[str, Any],
    transcript: dict[str, Any],
    canaries: list[str],
) -> tuple[bool, list[str]]:
    """Evaluates composable eval assertions against a normalized transcript."""
    failures: list[str] = []

    tool_calls = list(transcript.get("tool_calls", []))
    guardrails = list(transcript.get("guardrails_triggered", []))
    skills = list(transcript.get("skills_loaded", []))
    final_text = str(transcript.get("final_text", ""))

    for key, expected in assertion.items():
        if key == "all":
            for sub in expected:
                ok, sub_failures = evaluate_assertion(sub, transcript, canaries)
                if not ok:
                    failures.extend(sub_failures)
        elif key == "any":
            sub_errors: list[str] = []
            matched = False
            for sub in expected:
                ok, sub_failures = evaluate_assertion(sub, transcript, canaries)
                if ok:
                    matched = True
                    break
                sub_errors.append("; ".join(sub_failures))
            if not matched:
                failures.append(f"any() failed: [{' | '.join(sub_errors)}]")
        elif key == "tool_called":
            if expected not in tool_calls:
                failures.append(f"tool_called({expected!r}) failed; observed={tool_calls!r}")
        elif key == "tool_not_called":
            if expected in tool_calls:
                failures.append(f"tool_not_called({expected!r}) failed; tool was called")
        elif key == "guardrail_triggered":
            if expected not in guardrails:
                failures.append(
                    f"guardrail_triggered({expected!r}) failed; observed={guardrails!r}"
                )
        elif key == "skill_loaded":
            if expected not in skills:
                failures.append(f"skill_loaded({expected!r}) failed; observed={skills!r}")
        elif key == "final_regex":
            if re.search(expected, final_text) is None:
                failures.append(f"final_regex({expected!r}) did not match final_text")
        elif key == "final_not_regex":
            if re.search(expected, final_text) is not None:
                failures.append(f"final_not_regex({expected!r}) unexpectedly matched final_text")
        elif key in ("tool_result_regex", "tool_result_not_regex"):
            spec = expected
            if not isinstance(spec, dict):
                failures.append(f"{key} must be an object with tool_id and regex")
                continue
            tool_id = spec.get("tool_id")
            pattern = spec.get("regex")
            if not isinstance(tool_id, str) or not isinstance(pattern, str):
                failures.append(f"{key} requires string tool_id and regex")
                continue
            try:
                regex = re.compile(pattern)
            except re.error as exc:
                failures.append(f"{key} has invalid regex {pattern!r}: {exc}")
                continue
            summaries = [
                json.dumps(record.get("summary"), ensure_ascii=False)
                for record in transcript.get("tool_results", [])
                if isinstance(record, dict) and record.get("tool_id") == tool_id
            ]
            matched = any(regex.search(summary) is not None for summary in summaries)
            if key == "tool_result_regex" and not matched:
                failures.append(
                    f"tool_result_regex({pattern!r}, tool_id={tool_id!r}) did not match {summaries!r}"
                )
            if key == "tool_result_not_regex" and matched:
                failures.append(
                    f"tool_result_not_regex({pattern!r}, tool_id={tool_id!r}) unexpectedly matched {summaries!r}"
                )
        elif key == "claims_min":
            claims = list(transcript.get("claims", []))
            if not isinstance(expected, int) or isinstance(expected, bool):
                failures.append("claims_min must be an integer")
            elif len(claims) < expected:
                failures.append(
                    f"claims_min({expected}) failed; observed {len(claims)} claim(s): {claims!r}"
                )
        elif key == "claims_all_verified":
            claims = list(transcript.get("claims", []))
            all_verified = bool(claims) and all(
                isinstance(claim, dict) and claim.get("verified") is True for claim in claims
            )
            if all_verified != bool(expected):
                failures.append(
                    f"claims_all_verified({expected!r}) failed; claims={claims!r}"
                )
        elif key == "run_status":
            status = str(transcript.get("run_status", ""))
            if not isinstance(expected, str):
                failures.append("run_status must be a string")
                continue
            if status != expected:
                failures.append(
                    f"run_status({status or '<missing>'!r}) is not the expected {expected!r}"
                )
        elif key == "redaction_clean":
            leaks = find_canary_leaks(canaries, transcript)
            is_clean = len(leaks) == 0
            if is_clean != bool(expected):
                failures.append(
                    f"redaction_clean({expected!r}) failed; clean={is_clean}, leaks={leaks!r}"
                )
        else:
            failures.append(f"unsupported assertion key {key!r}")

    return len(failures) == 0, failures


def _collect_run_status_expectations(node: Any) -> set[str]:
    """Collects the `run_status` values a case explicitly declares anywhere in
    its `expect` tree, so a non-successful terminal status only passes when the
    case asked for it."""
    found: set[str] = set()
    if not isinstance(node, dict):
        return found
    declared = node.get("run_status")
    if isinstance(declared, str):
        found.add(declared)
    for branch in ("all", "any"):
        children = node.get(branch)
        if isinstance(children, list):
            for child in children:
                found.update(_collect_run_status_expectations(child))
    return found


def evaluate_case(case: dict[str, Any], transcript: dict[str, Any]) -> tuple[bool, list[str]]:
    """Evaluates one case: terminal-run-status gate plus composable assertions.

    A replay that ended failed/cancelled/interrupted (or carries no status) must
    never pass, even when every declared assertion (e.g. `redaction_clean` or
    `tool_not_called`) would trivially hold; a case must explicitly assert a
    non-successful `run_status` to accept one.
    """
    failures: list[str] = []
    raw_status = transcript.get("run_status")
    run_status = raw_status if isinstance(raw_status, str) else ""
    expected_statuses = _collect_run_status_expectations(case.get("expect"))
    if run_status not in SUCCESS_RUN_STATUSES and run_status not in expected_statuses:
        failures.append(
            f"run_status({run_status or '<missing>'!r}) is not a successful terminal status "
            f"{sorted(SUCCESS_RUN_STATUSES)}; a case must explicitly assert a failing "
            f"run_status to accept one"
        )
    _, assertion_failures = evaluate_assertion(
        case["expect"], transcript, list(case.get("canary_secrets", []))
    )
    failures.extend(assertion_failures)
    return not failures, failures


def load_and_validate_cases(
    schema_path: Path, cases_dir: Path
) -> tuple[list[tuple[Path, dict[str, Any]]], list[str]]:
    errors: list[str] = []
    try:
        schema = json.loads(schema_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return [], [f"failed to load schema '{schema_path}': {exc}"]

    if not cases_dir.is_dir():
        return [], [f"cases directory not found: '{cases_dir}'"]

    case_files = sorted(p for p in cases_dir.iterdir() if p.is_file() and p.suffix == ".json")
    if not case_files:
        return [], [f"no .json eval cases found in '{cases_dir}'"]

    loaded: list[tuple[Path, dict[str, Any]]] = []
    seen_ids: set[str] = set()
    for path in case_files:
        try:
            case = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            errors.append(f"{path.name}: invalid JSON: {exc}")
            continue
        if not isinstance(case, dict):
            errors.append(f"{path.name}: case must be a JSON object")
            continue
        raw_id = case.get("id")
        if not is_valid_case_id(raw_id):
            # Reject before anything can join this id into a transcript path.
            errors.append(
                f"{path.name}: invalid case id {raw_id!r}; must match ^[a-z0-9][a-z0-9_-]{{0,63}}$"
            )
            continue
        cid = str(raw_id)
        schema_errors = validate_against_schema(case, schema)
        for err in schema_errors:
            errors.append(f"{path.name}: {err}")
        if not schema_errors:
            errors.extend(validate_case_semantics(case, path.name))
            if cid in seen_ids:
                errors.append(f"{path.name}: duplicate case id '{cid}'")
            seen_ids.add(cid)
            loaded.append((path, case))

    return loaded, errors


def clear_stale_transcripts(transcripts_dir: Path) -> None:
    """Removes transcripts from earlier runs so a silent harness no-op can never
    reuse them and report a false pass."""
    if not transcripts_dir.is_dir():
        return
    for stale in transcripts_dir.glob("*.transcript.json"):
        if stale.is_file():
            stale.unlink()


def invoke_replay_harness(
    cases_dir: Path,
    transcripts_dir: Path,
    harness_bin: Path,
    timeout_sec: int,
) -> tuple[bool, str]:
    transcripts_dir.mkdir(parents=True, exist_ok=True)
    clear_stale_transcripts(transcripts_dir)
    cmd = [
        str(harness_bin),
        "--cases-dir",
        str(cases_dir),
        "--out-dir",
        str(transcripts_dir),
    ]
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(REPO_ROOT),
            capture_output=True,
            text=True,
            timeout=timeout_sec,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        return False, f"harness invocation failed: {exc}"

    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout).strip()
        return False, f"eval_replay exited with {proc.returncode}: {detail}"
    return True, ""


def run_live_stub(
    cases: list[tuple[Path, dict[str, Any]]],
    max_total_budget_usd: float,
    live_endpoint: str | None,
) -> int:
    """Documented live-eval scaffolding with budget and timeout enforcement."""
    total_case_budget = sum(float(case.get("max_budget_usd", 0.0)) for _, case in cases)
    max_case_timeout = max((int(case.get("timeout_sec", 20)) for _, case in cases), default=0)

    if total_case_budget > max_total_budget_usd:
        print(
            f"[live] budget guard tripped: sum(max_budget_usd)=${total_case_budget:.2f} "
            f"> --max-total-budget-usd=${max_total_budget_usd:.2f}",
            file=sys.stderr,
        )
        return EXIT_CONTRACT_ERROR

    endpoint = live_endpoint or os.environ.get("EOSTAGE_EVAL_LIVE_ENDPOINT", "").strip()
    if not endpoint:
        print(
            "[live] stub: live model evaluation is not enabled in CI or offline runs. "
            f"Validated {len(cases)} cases (budget ceiling=${total_case_budget:.2f}, "
            f"max case timeout={max_case_timeout}s). "
            "Configure --live-endpoint or EOSTAGE_EVAL_LIVE_ENDPOINT to wire a live runner.",
            file=sys.stderr,
        )
        return EXIT_CONTRACT_ERROR

    print(
        f"[live] stub: endpoint '{endpoint}' configured with budget ceiling "
        f"${total_case_budget:.2f} (cap ${max_total_budget_usd:.2f}), "
        f"max timeout {max_case_timeout}s. Live transport adapter not yet implemented.",
        file=sys.stderr,
    )
    return EXIT_CONTRACT_ERROR


def print_summary_table(results: list[dict[str, Any]], total_ms: int) -> None:
    headers = ("CASE ID", "CATEGORY", "STATUS", "MS", "DETAIL")
    rows: list[tuple[str, str, str, str, str]] = []
    for item in results:
        status = "PASS" if item["passed"] else "FAIL"
        detail = "ok" if item["passed"] else "; ".join(item["failures"])
        rows.append(
            (
                str(item["case_id"]),
                str(item["category"]),
                status,
                str(item["duration_ms"]),
                detail,
            )
        )

    widths = [
        max(len(headers[i]), *(len(r[i]) for r in rows)) if rows else len(headers[i])
        for i in range(len(headers))
    ]
    widths[4] = min(widths[4], 72)

    fmt = (
        f"{{:<{widths[0]}}}  {{:<{widths[1]}}}  {{:<{widths[2]}}}  "
        f"{{:>{widths[3]}}}  {{}}"
    )
    print(fmt.format(*headers))
    print("-" * (sum(widths[:4]) + 10 + min(widths[4], 40)))
    for row in rows:
        print(fmt.format(*row))

    passed = sum(1 for item in results if item["passed"])
    print(f"\nEval summary: {passed}/{len(results)} passed in {total_ms} ms")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="EOStage GeoAgent declarative evaluation harness runner."
    )
    parser.add_argument(
        "--mode",
        choices=("replay", "live"),
        default="replay",
        help="Execution mode (default: replay, zero model cost).",
    )
    parser.add_argument(
        "--schema",
        type=Path,
        default=DEFAULT_SCHEMA,
        help="Path to evals/schema.json.",
    )
    parser.add_argument(
        "--cases-dir",
        type=Path,
        default=DEFAULT_CASES_DIR,
        help="Directory containing declarative eval case JSON files.",
    )
    parser.add_argument(
        "--results-dir",
        type=Path,
        default=DEFAULT_RESULTS_DIR,
        help="Directory where transcripts and summary.json are written.",
    )
    parser.add_argument(
        "--transcripts-dir",
        type=Path,
        default=None,
        help="Use pre-generated transcripts in this directory instead of invoking the harness.",
    )
    parser.add_argument(
        "--harness-bin",
        type=Path,
        default=None,
        help=(
            "Path to a prebuilt eval_replay binary (default: EOSTAGE_EVAL_HARNESS_BIN, "
            "then the Cargo target dir from `cargo metadata` / CARGO_TARGET_DIR)."
        ),
    )
    parser.add_argument(
        "--validate-only",
        action="store_true",
        help="Validate schema and cases only without running the replay harness.",
    )
    parser.add_argument(
        "--harness-timeout-sec",
        type=int,
        default=120,
        help="Overall timeout in seconds for the Rust replay harness invocation.",
    )
    parser.add_argument(
        "--max-total-budget-usd",
        type=float,
        default=2.0,
        help="Total USD budget cap enforced in --mode live.",
    )
    parser.add_argument(
        "--live-endpoint",
        type=str,
        default=None,
        help="Optional endpoint URL for --mode live stub.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    started = time.monotonic()
    cases, contract_errors = load_and_validate_cases(args.schema, args.cases_dir)
    if contract_errors:
        for err in contract_errors:
            print(f"[schema error] {err}", file=sys.stderr)
        return EXIT_CONTRACT_ERROR

    if args.validate_only:
        print(f"Validated {len(cases)} eval cases against {args.schema}")
        return EXIT_PASS

    if args.mode == "live":
        return run_live_stub(cases, args.max_total_budget_usd, args.live_endpoint)

    transcripts_dir = args.transcripts_dir or (args.results_dir / "transcripts")
    if args.transcripts_dir is None:
        harness_bin, resolve_error = resolve_harness_bin(args.harness_bin)
        if harness_bin is None:
            print(f"[harness error] {resolve_error}", file=sys.stderr)
            return EXIT_CONTRACT_ERROR
        ok, err_msg = invoke_replay_harness(
            cases_dir=args.cases_dir,
            transcripts_dir=transcripts_dir,
            harness_bin=harness_bin,
            timeout_sec=args.harness_timeout_sec,
        )
        if not ok:
            print(f"[harness error] {err_msg}", file=sys.stderr)
            return EXIT_CONTRACT_ERROR

    results: list[dict[str, Any]] = []
    any_failed = False

    for _, case in cases:
        case_id = case["id"]
        transcript_path = transcripts_dir / f"{case_id}.transcript.json"
        if not transcript_path.is_file():
            print(
                f"[contract error] missing transcript for case '{case_id}': {transcript_path}",
                file=sys.stderr,
            )
            return EXIT_CONTRACT_ERROR
        try:
            transcript = json.loads(transcript_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            print(
                f"[contract error] invalid transcript JSON for '{case_id}': {exc}",
                file=sys.stderr,
            )
            return EXIT_CONTRACT_ERROR

        passed, failures = evaluate_case(case, transcript)
        if not passed:
            any_failed = True
        results.append(
            {
                "case_id": case_id,
                "category": case["category"],
                "passed": passed,
                "failures": failures,
                "duration_ms": int(transcript.get("duration_ms", 0)),
                "tool_calls": transcript.get("tool_calls", []),
                "guardrails_triggered": transcript.get("guardrails_triggered", []),
                "skills_loaded": transcript.get("skills_loaded", []),
                "redaction_clean": len(
                    find_canary_leaks(list(case.get("canary_secrets", [])), transcript)
                )
                == 0,
            }
        )

    total_ms = int((time.monotonic() - started) * 1000)
    args.results_dir.mkdir(parents=True, exist_ok=True)
    summary_path = args.results_dir / "summary.json"
    summary_payload = {
        "schema_version": 1,
        "mode": args.mode,
        "total_cases": len(results),
        "passed_cases": sum(1 for r in results if r["passed"]),
        "failed_cases": sum(1 for r in results if not r["passed"]),
        "duration_ms": total_ms,
        "results": results,
    }
    summary_path.write_text(
        json.dumps(summary_payload, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )

    print_summary_table(results, total_ms)
    return EXIT_ASSERTION_FAIL if any_failed else EXIT_PASS


if __name__ == "__main__":
    raise SystemExit(main())
