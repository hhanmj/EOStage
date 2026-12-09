from __future__ import annotations

import importlib.util
import json
import os
import tempfile
import unittest
from pathlib import Path

try:
    import numpy as np
except ImportError:
    np = None

try:
    import h5py
except ImportError:  # Allows collection in lightweight Python environments.
    h5py = None

WORKER_PATH = Path(__file__).resolve().parents[1] / "src" / "insar_mintpy_worker.py"
SPEC = importlib.util.spec_from_file_location("insar_mintpy_worker_under_test", WORKER_PATH)
assert SPEC and SPEC.loader
WORKER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WORKER)


class ModeQualityThresholdTests(unittest.TestCase):
    def test_identical_metrics_pass_and_retention_boundaries_are_explainable(self) -> None:
        metrics = {
            "stable_rms": {"pixel_count": 100, "median_ratio": 1.0, "p95_ratio": 1.0},
            "dem_correlation": {"no": 0.1, "corrected": 0.1, "delta": 0.0},
            "valid_pixels": {"retention_ratio": 1.0},
            "high_signal_retention": {"retention_ratio": 1.0, "field_correlation": 0.99},
        }
        self.assertEqual(WORKER.classify_mode_quality(metrics), ("PASS", []))

        metrics["valid_pixels"]["retention_ratio"] = 0.79
        status, reasons = WORKER.classify_mode_quality(metrics)
        self.assertEqual(status, "RISK")
        self.assertIn("VALID_PIXEL_RETENTION_OUT_OF_RANGE", {r["code"] for r in reasons})

        metrics["valid_pixels"]["retention_ratio"] = 0.49
        status, reasons = WORKER.classify_mode_quality(metrics)
        self.assertEqual(status, "FAIL")
        self.assertIn("VALID_PIXEL_SIGNAL_SEVERE_CHANGE", {r["code"] for r in reasons})

    def test_dem_rise_and_severe_rms_rules(self) -> None:
        metrics = {
            "stable_rms": {"pixel_count": 100, "median_ratio": 1.11, "p95_ratio": 1.0},
            "dem_correlation": {"no": 0.02, "corrected": 0.61, "delta": 0.59},
            "valid_pixels": {"retention_ratio": 1.0},
            "high_signal_retention": {"retention_ratio": 1.0, "field_correlation": 0.99},
        }
        status, reasons = WORKER.classify_mode_quality(metrics)
        self.assertEqual(status, "RISK")
        self.assertIn("DEM_CORRELATION_INCREASE", {r["code"] for r in reasons})

        metrics["stable_rms"]["median_ratio"] = 1.51
        status, reasons = WORKER.classify_mode_quality(metrics)
        self.assertEqual(status, "FAIL")
        self.assertIn("STABLE_RMS_SEVERE_DEGRADATION", {r["code"] for r in reasons})


@unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy are required for MintPy HDF5 quality tests")
class ModeQualityHdf5Tests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.dates = ["20230101", "20230113", "20230125", "20230206", "20230218", "20230302"]
        rng = np.random.default_rng(42)
        self.shape = (48, 48)
        self.dem = np.linspace(0.0, 100.0, self.shape[0] * self.shape[1], dtype=np.float32).reshape(self.shape)
        self.tcoh = np.full(self.shape, 0.9, dtype=np.float32)
        no_velocity = rng.normal(0.0, 0.08, self.shape).astype(np.float32)
        no_velocity[4:8, 4:8] = 120.0
        self.no_velocity = no_velocity
        self.corrected_velocity = no_velocity + self.dem * 0.45
        t = np.arange(len(self.dates), dtype=np.float64)
        slope = rng.normal(0.0, 0.002, self.shape)
        slope[4:8, 4:8] = 0.2
        residual = rng.normal(0.0, 0.001, (len(self.dates), *self.shape))
        no_ts = slope[None, :, :] * t[:, None, None] + residual
        corrected_ts = no_ts.copy()
        stable = np.abs(no_velocity) <= 1.0
        corrected_ts[:, stable] *= 1.25
        self.no_ts = no_ts.astype(np.float32)
        self.corrected_ts = corrected_ts.astype(np.float32)
        self.paths = {
            "no_timeseries": self.root / "no_ts.h5",
            "no_velocity": self.root / "no_vel.h5",
            "corrected_timeseries": self.root / "corrected_ts.h5",
            "corrected_velocity": self.root / "corrected_vel.h5",
            "geometry": self.root / "geometry.h5",
            "temporal_coherence": self.root / "temporalCoherence.h5",
            "mask": self.root / "mask.h5",
        }
        self._write_h5(self.paths["no_timeseries"], "timeseries", self.no_ts, dates=True)
        self._write_h5(self.paths["corrected_timeseries"], "timeseries", self.corrected_ts, dates=True)
        self._write_h5(self.paths["no_velocity"], "velocity", self.no_velocity / 1000.0)
        self._write_h5(self.paths["corrected_velocity"], "velocity", self.corrected_velocity / 1000.0)
        self._write_h5(self.paths["geometry"], "height", self.dem)
        self._write_h5(self.paths["temporal_coherence"], "temporalCoherence", self.tcoh)
        self._write_h5(self.paths["mask"], "mask", np.ones(self.shape, dtype=np.uint8))

    def tearDown(self) -> None:
        self.temp.cleanup()

    def _write_h5(self, path: Path, key: str, values: np.ndarray, dates: bool = False) -> None:
        with h5py.File(path, "w") as f:
            f.create_dataset(key, data=values)
            if dates:
                f.create_dataset("date", data=np.asarray(self.dates, dtype="S8"))

    def _cfg(self, mode: str = "height_correlation") -> dict[str, str]:
        return {"mode": mode, **{k: str(v) for k, v in self.paths.items()}}

    def test_identical_no_products_pass_with_complete_metrics(self) -> None:
        cfg = self._cfg("no")
        cfg["corrected_timeseries"] = cfg["no_timeseries"]
        cfg["corrected_velocity"] = cfg["no_velocity"]
        verdict = WORKER.mode_quality(cfg)
        self.assertEqual(verdict["status"], "PASS")
        self.assertEqual(verdict["reasons"], [])
        self.assertGreater(verdict["metrics"]["stable_rms"]["pixel_count"], 16)
        self.assertIn("temporal_coherence", verdict["metrics"])
        self.assertIn("velocity", verdict["metrics"])

    def test_degraded_stable_rms_and_dem_correlation_are_risk(self) -> None:
        verdict = WORKER.mode_quality(self._cfg())
        self.assertEqual(verdict["status"], "RISK")
        codes = {r["code"] for r in verdict["reasons"]}
        self.assertIn("STABLE_RMS_MEDIAN_WORSE", codes)
        self.assertIn("DEM_CORRELATION_INCREASE", codes)
        self.assertGreater(verdict["metrics"]["stable_rms"]["median_ratio"], 1.10)
        self.assertGreater(verdict["metrics"]["dem_correlation"]["delta"], 0.20)
        self.assertGreater(verdict["metrics"]["high_signal_retention"]["pixel_count"], 0)

    def test_corrected_nan_signal_loss_is_fail(self) -> None:
        with h5py.File(self.paths["corrected_velocity"], "r+") as f:
            values = f["velocity"][:]
            values[8:, :] = np.nan
            f["velocity"][:] = values
        verdict = WORKER.mode_quality(self._cfg())
        self.assertEqual(verdict["status"], "FAIL")
        self.assertIn("VALID_PIXEL_SIGNAL_SEVERE_CHANGE", {r["code"] for r in verdict["reasons"]})


