#!/usr/bin/env python3
"""Offline CRS-safe vector operations, spatial joins, and zonal statistics.

Designed for EOStage managed geo_compute workers with graceful standalone
fallback when `_eostage_common` or optional GIS packages (`geopandas`,
`shapely`, `pyproj`, `rasterio`, `numpy`) are absent.

Zero network, subprocess, or unsafe deserialization imports.
"""

from __future__ import annotations

import argparse
import csv
import datetime
import hashlib
import json
import math
import os
import re
import sys
from pathlib import Path
from typing import Any, Sequence

try:
    import _eostage_common as _common
except ImportError:
    _common = None  # type: ignore[assignment]

try:
    import numpy as np
except ImportError:
    np = None  # type: ignore[assignment]

try:
    import pyproj
except ImportError:
    pyproj = None  # type: ignore[assignment]

try:
    import shapely
except ImportError:
    shapely = None  # type: ignore[assignment]

try:
    import geopandas as gpd
except ImportError:
    gpd = None  # type: ignore[assignment]

try:
    import rasterio
    from rasterio.features import geometry_mask as _rio_geometry_mask
    from rasterio.mask import mask as _rio_mask
except ImportError:
    rasterio = None  # type: ignore[assignment]
    _rio_geometry_mask = None  # type: ignore[assignment]
    _rio_mask = None  # type: ignore[assignment]

SKILL_ID = "vector-zonal-analysis"
SKILL_VERSION = "1.0.0"
SIDECAR_SCHEMA = "eostage.worker-lineage-sidecar.v1"
SIDECAR_FILENAME = ".eostage_lineage_sidecar.json"
MAX_SIDECAR_BYTES = 512 * 1024

REMOTE_URI_MARKERS = (
    "/vsi",
    "http://",
    "https://",
    "ftp://",
    "s3://",
    "gs://",
    "az://",
    "file://",
    "ssh://",
    "vrt://",
)

KNOWN_GEOGRAPHIC_EPSG = frozenset({4326, 4269, 4490, 4612, 4258, 4322, 4019, 4030, 4979})
KNOWN_PROJECTED_EPSG = frozenset({3857, 3395, 6933, 3413, 3031, 5070, 2154, 27700, 3995, 3035})
_EPSG_CODE_RE = re.compile(r"(?i)\bepsg(?::[0-9.]+)?:{1,2}\s*(\d+)\b")
_GEOGRAPHIC_NAME_RE = re.compile(r"(?i)(?:^|[\s,;:/])(crs:?84|wgs\s*84|nad\s*83)(?:$|[\s,;:/])")


class VectorZonalError(RuntimeError):
    """Structured fail-closed error for vector/zonal operations."""

    def __init__(self, rule_id: str, message: str) -> None:
        super().__init__(f"[{rule_id}] {message}")
        self.rule_id = rule_id
        self.message = message


def configure_utf8_io() -> None:
    if _common is not None and hasattr(_common, "configure_utf8_io"):
        _common.configure_utf8_io()
        return
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")


def assert_offline_environment() -> dict[str, str]:
    if _common is not None and hasattr(_common, "assert_offline_environment"):
        try:
            return dict(_common.assert_offline_environment())
        except Exception as exc:
            raise VectorZonalError("PHY-VDATUM-003", str(exc)) from exc
    proj_net = os.environ.get("PROJ_NETWORK", "OFF").strip().upper()
    if proj_net in {"ON", "1", "TRUE", "YES"}:
        raise VectorZonalError(
            "PHY-VDATUM-003",
            "PROJ_NETWORK must be OFF for deterministic offline execution.",
        )
    curl_exts = os.environ.get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS", "NONE").strip().upper()
    if curl_exts not in {"", "NONE"}:
        raise VectorZonalError(
            "PHY-VDATUM-003",
            "CPL_VSIL_CURL_ALLOWED_EXTENSIONS must be NONE or empty for offline execution.",
        )
    return {"PROJ_NETWORK": proj_net, "CPL_VSIL_CURL_ALLOWED_EXTENSIONS": curl_exts or "NONE"}


def _reject_remote_uri(raw: str | Path) -> str:
    text = str(raw).strip()
    if any(ord(ch) < 32 for ch in text):
        raise VectorZonalError("OFFLINE_REMOTE_URI", "Input path contains forbidden control characters.")
    lowered = text.lower()
    for marker in REMOTE_URI_MARKERS:
        if marker in lowered:
            raise VectorZonalError(
                "OFFLINE_REMOTE_URI",
                f"Remote or VSI URI is forbidden in offline mode: {text}",
            )
    return text


def _is_forbidden_zone_f(path: Path) -> bool:
    raw_forbidden = os.environ.get("EOSTAGE_FORBIDDEN_PATHS_JSON", "").strip()
    if raw_forbidden:
        try:
            items = json.loads(raw_forbidden)
        except json.JSONDecodeError:
            items = []
        if isinstance(items, list):
            resolved = path.resolve(strict=False)
            for entry in items:
                if not isinstance(entry, str) or not entry.strip():
                    continue
                forb_root = Path(entry.strip()).resolve(strict=False)
                if resolved == forb_root or forb_root in resolved.parents:
                    return True
    parts_lower = [p.lower() for p in path.parts]
    for i in range(len(parts_lower) - 1):
        if parts_lower[i] == "scratch" and parts_lower[i + 1] == ".runs":
            return True
    return False


def _load_mounts_map() -> dict[str, Path]:
    raw = os.environ.get("EOSTAGE_MOUNTS_JSON", "").strip()
    if not raw:
        return {}
    try:
        parsed = json.loads(raw)
    except json.JSONDecodeError:
        return {}
    if not isinstance(parsed, dict):
        return {}
    mounts: dict[str, Path] = {}
    for key, val in parsed.items():
        if isinstance(key, str) and isinstance(val, str) and val.strip():
            mounts[key.strip()] = Path(val.strip())
    return mounts


