#!/usr/bin/env python3
"""Deterministic synthetic NASA NISAR L2 GUNW HDF5 accuracy, geometry & safety tests."""

from __future__ import annotations

import importlib.util
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import h5py
import numpy as np
from osgeo import gdal, osr

gdal.UseExceptions()


def _load_worker_module():
    worker_path = Path(__file__).resolve().parent.parent / "src" / "insar_mintpy_worker.py"
    spec = importlib.util.spec_from_file_location("insar_mintpy_worker", worker_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules["insar_mintpy_worker"] = mod
    spec.loader.exec_module(mod)
    return mod


WORKER = _load_worker_module()


def _write_synthetic_nisar_gunw(
    path: Path,
    *,
    sar_group: str = "LSAR",
    epsg: int = 32649,
    frequency: str = "A",
    extra_frequencies: tuple[str, ...] = (),
    polarizations: tuple[str, ...] = ("HH",),
    iono_pols: tuple[str, ...] | None = None,
    ascending_y: bool = False,
    orbit_direction: str = "Descending",
    track_number: int = 163,
    include_ionosphere: bool = True,
    date1: str | None = "2026-01-01T12:00:00",
    date1_end: str | None = "2026-01-01T12:00:30",
    date2: str | None = "2026-01-13T12:00:00",
    bperp_m: float = 120.0,
    x_origin: float = 500_000.0,
    y_origin: float = 3_300_000.0,
    nx: int = 64,
    ny: int = 64,
    dx: float = 80.0,
    dy: float = 80.0,
    defo_slope_x: float = 0.05,
    defo_slope_y: float = -0.03,
    iono_slope_x: float = 0.12,
    iono_slope_y: float = 0.08,
    center_freq_hz: float | None = None,
    radar_grid_mode: str = "standard_3d",
    alooks: int = 4,
    rlooks: int = 2,
    inc_deg_at_zero: float = 41.5,
    inc_deg_at_neg500: float = 33.0,
    phase_offset: float = 1.5,
) -> dict[str, np.ndarray]:
    """Writes a compact synthetic NISAR L2 GUNW HDF5 file."""
    x_coords = x_origin + np.arange(nx, dtype=np.float64) * dx
    if ascending_y:
        y_coords = y_origin + np.arange(ny, dtype=np.float64) * dy
    else:
        y_coords = y_origin + (ny - 1 - np.arange(ny, dtype=np.float64)) * dy

    xx, yy = np.meshgrid(
        (x_coords - x_coords.mean()) / 1000.0,
        (y_coords - y_coords.mean()) / 1000.0,
    )
    true_defo = (defo_slope_x * xx + defo_slope_y * yy + phase_offset).astype(np.float32)
    iono_full = (iono_slope_x * xx - iono_slope_y * yy + 0.4).astype(np.float32)

    iono_x = np.linspace(x_coords[0], x_coords[-1], min(16, max(2, nx)), dtype=np.float64)
    iono_y = np.linspace(y_coords[0], y_coords[-1], min(16, max(2, ny)), dtype=np.float64)
    ixx, iyy = np.meshgrid(
        (iono_x - x_coords.mean()) / 1000.0,
        (iono_y - y_coords.mean()) / 1000.0,
    )
    iono_coarse = (iono_slope_x * ixx - iono_slope_y * iyy + 0.4).astype(np.float32)

    unw_obs = (true_defo + iono_full).astype(np.float32)
    corr = np.full((ny, nx), 0.85, dtype=np.float32)
    conncomp = np.ones((ny, nx), dtype=np.float32)

    fill_val = np.float32(-9999.0)
    nan_mask = np.zeros((ny, nx), dtype=bool)
    fill_mask = np.zeros((ny, nx), dtype=bool)
    if ny >= 24 and nx >= 35:
        nan_mask[2:5, 3:7] = True
        fill_mask[20:23, 30:34] = True
    invalid_mask = nan_mask | fill_mask

    unw_obs[nan_mask] = np.nan
    unw_obs[fill_mask] = fill_val
    corr[invalid_mask] = np.nan
    conncomp[invalid_mask] = 0.0

    cf = center_freq_hz if center_freq_hz is not None else (
        1.2575e9 if sar_group == "LSAR" else 3.2e9
    )
    effective_iono_pols = (
        {p.upper() for p in iono_pols}
        if iono_pols is not None
        else ({p.upper() for p in polarizations} if include_ionosphere else set())
    )

    with h5py.File(path, "w") as h5:
        id_grp = h5.create_group(f"science/{sar_group}/identification")
        if date1 is not None:
            id_grp.create_dataset("referenceZeroDopplerStartTime", data=np.bytes_(date1))
        if date1_end is not None:
            id_grp.create_dataset("referenceZeroDopplerEndTime", data=np.bytes_(date1_end))
        if date2 is not None:
            id_grp.create_dataset("secondaryZeroDopplerStartTime", data=np.bytes_(date2))
        id_grp.create_dataset("orbitPassDirection", data=np.bytes_(orbit_direction))
        id_grp.create_dataset("trackNumber", data=np.int32(track_number))

        grids = h5.create_group(f"science/{sar_group}/GUNW/grids")
        for fcode in (frequency, *extra_frequencies):
            fgrp = grids.require_group(f"frequency{fcode}")
            if "centerFrequency" not in fgrp:
                fgrp.create_dataset("centerFrequency", data=np.float64(cf))
            unw_root = fgrp.require_group("unwrappedInterferogram")
            if "projection" not in unw_root:
                unw_root.create_dataset("projection", data=np.int32(epsg))
            for pol in polarizations:
                pgrp = unw_root.create_group(pol)
                pgrp.create_dataset("xCoordinates", data=x_coords)
                pgrp.create_dataset("yCoordinates", data=y_coords)
                pgrp.create_dataset("projection", data=np.int32(epsg))
                ds_unw = pgrp.create_dataset("unwrappedPhase", data=unw_obs)
                ds_unw.attrs["_FillValue"] = fill_val
                ds_cor = pgrp.create_dataset("coherenceMagnitude", data=corr)
                ds_cor.attrs["_FillValue"] = np.float32(np.nan)
                pgrp.create_dataset("connectedComponents", data=conncomp)
                if pol.upper() in effective_iono_pols:
                    pgrp.create_dataset("ionosphereXCoordinates", data=iono_x)
                    pgrp.create_dataset("ionosphereYCoordinates", data=iono_y)
                    pgrp.create_dataset("ionospherePhaseScreen", data=iono_coarse)

            params_grp = h5.require_group(
                f"science/{sar_group}/GUNW/metadata/processingInformation/"
                f"parameters/unwrappedInterferogram/frequency{fcode}"
            )
            if "numberOfAzimuthLooks" not in params_grp:
                params_grp.create_dataset("numberOfAzimuthLooks", data=np.int32(alooks))
                params_grp.create_dataset("numberOfRangeLooks", data=np.int32(rlooks))

        rg = h5.create_group(f"science/{sar_group}/GUNW/metadata/radarGrid")
        rg_x = np.linspace(x_coords[0], x_coords[-1], 8, dtype=np.float64)
        rg_y = np.linspace(y_coords[0], y_coords[-1], 8, dtype=np.float64)
        rg.create_dataset("xCoordinates", data=rg_x)
        rg.create_dataset("yCoordinates", data=rg_y)
        if radar_grid_mode == "standard_3d":
            # Official NASA NISAR L2 GUNW layout: 1-D height axis + 3-D cubes (N_h, N_y, N_x)
            h_axis = np.array([-500.0, 0.0, 500.0, 1000.0], dtype=np.float32)
            rg.create_dataset("heightAboveEllipsoid", data=h_axis)
            inc_cube = np.zeros((4, 8, 8), dtype=np.float32)
            inc_cube[0] = inc_deg_at_neg500
            inc_cube[1] = inc_deg_at_zero
            inc_cube[2] = inc_deg_at_zero + 4.0
            inc_cube[3] = inc_deg_at_zero + 8.0
            rg.create_dataset("incidenceAngle", data=inc_cube)
            rg.create_dataset("losUnitVectorX", data=np.full((4, 8, 8), -0.60, dtype=np.float32))
            rg.create_dataset("losUnitVectorY", data=np.full((4, 8, 8), -0.15, dtype=np.float32))
        else:
            rg.create_dataset("heightAboveEllipsoid", data=np.full((8, 8), 512.0, dtype=np.float32))
            rg.create_dataset("losUnitVectorX", data=np.full((8, 8), -0.60, dtype=np.float32))
            rg.create_dataset("losUnitVectorY", data=np.full((8, 8), -0.15, dtype=np.float32))
            rg.create_dataset("losUnitVectorZ", data=np.full((8, 8), 0.7858, dtype=np.float32))
        rg.create_dataset("perpendicularBaseline", data=np.full((8, 8), bperp_m, dtype=np.float32))

    exp_defo = true_defo[::-1, :] if ascending_y else true_defo
    exp_invalid = invalid_mask[::-1, :] if ascending_y else invalid_mask
    return {"true_defo": exp_defo, "invalid_mask": exp_invalid}


def _read_tif_with_meta(path: Path) -> tuple[np.ndarray, list[float], int | None]:
    ds = gdal.Open(str(path), gdal.GA_ReadOnly)
    assert ds is not None, f"failed to open {path}"
    try:
        arr = ds.GetRasterBand(1).ReadAsArray().astype(np.float32)
        gt = [float(v) for v in ds.GetGeoTransform()]
        wkt = ds.GetProjection()
        srs = osr.SpatialReference()
        epsg = None
        if wkt:
            srs.ImportFromWkt(wkt)
            srs.AutoIdentifyEPSG()
            code = srs.GetAuthorityCode(None)
            if code:
                epsg = int(code)
        return arr, gt, epsg
    finally:
        ds = None


def _write_simple_dem_tif(path: Path, x_origin: float, y_origin: float, dx: float, dy: float, nx: int, ny: int, val: float) -> None:
    drv = gdal.GetDriverByName("GTiff")
    ds = drv.Create(str(path), nx, ny, 1, gdal.GDT_Float32)
    ds.SetGeoTransform([x_origin - 0.5 * dx, dx, 0.0, y_origin + (ny - 0.5) * dy, 0.0, -dy])
    srs = osr.SpatialReference()
    srs.ImportFromEPSG(32649)
    ds.SetProjection(srs.ExportToWkt())
    ds.GetRasterBand(1).WriteArray(np.full((ny, nx), val, dtype=np.float32))
    ds.FlushCache()
    ds = None


class TestNisarGunwAdapter(unittest.TestCase):
    def test_standard_3d_radar_grid_zero_slice_and_mintpy_contract(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "in"
            in_dir.mkdir()
            adapted_dir = root / "nisar_gunw_adapted"

            # Same orbit direction (Descending) & track (163), one North-Up & one South-Up Y axis.
            p1 = in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20260101T120000_20260113T120000_001_SUBSET.h5"
            p2 = in_dir / "NISAR_L2_PR_GUNW_038_163_D_073_038_2005_SH_A_20260113T120000_20260125T120000_001_SUBSET.h5"
            exp1 = _write_synthetic_nisar_gunw(p1, ascending_y=False, defo_slope_x=0.05, iono_slope_x=0.14)
            exp2 = _write_synthetic_nisar_gunw(
                p2,
                ascending_y=True,
                defo_slope_x=-0.04,
                iono_slope_x=0.18,
                date1="2026-01-13T12:00:00",
                date2="2026-01-25T12:00:00",
                bperp_m=-85.0,
            )

            res = WORKER.mode_adapt_nisar_gunw({
                "input_dir": str(in_dir),
                "adapted_dir": str(adapted_dir),
                "frequency": "A",
                "apply_ionosphere_correction": True,
                "raw_input_signature": "test-sig-v2",
            })
            self.assertTrue(res["ok"])
            self.assertEqual(res["band"], "L")
            self.assertEqual(res["sar_group"], "LSAR")
            self.assertEqual(res["polarization"], "HH")
            self.assertEqual(res["pair_count"], 2)
            self.assertEqual(res["ionosphere_applied_count"], 2)
            self.assertEqual(res["ionosphere_missing_count"], 0)
            self.assertFalse(res["dem_available"])
            self.assertEqual(res["raw_input_signature"], "test-sig-v2")
            self.assertTrue(any("NISAR_GUNW_DEM_MISSING" in w for w in res["warnings"]))
            self.assertAlmostEqual(res["wavelength_m"], 299_792_458.0 / 1.2575e9, places=7)
            self.assertGreater(len(res["output_files"]), 0)

            for p, exp in ((p1, exp1), (p2, exp2)):
                stem = p.stem
                pdir = adapted_dir / stem
                unw, gt, epsg = _read_tif_with_meta(pdir / f"{stem}_unw_phase.tif")
                self.assertEqual(epsg, 32649)
                self.assertLess(gt[5], 0.0)
                self.assertTrue(np.all(np.isnan(unw[exp["invalid_mask"]])))
                valid = ~exp["invalid_mask"]
                max_err = float(np.max(np.abs(unw[valid] - exp["true_defo"][valid])))
                self.assertLess(max_err, 1e-4)

                # Must slice at 0 m (41.5 deg), NOT index 0 (-500 m, 33.0 deg)!
                inc, igt, iepsg = _read_tif_with_meta(pdir / f"{stem}_lv_theta.tif")
                self.assertEqual(iepsg, 32649)
                self.assertLess(igt[5], 0.0)
                self.assertAlmostEqual(float(np.nanmedian(inc)), 41.5, places=3)

                az, _, _ = _read_tif_with_meta(pdir / f"{stem}_lv_phi.tif")
                self.assertTrue(np.all(np.isfinite(az)))

            # Verify MintPy HDF5 input builder writes full downstream metadata contract
            mintpy_dir = root / "mintpy"
            load_res = WORKER.build_mintpy_inputs_from_nisar_adapted(mintpy_dir, adapted_dir)
            self.assertEqual(load_res["pair_count"], 2)
            self.assertEqual(load_res["epoch_count"], 3)
            with h5py.File(mintpy_dir / "inputs" / "ifgramStack.h5", "r") as f:
                self.assertEqual(f.attrs["FILE_TYPE"], "ifgramStack")
                self.assertEqual(f.attrs["PLATFORM"], "NISAR")
                self.assertEqual(f.attrs["PROCESSOR"], "nisar")
                self.assertEqual(f.attrs["EPSG"], "32649")
                self.assertEqual(f.attrs["UTM_ZONE"], "49N")
                self.assertEqual(f.attrs["X_UNIT"], "meters")
                self.assertEqual(f.attrs["Y_UNIT"], "meters")
                self.assertEqual(f.attrs["ALOOKS"], "4")
                self.assertEqual(f.attrs["RLOOKS"], "2")
                self.assertAlmostEqual(float(f.attrs["NCORRLOOKS"]), 8.0, places=4)
                self.assertAlmostEqual(float(f.attrs["CENTER_LINE_UTC"]), 43215.0, places=1)
                self.assertAlmostEqual(float(f.attrs["HEIGHT"]), 747000.0, places=1)
                self.assertAlmostEqual(float(f.attrs["EARTH_RADIUS"]), 6371000.0, places=1)
                meta = {k: (v.decode() if isinstance(v, (bytes, bytearray)) else str(v)) for k, v in f.attrs.items()}

            # Real MintPy compatibility check when MintPy is installed
            try:
                from mintpy.objects.coord import coordinate
                from mintpy.objects import ifgramStack
                from mintpy.ifgram_inversion import calc_weight_sqrt

                coord = coordinate(meta)
                lat, lon = coord.yx2lalo(32, 32)
                y2, x2 = coord.lalo2yx(lat, lon)
                self.assertLessEqual(abs(y2 - 32), 1)
                self.assertLessEqual(abs(x2 - 32), 1)

                stack_obj = ifgramStack(str(mintpy_dir / "inputs" / "ifgramStack.h5"))
                stack_obj.open(print_msg=False)
                w = calc_weight_sqrt(stack_obj, box=(0, 0, 16, 16), weight_func="var")
                self.assertEqual(w.shape[0], 2)
                self.assertTrue(np.all(np.isfinite(w)))
            except ImportError:
                pass

    def test_3d_radar_grid_interpolates_with_external_dem(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "in"
            in_dir.mkdir()
            adapted_dir = root / "adapted"
            dem_path = root / "ext_dem.tif"
            p1 = in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20260101T120000_20260113T120000_001_SUBSET.h5"
            _write_synthetic_nisar_gunw(p1, inc_deg_at_zero=40.0, inc_deg_at_neg500=30.0)
            # Elevation 250 m is halfway between 0 m (40.0 deg) and 500 m (44.0 deg) -> 42.0 deg
            _write_simple_dem_tif(dem_path, 500_000.0, 3_300_000.0, 80.0, 80.0, 64, 64, 250.0)
            res = WORKER.mode_adapt_nisar_gunw({
                "input_dir": str(in_dir),
                "adapted_dir": str(adapted_dir),
                "dem_path": str(dem_path),
            })
            self.assertTrue(res["dem_available"])
            inc, _, _ = _read_tif_with_meta(adapted_dir / p1.stem / f"{p1.stem}_lv_theta.tif")
            self.assertAlmostEqual(float(np.nanmedian(inc)), 42.0, places=2)

    def test_multi_extent_alignment_and_disjoint_rejection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "offset"
            in_dir.mkdir()
            adapted_dir = root / "adapted"

            # Pair 2 shifted east by 2 pixels (160 m) on identical 80 m grid.
            p1 = in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5"
            p2 = in_dir / "NISAR_L2_PR_GUNW_038_163_D_073_20260113_20260125_001.h5"
            _write_synthetic_nisar_gunw(
                p1, x_origin=500_000.0, y_origin=3_300_000.0, nx=16, ny=16,
                defo_slope_x=1.0, defo_slope_y=0.0, iono_slope_x=0.0, iono_slope_y=0.0, phase_offset=0.0,
            )
            _write_synthetic_nisar_gunw(
                p2, x_origin=500_160.0, y_origin=3_300_000.0, nx=16, ny=16,
                defo_slope_x=1.0, defo_slope_y=0.0, iono_slope_x=0.0, iono_slope_y=0.0, phase_offset=0.0,
                date1="2026-01-13T12:00:00", date2="2026-01-25T12:00:00",
            )
            probe = WORKER.probe_nisar_gunw_stack(sorted(in_dir.glob("*.h5")))
            self.assertTrue(probe["has_common_overlap"])
            self.assertTrue(probe["needs_clip_align"])
            self.assertEqual(probe["common_dims"], [14, 16])

            res = WORKER.mode_adapt_nisar_gunw({
                "input_dir": str(in_dir),
                "adapted_dir": str(adapted_dir),
            })
            self.assertEqual(res["common_dims"], [14, 16])
            a1, gt1, _ = _read_tif_with_meta(adapted_dir / p1.stem / f"{p1.stem}_unw_phase.tif")
            a2, gt2, _ = _read_tif_with_meta(adapted_dir / p2.stem / f"{p2.stem}_unw_phase.tif")
            self.assertEqual(a1.shape, (16, 14))
            self.assertEqual(a2.shape, (16, 14))
            self.assertEqual(gt1, gt2)
            # At same geographic pixel, p1's x_mean is 160m west of p2's x_mean => diff is constant +0.16 rad.
            diff = a1 - a2
            self.assertLess(float(np.nanmax(np.abs(diff - 0.16))), 1e-3)

        # Disjoint same-UTM pairs fail closed with INSAR_NO_COMMON_OVERLAP
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "disjoint"
            in_dir.mkdir()
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5", x_origin=500_000.0, nx=8, ny=8)
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_038_163_D_073_20260113_20260125_001.h5", x_origin=520_000.0, nx=8, ny=8)
            probe = WORKER.probe_nisar_gunw_stack(sorted(in_dir.glob("*.h5")))
            self.assertFalse(probe["has_common_overlap"])
            with self.assertRaises(WORKER.WorkerError) as ctx:
                WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(root / "out")})
            self.assertEqual(ctx.exception.code, "INSAR_NO_COMMON_OVERLAP")

    def test_per_pol_ionosphere_probing_and_lowercase_groups(self) -> None:
        # Case A: VV (has iono) + VH (no iono) with AUTO -> selects VV, zero false warning.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "vv_vh"
            in_dir.mkdir()
            _write_synthetic_nisar_gunw(
                in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5",
                polarizations=("vh", "vv"),
                iono_pols=("VV",),
            )
            res = WORKER.mode_adapt_nisar_gunw({
                "input_dir": str(in_dir),
                "adapted_dir": str(root / "out_a"),
                "polarization": "AUTO",
                "apply_ionosphere_correction": True,
            })
            self.assertEqual(res["polarization"], "VV")
            self.assertEqual(res["ionosphere_applied_count"], 1)
            self.assertEqual(res["ionosphere_missing_count"], 0)
            self.assertFalse(any("NISAR_GUNW_IONOSPHERE_MISSING" in w for w in res["warnings"]))

        # Case B: HH (has iono) + HV (no iono) with explicit HV -> emits explicit missing warning.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "hh_hv"
            in_dir.mkdir()
            _write_synthetic_nisar_gunw(
                in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5",
                polarizations=("HH", "HV"),
                iono_pols=("HH",),
            )
            res = WORKER.mode_adapt_nisar_gunw({
                "input_dir": str(in_dir),
                "adapted_dir": str(root / "out_b"),
                "polarization": "HV",
                "apply_ionosphere_correction": True,
            })
            self.assertEqual(res["polarization"], "HV")
            self.assertEqual(res["ionosphere_applied_count"], 0)
            self.assertEqual(res["ionosphere_missing_count"], 1)
            self.assertTrue(any("NISAR_GUNW_IONOSPHERE_MISSING" in w for w in res["warnings"]))

    def test_preflight_failures_and_fail_closed_dates(self) -> None:
        cases = [
            ("NISAR_GUNW_MIXED_UTM", {"epsg": 32649}, {"epsg": 32650}),
            ("NISAR_GUNW_MIXED_BAND", {"sar_group": "LSAR"}, {"sar_group": "SSAR"}),
            ("NISAR_GUNW_MISSING_COMMON_POL", {"polarizations": ("HH",)}, {"polarizations": ("VV",)}),
            ("NISAR_GUNW_MIXED_ORBIT_DIRECTION", {"orbit_direction": "Ascending"}, {"orbit_direction": "Descending"}),
            ("NISAR_GUNW_MIXED_TRACK", {"track_number": 163}, {"track_number": 164}),
        ]
        for expected_code, kw1, kw2 in cases:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                in_dir = root / "in"
                in_dir.mkdir()
                out_dir = root / "out"
                _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_001_163_D_001_20260101_20260113_001.h5", **kw1)
                second_name = (
                    "NISAR_S2_PR_GUNW_002_163_D_001_20260113_20260125_001.h5"
                    if kw2.get("sar_group") == "SSAR"
                    else "NISAR_L2_PR_GUNW_002_163_D_001_20260113_20260125_001.h5"
                )
                _write_synthetic_nisar_gunw(in_dir / second_name, **kw2)
                with self.assertRaises(WORKER.WorkerError) as ctx:
                    WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(out_dir)})
                self.assertEqual(ctx.exception.code, expected_code)
                self.assertFalse(out_dir.exists())

        # Missing dates must fail closed (never fabricate 20260101 / 20260113)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "bad_dates"
            in_dir.mkdir()
            _write_synthetic_nisar_gunw(
                in_dir / "NISAR_L2_PR_GUNW_DATELESS.h5",
                date1=None,
                date1_end=None,
                date2=None,
            )
            with self.assertRaises(WORKER.WorkerError) as ctx:
                WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(root / "out")})
            self.assertEqual(ctx.exception.code, "NISAR_GUNW_INVALID_PAIR_DATES")

    def test_singleton_resampling_bounds_and_atomic_rollbacks(self) -> None:
        # Singleton 1x1 grid must NOT extrapolate far outside coordinate domain
        out = WORKER._bilinear_resample_masked(
            np.array([[7.0]], dtype=np.float32),
            np.array([10.0]),
            np.array([20.0]),
            np.array([10.0, 1000.0]),
            np.array([20.0, 2000.0]),
        )
        self.assertAlmostEqual(float(out[0, 0]), 7.0, places=5)
        self.assertTrue(np.isnan(out[0, 1]))
        self.assertTrue(np.isnan(out[1, 0]))
        self.assertTrue(np.isnan(out[1, 1]))

        # Atomic directory promotion rollback when second os.replace fails
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "in"
            in_dir.mkdir()
            adapted_dir = root / "nisar_gunw_adapted"
            adapted_dir.mkdir()
            sentinel = adapted_dir / "sentinel.txt"
            sentinel.write_text("keep-me", encoding="utf-8")
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5")

            real_replace = os.replace
            calls = {"n": 0}

            def flaky_replace(src, dst):
                calls["n"] += 1
                if calls["n"] == 2:
                    raise OSError("simulated promotion failure")
                return real_replace(src, dst)

            with mock.patch.object(os, "replace", side_effect=flaky_replace):
                with self.assertRaises(OSError):
                    WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(adapted_dir)})
            self.assertTrue(sentinel.is_file())
            self.assertEqual(sentinel.read_text(encoding="utf-8"), "keep-me")

        # Atomic HDF5 pair promotion rollback when second os.replace fails
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dst_a = root / "ifgramStack.h5"
            dst_b = root / "geometryGeo.h5"
            tmp_a = root / "ifgramStack.tmp"
            tmp_b = root / "geometryGeo.tmp"
            dst_a.write_bytes(b"old-a")
            dst_b.write_bytes(b"old-b")
            tmp_a.write_bytes(b"new-a")
            tmp_b.write_bytes(b"new-b")

            real_replace = os.replace
            calls = {"n": 0}

            def flaky_pair_replace(src, dst):
                calls["n"] += 1
                if calls["n"] == 4:
                    raise OSError("simulated second file promote failure")
                return real_replace(src, dst)

            with mock.patch.object(os, "replace", side_effect=flaky_pair_replace):
                with self.assertRaises(OSError):
                    WORKER._promote_file_pair_atomically(tmp_a, dst_a, tmp_b, dst_b)
            self.assertEqual(dst_a.read_bytes(), b"old-a")
            self.assertEqual(dst_b.read_bytes(), b"old-b")
            self.assertFalse(tmp_a.exists())
            self.assertFalse(tmp_b.exists())

    def test_unsupported_polar_crs_fails_closed(self) -> None:
        for epsg in (3413, 3031):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                in_dir = root / "polar"
                in_dir.mkdir()
                out_dir = root / "out"
                _write_synthetic_nisar_gunw(
                    in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5",
                    epsg=epsg,
                )
                with self.assertRaises(WORKER.WorkerError) as ctx:
                    WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(out_dir)})
                self.assertEqual(ctx.exception.code, "NISAR_GUNW_UNSUPPORTED_CRS")
                self.assertFalse(out_dir.exists())

    def test_wgs84_external_dem_warps_with_nodata_preservation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "in"
            in_dir.mkdir()
            adapted_dir = root / "adapted"
            p1 = in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5"
            _write_synthetic_nisar_gunw(
                p1,
                x_origin=500_000.0,
                y_origin=3_300_000.0,
                nx=32,
                ny=32,
                dx=80.0,
                dy=80.0,
                epsg=32649,
                inc_deg_at_zero=40.0,
                inc_deg_at_neg500=30.0,
            )
            # Compute WGS84 bbox covering the EPSG:32649 test patch.
            src_srs = osr.SpatialReference()
            src_srs.ImportFromEPSG(32649)
            src_srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
            dst_srs = osr.SpatialReference()
            dst_srs.ImportFromEPSG(4326)
            dst_srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
            ct = osr.CoordinateTransformation(src_srs, dst_srs)
            ll = ct.TransformPoint(499_000.0, 3_299_000.0)
            ur = ct.TransformPoint(503_500.0, 3_303_500.0)
            lon_min, lat_min = min(ll[0], ur[0]), min(ll[1], ur[1])
            lon_max, lat_max = max(ll[0], ur[0]), max(ll[1], ur[1])

            dem_w, dem_h = 64, 64
            dem_arr = np.full((dem_h, dem_w), 250.0, dtype=np.int16)
            # Inject -32768 NoData strip on the left half
            dem_arr[:, : dem_w // 4] = -32768
            dem_path = root / "wgs84_dem.tif"
            drv = gdal.GetDriverByName("GTiff")
            ds = drv.Create(str(dem_path), dem_w, dem_h, 1, gdal.GDT_Int16)
            dx_deg = (lon_max - lon_min) / dem_w
            dy_deg = (lat_max - lat_min) / dem_h
            ds.SetGeoTransform([lon_min, dx_deg, 0.0, lat_max, 0.0, -dy_deg])
            ds.SetProjection(dst_srs.ExportToWkt())
            band = ds.GetRasterBand(1)
            band.SetNoDataValue(-32768)
            band.WriteArray(dem_arr)
            band.FlushCache()
            ds = None

            res = WORKER.mode_adapt_nisar_gunw({
                "input_dir": str(in_dir),
                "adapted_dir": str(adapted_dir),
                "dem_path": str(dem_path),
            })
            self.assertTrue(res["dem_available"])
            dem_out, _, dem_epsg = _read_tif_with_meta(adapted_dir / p1.stem / f"{p1.stem}_dem.tif")
            self.assertEqual(dem_epsg, 32649)
            self.assertTrue(np.any(np.isfinite(dem_out)))
            self.assertTrue(np.any(np.isnan(dem_out)), "NoData DEM pixels must remain NaN")

            inc, _, _ = _read_tif_with_meta(adapted_dir / p1.stem / f"{p1.stem}_lv_theta.tif")
            self.assertTrue(np.any(np.isnan(inc)), "NoData DEM pixels must propagate NaN to incidenceAngle")
            # Valid pixels at 250 m interpolate halfway between 0 m (40 deg) and 500 m (44 deg) -> 42 deg.
            self.assertAlmostEqual(float(np.nanmedian(inc)), 42.0, places=2)

    def test_midnight_crossing_center_line_utc(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "midnight"
            in_dir.mkdir()
            p1 = in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5"
            _write_synthetic_nisar_gunw(
                p1,
                date1="2026-01-01T23:59:50Z",
                date1_end="2026-01-02T00:00:20Z",
                date2="2026-01-13T23:59:50Z",
            )
            probe = WORKER._read_nisar_granule_probe(p1, "A")
            self.assertAlmostEqual(float(probe["center_line_utc"]), 5.0, places=3)

    def test_four_timestamp_filename_fallback_and_same_epoch_rejection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "four_ts"
            in_dir.mkdir()
            official = (
                in_dir
                / "NISAR_L2_PR_GUNW_037_163_D_073_2005_DHDH_A_20261206T120000_20261206T120035_20261218T120000_20261218T120035_D00344_N_F_J_001.h5"
            )
            _write_synthetic_nisar_gunw(
                official,
                date1=None,
                date1_end=None,
                date2=None,
            )
            probe = WORKER._read_nisar_granule_probe(official, "A")
            self.assertEqual((probe["date1"], probe["date2"]), ("20261206", "20261218"))

            same_epoch_name = (
                in_dir
                / "NISAR_L2_PR_GUNW_037_163_D_073_2005_DHDH_A_20261206T120000_20261206T120035_20261206T120000_20261206T120035_D00344_N_F_J_001.h5"
            )
            _write_synthetic_nisar_gunw(
                same_epoch_name,
                date1=None,
                date1_end=None,
                date2=None,
            )
            self.assertIsNone(WORKER._parse_nisar_pair_dates_from_name(same_epoch_name.name))
            bad_probe = WORKER._read_nisar_granule_probe(same_epoch_name, "A")
            self.assertEqual((bad_probe["date1"], bad_probe["date2"]), (None, None))
            with self.assertRaises(WORKER.WorkerError) as ctx:
                WORKER._validate_nisar_stack_probes([bad_probe], "A", None, True)
            self.assertEqual(ctx.exception.code, "NISAR_GUNW_INVALID_PAIR_DATES")

            same_epoch_meta = in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_20261206_20261218_001.h5"
            _write_synthetic_nisar_gunw(
                same_epoch_meta,
                date1="2026-12-06T12:00:00Z",
                date1_end="2026-12-06T12:00:35Z",
                date2="2026-12-06T12:00:35Z",
            )
            meta_bad_probe = WORKER._read_nisar_granule_probe(same_epoch_meta, "A")
            self.assertEqual((meta_bad_probe["date1"], meta_bad_probe["date2"]), (None, None))

    def test_reproject_array_to_grid_pixel_scale_origin_tolerance(self) -> None:
        # North-south linear ramp: row r has value float(r).
        src = np.repeat(np.arange(8, dtype=np.float32)[:, None], 8, axis=1)
        dst_gt = [500_000.0, 80.0, 0.0, 3_300_000.0, 0.0, -80.0]

        # 3.0 m UTM northing shift at y0 = 3_300_000.0 exceeds 1e-3 * 80.0 = 0.08 m:
        # must NOT take the identity shortcut and must bilinearly resample.
        shifted_gt = [500_000.0, 80.0, 0.0, 3_300_003.0, 0.0, -80.0]
        out_shifted = WORKER._reproject_array_to_grid(
            src, shifted_gt, 32649, dst_gt, 8, 8, nearest=False
        )
        self.assertIsNot(out_shifted, src)
        self.assertFalse(
            np.allclose(out_shifted[1:-1, 1:-1], src[1:-1, 1:-1], atol=1e-4),
            "3.0 m origin shift at 80 m pixel spacing must trigger reprojection, not identity fast-path",
        )
        # Moving src origin 3 m north means dst row r samples src at row r + 3/80 = r + 0.0375.
        self.assertAlmostEqual(float(out_shifted[3, 3]), 3.0 + 3.0 / 80.0, places=3)

        # 0.05 m UTM northing shift is within 1e-3 * 80.0 = 0.08 m:
        # MUST take the identity shortcut.
        within_tol_gt = [500_000.0, 80.0, 0.0, 3_300_000.05, 0.0, -80.0]
        out_fast = WORKER._reproject_array_to_grid(
            src, within_tol_gt, 32649, dst_gt, 8, 8, nearest=False
        )
        self.assertIs(out_fast, src)
        self.assertTrue(np.array_equal(out_fast, src))


if __name__ == "__main__":
    unittest.main()
