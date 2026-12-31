#!/usr/bin/env python3
"""Offline radiometrically guarded spectral indices and bi-temporal change detection.

Designed for EOStage managed geo_compute workers with graceful standalone
fallback when `_eostage_common` or optional geospatial libraries (`rasterio`,
`numpy`) are absent.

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
    import rasterio
    from rasterio.windows import Window
except ImportError:
    rasterio = None  # type: ignore[assignment]
    Window = None  # type: ignore[assignment]

SKILL_ID = "eo-raster-change"
SKILL_VERSION = "1.0.0"
SIDECAR_SCHEMA = "eostage.worker-lineage-sidecar.v1"
SIDECAR_FILENAME = ".eostage_lineage_sidecar.json"
MAX_SIDECAR_BYTES = 512 * 1024
DEFAULT_NODATA = -9999.0
DEFAULT_TRANSFORM_TOL = 1e-9
ZERO_DENOM_EPS = 1e-12
REFLECTANCE_MIN = -0.2
REFLECTANCE_MAX = 1.6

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

SUPPORTED_INDICES = ("ndvi", "ndwi", "nbr")
SUPPORTED_SENSORS = (
    "sentinel2_l2a_pb04",
    "sentinel2_l2a_pre2022",
    "landsat_c2_l2",
    "reflectance_ready",
)


class RasterChangeError(RuntimeError):
    """Structured fail-closed error for EO raster index / change workflows."""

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
            raise RasterChangeError("PHY-VDATUM-003", str(exc)) from exc
    proj_net = os.environ.get("PROJ_NETWORK", "OFF").strip().upper()
    if proj_net in {"ON", "1", "TRUE", "YES"}:
        raise RasterChangeError(
            "PHY-VDATUM-003",
            "PROJ_NETWORK must be OFF for deterministic offline execution.",
        )
    curl_exts = os.environ.get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS", "NONE").strip().upper()
    if curl_exts not in {"", "NONE"}:
        raise RasterChangeError(
            "PHY-VDATUM-003",
            "CPL_VSIL_CURL_ALLOWED_EXTENSIONS must be NONE or empty for offline execution.",
        )
    return {"PROJ_NETWORK": proj_net, "CPL_VSIL_CURL_ALLOWED_EXTENSIONS": curl_exts or "NONE"}


def recommended_chunk_bytes(default_mb: int = 64) -> int:
    if _common is not None and hasattr(_common, "recommended_chunk_bytes"):
        return int(_common.recommended_chunk_bytes(default_mb=default_mb))
    raw = os.environ.get("EOSTAGE_MAX_MEMORY_MB", "").strip()
    if raw.isdigit():
        budget_mb = max(16, min(128, int(raw) // 10))
        return budget_mb * 1024 * 1024
    return max(16, min(128, default_mb)) * 1024 * 1024


def _reject_remote_uri(raw: str | Path) -> str:
    text = str(raw).strip()
    if any(ord(ch) < 32 for ch in text):
        raise RasterChangeError("OFFLINE_REMOTE_URI", "Input path contains forbidden control characters.")
    lowered = text.lower()
    for marker in REMOTE_URI_MARKERS:
        if marker in lowered:
            raise RasterChangeError(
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
            raise RasterChangeError("ZONE_VIOLATION", str(exc)) from exc
    mounts = _load_mounts_map()
    parts = Path(text).parts
    if parts and parts[0] in mounts:
        base = mounts[parts[0]]
        rel_tail = Path(*parts[1:]) if len(parts) > 1 else Path(".")
        if ".." in rel_tail.parts:
            raise RasterChangeError("ZONE_VIOLATION", f"Path traversal is forbidden: {text}")
        candidate = base / rel_tail
    else:
        candidate = Path(text)
    if _is_forbidden_zone_f(candidate):
        raise RasterChangeError("ZONE_VIOLATION", f"Reading from forbidden Zone-F path is denied: {text}")
    return candidate


def resolve_output_dir(raw: str | Path) -> Path:
    text = _reject_remote_uri(raw)
    p = Path(text)
    if ".." in p.parts:
        raise RasterChangeError("ZONE_VIOLATION", f"Output directory traversal is forbidden: {text}")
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
            raise RasterChangeError("ZONE_VIOLATION", str(exc)) from exc
    if parts and parts[0] == "Zone-W":
        out_base = Path(os.environ.get("EOSTAGE_OUTPUTS_DIR", str(Path.cwd() / "outputs")))
        out_dir = out_base / target_arg
    else:
        out_dir = p
    if _is_forbidden_zone_f(out_dir):
        raise RasterChangeError("ZONE_VIOLATION", f"Writing inside forbidden Zone-F directory is denied: {text}")
    if out_dir.is_symlink():
        raise RasterChangeError("ZONE_VIOLATION", f"Refusing symlinked output directory: {text}")
    out_dir.mkdir(parents=True, exist_ok=True)
    out_resolved = out_dir.resolve()
    if _is_forbidden_zone_f(out_resolved):
        raise RasterChangeError("ZONE_VIOLATION", f"Resolved output directory enters Zone-F: {text}")
    return out_resolved


def _resolve_output(out_dir: Path, rel_name: str) -> Path:
    _reject_remote_uri(rel_name)
    rel_path = Path(rel_name)
    if ".." in rel_path.parts or rel_path.is_absolute():
        raise RasterChangeError("ZONE_VIOLATION", f"Output path must be relative: {rel_name}")
    if _is_forbidden_zone_f(rel_path):
        raise RasterChangeError("ZONE_VIOLATION", f"Writing inside forbidden Zone-F is denied: {rel_name}")
    out_resolved = out_dir.resolve()
    if _is_forbidden_zone_f(out_resolved) or out_dir.is_symlink():
        raise RasterChangeError("ZONE_VIOLATION", "Output directory is forbidden or symlinked.")
    cursor = out_resolved
    for part in rel_path.parts:
        cursor = cursor / part
        if cursor.is_symlink():
            raise RasterChangeError("ZONE_VIOLATION", f"Refusing symlink target or ancestor: {rel_name}")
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
            recorder.record_input(Path(item["path"]), crs=item.get("crs"), unit=item.get("unit"))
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
            "rel_path": p.name,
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
                "rel_path": Path(item["path"]).name,
                "sha256": _sha256_file(Path(item["path"])) if Path(item["path"]).is_file() else None,
                "size_bytes": Path(item["path"]).stat().st_size if Path(item["path"]).is_file() else None,
                "crs": item.get("crs"),
                "unit": item.get("unit"),
            }
            for item in inputs
        ],
        "outputs": out_entries,
        "qa_checks": checks,
    }
    raw = json.dumps(payload, indent=2, sort_keys=True, allow_nan=False).encode("utf-8") + b"\n"
    if len(raw) > MAX_SIDECAR_BYTES:
        raise RasterChangeError("SIDECAR_TOO_LARGE", f"Sidecar exceeded {MAX_SIDECAR_BYTES} bytes")
    return atomic_write_bytes(out_dir / SIDECAR_FILENAME, raw)


def sensor_calibration_params(sensor: str) -> tuple[float, float]:
    """Return ``(scale, offset)`` mapping DN -> surface reflectance via ``DN * scale + offset``."""
    key = sensor.strip().lower()
    if key == "sentinel2_l2a_pb04":
        return (1.0 / 10000.0, -0.1)
    if key == "sentinel2_l2a_pre2022":
        return (1.0 / 10000.0, 0.0)
    if key == "landsat_c2_l2":
        return (0.0000275, -0.2)
    if key == "reflectance_ready":
        return (1.0, 0.0)
    raise RasterChangeError(
        "PHY-OPT-001",
        f"Unknown sensor preset '{sensor}'. Supported: {', '.join(SUPPORTED_SENSORS)}.",
    )


def _extract_valid_values(data: Any, nodata: float | None = None) -> list[float]:
    if np is not None:
        arr = np.asarray(data, dtype=np.float64).ravel()
        valid = np.isfinite(arr)
        if nodata is not None and math.isfinite(nodata):
            valid &= arr != float(nodata)
        return arr[valid].tolist()
    out: list[float] = []
    for row in data:
        if isinstance(row, (list, tuple)):
            for v in row:
                fv = float(v)
                if math.isfinite(fv) and (nodata is None or fv != nodata):
                    out.append(fv)
        else:
            fv = float(row)
            if math.isfinite(fv) and (nodata is None or fv != nodata):
                out.append(fv)
    return out


def _is_integer_array(values: Any) -> bool:
    if np is not None and hasattr(values, "dtype"):
        return bool(np.issubdtype(values.dtype, np.integer))
    return False


def calibrate_reflectance_array(
    values: Any,
    *,
    sensor: str,
    nodata: float | None = None,
    allow_low_dn: bool = False,
    skip_double_correction_check: bool = False,
) -> Any:
    """Apply PHY-OPT-001 radiometric calibration, refusing double-correction.

    - Integer-dtype arrays (``uint16``, ``int16``, ``uint8``, etc.) cannot hold
      fractional surface reflectance and skip the ``[-0.2, 1.6]`` DN double-
      correction heuristic so dark shadow/water edge tiles never false-positive.
    - When ``skip_double_correction_check=True`` (used on per-window reads after
      scene-level preflight), skips repeating the heuristic on small edge blocks.
    """
    scale, offset = sensor_calibration_params(sensor)
    key = sensor.strip().lower()
    is_int = _is_integer_array(values)
    if not skip_double_correction_check:
        valid_list = _extract_valid_values(values, nodata=nodata)
        if valid_list:
            vmin = min(valid_list)
            vmax = max(valid_list)
            if key != "reflectance_ready" and not allow_low_dn and not is_int:
                if vmin >= REFLECTANCE_MIN and vmax <= REFLECTANCE_MAX:
                    raise RasterChangeError(
                        "PHY-OPT-001",
                        f"Input range [{vmin:.4f}, {vmax:.4f}] already appears to be surface reflectance; "
                        f"refusing double-correction for sensor '{sensor}'. Use 'reflectance_ready' instead.",
                    )
            if key == "reflectance_ready" and (vmin < REFLECTANCE_MIN - 0.05 or vmax > REFLECTANCE_MAX + 0.05):
                raise RasterChangeError(
                    "PHY-OPT-001",
                    f"Input range [{vmin:.4f}, {vmax:.4f}] is outside surface reflectance bounds "
                    f"[{REFLECTANCE_MIN}, {REFLECTANCE_MAX}]. Specify a DN sensor preset.",
                )

    if np is not None:
        arr = np.asarray(values, dtype=np.float64)
        mask = ~np.isfinite(arr)
        if nodata is not None and math.isfinite(nodata):
            mask |= arr == float(nodata)
        out = arr * scale + offset
        out[mask] = np.nan
        return out

    def _conv(obj: Any) -> Any:
        if isinstance(obj, (list, tuple)):
            return [_conv(x) for x in obj]
        fv = float(obj)
        if not math.isfinite(fv) or (nodata is not None and fv == nodata):
            return float("nan")
        return fv * scale + offset

    return _conv(values)


def verify_grid_alignment(
    ref_crs: str,
    ref_transform: Sequence[float],
    ref_shape: tuple[int, int],
    other_crs: str,
    other_transform: Sequence[float],
    other_shape: tuple[int, int],
    *,
    tol: float = DEFAULT_TRANSFORM_TOL,
) -> None:
    """Fail-closed PHY-CRS-004 check for multi-band / multi-epoch grid alignment."""
    if _common is not None and hasattr(_common, "verify_grid_alignment"):
        try:
            _common.verify_grid_alignment(
                ref_crs, tuple(ref_transform), ref_shape, other_crs, tuple(other_transform), other_shape, tol=tol
            )
            return
        except Exception as exc:
            raise RasterChangeError("PHY-CRS-004", str(exc)) from exc

    if not ref_crs or not other_crs:
        raise RasterChangeError("PHY-CRS-003", "Missing CRS on one or both input rasters.")
    if ref_crs.strip().upper() != other_crs.strip().upper():
        raise RasterChangeError(
            "PHY-CRS-004",
            f"CRS mismatch between rasters: '{ref_crs}' vs '{other_crs}'.",
        )
    if tuple(ref_shape) != tuple(other_shape):
        raise RasterChangeError(
            "PHY-CRS-004",
            f"Grid shape mismatch: {ref_shape} vs {other_shape}.",
        )
    if len(ref_transform) < 6 or len(other_transform) < 6:
        raise RasterChangeError("PHY-CRS-004", "Affine transforms must contain at least 6 parameters.")
    for idx in range(6):
        if abs(float(ref_transform[idx]) - float(other_transform[idx])) > tol:
            raise RasterChangeError(
                "PHY-CRS-004",
                f"Affine transform mismatch at index {idx}: {ref_transform[idx]} vs {other_transform[idx]} (tol={tol}).",
            )


def compute_normalized_difference(
    band_a: Any,
    band_b: Any,
    *,
    nodata_out: float = DEFAULT_NODATA,
    zero_eps: float = ZERO_DENOM_EPS,
) -> Any:
    """Compute ``(band_a - band_b) / (band_a + band_b)`` with zero-denominator -> nodata."""
    if np is not None:
        a = np.asarray(band_a, dtype=np.float64)
        b = np.asarray(band_b, dtype=np.float64)
        if a.shape != b.shape:
            raise RasterChangeError("PHY-CRS-004", f"Band shapes differ: {a.shape} vs {b.shape}.")
        denom = a + b
        valid = np.isfinite(a) & np.isfinite(b) & (np.abs(denom) >= zero_eps)
        out = np.full(a.shape, float(nodata_out), dtype=np.float32)
        out[valid] = ((a[valid] - b[valid]) / denom[valid]).astype(np.float32)
        return out

    if len(band_a) != len(band_b):
        raise RasterChangeError("PHY-CRS-004", "Band lengths differ.")
    result: list[Any] = []
    for va, vb in zip(band_a, band_b):
        if isinstance(va, (list, tuple)) and isinstance(vb, (list, tuple)):
            result.append(compute_normalized_difference(va, vb, nodata_out=nodata_out, zero_eps=zero_eps))
        else:
            fa, fb = float(va), float(vb)
            denom = fa + fb
            if not (math.isfinite(fa) and math.isfinite(fb)) or abs(denom) < zero_eps:
                result.append(float(nodata_out))
            else:
                result.append((fa - fb) / denom)
    return result


def otsu_from_histogram(hist: Sequence[int], vmin: float, vmax: float) -> float | None:
    """Exact Otsu threshold from equal-width histogram spanning ``[vmin, vmax]``."""
    bins = len(hist)
    total = sum(hist)
    if bins < 2 or total < 2 or vmax <= vmin:
        return None
    step = (vmax - vmin) / bins
    centers = [vmin + (i + 0.5) * step for i in range(bins)]
    total_sum = sum(h * c for h, c in zip(hist, centers))
    w_bg = 0
    sum_bg = 0.0
    best_var = -1.0
    best_thresh = centers[0]
    for h, c in zip(hist, centers):
        w_bg += h
        if w_bg == 0:
            continue
        w_fg = total - w_bg
        if w_fg == 0:
            break
        sum_bg += h * c
        mu_bg = sum_bg / w_bg
        mu_fg = (total_sum - sum_bg) / w_fg
        between = float(w_bg) * float(w_fg) * ((mu_bg - mu_fg) ** 2)
        if between > best_var:
            best_var = between
            best_thresh = c
    return float(best_thresh)


def compute_otsu_threshold(values: Sequence[float], bins: int = 256) -> float | None:
    """Otsu threshold using aligned equal-width bin indexing ``int((v - vmin) / step)``."""
    finite = [float(v) for v in values if math.isfinite(float(v))]
    if len(finite) < 2:
        return None
    vmin = min(finite)
    vmax = max(finite)
    if vmax <= vmin:
        return None
    step = (vmax - vmin) / bins
    hist = [0] * bins
    for v in finite:
        idx = min(bins - 1, max(0, int((v - vmin) / step)))
        hist[idx] += 1
    return otsu_from_histogram(hist, vmin, vmax)


class StreamingChangeAccumulator:
    """O(1)-memory Welford accumulator for exact full-scene change statistics."""

    def __init__(self, *, nodata: float = DEFAULT_NODATA) -> None:
        self.nodata = float(nodata)
        self.total_pixels = 0
        self.valid_pixels = 0
        self.zero_count = 0
        self.mean = 0.0
        self.m2 = 0.0
        self.vmin = math.inf
        self.vmax = -math.inf

    def update_values(self, raw_values: Sequence[float] | Any, *, total_count: int | None = None) -> None:
        if np is not None:
            arr = np.asarray(raw_values, dtype=np.float64).ravel()
            if total_count is None:
                self.total_pixels += int(arr.size)
            else:
                self.total_pixels += int(total_count)
            valid_mask = np.isfinite(arr) & (arr != self.nodata)
            valid = arr[valid_mask]
            n_new = int(valid.size)
            if n_new == 0:
                return
            new_mean = float(np.mean(valid))
            new_m2 = float(np.sum((valid - new_mean) ** 2))
            self.zero_count += int(np.sum(valid == 0.0))
            b_min = float(np.min(valid))
            b_max = float(np.max(valid))
            if b_min < self.vmin:
                self.vmin = b_min
            if b_max > self.vmax:
                self.vmax = b_max
            if self.valid_pixels == 0:
                self.mean = new_mean
                self.m2 = new_m2
                self.valid_pixels = n_new
            else:
                # Chan's parallel Welford merge
                n_tot = self.valid_pixels + n_new
                delta = new_mean - self.mean
                self.mean += delta * (n_new / n_tot)
                self.m2 += new_m2 + delta * delta * self.valid_pixels * n_new / n_tot
                self.valid_pixels = n_tot
            return

        vals = [float(v) for v in raw_values]
        self.total_pixels += int(len(vals) if total_count is None else total_count)
        for v in vals:
            if not math.isfinite(v) or v == self.nodata:
                continue
            self.valid_pixels += 1
            if v == 0.0:
                self.zero_count += 1
            if v < self.vmin:
                self.vmin = v
            if v > self.vmax:
                self.vmax = v
            delta = v - self.mean
            self.mean += delta / self.valid_pixels
            delta2 = v - self.mean
            self.m2 += delta * delta2

    def finalize_base(self) -> dict[str, Any]:
        if self.valid_pixels == 0:
            raise RasterChangeError("PHY-OPT-003", "ALL_NODATA: zero mutually valid pixels in change layer.")
        std_val = math.sqrt(self.m2 / (self.valid_pixels - 1)) if self.valid_pixels > 1 else 0.0
        return {
            "total_pixels": self.total_pixels,
            "valid_pixels": self.valid_pixels,
            "mutual_valid_fraction": round(self.valid_pixels / self.total_pixels, 6) if self.total_pixels > 0 else 0.0,
            "zero_count": self.zero_count,
            "mean": round(self.mean, 8),
            "std": round(std_val, 8),
            "min": round(self.vmin, 8),
            "max": round(self.vmax, 8),
        }


def summarize_change_streaming(
    windows: Sequence[Sequence[float] | Any],
    *,
    k_sigma: float = 2.0,
    nodata: float = DEFAULT_NODATA,
    bins: int = 256,
) -> dict[str, Any]:
    """Exact two-pass streaming change summary across arbitrarily many windows."""
    acc = StreamingChangeAccumulator(nodata=nodata)
    for w in windows:
        acc.update_values(w)
    base = acc.finalize_base()
    mean_val = acc.mean
    std_val = math.sqrt(acc.m2 / (acc.valid_pixels - 1)) if acc.valid_pixels > 1 else 0.0
    vmin, vmax = acc.vmin, acc.vmax
    step = (vmax - vmin) / bins if vmax > vmin else 0.0
    hist = [0] * bins
    ks = [max(0.1, k_sigma + dk) for dk in (-0.5, 0.0, 0.5)]
    pos_counts = [0, 0, 0]
    neg_counts = [0, 0, 0]
    lowers = [mean_val - k * std_val for k in ks]
    uppers = [mean_val + k * std_val for k in ks]

    for w in windows:
        if np is not None:
            arr = np.asarray(w, dtype=np.float64).ravel()
            valid = arr[np.isfinite(arr) & (arr != nodata)]
            if valid.size == 0:
                continue
            if step > 0.0:
                idxs = np.clip(((valid - vmin) / step).astype(np.int64), 0, bins - 1)
                counts = np.bincount(idxs, minlength=bins)
                for bi in range(bins):
                    hist[bi] += int(counts[bi])
            for i in range(3):
                pos_counts[i] += int(np.sum(valid > uppers[i]))
                neg_counts[i] += int(np.sum(valid < lowers[i]))
        else:
            for raw_v in w:
                v = float(raw_v)
                if not math.isfinite(v) or v == nodata:
                    continue
                if step > 0.0:
                    idx = min(bins - 1, max(0, int((v - vmin) / step)))
                    hist[idx] += 1
                for i in range(3):
                    if v > uppers[i]:
                        pos_counts[i] += 1
                    elif v < lowers[i]:
                        neg_counts[i] += 1

    n = acc.valid_pixels
    sensitivity = [
        {
            "k_sigma": round(ks[i], 3),
            "lower_threshold": round(lowers[i], 6),
            "upper_threshold": round(uppers[i], 6),
            "positive_change_fraction": round(pos_counts[i] / n, 6),
            "negative_change_fraction": round(neg_counts[i] / n, 6),
        }
        for i in range(3)
    ]
    base["otsu_threshold"] = otsu_from_histogram(hist, vmin, vmax) if step > 0.0 else None
    base["threshold_sensitivity"] = sensitivity
    return base


def summarize_change_array(
    delta_values: Sequence[float],
    *,
    k_sigma: float = 2.0,
    nodata: float = DEFAULT_NODATA,
) -> dict[str, Any]:
    """Compute change summary stats plus Otsu and mu +/- k*sigma sensitivity."""
    return summarize_change_streaming([delta_values], k_sigma=k_sigma, nodata=nodata)


def _require_rasterio() -> Any:
    if rasterio is None or np is None:
        raise RasterChangeError(
            "OPTIONAL_DEP_MISSING",
            "GeoTIFF windowed processing requires 'rasterio' and 'numpy'.",
        )
    return rasterio


def _window_list(src: Any, *, bytes_per_pixel: int = 32, max_chunk_bytes: int | None = None) -> list[Any]:
    """Yield native block windows subdivided to honor ``recommended_chunk_bytes()``."""
    budget = int(recommended_chunk_bytes() if max_chunk_bytes is None else max_chunk_bytes)
    max_pixels = max(1, budget // max(1, bytes_per_pixel))
    windows: list[Any] = []
    for _, win in src.block_windows(1):
        w = int(win.width)
        h = int(win.height)
        if w * h <= max_pixels:
            windows.append(win)
            continue
        max_rows = max(1, max_pixels // max(1, w))
        for row_off in range(int(win.row_off), int(win.row_off) + h, max_rows):
            sub_h = min(max_rows, int(win.row_off) + h - row_off)
            windows.append(Window(int(win.col_off), row_off, w, sub_h))
    return windows


def _sample_float_band_range(src: Any, *, min_valid: int = 10000) -> tuple[float, float] | None:
    """Collect valid pixel values across windows (no empty-window cutoff) until ``min_valid`` or EOF."""
    vmin = math.inf
    vmax = -math.inf
    collected = 0
    for win in _window_list(src):
        arr = np.asarray(src.read(1, window=win), dtype=np.float64)
        valid = np.isfinite(arr)
        if src.nodata is not None and math.isfinite(src.nodata):
            valid &= arr != float(src.nodata)
        if np.any(valid):
            v = arr[valid].ravel()
            bmin = float(np.min(v))
            bmax = float(np.max(v))
            if bmin < vmin:
                vmin = bmin
            if bmax > vmax:
                vmax = bmax
            collected += int(v.size)
        if collected >= min_valid:
            break
    if collected == 0:
        return None
    return (vmin, vmax)


def _preflight_float_reflectance(sa: Any, sb: Any, sensor: str, allow_low_dn: bool) -> bool:
    """Return True if per-window double-correction checks should be skipped.

    Checks BOTH non-integer datasets (``sa`` and ``sb`` independently) across
    windows until >= 10,000 valid pixels are inspected or EOF, so NoData-leading
    swath margins or mixed uint16/float32 inputs cannot bypass PHY-OPT-001.
    """
    key = sensor.strip().lower()
    if key == "reflectance_ready" or allow_low_dn:
        return False
    a_is_int = np.issubdtype(np.dtype(sa.dtypes[0]), np.integer)
    b_is_int = np.issubdtype(np.dtype(sb.dtypes[0]), np.integer)
    if a_is_int and b_is_int:
        return True
    for label, src, is_int in (("band_a", sa, a_is_int), ("band_b", sb, b_is_int)):
        if is_int:
            continue
        bounds = _sample_float_band_range(src, min_valid=10000)
        if bounds is not None:
            vmin, vmax = bounds
            if vmin >= REFLECTANCE_MIN and vmax <= REFLECTANCE_MAX:
                raise RasterChangeError(
                    "PHY-OPT-001",
                    f"Scene sample range for {label} [{vmin:.4f}, {vmax:.4f}] already appears to be surface "
                    f"reflectance; refusing double-correction for sensor '{sensor}'. Use 'reflectance_ready' instead.",
                )
    return True


def build_output_profile(
    src_profile: dict[str, Any],
    *,
    height: int,
    width: int,
    nodata: float = DEFAULT_NODATA,
) -> dict[str, Any]:
    """Build a valid GeoTIFF output profile resetting incompatible inherited block sizes."""
    profile = dict(src_profile)
    profile.pop("blockxsize", None)
    profile.pop("blockysize", None)
    profile.update(
        driver="GTiff",
        dtype="float32",
        count=1,
        nodata=nodata,
        compress="deflate",
    )
    if height >= 16 and width >= 16:
        profile.update(tiled=True, blockxsize=256, blockysize=256)
    else:
        profile.update(tiled=False)
    return profile


def _write_index_geotiff(
    path_a: Path,
    path_b: Path,
    out_path: Path,
    *,
    sensor: str,
    allow_low_dn: bool,
    index_name: str,
    mask_path: Path | None = None,
) -> dict[str, Any]:
    rio = _require_rasterio()
    with rio.open(path_a) as sa, rio.open(path_b) as sb:
        verify_grid_alignment(
            str(sa.crs) if sa.crs else "",
            tuple(sa.transform)[:6],
            (sa.height, sa.width),
            str(sb.crs) if sb.crs else "",
            tuple(sb.transform)[:6],
            (sb.height, sb.width),
        )
        sm = rio.open(mask_path) if mask_path is not None else None
        try:
            if sm is not None:
                verify_grid_alignment(
                    str(sa.crs) if sa.crs else "",
                    tuple(sa.transform)[:6],
                    (sa.height, sa.width),
                    str(sm.crs) if sm.crs else "",
                    tuple(sm.transform)[:6],
                    (sm.height, sm.width),
                )
            skip_block_dc = _preflight_float_reflectance(sa, sb, sensor, allow_low_dn)
            profile = build_output_profile(
                sa.profile,
                height=sa.height,
                width=sa.width,
                nodata=DEFAULT_NODATA,
            )
            tmp_path = out_path.with_name(f"{out_path.name}.tmp.{os.getpid()}")
            valid_total = 0
            pixel_total = sa.height * sa.width
            with rio.open(tmp_path, "w", **profile) as dst:
                dst.update_tags(UNITS="dimensionless", INDEX=index_name.upper(), SENSOR=sensor)
                for win in _window_list(sa):
                    raw_a = sa.read(1, window=win)
                    raw_b = sb.read(1, window=win)
                    cal_a = calibrate_reflectance_array(
                        raw_a,
                        sensor=sensor,
                        nodata=sa.nodata,
                        allow_low_dn=allow_low_dn,
                        skip_double_correction_check=skip_block_dc,
                    )
                    cal_b = calibrate_reflectance_array(
                        raw_b,
                        sensor=sensor,
                        nodata=sb.nodata,
                        allow_low_dn=allow_low_dn,
                        skip_double_correction_check=skip_block_dc,
                    )
                    idx_block = compute_normalized_difference(cal_a, cal_b, nodata_out=DEFAULT_NODATA)
                    if sm is not None:
                        m_arr = sm.read(1, window=win)
                        m_invalid = (m_arr == 0) | (~np.isfinite(m_arr.astype(np.float64)))
                        if sm.nodata is not None and math.isfinite(sm.nodata):
                            m_invalid |= m_arr == sm.nodata
                        idx_block[m_invalid] = float(DEFAULT_NODATA)
                    valid_total += int(np.sum(idx_block != DEFAULT_NODATA))
                    dst.write(idx_block, 1, window=win)
            if valid_total == 0:
                if tmp_path.exists():
                    tmp_path.unlink()
                raise RasterChangeError(
                    "PHY-OPT-003",
                    f"ALL_NODATA: zero valid pixels computed for {index_name.upper()}.",
                )
            os.replace(tmp_path, out_path)
            return {
                "crs": str(sa.crs),
                "shape": [sa.height, sa.width],
                "transform": list(tuple(sa.transform)[:6]),
                "valid_fraction": round(valid_total / pixel_total, 6) if pixel_total > 0 else 0.0,
            }
        finally:
            if sm is not None:
                sm.close()


def _cmd_index(args: argparse.Namespace) -> int:
    band_a = resolve_input_path(args.band_a)
    band_b = resolve_input_path(args.band_b)
    mask_path = resolve_input_path(args.mask) if args.mask else None
    out_dir = resolve_output_dir(args.out_dir)
    index_name = args.index.lower()
    if index_name not in SUPPORTED_INDICES:
        raise RasterChangeError("INVALID_INDEX", f"Unsupported index: {args.index}")
    out_tif = _resolve_output(out_dir, f"{index_name}.tif")
    meta = _write_index_geotiff(
        band_a,
        band_b,
        out_tif,
        sensor=args.sensor,
        allow_low_dn=args.allow_low_dn,
        index_name=index_name,
        mask_path=mask_path,
    )
    meta_json = atomic_write_json(
        _resolve_output(out_dir, f"{index_name}_meta.json"),
        {"skill_id": SKILL_ID, "skill_version": SKILL_VERSION, "index": index_name, "sensor": args.sensor, **meta},
    )
    input_items = [{"path": str(band_a), "crs": meta["crs"]}, {"path": str(band_b), "crs": meta["crs"]}]
    if mask_path is not None:
        input_items.append({"path": str(mask_path), "crs": meta["crs"]})
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "index", "index": index_name, "sensor": args.sensor},
        inputs=input_items,
        outputs=[
            {
                "path": str(out_tif),
                "role": f"{index_name}_raster",
                "crs": meta["crs"],
                "unit": "dimensionless",
                "valid_fraction": meta["valid_fraction"],
            },
            {"path": str(meta_json), "role": "index_meta", "crs": meta["crs"]},
        ],
        checks=[
            {"rule_id": "PHY-OPT-001", "status": "passed", "detail": f"Sensor preset {args.sensor} verified"},
            {"rule_id": "PHY-CRS-004", "status": "passed", "detail": "Band grid alignment verified"},
        ],
    )
    print(f"Wrote {out_tif.name} (valid_fraction={meta['valid_fraction']})")
    return 0


def _cmd_change(args: argparse.Namespace) -> int:
    rio = _require_rasterio()
    out_dir = resolve_output_dir(args.out_dir)
    index_name = args.index.lower()
    if index_name not in SUPPORTED_INDICES:
        raise RasterChangeError("INVALID_INDEX", f"Unsupported index: {args.index}")

    t1_a, t1_b = resolve_input_path(args.t1_a), resolve_input_path(args.t1_b)
    t2_a, t2_b = resolve_input_path(args.t2_a), resolve_input_path(args.t2_b)
    t1_mask = resolve_input_path(args.t1_mask) if args.t1_mask else None
    t2_mask = resolve_input_path(args.t2_mask) if args.t2_mask else None
    out_t1 = _resolve_output(out_dir, f"{index_name}_t1.tif")
    out_t2 = _resolve_output(out_dir, f"{index_name}_t2.tif")
    out_delta = _resolve_output(out_dir, f"delta_{index_name}.tif")

    m1 = _write_index_geotiff(
        t1_a, t1_b, out_t1, sensor=args.sensor, allow_low_dn=args.allow_low_dn, index_name=index_name, mask_path=t1_mask
    )
    m2 = _write_index_geotiff(
        t2_a, t2_b, out_t2, sensor=args.sensor, allow_low_dn=args.allow_low_dn, index_name=index_name, mask_path=t2_mask
    )
    verify_grid_alignment(m1["crs"], m1["transform"], tuple(m1["shape"]), m2["crs"], m2["transform"], tuple(m2["shape"]))

    # Pass 1: write delta raster and accumulate exact full-scene Welford statistics.
    acc = StreamingChangeAccumulator(nodata=DEFAULT_NODATA)
    with rio.open(out_t1) as s1, rio.open(out_t2) as s2:
        profile = s1.profile.copy()
        tmp_delta = out_delta.with_name(f"{out_delta.name}.tmp.{os.getpid()}")
        with rio.open(tmp_delta, "w", **profile) as dst:
            dst.update_tags(UNITS="dimensionless", INDEX=f"DELTA_{index_name.upper()}", SENSOR=args.sensor)
            for win in _window_list(s1):
                a1 = s1.read(1, window=win)
                a2 = s2.read(1, window=win)
                valid = (a1 != DEFAULT_NODATA) & (a2 != DEFAULT_NODATA) & np.isfinite(a1) & np.isfinite(a2)
                diff = np.full(a1.shape, float(DEFAULT_NODATA), dtype=np.float32)
                diff[valid] = (a2[valid] - a1[valid]).astype(np.float32)
                dst.write(diff, 1, window=win)
                acc.update_values(diff)
        base = acc.finalize_base()
        os.replace(tmp_delta, out_delta)

    # Pass 2: exact full-scene Otsu histogram & mu +/- k*sigma threshold sensitivity.
    bins = 256
    mean_val = acc.mean
    std_val = math.sqrt(acc.m2 / (acc.valid_pixels - 1)) if acc.valid_pixels > 1 else 0.0
    vmin, vmax = acc.vmin, acc.vmax
    step = (vmax - vmin) / bins if vmax > vmin else 0.0
    hist = [0] * bins
    ks = [max(0.1, args.k_sigma + dk) for dk in (-0.5, 0.0, 0.5)]
    lowers = [mean_val - k * std_val for k in ks]
    uppers = [mean_val + k * std_val for k in ks]
    pos_counts = [0, 0, 0]
    neg_counts = [0, 0, 0]
    with rio.open(out_delta) as sd:
        for win in _window_list(sd):
            arr = sd.read(1, window=win)
            valid = arr[np.isfinite(arr) & (arr != DEFAULT_NODATA)]
            if valid.size == 0:
                continue
            if step > 0.0:
                idxs = np.clip(((valid.astype(np.float64) - vmin) / step).astype(np.int64), 0, bins - 1)
                counts = np.bincount(idxs, minlength=bins)
                for bi in range(bins):
                    hist[bi] += int(counts[bi])
            for i in range(3):
                pos_counts[i] += int(np.sum(valid > uppers[i]))
                neg_counts[i] += int(np.sum(valid < lowers[i]))

    n = acc.valid_pixels
    stats = dict(base)
    stats["otsu_threshold"] = otsu_from_histogram(hist, vmin, vmax) if step > 0.0 else None
    stats["threshold_sensitivity"] = [
        {
            "k_sigma": round(ks[i], 3),
            "lower_threshold": round(lowers[i], 6),
            "upper_threshold": round(uppers[i], 6),
            "positive_change_fraction": round(pos_counts[i] / n, 6),
            "negative_change_fraction": round(neg_counts[i] / n, 6),
        }
        for i in range(3)
    ]

    stats_path = atomic_write_json(
        _resolve_output(out_dir, "change_stats.json"),
        {
            "skill_id": SKILL_ID,
            "skill_version": SKILL_VERSION,
            "index": index_name,
            "sensor": args.sensor,
            "crs": m1["crs"],
            "stats": stats,
        },
    )
    input_paths = [t1_a, t1_b, t2_a, t2_b] + [p for p in (t1_mask, t2_mask) if p is not None]
    emit_lineage_sidecar(
        out_dir,
        parameters={"mode": "change", "index": index_name, "sensor": args.sensor, "k_sigma": args.k_sigma},
        inputs=[{"path": str(p), "crs": m1["crs"]} for p in input_paths],
        outputs=[
            {"path": str(out_t1), "role": f"{index_name}_t1", "crs": m1["crs"], "unit": "dimensionless", "valid_fraction": m1["valid_fraction"]},
            {"path": str(out_t2), "role": f"{index_name}_t2", "crs": m1["crs"], "unit": "dimensionless", "valid_fraction": m2["valid_fraction"]},
            {"path": str(out_delta), "role": f"delta_{index_name}", "crs": m1["crs"], "unit": "dimensionless", "valid_fraction": stats["mutual_valid_fraction"], "stats": stats},
            {"path": str(stats_path), "role": "change_stats_json", "crs": m1["crs"]},
        ],
        checks=[
            {"rule_id": "PHY-OPT-001", "status": "passed", "detail": f"Sensor preset {args.sensor} verified"},
            {"rule_id": "PHY-CRS-004", "status": "passed", "detail": "Bi-temporal grid alignment verified"},
        ],
    )
    print(f"Wrote {out_delta.name} and {stats_path.name}")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Offline spectral index and change detection helper.")
    sub = parser.add_subparsers(dest="command", required=True)

    p_idx = sub.add_parser("index", help="Compute a single-epoch spectral index.")
    p_idx.add_argument("--band-a", required=True)
    p_idx.add_argument("--band-b", required=True)
    p_idx.add_argument("--mask", default="")
    p_idx.add_argument("--index", choices=SUPPORTED_INDICES, default="ndvi")
    p_idx.add_argument("--sensor", choices=SUPPORTED_SENSORS, default="sentinel2_l2a_pb04")
    p_idx.add_argument("--allow-low-dn", action="store_true")
    p_idx.add_argument("--out-dir", required=True)
    p_idx.set_defaults(func=_cmd_index)

    p_chg = sub.add_parser("change", help="Compute aligned bi-temporal index change.")
    p_chg.add_argument("--t1-a", required=True)
    p_chg.add_argument("--t1-b", required=True)
    p_chg.add_argument("--t2-a", required=True)
    p_chg.add_argument("--t2-b", required=True)
    p_chg.add_argument("--t1-mask", default="")
    p_chg.add_argument("--t2-mask", default="")
    p_chg.add_argument("--index", choices=SUPPORTED_INDICES, default="ndvi")
    p_chg.add_argument("--sensor", choices=SUPPORTED_SENSORS, default="sentinel2_l2a_pb04")
    p_chg.add_argument("--k-sigma", type=float, default=2.0)
    p_chg.add_argument("--allow-low-dn", action="store_true")
    p_chg.add_argument("--out-dir", required=True)
    p_chg.set_defaults(func=_cmd_change)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    configure_utf8_io()
    assert_offline_environment()
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