def resolve_input_path(raw: str | Path) -> Path:
    text = _reject_remote_uri(raw)
    if _common is not None and hasattr(_common, "resolve_zone_r_input"):
        try:
            return Path(_common.resolve_zone_r_input(text))
        except Exception as exc:
            raise VectorZonalError("ZONE_VIOLATION", str(exc)) from exc
    mounts = _load_mounts_map()
    parts = Path(text).parts
    if parts and parts[0] in mounts:
        base = mounts[parts[0]]
        rel_tail = Path(*parts[1:]) if len(parts) > 1 else Path(".")
        if ".." in rel_tail.parts:
            raise VectorZonalError("ZONE_VIOLATION", f"Path traversal is forbidden: {text}")
        candidate = base / rel_tail
    else:
        candidate = Path(text)
    if _is_forbidden_zone_f(candidate):
        raise VectorZonalError("ZONE_VIOLATION", f"Reading from forbidden Zone-F path is denied: {text}")
    return candidate


def resolve_output_dir(raw: str | Path) -> Path:
    text = _reject_remote_uri(raw)
    p = Path(text)
    if ".." in p.parts:
        raise VectorZonalError("ZONE_VIOLATION", f"Output directory traversal is forbidden: {text}")
    parts = p.parts
    target_arg = (Path(*parts[1:]) if len(parts) > 1 else Path(".")) if (parts and parts[0] == "Zone-W") else p
    has_zone_w_env = bool(
        os.environ.get("EOSTAGE_OUTPUTS_DIR", "").strip()
        or os.environ.get("EOSTAGE_WORKSPACE_SCRATCH", "").strip()
    )
    if (
        _common is not None
        and hasattr(_common, "resolve_zone_w_output")
        and (has_zone_w_env or (parts and parts[0] == "Zone-W"))
    ):
        try:
            resolved_dir = Path(_common.resolve_zone_w_output(target_arg))
            resolved_dir.mkdir(parents=True, exist_ok=True)
            return resolved_dir
        except Exception as exc:
            raise VectorZonalError("ZONE_VIOLATION", str(exc)) from exc
    if parts and parts[0] == "Zone-W":
        out_base = Path(os.environ.get("EOSTAGE_OUTPUTS_DIR", str(Path.cwd() / "outputs")))
        out_dir = out_base / target_arg
    else:
        out_dir = p
    if _is_forbidden_zone_f(out_dir):
        raise VectorZonalError("ZONE_VIOLATION", f"Writing inside forbidden Zone-F directory is denied: {text}")
    if out_dir.is_symlink():
        raise VectorZonalError("ZONE_VIOLATION", f"Refusing symlinked output directory: {text}")
    out_dir.mkdir(parents=True, exist_ok=True)
    out_resolved = out_dir.resolve()
    if _is_forbidden_zone_f(out_resolved):
        raise VectorZonalError("ZONE_VIOLATION", f"Resolved output directory enters Zone-F: {text}")
    return out_resolved


def _resolve_output(out_dir: Path, rel_name: str) -> Path:
    _reject_remote_uri(rel_name)
    rel_path = Path(rel_name)
    if ".." in rel_path.parts or rel_path.is_absolute():
        raise VectorZonalError(
            "ZONE_VIOLATION",
            f"Output path must be relative inside output directory: {rel_name}",
        )
    if _is_forbidden_zone_f(rel_path):
        raise VectorZonalError(
            "ZONE_VIOLATION",
            f"Writing inside forbidden Zone-F directory is denied: {rel_name}",
        )
    out_resolved = out_dir.resolve()
    if _is_forbidden_zone_f(out_resolved):
        raise VectorZonalError("ZONE_VIOLATION", "Output directory is inside forbidden Zone-F.")
    if out_dir.is_symlink():
        raise VectorZonalError("ZONE_VIOLATION", "Refusing symlinked output directory.")
    cursor = out_resolved
    for part in rel_path.parts:
        cursor = cursor / part
        if cursor.is_symlink():
            raise VectorZonalError("ZONE_VIOLATION", f"Refusing symlink target or ancestor: {rel_name}")
    target = out_resolved / rel_path
    target.parent.mkdir(parents=True, exist_ok=True)
    return target


def _safe_rel_path(path: Path, base: Path | None = None) -> str:
    if base is not None:
        try:
            return path.resolve().relative_to(base.resolve()).as_posix()
        except ValueError:
            pass
    return path.name


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def atomic_write_bytes(target: Path, data: bytes) -> Path:
    if _common is not None and hasattr(_common, "atomic_write_bytes"):
        return Path(_common.atomic_write_bytes(target, data))
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp = target.with_name(f"{target.name}.tmp.{os.getpid()}")
    with tmp.open("wb") as handle:
        handle.write(data)
        handle.flush()
        os.fsync(handle.fileno())
    os.replace(tmp, target)
    return target


def atomic_write_json(target: Path, payload: dict[str, Any]) -> Path:
    if _common is not None and hasattr(_common, "atomic_write_json"):
        return Path(_common.atomic_write_json(target, payload))
    encoded = json.dumps(payload, indent=2, sort_keys=True, allow_nan=False).encode("utf-8") + b"\n"
    return atomic_write_bytes(target, encoded)


