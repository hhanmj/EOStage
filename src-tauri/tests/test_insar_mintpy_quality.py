from __future__ import annotations

import importlib.util
import json
import os
import shutil
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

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


def external_link_h5(
    source: Path,
    target: Path,
    keep_tropo_attr: bool,
    tropo_attr: str | None = None,
) -> None:
    with h5py.File(source, "r") as src, h5py.File(target, "w") as dst:
        for key in src.keys():
            dst[key] = h5py.ExternalLink(str(source), f"/{key}")
        for key, value in src.attrs.items():
            if key != "EOSTAGE_TROPO" or keep_tropo_attr:
                dst.attrs[key] = value
        if tropo_attr is not None:
            dst.attrs["EOSTAGE_TROPO"] = tropo_attr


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

    def test_query_mode_resolution_uses_true_no_baseline_for_corrected_pipeline(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            (root / ".eostage_pipeline_tropo").write_text("pyaps", encoding="utf-8")
            self.assertEqual(
                WORKER.resolve_query_quality_modes(
                    root,
                    root / "timeseries_corrected.h5",
                    root / "velocity_corrected.h5",
                    {"EOSTAGE_TROPO": "pyaps"},
                    {"EOSTAGE_TROPO": "pyaps"},
                ),
                ("no", "pyaps", None),
            )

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

            base_mode, corrected_mode, error = WORKER.resolve_query_quality_modes(
                root,
                root / "timeseries_corrected.h5",
                root / "velocity_corrected.h5",
                {"EOSTAGE_TROPO": "height_correlation"},
                {},
            )
            self.assertEqual((base_mode, corrected_mode, error), ("no", "unknown", "CORRECTED_MODE_PROVENANCE_MISSING"))

            base_mode, corrected_mode, error = WORKER.resolve_query_quality_modes(
                root,
                root / "timeseries_corrected.h5",
                root / "velocity_corrected.h5",
                {"EOSTAGE_TROPO": "height_correlation"},
                {"EOSTAGE_TROPO": "no"},
            )
            self.assertEqual(error, "CORRECTED_MODE_PROVENANCE_MISMATCH")

            base_mode, corrected_mode, error = WORKER.resolve_query_quality_modes(
                root,
                root / "timeseries_corrected.h5",
                root / "velocity_corrected.h5",
                {"EOSTAGE_TROPO": "height_correlation"},
                {"EOSTAGE_TROPO": "height_correlation"},
            )
            self.assertEqual((base_mode, corrected_mode, error), ("no", "height_correlation", None))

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

    def test_pass_schema_requires_dem_delta_fields_even_after_reseal(self) -> None:
        fixture = Path(__file__).parent / "fixtures" / "insar_mode_quality_pass.json"
        verdict = json.loads(fixture.read_text(encoding="utf-8"))
        WORKER.validate_mode_quality_verdict(verdict)
        for field in ("signed_delta", "absolute_change"):
            tampered = json.loads(json.dumps(verdict))
            del tampered["metrics"]["dem_correlation"][field]
            tampered = WORKER._seal_mode_quality_verdict(tampered)
            with self.assertRaises(WORKER.WorkerError):
                WORKER.validate_mode_quality_verdict(tampered)

    def test_pass_validator_requires_explicit_no_baseline_provenance(self) -> None:
        fixture = Path(__file__).parent / "fixtures" / "insar_mode_quality_pass.json"
        verdict = json.loads(fixture.read_text(encoding="utf-8"))
        verdict["provenance"]["base_observed_modes"] = []
        verdict["provenance"]["base_timeseries_mode"] = ""
        verdict["provenance"]["base_velocity_mode"] = ""
        verdict = WORKER._seal_mode_quality_verdict(verdict)
        with self.assertRaises(WORKER.WorkerError):
            WORKER.validate_mode_quality_verdict(verdict)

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

        dem_tampered = json.loads(json.dumps(verdict))
        dem_tampered["metrics"]["dem_correlation"].update(
            {"no": 0.1, "corrected": -0.6, "signed_delta": -0.7, "magnitude_delta": 0.0, "absolute_change": 0.0}
        )
        dem_tampered = WORKER._seal_mode_quality_verdict(dem_tampered)
        with self.assertRaises(WORKER.WorkerError):
            WORKER.validate_mode_quality_verdict(dem_tampered)

        null_quantile = json.loads(json.dumps(verdict))
        null_quantile["metrics"]["temporal_coherence"]["p50"] = None
        null_quantile = WORKER._seal_mode_quality_verdict(null_quantile)
        with self.assertRaises(WORKER.WorkerError):
            WORKER.validate_mode_quality_verdict(null_quantile)

        unordered_quantile = json.loads(json.dumps(verdict))
        unordered_quantile["metrics"]["temporal_coherence"].update({"p05": 3.0, "p50": 2.0, "p95": 1.0})
        unordered_quantile = WORKER._seal_mode_quality_verdict(unordered_quantile)
        with self.assertRaises(WORKER.WorkerError):
            WORKER.validate_mode_quality_verdict(unordered_quantile)

        invalid_counts = json.loads(json.dumps(verdict))
        invalid_counts["metrics"]["valid_pixels"].update(
            {"no": 1, "corrected": 999, "paired": 1, "retention_ratio": 1.0}
        )
        invalid_counts = WORKER._seal_mode_quality_verdict(invalid_counts)
        with self.assertRaises(WORKER.WorkerError):
            WORKER.validate_mode_quality_verdict(invalid_counts)

    def test_resolve_no_quality_files_rejects_unverified_timeseries_base(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            base = root / "timeseries_base.h5"
            self._write_h5(base, "timeseries", self.no_ts, dates=True, mode="pyaps")
            self._write_h5(root / "velocity.h5", "velocity", self.no_velocity / 1000.0)
            no_ts, _ = WORKER.resolve_no_quality_files(root)
            self.assertIsNone(no_ts)
            WORKER._stamp_h5_tropo(base, "no")
            no_ts, _ = WORKER.resolve_no_quality_files(root)
            self.assertEqual(no_ts, base)

    def test_invert_network_preserves_and_stamps_true_no_source(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            cfg_path = root / "smallbaselineApp.cfg"
            cfg_path.write_text("mintpy.troposphericDelay.method = pyaps\n", encoding="utf-8")
            previous_cwd = Path.cwd()

            def fake_main(args: list[str]) -> None:
                step = args[args.index("--dostep") + 1]
                if step == "invert_network":
                    self._write_h5(root / "timeseries.h5", "timeseries", self.no_ts, dates=True)
                elif step == "correct_troposphere":
                    shutil.copy2(root / "timeseries.h5", root / "timeseries_ERA5.h5")

            fake_cli = types.ModuleType("mintpy.cli")
            fake_cli.smallbaselineApp = types.SimpleNamespace(main=fake_main)
            fake_mintpy = types.ModuleType("mintpy")
            fake_mintpy.cli = fake_cli
            try:
                with mock.patch.dict(sys.modules, {"mintpy": fake_mintpy, "mintpy.cli": fake_cli}), mock.patch.object(
                    WORKER, "_check_pyaps_prerequisites"
                ):
                    WORKER.mode_run_stage({"mintpy_dir": str(root), "cfg_path": str(cfg_path), "step": "invert_network"})
                    self.assertFalse((root / "timeseries_base.h5").exists())
                    self.assertEqual(WORKER._read_quality_mode_attrs(root / "timeseries.h5")["timeseries"], "no")
                    self.assertEqual(WORKER._read_quality_mode_attrs(root / WORKER.NO_BASELINE_SOURCE)["timeseries"], "no")
                    WORKER.mode_run_stage({
                        "mintpy_dir": str(root),
                        "cfg_path": str(cfg_path),
                        "step": "correct_troposphere",
                        "tropo_method": "pyaps",
                    })
            finally:
                os.chdir(previous_cwd)
            self.assertEqual(WORKER._read_quality_mode_attrs(root / "timeseries.h5")["timeseries"], "no")
            self.assertEqual(WORKER._read_quality_mode_attrs(root / WORKER.NO_BASELINE_SOURCE)["timeseries"], "no")
            self.assertEqual(WORKER._read_quality_mode_attrs(root / "timeseries_base.h5")["timeseries"], "pyaps")
            self.assertEqual(WORKER._read_quality_mode_attrs(root / "timeseries_ERA5.h5")["timeseries"], "pyaps")

    def test_correct_troposphere_revert_to_no_and_reject_stale_derived_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            (root / "derived").mkdir()
            cfg_path = root / "smallbaselineApp.cfg"
            cfg_path.write_text("mintpy.troposphericDelay.method = pyaps\n", encoding="utf-8")
            previous_cwd = Path.cwd()

            def fake_main(args: list[str]) -> None:
                step = args[args.index("--dostep") + 1]
                if step == "invert_network":
                    self._write_h5(root / "timeseries.h5", "timeseries", self.no_ts, dates=True)
                elif step == "correct_troposphere":
                    self._write_h5(root / "timeseries_ERA5.h5", "timeseries", self.corrected_ts, dates=True)

            fake_cli = types.ModuleType("mintpy.cli")
            fake_cli.smallbaselineApp = types.SimpleNamespace(main=fake_main)
            fake_mintpy = types.ModuleType("mintpy")
            fake_mintpy.cli = fake_cli
            try:
                with mock.patch.dict(sys.modules, {"mintpy": fake_mintpy, "mintpy.cli": fake_cli}), mock.patch.object(
                    WORKER, "_check_pyaps_prerequisites"
                ):
                    WORKER.mode_run_stage({"mintpy_dir": str(root), "cfg_path": str(cfg_path), "step": "invert_network"})
                    WORKER.mode_run_stage({
                        "mintpy_dir": str(root),
                        "cfg_path": str(cfg_path),
                        "step": "correct_troposphere",
                        "tropo_method": "pyaps",
                    })
                    self.assertEqual(WORKER._read_quality_mode_attrs(root / "timeseries_base.h5")["timeseries"], "pyaps")
                    # Revert to `no` without re-running invert_network
                    reverted = WORKER.mode_run_stage({
                        "mintpy_dir": str(root),
                        "cfg_path": str(cfg_path),
                        "step": "correct_troposphere",
                        "tropo_method": "no",
                    })
                    self.assertEqual(reverted["status"], "skipped_disabled")
                    self.assertEqual(WORKER._read_quality_mode_attrs(root / "timeseries_base.h5")["timeseries"], "no")
                    self.assertEqual((root / WORKER.PIPELINE_TROPO_MARKER).read_text(encoding="utf-8"), "no")
            finally:
                os.chdir(previous_cwd)

            # Stale pyaps derived files must be rejected when marker is `no`.
            self._write_h5(root / "derived" / "timeseries_corrected.h5", "timeseries", self.corrected_ts, dates=True, mode="pyaps")
            self._write_h5(root / "derived" / "velocity_corrected.h5", "velocity", self.corrected_velocity / 1000.0, mode="pyaps")
            with self.assertRaises(WORKER.WorkerError) as ctx:
                WORKER.resolve_active_result_files(root)
            self.assertEqual(ctx.exception.code, "INSAR_DERIVED_TROPO_MISMATCH")

            # Empirical height_correlation derived on top of `no` pipeline base remains allowed.
            WORKER._stamp_h5_tropo(root / "derived" / "timeseries_corrected.h5", "height_correlation")
            WORKER._stamp_h5_tropo(root / "derived" / "velocity_corrected.h5", "height_correlation")
            vel_p, ts_p, _ = WORKER.resolve_active_result_files(root)
            self.assertEqual(vel_p, root / "derived" / "velocity_corrected.h5")
            self.assertEqual(ts_p, root / "derived" / "timeseries_corrected.h5")

    def test_apply_pyaps_materializes_matching_no_velocity_and_reuses_threshold(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            (root / "inputs").mkdir()
            (root / "derived").mkdir()
            (root / ".eostage_pipeline_tropo").write_text("pyaps", encoding="utf-8")
            shutil.copy2(self.paths["no_timeseries"], root / "timeseries.h5")
            shutil.copy2(self.paths["corrected_timeseries"], root / "timeseries_base.h5")
            WORKER._stamp_h5_tropo(root / "timeseries.h5", "no")
            WORKER._stamp_h5_tropo(root / "timeseries_base.h5", "pyaps")
            shutil.copy2(self.paths["geometry"], root / "inputs" / "geometryGeo.h5")
            shutil.copy2(self.paths["temporal_coherence"], root / "temporalCoherence.h5")
            shutil.copy2(self.paths["mask"], root / "maskTempCoh.h5")
            for name in ("timeseries.h5", "timeseries_base.h5"):
                with h5py.File(root / name, "r+") as f:
                    f.attrs.update({
                        "X_FIRST": 500000.0,
                        "Y_FIRST": 4000000.0,
                        "X_STEP": 30.0,
                        "Y_STEP": -30.0,
                        "EPSG": 32611,
                        "REF_Y": self.shape[0] // 2,
                        "REF_X": self.shape[1] // 2,
                        "REF_DATE": self.dates[0],
                    })
            report = WORKER.mode_apply_corrections({
                "mintpy_dir": str(root),
                "troposphere": "pyaps",
                "deramp": "no",
                "topographic_residual": False,
                "temporal_coherence_threshold": 0.6,
                "signal_mask": str(self.paths["signal_mask"]),
            })
            verdict = report["mode_quality"]
            self.assertEqual(verdict["base_mode"], "no")
            self.assertEqual(verdict["corrected_mode"], "pyaps")
            self.assertNotIn("INVALID_BASE_MODE", {reason["code"] for reason in verdict["reasons"]})
            self.assertNotIn("QUALITY_COMPARISON_INPUT_MISSING", {reason["code"] for reason in verdict["reasons"]})
            self.assertTrue((root / WORKER.NO_BASELINE_VELOCITY).is_file())
            self.assertEqual(WORKER._read_quality_mode_attrs(root / WORKER.NO_BASELINE_VELOCITY)["velocity"], "no")
            with h5py.File(root / WORKER.NO_BASELINE_VELOCITY, "r") as baseline, h5py.File(report["velocity_h5_path"], "r") as corrected:
                for key in ("REF_Y", "REF_X", "REF_DATE", "EOSTAGE_DERAMP", "EOSTAGE_TOPO_RES"):
                    self.assertEqual(baseline.attrs[key], corrected.attrs[key], key)
            context = WORKER.load_mode_quality_context(root)
            self.assertEqual(context["temporal_coherence_threshold"], 0.6)
            reused = WORKER.reusable_mode_quality_verdict(
                root,
                Path(report["timeseries_h5_path"]),
                Path(report["velocity_h5_path"]),
            )
            self.assertEqual(reused, verdict)
            import matplotlib
            import matplotlib.pyplot as plt

            with mock.patch.object(matplotlib, "use"), mock.patch.object(
                plt,
                "imsave",
                side_effect=lambda path, _rgba: Path(path).write_bytes(b"png"),
            ), mock.patch.object(
                WORKER,
                "render_velocity_rgba",
                return_value=np.zeros((1, 1, 4), dtype=np.uint8),
            ), mock.patch.object(WORKER, "build_web_mercator_overlay", return_value=None):
                queried = WORKER.mode_query_result({
                    "mintpy_dir": str(root),
                    "preview_path": str(root / "derived" / "preview.png"),
                })
            self.assertEqual(queried["mode_quality"], verdict)
            self.assertEqual(WORKER.load_mode_quality_context(root)["temporal_coherence_threshold"], 0.6)

    def test_apply_corrections_requires_base_mode_marker(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            (root / "timeseries_base.h5").write_bytes(b"placeholder")
            with self.assertRaises(WORKER.WorkerError) as raised:
                WORKER.mode_apply_corrections({
                    "mintpy_dir": str(root),
                    "troposphere": "no",
                    "deramp": "no",
                    "topographic_residual": False,
                })
            self.assertEqual(raised.exception.code, "MINTPY_BASE_MODE_PROVENANCE_MISSING")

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


class PyapsPreflightTests(unittest.TestCase):
    """Pure-Python pyaps preflight coverage that must run under bare system Python."""

    def _write_cfg(self, mintpy_dir: Path, weather_model: str = "ERA5") -> Path:
        cfg_path = mintpy_dir / "smallbaselineApp.cfg"
        cfg_path.write_text(
            "mintpy.troposphericDelay.method = pyaps\n"
            f"mintpy.troposphericDelay.weatherModel = {weather_model}\n",
            encoding="utf-8",
        )
        return cfg_path

    def _make_home(self, root: Path) -> Path:
        home_dir = root / "empty_home"
        home_dir.mkdir()
        return home_dir

    def test_pyaps_preflight_blocks_missing_cds_credentials_and_placeholder_keys(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            mintpy_dir = root / "mintpy"
            mintpy_dir.mkdir()
            home_dir = self._make_home(root)
            model_cfg = root / "model.cfg"
            model_cfg.write_text("[CDS]\nkey = your-personal-access-token\n", encoding="utf-8")
            cfg_path = self._write_cfg(mintpy_dir)
            with self.assertRaises(WORKER.WorkerError) as raised:
                WORKER._check_pyaps_prerequisites(
                    mintpy_dir,
                    cfg_path,
                    home_dir=home_dir,
                    model_cfg_path=model_cfg,
                )
            self.assertEqual(raised.exception.code, "MINTPY_TROPO_STAGE_FAILED")
            self.assertEqual(raised.exception.detail.get("reason"), "cds_credentials_missing")

            # Valid cached GRIB file bypasses credential requirement.
            weather_dir = mintpy_dir / "weather" / "ERA5"
            weather_dir.mkdir(parents=True)
            (weather_dir / "ERA5_20250101_00.grb").write_bytes(b"grib")
            WORKER._check_pyaps_prerequisites(
                mintpy_dir,
                cfg_path,
                home_dir=home_dir,
                model_cfg_path=model_cfg,
            )

    def test_pyaps_preflight_accepts_uppercase_weather_dirs(self) -> None:
        """Case-sensitive Linux/APFS volumes may hold offline GRIBs in WEATHER/."""
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            mintpy_dir = root / "mintpy"
            mintpy_dir.mkdir()
            home_dir = self._make_home(root)
            model_cfg = root / "model.cfg"
            model_cfg.write_text("[CDS]\nkey = your-personal-access-token\n", encoding="utf-8")
            cfg_path = self._write_cfg(mintpy_dir)

            for base_name in ("WEATHER", "inputs"):
                weather_dir = mintpy_dir / base_name / "ERA5"
                weather_dir.mkdir(parents=True)
                (weather_dir / "ERA5_20250101_00.grb").write_bytes(b"grib")
                WORKER._check_pyaps_prerequisites(
                    mintpy_dir,
                    cfg_path,
                    home_dir=home_dir,
                    model_cfg_path=model_cfg,
                )
                (weather_dir / "ERA5_20250101_00.grb").unlink()

            # Parent-directory uppercase WEATHER also counts.
            parent_weather = mintpy_dir.parent / "WEATHER" / "ERA5"
            parent_weather.mkdir(parents=True)
            (parent_weather / "ERA5_20250101_00.grb").write_bytes(b"grib")
            WORKER._check_pyaps_prerequisites(
                mintpy_dir,
                cfg_path,
                home_dir=home_dir,
                model_cfg_path=model_cfg,
            )

            # Removing every candidate must re-block credentials.
            (parent_weather / "ERA5_20250101_00.grb").unlink()
            with self.assertRaises(WORKER.WorkerError) as raised:
                WORKER._check_pyaps_prerequisites(
                    mintpy_dir,
                    cfg_path,
                    home_dir=home_dir,
                    model_cfg_path=model_cfg,
                )
            self.assertEqual(raised.exception.detail.get("reason"), "cds_credentials_missing")

    def test_pyaps_preflight_rejects_quoted_commented_and_empty_placeholder_keys(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            mintpy_dir = root / "mintpy"
            mintpy_dir.mkdir()
            home_dir = self._make_home(root)
            cfg_path = self._write_cfg(mintpy_dir)
            for key_line in (
                'key: "your-personal-access-token"',
                "key: your-personal-access-token # TODO",
                'key: ""',
                "key: ''",
                "key: your-uid:your-api-key",
            ):
                rc_path = home_dir / ".cdsapirc"
                rc_path.write_text(key_line + "\n", encoding="utf-8")
                with self.assertRaises(WORKER.WorkerError) as raised:
                    WORKER._check_pyaps_prerequisites(
                        mintpy_dir, cfg_path, home_dir=home_dir
                    )
                self.assertEqual(raised.exception.detail.get("reason"), "cds_credentials_missing")

            # Real UUID / uid:uuid keys pass.
            for valid_key in (
                "12345678-1234-1234-1234-123456789012",
                "uid:12345678-1234-1234-1234-123456789012",
            ):
                rc_path = home_dir / ".cdsapirc"
                rc_path.write_text(f"key: {valid_key}\nurl: https://cds.climate.copernicus.eu/api\n", encoding="utf-8")
                WORKER._check_pyaps_prerequisites(mintpy_dir, cfg_path, home_dir=home_dir)

    def test_pyaps_preflight_accepts_env_var_credentials(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            mintpy_dir = root / "mintpy"
            mintpy_dir.mkdir()
            home_dir = self._make_home(root)
            cfg_path = self._write_cfg(mintpy_dir)
            for env_key, env_val in (
                ("CDSAPI_KEY", "12345678-1234-1234-1234-123456789012"),
                ("ECMWF_DATASTORES_KEY", "12345678-1234-1234-1234-123456789012"),
            ):
                with mock.patch.dict(os.environ, {env_key: env_val}, clear=False):
                    WORKER._check_pyaps_prerequisites(mintpy_dir, cfg_path, home_dir=home_dir)

            # Env-var placeholders are rejected.
            with mock.patch.dict(os.environ, {"CDSAPI_KEY": "your-personal-access-token"}):
                with self.assertRaises(WORKER.WorkerError) as raised:
                    WORKER._check_pyaps_prerequisites(mintpy_dir, cfg_path, home_dir=home_dir)
            self.assertEqual(raised.exception.detail.get("reason"), "cds_credentials_missing")

            # Valid rc files pointed to by CDSAPI_RC / ECMWF_DATASTORES_RC_FILE.
            for rc_env in ("CDSAPI_RC", "ECMWF_DATASTORES_RC_FILE"):
                rc_path = root / f"cds_{rc_env.lower()}.rc"
                rc_path.write_text(
                    "key: 12345678-1234-1234-1234-123456789012\n"
                    "url: https://cds.climate.copernicus.eu/api\n",
                    encoding="utf-8",
                )
                with mock.patch.dict(os.environ, {rc_env: str(rc_path)}):
                    WORKER._check_pyaps_prerequisites(mintpy_dir, cfg_path, home_dir=home_dir)

    def test_pyaps_zero_division_from_empty_grib_translates_to_actionable_error(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            (root / ".eostage").mkdir()
            (root / "timeseries.h5").write_bytes(b"placeholder")
            shutil.copy2(root / "timeseries.h5", root / WORKER.NO_BASELINE_SOURCE)
            cfg_path = root / "smallbaselineApp.cfg"
            cfg_path.write_text(
                "mintpy.troposphericDelay.method = pyaps\nmintpy.troposphericDelay.weatherModel = ERA5\n",
                encoding="utf-8",
            )
            fake_app = types.SimpleNamespace(
                main=mock.Mock(side_effect=ZeroDivisionError("float division by zero"))
            )
            fake_cli = types.SimpleNamespace(smallbaselineApp=fake_app)
            with mock.patch.dict(sys.modules, {"mintpy.cli": fake_cli}), mock.patch.object(
                WORKER, "_check_pyaps_prerequisites"
            ):
                with self.assertRaises(WORKER.WorkerError) as raised:
                    WORKER.mode_run_stage({
                        "mintpy_dir": str(root),
                        "cfg_path": str(cfg_path),
                        "step": "correct_troposphere",
                        "tropo_method": "pyaps",
                    })
            self.assertEqual(raised.exception.code, "MINTPY_TROPO_STAGE_FAILED")
            self.assertEqual(raised.exception.detail.get("reason"), "empty_grib_files")
            self.assertNotIn("float division by zero", str(raised.exception))

    def test_pyaps_zero_division_with_existing_gribs_preserves_original_error(self) -> None:
        """A genuine numerical ZeroDivisionError with valid GRIBs must not be masked."""
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            mintpy_dir = root / "mintpy"
            mintpy_dir.mkdir()
            (mintpy_dir / ".eostage").mkdir()
            (mintpy_dir / "timeseries.h5").write_bytes(b"placeholder")
            shutil.copy2(mintpy_dir / "timeseries.h5", mintpy_dir / WORKER.NO_BASELINE_SOURCE)
            weather_dir = mintpy_dir / "weather" / "ERA5"
            weather_dir.mkdir(parents=True)
            (weather_dir / "ERA5_20250101_00.grb").write_bytes(b"grib")
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text(
                "mintpy.troposphericDelay.method = pyaps\nmintpy.troposphericDelay.weatherModel = ERA5\n",
                encoding="utf-8",
            )
            fake_app = types.SimpleNamespace(
                main=mock.Mock(side_effect=ZeroDivisionError("numerical divide failed"))
            )
            fake_cli = types.SimpleNamespace(smallbaselineApp=fake_app)
            with mock.patch.dict(sys.modules, {"mintpy.cli": fake_cli}):
                with self.assertRaises(WORKER.WorkerError) as raised:
                    WORKER.mode_run_stage({
                        "mintpy_dir": str(mintpy_dir),
                        "cfg_path": str(cfg_path),
                        "step": "correct_troposphere",
                        "tropo_method": "pyaps",
                    })
            self.assertEqual(raised.exception.code, "MINTPY_TROPO_STAGE_FAILED")
            self.assertNotEqual(raised.exception.detail.get("reason"), "empty_grib_files")
            self.assertIn("numerical divide failed", str(raised.exception))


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
        self.no_timeseries = Path(self.temp.name) / "no_timeseries.h5"
        self.no_velocity = Path(self.temp.name) / "no_velocity.h5"
        external_link_h5(
            self.NO / "timeseries_SET_ramp_demErr.h5",
            self.no_timeseries,
            keep_tropo_attr=True,
            tropo_attr="no",
        )
        external_link_h5(
            self.NO / "velocity.h5",
            self.no_velocity,
            keep_tropo_attr=True,
            tropo_attr="no",
        )
        self.height_timeseries = Path(self.temp.name) / "height_timeseries.h5"
        self.height_velocity = Path(self.temp.name) / "height_velocity.h5"
        external_link_h5(
            self.HEIGHT / "derived" / "timeseries_corrected.h5",
            self.height_timeseries,
            keep_tropo_attr=True,
            tropo_attr="height_correlation",
        )
        external_link_h5(
            self.HEIGHT / "derived" / "velocity_corrected.h5",
            self.height_velocity,
            keep_tropo_attr=False,
            tropo_attr="height_correlation",
        )

    def tearDown(self) -> None:
        self.temp.cleanup()

    def cfg(self, corrected_mode: str) -> dict[str, str]:
        no_ts = str(self.no_timeseries)
        no_vel = str(self.no_velocity)
        return {
            "base_mode": "no",
            "corrected_mode": corrected_mode,
            "no_timeseries": no_ts,
            "no_velocity": no_vel,
            "corrected_timeseries": no_ts if corrected_mode == "no" else str(self.height_timeseries),
            "corrected_velocity": no_vel if corrected_mode == "no" else str(self.height_velocity),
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
            "timeseries_SET_ramp_demErr.h5": self.no_timeseries,
            "velocity.h5": self.no_velocity,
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

    def test_production_query_rejects_derived_with_only_one_mode_attr(self) -> None:
        mintpy_dir = Path(self.temp.name) / "mintpy_one_attr"
        (mintpy_dir / "inputs").mkdir(parents=True)
        (mintpy_dir / "derived").mkdir()
        (mintpy_dir / ".eostage_pipeline_tropo").write_text("no", encoding="utf-8")
        links = {
            "timeseries_SET_ramp_demErr.h5": self.no_timeseries,
            "velocity.h5": self.no_velocity,
            "temporalCoherence.h5": self.NO / "temporalCoherence.h5",
            "maskTempCoh.h5": self.NO / "maskTempCoh.h5",
            "inputs/geometryGeo.h5": self.NO / "inputs" / "geometryGeo.h5",
            "fault_box_mask.h5": self.signal_mask,
        }
        for relative, source in links.items():
            (mintpy_dir / relative).symlink_to(source)
        external_link_h5(
            self.HEIGHT / "derived" / "timeseries_corrected.h5",
            mintpy_dir / "derived" / "timeseries_corrected.h5",
            keep_tropo_attr=True,
        )
        external_link_h5(
            self.HEIGHT / "derived" / "velocity_corrected.h5",
            mintpy_dir / "derived" / "velocity_corrected.h5",
            keep_tropo_attr=False,
        )
        (mintpy_dir / "derived" / "mask_temp_coh.h5").symlink_to(
            self.HEIGHT / "derived" / "mask_temp_coh.h5"
        )
        result = WORKER.mode_query_result({
            "mintpy_dir": str(mintpy_dir),
            "preview_path": str(Path(self.temp.name) / "one_attr_preview.png"),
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
            "timeseries_SET_ramp_demErr.h5": self.no_timeseries,
            "velocity.h5": self.no_velocity,
            "temporalCoherence.h5": self.NO / "temporalCoherence.h5",
            "maskTempCoh.h5": self.NO / "maskTempCoh.h5",
            "inputs/geometryGeo.h5": self.NO / "inputs" / "geometryGeo.h5",
            "derived/timeseries_corrected.h5": self.height_timeseries,
            "derived/velocity_corrected.h5": self.height_velocity,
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
        self.assertEqual(result["mode_quality"]["status"], "RISK", result["mode_quality"]["reasons"])
        persisted = json.loads((mintpy_dir / ".eostage" / "mode_quality.json").read_text(encoding="utf-8"))
        self.assertEqual(persisted, result["mode_quality"])


class AppleDoubleSafetyTests(unittest.TestCase):
    def test_remove_appledouble_blocks_top_level_and_nested_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            external = root / "external"
            external.mkdir()
            external_sidecar = external / "._user_file.pdf"
            external_sidecar.write_text("keep", encoding="utf-8")

            top_link = root / "top_link"
            top_link.symlink_to(external)
            self.assertEqual(WORKER.remove_appledouble_sidecars(top_link), 0)
            self.assertTrue(external_sidecar.is_file())

            managed = root / "aligned"
            managed.mkdir()
            (managed / "._pair_clip.tif").write_text("drop", encoding="utf-8")
            (managed / ".alignment_signature.json").write_text("{}", encoding="utf-8")
            (managed / "linked_sub").symlink_to(external)
            self.assertEqual(WORKER.remove_appledouble_sidecars(managed), 1)
            self.assertFalse((managed / "._pair_clip.tif").exists())
            self.assertTrue((managed / ".alignment_signature.json").is_file())
            self.assertTrue(external_sidecar.is_file())

    def test_mode_run_stage_cleans_only_managed_subdirs_and_preserves_sibling_user_dirs(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            workspace_root = Path(temp_dir) / "workspace"
            mintpy_dir = workspace_root / "mintpy"
            mintpy_dir.mkdir(parents=True)
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text("mintpy.troposphericDelay.method = no\n", encoding="utf-8")

            external = Path(temp_dir) / "external_data"
            external.mkdir()
            ext_sidecar = external / "._important.docx"
            ext_sidecar.write_text("keep", encoding="utf-8")

            sibling_user = workspace_root / "user_docs"
            sibling_user.mkdir()
            sibling_sidecar = sibling_user / "._finder_tags.pdf"
            sibling_sidecar.write_text("keep", encoding="utf-8")

            for name in ("interferograms", "aligned", "GACOS"):
                d = workspace_root / name
                d.mkdir()
                (d / "._sidecar.tif").write_text("drop", encoding="utf-8")
            (workspace_root / "._root_sidecar.txt").write_text("keep", encoding="utf-8")
            (mintpy_dir / "._mintpy_sidecar.h5").write_text("drop", encoding="utf-8")
            (workspace_root / "aligned" / "ext_link").symlink_to(external)

            fake_cli = types.ModuleType("mintpy.cli")
            fake_cli.smallbaselineApp = types.SimpleNamespace(main=lambda _args: None)
            fake_mintpy = types.ModuleType("mintpy")
            fake_mintpy.cli = fake_cli
            previous_cwd = Path.cwd()
            try:
                with mock.patch.dict(sys.modules, {"mintpy": fake_mintpy, "mintpy.cli": fake_cli}):
                    WORKER.mode_run_stage({
                        "mintpy_dir": str(mintpy_dir),
                        "cfg_path": str(cfg_path),
                        "step": "load_data",
                    })
            finally:
                os.chdir(previous_cwd)

            for name in ("interferograms", "aligned", "GACOS"):
                self.assertFalse((workspace_root / name / "._sidecar.tif").exists(), name)
            self.assertFalse((mintpy_dir / "._mintpy_sidecar.h5").exists())
            self.assertTrue(sibling_sidecar.is_file())
            self.assertTrue((workspace_root / "._root_sidecar.txt").is_file())
            self.assertTrue(ext_sidecar.is_file())

    def test_mintpy_worker_needs_clip_align_false_without_clip_suffix(self) -> None:
        meta_a = {
            "width": 1000,
            "height": 800,
            "dx": 0.00036,
            "dy": 0.00036,
            "gt": [98.0, 0.00036, 0.0, 31.5, 0.0, -0.00036],
            "wkt": "EPSG:4326",
            "epsg": 4326,
            "bounds": [98.0, 31.212, 98.36, 31.5],
        }
        pairs = [
            {
                "unw_phase": "/fake/p1_unw_phase.tif",
                "is_clipped": False,
                "date1": "20201011",
                "date2": "20201023",
                "conncomp": "/fake/p1_conncomp.tif",
                "water_mask": None,
            },
            {
                "unw_phase": "/fake/p2_unw_phase.tif",
                "is_clipped": False,
                "date1": "20201023",
                "date2": "20201104",
                "conncomp": "/fake/p2_conncomp.tif",
                "water_mask": None,
            },
        ]
        with mock.patch.object(WORKER, "inspect_raster_meta", side_effect=[dict(meta_a), dict(meta_a)]):
            summary = WORKER.analyze_pair_stack_geometry(pairs)
        self.assertFalse(summary["needs_clip_align"])
        self.assertFalse(summary["all_clipped"])
        self.assertTrue(summary["crs_consistent"])

        meta_b = dict(meta_a, bounds=[98.05, 31.212, 98.41, 31.5])
        with mock.patch.object(WORKER, "inspect_raster_meta", side_effect=[dict(meta_a), meta_b]):
            summary_shifted = WORKER.analyze_pair_stack_geometry(pairs)
        self.assertTrue(summary_shifted["needs_clip_align"])

        # Pure clipped uniform stack -> False.
        clipped_pairs = [dict(p, is_clipped=True) for p in pairs]
        with mock.patch.object(WORKER, "inspect_raster_meta", side_effect=[dict(meta_a), dict(meta_a)]):
            summary_clipped = WORKER.analyze_pair_stack_geometry(clipped_pairs)
        self.assertFalse(summary_clipped["needs_clip_align"])
        self.assertTrue(summary_clipped["all_clipped"])

        # Mixed clipped + raw stack even with identical grids -> True (Codex M3).
        mixed_pairs = [dict(pairs[0], is_clipped=True), dict(pairs[1], is_clipped=False)]
        with mock.patch.object(WORKER, "inspect_raster_meta", side_effect=[dict(meta_a), dict(meta_a)]):
            summary_mixed = WORKER.analyze_pair_stack_geometry(mixed_pairs)
        self.assertTrue(summary_mixed["needs_clip_align"])
        self.assertFalse(summary_mixed["all_clipped"])

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_ensure_finite_height_reference_point_heals_nan_height_ref(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            mintpy_dir = Path(td)
            inputs_dir = mintpy_dir / "inputs"
            inputs_dir.mkdir()
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text(
                "mintpy.reference.yx = auto\nmintpy.reference.lalo = auto\n",
                encoding="utf-8",
            )
            with h5py.File(inputs_dir / "ifgramStack.h5", "w") as fi:
                fi.attrs["REF_Y"] = 0
                fi.attrs["REF_X"] = 0
                fi.create_dataset("dropIfgram", data=np.array([True], dtype=bool))
                fi.create_dataset(
                    "unwrapPhase",
                    data=np.array([[[1.0, 2.0], [3.0, 4.0]]], dtype=np.float32),
                )
            heights = np.array([[np.nan, 3100.0], [3200.0, 3300.0]], dtype=np.float32)
            with h5py.File(inputs_dir / "geometryGeo.h5", "w") as fg:
                fg.create_dataset("height", data=heights)
            tcoh = np.array([[1.0, 0.92], [0.97, 0.85]], dtype=np.float32)
            with h5py.File(mintpy_dir / "temporalCoherence.h5", "w") as ft:
                ft.create_dataset("temporalCoherence", data=tcoh)
            mask = np.array([[True, True], [True, False]], dtype=bool)
            with h5py.File(mintpy_dir / "maskTempCoh.h5", "w") as fm:
                fm.create_dataset("mask", data=mask)

            captured: list[str] = []
            def fake_run(tmp_cfg: Path) -> None:
                captured.append(tmp_cfg.read_text(encoding="utf-8"))

            res = WORKER.ensure_finite_height_reference_point(mintpy_dir, cfg_path, run_ref_step=fake_run)
            self.assertIsNotNone(res)
            self.assertEqual(res["old_ref_yx"], [0, 0])
            self.assertEqual(res["new_ref_yx"], [1, 0])
            self.assertEqual(len(captured), 1)
            self.assertIn("1,0", captured[0])

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_ensure_finite_height_ref_r4_1_fresh_avg_coh_and_empty_mask_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            mintpy_dir = Path(td)
            inputs_dir = mintpy_dir / "inputs"
            inputs_dir.mkdir()
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text(
                "mintpy.reference.yx = auto\nmintpy.reference.lalo = auto\n",
                encoding="utf-8",
            )
            # (a) Fresh reference_point stage: NO temporalCoherence.h5 / maskTempCoh.h5.
            # Pixel (0, 1) has finite height but border nodata (unwrapPhase == 0).
            # Pixel (1, 0) & (1, 1) are valid InSAR; (1, 1) has higher avgSpatialCoh -> must win!
            heights = np.array([[np.nan, 3100.0], [3200.0, 3300.0]], dtype=np.float32)
            with h5py.File(inputs_dir / "geometryGeo.h5", "w") as fg:
                fg.create_dataset("height", data=heights)
            unw = np.array(
                [
                    [[1.0, 0.0], [2.0, 3.0]],
                    [[1.5, 0.0], [2.5, 3.5]],
                ],
                dtype=np.float32,
            )
            with h5py.File(inputs_dir / "ifgramStack.h5", "w") as fi:
                fi.attrs["REF_Y"] = 0
                fi.attrs["REF_X"] = 0
                fi.create_dataset("dropIfgram", data=np.array([True, True], dtype=bool))
                fi.create_dataset("unwrapPhase", data=unw)
            with h5py.File(mintpy_dir / "avgSpatialCoh.h5", "w") as fa:
                fa.create_dataset(
                    "coherence",
                    data=np.array([[0.99, 0.98], [0.60, 0.88]], dtype=np.float32),
                )
            with h5py.File(mintpy_dir / "maskConnComp.h5", "w") as fm:
                fm.create_dataset(
                    "mask",
                    data=np.array([[True, False], [True, True]], dtype=bool),
                )
            captured: list[str] = []
            res = WORKER.ensure_finite_height_reference_point(
                mintpy_dir, cfg_path, run_ref_step=lambda p: captured.append(p.read_text(encoding="utf-8"))
            )
            self.assertIsNotNone(res)
            self.assertEqual(res["new_ref_yx"], [1, 1])
            self.assertIn("1,1", captured[0])

            # (b) Empty intersection (all valid InSAR pixels have NaN height) -> fail closed with RuntimeError.
            with h5py.File(inputs_dir / "geometryGeo.h5", "w") as fg:
                fg.create_dataset(
                    "height",
                    data=np.array([[3000.0, 3100.0], [np.nan, np.nan]], dtype=np.float32),
                )
            with h5py.File(mintpy_dir / "maskConnComp.h5", "w") as fm:
                fm.create_dataset(
                    "mask",
                    data=np.array([[False, False], [True, True]], dtype=bool),
                )
            with h5py.File(inputs_dir / "ifgramStack.h5", "r+") as fi:
                fi.attrs["REF_Y"] = 1
                fi.attrs["REF_X"] = 0
            called: list[Path] = []
            with self.assertRaisesRegex(RuntimeError, "MINTPY_REFERENCE_REPAIR_FAILED"):
                WORKER.ensure_finite_height_reference_point(
                    mintpy_dir, cfg_path, run_ref_step=lambda p: called.append(p)
                )
            self.assertEqual(called, [])

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_ensure_finite_height_ref_r5_1_all_dropped_ifgram_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            mintpy_dir = Path(td)
            inputs_dir = mintpy_dir / "inputs"
            inputs_dir.mkdir()
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text(
                "mintpy.reference.yx = auto\nmintpy.reference.lalo = auto\n",
                encoding="utf-8",
            )
            with h5py.File(inputs_dir / "geometryGeo.h5", "w") as fg:
                fg.create_dataset(
                    "height",
                    data=np.array([[np.nan, 3100.0], [3200.0, 3300.0]], dtype=np.float32),
                )
            with h5py.File(inputs_dir / "ifgramStack.h5", "w") as fi:
                fi.attrs["REF_Y"] = 0
                fi.attrs["REF_X"] = 0
                fi.create_dataset("dropIfgram", data=np.array([False, False], dtype=bool))
                fi.create_dataset(
                    "unwrapPhase",
                    data=np.ones((2, 2, 2), dtype=np.float32),
                )
            # maskConnComp.h5 and maskTempCoh.h5 exist, but must NOT substitute for all-dropped unwrapPhase.
            with h5py.File(mintpy_dir / "maskConnComp.h5", "w") as fm:
                fm.create_dataset("mask", data=np.ones((2, 2), dtype=bool))
            with h5py.File(mintpy_dir / "maskTempCoh.h5", "w") as fm:
                fm.create_dataset("mask", data=np.ones((2, 2), dtype=bool))

            called: list[Path] = []
            with self.assertRaisesRegex(RuntimeError, "MINTPY_REFERENCE_REPAIR_FAILED"):
                WORKER.ensure_finite_height_reference_point(
                    mintpy_dir, cfg_path, run_ref_step=lambda p: called.append(p)
                )
            self.assertEqual(called, [])

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_ensure_finite_height_ref_r5_2_r5_3_preserves_and_rerefs_no_source(self) -> None:
        for include_ts in (False, True):
            with self.subTest(include_timeseries=include_ts), tempfile.TemporaryDirectory() as td:
                mintpy_dir = Path(td)
                inputs_dir = mintpy_dir / "inputs"
                inputs_dir.mkdir()
                cfg_path = mintpy_dir / "smallbaselineApp.cfg"
                cfg_path.write_text(
                    "mintpy.reference.yx = auto\nmintpy.reference.lalo = auto\n",
                    encoding="utf-8",
                )
                # ifgramStack already has finite-height ref (1, 1), while warm-cache
                # timeseries.h5 (when present) and .eostage/no_timeseries_source.h5
                # still point to NaN-height (0, 0).
                heights = np.array([[np.nan, 3100.0], [3200.0, 3300.0]], dtype=np.float32)
                with h5py.File(inputs_dir / "geometryGeo.h5", "w") as fg:
                    fg.create_dataset("height", data=heights)
                with h5py.File(inputs_dir / "ifgramStack.h5", "w") as fi:
                    fi.attrs["REF_Y"] = 1
                    fi.attrs["REF_X"] = 1
                ts_data = np.array(
                    [
                        [[0.0, 1.0], [2.0, 3.0]],
                        [[0.0, 5.0], [6.0, 10.0]],
                    ],
                    dtype=np.float32,
                )
                ts_path = mintpy_dir / "timeseries.h5"
                if include_ts:
                    with h5py.File(ts_path, "w") as ft:
                        ft.attrs["REF_Y"] = 0
                        ft.attrs["REF_X"] = 0
                        ft.attrs["Y_FIRST"] = "32.0"
                        ft.attrs["Y_STEP"] = "-0.01"
                        ft.attrs["X_FIRST"] = "98.0"
                        ft.attrs["X_STEP"] = "0.01"
                        ft.create_dataset("timeseries", data=ts_data)
                no_source = mintpy_dir / WORKER.NO_BASELINE_SOURCE
                no_source.parent.mkdir(parents=True, exist_ok=True)
                with h5py.File(no_source, "w") as fn:
                    fn.attrs["REF_Y"] = 0
                    fn.attrs["REF_X"] = 0
                    fn.attrs["Y_FIRST"] = "32.0"
                    fn.attrs["Y_STEP"] = "-0.01"
                    fn.attrs["X_FIRST"] = "98.0"
                    fn.attrs["X_STEP"] = "0.01"
                    fn.create_dataset("timeseries", data=ts_data)

                res = WORKER.ensure_finite_height_reference_point(mintpy_dir, cfg_path)
                self.assertIsNotNone(res)
                self.assertEqual(res["new_ref_yx"], [1, 1])
                self.assertTrue(res["no_source_synced"])
                self.assertIn(no_source.name, res["synced_timeseries"])
                self.assertTrue(no_source.exists())

                with h5py.File(no_source, "r") as fn:
                    self.assertEqual(int(fn.attrs["REF_Y"]), 1)
                    self.assertEqual(int(fn.attrs["REF_X"]), 1)
                    arr = np.asarray(fn["timeseries"][:])
                    self.assertAlmostEqual(float(arr[0, 1, 1]), 0.0, places=5)
                    self.assertAlmostEqual(float(arr[1, 1, 1]), 0.0, places=5)
                    self.assertAlmostEqual(float(arr[1, 0, 1]), -5.0, places=5)

                if include_ts:
                    self.assertIn("timeseries.h5", res["synced_timeseries"])
                    with h5py.File(ts_path, "r") as ft:
                        self.assertEqual(int(ft.attrs["REF_Y"]), 1)
                        self.assertEqual(int(ft.attrs["REF_X"]), 1)
                        arr = np.asarray(ft["timeseries"][:])
                        self.assertAlmostEqual(float(arr[0, 1, 1]), 0.0, places=5)
                        self.assertAlmostEqual(float(arr[1, 1, 1]), 0.0, places=5)
                        self.assertAlmostEqual(float(arr[1, 0, 1]), -5.0, places=5)

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_ensure_finite_height_ref_r5_2_nonfinite_target_ref_vec_raises(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            mintpy_dir = Path(td)
            inputs_dir = mintpy_dir / "inputs"
            inputs_dir.mkdir()
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text(
                "mintpy.reference.yx = auto\nmintpy.reference.lalo = auto\n",
                encoding="utf-8",
            )
            with h5py.File(inputs_dir / "geometryGeo.h5", "w") as fg:
                fg.create_dataset(
                    "height",
                    data=np.array([[np.nan, 3100.0], [3200.0, 3300.0]], dtype=np.float32),
                )
            with h5py.File(inputs_dir / "ifgramStack.h5", "w") as fi:
                fi.attrs["REF_Y"] = 1
                fi.attrs["REF_X"] = 1
            ts_data = np.array(
                [
                    [[0.0, 1.0], [2.0, 3.0]],
                    [[0.0, 5.0], [6.0, np.nan]],
                ],
                dtype=np.float32,
            )
            with h5py.File(mintpy_dir / "timeseries.h5", "w") as ft:
                ft.attrs["REF_Y"] = 0
                ft.attrs["REF_X"] = 0
                ft.create_dataset("timeseries", data=ts_data)

            with self.assertRaisesRegex(RuntimeError, "MINTPY_REFERENCE_REPAIR_FAILED"):
                WORKER.ensure_finite_height_reference_point(mintpy_dir, cfg_path)

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_ensure_finite_height_ref_r5_5_utm_ref_lalo_wgs84_degrees(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            mintpy_dir = Path(td)
            inputs_dir = mintpy_dir / "inputs"
            inputs_dir.mkdir()
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text(
                "mintpy.reference.yx = auto\nmintpy.reference.lalo = auto\n",
                encoding="utf-8",
            )
            with h5py.File(inputs_dir / "geometryGeo.h5", "w") as fg:
                fg.create_dataset(
                    "height",
                    data=np.array([[np.nan, 3100.0], [3200.0, 3300.0]], dtype=np.float32),
                )
            with h5py.File(inputs_dir / "ifgramStack.h5", "w") as fi:
                fi.attrs["REF_Y"] = 1
                fi.attrs["REF_X"] = 1
            ts_path = mintpy_dir / "timeseries.h5"
            ts_data = np.array(
                [
                    [[0.0, 1.0], [2.0, 3.0]],
                    [[0.0, 5.0], [6.0, 10.0]],
                ],
                dtype=np.float32,
            )
            with h5py.File(ts_path, "w") as ft:
                ft.attrs["REF_Y"] = 0
                ft.attrs["REF_X"] = 0
                ft.attrs["EPSG"] = "32647"
                ft.attrs["UTM_ZONE"] = "47N"
                ft.attrs["X_FIRST"] = "500000.0"
                ft.attrs["Y_FIRST"] = "3500000.0"
                ft.attrs["X_STEP"] = "100.0"
                ft.attrs["Y_STEP"] = "-100.0"
                ft.create_dataset("timeseries", data=ts_data)

            res = WORKER.ensure_finite_height_reference_point(mintpy_dir, cfg_path)
            self.assertIsNotNone(res)
            with h5py.File(ts_path, "r") as ft:
                attrs = WORKER.read_h5_attrs(ft)
                exp_lat, exp_lon = WORKER.row_col_to_lalo(1, 1, attrs)
                ref_lat = float(ft.attrs["REF_LAT"])
                ref_lon = float(ft.attrs["REF_LON"])
                self.assertTrue(-90.0 <= ref_lat <= 90.0)
                self.assertTrue(-180.0 <= ref_lon <= 180.0)
                self.assertAlmostEqual(ref_lat, exp_lat, places=6)
                self.assertAlmostEqual(ref_lon, exp_lon, places=6)

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_ensure_finite_height_ref_r6_1_wraps_runner_and_hdf5_errors_with_cause(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            mintpy_dir = Path(td)
            inputs_dir = mintpy_dir / "inputs"
            inputs_dir.mkdir()
            cfg_path = mintpy_dir / "smallbaselineApp.cfg"
            cfg_path.write_text(
                "mintpy.reference.yx = auto\nmintpy.reference.lalo = auto\n",
                encoding="utf-8",
            )
            with h5py.File(inputs_dir / "geometryGeo.h5", "w") as fg:
                fg.create_dataset(
                    "height",
                    data=np.array([[np.nan, 3100.0], [3200.0, 3300.0]], dtype=np.float32),
                )
            with h5py.File(inputs_dir / "ifgramStack.h5", "w") as fi:
                fi.attrs["REF_Y"] = 0
                fi.attrs["REF_X"] = 0
                fi.create_dataset("dropIfgram", data=np.array([True], dtype=bool))
                fi.create_dataset(
                    "unwrapPhase",
                    data=np.array([[[1.0, 2.0], [3.0, 4.0]]], dtype=np.float32),
                )

            # (a) Delegated reference_point RuntimeError("mintpy boom") is wrapped preserving __cause__.
            boom = RuntimeError("mintpy boom")
            def failing_runner(_cfg: Path) -> None:
                raise boom

            with self.assertRaises(RuntimeError) as ctx_a:
                WORKER.ensure_finite_height_reference_point(
                    mintpy_dir, cfg_path, run_ref_step=failing_runner
                )
            self.assertTrue(str(ctx_a.exception).startswith("MINTPY_REFERENCE_REPAIR_FAILED:"))
            self.assertIs(ctx_a.exception.__cause__, boom)

            # (b) HDF5 OSError during timeseries sync is wrapped preserving __cause__.
            with h5py.File(inputs_dir / "ifgramStack.h5", "r+") as fi:
                fi.attrs["REF_Y"] = 1
                fi.attrs["REF_X"] = 1
            with h5py.File(mintpy_dir / "timeseries.h5", "w") as ft:
                ft.attrs["REF_Y"] = 0
                ft.attrs["REF_X"] = 0
                ft.create_dataset("timeseries", data=np.ones((2, 2, 2), dtype=np.float32))
            io_err = OSError("disk read failed")
            real_file = h5py.File

            def fail_ts_open(path: Any, mode: str = "r", *args: Any, **kwargs: Any) -> Any:
                if Path(path).name == "timeseries.h5" and mode == "r+":
                    raise io_err
                return real_file(path, mode, *args, **kwargs)

            with mock.patch.object(h5py, "File", side_effect=fail_ts_open):
                with self.assertRaises(RuntimeError) as ctx_b:
                    WORKER.ensure_finite_height_reference_point(mintpy_dir, cfg_path)
            self.assertTrue(str(ctx_b.exception).startswith("MINTPY_REFERENCE_REPAIR_FAILED:"))
            self.assertIs(ctx_b.exception.__cause__, io_err)

            # (c) HDF5 OSError during read-mode inspection (_read_ref_yx) is wrapped preserving __cause__.
            read_err = OSError("header read failed")

            def fail_ts_read(path: Any, mode: str = "r", *args: Any, **kwargs: Any) -> Any:
                if Path(path).name == "timeseries.h5" and mode == "r":
                    raise read_err
                return real_file(path, mode, *args, **kwargs)

            with mock.patch.object(h5py, "File", side_effect=fail_ts_read):
                with self.assertRaises(RuntimeError) as ctx_c:
                    WORKER.ensure_finite_height_reference_point(mintpy_dir, cfg_path)
            self.assertTrue(str(ctx_c.exception).startswith("MINTPY_REFERENCE_REPAIR_FAILED:"))
            self.assertIs(ctx_c.exception.__cause__, read_err)

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_query_result_colormap_noise_filters_relaxation_and_nanmean(self) -> None:
        # (a) _downsample_velocity_nanmean averages valid cells & enforces >=25% valid fraction.
        vel = np.array(
            [
                [0.01, 0.03, 0.50, np.nan],
                [0.02, 0.04, np.nan, np.nan],
                [0.10, np.nan, np.nan, np.nan],
                [np.nan, np.nan, np.nan, np.nan],
            ],
            dtype=np.float64,
        )
        msk = np.isfinite(vel)
        out_v, out_m = WORKER._downsample_velocity_nanmean(vel, msk, 2)
        self.assertEqual(out_v.shape, (2, 2))
        self.assertTrue(bool(out_m[0, 0]))
        self.assertAlmostEqual(float(out_v[0, 0]), 0.025, places=6)
        self.assertTrue(bool(out_m[0, 1]))
        self.assertAlmostEqual(float(out_v[0, 1]), 0.50, places=6)
        self.assertTrue(bool(out_m[1, 0]))
        self.assertAlmostEqual(float(out_v[1, 0]), 0.10, places=6)
        self.assertFalse(bool(out_m[1, 1]))

        # (b) Crameri colormap polarity: turbo_r/jet_r -> roma and rdbu_r -> vik_r all map negative=red, positive=blue.
        vals = np.array([[-20.0, 0.0, 20.0]], dtype=np.float64)
        vmask = np.ones((1, 3), dtype=bool)
        rgba_turbo = WORKER.render_velocity_rgba(vals, vmask, 20.0, colormap="turbo_r")
        self.assertGreater(float(rgba_turbo[0, 0, 0]), float(rgba_turbo[0, 0, 2]))  # red > blue at -20 (roma)
        self.assertGreater(float(rgba_turbo[0, 1, 1]), float(rgba_turbo[0, 1, 0]))  # bright neutral midpoint at 0
        self.assertGreater(float(rgba_turbo[0, 2, 2]), float(rgba_turbo[0, 2, 0]))  # blue > red at +20 (roma)
        rgba_jet = WORKER.render_velocity_rgba(vals, vmask, 20.0, colormap="jet_r")
        self.assertGreater(float(rgba_jet[0, 0, 0]), float(rgba_jet[0, 0, 2]))
        self.assertGreater(float(rgba_jet[0, 2, 2]), float(rgba_jet[0, 2, 0]))
        rgba_rdbu = WORKER.render_velocity_rgba(vals, vmask, 20.0, colormap="rdbu_r")
        self.assertGreater(float(rgba_rdbu[0, 0, 0]), float(rgba_rdbu[0, 0, 2]))  # red > blue at -20 (vik_r)
        self.assertGreater(float(rgba_rdbu[0, 2, 2]), float(rgba_rdbu[0, 2, 0]))  # blue > red at +20 (vik_r)

        # (c) Full query_result noise masking (avgSpatialCoh + velocityStd) + full_valid_pixels + relaxation.
        with tempfile.TemporaryDirectory() as td:
            mintpy_dir = Path(td)
            preview_path = mintpy_dir / "derived" / "preview.png"
            n = 30  # 900 pixels: 600 clean + 300 noisy
            vel_m = np.full((n, n), 0.012, dtype=np.float32)  # +12 mm/yr clean
            vel_m[20:, :] = 0.095  # noisy alpine outliers (+95 mm/yr)
            avg_coh = np.full((n, n), 0.72, dtype=np.float32)
            avg_coh[20:25, :] = 0.18  # low spatial coherence
            vel_std = np.full((n, n), 0.005, dtype=np.float32)  # 5 mm/yr clean
            vel_std[25:, :] = 0.030  # 30 mm/yr noisy
            mask = np.ones((n, n), dtype=bool)
            base_attrs = {
                "X_FIRST": "98.0",
                "Y_FIRST": "32.0",
                "X_STEP": "0.001",
                "Y_STEP": "-0.001",
                "EPSG": "4326",
                "REF_Y": 0,
                "REF_X": 0,
                "EOSTAGE_TROPO": "no",
            }
            with h5py.File(mintpy_dir / "velocity.h5", "w") as fv:
                for k, v in base_attrs.items():
                    fv.attrs[k] = v
                fv.create_dataset("velocity", data=vel_m)
                # Codex M2: real MintPy layout stores velocityStd inside velocity.h5!
                fv.create_dataset("velocityStd", data=vel_std)
            with h5py.File(mintpy_dir / "timeseries.h5", "w") as ft:
                for k, v in base_attrs.items():
                    ft.attrs[k] = v
                ft.create_dataset("date", data=np.array([b"20230101", b"20230113"]))
                ft.create_dataset("bperp", data=np.array([0.0, 20.0], dtype=np.float32))
                ft.create_dataset("timeseries", data=np.zeros((2, n, n), dtype=np.float32))
            with h5py.File(mintpy_dir / "maskTempCoh.h5", "w") as fm:
                fm.create_dataset("mask", data=mask)
            with h5py.File(mintpy_dir / "avgSpatialCoh.h5", "w") as fa:
                fa.create_dataset("coherence", data=avg_coh)

            with mock.patch.object(WORKER, "build_web_mercator_overlay", return_value=None):
                res_std = WORKER.mode_query_result(
                    {"mintpy_dir": str(mintpy_dir), "preview_path": str(preview_path)}
                )
                self.assertEqual(res_std["colormap"], "roma")
                self.assertEqual(res_std["stats"]["full_valid_pixels"], 600)
                self.assertFalse(res_std["stats"]["filter_relaxed"])
                self.assertAlmostEqual(res_std["stats"]["applied_min_spatial_coh"], 0.40, places=3)
                self.assertAlmostEqual(res_std["stats"]["applied_max_velocity_std_mm_yr"], 15.0, places=3)
                self.assertAlmostEqual(res_std["stats"]["max_mm_yr"], 12.0, places=2)
                self.assertAlmostEqual(res_std["stats"]["p95_abs_mm_yr"], 12.0, places=2)
                self.assertAlmostEqual(res_std["stats"]["display_vabs_mm_yr"], 12.0, places=2)

                # Explicit colormap & override stretch
                custom_prev = mintpy_dir / "derived" / "preview_req_custom.png"
                custom_map = mintpy_dir / "derived" / "map_req_custom.png"
                res_jet = WORKER.mode_query_result(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "preview_path": str(custom_prev),
                        "map_overlay_path": str(custom_map),
                        "colormap": "jet_r",
                        "vabs_override_mm_yr": 50.0,
                    }
                )
                self.assertEqual(res_jet["colormap"], "roma")
                self.assertEqual(Path(res_jet["preview_png_path"]), custom_prev)
                self.assertTrue(custom_prev.is_file())
                self.assertAlmostEqual(res_jet["stats"]["p98_abs_mm_yr"], 50.0, places=3)
                self.assertAlmostEqual(res_jet["stats"]["display_vabs_mm_yr"], 50.0, places=3)
                self.assertAlmostEqual(res_jet["stats"]["vabs_override_mm_yr"], 50.0, places=3)

                # Graceful relaxation when strict filter leaves < 500 pixels
                res_relax = WORKER.mode_query_result(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "preview_path": str(preview_path),
                        "min_spatial_coh": 0.90,
                    }
                )
                self.assertTrue(res_relax["stats"]["filter_relaxed"])
                self.assertEqual(res_relax["stats"]["applied_min_spatial_coh"], 0.25)
                self.assertEqual(res_relax["stats"]["full_valid_pixels"], 600)

                # Crameri Slice C1: raw p95_abs_mm_yr (< 2.0) lifts display_vabs_mm_yr to the 2.0 mm/yr noise floor.
                with h5py.File(mintpy_dir / "velocity.h5", "r+") as fv:
                    fv["velocity"][:20, :] = 0.0005
                res_low = WORKER.mode_query_result(
                    {"mintpy_dir": str(mintpy_dir), "preview_path": str(preview_path)}
                )
                self.assertAlmostEqual(res_low["stats"]["p95_abs_mm_yr"], 0.5, places=2)
                self.assertAlmostEqual(res_low["stats"]["display_vabs_mm_yr"], 2.0, places=2)

    @unittest.skipUnless(h5py is not None and np is not None, "h5py/numpy required")
    def test_query_result_r2_2_r2_3_uniform_sampling_and_no_shared_backing_memory(self) -> None:
        # Codex R2-2: 1024x512 = 524,288 px (> 200k budget). Top half = 0 mm/yr, bottom half = +100 mm/yr.
        # Uniform upfront stride must sample bottom half and report p95_abs_mm_yr >= 99.0!
        with tempfile.TemporaryDirectory() as td:
            mintpy_dir = Path(td)
            preview_path = mintpy_dir / "derived" / "preview_big.png"
            rows, cols = 1024, 512
            vel_m = np.zeros((rows, cols), dtype=np.float32)
            vel_m[rows // 2 :, :] = 0.100  # +100 mm/yr
            base_attrs = {
                "X_FIRST": "98.0",
                "Y_FIRST": "32.0",
                "X_STEP": "0.001",
                "Y_STEP": "-0.001",
                "EPSG": "4326",
                "REF_Y": 0,
                "REF_X": 0,
                "EOSTAGE_TROPO": "no",
            }
            with h5py.File(mintpy_dir / "velocity.h5", "w") as fv:
                for k, v in base_attrs.items():
                    fv.attrs[k] = v
                fv.create_dataset("velocity", data=vel_m)
            with h5py.File(mintpy_dir / "timeseries.h5", "w") as ft:
                for k, v in base_attrs.items():
                    ft.attrs[k] = v
                ft.create_dataset("date", data=np.array([b"20230101", b"20230113"]))
                ft.create_dataset("bperp", data=np.array([0.0, 20.0], dtype=np.float32))
                ft.create_dataset("timeseries", data=np.zeros((2, 2, 2), dtype=np.float32))
            with h5py.File(mintpy_dir / "maskTempCoh.h5", "w") as fm:
                fm.create_dataset("mask", data=np.ones((rows, cols), dtype=bool))

            with mock.patch.object(WORKER, "build_web_mercator_overlay", return_value=None):
                res = WORKER.mode_query_result(
                    {"mintpy_dir": str(mintpy_dir), "preview_path": str(preview_path)}
                )
            self.assertEqual(res["stats"]["full_valid_pixels"], rows * cols)
            self.assertGreaterEqual(res["stats"]["p95_abs_mm_yr"], 99.0)

        # Codex R2-3: contiguous copy slice never shares backing memory with source strip.
        strip = np.arange(1000, dtype=np.float32)
        view_slice = strip[::3]
        copied = np.ascontiguousarray(view_slice, dtype=np.float32).copy()
        self.assertTrue(np.shares_memory(view_slice, strip))
        self.assertFalse(np.shares_memory(copied, strip))


@unittest.skipIf(h5py is None or np is None, "h5py/numpy required")
class RemotePullbackExportTests(unittest.TestCase):
    def _write_geo_velocity_only(self, mintpy_dir: Path) -> Path:
        vel_path = mintpy_dir / "geo_velocity.h5"
        vel_m = np.array([[0.01, -0.02], [0.005, 0.0]], dtype=np.float32)
        with h5py.File(vel_path, "w") as fv:
            fv.attrs["X_FIRST"] = "116.0"
            fv.attrs["Y_FIRST"] = "40.0"
            fv.attrs["X_STEP"] = "0.001"
            fv.attrs["Y_STEP"] = "-0.001"
            fv.attrs["EPSG"] = "4326"
            fv.create_dataset("velocity", data=vel_m)
        return vel_path

    def test_mode_export_geotiff_succeeds_without_timeseries_h5(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir = Path(tmp) / "remote_pullback"
            mintpy_dir.mkdir(parents=True, exist_ok=True)
            self._write_geo_velocity_only(mintpy_dir)
            out_tif = Path(tmp) / "exports" / "vel.tif"

            # Provide lightweight osgeo stub when GDAL is absent in the test interpreter.
            class _FakeBand:
                def __init__(self) -> None:
                    self.arr = None

                def SetNoDataValue(self, _v: float) -> None:
                    pass

                def SetUnitType(self, _u: str) -> None:
                    pass

                def WriteArray(self, arr) -> None:
                    self.arr = arr

                def FlushCache(self) -> None:
                    pass

            class _FakeDataset:
                def __init__(self, path: str) -> None:
                    self._path = Path(path)
                    self._band = _FakeBand()

                def SetGeoTransform(self, _gt) -> None:
                    pass

                def SetProjection(self, _wkt: str) -> None:
                    pass

                def GetRasterBand(self, _idx: int) -> _FakeBand:
                    return self._band

            class _FakeDriver:
                def Create(self, path: str, *_args, **_kwargs) -> _FakeDataset:
                    Path(path).write_bytes(b"II*\x00mock-geotiff")
                    return _FakeDataset(path)

            class _FakeSrs:
                def ImportFromWkt(self, _wkt: str) -> None:
                    pass

                def ExportToWkt(self) -> str:
                    return 'GEOGCS["WGS 84"]'

            class _FakeCrs:
                def to_wkt(self) -> str:
                    return 'GEOGCS["WGS 84"]'

            fake_gdal = types.SimpleNamespace(
                GDT_Float32=6,
                UseExceptions=lambda: None,
                GetDriverByName=lambda _name: _FakeDriver(),
            )
            fake_osr = types.SimpleNamespace(SpatialReference=_FakeSrs)
            fake_osgeo = types.ModuleType("osgeo")
            fake_osgeo.gdal = fake_gdal  # type: ignore[attr-defined]
            fake_osgeo.osr = fake_osr  # type: ignore[attr-defined]

            with (
                mock.patch.dict(sys.modules, {"osgeo": fake_osgeo, "osgeo.gdal": fake_gdal, "osgeo.osr": fake_osr}),
                mock.patch.object(WORKER, "build_transformer_to_file_crs", return_value=(None, _FakeCrs())),
            ):
                res = WORKER.mode_export(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "format": "geotiff",
                        "output_path": str(out_tif),
                    }
                )
            self.assertTrue(res["ok"])
            self.assertEqual(res["format"], "geotiff")
            self.assertEqual(res["valid_pixels"], 4)
            self.assertTrue(out_tif.is_file())

    def test_mode_export_vector_raises_remote_timeseries_not_pulled_back(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir = Path(tmp) / "remote_pullback"
            mintpy_dir.mkdir(parents=True, exist_ok=True)
            self._write_geo_velocity_only(mintpy_dir)

            for fmt, ext in (("gpkg", ".gpkg"), ("shp", ".shp")):
                with self.assertRaises(WORKER.WorkerError) as ctx:
                    WORKER.mode_export(
                        {
                            "mintpy_dir": str(mintpy_dir),
                            "format": fmt,
                            "output_path": str(Path(tmp) / f"out{ext}"),
                        }
                    )
                self.assertEqual(ctx.exception.code, "REMOTE_TIMESERIES_NOT_PULLED_BACK")

    def test_prefers_geo_velocity_over_radar_velocity_for_remote_query_result(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            derived_dir = Path(tmp) / "03_Ifg_Stacks" / "remote_isce2_run1" / "derived"
            derived_dir.mkdir(parents=True, exist_ok=True)
            preview_path = Path(tmp) / "preview.png"

            # Radar-coordinate velocity.h5 lacks X_FIRST/Y_FIRST/X_STEP/Y_STEP.
            radar_vel = derived_dir / "velocity.h5"
            with h5py.File(radar_vel, "w") as fv:
                fv.attrs["FILE_TYPE"] = "velocity"
                fv.attrs["UNIT"] = "m/yr"
                fv.create_dataset(
                    "velocity",
                    data=np.array([[0.05, 0.05], [0.05, 0.05]], dtype=np.float32),
                )

            # Geocoded geo_velocity.h5 carries X_FIRST/Y_FIRST/X_STEP/Y_STEP.
            geo_vel = self._write_geo_velocity_only(derived_dir)

            vel_path, ts_path, _ = WORKER.resolve_active_result_files(
                derived_dir, require_timeseries=False
            )
            self.assertEqual(vel_path.resolve(), geo_vel.resolve())
            self.assertIsNone(ts_path)

            class _IdentityTransformer:
                def transform(self, xs, ys):
                    return xs, ys

            with (
                mock.patch.object(WORKER, "build_web_mercator_overlay", return_value=None),
                mock.patch.object(
                    WORKER,
                    "build_transformer_to_file_crs",
                    return_value=(_IdentityTransformer(), None),
                ),
            ):
                res = WORKER.mode_query_result(
                    {
                        "mintpy_dir": str(derived_dir),
                        "preview_path": str(preview_path),
                    }
                )
            self.assertTrue(res["ok"])
            self.assertEqual(Path(res["velocity_h5_path"]).resolve(), geo_vel.resolve())
            self.assertEqual(res["provenance"]["active_velocity_file"], "geo_velocity.h5")
            self.assertEqual(res["stats"]["full_valid_pixels"], 4)
            self.assertEqual(len(res["bounds_latlon"]), 4)
            self.assertTrue(preview_path.is_file())


if __name__ == "__main__":
    unittest.main()
