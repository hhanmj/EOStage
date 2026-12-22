#!/usr/bin/env python3
"""EOStage provider endpoint health registry validator and live liveness checker.

Uses only the Python standard library and never reads credential environment
variables. Exit codes:
  0: pass (optional-tier failures in --live mode are reported as warnings)
  1: core-tier failure in --live mode
  2: schema/registry contract violation or invalid CLI usage
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
import json
from pathlib import Path
import re
import sys
import time
from typing import Any
import urllib.error
import urllib.parse
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_REGISTRY_PATH = ROOT / "contracts" / "v3" / "provider-endpoints.v1.json"
DEFAULT_SCHEMA_PATH = ROOT / "contracts" / "v3" / "provider-endpoints.schema.json"

SCHEMA_VERSION = 1
REGISTRY_ID = "eostage.provider-endpoints.v1"
ID_RE = re.compile(r"^[a-z][a-z0-9_-]*$")
ALLOWED_TIERS = frozenset({"core", "optional"})
ALLOWED_METHODS = frozenset({"GET", "HEAD"})
REQUIRED_TOP_KEYS = frozenset({"schema_version", "registry_id", "endpoints"})
REQUIRED_ENDPOINT_KEYS = frozenset(
    {
        "id",
        "name",
        "provider",
        "tier",
        "url",
        "method",
        "expected_status",
        "timeout_seconds",
        "auth",
        "source_ref",
    }
)
ALLOWED_ENDPOINT_KEYS = REQUIRED_ENDPOINT_KEYS | frozenset({"notes"})

MIN_TIMEOUT_SECONDS = 1.0
MAX_TIMEOUT_SECONDS = 60.0
MIN_RETRIES = 0
MAX_RETRIES = 5
MAX_WORKERS_LIMIT = 32
LOOPBACK_HOSTS = frozenset({"127.0.0.1", "localhost", "::1"})
USER_AGENT = "EOStage-Endpoint-Health/1.0"


@dataclass(frozen=True)
class ProbeResult:
    id: str
    name: str
    provider: str
    tier: str
    url: str
    method: str
    expected_status: list[int]
    status_code: int | None
    ok: bool
    severity: str
    attempts: int
    latency_ms: int
    error: str | None


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _is_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def _validate_url(url: Any, *, allow_loopback_http: bool = False) -> list[str]:
    errors: list[str] = []
    if not isinstance(url, str) or not (10 <= len(url) <= 512):
        return ["url must be a string between 10 and 512 characters"]
    if any(ch.isspace() or ord(ch) < 32 for ch in url):
        errors.append("url must not contain whitespace or control characters")
        return errors
    parsed = urllib.parse.urlsplit(url)
    if parsed.username is not None or parsed.password is not None:
        errors.append("url must not contain embedded userinfo credentials")
    if not parsed.hostname:
        errors.append("url must include a valid hostname")
    if parsed.scheme == "https":
        return errors
    if (
        allow_loopback_http
        and parsed.scheme == "http"
        and parsed.hostname in LOOPBACK_HOSTS
    ):
        return errors
    errors.append(f"url must use https scheme (got {parsed.scheme!r})")
    return errors


def validate_schema_document(schema_path: Path) -> list[str]:
    errors: list[str] = []
    try:
        raw = schema_path.read_text(encoding="utf-8")
        data = json.loads(raw)
    except OSError as exc:
        return [f"schema file unreadable ({schema_path}): {exc}"]
    except json.JSONDecodeError as exc:
        return [f"schema file is not valid JSON ({schema_path}): {exc}"]

    if not isinstance(data, dict):
        return ["schema root must be a JSON object"]
    if "$schema" not in data or not isinstance(data["$schema"], str):
        errors.append("schema must declare a string '$schema'")
    if data.get("type") != "object":
        errors.append("schema root 'type' must be 'object'")
    defs = data.get("$defs")
    if not isinstance(defs, dict) or "endpoint" not in defs:
        errors.append("schema must define '$defs.endpoint'")
    return errors


def validate_registry_data(
    data: Any, *, allow_loopback_http: bool = False
) -> list[str]:
    errors: list[str] = []
    if not isinstance(data, dict):
        return ["registry root must be a JSON object"]

    keys = set(data.keys())
    missing_top = sorted(REQUIRED_TOP_KEYS - keys)
    extra_top = sorted(keys - REQUIRED_TOP_KEYS)
    if missing_top:
        errors.append(f"missing top-level fields: {', '.join(missing_top)}")
    if extra_top:
        errors.append(f"unexpected top-level fields: {', '.join(extra_top)}")

    if not _is_int(data.get("schema_version")) or data.get("schema_version") != SCHEMA_VERSION:
        errors.append(f"schema_version must be {SCHEMA_VERSION}")
    if data.get("registry_id") != REGISTRY_ID:
        errors.append(f"registry_id must be {REGISTRY_ID!r}")

    endpoints = data.get("endpoints")
    if not isinstance(endpoints, list) or len(endpoints) == 0:
        errors.append("endpoints must be a non-empty array")
        return errors

    seen_ids: set[str] = set()
    for idx, entry in enumerate(endpoints):
        prefix = f"endpoints[{idx}]"
        if not isinstance(entry, dict):
            errors.append(f"{prefix}: must be an object")
            continue

        entry_keys = set(entry.keys())
        missing = sorted(REQUIRED_ENDPOINT_KEYS - entry_keys)
        extra = sorted(entry_keys - ALLOWED_ENDPOINT_KEYS)
        if missing:
            errors.append(f"{prefix}: missing required fields: {', '.join(missing)}")
        if extra:
            errors.append(f"{prefix}: unexpected fields: {', '.join(extra)}")

        ep_id = entry.get("id")
        if (
            not isinstance(ep_id, str)
            or not (2 <= len(ep_id) <= 64)
            or not ID_RE.match(ep_id)
        ):
            errors.append(f"{prefix}.id: must match ^[a-z][a-z0-9_-]*$ (2..64 chars)")
        else:
            if ep_id in seen_ids:
                errors.append(f"{prefix}.id: duplicate endpoint id {ep_id!r}")
            seen_ids.add(ep_id)
            prefix = f"endpoints[{idx}]({ep_id})"

        for field, max_len in (("name", 120), ("provider", 64), ("source_ref", 200)):
            val = entry.get(field)
            if not isinstance(val, str) or not (1 <= len(val.strip()) <= max_len):
                errors.append(f"{prefix}.{field}: must be a non-empty string (<= {max_len} chars)")

        if "notes" in entry:
            notes = entry["notes"]
            if not isinstance(notes, str) or not (1 <= len(notes.strip()) <= 300):
                errors.append(f"{prefix}.notes: must be a non-empty string (<= 300 chars)")

        tier = entry.get("tier")
        if tier not in ALLOWED_TIERS:
            errors.append(f"{prefix}.tier: must be one of {sorted(ALLOWED_TIERS)}")

        method = entry.get("method")
        if method not in ALLOWED_METHODS:
            errors.append(f"{prefix}.method: must be one of {sorted(ALLOWED_METHODS)}")

        auth = entry.get("auth")
        if auth != "none":
            errors.append(f"{prefix}.auth: must be 'none' (keyless endpoints only)")

        timeout = entry.get("timeout_seconds")
        if not _is_number(timeout) or not (MIN_TIMEOUT_SECONDS <= float(timeout) <= MAX_TIMEOUT_SECONDS):
            errors.append(
                f"{prefix}.timeout_seconds: must be a number in [{MIN_TIMEOUT_SECONDS}, {MAX_TIMEOUT_SECONDS}]"
            )

        expected = entry.get("expected_status")
        if not isinstance(expected, list) or not (1 <= len(expected) <= 10):
            errors.append(f"{prefix}.expected_status: must be an array of 1..10 HTTP status codes")
        else:
            if len(set(expected)) != len(expected):
                errors.append(f"{prefix}.expected_status: must not contain duplicate status codes")
            for code in expected:
                if not _is_int(code) or not (100 <= code <= 599):
                    errors.append(
                        f"{prefix}.expected_status: invalid HTTP status code {code!r}"
                    )

        for url_err in _validate_url(
            entry.get("url"), allow_loopback_http=allow_loopback_http
        ):
            errors.append(f"{prefix}.url: {url_err}")

    return errors


def load_and_validate_registry(
    registry_path: Path,
    schema_path: Path,
    *,
    allow_loopback_http: bool = False,
) -> tuple[dict[str, Any] | None, list[str]]:
    errors = validate_schema_document(schema_path)
    try:
        data = json.loads(registry_path.read_text(encoding="utf-8"))
    except OSError as exc:
        return None, errors + [f"registry file unreadable ({registry_path}): {exc}"]
    except json.JSONDecodeError as exc:
        return None, errors + [f"registry file is not valid JSON ({registry_path}): {exc}"]

    errors.extend(
        validate_registry_data(data, allow_loopback_http=allow_loopback_http)
    )
    if errors:
        return None, errors
    return data, []


def probe_endpoint(
    entry: dict[str, Any],
    *,
    retries: int = 2,
    retry_backoff_seconds: float = 0.5,
) -> ProbeResult:
    url: str = entry["url"]
    method: str = entry["method"]
    expected: list[int] = list(entry["expected_status"])
    timeout: float = float(entry["timeout_seconds"])
    tier: str = entry["tier"]
    max_attempts = retries + 1

    last_status: int | None = None
    last_error: str | None = None
    started = time.monotonic()

    for attempt in range(1, max_attempts + 1):
        req = urllib.request.Request(
            url,
            method=method,
            headers={
                "User-Agent": USER_AGENT,
                "Accept": "*/*",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                status = int(resp.status)
                # Read at most a small header/prefix without buffering large bodies.
                if method == "GET":
                    resp.read(1)
            last_status = status
            if status in expected:
                latency_ms = int((time.monotonic() - started) * 1000)
                return ProbeResult(
                    id=entry["id"],
                    name=entry["name"],
                    provider=entry["provider"],
                    tier=tier,
                    url=url,
                    method=method,
                    expected_status=expected,
                    status_code=status,
                    ok=True,
                    severity="ok",
                    attempts=attempt,
                    latency_ms=latency_ms,
                    error=None,
                )
            last_error = f"unexpected HTTP status {status} (expected {expected})"
        except urllib.error.HTTPError as exc:
            status = int(exc.code)
            last_status = status
            try:
                exc.close()
            except Exception:
                pass
            if status in expected:
                latency_ms = int((time.monotonic() - started) * 1000)
                return ProbeResult(
                    id=entry["id"],
                    name=entry["name"],
                    provider=entry["provider"],
                    tier=tier,
                    url=url,
                    method=method,
                    expected_status=expected,
                    status_code=status,
                    ok=True,
                    severity="ok",
                    attempts=attempt,
                    latency_ms=latency_ms,
                    error=None,
                )
            last_error = f"HTTP {status} (expected {expected})"
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            last_status = None
            reason = getattr(exc, "reason", exc)
            last_error = f"network error: {reason}"

        if attempt < max_attempts and retry_backoff_seconds > 0:
            time.sleep(retry_backoff_seconds * attempt)

    latency_ms = int((time.monotonic() - started) * 1000)
    severity = "fail" if tier == "core" else "warn"
    return ProbeResult(
        id=entry["id"],
        name=entry["name"],
        provider=entry["provider"],
        tier=tier,
        url=url,
        method=method,
        expected_status=expected,
        status_code=last_status,
        ok=False,
        severity=severity,
        attempts=max_attempts,
        latency_ms=latency_ms,
        error=last_error,
    )


def run_live_checks(
    registry: dict[str, Any],
    *,
    tier: str = "all",
    retries: int = 2,
    max_workers: int = 8,
    retry_backoff_seconds: float = 0.5,
) -> tuple[dict[str, Any], int]:
    endpoints = registry["endpoints"]
    if tier == "core":
        selected = [ep for ep in endpoints if ep["tier"] == "core"]
    else:
        selected = list(endpoints)

    worker_count = max(1, min(max_workers, len(selected) or 1, MAX_WORKERS_LIMIT))
    results_by_index: dict[int, ProbeResult] = {}

    with ThreadPoolExecutor(max_workers=worker_count) as executor:
        future_map = {
            executor.submit(
                probe_endpoint,
                ep,
                retries=retries,
                retry_backoff_seconds=retry_backoff_seconds,
            ): idx
            for idx, ep in enumerate(selected)
        }
        for future in as_completed(future_map):
            idx = future_map[future]
            results_by_index[idx] = future.result()

    ordered_results = [results_by_index[i] for i in range(len(selected))]
    core_failed = sum(1 for r in ordered_results if r.tier == "core" and not r.ok)
    optional_warned = sum(1 for r in ordered_results if r.tier == "optional" and not r.ok)
    passed = sum(1 for r in ordered_results if r.ok)
    exit_code = 1 if core_failed > 0 else 0

    report = {
        "schema_version": SCHEMA_VERSION,
        "registry_id": registry["registry_id"],
        "checked_at_utc": datetime.now(timezone.utc).isoformat().replace("+00:00", "Z"),
        "tier": tier,
        "retries": retries,
        "summary": {
            "total": len(ordered_results),
            "passed": passed,
            "core_failed": core_failed,
            "optional_warned": optional_warned,
            "exit_code": exit_code,
        },
        "results": [asdict(r) for r in ordered_results],
    }
    return report, exit_code


def render_markdown_summary(report: dict[str, Any]) -> str:
    summary = report["summary"]
    status_label = "PASS" if summary["exit_code"] == 0 else "FAIL"
    lines = [
        "# EOStage Provider Endpoint Health Report",
        "",
        f"- **Status**: `{status_label}` (exit code `{summary['exit_code']}`)",
        f"- **Checked at (UTC)**: `{report['checked_at_utc']}`",
        f"- **Tier**: `{report['tier']}` | **Retries**: `{report['retries']}`",
        f"- **Totals**: `{summary['passed']}/{summary['total']}` passed, "
        f"`{summary['core_failed']}` core failures, "
        f"`{summary['optional_warned']}` optional warnings",
        "",
        "| ID | Provider | Tier | Method | Status | Expected | Attempts | Latency (ms) | Result | Details |",
        "| --- | --- | --- | --- | --- | --- | ---: | ---: | --- | --- |",
    ]
    for item in report["results"]:
        status_text = str(item["status_code"]) if item["status_code"] is not None else "-"
        expected_text = ",".join(str(c) for c in item["expected_status"])
        result_badge = {
            "ok": "PASS",
            "warn": "WARN",
            "fail": "FAIL",
        }.get(item["severity"], item["severity"].upper())
        details = (item["error"] or "-").replace("|", "/").replace("\n", " ")
        lines.append(
            f"| `{item['id']}` | {item['provider']} | {item['tier']} | {item['method']} | "
            f"{status_text} | {expected_text} | {item['attempts']} | {item['latency_ms']} | "
            f"{result_badge} | {details} |"
        )
    lines.append("")
    return "\n".join(lines)


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Validate EOStage provider endpoint registry or run keyless live liveness probes."
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--offline-validate",
        action="store_true",
        help="Validate registry against schema rules with zero network calls.",
    )
    mode.add_argument(
        "--live",
        action="store_true",
        help="Run concurrent keyless liveness probes against registered endpoints.",
    )
    parser.add_argument(
        "--registry",
        type=Path,
        default=DEFAULT_REGISTRY_PATH,
        help="Path to provider-endpoints.v1.json.",
    )
    parser.add_argument(
        "--schema",
        type=Path,
        default=DEFAULT_SCHEMA_PATH,
        help="Path to provider-endpoints.schema.json.",
    )
    parser.add_argument(
        "--tier",
        choices=("core", "all"),
        default="all",
        help="Endpoint tier to probe in --live mode (default: all).",
    )
    parser.add_argument(
        "--retries",
        type=int,
        default=2,
        help=f"Bounded retry count per endpoint in --live mode ({MIN_RETRIES}..{MAX_RETRIES}, default: 2).",
    )
    parser.add_argument(
        "--max-workers",
        type=int,
        default=8,
        help=f"Max concurrent probes in --live mode (1..{MAX_WORKERS_LIMIT}, default: 8).",
    )
    parser.add_argument(
        "--retry-backoff-seconds",
        type=float,
        default=0.5,
        help="Linear retry backoff base in seconds (0..10, default: 0.5).",
    )
    parser.add_argument(
        "--json-report",
        type=Path,
        default=None,
        help="Optional output path for JSON probe report.",
    )
    parser.add_argument(
        "--markdown-summary",
        type=Path,
        default=None,
        help="Optional output path for Markdown summary table.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    if not (MIN_RETRIES <= args.retries <= MAX_RETRIES):
        print(
            f"ERROR: --retries must be between {MIN_RETRIES} and {MAX_RETRIES}",
            file=sys.stderr,
        )
        return 2
    if not (1 <= args.max_workers <= MAX_WORKERS_LIMIT):
        print(
            f"ERROR: --max-workers must be between 1 and {MAX_WORKERS_LIMIT}",
            file=sys.stderr,
        )
        return 2
    if not (0.0 <= args.retry_backoff_seconds <= 10.0):
        print(
            "ERROR: --retry-backoff-seconds must be between 0 and 10",
            file=sys.stderr,
        )
        return 2

    registry, errors = load_and_validate_registry(args.registry, args.schema)
    if errors or registry is None:
        for err in errors:
            print(f"CONTRACT ERROR: {err}", file=sys.stderr)
        return 2

    if args.offline_validate:
        core_count = sum(1 for ep in registry["endpoints"] if ep["tier"] == "core")
        opt_count = sum(1 for ep in registry["endpoints"] if ep["tier"] == "optional")
        print(
            f"Offline validation passed: {len(registry['endpoints'])} endpoints "
            f"(core={core_count}, optional={opt_count})."
        )
        return 0

    report, exit_code = run_live_checks(
        registry,
        tier=args.tier,
        retries=args.retries,
        max_workers=args.max_workers,
        retry_backoff_seconds=args.retry_backoff_seconds,
    )
    markdown = render_markdown_summary(report)

    if args.json_report is not None:
        args.json_report.parent.mkdir(parents=True, exist_ok=True)
        args.json_report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.markdown_summary is not None:
        args.markdown_summary.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_summary.write_text(markdown, encoding="utf-8")

    print(markdown)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
