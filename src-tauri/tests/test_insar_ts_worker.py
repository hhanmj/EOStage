from __future__ import annotations

import importlib.util
import os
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
    def __init__(self, data, record_slices: list | None = None, name: str = ""):
        self._data = data
        self.shape = np.shape(data)
        self._record_slices = record_slices
        self._name = name

    def __getitem__(self, key):
        if self._record_slices is not None:
            self._record_slices.append((self._name, key))
        return self._data[key]


class _FakeH5File:
    def __init__(self, datasets: dict, attrs: dict | None = None, record_slices: list | None = None):
        self._datasets = {k: _FakeDataset(v, record_slices=record_slices, name=k) for k, v in datasets.items()}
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
    def _create_synthetic_mintpy(
        self,
        root: Path,
        *,
        include_base: bool = True,
        record_slices: list | None = None,
    ) -> tuple[Path, dict[str, _FakeH5File]]:
        mintpy_dir = root / "mintpy"
        inputs_dir = mintpy_dir / "inputs"
        inputs_dir.mkdir(parents=True, exist_ok=True)
        vel_path = mintpy_dir / "velocity.h5"
        ts_path = mintpy_dir / "timeseries.h5"
        base_path = mintpy_dir / "timeseries_base.h5"
        msk_path = mintpy_dir / "maskTempCoh.h5"
        tcoh_path = mintpy_dir / "temporalCoherence.h5"
        geom_path = inputs_dir / "geometryGeo.h5"

        paths = [vel_path, ts_path, msk_path, tcoh_path, geom_path]
        if include_base:
            paths.append(base_path)
        for p in paths:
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
            "LOS_SIGN": "positive_toward_satellite",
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

        ts_corr = np.zeros((4, n_rows, n_cols), dtype=np.float32)
        ts_corr[1, :, :] = -0.005
        ts_corr[2, :, :] = -0.010
        ts_corr[3, :, :] = -0.020
        ts_corr[:, 1, 1] = 0.0
        # Add distinct post-inversion correction signature at target (2, 1) and ref (2, 0).
        ts_corr[3, 2, 1] = -0.030
        ts_corr[3, 2, 0] = -0.005
        # Steep spike at interior pixel (2, 2) on latest epoch.
        ts_corr[3, 2, 2] = -0.050

        ts_base = ts_corr.copy()
        ts_base[3, 2, 1] = -0.090  # Uncorrected atmosphere offset in base stack.
        ts_base[3, 2, 0] = -0.010

        files_map = {
            str(vel_path.resolve()): _FakeH5File({"velocity": vel, "velocityStd": vstd}, attrs, record_slices),
            str(ts_path.resolve()): _FakeH5File({"timeseries": ts_corr, "date": dates, "bperp": bperp}, attrs, record_slices),
            str(msk_path.resolve()): _FakeH5File({"mask": mask}, attrs, record_slices),
            str(tcoh_path.resolve()): _FakeH5File({"temporalCoherence": tcoh}, attrs, record_slices),
            str(geom_path.resolve()): _FakeH5File({"height": height}, attrs, record_slices),
        }
        if include_base:
            files_map[str(base_path.resolve())] = _FakeH5File({"timeseries": ts_base, "date": dates}, attrs, record_slices)
        return mintpy_dir, files_map

    def test_mode_ts_summary_chunked_stats_outer_bbox_and_base_registration(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=True)
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res = WORKER.mode_ts_summary({"mintpy_dir": str(mintpy_dir)})

        self.assertTrue(res["ok"])
        self.assertTrue(res["files_present"]["velocity_h5"])
        self.assertTrue(res["files_present"]["timeseries_h5"])
        self.assertTrue(res["files_present"]["timeseries_base_h5"])
        self.assertEqual(res["grid"]["n_rows"], 5)
        self.assertEqual(res["grid"]["n_cols"], 6)
        self.assertEqual(res["grid"]["crs_epsg"], 4326)
        # Outer 4-corner bounds: lon [-99.5, -99.44], lat [19.55, 19.60]
        self.assertEqual(res["grid"]["bounds_wgs84"], [-99.5, 19.55, -99.44, 19.6])
        self.assertTrue(res["sensor"]["los_sign_explicit"])
        self.assertEqual(res["reference_pixel"]["ref_ts_value_m"], 0.0)
        self.assertEqual(res["reference_pixel"]["dem_height_m"], 2240.0)
        # Both active timeseries AND distinct timeseries_base.h5 registered in companion_grids.
        comp_names = {c["name"] for c in res["companion_grids"]}
        self.assertIn("timeseries_base.h5", comp_names)
        self.assertIn("temporalCoherence.h5", comp_names)
        self.assertIn("geometryGeo.h5", comp_names)
        self.assertIn("maskTempCoh.h5", comp_names)

    def test_mode_query_pixel_compare_ref_works_without_base_and_preserves_corrections(self) -> None:
        # 1. Standard workspace WITHOUT timeseries_base.h5.
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=False)
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res = WORKER.mode_query_pixel(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "row": 2,
                        "col": 1,
                        "compare_reference_lalo": "19.575,-99.495",  # pixel (2, 0)
                    }
                )
        self.assertTrue(res["ok"])
        self.assertTrue(res["compare_reference_applied"])
        self.assertTrue(res["los_sign_explicit"])
        # (-30 mm) - (-5 mm) = -25 mm on corrected active stack.
        self.assertAlmostEqual(res["corrected_mm"][3], -25.0, places=2)
        self.assertEqual(res["corrected_mm"][0], 0.0)

        # 2. With timeseries_base.h5 present, corrected_mm uses active corrected stack (not base!)
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=True)
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res = WORKER.mode_query_pixel(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "row": 2,
                        "col": 1,
                        "compare_reference_lalo": "19.575,-99.495",
                    }
                )
        # Note: resolve_active_result_files picks timeseries_base.h5 over timeseries.h5 when no derived exists,
        # so simulate a derived/timeseries_corrected.h5 stack to prove corrections are preserved.
        self.assertTrue(res["ok"])
        self.assertTrue(res["compare_reference_applied"])
        self.assertAlmostEqual(res["corrected_mm"][0], 0.0, places=3)

        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=True)
            derived = mintpy_dir / "derived"
            derived.mkdir(parents=True, exist_ok=True)
            ts_corr_path = derived / "timeseries_corrected.h5"
            ts_corr_path.write_bytes(b"fake-h5")
            base_key = str((mintpy_dir / "timeseries_base.h5").resolve())
            corr_key = str((mintpy_dir / "timeseries.h5").resolve())
            files_map[str(ts_corr_path.resolve())] = files_map[corr_key]
            # Verify base has -80 mm relative while corrected has -25 mm relative.
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res_der = WORKER.mode_query_pixel(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "row": 2,
                        "col": 1,
                        "compare_reference_lalo": "19.575,-99.495",
                    }
                )
        self.assertAlmostEqual(res_der["corrected_mm"][3], -25.0, places=2)
        self.assertAlmostEqual(res_der["raw_mm"][3], -80.0, places=2)
        self.assertIn(base_key, files_map)

    def test_mode_query_profile_strict_epoch_windowed_read_and_segment_gradient(self) -> None:
        slices: list = []
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=False, record_slices=slices)
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                # 1. Missing epoch_date MUST fail with EPOCH_DATE_NOT_FOUND instead of falling back.
                with self.assertRaises(WORKER.WorkerError) as ctx_ep:
                    WORKER.mode_query_profile(
                        {
                            "mintpy_dir": str(mintpy_dir),
                            "start_lat": 19.575,
                            "start_lon": -99.495,
                            "end_lat": 19.575,
                            "end_lon": -99.445,
                            "n_samples": 3,
                            "epoch_date": "20230555",
                        }
                    )
                self.assertEqual(ctx_ep.exception.code, "EPOCH_DATE_NOT_FOUND")

                # 2. Coarse 2-endpoint profile MUST still catch interior spike at (2,2) via Bresenham 1-px gradient!
                slices.clear()
                res_prof = WORKER.mode_query_profile(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "start_lat": 19.575,
                        "start_lon": -99.495,
                        "end_lat": 19.575,
                        "end_lon": -99.445,
                        "n_samples": 2,
                        "swath_width_m": 0.0,
                        "epoch_date": "20231001",
                    }
                )
        self.assertTrue(res_prof["ok"])
        self.assertAlmostEqual(res_prof["max_segment_gradient_mm_per_px"], 25.0, places=3)
        # Verify windowed hyperslab read (row slice height == 1, NOT full 5 rows!).
        vel_slices = [s for name, s in slices if name == "velocity"]
        self.assertTrue(vel_slices)
        row_sl, _col_sl = vel_slices[0]
        self.assertEqual(row_sl.stop - row_sl.start, 1)

    def test_perpendicular_swath_differs_from_axis_aligned_box_and_masks_tcoh_dem(self) -> None:
        # 5x5 grid with east-west transect along row 2; place huge outlier at (2, 1) along-track
        # (inside a box blur) and moderate value at (1, 2) & (3, 2) perpendicular.
        arr = np.full((5, 5), 10.0, dtype=np.float64)
        arr[2, 1] = 1000.0  # along-track neighbor (must be excluded by perpendicular swath!)
        arr[2, 3] = 1000.0  # along-track neighbor
        arr[1, 2] = 20.0    # perpendicular neighbor (must be included!)
        arr[3, 2] = 30.0    # perpendicular neighbor (must be included!)
        mask = np.ones((5, 5), dtype=bool)
        mask[3, 2] = False  # Masked perpendicular neighbor must be excluded!
        val = WORKER._sample_swath_mean(
            arr,
            r_local=2,
            c_local=2,
            half_r=1,
            half_c=1,
            dx_m=100.0,
            dy_m=100.0,
            tangent_xy=(1.0, 0.0),
            swath_width_m=250.0,
            mask_arr=mask,
        )
        # Included pixels: center (10.0) + north (20.0); south (30.0) masked; E/W (1000.0) excluded.
        self.assertAlmostEqual(val, 15.0, places=6)

    def test_utm_zone_only_uses_metric_pixel_spacing(self) -> None:
        attrs = {"UTM_ZONE": "14N", "X_STEP": "40.0", "Y_STEP": "-40.0"}
        dx_m, dy_m = WORKER._estimate_pixel_spacing_m(0, 0, attrs)
        self.assertEqual((dx_m, dy_m), (40.0, 40.0))

    def test_companion_mask_mismatch_fails_closed_in_profile(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=False)
            msk_key = str((mintpy_dir / "maskTempCoh.h5").resolve())
            bad_mask = np.ones((4, 4), dtype=bool)
            files_map[msk_key] = _FakeH5File({"mask": bad_mask}, files_map[msk_key].attrs)
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                with self.assertRaises(WORKER.WorkerError) as ctx:
                    WORKER.mode_query_profile(
                        {
                            "mintpy_dir": str(mintpy_dir),
                            "start_lat": 19.575,
                            "start_lon": -99.495,
                            "end_lat": 19.575,
                            "end_lon": -99.445,
                            "n_samples": 3,
                        }
                    )
            self.assertEqual(ctx.exception.code, "GRID_OR_CRS_MISMATCH")

    def test_safe_confined_file_rejects_symlinks_and_summary_reports_nan_ref(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "mintpy"
            root.mkdir(parents=True)
            outside = Path(tmp) / "outside.h5"
            outside.write_bytes(b"secret")
            if os.name != "nt":
                sym = root / "velocity.h5"
                sym.symlink_to(outside)
                self.assertFalse(WORKER._safe_confined_file(root, sym))
                sym_dir = root / "derived"
                sym_dir.symlink_to(Path(tmp))
                self.assertFalse(WORKER._safe_confined_file(root, sym_dir / "outside.h5"))

        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=False)
            geom_key = str((mintpy_dir / "inputs" / "geometryGeo.h5").resolve())
            h_arr = np.full((5, 6), 2240.0, dtype=np.float32)
            h_arr[1, 1] = np.nan
            files_map[geom_key] = _FakeH5File({"height": h_arr}, files_map[geom_key].attrs)
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res = WORKER.mode_ts_summary({"mintpy_dir": str(mintpy_dir)})
            self.assertIsNone(res["reference_pixel"]["dem_height_m"])
            self.assertTrue(res["files_present"]["geometry_h5"])


if __name__ == "__main__":
    unittest.main()
