#!/usr/bin/env python3
"""
EOStage InSAR / MintPy local scientific worker.
Invoked directly by Rust (`insar_mintpy.rs`) inside OS process-tree guard
with structured JSON configuration files (no shell string interpolation).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import stat
import sys
import traceback
from pathlib import Path
from typing import Any, Callable


FIXED_DBF_VECTOR_COLS = 7
MAX_DBF_COLUMNS = 255
MAX_DBF_EPOCH_COLS = MAX_DBF_COLUMNS - FIXED_DBF_VECTOR_COLS  # 248
MAX_RUN_STATUS_BYTES = 2 * 1024 * 1024


def read_bounded_run_status_json(
    run_status_path: Path, max_bytes: int = MAX_RUN_STATUS_BYTES
) -> dict[str, Any] | None:
    """Read a regular, non-symlink run_status.json strictly capped at max_bytes."""
    try:
        rs_stat = os.lstat(run_status_path)
    except OSError:
        return None
    if not stat.S_ISREG(rs_stat.st_mode) or rs_stat.st_size > max_bytes:
        return None
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    try:
        fd = os.open(run_status_path, flags)
    except OSError:
        return None
    try:
        fd_stat = os.fstat(fd)
        if not stat.S_ISREG(fd_stat.st_mode) or fd_stat.st_size > max_bytes:
            return None
        with os.fdopen(fd, "rb") as fp:
            fd = -1
            raw = fp.read(max_bytes + 1)
    except OSError:
        return None
    finally:
        if fd >= 0:
            try:
                os.close(fd)
            except OSError:
                pass
    if len(raw) > max_bytes:
        return None
    try:
        parsed = json.loads(raw.decode("utf-8"))
    except Exception:
        return None
    return parsed if isinstance(parsed, dict) else None
MIN_NUMPY2_COMPATIBLE_MINTPY_VERSION = (1, 6, 1, 1)
LOOPBACK_NO_PROXY_HOSTS = ("127.0.0.1", "localhost", "::1")
_PEP440_PRERELEASE_MARKERS = frozenset(
    {"dev", "a", "alpha", "b", "beta", "c", "rc", "pre", "preview"}
)


class WorkerError(Exception):
    def __init__(self, code: str, message: str, detail: dict[str, Any] | None = None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.detail = detail or {}


def emit_json(payload: dict[str, Any]) -> None:
    print("EOSTAGE_JSON:" + json.dumps(payload, ensure_ascii=False), flush=True)


def parse_semver_tuple(raw: str | None) -> tuple[int, int, int, int] | None:
    """Parse version into `(major, minor, patch, is_final)` with PEP 440 pre/dev support.

    `is_final` is `0` when the remainder after `major[.minor[.patch]]` (ignoring
    `+local` build metadata and `.postN` post-releases) contains a PEP 440
    pre-release or developmental marker (`dev`, `a`, `alpha`, `b`, `beta`, `c`,
    `rc`, `pre`, `preview`), and `1` for final/post releases.
    """
    if not raw:
        return None
    cleaned = str(raw).strip().lstrip("vV").split("+", 1)[0]
    match = re.match(r"^(\d+)(?:\.(\d+))?(?:\.(\d+))?", cleaned)
    if not match:
        return None
    major = int(match.group(1))
    minor = int(match.group(2)) if match.group(2) is not None else 0
    patch = int(match.group(3)) if match.group(3) is not None else 0
    remainder = cleaned[match.end() :].lower()
    # Ignore PEP 440 post-release tags (e.g. `.post1`, `-post2`, `post0`).
    remainder_no_post = re.sub(r"[._-]?post\d*", "", remainder)
    alpha_tokens = re.findall(r"[a-z]+", remainder_no_post)
    is_final = 0 if any(tok in _PEP440_PRERELEASE_MARKERS for tok in alpha_tokens) else 1
    return (major, minor, patch, is_final)


def format_numpy_downgrade_fix_command(conda_prefix: str | None = None) -> str:
    prefix_raw = (conda_prefix or os.environ.get("CONDA_PREFIX") or "").strip()
    if prefix_raw:
        prefix_path = Path(prefix_raw)
        if prefix_path.parent.name == "envs" and prefix_path.name:
            return f'conda install -n {prefix_path.name} "numpy<2"'
        return f'conda install -p "{prefix_raw}" "numpy<2"'
    env_name = (os.environ.get("CONDA_DEFAULT_ENV") or "").strip()
    if env_name:
        return f'conda install -n {env_name} "numpy<2"'
    return 'conda install -n <env> "numpy<2"'


def configure_dask_worker_environment(env: dict[str, str] | None = None) -> dict[str, str]:
    """Ensure MintPy and any Dask worker subprocesses inherit the isolated Conda environment."""
    target = os.environ if env is None else env
    target["PYTHONNOUSERSITE"] = "1"
    target["PYTHONUNBUFFERED"] = "1"
    target.pop("PYTHONPATH", None)
    target.pop("PYTHONUSERBASE", None)

    prefix_dirs: list[str] = []
    py_exe = Path(sys.executable) if sys.executable else None
    if py_exe is not None and py_exe.parent:
        prefix_dirs.append(str(py_exe.parent))
    conda_prefix = (target.get("CONDA_PREFIX") or "").strip()
    if conda_prefix:
        cp = Path(conda_prefix)
        if os.name == "nt":
            candidates = [cp, cp / "Library" / "bin", cp / "Scripts"]
        else:
            candidates = [cp / "bin"]
        for cand in candidates:
            cand_s = str(cand)
            if cand_s not in prefix_dirs:
                prefix_dirs.append(cand_s)

    existing_path = target.get("PATH") or ""
    path_entries = [p for p in existing_path.split(os.pathsep) if p]
    merged_path: list[str] = []
    for item in prefix_dirs + path_entries:
        if item and item not in merged_path:
            merged_path.append(item)
    if merged_path:
        target["PATH"] = os.pathsep.join(merged_path)

    existing_no_proxy = target.get("NO_PROXY") or target.get("no_proxy") or ""
    no_proxy_entries: list[str] = []
    seen_lower: set[str] = set()
    for part in existing_no_proxy.split(","):
        item = part.strip()
        if item and item.lower() not in seen_lower:
            seen_lower.add(item.lower())
            no_proxy_entries.append(item)
    for host in LOOPBACK_NO_PROXY_HOSTS:
        if host.lower() not in seen_lower:
            seen_lower.add(host.lower())
            no_proxy_entries.append(host)
    merged_no_proxy = ",".join(no_proxy_entries)
    target["NO_PROXY"] = merged_no_proxy
    target["no_proxy"] = merged_no_proxy
    return dict(target)


def _is_numpy2_compat_exception(exc: BaseException) -> bool:
    msg = str(exc).lower()
    markers = (
        "float_",
        "string_",
        "unicode_",
        "numpy 2",
        "numpy.dtype size changed",
        "_array_api",
        "compiled using numpy 1",
        "np.inf",
        "np.nan",
    )
    return isinstance(exc, (AttributeError, ImportError, ValueError, RuntimeError)) and any(
        marker in msg for marker in markers
    )


def _default_mintpy_numpy2_compat_probe() -> None:
    import mintpy  # noqa: F401
    from mintpy.objects import cluster  # noqa: F401
    from mintpy.utils import readfile  # noqa: F401

    try:
        import dask  # noqa: F401
    except ModuleNotFoundError:
        pass


def check_mintpy_numpy_compatibility(
    *,
    numpy_version: str | None = None,
    mintpy_version: str | None = None,
    has_np_float_: bool | None = None,
    compat_probe: Callable[[], None] | None = None,
    conda_prefix: str | None = None,
    require_mintpy: bool = False,
) -> dict[str, Any]:
    """Check NumPy 2.x compatibility before importing MintPy or spawning Dask workers."""
    detected_numpy = numpy_version
    detected_has_float_ = has_np_float_
    live_probe_allowed = numpy_version is None and mintpy_version is None

    if detected_numpy is None:
        try:
            import numpy as _np

            detected_numpy = str(getattr(_np, "__version__", "") or "") or None
            if detected_has_float_ is None:
                detected_has_float_ = hasattr(_np, "float_")
        except Exception:
            detected_numpy = None

    detected_mintpy = mintpy_version
    mintpy_has_file = False
    import_compat_error: str | None = None
    if detected_mintpy is None:
        try:
            import importlib.metadata as _imeta

            detected_mintpy = _imeta.version("mintpy")
            mintpy_has_file = True
        except Exception:
            try:
                import mintpy as _mintpy

                detected_mintpy = str(getattr(_mintpy, "__version__", "") or "") or None
                mintpy_has_file = bool(getattr(_mintpy, "__file__", None))
            except Exception as exc:
                if _is_numpy2_compat_exception(exc):
                    import_compat_error = f"{type(exc).__name__}: {exc}"
                detected_mintpy = None

    fix_cmd = format_numpy_downgrade_fix_command(conda_prefix)
    np_ver = parse_semver_tuple(detected_numpy)
    mp_ver = parse_semver_tuple(detected_mintpy)

    result: dict[str, Any] = {
        "compatible": True,
        "error_code": None,
        "numpy_version": detected_numpy,
        "mintpy_version": detected_mintpy,
        "has_np_float_": detected_has_float_,
        "fix_command": fix_cmd,
        "reason": None,
    }

    if np_ver is None or np_ver[0] < 2:
        return result

    if import_compat_error is not None:
        result["compatible"] = False
        result["error_code"] = "MINTPY_NUMPY2_INCOMPATIBLE"
        result["reason"] = (
            f"Detected NumPy {detected_numpy} with MintPy {detected_mintpy or 'unknown'}: "
            f"MintPy failed NumPy 2.x compatibility check ({import_compat_error}). "
            f"Fix: {fix_cmd}"
        )
        return result

    if detected_mintpy is None:
        if not (require_mintpy and mintpy_has_file):
            return result

    if mp_ver is None or mp_ver < MIN_NUMPY2_COMPATIBLE_MINTPY_VERSION:
        float_note = " (np.float_ unavailable)" if detected_has_float_ is False else ""
        min_ver_str = ".".join(str(v) for v in MIN_NUMPY2_COMPATIBLE_MINTPY_VERSION[:3])
        result["compatible"] = False
        result["error_code"] = "MINTPY_NUMPY2_INCOMPATIBLE"
        result["reason"] = (
            f"Detected NumPy {detected_numpy} (>= 2.0){float_note} with MintPy "
            f"{detected_mintpy or 'unknown'} (verified NumPy 2.x support requires MintPy >= "
            f"{min_ver_str}). "
            f"Fix: {fix_cmd}"
        )
        return result

    probe_fn = compat_probe if compat_probe is not None else (_default_mintpy_numpy2_compat_probe if live_probe_allowed else None)
    if probe_fn is not None:
        try:
            probe_fn()
        except Exception as exc:
            result["compatible"] = False
            result["error_code"] = "MINTPY_NUMPY2_INCOMPATIBLE"
            result["reason"] = (
                f"Detected NumPy {detected_numpy} with MintPy {detected_mintpy}, "
                f"but MintPy/Dask compatibility check failed ({type(exc).__name__}: {exc}). "
                f"Fix: {fix_cmd}"
            )
            return result

    return result


def enforce_mintpy_numpy_compatibility(
    *,
    numpy_version: str | None = None,
    mintpy_version: str | None = None,
    has_np_float_: bool | None = None,
    compat_probe: Callable[[], None] | None = None,
    conda_prefix: str | None = None,
    require_mintpy: bool = True,
) -> dict[str, Any]:
    report = check_mintpy_numpy_compatibility(
        numpy_version=numpy_version,
        mintpy_version=mintpy_version,
        has_np_float_=has_np_float_,
        compat_probe=compat_probe,
        conda_prefix=conda_prefix,
        require_mintpy=require_mintpy,
    )
    if not report["compatible"]:
        raise WorkerError(
            "MINTPY_NUMPY2_INCOMPATIBLE",
            str(report.get("reason") or "NumPy 2.x is incompatible with the installed MintPy environment."),
            {
                "numpy_version": report.get("numpy_version"),
                "mintpy_version": report.get("mintpy_version"),
                "has_np_float_": report.get("has_np_float_"),
                "fix_command": report.get("fix_command"),
            },
        )
    return report


def remove_appledouble_sidecars(root: Path) -> int:
    """Remove macOS AppleDouble `._*` sidecars (ExFAT/FAT-safe cleanup).

    On ExFAT volumes macOS creates `._<name>` resource-fork sidecars next to
    real files; they can match MintPy/GeoTIFF wildcard globs such as
    `*_unw_phase.tif` and break `load_data` with "not recognized as being in a
    supported file format". Only files named `._*` are removed (never regular
    dotfiles like `.eostage` or `.alignment_signature.json`).
    """
    if root.is_symlink() or not root.is_dir():
        return 0
    removed = 0
    for dirpath, _dirnames, filenames in os.walk(root, followlinks=False):
        if Path(dirpath).is_symlink():
            continue
        for fname in filenames:
            if not fname.startswith("._"):
                continue
            path = Path(dirpath) / fname
            try:
                if path.is_symlink() or path.is_file():
                    path.unlink()
                    removed += 1
            except OSError:
                pass
    return removed


def parse_pair_dates_from_name(name: str) -> tuple[str, str] | None:
    dates = re.findall(r"(?<!\d)(20\d{6}|19\d{6})(?!\d)", name)
    if len(dates) >= 2:
        return dates[0], dates[1]
    return None


def find_layer_file(pair_dir: Path, suffixes: tuple[str, ...]) -> Path | None:
    for suffix in suffixes:
        matches = sorted(pair_dir.glob(f"*{suffix}"))
        for m in matches:
            if m.name.startswith("."):
                continue
            if m.is_file():
                return m
    return None


def discover_hyp3_pairs(input_dir: Path, exclude_dir: Path | None = None) -> list[dict[str, Any]]:
    excl = exclude_dir.resolve() if exclude_dir is not None else None

    def _scan_dirs(parent: Path) -> list[dict[str, Any]]:
        if not parent.is_dir():
            return []
        if excl is not None and parent.resolve() == excl:
            return []
        found: list[dict[str, Any]] = []
        seen_dirs: set[Path] = set()
        for child in sorted(parent.iterdir()):
            if not child.is_dir() or child.name.startswith("."):
                continue
            if child.name in ("inputs", "pic", "derived", "exports", "mintpy", "__pycache__"):
                continue
            resolved = child.resolve()
            if resolved in seen_dirs or (excl is not None and resolved == excl):
                continue
            unw = find_layer_file(child, ("_unw_phase_clip.tif", "_unw_phase_clipped.tif", "_unw_phase.tif"))
            corr = find_layer_file(child, ("_corr_clip.tif", "_corr_clipped.tif", "_corr.tif"))
            if unw is None or corr is None:
                continue
            seen_dirs.add(resolved)
            dates = parse_pair_dates_from_name(child.name) or parse_pair_dates_from_name(unw.name)
            conncomp = find_layer_file(child, ("_conncomp_clip.tif", "_conncomp_clipped.tif", "_conncomp.tif"))
            dem = find_layer_file(child, ("_dem_clip.tif", "_dem_clipped.tif", "_dem.tif"))
            lv_theta = find_layer_file(child, ("_lv_theta_clip.tif", "_lv_theta_clipped.tif", "_lv_theta.tif"))
            lv_phi = find_layer_file(child, ("_lv_phi_clip.tif", "_lv_phi_clipped.tif", "_lv_phi.tif"))
            water_mask = find_layer_file(child, ("_water_mask_clip.tif", "_water_mask_clipped.tif", "_water_mask.tif"))
            wrapped = find_layer_file(child, ("_wrapped_phase_clip.tif", "_wrapped_phase_clipped.tif", "_wrapped_phase.tif"))
            found.append(
                {
                    "name": child.name,
                    "dir": str(child),
                    "date1": dates[0] if dates else None,
                    "date2": dates[1] if dates else None,
                    "is_clipped": unw.name.endswith(("_clip.tif", "_clipped.tif"))
                    and corr.name.endswith(("_clip.tif", "_clipped.tif")),
                    "unw_phase": str(unw),
                    "corr": str(corr),
                    "conncomp": str(conncomp) if conncomp else None,
                    "dem": str(dem) if dem else None,
                    "lv_theta": str(lv_theta) if lv_theta else None,
                    "lv_phi": str(lv_phi) if lv_phi else None,
                    "water_mask": str(water_mask) if water_mask else None,
                    "wrapped_phase": str(wrapped) if wrapped else None,
                }
            )
        return found

    for sub_name in ("aligned", "interferograms", "hyp3"):
        sub_pairs = _scan_dirs(input_dir / sub_name)
        if sub_pairs:
            return sub_pairs
    return _scan_dirs(input_dir)


def inspect_raster_meta(path: str) -> dict[str, Any]:
    from osgeo import gdal, osr

    gdal.UseExceptions()
    ds = gdal.Open(path, gdal.GA_ReadOnly)
    if ds is None:
        raise WorkerError("GDAL_OPEN_FAILED", f"无法读取栅格文件: {path}")
    try:
        gt = ds.GetGeoTransform()
        w = int(ds.RasterXSize)
        h = int(ds.RasterYSize)
        wkt = ds.GetProjection() or ""
        srs = osr.SpatialReference()
        epsg = None
        if wkt:
            srs.ImportFromWkt(wkt)
            try:
                srs.AutoIdentifyEPSG()
                auth_code = srs.GetAuthorityCode(None)
                if auth_code:
                    epsg = int(auth_code)
            except Exception:
                epsg = None
        dx = float(gt[1])
        dy = float(gt[5])
        x0 = float(gt[0])
        y0 = float(gt[3])
        x1 = x0 + w * dx
        y1 = y0 + h * dy
        return {
            "width": w,
            "height": h,
            "dx": abs(dx),
            "dy": abs(dy),
            "gt": [float(v) for v in gt],
            "wkt": wkt,
            "epsg": epsg,
            "bounds": [min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1)],
        }
    finally:
        ds = None


def _crs_key(meta: dict[str, Any]) -> tuple[Any, ...]:
    epsg = meta.get("epsg")
    if epsg is not None:
        return ("epsg", int(epsg))
    wkt = str(meta.get("wkt") or "").strip()
    return ("wkt", wkt)


def _transform_bounds_to_ref_crs(
    bounds: list[float],
    src_wkt: str,
    src_epsg: int | None,
    ref_wkt: str,
    ref_epsg: int | None,
) -> list[float] | None:
    if (src_epsg is not None and ref_epsg is not None and src_epsg == ref_epsg) or (
        src_wkt and ref_wkt and src_wkt == ref_wkt
    ):
        return list(bounds)
    if (not src_wkt and src_epsg is None) or (not ref_wkt and ref_epsg is None):
        return None
    from osgeo import osr

    src_srs = osr.SpatialReference()
    if src_wkt:
        src_srs.ImportFromWkt(src_wkt)
    elif src_epsg is not None:
        src_srs.ImportFromEPSG(int(src_epsg))
    src_srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)

    ref_srs = osr.SpatialReference()
    if ref_wkt:
        ref_srs.ImportFromWkt(ref_wkt)
    elif ref_epsg is not None:
        ref_srs.ImportFromEPSG(int(ref_epsg))
    ref_srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)

    if src_srs.IsSame(ref_srs):
        return list(bounds)

    tx = osr.CoordinateTransformation(src_srs, ref_srs)
    x0, y0, x1, y1 = bounds
    xm = 0.5 * (x0 + x1)
    ym = 0.5 * (y0 + y1)
    sample_pts = [
        (x0, y0),
        (x1, y0),
        (x1, y1),
        (x0, y1),
        (xm, y0),
        (xm, y1),
        (x0, ym),
        (x1, ym),
    ]
    xs: list[float] = []
    ys: list[float] = []
    for px, py in sample_pts:
        pt = tx.TransformPoint(float(px), float(py))
        if not (math.isfinite(pt[0]) and math.isfinite(pt[1])):
            return None
        xs.append(float(pt[0]))
        ys.append(float(pt[1]))
    return [min(xs), min(ys), max(xs), max(ys)]


def analyze_pair_stack_geometry(pairs: list[dict[str, Any]]) -> dict[str, Any]:
    if not pairs:
        return {
            "pair_count": 0,
            "epoch_count": 0,
            "epochs": [],
            "has_common_overlap": False,
            "needs_clip_align": False,
            "common_bounds": None,
            "crs_epsg": None,
            "crs_wkt": "",
            "crs_consistent": True,
            "missing_crs": False,
            "pixel_size": None,
            "common_dims": None,
            "estimated_stack_mb": 0.0,
            "conncomp_count": 0,
            "water_mask_count": 0,
        }

    metas = []
    for p in pairs:
        m = inspect_raster_meta(p["unw_phase"])
        p["meta"] = m
        metas.append(m)

    missing_crs = any((not str(m.get("wkt") or "").strip()) and (m.get("epsg") is None) for m in metas)

    # Pick the majority CRS as reference (tie-breaking by first occurrence) so
    # same-track cross-UTM stacks (e.g. EPSG:32649 + 32650 across a 6-deg zone
    # boundary) project onto the dominant zone cleanly.
    crs_counts: dict[tuple[Any, ...], int] = {}
    crs_first_meta: dict[tuple[Any, ...], dict[str, Any]] = {}
    for m in metas:
        key = _crs_key(m)
        crs_counts[key] = crs_counts.get(key, 0) + 1
        if key not in crs_first_meta:
            crs_first_meta[key] = m
    dominant_key = max(crs_counts.keys(), key=lambda k: crs_counts[k])
    ref = crs_first_meta[dominant_key]
    ref_epsg = ref["epsg"]
    ref_wkt = str(ref.get("wkt") or "")
    crs_consistent = (not missing_crs) and all(_crs_key(m) == dominant_key for m in metas)

    transformed_bounds: list[list[float]] = []
    transform_ok = not missing_crs
    if transform_ok:
        for m in metas:
            try:
                tb = _transform_bounds_to_ref_crs(
                    m["bounds"],
                    str(m.get("wkt") or ""),
                    m.get("epsg"),
                    ref_wkt,
                    ref_epsg,
                )
            except Exception:
                tb = None
            if tb is None:
                transform_ok = False
                break
            transformed_bounds.append(tb)

    if transform_ok and transformed_bounds:
        min_x = max(b[0] for b in transformed_bounds)
        min_y = max(b[1] for b in transformed_bounds)
        max_x = min(b[2] for b in transformed_bounds)
        max_y = min(b[3] for b in transformed_bounds)
        has_overlap = (max_x > min_x) and (max_y > min_y)
    else:
        min_x = min_y = max_x = max_y = 0.0
        has_overlap = False

    all_clipped = all(p["is_clipped"] for p in pairs)
    any_clipped = any(p["is_clipped"] for p in pairs)
    same_dims = all(m["width"] == ref["width"] and m["height"] == ref["height"] for m in metas)
    same_bounds = crs_consistent and all(
        abs(m["bounds"][i] - ref["bounds"][i]) <= max(ref["dx"], ref["dy"]) * 0.25
        for m in metas
        for i in range(4)
    )
    needs_clip_align = not (
        same_dims and same_bounds and crs_consistent and (all_clipped or not any_clipped)
    )

    epochs = sorted(
        {
            d
            for p in pairs
            for d in (p["date1"], p["date2"])
            if d is not None
        }
    )
    dx = ref["dx"]
    dy = ref["dy"]
    common_w = int(round((max_x - min_x) / dx)) if has_overlap and dx > 0 else ref["width"]
    common_h = int(round((max_y - min_y) / dy)) if has_overlap and dy > 0 else ref["height"]
    # Estimate unw+corr+timeseries+intermediate Float32 peak memory in MB
    estimated_mb = (
        max(len(pairs), len(epochs)) * max(common_w, 1) * max(common_h, 1) * 4 * 4
    ) / (1024.0 * 1024.0)

    return {
        "pair_count": len(pairs),
        "epoch_count": len(epochs),
        "epochs": epochs,
        "has_common_overlap": has_overlap,
        "needs_clip_align": needs_clip_align,
        "common_bounds": [min_x, min_y, max_x, max_y] if has_overlap else None,
        "crs_epsg": ref_epsg,
        "crs_wkt": ref_wkt,
        "crs_consistent": crs_consistent,
        "missing_crs": missing_crs,
        "pixel_size": [dx, dy],
        "common_dims": [common_w, common_h],
        "estimated_stack_mb": round(estimated_mb, 2),
        "conncomp_count": sum(1 for p in pairs if p["conncomp"] is not None),
        "water_mask_count": sum(1 for p in pairs if p["water_mask"] is not None),
        "all_clipped": all_clipped,
    }


def mode_probe(cfg: dict[str, Any]) -> dict[str, Any]:
    input_dir = Path(cfg["input_dir"])
    packages: dict[str, str | None] = {}
    for mod_name, label in [
        ("mintpy", "mintpy"),
        ("h5py", "h5py"),
        ("osgeo.gdal", "gdal"),
        ("numpy", "numpy"),
        ("scipy", "scipy"),
        ("pyproj", "pyproj"),
        ("pyogrio", "pyogrio"),
        ("matplotlib", "matplotlib"),
    ]:
        try:
            m = __import__(mod_name, fromlist=["__version__"])
            ver = getattr(m, "__version__", None)
            if mod_name == "osgeo.gdal":
                ver = m.VersionInfo("RELEASE_NAME")
            packages[label] = str(ver) if ver else "available"
        except Exception:
            packages[label] = None

    numpy_compat = check_mintpy_numpy_compatibility(require_mintpy=False)
    pairs = discover_hyp3_pairs(input_dir)
    if not pairs:
        nisar_files = discover_nisar_gunw_files(input_dir)
        if nisar_files:
            geom = probe_nisar_gunw_stack(nisar_files)
            geom["packages"] = packages
            geom["python_version"] = sys.version.split()[0]
            geom["numpy2_compatible"] = bool(numpy_compat["compatible"])
            geom["numpy2_issue"] = None if numpy_compat["compatible"] else numpy_compat
            geom["mintpy_ready"] = bool(
                packages.get("mintpy")
                and packages.get("h5py")
                and packages.get("gdal")
                and numpy_compat["compatible"]
            )
            geom["shp_dbf_exceeds_255"] = (FIXED_DBF_VECTOR_COLS + geom["epoch_count"]) > MAX_DBF_COLUMNS
            return {"ok": True, "probe": geom}
    geom = analyze_pair_stack_geometry(pairs)
    geom["packages"] = packages
    geom["python_version"] = sys.version.split()[0]
    geom["numpy2_compatible"] = bool(numpy_compat["compatible"])
    geom["numpy2_issue"] = None if numpy_compat["compatible"] else numpy_compat
    geom["mintpy_ready"] = bool(
        packages.get("mintpy")
        and packages.get("h5py")
        and packages.get("gdal")
        and numpy_compat["compatible"]
    )
    geom["shp_dbf_exceeds_255"] = (FIXED_DBF_VECTOR_COLS + geom["epoch_count"]) > MAX_DBF_COLUMNS
    return {"ok": True, "probe": geom}


NISAR_SPEED_OF_LIGHT_M_S = 299_792_458.0
NISAR_EARTH_RADIUS_M = 6_371_000.0
NISAR_NOMINAL_HEIGHT_M = 747_000.0
NISAR_ADAPTER_VERSION = "3"
NISAR_NOMINAL_WAVELENGTH_M = {
    "L": 0.238403545,
    "S": 0.093685143,
}
NISAR_PREFERRED_POLS = ("HH", "VV", "HV", "VH")
NISAR_ADAPTATION_MANIFEST_NAME = "adaptation_manifest.json"
_NISAR_GUNW_RE = re.compile(r"^NISAR_(L2|S2|LSAR|SSAR)_[A-Z0-9]+_GUNW_.*\.h5(df5)?$", re.IGNORECASE)
_NISAR_DATE_RE = re.compile(r"^\d{8}$")
_NISAR_TRACK_RE = re.compile(r"^NISAR_(?:L2|S2|LSAR|SSAR)_[A-Z0-9]+_GUNW_\d{3}_(\d{3})_([AD])_", re.IGNORECASE)


def discover_nisar_gunw_files(input_dir: Path, max_depth: int = 3) -> list[Path]:
    if not input_dir.is_dir():
        return []
    skip_dirs = {
        "inputs",
        "pic",
        "derived",
        "exports",
        "mintpy",
        "aligned",
        "nisar_gunw_adapted",
        "__pycache__",
    }
    found: list[Path] = []
    seen: set[Path] = set()

    def _walk(cur: Path, depth: int) -> None:
        if depth > max_depth:
            return
        try:
            children = sorted(cur.iterdir())
        except OSError:
            return
        for child in children:
            if child.name.startswith(".") or child.is_symlink():
                continue
            if child.is_file():
                low = child.name.lower()
                if (low.endswith(".h5") or low.endswith(".hdf5")) and _NISAR_GUNW_RE.match(child.name):
                    res = child.resolve()
                    if res not in seen:
                        seen.add(res)
                        found.append(res)
            elif child.is_dir() and child.name not in skip_dirs:
                _walk(child, depth + 1)

    _walk(input_dir, 0)
    return sorted(found)


def _decode_scalar_str(val: Any) -> str | None:
    if val is None:
        return None
    if hasattr(val, "shape") and getattr(val, "shape", ()) != ():
        arr = val.ravel()
        if arr.size == 0:
            return None
        val = arr[0]
    if isinstance(val, (bytes, bytearray)):
        return val.decode("utf-8", errors="ignore").strip()
    return str(val).strip()


def _detect_nisar_sar_group(h5: Any) -> tuple[str, str]:
    science = h5.get("science")
    if science is not None:
        if "LSAR" in science and "GUNW" in science["LSAR"]:
            return "LSAR", "L"
        if "SSAR" in science and "GUNW" in science["SSAR"]:
            return "SSAR", "S"
    raise WorkerError(
        "NISAR_GUNW_INVALID_STRUCTURE",
        "HDF5 文件缺少 /science/LSAR/GUNW 或 /science/SSAR/GUNW 数据组。",
    )


def _parse_nisar_pair_dates_from_name(name: str) -> tuple[str, str] | None:
    """Parse (ref_date, sec_date) from a 4-timestamp official or 2-date legacy NISAR GUNW filename."""
    timestamps = re.findall(r"(?<!\d)((?:19|20)\d{6})T\d{6}(?!\d)", name)
    if len(timestamps) >= 4:
        ref_date, sec_date = timestamps[0], timestamps[2]
        if (
            _is_valid_yyyymmdd(ref_date)
            and _is_valid_yyyymmdd(sec_date)
            and ref_date != sec_date
        ):
            return ref_date, sec_date
        return None
    if len(timestamps) >= 2:
        distinct_ts: list[str] = []
        for d in timestamps:
            if _is_valid_yyyymmdd(d) and (not distinct_ts or distinct_ts[-1] != d):
                distinct_ts.append(d)
        if len(distinct_ts) >= 2 and distinct_ts[0] != distinct_ts[1]:
            return distinct_ts[0], distinct_ts[1]
        return None
    dates = re.findall(r"(?<!\d)((?:19|20)\d{6})(?!\d)", name)
    distinct_dates: list[str] = []
    for d in dates:
        if _is_valid_yyyymmdd(d) and (not distinct_dates or distinct_dates[-1] != d):
            distinct_dates.append(d)
    if len(distinct_dates) >= 2 and distinct_dates[0] != distinct_dates[1]:
        return distinct_dates[0], distinct_dates[1]
    return None


def _read_nisar_dates(h5: Any, sar_group: str, filename: str) -> tuple[str | None, str | None]:
    id_grp = h5.get(f"science/{sar_group}/identification")
    d1: str | None = None
    d2: str | None = None
    if id_grp is not None:
        for key in ("referenceZeroDopplerStartTime", "referenceZeroDopplerEndTime"):
            if key in id_grp:
                s = _decode_scalar_str(id_grp[key][()])
                if s:
                    m = re.search(r"(20\d{2})-?(\d{2})-?(\d{2})", s)
                    if m:
                        d1 = f"{m.group(1)}{m.group(2)}{m.group(3)}"
                        break
        for key in ("secondaryZeroDopplerStartTime", "secondaryZeroDopplerEndTime"):
            if key in id_grp:
                s = _decode_scalar_str(id_grp[key][()])
                if s:
                    m = re.search(r"(20\d{2})-?(\d{2})-?(\d{2})", s)
                    if m:
                        d2 = f"{m.group(1)}{m.group(2)}{m.group(3)}"
                        break
    if d1 is None or d2 is None:
        parsed = _parse_nisar_pair_dates_from_name(filename)
        if parsed:
            d1 = d1 or parsed[0]
            d2 = d2 or parsed[1]
    if d1 is not None and d2 is not None and d1 == d2:
        return None, None
    return d1, d2


def _parse_iso_datetime(raw: str | None) -> Any | None:
    import datetime

    if not raw:
        return None
    txt = raw.strip()
    if txt.endswith("Z"):
        txt = txt[:-1] + "+00:00"
    try:
        dt = datetime.datetime.fromisoformat(txt)
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=datetime.timezone.utc)
        else:
            dt = dt.astimezone(datetime.timezone.utc)
        return dt
    except ValueError:
        return None


def _utc_seconds_of_day(dt: Any) -> float:
    return dt.hour * 3600.0 + dt.minute * 60.0 + dt.second + dt.microsecond / 1_000_000.0


def _is_supported_mintpy_epsg(epsg: int | None) -> bool:
    if epsg is None:
        return True
    return epsg == 4326 or (32601 <= epsg <= 32660) or (32701 <= epsg <= 32760)


def _is_valid_yyyymmdd(val: str | None) -> bool:
    import datetime

    if not val or not _NISAR_DATE_RE.match(val):
        return False
    try:
        datetime.date(int(val[0:4]), int(val[4:6]), int(val[6:8]))
        return True
    except ValueError:
        return False


def _normalize_pass_direction(raw: str | None) -> str | None:
    if not raw:
        return None
    up = raw.strip().upper()
    if up.startswith("ASC"):
        return "ASCENDING"
    if up.startswith("DESC"):
        return "DESCENDING"
    return up or None


def _compute_utm_zone_from_epsg(epsg: int | None) -> str | None:
    if epsg is None:
        return None
    if 32601 <= epsg <= 32660:
        return f"{epsg - 32600}N"
    if 32701 <= epsg <= 32760:
        return f"{epsg - 32700}S"
    return None


def _compute_bounds_from_axes(x_coords: Any, y_coords: Any) -> tuple[list[float], float, float, int, int] | None:
    import numpy as np

    x = np.asarray(x_coords, dtype=np.float64).ravel()
    y = np.asarray(y_coords, dtype=np.float64).ravel()
    if x.size == 0 or y.size == 0 or not np.all(np.isfinite(x)) or not np.all(np.isfinite(y)):
        return None
    dx = abs(float(x[1] - x[0])) if x.size >= 2 else 1.0
    dy = abs(float(y[1] - y[0])) if y.size >= 2 else 1.0
    if dx <= 0.0 or dy <= 0.0:
        return None
    xmin = float(np.min(x)) - 0.5 * dx
    xmax = float(np.max(x)) + 0.5 * dx
    ymin = float(np.min(y)) - 0.5 * dy
    ymax = float(np.max(y)) + 0.5 * dy
    return [xmin, ymin, xmax, ymax], dx, dy, int(x.size), int(y.size)


def _compute_nisar_raw_input_signature_py(
    files: list[Path],
    frequency: str,
    requested_pol: str | None,
    apply_iono: bool,
    min_coh_mask: float | None,
    dem_path: Path | None = None,
) -> str:
    pol_norm = str(requested_pol).strip().upper() if requested_pol else "AUTO"
    if not pol_norm:
        pol_norm = "AUTO"
    coh_norm = f"{min_coh_mask:.6f}" if min_coh_mask is not None else "none"
    if dem_path is not None:
        try:
            dst = dem_path.stat()
            d_secs = int(dst.st_mtime_ns // 1_000_000_000)
            d_nanos = int(dst.st_mtime_ns % 1_000_000_000)
            dem_sig = f"{dem_path.name}:{dst.st_size}:{d_secs}:{d_nanos}"
        except OSError:
            dem_sig = f"{dem_path.name}:0:0:0"
    else:
        dem_sig = "none"
    h = hashlib.sha256()
    h.update(b"eostage-nisar-adapt-v:")
    h.update(NISAR_ADAPTER_VERSION.encode("utf-8"))
    h.update(f"|freq={frequency}|pol={pol_norm}|iono={str(apply_iono).lower()}|coh={coh_norm}|dem={dem_sig}".encode("utf-8"))
    rows: list[str] = []
    for p in files:
        try:
            st = p.stat()
            secs = int(st.st_mtime_ns // 1_000_000_000)
            nanos = int(st.st_mtime_ns % 1_000_000_000)
            rows.append(f"{p.name}:{st.st_size}:{secs}:{nanos}")
        except OSError:
            rows.append(f"{p.name}:0:0:0")
    for r in sorted(rows):
        h.update(b"|in:")
        h.update(r.encode("utf-8"))
    return h.hexdigest()[:24]


def _read_nisar_granule_probe(h5_path: Path, req_freq: str = "A") -> dict[str, Any]:
    import h5py
    import numpy as np

    with h5py.File(h5_path, "r") as h5:
        sar_group, band = _detect_nisar_sar_group(h5)
        grids = h5[f"science/{sar_group}/GUNW/grids"]
        avail_freqs = [
            f_name.replace("frequency", "")
            for f_name in sorted(grids.keys())
            if f_name in ("frequencyA", "frequencyB")
        ]
        freq_key = f"frequency{req_freq}"
        avail_pols: list[str] = []
        pol_key_map: dict[str, str] = {}
        ionosphere_pols: list[str] = []
        epsg: int | None = None
        bounds: list[float] | None = None
        dx: float | None = None
        dy: float | None = None
        width: int | None = None
        height: int | None = None
        center_freq_hz: float | None = None
        wavelength_m = NISAR_NOMINAL_WAVELENGTH_M[band]
        alooks: int | None = None
        rlooks: int | None = None
        ncorrlooks: float | None = None

        if freq_key in grids:
            fgrp = grids[freq_key]
            if "centerFrequency" in fgrp:
                cf_val = float(np.asarray(fgrp["centerFrequency"][()]).ravel()[0])
                if math.isfinite(cf_val) and cf_val > 0.0:
                    center_freq_hz = cf_val
                    wavelength_m = NISAR_SPEED_OF_LIGHT_M_S / cf_val
            unw_root = fgrp.get("unwrappedInterferogram")
            if unw_root is not None:
                for p_name in sorted(unw_root.keys()):
                    pgrp = unw_root[p_name]
                    if hasattr(pgrp, "keys") and "unwrappedPhase" in pgrp:
                        up_name = p_name.upper()
                        avail_pols.append(up_name)
                        pol_key_map[up_name] = p_name
                        if "ionospherePhaseScreen" in pgrp:
                            ionosphere_pols.append(up_name)
                if "projection" in unw_root:
                    try:
                        epsg = int(np.asarray(unw_root["projection"][()]).ravel()[0])
                    except Exception:
                        epsg = None
                if avail_pols:
                    first_pol = unw_root[pol_key_map[avail_pols[0]]]
                    if epsg is None and "projection" in first_pol:
                        try:
                            epsg = int(np.asarray(first_pol["projection"][()]).ravel()[0])
                        except Exception:
                            epsg = None
                    x_ds = first_pol.get("xCoordinates") if "xCoordinates" in first_pol else unw_root.get("xCoordinates")
                    y_ds = first_pol.get("yCoordinates") if "yCoordinates" in first_pol else unw_root.get("yCoordinates")
                    if x_ds is not None and y_ds is not None:
                        binfo = _compute_bounds_from_axes(x_ds[()], y_ds[()])
                        if binfo is not None:
                            bounds, dx, dy, width, height = binfo

        # Read processing looks metadata when present.
        params_path = (
            f"science/{sar_group}/GUNW/metadata/processingInformation/"
            f"parameters/unwrappedInterferogram/{freq_key}"
        )
        p_grp = h5.get(params_path)
        if p_grp is not None:
            for lk_name, target in (("numberOfAzimuthLooks", "a"), ("numberOfRangeLooks", "r")):
                if lk_name in p_grp:
                    try:
                        val = int(round(float(np.asarray(p_grp[lk_name][()]).ravel()[0])))
                        if val > 0:
                            if target == "a":
                                alooks = val
                            else:
                                rlooks = val
                    except Exception:
                        pass
            if "numberOfIndependentLooks" in p_grp:
                try:
                    val = float(np.asarray(p_grp["numberOfIndependentLooks"][()]).ravel()[0])
                    if math.isfinite(val) and val > 0.0:
                        ncorrlooks = val
                except Exception:
                    pass

        d1, d2 = _read_nisar_dates(h5, sar_group, h5_path.name)
        pass_dir: str | None = None
        relative_orbit: int | None = None
        center_line_utc: float | None = None
        id_grp = h5.get(f"science/{sar_group}/identification")
        if id_grp is not None:
            if "orbitPassDirection" in id_grp:
                pass_dir = _normalize_pass_direction(_decode_scalar_str(id_grp["orbitPassDirection"][()]))
            if "trackNumber" in id_grp:
                try:
                    relative_orbit = int(np.asarray(id_grp["trackNumber"][()]).ravel()[0])
                except Exception:
                    relative_orbit = None
            dt_start = _parse_iso_datetime(_decode_scalar_str(id_grp["referenceZeroDopplerStartTime"][()])) if "referenceZeroDopplerStartTime" in id_grp else None
            dt_end = _parse_iso_datetime(_decode_scalar_str(id_grp["referenceZeroDopplerEndTime"][()])) if "referenceZeroDopplerEndTime" in id_grp else None
            if dt_start is not None and dt_end is not None:
                dt_mid = dt_start + (dt_end - dt_start) / 2
                center_line_utc = _utc_seconds_of_day(dt_mid)
            elif dt_start is not None:
                center_line_utc = _utc_seconds_of_day(dt_start)
            elif dt_end is not None:
                center_line_utc = _utc_seconds_of_day(dt_end)

        if relative_orbit is None or pass_dir is None:
            m_trk = _NISAR_TRACK_RE.match(h5_path.name)
            if m_trk:
                if relative_orbit is None:
                    relative_orbit = int(m_trk.group(1))
                if pass_dir is None:
                    pass_dir = "ASCENDING" if m_trk.group(2).upper() == "A" else "DESCENDING"

        return {
            "file_path": str(h5_path),
            "filename": h5_path.name,
            "band": band,
            "sar_group": sar_group,
            "epsg": epsg,
            "frequencies": avail_freqs,
            "polarizations": avail_pols,
            "pol_key_map": pol_key_map,
            "ionosphere_pols": sorted(ionosphere_pols),
            "has_ionosphere": bool(ionosphere_pols),
            "bounds": bounds,
            "dx": dx,
            "dy": dy,
            "width": width,
            "height": height,
            "center_frequency_hz": center_freq_hz,
            "wavelength_m": wavelength_m,
            "alooks": alooks,
            "rlooks": rlooks,
            "ncorrlooks": ncorrlooks,
            "center_line_utc": center_line_utc,
            "date1": d1,
            "date2": d2,
            "pass_direction": pass_dir,
            "relative_orbit": relative_orbit,
        }


def _compute_common_grid_from_probes(probes: list[dict[str, Any]]) -> dict[str, Any]:
    with_bounds = [p for p in probes if p.get("bounds") and p.get("dx") and p.get("dy")]
    if not with_bounds:
        return {
            "has_common_overlap": False,
            "common_bounds": None,
            "pixel_size": None,
            "common_dims": None,
            "needs_clip_align": False,
        }
    inter_xmin = max(float(p["bounds"][0]) for p in with_bounds)
    inter_ymin = max(float(p["bounds"][1]) for p in with_bounds)
    inter_xmax = min(float(p["bounds"][2]) for p in with_bounds)
    inter_ymax = min(float(p["bounds"][3]) for p in with_bounds)
    ref_dx = min(float(p["dx"]) for p in with_bounds)
    ref_dy = min(float(p["dy"]) for p in with_bounds)
    has_overlap = (inter_xmax > inter_xmin) and (inter_ymax > inter_ymin) and ref_dx > 0 and ref_dy > 0
    if not has_overlap:
        return {
            "has_common_overlap": False,
            "common_bounds": None,
            "pixel_size": [ref_dx, ref_dy],
            "common_dims": None,
            "needs_clip_align": True,
        }
    common_w = max(1, int(round((inter_xmax - inter_xmin) / ref_dx)))
    common_h = max(1, int(round((inter_ymax - inter_ymin) / ref_dy)))
    ref = with_bounds[0]
    same_grid = all(
        abs(float(p["bounds"][i]) - float(ref["bounds"][i])) <= max(ref_dx, ref_dy) * 0.25
        for p in with_bounds
        for i in range(4)
    ) and all(
        p.get("width") == ref.get("width") and p.get("height") == ref.get("height")
        for p in with_bounds
    ) and all(
        abs(float(p["dx"]) - ref_dx) <= ref_dx * 1e-4
        and abs(float(p["dy"]) - ref_dy) <= ref_dy * 1e-4
        for p in with_bounds
    )
    return {
        "has_common_overlap": True,
        "common_bounds": [inter_xmin, inter_ymin, inter_xmin + common_w * ref_dx, inter_ymin + common_h * ref_dy],
        "pixel_size": [ref_dx, ref_dy],
        "common_dims": [common_w, common_h],
        "needs_clip_align": not same_grid,
    }


def _validate_nisar_stack_probes(
    probes: list[dict[str, Any]],
    frequency: str,
    requested_pol: str | None,
    apply_iono: bool,
) -> dict[str, Any]:
    if not probes:
        raise WorkerError(
            "NISAR_GUNW_EMPTY_STACK",
            "未在输入目录中找到任何 NISAR L2 GUNW HDF5 文件（*.h5）。",
        )
    freq = str(frequency or "A").strip().upper()
    if freq.startswith("FREQUENCY"):
        freq = freq[len("FREQUENCY"):]
    if freq not in ("A", "B"):
        raise WorkerError(
            "NISAR_GUNW_INVALID_FREQUENCY",
            f"不支持的 NISAR GUNW 频率标识 `{freq}`，仅支持 `A` 或 `B`。",
        )

    bands = sorted({str(p["band"]).upper() for p in probes})
    if len(bands) > 1:
        raise WorkerError(
            "NISAR_GUNW_MIXED_BAND",
            f"检测到混合雷达波段 ({', '.join(bands)})，禁止将 L 与 S 波段 GUNW 混入同一时序栈。",
        )
    band = bands[0]

    pass_dirs = sorted({str(p["pass_direction"]).upper() for p in probes if p.get("pass_direction")})
    if len(pass_dirs) > 1:
        raise WorkerError(
            "NISAR_GUNW_MIXED_ORBIT_DIRECTION",
            f"检测到升轨与降轨混用 ({', '.join(pass_dirs)})，禁止将不同观察几何的 GUNW 混入同一 LOS 时序栈。",
        )

    tracks = sorted({int(p["relative_orbit"]) for p in probes if p.get("relative_orbit") is not None})
    if len(tracks) > 1:
        raise WorkerError(
            "NISAR_GUNW_MIXED_TRACK",
            f"检测到不同相对轨道号 ({', '.join(str(t) for t in tracks)})，请按相同轨道拆分后再运行 MintPy。",
        )

    epsgs = sorted({int(p["epsg"]) for p in probes if p.get("epsg") is not None})
    if len(epsgs) > 1:
        listed = ", ".join(f"EPSG:{e}" for e in epsgs)
        raise WorkerError(
            "NISAR_GUNW_MIXED_UTM",
            f"检测到不同投影坐标系 ({listed})，请按相同 UTM 带拆分后再运行 MintPy。",
        )
    epsg = epsgs[0] if epsgs else None
    if not _is_supported_mintpy_epsg(epsg):
        raise WorkerError(
            "NISAR_GUNW_UNSUPPORTED_CRS",
            f"MintPy 坐标转换仅支持 EPSG:4326 与 UTM（EPSG:32601..32660 / 32701..32760），暂不支持投影 EPSG:{epsg}。",
        )

    for p in probes:
        if (
            not _is_valid_yyyymmdd(p.get("date1"))
            or not _is_valid_yyyymmdd(p.get("date2"))
            or p.get("date1") == p.get("date2")
        ):
            raise WorkerError(
                "NISAR_GUNW_INVALID_PAIR_DATES",
                f"文件 `{p['filename']}` 缺少合法的参考/辅助采集日期 (YYYYMMDD) 或参考/辅助日期相同。",
            )

    for p in probes:
        freqs = [str(f).upper() for f in (p.get("frequencies") or [])]
        if freq not in freqs:
            raise WorkerError(
                "NISAR_GUNW_MIXED_FREQUENCY",
                f"文件 `{p['filename']}` 不包含请求频率 `frequency{freq}`（可用: {', '.join(freqs) or 'none'}）。",
            )

    common_pols: set[str] | None = None
    for p in probes:
        pset = {str(pol).upper() for pol in (p.get("polarizations") or [])}
        if not pset:
            raise WorkerError(
                "NISAR_GUNW_MISSING_COMMON_POL",
                f"文件 `{p['filename']}` 未检测到可用极化通道。",
            )
        common_pols = pset if common_pols is None else (common_pols & pset)

    if not common_pols:
        raise WorkerError(
            "NISAR_GUNW_MISSING_COMMON_POL",
            "干涉栈各景之间没有共有极化通道，禁止混用不同极化进行时序反演。",
        )

    req_pol = str(requested_pol).strip().upper() if requested_pol else ""
    if req_pol and req_pol != "AUTO":
        if req_pol not in common_pols:
            raise WorkerError(
                "NISAR_GUNW_MISSING_COMMON_POL",
                f"请求的极化 `{req_pol}` 未在全部 GUNW 文件中共存（共有极化: {', '.join(sorted(common_pols))}）。",
            )
        selected_pol = req_pol
    else:
        selected_pol = next((p for p in NISAR_PREFERRED_POLS if p in common_pols), sorted(common_pols)[0])

    grid_info = _compute_common_grid_from_probes(probes)
    if any(p.get("bounds") for p in probes) and not grid_info["has_common_overlap"]:
        raise WorkerError(
            "INSAR_NO_COMMON_OVERLAP",
            "所选 NISAR L2 GUNW 干涉栈各景之间没有空间公共重叠区域，请按同一覆盖区拆分后再运行。",
        )

    # Evaluate ionosphere availability strictly on the RESOLVED selected polarization.
    iono_avail = sum(
        1
        for p in probes
        if selected_pol in {str(x).upper() for x in (p.get("ionosphere_pols") or [])}
    )
    iono_missing = len(probes) - iono_avail
    return {
        "band": band,
        "sar_group": probes[0]["sar_group"],
        "frequency": freq,
        "selected_polarization": selected_pol,
        "common_polarizations": sorted(common_pols),
        "epsg": epsg,
        "pair_count": len(probes),
        "ionosphere_available_count": iono_avail,
        "ionosphere_missing_count": iono_missing,
        "grid_info": grid_info,
        "pass_direction": pass_dirs[0] if pass_dirs else None,
        "relative_orbit": tracks[0] if tracks else None,
    }


def probe_nisar_gunw_stack(nisar_files: list[Path], req_freq: str = "A") -> dict[str, Any]:
    probes = [_read_nisar_granule_probe(p, req_freq) for p in nisar_files]
    epochs = sorted({d for p in probes for d in (p.get("date1"), p.get("date2")) if d})
    epsgs = sorted({int(p["epsg"]) for p in probes if p.get("epsg") is not None})
    bands = sorted({p["band"] for p in probes})
    common_pols: set[str] | None = None
    all_freqs: set[str] = set()
    for p in probes:
        all_freqs.update(p.get("frequencies") or [])
        pset = set(p.get("polarizations") or [])
        common_pols = pset if common_pols is None else (common_pols & pset)
    selected_pol = (
        next((pol for pol in NISAR_PREFERRED_POLS if common_pols and pol in common_pols), sorted(common_pols)[0])
        if common_pols
        else None
    )
    iono_count = (
        sum(1 for p in probes if selected_pol in (p.get("ionosphere_pols") or []))
        if selected_pol
        else 0
    )
    crs_consistent = len(epsgs) <= 1
    grid_info = _compute_common_grid_from_probes(probes)
    has_overlap = crs_consistent and len(probes) > 0 and grid_info["has_common_overlap"]
    return {
        "source_kind": "nisar_gunw",
        "band": bands[0] if len(bands) == 1 else ",".join(bands),
        "wavelength_m": probes[0]["wavelength_m"] if probes else None,
        "available_frequencies": sorted(all_freqs),
        "common_polarizations": sorted(common_pols or set()),
        "selected_polarization": selected_pol,
        "ionosphere_available_count": iono_count,
        "pair_count": len(probes),
        "epoch_count": len(epochs),
        "epochs": epochs,
        "has_common_overlap": has_overlap,
        "needs_clip_align": grid_info["needs_clip_align"],
        "common_bounds": grid_info["common_bounds"],
        "crs_epsg": epsgs[0] if len(epsgs) == 1 else None,
        "crs_consistent": crs_consistent,
        "pixel_size": grid_info["pixel_size"],
        "common_dims": grid_info["common_dims"],
        "estimated_stack_mb": 0.0,
        "conncomp_count": len(probes),
        "water_mask_count": 0,
    }


def _extract_masked_float32(ds: Any) -> Any:
    import numpy as np

    raw = np.asarray(ds[()])
    fill_attr = ds.attrs.get("_FillValue", None)
    arr = raw.astype(np.float32, copy=True)
    bad = ~np.isfinite(arr)
    if fill_attr is not None:
        try:
            fv = float(np.asarray(fill_attr).ravel()[0])
            if math.isfinite(fv):
                if abs(fv) >= 1e3:
                    bad |= np.isclose(arr, np.float32(fv), rtol=1e-5, atol=1e-3)
                else:
                    bad |= arr == np.float32(fv)
            else:
                bad |= np.isnan(arr)
        except Exception:
            pass
    arr[bad] = np.nan
    return arr


def _normalize_to_north_up(arr: Any, x_coords: Any, y_coords: Any) -> tuple[Any, Any, Any, list[float]]:
    import numpy as np

    data = np.asarray(arr, dtype=np.float32)
    x = np.asarray(x_coords, dtype=np.float64).ravel()
    y = np.asarray(y_coords, dtype=np.float64).ravel()

    if y.size >= 2 and y[0] < y[-1]:
        data = data[::-1, :].copy()
        y = y[::-1].copy()
    if x.size >= 2 and x[0] > x[-1]:
        data = data[:, ::-1].copy()
        x = x[::-1].copy()

    dx = abs(float(x[1] - x[0])) if x.size >= 2 else 1.0
    dy = abs(float(y[1] - y[0])) if y.size >= 2 else 1.0
    x_origin = float(x[0]) - 0.5 * dx
    y_origin = float(y[0]) + 0.5 * dy
    gt = [x_origin, dx, 0.0, y_origin, 0.0, -dy]
    return data, x, y, gt


def _bilinear_resample_masked(src: Any, src_x: Any, src_y: Any, dst_x: Any, dst_y: Any) -> Any:
    """Pure-NumPy masked bilinear resampling supporting ascending or descending axes.

    Any pixel receiving non-zero weight from a NaN/FillValue source pixel becomes NaN,
    guaranteeing zero contamination from invalid fill pixels.
    """
    import numpy as np

    z = np.asarray(src, dtype=np.float64)
    sx = np.asarray(src_x, dtype=np.float64).ravel()
    sy = np.asarray(src_y, dtype=np.float64).ravel()
    dx = np.asarray(dst_x, dtype=np.float64).ravel()
    dy = np.asarray(dst_y, dtype=np.float64).ravel()

    if sx.size >= 2 and sx[0] > sx[-1]:
        sx = sx[::-1]
        z = z[:, ::-1]
    if sy.size >= 2 and sy[0] > sy[-1]:
        sy = sy[::-1]
        z = z[::-1, :]

    ny, nx = z.shape
    out = np.full((dy.size, dx.size), np.nan, dtype=np.float32)
    if ny == 0 or nx == 0 or dy.size == 0 or dx.size == 0:
        return out

    # Compute clamped continuous indices; out-of-range coordinates remain NaN (including singleton axes).
    tol_x = 1e-6 * max(1.0, abs(float(sx[-1] - sx[0]))) if nx > 1 else 1e-6 * max(1.0, abs(float(sx[0])))
    tol_y = 1e-6 * max(1.0, abs(float(sy[-1] - sy[0]))) if ny > 1 else 1e-6 * max(1.0, abs(float(sy[0])))
    in_x = (dx >= sx[0] - tol_x) & (dx <= sx[-1] + tol_x)
    in_y = (dy >= sy[0] - tol_y) & (dy <= sy[-1] + tol_y)

    if nx > 1:
        ix = np.searchsorted(sx, np.clip(dx, sx[0], sx[-1]), side="right") - 1
        ix0 = np.clip(ix, 0, nx - 2)
        ix1 = ix0 + 1
        denom_x = np.where(sx[ix1] != sx[ix0], sx[ix1] - sx[ix0], 1.0)
        tx = np.clip((dx - sx[ix0]) / denom_x, 0.0, 1.0)
    else:
        ix0 = np.zeros(dx.size, dtype=np.int64)
        ix1 = np.zeros(dx.size, dtype=np.int64)
        tx = np.zeros(dx.size, dtype=np.float64)

    if ny > 1:
        iy = np.searchsorted(sy, np.clip(dy, sy[0], sy[-1]), side="right") - 1
        iy0 = np.clip(iy, 0, ny - 2)
        iy1 = iy0 + 1
        denom_y = np.where(sy[iy1] != sy[iy0], sy[iy1] - sy[iy0], 1.0)
        ty = np.clip((dy - sy[iy0]) / denom_y, 0.0, 1.0)
    else:
        iy0 = np.zeros(dy.size, dtype=np.int64)
        iy1 = np.zeros(dy.size, dtype=np.int64)
        ty = np.zeros(dy.size, dtype=np.float64)

    w00 = (1.0 - ty[:, None]) * (1.0 - tx[None, :])
    w01 = (1.0 - ty[:, None]) * tx[None, :]
    w10 = ty[:, None] * (1.0 - tx[None, :])
    w11 = ty[:, None] * tx[None, :]

    v00 = z[np.ix_(iy0, ix0)]
    v01 = z[np.ix_(iy0, ix1)]
    v10 = z[np.ix_(iy1, ix0)]
    v11 = z[np.ix_(iy1, ix1)]

    # Zero-weight corners must not poison valid exact-node pixels.
    eps = 1e-12
    poisoned = (
        ((w00 > eps) & ~np.isfinite(v00))
        | ((w01 > eps) & ~np.isfinite(v01))
        | ((w10 > eps) & ~np.isfinite(v10))
        | ((w11 > eps) & ~np.isfinite(v11))
    )
    safe_v00 = np.where(w00 > eps, np.where(np.isfinite(v00), v00, 0.0), 0.0)
    safe_v01 = np.where(w01 > eps, np.where(np.isfinite(v01), v01, 0.0), 0.0)
    safe_v10 = np.where(w10 > eps, np.where(np.isfinite(v10), v10, 0.0), 0.0)
    safe_v11 = np.where(w11 > eps, np.where(np.isfinite(v11), v11, 0.0), 0.0)

    blended = w00 * safe_v00 + w01 * safe_v01 + w10 * safe_v10 + w11 * safe_v11
    in_bounds = in_y[:, None] & in_x[None, :]
    valid = in_bounds & ~poisoned
    out[valid] = blended[valid].astype(np.float32)
    return out


def _write_geotiff_float32(path: Path, arr: Any, gt: list[float], epsg: int | None) -> None:
    import numpy as np
    from osgeo import gdal, osr

    gdal.UseExceptions()
    data = np.asarray(arr, dtype=np.float32)
    h, w = data.shape
    drv = gdal.GetDriverByName("GTiff")
    ds = drv.Create(
        str(path),
        w,
        h,
        1,
        gdal.GDT_Float32,
        options=["COMPRESS=DEFLATE", "TILED=YES", "PREDICTOR=2"],
    )
    if ds is None:
        raise WorkerError("GDAL_CREATE_FAILED", f"无法创建 GeoTIFF: {path}")
    try:
        ds.SetGeoTransform(gt)
        if epsg is not None:
            srs = osr.SpatialReference()
            srs.ImportFromEPSG(int(epsg))
            ds.SetProjection(srs.ExportToWkt())
        band = ds.GetRasterBand(1)
        band.SetNoDataValue(float("nan"))
        band.WriteArray(data)
        band.FlushCache()
    finally:
        ds = None


def _compute_los_angles_deg(lx: Any, ly: Any, lz: Any) -> tuple[Any, Any]:
    import numpy as np

    norm = np.sqrt(lx * lx + ly * ly + lz * lz)
    valid = np.isfinite(norm) & (norm > 1e-6)
    inc = np.full(lx.shape, np.nan, dtype=np.float32)
    az = np.full(lx.shape, np.nan, dtype=np.float32)
    uz = np.zeros_like(norm)
    uz[valid] = np.clip(lz[valid] / norm[valid], -1.0, 1.0)
    inc[valid] = np.degrees(np.arccos(uz[valid])).astype(np.float32)
    az[valid] = np.degrees(np.arctan2(-lx[valid], ly[valid])).astype(np.float32)
    return inc, az


def _reproject_array_to_grid(
    src_arr: Any,
    src_gt: list[float],
    epsg: int | None,
    dst_gt: list[float],
    dst_w: int,
    dst_h: int,
    nearest: bool = False,
    dst_epsg: int | None = None,
) -> Any:
    """Warps a Float32 array from `src_gt` onto `(dst_gt, dst_w, dst_h)` using GDAL MEM."""
    import numpy as np
    from osgeo import gdal, osr

    gdal.UseExceptions()
    data = np.asarray(src_arr, dtype=np.float32)
    sh, sw = data.shape
    target_epsg = epsg if dst_epsg is None else dst_epsg
    crs_matches = epsg == target_epsg
    dst_dx = abs(float(dst_gt[1]))
    dst_dy = abs(float(dst_gt[5]))
    if (
        crs_matches
        and sw == dst_w
        and sh == dst_h
        and dst_dx > 0.0
        and dst_dy > 0.0
        and abs(float(src_gt[0]) - float(dst_gt[0])) <= 1e-3 * dst_dx
        and abs(float(src_gt[3]) - float(dst_gt[3])) <= 1e-3 * dst_dy
        and abs(float(src_gt[1]) - float(dst_gt[1])) <= 1e-6 * max(1.0, dst_dx)
        and abs(float(src_gt[5]) - float(dst_gt[5])) <= 1e-6 * max(1.0, dst_dy)
        and abs(float(src_gt[2])) <= 1e-9
        and abs(float(dst_gt[2])) <= 1e-9
        and abs(float(src_gt[4])) <= 1e-9
        and abs(float(dst_gt[4])) <= 1e-9
    ):
        return data

    mem_drv = gdal.GetDriverByName("MEM")
    src_ds = mem_drv.Create("", sw, sh, 1, gdal.GDT_Float32)
    src_ds.SetGeoTransform(src_gt)
    src_wkt = ""
    if epsg is not None:
        srs = osr.SpatialReference()
        srs.ImportFromEPSG(int(epsg))
        src_wkt = srs.ExportToWkt()
        src_ds.SetProjection(src_wkt)
    sband = src_ds.GetRasterBand(1)
    sband.SetNoDataValue(float("nan"))
    sband.WriteArray(data)

    dst_ds = mem_drv.Create("", dst_w, dst_h, 1, gdal.GDT_Float32)
    dst_ds.SetGeoTransform(dst_gt)
    dst_wkt = src_wkt
    if target_epsg is not None and target_epsg != epsg:
        dst_srs = osr.SpatialReference()
        dst_srs.ImportFromEPSG(int(target_epsg))
        dst_wkt = dst_srs.ExportToWkt()
    if dst_wkt:
        dst_ds.SetProjection(dst_wkt)
    dband = dst_ds.GetRasterBand(1)
    dband.SetNoDataValue(float("nan"))
    dband.Fill(float("nan"))

    alg = gdal.GRA_NearestNeighbour if nearest else gdal.GRA_Bilinear
    try:
        gdal.ReprojectImage(src_ds, dst_ds, src_wkt, dst_wkt, alg)
        out = dst_ds.GetRasterBand(1).ReadAsArray().astype(np.float32)
        return out
    finally:
        src_ds = None
        dst_ds = None


def _interpolate_cube_along_height(cube: Any, h_axis: Any, target_dem: Any) -> Any:
    """Linearly interpolates a 3-D `(N_h, N_y, N_x)` radarGrid cube at per-pixel elevation."""
    import numpy as np

    c = np.asarray(cube, dtype=np.float64)
    h = np.asarray(h_axis, dtype=np.float64).ravel()
    dem = np.asarray(target_dem, dtype=np.float64)
    if h.size != c.shape[0]:
        raise WorkerError(
            "NISAR_GUNW_INVALID_RADAR_GRID",
            f"radarGrid 3-D 立方体高程维 ({c.shape[0]}) 与 heightAboveEllipsoid ({h.size}) 不一致。",
        )
    if h.size == 1:
        return c[0].astype(np.float32)
    if h[0] > h[-1]:
        h = h[::-1]
        c = c[::-1, :, :]

    ny, nx = dem.shape
    out = np.full((ny, nx), np.nan, dtype=np.float32)
    finite_dem = np.isfinite(dem)
    if not np.any(finite_dem):
        return out
    clamped = np.clip(dem[finite_dem], h[0], h[-1])
    idx = np.searchsorted(h, clamped, side="right") - 1
    i0 = np.clip(idx, 0, h.size - 2)
    i1 = i0 + 1
    denom = np.where(h[i1] != h[i0], h[i1] - h[i0], 1.0)
    w = np.clip((clamped - h[i0]) / denom, 0.0, 1.0)
    ys, xs = np.nonzero(finite_dem)
    v0 = c[i0, ys, xs]
    v1 = c[i1, ys, xs]
    good = np.isfinite(v0) & np.isfinite(v1)
    vals = np.full(clamped.shape, np.nan, dtype=np.float32)
    vals[good] = ((1.0 - w[good]) * v0[good] + w[good] * v1[good]).astype(np.float32)
    out[ys, xs] = vals
    return out


def _promote_file_pair_atomically(
    tmp_a: Path, dst_a: Path, tmp_b: Path, dst_b: Path
) -> None:
    """Atomically promotes two staged files with backup rollback if the second replace fails."""
    bak_a: Path | None = None
    bak_b: Path | None = None
    promoted_a = False
    try:
        if dst_a.exists():
            bak_a = dst_a.with_name(f".{dst_a.name}.bak_{os.getpid()}_{os.urandom(3).hex()}")
            os.replace(dst_a, bak_a)
        if dst_b.exists():
            bak_b = dst_b.with_name(f".{dst_b.name}.bak_{os.getpid()}_{os.urandom(3).hex()}")
            os.replace(dst_b, bak_b)
        os.replace(tmp_a, dst_a)
        promoted_a = True
        os.replace(tmp_b, dst_b)
    except Exception:
        if promoted_a:
            try:
                if bak_a is not None and bak_a.exists():
                    os.replace(bak_a, dst_a)
                elif dst_a.exists():
                    dst_a.unlink()
            except OSError:
                pass
        elif bak_a is not None and bak_a.exists() and not dst_a.exists():
            try:
                os.replace(bak_a, dst_a)
            except OSError:
                pass
        if bak_b is not None and bak_b.exists() and not dst_b.exists():
            try:
                os.replace(bak_b, dst_b)
            except OSError:
                pass
        for tp in (tmp_a, tmp_b):
            if tp.exists():
                try:
                    tp.unlink()
                except OSError:
                    pass
        raise
    else:
        for bp in (bak_a, bak_b):
            if bp is not None and bp.exists():
                try:
                    bp.unlink()
                except OSError:
                    pass


def mode_adapt_nisar_gunw(cfg: dict[str, Any]) -> dict[str, Any]:
    import h5py
    import numpy as np
    import shutil

    input_dir = Path(cfg["input_dir"])
    adapted_dir = Path(cfg["adapted_dir"])
    req_freq = str(cfg.get("frequency") or "A").strip().upper()
    if req_freq.startswith("FREQUENCY"):
        req_freq = req_freq[len("FREQUENCY"):]
    req_pol = cfg.get("polarization")
    apply_iono = bool(cfg.get("apply_ionosphere_correction", True))
    min_coh_mask = cfg.get("min_coherence_mask")
    if min_coh_mask is not None:
        min_coh_mask = float(min_coh_mask)
        if not math.isfinite(min_coh_mask) or not (0.0 <= min_coh_mask <= 1.0):
            raise WorkerError(
                "NISAR_GUNW_INVALID_COHERENCE_MASK",
                f"相干性掩膜阈值 `{min_coh_mask}` 超出有效范围 [0.0, 1.0]。",
            )

    nisar_files = discover_nisar_gunw_files(input_dir)
    if not nisar_files:
        raise WorkerError(
            "NISAR_GUNW_EMPTY_STACK",
            "未在输入目录中找到任何 NISAR L2 GUNW HDF5 文件（*.h5）。",
        )

    probes = [_read_nisar_granule_probe(p, req_freq) for p in nisar_files]
    preflight = _validate_nisar_stack_probes(probes, req_freq, req_pol, apply_iono)
    selected_freq = preflight["frequency"]
    selected_pol = preflight["selected_polarization"]
    sar_group = preflight["sar_group"]
    band = preflight["band"]
    grid_info = preflight["grid_info"]
    warnings_list: list[str] = []

    ext_dem_path_raw = cfg.get("dem_path")
    ext_dem_path = Path(str(ext_dem_path_raw)) if ext_dem_path_raw else None
    raw_sig = str(cfg.get("raw_input_signature") or "").strip() or _compute_nisar_raw_input_signature_py(
        nisar_files, selected_freq, req_pol, apply_iono, min_coh_mask, ext_dem_path
    )

    # Determine common North-Up target grid across the stack.
    common_bounds = grid_info.get("common_bounds")
    pixel_size = grid_info.get("pixel_size")
    common_dims = grid_info.get("common_dims")
    target_gt: list[float] | None = None
    target_w: int | None = None
    target_h: int | None = None
    if common_bounds and pixel_size and common_dims:
        target_w, target_h = int(common_dims[0]), int(common_dims[1])
        target_gt = [
            float(common_bounds[0]),
            float(pixel_size[0]),
            0.0,
            float(common_bounds[3]),
            0.0,
            -float(pixel_size[1]),
        ]

    adapted_dir.parent.mkdir(parents=True, exist_ok=True)
    staging_dir = adapted_dir.parent / f".{adapted_dir.name}.staging_{os.getpid()}_{os.urandom(4).hex()}"
    staging_dir.mkdir(parents=True, exist_ok=True)

    pair_records: list[dict[str, Any]] = []
    output_files: list[str] = []
    epochs_set: set[str] = set()
    iono_applied_count = 0
    iono_missing_count = 0
    dem_available_any = False
    dem_missing_warned = False
    wavelength_m: float | None = None
    center_freq_hz: float | None = None
    epsg_final: int | None = preflight["epsg"]
    alooks_final: int = next((int(p["alooks"]) for p in probes if p.get("alooks")), 1)
    rlooks_final: int = next((int(p["rlooks"]) for p in probes if p.get("rlooks")), 1)
    ncorrlooks_final: float = next(
        (float(p["ncorrlooks"]) for p in probes if p.get("ncorrlooks")),
        float(alooks_final * rlooks_final),
    )
    center_line_utc_final: float = next(
        (float(p["center_line_utc"]) for p in probes if p.get("center_line_utc") is not None),
        0.0,
    )

    try:
        used_stems: set[str] = set()
        for probe in probes:
            h5_path = Path(probe["file_path"])
            stem_base = h5_path.stem
            if stem_base in used_stems:
                stem = f"{stem_base}_{hashlib.sha256(str(h5_path).encode()).hexdigest()[:6]}"
            else:
                stem = stem_base
            used_stems.add(stem)

            pair_dir = staging_dir / stem
            pair_dir.mkdir(parents=True, exist_ok=True)

            with h5py.File(h5_path, "r") as h5:
                freq_grp = h5[f"science/{sar_group}/GUNW/grids/frequency{selected_freq}"]
                if center_freq_hz is None and "centerFrequency" in freq_grp:
                    cf = float(np.asarray(freq_grp["centerFrequency"][()]).ravel()[0])
                    if math.isfinite(cf) and cf > 0.0:
                        center_freq_hz = cf
                        wavelength_m = NISAR_SPEED_OF_LIGHT_M_S / cf
                if wavelength_m is None:
                    wavelength_m = NISAR_NOMINAL_WAVELENGTH_M[band]

                unw_root = freq_grp["unwrappedInterferogram"]
                real_pol_key = (probe.get("pol_key_map") or {}).get(selected_pol, selected_pol)
                pol_grp = unw_root[real_pol_key]

                # Coordinates may live on pol_grp or unw_root
                x_ds = pol_grp["xCoordinates"] if "xCoordinates" in pol_grp else unw_root["xCoordinates"]
                y_ds = pol_grp["yCoordinates"] if "yCoordinates" in pol_grp else unw_root["yCoordinates"]
                x_raw = np.asarray(x_ds[()], dtype=np.float64).ravel()
                y_raw = np.asarray(y_ds[()], dtype=np.float64).ravel()

                epsg = probe.get("epsg")
                if epsg is None and "projection" in pol_grp:
                    epsg = int(np.asarray(pol_grp["projection"][()]).ravel()[0])
                elif epsg is None and "projection" in unw_root:
                    epsg = int(np.asarray(unw_root["projection"][()]).ravel()[0])
                if epsg_final is None:
                    epsg_final = epsg

                unw_raw = _extract_masked_float32(pol_grp["unwrappedPhase"])
                corr_raw = _extract_masked_float32(pol_grp["coherenceMagnitude"])
                conncomp_raw = (
                    _extract_masked_float32(pol_grp["connectedComponents"])
                    if "connectedComponents" in pol_grp
                    else None
                )

                # Normalize everything strictly to canonical North-Up (pixel_size_y < 0).
                unw_nu, x_nu, y_nu, src_gt = _normalize_to_north_up(unw_raw, x_raw, y_raw)
                corr_nu, _, _, _ = _normalize_to_north_up(corr_raw, x_raw, y_raw)
                conncomp_nu = (
                    _normalize_to_north_up(conncomp_raw, x_raw, y_raw)[0]
                    if conncomp_raw is not None
                    else None
                )

                iono_available = "ionospherePhaseScreen" in pol_grp
                iono_applied = False
                iono_warning: str | None = None
                if apply_iono:
                    if iono_available:
                        iono_ds = pol_grp["ionospherePhaseScreen"]
                        iono_raw = _extract_masked_float32(iono_ds)
                        if iono_raw.shape == unw_raw.shape:
                            iono_nu, _, _, _ = _normalize_to_north_up(iono_raw, x_raw, y_raw)
                        else:
                            iono_x = None
                            iono_y = None
                            for x_key in ("ionosphereXCoordinates", "xCoordinates"):
                                if x_key in pol_grp and np.asarray(pol_grp[x_key]).size == iono_raw.shape[1]:
                                    iono_x = np.asarray(pol_grp[x_key][()], dtype=np.float64).ravel()
                                    break
                            for y_key in ("ionosphereYCoordinates", "yCoordinates"):
                                if y_key in pol_grp and np.asarray(pol_grp[y_key]).size == iono_raw.shape[0]:
                                    iono_y = np.asarray(pol_grp[y_key][()], dtype=np.float64).ravel()
                                    break
                            if iono_x is None:
                                iono_x = np.linspace(x_nu[0], x_nu[-1], iono_raw.shape[1])
                            if iono_y is None:
                                iono_y = np.linspace(y_raw[0], y_raw[-1], iono_raw.shape[0])
                            iono_nu = _bilinear_resample_masked(iono_raw, iono_x, iono_y, x_nu, y_nu)
                        # NASA NISAR GUNW ATBD sign convention: unw_corr = unw_raw - iono_upsampled
                        unw_nu = (unw_nu - iono_nu).astype(np.float32)
                        iono_applied = True
                        iono_applied_count += 1
                    else:
                        iono_missing_count += 1
                        iono_warning = f"{h5_path.name}: 极化 {selected_pol} 缺少 ionospherePhaseScreen，保留原始解缠相位。"

                if min_coh_mask is not None:
                    low_coh = (~np.isfinite(corr_nu)) | (corr_nu < np.float32(min_coh_mask))
                    unw_nu[low_coh] = np.nan

                # Align every pair onto the common intersection grid when stack grids differ.
                out_gt = target_gt if (target_gt is not None and target_w is not None and target_h is not None) else src_gt
                out_w = target_w if target_w is not None else int(unw_nu.shape[1])
                out_h = target_h if target_h is not None else int(unw_nu.shape[0])
                out_x = out_gt[0] + (np.arange(out_w, dtype=np.float64) + 0.5) * out_gt[1]
                out_y = out_gt[3] + (np.arange(out_h, dtype=np.float64) + 0.5) * out_gt[5]

                unw_out = _reproject_array_to_grid(unw_nu, src_gt, epsg, out_gt, out_w, out_h, nearest=False)
                corr_out = _reproject_array_to_grid(corr_nu, src_gt, epsg, out_gt, out_w, out_h, nearest=False)
                conncomp_out = (
                    _reproject_array_to_grid(conncomp_nu, src_gt, epsg, out_gt, out_w, out_h, nearest=True)
                    if conncomp_nu is not None
                    else None
                )

                _write_geotiff_float32(pair_dir / f"{stem}_unw_phase.tif", unw_out, out_gt, epsg)
                output_files.append(f"{stem}/{stem}_unw_phase.tif")
                _write_geotiff_float32(pair_dir / f"{stem}_corr.tif", corr_out, out_gt, epsg)
                output_files.append(f"{stem}/{stem}_corr.tif")
                if conncomp_out is not None:
                    _write_geotiff_float32(pair_dir / f"{stem}_conncomp.tif", conncomp_out, out_gt, epsg)
                    output_files.append(f"{stem}/{stem}_conncomp.tif")

                # Radar grid metadata: handle standard NASA 1-D `heightAboveEllipsoid` axis + 3-D cubes,
                # as well as legacy 2-D `heightAboveEllipsoid` DEM grids.
                rg_path = f"science/{sar_group}/GUNW/metadata/radarGrid"
                bperp_m: float | None = None
                pair_dem_available = False
                if rg_path in h5:
                    rg = h5[rg_path]
                    rg_x = np.asarray(rg["xCoordinates"][()], dtype=np.float64).ravel() if "xCoordinates" in rg else None
                    rg_y = np.asarray(rg["yCoordinates"][()], dtype=np.float64).ravel() if "yCoordinates" in rg else None

                    h_axis: Any = None
                    dem_out: Any = None
                    if ext_dem_path is not None and ext_dem_path.is_file():
                        from osgeo import gdal

                        gdal.UseExceptions()
                        eds = gdal.Open(str(ext_dem_path), gdal.GA_ReadOnly)
                        if eds is not None:
                            try:
                                src_srs = eds.GetProjection() or ""
                                src_band = eds.GetRasterBand(1)
                                src_nodata = src_band.GetNoDataValue()
                                dst_xmin = float(out_gt[0])
                                dst_ymax = float(out_gt[3])
                                dst_xmax = dst_xmin + out_w * float(out_gt[1])
                                dst_ymin = dst_ymax + out_h * float(out_gt[5])
                                warp_kwargs: dict[str, Any] = {
                                    "format": "MEM",
                                    "outputBounds": (dst_xmin, dst_ymin, dst_xmax, dst_ymax),
                                    "width": out_w,
                                    "height": out_h,
                                    "outputType": gdal.GDT_Float32,
                                    "dstNodata": float("nan"),
                                    "resampleAlg": gdal.GRA_Bilinear,
                                }
                                if src_srs:
                                    warp_kwargs["srcSRS"] = src_srs
                                if epsg is not None:
                                    warp_kwargs["dstSRS"] = f"EPSG:{int(epsg)}"
                                if src_nodata is not None:
                                    warp_kwargs["srcNodata"] = src_nodata
                                wds = gdal.Warp("", eds, **warp_kwargs)
                                if wds is not None:
                                    try:
                                        dem_out = wds.GetRasterBand(1).ReadAsArray().astype(np.float32)
                                        pair_dem_available = True
                                    finally:
                                        wds = None
                            finally:
                                eds = None

                    if "heightAboveEllipsoid" in rg:
                        h_raw = _extract_masked_float32(rg["heightAboveEllipsoid"])
                        if h_raw.ndim == 1:
                            h_axis = h_raw.astype(np.float64)
                        elif h_raw.ndim == 2:
                            if rg_x is not None and rg_y is not None and h_raw.shape == (rg_y.size, rg_x.size):
                                dem_rg = _bilinear_resample_masked(h_raw, rg_x, rg_y, out_x, out_y)
                            elif h_raw.shape == unw_nu.shape:
                                dem_nu = _normalize_to_north_up(h_raw, x_raw, y_raw)[0]
                                dem_rg = _reproject_array_to_grid(dem_nu, src_gt, epsg, out_gt, out_w, out_h, nearest=False)
                            else:
                                rx = np.linspace(float(x_raw[0]), float(x_raw[-1]), h_raw.shape[1])
                                ry = np.linspace(float(y_raw[0]), float(y_raw[-1]), h_raw.shape[0])
                                dem_rg = _bilinear_resample_masked(h_raw, rx, ry, out_x, out_y)
                            if dem_out is None:
                                dem_out = dem_rg
                                pair_dem_available = True
                        else:
                            raise WorkerError(
                                "NISAR_GUNW_INVALID_RADAR_GRID",
                                f"heightAboveEllipsoid 维度非法 ({h_raw.ndim}D)，仅支持 1-D 高程轴或 2-D DEM。",
                            )

                    if dem_out is not None:
                        _write_geotiff_float32(pair_dir / f"{stem}_dem.tif", dem_out, out_gt, epsg)
                        output_files.append(f"{stem}/{stem}_dem.tif")
                        dem_available_any = True
                    elif not dem_missing_warned:
                        dem_missing_warned = True
                        warnings_list.append(
                            "NISAR_GUNW_DEM_MISSING: 官方 NISAR L2 GUNW 的 heightAboveEllipsoid 为 1-D 高程轴且未提供外部 DEM；"
                            "3-D radarGrid 几何查找表已按最接近椭球面 0 m 的高程层切片。如需地形高程改正请提供外部 DEM GeoTIFF。"
                        )

                    def _resample_rg(arr_ds: Any) -> Any:
                        arr = _extract_masked_float32(arr_ds)
                        if arr.ndim < 2 or arr.ndim > 3:
                            raise WorkerError(
                                "NISAR_GUNW_INVALID_RADAR_GRID",
                                f"radarGrid 栅格 `{getattr(arr_ds, 'name', '')}` 维度非法 ({arr.ndim}D)，期望 2-D 或 3-D 数组。",
                            )
                        if arr.ndim == 3:
                            if h_axis is not None and h_axis.size == arr.shape[0]:
                                if dem_out is not None:
                                    # Resample cube planes horizontally onto (out_y, out_x) then interpolate along h_axis.
                                    if rg_x is not None and rg_y is not None and arr.shape[1:] == (rg_y.size, rg_x.size):
                                        sx, sy = rg_x, rg_y
                                    else:
                                        sx = np.linspace(float(x_raw[0]), float(x_raw[-1]), arr.shape[2])
                                        sy = np.linspace(float(y_raw[0]), float(y_raw[-1]), arr.shape[1])
                                    planes = np.stack(
                                        [_bilinear_resample_masked(arr[k], sx, sy, out_x, out_y) for k in range(arr.shape[0])],
                                        axis=0,
                                    )
                                    return _interpolate_cube_along_height(planes, h_axis, dem_out)
                                # Closest slice to ellipsoid 0 m (never blindly index 0).
                                z_idx = int(np.argmin(np.abs(h_axis)))
                                arr = arr[z_idx]
                            else:
                                z_idx = arr.shape[0] // 2
                                arr = arr[z_idx]
                        if rg_x is not None and rg_y is not None and arr.shape == (rg_y.size, rg_x.size):
                            return _bilinear_resample_masked(arr, rg_x, rg_y, out_x, out_y)
                        if arr.shape == unw_nu.shape:
                            arr_nu = _normalize_to_north_up(arr, x_raw, y_raw)[0]
                            return _reproject_array_to_grid(arr_nu, src_gt, epsg, out_gt, out_w, out_h, nearest=False)
                        rx = np.linspace(float(x_raw[0]), float(x_raw[-1]), arr.shape[1])
                        ry = np.linspace(float(y_raw[0]), float(y_raw[-1]), arr.shape[0])
                        return _bilinear_resample_masked(arr, rx, ry, out_x, out_y)

                    inc_written = False
                    if "incidenceAngle" in rg:
                        inc_out = _resample_rg(rg["incidenceAngle"])
                        _write_geotiff_float32(pair_dir / f"{stem}_lv_theta.tif", inc_out, out_gt, epsg)
                        output_files.append(f"{stem}/{stem}_lv_theta.tif")
                        inc_written = True

                    if "losUnitVectorX" in rg and "losUnitVectorY" in rg:
                        lx = _resample_rg(rg["losUnitVectorX"])
                        ly = _resample_rg(rg["losUnitVectorY"])
                        if "losUnitVectorZ" in rg:
                            lz = _resample_rg(rg["losUnitVectorZ"])
                        else:
                            l2 = np.clip(1.0 - (lx * lx + ly * ly), 0.0, 1.0)
                            lz = np.sqrt(l2).astype(np.float32)
                        derived_inc, az_deg = _compute_los_angles_deg(lx, ly, lz)
                        if not inc_written:
                            _write_geotiff_float32(pair_dir / f"{stem}_lv_theta.tif", derived_inc, out_gt, epsg)
                            output_files.append(f"{stem}/{stem}_lv_theta.tif")
                        _write_geotiff_float32(pair_dir / f"{stem}_lv_phi.tif", az_deg, out_gt, epsg)
                        output_files.append(f"{stem}/{stem}_lv_phi.tif")

                    if "perpendicularBaseline" in rg:
                        bp_arr = _extract_masked_float32(rg["perpendicularBaseline"])
                        finite_bp = bp_arr[np.isfinite(bp_arr)]
                        if finite_bp.size > 0:
                            bperp_m = float(np.median(finite_bp))

                valid_pixels = int(np.isfinite(unw_out).sum())
                nan_pixels = int(unw_out.size - valid_pixels)
                conncomp_ratio = (
                    float((np.isfinite(conncomp_out) & (conncomp_out > 0)).sum() / max(1, conncomp_out.size))
                    if conncomp_out is not None
                    else None
                )
                d1 = probe.get("date1")
                d2 = probe.get("date2")
                epochs_set.add(str(d1))
                epochs_set.add(str(d2))

                pair_records.append(
                    {
                        "pair_stem": stem,
                        "source_file": h5_path.name,
                        "date1": d1,
                        "date2": d2,
                        "pass_direction": probe.get("pass_direction"),
                        "relative_orbit": probe.get("relative_orbit"),
                        "epsg": epsg,
                        "width": out_w,
                        "height": out_h,
                        "geotransform": out_gt,
                        "bperp_m": bperp_m,
                        "dem_available": pair_dem_available,
                        "has_conncomp": conncomp_out is not None,
                        "conncomp_valid_ratio": round(conncomp_ratio, 6) if conncomp_ratio is not None else None,
                        "ionosphere_available": iono_available,
                        "ionosphere_applied": iono_applied,
                        "ionosphere_warning": iono_warning,
                        "valid_pixel_count": valid_pixels,
                        "nan_pixel_count": nan_pixels,
                    }
                )

        # Derive ionosphere warning strictly from real per-pair adaptation outcomes.
        if apply_iono and iono_missing_count > 0:
            warnings_list.append(
                f"NISAR_GUNW_IONOSPHERE_MISSING: 已开启官方电离层相位屏改正，但有 {iono_missing_count}/{len(pair_records)} 对干涉图（极化 {selected_pol}）缺少 ionospherePhaseScreen，已保留原始解缠相位并显式降级标记。"
            )

        manifest = {
            "schema_version": 2,
            "adapter_version": NISAR_ADAPTER_VERSION,
            "raw_input_signature": raw_sig,
            "source_kind": "nisar_gunw",
            "band": band,
            "sar_group": sar_group,
            "frequency": selected_freq,
            "polarization": selected_pol,
            "wavelength_m": wavelength_m,
            "center_frequency_hz": center_freq_hz,
            "epsg": epsg_final,
            "dem_available": dem_available_any,
            "alooks": alooks_final,
            "rlooks": rlooks_final,
            "ncorrlooks": ncorrlooks_final,
            "center_line_utc": center_line_utc_final,
            "pass_direction": preflight.get("pass_direction"),
            "relative_orbit": preflight.get("relative_orbit"),
            "common_bounds": common_bounds,
            "common_dims": common_dims,
            "pixel_size": pixel_size,
            "output_files": sorted(output_files),
            "pair_count": len(pair_records),
            "epoch_dates": sorted(epochs_set),
            "apply_ionosphere_requested": apply_iono,
            "ionosphere_applied_count": iono_applied_count,
            "ionosphere_missing_count": iono_missing_count,
            "warnings": warnings_list,
            "pairs": pair_records,
        }
        (staging_dir / NISAR_ADAPTATION_MANIFEST_NAME).write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2),
            encoding="utf-8",
        )

        # Atomic directory promotion with guaranteed backup restoration on second-replace failure.
        backup_dir: Path | None = None
        if adapted_dir.exists():
            backup_dir = adapted_dir.parent / f".{adapted_dir.name}.old_{os.getpid()}_{os.urandom(3).hex()}"
            os.replace(adapted_dir, backup_dir)
        try:
            os.replace(staging_dir, adapted_dir)
        except Exception:
            if backup_dir is not None and backup_dir.exists():
                try:
                    os.replace(backup_dir, adapted_dir)
                except OSError:
                    # Leave backup_dir intact so previous data remains recoverable.
                    pass
            raise
        if backup_dir is not None and backup_dir.exists():
            shutil.rmtree(backup_dir, ignore_errors=True)

        return {"ok": True, "adapted_dir": str(adapted_dir), **manifest}
    except Exception:
        shutil.rmtree(staging_dir, ignore_errors=True)
        raise


def build_mintpy_inputs_from_nisar_adapted(
    mintpy_dir: Path,
    adapted_dir: Path,
) -> dict[str, Any]:
    """Builds native MintPy `inputs/ifgramStack.h5` and `inputs/geometryGeo.h5` from
    adapted North-Up GeoTIFF pairs preserving exact NISAR L/S-band wavelength and
    all downstream MintPy metadata contracts (`ALOOKS`/`RLOOKS`/`NCORRLOOKS`,
    `UTM_ZONE`, `X_UNIT`/`Y_UNIT`, `CENTER_LINE_UTC`)."""
    import h5py
    import numpy as np
    from osgeo import gdal

    gdal.UseExceptions()
    manifest_path = adapted_dir / NISAR_ADAPTATION_MANIFEST_NAME
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    pairs = manifest.get("pairs") or []
    if not pairs:
        raise WorkerError("NISAR_GUNW_EMPTY_STACK", "适配清单中没有可用干涉对。")

    def _read_tif(path: Path) -> tuple[Any, list[float]]:
        ds = gdal.Open(str(path), gdal.GA_ReadOnly)
        if ds is None:
            raise WorkerError("GDAL_OPEN_FAILED", f"无法读取适配栅格: {path}")
        try:
            arr = ds.GetRasterBand(1).ReadAsArray().astype(np.float32)
            gt = [float(v) for v in ds.GetGeoTransform()]
            return arr, gt
        finally:
            ds = None

    epsg_raw = manifest.get("epsg")
    epsg = int(epsg_raw) if epsg_raw is not None else None

    # Compute true common intersection across all adapted GeoTIFFs (defense in depth).
    metas: list[tuple[list[float], int, int]] = []
    for rec in pairs:
        stem = rec["pair_stem"]
        pdir = adapted_dir / stem
        arr, gt = _read_tif(pdir / f"{stem}_unw_phase.tif")
        metas.append((gt, int(arr.shape[1]), int(arr.shape[0])))

    bounds_list = [
        (
            gt[0],
            gt[3] + h * gt[5],
            gt[0] + w * gt[1],
            gt[3],
            abs(gt[1]),
            abs(gt[5]),
        )
        for gt, w, h in metas
    ]
    inter_xmin = max(b[0] for b in bounds_list)
    inter_ymin = max(b[1] for b in bounds_list)
    inter_xmax = min(b[2] for b in bounds_list)
    inter_ymax = min(b[3] for b in bounds_list)
    ref_dx = min(b[4] for b in bounds_list)
    ref_dy = min(b[5] for b in bounds_list)
    if inter_xmax <= inter_xmin or inter_ymax <= inter_ymin or ref_dx <= 0 or ref_dy <= 0:
        raise WorkerError(
            "INSAR_NO_COMMON_OVERLAP",
            "适配后的 NISAR L2 GUNW GeoTIFF 栅格之间没有空间公共重叠区域。",
        )

    width = max(1, int(round((inter_xmax - inter_xmin) / ref_dx)))
    height = max(1, int(round((inter_ymax - inter_ymin) / ref_dy)))
    ref_gt = [inter_xmin, ref_dx, 0.0, inter_ymax, 0.0, -ref_dy]

    wavelength = float(manifest.get("wavelength_m") or NISAR_NOMINAL_WAVELENGTH_M.get(manifest.get("band", "L"), 0.238403545))
    center_freq = float(manifest.get("center_frequency_hz") or (NISAR_SPEED_OF_LIGHT_M_S / wavelength))
    orbit_dir = str(manifest.get("pass_direction") or pairs[0].get("pass_direction") or "DESCENDING").upper()
    alooks = int(manifest.get("alooks") or 1)
    rlooks = int(manifest.get("rlooks") or 1)
    ncorrlooks = float(manifest.get("ncorrlooks") or (alooks * rlooks))
    if not math.isfinite(ncorrlooks) or ncorrlooks <= 0.0:
        ncorrlooks = float(max(1, alooks * rlooks))
    center_line_utc = float(manifest.get("center_line_utc") if manifest.get("center_line_utc") is not None else 0.0)

    inputs_dir = mintpy_dir / "inputs"
    inputs_dir.mkdir(parents=True, exist_ok=True)
    ifgram_path = inputs_dir / "ifgramStack.h5"
    geom_path = inputs_dir / "geometryGeo.h5"

    n = len(pairs)
    unw_stack = np.full((n, height, width), np.nan, dtype=np.float32)
    coh_stack = np.full((n, height, width), np.nan, dtype=np.float32)
    has_cc_any = any(bool(p.get("has_conncomp")) for p in pairs)
    cc_stack = np.zeros((n, height, width), dtype=np.float32) if has_cc_any else None
    dates = np.empty((n, 2), dtype="S8")
    bperp = np.zeros((n,), dtype=np.float32)
    drop_ifgram = np.ones((n,), dtype=np.bool_)

    dem_arr = np.zeros((height, width), dtype=np.float32)
    inc_arr = np.full((height, width), 38.0, dtype=np.float32)
    az_arr = np.zeros((height, width), dtype=np.float32)
    wrote_dem = False
    wrote_inc = False
    wrote_az = False

    for i, rec in enumerate(pairs):
        stem = rec["pair_stem"]
        pdir = adapted_dir / stem
        d1 = str(rec.get("date1") or "").strip()
        d2 = str(rec.get("date2") or "").strip()
        if not _is_valid_yyyymmdd(d1) or not _is_valid_yyyymmdd(d2) or d1 == d2:
            raise WorkerError(
                "NISAR_GUNW_INVALID_PAIR_DATES",
                f"干涉对 `{stem}` 缺少合法的 8 位采集日期或参考/辅助日期相同 (date1={d1!r}, date2={d2!r})。",
            )
        dates[i, 0] = d1.encode("ascii")
        dates[i, 1] = d2.encode("ascii")

        unw_a, unw_gt = _read_tif(pdir / f"{stem}_unw_phase.tif")
        coh_a, coh_gt = _read_tif(pdir / f"{stem}_corr.tif")
        unw_stack[i] = _reproject_array_to_grid(unw_a, unw_gt, epsg, ref_gt, width, height, nearest=False)
        coh_stack[i] = _reproject_array_to_grid(coh_a, coh_gt, epsg, ref_gt, width, height, nearest=False)
        cc_path = pdir / f"{stem}_conncomp.tif"
        if cc_stack is not None and cc_path.is_file():
            cc_a, cc_gt = _read_tif(cc_path)
            cc_aligned = _reproject_array_to_grid(cc_a, cc_gt, epsg, ref_gt, width, height, nearest=True)
            cc_stack[i] = np.where(np.isfinite(cc_aligned), cc_aligned, 0.0)
        if rec.get("bperp_m") is not None:
            bperp[i] = float(rec["bperp_m"])

        if not wrote_dem and (pdir / f"{stem}_dem.tif").is_file():
            a, gt_a = _read_tif(pdir / f"{stem}_dem.tif")
            dem_arr = _reproject_array_to_grid(a, gt_a, epsg, ref_gt, width, height, nearest=False)
            wrote_dem = True
        if not wrote_inc and (pdir / f"{stem}_lv_theta.tif").is_file():
            a, gt_a = _read_tif(pdir / f"{stem}_lv_theta.tif")
            inc_arr = _reproject_array_to_grid(a, gt_a, epsg, ref_gt, width, height, nearest=False)
            wrote_inc = True
        if not wrote_az and (pdir / f"{stem}_lv_phi.tif").is_file():
            a, gt_a = _read_tif(pdir / f"{stem}_lv_phi.tif")
            az_arr = _reproject_array_to_grid(a, gt_a, epsg, ref_gt, width, height, nearest=False)
            wrote_az = True

    coord_unit = "degrees" if epsg == 4326 else "meters"
    common_attrs: dict[str, str] = {
        "PROCESSOR": "nisar",
        "PLATFORM": "NISAR",
        "WAVELENGTH": f"{wavelength:.9f}",
        "CENTER_FREQUENCY": f"{center_freq:.3f}",
        "ORBIT_DIRECTION": orbit_dir,
        "WIDTH": str(width),
        "LENGTH": str(height),
        "X_FIRST": f"{ref_gt[0]:.8f}",
        "Y_FIRST": f"{ref_gt[3]:.8f}",
        "X_STEP": f"{ref_gt[1]:.8f}",
        "Y_STEP": f"{ref_gt[5]:.8f}",
        "X_UNIT": coord_unit,
        "Y_UNIT": coord_unit,
        "ALOOKS": str(alooks),
        "RLOOKS": str(rlooks),
        "NCORRLOOKS": f"{ncorrlooks:.6f}",
        "CENTER_LINE_UTC": f"{center_line_utc:.3f}",
        "HEIGHT": f"{NISAR_NOMINAL_HEIGHT_M:.1f}",
        "EARTH_RADIUS": f"{NISAR_EARTH_RADIUS_M:.1f}",
        "RANGE_PIXEL_SIZE": f"{ref_dx:.6f}",
        "AZIMUTH_PIXEL_SIZE": f"{ref_dy:.6f}",
        "DATA_TYPE": "float32",
        "UNIT": "radian",
        "NO_DATA_VALUE": "nan",
    }
    if epsg is not None:
        common_attrs["EPSG"] = str(epsg)
        utm_zone = _compute_utm_zone_from_epsg(epsg)
        if utm_zone is not None:
            common_attrs["UTM_ZONE"] = utm_zone
    all_dates = sorted({d.decode("ascii") for pair in dates for d in pair})
    if all_dates:
        common_attrs["START_DATE"] = all_dates[0]
        common_attrs["END_DATE"] = all_dates[-1]

    tmp_ifgram = inputs_dir / f".ifgramStack.h5.{os.getpid()}_{os.urandom(3).hex()}.tmp"
    tmp_geom = inputs_dir / f".geometryGeo.h5.{os.getpid()}_{os.urandom(3).hex()}.tmp"
    try:
        with h5py.File(tmp_ifgram, "w") as f:
            for k, v in common_attrs.items():
                f.attrs[k] = v
            f.attrs["FILE_TYPE"] = "ifgramStack"
            f.create_dataset("unwrapPhase", data=unw_stack, dtype=np.float32)
            f.create_dataset("coherence", data=coh_stack, dtype=np.float32)
            if cc_stack is not None:
                f.create_dataset("connectComponent", data=cc_stack, dtype=np.float32)
            f.create_dataset("date", data=dates)
            f.create_dataset("bperp", data=bperp, dtype=np.float32)
            f.create_dataset("dropIfgram", data=drop_ifgram, dtype=np.bool_)

        with h5py.File(tmp_geom, "w") as f:
            for k, v in common_attrs.items():
                f.attrs[k] = v
            f.attrs["FILE_TYPE"] = "geometry"
            f.attrs["UNIT"] = "m"
            f.create_dataset("height", data=dem_arr, dtype=np.float32)
            f.create_dataset("incidenceAngle", data=inc_arr, dtype=np.float32)
            f.create_dataset("azimuthAngle", data=az_arr, dtype=np.float32)

        # Validate both temporary HDF5 outputs exist and are readable before promoting either.
        with h5py.File(tmp_ifgram, "r") as f_chk:
            if f_chk["unwrapPhase"].shape != (n, height, width):
                raise WorkerError("NISAR_GUNW_HDF5_INVALID", "生成的 ifgramStack.h5 维度校验失败。")
        with h5py.File(tmp_geom, "r") as g_chk:
            if g_chk["height"].shape != (height, width):
                raise WorkerError("NISAR_GUNW_HDF5_INVALID", "生成的 geometryGeo.h5 维度校验失败。")

        _promote_file_pair_atomically(tmp_ifgram, ifgram_path, tmp_geom, geom_path)
    except Exception:
        for tp in (tmp_ifgram, tmp_geom):
            if tp.exists():
                try:
                    tp.unlink()
                except OSError:
                    pass
        raise

    return {
        "ifgram_stack_path": str(ifgram_path),
        "geometry_path": str(geom_path),
        "wavelength_m": wavelength,
        "pair_count": n,
        "epoch_count": len(all_dates),
        "dem_available": wrote_dem,
    }


def _parse_rsc_kv(path: Path) -> dict[str, str]:
    out: dict[str, str] = {}
    try:
        for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            parts = line.strip().split(None, 1)
            if len(parts) == 2:
                out[parts[0].upper()] = parts[1].strip()
    except OSError:
        pass
    return out


def _find_layer_tif(pair_dir: Path, stem: str, layer: str) -> Path | None:
    for suffix in (f"_{layer}_clip.tif", f"_{layer}_clipped.tif", f"_{layer}.tif"):
        cand = pair_dir / f"{stem}{suffix}"
        if cand.is_file() and not cand.is_symlink():
            return cand
    return None


_NISAR_NON_PAIR_SUBDIRS = frozenset({
    "aligned",
    "mintpy",
    "inputs",
    "pic",
    "derived",
    "exports",
    "gacos",
    "weather",
    "eostage_meta",
    "nisar_gunw_adapted",
    "interferograms",
    "hyp3",
})


def _clip_manifest_matches_nisar_gslc(aligned_dir: Path, expected_input_dir: Path) -> bool:
    """Returns True only when `aligned_dir/clip_manifest.json` explicitly records
    `source_kind == 'nisar_gslc'` and `source_input_dir` resolving to `expected_input_dir`."""
    manifest_path = aligned_dir / "clip_manifest.json"
    if not manifest_path.is_file() or manifest_path.is_symlink():
        return False
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    if not isinstance(data, dict):
        return False
    if str(data.get("source_kind") or "").strip().lower() != "nisar_gslc":
        return False
    recorded = data.get("source_input_dir")
    if not isinstance(recorded, str) or not recorded.strip():
        return False
    try:
        rec_resolved = Path(recorded).resolve()
        exp_resolved = expected_input_dir.resolve()
    except OSError:
        return False
    return rec_resolved == exp_resolved


def _candidate_pair_dirs_in_container(container: Path) -> list[Path]:
    out: list[Path] = [container]
    for child in sorted(container.iterdir()):
        if (
            child.name.startswith(".")
            or child.is_symlink()
            or not child.is_dir()
            or child.name.lower() in _NISAR_NON_PAIR_SUBDIRS
        ):
            continue
        out.append(child)
    return out


def _parse_nisar_gslc_pairs_from_dirs(candidates: list[Path]) -> list[dict[str, Any]]:
    discovered: list[dict[str, Any]] = []
    for pdir in candidates:
        meta_files = sorted(
            p
            for p in pdir.glob("*_nisar_mintpy_meta.json")
            if not p.name.startswith(".") and p.is_file() and not p.is_symlink()
        )
        rsc_files = sorted(
            p
            for p in pdir.glob("*.rsc")
            if not p.name.startswith(".") and p.is_file() and not p.is_symlink()
        )
        meta: dict[str, Any] = {}
        stem = ""
        if meta_files:
            mf = meta_files[0]
            stem = mf.name[: -len("_nisar_mintpy_meta.json")]
            meta = json.loads(mf.read_text(encoding="utf-8"))
        elif rsc_files:
            rf = rsc_files[0]
            kv = _parse_rsc_kv(rf)
            if kv.get("PLATFORM", "").upper() != "NISAR":
                continue
            stem = rf.name
            for trim in ("_unw_phase_clip.tif.rsc", "_unw_phase.tif.rsc", ".tif.rsc", ".rsc"):
                if stem.endswith(trim):
                    stem = stem[: -len(trim)]
                    break
            utc_val = None
            if "CENTER_LINE_UTC" in kv:
                try:
                    utc_val = float(kv["CENTER_LINE_UTC"])
                except ValueError:
                    utc_val = None
            meta = {
                "platform": "NISAR",
                "wavelength_m": float(kv["WAVELENGTH"]) if "WAVELENGTH" in kv else None,
                "epsg": int(kv["EPSG"]) if kv.get("EPSG", "").isdigit() else None,
                "utm_zone": kv.get("UTM_ZONE"),
                "date12": kv.get("DATE12"),
                "range_looks": int(kv["RLOOKS"]) if kv.get("RLOOKS", "").isdigit() else 1,
                "azimuth_looks": int(kv["ALOOKS"]) if kv.get("ALOOKS", "").isdigit() else 1,
                "pass_direction": kv.get("ORBIT_DIRECTION", "DESCENDING"),
                "center_line_utc": utc_val,
            }
        else:
            continue
        if str(meta.get("platform") or "").upper() != "NISAR":
            continue
        unw_p = _find_layer_tif(pdir, stem, "unw_phase")
        coh_p = _find_layer_tif(pdir, stem, "corr")
        if unw_p is None or coh_p is None:
            continue
        date12 = str(meta.get("date12") or "").strip()
        d1, d2 = "", ""
        if "_" in date12 or "-" in date12:
            parts = re.split(r"[_-]", date12, maxsplit=1)
            if len(parts) == 2:
                d1, d2 = parts[0][:8], parts[1][:8]
        if not (_is_valid_yyyymmdd(d1) and _is_valid_yyyymmdd(d2)):
            m = re.search(r"(\d{8})T?\d{0,6}[_-](\d{8})", stem)
            if m:
                d1, d2 = m.group(1), m.group(2)
        lam = meta.get("wavelength_m")
        if lam is None or not math.isfinite(float(lam)) or float(lam) <= 0.0:
            lam = NISAR_NOMINAL_WAVELENGTH_M["L"]
        center_utc = meta.get("center_line_utc")
        try:
            center_utc_f = float(center_utc) if center_utc is not None else None
            if center_utc_f is not None and not math.isfinite(center_utc_f):
                center_utc_f = None
        except (TypeError, ValueError):
            center_utc_f = None
        tif_epsg: int | None = None
        try:
            tif_epsg = inspect_raster_meta(str(unw_p)).get("epsg")
        except Exception:
            tif_epsg = None
        effective_epsg = (
            int(tif_epsg)
            if tif_epsg is not None
            else (int(meta["epsg"]) if meta.get("epsg") is not None else None)
        )
        discovered.append({
            "pair_dir": pdir,
            "pair_stem": stem,
            "date1": d1,
            "date2": d2,
            "wavelength_m": float(lam),
            "epsg": effective_epsg,
            "utm_zone": _utm_zone_from_epsg(effective_epsg) or meta.get("utm_zone"),
            "alooks": int(meta.get("azimuth_looks") or 1),
            "rlooks": int(meta.get("range_looks") or 1),
            "pass_direction": str(meta.get("pass_direction") or "DESCENDING").upper(),
            "center_line_utc": center_utc_f,
            "lv_angle_convention": str(meta.get("lv_angle_convention") or "hyp3_enu_elevation_radians"),
            "unw_phase": unw_p,
            "corr": coh_p,
            "conncomp": _find_layer_tif(pdir, stem, "conncomp"),
            "dem": _find_layer_tif(pdir, stem, "dem"),
            "lv_theta": _find_layer_tif(pdir, stem, "lv_theta"),
            "lv_phi": _find_layer_tif(pdir, stem, "lv_phi"),
        })
    return discovered


def discover_nisar_gslc_mintpy_pairs(gslc_dir: Path) -> list[dict[str, Any]]:
    """Discovers NISAR L2 GSLC MintPy-compatible pair directories from the single
    effective source container under `gslc_dir` and reads authoritative wavelength,
    orbit direction, and platform metadata from `*_nisar_mintpy_meta.json` (or `.rsc`
    with `PLATFORM = NISAR`), never falling back to C-band defaults.

    Source isolation rules:
    - Recurse into `aligned/` ONLY when `aligned/clip_manifest.json` explicitly
      matches `source_kind == 'nisar_gslc'` and `source_input_dir == gslc_dir.resolve()`,
      and when it matches return ONLY `aligned/` pairs (never mixing root + `aligned/`).
    - Otherwise discover directly under `gslc_dir` (ignoring `aligned/`, `mintpy/`,
      and other non-pair workspace subdirs); only if no direct pairs exist, fall back
      to the first matching container among `interferograms/` or `hyp3/`.
    """
    if not gslc_dir.is_dir() or gslc_dir.is_symlink():
        return []
    aligned_dir = gslc_dir / "aligned"
    if (
        aligned_dir.is_dir()
        and not aligned_dir.is_symlink()
        and _clip_manifest_matches_nisar_gslc(aligned_dir, gslc_dir)
    ):
        return _parse_nisar_gslc_pairs_from_dirs(_candidate_pair_dirs_in_container(aligned_dir))

    direct = _parse_nisar_gslc_pairs_from_dirs(_candidate_pair_dirs_in_container(gslc_dir))
    if direct:
        return direct

    for sub_name in ("interferograms", "hyp3"):
        sub = gslc_dir / sub_name
        if sub.is_dir() and not sub.is_symlink():
            nested = _parse_nisar_gslc_pairs_from_dirs(_candidate_pair_dirs_in_container(sub))
            if nested:
                return nested
    return []


def build_mintpy_inputs_from_nisar_gslc(
    mintpy_dir: Path,
    gslc_dir: Path,
) -> dict[str, Any]:
    """Builds native MintPy `inputs/ifgramStack.h5` and `inputs/geometryGeo.h5` directly
    from NISAR L2 GSLC `mintpy_ready` / `mintpy_compat` pairs, preserving authoritative
    NISAR L/S-band `WAVELENGTH` and `PLATFORM = NISAR` without invoking `prep_hyp3.py`."""
    import h5py
    import numpy as np
    from osgeo import gdal

    gdal.UseExceptions()
    pairs = discover_nisar_gslc_mintpy_pairs(gslc_dir)
    if not pairs:
        raise WorkerError("NISAR_GSLC_EMPTY_STACK", "NISAR GSLC 目录中未找到有效干涉对。")

    def _read_tif(path: Path) -> tuple[Any, list[float]]:
        ds = gdal.Open(str(path), gdal.GA_ReadOnly)
        if ds is None:
            raise WorkerError("GDAL_OPEN_FAILED", f"无法读取 NISAR GSLC 栅格: {path}")
        try:
            arr = ds.GetRasterBand(1).ReadAsArray().astype(np.float32)
            gt = [float(v) for v in ds.GetGeoTransform()]
            return arr, gt
        finally:
            ds = None

    epsg = pairs[0].get("epsg")
    wavelength = float(pairs[0]["wavelength_m"])
    orbit_dir = str(pairs[0].get("pass_direction") or "DESCENDING").upper()
    for rec in pairs[1:]:
        if rec.get("epsg") != epsg:
            raise WorkerError(
                "NISAR_GSLC_MIXED_UTM",
                f"NISAR GSLC 栈混用了不同 EPSG 坐标系: {epsg} vs {rec.get('epsg')} ({rec['pair_stem']})。",
            )
        rec_dir = str(rec.get("pass_direction") or "DESCENDING").upper()
        if rec_dir != orbit_dir:
            raise WorkerError(
                "NISAR_GSLC_MIXED_ORBIT_DIRECTION",
                f"NISAR GSLC 栈混用了不同轨道方向: {orbit_dir} vs {rec_dir} ({rec['pair_stem']})。",
            )
        rec_lam = float(rec["wavelength_m"])
        if abs(rec_lam - wavelength) / max(abs(wavelength), 1e-12) > 1e-4:
            raise WorkerError(
                "NISAR_GSLC_MIXED_WAVELENGTH",
                f"NISAR GSLC 栈混用了不同雷达波长: {wavelength:.6f}m vs {rec_lam:.6f}m ({rec['pair_stem']})。",
            )

    metas: list[tuple[list[float], int, int]] = []
    for rec in pairs:
        arr, gt = _read_tif(rec["unw_phase"])
        metas.append((gt, int(arr.shape[1]), int(arr.shape[0])))

    bounds = [
        (gt[0], gt[3] + h * gt[5], gt[0] + w * gt[1], gt[3], abs(gt[1]), abs(gt[5]))
        for gt, w, h in metas
    ]
    inter_xmin = max(b[0] for b in bounds)
    inter_ymin = max(b[1] for b in bounds)
    inter_xmax = min(b[2] for b in bounds)
    inter_ymax = min(b[3] for b in bounds)
    ref_dx = min(b[4] for b in bounds)
    ref_dy = min(b[5] for b in bounds)
    if inter_xmax <= inter_xmin or inter_ymax <= inter_ymin or ref_dx <= 0 or ref_dy <= 0:
        raise WorkerError("INSAR_NO_COMMON_OVERLAP", "NISAR GSLC 干涉对之间没有空间公共重叠区域。")

    width = max(1, int(round((inter_xmax - inter_xmin) / ref_dx)))
    height = max(1, int(round((inter_ymax - inter_ymin) / ref_dy)))
    ref_gt = [inter_xmin, ref_dx, 0.0, inter_ymax, 0.0, -ref_dy]

    center_freq = float(NISAR_SPEED_OF_LIGHT_M_S / wavelength)
    alooks = max(1, int(pairs[0].get("alooks") or 1))
    rlooks = max(1, int(pairs[0].get("rlooks") or 1))
    ncorrlooks = float(alooks * rlooks)

    inputs_dir = mintpy_dir / "inputs"
    inputs_dir.mkdir(parents=True, exist_ok=True)
    ifgram_path = inputs_dir / "ifgramStack.h5"
    geom_path = inputs_dir / "geometryGeo.h5"

    n = len(pairs)
    unw_stack = np.full((n, height, width), np.nan, dtype=np.float32)
    coh_stack = np.full((n, height, width), np.nan, dtype=np.float32)
    has_cc_any = any(rec.get("conncomp") is not None for rec in pairs)
    cc_stack = np.zeros((n, height, width), dtype=np.float32) if has_cc_any else None
    dates = np.empty((n, 2), dtype="S8")
    bperp = np.zeros((n,), dtype=np.float32)
    drop_ifgram = np.ones((n,), dtype=np.bool_)

    dem_arr = np.zeros((height, width), dtype=np.float32)
    inc_arr = np.full((height, width), 38.0, dtype=np.float32)
    az_arr = np.zeros((height, width), dtype=np.float32)
    wrote_dem = wrote_inc = wrote_az = False

    # Prefer dominant-CRS reference geometry pair from clip_manifest.json when
    # present so DEM / look-angle geometry avoids rotated minority-UTM corner wedges.
    ref_geom_pair: str | None = None
    for manifest_path in (
        gslc_dir / "clip_manifest.json",
        gslc_dir / "aligned" / "clip_manifest.json",
    ):
        if manifest_path.is_file() and not manifest_path.is_symlink():
            try:
                mdata = json.loads(manifest_path.read_text(encoding="utf-8"))
                if isinstance(mdata, dict) and isinstance(mdata.get("reference_geometry_pair"), str):
                    ref_geom_pair = mdata["reference_geometry_pair"].strip() or None
                    if ref_geom_pair:
                        break
            except Exception:
                ref_geom_pair = None
    geom_pair_order = sorted(
        pairs,
        key=lambda rec: (0 if ref_geom_pair and rec["pair_dir"].name == ref_geom_pair else 1),
    )

    for rec in geom_pair_order:
        if not wrote_dem and rec.get("dem") is not None:
            a, gt_a = _read_tif(rec["dem"])
            dem_arr = _reproject_array_to_grid(a, gt_a, epsg, ref_gt, width, height, nearest=False)
            wrote_dem = True
        if not wrote_inc and rec.get("lv_theta") is not None:
            a, gt_a = _read_tif(rec["lv_theta"])
            inc_raw = _reproject_array_to_grid(a, gt_a, epsg, ref_gt, width, height, nearest=False)
            inc_arr = np.where(
                np.isfinite(inc_raw),
                90.0 - np.degrees(inc_raw),
                np.nan,
            ).astype(np.float32)
            wrote_inc = True
        if not wrote_az and rec.get("lv_phi") is not None:
            a, gt_a = _read_tif(rec["lv_phi"])
            az_raw = _reproject_array_to_grid(a, gt_a, epsg, ref_gt, width, height, nearest=False)
            az_arr = np.where(
                np.isfinite(az_raw),
                ((np.degrees(az_raw) - 90.0 + 180.0) % 360.0 - 180.0),
                np.nan,
            ).astype(np.float32)
            wrote_az = True
        if wrote_dem and wrote_inc and wrote_az:
            break

    for i, rec in enumerate(pairs):
        d1, d2 = rec["date1"], rec["date2"]
        if not _is_valid_yyyymmdd(d1) or not _is_valid_yyyymmdd(d2) or d1 == d2:
            raise WorkerError(
                "NISAR_GSLC_INVALID_PAIR_DATES",
                f"干涉对 `{rec['pair_stem']}` 缺少合法采集日期 (date1={d1!r}, date2={d2!r})。",
            )
        dates[i, 0] = d1.encode("ascii")
        dates[i, 1] = d2.encode("ascii")
        unw_a, unw_gt = _read_tif(rec["unw_phase"])
        coh_a, coh_gt = _read_tif(rec["corr"])
        unw_stack[i] = _reproject_array_to_grid(unw_a, unw_gt, epsg, ref_gt, width, height, nearest=False)
        coh_stack[i] = _reproject_array_to_grid(coh_a, coh_gt, epsg, ref_gt, width, height, nearest=False)
        if cc_stack is not None and rec.get("conncomp") is not None:
            cc_a, cc_gt = _read_tif(rec["conncomp"])
            cc_al = _reproject_array_to_grid(cc_a, cc_gt, epsg, ref_gt, width, height, nearest=True)
            cc_stack[i] = np.where(np.isfinite(cc_al), cc_al, 0.0)

    center_utc_val = pairs[0].get("center_line_utc")
    center_utc_str = (
        f"{float(center_utc_val):.6f}"
        if center_utc_val is not None and math.isfinite(float(center_utc_val))
        else "0.000"
    )
    coord_unit = "degrees" if epsg == 4326 else "meters"
    common_attrs: dict[str, str] = {
        "PROCESSOR": "nisar",
        "PLATFORM": "NISAR",
        "WAVELENGTH": f"{wavelength:.9f}",
        "CENTER_FREQUENCY": f"{center_freq:.3f}",
        "ORBIT_DIRECTION": orbit_dir,
        "WIDTH": str(width),
        "LENGTH": str(height),
        "X_FIRST": f"{ref_gt[0]:.8f}",
        "Y_FIRST": f"{ref_gt[3]:.8f}",
        "X_STEP": f"{ref_gt[1]:.8f}",
        "Y_STEP": f"{ref_gt[5]:.8f}",
        "X_UNIT": coord_unit,
        "Y_UNIT": coord_unit,
        "ALOOKS": str(alooks),
        "RLOOKS": str(rlooks),
        "NCORRLOOKS": f"{ncorrlooks:.6f}",
        "CENTER_LINE_UTC": center_utc_str,
        "HEIGHT": f"{NISAR_NOMINAL_HEIGHT_M:.1f}",
        "EARTH_RADIUS": f"{NISAR_EARTH_RADIUS_M:.1f}",
        "RANGE_PIXEL_SIZE": f"{ref_dx:.6f}",
        "AZIMUTH_PIXEL_SIZE": f"{ref_dy:.6f}",
        "DATA_TYPE": "float32",
        "UNIT": "radian",
        "NO_DATA_VALUE": "nan",
    }
    if epsg is not None:
        common_attrs["EPSG"] = str(epsg)
        utm_zone = pairs[0].get("utm_zone") or _compute_utm_zone_from_epsg(epsg)
        if utm_zone:
            common_attrs["UTM_ZONE"] = str(utm_zone)
    all_dates = sorted({d.decode("ascii") for pair in dates for d in pair})
    if all_dates:
        common_attrs["START_DATE"] = all_dates[0]
        common_attrs["END_DATE"] = all_dates[-1]

    tmp_ifgram = inputs_dir / f".ifgramStack.h5.{os.getpid()}_{os.urandom(3).hex()}.tmp"
    tmp_geom = inputs_dir / f".geometryGeo.h5.{os.getpid()}_{os.urandom(3).hex()}.tmp"
    try:
        with h5py.File(tmp_ifgram, "w") as f:
            for k, v in common_attrs.items():
                f.attrs[k] = v
            f.attrs["FILE_TYPE"] = "ifgramStack"
            f.create_dataset("unwrapPhase", data=unw_stack, dtype=np.float32)
            f.create_dataset("coherence", data=coh_stack, dtype=np.float32)
            if cc_stack is not None:
                f.create_dataset("connectComponent", data=cc_stack, dtype=np.float32)
            f.create_dataset("date", data=dates)
            f.create_dataset("bperp", data=bperp, dtype=np.float32)
            f.create_dataset("dropIfgram", data=drop_ifgram, dtype=np.bool_)
        with h5py.File(tmp_geom, "w") as f:
            for k, v in common_attrs.items():
                f.attrs[k] = v
            f.attrs["FILE_TYPE"] = "geometry"
            f.attrs["UNIT"] = "m"
            f.create_dataset("height", data=dem_arr, dtype=np.float32)
            f.create_dataset("incidenceAngle", data=inc_arr, dtype=np.float32)
            f.create_dataset("azimuthAngle", data=az_arr, dtype=np.float32)
        _promote_file_pair_atomically(tmp_ifgram, ifgram_path, tmp_geom, geom_path)
    except Exception:
        for tp in (tmp_ifgram, tmp_geom):
            if tp.exists():
                try:
                    tp.unlink()
                except OSError:
                    pass
        raise

    return {
        "ifgram_stack_path": str(ifgram_path),
        "geometry_path": str(geom_path),
        "wavelength_m": wavelength,
        "platform": "NISAR",
        "pair_count": n,
        "epoch_count": len(all_dates),
        "dem_available": wrote_dem,
    }


def _utm_zone_from_epsg(epsg: int | None) -> str | None:
    if epsg is None:
        return None
    if 32601 <= epsg <= 32660:
        return f"{epsg - 32600}N"
    if 32701 <= epsg <= 32760:
        return f"{epsg - 32700}S"
    return None


def _update_warped_pair_sidecars(
    p_out_dir: Path,
    crs_epsg: int | None,
    width: int,
    height: int,
    gt: tuple[float, ...],
) -> None:
    utm_zone = _utm_zone_from_epsg(crs_epsg)
    # 1. Update *_nisar_mintpy_meta.json sidecars so load_data sees warped CRS & grid.
    for meta_path in sorted(p_out_dir.glob("*_nisar_mintpy_meta.json")):
        if meta_path.is_symlink() or not meta_path.is_file():
            continue
        try:
            doc = json.loads(meta_path.read_text(encoding="utf-8"))
        except Exception:
            continue
        if not isinstance(doc, dict):
            continue
        if crs_epsg is not None:
            doc["epsg"] = int(crs_epsg)
        if utm_zone is not None:
            doc["utm_zone"] = utm_zone
        doc["width"] = int(width)
        doc["length"] = int(height)
        doc["x_first"] = float(gt[0])
        doc["y_first"] = float(gt[3])
        doc["x_step"] = float(gt[1])
        doc["y_step"] = float(gt[5])
        meta_path.write_text(json.dumps(doc, indent=2, ensure_ascii=False), encoding="utf-8")

    # 2. Update *.rsc sidecars (`EPSG`, `UTM_ZONE`, `WIDTH`, `LENGTH`, `X_FIRST`, `Y_FIRST`, `X_STEP`, `Y_STEP`).
    updates: dict[str, str] = {
        "WIDTH": str(int(width)),
        "LENGTH": str(int(height)),
        "X_FIRST": f"{float(gt[0]):.8f}",
        "Y_FIRST": f"{float(gt[3]):.8f}",
        "X_STEP": f"{float(gt[1]):.8f}",
        "Y_STEP": f"{float(gt[5]):.8f}",
    }
    if crs_epsg is not None:
        updates["EPSG"] = str(int(crs_epsg))
    if utm_zone is not None:
        updates["UTM_ZONE"] = utm_zone
    for rsc_path in sorted(p_out_dir.glob("*.rsc")):
        if rsc_path.is_symlink() or not rsc_path.is_file():
            continue
        try:
            lines = rsc_path.read_text(encoding="utf-8", errors="ignore").splitlines()
        except Exception:
            continue
        seen_keys: set[str] = set()
        new_lines: list[str] = []
        for raw_line in lines:
            stripped = raw_line.strip()
            parts = stripped.split(None, 1) if stripped and not stripped.startswith("#") else []
            if len(parts) == 2 and parts[0].upper() in updates:
                k = parts[0].upper()
                seen_keys.add(k)
                new_lines.append(f"{k:<16s} {updates[k]}")
            else:
                new_lines.append(raw_line)
        for k, v in updates.items():
            if k not in seen_keys:
                new_lines.append(f"{k:<16s} {v}")
        rsc_path.write_text("\n".join(new_lines) + "\n", encoding="utf-8")


def _warp_valid_footprint_mask(
    src_path: str,
    ref_wkt: str,
    output_bounds: tuple[float, float, float, float],
    dx: float,
    dy: float,
) -> Any | None:
    import numpy as np
    from osgeo import gdal

    src_ds = gdal.Open(src_path, gdal.GA_ReadOnly)
    if src_ds is None:
        return None
    try:
        w = int(src_ds.RasterXSize)
        h = int(src_ds.RasterYSize)
        gt = src_ds.GetGeoTransform()
        proj = src_ds.GetProjection()
        band = src_ds.GetRasterBand(1)
        src_nd = band.GetNoDataValue()
        arr = band.ReadAsArray()
        valid = np.ones((h, w), dtype=np.uint8)
        if np.issubdtype(arr.dtype, np.floating):
            valid &= np.isfinite(arr)
        if src_nd is not None and not (isinstance(src_nd, float) and math.isnan(src_nd)):
            valid &= (arr != src_nd)
        mem = gdal.GetDriverByName("MEM")
        mask_src = mem.Create("", w, h, 1, gdal.GDT_Byte)
        mask_src.SetGeoTransform(gt)
        mask_src.SetProjection(proj)
        mask_src.GetRasterBand(1).WriteArray(valid)
        mask_dst = gdal.Warp(
            "",
            mask_src,
            options=gdal.WarpOptions(
                format="MEM",
                dstSRS=ref_wkt if ref_wkt else None,
                outputBounds=output_bounds,
                xRes=dx,
                yRes=dy,
                targetAlignedPixels=True,
                resampleAlg=gdal.GRA_NearestNeighbour,
                srcNodata=0,
                dstNodata=0,
            ),
        )
        if mask_dst is None:
            return None
        return mask_dst.GetRasterBand(1).ReadAsArray() > 0
    finally:
        src_ds = None


def mode_clip_align(cfg: dict[str, Any]) -> dict[str, Any]:
    from osgeo import gdal
    import numpy as np

    gdal.UseExceptions()
    input_dir = Path(cfg["input_dir"])
    aligned_dir = Path(cfg["aligned_dir"])
    aligned_dir.mkdir(parents=True, exist_ok=True)

    pairs = discover_hyp3_pairs(input_dir, exclude_dir=aligned_dir)
    if not pairs:
        raise WorkerError("INSAR_NO_INPUT_PAIRS", f"未在目录中找到可裁剪的 HyP3 干涉对: {input_dir}")

    geom = analyze_pair_stack_geometry(pairs)
    if geom.get("missing_crs") or not str(geom.get("crs_wkt") or "").strip():
        raise WorkerError(
            "INSAR_CRS_MISMATCH",
            "检测到输入干涉对缺少有效投影坐标系（CRS/SRS），无法执行跨带重投影与裁剪对齐。",
        )
    if not geom["has_common_overlap"] or not geom["common_bounds"]:
        if not geom["crs_consistent"]:
            raise WorkerError(
                "INSAR_CRS_MISMATCH",
                "输入干涉对投影坐标系不同且重投影后无公共空间重叠区域，请确认影像属于同一研究区。",
            )
        raise WorkerError(
            "INSAR_NO_COMMON_OVERLAP",
            "所选干涉对之间没有公共空间重叠区域，无法执行统一网格裁剪对齐。",
        )

    min_x, min_y, max_x, max_y = geom["common_bounds"]
    dx, dy = geom["pixel_size"]
    ref_wkt = geom["crs_wkt"]

    layer_specs = [
        ("unw_phase", "_unw_phase_clip.tif", gdal.GRA_Bilinear, 0.0),
        ("corr", "_corr_clip.tif", gdal.GRA_Bilinear, 0.0),
        ("conncomp", "_conncomp_clip.tif", gdal.GRA_NearestNeighbour, 0),
        ("dem", "_dem_clip.tif", gdal.GRA_Bilinear, float("nan")),
        ("lv_theta", "_lv_theta_clip.tif", gdal.GRA_Bilinear, float("nan")),
        ("lv_phi", "_lv_phi_clip.tif", gdal.GRA_Bilinear, float("nan")),
        ("water_mask", "_water_mask_clip.tif", gdal.GRA_NearestNeighbour, 0),
        ("wrapped_phase", "_wrapped_phase_clip.tif", gdal.GRA_Bilinear, 0.0),
    ]

    dominant_crs_key = (
        ("epsg", int(geom["crs_epsg"]))
        if geom.get("crs_epsg") is not None
        else ("wkt", str(geom.get("crs_wkt") or "").strip())
    )
    reference_geometry_pair: str | None = None
    for candidate in pairs:
        cmeta = candidate.get("meta") or {}
        if _crs_key(cmeta) == dominant_crs_key and candidate.get("dem") and candidate.get("lv_theta"):
            reference_geometry_pair = candidate["name"]
            break
    if reference_geometry_pair is None:
        for candidate in pairs:
            cmeta = candidate.get("meta") or {}
            if _crs_key(cmeta) == dominant_crs_key:
                reference_geometry_pair = candidate["name"]
                break

    coherence_rows: list[tuple[str, str, float]] = []
    aligned_pairs: list[dict[str, Any]] = []
    out_dims: list[int] | None = None
    out_bounds: list[float] | None = None

    for pair in pairs:
        p_out_dir = aligned_dir / pair["name"]
        p_out_dir.mkdir(parents=True, exist_ok=True)
        # Preserve original HyP3 stem required by mintpy/prep_hyp3.py regex
        unw_name = Path(pair["unw_phase"]).name
        prod_stem = unw_name
        for trim_suf in ("_unw_phase_clip.tif", "_unw_phase_clipped.tif", "_unw_phase.tif"):
            if prod_stem.endswith(trim_suf):
                prod_stem = prod_stem[: -len(trim_suf)]
                break
        # Copy *.txt, *.rsc, and *_nisar_mintpy_meta.json sidecars for MintPy loaders
        import shutil
        src_pair_dir = Path(pair["dir"])
        for pattern in ("*.txt", "*.rsc", "*_nisar_mintpy_meta.json"):
            for sidecar in sorted(src_pair_dir.glob(pattern)):
                if sidecar.name.startswith(".") or sidecar.is_symlink():
                    continue
                if sidecar.is_file():
                    shutil.copy2(sidecar, p_out_dir / sidecar.name)

        pair_meta = pair.get("meta") or {}
        pair_is_dominant_crs = _crs_key(pair_meta) == dominant_crs_key
        out_record: dict[str, Any] = {
            "name": pair["name"],
            "product_stem": prod_stem,
            "date1": pair["date1"],
            "date2": pair["date2"],
            "source_crs_epsg": pair_meta.get("epsg"),
            "is_dominant_crs": pair_is_dominant_crs,
            "layers": {},
        }
        pair_dims: tuple[int, int] | None = None
        pair_gt: tuple[float, ...] | None = None

        for key, out_suffix, resample, default_dst_nodata in layer_specs:
            src_path = pair.get(key)
            if not src_path:
                continue
            dst_path = p_out_dir / f"{prod_stem}{out_suffix}"
            tmp_dst = p_out_dir / f".{prod_stem}{out_suffix}.tmp"

            src_nodata = None
            src_dtype = None
            src_probe = gdal.Open(src_path, gdal.GA_ReadOnly)
            if src_probe is not None:
                try:
                    sb = src_probe.GetRasterBand(1)
                    src_nodata = sb.GetNoDataValue()
                    src_dtype = sb.DataType
                finally:
                    src_probe = None

            is_float_band = src_dtype in (gdal.GDT_Float32, gdal.GDT_Float64)
            if isinstance(default_dst_nodata, float) and math.isnan(default_dst_nodata) and not is_float_band:
                dst_nodata: float | int = 0
            else:
                dst_nodata = default_dst_nodata

            warp_kwargs: dict[str, Any] = {
                "format": "GTiff",
                "dstSRS": ref_wkt if ref_wkt else None,
                "outputBounds": (min_x, min_y, max_x, max_y),
                "xRes": dx,
                "yRes": dy,
                "targetAlignedPixels": True,
                "resampleAlg": resample,
                "dstNodata": dst_nodata,
                "creationOptions": ["COMPRESS=DEFLATE"],
            }
            if src_nodata is not None:
                warp_kwargs["srcNodata"] = src_nodata

            opts = gdal.WarpOptions(**warp_kwargs)
            ds = gdal.Warp(str(tmp_dst), src_path, options=opts)
            if ds is None:
                raise WorkerError("GDAL_WARP_FAILED", f"裁剪图层失败: {src_path}")
            ds_w = int(ds.RasterXSize)
            ds_h = int(ds.RasterYSize)
            ds_gt = ds.GetGeoTransform()
            if pair_dims is None or key == "unw_phase":
                pair_dims = (ds_w, ds_h)
                pair_gt = tuple(float(v) for v in ds_gt)
            if out_dims is None:
                out_dims = [ds_w, ds_h]
                out_bounds = [
                    float(ds_gt[0]),
                    float(ds_gt[3] + ds_h * ds_gt[5]),
                    float(ds_gt[0] + ds_w * ds_gt[1]),
                    float(ds_gt[3]),
                ]

            # On cross-UTM reprojection, enforce a GRA_NearestNeighbour valid-footprint
            # mask so rotated out-of-footprint corner wedges always carry explicit
            # `dst_nodata` and never retain bilinear edge-blend artifacts.
            if not pair_is_dominant_crs:
                valid_mask = _warp_valid_footprint_mask(
                    src_path,
                    ref_wkt,
                    (min_x, min_y, max_x, max_y),
                    dx,
                    dy,
                )
                if valid_mask is not None and valid_mask.shape == (ds_h, ds_w):
                    band = ds.GetRasterBand(1)
                    arr = band.ReadAsArray()
                    outside = ~valid_mask
                    if np.any(outside):
                        arr = arr.copy()
                        arr[outside] = dst_nodata
                        band.WriteArray(arr)
                        band.SetNoDataValue(dst_nodata)
                        band.FlushCache()

            if key == "corr":
                arr = ds.GetRasterBand(1).ReadAsArray()
                valid = np.isfinite(arr) & (arr > 0.0) & (arr <= 1.0)
                if np.any(valid) and pair["date1"] and pair["date2"]:
                    mean_coh = float(np.mean(arr[valid]))
                    coherence_rows.append((pair["date1"], pair["date2"], mean_coh))
            ds = None
            os.replace(tmp_dst, dst_path)
            out_record["layers"][key] = str(dst_path.name)

        if pair_dims is not None and pair_gt is not None:
            _update_warped_pair_sidecars(
                p_out_dir,
                geom["crs_epsg"],
                pair_dims[0],
                pair_dims[1],
                pair_gt,
            )

        aligned_pairs.append(out_record)

    coh_path = Path(cfg["coherence_table_path"])
    coh_lines = [
        "# EOStage aligned spatial average coherence (YYYYMMDD YYYYMMDD mean_coherence)"
    ]
    for d1, d2, val in sorted(coherence_rows):
        coh_lines.append(f"{d1} {d2} {val:.4f}")
    coh_path.write_text("\n".join(coh_lines) + "\n", encoding="utf-8")

    manifest = {
        "source_kind": str(cfg.get("source_kind") or "hyp3"),
        "source_input_dir": str(input_dir.resolve()),
        "pair_count": len(aligned_pairs),
        "dims": out_dims or geom["common_dims"],
        "bounds": out_bounds or geom["common_bounds"],
        "crs_epsg": geom["crs_epsg"],
        "pixel_size": geom["pixel_size"],
        "reference_geometry_pair": reference_geometry_pair,
        "coherence_rows": len(coherence_rows),
        "pairs": aligned_pairs,
    }
    manifest_path = aligned_dir / "clip_manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2, ensure_ascii=False), encoding="utf-8")
    return {
        "ok": True,
        "aligned_dir": str(aligned_dir),
        "coherence_table_path": str(coh_path),
        "manifest_path": str(manifest_path),
        **manifest,
    }


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


UNWRAP_DATASET_MAP: dict[str, str] = {
    "bridging": "unwrapPhase_bridging",
    "phase_closure": "unwrapPhase_phaseClosure",
    "bridging+phase_closure": "unwrapPhase_bridging_phaseClosure",
    "bridging_phase_closure": "unwrapPhase_bridging_phaseClosure",
}

TROPO_TIMESERIES_FILES = {
    "pyaps": "timeseries_ERA5.h5",
    "opera": "timeseries_OPERA.h5",
    "gacos": "timeseries_GACOS.h5",
    "height_correlation": "timeseries_tropHgt.h5",
}
TROPO_SET_TIMESERIES_FILES = {
    "pyaps": "timeseries_SET_ERA5.h5",
    "opera": "timeseries_SET_OPERA.h5",
    "gacos": "timeseries_SET_GACOS.h5",
    "height_correlation": "timeseries_SET_tropHgt.h5",
}


def read_solid_earth_tides_from_cfg(cfg_path: Path) -> bool:
    val = (read_cfg_option(cfg_path, "mintpy.solidEarthTides") or "no").strip().lower()
    return val in ("yes", "true", "1")


def build_dem_error_bp_weights(
    t_years: Any,
    bperp: Any,
    dates: list[str],
    step_func_date: str | None,
) -> tuple[Any, Any] | None:
    """Build FWL orthogonal-projection weights for Bperp against X = [1, t, H(t-t_k)]."""
    import numpy as np

    n_dates = len(dates)
    if n_dates < 3 or len(bperp) != n_dates or float(np.std(bperp)) <= 1e-3:
        return None
    bp_centered = bperp - np.mean(bperp)
    bp_ss = float(np.sum(bp_centered ** 2))
    if bp_ss <= 1e-6:
        return None
    t_c = t_years - np.mean(t_years)
    cols = [np.ones(n_dates, dtype=np.float64), t_c]
    raw_steps = (step_func_date or "").strip()
    if raw_steps:
        parsed_tokens: list[str] = []
        for tok in raw_steps.split(","):
            clean = tok.strip().split("T")[0].replace("-", "")
            if len(clean) == 8 and clean.isdigit():
                parsed_tokens.append(clean)
        if parsed_tokens:
            step_years = dates_to_decimal_years(parsed_tokens)
            t_min, t_max = float(np.min(t_years)), float(np.max(t_years))
            for sy in step_years:
                if t_min < sy <= t_max:
                    step_col = (t_years >= sy).astype(np.float64)
                    if 0.0 < float(np.sum(step_col)) < float(n_dates):
                        cols.append(step_col)
    X = np.column_stack(cols)
    rank_x = int(np.linalg.matrix_rank(X))
    if n_dates <= rank_x:
        return None
    bp_resid = bp_centered - X @ (np.linalg.pinv(X) @ bp_centered)
    resid_ss = float(np.sum(bp_resid ** 2))
    if resid_ss <= 1e-6 or resid_ss <= 1e-3 * bp_ss:
        return None
    return bp_centered, bp_resid / resid_ss


def _parse_non_no_str(raw: Any) -> str | None:
    if raw is None:
        return None
    text = str(raw).strip()
    if not text or text.lower() in ("no", "auto", "none"):
        return None
    return text


def _parse_poly_order(raw: Any) -> int:
    if raw is None:
        return 1
    try:
        order = int(str(raw).strip())
    except (TypeError, ValueError):
        return 1
    return max(1, min(3, order))


def build_time_func_design_matrix(
    t_years: Any,
    dates: list[str],
    poly_order: int = 1,
    periodic: str | None = None,
    step_func_date: str | None = None,
    log_spec: str | None = None,
) -> tuple[Any, list[str]]:
    """Build MintPy-compatible timeFunc design matrix A with linear velocity in column 1."""
    import numpy as np

    t_arr = np.asarray(t_years, dtype=np.float64)
    n_dates = int(t_arr.shape[0])
    t_c = t_arr - float(np.mean(t_arr))
    cols: list[Any] = [np.ones(n_dates, dtype=np.float64), t_c]
    terms: list[str] = ["const", "linear"]

    order = _parse_poly_order(poly_order)
    if order >= 2:
        cols.append(0.5 * (t_c ** 2))
        terms.append("poly2")
    if order >= 3:
        cols.append((t_c ** 3) / 6.0)
        terms.append("poly3")

    periodic_clean = _parse_non_no_str(periodic)
    if periodic_clean:
        for tok in periodic_clean.split(","):
            tok_s = tok.strip()
            if not tok_s:
                continue
            try:
                period_yr = float(tok_s)
            except ValueError:
                continue
            if not np.isfinite(period_yr) or period_yr <= 0.0:
                continue
            omega = (2.0 * np.pi) / period_yr
            cols.append(np.sin(omega * t_c))
            cols.append(np.cos(omega * t_c))
            terms.append(f"periodic:{period_yr:g}")

    step_clean = _parse_non_no_str(step_func_date)
    if step_clean and n_dates >= 2:
        parsed_steps: list[str] = []
        for tok in step_clean.split(","):
            clean = tok.strip().split("T")[0].replace("-", "")
            if len(clean) == 8 and clean.isdigit():
                parsed_steps.append(clean)
        if parsed_steps:
            step_years = dates_to_decimal_years(parsed_steps)
            t_min, t_max = float(np.min(t_arr)), float(np.max(t_arr))
            for raw_d, sy in zip(parsed_steps, step_years):
                if t_min < sy <= t_max:
                    step_col = (t_arr >= sy).astype(np.float64)
                    if 0.0 < float(np.sum(step_col)) < float(n_dates):
                        cols.append(step_col)
                        terms.append(f"step:{raw_d}")

    log_clean = _parse_non_no_str(log_spec)
    if log_clean and n_dates >= 2:
        for clause in log_clean.split(";"):
            parts = [p.strip() for p in clause.split(",") if p.strip()]
            if len(parts) < 2:
                continue
            ev_clean = parts[0].split("T")[0].replace("-", "")
            if len(ev_clean) != 8 or not ev_clean.isdigit():
                continue
            t_eq = float(dates_to_decimal_years([ev_clean])[0])
            dt_pos = np.maximum(0.0, t_arr - t_eq)
            for tau_tok in parts[1:]:
                try:
                    tau_days = float(tau_tok)
                except ValueError:
                    continue
                if not np.isfinite(tau_days) or tau_days <= 0.0:
                    continue
                tau_yr = tau_days / 365.25
                log_col = np.log(1.0 + dt_pos / tau_yr)
                if float(np.max(log_col)) > 0.0:
                    cols.append(log_col)
                    terms.append(f"log:{ev_clean},{tau_days:g}")

    return np.column_stack(cols), terms


def fit_timeseries_velocity_block(
    blk: Any,
    t_years: Any,
    dates: list[str],
    poly_order: int = 1,
    periodic: str | None = None,
    step_func_date: str | None = None,
    log_spec: str | None = None,
) -> tuple[Any, Any, list[str]]:
    """Fit secular linear velocity (m/yr) and velocityStd for a (n_dates, h, w) block."""
    import numpy as np

    t_arr = np.asarray(t_years, dtype=np.float64)
    n_dates = int(t_arr.shape[0])
    t_centered = t_arr - float(np.mean(t_arr))
    t_denom = float(np.sum(t_centered ** 2)) if n_dates >= 2 else 0.0
    A, terms = build_time_func_design_matrix(
        t_arr,
        dates,
        poly_order=poly_order,
        periodic=periodic,
        step_func_date=step_func_date,
        log_spec=log_spec,
    )
    n_params = int(A.shape[1])

    if n_params == 2 or n_dates <= n_params:
        blk_mean = np.mean(blk, axis=0)
        slope_t = np.tensordot(t_centered, blk - blk_mean[None, :, :], axes=(0, 0)) / t_denom
        pred = blk_mean[None, :, :] + t_centered[:, None, None] * slope_t[None, :, :]
        resid = blk - pred
        dof = max(1, n_dates - 2)
        rss = np.sum(np.square(resid), axis=0)
        vstd = np.sqrt(np.maximum(0.0, rss / (dof * t_denom)))
        return slope_t, vstd, ["const", "linear"]

    pinv_a = np.linalg.pinv(A)
    params = np.tensordot(pinv_a, blk, axes=(1, 0))
    slope_t = params[1]
    pred = np.tensordot(A, params, axes=(1, 0))
    resid = blk - pred
    rank_a = int(np.linalg.matrix_rank(A))
    dof = max(1, n_dates - rank_a)
    rss = np.sum(np.square(resid), axis=0)
    cov_11 = float((pinv_a @ pinv_a.T)[1, 1])
    vstd = np.sqrt(np.maximum(0.0, (rss / dof) * cov_11))
    return slope_t, vstd, terms


PIPELINE_TROPO_MARKER = ".eostage_pipeline_tropo"
MODE_QUALITY_CONTEXT_FILENAME = "mode_quality_context.json"
NO_BASELINE_SOURCE = ".eostage/no_timeseries_source.h5"
NO_BASELINE_TIMESERIES = ".eostage/no_baseline_timeseries.h5"
NO_BASELINE_VELOCITY = ".eostage/no_baseline_velocity.h5"


def expected_unwrap_dataset_name(method: str | None) -> str | None:
    if not method:
        return None
    norm = str(method).strip().lower().replace("-", "_")
    return UNWRAP_DATASET_MAP.get(norm)


def read_unwrap_method_from_cfg(cfg_path: Path) -> str | None:
    if not cfg_path.is_file():
        return "no"
    try:
        for raw_line in cfg_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw_line.split("#", 1)[0].strip()
            if not line or "=" not in line:
                continue
            key, val = line.split("=", 1)
            if key.strip() == "mintpy.unwrapError.method":
                return val.strip()
    except Exception:
        return "no"
    return "no"


def read_tropo_method_from_cfg(cfg_path: Path) -> str:
    return (read_cfg_option(cfg_path, "mintpy.troposphericDelay.method") or "no").lower()


def read_cfg_option(cfg_path: Path, option_key: str) -> str | None:
    if not cfg_path.is_file():
        return None
    try:
        for raw_line in cfg_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw_line.split("#", 1)[0].strip()
            if not line or "=" not in line:
                continue
            key, val = line.split("=", 1)
            if key.strip() == option_key:
                cleaned = val.strip()
                return cleaned if cleaned and cleaned.lower() != "auto" else None
    except Exception:
        return None
    return None


_PYAPS_PLACEHOLDER_VALUES = {
    "your-personal-access-token",
    "your-uid:your-api-key",
    "the-email-address-used-as-login@ecmwf-website.org",
    "the-user-name-used-as-login@earthdata.nasa.gov",
    "the-password-used-as-login@earthdata.nasa.gov",
    "the-email-adress-used-as-login@ucar-website.org",
}


def _find_existing_grib_files(mintpy_dir: Path, cfg_path: Path, weather_model: str) -> list[Path]:
    candidates: list[Path] = []
    cfg_dir = read_cfg_option(cfg_path, "mintpy.troposphericDelay.weatherDir")
    if cfg_dir:
        candidates.append(Path(os.path.expanduser(cfg_dir)))
    env_dir = os.environ.get("WEATHER_DIR")
    if env_dir:
        candidates.append(Path(os.path.expanduser(env_dir)))
    candidates.append(mintpy_dir / "weather")
    candidates.append(mintpy_dir / "WEATHER")
    candidates.append(mintpy_dir.parent / "weather")
    candidates.append(mintpy_dir.parent / "WEATHER")
    candidates.append(mintpy_dir / "inputs")
    model_upper = weather_model.upper()
    found: list[Path] = []
    for base in candidates:
        if not base.is_dir():
            continue
        for sub in (base, base / model_upper):
            if not sub.is_dir():
                continue
            for entry in sub.iterdir():
                if not entry.is_file() or entry.name.startswith("._"):
                    continue
                lower = entry.name.lower()
                if lower.endswith((".grb", ".grib", ".grib2", ".nc")) and entry.stat().st_size > 0:
                    found.append(entry)
    return found


def _has_valid_cds_rc(rc_path: Path) -> bool:
    if not rc_path.is_file():
        return False
    try:
        content = rc_path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return False
    key_val = ""
    for line in content.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or ":" not in stripped:
            continue
        k, v = stripped.split(":", 1)
        if k.strip().lower() == "key":
            # Strip inline comments and surrounding quotes so placeholder keys
            # (`"your-personal-access-token"`, `key: token # TODO`, `""`) are
            # rejected while real UUID / uid:uuid keys pass.
            key_val = v.split("#", 1)[0].strip().strip("\"'").strip()
            break
    return bool(key_val) and key_val.lower() not in _PYAPS_PLACEHOLDER_VALUES


def _check_pyaps_prerequisites(
    mintpy_dir: Path,
    cfg_path: Path,
    *,
    home_dir: Path | None = None,
    model_cfg_path: Path | None = None,
) -> None:
    """Guard against upstream MintPy/PyAPS3 silent credential miss & ZeroDivisionError.

    MintPy's tropo_pyaps3 only checks the legacy CDS v1 placeholder
    (`your-uid:your-api-key`), missing pyaps3's v2 placeholder
    (`your-personal-access-token`). When downloads fail 3 times, MintPy swallows
    the error and calls `ptime.progressBar(maxValue=0)`, which divides by
    `float(self.span)` before checking `self.span == 0`.
    """
    weather_model = (read_cfg_option(cfg_path, "mintpy.troposphericDelay.weatherModel") or "ERA5").upper()
    if weather_model == "NARR":
        return
    if _find_existing_grib_files(mintpy_dir, cfg_path, weather_model):
        return

    resolved_home = home_dir if home_dir is not None else Path(os.path.expanduser("~"))
    if weather_model == "ERA5":
        # Non-placeholder credentials supplied via environment variables.
        for env_key in ("CDSAPI_KEY", "ECMWF_DATASTORES_KEY"):
            env_val = os.environ.get(env_key, "").strip()
            if env_val and env_val.lower() not in _PYAPS_PLACEHOLDER_VALUES:
                return
        # Valid rc files pointed to by CDSAPI_RC / ECMWF_DATASTORES_RC_FILE.
        for rc_env in ("CDSAPI_RC", "ECMWF_DATASTORES_RC_FILE"):
            rc_val = os.environ.get(rc_env, "").strip()
            if rc_val and _has_valid_cds_rc(Path(os.path.expanduser(rc_val))):
                return
        if _has_valid_cds_rc(resolved_home / ".cdsapirc"):
            return
        cfg_file = model_cfg_path
        if cfg_file is None:
            try:
                import pyaps3

                cfg_file = Path(pyaps3.__file__).resolve().parent / "model.cfg"
            except Exception:
                cfg_file = None
        if cfg_file is not None and cfg_file.is_file():
            import configparser

            parser = configparser.ConfigParser()
            parser.read(cfg_file, encoding="utf-8")
            key_val = parser.get("CDS", "key", fallback="").strip()
            if key_val and key_val.lower() not in _PYAPS_PLACEHOLDER_VALUES:
                return
        raise WorkerError(
            "MINTPY_TROPO_STAGE_FAILED",
            "ERA5 (pyaps) 对流层改正需要有效的 CDS API 凭据（~/.cdsapirc 或 pyaps3 model.cfg）；当前未检测到可用凭据，请先配置凭据或改用 height_correlation / no。",
            {
                "troposphere": "pyaps",
                "weather_model": weather_model,
                "reason": "cds_credentials_missing",
            },
        )


def _read_earthdata_netrc_entry(rc_path: Path) -> tuple[str, str] | None:
    if not rc_path.is_file():
        return None
    import netrc

    try:
        parsed = netrc.netrc(str(rc_path))
        auth = parsed.authenticators("urs.earthdata.nasa.gov")
    except (FileNotFoundError, netrc.NetrcParseError, OSError):
        return None
    if not auth:
        return None
    login_val, _account_val, password_val = auth
    login_clean = (login_val or "").strip()
    pass_clean = password_val or ""
    if not login_clean or not pass_clean:
        return None
    if (
        login_clean.lower() in _PYAPS_PLACEHOLDER_VALUES
        or pass_clean.lower() in _PYAPS_PLACEHOLDER_VALUES
    ):
        return None
    return (login_clean, pass_clean)


def _has_valid_earthdata_netrc(rc_path: Path) -> bool:
    return _read_earthdata_netrc_entry(rc_path) is not None


def _resolve_opera_earthdata_auth(
    *,
    home_dir: Path | None = None,
) -> tuple[str, ...] | None:
    user_val = os.environ.get("EARTHDATA_USERNAME", "").strip()
    pass_val = os.environ.get("EARTHDATA_PASSWORD", "")
    if (
        user_val
        and pass_val
        and user_val.lower() not in _PYAPS_PLACEHOLDER_VALUES
        and pass_val.lower() not in _PYAPS_PLACEHOLDER_VALUES
    ):
        return ("creds", user_val, pass_val)

    token_val = os.environ.get("EARTHDATA_TOKEN", "").strip()
    if token_val and token_val.lower() not in _PYAPS_PLACEHOLDER_VALUES:
        return ("token", token_val)

    netrc_candidates: list[Path] = []
    netrc_env = os.environ.get("NETRC", "").strip()
    if netrc_env:
        netrc_candidates.append(Path(os.path.expanduser(netrc_env)))
    resolved_home = home_dir if home_dir is not None else Path(os.path.expanduser("~"))
    netrc_candidates.append(resolved_home / ".netrc")
    netrc_candidates.append(resolved_home / "_netrc")
    for rc_path in netrc_candidates:
        entry = _read_earthdata_netrc_entry(rc_path)
        if entry is not None:
            return ("creds", entry[0], entry[1])
    return None


def _patch_opera_earthdata_session(*, home_dir: Path | None = None):
    """Bridge EOStage Earthdata env/NETRC/token into mintpy.tropo_opera in-process.

    Upstream MintPy `tropo_opera._create_asf_session()` calls `netrc.netrc()`
    with no path argument, ignoring `NETRC`, Windows `_netrc`, and
    `EARTHDATA_TOKEN` / `EARTHDATA_USERNAME` / `EARTHDATA_PASSWORD`.
    Also forwards `Authorization` headers into `fsspec.open` during
    `dload_opera_file_subset` so Bearer-token sessions work end-to-end.
    """
    import contextlib
    import importlib
    import threading

    @contextlib.contextmanager
    def _ctx():
        try:
            from mintpy import tropo_opera
        except Exception:
            yield
            return

        orig_create = getattr(tropo_opera, "_create_asf_session", None)
        orig_dload = getattr(tropo_opera, "dload_opera_file_subset", None)
        # Upstream MintPy imports `fsspec` locally inside `dload_opera_file_subset`,
        # so patch `importlib.import_module("fsspec")` directly (and also handle a
        # module-level `tropo_opera.fsspec` attribute if distinct).
        try:
            fsspec_mod = importlib.import_module("fsspec")
        except Exception:
            fsspec_mod = None
        tropo_fsspec_mod = getattr(tropo_opera, "fsspec", None)
        if tropo_fsspec_mod is fsspec_mod:
            tropo_fsspec_mod = None
        orig_fsspec_open = getattr(fsspec_mod, "open", None) if fsspec_mod is not None else None
        orig_tropo_fsspec_open = (
            getattr(tropo_fsspec_mod, "open", None) if tropo_fsspec_mod is not None else None
        )

        # Shared baseline headers captured when `_create_asf_session` runs, plus a
        # thread-local override so ThreadPoolExecutor workers never clear sibling headers.
        session_auth_headers: dict[str, str] = {}
        thread_local = threading.local()

        def _extract_auth_headers(session: Any) -> dict[str, str]:
            out: dict[str, str] = {}
            headers = getattr(session, "headers", None)
            if not headers:
                return out
            for key, val in dict(headers).items():
                if str(key).lower() == "authorization" and str(val).strip():
                    out["Authorization"] = str(val)
            return out

        def _patched_create_asf_session(asf_mod: Any) -> Any:
            resolved = _resolve_opera_earthdata_auth(home_dir=home_dir)
            if resolved is not None:
                kind = resolved[0]
                if kind == "creds":
                    session = asf_mod.ASFSession().auth_with_creds(resolved[1], resolved[2])
                    session_auth_headers.update(_extract_auth_headers(session))
                    return session
                if kind == "token":
                    session = asf_mod.ASFSession().auth_with_token(resolved[1])
                    session_auth_headers.update(_extract_auth_headers(session))
                    return session
            if callable(orig_create):
                session = orig_create(asf_mod)
                session_auth_headers.update(_extract_auth_headers(session))
                return session
            return None

        def _make_patched_fsspec_open(target_open: Any):
            def _patched_fsspec_open(urlpath: Any, *args: Any, **kwargs: Any) -> Any:
                effective_auth = getattr(thread_local, "auth_headers", None) or session_auth_headers
                if (
                    effective_auth
                    and isinstance(urlpath, str)
                    and urlpath.lower().startswith(("http://", "https://"))
                ):
                    merged_headers = dict(kwargs.get("headers") or {})
                    has_auth = any(str(k).lower() == "authorization" for k in merged_headers)
                    if not has_auth:
                        merged_headers.update(effective_auth)
                        # Drop empty `Cookie: ""` emitted by upstream when token-only auth has no cookies.
                        for cookie_key in [
                            k for k, v in merged_headers.items()
                            if str(k).lower() == "cookie" and not str(v).strip()
                        ]:
                            merged_headers.pop(cookie_key, None)
                        kwargs["headers"] = merged_headers
                return target_open(urlpath, *args, **kwargs)

            return _patched_fsspec_open

        def _patched_dload_opera_file_subset(*args: Any, **kwargs: Any) -> Any:
            prev_local = getattr(thread_local, "auth_headers", None)
            session_arg = kwargs.get("session")
            if session_arg is None:
                # Upstream signature is `(product, opera_dir, geom_file, dem_range=None, session=None)`.
                for arg in args[3:]:
                    if hasattr(arg, "headers"):
                        session_arg = arg
                        break
            call_headers = _extract_auth_headers(session_arg) if session_arg is not None else {}
            if call_headers:
                merged_local = dict(prev_local or session_auth_headers)
                merged_local.update(call_headers)
                thread_local.auth_headers = merged_local
            try:
                return orig_dload(*args, **kwargs)
            finally:
                if prev_local is None:
                    if hasattr(thread_local, "auth_headers"):
                        delattr(thread_local, "auth_headers")
                else:
                    thread_local.auth_headers = prev_local

        if callable(orig_create):
            tropo_opera._create_asf_session = _patched_create_asf_session
        if callable(orig_dload):
            tropo_opera.dload_opera_file_subset = _patched_dload_opera_file_subset
        if fsspec_mod is not None and callable(orig_fsspec_open):
            fsspec_mod.open = _make_patched_fsspec_open(orig_fsspec_open)
        if tropo_fsspec_mod is not None and callable(orig_tropo_fsspec_open):
            tropo_fsspec_mod.open = _make_patched_fsspec_open(orig_tropo_fsspec_open)
        try:
            yield
        finally:
            if callable(orig_create):
                tropo_opera._create_asf_session = orig_create
            if callable(orig_dload):
                tropo_opera.dload_opera_file_subset = orig_dload
            if fsspec_mod is not None and callable(orig_fsspec_open):
                fsspec_mod.open = orig_fsspec_open
            if tropo_fsspec_mod is not None and callable(orig_tropo_fsspec_open):
                tropo_fsspec_mod.open = orig_tropo_fsspec_open

    return _ctx()


def _check_opera_prerequisites(
    mintpy_dir: Path,
    cfg_path: Path,
    *,
    home_dir: Path | None = None,
    module_finder: Any = None,
) -> None:
    """Fail fast before OPERA tropospheric correction when Earthdata auth or modules are missing."""
    _ = (mintpy_dir, cfg_path)
    if _resolve_opera_earthdata_auth(home_dir=home_dir) is None:
        raise WorkerError(
            "MINTPY_TROPO_STAGE_FAILED",
            "OPERA 对流层改正需要有效的 NASA Earthdata 凭据；当前未检测到可用凭据，请前往「偏好设置 -> 需认证数据源 -> NASA Earthdata」完成配置后重试（或改用 height_correlation / no）。",
            {
                "troposphere": "opera",
                "reason": "missing_earthdata_credentials",
            },
        )

    import importlib.util

    finder = module_finder if module_finder is not None else importlib.util.find_spec
    try:
        has_tropo_opera = finder("mintpy.tropo_opera") is not None
    except ModuleNotFoundError:
        has_tropo_opera = False
    if not has_tropo_opera:
        raise WorkerError(
            "MINTPY_TROPO_STAGE_FAILED",
            "当前 Python/Conda 环境中的 MintPy 版本不支持 OPERA 对流层改正（缺少 mintpy.tropo_opera 模块）；请升级至 mintpy>=1.6.4 后重试（或改用 height_correlation / no）。",
            {
                "troposphere": "opera",
                "reason": "missing_python_module",
                "module": "mintpy.tropo_opera",
            },
        )
    if finder("asf_search") is None:
        raise WorkerError(
            "MINTPY_TROPO_STAGE_FAILED",
            "当前 Python/Conda 环境缺少 OPERA 对流层改正所需的 asf_search 模块；请在环境中安装 asf_search>=12.0.0（建议配套 fsspec）后重试（或改用 height_correlation / no）。",
            {
                "troposphere": "opera",
                "reason": "missing_python_module",
                "module": "asf_search",
            },
        )


def _extract_dates_from_array(raw_dates: Any) -> list[str]:
    dates: set[str] = set()
    for row in raw_dates:
        items = row if hasattr(row, "__iter__") and not isinstance(row, (str, bytes)) else (row,)
        for item in items:
            text = item.decode("utf-8", errors="ignore") if isinstance(item, bytes) else str(item)
            digits = re.findall(r"(?<!\d)(\d{8})(?!\d)", text)
            dates.update(digits)
    return sorted(dates)


def _read_required_dates_for_gacos(mintpy_dir: Path, *, set_enabled: bool = False) -> list[str]:
    try:
        import h5py
    except Exception:
        return []

    # 1. Prefer the actual input timeseries HDF5 (`tropo_gacos.py` uses timeseries dates).
    ts_candidates = (
        (mintpy_dir / "timeseries_SET.h5",)
        if set_enabled
        else (mintpy_dir / NO_BASELINE_SOURCE, mintpy_dir / "timeseries.h5")
    )
    for ts_path in ts_candidates:
        if not ts_path.is_file():
            continue
        try:
            with h5py.File(ts_path, "r") as hf:
                if "date" in hf:
                    dates = _extract_dates_from_array(hf["date"][:])
                    if dates:
                        return dates
        except Exception:
            continue

    # 2. Fallback to inputs/ifgramStack.h5 filtered by dropIfgram == True.
    ifgram_path = mintpy_dir / "inputs" / "ifgramStack.h5"
    if not ifgram_path.is_file():
        return []
    try:
        with h5py.File(ifgram_path, "r") as hf:
            if "date" not in hf:
                return []
            raw_dates = hf["date"][:]
            if "dropIfgram" in hf:
                drop_flags = hf["dropIfgram"][:]
                kept_rows = [
                    row
                    for row, keep in zip(raw_dates, drop_flags)
                    if bool(keep)
                ]
                return _extract_dates_from_array(kept_rows)
            return _extract_dates_from_array(raw_dates)
    except Exception:
        return []


def _check_gacos_prerequisites(
    mintpy_dir: Path,
    cfg_path: Path,
    *,
    set_enabled: bool = False,
) -> None:
    """Fail fast before GACOS correction when directory, exact delay files, or dates are missing."""
    raw_dir = read_cfg_option(cfg_path, "mintpy.troposphericDelay.gacosDir") or "./GACOS"
    expanded = Path(os.path.expanduser(raw_dir))
    gacos_dir = expanded.resolve() if expanded.is_absolute() else (mintpy_dir / expanded).resolve()

    if not gacos_dir.is_dir():
        raise WorkerError(
            "MINTPY_TROPO_STAGE_FAILED",
            f"GACOS 对流层改正未找到延迟文件目录：{gacos_dir}。请先通过 GACOS 数据源申请并解压 YYYYMMDD.ztd / YYYYMMDD.ztd.rsc（或 YYYYMMDD.ztd.tif）文件放入该目录后重试（或改用 height_correlation / no）。",
            {
                "troposphere": "gacos",
                "reason": "gacos_dir_missing",
                "gacos_dir": str(gacos_dir),
            },
        )

    ztd_files: list[tuple[str, Path]] = []
    tif_dates: set[str] = set()
    rsc_dates: set[str] = set()

    for entry in sorted(gacos_dir.iterdir()):
        if not entry.is_file() or entry.name.startswith(".") or entry.name.startswith("._"):
            continue
        m_rsc = re.fullmatch(r"(\d{8})\.ztd\.rsc", entry.name, re.IGNORECASE)
        if m_rsc:
            rsc_dates.add(m_rsc.group(1))
            continue
        m_ztd = re.fullmatch(r"(\d{8})\.ztd", entry.name, re.IGNORECASE)
        if m_ztd and entry.stat().st_size > 0:
            ztd_files.append((m_ztd.group(1), entry))
            continue
        m_tif = re.fullmatch(r"(\d{8})\.ztd\.tif", entry.name, re.IGNORECASE)
        if m_tif and entry.stat().st_size > 0:
            tif_dates.add(m_tif.group(1))
            continue

    if not ztd_files and not tif_dates:
        raise WorkerError(
            "MINTPY_TROPO_STAGE_FAILED",
            f"GACOS 目录已存在但未包含任何符合 MintPy 命名规范的延迟文件（YYYYMMDD.ztd 或 YYYYMMDD.ztd.tif）：{gacos_dir}。请检查文件名后重试（或改用 height_correlation / no）。",
            {
                "troposphere": "gacos",
                "reason": "gacos_files_empty",
                "gacos_dir": str(gacos_dir),
            },
        )

    missing_rsc = [entry.name for date_key, entry in ztd_files if date_key not in rsc_dates]
    if missing_rsc:
        sample = ", ".join(missing_rsc[:5])
        extra = f" 等 {len(missing_rsc)} 个文件" if len(missing_rsc) > 5 else ""
        raise WorkerError(
            "MINTPY_TROPO_STAGE_FAILED",
            f"GACOS 目录（{gacos_dir}）缺少配套的 .ztd.rsc 元数据文件：{sample}{extra}。请补齐对应 .ztd.rsc 文件后重试（或改用 height_correlation / no）。",
            {
                "troposphere": "gacos",
                "reason": "gacos_rsc_missing",
                "gacos_dir": str(gacos_dir),
                "missing_rsc": missing_rsc[:20],
            },
        )

    required_dates = _read_required_dates_for_gacos(mintpy_dir, set_enabled=set_enabled)
    if required_dates:
        covered_dates = {date_key for date_key, _entry in ztd_files} | tif_dates
        missing_dates = [d for d in required_dates if d not in covered_dates]
        if missing_dates:
            sample = ", ".join(missing_dates[:5])
            extra = f" 等 {len(missing_dates)} 个日期" if len(missing_dates) > 5 else ""
            raise WorkerError(
                "MINTPY_TROPO_STAGE_FAILED",
                f"GACOS 目录（{gacos_dir}）缺少覆盖干涉日期的延迟文件：{sample}{extra}。请补齐对应 YYYYMMDD.ztd / YYYYMMDD.ztd.rsc（或 YYYYMMDD.ztd.tif）文件后重试（或改用 height_correlation / no）。",
                {
                    "troposphere": "gacos",
                    "reason": "gacos_dates_missing",
                    "gacos_dir": str(gacos_dir),
                    "missing_dates": missing_dates[:20],
                },
            )


def verify_unwrap_correction_output(ifgram_stack_path: Path, method: str | None) -> str | None:
    expected_ds = expected_unwrap_dataset_name(method)
    if expected_ds is None or not ifgram_stack_path.is_file():
        return None
    import h5py

    with h5py.File(ifgram_stack_path, "r") as f_stack:
        if expected_ds not in f_stack:
            raise WorkerError(
                "INSAR_UNWRAP_NO_COMMON_REGION",
                (
                    f"MintPy correct_unwrap_error ({method}) 执行后未生成 `{expected_ds}` 数据集，"
                    "通常是公共连通域面积小于 connCompMinArea (默认 2500 像元) 被静默跳过所致；"
                    "建议调小 connCompMinArea、改用 bridging，或关闭解缠误差改正后重试。"
                ),
                {"expected_dataset": expected_ds, "unwrap_error_method": method},
            )
    return expected_ds


def read_cfg_value(cfg_path: Path, target_key: str) -> str | None:
    if not cfg_path.is_file():
        return None
    try:
        for raw_line in cfg_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw_line.split("#", 1)[0].strip()
            if not line or "=" not in line:
                continue
            key, val = line.split("=", 1)
            if key.strip() == target_key:
                return val.strip()
    except Exception:
        return None
    return None


def parse_reference_lalo(raw: str | None) -> tuple[float, float] | None:
    if raw is None:
        return None
    text = str(raw).strip()
    if not text or text.lower() in ("auto", "no", "none"):
        return None
    parts = [p for p in re.split(r"[\s,]+", text) if p]
    if len(parts) != 2:
        raise WorkerError(
            "INVALID_REF_LALO",
            f"手动参考点格式无效 `{text}`，请使用 `lat,lon`（例如 `19.43,-99.13`）或填写 `auto`。",
        )
    try:
        lat = float(parts[0])
        lon = float(parts[1])
    except ValueError as exc:
        raise WorkerError(
            "INVALID_REF_LALO",
            f"手动参考点坐标不是有效数字 `{text}`，请使用 `lat,lon` 或 `auto`。",
        ) from exc
    if not (math.isfinite(lat) and math.isfinite(lon)):
        raise WorkerError(
            "INVALID_REF_LALO",
            f"手动参考点坐标必须是有限数值 `{text}`。",
        )
    if abs(lat) > 90.0 or abs(lon) > 180.0:
        raise WorkerError(
            "INVALID_REF_LALO",
            f"手动参考点 WGS84 经纬度越界 `{text}`（纬度需在 [-90, 90]，经度需在 [-180, 180]）。",
        )
    return lat, lon


def is_projected_crs_attrs(attrs: dict[str, Any]) -> bool:
    epsg = attrs.get("EPSG")
    if epsg is not None:
        try:
            code = int(str(epsg).strip())
            return code != 4326
        except (TypeError, ValueError):
            pass
    utm_zone = attrs.get("UTM_ZONE")
    if utm_zone is not None and str(utm_zone).strip():
        return True
    return False


def read_stack_grid_attrs(mintpy_dir: Path) -> tuple[dict[str, Any], int | None, int | None] | None:
    import h5py

    candidates = [
        mintpy_dir / "inputs" / "ifgramStack.h5",
        locate_geometry_file(mintpy_dir),
    ]
    for path in candidates:
        if path is None or not path.is_file():
            continue
        with h5py.File(path, "r") as f_h5:
            attrs = read_h5_attrs(f_h5)
            if not all(k in attrs for k in ("X_FIRST", "Y_FIRST", "X_STEP", "Y_STEP")):
                continue
            length: int | None = None
            width: int | None = None
            try:
                if "LENGTH" in attrs and "WIDTH" in attrs:
                    length = int(float(attrs["LENGTH"]))
                    width = int(float(attrs["WIDTH"]))
                elif "unwrapPhase" in f_h5 and len(f_h5["unwrapPhase"].shape) == 3:
                    _, length, width = (int(v) for v in f_h5["unwrapPhase"].shape)
            except (TypeError, ValueError):
                length = None
                width = None
            return attrs, length, width
    return None


def maybe_prepare_reference_point_cfg(mintpy_dir: Path, cfg_path: Path) -> tuple[Path, Path | None]:
    """Convert manual WGS84 reference_lalo into projected pixel yx before MintPy reference_point.

    Keeps the user's original smallbaselineApp.cfg intact (with WGS84 reference_lalo for
    portability and cache fingerprinting) while feeding an ephemeral runtime config with
    `mintpy.reference.yx` when the stack uses a projected CRS such as UTM.
    """
    raw_yx = read_cfg_value(cfg_path, "mintpy.reference.yx")
    if raw_yx and raw_yx.strip().lower() not in ("auto", "no", "none"):
        return cfg_path, None

    raw_lalo = read_cfg_value(cfg_path, "mintpy.reference.lalo")
    parsed = parse_reference_lalo(raw_lalo)
    if parsed is None:
        return cfg_path, None
    lat, lon = parsed

    grid_info = read_stack_grid_attrs(mintpy_dir)
    if grid_info is None:
        return cfg_path, None
    attrs, length, width = grid_info
    if not is_projected_crs_attrs(attrs):
        return cfg_path, None

    row, col, x_map, y_map = lalo_to_row_col(lat, lon, attrs)
    if length is not None and width is not None:
        if row < 0 or row >= length or col < 0 or col >= width:
            raise WorkerError(
                "REF_POINT_OUT_OF_BOUNDS",
                (
                    f"手动参考点 ({lat:.4f}, {lon:.4f}) 换算为投影像元 "
                    f"(row={row}, col={col}) 超出干涉栈范围 ({length}x{width})。"
                ),
                {"lat": lat, "lon": lon, "row": row, "col": col, "length": length, "width": width},
            )

    epsg_label = str(attrs.get("EPSG") or attrs.get("UTM_ZONE") or "projected")
    raw_lines = cfg_path.read_text(encoding="utf-8", errors="replace").splitlines()
    out_lines: list[str] = []
    replaced_lalo = False
    replaced_yx = False
    for line in raw_lines:
        stripped = line.split("#", 1)[0].strip()
        if "=" in stripped:
            key = stripped.split("=", 1)[0].strip()
            if key == "mintpy.reference.lalo":
                out_lines.append("mintpy.reference.lalo         = no")
                replaced_lalo = True
                continue
            if key == "mintpy.reference.yx":
                out_lines.append(f"mintpy.reference.yx           = {row},{col}")
                replaced_yx = True
                continue
        out_lines.append(line)
    if not replaced_lalo:
        out_lines.append("mintpy.reference.lalo         = no")
    if not replaced_yx:
        out_lines.append(f"mintpy.reference.yx           = {row},{col}")

    tmp_cfg = mintpy_dir / ".eostage" / f"reference_point_resolved.{os.getpid()}.cfg"
    tmp_cfg.parent.mkdir(parents=True, exist_ok=True)
    tmp_cfg.write_text("\n".join(out_lines) + "\n", encoding="utf-8")
    print(
        (
            f"[EOStage] Converted WGS84 reference_lalo ({lat:.4f}, {lon:.4f}) "
            f"-> CRS {epsg_label} ({x_map:.1f}m, {y_map:.1f}m) -> pixel yx ({row}, {col})"
        ),
        flush=True,
    )
    return tmp_cfg, tmp_cfg


def _reref_timeseries_h5_in_place(ts_path: Path, ref_y: int, ref_x: int) -> bool:
    """Shift a MintPy timeseries HDF5 in place to reference pixel `(ref_y, ref_x)`.

    Processes one `(H, W)` epoch plane at a time (`O(H*W)` peak memory) and
    updates `REF_LAT`/`REF_LON` using CRS-aware `row_col_to_lalo`.
    """
    import h5py
    import numpy as np

    try:
        with h5py.File(ts_path, "r+") as ft:
            if "timeseries" not in ft:
                return False
            ds = ft["timeseries"]
            if ds.ndim != 3:
                return False
            n_epochs, n_rows, n_cols = ds.shape
            if not (0 <= ref_y < n_rows and 0 <= ref_x < n_cols):
                return False
            ref_vec = np.asarray(ds[:, ref_y, ref_x], dtype=np.float32)
            if ref_vec.shape != (n_epochs,) or not np.all(np.isfinite(ref_vec)):
                return False
            for t in range(n_epochs):
                plane = np.asarray(ds[t, :, :], dtype=np.float32)
                plane -= ref_vec[t]
                ds[t, :, :] = plane
            ft.attrs["REF_Y"] = int(ref_y)
            ft.attrs["REF_X"] = int(ref_x)
            attrs = read_h5_attrs(ft)
            if all(k in attrs for k in ("Y_FIRST", "Y_STEP", "X_FIRST", "X_STEP")):
                try:
                    ref_lat, ref_lon = row_col_to_lalo(ref_y, ref_x, attrs)
                except (TypeError, ValueError, KeyError) as exc:
                    print(
                        f"[EOStage] WARNING: Failed to compute WGS84 REF_LAT/REF_LON for {ts_path.name}: {exc}",
                        flush=True,
                    )
                else:
                    if math.isfinite(ref_lat) and math.isfinite(ref_lon):
                        ft.attrs["REF_LAT"] = float(ref_lat)
                        ft.attrs["REF_LON"] = float(ref_lon)
    except Exception as exc:
        if isinstance(exc, RuntimeError) and str(exc).startswith("MINTPY_REFERENCE_REPAIR_FAILED:"):
            raise
        raise RuntimeError(f"MINTPY_REFERENCE_REPAIR_FAILED: {exc}") from exc
    return True


def _read_ref_yx(path: Path) -> tuple[int, int] | None:
    import h5py

    if not path.is_file():
        return None
    with h5py.File(path, "r") as fh:
        raw_ry = fh.attrs.get("REF_Y")
        raw_rx = fh.attrs.get("REF_X")
    if raw_ry is None or raw_rx is None:
        return None
    try:
        return int(raw_ry), int(raw_rx)
    except (TypeError, ValueError):
        return None


def ensure_finite_height_reference_point(
    mintpy_dir: Path,
    cfg_path: Path,
    run_ref_step: Any | None = None,
) -> dict[str, Any] | None:
    """Guard MintPy auto-selected reference pixel against NaN DEM height.

    1. Requires finite `height` INTERSECTED with verified nonzero finite
       `unwrapPhase` coverage across kept (`dropIfgram == True`) interferograms.
       Mask files (`maskConnComp.h5` / `maskTempCoh.h5`) only refine verified
       phase coverage and never substitute for missing or all-dropped planes.
    2. Scans `ifgramStack.h5` planes with bounded `O(H*W)` memory and ranks
       candidates by `temporalCoherence.h5`, then `avgSpatialCoh.h5`, then mean
       kept `ifgramStack.h5` `coherence`.
    3. Synchronizes warm-cached downstream timeseries HDF5 files
       (`timeseries.h5`, `.eostage/no_timeseries_source.h5`, `timeseries_*.h5`)
       in place without deleting `no_timeseries_source.h5`.
    4. Fails closed with `RuntimeError("MINTPY_REFERENCE_REPAIR_FAILED: ...")`
       whenever any read, discovery, repair, or in-place sync fails.
    """
    try:
        return _ensure_finite_height_reference_point_impl(
            mintpy_dir, cfg_path, run_ref_step=run_ref_step
        )
    except Exception as exc:
        if isinstance(exc, RuntimeError) and str(exc).startswith("MINTPY_REFERENCE_REPAIR_FAILED:"):
            raise
        raise RuntimeError(f"MINTPY_REFERENCE_REPAIR_FAILED: {exc}") from exc


def _ensure_finite_height_reference_point_impl(
    mintpy_dir: Path,
    cfg_path: Path,
    run_ref_step: Any | None = None,
) -> dict[str, Any] | None:
    raw_yx = read_cfg_value(cfg_path, "mintpy.reference.yx")
    if raw_yx and raw_yx.strip().lower() not in ("auto", "no", "none"):
        return None
    if parse_reference_lalo(read_cfg_value(cfg_path, "mintpy.reference.lalo")) is not None:
        return None

    geom_path = locate_geometry_file(mintpy_dir)
    ifg_path = mintpy_dir / "inputs" / "ifgramStack.h5"
    if geom_path is None or not ifg_path.is_file():
        return None

    import h5py
    import numpy as np

    ifg_ref = _read_ref_yx(ifg_path)
    if ifg_ref is None:
        return None
    ref_y, ref_x = ifg_ref

    with h5py.File(geom_path, "r") as fg:
        if "height" not in fg:
            return None
        height = np.asarray(fg["height"][:], dtype=np.float64)
    if height.ndim != 2:
        return None
    n_rows, n_cols = height.shape

    def _has_finite_height(ry: int, rx: int) -> bool:
        return 0 <= ry < n_rows and 0 <= rx < n_cols and bool(np.isfinite(height[ry, rx]))

    no_source_path = mintpy_dir / NO_BASELINE_SOURCE
    ts_candidates = [
        mintpy_dir / "timeseries.h5",
        no_source_path,
        *(mintpy_dir / name for name in TROPO_TIMESERIES_FILES.values()),
    ]
    ifg_needs_repair = not _has_finite_height(ref_y, ref_x)

    def _ts_out_of_sync(target_y: int, target_x: int) -> list[Path]:
        stale: list[Path] = []
        for p in ts_candidates:
            if not p.is_file():
                continue
            r = _read_ref_yx(p)
            if r is None or not _has_finite_height(r[0], r[1]) or r != (target_y, target_x):
                stale.append(p)
        return stale

    if not ifg_needs_repair and not _ts_out_of_sync(ref_y, ref_x):
        return None

    target_y, target_x = ref_y, ref_x
    repaired_ifg = False
    if ifg_needs_repair:
        valid = np.isfinite(height)
        has_verified_phase_coverage = False
        kept_indices: Any | None = None
        with h5py.File(ifg_path, "r") as fi:
            drop_raw: Any | None = None
            if "dropIfgram" in fi:
                drop_raw = np.asarray(fi["dropIfgram"][:], dtype=bool)
                if drop_raw.ndim != 1:
                    raise RuntimeError(
                        "MINTPY_REFERENCE_REPAIR_FAILED: dropIfgram dataset must be 1D."
                    )
                kept_indices = np.flatnonzero(drop_raw)
            if "unwrapPhase" in fi:
                unw_ds = fi["unwrapPhase"]
                if unw_ds.ndim == 3 and unw_ds.shape[1:] == height.shape:
                    n_ifg = unw_ds.shape[0]
                    if kept_indices is None:
                        kept_indices = np.arange(n_ifg, dtype=np.int64)
                    elif drop_raw is not None and drop_raw.shape[0] != n_ifg:
                        raise RuntimeError(
                            "MINTPY_REFERENCE_REPAIR_FAILED: dropIfgram length does not match unwrapPhase."
                        )
                    if kept_indices.size > 0:
                        phase_ok = np.ones(height.shape, dtype=bool)
                        for idx in kept_indices:
                            plane = np.asarray(unw_ds[int(idx), :, :], dtype=np.float64)
                            phase_ok &= np.isfinite(plane) & (plane != 0.0)
                        valid &= phase_ok
                        has_verified_phase_coverage = True

        for mask_file in (mintpy_dir / "maskConnComp.h5", mintpy_dir / "maskTempCoh.h5"):
            if mask_file.is_file():
                with h5py.File(mask_file, "r") as fm:
                    if "mask" in fm:
                        m = np.asarray(fm["mask"][:], dtype=bool)
                        if m.shape == height.shape:
                            valid &= m

        if not has_verified_phase_coverage or not np.any(valid):
            msg = (
                "No valid finite-height InSAR reference candidate with verified kept unwrapPhase coverage."
            )
            print(f"[EOStage] ERROR: {msg}", flush=True)
            raise RuntimeError(f"MINTPY_REFERENCE_REPAIR_FAILED: {msg}")

        score: Any | None = None
        tcoh_path = mintpy_dir / "temporalCoherence.h5"
        if tcoh_path.is_file():
            with h5py.File(tcoh_path, "r") as ft:
                if "temporalCoherence" in ft:
                    tcoh = np.asarray(ft["temporalCoherence"][:], dtype=np.float64)
                    if tcoh.shape == height.shape:
                        score = np.where(valid & np.isfinite(tcoh), tcoh, -np.inf)

        if score is None:
            avg_coh_path = mintpy_dir / "avgSpatialCoh.h5"
            if avg_coh_path.is_file():
                with h5py.File(avg_coh_path, "r") as fa:
                    if "coherence" in fa:
                        acoh = np.asarray(fa["coherence"][:], dtype=np.float64)
                        if acoh.shape == height.shape:
                            score = np.where(valid & np.isfinite(acoh), acoh, -np.inf)

        if score is None and kept_indices is not None and kept_indices.size > 0:
            with h5py.File(ifg_path, "r") as fi:
                if "coherence" in fi:
                    coh_ds = fi["coherence"]
                    if coh_ds.ndim == 3 and coh_ds.shape[1:] == height.shape:
                        coh_sum = np.zeros(height.shape, dtype=np.float32)
                        coh_cnt = np.zeros(height.shape, dtype=np.int32)
                        for idx in kept_indices:
                            k = int(idx)
                            if k >= coh_ds.shape[0]:
                                continue
                            plane = np.asarray(coh_ds[k, :, :], dtype=np.float32)
                            fin = np.isfinite(plane)
                            coh_sum[fin] += plane[fin]
                            coh_cnt[fin] += 1
                        mean_coh = np.full(height.shape, np.nan, dtype=np.float32)
                        np.divide(coh_sum, coh_cnt, out=mean_coh, where=coh_cnt > 0)
                        score = np.where(valid & np.isfinite(mean_coh), mean_coh, -np.inf)

        if score is None:
            score = np.where(valid, 1.0, -np.inf)

        best_flat = int(np.argmax(score))
        if not np.isfinite(score.ravel()[best_flat]):
            msg = "All finite-height InSAR candidates have non-finite coherence."
            print(f"[EOStage] ERROR: {msg}", flush=True)
            raise RuntimeError(f"MINTPY_REFERENCE_REPAIR_FAILED: {msg}")
        target_y, target_x = divmod(best_flat, n_cols)

        raw_lines = cfg_path.read_text(encoding="utf-8", errors="replace").splitlines()
        out_lines: list[str] = []
        replaced_lalo = False
        replaced_yx = False
        for line in raw_lines:
            stripped = line.split("#", 1)[0].strip()
            if "=" in stripped:
                key = stripped.split("=", 1)[0].strip()
                if key == "mintpy.reference.lalo":
                    out_lines.append("mintpy.reference.lalo         = no")
                    replaced_lalo = True
                    continue
                if key == "mintpy.reference.yx":
                    out_lines.append(f"mintpy.reference.yx           = {target_y},{target_x}")
                    replaced_yx = True
                    continue
            out_lines.append(line)
        if not replaced_lalo:
            out_lines.append("mintpy.reference.lalo         = no")
        if not replaced_yx:
            out_lines.append(f"mintpy.reference.yx           = {target_y},{target_x}")

        tmp_cfg = mintpy_dir / ".eostage" / f"reference_point_finite_hgt.{os.getpid()}.cfg"
        tmp_cfg.parent.mkdir(parents=True, exist_ok=True)
        tmp_cfg.write_text("\n".join(out_lines) + "\n", encoding="utf-8")
        try:
            if run_ref_step is not None:
                run_ref_step(tmp_cfg)
            else:
                configure_dask_worker_environment()
                enforce_mintpy_numpy_compatibility(require_mintpy=True)

                from mintpy.cli import smallbaselineApp

                smallbaselineApp.main([str(tmp_cfg), "--dostep", "reference_point"])
        except Exception as exc:
            if isinstance(exc, RuntimeError) and str(exc).startswith("MINTPY_REFERENCE_REPAIR_FAILED:"):
                raise
            raise RuntimeError(f"MINTPY_REFERENCE_REPAIR_FAILED: {exc}") from exc
        finally:
            if tmp_cfg.is_file():
                try:
                    tmp_cfg.unlink()
                except OSError:
                    pass
        repaired_ifg = True
        print(
            (
                f"[EOStage] Re-selected finite-height reference pixel "
                f"({ref_y}, {ref_x}) [height=NaN] -> ({target_y}, {target_x}) "
                f"[height={float(height[target_y, target_x]):.1f}m]"
            ),
            flush=True,
        )

    synced_ts: list[str] = []
    no_source_synced = False
    for ts_path in _ts_out_of_sync(target_y, target_x):
        try:
            synced_ok = _reref_timeseries_h5_in_place(ts_path, target_y, target_x)
        except Exception as exc:
            if isinstance(exc, RuntimeError) and str(exc).startswith("MINTPY_REFERENCE_REPAIR_FAILED:"):
                raise
            raise RuntimeError(f"MINTPY_REFERENCE_REPAIR_FAILED: {exc}") from exc
        if not synced_ok:
            raise RuntimeError(
                f"MINTPY_REFERENCE_REPAIR_FAILED: failed to re-reference {ts_path.name} "
                f"to ({target_y}, {target_x})."
            )
        synced_ts.append(ts_path.name)
        if ts_path == no_source_path:
            no_source_synced = True
        print(
            f"[EOStage] Synchronized {ts_path.name} reference pixel -> ({target_y}, {target_x})",
            flush=True,
        )

    if not repaired_ifg and not synced_ts:
        return None
    return {
        "old_ref_yx": [ref_y, ref_x],
        "new_ref_yx": [int(target_y), int(target_x)],
        "height_m": float(height[target_y, target_x]),
        "synced_timeseries": synced_ts,
        "no_source_synced": no_source_synced,
    }


def mode_run_stage(cfg: dict[str, Any]) -> dict[str, Any]:
    try:
        prev_cwd: str | None = os.getcwd()
    except OSError:
        prev_cwd = None
    try:
        return _mode_run_stage_impl(cfg)
    finally:
        if prev_cwd is not None:
            try:
                os.chdir(prev_cwd)
            except OSError:
                pass


def _mode_run_stage_impl(cfg: dict[str, Any]) -> dict[str, Any]:
    import shutil

    mintpy_dir = Path(cfg["mintpy_dir"])
    cfg_path = Path(cfg["cfg_path"])
    step = str(cfg["step"])
    mintpy_dir.mkdir(parents=True, exist_ok=True)
    os.chdir(mintpy_dir)

    # Defensive ExFAT cleanup: drop AppleDouble `._*` sidecars only from
    # host-managed MintPy subdirectories before any MintPy glob. Never walk
    # the entire workspace_root (it may contain unrelated user directories).
    if mintpy_dir.name == "mintpy":
        workspace_root = mintpy_dir.parent
        if workspace_root != mintpy_dir and not workspace_root.is_symlink():
            for subdir_name in ("interferograms", "aligned", "GACOS", "nisar_gunw_adapted"):
                managed_dir = workspace_root / subdir_name
                if not managed_dir.is_symlink() and managed_dir.is_dir():
                    remove_appledouble_sidecars(managed_dir)
    remove_appledouble_sidecars(mintpy_dir)

    if step == "load_data" and cfg.get("source_kind") == "nisar_gunw" and cfg.get("nisar_adapted_dir"):
        nisar_res = build_mintpy_inputs_from_nisar_adapted(
            mintpy_dir, Path(str(cfg["nisar_adapted_dir"]))
        )
        return {
            "ok": True,
            "step": step,
            "status": "completed",
            "timeseries_base_sha256": None,
            **nisar_res,
        }
    if step == "load_data" and cfg.get("source_kind") == "nisar_gslc" and cfg.get("nisar_gslc_dir"):
        gslc_input_dir = Path(str(cfg["nisar_gslc_dir"]))
        remove_appledouble_sidecars(gslc_input_dir)
        nisar_res = build_mintpy_inputs_from_nisar_gslc(mintpy_dir, gslc_input_dir)
        return {
            "ok": True,
            "step": step,
            "status": "completed",
            "timeseries_base_sha256": None,
            **nisar_res,
        }

    configure_dask_worker_environment()
    enforce_mintpy_numpy_compatibility(require_mintpy=True)

    from mintpy.cli import smallbaselineApp

    base_sha256: str | None = None
    if step == "correct_SET":
        set_enabled = (
            bool(cfg.get("solid_earth_tides"))
            if cfg.get("solid_earth_tides") is not None
            else read_solid_earth_tides_from_cfg(cfg_path)
        )
        if not set_enabled:
            return {
                "ok": True,
                "step": step,
                "status": "skipped_disabled",
                "solid_earth_tides": False,
                "timeseries_base_sha256": None,
            }
        ensure_finite_height_reference_point(mintpy_dir, cfg_path)
        no_source = mintpy_dir / NO_BASELINE_SOURCE
        ts_path = mintpy_dir / "timeseries.h5"
        if not no_source.is_file() and not ts_path.is_file():
            raise WorkerError(
                "MINTPY_OUTPUT_MISSING",
                "correct_SET 执行前缺少未改正基底 timeseries.h5 / no_timeseries_source.h5",
            )
        if not ts_path.is_file() and no_source.is_file():
            tmp_ts = mintpy_dir / f".timeseries.h5.{os.getpid()}.tmp"
            shutil.copy2(no_source, tmp_ts)
            os.replace(tmp_ts, ts_path)
            _stamp_h5_tropo(ts_path, "no")
        smallbaselineApp.main([str(cfg_path), "--dostep", "correct_SET"])
        set_ts = mintpy_dir / "timeseries_SET.h5"
        if not set_ts.is_file():
            raise WorkerError(
                "MINTPY_OUTPUT_MISSING",
                "correct_SET 执行完毕但未生成 timeseries_SET.h5",
            )
        _stamp_h5_tropo(set_ts, "no")
        return {
            "ok": True,
            "step": step,
            "status": "completed",
            "solid_earth_tides": True,
            "timeseries_base_sha256": None,
        }

    if step == "correct_troposphere":
        tropo_method = str(
            cfg.get("tropo_method") or read_tropo_method_from_cfg(cfg_path)
        ).strip().lower() or "no"
        set_enabled = (
            bool(cfg.get("solid_earth_tides"))
            if cfg.get("solid_earth_tides") is not None
            else read_solid_earth_tides_from_cfg(cfg_path)
        )
        ensure_finite_height_reference_point(mintpy_dir, cfg_path)
        no_source = mintpy_dir / NO_BASELINE_SOURCE
        ts_path = mintpy_dir / "timeseries.h5"
        set_ts_path = mintpy_dir / "timeseries_SET.h5"
        if set_enabled:
            if not set_ts_path.is_file():
                raise WorkerError(
                    "MINTPY_OUTPUT_MISSING",
                    "已开启 solidEarthTides 但缺少 correct_SET 产物 timeseries_SET.h5",
                )
            source_for_base = set_ts_path
        else:
            if not no_source.is_file() and not ts_path.is_file():
                raise WorkerError(
                    "MINTPY_OUTPUT_MISSING",
                    "correct_troposphere 执行前缺少未改正基底 timeseries.h5 / no_timeseries_source.h5",
                )
            if not ts_path.is_file() and no_source.is_file():
                tmp_ts = mintpy_dir / f".timeseries.h5.{os.getpid()}.tmp"
                shutil.copy2(no_source, tmp_ts)
                os.replace(tmp_ts, ts_path)
                _stamp_h5_tropo(ts_path, "no")
            source_for_base = no_source if no_source.is_file() else ts_path
        corrected_path: Path | None = None
        if tropo_method != "no":
            if tropo_method == "pyaps":
                _check_pyaps_prerequisites(mintpy_dir, cfg_path)
            elif tropo_method == "opera":
                _check_opera_prerequisites(mintpy_dir, cfg_path)
            elif tropo_method == "gacos":
                _check_gacos_prerequisites(mintpy_dir, cfg_path, set_enabled=set_enabled)
            try:
                if tropo_method == "opera":
                    with _patch_opera_earthdata_session():
                        smallbaselineApp.main([str(cfg_path), "--dostep", "correct_troposphere"])
                else:
                    smallbaselineApp.main([str(cfg_path), "--dostep", "correct_troposphere"])
            except Exception as exc:
                if tropo_method == "pyaps" and (
                    isinstance(exc, ZeroDivisionError)
                    or "division by zero" in str(exc).lower()
                ):
                    weather_model = (
                        read_cfg_option(cfg_path, "mintpy.troposphericDelay.weatherModel") or "ERA5"
                    ).upper()
                    if (
                        "progressbar" in traceback.format_exc().lower()
                        or not _find_existing_grib_files(mintpy_dir, cfg_path, weather_model)
                    ):
                        raise WorkerError(
                            "MINTPY_TROPO_STAGE_FAILED",
                            "pyaps (ERA5) 未获取到任何可用的气象 GRIB 文件（可能由于 CDS API 凭据无效、网络受限或请求失败），请检查 ~/.cdsapirc 与网络后重试，或改用 height_correlation / no。",
                            {
                                "troposphere": tropo_method,
                                "reason": "empty_grib_files",
                            },
                        ) from exc
                raise WorkerError(
                    "MINTPY_TROPO_STAGE_FAILED",
                    f"MintPy correct_troposphere ({tropo_method}) 执行失败: {exc}",
                    {"troposphere": tropo_method},
                ) from exc
            file_map = TROPO_SET_TIMESERIES_FILES if set_enabled else TROPO_TIMESERIES_FILES
            corrected_name = file_map.get(tropo_method)
            corrected_path = mintpy_dir / corrected_name if corrected_name else None
            if corrected_path is None or not corrected_path.is_file():
                raise WorkerError(
                    "MINTPY_TROPO_OUTPUT_MISSING",
                    f"MintPy correct_troposphere ({tropo_method}) 执行完毕但未生成预期的改正时间序列文件。",
                    {"troposphere": tropo_method, "expected_file": corrected_name},
                )
            _stamp_h5_tropo(corrected_path, tropo_method)

        base_path = mintpy_dir / "timeseries_base.h5"
        tmp_base = mintpy_dir / f".timeseries_base.h5.{os.getpid()}.tmp"
        shutil.copy2(corrected_path or source_for_base, tmp_base)
        os.replace(tmp_base, base_path)
        _stamp_h5_tropo(base_path, tropo_method)
        (mintpy_dir / PIPELINE_TROPO_MARKER).write_text(tropo_method, encoding="utf-8")
        base_sha256 = sha256_file(base_path)
        return {
            "ok": True,
            "step": step,
            "status": "skipped_disabled" if tropo_method == "no" else "completed",
            "tropo_method": tropo_method,
            "solid_earth_tides": set_enabled,
            "timeseries_base_sha256": base_sha256,
        }

    effective_cfg = cfg_path
    temp_cfg: Path | None = None
    pre_inversion_closure_qc: dict[str, Any] | None = None
    if step == "invert_network":
        pre_inversion_closure_qc = run_pre_inversion_phase_closure_qc(
            mintpy_dir,
            fail_on_anomaly=bool(cfg.get("fail_on_phase_closure_anomaly", False)),
            cfg_path=cfg_path,
            unwrap_error_method=cfg.get("unwrap_error_method"),
        )
    if step == "reference_point":
        effective_cfg, temp_cfg = maybe_prepare_reference_point_cfg(mintpy_dir, cfg_path)
    try:
        # Run requested MintPy step inside host-managed directory
        smallbaselineApp.main([str(effective_cfg), "--dostep", step])
    finally:
        if temp_cfg is not None and temp_cfg.is_file():
            try:
                temp_cfg.unlink()
            except OSError:
                pass

    if step == "reference_point":
        ensure_finite_height_reference_point(mintpy_dir, cfg_path)

    if step == "correct_unwrap_error":
        effective_method = cfg.get("unwrap_error_method") or read_unwrap_method_from_cfg(cfg_path)
        verify_unwrap_correction_output(mintpy_dir / "inputs" / "ifgramStack.h5", effective_method)

    if step == "invert_network":
        ts_path = mintpy_dir / "timeseries.h5"
        if not ts_path.is_file():
            raise WorkerError(
                "MINTPY_OUTPUT_MISSING",
                "invert_network 执行完毕但未生成 timeseries.h5",
            )
        # Preserve the immutable pre-troposphere stack so the decoupled
        # correct_troposphere stage can re-run or revert to `no` without
        # re-executing SBAS inversion.
        _stamp_h5_tropo(ts_path, "no")
        no_source = mintpy_dir / NO_BASELINE_SOURCE
        no_source.parent.mkdir(parents=True, exist_ok=True)
        tmp_no_source = no_source.with_name(f".{no_source.name}.{os.getpid()}.tmp")
        shutil.copy2(ts_path, tmp_no_source)
        os.replace(tmp_no_source, no_source)
        _stamp_h5_tropo(no_source, "no")

    res_payload: dict[str, Any] = {
        "ok": True,
        "step": step,
        "status": "completed",
        "timeseries_base_sha256": base_sha256,
    }
    if pre_inversion_closure_qc is not None:
        res_payload["phase_closure_qc"] = pre_inversion_closure_qc
    return res_payload


PHASE_CLOSURE_COHERENCE_MIN = 0.3
PHASE_CLOSURE_MIN_VALID_PIXELS = 100
PHASE_CLOSURE_WARN_RAD = 0.50
PHASE_CLOSURE_UNWRAPPED_2PI_RATIO_WARN = 0.05
PHASE_CLOSURE_MAX_WORST_TRIPLETS = 16
PHASE_CLOSURE_MAX_CACHE_BYTES = 256 * 1024 * 1024
PHASE_CLOSURE_MAX_SAMPLED_PIXELS = 2_000_000
PHASE_CLOSURE_MAX_STRIP_BYTES = 8 * 1024 * 1024
PHASE_CLOSURE_LRU_MAX_PAIRS = 6
PHASE_CLOSURE_UNWRAP_PRECEDENCE = (
    "unwrapPhase_bridging_phaseClosure",
    "unwrapPhase_phaseClosure",
    "unwrapPhase_bridging",
    "unwrapPhase",
)


def _normalize_phase_grid_spec(grid: dict[str, Any]) -> tuple[int, int, str, tuple[float, ...]]:
    try:
        height = int(grid["height"])
        width = int(grid["width"])
    except (KeyError, TypeError, ValueError) as exc:
        raise WorkerError(
            "PHASE_CLOSURE_INVALID_GRID",
            f"phase closure grid missing valid width/height: {exc}",
        ) from exc
    if height <= 0 or width <= 0:
        raise WorkerError(
            "PHASE_CLOSURE_INVALID_GRID",
            f"phase closure grid dimensions must be positive, got ({height}, {width})",
        )
    crs = str(grid.get("crs") or "").strip().upper()
    if not crs:
        raise WorkerError(
            "PHASE_CLOSURE_INVALID_GRID",
            "phase closure grid CRS must be explicitly specified",
        )
    gt_raw = grid.get("geotransform")
    if not isinstance(gt_raw, (list, tuple)) or len(gt_raw) != 6:
        raise WorkerError(
            "PHASE_CLOSURE_INVALID_GRID",
            "phase closure geotransform must be a 6-element sequence",
        )
    gt = tuple(float(v) for v in gt_raw)
    if not all(math.isfinite(v) for v in gt) or abs(gt[1]) <= 0.0 or abs(gt[5]) <= 0.0:
        raise WorkerError(
            "PHASE_CLOSURE_INVALID_GRID",
            "phase closure geotransform must have finite non-zero pixel spacing",
        )
    return height, width, crs, gt


def _phase_grids_match(
    ref_grid: tuple[int, int, str, tuple[float, ...]],
    cand_grid: tuple[int, int, str, tuple[float, ...]],
) -> bool:
    if ref_grid[0] != cand_grid[0] or ref_grid[1] != cand_grid[1] or ref_grid[2] != cand_grid[2]:
        return False
    for idx, (a, b) in enumerate(zip(ref_grid[3], cand_grid[3])):
        tol = 1e-12 if idx in (1, 5) else 1e-9
        if abs(a - b) > tol:
            return False
    return True


def compute_wrapped_phase_triplet_closure_arrays(
    pairs: list[dict[str, Any]],
    *,
    coherence_threshold: float = PHASE_CLOSURE_COHERENCE_MIN,
    min_valid_pixels: int = PHASE_CLOSURE_MIN_VALID_PIXELS,
    closure_warn_rad: float = PHASE_CLOSURE_WARN_RAD,
    is_unwrapped: bool = False,
    rereference_unwrapped: bool = False,
) -> dict[str, Any]:
    """Compute pixel-level wrapped phase triplet closure C_abc = wrap(phi_ab + phi_bc - phi_ac).

    Strictly enforces matching CRS, affine geotransform, and grid shape across all pairs,
    masks valid pixels with coherence > coherence_threshold (default 0.3), requires
    valid_pixels > min_valid_pixels (default 100), optionally applies deterministic
    per-triplet spatial re-referencing for independently unwrapped pairs, and ranks bad
    pairs by their frequency in high-closure triplets.
    """
    import numpy as np

    if not pairs:
        return {
            "coherence_threshold": float(coherence_threshold),
            "min_valid_pixels": int(min_valid_pixels),
            "closure_threshold_rad": float(closure_warn_rad),
            "triplets_found": 0,
            "triplets_evaluated": 0,
            "triplets_skipped_low_pixels": 0,
            "phase_closure_median_rad": None,
            "max_triplet_closure_median_rad": None,
            "phase_closure_valid_pixels": 0,
            "unwrapped_2pi_anomaly_triplets": 0,
            "exceeds_threshold": False,
            "worst_triplets": [],
            "bad_pair_rankings": [],
        }

    ref_grid = _normalize_phase_grid_spec(pairs[0]["grid"])
    ref_h, ref_w, ref_crs, _ = ref_grid
    edge_map: dict[tuple[str, str], tuple[int, float]] = {}
    epoch_set: set[str] = set()
    normalized_arrays: list[tuple[str, Any, Any, bool, bool]] = []

    for idx, p in enumerate(pairs):
        pair_id = str(p.get("pair_id") or f"pair_{idx}")
        cand_grid = _normalize_phase_grid_spec(p["grid"])
        if not _phase_grids_match(ref_grid, cand_grid):
            raise WorkerError(
                "PHASE_CLOSURE_GRID_MISMATCH",
                f"Pair '{pair_id}' grid/CRS/transform mismatch (expected {ref_h}x{ref_w} {ref_crs}, got {cand_grid[0]}x{cand_grid[1]} {cand_grid[2]}).",
            )
        phase_arr = np.asarray(p["phase"], dtype=np.float64)
        raw_coh = np.asarray(p["coherence"])
        coh_arr = raw_coh if raw_coh.dtype == np.float32 else np.asarray(raw_coh, dtype=np.float64)
        if phase_arr.shape != (ref_h, ref_w) or coh_arr.shape != (ref_h, ref_w):
            raise WorkerError(
                "PHASE_CLOSURE_SHAPE_MISMATCH",
                f"Pair '{pair_id}' array shape mismatch: phase={phase_arr.shape}, coherence={coh_arr.shape}, expected={(ref_h, ref_w)}.",
            )
        d1 = str(p.get("reference_date") or "").strip()
        d2 = str(p.get("secondary_date") or "").strip()
        if not d1 or not d2 or d1 == d2:
            raise WorkerError(
                "PHASE_CLOSURE_INVALID_PAIR",
                f"Pair '{pair_id}' must connect two distinct epochs.",
            )
        if d1 < d2:
            key = (d1, d2)
            sign = 1.0
        else:
            key = (d2, d1)
            sign = -1.0
        if key in edge_map:
            raise WorkerError(
                "PHASE_CLOSURE_DUPLICATE_EDGE",
                f"Duplicate interferogram edge {key} in phase closure stack.",
            )
        edge_map[key] = (idx, sign)
        epoch_set.add(key[0])
        epoch_set.add(key[1])
        pair_unwrapped = bool(p.get("is_unwrapped", is_unwrapped))
        globally_ref = bool(p.get("globally_referenced", False))
        normalized_arrays.append((pair_id, phase_arr, coh_arr, pair_unwrapped, globally_ref))

    epochs = sorted(epoch_set)
    triplets_found = 0
    triplets_skipped_low_pixels = 0
    max_skipped_valid_pixels = 0
    unwrapped_2pi_anomaly_triplets = 0
    evaluated: list[dict[str, Any]] = []
    pair_total_triplets: dict[str, int] = {}
    pair_high_triplets: dict[str, tuple[int, float]] = {}
    two_pi = 2.0 * math.pi

    for i in range(len(epochs)):
        for j in range(i + 1, len(epochs)):
            ab_entry = edge_map.get((epochs[i], epochs[j]))
            if ab_entry is None:
                continue
            idx_ab, sign_ab = ab_entry
            pid_ab, ph_ab, coh_ab, unw_ab, gref_ab = normalized_arrays[idx_ab]
            for k in range(j + 1, len(epochs)):
                bc_entry = edge_map.get((epochs[j], epochs[k]))
                ac_entry = edge_map.get((epochs[i], epochs[k]))
                if bc_entry is None or ac_entry is None:
                    continue
                idx_bc, sign_bc = bc_entry
                idx_ac, sign_ac = ac_entry
                pid_bc, ph_bc, coh_bc, unw_bc, gref_bc = normalized_arrays[idx_bc]
                pid_ac, ph_ac, coh_ac, unw_ac, gref_ac = normalized_arrays[idx_ac]

                triplets_found += 1
                coh_thr_ab = np.float32(coherence_threshold) if coh_ab.dtype == np.float32 else coherence_threshold
                coh_thr_bc = np.float32(coherence_threshold) if coh_bc.dtype == np.float32 else coherence_threshold
                coh_thr_ac = np.float32(coherence_threshold) if coh_ac.dtype == np.float32 else coherence_threshold
                valid_mask = (
                    np.isfinite(ph_ab)
                    & np.isfinite(ph_bc)
                    & np.isfinite(ph_ac)
                    & np.isfinite(coh_ab)
                    & np.isfinite(coh_bc)
                    & np.isfinite(coh_ac)
                    & (coh_ab > coh_thr_ab)
                    & (coh_bc > coh_thr_bc)
                    & (coh_ac > coh_thr_ac)
                )
                valid_pixels = int(np.count_nonzero(valid_mask))
                if valid_pixels <= min_valid_pixels:
                    triplets_skipped_low_pixels += 1
                    max_skipped_valid_pixels = max(max_skipped_valid_pixels, valid_pixels)
                    continue

                ph_ab_v = ph_ab[valid_mask]
                ph_bc_v = ph_bc[valid_mask]
                ph_ac_v = ph_ac[valid_mask]
                all_unwrapped = unw_ab and unw_bc and unw_ac
                need_triplet_reref = all_unwrapped and rereference_unwrapped and not (
                    gref_ab and gref_bc and gref_ac
                )
                if need_triplet_reref:
                    min_coh = np.minimum(
                        np.minimum(coh_ab[valid_mask], coh_bc[valid_mask]),
                        coh_ac[valid_mask],
                    )
                    ref_pos = int(np.argmax(min_coh))
                    ph_ab_v = ph_ab_v - ph_ab_v[ref_pos]
                    ph_bc_v = ph_bc_v - ph_bc_v[ref_pos]
                    ph_ac_v = ph_ac_v - ph_ac_v[ref_pos]

                raw_diff = sign_ab * ph_ab_v + sign_bc * ph_bc_v - sign_ac * ph_ac_v
                wrapped = np.arctan2(np.sin(raw_diff), np.cos(raw_diff))
                abs_wrapped = np.abs(wrapped)
                median_abs_closure = float(np.median(abs_wrapped))
                rms_closure = float(np.sqrt(np.mean(wrapped * wrapped)))

                all_unwrapped = unw_ab and unw_bc and unw_ac
                unw_median: float | None = None
                unw_2pi_ratio: float | None = None
                has_2pi_anomaly = False
                if all_unwrapped:
                    unw_median = float(np.median(np.abs(raw_diff)))
                    cycles = np.abs(np.rint((raw_diff - wrapped) / two_pi))
                    unw_2pi_ratio = float(np.count_nonzero(cycles >= 1.0)) / float(valid_pixels)
                    has_2pi_anomaly = unw_2pi_ratio > PHASE_CLOSURE_UNWRAPPED_2PI_RATIO_WARN
                    if has_2pi_anomaly:
                        unwrapped_2pi_anomaly_triplets += 1

                exceeds = (median_abs_closure > closure_warn_rad) or has_2pi_anomaly
                triplet_pairs = [pid_ab, pid_bc, pid_ac]
                eff_severity = (
                    max(median_abs_closure, unw_median)
                    if (has_2pi_anomaly and unw_median is not None)
                    else median_abs_closure
                )
                for pid in triplet_pairs:
                    pair_total_triplets[pid] = pair_total_triplets.get(pid, 0) + 1
                    if exceeds:
                        prev_cnt, prev_max = pair_high_triplets.get(pid, (0, 0.0))
                        pair_high_triplets[pid] = (prev_cnt + 1, max(prev_max, eff_severity))

                summary: dict[str, Any] = {
                    "epochs": [epochs[i], epochs[j], epochs[k]],
                    "pairs": triplet_pairs,
                    "median_abs_closure_rad": round(median_abs_closure, 6),
                    "rms_closure_rad": round(rms_closure, 6),
                    "valid_pixels": valid_pixels,
                    "exceeds_threshold": exceeds,
                }
                if unw_median is not None and unw_2pi_ratio is not None:
                    summary["unwrapped_closure_median_rad"] = round(unw_median, 6)
                    summary["unwrapped_2pi_error_ratio"] = round(unw_2pi_ratio, 6)
                evaluated.append(summary)

    triplets_evaluated = len(evaluated)
    phase_closure_median = (
        round(float(np.median([t["median_abs_closure_rad"] for t in evaluated])), 6)
        if evaluated
        else None
    )
    max_triplet_median = (
        round(max(t["median_abs_closure_rad"] for t in evaluated), 6) if evaluated else None
    )

    evaluated.sort(
        key=lambda t: (
            not t["exceeds_threshold"],
            -t["median_abs_closure_rad"],
            -float(t.get("unwrapped_2pi_error_ratio") or 0.0),
            t["epochs"],
        )
    )
    exceeds_any = any(t["exceeds_threshold"] for t in evaluated)
    reported_valid_pixels = (
        int(evaluated[0]["valid_pixels"]) if evaluated else int(max_skipped_valid_pixels)
    )
    worst_triplets = evaluated[:PHASE_CLOSURE_MAX_WORST_TRIPLETS]

    bad_pair_rankings: list[dict[str, Any]] = []
    for pid, (high_cnt, max_rad) in pair_high_triplets.items():
        total_cnt = max(1, pair_total_triplets.get(pid, high_cnt))
        bad_pair_rankings.append(
            {
                "pair_id": pid,
                "high_closure_triplet_count": high_cnt,
                "total_triplet_count": total_cnt,
                "high_closure_fraction": round(float(high_cnt) / float(total_cnt), 6),
                "max_triplet_closure_rad": round(float(max_rad), 6),
            }
        )
    bad_pair_rankings.sort(
        key=lambda r: (
            -r["high_closure_triplet_count"],
            -r["high_closure_fraction"],
            -r["max_triplet_closure_rad"],
            r["pair_id"],
        )
    )

    return {
        "coherence_threshold": float(coherence_threshold),
        "min_valid_pixels": int(min_valid_pixels),
        "closure_threshold_rad": float(closure_warn_rad),
        "triplets_found": triplets_found,
        "triplets_evaluated": triplets_evaluated,
        "triplets_skipped_low_pixels": triplets_skipped_low_pixels,
        "phase_closure_median_rad": phase_closure_median,
        "max_triplet_closure_median_rad": max_triplet_median,
        "phase_closure_valid_pixels": reported_valid_pixels,
        "unwrapped_2pi_anomaly_triplets": unwrapped_2pi_anomaly_triplets,
        "exceeds_threshold": exceeds_any,
        "worst_triplets": worst_triplets,
        "bad_pair_rankings": bad_pair_rankings,
    }


def _safe_float_attr(attrs: Any, key: str, default: float) -> float:
    raw = attrs.get(key)
    if raw is None:
        return default
    text = attr_to_str(raw).strip()
    if not text:
        return default
    try:
        val = float(text)
    except ValueError as exc:
        raise WorkerError(
            "PHASE_CLOSURE_INVALID_GRID",
            f"Invalid numeric attribute {key}={text!r} in ifgramStack.h5",
        ) from exc
    if not math.isfinite(val):
        raise WorkerError(
            "PHASE_CLOSURE_INVALID_GRID",
            f"Non-finite attribute {key}={text!r} in ifgramStack.h5",
        )
    return val


def _extract_ifgram_stack_grid_spec(h5: Any, height: int, width: int) -> dict[str, Any]:
    attrs = h5.attrs
    epsg_raw = attrs.get("EPSG")
    utm_raw = attrs.get("UTM_ZONE")
    if epsg_raw is not None:
        epsg_s = attr_to_str(epsg_raw).strip()
        crs = epsg_s if epsg_s.upper().startswith("EPSG:") else f"EPSG:{epsg_s}"
    elif utm_raw is not None:
        utm_s = attr_to_str(utm_raw).strip().upper()
        crs = f"UTM:{utm_s}" if utm_s else "EPSG:4326"
    else:
        crs = "EPSG:4326"
    x_first = _safe_float_attr(attrs, "X_FIRST", 0.0)
    y_first = _safe_float_attr(attrs, "Y_FIRST", 0.0)
    x_step = _safe_float_attr(attrs, "X_STEP", 1.0)
    y_step = _safe_float_attr(attrs, "Y_STEP", -1.0)
    if abs(x_step) <= 0.0:
        x_step = 1.0
    if abs(y_step) <= 0.0:
        y_step = -1.0
    return {
        "height": int(height),
        "width": int(width),
        "crs": crs,
        "geotransform": [x_first, x_step, 0.0, y_first, 0.0, y_step],
    }


def _select_active_unwrap_dataset(
    h5: Any,
    *,
    cfg_path: Path | None = None,
    unwrap_error_method: str | None = None,
) -> str:
    active_method: str | None = None
    if unwrap_error_method is not None and str(unwrap_error_method).strip():
        active_method = str(unwrap_error_method).strip()
    elif cfg_path is not None and cfg_path.is_file():
        active_method = read_unwrap_method_from_cfg(cfg_path)

    if active_method is not None:
        expected_ds = expected_unwrap_dataset_name(active_method)
        if expected_ds is not None:
            if expected_ds in h5:
                return expected_ds
            if "unwrapPhase" in h5:
                return "unwrapPhase"
            raise WorkerError(
                "PHASE_CLOSURE_DATASET_MISSING",
                f"ifgramStack.h5 is missing expected unwrap dataset {expected_ds} (or fallback unwrapPhase) for method {active_method!r}.",
            )
        if "unwrapPhase" in h5:
            return "unwrapPhase"
        raise WorkerError(
            "PHASE_CLOSURE_DATASET_MISSING",
            f"ifgramStack.h5 must contain unwrapPhase for unwrap method {active_method!r}.",
        )

    for ds_name in PHASE_CLOSURE_UNWRAP_PRECEDENCE:
        if ds_name in h5:
            return ds_name
    raise WorkerError(
        "PHASE_CLOSURE_DATASET_MISSING",
        "ifgramStack.h5 must contain unwrapPhase (or corrected unwrapPhase_*) dataset.",
    )


def _extract_ifgram_ref_yx(h5: Any, height: int, width: int) -> tuple[int, int] | None:
    attrs = h5.attrs
    if "REF_Y" not in attrs or "REF_X" not in attrs:
        return None
    try:
        ry = int(round(float(attr_to_str(attrs["REF_Y"]).strip())))
        rx = int(round(float(attr_to_str(attrs["REF_X"]).strip())))
    except (ValueError, TypeError):
        return None
    if 0 <= ry < height and 0 <= rx < width:
        return ry, rx
    return None


def _read_strided_h5_layer(ds: Any, idx: int, height: int, width: int, stride: int) -> Any:
    """Read one 2D interferogram slice from HDF5 in bounded row strips with optional stride."""
    import numpy as np

    out_h = (height + stride - 1) // stride
    out_w = (width + stride - 1) // stride
    out = np.empty((out_h, out_w), dtype=np.float32)
    row_bytes = max(1, width * 4)
    raw_block_rows = max(stride, (PHASE_CLOSURE_MAX_STRIP_BYTES // row_bytes // stride) * stride)
    out_row = 0
    for r0 in range(0, height, raw_block_rows):
        r1 = min(height, r0 + raw_block_rows)
        strip = np.asarray(ds[idx, r0:r1:stride, ::stride], dtype=np.float32)
        n_rows = strip.shape[0]
        out[out_row : out_row + n_rows, :] = strip
        out_row += n_rows
    return out


def compute_ifgram_stack_phase_closure_qc(
    ifgram_stack_path: Path,
    *,
    coherence_threshold: float = PHASE_CLOSURE_COHERENCE_MIN,
    min_valid_pixels: int = PHASE_CLOSURE_MIN_VALID_PIXELS,
    closure_warn_rad: float = PHASE_CLOSURE_WARN_RAD,
    cfg_path: Path | None = None,
    unwrap_error_method: str | None = None,
) -> dict[str, Any]:
    """Compute pre-inversion wrapped phase triplet closure QC from MintPy `ifgramStack.h5`.

    Selects the active unwrap dataset matching the MintPy configuration (falling back to
    corrected-dataset precedence only when cfg is absent), streams HDF5 pairs in bounded row strips
    with an LRU pair cache (never preloading the whole stack), validates `REF_Y`/`REF_X`
    strictly across all 3 edges (falling back to deterministic per-triplet re-referencing when
    `REF_Y`/`REF_X` is unset, NaN, or low-coherence on any edge), and handles standard full-frame
    40 m / 80 m HyP3 and NISAR stacks without exceeding memory budgets.
    """
    from collections import OrderedDict

    import h5py
    import numpy as np

    if ifgram_stack_path.is_symlink() or not ifgram_stack_path.is_file():
        raise WorkerError(
            "PHASE_CLOSURE_INPUT_MISSING",
            f"Missing or symlinked ifgramStack.h5 for pre-inversion phase closure QC: {ifgram_stack_path}",
        )
    with h5py.File(ifgram_stack_path, "r") as h5:
        if "coherence" not in h5 or "date" not in h5:
            raise WorkerError(
                "PHASE_CLOSURE_DATASET_MISSING",
                "ifgramStack.h5 must contain unwrapPhase, coherence, and date datasets.",
            )
        unw_ds_name = _select_active_unwrap_dataset(
            h5,
            cfg_path=cfg_path,
            unwrap_error_method=unwrap_error_method,
        )
        unw_ds = h5[unw_ds_name]
        coh_ds = h5["coherence"]
        if unw_ds.ndim != 3 or coh_ds.shape != unw_ds.shape:
            raise WorkerError(
                "PHASE_CLOSURE_SHAPE_MISMATCH",
                f"ifgramStack.h5 {unw_ds_name}/coherence shape mismatch: {unw_ds.shape} vs {coh_ds.shape}",
            )
        num_ifgs, height, width = int(unw_ds.shape[0]), int(unw_ds.shape[1]), int(unw_ds.shape[2])
        _extract_ifgram_stack_grid_spec(h5, height, width)
        ref_yx = _extract_ifgram_ref_yx(h5, height, width)
        dates_raw = h5["date"][:]
        if getattr(dates_raw, "ndim", 0) != 2 or dates_raw.shape[0] < num_ifgs or dates_raw.shape[1] < 2:
            raise WorkerError(
                "PHASE_CLOSURE_DATASET_INVALID",
                f"ifgramStack.h5 date dataset has invalid shape: {getattr(dates_raw, 'shape', None)}",
            )
        if "dropIfgram" in h5:
            drop_flags = np.asarray(h5["dropIfgram"][:], dtype=bool).ravel()
            if drop_flags.size < num_ifgs:
                raise WorkerError(
                    "PHASE_CLOSURE_DATASET_INVALID",
                    f"ifgramStack.h5 dropIfgram length ({drop_flags.size}) < num_ifgs ({num_ifgs})",
                )
        else:
            drop_flags = np.ones(num_ifgs, dtype=bool)

        edge_to_info: dict[tuple[str, str], tuple[int, str, str, float]] = {}
        epoch_set: set[str] = set()
        for idx in range(num_ifgs):
            if not bool(drop_flags[idx]):
                continue
            d1 = attr_to_str(dates_raw[idx][0]).strip()
            d2 = attr_to_str(dates_raw[idx][1]).strip()
            if not d1 or not d2 or d1 == d2:
                continue
            if d1 < d2:
                edge = (d1, d2)
                sign = 1.0
            else:
                edge = (d2, d1)
                sign = -1.0
            if edge in edge_to_info:
                continue
            edge_to_info[edge] = (idx, f"{d1}_{d2}", d1, sign)
            epoch_set.add(edge[0])
            epoch_set.add(edge[1])

        epochs = sorted(epoch_set)
        triangles: list[tuple[str, str, str, tuple[str, str], tuple[str, str], tuple[str, str]]] = []
        for i in range(len(epochs)):
            for j in range(i + 1, len(epochs)):
                e_ab = (epochs[i], epochs[j])
                if e_ab not in edge_to_info:
                    continue
                for k in range(j + 1, len(epochs)):
                    e_bc = (epochs[j], epochs[k])
                    e_ac = (epochs[i], epochs[k])
                    if e_bc in edge_to_info and e_ac in edge_to_info:
                        triangles.append((epochs[i], epochs[j], epochs[k], e_ab, e_bc, e_ac))

        if not triangles:
            report = compute_wrapped_phase_triplet_closure_arrays(
                [],
                coherence_threshold=coherence_threshold,
                min_valid_pixels=min_valid_pixels,
                closure_warn_rad=closure_warn_rad,
                is_unwrapped=True,
            )
            report["unwrap_dataset"] = unw_ds_name
            report["spatial_stride"] = 1
            return report

        total_px = height * width
        stride = (
            1
            if total_px <= PHASE_CLOSURE_MAX_SAMPLED_PIXELS
            else max(1, int(math.ceil(math.sqrt(float(total_px) / float(PHASE_CLOSURE_MAX_SAMPLED_PIXELS)))))
        )
        coh_thr_f32 = np.float32(coherence_threshold)

        # Bounded LRU cache: holds at most PHASE_CLOSURE_LRU_MAX_PAIRS strided pairs in RAM.
        pair_cache: OrderedDict[tuple[str, str], tuple[Any, Any, float | None]] = OrderedDict()

        def _load_edge(edge: tuple[str, str]) -> tuple[Any, Any, float | None]:
            if edge in pair_cache:
                pair_cache.move_to_end(edge)
                return pair_cache[edge]
            idx, _pid, _d1, _sign = edge_to_info[edge]
            ph = _read_strided_h5_layer(unw_ds, idx, height, width, stride)
            coh = _read_strided_h5_layer(coh_ds, idx, height, width, stride)
            global_ref_val: float | None = None
            if ref_yx is not None:
                rv = float(unw_ds[idx, ref_yx[0], ref_yx[1]])
                rc = float(coh_ds[idx, ref_yx[0], ref_yx[1]])
                if math.isfinite(rv) and math.isfinite(rc) and np.float32(rc) > coh_thr_f32:
                    global_ref_val = rv
            pair_cache[edge] = (ph, coh, global_ref_val)
            while len(pair_cache) > PHASE_CLOSURE_LRU_MAX_PAIRS:
                pair_cache.popitem(last=False)
            return ph, coh, global_ref_val

        triplets_found = len(triangles)
        triplets_skipped_low_pixels = 0
        max_skipped_valid_pixels = 0
        unwrapped_2pi_anomaly_triplets = 0
        evaluated: list[dict[str, Any]] = []
        pair_total_triplets: dict[str, int] = {}
        pair_high_triplets: dict[str, tuple[int, float]] = {}
        two_pi = 2.0 * math.pi

        for ea, eb, ec, e_ab, e_bc, e_ac in triangles:
            _, pid_ab, _, sign_ab = edge_to_info[e_ab]
            _, pid_bc, _, sign_bc = edge_to_info[e_bc]
            _, pid_ac, _, sign_ac = edge_to_info[e_ac]
            ph_ab, coh_ab, gref_ab = _load_edge(e_ab)
            ph_bc, coh_bc, gref_bc = _load_edge(e_bc)
            ph_ac, coh_ac, gref_ac = _load_edge(e_ac)

            valid_mask = (
                np.isfinite(ph_ab)
                & np.isfinite(ph_bc)
                & np.isfinite(ph_ac)
                & np.isfinite(coh_ab)
                & np.isfinite(coh_bc)
                & np.isfinite(coh_ac)
                & (coh_ab > coh_thr_f32)
                & (coh_bc > coh_thr_f32)
                & (coh_ac > coh_thr_f32)
            )
            valid_pixels = int(np.count_nonzero(valid_mask))
            if valid_pixels <= min_valid_pixels:
                triplets_skipped_low_pixels += 1
                max_skipped_valid_pixels = max(max_skipped_valid_pixels, valid_pixels)
                continue

            ph_ab_v = ph_ab[valid_mask].astype(np.float64, copy=False)
            ph_bc_v = ph_bc[valid_mask].astype(np.float64, copy=False)
            ph_ac_v = ph_ac[valid_mask].astype(np.float64, copy=False)

            if gref_ab is not None and gref_bc is not None and gref_ac is not None:
                ph_ab_v = ph_ab_v - gref_ab
                ph_bc_v = ph_bc_v - gref_bc
                ph_ac_v = ph_ac_v - gref_ac
            else:
                # Deterministic per-triplet spatial re-referencing fallback when REF_Y/REF_X
                # is unset, NaN, or low-coherence on any edge of this triplet.
                min_coh = np.minimum(
                    np.minimum(coh_ab[valid_mask], coh_bc[valid_mask]),
                    coh_ac[valid_mask],
                )
                ref_pos = int(np.argmax(min_coh))
                ph_ab_v = ph_ab_v - ph_ab_v[ref_pos]
                ph_bc_v = ph_bc_v - ph_bc_v[ref_pos]
                ph_ac_v = ph_ac_v - ph_ac_v[ref_pos]

            raw_diff = sign_ab * ph_ab_v + sign_bc * ph_bc_v - sign_ac * ph_ac_v
            wrapped = np.arctan2(np.sin(raw_diff), np.cos(raw_diff))
            abs_wrapped = np.abs(wrapped)
            median_abs_closure = float(np.median(abs_wrapped))
            rms_closure = float(np.sqrt(np.mean(wrapped * wrapped)))
            unw_median = float(np.median(np.abs(raw_diff)))
            cycles = np.abs(np.rint((raw_diff - wrapped) / two_pi))
            unw_2pi_ratio = float(np.count_nonzero(cycles >= 1.0)) / float(valid_pixels)
            has_2pi_anomaly = unw_2pi_ratio > PHASE_CLOSURE_UNWRAPPED_2PI_RATIO_WARN
            if has_2pi_anomaly:
                unwrapped_2pi_anomaly_triplets += 1

            exceeds = (median_abs_closure > closure_warn_rad) or has_2pi_anomaly
            triplet_pairs = [pid_ab, pid_bc, pid_ac]
            eff_severity = max(median_abs_closure, unw_median) if has_2pi_anomaly else median_abs_closure
            for pid in triplet_pairs:
                pair_total_triplets[pid] = pair_total_triplets.get(pid, 0) + 1
                if exceeds:
                    prev_cnt, prev_max = pair_high_triplets.get(pid, (0, 0.0))
                    pair_high_triplets[pid] = (prev_cnt + 1, max(prev_max, eff_severity))

            evaluated.append(
                {
                    "epochs": [ea, eb, ec],
                    "pairs": triplet_pairs,
                    "median_abs_closure_rad": round(median_abs_closure, 6),
                    "rms_closure_rad": round(rms_closure, 6),
                    "valid_pixels": valid_pixels,
                    "exceeds_threshold": exceeds,
                    "unwrapped_closure_median_rad": round(unw_median, 6),
                    "unwrapped_2pi_error_ratio": round(unw_2pi_ratio, 6),
                }
            )

    triplets_evaluated = len(evaluated)
    phase_closure_median = (
        round(float(np.median([t["median_abs_closure_rad"] for t in evaluated])), 6)
        if evaluated
        else None
    )
    max_triplet_median = (
        round(max(t["median_abs_closure_rad"] for t in evaluated), 6) if evaluated else None
    )
    evaluated.sort(
        key=lambda t: (
            not t["exceeds_threshold"],
            -t["median_abs_closure_rad"],
            -float(t.get("unwrapped_2pi_error_ratio") or 0.0),
            t["epochs"],
        )
    )
    exceeds_any = any(t["exceeds_threshold"] for t in evaluated)
    reported_valid_pixels = (
        int(evaluated[0]["valid_pixels"]) if evaluated else int(max_skipped_valid_pixels)
    )
    worst_triplets = evaluated[:PHASE_CLOSURE_MAX_WORST_TRIPLETS]

    bad_pair_rankings: list[dict[str, Any]] = []
    for pid, (high_cnt, max_rad) in pair_high_triplets.items():
        total_cnt = max(1, pair_total_triplets.get(pid, high_cnt))
        bad_pair_rankings.append(
            {
                "pair_id": pid,
                "high_closure_triplet_count": high_cnt,
                "total_triplet_count": total_cnt,
                "high_closure_fraction": round(float(high_cnt) / float(total_cnt), 6),
                "max_triplet_closure_rad": round(float(max_rad), 6),
            }
        )
    bad_pair_rankings.sort(
        key=lambda r: (
            -r["high_closure_triplet_count"],
            -r["high_closure_fraction"],
            -r["max_triplet_closure_rad"],
            r["pair_id"],
        )
    )

    report: dict[str, Any] = {
        "coherence_threshold": float(coherence_threshold),
        "min_valid_pixels": int(min_valid_pixels),
        "closure_threshold_rad": float(closure_warn_rad),
        "triplets_found": triplets_found,
        "triplets_evaluated": triplets_evaluated,
        "triplets_skipped_low_pixels": triplets_skipped_low_pixels,
        "phase_closure_median_rad": phase_closure_median,
        "max_triplet_closure_median_rad": max_triplet_median,
        "phase_closure_valid_pixels": reported_valid_pixels,
        "unwrapped_2pi_anomaly_triplets": unwrapped_2pi_anomaly_triplets,
        "exceeds_threshold": exceeds_any,
        "worst_triplets": worst_triplets,
        "bad_pair_rankings": bad_pair_rankings,
        "unwrap_dataset": unw_ds_name,
        "spatial_stride": stride,
    }
    if ref_yx is not None:
        report["reference_yx"] = [ref_yx[0], ref_yx[1]]
    return report


def run_pre_inversion_phase_closure_qc(
    mintpy_dir: Path,
    *,
    fail_on_anomaly: bool = False,
    cfg_path: Path | None = None,
    unwrap_error_method: str | None = None,
) -> dict[str, Any] | None:
    """Run wrapped phase triplet closure QC before MintPy `invert_network` and persist JSON atomically.

    When `fail_on_anomaly` is False, non-fatal QC failures degrade gracefully into a structured
    skipped report rather than aborting `invert_network`.
    """
    ifgram_path = mintpy_dir / "inputs" / "ifgramStack.h5"
    if ifgram_path.is_symlink() or not ifgram_path.is_file():
        return None
    qc_kwargs: dict[str, Any] = {}
    if cfg_path is not None:
        qc_kwargs["cfg_path"] = cfg_path
    if unwrap_error_method is not None:
        qc_kwargs["unwrap_error_method"] = unwrap_error_method
    try:
        report = compute_ifgram_stack_phase_closure_qc(ifgram_path, **qc_kwargs)
    except WorkerError as we:
        if fail_on_anomaly:
            raise
        report = {
            "skipped": True,
            "skip_code": we.code,
            "skip_reason": we.message,
            "triplets_found": 0,
            "triplets_evaluated": 0,
            "phase_closure_median_rad": None,
            "max_triplet_closure_median_rad": None,
            "phase_closure_valid_pixels": 0,
            "exceeds_threshold": False,
            "worst_triplets": [],
            "bad_pair_rankings": [],
        }
    meta_dir = mintpy_dir / ".eostage"
    if meta_dir.is_symlink():
        raise WorkerError(
            "PHASE_CLOSURE_UNSAFE_PATH",
            f"Refusing to write phase closure QC through symlinked directory: {meta_dir}",
        )
    meta_dir.mkdir(parents=True, exist_ok=True)
    out_path = meta_dir / "phase_closure_qc.json"
    if out_path.is_symlink():
        raise WorkerError(
            "PHASE_CLOSURE_UNSAFE_PATH",
            f"Refusing to overwrite symlinked phase closure QC file: {out_path}",
        )
    tmp_path = meta_dir / f".phase_closure_qc.json.{os.getpid()}.tmp"
    try:
        tmp_path.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        os.replace(tmp_path, out_path)
    except Exception:
        try:
            if tmp_path.exists():
                tmp_path.unlink()
        except OSError:
            pass
        raise
    if fail_on_anomaly and report.get("exceeds_threshold"):
        raise WorkerError(
            "MINTPY_PHASE_CLOSURE_ANOMALY",
            "Pre-inversion wrapped phase triplet closure exceeded QC threshold.",
            {"phase_closure_qc": report},
        )
    return report


def mode_phase_closure_qc(cfg: dict[str, Any]) -> dict[str, Any]:
    """Read-only pre-inversion wrapped phase triplet closure QC mode."""
    ifgram_raw = str(cfg.get("ifgram_stack") or "").strip()
    if ifgram_raw:
        ifgram_path = Path(ifgram_raw)
    else:
        mintpy_raw = str(cfg.get("mintpy_dir") or "").strip()
        if not mintpy_raw:
            raise WorkerError(
                "PHASE_CLOSURE_INVALID_CONFIG",
                "phase_closure_qc mode requires either ifgram_stack or mintpy_dir.",
            )
        ifgram_path = Path(mintpy_raw) / "inputs" / "ifgramStack.h5"
    try:
        coh_thr = float(
            PHASE_CLOSURE_COHERENCE_MIN
            if cfg.get("coherence_threshold") is None
            else cfg["coherence_threshold"]
        )
        min_px = int(
            PHASE_CLOSURE_MIN_VALID_PIXELS
            if cfg.get("min_valid_pixels") is None
            else cfg["min_valid_pixels"]
        )
        warn_rad = float(
            PHASE_CLOSURE_WARN_RAD
            if cfg.get("closure_warn_rad") is None
            else cfg["closure_warn_rad"]
        )
    except (TypeError, ValueError) as exc:
        raise WorkerError(
            "PHASE_CLOSURE_INVALID_CONFIG",
            f"Invalid phase_closure_qc threshold parameter: {exc}",
        ) from exc
    cfg_path_raw = str(cfg.get("cfg_path") or "").strip()
    resolved_cfg_path: Path | None = Path(cfg_path_raw) if cfg_path_raw else None
    if resolved_cfg_path is None:
        mintpy_dir_raw = str(cfg.get("mintpy_dir") or "").strip()
        if mintpy_dir_raw:
            candidate_cfg = Path(mintpy_dir_raw) / "smallbaselineApp.cfg"
            if candidate_cfg.is_file():
                resolved_cfg_path = candidate_cfg
    report = compute_ifgram_stack_phase_closure_qc(
        ifgram_path,
        coherence_threshold=coh_thr,
        min_valid_pixels=min_px,
        closure_warn_rad=warn_rad,
        cfg_path=resolved_cfg_path,
        unwrap_error_method=cfg.get("unwrap_error_method"),
    )
    return {"ok": True, "phase_closure_qc": report}


def _stamp_h5_tropo(path: Path, mode: str) -> None:
    """Write explicit correction provenance without rewriting dataset links."""
    import h5py

    with h5py.File(path, "r+") as f:
        f.attrs["EOSTAGE_TROPO"] = mode


def _scrub_host_paths(text: str) -> str:
    """Remove host filesystem paths from worker diagnostics returned over IPC/MCP."""
    if not text:
        return ""
    cleaned = re.sub(r"(?i)\b[A-Z]:\\[^\s'\"<>|]+", "<path>", text)
    cleaned = re.sub(r"(?:/(?:Users|home|private|var|tmp|opt|mnt|Volumes|root|etc)/[^\s'\"<>|,:)]+)", "<path>", cleaned)
    return cleaned


def _assert_no_hdf5_external_storage(
    h5_file: Any,
    dataset_name: str,
    *,
    _depth: int = 0,
    _visited: set[str] | None = None,
) -> None:
    """Reject HDF5 ExternalLink (including intermediate groups), escaping/cyclic SoftLink, external raw storage, and VDS."""
    if _depth > 8:
        raise WorkerError(
            "HDF5_EXTERNAL_STORAGE_BLOCKED",
            "HDF5 link indirection depth exceeded safety limit.",
        )
    raw = str(dataset_name or "").strip()
    if not raw or "\x00" in raw:
        raise WorkerError(
            "HDF5_EXTERNAL_STORAGE_BLOCKED",
            "HDF5 dataset path is empty or contains a NUL byte.",
        )
    parts = [p for p in raw.strip("/").split("/") if p]
    if not parts or any(p in (".", "..") for p in parts):
        raise WorkerError(
            "HDF5_EXTERNAL_STORAGE_BLOCKED",
            f"HDF5 dataset '{dataset_name}' uses an invalid path component.",
        )
    canonical = "/".join(parts)
    visited = set() if _visited is None else set(_visited)
    if canonical in visited:
        raise WorkerError(
            "HDF5_EXTERNAL_STORAGE_BLOCKED",
            f"HDF5 dataset '{dataset_name}' contains a cyclic SoftLink.",
        )
    visited.add(canonical)

    if hasattr(h5_file, "get"):
        prefix = ""
        for idx, part in enumerate(parts):
            prefix = f"{prefix}/{part}" if prefix else part
            try:
                link = h5_file.get(prefix, getlink=True)
            except Exception:
                link = None
            if link is None:
                continue
            link_type = type(link).__name__
            if link_type == "ExternalLink":
                raise WorkerError(
                    "HDF5_EXTERNAL_STORAGE_BLOCKED",
                    f"HDF5 path '{prefix}' (referenced by '{dataset_name}') uses a forbidden ExternalLink.",
                )
            if link_type == "SoftLink":
                target = str(getattr(link, "path", "") or "").strip()
                if not target or "\x00" in target:
                    raise WorkerError(
                        "HDF5_EXTERNAL_STORAGE_BLOCKED",
                        f"HDF5 path '{prefix}' uses an invalid SoftLink target.",
                    )
                if target.startswith("/"):
                    resolved_target = target.lstrip("/")
                else:
                    parent = "/".join(parts[:idx])
                    resolved_target = f"{parent}/{target}" if parent else target
                target_parts = [p for p in resolved_target.split("/") if p]
                if not target_parts or any(p in (".", "..") for p in target_parts):
                    raise WorkerError(
                        "HDF5_EXTERNAL_STORAGE_BLOCKED",
                        f"HDF5 path '{prefix}' uses an invalid SoftLink target.",
                    )
                remainder = parts[idx + 1 :]
                full_target = "/".join(target_parts + remainder)
                _assert_no_hdf5_external_storage(
                    h5_file,
                    full_target,
                    _depth=_depth + 1,
                    _visited=visited,
                )

    if canonical in h5_file:
        dset = h5_file[canonical]
        ext = getattr(dset, "external", None)
        if ext:
            raise WorkerError(
                "HDF5_EXTERNAL_STORAGE_BLOCKED",
                f"HDF5 dataset '{dataset_name}' uses forbidden external raw storage.",
            )
        if bool(getattr(dset, "is_virtual", False)):
            raise WorkerError(
                "HDF5_EXTERNAL_STORAGE_BLOCKED",
                f"HDF5 dataset '{dataset_name}' uses a forbidden virtual dataset (VDS).",
            )


def _safe_confined_file(root: Path, candidate: Path) -> bool:
    """Return True iff `candidate` is a non-symlink regular file strictly inside `root`."""
    try:
        if root.is_symlink() or candidate.is_symlink():
            return False
        root_res = root.resolve()
        # Reject symlinked intermediate subdirectories inside `root`.
        try:
            rel = candidate.relative_to(root)
        except ValueError:
            return False
        cur = root
        for part in rel.parts:
            cur = cur / part
            if cur.is_symlink():
                return False
        if not candidate.is_file():
            return False
        cand_res = candidate.resolve()
        return cand_res.is_relative_to(root_res)
    except OSError:
        return False


def locate_geometry_file(mintpy_dir: Path) -> Path | None:
    for candidate in (
        mintpy_dir / "inputs" / "geometryGeo.h5",
        mintpy_dir / "inputs" / "geometryRadar.h5",
        mintpy_dir / "geometryGeo.h5",
        mintpy_dir / "geometryRadar.h5",
    ):
        if _safe_confined_file(mintpy_dir, candidate):
            return candidate
    return None


def build_transformer_to_file_crs(attrs: dict[str, Any], to_file: bool = True):
    import pyproj

    epsg = attrs.get("EPSG")
    crs_dst = None
    if epsg is not None:
        try:
            crs_dst = pyproj.CRS.from_epsg(int(str(epsg).strip()))
        except Exception:
            crs_dst = None
    if crs_dst is None and attrs.get("UTM_ZONE"):
        zone = str(attrs["UTM_ZONE"]).strip().upper()
        south = zone.endswith("S")
        digits = re.sub(r"[^0-9]", "", zone)
        if digits:
            zone_num = int(digits)
            crs_dst = pyproj.CRS.from_epsg((32700 if south else 32600) + zone_num)
    if crs_dst is None:
        crs_dst = pyproj.CRS.from_epsg(4326)
    crs_wgs84 = pyproj.CRS.from_epsg(4326)
    if to_file:
        return pyproj.Transformer.from_crs(crs_wgs84, crs_dst, always_xy=True), crs_dst
    return pyproj.Transformer.from_crs(crs_dst, crs_wgs84, always_xy=True), crs_dst


def attr_to_str(val: Any) -> str:
    if isinstance(val, bytes):
        return val.decode("utf-8", errors="replace")
    return str(val)


def read_h5_attrs(h5_obj: Any) -> dict[str, Any]:
    return {str(k): (v.decode("utf-8", errors="replace") if isinstance(v, bytes) else v) for k, v in h5_obj.attrs.items()}


def lalo_to_row_col(lat: float, lon: float, attrs: dict[str, Any]) -> tuple[int, int, float, float]:
    x_first = float(attrs["X_FIRST"])
    y_first = float(attrs["Y_FIRST"])
    x_step = float(attrs["X_STEP"])
    y_step = float(attrs["Y_STEP"])
    transformer, _ = build_transformer_to_file_crs(attrs, to_file=True)
    x_map, y_map = transformer.transform(lon, lat)
    # MintPy uses AREA_OR_POINT=Area upper-left corner origin: pixel (r, c) spans [c, c+1) x [r, r+1).
    col = int(math.floor((x_map - x_first) / x_step))
    row = int(math.floor((y_map - y_first) / y_step))
    return row, col, x_map, y_map


def row_col_to_lalo(row: int, col: int, attrs: dict[str, Any]) -> tuple[float, float]:
    x_first = float(attrs["X_FIRST"])
    y_first = float(attrs["Y_FIRST"])
    x_step = float(attrs["X_STEP"])
    y_step = float(attrs["Y_STEP"])
    x_map = x_first + (col + 0.5) * x_step
    y_map = y_first + (row + 0.5) * y_step
    transformer, _ = build_transformer_to_file_crs(attrs, to_file=False)
    lon, lat = transformer.transform(x_map, y_map)
    return float(lat), float(lon)


def normalize_zero(val: float) -> float:
    return 0.0 if val == 0.0 else val


def dates_to_decimal_years(date_strs: list[str]) -> list[float]:
    from datetime import datetime

    years: list[float] = []
    for ds in date_strs:
        dt = datetime.strptime(ds[:8], "%Y%m%d")
        start = datetime(dt.year, 1, 1)
        next_y = datetime(dt.year + 1, 1, 1)
        years.append(dt.year + (dt - start).total_seconds() / (next_y - start).total_seconds())
    return years


def compute_spatial_rms_mm(ts_slice_m: Any, valid_mask: Any) -> float:
    import numpy as np

    vals = ts_slice_m[valid_mask]
    vals = vals[np.isfinite(vals)]
    if vals.size == 0:
        return 0.0
    return float(np.sqrt(np.mean(np.square(vals))) * 1000.0)


MODE_QUALITY_CONTRACT_VERSION = 2
MODE_QUALITY_MODES = {"no", "pyaps", "opera", "gacos", "height_correlation"}
MODE_QUALITY_CONTRACT_MODES = MODE_QUALITY_MODES | {"unknown"}
MODE_QUALITY_THRESHOLDS: dict[str, float] = {
    "stable_coherence_min": 0.8,
    "stable_velocity_max_mm_yr": 1.0,
    "minimum_stable_pixels": 16.0,
    "stable_rms_warn_ratio": 1.10,
    "stable_rms_zero_floor_mm": 0.10,
    "stable_rms_fail_median_ratio": 1.50,
    "stable_rms_fail_p95_ratio": 2.00,
    "dem_correlation_min_magnitude_increase": 0.20,
    "dem_correlation_min_abs": 0.50,
    "dem_correlation_fail_magnitude_increase": 0.50,
    "dem_correlation_fail_abs": 0.85,
    "retention_min": 0.80,
    "retention_max": 1.20,
    "retention_fail_min": 0.50,
    "retention_fail_max": 1.50,
    "high_signal_min_pixels": 16.0,
    "high_signal_field_correlation_min": 0.50,
}


def _quality_quantiles(values: Any, percentiles: tuple[float, ...] = (5.0, 50.0, 95.0)) -> dict[str, Any]:
    import numpy as np

    vals = np.asarray(values, dtype=np.float64).reshape(-1)
    vals = vals[np.isfinite(vals)]
    if vals.size == 0:
        return {"count": 0, "p05": None, "p50": None, "p95": None}
    q05, q50, q95 = np.percentile(vals, percentiles)
    return {
        "count": int(vals.size),
        "p05": round(float(q05), 6),
        "p50": round(float(q50), 6),
        "p95": round(float(q95), 6),
    }


def _pearson_xy(x: Any, y: Any) -> float | None:
    import numpy as np

    xv = np.asarray(x, dtype=np.float64).reshape(-1)
    yv = np.asarray(y, dtype=np.float64).reshape(-1)
    valid = np.isfinite(xv) & np.isfinite(yv)
    if int(np.sum(valid)) < 3:
        return None
    xv = xv[valid]
    yv = yv[valid]
    if float(np.std(xv)) <= 1e-12 or float(np.std(yv)) <= 1e-12:
        return None
    return float(np.clip(np.corrcoef(xv, yv)[0, 1], -1.0, 1.0))


def _read_quality_dataset(path: Path, candidates: tuple[str, ...]) -> Any:
    import h5py
    import numpy as np

    with h5py.File(path, "r") as f:
        for key in candidates:
            if key in f:
                return np.array(f[key][:]), key
    raise WorkerError(
        "MINTPY_QUALITY_DATASET_MISSING",
        f"质量比较文件缺少数据集 {candidates[0]}: {path}",
        {"path": str(path), "expected_datasets": list(candidates)},
    )


def _stable_residual_rms_mm(timeseries_path: Path, stable_mask: Any, dates: list[str]) -> Any:
    import numpy as np

    ts, _ = _read_quality_dataset(timeseries_path, ("timeseries",))
    if ts.ndim != 3 or ts.shape[1:] != stable_mask.shape:
        raise WorkerError(
            "MINTPY_QUALITY_SHAPE_MISMATCH",
            f"时间序列与质量比较掩膜尺寸不一致: {timeseries_path}",
            {"path": str(timeseries_path), "timeseries_shape": list(ts.shape), "mask_shape": list(stable_mask.shape)},
        )
    if len(dates) != ts.shape[0]:
        raise WorkerError(
            "MINTPY_QUALITY_DATE_MISMATCH",
            f"时间序列历元数不一致: {timeseries_path}",
            {"path": str(timeseries_path), "expected_epochs": len(dates), "actual_epochs": int(ts.shape[0])},
        )
    values = np.asarray(ts[:, stable_mask], dtype=np.float64)
    if values.shape[1] == 0:
        return np.empty(0, dtype=np.float64)
    if values.shape[0] < 2:
        return np.where(np.all(np.isfinite(values), axis=0), 0.0, np.nan)
    t = np.asarray(dates_to_decimal_years(dates), dtype=np.float64)
    centered = t - float(np.mean(t))
    denom = float(np.sum(centered ** 2))
    if denom <= 1e-12:
        return np.where(np.all(np.isfinite(values), axis=0), 0.0, np.nan)
    finite_pixels = np.all(np.isfinite(values), axis=0)
    safe_values = np.where(np.isfinite(values), values, 0.0)
    mean = np.mean(safe_values, axis=0, keepdims=True)
    slope = np.sum(centered[:, None] * (safe_values - mean), axis=0) / denom
    residual = safe_values - mean - centered[:, None] * slope[None, :]
    rms = np.sqrt(np.mean(np.square(residual), axis=0)) * 1000.0
    rms[~finite_pixels] = np.nan
    return rms


def _quality_reason(code: str, severity: str, message: str, **details: Any) -> dict[str, Any]:
    return {"code": code, "severity": severity, "message": message, **details}


def _normalize_quality_mode(value: Any, field: str) -> str:
    mode = str(value or "").strip().lower()
    if mode not in MODE_QUALITY_MODES:
        raise WorkerError(
            "MINTPY_QUALITY_MODE_INVALID",
            f"{field} 必须是 no/pyaps/opera/gacos/height_correlation，当前为: {value!r}",
            {"field": field, "value": value},
        )
    return mode


def _read_quality_mode_attrs(path: Path) -> dict[str, str]:
    import h5py

    with h5py.File(path, "r") as f:
        return {
            "timeseries": str(f.attrs.get("EOSTAGE_TROPO", "")).strip().lower(),
            "velocity": str(f.attrs.get("EOSTAGE_TROPO", "")).strip().lower(),
        }


def _seal_mode_quality_verdict(verdict: dict[str, Any]) -> dict[str, Any]:
    sealed = dict(verdict)
    sealed.pop("verdict_id", None)
    canonical = json.dumps(sealed, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    sealed["verdict_id"] = hashlib.sha256(canonical.encode("utf-8")).hexdigest()
    return sealed


def _is_finite_quality_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(float(value))


def validate_mode_quality_verdict(verdict: dict[str, Any]) -> None:
    if verdict.get("contract_version") != MODE_QUALITY_CONTRACT_VERSION or verdict.get("schema_version") != MODE_QUALITY_CONTRACT_VERSION:
        raise WorkerError("MINTPY_QUALITY_CONTRACT_UNSUPPORTED", "不支持的质量门禁契约版本。")
    if verdict.get("base_mode") not in MODE_QUALITY_CONTRACT_MODES or verdict.get("corrected_mode") not in MODE_QUALITY_CONTRACT_MODES:
        raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "质量门禁 base_mode/corrected_mode 非法。")
    if verdict.get("status") not in {"PASS", "RISK", "FAIL"}:
        raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "质量门禁 status 非法。")
    verdict_id = str(verdict.get("verdict_id") or "")
    if len(verdict_id) != 64 or any(ch not in "0123456789abcdef" for ch in verdict_id):
        raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "质量门禁缺少有效 verdict_id。")
    unsealed = dict(verdict)
    unsealed.pop("verdict_id", None)
    canonical = json.dumps(unsealed, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    if hashlib.sha256(canonical.encode("utf-8")).hexdigest() != verdict_id:
        raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "质量门禁 verdict_id 内容校验失败。")
    if verdict.get("mode") != verdict.get("corrected_mode") or verdict.get("comparison_scope") != "no_vs_corrected_mintpy_products":
        raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "质量门禁 mode/comparison_scope 契约不完整。")
    provenance = verdict.get("provenance")
    if not isinstance(provenance, dict) or provenance.get("base_mode") != verdict.get("base_mode") or provenance.get("corrected_mode") != verdict.get("corrected_mode"):
        raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "质量门禁缺少一致的 mode provenance。")
    if verdict.get("status") == "PASS":
        if verdict.get("base_mode") != "no" or verdict.get("reasons"):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 必须使用 no 基线且无风险原因。")
        inputs = verdict.get("inputs") or {}
        required_inputs = (
            "no_timeseries",
            "no_velocity",
            "corrected_timeseries",
            "corrected_velocity",
            "geometry",
            "temporal_coherence",
            "mask",
            "signal_mask",
        )
        if any(not str(inputs.get(key) or "").strip() for key in required_inputs):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 缺少完整输入或 signal_mask。")
        if provenance.get("signal_mask") != inputs.get("signal_mask"):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 signal_mask provenance 不一致。")
        if provenance.get("base_observed_modes") != ["no"]:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的基线产物来源不是 no。")
        if provenance.get("base_timeseries_mode") != "no" or provenance.get("base_velocity_mode") != "no":
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的基线文件来源不是 no。")
        if verdict.get("corrected_mode") != "no":
            if provenance.get("corrected_observed_modes") != [verdict.get("corrected_mode")]:
                raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的校正产物来源与模式不一致。")
            if provenance.get("corrected_timeseries_mode") != verdict.get("corrected_mode") or provenance.get("corrected_velocity_mode") != verdict.get("corrected_mode"):
                raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的校正时间序列与速度文件来源不完整。")
            if provenance.get("corrected_inputs_distinct") is not True:
                raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的校正输入与基线相同。")
            if inputs["no_timeseries"] == inputs["corrected_timeseries"] or inputs["no_velocity"] == inputs["corrected_velocity"]:
                raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的校正模式输入不能与基线相同。")
        elif provenance.get("corrected_observed_modes") != ["no"]:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 no 校正产物带有其他来源。")
        elif provenance.get("corrected_timeseries_mode") != "no" or provenance.get("corrected_velocity_mode") != "no":
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 no 校正文件带有其他来源。")

        metrics = verdict.get("metrics") or {}
        thresholds = verdict.get("thresholds") or {}
        required_thresholds = (
            "minimum_stable_pixels",
            "stable_rms_warn_ratio",
            "dem_correlation_min_magnitude_increase",
            "dem_correlation_min_abs",
            "retention_min",
            "retention_max",
            "high_signal_min_pixels",
            "high_signal_field_correlation_min",
        )
        if any(not _is_finite_quality_number(thresholds.get(key)) for key in required_thresholds):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 缺少完整阈值契约。")

        def number(value: Any) -> float:
            if not _is_finite_quality_number(value):
                raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 包含缺失或非有限指标。")
            return float(value)

        def count(value: Any) -> int:
            if not isinstance(value, int) or isinstance(value, bool) or value < 0:
                raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 包含非法样本计数。")
            return value

        def ordered_quantile(values: dict[str, Any]) -> tuple[float, float, float]:
            p05 = number(values.get("p05"))
            p50 = number(values.get("p50"))
            p95 = number(values.get("p95"))
            if not (p05 <= p50 <= p95):
                raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的分位数缺失或无序。")
            return p05, p50, p95

        stable = metrics.get("stable_rms") or {}
        if int(stable.get("pixel_count") or 0) < int(thresholds["minimum_stable_pixels"]):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的稳定区样本不足。")
        if number(stable.get("median_ratio")) > float(thresholds["stable_rms_warn_ratio"]) or number(stable.get("p95_ratio")) > float(thresholds["stable_rms_warn_ratio"]):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的稳定区 RMS 指标超限。")

        dem = metrics.get("dem_correlation") or {}
        dem_no = number(dem.get("no"))
        dem_corr = number(dem.get("corrected"))
        dem_delta = number(dem.get("magnitude_delta"))
        expected_dem_delta = abs(dem_corr) - abs(dem_no)
        if abs(dem_delta - expected_dem_delta) > 1e-5:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 DEM magnitude_delta 与绝对相关变化不一致。")
        dem_signed_delta = number(dem.get("signed_delta"))
        dem_absolute_change = number(dem.get("absolute_change"))
        if abs(dem_signed_delta - (dem_corr - dem_no)) > 1e-5:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 DEM signed_delta 与相关变化不一致。")
        if abs(dem_absolute_change - abs(dem_delta)) > 1e-5:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 DEM absolute_change 与 magnitude_delta 不一致。")
        if abs(dem_no) > 1.0 or abs(dem_corr) > 1.0:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 DEM 相关指标非法。")
        if dem_delta >= float(thresholds["dem_correlation_min_magnitude_increase"]) and abs(dem_corr) >= float(thresholds["dem_correlation_min_abs"]):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 DEM 绝对相关风险超限。")

        valid = metrics.get("valid_pixels") or {}
        no_count = count(valid.get("no"))
        corrected_count = count(valid.get("corrected"))
        paired_count = count(valid.get("paired"))
        valid_ratio = number(valid.get("retention_ratio"))
        if no_count <= 0 or corrected_count <= 0 or paired_count <= 0 or paired_count > min(no_count, corrected_count):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的有效像元计数不合理。")
        if abs(valid_ratio - (corrected_count / no_count)) > 1e-5:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 retention_ratio 与实际有效像元计数不一致。")
        if valid_ratio < float(thresholds["retention_min"]) or valid_ratio > float(thresholds["retention_max"]):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的有效像元保留指标超限。")

        signal = metrics.get("high_signal_retention") or {}
        if signal.get("verification_status") != "VERIFIED" or signal.get("method") != "provided_fault_or_high_signal_mask":
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 未完成 fault/high-signal 掩膜验证。")
        if signal.get("mask_path") != inputs.get("signal_mask"):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的高速信号掩膜路径不一致。")
        signal_paired_count = count(signal.get("paired_pixel_count"))
        signal_count = count(signal.get("pixel_count"))
        if signal_paired_count != paired_count or signal_count > paired_count:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的高速信号计数与 paired mask 不一致。")
        if signal_paired_count < int(thresholds["high_signal_min_pixels"]) or signal_count < int(thresholds["high_signal_min_pixels"]):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的高速信号实际样本不足。")
        signal_ratio = number(signal.get("retention_ratio"))
        signal_no_median = number(signal.get("no_median_abs_mm_yr"))
        signal_corrected_median = number(signal.get("corrected_median_abs_mm_yr"))
        if signal_no_median <= 0 or abs(signal_ratio - (signal_corrected_median / signal_no_median)) > 1e-5:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的高速信号保留率与实际掩膜统计不一致。")
        field_corr = number(signal.get("field_correlation"))
        if signal_ratio < float(thresholds["retention_min"]) or signal_ratio > float(thresholds["retention_max"]) or field_corr < float(thresholds["high_signal_field_correlation_min"]):
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的高速信号指标超限。")

        temporal = metrics.get("temporal_coherence") or {}
        velocity = metrics.get("velocity") or {}
        if temporal.get("mask") != "shared_finite_paired_velocity_mask" or velocity.get("mask") != "shared_finite_paired_velocity_mask":
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 quantile mask 契约不正确。")
        ordered_quantile(temporal)
        if count(temporal.get("count")) != paired_count or count(temporal.get("pixel_count")) != paired_count or count(velocity.get("pixel_count")) != paired_count:
            raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 temporalCoherence/velocity paired count 不一致。")
        for side in ("no", "corrected"):
            side_velocity = velocity.get(side) or {}
            for quantile in ("signed_mm_yr", "abs_mm_yr"):
                quantile_values = side_velocity.get(quantile) or {}
                ordered_quantile(quantile_values)
                if count(quantile_values.get("count")) != paired_count:
                    raise WorkerError("MINTPY_QUALITY_CONTRACT_INVALID", "PASS verdict 的 velocity quantile count 不一致。")


def _quality_provenance(
    base_mode: str,
    corrected_mode: str,
    base_observed_modes: list[str] | None = None,
    corrected_observed_modes: list[str] | None = None,
    corrected_inputs_distinct: bool = False,
    signal_mask: str | None = None,
    base_timeseries_mode: str = "",
    base_velocity_mode: str = "",
    corrected_timeseries_mode: str = "",
    corrected_velocity_mode: str = "",
) -> dict[str, Any]:
    return {
        "base_mode": base_mode,
        "corrected_mode": corrected_mode,
        "base_observed_modes": base_observed_modes or [],
        "corrected_observed_modes": corrected_observed_modes or [],
        "corrected_inputs_distinct": bool(corrected_inputs_distinct),
        "signal_mask": signal_mask,
        "base_timeseries_mode": base_timeseries_mode,
        "base_velocity_mode": base_velocity_mode,
        "corrected_timeseries_mode": corrected_timeseries_mode,
        "corrected_velocity_mode": corrected_velocity_mode,
    }


def _failed_mode_quality_verdict(
    base_mode: str,
    corrected_mode: str,
    code: str,
    message: str,
    **details: Any,
) -> dict[str, Any]:
    return _seal_mode_quality_verdict(
        {
            "contract_version": MODE_QUALITY_CONTRACT_VERSION,
            "schema_version": MODE_QUALITY_CONTRACT_VERSION,
            "base_mode": base_mode,
            "corrected_mode": corrected_mode,
            "mode": corrected_mode,
            "comparison_scope": "no_vs_corrected_mintpy_products",
            "status": "FAIL",
            "verdict_id": "",
            "provenance": _quality_provenance(base_mode, corrected_mode),
            "reasons": [_quality_reason(code, "FAIL", message, **details)],
            "metrics": {},
            "thresholds": MODE_QUALITY_THRESHOLDS,
            "inputs": {},
        }
    )


def _validate_mode_contract(cfg: dict[str, Any]) -> tuple[str, str]:
    for field in ("base_mode", "corrected_mode"):
        if not str(cfg.get(field) or "").strip():
            raise WorkerError("MINTPY_QUALITY_MODE_MISSING", f"质量比较缺少必需模式: {field}", {"field": field})
    base_mode = _normalize_quality_mode(cfg.get("base_mode"), "base_mode")
    corrected_mode = _normalize_quality_mode(cfg.get("corrected_mode"), "corrected_mode")
    return base_mode, corrected_mode


def classify_mode_quality(
    metrics: dict[str, Any],
    base_mode: str,
    corrected_mode: str,
    thresholds: dict[str, float] | None = None,
) -> tuple[str, list[dict[str, Any]]]:
    """Classify already-computed metrics using explicit, inspectable rules."""
    base_mode = _normalize_quality_mode(base_mode, "base_mode")
    corrected_mode = _normalize_quality_mode(corrected_mode, "corrected_mode")
    th = {**MODE_QUALITY_THRESHOLDS, **(thresholds or {})}
    reasons: list[dict[str, Any]] = []
    has_fail = False

    def add(severity: str, code: str, message: str, **details: Any) -> None:
        nonlocal has_fail
        has_fail = has_fail or severity == "FAIL"
        reasons.append(_quality_reason(code, severity, message, **details))

    if base_mode != "no":
        add(
            "FAIL",
            "INVALID_BASE_MODE",
            f"质量比较基线必须为 no，当前为 {base_mode}；已校正基线不能冒充未改正基线。",
            base_mode=base_mode,
        )
    if corrected_mode != "no" and corrected_mode == base_mode:
        add(
            "FAIL",
            "CORRECTED_MODE_NOT_DISTINCT",
            f"校正模式 {corrected_mode} 与基线模式相同，禁止把基线冒充校正模式。",
            base_mode=base_mode,
            corrected_mode=corrected_mode,
        )

    stable = metrics.get("stable_rms") or {}
    stable_count = int(stable.get("pixel_count") or 0)
    if stable_count < int(th["minimum_stable_pixels"]):
        add(
            "RISK",
            "STABLE_REGION_INSUFFICIENT",
            f"稳定区域有效像元不足（{stable_count}），无法可靠评估残差 RMS。",
            pixel_count=stable_count,
            minimum_required=int(th["minimum_stable_pixels"]),
        )
    else:
        median_ratio = stable.get("median_ratio")
        p95_ratio = stable.get("p95_ratio")
        if median_ratio is not None and float(median_ratio) >= float(th["stable_rms_fail_median_ratio"]):
            add(
                "FAIL",
                "STABLE_RMS_SEVERE_DEGRADATION",
                f"稳定区域 RMS 中位数严重恶化至未改正的 {float(median_ratio):.2f} 倍。",
                ratio=float(median_ratio),
            )
        elif median_ratio is not None and float(median_ratio) > float(th["stable_rms_warn_ratio"]):
            add(
                "RISK",
                "STABLE_RMS_MEDIAN_WORSE",
                f"稳定区域 RMS 中位数恶化超过 10%（{float(median_ratio):.3f} 倍）。",
                ratio=float(median_ratio),
            )
        if p95_ratio is not None and float(p95_ratio) >= float(th["stable_rms_fail_p95_ratio"]):
            add(
                "FAIL",
                "STABLE_RMS_P95_SEVERE_DEGRADATION",
                f"稳定区域 RMS P95 严重恶化至未改正的 {float(p95_ratio):.2f} 倍。",
                ratio=float(p95_ratio),
            )
        elif p95_ratio is not None and float(p95_ratio) > float(th["stable_rms_warn_ratio"]):
            add(
                "RISK",
                "STABLE_RMS_P95_WORSE",
                f"稳定区域 RMS P95 恶化超过 10%（{float(p95_ratio):.3f} 倍）。",
                ratio=float(p95_ratio),
            )

    dem = metrics.get("dem_correlation") or {}
    dem_no = dem.get("no")
    dem_corr = dem.get("corrected")
    if dem_no is None or dem_corr is None:
        add("RISK", "DEM_CORRELATION_UNAVAILABLE", "缺少有效 DEM/速度样本，无法确认高程相关误差变化。")
    else:
        magnitude_delta = dem.get("magnitude_delta")
        abs_corr = abs(float(dem_corr))
        if magnitude_delta is None:
            add("RISK", "DEM_CORRELATION_CHANGE_UNAVAILABLE", "无法计算 DEM 绝对相关变化。")
        elif float(magnitude_delta) >= float(th["dem_correlation_fail_magnitude_increase"]) and abs_corr >= float(th["dem_correlation_fail_abs"]):
            add(
                "FAIL",
                "DEM_CORRELATION_SEVERE_INCREASE",
                f"DEM 绝对相关显著升高（Δ|r|={float(magnitude_delta):.3f}，改正后 |r|={abs_corr:.3f}）。",
                magnitude_delta=float(magnitude_delta),
                corrected_abs=abs_corr,
            )
        elif float(magnitude_delta) >= float(th["dem_correlation_min_magnitude_increase"]) and abs_corr >= float(th["dem_correlation_min_abs"]):
            add(
                "RISK",
                "DEM_CORRELATION_INCREASE",
                f"DEM 绝对相关显著升高（Δ|r|={float(magnitude_delta):.3f}，改正后 |r|={abs_corr:.3f}）。",
                magnitude_delta=float(magnitude_delta),
                corrected_abs=abs_corr,
            )

    valid = metrics.get("valid_pixels") or {}
    valid_ratio = valid.get("retention_ratio")
    if valid_ratio is None:
        add("RISK", "VALID_PIXEL_RETENTION_UNAVAILABLE", "无法计算有效像元保留率。")
    else:
        ratio = float(valid_ratio)
        if ratio < float(th["retention_fail_min"]) or ratio > float(th["retention_fail_max"]):
            add("FAIL", "VALID_PIXEL_SIGNAL_SEVERE_CHANGE", f"有效像元保留率严重异常（{ratio:.1%}）。", ratio=ratio)
        elif ratio < float(th["retention_min"]) or ratio > float(th["retention_max"]):
            add("RISK", "VALID_PIXEL_RETENTION_OUT_OF_RANGE", f"有效像元保留率超出 80–120%（{ratio:.1%}）。", ratio=ratio)

    signal = metrics.get("high_signal_retention") or {}
    signal_count = int(signal.get("pixel_count") or 0)
    paired_count = int(signal.get("paired_pixel_count") or 0)
    if signal.get("verification_status") == "UNVERIFIED" or str(signal.get("method") or "") == "mask_required":
        add("RISK", "SIGNAL_RETENTION_UNVERIFIED", "未提供 fault/high-signal 掩膜，信号保留未验证，不能判定为 PASS。")
    elif paired_count < int(th["high_signal_min_pixels"]):
        add(
            "RISK",
            "HIGH_SIGNAL_PAIRED_SAMPLE_INSUFFICIENT",
            f"高速信号 paired 样本不足（{paired_count}），无法可靠评估保留率。",
            pixel_count=paired_count,
            minimum_required=int(th["high_signal_min_pixels"]),
        )
    elif signal_count < int(th["high_signal_min_pixels"]):
        add(
            "RISK",
            "HIGH_SIGNAL_SAMPLE_INSUFFICIENT",
            f"高速信号掩膜内有效像元不足（{signal_count}），无法可靠评估保留率。",
            pixel_count=signal_count,
            minimum_required=int(th["high_signal_min_pixels"]),
        )
    else:
        signal_ratio = signal.get("retention_ratio")
        if signal_ratio is None:
            add("RISK", "HIGH_SIGNAL_RETENTION_UNAVAILABLE", "高速信号保留率无法计算。")
        else:
            ratio = float(signal_ratio)
            if ratio < float(th["retention_fail_min"]) or ratio > float(th["retention_fail_max"]):
                add("FAIL", "HIGH_SIGNAL_SEVERE_CHANGE", f"高速信号保留率严重异常（{ratio:.1%}）。", ratio=ratio)
            elif ratio < float(th["retention_min"]) or ratio > float(th["retention_max"]):
                add("RISK", "HIGH_SIGNAL_RETENTION_OUT_OF_RANGE", f"高速信号保留率超出 80–120%（{ratio:.1%}）。", ratio=ratio)
        field_corr = signal.get("field_correlation")
        if field_corr is None:
            add("RISK", "HIGH_SIGNAL_FIELD_CORRELATION_UNAVAILABLE", "高速信号空间场相关无法计算，信号保留未验证。")
        elif float(field_corr) < float(th["high_signal_field_correlation_min"]):
            add(
                "RISK",
                "HIGH_SIGNAL_FIELD_DECORRELATED",
                f"高速信号空间场相关过低（r={float(field_corr):.3f}）。",
                correlation=float(field_corr),
            )

    return ("FAIL" if has_fail else ("RISK" if reasons else "PASS"), reasons)


def mode_quality(cfg: dict[str, Any]) -> dict[str, Any]:
    """Compare no/corrected MintPy time series and velocity on shared masks."""
    import h5py
    import numpy as np

    required = (
        "base_mode",
        "corrected_mode",
        "no_timeseries",
        "no_velocity",
        "corrected_timeseries",
        "corrected_velocity",
        "geometry",
        "temporal_coherence",
    )
    for key in required:
        if not str(cfg.get(key) or "").strip():
            raise WorkerError("MINTPY_QUALITY_INPUT_MISSING", f"质量比较缺少输入: {key}", {"field": key})
    no_ts_path = Path(cfg["no_timeseries"])
    no_vel_path = Path(cfg["no_velocity"])
    corr_ts_path = Path(cfg["corrected_timeseries"])
    corr_vel_path = Path(cfg["corrected_velocity"])
    geom_path = Path(cfg["geometry"])
    tcoh_path = Path(cfg["temporal_coherence"])
    for path in (no_ts_path, no_vel_path, corr_ts_path, corr_vel_path, geom_path, tcoh_path):
        if not path.is_file():
            raise WorkerError("MINTPY_QUALITY_INPUT_MISSING", f"质量比较输入文件不存在: {path}", {"path": str(path)})

    thresholds = {**MODE_QUALITY_THRESHOLDS, **{k: float(v) for k, v in (cfg.get("thresholds") or {}).items()}}
    base_mode, corrected_mode = _validate_mode_contract(cfg)
    if base_mode != "no":
        return _failed_mode_quality_verdict(
            base_mode,
            corrected_mode,
            "INVALID_BASE_MODE",
            f"质量比较基线必须为 no，当前为 {base_mode}；已校正基线不能冒充未改正基线。",
        )
    same_inputs = no_ts_path.resolve() == corr_ts_path.resolve() and no_vel_path.resolve() == corr_vel_path.resolve()
    if corrected_mode != "no" and same_inputs:
        return _failed_mode_quality_verdict(
            base_mode,
            corrected_mode,
            "CORRECTED_MODE_INPUT_MISMATCH",
            f"校正模式 {corrected_mode} 使用了与未改正基线相同的输入，禁止把基线冒充校正模式。",
        )
    no_attrs = _read_quality_mode_attrs(no_ts_path)
    no_vel_attrs = _read_quality_mode_attrs(no_vel_path)
    corr_attrs = _read_quality_mode_attrs(corr_ts_path)
    corr_vel_attrs = _read_quality_mode_attrs(corr_vel_path)
    no_attr_modes = {v for v in (*no_attrs.values(), *no_vel_attrs.values()) if v}
    corr_attr_modes = {v for v in (*corr_attrs.values(), *corr_vel_attrs.values()) if v}
    if no_attrs.get("timeseries") != "no" or no_vel_attrs.get("velocity") != "no":
        return _failed_mode_quality_verdict(
            base_mode,
            corrected_mode,
            "BASE_MODE_PROVENANCE_MISSING",
            "未改正基线时间序列与速度文件必须同时标注 EOSTAGE_TROPO=no。",
            observed_modes=sorted(no_attr_modes),
            timeseries_mode=no_attrs.get("timeseries"),
            velocity_mode=no_vel_attrs.get("velocity"),
        )
    if no_attr_modes != {"no"}:
        return _failed_mode_quality_verdict(
            base_mode,
            corrected_mode,
            "BASE_MODE_PROVENANCE_MISMATCH",
            "未改正基线文件带有非 no 的改正来源标记。",
            observed_modes=sorted(no_attr_modes),
        )
    if corrected_mode == "no":
        if corr_attrs.get("timeseries") != "no" or corr_vel_attrs.get("velocity") != "no":
            return _failed_mode_quality_verdict(
                base_mode,
                corrected_mode,
                "CORRECTED_MODE_PROVENANCE_MISSING" if not corr_attr_modes else "CORRECTED_MODE_PROVENANCE_MISMATCH",
                "no 改正产物必须同时标注 EOSTAGE_TROPO=no。",
                observed_modes=sorted(corr_attr_modes),
                timeseries_mode=corr_attrs.get("timeseries"),
                velocity_mode=corr_vel_attrs.get("velocity"),
            )
        if corr_attr_modes and corr_attr_modes != {"no"}:
            return _failed_mode_quality_verdict(
                base_mode,
                corrected_mode,
                "CORRECTED_MODE_PROVENANCE_MISMATCH",
                "改正模式为 no，但改正产物带有其他对流层改正来源标记。",
                observed_modes=sorted(corr_attr_modes),
            )
    elif corr_attr_modes != {corrected_mode} or corr_attrs.get("timeseries") != corrected_mode or corr_vel_attrs.get("velocity") != corrected_mode:
        return _failed_mode_quality_verdict(
            base_mode,
            corrected_mode,
            "CORRECTED_MODE_PROVENANCE_MISMATCH",
            f"校正模式 {corrected_mode} 必须在改正时间序列与速度文件中同时存在且一致。",
            observed_modes=sorted(corr_attr_modes),
            timeseries_mode=corr_attrs.get("timeseries"),
            velocity_mode=corr_vel_attrs.get("velocity"),
        )

    with h5py.File(no_ts_path, "r") as f:
        dates = [attr_to_str(d) for d in f["date"][:]]
    with h5py.File(corr_ts_path, "r") as f:
        corr_dates = [attr_to_str(d) for d in f["date"][:]]
    if dates != corr_dates:
        raise WorkerError("MINTPY_QUALITY_DATE_MISMATCH", "未改正与改正后时间序列历元不一致。", {"no": dates, "corrected": corr_dates})

    no_vel, _ = _read_quality_dataset(no_vel_path, ("velocity",))
    corr_vel, _ = _read_quality_dataset(corr_vel_path, ("velocity",))
    tcoh, _ = _read_quality_dataset(tcoh_path, ("temporalCoherence",))
    dem, _ = _read_quality_dataset(geom_path, ("height",))
    if no_vel.ndim != 2 or corr_vel.shape != no_vel.shape or tcoh.shape != no_vel.shape or dem.shape != no_vel.shape:
        raise WorkerError(
            "MINTPY_QUALITY_SHAPE_MISMATCH",
            "质量比较要求速度、DEM 与时序相干性严格同网格。",
            {
                "no_velocity_shape": list(no_vel.shape),
                "corrected_velocity_shape": list(corr_vel.shape),
                "temporal_coherence_shape": list(tcoh.shape),
                "geometry_shape": list(dem.shape),
            },
        )
    no_vel_mm = np.asarray(no_vel, dtype=np.float64) * 1000.0
    corr_vel_mm = np.asarray(corr_vel, dtype=np.float64) * 1000.0

    mask_path_raw = str(cfg.get("mask") or "").strip()
    if mask_path_raw:
        mask_arr, _ = _read_quality_dataset(Path(mask_path_raw), ("mask", "temporalCoherence"))
        common_mask = np.asarray(mask_arr, dtype=bool)
    else:
        common_mask = np.isfinite(tcoh) & (tcoh >= float(cfg.get("temporal_coherence_threshold", 0.7)))
    if common_mask.shape != no_vel.shape:
        raise WorkerError("MINTPY_QUALITY_SHAPE_MISMATCH", "质量比较掩膜与速度场尺寸不一致。")

    stable_mask = (
        common_mask
        & np.isfinite(no_vel_mm)
        & np.isfinite(corr_vel_mm)
        & np.isfinite(tcoh)
        & (tcoh >= float(thresholds["stable_coherence_min"]))
        & (np.abs(no_vel_mm) <= float(thresholds["stable_velocity_max_mm_yr"]))
    )
    no_stable_rms = _stable_residual_rms_mm(no_ts_path, stable_mask, dates)
    corr_stable_rms = _stable_residual_rms_mm(corr_ts_path, stable_mask, dates)
    paired_stable = np.isfinite(no_stable_rms) & np.isfinite(corr_stable_rms)
    no_stable_rms = no_stable_rms[paired_stable]
    corr_stable_rms = corr_stable_rms[paired_stable]
    common_count = int(no_stable_rms.size)
    if common_count:
        no_median = float(np.median(no_stable_rms))
        corr_median = float(np.median(corr_stable_rms))
        no_p95 = float(np.percentile(no_stable_rms, 95.0))
        corr_p95 = float(np.percentile(corr_stable_rms, 95.0))
    else:
        no_median = corr_median = no_p95 = corr_p95 = None

    valid_no = common_mask & np.isfinite(no_vel_mm)
    valid_corr = common_mask & np.isfinite(corr_vel_mm)
    paired = valid_no & valid_corr & np.isfinite(tcoh)
    no_count = int(np.sum(valid_no))
    corr_count = int(np.sum(valid_corr))

    dem_no_corr = _pearson_xy(no_vel_mm[paired], dem[paired])
    dem_corr_corr = _pearson_xy(corr_vel_mm[paired], dem[paired])
    dem_signed_delta = None if dem_no_corr is None or dem_corr_corr is None else float(dem_corr_corr - dem_no_corr)
    dem_magnitude_delta = (
        None
        if dem_no_corr is None or dem_corr_corr is None
        else float(abs(dem_corr_corr) - abs(dem_no_corr))
    )

    signal_mask_raw = str(cfg.get("signal_mask") or cfg.get("fault_mask") or "").strip()
    signal_mask = None
    if signal_mask_raw:
        signal_mask, _ = _read_quality_dataset(Path(signal_mask_raw), ("mask", "fault_mask", "high_signal"))
        signal_mask = np.asarray(signal_mask, dtype=bool)
        if signal_mask.shape != no_vel.shape:
            raise WorkerError("MINTPY_QUALITY_SHAPE_MISMATCH", "fault/high-signal 掩膜与速度场尺寸不一致。")

    high_signal: dict[str, Any] = {
        "method": "mask_required",
        "verification_status": "UNVERIFIED",
        "mask_path": signal_mask_raw or None,
        "paired_pixel_count": int(np.sum(paired)),
        "pixel_count": 0,
        "no_median_abs_mm_yr": None,
        "corrected_median_abs_mm_yr": None,
        "retention_ratio": None,
        "field_correlation": None,
    }
    if signal_mask is None:
        pass
    elif int(np.sum(paired)) < int(thresholds["high_signal_min_pixels"]):
        high_signal["verification_status"] = "INSUFFICIENT_PAIRED_SAMPLE"
    else:
        high_mask = signal_mask & paired
        high_count = int(np.sum(high_mask))
        high_signal["method"] = "provided_fault_or_high_signal_mask"
        high_signal["pixel_count"] = high_count
        if high_count < int(thresholds["high_signal_min_pixels"]):
            high_signal["verification_status"] = "INSUFFICIENT_MASK_SAMPLE"
        else:
            high_no = np.abs(no_vel_mm[high_mask])
            high_corr = np.abs(corr_vel_mm[high_mask])
            no_high_median = float(np.median(high_no)) if high_no.size else None
            corr_high_median = float(np.median(high_corr)) if high_corr.size else None
            retention = None
            if no_high_median is not None and no_high_median > 1e-9 and corr_high_median is not None:
                retention = float(corr_high_median / no_high_median)
            field_correlation = _pearson_xy(no_vel_mm[high_mask], corr_vel_mm[high_mask])
            high_signal.update(
                {
                    "verification_status": "VERIFIED" if retention is not None and field_correlation is not None else "INCOMPLETE",
                    "no_median_abs_mm_yr": round(no_high_median, 6) if no_high_median is not None else None,
                    "corrected_median_abs_mm_yr": round(corr_high_median, 6) if corr_high_median is not None else None,
                    "retention_ratio": round(retention, 6) if retention is not None else None,
                    "field_correlation": round(field_correlation, 6) if field_correlation is not None else None,
                }
            )

    def velocity_summary(values: Any, mask: Any) -> dict[str, Any]:
        signed = _quality_quantiles(values[mask])
        absolute = _quality_quantiles(np.abs(values[mask]))
        return {
            "signed_mm_yr": signed,
            "abs_mm_yr": absolute,
            "p05_mm_yr": signed["p05"],
            "p50_mm_yr": signed["p50"],
            "p95_mm_yr": signed["p95"],
            "abs_p50_mm_yr": absolute["p50"],
            "abs_p95_mm_yr": absolute["p95"],
        }

    stable_floor = max(float(thresholds["stable_rms_zero_floor_mm"]), 1e-9)
    metrics: dict[str, Any] = {
        "stable_rms": {
            "pixel_count": common_count,
            "definition": "temporal coherence >= 0.8 and abs(no velocity) <= 1 mm/yr; per-pixel linear detrended RMS",
            "no_median_mm": round(no_median, 6) if no_median is not None else None,
            "corrected_median_mm": round(corr_median, 6) if corr_median is not None else None,
            "no_p95_mm": round(no_p95, 6) if no_p95 is not None else None,
            "corrected_p95_mm": round(corr_p95, 6) if corr_p95 is not None else None,
            "median_ratio": round(corr_median / max(no_median, stable_floor), 6) if no_median is not None and corr_median is not None else None,
            "p95_ratio": round(corr_p95 / max(no_p95, stable_floor), 6) if no_p95 is not None and corr_p95 is not None else None,
        },
        "dem_correlation": {
            "method": "pearson_velocity_vs_height_on_shared_paired_mask",
            "pixel_count": int(np.sum(paired)),
            "no": round(dem_no_corr, 6) if dem_no_corr is not None else None,
            "corrected": round(dem_corr_corr, 6) if dem_corr_corr is not None else None,
            "signed_delta": round(dem_signed_delta, 6) if dem_signed_delta is not None else None,
            "magnitude_delta": round(dem_magnitude_delta, 6) if dem_magnitude_delta is not None else None,
            "absolute_change": round(abs(dem_magnitude_delta), 6) if dem_magnitude_delta is not None else None,
        },
        "valid_pixels": {
            "no": no_count,
            "corrected": corr_count,
            "paired": int(np.sum(paired)),
            "retention_ratio": round(corr_count / no_count, 6) if no_count > 0 else None,
        },
        "high_signal_retention": high_signal,
        "temporal_coherence": {
            **_quality_quantiles(tcoh[paired]),
            "mask": "shared_finite_paired_velocity_mask",
            "pixel_count": int(np.sum(paired)),
        },
        "velocity": {
            "mask": "shared_finite_paired_velocity_mask",
            "pixel_count": int(np.sum(paired)),
            "no": velocity_summary(no_vel_mm, paired),
            "corrected": velocity_summary(corr_vel_mm, paired),
        },
    }
    paired_count = int(np.sum(paired))
    temporal_count = int(metrics["temporal_coherence"].get("count") or 0)
    velocity_count = int(metrics["velocity"].get("pixel_count") or 0)
    if temporal_count != paired_count or velocity_count != paired_count:
        return _failed_mode_quality_verdict(
            base_mode,
            corrected_mode,
            "QUALITY_MASK_COUNT_MISMATCH",
            "temporalCoherence/velocity 的实际有限样本数与 paired mask 不一致。",
            paired_pixel_count=paired_count,
            temporal_coherence_count=temporal_count,
            velocity_count=velocity_count,
        )
    status, reasons = classify_mode_quality(metrics, base_mode, corrected_mode, thresholds)
    if status == "PASS" and not mask_path_raw:
        status = "RISK"
        reasons.append(_quality_reason("VALID_MASK_UNAVAILABLE", "RISK", "未提供显式有效像元掩膜，不能判定为 PASS。"))
    return _seal_mode_quality_verdict(
        {
            "contract_version": MODE_QUALITY_CONTRACT_VERSION,
            "schema_version": MODE_QUALITY_CONTRACT_VERSION,
            "base_mode": base_mode,
            "corrected_mode": corrected_mode,
            "mode": corrected_mode,
            "comparison_scope": "no_vs_corrected_mintpy_products",
            "status": status,
            "reasons": reasons,
            "provenance": _quality_provenance(
                base_mode,
                corrected_mode,
                sorted(no_attr_modes),
                sorted(corr_attr_modes),
                not same_inputs,
                signal_mask_raw or None,
                no_attrs.get("timeseries", ""),
                no_vel_attrs.get("velocity", ""),
                corr_attrs.get("timeseries", ""),
                corr_vel_attrs.get("velocity", ""),
            ),
            "metrics": metrics,
            "thresholds": thresholds,
            "inputs": {
                "no_timeseries": str(no_ts_path),
                "no_velocity": str(no_vel_path),
                "corrected_timeseries": str(corr_ts_path),
                "corrected_velocity": str(corr_vel_path),
                "geometry": str(geom_path),
                "temporal_coherence": str(tcoh_path),
                "mask": mask_path_raw or None,
                "signal_mask": signal_mask_raw or None,
            },
        }
    )


def persist_mode_quality_verdict(mintpy_dir: Path, verdict: dict[str, Any]) -> None:
    validate_mode_quality_verdict(verdict)
    target = mintpy_dir / ".eostage" / "mode_quality.json"
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp = target.with_name(f".{target.name}.{os.getpid()}.tmp")
    tmp.write_text(json.dumps(verdict, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, target)


def _h5_has_tropo_mode(path: Path, expected: str) -> bool:
    if not path.is_file():
        return False
    try:
        return _read_quality_mode_attrs(path).get("timeseries") == expected
    except Exception:
        return False


def resolve_no_quality_files(mintpy_dir: Path) -> tuple[Path | None, Path | None]:
    # New runs always materialize a baseline with the same reference, deramp
    # and topographic-residual settings as the corrected result.  Older
    # products remain readable, but timeseries_base.h5 is accepted only when
    # its own provenance explicitly says it is the uncorrected stack.
    no_ts = next(
        (
            p
            for p in (
                mintpy_dir / NO_BASELINE_TIMESERIES,
                mintpy_dir / NO_BASELINE_SOURCE,
            )
            if _h5_has_tropo_mode(p, "no")
        ),
        None,
    )
    if no_ts is None:
        no_ts = next(
            (
                p
                for p in (
                    mintpy_dir / "timeseries_SET_ramp_demErr.h5",
                    mintpy_dir / "timeseries_SET_ramp.h5",
                    mintpy_dir / "timeseries_demErr.h5",
                    mintpy_dir / "timeseries_ramp.h5",
                    mintpy_dir / "timeseries.h5",
                )
                if p.is_file()
            ),
            None,
        )
    if no_ts is None and _h5_has_tropo_mode(mintpy_dir / "timeseries_base.h5", "no"):
        no_ts = mintpy_dir / "timeseries_base.h5"

    generated_vel = mintpy_dir / NO_BASELINE_VELOCITY
    if _h5_has_tropo_mode(generated_vel, "no"):
        no_vel: Path | None = generated_vel
    else:
        legacy_vel = mintpy_dir / "velocity.h5"
        no_vel = legacy_vel if legacy_vel.is_file() else None
    return no_ts, no_vel


def resolve_query_quality_modes(
    mintpy_dir: Path,
    timeseries_path: Path,
    velocity_path: Path,
    timeseries_attrs: dict[str, Any],
    velocity_attrs: dict[str, Any],
) -> tuple[str, str, str | None]:
    marker_path = mintpy_dir / PIPELINE_TROPO_MARKER
    marker_mode = marker_path.read_text(encoding="utf-8").strip().lower() if marker_path.is_file() else ""
    # The comparison baseline is always the preserved pre-troposphere stack,
    # never the pipeline's corrected timeseries_base.h5.
    base_mode = "no" if marker_mode in MODE_QUALITY_MODES else "unknown"
    ts_mode = str(timeseries_attrs.get("EOSTAGE_TROPO") or "").strip().lower()
    vel_mode = str(velocity_attrs.get("EOSTAGE_TROPO") or "").strip().lower()
    is_derived_result = timeseries_path.name == "timeseries_corrected.h5" or velocity_path.name == "velocity_corrected.h5"
    if is_derived_result:
        if not ts_mode or not vel_mode:
            return base_mode, "unknown", "CORRECTED_MODE_PROVENANCE_MISSING"
        if ts_mode != vel_mode:
            return base_mode, ts_mode, "CORRECTED_MODE_PROVENANCE_MISMATCH"
        corrected_mode = ts_mode
    else:
        if ts_mode and vel_mode and ts_mode != vel_mode:
            return base_mode, ts_mode, "CORRECTED_MODE_PROVENANCE_MISMATCH"
        corrected_mode = ts_mode or vel_mode or marker_mode or "unknown"
    if base_mode == "unknown":
        return base_mode, corrected_mode, "BASE_MODE_PROVENANCE_MISSING"
    if corrected_mode == "unknown":
        return base_mode, corrected_mode, "CORRECTED_MODE_PROVENANCE_MISSING"
    return base_mode, corrected_mode, None


def _mode_quality_context_path(mintpy_dir: Path) -> Path:
    return mintpy_dir / ".eostage" / MODE_QUALITY_CONTEXT_FILENAME


def _quality_file_signature(path: Path) -> list[int] | None:
    if not path.is_file():
        return None
    stat = path.stat()
    return [int(stat.st_size), int(stat.st_mtime_ns)]


def persist_mode_quality_context(
    mintpy_dir: Path,
    verdict: dict[str, Any],
    temporal_coherence_threshold: float,
    signal_mask: Path | None,
) -> None:
    inputs = verdict.get("inputs") or {}
    signatures = {
        key: _quality_file_signature(Path(value))
        for key, value in inputs.items()
        if isinstance(value, str) and value.strip()
    }
    context = {
        "schema_version": 1,
        "base_mode": verdict.get("base_mode"),
        "corrected_mode": verdict.get("corrected_mode"),
        "temporal_coherence_threshold": float(temporal_coherence_threshold),
        "signal_mask": str(signal_mask) if signal_mask else None,
        "thresholds": verdict.get("thresholds") or {},
        "inputs": inputs,
        "file_signatures": signatures,
    }
    target = _mode_quality_context_path(mintpy_dir)
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp = target.with_name(f".{target.name}.{os.getpid()}.tmp")
    tmp.write_text(json.dumps(context, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, target)


def load_mode_quality_context(mintpy_dir: Path) -> dict[str, Any] | None:
    path = _mode_quality_context_path(mintpy_dir)
    if not path.is_file():
        return None
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return None
    return value if isinstance(value, dict) and value.get("schema_version") == 1 else None


def reusable_mode_quality_verdict(
    mintpy_dir: Path,
    corrected_timeseries: Path,
    corrected_velocity: Path,
) -> dict[str, Any] | None:
    """Return the canonical verdict only while its exact products are active."""
    canonical_path = mintpy_dir / ".eostage" / "mode_quality.json"
    if not canonical_path.is_file():
        return None
    try:
        verdict = json.loads(canonical_path.read_text(encoding="utf-8"))
        validate_mode_quality_verdict(verdict)
    except Exception:
        return None
    inputs = verdict.get("inputs") or {}
    if not inputs.get("corrected_timeseries") or not inputs.get("corrected_velocity"):
        return None
    try:
        same_products = (
            Path(inputs["corrected_timeseries"]).resolve() == corrected_timeseries.resolve()
            and Path(inputs["corrected_velocity"]).resolve() == corrected_velocity.resolve()
        )
    except Exception:
        same_products = False
    if not same_products:
        return None
    context = load_mode_quality_context(mintpy_dir)
    if context is None:
        # Legacy canonical verdicts predate the context sidecar.  Reuse them
        # rather than silently reevaluating with a different default threshold.
        return verdict
    expected_signatures = context.get("file_signatures") or {}
    for key, expected in expected_signatures.items():
        value = inputs.get(key)
        if not isinstance(value, str) or not value:
            continue
        if _quality_file_signature(Path(value)) != expected:
            return None
    return verdict


def production_mode_quality(
    mintpy_dir: Path,
    corrected_timeseries: Path,
    corrected_velocity: Path,
    base_mode: str,
    corrected_mode: str,
    temporal_coherence_threshold: float = 0.7,
    signal_mask: Path | None = None,
) -> dict[str, Any]:
    base_mode = _normalize_quality_mode(base_mode, "base_mode")
    corrected_mode = _normalize_quality_mode(corrected_mode, "corrected_mode")
    no_ts, no_vel = resolve_no_quality_files(mintpy_dir)
    geom = locate_geometry_file(mintpy_dir)
    tcoh = mintpy_dir / "temporalCoherence.h5"
    mask = mintpy_dir / "derived" / "mask_temp_coh.h5"
    if not mask.is_file():
        mask = mintpy_dir / "maskTempCoh.h5"
    missing = [name for name, path in (
        ("no_timeseries", no_ts),
        ("no_velocity", no_vel),
        ("geometry", geom),
        ("temporal_coherence", tcoh if tcoh.is_file() else None),
    ) if path is None]
    if missing:
        verdict = _seal_mode_quality_verdict(
            {
                "contract_version": MODE_QUALITY_CONTRACT_VERSION,
                "schema_version": MODE_QUALITY_CONTRACT_VERSION,
                "base_mode": base_mode,
                "corrected_mode": corrected_mode,
                "mode": corrected_mode,
                "comparison_scope": "no_vs_corrected_mintpy_products",
                "status": "RISK",
                "reasons": [_quality_reason("QUALITY_COMPARISON_INPUT_MISSING", "RISK", "缺少未改正或辅助产物，无法完成质量比较。", missing=missing)],
                "provenance": _quality_provenance(base_mode, corrected_mode, signal_mask=str(signal_mask) if signal_mask else None),
                "metrics": {},
                "thresholds": MODE_QUALITY_THRESHOLDS,
                "inputs": {},
            }
        )
        persist_mode_quality_verdict(mintpy_dir, verdict)
        persist_mode_quality_context(mintpy_dir, verdict, temporal_coherence_threshold, signal_mask)
        return verdict
    try:
        verdict = mode_quality(
            {
                "base_mode": base_mode,
                "corrected_mode": corrected_mode,
                "mode": corrected_mode,
                "no_timeseries": str(no_ts),
                "no_velocity": str(no_vel),
                "corrected_timeseries": str(corrected_timeseries),
                "corrected_velocity": str(corrected_velocity),
                "geometry": str(geom),
                "temporal_coherence": str(tcoh),
                "mask": str(mask) if mask.is_file() else None,
                "signal_mask": str(signal_mask) if signal_mask and signal_mask.is_file() else None,
                "temporal_coherence_threshold": temporal_coherence_threshold,
            }
        )
    except Exception as exc:
        verdict = _seal_mode_quality_verdict(
            {
                "contract_version": MODE_QUALITY_CONTRACT_VERSION,
                "schema_version": MODE_QUALITY_CONTRACT_VERSION,
                "base_mode": base_mode,
                "corrected_mode": corrected_mode,
                "mode": corrected_mode,
                "comparison_scope": "no_vs_corrected_mintpy_products",
                "status": "RISK",
                "reasons": [
                    _quality_reason(
                        exc.code if isinstance(exc, WorkerError) else "QUALITY_EVALUATION_FAILED",
                        "RISK",
                        exc.message if isinstance(exc, WorkerError) else str(exc),
                        **(exc.detail if isinstance(exc, WorkerError) and exc.detail else {}),
                    )
                ],
                "provenance": _quality_provenance(base_mode, corrected_mode, signal_mask=str(signal_mask) if signal_mask else None),
                "metrics": {},
                "thresholds": MODE_QUALITY_THRESHOLDS,
                "inputs": {},
            }
        )
    persist_mode_quality_verdict(mintpy_dir, verdict)
    persist_mode_quality_context(mintpy_dir, verdict, temporal_coherence_threshold, signal_mask)
    return verdict


def mode_apply_corrections(cfg: dict[str, Any]) -> dict[str, Any]:
    """Apply reversible processing and materialize a matching true-no baseline."""
    import copy

    mintpy_dir = Path(cfg["mintpy_dir"])
    marker_path = mintpy_dir / PIPELINE_TROPO_MARKER
    if not marker_path.is_file():
        raise WorkerError(
            "MINTPY_BASE_MODE_PROVENANCE_MISSING",
            "应用校正前缺少 .eostage_pipeline_tropo 来源标记，禁止回退为 no。",
        )
    pipeline_tropo = _normalize_quality_mode(marker_path.read_text(encoding="utf-8").strip(), "base_mode")
    requested_mode = _normalize_quality_mode(cfg.get("troposphere") or "no", "corrected_mode")

    corrected_cfg = copy.deepcopy(cfg)
    corrected_cfg["_skip_quality"] = True
    report = _mode_apply_corrections_core(corrected_cfg)

    baseline_cfg = copy.deepcopy(cfg)
    baseline_cfg.update(
        {
            "_quality_baseline": True,
            "_skip_quality": True,
            "troposphere": "no",
            "reference_lalo": f"{report['reference_lat']},{report['reference_lon']}",
            "reference_date": report["reference_date"],
        }
    )
    _mode_apply_corrections_core(baseline_cfg)

    signal_mask = Path(cfg["signal_mask"]) if str(cfg.get("signal_mask") or "").strip() else None
    mode_quality_verdict = production_mode_quality(
        mintpy_dir,
        Path(report["timeseries_h5_path"]),
        Path(report["velocity_h5_path"]),
        "no",
        requested_mode,
        float(cfg.get("temporal_coherence_threshold", 0.7)),
        signal_mask,
    )
    report["mode_quality"] = mode_quality_verdict
    report["pipeline_tropo"] = pipeline_tropo
    return report


def _mode_apply_corrections_core(cfg: dict[str, Any]) -> dict[str, Any]:
    import h5py
    import numpy as np

    mintpy_dir = Path(cfg["mintpy_dir"])
    marker_path = mintpy_dir / PIPELINE_TROPO_MARKER
    if not marker_path.is_file():
        raise WorkerError(
            "MINTPY_BASE_MODE_PROVENANCE_MISSING",
            "应用校正前缺少 .eostage_pipeline_tropo 来源标记，禁止回退为 no。",
        )
    pipeline_tropo = _normalize_quality_mode(marker_path.read_text(encoding="utf-8").strip(), "base_mode")
    quality_baseline = bool(cfg.get("_quality_baseline"))
    tropo_mode = "no" if quality_baseline else _normalize_quality_mode(cfg.get("troposphere") or "no", "corrected_mode")
    if quality_baseline:
        base_path = mintpy_dir / NO_BASELINE_SOURCE
        if not base_path.is_file():
            base_path = mintpy_dir / "timeseries.h5"
        output_dir = mintpy_dir / ".eostage"
        output_dir.mkdir(parents=True, exist_ok=True)
        ts_out_path = output_dir / "no_baseline_timeseries.h5"
        vel_out_path = output_dir / "no_baseline_velocity.h5"
        mask_out_path = output_dir / "no_baseline_mask.h5"
    else:
        base_path = mintpy_dir / "timeseries_base.h5"
        if not base_path.is_file():
            fallback = mintpy_dir / "timeseries.h5"
            if fallback.is_file():
                import shutil

                tmp_base = mintpy_dir / ".timeseries_base.h5.tmp"
                shutil.copy2(fallback, tmp_base)
                os.replace(tmp_base, base_path)
                _stamp_h5_tropo(base_path, pipeline_tropo)
            else:
                raise WorkerError("MINTPY_BASE_MISSING", "未找到 timeseries_base.h5，请先运行反演阶段 invert_network。")
        output_dir = mintpy_dir / "derived"
        output_dir.mkdir(parents=True, exist_ok=True)
        ts_out_path = output_dir / "timeseries_corrected.h5"
        vel_out_path = output_dir / "velocity_corrected.h5"
        mask_out_path = output_dir / "mask_temp_coh.h5"
    tmp_ts_out = output_dir / f".{ts_out_path.name}.{os.getpid()}.tmp"
    tmp_vel_out = output_dir / f".{vel_out_path.name}.{os.getpid()}.tmp"
    tmp_mask_out = output_dir / f".{mask_out_path.name}.{os.getpid()}.tmp"

    deramp_mode = str(cfg.get("deramp") or "linear").lower()
    if not quality_baseline and pipeline_tropo != tropo_mode and tropo_mode != "height_correlation":
        raise WorkerError(
            "INSAR_TROPO_MODE_MISMATCH",
            f"当前反演基底已应用 {pipeline_tropo} 对流层改正，不能直接切换为 {tropo_mode}；请重新运行 MintPy 反演。",
            {"pipeline_troposphere": pipeline_tropo, "requested_troposphere": tropo_mode},
        )
    tropo_already_applied = False if quality_baseline else pipeline_tropo == tropo_mode
    topo_res_enabled = bool(cfg.get("topographic_residual", True))
    temp_coh_thresh = float(cfg.get("temporal_coherence_threshold", 0.7))
    memory_budget_mb = float(cfg.get("memory_budget_mb", 3072.0))
    req_ref_lalo = cfg.get("reference_lalo")
    req_ref_date = cfg.get("reference_date")

    warnings: list[str] = []
    if tropo_mode == "height_correlation":
        warnings.append(
            "高程相关大气改正（height_correlation）无法区分对流层分层延迟与真实地形相关形变；在高山峡谷滑坡或火山区域可能误削弱真实形变信号，建议与未改正视图对照。"
        )

    geom_path = locate_geometry_file(mintpy_dir)
    tcoh_path = mintpy_dir / "temporalCoherence.h5"
    signal_mask = Path(cfg["signal_mask"]) if str(cfg.get("signal_mask") or "").strip() else None

    with h5py.File(base_path, "r") as f_base:
        attrs = read_h5_attrs(f_base)
        dates = [attr_to_str(d) for d in f_base["date"][:]]
        bperp = np.array(f_base["bperp"][:], dtype=np.float64) if "bperp" in f_base else np.zeros(len(dates), dtype=np.float64)
        ds_base = f_base["timeseries"]
        n_dates, n_rows, n_cols = ds_base.shape

        if tcoh_path.is_file():
            with h5py.File(tcoh_path, "r") as f_coh:
                temp_coh = np.array(f_coh["temporalCoherence"][:], dtype=np.float32)
        else:
            temp_coh = np.ones((n_rows, n_cols), dtype=np.float32)

        dem_arr = None
        if geom_path is not None and geom_path.is_file():
            with h5py.File(geom_path, "r") as f_geom:
                if "height" in f_geom:
                    dem_arr = np.array(f_geom["height"][:], dtype=np.float32)
        if tropo_mode == "height_correlation" and not tropo_already_applied and dem_arr is None:
            raise WorkerError("MISSING_DEM_GEOMETRY", "开启高程相关大气改正需要 geometryGeo.h5 中的 height 图层")

        valid_mask = np.isfinite(temp_coh) & (temp_coh >= temp_coh_thresh)

        # Resolve reference pixel STRICTLY against base stack
        if req_ref_lalo and str(req_ref_lalo).strip().lower() != "auto":
            try:
                parts = [float(p.strip()) for p in str(req_ref_lalo).split(",")]
            except ValueError:
                raise WorkerError("INVALID_REF_LALO", f"参考点坐标格式应为 'lat,lon'，当前为: {req_ref_lalo}")
            if len(parts) != 2 or not all(math.isfinite(x) for x in parts):
                raise WorkerError("INVALID_REF_LALO", f"参考点坐标格式应为 'lat,lon'，当前为: {req_ref_lalo}")
            ref_y, ref_x, _, _ = lalo_to_row_col(parts[0], parts[1], attrs)
            if not (0 <= ref_y < n_rows and 0 <= ref_x < n_cols):
                raise WorkerError("REF_POINT_OUT_OF_BOUNDS", f"指定参考点 ({parts[0]}, {parts[1]}) 超出栅格边界")
        else:
            ref_y = int(attrs.get("REF_Y", n_rows // 2))
            ref_x = int(attrs.get("REF_X", n_cols // 2))

        ref_series_m = np.array(ds_base[:, ref_y, ref_x], dtype=np.float64)
        if not np.all(np.isfinite(ref_series_m)):
            raise WorkerError("REF_POINT_NODATA", f"参考点像元 ({ref_y}, {ref_x}) 包含 NaN/无效值，请另选高相干稳定像元")
        ref_lat, ref_lon = row_col_to_lalo(ref_y, ref_x, attrs)

        # Resolve reference date index
        if req_ref_date and str(req_ref_date).strip().lower() != "auto":
            ref_d_str = str(req_ref_date).strip()
            if ref_d_str not in dates:
                raise WorkerError("INVALID_REF_DATE", f"参考日期 {ref_d_str} 不在时间序列日期列表内")
            ref_date_idx = dates.index(ref_d_str)
        else:
            existing_rd = str(attrs.get("REF_DATE", "")).strip()
            ref_date_idx = dates.index(existing_rd) if existing_rd in dates else 0
        ref_date_str = dates[ref_date_idx]

        # Decide streaming mode based on memory budget
        est_full_mb = (n_dates * n_rows * n_cols * 4.0 * 3.0) / (1024.0 * 1024.0)
        use_streaming = est_full_mb > memory_budget_mb
        row_block = max(16, int(max(16, (memory_budget_mb * 1024.0 * 1024.0) // max(1, n_dates * n_cols * 16)))) if use_streaming else n_rows

        t_years = np.array(dates_to_decimal_years(dates), dtype=np.float64)
        t_centered = t_years - np.mean(t_years)
        t_denom = float(np.sum(t_centered ** 2)) if n_dates >= 2 else 1.0

        rms_before_list: list[float] = []
        rms_after_list: list[float] = []

        # Create corrected HDF5 atomically using chunked / row-block friendly pipeline
        with h5py.File(tmp_ts_out, "w") as f_out:
            for k, v in attrs.items():
                f_out.attrs[k] = v
            f_out.attrs["REF_Y"] = int(ref_y)
            f_out.attrs["REF_X"] = int(ref_x)
            f_out.attrs["REF_LAT"] = float(ref_lat)
            f_out.attrs["REF_LON"] = float(ref_lon)
            f_out.attrs["REF_DATE"] = ref_date_str
            f_out.attrs["EOSTAGE_DERAMP"] = deramp_mode
            f_out.attrs["EOSTAGE_TROPO"] = tropo_mode
            f_out.attrs["EOSTAGE_TOPO_RES"] = str(topo_res_enabled).lower()

            f_out.create_dataset("date", data=np.array(dates, dtype="S8"))
            f_out.create_dataset("bperp", data=bperp.astype(np.float32))
            ds_corr = f_out.create_dataset(
                "timeseries",
                shape=(n_dates, n_rows, n_cols),
                dtype=np.float32,
                chunks=(1, min(256, n_rows), min(256, n_cols)),
            )

            # Reference date grid computed from immutable base - ref_series_m
            ref_epoch_grid = np.array(ds_base[ref_date_idx, :, :], dtype=np.float64) - ref_series_m[ref_date_idx]

            # Build normalized grid coords once for spatial regressions (deramp / tropo)
            yy_grid, xx_grid = np.mgrid[0:n_rows, 0:n_cols]
            yn = (yy_grid.astype(np.float64) / max(n_rows - 1, 1)) - 0.5
            xn = (xx_grid.astype(np.float64) / max(n_cols - 1, 1)) - 0.5

            # Process epoch by epoch (keeps peak memory <= ~1-2 full 2D grids when streaming!)
            for ti in range(n_dates):
                epoch = np.array(ds_base[ti, :, :], dtype=np.float64) - ref_series_m[ti] - ref_epoch_grid
                epoch_valid = valid_mask & np.isfinite(epoch)
                rms_before_list.append(compute_spatial_rms_mm(epoch, epoch_valid))

                if ti != ref_date_idx:
                    if tropo_mode == "height_correlation" and not tropo_already_applied and dem_arr is not None:
                        tropo_mask = epoch_valid & np.isfinite(dem_arr)
                        if np.sum(tropo_mask) >= 16:
                            hv = dem_arr[tropo_mask].astype(np.float64)
                            dv = epoch[tropo_mask]
                            A_t = np.column_stack([hv, np.ones_like(hv)])
                            coef_t, *_ = np.linalg.lstsq(A_t, dv, rcond=None)
                            finite_dem = np.isfinite(dem_arr)
                            corr_surface = np.zeros_like(epoch)
                            corr_surface[finite_dem] = coef_t[0] * dem_arr[finite_dem] + coef_t[1]
                            epoch[finite_dem] -= corr_surface[finite_dem]
                            epoch -= (epoch[ref_y, ref_x] if np.isfinite(epoch[ref_y, ref_x]) else 0.0)

                    if deramp_mode in ("linear", "quadratic") and np.sum(epoch_valid) >= 16:
                        yv = yn[epoch_valid]
                        xv = xn[epoch_valid]
                        dv = epoch[epoch_valid]
                        if deramp_mode == "linear":
                            A_r = np.column_stack([np.ones_like(xv), xv, yv])
                        else:
                            A_r = np.column_stack([np.ones_like(xv), xv, yv, xv**2, xv * yv, yv**2])
                        coef_r, *_ = np.linalg.lstsq(A_r, dv, rcond=None)
                        if deramp_mode == "linear":
                            ramp = coef_r[0] + coef_r[1] * xn + coef_r[2] * yn
                        else:
                            ramp = (
                                coef_r[0]
                                + coef_r[1] * xn
                                + coef_r[2] * yn
                                + coef_r[3] * (xn**2)
                                + coef_r[4] * (xn * yn)
                                + coef_r[5] * (yn**2)
                            )
                        epoch -= ramp
                        if np.isfinite(epoch[ref_y, ref_x]):
                            epoch -= epoch[ref_y, ref_x]

                ds_corr[ti, :, :] = epoch.astype(np.float32)

            # Row-block topographic residual correction (joint OLS A=[1, t, H(t-t_k), Bperp]) + timeFunc velocity
            vel_arr = np.full((n_rows, n_cols), np.nan, dtype=np.float32)
            vstd_arr = np.full((n_rows, n_cols), np.nan, dtype=np.float32)
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            step_func_date = _parse_non_no_str(cfg.get("step_func_date")) or _parse_non_no_str(
                read_cfg_option(cfg_path, "mintpy.topographicResidual.stepFuncDate")
            )
            time_func_poly = _parse_poly_order(
                cfg.get("time_func_polynomial")
                if cfg.get("time_func_polynomial") is not None
                else read_cfg_option(cfg_path, "mintpy.timeFunc.polynomial")
            )
            time_func_periodic = _parse_non_no_str(cfg.get("time_func_periodic")) or _parse_non_no_str(
                read_cfg_option(cfg_path, "mintpy.timeFunc.periodic")
            )
            time_func_log = _parse_non_no_str(cfg.get("time_func_log")) or _parse_non_no_str(
                read_cfg_option(cfg_path, "mintpy.timeFunc.log")
            )
            used_time_func_terms: list[str] = ["const", "linear"]
            bp_proj = (
                build_dem_error_bp_weights(t_years, bperp, dates, step_func_date)
                if topo_res_enabled
                else None
            )

            for r0 in range(0, n_rows, row_block):
                r1 = min(n_rows, r0 + row_block)
                blk = np.array(ds_corr[:, r0:r1, :], dtype=np.float64)
                if bp_proj is not None:
                    bp_centered, bp_weights = bp_proj
                    slope_bp = np.tensordot(bp_weights, blk, axes=(0, 0))
                    slope_bp = np.where(np.isfinite(slope_bp), slope_bp, 0.0)
                    blk = blk - bp_centered[:, None, None] * slope_bp[None, :, :]
                    # Re-zero reference date slice after topo residual
                    blk = blk - blk[ref_date_idx : ref_date_idx + 1, :, :]
                    ds_corr[:, r0:r1, :] = blk.astype(np.float32)

                if n_dates >= 2 and t_denom > 0:
                    slope_t, vstd, used_time_func_terms = fit_timeseries_velocity_block(
                        blk,
                        t_years,
                        dates,
                        poly_order=time_func_poly,
                        periodic=time_func_periodic,
                        step_func_date=step_func_date,
                        log_spec=time_func_log,
                    )
                    blk_mask = valid_mask[r0:r1, :]
                    vel_arr[r0:r1, :] = np.where(blk_mask, slope_t, np.nan).astype(np.float32)
                    vstd_arr[r0:r1, :] = np.where(blk_mask, vstd, np.nan).astype(np.float32)

            for ti in range(n_dates):
                ep = np.array(ds_corr[ti, :, :], dtype=np.float64)
                ep_mask = valid_mask & np.isfinite(ep)
                rms_after_list.append(compute_spatial_rms_mm(ep, ep_mask))

    with h5py.File(tmp_vel_out, "w") as f_vel:
        for k, v in attrs.items():
            f_vel.attrs[k] = v
        f_vel.attrs["FILE_TYPE"] = "velocity"
        f_vel.attrs["UNIT"] = "m/yr"
        f_vel.attrs["EOSTAGE_TROPO"] = tropo_mode
        f_vel.attrs["EOSTAGE_DERAMP"] = deramp_mode
        f_vel.attrs["EOSTAGE_TOPO_RES"] = str(topo_res_enabled).lower()
        f_vel.attrs["EOSTAGE_TIMEFUNC_POLY"] = int(time_func_poly)
        f_vel.attrs["EOSTAGE_TIMEFUNC_PERIODIC"] = time_func_periodic or "no"
        f_vel.attrs["EOSTAGE_TIMEFUNC_LOG"] = time_func_log or "no"
        f_vel.attrs["EOSTAGE_TIMEFUNC_TERMS"] = ",".join(used_time_func_terms)
        f_vel.attrs["REF_Y"] = int(ref_y)
        f_vel.attrs["REF_X"] = int(ref_x)
        f_vel.attrs["REF_LAT"] = float(ref_lat)
        f_vel.attrs["REF_LON"] = float(ref_lon)
        f_vel.attrs["REF_DATE"] = ref_date_str
        f_vel.create_dataset("velocity", data=vel_arr)
        f_vel.create_dataset("velocityStd", data=vstd_arr)

    with h5py.File(tmp_mask_out, "w") as f_msk:
        for k, v in attrs.items():
            f_msk.attrs[k] = v
        f_msk.attrs["FILE_TYPE"] = "mask"
        f_msk.create_dataset("mask", data=valid_mask.astype(np.uint8))

    os.replace(tmp_ts_out, ts_out_path)
    os.replace(tmp_vel_out, vel_out_path)
    os.replace(tmp_mask_out, mask_out_path)

    valid_vel_mm = vel_arr[valid_mask & np.isfinite(vel_arr)] * 1000.0
    report = {
        "ok": True,
        "streaming_mode": "row_block_streaming" if use_streaming else "in_memory",
        "row_block_size": int(row_block),
        "estimated_stack_mb": round(est_full_mb, 2),
        "reference_y": int(ref_y),
        "reference_x": int(ref_x),
        "reference_lat": round(ref_lat, 6),
        "reference_lon": round(ref_lon, 6),
        "reference_date": ref_date_str,
        "deramp": deramp_mode,
        "troposphere": tropo_mode,
        "topographic_residual": bool(topo_res_enabled),
        "temporal_coherence_threshold": temp_coh_thresh,
        "rms_before_mean_mm": round(float(np.mean(rms_before_list)), 3) if rms_before_list else 0.0,
        "rms_after_mean_mm": round(float(np.mean(rms_after_list)), 3) if rms_after_list else 0.0,
        "rms_before_per_epoch_mm": [round(v, 3) for v in rms_before_list],
        "rms_after_per_epoch_mm": [round(v, 3) for v in rms_after_list],
        "valid_pixel_count": int(valid_vel_mm.size),
        "velocity_min_mm_yr": round(float(np.min(valid_vel_mm)), 3) if valid_vel_mm.size else None,
        "velocity_max_mm_yr": round(float(np.max(valid_vel_mm)), 3) if valid_vel_mm.size else None,
        "velocity_mean_mm_yr": round(float(np.mean(valid_vel_mm)), 3) if valid_vel_mm.size else None,
        "velocity_h5_path": str(vel_out_path),
        "timeseries_h5_path": str(ts_out_path),
        "mask_h5_path": str(mask_out_path),
        "warnings": warnings,
    }
    if not bool(cfg.get("_skip_quality")):
        report["mode_quality"] = production_mode_quality(
            mintpy_dir,
            ts_out_path,
            vel_out_path,
            "no",
            tropo_mode,
            temp_coh_thresh,
            signal_mask,
        )
    return report


def _read_derived_tropo_attr(path: Path) -> str:
    try:
        attrs = _read_quality_mode_attrs(path)
        return str(attrs.get("timeseries") or "").strip().lower()
    except Exception:
        return ""


def _derived_tropo_matches_pipeline(pipeline_tropo: str, derived_mode: str) -> bool:
    if not pipeline_tropo or not derived_mode:
        return True
    if derived_mode == pipeline_tropo:
        return True
    # Post-processing allows empirical height_correlation on top of a `no` pipeline base.
    if pipeline_tropo == "no" and derived_mode == "height_correlation":
        return True
    return False


def resolve_temporal_coherence_file(mintpy_dir: Path) -> Path:
    for candidate in (
        mintpy_dir / "temporalCoherence.h5",
        mintpy_dir / "geo_temporalCoherence.h5",
        mintpy_dir / "geo" / "geo_temporalCoherence.h5",
    ):
        if _safe_confined_file(mintpy_dir, candidate):
            return candidate
    return mintpy_dir / "temporalCoherence.h5"


def _read_pipeline_tropo_marker(marker_path: Path, mintpy_dir: Path) -> str:
    if not _safe_confined_file(mintpy_dir, marker_path):
        return ""
    try:
        with marker_path.open("rb") as fh:
            raw = fh.read(64)
        text = raw.decode("utf-8", errors="replace").strip().lower()
    except OSError:
        return ""
    return text if text in MODE_QUALITY_MODES else "unknown" if text else ""


def resolve_active_result_files(
    mintpy_dir: Path,
    *,
    require_timeseries: bool = True,
) -> tuple[Path, Path | None, Path | None]:
    marker_path = mintpy_dir / PIPELINE_TROPO_MARKER
    pipeline_tropo = _read_pipeline_tropo_marker(marker_path, mintpy_dir)

    vel_derived = mintpy_dir / "derived" / "velocity_corrected.h5"
    ts_derived = mintpy_dir / "derived" / "timeseries_corrected.h5"
    msk_derived = mintpy_dir / "derived" / "mask_temp_coh.h5"

    if pipeline_tropo and pipeline_tropo != "unknown":
        for candidate in (ts_derived, vel_derived):
            if _safe_confined_file(mintpy_dir, candidate):
                derived_mode = _read_derived_tropo_attr(candidate)
                if derived_mode and not _derived_tropo_matches_pipeline(pipeline_tropo, derived_mode):
                    raise WorkerError(
                        "INSAR_DERIVED_TROPO_MISMATCH",
                        (
                            f"派生结果 `{candidate.name}` 的对流层模式与当前流水线基底标记不一致；"
                            "请重新执行后处理改正以刷新派生结果。"
                        ),
                        {
                            "file": candidate.name,
                            "derived_troposphere": derived_mode,
                            "pipeline_troposphere": pipeline_tropo,
                        },
                    )

    vel_candidates = (
        vel_derived,
        mintpy_dir / "geo_velocity.h5",
        mintpy_dir / "geo" / "geo_velocity.h5",
        mintpy_dir / "velocity.h5",
    )
    vel_path = next(
        (p for p in vel_candidates if _safe_confined_file(mintpy_dir, p)),
        mintpy_dir / "velocity.h5",
    )
    if not _safe_confined_file(mintpy_dir, vel_path):
        raise WorkerError("RESULT_NOT_READY", "尚未生成速度场产物，请先运行 MintPy 时序反演。")

    ts_base = mintpy_dir / "timeseries_base.h5"
    ts_std = mintpy_dir / "timeseries.h5"
    ts_candidate = (
        ts_derived
        if _safe_confined_file(mintpy_dir, ts_derived)
        else (ts_base if _safe_confined_file(mintpy_dir, ts_base) else ts_std)
    )
    ts_path: Path | None = ts_candidate if _safe_confined_file(mintpy_dir, ts_candidate) else None
    if ts_path is None and require_timeseries:
        raise WorkerError("RESULT_NOT_READY", "尚未生成形变时间序列 HDF5，请先运行 MintPy 时序反演。")

    msk_std = mintpy_dir / "maskTempCoh.h5"
    msk_path = (
        msk_derived
        if _safe_confined_file(mintpy_dir, msk_derived)
        else (msk_std if _safe_confined_file(mintpy_dir, msk_std) else None)
    )
    return vel_path, ts_path, msk_path


DEFAULT_VELOCITY_COLORMAP = "roma"
DEFAULT_COHERENCE_COLORMAP = "oslo"
DEFAULT_WRAPPED_PHASE_COLORMAP = "romaO"
DEFAULT_DISPLAY_MIN_SPATIAL_COH = 0.40
# Velocity standard error scales inversely with T^(3/2); on short (<1 yr) SBAS stacks
# even tCoh=0.997 pixels legitimately have velocityStd=30-70 mm/yr. Keep velocityStd
# display masking opt-in (0.0 = disabled by default) so short-span subsidence is never erased.
DEFAULT_DISPLAY_MAX_VEL_STD_MM_YR = 0.0
VELOCITY_STD_MAX_DROP_FRACTION = 0.80
MIN_DISPLAY_VALID_PIXELS = 500
NOISE_FLOOR_VELOCITY_MM_YR = 2.0
NOISE_FLOOR_DISPLACEMENT_MM = 2.0
ACTIVE_EPSILON_VELOCITY_MM_YR = 0.5
ACTIVE_EPSILON_DISPLACEMENT_MM = 1.0

_CANONICAL_CRAMERI_BASES: dict[str, str] = {
    name.lower(): name
    for name in (
        "roma",
        "vik",
        "berlin",
        "broc",
        "cork",
        "bam",
        "batlow",
        "batlowW",
        "lajolla",
        "bilbao",
        "oslo",
        "lipari",
        "glasgow",
        "romaO",
        "bamO",
        "brocO",
        "oleron",
        "bukavu",
        "fes",
    )
}
_DIVERGING_CRAMERI_BASES: frozenset[str] = frozenset(
    {"roma", "vik", "broc", "cork", "bam", "berlin", "oleron", "bukavu", "fes"}
)
_BLUE_FIRST_DIVERGING_BASES: frozenset[str] = frozenset(
    {"vik", "berlin", "broc", "cork"}
)
_CYCLIC_CRAMERI_BASES: frozenset[str] = frozenset({"romaO", "bamO", "brocO"})
_LEGACY_COLORMAP_ALIASES_FALLBACK: dict[str, str] = {
    "rdbu_r": "vik_r",
    "rdbu": "vik_r",
    "redblue": "vik_r",
    "turbo_r": "roma",
    "turbo": "roma",
    "jet_r": "roma",
    "jet": "roma",
    "rainbow": "roma",
    "viridis": "batlow",
    "twilight_shifted": "romaO",
    "twilight": "romaO",
    "hsv": "romaO",
    "hydro": "oslo",
}
_CRAMERI_SSOT_CACHE: dict[str, dict[str, Any]] = {}


def _candidate_ssot_paths(ssot_path: str | Path | None = None):
    if ssot_path is not None and str(ssot_path).strip():
        yield Path(str(ssot_path).strip())
    env_path = os.environ.get("EOSTAGE_COLORMAP_SSOT_PATH", "").strip()
    if env_path:
        yield Path(env_path)
    try:
        here = Path(__file__).resolve()
    except OSError:
        here = None
    if here is not None:
        yield here.parent / "crameri-v8.0.1.json"
        if len(here.parents) >= 3:
            yield here.parents[2] / "contracts" / "colormaps" / "crameri-v8.0.1.json"
    try:
        cwd = Path.cwd()
    except OSError:
        cwd = None
    if cwd is not None:
        yield cwd / "contracts" / "colormaps" / "crameri-v8.0.1.json"


def load_crameri_ssot(ssot_path: str | Path | None = None) -> dict[str, Any] | None:
    for cand in _candidate_ssot_paths(ssot_path):
        try:
            is_file = cand.is_file()
        except OSError:
            is_file = False
        if is_file:
            key = str(cand.resolve())
            cached = _CRAMERI_SSOT_CACHE.get(key)
            if cached is not None:
                return cached
            data = json.loads(cand.read_text(encoding="utf-8"))
            _CRAMERI_SSOT_CACHE[key] = data
            return data
    return None


def normalize_velocity_colormap(
    raw: Any,
    fallback: str = DEFAULT_VELOCITY_COLORMAP,
    ssot_path: str | Path | None = None,
) -> tuple[str, str]:
    ssot = load_crameri_ssot(ssot_path)
    base_luts: dict[str, Any] = ssot.get("base_luts", {}) if ssot else {}
    aliases_raw: dict[str, str] = (
        ssot.get("legacy_aliases", _LEGACY_COLORMAP_ALIASES_FALLBACK)
        if ssot
        else _LEGACY_COLORMAP_ALIASES_FALLBACK
    )
    aliases = {k.lower(): v for k, v in aliases_raw.items()}
    base_by_lower = (
        {k.lower(): k for k in base_luts.keys()} if base_luts else _CANONICAL_CRAMERI_BASES
    )
    presets_by_lower = {
        str(p.get("id", "")).lower(): str(p.get("id", ""))
        for p in (ssot.get("presets", []) if ssot else [])
        if p.get("id")
    }

    def _resolve_one(candidate: str) -> str | None:
        trimmed = candidate.strip()
        if not trimmed:
            return None
        lower = trimmed.lower()
        if lower in aliases:
            return aliases[lower]
        if lower in presets_by_lower:
            return presets_by_lower[lower]
        if lower.endswith("_r"):
            base_key = lower[:-2]
            if base_key in base_by_lower:
                return f"{base_by_lower[base_key]}_r"
        if lower in base_by_lower:
            return base_by_lower[lower]
        return None

    resolved = _resolve_one(str(raw or "")) or _resolve_one(fallback) or DEFAULT_VELOCITY_COLORMAP
    return resolved, resolved


def is_zero_anchored_colormap(colormap_id: str, ssot_path: str | Path | None = None) -> bool:
    canonical, _ = normalize_velocity_colormap(colormap_id, ssot_path=ssot_path)
    ssot = load_crameri_ssot(ssot_path)
    if ssot:
        for preset in ssot.get("presets", []):
            if preset.get("id") == canonical:
                return bool(preset.get("zero_anchored", False))
    base = canonical[:-2] if canonical.endswith("_r") else canonical
    return base in _DIVERGING_CRAMERI_BASES


def get_crameri_lut(colormap_id: str, ssot_path: str | Path | None = None) -> Any:
    import numpy as np

    canonical, _ = normalize_velocity_colormap(colormap_id, ssot_path=ssot_path)
    reversed_flag = canonical.endswith("_r")
    base_name = canonical[:-2] if reversed_flag else canonical
    ssot = load_crameri_ssot(ssot_path)
    if ssot:
        base_luts = ssot.get("base_luts", {})
        entry = base_luts.get(base_name)
        if isinstance(entry, dict) and isinstance(entry.get("rgb_hex"), str):
            raw_bytes = bytes.fromhex(entry["rgb_hex"])
            if len(raw_bytes) == 256 * 3:
                arr = np.frombuffer(raw_bytes, dtype=np.uint8).reshape((256, 3)).copy()
                return arr[::-1].copy() if reversed_flag else arr
        elif entry is not None:
            arr = np.asarray(entry, dtype=np.uint8)
            if arr.shape == (256, 3):
                return arr[::-1].copy() if reversed_flag else arr
    # Safe fallback if SSOT JSON is not available on disk.
    import matplotlib.pyplot as plt

    if base_name in _CYCLIC_CRAMERI_BASES:
        mpl_fallback = "twilight_shifted"
        should_flip = reversed_flag
    elif is_zero_anchored_colormap(canonical, ssot_path=ssot_path):
        # Matplotlib RdBu runs red -> white -> blue (negative=red, positive=blue).
        mpl_fallback = "RdBu"
        should_flip = reversed_flag ^ (base_name in _BLUE_FIRST_DIVERGING_BASES)
    else:
        mpl_fallback = "viridis"
        should_flip = reversed_flag
    cmap = plt.get_cmap(mpl_fallback)
    xs = np.linspace(0.0, 1.0, 256)
    rgb = np.floor(cmap(xs)[:, :3] * 255.0 + 0.5)
    lut = np.clip(rgb, 0, 255).astype(np.uint8)
    return lut[::-1].copy() if should_flip else lut


def sample_lut_rgb(lut: Any, u: Any) -> Any:
    import numpy as np

    u_arr = np.asarray(u, dtype=np.float64)
    u_clamped = np.clip(np.where(np.isfinite(u_arr), u_arr, 0.5), 0.0, 1.0)
    pos = u_clamped * 255.0
    lo = np.floor(pos).astype(np.int32)
    hi = np.minimum(lo + 1, 255)
    frac = (pos - lo)[..., None]
    lut_f = np.asarray(lut, dtype=np.float64)
    interp = lut_f[lo] * (1.0 - frac) + lut_f[hi] * frac
    # floor(x + 0.5) on non-negative values matches Rust f64::round() identically.
    return np.clip(np.floor(interp + 0.5), 0.0, 255.0).astype(np.uint8)


def zero_anchored_normalize(
    values: Any,
    vmin: float,
    vmax: float,
    zero_anchored: bool = True,
) -> Any:
    import numpy as np

    arr = np.asarray(values, dtype=np.float64)
    if zero_anchored and vmin < 0.0 and vmax > 0.0:
        neg_span = abs(vmin)
        pos_span = vmax
        neg_u = 0.5 * (1.0 - np.minimum(np.abs(arr) / neg_span, 1.0))
        pos_u = 0.5 + 0.5 * np.minimum(arr / pos_span, 1.0)
        out = np.where(arr < 0.0, neg_u, pos_u)
        return np.clip(np.where(np.isfinite(arr), out, 0.5), 0.0, 1.0)
    span = vmax - vmin
    if not math.isfinite(span) or span <= 1e-12:
        return np.full(arr.shape, 0.5, dtype=np.float64)
    out = (arr - vmin) / span
    return np.clip(np.where(np.isfinite(arr), out, 0.5), 0.0, 1.0)


def nice_ceil_scale(value: float) -> float:
    if not math.isfinite(value) or value <= 0.0:
        return NOISE_FLOOR_VELOCITY_MM_YR
    exp = math.floor(math.log10(value))
    decade = 10.0**exp
    mantissa = value / decade
    for step in (1.0, 1.2, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 7.5, 8.0, 10.0):
        if mantissa <= step + 1e-9:
            return round(step * decade, 6)
    return round(10.0 * decade, 6)


def estimate_robust_insar_bounds(
    samples: Any,
    kind: str = "velocity",
) -> dict[str, float]:
    import numpy as np

    is_disp = str(kind or "velocity").strip().lower() in {"displacement", "los_displacement_mm", "mm"}
    noise_floor = NOISE_FLOOR_DISPLACEMENT_MM if is_disp else NOISE_FLOOR_VELOCITY_MM_YR
    active_eps = ACTIVE_EPSILON_DISPLACEMENT_MM if is_disp else ACTIVE_EPSILON_VELOCITY_MM_YR

    arr = np.asarray(samples, dtype=np.float64).ravel()
    finite = arr[np.isfinite(arr)]
    if finite.size == 0:
        return {
            "vabs_auto": noise_floor,
            "vabs_raw": noise_floor,
            "vmin": -noise_floor,
            "vmax": noise_floor,
            "sigma_bg": 0.0,
            "p95_abs": 0.0,
            "p98_abs": 0.0,
            "p995_abs": 0.0,
            "p999_abs": 0.0,
            "active_fraction": 0.0,
        }

    med = float(np.percentile(finite, 50.0))
    mad = float(np.percentile(np.abs(finite - med), 50.0))
    sigma_bg = 1.4826 * mad

    abs_vals = np.abs(finite)
    p95_abs = float(np.percentile(abs_vals, 95.0))
    p98_abs = float(np.percentile(abs_vals, 98.0))
    p995_abs = float(np.percentile(abs_vals, 99.5))
    p999_abs = float(np.percentile(abs_vals, 99.9))

    active_thresh = max(2.5 * sigma_bg, active_eps)
    active_abs = abs_vals[abs_vals > active_thresh]
    active_fraction = float(active_abs.size) / float(abs_vals.size)

    if active_fraction >= 0.002 and active_abs.size > 0:
        p95_active = float(np.percentile(active_abs, 95.0))
        v_raw = min(max(p995_abs, p95_active), p999_abs)
    else:
        v_raw = min(max(3.5 * sigma_bg, p995_abs), p999_abs)

    vabs_auto = nice_ceil_scale(max(v_raw, noise_floor))
    return {
        "vabs_auto": vabs_auto,
        "vabs_raw": v_raw,
        "vmin": -vabs_auto,
        "vmax": vabs_auto,
        "sigma_bg": sigma_bg,
        "p95_abs": p95_abs,
        "p98_abs": p98_abs,
        "p995_abs": p995_abs,
        "p999_abs": p999_abs,
        "active_fraction": active_fraction,
    }


def _downsample_velocity_nanmean(vel_m: Any, valid_mask: Any, stride: int) -> tuple[Any, Any]:
    """Block-nanmean downsampling requiring >= 25% valid pixels per cell."""
    import numpy as np

    s = max(1, int(stride))
    vel_arr = np.asarray(vel_m, dtype=np.float64)
    msk_arr = np.asarray(valid_mask, dtype=bool) & np.isfinite(vel_arr)
    if s == 1:
        return np.where(msk_arr, vel_arr, np.nan), msk_arr
    h, w = vel_arr.shape
    out_h = (h + s - 1) // s
    out_w = (w + s - 1) // s
    pad_h = out_h * s - h
    pad_w = out_w * s - w
    if pad_h > 0 or pad_w > 0:
        vel_pad = np.pad(vel_arr, ((0, pad_h), (0, pad_w)), mode="constant", constant_values=np.nan)
        msk_pad = np.pad(msk_arr, ((0, pad_h), (0, pad_w)), mode="constant", constant_values=False)
        in_bounds = np.pad(
            np.ones((h, w), dtype=np.int32),
            ((0, pad_h), (0, pad_w)),
            mode="constant",
            constant_values=0,
        )
    else:
        vel_pad = vel_arr
        msk_pad = msk_arr
        in_bounds = np.ones((h, w), dtype=np.int32)
    vel_blocks = vel_pad.reshape(out_h, s, out_w, s)
    msk_blocks = msk_pad.reshape(out_h, s, out_w, s)
    ib_blocks = in_bounds.reshape(out_h, s, out_w, s)
    cell_pixels = ib_blocks.sum(axis=(1, 3))
    valid_cnt = msk_blocks.sum(axis=(1, 3))
    min_required = np.maximum(1, np.ceil(0.25 * cell_pixels).astype(np.int64))
    out_valid = valid_cnt >= min_required
    vel_sum = np.where(msk_blocks, vel_blocks, 0.0).sum(axis=(1, 3))
    out_vel = np.full((out_h, out_w), np.nan, dtype=np.float64)
    np.divide(vel_sum, valid_cnt, out=out_vel, where=out_valid)
    return out_vel, out_valid


def render_velocity_rgba(
    vel_mm: Any,
    valid_mask: Any,
    vabs: float,
    colormap: str = DEFAULT_VELOCITY_COLORMAP,
    vmin: float | None = None,
    vmax: float | None = None,
    stretch_mode: str = "auto",
    ssot_path: str | Path | None = None,
) -> Any:
    import numpy as np

    canonical, _ = normalize_velocity_colormap(colormap, ssot_path=ssot_path)
    lut = get_crameri_lut(canonical, ssot_path=ssot_path)
    zero_anchored = is_zero_anchored_colormap(canonical, ssot_path=ssot_path)
    eff_vmin = float(vmin) if vmin is not None and math.isfinite(vmin) else -abs(float(vabs))
    eff_vmax = float(vmax) if vmax is not None and math.isfinite(vmax) else abs(float(vabs))
    if eff_vmax <= eff_vmin:
        span = max(abs(float(vabs)), NOISE_FLOOR_VELOCITY_MM_YR)
        eff_vmin, eff_vmax = -span, span
    if str(stretch_mode or "auto").strip().lower() == "symmetric":
        bound = max(abs(eff_vmin), abs(eff_vmax))
        eff_vmin, eff_vmax = -bound, bound

    vel_arr = np.asarray(vel_mm, dtype=np.float64)
    msk = np.asarray(valid_mask, dtype=bool) & np.isfinite(vel_arr)
    u = zero_anchored_normalize(np.where(msk, vel_arr, 0.0), eff_vmin, eff_vmax, zero_anchored=zero_anchored)
    rgb_u8 = sample_lut_rgb(lut, u)
    rgba = np.zeros(vel_arr.shape + (4,), dtype=np.float32)
    rgba[..., :3] = rgb_u8.astype(np.float32) / 255.0
    rgba[~msk, 3] = 0.0
    rgba[msk, 3] = 1.0
    return rgba


def build_web_mercator_overlay(
    vel_m_grid: Any,
    valid_grid: Any,
    src_stride: int,
    n_orig_rows: int,
    n_orig_cols: int,
    attrs: dict[str, Any],
    vabs: float,
    out_png_path: Path,
    colormap: str = DEFAULT_VELOCITY_COLORMAP,
    vmin: float | None = None,
    vmax: float | None = None,
    stretch_mode: str = "auto",
    ssot_path: str | Path | None = None,
) -> dict[str, Any] | None:
    if not all(k in attrs for k in ("X_FIRST", "Y_FIRST", "X_STEP", "Y_STEP")):
        return None

    import matplotlib
    import matplotlib.pyplot as plt
    import numpy as np
    import pyproj
    from osgeo import gdal, osr

    matplotlib.use("Agg")
    gdal.UseExceptions()

    src_h, src_w = vel_m_grid.shape
    if src_h <= 0 or src_w <= 0:
        return None

    x_first = float(attrs["X_FIRST"])
    y_first = float(attrs["Y_FIRST"])
    x_step = float(attrs["X_STEP"]) * src_stride
    y_step = float(attrs["Y_STEP"]) * src_stride

    _, crs_src = build_transformer_to_file_crs(attrs, to_file=True)
    srs_src = osr.SpatialReference()
    srs_src.ImportFromWkt(crs_src.to_wkt())
    srs_3857 = osr.SpatialReference()
    srs_3857.ImportFromEPSG(3857)

    vel_mm_src = np.where(valid_grid, vel_m_grid * 1000.0, np.nan).astype(np.float32)
    mem_drv = gdal.GetDriverByName("MEM")
    src_ds = mem_drv.Create("", src_w, src_h, 1, gdal.GDT_Float32)
    src_ds.SetGeoTransform([x_first, x_step, 0.0, y_first, 0.0, y_step])
    src_ds.SetProjection(srs_src.ExportToWkt())
    src_band = src_ds.GetRasterBand(1)
    src_band.SetNoDataValue(float("nan"))
    src_band.WriteArray(vel_mm_src)

    vrt = gdal.AutoCreateWarpedVRT(src_ds, srs_src.ExportToWkt(), srs_3857.ExportToWkt(), gdal.GRA_NearestNeighbour)
    if vrt is None:
        return None
    try:
        vrt_w = max(1, int(vrt.RasterXSize))
        vrt_h = max(1, int(vrt.RasterYSize))
        vgt = vrt.GetGeoTransform()
        vx0 = float(vgt[0])
        vy0 = float(vgt[3])
        vx1 = vx0 + vrt_w * float(vgt[1])
        vy1 = vy0 + vrt_h * float(vgt[5])
        out_bounds = [min(vx0, vx1), min(vy0, vy1), max(vx0, vx1), max(vy0, vy1)]
    finally:
        vrt = None

    max_edge = 1024
    if max(vrt_w, vrt_h) > max_edge:
        scale = max_edge / float(max(vrt_w, vrt_h))
        out_w = max(1, int(round(vrt_w * scale)))
        out_h = max(1, int(round(vrt_h * scale)))
    else:
        out_w = vrt_w
        out_h = vrt_h

    warp_opts = gdal.WarpOptions(
        format="MEM",
        dstSRS="EPSG:3857",
        width=out_w,
        height=out_h,
        outputBounds=out_bounds,
        srcNodata=float("nan"),
        dstNodata=float("nan"),
        resampleAlg=gdal.GRA_NearestNeighbour,
    )
    dst_ds = gdal.Warp("", src_ds, options=warp_opts)
    src_ds = None
    if dst_ds is None:
        return None

    try:
        warped_mm = np.array(dst_ds.GetRasterBand(1).ReadAsArray(), dtype=np.float64)
        gt_w = [float(v) for v in dst_ds.GetGeoTransform()]
        w_w = int(dst_ds.RasterXSize)
        h_w = int(dst_ds.RasterYSize)
    finally:
        dst_ds = None

    import uuid

    warped_valid = np.isfinite(warped_mm)
    rgba = render_velocity_rgba(
        warped_mm,
        warped_valid,
        vabs,
        colormap=colormap,
        vmin=vmin,
        vmax=vmax,
        stretch_mode=stretch_mode,
        ssot_path=ssot_path,
    )
    tmp_png = out_png_path.parent / f".{out_png_path.stem}.{os.getpid()}_{uuid.uuid4().hex[:8]}.tmp.png"
    plt.imsave(str(tmp_png), rgba)
    os.replace(tmp_png, out_png_path)

    to_wgs84 = pyproj.Transformer.from_crs(pyproj.CRS.from_epsg(3857), pyproj.CRS.from_epsg(4326), always_xy=True)
    x_min_w = min(gt_w[0], gt_w[0] + w_w * gt_w[1])
    x_max_w = max(gt_w[0], gt_w[0] + w_w * gt_w[1])
    y_min_w = min(gt_w[3], gt_w[3] + h_w * gt_w[5])
    y_max_w = max(gt_w[3], gt_w[3] + h_w * gt_w[5])
    corner_lons, corner_lats = to_wgs84.transform(
        [x_min_w, x_max_w, x_min_w, x_max_w],
        [y_min_w, y_min_w, y_max_w, y_max_w],
    )
    bounds_latlon = [
        float(min(corner_lats)),
        float(min(corner_lons)),
        float(max(corner_lats)),
        float(max(corner_lons)),
    ]

    # Quantify reprojection alignment across interior valid control pixels
    to_3857 = pyproj.Transformer.from_crs(crs_src, pyproj.CRS.from_epsg(3857), always_xy=True)
    valid_pts = np.argwhere(valid_grid)
    errs_m: list[float] = []
    exact_roundtrip = 0
    tested_pts = 0
    if valid_pts.shape[0] > 0:
        sample_step = max(1, valid_pts.shape[0] // 25)
        samples = valid_pts[::sample_step][:25]
        for sr, sc in samples:
            orig_r = min(n_orig_rows - 1, int(sr) * src_stride)
            orig_c = min(n_orig_cols - 1, int(sc) * src_stride)
            x_nat = float(attrs["X_FIRST"]) + (orig_c + 0.5) * float(attrs["X_STEP"])
            y_nat = float(attrs["Y_FIRST"]) + (orig_r + 0.5) * float(attrs["Y_STEP"])
            mx, my = to_3857.transform(x_nat, y_nat)
            cw = min(w_w - 1, max(0, int(math.floor((mx - gt_w[0]) / gt_w[1]))))
            rw = min(h_w - 1, max(0, int(math.floor((my - gt_w[3]) / gt_w[5]))))
            cx_w = gt_w[0] + (cw + 0.5) * gt_w[1]
            cy_w = gt_w[3] + (rw + 0.5) * gt_w[5]
            errs_m.append(math.hypot(mx - cx_w, my - cy_w))
            rt_lat, rt_lon = row_col_to_lalo(orig_r, orig_c, attrs)
            rt_r, rt_c, _, _ = lalo_to_row_col(rt_lat, rt_lon, attrs)
            if rt_r == orig_r and rt_c == orig_c:
                exact_roundtrip += 1
            tested_pts += 1

    pixel_size_m = max(abs(gt_w[1]), abs(gt_w[5]))
    rms_m = math.sqrt(sum(e * e for e in errs_m) / len(errs_m)) if errs_m else 0.0
    max_m = max(errs_m) if errs_m else 0.0

    return {
        "map_overlay_png_path": str(out_png_path),
        "map_overlay_bounds_latlon": bounds_latlon,
        "map_overlay_crs": "EPSG:3857",
        "map_overlay_shape": [h_w, w_w],
        "map_overlay_alignment_mode": "gdal_warp_epsg3857",
        "map_overlay_alignment_error_m": {
            "rms_m": round(float(rms_m), 3),
            "max_m": round(float(max_m), 3),
            "pixel_size_m": round(float(pixel_size_m), 3),
            "control_point_count": tested_pts,
            "roundtrip_exact_count": exact_roundtrip,
        },
    }


def mode_query_result(cfg: dict[str, Any]) -> dict[str, Any]:
    import h5py
    import matplotlib
    import matplotlib.pyplot as plt
    import numpy as np

    matplotlib.use("Agg")
    mintpy_dir = Path(cfg["mintpy_dir"])
    preview_path = Path(cfg["preview_path"])
    preview_path.parent.mkdir(parents=True, exist_ok=True)
    vel_path, ts_path, msk_path = resolve_active_result_files(mintpy_dir, require_timeseries=False)

    colormap_ssot_path = cfg.get("colormap_ssot_path")
    applied_colormap, _ = normalize_velocity_colormap(
        cfg.get("colormap"),
        ssot_path=colormap_ssot_path,
    )
    raw_stretch_mode = str(cfg.get("stretch_mode") or "auto").strip().lower()
    req_stretch_mode = raw_stretch_mode if raw_stretch_mode in {"auto", "symmetric", "asymmetric"} else "auto"
    raw_min_coh = cfg.get("min_spatial_coh")
    req_min_coh = (
        DEFAULT_DISPLAY_MIN_SPATIAL_COH
        if raw_min_coh is None
        else max(0.0, float(raw_min_coh))
    )
    if not math.isfinite(req_min_coh):
        req_min_coh = DEFAULT_DISPLAY_MIN_SPATIAL_COH
    raw_max_std = cfg.get("max_velocity_std_mm_yr")
    if req_min_coh <= 0.0:
        # Raw mode (min_spatial_coh <= 0.0) must never apply velocityStd masking.
        req_max_std = 0.0
    else:
        req_max_std = (
            DEFAULT_DISPLAY_MAX_VEL_STD_MM_YR
            if raw_max_std is None
            else float(raw_max_std)
        )
        if not math.isfinite(req_max_std) or req_max_std <= 0.0:
            req_max_std = 0.0
    raw_vabs_override = cfg.get("vabs_override_mm_yr")
    vabs_override: float | None = None
    if raw_vabs_override is not None:
        cand_override = float(raw_vabs_override)
        if math.isfinite(cand_override) and cand_override > 0.0:
            vabs_override = cand_override
    raw_vmin_override = cfg.get("vmin_override_mm_yr")
    vmin_override: float | None = None
    if raw_vmin_override is not None:
        cand_vmin = float(raw_vmin_override)
        if math.isfinite(cand_vmin):
            vmin_override = cand_vmin
    raw_vmax_override = cfg.get("vmax_override_mm_yr")
    vmax_override: float | None = None
    if raw_vmax_override is not None:
        cand_vmax = float(raw_vmax_override)
        if math.isfinite(cand_vmax):
            vmax_override = cand_vmax

    import contextlib
    import uuid

    with contextlib.ExitStack() as stack:
        fv = stack.enter_context(h5py.File(vel_path, "r"))
        attrs = read_h5_attrs(fv)
        ds_vel = fv["velocity"]
        n_rows, n_cols = ds_vel.shape
        stride = max(1, int(math.ceil(max(n_rows, n_cols) / 1024.0)))
        warp_stride = max(1, int(math.ceil(max(n_rows, n_cols) / 2048.0)))

        ds_msk: Any | None = None
        if msk_path is not None and msk_path.is_file():
            fm = stack.enter_context(h5py.File(msk_path, "r"))
            if len(fm.keys()) > 0:
                msk_key = "mask" if "mask" in fm else list(fm.keys())[0]
                if fm[msk_key].shape == (n_rows, n_cols):
                    ds_msk = fm[msk_key]

        ds_avg_coh: Any | None = None
        avg_coh_path = mintpy_dir / "avgSpatialCoh.h5"
        if avg_coh_path.is_file():
            fa = stack.enter_context(h5py.File(avg_coh_path, "r"))
            if "coherence" in fa and fa["coherence"].shape == (n_rows, n_cols):
                ds_avg_coh = fa["coherence"]

        # Codex M2: prefer real MintPy layout where `velocityStd` lives inside `vel_path`;
        # fall back to standalone `velocityStd.h5` only if absent from `vel_path`.
        ds_vel_std: Any | None = None
        if "velocityStd" in fv and fv["velocityStd"].shape == (n_rows, n_cols):
            ds_vel_std = fv["velocityStd"]
        else:
            vel_std_path = mintpy_dir / "velocityStd.h5"
            if vel_std_path.is_file():
                fs = stack.enter_context(h5py.File(vel_std_path, "r"))
                if "velocityStd" in fs and fs["velocityStd"].shape == (n_rows, n_cols):
                    ds_vel_std = fs["velocityStd"]

        has_coh = ds_avg_coh is not None and req_min_coh > 0.0
        has_std = ds_vel_std is not None and req_max_std > 0.0

        lcm_s = math.lcm(stride, warp_stride)
        block_rows = max(lcm_s, (256 // lcm_s) * lcm_s)
        out_h = (n_rows + stride - 1) // stride
        out_w = (n_cols + stride - 1) // stride
        warp_h = (n_rows + warp_stride - 1) // warp_stride
        warp_w = (n_cols + warp_stride - 1) // warp_stride
        max_samples = 200_000

        # Codex R2-2: fixed uniform deterministic stride upfront across the full raster
        # so bottom-half deformation is never dropped after an early 200k cap.
        sample_step = max(1, (n_rows * n_cols) // max_samples)

        def _strip_pass(min_c: float, max_s: float, build_outputs: bool) -> dict[str, Any]:
            full_count = 0
            min_v = math.inf
            max_v = -math.inf
            sum_v = 0.0
            sample_chunks: list[Any] = []
            if build_outputs:
                prev_vel = np.full((out_h, out_w), np.nan, dtype=np.float32)
                prev_valid = np.zeros((out_h, out_w), dtype=bool)
                warp_vel = prev_vel if warp_stride == stride else np.full((warp_h, warp_w), np.nan, dtype=np.float32)
                warp_valid = prev_valid if warp_stride == stride else np.zeros((warp_h, warp_w), dtype=bool)
            else:
                prev_vel = None
                prev_valid = None
                warp_vel = None
                warp_valid = None

            for r0 in range(0, n_rows, block_rows):
                r1 = min(n_rows, r0 + block_rows)
                vel_strip = np.asarray(ds_vel[r0:r1, :], dtype=np.float32)
                valid_strip = np.isfinite(vel_strip)
                if ds_msk is not None:
                    valid_strip &= np.asarray(ds_msk[r0:r1, :], dtype=bool)
                if ds_avg_coh is not None and min_c > 0.0:
                    coh_strip = np.asarray(ds_avg_coh[r0:r1, :], dtype=np.float32)
                    valid_strip &= np.isfinite(coh_strip) & (coh_strip >= min_c)
                if ds_vel_std is not None and max_s > 0.0:
                    std_strip_mm = np.asarray(ds_vel_std[r0:r1, :], dtype=np.float32) * 1000.0
                    valid_strip &= np.isfinite(std_strip_mm) & (std_strip_mm <= max_s)

                n_strip = int(np.count_nonzero(valid_strip))
                full_count += n_strip
                if not build_outputs:
                    continue

                if n_strip > 0:
                    vals_mm = vel_strip[valid_strip].astype(np.float64) * 1000.0
                    s_min = float(np.min(vals_mm))
                    s_max = float(np.max(vals_mm))
                    if s_min < min_v:
                        min_v = s_min
                    if s_max > max_v:
                        max_v = s_max
                    sum_v += float(np.sum(vals_mm))
                    # Codex R2-3: copy contiguous slice so zero backing-array memory is retained.
                    valid_signed = vals_mm.astype(np.float32)
                    sampled = valid_signed[::sample_step]
                    if sampled.size > 0:
                        sample_chunks.append(np.ascontiguousarray(sampled, dtype=np.float32).copy())

                sv, sm = _downsample_velocity_nanmean(vel_strip, valid_strip, stride)
                pr0 = r0 // stride
                prev_vel[pr0 : pr0 + sv.shape[0], :] = sv.astype(np.float32)
                prev_valid[pr0 : pr0 + sm.shape[0], :] = sm
                if warp_stride != stride:
                    wv, wm = _downsample_velocity_nanmean(vel_strip, valid_strip, warp_stride)
                    wr0 = r0 // warp_stride
                    warp_vel[wr0 : wr0 + wv.shape[0], :] = wv.astype(np.float32)
                    warp_valid[wr0 : wr0 + wm.shape[0], :] = wm

            return {
                "full_count": full_count,
                "min_v": min_v,
                "max_v": max_v,
                "sum_v": sum_v,
                "signed_samples": np.concatenate(sample_chunks) if sample_chunks else np.empty(0, dtype=np.float32),
                "prev_vel": prev_vel,
                "prev_valid": prev_valid,
                "warp_vel": warp_vel,
                "warp_valid": warp_valid,
            }

        applied_min_coh = req_min_coh if has_coh else 0.0
        applied_max_std = req_max_std if has_std else 0.0
        filter_relaxed = False
        velocity_std_warning: dict[str, Any] | None = None
        if has_std:
            coh_only_probe = _strip_pass(applied_min_coh, 0.0, build_outputs=False)
            std_probe = _strip_pass(applied_min_coh, applied_max_std, build_outputs=False)
            valid_before = int(coh_only_probe["full_count"])
            valid_after = int(std_probe["full_count"])
            if valid_before > 0 and (valid_before - valid_after) > VELOCITY_STD_MAX_DROP_FRACTION * valid_before:
                applied_max_std = 0.0
                filter_relaxed = True
                velocity_std_warning = {
                    "code": "velocity_std_filter_bypassed_short_span",
                    "requested_max_velocity_std_mm_yr": round(req_max_std, 3),
                    "valid_pixels_before": valid_before,
                    "valid_pixels_after": valid_after,
                }
        if has_coh or applied_max_std > 0.0:
            probe = _strip_pass(applied_min_coh, applied_max_std, build_outputs=False)
            if probe["full_count"] < MIN_DISPLAY_VALID_PIXELS:
                step_coh = min(applied_min_coh, 0.25) if has_coh else 0.0
                relax_plan = [
                    (step_coh, applied_max_std),
                    (step_coh, 0.0),
                    (0.0, 0.0),
                ]
                chosen_pair: tuple[float, float] | None = None
                for rc, rs in relax_plan:
                    if rc == applied_min_coh and rs == applied_max_std:
                        continue
                    rp = _strip_pass(rc, rs, build_outputs=False)
                    if rp["full_count"] >= MIN_DISPLAY_VALID_PIXELS:
                        chosen_pair = (rc, rs)
                        break
                if chosen_pair is not None:
                    applied_min_coh, applied_max_std = chosen_pair
                else:
                    applied_min_coh, applied_max_std = 0.0, 0.0
                filter_relaxed = True

        res_pass = _strip_pass(applied_min_coh, applied_max_std, build_outputs=True)

    vel_sub_m = res_pass["prev_vel"]
    valid = res_pass["prev_valid"]
    vel_sub_mm = vel_sub_m.astype(np.float64) * 1000.0
    vel_warp_m = res_pass["warp_vel"]
    warp_valid = res_pass["warp_valid"]

    if ts_path is not None and ts_path.is_file():
        with h5py.File(ts_path, "r") as ft:
            ts_attrs = read_h5_attrs(ft)
            dates = [attr_to_str(d) for d in ft["date"][:]]
            bperp = [float(x) for x in ft["bperp"][:]] if "bperp" in ft else []
    else:
        ts_attrs = {}
        dates = []
        bperp = []

    full_valid_pixels = int(res_pass["full_count"])
    sampled_valid_count = int(np.count_nonzero(valid))
    signed_samples = res_pass["signed_samples"]

    if full_valid_pixels > 0 and signed_samples.size > 0:
        bounds_est = estimate_robust_insar_bounds(signed_samples, kind="velocity")
        p95_abs = bounds_est["p95_abs"]
        auto_vabs = bounds_est["vabs_auto"]
        if (
            vmin_override is not None
            and vmax_override is not None
            and vmin_override < vmax_override
            and req_stretch_mode != "symmetric"
        ):
            display_vmin = vmin_override
            display_vmax = vmax_override
            display_vabs = max(abs(display_vmin), abs(display_vmax))
            applied_stretch_mode = "asymmetric"
        elif vabs_override is not None:
            display_vabs = vabs_override
            display_vmin = -display_vabs
            display_vmax = display_vabs
            applied_stretch_mode = "symmetric"
        else:
            display_vabs = auto_vabs
            display_vmin = -display_vabs
            display_vmax = display_vabs
            applied_stretch_mode = req_stretch_mode
        p2_signed = normalize_zero(round(float(np.percentile(signed_samples, 2.0)), 3))
        p98_signed = normalize_zero(round(float(np.percentile(signed_samples, 98.0)), 3))
        stats = {
            "min_mm_yr": normalize_zero(round(float(res_pass["min_v"]), 3)),
            "max_mm_yr": normalize_zero(round(float(res_pass["max_v"]), 3)),
            "mean_mm_yr": normalize_zero(round(float(res_pass["sum_v"] / full_valid_pixels), 3)),
            "p2_mm_yr": p2_signed,
            "p98_mm_yr": p98_signed,
            "p95_abs_mm_yr": round(p95_abs, 3),
            "sigma_mad_mm_yr": round(bounds_est["sigma_bg"], 3),
            "display_vabs_mm_yr": round(display_vabs, 3),
            "display_vmin_mm_yr": normalize_zero(round(display_vmin, 3)),
            "display_vmax_mm_yr": normalize_zero(round(display_vmax, 3)),
            "stretch_mode": applied_stretch_mode,
            "p98_abs_mm_yr": round(display_vabs, 3),
            "vabs_applied_mm_yr": round(display_vabs, 3),
            "vabs_override_mm_yr": round(vabs_override, 3) if vabs_override is not None else None,
            "full_valid_pixels": full_valid_pixels,
            "valid_pixel_count": full_valid_pixels,
            "valid_sampled_pixels": sampled_valid_count,
            "applied_min_spatial_coh": round(applied_min_coh, 3),
            "applied_max_velocity_std_mm_yr": round(applied_max_std, 3),
            "filter_relaxed": filter_relaxed,
        }
        if velocity_std_warning is not None:
            stats["velocity_std_filter_warning"] = velocity_std_warning["code"]
            stats["velocity_std_valid_pixels_before"] = velocity_std_warning["valid_pixels_before"]
            stats["velocity_std_valid_pixels_after"] = velocity_std_warning["valid_pixels_after"]
        vabs = display_vabs
    else:
        vabs = vabs_override if vabs_override is not None else NOISE_FLOOR_VELOCITY_MM_YR
        display_vmin = -vabs
        display_vmax = vabs
        applied_stretch_mode = req_stretch_mode
        stats = {
            "min_mm_yr": None,
            "max_mm_yr": None,
            "mean_mm_yr": None,
            "p2_mm_yr": None,
            "p98_mm_yr": None,
            "p95_abs_mm_yr": None,
            "sigma_mad_mm_yr": None,
            "display_vabs_mm_yr": round(vabs, 3),
            "display_vmin_mm_yr": normalize_zero(round(display_vmin, 3)),
            "display_vmax_mm_yr": normalize_zero(round(display_vmax, 3)),
            "stretch_mode": applied_stretch_mode,
            "p98_abs_mm_yr": round(vabs, 3),
            "vabs_applied_mm_yr": round(vabs, 3),
            "vabs_override_mm_yr": round(vabs_override, 3) if vabs_override is not None else None,
            "full_valid_pixels": 0,
            "valid_pixel_count": 0,
            "valid_sampled_pixels": 0,
            "applied_min_spatial_coh": round(applied_min_coh, 3),
            "applied_max_velocity_std_mm_yr": round(applied_max_std, 3),
            "filter_relaxed": filter_relaxed,
        }
        if velocity_std_warning is not None:
            stats["velocity_std_filter_warning"] = velocity_std_warning["code"]
            stats["velocity_std_valid_pixels_before"] = velocity_std_warning["valid_pixels_before"]
            stats["velocity_std_valid_pixels_after"] = velocity_std_warning["valid_pixels_after"]

    # Build scientific RGBA image with alpha=0 for masked/NaN ONLY (0.0 stays opaque)
    rgba = render_velocity_rgba(
        vel_sub_mm,
        valid,
        vabs,
        colormap=applied_colormap,
        vmin=display_vmin,
        vmax=display_vmax,
        stretch_mode=applied_stretch_mode,
        ssot_path=colormap_ssot_path,
    )
    tmp_png = preview_path.parent / f".{preview_path.stem}.{os.getpid()}_{uuid.uuid4().hex[:8]}.tmp.png"
    plt.imsave(str(tmp_png), rgba)
    os.replace(tmp_png, preview_path)

    # Native 4 outer corners transformed to WGS84
    x_first = float(attrs["X_FIRST"])
    y_first = float(attrs["Y_FIRST"])
    x_step = float(attrs["X_STEP"])
    y_step = float(attrs["Y_STEP"])
    to_wgs84, _ = build_transformer_to_file_crs(attrs, to_file=False)
    native_lons, native_lats = to_wgs84.transform(
        [x_first, x_first + n_cols * x_step, x_first, x_first + n_cols * x_step],
        [y_first, y_first, y_first + n_rows * y_step, y_first + n_rows * y_step],
    )
    native_bounds_latlon = [
        float(min(native_lats)),
        float(min(native_lons)),
        float(max(native_lats)),
        float(max(native_lons)),
    ]

    raw_map_overlay_path = str(cfg.get("map_overlay_path") or "").strip()
    map_overlay_path = (
        Path(raw_map_overlay_path)
        if raw_map_overlay_path
        else (mintpy_dir / "derived" / "velocity_map_3857.png")
    )
    map_overlay_path.parent.mkdir(parents=True, exist_ok=True)
    map_overlay_info = build_web_mercator_overlay(
        vel_warp_m,
        warp_valid,
        warp_stride,
        n_rows,
        n_cols,
        attrs,
        vabs,
        map_overlay_path,
        colormap=applied_colormap,
        vmin=display_vmin,
        vmax=display_vmax,
        stretch_mode=applied_stretch_mode,
        ssot_path=colormap_ssot_path,
    )

    ref_y = int(attrs["REF_Y"]) if "REF_Y" in attrs else None
    ref_x = int(attrs["REF_X"]) if "REF_X" in attrs else None
    ref_lat = float(attrs["REF_LAT"]) if "REF_LAT" in attrs else None
    ref_lon = float(attrs["REF_LON"]) if "REF_LON" in attrs else None
    if ref_y is not None and ref_x is not None and (ref_lat is None or ref_lon is None or abs(ref_lat) > 90.0 or abs(ref_lon) > 180.0):
        ref_lat, ref_lon = row_col_to_lalo(ref_y, ref_x, attrs)

    mintpy_ver = None
    gdal_ver = None
    try:
        import mintpy

        mintpy_ver = str(getattr(mintpy, "__version__", "") or "") or None
    except Exception:
        pass
    try:
        from osgeo import gdal as _gdal

        gdal_ver = str(_gdal.VersionInfo("RELEASE_NAME") or "") or None
    except Exception:
        pass
    base_sha = None
    run_status_path = mintpy_dir / "eostage_meta" / "run_status.json"
    rs = read_bounded_run_status_json(run_status_path)
    if rs is not None:
        base_sha = rs.get("timeseries_base_sha256")

    provenance = {
        "engine": "MintPy",
        "engine_version": mintpy_ver,
        "gdal_version": gdal_ver,
        "algorithm": "SBAS",
        "deramp": ts_attrs.get("EOSTAGE_DERAMP") or attrs.get("EOSTAGE_DERAMP"),
        "troposphere": ts_attrs.get("EOSTAGE_TROPO") or attrs.get("EOSTAGE_TROPO"),
        "topographic_residual": ts_attrs.get("EOSTAGE_TOPO_RES") or attrs.get("EOSTAGE_TOPO_RES"),
        "active_velocity_file": vel_path.name,
        "timeseries_base_sha256": base_sha,
    }
    mode_quality_verdict: dict[str, Any] | None = None
    if ts_path is not None and ts_path.is_file():
        base_mode, corrected_mode, mode_error = resolve_query_quality_modes(
            mintpy_dir,
            ts_path,
            vel_path,
            ts_attrs,
            attrs,
        )
        active_context = load_mode_quality_context(mintpy_dir)
        if str(cfg.get("signal_mask") or "").strip():
            signal_mask = Path(cfg["signal_mask"])
        elif active_context and active_context.get("signal_mask"):
            signal_mask = Path(active_context["signal_mask"])
        else:
            signal_mask = None
        reusable_verdict = reusable_mode_quality_verdict(mintpy_dir, ts_path, vel_path)
        requested_signal_mask = str(cfg.get("signal_mask") or "").strip()
        canonical_signal_mask = str(
            ((reusable_verdict or {}).get("inputs") or {}).get("signal_mask")
            or (active_context or {}).get("signal_mask")
            or ""
        )
        signal_mask_unchanged = not requested_signal_mask or requested_signal_mask == canonical_signal_mask
        if reusable_verdict is not None and mode_error is None and signal_mask_unchanged:
            mode_quality_verdict = reusable_verdict
        elif mode_error is not None:
            mode_quality_verdict = _failed_mode_quality_verdict(
                base_mode,
                corrected_mode,
                mode_error,
                "当前运行缺少 base mode 或 active corrected 产物来源标记，禁止回退为 no。",
            )
            persist_mode_quality_verdict(mintpy_dir, mode_quality_verdict)
        else:
            try:
                active_threshold = float(active_context.get("temporal_coherence_threshold", 0.7)) if active_context else 0.7
                mode_quality_verdict = production_mode_quality(
                    mintpy_dir,
                    ts_path,
                    vel_path,
                    base_mode,
                    corrected_mode,
                    active_threshold,
                    signal_mask,
                )
            except Exception as exc:
                severity = "FAIL" if isinstance(exc, WorkerError) and exc.code.startswith("MINTPY_QUALITY_MODE") else "RISK"
                mode_quality_verdict = _seal_mode_quality_verdict(
                    {
                        "contract_version": MODE_QUALITY_CONTRACT_VERSION,
                        "schema_version": MODE_QUALITY_CONTRACT_VERSION,
                        "base_mode": base_mode,
                        "corrected_mode": corrected_mode,
                        "mode": corrected_mode,
                        "comparison_scope": "no_vs_corrected_mintpy_products",
                        "status": severity,
                        "reasons": [_quality_reason(
                            exc.code if isinstance(exc, WorkerError) else "QUALITY_EVALUATION_FAILED",
                            severity,
                            exc.message if isinstance(exc, WorkerError) else str(exc),
                            **(exc.detail if isinstance(exc, WorkerError) and exc.detail else {}),
                        )],
                        "provenance": _quality_provenance(base_mode, corrected_mode, signal_mask=str(signal_mask) if signal_mask else None),
                        "metrics": {},
                        "thresholds": MODE_QUALITY_THRESHOLDS,
                        "inputs": {},
                    }
                )
                persist_mode_quality_verdict(mintpy_dir, mode_quality_verdict)

    payload: dict[str, Any] = {
        "ok": True,
        "velocity_h5_path": str(vel_path),
        "timeseries_h5_path": str(ts_path) if ts_path is not None else None,
        "preview_png_path": str(preview_path),
        "shape": [n_rows, n_cols],
        "unit": "mm/yr",
        "colormap": applied_colormap,
        "los_sign": "positive_toward_satellite",
        "crs_epsg": int(attrs["EPSG"]) if "EPSG" in attrs else None,
        "utm_zone": attrs.get("UTM_ZONE"),
        "bounds_latlon": native_bounds_latlon,
        "reference_y": ref_y,
        "reference_x": ref_x,
        "reference_lat": ref_lat,
        "reference_lon": ref_lon,
        "reference_date": attrs.get("REF_DATE") or (dates[0] if dates else None),
        "dates": dates,
        "epoch_count": len(dates),
        "bperp_m": [round(x, 3) for x in bperp],
        "stats": stats,
        "provenance": provenance,
        "mode_quality": mode_quality_verdict,
    }
    if map_overlay_info is not None:
        payload.update(map_overlay_info)
    return payload


def mode_query_pixel(cfg: dict[str, Any]) -> dict[str, Any]:
    import h5py
    import numpy as np

    mintpy_dir = Path(cfg["mintpy_dir"])
    vel_path, ts_path, msk_path = resolve_active_result_files(mintpy_dir, require_timeseries=False)
    if ts_path is None or not ts_path.is_file():
        raise WorkerError(
            "REMOTE_TIMESERIES_NOT_PULLED_BACK",
            "Full time-series cube (timeseries.h5) remains on the remote HPC cluster; only the derived velocity product was pulled back locally.",
            {"velocity_h5_path": str(vel_path)},
        )
    base_path = mintpy_dir / "timeseries_base.h5"
    geom_path = locate_geometry_file(mintpy_dir)
    tcoh_path = resolve_temporal_coherence_file(mintpy_dir)
    fit_model = str(cfg.get("fit_model") or "linear").lower()
    compare_ref_lalo = cfg.get("compare_reference_lalo")
    has_compare_ref_lalo = bool(compare_ref_lalo and str(compare_ref_lalo).strip())
    ref_row_cfg = cfg.get("ref_row")
    ref_col_cfg = cfg.get("ref_col")
    has_ref_rc = ref_row_cfg is not None and ref_col_cfg is not None
    has_compare_ref = has_ref_rc or has_compare_ref_lalo

    with h5py.File(ts_path, "r") as ft:
        _assert_no_hdf5_external_storage(ft, "timeseries")
        _assert_no_hdf5_external_storage(ft, "date")
        attrs = read_h5_attrs(ft)
        dates = [attr_to_str(d) for d in ft["date"][:]]
        ds_ts = ft["timeseries"]
        n_dates, n_rows, n_cols = ds_ts.shape
        primary_grid = _extract_grid_entry(ts_path.name, attrs, (n_dates, n_rows, n_cols))

        if "row" in cfg and cfg["row"] is not None and "col" in cfg and cfg["col"] is not None:
            row = int(cfg["row"])
            col = int(cfg["col"])
        elif "lat" in cfg and cfg["lat"] is not None and "lon" in cfg and cfg["lon"] is not None:
            lat = float(cfg["lat"])
            lon = float(cfg["lon"])
            if not (math.isfinite(lat) and math.isfinite(lon)):
                raise WorkerError("INVALID_COORDS", "经纬度坐标必须为有限数值")
            row, col, _, _ = lalo_to_row_col(lat, lon, attrs)
        else:
            raise WorkerError("INVALID_COORDS", "请提供有效像元坐标 (row, col) 或经纬度 (lat, lon)")

        # NEVER clamp out-of-bounds queries to edge pixels!
        if not (0 <= row < n_rows and 0 <= col < n_cols):
            return {
                "ok": True,
                "status": "out_of_bounds",
                "row": row,
                "col": col,
                "shape": [n_rows, n_cols],
            }

        has_mask = False
        is_masked = False
        if msk_path is not None and _safe_confined_file(mintpy_dir, msk_path):
            has_mask = True
            with h5py.File(msk_path, "r") as fm:
                msk_key = "mask" if "mask" in fm else list(fm.keys())[0]
                _assert_no_hdf5_external_storage(fm, msk_key)
                m_grid = _extract_grid_entry(msk_path.name, read_h5_attrs(fm), fm[msk_key].shape)
                if not _companion_matches_primary(primary_grid, m_grid):
                    raise WorkerError(
                        "GRID_OR_CRS_MISMATCH",
                        f"Companion mask '{msk_path.name}' grid/CRS does not match primary timeseries grid.",
                    )
                is_masked = not bool(fm[msk_key][row, col])

        corr_series_m = np.array(ds_ts[:, row, col], dtype=np.float64)
        # Note: exact 0.0 is valid finite displacement; reject only non-finite or masked!
        if is_masked or not np.all(np.isfinite(corr_series_m)):
            p_lat, p_lon = row_col_to_lalo(row, col, attrs)
            early_ref_y = int(attrs["REF_Y"]) if "REF_Y" in attrs else None
            early_ref_x = int(attrs["REF_X"]) if "REF_X" in attrs else None
            early_ref_missing_or_oob = (
                early_ref_y is None
                or early_ref_x is None
                or not (0 <= early_ref_y < n_rows and 0 <= early_ref_x < n_cols)
            )
            early_ref_masked: bool | None = None
            if (
                not early_ref_missing_or_oob
                and early_ref_y is not None
                and early_ref_x is not None
                and msk_path is not None
                and _safe_confined_file(mintpy_dir, msk_path)
            ):
                with h5py.File(msk_path, "r") as fm_early:
                    msk_key_early = "mask" if "mask" in fm_early else list(fm_early.keys())[0]
                    _assert_no_hdf5_external_storage(fm_early, msk_key_early)
                    early_ref_masked = not bool(
                        fm_early[msk_key_early][early_ref_y, early_ref_x]
                    )
            return {
                "ok": True,
                "status": "masked_nodata",
                "row": row,
                "col": col,
                "lat": round(p_lat, 6),
                "lon": round(p_lon, 6),
                "has_mask": has_mask,
                "ref_masked": early_ref_masked,
                "ref_missing_or_oob": early_ref_missing_or_oob,
            }

        ref_corr_series_m: Any = None
        compare_ref_y: int | None = None
        compare_ref_x: int | None = None
        existing_rd = str(attrs.get("REF_DATE") or "").strip()
        ref_date_found = (existing_rd in dates) if existing_rd else bool(dates)
        ref_date_idx = dates.index(existing_rd) if existing_rd in dates else 0

        if has_ref_rc:
            compare_ref_y = int(ref_row_cfg)
            compare_ref_x = int(ref_col_cfg)
        elif has_compare_ref_lalo:
            try:
                p2 = [float(x.strip()) for x in str(compare_ref_lalo).split(",")]
            except ValueError:
                raise WorkerError("INVALID_REF_LALO", "参考点坐标格式应为 'lat,lon'")
            if len(p2) != 2 or not all(math.isfinite(x) for x in p2):
                raise WorkerError("INVALID_REF_LALO", "参考点坐标格式应为 'lat,lon'")
            ry2, rx2, _, _ = lalo_to_row_col(p2[0], p2[1], attrs)
            compare_ref_y = int(ry2)
            compare_ref_x = int(rx2)

        if compare_ref_y is not None and compare_ref_x is not None:
            if not (0 <= compare_ref_y < n_rows and 0 <= compare_ref_x < n_cols):
                raise WorkerError("REF_POINT_OUT_OF_BOUNDS", "对比参考点超出栅格范围")
            ref_masked = False
            if msk_path is not None and _safe_confined_file(mintpy_dir, msk_path):
                with h5py.File(msk_path, "r") as fm:
                    msk_key = "mask" if "mask" in fm else list(fm.keys())[0]
                    _assert_no_hdf5_external_storage(fm, msk_key)
                    ref_masked = not bool(fm[msk_key][compare_ref_y, compare_ref_x])
            ref_corr_series_m = np.array(ds_ts[:, compare_ref_y, compare_ref_x], dtype=np.float64)
            if ref_masked or not np.all(np.isfinite(ref_corr_series_m)):
                raise WorkerError("REF_POINT_NODATA", "对比参考点落在掩膜/无效区")
            # Shift active corrected timeseries directly so post-inversion corrections
            # are always preserved and timeseries_base.h5 is never required.
            diff_corr_m = corr_series_m - ref_corr_series_m
            corr_series_m = diff_corr_m - diff_corr_m[ref_date_idx]

    if _safe_confined_file(mintpy_dir, base_path):
        with h5py.File(base_path, "r") as fb:
            _assert_no_hdf5_external_storage(fb, "timeseries")
            fb_ds = fb["timeseries"]
            fb_dates: list[str] = []
            if "date" in fb:
                _assert_no_hdf5_external_storage(fb, "date")
                fb_dates = [attr_to_str(d) for d in fb["date"][:]]
            fb_grid = _extract_grid_entry(base_path.name, read_h5_attrs(fb), fb_ds.shape)
            aligned_base = (
                fb_ds.shape == (n_dates, n_rows, n_cols)
                and _companion_matches_primary(primary_grid, fb_grid)
                and (not fb_dates or fb_dates == dates)
            )
            if not aligned_base:
                raise WorkerError(
                    "GRID_OR_CRS_MISMATCH",
                    "Companion 'timeseries_base.h5' grid/CRS/dates do not match active timeseries.",
                )
            cand_raw_m = np.array(fb_ds[:, row, col], dtype=np.float64)
            if compare_ref_y is not None and compare_ref_x is not None:
                ref_raw_m = np.array(
                    fb_ds[:, compare_ref_y, compare_ref_x], dtype=np.float64
                )
                if np.all(np.isfinite(cand_raw_m)) and np.all(np.isfinite(ref_raw_m)):
                    diff_raw_m = cand_raw_m - ref_raw_m
                    raw_series_m = diff_raw_m - diff_raw_m[ref_date_idx]
                else:
                    raw_series_m = corr_series_m.copy()
            elif np.all(np.isfinite(cand_raw_m)):
                raw_series_m = cand_raw_m
            else:
                raw_series_m = corr_series_m.copy()
    else:
        raw_series_m = corr_series_m.copy()

    raw_mm = raw_series_m * 1000.0
    corr_mm = corr_series_m * 1000.0
    t_yr = np.array(dates_to_decimal_years(dates), dtype=np.float64)
    dt_yr = t_yr - t_yr[0]

    vel_mm_yr: float | None = None
    vstd_mm_yr: float | None = None
    if has_compare_ref:
        if n_dates >= 2:
            t_centered = t_yr - np.mean(t_yr)
            t_denom = float(np.sum(t_centered ** 2))
            if t_denom > 0.0:
                corr_m = corr_series_m
                m_mean = float(np.mean(corr_m))
                slope_m = float(np.sum(t_centered * (corr_m - m_mean)) / t_denom)
                pred_m = m_mean + t_centered * slope_m
                dof = max(1, n_dates - 2)
                rss_m = float(np.sum(np.square(corr_m - pred_m)))
                vstd_m = math.sqrt(rss_m / (dof * t_denom))
                vel_mm_yr = normalize_zero(round(slope_m * 1000.0, 4))
                vstd_mm_yr = normalize_zero(round(vstd_m * 1000.0, 4))
    else:
        with h5py.File(vel_path, "r") as fv:
            _assert_no_hdf5_external_storage(fv, "velocity")
            v_grid = _extract_grid_entry(vel_path.name, read_h5_attrs(fv), fv["velocity"].shape)
            if not _companion_matches_primary(primary_grid, v_grid):
                raise WorkerError(
                    "GRID_OR_CRS_MISMATCH",
                    f"Companion velocity '{vel_path.name}' grid/CRS does not match primary timeseries grid.",
                )
            v = float(fv["velocity"][row, col])
            if math.isfinite(v):
                vel_mm_yr = normalize_zero(round(v * 1000.0, 4))
            if "velocityStd" in fv:
                _assert_no_hdf5_external_storage(fv, "velocityStd")
                vs = float(fv["velocityStd"][row, col])
                if math.isfinite(vs):
                    vstd_mm_yr = normalize_zero(round(vs * 1000.0, 4))

    tcoh_val: float | None = None
    if _safe_confined_file(mintpy_dir, tcoh_path):
        with h5py.File(tcoh_path, "r") as fc:
            if "temporalCoherence" in fc:
                _assert_no_hdf5_external_storage(fc, "temporalCoherence")
                tc_grid = _extract_grid_entry(tcoh_path.name, read_h5_attrs(fc), fc["temporalCoherence"].shape)
                if not _companion_matches_primary(primary_grid, tc_grid):
                    raise WorkerError(
                        "GRID_OR_CRS_MISMATCH",
                        f"Companion '{tcoh_path.name}' grid/CRS does not match primary timeseries grid.",
                    )
                tc = float(fc["temporalCoherence"][row, col])
                if math.isfinite(tc):
                    tcoh_val = round(tc, 4)

    dem_height_m: float | None = None
    if geom_path is not None and _safe_confined_file(mintpy_dir, geom_path):
        with h5py.File(geom_path, "r") as fg:
            if "height" in fg:
                _assert_no_hdf5_external_storage(fg, "height")
                h_grid = _extract_grid_entry(geom_path.name, read_h5_attrs(fg), fg["height"].shape)
                if not _companion_matches_primary(primary_grid, h_grid):
                    raise WorkerError(
                        "GRID_OR_CRS_MISMATCH",
                        f"Companion '{geom_path.name}' grid/CRS does not match primary timeseries grid.",
                    )
                hv = float(fg["height"][row, col])
                if math.isfinite(hv):
                    dem_height_m = round(hv, 2)

    if fit_model == "linear_seasonal" and len(dates) >= 5:
        A = np.column_stack(
            [
                np.ones_like(dt_yr),
                dt_yr,
                np.sin(2.0 * math.pi * dt_yr),
                np.cos(2.0 * math.pi * dt_yr),
            ]
        )
    else:
        A = np.column_stack([np.ones_like(dt_yr), dt_yr])
    coef, *_ = np.linalg.lstsq(A, corr_mm, rcond=None)
    fitted_mm = A @ coef
    resid_mm = corr_mm - fitted_mm
    fit_rms_mm = float(np.sqrt(np.mean(np.square(resid_mm)))) if resid_mm.size else 0.0

    p_lat, p_lon = row_col_to_lalo(row, col, attrs)
    sensor_meta = _extract_sensor_metadata(attrs)
    if compare_ref_y is not None and compare_ref_x is not None:
        px_ref_y: int | None = compare_ref_y
        px_ref_x: int | None = compare_ref_x
        px_ref_lat: float | None
        px_ref_lon: float | None
        px_ref_lat, px_ref_lon = row_col_to_lalo(compare_ref_y, compare_ref_x, attrs)
    else:
        px_ref_y = int(attrs["REF_Y"]) if "REF_Y" in attrs else None
        px_ref_x = int(attrs["REF_X"]) if "REF_X" in attrs else None
        px_ref_lat = float(attrs["REF_LAT"]) if "REF_LAT" in attrs else None
        px_ref_lon = float(attrs["REF_LON"]) if "REF_LON" in attrs else None
        if px_ref_y is not None and px_ref_x is not None and (px_ref_lat is None or px_ref_lon is None or abs(px_ref_lat) > 90.0 or abs(px_ref_lon) > 180.0):
            px_ref_lat, px_ref_lon = row_col_to_lalo(px_ref_y, px_ref_x, attrs)
    ref_ts_val_m: float | None = None
    ref_tcoh_val: float | None = None
    ref_dem_val: float | None = None
    ref_ts_nonfinite = False
    ref_tcoh_nonfinite = False
    ref_dem_nonfinite = False
    ref_masked_val: bool | None = None
    ref_missing_or_oob = (
        px_ref_y is None
        or px_ref_x is None
        or not (0 <= px_ref_y < n_rows and 0 <= px_ref_x < n_cols)
    )
    if not ref_missing_or_oob and px_ref_y is not None and px_ref_x is not None:
        if msk_path is not None and _safe_confined_file(mintpy_dir, msk_path):
            with h5py.File(msk_path, "r") as fm_ref:
                msk_key_ref = "mask" if "mask" in fm_ref else list(fm_ref.keys())[0]
                _assert_no_hdf5_external_storage(fm_ref, msk_key_ref)
                ref_masked_val = not bool(fm_ref[msk_key_ref][px_ref_y, px_ref_x])
        if compare_ref_y is not None and compare_ref_x is not None:
            ref_ts_val_m = 0.0
        elif ref_date_found:
            try:
                with h5py.File(ts_path, "r") as ft_ref:
                    _assert_no_hdf5_external_storage(ft_ref, "timeseries")
                    rv = float(ft_ref["timeseries"][ref_date_idx, px_ref_y, px_ref_x])
                    if math.isfinite(rv):
                        ref_ts_val_m = normalize_zero(rv)
                    else:
                        ref_ts_nonfinite = True
            except WorkerError:
                raise
            except Exception:
                ref_ts_nonfinite = True
        if _safe_confined_file(mintpy_dir, tcoh_path):
            try:
                with h5py.File(tcoh_path, "r") as fc_ref:
                    if "temporalCoherence" in fc_ref:
                        _assert_no_hdf5_external_storage(fc_ref, "temporalCoherence")
                        tv = float(fc_ref["temporalCoherence"][px_ref_y, px_ref_x])
                        if math.isfinite(tv):
                            ref_tcoh_val = round(tv, 4)
                        else:
                            ref_tcoh_nonfinite = True
            except WorkerError:
                raise
            except Exception:
                ref_tcoh_nonfinite = True
        if geom_path is not None and _safe_confined_file(mintpy_dir, geom_path):
            try:
                with h5py.File(geom_path, "r") as fg_ref:
                    if "height" in fg_ref:
                        _assert_no_hdf5_external_storage(fg_ref, "height")
                        hv = float(fg_ref["height"][px_ref_y, px_ref_x])
                        if math.isfinite(hv):
                            ref_dem_val = round(hv, 2)
                        else:
                            ref_dem_nonfinite = True
            except WorkerError:
                raise
            except Exception:
                ref_dem_nonfinite = True
    return {
        "ok": True,
        "status": "ok",
        "row": row,
        "col": col,
        "lat": round(p_lat, 6),
        "lon": round(p_lon, 6),
        "unit": "mm",
        "los_sign": sensor_meta["los_sign"],
        "los_sign_explicit": sensor_meta["los_sign_explicit"],
        "wavelength_m": sensor_meta["wavelength_m"],
        "orbit_direction": sensor_meta["orbit_direction"],
        "has_mask": has_mask,
        "ref_date_found": ref_date_found,
        "ref_ts_value_m": ref_ts_val_m,
        "ref_ts_nonfinite": ref_ts_nonfinite,
        "ref_temporal_coherence": ref_tcoh_val,
        "ref_tcoh_nonfinite": ref_tcoh_nonfinite,
        "ref_dem_height_m": ref_dem_val,
        "ref_dem_nonfinite": ref_dem_nonfinite,
        "ref_masked": ref_masked_val,
        "ref_missing_or_oob": ref_missing_or_oob,
        "reference_date": existing_rd or (dates[0] if dates else None),
        "reference_y": px_ref_y,
        "reference_x": px_ref_x,
        "reference_lat": px_ref_lat,
        "reference_lon": px_ref_lon,
        "compare_reference_applied": has_compare_ref,
        "velocity_mm_yr": vel_mm_yr,
        "velocity_std_mm_yr": vstd_mm_yr,
        "fitted_velocity_mm_yr": normalize_zero(round(float(coef[1]), 4)) if len(coef) > 1 else vel_mm_yr,
        "temporal_coherence": tcoh_val,
        "dem_height_m": dem_height_m,
        "fit_model": fit_model,
        "fit_rms_mm": normalize_zero(round(fit_rms_mm, 3)),
        "dates": dates,
        "raw_mm": [normalize_zero(round(float(x), 3)) for x in raw_mm],
        "corrected_mm": [normalize_zero(round(float(x), 3)) for x in corr_mm],
        "fitted_mm": [normalize_zero(round(float(x), 3)) for x in fitted_mm],
        "residual_mm": [normalize_zero(round(float(x), 3)) for x in resid_mm],
    }


def _parse_optional_float(val: Any) -> float | None:
    if val is None:
        return None
    try:
        num = float(str(val).strip())
    except (TypeError, ValueError):
        return None
    return num if math.isfinite(num) else None


def _parse_optional_int(val: Any) -> int | None:
    if val is None:
        return None
    try:
        return int(str(val).strip())
    except (TypeError, ValueError):
        return None


def _extract_sensor_metadata(attrs: dict[str, Any]) -> dict[str, Any]:
    platform = str(attrs.get("PLATFORM") or attrs.get("sensor") or "").strip() or None
    wavelength_m = _parse_optional_float(attrs.get("WAVELENGTH"))
    orbit_raw = str(attrs.get("ORBIT_DIRECTION") or "").strip().upper()
    if orbit_raw in ("A", "ASC", "ASCENDING"):
        orbit_direction: str | None = "ASCENDING"
    elif orbit_raw in ("D", "DESC", "DESCENDING"):
        orbit_direction = "DESCENDING"
    else:
        orbit_direction = orbit_raw or None
    track_number = str(attrs.get("RELATIVE_ORBIT") or attrs.get("TRACK") or "").strip() or None
    look_raw = str(attrs.get("LOOK_DIRECTION") or attrs.get("ANTENNA_SIDE") or "").strip().upper()
    look_direction = look_raw or None
    raw_sign = attrs.get("LOS_SIGN") or attrs.get("EOSTAGE_LOS_SIGN")
    if raw_sign is not None and str(raw_sign).strip():
        los_sign = str(raw_sign).strip()
        los_sign_explicit = True
    else:
        los_sign = "positive_toward_satellite"
        los_sign_explicit = False
    return {
        "platform": platform,
        "wavelength_m": wavelength_m,
        "orbit_direction": orbit_direction,
        "track_number": track_number,
        "look_direction": look_direction,
        "los_sign": los_sign,
        "los_sign_explicit": los_sign_explicit,
    }


def _extract_grid_entry(name: str, attrs: dict[str, Any], shape: tuple[int, ...]) -> dict[str, Any]:
    if len(shape) == 3:
        n_rows, n_cols = int(shape[1]), int(shape[2])
    else:
        n_rows, n_cols = int(shape[0]), int(shape[1])
    epsg = _parse_optional_int(attrs.get("EPSG"))
    utm_zone = str(attrs.get("UTM_ZONE") or "").strip().upper() or None
    return {
        "name": name,
        "n_rows": n_rows,
        "n_cols": n_cols,
        "crs_epsg": epsg,
        "crs_utm_zone": utm_zone,
        "x_first": _parse_optional_float(attrs.get("X_FIRST")),
        "y_first": _parse_optional_float(attrs.get("Y_FIRST")),
        "x_step": _parse_optional_float(attrs.get("X_STEP")),
        "y_step": _parse_optional_float(attrs.get("Y_STEP")),
    }


def _is_projected_crs(attrs: dict[str, Any]) -> bool:
    epsg = _parse_optional_int(attrs.get("EPSG"))
    if epsg is not None:
        return epsg != 4326
    utm_zone = str(attrs.get("UTM_ZONE") or "").strip()
    return bool(utm_zone)


def _estimate_pixel_spacing_m(row: int, col: int, attrs: dict[str, Any]) -> tuple[float, float]:
    x_step = abs(_parse_optional_float(attrs.get("X_STEP")) or 0.0)
    y_step = abs(_parse_optional_float(attrs.get("Y_STEP")) or 0.0)
    if _is_projected_crs(attrs):
        return (x_step if x_step > 0 else 40.0, y_step if y_step > 0 else 40.0)
    lat, _ = row_col_to_lalo(row, col, attrs)
    cos_lat = max(0.01, abs(math.cos(math.radians(lat))))
    dx_m = x_step * 111_320.0 * cos_lat if x_step > 0 else 40.0
    dy_m = y_step * 110_574.0 if y_step > 0 else 40.0
    return (dx_m, dy_m)


def _great_circle_waypoints(
    start_lat: float,
    start_lon: float,
    end_lat: float,
    end_lon: float,
    n_samples: int,
) -> list[tuple[float, float]]:
    """Generate `n_samples` waypoints along the spherical great-circle path (antimeridian-safe)."""
    p1 = math.radians(start_lat)
    l1 = math.radians(start_lon)
    p2 = math.radians(end_lat)
    l2 = math.radians(end_lon)

    v1 = (math.cos(p1) * math.cos(l1), math.cos(p1) * math.sin(l1), math.sin(p1))
    v2 = (math.cos(p2) * math.cos(l2), math.cos(p2) * math.sin(l2), math.sin(p2))
    dot = max(-1.0, min(1.0, v1[0] * v2[0] + v1[1] * v2[1] + v1[2] * v2[2]))
    omega = math.acos(dot)

    if omega < 1e-12:
        return [(start_lat, start_lon) for _ in range(n_samples)]

    sin_omega = math.sin(omega)
    out: list[tuple[float, float]] = []
    for i in range(n_samples):
        f = float(i) / float(n_samples - 1)
        if i == 0:
            out.append((start_lat, start_lon))
            continue
        if i == n_samples - 1:
            out.append((end_lat, end_lon))
            continue
        w1 = math.sin((1.0 - f) * omega) / sin_omega
        w2 = math.sin(f * omega) / sin_omega
        x = w1 * v1[0] + w2 * v2[0]
        y = w1 * v1[1] + w2 * v2[1]
        z = w1 * v1[2] + w2 * v2[2]
        lat = math.degrees(math.atan2(z, math.hypot(x, y)))
        lon = math.degrees(math.atan2(y, x))
        out.append((lat, lon))
    return out


def _bresenham_line(r0: int, c0: int, r1: int, c1: int) -> list[tuple[int, int]]:
    """Return integer pixel coordinates along the 1-px segment from (r0, c0) to (r1, c1)."""
    pts: list[tuple[int, int]] = []
    dr = abs(r1 - r0)
    dc = abs(c1 - c0)
    sr = 1 if r0 < r1 else -1
    sc = 1 if c0 < c1 else -1
    err = dr - dc
    r, c = r0, c0
    while True:
        pts.append((r, c))
        if r == r1 and c == c1:
            break
        e2 = 2 * err
        if e2 > -dc:
            err -= dc
            r += sr
        if e2 < dr:
            err += dr
            c += sc
    return pts


def _sample_swath_mean(
    arr: Any,
    r_local: int,
    c_local: int,
    half_r: int,
    half_c: int,
    dx_m: float,
    dy_m: float,
    tangent_xy: tuple[float, float],
    swath_width_m: float,
    mask_arr: Any | None,
) -> float | None:
    """Average valid pixels inside a true perpendicular swath centered at `(r_local, c_local)`.

    Projects pixel offsets `(x_m, y_m)` onto the local metric tangent/normal basis
    `(t_hat, n_hat)` and retains pixels with `|offset . n_hat| <= W/2` and
    along-track thickness `|offset . t_hat| <= 0.5 * hypot(dx_m * tx, dy_m * ty)`
    (always including the center pixel).
    """
    import numpy as np

    n_rows, n_cols = arr.shape
    r0 = max(0, r_local - half_r)
    r1 = min(n_rows, r_local + half_r + 1)
    c0 = max(0, c_local - half_c)
    c1 = min(n_cols, c_local + half_c + 1)
    patch = np.array(arr[r0:r1, c0:c1], dtype=np.float64)
    if mask_arr is not None:
        mpatch = np.array(mask_arr[r0:r1, c0:c1], dtype=bool)
        patch = np.where(mpatch, patch, np.nan)

    if swath_width_m > 0.0:
        tx, ty = tangent_xy
        t_norm = math.hypot(tx, ty)
        if t_norm > 0.0:
            tx /= t_norm
            ty /= t_norm
            nx, ny = -ty, tx
            half_w = swath_width_m * 0.5
            along_tol = 0.5 * math.hypot(dx_m * tx, dy_m * ty)
            rr = np.arange(r0, r1, dtype=np.float64)[:, None]
            cc = np.arange(c0, c1, dtype=np.float64)[None, :]
            # East (+x) aligns with +col; North (+y) aligns with -row for north-up rasters.
            ox = (cc - float(c_local)) * dx_m
            oy = (float(r_local) - rr) * dy_m
            perp = np.abs(ox * nx + oy * ny)
            along = np.abs(ox * tx + oy * ty)
            swath_mask = (perp <= half_w) & (along <= max(along_tol, 1e-6))
            swath_mask[r_local - r0, c_local - c0] = True
            patch = np.where(swath_mask, patch, np.nan)

    finite = patch[np.isfinite(patch)]
    if finite.size == 0:
        return None
    return normalize_zero(float(np.mean(finite)))


def _normalize_crs_signature(
    epsg: int | None, utm_zone: str | None
) -> tuple[str, Any] | None:
    """Normalize EPSG / UTM_ZONE to a canonical CRS signature (EPSG takes precedence)."""
    if epsg is not None:
        return ("EPSG", int(epsg))
    if utm_zone:
        zone = str(utm_zone).strip().upper()
        match = re.fullmatch(r"(\d{1,2})\s*([NS])", zone)
        if match:
            zone_num = int(match.group(1))
            if 1 <= zone_num <= 60:
                return ("EPSG", (32700 if match.group(2) == "S" else 32600) + zone_num)
        return ("UTM", zone)
    return None


def _companion_matches_primary(primary: dict[str, Any], comp: dict[str, Any]) -> bool:
    if primary["n_rows"] != comp["n_rows"] or primary["n_cols"] != comp["n_cols"]:
        return False
    p_crs = _normalize_crs_signature(primary.get("crs_epsg"), primary.get("crs_utm_zone"))
    c_crs = _normalize_crs_signature(comp.get("crs_epsg"), comp.get("crs_utm_zone"))
    if p_crs != c_crs:
        return False
    for key in ("x_first", "y_first", "x_step", "y_step"):
        pv = primary.get(key)
        cv = comp.get(key)
        if (pv is None) != (cv is None):
            return False
        if pv is not None and cv is not None and abs(pv - cv) > 1e-9:
            return False
    return True


def _chunked_streaming_stats(
    dataset: Any,
    mask_dataset: Any | None,
    *,
    scale: float = 1.0,
    percentiles: tuple[float, ...] = (2.0, 50.0, 98.0),
    max_reservoir: int = 65_536,
    chunk_rows: int = 256,
) -> dict[str, Any]:
    """Compute exact count/min/max/std (Welford) and bounded-memory percentiles via row chunks."""
    import numpy as np

    n_rows, n_cols = dataset.shape
    total_pixels = int(n_rows * n_cols)
    valid_count = 0
    vmin: float | None = None
    vmax: float | None = None
    mean = 0.0
    m2 = 0.0
    reservoir = np.empty(0, dtype=np.float64)
    rng = np.random.default_rng(0)

    # Dynamic row/column chunk sizing strictly bounded under 16 MiB per chunk (safe on ultra-wide rasters).
    chunk_budget_bytes = 16 * 1024 * 1024
    bytes_per_elem = 8 + (1 if mask_dataset is not None else 0)
    if n_cols * bytes_per_elem > chunk_budget_bytes:
        eff_chunk_rows = 1
        eff_chunk_cols = max(1, chunk_budget_bytes // bytes_per_elem)
    else:
        eff_chunk_rows = max(
            1, min(chunk_rows, chunk_budget_bytes // max(1, n_cols * bytes_per_elem))
        )
        eff_chunk_cols = n_cols

    for r0 in range(0, n_rows, eff_chunk_rows):
        r1 = min(n_rows, r0 + eff_chunk_rows)
        for c0 in range(0, n_cols, eff_chunk_cols):
            c1 = min(n_cols, c0 + eff_chunk_cols)
            chunk = np.array(dataset[r0:r1, c0:c1], dtype=np.float64) * scale
            valid = np.isfinite(chunk)
            if mask_dataset is not None:
                mchunk = np.array(mask_dataset[r0:r1, c0:c1], dtype=bool)
                valid = valid & mchunk
            vals = chunk[valid]
            if vals.size == 0:
                continue

            c_min = float(np.min(vals))
            c_max = float(np.max(vals))
            vmin = c_min if vmin is None else min(vmin, c_min)
            vmax = c_max if vmax is None else max(vmax, c_max)

            # Parallel Chan-Golub-LeVeque variance merge with existing state.
            nb = int(vals.size)
            mb = float(np.mean(vals))
            m2b = float(np.sum(np.square(vals - mb)))
            if valid_count == 0:
                mean = mb
                m2 = m2b
                valid_count = nb
            else:
                na = valid_count
                delta = mb - mean
                n_tot = na + nb
                mean = mean + delta * (nb / n_tot)
                m2 = m2 + m2b + delta * delta * (na * nb / n_tot)
                valid_count = n_tot

            # Bounded reservoir update (exact when valid_count <= max_reservoir).
            if reservoir.size < max_reservoir:
                space = max_reservoir - reservoir.size
                take = min(space, vals.size)
                reservoir = np.concatenate([reservoir, vals[:take]])
                overflow = vals[take:]
            else:
                overflow = vals
            if overflow.size > 0:
                seen_before = valid_count - int(overflow.size)
                # Vectorized Algorithm R replacement indices.
                idx = np.arange(seen_before, valid_count, dtype=np.int64)
                draws = rng.integers(0, idx + 1)
                keep = draws < max_reservoir
                if np.any(keep):
                    reservoir[draws[keep]] = overflow[keep]

    std = math.sqrt(m2 / valid_count) if valid_count > 0 else None
    pct_vals: list[float | None] = [None for _ in percentiles]
    if reservoir.size > 0:
        computed = np.percentile(reservoir, list(percentiles))
        pct_vals = [float(v) for v in computed]

    return {
        "valid_pixels": valid_count,
        "total_pixels": total_pixels,
        "vmin": vmin,
        "vmax": vmax,
        "std": std,
        "percentiles": pct_vals,
        "percentile_method": "exact" if valid_count <= max_reservoir else "reservoir_sample",
        "reservoir_sample_size": int(reservoir.size),
    }


def _nearest_date(target: str, dates: list[str]) -> str | None:
    if not dates:
        return None
    try:
        t_val = int(target[:8])
        return min(dates, key=lambda d: abs(int(d[:8]) - t_val))
    except ValueError:
        return dates[-1]


def mode_query_profile(cfg: dict[str, Any]) -> dict[str, Any]:
    """Read-only transect extraction using windowed HDF5 reads, great-circle waypoints,
    true perpendicular swath averaging, and 1-px Bresenham segment gradient screening.

    Never clamps out-of-bounds samples and never fabricates zeros for masked/NaN pixels.
    """
    import h5py
    import numpy as np

    mintpy_dir = Path(cfg["mintpy_dir"])
    start_lat = float(cfg["start_lat"])
    start_lon = float(cfg["start_lon"])
    end_lat = float(cfg["end_lat"])
    end_lon = float(cfg["end_lon"])
    n_samples = int(cfg.get("n_samples") or 64)
    swath_width_m = float(cfg.get("swath_width_m") or 0.0)
    epoch_date_req = str(cfg.get("epoch_date") or "").strip() or None

    if not all(math.isfinite(v) for v in (start_lat, start_lon, end_lat, end_lon, swath_width_m)):
        raise WorkerError("INVALID_COORDS", "剖面端点坐标和带宽必须为有限数值")
    if not (2 <= n_samples <= 512):
        raise WorkerError("INVALID_PROFILE_SAMPLES", "n_samples 必须在 2..=512 范围内")
    if not (0.0 <= swath_width_m <= 5000.0):
        raise WorkerError("INVALID_SWATH_WIDTH", "swath_width_m 必须在 0..=5000 范围内")

    vel_path, ts_path, msk_path = resolve_active_result_files(mintpy_dir, require_timeseries=False)
    geom_path = locate_geometry_file(mintpy_dir)
    tcoh_path = resolve_temporal_coherence_file(mintpy_dir)

    with h5py.File(vel_path, "r") as fv:
        _assert_no_hdf5_external_storage(fv, "velocity")
        attrs = read_h5_attrs(fv)
        vel_ds = fv["velocity"]
        n_rows, n_cols = int(vel_ds.shape[0]), int(vel_ds.shape[1])

    sensor_meta = _extract_sensor_metadata(attrs)
    primary_grid = _extract_grid_entry(vel_path.name, attrs, (n_rows, n_cols))

    # Build spherical great-circle waypoints and map to pixel coordinates before reading HDF5 data.
    waypoints = _great_circle_waypoints(start_lat, start_lon, end_lat, end_lon, n_samples)
    mapped: list[tuple[int, float, float, int, int]] = []
    in_bounds_rc: list[tuple[int, int]] = []
    any_oob = False
    for i, (lat, lon) in enumerate(waypoints):
        row, col, _, _ = lalo_to_row_col(lat, lon, attrs)
        mapped.append((i, lat, lon, int(row), int(col)))
        if 0 <= row < n_rows and 0 <= col < n_cols:
            in_bounds_rc.append((int(row), int(col)))
        else:
            any_oob = True

    # Validate epoch_date strictly before allocating hyperslabs.
    dates: list[str] = []
    epoch_date_used: str | None = None
    epoch_idx: int | None = None
    has_ts = ts_path is not None and _safe_confined_file(mintpy_dir, ts_path)
    if epoch_date_req is not None and not has_ts:
        raise WorkerError(
            "EPOCH_DATE_NOT_FOUND",
            f"Requested epoch_date '{epoch_date_req}' cannot be loaded because timeseries.h5 is absent.",
            {"requested_epoch_date": epoch_date_req},
        )
    if has_ts and ts_path is not None:
        with h5py.File(ts_path, "r") as ft:
            _assert_no_hdf5_external_storage(ft, "date")
            dates = [attr_to_str(d) for d in ft["date"][:]]
            if epoch_date_req is not None:
                if epoch_date_req not in dates:
                    raise WorkerError(
                        "EPOCH_DATE_NOT_FOUND",
                        f"Requested epoch_date '{epoch_date_req}' not found in timeseries ({dates[0] if dates else 'empty'}..{dates[-1] if dates else 'empty'}).",
                        {
                            "requested_epoch_date": epoch_date_req,
                            "start_date": dates[0] if dates else None,
                            "end_date": dates[-1] if dates else None,
                            "nearest_date": _nearest_date(epoch_date_req, dates),
                        },
                    )
                epoch_idx = dates.index(epoch_date_req)
                epoch_date_used = epoch_date_req
            elif dates:
                epoch_idx = len(dates) - 1
                epoch_date_used = dates[epoch_idx]

    if not in_bounds_rc:
        return {
            "ok": True,
            "status": "out_of_bounds",
            "unit": "mm",
            "los_sign": sensor_meta["los_sign"],
            "los_sign_explicit": sensor_meta["los_sign_explicit"],
            "epoch_date": epoch_date_used,
            "effective_swath_width_m": 0.0,
            "max_segment_gradient_mm_per_px": None,
            "wavelength_m": sensor_meta["wavelength_m"],
            "orbit_direction": sensor_meta["orbit_direction"],
            "dates": dates,
            "samples": [
                {
                    "index": i,
                    "lat": round(lat, 6),
                    "lon": round(lon, 6),
                    "row": r,
                    "col": c,
                    "valid": False,
                    "velocity_m_yr": None,
                    "velocity_std_m_yr": None,
                    "cumulative_disp_m": None,
                    "temporal_coherence": None,
                    "dem_height_m": None,
                }
                for (i, lat, lon, r, c) in mapped
            ],
        }

    # Estimate local metric spacing & swath margin for minimal bounding hyperslab read.
    mid_r, mid_c = in_bounds_rc[len(in_bounds_rc) // 2]
    dx_m, dy_m = _estimate_pixel_spacing_m(mid_r, mid_c, attrs)
    max_half_px = 64
    half_c = min(max_half_px, max(0, int(math.ceil((swath_width_m * 0.5) / max(dx_m, 1e-6))))) if swath_width_m > 0 else 0
    half_r = min(max_half_px, max(0, int(math.ceil((swath_width_m * 0.5) / max(dy_m, 1e-6))))) if swath_width_m > 0 else 0

    # Local metric tangent & unit normal vectors along the transect (East=+col, North=-row).
    r_start, c_start = in_bounds_rc[0]
    r_end, c_end = in_bounds_rc[-1]
    tx = float(c_end - c_start) * dx_m
    ty = float(r_start - r_end) * dy_m
    t_norm = math.hypot(tx, ty)
    if t_norm < 1e-9:
        tx, ty = 1.0, 0.0
        nx, ny = 0.0, 1.0
    else:
        nx, ny = -ty / t_norm, tx / t_norm

    # True effective swath width achievable along the local normal within the clamped pixel window.
    if swath_width_m > 0.0:
        lim_x = (half_c * dx_m) / abs(nx) if abs(nx) > 1e-9 else float("inf")
        lim_y = (half_r * dy_m) / abs(ny) if abs(ny) > 1e-9 else float("inf")
        effective_swath_width_m = min(swath_width_m, 2.0 * min(lim_x, lim_y))
    else:
        effective_swath_width_m = 0.0

    r_min = max(0, min(r for r, _ in in_bounds_rc) - half_r)
    r_max = min(n_rows - 1, max(r for r, _ in in_bounds_rc) + half_r)
    c_min = max(0, min(c for _, c in in_bounds_rc) - half_c)
    c_max = min(n_cols - 1, max(c for _, c in in_bounds_rc) + half_c)

    def _validate_open_companion_ds(h5_handle: Any, path: Path, key: str) -> Any:
        _assert_no_hdf5_external_storage(h5_handle, key)
        ds = h5_handle[key]
        grid = _extract_grid_entry(path.name, read_h5_attrs(h5_handle), ds.shape)
        if not _companion_matches_primary(primary_grid, grid):
            raise WorkerError(
                "GRID_OR_CRS_MISMATCH",
                f"Companion layer '{path.name}' grid/CRS does not match primary velocity grid.",
            )
        return ds

    max_seg_grad_mm_per_px: float | None = None
    samples: list[dict[str, Any]] = []

    # Open, validate, and read every dataset on the exact same h5py.File handle (no reopen TOCTOU).
    from contextlib import ExitStack

    with ExitStack() as stack:
        fv = stack.enter_context(h5py.File(vel_path, "r"))
        _assert_no_hdf5_external_storage(fv, "velocity")
        vel_ds_h = fv["velocity"]
        vstd_ds_h = None
        if "velocityStd" in fv:
            _assert_no_hdf5_external_storage(fv, "velocityStd")
            vstd_ds_h = fv["velocityStd"]

        mask_ds_h = None
        if msk_path is not None and _safe_confined_file(mintpy_dir, msk_path):
            fm = stack.enter_context(h5py.File(msk_path, "r"))
            msk_key_name = "mask" if "mask" in fm else list(fm.keys())[0]
            mask_ds_h = _validate_open_companion_ds(fm, msk_path, msk_key_name)

        tcoh_ds_h = None
        if _safe_confined_file(mintpy_dir, tcoh_path):
            fc = stack.enter_context(h5py.File(tcoh_path, "r"))
            if "temporalCoherence" in fc:
                tcoh_ds_h = _validate_open_companion_ds(fc, tcoh_path, "temporalCoherence")

        dem_ds_h = None
        if geom_path is not None and _safe_confined_file(mintpy_dir, geom_path):
            fg = stack.enter_context(h5py.File(geom_path, "r"))
            if "height" in fg:
                dem_ds_h = _validate_open_companion_ds(fg, geom_path, "height")

        ts_ds_h = None
        if has_ts and ts_path is not None and epoch_idx is not None:
            ft = stack.enter_context(h5py.File(ts_path, "r"))
            ts_ds_h = _validate_open_companion_ds(ft, ts_path, "timeseries")

        # True concurrent bounding-box budget across all present layers plus 2x headroom.
        float_layers = (
            1
            + (1 if vstd_ds_h is not None else 0)
            + (1 if tcoh_ds_h is not None else 0)
            + (1 if dem_ds_h is not None else 0)
            + (1 if ts_ds_h is not None else 0)
        )
        mask_bytes_per_px = 1 if mask_ds_h is not None else 0
        bytes_per_px = float_layers * 8 + mask_bytes_per_px
        profile_bbox_bytes = (r_max - r_min + 1) * (c_max - c_min + 1) * bytes_per_px * 2
        use_single_window = profile_bbox_bytes <= 32 * 1024 * 1024

        if use_single_window:
            # Fast bounded single-hyperslab read inside [r_min:r_max+1, c_min:c_max+1].
            vel_win = np.array(vel_ds_h[r_min : r_max + 1, c_min : c_max + 1], dtype=np.float64)
            vstd_win = (
                np.array(vstd_ds_h[r_min : r_max + 1, c_min : c_max + 1], dtype=np.float64)
                if vstd_ds_h is not None
                else None
            )
            mask_win = (
                np.array(mask_ds_h[r_min : r_max + 1, c_min : c_max + 1], dtype=bool)
                if mask_ds_h is not None
                else None
            )
            tcoh_win = (
                np.array(tcoh_ds_h[r_min : r_max + 1, c_min : c_max + 1], dtype=np.float64)
                if tcoh_ds_h is not None
                else None
            )
            dem_win = (
                np.array(dem_ds_h[r_min : r_max + 1, c_min : c_max + 1], dtype=np.float64)
                if dem_ds_h is not None
                else None
            )
            cum_win = (
                np.array(ts_ds_h[epoch_idx, r_min : r_max + 1, c_min : c_max + 1], dtype=np.float64)
                if ts_ds_h is not None and epoch_idx is not None
                else None
            )

            if cum_win is not None:
                prev_in_bounds: tuple[int, int] | None = None
                for _, _, _, r, c in mapped:
                    if not (0 <= r < n_rows and 0 <= c < n_cols):
                        prev_in_bounds = None
                        continue
                    if prev_in_bounds is not None:
                        seg_pts = _bresenham_line(prev_in_bounds[0], prev_in_bounds[1], r, c)
                        prev_val: tuple[float, int, int] | None = None
                        for sr, sc in seg_pts:
                            lr, lc = sr - r_min, sc - c_min
                            if not (0 <= lr < cum_win.shape[0] and 0 <= lc < cum_win.shape[1]):
                                prev_val = None
                                continue
                            is_ok = True if mask_win is None else bool(mask_win[lr, lc])
                            val_m = float(cum_win[lr, lc])
                            if is_ok and math.isfinite(val_m):
                                if prev_val is not None:
                                    d_px = math.hypot(sr - prev_val[1], sc - prev_val[2])
                                    if d_px > 0.0:
                                        g_mm = abs(val_m - prev_val[0]) * 1000.0 / d_px
                                        max_seg_grad_mm_per_px = (
                                            g_mm
                                            if max_seg_grad_mm_per_px is None
                                            else max(max_seg_grad_mm_per_px, g_mm)
                                        )
                                prev_val = (val_m, sr, sc)
                            else:
                                prev_val = None
                    prev_in_bounds = (r, c)

            for i, lat, lon, row, col in mapped:
                if not (0 <= row < n_rows and 0 <= col < n_cols):
                    samples.append(
                        {
                            "index": i,
                            "lat": round(lat, 6),
                            "lon": round(lon, 6),
                            "row": row,
                            "col": col,
                            "valid": False,
                            "velocity_m_yr": None,
                            "velocity_std_m_yr": None,
                            "cumulative_disp_m": None,
                            "temporal_coherence": None,
                            "dem_height_m": None,
                        }
                    )
                    continue

                lr, lc = row - r_min, col - c_min
                v_val = _sample_swath_mean(vel_win, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, mask_win)
                vs_val = _sample_swath_mean(vstd_win, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, mask_win) if vstd_win is not None else None
                cum_val = _sample_swath_mean(cum_win, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, mask_win) if cum_win is not None else None
                tc_val = _sample_swath_mean(tcoh_win, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, mask_win) if tcoh_win is not None else None
                dem_val = _sample_swath_mean(dem_win, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, mask_win) if dem_win is not None else None
                is_valid = v_val is not None or cum_val is not None
                samples.append(
                    {
                        "index": i,
                        "lat": round(lat, 6),
                        "lon": round(lon, 6),
                        "row": row,
                        "col": col,
                        "valid": is_valid,
                        "velocity_m_yr": v_val,
                        "velocity_std_m_yr": vs_val,
                        "cumulative_disp_m": cum_val,
                        "temporal_coherence": tc_val,
                        "dem_height_m": dem_val,
                    }
                )
        else:
            # Large diagonal / multi-layer transect fallback: strictly bounded per-sample local window reads.
            prev_in_bounds = None
            for i, lat, lon, row, col in mapped:
                if not (0 <= row < n_rows and 0 <= col < n_cols):
                    prev_in_bounds = None
                    samples.append(
                        {
                            "index": i,
                            "lat": round(lat, 6),
                            "lon": round(lon, 6),
                            "row": row,
                            "col": col,
                            "valid": False,
                            "velocity_m_yr": None,
                            "velocity_std_m_yr": None,
                            "cumulative_disp_m": None,
                            "temporal_coherence": None,
                            "dem_height_m": None,
                        }
                    )
                    continue

                sr0, sr1 = max(0, row - half_r), min(n_rows, row + half_r + 1)
                sc0, sc1 = max(0, col - half_c), min(n_cols, col + half_c + 1)
                lr, lc = row - sr0, col - sc0
                ml = np.array(mask_ds_h[sr0:sr1, sc0:sc1], dtype=bool) if mask_ds_h is not None else None
                vl = np.array(vel_ds_h[sr0:sr1, sc0:sc1], dtype=np.float64)
                vsl = np.array(vstd_ds_h[sr0:sr1, sc0:sc1], dtype=np.float64) if vstd_ds_h is not None else None
                cl = np.array(ts_ds_h[epoch_idx, sr0:sr1, sc0:sc1], dtype=np.float64) if ts_ds_h is not None else None
                tcl = np.array(tcoh_ds_h[sr0:sr1, sc0:sc1], dtype=np.float64) if tcoh_ds_h is not None else None
                dl = np.array(dem_ds_h[sr0:sr1, sc0:sc1], dtype=np.float64) if dem_ds_h is not None else None

                v_val = _sample_swath_mean(vl, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, ml)
                vs_val = _sample_swath_mean(vsl, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, ml) if vsl is not None else None
                cum_val = _sample_swath_mean(cl, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, ml) if cl is not None else None
                tc_val = _sample_swath_mean(tcl, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, ml) if tcl is not None else None
                dem_val = _sample_swath_mean(dl, lr, lc, half_r, half_c, dx_m, dy_m, (tx, ty), effective_swath_width_m, ml) if dl is not None else None

                if ts_ds_h is not None and prev_in_bounds is not None:
                    seg_pts = _bresenham_line(prev_in_bounds[0], prev_in_bounds[1], row, col)
                    prev_val = None
                    for sr, sc in seg_pts:
                        if not (0 <= sr < n_rows and 0 <= sc < n_cols):
                            prev_val = None
                            continue
                        is_ok = True if mask_ds_h is None else bool(mask_ds_h[sr, sc])
                        val_m = float(ts_ds_h[epoch_idx, sr, sc])
                        if is_ok and math.isfinite(val_m):
                            if prev_val is not None:
                                d_px = math.hypot(sr - prev_val[1], sc - prev_val[2])
                                if d_px > 0.0:
                                    g_mm = abs(val_m - prev_val[0]) * 1000.0 / d_px
                                    max_seg_grad_mm_per_px = (
                                        g_mm
                                        if max_seg_grad_mm_per_px is None
                                        else max(max_seg_grad_mm_per_px, g_mm)
                                    )
                            prev_val = (val_m, sr, sc)
                        else:
                            prev_val = None
                prev_in_bounds = (row, col)
                is_valid = v_val is not None or cum_val is not None
                samples.append(
                    {
                        "index": i,
                        "lat": round(lat, 6),
                        "lon": round(lon, 6),
                        "row": row,
                        "col": col,
                        "valid": is_valid,
                        "velocity_m_yr": v_val,
                        "velocity_std_m_yr": vs_val,
                        "cumulative_disp_m": cum_val,
                        "temporal_coherence": tc_val,
                        "dem_height_m": dem_val,
                    }
                )

    return {
        "ok": True,
        "status": "out_of_bounds" if any_oob else "ok",
        "unit": "mm",
        "los_sign": sensor_meta["los_sign"],
        "los_sign_explicit": sensor_meta["los_sign_explicit"],
        "epoch_date": epoch_date_used,
        "effective_swath_width_m": round(effective_swath_width_m, 2),
        "max_segment_gradient_mm_per_px": (
            normalize_zero(round(max_seg_grad_mm_per_px, 3))
            if max_seg_grad_mm_per_px is not None
            else None
        ),
        "wavelength_m": sensor_meta["wavelength_m"],
        "orbit_direction": sensor_meta["orbit_direction"],
        "dates": dates,
        "samples": samples,
    }


def _outer_corner_bounds_wgs84(n_rows: int, n_cols: int, attrs: dict[str, Any]) -> list[float] | None:
    """Compute outer WGS84 bounding box across all 4 raster corners (-0.5 .. n - 0.5)."""
    try:
        corners = (
            (-0.5, -0.5),
            (-0.5, n_cols - 0.5),
            (n_rows - 0.5, -0.5),
            (n_rows - 0.5, n_cols - 0.5),
        )
        lats: list[float] = []
        lons: list[float] = []
        for r_c, c_c in corners:
            lat, lon = row_col_to_lalo(r_c, c_c, attrs)  # type: ignore[arg-type]
            if math.isfinite(lat) and math.isfinite(lon):
                lats.append(lat)
                lons.append(lon)
        if len(lats) == 4:
            return [
                round(min(lons), 6),
                round(min(lats), 6),
                round(max(lons), 6),
                round(max(lats), 6),
            ]
    except Exception:
        pass
    return None


def mode_ts_summary(cfg: dict[str, Any]) -> dict[str, Any]:
    """Read-only workspace metadata and chunked streaming percentile summary."""
    import h5py

    mintpy_dir = Path(cfg["mintpy_dir"])
    vel_path, ts_path, msk_path = resolve_active_result_files(mintpy_dir, require_timeseries=False)
    base_path = mintpy_dir / "timeseries_base.h5"
    geom_path = locate_geometry_file(mintpy_dir)
    tcoh_path = resolve_temporal_coherence_file(mintpy_dir)

    companion_grids: list[dict[str, Any]] = []
    with h5py.File(vel_path, "r") as fv:
        _assert_no_hdf5_external_storage(fv, "velocity")
        attrs = read_h5_attrs(fv)
        vel_ds = fv["velocity"]
        n_rows, n_cols = int(vel_ds.shape[0]), int(vel_ds.shape[1])

    primary_grid = _extract_grid_entry(vel_path.name, attrs, (n_rows, n_cols))
    primary_grid["bounds_wgs84"] = _outer_corner_bounds_wgs84(n_rows, n_cols, attrs)

    ref_y = _parse_optional_int(attrs.get("REF_Y"))
    ref_x = _parse_optional_int(attrs.get("REF_X"))
    ref_tcoh: float | None = None
    ref_dem_m: float | None = None
    ref_ts_val_m: float | None = None
    ref_valid = False
    ref_date_found = True

    mask_matches_primary = False
    if msk_path is not None and _safe_confined_file(mintpy_dir, msk_path):
        with h5py.File(msk_path, "r") as fm:
            msk_key = "mask" if "mask" in fm else list(fm.keys())[0]
            _assert_no_hdf5_external_storage(fm, msk_key)
            msk_ds = fm[msk_key]
            m_grid = _extract_grid_entry(msk_path.name, read_h5_attrs(fm), msk_ds.shape)
            companion_grids.append(m_grid)
            mask_matches_primary = _companion_matches_primary(primary_grid, m_grid)

    # Chunked streaming velocity stats (exact min/max/std + bounded reservoir percentiles).
    with h5py.File(vel_path, "r") as fv:
        _assert_no_hdf5_external_storage(fv, "velocity")
        vel_ds = fv["velocity"]
        if msk_path is not None and _safe_confined_file(mintpy_dir, msk_path) and mask_matches_primary:
            with h5py.File(msk_path, "r") as fm:
                msk_key = "mask" if "mask" in fm else list(fm.keys())[0]
                _assert_no_hdf5_external_storage(fm, msk_key)
                vstats = _chunked_streaming_stats(
                    vel_ds, fm[msk_key], scale=1000.0, percentiles=(2.0, 50.0, 98.0)
                )
                if ref_y is not None and ref_x is not None and 0 <= ref_y < n_rows and 0 <= ref_x < n_cols:
                    in_mask = bool(fm[msk_key][ref_y, ref_x])
                    fin_vel = math.isfinite(float(vel_ds[ref_y, ref_x]))
                    ref_valid = in_mask and fin_vel
        else:
            vstats = _chunked_streaming_stats(
                vel_ds, None, scale=1000.0, percentiles=(2.0, 50.0, 98.0)
            )
            if ref_y is not None and ref_x is not None and 0 <= ref_y < n_rows and 0 <= ref_x < n_cols:
                fin_vel = math.isfinite(float(vel_ds[ref_y, ref_x]))
                ref_valid = fin_vel and (msk_path is None)

    valid_pixels = int(vstats["valid_pixels"])
    total_pixels = int(vstats["total_pixels"])
    valid_ratio = round(float(valid_pixels) / float(total_pixels), 4) if total_pixels > 0 else 0.0
    if valid_pixels > 0:
        p2, p50, p98 = vstats["percentiles"]
        velocity_stats = {
            "valid_pixels": valid_pixels,
            "total_pixels": total_pixels,
            "valid_ratio": valid_ratio,
            "min": normalize_zero(round(float(vstats["vmin"]), 3)),
            "p2": normalize_zero(round(float(p2), 3)) if p2 is not None else None,
            "p50": normalize_zero(round(float(p50), 3)) if p50 is not None else None,
            "p98": normalize_zero(round(float(p98), 3)) if p98 is not None else None,
            "max": normalize_zero(round(float(vstats["vmax"]), 3)),
            "std": normalize_zero(round(float(vstats["std"]), 3)) if vstats["std"] is not None else None,
            "percentile_method": vstats["percentile_method"],
            "reservoir_sample_size": vstats["reservoir_sample_size"],
        }
    else:
        velocity_stats = {
            "valid_pixels": 0,
            "total_pixels": total_pixels,
            "valid_ratio": 0.0,
            "min": None,
            "p2": None,
            "p50": None,
            "p98": None,
            "max": None,
            "std": None,
            "percentile_method": "exact",
            "reservoir_sample_size": 0,
        }

    tcoh_stats: dict[str, Any] = {
        "p10": None,
        "p50": None,
        "p90": None,
        "percentile_method": "exact",
        "reservoir_sample_size": 0,
    }
    if _safe_confined_file(mintpy_dir, tcoh_path):
        with h5py.File(tcoh_path, "r") as fc:
            if "temporalCoherence" in fc:
                _assert_no_hdf5_external_storage(fc, "temporalCoherence")
                tc_ds = fc["temporalCoherence"]
                tc_grid = _extract_grid_entry(tcoh_path.name, read_h5_attrs(fc), tc_ds.shape)
                companion_grids.append(tc_grid)
                if _companion_matches_primary(primary_grid, tc_grid):
                    tc_res = _chunked_streaming_stats(
                        tc_ds, None, scale=1.0, percentiles=(10.0, 50.0, 90.0)
                    )
                    if tc_res["valid_pixels"] > 0:
                        p10, p50, p90 = tc_res["percentiles"]
                        tcoh_stats = {
                            "p10": normalize_zero(round(float(p10), 4)) if p10 is not None else None,
                            "p50": normalize_zero(round(float(p50), 4)) if p50 is not None else None,
                            "p90": normalize_zero(round(float(p90), 4)) if p90 is not None else None,
                            "percentile_method": tc_res["percentile_method"],
                            "reservoir_sample_size": tc_res["reservoir_sample_size"],
                        }
                    if ref_y is not None and ref_x is not None and 0 <= ref_y < tc_ds.shape[0] and 0 <= ref_x < tc_ds.shape[1]:
                        tv = float(tc_ds[ref_y, ref_x])
                        if math.isfinite(tv):
                            ref_tcoh = round(tv, 4)

    if geom_path is not None and _safe_confined_file(mintpy_dir, geom_path):
        with h5py.File(geom_path, "r") as fg:
            if "height" in fg:
                _assert_no_hdf5_external_storage(fg, "height")
                h_ds = fg["height"]
                h_grid = _extract_grid_entry(geom_path.name, read_h5_attrs(fg), h_ds.shape)
                companion_grids.append(h_grid)
                if (
                    _companion_matches_primary(primary_grid, h_grid)
                    and ref_y is not None
                    and ref_x is not None
                    and 0 <= ref_y < h_ds.shape[0]
                    and 0 <= ref_x < h_ds.shape[1]
                ):
                    hv = float(h_ds[ref_y, ref_x])
                    if math.isfinite(hv):
                        ref_dem_m = round(hv, 2)

    dates: list[str] = []
    bperp_min_m: float | None = None
    bperp_max_m: float | None = None
    ref_date_str: str | None = str(attrs.get("REF_DATE") or "").strip() or None
    span_years: float | None = None

    if ts_path is not None and _safe_confined_file(mintpy_dir, ts_path):
        with h5py.File(ts_path, "r") as ft:
            _assert_no_hdf5_external_storage(ft, "timeseries")
            _assert_no_hdf5_external_storage(ft, "date")
            ts_attrs = read_h5_attrs(ft)
            ts_ds = ft["timeseries"]
            ts_grid = _extract_grid_entry(ts_path.name, ts_attrs, ts_ds.shape)
            companion_grids.append(ts_grid)
            dates = [attr_to_str(d) for d in ft["date"][:]]
            if "bperp" in ft:
                _assert_no_hdf5_external_storage(ft, "bperp")
                import numpy as np

                bp = np.array(ft["bperp"][:], dtype=np.float64)
                bp_fin = bp[np.isfinite(bp)]
                if bp_fin.size > 0:
                    bperp_min_m = normalize_zero(round(float(np.min(bp_fin)), 2))
                    bperp_max_m = normalize_zero(round(float(np.max(bp_fin)), 2))
            if ref_date_str is None and dates:
                ref_date_str = dates[0]
                ref_date_found = True
            elif ref_date_str is not None:
                ref_date_found = ref_date_str in dates
            if (
                ref_date_found
                and _companion_matches_primary(primary_grid, ts_grid)
                and ref_y is not None
                and ref_x is not None
                and 0 <= ref_y < ts_ds.shape[1]
                and 0 <= ref_x < ts_ds.shape[2]
                and dates
            ):
                rd_idx = dates.index(ref_date_str) if ref_date_str in dates else 0
                rv = float(ts_ds[rd_idx, ref_y, ref_x])
                if math.isfinite(rv):
                    ref_ts_val_m = normalize_zero(rv)
        if len(dates) >= 2:
            try:
                yrs = dates_to_decimal_years(dates)
                span_years = normalize_zero(round(yrs[-1] - yrs[0], 3))
            except Exception:
                span_years = None

    # Register timeseries_base.h5 in companion_grids whenever present and distinct from ts_path.
    if _safe_confined_file(mintpy_dir, base_path) and (ts_path is None or base_path.resolve() != ts_path.resolve()):
        with h5py.File(base_path, "r") as fb:
            if "timeseries" in fb:
                _assert_no_hdf5_external_storage(fb, "timeseries")
                companion_grids.append(
                    _extract_grid_entry(base_path.name, read_h5_attrs(fb), fb["timeseries"].shape)
                )

    ref_lat: float | None = _parse_optional_float(attrs.get("REF_LAT"))
    ref_lon: float | None = _parse_optional_float(attrs.get("REF_LON"))
    if ref_y is not None and ref_x is not None and 0 <= ref_y < n_rows and 0 <= ref_x < n_cols:
        if ref_lat is None or ref_lon is None or abs(ref_lat) > 90.0 or abs(ref_lon) > 180.0:
            try:
                ref_lat, ref_lon = row_col_to_lalo(ref_y, ref_x, attrs)
            except Exception:
                pass

    return {
        "ok": True,
        "files_present": {
            "velocity_h5": _safe_confined_file(mintpy_dir, vel_path),
            "timeseries_h5": ts_path is not None and _safe_confined_file(mintpy_dir, ts_path),
            "timeseries_base_h5": _safe_confined_file(mintpy_dir, base_path),
            "temporal_coherence_h5": _safe_confined_file(mintpy_dir, tcoh_path),
            "mask_h5": msk_path is not None and _safe_confined_file(mintpy_dir, msk_path),
            "geometry_h5": geom_path is not None and _safe_confined_file(mintpy_dir, geom_path),
        },
        "grid": primary_grid,
        "companion_grids": companion_grids,
        "sensor": _extract_sensor_metadata(attrs),
        "temporal": {
            "epoch_count": len(dates),
            "start_date": dates[0] if dates else None,
            "end_date": dates[-1] if dates else None,
            "span_years": span_years,
            "reference_date": ref_date_str,
            "bperp_min_m": bperp_min_m,
            "bperp_max_m": bperp_max_m,
        },
        "dates": dates,
        "reference_pixel": {
            "row": ref_y,
            "col": ref_x,
            "lat": round(ref_lat, 6) if ref_lat is not None else None,
            "lon": round(ref_lon, 6) if ref_lon is not None else None,
            "temporal_coherence": ref_tcoh,
            "dem_height_m": ref_dem_m,
            "ref_ts_value_m": ref_ts_val_m,
            "ref_date_found": ref_date_found,
            "valid": ref_valid,
        },
        "velocity_stats_mm_yr": velocity_stats,
        "temporal_coherence_stats": tcoh_stats,
    }


def mode_export(cfg: dict[str, Any]) -> dict[str, Any]:
    import h5py
    import numpy as np

    fmt = str(cfg["format"]).lower()
    out_path = Path(cfg["output_path"])
    out_path.parent.mkdir(parents=True, exist_ok=True)
    mintpy_dir = Path(cfg["mintpy_dir"])
    vel_path, ts_path, msk_path = resolve_active_result_files(mintpy_dir, require_timeseries=False)

    if fmt == "geotiff":
        from osgeo import gdal, osr

        gdal.UseExceptions()
        with h5py.File(vel_path, "r") as fv:
            attrs = read_h5_attrs(fv)
            vel_m = np.array(fv["velocity"][:], dtype=np.float32)
        if msk_path is not None and msk_path.is_file():
            with h5py.File(msk_path, "r") as fm:
                msk_key = "mask" if "mask" in fm else list(fm.keys())[0]
                msk = np.array(fm[msk_key][:], dtype=bool)
        else:
            msk = np.isfinite(vel_m)
        valid = msk & np.isfinite(vel_m)
        vel_mm = np.where(valid, vel_m * 1000.0, np.nan).astype(np.float32)

        n_rows, n_cols = vel_mm.shape
        x_first = float(attrs["X_FIRST"])
        y_first = float(attrs["Y_FIRST"])
        x_step = float(attrs["X_STEP"])
        y_step = float(attrs["Y_STEP"])

        _, crs_dst = build_transformer_to_file_crs(attrs, to_file=True)
        tmp_tif = out_path.with_suffix(".tmp.tif")
        drv = gdal.GetDriverByName("GTiff")
        ds = drv.Create(str(tmp_tif), n_cols, n_rows, 1, gdal.GDT_Float32, ["COMPRESS=DEFLATE"])
        try:
            ds.SetGeoTransform([x_first, x_step, 0.0, y_first, 0.0, y_step])
            srs = osr.SpatialReference()
            srs.ImportFromWkt(crs_dst.to_wkt())
            ds.SetProjection(srs.ExportToWkt())
            band = ds.GetRasterBand(1)
            band.SetNoDataValue(float("nan"))
            band.SetUnitType("mm/yr")
            band.WriteArray(vel_mm)
            band.FlushCache()
        finally:
            ds = None
        os.replace(tmp_tif, out_path)
        return {
            "ok": True,
            "format": "geotiff",
            "output_path": str(out_path),
            "size_bytes": out_path.stat().st_size,
            "valid_pixels": int(np.sum(valid)),
        }

    if fmt in ("gpkg", "shp"):
        if ts_path is None or not ts_path.is_file():
            raise WorkerError(
                "REMOTE_TIMESERIES_NOT_PULLED_BACK",
                "Full time-series cube (timeseries.h5) remains on the remote HPC cluster; only the derived velocity product was pulled back locally.",
                {"velocity_h5_path": str(vel_path)},
            )
        from osgeo import gdal, ogr, osr

        gdal.UseExceptions()
        ogr.UseExceptions()

        start_date = cfg.get("start_date")
        end_date = cfg.get("end_date")
        date_step = max(1, int(cfg.get("date_step") or 1))
        max_points = max(10, int(cfg.get("max_points") or 4000))

        with h5py.File(ts_path, "r") as ft:
            attrs = read_h5_attrs(ft)
            all_dates = [attr_to_str(d) for d in ft["date"][:]]
            selected_idx = [
                i
                for i, d in enumerate(all_dates)
                if (not start_date or d >= start_date) and (not end_date or d <= end_date)
            ][::date_step]
            export_dates = [all_dates[i] for i in selected_idx]

            # Explicit pre-check BEFORE touching disk for ESRI Shapefile DBF 255-col ceiling!
            total_cols = FIXED_DBF_VECTOR_COLS + len(export_dates)
            if fmt == "shp" and total_cols > MAX_DBF_COLUMNS:
                raise WorkerError(
                    "SHP_DBF_255_COLUMN_LIMIT",
                    f"ESRI Shapefile .dbf 属性表最多支持 255 列（当前 7 个固定字段 + {len(export_dates)} 个历元 = {total_cols} 列超出上限），请改存 GeoPackage (.gpkg)、缩小时间窗或抽稀期次。",
                    {
                        "fixed_columns": FIXED_DBF_VECTOR_COLS,
                        "epoch_count": len(export_dates),
                        "total_columns": total_cols,
                        "max_dbf_columns": MAX_DBF_COLUMNS,
                    },
                )

            with h5py.File(vel_path, "r") as fv:
                vel_m = np.array(fv["velocity"][:], dtype=np.float32)
                vstd_m = (
                    np.array(fv["velocityStd"][:], dtype=np.float32)
                    if "velocityStd" in fv
                    else np.zeros_like(vel_m)
                )

            if msk_path is not None and msk_path.is_file():
                with h5py.File(msk_path, "r") as fm:
                    msk_key = "mask" if "mask" in fm else list(fm.keys())[0]
                    msk = np.array(fm[msk_key][:], dtype=bool)
            else:
                msk = np.isfinite(vel_m)

            tcoh_path = resolve_temporal_coherence_file(mintpy_dir)
            if tcoh_path.is_file():
                with h5py.File(tcoh_path, "r") as fc:
                    tcoh = np.array(fc["temporalCoherence"][:], dtype=np.float32)
            else:
                tcoh = np.ones_like(vel_m)
            geom_path = locate_geometry_file(mintpy_dir)
            if geom_path and geom_path.is_file():
                with h5py.File(geom_path, "r") as fg:
                    dem = (
                        np.array(fg["height"][:], dtype=np.float32)
                        if "height" in fg
                        else np.zeros_like(vel_m)
                    )
            else:
                dem = np.zeros_like(vel_m)

            valid_rc = np.argwhere(msk & np.isfinite(vel_m))
            if valid_rc.shape[0] == 0:
                raise WorkerError("EXPORT_EMPTY_DATA", "无有效相干像元可导出矢量点层。")
            stride = max(1, int(math.ceil(valid_rc.shape[0] / max_points)))
            sampled = valid_rc[::stride]
            rows_idx = sampled[:, 0]
            cols_idx = sampled[:, 1]

            x_first = float(attrs["X_FIRST"])
            y_first = float(attrs["Y_FIRST"])
            x_step = float(attrs["X_STEP"])
            y_step = float(attrs["Y_STEP"])
            to_ll, _ = build_transformer_to_file_crs(attrs, to_file=False)
            xs = x_first + (cols_idx.astype(np.float64) + 0.5) * x_step
            ys = y_first + (rows_idx.astype(np.float64) + 0.5) * y_step
            lons, lats = to_ll.transform(xs, ys)

            eff_area = float(abs(x_step * y_step))
            heights = np.where(np.isfinite(dem[rows_idx, cols_idx]), dem[rows_idx, cols_idx], 0.0).astype(float)
            vels = (vel_m[rows_idx, cols_idx] * 1000.0).astype(float)
            vstds = np.where(np.isfinite(vstd_m[rows_idx, cols_idx]), vstd_m[rows_idx, cols_idx] * 1000.0, 0.0).astype(float)
            tcohs = np.where(np.isfinite(tcoh[rows_idx, cols_idx]), tcoh[rows_idx, cols_idx], 1.0).astype(float)

            epoch_cols: list[tuple[str, Any]] = []
            ds_ts = ft["timeseries"]
            for idx, dstr in zip(selected_idx, export_dates):
                ep = np.array(ds_ts[idx, :, :], dtype=np.float32)
                epoch_cols.append((f"D{dstr[:8]}", (ep[rows_idx, cols_idx] * 1000.0).astype(float)))

        driver_name = "GPKG" if fmt == "gpkg" else "ESRI Shapefile"
        drv = ogr.GetDriverByName(driver_name)
        if drv is None:
            raise WorkerError("OGR_DRIVER_MISSING", f"GDAL/OGR 不支持矢量驱动: {driver_name}")

        if out_path.exists():
            drv.DeleteDataSource(str(out_path))
        if fmt == "shp":
            for sidecar_ext in (".shp", ".shx", ".dbf", ".prj", ".cpg"):
                sc = out_path.with_suffix(sidecar_ext)
                if sc.exists():
                    sc.unlink()

        ds_vec = drv.CreateDataSource(str(out_path))
        if ds_vec is None:
            raise WorkerError("VECTOR_CREATE_FAILED", f"无法创建矢量导出文件: {out_path}")
        try:
            srs = osr.SpatialReference()
            srs.ImportFromEPSG(4326)
            layer_opts = ["ENCODING=UTF-8"] if fmt == "shp" else []
            layer = ds_vec.CreateLayer("velocity_points", srs=srs, geom_type=ogr.wkbPoint, options=layer_opts)
            layer.CreateField(ogr.FieldDefn("CODE", ogr.OFTString))
            for fname in ("HEIGHT", "H_STDEV", "VEL", "V_STDEV", "COHERENCE", "EFF_AREA"):
                layer.CreateField(ogr.FieldDefn(fname, ogr.OFTReal))
            for dcol, _ in epoch_cols:
                layer.CreateField(ogr.FieldDefn(dcol, ogr.OFTReal))

            layer_defn = layer.GetLayerDefn()
            layer.StartTransaction()
            for i in range(len(sampled)):
                feat = ogr.Feature(layer_defn)
                feat.SetField("CODE", f"P{i:06d}")
                feat.SetField("HEIGHT", float(heights[i]))
                feat.SetField("H_STDEV", 0.0)
                feat.SetField("VEL", float(vels[i]))
                feat.SetField("V_STDEV", float(vstds[i]))
                feat.SetField("COHERENCE", float(tcohs[i]))
                feat.SetField("EFF_AREA", eff_area)
                for dcol, arr_vals in epoch_cols:
                    feat.SetField(dcol, float(arr_vals[i]))
                pt = ogr.Geometry(ogr.wkbPoint)
                pt.AddPoint(float(lons[i]), float(lats[i]))
                feat.SetGeometry(pt)
                layer.CreateFeature(feat)
                feat = None
            layer.CommitTransaction()
        finally:
            ds_vec = None

        return {
            "ok": True,
            "format": fmt,
            "output_path": str(out_path),
            "feature_count": int(len(sampled)),
            "epoch_count": len(export_dates),
            "size_bytes": out_path.stat().st_size,
        }

    if fmt == "csv":
        px = mode_query_pixel(cfg)
        if px.get("status") != "ok":
            raise WorkerError("EXPORT_PIXEL_UNAVAILABLE", f"目标像元不可导出 CSV: {px.get('status')}")
        lines: list[str] = []
        if px.get("compare_reference_applied"):
            ref_lat_s = f"{px['reference_lat']:.6f}" if px.get("reference_lat") is not None else ""
            ref_lon_s = f"{px['reference_lon']:.6f}" if px.get("reference_lon") is not None else ""
            vel_s = f"{px['velocity_mm_yr']:.4f}" if px.get("velocity_mm_yr") is not None else ""
            lines.append(
                f"# pixel_row={px['row']},pixel_col={px['col']},reference_row={px.get('reference_y')},reference_col={px.get('reference_x')},reference_lat={ref_lat_s},reference_lon={ref_lon_s},velocity_mm_yr={vel_s}"
            )
        lines.append("date,raw_mm,corrected_mm,fitted_mm,residual_mm")
        for d, r_mm, c_mm, f_mm, res_mm in zip(
            px["dates"], px["raw_mm"], px["corrected_mm"], px["fitted_mm"], px["residual_mm"]
        ):
            lines.append(f"{d},{r_mm:.3f},{c_mm:.3f},{f_mm:.3f},{res_mm:.3f}")
        out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        return {
            "ok": True,
            "format": "csv",
            "output_path": str(out_path),
            "row_count": len(px["dates"]),
            "size_bytes": out_path.stat().st_size,
            "reference_row": px.get("reference_y"),
            "reference_col": px.get("reference_x"),
            "reference_lat": px.get("reference_lat"),
            "reference_lon": px.get("reference_lon"),
            "compare_reference_applied": bool(px.get("compare_reference_applied")),
            "velocity_mm_yr": px.get("velocity_mm_yr"),
        }

    raise WorkerError("UNSUPPORTED_EXPORT_FORMAT", f"不支持的导出格式: {fmt}")


DINSAR_S1_WAVELENGTH_MM = 55.465763
DINSAR_HALF_WAVELENGTH_MM = DINSAR_S1_WAVELENGTH_MM / 2.0
DINSAR_PHASE_TO_LOS_MM = -(DINSAR_S1_WAVELENGTH_MM / (4.0 * math.pi))
DINSAR_MANIFEST_FILENAME = "dinsar_pair_manifest.json"
DINSAR_SOURCES_FILENAME = ".dinsar_sources.json"
DINSAR_VALID_LAYERS = ("los_displacement", "wrapped_phase", "coherence")
DINSAR_DEFAULT_COLORMAPS = {
    "los_displacement": "vik",
    "wrapped_phase": "romaO",
    "coherence": "grayC",
}
DINSAR_LAYER_UNITS = {
    "los_displacement": "mm",
    "wrapped_phase": "rad",
    "coherence": "",
}
DINSAR_LAYER_PNG_NAMES = {
    "los_displacement": "los_displacement_3857.png",
    "wrapped_phase": "wrapped_phase_3857.png",
    "coherence": "coherence_3857.png",
}


def _dinsar_write_atomic_json(path: Path, payload: dict[str, Any]) -> None:
    import uuid

    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.parent / f".{path.name}.{os.getpid()}_{uuid.uuid4().hex[:8]}.tmp"
    tmp.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def _dinsar_extract_date_from_token(token: str | None) -> str | None:
    if not token:
        return None
    m = re.search(r"(20\d{2})(\d{2})(\d{2})T\d{6}", token)
    if m:
        return f"{m.group(1)}-{m.group(2)}-{m.group(3)}"
    m2 = re.search(r"(20\d{2})(\d{2})(\d{2})", token)
    if m2:
        return f"{m2.group(1)}-{m2.group(2)}-{m2.group(3)}"
    return None


def _dinsar_extract_dates_from_pair_id(pair_id: str) -> tuple[str | None, str | None]:
    matches = re.findall(r"(20\d{2})(\d{2})(\d{2})T\d{6}", pair_id)
    if len(matches) >= 2:
        d1 = f"{matches[0][0]}-{matches[0][1]}-{matches[0][2]}"
        d2 = f"{matches[1][0]}-{matches[1][1]}-{matches[1][2]}"
        return d1, d2
    matches2 = re.findall(r"(20\d{2})(\d{2})(\d{2})", pair_id)
    if len(matches2) >= 2:
        d1 = f"{matches2[0][0]}-{matches2[0][1]}-{matches2[0][2]}"
        d2 = f"{matches2[1][0]}-{matches2[1][1]}-{matches2[1][2]}"
        return d1, d2
    return None, None


def _dinsar_parse_float(raw: str | None) -> float | None:
    if raw is None:
        return None
    m = re.search(r"[-+]?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?", str(raw).strip())
    if not m:
        return None
    try:
        val = float(m.group(0))
        return val if math.isfinite(val) else None
    except ValueError:
        return None


def _dinsar_parse_hyp3_metadata(txt_path: Path | None, pair_id: str) -> dict[str, Any]:
    meta: dict[str, Any] = {
        "reference_lat": None,
        "reference_lon": None,
        "reference_granule": None,
        "secondary_granule": None,
        "reference_date": None,
        "secondary_date": None,
        "pass_direction": None,
        "baseline_m": None,
        "resolution_m": None,
    }
    if txt_path is not None and txt_path.is_file():
        kv: dict[str, str] = {}
        try:
            text = txt_path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            text = ""
        for raw_line in text.splitlines():
            line = raw_line.strip()
            if not line or ":" not in line:
                continue
            key, val = line.split(":", 1)
            kv[key.strip().lower()] = val.strip()

        meta["reference_lat"] = _dinsar_parse_float(
            kv.get("latitude of the reference point (wgs84)")
        )
        meta["reference_lon"] = _dinsar_parse_float(
            kv.get("longitude of the reference point (wgs84)")
        )
        ref_gran = kv.get("reference granule")
        sec_gran = kv.get("secondary granule")
        meta["reference_granule"] = ref_gran if ref_gran else None
        meta["secondary_granule"] = sec_gran if sec_gran else None
        pass_dir = kv.get("reference pass direction") or kv.get("pass direction")
        meta["pass_direction"] = pass_dir.upper() if pass_dir else None
        meta["baseline_m"] = _dinsar_parse_float(kv.get("baseline"))
        meta["resolution_m"] = _dinsar_parse_float(kv.get("resolution of output (m)"))
        meta["reference_date"] = _dinsar_extract_date_from_token(meta["reference_granule"])
        meta["secondary_date"] = _dinsar_extract_date_from_token(meta["secondary_granule"])

    if not meta["reference_date"] or not meta["secondary_date"]:
        d1, d2 = _dinsar_extract_dates_from_pair_id(pair_id)
        if not meta["reference_date"]:
            meta["reference_date"] = d1
        if not meta["secondary_date"]:
            meta["secondary_date"] = d2
    return meta


def _dinsar_discover_pair_files(pair_dir: Path) -> dict[str, Any]:
    if not pair_dir.is_dir():
        raise WorkerError("DINSAR_INVALID_INPUT_DIR", f"HyP3 pair directory not found: {pair_dir}")

    search_dirs: list[Path] = [pair_dir]
    try:
        for child in sorted(pair_dir.iterdir()):
            if child.name.startswith(".") or child.name == "__MACOSX":
                continue
            if not child.is_symlink() and child.is_dir():
                search_dirs.append(child)
    except OSError:
        pass

    def _find_suffix(suffix: str) -> Path | None:
        s_low = suffix.lower()
        for d in search_dirs:
            try:
                for p in sorted(d.iterdir()):
                    if p.name.startswith("._") or p.is_symlink() or not p.is_file():
                        continue
                    if p.name.lower().endswith(s_low):
                        return p
            except OSError:
                continue
        return None

    unw_path = _find_suffix("_unw_phase.tif")
    if unw_path is None:
        raise WorkerError(
            "DINSAR_MISSING_UNW_PHASE",
            f"Missing required *_unw_phase.tif in HyP3 pair directory: {pair_dir}",
        )

    stem_name = unw_path.name
    pair_id = stem_name[: -len("_unw_phase.tif")] if stem_name.lower().endswith("_unw_phase.tif") else unw_path.stem
    selected_dir = unw_path.parent

    def _find_companion(suffix: str) -> Path | None:
        expected_low = f"{pair_id}{suffix}".lower()
        try:
            for p in sorted(selected_dir.iterdir()):
                if p.name.startswith("._") or p.is_symlink() or not p.is_file():
                    continue
                if p.name.lower() == expected_low:
                    return p
        except OSError:
            return None
        return None

    corr_path = _find_companion("_corr.tif")
    if corr_path is None:
        raise WorkerError(
            "DINSAR_MISSING_CORR",
            f"Missing required {pair_id}_corr.tif in HyP3 pair directory: {selected_dir}",
        )

    wrapped_path = _find_companion("_wrapped_phase.tif")
    los_disp_path = _find_companion("_los_disp.tif")
    dem_path = _find_companion("_dem.tif")
    water_mask_path = _find_companion("_water_mask.tif")
    txt_path = _find_companion(".txt")

    return {
        "pair_id": pair_id,
        "unw_phase_tif": str(unw_path),
        "corr_tif": str(corr_path),
        "native_wrapped_tif": str(wrapped_path) if wrapped_path is not None else None,
        "los_disp_tif": str(los_disp_path) if los_disp_path is not None else None,
        "dem_tif": str(dem_path) if dem_path is not None else None,
        "water_mask_tif": str(water_mask_path) if water_mask_path is not None else None,
        "metadata_txt": str(txt_path) if txt_path is not None else None,
    }


def _dinsar_read_geotiff(path: Path) -> tuple[Any, tuple[float, ...], str, int, int]:
    import numpy as np
    from osgeo import gdal

    gdal.UseExceptions()
    ds = gdal.Open(str(path), gdal.GA_ReadOnly)
    if ds is None:
        raise WorkerError("DINSAR_GDAL_OPEN_FAILED", f"Failed to open GeoTIFF: {path}")
    try:
        band = ds.GetRasterBand(1)
        arr = np.array(band.ReadAsArray(), dtype=np.float64)
        nodata = band.GetNoDataValue()
        if nodata is not None:
            if isinstance(nodata, float) and math.isnan(nodata):
                arr = np.where(np.isfinite(arr), arr, np.nan)
            else:
                arr = np.where(np.isfinite(arr) & (arr != float(nodata)), arr, np.nan)
        else:
            arr = np.where(np.isfinite(arr), arr, np.nan)
        gt = tuple(float(v) for v in ds.GetGeoTransform())
        proj_wkt = str(ds.GetProjection() or "")
        width = int(ds.RasterXSize)
        height = int(ds.RasterYSize)
        return arr, gt, proj_wkt, width, height
    finally:
        ds = None


def _dinsar_write_geotiff_atomic(
    path: Path,
    array_f32: Any,
    gt: tuple[float, ...],
    proj_wkt: str,
    unit: str = "",
) -> None:
    import uuid
    import numpy as np
    from osgeo import gdal

    gdal.UseExceptions()
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = path.parent / f".{path.stem}.{os.getpid()}_{uuid.uuid4().hex[:8]}.tmp.tif"
    arr = np.asarray(array_f32, dtype=np.float32)
    h, w = arr.shape
    drv = gdal.GetDriverByName("GTiff")
    ds = drv.Create(
        str(tmp_path),
        w,
        h,
        1,
        gdal.GDT_Float32,
        options=["COMPRESS=DEFLATE", "PREDICTOR=3", "TILED=YES"],
    )
    if ds is None:
        raise WorkerError("DINSAR_GDAL_WRITE_FAILED", f"Failed to create GeoTIFF: {path}")
    try:
        ds.SetGeoTransform(list(gt))
        if proj_wkt:
            ds.SetProjection(proj_wkt)
        ds.SetMetadataItem("AREA_OR_POINT", "Area")
        band = ds.GetRasterBand(1)
        band.SetNoDataValue(float("nan"))
        if unit:
            band.SetUnitType(unit)
        band.WriteArray(arr)
        band.FlushCache()
        ds.FlushCache()
    finally:
        ds = None
    os.replace(tmp_path, path)


def _dinsar_make_srs_from_wkt(proj_wkt: str) -> Any:
    from osgeo import osr

    srs = osr.SpatialReference()
    if proj_wkt and proj_wkt.strip():
        srs.ImportFromWkt(proj_wkt)
    else:
        srs.ImportFromEPSG(4326)
    srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    return srs


def _dinsar_make_epsg_srs(epsg: int) -> Any:
    from osgeo import osr

    srs = osr.SpatialReference()
    srs.ImportFromEPSG(int(epsg))
    srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    return srs


def _dinsar_lalo_to_row_col_gdal(
    lat: float,
    lon: float,
    gt: tuple[float, ...],
    proj_wkt: str,
) -> tuple[int, int]:
    from osgeo import gdal, osr

    srs_wgs84 = _dinsar_make_epsg_srs(4326)
    srs_src = _dinsar_make_srs_from_wkt(proj_wkt)
    ct = osr.CoordinateTransformation(srs_wgs84, srs_src)
    x_map, y_map, _ = ct.TransformPoint(float(lon), float(lat))
    inv_gt = gdal.InvGeoTransform(list(gt))
    if inv_gt is None:
        raise WorkerError("DINSAR_INVALID_GEOTRANSFORM", "Singular GeoTransform in raster")
    px = inv_gt[0] + inv_gt[1] * x_map + inv_gt[2] * y_map
    py = inv_gt[3] + inv_gt[4] * x_map + inv_gt[5] * y_map
    col = int(math.floor(px))
    row = int(math.floor(py))
    return row, col


def _dinsar_resolve_colormap_lut(
    raw_colormap: str | None,
    layer_kind: str,
    ssot_path: str | Path | None = None,
) -> tuple[str, Any, bool]:
    import colorsys
    import numpy as np

    default_cmap = DINSAR_DEFAULT_COLORMAPS.get(layer_kind, "vik")
    trimmed = str(raw_colormap or "").strip() or default_cmap
    lower = trimmed.lower()

    if lower in ("classic_fringe", "classic_fringe_r"):
        xs = np.linspace(0.0, 1.0, 256, endpoint=False)
        lut = np.zeros((256, 3), dtype=np.uint8)
        for i, h in enumerate(xs):
            r, g, b = colorsys.hsv_to_rgb(float(h), 0.90, 0.95)
            lut[i] = [int(round(r * 255.0)), int(round(g * 255.0)), int(round(b * 255.0))]
        if lower.endswith("_r"):
            return "classic_fringe_r", lut[::-1].copy(), False
        return "classic_fringe", lut, False

    if lower in ("grayc", "grayc_r"):
        vals = np.round(np.linspace(0.0, 255.0, 256)).astype(np.uint8)
        lut = np.stack([vals, vals, vals], axis=-1)
        if lower.endswith("_r"):
            return "grayC_r", lut[::-1].copy(), False
        return "grayC", lut, False

    canonical, _ = normalize_velocity_colormap(trimmed, fallback=default_cmap, ssot_path=ssot_path)
    lut = get_crameri_lut(canonical, ssot_path=ssot_path)
    zero_anchored = (
        layer_kind == "los_displacement"
        and is_zero_anchored_colormap(canonical, ssot_path=ssot_path)
    )
    return canonical, lut, zero_anchored


def _dinsar_save_rgba_png_atomic(out_png_path: Path, rgba_u8: Any) -> None:
    import struct
    import uuid
    import zlib
    import numpy as np

    arr = np.ascontiguousarray(rgba_u8, dtype=np.uint8)
    if arr.ndim != 3 or arr.shape[2] != 4:
        raise WorkerError("DINSAR_PNG_ENCODE_FAILED", f"Expected (H, W, 4) RGBA uint8 array, got {arr.shape}")
    h, w, _ = arr.shape
    raw_scanlines = np.empty((h, 1 + w * 4), dtype=np.uint8)
    raw_scanlines[:, 0] = 0
    raw_scanlines[:, 1:] = arr.reshape(h, w * 4)
    compressed = zlib.compress(raw_scanlines.tobytes(), level=6)

    def _png_chunk(chunk_type: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(chunk_type)
        crc = zlib.crc32(data, crc) & 0xFFFFFFFF
        return struct.pack("!I", len(data)) + chunk_type + data + struct.pack("!I", crc)

    ihdr = struct.pack("!IIBBBBB", w, h, 8, 6, 0, 0, 0)
    png_bytes = (
        b"\x89PNG\r\n\x1a\n"
        + _png_chunk(b"IHDR", ihdr)
        + _png_chunk(b"IDAT", compressed)
        + _png_chunk(b"IEND", b"")
    )
    out_png_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_png = out_png_path.parent / f".{out_png_path.stem}.{os.getpid()}_{uuid.uuid4().hex[:8]}.tmp.png"
    tmp_png.write_bytes(png_bytes)
    os.replace(tmp_png, out_png_path)


def _dinsar_is_macos_system_root_symlink(path: Path) -> bool:
    if sys.platform != "darwin":
        return False
    expected = {
        "/var": ("private/var", "/private/var"),
        "/tmp": ("private/tmp", "/private/tmp"),
        "/etc": ("private/etc", "/private/etc"),
    }.get(str(path))
    if expected is None:
        return False
    try:
        target = os.readlink(str(path))
        return target in expected
    except OSError:
        return False


def _dinsar_validate_safe_path(
    raw_path: str | Path,
    *,
    label: str,
    allowed_root: Path | None = None,
    expect_dir: bool = False,
) -> Path:
    s_raw = str(raw_path).strip()
    if not s_raw or any(ord(c) < 32 for c in s_raw):
        raise WorkerError("DINSAR_UNSAFE_PATH", f"{label} is empty or contains control characters")
    p = Path(s_raw)
    if not p.is_absolute():
        raise WorkerError("DINSAR_UNSAFE_PATH", f"{label} must be an absolute path: {s_raw}")
    if ".." in p.parts:
        raise WorkerError("DINSAR_UNSAFE_PATH", f"{label} must not contain parent traversal ('..'): {s_raw}")
    accum = Path(p.parts[0])
    for part in p.parts[1:]:
        accum = accum / part
        if accum.is_symlink() and not _dinsar_is_macos_system_root_symlink(accum):
            raise WorkerError("DINSAR_UNSAFE_PATH", f"{label} traverses or targets a symlink: {accum}")
    if p.is_symlink():
        raise WorkerError("DINSAR_UNSAFE_PATH", f"{label} must not be a symlink: {p}")
    if expect_dir:
        if not p.is_dir():
            raise WorkerError("DINSAR_UNSAFE_PATH", f"{label} is not a directory: {p}")
    else:
        if not p.is_file():
            raise WorkerError("DINSAR_UNSAFE_PATH", f"{label} is not a regular file: {p}")
    if allowed_root is not None:
        canon_root = allowed_root.resolve()
        canon_target = p.resolve()
        try:
            canon_target.relative_to(canon_root)
        except ValueError as exc:
            raise WorkerError(
                "DINSAR_UNSAFE_PATH",
                f"{label} escapes allowed root {canon_root}: {canon_target}",
            ) from exc
    return p


def _dinsar_render_3857_overlay(
    values_2d: Any,
    valid_mask_2d: Any,
    gt: tuple[float, ...],
    proj_wkt: str,
    layer_kind: str,
    colormap: str | None,
    vmin: float,
    vmax: float,
    out_png_path: Path,
    ssot_path: str | Path | None = None,
) -> dict[str, Any]:
    import numpy as np
    from osgeo import gdal, osr

    gdal.UseExceptions()
    src_h, src_w = values_2d.shape
    if src_h <= 0 or src_w <= 0:
        raise WorkerError("DINSAR_EMPTY_RASTER", "Source raster has zero dimensions")

    srs_src = _dinsar_make_srs_from_wkt(proj_wkt)
    srs_3857 = _dinsar_make_epsg_srs(3857)
    srs_wgs84 = _dinsar_make_epsg_srs(4326)

    masked_src = np.where(valid_mask_2d & np.isfinite(values_2d), values_2d, np.nan).astype(np.float32)
    mem_drv = gdal.GetDriverByName("MEM")
    src_ds = mem_drv.Create("", src_w, src_h, 1, gdal.GDT_Float32)
    src_ds.SetGeoTransform(list(gt))
    src_ds.SetProjection(srs_src.ExportToWkt())
    src_band = src_ds.GetRasterBand(1)
    src_band.SetNoDataValue(float("nan"))
    src_band.WriteArray(masked_src)

    vrt = gdal.AutoCreateWarpedVRT(
        src_ds,
        srs_src.ExportToWkt(),
        srs_3857.ExportToWkt(),
        gdal.GRA_NearestNeighbour,
    )
    if vrt is None:
        src_ds = None
        raise WorkerError("DINSAR_WARP_FAILED", "Failed to build EPSG:3857 warped VRT")
    try:
        vrt_w = max(1, int(vrt.RasterXSize))
        vrt_h = max(1, int(vrt.RasterYSize))
        vgt = vrt.GetGeoTransform()
        vx0 = float(vgt[0])
        vy0 = float(vgt[3])
        vx1 = vx0 + vrt_w * float(vgt[1])
        vy1 = vy0 + vrt_h * float(vgt[5])
        out_bounds = [min(vx0, vx1), min(vy0, vy1), max(vx0, vx1), max(vy0, vy1)]
    finally:
        vrt = None

    max_edge = 1024
    if max(vrt_w, vrt_h) > max_edge:
        scale = max_edge / float(max(vrt_w, vrt_h))
        out_w = max(1, int(round(vrt_w * scale)))
        out_h = max(1, int(round(vrt_h * scale)))
    else:
        out_w = vrt_w
        out_h = vrt_h

    warp_opts = gdal.WarpOptions(
        format="MEM",
        dstSRS="EPSG:3857",
        width=out_w,
        height=out_h,
        outputBounds=out_bounds,
        srcNodata=float("nan"),
        dstNodata=float("nan"),
        resampleAlg=gdal.GRA_NearestNeighbour,
    )
    dst_ds = gdal.Warp("", src_ds, options=warp_opts)
    src_ds = None
    if dst_ds is None:
        raise WorkerError("DINSAR_WARP_FAILED", "GDAL Warp to EPSG:3857 returned None")

    try:
        warped = np.array(dst_ds.GetRasterBand(1).ReadAsArray(), dtype=np.float64)
        gt_w = tuple(float(v) for v in dst_ds.GetGeoTransform())
        w_w = int(dst_ds.RasterXSize)
        h_w = int(dst_ds.RasterYSize)
    finally:
        dst_ds = None

    canonical_cmap, lut, zero_anchored = _dinsar_resolve_colormap_lut(
        colormap,
        layer_kind=layer_kind,
        ssot_path=ssot_path,
    )
    warped_valid = np.isfinite(warped)
    u = zero_anchored_normalize(
        np.where(warped_valid, warped, 0.0),
        vmin,
        vmax,
        zero_anchored=zero_anchored,
    )
    rgb_u8 = sample_lut_rgb(lut, u)
    rgba_u8 = np.zeros((h_w, w_w, 4), dtype=np.uint8)
    rgba_u8[..., :3] = rgb_u8
    rgba_u8[warped_valid, 3] = 255
    rgba_u8[~warped_valid, 3] = 0
    _dinsar_save_rgba_png_atomic(out_png_path, rgba_u8)

    ct_3857_to_wgs84 = osr.CoordinateTransformation(srs_3857, srs_wgs84)
    x_min_w = min(gt_w[0], gt_w[0] + w_w * gt_w[1])
    x_max_w = max(gt_w[0], gt_w[0] + w_w * gt_w[1])
    y_min_w = min(gt_w[3], gt_w[3] + h_w * gt_w[5])
    y_max_w = max(gt_w[3], gt_w[3] + h_w * gt_w[5])

    nw_lon, nw_lat, _ = ct_3857_to_wgs84.TransformPoint(x_min_w, y_max_w)
    ne_lon, ne_lat, _ = ct_3857_to_wgs84.TransformPoint(x_max_w, y_max_w)
    se_lon, se_lat, _ = ct_3857_to_wgs84.TransformPoint(x_max_w, y_min_w)
    sw_lon, sw_lat, _ = ct_3857_to_wgs84.TransformPoint(x_min_w, y_min_w)
    corners_wgs84 = [
        [float(nw_lon), float(nw_lat)],
        [float(ne_lon), float(ne_lat)],
        [float(se_lon), float(se_lat)],
        [float(sw_lon), float(sw_lat)],
    ]
    lons_c = [c[0] for c in corners_wgs84]
    lats_c = [c[1] for c in corners_wgs84]
    bounds_wgs84 = [float(min(lons_c)), float(min(lats_c)), float(max(lons_c)), float(max(lats_c))]

    ct_src_to_3857 = osr.CoordinateTransformation(srs_src, srs_3857)
    ct_src_to_wgs84 = osr.CoordinateTransformation(srs_src, srs_wgs84)
    ct_wgs84_to_src = osr.CoordinateTransformation(srs_wgs84, srs_src)
    inv_gt_src = gdal.InvGeoTransform(list(gt))

    valid_pts = np.argwhere(valid_mask_2d & np.isfinite(values_2d))
    errs_m: list[float] = []
    exact_roundtrip = 0
    tested_pts = 0
    if valid_pts.shape[0] > 0 and inv_gt_src is not None:
        sample_step = max(1, valid_pts.shape[0] // 25)
        samples = valid_pts[::sample_step][:25]
        for sr, sc in samples:
            r_i = int(sr)
            c_i = int(sc)
            x_nat = gt[0] + (c_i + 0.5) * gt[1] + (r_i + 0.5) * gt[2]
            y_nat = gt[3] + (c_i + 0.5) * gt[4] + (r_i + 0.5) * gt[5]
            mx, my, _ = ct_src_to_3857.TransformPoint(x_nat, y_nat)
            cw = min(w_w - 1, max(0, int(math.floor((mx - gt_w[0]) / gt_w[1]))))
            rw = min(h_w - 1, max(0, int(math.floor((my - gt_w[3]) / gt_w[5]))))
            cx_w = gt_w[0] + (cw + 0.5) * gt_w[1]
            cy_w = gt_w[3] + (rw + 0.5) * gt_w[5]
            errs_m.append(math.hypot(mx - cx_w, my - cy_w))

            lon_rt, lat_rt, _ = ct_src_to_wgs84.TransformPoint(x_nat, y_nat)
            x_rt, y_rt, _ = ct_wgs84_to_src.TransformPoint(lon_rt, lat_rt)
            px_rt = inv_gt_src[0] + inv_gt_src[1] * x_rt + inv_gt_src[2] * y_rt
            py_rt = inv_gt_src[3] + inv_gt_src[4] * x_rt + inv_gt_src[5] * y_rt
            if int(math.floor(py_rt)) == r_i and int(math.floor(px_rt)) == c_i:
                exact_roundtrip += 1
            tested_pts += 1

    pixel_size_m = max(abs(gt_w[1]), abs(gt_w[5]))
    rms_m = math.sqrt(sum(e * e for e in errs_m) / len(errs_m)) if errs_m else 0.0
    return {
        "colormap": canonical_cmap,
        "overlay_png_path": str(out_png_path),
        "bounds_wgs84": bounds_wgs84,
        "corners_wgs84": corners_wgs84,
        "width": w_w,
        "height": h_w,
        "pixel_size_m": round(float(pixel_size_m), 4),
        "alignment": {
            "rms_m": round(float(rms_m), 4),
            "tested_pts": tested_pts,
            "exact_roundtrip": exact_roundtrip,
        },
    }


def mode_dinsar_prepare_pair(cfg: dict[str, Any]) -> dict[str, Any]:
    import numpy as np

    workspace_dir = Path(str(cfg["workspace_dir"]))
    workspace_dir.mkdir(parents=True, exist_ok=True)
    render_only = bool(cfg.get("render_only", False))

    layer_kind = str(cfg.get("layer_kind") or "los_displacement").strip()
    if layer_kind not in DINSAR_VALID_LAYERS:
        raise WorkerError(
            "DINSAR_INVALID_LAYER_KIND",
            f"Unsupported D-InSAR layer_kind '{layer_kind}'; expected one of {DINSAR_VALID_LAYERS}",
        )

    raw_min_coh = cfg.get("min_coherence")
    min_coherence = 0.25 if raw_min_coh is None else float(raw_min_coh)
    if not math.isfinite(min_coherence) or min_coherence < 0.0 or min_coherence > 1.0:
        raise WorkerError("DINSAR_INVALID_PARAM", f"min_coherence out of range [0, 1]: {min_coherence}")

    apply_water_mask = True if cfg.get("apply_water_mask") is None else bool(cfg.get("apply_water_mask"))

    raw_fringe_scale = cfg.get("fringe_scale")
    fringe_scale = 1.0 if raw_fringe_scale is None else float(raw_fringe_scale)
    if not math.isfinite(fringe_scale) or fringe_scale <= 0.0 or fringe_scale > 16.0:
        raise WorkerError("DINSAR_INVALID_PARAM", f"fringe_scale must be in (0, 16]: {fringe_scale}")

    raw_stretch = cfg.get("stretch_vabs_mm")
    stretch_vabs_mm: float | None = None
    if raw_stretch is not None:
        stretch_vabs_mm = float(raw_stretch)
        if not math.isfinite(stretch_vabs_mm) or stretch_vabs_mm <= 0.0:
            raise WorkerError("DINSAR_INVALID_PARAM", f"stretch_vabs_mm must be finite and > 0: {stretch_vabs_mm}")

    ref_lat_raw = cfg.get("ref_lat")
    ref_lon_raw = cfg.get("ref_lon")
    if (ref_lat_raw is None) != (ref_lon_raw is None):
        raise WorkerError("DINSAR_INVALID_REF_POINT", "ref_lat and ref_lon must be provided together")
    custom_ref: tuple[float, float] | None = None
    if ref_lat_raw is not None and ref_lon_raw is not None:
        rlat = float(ref_lat_raw)
        rlon = float(ref_lon_raw)
        if not (math.isfinite(rlat) and math.isfinite(rlon) and -90.0 <= rlat <= 90.0 and -180.0 <= rlon <= 180.0):
            raise WorkerError("DINSAR_INVALID_REF_POINT", f"Invalid WGS84 reference coordinate: ({rlat}, {rlon})")
        custom_ref = (rlat, rlon)

    colormap_ssot_path = cfg.get("colormap_ssot_path")
    manifest_path = workspace_dir / DINSAR_MANIFEST_FILENAME
    sources_path = workspace_dir / DINSAR_SOURCES_FILENAME

    if render_only:
        if manifest_path.is_symlink() or not manifest_path.is_file():
            raise WorkerError(
                "DINSAR_MANIFEST_MISSING",
                f"Workspace does not contain valid {DINSAR_MANIFEST_FILENAME}: {workspace_dir}",
            )
        if sources_path.is_symlink() or not sources_path.is_file():
            raise WorkerError(
                "DINSAR_SOURCES_MISSING",
                f"Workspace does not contain valid {DINSAR_SOURCES_FILENAME}: {workspace_dir}",
            )
        sources = json.loads(sources_path.read_text(encoding="utf-8"))
        pair_id = str(sources["pair_id"])
        meta = dict(sources["metadata"])
        pair_root_raw = sources.get("pair_root")
        pair_root_path = (
            _dinsar_validate_safe_path(pair_root_raw, label="pair_root", expect_dir=True)
            if pair_root_raw
            else None
        )
        unw_tif_path = _dinsar_validate_safe_path(
            sources["unw_phase_tif"], label="unw_phase_tif", allowed_root=pair_root_path
        )
        corr_tif_path = _dinsar_validate_safe_path(
            sources["corr_tif"], label="corr_tif", allowed_root=pair_root_path
        )
        native_wrapped_path = (
            _dinsar_validate_safe_path(
                sources["native_wrapped_tif"], label="native_wrapped_tif", allowed_root=pair_root_path
            )
            if sources.get("native_wrapped_tif")
            else None
        )
        water_mask_path = (
            _dinsar_validate_safe_path(
                sources["water_mask_tif"], label="water_mask_tif", allowed_root=pair_root_path
            )
            if sources.get("water_mask_tif")
            else None
        )
        dem_tif_str = (
            str(
                _dinsar_validate_safe_path(
                    sources["dem_tif"], label="dem_tif", allowed_root=pair_root_path
                )
            )
            if sources.get("dem_tif")
            else None
        )
    else:
        pair_dir = _dinsar_validate_safe_path(cfg["pair_dir"], label="pair_dir", expect_dir=True)
        discovered = _dinsar_discover_pair_files(pair_dir)
        pair_id = discovered["pair_id"]
        txt_path = Path(discovered["metadata_txt"]) if discovered.get("metadata_txt") else None
        meta = _dinsar_parse_hyp3_metadata(txt_path, pair_id)
        unw_tif_path = _dinsar_validate_safe_path(
            discovered["unw_phase_tif"], label="unw_phase_tif", allowed_root=pair_dir
        )
        corr_tif_path = _dinsar_validate_safe_path(
            discovered["corr_tif"], label="corr_tif", allowed_root=pair_dir
        )
        native_wrapped_path = (
            _dinsar_validate_safe_path(
                discovered["native_wrapped_tif"], label="native_wrapped_tif", allowed_root=pair_dir
            )
            if discovered.get("native_wrapped_tif")
            else None
        )
        water_mask_path = (
            _dinsar_validate_safe_path(
                discovered["water_mask_tif"], label="water_mask_tif", allowed_root=pair_dir
            )
            if discovered.get("water_mask_tif")
            else None
        )
        dem_tif_str = (
            str(
                _dinsar_validate_safe_path(
                    discovered["dem_tif"], label="dem_tif", allowed_root=pair_dir
                )
            )
            if discovered.get("dem_tif")
            else None
        )
        sources = {
            "pair_id": pair_id,
            "pair_root": str(pair_dir.resolve()),
            "unw_phase_tif": str(unw_tif_path),
            "corr_tif": str(corr_tif_path),
            "native_wrapped_tif": str(native_wrapped_path) if native_wrapped_path else None,
            "los_disp_tif": discovered.get("los_disp_tif"),
            "dem_tif": dem_tif_str,
            "water_mask_tif": str(water_mask_path) if water_mask_path else None,
            "metadata_txt": discovered.get("metadata_txt"),
            "metadata": meta,
            "ref_phase_rad": 0.0,
            "custom_ref_active": False,
            "reference_lat": meta.get("reference_lat"),
            "reference_lon": meta.get("reference_lon"),
            "reference_row": None,
            "reference_col": None,
            "layer_colormaps": dict(DINSAR_DEFAULT_COLORMAPS),
        }

    unw_arr, gt, proj_wkt, width, height = _dinsar_read_geotiff(unw_tif_path)
    corr_arr, _, _, corr_w, corr_h = _dinsar_read_geotiff(corr_tif_path)
    if (corr_h, corr_w) != (height, width):
        raise WorkerError(
            "DINSAR_GRID_MISMATCH",
            f"Coherence grid ({corr_w}x{corr_h}) does not match unwrapped phase grid ({width}x{height})",
        )

    water_arr = None
    if water_mask_path is not None and water_mask_path.is_file():
        w_arr, _, _, wm_w, wm_h = _dinsar_read_geotiff(water_mask_path)
        if (wm_h, wm_w) == (height, width):
            water_arr = w_arr

    ref_phase_rad = 0.0
    custom_ref_active = False
    reference_lat: float | None = meta.get("reference_lat")
    reference_lon: float | None = meta.get("reference_lon")
    reference_row: int | None = None
    reference_col: int | None = None

    if custom_ref is not None:
        r_lat, r_lon = custom_ref
        rr, rc = _dinsar_lalo_to_row_col_gdal(r_lat, r_lon, gt, proj_wkt)
        if rr < 0 or rr >= height or rc < 0 or rc >= width:
            raise WorkerError(
                "DINSAR_INVALID_REF_POINT",
                f"Reference point ({r_lat:.6f}, {r_lon:.6f}) maps outside raster bounds ({width}x{height})",
            )
        ref_val = float(unw_arr[rr, rc])
        if not math.isfinite(ref_val):
            raise WorkerError(
                "DINSAR_INVALID_REF_POINT",
                f"Reference point ({r_lat:.6f}, {r_lon:.6f}) at pixel ({rr}, {rc}) has NoData unwrapped phase",
            )
        ref_phase_rad = ref_val
        custom_ref_active = True
        reference_lat = r_lat
        reference_lon = r_lon
        reference_row = rr
        reference_col = rc
    elif render_only and bool(sources.get("custom_ref_active", False)):
        saved_phase = sources.get("ref_phase_rad")
        if saved_phase is not None and math.isfinite(float(saved_phase)):
            ref_phase_rad = float(saved_phase)
        custom_ref_active = True
        reference_lat = sources.get("reference_lat")
        reference_lon = sources.get("reference_lon")
        reference_row = sources.get("reference_row")
        reference_col = sources.get("reference_col")
        if (reference_row is None or reference_col is None) and reference_lat is not None and reference_lon is not None:
            try:
                rr, rc = _dinsar_lalo_to_row_col_gdal(float(reference_lat), float(reference_lon), gt, proj_wkt)
                if 0 <= rr < height and 0 <= rc < width:
                    reference_row = rr
                    reference_col = rc
            except Exception:
                reference_row = None
                reference_col = None
    elif reference_lat is not None and reference_lon is not None:
        try:
            rr, rc = _dinsar_lalo_to_row_col_gdal(reference_lat, reference_lon, gt, proj_wkt)
            if 0 <= rr < height and 0 <= rc < width:
                reference_row = rr
                reference_col = rc
        except Exception:
            reference_row = None
            reference_col = None

    unw_adj = unw_arr - ref_phase_rad
    los_mm = DINSAR_PHASE_TO_LOS_MM * unw_adj

    use_native_wrapped = (
        native_wrapped_path is not None
        and native_wrapped_path.is_file()
        and abs(fringe_scale - 1.0) < 1e-9
    )
    if use_native_wrapped:
        w_native, _, _, nw_w, nw_h = _dinsar_read_geotiff(native_wrapped_path)
        if (nw_h, nw_w) == (height, width):
            if abs(ref_phase_rad) > 1e-12:
                shifted = w_native - ref_phase_rad
                wrapped_rad = np.where(
                    np.isfinite(w_native),
                    np.arctan2(np.sin(shifted), np.cos(shifted)),
                    np.nan,
                )
            else:
                wrapped_rad = w_native
            wrapped_source = "native_wrapped_tif"
        else:
            use_native_wrapped = False
    if not use_native_wrapped:
        scaled = fringe_scale * unw_adj
        wrapped_rad = np.where(
            np.isfinite(scaled),
            np.arctan2(np.sin(scaled), np.cos(scaled)),
            np.nan,
        )
        wrapped_source = "rewrapped_from_unw"

    coh_clamped = np.where(np.isfinite(corr_arr), np.clip(corr_arr, 0.0, 1.0), np.nan)

    los_tif_path = workspace_dir / "los_displacement_mm.tif"
    wrapped_tif_path = workspace_dir / "wrapped_phase_rad.tif"
    coh_tif_path = workspace_dir / "coherence.tif"
    unw_adj_tif_path = workspace_dir / "unwrapped_phase_rad.tif"

    _dinsar_write_geotiff_atomic(los_tif_path, los_mm.astype(np.float32), gt, proj_wkt, unit="mm")
    _dinsar_write_geotiff_atomic(wrapped_tif_path, wrapped_rad.astype(np.float32), gt, proj_wkt, unit="rad")
    _dinsar_write_geotiff_atomic(unw_adj_tif_path, unw_adj.astype(np.float32), gt, proj_wkt, unit="rad")
    if not render_only or not coh_tif_path.is_file():
        _dinsar_write_geotiff_atomic(coh_tif_path, coh_clamped.astype(np.float32), gt, proj_wkt, unit="")

    coh_ok = np.isfinite(coh_clamped) & (coh_clamped >= min_coherence)
    water_ok = np.ones((height, width), dtype=bool)
    if apply_water_mask and water_arr is not None:
        water_ok = np.isfinite(water_arr) & (water_arr != 0.0)

    los_valid = np.isfinite(los_mm) & coh_ok & water_ok
    wrap_valid = np.isfinite(wrapped_rad) & coh_ok & water_ok
    coh_valid = np.isfinite(coh_clamped)

    valid_los_vals = los_mm[los_valid]
    total_pixels = int(height * width)
    valid_pixels = int(valid_los_vals.size)
    valid_ratio = round(float(valid_pixels) / float(total_pixels), 6) if total_pixels > 0 else 0.0
    if valid_pixels > 0:
        min_mm = float(np.min(valid_los_vals))
        max_mm = float(np.max(valid_los_vals))
        mean_mm = float(np.mean(valid_los_vals))
        p2_mm = float(np.percentile(valid_los_vals, 2.0))
        p98_mm = float(np.percentile(valid_los_vals, 98.0))
        auto_bounds = estimate_robust_insar_bounds(valid_los_vals, kind="displacement")
        display_vabs_mm = float(stretch_vabs_mm) if stretch_vabs_mm is not None else float(auto_bounds["vabs_auto"])
    else:
        min_mm = 0.0
        max_mm = 0.0
        mean_mm = 0.0
        p2_mm = 0.0
        p98_mm = 0.0
        display_vabs_mm = float(stretch_vabs_mm) if stretch_vabs_mm is not None else NOISE_FLOOR_DISPLACEMENT_MM

    finite_coh = coh_clamped[coh_valid]
    median_coherence = float(np.median(finite_coh)) if finite_coh.size > 0 else 0.0

    req_colormap = cfg.get("colormap")

    def _render_layer(kind: str, cmap_override: str | None) -> dict[str, Any]:
        png_path = workspace_dir / DINSAR_LAYER_PNG_NAMES[kind]
        if kind == "los_displacement":
            return _dinsar_render_3857_overlay(
                los_mm,
                los_valid,
                gt,
                proj_wkt,
                layer_kind=kind,
                colormap=cmap_override,
                vmin=-display_vabs_mm,
                vmax=display_vabs_mm,
                out_png_path=png_path,
                ssot_path=colormap_ssot_path,
            )
        if kind == "wrapped_phase":
            return _dinsar_render_3857_overlay(
                wrapped_rad,
                wrap_valid,
                gt,
                proj_wkt,
                layer_kind=kind,
                colormap=cmap_override,
                vmin=-math.pi,
                vmax=math.pi,
                out_png_path=png_path,
                ssot_path=colormap_ssot_path,
            )
        return _dinsar_render_3857_overlay(
            coh_clamped,
            coh_valid,
            gt,
            proj_wkt,
            layer_kind="coherence",
            colormap=cmap_override,
            vmin=0.0,
            vmax=1.0,
            out_png_path=png_path,
            ssot_path=colormap_ssot_path,
        )

    saved_layer_cmaps = dict(DINSAR_DEFAULT_COLORMAPS)
    if isinstance(sources.get("layer_colormaps"), dict):
        for k, v in sources["layer_colormaps"].items():
            if k in DINSAR_VALID_LAYERS and isinstance(v, str) and v.strip():
                saved_layer_cmaps[k] = v.strip()

    # Always refresh all 3 lightweight <=1024px EPSG:3857 PNG overlays so sibling
    # artifacts on disk stay strictly synchronized with manifest, masks, and Ref ★.
    active_render: dict[str, Any] | None = None
    for kind in DINSAR_VALID_LAYERS:
        cmap_for_kind = (
            req_colormap
            if (kind == layer_kind and req_colormap is not None and str(req_colormap).strip())
            else saved_layer_cmaps.get(kind)
        )
        rendered = _render_layer(kind, cmap_for_kind)
        saved_layer_cmaps[kind] = rendered["colormap"]
        if kind == layer_kind:
            active_render = rendered

    assert active_render is not None
    sources["ref_phase_rad"] = float(ref_phase_rad)
    sources["custom_ref_active"] = bool(custom_ref_active)
    sources["reference_lat"] = reference_lat
    sources["reference_lon"] = reference_lon
    sources["reference_row"] = reference_row
    sources["reference_col"] = reference_col
    sources["layer_colormaps"] = saved_layer_cmaps
    _dinsar_write_atomic_json(sources_path, sources)

    fringe_mm = round(DINSAR_HALF_WAVELENGTH_MM / fringe_scale, 5)
    manifest_payload: dict[str, Any] = {
        "pair_id": pair_id,
        "workspace_dir": str(workspace_dir),
        "manifest_path": str(manifest_path),
        "source_kind": "hyp3_dinsar",
        "active_layer_kind": layer_kind,
        "colormap": active_render["colormap"],
        "unit": DINSAR_LAYER_UNITS[layer_kind],
        "wrapped_source": wrapped_source,
        "fringe_scale": float(fringe_scale),
        "fringe_mm": float(fringe_mm),
        "wavelength_mm": float(DINSAR_S1_WAVELENGTH_MM),
        "applied_min_coherence": float(min_coherence),
        "applied_water_mask": bool(apply_water_mask),
        "overlay_png_path": active_render["overlay_png_path"],
        "overlay_data_url": "",
        "los_displacement_tif": str(los_tif_path),
        "wrapped_phase_tif": str(wrapped_tif_path),
        "coherence_tif": str(coh_tif_path),
        "dem_tif": dem_tif_str,
        "bounds_wgs84": active_render["bounds_wgs84"],
        "corners_wgs84": active_render["corners_wgs84"],
        "width": int(active_render["width"]),
        "height": int(active_render["height"]),
        "reference_lat": reference_lat,
        "reference_lon": reference_lon,
        "reference_row": reference_row,
        "reference_col": reference_col,
        "reference_granule": meta.get("reference_granule"),
        "secondary_granule": meta.get("secondary_granule"),
        "reference_date": meta.get("reference_date"),
        "secondary_date": meta.get("secondary_date"),
        "pass_direction": meta.get("pass_direction"),
        "baseline_m": meta.get("baseline_m"),
        "resolution_m": meta.get("resolution_m"),
        "stats": {
            "min_mm": round(min_mm, 4),
            "max_mm": round(max_mm, 4),
            "mean_mm": round(mean_mm, 4),
            "p2_mm": round(p2_mm, 4),
            "p98_mm": round(p98_mm, 4),
            "display_vabs_mm": round(display_vabs_mm, 4),
            "median_coherence": round(median_coherence, 6),
            "valid_pixels": valid_pixels,
            "total_pixels": total_pixels,
            "valid_ratio": valid_ratio,
        },
        "alignment": active_render["alignment"],
    }
    _dinsar_write_atomic_json(manifest_path, manifest_payload)
    out = dict(manifest_payload)
    out["ok"] = True
    out["pixel_size_m"] = active_render["pixel_size_m"]
    return out


def _dinsar_read_single_pixel(path: Path, row: int, col: int) -> float | None:
    from osgeo import gdal

    gdal.UseExceptions()
    ds = gdal.Open(str(path), gdal.GA_ReadOnly)
    if ds is None:
        return None
    try:
        if row < 0 or row >= ds.RasterYSize or col < 0 or col >= ds.RasterXSize:
            return None
        band = ds.GetRasterBand(1)
        arr = band.ReadAsArray(col, row, 1, 1)
        if arr is None:
            return None
        val = float(arr[0, 0])
        nodata = band.GetNoDataValue()
        if not math.isfinite(val):
            return None
        if nodata is not None and not (isinstance(nodata, float) and math.isnan(nodata)):
            if val == float(nodata):
                return None
        return val
    finally:
        ds = None


def _dinsar_read_pixel_at_lalo(path: Path, lat: float, lon: float) -> float | None:
    from osgeo import gdal

    gdal.UseExceptions()
    ds = gdal.Open(str(path), gdal.GA_ReadOnly)
    if ds is None:
        return None
    try:
        gt = tuple(float(v) for v in ds.GetGeoTransform())
        proj_wkt = str(ds.GetProjection() or "")
        row, col = _dinsar_lalo_to_row_col_gdal(lat, lon, gt, proj_wkt)
        if row < 0 or row >= ds.RasterYSize or col < 0 or col >= ds.RasterXSize:
            return None
        band = ds.GetRasterBand(1)
        arr = band.ReadAsArray(col, row, 1, 1)
        if arr is None:
            return None
        val = float(arr[0, 0])
        nodata = band.GetNoDataValue()
        if not math.isfinite(val):
            return None
        if nodata is not None and not (isinstance(nodata, float) and math.isnan(nodata)):
            if val == float(nodata):
                return None
        return val
    finally:
        ds = None


def mode_dinsar_query_pixel(cfg: dict[str, Any]) -> dict[str, Any]:
    from osgeo import gdal

    gdal.UseExceptions()
    workspace_dir = _dinsar_validate_safe_path(cfg["workspace_dir"], label="workspace_dir", expect_dir=True)
    manifest_path = workspace_dir / DINSAR_MANIFEST_FILENAME
    if manifest_path.is_symlink() or not manifest_path.is_file():
        raise WorkerError(
            "DINSAR_MANIFEST_MISSING",
            f"Workspace does not contain valid {DINSAR_MANIFEST_FILENAME}: {workspace_dir}",
        )
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    sources_path = workspace_dir / DINSAR_SOURCES_FILENAME
    if sources_path.is_symlink():
        raise WorkerError("DINSAR_UNSAFE_PATH", f"{DINSAR_SOURCES_FILENAME} must not be a symlink")
    sources = json.loads(sources_path.read_text(encoding="utf-8")) if sources_path.is_file() else {}
    pair_root_raw = sources.get("pair_root")
    pair_root_path = (
        _dinsar_validate_safe_path(pair_root_raw, label="pair_root", expect_dir=True)
        if pair_root_raw
        else None
    )

    lat = float(cfg["lat"])
    lon = float(cfg["lon"])
    if not (math.isfinite(lat) and math.isfinite(lon) and -90.0 <= lat <= 90.0 and -180.0 <= lon <= 180.0):
        raise WorkerError("DINSAR_INVALID_COORD", f"Invalid WGS84 coordinate: ({lat}, {lon})")

    raw_min_coh = cfg.get("min_coherence")
    min_coherence = (
        float(manifest.get("applied_min_coherence", 0.25))
        if raw_min_coh is None
        else float(raw_min_coh)
    )
    if not math.isfinite(min_coherence) or min_coherence < 0.0 or min_coherence > 1.0:
        raise WorkerError("DINSAR_INVALID_PARAM", f"min_coherence out of range [0, 1]: {min_coherence}")
    apply_water_mask = (
        bool(manifest.get("applied_water_mask", True))
        if cfg.get("apply_water_mask") is None
        else bool(cfg.get("apply_water_mask"))
    )

    # Strictly anchor workspace-generated rasters to workspace_dir/<fixed_name> (ignoring any tampered manifest paths).
    los_path = _dinsar_validate_safe_path(
        workspace_dir / "los_displacement_mm.tif",
        label="los_displacement_mm.tif",
        allowed_root=workspace_dir,
    )
    wrap_candidate = workspace_dir / "wrapped_phase_rad.tif"
    wrap_path = (
        _dinsar_validate_safe_path(wrap_candidate, label="wrapped_phase_rad.tif", allowed_root=workspace_dir)
        if wrap_candidate.exists() or wrap_candidate.is_symlink()
        else None
    )
    coh_candidate = workspace_dir / "coherence.tif"
    coh_path = (
        _dinsar_validate_safe_path(coh_candidate, label="coherence.tif", allowed_root=workspace_dir)
        if coh_candidate.exists() or coh_candidate.is_symlink()
        else None
    )
    unw_candidate = workspace_dir / "unwrapped_phase_rad.tif"
    unw_adj_path = (
        _dinsar_validate_safe_path(unw_candidate, label="unwrapped_phase_rad.tif", allowed_root=workspace_dir)
        if unw_candidate.exists() or unw_candidate.is_symlink()
        else None
    )

    dem_raw = sources.get("dem_tif") or manifest.get("dem_tif")
    dem_path = (
        _dinsar_validate_safe_path(dem_raw, label="dem_tif", allowed_root=pair_root_path)
        if dem_raw
        else None
    )
    water_raw = sources.get("water_mask_tif")
    water_mask_path = (
        _dinsar_validate_safe_path(water_raw, label="water_mask_tif", allowed_root=pair_root_path)
        if water_raw
        else None
    )

    ds_los = gdal.Open(str(los_path), gdal.GA_ReadOnly)
    if ds_los is None:
        raise WorkerError("DINSAR_GDAL_OPEN_FAILED", f"Failed to open LOS GeoTIFF: {los_path}")
    try:
        gt = tuple(float(v) for v in ds_los.GetGeoTransform())
        proj_wkt = str(ds_los.GetProjection() or "")
        width = int(ds_los.RasterXSize)
        height = int(ds_los.RasterYSize)
    finally:
        ds_los = None

    row, col = _dinsar_lalo_to_row_col_gdal(lat, lon, gt, proj_wkt)
    ref_lat = manifest.get("reference_lat")
    ref_lon = manifest.get("reference_lon")

    if row < 0 or row >= height or col < 0 or col >= width:
        return {
            "ok": True,
            "status": "out_of_bounds",
            "lat": lat,
            "lon": lon,
            "row": None,
            "col": None,
            "los_displacement_mm": None,
            "unwrapped_phase_rad": None,
            "wrapped_phase_rad": None,
            "coherence": None,
            "dem_m": None,
            "masked": True,
            "reference_lat": ref_lat,
            "reference_lon": ref_lon,
        }

    los_val = _dinsar_read_single_pixel(los_path, row, col)
    wrap_val = _dinsar_read_single_pixel(wrap_path, row, col) if wrap_path is not None else None
    coh_val = _dinsar_read_single_pixel(coh_path, row, col) if coh_path is not None else None
    unw_val = (
        _dinsar_read_single_pixel(unw_adj_path, row, col)
        if unw_adj_path is not None
        else (los_val / DINSAR_PHASE_TO_LOS_MM if los_val is not None else None)
    )
    dem_val = _dinsar_read_pixel_at_lalo(dem_path, lat, lon) if dem_path is not None else None

    water_masked = False
    if apply_water_mask and water_mask_path is not None:
        w_val = _dinsar_read_single_pixel(water_mask_path, row, col)
        if w_val is not None and w_val == 0.0:
            water_masked = True

    coh_masked = coh_val is None or coh_val < min_coherence
    is_masked = (los_val is None) or coh_masked or water_masked

    if is_masked:
        return {
            "ok": True,
            "status": "masked_nodata",
            "lat": lat,
            "lon": lon,
            "row": row,
            "col": col,
            "los_displacement_mm": None,
            "unwrapped_phase_rad": None,
            "wrapped_phase_rad": None,
            "coherence": round(coh_val, 6) if coh_val is not None else None,
            "dem_m": round(dem_val, 3) if dem_val is not None else None,
            "masked": True,
            "reference_lat": ref_lat,
            "reference_lon": ref_lon,
        }

    return {
        "ok": True,
        "status": "ok",
        "lat": lat,
        "lon": lon,
        "row": row,
        "col": col,
        "los_displacement_mm": round(los_val, 4),
        "unwrapped_phase_rad": round(unw_val, 6) if unw_val is not None else None,
        "wrapped_phase_rad": round(wrap_val, 6) if wrap_val is not None else None,
        "coherence": round(coh_val, 6) if coh_val is not None else None,
        "dem_m": round(dem_val, 3) if dem_val is not None else None,
        "masked": False,
        "reference_lat": ref_lat,
        "reference_lon": ref_lon,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="EOStage InSAR MintPy Worker")
    parser.add_argument(
        "--mode",
        required=True,
        choices=[
            "probe",
            "clip_align",
            "adapt_nisar_gunw",
            "run_stage",
            "apply_corrections",
            "mode_quality",
            "phase_closure_qc",
            "query_result",
            "query_pixel",
            "query_profile",
            "ts_summary",
            "export",
            "dinsar_prepare_pair",
            "dinsar_query_pixel",
        ],
    )
    parser.add_argument("--config", required=True)
    args = parser.parse_args()

    try:
        configure_dask_worker_environment()
        if args.mode == "run_stage":
            enforce_mintpy_numpy_compatibility(require_mintpy=True)
        cfg = json.loads(Path(args.config).read_text(encoding="utf-8"))
        handlers = {
            "probe": mode_probe,
            "clip_align": mode_clip_align,
            "adapt_nisar_gunw": mode_adapt_nisar_gunw,
            "run_stage": mode_run_stage,
            "apply_corrections": mode_apply_corrections,
            "mode_quality": mode_quality,
            "phase_closure_qc": mode_phase_closure_qc,
            "query_result": mode_query_result,
            "query_pixel": mode_query_pixel,
            "query_profile": mode_query_profile,
            "ts_summary": mode_ts_summary,
            "export": mode_export,
            "dinsar_prepare_pair": mode_dinsar_prepare_pair,
            "dinsar_query_pixel": mode_dinsar_query_pixel,
        }
        result = handlers[args.mode](cfg)
        emit_json(result)
        return 0
    except WorkerError as we:
        emit_json({"ok": False, "error_code": we.code, "message": we.message, "detail": we.detail})
        return 2
    except Exception as exc:
        emit_json(
            {
                "ok": False,
                "error_code": "INSAR_WORKER_EXCEPTION",
                "message": _scrub_host_paths(str(exc)),
                "traceback": _scrub_host_paths(traceback.format_exc(limit=8)),
            }
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