@unittest.skipUnless(
    h5py is not None
    and np is not None
    and os.environ.get("EOSTAGE_NOTO_REGRESSION") == "1"
    and bool(os.environ.get("EOSTAGE_NOTO_CASE_ROOT")),
    "set EOSTAGE_NOTO_REGRESSION=1 and EOSTAGE_NOTO_CASE_ROOT to run read-only Noto product regression",
)
class NotoRealProductRegressionTests(unittest.TestCase):
    ROOT = Path(os.environ.get("EOSTAGE_NOTO_CASE_ROOT", "")).expanduser()
    NO = ROOT / "noto-mintpy-science-review"
    HEIGHT = ROOT / "noto-height-correlation"

    def cfg(self, mode: str) -> dict[str, str]:
        no_ts = str(self.NO / "timeseries_SET_ramp_demErr.h5")
        no_vel = str(self.NO / "velocity.h5")
        return {
            "mode": mode,
            "no_timeseries": no_ts,
            "no_velocity": no_vel,
            "corrected_timeseries": no_ts if mode == "no" else str(self.HEIGHT / "derived" / "timeseries_corrected.h5"),
            "corrected_velocity": no_vel if mode == "no" else str(self.HEIGHT / "derived" / "velocity_corrected.h5"),
            "geometry": str(self.NO / "inputs" / "geometryGeo.h5"),
            "temporal_coherence": str(self.NO / "temporalCoherence.h5"),
            "mask": str(self.NO / "maskTempCoh.h5"),
        }

    def test_noto_height_correlation_is_risk(self) -> None:
        verdict = WORKER.mode_quality(self.cfg("height_correlation"))
        self.assertEqual(verdict["status"], "RISK")
        stable = verdict["metrics"]["stable_rms"]
        self.assertAlmostEqual(stable["no_median_mm"], 2.8022, places=3)
        self.assertAlmostEqual(stable["corrected_median_mm"], 3.2858, places=3)
        self.assertAlmostEqual(verdict["metrics"]["dem_correlation"]["no"], 0.0220, places=3)
        self.assertAlmostEqual(verdict["metrics"]["dem_correlation"]["corrected"], 0.6083, places=3)

    def test_noto_no_baseline_is_pass(self) -> None:
        verdict = WORKER.mode_quality(self.cfg("no"))
        self.assertEqual(verdict["status"], "PASS")
        self.assertEqual(verdict["reasons"], [])

    def test_production_query_result_exposes_and_persists_same_risk_verdict(self) -> None:
        with tempfile.TemporaryDirectory(prefix="eostage-noto-quality-query-") as temp_dir:
            mintpy_dir = Path(temp_dir) / "mintpy"
            (mintpy_dir / "inputs").mkdir(parents=True)
            (mintpy_dir / "derived").mkdir()
            links = {
                "timeseries_SET_ramp_demErr.h5": self.NO / "timeseries_SET_ramp_demErr.h5",
                "velocity.h5": self.NO / "velocity.h5",
                "temporalCoherence.h5": self.NO / "temporalCoherence.h5",
                "maskTempCoh.h5": self.NO / "maskTempCoh.h5",
                "inputs/geometryGeo.h5": self.NO / "inputs" / "geometryGeo.h5",
                "derived/timeseries_corrected.h5": self.HEIGHT / "derived" / "timeseries_corrected.h5",
                "derived/velocity_corrected.h5": self.HEIGHT / "derived" / "velocity_corrected.h5",
                "derived/mask_temp_coh.h5": self.HEIGHT / "derived" / "mask_temp_coh.h5",
            }
            for relative, source in links.items():
                (mintpy_dir / relative).symlink_to(source)
            result = WORKER.mode_query_result({
                "mintpy_dir": str(mintpy_dir),
                "preview_path": str(Path(temp_dir) / "preview.png"),
            })
            self.assertTrue(result["ok"])
            self.assertEqual(result["mode_quality"]["status"], "RISK")
            persisted = json.loads((mintpy_dir / ".eostage" / "mode_quality.json").read_text(encoding="utf-8"))
            self.assertEqual(persisted, result["mode_quality"])


if __name__ == "__main__":
    unittest.main()
