#!/usr/bin/env python3
"""Offline geodetic reference frame, InSAR geometry, and physical unit QA validator.

Designed for EOStage managed geo_compute workers with pure Python stdlib core
and graceful fallback when `_eostage_common`, `numpy`, or `pyproj` are absent.

Zero network, subprocess, or unsafe deserialization imports.
"""

from __future__ import annotations

import argparse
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

SKILL_ID = "geodetic-qa-units"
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

# Canonical wavelength defaults (meters)
RADAR_WAVELENGTH_M: dict[str, float] = {
    "c_band_s1": 0.05546576,
    "l_band_alos2": 0.236057,
    "l_band_nisar": 0.238403,
    "x_band_tsx": 0.0310666,
}

# Length unit multipliers to millimeters
LENGTH_TO_MM: dict[str, float] = {
    "mm": 1.0,
    "cm": 10.0,
    "m": 1000.0,
    "km": 1_000_000.0,
}

RATE_TO_MM_YR: dict[str, float] = {
    "mm/yr": 1.0,
    "mm/y": 1.0,
    "mm/a": 1.0,
    "cm/yr": 10.0,
    "cm/y": 10.0,
    "m/yr": 1000.0,
    "m/y": 1000.0,
    "m/a": 1000.0,
}

_EPSG_CODE_RE = re.compile(r"(?i)\bepsg(?::[0-9.]+)?:{1,2}\s*(\d+)\b")
_REALIZATION_PATTERNS: tuple[tuple[str, str, re.Pattern[str]], ...] = (
    ("orthometric", "EGM2008", re.compile(r"(?i)\b(?:egm2008|egm08)\b")),
    ("orthometric", "EGM96", re.compile(r"(?i)\begm96\b")),
    ("orthometric", "NAVD88", re.compile(r"(?i)\bnavd88\b")),
    ("ellipsoidal", "ITRF", re.compile(r"(?i)\bitrf\d*\b")),
    ("ellipsoidal", "GNSS", re.compile(r"(?i)\bgnss\b")),
    ("ellipsoidal", "WGS84", re.compile(r"(?i)\bwgs[_\s]?84[_\s]?ellipsoid\b|\bellipsoid(?:al)?\b")),
)
_EPSG_DATUM_MAP: dict[int, tuple[str, str]] = {
    3855: ("orthometric", "EGM2008"),
    5773: ("orthometric", "EGM96"),
    5703: ("orthometric", "NAVD88"),
    4979: ("ellipsoidal", "WGS84"),
}


class GeodeticQAError(RuntimeError):
    """Structured fail-closed error for geodetic/physical QA validation."""

    def __init__(self, rule_id: str, message: str) -> None:
        super().__init__(f"[{rule_id}] {message}")
        self.rule_id = rule_id
        self.message = message


def _require_finite(value: float, label: str) -> float:
    fv = float(value)
    if not math.isfinite(fv):
        raise GeodeticQAError("NON_FINITE_INPUT", f"{label} must be finite, got {value}.")
    return fv


def _validate_look_side(look_side: str) -> str:
    side = look_side.strip().lower()
    if side not in ("right", "left"):
        raise GeodeticQAError(
            "PHY-SAR-001",
            f"Unsupported SAR look_side '{look_side}'. Expected 'right' or 'left'.",
        )
    return side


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
            raise GeodeticQAError("PHY-VDATUM-003", str(exc)) from exc
    proj_net = os.environ.get("PROJ_NETWORK", "OFF").strip().upper()
    if proj_net in {"ON", "1", "TRUE", "YES"}:
        raise GeodeticQAError(
            "PHY-VDATUM-003",
            "PROJ_NETWORK must be OFF for deterministic offline execution.",
        )
    curl_exts = os.environ.get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS", "NONE").strip().upper()
    if curl_exts not in {"", "NONE"}:
        raise GeodeticQAError(
            "PHY-VDATUM-003",
            "CPL_VSIL_CURL_ALLOWED_EXTENSIONS must be NONE or empty for offline execution.",
        )
    return {"PROJ_NETWORK": proj_net, "CPL_VSIL_CURL_ALLOWED_EXTENSIONS": curl_exts or "NONE"}


