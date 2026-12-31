#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 EOStage Contributors
# SPDX-License-Identifier: Apache-2.0
"""Tier 1A ARCO-ERA5 atmospheric sounding & InSAR tropospheric delay calculator.

Features:
- Strict HTTPS allowlist & SSRF/private-IP rejection (redirect-validated)
- Bounded response sizes & timeouts; zero eval/exec/subprocess/pickle
- AOI [west, south, east, north] normalization to [0, 360) with antimeridian & prime-meridian handling
- Hourly UTC acquisition epoch bracketing (t0, t1, linear weight w)
- Zarr v3 (`zarr.json`) and Zarr v2 (`.zmetadata`) consolidated metadata parsing
- Saastamoinen ZHD, Bevis/Askne fast ZWD, 37-level vertical refractivity integration,
  LOS projection, and stratified elevation-gradient risk metrics
- Optional NetCDF staging when xarray/netCDF4 are installed
"""

from __future__ import annotations

import argparse
from datetime import datetime, timedelta, timezone
import http.client
import ipaddress
import json
import math
from pathlib import Path
import re
import socket
import sys
from typing import Any, Callable
import urllib.error
import urllib.parse
import urllib.request

# ---------------------------------------------------------------------------
# Constants & Allowlists
# ---------------------------------------------------------------------------

ALLOWED_HOSTS: frozenset[str] = frozenset(
    {
        "storage.googleapis.com",
        "data.ecmwf.int",
        "cds.climate.copernicus.eu",
        "ads.atmosphere.copernicus.eu",
    }
)

ARCO_ERA5_HOST = "storage.googleapis.com"
ARCO_ERA5_BUCKET = "gcp-public-data-arco-era5"
# Note: `.zarr-v3` denotes the ARCO-ERA5 dataset schema release; its container
# format is Zarr v2 (`.zmetadata` + dot-separated chunk keys by default).
ARCO_ERA5_STORE_PREFIX = "ar/full_37-1h-0p25deg-chunk-1.zarr-v3"
ARCO_ERA5_V3_PREFIX = ARCO_ERA5_STORE_PREFIX
ARCO_ERA5_V2_PREFIX = ARCO_ERA5_STORE_PREFIX

GRID_RES_DEG = 0.25
N_LAT = 721   # 90.0 -> -90.0
N_LON = 1440  # 0.0 -> 359.75

ERA5_PRESSURE_LEVELS_HPA: tuple[int, ...] = (
    1000, 975, 950, 925, 900, 875, 850, 825, 800, 775, 750, 700, 650,
    600, 550, 500, 450, 400, 350, 300, 250, 225, 200, 175, 150, 125,
    100, 70, 50, 30, 20, 10, 7, 5, 3, 2, 1,
)

VARIABLE_MAP: dict[str, dict[str, str]] = {
    "tcwv": {"name": "total_column_water_vapour", "short": "tcwv", "level_type": "sfc", "units": "kg m-2"},
    "sp": {"name": "surface_pressure", "short": "sp", "level_type": "sfc", "units": "Pa"},
    "msl": {"name": "mean_sea_level_pressure", "short": "msl", "level_type": "sfc", "units": "Pa"},
    "t2m": {"name": "2m_temperature", "short": "2t", "level_type": "sfc", "units": "K"},
    "d2m": {"name": "2m_dewpoint_temperature", "short": "2d", "level_type": "sfc", "units": "K"},
    "tp": {"name": "total_precipitation", "short": "tp", "level_type": "sfc", "units": "m"},
    "z_sfc": {"name": "geopotential_at_surface", "short": "z", "level_type": "sfc", "units": "m2 s-2"},
    "z_pl": {"name": "geopotential", "short": "z", "level_type": "pl", "units": "m2 s-2"},
    "t_pl": {"name": "temperature", "short": "t", "level_type": "pl", "units": "K"},
    "q_pl": {"name": "specific_humidity", "short": "q", "level_type": "pl", "units": "kg kg-1"},
}

# Physical constants (Blueprint Section 2.1, Thayer/Bevis)
G0 = 9.80665             # standard gravity (m s-2)
EPSILON = 0.62198        # Rd / Rv
R_V = 461.495            # specific gas constant for water vapor (J kg-1 K-1)
K1_HYD = 77.60           # K hPa-1
K2_PRIME = 23.3          # K hPa-1
K3_WET = 3.75e5          # K2 hPa-1
SAASTAMOINEN_COEFF = 0.0022768
STRATIFIED_RISK_MM = 15.0

# Quotas
MAX_EPOCHS = 120
MAX_AOI_SPAN_DEG = 15.0
MAX_METADATA_BYTES = 4 * 1024 * 1024
MAX_CHUNK_BYTES = 32 * 1024 * 1024
MAX_TOTAL_TRANSFER_BYTES = 512 * 1024 * 1024
DEFAULT_TIMEOUT_S = 30.0
MAX_TIMEOUT_S = 60.0
MAX_REDIRECTS = 3

USER_AGENT = "eostage-arco-era5-skill/1.0"
_CGNAT_NET = ipaddress.ip_network("100.64.0.0/10")
_TUN_FAKE_IP_NET = ipaddress.ip_network("198.18.0.0/15")
_COMPACT_UTC_RE = re.compile(r"^(\d{4})(\d{2})(\d{2})T(\d{2})(\d{2})(\d{2})(Z|\+00:00)?$")
_SAFE_SEGMENT_RE = re.compile(r"^[A-Za-z0-9._-]+$")


