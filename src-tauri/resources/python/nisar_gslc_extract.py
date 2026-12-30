#!/usr/bin/env python3
"""Standalone NISAR L2 GSLC HDF5 read-only inspector and hyperslab extractor.

Extracts an AOI-bounded complex64 window from an official NISAR L2 GSLC HDF5
granule into a compact staging package (`meta.json` + little-endian
`complex_f32.bin`) without loading the full panoramic SLC into memory and
without linking any HDF5 C bindings into Rust.
"""

from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import struct
import sys
import tempfile
from typing import Any, BinaryIO, Optional, Tuple

SPEED_OF_LIGHT_M_S = 299792458.0
ALLOWED_FREQUENCIES = ("A", "B")
ALLOWED_COPOL = ("HH", "VV")
DEFAULT_MAX_PIXELS = 64_000_000
STRIP_ROWS = 512
STRIP_MAX_PIXELS = 4_000_000
DEFAULT_STREAM_STRIP_MAX_BYTES = 32 * 1024 * 1024
MIN_STREAM_STRIP_MAX_BYTES = 64 * 1024
MAX_STREAM_STRIP_MAX_BYTES = 64 * 1024 * 1024
STREAM_MAGIC = b"EOGSLC01"
FRAME_META_JSON = 0x01
FRAME_STRIP_COMPLEX64 = 0x02
FRAME_EOF_OK = 0x03
FRAME_ERROR_JSON = 0xFF
SPACING_UNIFORMITY_REL_TOL = 1e-4

ERR_CRS_MISMATCH = "NISAR_GSLC_CRS_MISMATCH"
ERR_POL_UNSUPPORTED = "NISAR_GSLC_POL_UNSUPPORTED"
ERR_LOW_OVERLAP = "NISAR_GSLC_LOW_OVERLAP"
ERR_MISSING_DATASET = "NISAR_GSLC_MISSING_DATASET"
ERR_INVALID_AOI = "NISAR_GSLC_INVALID_AOI"
ERR_OOM_GUARD = "NISAR_GSLC_OOM_GUARD"
ERR_PYTHON_NOT_FOUND = "NISAR_GSLC_PYTHON_NOT_FOUND"


