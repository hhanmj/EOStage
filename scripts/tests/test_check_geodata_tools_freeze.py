#!/usr/bin/env python3
"""Unit tests for scripts/check_geodata_tools_freeze.py and error-prescriptions.v1.json."""
from __future__ import annotations

import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/check_geodata_tools_freeze.py"
PRESCRIPTIONS_PATH = ROOT / "contracts/v3/error-prescriptions.v1.json"

sys.path.insert(0, str(ROOT / "scripts"))
import check_geodata_tools_freeze as freeze_mod  # noqa: E402


SYNTHETIC_SESSION_RS = """\
fn is_supported_open_geodata_dataset(ds_lc: &str) -> bool {
    matches!(
        ds_lc,
        "alpha_ds"
            | "beta_ds"
    )
}
"""

SYNTHETIC_GEODATA_RS = """\
pub fn first_fn(dataset: String) -> Result<(), String> {
    match dataset.as_str() {
        "alpha_ds" => {
            let marker = '}';
            let _ = marker;
            let _ = "not_a_dataset_key";
            Ok(())
        }
        "beta_ds" => {
            Ok(())
        }
        _ => Err("unsupported".into()),
    }
}

pub(crate) fn second_fn() {}
"""


def write_fixture(
    root: Path,
    *,
    session_text: str = SYNTHETIC_SESSION_RS,
    geodata_text: str = SYNTHETIC_GEODATA_RS,
    max_lines: int | None = None,
    max_pub_fns: int = 2,
    frozen_keys: list[str] | None = None,
) -> None:
    session_path = root / "crates/insar-agent/src/session.rs"
    geodata_path = root / "src-tauri/src/geodata_tools.rs"
    baseline_path = root / "contracts/v3/geodata-tools-freeze-baseline.json"
    session_path.parent.mkdir(parents=True, exist_ok=True)
    geodata_path.parent.mkdir(parents=True, exist_ok=True)
    baseline_path.parent.mkdir(parents=True, exist_ok=True)

    session_path.write_text(session_text, encoding="utf-8")
    geodata_path.write_text(geodata_text, encoding="utf-8")
    baseline = {
        "schema_version": 1,
        "max_lines": len(geodata_text.splitlines()) if max_lines is None else max_lines,
        "max_pub_fns": max_pub_fns,
        "frozen_dataset_keys": ["alpha_ds", "beta_ds"] if frozen_keys is None else frozen_keys,
    }
    baseline_path.write_text(json.dumps(baseline, indent=2) + "\n", encoding="utf-8")


def run_cli(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        check=False,
    )