# ---------------------------------------------------------------------------
# Security: Strict HTTPS Allowlist, SSRF Rejection & Bounded HTTP Reader
# ---------------------------------------------------------------------------

class SecurityError(ValueError):
    """Raised when a URL, host, IP, redirect, or payload violates safety rules."""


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


def validate_https_url(
    raw_url: str,
    *,
    allowed_hosts: frozenset[str] = ALLOWED_HOSTS,
    resolve_dns: bool = False,
) -> str:
    """Validate that raw_url is HTTPS, allowlisted, and non-SSRF."""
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

    # Reject literal IPv4/IPv6 addresses unconditionally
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
            addr_str = info[4][0]
            try:
                ip_obj = ipaddress.ip_address(addr_str)
            except ValueError as exc:
                raise SecurityError(f"Invalid resolved address for {host!r}") from exc
            if _is_forbidden_ip(ip_obj, allow_tun_fake_ip=True):
                raise SecurityError(f"Host {host!r} resolved to forbidden IP address")

    return raw_url


class _AllowlistedRedirectHandler(urllib.request.HTTPRedirectHandler):
    """Enforce strict HTTPS host allowlist and max hops on every HTTP redirect."""

    def __init__(self, allowed_hosts: frozenset[str], resolve_dns: bool) -> None:
        self._allowed_hosts = allowed_hosts
        self._resolve_dns = resolve_dns
        self._hops = 0

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        self._hops += 1
        if self._hops > MAX_REDIRECTS:
            raise SecurityError(f"Exceeded maximum redirect hops ({MAX_REDIRECTS})")
        resolved = urllib.parse.urljoin(req.full_url, newurl)
        validate_https_url(
            resolved,
            allowed_hosts=self._allowed_hosts,
            resolve_dns=self._resolve_dns,
        )
        return super().redirect_request(req, fp, code, msg, headers, resolved)


def read_bounded_bytes(stream: Any, max_bytes: int) -> bytes:
    """Read at most max_bytes from stream; fail closed if response exceeds quota."""
    if max_bytes <= 0:
        raise ValueError("max_bytes must be positive")
    chunks: list[bytes] = []
    total = 0
    while True:
        remaining = (max_bytes + 1) - total
        chunk = stream.read(min(65536, remaining))
        if not chunk:
            break
        total += len(chunk)
        if total > max_bytes:
            raise SecurityError(f"Response body exceeded size limit of {max_bytes} bytes")
        chunks.append(chunk)
    return b"".join(chunks)


def fetch_https_bytes(
    url: str,
    *,
    max_bytes: int = MAX_METADATA_BYTES,
    timeout_s: float = DEFAULT_TIMEOUT_S,
    headers: dict[str, str] | None = None,
    allowed_hosts: frozenset[str] = ALLOWED_HOSTS,
    opener: Callable[..., Any] | None = None,
    resolve_dns: bool = True,
) -> bytes:
    """Issue a bounded, allowlist-validated HTTPS GET request."""
    if max_bytes <= 0:
        raise ValueError("max_bytes must be positive")
    safe_timeout = _validate_timeout(timeout_s)
    validate_https_url(url, allowed_hosts=allowed_hosts, resolve_dns=resolve_dns and opener is None)

    req_headers = {"User-Agent": USER_AGENT}
    if headers:
        req_headers.update(headers)
    req = urllib.request.Request(url, headers=req_headers, method="GET")

    if opener is not None:
        resp_ctx = opener(req, timeout=safe_timeout)
    else:
        url_opener = urllib.request.build_opener(
            _AllowlistedRedirectHandler(allowed_hosts=allowed_hosts, resolve_dns=resolve_dns)
        )
        resp_ctx = url_opener.open(req, timeout=safe_timeout)

    with resp_ctx as resp:
        resp_headers = getattr(resp, "headers", None)
        if resp_headers is not None:
            content_len = resp_headers.get("Content-Length")
            if content_len is None and isinstance(resp_headers, dict):
                content_len = next(
                    (v for k, v in resp_headers.items() if str(k).lower() == "content-length"),
                    None,
                )
            if content_len is not None:
                parsed_len: int | None = None
                try:
                    parsed_len = int(content_len)
                except ValueError:
                    parsed_len = None
                if parsed_len is not None and parsed_len > max_bytes:
                    raise SecurityError(
                        f"Content-Length {parsed_len} exceeds limit of {max_bytes} bytes"
                    )
        return read_bounded_bytes(resp, max_bytes)


# ---------------------------------------------------------------------------
# Spatial & Temporal Planning
# ---------------------------------------------------------------------------

def normalize_lon_360(lon: float) -> float:
    """Normalize any finite longitude into [0.0, 360.0)."""
    if not math.isfinite(lon):
        raise ValueError(f"Longitude must be finite (got {lon!r})")
    wrapped = lon % 360.0
    if wrapped >= 360.0:
        wrapped = 0.0
    return wrapped


def _validate_lat(lat: float) -> float:
    if not math.isfinite(lat) or lat < -90.0 or lat > 90.0:
        raise ValueError(f"Latitude must be within [-90, 90] (got {lat!r})")
    return float(lat)


