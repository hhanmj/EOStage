#!/usr/bin/env python3
"""Unit tests for scripts/check_skills_contract.py (stdlib only)."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import check_skills_contract as validator  # noqa: E402


def _write_skill(
    root: Path,
    slug: str,
    skill_md: str,
    extra_files: dict[str, str] | None = None,
) -> Path:
    skill_dir = root / slug
    skill_dir.mkdir(parents=True, exist_ok=True)
    (skill_dir / "SKILL.md").write_text(skill_md, encoding="utf-8")
    for rel, content in (extra_files or {}).items():
        target = skill_dir / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")
    return skill_dir


class CheckSkillsContractTests(unittest.TestCase):
    def test_repo_bundled_skills_pass_contract(self) -> None:
        count, errors = validator.run_contract_validation()
        self.assertGreaterEqual(count, 29)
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


if __name__ == "__main__":
    unittest.main()
