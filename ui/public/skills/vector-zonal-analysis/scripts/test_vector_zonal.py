#!/usr/bin/env python3
"""Offline unit tests for vector_zonal.py (stdlib/NumPy core always runs)."""

from __future__ import annotations

import json
import math
import os
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import vector_zonal as vz


class TestVectorZonalCore(unittest.TestCase):
    def test_recommend_metric_epsg_matches_rules(self) -> None:
        self.assertEqual(vz.recommend_metric_epsg(116.4, 39.9, 1.0), "EPSG:32650")
        self.assertEqual(vz.recommend_metric_epsg(-70.6, -33.4, 1.0), "EPSG:32719")
        self.assertEqual(vz.recommend_metric_epsg(10.0, 85.0, 2.0), "EPSG:3413")
        self.assertEqual(vz.recommend_metric_epsg(10.0, -82.0, 2.0), "EPSG:3031")
        self.assertEqual(vz.recommend_metric_epsg(100.0, 35.0, 15.0), "EPSG:6933")
        self.assertEqual(vz.recommend_metric_epsg(181.0, 10.0, 1.0), "EPSG:32601")

    def test_refuses_metric_ops_on_geographic_crs(self) -> None:
        for crs in ("EPSG:4326", "OGC:CRS84", "EPSG:4269", "EPSG:4490"):
            with self.assertRaises(vz.VectorZonalError) as ctx:
                vz.require_metric_crs(crs, operation="buffer", centroid_lon=116.4, centroid_lat=39.9)
            self.assertEqual(ctx.exception.rule_id, "PHY-CRS-001")

    def test_missing_crs_rejected(self) -> None:
        with self.assertRaises(vz.VectorZonalError) as ctx:
            vz.require_metric_crs(None, operation="area")
        self.assertEqual(ctx.exception.rule_id, "PHY-CRS-003")

    def test_planar_area_rejects_degree_crs_and_accepts_metric(self) -> None:
        square = {
            "type": "Polygon",
            "coordinates": [[[0, 0], [100, 0], [100, 100], [0, 100], [0, 0]]],
        }
        with self.assertRaises(vz.VectorZonalError) as ctx:
            vz.compute_planar_polygon_area(square, "EPSG:4326")
        self.assertEqual(ctx.exception.rule_id, "PHY-CRS-001")
        self.assertAlmostEqual(vz.compute_planar_polygon_area(square, "EPSG:32650"), 10000.0, places=6)

    def test_zonal_stats_preserves_zero_and_excludes_nodata_nan_inf(self) -> None:
        vals = [0.0, 0.0, 10.0, 20.0, -9999.0, float("nan"), float("inf")]
        stats = vz.compute_zonal_stats(vals, nodata=-9999.0, categorical=False)
        self.assertEqual(stats["status"], "ok")
        self.assertEqual(stats["total_count"], 7)
        self.assertEqual(stats["valid_count"], 4)
        self.assertEqual(stats["nodata_count"], 3)
        self.assertEqual(stats["zero_count"], 2)
        self.assertAlmostEqual(stats["mean"], 7.5, places=6)
        self.assertAlmostEqual(stats["median"], 5.0, places=6)
        self.assertAlmostEqual(stats["sum"], 30.0, places=6)
        self.assertAlmostEqual(stats["min"], 0.0, places=6)
        self.assertAlmostEqual(stats["max"], 20.0, places=6)

    def test_zonal_stats_all_nodata_returns_null_not_zero(self) -> None:
        stats = vz.compute_zonal_stats([-9999.0, float("nan")], nodata=-9999.0)
        self.assertEqual(stats["status"], "all_nodata")
        self.assertEqual(stats["valid_count"], 0)
        self.assertIsNone(stats["mean"])
        self.assertIsNone(stats["sum"])

    def test_categorical_zonal_stats_suppresses_mean(self) -> None:
        stats = vz.compute_zonal_stats([0, 2, 2, 2, 1, -9999], nodata=-9999, categorical=True)
        self.assertEqual(stats["status"], "ok")
        self.assertTrue(stats["categorical"])
        self.assertEqual(stats["mode"], 2)
        self.assertEqual(stats["zero_count"], 1)
        self.assertEqual(stats["class_counts"], {"0": 1, "1": 1, "2": 3})
        self.assertAlmostEqual(stats["class_fractions"]["2"], 0.6, places=6)
        self.assertNotIn("mean", stats)

    def test_join_cardinality_and_stdlib_sjoin(self) -> None:
        poly_a = {"type": "Feature", "geometry": {"type": "Polygon", "coordinates": [[[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]]]}, "properties": {"zone": "A"}}
        poly_b = {"type": "Feature", "geometry": {"type": "Polygon", "coordinates": [[[5, 0], [15, 0], [15, 10], [5, 10], [5, 0]]]}, "properties": {"zone": "B"}}
        pts = {
            "type": "FeatureCollection",
            "features": [
                {"type": "Feature", "geometry": {"type": "Point", "coordinates": [2, 5]}, "properties": {"id": 1}},
                {"type": "Feature", "geometry": {"type": "Point", "coordinates": [7, 5]}, "properties": {"id": 2}},
                {"type": "Feature", "geometry": {"type": "Point", "coordinates": [20, 5]}, "properties": {"id": 3}},
            ],
        }
        polys = {"type": "FeatureCollection", "features": [poly_a, poly_b]}
        res = vz.run_geojson_point_sjoin_fallback(pts, polys, left_crs="EPSG:32650", right_crs="EPSG:32650")
        card = res["cardinality"]
        self.assertEqual(card["left_features"], 3)
        self.assertEqual(card["output_rows"], 3)
        self.assertEqual(card["one_to_one"], 1)
        self.assertEqual(card["one_to_many"], 1)
        self.assertEqual(card["unmatched_left"], 1)

        with self.assertRaises(vz.VectorZonalError) as ctx:
            vz.run_geojson_point_sjoin_fallback(pts, polys, left_crs="EPSG:32650", right_crs="EPSG:4326")
        self.assertEqual(ctx.exception.rule_id, "PHY-CRS-004")

    def test_offline_env_and_lineage_sidecar(self) -> None:
        old = os.environ.get("PROJ_NETWORK")
        try:
            os.environ["PROJ_NETWORK"] = "ON"
            with self.assertRaises(vz.VectorZonalError) as ctx:
                vz.assert_offline_environment()
            self.assertEqual(ctx.exception.rule_id, "PHY-VDATUM-003")
        finally:
            if old is None:
                os.environ.pop("PROJ_NETWORK", None)
            else:
                os.environ["PROJ_NETWORK"] = old

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            sample = out_dir / "zonal_stats.json"
            vz.atomic_write_json(sample, {"ok": True, "zero": 0.0})
            sidecar = vz.emit_lineage_sidecar(
                out_dir,
                parameters={"mode": "unit_test"},
                inputs=[{"path": str(sample), "crs": "EPSG:32650"}],
                outputs=[{"path": str(sample), "role": "zonal_summary_json", "crs": "EPSG:32650", "unit": "mm/yr"}],
                checks=[{"rule_id": "PHY-CRS-001", "status": "passed", "detail": "ok"}],
            )
            data = json.loads(sidecar.read_text(encoding="utf-8"))
            self.assertEqual(data["schema_version"], "eostage.worker-lineage-sidecar.v1")
            self.assertEqual(data["skill_id"], "vector-zonal-analysis")
            self.assertEqual(len(data["outputs"]), 1)
            self.assertEqual(len(data["outputs"][0]["sha256"]), 64)


if __name__ == "__main__":
    unittest.main()