def _utc_now_z() -> str:
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def emit_lineage_sidecar(
    out_dir: Path,
    parameters: dict[str, Any],
    inputs: list[dict[str, Any]],
    outputs: list[dict[str, Any]],
    checks: list[dict[str, Any]],
) -> Path:
    if _common is not None and hasattr(_common, "LineageRecorder"):
        recorder = _common.LineageRecorder(SKILL_ID, SKILL_VERSION, parameters)
        for item in inputs:
            recorder.record_input(
                Path(item["path"]),
                crs=item.get("crs"),
                unit=item.get("unit"),
                vertical_datum=item.get("vertical_datum"),
            )
        for item in outputs:
            health = dict(item["health"]) if isinstance(item.get("health"), dict) else {}
            if item.get("valid_fraction") is not None and "valid_fraction" not in health:
                health["valid_fraction"] = item["valid_fraction"]
            if item.get("stats") is not None and "stats" not in health:
                health["stats"] = item["stats"]
            recorder.record_output(
                Path(item["path"]),
                role=str(item.get("role", "artifact")),
                crs=item.get("crs"),
                unit=item.get("unit"),
                health=health if health else None,
                out_dir=out_dir,
            )
        for chk in checks:
            recorder.record_check(str(chk["rule_id"]), str(chk["status"]), str(chk["detail"]))
        return Path(recorder.flush_sidecar(out_dir))

    out_entries: list[dict[str, Any]] = []
    for item in outputs:
        p = Path(item["path"])
        health = item.get("health") if isinstance(item.get("health"), dict) else {}
        entry: dict[str, Any] = {
            "rel_path": _safe_rel_path(p, out_dir),
            "role": item.get("role", "artifact"),
            "sha256": _sha256_file(p) if p.is_file() else None,
            "size_bytes": p.stat().st_size if p.is_file() else None,
            "crs": item.get("crs"),
            "unit": item.get("unit"),
        }
        vf = item.get("valid_fraction", health.get("valid_fraction"))
        if vf is not None:
            entry["valid_fraction"] = vf
        st = item.get("stats", health.get("stats"))
        if st is not None:
            entry["stats"] = st
        out_entries.append(entry)

    payload: dict[str, Any] = {
        "schema_version": SIDECAR_SCHEMA,
        "skill_id": SKILL_ID,
        "skill_version": SKILL_VERSION,
        "generated_at_utc": _utc_now_z(),
        "parameters": parameters,
        "inputs": [
            {
                "rel_path": _safe_rel_path(Path(item["path"])),
                "sha256": _sha256_file(Path(item["path"])) if Path(item["path"]).is_file() else None,
                "size_bytes": Path(item["path"]).stat().st_size if Path(item["path"]).is_file() else None,
                "crs": item.get("crs"),
                "unit": item.get("unit"),
                "vertical_datum": item.get("vertical_datum"),
            }
            for item in inputs
        ],
        "outputs": out_entries,
        "qa_checks": checks,
    }
    raw = json.dumps(payload, indent=2, sort_keys=True, allow_nan=False).encode("utf-8") + b"\n"
    if len(raw) > MAX_SIDECAR_BYTES:
        raise VectorZonalError("SIDECAR_TOO_LARGE", f"Lineage sidecar exceeded {MAX_SIDECAR_BYTES} bytes")
    return atomic_write_bytes(out_dir / SIDECAR_FILENAME, raw)


def recommend_metric_epsg(centroid_lon: float, centroid_lat: float, lon_span_deg: float = 0.0) -> str:
    """Match EOStage physics_guard.rs metric/equal-area EPSG recommendation.

    - Normalizes longitude into ``[-180, 180)``.
    - Uses ``EPSG:3413`` (``lat >= 84``) and ``EPSG:3031`` (``lat <= -80``).
    - Uses ``EPSG:6933`` when ``|lon_span_deg| > 12`` or non-finite centroid.
    - Otherwise computes exact UTM zone ``EPSG:32601..32660`` / ``32701..32760``.
    """
    if not (math.isfinite(centroid_lon) and math.isfinite(centroid_lat)):
        return "EPSG:6933"
    lat = max(-90.0, min(90.0, float(centroid_lat)))
    if lat >= 84.0:
        return "EPSG:3413"
    if lat <= -80.0:
        return "EPSG:3031"
    if math.isfinite(lon_span_deg) and abs(lon_span_deg) > 12.0:
        return "EPSG:6933"
    norm_lon = ((float(centroid_lon) + 180.0) % 360.0) - 180.0
    zone = int(math.floor((norm_lon + 180.0) / 6.0)) + 1
    zone = max(1, min(60, zone))
    return f"EPSG:{32600 + zone if lat >= 0.0 else 32700 + zone}"


def parse_crs_string(crs_obj: Any) -> str:
    if crs_obj is None:
        return ""
    if isinstance(crs_obj, dict):
        props = crs_obj.get("properties")
        if isinstance(props, dict) and props.get("name"):
            return str(props["name"]).strip()
        return str(crs_obj.get("name", "")).strip()
    if hasattr(crs_obj, "to_string"):
        return str(crs_obj.to_string()).strip()
    return str(crs_obj).strip()


def is_geographic_crs(crs_obj: Any) -> bool:
    """Return True if CRS uses geographic angular degrees (e.g., EPSG:4326, EPSG:4979)."""
    if crs_obj is None:
        raise VectorZonalError("PHY-CRS-003", "Missing CRS on geospatial dataset.")
    if hasattr(crs_obj, "is_geographic") and not isinstance(crs_obj, (str, dict)):
        return bool(crs_obj.is_geographic)
    text = parse_crs_string(crs_obj)
    if not text:
        raise VectorZonalError("PHY-CRS-003", "Empty CRS string on geospatial dataset.")
    if pyproj is not None:
        try:
            parsed = pyproj.CRS.from_user_input(text)
            return bool(parsed.is_geographic)
        except Exception:
            pass
    upper = text.upper()
    # Projected WKT definitions embed GEOGCS[/BASEGEOGCRS[ for the base datum, so
    # check PROJCS[/PROJCRS[ BEFORE GEOGCS[/GEOGCRS[ to avoid false positives.
    if "PROJCS[" in upper or "PROJCRS[" in upper or "PROJECTEDCRS[" in upper:
        return False
    if "GEOGCS[" in upper or "GEOGCRS[" in upper or "GEOGRAPHICCRS[" in upper:
        return True
    lower = text.lower()
    if "+proj=longlat" in lower or "+proj=latlong" in lower:
        return True
    if "CRS84" in upper or "CRS:84" in upper:
        return True
    epsg_match = _EPSG_CODE_RE.search(text)
    if epsg_match:
        code = int(epsg_match.group(1))
        if code in KNOWN_GEOGRAPHIC_EPSG or 4000 <= code <= 4999:
            return True
        if code in KNOWN_PROJECTED_EPSG or 32601 <= code <= 32660 or 32701 <= code <= 32760:
            return False
        raise VectorZonalError("PHY-CRS-003", f"Unrecognized EPSG code in offline mode: EPSG:{code}")
    if _GEOGRAPHIC_NAME_RE.search(text):
        return True
    if 'UNIT["DEGREE"' in upper or 'UNIT["ANGLEUNIT"' in upper:
        return True
    raise VectorZonalError("PHY-CRS-003", f"Unrecognized CRS definition: {text}")


