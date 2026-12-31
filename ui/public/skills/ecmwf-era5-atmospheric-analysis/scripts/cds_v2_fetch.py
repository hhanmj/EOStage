#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 EOStage Contributors
# SPDX-License-Identifier: Apache-2.0
"""Tier 2 Copernicus CDS API v2 (OGC API - Processes) client.

Security guarantees:
- Strict HTTPS host allowlist & SSRF/private-IP rejection (redirect-validated)
- Presence-only credential checks (CDSAPI_KEY / ECMWF_DATASTORES_KEY env or rc file)
- PRIVATE-TOKEN sent strictly as HTTP header, NEVER query param, log, or CLI arg
- Strict secret scrubbing in every error, exception, and JSON output
- HTTP 403 licence-acceptance URL extractor returning structured BLOCKED reports
- Bounded polling, retries, response sizes, and transfer limits
- Zero eval/exec/subprocess/pickle
"""

from __future__ import annotations

import argparse
import hashlib
import http.client
import ipaddress
import json
import math
import os
from pathlib import Path
import re
import socket
import time
from typing import Any, Callable, Iterable
import urllib.error
import urllib.parse
import urllib.request

# ---------------------------------------------------------------------------
# Constants & Allowlists
# ---------------------------------------------------------------------------

CDS_API_HOSTS: frozenset[str] = frozenset(
    {
        "cds.climate.copernicus.eu",
        "ads.atmosphere.copernicus.eu",
    }
)

ALLOWED_DOWNLOAD_HOSTS: frozenset[str] = frozenset(
    {
        "cds.climate.copernicus.eu",
        "ads.atmosphere.copernicus.eu",
        "object-store.os-api.cci1.ecmwf.int",
        "object-store.os-api.cci2.ecmwf.int",
        "storage.googleapis.com",
        "data.ecmwf.int",
    }
)

DEFAULT_CDS_BASE_URL = "https://cds.climate.copernicus.eu"
DEFAULT_TIMEOUT_S = 30.0
MAX_TIMEOUT_S = 60.0
MAX_REDIRECTS = 3
MAX_JSON_BYTES = 4 * 1024 * 1024
MAX_RC_BYTES = 64 * 1024
MAX_RESULT_BYTES = 512 * 1024 * 1024
BACKOFF_SECONDS: tuple[float, ...] = (2.0, 5.0, 15.0, 30.0)
DEFAULT_MAX_POLL_SECONDS = 180.0
DEFAULT_MAX_POLLS = 20

USER_AGENT = "eostage-cds-v2-skill/1.0"
_CGNAT_NET = ipaddress.ip_network("100.64.0.0/10")
_TUN_FAKE_IP_NET = ipaddress.ip_network("198.18.0.0/15")
_DATASET_ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]{0,127}$")
_JOB_ID_RE = re.compile(r"^[A-Za-z0-9._-]{1,128}$")
_HEADER_SECRET_RE = re.compile(
    r"""(?i)(["']?PRIVATE-TOKEN["']?\s*[:=]\s*)(?:"([^"]*)"|'([^']*)'|([^\s,;'"}\]]+))"""
)
_URL_RE = re.compile(r"https://[^\s\"'<>)]+")
_LICENCE_HINT_RE = re.compile(r"(?i)licen[cs]e|manage-licences|required\s+licen[cs]es")


# ---------------------------------------------------------------------------
# Security: Allowlist, SSRF Guard & Secret Scrubbing
# ---------------------------------------------------------------------------

class SecurityError(ValueError):
    """Raised when URL, host, IP, redirect, or payload rules are violated."""


def _is_forbidden_ip(
    ip_obj: ipaddress.IPv4Address | ipaddress.IPv6Address,
    *,
    allow_tun_fake_ip: bool = False,
) -> bool:
    if isinstance(ip_obj, ipaddress.IPv6Address) and ip_obj.ipv4_mapped is not None:
        ip_obj = ip_obj.ipv4_mapped
    if (
        allow_tun_fake_ip
        and isinstance(ip_obj, ipaddress.IPv4Address)
        and ip_obj in _TUN_FAKE_IP_NET
    ):
        return False
    if (
        ip_obj.is_private
        or ip_obj.is_loopback
        or ip_obj.is_link_local
        or ip_obj.is_multicast
        or ip_obj.is_reserved
        or ip_obj.is_unspecified
    ):
        return True
    if isinstance(ip_obj, ipaddress.IPv4Address) and ip_obj in _CGNAT_NET:
        return True
    return False


