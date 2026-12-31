from __future__ import annotations

import importlib.util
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

WORKER_PATH = Path(__file__).resolve().parents[1] / "src" / "insar_mintpy_worker.py"
SPEC = importlib.util.spec_from_file_location("insar_mintpy_worker_ts_test", WORKER_PATH)
assert SPEC and SPEC.loader
WORKER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WORKER)


class _FakeDataset:
    def __init__(self, data):
        self._data = data
        self.shape = np.shape(data)

    def __getitem__(self, key):
        return self._data[key]


class _FakeH5File:
    def __init__(self, datasets: dict, attrs: dict | None = None):
        self._datasets = {k: _FakeDataset(v) for k, v in datasets.items()}
        self.attrs = dict(attrs or {})

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        return False

    def __contains__(self, key):
        return key in self._datasets

    def __getitem__(self, key):
        return self._datasets[key]

    def keys(self):
        return list(self._datasets.keys())


def _build_fake_modules(files_map: dict[str, _FakeH5File]):
    fake_h5py = types.ModuleType("h5py")

    def _open_file(path, mode="r"):
        assert mode == "r", f"read-only mode expected, got {mode}"
        key = str(Path(path).resolve())
        if key not in files_map:
            raise FileNotFoundError(f"missing fake h5 file: {key}")
        return files_map[key]

    fake_h5py.File = _open_file

    fake_pyproj = types.ModuleType("pyproj")

    class _FakeCRS:
        @staticmethod
        def from_epsg(code):
            return code

    class _FakeTransformer:
        @staticmethod
        def from_crs(src, dst, always_xy=True):
            return _FakeTransformer()

        def transform(self, x, y):
            return (x, y)

    fake_pyproj.CRS = _FakeCRS
    fake_pyproj.Transformer = _FakeTransformer
    return fake_h5py, fake_pyproj


