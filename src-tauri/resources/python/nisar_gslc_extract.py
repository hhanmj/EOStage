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
import sys
from typing import Any, Optional, Tuple

SPEED_OF_LIGHT_M_S = 299792458.0
ALLOWED_FREQUENCIES = ("A", "B")
ALLOWED_COPOL = ("HH", "VV")
DEFAULT_MAX_PIXELS = 64_000_000
STRIP_ROWS = 512

ERR_CRS_MISMATCH = "NISAR_GSLC_CRS_MISMATCH"
ERR_POL_UNSUPPORTED = "NISAR_GSLC_POL_UNSUPPORTED"
ERR_LOW_OVERLAP = "NISAR_GSLC_LOW_OVERLAP"
ERR_MISSING_DATASET = "NISAR_GSLC_MISSING_DATASET"
ERR_INVALID_AOI = "NISAR_GSLC_INVALID_AOI"
ERR_OOM_GUARD = "NISAR_GSLC_OOM_GUARD"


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


def _wgs84_to_utm_math(lon_deg: float, lat_deg: float, epsg: int) -> Tuple[float, float]:
    """Pure-math WGS84 (EPSG:4326) to UTM Transverse Mercator fallback."""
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

    a = 6378137.0
    f = 1.0 / 298.257223563
    e2 = f * (2.0 - f)
    ep2 = e2 / (1.0 - e2)
    k0 = 0.9996

    lat = math.radians(lat_deg)
    lon = math.radians(lon_deg)
    lon0 = math.radians((zone - 1) * 6.0 - 180.0 + 3.0)

    sin_lat = math.sin(lat)
    cos_lat = math.cos(lat)
    tan_lat = math.tan(lat)

    n = a / math.sqrt(1.0 - e2 * sin_lat * sin_lat)
    t = tan_lat * tan_lat
    c = ep2 * cos_lat * cos_lat
    a_term = cos_lat * (lon - lon0)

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


def wgs84_bbox_to_utm_bounds(
    bbox: Tuple[float, float, float, float], epsg: int
) -> Tuple[float, float, float, float]:
    """Convert WGS84 (west, south, east, north) to UTM (min_x, min_y, max_x, max_y)."""
    west, south, east, north = bbox
    mid_lon = 0.5 * (west + east)
    mid_lat = 0.5 * (south + north)
    sample_pts = [
        (west, south),
        (east, south),
        (east, north),
        (west, north),
        (mid_lon, south),
        (mid_lon, north),
        (west, mid_lat),
        (east, mid_lat),
    ]

    transformer = None
    try:
        import pyproj  # type: ignore

        transformer = pyproj.Transformer.from_crs(
            "EPSG:4326", f"EPSG:{epsg}", always_xy=True
        )
    except Exception:
        transformer = None

    xs = []
    ys = []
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

    if not all(math.isfinite(v) for v in xs + ys):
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


def _validate_input_path(raw_path: str) -> Path:
    if not raw_path or not raw_path.strip():
        raise NisarGslcError(ERR_INVALID_AOI, "Input HDF5 path is empty.")
    path = Path(raw_path)
    if ".." in path.parts:
        raise NisarGslcError(
            ERR_INVALID_AOI, "Input HDF5 path must not contain parent traversal ('..')."
        )
    if os.path.islink(raw_path):
        raise NisarGslcError(
            ERR_INVALID_AOI, "Symlink input HDF5 files are rejected for safety."
        )
    if not path.is_file():
        raise NisarGslcError(
            ERR_MISSING_DATASET, f"Input HDF5 file does not exist: {raw_path}"
        )
    return path


def _validate_output_dir(raw_dir: str) -> Path:
    if not raw_dir or not raw_dir.strip():
        raise NisarGslcError(ERR_INVALID_AOI, "Output directory path is empty.")
    out_dir = Path(raw_dir)
    if ".." in out_dir.parts:
        raise NisarGslcError(
            ERR_INVALID_AOI,
            "Output directory must not contain parent traversal ('..').",
        )
    if os.path.islink(raw_dir):
        raise NisarGslcError(
            ERR_INVALID_AOI, "Symlink output directory is rejected for safety."
        )
    out_dir.mkdir(parents=True, exist_ok=True)
    if os.path.islink(str(out_dir)):
        raise NisarGslcError(
            ERR_INVALID_AOI, "Symlink output directory is rejected for safety."
        )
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