def _reject_remote_uri(raw: str | Path) -> str:
    text = str(raw).strip()
    if any(ord(ch) < 32 for ch in text):
        raise GeodeticQAError("OFFLINE_REMOTE_URI", "Input path contains forbidden control characters.")
    lowered = text.lower()
    for marker in REMOTE_URI_MARKERS:
        if marker in lowered:
            raise GeodeticQAError("OFFLINE_REMOTE_URI", f"Remote or VSI URI is forbidden offline: {text}")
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
            raise GeodeticQAError("ZONE_VIOLATION", str(exc)) from exc
    mounts = _load_mounts_map()
    parts = Path(text).parts
    if parts and parts[0] in mounts:
        base = mounts[parts[0]]
        rel_tail = Path(*parts[1:]) if len(parts) > 1 else Path(".")
        if ".." in rel_tail.parts:
            raise GeodeticQAError("ZONE_VIOLATION", f"Path traversal is forbidden: {text}")
        candidate = base / rel_tail
    else:
        candidate = Path(text)
    if _is_forbidden_zone_f(candidate):
        raise GeodeticQAError("ZONE_VIOLATION", f"Reading from forbidden Zone-F path is denied: {text}")
    return candidate


def resolve_output_dir(raw: str | Path) -> Path:
    text = _reject_remote_uri(raw)
    p = Path(text)
    if ".." in p.parts:
        raise GeodeticQAError("ZONE_VIOLATION", f"Output directory traversal is forbidden: {text}")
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
            raise GeodeticQAError("ZONE_VIOLATION", str(exc)) from exc
    if parts and parts[0] == "Zone-W":
        out_base = Path(os.environ.get("EOSTAGE_OUTPUTS_DIR", str(Path.cwd() / "outputs")))
        out_dir = out_base / target_arg
    else:
        out_dir = p
    if _is_forbidden_zone_f(out_dir):
        raise GeodeticQAError("ZONE_VIOLATION", f"Writing inside forbidden Zone-F directory is denied: {text}")
    if out_dir.is_symlink():
        raise GeodeticQAError("ZONE_VIOLATION", f"Refusing symlinked output directory: {text}")
    out_dir.mkdir(parents=True, exist_ok=True)
    out_resolved = out_dir.resolve()
    if _is_forbidden_zone_f(out_resolved):
        raise GeodeticQAError("ZONE_VIOLATION", f"Resolved output directory enters Zone-F: {text}")
    return out_resolved


def _resolve_output(out_dir: Path, rel_name: str) -> Path:
    _reject_remote_uri(rel_name)
    rel_path = Path(rel_name)
    if ".." in rel_path.parts or rel_path.is_absolute():
        raise GeodeticQAError("ZONE_VIOLATION", f"Output path must be relative: {rel_name}")
    if _is_forbidden_zone_f(rel_path):
        raise GeodeticQAError("ZONE_VIOLATION", f"Writing inside forbidden Zone-F is denied: {rel_name}")
    out_resolved = out_dir.resolve()
    if _is_forbidden_zone_f(out_resolved) or out_dir.is_symlink():
        raise GeodeticQAError("ZONE_VIOLATION", "Output directory is forbidden or symlinked.")
    cursor = out_resolved
    for part in rel_path.parts:
        cursor = cursor / part
        if cursor.is_symlink():
            raise GeodeticQAError("ZONE_VIOLATION", f"Refusing symlink target or ancestor: {rel_name}")
    target = out_resolved / rel_path
    target.parent.mkdir(parents=True, exist_ok=True)
    return target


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
    raw = json.dumps(payload, indent=2, sort_keys=True, allow_nan=False).encode("utf-8") + b"\n"
    return atomic_write_bytes(target, raw)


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
            recorder.record_output(
                Path(item["path"]),
                role=str(item.get("role", "artifact")),
                crs=item.get("crs"),
                unit=item.get("unit"),
            )
        for chk in checks:
            recorder.record_check(str(chk["rule_id"]), str(chk["status"]), str(chk["detail"]))
        return Path(recorder.flush_sidecar(out_dir))

    payload: dict[str, Any] = {
        "schema_version": SIDECAR_SCHEMA,
        "skill_id": SKILL_ID,
        "skill_version": SKILL_VERSION,
        "generated_at_utc": _utc_now_z(),
        "parameters": parameters,
        "inputs": [
            {
                "rel_path": Path(item["path"]).name,
                "sha256": _sha256_file(Path(item["path"])) if Path(item["path"]).is_file() else None,
                "size_bytes": Path(item["path"]).stat().st_size if Path(item["path"]).is_file() else None,
                "crs": item.get("crs"),
                "unit": item.get("unit"),
                "vertical_datum": item.get("vertical_datum"),
            }
            for item in inputs
        ],
        "outputs": [
            {
                "rel_path": Path(item["path"]).name,
                "role": item.get("role", "artifact"),
                "sha256": _sha256_file(Path(item["path"])) if Path(item["path"]).is_file() else None,
                "size_bytes": Path(item["path"]).stat().st_size if Path(item["path"]).is_file() else None,
                "crs": item.get("crs"),
                "unit": item.get("unit"),
            }
            for item in outputs
        ],
        "qa_checks": checks,
    }
    raw = json.dumps(payload, indent=2, sort_keys=True, allow_nan=False).encode("utf-8") + b"\n"
    if len(raw) > MAX_SIDECAR_BYTES:
        raise GeodeticQAError("SIDECAR_TOO_LARGE", f"Sidecar exceeded {MAX_SIDECAR_BYTES} bytes")
    return atomic_write_bytes(out_dir / SIDECAR_FILENAME, raw)


