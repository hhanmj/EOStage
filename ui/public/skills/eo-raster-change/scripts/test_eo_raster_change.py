#!/usr/bin/env python3
"""Offline unit tests for eo_raster_change.py (stdlib/NumPy core always runs)."""

from __future__ import annotations

import json
import math
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import eo_raster_change as erc

try:
    import numpy as np
except ImportError:
    np = None  # type: ignore[assignment]


class TestEoRasterChangeCore(unittest.TestCase):
    def test_sentinel2_pb04_calibration_exact_and_no_double_apply(self) -> None:
        dn = [1000.0, 3500.0, 6000.0, 0.0]
        refl = erc.calibrate_reflectance_array(dn, sensor="sentinel2_l2a_pb04", nodata=0.0)
        vals = refl.tolist() if hasattr(refl, "tolist") else refl
        self.assertAlmostEqual(vals[0], 0.0, places=6)
        self.assertAlmostEqual(vals[1], 0.25, places=6)
        self.assertAlmostEqual(vals[2], 0.50, places=6)
        self.assertTrue(math.isnan(vals[3]))

        # Float reflectance passed to DN preset must fail closed.
        with self.assertRaises(erc.RasterChangeError) as ctx:
            erc.calibrate_reflectance_array([0.05, 0.25, 0.75], sensor="sentinel2_l2a_pb04")
        self.assertEqual(ctx.exception.rule_id, "PHY-OPT-001")

    @unittest.skipIf(np is None, "numpy not installed")
    def test_integer_dn_low_shadow_block_does_not_false_positive(self) -> None:
        dark_block = np.array([[0, 1], [1, 0]], dtype=np.uint16)
        cal = erc.calibrate_reflectance_array(dark_block, sensor="sentinel2_l2a_pb04", nodata=0)
        self.assertTrue(np.isnan(cal[0, 0]))
        self.assertAlmostEqual(float(cal[0, 1]), (1.0 - 1000.0) / 10000.0, places=6)

    def test_landsat_c2_l2_calibration_exact(self) -> None:
        refl = erc.calibrate_reflectance_array([10000.0, 20000.0], sensor="landsat_c2_l2")
        vals = refl.tolist() if hasattr(refl, "tolist") else refl
        self.assertAlmostEqual(vals[0], 0.075, places=6)
        self.assertAlmostEqual(vals[1], 0.35, places=6)

        with self.assertRaises(erc.RasterChangeError) as ctx:
            erc.calibrate_reflectance_array([0.1, 0.4, 0.8], sensor="landsat_c2_l2")
        self.assertEqual(ctx.exception.rule_id, "PHY-OPT-001")

    def test_reflectance_ready_rejects_unscaled_dn(self) -> None:
        with self.assertRaises(erc.RasterChangeError) as ctx:
            erc.calibrate_reflectance_array([1000.0, 5000.0], sensor="reflectance_ready")
        self.assertEqual(ctx.exception.rule_id, "PHY-OPT-001")

    def test_ndvi_preserves_zero_and_masks_zero_denominator(self) -> None:
        nir = [0.6, 0.2, 0.0, float("nan")]
        red = [0.2, 0.2, 0.0, 0.3]
        ndvi = erc.compute_normalized_difference(nir, red, nodata_out=-9999.0)
        vals = ndvi.tolist() if hasattr(ndvi, "tolist") else ndvi
        self.assertAlmostEqual(vals[0], 0.5, places=6)
        self.assertAlmostEqual(vals[1], 0.0, places=6)
        self.assertEqual(vals[2], -9999.0)
        self.assertEqual(vals[3], -9999.0)

    def test_grid_alignment_rejects_crs_shape_transform_mismatch(self) -> None:
        tf = (10.0, 0.0, 500000.0, 0.0, -10.0, 4400000.0)
        erc.verify_grid_alignment("EPSG:32650", tf, (100, 100), "EPSG:32650", tf, (100, 100))

        with self.assertRaises(erc.RasterChangeError) as c1:
            erc.verify_grid_alignment("EPSG:32650", tf, (100, 100), "EPSG:32651", tf, (100, 100))
        self.assertEqual(c1.exception.rule_id, "PHY-CRS-004")

        with self.assertRaises(erc.RasterChangeError) as c2:
            erc.verify_grid_alignment("EPSG:32650", tf, (100, 100), "EPSG:32650", tf, (100, 101))
        self.assertEqual(c2.exception.rule_id, "PHY-CRS-004")

        tf_shift = (10.0, 0.0, 500000.5, 0.0, -10.0, 4400000.0)
        with self.assertRaises(erc.RasterChangeError) as c3:
            erc.verify_grid_alignment("EPSG:32650", tf, (100, 100), "EPSG:32650", tf_shift, (100, 100))
        self.assertEqual(c3.exception.rule_id, "PHY-CRS-004")

    def test_streaming_change_stats_exact_mutual_valid_fraction(self) -> None:
        w1 = [-0.4, -0.35, -9999.0, -9999.0, 0.0]
        w2 = [-9999.0, -9999.0, 0.02, -0.01, -9999.0]
        w3 = [-0.38, -0.3, 0.01, float("nan"), -9999.0]
        summary = erc.summarize_change_streaming([w1, w2, w3], k_sigma=2.0, nodata=-9999.0)
        self.assertEqual(summary["total_pixels"], 15)
        self.assertEqual(summary["valid_pixels"], 8)
        self.assertAlmostEqual(summary["mutual_valid_fraction"], 8 / 15, places=5)
        self.assertEqual(summary["zero_count"], 1)
        self.assertIsNotNone(summary["otsu_threshold"])
        self.assertTrue(-0.35 < summary["otsu_threshold"] < 0.05)
        self.assertEqual(len(summary["threshold_sensitivity"]), 3)

        # Must match single-pass flat computation identically
        flat = erc.summarize_change_array(w1 + w2 + w3, k_sigma=2.0, nodata=-9999.0)
        self.assertAlmostEqual(summary["mean"], flat["mean"], places=7)
        self.assertAlmostEqual(summary["std"], flat["std"], places=7)

    def test_cli_parser_accepts_mask_flags(self) -> None:
        parser = erc.build_parser()
        a_idx = parser.parse_args(["index", "--band-a", "a.tif", "--band-b", "b.tif", "--mask", "m.tif", "--out-dir", "out"])
        self.assertEqual(a_idx.mask, "m.tif")
        a_chg = parser.parse_args([
            "change",
            "--t1-a", "a1.tif", "--t1-b", "b1.tif", "--t1-mask", "m1.tif",
            "--t2-a", "a2.tif", "--t2-b", "b2.tif", "--t2-mask", "m2.tif",
            "--out-dir", "out",
        ])
        self.assertEqual(a_chg.t1_mask, "m1.tif")
        self.assertEqual(a_chg.t2_mask, "m2.tif")

    def test_window_list_subdivides_oversized_strip_window(self) -> None:
        class _FakeWin:
            def __init__(self, col_off: int, row_off: int, width: int, height: int) -> None:
                self.col_off = col_off
                self.row_off = row_off
                self.width = width
                self.height = height

        class _FakeSrc:
            def block_windows(self, _band: int):
                return [((0, 0), _FakeWin(0, 0, 100, 1000))]

        old_win = erc.Window
        try:
            erc.Window = _FakeWin
            # Budget allows 100 * 250 * 32 bytes = 800,000 bytes -> 4 sub-windows of 250 rows
            wins = erc._window_list(_FakeSrc(), bytes_per_pixel=32, max_chunk_bytes=800_000)
            self.assertEqual(len(wins), 4)
            self.assertEqual(sum(w.height for w in wins), 1000)
        finally:
            erc.Window = old_win

    @unittest.skipIf(np is None, "numpy not installed")
    def test_preflight_checks_band_b_and_nodata_leading_swath_windows(self) -> None:
        class _FakeWin:
            def __init__(self, col_off: int, row_off: int, width: int, height: int) -> None:
                self.col_off = col_off
                self.row_off = row_off
                self.width = width
                self.height = height

        class _FakeBand:
            def __init__(self, arrays, dtype: str, nodata: float | None = -9999.0) -> None:
                self._arrays = arrays
                self.dtypes = (dtype,)
                self.nodata = nodata

            def block_windows(self, _band: int):
                return [((i, 0), _FakeWin(0, i, 2, 1)) for i in range(len(self._arrays))]

            def read(self, _band: int, window=None):
                return self._arrays[window.row_off]

        # Case 1: sa is uint16 DN, sb is float32 surface reflectance -> must raise PHY-OPT-001.
        sa_int = _FakeBand([np.array([[2500, 3500]], dtype=np.uint16)], dtype="uint16", nodata=0)
        sb_refl = _FakeBand([np.array([[0.12, 0.34]], dtype=np.float32)], dtype="float32", nodata=-9999.0)
        with self.assertRaises(erc.RasterChangeError) as c1:
            erc._preflight_float_reflectance(sa_int, sb_refl, "sentinel2_l2a_pb04", False)
        self.assertEqual(c1.exception.rule_id, "PHY-OPT-001")

        # Case 2: First 5 windows are all NoData (tilted swath corner), window 6 holds float reflectance -> must raise.
        nodata_win = np.array([[-9999.0, -9999.0]], dtype=np.float32)
        refl_win = np.array([[0.08, 0.45]], dtype=np.float32)
        sa_swath = _FakeBand([nodata_win] * 5 + [refl_win], dtype="float32", nodata=-9999.0)
        sb_swath = _FakeBand([nodata_win] * 5 + [refl_win], dtype="float32", nodata=-9999.0)
        with self.assertRaises(erc.RasterChangeError) as c2:
            erc._preflight_float_reflectance(sa_swath, sb_swath, "sentinel2_l2a_pb04", False)
        self.assertEqual(c2.exception.rule_id, "PHY-OPT-001")

    def test_build_output_profile_resets_striped_block_sizes(self) -> None:
        striped_1 = {"driver": "GTiff", "tiled": False, "blockxsize": 100, "blockysize": 1, "dtype": "uint16"}
        out_1 = erc.build_output_profile(striped_1, height=100, width=100)
        self.assertTrue(out_1["tiled"])
        self.assertEqual(out_1["blockxsize"] % 16, 0)
        self.assertEqual(out_1["blockysize"] % 16, 0)
        self.assertEqual(out_1["dtype"], "float32")
        self.assertEqual(out_1["nodata"], erc.DEFAULT_NODATA)

        striped_13 = {"driver": "GTiff", "tiled": False, "blockxsize": 50, "blockysize": 13, "dtype": "float32"}
        out_13 = erc.build_output_profile(striped_13, height=64, width=64)
        self.assertTrue(out_13["tiled"])
        self.assertEqual(out_13["blockxsize"], 256)
        self.assertEqual(out_13["blockysize"], 256)

        tiny = {"driver": "GTiff", "tiled": False, "blockxsize": 8, "blockysize": 1, "dtype": "uint16"}
        out_tiny = erc.build_output_profile(tiny, height=8, width=8)
        self.assertFalse(out_tiny["tiled"])
        self.assertNotIn("blockxsize", out_tiny)
        self.assertNotIn("blockysize", out_tiny)

    def test_sidecar_schema_and_all_nodata_error(self) -> None:
        with self.assertRaises(erc.RasterChangeError) as ctx:
            erc.summarize_change_array([-9999.0, float("nan")], nodata=-9999.0)
        self.assertEqual(ctx.exception.rule_id, "PHY-OPT-003")

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            p = erc.atomic_write_json(out_dir / "change_stats.json", {"ok": True})
            sc = erc.emit_lineage_sidecar(
                out_dir,
                parameters={"mode": "change"},
                inputs=[{"path": str(p), "crs": "EPSG:32650"}],
                outputs=[{"path": str(p), "role": "change_stats_json", "crs": "EPSG:32650", "valid_fraction": 0.5}],
                checks=[{"rule_id": "PHY-OPT-001", "status": "passed", "detail": "ok"}],
            )
            data = json.loads(sc.read_text(encoding="utf-8"))
            self.assertIn("generated_at_utc", data)
            self.assertEqual(data["outputs"][0]["valid_fraction"], 0.5)


if __name__ == "__main__":
    unittest.main()
