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


class TestEoRasterChangeCore(unittest.TestCase):
    def test_sentinel2_pb04_calibration_exact_and_no_double_apply(self) -> None:
        # DN 1000 -> 0.0, DN 3500 -> 0.25, DN 6000 -> 0.50
        dn = [1000.0, 3500.0, 6000.0, 0.0]
        refl = erc.calibrate_reflectance_array(dn, sensor="sentinel2_l2a_pb04", nodata=0.0)
        vals = refl.tolist() if hasattr(refl, "tolist") else refl
        self.assertAlmostEqual(vals[0], 0.0, places=6)
        self.assertAlmostEqual(vals[1], 0.25, places=6)
        self.assertAlmostEqual(vals[2], 0.50, places=6)
        self.assertTrue(math.isnan(vals[3]))

        # Passing already-calibrated reflectance back into sentinel2_l2a_pb04 must fail closed.
        with self.assertRaises(erc.RasterChangeError) as ctx:
            erc.calibrate_reflectance_array([0.05, 0.25, 0.75], sensor="sentinel2_l2a_pb04")
        self.assertEqual(ctx.exception.rule_id, "PHY-OPT-001")

    def test_landsat_c2_l2_calibration_exact(self) -> None:
        # DN = 10000 -> 10000 * 0.0000275 - 0.2 = 0.075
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
        # Valid physical 0.0 when nir == red != 0
        self.assertAlmostEqual(vals[1], 0.0, places=6)
        # Zero denominator -> nodata (-9999.0), NEVER 0.0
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

    def test_change_summary_otsu_sensitivity_and_sidecar(self) -> None:
        deltas = [-0.4, -0.35, -0.3, -0.38, 0.0, 0.01, -0.01, 0.02, -9999.0]
        summary = erc.summarize_change_array(deltas, k_sigma=2.0, nodata=-9999.0)
        self.assertEqual(summary["valid_pixels"], 8)
        self.assertEqual(summary["zero_count"], 1)
        self.assertIsNotNone(summary["otsu_threshold"])
        self.assertTrue(-0.35 < summary["otsu_threshold"] < 0.05)
        self.assertEqual(len(summary["threshold_sensitivity"]), 3)

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            stats_path = erc.atomic_write_json(out_dir / "change_stats.json", summary)
            sidecar = erc.emit_lineage_sidecar(
                out_dir,
                parameters={"mode": "change", "index": "ndvi"},
                inputs=[{"path": str(stats_path), "crs": "EPSG:32650"}],
                outputs=[{"path": str(stats_path), "role": "change_stats_json", "crs": "EPSG:32650"}],
                checks=[{"rule_id": "PHY-OPT-001", "status": "passed", "detail": "ok"}],
            )
            payload = json.loads(sidecar.read_text(encoding="utf-8"))
            self.assertEqual(payload["schema_version"], "eostage.worker-lineage-sidecar.v1")
            self.assertEqual(payload["skill_id"], "eo-raster-change")

    def test_all_nodata_change_raises_phy_opt_003(self) -> None:
        with self.assertRaises(erc.RasterChangeError) as ctx:
            erc.summarize_change_array([-9999.0, float("nan")], nodata=-9999.0)
        self.assertEqual(ctx.exception.rule_id, "PHY-OPT-003")


if __name__ == "__main__":
    unittest.main()