def _validate_timeout(timeout_s: float) -> float:
    val = float(timeout_s)
    if not math.isfinite(val) or val <= 0.0:
        raise ValueError(f"timeout_s must be finite and positive (got {timeout_s!r})")
    return min(max(val, 1.0), MAX_TIMEOUT_S)


def _validate_api_key(api_key: str) -> str:
    if not isinstance(api_key, str) or not api_key:
        raise ValueError("CDS API key must be a non-empty string")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in api_key):
        raise ValueError("CDS API key contains forbidden ASCII control characters")
    return api_key


def validate_https_url(
    raw_url: str,
    *,
    allowed_hosts: frozenset[str] = ALLOWED_DOWNLOAD_HOSTS,
    resolve_dns: bool = False,
) -> str:
    """Validate that raw_url is HTTPS, strictly allowlisted, and non-SSRF."""
    if not isinstance(raw_url, str) or not raw_url.strip():
        raise SecurityError("URL must be a non-empty string")
    if any(ch in raw_url for ch in ("\r", "\n", "\x00")):
        raise SecurityError("URL contains forbidden control characters")

    parsed = urllib.parse.urlsplit(raw_url)
    if parsed.scheme.lower() != "https":
        raise SecurityError(f"Only HTTPS URLs are allowed (got scheme {parsed.scheme!r})")
    if parsed.username is not None or parsed.password is not None:
        raise SecurityError("URL userinfo credentials are forbidden")
    if parsed.port not in (None, 443):
        raise SecurityError(f"Only default HTTPS port 443 is allowed (got {parsed.port})")

    host = (parsed.hostname or "").rstrip(".").lower()
    if not host:
        raise SecurityError("URL is missing a hostname")
    if host == "localhost" or host.endswith((".localhost", ".local", ".internal")):
        raise SecurityError(f"Forbidden local/internal host: {host!r}")

    try:
        ipaddress.ip_address(host)
    except ValueError:
        pass
    else:
        raise SecurityError(f"Literal IP hosts are forbidden: {host!r}")

    if host not in allowed_hosts:
        raise SecurityError(f"Host {host!r} is not in the strict HTTPS allowlist")

    if resolve_dns:
        try:
            infos = socket.getaddrinfo(host, 443, type=socket.SOCK_STREAM)
        except OSError as exc:
            raise SecurityError(f"DNS resolution failed for {host!r}: {exc}") from exc
        if not infos:
            raise SecurityError(f"DNS returned no addresses for {host!r}")
        for info in infos:
            try:
                ip_obj = ipaddress.ip_address(info[4][0])
            except ValueError as exc:
                raise SecurityError(f"Invalid resolved address for {host!r}") from exc
            if _is_forbidden_ip(ip_obj, allow_tun_fake_ip=True):
                raise SecurityError(f"Host {host!r} resolved to forbidden IP address")

    return raw_url


def _redact_header_match(match: re.Match[str]) -> str:
    prefix = match.group(1)
    if match.group(2) is not None:
        return f'{prefix}"<redacted>"'
    if match.group(3) is not None:
        return f"{prefix}'<redacted>'"
    return f"{prefix}<redacted>"


def _expand_secret_variants(secrets: Iterable[str]) -> list[str]:
    variants: set[str] = set()
    for secret in secrets:
        if not secret:
            continue
        candidates = [secret]
        if ":" in secret:
            suffix = secret.split(":", 1)[1].strip()
            if suffix:
                candidates.append(suffix)
        for cand in candidates:
            variants.add(cand)
            encoded = urllib.parse.quote(cand, safe="")
            if encoded:
                variants.add(encoded)
            str_repr = repr(cand)
            variants.add(str_repr)
            if len(str_repr) >= 2:
                inner = str_repr[1:-1]
                if inner:
                    variants.add(inner)
            bytes_repr = repr(cand.encode("latin-1", errors="replace"))
            variants.add(bytes_repr)
            if len(bytes_repr) >= 3:
                inner_b = bytes_repr[2:-1]
                if inner_b:
                    variants.add(inner_b)
    return sorted(variants, key=len, reverse=True)


