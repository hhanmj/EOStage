#!/usr/bin/env python3
"""Offline unit tests for vector_zonal.py (stdlib/NumPy core always runs)."""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import vector_zonal as vz


def _line_enables_proj_network(line: str) -> bool:
    """Exact Python port of crates/insar-agent/src/physics_guard.rs::line_enables_proj_network."""
    low = line.lower()
    compact = "".join(ch for ch in low if not ch.isspace())
    if "set_network_enabled(true)" in compact:
        return True
    idx = low.find("proj_network")
    if idx < 0:
        return False
    rest = low[idx + len("proj_network") :]
    if "=" in rest:
        rhs = rest.split("=", 1)[1]
    elif "," in rest:
        rhs = rest.split(",", 1)[1]
    else:
        return False
    token = rhs.lstrip()
    for sep in (";", ",", ")", "]", " ", "\t"):
        token = token.split(sep, 1)[0]
    token = token.strip('"\'()')
    return token in {"on", "true", "yes", "1"}


class TestVectorZonalCore(unittest.TestCase):
    def test_all_four_skill_scripts_pass_proj_network_preflight(self) -> None:
        skills_root = SCRIPT_DIR.parent.parent
        scripts = [
            skills_root / "vector-zonal-analysis" / "scripts" / "vector_zonal.py",
            skills_root / "eo-raster-change" / "scripts" / "eo_raster_change.py",
            skills_root / "publication-cartography" / "scripts" / "pub_carto.py",
            skills_root / "geodetic-qa-units" / "scripts" / "geodetic_qa.py",
        ]
        for script_path in scripts:
            source = script_path.read_text(encoding="utf-8")
            offending = [
                (i + 1, line)
                for i, line in enumerate(source.splitlines())
                if _line_enables_proj_network(line)
            ]
            self.assertEqual(offending, [], f"{script_path.name} triggers PHY-VDATUM-003: {offending}")

    def test_recommend_metric_epsg_matches_rules(self) -> None:
        self.assertEqual(vz.recommend_metric_epsg(116.4, 39.9, 1.0), "EPSG:32650")
        self.assertEqual(vz.recommend_metric_epsg(-70.6, -33.4, 1.0), "EPSG:32719")
        self.assertEqual(vz.recommend_metric_epsg(10.0, 85.0, 2.0), "EPSG:3413")
        self.assertEqual(vz.recommend_metric_epsg(10.0, 72.0, 2.0), "EPSG:32632")
        self.assertEqual(vz.recommend_metric_epsg(10.0, -82.0, 2.0), "EPSG:3031")
        self.assertEqual(vz.recommend_metric_epsg(100.0, 35.0, 15.0), "EPSG:6933")
        self.assertEqual(vz.recommend_metric_epsg(100.0, 35.0, 8.0), "EPSG:32647")
        self.assertEqual(vz.recommend_metric_epsg(181.0, 10.0, 1.0), "EPSG:32601")

    def test_crs_classification_wkt_and_epsg4979(self) -> None:
        # Projected WKT1/WKT2 embedding GEOGCS/BASEGEOGCRS must NOT false-positive as geographic.
        wkt_proj = (
            'PROJCS["WGS 84 / UTM zone 50N",'
            'GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],'
            'PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],'
            'PROJECTION["Transverse_Mercator"],UNIT["metre",1]]'
        )
        self.assertFalse(vz.is_geographic_crs(wkt_proj))
        wkt2_proj = 'PROJCRS["WGS 84 / UTM zone 50N",BASEGEOGCRS["WGS 84",ANGLEUNIT["degree",0.01745]]]'
        self.assertFalse(vz.is_geographic_crs(wkt2_proj))
        self.assertFalse(vz.is_geographic_crs("EPSG:32650"))
        self.assertFalse(vz.is_geographic_crs("EPSG:6933"))

        # Geographic CRSs (including EPSG:4979, versioned OGC URN, WGS84, +proj=longlat) must be blocked.
        for crs in (
            "EPSG:4326",
            "EPSG:4979",
            "urn:ogc:def:crs:EPSG:6.6:4326",
            "OGC:CRS84",
            "EPSG:4269",
            "EPSG:4490",
            "WGS84",
            "+proj=longlat +datum=WGS84 +no_defs",
        ):
            with self.assertRaises(vz.VectorZonalError) as ctx:
                vz.require_metric_crs(crs, operation="buffer", centroid_lon=116.4, centroid_lat=39.9)
            self.assertEqual(ctx.exception.rule_id, "PHY-CRS-001", f"CRS failed: {crs}")

        # Unrecognized EPSG/CRS must fail closed with PHY-CRS-003.
        with self.assertRaises(vz.VectorZonalError) as ctx2:
            vz.is_geographic_crs("EPSG:43260")
        self.assertEqual(ctx2.exception.rule_id, "PHY-CRS-003")

    def test_missing_crs_rejected(self) -> None:
        with self.assertRaises(vz.VectorZonalError) as ctx:
            vz.require_metric_crs(None, operation="area")
        self.assertEqual(ctx.exception.rule_id, "PHY-CRS-003")

    def test_planar_area_rejects_degree_crs_and_closes_open_ring(self) -> None:
        # Open ring (last vertex omitted) must still compute exact area = 10000.
        open_square = {
            "type": "Polygon",
            "coordinates": [[[0, 0], [100, 0], [100, 100], [0, 100]]],
        }
        with self.assertRaises(vz.VectorZonalError) as ctx:
            vz.compute_planar_polygon_area(open_square, "EPSG:4326")
        self.assertEqual(ctx.exception.rule_id, "PHY-CRS-001")
        self.assertAlmostEqual(vz.compute_planar_polygon_area(open_square, "EPSG:32650"), 10000.0, places=6)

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

    def test_projected_feet_crs_unit_conversion_for_buffer(self) -> None:
        wkt_ft = (
            'PROJCS["NAD83 / California zone 3 (ftUS)",'
            'GEOGCS["NAD83",DATUM["North_American_Datum_1983",'
            'SPHEROID["GRS 1980",6378137,298.257222101]],'
            'UNIT["degree",0.0174532925199433]],'
            'UNIT["US survey foot",0.3048006096012192]]'
        )
        native_dist, factor, area_scale = vz.compute_buffer_distance_and_area_scale(100.0, wkt_ft)
        self.assertAlmostEqual(factor, 0.3048006096012192, places=10)
        self.assertAlmostEqual(native_dist, 100.0 / 0.3048006096012192, places=6)
        self.assertAlmostEqual(area_scale, factor * factor, places=10)

        wkt_intl_ft = 'PROJCS["State Plane Intl Ft",GEOGCS["WGS 84",UNIT["degree",0.0174533]],UNIT["foot",0.3048]]'
        d_ft, f_ft, a_ft = vz.compute_buffer_distance_and_area_scale(304.8, wkt_intl_ft)
        self.assertAlmostEqual(f_ft, 0.3048, places=10)
        self.assertAlmostEqual(d_ft, 1000.0, places=6)
        self.assertAlmostEqual(a_ft, 0.3048 * 0.3048, places=10)

    def test_in_zone_nodata_preserved_in_valid_fraction(self) -> None:
        # 100 in-polygon pixels (1 valid = 5.0, 99 NoData = -9999.0) + 10 outside-polygon pixels
        data = [[5.0] + [-9999.0] * 9] + [[-9999.0] * 10 for _ in range(9)] + [[999.0] * 10]
        inside_mask = [[True] * 10 for _ in range(10)] + [[False] * 10]
        inside = vz.extract_in_polygon_pixels(data, inside_mask)
        stats = vz.compute_zonal_stats(inside, nodata=-9999.0, categorical=False)
        self.assertEqual(stats["total_count"], 100)
        self.assertEqual(stats["valid_count"], 1)
        self.assertEqual(stats["nodata_count"], 99)
        self.assertAlmostEqual(stats["valid_fraction"], 0.01, places=6)
        self.assertAlmostEqual(stats["mean"], 5.0, places=6)

    def test_zonal_stats_all_nodata_returns_null_not_zero(self) -> None:
        stats = vz.compute_zonal_stats([-9999.0, float("nan")], nodata=-9999.0)
        self.assertEqual(stats["status"], "all_nodata")
        self.assertEqual(stats["valid_count"], 0)
        self.assertIsNone(stats["mean"])
        self.assertIsNone(stats["sum"])

    def test_categorical_zonal_stats_suppresses_mean_and_rejects_floats(self) -> None:
        stats = vz.compute_zonal_stats([0, 2, 2, 2, 1, -9999], nodata=-9999, categorical=True)
        self.assertEqual(stats["status"], "ok")
        self.assertTrue(stats["categorical"])
        self.assertEqual(stats["mode"], 2)
        self.assertEqual(stats["zero_count"], 1)
        self.assertEqual(stats["class_counts"], {"0": 1, "1": 1, "2": 3})
        self.assertAlmostEqual(stats["class_fractions"]["2"], 0.6, places=6)
        self.assertNotIn("mean", stats)

        with self.assertRaises(vz.VectorZonalError) as ctx:
            vz.compute_zonal_stats([0.48, 0.52, 0.91], categorical=True)
        self.assertEqual(ctx.exception.rule_id, "PHY-CRS-005")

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

    def test_offline_mounts_zone_f_and_lineage_sidecar(self) -> None:
        old_net = os.environ.get("PROJ_NETWORK")
        old_ext = os.environ.get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS")
        old_mounts = os.environ.get("EOSTAGE_MOUNTS_JSON")
        old_out = os.environ.get("EOSTAGE_OUTPUTS_DIR")
        try:
            for truthy in ("ON", "1", "TRUE", "YES"):
                os.environ["PROJ_NETWORK"] = truthy
                with self.assertRaises(vz.VectorZonalError) as ctx:
                    vz.assert_offline_environment()
                self.assertEqual(ctx.exception.rule_id, "PHY-VDATUM-003")
            os.environ["PROJ_NETWORK"] = "OFF"
            os.environ["CPL_VSIL_CURL_ALLOWED_EXTENSIONS"] = ".tif"
            with self.assertRaises(vz.VectorZonalError) as ctx:
                vz.assert_offline_environment()
            self.assertEqual(ctx.exception.rule_id, "PHY-VDATUM-003")
            os.environ["CPL_VSIL_CURL_ALLOWED_EXTENSIONS"] = "NONE"

            # Embedded VSI URI & control char must be blocked.
            for bad in ("vrt:///vsicurl/https://example.com/a.tif", "file:///nonexistent/local/sample.geojson", "a\nb.tif"):
                with self.assertRaises(vz.VectorZonalError):
                    vz.resolve_input_path(bad)

            with tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp)
                ro_dir = base / "ro_inputs"
                out_base = base / "outputs"
                ro_dir.mkdir()
                out_base.mkdir()
                os.environ["EOSTAGE_MOUNTS_JSON"] = json.dumps({"Zone-R": str(ro_dir)})
                os.environ["EOSTAGE_OUTPUTS_DIR"] = str(out_base)
                sample_in = ro_dir / "sample.geojson"
                sample_in.write_text("{}", encoding="utf-8")

                self.assertEqual(vz.resolve_input_path("Zone-R/sample.geojson").resolve(), sample_in.resolve())
                resolved_w = vz.resolve_output_dir("Zone-W/run1")
                self.assertEqual(resolved_w, (out_base / "run1").resolve())

                # Unprefixed output path outside Zone-W must fail closed when _eostage_common is loaded.
                if vz._common is not None:
                    with self.assertRaises(vz.VectorZonalError) as ctx_out:
                        vz.resolve_output_dir(str(base / "outside_dir"))
                    self.assertEqual(ctx_out.exception.rule_id, "ZONE_VIOLATION")

                with self.assertRaises(vz.VectorZonalError) as ctx_zf:
                    vz.resolve_output_dir(str(base / "scratch" / ".runs"))
                self.assertEqual(ctx_zf.exception.rule_id, "ZONE_VIOLATION")

                sample = resolved_w / "zonal_stats.json"
                vz.atomic_write_json(sample, {"ok": True, "zero": 0.0})
                sidecar = vz.emit_lineage_sidecar(
                    resolved_w,
                    parameters={"mode": "unit_test"},
                    inputs=[{"path": str(sample), "crs": "EPSG:32650"}],
                    outputs=[
                        {
                            "path": str(sample),
                            "role": "zonal_summary_json",
                            "crs": "EPSG:32650",
                            "unit": "mm/yr",
                            "health": {"valid_fraction": 0.95, "stats": {"mean": 1.2}},
                        }
                    ],
                    checks=[{"rule_id": "PHY-CRS-001", "status": "passed", "detail": "ok"}],
                )
                data = json.loads(sidecar.read_text(encoding="utf-8"))
                self.assertEqual(data["schema_version"], "eostage.worker-lineage-sidecar.v1")
                self.assertIn("generated_at_utc", data)
                self.assertTrue(data["generated_at_utc"].endswith("Z"))
                self.assertEqual(data["outputs"][0]["valid_fraction"], 0.95)
                self.assertEqual(data["outputs"][0]["stats"], {"mean": 1.2})
                self.assertNotIn("health", data["outputs"][0])
        finally:
            for k, v in (
                ("PROJ_NETWORK", old_net),
                ("CPL_VSIL_CURL_ALLOWED_EXTENSIONS", old_ext),
                ("EOSTAGE_MOUNTS_JSON", old_mounts),
                ("EOSTAGE_OUTPUTS_DIR", old_out),
            ):
                if v is None:
                    os.environ.pop(k, None)
                else:
                    os.environ[k] = v


if __name__ == "__main__":
    unittest.main()
