#!/usr/bin/env python3
"""Unit tests for src-tauri/resources/python/nisar_gslc_extract.py."""

from __future__ import annotations

import importlib.util
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

try:
    import h5py  # type: ignore
    import numpy as np  # type: ignore

    HAS_H5PY_NUMPY = True
except ImportError:
    h5py = None
    np = None
    HAS_H5PY_NUMPY = False

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT_PATH = REPO_ROOT / "src-tauri" / "resources" / "python" / "nisar_gslc_extract.py"


def _load_extractor_module():
    spec = importlib.util.spec_from_file_location("nisar_gslc_extract", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _write_synthetic_gslc_h5(
    path: Path,
    *,
    epsg: int = 32645,
    width: int = 64,
    height: int = 48,
    origin_x: float = 500_000.0,
    origin_y: float = 3_100_000.0,
    dx: float = 20.0,
    dy: float = -20.0,
    center_freq_hz: float = 1.2575e9,
    use_processed_center_freq: bool = False,
    frequency: str = "A",
    pol_data: dict | None = None,
    sensor: str = "LSAR",
    omit_track_frame: bool = False,
    granule_id: str | None = "NISAR_L2_PR_GSLC_001_172_A_042_20260112",
    include_radar_grid: bool = False,
    fill_value=None,
) -> None:
    """Create a synthetic NISAR L2 GSLC HDF5 file matching the official layout."""
    x_coords = origin_x + np.arange(width, dtype=np.float64) * dx
    y_coords = origin_y + np.arange(height, dtype=np.float64) * dy

    if pol_data is None:
        yy, xx = np.mgrid[0:height, 0:width]
        re = (xx * 0.25 - yy * 0.125 + 1.0).astype(np.float32)
        im = (-xx * 0.05 + yy * 0.30 - 0.5).astype(np.float32)
        pol_data = {"HH": (re + 1j * im).astype(np.complex64)}

    with h5py.File(str(path), "w") as h5:
        ident = h5.create_group(f"/science/{sensor}/identification")
        ident.create_dataset("zeroDopplerStartTime", data=b"2026-01-12T00:15:30.000000Z")
        ident.create_dataset("zeroDopplerEndTime", data=b"2026-01-12T00:16:00.000000Z")
        ident.create_dataset("orbitPassDirection", data=b"Ascending")
        if not omit_track_frame:
            ident.create_dataset("trackNumber", data=np.int32(172))
            ident.create_dataset("frameNumber", data=np.int32(42))
        if granule_id is not None:
            ident.create_dataset("granuleId", data=granule_id.encode("ascii"))
        ident.create_dataset("listOfFrequencies", data=np.array([frequency.encode("ascii")]))
        ident.create_dataset("productType", data=b"GSLC")

        grid = h5.create_group(f"/science/{sensor}/GSLC/grids/frequency{frequency}")
        grid.create_dataset("xCoordinates", data=x_coords)
        grid.create_dataset("yCoordinates", data=y_coords)
        grid.create_dataset("projection", data=np.int32(epsg))
        freq_name = "processedCenterFrequency" if use_processed_center_freq else "centerFrequency"
        grid.create_dataset(freq_name, data=np.float64(center_freq_hz))
        for pol, arr in pol_data.items():
            ds = grid.create_dataset(pol, data=arr, chunks=(min(16, height), min(16, width)))
            if fill_value is not None:
                ds.attrs["_FillValue"] = fill_value

        if include_radar_grid:
            rg = h5.create_group(f"/science/{sensor}/GSLC/metadata/radarGrid")
            rg.create_dataset("incidenceAngle", data=np.full((3, 5, 5), 37.5, dtype=np.float32))
            rg.create_dataset("losUnitVectorX", data=np.full((3, 5, 5), -0.60, dtype=np.float32))
            rg.create_dataset("losUnitVectorY", data=np.full((3, 5, 5), 0.12, dtype=np.float32))


def _run_cli(args: list[str]) -> tuple[int, dict]:
    proc = subprocess.run(
        [sys.executable, str(SCRIPT_PATH), *args],
        capture_output=True,
        text=True,
        check=False,
    )
    payload = json.loads(proc.stdout.strip()) if proc.stdout.strip() else {}
    return proc.returncode, payload


class PureMathUtmAndGuardTests(unittest.TestCase):
    """Tests that run without h5py/numpy to verify UTM math, projection bounds, and path guards."""

    def test_wgs84_to_utm_zone_45n_reference_point(self) -> None:
        mod = _load_extractor_module()
        easting, northing = mod._wgs84_to_utm_math(87.0, 28.0, 32645)
        self.assertAlmostEqual(easting, 500_000.0, delta=0.5)
        self.assertAlmostEqual(northing, 3_097_202.37, delta=1.0)
        self.assertTrue(mod.is_valid_utm_epsg(32645))
        self.assertTrue(mod.is_valid_utm_epsg(32718))
        self.assertFalse(mod.is_valid_utm_epsg(4326))

    def test_antimeridian_zone_1n_wraps_dlon_without_blowup(self) -> None:
        mod = _load_extractor_module()
        # UTM Zone 1N (EPSG:32601) has lon0 = -177.0; lon = +179.5 is 3.5 deg West of lon0.
        easting, northing = mod._wgs84_to_utm_math(179.5, 10.0, 32601)
        self.assertAlmostEqual(easting, 116_189.84, delta=1.0)
        self.assertAlmostEqual(northing, 1_107_450.03, delta=1.0)

    def test_asymmetric_central_meridian_parallel_sag_captured(self) -> None:
        mod = _load_extractor_module()
        # (82E, 60N, 90E, 62N) crosses lon0=87E asymmetrically (mid_lon=86E).
        # True min_y at (87E, 60N) is ~6,651,411.19 m (vs 6,651,832.74 m if lon0 is missed).
        _min_x, min_y, _max_x, _max_y = mod.wgs84_bbox_to_utm_bounds(
            (82.0, 60.0, 90.0, 62.0), 32645
        )
        self.assertLess(min_y, 6_651_420.0)

    def test_wide_global_enclosing_aoi_clamps_cleanly(self) -> None:
        mod = _load_extractor_module()
        min_x, min_y, max_x, max_y = mod.wgs84_bbox_to_utm_bounds(
            (-180.0, -80.0, 180.0, 80.0), 32645
        )
        self.assertTrue(all(math.isfinite(v) for v in (min_x, min_y, max_x, max_y)))
        self.assertLess(min_x, 500_000.0)
        self.assertGreater(max_x, 500_000.0)

    def test_width_adaptive_strip_rows_caps_peak_ram(self) -> None:
        mod = _load_extractor_module()
        self.assertEqual(mod.compute_strip_rows(1000), 512)
        self.assertEqual(mod.compute_strip_rows(120_000), 33)
        self.assertEqual(mod.compute_strip_rows(10_000_000), 1)

    def test_rejects_ancestor_symlink_unc_and_control_chars(self) -> None:
        mod = _load_extractor_module()
        with tempfile.TemporaryDirectory() as tmp:
            real_dir = Path(tmp) / "real"
            real_dir.mkdir()
            dummy = real_dir / "file.h5"
            dummy.write_bytes(b"placeholder")
            link_dir = Path(tmp) / "link_dir"
            os.symlink(real_dir, link_dir)

            with self.assertRaises(mod.NisarGslcError) as ctx:
                mod._validate_input_path(str(link_dir / "file.h5"))
            self.assertEqual(ctx.exception.code, "NISAR_GSLC_INVALID_AOI")

            with self.assertRaises(mod.NisarGslcError) as ctx_out:
                mod._validate_output_dir(str(link_dir / "nested_out"))
            self.assertEqual(ctx_out.exception.code, "NISAR_GSLC_INVALID_AOI")
            self.assertFalse((real_dir / "nested_out").exists())

            for bad in ("\\\\server\\share\\a.h5", "//server/share/a.h5", "/tmp/a\nb.h5"):
                with self.assertRaises(mod.NisarGslcError) as ctx_bad:
                    mod._validate_input_path(bad)
                self.assertEqual(ctx_bad.exception.code, "NISAR_GSLC_INVALID_AOI")

    def test_parse_cli_args_accepts_negative_western_hemisphere_aoi(self) -> None:
        mod = _load_extractor_module()
        args_mexico = mod.parse_cli_args(
            [
                "--mode",
                "inspect",
                "--input",
                "/tmp/a.h5",
                "--frequency",
                "A",
                "--polarization",
                "HH",
                "--aoi-wgs84",
                "-99.5,19.0,-98.5,20.0",
            ]
        )
        self.assertEqual(args_mexico.aoi_wgs84, "-99.5,19.0,-98.5,20.0")

        args_global_split = mod.parse_cli_args(
            [
                "--mode",
                "inspect",
                "--input",
                "/tmp/a.h5",
                "--frequency",
                "A",
                "--polarization",
                "HH",
                "--aoi-wgs84",
                "-180,-80,180,80",
            ]
        )
        self.assertEqual(args_global_split.aoi_wgs84, "-180,-80,180,80")

        args_global_eq = mod.parse_cli_args(
            [
                "--mode",
                "inspect",
                "--input",
                "/tmp/a.h5",
                "--frequency",
                "A",
                "--polarization",
                "HH",
                "--aoi-wgs84=-180,-80,180,80",
            ]
        )
        self.assertEqual(args_global_eq.aoi_wgs84, "-180,-80,180,80")


@unittest.skipUnless(HAS_H5PY_NUMPY, "h5py and numpy are required for HDF5 tests")
class NisarGslcExtractTests(unittest.TestCase):
    def test_inspect_metadata_outer_corner_origin_and_radar_grid(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            h5_path = Path(tmp) / "NISAR_L2_PR_GSLC_test.h5"
            _write_synthetic_gslc_h5(h5_path, include_radar_grid=True)
            rc, out = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                ]
            )
            self.assertEqual(rc, 0)
            self.assertTrue(out["ok"])
            self.assertEqual(out["epsg"], 32645)
            # PixelIsPoint center (500000, 3100000) -> RasterPixelIsArea outer corner (499990, 3100010)
            self.assertAlmostEqual(out["origin_x"], 499_990.0, places=6)
            self.assertAlmostEqual(out["origin_y"], 3_100_010.0, places=6)
            self.assertAlmostEqual(out["dx"], 20.0, places=6)
            self.assertAlmostEqual(out["dy"], -20.0, places=6)
            self.assertAlmostEqual(out["wavelength_m"], 0.2384035, places=5)
            self.assertEqual(out["track"], 172)
            self.assertEqual(out["frame"], 42)
            self.assertEqual(out["granule_id"], "NISAR_L2_PR_GSLC_001_172_A_042_20260112")
            self.assertAlmostEqual(out["incidence_deg"], 37.5, places=5)
            self.assertIsInstance(out["look_vector_enu"], list)
            self.assertEqual(len(out["look_vector_enu"]), 3)
            self.assertAlmostEqual(
                sum(v * v for v in out["look_vector_enu"]), 1.0, places=5
            )
            self.assertEqual(out["pass_direction"], "Ascending")
            self.assertEqual(out["acq_time_utc"], "2026-01-12T00:15:30.000000Z")
            self.assertEqual(out["width"], 64)
            self.assertEqual(out["height"], 48)

    def test_inspect_missing_track_frame_emits_null_and_processed_freq_fallback(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            h5_path = Path(tmp) / "gslc_null_track.h5"
            _write_synthetic_gslc_h5(
                h5_path,
                omit_track_frame=True,
                granule_id=None,
                use_processed_center_freq=True,
            )
            rc, out = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                ]
            )
            self.assertEqual(rc, 0, msg=str(out))
            self.assertIsNone(out["track"])
            self.assertIsNone(out["frame"])
            self.assertIsNone(out["granule_id"])
            self.assertAlmostEqual(out["wavelength_m"], 0.2384035, places=5)

    def test_extract_with_wgs84_aoi_and_wide_global_aoi(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            h5_path = Path(tmp) / "gslc_c64.h5"
            out_dir = Path(tmp) / "staging"
            yy, xx = np.mgrid[0:48, 0:64]
            expected_full = (
                (xx * 0.5 + 1.25).astype(np.float32)
                + 1j * (yy * -0.25 + 0.75).astype(np.float32)
            ).astype(np.complex64)
            _write_synthetic_gslc_h5(h5_path, pol_data={"HH": expected_full})
            rc, out = _run_cli(
                [
                    "--mode",
                    "extract",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--output-dir",
                    str(out_dir),
                    "--aoi-wgs84",
                    "87.002,28.018,87.008,28.023",
                ]
            )
            self.assertEqual(rc, 0, msg=str(out))
            self.assertTrue(out["ok"])
            self.assertLess(out["width"], 64)
            self.assertLess(out["height"], 48)
            self.assertGreater(out["width"], 0)
            self.assertGreater(out["height"], 0)

            meta_path = out_dir / "meta.json"
            bin_path = out_dir / "complex_f32.bin"
            self.assertTrue(meta_path.is_file())
            self.assertTrue(bin_path.is_file())

            meta = json.loads(meta_path.read_text(encoding="utf-8"))
            r0, r1 = meta["slice_row_start"], meta["slice_row_end"]
            c0, c1 = meta["slice_col_start"], meta["slice_col_end"]
            # Outer-corner check for sliced window
            self.assertAlmostEqual(meta["origin_x"], 500_000.0 + c0 * 20.0 - 10.0, places=6)
            self.assertAlmostEqual(meta["origin_y"], 3_100_000.0 - r0 * 20.0 + 10.0, places=6)

            expected_slice = expected_full[r0:r1, c0:c1]
            raw = bin_path.read_bytes()
            self.assertEqual(len(raw), expected_slice.size * 8)
            re0, im0 = struct.unpack("<ff", raw[:8])
            self.assertEqual(re0, float(expected_slice[0, 0].real))
            self.assertEqual(im0, float(expected_slice[0, 0].imag))

            roundtrip = np.frombuffer(raw, dtype=np.dtype("<c8")).reshape(
                (meta["height"], meta["width"])
            )
            np.testing.assert_array_equal(roundtrip, expected_slice)

            # Wide global enclosing AOI must crop cleanly to full granule
            rc_wide, out_wide = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--aoi-wgs84",
                    "-180,-80,180,80",
                ]
            )
            self.assertEqual(rc_wide, 0, msg=str(out_wide))
            self.assertEqual(out_wide["width"], 64)
            self.assertEqual(out_wide["height"], 48)

    def test_extract_structured_compound_float32_float16_and_fill_value(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            for tag, scalar_dt in (("f32", "<f4"), ("f16", "<f2")):
                h5_path = Path(tmp) / f"gslc_compound_{tag}.h5"
                out_dir = Path(tmp) / f"staging_{tag}"
                compound_dt = np.dtype([("r", scalar_dt), ("i", scalar_dt)])
                arr = np.zeros((16, 20), dtype=compound_dt)
                arr["r"] = np.arange(16 * 20, dtype=np.float32).reshape(16, 20) * 0.25
                arr["i"] = -np.arange(16 * 20, dtype=np.float32).reshape(16, 20) * 0.125
                arr[0, 0]["r"] = -999.0
                arr[0, 0]["i"] = -999.0
                fv = np.array((-999.0, -999.0), dtype=compound_dt)
                _write_synthetic_gslc_h5(
                    h5_path, width=20, height=16, pol_data={"VV": arr}, fill_value=fv
                )
                rc, out = _run_cli(
                    [
                        "--mode",
                        "extract",
                        "--input",
                        str(h5_path),
                        "--frequency",
                        "A",
                        "--polarization",
                        "VV",
                        "--output-dir",
                        str(out_dir),
                    ]
                )
                self.assertEqual(rc, 0, msg=f"{tag}: {out}")
                raw = (out_dir / "complex_f32.bin").read_bytes()
                got = np.frombuffer(raw, dtype=np.dtype("<c8")).reshape((16, 20))
                self.assertTrue(np.isnan(got[0, 0].real) and np.isnan(got[0, 0].imag))
                expected = arr["r"].astype(np.float32) + 1j * arr["i"].astype(np.float32)
                np.testing.assert_array_equal(got[1:, :], expected[1:, :])

    def test_fail_closed_south_up_grid_and_integer_compound_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            h5_su = Path(tmp) / "gslc_south_up.h5"
            _write_synthetic_gslc_h5(h5_su, dy=20.0)
            rc_su, out_su = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_su),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                ]
            )
            self.assertNotEqual(rc_su, 0)
            self.assertEqual(out_su["error_code"], "NISAR_GSLC_MISSING_DATASET")

            h5_int = Path(tmp) / "gslc_int_compound.h5"
            int_dt = np.dtype([("r", "<i2"), ("i", "<i2")])
            arr = np.zeros((8, 8), dtype=int_dt)
            _write_synthetic_gslc_h5(h5_int, width=8, height=8, pol_data={"HH": arr})
            rc_int, out_int = _run_cli(
                [
                    "--mode",
                    "extract",
                    "--input",
                    str(h5_int),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--output-dir",
                    str(Path(tmp) / "out_int"),
                ]
            )
            self.assertNotEqual(rc_int, 0)
            self.assertEqual(out_int["error_code"], "NISAR_GSLC_MISSING_DATASET")

    def test_fail_closed_cross_pol_crs_aoi_missing_oom_and_symlink(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            h5_path = Path(tmp) / "gslc_guard.h5"
            _write_synthetic_gslc_h5(h5_path, width=64, height=48)

            for cross_pol in ("HV", "VH"):
                out_dir = Path(tmp) / f"staging_{cross_pol}"
                rc, out = _run_cli(
                    [
                        "--mode",
                        "extract",
                        "--input",
                        str(h5_path),
                        "--frequency",
                        "A",
                        "--polarization",
                        cross_pol,
                        "--output-dir",
                        str(out_dir),
                    ]
                )
                self.assertNotEqual(rc, 0)
                self.assertEqual(out["error_code"], "NISAR_GSLC_POL_UNSUPPORTED")
                self.assertFalse(out_dir.exists())

            h5_wgs = Path(tmp) / "gslc_wgs84.h5"
            _write_synthetic_gslc_h5(h5_wgs, epsg=4326)
            rc_crs, out_crs = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_wgs),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                ]
            )
            self.assertNotEqual(rc_crs, 0)
            self.assertEqual(out_crs["error_code"], "NISAR_GSLC_CRS_MISMATCH")

            rc_ov, out_ov = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--aoi-wgs84",
                    "86.0,27.0,86.1,27.1",
                ]
            )
            self.assertNotEqual(rc_ov, 0)
            self.assertEqual(out_ov["error_code"], "NISAR_GSLC_LOW_OVERLAP")

            rc_bad, out_bad = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--aoi-wgs84",
                    "88.0,28.0,87.0,29.0",
                ]
            )
            self.assertNotEqual(rc_bad, 0)
            self.assertEqual(out_bad["error_code"], "NISAR_GSLC_INVALID_AOI")

            rc_freq, out_freq = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "B",
                    "--polarization",
                    "HH",
                ]
            )
            self.assertNotEqual(rc_freq, 0)
            self.assertEqual(out_freq["error_code"], "NISAR_GSLC_MISSING_DATASET")

            rc_oom, out_oom = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--max-pixels",
                    "1000",
                ]
            )
            self.assertNotEqual(rc_oom, 0)
            self.assertEqual(out_oom["error_code"], "NISAR_GSLC_OOM_GUARD")

            link_path = Path(tmp) / "symlink_gslc.h5"
            os.symlink(h5_path, link_path)
            rc_sym, out_sym = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(link_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                ]
            )
            self.assertNotEqual(rc_sym, 0)
            self.assertEqual(out_sym["error_code"], "NISAR_GSLC_INVALID_AOI")


