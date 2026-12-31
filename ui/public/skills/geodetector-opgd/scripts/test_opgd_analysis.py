#!/usr/bin/env python3
"""Offline unit tests for opgd_analysis.py and opgd_plot.py."""

from __future__ import annotations

import csv
import hashlib
import json
import math
import os
import random
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import opgd_analysis as opgd  # noqa: E402
import opgd_plot  # noqa: E402


def _sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class _FakeRasterDataset:
    """Minimal stdlib stub matching rasterio dataset context-manager interface."""

    def __init__(
        self,
        data: list[list[float]],
        crs: str,
        transform: tuple[float, float, float, float, float, float],
        nodata: float | None = None,
    ) -> None:
        self._data = data
        self.crs = crs
        self.transform = transform
        self.nodata = nodata

    def __enter__(self) -> "_FakeRasterDataset":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> bool:
        return False

    def read(self, band: int) -> list[list[float]]:
        assert band == 1
        return self._data


class OpgdAnalysisTests(unittest.TestCase):
    def test_exact_analytical_known_q_and_f_lambda_verification(self) -> None:
        # Case 1: Exact q = 0.750000000000
        # 3 balanced strata (N_h = 4, N = 12), means = {-3, 0, +3}, sigma_h^2 = 2.0
        # SSW = 24, SSB = 72, SST = 96 => q = 72/96 = 0.75
        # F = ((12 - 3) / (3 - 1)) * (0.75 / 0.25) = 13.5
        # lambda = (sum(mu_h^2) - (1/N)*(sum(sqrt(N_h)*mu_h))^2) / (SST / N) = (18 - 0) / 8 = 2.25
        s2 = math.sqrt(2.0)
        y_75 = [
            -3.0 - s2, -3.0 - s2, -3.0 + s2, -3.0 + s2,
            0.0 - s2, 0.0 - s2, 0.0 + s2, 0.0 + s2,
            3.0 - s2, 3.0 - s2, 3.0 + s2, 3.0 + s2,
        ]
        strata_12 = ["A"] * 4 + ["B"] * 4 + ["C"] * 4
        res_75 = opgd.factor_detector(y_75, strata_12, min_stratum_size=2)
        self.assertTrue(res_75["valid"])
        self.assertLess(abs(res_75["_q_raw"] - 0.75), 1e-12)
        self.assertLess(abs(res_75["f_stat"] - 13.5), 1e-6)
        self.assertLess(abs(res_75["lambda"] - 2.25), 1e-6)
        self.assertEqual(res_75["df1"], 2)
        self.assertEqual(res_75["df2"], 9)

        # Case 2: Exact q = 8/11
        # A = [-3, -3, -1, -1], B = [-1, -1, 1, 1], C = [1, 1, 3, 3]
        # SSW = 12, SST = 44 => q = 32 / 44 = 8 / 11
        y_8_11 = [-3.0, -3.0, -1.0, -1.0, -1.0, -1.0, 1.0, 1.0, 1.0, 1.0, 3.0, 3.0]
        res_8_11 = opgd.factor_detector(y_8_11, strata_12, min_stratum_size=2)
        self.assertTrue(res_8_11["valid"])
        self.assertLess(abs(res_8_11["_q_raw"] - (8.0 / 11.0)), 1e-12)

        # Case 3: Perfect stratification q = 1.0 exact
        y_perfect = [1.0, 1.0, 1.0, 1.0, 5.0, 5.0, 5.0, 5.0, 9.0, 9.0, 9.0, 9.0]
        res_perfect = opgd.factor_detector(y_perfect, strata_12, min_stratum_size=2)
        self.assertTrue(res_perfect["valid"])
        self.assertLess(abs(res_perfect["_q_raw"] - 1.0), 1e-12)
        self.assertIsNone(res_perfect["f_stat"])
        self.assertEqual(res_perfect["p_value"], 0.0)

        # Case 4: Zero explanatory power q = 0.0 exact (identical stratum distributions)
        y_zero = [-2.0, -1.0, 1.0, 2.0] * 3
        res_zero = opgd.factor_detector(y_zero, strata_12, min_stratum_size=2)
        self.assertTrue(res_zero["valid"])
        self.assertLess(abs(res_zero["_q_raw"] - 0.0), 1e-12)
        self.assertGreater(res_zero["p_value"], 0.5)

    def test_factor_detector_separates_strong_signal_and_rejects_singleton_stratum(self) -> None:
        y = [1.0, 1.1, 0.9, 1.05, 5.0, 5.1, 4.9, 5.05, 10.0, 9.9, 10.1, 10.05]
        strata = ["A", "A", "A", "A", "B", "B", "B", "B", "C", "C", "C", "C"]
        res = opgd.factor_detector(y, strata, min_stratum_size=2)
        self.assertTrue(res["valid"])
        self.assertGreater(res["q"], 0.99)
        self.assertLess(res["p_value"], 1e-4)

        strata_singleton = ["A", "A", "A", "A", "B", "B", "B", "B", "C", "C", "C", "SOLO"]
        rejected = opgd.factor_detector(y, strata_singleton, min_stratum_size=2)
        self.assertFalse(rejected["valid"])
        self.assertEqual(rejected["reason"], "STRATUM_BELOW_MIN_SIZE")
        self.assertEqual(rejected["min_stratum_count"], 1)

    def test_geometric_discretization_beats_equal_on_power_law_and_handles_edge_cases(self) -> None:
        # Positive exponential/power-law driver spanning [1, 10000] with step response at {10, 100, 1000}
        x_pos: list[float] = []
        y_step: list[float] = []
        bands = [
            (1.0, 9.5, 10.0),
            (10.5, 95.0, 30.0),
            (105.0, 950.0, 60.0),
            (1050.0, 10000.0, 100.0),
        ]
        for lo, hi, y_val in bands:
            for idx in range(20):
                frac = idx / 19.0
                x_pos.append(lo * ((hi / lo) ** frac))
                y_step.append(y_val)

        geo_disc = opgd.discretize_series_with_meta(x_pos, "geometric", 4)
        self.assertIsNotNone(geo_disc)
        geo_labels, geo_edges, geo_meta = geo_disc  # type: ignore[misc]
        self.assertEqual(geo_meta["shift_applied"], 0.0)
        self.assertEqual(len(geo_edges), 5)
        fd_geo = opgd.factor_detector(y_step, geo_labels, min_stratum_size=2)
        self.assertTrue(fd_geo["valid"])
        self.assertGreater(fd_geo["q"], 0.98)

        eq_disc = opgd.discretize_series(x_pos, "equal", 4)
        self.assertIsNotNone(eq_disc)
        eq_labels, _ = eq_disc  # type: ignore[misc]
        fd_eq = opgd.factor_detector(y_step, eq_labels, min_stratum_size=2)
        self.assertTrue(fd_eq["valid"])
        self.assertGreater(fd_geo["_q_raw"] - fd_eq["_q_raw"], 0.15)

        # Signed driver [-50, +50]: deterministic shift = 1.0 - (-50.0) = 51.0
        x_signed = [-50.0 + i * 2.5 for i in range(41)]
        signed_disc = opgd.discretize_series_with_meta(
            x_signed, "geometric", 4, allow_geometric_shift=True
        )
        self.assertIsNotNone(signed_disc)
        _, signed_edges, signed_meta = signed_disc  # type: ignore[misc]
        self.assertAlmostEqual(signed_meta["shift_applied"], 51.0, places=9)
        self.assertTrue(
            all(signed_edges[i] < signed_edges[i + 1] for i in range(len(signed_edges) - 1))
        )

        # Fail closed when allow_geometric_shift=False on signed or zero-containing data
        self.assertIsNone(
            opgd.discretize_series(x_signed, "geometric", 4, allow_geometric_shift=False)
        )
        x_zero = [0.0, 1.0, 10.0, 100.0, 1000.0]
        self.assertIsNone(
            opgd.discretize_series(x_zero, "geometric", 3, allow_geometric_shift=False)
        )
        zero_shifted = opgd.discretize_series_with_meta(
            x_zero, "geometric", 3, allow_geometric_shift=True
        )
        self.assertIsNotNone(zero_shifted)
        self.assertAlmostEqual(zero_shifted[2]["shift_applied"], 1.0, places=9)  # type: ignore[index]

        # Constant driver -> None
        self.assertIsNone(opgd.discretize_series([7.0] * 12, "geometric", 3))

    def test_interaction_classifier_and_end_to_end_xor_nonlinear_enhance(self) -> None:
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.2), "nonlinear-weaken")
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.4), "uni-weaken")
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.65), "bi-enhance")
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.8), "independent")
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.92), "nonlinear-enhance")

        # Pure XOR interaction: each factor alone has q = 0, joint has q = 1.0 -> nonlinear-enhance
        s1 = ["0"] * 8 + ["1"] * 8
        s2 = (["0"] * 4 + ["1"] * 4) * 2
        y_xor = [0.0] * 4 + [10.0] * 4 + [10.0] * 4 + [0.0] * 4
        q1 = opgd.factor_detector(y_xor, s1)["_q_raw"]
        q2 = opgd.factor_detector(y_xor, s2)["_q_raw"]
        inter = opgd.interaction_detector(y_xor, {"x1": s1, "x2": s2}, {"x1": q1, "x2": q2})[0]
        self.assertEqual(inter["interaction_type"], "nonlinear-enhance")
        self.assertAlmostEqual(inter["q_interaction"], 1.0, places=6)
        self.assertEqual(inter["singleton_joint_strata"], 0)

    def test_risk_detector_benjamini_hochberg_fdr(self) -> None:
        rng = random.Random(99)
        y = (
            [rng.gauss(0.0, 1.0) for _ in range(15)]
            + [rng.gauss(0.6, 1.0) for _ in range(15)]
            + [rng.gauss(5.0, 1.0) for _ in range(15)]
            + [rng.gauss(5.2, 1.0) for _ in range(15)]
        )
        strata = ["S0"] * 15 + ["S1"] * 15 + ["S2"] * 15 + ["S3"] * 15
        raw_risk = opgd.risk_detector(y, strata, alpha=0.05, fdr=False)
        fdr_risk = opgd.risk_detector(y, strata, alpha=0.05, fdr=True)
        self.assertIsNone(raw_risk["fdr_method"])
        self.assertEqual(fdr_risk["fdr_method"], "benjamini_hochberg")
        for p_raw, p_fdr in zip(raw_risk["pairwise"], fdr_risk["pairwise"]):
            self.assertIn("p_adjusted", p_fdr)
            self.assertGreaterEqual(p_fdr["p_adjusted"], p_raw["p_value"])
            self.assertLessEqual(p_fdr["p_adjusted"], 1.0)

    def test_end_to_end_opgd_pipeline_plots_and_lineage_sidecar(self) -> None:
        rng = random.Random(7)
        n = 90
        x_strong = (
            [rng.gauss(10.0, 1.0) for _ in range(30)]
            + [rng.gauss(50.0, 1.0) for _ in range(30)]
            + [rng.gauss(90.0, 1.0) for _ in range(30)]
        )
        x_weak = [rng.uniform(0.0, 100.0) for _ in range(n)]
        litho = ["clay"] * 30 + ["sand"] * 30 + ["rock"] * 30
        y = (
            [rng.gauss(-40.0, 2.0) for _ in range(30)]
            + [rng.gauss(-15.0, 2.0) for _ in range(30)]
            + [rng.gauss(0.0, 2.0) for _ in range(30)]
        )

        records = [
            {
                "vel": f"{y[i]:.4f}",
                "gw_drop": f"{x_strong[i]:.4f}",
                "noise_var": f"{x_weak[i]:.4f}",
                "lithology": litho[i],
            }
            for i in range(n)
        ]
        records_with_missing = [
            *records,
            {"vel": "", "gw_drop": "10.0", "noise_var": "5.0", "lithology": "clay"},
        ]

        blocked = opgd.run_opgd_from_records(
            records_with_missing,
            target_col="vel",
            continuous_factors=["gw_drop", "noise_var"],
            discrete_factors=["lithology"],
            confirm_clean=False,
        )
        self.assertFalse(blocked["ok"])
        self.assertEqual(blocked["error_code"], "PREFLIGHT_CONFIRMATION_REQUIRED")

        res = opgd.run_opgd_from_records(
            records_with_missing,
            target_col="vel",
            continuous_factors=["gw_drop", "noise_var"],
            discrete_factors=["lithology"],
            ecological_method="wang_ssw_ratio",
            confirm_clean=True,
        )
        self.assertTrue(res["ok"])
        self.assertEqual(res["row_counts"]["dropped_missing"], 1)
        self.assertEqual(res["row_counts"]["analyzed"], n)
        self.assertGreater(res["factor_detector"]["gw_drop"]["q"], 0.90)
        self.assertLess(res["factor_detector"]["noise_var"]["q"], 0.25)
        self.assertIn("search_grid", res["discretization"]["gw_drop"])
        self.assertGreater(len(res["discretization"]["gw_drop"]["search_grid"]), 0)

        litho_risk = res["risk_detector"]["lithology"]
        self.assertEqual(litho_risk["test"], "welch_t_two_sided")
        self.assertTrue(all(pair["significant"] for pair in litho_risk["pairwise"]))
        eco_pair = next(
            e
            for e in res["ecological_detector"]
            if {e["factor_1"], e["factor_2"]} == {"gw_drop", "noise_var"}
        )
        self.assertEqual(eco_pair["method"], "wang_ssw_ratio")
        self.assertTrue(eco_pair["significant"])

        # CLI end-to-end with manifest, plots, and _eostage_common lineage sidecar
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            csv_path = tmp_dir / "sample.csv"
            with csv_path.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(
                    handle, fieldnames=["vel", "gw_drop", "noise_var", "lithology"]
                )
                writer.writeheader()
                writer.writerows(records)
            out_dir = tmp_dir / "out"
            rc = opgd.main(
                [
                    "--input",
                    str(csv_path),
                    "--target",
                    "vel",
                    "--factors",
                    "gw_drop,noise_var",
                    "--discrete-factors",
                    "lithology",
                    "--ecological-method",
                    "gd_q_ratio",
                    "--fdr",
                    "--plot",
                    "--out-dir",
                    str(out_dir),
                ]
            )
            self.assertEqual(rc, 0)
            res_path = out_dir / "opgd_results.json"
            manifest_path = out_dir / "opgd_manifest.json"
            # Strict JSON parse (no NaN/Infinity)
            parsed_res = json.loads(
                res_path.read_text(encoding="utf-8"),
                parse_constant=lambda c: (_ for _ in ()).throw(ValueError(f"Non-finite constant: {c}")),
            )
            self.assertTrue(parsed_res["ok"])
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(manifest["schema_version"], "eostage.opgd-manifest.v1")
            self.assertEqual(len(manifest["input_sha256"]), 64)
            self.assertEqual(len(manifest["output_results_sha256"]), 64)
            self.assertEqual(manifest["parameters"]["ecological_method"], "gd_q_ratio")
            self.assertTrue(manifest["parameters"]["fdr"])

            # Verify lineage sidecar when _eostage_common is present
            if opgd._COMMON is not None:
                sidecar_path = out_dir / ".eostage_lineage_sidecar.json"
                self.assertTrue(sidecar_path.is_file())
                sidecar = json.loads(sidecar_path.read_text(encoding="utf-8"))
                self.assertEqual(sidecar["schema_version"], "eostage.worker-lineage-sidecar.v1")
                self.assertEqual(sidecar["skill_id"], "geodetector-opgd")
                by_role = {o["role"]: o for o in sidecar["outputs"]}
                self.assertEqual(by_role["opgd_results_json"]["sha256"], _sha256_file(res_path))
                self.assertEqual(
                    by_role["opgd_manifest_json"]["sha256"], _sha256_file(manifest_path)
                )

            # Verify chart outputs if matplotlib is installed
            try:
                import matplotlib  # noqa: F401

                has_mpl = True
            except ImportError:
                has_mpl = False

            if has_mpl:
                png_path = out_dir / "opgd_summary.png"
                svg_path = out_dir / "opgd_summary.svg"
                self.assertTrue(png_path.is_file())
                self.assertTrue(svg_path.is_file())
                self.assertTrue(png_path.read_bytes().startswith(b"\x89PNG\r\n\x1a\n"))
                self.assertIn("<svg", svg_path.read_text(encoding="utf-8"))
                if opgd._COMMON is not None:
                    self.assertEqual(by_role["opgd_summary_png"]["sha256"], _sha256_file(png_path))
                    self.assertEqual(by_role["opgd_summary_svg"]["sha256"], _sha256_file(svg_path))

    def test_plot_missing_matplotlib_and_standalone_common_fallback(self) -> None:
        rng = random.Random(11)
        records = [
            {
                "y": f"{(10.0 if i < 20 else 30.0) + rng.gauss(0, 0.5):.4f}",
                "x1": f"{i + 1:.2f}",
            }
            for i in range(40)
        ]
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            csv_path = tmp_dir / "mini.csv"
            with csv_path.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=["y", "x1"])
                writer.writeheader()
                writer.writerows(records)

            # 1. Missing matplotlib degrades gracefully in opgd_analysis.main
            out_no_mpl = tmp_dir / "out_no_mpl"
            with mock.patch.object(
                opgd_plot,
                "_load_matplotlib",
                side_effect=opgd_plot.PlotDependencyError("matplotlib missing"),
            ):
                rc = opgd.main(
                    [
                        "--input",
                        str(csv_path),
                        "--target",
                        "y",
                        "--factors",
                        "x1",
                        "--plot",
                        "--out-dir",
                        str(out_no_mpl),
                    ]
                )
                self.assertEqual(rc, 0)
                res_doc = json.loads((out_no_mpl / "opgd_results.json").read_text(encoding="utf-8"))
                self.assertTrue(any("Plotting skipped" in w for w in res_doc["warnings"]))
                # Standalone opgd_plot CLI returns code 3 on missing matplotlib
                plot_rc = opgd_plot.main(
                    ["--results", str(out_no_mpl / "opgd_results.json"), "--out-dir", str(out_no_mpl)]
                )
                self.assertEqual(plot_rc, 3)

            # 2. Standalone fallback when _eostage_common is absent
            out_standalone = tmp_dir / "out_standalone"
            with mock.patch.object(opgd, "_COMMON", None):
                rc_s = opgd.main(
                    [
                        "--input",
                        str(csv_path),
                        "--target",
                        "y",
                        "--factors",
                        "x1",
                        "--no-plot",
                        "--out-dir",
                        str(out_standalone),
                    ]
                )
                self.assertEqual(rc_s, 0)
                self.assertTrue((out_standalone / "opgd_results.json").is_file())
                self.assertTrue((out_standalone / "opgd_manifest.json").is_file())
                self.assertFalse((out_standalone / ".eostage_lineage_sidecar.json").exists())

    def test_raster_array_sampler_preserves_zero_excludes_nodata_and_validates_transforms(
        self,
    ) -> None:
        target = [
            [0.0, -9999.0, 5.0, 5.1],
            [0.1, 0.2, 5.2, math.nan],
            [10.0, 10.1, 10.2, 10.3],
        ]
        elev = [
            [100.0, 100.0, 200.0, 200.0],
            [105.0, 110.0, 205.0, 210.0],
            [300.0, 305.0, 310.0, 315.0],
        ]
        aligned_transform = (30.0, 0.0, 500000.0, 0.0, -30.0, 3400000.0)
        recs = opgd.sample_arrays_to_records(
            target,
            {"elev": elev},
            target_col="disp",
            target_nodata=-9999.0,
            stride=1,
            target_transform=aligned_transform,
            factor_transforms={"elev": aligned_transform},
        )
        self.assertEqual(len(recs), 10)
        self.assertTrue(any(r["disp"] == 0.0 for r in recs))
        self.assertTrue(all(r["disp"] != -9999.0 for r in recs))

        shifted_origin = (30.0, 0.0, 500015.0, 0.0, -30.0, 3400000.0)
        with self.assertRaisesRegex(ValueError, "Affine transform mismatch"):
            opgd.sample_arrays_to_records(
                target,
                {"elev": elev},
                target_col="disp",
                target_transform=aligned_transform,
                factor_transforms={"elev": shifted_origin},
            )

        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            t_path = tmp_dir / "target.tif"
            f_good = tmp_dir / "elev_good.tif"
            f_shifted = tmp_dir / "elev_shifted.tif"
            f_rotated = tmp_dir / "elev_rotated.tif"
            for p in (t_path, f_good, f_shifted, f_rotated):
                p.write_bytes(b"stub-geotiff")

            datasets = {
                t_path: _FakeRasterDataset(target, "EPSG:32648", aligned_transform, nodata=-9999.0),
                f_good: _FakeRasterDataset(elev, "EPSG:32648", aligned_transform, nodata=None),
                f_shifted: _FakeRasterDataset(elev, "EPSG:32648", shifted_origin, nodata=None),
                f_rotated: _FakeRasterDataset(
                    elev,
                    "EPSG:32648",
                    (30.0, 0.5, 500000.0, 0.0, -30.0, 3400000.0),
                    nodata=None,
                ),
            }

            good_recs, meta = opgd.load_raster_stack_records(
                t_path, {"elev": f_good}, target_col="disp", open_fn=datasets.__getitem__
            )
            self.assertEqual(len(good_recs), 10)
            self.assertEqual(meta["transform"], list(aligned_transform))

            with self.assertRaisesRegex(ValueError, "Affine transform mismatch"):
                opgd.load_raster_stack_records(
                    t_path, {"elev": f_shifted}, target_col="disp", open_fn=datasets.__getitem__
                )

            with self.assertRaisesRegex(ValueError, "Affine transform mismatch"):
                opgd.load_raster_stack_records(
                    t_path, {"elev": f_rotated}, target_col="disp", open_fn=datasets.__getitem__
                )

    def test_small_magnitude_mintpy_meters_per_year_noise_never_false_triggers_ecological(
        self,
    ) -> None:
        rng = random.Random(123)
        n = 50
        y = [rng.gauss(-0.002, 0.00008) for _ in range(n)]
        f1 = [rng.uniform(0.0, 1.0) for _ in range(n)]
        f2 = [rng.uniform(0.0, 1.0) for _ in range(n)]
        records = [
            {"vel_m_yr": f"{y[i]:.9f}", "f1": f"{f1[i]:.6f}", "f2": f"{f2[i]:.6f}"}
            for i in range(n)
        ]
        res = opgd.run_opgd_from_records(
            records,
            target_col="vel_m_yr",
            continuous_factors=["f1", "f2"],
            ecological_method="wang_ssw_ratio",
            confirm_clean=True,
        )
        self.assertTrue(res["ok"])
        for col in ("f1", "f2"):
            fd = res["factor_detector"][col]
            self.assertGreater(fd["ssw"], 0.0)
            self.assertGreater(fd["sst"], 0.0)
            self.assertNotIn("_q_raw", fd)
            self.assertNotIn("_ssw_raw", fd)
            self.assertNotIn("_sst_raw", fd)
        eco = res["ecological_detector"][0]
        self.assertIsNotNone(eco["f_stat"])
        self.assertGreater(eco["p_value"], 0.05)
        self.assertFalse(eco["significant"])

    def test_ecological_detector_unequal_n_keeps_df_paired_with_ssw(self) -> None:
        factors = {
            "small_n": {"n": 10, "ssw": 1.0, "_ssw_raw": 1.0, "q": 0.5, "_q_raw": 0.5},
            "large_n": {"n": 50, "ssw": 40.0, "_ssw_raw": 40.0, "q": 0.2, "_q_raw": 0.2},
        }
        eco = opgd.ecological_detector(factors, method="wang_ssw_ratio", alpha=0.05)[0]
        expected_f = (50 * 9 * 40.0) / (10 * 49 * 1.0)
        self.assertAlmostEqual(eco["f_stat"], expected_f, places=5)
        self.assertEqual(eco["df1"], 49)
        self.assertEqual(eco["df2"], 9)
        self.assertTrue(eco["significant"])

        zero_factors = {
            "a": {"n": 20, "ssw": 0.0, "_ssw_raw": 0.0, "q": 1.0, "_q_raw": 1.0},
            "b": {"n": 20, "ssw": 0.0, "_ssw_raw": 0.0, "q": 1.0, "_q_raw": 1.0},
        }
        zero_eco = opgd.ecological_detector(zero_factors, method="wang_ssw_ratio", alpha=0.05)[0]
        self.assertEqual(zero_eco["f_stat"], 1.0)
        self.assertFalse(zero_eco["significant"])

    def test_noncentral_f_pure_python_fallback_at_large_nc(self) -> None:
        saved_scipy = opgd._SCIPY_STATS
        try:
            opgd._SCIPY_STATS = None
            p_large = opgd.noncentral_f_sf(5_000_000.0, 2.0, 97.0, 2_000_000.0)
            self.assertLess(p_large, 1e-12)
            p_extreme = opgd.noncentral_f_sf(20_000_000.0, 2.0, 97.0, 10_000_000.0)
            self.assertLess(p_extreme, 1e-12)
            p_nonsig = opgd.noncentral_f_sf(1.0, 2.0, 97.0, 20_000.0)
            self.assertGreater(p_nonsig, 0.99)
        finally:
            opgd._SCIPY_STATS = saved_scipy

    def test_optimize_discretization_rejects_empty_intermediate_strata(self) -> None:
        # Bimodal factor with a huge empty gap: equal-width k=3..6 produces empty middle bins
        x = [i * 0.05 for i in range(20)] + [99.0 + i * 0.05 for i in range(20)]
        y = [10.0 + (i % 3) * 0.1 for i in range(20)] + [50.0 + (i % 3) * 0.1 for i in range(20)]
        opt = opgd.optimize_discretization(
            y, x, methods=("equal",), k_min=3, k_max=6, min_stratum_size=2
        )
        self.assertIsNone(opt["selected"])
        self.assertEqual(len(opt["candidates"]), 4)
        for cand in opt["candidates"]:
            self.assertFalse(cand["valid"])
            self.assertIsNone(cand["q"])
            self.assertIsNone(cand["p_value"])
            self.assertEqual(cand["min_stratum_count"], 0)
            self.assertEqual(cand["reason"], "EMPTY_STRATUM")

    def test_split_brain_relative_out_dir_and_mount_alias_under_zone_w(self) -> None:
        if opgd._COMMON is None:
            self.skipTest("_eostage_common not available")
        rng = random.Random(21)
        records = [
            {
                "y": f"{(5.0 if i < 20 else 25.0) + rng.gauss(0, 0.4):.4f}",
                "x1": f"{i + 1:.2f}",
            }
            for i in range(40)
        ]
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            raw_dir = base / "raw_mount"
            scratch = base / "scratch"
            outputs = scratch / "outputs"
            for d in (raw_dir, scratch, outputs):
                d.mkdir(parents=True, exist_ok=True)

            csv_path = raw_dir / "sample.csv"
            with csv_path.open("w", encoding="utf-8", newline="") as handle:
                writer = csv.DictWriter(handle, fieldnames=["y", "x1"])
                writer.writeheader()
                writer.writerows(records)

            env = {
                "EOSTAGE_WORKSPACE_SCRATCH": str(scratch),
                "EOSTAGE_OUTPUTS_DIR": str(outputs),
                "EOSTAGE_MOUNTS_JSON": json.dumps({"raw": str(raw_dir)}),
                "PROJ_NETWORK": "OFF",
            }
            orig_cwd = Path.cwd()
            try:
                os.chdir(scratch)
                with mock.patch.dict(os.environ, env, clear=False):
                    rc = opgd.main(
                        [
                            "--input",
                            "raw/sample.csv",
                            "--target",
                            "y",
                            "--factors",
                            "x1",
                            "--plot",
                            "--out-dir",
                            "opgd_run",
                        ]
                    )
                    self.assertEqual(rc, 0)

                    # Zero split-brain: NOTHING written to <scratch>/opgd_run
                    self.assertFalse((scratch / "opgd_run").exists())
                    # All outputs live under <outputs>/opgd_run
                    run_dir = outputs / "opgd_run"
                    self.assertTrue((run_dir / "opgd_results.json").is_file())
                    self.assertTrue((run_dir / "opgd_manifest.json").is_file())
                    # Sidecar flushed to EOSTAGE_OUTPUTS_DIR/.eostage_lineage_sidecar.json
                    sidecar_path = outputs / ".eostage_lineage_sidecar.json"
                    self.assertTrue(sidecar_path.is_file())
                    self.assertFalse((run_dir / ".eostage_lineage_sidecar.json").exists())
                    sidecar = json.loads(sidecar_path.read_text(encoding="utf-8"))
                    self.assertEqual(sidecar["inputs"][0]["rel_path"], "raw/sample.csv")
                    by_role = {o["role"]: o for o in sidecar["outputs"]}
                    self.assertEqual(by_role["opgd_results_json"]["rel_path"], "opgd_run/opgd_results.json")
                    self.assertEqual(by_role["opgd_manifest_json"]["rel_path"], "opgd_run/opgd_manifest.json")

                    try:
                        import matplotlib  # noqa: F401

                        has_mpl = True
                    except ImportError:
                        has_mpl = False
                    if has_mpl:
                        self.assertTrue((run_dir / "opgd_summary.png").is_file())
                        self.assertTrue((run_dir / "opgd_summary.svg").is_file())
                        self.assertEqual(
                            by_role["opgd_summary_png"]["rel_path"], "opgd_run/opgd_summary.png"
                        )
                        self.assertEqual(
                            by_role["opgd_summary_svg"]["rel_path"], "opgd_run/opgd_summary.svg"
                        )

                    # opgd_plot must reject traversal and reserved stems before writing
                    res_payload = json.loads((run_dir / "opgd_results.json").read_text(encoding="utf-8"))
                    for bad_stem in ("../escape", "sub/fig", "CON", "NUL.png"):
                        with self.assertRaises((opgd._COMMON.ZoneViolationError, ValueError)):
                            opgd_plot.render_opgd_summary(res_payload, "opgd_run", stem=bad_stem)
            finally:
                os.chdir(orig_cwd)


if __name__ == "__main__":
    unittest.main()
