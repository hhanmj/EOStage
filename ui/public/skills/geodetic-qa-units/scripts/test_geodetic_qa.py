#!/usr/bin/env python3
"""Offline unit tests for geodetic_qa.py (pure stdlib, zero optional deps)."""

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

import geodetic_qa as gq


class TestGeodeticQACore(unittest.TestCase):
    def test_vertical_datum_mismatch_cross_geoid_and_word_bounds(self) -> None:
        res = gq.check_vertical_datum_compatibility("EPSG:3855 (EGM2008)", "EPSG:4979 (WGS84 ellipsoid)")
        self.assertEqual(res["rule_id"], "PHY-VDATUM-001")
        self.assertEqual(res["status"], "block")

        # Cross-geoid EGM2008 vs EGM96 must warn under PHY-VDATUM-002 (NOT silently pass).
        res_cross = gq.check_vertical_datum_compatibility("EGM2008", "EPSG:5773 (EGM96)")
        self.assertEqual(res_cross["rule_id"], "PHY-VDATUM-002")
        self.assertEqual(res_cross["status"], "warn")

        # NAVD88 vs EGM2008 must also warn.
        res_navd = gq.check_vertical_datum_compatibility("EPSG:5703 (NAVD88)", "EPSG:3855 (EGM2008)")
        self.assertEqual(res_navd["rule_id"], "PHY-VDATUM-002")
        self.assertEqual(res_navd["status"], "warn")

        # Same realization passes.
        res_same = gq.check_vertical_datum_compatibility("EGM2008", "EPSG:3855")
        self.assertEqual(res_same["status"], "passed")

        # Substring inside floating-point WKT constant must NOT falsely match EPSG:3855.
        self.assertEqual(gq.classify_vertical_datum("SCALE=0.003855"), "unknown")

        res_unk = gq.check_vertical_datum_compatibility(None, "EPSG:4979")
        self.assertEqual(res_unk["rule_id"], "PHY-VDATUM-002")

        # h = H + N; H = h - N
        self.assertAlmostEqual(gq.orthometric_to_ellipsoidal(100.0, -30.5), 69.5, places=9)
        self.assertAlmostEqual(gq.ellipsoidal_to_orthometric(69.5, -30.5), 100.0, places=9)

    def test_phase_rad_to_mm_and_unit_normalization(self) -> None:
        lam = gq.RADAR_WAVELENGTH_M["c_band_s1"]
        d_mm = gq.phase_rad_to_mm(2.0 * math.pi, lam, direction="away_positive")
        self.assertAlmostEqual(d_mm, lam * 500.0, places=8)
        self.assertAlmostEqual(
            gq.phase_rad_to_mm(2.0 * math.pi, lam, direction="toward_sensor"),
            -lam * 500.0,
            places=8,
        )
        self.assertAlmostEqual(gq.normalize_unit(0.025, "m/yr", "mm/yr"), 25.0, places=8)
        self.assertAlmostEqual(gq.normalize_unit(4.0 * math.pi, "rad", "m", wavelength_m=lam), lam, places=8)
        self.assertAlmostEqual(gq.normalize_unit(10.0, "dB", "linear_power"), 10.0, places=8)
        self.assertAlmostEqual(gq.normalize_unit(100.0, "linear_power", "dB"), 20.0, places=8)

        with self.assertRaises(gq.GeodeticQAError) as ctx_nan:
            gq.phase_rad_to_mm(float("nan"), lam)
        self.assertEqual(ctx_nan.exception.rule_id, "NON_FINITE_INPUT")

    def test_los_to_vertical_and_dual_track_right_and_left_looking_nisar(self) -> None:
        proj = gq.project_los_to_vertical(
            10.0, 30.0, sigma_los=2.0, heading_deg=-12.0, assumed_horizontal_east=5.0, look_side="right"
        )
        self.assertAlmostEqual(proj["d_up"], 10.0 / math.cos(math.radians(30.0)), places=8)
        self.assertAlmostEqual(proj["sigma_up"], 2.0 / math.cos(math.radians(30.0)), places=8)
        self.assertEqual(proj["los_sign_convention"], "toward_sensor_positive")

        # Right-looking (Sentinel-1)
        true_e, true_u = 12.5, -34.0
        inc_a, hd_a = 38.0, -12.0
        inc_d, hd_d = 39.0, 192.0
        d_asc_r = -math.sin(math.radians(inc_a)) * math.cos(math.radians(hd_a)) * true_e + math.cos(math.radians(inc_a)) * true_u
        d_desc_r = -math.sin(math.radians(inc_d)) * math.cos(math.radians(hd_d)) * true_e + math.cos(math.radians(inc_d)) * true_u
        sol_r = gq.decompose_asc_desc_2d(d_asc_r, inc_a, hd_a, d_desc_r, inc_d, hd_d, look_side="right")
        self.assertAlmostEqual(sol_r["d_east"], true_e, places=8)
        self.assertAlmostEqual(sol_r["d_up"], true_u, places=8)
        self.assertEqual(sol_r["los_sign_convention"], "toward_sensor_positive")

        # Left-looking (NISAR): horizontal look vector sign flipped
        d_asc_l = +math.sin(math.radians(inc_a)) * math.cos(math.radians(hd_a)) * true_e + math.cos(math.radians(inc_a)) * true_u
        d_desc_l = +math.sin(math.radians(inc_d)) * math.cos(math.radians(hd_d)) * true_e + math.cos(math.radians(inc_d)) * true_u
        sol_l = gq.decompose_asc_desc_2d(d_asc_l, inc_a, hd_a, d_desc_l, inc_d, hd_d, look_side="left")
        self.assertAlmostEqual(sol_l["d_east"], true_e, places=8)
        self.assertAlmostEqual(sol_l["d_up"], true_u, places=8)
        self.assertEqual(sol_l["look_side_asc"], "left")

        # NaN input must fail closed.
        with self.assertRaises(gq.GeodeticQAError) as ctx_nan:
            gq.decompose_asc_desc_2d(float("nan"), inc_a, hd_a, d_desc_r, inc_d, hd_d)
        self.assertEqual(ctx_nan.exception.rule_id, "NON_FINITE_INPUT")

        # Identical geometry -> ill-conditioned -> PHY-SAR-001 block
        with self.assertRaises(gq.GeodeticQAError) as ctx:
            gq.decompose_asc_desc_2d(d_asc_r, inc_a, hd_a, d_asc_r, inc_a, hd_a)
        self.assertEqual(ctx.exception.rule_id, "PHY-SAR-001")

    def test_cos_lat_weighted_mean_and_invalid_lat_rejection(self) -> None:
        n = 10000
        lats = [90.0 * (i + 0.5) / n for i in range(n)]
        vals = [math.sin(math.radians(lat)) for lat in lats]
        res = gq.compute_cos_lat_weighted_mean(vals, lats)
        self.assertAlmostEqual(res["weighted_mean"], 0.5, places=7)
        self.assertAlmostEqual(res["unweighted_mean"], 2.0 / math.pi, places=4)
        self.assertEqual(res["status"], "warn")

        # Finite |lat| > 90 must raise PHY-CRS-002 (NOT silently drop as NoData).
        with self.assertRaises(gq.GeodeticQAError) as ctx:
            gq.compute_cos_lat_weighted_mean([1.0, 2.0, 3.0], [30.0, 116.4, 40.0])
        self.assertEqual(ctx.exception.rule_id, "PHY-CRS-002")

        # NaN value/lat NoData pair still skipped cleanly.
        res_nan = gq.compute_cos_lat_weighted_mean([10.0, float("nan")], [0.0, float("nan")])
        self.assertEqual(res_nan["valid_count"], 1)

    def test_run_qa_audit_empty_spec_and_sidecar(self) -> None:
        empty_report = gq.run_qa_audit({})
        self.assertFalse(empty_report["passed"])
        self.assertEqual(empty_report["findings"][0]["rule_id"], "EMPTY_QA_SPEC")

        spec = {
            "vertical_datums": {"datum_a": "EGM2008", "datum_b": "EPSG:4979"},
            "averaging_db_directly": True,
        }
        report = gq.run_qa_audit(spec)
        self.assertFalse(report["passed"])
        rule_ids = {f["rule_id"] for f in report["findings"]}
        self.assertIn("PHY-VDATUM-001", rule_ids)
        self.assertIn("PHY-SAR-003", rule_ids)

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp)
            p = gq.atomic_write_json(out_dir / "geodetic_qa_report.json", report)
            sidecar = gq.emit_lineage_sidecar(
                out_dir,
                parameters={"mode": "audit"},
                inputs=[{"path": str(p)}],
                outputs=[{"path": str(p), "role": "geodetic_qa_report_json"}],
                checks=[{"rule_id": "PHY-VDATUM-001", "status": "block", "detail": "mismatch"}],
            )
            data = json.loads(sidecar.read_text(encoding="utf-8"))
            self.assertEqual(data["schema_version"], "eostage.worker-lineage-sidecar.v1")
            self.assertIn("generated_at_utc", data)
            self.assertEqual(data["skill_id"], "geodetic-qa-units")


if __name__ == "__main__":
    unittest.main()
