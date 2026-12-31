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
PRESCRIPTIONS_SCHEMA_PATH = ROOT / "contracts/v3/error-prescriptions.schema.json"

sys.path.insert(0, str(ROOT / "scripts"))
import check_geodata_tools_freeze as freeze_mod  # noqa: E402

PREDECLARED_PHASE1B_CODES = frozenset(
    {
        "EOSTAGE_NETWORK_DENIED",
        "GEO_COMPUTE_ENV_MISSING",
        "GEO_COMPUTE_SCRATCH_QUOTA_EXCEEDED",
        "GEO_COMPUTE_ALL_NODATA",
        "GEO_COMPUTE_TIMEOUT",
    }
)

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
    // pub fn commented_out_should_not_count() {}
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


def _is_test_source(path: Path) -> bool:
    posix = path.as_posix()
    name = path.name
    if "/tests/" in posix or "/examples/" in posix:
        return True
    if name.endswith(("_tests.rs", ".test.ts", ".test.tsx", ".spec.ts", ".spec.tsx")):
        return True
    return False


def _strip_rust_test_module(text: str) -> str:
    """Truncate trailing `#[cfg(test)]` module when present."""
    marker = re.search(r"(?m)^#\[cfg\(test\)\]\s*mod\s+tests\b", text)
    return text[: marker.start()] if marker else text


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

    def test_session_helper_delegation_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            mutated_session = """\
fn is_supported_open_geodata_dataset(ds_lc: &str) -> bool {
    matches!(ds_lc, "alpha_ds" | "beta_ds") || is_extra_dataset(ds_lc)
}
"""
            write_fixture(root, session_text=mutated_session)
            proc = run_cli("--root", str(root))
            self.assertEqual(proc.returncode, 1)
            self.assertIn("is_extra_dataset", proc.stderr)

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

    def test_if_eq_and_matches_macro_bypasses_fail_closed(self) -> None:
        variants = [
            ('if dataset == "new_eq_ds" { return Ok(()); }', "new_eq_ds"),
            ('if "new_rhs_ds" == dataset { return Ok(()); }', "new_rhs_ds"),
            ('if matches!(dataset.as_str(), "new_macro_ds") { return Ok(()); }', "new_macro_ds"),
            ('if matches!(request.dataset.trim().to_ascii_lowercase().as_str(), "new_req_ds") { return Ok(()); }', "new_req_ds"),
        ]
        for snippet, expected_key in variants:
            with self.subTest(expected_key=expected_key), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                mutated = SYNTHETIC_GEODATA_RS.replace(
                    "match dataset.as_str() {",
                    f"{snippet}\n    match dataset.as_str() {{",
                )
                write_fixture(root, geodata_text=mutated, max_lines=len(mutated.splitlines()))
                proc = run_cli("--root", str(root))
                self.assertEqual(proc.returncode, 1, msg=f"expected fail for {snippet}")
                self.assertIn(expected_key, proc.stderr)

    def test_escaped_and_noncanonical_pattern_literals_fail_closed(self) -> None:
        bad_arms = [
            r'"\x67amma_ds" => Ok(()),',
            '"nasa/new_ds" => Ok(()),',
            '"stac:new_ds" => Ok(()),',
        ]
        for arm in bad_arms:
            with self.subTest(arm=arm), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                mutated = SYNTHETIC_GEODATA_RS.replace(
                    '_ => Err("unsupported".into()),',
                    f'{arm}\n        _ => Err("unsupported".into()),',
                )
                write_fixture(root, geodata_text=mutated, max_lines=len(mutated.splitlines()))
                proc = run_cli("--root", str(root))
                self.assertEqual(proc.returncode, 1, msg=f"expected fail-closed for {arm}")
                self.assertIn("fail-closed", proc.stderr)

    def test_match_guard_string_is_ignored(self) -> None:
        guarded = """\
pub fn first_fn(dataset: String, mode: &str) -> Result<(), String> {
    match dataset.as_str() {
        "alpha_ds" if mode == "fast_guard" => Ok(()),
        "beta_ds" => Ok(()),
        _ => Err("unsupported".into()),
    }
}
"""
        keys = freeze_mod.extract_geodata_dispatch_keys(guarded)
        self.assertEqual(keys, {"alpha_ds", "beta_ds"})

    def test_lexer_handles_escaped_single_quote_and_raw_byte_c_strings(self) -> None:
        source = r"""
pub fn lexer_probe(dataset: String) -> Result<(), String> {
    let arr = ['\'', '}'];
    let _raw_b = br#"odd " quote inside raw byte string"#;
    let _raw_c = cr#"odd " quote inside raw c string"#;
    let _ = arr;
    match dataset.as_str() {
        "alpha_ds" => Ok(()),
        "beta_ds" => Ok(()),
        _ => Err("unsupported".into()),
    }
}
"""
        keys = freeze_mod.extract_geodata_dispatch_keys(source)
        self.assertEqual(keys, {"alpha_ds", "beta_ds"})

        # Adding a key AFTER br#"odd " quote"# must still be caught!
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            mutated = source.replace(
                '_ => Err("unsupported".into()),',
                '"after_raw_ds" => Ok(()),\n        _ => Err("unsupported".into()),',
            )
            write_fixture(
                root,
                geodata_text=mutated,
                max_lines=len(mutated.splitlines()),
                max_pub_fns=2,
            )
            proc = run_cli("--root", str(root))
            self.assertEqual(proc.returncode, 1)
            self.assertIn("after_raw_ds", proc.stderr)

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

    def test_new_pub_fn_variants_fail_closed(self) -> None:
        variants = [
            "pub fn third_fn() {}\n",
            "    pub(super) fn indented_super_fn() {}\n",
            "    pub(in crate::foo) fn scoped_fn() {}\n",
            "pub const fn const_fn() -> u32 { 1 }\n",
            "pub\nfn multiline_fn() {}\n",
            'pub extern "C" fn extern_fn() {}\n',
        ]
        for snippet in variants:
            with self.subTest(snippet=snippet.strip()), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                mutated = SYNTHETIC_GEODATA_RS + snippet
                write_fixture(
                    root,
                    geodata_text=mutated,
                    max_lines=len(mutated.splitlines()),
                    max_pub_fns=2,
                )
                proc = run_cli("--root", str(root))
                self.assertEqual(proc.returncode, 1, msg=f"expected fail for {snippet!r}")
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

    def test_conditional_and_chained_arm_bodies_do_not_leak_into_patterns(self) -> None:
        cases = [
            (
                "if_else_with_comma",
                """\
pub fn dispatch(dataset: String, flag: bool) -> Result<(), String> {
    match dataset.as_str() {
        "alpha_ds" => if flag { Ok(()) } else { Err("network request failed".into()) },
        "beta_ds" => Ok(()),
        _ => Err("unsupported".into()),
    }
}
""",
            ),
            (
                "if_else_without_comma",
                """\
pub fn dispatch(dataset: String, flag: bool) -> Result<(), String> {
    match dataset.as_str() {
        "alpha_ds" => if flag { Ok(()) } else { Err("network request failed".into()) }
        "beta_ds" => Ok(()),
        _ => Err("unsupported".into()),
    }
}
""",
            ),
            (
                "if_else_if_else_with_comment",
                """\
pub fn dispatch(dataset: String, a: bool, b: bool) -> Result<(), String> {
    match dataset.as_str() {
        "alpha_ds" => if a { Ok(()) } /* branch */ else if b { Ok(()) } else { return Err("foo/bar".into()); }
        "beta_ds" => Ok(()),
        _ => Err("unsupported".into()),
    }
}
""",
            ),
            (
                "block_chained_method_and_try",
                """\
pub fn dispatch(dataset: String, mode: u8) -> Result<(), String> {
    match dataset.as_str() {
        "alpha_ds" => match mode {
            1 => Ok("first"),
            _ => Err("network/failure"),
        }.map_err(str::to_owned)?,
        "beta_ds" => {
            Ok("second")
        }.map_err(|_| "bad error string".to_owned()),
        _ => Err("unsupported".into()),
    }
}
""",
            ),
        ]
        for label, src in cases:
            with self.subTest(label=label):
                self.assertEqual(freeze_mod.extract_geodata_dispatch_keys(src), {"alpha_ds", "beta_ds"})

                # A genuinely new dataset arm AFTER such an arm must still fail closed.
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    mutated = src.replace(
                        '_ => Err("unsupported".into()),',
                        '"brand_new_ds" => Ok(()),\n        _ => Err("unsupported".into()),',
                    )
                    write_fixture(
                        root,
                        geodata_text=mutated,
                        max_lines=len(mutated.splitlines()),
                        max_pub_fns=2,
                    )
                    proc = run_cli("--root", str(root))
                    self.assertEqual(proc.returncode, 1, msg=f"{label}: {proc.stderr}")
                    self.assertIn("brand_new_ds", proc.stderr, msg=label)


