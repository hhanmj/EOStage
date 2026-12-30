# SPDX-License-Identifier: GPL-3.0-or-later
"""GDAL/Python unit & integration tests for HyP3 Single-Pair D-InSAR worker modes."""

from __future__ import annotations

import importlib.util
import json
import math
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np
from osgeo import gdal, osr

REPO_ROOT = Path(__file__).resolve().parents[1]
SSOT_PATH = REPO_ROOT / "contracts" / "colormaps" / "crameri-v8.0.1.json"
WORKER_PATH = REPO_ROOT / "src-tauri" / "src" / "insar_mintpy_worker.py"

WAVELENGTH_MM = 55.465763
HALF_WAVELENGTH_MM = WAVELENGTH_MM / 2.0  # 27.7328815 mm per 2*pi cycle


def _load_worker_module():
    spec = importlib.util.spec_from_file_location("insar_mintpy_worker_dinsar_test", WORKER_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


WORKER = _load_worker_module()


def _write_geotiff(
    path: Path,
    arr: np.ndarray,
    gt: tuple[float, float, float, float, float, float],
    epsg: int = 32645,
    nodata: float | None = float("nan"),
) -> None:
    gdal.UseExceptions()
    h, w = arr.shape
    drv = gdal.GetDriverByName("GTiff")
    ds = drv.Create(str(path), w, h, 1, gdal.GDT_Float32)
    assert ds is not None
    srs = osr.SpatialReference()
    srs.ImportFromEPSG(epsg)
    srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    ds.SetGeoTransform(list(gt))
    ds.SetProjection(srs.ExportToWkt())
    ds.SetMetadataItem("AREA_OR_POINT", "Area")
    band = ds.GetRasterBand(1)
    if nodata is not None:
        band.SetNoDataValue(nodata)
    band.WriteArray(arr.astype(np.float32))
    band.FlushCache()
    ds = None


def _pixel_center_wgs84(
    row: int,
    col: int,
    gt: tuple[float, float, float, float, float, float],
    epsg: int = 32645,
) -> tuple[float, float]:
    srs_src = osr.SpatialReference()
    srs_src.ImportFromEPSG(epsg)
    srs_src.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    srs_wgs84 = osr.SpatialReference()
    srs_wgs84.ImportFromEPSG(4326)
    srs_wgs84.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    ct = osr.CoordinateTransformation(srs_src, srs_wgs84)
    x = gt[0] + (col + 0.5) * gt[1]
    y = gt[3] + (row + 0.5) * gt[5]
    lon, lat, _ = ct.TransformPoint(x, y)
    return float(lat), float(lon)


def _build_synthetic_hyp3_pair(
    pair_dir: Path,
    *,
    include_wrapped: bool = False,
    include_water_mask: bool = True,
    include_dem: bool = True,
    include_los_disp: bool = True,
) -> dict:
    """Create a realistic 40x40 UTM Zone 45N (Dingri, Tibet) synthetic HyP3 pair."""
    pair_dir.mkdir(parents=True, exist_ok=True)
    pair_id = "S1AA_20250101T001100_20250113T001100_VVP012_INT80_G_ueF_test"
    h, w = 40, 40
    # Dingri, Tibet UTM 45N (~87.38E, 28.60N -> E~537000, N~3164000), 80m pixel spacing
    gt = (536000.0, 80.0, 0.0, 3166000.0, 0.0, -80.0)

    yy, xx = np.mgrid[0:h, 0:w]
    # Smooth gradient from -4*pi to +4*pi radians across image
    unw = ((xx - 20.0) / 5.0) * math.pi + ((yy - 20.0) / 10.0) * math.pi
    # Pin exact known test pixels:
    # (10, 10): +2*pi -> -27.7328815 mm (away from satellite)
    # (10, 20): -2*pi -> +27.7328815 mm (toward satellite)
    # (10, 30): 0.0   -> 0.0 mm
    # (25, 25): +10*pi -> -138.6644 mm (tests rewrap & custom Ref subtraction)
    unw[10, 10] = 2.0 * math.pi
    unw[10, 20] = -2.0 * math.pi
    unw[10, 30] = 0.0
    unw[25, 25] = 10.0 * math.pi

    corr = np.full((h, w), 0.78, dtype=np.float32)
    # Low coherence block: rows 0..8, cols 0..8 -> 0.15 (masked at 0.25 and 0.40)
    corr[0:8, 0:8] = 0.15
    # Medium coherence block: rows 0..8, cols 10..18 -> 0.32 (visible at 0.25, masked at 0.40)
    corr[0:8, 10:18] = 0.32

    water_mask = np.ones((h, w), dtype=np.float32)
    # Water body: rows 30..38, cols 30..38 -> 0 (water)
    water_mask[30:38, 30:38] = 0.0

    dem = np.full((h, w), 4312.5, dtype=np.float32) + (yy * 1.5).astype(np.float32)

    _write_geotiff(pair_dir / f"{pair_id}_unw_phase.tif", unw, gt, epsg=32645)
    _write_geotiff(pair_dir / f"{pair_id}_corr.tif", corr, gt, epsg=32645)
    if include_wrapped:
        native_wrapped = np.arctan2(np.sin(unw), np.cos(unw))
        _write_geotiff(pair_dir / f"{pair_id}_wrapped_phase.tif", native_wrapped, gt, epsg=32645)
    if include_los_disp:
        los_m = -(WAVELENGTH_MM / 1000.0 / (4.0 * math.pi)) * unw
        _write_geotiff(pair_dir / f"{pair_id}_los_disp.tif", los_m, gt, epsg=32645)
    if include_water_mask:
        _write_geotiff(pair_dir / f"{pair_id}_water_mask.tif", water_mask, gt, epsg=32645)
    if include_dem:
        _write_geotiff(pair_dir / f"{pair_id}_dem.tif", dem, gt, epsg=32645)

    ref_lat, ref_lon = _pixel_center_wgs84(10, 30, gt, epsg=32645)
    txt = (
        f"Reference Granule: S1A_IW_SLC__1SDV_20250101T001100_20250101T001127_057242_070AD1_AAAA\n"
        f"Secondary Granule: S1A_IW_SLC__1SDV_20250113T001100_20250113T001127_057417_071170_BBBB\n"
        f"Reference Pass Direction: DESCENDING\n"
        f"Baseline: 42.5\n"
        f"Resolution of output (m): 80\n"
        f"Latitude of the reference point (WGS84): {ref_lat:.6f}\n"
        f"Longitude of the reference point (WGS84): {ref_lon:.6f}\n"
    )
    (pair_dir / f"{pair_id}.txt").write_text(txt, encoding="utf-8")
    return {"pair_id": pair_id, "gt": gt, "ref_lat": ref_lat, "ref_lon": ref_lon, "unw": unw, "dem": dem}


class TestHyp3DinsarWorker(unittest.TestCase):
    def test_exact_sign_convention_metadata_and_no_mintpy_dependency(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pair_dir = root / "pair"
            ws_dir = root / "ws"
            info = _build_synthetic_hyp3_pair(pair_dir, include_wrapped=False)

            # Block mintpy, PIL, and matplotlib in a clean subprocess to prove pure GDAL + NumPy + stdlib execution!
            cfg_path = root / "cfg.json"
            cfg_path.write_text(
                json.dumps(
                    {
                        "pair_dir": str(pair_dir),
                        "workspace_dir": str(ws_dir),
                        "layer_kind": "los_displacement",
                        "colormap": "vik",
                        "min_coherence": 0.25,
                        "apply_water_mask": True,
                        "fringe_scale": 1.0,
                        "colormap_ssot_path": str(SSOT_PATH),
                    }
                ),
                encoding="utf-8",
            )
            block_code = (
                "import sys; "
                "sys.modules['mintpy'] = None; "
                "sys.modules['PIL'] = None; "
                "sys.modules['PIL.Image'] = None; "
                "sys.modules['matplotlib'] = None; "
                "sys.modules['matplotlib.pyplot'] = None; "
                f"sys.argv = ['worker', '--mode', 'dinsar_prepare_pair', '--config', {str(cfg_path)!r}]; "
                "import importlib.util; "
                f"spec = importlib.util.spec_from_file_location('w', {str(WORKER_PATH)!r}); "
                "m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m); "
                "raise SystemExit(m.main())"
            )
            proc = subprocess.run(
                [sys.executable, "-c", block_code],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, f"stderr={proc.stderr}\nstdout={proc.stdout}")
            json_line = [ln for ln in proc.stdout.splitlines() if ln.startswith("EOSTAGE_JSON:")][-1]
            res = json.loads(json_line.removeprefix("EOSTAGE_JSON:"))

            self.assertTrue(res["ok"])
            self.assertEqual(res["source_kind"], "hyp3_dinsar")
            self.assertEqual(res["active_layer_kind"], "los_displacement")
            self.assertEqual(res["colormap"], "vik")
            self.assertEqual(res["unit"], "mm")
            self.assertEqual(res["wrapped_source"], "rewrapped_from_unw")
            self.assertAlmostEqual(res["wavelength_mm"], WAVELENGTH_MM, places=5)
            self.assertAlmostEqual(res["fringe_mm"], HALF_WAVELENGTH_MM, places=4)
            self.assertEqual(res["reference_date"], "2025-01-01")
            self.assertEqual(res["secondary_date"], "2025-01-13")
            self.assertEqual(res["pass_direction"], "DESCENDING")
            self.assertAlmostEqual(res["baseline_m"], 42.5, places=3)
            self.assertAlmostEqual(res["resolution_m"], 80.0, places=3)

            # Verify all 3 calibrated GeoTIFFs and all 3 3857 PNG overlays exist.
            for fname in (
                "los_displacement_mm.tif",
                "wrapped_phase_rad.tif",
                "coherence.tif",
                "los_displacement_3857.png",
                "wrapped_phase_3857.png",
                "coherence_3857.png",
                "dinsar_pair_manifest.json",
            ):
                self.assertTrue((ws_dir / fname).is_file(), f"missing {fname}")

            # Verify exact sign convention:
            # unw_phase = +2*pi -> d_los_mm = -27.73288 mm (away from satellite)
            # unw_phase = -2*pi -> d_los_mm = +27.73288 mm (toward satellite)
            los_arr, _, _, _, _ = WORKER._dinsar_read_geotiff(ws_dir / "los_displacement_mm.tif")
            self.assertAlmostEqual(float(los_arr[10, 10]), -HALF_WAVELENGTH_MM, places=4)
            self.assertAlmostEqual(float(los_arr[10, 20]), +HALF_WAVELENGTH_MM, places=4)
            self.assertAlmostEqual(float(los_arr[10, 30]), 0.0, places=5)

            # Verify consistency against synthetic *_los_disp.tif (< 1e-3 mm)
            los_disp_m, _, _, _, _ = WORKER._dinsar_read_geotiff(
                pair_dir / f"{info['pair_id']}_los_disp.tif"
            )
            max_diff = float(np.nanmax(np.abs(los_arr - los_disp_m * 1000.0)))
            self.assertLess(max_diff, 1e-3)

    def test_rewrap_scales_and_native_wrapped_priority(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pair_rewrap = root / "pair_rewrap"
            ws_rewrap = root / "ws_rewrap"
            info = _build_synthetic_hyp3_pair(pair_rewrap, include_wrapped=False)

            for scale in (1.0, 0.25):
                res = WORKER.mode_dinsar_prepare_pair(
                    {
                        "pair_dir": str(pair_rewrap),
                        "workspace_dir": str(ws_rewrap),
                        "layer_kind": "wrapped_phase",
                        "colormap": "romaO",
                        "fringe_scale": scale,
                        "colormap_ssot_path": str(SSOT_PATH),
                    }
                )
                self.assertEqual(res["wrapped_source"], "rewrapped_from_unw")
                self.assertEqual(res["unit"], "rad")
                self.assertAlmostEqual(res["fringe_mm"], HALF_WAVELENGTH_MM / scale, places=4)
                wrap_arr, _, _, _, _ = WORKER._dinsar_read_geotiff(ws_rewrap / "wrapped_phase_rad.tif")
                finite = wrap_arr[np.isfinite(wrap_arr)]
                self.assertGreaterEqual(float(np.min(finite)), -math.pi - 1e-5)
                self.assertLessEqual(float(np.max(finite)), math.pi + 1e-5)
                unw_f32 = info["unw"].astype(np.float32).astype(np.float64)
                expected = np.arctan2(np.sin(scale * unw_f32), np.cos(scale * unw_f32))
                circ_diff = np.abs(np.arctan2(np.sin(wrap_arr - expected), np.cos(wrap_arr - expected)))
                self.assertLess(float(np.nanmax(circ_diff)), 1e-5)
                np.testing.assert_allclose(wrap_arr, expected.astype(np.float32), atol=1e-5)

            # Native wrapped_phase.tif must be preferred at fringe_scale=1.0,
            # and rewrapped when fringe_scale != 1.0.
            pair_native = root / "pair_native"
            ws_native = root / "ws_native"
            _build_synthetic_hyp3_pair(pair_native, include_wrapped=True)
            res_nat = WORKER.mode_dinsar_prepare_pair(
                {
                    "pair_dir": str(pair_native),
                    "workspace_dir": str(ws_native),
                    "layer_kind": "wrapped_phase",
                    "colormap": "classic_fringe",
                    "fringe_scale": 1.0,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            self.assertEqual(res_nat["wrapped_source"], "native_wrapped_tif")
            self.assertEqual(res_nat["colormap"], "classic_fringe")

            res_scaled = WORKER.mode_dinsar_prepare_pair(
                {
                    "render_only": True,
                    "workspace_dir": str(ws_native),
                    "layer_kind": "wrapped_phase",
                    "colormap": "romaO",
                    "fringe_scale": 0.25,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            self.assertEqual(res_scaled["wrapped_source"], "rewrapped_from_unw")
            self.assertAlmostEqual(res_scaled["fringe_mm"], HALF_WAVELENGTH_MM / 0.25, places=4)

    def test_coherence_water_masks_alpha_zero_and_pixel_queries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pair_dir = root / "pair"
            ws_dir = root / "ws"
            info = _build_synthetic_hyp3_pair(pair_dir, include_water_mask=True, include_dem=True)
            gt = info["gt"]

            res_00 = WORKER.mode_dinsar_prepare_pair(
                {
                    "pair_dir": str(pair_dir),
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "los_displacement",
                    "min_coherence": 0.0,
                    "apply_water_mask": False,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            res_25 = WORKER.mode_dinsar_prepare_pair(
                {
                    "render_only": True,
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "los_displacement",
                    "min_coherence": 0.25,
                    "apply_water_mask": True,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            res_40 = WORKER.mode_dinsar_prepare_pair(
                {
                    "render_only": True,
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "los_displacement",
                    "min_coherence": 0.40,
                    "apply_water_mask": True,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            # Valid pixel counts strictly decrease as coherence & water masks tighten.
            self.assertGreater(res_00["stats"]["valid_pixels"], res_25["stats"]["valid_pixels"])
            self.assertGreater(res_25["stats"]["valid_pixels"], res_40["stats"]["valid_pixels"])

            # Rendered PNG must contain transparent (alpha == 0) pixels for masked regions
            # and opaque (alpha == 255) pixels for valid land regions (read purely via GDAL, zero PIL).
            png_ds = gdal.Open(res_40["overlay_png_path"], gdal.GA_ReadOnly)
            self.assertIsNotNone(png_ds)
            assert png_ds is not None
            rgba_bands = np.asarray(png_ds.ReadAsArray(), dtype=np.uint8)
            png_ds = None
            self.assertEqual(rgba_bands.shape[0], 4, "overlay PNG must be 4-band RGBA")
            alpha = rgba_bands[3]
            self.assertTrue(np.any(alpha == 0), "masked pixels must have alpha=0")
            self.assertTrue(np.any(alpha == 255), "valid pixels must have alpha=255")

            # Coherence layer renders with default grayC colormap.
            res_coh = WORKER.mode_dinsar_prepare_pair(
                {
                    "render_only": True,
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "coherence",
                    "colormap": None,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            self.assertEqual(res_coh["colormap"], "grayC")
            self.assertEqual(res_coh["unit"], "")

            # Query valid pixel (10, 10) -> ok, -27.7329 mm, dem_m present
            lat_ok, lon_ok = _pixel_center_wgs84(10, 10, gt)
            q_ok = WORKER.mode_dinsar_query_pixel(
                {
                    "workspace_dir": str(ws_dir),
                    "lat": lat_ok,
                    "lon": lon_ok,
                    "min_coherence": 0.25,
                    "apply_water_mask": True,
                }
            )
            self.assertEqual(q_ok["status"], "ok")
            self.assertFalse(q_ok["masked"])
            self.assertEqual(q_ok["row"], 10)
            self.assertEqual(q_ok["col"], 10)
            self.assertAlmostEqual(q_ok["los_displacement_mm"], -HALF_WAVELENGTH_MM, places=3)
            self.assertAlmostEqual(q_ok["unwrapped_phase_rad"], 2.0 * math.pi, places=4)
            self.assertAlmostEqual(q_ok["coherence"], 0.78, places=3)
            self.assertAlmostEqual(q_ok["dem_m"], float(info["dem"][10, 10]), places=2)

            # Query low-coherence pixel (3, 3) (corr=0.15) -> masked_nodata at 0.25, ok at 0.0
            lat_low, lon_low = _pixel_center_wgs84(3, 3, gt)
            q_low_masked = WORKER.mode_dinsar_query_pixel(
                {
                    "workspace_dir": str(ws_dir),
                    "lat": lat_low,
                    "lon": lon_low,
                    "min_coherence": 0.25,
                    "apply_water_mask": True,
                }
            )
            self.assertEqual(q_low_masked["status"], "masked_nodata")
            self.assertTrue(q_low_masked["masked"])
            self.assertIsNone(q_low_masked["los_displacement_mm"])
            self.assertAlmostEqual(q_low_masked["coherence"], 0.15, places=3)

            q_low_unmasked = WORKER.mode_dinsar_query_pixel(
                {
                    "workspace_dir": str(ws_dir),
                    "lat": lat_low,
                    "lon": lon_low,
                    "min_coherence": 0.0,
                    "apply_water_mask": True,
                }
            )
            self.assertEqual(q_low_unmasked["status"], "ok")
            self.assertFalse(q_low_unmasked["masked"])

            # Query water pixel (34, 34) -> masked_nodata when apply_water_mask=True, ok when False
            lat_w, lon_w = _pixel_center_wgs84(34, 34, gt)
            q_water = WORKER.mode_dinsar_query_pixel(
                {
                    "workspace_dir": str(ws_dir),
                    "lat": lat_w,
                    "lon": lon_w,
                    "min_coherence": 0.25,
                    "apply_water_mask": True,
                }
            )
            self.assertEqual(q_water["status"], "masked_nodata")
            self.assertTrue(q_water["masked"])

            q_water_off = WORKER.mode_dinsar_query_pixel(
                {
                    "workspace_dir": str(ws_dir),
                    "lat": lat_w,
                    "lon": lon_w,
                    "min_coherence": 0.25,
                    "apply_water_mask": False,
                }
            )
            self.assertEqual(q_water_off["status"], "ok")

            # Query outside raster bounds -> out_of_bounds
            q_oob = WORKER.mode_dinsar_query_pixel(
                {
                    "workspace_dir": str(ws_dir),
                    "lat": 10.0,
                    "lon": 50.0,
                    "min_coherence": 0.25,
                    "apply_water_mask": True,
                }
            )
            self.assertEqual(q_oob["status"], "out_of_bounds")
            self.assertTrue(q_oob["masked"])
            self.assertIsNone(q_oob["row"])
            self.assertIsNone(q_oob["col"])
            self.assertIsNone(q_oob["coherence"])

    def test_custom_reference_point_subtraction_and_3857_alignment(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pair_dir = root / "pair"
            ws_dir = root / "ws"
            info = _build_synthetic_hyp3_pair(pair_dir)
            gt = info["gt"]

            # Initial prepare with native Ref ★ at (10, 30)
            res0 = WORKER.mode_dinsar_prepare_pair(
                {
                    "pair_dir": str(pair_dir),
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "los_displacement",
                    "min_coherence": 0.25,
                    "apply_water_mask": True,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            # Alignment check: rms_m <= 0.5 * pixel_size_m, exact_roundtrip == tested_pts
            align = res0["alignment"]
            self.assertGreater(align["tested_pts"], 0)
            self.assertEqual(align["exact_roundtrip"], align["tested_pts"])
            self.assertLessEqual(align["rms_m"], 0.5 * res0["pixel_size_m"])

            # Verify bounds_wgs84 [min_lon, min_lat, max_lon, max_lat] and 4 corners [NW, NE, SE, SW]
            min_lon, min_lat, max_lon, max_lat = res0["bounds_wgs84"]
            self.assertLess(min_lon, max_lon)
            self.assertLess(min_lat, max_lat)
            nw, ne, se, sw = res0["corners_wgs84"]
            self.assertAlmostEqual(nw[0], min_lon, places=6)
            self.assertAlmostEqual(nw[1], max_lat, places=6)
            self.assertAlmostEqual(ne[0], max_lon, places=6)
            self.assertAlmostEqual(ne[1], max_lat, places=6)
            self.assertAlmostEqual(se[0], max_lon, places=6)
            self.assertAlmostEqual(se[1], min_lat, places=6)
            self.assertAlmostEqual(sw[0], min_lon, places=6)
            self.assertAlmostEqual(sw[1], min_lat, places=6)

            # Re-reference to pixel (10, 10) where unw_phase = +2*pi (-27.73288 mm originally).
            # After re-referencing:
            #   (10, 10) must become 0.0 mm
            #   (10, 30) (originally 0.0 rad) becomes unw_adj = -2*pi -> +27.73288 mm
            #   (10, 20) (originally -2*pi rad) becomes unw_adj = -4*pi -> +55.46576 mm
            new_ref_lat, new_ref_lon = _pixel_center_wgs84(10, 10, gt)
            res_reref = WORKER.mode_dinsar_prepare_pair(
                {
                    "render_only": True,
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "los_displacement",
                    "min_coherence": 0.25,
                    "apply_water_mask": True,
                    "ref_lat": new_ref_lat,
                    "ref_lon": new_ref_lon,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            self.assertEqual(res_reref["reference_row"], 10)
            self.assertEqual(res_reref["reference_col"], 10)

            q_new_ref = WORKER.mode_dinsar_query_pixel(
                {"workspace_dir": str(ws_dir), "lat": new_ref_lat, "lon": new_ref_lon}
            )
            self.assertEqual(q_new_ref["status"], "ok")
            self.assertAlmostEqual(q_new_ref["los_displacement_mm"], 0.0, places=4)

            lat_10_30, lon_10_30 = _pixel_center_wgs84(10, 30, gt)
            q_10_30 = WORKER.mode_dinsar_query_pixel(
                {"workspace_dir": str(ws_dir), "lat": lat_10_30, "lon": lon_10_30}
            )
            self.assertAlmostEqual(q_10_30["los_displacement_mm"], +HALF_WAVELENGTH_MM, places=3)

            lat_10_20, lon_10_20 = _pixel_center_wgs84(10, 20, gt)
            q_10_20 = WORKER.mode_dinsar_query_pixel(
                {"workspace_dir": str(ws_dir), "lat": lat_10_20, "lon": lon_10_20}
            )
            self.assertAlmostEqual(q_10_20["los_displacement_mm"], +WAVELENGTH_MM, places=3)

            # [P1-1] Subsequent render_only=True with ref_lat=None, ref_lon=None (e.g. switching layer_kind)
            # MUST preserve the persisted custom Ref ★ calibration instead of resetting to native ref.
            los_png_before = (ws_dir / "los_displacement_3857.png").read_bytes()
            res_switch = WORKER.mode_dinsar_prepare_pair(
                {
                    "render_only": True,
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "wrapped_phase",
                    "colormap": "romaO",
                    "min_coherence": 0.40,
                    "apply_water_mask": True,
                    "fringe_scale": 0.25,
                    "ref_lat": None,
                    "ref_lon": None,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            self.assertEqual(res_switch["reference_row"], 10)
            self.assertEqual(res_switch["reference_col"], 10)
            self.assertAlmostEqual(res_switch["reference_lat"], new_ref_lat, places=6)
            self.assertAlmostEqual(res_switch["reference_lon"], new_ref_lon, places=6)
            q_after_switch = WORKER.mode_dinsar_query_pixel(
                {"workspace_dir": str(ws_dir), "lat": new_ref_lat, "lon": new_ref_lon}
            )
            self.assertEqual(q_after_switch["status"], "ok")
            self.assertAlmostEqual(q_after_switch["los_displacement_mm"], 0.0, places=4)

            # [P2-2] Sibling los_displacement_3857.png must ALSO refresh when min_coherence tightens
            # during render_only=True for wrapped_phase so on-disk artifacts never drift.
            los_png_after = (ws_dir / "los_displacement_3857.png").read_bytes()
            self.assertNotEqual(los_png_before, los_png_after)

    def test_rejects_tampered_manifest_and_symlinked_or_escaped_sources(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pair_dir = root / "pair"
            ws_dir = root / "ws"
            outside_file = root / "outside_secret.tif"
            info = _build_synthetic_hyp3_pair(pair_dir)
            gt = info["gt"]

            WORKER.mode_dinsar_prepare_pair(
                {
                    "pair_dir": str(pair_dir),
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "los_displacement",
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            # Write a dummy GeoTIFF outside pair_dir & workspace_dir.
            _write_geotiff(outside_file, np.zeros((4, 4), dtype=np.float32), gt, epsg=32645)

            # 1. Tampering los_displacement_tif in manifest must be ignored (anchored strictly to workspace_dir).
            manifest_path = ws_dir / "dinsar_pair_manifest.json"
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            manifest["los_displacement_tif"] = str(outside_file)
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            lat_10_10, lon_10_10 = _pixel_center_wgs84(10, 10, gt)
            q_anchored = WORKER.mode_dinsar_query_pixel(
                {"workspace_dir": str(ws_dir), "lat": lat_10_10, "lon": lon_10_10}
            )
            self.assertEqual(q_anchored["status"], "ok")
            self.assertAlmostEqual(q_anchored["los_displacement_mm"], -HALF_WAVELENGTH_MM, places=3)

            # 2. Tampering .dinsar_sources.json to point outside pair_root must fail closed.
            sources_path = ws_dir / ".dinsar_sources.json"
            orig_sources = json.loads(sources_path.read_text(encoding="utf-8"))
            bad_sources = dict(orig_sources)
            bad_sources["unw_phase_tif"] = str(outside_file)
            sources_path.write_text(json.dumps(bad_sources), encoding="utf-8")
            with self.assertRaises(WORKER.WorkerError) as cm_escape:
                WORKER.mode_dinsar_prepare_pair(
                    {
                        "render_only": True,
                        "workspace_dir": str(ws_dir),
                        "layer_kind": "los_displacement",
                        "colormap_ssot_path": str(SSOT_PATH),
                    }
                )
            self.assertEqual(cm_escape.exception.code, "DINSAR_UNSAFE_PATH")

            # 3. Symlinked workspace raster must be rejected by mode_dinsar_query_pixel.
            sources_path.write_text(json.dumps(orig_sources), encoding="utf-8")
            los_path = ws_dir / "los_displacement_mm.tif"
            los_path.unlink()
            los_path.symlink_to(outside_file)
            with self.assertRaises(WORKER.WorkerError) as cm_sym:
                WORKER.mode_dinsar_query_pixel(
                    {"workspace_dir": str(ws_dir), "lat": lat_10_10, "lon": lon_10_10}
                )
            self.assertEqual(cm_sym.exception.code, "DINSAR_UNSAFE_PATH")

    def test_missing_required_files_raise_expected_error_codes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            empty_dir = root / "empty"
            empty_dir.mkdir()
            with self.assertRaises(WORKER.WorkerError) as cm_unw:
                WORKER.mode_dinsar_prepare_pair({"pair_dir": str(empty_dir), "workspace_dir": str(root / "ws1")})
            self.assertEqual(cm_unw.exception.code, "DINSAR_MISSING_UNW_PHASE")

            no_corr_dir = root / "no_corr"
            no_corr_dir.mkdir()
            (no_corr_dir / "pair_unw_phase.tif").write_bytes(b"stub")
            with self.assertRaises(WORKER.WorkerError) as cm_corr:
                WORKER.mode_dinsar_prepare_pair({"pair_dir": str(no_corr_dir), "workspace_dir": str(root / "ws2")})
            self.assertEqual(cm_corr.exception.code, "DINSAR_MISSING_CORR")

    def test_multi_pair_directory_does_not_borrow_companion_rasters_from_other_pair(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pair_dir = root / "multi_pair"
            ws_dir = root / "ws"
            pair_dir.mkdir(parents=True, exist_ok=True)
            gt = (536000.0, 80.0, 0.0, 3166000.0, 0.0, -80.0)
            h, w = 16, 16

            # Pair A (lexicographically first) has unw_phase + corr only, NO wrapped_phase/dem/water_mask/txt.
            unw_a = np.full((h, w), 2.0 * math.pi, dtype=np.float32)
            corr_a = np.full((h, w), 0.80, dtype=np.float32)
            _write_geotiff(pair_dir / "S1AA_20250101T001100_20250113T001100_pairA_unw_phase.tif", unw_a, gt, epsg=32645)
            _write_geotiff(pair_dir / "S1AA_20250101T001100_20250113T001100_pairA_corr.tif", corr_a, gt, epsg=32645)

            # Pair B (in the same directory) has a distinct wrapped_phase, dem, water_mask, and txt.
            unw_b = np.full((h, w), -3.0 * math.pi, dtype=np.float32)
            corr_b = np.full((h, w), 0.50, dtype=np.float32)
            wrap_b = np.full((h, w), 1.2345, dtype=np.float32)
            dem_b = np.full((h, w), 9999.0, dtype=np.float32)
            water_b = np.zeros((h, w), dtype=np.float32)
            _write_geotiff(pair_dir / "S1AA_20250113T001100_20250125T001100_pairB_unw_phase.tif", unw_b, gt, epsg=32645)
            _write_geotiff(pair_dir / "S1AA_20250113T001100_20250125T001100_pairB_corr.tif", corr_b, gt, epsg=32645)
            _write_geotiff(pair_dir / "S1AA_20250113T001100_20250125T001100_pairB_wrapped_phase.tif", wrap_b, gt, epsg=32645)
            _write_geotiff(pair_dir / "S1AA_20250113T001100_20250125T001100_pairB_dem.tif", dem_b, gt, epsg=32645)
            _write_geotiff(pair_dir / "S1AA_20250113T001100_20250125T001100_pairB_water_mask.tif", water_b, gt, epsg=32645)
            (pair_dir / "S1AA_20250113T001100_20250125T001100_pairB.txt").write_text(
                "Baseline: 123.4\nReference Pass Direction: ASCENDING\n",
                encoding="utf-8",
            )

            res = WORKER.mode_dinsar_prepare_pair(
                {
                    "pair_dir": str(pair_dir),
                    "workspace_dir": str(ws_dir),
                    "layer_kind": "wrapped_phase",
                    "fringe_scale": 1.0,
                    "colormap_ssot_path": str(SSOT_PATH),
                }
            )
            self.assertEqual(res["pair_id"], "S1AA_20250101T001100_20250113T001100_pairA")
            # Pair A must NOT borrow Pair B's wrapped_phase, dem, water_mask, or txt!
            self.assertEqual(res["wrapped_source"], "rewrapped_from_unw")
            self.assertIsNone(res["dem_tif"])
            self.assertIsNone(res["baseline_m"])
            self.assertIsNone(res["pass_direction"])
            self.assertEqual(res["stats"]["valid_pixels"], h * w)
            wrap_arr, _, _, _, _ = WORKER._dinsar_read_geotiff(ws_dir / "wrapped_phase_rad.tif")
            # unw_a = 2*pi -> rewrapped = 0.0 (not Pair B's 1.2345!)
            self.assertLess(float(np.max(np.abs(wrap_arr))), 1e-4)


if __name__ == "__main__":
    unittest.main()
