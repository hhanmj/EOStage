from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

WORKER_PATH = Path(__file__).resolve().parents[1] / "src" / "insar_mintpy_worker.py"
SPEC = importlib.util.spec_from_file_location("insar_mintpy_worker_hardening_test", WORKER_PATH)
assert SPEC and SPEC.loader
WORKER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WORKER)


class MintpyNumpy2AndDaskHardeningTests(unittest.TestCase):
    def test_parse_semver_tuple_and_downgrade_command_formatting(self) -> None:
        self.assertEqual(WORKER.parse_semver_tuple("2.4.6"), (2, 4, 6, 1))
        self.assertEqual(WORKER.parse_semver_tuple("v1.6.1.post1"), (1, 6, 1, 1))
        self.assertEqual(WORKER.parse_semver_tuple("1.6.1+localdev"), (1, 6, 1, 1))
        self.assertEqual(WORKER.parse_semver_tuple("2.0.0rc1"), (2, 0, 0, 0))
        self.assertEqual(WORKER.parse_semver_tuple("1.6.1.dev0"), (1, 6, 1, 0))
        self.assertEqual(WORKER.parse_semver_tuple("1.6.1rc1"), (1, 6, 1, 0))
        self.assertEqual(WORKER.parse_semver_tuple("1.6.1a1"), (1, 6, 1, 0))
        self.assertEqual(WORKER.parse_semver_tuple("1.6.1beta2"), (1, 6, 1, 0))
        self.assertEqual(WORKER.parse_semver_tuple("1.6.2.dev0"), (1, 6, 2, 0))
        self.assertIsNone(WORKER.parse_semver_tuple("unknown"))
        self.assertIsNone(WORKER.parse_semver_tuple(None))

        named = WORKER.format_numpy_downgrade_fix_command("/opt/miniforge3/envs/mintpy-env")
        self.assertEqual(named, 'conda install -n mintpy-env "numpy<2"')

        custom = WORKER.format_numpy_downgrade_fix_command("/opt/custom-mintpy")
        self.assertEqual(custom, 'conda install -p "/opt/custom-mintpy" "numpy<2"')

    def test_numpy2_compatibility_guard_blocks_incompatible_versions_and_probe_failures(self) -> None:
        # NumPy 1.x is compatible even with older MintPy.
        ok_1x = WORKER.enforce_mintpy_numpy_compatibility(
            numpy_version="1.26.4",
            mintpy_version="1.5.3",
            has_np_float_=True,
            conda_prefix="/opt/miniforge3/envs/insar",
        )
        self.assertTrue(ok_1x["compatible"])

        # NumPy 2.x + MintPy < 1.6.1 fails fast with MINTPY_NUMPY2_INCOMPATIBLE.
        with self.assertRaises(WORKER.WorkerError) as ctx_legacy:
            WORKER.enforce_mintpy_numpy_compatibility(
                numpy_version="2.0.2",
                mintpy_version="1.6.0",
                has_np_float_=False,
                conda_prefix="/opt/miniforge3/envs/insar",
            )
        self.assertEqual(ctx_legacy.exception.code, "MINTPY_NUMPY2_INCOMPATIBLE")
        self.assertIn("2.0.2", ctx_legacy.exception.message)
        self.assertIn("1.6.0", ctx_legacy.exception.message)
        self.assertIn('conda install -n insar "numpy<2"', ctx_legacy.exception.message)
        self.assertEqual(ctx_legacy.exception.detail["numpy_version"], "2.0.2")
        self.assertEqual(ctx_legacy.exception.detail["mintpy_version"], "1.6.0")

        # NumPy 2.x + MintPy >= 1.6.1 fails fast when compatibility probe raises np.float_ error.
        def _broken_probe() -> None:
            raise AttributeError("np.float_ was removed in the NumPy 2.0 release")

        with self.assertRaises(WORKER.WorkerError) as ctx_probe:
            WORKER.enforce_mintpy_numpy_compatibility(
                numpy_version="2.1.0",
                mintpy_version="1.6.4",
                has_np_float_=False,
                compat_probe=_broken_probe,
                conda_prefix="/opt/miniforge3/envs/insar",
            )
        self.assertEqual(ctx_probe.exception.code, "MINTPY_NUMPY2_INCOMPATIBLE")
        self.assertIn("np.float_", ctx_probe.exception.message)
        self.assertIn('conda install -n insar "numpy<2"', ctx_probe.exception.message)

        # NumPy 2.0.0rc1 + MintPy 1.6.1.dev0 / 1.6.1rc1 must fail closed.
        for np_ver, mp_ver in (
            ("2.0.0rc1", "1.6.1.dev0"),
            ("2.1.0", "1.6.1rc1"),
            ("2.1.0", "1.6.1a1"),
            ("2.1.0", "1.6.1b1"),
            ("2.1.0", "1.6.1pre1"),
        ):
            with self.assertRaises(WORKER.WorkerError) as ctx_pre:
                WORKER.enforce_mintpy_numpy_compatibility(
                    numpy_version=np_ver,
                    mintpy_version=mp_ver,
                    has_np_float_=False,
                    conda_prefix="/opt/miniforge3/envs/insar",
                )
            self.assertEqual(ctx_pre.exception.code, "MINTPY_NUMPY2_INCOMPATIBLE")

        # MintPy 1.6.1 final, 1.6.1.post1, and 1.6.2.dev0 pass when probe succeeds.
        for mp_ver in ("1.6.1", "1.6.1.post1", "1.6.2.dev0"):
            ok_rel = WORKER.enforce_mintpy_numpy_compatibility(
                numpy_version="2.1.0",
                mintpy_version=mp_ver,
                has_np_float_=False,
                compat_probe=lambda: None,
                conda_prefix="/opt/miniforge3/envs/insar",
            )
            self.assertTrue(ok_rel["compatible"])

        # NumPy 2.x + MintPy >= 1.6.1 with passing probe succeeds.
        ok_2x = WORKER.enforce_mintpy_numpy_compatibility(
            numpy_version="2.4.6",
            mintpy_version="1.6.4",
            has_np_float_=False,
            compat_probe=lambda: None,
            conda_prefix="/opt/miniforge3/envs/insar",
        )
        self.assertTrue(ok_2x["compatible"])

    def test_configure_dask_worker_environment_isolates_path_and_loopback_no_proxy(self) -> None:
        env: dict[str, str] = {
            "PATH": "/usr/bin:/bin",
            "CONDA_PREFIX": "/opt/miniforge3/envs/insar",
            "PYTHONPATH": "/tmp/leaked_site_packages",
            "PYTHONUSERBASE": "/tmp/leaked_user_base",
            "HTTPS_PROXY": "http://127.0.0.1:7890",
            "NO_PROXY": ".corp.local",
        }
        updated = WORKER.configure_dask_worker_environment(env)
        self.assertEqual(updated["PYTHONNOUSERSITE"], "1")
        self.assertEqual(updated["PYTHONUNBUFFERED"], "1")
        self.assertNotIn("PYTHONPATH", updated)
        self.assertNotIn("PYTHONUSERBASE", updated)
        path_parts = updated["PATH"].split(os.pathsep)
        self.assertEqual(path_parts[0], str(Path(sys.executable).parent))
        self.assertEqual(updated["HTTPS_PROXY"], "http://127.0.0.1:7890")
        for host in ("127.0.0.1", "localhost", "::1"):
            self.assertIn(host, updated["NO_PROXY"])
            self.assertIn(host, updated["no_proxy"])
        self.assertIn(".corp.local", updated["NO_PROXY"])

    def test_mode_probe_marks_incompatible_numpy2_not_ready(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_compat = {
                "compatible": False,
                "error_code": "MINTPY_NUMPY2_INCOMPATIBLE",
                "numpy_version": "2.0.1",
                "mintpy_version": "1.6.0",
                "has_np_float_": False,
                "fix_command": 'conda install -n insar "numpy<2"',
                "reason": "incompatible",
            }
            with mock.patch.object(
                WORKER, "check_mintpy_numpy_compatibility", return_value=fake_compat
            ):
                res = WORKER.mode_probe({"input_dir": tmp})
            self.assertTrue(res["ok"])
            self.assertFalse(res["probe"]["numpy2_compatible"])
            self.assertFalse(res["probe"]["mintpy_ready"])
            self.assertEqual(
                res["probe"]["numpy2_issue"]["error_code"],
                "MINTPY_NUMPY2_INCOMPATIBLE",
            )

    def test_worker_cli_run_stage_fails_fast_on_numpy2_incompatibility(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cfg_path = root / "cfg.json"
            cfg_path.write_text(
                json.dumps(
                    {
                        "mintpy_dir": str(root / "mintpy"),
                        "cfg_path": str(root / "smallbaselineApp.cfg"),
                        "step": "invert_network",
                    }
                ),
                encoding="utf-8",
            )
            harness = (
                "import importlib.util, sys, types\n"
                "fake_np = types.ModuleType('numpy')\n"
                "fake_np.__version__ = '2.1.0'\n"
                "fake_mp = types.ModuleType('mintpy')\n"
                "fake_mp.__version__ = '1.6.0'\n"
                "sys.modules['numpy'] = fake_np\n"
                "sys.modules['mintpy'] = fake_mp\n"
                "import importlib.metadata as imeta\n"
                "orig_version = imeta.version\n"
                "imeta.version = lambda name: '1.6.0' if name == 'mintpy' else orig_version(name)\n"
                f"spec = importlib.util.spec_from_file_location('worker_cli', r'{WORKER_PATH}')\n"
                "mod = importlib.util.module_from_spec(spec)\n"
                "spec.loader.exec_module(mod)\n"
                f"sys.argv = ['insar_mintpy_worker.py', '--mode', 'run_stage', '--config', r'{cfg_path}']\n"
                "raise SystemExit(mod.main())\n"
            )
            env = os.environ.copy()
            env["CONDA_PREFIX"] = "/opt/miniforge3/envs/test-mintpy"
            proc = subprocess.run(
                [sys.executable, "-s", "-c", harness],
                capture_output=True,
                text=True,
                env=env,
                timeout=30,
                check=False,
            )
            self.assertEqual(proc.returncode, 2, f"stdout={proc.stdout}\nstderr={proc.stderr}")
            json_lines = [
                line[len("EOSTAGE_JSON:") :]
                for line in proc.stdout.splitlines()
                if line.startswith("EOSTAGE_JSON:")
            ]
            self.assertTrue(json_lines, f"missing EOSTAGE_JSON output: {proc.stdout}")
            payload = json.loads(json_lines[-1])
            self.assertFalse(payload["ok"])
            self.assertEqual(payload["error_code"], "MINTPY_NUMPY2_INCOMPATIBLE")
            self.assertEqual(payload["detail"]["numpy_version"], "2.1.0")
            self.assertEqual(payload["detail"]["mintpy_version"], "1.6.0")
            self.assertIn('conda install -n test-mintpy "numpy<2"', payload["message"])


if __name__ == "__main__":
    unittest.main()
