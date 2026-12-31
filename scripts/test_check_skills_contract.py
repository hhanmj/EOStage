#!/usr/bin/env python3
"""Unit tests for scripts/check_skills_contract.py (stdlib only)."""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import check_skills_contract as validator  # noqa: E402
import sync_builtin_skills_catalog as sync  # noqa: E402


def _seed_sync_repo(root: Path) -> dict[str, Path]:
    """Create a minimal skills tree + manifest + generated TS files in sync."""
    skills = root / "skills"
    skills.mkdir()
    ids = ["geo-demo"] + [meta["id"] for meta in sync.NEW_SKILL_METADATA]
    for sid in ids:
        skill_dir = _write_skill(
            skills, sid, f"---\nname: {sid}\ndescription: Demo skill.\n---\n\n# Demo\n"
        )
        if sid == "geo-demo":
            (skill_dir / "references").mkdir()
            (skill_dir / "references" / "guide.md").write_text("# Guide\n", encoding="utf-8")
    meta_by_id = {meta["id"]: meta for meta in sync.NEW_SKILL_METADATA}
    entries: list[dict[str, object]] = []
    for sid in ids:
        meta = meta_by_id.get(sid)
        if meta is not None:
            entries.append(
                {
                    key: meta[key]
                    for key in (
                        "id",
                        "nameZh",
                        "nameEn",
                        "discipline",
                        "disciplineLabel",
                        "badge",
                        "author",
                        "license",
                        "version",
                        "slashCommand",
                        "shortDescriptionZh",
                        "overviewZh",
                        "sharedComponents",
                        "sharedComponentNote",
                        "workbenchTool",
                        "exampleTasks",
                    )
                }
            )
        else:
            entries.append(
                {
                    "id": sid,
                    "nameZh": "地理演示",
                    "nameEn": "Geo Demo",
                    "discipline": "insar-sar",
                    "disciplineLabel": "遥感",
                    "badge": "官方",
                    "author": "EOStage",
                    "license": "MIT",
                    "version": "1.0.0",
                    "slashCommand": f"/{sid}",
                    "shortDescriptionZh": "演示",
                    "overviewZh": "演示概述",
                    "sharedComponents": [],
                    "sharedComponentNote": "",
                    "workbenchTool": None,
                    "exampleTasks": [],
                }
            )
    manifest = root / "manifest.json"
    manifest.write_text(
        json.dumps({"schemaVersion": 2, "skills": entries}, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    catalog = root / "geoscienceSkillsCatalog.ts"
    catalog.write_text(
        "export const GEOSCIENCE_SKILL_PACKAGES: readonly GeoscienceSkillPackage[] = [];",
        encoding="utf-8",
    )
    payloads = root / "geoscienceSkillsPayloads.ts"
    payloads.write_text(
        "export const GEOSCIENCE_SKILL_PAYLOADS: Readonly<Record<string, GeoscienceSkillPayload>> = {};",
        encoding="utf-8",
    )
    manifest_text, catalog_text, payloads_text = sync.build_synced_outputs(
        skills, manifest, catalog, payloads
    )
    manifest.write_text(manifest_text, encoding="utf-8")
    catalog.write_text(catalog_text, encoding="utf-8")
    payloads.write_text(payloads_text, encoding="utf-8")
    return {"skills": skills, "manifest": manifest, "catalog": catalog, "payloads": payloads}


def _write_skill(
    root: Path,
    slug: str,
    skill_md: str,
    extra_files: dict[str, str | bytes] | None = None,
) -> Path:
    skill_dir = root / slug
    skill_dir.mkdir(parents=True, exist_ok=True)
    (skill_dir / "SKILL.md").write_text(skill_md, encoding="utf-8")
    for rel, content in (extra_files or {}).items():
        target = skill_dir / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, bytes):
            target.write_bytes(content)
        else:
            target.write_text(content, encoding="utf-8")
    return skill_dir


SIMPLE_SKILL_MD = "---\nname: {slug}\ndescription: Sample skill.\n---\n\n# Sample\n"


class CheckSkillsContractTests(unittest.TestCase):
    def test_repo_bundled_skills_pass_contract(self) -> None:
        count, errors = validator.run_contract_validation()
        self.assertGreaterEqual(count, validator.MIN_BUILTIN_SKILL_COUNT)
        self.assertEqual(errors, [], f"Unexpected repo validation errors: {errors}")

    def test_valid_multiline_yaml_and_nested_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            skill_dir = _write_skill(
                root,
                "sar-demo",
                "---\n"
                "name: sar-demo\n"
                "description: >-\n"
                "  Multi-line folded description for SAR workflows\n"
                "  with progressive disclosure.\n"
                "license: MIT\n"
                "compatibility: Python 3.10+\n"
                "allowed-tools:\n"
                "  - skill_read\n"
                "metadata:\n"
                "  author: EOStage Science\n"
                "  version: 1.0.0\n"
                "---\n\n"
                "# SAR Demo\n",
                extra_files={"assets/palette.json": '{"stops": [0, 1]}\n'},
            )
            errors = validator.validate_skill_directory(skill_dir)
            self.assertEqual(errors, [])

    def test_rejects_unknown_frontmatter_key_and_length_limits(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            long_desc = "a" * 1025
            long_compat = "b" * 501
            skill_dir = _write_skill(
                root,
                "bad-meta",
                "---\n"
                "name: wrong-slug\n"
                f"description: {long_desc}\n"
                f"compatibility: {long_compat}\n"
                "custom-unknown: true\n"
                "---\n\n"
                "# Bad Meta\n",
            )
            errors = validator.validate_skill_directory(skill_dir)
            joined = "\n".join(errors)
            self.assertIn("unexpected frontmatter keys", joined)
            self.assertIn("must match directory name", joined)
            self.assertIn("exceeds 1024", joined)
            self.assertIn("exceeds 500", joined)

    def test_rejects_skill_md_over_500_lines(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            body = "\n".join(f"Line {i}" for i in range(505))
            skill_dir = _write_skill(
                root,
                "too-long",
                "---\nname: too-long\ndescription: Too many lines.\n---\n\n" + body + "\n",
            )
            errors = validator.validate_skill_directory(skill_dir)
            self.assertTrue(any("500-line progressive disclosure limit" in e for e in errors))

    def test_ast_guard_rejects_dangerous_calls_shadowing_paths_and_cp1252(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bad_path = "/" + "Users/alice/secret.tif"
            win_path = "C:" + "\\Users\\bob\\data.tif"
            skill_dir = _write_skill(
                root,
                "unsafe-scripts",
                "---\nname: unsafe-scripts\ndescription: Script guard test.\n---\n\n# Unsafe\n",
                extra_files={
                    "scripts/json.py": (
                        "import os\n"
                        "import subprocess\n"
                        "from os import system as run_sh\n"
                        f'P1 = "{bad_path}"\n'
                        f'P2 = r"{win_path}"\n'
                        "eval('1+1')\n"
                        "exec('x=1')\n"
                        "os.system('echo hi')\n"
                        "os.popen('ls')\n"
                        "run_sh('id')\n"
                        "subprocess.run('ls', shell=True)\n"
                        "print('Status: \\u2705 ok')\n"
                    ),
                },
            )
            errors = validator.validate_skill_directory(skill_dir)
            joined = "\n".join(errors)
            self.assertIn("shadows Python stdlib module 'json'", joined)
            self.assertIn("personal/machine path prefix", joined)
            self.assertIn("forbidden dynamic execution call 'eval()'", joined)
            self.assertIn("forbidden dynamic execution call 'exec()'", joined)
            self.assertIn("forbidden call 'os.system()'", joined)
            self.assertIn("forbidden call 'os.popen()'", joined)
            self.assertIn("forbidden OS shell call 'run_sh()'", joined)
            self.assertIn("unsafe 'subprocess.run(..., shell=True)'", joined)
            self.assertIn("Windows CP1252", joined)
            self.assertIn("no matching test_*.py unit test", joined)

    def test_localized_metadata_detects_missing_ja_and_cjk_leak_in_en(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_skill(
                root,
                "geo-sample",
                "---\nname: geo-sample\ndescription: Sample skill.\n---\n\n# Geo Sample\n",
            )
            manifest_path = root / "manifest.json"
            manifest_path.write_text(
                json.dumps(
                    {
                        "skills": [
                            {
                                "id": "geo-sample",
                                "nameZh": "地理示例",
                                "nameEn": "Geo 示例",
                                "shortDescriptionZh": "示例描述",
                                "slashCommand": "/geo-sample",
                                "license": "MIT",
                                "version": "1.0.0",
                            }
                        ]
                    },
                    ensure_ascii=False,
                ),
                encoding="utf-8",
            )
            locale_path = root / "pluginsLocale.ts"
            locale_path.write_text(
                "export const BUNDLED_PLUGIN_LOCALIZATION = {};\n"
                "export const GEOSCIENCE_SKILL_JA_NAMES: Record<string, string> = {\n"
                "};\n",
                encoding="utf-8",
            )
            errors = validator.validate_localized_metadata(root, manifest_path, locale_path)
            joined = "\n".join(errors)
            self.assertIn("CJK character leaked into English field 'nameEn'", joined)
            self.assertIn("missing Japanese (ja) localized title", joined)

    def test_manifest_file_entries_reject_bytecode_cache_missing_files_and_count_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_skill(
                root,
                "geo-sample",
                "---\nname: geo-sample\ndescription: Sample skill.\n---\n\n# Geo Sample\n",
                extra_files={"scripts/run.py": "print('ok')\n"},
            )
            manifest_path = root / "manifest.json"

            def _errors(files: list[dict[str, object]], file_count: int | None = None) -> list[str]:
                entry: dict[str, object] = {
                    "id": "geo-sample",
                    "nameZh": "地理示例",
                    "nameEn": "Geo Sample",
                    "shortDescriptionZh": "示例描述",
                    "slashCommand": "/geo-sample",
                    "license": "MIT",
                    "version": "1.0.0",
                    "files": files,
                }
                if file_count is not None:
                    entry["fileCount"] = file_count
                manifest_path.write_text(
                    json.dumps(
                        {"totalSkills": 1, "skillCount": 1, "skills": [entry]},
                        ensure_ascii=False,
                    ),
                    encoding="utf-8",
                )
                return validator.validate_localized_metadata(root, manifest_path, None)

            real_files: list[dict[str, object]] = [
                {"path": "SKILL.md", "sizeBytes": 1, "kind": "skill_md"},
                {"path": "scripts/run.py", "sizeBytes": 13, "kind": "script"},
            ]
            self.assertEqual(_errors(real_files, file_count=2), [])

            cache_file = root / "geo-sample" / "scripts" / "__pycache__" / "run.cpython-313.pyc"
            cache_file.parent.mkdir(parents=True, exist_ok=True)
            cache_file.write_bytes(b"\xf3\r\r\n")
            cache_entry: dict[str, object] = {
                "path": "scripts/__pycache__/run.cpython-313.pyc",
                "sizeBytes": 4,
                "kind": "script",
            }
            joined = "\n".join(_errors([*real_files, cache_entry], file_count=3))
            self.assertIn("Python bytecode cache must not be listed", joined)

            stale_entry: dict[str, object] = {
                "path": "scripts/missing.py",
                "sizeBytes": 1,
                "kind": "script",
            }
            joined = "\n".join(_errors([*real_files, stale_entry], file_count=7))
            self.assertIn("listed file does not exist on disk", joined)
            self.assertIn("'fileCount' (7) does not match listed files (3)", joined)

    def test_catalog_sync_skips_python_bytecode_caches(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            skill_dir = _write_skill(
                Path(tmp),
                "geo-sample",
                "---\nname: geo-sample\ndescription: Sample skill.\n---\n\n# Geo Sample\n",
                extra_files={
                    "scripts/run.py": "print('ok')\n",
                    "scripts/stale.pyc": "binary",
                    "scripts/__pycache__/run.cpython-313.pyc": "binary",
                },
            )
            files_meta, total_bytes = sync.collect_disk_files(skill_dir)
            self.assertEqual([f["path"] for f in files_meta], ["SKILL.md", "scripts/run.py"])
            self.assertEqual(total_bytes, sum(f["sizeBytes"] for f in files_meta))

    def test_catalog_sync_check_is_bidirectional_and_catches_content_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _seed_sync_repo(Path(tmp))
            check = sync.check_sync(repo["skills"], repo["manifest"], repo["catalog"], repo["payloads"])
            self.assertEqual(check, [], f"seeded repo should be in sync: {check}")

            # Disk-only edit: SKILL.md changes without re-running sync.
            skill_md = repo["skills"] / "geo-demo" / "SKILL.md"
            skill_md.write_text(skill_md.read_text(encoding="utf-8") + "Extra line\n", encoding="utf-8")
            joined = "\n".join(
                sync.check_sync(repo["skills"], repo["manifest"], repo["catalog"], repo["payloads"])
            )
            self.assertIn("manifest.json:geo-demo: sizeBytes drift for 'SKILL.md'", joined)
            self.assertIn("geoscienceSkillsPayloads.ts:geo-demo: SKILL.md content hash drift", joined)

            # New disk file that never made it into the manifest or payload.
            new_ref = repo["skills"] / "geo-demo" / "references" / "new.md"
            new_ref.write_text("# New\n", encoding="utf-8")
            joined = "\n".join(
                sync.check_sync(repo["skills"], repo["manifest"], repo["catalog"], repo["payloads"])
            )
            self.assertIn("manifest.json:geo-demo: disk file not listed in manifest.json: references/new.md", joined)
            self.assertIn("out of sync with ui/public/skills on disk", joined)

            # Manifest-only edit: a synthetic skill without a directory.
            manifest = json.loads(repo["manifest"].read_text(encoding="utf-8"))
            manifest["skills"].append(dict(manifest["skills"][0], id="ghost-skill"))
            repo["manifest"].write_text(
                json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8"
            )
            joined = "\n".join(
                sync.check_sync(repo["skills"], repo["manifest"], repo["catalog"], repo["payloads"])
            )
            self.assertIn("manifest.json: skill 'ghost-skill' has no directory", joined)
            self.assertIn("geoscienceSkillsCatalog.ts: missing package 'ghost-skill'", joined)
            self.assertIn("geoscienceSkillsPayloads.ts: missing payload for 'ghost-skill'", joined)

    def _script_errors(self, source: str, rel: str = "scripts/a.py") -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            skill_dir = _write_skill(
                Path(tmp),
                "geo-demo",
                SIMPLE_SKILL_MD.format(slug="geo-demo"),
                extra_files={rel: source, "scripts/test_a.py": "print('ok')\n"},
            )
            return validator.validate_skill_directory(skill_dir)

    def test_ast_guard_blocks_shell_keyword_variants_alias_and_subprocess_helpers(self) -> None:
        cases = {
            "shell=flag": ("import subprocess\nflag = True\nsubprocess.run('ls', shell=flag)\n", "shell=<dynamic>"),
            "shell=0": ("import subprocess\nsubprocess.run('ls', shell=0)\n", "shell=<dynamic>"),
            "kwargs": ("import subprocess\nkw = {}\nsubprocess.run('ls', **kw)\n", "**kwargs"),
            "module alias": ("import subprocess as sp\nsp.run('ls', shell=True)\n", "'sp.run(..., shell=True)'"),
            "getoutput": ("import subprocess\nsubprocess.getoutput('ls')\n", "forbidden call 'subprocess.getoutput()'"),
            "getstatusoutput": (
                "from subprocess import getstatusoutput as gs\ngs('ls')\n",
                "forbidden subprocess shell call 'gs()'",
            ),
        }
        for label, (source, needle) in cases.items():
            with self.subTest(label=label):
                joined = "\n".join(self._script_errors(source))
                self.assertIn(needle, joined)

        safe = (
            "import subprocess\n"
            "subprocess.run(['ls'], shell=False, capture_output=True, text=True)\n"
            "subprocess.Popen(['ls'], stdout=subprocess.PIPE)\n"
        )
        self.assertEqual(self._script_errors(safe), [])

    def test_ast_guard_blocks_dynamic_execution_indirection_and_banned_modules(self) -> None:
        cases = {
            "compile": ("compile('1', '<x>', 'eval')\n", "forbidden dynamic compilation call 'compile()'"),
            "__import__": ("__import__('os')\n", "forbidden dynamic import call '__import__()'"),
            "eval value": ("f = eval\nf('1+1')\n", "forbidden reference to 'eval' as a value"),
            "os.system value": (
                "import os\nfn = os.system\nfn('ls')\n",
                "forbidden reference to 'os.system' as a value",
            ),
            "os.popen value": (
                "import os as o\nfn = o.popen\n",
                "forbidden reference to 'o.popen' as a value",
            ),
            "os.exec": ("import os\nos.execv('/bin/ls', ['ls'])\n", "forbidden call 'os.execv()'"),
            "os.spawn": (
                "from os import spawnv as sp\nsp(0, '/bin/ls', ['ls'])\n",
                "forbidden OS shell call 'sp()'",
            ),
            "pty.spawn": ("import pty\npty.spawn(['ls'])\n", "forbidden call 'pty.spawn()'"),
            "getattr banned": (
                "import os\nf = getattr(os, 'system')\n",
                "getattr indirection to banned callable 'system'",
            ),
            "getattr dynamic": (
                "import os\nname = 'system'\nf = getattr(os, name)\n",
                "dynamic getattr attribute name is not allowed",
            ),
            "dynamic import_module": (
                "import importlib\nname = 'json'\nm = importlib.import_module(name)\n",
                "dynamic import call 'importlib.import_module()' requires a constant module name",
            ),
            "ctypes": ("import ctypes\n", "forbidden module import 'ctypes'"),
            "pickle": ("import pickle\npickle.loads(b'')\n", "forbidden module import 'pickle'"),
            "marshal": ("from marshal import loads\n", "forbidden module import 'from marshal import ...'"),
            "shelve": ("import shelve\n", "forbidden module import 'shelve'"),
        }
        for label, (source, needle) in cases.items():
            with self.subTest(label=label):
                joined = "\n".join(self._script_errors(source))
                self.assertIn(needle, joined)

        legitimate = (
            "import importlib\n"
            "import sys\n"
            "catalog = importlib.import_module('json')"
            "\n"
            "step = getattr(catalog, 'dumps', None)\n"
            "tty = getattr(catalog, 'loads')\n"
            "version = sys.version\n"
        )
        self.assertEqual(self._script_errors(legitimate), [])

    def test_ast_guard_blocks_indirect_subprocess_refs_sys_modules_and_chained_calls(self) -> None:
        cases = {
            "getattr Popen": (
                "import subprocess\ngetattr(subprocess, 'Popen')('id', shell=True)\n",
                "getattr indirection to banned callable 'Popen'",
            ),
            "getattr check_output": (
                "import subprocess\ngetattr(subprocess, 'check_output')(['id'])\n",
                "getattr indirection to banned callable 'check_output'",
            ),
            "Popen bound as value": (
                "import subprocess\nfn = subprocess.Popen\nfn('id', shell=True)\n",
                "forbidden reference to 'subprocess.Popen' as a value",
            ),
            "run alias as value": (
                "from subprocess import run\nf = run\n",
                "forbidden reference to 'run' as a value",
            ),
            "partial subprocess.run": (
                "import functools, subprocess\n"
                "functools.partial(subprocess.run, shell=True)('id')\n",
                "forbidden functools.partial applied to banned callable 'subprocess.run'",
            ),
            "sys.modules subscript": (
                "import sys\nsys.modules['os'].system('id')\n",
                "forbidden sys.modules access (dynamic module registry)",
            ),
            "from sys import modules": (
                "from sys import modules\n",
                "forbidden import 'from sys import modules'",
            ),
            "subscript receiver call": (
                "import subprocess as sp\nholder = [sp]\nholder[0].Popen('id', shell=True)\n",
                "forbidden 'Popen()' call on a chained or subscripted receiver",
            ),
            "chained call receiver": (
                "import sys\ntype(sys)('os').system('id')\n",
                "forbidden 'system()' call on a chained or subscripted receiver",
            ),
            "call result receiver": (
                "import os\ndef pick():\n    return os\npick().system('id')\n",
                "forbidden 'system()' call on a chained or subscripted receiver",
            ),
            "import_module os": (
                "import importlib\nimportlib.import_module('os')\n",
                "import call 'importlib.import_module()' dynamically loads managed module 'os' ('os')",
            ),
            "import_module subprocess": (
                "import importlib\nimportlib.import_module('subprocess.exec')\n",
                "dynamically loads managed module 'subprocess' ('subprocess.exec')",
            ),
            "import_module sys": (
                "from importlib import import_module\nimport_module(name='sys')\n",
                "import call 'import_module()' dynamically loads managed module 'sys' ('sys')",
            ),
            "import_module builtins": (
                "import importlib as il\nil.import_module('builtins')\n",
                "dynamically loads managed module 'builtins' ('builtins')",
            ),
        }
        for label, (source, needle) in cases.items():
            with self.subTest(label=label):
                joined = "\n".join(self._script_errors(source))
                self.assertIn(needle, joined)

        legitimate = (
            "import importlib\n"
            "import subprocess\n"
            "import sys\n"
            "payload = importlib.import_module('json')\n"
            "sibling = importlib.import_module('.sibling')\n"
            "catalog = importlib.import_module('odcatalog')\n"
            "process = subprocess.Popen(['ls'], stdout=subprocess.PIPE, shell=False)\n"
            "result = subprocess.run(['ls'], shell=False, capture_output=True)\n"
            "from subprocess import check_output\n"
            "digest = check_output(['ls'], text=True)\n"
            "version = sys.version\n"
            "upper = str(1).upper()\n"
        )
        self.assertEqual(self._script_errors(legitimate), [])

    def test_ast_guard_blocks_constant_banned_imports_positional_shell_and_reflection_dispatch(self) -> None:
        cases = {
            "import_module ctypes": (
                "import importlib\nimportlib.import_module('ctypes')\n",
                "import call 'importlib.import_module()' targets banned module 'ctypes' ('ctypes')",
            ),
            "import_module pickle kwargs": (
                "from importlib import import_module\nimport_module(name='pickle')\n",
                "import call 'import_module()' targets banned module 'pickle' ('pickle')",
            ),
            "import_module dotted banned": (
                "import importlib as il\nil.import_module('pickle.loads')\n",
                "import call 'il.import_module()' targets banned module 'pickle' ('pickle.loads')",
            ),
            "import_module relative escape": (
                "import importlib\nimportlib.import_module('..ctypes')\n",
                "import call 'importlib.import_module()' relative import escapes the package: '..ctypes'",
            ),
            "popen positional shell": (
                "import subprocess\nsubprocess.Popen('id', 0, None, None, None, None, None, True, True)\n",
                "unsafe subprocess call 'subprocess.Popen(...)' passes positional arguments beyond args",
            ),
            "popen starargs": (
                "import subprocess\nopts = (['id'],)\nsubprocess.Popen(*opts)\n",
                "unsafe subprocess call 'subprocess.Popen(..., *args)' may forward shell positionally",
            ),
            "check_output starargs tail": (
                "import subprocess\nopts = (0, True)\nsubprocess.check_output(['id'], *opts)\n",
                "unsafe subprocess call 'subprocess.check_output(..., *args)'",
            ),
            "from-import positional": (
                "from subprocess import call\ncall(['id'], 0)\n",
                "unsafe subprocess call 'call(...)' passes positional arguments beyond args",
            ),
            "dunder builtins": (
                "x = __builtins__['eval']\n",
                "forbidden reflection reference to '__builtins__'",
            ),
            "builtins dict": (
                "import builtins\nf = builtins.__dict__['exec']\n",
                "forbidden reflection attribute access '.__dict__'",
            ),
            "function globals": (
                "def f():\n    pass\ng = f.__globals__\n",
                "forbidden reflection attribute access '.__globals__'",
            ),
            "globals call": ("x = globals()\n", "forbidden reflection call 'globals()'"),
            "locals call": (
                "def f():\n    return locals()\n",
                "forbidden reflection call 'locals()'",
            ),
            "vars call": ("import os\nx = vars(os)\n", "forbidden reflection call 'vars()'"),
            "vars value indirection": (
                "import os\nf = vars\nf(os)\n",
                "forbidden reference to 'vars' as a value",
            ),
            "operator attrgetter": (
                "import operator, os\noperator.attrgetter('system')(os)('id')\n",
                "forbidden reflection dispatcher 'operator.attrgetter()'",
            ),
            "from operator attrgetter": (
                "from operator import attrgetter\nimport os\nattrgetter('system')(os)\n",
                "forbidden reflection dispatcher 'attrgetter()'",
            ),
            "operator methodcaller": (
                "import operator\noperator.methodcaller('walk')\n",
                "forbidden reflection dispatcher 'operator.methodcaller()'",
            ),
            "functools.partial exec": (
                "import functools\nfunctools.partial(exec, 'x=1')\n",
                "forbidden functools.partial applied to banned callable 'exec'",
            ),
            "from functools partial os.system": (
                "from functools import partial\nimport os\npartial(os.system, 'id')\n",
                "forbidden functools.partial applied to banned callable 'os.system'",
            ),
        }
        for label, (source, needle) in cases.items():
            with self.subTest(label=label):
                joined = "\n".join(self._script_errors(source))
                self.assertIn(needle, joined)

        legitimate = (
            "import importlib\n"
            "import operator\n"
            "import subprocess\n"
            "from functools import partial\n"
            "\n"
            "def handler(value, extra):\n"
            "    return value\n"
            "\n"
            "sibling = importlib.import_module('.sibling')\n"
            "std = importlib.import_module('json')\n"
            "total = operator.add(1, 2)\n"
            "process = subprocess.Popen(['ls'], stdout=subprocess.PIPE, shell=False)\n"
            "callback = partial(handler, 1)\n"
        )
        self.assertEqual(self._script_errors(legitimate), [])

    def test_ast_guard_blocks_subprocess_function_aliases_partials_and_module_aliases(self) -> None:
        cases = {
            # PR #146 thread PRRT_kwDOV-KneM7HzSA7 exact reviewer examples
            "run assigned from subprocess.run": (
                'import subprocess\nrun = subprocess.run\nrun("echo test", shell=True)\n',
                "forbidden reference to 'subprocess.run' as a value",
            ),
            "partial(subprocess.run, shell=True)": (
                "from functools import partial\nimport subprocess\n"
                "partial(subprocess.run, shell=True)\n",
                "forbidden functools.partial applied to banned callable 'subprocess.run'",
            ),
            "functools.partial(subprocess.Popen, shell=True)": (
                "import functools, subprocess\n"
                "functools.partial(subprocess.Popen, shell=True)(['id'])\n",
                "forbidden functools.partial applied to banned callable 'subprocess.Popen'",
            ),
            "Popen alias then shell=True": (
                "import subprocess\np = subprocess.Popen\np('id', shell=True)\n",
                "forbidden reference to 'subprocess.Popen' as a value",
            ),
            "check_output alias then call": (
                "import subprocess\nc = subprocess.check_output\nc(['id'], 0)\n",
                "forbidden reference to 'subprocess.check_output' as a value",
            ),
            # Unchecked module aliasing must not slip past the attribute checks
            "module alias subprocess shell": (
                'import subprocess\nsp = subprocess\nsp.run("echo test", shell=True)\n',
                "unsafe 'sp.run(..., shell=True)'",
            ),
            "module alias chain subprocess": (
                'import subprocess\na = subprocess\nb = a\nb.Popen("id", shell=True)\n',
                "unsafe 'b.Popen(..., shell=True)'",
            ),
            "annotated module alias subprocess": (
                'import subprocess\nsp: object = subprocess\n'
                'sp.run("echo test", shell=True)\n',
                "unsafe 'sp.run(..., shell=True)'",
            ),
            "module alias positional shell": (
                'import subprocess\nsp = subprocess\nsp.Popen("id", 0, None, None, None, None, None, True)\n',
                "unsafe subprocess call 'sp.Popen(...)' passes positional arguments beyond args",
            ),
            "module alias os": (
                'import os\no = os\no.system("id")\n',
                "forbidden call 'o.system()'",
            ),
            "module alias importlib": (
                "import importlib\nil = importlib\nil.import_module('os')\n",
                "dynamically loads managed module 'os' ('os')",
            ),
            "module alias sys": (
                "import sys\ns = sys\ns.modules['os']\n",
                "forbidden sys.modules access (dynamic module registry)",
            ),
        }
        for label, (source, needle) in cases.items():
            with self.subTest(label=label):
                joined = "\n".join(self._script_errors(source))
                self.assertIn(needle, joined)

        legitimate = (
            "import subprocess\n"
            "sp = subprocess\n"
            "sp.run(['ls'], shell=False, capture_output=True)\n"
            "sp.Popen(['ls'], stdout=subprocess.PIPE)\n"
            "subprocess.run(['ls'], shell=False)\n"
        )
        self.assertEqual(self._script_errors(legitimate), [])

    def test_console_guard_requires_real_ast_reconfiguration(self) -> None:
        comment_only = (
            "# PYTHONUTF8=1 and sys.stdout.reconfigure(...) are only mentioned here\n"
            "print('Status: \\u2705 ok')\n"
        )
        joined = "\n".join(self._script_errors(comment_only))
        self.assertIn("Windows CP1252 UnicodeEncodeError", joined)

        stderr_write = "import sys\nsys.stderr.write('Status: \\u2705 ok')\n"
        joined = "\n".join(self._script_errors(stderr_write))
        self.assertIn("stdout/stderr write risks Windows CP1252", joined)

        real_guard = (
            "import sys\n"
            "sys.stdout.reconfigure(encoding='utf-8')\n"
            "sys.stderr.reconfigure(encoding='utf-8')\n"
            "print('Status: \\u2705 ok')\n"
            "sys.stderr.write('Status: \\u2705 ok')\n"
        )
        self.assertEqual(self._script_errors(real_guard), [])

    def test_non_utf8_and_syntax_error_scripts_are_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            skill_dir = _write_skill(
                Path(tmp),
                "geo-demo",
                SIMPLE_SKILL_MD.format(slug="geo-demo"),
                extra_files={
                    "scripts/binary_tool.py": b"print('\xff\xfe')\n",
                    "scripts/test_a.py": "print('ok')\n",
                },
            )
            joined = "\n".join(validator.validate_skill_directory(skill_dir))
            self.assertIn("file is not valid UTF-8", joined)

        joined = "\n".join(self._script_errors("def broken(:\n"))
        self.assertIn("Python syntax error", joined)

    def test_layout_rejects_symlinks_host_scripts_and_unknown_entries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            skill_dir = _write_skill(
                root,
                "geo-demo",
                SIMPLE_SKILL_MD.format(slug="geo-demo"),
                extra_files={
                    "scripts/run.sh": "#!/bin/sh\necho hi\n",
                    "scripts/run.ps1": "Write-Host hi\n",
                    "scripts/run.bat": "@echo off\n",
                    "scripts/extensionless": "hello\n",
                    "scripts/test_a.py": "print('ok')\n",
                    "docs/readme.md": "# docs\n",
                    "notes.txt": "notes\n",
                },
            )
            outside = root / "outside.txt"
            outside.write_text("secret\n", encoding="utf-8")
            symlink_file = skill_dir / "references" / "leak.md"
            symlink_file.parent.mkdir(parents=True, exist_ok=True)
            os.symlink(outside, symlink_file)

            joined = "\n".join(validator.validate_skill_directory(skill_dir))
            self.assertIn("symbolic links are not allowed in bundled skills: references/leak.md", joined)
            self.assertIn("unauthorized host script type '.sh': scripts/run.sh", joined)
            self.assertIn("unauthorized host script type '.ps1': scripts/run.ps1", joined)
            self.assertIn("unauthorized host script type '.bat': scripts/run.bat", joined)
            self.assertIn("unauthorized file type for 'scripts/': scripts/extensionless", joined)
            self.assertIn("unauthorized skill directory 'docs/': docs/readme.md", joined)
            self.assertIn("unauthorized skill file layout: notes.txt", joined)

    def test_layout_accepts_uppercase_pyw_shebang_and_binary_assets_but_ast_checks_python(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            skill_dir = _write_skill(
                Path(tmp),
                "geo-demo",
                SIMPLE_SKILL_MD.format(slug="geo-demo"),
                extra_files={
                    "assets/legend.png": b"\x89PNG\r\n\x1a\n\x00\xff",
                    "scripts/upper.PY": "eval('1 + 1')\n",
                    "scripts/win.Py": "print('ok')\n",
                    "scripts/helper.pyw": "print('ok')\n",
                    "scripts/shebang_tool": "#!/usr/bin/env python3\nexec('x=1')\n",
                    "scripts/test_a.py": "print('ok')\n",
                },
            )
            joined = "\n".join(validator.validate_skill_directory(skill_dir))
            self.assertIn("geo-demo/scripts/upper.PY:1: forbidden dynamic execution call 'eval()'", joined)
            self.assertIn("geo-demo/scripts/shebang_tool:2: forbidden dynamic execution call 'exec()'", joined)
            self.assertNotIn("unauthorized", joined)

    def test_fail_closed_requires_baseline_skill_count_and_two_way_manifest_ids(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest_path = root / "manifest.json"
            manifest_path.write_text(json.dumps({"skills": []}), encoding="utf-8")
            count, errors = validator.run_contract_validation(root, manifest_path, None)
            self.assertEqual(count, 0)
            self.assertTrue(
                any(f"fail-closed baseline requires >= {validator.MIN_BUILTIN_SKILL_COUNT}" in e for e in errors),
                errors,
            )

            empty_dir = root / "empty-skill"
            empty_dir.mkdir()
            count, errors = validator.run_contract_validation(root, manifest_path, None)
            self.assertEqual(count, 1)
            self.assertTrue(any("missing SKILL.md" in e for e in errors), errors)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_skill(root, "geo-demo", SIMPLE_SKILL_MD.format(slug="geo-demo"))
            manifest_path = root / "manifest.json"
            entry = {
                "id": "geo-demo",
                "nameZh": "地理示例",
                "nameEn": "Geo Demo",
                "shortDescriptionZh": "示例描述",
                "slashCommand": "/geo-demo",
                "license": "MIT",
                "version": "1.0.0",
                "files": [{"path": "SKILL.md", "sizeBytes": 1, "kind": "skill_md"}],
                "fileCount": 1,
            }
            orphan = dict(entry, id="ghost-skill", slashCommand="/ghost-skill")
            manifest_path.write_text(
                json.dumps(
                    {"totalSkills": 2, "skillCount": 2, "skills": [entry, orphan]},
                    ensure_ascii=False,
                ),
                encoding="utf-8",
            )
            errors = validator.validate_localized_metadata(root, manifest_path, None)
            joined = "\n".join(errors)
            self.assertIn("skill 'ghost-skill' has no bundled directory", joined)

            # Mismatched skillCount vs totalSkills vs len(skills) must fail closed
            manifest_path.write_text(
                json.dumps(
                    {"totalSkills": 1, "skillCount": 99, "skills": [entry]},
                    ensure_ascii=False,
                ),
                encoding="utf-8",
            )
            drift_errors = validator.validate_localized_metadata(root, manifest_path, None)
            drift_joined = "\n".join(drift_errors)
            self.assertIn("skillCount (99) != len(skills) (1)", drift_joined)
            self.assertIn("skillCount (99) != totalSkills (1)", drift_joined)

    def test_yaml_parser_rejects_duplicate_keys_parses_inline_lists_and_block_scalar_dashes(self) -> None:
        markdown = (
            "---\n"
            "name: geo-demo\n"
            "description: |\n"
            "  First paragraph\n"
            "  ---\n"
            "  Third line\n"
            "allowed-tools: [skill_read, skill_write]\n"
            "metadata:\n"
            "  author: EOStage\n"
            "name: duplicate-slug\n"
            "---\n\n"
            "# Geo Demo\n"
        )
        data, errors = validator.parse_yaml_frontmatter(markdown)
        assert data is not None
        self.assertEqual(data["description"], "First paragraph\n---\nThird line")
        self.assertEqual(data["allowed-tools"], ["skill_read", "skill_write"])
        self.assertTrue(any("Duplicate frontmatter key 'name'" in e for e in errors), errors)

        with tempfile.TemporaryDirectory() as tmp:
            skill_dir = _write_skill(
                Path(tmp),
                "geo-demo",
                markdown,
            )
            joined = "\n".join(validator.validate_skill_directory(skill_dir))
            self.assertIn("Duplicate frontmatter key 'name'", joined)
            self.assertNotIn("allowed-tools", joined)

    def test_en_plugin_blocks_handle_braces_quotes_and_detect_cjk_leak(self) -> None:
        locale_source = (
            "export const BUNDLED_PLUGIN_LOCALIZATION = {\n"
            '  "p": {\n'
            "    en: {\n"
            '      name: "Plugin {brace} name",\n'
            "      skillDescription: 'single { quote 中文',\n"
            "      tags: [\"a\", `template } 中文`],\n"
            "    },\n"
            '    ja: { name: "プラグイン" },\n'
            "  },\n"
            "};\n"
            "export const GEOSCIENCE_SKILL_JA_NAMES: Record<string, string> = {};\n"
        )
        findings = validator._extract_en_plugin_blocks(locale_source)
        texts = [text for _, text in findings]
        self.assertEqual(
            texts,
            ["Plugin {brace} name", "single { quote 中文", "a", "template } 中文"],
        )
        self.assertTrue(any(validator.CJK_RE.search(text) for text in texts))

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_skill(root, "geo-demo", SIMPLE_SKILL_MD.format(slug="geo-demo"))
            manifest_path = root / "manifest.json"
            manifest_path.write_text(
                json.dumps(
                    {
                        "skills": [
                            {
                                "id": "geo-demo",
                                "nameZh": "地理示例",
                                "nameEn": "Geo Demo",
                                "shortDescriptionZh": "示例描述",
                                "slashCommand": "/geo-demo",
                                "license": "MIT",
                                "version": "1.0.0",
                            }
                        ]
                    },
                    ensure_ascii=False,
                ),
                encoding="utf-8",
            )
            locale_path = root / "pluginsLocale.ts"
            locale_path.write_text(locale_source, encoding="utf-8")
            joined = "\n".join(validator.validate_localized_metadata(root, manifest_path, locale_path))
            self.assertIn("CJK character leaked into English localization string", joined)


if __name__ == "__main__":
    unittest.main()
