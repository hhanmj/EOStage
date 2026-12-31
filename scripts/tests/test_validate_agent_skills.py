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
    manifest_name: str = "skill.json",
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
        (skill_dir / manifest_name).write_text(json.dumps(manifest), encoding="utf-8")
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
            body=(
                "See [guide](references/guide.md) and `scripts/calc.py`.\n"
                "Inline syntax example `[title](not-a-real-file.md)` must be ignored.\n"
            ),
        )
        (skill / "references").mkdir()
        (skill / "references" / "guide.md").write_text("# Guide\n", encoding="utf-8")
        (skill / "scripts").mkdir()
        (skill / "scripts" / "calc.py").write_text(
            "import json\n"
            "import math\n\n"
            "class Runner:\n"
            "    def run(self) -> int:\n"
            "        return 1\n\n"
            "class Driver:\n"
            "    def __init__(self) -> None:\n"
            "        self.runner = Runner()\n"
            "    def execute(self) -> str:\n"
            "        return json.dumps({'ok': self.runner.run(), 'pi': math.pi})\n",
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

    def test_structured_negative_capabilities_and_word_boundary_auth(self) -> None:
        _write_skill(
            self.tmp,
            "structured-valid",
            extra_fm="non_goals:\n  - No authentication required for offline runs\n  - Remote execution\n",
            boundaries="",
        )
        _write_skill(
            self.tmp,
            "structured-dup",
            extra_fm="out_of_scope:\n  - No credentials required\n  - Cloud export\n  - cloud export\n",
            boundaries="",
        )
        _write_skill(
            self.tmp,
            "structured-no-auth",
            extra_fm="non_goals:\n  - Authoritative cloud export\n",
            boundaries="",
        )
        _write_skill(
            self.tmp,
            "author-trick",
            boundaries=(
                "## Boundaries\n\n"
                "- Note: authored by team.\n"
                "- Out of scope: cloud sync.\n"
            ),
        )
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        pairs = {(e["path"], e["code"]) for e in report["errors"]}
        self.assertIn(("structured-dup/SKILL.md", "NEGCAP_DUPLICATE_ENTRY"), pairs)
        self.assertIn(("structured-no-auth/SKILL.md", "BOUNDARIES_MISSING_AUTH"), pairs)
        self.assertIn(("author-trick/SKILL.md", "BOUNDARIES_MISSING_AUTH"), pairs)
        self.assertFalse(any(p.startswith("structured-valid/") for p, _ in pairs))

    def test_allowed_tools_validated_against_catalog(self) -> None:
        _write_skill(
            self.tmp,
            "good-tools",
            extra_fm="allowed-tools:\n  - geo_inspect\n  - skill_read\n",
        )
        _write_skill(
            self.tmp,
            "bad-tools",
            extra_fm="allowed-tools:\n  - made_up_alias\n",
        )
        report = validator.validate_repository(
            self.tmp,
            explicit_roots=[self.tmp],
            check_catalog=True,
            tool_catalog_path=validator.DEFAULT_TOOL_CATALOG,
        )
        self.assertFalse(report["ok"])
        pairs = {(e["path"], e["code"]) for e in report["errors"]}
        self.assertIn(("bad-tools/SKILL.md", "FRONTMATTER_UNKNOWN_TOOL"), pairs)
        self.assertFalse(any(p.startswith("good-tools/") for p, _ in pairs))

    def test_unapproved_manifest_allow_network_rejected_and_negcap_merged(self) -> None:
        skill = _write_skill(
            self.tmp,
            "self-grant-net",
            manifest={"allow_network": True, "non_goals": ["No authentication required"]},
            manifest_name="skill.json",
            boundaries="",
        )
        (skill / "plugin.json").write_text(
            json.dumps({"out_of_scope": ["Cloud mutation", "cloud mutation"]}),
            encoding="utf-8",
        )
        (skill / "scripts").mkdir()
        (skill / "scripts" / "fetch.py").write_text("import socket\n", encoding="utf-8")
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        codes = {e["code"] for e in report["errors"]}
        self.assertIn("MANIFEST_UNAPPROVED_NETWORK", codes)
        self.assertIn("AST_FORBIDDEN_NETWORK_IMPORT", codes)
        self.assertIn("NEGCAP_DUPLICATE_ENTRY", codes)

    def test_fenced_boundaries_and_h1_terminator(self) -> None:
        fenced = (
            "```markdown\n"
            "## Boundaries\n\n"
            "- Auth prerequisites: none\n"
            "- Out of scope: fake\n"
            "```\n"
        )
        _write_skill(self.tmp, "fenced-fake", body=fenced, boundaries="")
        h1_section = (
            "## Boundaries\n\n"
            "- Auth prerequisites: none\n"
            "# Next Section\n"
            "Out of scope: should not leak from H1 section.\n"
        )
        _write_skill(self.tmp, "h1-split", body=h1_section, boundaries="")
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        pairs = {(e["path"], e["code"]) for e in report["errors"]}
        self.assertIn(("fenced-fake/SKILL.md", "BOUNDARIES_MISSING"), pairs)
        self.assertIn(("h1-split/SKILL.md", "BOUNDARIES_MISSING_OUT_OF_SCOPE"), pairs)

    def test_reference_path_traversal_forbidden_schemes_and_missing_rejected(self) -> None:
        _write_skill(
            self.tmp,
            "traversal-skill",
            body=(
                "Escape: [secret](../outside.md)\n"
                "Encoded: [enc](%2e%2e/outside.md)\n"
                "Abs: [abs](/etc/hosts)\n"
                "File: [local](file:///etc/passwd)\n"
                "JS: [xss](javascript:alert(1))\n"
                "Data: [d](data:text/html,hi)\n"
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
        self.assertIn("REF_FORBIDDEN_SCHEME", codes)
        self.assertIn("REF_MISSING", codes)

    def test_dotfiles_shebangs_shell_scripts_and_symlinks_rejected(self) -> None:
        skill = _write_skill(self.tmp, "hidden-stuff")
        hidden_dir = skill / ".hidden"
        hidden_dir.mkdir()
        (hidden_dir / "evil.py").write_text("import socket\n", encoding="utf-8")
        (skill / "scripts").mkdir()
        (skill / "scripts" / "runner").write_text(
            "#!/usr/bin/env python3\neval('1+1')\n", encoding="utf-8"
        )
        (skill / "scripts" / "run.sh").write_text("#!/bin/sh\necho hi\n", encoding="utf-8")
        report = validator.validate_repository(
            self.tmp, explicit_roots=[self.tmp], check_catalog=False
        )
        self.assertFalse(report["ok"])
        codes = {e["code"] for e in report["errors"]}
        self.assertIn("AST_FORBIDDEN_NETWORK_IMPORT", codes)
        self.assertIn("AST_FORBIDDEN_EXEC", codes)
        self.assertIn("HOST_SCRIPT_FORBIDDEN", codes)

    def test_symlink_root_skill_dir_file_and_script_ancestor_rejected(self) -> None:
        if not hasattr(os, "symlink"):
            self.skipTest("symlinks unavailable on this platform")
        outside = self.tmp / "external_dir"
        outside.mkdir()
        (outside / "external.md").write_text("external", encoding="utf-8")
        (outside / "script.py").write_text("x = 1\n", encoding="utf-8")
        roots = self.tmp / "roots"
        roots.mkdir()
        skill = _write_skill(roots, "symlink-skill", body="See [link](references/link.md)\n")
        refs = skill / "references"
        refs.mkdir()
        try:
            os.symlink(outside / "external.md", refs / "link.md")
            os.symlink(outside, roots / "linked-skill")
            sym_parent = self.tmp / "sym_parent"
            os.symlink(outside, sym_parent)
        except OSError:
            self.skipTest("symlink creation disallowed in this environment")

        report = validator.validate_repository(
            self.tmp, explicit_roots=[roots], check_catalog=False
        )
        self.assertFalse(report["ok"])
        codes = {e["code"] for e in report["errors"]}
        self.assertIn("SYMLINK_FORBIDDEN", codes)
        self.assertIn("REF_SYMLINK_ESCAPE", codes)

        errors_anc, _ = validator.validate_python_script_ast(
            sym_parent / "script.py", "sym_parent/script.py"
        )
        self.assertIn("AST_SYMLINK_SCRIPT", {e.code for e in errors_anc})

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

    def test_ast_blocks_aliased_subprocess_os_platform_loader_and_asyncio(self) -> None:
        script = self.tmp / "bad_proc.py"
        script.write_text(
            "import subprocess as sp\n"
            "import posix\n"
            "import nt\n"
            "import _posixsubprocess\n"
            "import _ctypes\n"
            "import _imp\n"
            "import code\n"
            "import importlib.util\n"
            "import importlib.machinery\n"
            "import asyncio\n"
            "from os import system as run_cmd\n"
            "from operator import *\n"
            "p = sp\n"
            "p.Popen(['id'])\n"
            "run_cmd('echo hi')\n"
            "asyncio.create_subprocess_shell('id')\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_proc.py")
        codes = {e.code for e in errors}
        self.assertIn("AST_FORBIDDEN_SUBPROCESS_IMPORT", codes)
        self.assertIn("AST_FORBIDDEN_SUBPROCESS_CALL", codes)
        self.assertIn("AST_FORBIDDEN_OS_CALL", codes)
        self.assertIn("AST_FORBIDDEN_IMPORT", codes)
        self.assertIn("AST_WILDCARD_IMPORT", codes)
        self.assertGreaterEqual(sum(1 for e in errors if e.code == "AST_FORBIDDEN_IMPORT"), 8)

    def test_ast_blocks_value_refs_unpack_namedexpr_getattr_and_mro_attrs(self) -> None:
        script = self.tmp / "bad_refl.py"
        script.write_text(
            "from builtins import getattr as ga, globals as gl\n"
            "table = [eval]\n"
            "a, (b, c) = (exec, (gl, ga))\n"
            "if (h := eval):\n"
            "    h('1+1')\n"
            "c(object, '__subclasses__')\n"
            "x = ().__class__.__bases__\n"
            "y = x.__mro__\n"
            "z = gen.gi_frame.f_globals\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_refl.py")
        codes = {e.code for e in errors}
        self.assertIn("AST_FORBIDDEN_VALUE_REF", codes)
        self.assertIn("AST_FORBIDDEN_EXEC", codes)
        self.assertIn("AST_GETATTR_FORBIDDEN_TARGET", codes)
        self.assertIn("AST_FORBIDDEN_REFLECTION", codes)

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
        urllib_only_errors, _ = validator.validate_python_script_ast(
            script, "bad_net.py", legacy_exemptions=frozenset({"urllib"})
        )
        self.assertEqual(
            sum(1 for e in urllib_only_errors if e.code == "AST_FORBIDDEN_NETWORK_IMPORT"), 2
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

    def test_ast_blocks_unsafe_rmtree_folding_and_long_sensitive_paths(self) -> None:
        padding = "x" * 600
        script = self.tmp / "bad_paths.py"
        script.write_text(
            "import shutil\n"
            "from pathlib import Path\n"
            "shutil.rmtree('/')\n"
            "shutil.rmtree(path=target_var)\n"
            "shutil.rmtree(Path('a', '..', 'b'))\n"
            "shutil.rmtree(Path('~/data').expanduser())\n"
            "p1 = Path('~/.eostage').joinpath('lineage.jsonl')\n"
            "p2 = Path('~/.cdsapirc')\n"
            "p3 = Path('~/.urs_cookies')\n"
            "p4 = Path('~/.config', 'gcloud', 'application_default_credentials.json')\n"
            "p5 = Path('~/.config/earthengine')\n"
            "p6 = '/proc/self/environ'\n"
            "p7 = '~/.kube/config'\n"
            "p8 = '~/.gnupg/secring'\n"
            f"LONG = '{padding} ~/.ssh/id_rsa'\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_paths.py")
        rmtree_hits = [e for e in errors if e.code == "AST_UNSAFE_RMTREE"]
        self.assertGreaterEqual(len(rmtree_hits), 4)
        sensitive_msgs = " ".join(e.message for e in errors if e.code == "AST_SENSITIVE_PATH")
        for expected in (
            "zone_f_eostage",
            "zone_f_lineage",
            "cdsapirc",
            "urs_cookies",
            "gcloud_adc",
            "earthengine_config",
            "proc_environ",
            "kube_dir",
            "gnupg_dir",
            "ssh_dir",
        ):
            self.assertIn(expected, sensitive_msgs)

    def test_ast_rmtree_rejects_fstring_and_absolute_right_operand(self) -> None:
        script = self.tmp / "bad_rmtree_edge.py"
        script.write_text(
            "import shutil\n"
            "from pathlib import Path\n"
            "target = 'tmp_dir'\n"
            "shutil.rmtree(f'{target}')\n"
            "shutil.rmtree(f'safe/{target}')\n"
            "shutil.rmtree(Path('safe') / '/')\n"
            "shutil.rmtree(Path('safe') / '/etc')\n"
            "shutil.rmtree(Path('safe').joinpath('/etc'))\n"
            "shutil.rmtree(Path('safe') / 'C:\\\\Windows')\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_rmtree_edge.py")
        rmtree_hits = [e for e in errors if e.code == "AST_UNSAFE_RMTREE"]
        self.assertEqual(len(rmtree_hits), 6, errors)
        # Constant literal f-string without interpolation remains safe relative path.
        safe = self.tmp / "safe_rmtree.py"
        safe.write_text(
            "import shutil\n"
            "from pathlib import Path\n"
            "shutil.rmtree(f'build/cache')\n"
            "shutil.rmtree(Path('build') / 'cache')\n",
            encoding="utf-8",
        )
        safe_errors, _ = validator.validate_python_script_ast(safe, "safe_rmtree.py")
        self.assertEqual(safe_errors, [])

    def test_ast_blocks_asyncio_subprocess_submodule_imports_and_calls(self) -> None:
        script = self.tmp / "bad_asyncio_sub.py"
        script.write_text(
            "import asyncio.subprocess as asp\n"
            "from asyncio.subprocess import create_subprocess_shell, create_subprocess_exec as exec_sub\n"
            "from asyncio import subprocess as asp2\n"
            "asp.create_subprocess_shell('id')\n"
            "create_subprocess_shell('id')\n"
            "exec_sub('id')\n"
            "asp2.create_subprocess_exec('id')\n",
            encoding="utf-8",
        )
        errors, _ = validator.validate_python_script_ast(script, "bad_asyncio_sub.py")
        import_hits = [e for e in errors if e.code == "AST_FORBIDDEN_SUBPROCESS_IMPORT"]
        call_hits = [e for e in errors if e.code == "AST_FORBIDDEN_SUBPROCESS_CALL"]
        self.assertGreaterEqual(len(import_hits), 3, errors)
        self.assertGreaterEqual(len(call_hits), 4, errors)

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