def normalize_and_split_aoi(
    bbox: list[float] | tuple[float, ...],
    *,
    pad_deg: float = 0.0,
    max_span_deg: float = MAX_AOI_SPAN_DEG,
) -> list[dict[str, float]]:
    """Normalize AOI [west, south, east, north] to [0, 360), splitting across 0/360 deg if needed.

    In [0, 360) grid coordinates, antimeridian crossings (e.g. [178, -178]) are contiguous
    ([178, 182]), whereas prime-meridian crossings (e.g. [-2, 2]) split into [358, 360) and [0, 2].
    """
    if len(bbox) != 4:
        raise ValueError("AOI bbox must have 4 elements: [west, south, east, north]")
    west_raw, south_raw, east_raw, north_raw = (float(v) for v in bbox)
    if not all(math.isfinite(v) for v in (west_raw, south_raw, east_raw, north_raw, pad_deg)):
        raise ValueError("AOI bbox and pad_deg must be finite numbers")
    if pad_deg < 0.0:
        raise ValueError("pad_deg must be non-negative")

    south = max(-90.0, _validate_lat(south_raw) - pad_deg)
    north = min(90.0, _validate_lat(north_raw) + pad_deg)
    if south >= north:
        raise ValueError(f"AOI south ({south}) must be less than north ({north})")

    raw_lon_span = east_raw - west_raw
    if -180.0 <= west_raw <= 180.0 and -180.0 <= east_raw <= 180.0:
        if east_raw < west_raw:
            lon_span = (360.0 - west_raw) + east_raw
        else:
            lon_span = east_raw - west_raw
    elif raw_lon_span < 0.0:
        lon_span = (360.0 - normalize_lon_360(west_raw)) + normalize_lon_360(east_raw)
    else:
        lon_span = raw_lon_span

    if lon_span <= 0.0:
        raise ValueError("AOI longitude span must be positive")
    if (north - south) > max_span_deg:
        raise ValueError(f"AOI latitude span {(north - south):.3f} exceeds max {max_span_deg} deg")
    if (lon_span + 2.0 * pad_deg) > max_span_deg:
        raise ValueError(
            f"AOI padded longitude span {(lon_span + 2.0 * pad_deg):.3f} exceeds max {max_span_deg} deg"
        )

    west_360 = normalize_lon_360(west_raw - pad_deg)
    east_360 = normalize_lon_360(east_raw + pad_deg)

    if west_360 > east_360:
        return [
            {"west": west_360, "south": south, "east": 360.0, "north": north, "wrap_part": 1.0},
            {"west": 0.0, "south": south, "east": east_360, "north": north, "wrap_part": 2.0},
        ]
    return [{"west": west_360, "south": south, "east": east_360, "north": north}]


def grid_indices_for_slice(slice_bbox: dict[str, float]) -> dict[str, int]:
    """Compute inclusive ERA5 0.25-deg array index bounds for a [0, 360) slice."""
    lat_start = max(0, min(N_LAT - 1, int(math.floor((90.0 - slice_bbox["north"]) / GRID_RES_DEG))))
    lat_stop = max(0, min(N_LAT - 1, int(math.ceil((90.0 - slice_bbox["south"]) / GRID_RES_DEG))))
    lon_start = max(0, min(N_LON - 1, int(math.floor(slice_bbox["west"] / GRID_RES_DEG))))
    east = min(359.75, slice_bbox["east"]) if slice_bbox["east"] >= 360.0 else slice_bbox["east"]
    lon_stop = max(0, min(N_LON - 1, int(math.ceil(east / GRID_RES_DEG))))
    return {
        "lat_start": lat_start,
        "lat_stop": lat_stop,
        "lon_start": lon_start,
        "lon_stop": lon_stop,
    }


def parse_utc_epoch(raw: str) -> datetime:
    """Parse RFC3339 or compact SAR/HyP3 UTC timestamp (YYYYMMDDTHHMMSSZ)."""
    text = raw.strip()
    compact = _COMPACT_UTC_RE.match(text)
    if compact:
        year, month, day, hour, minute, second = (int(g) for g in compact.groups()[:6])
        return datetime(year, month, day, hour, minute, second, tzinfo=timezone.utc)
    normalized = text[:-1] + "+00:00" if text.endswith("Z") else text
    dt = datetime.fromisoformat(normalized)
    if dt.tzinfo is None:
        dt = dt.replace(tzinfo=timezone.utc)
    return dt.astimezone(timezone.utc)


def bracket_hourly_epoch(dt_utc: datetime) -> dict[str, Any]:
    """Bracket a UTC acquisition timestamp between hourly ERA5 steps t0 and t1."""
    if dt_utc.tzinfo is None:
        dt_utc = dt_utc.replace(tzinfo=timezone.utc)
    dt_utc = dt_utc.astimezone(timezone.utc)
    t0 = dt_utc.replace(minute=0, second=0, microsecond=0)
    t1 = t0 + timedelta(hours=1)
    weight = (dt_utc - t0).total_seconds() / 3600.0
    return {
        "epoch_utc": dt_utc.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "t0_utc": t0.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "t1_utc": t1.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "weight_t1": round(weight, 6),
        "weight_t0": round(1.0 - weight, 6),
    }


# ---------------------------------------------------------------------------
# Zarr v3 / v2 Metadata & URL Builders
# ---------------------------------------------------------------------------

