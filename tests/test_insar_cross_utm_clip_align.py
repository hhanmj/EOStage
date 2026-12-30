"""Unit tests for cross-UTM 6-degree boundary HyP3 stack clip-align support."""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

try:
    import numpy as np
    from osgeo import gdal, osr

    HAS_GDAL = True
except ImportError:
    HAS_GDAL = False


def _load_worker_module():
    worker_path = (
        Path(__file__).resolve().parent.parent
        / "src-tauri"
        / "src"
        / "insar_mintpy_worker.py"
    )
    spec = importlib.util.spec_from_file_location("insar_mintpy_worker", worker_path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _write_utm_gtiff(
    path: Path,
    epsg: int,
    origin_x: float,
    origin_y: float,
    pixel_size: float,
    width: int,
    height: int,
    fill_value: float,
) -> None:
    driver = gdal.GetDriverByName("GTiff")
    ds = driver.Create(str(path), width, height, 1, gdal.GDT_Float32)
    assert ds is not None
    ds.SetGeoTransform([origin_x, pixel_size, 0.0, origin_y, 0.0, -pixel_size])
    srs = osr.SpatialReference()
    srs.ImportFromEPSG(epsg)
    srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    ds.SetProjection(srs.ExportToWkt())
    band = ds.GetRasterBand(1)
    arr = np.full((height, width), fill_value, dtype=np.float32)
    band.WriteArray(arr)
    band.FlushCache()
    ds = None


def _lonlat_to_utm(lon: float, lat: float, epsg: int) -> tuple[float, float]:
    src = osr.SpatialReference()
    src.ImportFromEPSG(4326)
    src.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    dst = osr.SpatialReference()
    dst.ImportFromEPSG(epsg)
    dst.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    tx = osr.CoordinateTransformation(src, dst)
    x, y, _ = tx.TransformPoint(lon, lat)
    return float(x), float(y)


def _create_hyp3_pair(
    root: Path,
    pair_name: str,
    epsg: int,
    center_lon: float,
    center_lat: float,
    pixel_size: float = 80.0,
    width: int = 32,
    height: int = 32,
    unw_value: float = 1.25,
) -> Path:
    pair_dir = root / pair_name
    pair_dir.mkdir(parents=True, exist_ok=True)
    cx, cy = _lonlat_to_utm(center_lon, center_lat, epsg)
    origin_x = cx - (width * pixel_size) / 2.0
    origin_y = cy + (height * pixel_size) / 2.0
    layers = [
        ("_unw_phase.tif", unw_value),
        ("_corr.tif", 0.75),
        ("_dem.tif", 120.0),
        ("_lv_theta.tif", 0.65),
        ("_lv_phi.tif", -1.4),
    ]
    for suffix, val in layers:
        _write_utm_gtiff(
            pair_dir / f"{pair_name}{suffix}",
            epsg=epsg,
            origin_x=origin_x,
            origin_y=origin_y,
            pixel_size=pixel_size,
            width=width,
            height=height,
            fill_value=val,
        )
    (pair_dir / f"{pair_name}.txt").write_text(
        "Reference Granule: S1A\nSecondary Granule: S1A\n",
        encoding="utf-8",
    )
    return pair_dir


@unittest.skipUnless(HAS_GDAL, "GDAL + numpy required for cross-UTM clip-align tests")
class CrossUtmClipAlignTests(unittest.TestCase):
    def setUp(self) -> None:
        gdal.UseExceptions()
        self.worker = _load_worker_module()

    def test_adjacent_utm_zones_near_114e_overlap_and_warp_to_single_grid(self) -> None:
        with tempfile.TemporaryDirectory(prefix="eostage_cross_utm_") as td:
            root = Path(td)
            input_dir = root / "interferograms"
            aligned_dir = root / "aligned"
            input_dir.mkdir(parents=True, exist_ok=True)

            # Two pairs in EPSG:32649 and one in EPSG:32650 covering the same
            # ground area straddling the 114 deg E UTM 49N/50N zone boundary.
            _create_hyp3_pair(
                input_dir,
                "S1AA_20240101T000000_20240113T000000_VVP012_INT80_G_ueF_0001",
                epsg=32649,
                center_lon=114.0,
                center_lat=30.5,
                unw_value=1.5,
            )
            _create_hyp3_pair(
                input_dir,
                "S1AA_20240113T000000_20240125T000000_VVP012_INT80_G_ueF_0002",
                epsg=32649,
                center_lon=114.001,
                center_lat=30.501,
                unw_value=2.0,
            )
            _create_hyp3_pair(
                input_dir,
                "S1AA_20240125T000000_20240206T000000_VVP012_INT80_G_ueF_0003",
                epsg=32650,
                center_lon=114.0005,
                center_lat=30.5005,
                unw_value=2.5,
            )

            pairs = self.worker.discover_hyp3_pairs(input_dir, exclude_dir=aligned_dir)
            self.assertEqual(len(pairs), 3)

            geom = self.worker.analyze_pair_stack_geometry(pairs)
            self.assertFalse(geom["crs_consistent"])
            self.assertFalse(geom["missing_crs"])
            self.assertTrue(geom["has_common_overlap"])
            self.assertTrue(geom["needs_clip_align"])
            self.assertEqual(geom["crs_epsg"], 32649)
            self.assertIsNotNone(geom["common_bounds"])

            result = self.worker.mode_clip_align(
                {
                    "input_dir": str(input_dir),
                    "aligned_dir": str(aligned_dir),
                    "coherence_table_path": str(root / "coherenceSpatialAvg.txt"),
                }
            )
            self.assertTrue(result["ok"])
            self.assertEqual(result["pair_count"], 3)
            self.assertEqual(result["crs_epsg"], 32649)

            # Verify every warped unw_phase raster shares identical CRS, dims,
            # geotransform, and contains finite data.
            warped_files = sorted(aligned_dir.glob("*/*_unw_phase_clip.tif"))
            self.assertEqual(len(warped_files), 3)
            ref_meta = self.worker.inspect_raster_meta(str(warped_files[0]))
            self.assertEqual(ref_meta["epsg"], 32649)
            self.assertGreater(ref_meta["width"], 10)
            self.assertGreater(ref_meta["height"], 10)
            for wf in warped_files:
                meta = self.worker.inspect_raster_meta(str(wf))
                self.assertEqual(meta["epsg"], 32649)
                self.assertEqual(meta["width"], ref_meta["width"])
                self.assertEqual(meta["height"], ref_meta["height"])
                self.assertEqual(meta["gt"], ref_meta["gt"])
                ds = gdal.Open(str(wf))
                arr = ds.GetRasterBand(1).ReadAsArray()
                ds = None
                self.assertTrue(bool(np.any(np.isfinite(arr) & (arr != 0.0))))

    def test_disjoint_cross_utm_pairs_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory(prefix="eostage_cross_utm_disjoint_") as td:
            root = Path(td)
            input_dir = root / "interferograms"
            aligned_dir = root / "aligned"
            input_dir.mkdir(parents=True, exist_ok=True)

            _create_hyp3_pair(
                input_dir,
                "S1AA_20240101T000000_20240113T000000_VVP012_INT80_G_ueF_0010",
                epsg=32649,
                center_lon=112.0,
                center_lat=30.5,
            )
            _create_hyp3_pair(
                input_dir,
                "S1AA_20240113T000000_20240125T000000_VVP012_INT80_G_ueF_0011",
                epsg=32650,
                center_lon=116.5,
                center_lat=30.5,
            )

            with self.assertRaises(self.worker.WorkerError) as ctx:
                self.worker.mode_clip_align(
                    {
                        "input_dir": str(input_dir),
                        "aligned_dir": str(aligned_dir),
                        "coherence_table_path": str(root / "coherenceSpatialAvg.txt"),
                    }
                )
            self.assertEqual(ctx.exception.code, "INSAR_CRS_MISMATCH")

    def test_cross_utm_updates_nisar_gslc_sidecars_and_masks_rotated_corner_wedges(self) -> None:
        import json

        with tempfile.TemporaryDirectory(prefix="eostage_cross_utm_nisar_") as td:
            root = Path(td)
            input_dir = root / "gslc"
            aligned_dir = input_dir / "aligned"
            input_dir.mkdir(parents=True, exist_ok=True)

            # Pair 1 is alphabetically FIRST in minority UTM 50N (32x32) inside
            # wider 64x64 UTM 49N majority pairs so rotated corner wedges exist
            # and geometry selection must prefer a dominant-CRS pair.
            p1_name = "NISAR_20240101_20240113_0001"
            p2_name = "NISAR_20240113_20240125_0002"
            p3_name = "NISAR_20240125_20240206_0003"
            p1_dir = _create_hyp3_pair(
                input_dir, p1_name, epsg=32650, center_lon=114.0, center_lat=30.5, width=32, height=32, unw_value=2.5
            )
            p2_dir = _create_hyp3_pair(
                input_dir, p2_name, epsg=32649, center_lon=114.0, center_lat=30.5, width=64, height=64, unw_value=1.5
            )
            p3_dir = _create_hyp3_pair(
                input_dir, p3_name, epsg=32649, center_lon=114.0, center_lat=30.5, width=64, height=64, unw_value=3.0
            )
            for pdir, stem, d12, epsg_val, zone in [
                (p1_dir, p1_name, "20240101_20240113", 32650, "50N"),
                (p2_dir, p2_name, "20240113_20240125", 32649, "49N"),
                (p3_dir, p3_name, "20240125_20240206", 32649, "49N"),
            ]:
                (pdir / f"{stem}_nisar_mintpy_meta.json").write_text(
                    json.dumps(
                        {
                            "platform": "NISAR",
                            "date12": d12,
                            "wavelength_m": 0.2384,
                            "epsg": epsg_val,
                            "utm_zone": zone,
                            "pass_direction": "DESCENDING",
                        }
                    ),
                    encoding="utf-8",
                )
                (pdir / f"{stem}.rsc").write_text(
                    f"PLATFORM         NISAR\nEPSG             {epsg_val}\nUTM_ZONE         {zone}\n",
                    encoding="utf-8",
                )

            res = self.worker.mode_clip_align(
                {
                    "input_dir": str(input_dir),
                    "aligned_dir": str(aligned_dir),
                    "coherence_table_path": str(root / "coherenceSpatialAvg.txt"),
                    "source_kind": "nisar_gslc",
                }
            )
            self.assertTrue(res["ok"])
            self.assertEqual(res["crs_epsg"], 32649)
            self.assertEqual(res["reference_geometry_pair"], p2_name)

            # 1. Verify copied sidecars for minority-UTM pair 1 were rewritten to EPSG 32649 / 49N.
            warped_meta = json.loads(
                (aligned_dir / p1_name / f"{p1_name}_nisar_mintpy_meta.json").read_text(encoding="utf-8")
            )
            self.assertEqual(warped_meta["epsg"], 32649)
            self.assertEqual(warped_meta["utm_zone"], "49N")
            warped_rsc = (aligned_dir / p1_name / f"{p1_name}.rsc").read_text(encoding="utf-8")
            self.assertIn("32649", warped_rsc)
            self.assertIn("49N", warped_rsc)

            # 2. Verify discover_nisar_gslc_mintpy_pairs sees uniform EPSG 32649 (no NISAR_GSLC_MIXED_UTM).
            discovered = self.worker.discover_nisar_gslc_mintpy_pairs(input_dir)
            self.assertEqual(len(discovered), 3)
            self.assertEqual({d["epsg"] for d in discovered}, {32649})

            # 3. Verify rotated minority-UTM pair has explicit nodata & ZERO bilinear edge-blend ramps:
            #    - unw_phase has dstNodata == 0.0 and every non-zero pixel == 2.5 (zero blended halo).
            #    - dem has dstNodata == NaN and every finite pixel == 120.0 (zero 0.0 DEM wedge).
            unw_ds = gdal.Open(str(aligned_dir / p1_name / f"{p1_name}_unw_phase_clip.tif"))
            unw_nd = unw_ds.GetRasterBand(1).GetNoDataValue()
            unw_arr = unw_ds.GetRasterBand(1).ReadAsArray()
            unw_ds = None
            self.assertEqual(unw_nd, 0.0)
            self.assertGreater(int(np.sum(unw_arr == 0.0)), 0)
            nz_unw = unw_arr[unw_arr != 0.0]
            self.assertGreater(nz_unw.size, 0)
            self.assertTrue(np.allclose(nz_unw, 2.5, atol=1e-4), f"edge blend detected: {nz_unw.min()}..{nz_unw.max()}")

            dem_ds = gdal.Open(str(aligned_dir / p1_name / f"{p1_name}_dem_clip.tif"))
            dem_nd = dem_ds.GetRasterBand(1).GetNoDataValue()
            dem_arr = dem_ds.GetRasterBand(1).ReadAsArray()
            dem_ds = None
            self.assertTrue(dem_nd is not None and np.isnan(dem_nd))
            self.assertGreater(int(np.isnan(dem_arr).sum()), 0)
            fin_dem = dem_arr[np.isfinite(dem_arr)]
            self.assertGreater(fin_dem.size, 0)
            self.assertTrue(np.allclose(fin_dem, 120.0, atol=1e-3), f"DEM edge blend detected: {fin_dem.min()}..{fin_dem.max()}")


if __name__ == "__main__":
    unittest.main()
