#!/usr/bin/env python3
"""Offline unit tests for skill-creator helper scripts (stdlib only)."""

from __future__ import annotations

import importlib.util
from pathlib import Path
import tempfile
import unittest


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class SkillCreatorUtilsTests(unittest.TestCase):
    def setUp(self) -> None:
        scripts_dir = Path(__file__).resolve().parent
        self.utils = _load_module("skill_creator_utils_mod", scripts_dir / "utils.py")

    def test_parse_skill_md_handles_single_and_multiline_frontmatter(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            skill_dir = Path(tmp) / "sample-skill"
            skill_dir.mkdir()
            (skill_dir / "SKILL.md").write_text(
                "---\n"
                "name: sample-skill\n"
                "description: >-\n"
                "  First line of description\n"
                "  second line of description\n"
                "---\n\n"
                "# Sample Skill\n",
                encoding="utf-8",
            )
            name, desc, content = self.utils.parse_skill_md(skill_dir)
            self.assertEqual(name, "sample-skill")
            self.assertEqual(desc, "First line of description second line of description")
            self.assertIn("# Sample Skill", content)


if __name__ == "__main__":
    unittest.main()
