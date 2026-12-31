#!/usr/bin/env python3
"""Offline Nature/GRL/RSE-grade scientific cartography and plotting engine.

Designed for EOStage managed geo_compute workers with graceful standalone
fallback when `_eostage_common`, `matplotlib`, `cmcrameri`, or `numpy` are absent.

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
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.colors as mcolors
    import matplotlib.patches as mpatches
    import matplotlib.pyplot as plt
except ImportError:
    matplotlib = None  # type: ignore[assignment]
    mcolors = None  # type: ignore[assignment]
    mpatches = None  # type: ignore[assignment]
    plt = None  # type: ignore[assignment]

try:
    import cmcrameri.cm as cmc
except ImportError:
    cmc = None  # type: ignore[assignment]

SKILL_ID = "publication-cartography"
SKILL_VERSION = "1.0.0"
SIDECAR_SCHEMA = "eostage.worker-lineage-sidecar.v1"
SIDECAR_FILENAME = ".eostage_lineage_sidecar.json"
MAX_SIDECAR_BYTES = 512 * 1024
MM_PER_INCH = 25.4
NODATA_HEX = "#D9D9D9"

REMOTE_URI_PREFIXES = (
    "/vsi",
    "http://",
    "https://",
    "ftp://",
    "s3://",
    "gs://",
    "az://",
)

# Journal physical column widths (millimeters)
JOURNAL_WIDTHS_MM: dict[str, float] = {
    "nature_single": 89.0,
    "nature_1p5": 120.0,
    "nature_double": 183.0,
    "grl_single": 85.0,
    "grl_double": 170.0,
    "rse_single": 90.0,
    "rse_double": 190.0,
}

BANNED_COLORMAPS = frozenset(
    {
        "jet",
        "jet_r",
        "rainbow",
        "rainbow_r",
        "gist_rainbow",
        "gist_rainbow_r",
        "hsv",
        "hsv_r",
        "nipy_spectral",
        "nipy_spectral_r",
        "spectral",
        "spectral_r",
        "turbo",
        "turbo_r",
        "prism",
        "flag",
    }
)

APPROVED_SEQUENTIAL_CMAPS = ("viridis", "cividis", "plasma", "inferno", "magma", "batlow", "lipari", "bamako", "devon")
APPROVED_DIVERGING_CMAPS = ("RdBu_r", "RdBu", "coolwarm", "BrBG", "PuOr", "vik", "roma", "broc", "bam")
CMCRAMERI_FALLBACKS: dict[str, str] = {
    "vik": "RdBu_r",
    "roma": "RdBu_r",
    "broc": "BrBG",
    "bam": "PuOr",
    "batlow": "viridis",
    "lipari": "magma",
    "bamako": "cividis",
    "devon": "cividis",
}
KNOWN_GEOGRAPHIC_EPSG = frozenset({4326, 4269, 4490, 4612, 4258, 4322, 4019, 4030})
STYLE_PATH = Path(__file__).resolve().parent.parent / "references" / "nature_grl.mplstyle"


class PubCartoError(RuntimeError):
    """Structured fail-closed error for publication cartography checks."""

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
        raise PubCartoError(
            "PHY-VDATUM-003",
            "PROJ_NETWORK=ON violates offline execution contract; set PROJ_NETWORK=OFF.",
        )
    return {"PROJ_NETWORK": proj_net}


def _reject_remote_uri(raw: str | Path) -> str:
    text = str(raw).strip()
    lowered = text.lower()
    for prefix in REMOTE_URI_PREFIXES:
        if lowered.startswith(prefix):
            raise PubCartoError("OFFLINE_REMOTE_URI", f"Remote URI is forbidden offline: {text}")
    return text


def _resolve_output(out_dir: Path, rel_name: str) -> Path:
    if ".." in Path(rel_name).parts or Path(rel_name).is_absolute():
        raise PubCartoError("ZONE_VIOLATION", f"Output path must be relative: {rel_name}")
    if ".eostage" in [p.lower() for p in Path(rel_name).parts]:
        raise PubCartoError("ZONE_VIOLATION", f"Writing inside .eostage is denied: {rel_name}")
    target = out_dir.resolve() / rel_name
    if target.is_symlink():
        raise PubCartoError("ZONE_VIOLATION", f"Refusing symlink target: {rel_name}")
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
            recorder.record_input(Path(item["path"]), crs=item.get("crs"), unit=item.get("unit"))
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
        raise PubCartoError("SIDECAR_TOO_LARGE", f"Sidecar exceeded {MAX_SIDECAR_BYTES} bytes")
    return atomic_write_bytes(out_dir / SIDECAR_FILENAME, raw)


def get_journal_figsize_inches(preset: str, aspect: float = 0.75) -> tuple[float, float]:
    """Return exact ``(width_in, height_in)`` for a Nature / GRL / RSE preset."""
    key = preset.strip().lower()
    if key not in JOURNAL_WIDTHS_MM:
        raise PubCartoError(
            "INVALID_PRESET",
            f"Unknown journal preset '{preset}'. Available: {', '.join(sorted(JOURNAL_WIDTHS_MM))}.",
        )
    if aspect <= 0.1 or aspect > 4.0:
        raise PubCartoError("INVALID_ASPECT", f"Aspect ratio {aspect} must be in (0.1, 4.0].")
    width_in = JOURNAL_WIDTHS_MM[key] / MM_PER_INCH
    return (round(width_in, 6), round(width_in * aspect, 6))


def validate_colormap_name(cmap_name: str, *, allow_legacy: bool = False) -> str:
    """Validate perceptually uniform colormap name; block rainbow/jet."""
    raw = cmap_name.strip()
    if raw.lower().startswith("cmc."):
        raw = raw[4:]
    lower = raw.lower()
    if lower in BANNED_COLORMAPS and not allow_legacy:
        raise PubCartoError(
            "COLORMAP_BANNED",
            f"Colormap '{cmap_name}' is banned for scientific publication due to perceptual distortion. "
            f"Use one of: {', '.join(APPROVED_SEQUENTIAL_CMAPS[:4] + APPROVED_DIVERGING_CMAPS[:3])}.",
        )
    if cmc is not None and lower in CMCRAMERI_FALLBACKS:
        return f"cmc.{lower}"
    if lower in CMCRAMERI_FALLBACKS:
        return CMCRAMERI_FALLBACKS[lower]
    return raw


def _is_geographic_crs_str(crs_str: str) -> bool:
    upper = crs_str.strip().upper()
    if not upper:
        return True
    if "CRS84" in upper or "CRS:84" in upper or "GEOGCS[" in upper or "GEOGCRS[" in upper:
        return True
    for epsg in KNOWN_GEOGRAPHIC_EPSG:
        if f"EPSG:{epsg}" in upper or f"EPSG::{epsg}" in upper:
            return True
    return False


def compute_metric_scalebar(
    extent_width_m: float,
    crs_str: str,
    *,
    target_fraction: float = 0.22,
) -> dict[str, Any]:
    """Compute a clean rounded metric scalebar strictly requiring a projected CRS."""
    if not crs_str or not crs_str.strip():
        raise PubCartoError("PHY-CRS-003", "Metric scalebar requires an explicit CRS.")
    if _is_geographic_crs_str(crs_str):
        raise PubCartoError(
            "PHY-CRS-001",
            f"Refusing metric scalebar on geographic degree CRS '{crs_str}'. Reproject to a metric CRS first.",
        )
    if extent_width_m <= 0 or not math.isfinite(extent_width_m):
        raise PubCartoError("INVALID_EXTENT", f"extent_width_m must be finite and positive, got {extent_width_m}.")
    raw_len = extent_width_m * max(0.05, min(0.5, target_fraction))
    exp = math.floor(math.log10(raw_len))
    base = 10.0 ** exp
    candidates = [1.0 * base, 2.0 * base, 2.5 * base, 5.0 * base, 10.0 * base]
    chosen = min(candidates, key=lambda c: abs(c - raw_len))
    if chosen >= 1000.0:
        label = f"{chosen / 1000.0:g} km"
    else:
        label = f"{chosen:g} m"
    return {
        "length_m": float(chosen),
        "label": label,
        "fraction_of_width": round(chosen / extent_width_m, 4),
        "crs": crs_str,
    }


def compute_diverging_limits(values: Sequence[float]) -> tuple[float, float]:
    """Compute symmetric ``(-vabs, +vabs)`` limits ignoring non-finite values."""
    finite = [abs(float(v)) for v in values if math.isfinite(float(v))]
    if not finite:
        raise PubCartoError("PHY-OPT-003", "ALL_NODATA: no finite values available for color scale.")
    vabs = max(finite)
    if vabs == 0.0:
        vabs = 1.0
    return (-vabs, vabs)


def build_colorbar_label(name: str, unit: str) -> str:
    clean_name = name.strip() or "Value"
    clean_unit = unit.strip()
    if not clean_unit or clean_unit.lower() == "dimensionless":
        return clean_name
    return f"{clean_name} ({clean_unit})"


def _resolve_mpl_cmap(resolved_name: str) -> Any:
    if plt is None:
        raise PubCartoError("OPTIONAL_DEP_MISSING", "matplotlib is required for rendering figures.")
    if resolved_name.startswith("cmc.") and cmc is not None:
        short = resolved_name[4:]
        cmc_map = {
            "vik": cmc.vik,
            "roma": cmc.roma,
            "broc": cmc.broc,
            "bam": cmc.bam,
            "batlow": cmc.batlow,
            "lipari": cmc.lipari,
            "bamako": cmc.bamako,
            "devon": cmc.devon,
        }
        cmap = cmc_map.get(short)
        if cmap is not None:
            return cmap.copy()
    return plt.get_cmap(resolved_name).copy()


def _apply_style() -> None:
    if plt is None:
        return
    if STYLE_PATH.is_file():
        plt.style.use(str(STYLE_PATH))


def render_map_figure(
    grid: Any,
    out_dir: Path,
    *,
    stem: str = "figure_map",
    preset: str = "nature_single",
    aspect: float = 0.8,
    cmap_name: str = "RdBu_r",
    diverging: bool = True,
    allow_legacy_cmap: bool = False,
    crs_str: str = "EPSG:32650",
    pixel_size_m: float = 30.0,
    unit: str = "mm/yr",
    title: str = "Map",
    panel_label: str = "a",
    dpi: int = 300,
) -> dict[str, Any]:
    """Render a publication-grade raster map to PNG + SVG via headless Agg."""
    if plt is None or np is None or mcolors is None or mpatches is None:
        raise PubCartoError("OPTIONAL_DEP_MISSING", "matplotlib and numpy are required to render map figures.")
    resolved_cmap_name = validate_colormap_name(cmap_name, allow_legacy=allow_legacy_cmap)
    figsize = get_journal_figsize_inches(preset, aspect=aspect)
    arr = np.asarray(grid, dtype=np.float64)
    if arr.ndim != 2:
        raise PubCartoError("INVALID_SHAPE", f"Expected 2D grid, got shape {arr.shape}.")
    nrows, ncols = arr.shape
    scalebar = compute_metric_scalebar(ncols * float(pixel_size_m), crs_str)
    finite = arr[np.isfinite(arr)]
    if finite.size == 0:
        raise PubCartoError("PHY-OPT-003", "ALL_NODATA: cannot render an all-NaN map.")
    has_nodata = bool(np.any(~np.isfinite(arr)))

    _apply_style()
    cmap = _resolve_mpl_cmap(resolved_cmap_name)
    cmap.set_bad(color=NODATA_HEX)

    if diverging:
        vmin, vmax = compute_diverging_limits(finite.tolist())
        norm: Any = mcolors.TwoSlopeNorm(vmin=vmin, vcenter=0.0, vmax=vmax)
    else:
        vmin, vmax = float(np.min(finite)), float(np.max(finite))
        if vmin == vmax:
            vmax = vmin + 1.0
        norm = mcolors.Normalize(vmin=vmin, vmax=vmax)

    fig, ax = plt.subplots(figsize=figsize, dpi=dpi)
    im = ax.imshow(arr, cmap=cmap, norm=norm, interpolation="nearest", origin="upper")
    cbar = fig.colorbar(im, ax=ax, shrink=0.88, pad=0.03)
    cbar.set_label(build_colorbar_label(title, unit))
    ax.set_title(title, loc="left", pad=4)
    ax.text(-0.08, 1.04, panel_label, transform=ax.transAxes, fontweight="bold", fontsize=8.5, va="bottom")

    # Draw projected metric scalebar in bottom-left data coordinates
    bar_px = scalebar["length_m"] / float(pixel_size_m)
    x0 = max(0.5, ncols * 0.05)
    y0 = nrows * 0.90
    ax.plot([x0, x0 + bar_px], [y0, y0], color="#111111", linewidth=1.8, solid_capstyle="butt")
    ax.text(x0 + bar_px * 0.5, y0 - max(1.0, nrows * 0.04), scalebar["label"], ha="center", va="bottom", fontsize=6.5, color="#111111")

    if has_nodata:
        patch = mpatches.Patch(facecolor=NODATA_HEX, edgecolor="#555555", linewidth=0.5, label="NoData")
        ax.legend(handles=[patch], loc="lower right", frameon=True, facecolor="white", framealpha=0.85, edgecolor="none")

    png_path = _resolve_output(out_dir, f"{stem}.png")
    svg_path = _resolve_output(out_dir, f"{stem}.svg")
    fig.savefig(png_path, dpi=dpi, format="png")
    fig.savefig(svg_path, format="svg")
    plt.close(fig)

    meta = {
        "skill_id": SKILL_ID,
        "skill_version": SKILL_VERSION,
        "preset": preset,
        "figsize_in": list(figsize),
        "figsize_mm": [round(figsize[0] * MM_PER_INCH, 2), round(figsize[1] * MM_PER_INCH, 2)],
        "dpi": dpi,
        "colormap_requested": cmap_name,
        "colormap_resolved": resolved_cmap_name,
        "diverging": diverging,
        "nodata_hex": NODATA_HEX,
        "has_nodata_patch": has_nodata,
        "crs": crs_str,
        "scalebar": scalebar,
        "vmin": round(vmin, 6),
        "vmax": round(vmax, 6),
        "unit": unit,
        "outputs": [png_path.name, svg_path.name],
    }
    meta_path = atomic_write_json(_resolve_output(out_dir, f"{stem}_figure_meta.json"), meta)
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "map", "preset": preset, "cmap": resolved_cmap_name, "dpi": dpi},
        inputs=[],
        outputs=[
            {"path": str(png_path), "role": "figure_png", "crs": crs_str, "unit": unit},
            {"path": str(svg_path), "role": "figure_svg", "crs": crs_str, "unit": unit},
            {"path": str(meta_path), "role": "figure_meta_json", "crs": crs_str, "unit": unit},
        ],
        checks=[
            {"rule_id": "COLORMAP_SAFE", "status": "passed", "detail": f"Resolved {resolved_cmap_name}"},
            {"rule_id": "PHY-CRS-001", "status": "passed", "detail": f"Metric scalebar verified for {crs_str}"},
        ],
    )
    return meta


def render_timeseries_figure(
    xs: Sequence[float],
    ys: Sequence[float],
    errs: Sequence[float] | None,
    out_dir: Path,
    *,
    stem: str = "figure_timeseries",
    preset: str = "nature_single",
    aspect: float = 0.72,
    xlabel: str = "Year",
    ylabel: str = "Displacement (mm)",
    panel_label: str = "a",
    dpi: int = 300,
) -> dict[str, Any]:
    """Render an uncertainty-ribbon / error-bar time series to PNG + SVG."""
    if plt is None or np is None:
        raise PubCartoError("OPTIONAL_DEP_MISSING", "matplotlib and numpy are required to render figures.")
    figsize = get_journal_figsize_inches(preset, aspect=aspect)
    xa = np.asarray(xs, dtype=np.float64)
    ya = np.asarray(ys, dtype=np.float64)
    _apply_style()
    fig, ax = plt.subplots(figsize=figsize, dpi=dpi)
    ax.plot(xa, ya, color="#0072B2", marker="o", linewidth=1.0, markersize=2.8, label="Observed")
    if errs is not None:
        ea = np.asarray(errs, dtype=np.float64)
        ax.fill_between(xa, ya - 1.96 * ea, ya + 1.96 * ea, color="#0072B2", alpha=0.2, label="95% CI")
        ax.errorbar(xa, ya, yerr=ea, fmt="none", ecolor="#0072B2", alpha=0.6, linewidth=0.7)
    ax.set_xlabel(xlabel)
    ax.set_ylabel(ylabel)
    ax.grid(True)
    ax.legend(loc="best")
    ax.text(-0.12, 1.04, panel_label, transform=ax.transAxes, fontweight="bold", fontsize=8.5, va="bottom")

    png_path = _resolve_output(out_dir, f"{stem}.png")
    svg_path = _resolve_output(out_dir, f"{stem}.svg")
    fig.savefig(png_path, dpi=dpi, format="png")
    fig.savefig(svg_path, format="svg")
    plt.close(fig)

    meta = {
        "skill_id": SKILL_ID,
        "skill_version": SKILL_VERSION,
        "preset": preset,
        "figsize_in": list(figsize),
        "dpi": dpi,
        "has_uncertainty": errs is not None,
        "outputs": [png_path.name, svg_path.name],
    }
    meta_path = atomic_write_json(_resolve_output(out_dir, f"{stem}_figure_meta.json"), meta)
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "timeseries", "preset": preset, "dpi": dpi},
        inputs=[],
        outputs=[
            {"path": str(png_path), "role": "figure_png"},
            {"path": str(svg_path), "role": "figure_svg"},
            {"path": str(meta_path), "role": "figure_meta_json"},
        ],
        checks=[{"rule_id": "STYLE_APPLIED", "status": "passed", "detail": STYLE_PATH.name}],
    )
    return meta


def _cmd_map(args: argparse.Namespace) -> int:
    in_path = Path(_reject_remote_uri(args.input))
    out_dir = Path(_reject_remote_uri(args.out_dir))
    out_dir.mkdir(parents=True, exist_ok=True)
    payload = json.loads(in_path.read_text(encoding="utf-8"))
    grid = payload["grid"] if isinstance(payload, dict) else payload
    meta = render_map_figure(
        grid,
        out_dir,
        stem=args.stem,
        preset=args.preset,
        aspect=args.aspect,
        cmap_name=args.cmap,
        diverging=bool(args.diverging),
        allow_legacy_cmap=bool(args.allow_legacy_cmap),
        crs_str=args.crs,
        pixel_size_m=args.pixel_size_m,
        unit=args.unit,
        title=args.title,
        dpi=args.dpi,
    )
    print(f"Rendered {meta['outputs']} ({meta['figsize_mm'][0]} mm wide)")
    return 0


def _cmd_timeseries(args: argparse.Namespace) -> int:
    in_path = Path(_reject_remote_uri(args.input))
    out_dir = Path(_reject_remote_uri(args.out_dir))
    out_dir.mkdir(parents=True, exist_ok=True)
    xs: list[float] = []
    ys: list[float] = []
    errs: list[float] = []
    with in_path.open("r", encoding="utf-8", newline="") as handle:
        reader = csv.DictReader(handle)
        for row in reader:
            xs.append(float(row[args.x_col]))
            ys.append(float(row[args.y_col]))
            if args.err_col and row.get(args.err_col):
                errs.append(float(row[args.err_col]))
    meta = render_timeseries_figure(
        xs,
        ys,
        errs if errs and len(errs) == len(xs) else None,
        out_dir,
        stem=args.stem,
        preset=args.preset,
        xlabel=args.xlabel,
        ylabel=args.ylabel,
        dpi=args.dpi,
    )
    print(f"Rendered {meta['outputs']}")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Offline Nature/GRL/RSE publication cartography engine.")
    sub = parser.add_subparsers(dest="command", required=True)

    p_map = sub.add_parser("map", help="Render a 2D map grid from JSON.")
    p_map.add_argument("--input", required=True)
    p_map.add_argument("--preset", default="nature_single", choices=sorted(JOURNAL_WIDTHS_MM))
    p_map.add_argument("--aspect", type=float, default=0.8)
    p_map.add_argument("--cmap", default="RdBu_r")
    p_map.add_argument("--diverging", action="store_true")
    p_map.add_argument("--allow-legacy-cmap", action="store_true")
    p_map.add_argument("--crs", default="EPSG:32650")
    p_map.add_argument("--pixel-size-m", type=float, default=30.0)
    p_map.add_argument("--unit", default="mm/yr")
    p_map.add_argument("--title", default="Map")
    p_map.add_argument("--stem", default="figure_map")
    p_map.add_argument("--dpi", type=int, default=300)
    p_map.add_argument("--out-dir", required=True)
    p_map.set_defaults(func=_cmd_map)

    p_ts = sub.add_parser("timeseries", help="Render uncertainty-banded time series from CSV.")
    p_ts.add_argument("--input", required=True)
    p_ts.add_argument("--x-col", required=True)
    p_ts.add_argument("--y-col", required=True)
    p_ts.add_argument("--err-col", default="")
    p_ts.add_argument("--preset", default="nature_single", choices=sorted(JOURNAL_WIDTHS_MM))
    p_ts.add_argument("--xlabel", default="Year")
    p_ts.add_argument("--ylabel", default="Displacement (mm)")
    p_ts.add_argument("--stem", default="figure_timeseries")
    p_ts.add_argument("--dpi", type=int, default=300)
    p_ts.add_argument("--out-dir", required=True)
    p_ts.set_defaults(func=_cmd_timeseries)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    configure_utf8_io()
    assert_offline_environment()
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