def parse_vertical_datum(datum_label: str | None) -> dict[str, str]:
    """Return ``{"family": ..., "realization": ...}`` using word-bounded matching."""
    if not datum_label or not str(datum_label).strip():
        return {"family": "unknown", "realization": "unknown"}
    text = str(datum_label).strip()
    for epsg_match in _EPSG_CODE_RE.finditer(text):
        code = int(epsg_match.group(1))
        if code in _EPSG_DATUM_MAP:
            fam, real = _EPSG_DATUM_MAP[code]
            return {"family": fam, "realization": real}
    for fam, real, pattern in _REALIZATION_PATTERNS:
        if pattern.search(text):
            return {"family": fam, "realization": real}
    upper = text.upper()
    if re.search(r"\b(?:GEOID|ORTHOMETRIC|MSL)\b", upper):
        return {"family": "orthometric", "realization": "unknown"}
    if re.search(r"\bWGS[_\s]?84\b", upper):
        return {"family": "ellipsoidal", "realization": "WGS84"}
    return {"family": "unknown", "realization": "unknown"}


def classify_vertical_datum(datum_label: str | None) -> str:
    """Classify a vertical datum descriptor as ``ellipsoidal``, ``orthometric``, or ``unknown``."""
    return parse_vertical_datum(datum_label)["family"]


def check_vertical_datum_compatibility(
    datum_a: str | None,
    datum_b: str | None,
    *,
    geoid_undulation_m: float | None = None,
) -> dict[str, Any]:
    """Check WGS84 ellipsoidal vs EGM2008/EGM96/NAVD88 compatibility (PHY-VDATUM-001/002)."""
    if geoid_undulation_m is not None:
        _require_finite(geoid_undulation_m, "geoid_undulation_m")
    info_a = parse_vertical_datum(datum_a)
    info_b = parse_vertical_datum(datum_b)
    cls_a, real_a = info_a["family"], info_a["realization"]
    cls_b, real_b = info_b["family"], info_b["realization"]
    if cls_a == "unknown" or cls_b == "unknown":
        return {
            "rule_id": "PHY-VDATUM-002",
            "status": "warn",
            "datum_a": datum_a,
            "datum_b": datum_b,
            "detail": "Missing or unrecognized vertical datum on at least one input; cannot verify alignment.",
        }
    if cls_a != cls_b:
        return {
            "rule_id": "PHY-VDATUM-001",
            "status": "block",
            "datum_a": datum_a,
            "datum_b": datum_b,
            "classification_a": cls_a,
            "classification_b": cls_b,
            "realization_a": real_a,
            "realization_b": real_b,
            "geoid_undulation_m": geoid_undulation_m,
            "detail": (
                f"Vertical datum mismatch: '{datum_a}' ({cls_a}/{real_a}) vs '{datum_b}' ({cls_b}/{real_b}). "
                "Apply h_ellipsoidal = H_orthometric + N_geoid before differencing or geocoding."
            ),
        }
    if cls_a == "orthometric" and real_a != "unknown" and real_b != "unknown" and real_a != real_b:
        return {
            "rule_id": "PHY-VDATUM-002",
            "status": "warn",
            "datum_a": datum_a,
            "datum_b": datum_b,
            "classification_a": cls_a,
            "classification_b": cls_b,
            "realization_a": real_a,
            "realization_b": real_b,
            "detail": (
                f"Cross-geoid orthometric mismatch: {real_a} vs {real_b} can differ by +/-1-3 m over relief. "
                "Convert both DEMs to a single vertical datum before differencing."
            ),
        }
    return {
        "rule_id": "PHY-VDATUM-001",
        "status": "passed",
        "datum_a": datum_a,
        "datum_b": datum_b,
        "classification": cls_a,
        "realization_a": real_a,
        "realization_b": real_b,
        "detail": f"Compatible {cls_a} vertical datums ({real_a} / {real_b}).",
    }