def build_zarr_metadata_url(store_format: str = "v2") -> str:
    """Return the validated HTTPS URL for ARCO-ERA5 consolidated metadata.

    The `.zarr-v3` store path identifies the ARCO dataset release; its container
    format defaults to Zarr v2 (`.zmetadata`), with Zarr v3 (`zarr.json`) optional.
    """
    base = f"https://{ARCO_ERA5_HOST}/{ARCO_ERA5_BUCKET}/{ARCO_ERA5_STORE_PREFIX}"
    if store_format == "v2":
        url = f"{base}/.zmetadata"
    elif store_format == "v3":
        url = f"{base}/zarr.json"
    else:
        raise ValueError(f"Unsupported store_format {store_format!r} (expected 'v2' or 'v3')")
    return validate_https_url(url)


def build_zarr_chunk_url(
    variable: str,
    chunk_coords: tuple[int, ...],
    *,
    store_format: str = "v2",
    dimension_separator: str | None = None,
) -> str:
    """Build a direct validated HTTPS chunk URL under the ARCO-ERA5 store prefix.

    Zarr v2 (default) uses `<var>/<c0>.<c1>...` (or `/` if `dimension_separator='/'`).
    Zarr v3 uses `<var>/c/<c0>/<c1>...` (or `.` if `dimension_separator='.'`).
    """
    if variable not in VARIABLE_MAP:
        raise ValueError(f"Unknown canonical variable {variable!r}")
    zarr_var = VARIABLE_MAP[variable]["name"]
    if not _SAFE_SEGMENT_RE.match(zarr_var) or zarr_var in {".", ".."} or ".." in zarr_var:
        raise SecurityError(f"Unsafe variable name segment: {zarr_var!r}")
    if not chunk_coords or any((not isinstance(c, int) or c < 0) for c in chunk_coords):
        raise ValueError("chunk_coords must be non-empty non-negative integers")

    base = f"https://{ARCO_ERA5_HOST}/{ARCO_ERA5_BUCKET}/{ARCO_ERA5_STORE_PREFIX}"
    if store_format == "v2":
        sep = "." if dimension_separator is None else dimension_separator
        if sep not in (".", "/"):
            raise ValueError(f"Unsupported dimension_separator {sep!r}")
        joined = sep.join(str(c) for c in chunk_coords)
        url = f"{base}/{zarr_var}/{joined}"
    elif store_format == "v3":
        sep = "/" if dimension_separator is None else dimension_separator
        if sep not in (".", "/"):
            raise ValueError(f"Unsupported dimension_separator {sep!r}")
        joined = sep.join(str(c) for c in chunk_coords)
        url = f"{base}/{zarr_var}/c{sep}{joined}"
    else:
        raise ValueError(f"Unsupported store_format {store_format!r}")
    return validate_https_url(url)


def parse_zarr_metadata(payload: dict[str, Any]) -> dict[str, Any]:
    """Parse Zarr v3 (`zarr.json`) or Zarr v2 (`.zmetadata`) consolidated metadata."""
    if not isinstance(payload, dict):
        raise ValueError("Zarr metadata payload must be a JSON object")

    # Zarr v3 format
    if payload.get("zarr_format") == 3:
        attrs = payload.get("attributes") if isinstance(payload.get("attributes"), dict) else {}
        consolidated = payload.get("consolidated_metadata")
        nodes = consolidated.get("metadata", {}) if isinstance(consolidated, dict) else {}
        arrays: dict[str, dict[str, Any]] = {}
        if isinstance(nodes, dict):
            for name, meta in nodes.items():
                if isinstance(meta, dict) and meta.get("node_type") == "array":
                    chunk_grid = meta.get("chunk_grid") or {}
                    chunk_cfg = chunk_grid.get("configuration") or {}
                    key_enc = meta.get("chunk_key_encoding") or {}
                    enc_cfg = key_enc.get("configuration") or {}
                    arrays[name] = {
                        "shape": meta.get("shape"),
                        "chunk_shape": chunk_cfg.get("chunk_shape"),
                        "data_type": meta.get("data_type"),
                        "dimension_separator": enc_cfg.get("separator", "/"),
                    }
        canonical_available = [
            key for key, info in VARIABLE_MAP.items() if info["name"] in arrays
        ]
        return {
            "zarr_format": 3,
            "valid_time_start": attrs.get("valid_time_start"),
            "valid_time_stop": attrs.get("valid_time_stop"),
            "valid_time_stop_era5t": attrs.get("valid_time_stop_era5t"),
            "last_updated": attrs.get("last_updated"),
            "array_count": len(arrays),
            "arrays": arrays,
            "available_canonical_variables": sorted(canonical_available),
        }

    # Zarr v2 consolidated metadata format
    if payload.get("zarr_consolidated_format") == 1 and isinstance(payload.get("metadata"), dict):
        meta_map: dict[str, Any] = payload["metadata"]
        root_attrs = meta_map.get(".zattrs") if isinstance(meta_map.get(".zattrs"), dict) else {}
        arrays = {}
        for key, value in meta_map.items():
            if key.endswith("/.zarray") and isinstance(value, dict):
                var_name = key[: -len("/.zarray")]
                arrays[var_name] = {
                    "shape": value.get("shape"),
                    "chunk_shape": value.get("chunks"),
                    "data_type": value.get("dtype"),
                    "dimension_separator": value.get("dimension_separator", "."),
                }
        canonical_available = [
            key for key, info in VARIABLE_MAP.items() if info["name"] in arrays
        ]
        return {
            "zarr_format": 2,
            "valid_time_start": root_attrs.get("valid_time_start"),
            "valid_time_stop": root_attrs.get("valid_time_stop"),
            "valid_time_stop_era5t": root_attrs.get("valid_time_stop_era5t"),
            "last_updated": root_attrs.get("last_updated"),
            "array_count": len(arrays),
            "arrays": arrays,
            "available_canonical_variables": sorted(canonical_available),
        }

    raise ValueError("Unrecognized Zarr metadata format (expected v3 zarr.json or v2 .zmetadata)")


