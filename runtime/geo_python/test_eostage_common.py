#!/usr/bin/env python3
"""Unit tests for runtime/geo_python/_eostage_common.py (pure Python stdlib)."""

from __future__ import annotations

import json
import os
import random
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _eostage_common as common  # noqa: E402


class EostageCommonTests(unittest.TestCase):
    def test_offline_environment_validation_and_remote_path_rejection(self) -> None:
        with mock.patch.dict(os.environ, {"PROJ_NETWORK": "ON"}, clear=False):
            with self.assertRaises(common.OfflineContractViolation):
                common.assert_offline_environment()

        with mock.patch.dict(
            os.environ,
            {"PROJ_NETWORK": "OFF", "CPL_VSIL_CURL_ALLOWED_EXTENSIONS": ".tif"},
            clear=False,
        ):
            with self.assertRaises(common.OfflineContractViolation):
                common.assert_offline_environment()

        with mock.patch.dict(os.environ, {}, clear=True):
            snap = common.assert_offline_environment()
            self.assertEqual(snap["PROJ_NETWORK"], "OFF")
            self.assertEqual(snap["CPL_VSIL_CURL_ALLOWED_EXTENSIONS"], "NONE")
            self.assertEqual(snap["GDAL_DISABLE_READDIR_ON_OPEN"], "EMPTY_DIR")
            self.assertEqual(snap["NO_PROXY"], "*")

        bad_uris = [
            "/vsicurl/" + "https" + "://invalid.test/scene.tif",
            "/vsis3/bucket/key.tif",
            "/vsizip/archive.zip/file.tif",
            "https" + "://invalid.test/data.csv",
            "http" + "://localhost/data.csv",
            "s3" + "://bucket/data.tif",
            "file" + ":///tmp/data.tif",
            "bad\x00path.tif",
        ]
        for bad_uri in bad_uris:
            with self.assertRaises(common.OfflineContractViolation):
                common.reject_remote_or_vsi_path(bad_uri)

    def test_determinism_and_chunk_budget_clamping(self) -> None:
        with mock.patch.dict(
            os.environ,
            {"EOSTAGE_RANDOM_SEED": "1337", "EOSTAGE_MAX_THREADS": "2"},
            clear=False,
        ):
            seed = common.init_determinism()
            self.assertEqual(seed, 1337)
            seq1 = [random.random() for _ in range(5)]
            common.init_determinism(1337)
            seq2 = [random.random() for _ in range(5)]
            self.assertEqual(seq1, seq2)
            self.assertEqual(os.environ["OPENBLAS_NUM_THREADS"], "2")
            self.assertEqual(os.environ["OMP_NUM_THREADS"], "2")

        with mock.patch.dict(os.environ, {"EOSTAGE_MAX_MEMORY_MB": "512"}, clear=False):
            # 10% of 512 = 51 MiB
            self.assertEqual(common.recommended_chunk_bytes(), 51 * 1024 * 1024)

        with mock.patch.dict(os.environ, {"EOSTAGE_MAX_MEMORY_MB": "64"}, clear=False):
            # Clamped to 16 MiB floor
            self.assertEqual(common.recommended_chunk_bytes(), 16 * 1024 * 1024)

        with mock.patch.dict(os.environ, {"EOSTAGE_MAX_MEMORY_MB": "16384"}, clear=False):
            # Clamped to 128 MiB ceiling
            self.assertEqual(common.recommended_chunk_bytes(), 128 * 1024 * 1024)

    def test_zone_r_zone_w_zone_f_and_symlink_escape_confinement(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            zone_r = base / "zone_r"
            zone_w = base / "scratch" / "outputs"
            scratch = base / "scratch"
            outside = base / "outside"
            zone_f = base / ".eostage"
            runs_dir = scratch / ".runs" / "run-1"
            for d in (zone_r, zone_w, outside, zone_f, runs_dir):
                d.mkdir(parents=True, exist_ok=True)

            valid_input = zone_r / "dem.tif"
            valid_input.write_bytes(b"dem-data")
            outside_secret = outside / "secret.txt"
            outside_secret.write_text("secret", encoding="utf-8")
            lineage_file = zone_f / "lineage.jsonl"
            lineage_file.write_text("{}\n", encoding="utf-8")

            # Symlink inside Zone-R pointing outside Zone-R
            escape_link_r = zone_r / "escape_link.tif"
            escape_link_r.symlink_to(outside_secret)

            # Symlink inside Zone-W pointing to Zone-R
            escape_link_w = zone_w / "link_to_r"
            escape_link_w.symlink_to(zone_r)

            env = {
                "EOSTAGE_WORKSPACE_SCRATCH": str(scratch),
                "EOSTAGE_OUTPUTS_DIR": str(zone_w),
                "EOSTAGE_MOUNTS_JSON": json.dumps({"raw": str(zone_r)}),
                "EOSTAGE_ALLOWED_READ_ROOTS_JSON": json.dumps([str(zone_r)]),
                "EOSTAGE_FORBIDDEN_PATHS_JSON": json.dumps([str(zone_f)]),
            }
            with mock.patch.dict(os.environ, env, clear=False):
                # Valid Zone-R resolution by alias and by path
                self.assertEqual(common.resolve_zone_r_input("raw/dem.tif"), valid_input)
                self.assertEqual(common.resolve_zone_r_input(valid_input), valid_input)

                # Symlink escape from Zone-R must fail closed
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_r_input("raw/escape_link.tif")

                # Outside file must fail closed
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_r_input(outside_secret)

                # Zone-F read must fail closed
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_r_input(lineage_file)

                # Valid Zone-W relative output
                out_file = common.resolve_zone_w_output("sub/result.json")
                self.assertEqual(out_file, zone_w / "sub" / "result.json")
                self.assertTrue(out_file.parent.is_dir())

                # Path traversal in Zone-W must fail closed
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_w_output("../escape.json")

                # Writing into Zone-R mount must fail closed
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_w_output(zone_r / "corrupt.tif")

                with self.assertRaises(common.ZoneViolationError):
                    common.atomic_write_bytes(zone_r / "corrupt.tif", b"bad")

                # Writing through symlink inside Zone-W must fail closed
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_w_output("link_to_r/corrupt.tif")

                # Writing into Zone-F (.eostage or scratch/.runs) must fail closed
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_w_output(zone_f / "lineage.jsonl")
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_w_output(runs_dir / "tamper.json")

    def test_atomic_write_bytes_and_json_no_tmp_residue(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            zone_w = Path(tmp).resolve() / "outputs"
            zone_w.mkdir(parents=True, exist_ok=True)
            with mock.patch.dict(os.environ, {"EOSTAGE_OUTPUTS_DIR": str(zone_w)}, clear=False):
                written = common.atomic_write_json("metrics.json", {"b": 2, "a": 1})
                self.assertEqual(written, zone_w / "metrics.json")
                raw = written.read_text(encoding="utf-8")
                self.assertEqual(json.loads(raw), {"a": 1, "b": 2})
                # Keys must be sorted
                self.assertLess(raw.index('"a"'), raw.index('"b"'))
                # Zero leftover .tmp files
                leftovers = [p.name for p in zone_w.iterdir() if ".tmp." in p.name]
                self.assertEqual(leftovers, [])

                # NaN must be rejected (allow_nan=False)
                with self.assertRaises(ValueError):
                    common.atomic_write_json("bad.json", {"x": float("nan")})

    def test_crs_grid_alignment_and_metric_epsg_recommendations(self) -> None:
        self.assertEqual(common.recommend_metric_epsg(116.4, 39.9), "EPSG:32650")
        self.assertEqual(common.recommend_metric_epsg(-70.6, -33.4), "EPSG:32719")
        self.assertEqual(common.recommend_metric_epsg(0.0, 78.0), "EPSG:3413")
        self.assertEqual(common.recommend_metric_epsg(0.0, -78.0), "EPSG:3031")
        self.assertEqual(common.recommend_metric_epsg(10.0, 45.0, span_deg=12.0), "EPSG:6933")

        with self.assertRaises(common.InvariantViolationError):
            common.verify_crs_before_write(None)
        with self.assertRaises(common.InvariantViolationError):
            common.verify_crs_before_write("   ")
        with self.assertRaises(common.InvariantViolationError):
            common.verify_crs_before_write("EPSG:4326", require_projected=True)
        self.assertEqual(
            common.verify_crs_before_write("EPSG:32650", require_projected=True), "EPSG:32650"
        )

        aff = (30.0, 0.0, 500000.0, 0.0, -30.0, 3400000.0)
        common.verify_grid_alignment("EPSG:32650", aff, (10, 10), "EPSG:32650", aff, (10, 10))
        with self.assertRaises(common.InvariantViolationError):
            common.verify_grid_alignment("EPSG:32650", aff, (10, 10), "EPSG:32649", aff, (10, 10))
        with self.assertRaises(common.InvariantViolationError):
            common.verify_grid_alignment("EPSG:32650", aff, (10, 10), "EPSG:32650", aff, (10, 12))
        with self.assertRaises(common.InvariantViolationError):
            shifted = (30.0, 0.0, 500001.0, 0.0, -30.0, 3400000.0)
            common.verify_grid_alignment("EPSG:32650", aff, (10, 10), "EPSG:32650", shifted, (10, 10))

    def test_numeric_health_preserves_zero_and_enforces_invariants(self) -> None:
        # 0.0 is valid physical zero, -9999.0 is nodata, NaN and Inf are invalid
        samples = [0.0, 0.0, 1.5, 3.0, -9999.0, float("nan"), float("inf")]
        health = common.verify_numeric_health(samples, nodata=-9999.0, valid_range=(-1.0, 5.0))
        self.assertEqual(health["total"], 7)
        self.assertEqual(health["valid_count"], 4)
        self.assertEqual(health["zero_count"], 2)
        self.assertEqual(health["nodata_count"], 1)
        self.assertEqual(health["nan_count"], 1)
        self.assertEqual(health["inf_count"], 1)
        self.assertEqual(health["stats"]["min"], 0.0)
        self.assertEqual(health["stats"]["max"], 3.0)

        # All NoData / NaN must fail closed
        with self.assertRaises(common.InvariantViolationError):
            common.verify_numeric_health([-9999.0, float("nan")], nodata=-9999.0)

        # Constant science raster fails closed; canonical mask stem or opt-in passes
        with self.assertRaises(common.InvariantViolationError):
            common.verify_numeric_health([0.0, 0.0, 0.0], nodata=-9999.0, artifact_name="ndvi.tif")

        mask_health = common.verify_numeric_health(
            [0.0, 0.0, 0.0], nodata=255.0, artifact_name="cloud_mask.tif", dtype="uint8"
        )
        self.assertIn("CONSTANT_MASK_ALLOWED", mask_health["warnings"])

        opt_in_health = common.verify_numeric_health(
            [1.0, 1.0, 1.0], allow_constant_mask=True, artifact_name="custom.tif"
        )
        self.assertIn("CONSTANT_MASK_ALLOWED", opt_in_health["warnings"])

        # Categorical bilinear resampling forbidden (PHY-CRS-005)
        with self.assertRaises(common.InvariantViolationError):
            common.verify_numeric_health(
                [1, 2, 3], is_categorical=True, resampling_method="bilinear"
            )

        # Physical unit & domain check
        self.assertEqual(
            common.verify_physical_units(
                "dimensionless", quantity="coherence", values_stats={"min": 0.1, "max": 0.9}
            ),
            "dimensionless",
        )
        with self.assertRaises(common.InvariantViolationError):
            common.verify_physical_units(
                "dimensionless", quantity="coherence", values_stats={"min": -0.1, "max": 0.9}
            )
        with self.assertRaises(common.InvariantViolationError):
            common.verify_physical_units("")

    def test_lineage_recorder_atomic_sidecar_and_path_sanitization(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            zone_r = base / "zone_r"
            zone_w = base / "outputs"
            zone_r.mkdir(parents=True, exist_ok=True)
            zone_w.mkdir(parents=True, exist_ok=True)

            inp = zone_r / "samples.csv"
            inp.write_text("y,x\n1,2\n", encoding="utf-8")

            env = {
                "EOSTAGE_OUTPUTS_DIR": str(zone_w),
                "EOSTAGE_MOUNTS_JSON": json.dumps({"raw": str(zone_r)}),
                "PROJ_NETWORK": "OFF",
            }
            with mock.patch.dict(os.environ, env, clear=False):
                with common.eo_run(
                    skill_id="geodetector-opgd",
                    skill_version="2.0.0",
                    parameters={"k_min": 3, "k_max": 8},
                    seed=42,
                ) as run:
                    run.record_input(inp, crs="EPSG:32650", unit="mm/yr")
                    out = common.atomic_write_json("opgd_results.json", {"q": 0.75})
                    run.record_output(out, role="results_json", unit="dimensionless")
                    run.record_check("PHY-CRS-004", "passed", "aligned grid verified")

            sidecar_path = zone_w / common.SIDECAR_FILENAME
            self.assertTrue(sidecar_path.is_file())
            sidecar = json.loads(sidecar_path.read_text(encoding="utf-8"))
            self.assertEqual(sidecar["schema_version"], "eostage.worker-lineage-sidecar.v1")
            self.assertEqual(sidecar["skill_id"], "geodetector-opgd")
            self.assertEqual(sidecar["seed"], 42)
            self.assertEqual(sidecar["inputs"][0]["rel_path"], "raw/samples.csv")
            self.assertEqual(sidecar["inputs"][0]["sha256"], common.file_sha256(inp))
            self.assertEqual(sidecar["outputs"][0]["rel_path"], "opgd_results.json")
            self.assertEqual(
                sidecar["outputs"][0]["sha256"], common.file_sha256(zone_w / "opgd_results.json")
            )
            # No machine-local absolute paths leaked into sidecar rel_path fields
            for item in [*sidecar["inputs"], *sidecar["outputs"]]:
                self.assertFalse(Path(item["rel_path"]).is_absolute())

    def test_macos_os_root_alias_symlink_escape_and_scratch_symlink_rejection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            raw_base = Path(tmp)
            resolved_base = raw_base.resolve()
            outputs = resolved_base / "scratch" / "outputs"
            outside = resolved_base / "outside"
            outputs.mkdir(parents=True, exist_ok=True)
            outside.mkdir(parents=True, exist_ok=True)
            (outside / "redirected.json").write_text("{}", encoding="utf-8")

            escape_sym = outputs / "escape_sym"
            escape_sym.symlink_to(outside / "redirected.json")

            # Use resolved path for EOSTAGE_OUTPUTS_DIR and uncanonicalized OS alias path
            # (e.g. /var/... on macOS) for the candidate output path.
            alias_escape = raw_base / "scratch" / "outputs" / "escape_sym"
            env = {
                "EOSTAGE_OUTPUTS_DIR": str(outputs),
                "EOSTAGE_WORKSPACE_SCRATCH": str(resolved_base / "scratch"),
            }
            with mock.patch.dict(os.environ, env, clear=False):
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_w_output("escape_sym")
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_w_output(alias_escape)

            # Symlinked EOSTAGE_WORKSPACE_SCRATCH root must be rejected
            sym_scratch = resolved_base / "sym_scratch"
            sym_scratch.symlink_to(resolved_base / "scratch")
            with mock.patch.dict(
                os.environ,
                {
                    "EOSTAGE_OUTPUTS_DIR": str(outputs),
                    "EOSTAGE_WORKSPACE_SCRATCH": str(sym_scratch),
                },
                clear=False,
            ):
                with self.assertRaises(common.ZoneViolationError):
                    common.resolve_zone_w_output("ok.json")

            # Standalone atomic_write_bytes must reject symlinked parent directory
            sym_parent = resolved_base / "sym_parent"
            sym_parent.symlink_to(outside)
            with mock.patch.dict(
                os.environ,
                {"EOSTAGE_OUTPUTS_DIR": "", "EOSTAGE_WORKSPACE_SCRATCH": ""},
                clear=False,
            ):
                with self.assertRaises(common.ZoneViolationError):
                    common.atomic_write_bytes(sym_parent / "file.json", b"{}")

    def test_windows_reserved_stems_unc_ads_backslash_and_zone_f_unconditional(self) -> None:
        # UNC and Win32 device paths must be rejected fail-closed before any filesystem call
        unc_and_device = [
            "\\\\server\\share\\file.tif",
            "//server/share/file.tif",
            "\\\\?\\UNC\\server\\share\\file.tif",
            "\\\\.\\PhysicalDrive0",
            "\\??\\C:\\Windows\\System32\\drivers\\etc\\hosts",
        ]
        for bad in unc_and_device:
            with self.assertRaises(common.OfflineContractViolation):
                common.reject_remote_or_vsi_path(bad)

        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            zone_r = base / "zone_r"
            custom_work = base / "eostage-ro-verify-123"
            outputs = custom_work / "outputs"
            outside = base / "outside"
            for d in (zone_r, outputs, outside):
                d.mkdir(parents=True, exist_ok=True)
            (outside / "exists.txt").write_text("hi", encoding="utf-8")

            env = {
                "EOSTAGE_OUTPUTS_DIR": str(outputs),
                "EOSTAGE_WORKSPACE_SCRATCH": str(custom_work),
                "EOSTAGE_MOUNTS_JSON": json.dumps({"raw": str(zone_r)}),
                "EOSTAGE_FORBIDDEN_PATHS_JSON": "",
            }
            with mock.patch.dict(os.environ, env, clear=False):
                bad_outputs = [
                    "CON",
                    "NUL.json",
                    "sub/PRN.txt",
                    "AUX.tif",
                    "CONIN$",
                    "CONOUT$",
                    "CLOCK$",
                    "COM1.tif",
                    "LPT9.csv",
                    "COM\u00b2.json",
                    "LPT\u00b3",
                    "result.json:$DATA",
                    "trailing_dot.",
                    "trailing_space ",
                    "..\\escape.json",
                    "sub\\..\\..\\escape.json",
                    ".runs/run-1/run_manifest.json",
                    ".eostage/lineage.jsonl",
                    ".git/config",
                    str(custom_work / ".runs" / "run-1" / "run_manifest.json"),
                ]
                for bad_out in bad_outputs:
                    with self.assertRaises(common.ZoneViolationError, msg=f"Failed to block {bad_out!r}"):
                        common.resolve_zone_w_output(bad_out)

                # Zone-R must not leak outside file existence via differing error messages
                with self.assertRaises(common.ZoneViolationError) as cm_exists:
                    common.resolve_zone_r_input(outside / "exists.txt")
                with self.assertRaises(common.ZoneViolationError) as cm_missing:
                    common.resolve_zone_r_input(outside / "does_not_exist_999.txt")
                self.assertEqual(str(cm_exists.exception), str(cm_missing.exception))
                self.assertIn("escapes allowed Zone-R read roots", str(cm_exists.exception))

    def test_lineage_recorder_preserves_subdir_rel_path_and_flushes_to_outputs_root(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            outputs = base / "scratch" / "outputs"
            subdir = outputs / "opgd_run"
            subdir.mkdir(parents=True, exist_ok=True)
            env = {
                "EOSTAGE_OUTPUTS_DIR": str(outputs),
                "EOSTAGE_WORKSPACE_SCRATCH": str(base / "scratch"),
            }
            with mock.patch.dict(os.environ, env, clear=False):
                out_file = common.atomic_write_json("opgd_run/opgd_results.json", {"ok": True})
                rec = common.LineageRecorder("geodetector-opgd", "2.0.0", {"k_min": 3}, seed=42)
                rec.record_output(out_file, role="opgd_results_json", out_dir=subdir)
                sidecar_path = rec.flush_sidecar(out_dir=subdir)

            self.assertEqual(sidecar_path, outputs / common.SIDECAR_FILENAME)
            self.assertFalse((subdir / common.SIDECAR_FILENAME).exists())
            sidecar = json.loads(sidecar_path.read_text(encoding="utf-8"))
            self.assertEqual(sidecar["outputs"][0]["rel_path"], "opgd_run/opgd_results.json")


if __name__ == "__main__":
    unittest.main()
