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

REMOTE_URI_PREFIXES = (
    "/vsi",
    "http://",
    "https://",
    "ftp://",
    "s3://",
    "gs://",
    "az://",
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

ELLIPSOIDAL_TOKENS = ("ELLIPSOID", "WGS84_ELLIPSOID", "EPSG:4979", "4979", "GNSS", "ITRF")
ORTHOMETRIC_TOKENS = ("EGM2008", "EGM08", "EGM96", "EPSG:3855", "3855", "EPSG:5773", "5773", "GEOID", "ORTHOMETRIC", "MSL")


class GeodeticQAError(RuntimeError):
    """Structured fail-closed error for geodetic/physical QA validation."""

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
        return dict(_common.assert_offline_environment())
    proj_net = os.environ.get("PROJ_NETWORK", "OFF").strip().upper()
    if proj_net == "ON":
        raise GeodeticQAError(
            "PHY-VDATUM-003",
            "PROJ_NETWORK=ON violates offline execution contract; set PROJ_NETWORK=OFF.",
        )
    return {"PROJ_NETWORK": proj_net}


def _reject_remote_uri(raw: str | Path) -> str:
    text = str(raw).strip()
    lowered = text.lower()
    for prefix in REMOTE_URI_PREFIXES:
        if lowered.startswith(prefix):
            raise GeodeticQAError("OFFLINE_REMOTE_URI", f"Remote URI is forbidden offline: {text}")
    return text


def _resolve_output(out_dir: Path, rel_name: str) -> Path:
    if ".." in Path(rel_name).parts or Path(rel_name).is_absolute():
        raise GeodeticQAError("ZONE_VIOLATION", f"Output path must be relative: {rel_name}")
    if ".eostage" in [p.lower() for p in Path(rel_name).parts]:
        raise GeodeticQAError("ZONE_VIOLATION", f"Writing inside .eostage is denied: {rel_name}")
    target = out_dir.resolve() / rel_name
    if target.is_symlink():
        raise GeodeticQAError("ZONE_VIOLATION", f"Refusing symlink target: {rel_name}")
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
        "generated_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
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


def classify_vertical_datum(datum_label: str | None) -> str:
    """Classify a vertical datum descriptor as ``ellipsoidal``, ``orthometric``, or ``unknown``."""
    if not datum_label or not str(datum_label).strip():
        return "unknown"
    upper = str(datum_label).strip().upper()
    if any(tok in upper for tok in ORTHOMETRIC_TOKENS):
        return "orthometric"
    if any(tok in upper for tok in ELLIPSOIDAL_TOKENS):
        return "ellipsoidal"
    return "unknown"


def check_vertical_datum_compatibility(
    datum_a: str | None,
    datum_b: str | None,
    *,
    geoid_undulation_m: float | None = None,
) -> dict[str, Any]:
    """Check WGS84 ellipsoidal vs EGM2008/EGM96 orthometric compatibility (PHY-VDATUM-001/002)."""
    cls_a = classify_vertical_datum(datum_a)
    cls_b = classify_vertical_datum(datum_b)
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
            "geoid_undulation_m": geoid_undulation_m,
            "detail": (
                f"Vertical datum mismatch: '{datum_a}' ({cls_a}) vs '{datum_b}' ({cls_b}). "
                "Apply h_ellipsoidal = H_orthometric + N_geoid before differencing or geocoding."
            ),
        }
    return {
        "rule_id": "PHY-VDATUM-001",
        "status": "passed",
        "datum_a": datum_a,
        "datum_b": datum_b,
        "classification": cls_a,
        "detail": f"Compatible {cls_a} vertical datums.",
    }


def ellipsoidal_to_orthometric(h_ellipsoidal_m: float, geoid_undulation_m: float) -> float:
    """Convert WGS84 ellipsoidal height ``h`` to orthometric height ``H = h - N``."""
    return float(h_ellipsoidal_m) - float(geoid_undulation_m)