def require_metric_crs(
    crs_obj: Any,
    *,
    operation: str,
    centroid_lon: float | None = None,
    centroid_lat: float | None = None,
    lon_span_deg: float = 0.0,
) -> str:
    """Fail-closed PHY-CRS-001 guard refusing metric ops on geographic CRS."""
    crs_str = parse_crs_string(crs_obj)
    if not crs_str:
        raise VectorZonalError("PHY-CRS-003", f"Cannot perform metric '{operation}' without a valid CRS.")
    if is_geographic_crs(crs_obj):
        rec = (
            recommend_metric_epsg(centroid_lon, centroid_lat, lon_span_deg)
            if (centroid_lon is not None and centroid_lat is not None)
            else "EPSG:6933"
        )
        raise VectorZonalError(
            "PHY-CRS-001",
            f"Metric operation '{operation}' is refused on geographic degree CRS '{crs_str}'. "
            f"Reproject to a metric/equal-area CRS first (recommended: {rec}).",
        )
    return crs_str


def _is_nodata_value(value: float, nodata: float | None) -> bool:
    if not math.isfinite(value):
        return True
    if nodata is not None and math.isfinite(nodata):
        return value == nodata
    return False


def _percentile_sorted(sorted_vals: Sequence[float], pct: float) -> float:
    n = len(sorted_vals)
    if n == 0:
        raise ValueError("Cannot compute percentile of empty sequence")
    if n == 1:
        return float(sorted_vals[0])
    pos = (pct / 100.0) * (n - 1)
    lo = int(math.floor(pos))
    hi = int(math.ceil(pos))
    if lo == hi:
        return float(sorted_vals[lo])
    frac = pos - lo
    return float(sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac)


def _validate_integer_codes(values: Sequence[float]) -> list[int]:
    codes: list[int] = []
    for v in values:
        fv = float(v)
        rv = round(fv)
        if abs(fv - rv) > 1e-6:
            raise VectorZonalError(
                "PHY-CRS-005",
                f"Non-integer continuous value {fv} passed with categorical=True; "
                "refusing silent rounding of continuous data into class codes.",
            )
        codes.append(int(rv))
    return codes


def compute_zonal_stats(
    values: Sequence[float] | Any,
    *,
    nodata: float | None = None,
    categorical: bool = False,
) -> dict[str, Any]:
    """Compute zonal statistics with strict 0.0 vs NoData/NaN separation.

    - Physical 0.0 is ALWAYS counted as valid (tracked in ``zero_count``).
    - Explicit ``nodata``, ``NaN``, and ``+/-Inf`` are excluded.
    - When ``categorical=True``, continuous mean/std/sum are omitted and
      fractional floats are rejected (PHY-CRS-005).
    """
    if np is not None:
        arr = np.asarray(values, dtype=np.float64).ravel()
        total_count = int(arr.size)
        valid_mask = np.isfinite(arr)
        if nodata is not None and math.isfinite(nodata):
            valid_mask &= arr != float(nodata)
        valid_arr = arr[valid_mask]
        valid_count = int(valid_arr.size)
        nodata_count = total_count - valid_count
        zero_count = int(np.sum(valid_arr == 0.0)) if valid_count > 0 else 0
        valid_fraction = (valid_count / total_count) if total_count > 0 else 0.0
        if valid_count == 0:
            return _empty_zonal_result(total_count, nodata_count, categorical)
        if categorical:
            codes = _validate_integer_codes(valid_arr.tolist())
            return _categorical_zonal_result(
                codes, total_count, valid_count, nodata_count, zero_count, valid_fraction
            )
        mean_val = float(np.mean(valid_arr))
        std_val = float(np.std(valid_arr, ddof=1)) if valid_count > 1 else 0.0
        return {
            "status": "ok",
            "categorical": False,
            "total_count": total_count,
            "valid_count": valid_count,
            "nodata_count": nodata_count,
            "zero_count": zero_count,
            "valid_fraction": round(valid_fraction, 8),
            "mean": mean_val,
            "std": std_val,
            "median": float(np.percentile(valid_arr, 50)),
            "p5": float(np.percentile(valid_arr, 5)),
            "p95": float(np.percentile(valid_arr, 95)),
            "min": float(np.min(valid_arr)),
            "max": float(np.max(valid_arr)),
            "sum": float(np.sum(valid_arr)),
        }

    raw_list = [float(v) for v in values]
    total_count = len(raw_list)
    valid_vals = [v for v in raw_list if not _is_nodata_value(v, nodata)]
    valid_count = len(valid_vals)
    nodata_count = total_count - valid_count
    zero_count = sum(1 for v in valid_vals if v == 0.0)
    valid_fraction = (valid_count / total_count) if total_count > 0 else 0.0
    if valid_count == 0:
        return _empty_zonal_result(total_count, nodata_count, categorical)
    if categorical:
        codes = _validate_integer_codes(valid_vals)
        return _categorical_zonal_result(
            codes, total_count, valid_count, nodata_count, zero_count, valid_fraction
        )
    valid_vals.sort()
    mean_val = sum(valid_vals) / valid_count
    if valid_count > 1:
        var_val = sum((v - mean_val) ** 2 for v in valid_vals) / (valid_count - 1)
        std_val = math.sqrt(var_val)
    else:
        std_val = 0.0
    return {
        "status": "ok",
        "categorical": False,
        "total_count": total_count,
        "valid_count": valid_count,
        "nodata_count": nodata_count,
        "zero_count": zero_count,
        "valid_fraction": round(valid_fraction, 8),
        "mean": mean_val,
        "std": std_val,
        "median": _percentile_sorted(valid_vals, 50.0),
        "p5": _percentile_sorted(valid_vals, 5.0),
        "p95": _percentile_sorted(valid_vals, 95.0),
        "min": valid_vals[0],
        "max": valid_vals[-1],
        "sum": sum(valid_vals),
    }


