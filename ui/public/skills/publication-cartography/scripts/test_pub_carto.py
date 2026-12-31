#!/usr/bin/env python3
"""Offline unit tests for pub_carto.py (Agg render tests skip cleanly if matplotlib absent)."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import pub_carto as pc


class TestPubCartoCore(unittest.TestCase):
    def test_nature_grl_style_file_exists_and_sets_vector_fonttype(self) -> None:
        self.assertTrue(pc.STYLE_PATH.is_file())
        text = pc.STYLE_PATH.read_text(encoding="utf-8")
        self.assertIn("pdf.fonttype: 42", text)
        self.assertIn("svg.fonttype: none", text)

    def test_journal_dimensions_within_one_percent(self) -> None:
        w_single, h_single = pc.get_journal_figsize_inches("nature_single", aspect=0.75)
        self.assertAlmostEqual(w_single * 25.4, 89.0, delta=0.89)
        self.assertAlmostEqual(h_single / w_single, 0.75, places=3)

        w_double, _ = pc.get_journal_figsize_inches("nature_double", aspect=0.6)
        self.assertAlmostEqual(w_double * 25.4, 183.0, delta=1.83)

        w_grl, _ = pc.get_journal_figsize_inches("grl_double", aspect=0.5)
        self.assertAlmostEqual(w_grl * 25.4, 170.0, delta=1.7)

    def test_banned_colormaps_rejected(self) -> None:
        for bad in ("jet", "rainbow", "hsv", "gist_rainbow", "turbo"):
            with self.assertRaises(pc.PubCartoError) as ctx:
                pc.validate_colormap_name(bad)
            self.assertEqual(ctx.exception.rule_id, "COLORMAP_BANNED")

        self.assertEqual(pc.validate_colormap_name("viridis"), "viridis")
        self.assertEqual(pc.validate_colormap_name("cividis"), "cividis")
        self.assertEqual(pc.validate_colormap_name("RdBu_r"), "RdBu_r")
        resolved_vik = pc.validate_colormap_name("cmc.vik")
        self.assertIn(resolved_vik, ("cmc.vik", "RdBu_r"))

    def test_scalebar_rejects_geographic_crs_and_formats_metric(self) -> None:
        with self.assertRaises(pc.PubCartoError) as ctx:
            pc.compute_metric_scalebar(50000.0, "EPSG:4326")
        self.assertEqual(ctx.exception.rule_id, "PHY-CRS-001")

        sb_km = pc.compute_metric_scalebar(50000.0, "EPSG:32650")
        self.assertEqual(sb_km["label"], "10 km")
        self.assertAlmostEqual(sb_km["length_m"], 10000.0)

        sb_m = pc.compute_metric_scalebar(2200.0, "EPSG:32650")
        self.assertEqual(sb_m["label"], "500 m")

    def test_diverging_limits_and_colorbar_label(self) -> None:
        self.assertEqual(pc.compute_diverging_limits([-3.0, 0.0, 12.5, float("nan")]), (-12.5, 12.5))
        self.assertEqual(pc.build_colorbar_label("LOS Velocity", "mm/yr"), "LOS Velocity (mm/yr)")
        self.assertEqual(pc.build_colorbar_label("NDVI", "dimensionless"), "NDVI")

    @unittest.skipIf(pc.plt is None or pc.np is None, "matplotlib not installed in minimal CI Python")
    def test_render_map_creates_valid_png_svg_and_sidecar(self) -> None:
        grid = [
            [-10.0, -5.0, 0.0, 5.0],
            [-4.0, float("nan"), 2.0, 8.0],
            [0.0, 1.0, 3.0, 6.0],
        ]
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            meta = pc.render_map_figure(grid, out_dir, stem="demo_map", preset="nature_single")
            png = out_dir / "demo_map.png"
            svg = out_dir / "demo_map.svg"
            self.assertTrue(png.read_bytes().startswith(b"\x89PNG"))
            self.assertIn("<svg", svg.read_text(encoding="utf-8"))
            self.assertTrue(meta["has_nodata_patch"])
            sidecar = json.loads((out_dir / ".eostage_lineage_sidecar.json").read_text(encoding="utf-8"))
            self.assertEqual(sidecar["skill_id"], "publication-cartography")


if __name__ == "__main__":
    unittest.main()