def orthometric_to_ellipsoidal(h_orthometric_m: float, geoid_undulation_m: float) -> float:
    """Convert orthometric height ``H`` to WGS84 ellipsoidal height ``h = H + N``."""
    return float(h_orthometric_m) + float(geoid_undulation_m)


def phase_rad_to_mm(
    phase_rad: float,
    wavelength_m: float,
    *,
    direction: str = "away_positive",
) -> float:
    """Convert unwrapped InSAR phase (rad) to LOS displacement (mm) via ``lambda / (4 * pi)``."""
    if wavelength_m <= 0 or not math.isfinite(wavelength_m):
        raise GeodeticQAError("INVALID_WAVELENGTH", f"wavelength_m must be finite and positive, got {wavelength_m}.")
    mag_mm = (float(phase_rad) * float(wavelength_m) * 1000.0) / (4.0 * math.pi)
    if direction == "toward_sensor":
        return -mag_mm
    return mag_mm


def normalize_unit(value: float, from_unit: str, to_unit: str, *, wavelength_m: float | None = None) -> float:
    """Normalize length (``m``/``cm``/``mm``/``km``), rate (``mm/yr``/``m/yr``), or phase (``rad``->``mm``)."""
    fu = from_unit.strip().lower()
    tu = to_unit.strip().lower()
    if fu == tu:
        return float(value)
    if fu == "rad" and tu in LENGTH_TO_MM:
        if wavelength_m is None:
            raise GeodeticQAError("MISSING_WAVELENGTH", "Converting rad to displacement requires wavelength_m.")
        disp_mm = phase_rad_to_mm(value, wavelength_m)
        return disp_mm / LENGTH_TO_MM[tu]
    if fu in LENGTH_TO_MM and tu in LENGTH_TO_MM:
        return float(value) * (LENGTH_TO_MM[fu] / LENGTH_TO_MM[tu])
    if fu in RATE_TO_MM_YR and tu in RATE_TO_MM_YR:
        return float(value) * (RATE_TO_MM_YR[fu] / RATE_TO_MM_YR[tu])
    if fu == "db" and tu == "linear_power":
        return 10.0 ** (float(value) / 10.0)
    if fu == "linear_power" and tu == "db":
        if value <= 0:
            raise GeodeticQAError("PHY-SAR-003", "Linear power must be strictly positive to convert to dB.")
        return 10.0 * math.log10(float(value))
    raise GeodeticQAError("UNSUPPORTED_UNIT_CONVERSION", f"Cannot convert '{from_unit}' -> '{to_unit}'.")


def project_los_to_vertical(
    d_los: float,
    incidence_deg: float,
    *,
    sigma_los: float | None = None,
    heading_deg: float | None = None,
    assumed_horizontal_east: float = 0.0,
    assumed_horizontal_north: float = 0.0,
) -> dict[str, Any]:
    """Single-track LOS-to-vertical projection with variance and horizontal-bias sensitivity."""
    if not (0.0 <= incidence_deg < 85.0):
        raise GeodeticQAError("PHY-SAR-001", f"Incidence angle {incidence_deg} deg is outside valid range [0, 85).")
    theta = math.radians(incidence_deg)
    cos_t = math.cos(theta)
    d_up = float(d_los) / cos_t
    out: dict[str, Any] = {
        "d_up": d_up,
        "incidence_deg": float(incidence_deg),
        "amplification_factor": 1.0 / cos_t,
    }
    if sigma_los is not None:
        out["sigma_up"] = abs(float(sigma_los)) / cos_t
    if heading_deg is not None:
        alpha = math.radians(heading_deg)
        tan_t = math.tan(theta)
        # First-order bias in vertical estimate from unmodeled horizontal displacement
        bias_up = -tan_t * math.cos(alpha) * assumed_horizontal_east + tan_t * math.sin(alpha) * assumed_horizontal_north
        out["horizontal_bias_up"] = bias_up
    return out