def _empty_zonal_result(total_count: int, nodata_count: int, categorical: bool) -> dict[str, Any]:
    if categorical:
        return {
            "status": "all_nodata",
            "categorical": True,
            "total_count": total_count,
            "valid_count": 0,
            "nodata_count": nodata_count,
            "zero_count": 0,
            "valid_fraction": 0.0,
            "mode": None,
            "class_counts": {},
            "class_fractions": {},
        }
    return {
        "status": "all_nodata",
        "categorical": False,
        "total_count": total_count,
        "valid_count": 0,
        "nodata_count": nodata_count,
        "zero_count": 0,
        "valid_fraction": 0.0,
        "mean": None,
        "std": None,
        "median": None,
        "p5": None,
        "p95": None,
        "min": None,
        "max": None,
        "sum": None,
    }


def _categorical_zonal_result(
    codes: Sequence[int],
    total_count: int,
    valid_count: int,
    nodata_count: int,
    zero_count: int,
    valid_fraction: float,
) -> dict[str, Any]:
    counts: dict[int, int] = {}
    for code in codes:
        counts[code] = counts.get(code, 0) + 1
    mode_code = sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))[0][0]
    ordered_keys = sorted(counts.keys())
    return {
        "status": "ok",
        "categorical": True,
        "total_count": total_count,
        "valid_count": valid_count,
        "nodata_count": nodata_count,
        "zero_count": zero_count,
        "valid_fraction": round(valid_fraction, 8),
        "mode": int(mode_code),
        "class_counts": {str(k): counts[k] for k in ordered_keys},
        "class_fractions": {str(k): round(counts[k] / valid_count, 8) for k in ordered_keys},
    }


def compute_join_cardinality(left_count: int, matched_counts_per_left: Sequence[int]) -> dict[str, Any]:
    """Summarize spatial join cardinality to expose many-to-many multiplication."""
    if len(matched_counts_per_left) != left_count:
        raise ValueError("matched_counts_per_left length must equal left_count")
    unmatched = sum(1 for c in matched_counts_per_left if c == 0)
    one_to_one = sum(1 for c in matched_counts_per_left if c == 1)
    one_to_many = sum(1 for c in matched_counts_per_left if c > 1)
    total_rows = sum(matched_counts_per_left)
    return {
        "left_features": left_count,
        "output_rows": total_rows,
        "unmatched_left": unmatched,
        "one_to_one": one_to_one,
        "one_to_many": one_to_many,
        "row_expansion_ratio": round(total_rows / left_count, 6) if left_count > 0 else 0.0,
    }


def _point_in_ring(x: float, y: float, ring: Sequence[Sequence[float]]) -> bool:
    inside = False
    n = len(ring)
    if n < 3:
        return False
    j = n - 1
    for i in range(n):
        xi, yi = float(ring[i][0]), float(ring[i][1])
        xj, yj = float(ring[j][0]), float(ring[j][1])
        intersects = ((yi > y) != (yj > y)) and (x < (xj - xi) * (y - yi) / ((yj - yi) or 1e-30) + xi)
        if intersects:
            inside = not inside
        j = i
    return inside


def _point_in_polygon_geojson(x: float, y: float, coords: Sequence[Any]) -> bool:
    if not coords or not _point_in_ring(x, y, coords[0]):
        return False
    for hole in coords[1:]:
        if _point_in_ring(x, y, hole):
            return False
    return True


def _geometry_contains_point(geom: dict[str, Any], x: float, y: float) -> bool:
    gtype = geom.get("type")
    coords = geom.get("coordinates", [])
    if gtype == "Polygon":
        return _point_in_polygon_geojson(x, y, coords)
    if gtype == "MultiPolygon":
        return any(_point_in_polygon_geojson(x, y, poly) for poly in coords)
    return False


def _ring_area_planar(ring: Sequence[Sequence[float]]) -> float:
    n = len(ring)
    if n < 3:
        return 0.0
    total = 0.0
    for i in range(n):
        x1, y1 = float(ring[i][0]), float(ring[i][1])
        j = (i + 1) % n
        x2, y2 = float(ring[j][0]), float(ring[j][1])
        total += x1 * y2 - x2 * y1
    return abs(total) * 0.5


def compute_planar_polygon_area(geojson_geom: dict[str, Any], crs_obj: Any) -> float:
    """Compute planar polygon area strictly rejecting geographic degree CRS (PHY-CRS-001)."""
    require_metric_crs(crs_obj, operation="area")
    gtype = geojson_geom.get("type")
    coords = geojson_geom.get("coordinates", [])
    if gtype == "Polygon":
        outer = _ring_area_planar(coords[0]) if coords else 0.0
        holes = sum(_ring_area_planar(h) for h in coords[1:])
        return max(0.0, outer - holes)
    if gtype == "MultiPolygon":
        return sum(
            max(0.0, (_ring_area_planar(poly[0]) if poly else 0.0) - sum(_ring_area_planar(h) for h in poly[1:]))
            for poly in coords
        )
    raise VectorZonalError("UNSUPPORTED_GEOMETRY", f"Area requires Polygon/MultiPolygon, got {gtype}")


