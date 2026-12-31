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
    def __init__(
        self,
        data,
        record_slices: list | None = None,
        name: str = "",
        external=None,
        is_virtual: bool = False,
    ):
        self._data = data
        self.shape = np.shape(data)
        self._record_slices = record_slices
        self._name = name
        self.external = external
        self.is_virtual = is_virtual

    def __getitem__(self, key):
        if self._record_slices is not None:
            self._record_slices.append((self._name, key))
        return self._data[key]


class ExternalLink:
    def __init__(self, filename: str, path: str):
        self.filename = filename
        self.path = path


class SoftLink:
    def __init__(self, path: str):
        self.path = path


class _FakeH5File:
    def __init__(
        self,
        datasets: dict,
        attrs: dict | None = None,
        record_slices: list | None = None,
        links: dict | None = None,
        external_datasets: dict | None = None,
        virtual_datasets: set[str] | None = None,
    ):
        ext_map = external_datasets or {}
        virt_set = virtual_datasets or set()
        self._datasets = {
            k: _FakeDataset(
                v,
                record_slices=record_slices,
                name=k,
                external=ext_map.get(k),
                is_virtual=(k in virt_set),
            )
            for k, v in datasets.items()
        }
        self._links = dict(links or {})
        self.attrs = dict(attrs or {})

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        return False

    def __contains__(self, key):
        return key in self._datasets

    def __getitem__(self, key):
        return self._datasets[key]

    def get(self, key, getlink=False):
        if getlink:
            return self._links.get(key)
        return self._datasets.get(key)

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

    def test_hdf5_external_link_softlink_escape_and_external_storage_blocked(self) -> None:
        ext_file = _FakeH5File(
            {"velocity": np.zeros((2, 2), dtype=np.float32)},
            links={"velocity": ExternalLink("secret.h5", "velocity")},
        )
        with self.assertRaises(WORKER.WorkerError) as ctx1:
            WORKER._assert_no_hdf5_external_storage(ext_file, "velocity")
        self.assertEqual(ctx1.exception.code, "HDF5_EXTERNAL_STORAGE_BLOCKED")

        soft_file = _FakeH5File(
            {"velocity": np.zeros((2, 2), dtype=np.float32)},
            links={"velocity": SoftLink("../outside")},
        )
        with self.assertRaises(WORKER.WorkerError) as ctx2:
            WORKER._assert_no_hdf5_external_storage(soft_file, "velocity")
        self.assertEqual(ctx2.exception.code, "HDF5_EXTERNAL_STORAGE_BLOCKED")

        raw_ext_file = _FakeH5File(
            {"velocity": np.zeros((2, 2), dtype=np.float32)},
            external_datasets={"velocity": [("ext.bin", 0, 16)]},
        )
        with self.assertRaises(WORKER.WorkerError) as ctx3:
            WORKER._assert_no_hdf5_external_storage(raw_ext_file, "velocity")
        self.assertEqual(ctx3.exception.code, "HDF5_EXTERNAL_STORAGE_BLOCKED")

    def test_mode_query_pixel_rejects_misaligned_companions_and_reports_ref_flags(self) -> None:
        # Same-shape misaligned timeseries_base.h5 must fail closed with GRID_OR_CRS_MISMATCH.
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=True)
            base_key = str((mintpy_dir / "timeseries_base.h5").resolve())
            bad_attrs = dict(files_map[base_key].attrs)
            bad_attrs["X_FIRST"] = "-99.4"
            files_map[base_key] = _FakeH5File(
                {"timeseries": files_map[base_key]["timeseries"][:], "date": files_map[base_key]["date"][:]},
                bad_attrs,
            )
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                with self.assertRaises(WORKER.WorkerError) as ctx:
                    WORKER.mode_query_pixel({"mintpy_dir": str(mintpy_dir), "row": 2, "col": 1})
            self.assertEqual(ctx.exception.code, "GRID_OR_CRS_MISMATCH")

        # Missing REF_DATE and NaN ref DEM/tcoh/ts emit explicit booleans without silent fallback.
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=False)
            ts_key = str((mintpy_dir / "timeseries.h5").resolve())
            tcoh_key = str((mintpy_dir / "temporalCoherence.h5").resolve())
            geom_key = str((mintpy_dir / "inputs" / "geometryGeo.h5").resolve())

            ts_arr = files_map[ts_key]["timeseries"][:].copy()
            ts_arr[0, 1, 1] = np.nan
            ts_attrs = dict(files_map[ts_key].attrs)
            ts_attrs["REF_DATE"] = "20200101"
            files_map[ts_key] = _FakeH5File(
                {"timeseries": ts_arr, "date": files_map[ts_key]["date"][:]},
                ts_attrs,
            )
            tc_arr = files_map[tcoh_key]["temporalCoherence"][:].copy()
            tc_arr[1, 1] = np.nan
            files_map[tcoh_key] = _FakeH5File({"temporalCoherence": tc_arr}, files_map[tcoh_key].attrs)
            h_arr = files_map[geom_key]["height"][:].copy()
            h_arr[1, 1] = np.nan
            files_map[geom_key] = _FakeH5File({"height": h_arr}, files_map[geom_key].attrs)

            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res = WORKER.mode_query_pixel({"mintpy_dir": str(mintpy_dir), "row": 2, "col": 1})
            self.assertFalse(res["ref_date_found"])
            self.assertTrue(res["ref_tcoh_nonfinite"])
            self.assertTrue(res["ref_dem_nonfinite"])
            self.assertTrue(res["has_mask"])

            # When REF_DATE IS present and ref ts value is NaN, ref_ts_nonfinite is True.
            ts_attrs["REF_DATE"] = "20230101"
            files_map[ts_key] = _FakeH5File(
                {"timeseries": ts_arr, "date": files_map[ts_key]["date"][:]},
                ts_attrs,
            )
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res2 = WORKER.mode_query_pixel({"mintpy_dir": str(mintpy_dir), "row": 2, "col": 1})
            self.assertTrue(res2["ref_date_found"])
            self.assertTrue(res2["ref_ts_nonfinite"])

    def test_profile_rejects_misaligned_ts_and_reports_true_effective_swath_width(self) -> None:
        # Misaligned timeseries.h5 raises GRID_OR_CRS_MISMATCH explicitly.
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=False)
            ts_key = str((mintpy_dir / "timeseries.h5").resolve())
            bad_attrs = dict(files_map[ts_key].attrs)
            bad_attrs["X_STEP"] = "0.02"
            files_map[ts_key] = _FakeH5File(
                {"timeseries": files_map[ts_key]["timeseries"][:], "date": files_map[ts_key]["date"][:]},
                bad_attrs,
            )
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

        # Asymmetric UTM pixels (100 m x 10 m) requesting 5000 m swath on E-W transect -> 1280 m.
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir = Path(tmp) / "mintpy"
            mintpy_dir.mkdir(parents=True, exist_ok=True)
            vel_path = mintpy_dir / "velocity.h5"
            vel_path.write_bytes(b"fake-h5")
            utm_attrs = {
                "UTM_ZONE": "14N",
                "X_FIRST": "500000.0",
                "Y_FIRST": "2160000.0",
                "X_STEP": "100.0",
                "Y_STEP": "-10.0",
                "REF_Y": "1",
                "REF_X": "1",
                "WAVELENGTH": "0.05546576",
                "ORBIT_DIRECTION": "DESCENDING",
                "LOS_SIGN": "positive_toward_satellite",
            }
            vel = np.full((140, 20), -0.01, dtype=np.float32)
            files_map = {str(vel_path.resolve()): _FakeH5File({"velocity": vel}, utm_attrs)}
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with (
                mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}),
                mock.patch.object(
                    WORKER,
                    "lalo_to_row_col",
                    side_effect=lambda lat, lon, _attrs: (70, 2 if lon < -99.0 else 12, 0.0, 0.0),
                ),
            ):
                res = WORKER.mode_query_profile(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "start_lat": 19.5,
                        "start_lon": -99.1,
                        "end_lat": 19.5,
                        "end_lon": -98.9,
                        "n_samples": 3,
                        "swath_width_m": 5000.0,
                    }
                )
            self.assertTrue(res["ok"])
            self.assertLess(res["effective_swath_width_m"], 5000.0)
            self.assertAlmostEqual(res["effective_swath_width_m"], 1280.0, places=3)

    def test_summary_percentile_method_wide_chunking_diagonal_fallback_and_path_scrub(self) -> None:
        # 1. Exact percentiles metadata on small raster.
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=False)
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res = WORKER.mode_ts_summary({"mintpy_dir": str(mintpy_dir)})
        self.assertEqual(res["velocity_stats_mm_yr"]["percentile_method"], "exact")
        self.assertGreater(res["velocity_stats_mm_yr"]["reservoir_sample_size"], 0)
        self.assertEqual(res["temporal_coherence_stats"]["percentile_method"], "exact")
        self.assertTrue(res["reference_pixel"]["ref_date_found"])

        # 2. Dynamic chunk_rows under 16 MiB budget on wide synthetic dataset (25000 cols).
        seen_heights: list[int] = []

        class _WideDs:
            shape = (4, 25000)

            def __getitem__(self, key):
                r_sl, _ = key
                seen_heights.append(r_sl.stop - r_sl.start)
                return np.zeros((r_sl.stop - r_sl.start, 25000), dtype=np.float32)

        stats_wide = WORKER._chunked_streaming_stats(_WideDs(), None, scale=1.0, chunk_rows=256)
        self.assertTrue(seen_heights)
        self.assertLessEqual(max(seen_heights) * 25000 * 8, 16 * 1024 * 1024)
        self.assertEqual(stats_wide["percentile_method"], "reservoir_sample")
        self.assertEqual(stats_wide["reservoir_sample_size"], 65536)

        # 3. Large diagonal transect exceeding 32 MiB bbox falls back to local window reads.
        class _HugeVelDs:
            shape = (3000, 3000)  # 3000 * 3000 * 8 = 72 MiB > 32 MiB

            def __init__(self):
                self.slices: list = []

            def __getitem__(self, key):
                r_sl, c_sl = key
                self.slices.append((r_sl.stop - r_sl.start, c_sl.stop - c_sl.start))
                return np.full((r_sl.stop - r_sl.start, c_sl.stop - c_sl.start), -0.01, dtype=np.float32)

        huge_ds = _HugeVelDs()

        class _HugeVelFile:
            def __init__(self):
                self.attrs = {
                    "EPSG": "4326",
                    "X_FIRST": "-99.5",
                    "Y_FIRST": "19.6",
                    "X_STEP": "0.001",
                    "Y_STEP": "-0.001",
                    "WAVELENGTH": "0.05546576",
                    "ORBIT_DIRECTION": "DESCENDING",
                    "LOS_SIGN": "positive_toward_satellite",
                }

            def __enter__(self):
                return self

            def __exit__(self, *args):
                return False

            def __contains__(self, key):
                return key == "velocity"

            def __getitem__(self, key):
                return huge_ds

            def get(self, key, getlink=False):
                return None

        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir = Path(tmp) / "mintpy"
            mintpy_dir.mkdir(parents=True, exist_ok=True)
            vel_path = mintpy_dir / "velocity.h5"
            vel_path.write_bytes(b"fake-h5")
            fake_h5py, fake_pyproj = _build_fake_modules({str(vel_path.resolve()): _HugeVelFile()})
            with (
                mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}),
                mock.patch.object(
                    WORKER,
                    "lalo_to_row_col",
                    side_effect=lambda lat, lon, _attrs: (0, 0, 0.0, 0.0) if lon < -99.0 else (2999, 2999, 0.0, 0.0),
                ),
            ):
                res_diag = WORKER.mode_query_profile(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "start_lat": 19.6,
                        "start_lon": -99.5,
                        "end_lat": 16.6,
                        "end_lon": -96.5,
                        "n_samples": 2,
                        "swath_width_m": 0.0,
                    }
                )
        self.assertTrue(res_diag["ok"])
        self.assertTrue(huge_ds.slices)
        self.assertTrue(all(h == 1 and w == 1 for h, w in huge_ds.slices))

        # 4. Path scrubbing removes Unix and Windows host paths.
        scrubbed = WORKER._scrub_host_paths(
            "bad /Users/alice/work/file.h5 and /home/bob/data.h5 and C:\\Users\\bob\\a.h5"
        )
        self.assertNotIn("/Users/", scrubbed)
        self.assertNotIn("/home/", scrubbed)
        self.assertNotIn("C:\\Users\\", scrubbed)

    def test_hdf5_virtual_dataset_rejected_and_single_handle_profile_read(self) -> None:
        vds_file = _FakeH5File(
            {"velocity": np.zeros((2, 2), dtype=np.float32)},
            virtual_datasets={"velocity"},
        )
        with self.assertRaises(WORKER.WorkerError) as ctx:
            WORKER._assert_no_hdf5_external_storage(vds_file, "velocity")
        self.assertEqual(ctx.exception.code, "HDF5_EXTERNAL_STORAGE_BLOCKED")

        # Verify mode_query_profile validates and reads companion files on the exact same open handle.
        open_counts: dict[str, int] = {}
        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir, files_map = self._create_synthetic_mintpy(Path(tmp), include_base=False)
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            orig_open = fake_h5py.File

            def _counting_open(path, mode="r"):
                name = Path(path).name
                open_counts[name] = open_counts.get(name, 0) + 1
                return orig_open(path, mode=mode)

            fake_h5py.File = _counting_open
            with mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}):
                res = WORKER.mode_query_profile(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "start_lat": 19.575,
                        "start_lon": -99.495,
                        "end_lat": 19.575,
                        "end_lon": -99.445,
                        "n_samples": 2,
                        "swath_width_m": 0.0,
                    }
                )
        self.assertTrue(res["ok"])
        self.assertEqual(open_counts.get("maskTempCoh.h5"), 1)
        self.assertEqual(open_counts.get("temporalCoherence.h5"), 1)
        self.assertEqual(open_counts.get("geometryGeo.h5"), 1)

    def test_concurrent_layer_profile_budget_and_ultrawide_column_subchunking(self) -> None:
        # 1. Ultra-wide single-row dataset (3,000,000 cols => 24 MiB > 16 MiB) sub-chunks columns.
        seen_col_widths: list[int] = []

        class _UltraWideDs:
            shape = (1, 3_000_000)

            def __getitem__(self, key):
                r_sl, c_sl = key
                h = r_sl.stop - r_sl.start
                w = c_sl.stop - c_sl.start
                seen_col_widths.append(w)
                return np.full((h, w), 1.5, dtype=np.float32)

        stats = WORKER._chunked_streaming_stats(_UltraWideDs(), None, scale=1.0, chunk_rows=256)
        self.assertEqual(stats["valid_pixels"], 3_000_000)
        self.assertGreater(len(seen_col_widths), 1)
        self.assertTrue(all(w * 8 <= 16 * 1024 * 1024 for w in seen_col_widths))

        # 2. Multi-layer profile whose single-layer size (1000x1000*8=8 MiB) fits 32 MiB,
        #    but 2 float layers + mask + 2x headroom = 34 MiB > 32 MiB -> falls back to local reads!
        vel_slices: list[tuple[int, int]] = []

        class _MultiBudgetDs:
            shape = (1000, 1000)

            def __init__(self, track: bool = False):
                self._track = track

            def __getitem__(self, key):
                if len(key) == 3:
                    _, r_sl, c_sl = key
                else:
                    r_sl, c_sl = key
                h = r_sl.stop - r_sl.start
                w = c_sl.stop - c_sl.start
                if self._track:
                    vel_slices.append((h, w))
                return np.full((h, w), -0.01, dtype=np.float32)

        class _MultiBudgetFile:
            def __init__(self, datasets: dict, attrs: dict):
                self._datasets = datasets
                self.attrs = attrs

            def __enter__(self):
                return self

            def __exit__(self, *args):
                return False

            def __contains__(self, key):
                return key in self._datasets

            def __getitem__(self, key):
                return self._datasets[key]

            def get(self, key, getlink=False):
                return None

            def keys(self):
                return list(self._datasets.keys())

        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir = Path(tmp) / "mintpy"
            mintpy_dir.mkdir(parents=True, exist_ok=True)
            vel_path = mintpy_dir / "velocity.h5"
            tcoh_path = mintpy_dir / "temporalCoherence.h5"
            msk_path = mintpy_dir / "maskTempCoh.h5"
            for p in (vel_path, tcoh_path, msk_path):
                p.write_bytes(b"fake-h5")
            attrs = {
                "EPSG": "4326",
                "X_FIRST": "-99.5",
                "Y_FIRST": "19.6",
                "X_STEP": "0.001",
                "Y_STEP": "-0.001",
                "WAVELENGTH": "0.05546576",
                "ORBIT_DIRECTION": "DESCENDING",
                "LOS_SIGN": "positive_toward_satellite",
            }
            files_map = {
                str(vel_path.resolve()): _MultiBudgetFile({"velocity": _MultiBudgetDs(track=True)}, attrs),
                str(tcoh_path.resolve()): _MultiBudgetFile({"temporalCoherence": _MultiBudgetDs()}, attrs),
                str(msk_path.resolve()): _MultiBudgetFile({"mask": _MultiBudgetDs()}, attrs),
            }
            fake_h5py, fake_pyproj = _build_fake_modules(files_map)
            with (
                mock.patch.dict(sys.modules, {"h5py": fake_h5py, "pyproj": fake_pyproj}),
                mock.patch.object(
                    WORKER,
                    "lalo_to_row_col",
                    side_effect=lambda lat, lon, _attrs: (0, 0, 0.0, 0.0) if lon < -99.0 else (999, 999, 0.0, 0.0),
                ),
            ):
                res_multi = WORKER.mode_query_profile(
                    {
                        "mintpy_dir": str(mintpy_dir),
                        "start_lat": 19.6,
                        "start_lon": -99.5,
                        "end_lat": 18.6,
                        "end_lon": -98.5,
                        "n_samples": 2,
                        "swath_width_m": 0.0,
                    }
                )
        self.assertTrue(res_multi["ok"])
        self.assertTrue(vel_slices)
        self.assertTrue(all(h == 1 and w == 1 for h, w in vel_slices))

    def test_softlink_through_intermediate_external_link_group_and_cycles_blocked(self) -> None:
        # SoftLink "timeseries" -> "/outside/timeseries" where intermediate "/outside" is an ExternalLink.
        sneaky_file = _FakeH5File(
            {"timeseries": np.zeros((2, 2, 2), dtype=np.float32)},
            links={
                "timeseries": SoftLink("/outside/timeseries"),
                "outside": ExternalLink("secret.h5", "grp"),
            },
        )
        with self.assertRaises(WORKER.WorkerError) as ctx_ext:
            WORKER._assert_no_hdf5_external_storage(sneaky_file, "timeseries")
        self.assertEqual(ctx_ext.exception.code, "HDF5_EXTERNAL_STORAGE_BLOCKED")

        # Relative SoftLink cycle "a" -> "b" -> "a" must terminate and fail closed.
        cyclic_file = _FakeH5File(
            {},
            links={
                "a": SoftLink("b"),
                "b": SoftLink("a"),
            },
        )
        with self.assertRaises(WORKER.WorkerError) as ctx_cyc:
            WORKER._assert_no_hdf5_external_storage(cyclic_file, "a")
        self.assertEqual(ctx_cyc.exception.code, "HDF5_EXTERNAL_STORAGE_BLOCKED")

    def test_companion_matches_primary_normalizes_equivalent_crs_metadata(self) -> None:
        base_grid = {
            "name": "velocity.h5",
            "n_rows": 10,
            "n_cols": 12,
            "crs_epsg": 32614,
            "crs_utm_zone": "14N",
            "x_first": 500000.0,
            "y_first": 2160000.0,
            "x_step": 40.0,
            "y_step": -40.0,
        }
        same_epsg_no_utm = {**base_grid, "name": "mask.h5", "crs_utm_zone": None}
        utm_only_equiv = {**base_grid, "name": "tcoh.h5", "crs_epsg": None, "crs_utm_zone": "14N"}
        diff_epsg = {**base_grid, "name": "bad.h5", "crs_epsg": 32615, "crs_utm_zone": None}
        south_hemi = {**base_grid, "name": "south.h5", "crs_epsg": None, "crs_utm_zone": "14S"}

        self.assertTrue(WORKER._companion_matches_primary(base_grid, same_epsg_no_utm))
        self.assertTrue(WORKER._companion_matches_primary(base_grid, utm_only_equiv))
        self.assertFalse(WORKER._companion_matches_primary(base_grid, diff_epsg))
        self.assertFalse(WORKER._companion_matches_primary(base_grid, south_hemi))
        self.assertEqual(WORKER._normalize_crs_signature(None, "14S"), ("EPSG", 32714))
        self.assertEqual(WORKER._normalize_crs_signature(None, "14X"), ("UTM", "14X"))


if __name__ == "__main__":
    unittest.main()
