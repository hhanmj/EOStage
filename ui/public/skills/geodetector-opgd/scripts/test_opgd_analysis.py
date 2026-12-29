#!/usr/bin/env python3
"""Offline unit tests for opgd_analysis.py (pure Python stdlib, zero third-party deps)."""

from __future__ import annotations

import csv
import json
import math
import random
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
import opgd_analysis as opgd  # noqa: E402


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
    def test_factor_detector_separates_strong_signal_and_rejects_singleton_stratum(self) -> None:
        # 3 clean strata with tight within-stratum variance -> high q and tiny p-value
        y = [1.0, 1.1, 0.9, 1.05, 5.0, 5.1, 4.9, 5.05, 10.0, 9.9, 10.1, 10.05]
        strata = ["A", "A", "A", "A", "B", "B", "B", "B", "C", "C", "C", "C"]
        res = opgd.factor_detector(y, strata, min_stratum_size=2)
        self.assertTrue(res["valid"])
        self.assertGreater(res["q"], 0.99)
        self.assertLess(res["p_value"], 1e-4)

        # Singleton stratum must be rejected when min_stratum_size=2
        strata_singleton = ["A", "A", "A", "A", "B", "B", "B", "B", "C", "C", "C", "SOLO"]
        rejected = opgd.factor_detector(y, strata_singleton, min_stratum_size=2)
        self.assertFalse(rejected["valid"])
        self.assertEqual(rejected["reason"], "STRATUM_BELOW_MIN_SIZE")
        self.assertEqual(rejected["min_stratum_count"], 1)

    def test_interaction_classifier_covers_all_five_canonical_classes(self) -> None:
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.2), "nonlinear-weaken")
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.4), "uni-weaken")
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.65), "bi-enhance")
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.8), "independent")
        self.assertEqual(opgd.classify_interaction(0.3, 0.5, 0.92), "nonlinear-enhance")

    def test_end_to_end_opgd_pipeline_and_preflight_gate_and_manifest(self) -> None:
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
        # Add one missing row to verify confirmation gate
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
        # Risk detector Welch t-test must detect large mean differences across clay/sand/rock
        litho_risk = res["risk_detector"]["lithology"]
        self.assertEqual(litho_risk["test"], "welch_t_two_sided")
        self.assertTrue(all(pair["significant"] for pair in litho_risk["pairwise"]))
        # Ecological detector must record explicit method & df
        eco_pair = next(
            e
            for e in res["ecological_detector"]
            if {e["factor_1"], e["factor_2"]} == {"gw_drop", "noise_var"}
        )
        self.assertEqual(eco_pair["method"], "wang_ssw_ratio")
        self.assertTrue(eco_pair["significant"])

        # CLI end-to-end with manifest JSON lineage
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
                    "--out-dir",
                    str(out_dir),
                ]
            )
            self.assertEqual(rc, 0)
            manifest = json.loads((out_dir / "opgd_manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["schema_version"], "eostage.opgd-manifest.v1")
            self.assertEqual(len(manifest["input_sha256"]), 64)
            self.assertEqual(len(manifest["output_results_sha256"]), 64)
            self.assertEqual(manifest["parameters"]["ecological_method"], "gd_q_ratio")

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
        # 12 cells minus 1 (-9999.0) and 1 (NaN) = 10 valid cells; 0.0 is strictly preserved!
        self.assertEqual(len(recs), 10)
        self.assertTrue(any(r["disp"] == 0.0 for r in recs))
        self.assertTrue(all(r["disp"] != -9999.0 for r in recs))

        # Identical CRS & shape but shifted origin / pixel size / rotation must be rejected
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
        # large_n has larger N*df_other*SSW: (50 * 9 * 40) / (10 * 49 * 1) = 36.734694, df=(49, 9)
        expected_f = (50 * 9 * 40.0) / (10 * 49 * 1.0)
        self.assertAlmostEqual(eco["f_stat"], expected_f, places=5)
        self.assertEqual(eco["df1"], 49)
        self.assertEqual(eco["df2"], 9)
        self.assertTrue(eco["significant"])

        # Equal zero SSW must return F=1.0 rather than inf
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
            # Extreme non-centrality path (half_nc > 2e6)
            p_extreme = opgd.noncentral_f_sf(20_000_000.0, 2.0, 97.0, 10_000_000.0)
            self.assertLess(p_extreme, 1e-12)
            # Small x at large nc must still yield upper-tail probability close to 1.0
            p_nonsig = opgd.noncentral_f_sf(1.0, 2.0, 97.0, 20_000.0)
            self.assertGreater(p_nonsig, 0.99)
        finally:
            opgd._SCIPY_STATS = saved_scipy


if __name__ == "__main__":
    unittest.main()
