# SPDX-License-Identifier: GPL-3.0-or-later
"""Cross-stack unit tests for Fabio Crameri v8.0.1 SSOT LUT & zero-anchored stretch."""

from __future__ import annotations

import importlib.util
import json
import sys
import unittest
from pathlib import Path

import numpy as np

REPO_ROOT = Path(__file__).resolve().parents[1]
SSOT_PATH = REPO_ROOT / "contracts" / "colormaps" / "crameri-v8.0.1.json"
WORKER_PATH = REPO_ROOT / "src-tauri" / "src" / "insar_mintpy_worker.py"


def _load_worker_module():
    spec = importlib.util.spec_from_file_location("insar_mintpy_worker_under_test", WORKER_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


WORKER = _load_worker_module()


class TestCrameriColormaps(unittest.TestCase):
    def test_ssot_loads_19_base_luts_and_reverses_deterministically(self) -> None:
        ssot = WORKER.load_crameri_ssot(SSOT_PATH)
        self.assertIsNotNone(ssot)
        assert ssot is not None
        self.assertEqual(ssot["source"]["version"], "8.0.1")
        self.assertEqual(ssot["source"]["doi"], "10.5281/zenodo.8409685")
        self.assertEqual(len(ssot["base_luts"]), 19)
        for name, entry in ssot["base_luts"].items():
            self.assertEqual(entry["samples"], 256, f"{name} must have 256 RGB stops")
            self.assertEqual(len(entry["rgb_hex"]), 256 * 3 * 2)
            arr = WORKER.get_crameri_lut(name, ssot_path=SSOT_PATH)
            arr_rev = WORKER.get_crameri_lut(f"{name}_r", ssot_path=SSOT_PATH)
            self.assertEqual(arr.shape, (256, 3))
            np.testing.assert_array_equal(arr[::-1], arr_rev)

    def test_diverging_polarities_match_red_negative_blue_positive_convention(self) -> None:
        # roma, vik_r, and berlin_r must strictly map negative -> red and positive -> blue.
        for cmap_id in ("roma", "vik_r", "berlin_r"):
            lut = WORKER.get_crameri_lut(cmap_id, ssot_path=SSOT_PATH)
            neg_r, _, neg_b = [int(x) for x in lut[0]]
            pos_r, _, pos_b = [int(x) for x in lut[255]]
            self.assertGreater(neg_r, neg_b, f"{cmap_id} negative end must be red-dominant")
            self.assertGreater(pos_b, pos_r, f"{cmap_id} positive end must be blue-dominant")

        # broc_r, cork_r, bam are diverging presets anchored at zero.
        for cmap_id in ("roma", "vik_r", "broc_r", "cork_r", "bam", "berlin_r"):
            self.assertTrue(
                WORKER.is_zero_anchored_colormap(cmap_id, ssot_path=SSOT_PATH),
                f"{cmap_id} must be zero-anchored",
            )

    def test_legacy_alias_mapping(self) -> None:
        expected = {
            "rdbu_r": "vik_r",
            "RdBu_r": "vik_r",
            "redblue": "vik_r",
            "turbo_r": "roma",
            "jet_r": "roma",
            "rainbow": "roma",
            "viridis": "batlow",
            "twilight_shifted": "romaO",
            "hsv": "romaO",
            "hydro": "oslo",
            "": "roma",
            None: "roma",
        }
        for raw, canonical in expected.items():
            got, _ = WORKER.normalize_velocity_colormap(raw, ssot_path=SSOT_PATH)
            self.assertEqual(got, canonical, f"alias {raw!r} -> expected {canonical!r}, got {got!r}")

    def test_asymmetric_zero_anchored_stretch_pins_zero_at_exact_midpoint(self) -> None:
        vals = np.array([-120.0, -60.0, 0.0, 10.0, 20.0], dtype=np.float64)
        u = WORKER.zero_anchored_normalize(vals, vmin=-120.0, vmax=20.0, zero_anchored=True)
        np.testing.assert_allclose(u, [0.0, 0.25, 0.5, 0.75, 1.0], atol=1e-12)

        # Verify rendered RGBA at 0.0 matches exact midpoint of vik_r LUT (index 127.5).
        valid = np.ones_like(vals, dtype=bool)
        rgba = WORKER.render_velocity_rgba(
            vals,
            valid,
            vabs=120.0,
            colormap="vik_r",
            vmin=-120.0,
            vmax=20.0,
            stretch_mode="asymmetric",
            ssot_path=SSOT_PATH,
        )
        lut = WORKER.get_crameri_lut("vik_r", ssot_path=SSOT_PATH)
        expected_mid = WORKER.sample_lut_rgb(lut, np.array([0.5]))[0]
        got_mid = np.floor(rgba[2, :3] * 255.0 + 0.5).astype(np.uint8)
        np.testing.assert_array_equal(got_mid, expected_mid)
        np.testing.assert_allclose(rgba[:, 3], 1.0)

    def test_continuous_gradient_no_dead_zone_and_no_two_sigma_alpha_cutout(self) -> None:
        # Small non-zero values near zero must remain opaque and smoothly graded.
        vals = np.array([-2.0, -0.5, 0.0, 0.5, 2.0, np.nan], dtype=np.float64)
        valid = np.array([True, True, True, True, True, False], dtype=bool)
        rgba = WORKER.render_velocity_rgba(
            vals,
            valid,
            vabs=20.0,
            colormap="roma",
            ssot_path=SSOT_PATH,
        )
        # All valid pixels (including 0.0 and +/-0.5 mm/yr) stay strictly opaque (alpha=1.0).
        np.testing.assert_allclose(rgba[:5, 3], 1.0)
        # Only invalid/NaN pixel is transparent.
        self.assertEqual(float(rgba[5, 3]), 0.0)
        # Neighboring values around 0 produce distinct RGB values (no flat dead-zone).
        rgb_u8 = np.floor(rgba[:5, :3] * 255.0 + 0.5).astype(np.uint8)
        self.assertFalse(np.array_equal(rgb_u8[0], rgb_u8[2]))
        self.assertFalse(np.array_equal(rgb_u8[2], rgb_u8[4]))

    def test_robust_bounds_estimator_handles_localized_bowl_weak_signal_and_noise_floor(self) -> None:
        # 1. Localized subsidence bowl (1% of pixels at -80 mm/yr, 99% background +/- 1 mm/yr)
        bg = np.sin(np.arange(9900, dtype=np.float64)) * 1.0
        bowl = np.full(100, -80.0, dtype=np.float64)
        est_bowl = WORKER.estimate_robust_insar_bounds(np.concatenate([bg, bowl]), kind="velocity")
        self.assertGreaterEqual(est_bowl["vabs_auto"], 75.0)
        self.assertLessEqual(est_bowl["vabs_auto"], 100.0)

        # 2. Weak tectonic signal (4 mm/yr patch over +/-0.4 mm/yr background) should NOT be forced to 10 mm/yr
        weak_bg = np.sin(np.arange(1800, dtype=np.float64)) * 0.4
        weak_sig = np.linspace(2.5, 4.0, 200, dtype=np.float64)
        est_weak = WORKER.estimate_robust_insar_bounds(np.concatenate([weak_bg, weak_sig]), kind="velocity")
        self.assertGreaterEqual(est_weak["vabs_auto"], 4.0)
        self.assertLessEqual(est_weak["vabs_auto"], 6.0)

        # 3. Pure sub-mm noise hits the 2.0 mm/yr physical noise floor
        noise = np.sin(np.arange(1000, dtype=np.float64)) * 0.3
        est_noise = WORKER.estimate_robust_insar_bounds(noise, kind="velocity")
        self.assertAlmostEqual(est_noise["vabs_auto"], 2.0, places=6)

    def test_exact_rgb_parity_with_ssot_endpoints_and_quarter_stops(self) -> None:
        raw = json.loads(SSOT_PATH.read_text(encoding="utf-8"))
        roma_raw = np.frombuffer(
            bytes.fromhex(raw["base_luts"]["roma"]["rgb_hex"]),
            dtype=np.uint8,
        ).reshape((256, 3))
        lut = WORKER.get_crameri_lut("roma", ssot_path=SSOT_PATH)
        np.testing.assert_array_equal(lut, roma_raw)

        # Exact Rust f64::round() parity at u = 0.0, 0.25, 0.5, 0.75, 1.0
        for u_val in (0.0, 0.25, 0.5, 0.75, 1.0):
            pos = u_val * 255.0
            lo = int(np.floor(pos))
            hi = min(lo + 1, 255)
            frac = pos - lo
            expected = np.array(
                [
                    int(np.floor(float(roma_raw[lo, c]) * (1.0 - frac) + float(roma_raw[hi, c]) * frac + 0.5))
                    for c in range(3)
                ],
                dtype=np.uint8,
            )
            got = WORKER.sample_lut_rgb(lut, np.array([u_val]))[0]
            np.testing.assert_array_equal(got, expected)

    def test_deleted_cwd_does_not_crash_ssot_loading_or_rendering(self) -> None:
        import os
        import tempfile

        orig_cwd = os.getcwd()
        td = tempfile.TemporaryDirectory()
        try:
            os.chdir(td.name)
            td.cleanup()
            ssot = WORKER.load_crameri_ssot(SSOT_PATH)
            self.assertIsNotNone(ssot)
            vals = np.array([[-15.0, 0.0, 15.0]], dtype=np.float64)
            valid = np.ones((1, 3), dtype=bool)
            rgba = WORKER.render_velocity_rgba(
                vals, valid, vabs=15.0, colormap="vik_r", ssot_path=SSOT_PATH
            )
            self.assertEqual(rgba.shape, (1, 3, 4))
            self.assertGreater(float(rgba[0, 0, 0]), float(rgba[0, 0, 2]))
            self.assertGreater(float(rgba[0, 2, 2]), float(rgba[0, 2, 0]))
        finally:
            os.chdir(orig_cwd)

    def test_ssot_missing_fallback_aliases_canonical_polarity_and_reversals(self) -> None:
        from unittest import mock

        with mock.patch.object(WORKER, "load_crameri_ssot", return_value=None):
            # All 13 legacy aliases match SSOT 100%
            expected_aliases = {
                "rdbu_r": "vik_r",
                "rdbu": "vik_r",
                "redblue": "vik_r",
                "turbo_r": "roma",
                "turbo": "roma",
                "jet_r": "roma",
                "jet": "roma",
                "rainbow": "roma",
                "viridis": "batlow",
                "twilight_shifted": "romaO",
                "twilight": "romaO",
                "hsv": "romaO",
                "hydro": "oslo",
            }
            for raw, canonical in expected_aliases.items():
                got, _ = WORKER.normalize_velocity_colormap(raw)
                self.assertEqual(got, canonical, f"fallback alias {raw!r} -> {canonical!r}, got {got!r}")

            # Case-preserving 19 canonical bases + generic _r suffix
            for name in ("romaO", "batlowW", "bamO", "brocO", "oleron", "bukavu", "fes"):
                got, _ = WORKER.normalize_velocity_colormap(name.lower())
                self.assertEqual(got, name)
                got_r, _ = WORKER.normalize_velocity_colormap(f"{name.lower()}_r")
                self.assertEqual(got_r, f"{name}_r")

            # Zero-anchored set includes oleron, bukavu, fes
            for base in ("roma", "vik_r", "berlin_r", "broc_r", "cork_r", "bam", "oleron", "bukavu", "fes"):
                self.assertTrue(WORKER.is_zero_anchored_colormap(base))

            # Diverging fallback polarity & exact _r reversal (requires matplotlib)
            if importlib.util.find_spec("matplotlib") is not None:
                for cmap_id in ("roma", "vik_r", "berlin_r"):
                    lut = WORKER.get_crameri_lut(cmap_id)
                    self.assertGreater(int(lut[0, 0]), int(lut[0, 2]), f"{cmap_id} neg must be red")
                    self.assertGreater(int(lut[255, 2]), int(lut[255, 0]), f"{cmap_id} pos must be blue")

                roma_lut = WORKER.get_crameri_lut("roma")
                roma_r_lut = WORKER.get_crameri_lut("roma_r")
                np.testing.assert_array_equal(roma_lut[::-1], roma_r_lut)

                vik_lut = WORKER.get_crameri_lut("vik")
                vik_r_lut = WORKER.get_crameri_lut("vik_r")
                np.testing.assert_array_equal(vik_lut[::-1], vik_r_lut)
                self.assertGreater(int(vik_lut[0, 2]), int(vik_lut[0, 0]))  # vik unreversed: neg=blue
                self.assertGreater(int(vik_r_lut[0, 0]), int(vik_r_lut[0, 2]))  # vik_r: neg=red

                # Cyclic fallback uses twilight_shifted (endpoints wrap cleanly) and supports _r
                romao_lut = WORKER.get_crameri_lut("romaO")
                romao_r_lut = WORKER.get_crameri_lut("romaO_r")
                np.testing.assert_allclose(romao_lut[0].astype(int), romao_lut[255].astype(int), atol=2)
                np.testing.assert_array_equal(romao_lut[::-1], romao_r_lut)


if __name__ == "__main__":
    unittest.main()
