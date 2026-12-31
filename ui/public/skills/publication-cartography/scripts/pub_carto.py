#!/usr/bin/env python3
"""Offline Nature/GRL/RSE-grade scientific cartography and plotting engine.

Designed for EOStage managed geo_compute workers with graceful standalone
fallback when `_eostage_common`, `matplotlib`, `cmcrameri`, `pyproj`, or `numpy`
are absent.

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

# Base names (reversed *_r variants are also blocked automatically)
BANNED_COLORMAP_BASES = frozenset(
    {
        "jet",
        "rainbow",
        "gist_rainbow",
        "hsv",
        "nipy_spectral",
        "spectral",
        "turbo",
        "prism",
        "flag",
        "gist_ncar",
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
CMCRAMERI_FALLBACKS_REVERSED: dict[str, str] = {
    "vik_r": "RdBu",
    "roma_r": "RdBu",
    "broc_r": "BrBG_r",
    "bam_r": "PuOr_r",
    "batlow_r": "viridis_r",
    "lipari_r": "magma_r",
    "bamako_r": "cividis_r",
    "devon_r": "cividis_r",
}
KNOWN_GEOGRAPHIC_EPSG = frozenset({4326, 4269, 4490, 4612, 4258, 4322, 4019, 4030, 4979})
KNOWN_PROJECTED_EPSG = frozenset({3857, 3395, 6933, 3413, 3031, 5070, 2154, 27700, 3995, 3035})
_EPSG_CODE_RE = re.compile(r"(?i)\bepsg(?::[0-9.]+)?:{1,2}\s*(\d+)\b")
_GEOGRAPHIC_NAME_RE = re.compile(r"(?i)(?:^|[\s,;:/])(crs:?84|wgs\s*84|nad\s*83)(?:$|[\s,;:/])")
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
        try:
            return dict(_common.assert_offline_environment())
        except Exception as exc:
            raise PubCartoError("PHY-VDATUM-003", str(exc)) from exc
    proj_net = os.environ.get("PROJ_NETWORK", "OFF").strip().upper()
    if proj_net in {"ON", "1", "TRUE", "YES"}:
        raise PubCartoError(
            "PHY-VDATUM-003",
            "PROJ_NETWORK must be OFF for deterministic offline execution.",
        )
    curl_exts = os.environ.get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS", "NONE").strip().upper()
    if curl_exts not in {"", "NONE"}:
        raise PubCartoError(
            "PHY-VDATUM-003",
            "CPL_VSIL_CURL_ALLOWED_EXTENSIONS must be NONE or empty for offline execution.",
        )
    return {"PROJ_NETWORK": proj_net, "CPL_VSIL_CURL_ALLOWED_EXTENSIONS": curl_exts or "NONE"}


def _reject_remote_uri(raw: str | Path) -> str:
    text = str(raw).strip()
    if any(ord(ch) < 32 for ch in text):
        raise PubCartoError("OFFLINE_REMOTE_URI", "Input path contains forbidden control characters.")
    lowered = text.lower()
    for marker in REMOTE_URI_MARKERS:
        if marker in lowered:
            raise PubCartoError("OFFLINE_REMOTE_URI", f"Remote or VSI URI is forbidden offline: {text}")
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
            raise PubCartoError("ZONE_VIOLATION", str(exc)) from exc
    mounts = _load_mounts_map()
    parts = Path(text).parts
    if parts and parts[0] in mounts:
        base = mounts[parts[0]]
        rel_tail = Path(*parts[1:]) if len(parts) > 1 else Path(".")
        if ".." in rel_tail.parts:
            raise PubCartoError("ZONE_VIOLATION", f"Path traversal is forbidden: {text}")
        candidate = base / rel_tail
    else:
        candidate = Path(text)
    if _is_forbidden_zone_f(candidate):
        raise PubCartoError("ZONE_VIOLATION", f"Reading from forbidden Zone-F path is denied: {text}")
    return candidate


def resolve_output_dir(raw: str | Path) -> Path:
    text = _reject_remote_uri(raw)
    p = Path(text)
    if ".." in p.parts:
        raise PubCartoError("ZONE_VIOLATION", f"Output directory traversal is forbidden: {text}")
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
            raise PubCartoError("ZONE_VIOLATION", str(exc)) from exc
    if parts and parts[0] == "Zone-W":
        out_base = Path(os.environ.get("EOSTAGE_OUTPUTS_DIR", str(Path.cwd() / "outputs")))
        out_dir = out_base / target_arg
    else:
        out_dir = p
    if _is_forbidden_zone_f(out_dir):
        raise PubCartoError("ZONE_VIOLATION", f"Writing inside forbidden Zone-F directory is denied: {text}")
    if out_dir.is_symlink():
        raise PubCartoError("ZONE_VIOLATION", f"Refusing symlinked output directory: {text}")
    out_dir.mkdir(parents=True, exist_ok=True)
    out_resolved = out_dir.resolve()
    if _is_forbidden_zone_f(out_resolved):
        raise PubCartoError("ZONE_VIOLATION", f"Resolved output directory enters Zone-F: {text}")
    return out_resolved


def _resolve_output(out_dir: Path, rel_name: str) -> Path:
    _reject_remote_uri(rel_name)
    rel_path = Path(rel_name)
    if ".." in rel_path.parts or rel_path.is_absolute():
        raise PubCartoError("ZONE_VIOLATION", f"Output path must be relative: {rel_name}")
    if _is_forbidden_zone_f(rel_path):
        raise PubCartoError("ZONE_VIOLATION", f"Writing inside forbidden Zone-F is denied: {rel_name}")
    out_resolved = out_dir.resolve()
    if _is_forbidden_zone_f(out_resolved) or out_dir.is_symlink():
        raise PubCartoError("ZONE_VIOLATION", "Output directory is forbidden or symlinked.")
    cursor = out_resolved
    for part in rel_path.parts:
        cursor = cursor / part
        if cursor.is_symlink():
            raise PubCartoError("ZONE_VIOLATION", f"Refusing symlink target or ancestor: {rel_name}")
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


def _atomic_savefig(fig: Any, target: Path, *, fmt: str, dpi: int | None = None) -> Path:
    tmp = target.with_name(f"{target.name}.tmp.{os.getpid()}")
    if dpi is not None:
        fig.savefig(tmp, dpi=dpi, format=fmt)
    else:
        fig.savefig(tmp, format=fmt)
    os.replace(tmp, target)
    return target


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
        "generated_at_utc": _utc_now_z(),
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
    """Validate perceptually uniform colormap name; block rainbow/jet and reversed variants."""
    raw = cmap_name.strip()
    if raw.lower().startswith("cmc."):
        raw = raw[4:]
    lower = raw.lower()
    base = lower[:-2] if lower.endswith("_r") else lower
    if (lower in BANNED_COLORMAP_BASES or base in BANNED_COLORMAP_BASES) and not allow_legacy:
        raise PubCartoError(
            "COLORMAP_BANNED",
            f"Colormap '{cmap_name}' is banned for scientific publication due to perceptual distortion. "
            f"Use one of: {', '.join(APPROVED_SEQUENTIAL_CMAPS[:4] + APPROVED_DIVERGING_CMAPS[:3])}.",
        )
    if cmc is not None and (lower in CMCRAMERI_FALLBACKS or lower in CMCRAMERI_FALLBACKS_REVERSED):
        return f"cmc.{lower}"
    if lower in CMCRAMERI_FALLBACKS_REVERSED:
        return CMCRAMERI_FALLBACKS_REVERSED[lower]
    if lower in CMCRAMERI_FALLBACKS:
        return CMCRAMERI_FALLBACKS[lower]
    return raw


def is_geographic_crs_str(crs_str: str) -> bool:
    """Unified CRS classifier matching vector_zonal.py (fails closed with PHY-CRS-003)."""
    text = (crs_str or "").strip()
    if not text:
        raise PubCartoError("PHY-CRS-003", "Missing or empty CRS string.")
    if pyproj is not None:
        try:
            parsed = pyproj.CRS.from_user_input(text)
            return bool(parsed.is_geographic)
        except Exception:
            pass
    upper = text.upper()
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
        raise PubCartoError("PHY-CRS-003", f"Unrecognized EPSG code in offline mode: EPSG:{code}")
    if _GEOGRAPHIC_NAME_RE.search(text):
        return True
    if 'UNIT["DEGREE"' in upper or 'UNIT["ANGLEUNIT"' in upper:
        return True
    raise PubCartoError("PHY-CRS-003", f"Unrecognized CRS definition: {text}")


def compute_metric_scalebar(
    extent_width_m: float,
    crs_str: str,
    *,
    target_fraction: float = 0.22,
) -> dict[str, Any]:
    """Compute a clean rounded metric scalebar strictly requiring a projected CRS."""
    if not crs_str or not crs_str.strip():
        raise PubCartoError("PHY-CRS-003", "Metric scalebar requires an explicit CRS.")
    if is_geographic_crs_str(crs_str):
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
    label = f"{chosen / 1000.0:g} km" if chosen >= 1000.0 else f"{chosen:g} m"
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
            "vik_r": cmc.vik_r,
            "roma_r": cmc.roma_r,
            "broc_r": cmc.broc_r,
            "bam_r": cmc.bam_r,
            "batlow_r": cmc.batlow_r,
            "lipari_r": cmc.lipari_r,
            "bamako_r": cmc.bamako_r,
            "devon_r": cmc.devon_r,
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
    aspect: float | None = None,
    cmap_name: str = "RdBu_r",
    diverging: bool = True,
    allow_legacy_cmap: bool = False,
    crs_str: str = "EPSG:32650",
    pixel_size_m: float = 30.0,
    unit: str = "mm/yr",
    title: str = "Map",
    panel_label: str = "a",
    dpi: int = 300,
    input_path: Path | None = None,
) -> dict[str, Any]:
    """Render a publication-grade raster map to PNG + SVG via headless Agg."""
    if plt is None or np is None or mcolors is None or mpatches is None:
        raise PubCartoError("OPTIONAL_DEP_MISSING", "matplotlib and numpy are required to render map figures.")
    resolved_cmap_name = validate_colormap_name(cmap_name, allow_legacy=allow_legacy_cmap)
    arr = np.asarray(grid, dtype=np.float64)
    if arr.ndim != 2:
        raise PubCartoError("INVALID_SHAPE", f"Expected 2D grid, got shape {arr.shape}.")
    nrows, ncols = arr.shape
    derived_aspect = max(0.35, min(2.5, (nrows / max(1, ncols)))) if aspect is None else float(aspect)
    figsize = get_journal_figsize_inches(preset, aspect=derived_aspect)
    scalebar = compute_metric_scalebar(ncols * float(pixel_size_m), crs_str)
    finite = arr[np.isfinite(arr)]
    if finite.size == 0:
        raise PubCartoError("PHY-OPT-003", "ALL_NODATA: cannot render an all-NaN map.")
    has_nodata = bool(np.any(~np.isfinite(arr)))

    _apply_style()
    cmap = _resolve_mpl_cmap(resolved_cmap_name)
    if hasattr(cmap, "with_extremes"):
        cmap = cmap.with_extremes(bad=NODATA_HEX)
    else:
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

    bar_px = scalebar["length_m"] / float(pixel_size_m)
    x0 = max(0.5, ncols * 0.05)
    y0 = nrows * 0.90
    ax.plot([x0, x0 + bar_px], [y0, y0], color="#111111", linewidth=1.8, solid_capstyle="butt")
    ax.text(x0 + bar_px * 0.5, y0 - max(1.0, nrows * 0.04), scalebar["label"], ha="center", va="bottom", fontsize=6.5, color="#111111")

    if has_nodata:
        patch = mpatches.Patch(facecolor=NODATA_HEX, edgecolor="#555555", linewidth=0.5, label="NoData")
        ax.legend(handles=[patch], loc="lower right", frameon=True, facecolor="white", framealpha=0.85, edgecolor="none")

    png_path = _atomic_savefig(fig, _resolve_output(out_dir, f"{stem}.png"), fmt="png", dpi=dpi)
    svg_path = _atomic_savefig(fig, _resolve_output(out_dir, f"{stem}.svg"), fmt="svg")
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
    inputs_list = [{"path": str(input_path), "crs": crs_str, "unit": unit}] if input_path is not None else []
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "map", "preset": preset, "cmap": resolved_cmap_name, "dpi": dpi},
        inputs=inputs_list,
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
    input_path: Path | None = None,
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

    png_path = _atomic_savefig(fig, _resolve_output(out_dir, f"{stem}.png"), fmt="png", dpi=dpi)
    svg_path = _atomic_savefig(fig, _resolve_output(out_dir, f"{stem}.svg"), fmt="svg")
    plt.close(fig)

    meta = {
        "skill_id": SKILL_ID,
        "skill_version": SKILL_VERSION,
        "preset": preset,
        "figsize_in": list(figsize),
        "figsize_mm": [round(figsize[0] * MM_PER_INCH, 2), round(figsize[1] * MM_PER_INCH, 2)],
        "dpi": dpi,
        "has_uncertainty": errs is not None,
        "outputs": [png_path.name, svg_path.name],
    }
    meta_path = atomic_write_json(_resolve_output(out_dir, f"{stem}_figure_meta.json"), meta)
    inputs_list = [{"path": str(input_path)}] if input_path is not None else []
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "timeseries", "preset": preset, "dpi": dpi},
        inputs=inputs_list,
        outputs=[
            {"path": str(png_path), "role": "figure_png"},
            {"path": str(svg_path), "role": "figure_svg"},
            {"path": str(meta_path), "role": "figure_meta_json"},
        ],
        checks=[{"rule_id": "STYLE_APPLIED", "status": "passed", "detail": STYLE_PATH.name}],
    )
    return meta


def load_timeseries_csv(
    in_path: Path,
    x_col: str,
    y_col: str,
    err_col: str = "",
) -> tuple[list[float], list[float], list[float] | None]:
    """Load CSV columns failing closed when requested ``err_col`` is missing or non-finite."""
    xs: list[float] = []
    ys: list[float] = []
    errs: list[float] = []
    with in_path.open("r", encoding="utf-8", newline="") as handle:
        reader = csv.DictReader(handle)
        fieldnames = reader.fieldnames or []
        if x_col not in fieldnames or y_col not in fieldnames:
            raise PubCartoError("MISSING_COLUMN", f"Required column(s) missing from CSV: {x_col}, {y_col}")
        if err_col and err_col not in fieldnames:
            raise PubCartoError("MISSING_ERROR_COLUMN", f"Requested error column '{err_col}' not found in CSV header.")
        for row_idx, row in enumerate(reader, start=2):
            xv = float(row[x_col])
            yv = float(row[y_col])
            if not (math.isfinite(xv) and math.isfinite(yv)):
                raise PubCartoError("NON_FINITE_VALUE", f"Non-finite x/y value at CSV line {row_idx}.")
            xs.append(xv)
            ys.append(yv)
            if err_col:
                raw_e = (row.get(err_col) or "").strip()
                if not raw_e:
                    raise PubCartoError(
                        "INVALID_ERROR_VALUE",
                        f"Missing value in requested error column '{err_col}' at CSV line {row_idx}.",
                    )
                ev = float(raw_e)
                if not math.isfinite(ev) or ev < 0.0:
                    raise PubCartoError(
                        "INVALID_ERROR_VALUE",
                        f"Invalid uncertainty value '{raw_e}' in '{err_col}' at CSV line {row_idx}.",
                    )
                errs.append(ev)
    return xs, ys, (errs if err_col else None)


def _cmd_map(args: argparse.Namespace) -> int:
    in_path = resolve_input_path(args.input)
    out_dir = resolve_output_dir(args.out_dir)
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
        input_path=in_path,
    )
    print(f"Rendered {meta['outputs']} ({meta['figsize_mm'][0]} mm wide)")
    return 0


def _cmd_timeseries(args: argparse.Namespace) -> int:
    in_path = resolve_input_path(args.input)
    out_dir = resolve_output_dir(args.out_dir)
    xs, ys, errs = load_timeseries_csv(in_path, args.x_col, args.y_col, err_col=args.err_col)
    meta = render_timeseries_figure(
        xs,
        ys,
        errs,
        out_dir,
        stem=args.stem,
        preset=args.preset,
        xlabel=args.xlabel,
        ylabel=args.ylabel,
        dpi=args.dpi,
        input_path=in_path,
    )
    print(f"Rendered {meta['outputs']}")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Offline Nature/GRL/RSE publication cartography engine.")
    sub = parser.add_subparsers(dest="command", required=True)

    p_map = sub.add_parser("map", help="Render a 2D map grid from JSON.")
    p_map.add_argument("--input", required=True)
    p_map.add_argument("--preset", default="nature_single", choices=sorted(JOURNAL_WIDTHS_MM))
    p_map.add_argument("--aspect", type=float, default=None)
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
