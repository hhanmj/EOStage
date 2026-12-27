#!/usr/bin/env python3
"""Deterministic synthetic NASA NISAR L2 GUNW HDF5 accuracy & preflight tests."""

from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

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
    ascending_y: bool = False,
    include_ionosphere: bool = True,
    date1: str = "2026-01-01T00:00:00",
    date2: str = "2026-01-13T00:00:00",
    bperp_m: float = 120.0,
    defo_slope_x: float = 0.05,
    defo_slope_y: float = -0.03,
    iono_slope_x: float = 0.12,
    iono_slope_y: float = 0.08,
    center_freq_hz: float | None = None,
) -> dict[str, np.ndarray]:
    """Writes a compact 64x64 synthetic NISAR L2 GUNW HDF5 file."""
    ny, nx = 64, 64
    dx = 80.0
    dy = 80.0
    x_coords = 500_000.0 + np.arange(nx, dtype=np.float64) * dx
    # Canonical descending y (North-Up) vs ascending y (South-Up)
    if ascending_y:
        y_coords = 3_300_000.0 + np.arange(ny, dtype=np.float64) * dy
    else:
        y_coords = 3_300_000.0 + (ny - 1 - np.arange(ny, dtype=np.float64)) * dy

    xx, yy = np.meshgrid(
        (x_coords - x_coords.mean()) / 1000.0,
        (y_coords - y_coords.mean()) / 1000.0,
    )
    true_defo = (defo_slope_x * xx + defo_slope_y * yy + 1.5).astype(np.float32)
    iono_full = (iono_slope_x * xx - iono_slope_y * yy + 0.4).astype(np.float32)

    # Coarser 16x16 ionosphere screen aligned exactly to outer coordinate bounds
    iono_x = np.linspace(x_coords[0], x_coords[-1], 16, dtype=np.float64)
    iono_y = np.linspace(y_coords[0], y_coords[-1], 16, dtype=np.float64)
    ixx, iyy = np.meshgrid(
        (iono_x - x_coords.mean()) / 1000.0,
        (iono_y - y_coords.mean()) / 1000.0,
    )
    iono_coarse = (iono_slope_x * ixx - iono_slope_y * iyy + 0.4).astype(np.float32)

    # NASA NISAR GUNW ATBD: observed unw = defo + ionosphere
    unw_obs = (true_defo + iono_full).astype(np.float32)
    corr = np.full((ny, nx), 0.85, dtype=np.float32)
    conncomp = np.ones((ny, nx), dtype=np.float32)

    # Inject explicit NaN pixels and _FillValue pixels (-9999.0)
    fill_val = np.float32(-9999.0)
    nan_mask = np.zeros((ny, nx), dtype=bool)
    nan_mask[2:5, 3:7] = True
    fill_mask = np.zeros((ny, nx), dtype=bool)
    fill_mask[20:23, 30:34] = True
    invalid_mask = nan_mask | fill_mask

    unw_obs[nan_mask] = np.nan
    unw_obs[fill_mask] = fill_val
    corr[invalid_mask] = np.nan
    conncomp[invalid_mask] = 0.0

    cf = center_freq_hz if center_freq_hz is not None else (
        1.2575e9 if sar_group == "LSAR" else 3.2e9
    )

    with h5py.File(path, "w") as h5:
        id_grp = h5.create_group(f"science/{sar_group}/identification")
        id_grp.create_dataset("referenceZeroDopplerStartTime", data=np.bytes_(date1))
        id_grp.create_dataset("secondaryZeroDopplerStartTime", data=np.bytes_(date2))
        id_grp.create_dataset(
            "orbitPassDirection",
            data=np.bytes_("Ascending" if ascending_y else "Descending"),
        )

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
                if include_ionosphere:
                    pgrp.create_dataset("ionosphereXCoordinates", data=iono_x)
                    pgrp.create_dataset("ionosphereYCoordinates", data=iono_y)
                    pgrp.create_dataset("ionospherePhaseScreen", data=iono_coarse)

        rg = h5.create_group(f"science/{sar_group}/GUNW/metadata/radarGrid")
        rg_x = np.linspace(x_coords[0], x_coords[-1], 8, dtype=np.float64)
        rg_y = np.linspace(y_coords[0], y_coords[-1], 8, dtype=np.float64)
        rg.create_dataset("xCoordinates", data=rg_x)
        rg.create_dataset("yCoordinates", data=rg_y)
        rg.create_dataset("heightAboveEllipsoid", data=np.full((8, 8), 512.0, dtype=np.float32))
        rg.create_dataset("losUnitVectorX", data=np.full((8, 8), -0.60, dtype=np.float32))
        rg.create_dataset("losUnitVectorY", data=np.full((8, 8), -0.15, dtype=np.float32))
        rg.create_dataset("losUnitVectorZ", data=np.full((8, 8), 0.7858, dtype=np.float32))
        rg.create_dataset("perpendicularBaseline", data=np.full((8, 8), bperp_m, dtype=np.float32))

    # Return expected North-Up arrays for exact pixel-wise comparison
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