def ellipsoidal_to_orthometric(h_ellipsoidal_m: float, geoid_undulation_m: float) -> float:
    """Convert WGS84 ellipsoidal height ``h`` to orthometric height ``H = h - N``."""
    return _require_finite(h_ellipsoidal_m, "h_ellipsoidal_m") - _require_finite(
        geoid_undulation_m, "geoid_undulation_m"
    )


def orthometric_to_ellipsoidal(h_orthometric_m: float, geoid_undulation_m: float) -> float:
    """Convert orthometric height ``H`` to WGS84 ellipsoidal height ``h = H + N``."""
    return _require_finite(h_orthometric_m, "h_orthometric_m") + _require_finite(
        geoid_undulation_m, "geoid_undulation_m"
    )


def phase_rad_to_mm(
    phase_rad: float,
    wavelength_m: float,
    *,
    direction: str = "away_positive",
) -> float:
    """Convert unwrapped InSAR phase (rad) to LOS displacement (mm) via ``lambda / (4 * pi)``."""
    rad = _require_finite(phase_rad, "phase_rad")
    lam = _require_finite(wavelength_m, "wavelength_m")
    if lam <= 0:
        raise GeodeticQAError("INVALID_WAVELENGTH", f"wavelength_m must be finite and positive, got {wavelength_m}.")
    mag_mm = (rad * lam * 1000.0) / (4.0 * math.pi)
    if direction == "toward_sensor":
        return -mag_mm
    return mag_mm


def normalize_unit(value: float, from_unit: str, to_unit: str, *, wavelength_m: float | None = None) -> float:
    """Normalize length (``m``/``cm``/``mm``/``km``), rate (``mm/yr``/``m/yr``), or phase (``rad``->``mm``)."""
    fv = _require_finite(value, "value")
    fu = from_unit.strip().lower()
    tu = to_unit.strip().lower()
    if fu == tu:
        return fv
    if fu == "rad" and tu in LENGTH_TO_MM:
        if wavelength_m is None:
            raise GeodeticQAError("MISSING_WAVELENGTH", "Converting rad to displacement requires wavelength_m.")
        disp_mm = phase_rad_to_mm(fv, wavelength_m)
        return disp_mm / LENGTH_TO_MM[tu]
    if fu in LENGTH_TO_MM and tu in LENGTH_TO_MM:
        return fv * (LENGTH_TO_MM[fu] / LENGTH_TO_MM[tu])
    if fu in RATE_TO_MM_YR and tu in RATE_TO_MM_YR:
        return fv * (RATE_TO_MM_YR[fu] / RATE_TO_MM_YR[tu])
    if fu == "db" and tu == "linear_power":
        return 10.0 ** (fv / 10.0)
    if fu == "linear_power" and tu == "db":
        if fv <= 0:
            raise GeodeticQAError("PHY-SAR-003", "Linear power must be strictly positive to convert to dB.")
        return 10.0 * math.log10(fv)
    raise GeodeticQAError("UNSUPPORTED_UNIT_CONVERSION", f"Cannot convert '{from_unit}' -> '{to_unit}'.")


