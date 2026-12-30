import importlib.util
import shutil
import tempfile
import unittest
from pathlib import Path

import numpy as np

REPO_ROOT = Path(__file__).resolve().parents[1]
WORKER_PATH = REPO_ROOT / "src-tauri" / "src" / "insar_mintpy_worker.py"


def _load_worker():
    spec = importlib.util.spec_from_file_location("insar_mintpy_worker_test_mod", WORKER_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


WORKER = _load_worker()

try:
    import h5py  # noqa: F401
    import matplotlib  # noqa: F401
    import pyproj  # noqa: F401
    from PIL import Image  # noqa: F401

    HAS_HDF5_RENDER_STACK = True
except Exception:
    HAS_HDF5_RENDER_STACK = False


def _write_synthetic_short_span_mintpy(
    mintpy_dir: Path,
    *,
    vel_std_m_yr: float | np.ndarray = 0.052,
    coh_value: float = 0.72,
    n_rows: int = 80,
    n_cols: int = 80,
) -> None:
    import h5py

    mintpy_dir.mkdir(parents=True, exist_ok=True)
    derived = mintpy_dir / "derived"
    derived.mkdir(parents=True, exist_ok=True)

    yy, xx = np.mgrid[0:n_rows, 0:n_cols]
    # Simulate a localized Mexico-City-like subsidence bowl (-280 mm/yr) plus positive flank (+140 mm/yr)
    dist2 = ((yy - n_rows * 0.5) / 14.0) ** 2 + ((xx - n_cols * 0.5) / 14.0) ** 2
    vel_mm = -280.0 * np.exp(-dist2) + 140.0 * np.exp(
        -(((yy - n_rows * 0.2) / 10.0) ** 2 + ((xx - n_cols * 0.8) / 10.0) ** 2)
    )
    vel_m = (vel_mm / 1000.0).astype(np.float32)

    if np.ndim(vel_std_m_yr) == 0:
        vstd_m = np.full((n_rows, n_cols), float(vel_std_m_yr), dtype=np.float32)
    else:
        vstd_m = np.asarray(vel_std_m_yr, dtype=np.float32)

    coh = np.full((n_rows, n_cols), float(coh_value), dtype=np.float32)
    # Place a small low-coherence rim on top 5 rows to test coherence filtering vs raw mode
    coh[:5, :] = 0.15

    mask = np.ones((n_rows, n_cols), dtype=np.bool_)

    attrs = {
        "FILE_TYPE": "velocity",
        "UNIT": "m/year",
        "X_FIRST": "-99.30",
        "Y_FIRST": "19.60",
        "X_STEP": "0.002",
        "Y_STEP": "-0.002",
        "WIDTH": str(n_cols),
        "LENGTH": str(n_rows),
        "REF_Y": "10",
        "REF_X": "10",
        "REF_LAT": "19.58",
        "REF_LON": "-99.28",
        "EPSG": "4326",
    }

    with h5py.File(derived / "velocity_corrected.h5", "w") as fv:
        fv.create_dataset("velocity", data=vel_m)
        fv.create_dataset("velocityStd", data=vstd_m)
        for k, v in attrs.items():
            fv.attrs[k] = v

    with h5py.File(mintpy_dir / "avgSpatialCoh.h5", "w") as fa:
        fa.create_dataset("coherence", data=coh)
        for k, v in attrs.items():
            fa.attrs[k] = v

    with h5py.File(mintpy_dir / "maskTempCoh.h5", "w") as fm:
        fm.create_dataset("mask", data=mask)
        for k, v in attrs.items():
            fm.attrs[k] = v


class TestMintpyVelocityDisplayMask(unittest.TestCase):
    def test_default_velocity_std_mask_is_disabled_by_default(self):
        self.assertEqual(WORKER.DEFAULT_DISPLAY_MAX_VEL_STD_MM_YR, 0.0)
        self.assertAlmostEqual(WORKER.VELOCITY_STD_MAX_DROP_FRACTION, 0.80, places=6)

    def test_robust_bounds_preserves_full_subsidence_range_for_qml_and_preview(self):
        rng = np.random.default_rng(7)
        bg = rng.normal(loc=-18.0, scale=22.0, size=50_000)
        bowl = rng.uniform(-295.0, -140.0, size=2_500)
        flank = rng.uniform(80.0, 162.0, size=1_000)
        samples = np.concatenate([bg, bowl, flank]).astype(np.float32)

        est = WORKER.estimate_robust_insar_bounds(samples, kind="velocity")
        self.assertGreaterEqual(
            est["vabs_auto"],
            150.0,
            f"Full subsidence field must not clip to +/-50 mm/yr: {est}",
        )
        self.assertEqual(est["vmin"], -est["vabs_auto"])
        self.assertEqual(est["vmax"], est["vabs_auto"])

    @unittest.skipUnless(HAS_HDF5_RENDER_STACK, "requires h5py, matplotlib, pyproj, and PIL")
    def test_raw_mode_never_applies_velocity_std_filter(self):
        tmp = Path(tempfile.mkdtemp(prefix="eostage-mintpy-raw-"))
        try:
            mintpy_dir = tmp / "mintpy"
            _write_synthetic_short_span_mintpy(mintpy_dir, vel_std_m_yr=0.052)
            prev_png = tmp / "preview.png"
            map_png = tmp / "map3857.png"
            res = WORKER.mode_query_result(
                {
                    "mintpy_dir": str(mintpy_dir),
                    "preview_path": str(prev_png),
                    "map_overlay_path": str(map_png),
                    "min_spatial_coh": 0.0,
                    "max_velocity_std_mm_yr": 15.0,
                }
            )
            stats = res["stats"]
            self.assertEqual(stats["full_valid_pixels"], 80 * 80)
            self.assertEqual(stats["valid_pixel_count"], 80 * 80)
            self.assertEqual(stats["applied_min_spatial_coh"], 0.0)
            self.assertEqual(stats["applied_max_velocity_std_mm_yr"], 0.0)
            self.assertFalse(stats["filter_relaxed"])
            self.assertLess(stats["min_mm_yr"], -250.0)
            self.assertGreater(stats["max_mm_yr"], 120.0)
            self.assertGreaterEqual(stats["display_vabs_mm_yr"], 150.0)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    @unittest.skipUnless(HAS_HDF5_RENDER_STACK, "requires h5py, matplotlib, pyproj, and PIL")
    def test_default_040_mode_keeps_high_std_short_span_stack_and_full_qml_range(self):
        from PIL import Image

        tmp = Path(tempfile.mkdtemp(prefix="eostage-mintpy-default-"))
        try:
            mintpy_dir = tmp / "mintpy"
            _write_synthetic_short_span_mintpy(mintpy_dir, vel_std_m_yr=0.052)
            prev_png = tmp / "preview.png"
            map_png = tmp / "map3857.png"
            res = WORKER.mode_query_result(
                {
                    "mintpy_dir": str(mintpy_dir),
                    "preview_path": str(prev_png),
                    "map_overlay_path": str(map_png),
                }
            )
            stats = res["stats"]
            # Top 5 rows have coh=0.15 -> 75 * 80 = 6000 coherence-valid pixels all preserved
            self.assertEqual(stats["full_valid_pixels"], 75 * 80)
            self.assertEqual(stats["applied_min_spatial_coh"], 0.4)
            self.assertEqual(stats["applied_max_velocity_std_mm_yr"], 0.0)
            self.assertFalse(stats["filter_relaxed"])
            self.assertLess(stats["min_mm_yr"], -250.0)
            self.assertGreater(stats["max_mm_yr"], 120.0)
            self.assertIsNotNone(stats["p2_mm_yr"])
            self.assertIsNotNone(stats["p98_mm_yr"])
            self.assertGreaterEqual(stats["display_vabs_mm_yr"], 150.0)
            self.assertEqual(stats["display_vmin_mm_yr"], -stats["display_vabs_mm_yr"])
            self.assertEqual(stats["display_vmax_mm_yr"], stats["display_vabs_mm_yr"])

            rgba = np.asarray(Image.open(map_png).convert("RGBA"))
            opaque_ratio = float(np.count_nonzero(rgba[..., 3] > 0)) / float(rgba.shape[0] * rgba.shape[1])
            self.assertGreater(opaque_ratio, 0.70, f"Map overlay must not be blank (opaque_ratio={opaque_ratio:.3f})")
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    @unittest.skipUnless(HAS_HDF5_RENDER_STACK, "requires h5py, matplotlib, pyproj, and PIL")
    def test_explicit_max_vel_std_guard_bypasses_above_80pct_drop_but_honors_moderate_filter(self):
        tmp = Path(tempfile.mkdtemp(prefix="eostage-mintpy-guard-"))
        try:
            # Case A: short-span stack where std<=15 drops >80% of coherence-valid pixels -> bypass + warning
            mintpy_short = tmp / "mintpy_short"
            vstd_short = np.full((80, 80), 0.052, dtype=np.float32)
            vstd_short[10:25, 10:25] = 0.010  # only 225 / 6000 px pass std <= 15 (>96% dropped)
            _write_synthetic_short_span_mintpy(mintpy_short, vel_std_m_yr=vstd_short)
            res_short = WORKER.mode_query_result(
                {
                    "mintpy_dir": str(mintpy_short),
                    "preview_path": str(tmp / "prev_short.png"),
                    "map_overlay_path": str(tmp / "map_short.png"),
                    "min_spatial_coh": 0.40,
                    "max_velocity_std_mm_yr": 15.0,
                }
            )
            stats_short = res_short["stats"]
            self.assertEqual(stats_short["full_valid_pixels"], 75 * 80)
            self.assertEqual(stats_short["applied_max_velocity_std_mm_yr"], 0.0)
            self.assertTrue(stats_short["filter_relaxed"])
            self.assertEqual(
                stats_short["velocity_std_filter_warning"],
                "velocity_std_filter_bypassed_short_span",
            )
            self.assertEqual(stats_short["velocity_std_valid_pixels_before"], 75 * 80)
            self.assertEqual(stats_short["velocity_std_valid_pixels_after"], 225)

            # Case B: multi-year stack where std<=15 drops only 10% of pixels -> explicit filter is respected
            mintpy_long = tmp / "mintpy_long"
            vstd_long = np.full((80, 80), 0.005, dtype=np.float32)
            vstd_long[72:, :] = 0.040  # 8 * 80 = 640 / 6000 (~10.7%) dropped
            _write_synthetic_short_span_mintpy(mintpy_long, vel_std_m_yr=vstd_long)
            res_long = WORKER.mode_query_result(
                {
                    "mintpy_dir": str(mintpy_long),
                    "preview_path": str(tmp / "prev_long.png"),
                    "map_overlay_path": str(tmp / "map_long.png"),
                    "min_spatial_coh": 0.40,
                    "max_velocity_std_mm_yr": 15.0,
                }
            )
            stats_long = res_long["stats"]
            self.assertEqual(stats_long["full_valid_pixels"], 75 * 80 - 640)
            self.assertEqual(stats_long["applied_max_velocity_std_mm_yr"], 15.0)
            self.assertFalse(stats_long["filter_relaxed"])
            self.assertNotIn("velocity_std_filter_warning", stats_long)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
