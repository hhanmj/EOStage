#!/usr/bin/env python3
"""Offline unit tests for landsat_mpc_availability.py (stdlib only)."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import landsat_mpc_availability as lma  # noqa: E402


class LandsatMpcAvailabilityTests(unittest.TestCase):
    def test_operational_year_pruning_cuts_more_than_half_of_stac_queries(self) -> None:
        plan = lma.plan_mission_year_windows(1982, 2026)
        self.assertEqual(plan["total_cartesian_pairs"], 5 * 45)
        self.assertGreater(plan["pruned_fraction"], 0.55)
        # Ensure inactive spans are pruned: no L8 before 2013, no L4 after 1993, no L9 before 2021
        pairs = {(w["mission"], w["year"]) for w in plan["windows"]}
        self.assertNotIn(("landsat-8", 2012), pairs)
        self.assertIn(("landsat-8", 2013), pairs)
        self.assertNotIn(("landsat-4", 1994), pairs)
        self.assertIn(("landsat-4", 1993), pairs)
        self.assertNotIn(("landsat-9", 2020), pairs)
        self.assertIn(("landsat-9", 2021), pairs)
        # Inclusive UTC date range check
        sample = next(w for w in plan["windows"] if w["mission"] == "landsat-8" and w["year"] == 2020)
        self.assertEqual(sample["datetime"], "2020-01-01T00:00:00Z/2020-12-31T23:59:59Z")

    def test_fail_closed_gee_clear_count_gate_refuses_approximation(self) -> None:
        denied = lma.check_gee_clear_count_gate(False)
        self.assertFalse(denied["ok"])
        self.assertEqual(denied["error_code"], "GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION")
        self.assertFalse(denied["is_clear_observation_count"])

        allowed = lma.check_gee_clear_count_gate(True)
        self.assertTrue(allowed["ok"])
        self.assertTrue(allowed["is_clear_observation_count"])

    def test_run_annual_availability_with_mocked_stac_and_polygon_filter(self) -> None:
        aoi = {
            "type": "Polygon",
            "coordinates": [[[10.0, 10.0], [11.0, 10.0], [11.0, 11.0], [10.0, 11.0], [10.0, 10.0]]],
        }
        inside_geom = {
            "type": "Polygon",
            "coordinates": [[[10.2, 10.2], [10.8, 10.2], [10.8, 10.8], [10.2, 10.8], [10.2, 10.2]]],
        }
        outside_geom = {
            "type": "Polygon",
            "coordinates": [[[20.0, 20.0], [21.0, 20.0], [21.0, 21.0], [20.0, 21.0], [20.0, 20.0]]],
        }
        calls: list[dict] = []

        def fake_search(payload: dict) -> dict:
            calls.append(payload)
            mission = payload["query"]["platform"]["eq"]
            year = int(payload["datetime"][:4])
            if mission == "landsat-8" and year == 2022:
                return {
                    "features": [
                        {"id": "LC08_IN_1", "geometry": inside_geom},
                        {"id": "LC08_OUT_1", "geometry": outside_geom},
                        {"id": "LC08_IN_1", "geometry": inside_geom},  # duplicate id ignored
                    ],
                    "links": [],
                }
            if mission == "landsat-9" and year == 2022:
                return {
                    "features": [{"id": "LC09_IN_1", "geometry": inside_geom}],
                    "links": [],
                }
            return {"features": [], "links": []}

        res = lma.run_annual_availability(
            bbox=[10.0, 10.0, 11.0, 11.0],
            start_year=2020,
            end_year=2022,
            missions=["landsat-4", "landsat-8", "landsat-9"],
            max_cloud=25.0,
            aoi_geom=aoi,
            search_fn=fake_search,
        )
        # landsat-4 (1982-1993) must be completely pruned for 2020-2022; L9 pruned in 2020
        self.assertEqual(len(calls), 5)
        self.assertEqual(res["metric"], "archive_scene_count")
        self.assertTrue(res["is_derived_statistics"])
        self.assertFalse(res["is_clear_observation_count"])
        self.assertEqual(res["total_archive_scene_count"], 2)
        row_2022 = next(r for r in res["rows"] if r["year"] == 2022)
        self.assertEqual(row_2022["landsat-8"], 1)
        self.assertEqual(row_2022["landsat-9"], 1)
        self.assertEqual(row_2022["total_archive_scene_count"], 2)

        with tempfile.TemporaryDirectory() as tmp:
            csv_path = Path(tmp) / "out.csv"
            lma.write_availability_csv(res, csv_path)
            text = csv_path.read_text(encoding="utf-8")
            self.assertIn("# metric=archive_scene_count", text)
            self.assertIn("# is_clear_observation_count=false", text)
            self.assertIn("2022,0,1,1,2", text)

    def test_cli_check_clear_count_gate_exit_codes(self) -> None:
        self.assertEqual(lma.main(["--check-clear-count-gate"]), 2)
        self.assertEqual(lma.main(["--check-clear-count-gate", "--gee-configured"]), 0)

    def test_pagination_continues_below_page_limit_and_flags_max_pages_truncation(self) -> None:
        pages = {
            None: {
                "features": [{"id": "LC08_P1_1"}, {"id": "LC08_P1_2"}],
                "links": [{"rel": "next", "body": {"token": "tok2"}}],
            },
            "tok2": {
                "features": [{"id": "LC08_P2_1"}, {"id": "LC08_P2_2"}],
                "links": [{"rel": "next", "body": {"token": "tok3"}}],
            },
            "tok3": {
                "features": [{"id": "LC08_P3_1"}, {"id": "LC08_P3_2"}],
                "links": [],
            },
        }

        def paged_search(payload: dict) -> dict:
            return pages[payload.get("token")]

        # Gateway caps pages at 2 features (< page_limit=250) with rel="next": must fetch all 3 pages
        full = lma.query_window_scene_count(
            bbox=[10.0, 10.0, 11.0, 11.0],
            mission="landsat-8",
            datetime_range="2022-01-01T00:00:00Z/2022-12-31T23:59:59Z",
            search_fn=paged_search,
            page_limit=250,
            max_pages=5,
        )
        self.assertEqual(full["count"], 6)
        self.assertEqual(full["pages_fetched"], 3)
        self.assertFalse(full["truncated"])

        # Hitting max_pages while next_token remains must flag truncated=True and emit warning
        capped = lma.run_annual_availability(
            bbox=[10.0, 10.0, 11.0, 11.0],
            start_year=2022,
            end_year=2022,
            missions=["landsat-8"],
            search_fn=paged_search,
            page_limit=250,
            max_pages=2,
        )
        self.assertTrue(capped["truncated"])
        self.assertEqual(capped["truncated_windows"], ["landsat-8:2022"])
        self.assertTrue(any("max_pages=2" in w for w in capped["warnings"]))
        self.assertEqual(capped["total_archive_scene_count"], 4)

    def test_polygon_with_hole_excludes_scene_strictly_inside_hole_and_includes_shell(
        self,
    ) -> None:
        # Outer square 0..10 with interior hole 2..8
        aoi_with_hole = {
            "type": "Polygon",
            "coordinates": [
                [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]],
                [[2.0, 2.0], [8.0, 2.0], [8.0, 8.0], [2.0, 8.0], [2.0, 2.0]],
            ],
        }
        scene_in_hole = {
            "type": "Polygon",
            "coordinates": [[[3.0, 3.0], [4.0, 3.0], [4.0, 4.0], [3.0, 4.0], [3.0, 3.0]]],
        }
        scene_in_shell = {
            "type": "Polygon",
            "coordinates": [[[0.5, 0.5], [1.5, 0.5], [1.5, 1.5], [0.5, 1.5], [0.5, 0.5]]],
        }
        scene_crossing_hole_edge = {
            "type": "Polygon",
            "coordinates": [[[1.5, 1.5], [2.5, 1.5], [2.5, 2.5], [1.5, 2.5], [1.5, 1.5]]],
        }
        scene_spanning_across_shell = {
            "type": "Polygon",
            "coordinates": [[[-1.0, 4.0], [11.0, 4.0], [11.0, 6.0], [-1.0, 6.0], [-1.0, 4.0]]],
        }

        self.assertFalse(lma.polygons_intersect(aoi_with_hole, scene_in_hole))
        self.assertFalse(lma.polygons_intersect(scene_in_hole, aoi_with_hole))
        self.assertTrue(lma.polygons_intersect(aoi_with_hole, scene_in_shell))
        self.assertTrue(lma.polygons_intersect(aoi_with_hole, scene_crossing_hole_edge))
        self.assertTrue(lma.polygons_intersect(aoi_with_hole, scene_spanning_across_shell))

        # Verify end-to-end query_window_scene_count filters out scene strictly inside hole
        def hole_search(_payload: dict) -> dict:
            return {
                "features": [
                    {"id": "LC08_IN_HOLE", "geometry": scene_in_hole},
                    {"id": "LC08_IN_SHELL", "geometry": scene_in_shell},
                    {"id": "LC08_CROSS_EDGE", "geometry": scene_crossing_hole_edge},
                ],
                "links": [],
            }

        res = lma.query_window_scene_count(
            bbox=[0.0, 0.0, 10.0, 10.0],
            mission="landsat-8",
            datetime_range="2022-01-01T00:00:00Z/2022-12-31T23:59:59Z",
            aoi_geom=aoi_with_hole,
            search_fn=hole_search,
        )
        self.assertEqual(res["count"], 2)


if __name__ == "__main__":
    unittest.main()