def project_los_to_vertical(
    d_los: float,
    incidence_deg: float,
    *,
    sigma_los: float | None = None,
    heading_deg: float | None = None,
    assumed_horizontal_east: float = 0.0,
    assumed_horizontal_north: float = 0.0,
    look_side: str = "right",
) -> dict[str, Any]:
    """Single-track LOS-to-vertical projection assuming ``toward_sensor_positive`` LOS.

    For right-looking SAR (Sentinel-1, ALOS-2, TSX): ``look_side='right'``.
    For left-looking SAR (NISAR): ``look_side='left'`` (flips horizontal look sign).
    """
    los_val = _require_finite(d_los, "d_los")
    inc = _require_finite(incidence_deg, "incidence_deg")
    side = _validate_look_side(look_side)
    if not (0.0 <= inc < 85.0):
        raise GeodeticQAError("PHY-SAR-001", f"Incidence angle {inc} deg is outside valid range [0, 85).")
    theta = math.radians(inc)
    cos_t = math.cos(theta)
    d_up = los_val / cos_t
    out: dict[str, Any] = {
        "d_up": d_up,
        "incidence_deg": inc,
        "amplification_factor": 1.0 / cos_t,
        "look_side": side,
        "los_sign_convention": "toward_sensor_positive",
    }
    if sigma_los is not None:
        sig = _require_finite(sigma_los, "sigma_los")
        if sig < 0.0:
            raise GeodeticQAError("INVALID_UNCERTAINTY", f"sigma_los must be non-negative, got {sig}.")
        out["sigma_up"] = sig / cos_t
    if heading_deg is not None:
        hd = _require_finite(heading_deg, "heading_deg")
        he = _require_finite(assumed_horizontal_east, "assumed_horizontal_east")
        hn = _require_finite(assumed_horizontal_north, "assumed_horizontal_north")
        alpha = math.radians(hd)
        tan_t = math.tan(theta)
        look_sign = 1.0 if side == "right" else -1.0
        bias_up = look_sign * (-tan_t * math.cos(alpha) * he + tan_t * math.sin(alpha) * hn)
        out["horizontal_bias_up"] = bias_up
    return out


def _matrix_2x2_cond_2norm(a11: float, a12: float, a21: float, a22: float) -> float:
    p = a11 * a11 + a21 * a21
    q = a11 * a12 + a21 * a22
    r = a12 * a12 + a22 * a22
    tr = p + r
    disc = math.sqrt(max(0.0, (p - r) ** 2 + 4.0 * q * q))
    lam_max = 0.5 * (tr + disc)
    lam_min = 0.5 * (tr - disc)
    if lam_min <= 1e-18:
        return math.inf
    return math.sqrt(lam_max / lam_min)


def decompose_asc_desc_2d(
    d_los_asc: float,
    inc_asc_deg: float,
    heading_asc_deg: float,
    d_los_desc: float,
    inc_desc_deg: float,
    heading_desc_deg: float,
    *,
    max_condition_number: float = 20.0,
    look_side: str = "right",
    look_side_asc: str | None = None,
    look_side_desc: str | None = None,
) -> dict[str, Any]:
    """Solve dual-track Ascending + Descending 2D ``(d_E, d_U)`` with conditioning check.

    Assumes ``toward_sensor_positive`` LOS displacement (zero ``d_N``):
    - Right-looking (Sentinel-1, ALOS-2, TSX): ``d_LOS = -sin(theta)*cos(alpha)*d_E + cos(theta)*d_U``
    - Left-looking (NISAR): ``d_LOS = +sin(theta)*cos(alpha)*d_E + cos(theta)*d_U``
    """
    da = _require_finite(d_los_asc, "d_los_asc")
    dd = _require_finite(d_los_desc, "d_los_desc")
    ia = _require_finite(inc_asc_deg, "inc_asc_deg")
    id_ = _require_finite(inc_desc_deg, "inc_desc_deg")
    ha = _require_finite(heading_asc_deg, "heading_asc_deg")
    hd = _require_finite(heading_desc_deg, "heading_desc_deg")
    side_a = _validate_look_side(look_side_asc if look_side_asc is not None else look_side)
    side_d = _validate_look_side(look_side_desc if look_side_desc is not None else look_side)
    sign_a = 1.0 if side_a == "right" else -1.0
    sign_d = 1.0 if side_d == "right" else -1.0

    ta, aa = math.radians(ia), math.radians(ha)
    td, ad = math.radians(id_), math.radians(hd)
    a11, a12 = -sign_a * math.sin(ta) * math.cos(aa), math.cos(ta)
    a21, a22 = -sign_d * math.sin(td) * math.cos(ad), math.cos(td)
    det = a11 * a22 - a12 * a21
    cond = _matrix_2x2_cond_2norm(a11, a12, a21, a22)
    if abs(det) < 1e-12 or not math.isfinite(cond) or cond > max_condition_number:
        raise GeodeticQAError(
            "PHY-SAR-001",
            f"Ill-conditioned Asc/Desc 2D decomposition (det={det:.4e}, cond={cond:.2f} > {max_condition_number}). "
            "Do not average or invert nearly collinear LOS geometries.",
        )
    d_east = (a22 * da - a12 * dd) / det
    d_up = (-a21 * da + a11 * dd) / det
    return {
        "d_east": d_east,
        "d_up": d_up,
        "condition_number": cond,
        "determinant": det,
        "look_side_asc": side_a,
        "look_side_desc": side_d,
        "los_sign_convention": "toward_sensor_positive",
        "matrix": [[a11, a12], [a21, a22]],
    }