def scrub_secrets(text: str, secrets: Iterable[str] = ()) -> str:
    """Scrub secret values, repr/encoded variants, suffixes, and PRIVATE-TOKEN headers."""
    out = str(text)
    for variant in _expand_secret_variants(secrets):
        out = out.replace(variant, "<redacted>")
    out = _HEADER_SECRET_RE.sub(_redact_header_match, out)
    return out


class _SafeRedirectHandler(urllib.request.HTTPRedirectHandler):
    """Validate redirect targets and strip PRIVATE-TOKEN on cross-host redirects."""

    def __init__(self, allowed_hosts: frozenset[str], resolve_dns: bool) -> None:
        self._allowed_hosts = allowed_hosts
        self._resolve_dns = resolve_dns
        self._hops = 0

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        self._hops += 1
        if self._hops > MAX_REDIRECTS:
            raise SecurityError(f"Exceeded maximum redirect hops ({MAX_REDIRECTS})")
        resolved = urllib.parse.urljoin(req.full_url, newurl)
        validate_https_url(resolved, allowed_hosts=self._allowed_hosts, resolve_dns=self._resolve_dns)
        new_req = super().redirect_request(req, fp, code, msg, headers, resolved)
        if new_req is not None:
            orig_host = (urllib.parse.urlsplit(req.full_url).hostname or "").lower()
            next_host = (urllib.parse.urlsplit(resolved).hostname or "").lower()
            if orig_host != next_host and new_req.has_header("Private-token"):
                new_req.remove_header("Private-token")
        return new_req


def read_bounded_bytes(stream: Any, max_bytes: int) -> bytes:
    """Read at most max_bytes from stream; fail closed if exceeded."""
    if max_bytes <= 0:
        raise ValueError("max_bytes must be positive")
    chunks: list[bytes] = []
    total = 0
    while True:
        chunk = stream.read(min(65536, (max_bytes + 1) - total))
        if not chunk:
            break
        total += len(chunk)
        if total > max_bytes:
            raise SecurityError(f"Response exceeded bounded limit of {max_bytes} bytes")
        chunks.append(chunk)
    return b"".join(chunks)


# ---------------------------------------------------------------------------
# Presence-Only Credential Resolution
# ---------------------------------------------------------------------------

def _parse_cdsapirc(rc_path: Path) -> dict[str, str]:
    parsed: dict[str, str] = {}
    if not rc_path.is_file():
        return parsed
    if rc_path.stat().st_size > MAX_RC_BYTES:
        return parsed
    for line in rc_path.read_text(encoding="utf-8", errors="ignore").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or ":" not in stripped:
            continue
        k, v = stripped.split(":", 1)
        lk = k.strip().lower()
        cleaned = v.strip()
        if lk in ("key", "url") and cleaned:
            parsed[lk] = cleaned
    return parsed


def _parse_cdsapirc_key(rc_path: Path) -> str | None:
    return _parse_cdsapirc(rc_path).get("key")


def _resolve_rc_path(environ: dict[str, str], rc_path: Path | None) -> Path | None:
    if rc_path is not None:
        return rc_path
    for var_name in ("CDSAPI_RC", "ECMWF_DATASTORES_RC_FILE"):
        env_rc = environ.get(var_name, "").strip()
        if env_rc:
            return Path(env_rc).expanduser()
    return None


def _resolve_base_url_internal(
    env: dict[str, str] | None = None,
    rc_path: Path | None = None,
) -> str:
    environ = env if env is not None else dict(os.environ)
    for var_name in ("CDSAPI_URL", "ECMWF_DATASTORES_URL"):
        val = environ.get(var_name, "").strip()
        if val:
            return val
    candidate_rc = _resolve_rc_path(environ, rc_path)
    rc_url = _parse_cdsapirc(candidate_rc).get("url") if candidate_rc is not None else None
    return rc_url or DEFAULT_CDS_BASE_URL


def _resolve_credential_internal(
    env: dict[str, str] | None = None,
    rc_path: Path | None = None,
) -> tuple[str | None, str]:
    environ = env if env is not None else dict(os.environ)
    for var_name in ("CDSAPI_KEY", "ECMWF_DATASTORES_KEY"):
        val = environ.get(var_name, "").strip()
        if val:
            return val, "env"

    candidate_rc = _resolve_rc_path(environ, rc_path)
    rc_key = _parse_cdsapirc_key(candidate_rc) if candidate_rc is not None else None
    if rc_key:
        return rc_key, "rc_file"
    return None, "none"