def run_geojson_point_sjoin_fallback(
    left_geojson: dict[str, Any],
    right_geojson: dict[str, Any],
    *,
    left_crs: Any,
    right_crs: Any,
) -> dict[str, Any]:
    """Stdlib-only Point-in-Polygon spatial join verifying matching CRS."""
    left_crs_str = parse_crs_string(left_crs)
    right_crs_str = parse_crs_string(right_crs)
    if not left_crs_str or not right_crs_str:
        raise VectorZonalError("PHY-CRS-003", "Both spatial join inputs require an explicit CRS.")
    if left_crs_str.upper() != right_crs_str.upper():
        raise VectorZonalError(
            "PHY-CRS-004",
            f"Spatial join CRS mismatch: left='{left_crs_str}', right='{right_crs_str}'. Reproject first.",
        )
    left_feats = left_geojson.get("features", [])
    right_feats = right_geojson.get("features", [])
    joined_features: list[dict[str, Any]] = []
    match_counts: list[int] = []
    for lfeat in left_feats:
        lgeom = lfeat.get("geometry") or {}
        if lgeom.get("type") != "Point":
            raise VectorZonalError(
                "OPTIONAL_DEP_MISSING",
                "General non-Point stdlib spatial join requires geopandas and shapely>=2.0.",
            )
        px, py = float(lgeom["coordinates"][0]), float(lgeom["coordinates"][1])
        matches = 0
        for ridx, rfeat in enumerate(right_feats):
            rgeom = rfeat.get("geometry") or {}
            if _geometry_contains_point(rgeom, px, py):
                matches += 1
                merged_props = dict(lfeat.get("properties") or {})
                for k, v in (rfeat.get("properties") or {}).items():
                    merged_props[f"right_{k}" if k in merged_props else k] = v
                merged_props["_right_index"] = ridx
                joined_features.append(
                    {"type": "Feature", "geometry": lgeom, "properties": merged_props}
                )
        match_counts.append(matches)
    cardinality = compute_join_cardinality(len(left_feats), match_counts)
    return {
        "crs": left_crs_str,
        "cardinality": cardinality,
        "features": joined_features,
    }


def _require_geopandas() -> Any:
    if gpd is None or shapely is None:
        raise VectorZonalError(
            "OPTIONAL_DEP_MISSING",
            "This operation requires 'geopandas' and 'shapely>=2.0' in the active Python environment.",
        )
    return gpd


def _require_rasterio() -> Any:
    if rasterio is None or _rio_mask is None:
        raise VectorZonalError(
            "OPTIONAL_DEP_MISSING",
            "GeoTIFF zonal statistics require 'rasterio' in the active Python environment.",
        )
    return rasterio


def _atomic_write_geojson(gdf: Any, target: Path) -> Path:
    tmp = target.with_name(f"{target.name}.tmp.{os.getpid()}")
    gdf.to_file(tmp, driver="GeoJSON")
    os.replace(tmp, target)
    return target


def projected_linear_unit_factor_to_meters(crs_obj: Any) -> float:
    """Return conversion factor from projected CRS linear units to meters (1.0 for meters)."""
    if crs_obj is None:
        raise VectorZonalError("PHY-CRS-003", "Missing CRS when inspecting linear units.")
    # Prefer pyproj when installed
    if pyproj is not None:
        try:
            parsed = crs_obj if isinstance(crs_obj, pyproj.CRS) else pyproj.CRS.from_user_input(parse_crs_string(crs_obj))
            if parsed.axis_info:
                factor = parsed.axis_info[0].unit_conversion_factor
                if factor is not None and math.isfinite(float(factor)) and float(factor) > 0.0:
                    return float(factor)
        except Exception:
            pass
    # rasterio.crs.CRS exposes linear_units_factor -> (unit_name, factor_to_m)
    luf = getattr(crs_obj, "linear_units_factor", None)
    if isinstance(luf, (tuple, list)) and len(luf) == 2:
        try:
            factor = float(luf[1])
            if math.isfinite(factor) and factor > 0.0:
                return factor
        except (TypeError, ValueError):
            pass
    text = parse_crs_string(crs_obj)
    if not text:
        raise VectorZonalError("PHY-CRS-003", "Empty CRS when inspecting linear units.")
    # Strip embedded GEOGCS/BASEGEOGCRS/GEOGCRS blocks before reading WKT linear UNIT[..., factor]
    upper = text.upper()
    # Look for the last UNIT["...", <factor>] in a projected WKT definition
    unit_matches = re.findall(r'UNIT\s*\[\s*"([^"]+)"\s*,\s*([0-9.eE+-]+)\s*[\],]', text, flags=re.IGNORECASE)
    if unit_matches and ("PROJCS[" in upper or "PROJCRS[" in upper or "PROJECTEDCRS[" in upper):
        last_name, last_factor_str = unit_matches[-1]
        if "DEGREE" not in last_name.upper():
            factor = float(last_factor_str)
            if math.isfinite(factor) and factor > 0.0:
                return factor
    lower = text.lower()
    if any(tok in lower for tok in ("us survey foot", "us_survey_foot", "foot_us", "ftus", "survey foot", "+units=us-ft")):
        return 1200.0 / 3937.0
    if any(tok in lower for tok in ("international foot", "foot", "+units=ft")):
        return 0.3048
    if "+to_meter=" in lower:
        m = re.search(r"\+to_meter=([0-9.eE+-]+)", lower)
        if m:
            factor = float(m.group(1))
            if math.isfinite(factor) and factor > 0.0:
                return factor
    return 1.0


def compute_buffer_distance_and_area_scale(distance_m: float, crs_obj: Any) -> tuple[float, float, float]:
    """Return ``(native_distance, unit_factor_to_m, area_to_m2_scale)`` for metric buffers."""
    if not math.isfinite(distance_m) or distance_m < 0.0:
        raise VectorZonalError("INVALID_DISTANCE", f"Buffer distance must be finite and >= 0, got {distance_m}.")
    factor = projected_linear_unit_factor_to_meters(crs_obj)
    if not math.isfinite(factor) or factor <= 0.0:
        raise VectorZonalError("PHY-CRS-003", f"Invalid linear unit conversion factor: {factor}.")
    return (float(distance_m) / factor, factor, factor * factor)


def extract_in_polygon_pixels(band_data: Any, inside_mask: Any) -> Any:
    """Select ALL in-polygon pixels (preserving in-zone NoData/NaN for valid_fraction)."""
    if np is not None:
        arr = np.asarray(band_data, dtype=np.float64)
        mask = np.asarray(inside_mask, dtype=bool)
        if arr.shape != mask.shape:
            raise VectorZonalError("PHY-CRS-004", f"Band shape {arr.shape} != polygon mask shape {mask.shape}.")
        return arr[mask]
    out: list[float] = []
    for row_v, row_m in zip(band_data, inside_mask):
        for v, m in zip(row_v, row_m):
            if bool(m):
                out.append(float(v))
    return out


