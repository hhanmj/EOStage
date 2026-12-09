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


def passing_metrics() -> dict:
    return {
        "stable_rms": {"pixel_count": 100, "median_ratio": 1.0, "p95_ratio": 1.0},
        "dem_correlation": {
            "no": 0.1,
            "corrected": 0.1,
            "signed_delta": 0.0,
            "magnitude_delta": 0.0,
        },
        "valid_pixels": {"retention_ratio": 1.0},
        "high_signal_retention": {
            "verification_status": "VERIFIED",
            "method": "provided_fault_or_high_signal_mask",
            "paired_pixel_count": 100,
            "pixel_count": 100,
            "retention_ratio": 1.0,
            "field_correlation": 0.99,
        },
    }


class ModeQualityThresholdTests(unittest.TestCase):
    def test_identical_no_metrics_pass_and_retention_boundaries_are_explainable(self) -> None:
        metrics = passing_metrics()
        self.assertEqual(WORKER.classify_mode_quality(metrics, "no", "no"), ("PASS", []))

        metrics["valid_pixels"]["retention_ratio"] = 0.79
        status, reasons = WORKER.classify_mode_quality(metrics, "no", "no")
        self.assertEqual(status, "RISK")
        self.assertIn("VALID_PIXEL_RETENTION_OUT_OF_RANGE", {r["code"] for r in reasons})

        metrics["valid_pixels"]["retention_ratio"] = 0.49
        status, reasons = WORKER.classify_mode_quality(metrics, "no", "no")
        self.assertEqual(status, "FAIL")
        self.assertIn("VALID_PIXEL_SIGNAL_SEVERE_CHANGE", {r["code"] for r in reasons})

    def test_modes_are_required_and_baseline_cannot_masquerade_as_corrected_mode(self) -> None:
        metrics = passing_metrics()
        status, reasons = WORKER.classify_mode_quality(metrics, "height_correlation", "height_correlation")
        self.assertEqual(status, "FAIL")
        self.assertIn("INVALID_BASE_MODE", {r["code"] for r in reasons})
        self.assertIn("CORRECTED_MODE_NOT_DISTINCT", {r["code"] for r in reasons})

    def test_query_mode_resolution_fails_closed_for_derived_missing_provenance(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            (root / ".eostage_pipeline_tropo").write_text("no", encoding="utf-8")
            base_mode, corrected_mode, error = WORKER.resolve_query_quality_modes(
                root,
                root / "timeseries_corrected.h5",
                root / "velocity_corrected.h5",
                {},
                {},
            )
            self.assertEqual(base_mode, "no")
            self.assertEqual(corrected_mode, "unknown")
            self.assertEqual(error, "CORRECTED_MODE_PROVENANCE_MISSING")

    def test_dem_sign_flip_is_risk_but_magnitude_reduction_is_not(self) -> None:
        metrics = passing_metrics()
        metrics["dem_correlation"] = {
            "no": 0.1,
            "corrected": -0.6,
            "signed_delta": -0.7,
            "magnitude_delta": 0.5,
        }
        status, reasons = WORKER.classify_mode_quality(metrics, "no", "height_correlation")
        self.assertEqual(status, "RISK")
        self.assertIn("DEM_CORRELATION_INCREASE", {r["code"] for r in reasons})

        metrics["dem_correlation"] = {
            "no": -0.6,
            "corrected": -0.1,
            "signed_delta": 0.5,
            "magnitude_delta": -0.5,
        }
        self.assertEqual(WORKER.classify_mode_quality(metrics, "no", "height_correlation"), ("PASS", []))

    def test_high_signal_checks_actual_mask_and_paired_counts(self) -> None:
        metrics = passing_metrics()
        metrics["high_signal_retention"].update(
            {
                "pixel_count": 1,
                "paired_pixel_count": 100,
                "field_correlation": None,
            }
        )
        status, reasons = WORKER.classify_mode_quality(metrics, "no", "height_correlation")
        self.assertEqual(status, "RISK")
        self.assertIn("HIGH_SIGNAL_SAMPLE_INSUFFICIENT", {r["code"] for r in reasons})

        metrics["high_signal_retention"].update(
            {
                "pixel_count": 100,
                "paired_pixel_count": 1,
                "field_correlation": 0.99,
            }
        )
        status, reasons = WORKER.classify_mode_quality(metrics, "no", "height_correlation")
        self.assertEqual(status, "RISK")
        self.assertIn("HIGH_SIGNAL_PAIRED_SAMPLE_INSUFFICIENT", {r["code"] for r in reasons})

    def test_missing_signal_mask_is_explicitly_unverified_and_never_pass(self) -> None:
        metrics = passing_metrics()
        metrics["high_signal_retention"] = {
            "verification_status": "UNVERIFIED",
            "method": "mask_required",
            "paired_pixel_count": 100,
            "pixel_count": 0,
            "retention_ratio": None,
            "field_correlation": None,
        }
        status, reasons = WORKER.classify_mode_quality(metrics, "no", "no")
        self.assertEqual(status, "RISK")
        self.assertIn("SIGNAL_RETENTION_UNVERIFIED", {r["code"] for r in reasons})

    def test_dem_rise_and_severe_rms_rules(self) -> None:
        metrics = passing_metrics()
        metrics["stable_rms"]["median_ratio"] = 1.11
        metrics["dem_correlation"] = {
            "no": 0.02,
            "corrected": 0.61,
            "signed_delta": 0.59,
            "magnitude_delta": 0.59,
        }
        status, reasons = WORKER.classify_mode_quality(metrics, "no", "height_correlation")
        self.assertEqual(status, "RISK")
        self.assertIn("DEM_CORRELATION_INCREASE", {r["code"] for r in reasons})

        metrics["stable_rms"]["median_ratio"] = 1.51
        status, reasons = WORKER.classify_mode_quality(metrics, "no", "height_correlation")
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
        no_velocity[4:8, 4:8] = np.linspace(100.0, 140.0, 16, dtype=np.float32).reshape(4, 4)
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
        self.signal_mask = np.zeros(self.shape, dtype=np.uint8)
        self.signal_mask[4:8, 4:8] = 1
        self.paths = {
            "no_timeseries": self.root / "no_ts.h5",
            "no_velocity": self.root / "no_vel.h5",
            "corrected_timeseries": self.root / "corrected_ts.h5",
            "corrected_velocity": self.root / "corrected_vel.h5",
            "geometry": self.root / "geometry.h5",
            "temporal_coherence": self.root / "temporalCoherence.h5",
            "mask": self.root / "mask.h5",
            "signal_mask": self.root / "signal_mask.h5",
        }
        self._write_h5(self.paths["no_timeseries"], "timeseries", self.no_ts, dates=True, mode="no")
        self._write_h5(self.paths["corrected_timeseries"], "timeseries", self.corrected_ts, dates=True, mode="height_correlation")
        self._write_h5(self.paths["no_velocity"], "velocity", self.no_velocity / 1000.0, mode="no")
        self._write_h5(self.paths["corrected_velocity"], "velocity", self.corrected_velocity / 1000.0, mode="height_correlation")
        self._write_h5(self.paths["geometry"], "height", self.dem)
        self._write_h5(self.paths["temporal_coherence"], "temporalCoherence", self.tcoh)
        self._write_h5(self.paths["mask"], "mask", np.ones(self.shape, dtype=np.uint8))
        self._write_h5(self.paths["signal_mask"], "mask", self.signal_mask)

    def tearDown(self) -> None:
        self.temp.cleanup()

    def _write_h5(
        self,
        path: Path,
        key: str,
        values: np.ndarray,
        dates: bool = False,
        mode: str | None = None,
    ) -> None:
        with h5py.File(path, "w") as f:
            f.create_dataset(key, data=values)
            if dates:
                f.create_dataset("date", data=np.asarray(self.dates, dtype="S8"))
            if mode is not None:
                f.attrs["EOSTAGE_TROPO"] = mode

    def _cfg(self, corrected_mode: str = "height_correlation") -> dict[str, str]:
        return {
            "base_mode": "no",
            "corrected_mode": corrected_mode,
            **{k: str(v) for k, v in self.paths.items()},
        }

    def test_identical_no_products_pass_with_complete_metrics(self) -> None:
        cfg = self._cfg("no")
        cfg["corrected_timeseries"] = cfg["no_timeseries"]
        cfg["corrected_velocity"] = cfg["no_velocity"]
        verdict = WORKER.mode_quality(cfg)
        self.assertEqual(verdict["status"], "PASS")
        self.assertEqual(verdict["reasons"], [])
        self.assertEqual(verdict["base_mode"], "no")
        self.assertEqual(verdict["corrected_mode"], "no")
        self.assertEqual(len(verdict["verdict_id"]), 64)
        WORKER.validate_mode_quality_verdict(verdict)
        self.assertGreater(verdict["metrics"]["stable_rms"]["pixel_count"], 16)
        self.assertEqual(
            verdict["metrics"]["temporal_coherence"]["pixel_count"],
            verdict["metrics"]["velocity"]["pixel_count"],
        )

    def test_baseline_relabeled_as_height_correlation_fails(self) -> None:
        cfg = self._cfg("height_correlation")
        cfg["corrected_timeseries"] = cfg["no_timeseries"]
        cfg["corrected_velocity"] = cfg["no_velocity"]
        verdict = WORKER.mode_quality(cfg)
        self.assertEqual(verdict["status"], "FAIL")
        self.assertIn("CORRECTED_MODE_INPUT_MISMATCH", {r["code"] for r in verdict["reasons"]})

    def test_corrected_mode_provenance_must_match_declared_mode(self) -> None:
        cfg = self._cfg("no")
        verdict = WORKER.mode_quality(cfg)
        self.assertEqual(verdict["status"], "FAIL")
        self.assertIn("CORRECTED_MODE_PROVENANCE_MISMATCH", {r["code"] for r in verdict["reasons"]})

    def test_pass_validator_rejects_unproven_signal_mask_and_count_mismatch(self) -> None:
        cfg = self._cfg("no")
        cfg["corrected_timeseries"] = cfg["no_timeseries"]
        cfg["corrected_velocity"] = cfg["no_velocity"]
        verdict = WORKER.mode_quality(cfg)
        self.assertEqual(verdict["status"], "PASS")

        tampered = json.loads(json.dumps(verdict))
        tampered["inputs"]["signal_mask"] = None
        tampered["metrics"]["high_signal_retention"]["pixel_count"] = 1
        tampered = WORKER._seal_mode_quality_verdict(tampered)
        with self.assertRaises(WORKER.WorkerError):
            WORKER.validate_mode_quality_verdict(tampered)

        mismatched = json.loads(json.dumps(verdict))
        mismatched["metrics"]["temporal_coherence"]["count"] -= 1
        mismatched = WORKER._seal_mode_quality_verdict(mismatched)
        with self.assertRaises(WORKER.WorkerError):
            WORKER.validate_mode_quality_verdict(mismatched)

    def test_degraded_stable_rms_and_dem_correlation_are_risk(self) -> None:
        verdict = WORKER.mode_quality(self._cfg())
        self.assertEqual(verdict["status"], "RISK")
        codes = {r["code"] for r in verdict["reasons"]}
        self.assertIn("STABLE_RMS_MEDIAN_WORSE", codes)
        self.assertIn("DEM_CORRELATION_INCREASE", codes)
        self.assertGreater(verdict["metrics"]["stable_rms"]["median_ratio"], 1.10)
        self.assertGreater(verdict["metrics"]["dem_correlation"]["magnitude_delta"], 0.20)
        self.assertEqual(verdict["metrics"]["high_signal_retention"]["verification_status"], "VERIFIED")

    def test_missing_signal_mask_never_passes_even_for_identical_no_products(self) -> None:
        cfg = self._cfg("no")
        cfg["corrected_timeseries"] = cfg["no_timeseries"]
        cfg["corrected_velocity"] = cfg["no_velocity"]
        cfg.pop("signal_mask")
        verdict = WORKER.mode_quality(cfg)
        self.assertEqual(verdict["status"], "RISK")
        self.assertIn("SIGNAL_RETENTION_UNVERIFIED", {r["code"] for r in verdict["reasons"]})

    def test_one_pixel_high_signal_mask_is_risky(self) -> None:
        one_pixel = np.zeros(self.shape, dtype=np.uint8)
        one_pixel[4, 4] = 1
        self._write_h5(self.paths["signal_mask"], "mask", one_pixel)
        verdict = WORKER.mode_quality(self._cfg())
        self.assertEqual(verdict["status"], "RISK")
        self.assertIn("HIGH_SIGNAL_SAMPLE_INSUFFICIENT", {r["code"] for r in verdict["reasons"]})

    def test_quantiles_use_the_same_finite_paired_mask(self) -> None:
        with h5py.File(self.paths["corrected_velocity"], "r+") as f:
            values = f["velocity"][:]
            values[0, 0] = np.nan
            f["velocity"][:] = values
        with h5py.File(self.paths["temporal_coherence"], "r+") as f:
            values = f["temporalCoherence"][:]
            values[1, 1] = np.nan
            f["temporalCoherence"][:] = values
        verdict = WORKER.mode_quality(self._cfg())
        paired = verdict["metrics"]["valid_pixels"]["paired"]
        self.assertEqual(paired, self.shape[0] * self.shape[1] - 2)
        self.assertEqual(verdict["metrics"]["temporal_coherence"]["pixel_count"], paired)
        self.assertEqual(verdict["metrics"]["temporal_coherence"]["count"], paired)
        self.assertEqual(verdict["metrics"]["velocity"]["pixel_count"], paired)
        self.assertEqual(verdict["metrics"]["velocity"]["no"]["signed_mm_yr"]["count"], paired)
        self.assertEqual(verdict["metrics"]["velocity"]["corrected"]["signed_mm_yr"]["count"], paired)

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

    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="eostage-noto-quality-")
        self.signal_mask = Path(self.temp.name) / "fault_box_mask.h5"
        mask = np.zeros((3323, 3043), dtype=np.uint8)
        mask[2937:3018, 1242:1323] = 1
        with h5py.File(self.signal_mask, "w") as f:
            f.create_dataset("mask", data=mask)

    def tearDown(self) -> None:
        self.temp.cleanup()

    def cfg(self, corrected_mode: str) -> dict[str, str]:
        no_ts = str(self.NO / "timeseries_SET_ramp_demErr.h5")
        no_vel = str(self.NO / "velocity.h5")
        return {
            "base_mode": "no",
            "corrected_mode": corrected_mode,
            "no_timeseries": no_ts,
            "no_velocity": no_vel,
            "corrected_timeseries": no_ts if corrected_mode == "no" else str(self.HEIGHT / "derived" / "timeseries_corrected.h5"),
            "corrected_velocity": no_vel if corrected_mode == "no" else str(self.HEIGHT / "derived" / "velocity_corrected.h5"),
            "geometry": str(self.NO / "inputs" / "geometryGeo.h5"),
            "temporal_coherence": str(self.NO / "temporalCoherence.h5"),
            "mask": str(self.NO / "maskTempCoh.h5"),
            "signal_mask": str(self.signal_mask),
        }

    def test_noto_height_correlation_is_risk_with_real_fault_box_retention(self) -> None:
        verdict = WORKER.mode_quality(self.cfg("height_correlation"))
        self.assertEqual(verdict["status"], "RISK")
        stable = verdict["metrics"]["stable_rms"]
        self.assertAlmostEqual(stable["no_median_mm"], 2.8022, places=3)
        self.assertAlmostEqual(stable["corrected_median_mm"], 3.2858, places=3)
        self.assertAlmostEqual(verdict["metrics"]["dem_correlation"]["no"], 0.0220, places=3)
        self.assertAlmostEqual(verdict["metrics"]["dem_correlation"]["corrected"], 0.6083, places=3)
        self.assertAlmostEqual(
            verdict["metrics"]["high_signal_retention"]["retention_ratio"],
            1.1555,
            places=3,
        )

    def test_noto_no_baseline_is_pass_with_verified_signal_mask(self) -> None:
        verdict = WORKER.mode_quality(self.cfg("no"))
        self.assertEqual(verdict["status"], "PASS")
        self.assertEqual(verdict["reasons"], [])

    def test_production_query_fails_closed_when_derived_provenance_missing(self) -> None:
        mintpy_dir = Path(self.temp.name) / "mintpy_missing_attr"
        (mintpy_dir / "inputs").mkdir(parents=True)
        (mintpy_dir / "derived").mkdir()
        (mintpy_dir / ".eostage_pipeline_tropo").write_text("no", encoding="utf-8")
        links = {
            "timeseries_SET_ramp_demErr.h5": self.NO / "timeseries_SET_ramp_demErr.h5",
            "velocity.h5": self.NO / "velocity.h5",
            "temporalCoherence.h5": self.NO / "temporalCoherence.h5",
            "maskTempCoh.h5": self.NO / "maskTempCoh.h5",
            "inputs/geometryGeo.h5": self.NO / "inputs" / "geometryGeo.h5",
            "fault_box_mask.h5": self.signal_mask,
        }
        for relative, source in links.items():
            (mintpy_dir / relative).symlink_to(source)

        def link_without_tropo_attr(source: Path, target: Path) -> None:
            with h5py.File(source, "r") as src, h5py.File(target, "w") as dst:
                for key in src.keys():
                    dst[key] = h5py.ExternalLink(str(source), f"/{key}")
                for key, value in src.attrs.items():
                    if key != "EOSTAGE_TROPO":
                        dst.attrs[key] = value

        link_without_tropo_attr(
            self.HEIGHT / "derived" / "timeseries_corrected.h5",
            mintpy_dir / "derived" / "timeseries_corrected.h5",
        )
        link_without_tropo_attr(
            self.HEIGHT / "derived" / "velocity_corrected.h5",
            mintpy_dir / "derived" / "velocity_corrected.h5",
        )
        (mintpy_dir / "derived" / "mask_temp_coh.h5").symlink_to(
            self.HEIGHT / "derived" / "mask_temp_coh.h5"
        )
        result = WORKER.mode_query_result({
            "mintpy_dir": str(mintpy_dir),
            "preview_path": str(Path(self.temp.name) / "missing_attr_preview.png"),
            "signal_mask": str(mintpy_dir / "fault_box_mask.h5"),
        })
        self.assertTrue(result["ok"])
        self.assertEqual(result["mode_quality"]["status"], "FAIL")
        self.assertIn(
            "CORRECTED_MODE_PROVENANCE_MISSING",
            {reason["code"] for reason in result["mode_quality"]["reasons"]},
        )

    def test_production_query_result_exposes_and_persists_same_risk_verdict(self) -> None:
        mintpy_dir = Path(self.temp.name) / "mintpy"
        (mintpy_dir / "inputs").mkdir(parents=True)
        (mintpy_dir / "derived").mkdir()
        (mintpy_dir / ".eostage_pipeline_tropo").write_text("no", encoding="utf-8")
        links = {
            "timeseries_SET_ramp_demErr.h5": self.NO / "timeseries_SET_ramp_demErr.h5",
            "velocity.h5": self.NO / "velocity.h5",
            "temporalCoherence.h5": self.NO / "temporalCoherence.h5",
            "maskTempCoh.h5": self.NO / "maskTempCoh.h5",
            "inputs/geometryGeo.h5": self.NO / "inputs" / "geometryGeo.h5",
            "derived/timeseries_corrected.h5": self.HEIGHT / "derived" / "timeseries_corrected.h5",
            "derived/velocity_corrected.h5": self.HEIGHT / "derived" / "velocity_corrected.h5",
            "derived/mask_temp_coh.h5": self.HEIGHT / "derived" / "mask_temp_coh.h5",
            "fault_box_mask.h5": self.signal_mask,
        }
        for relative, source in links.items():
            (mintpy_dir / relative).symlink_to(source)
        result = WORKER.mode_query_result({
            "mintpy_dir": str(mintpy_dir),
            "preview_path": str(Path(self.temp.name) / "preview.png"),
            "signal_mask": str(mintpy_dir / "fault_box_mask.h5"),
        })
        self.assertTrue(result["ok"])
        self.assertEqual(result["mode_quality"]["status"], "RISK")
        persisted = json.loads((mintpy_dir / ".eostage" / "mode_quality.json").read_text(encoding="utf-8"))
        self.assertEqual(persisted, result["mode_quality"])


if __name__ == "__main__":
    unittest.main()
