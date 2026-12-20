#!/usr/bin/env python3
"""Zero-dependency provider endpoint contract validator and live health checker.

This script intentionally never reads any credential environment variables.
Exit codes:
  0 - Validation passed (or live checks passed, with optional-tier warnings only).
  1 - One or more core-tier endpoints failed live checks.
  2 - Registry file or schema contract validation error.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import dataclasses
import datetime as dt
import json
import pathlib
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_REGISTRY = REPO_ROOT / "contracts" / "v3" / "provider-endpoints.v1.json"
USER_AGENT = "EOStage/3 endpoint-health-check (+https://github.com/hhanmj/EOStage)"

ID_PATTERN = re.compile(r"^[a-z0-9][a-z0-9-]*$")
VALID_TIERS = {"core", "optional"}
VALID_METHODS = {"GET", "HEAD"}
ALLOWED_FIELDS = {
    "id",
    "provider",
    "tier",
    "method",
    "url",
    "expected_status",
    "expected_content_type_prefix",
    "timeout_sec",
    "source_anchor",
    "notes",
}
REQUIRED_FIELDS = {
    "id",
    "provider",
    "tier",
    "method",
    "url",
    "expected_status",
    "timeout_sec",
    "source_anchor",
}


@dataclasses.dataclass(frozen=True)
class ProbeResult:
    id: str
    provider: str
    tier: str
    method: str
    url: str
    ok: bool
    status_code: int | None
    content_type: str | None
    elapsed_ms: int
    attempts: int
    error: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return dataclasses.asdict(self)


def load_registry(path: pathlib.Path) -> dict[str, Any]:
    try:
        raw = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise ValueError(f"Unable to read registry {path}: {exc}") from exc
    try:
        data = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise ValueError(f"Invalid JSON in {path}: {exc}") from exc
    if not isinstance(data, dict):
        raise ValueError("Registry root must be a JSON object.")
    return data


def validate_registry(
    data: dict[str, Any],
    *,
    repo_root: pathlib.Path | None = REPO_ROOT,
    allow_http_loopback: bool = False,
) -> list[str]:
    """Validate registry structure and return a list of contract violations."""
    errors: list[str] = []

    if data.get("schema_version") != 1:
        errors.append("schema_version must equal 1.")
    if data.get("registry_id") != "eostage.provider-endpoints.v1":
        errors.append("registry_id must equal 'eostage.provider-endpoints.v1'.")

    extra_top = set(data.keys()) - {"schema_version", "registry_id", "endpoints"}
    if extra_top:
        errors.append(f"Unexpected top-level fields: {sorted(extra_top)}")

    endpoints = data.get("endpoints")
    if not isinstance(endpoints, list) or not endpoints:
        errors.append("endpoints must be a non-empty array.")
        return errors

    seen_ids: set[str] = set()
    for idx, entry in enumerate(endpoints):
        prefix = f"endpoints[{idx}]"
        if not isinstance(entry, dict):
            errors.append(f"{prefix}: entry must be an object.")
            continue

        missing = REQUIRED_FIELDS - set(entry.keys())
        if missing:
            errors.append(f"{prefix}: missing required fields {sorted(missing)}.")
        extra = set(entry.keys()) - ALLOWED_FIELDS
        if extra:
            errors.append(f"{prefix}: unexpected fields {sorted(extra)}.")

        entry_id = entry.get("id")
        if not isinstance(entry_id, str) or not ID_PATTERN.match(entry_id):
            errors.append(f"{prefix}: id must match ^[a-z0-9][a-z0-9-]*$.")
        elif entry_id in seen_ids:
            errors.append(f"{prefix}: duplicate id '{entry_id}'.")
        else:
            seen_ids.add(entry_id)

        provider = entry.get("provider")
        if not isinstance(provider, str) or not provider.strip():
            errors.append(f"{prefix}: provider must be a non-empty string.")

        tier = entry.get("tier")
        if tier not in VALID_TIERS:
            errors.append(f"{prefix}: tier must be one of {sorted(VALID_TIERS)}.")

        method = entry.get("method")
        if method not in VALID_METHODS:
            errors.append(f"{prefix}: method must be one of {sorted(VALID_METHODS)}.")

        url = entry.get("url")
        if not isinstance(url, str) or not url.strip():
            errors.append(f"{prefix}: url must be a non-empty string.")
        else:
            parsed = urllib.parse.urlparse(url)
            is_loopback_http = (
                allow_http_loopback
                and parsed.scheme == "http"
                and parsed.hostname in {"127.0.0.1", "localhost"}
            )
            if parsed.scheme != "https" and not is_loopback_http:
                errors.append(f"{prefix}: url must use https:// scheme.")
            if not parsed.netloc:
                errors.append(f"{prefix}: url must include a valid host.")
            if parsed.username or parsed.password:
                errors.append(f"{prefix}: url must never embed credentials.")

        expected_status = entry.get("expected_status")
        if (
            not isinstance(expected_status, list)
            or not expected_status
            or not all(
                isinstance(code, int) and not isinstance(code, bool) and 100 <= code <= 599
                for code in expected_status
            )
        ):
            errors.append(f"{prefix}: expected_status must be a non-empty list of HTTP status ints.")

        ct_prefix = entry.get("expected_content_type_prefix")
        if ct_prefix is not None and (not isinstance(ct_prefix, str) or not ct_prefix.strip()):
            errors.append(f"{prefix}: expected_content_type_prefix must be a non-empty string.")

        timeout_sec = entry.get("timeout_sec")
        if (
            not isinstance(timeout_sec, int)
            or isinstance(timeout_sec, bool)
            or not (1 <= timeout_sec <= 60)
        ):
            errors.append(f"{prefix}: timeout_sec must be an integer between 1 and 60.")

        source_anchor = entry.get("source_anchor")
        if not isinstance(source_anchor, str) or not source_anchor.strip():
            errors.append(f"{prefix}: source_anchor must be a non-empty string.")
        elif repo_root is not None:
            anchor_path = repo_root / source_anchor
            if not anchor_path.exists():
                errors.append(f"{prefix}: source_anchor '{source_anchor}' does not exist.")

        notes = entry.get("notes")
        if notes is not None and not isinstance(notes, str):
            errors.append(f"{prefix}: notes must be a string when present.")

    return errors


def _sanitize_error(message: str) -> str:
    compact = " ".join(message.split())
    return compact[:240]


def probe_endpoint(
    entry: dict[str, Any],
    *,
    retries: int = 2,
    backoff_sec: float = 0.5,
) -> ProbeResult:
    """Execute a single keyless HTTP probe with bounded retries."""
    url: str = entry["url"]
    method: str = entry["method"]
    expected_status: set[int] = set(entry["expected_status"])
    ct_prefix: str | None = entry.get("expected_content_type_prefix")
    timeout_sec: int = entry["timeout_sec"]

    last_status: int | None = None
    last_ct: str | None = None
    last_error: str | None = None
    total_attempts = max(1, retries + 1)
    start_total = time.monotonic()

    for attempt in range(1, total_attempts + 1):
        req = urllib.request.Request(
            url,
            method=method,
            headers={
                "User-Agent": USER_AGENT,
                "Accept": "*/*",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout_sec) as resp:
                status = int(resp.status)
                content_type = resp.headers.get("Content-Type")
        except urllib.error.HTTPError as exc:
            status = int(exc.code)
            content_type = exc.headers.get("Content-Type") if exc.headers else None
            exc.close()
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            last_status = None
            last_ct = None
            last_error = _sanitize_error(f"Network error: {exc}")
            if attempt < total_attempts:
                time.sleep(backoff_sec * attempt)
                continue
            elapsed_ms = int((time.monotonic() - start_total) * 1000)
            return ProbeResult(
                id=entry["id"],
                provider=entry["provider"],
                tier=entry["tier"],
                method=method,
                url=url,
                ok=False,
                status_code=last_status,
                content_type=last_ct,
                elapsed_ms=elapsed_ms,
                attempts=attempt,
                error=last_error,
            )

        last_status = status
        last_ct = content_type

        status_ok = status in expected_status
        ct_ok = True
        if status_ok and ct_prefix is not None:
            ct_ok = bool(content_type and content_type.lower().startswith(ct_prefix.lower()))

        if status_ok and ct_ok:
            elapsed_ms = int((time.monotonic() - start_total) * 1000)
            return ProbeResult(
                id=entry["id"],
                provider=entry["provider"],
                tier=entry["tier"],
                method=method,
                url=url,
                ok=True,
                status_code=status,
                content_type=content_type,
                elapsed_ms=elapsed_ms,
                attempts=attempt,
                error=None,
            )

        if not status_ok:
            last_error = f"Unexpected HTTP status {status} (expected {sorted(expected_status)})"
        else:
            last_error = (
                f"Content-Type mismatch: got '{content_type or ''}', "
                f"expected prefix '{ct_prefix}'"
            )

        # Retry on transient 5xx or 429 responses; fail fast on permanent mismatches.
        if attempt < total_attempts and (status >= 500 or status == 429):
            time.sleep(backoff_sec * attempt)
            continue
        break

    elapsed_ms = int((time.monotonic() - start_total) * 1000)
    return ProbeResult(
        id=entry["id"],
        provider=entry["provider"],
        tier=entry["tier"],
        method=method,
        url=url,
        ok=False,
        status_code=last_status,
        content_type=last_ct,
        elapsed_ms=elapsed_ms,
        attempts=attempt,
        error=last_error,
    )


def run_live_checks(
    data: dict[str, Any],
    *,
    tier: str = "all",
    retries: int = 2,
    backoff_sec: float = 0.5,
    max_workers: int = 6,
) -> tuple[dict[str, Any], int]:
    """Run concurrent live endpoint checks and return (report, exit_code)."""
    entries = [
        entry
        for entry in data["endpoints"]
        if tier == "all" or entry["tier"] == tier
    ]

    results_by_id: dict[str, ProbeResult] = {}
    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, max_workers)) as pool:
        future_map = {
            pool.submit(probe_endpoint, entry, retries=retries, backoff_sec=backoff_sec): entry["id"]
            for entry in entries
        }
        for future in concurrent.futures.as_completed(future_map):
            result = future.result()
            results_by_id[result.id] = result

    ordered_results = [results_by_id[entry["id"]] for entry in entries]
    core_failures = [r for r in ordered_results if r.tier == "core" and not r.ok]
    optional_failures = [r for r in ordered_results if r.tier == "optional" and not r.ok]

    report = {
        "checked_at_utc": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "registry_id": data["registry_id"],
        "tier_filter": tier,
        "summary": {
            "total": len(ordered_results),
            "passed": sum(1 for r in ordered_results if r.ok),
            "core_failures": len(core_failures),
            "optional_warnings": len(optional_failures),
        },
        "results": [r.to_dict() for r in ordered_results],
    }
    exit_code = 1 if core_failures else 0
    return report, exit_code


def render_markdown(report: dict[str, Any]) -> str:
    summary = report["summary"]
    lines = [
        "## EOStage Provider Endpoint Health Report",
        "",
        f"- **Checked at (UTC):** `{report['checked_at_utc']}`",
        f"- **Tier filter:** `{report['tier_filter']}`",
        (
            f"- **Summary:** {summary['passed']}/{summary['total']} passed, "
            f"{summary['core_failures']} core failure(s), "
            f"{summary['optional_warnings']} optional warning(s)"
        ),
        "",
        "| ID | Provider | Tier | Status | HTTP | Latency (ms) | Attempts | Detail |",
        "|---|---|---|---|---:|---:|---:|---|",
    ]
    for item in report["results"]:
        if item["ok"]:
            badge = "PASS"
        elif item["tier"] == "core":
            badge = "FAIL"
        else:
            badge = "WARN"
        http_code = str(item["status_code"]) if item["status_code"] is not None else "-"
        detail = item["error"] or "ok"
        lines.append(
            f"| `{item['id']}` | `{item['provider']}` | `{item['tier']}` | "
            f"**{badge}** | {http_code} | {item['elapsed_ms']} | {item['attempts']} | {detail} |"
        )
    lines.append("")
    return "\n".join(lines)


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Validate EOStage provider endpoint registry and optionally run live liveness checks."
    )
    parser.add_argument(
        "--registry",
        type=pathlib.Path,
        default=DEFAULT_REGISTRY,
        help="Path to provider-endpoints.v1.json.",
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--offline-validate",
        action="store_true",
        help="Validate registry schema and source anchors without network access.",
    )
    mode.add_argument(
        "--live",
        action="store_true",
        help="Run keyless HTTP liveness probes against registered endpoints.",
    )
    parser.add_argument(
        "--tier",
        choices=["core", "all"],
        default="all",
        help="Endpoint tier to probe in --live mode (default: all).",
    )
    parser.add_argument(
        "--retries",
        type=int,
        default=2,
        help="Maximum retry attempts on transient failures (default: 2).",
    )
    parser.add_argument(
        "--max-workers",
        type=int,
        default=6,
        help="Concurrent worker threads for live probing (default: 6).",
    )
    parser.add_argument(
        "--json-report",
        type=pathlib.Path,
        default=None,
        help="Optional path to write structured JSON report.",
    )
    parser.add_argument(
        "--markdown-summary",
        type=pathlib.Path,
        default=None,
        help="Optional path to write Markdown table summary.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)

    try:
        registry = load_registry(args.registry)
    except ValueError as exc:
        print(f"[contract-error] {exc}", file=sys.stderr)
        return 2

    errors = validate_registry(registry, repo_root=REPO_ROOT)
    if errors:
        print(f"[contract-error] Found {len(errors)} validation error(s):", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 2

    if args.offline_validate:
        print(
            f"[ok] Validated {len(registry['endpoints'])} endpoints in {args.registry} "
            f"(offline mode)."
        )
        return 0

    report, exit_code = run_live_checks(
        registry,
        tier=args.tier,
        retries=args.retries,
        max_workers=args.max_workers,
    )
    markdown = render_markdown(report)
    print(markdown)

    if args.json_report is not None:
        args.json_report.parent.mkdir(parents=True, exist_ok=True)
        args.json_report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.markdown_summary is not None:
        args.markdown_summary.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_summary.write_text(markdown, encoding="utf-8")

    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