def _cmd_zonal(args: argparse.Namespace) -> int:
    zones_path = resolve_input_path(args.zones)
    raster_path = resolve_input_path(args.raster)
    out_dir = resolve_output_dir(args.out_dir)
    gp = _require_geopandas()
    rio = _require_rasterio()

    zones = gp.read_file(zones_path)
    if zones.crs is None:
        raise VectorZonalError("PHY-CRS-003", f"Zones dataset has no CRS: {zones_path.name}")
    orig_zones_crs = parse_crs_string(zones.crs)
    invalid_before = int((~zones.geometry.is_valid).sum())
    invalid_repaired = 0
    if invalid_before > 0 and args.repair_invalid:
        zones["geometry"] = zones.geometry.make_valid()
        invalid_repaired = invalid_before - int((~zones.geometry.is_valid).sum())

    records: list[dict[str, Any]] = []
    with rio.open(raster_path) as src:
        if src.crs is None:
            raise VectorZonalError("PHY-CRS-003", f"Raster has no CRS: {raster_path.name}")
        if not (1 <= args.band <= src.count):
            raise VectorZonalError(
                "INVALID_BAND",
                f"Band index {args.band} is out of range [1, {src.count}] for {raster_path.name}.",
            )
        if zones.crs != src.crs:
            zones = zones.to_crs(src.crs)
        nodata = src.nodata
        raster_crs_str = parse_crs_string(src.crs)
        for idx, row in zones.iterrows():
            geom = row.geometry
            zone_id = row[args.zone_id_field] if args.zone_id_field and args.zone_id_field in zones.columns else idx
            if geom is None or geom.is_empty:
                stats = _empty_zonal_result(0, 0, args.categorical)
            else:
                try:
                    clipped, clipped_transform = _rio_mask(
                        src, [geom.__geo_interface__], crop=True, filled=True, indexes=args.band
                    )
                except ValueError as exc:
                    if "do not overlap" in str(exc).lower():
                        stats = _empty_zonal_result(0, 0, args.categorical)
                    else:
                        raise
                else:
                    if _rio_geometry_mask is None:
                        raise VectorZonalError(
                            "OPTIONAL_DEP_MISSING",
                            "GeoTIFF zonal statistics require 'rasterio.features.geometry_mask'.",
                        )
                    # Compute polygon membership independently so in-zone NoData/NaN pixels remain
                    # in total_count, nodata_count, and valid_fraction (only outside pixels excluded).
                    inside_mask = _rio_geometry_mask(
                        [geom.__geo_interface__],
                        out_shape=clipped.shape,
                        transform=clipped_transform,
                        invert=True,
                    )
                    inside = extract_in_polygon_pixels(clipped, inside_mask)
                    stats = compute_zonal_stats(inside, nodata=nodata, categorical=args.categorical)
            rec: dict[str, Any] = {"zone_id": str(zone_id), "unit": args.unit}
            rec.update(stats)
            records.append(rec)

    summary = {
        "skill_id": SKILL_ID,
        "skill_version": SKILL_VERSION,
        "mode": "zonal",
        "categorical": bool(args.categorical),
        "unit": args.unit,
        "crs": raster_crs_str,
        "zones_input_crs": orig_zones_crs,
        "invalid_geometries_before": invalid_before,
        "invalid_geometries_repaired": invalid_repaired,
        "zone_count": len(records),
        "zones": records,
    }
    json_path = atomic_write_json(_resolve_output(out_dir, "zonal_stats.json"), summary)
    csv_path = _resolve_output(out_dir, "zonal_stats.csv")
    fieldnames = sorted({k for r in records for k in r.keys() if not isinstance(r[k], dict)})
    tmp_csv = csv_path.with_name(f"{csv_path.name}.tmp.{os.getpid()}")
    with tmp_csv.open("w", encoding="utf-8", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=fieldnames, extrasaction="ignore")
        writer.writeheader()
        for r in records:
            writer.writerow({k: r.get(k) for k in fieldnames})
        handle.flush()
        os.fsync(handle.fileno())
    os.replace(tmp_csv, csv_path)

    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "zonal", "band": args.band, "categorical": bool(args.categorical), "unit": args.unit},
        inputs=[
            {"path": str(zones_path), "crs": orig_zones_crs},
            {"path": str(raster_path), "crs": raster_crs_str, "unit": args.unit},
        ],
        outputs=[
            {"path": str(json_path), "role": "zonal_summary_json", "crs": raster_crs_str, "unit": args.unit},
            {"path": str(csv_path), "role": "zonal_summary_csv", "crs": raster_crs_str, "unit": args.unit},
        ],
        checks=[
            {"rule_id": "PHY-CRS-003", "status": "passed", "detail": f"Verified CRS {raster_crs_str}"},
            {
                "rule_id": "PHY-CRS-005",
                "status": "passed",
                "detail": "categorical mode/proportions" if args.categorical else "continuous summary stats",
            },
        ],
    )
    print(f"Wrote zonal stats for {len(records)} zones to {json_path.name}")
    return 0