def credential_status(
    env: dict[str, str] | None = None,
    rc_path: Path | None = None,
) -> dict[str, Any]:
    """Return presence-only CDS credential status without exposing any secret data."""
    key_val, source = _resolve_credential_internal(env=env, rc_path=rc_path)
    return {"configured": bool(key_val), "source": source}


# ---------------------------------------------------------------------------
# OGC API - Processes Wire Helpers
# ---------------------------------------------------------------------------

def _validate_dataset_id(dataset_id: str) -> str:
    if not isinstance(dataset_id, str) or not _DATASET_ID_RE.match(dataset_id):
        raise ValueError(f"Invalid CDS dataset_id {dataset_id!r}")
    return dataset_id


def _validate_job_id(job_id: str) -> str:
    if (
        not isinstance(job_id, str)
        or not _JOB_ID_RE.match(job_id)
        or job_id in {".", ".."}
        or ".." in job_id
    ):
        raise SecurityError("Invalid CDS job_id")
    return job_id


def _normalize_base_url(base_url: str) -> tuple[str, str]:
    """Validate and normalize base URL into (portal_origin, api_root).

    Accepts only '' or '/api' path (after stripping trailing '/') with no query or fragment.
    """
    cleaned = base_url.strip()
    validate_https_url(cleaned, allowed_hosts=CDS_API_HOSTS)
    parsed = urllib.parse.urlsplit(cleaned)
    if parsed.query or parsed.fragment:
        raise SecurityError("CDS base URL must not contain query or fragment")
    norm_path = parsed.path.rstrip("/")
    if norm_path not in ("", "/api"):
        raise SecurityError(
            f"Unsupported CDS base URL path {parsed.path!r}; expected '' or '/api'"
        )
    host = (parsed.hostname or "").rstrip(".").lower()
    portal_origin = f"https://{host}"
    return portal_origin, f"{portal_origin}/api"


def _validate_base_url(base_url: str) -> str:
    portal_origin, _ = _normalize_base_url(base_url)
    return portal_origin


def build_process_url(dataset_id: str, base_url: str = DEFAULT_CDS_BASE_URL) -> str:
    ds = _validate_dataset_id(dataset_id)
    _, api_root = _normalize_base_url(base_url)
    return f"{api_root}/retrieve/v1/processes/{ds}"


def build_execute_url(dataset_id: str, base_url: str = DEFAULT_CDS_BASE_URL) -> str:
    return f"{build_process_url(dataset_id, base_url=base_url)}/execute"


def build_job_url(job_id: str, base_url: str = DEFAULT_CDS_BASE_URL) -> str:
    jid = _validate_job_id(job_id)
    _, api_root = _normalize_base_url(base_url)
    return f"{api_root}/retrieve/v1/jobs/{jid}"


def build_execute_payload(
    *,
    variables: list[str],
    year: list[str],
    month: list[str],
    day: list[str],
    time_utc: list[str],
    area_nwse: list[float] | None = None,
    product_type: list[str] | None = None,
    pressure_level: list[str] | None = None,
    data_format: str = "netcdf",
) -> dict[str, Any]:
    """Build CDS API v2 OGC Processes execute payload."""
    if data_format not in ("netcdf", "grib"):
        raise ValueError(f"data_format must be 'netcdf' or 'grib' (got {data_format!r})")
    inputs: dict[str, Any] = {
        "variable": list(variables),
        "year": list(year),
        "month": list(month),
        "day": list(day),
        "time": list(time_utc),
        "data_format": data_format,
    }
    if product_type:
        inputs["product_type"] = list(product_type)
    if pressure_level:
        inputs["pressure_level"] = list(pressure_level)
    if area_nwse is not None:
        if len(area_nwse) != 4:
            raise ValueError("area_nwse must have 4 values: [north, west, south, east]")
        north, west, south, east = (float(v) for v in area_nwse)
        if not (-90.0 <= south < north <= 90.0):
            raise ValueError("area_nwse must satisfy -90 <= south < north <= 90")
        inputs["area"] = [north, west, south, east]
    return {"inputs": inputs}


def _clean_licence_candidate(raw_url: str) -> str | None:
    candidate = raw_url.rstrip(".,;)]}")
    try:
        validate_https_url(candidate, allowed_hosts=CDS_API_HOSTS)
    except SecurityError:
        return None
    path = urllib.parse.urlsplit(candidate).path
    if path == "/api" or path.startswith("/api/"):
        return None
    return candidate