class NisarGslcError(Exception):
    """Fail-closed structured error with canonical EOStage error code."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


def _decode_scalar_str(raw: Any) -> str:
    if hasattr(raw, "item"):
        raw = raw.item()
    if isinstance(raw, (bytes, bytearray)):
        return raw.decode("utf-8", errors="replace").strip()
    return str(raw).strip()


def _decode_scalar_int(raw: Any, label: str) -> int:
    if hasattr(raw, "item"):
        raw = raw.item()
    try:
        val = int(raw)
    except (TypeError, ValueError) as exc:
        raise NisarGslcError(
            ERR_MISSING_DATASET, f"Dataset '{label}' is not a valid integer."
        ) from exc
    return val


def _decode_scalar_float(raw: Any, label: str) -> float:
    if hasattr(raw, "item"):
        raw = raw.item()
    try:
        val = float(raw)
    except (TypeError, ValueError) as exc:
        raise NisarGslcError(
            ERR_MISSING_DATASET, f"Dataset '{label}' is not a valid float."
        ) from exc
    if not math.isfinite(val):
        raise NisarGslcError(
            ERR_MISSING_DATASET, f"Dataset '{label}' is non-finite."
        )
    return val


def is_valid_utm_epsg(epsg: int) -> bool:
    return (32601 <= epsg <= 32660) or (32701 <= epsg <= 32760)


def _utm_zone_and_lon0(epsg: int) -> Tuple[int, float, float]:
    if 32601 <= epsg <= 32660:
        zone = epsg - 32600
        false_northing = 0.0
    elif 32701 <= epsg <= 32760:
        zone = epsg - 32700
        false_northing = 10_000_000.0
    else:
        raise NisarGslcError(
            ERR_CRS_MISMATCH, f"Unsupported non-UTM EPSG code: {epsg}"
        )
    lon0_deg = (zone - 1) * 6.0 - 180.0 + 3.0
    return zone, lon0_deg, false_northing


def _wgs84_to_utm_math(lon_deg: float, lat_deg: float, epsg: int) -> Tuple[float, float]:
    """Pure-math WGS84 (EPSG:4326) to UTM Transverse Mercator fallback."""
    _zone, lon0_deg, false_northing = _utm_zone_and_lon0(epsg)

    a = 6378137.0
    f = 1.0 / 298.257223563
    e2 = f * (2.0 - f)
    ep2 = e2 / (1.0 - e2)
    k0 = 0.9996

    lat = math.radians(lat_deg)
    dlon_deg = ((lon_deg - lon0_deg + 180.0) % 360.0) - 180.0
    dlon = math.radians(dlon_deg)

    sin_lat = math.sin(lat)
    cos_lat = math.cos(lat)
    tan_lat = math.tan(lat)

    n = a / math.sqrt(1.0 - e2 * sin_lat * sin_lat)
    t = tan_lat * tan_lat
    c = ep2 * cos_lat * cos_lat
    a_term = cos_lat * dlon

    e4 = e2 * e2
    e6 = e4 * e2
    m = a * (
        (1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0) * lat
        - (3.0 * e2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0) * math.sin(2.0 * lat)
        + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0) * math.sin(4.0 * lat)
        - (35.0 * e6 / 3072.0) * math.sin(6.0 * lat)
    )

    easting = 500_000.0 + k0 * n * (
        a_term
        + (1.0 - t + c) * (a_term ** 3) / 6.0
        + (5.0 - 18.0 * t + t * t + 72.0 * c - 58.0 * ep2) * (a_term ** 5) / 120.0
    )
    northing = false_northing + k0 * (
        m
        + n
        * tan_lat
        * (
            (a_term ** 2) / 2.0
            + (5.0 - t + 9.0 * c + 4.0 * c * c) * (a_term ** 4) / 24.0
            + (61.0 - 58.0 * t + t * t + 600.0 * c - 330.0 * ep2)
            * (a_term ** 6)
            / 720.0
        )
    )
    return easting, northing


def _clamp_aoi_to_utm_envelope(
    bbox: Tuple[float, float, float, float], epsg: int
) -> list[Tuple[float, float, float, float]]:
    """Intersect WGS84 AOI with the valid UTM zone envelope (lon0 +/- 9 deg, lat [-80, 84])."""
    west, south, east, north = bbox
    _zone, lon0_deg, _fn = _utm_zone_and_lon0(epsg)

    lat_min = max(south, -80.0)
    lat_max = min(north, 84.0)
    if lat_min >= lat_max:
        raise NisarGslcError(
            ERR_LOW_OVERLAP,
            "Requested WGS84 AOI lies outside the valid UTM latitude domain [-80, 84].",
        )

    env_lo = lon0_deg - 9.0
    env_hi = lon0_deg + 9.0
    lon_intervals: list[Tuple[float, float]] = []
    if env_lo < -180.0:
        lon_intervals.append((-180.0, env_hi))
        lon_intervals.append((env_lo + 360.0, 180.0))
    elif env_hi > 180.0:
        lon_intervals.append((env_lo, 180.0))
        lon_intervals.append((-180.0, env_hi - 360.0))
    else:
        lon_intervals.append((env_lo, env_hi))

    sub_boxes: list[Tuple[float, float, float, float]] = []
    for lo, hi in lon_intervals:
        sub_w = max(west, lo)
        sub_e = min(east, hi)
        if sub_w < sub_e:
            sub_boxes.append((sub_w, lat_min, sub_e, lat_max))

    if not sub_boxes:
        raise NisarGslcError(
            ERR_LOW_OVERLAP,
            f"Requested WGS84 AOI does not intersect UTM EPSG:{epsg} valid longitude envelope.",
        )
    return sub_boxes


def _linspace_1d(start: float, stop: float, count: int) -> list[float]:
    if count <= 1:
        return [start]
    step = (stop - start) / float(count - 1)
    return [start + i * step for i in range(count - 1)] + [stop]


def wgs84_bbox_to_utm_bounds(
    bbox: Tuple[float, float, float, float], epsg: int
) -> Tuple[float, float, float, float]:
    """Convert WGS84 (west, south, east, north) to UTM (min_x, min_y, max_x, max_y).

    Clamps to the valid UTM zone envelope before projection and densifies the
    sampling grid (17x17 + explicit lon0 and equator points) so antimeridian
    zones, wide enclosing AOIs, and asymmetric curved parallels stay accurate.
    """
    _zone, lon0_deg, _fn = _utm_zone_and_lon0(epsg)
    sub_boxes = _clamp_aoi_to_utm_envelope(bbox, epsg)

    sample_pts: list[Tuple[float, float]] = []
    for sub_w, sub_s, sub_e, sub_n in sub_boxes:
        lons = _linspace_1d(sub_w, sub_e, 17)
        if sub_w < lon0_deg < sub_e:
            lons.append(lon0_deg)
        lats = _linspace_1d(sub_s, sub_n, 17)
        if sub_s < 0.0 < sub_n:
            lats.append(0.0)
        for lat in lats:
            for lon in lons:
                sample_pts.append((lon, lat))

    transformer = None
    try:
        import pyproj  # type: ignore

        transformer = pyproj.Transformer.from_crs(
            "EPSG:4326", f"EPSG:{epsg}", always_xy=True
        )
    except Exception:
        transformer = None

    xs: list[float] = []
    ys: list[float] = []
    if transformer is not None:
        for lon, lat in sample_pts:
            x, y = transformer.transform(lon, lat)
            xs.append(float(x))
            ys.append(float(y))
    else:
        osr_tx = None
        try:
            from osgeo import osr  # type: ignore

            src = osr.SpatialReference()
            src.ImportFromEPSG(4326)
            src.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
            dst = osr.SpatialReference()
            dst.ImportFromEPSG(epsg)
            dst.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
            osr_tx = osr.CoordinateTransformation(src, dst)
        except Exception:
            osr_tx = None

        if osr_tx is not None:
            for lon, lat in sample_pts:
                x, y, _ = osr_tx.TransformPoint(lon, lat)
                xs.append(float(x))
                ys.append(float(y))
        else:
            for lon, lat in sample_pts:
                x, y = _wgs84_to_utm_math(lon, lat, epsg)
                xs.append(x)
                ys.append(y)

    if not xs or not all(math.isfinite(v) for v in xs + ys):
        raise NisarGslcError(
            ERR_INVALID_AOI, "AOI coordinates produced non-finite UTM projection values."
        )
    return min(xs), min(ys), max(xs), max(ys)


def parse_aoi_wgs84(raw: Optional[str]) -> Optional[Tuple[float, float, float, float]]:
    if raw is None:
        return None
    parts = [p.strip() for p in raw.split(",")]
    if len(parts) != 4:
        raise NisarGslcError(
            ERR_INVALID_AOI, "Expected --aoi-wgs84 as 'west,south,east,north'."
        )
    try:
        west, south, east, north = (float(p) for p in parts)
    except ValueError as exc:
        raise NisarGslcError(
            ERR_INVALID_AOI, "AOI bbox values must be finite numbers."
        ) from exc
    if not all(math.isfinite(v) for v in (west, south, east, north)):
        raise NisarGslcError(ERR_INVALID_AOI, "AOI bbox contains non-finite values.")
    if not (-180.0 <= west < east <= 180.0 and -90.0 <= south < north <= 90.0):
        raise NisarGslcError(
            ERR_INVALID_AOI,
            "AOI bbox must satisfy -180 <= west < east <= 180 and -90 <= south < north <= 90.",
        )
    return west, south, east, north


def _is_macos_system_root_symlink(path: Path) -> bool:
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
        return os.readlink(str(path)) in expected
    except OSError:
        return False


def _strip_windows_verbatim_disk_prefix(raw: str) -> str:
    """Strip ONLY local drive-letter verbatim prefix `\\\\?\\X:\\` or `\\\\?\\X:/`.

    Strictly rejects `\\\\?\\UNC\\...`, `\\\\.\\...`, `\\\\server\\share`, `//server/share`.
    """
    if raw.startswith("\\\\?\\"):
        rest = raw[4:]
        if (
            len(rest) >= 3
            and rest[0].isascii()
            and rest[0].isalpha()
            and rest[1] == ":"
            and rest[2] in ("\\", "/")
        ):
            return rest
    return raw


def _validate_no_control_unc_or_symlink_ancestors(raw_path: str, label: str) -> Path:
    if not raw_path or not raw_path.strip():
        raise NisarGslcError(ERR_INVALID_AOI, f"{label} path is empty.")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in raw_path):
        raise NisarGslcError(
            ERR_INVALID_AOI, f"{label} path must not contain control characters."
        )
    trimmed = _strip_windows_verbatim_disk_prefix(raw_path.strip())
    if trimmed.startswith("\\\\") or trimmed.startswith("//"):
        raise NisarGslcError(
            ERR_INVALID_AOI, f"{label} path must not use UNC or device prefixes."
        )
    path = Path(trimmed)
    if ".." in path.parts:
        raise NisarGslcError(
            ERR_INVALID_AOI, f"{label} path must not contain parent traversal ('..')."
        )
    check_path = path if path.is_absolute() else (Path.cwd() / path)
    for candidate in (check_path, *check_path.parents):
        if os.path.islink(str(candidate)) and not _is_macos_system_root_symlink(candidate):
            raise NisarGslcError(
                ERR_INVALID_AOI,
                f"{label} path must not be or traverse a symlink: {candidate.name}",
            )
    return path


def _validate_input_path(raw_path: str) -> Path:
    path = _validate_no_control_unc_or_symlink_ancestors(raw_path, "Input HDF5")
    if not path.is_file():
        raise NisarGslcError(
            ERR_MISSING_DATASET, f"Input HDF5 file does not exist: {raw_path}"
        )
    return path


def _validate_output_dir(raw_dir: str) -> Path:
    out_dir = _validate_no_control_unc_or_symlink_ancestors(raw_dir, "Output directory")
    out_dir.mkdir(parents=True, exist_ok=True)
    # Re-verify after mkdir in case of race conditions.
    _validate_no_control_unc_or_symlink_ancestors(str(out_dir), "Output directory")
    return out_dir


def _assert_inside_output_dir(out_dir: Path, target: Path) -> None:
    if os.path.islink(str(target)):
        raise NisarGslcError(
            ERR_INVALID_AOI, f"Refusing to overwrite symlink target: {target.name}"
        )
    root_real = os.path.realpath(str(out_dir))
    target_real = os.path.realpath(str(target))
    if os.path.commonpath([root_real, target_real]) != root_real:
        raise NisarGslcError(
            ERR_INVALID_AOI, f"Target path escapes output directory: {target.name}"
        )


def compute_strip_rows(width: int) -> int:
    """Adapt strip height to keep peak transient strip RAM under ~64 MB."""
    return max(1, min(STRIP_ROWS, STRIP_MAX_PIXELS // max(1, int(width))))


def compute_chunk_aligned_strip_rows(
    width: int,
    chunk_h: Optional[int],
    multilook_y: int = 1,
    max_strip_bytes: int = DEFAULT_STREAM_STRIP_MAX_BYTES,
) -> int:
    """Compute strip height aligned to native HDF5 chunk height and multilook_y.

    Strictly caps each strip's complex64 payload (`rows * width * 8`) to
    `<= max_strip_bytes` (default 32 MiB), falling back to at least 1 row only
    if a single row alone exceeds `max_strip_bytes`.
    """
    w = max(1, int(width))
    ml_y = max(1, int(multilook_y))
    cap = max(MIN_STREAM_STRIP_MAX_BYTES, min(MAX_STREAM_STRIP_MAX_BYTES, int(max_strip_bytes)))
    bytes_per_row = w * 8
    max_rows = max(1, cap // bytes_per_row)

    ch = int(chunk_h) if (chunk_h is not None and int(chunk_h) > 0) else 64
    unit = math.lcm(ch, ml_y)
    if unit <= max_rows:
        return (max_rows // unit) * unit
    if ml_y <= max_rows:
        # Pick largest multilook_y multiple <= max_rows, preferring chunk_h alignment when possible.
        if ch <= max_rows and (ch % ml_y == 0):
            return (max_rows // ch) * ch
        return (max_rows // ml_y) * ml_y
    return max_rows


def _write_stream_meta_frame(out: BinaryIO, meta: dict[str, Any]) -> None:
    payload = json.dumps(meta, sort_keys=True).encode("utf-8")
    out.write(STREAM_MAGIC)
    out.write(struct.pack("<BI", FRAME_META_JSON, len(payload)))
    out.write(payload)
    out.flush()


def _write_stream_strip_frame(
    out: BinaryIO, rel_row_start: int, nrows: int, ncols: int, packed: Any
) -> int:
    mv = memoryview(packed).cast("B")
    out.write(
        struct.pack(
            "<BIIII", FRAME_STRIP_COMPLEX64, rel_row_start, nrows, ncols, mv.nbytes
        )
    )
    out.write(mv)
    out.flush()
    return mv.nbytes


def _write_stream_eof_frame(out: BinaryIO, total_rows: int, total_bytes: int) -> None:
    out.write(struct.pack("<BIQ", FRAME_EOF_OK, total_rows, total_bytes))
    out.flush()


def _write_stream_error_frame(out: BinaryIO, code: str, message: str) -> None:
    payload = json.dumps(
        {"ok": False, "error_code": code, "message": message}, sort_keys=True
    ).encode("utf-8")
    out.write(struct.pack("<BI", FRAME_ERROR_JSON, len(payload)))
    out.write(payload)
    out.flush()


def _extract_fill_value(dset: Any, np_mod: Any = None) -> Optional[Tuple[float, float]]:
    if "_FillValue" not in dset.attrs:
        return None
    raw = dset.attrs["_FillValue"]
    try:
        if np_mod is None:
            import numpy as np_mod  # type: ignore
        arr = np_mod.asarray(raw)
        if arr.size == 0:
            return None
        dt = arr.dtype
        if dt.names and len(dt.names) == 2:
            elem = arr.reshape(-1)[0]
            r_val = float(elem[dt.names[0]])
            i_val = float(elem[dt.names[1]])
        elif arr.size == 2 and not np_mod.issubdtype(dt, np_mod.complexfloating):
            flat = arr.reshape(-1)
            r_val = float(flat[0])
            i_val = float(flat[1])
        else:
            elem = arr.reshape(-1)[0].item()
            if isinstance(elem, complex):
                r_val, i_val = float(elem.real), float(elem.imag)
            else:
                r_val, i_val = float(elem), 0.0
    except (TypeError, ValueError, IndexError):
        return None
    if math.isfinite(r_val) and math.isfinite(i_val) and (r_val != 0.0 or i_val != 0.0):
        return r_val, i_val
    return None


def _slab_to_complex64_le(
    slab: Any, np_mod: Any, fill_value: Optional[Tuple[float, float]] = None
) -> Any:
    dt = slab.dtype
    if np_mod.issubdtype(dt, np_mod.complexfloating):
        out = np_mod.ascontiguousarray(slab, dtype=np_mod.dtype("<c8"))
        if fill_value is not None:
            fv = np_mod.complex64(complex(fill_value[0], fill_value[1]))
            mask = out == fv
            if np_mod.any(mask):
                out = out.copy()
                out[mask] = np_mod.complex64(complex(float("nan"), float("nan")))
        return out
    if dt.names and len(dt.names) == 2:
        names_lower = {name.lower(): name for name in dt.names}
        if "r" in names_lower and "i" in names_lower:
            r_field, i_field = names_lower["r"], names_lower["i"]
        elif "real" in names_lower and "imag" in names_lower:
            r_field, i_field = names_lower["real"], names_lower["imag"]
        else:
            r_field, i_field = dt.names[0], dt.names[1]
        if not (
            np_mod.issubdtype(dt[r_field], np_mod.floating)
            and np_mod.issubdtype(dt[i_field], np_mod.floating)
        ):
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                f"Compound GSLC dtype fields must be floating-point, got: {dt}",
            )
        out = np_mod.empty(slab.shape + (2,), dtype=np_mod.dtype("<f4"))
        out[..., 0] = slab[r_field].astype(np_mod.dtype("<f4"), copy=False)
        out[..., 1] = slab[i_field].astype(np_mod.dtype("<f4"), copy=False)
        if fill_value is not None:
            fv_r = np_mod.float32(fill_value[0])
            fv_i = np_mod.float32(fill_value[1])
            mask = (out[..., 0] == fv_r) & (out[..., 1] == fv_i)
            if np_mod.any(mask):
                out[mask, 0] = np_mod.float32("nan")
                out[mask, 1] = np_mod.float32("nan")
        return np_mod.ascontiguousarray(out)
    raise NisarGslcError(
        ERR_MISSING_DATASET, f"Unsupported GSLC complex dataset dtype: {dt}"
    )


def _compute_axis_window(
    coords: Any, step: float, vmin: float, vmax: float, np_mod: Any
) -> Tuple[int, int]:
    half = 0.5 * abs(step)
    mask = ((coords + half) >= vmin) & ((coords - half) <= vmax)
    indices = np_mod.nonzero(mask)[0]
    if indices.size == 0:
        raise NisarGslcError(
            ERR_LOW_OVERLAP,
            "Requested WGS84 AOI has zero overlap with GSLC coordinate grid.",
        )
    return int(indices[0]), int(indices[-1]) + 1


def _detect_sensor_group(h5: Any) -> Tuple[str, Any]:
    if "science" not in h5:
        raise NisarGslcError(
            ERR_MISSING_DATASET, "HDF5 file is missing '/science' root group."
        )
    science = h5["science"]
    for sensor in ("LSAR", "SSAR"):
        if sensor in science:
            return sensor, science[sensor]
    raise NisarGslcError(
        ERR_MISSING_DATASET, "HDF5 file has neither '/science/LSAR' nor '/science/SSAR'."
    )


def _read_epsg(grid_group: Any) -> int:
    if "projection" not in grid_group:
        raise NisarGslcError(
            ERR_CRS_MISMATCH, "GSLC grid group is missing 'projection' dataset."
        )
    proj_ds = grid_group["projection"]
    epsg = None
    try:
        epsg = _decode_scalar_int(proj_ds[()], "projection")
    except NisarGslcError:
        if "epsg_code" in proj_ds.attrs:
            epsg = _decode_scalar_int(proj_ds.attrs["epsg_code"], "projection.epsg_code")
    if epsg is None or not is_valid_utm_epsg(epsg):
        raise NisarGslcError(
            ERR_CRS_MISMATCH,
            f"GSLC projection EPSG:{epsg} is not a supported projected UTM CRS (32601..32660 / 32701..32760).",
        )
    return epsg


def _read_optional_u32(group: Any, name: str) -> Optional[int]:
    if name not in group:
        return None
    val = _decode_scalar_int(group[name][()], name)
    if val < 0:
        raise NisarGslcError(
            ERR_MISSING_DATASET, f"Dataset '{name}' must be non-negative, got {val}."
        )
    return val


def _sample_radar_grid_center(ds: Any) -> Optional[float]:
    try:
        shape = ds.shape
        if not shape:
            val = float(ds[()])
        else:
            idx = tuple(s // 2 for s in shape)
            val = float(ds[idx])
    except Exception:
        return None
    return val if math.isfinite(val) else None


def _read_radar_grid_los(
    sensor_grp: Any,
) -> Tuple[Optional[float], Optional[list[float]]]:
    rg_path = "GSLC/metadata/radarGrid"
    if rg_path not in sensor_grp:
        return None, None
    rg = sensor_grp[rg_path]

    incidence_deg: Optional[float] = None
    if "incidenceAngle" in rg:
        inc = _sample_radar_grid_center(rg["incidenceAngle"])
        if inc is not None and 0.0 < inc < 90.0:
            incidence_deg = inc

    look_vector_enu: Optional[list[float]] = None
    if "losUnitVectorX" in rg and "losUnitVectorY" in rg:
        lx = _sample_radar_grid_center(rg["losUnitVectorX"])
        ly = _sample_radar_grid_center(rg["losUnitVectorY"])
        if lx is not None and ly is not None:
            lz: Optional[float] = None
            if "losUnitVectorZ" in rg:
                lz = _sample_radar_grid_center(rg["losUnitVectorZ"])
            else:
                lz_sq = 1.0 - lx * lx - ly * ly
                if lz_sq >= -1e-6:
                    lz = math.sqrt(max(0.0, lz_sq))
            if lz is not None and math.isfinite(lz):
                norm = math.sqrt(lx * lx + ly * ly + lz * lz)
                if norm > 1e-6:
                    look_vector_enu = [lx / norm, ly / norm, lz / norm]
    return incidence_deg, look_vector_enu


def _unlink_silent(path: Optional[Path]) -> None:
    if path is None:
        return
    try:
        if path.exists():
            path.unlink()
    except OSError:
        pass


def run_nisar_gslc(
    mode: str,
    input_path: str,
    frequency: str,
    polarization: str,
    output_dir: Optional[str] = None,
    aoi_wgs84: Optional[str] = None,
    max_pixels: Optional[int] = DEFAULT_MAX_PIXELS,
    *,
    allow_large: bool = False,
    multilook_y: int = 1,
    max_strip_bytes: int = DEFAULT_STREAM_STRIP_MAX_BYTES,
    window: Optional[Tuple[int, int, int, int]] = None,
    stream_out: Optional[BinaryIO] = None,
) -> dict[str, Any]:
    freq = frequency.strip().upper()
    if freq not in ALLOWED_FREQUENCIES:
        raise NisarGslcError(
            ERR_MISSING_DATASET,
            f"Unsupported NISAR frequency '{frequency}'. Expected 'A' or 'B'.",
        )
    pol = polarization.strip().upper()
    if pol not in ALLOWED_COPOL:
        raise NisarGslcError(
            ERR_POL_UNSUPPORTED,
            f"Unsupported GSLC polarization '{polarization}'. Only co-pol HH and VV are allowed.",
        )
    if max_pixels is not None and max_pixels <= 0:
        raise NisarGslcError(
            ERR_OOM_GUARD, "--max-pixels must be a positive integer."
        )
    if multilook_y <= 0:
        raise NisarGslcError(
            ERR_INVALID_AOI, "--multilook-y must be a positive integer."
        )
    if not (MIN_STREAM_STRIP_MAX_BYTES <= max_strip_bytes <= MAX_STREAM_STRIP_MAX_BYTES):
        raise NisarGslcError(
            ERR_INVALID_AOI,
            f"--max-strip-bytes must be in [{MIN_STREAM_STRIP_MAX_BYTES}, {MAX_STREAM_STRIP_MAX_BYTES}].",
        )

    h5_path = _validate_input_path(input_path)
    aoi_bbox = parse_aoi_wgs84(aoi_wgs84)
    out_dir_path = _validate_output_dir(output_dir) if mode == "extract" else None

    try:
        import h5py  # type: ignore
        import numpy as np  # type: ignore
    except ImportError as exc:
        raise NisarGslcError(
            ERR_PYTHON_NOT_FOUND,
            f"Required Python scientific dependency missing: {exc}",
        ) from exc

    with h5py.File(str(h5_path), "r") as h5:
        sensor, sensor_grp = _detect_sensor_group(h5)
        if "identification" not in sensor_grp:
            raise NisarGslcError(
                ERR_MISSING_DATASET, f"Missing '/science/{sensor}/identification'."
            )
        ident = sensor_grp["identification"]

        product_type = (
            _decode_scalar_str(ident["productType"][()])
            if "productType" in ident
            else "GSLC"
        )
        if product_type and "GSLC" not in product_type.upper():
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                f"Expected GSLC productType, got '{product_type}'.",
            )

        z_start = (
            _decode_scalar_str(ident["zeroDopplerStartTime"][()])
            if "zeroDopplerStartTime" in ident
            else ""
        )
        z_end = (
            _decode_scalar_str(ident["zeroDopplerEndTime"][()])
            if "zeroDopplerEndTime" in ident
            else ""
        )
        pass_dir = (
            _decode_scalar_str(ident["orbitPassDirection"][()])
            if "orbitPassDirection" in ident
            else "Unknown"
        )
        track = _read_optional_u32(ident, "trackNumber")
        frame = _read_optional_u32(ident, "frameNumber")
        granule_id = (
            _decode_scalar_str(ident["granuleId"][()]) or None
            if "granuleId" in ident
            else None
        )

        grid_path = f"GSLC/grids/frequency{freq}"
        if grid_path not in sensor_grp:
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                f"Missing GSLC frequency group '/science/{sensor}/{grid_path}'.",
            )
        grid = sensor_grp[grid_path]

        epsg = _read_epsg(grid)
        for req_name in ("xCoordinates", "yCoordinates"):
            if req_name not in grid:
                raise NisarGslcError(
                    ERR_MISSING_DATASET,
                    f"Missing required GSLC grid dataset '{req_name}'.",
                )
        freq_ds_name = (
            "centerFrequency"
            if "centerFrequency" in grid
            else ("processedCenterFrequency" if "processedCenterFrequency" in grid else None)
        )
        if freq_ds_name is None:
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                "Missing required GSLC grid dataset 'centerFrequency' (or 'processedCenterFrequency').",
            )
        if pol not in grid:
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                f"Missing polarization dataset '{pol}' under '/science/{sensor}/{grid_path}'.",
            )

        x_coords = np.asarray(grid["xCoordinates"][:], dtype=np.float64)
        y_coords = np.asarray(grid["yCoordinates"][:], dtype=np.float64)
        if x_coords.ndim != 1 or y_coords.ndim != 1 or x_coords.size < 2 or y_coords.size < 2:
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                "xCoordinates and yCoordinates must be 1D arrays with >= 2 elements.",
            )
        if not (np.all(np.isfinite(x_coords)) and np.all(np.isfinite(y_coords))):
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                "xCoordinates and yCoordinates must contain only finite values.",
            )

        dx = float(x_coords[1] - x_coords[0])
        dy = float(y_coords[1] - y_coords[0])
        if not (math.isfinite(dx) and math.isfinite(dy) and dx > 0.0 and dy < 0.0):
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                f"GSLC grid must be north-up with dx > 0 and dy < 0 (got dx={dx}, dy={dy}).",
            )
        x_diffs = np.diff(x_coords)
        y_diffs = np.diff(y_coords)
        if (
            float(np.max(np.abs(x_diffs - dx))) > SPACING_UNIFORMITY_REL_TOL * abs(dx)
            or float(np.max(np.abs(y_diffs - dy))) > SPACING_UNIFORMITY_REL_TOL * abs(dy)
        ):
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                "GSLC xCoordinates/yCoordinates must have uniform monotonic spacing.",
            )

        center_freq_hz = _decode_scalar_float(grid[freq_ds_name][()], freq_ds_name)
        if center_freq_hz <= 0.0:
            raise NisarGslcError(
                ERR_MISSING_DATASET, f"{freq_ds_name} must be strictly positive."
            )
        wavelength_m = SPEED_OF_LIGHT_M_S / center_freq_hz

        dset = grid[pol]
        if dset.ndim != 2 or dset.shape != (y_coords.size, x_coords.size):
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                f"Dataset '{pol}' shape {dset.shape} does not match coordinate grid ({y_coords.size}, {x_coords.size}).",
            )

        full_height, full_width = int(y_coords.size), int(x_coords.size)
        if window is not None:
            r0_req, r1_req, c0_req, c1_req = window
            if not (
                0 <= r0_req < r1_req <= full_height
                and 0 <= c0_req < c1_req <= full_width
            ):
                raise NisarGslcError(
                    ERR_INVALID_AOI,
                    f"Explicit pixel window [{r0_req}:{r1_req}, {c0_req}:{c1_req}] out of bounds ({full_height}, {full_width}).",
                )
            row_start, row_end, col_start, col_end = r0_req, r1_req, c0_req, c1_req
        elif aoi_bbox is not None:
            min_x, min_y, max_x, max_y = wgs84_bbox_to_utm_bounds(aoi_bbox, epsg)
            col_start, col_end = _compute_axis_window(x_coords, dx, min_x, max_x, np)
            row_start, row_end = _compute_axis_window(y_coords, dy, min_y, max_y, np)
        else:
            row_start, row_end = 0, full_height
            col_start, col_end = 0, full_width

        width = col_end - col_start
        height = row_end - row_start
        if width <= 0 or height <= 0:
            raise NisarGslcError(
                ERR_LOW_OVERLAP, "Computed GSLC slice window is empty."
            )
        enforce_pixel_cap = (mode != "stream-strips") and (not allow_large)
        if enforce_pixel_cap and max_pixels is not None and (width * height) > max_pixels:
            raise NisarGslcError(
                ERR_OOM_GUARD,
                f"Requested slice {width}x{height} ({width * height} px) exceeds --max-pixels cap ({max_pixels}).",
            )

        incidence_deg, look_vector_enu = _read_radar_grid_los(sensor_grp)

        # Convert NISAR PixelIsPoint center coordinates to RasterPixelIsArea upper-left outer corner.
        origin_x = float(x_coords[col_start]) - 0.5 * dx
        origin_y = float(y_coords[row_start]) - 0.5 * dy
        native_chunks = list(dset.chunks) if dset.chunks is not None else None
        chunk_h = int(native_chunks[0]) if native_chunks and len(native_chunks) >= 1 else None
        stream_strip_rows = compute_chunk_aligned_strip_rows(
            width=width,
            chunk_h=chunk_h,
            multilook_y=multilook_y,
            max_strip_bytes=max_strip_bytes,
        )

        meta: dict[str, Any] = {
            "ok": True,
            "mode": mode,
            "sensor": sensor,
            "product_type": product_type,
            "epsg": epsg,
            "origin_x": origin_x,
            "origin_y": origin_y,
            "dx": dx,
            "dy": dy,
            "width": width,
            "height": height,
            "full_width": full_width,
            "full_height": full_height,
            "slice_row_start": row_start,
            "slice_row_end": row_end,
            "slice_col_start": col_start,
            "slice_col_end": col_end,
            "chunk_shape": native_chunks,
            "strip_rows": stream_strip_rows,
            "wavelength_m": wavelength_m,
            "center_frequency_hz": center_freq_hz,
            "pass_direction": pass_dir,
            "track": track,
            "frame": frame,
            "granule_id": granule_id,
            "incidence_deg": incidence_deg,
            "look_vector_enu": look_vector_enu,
            "frequency": freq,
            "polarization": pol,
            "acq_time_utc": z_start,
            "zero_doppler_start_time": z_start,
            "zero_doppler_end_time": z_end,
            "dtype": str(dset.dtype),
        }

        if mode == "stream-strips":
            out_buf = stream_out if stream_out is not None else sys.stdout.buffer
            fill_value = _extract_fill_value(dset, np)
            # Validate dtype before emitting binary magic so unsupported dtypes fail cleanly.
            probe_slab = dset[row_start : row_start + 1, col_start : col_start + 1]
            _ = _slab_to_complex64_le(probe_slab, np, fill_value=fill_value)

            _write_stream_meta_frame(out_buf, meta)
            total_bytes = 0
            try:
                for r0 in range(row_start, row_end, stream_strip_rows):
                    r1 = min(r0 + stream_strip_rows, row_end)
                    slab = dset[r0:r1, col_start:col_end]
                    packed = _slab_to_complex64_le(slab, np, fill_value=fill_value)
                    total_bytes += _write_stream_strip_frame(
                        out_buf, r0 - row_start, r1 - r0, width, packed
                    )
                expected_bytes = width * height * 8
                if total_bytes != expected_bytes:
                    raise NisarGslcError(
                        ERR_MISSING_DATASET,
                        f"Streamed byte mismatch: sent {total_bytes}, expected {expected_bytes}.",
                    )
                _write_stream_eof_frame(out_buf, height, total_bytes)
            except NisarGslcError as exc:
                _write_stream_error_frame(out_buf, exc.code, exc.message)
                raise
            except Exception as exc:
                _write_stream_error_frame(
                    out_buf, ERR_MISSING_DATASET, f"Stream strip read error: {exc}"
                )
                raise
            return meta

        if mode == "extract":
            assert out_dir_path is not None
            bin_target = out_dir_path / "complex_f32.bin"
            meta_target = out_dir_path / "meta.json"
            _assert_inside_output_dir(out_dir_path, bin_target)
            _assert_inside_output_dir(out_dir_path, meta_target)

            fill_value = _extract_fill_value(dset, np)
            strip_rows = compute_strip_rows(width)

            tmp_bin: Optional[Path] = None
            tmp_meta: Optional[Path] = None
            bin_committed = False
            try:
                with tempfile.NamedTemporaryFile(
                    mode="wb",
                    dir=str(out_dir_path),
                    prefix=".complex_f32.bin.",
                    suffix=".tmp",
                    delete=False,
                ) as fh:
                    tmp_bin = Path(fh.name)
                    bytes_written = 0
                    for r0 in range(row_start, row_end, strip_rows):
                        r1 = min(r0 + strip_rows, row_end)
                        slab = dset[r0:r1, col_start:col_end]
                        packed = _slab_to_complex64_le(slab, np, fill_value=fill_value)
                        mv = memoryview(packed).cast("B")
                        fh.write(mv)
                        bytes_written += mv.nbytes
                    fh.flush()
                    os.fsync(fh.fileno())

                expected_bytes = width * height * 8
                if bytes_written != expected_bytes:
                    raise NisarGslcError(
                        ERR_MISSING_DATASET,
                        f"Binary size mismatch: wrote {bytes_written} bytes, expected {expected_bytes}.",
                    )

                meta["complex_bin_path"] = str(bin_target)
                meta["meta_json_path"] = str(meta_target)

                with tempfile.NamedTemporaryFile(
                    mode="w",
                    encoding="utf-8",
                    dir=str(out_dir_path),
                    prefix=".meta.json.",
                    suffix=".tmp",
                    delete=False,
                ) as mfh:
                    tmp_meta = Path(mfh.name)
                    json.dump(meta, mfh, indent=2, sort_keys=True)
                    mfh.write("\n")
                    mfh.flush()
                    os.fsync(mfh.fileno())

                os.replace(tmp_bin, bin_target)
                tmp_bin = None
                bin_committed = True
                os.replace(tmp_meta, meta_target)
                tmp_meta = None
            except Exception:
                _unlink_silent(tmp_bin)
                _unlink_silent(tmp_meta)
                if bin_committed:
                    _unlink_silent(bin_target)
                raise

        return meta


def _build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Read-only NISAR L2 GSLC HDF5 inspector, hyperslab extractor, and chunk-aligned strip streamer."
    )
    parser.add_argument(
        "--mode", required=True, choices=("inspect", "extract", "stream-strips")
    )
    parser.add_argument("--input", required=True, help="Path to NISAR L2 GSLC .h5 file")
    parser.add_argument("--frequency", required=True, help="Frequency band: A or B")
    parser.add_argument("--polarization", required=True, help="Co-pol channel: HH or VV")
    parser.add_argument(
        "--output-dir", default=None, help="Staging output directory (required for extract)"
    )
    parser.add_argument(
        "--aoi-wgs84",
        default=None,
        help="Optional WGS84 bbox 'west,south,east,north' for lazy hyperslab crop",
    )
    parser.add_argument(
        "--max-pixels",
        type=int,
        default=DEFAULT_MAX_PIXELS,
        help="Maximum allowed pixel count (W * H) for non-streaming OOM guard",
    )
    parser.add_argument(
        "--allow-large",
        action="store_true",
        help="Allow inspecting full-frame granules exceeding --max-pixels for streaming mode",
    )
    parser.add_argument(
        "--multilook-y",
        type=int,
        default=1,
        help="Multilook azimuth/Y factor for chunk-aligned strip height in stream-strips mode",
    )
    parser.add_argument(
        "--max-strip-bytes",
        type=int,
        default=DEFAULT_STREAM_STRIP_MAX_BYTES,
        help="Maximum payload bytes per emitted complex64 strip (default 32 MiB)",
    )
    parser.add_argument("--row-start", type=int, default=None)
    parser.add_argument("--row-end", type=int, default=None)
    parser.add_argument("--col-start", type=int, default=None)
    parser.add_argument("--col-end", type=int, default=None)
    return parser


def _normalize_cli_argv(argv: list[str]) -> list[str]:
    """Attach negative WGS84 AOI values to --aoi-wgs84=... so argparse won't treat them as flags."""
    normalized: list[str] = []
    i = 0
    n = len(argv)
    while i < n:
        token = argv[i]
        if token == "--aoi-wgs84" and (i + 1) < n:
            val = argv[i + 1]
            if (
                val.startswith("-")
                and not val.startswith("--")
                and len(val) > 1
                and (val[1].isdigit() or val[1] == ".")
            ):
                normalized.append(f"--aoi-wgs84={val}")
                i += 2
                continue
        normalized.append(token)
        i += 1
    return normalized


