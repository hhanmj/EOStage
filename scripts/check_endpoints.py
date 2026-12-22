#!/usr/bin/env python3
"""EOStage provider endpoint health registry validator and live liveness checker.

Uses only the Python standard library and never reads credential environment
variables. Live probes build an explicit opener that ignores proxy environment
and system configuration, never follows HTTP redirects, and refuses loopback,
private, link-local, and reserved targets unless a caller explicitly opts into
loopback mocks for unit tests. Offline validation never resolves hostnames;
live probes resolve each hostname before every connection attempt and refuse
to connect when any resolved address is non-public. Exit codes:
  0: pass (optional-tier failures in --live mode are reported as warnings)
  1: core-tier failure in --live mode
  2: schema/registry contract violation or invalid CLI usage
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
import http.client
import ipaddress
import json
from pathlib import Path
import re
import socket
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
ALLOWED_ENDPOINT_KEYS = REQUIRED_ENDPOINT_KEYS | frozenset({"notes", "transport_exception"})

MIN_URL_LENGTH = 10
MAX_URL_LENGTH = 512
MIN_TIMEOUT_SECONDS = 1.0
MAX_TIMEOUT_SECONDS = 60.0
MIN_RETRIES = 0
MAX_RETRIES = 5
MAX_WORKERS_LIMIT = 32
USER_AGENT = "EOStage-Endpoint-Health/1.0 (+https://github.com/hhanmj/EOStage)"

LOOPBACK_HOSTS = frozenset({"127.0.0.1", "localhost", "::1"})
LOCAL_HOSTNAMES = frozenset(
    {"localhost", "localhost.localdomain", "ip6-localhost", "ip6-loopback"}
)
LOCAL_HOSTNAME_SUFFIXES = (".localhost", ".local", ".internal", ".home.arpa")
NUMERIC_HOST_RE = re.compile(r"^[0-9]+(?:\.[0-9]+)*$")

PROVIDER_SOURCE_REL = "crates/insar-provider/src"
SOURCE_REF_RE = re.compile(
    r"^(?P<path>crates/insar-provider/src/[A-Za-z0-9_./-]+\.rs)::(?P<const>[A-Z][A-Z0-9_]*)$"
)
RUST_STRING_CONST_TEMPLATE = (
    r"(?:^|\n)[ \t]*(?:pub(?:\([^)]*\))?\s+)?const\s+{name}\s*:\s*"
    r"&(?:'static\s+)?str\s*=\s*\"(?P<value>[^\"]*)\"\s*;"
)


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


class _NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    """Refuse HTTP redirects and hand the original 3xx response to the caller."""

    def redirect_request(
        self,
        req: urllib.request.Request,
        fp: Any,
        code: int,
        msg: str,
        headers: Any,
        newurl: str,
    ) -> None:
        return None

    def http_error_302(
        self,
        req: urllib.request.Request,
        fp: Any,
        code: int,
        msg: str,
        headers: Any,
    ) -> Any:
        # Returning the response makes the opener surface the 3xx status itself
        # instead of following the Location (and possibly downgrading to http).
        return fp

    http_error_301 = http_error_302
    http_error_303 = http_error_302
    http_error_307 = http_error_302
    http_error_308 = http_error_302


def build_probe_opener() -> urllib.request.OpenerDirector:
    """Build an opener that never uses proxies and never follows redirects."""
    return urllib.request.build_opener(
        urllib.request.ProxyHandler({}),
        _NoRedirectHandler(),
    )


_PROBE_OPENER = build_probe_opener()


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _is_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def _host_ip(hostname: str) -> ipaddress.IPv4Address | ipaddress.IPv6Address | None:
    try:
        return ipaddress.ip_address(hostname)
    except ValueError:
        return None


def _is_loopback_host(hostname: str) -> bool:
    host = hostname.strip().rstrip(".").lower()
    if host in LOOPBACK_HOSTS:
        return True
    ip = _host_ip(host)
    return bool(ip is not None and ip.is_loopback)


def _is_non_public_address(
    ip: ipaddress.IPv4Address | ipaddress.IPv6Address,
) -> bool:
    # Unwrap IPv4-mapped IPv6 addresses explicitly so older interpreters do
    # not treat ::ffff:127.0.0.1 or ::ffff:169.254.169.254 as global.
    mapped = getattr(ip, "ipv4_mapped", None)
    if mapped is not None:
        ip = mapped
    return bool(
        ip.is_loopback
        or ip.is_private
        or ip.is_link_local
        or ip.is_reserved
        or ip.is_multicast
        or ip.is_unspecified
        or not ip.is_global
    )


def _forbidden_host_error(hostname: str) -> str | None:
    host = hostname.strip().rstrip(".").lower()
    if not host:
        return "url must include a valid hostname"
    if host in LOCAL_HOSTNAMES or host.endswith(LOCAL_HOSTNAME_SUFFIXES):
        return "url must not target localhost or a local-only hostname"
    ip = _host_ip(host)
    if ip is None:
        if NUMERIC_HOST_RE.match(host):
            return "url host must not be a non-canonical IPv4 literal"
        if ":" in host:
            return "url host must be a valid IPv6 literal"
        # Domain names are intentionally not resolved by the offline validator.
        return None
    if _is_non_public_address(ip):
        return (
            "url must not target loopback, private, link-local, "
            f"multicast, or reserved address {ip}"
        )
    return None


class _TargetRefusedError(Exception):
    """A live probe target resolved to a non-public address and must not be contacted."""


def _validate_live_target(url: str, *, allow_loopback_targets: bool = False) -> None:
    """Resolve a live probe host and refuse non-public destinations.

    Offline validation stays DNS-free; live probes call this before every
    connection attempt so a hosts-file entry or a rebinding DNS answer cannot
    redirect a probe to a loopback, private, link-local, or reserved address.
    Raises ``_TargetRefusedError`` for forbidden destinations and
    ``OSError``/``ValueError`` for unresolvable or malformed targets.
    """
    try:
        parsed = urllib.parse.urlsplit(url)
    except ValueError as exc:
        raise ValueError(f"invalid url ({exc})") from exc
    if parsed.scheme not in {"http", "https"}:
        raise ValueError(f"unsupported url scheme {parsed.scheme!r}")
    host = parsed.hostname
    if not host:
        raise ValueError("url must include a valid hostname")
    try:
        port = parsed.port
    except ValueError as exc:
        raise ValueError("url must contain a numeric port in range 1..65535") from exc
    if port is None:
        port = _default_port(parsed.scheme)
    try:
        infos = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
    except OSError as exc:
        raise OSError(f"dns resolution failed for {host}: {exc}") from exc

    addresses: list[str] = []
    for info in infos:
        sockaddr = info[4]
        address = sockaddr[0] if isinstance(sockaddr, tuple) and sockaddr else None
        if not isinstance(address, str) or not address:
            raise OSError(f"dns resolution returned an unusable address for {host}")
        addresses.append(address)
    if not addresses:
        raise OSError(f"dns resolution returned no addresses for {host}")

    for address in dict.fromkeys(addresses):
        ip = _host_ip(address.split("%", 1)[0])
        if ip is None:
            raise OSError(
                f"dns resolution returned an unusable address {address!r} for {host}"
            )
        if allow_loopback_targets and ip.is_loopback:
            continue
        if _is_non_public_address(ip):
            raise _TargetRefusedError(
                f"refused: {host} resolved to non-public address {address}; "
                "loopback, private, link-local, and reserved targets are not probed"
            )


def _default_port(scheme: str) -> int | None:
    if scheme == "https":
        return 443
    if scheme == "http":
        return 80
    return None


def _effective_port(parsed: urllib.parse.SplitResult) -> int | None:
    try:
        port = parsed.port
    except ValueError:
        return None
    if port is not None:
        return port
    return _default_port(parsed.scheme)


def _validate_url(
    url: Any,
    *,
    allow_loopback_http: bool = False,
    allow_http_exception: bool = False,
) -> list[str]:
    errors: list[str] = []
    if not isinstance(url, str) or not (MIN_URL_LENGTH <= len(url) <= MAX_URL_LENGTH):
        return [
            f"url must be a string between {MIN_URL_LENGTH} and {MAX_URL_LENGTH} characters"
        ]
    if any(ch.isspace() or ord(ch) < 32 for ch in url):
        errors.append("url must not contain whitespace or control characters")
        return errors
    try:
        parsed = urllib.parse.urlsplit(url)
    except ValueError as exc:
        return [f"url is not a valid URL ({exc})"]
    if parsed.username is not None or parsed.password is not None:
        errors.append("url must not contain embedded userinfo credentials")
    if not parsed.hostname:
        errors.append("url must include a valid hostname")
        return errors
    try:
        port = parsed.port
    except ValueError:
        errors.append("url must contain a numeric port in range 1..65535")
        return errors
    if port is not None and not (1 <= port <= 65535):
        errors.append("url must contain a numeric port in range 1..65535")
        return errors

    loopback_host = _is_loopback_host(parsed.hostname)
    allow_loopback = allow_loopback_http and loopback_host
    if not allow_loopback:
        host_error = _forbidden_host_error(parsed.hostname)
        if host_error is not None:
            errors.append(host_error)

    if parsed.scheme == "https":
        return errors
    if allow_loopback:
        return errors
    if parsed.scheme == "http" and allow_http_exception:
        return errors
    errors.append(f"url must use https scheme (got {parsed.scheme!r})")
    return errors


def _rust_string_constant(source_text: str, name: str) -> str | None:
    pattern = RUST_STRING_CONST_TEMPLATE.format(name=re.escape(name))
    match = re.search(pattern, source_text)
    if match is None:
        return None
    return match.group("value")


def _paths_are_related(registered_path: str, constant_path: str) -> bool:
    """Return True when a registered URL path is derived from a source constant.

    The constant may be the registered URL itself, an ancestor path, a
    descendant path, or a sibling within the same directory (for example a
    provider status path next to the provider search constant).
    """
    registered = registered_path or "/"
    constant = constant_path or "/"
    if registered == constant:
        return True
    if registered.startswith(constant if constant.endswith("/") else constant + "/"):
        return True
    if constant.startswith(registered if registered.endswith("/") else registered + "/"):
        return True
    constant_directory = constant.rsplit("/", 1)[0] + "/"
    return registered.startswith(constant_directory)


def _validate_source_ref(
    source_ref: Any,
    url: Any,
    *,
    prefix: str,
    repo_root: Path,
    transport_exception_declared: bool,
) -> list[str]:
    if not isinstance(source_ref, str) or not source_ref.strip():
        return []
    match = SOURCE_REF_RE.match(source_ref)
    if match is None:
        return [
            f"{prefix}.source_ref: must reference "
            f"'{PROVIDER_SOURCE_REL}/<path>.rs::CONST_NAME'"
        ]
    rel_path = match.group("path")
    const_name = match.group("const")
    source_root = (repo_root / PROVIDER_SOURCE_REL).resolve()
    source_path = (repo_root / rel_path).resolve()
    if source_root not in source_path.parents or not source_path.is_file():
        return [f"{prefix}.source_ref: referenced Rust source {rel_path} does not exist"]
    try:
        source_text = source_path.read_text(encoding="utf-8")
    except OSError as exc:
        return [
            f"{prefix}.source_ref: referenced Rust source {rel_path} is unreadable ({exc})"
        ]
    const_value = _rust_string_constant(source_text, const_name)
    if const_value is None:
        return [f"{prefix}.source_ref: constant {const_name} not found in {rel_path}"]

    if not isinstance(url, str):
        return []
    try:
        const_parsed = urllib.parse.urlsplit(const_value)
    except ValueError:
        return [
            f"{prefix}.source_ref: constant {const_name} value {const_value!r} is not a valid URL"
        ]
    if const_parsed.scheme not in {"http", "https"} or not const_parsed.hostname:
        return [
            f"{prefix}.source_ref: constant {const_name} value {const_value!r} "
            "is not an absolute http(s) URL"
        ]
    try:
        url_parsed = urllib.parse.urlsplit(url)
    except ValueError:
        # The malformed URL itself is already reported by _validate_url.
        return []

    errors: list[str] = []
    if transport_exception_declared and const_parsed.scheme != "http":
        errors.append(
            f"{prefix}.transport_exception: only permitted when source_ref constant "
            f"{const_name} is a plaintext http:// URL"
        )
    if url_parsed.scheme != const_parsed.scheme:
        errors.append(
            f"{prefix}.source_ref: url scheme {url_parsed.scheme!r} does not match "
            f"constant {const_name} ({const_value!r})"
        )
    elif (url_parsed.hostname or "").lower() != (const_parsed.hostname or "").lower():
        errors.append(
            f"{prefix}.source_ref: url host {url_parsed.hostname!r} does not match "
            f"constant {const_name} ({const_value!r})"
        )
    elif _effective_port(url_parsed) != _effective_port(const_parsed):
        errors.append(
            f"{prefix}.source_ref: url port does not match constant "
            f"{const_name} ({const_value!r})"
        )
    elif not _paths_are_related(url_parsed.path, const_parsed.path):
        errors.append(
            f"{prefix}.source_ref: url path {url_parsed.path!r} is not derived from "
            f"constant {const_name} ({const_value!r})"
        )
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


def _validate_text_field(
    entry: dict[str, Any], field: str, max_len: int, *, optional: bool = False
) -> list[str]:
    if optional and field not in entry:
        return []
    value = entry.get(field)
    if not isinstance(value, str) or not value.strip() or len(value) > max_len:
        return [f"{field}: must be a non-empty string (<= {max_len} chars)"]
    return []


def validate_registry_data(
    data: Any,
    *,
    allow_loopback_http: bool = False,
    repo_root: Path = ROOT,
    validate_source_refs: bool = True,
) -> list[str]:
    """Validate a registry document against the contract rules.

    ``allow_loopback_http`` exists only so unit tests can validate registries
    that point at local mock servers; ``main()`` never enables it.
    """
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
            for err in _validate_text_field(entry, field, max_len):
                errors.append(f"{prefix}.{err}")

        for err in _validate_text_field(entry, "notes", 300, optional=True):
            errors.append(f"{prefix}.{err}")

        transport_exception_declared = "transport_exception" in entry
        transport_exception_errors = _validate_text_field(
            entry, "transport_exception", 300, optional=True
        )
        for err in transport_exception_errors:
            errors.append(f"{prefix}.{err}")
        transport_exception_valid = (
            transport_exception_declared and not transport_exception_errors
        )

        tier = entry.get("tier")
        if not isinstance(tier, str) or tier not in ALLOWED_TIERS:
            errors.append(f"{prefix}.tier: must be one of {sorted(ALLOWED_TIERS)}")

        method = entry.get("method")
        if not isinstance(method, str) or method not in ALLOWED_METHODS:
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
            # Type-check every element before any hash-based duplicate check.
            valid_codes: list[int] = []
            for code in expected:
                if not _is_int(code) or not (100 <= code <= 599):
                    errors.append(
                        f"{prefix}.expected_status: invalid HTTP status code {code!r}"
                    )
                else:
                    valid_codes.append(code)
            if len(set(valid_codes)) != len(valid_codes):
                errors.append(
                    f"{prefix}.expected_status: must not contain duplicate status codes"
                )

        url = entry.get("url")
        if transport_exception_declared:
            url_scheme = None
            if isinstance(url, str):
                try:
                    url_scheme = urllib.parse.urlsplit(url).scheme
                except ValueError:
                    url_scheme = None
            if url_scheme != "http":
                errors.append(
                    f"{prefix}.transport_exception: only permitted for http:// urls"
                )
        for url_err in _validate_url(
            url,
            allow_loopback_http=allow_loopback_http,
            allow_http_exception=transport_exception_valid,
        ):
            errors.append(f"{prefix}.url: {url_err}")

        if validate_source_refs:
            for source_err in _validate_source_ref(
                entry.get("source_ref"),
                url,
                prefix=prefix,
                repo_root=repo_root,
                transport_exception_declared=transport_exception_valid,
            ):
                errors.append(source_err)

    return errors


def load_and_validate_registry(
    registry_path: Path,
    schema_path: Path,
    *,
    allow_loopback_http: bool = False,
    repo_root: Path = ROOT,
    validate_source_refs: bool = True,
) -> tuple[dict[str, Any] | None, list[str]]:
    errors = validate_schema_document(schema_path)
    try:
        data = json.loads(registry_path.read_text(encoding="utf-8"))
    except OSError as exc:
        return None, errors + [f"registry file unreadable ({registry_path}): {exc}"]
    except json.JSONDecodeError as exc:
        return None, errors + [f"registry file is not valid JSON ({registry_path}): {exc}"]

    errors.extend(
        validate_registry_data(
            data,
            allow_loopback_http=allow_loopback_http,
            repo_root=repo_root,
            validate_source_refs=validate_source_refs,
        )
    )
    if errors:
        return None, errors
    return data, []


def _result(
    entry: dict[str, Any],
    *,
    status_code: int | None,
    ok: bool,
    severity: str,
    attempts: int,
    latency_ms: int,
    error: str | None,
) -> ProbeResult:
    return ProbeResult(
        id=entry["id"],
        name=entry["name"],
        provider=entry["provider"],
        tier=entry["tier"],
        url=entry["url"],
        method=entry["method"],
        expected_status=list(entry["expected_status"]),
        status_code=status_code,
        ok=ok,
        severity=severity,
        attempts=attempts,
        latency_ms=latency_ms,
        error=error,
    )


def probe_endpoint(
    entry: dict[str, Any],
    *,
    retries: int = 2,
    retry_backoff_seconds: float = 0.5,
    allow_loopback_targets: bool = False,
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
        try:
            # Resolve and vet the destination before every connection attempt so
            # a hosts-file entry or rebinding DNS answer cannot reach internal
            # addresses. ``allow_loopback_targets`` is a unit-test-only escape.
            _validate_live_target(url, allow_loopback_targets=allow_loopback_targets)
            req = urllib.request.Request(
                url,
                method=method,
                headers={
                    "User-Agent": USER_AGENT,
                    "Accept": "*/*",
                },
            )
            with _PROBE_OPENER.open(req, timeout=timeout) as resp:
                status = int(resp.status)
                # Read at most a small header/prefix without buffering large bodies.
                if method == "GET":
                    resp.read(1)
            last_status = status
            if status in expected:
                latency_ms = int((time.monotonic() - started) * 1000)
                return _result(
                    entry,
                    status_code=status,
                    ok=True,
                    severity="ok",
                    attempts=attempt,
                    latency_ms=latency_ms,
                    error=None,
                )
            last_error = f"unexpected HTTP status {status} (expected {expected})"
        except _TargetRefusedError as exc:
            # Refused destinations are never contacted and never retried.
            latency_ms = int((time.monotonic() - started) * 1000)
            return _result(
                entry,
                status_code=None,
                ok=False,
                severity="fail" if tier == "core" else "warn",
                attempts=attempt,
                latency_ms=latency_ms,
                error=str(exc),
            )
        except urllib.error.HTTPError as exc:
            status = int(exc.code)
            last_status = status
            try:
                exc.close()
            except Exception:
                pass
            if status in expected:
                latency_ms = int((time.monotonic() - started) * 1000)
                return _result(
                    entry,
                    status_code=status,
                    ok=True,
                    severity="ok",
                    attempts=attempt,
                    latency_ms=latency_ms,
                    error=None,
                )
            last_error = f"HTTP {status} (expected {expected})"
        except (
            urllib.error.URLError,
            TimeoutError,
            OSError,
            http.client.HTTPException,
            ValueError,
        ) as exc:
            last_status = None
            reason = getattr(exc, "reason", None) or f"{type(exc).__name__}: {exc}"
            last_error = f"network error: {reason}"

        if attempt < max_attempts and retry_backoff_seconds > 0:
            time.sleep(retry_backoff_seconds * attempt)

    latency_ms = int((time.monotonic() - started) * 1000)
    severity = "fail" if tier == "core" else "warn"
    return _result(
        entry,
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
    allow_loopback_targets: bool = False,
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
                allow_loopback_targets=allow_loopback_targets,
            ): idx
            for idx, ep in enumerate(selected)
        }
        for future in as_completed(future_map):
            idx = future_map[future]
            try:
                results_by_index[idx] = future.result()
            except Exception as exc:  # defensive: never crash the whole run
                entry = selected[idx]
                results_by_index[idx] = _result(
                    entry,
                    status_code=None,
                    ok=False,
                    severity="fail" if entry["tier"] == "core" else "warn",
                    attempts=1,
                    latency_ms=0,
                    error=f"probe crashed: {type(exc).__name__}: {exc}",
                )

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