WORKER_PATH = REPO_ROOT / "src-tauri" / "src" / "insar_mintpy_worker.py"


def _load_mintpy_worker_module():
    spec = importlib.util.spec_from_file_location("insar_mintpy_worker", WORKER_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


try:
    from osgeo import gdal as _gdal  # type: ignore

    HAS_GDAL_H5PY = HAS_H5PY_NUMPY and _gdal is not None
except ImportError:
    _gdal = None
    HAS_GDAL_H5PY = False


class NisarGslcMintpyLoaderTests(unittest.TestCase):
    """Proves NISAR GSLC mintpy_ready stacks preserve L-band WAVELENGTH and PLATFORM=NISAR."""

    def test_discover_nisar_gslc_mintpy_pairs_preserves_lband_meta_and_clip_tifs(self) -> None:
        worker = _load_mintpy_worker_module()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "mintpy_ready"
            stem = "NISAR_20260112T001530_20260124T001530_A_HHP012"
            pdir = root / stem
            pdir.mkdir(parents=True)
            (pdir / f"{stem}_unw_phase_clip.tif").write_bytes(b"stub")
            (pdir / f"{stem}_corr_clip.tif").write_bytes(b"stub")
            (pdir / f"{stem}_nisar_mintpy_meta.json").write_text(
                json.dumps(
                    {
                        "platform": "NISAR",
                        "wavelength_m": 0.2384035,
                        "epsg": 32645,
                        "utm_zone": "45N",
                        "date12": "20260112_20260124",
                        "range_looks": 2,
                        "azimuth_looks": 2,
                        "pass_direction": "ASCENDING",
                    }
                ),
                encoding="utf-8",
            )
            pairs = worker.discover_nisar_gslc_mintpy_pairs(root)
            self.assertEqual(len(pairs), 1)
            self.assertAlmostEqual(pairs[0]["wavelength_m"], 0.2384035, places=7)
            self.assertGreater(abs(pairs[0]["wavelength_m"] - 0.05546576), 0.1)
            self.assertEqual(pairs[0]["date1"], "20260112")
            self.assertEqual(pairs[0]["date2"], "20260124")
            self.assertTrue(pairs[0]["unw_phase"].name.endswith("_unw_phase_clip.tif"))
            self.assertTrue(pairs[0]["corr"].name.endswith("_corr_clip.tif"))

    @unittest.skipUnless(HAS_GDAL_H5PY, "GDAL, h5py, and numpy are required for MintPy HDF5 test")
    def test_build_mintpy_inputs_from_nisar_gslc_preserves_lband_wavelength(self) -> None:
        worker = _load_mintpy_worker_module()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "mintpy_ready"
            mintpy_dir = Path(tmp) / "mintpy"
            mintpy_dir.mkdir(parents=True)
            stem = "NISAR_20260112T001530_20260124T001530_A_HHP012"
            pdir = root / stem
            pdir.mkdir(parents=True)

            drv = _gdal.GetDriverByName("GTiff")
            lv_theta_rad = math.radians(90.0 - 38.0)
            lv_phi_rad = math.radians(168.0)
            for suffix, val in (
                ("_unw_phase_clip.tif", 1.25),
                ("_corr_clip.tif", 0.85),
                ("_lv_theta_clip.tif", lv_theta_rad),
                ("_lv_phi_clip.tif", lv_phi_rad),
            ):
                ds = drv.Create(str(pdir / f"{stem}{suffix}"), 8, 8, 1, _gdal.GDT_Float32)
                ds.SetGeoTransform([500000.0, 20.0, 0.0, 3400000.0, 0.0, -20.0])
                arr = np.full((8, 8), val, dtype=np.float32)
                if suffix in ("_lv_theta_clip.tif", "_lv_phi_clip.tif"):
                    arr[0, 0] = np.nan
                ds.GetRasterBand(1).WriteArray(arr)
                ds.FlushCache()
                ds = None

            (pdir / f"{stem}_nisar_mintpy_meta.json").write_text(
                json.dumps(
                    {
                        "platform": "NISAR",
                        "wavelength_m": 0.2384035,
                        "epsg": 32645,
                        "utm_zone": "45N",
                        "date12": "20260112-20260124",
                        "range_looks": 2,
                        "azimuth_looks": 2,
                        "pass_direction": "ASCENDING",
                        "center_line_utc": 43200.5,
                        "lv_angle_convention": "hyp3_enu_elevation_radians",
                    }
                ),
                encoding="utf-8",
            )
            worker.build_mintpy_inputs_from_nisar_gslc(mintpy_dir, root)
            ifgram_h5 = mintpy_dir / "inputs" / "ifgramStack.h5"
            geom_h5 = mintpy_dir / "inputs" / "geometryGeo.h5"
            self.assertTrue(ifgram_h5.is_file())
            self.assertTrue(geom_h5.is_file())
            with h5py.File(str(ifgram_h5), "r") as f:
                self.assertEqual(str(f.attrs["PLATFORM"]), "NISAR")
                self.assertEqual(str(f.attrs["PROCESSOR"]), "nisar")
                self.assertEqual(str(f.attrs["ORBIT_DIRECTION"]), "ASCENDING")
                self.assertAlmostEqual(float(f.attrs["CENTER_LINE_UTC"]), 43200.5, places=3)
                lam = float(f.attrs["WAVELENGTH"])
                self.assertAlmostEqual(lam, 0.2384035, places=7)
                # Zero Sentinel-1 C-band 0.05546576 m corruption.
                self.assertGreater(abs(lam - 0.05546576), 0.15)
            with h5py.File(str(geom_h5), "r") as gf:
                inc = gf["incidenceAngle"][:]
                az = gf["azimuthAngle"][:]
                self.assertTrue(np.isnan(inc[0, 0]))
                self.assertTrue(np.isnan(az[0, 0]))
                self.assertAlmostEqual(float(inc[4, 4]), 38.0, delta=1e-4)
                self.assertAlmostEqual(float(az[4, 4]), 78.0, delta=1e-4)

    def test_windows_verbatim_disk_prefix_allowed_while_unc_and_device_rejected(self) -> None:
        extract_mod = _load_extractor_module()
        self.assertEqual(
            extract_mod._strip_windows_verbatim_disk_prefix(r"\\?\C:\Users\demo\gslc.h5"),
            r"C:\Users\demo\gslc.h5",
        )
        self.assertEqual(
            extract_mod._strip_windows_verbatim_disk_prefix(r"\\?\D:/data/gslc.h5"),
            r"D:/data/gslc.h5",
        )
        # Verbatim disk prefix passes _validate_no_control_unc_or_symlink_ancestors.
        cleaned = extract_mod._validate_no_control_unc_or_symlink_ancestors(
            r"\\?\C:\Users\demo\gslc.h5", "Input HDF5"
        )
        self.assertFalse(str(cleaned).startswith("\\\\?\\"))
        for bad in (
            r"\\?\UNC\server\share\gslc.h5",
            r"\\.\PhysicalDrive0",
            r"\\server\share\gslc.h5",
            "//server/share/gslc.h5",
        ):
            with self.assertRaises(extract_mod.NisarGslcError) as ctx:
                extract_mod._validate_no_control_unc_or_symlink_ancestors(bad, "Input HDF5")
            self.assertEqual(ctx.exception.code, extract_mod.ERR_INVALID_AOI)

    def test_discover_depth2_appledouble_filter_and_hyphen_date12(self) -> None:
        worker = _load_mintpy_worker_module()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "ws"
            stem = "NISAR_20260112_20260124"
            pdir = root / "interferograms" / stem
            pdir.mkdir(parents=True)
            (pdir / f"{stem}_unw_phase_clip.tif").write_bytes(b"stub")
            (pdir / f"{stem}_corr_clip.tif").write_bytes(b"stub")
            # AppleDouble sidecars must be ignored.
            (pdir / f"._{stem}_nisar_mintpy_meta.json").write_bytes(b"\x00\x05\x16\x07garbage")
            (pdir / f"._{stem}_unw_phase_clip.tif.rsc").write_bytes(b"\x00\x05\x16\x07garbage")
            (pdir / f"{stem}_nisar_mintpy_meta.json").write_text(
                json.dumps(
                    {
                        "platform": "NISAR",
                        "wavelength_m": 0.2384035,
                        "epsg": 32645,
                        "date12": "20260112-20260124",
                        "pass_direction": "DESCENDING",
                        "center_line_utc": 12345.0,
                    }
                ),
                encoding="utf-8",
            )
            pairs = worker.discover_nisar_gslc_mintpy_pairs(root)
            self.assertEqual(len(pairs), 1)
            self.assertEqual(pairs[0]["date1"], "20260112")
            self.assertEqual(pairs[0]["date2"], "20260124")
            self.assertEqual(pairs[0]["pass_direction"], "DESCENDING")
            self.assertAlmostEqual(pairs[0]["center_line_utc"], 12345.0, places=3)

    @unittest.skipUnless(HAS_GDAL_H5PY, "GDAL, h5py, and numpy are required for cross-pair checks")
    def test_build_mintpy_inputs_rejects_mixed_epsg_orbit_or_wavelength(self) -> None:
        worker = _load_mintpy_worker_module()

        def _make_pair(root: Path, stem: str, epsg: int, pass_dir: str, lam: float) -> None:
            pdir = root / stem
            pdir.mkdir(parents=True)
            drv = _gdal.GetDriverByName("GTiff")
            for suffix, val in (("_unw_phase_clip.tif", 1.0), ("_corr_clip.tif", 0.8)):
                ds = drv.Create(str(pdir / f"{stem}{suffix}"), 4, 4, 1, _gdal.GDT_Float32)
                ds.SetGeoTransform([500000.0, 20.0, 0.0, 3400000.0, 0.0, -20.0])
                ds.GetRasterBand(1).WriteArray(np.full((4, 4), val, dtype=np.float32))
                ds.FlushCache()
                ds = None
            (pdir / f"{stem}_nisar_mintpy_meta.json").write_text(
                json.dumps(
                    {
                        "platform": "NISAR",
                        "wavelength_m": lam,
                        "epsg": epsg,
                        "date12": "20260112-20260124",
                        "pass_direction": pass_dir,
                    }
                ),
                encoding="utf-8",
            )

        cases = [
            ("mixed_utm", (32645, "ASCENDING", 0.2384), (32646, "ASCENDING", 0.2384), "NISAR_GSLC_MIXED_UTM"),
            ("mixed_orbit", (32645, "ASCENDING", 0.2384), (32645, "DESCENDING", 0.2384), "NISAR_GSLC_MIXED_ORBIT_DIRECTION"),
            ("mixed_lam", (32645, "ASCENDING", 0.2384), (32645, "ASCENDING", 0.0937), "NISAR_GSLC_MIXED_WAVELENGTH"),
        ]
        for label, p1, p2, expected_code in cases:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp) / label
                mintpy_dir = Path(tmp) / "mintpy"
                mintpy_dir.mkdir(parents=True)
                _make_pair(root, "NISAR_20260101_20260113", *p1)
                _make_pair(root, "NISAR_20260113_20260125", *p2)
                with self.assertRaises(worker.WorkerError) as ctx:
                    worker.build_mintpy_inputs_from_nisar_gslc(mintpy_dir, root)
                self.assertEqual(ctx.exception.code, expected_code)

    def test_discover_isolates_foreign_or_stale_aligned_dir_and_prevents_duplicates(self) -> None:
        worker = _load_mintpy_worker_module()

        def _write_stub_pair(parent: Path, stem: str, date12: str) -> None:
            pdir = parent / stem
            pdir.mkdir(parents=True, exist_ok=True)
            (pdir / f"{stem}_unw_phase_clip.tif").write_bytes(b"stub")
            (pdir / f"{stem}_corr_clip.tif").write_bytes(b"stub")
            (pdir / f"{stem}_nisar_mintpy_meta.json").write_text(
                json.dumps(
                    {
                        "platform": "NISAR",
                        "wavelength_m": 0.2384035,
                        "epsg": 32645,
                        "date12": date12,
                        "pass_direction": "ASCENDING",
                    }
                ),
                encoding="utf-8",
            )

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "mintpy_ready"
            foreign_src = Path(tmp) / "other_stack"
            foreign_src.mkdir(parents=True)
            cur_stem = "NISAR_20260112_20260124"
            foreign_stem = "NISAR_20250101_20250113"
            _write_stub_pair(root, cur_stem, "20260112_20260124")
            # Populate aligned/ with both a foreign pair AND a duplicate of the current pair.
            aligned = root / "aligned"
            _write_stub_pair(aligned, foreign_stem, "20250101_20250113")
            _write_stub_pair(aligned, cur_stem, "20260112_20260124")

            # 1. Foreign source_input_dir in aligned/clip_manifest.json -> aligned/ MUST be ignored.
            (aligned / "clip_manifest.json").write_text(
                json.dumps(
                    {
                        "source_kind": "nisar_gslc",
                        "source_input_dir": str(foreign_src.resolve()),
                    }
                ),
                encoding="utf-8",
            )
            pairs_foreign = worker.discover_nisar_gslc_mintpy_pairs(root)
            self.assertEqual([p["pair_stem"] for p in pairs_foreign], [cur_stem])
            self.assertEqual(pairs_foreign[0]["pair_dir"], root / cur_stem)

            # 2. Wrong source_kind (hyp3) -> aligned/ MUST be ignored.
            (aligned / "clip_manifest.json").write_text(
                json.dumps(
                    {
                        "source_kind": "hyp3",
                        "source_input_dir": str(root.resolve()),
                    }
                ),
                encoding="utf-8",
            )
            pairs_hyp3 = worker.discover_nisar_gslc_mintpy_pairs(root)
            self.assertEqual([p["pair_stem"] for p in pairs_hyp3], [cur_stem])
            self.assertEqual(pairs_hyp3[0]["pair_dir"], root / cur_stem)

            # 3. Missing clip_manifest.json -> aligned/ MUST be ignored.
            (aligned / "clip_manifest.json").unlink()
            pairs_no_manifest = worker.discover_nisar_gslc_mintpy_pairs(root)
            self.assertEqual([p["pair_stem"] for p in pairs_no_manifest], [cur_stem])
            self.assertEqual(pairs_no_manifest[0]["pair_dir"], root / cur_stem)

            # 4. Matching nisar_gslc clip_manifest.json -> select ONLY aligned/ (zero root duplicates).
            (aligned / "clip_manifest.json").write_text(
                json.dumps(
                    {
                        "source_kind": "nisar_gslc",
                        "source_input_dir": str(root.resolve()),
                    }
                ),
                encoding="utf-8",
            )
            pairs_aligned = worker.discover_nisar_gslc_mintpy_pairs(root)
            self.assertEqual(
                sorted(p["pair_stem"] for p in pairs_aligned),
                sorted([foreign_stem, cur_stem]),
            )
            self.assertTrue(all(p["pair_dir"].parent == aligned for p in pairs_aligned))