def _pick_preferred_licence_url(candidates: Iterable[str]) -> str | None:
    fallback: str | None = None
    for raw in candidates:
        cleaned = _clean_licence_candidate(raw)
        if not cleaned:
            continue
        if "/datasets/" in cleaned or "#manage-licences" in cleaned:
            return cleaned
        if fallback is None:
            fallback = cleaned
    return fallback


def extract_licence_url(
    dataset_id: str,
    status_code: int,
    body_text: str,
    *,
    base_url: str = DEFAULT_CDS_BASE_URL,
) -> str | None:
    """Detect HTTP 403 licence-not-accepted responses and return a validated portal URL."""
    if status_code != 403:
        return None
    text = body_text or ""
    if not _LICENCE_HINT_RE.search(text):
        return None

    candidates: list[str] = []
    parsed_json: Any = None
    try:
        parsed_json = json.loads(text)
    except ValueError:
        parsed_json = None

    if isinstance(parsed_json, dict):
        for key in ("licence_url", "license_url"):
            val = parsed_json.get(key)
            if isinstance(val, str) and val.strip():
                candidates.append(val.strip())
        links = parsed_json.get("links")
        if isinstance(links, list):
            for entry in links:
                if isinstance(entry, dict) and isinstance(entry.get("href"), str):
                    candidates.append(entry["href"].strip())
        # Intentionally skip RFC 7807 "type" problem URI; inspect human-readable fields.
        for field in ("detail", "message"):
            val = parsed_json.get(field)
            if isinstance(val, str):
                candidates.extend(_URL_RE.findall(val))
    else:
        candidates.extend(_URL_RE.findall(text))

    picked = _pick_preferred_licence_url(candidates)
    if picked is not None:
        return picked
    ds = _validate_dataset_id(dataset_id)
    portal_origin, _ = _normalize_base_url(base_url)
    return f"{portal_origin}/datasets/{ds}?tab=download#manage-licences"


def build_blocked_report(
    dataset_id: str,
    why: str,
    *,
    licence_url: str | None = None,
    secrets: Iterable[str] = (),
) -> dict[str, Any]:
    """Build a structured BLOCKED report with strict secret scrubbing."""
    clean_why = scrub_secrets(why, secrets)
    if licence_url:
        return {
            "blocked": f"CDS dataset licence not accepted for {dataset_id}",
            "why": clean_why,
            "licence_url": licence_url,
            "user_steps": [
                f"1. Open {licence_url} in your browser and sign in to Copernicus CDS.",
                "2. Accept the required dataset licence terms.",
                "3. Re-run this CDS API v2 request.",
            ],
            "agent": "Relay these steps in full, do not ask for API keys in chat, and stop retrying.",
        }
    return {
        "blocked": f"CDS API v2 request blocked for {dataset_id}",
        "why": clean_why,
        "user_steps": [
            "1. Verify CDS credentials are configured locally via CDSAPI_KEY, ECMWF_DATASTORES_KEY, or CDSAPI_RC.",
            "2. Check https://status.ecmwf.int for CDS incidents or maintenance.",
            "3. Consider zero-auth Tier 1A ARCO-ERA5 if full ERA5 archive fits your request.",
        ],
        "agent": "Never ask for API keys in chat; relay these steps and offer Tier 1A ARCO-ERA5.",
    }


# ---------------------------------------------------------------------------
# HTTP Client & Async Job Poller
# ---------------------------------------------------------------------------

def _check_content_length(resp: Any, max_bytes: int) -> None:
    resp_headers = getattr(resp, "headers", None)
    if resp_headers is None:
        return
    content_len = resp_headers.get("Content-Length")
    if content_len is None and isinstance(resp_headers, dict):
        content_len = next(
            (v for k, v in resp_headers.items() if str(k).lower() == "content-length"),
            None,
        )
    if content_len is None:
        return
    try:
        parsed_len = int(content_len)
    except ValueError:
        return
    if parsed_len > max_bytes:
        raise SecurityError(
            f"Content-Length {parsed_len} exceeds limit of {max_bytes} bytes"
        )