def _atomic_write_json(out_dir: Path, filename: str, payload: dict[str, Any]) -> Path:
    target = out_dir / filename
    _assert_inside_output_dir(out_dir, target)
    tmp_path = out_dir / f".{filename}.{os.getpid()}.tmp"
    _assert_inside_output_dir(out_dir, tmp_path)
    try:
        with open(tmp_path, "w", encoding="utf-8") as fh:
            json.dump(payload, fh, indent=2, sort_keys=True)
            fh.write("\n")
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp_path, target)
    except Exception:
        if tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError:
                pass
        raise
    return target


def _slab_to_complex64_le(slab: Any, np_mod: Any) -> Any:
    dt = slab.dtype
    if np_mod.issubdtype(dt, np_mod.complexfloating):
        return np_mod.ascontiguousarray(slab, dtype=np_mod.dtype("<c8"))
    if dt.names and len(dt.names) == 2:
        names_lower = {name.lower(): name for name in dt.names}
        if "r" in names_lower and "i" in names_lower:
            r_field, i_field = names_lower["r"], names_lower["i"]
        elif "real" in names_lower and "imag" in names_lower:
            r_field, i_field = names_lower["real"], names_lower["imag"]
        else:
            r_field, i_field = dt.names[0], dt.names[1]
        out = np_mod.empty(slab.shape + (2,), dtype=np_mod.dtype("<f4"))
        out[..., 0] = slab[r_field].astype(np_mod.dtype("<f4"), copy=False)
        out[..., 1] = slab[i_field].astype(np_mod.dtype("<f4"), copy=False)
        return np_mod.ascontiguousarray(out)
    raise NisarGslcError(
        ERR_MISSING_DATASET, f"Unsupported GSLC complex dataset dtype: {dt}"
    )


def _compute_axis_window(
    coords: Any, vmin: float, vmax: float, np_mod: Any
) -> Tuple[int, int]:
    mask = (coords >= vmin) & (coords <= vmax)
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