def _cmd_buffer(args: argparse.Namespace) -> int:
    in_path = resolve_input_path(args.input)
    out_dir = resolve_output_dir(args.out_dir)
    gp = _require_geopandas()
    gdf = gp.read_file(in_path)
    if gdf.crs is None:
        raise VectorZonalError("PHY-CRS-003", f"Input vector has no CRS: {in_path.name}")
    orig_crs = parse_crs_string(gdf.crs)
    reprojected_to: str | None = None
    if is_geographic_crs(gdf.crs):
        minx, miny, maxx, maxy = gdf.total_bounds
        rec = recommend_metric_epsg((minx + maxx) * 0.5, (miny + maxy) * 0.5, maxx - minx)
        if not args.auto_reproject:
            raise VectorZonalError(
                "PHY-CRS-001",
                f"Refusing metric buffer on geographic CRS '{orig_crs}'. Pass --auto-reproject to use {rec}.",
            )
        gdf = gdf.to_crs(rec)
        reprojected_to = rec
    used_crs = parse_crs_string(gdf.crs)
    native_distance, linear_unit_to_m, area_to_m2_scale = compute_buffer_distance_and_area_scale(
        float(args.distance_m), gdf.crs
    )
    gdf["geometry"] = gdf.geometry.buffer(native_distance)
    gdf["buffer_area_m2"] = gdf.geometry.area * area_to_m2_scale
    out_vec = _atomic_write_geojson(gdf, _resolve_output(out_dir, "buffered.geojson"))
    meta_path = atomic_write_json(
        _resolve_output(out_dir, "buffer_meta.json"),
        {
            "skill_id": SKILL_ID,
            "skill_version": SKILL_VERSION,
            "mode": "buffer",
            "distance_m": float(args.distance_m),
            "distance_native_units": native_distance,
            "linear_unit_to_m": linear_unit_to_m,
            "source_crs": orig_crs,
            "output_crs": used_crs,
            "auto_reprojected_to": reprojected_to,
            "feature_count": int(len(gdf)),
        },
    )
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "buffer", "distance_m": float(args.distance_m), "auto_reproject": bool(args.auto_reproject)},
        inputs=[{"path": str(in_path), "crs": orig_crs}],
        outputs=[
            {"path": str(out_vec), "role": "buffered_vector", "crs": used_crs, "unit": "m"},
            {"path": str(meta_path), "role": "buffer_meta", "crs": used_crs, "unit": "m"},
        ],
        checks=[{"rule_id": "PHY-CRS-001", "status": "passed", "detail": f"Metric buffer executed in {used_crs}"}],
    )
    print(f"Wrote buffered vector ({used_crs}) to {out_vec.name}")
    return 0


def _cmd_sjoin(args: argparse.Namespace) -> int:
    left_path = resolve_input_path(args.left)
    right_path = resolve_input_path(args.right)
    out_dir = resolve_output_dir(args.out_dir)
    gp = _require_geopandas()
    left = gp.read_file(left_path)
    right = gp.read_file(right_path)
    if left.crs is None or right.crs is None:
        raise VectorZonalError("PHY-CRS-003", "Both spatial join inputs must declare a CRS.")
    orig_right_crs = parse_crs_string(right.crs)
    invalid_left = int((~left.geometry.is_valid).sum())
    invalid_right = int((~right.geometry.is_valid).sum())
    if args.repair_invalid:
        if invalid_left:
            left["geometry"] = left.geometry.make_valid()
        if invalid_right:
            right["geometry"] = right.geometry.make_valid()
    if left.crs != right.crs:
        right = right.to_crs(left.crs)
    left = left.copy()
    left["_eo_left_idx"] = range(len(left))
    joined = gp.sjoin(left, right, how="left", predicate=args.predicate)
    counts_by_left = joined.groupby("_eo_left_idx")["index_right"].apply(lambda s: int(s.notna().sum()))
    cardinality = compute_join_cardinality(len(left), [int(counts_by_left.get(i, 0)) for i in range(len(left))])
    joined = joined.drop(columns=["_eo_left_idx"])
    out_vec = _atomic_write_geojson(joined, _resolve_output(out_dir, "sjoin_result.geojson"))
    meta_path = atomic_write_json(
        _resolve_output(out_dir, "sjoin_meta.json"),
        {
            "skill_id": SKILL_ID,
            "skill_version": SKILL_VERSION,
            "mode": "sjoin",
            "predicate": args.predicate,
            "crs": parse_crs_string(left.crs),
            "right_input_crs": orig_right_crs,
            "invalid_left_before": invalid_left,
            "invalid_right_before": invalid_right,
            "repaired": bool(args.repair_invalid),
            "cardinality": cardinality,
        },
    )
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "sjoin", "predicate": args.predicate, "repair_invalid": bool(args.repair_invalid)},
        inputs=[
            {"path": str(left_path), "crs": parse_crs_string(left.crs)},
            {"path": str(right_path), "crs": orig_right_crs},
        ],
        outputs=[
            {"path": str(out_vec), "role": "sjoin_vector", "crs": parse_crs_string(left.crs)},
            {"path": str(meta_path), "role": "sjoin_meta", "crs": parse_crs_string(left.crs)},
        ],
        checks=[{"rule_id": "PHY-CRS-004", "status": "passed", "detail": "Matching CRS verified before join"}],
    )
    print(f"Wrote spatial join result ({cardinality['output_rows']} rows) to {out_vec.name}")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Offline CRS-safe vector operations and zonal statistics.")
    sub = parser.add_subparsers(dest="command", required=True)

    p_zonal = sub.add_parser("zonal", help="Raster-to-polygon zonal statistics.")
    p_zonal.add_argument("--zones", required=True)
    p_zonal.add_argument("--raster", required=True)
    p_zonal.add_argument("--band", type=int, default=1)
    p_zonal.add_argument("--zone-id-field", default="")
    p_zonal.add_argument("--unit", default="unknown")
    p_zonal.add_argument("--categorical", action="store_true")
    p_zonal.add_argument("--repair-invalid", action="store_true")
    p_zonal.add_argument("--out-dir", required=True)
    p_zonal.set_defaults(func=_cmd_zonal)

    p_buf = sub.add_parser("buffer", help="Metric buffer with PHY-CRS-001 guard.")
    p_buf.add_argument("--input", required=True)
    p_buf.add_argument("--distance-m", type=float, required=True)
    p_buf.add_argument("--auto-reproject", action="store_true")
    p_buf.add_argument("--out-dir", required=True)
    p_buf.set_defaults(func=_cmd_buffer)

    p_join = sub.add_parser("sjoin", help="Topology-checked spatial join.")
    p_join.add_argument("--left", required=True)
    p_join.add_argument("--right", required=True)
    p_join.add_argument("--predicate", default="intersects")
    p_join.add_argument("--repair-invalid", action="store_true")
    p_join.add_argument("--out-dir", required=True)
    p_join.set_defaults(func=_cmd_sjoin)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    configure_utf8_io()
    assert_offline_environment()
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