def fetch_zarr_metadata(
    *,
    store_format: str = "v2",
    timeout_s: float = DEFAULT_TIMEOUT_S,
    opener: Callable[..., Any] | None = None,
) -> dict[str, Any]:
    """Fetch and parse ARCO-ERA5 consolidated metadata within strict quotas.

    Defaults to Zarr v2 `.zmetadata` under the `.zarr-v3` release prefix and
    falls back to Zarr v3 `zarr.json` only if `.zmetadata` returns HTTP 404.
    """
    candidates = ("v2", "v3") if store_format == "v2" else (store_format,)
    last_exc: urllib.error.HTTPError | None = None
    for fmt in candidates:
        url = build_zarr_metadata_url(store_format=fmt)
        try:
            raw = fetch_https_bytes(
                url,
                max_bytes=MAX_METADATA_BYTES,
                timeout_s=timeout_s,
                opener=opener,
            )
        except urllib.error.HTTPError as exc:
            if fmt == "v2" and exc.code == 404 and len(candidates) > 1:
                last_exc = exc
                exc.close()
                continue
            raise
        payload = json.loads(raw.decode("utf-8"))
        parsed = parse_zarr_metadata(payload)
        parsed["source_url"] = url
        return parsed
    if last_exc is not None:
        raise last_exc
    raise ValueError(f"Unsupported store_format {store_format!r}")


# ---------------------------------------------------------------------------
# Tropospheric Delay Physics (Saastamoinen ZHD, Bevis/Askne ZWD, 37-level)
# ---------------------------------------------------------------------------

def saastamoinen_zhd_mm(surface_pressure_hpa: float, lat_deg: float, height_m: float = 0.0) -> float:
    """Compute hydrostatic zenith delay (mm) using Saastamoinen / Davis."""
    if not all(math.isfinite(v) for v in (surface_pressure_hpa, lat_deg, height_m)):
        raise ValueError("Inputs to saastamoinen_zhd_mm must be finite")
    if surface_pressure_hpa <= 0.0:
        raise ValueError("surface_pressure_hpa must be positive")
    _validate_lat(lat_deg)
    phi_rad = math.radians(lat_deg)
    h_km = height_m / 1000.0
    denom = 1.0 - 0.00266 * math.cos(2.0 * phi_rad) - 0.00028 * h_km
    if denom <= 0.0:
        raise ValueError("Invalid Saastamoinen denominator")
    return (SAASTAMOINEN_COEFF * surface_pressure_hpa / denom) * 1000.0


def mean_temperature_bevis_k(t2m_k: float) -> float:
    """Compute weighted mean atmospheric temperature Tm (K) from T2m (K)."""
    if not math.isfinite(t2m_k) or t2m_k <= 0.0:
        raise ValueError("t2m_k must be a positive finite temperature in Kelvin")
    return 70.2 + 0.72 * t2m_k


def fast_zwd_from_tcwv_mm(tcwv_kg_m2: float, t2m_k: float) -> float:
    """Estimate zenith wet delay (mm) from TCWV (kg/m2) and T2m (K) via Askne & Nordius."""
    if not math.isfinite(tcwv_kg_m2) or tcwv_kg_m2 < 0.0:
        raise ValueError("tcwv_kg_m2 must be finite and non-negative")
    t_m = mean_temperature_bevis_k(t2m_k)
    # R_v / 100 converts Pa -> hPa to match k2' (K/hPa) and k3 (K^2/hPa).
    factor_m_per_kgm2 = 1e-6 * (R_V / 100.0) * (K2_PRIME + K3_WET / t_m)
    return factor_m_per_kgm2 * tcwv_kg_m2 * 1000.0


def vapor_pressure_hpa(pressure_hpa: float, specific_humidity_kg_kg: float) -> float:
    """Compute water vapor partial pressure e (hPa) from p (hPa) and q (kg/kg)."""
    if pressure_hpa < 0.0 or specific_humidity_kg_kg < 0.0:
        raise ValueError("Pressure and specific humidity must be non-negative")
    denom = EPSILON + (1.0 - EPSILON) * specific_humidity_kg_kg
    return (specific_humidity_kg_kg * pressure_hpa) / denom


def _lerp(a: float, b: float, frac: float) -> float:
    return a + (b - a) * frac


def _integrate_layer_exp(n0: float, n1: float, dz: float) -> float:
    """Integrate exponentially varying refractivity across layer thickness dz."""
    if n0 > 0.0 and n1 > 0.0:
        ratio = n1 / n0
        if abs(ratio - 1.0) > 1e-6:
            return ((n1 - n0) / math.log(ratio)) * dz
    return 0.5 * (n0 + n1) * dz