def run_nisar_gslc(
    mode: str,
    input_path: str,
    frequency: str,
    polarization: str,
    output_dir: Optional[str] = None,
    aoi_wgs84: Optional[str] = None,
    max_pixels: Optional[int] = DEFAULT_MAX_PIXELS,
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

    h5_path = _validate_input_path(input_path)
    aoi_bbox = parse_aoi_wgs84(aoi_wgs84)
    out_dir_path = _validate_output_dir(output_dir) if mode == "extract" else None

    try:
        import h5py  # type: ignore
        import numpy as np  # type: ignore
    except ImportError as exc:
        raise NisarGslcError(
            ERR_MISSING_DATASET,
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
        track = (
            _decode_scalar_int(ident["trackNumber"][()], "trackNumber")
            if "trackNumber" in ident
            else 0
        )
        frame = (
            _decode_scalar_int(ident["frameNumber"][()], "frameNumber")
            if "frameNumber" in ident
            else 0
        )

        grid_path = f"GSLC/grids/frequency{freq}"
        if grid_path not in sensor_grp:
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                f"Missing GSLC frequency group '/science/{sensor}/{grid_path}'.",
            )
        grid = sensor_grp[grid_path]

        epsg = _read_epsg(grid)
        for req_name in ("xCoordinates", "yCoordinates", "centerFrequency"):
            if req_name not in grid:
                raise NisarGslcError(
                    ERR_MISSING_DATASET,
                    f"Missing required GSLC grid dataset '{req_name}'.",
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
                ERR_MISSING_DATASET, "xCoordinates and yCoordinates must be 1D arrays with >= 2 elements."
            )
        dx = float(x_coords[1] - x_coords[0])
        dy = float(y_coords[1] - y_coords[0])
        if not (math.isfinite(dx) and math.isfinite(dy) and dx != 0.0 and dy != 0.0):
            raise NisarGslcError(
                ERR_MISSING_DATASET, "GSLC grid spacing dx/dy must be finite and non-zero."
            )

        center_freq_hz = _decode_scalar_float(grid["centerFrequency"][()], "centerFrequency")
        if center_freq_hz <= 0.0:
            raise NisarGslcError(
                ERR_MISSING_DATASET, "centerFrequency must be strictly positive."
            )
        wavelength_m = SPEED_OF_LIGHT_M_S / center_freq_hz

        dset = grid[pol]
        if dset.ndim != 2 or dset.shape != (y_coords.size, x_coords.size):
            raise NisarGslcError(
                ERR_MISSING_DATASET,
                f"Dataset '{pol}' shape {dset.shape} does not match coordinate grid ({y_coords.size}, {x_coords.size}).",
            )

        full_height, full_width = int(y_coords.size), int(x_coords.size)
        if aoi_bbox is not None:
            min_x, min_y, max_x, max_y = wgs84_bbox_to_utm_bounds(aoi_bbox, epsg)
            col_start, col_end = _compute_axis_window(x_coords, min_x, max_x, np)
            row_start, row_end = _compute_axis_window(y_coords, min_y, max_y, np)
        else:
            row_start, row_end = 0, full_height
            col_start, col_end = 0, full_width

        width = col_end - col_start
        height = row_end - row_start
        if width <= 0 or height <= 0:
            raise NisarGslcError(
                ERR_LOW_OVERLAP, "Computed GSLC slice window is empty."
            )
        if max_pixels is not None and (width * height) > max_pixels:
            raise NisarGslcError(
                ERR_OOM_GUARD,
                f"Requested slice {width}x{height} ({width * height} px) exceeds --max-pixels cap ({max_pixels}).",
            )

        meta: dict[str, Any] = {
            "ok": True,
            "mode": mode,
            "sensor": sensor,
            "product_type": product_type,
            "epsg": epsg,
            "origin_x": float(x_coords[col_start]),
            "origin_y": float(y_coords[row_start]),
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
            "wavelength_m": wavelength_m,
            "center_frequency_hz": center_freq_hz,
            "pass_direction": pass_dir,
            "track": track,
            "frame": frame,
            "frequency": freq,
            "polarization": pol,
            "acq_time_utc": z_start,
            "zero_doppler_start_time": z_start,
            "zero_doppler_end_time": z_end,
            "dtype": str(dset.dtype),
        }

        if mode == "extract":
            assert out_dir_path is not None
            bin_target = out_dir_path / "complex_f32.bin"
            _assert_inside_output_dir(out_dir_path, bin_target)
            tmp_bin = out_dir_path / f".complex_f32.bin.{os.getpid()}.tmp"
            _assert_inside_output_dir(out_dir_path, tmp_bin)
            bytes_written = 0
            try:
                with open(tmp_bin, "wb") as fh:
                    for r0 in range(row_start, row_end, STRIP_ROWS):
                        r1 = min(r0 + STRIP_ROWS, row_end)
                        slab = dset[r0:r1, col_start:col_end]
                        packed = _slab_to_complex64_le(slab, np)
                        raw_bytes = packed.tobytes()
                        fh.write(raw_bytes)
                        bytes_written += len(raw_bytes)
                    fh.flush()
                    os.fsync(fh.fileno())
                expected_bytes = width * height * 8
                if bytes_written != expected_bytes:
                    raise NisarGslcError(
                        ERR_MISSING_DATASET,
                        f"Binary size mismatch: wrote {bytes_written} bytes, expected {expected_bytes}.",
                    )
                os.replace(tmp_bin, bin_target)
            except Exception:
                if tmp_bin.exists():
                    try:
                        tmp_bin.unlink()
                    except OSError:
                        pass
                raise

            meta["complex_bin_path"] = str(bin_target)
            meta["meta_json_path"] = str(out_dir_path / "meta.json")
            _atomic_write_json(out_dir_path, "meta.json", meta)

        return meta


def _build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Read-only NISAR L2 GSLC HDF5 inspector and hyperslab extractor."
    )
    parser.add_argument("--mode", required=True, choices=("inspect", "extract"))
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
        help="Maximum allowed pixel count (W * H) for OOM guard",
    )
    return parser


def main(argv: Optional[list[str]] = None) -> int:
    parser = _build_arg_parser()
    args = parser.parse_args(argv)
    try:
        if args.mode == "extract" and not args.output_dir:
            raise NisarGslcError(
                ERR_INVALID_AOI, "--output-dir is required when --mode extract is used."
            )
        result = run_nisar_gslc(
            mode=args.mode,
            input_path=args.input,
            frequency=args.frequency,
            polarization=args.polarization,
            output_dir=args.output_dir,
            aoi_wgs84=args.aoi_wgs84,
            max_pixels=args.max_pixels,
        )
        print(json.dumps(result, sort_keys=True))
        return 0
    except NisarGslcError as exc:
        print(
            json.dumps(
                {"ok": False, "error_code": exc.code, "message": exc.message},
                sort_keys=True,
            )
        )
        return 1
    except Exception as exc:
        print(
            json.dumps(
                {
                    "ok": False,
                    "error_code": ERR_MISSING_DATASET,
                    "message": f"Unexpected extractor failure: {exc}",
                },
                sort_keys=True,
            )
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
