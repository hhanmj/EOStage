#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 EOStage Contributors
# SPDX-License-Identifier: Apache-2.0
"""100% offline tropospheric cross-check script (NetworkPolicy::Deny safe).

Compares staged ARCO-ERA5 ZTD profiles against staged GACOS `.ztd`/`.ztd.rsc`
maps (or JSON summaries) and MintPy time-series residuals.

Security guarantee: ZERO network imports, ZERO subprocess, ZERO eval/exec/pickle.
Optional dependencies (`numpy`, `h5py`, `matplotlib`) degrade gracefully.
"""

from __future__ import annotations

import argparse
import json
import math
from pathlib import Path
import struct
from typing import Any

STRATIFIED_RISK_MM = 15.0
OUTLIER_THRESHOLD_MM = 25.0
MAX_GACOS_ZTD_BYTES = 256 * 1024 * 1024


# ---------------------------------------------------------------------------
# Pure-stdlib statistics (no numpy required)
# ---------------------------------------------------------------------------

def _validate_paired(a: list[float], b: list[float], label: str) -> None:
    if len(a) != len(b) or not a:
        raise ValueError(f"{label}: paired arrays must be non-empty and have equal length")
    if any(not math.isfinite(x) for x in a) or any(not math.isfinite(y) for y in b):
        raise ValueError(f"{label}: paired arrays must contain only finite numbers")


def pearson_r(xs: list[float], ys: list[float]) -> float | None:
    """Compute Pearson correlation coefficient r, or None when variance is zero."""
    _validate_paired(xs, ys, "pearson_r")
    if len(xs) < 2:
        return None
    if max(xs) == min(xs) or max(ys) == min(ys):
        return None
    mx = sum(xs) / len(xs)
    my = sum(ys) / len(ys)
    dx2 = sum((x - mx) ** 2 for x in xs)
    dy2 = sum((y - my) ** 2 for y in ys)
    floor_x = (1e-12 * max(1.0, abs(mx))) ** 2 * len(xs)
    floor_y = (1e-12 * max(1.0, abs(my))) ** 2 * len(ys)
    if dx2 <= floor_x or dy2 <= floor_y:
        return None
    denom = math.sqrt(dx2 * dy2)
    if denom <= 0.0:
        return None
    cov = sum((x - mx) * (y - my) for x, y in zip(xs, ys))
    r_val = cov / denom
    return max(-1.0, min(1.0, r_val))


def rmse_mm(reference: list[float], candidate: list[float]) -> float:
    """Compute root-mean-square error in millimeters."""
    _validate_paired(reference, candidate, "rmse_mm")
    mse = sum((c - r) ** 2 for r, c in zip(reference, candidate)) / len(reference)
    return math.sqrt(mse)


def mean_bias_mm(reference: list[float], candidate: list[float]) -> float:
    """Compute mean bias (candidate - reference) in millimeters."""
    _validate_paired(reference, candidate, "mean_bias_mm")
    return sum(c - r for r, c in zip(reference, candidate)) / len(reference)


def stratified_gradient_mm_km(
    elevations_m: list[float],
    ztd_mm: list[float],
) -> dict[str, Any]:
    """Fit linear vertical delay gradient dZTD/dz (mm/km) via OLS."""
    _validate_paired(elevations_m, ztd_mm, "stratified_gradient_mm_km")
    elev_km = [z / 1000.0 for z in elevations_m]
    relief_km = max(elev_km) - min(elev_km)
    if len(elev_km) < 2:
        return {
            "gradient_mm_km": 0.0,
            "intercept_mm": round(ztd_mm[0], 4),
            "relief_km": 0.0,
            "stratified_delay_mm": 0.0,
            "risk_flag": "LOW",
        }
    mx = sum(elev_km) / len(elev_km)
    my = sum(ztd_mm) / len(ztd_mm)
    var_x = sum((x - mx) ** 2 for x in elev_km)
    floor_x = (1e-12 * max(1.0, abs(mx))) ** 2 * len(elev_km)
    if max(elev_km) == min(elev_km) or var_x <= floor_x:
        return {
            "gradient_mm_km": 0.0,
            "intercept_mm": round(my, 4),
            "relief_km": round(relief_km, 4),
            "stratified_delay_mm": 0.0,
            "risk_flag": "LOW",
        }
    cov_xy = sum((x - mx) * (y - my) for x, y in zip(elev_km, ztd_mm))
    slope = cov_xy / var_x
    intercept = my - slope * mx
    est_delay = abs(slope) * relief_km
    return {
        "gradient_mm_km": round(slope, 4),
        "intercept_mm": round(intercept, 4),
        "relief_km": round(relief_km, 4),
        "stratified_delay_mm": round(est_delay, 4),
        "risk_flag": "STRATIFIED_TROPO_HIGH" if est_delay > STRATIFIED_RISK_MM else "LOW",
    }