def compute_cos_lat_weighted_mean(
    values: Sequence[float],
    latitudes_deg: Sequence[float],
) -> dict[str, Any]:
    """Compute spherical ``cos(lat)`` area-weighted mean vs unweighted mean (PHY-CRS-002)."""
    if len(values) != len(latitudes_deg):
        raise GeodeticQAError("SHAPE_MISMATCH", "values and latitudes_deg must have equal length.")
    valid_pairs: list[tuple[float, float]] = []
    for raw_v, raw_lat in zip(values, latitudes_deg):
        lat = float(raw_lat)
        if math.isfinite(lat) and abs(lat) > 90.0:
            raise GeodeticQAError(
                "PHY-CRS-002",
                f"Latitude {lat} deg is outside valid range [-90, 90]. "
                "Check whether longitudes or projected coordinates were passed.",
            )
        v = float(raw_v)
        if math.isfinite(v) and math.isfinite(lat):
            valid_pairs.append((v, lat))
    if not valid_pairs:
        raise GeodeticQAError("PHY-OPT-003", "ALL_NODATA: no valid (value, lat) pairs.")
    weights = [max(0.0, math.cos(math.radians(lat))) for _, lat in valid_pairs]
    w_sum = sum(weights)
    if w_sum <= 0.0:
        raise GeodeticQAError("PHY-CRS-002", "Sum of cos(lat) weights is zero (pure polar points).")
    unweighted = sum(v for v, _ in valid_pairs) / len(valid_pairs)
    weighted = sum(v * w for (v, _), w in zip(valid_pairs, weights)) / w_sum
    rel_bias_pct = (abs(unweighted - weighted) / abs(weighted) * 100.0) if abs(weighted) > 1e-12 else 0.0
    return {
        "weighted_mean": weighted,
        "unweighted_mean": unweighted,
        "absolute_bias": unweighted - weighted,
        "relative_bias_pct": rel_bias_pct,
        "valid_count": len(valid_pairs),
        "rule_id": "PHY-CRS-002",
        "status": "warn" if rel_bias_pct > 2.0 else "passed",
    }


