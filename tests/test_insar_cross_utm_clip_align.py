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


if __name__ == "__main__":
    unittest.main()