# ---------------------------------------------------------------------------
# Offline GACOS .ztd / .ztd.rsc Reader
# ---------------------------------------------------------------------------

def parse_gacos_rsc(rsc_text: str) -> dict[str, Any]:
    """Parse GACOS ROI_PAC-style .ztd.rsc metadata into typed fields."""
    meta: dict[str, Any] = {}
    for line in rsc_text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        parts = stripped.split(None, 1)
        if len(parts) != 2:
            continue
        key, val = parts[0].upper(), parts[1].strip()
        if key in {"WIDTH", "FILE_LENGTH"}:
            meta[key] = int(val)
        elif key in {"X_FIRST", "Y_FIRST", "X_STEP", "Y_STEP"}:
            meta[key] = float(val)
        else:
            meta[key] = val
    for required in ("WIDTH", "FILE_LENGTH", "X_FIRST", "Y_FIRST", "X_STEP", "Y_STEP"):
        if required not in meta:
            raise ValueError(f"GACOS .ztd.rsc missing required key {required!r}")
    if meta["WIDTH"] <= 0 or meta["FILE_LENGTH"] <= 0:
        raise ValueError("GACOS raster dimensions must be positive")
    for key in ("X_FIRST", "Y_FIRST", "X_STEP", "Y_STEP"):
        if not math.isfinite(meta[key]):
            raise ValueError(f"GACOS .ztd.rsc key {key!r} must be finite")
    if meta["X_STEP"] == 0.0 or meta["Y_STEP"] == 0.0:
        raise ValueError("GACOS .ztd.rsc X_STEP and Y_STEP must be non-zero")
    return meta


def read_gacos_ztd_grid(
    ztd_path: Path,
    rsc_path: Path | None = None,
    *,
    max_bytes: int = MAX_GACOS_ZTD_BYTES,
) -> tuple[list[list[float]], dict[str, Any]]:
    """Read a GACOS little-endian float32 .ztd binary grid (values in meters)."""
    actual_rsc = rsc_path if rsc_path is not None else ztd_path.with_suffix(ztd_path.suffix + ".rsc")
    meta = parse_gacos_rsc(actual_rsc.read_text(encoding="utf-8"))
    width = int(meta["WIDTH"])
    height = int(meta["FILE_LENGTH"])
    expected_bytes = width * height * 4
    if expected_bytes > max_bytes:
        raise ValueError(
            f"GACOS .ztd expected size {expected_bytes} exceeds limit of {max_bytes} bytes"
        )
    actual_size = ztd_path.stat().st_size
    if actual_size != expected_bytes:
        raise ValueError(
            f"GACOS .ztd byte size mismatch: expected {expected_bytes} bytes ({width}x{height}x4), got {actual_size}"
        )
    raw = ztd_path.read_bytes()
    if len(raw) != expected_bytes:
        raise ValueError(
            f"GACOS .ztd byte size mismatch: expected {expected_bytes} bytes ({width}x{height}x4), got {len(raw)}"
        )
    values = struct.unpack(f"<{width * height}f", raw)
    grid = [list(values[r * width : (r + 1) * width]) for r in range(height)]
    return grid, meta


def sample_gacos_ztd_mm(
    grid_m: list[list[float]],
    meta: dict[str, Any],
    lat_deg: float,
    lon_deg: float,
) -> float:
    """Nearest-neighbor sample a GACOS .ztd grid (meters) and return ZTD in mm."""
    x_first = float(meta["X_FIRST"])
    y_first = float(meta["Y_FIRST"])
    x_step = float(meta["X_STEP"])
    y_step = float(meta["Y_STEP"])
    width = int(meta["WIDTH"])
    height = int(meta["FILE_LENGTH"])
    col = int(round((lon_deg - x_first) / x_step))
    row = int(round((lat_deg - y_first) / y_step))
    if not (0 <= col < width and 0 <= row < height):
        raise ValueError(
            f"Coordinate ({lat_deg}, {lon_deg}) is outside GACOS grid bounds"
        )
    val_m = grid_m[row][col]
    if not math.isfinite(val_m):
        raise ValueError(f"Non-finite GACOS ZTD value at row={row}, col={col}")
    return val_m * 1000.0