def run_qa_audit(spec: dict[str, Any]) -> dict[str, Any]:
    """Evaluate a declarative geodetic QA specification and return structured findings."""
    findings: list[dict[str, Any]] = []

    vpair = spec.get("vertical_datums")
    if isinstance(vpair, dict):
        findings.append(
            check_vertical_datum_compatibility(
                vpair.get("datum_a"),
                vpair.get("datum_b"),
                geoid_undulation_m=vpair.get("geoid_undulation_m"),
            )
        )

    sar = spec.get("sar_geometry")
    if isinstance(sar, dict):
        if sar.get("naive_los_average"):
            findings.append(
                {
                    "rule_id": "PHY-SAR-001",
                    "status": "block",
                    "detail": "Naive averaging of Ascending and Descending LOS rasters is physically invalid.",
                }
            )
        if {"d_los_asc", "inc_asc_deg", "heading_asc_deg", "d_los_desc", "inc_desc_deg", "heading_desc_deg"} <= set(sar.keys()):
            try:
                decomp = decompose_asc_desc_2d(
                    float(sar["d_los_asc"]),
                    float(sar["inc_asc_deg"]),
                    float(sar["heading_asc_deg"]),
                    float(sar["d_los_desc"]),
                    float(sar["inc_desc_deg"]),
                    float(sar["heading_desc_deg"]),
                    look_side=str(sar.get("look_side", "right")),
                    look_side_asc=sar.get("look_side_asc"),
                    look_side_desc=sar.get("look_side_desc"),
                )
                findings.append(
                    {
                        "rule_id": "PHY-SAR-001",
                        "status": "passed",
                        "detail": f"Asc/Desc 2D decomposition well-conditioned (kappa={decomp['condition_number']:.2f}).",
                        "result": decomp,
                    }
                )
            except GeodeticQAError as exc:
                findings.append({"rule_id": exc.rule_id, "status": "block", "detail": exc.message})

    if spec.get("averaging_db_directly"):
        findings.append(
            {
                "rule_id": "PHY-SAR-003",
                "status": "block",
                "detail": "Arithmetic averaging of logarithmic dB backscatter is invalid; convert to linear power first.",
            }
        )

    lat_grid = spec.get("lat_weighted_mean")
    if isinstance(lat_grid, dict) and "values" in lat_grid and "latitudes_deg" in lat_grid:
        try:
            findings.append(compute_cos_lat_weighted_mean(lat_grid["values"], lat_grid["latitudes_deg"]))
        except GeodeticQAError as exc:
            findings.append({"rule_id": exc.rule_id, "status": "block", "detail": exc.message})

    if not findings:
        findings.append(
            {
                "rule_id": "EMPTY_QA_SPEC",
                "status": "block",
                "detail": "QA specification contained zero recognized check sections (vertical_datums, sar_geometry, averaging_db_directly, lat_weighted_mean).",
            }
        )

    has_block = any(f.get("status") == "block" for f in findings)
    return {
        "skill_id": SKILL_ID,
        "skill_version": SKILL_VERSION,
        "passed": not has_block,
        "finding_count": len(findings),
        "findings": findings,
    }


def _cmd_audit(args: argparse.Namespace) -> int:
    spec_path = resolve_input_path(args.spec)
    out_dir = resolve_output_dir(args.out_dir)
    spec = json.loads(spec_path.read_text(encoding="utf-8"))
    report = run_qa_audit(spec)
    report_path = atomic_write_json(_resolve_output(out_dir, "geodetic_qa_report.json"), report)
    checks = [
        {"rule_id": str(f.get("rule_id", "QA")), "status": str(f.get("status", "info")), "detail": str(f.get("detail", ""))}
        for f in report["findings"]
    ]
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "audit"},
        inputs=[{"path": str(spec_path)}],
        outputs=[{"path": str(report_path), "role": "geodetic_qa_report_json"}],
        checks=checks,
    )
    print(f"Wrote {report_path.name} (passed={report['passed']}, findings={report['finding_count']})")
    return 0 if report["passed"] else 2


def _cmd_convert_phase(args: argparse.Namespace) -> int:
    mm = phase_rad_to_mm(args.rad, args.wavelength_m, direction=args.direction)
    print(
        json.dumps(
            {
                "phase_rad": args.rad,
                "wavelength_m": args.wavelength_m,
                "direction": args.direction,
                "displacement_mm": mm,
            },
            sort_keys=True,
            allow_nan=False,
        )
    )
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Offline geodetic & physical QA validator.")
    sub = parser.add_subparsers(dest="command", required=True)

    p_aud = sub.add_parser("audit", help="Run geodetic QA checks on a JSON spec.")
    p_aud.add_argument("--spec", required=True)
    p_aud.add_argument("--out-dir", required=True)
    p_aud.set_defaults(func=_cmd_audit)

    p_ph = sub.add_parser("convert-phase", help="Convert unwrapped phase (rad) to mm.")
    p_ph.add_argument("--rad", type=float, required=True)
    p_ph.add_argument("--wavelength-m", type=float, default=RADAR_WAVELENGTH_M["c_band_s1"])
    p_ph.add_argument("--direction", choices=("away_positive", "toward_sensor"), default="away_positive")
    p_ph.set_defaults(func=_cmd_convert_phase)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    configure_utf8_io()
    assert_offline_environment()
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
