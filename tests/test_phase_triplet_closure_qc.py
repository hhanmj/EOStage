#!/usr/bin/env python3
"""Deterministic unit tests for wrapped phase triplet closure QC in insar_mintpy_worker.py."""
from __future__ import annotations

import importlib.util
import math
import unittest
from pathlib import Path

try:
    import numpy as np
except ImportError:  # pragma: no cover
    np = None  # type: ignore[assignment]


WORKER_PATH = Path(__file__).resolve().parents[1] / "src-tauri" / "src" / "insar_mintpy_worker.py"
SPEC = importlib.util.spec_from_file_location("insar_mintpy_worker", WORKER_PATH)
assert SPEC is not None and SPEC.loader is not None
WORKER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WORKER)


def _grid(h: int, w: int, crs: str = "EPSG:4326") -> dict:
    return {
        "height": h,
        "width": w,
        "crs": crs,
        "geotransform": [100.0, 0.001, 0.0, 30.0, 0.0, -0.001],
    }


@unittest.skipIf(np is None, "numpy is required to run wrapped phase triplet closure tests")
class WrappedPhaseTripletClosureTests(unittest.TestCase):
    def test_zero_closure_and_wrapped_2pi_consistency_pass(self) -> None:
        g = _grid(16, 16)  # 256 valid pixels > 100
        coh = np.full((16, 16), 0.85, dtype=np.float64)
        # Wrapped phases: phi_ab = 2.0, phi_bc = 2.0, phi_ac = wrap(4.0) = 4.0 - 2*pi
        pairs = [
            {
                "pair_id": "20250101_20250113",
                "reference_date": "20250101",
                "secondary_date": "20250113",
                "grid": g,
                "phase": np.full((16, 16), 2.0, dtype=np.float64),
                "coherence": coh,
            },
            {
                "pair_id": "20250113_20250125",
                "reference_date": "20250113",
                "secondary_date": "20250125",
                "grid": g,
                "phase": np.full((16, 16), 2.0, dtype=np.float64),
                "coherence": coh,
            },
            {
                "pair_id": "20250101_20250125",
                "reference_date": "20250101",
                "secondary_date": "20250125",
                "grid": g,
                "phase": np.full((16, 16), 4.0 - 2.0 * math.pi, dtype=np.float64),
                "coherence": coh,
            },
        ]
        res = WORKER.compute_wrapped_phase_triplet_closure_arrays(pairs, is_unwrapped=False)
        self.assertEqual(res["triplets_found"], 1)
        self.assertEqual(res["triplets_evaluated"], 1)
        self.assertEqual(res["phase_closure_valid_pixels"], 256)
        self.assertFalse(res["exceeds_threshold"])
        self.assertLess(res["phase_closure_median_rad"], 1e-6)
        self.assertEqual(res["bad_pair_rankings"], [])

    def test_injected_non_closure_and_2pi_bad_pair_caught_and_ranked_first(self) -> None:
        g = _grid(12, 12)  # 144 valid pixels > 100
        coh = np.full((12, 12), 0.78, dtype=np.float64)

        def mk(pid: str, d1: str, d2: str, val: float) -> dict:
            return {
                "pair_id": pid,
                "reference_date": d1,
                "secondary_date": d2,
                "grid": g,
                "phase": np.full((12, 12), val, dtype=np.float64),
                "coherence": coh,
            }

        # Inject +1.40 rad non-closure ONLY into 20250101_20250113
        pairs_non_closure = [
            mk("20250101_20250113", "20250101", "20250113", 0.40 + 1.40),
            mk("20250113_20250125", "20250113", "20250125", 0.50),
            mk("20250125_20250206", "20250125", "20250206", 0.60),
            mk("20250101_20250125", "20250101", "20250125", 0.90),
            mk("20250113_20250206", "20250113", "20250206", 1.10),
            mk("20250101_20250206", "20250101", "20250206", 1.50),
        ]
        res = WORKER.compute_wrapped_phase_triplet_closure_arrays(
            pairs_non_closure, is_unwrapped=False
        )
        self.assertEqual(res["triplets_found"], 4)
        self.assertEqual(res["triplets_evaluated"], 4)
        self.assertTrue(res["exceeds_threshold"])
        self.assertAlmostEqual(res["max_triplet_closure_median_rad"], 1.40, places=4)
        self.assertEqual(res["bad_pair_rankings"][0]["pair_id"], "20250101_20250113")
        self.assertEqual(res["bad_pair_rankings"][0]["high_closure_triplet_count"], 2)
        self.assertAlmostEqual(res["bad_pair_rankings"][0]["high_closure_fraction"], 1.0, places=5)

        # Inject pure +2*pi unwrapping error ONLY into unwrapped 20250101_20250113
        pairs_2pi = [
            mk("20250101_20250113", "20250101", "20250113", 0.40 + 2.0 * math.pi),
            mk("20250113_20250125", "20250113", "20250125", 0.50),
            mk("20250125_20250206", "20250125", "20250206", 0.60),
            mk("20250101_20250125", "20250101", "20250125", 0.90),
            mk("20250113_20250206", "20250113", "20250206", 1.10),
            mk("20250101_20250206", "20250101", "20250206", 1.50),
        ]
        res_2pi = WORKER.compute_wrapped_phase_triplet_closure_arrays(
            pairs_2pi, is_unwrapped=True
        )
        self.assertTrue(res_2pi["exceeds_threshold"])
        self.assertEqual(res_2pi["unwrapped_2pi_anomaly_triplets"], 2)
        self.assertEqual(res_2pi["bad_pair_rankings"][0]["pair_id"], "20250101_20250113")
        self.assertEqual(res_2pi["bad_pair_rankings"][0]["high_closure_triplet_count"], 2)

    def test_low_valid_pixels_guarded_and_crs_mismatch_rejected(self) -> None:
        g = _grid(12, 12)
        coh = np.full((12, 12), 0.30, dtype=np.float64)
        coh.ravel()[:100] = 0.85  # exactly 100 pixels > 0.3 (strictly > 100 required)
        pairs = [
            {
                "pair_id": "A_B",
                "reference_date": "20250101",
                "secondary_date": "20250113",
                "grid": g,
                "phase": np.full((12, 12), 1.9, dtype=np.float64),
                "coherence": coh,
            },
            {
                "pair_id": "B_C",
                "reference_date": "20250113",
                "secondary_date": "20250125",
                "grid": g,
                "phase": np.zeros((12, 12), dtype=np.float64),
                "coherence": coh,
            },
            {
                "pair_id": "A_C",
                "reference_date": "20250101",
                "secondary_date": "20250125",
                "grid": g,
                "phase": np.zeros((12, 12), dtype=np.float64),
                "coherence": coh,
            },
        ]
        res = WORKER.compute_wrapped_phase_triplet_closure_arrays(pairs)
        self.assertEqual(res["triplets_found"], 1)
        self.assertEqual(res["triplets_evaluated"], 0)
        self.assertEqual(res["triplets_skipped_low_pixels"], 1)
        self.assertEqual(res["phase_closure_valid_pixels"], 100)
        self.assertIsNone(res["phase_closure_median_rad"])
        self.assertFalse(res["exceeds_threshold"])

        # Strict CRS mismatch must fail closed with WorkerError
        pairs_mismatch = [pairs[0], {**pairs[1], "grid": _grid(12, 12, crs="EPSG:32648")}]
        with self.assertRaises(WORKER.WorkerError) as ctx:
            WORKER.compute_wrapped_phase_triplet_closure_arrays(pairs_mismatch)
        self.assertEqual(ctx.exception.code, "PHASE_CLOSURE_GRID_MISMATCH")

        # Float32 exact 0.3 coherence must be masked out (strictly > 0.3) matching Rust
        coh_f32 = np.full((12, 12), np.float32(0.3), dtype=np.float32)
        pairs_f32 = [{**p, "coherence": coh_f32} for p in pairs]
        res_f32 = WORKER.compute_wrapped_phase_triplet_closure_arrays(pairs_f32)
        self.assertEqual(res_f32["triplets_evaluated"], 0)
        self.assertEqual(res_f32["phase_closure_valid_pixels"], 0)

        # Missing mintpy_dir in mode_phase_closure_qc must raise structured WorkerError
        with self.assertRaises(WORKER.WorkerError) as cfg_ctx:
            WORKER.mode_phase_closure_qc({})
        self.assertEqual(cfg_ctx.exception.code, "PHASE_CLOSURE_INVALID_CONFIG")


if __name__ == "__main__":
    unittest.main()