def _open_https(
    req: urllib.request.Request,
    *,
    allowed_hosts: frozenset[str],
    timeout_s: float,
    opener: Callable[..., Any] | None,
):
    safe_timeout = _validate_timeout(timeout_s)
    validate_https_url(req.full_url, allowed_hosts=allowed_hosts, resolve_dns=(opener is None))
    if opener is not None:
        return opener(req, timeout=safe_timeout)
    url_opener = urllib.request.build_opener(
        _SafeRedirectHandler(allowed_hosts=allowed_hosts, resolve_dns=True)
    )
    return url_opener.open(req, timeout=safe_timeout)


def _request_json(
    url: str,
    *,
    method: str,
    api_key: str,
    body_obj: dict[str, Any] | None = None,
    allowed_hosts: frozenset[str] = CDS_API_HOSTS,
    timeout_s: float = DEFAULT_TIMEOUT_S,
    opener: Callable[..., Any] | None = None,
) -> tuple[int, dict[str, Any], dict[str, str]]:
    clean_key = _validate_api_key(api_key)
    headers = {
        "User-Agent": USER_AGENT,
        "Accept": "application/json",
        "PRIVATE-TOKEN": clean_key,
    }
    data_bytes: bytes | None = None
    if body_obj is not None:
        headers["Content-Type"] = "application/json"
        data_bytes = json.dumps(body_obj).encode("utf-8")

    req = urllib.request.Request(url, data=data_bytes, headers=headers, method=method)
    with _open_https(req, allowed_hosts=allowed_hosts, timeout_s=timeout_s, opener=opener) as resp:
        status = int(getattr(resp, "status", 200))
        _check_content_length(resp, MAX_JSON_BYTES)
        raw = read_bounded_bytes(resp, MAX_JSON_BYTES)
        raw_headers = getattr(resp, "headers", None) or {}
        hdr_dict = {str(k).lower(): str(v) for k, v in raw_headers.items()}
        parsed = json.loads(raw.decode("utf-8")) if raw else {}
        return status, parsed, hdr_dict


def _extract_result_download_url(results_payload: dict[str, Any]) -> str:
    # OGC Processes CDS v2 commonly returns {"asset": {"value": {"href": "..."}}}
    asset = results_payload.get("asset")
    if isinstance(asset, dict):
        val = asset.get("value")
        if isinstance(val, dict) and isinstance(val.get("href"), str):
            return val["href"]
        if isinstance(asset.get("href"), str):
            return asset["href"]
    if isinstance(results_payload.get("href"), str):
        return results_payload["href"]
    raise ValueError("CDS job results payload did not contain a download href")


