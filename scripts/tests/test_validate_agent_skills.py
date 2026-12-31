#!/usr/bin/env python3
"""Unit tests for scripts/validate_agent_skills.py."""

from __future__ import annotations

import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import validate_agent_skills as validator  # noqa: E402

VALID_BOUNDARIES = (
    "## Boundaries\n\n"
    "- **Auth prerequisites**: No credentials are required for local offline checks.\n"
    "- **Out of scope**: Do not use for network transfers or remote execution.\n"
)


def _write_skill(
    root: Path,
    slug: str,
    *,
    name: str | None = None,
    description: str = "Validate synthetic skill behavior with clear offline boundaries.",
    extra_fm: str = "",
    body: str = "",
    boundaries: str = VALID_BOUNDARIES,
    manifest: dict | None = None,
) -> Path:
    skill_dir = root / slug
    skill_dir.mkdir(parents=True, exist_ok=True)
    fm_name = slug if name is None else name
    fm = (
        f"---\n"
        f"name: {fm_name}\n"
        f"description: {description}\n"
        f"{extra_fm}"
        f"---\n\n"
    )
    content = fm + body
    if boundaries:
        content += ("\n" if body else "") + boundaries
    (skill_dir / "SKILL.md").write_text(content, encoding="utf-8")
    if manifest is not None:
        (skill_dir / "skill.json").write_text(json.dumps(manifest), encoding="utf-8")
    return skill_dir


class ValidateAgentSkillsTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_cli(self, argv: list[str]) -> tuple[int, str]:
        buf = io.StringIO()
        with redirect_stdout(buf):
            code = validator.main(argv)
        return code, buf.getvalue()

    def test_valid_skill_with_reference_and_safe_script_passes(self) -> None:
        skill = _write_skill(
            self.tmp,
            "demo-valid-skill",
            body="See [guide](references/guide.md) and `scripts/calc.py`.\n",
        )
        (skill / "references").mkdir()
        (skill / "references" / "guide.md").write_text("# Guide\n", encoding="utf-8")
        (skill / "scripts").mkdir()
        (skill / "scripts" / "calc.py").write_text(
            "import json\nimport math\n\ndef area(r: float) -> str:\n    return json.dumps({'area': math.pi * r * r})\n",
            encoding="utf-8",
        )
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False, strict=True
        )
        self.assertTrue(report["ok"], report["errors"])
        self.assertEqual(report["skills_checked"], 1)
        self.assertEqual(report["scripts_checked"], 1)

    def test_frontmatter_required_kebab_mismatch_and_duplicate_names(self) -> None:
        _write_skill(self.tmp, "alpha-skill", name="Bad_Name", description="Valid length description text.")
        _write_skill(self.tmp, "beta-skill", name="alpha-skill", description="short")
        _write_skill(self.tmp, "gamma-skill", name="alpha-skill", description="Valid length description text.")
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        codes = {e["code"] for e in report["errors"]}
        self.assertIn("FRONTMATTER_NAME_FORMAT", codes)
        self.assertIn("FRONTMATTER_NAME_MISMATCH", codes)
        self.assertIn("FRONTMATTER_DESC_TOO_SHORT", codes)
        self.assertIn("FRONTMATTER_DUPLICATE_NAME", codes)

    def test_structured_negative_capabilities_accepted_and_invalid_rejected(self) -> None:
        _write_skill(
            self.tmp,
            "structured-valid",
            extra_fm="non_goals:\n  - Network calls\n  - Remote execution\n",
            boundaries="",
        )
        _write_skill(
            self.tmp,
            "structured-dup",
            extra_fm="out_of_scope:\n  - Cloud export\n  - cloud export\n",
            boundaries="",
        )
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        paths_and_codes = {(e["path"], e["code"]) for e in report["errors"]}
        self.assertIn(("structured-dup/SKILL.md", "NEGCAP_DUPLICATE_ENTRY"), paths_and_codes)
        self.assertFalse(any(p.startswith("structured-valid/") for p, _ in paths_and_codes))

    def test_fenced_boundaries_cannot_bypass_boundary_gate(self) -> None:
        fenced = (
            "```markdown\n"
            "## Boundaries\n\n"
            "- Auth prerequisites: none\n"
            "- Out of scope: fake\n"
            "```\n"
        )
        _write_skill(self.tmp, "fenced-fake", body=fenced, boundaries="")
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        self.assertIn("BOUNDARIES_MISSING", {e["code"] for e in report["errors"]})

    def test_reference_path_traversal_and_missing_rejected(self) -> None:
        _write_skill(
            self.tmp,
            "traversal-skill",
            body=(
                "Escape: [secret](../outside.md)\n"
                "Encoded: [enc](%2e%2e/outside.md)\n"
                "Abs: [abs](/etc/hosts)\n"
                "Missing: [gone](references/missing.md)\n"
            ),
        )
        (self.tmp / "outside.md").write_text("outside", encoding="utf-8")
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        codes = {e["code"] for e in report["errors"]}
        self.assertIn("REF_PATH_TRAVERSAL", codes)
        self.assertIn("REF_ABSOLUTE_PATH", codes)
        self.assertIn("REF_MISSING", codes)

    def test_symlink_file_and_symlink_reference_rejected(self) -> None:
        if not hasattr(os, "symlink"):
            self.skipTest("symlinks unavailable on this platform")
        outside = self.tmp / "external.md"
        outside.write_text("external", encoding="utf-8")
        skill = _write_skill(
            self.tmp,
            "symlink-skill",
            body="See [link](references/link.md)\n",
        )
        refs = skill / "references"
        refs.mkdir()
        try:
            os.symlink(outside, refs / "link.md")
        except OSError:
            self.skipTest("symlink creation disallowed in this environment")
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        codes = {e["code"] for e in report["errors"]}
        self.assertIn("SYMLINK_FORBIDDEN", codes)
        self.assertIn("REF_SYMLINK_ESCAPE", codes)

    def test_size_and_binary_guards_flag_inline_blob_and_binary_file(self) -> None:
        blob = "data:image/png;base64," + ("A" * 200)
        skill = _write_skill(self.tmp, "blob-skill", body=f"![img]({blob})\n")
        (skill / "payload.bin").write_bytes(b"\x00\x01\x02\x03")
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        codes = {e["code"] for e in report["errors"]}
        self.assertIn("SIZE_INLINE_BLOB", codes)
        self.assertIn("BINARY_FORBIDDEN_EXT", codes)

    def test_ast_blocks_aliased_subprocess_and_os_system(self) -> None:
        script = self.tmp / "bad_proc.py"
        script.write_text(
            "import subprocess as sp\n"
            "from os import system as run_cmd\n"
            "p = sp\n"
            "p.Popen(['id'])\n"
            "run_cmd('echo hi')\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_proc.py")
        codes = {e.code for e in errors}
        self.assertIn("AST_FORBIDDEN_SUBPROCESS_IMPORT", codes)
        self.assertIn("AST_FORBIDDEN_SUBPROCESS_CALL", codes)
        self.assertIn("AST_FORBIDDEN_OS_CALL", codes)

    def test_ast_blocks_network_unless_explicitly_allowlisted(self) -> None:
        script = self.tmp / "bad_net.py"
        script.write_text(
            "import socket as sock\n"
            "from urllib.request import urlopen\n"
            "import requests\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_net.py")
        self.assertGreaterEqual(
            sum(1 for e in errors if e.code == "AST_FORBIDDEN_NETWORK_IMPORT"), 3
        )
        allowed_errors, allowed_notes = validator.validate_python_script_ast(
            script, "bad_net.py", allow_network=True
        )
        self.assertEqual(allowed_errors, [])
        self.assertGreaterEqual(len(allowed_notes), 3)

    def test_ast_blocks_eval_dunder_import_import_module_and_pickle_loads(self) -> None:
        script = self.tmp / "bad_exec.py"
        script.write_text(
            "import importlib as il\n"
            "import pickle as pk\n"
            "fn = eval\n"
            "fn('1+1')\n"
            "__import__('os').system('id')\n"
            "il.import_module('subprocess')\n"
            "pk.loads(b'')\n"
            "getattr(__builtins__, 'exec')\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_exec.py")
        codes = {e.code for e in errors}
        self.assertIn("AST_FORBIDDEN_EXEC", codes)
        self.assertIn("AST_FORBIDDEN_IMPORT_MODULE", codes)
        self.assertIn("AST_FORBIDDEN_IMPORT", codes)
        self.assertIn("AST_FORBIDDEN_DESERIALIZE", codes)
        self.assertIn("AST_CHAINED_FORBIDDEN_CALL", codes)
        self.assertIn("AST_GETATTR_FORBIDDEN_TARGET", codes)

    def test_ast_blocks_unsafe_rmtree_and_sensitive_paths(self) -> None:
        script = self.tmp / "bad_paths.py"
        script.write_text(
            "import shutil\n"
            "from pathlib import Path\n"
            "shutil.rmtree('/')\n"
            "shutil.rmtree(Path.home() / 'data')\n"
            "KEY_PATH = '~/.ssh/id_rsa'\n"
            "AWS_PATH = '~/.aws/credentials'\n"
            "PASSWD = '/etc/passwd'\n"
            "DOTENV = '.env'\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_paths.py")
        codes = {e.code for e in errors}
        self.assertIn("AST_UNSAFE_RMTREE", codes)
        sensitive_hits = [e for e in errors if e.code == "AST_SENSITIVE_PATH"]
        self.assertGreaterEqual(len(sensitive_hits), 4)

    def test_ast_fails_closed_on_syntax_error_and_ignores_docstrings(self) -> None:
        broken = self.tmp / "syntax_err.py"
        broken.write_text("def broken(:\n    pass\n", encoding="utf-8")
        errors, _ = validator.validate_python_script_ast(broken, "syntax_err.py")
        self.assertEqual([e.code for e in errors], ["AST_SYNTAX_ERROR"])

        doc_only = self.tmp / "doc_only.py"
        doc_only.write_text(
            '"""Example docs mentioning eval() and os.system() are not calls."""\n'
            "VALUE = 42\n",
            encoding="utf-8",
        )
        errors_doc, _ = validator.validate_python_script_ast(doc_only, "doc_only.py")
        self.assertEqual(errors_doc, [])

    def test_cli_check_script_and_json_output(self) -> None:
        safe = self.tmp / "safe.py"
        safe.write_text("import json\nprint(json.dumps({'ok': True}))\n", encoding="utf-8")
        rc, out = self._run_cli(["--check-script", str(safe), "--json"])
        self.assertEqual(rc, 0)
        payload = json.loads(out)
        self.assertTrue(payload["ok"])
        self.assertEqual(payload["mode"], "script")
        self.assertEqual(payload["scripts_checked"], 1)
        self.assertEqual(payload["errors"], [])

        bad = self.tmp / "bad.py"
        bad.write_text("import socket\n", encoding="utf-8")
        rc_bad, out_bad = self._run_cli(["--check-script", str(bad), "--json"])
        self.assertEqual(rc_bad, 1)
        payload_bad = json.loads(out_bad)
        self.assertFalse(payload_bad["ok"])
        self.assertEqual(payload_bad["errors"][0]["code"], "AST_FORBIDDEN_NETWORK_IMPORT")

    def test_cli_repo_json_strict_passes_on_workspace(self) -> None:
        rc, out = self._run_cli(["--strict", "--json"])
        self.assertEqual(rc, 0, out)
        payload = json.loads(out)
        self.assertTrue(payload["ok"])
        self.assertEqual(payload["mode"], "repository")
        self.assertGreaterEqual(payload["skills_checked"], 52)
        self.assertEqual(payload["errors"], [])


if __name__ == "__main__":
    unittest.main()