def integrate_profile_ztd_mm(
    pressure_hpa: list[float],
    temperature_k: list[float],
    specific_humidity_kg_kg: list[float],
    geopotential_m2_s2: list[float],
    *,
    lat_deg: float = 0.0,
    surface_height_m: float | None = None,
    surface_pressure_hpa: float | None = None,
    surface_temperature_k: float | None = None,
    surface_specific_humidity_kg_kg: float | None = None,
    include_top_residual: bool = True,
) -> dict[str, float]:
    """Integrate hydrostatic and wet refractivity vertically across pressure levels."""
    n = len(pressure_hpa)
    if n < 2 or any(len(seq) != n for seq in (temperature_k, specific_humidity_kg_kg, geopotential_m2_s2)):
        raise ValueError("Profile arrays must have equal length >= 2")

    # Sort levels strictly ascending by geometric/geopotential height z = Phi / g0
    rows = sorted(
        (
            float(geopotential_m2_s2[i]) / G0,
            float(pressure_hpa[i]),
            float(temperature_k[i]),
            max(0.0, float(specific_humidity_kg_kg[i])),
        )
        for i in range(n)
    )
    if any(not all(math.isfinite(val) for val in row) for row in rows):
        raise ValueError("Profile arrays must contain only finite values")

    if surface_height_m is not None:
        if not math.isfinite(surface_height_m):
            raise ValueError("surface_height_m must be finite")
        if surface_height_m >= rows[-1][0]:
            raise ValueError(
                f"surface_height_m ({surface_height_m}) must be below profile top_height_m ({rows[-1][0]:.2f})"
            )
        if rows[0][0] < surface_height_m < rows[-1][0]:
            trimmed: list[tuple[float, float, float, float]] = []
            for idx in range(len(rows) - 1):
                z0, p0, t0, q0 = rows[idx]
                z1, p1, t1, q1 = rows[idx + 1]
                if z0 <= surface_height_m <= z1 and z1 > z0:
                    frac = (surface_height_m - z0) / (z1 - z0)
                    # Log-linear interpolation for pressure and positive humidity; linear T
                    p_s = math.exp(_lerp(math.log(max(p0, 1e-6)), math.log(max(p1, 1e-6)), frac))
                    t_s = _lerp(t0, t1, frac)
                    if q0 > 0.0 and q1 > 0.0:
                        q_s = math.exp(_lerp(math.log(q0), math.log(q1), frac))
                    else:
                        q_s = _lerp(q0, q1, frac)
                    trimmed.append((surface_height_m, p_s, t_s, q_s))
                    trimmed.extend(rows[idx + 1 :])
                    break
            if trimmed:
                rows = trimmed
        elif surface_height_m < rows[0][0] and surface_pressure_hpa is not None:
            p_sfc = float(surface_pressure_hpa)
            if not math.isfinite(p_sfc) or p_sfc <= 0.0:
                raise ValueError("surface_pressure_hpa must be finite and positive")
            if p_sfc > rows[0][1]:
                t_sfc = float(surface_temperature_k) if surface_temperature_k is not None else rows[0][2]
                q_sfc = (
                    max(0.0, float(surface_specific_humidity_kg_kg))
                    if surface_specific_humidity_kg_kg is not None
                    else rows[0][3]
                )
                if not math.isfinite(t_sfc) or t_sfc <= 0.0:
                    raise ValueError("surface_temperature_k must be finite and positive")
                if not math.isfinite(q_sfc):
                    raise ValueError("surface_specific_humidity_kg_kg must be finite")
                rows = [(surface_height_m, p_sfc, t_sfc, q_sfc)] + rows

    zhd_m = 0.0
    zwd_m = 0.0
    for idx in range(len(rows) - 1):
        z0, p0, t0, q0 = rows[idx]
        z1, p1, t1, q1 = rows[idx + 1]
        dz = z1 - z0
        if dz <= 0.0 or t0 <= 0.0 or t1 <= 0.0:
            continue
        e0 = vapor_pressure_hpa(p0, q0)
        e1 = vapor_pressure_hpa(p1, q1)
        n_hyd_0 = K1_HYD * (p0 / t0)
        n_hyd_1 = K1_HYD * (p1 / t1)
        n_wet_0 = K2_PRIME * (e0 / t0) + K3_WET * (e0 / (t0 * t0))
        n_wet_1 = K2_PRIME * (e1 / t1) + K3_WET * (e1 / (t1 * t1))
        zhd_m += 1e-6 * _integrate_layer_exp(n_hyd_0, n_hyd_1, dz)
        zwd_m += 1e-6 * _integrate_layer_exp(n_wet_0, n_wet_1, dz)

    zhd_top_residual_mm = 0.0
    if include_top_residual and rows[-1][1] > 0.0:
        zhd_top_residual_mm = saastamoinen_zhd_mm(rows[-1][1], lat_deg=lat_deg, height_m=rows[-1][0])

    zhd_mm = zhd_m * 1000.0 + zhd_top_residual_mm
    zwd_mm = zwd_m * 1000.0
    return {
        "zhd_mm": round(zhd_mm, 4),
        "zwd_mm": round(zwd_mm, 4),
        "ztd_mm": round(zhd_mm + zwd_mm, 4),
        "zhd_top_residual_mm": round(zhd_top_residual_mm, 4),
        "bottom_height_m": round(rows[0][0], 2),
        "top_height_m": round(rows[-1][0], 2),
    }


