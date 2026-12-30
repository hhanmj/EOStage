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

try:
    import h5py
except ImportError:  # pragma: no cover
    h5py = None  # type: ignore[assignment]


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

    def test_per_triplet_rereferencing_cancels_seed_offsets_with_disjoint_global_masks(self) -> None:
        g = _grid(20, 20)  # 400 px: top 200 and bottom 200 disjoint coherence regions
        coh_top = np.full((20, 20), 0.10, dtype=np.float32)
        coh_top[:10, :] = 0.85
        coh_bot = np.full((20, 20), 0.10, dtype=np.float32)
        coh_bot[10:, :] = 0.85
        coh_all = np.full((20, 20), 0.85, dtype=np.float32)

        def mk(pid: str, d1: str, d2: str, val: float, coh: "np.ndarray") -> dict:
            return {
                "pair_id": pid,
                "reference_date": d1,
                "secondary_date": d2,
                "grid": g,
                "phase": np.full((20, 20), val, dtype=np.float64),
                "coherence": coh,
                "is_unwrapped": True,
                "globally_referenced": False,
            }

        # Arbitrary non-2*pi per-pair seed constants + disjoint coherence (no global ref pixel)
        pairs = [
            mk("0_1", "20250101", "20250113", 0.20 + 1.13, coh_top),
            mk("1_2", "20250113", "20250125", 0.35 - 0.61, coh_all),
            mk("0_2", "20250101", "20250125", 0.55 - 1.25, coh_all),
            mk("2_3", "20250125", "20250206", 0.40 + 0.88, coh_bot),
            mk("1_3", "20250113", "20250206", 0.75 + 2.04, coh_bot),
            mk("0_3", "20250101", "20250206", 0.95 - 0.91, coh_bot),
        ]
        res = WORKER.compute_wrapped_phase_triplet_closure_arrays(
            pairs, is_unwrapped=True, rereference_unwrapped=True
        )
        self.assertGreaterEqual(res["triplets_evaluated"], 3)
        self.assertFalse(res["exceeds_threshold"])
        self.assertLess(res["phase_closure_median_rad"], 1e-5)

    def test_pre_inversion_qc_degrades_gracefully_without_crashing_invert_network(self) -> None:
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir = Path(tmp) / "mintpy"
            (mintpy_dir / "inputs").mkdir(parents=True)
            # Corrupt/non-HDF5 ifgramStack.h5 or missing datasets triggers WorkerError inside
            # compute_ifgram_stack_phase_closure_qc; verify run_pre_inversion_phase_closure_qc
            # degrades gracefully when fail_on_anomaly=False.
            orig_fn = WORKER.compute_ifgram_stack_phase_closure_qc

            def _fake_budget_err(_path: Path) -> dict:
                raise WORKER.WorkerError("PHASE_CLOSURE_MEMORY_BUDGET_EXCEEDED", "synthetic budget")

            (mintpy_dir / "inputs" / "ifgramStack.h5").write_bytes(b"placeholder")
            WORKER.compute_ifgram_stack_phase_closure_qc = _fake_budget_err
            try:
                res = WORKER.run_pre_inversion_phase_closure_qc(
                    mintpy_dir, fail_on_anomaly=False
                )
            finally:
                WORKER.compute_ifgram_stack_phase_closure_qc = orig_fn

            self.assertIsNotNone(res)
            self.assertTrue(res["skipped"])
            self.assertEqual(res["skip_code"], "PHASE_CLOSURE_MEMORY_BUDGET_EXCEEDED")
            self.assertFalse(res["exceeds_threshold"])
            self.assertTrue((mintpy_dir / ".eostage" / "phase_closure_qc.json").is_file())

    def test_ifgram_stack_h5_partial_nan_ref_yx_and_corrected_unwrap_precedence(self) -> None:
        import sys
        import tempfile
        import types

        with tempfile.TemporaryDirectory() as tmp:
            h5_path = Path(tmp) / "ifgramStack.h5"
            h, w = 20, 20
            coh = np.full((3, h, w), 0.85, dtype=np.float32)
            # Raw unwrapPhase has a huge error; corrected unwrapPhase_bridging_phaseClosure is clean
            # (with arbitrary per-pair seed offsets + NaN at REF_Y=0, REF_X=0 on pair 0 ONLY!).
            unw_raw = np.zeros((3, h, w), dtype=np.float32)
            unw_raw[0, :, :] = 1.80  # corrupted raw
            unw_corr = np.zeros((3, h, w), dtype=np.float32)
            unw_corr[0, :, :] = 0.25 + 1.17
            unw_corr[1, :, :] = 0.40 - 0.83
            unw_corr[2, :, :] = 0.65 + 2.09
            unw_corr[0, 0, 0] = np.nan  # REF_Y/REF_X is NaN on edge 0 only!
            dates_arr = np.array(
                [
                    [b"20250101", b"20250113"],
                    [b"20250113", b"20250125"],
                    [b"20250101", b"20250125"],
                ]
            )
            drop_arr = np.array([True, True, True])
            attrs = {
                "EPSG": "4326",
                "X_FIRST": "100.0",
                "Y_FIRST": "30.0",
                "X_STEP": "0.001",
                "Y_STEP": "-0.001",
                "REF_Y": "0",
                "REF_X": "0",
            }

            if h5py is not None:
                with h5py.File(h5_path, "w") as h5:
                    for k, v in attrs.items():
                        h5.attrs[k] = v
                    h5.create_dataset("date", data=dates_arr)
                    h5.create_dataset("dropIfgram", data=drop_arr)
                    h5.create_dataset("unwrapPhase", data=unw_raw)
                    h5.create_dataset("unwrapPhase_bridging_phaseClosure", data=unw_corr)
                    h5.create_dataset("coherence", data=coh)
                res = WORKER.compute_ifgram_stack_phase_closure_qc(h5_path)
            else:
                h5_path.write_bytes(b"fake-h5")
                datasets = {
                    "date": dates_arr,
                    "dropIfgram": drop_arr,
                    "unwrapPhase": unw_raw,
                    "unwrapPhase_bridging_phaseClosure": unw_corr,
                    "coherence": coh,
                }

                class _FakeH5File:
                    def __init__(self, _p: Path, _m: str = "r") -> None:
                        self.attrs = attrs

                    def __enter__(self) -> "_FakeH5File":
                        return self

                    def __exit__(self, *_a: object) -> None:
                        return None

                    def __contains__(self, key: str) -> bool:
                        return key in datasets

                    def __getitem__(self, key: str) -> "np.ndarray":
                        return datasets[key]

                fake_mod = types.ModuleType("h5py")
                fake_mod.File = _FakeH5File  # type: ignore[attr-defined]
                prev = sys.modules.get("h5py")
                sys.modules["h5py"] = fake_mod
                try:
                    res = WORKER.compute_ifgram_stack_phase_closure_qc(h5_path)
                finally:
                    if prev is None:
                        sys.modules.pop("h5py", None)
                    else:
                        sys.modules["h5py"] = prev

            self.assertEqual(res["unwrap_dataset"], "unwrapPhase_bridging_phaseClosure")
            self.assertEqual(res["triplets_evaluated"], 1)
            self.assertEqual(res["spatial_stride"], 1)
            self.assertFalse(res["exceeds_threshold"])
            self.assertLess(res["phase_closure_median_rad"], 1e-5)
            self.assertEqual(res["bad_pair_rankings"], [])

    def test_active_unwrap_method_from_cfg_ignores_stale_corrected_datasets(self) -> None:
        import contextlib
        import sys
        import tempfile
        import types

        with tempfile.TemporaryDirectory() as tmp:
            mintpy_dir = Path(tmp) / "mintpy"
            (mintpy_dir / "inputs").mkdir(parents=True)
            h5_path = mintpy_dir / "inputs" / "ifgramStack.h5"
            h, w = 20, 20
            coh = np.full((3, h, w), 0.85, dtype=np.float32)

            # Stale unwrapPhase_bridging_phaseClosure has a large non-uniform closure anomaly.
            unw_stale = np.zeros((3, h, w), dtype=np.float32)
            unw_stale[0, 2:, :] = 1.80

            # Active unwrapPhase_bridging is clean (zero closure residual everywhere).
            unw_bridging = np.zeros((3, h, w), dtype=np.float32)
            unw_bridging[0, :, :] = 0.25
            unw_bridging[1, :, :] = 0.40
            unw_bridging[2, :, :] = 0.65

            # Raw unwrapPhase has its own distinct non-uniform closure anomaly.
            unw_raw = np.zeros((3, h, w), dtype=np.float32)
            unw_raw[0, 2:, :] = 1.50

            dates_arr = np.array(
                [
                    [b"20250101", b"20250113"],
                    [b"20250113", b"20250125"],
                    [b"20250101", b"20250125"],
                ]
            )
            drop_arr = np.array([True, True, True])
            attrs = {
                "EPSG": "4326",
                "X_FIRST": "100.0",
                "Y_FIRST": "30.0",
                "X_STEP": "0.001",
                "Y_STEP": "-0.001",
                "REF_Y": "0",
                "REF_X": "0",
            }

            cfg_bridging = mintpy_dir / "smallbaselineApp_bridging.cfg"
            cfg_bridging.write_text("mintpy.unwrapError.method = bridging\n", encoding="utf-8")
            cfg_no = mintpy_dir / "smallbaselineApp_no.cfg"
            cfg_no.write_text("mintpy.unwrapError.method = no\n", encoding="utf-8")

            @contextlib.contextmanager
            def _h5_env():
                if h5py is not None:
                    with h5py.File(h5_path, "w") as h5:
                        for k, v in attrs.items():
                            h5.attrs[k] = v
                        h5.create_dataset("date", data=dates_arr)
                        h5.create_dataset("dropIfgram", data=drop_arr)
                        h5.create_dataset("unwrapPhase", data=unw_raw)
                        h5.create_dataset("unwrapPhase_bridging", data=unw_bridging)
                        h5.create_dataset("unwrapPhase_bridging_phaseClosure", data=unw_stale)
                        h5.create_dataset("coherence", data=coh)
                    yield
                else:
                    h5_path.write_bytes(b"fake-h5")
                    datasets = {
                        "date": dates_arr,
                        "dropIfgram": drop_arr,
                        "unwrapPhase": unw_raw,
                        "unwrapPhase_bridging": unw_bridging,
                        "unwrapPhase_bridging_phaseClosure": unw_stale,
                        "coherence": coh,
                    }

                    class _FakeH5File:
                        def __init__(self, _p: Path, _m: str = "r") -> None:
                            self.attrs = attrs

                        def __enter__(self) -> "_FakeH5File":
                            return self

                        def __exit__(self, *_a: object) -> None:
                            return None

                        def __contains__(self, key: str) -> bool:
                            return key in datasets

                        def __getitem__(self, key: str) -> "np.ndarray":
                            return datasets[key]

                    fake_mod = types.ModuleType("h5py")
                    fake_mod.File = _FakeH5File  # type: ignore[attr-defined]
                    prev = sys.modules.get("h5py")
                    sys.modules["h5py"] = fake_mod
                    try:
                        yield
                    finally:
                        if prev is None:
                            sys.modules.pop("h5py", None)
                        else:
                            sys.modules["h5py"] = prev

            with _h5_env():
                # 1. method = bridging must inspect ONLY unwrapPhase_bridging and pass even with fail_on_anomaly=True.
                res_bridging = WORKER.run_pre_inversion_phase_closure_qc(
                    mintpy_dir,
                    fail_on_anomaly=True,
                    cfg_path=cfg_bridging,
                )
                self.assertIsNotNone(res_bridging)
                self.assertEqual(res_bridging["unwrap_dataset"], "unwrapPhase_bridging")
                self.assertFalse(res_bridging["exceeds_threshold"])
                self.assertLess(res_bridging["phase_closure_median_rad"], 1e-5)

                # 2. method = no must inspect ONLY unwrapPhase (ignoring both stale corrected datasets).
                res_no = WORKER.compute_ifgram_stack_phase_closure_qc(
                    h5_path,
                    cfg_path=cfg_no,
                )
                self.assertEqual(res_no["unwrap_dataset"], "unwrapPhase")
                self.assertTrue(res_no["exceeds_threshold"])
                self.assertAlmostEqual(res_no["phase_closure_median_rad"], 1.50, places=2)

                with self.assertRaises(WORKER.WorkerError) as cm:
                    WORKER.run_pre_inversion_phase_closure_qc(
                        mintpy_dir,
                        fail_on_anomaly=True,
                        cfg_path=cfg_no,
                    )
                self.assertEqual(cm.exception.code, "MINTPY_PHASE_CLOSURE_ANOMALY")

                # 3. Without cfg_path / unwrap_error_method, fallback still uses precedence.
                res_fallback = WORKER.compute_ifgram_stack_phase_closure_qc(h5_path)
                self.assertEqual(
                    res_fallback["unwrap_dataset"],
                    "unwrapPhase_bridging_phaseClosure",
                )
                self.assertTrue(res_fallback["exceeds_threshold"])


if __name__ == "__main__":
    unittest.main()