class ErrorPrescriptionsContractTests(unittest.TestCase):
    def test_error_prescriptions_registry_schema_and_hygiene(self) -> None:
        data = json.loads(PRESCRIPTIONS_PATH.read_text(encoding="utf-8"))
        schema = json.loads(PRESCRIPTIONS_SCHEMA_PATH.read_text(encoding="utf-8"))

        self.assertEqual(set(data.keys()), set(schema["properties"].keys()))
        self.assertEqual(data.get("schema_version"), 1)
        self.assertEqual(data.get("registry_id"), "eostage.error-prescriptions.v1")

        error_classes = data.get("error_classes", [])
        action_routes = data.get("action_routes", [])
        self.assertEqual(len(error_classes), len(set(error_classes)))
        self.assertEqual(len(action_routes), len(set(action_routes)))
        self.assertGreaterEqual(len(error_classes), 8)
        self.assertGreaterEqual(len(action_routes), 5)

        prescriptions = data.get("prescriptions", [])
        self.assertGreaterEqual(len(prescriptions), 20)

        allowed_entry_keys = set(schema["$defs"]["prescription"]["properties"].keys())
        code_re = re.compile(r"^[A-Z][A-Z0-9_]+$")
        forbidden_re = re.compile(r"(/Users/|/Volumes/|C:\\Users\\)", re.I)

        seen_codes: set[str] = set()
        for entry in prescriptions:
            self.assertEqual(set(entry.keys()), allowed_entry_keys, f"unexpected keys in {entry}")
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

        # Ensure major operational domains are represented with real production prefixes.
        for required_prefix in ("DL00", "DEM_", "USGS_M2M_", "CDSE_", "GEE_", "NISAR_", "GEO_COMPUTE_"):
            self.assertTrue(
                any(code.startswith(required_prefix) for code in seen_codes),
                f"missing prescription prefix {required_prefix}",
            )

    def test_error_prescriptions_trace_to_production_sources(self) -> None:
        data = json.loads(PRESCRIPTIONS_PATH.read_text(encoding="utf-8"))
        corpus_parts: list[str] = []
        for base in (ROOT / "crates", ROOT / "src-tauri/src", ROOT / "ui/src"):
            for path in base.rglob("*"):
                if path.suffix not in (".rs", ".ts", ".tsx") or _is_test_source(path):
                    continue
                text = path.read_text(encoding="utf-8", errors="ignore")
                if path.suffix == ".rs":
                    text = _strip_rust_test_module(text)
                corpus_parts.append(text)
        corpus = "\n".join(corpus_parts)

        missing: list[str] = []
        for entry in data["prescriptions"]:
            code = entry["code"]
            if code in PREDECLARED_PHASE1B_CODES:
                continue
            # Structured MCP error codes serialize in lowercase snake_case via serde
            # and are normalized to uppercase by lookup_error_prescription().
            if code not in corpus and f'"{code.lower()}"' not in corpus:
                missing.append(code)
        self.assertEqual(
            missing,
            [],
            f"error prescription codes not found in non-test production sources: {missing}",
        )


if __name__ == "__main__":
    unittest.main()