def project_los_delay_mm(ztd_mm: float, ztd_ref_mm: float, incidence_angle_deg: float) -> float:
    """Project zenith total delay difference (mm) into radar line-of-sight (mm)."""
    if not all(math.isfinite(v) for v in (ztd_mm, ztd_ref_mm, incidence_angle_deg)):
        raise ValueError("LOS projection inputs must be finite")
    if incidence_angle_deg < 0.0 or incidence_angle_deg >= 85.0:
        raise ValueError("incidence_angle_deg must be within [0, 85)")
    return (ztd_mm - ztd_ref_mm) / math.cos(math.radians(incidence_angle_deg))


def compute_stratified_risk(elevations_m: list[float], ztd_values_mm: list[float]) -> dict[str, Any]:
    """Compute vertical delay gradient dZTD/dz (mm/km) and STRATIFIED_TROPO_HIGH flag."""
    if len(elevations_m) != len(ztd_values_mm) or len(elevations_m) < 2:
        raise ValueError("elevations_m and ztd_values_mm must have equal length >= 2")
    elev_km = [float(z) / 1000.0 for z in elevations_m]
    ztd = [float(v) for v in ztd_values_mm]
    mean_x = sum(elev_km) / len(elev_km)
    mean_y = sum(ztd) / len(ztd)
    var_x = sum((x - mean_x) ** 2 for x in elev_km)
    relief_km = max(elev_km) - min(elev_km)
    if var_x <= 0.0:
        return {
            "gradient_mm_km": 0.0,
            "relief_km": round(relief_km, 4),
            "stratified_delay_mm": 0.0,
            "risk_flag": "LOW",
        }
    cov_xy = sum((x - mean_x) * (y - mean_y) for x, y in zip(elev_km, ztd))
    gradient = cov_xy / var_x
    est_delay = abs(gradient) * relief_km
    return {
        "gradient_mm_km": round(gradient, 4),
        "relief_km": round(relief_km, 4),
        "stratified_delay_mm": round(est_delay, 4),
        "risk_flag": "STRATIFIED_TROPO_HIGH" if est_delay > STRATIFIED_RISK_MM else "LOW",
    }


def evaluate_sounding_payload(payload: dict[str, Any]) -> dict[str, Any]:
    """Compute ZHD/ZWD/ZTD/LOS diagnostics from a structured sounding JSON payload."""
    lat = float(payload["lat_deg"])
    lon = normalize_lon_360(float(payload["lon_deg"]))
    height_m = float(payload.get("height_m", 0.0))
    incidence_deg = payload.get("incidence_angle_deg")
    ztd_ref_mm = float(payload.get("ztd_ref_mm", 0.0))
    epoch_raw = payload.get("epoch_utc")

    bracket = bracket_hourly_epoch(parse_utc_epoch(str(epoch_raw))) if epoch_raw else None

    result: dict[str, Any] = {
        "provider": "arco_era5",
        "attribution": "Contains modified Copernicus Climate Change Service information (ERA5 via ARCO-ERA5 / Google Cloud Public Datasets).",
        "lat_deg": lat,
        "lon_360_deg": lon,
        "height_m": height_m,
    }
    if bracket is not None:
        result["epoch_utc"] = bracket["epoch_utc"]
        result["time_bracketing"] = bracket

    if "pressure_levels_hpa" in payload:
        integ = integrate_profile_ztd_mm(
            payload["pressure_levels_hpa"],
            payload["temperature_k"],
            payload["specific_humidity_kg_kg"],
            payload["geopotential_m2_s2"],
            lat_deg=lat,
            surface_height_m=height_m,
            surface_pressure_hpa=payload.get("surface_pressure_hpa"),
            surface_temperature_k=payload.get("t2m_k"),
            surface_specific_humidity_kg_kg=payload.get("q_surface_kg_kg"),
        )
        result["method"] = "vertical_integration_37l"
        result.update(integ)
    else:
        sp_hpa = float(payload["surface_pressure_hpa"])
        tcwv = float(payload["tcwv_kg_m2"])
        t2m_k = float(payload["t2m_k"])
        zhd_mm = saastamoinen_zhd_mm(sp_hpa, lat_deg=lat, height_m=height_m)
        zwd_mm = fast_zwd_from_tcwv_mm(tcwv, t2m_k=t2m_k)
        result["method"] = "saastamoinen_bevis_fast"
        result["zhd_mm"] = round(zhd_mm, 4)
        result["zwd_mm"] = round(zwd_mm, 4)
        result["ztd_mm"] = round(zhd_mm + zwd_mm, 4)
        result["t_m_k"] = round(mean_temperature_bevis_k(t2m_k), 4)

    if incidence_deg is not None:
        result["incidence_angle_deg"] = float(incidence_deg)
        result["los_delay_mm"] = round(
            project_los_delay_mm(result["ztd_mm"], ztd_ref_mm, float(incidence_deg)),
            4,
        )

    return result


# ---------------------------------------------------------------------------
# Optional NetCDF Staging Helper
# ---------------------------------------------------------------------------