def _matrix_2x2_cond_2norm(a11: float, a12: float, a21: float, a22: float) -> float:
    """Exact 2-norm condition number kappa_2(A) = sigma_max / sigma_min for a 2x2 matrix."""
    # Eigenvalues of A^T A = [[p, q], [q, r]]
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
) -> dict[str, Any]:
    """Solve dual-track Ascending + Descending 2D ``(d_E, d_U)`` with conditioning check.

    Forward model (satellite look vector from ground toward sensor, zero d_N):
        d_LOS = -sin(theta) * cos(alpha) * d_E + cos(theta) * d_U
    """
    ta, aa = math.radians(inc_asc_deg), math.radians(heading_asc_deg)
    td, ad = math.radians(inc_desc_deg), math.radians(heading_desc_deg)
    a11, a12 = -math.sin(ta) * math.cos(aa), math.cos(ta)
    a21, a22 = -math.sin(td) * math.cos(ad), math.cos(td)
    det = a11 * a22 - a12 * a21
    cond = _matrix_2x2_cond_2norm(a11, a12, a21, a22)
    if abs(det) < 1e-12 or not math.isfinite(cond) or cond > max_condition_number:
        raise GeodeticQAError(
            "PHY-SAR-001",
            f"Ill-conditioned Asc/Desc 2D decomposition (det={det:.4e}, cond={cond:.2f} > {max_condition_number}). "
            "Do not average or invert nearly collinear LOS geometries.",
        )
    d_east = (a22 * float(d_los_asc) - a12 * float(d_los_desc)) / det
    d_up = (-a21 * float(d_los_asc) + a11 * float(d_los_desc)) / det
    return {
        "d_east": d_east,
        "d_up": d_up,
        "condition_number": cond,
        "determinant": det,
        "matrix": [[a11, a12], [a21, a22]],
    }


def compute_cos_lat_weighted_mean(
    values: Sequence[float],
    latitudes_deg: Sequence[float],
) -> dict[str, Any]:
    """Compute spherical ``cos(lat)`` area-weighted mean vs unweighted mean (PHY-CRS-002)."""
    if len(values) != len(latitudes_deg):
        raise GeodeticQAError("SHAPE_MISMATCH", "values and latitudes_deg must have equal length.")
    valid_pairs = [
        (float(v), float(lat))
        for v, lat in zip(values, latitudes_deg)
        if math.isfinite(float(v)) and math.isfinite(float(lat)) and -90.0 <= float(lat) <= 90.0
    ]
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

    # 1. Vertical datum pair check
    vpair = spec.get("vertical_datums")
    if isinstance(vpair, dict):
        findings.append(
            check_vertical_datum_compatibility(
                vpair.get("datum_a"),
                vpair.get("datum_b"),
                geoid_undulation_m=vpair.get("geoid_undulation_m"),
            )
        )

    # 2. SAR Asc/Desc geometry check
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

    # 3. SAR dB vs linear-power check
    if spec.get("averaging_db_directly"):
        findings.append(
            {
                "rule_id": "PHY-SAR-003",
                "status": "block",
                "detail": "Arithmetic averaging of logarithmic dB backscatter is invalid; convert to linear power first.",
            }
        )

    # 4. Geographic grid cos(lat) check
    lat_grid = spec.get("lat_weighted_mean")
    if isinstance(lat_grid, dict) and "values" in lat_grid and "latitudes_deg" in lat_grid:
        findings.append(compute_cos_lat_weighted_mean(lat_grid["values"], lat_grid["latitudes_deg"]))

    has_block = any(f.get("status") == "block" for f in findings)
    return {
        "skill_id": SKILL_ID,
        "skill_version": SKILL_VERSION,
        "passed": not has_block,
        "finding_count": len(findings),
        "findings": findings,
    }


def _cmd_audit(args: argparse.Namespace) -> int:
    spec_path = Path(_reject_remote_uri(args.spec))
    out_dir = Path(_reject_remote_uri(args.out_dir))
    out_dir.mkdir(parents=True, exist_ok=True)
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
    print(json.dumps({"phase_rad": args.rad, "wavelength_m": args.wavelength_m, "displacement_mm": mm}, sort_keys=True))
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