class NisarGslcStreamStripsTests(unittest.TestCase):
    """Tests for chunk-aligned HDF5 strip streaming (--mode stream-strips)."""

    def test_compute_chunk_aligned_strip_rows_alignment_and_32mib_cap(self) -> None:
        mod = _load_extractor_module()
        # width=1024 -> 8 KiB/row; 32 MiB -> max 4096 rows; chunk_h=512, ml_y=3 -> lcm=1536 -> 3072 rows
        self.assertEqual(
            mod.compute_chunk_aligned_strip_rows(1024, 512, multilook_y=3),
            3072,
        )
        # width=24000 -> 192 KiB/row; 32 MiB -> max 174 rows; chunk_h=512 > 174, ml_y=2 -> 174 rows (2*87)
        rows_24k = mod.compute_chunk_aligned_strip_rows(24_000, 512, multilook_y=2)
        self.assertEqual(rows_24k % 2, 0)
        self.assertLessEqual(rows_24k * 24_000 * 8, 32 * 1024 * 1024)
        # Narrow custom strip byte budget: 64 KiB cap with width=256 (2 KiB/row -> max 32 rows)
        rows_cap = mod.compute_chunk_aligned_strip_rows(
            256, 16, multilook_y=2, max_strip_bytes=64 * 1024
        )
        self.assertEqual(rows_cap, 32)
        self.assertLessEqual(rows_cap * 256 * 8, 64 * 1024)

    @staticmethod
    def _parse_stream_bytes(raw: bytes) -> tuple[dict, list[tuple[int, int, int, bytes]], tuple[int, int]]:
        pos = 0
        assert raw[:8] == b"EOGSLC01", f"bad magic: {raw[:8]!r}"
        pos += 8
        ftype, meta_len = struct.unpack_from("<BI", raw, pos)
        pos += 5
        assert ftype == 0x01
        meta = json.loads(raw[pos : pos + meta_len].decode("utf-8"))
        pos += meta_len

        strips: list[tuple[int, int, int, bytes]] = []
        eof_info: tuple[int, int] | None = None
        while pos < len(raw):
            ftype = raw[pos]
            pos += 1
            if ftype == 0x02:
                rel_r, nr, nc, plen = struct.unpack_from("<IIII", raw, pos)
                pos += 16
                payload = raw[pos : pos + plen]
                assert len(payload) == plen
                pos += plen
                strips.append((rel_r, nr, nc, payload))
            elif ftype == 0x03:
                tot_rows, tot_bytes = struct.unpack_from("<IQ", raw, pos)
                pos += 12
                eof_info = (tot_rows, tot_bytes)
                break
            else:
                raise AssertionError(f"unexpected frame type: {ftype:#x}")
        assert eof_info is not None and pos == len(raw)
        return meta, strips, eof_info

    @unittest.skipUnless(HAS_H5PY_NUMPY, "h5py and numpy are required for HDF5 stream tests")
    def test_stream_strips_cli_chunk_aligned_window_compound_and_fill_value(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            h5_path = Path(tmp) / "gslc_stream.h5"
            w, h = 96, 80
            compound_dt = np.dtype([("r", "<f4"), ("i", "<f4")])
            arr = np.zeros((h, w), dtype=compound_dt)
            yy, xx = np.mgrid[0:h, 0:w]
            arr["r"] = (xx * 0.25 + yy * 0.5).astype(np.float32)
            arr["i"] = (-xx * 0.125 + yy * 0.75).astype(np.float32)
            arr[12, 18]["r"] = -9999.0
            arr[12, 18]["i"] = -9999.0
            fv = np.array((-9999.0, -9999.0), dtype=compound_dt)
            _write_synthetic_gslc_h5(
                h5_path, width=w, height=h, pol_data={"HH": arr}, fill_value=fv
            )

            # Inspect with --allow-large bypasses tiny --max-pixels cap.
            rc_allow, out_allow = _run_cli(
                [
                    "--mode",
                    "inspect",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--max-pixels",
                    "100",
                    "--allow-large",
                ]
            )
            self.assertEqual(rc_allow, 0, msg=str(out_allow))
            self.assertEqual(out_allow["width"], w)
            self.assertEqual(out_allow["chunk_shape"], [16, 16])

            # Stream subwindow [8:72, 10:90] (64x80) with max_strip_bytes=64KiB and multilook_y=2.
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "--mode",
                    "stream-strips",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--multilook-y",
                    "2",
                    "--max-strip-bytes",
                    str(64 * 1024),
                    "--row-start",
                    "8",
                    "--row-end",
                    "72",
                    "--col-start",
                    "10",
                    "--col-end",
                    "90",
                ],
                capture_output=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr.decode("utf-8", errors="replace"))
            meta, strips, (tot_rows, tot_bytes) = self._parse_stream_bytes(proc.stdout)
            self.assertEqual(meta["mode"], "stream-strips")
            self.assertEqual((meta["width"], meta["height"]), (80, 64))
            self.assertEqual((tot_rows, tot_bytes), (64, 64 * 80 * 8))
            self.assertGreaterEqual(len(strips), 1)
            for _rel_r, nr, nc, payload in strips:
                self.assertEqual(nc, 80)
                self.assertLessEqual(len(payload), 64 * 1024)
                self.assertEqual(len(payload), nr * nc * 8)

            # Reconstruct and verify pixel-exact equality + _FillValue -> NaN masking.
            joined = b"".join(p for _, _, _, p in strips)
            got = np.frombuffer(joined, dtype=np.dtype("<c8")).reshape((64, 80))
            self.assertTrue(np.isnan(got[12 - 8, 18 - 10].real))
            self.assertTrue(np.isnan(got[12 - 8, 18 - 10].imag))
            exp_slice = arr[8:72, 10:90]
            exp = exp_slice["r"] + 1j * exp_slice["i"]
            mask = np.ones((64, 80), dtype=bool)
            mask[12 - 8, 18 - 10] = False
            np.testing.assert_array_equal(got[mask], exp[mask])

            # Symlink rejection in stream-strips mode fails closed before emitting magic.
            link_path = Path(tmp) / "sym.h5"
            os.symlink(h5_path, link_path)
            proc_sym = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "--mode",
                    "stream-strips",
                    "--input",
                    str(link_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                ],
                capture_output=True,
                check=False,
            )
            self.assertNotEqual(proc_sym.returncode, 0)
            self.assertFalse(proc_sym.stdout.startswith(b"EOGSLC01"))
            err_payload = json.loads(proc_sym.stderr.decode("utf-8").strip())
            self.assertEqual(err_payload["error_code"], "NISAR_GSLC_INVALID_AOI")

    @unittest.skipUnless(HAS_H5PY_NUMPY, "h5py and numpy are required for HDF5 1D FillValue test")
    def test_extract_and_stream_mask_1d_shape1_compound_fill_value_under_numpy2(self) -> None:
        """Regression test for F-05: 1-element shape=(1,) compound _FillValue under NumPy 2.x."""
        with tempfile.TemporaryDirectory() as tmp:
            h5_path = Path(tmp) / "gslc_1d_fv.h5"
            w, h = 24, 16
            compound_dt = np.dtype([("r", "<f4"), ("i", "<f4")])
            arr = np.zeros((h, w), dtype=compound_dt)
            arr["r"] = 2.0
            arr["i"] = -1.0
            arr[3, 5]["r"] = -9999.0
            arr[3, 5]["i"] = -9999.0
            # Explicit 1D shape=(1,) compound _FillValue attribute (common in ISCE3/netCDF4 HDF5).
            fv_1d = np.array([(-9999.0, -9999.0)], dtype=compound_dt)
            self.assertEqual(fv_1d.shape, (1,))
            _write_synthetic_gslc_h5(
                h5_path, width=w, height=h, pol_data={"HH": arr}, fill_value=fv_1d
            )

            # 1. Verify stream-strips masks (-9999, -9999) to (NaN, NaN).
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "--mode",
                    "stream-strips",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                ],
                capture_output=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, msg=proc.stderr.decode("utf-8", errors="replace"))
            _meta, strips, _eof = self._parse_stream_bytes(proc.stdout)
            got = np.frombuffer(b"".join(p for _, _, _, p in strips), dtype=np.dtype("<c8")).reshape(
                (h, w)
            )
            self.assertTrue(np.isnan(got[3, 5].real) and np.isnan(got[3, 5].imag))
            self.assertEqual(complex(got[0, 0]), complex(2.0, -1.0))

            # 2. Verify extract mode also masks (-9999, -9999) to (NaN, NaN).
            out_dir = Path(tmp) / "out_extract"
            rc, out = _run_cli(
                [
                    "--mode",
                    "extract",
                    "--input",
                    str(h5_path),
                    "--frequency",
                    "A",
                    "--polarization",
                    "HH",
                    "--output-dir",
                    str(out_dir),
                ]
            )
            self.assertEqual(rc, 0, msg=str(out))
            got_ext = np.frombuffer(
                (out_dir / "complex_f32.bin").read_bytes(), dtype=np.dtype("<c8")
            ).reshape((h, w))
            self.assertTrue(np.isnan(got_ext[3, 5].real) and np.isnan(got_ext[3, 5].imag))
            self.assertEqual(complex(got_ext[0, 0]), complex(2.0, -1.0))


if __name__ == "__main__":
    unittest.main()