def parse_cli_args(argv: Optional[list[str]] = None) -> argparse.Namespace:
    raw_argv = list(sys.argv[1:] if argv is None else argv)
    parser = _build_arg_parser()
    return parser.parse_args(_normalize_cli_argv(raw_argv))


def main(argv: Optional[list[str]] = None) -> int:
    args = parse_cli_args(argv)
    try:
        if args.mode == "extract" and not args.output_dir:
            raise NisarGslcError(
                ERR_INVALID_AOI, "--output-dir is required when --mode extract is used."
            )
        win_vals = (args.row_start, args.row_end, args.col_start, args.col_end)
        window: Optional[Tuple[int, int, int, int]] = None
        if any(v is not None for v in win_vals):
            if any(v is None for v in win_vals):
                raise NisarGslcError(
                    ERR_INVALID_AOI,
                    "--row-start, --row-end, --col-start, and --col-end must all be provided together.",
                )
            window = (
                int(args.row_start),
                int(args.row_end),
                int(args.col_start),
                int(args.col_end),
            )
        result = run_nisar_gslc(
            mode=args.mode,
            input_path=args.input,
            frequency=args.frequency,
            polarization=args.polarization,
            output_dir=args.output_dir,
            aoi_wgs84=args.aoi_wgs84,
            max_pixels=args.max_pixels,
            allow_large=bool(args.allow_large),
            multilook_y=int(args.multilook_y),
            max_strip_bytes=int(args.max_strip_bytes),
            window=window,
        )
        if args.mode != "stream-strips":
            print(json.dumps(result, sort_keys=True))
        return 0
    except NisarGslcError as exc:
        if args.mode != "stream-strips":
            print(
                json.dumps(
                    {"ok": False, "error_code": exc.code, "message": exc.message},
                    sort_keys=True,
                )
            )
        else:
            sys.stderr.write(
                json.dumps(
                    {"ok": False, "error_code": exc.code, "message": exc.message},
                    sort_keys=True,
                )
                + "\n"
            )
            sys.stderr.flush()
        return 1
    except Exception as exc:
        err_json = json.dumps(
            {
                "ok": False,
                "error_code": ERR_MISSING_DATASET,
                "message": f"Unexpected extractor failure: {exc}",
            },
            sort_keys=True,
        )
        if args.mode != "stream-strips":
            print(err_json)
        else:
            sys.stderr.write(err_json + "\n")
            sys.stderr.flush()
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