class GeodataToolsFreezeGateTests(unittest.TestCase):
    def test_real_repo_passes(self) -> None:
        proc = run_cli()
        self.assertEqual(proc.returncode, 0, msg=proc.stderr)
        self.assertIn("geodata_tools freeze gate passed", proc.stdout)

    def test_new_dataset_in_session_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            mutated_session = SYNTHETIC_SESSION_RS.replace(
                '| "beta_ds"',
                '| "beta_ds"\n            | "gamma_ds"',
            )
            write_fixture(root, session_text=mutated_session)
            proc = run_cli("--root", str(root))
            self.assertEqual(proc.returncode, 1)
            self.assertIn("gamma_ds", proc.stderr)
            self.assertIn("session.rs", proc.stderr)

    def test_new_dataset_in_geodata_dispatch_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            mutated_geodata = SYNTHETIC_GEODATA_RS.replace(
                '_ => Err("unsupported".into()),',
                '"delta_new" => Ok(()),\n        _ => Err("unsupported".into()),',
            )
            write_fixture(
                root,
                geodata_text=mutated_geodata,
                max_lines=len(mutated_geodata.splitlines()),
            )
            proc = run_cli("--root", str(root))
            self.assertEqual(proc.returncode, 1)
            self.assertIn("delta_new", proc.stderr)
            self.assertIn("geodata_tools.rs", proc.stderr)

    def test_line_growth_fails_and_shrink_with_deleted_key_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            grown_geodata = SYNTHETIC_GEODATA_RS + "\n// extra line\n"
            write_fixture(
                root,
                geodata_text=grown_geodata,
                max_lines=len(SYNTHETIC_GEODATA_RS.splitlines()),
            )
            proc_fail = run_cli("--root", str(root))
            self.assertEqual(proc_fail.returncode, 1)
            self.assertIn("exceeds frozen ceiling", proc_fail.stderr)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            shrunk_session = """\
fn is_supported_open_geodata_dataset(ds_lc: &str) -> bool {
    matches!(ds_lc, "alpha_ds")
}
"""
            shrunk_geodata = """\
pub fn first_fn(dataset: String) -> Result<(), String> {
    match dataset.as_str() {
        "alpha_ds" => Ok(()),
        _ => Err("unsupported".into()),
    }
}
"""
            write_fixture(
                root,
                session_text=shrunk_session,
                geodata_text=shrunk_geodata,
                max_lines=len(SYNTHETIC_GEODATA_RS.splitlines()),
                max_pub_fns=2,
                frozen_keys=["alpha_ds", "beta_ds"],
            )
            proc_pass = run_cli("--root", str(root))
            self.assertEqual(proc_pass.returncode, 0, msg=proc_pass.stderr)

    def test_new_pub_fn_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            mutated_geodata = SYNTHETIC_GEODATA_RS + "pub fn third_fn() {}\n"
            write_fixture(
                root,
                geodata_text=mutated_geodata,
                max_lines=len(mutated_geodata.splitlines()),
                max_pub_fns=2,
            )
            proc = run_cli("--root", str(root))
            self.assertEqual(proc.returncode, 1)
            self.assertIn("pub fn count 3 exceeds frozen ceiling 2", proc.stderr)

    def test_security_fix_budget_allows_bounded_delta_and_rejects_above_cap(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            patched_geodata = SYNTHETIC_GEODATA_RS + ("// security guard\n" * 10)
            write_fixture(
                root,
                geodata_text=patched_geodata,
                max_lines=len(SYNTHETIC_GEODATA_RS.splitlines()),
            )
            proc_default = run_cli("--root", str(root))
            self.assertEqual(proc_default.returncode, 1)

            proc_budget = run_cli("--root", str(root), "--security-fix-budget", "20")
            self.assertEqual(proc_budget.returncode, 0, msg=proc_budget.stderr)

            proc_too_large = run_cli("--root", str(root), "--security-fix-budget", "41")
            self.assertEqual(proc_too_large.returncode, 2)
            self.assertIn("0..=40", proc_too_large.stderr)

    def test_match_arm_extractor_ignores_string_literals_in_arm_body(self) -> None:
        keys = freeze_mod.extract_geodata_dispatch_keys(SYNTHETIC_GEODATA_RS)
        self.assertEqual(keys, {"alpha_ds", "beta_ds"})


class ErrorPrescriptionsContractTests(unittest.TestCase):
    def test_error_prescriptions_registry_schema_and_hygiene(self) -> None:
        data = json.loads(PRESCRIPTIONS_PATH.read_text(encoding="utf-8"))
        self.assertEqual(data.get("schema_version"), 1)
        self.assertEqual(data.get("registry_id"), "eostage.error-prescriptions.v1")

        error_classes = set(data.get("error_classes", []))
        action_routes = set(data.get("action_routes", []))
        self.assertGreaterEqual(len(error_classes), 8)
        self.assertGreaterEqual(len(action_routes), 5)

        prescriptions = data.get("prescriptions", [])
        self.assertGreaterEqual(len(prescriptions), 20)

        code_re = re.compile(r"^[A-Z][A-Z0-9_]+$")
        forbidden_re = re.compile(r"(/Users/|/Volumes/|C:\\Users\\)", re.I)

        seen_codes: set[str] = set()
        for entry in prescriptions:
            code = entry.get("code", "")
            self.assertRegex(code, code_re)
            self.assertNotIn(code, seen_codes, f"duplicate error prescription code: {code}")
            seen_codes.add(code)

            self.assertIn(entry.get("error_class"), error_classes, code)
            self.assertIsInstance(entry.get("retryable"), bool, code)
            self.assertIn(entry.get("action_route"), action_routes, code)

            for text_field in ("user_guidance", "agent_next_step"):
                value = entry.get(text_field)
                self.assertIsInstance(value, str, f"{code}.{text_field}")
                self.assertTrue(value.strip(), f"{code}.{text_field} must be non-empty")
                self.assertIsNone(forbidden_re.search(value), f"hygiene violation in {code}.{text_field}")

        # Ensure major operational domains are represented.
        for required_prefix in ("DL_", "DEM_", "USGS_M2M_", "CDSE_", "GEE_", "NISAR_", "GEO_COMPUTE_"):
            self.assertTrue(
                any(code.startswith(required_prefix) for code in seen_codes),
                f"missing prescription prefix {required_prefix}",
            )


if __name__ == "__main__":
    unittest.main()