def submit_and_poll(
    dataset_id: str,
    payload: dict[str, Any],
    *,
    api_key: str,
    base_url: str = DEFAULT_CDS_BASE_URL,
    output_path: Path | None = None,
    timeout_s: float = DEFAULT_TIMEOUT_S,
    max_poll_seconds: float = DEFAULT_MAX_POLL_SECONDS,
    max_polls: int = DEFAULT_MAX_POLLS,
    opener: Callable[..., Any] | None = None,
    sleep_fn: Callable[[float], None] = time.sleep,
    monotonic_fn: Callable[[], float] = time.monotonic,
) -> dict[str, Any]:
    """Submit a CDS API v2 job, poll to completion, and optionally download result."""
    secrets = (api_key,)
    try:
        exec_url = build_execute_url(dataset_id, base_url=base_url)
        _, exec_body, exec_headers = _request_json(
            exec_url,
            method="POST",
            api_key=api_key,
            body_obj=payload,
            timeout_s=timeout_s,
            opener=opener,
        )
        job_id = str(exec_body.get("jobID") or "").strip()
        if not job_id and "location" in exec_headers:
            job_id = exec_headers["location"].rstrip("/").split("/")[-1]
        job_id = _validate_job_id(job_id)

        job_url = build_job_url(job_id, base_url=base_url)
        started = monotonic_fn()
        final_status = "accepted"
        for attempt in range(max_polls):
            _, job_body, _ = _request_json(
                job_url,
                method="GET",
                api_key=api_key,
                timeout_s=timeout_s,
                opener=opener,
            )
            final_status = str(job_body.get("status") or "").lower()
            if final_status == "successful":
                break
            if final_status in ("failed", "dismissed"):
                msg = str(job_body.get("message") or final_status)
                return build_blocked_report(dataset_id, f"Job {job_id} ended with {final_status}: {msg}", secrets=secrets)
            if (monotonic_fn() - started) >= max_poll_seconds:
                return build_blocked_report(
                    dataset_id,
                    f"Polling timed out after {max_poll_seconds:.0f}s for job {job_id}",
                    secrets=secrets,
                )
            delay = BACKOFF_SECONDS[min(attempt, len(BACKOFF_SECONDS) - 1)]
            sleep_fn(delay)
        else:
            return build_blocked_report(
                dataset_id,
                f"Exceeded max poll attempts ({max_polls}) for job {job_id}",
                secrets=secrets,
            )

        results_url = f"{job_url}/results"
        _, results_body, _ = _request_json(
            results_url,
            method="GET",
            api_key=api_key,
            timeout_s=timeout_s,
            opener=opener,
        )
        download_url = _extract_result_download_url(results_body)
        validate_https_url(download_url, allowed_hosts=ALLOWED_DOWNLOAD_HOSTS)

        result: dict[str, Any] = {
            "status": "successful",
            "dataset_id": dataset_id,
            "job_id": job_id,
            "download_url": scrub_secrets(download_url, secrets),
        }
        if output_path is not None:
            dl_req = urllib.request.Request(download_url, headers={"User-Agent": USER_AGENT}, method="GET")
            with _open_https(dl_req, allowed_hosts=ALLOWED_DOWNLOAD_HOSTS, timeout_s=timeout_s, opener=opener) as dl_resp:
                _check_content_length(dl_resp, MAX_RESULT_BYTES)
                data = read_bounded_bytes(dl_resp, MAX_RESULT_BYTES)
            output_path.parent.mkdir(parents=True, exist_ok=True)
            output_path.write_bytes(data)
            result["output_path"] = str(output_path)
            result["bytes_written"] = len(data)
            result["sha256"] = hashlib.sha256(data).hexdigest()
        return result

    except urllib.error.HTTPError as exc:
        err_body = ""
        try:
            if exc.fp is not None:
                try:
                    err_body = read_bounded_bytes(exc.fp, 65536).decode("utf-8", errors="replace")
                except (OSError, SecurityError):
                    err_body = ""
        finally:
            exc.close()
        licence_url = extract_licence_url(dataset_id, exc.code, err_body, base_url=base_url)
        clean_reason = scrub_secrets(f"HTTP {exc.code}: {exc.reason} {err_body[:400]}".strip(), secrets)
        return build_blocked_report(dataset_id, clean_reason, licence_url=licence_url, secrets=secrets)
    except (SecurityError, ValueError, OSError, http.client.HTTPException, urllib.error.URLError) as exc:
        return build_blocked_report(dataset_id, scrub_secrets(str(exc), secrets), secrets=secrets)


# ---------------------------------------------------------------------------
# CLI Entry Point (NO --api-key flag to avoid shell/process leakage)
# ---------------------------------------------------------------------------

def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("status", help="Presence-only CDS credential status check.")

    fetch_p = sub.add_parser("fetch", help="Submit and poll a CDS API v2 job from JSON request file.")
    fetch_p.add_argument("--dataset", required=True, help="CDS dataset slug (e.g. reanalysis-era5-single-levels)")
    fetch_p.add_argument("--request", required=True, type=Path, help="JSON file containing OGC Processes payload")
    fetch_p.add_argument("--output", type=Path, default=None, help="Optional destination path for downloaded artifact")
    fetch_p.add_argument("--base-url", default=None, help="Optional CDS API v2 base URL override")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    if args.command == "status":
        print(json.dumps(credential_status(), indent=2))
        return 0

    if args.command == "fetch":
        key_val, _ = _resolve_credential_internal()
        if not key_val:
            report = build_blocked_report(args.dataset, "No CDS API key configured in env or CDSAPI_RC file")
            print(json.dumps(report, indent=2))
            return 2
        try:
            payload = json.loads(args.request.read_text(encoding="utf-8"))
            if not isinstance(payload, dict):
                raise ValueError("CDS request JSON payload must be an object")
            base_url = args.base_url if args.base_url is not None else _resolve_base_url_internal()
        except (SecurityError, ValueError, KeyError, OSError) as exc:
            report = build_blocked_report(args.dataset, scrub_secrets(str(exc), (key_val,)), secrets=(key_val,))
            print(json.dumps(report, indent=2))
            return 1
        report = submit_and_poll(
            args.dataset,
            payload,
            api_key=key_val,
            base_url=base_url,
            output_path=args.output,
        )
        print(json.dumps(report, indent=2))
        return 0 if report.get("status") == "successful" else 1
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