@unittest.skipIf(np is None, "numpy required for synthetic HDF5 tests")
class InsarTsWorkerModesTests(unittest.TestCase):
    def _create_synthetic_mintpy(self, root: Path) -> tuple[Path, dict[str, _FakeH5File]]:
        mintpy_dir = root / "mintpy"
        inputs_dir = mintpy_dir / "inputs"
        inputs_dir.mkdir(parents=True, exist_ok=True)
        vel_path = mintpy_dir / "velocity.h5"
        ts_path = mintpy_dir / "timeseries.h5"
        base_path = mintpy_dir / "timeseries_base.h5"
        msk_path = mintpy_dir / "maskTempCoh.h5"
        tcoh_path = mintpy_dir / "temporalCoherence.h5"
        geom_path = inputs_dir / "geometryGeo.h5"

        # Touch files so `.is_file()` checks pass cleanly.
        for p in (vel_path, ts_path, base_path, msk_path, tcoh_path, geom_path):
            p.write_bytes(b"fake-h5")

        attrs = {
            "EPSG": "4326",
            "X_FIRST": "-99.5",
            "Y_FIRST": "19.6",
            "X_STEP": "0.01",
            "Y_STEP": "-0.01",
            "REF_Y": "1",
            "REF_X": "1",
            "REF_DATE": "20230101",
            "WAVELENGTH": "0.05546576",
            "ORBIT_DIRECTION": "DESCENDING",
            "PLATFORM": "Sen",
            "RELATIVE_ORBIT": "143",
        }

        n_rows, n_cols = 5, 6
        dates = np.array([b"20230101", b"20230401", b"20230701", b"20231001"])
        bperp = np.array([0.0, -35.0, 42.0, -10.0], dtype=np.float32)

        vel = np.full((n_rows, n_cols), -0.02, dtype=np.float32)
        vel[1, 1] = 0.0  # Exact zero at reference pixel
        vel[0, 5] = np.nan
        vstd = np.full((n_rows, n_cols), 0.002, dtype=np.float32)

        mask = np.ones((n_rows, n_cols), dtype=bool)
        mask[2, 3] = False  # Masked interior pixel

        tcoh = np.full((n_rows, n_cols), 0.88, dtype=np.float32)
        tcoh[1, 1] = 0.96
        tcoh[2, 3] = 0.25

        height = np.full((n_rows, n_cols), 2240.0, dtype=np.float32)

        ts = np.zeros((4, n_rows, n_cols), dtype=np.float32)
        ts[1, :, :] = -0.005
        ts[2, :, :] = -0.010
        ts[3, :, :] = -0.020
        # Reference pixel stays exact 0.0 across epochs
        ts[:, 1, 1] = 0.0
        # Steep jump between col 1 and col 2 on latest epoch (16 mm > C-band lambda/4)
        ts[3, 2, 2] = -0.016

        files_map = {
            str(vel_path.resolve()): _FakeH5File({"velocity": vel, "velocityStd": vstd}, attrs),
            str(ts_path.resolve()): _FakeH5File({"timeseries": ts, "date": dates, "bperp": bperp}, attrs),
            str(base_path.resolve()): _FakeH5File({"timeseries": ts, "date": dates}, attrs),
            str(msk_path.resolve()): _FakeH5File({"mask": mask}, attrs),
            str(tcoh_path.resolve()): _FakeH5File({"temporalCoherence": tcoh}, attrs),
            str(geom_path.resolve()): _FakeH5File({"height": height}, attrs),
        }
        return mintpy_dir, files_map

    def test_mode_ts_summary_returns_metadata_and_percentiles_without_arrays(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp))
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res = WORKER.mode_ts_summary({"mintpy_dir": str(mintpy_dir)})

        self.assertTrue(res["ok"])
        self.assertTrue(res["files_present"]["velocity_h5"])
        self.assertTrue(res["files_present"]["timeseries_h5"])
        self.assertTrue(res["files_present"]["geometry_h5"])
        self.assertEqual(res["grid"]["n_rows"], 5)
        self.assertEqual(res["grid"]["n_cols"], 6)
        self.assertEqual(res["grid"]["crs_epsg"], 4326)
        self.assertEqual(res["sensor"]["orbit_direction"], "DESCENDING")
        self.assertAlmostEqual(res["sensor"]["wavelength_m"], 0.05546576, places=6)
        self.assertEqual(res["sensor"]["los_sign"], "positive_toward_satellite")
        self.assertEqual(res["temporal"]["epoch_count"], 4)
        self.assertEqual(res["temporal"]["start_date"], "20230101")
        self.assertEqual(res["temporal"]["end_date"], "20231001")
        self.assertTrue(res["reference_pixel"]["valid"])
        self.assertEqual(res["reference_pixel"]["ref_ts_value_m"], 0.0)
        self.assertGreater(res["velocity_stats_mm_yr"]["valid_pixels"], 0)
        self.assertEqual(res["velocity_stats_mm_yr"]["total_pixels"], 30)
        self.assertIn("p50", res["velocity_stats_mm_yr"])
        self.assertIn("p50", res["temporal_coherence_stats"])
        self.assertEqual(len(res["companion_grids"]), 4)

    def test_mode_query_profile_extracts_transect_and_swath_without_clamping(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp))
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res_ok = WORKER.mode_query_profile(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "start_lat": 19.575,
                        "start_lon": -99.495,
                        "end_lat": 19.575,
                        "end_lon": -99.445,
                        "n_samples": 6,
                        "swath_width_m": 0.0,
                        "epoch_date": "20231001",
                    }
                )
                self.assertTrue(res_ok["ok"])
                self.assertEqual(res_ok["status"], "ok")
                self.assertEqual(len(res_ok["samples"]), 6)
                self.assertEqual(res_ok["epoch_date"], "20231001")
                # Masked pixel at (2, 3) stays invalid instead of fabricating zero.
                masked_hits = [s for s in res_ok["samples"] if s["row"] == 2 and s["col"] == 3]
                self.assertTrue(masked_hits)
                self.assertFalse(masked_hits[0]["valid"])
                self.assertIsNone(masked_hits[0]["cumulative_disp_m"])

                # Swath averaging restores valid mean around masked pixel (2, 3).
                res_swath = WORKER.mode_query_profile(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "start_lat": 19.575,
                        "start_lon": -99.495,
                        "end_lat": 19.575,
                        "end_lon": -99.445,
                        "n_samples": 6,
                        "swath_width_m": 2500.0,
                        "epoch_date": "20231001",
                    }
                )
                swath_hits = [s for s in res_swath["samples"] if s["row"] == 2 and s["col"] == 3]
                self.assertTrue(swath_hits[0]["valid"])

                # Out-of-bounds endpoint MUST NOT be clamped.
                res_oob = WORKER.mode_query_profile(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "start_lat": 19.575,
                        "start_lon": -99.495,
                        "end_lat": 20.500,
                        "end_lon": -98.000,
                        "n_samples": 3,
                    }
                )
                self.assertTrue(res_oob["ok"])
                self.assertEqual(res_oob["status"], "out_of_bounds")
                self.assertFalse(res_oob["samples"][-1]["valid"])
                self.assertLess(res_oob["samples"][-1]["row"], 0)

    def test_mode_query_profile_rejects_invalid_sample_count_and_swath(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp))
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                with self.assertRaises(WORKER.WorkerError) as ctx_n:
                    WORKER.mode_query_profile(
                        {
                            "mintpy_dir": str(mintpy_dir),
                            "start_lat": 19.575,
                            "start_lon": -99.495,
                            "end_lat": 19.575,
                            "end_lon": -99.455,
                            "n_samples": 513,
                        }
                    )
                self.assertEqual(ctx_n.exception.code, "INVALID_PROFILE_SAMPLES")

                with self.assertRaises(WORKER.WorkerError) as ctx_w:
                    WORKER.mode_query_profile(
                        {
                            "mintpy_dir": str(mintpy_dir),
                            "start_lat": 19.575,
                            "start_lon": -99.495,
                            "end_lat": 19.575,
                            "end_lon": -99.455,
                            "n_samples": 8,
                            "swath_width_m": 6000.0,
                        }
                    )
                self.assertEqual(ctx_w.exception.code, "INVALID_SWATH_WIDTH")


if __name__ == "__main__":
    unittest.main()