# ---------------------------------------------------------------------------
# Cross-Check Engine
# ---------------------------------------------------------------------------

def crosscheck_series(
    era5_ztd_mm: list[float],
    gacos_ztd_mm: list[float],
    *,
    epochs: list[str] | None = None,
    elevations_m: list[float] | None = None,
    spatial_profile: dict[str, Any] | None = None,
    mintpy_residuals_mm: list[float] | None = None,
    incidence_angle_deg: float | None = None,
    outlier_threshold_mm: float = OUTLIER_THRESHOLD_MM,
) -> dict[str, Any]:
    """Compare epoch-aligned ARCO-ERA5 and GACOS ZTD series (plus optional MintPy residuals)."""
    _validate_paired(era5_ztd_mm, gacos_ztd_mm, "crosscheck_series")
    n = len(era5_ztd_mm)
    labels = epochs if epochs is not None else [f"epoch_{i}" for i in range(n)]
    if len(labels) != n:
        raise ValueError("epochs length must match ZTD series length")

    diffs = [g - e for e, g in zip(era5_ztd_mm, gacos_ztd_mm)]
    outliers = [
        {"epoch": labels[i], "delta_gacos_minus_era5_mm": round(diffs[i], 4)}
        for i in range(n)
        if abs(diffs[i]) > outlier_threshold_mm
    ]

    r_val = pearson_r(era5_ztd_mm, gacos_ztd_mm)
    report: dict[str, Any] = {
        "epoch_count": n,
        "pearson_r": round(r_val, 6) if r_val is not None else None,
        "bias_gacos_minus_era5_mm": round(mean_bias_mm(era5_ztd_mm, gacos_ztd_mm), 4),
        "rmse_mm": round(rmse_mm(era5_ztd_mm, gacos_ztd_mm), 4),
        "max_abs_diff_mm": round(max(abs(d) for d in diffs), 4),
        "outlier_threshold_mm": float(outlier_threshold_mm),
        "outliers": outliers,
        "outlier_count": len(outliers),
    }

    if incidence_angle_deg is not None:
        if not math.isfinite(incidence_angle_deg) or not (0.0 <= incidence_angle_deg < 85.0):
            raise ValueError("incidence_angle_deg must be within [0, 85)")
        cos_theta = math.cos(math.radians(incidence_angle_deg))
        report["incidence_angle_deg"] = float(incidence_angle_deg)
        report["los_rmse_mm"] = round(report["rmse_mm"] / cos_theta, 4)

    if elevations_m is not None:
        report["era5_stratification"] = stratified_gradient_mm_km(elevations_m, era5_ztd_mm)
        report["gacos_stratification"] = stratified_gradient_mm_km(elevations_m, gacos_ztd_mm)

    if spatial_profile is not None:
        if not isinstance(spatial_profile, dict):
            raise ValueError("spatial_profile must be a dict with elevations_m and era5_ztd_mm")
        sp_elev = [float(v) for v in spatial_profile["elevations_m"]]
        sp_era5 = [float(v) for v in spatial_profile["era5_ztd_mm"]]
        if len(sp_elev) < 2:
            raise ValueError("spatial_profile must contain at least 2 spatial samples")
        sp_block: dict[str, Any] = {
            "point_count": len(sp_elev),
            "era5": stratified_gradient_mm_km(sp_elev, sp_era5),
        }
        if "gacos_ztd_mm" in spatial_profile:
            sp_gacos = [float(v) for v in spatial_profile["gacos_ztd_mm"]]
            sp_block["gacos"] = stratified_gradient_mm_km(sp_elev, sp_gacos)
        report["spatial_stratification"] = sp_block

    if mintpy_residuals_mm is not None:
        _validate_paired(era5_ztd_mm, mintpy_residuals_mm, "mintpy_residuals_mm")
        r_era5_mp = pearson_r(era5_ztd_mm, mintpy_residuals_mm)
        r_gacos_mp = pearson_r(gacos_ztd_mm, mintpy_residuals_mm)
        report["mintpy_residual_check"] = {
            "era5_vs_residual_r": round(r_era5_mp, 6) if r_era5_mp is not None else None,
            "gacos_vs_residual_r": round(r_gacos_mp, 6) if r_gacos_mp is not None else None,
            "residual_rmse_mm": round(rmse_mm([0.0] * n, mintpy_residuals_mm), 4),
        }

    return report