class TestNisarGunwAdapter(unittest.TestCase):
    def test_lsar_desc_and_asc_ionosphere_subtraction_and_north_up(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "in"
            in_dir.mkdir()
            adapted_dir = root / "nisar_gunw_adapted"

            p1 = in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20260101T000000_20260113T000000_001_SUBSET.h5"
            p2 = in_dir / "NISAR_L2_PR_GUNW_038_163_A_073_038_2005_SH_A_20260113T000000_20260125T000000_001_SUBSET.h5"
            exp1 = _write_synthetic_nisar_gunw(p1, ascending_y=False, defo_slope_x=0.05, iono_slope_x=0.14)
            exp2 = _write_synthetic_nisar_gunw(p2, ascending_y=True, defo_slope_x=-0.04, iono_slope_x=0.18, date1="2026-01-13T00:00:00", date2="2026-01-25T00:00:00", bperp_m=-85.0)

            res = WORKER.mode_adapt_nisar_gunw({
                "input_dir": str(in_dir),
                "adapted_dir": str(adapted_dir),
                "frequency": "A",
                "apply_ionosphere_correction": True,
            })
            self.assertTrue(res["ok"])
            self.assertEqual(res["band"], "L")
            self.assertEqual(res["sar_group"], "LSAR")
            self.assertEqual(res["polarization"], "HH")
            self.assertEqual(res["pair_count"], 2)
            self.assertEqual(res["ionosphere_applied_count"], 2)
            self.assertEqual(res["ionosphere_missing_count"], 0)
            self.assertAlmostEqual(res["wavelength_m"], 299_792_458.0 / 1.2575e9, places=7)

            for p, exp in ((p1, exp1), (p2, exp2)):
                stem = p.stem
                pdir = adapted_dir / stem
                unw, gt, epsg = _read_tif_with_meta(pdir / f"{stem}_unw_phase.tif")
                self.assertEqual(epsg, 32649)
                self.assertLess(gt[5], 0.0, "output GeoTIFF must be strictly North-Up")
                self.assertAlmostEqual(gt[1], 80.0, places=6)
                self.assertAlmostEqual(gt[5], -80.0, places=6)

                # NaN and _FillValue pixels must remain strictly NaN
                self.assertTrue(np.all(np.isnan(unw[exp["invalid_mask"]])))

                # Valid pixels must match true deformation after ionosphere subtraction (< 1e-4 rad)
                valid = ~exp["invalid_mask"]
                max_err = float(np.max(np.abs(unw[valid] - exp["true_defo"][valid])))
                self.assertLess(max_err, 1e-4, f"ionosphere residual too high: {max_err}")

                # Radar geometry layers written as North-Up Float32 GeoTIFFs
                for suf in ("_corr.tif", "_conncomp.tif", "_dem.tif", "_lv_theta.tif", "_lv_phi.tif"):
                    layer, lgt, lepsg = _read_tif_with_meta(pdir / f"{stem}{suf}")
                    self.assertEqual(layer.shape, (64, 64))
                    self.assertLess(lgt[5], 0.0)
                    self.assertEqual(lepsg, 32649)

            # Verify MintPy HDF5 input builder preserves exact L-band wavelength
            mintpy_dir = root / "mintpy"
            load_res = WORKER.build_mintpy_inputs_from_nisar_adapted(mintpy_dir, adapted_dir)
            self.assertEqual(load_res["pair_count"], 2)
            self.assertEqual(load_res["epoch_count"], 3)
            with h5py.File(mintpy_dir / "inputs" / "ifgramStack.h5", "r") as f:
                self.assertEqual(f.attrs["FILE_TYPE"], "ifgramStack")
                self.assertEqual(f.attrs["PLATFORM"], "NISAR")
                self.assertEqual(f.attrs["PROCESSOR"], "nisar")
                self.assertEqual(f.attrs["EPSG"], "32649")
                self.assertAlmostEqual(float(f.attrs["WAVELENGTH"]), 299_792_458.0 / 1.2575e9, places=7)
                self.assertEqual(f["unwrapPhase"].shape, (2, 64, 64))
                self.assertEqual(f["coherence"].shape, (2, 64, 64))
                self.assertEqual(f["connectComponent"].shape, (2, 64, 64))
                self.assertEqual(f["date"].shape, (2, 2))
                self.assertEqual(f["dropIfgram"].shape, (2,))
            with h5py.File(mintpy_dir / "inputs" / "geometryGeo.h5", "r") as g:
                self.assertEqual(g.attrs["FILE_TYPE"], "geometry")
                self.assertEqual(g["height"].shape, (64, 64))
                self.assertEqual(g["incidenceAngle"].shape, (64, 64))
                self.assertEqual(g["azimuthAngle"].shape, (64, 64))

    def test_ssar_and_missing_ionosphere_warning(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "in_s"
            in_dir.mkdir()
            adapted_dir = root / "adapted_s"

            p1 = in_dir / "NISAR_S2_PR_GUNW_037_092_D_070_038_2500_CR_20261205T141053_20261217T141054_001_MOSAIC_SUBSET.h5"
            _write_synthetic_nisar_gunw(p1, sar_group="SSAR", polarizations=("VV",), include_ionosphere=False)

            res = WORKER.mode_adapt_nisar_gunw({
                "input_dir": str(in_dir),
                "adapted_dir": str(adapted_dir),
                "frequency": "A",
                "apply_ionosphere_correction": True,
            })
            self.assertEqual(res["band"], "S")
            self.assertEqual(res["sar_group"], "SSAR")
            self.assertEqual(res["polarization"], "VV")
            self.assertEqual(res["ionosphere_applied_count"], 0)
            self.assertEqual(res["ionosphere_missing_count"], 1)
            self.assertTrue(any("ionospherePhaseScreen" in w for w in res["warnings"]))
            self.assertAlmostEqual(res["wavelength_m"], 299_792_458.0 / 3.2e9, places=7)
            self.assertIsNotNone(res["pairs"][0]["ionosphere_warning"])

            # Manifest on disk matches returned summary
            manifest = json.loads((adapted_dir / "adaptation_manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["ionosphere_missing_count"], 1)
            self.assertEqual(manifest["ionosphere_applied_count"], 0)

    def test_preflight_failures_leave_zero_output(self) -> None:
        # 1. Mixed UTM
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "mixed_utm"
            in_dir.mkdir()
            out_dir = root / "out"
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_001_001_D_001_20260101_20260113_001.h5", epsg=32649)
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_002_001_D_001_20260113_20260125_001.h5", epsg=32650)
            with self.assertRaises(WORKER.WorkerError) as ctx:
                WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(out_dir)})
            self.assertEqual(ctx.exception.code, "NISAR_GUNW_MIXED_UTM")
            self.assertFalse(out_dir.exists())

        # 2. Mixed band (L + S)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "mixed_band"
            in_dir.mkdir()
            out_dir = root / "out"
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_001_001_D_001_20260101_20260113_001.h5", sar_group="LSAR")
            _write_synthetic_nisar_gunw(in_dir / "NISAR_S2_PR_GUNW_002_001_D_001_20260113_20260125_001.h5", sar_group="SSAR")
            with self.assertRaises(WORKER.WorkerError) as ctx:
                WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(out_dir)})
            self.assertEqual(ctx.exception.code, "NISAR_GUNW_MIXED_BAND")
            self.assertFalse(out_dir.exists())

        # 3. Missing common polarization
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "mixed_pol"
            in_dir.mkdir()
            out_dir = root / "out"
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_001_001_D_001_20260101_20260113_001.h5", polarizations=("HH",))
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_002_001_D_001_20260113_20260125_001.h5", polarizations=("VV",))
            with self.assertRaises(WORKER.WorkerError) as ctx:
                WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(out_dir)})
            self.assertEqual(ctx.exception.code, "NISAR_GUNW_MISSING_COMMON_POL")
            self.assertFalse(out_dir.exists())

        # 4. Mixed frequency
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            in_dir = root / "mixed_freq"
            in_dir.mkdir()
            out_dir = root / "out"
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_001_001_D_001_20260101_20260113_001.h5", frequency="A", extra_frequencies=("B",))
            _write_synthetic_nisar_gunw(in_dir / "NISAR_L2_PR_GUNW_002_001_D_001_20260113_20260125_001.h5", frequency="A")
            with self.assertRaises(WORKER.WorkerError) as ctx:
                WORKER.mode_adapt_nisar_gunw({"input_dir": str(in_dir), "adapted_dir": str(out_dir), "frequency": "B"})
            self.assertEqual(ctx.exception.code, "NISAR_GUNW_MIXED_FREQUENCY")
            self.assertFalse(out_dir.exists())

    def test_probe_recognizes_nisar_gunw_stack(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            in_dir = Path(tmp) / "gunw"
            in_dir.mkdir()
            _write_synthetic_nisar_gunw(
                in_dir / "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20260101T000000_20260113T000000_001_SUBSET.h5",
                polarizations=("HH", "HV"),
            )
            res = WORKER.mode_probe({"input_dir": str(in_dir)})
            self.assertTrue(res["ok"])
            probe = res["probe"]
            self.assertEqual(probe["source_kind"], "nisar_gunw")
            self.assertEqual(probe["band"], "L")
            self.assertEqual(probe["pair_count"], 1)
            self.assertEqual(probe["epoch_count"], 2)
            self.assertEqual(probe["crs_epsg"], 32649)
            self.assertEqual(probe["common_polarizations"], ["HH", "HV"])
            self.assertEqual(probe["ionosphere_available_count"], 1)


if __name__ == "__main__":
    unittest.main()