def _record_epoch_utc(record: dict[str, Any], index: int) -> str:
    top = record.get("epoch_utc")
    if isinstance(top, str) and top.strip():
        return top.strip()
    tb = record.get("time_bracketing")
    if isinstance(tb, dict):
        nested = tb.get("epoch_utc")
        if isinstance(nested, str) and nested.strip():
            return nested.strip()
    return f"epoch_{index}"


def stage_netcdf_profile(records: list[dict[str, Any]], output_path: Path) -> dict[str, Any]:
    """Optionally stage computed ERA5 profile records to NetCDF if xarray is available."""
    try:
        import xarray as xr  # type: ignore[import-not-found]
    except ImportError:
        return {
            "staged": False,
            "path": str(output_path),
            "reason": "Optional dependency 'xarray' is not installed; use JSON output or install xarray+netCDF4.",
        }

    if not records:
        raise ValueError("records must be non-empty for NetCDF staging")

    epochs = [_record_epoch_utc(r, i) for i, r in enumerate(records)]
    zhd = [float(r["zhd_mm"]) for r in records]
    zwd = [float(r["zwd_mm"]) for r in records]
    ztd = [float(r["ztd_mm"]) for r in records]
    ds = xr.Dataset(
        {
            "zhd_mm": (("epoch",), zhd),
            "zwd_mm": (("epoch",), zwd),
            "ztd_mm": (("epoch",), ztd),
        },
        coords={"epoch": epochs},
        attrs={
            "source": "ARCO-ERA5",
            "license": "CC-BY-4.0",
            "attribution": "Contains modified Copernicus Climate Change Service information (ERA5 via ARCO-ERA5).",
        },
    )
    output_path.parent.mkdir(parents=True, exist_ok=True)
    ds.to_netcdf(output_path)
    return {"staged": True, "path": str(output_path), "epochs": len(records)}


# ---------------------------------------------------------------------------
# CLI Entry Point
# ---------------------------------------------------------------------------

def _parse_bbox_arg(raw: str) -> list[float]:
    parts = [p.strip() for p in raw.split(",")]
    if len(parts) != 4:
        raise ValueError("--bbox must be 'west,south,east,north'")
    return [float(p) for p in parts]


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    plan_p = sub.add_parser("plan", help="Build AOI/epoch ARCO-ERA5 query plan.")
    plan_p.add_argument("--bbox", required=True, help="west,south,east,north in WGS84 degrees")
    plan_p.add_argument("--epoch", action="append", required=True, help="UTC timestamp (repeatable)")
    plan_p.add_argument("--pad-deg", type=float, default=0.5, help="Spatial padding in degrees")
    plan_p.add_argument("--incidence-deg", type=float, default=None, help="Optional radar incidence angle")
    plan_p.add_argument("--store-format", choices=("v2", "v3"), default="v2")

    delay_p = sub.add_parser("delay", help="Compute ZHD/ZWD/ZTD/LOS from sounding JSON.")
    delay_p.add_argument("--input", required=True, type=Path, help="Input sounding JSON path")
    delay_p.add_argument("--output", type=Path, default=None, help="Optional output JSON path")
    delay_p.add_argument("--netcdf", type=Path, default=None, help="Optional NetCDF staging path")

    meta_p = sub.add_parser("metadata", help="Fetch and parse live ARCO-ERA5 consolidated metadata.")
    meta_p.add_argument("--store-format", choices=("v2", "v3"), default="v2")
    meta_p.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT_S)

    return parser


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    try:
        if args.command == "plan":
            if len(args.epoch) > MAX_EPOCHS:
                raise ValueError(f"Requested {len(args.epoch)} epochs exceeds max {MAX_EPOCHS}")
            slices = normalize_and_split_aoi(_parse_bbox_arg(args.bbox), pad_deg=args.pad_deg)
            for s in slices:
                s["grid_indices"] = grid_indices_for_slice(s)
            epochs = [bracket_hourly_epoch(parse_utc_epoch(e)) for e in args.epoch]
            out = {
                "provider": "arco_era5",
                "tier": "1a_zero_auth",
                "metadata_url": build_zarr_metadata_url(args.store_format),
                "aoi_slices_360": slices,
                "epochs": epochs,
                "incidence_angle_deg": args.incidence_deg,
                "pressure_levels_count": len(ERA5_PRESSURE_LEVELS_HPA),
            }
            print(json.dumps(out, indent=2))
            return 0

        if args.command == "delay":
            payload = json.loads(args.input.read_text(encoding="utf-8"))
            result = evaluate_sounding_payload(payload)
            if args.netcdf is not None:
                result["netcdf_staging"] = stage_netcdf_profile([result], args.netcdf)
            text = json.dumps(result, indent=2)
            if args.output is not None:
                args.output.parent.mkdir(parents=True, exist_ok=True)
                args.output.write_text(text + "\n", encoding="utf-8")
            print(text)
            return 0

        if args.command == "metadata":
            meta = fetch_zarr_metadata(store_format=args.store_format, timeout_s=args.timeout)
            print(json.dumps(meta, indent=2))
            return 0

    except SecurityError as exc:
        print(json.dumps({"blocked": "security policy rejected request", "why": str(exc)}, indent=2))
        return 2
    except (ValueError, KeyError, OSError, http.client.HTTPException, urllib.error.URLError) as exc:
        print(json.dumps({"blocked": "ARCO-ERA5 request failed", "why": str(exc)}, indent=2))
        return 1
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
