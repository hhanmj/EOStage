#!/usr/bin/env python3
"""Offline unit tests for pub_carto.py (Agg render tests skip cleanly if matplotlib absent)."""

from __future__ import annotations

import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import pub_carto as pc


class TestPubCartoCore(unittest.TestCase):
    def test_nature_grl_style_file_uses_standard_bbox_and_bold_titles(self) -> None:
        self.assertTrue(pc.STYLE_PATH.is_file())
        text = pc.STYLE_PATH.read_text(encoding="utf-8")
        self.assertIn("pdf.fonttype: 42", text)
        self.assertIn("svg.fonttype: none", text)
        self.assertIn("savefig.bbox: standard", text)
        self.assertIn("axes.titleweight: bold", text)

    def test_journal_dimensions_within_one_percent(self) -> None:
        w_single, h_single = pc.get_journal_figsize_inches("nature_single", aspect=0.75)
        self.assertAlmostEqual(w_single * 25.4, 89.0, delta=0.89)
        self.assertAlmostEqual(h_single / w_single, 0.75, places=3)

        w_double, _ = pc.get_journal_figsize_inches("nature_double", aspect=0.6)
        self.assertAlmostEqual(w_double * 25.4, 183.0, delta=1.83)

        w_grl, _ = pc.get_journal_figsize_inches("grl_double", aspect=0.5)
        self.assertAlmostEqual(w_grl * 25.4, 170.0, delta=1.7)

    def test_banned_colormaps_and_reversed_crameri(self) -> None:
        for bad in ("jet", "jet_r", "rainbow", "rainbow_r", "hsv", "gist_rainbow", "turbo", "prism_r", "flag_r", "gist_ncar", "gist_ncar_r"):
            with self.assertRaises(pc.PubCartoError) as ctx:
                pc.validate_colormap_name(bad)
            self.assertEqual(ctx.exception.rule_id, "COLORMAP_BANNED", f"Not banned: {bad}")

        self.assertEqual(pc.validate_colormap_name("viridis"), "viridis")
        self.assertEqual(pc.validate_colormap_name("cividis"), "cividis")
        self.assertEqual(pc.validate_colormap_name("RdBu_r"), "RdBu_r")
        self.assertIn(pc.validate_colormap_name("cmc.vik"), ("cmc.vik", "RdBu_r"))
        self.assertIn(pc.validate_colormap_name("cmc.vik_r"), ("cmc.vik_r", "RdBu"))
        self.assertIn(pc.validate_colormap_name("cmc.batlow_r"), ("cmc.batlow_r", "viridis_r"))

    def test_scalebar_crs_classification_unified(self) -> None:
        # Geographic CRSs (including EPSG:4979, WGS84, +proj=longlat) must raise PHY-CRS-001.
        for geo in ("EPSG:4326", "EPSG:4979", "WGS84", "+proj=longlat +datum=WGS84", "OGC:CRS84"):
            with self.assertRaises(pc.PubCartoError) as ctx:
                pc.compute_metric_scalebar(50000.0, geo)
            self.assertEqual(ctx.exception.rule_id, "PHY-CRS-001", f"Bypassed: {geo}")

        # Unknown CRS must fail closed with PHY-CRS-003.
        with self.assertRaises(pc.PubCartoError) as ctx_u:
            pc.compute_metric_scalebar(50000.0, "unknown_crs")
        self.assertEqual(ctx_u.exception.rule_id, "PHY-CRS-003")

        # Projected WKT containing embedded GEOGCS must PASS.
        wkt_proj = 'PROJCS["WGS 84 / UTM zone 50N",GEOGCS["WGS 84",UNIT["degree",0.01745]],UNIT["metre",1]]'
        sb_wkt = pc.compute_metric_scalebar(50000.0, wkt_proj)
        self.assertEqual(sb_wkt["label"], "10 km")

        sb_m = pc.compute_metric_scalebar(2200.0, "EPSG:32650")
        self.assertEqual(sb_m["label"], "500 m")

    def test_timeseries_csv_fails_closed_on_missing_or_invalid_err_col(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "ts.csv"
            p.write_text("year,disp,sigma\n2020,0.0,1.0\n2021,-2.5,\n", encoding="utf-8")
            with self.assertRaises(pc.PubCartoError) as c_missing:
                pc.load_timeseries_csv(p, "year", "disp", err_col="nonexistent")
            self.assertEqual(c_missing.exception.rule_id, "MISSING_ERROR_COLUMN")
            with self.assertRaises(pc.PubCartoError) as c_blank:
                pc.load_timeseries_csv(p, "year", "disp", err_col="sigma")
            self.assertEqual(c_blank.exception.rule_id, "INVALID_ERROR_VALUE")

            p_ok = Path(tmp) / "ts_ok.csv"
            p_ok.write_text("year,disp,sigma\n2020,0.0,1.0\n2021,-2.5,0.8\n", encoding="utf-8")
            xs, ys, errs = pc.load_timeseries_csv(p_ok, "year", "disp", err_col="sigma")
            self.assertEqual(len(xs), 2)
            self.assertEqual(errs, [1.0, 0.8])

    def test_diverging_limits_and_colorbar_label(self) -> None:
        self.assertEqual(pc.compute_diverging_limits([-3.0, 0.0, 12.5, float("nan")]), (-12.5, 12.5))
        self.assertEqual(pc.build_colorbar_label("LOS Velocity", "mm/yr"), "LOS Velocity (mm/yr)")
        self.assertEqual(pc.build_colorbar_label("NDVI", "dimensionless"), "NDVI")

    @unittest.skipIf(pc.plt is None or pc.np is None, "matplotlib not installed in minimal CI Python")
    def test_render_map_preserves_journal_width_and_input_lineage(self) -> None:
        grid = [[float(r - c) for c in range(30)] for r in range(100)]
        grid[0][0] = float("nan")
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            in_json = out_dir / "input_grid.json"
            in_json.write_text(json.dumps({"grid": grid}), encoding="utf-8")
            meta = pc.render_map_figure(
                grid,
                out_dir,
                stem="tall_map",
                preset="nature_double",
                dpi=300,
                input_path=in_json,
            )
            png_bytes = (out_dir / "tall_map.png").read_bytes()
            self.assertTrue(png_bytes.startswith(b"\x89PNG"))
            # PNG IHDR width is bytes 16..20 (big-endian uint32)
            width_px = struct.unpack(">I", png_bytes[16:20])[0]
            width_mm = (width_px / 300.0) * 25.4
            self.assertAlmostEqual(width_mm, 183.0, delta=1.83)
            svg = out_dir / "tall_map.svg"
            self.assertIn("<svg", svg.read_text(encoding="utf-8"))
            self.assertTrue(meta["has_nodata_patch"])
            sidecar = json.loads((out_dir / ".eostage_lineage_sidecar.json").read_text(encoding="utf-8"))
            self.assertEqual(sidecar["skill_id"], "publication-cartography")
            self.assertIn("generated_at_utc", sidecar)
            self.assertEqual(len(sidecar["inputs"]), 1)
            self.assertEqual(len(sidecar["inputs"][0]["sha256"]), 64)


if __name__ == "__main__":
    unittest.main()