def render_diagnostic_figure(
    era5_ztd_mm: list[float],
    gacos_ztd_mm: list[float],
    output_path: Path,
    *,
    epochs: list[str] | None = None,
) -> dict[str, Any]:
    """Optionally render a non-interactive Agg diagnostic plot if matplotlib is installed."""
    try:
        import matplotlib  # type: ignore[import-not-found]
        matplotlib.use("Agg")
        import matplotlib.pyplot as plt  # type: ignore[import-not-found]
    except ImportError:
        return {
            "figure_written": False,
            "figure_path": None,
            "figure_note": "Optional dependency 'matplotlib' unavailable; skipped figure rendering.",
        }

    x = list(range(len(era5_ztd_mm)))
    fig, (ax_top, ax_bot) = plt.subplots(2, 1, figsize=(8, 5.5), sharex=True)
    ax_top.plot(x, era5_ztd_mm, marker="o", label="ARCO-ERA5 ZTD (mm)")
    ax_top.plot(x, gacos_ztd_mm, marker="s", label="GACOS ZTD (mm)")
    ax_top.set_ylabel("ZTD (mm)")
    ax_top.legend(loc="best")
    ax_top.grid(True, alpha=0.3)

    diffs = [g - e for e, g in zip(era5_ztd_mm, gacos_ztd_mm)]
    ax_bot.axhline(0.0, color="gray", linewidth=0.8)
    ax_bot.bar(x, diffs, alpha=0.75)
    ax_bot.set_ylabel("GACOS - ERA5 (mm)")
    ax_bot.set_xlabel("Acquisition epoch")
    if epochs and len(epochs) == len(x):
        ax_bot.set_xticks(x)
        ax_bot.set_xticklabels(epochs, rotation=30, ha="right", fontsize=8)
    ax_bot.grid(True, alpha=0.3)

    fig.tight_layout()
    output_path.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(output_path, dpi=150)
    plt.close(fig)
    return {
        "figure_written": True,
        "figure_path": str(output_path),
        "figure_note": "Rendered Agg diagnostic figure.",
    }


# ---------------------------------------------------------------------------
# CLI Entry Point
# ---------------------------------------------------------------------------

def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", required=True, type=Path, help="Staged JSON containing era5_ztd_mm and gacos_ztd_mm")
    parser.add_argument("--out", type=Path, default=None, help="Optional JSON report output path")
    parser.add_argument("--plot", type=Path, default=None, help="Optional PNG diagnostic figure path")
    parser.add_argument("--incidence-deg", type=float, default=None)
    parser.add_argument("--outlier-mm", type=float, default=OUTLIER_THRESHOLD_MM)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    try:
        payload = json.loads(args.input.read_text(encoding="utf-8"))
        era5 = [float(v) for v in payload["era5_ztd_mm"]]
        gacos = [float(v) for v in payload["gacos_ztd_mm"]]
        epochs = payload.get("epochs")
        elevations = [float(v) for v in payload["elevations_m"]] if "elevations_m" in payload else None
        spatial_profile = payload.get("spatial_profile")
        residuals = [float(v) for v in payload["mintpy_residuals_mm"]] if "mintpy_residuals_mm" in payload else None

        report = crosscheck_series(
            era5,
            gacos,
            epochs=epochs,
            elevations_m=elevations,
            spatial_profile=spatial_profile,
            mintpy_residuals_mm=residuals,
            incidence_angle_deg=args.incidence_deg,
            outlier_threshold_mm=args.outlier_mm,
        )
        if args.plot is not None:
            report.update(render_diagnostic_figure(era5, gacos, args.plot, epochs=epochs))

        text = json.dumps(report, indent=2)
        if args.out is not None:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(text + "\n", encoding="utf-8")
        print(text)
        return 0
    except (ValueError, KeyError, OSError) as exc:
        print(json.dumps({"error": "crosscheck failed", "detail": str(exc)}, indent=2))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
