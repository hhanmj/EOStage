#!/usr/bin/env python3
"""Unit tests for the built-in skill boundary gate in sync_builtin_skills_catalog.py."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import sync_builtin_skills_catalog as sync  # noqa: E402

VALID_BOUNDARIES = (
    "# Title\n\nBody.\n\n## Boundaries\n\n"
    "- **Auth prerequisites**: No credentials are required.\n"
    "- **Out of scope**: Do not use for unrelated work.\n"
)

SKILL_WITH_FENCED_FAKE = (
    "# Title\n\n```markdown\n## Boundaries\n\n- **Auth prerequisites**: fake\n"
    "- **Out of scope**: not supported\n```\n\n"
    "## Boundaries\n\n"
    "- **Auth prerequisites**: No credentials are required.\n"
    "- **Out of scope**: Do not use for unrelated work.\n\n"
    "## Appendix\n\n"
    "```markdown\n## Not a heading inside a fence\n```\n"
)


class ExtractBoundariesSectionTests(unittest.TestCase):
    def test_returns_declared_section(self) -> None:
        section = sync.extract_boundaries_section(VALID_BOUNDARIES)
        self.assertIsNotNone(section)
        self.assertIn("No credentials are required.", section)

    def test_ignores_heading_inside_a_fenced_code_block(self) -> None:
        self.assertIsNone(
            sync.extract_boundaries_section(
                "# Title\n\n```markdown\n## Boundaries\n\n"
                "- **Auth prerequisites**: fake\n- **Out of scope**: fake\n```\n"
            )
        )

    def test_prefers_the_real_section_over_a_fenced_example(self) -> None:
        section = sync.extract_boundaries_section(SKILL_WITH_FENCED_FAKE)
        self.assertIsNotNone(section)
        self.assertNotIn("fake", section)
        self.assertIn("No credentials are required.", section)

    def test_fenced_heading_does_not_truncate_the_section(self) -> None:
        section = sync.extract_boundaries_section(SKILL_WITH_FENCED_FAKE)
        self.assertIsNotNone(section)
        self.assertNotIn("Not a heading inside a fence", section)

    def test_missing_section_returns_none(self) -> None:
        self.assertIsNone(sync.extract_boundaries_section("# Title\n\nBody.\n"))


class ValidateBoundariesFileTests(unittest.TestCase):
    def _validate(self, text: str, name: str = "demo") -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            skill_dir = root / "ui" / "public" / "skills" / name
            skill_dir.mkdir(parents=True)
            path = skill_dir / "SKILL.md"
            path.write_text(text, encoding="utf-8")
            return sync.validate_boundaries_file(path, root)

    def test_accepts_a_complete_section(self) -> None:
        self.assertEqual(self._validate(VALID_BOUNDARIES), [])

    def test_rejects_a_fenced_only_declaration(self) -> None:
        errors = self._validate(
            "# Title\n\n```markdown\n## Boundaries\n\n"
            "- **Auth prerequisites**: none\n- **Out of scope**: not supported\n```\n"
        )
        self.assertTrue(any("missing non-empty '## Boundaries'" in e for e in errors), errors)

    def test_rejects_cjk_text_in_the_section(self) -> None:
        errors = self._validate(
            "## Boundaries\n\n- **Auth prerequisites**: 无需凭据\n- **Out of scope**: Do not use.\n"
        )
        self.assertTrue(any("CJK" in e for e in errors), errors)

    def test_rejects_missing_auth_prerequisite_and_out_of_scope(self) -> None:
        errors = self._validate("## Boundaries\n\n- Nothing to declare here.\n")
        self.assertTrue(any("auth prerequisites" in e for e in errors), errors)
        self.assertTrue(any("out-of-scope" in e for e in errors), errors)

    def test_rejects_oversized_skills(self) -> None:
        errors = self._validate(VALID_BOUNDARIES + "line\n" * sync.MAX_SKILL_LINES)
        self.assertTrue(any("exceeds" in e for e in errors), errors)


class PluginManifestPathTests(unittest.TestCase):
    def _fixture(self, root: Path, declared: list[str], on_disk: list[str]) -> None:
        plugin = root / "runtime" / "plugins" / "eostage-demo-plugin"
        (plugin / "skills").mkdir(parents=True)
        (plugin / "plugin.json").write_text(
            json.dumps(
                {
                    "id": "eostage-demo-plugin",
                    "bundledSkills": [
                        {"id": f"skill-{index}", "path": path}
                        for index, path in enumerate(declared)
                    ],
                }
            ),
            encoding="utf-8",
        )
        for relative in on_disk:
            target = plugin / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(VALID_BOUNDARIES, encoding="utf-8")

    def test_exact_declared_paths_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._fixture(
                root,
                ["skills/skill-0/SKILL.md"],
                ["skills/skill-0/SKILL.md"],
            )
            self.assertEqual(sync.check_plugin_manifest_skill_paths(root), [])

    def test_missing_declared_file_fails_even_with_other_skills_present(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._fixture(
                root,
                ["skills/skill-0/SKILL.md", "skills/skill-1/SKILL.md"],
                ["skills/skill-0/SKILL.md"],
            )
            errors = sync.check_plugin_manifest_skill_paths(root)
            self.assertTrue(
                any("does not exist: skills/skill-1/SKILL.md" in e for e in errors), errors
            )

    def test_undeclared_skill_on_disk_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._fixture(
                root,
                ["skills/skill-0/SKILL.md"],
                ["skills/skill-0/SKILL.md", "skills/skill-extra/SKILL.md"],
            )
            errors = sync.check_plugin_manifest_skill_paths(root)
            self.assertTrue(any("not declared" in e for e in errors), errors)

    def test_nested_undeclared_path_is_not_forgiven(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._fixture(
                root,
                ["skills/skill-0/SKILL.md"],
                ["skills/skill-0/SKILL.md", "skills/nested/skill-0/SKILL.md"],
            )
            errors = sync.check_plugin_manifest_skill_paths(root)
            self.assertTrue(any("skills/nested/skill-0/SKILL.md" in e for e in errors), errors)

    def test_escaping_declared_path_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._fixture(root, ["../outside/SKILL.md"], [])
            errors = sync.check_plugin_manifest_skill_paths(root)
            self.assertTrue(any("escapes the plugin directory" in e for e in errors), errors)


class ManifestSkillCountSyncTests(unittest.TestCase):
    def _seed_minimal_catalog(self, root: Path, stale_skill_count: int) -> tuple[Path, Path, Path, Path]:
        skills_dir = root / "skills"
        skills_dir.mkdir()
        ids = ["geo-demo"] + [meta["id"] for meta in sync.NEW_SKILL_METADATA]
        entries: list[dict] = []
        meta_by_id = {meta["id"]: meta for meta in sync.NEW_SKILL_METADATA}
        for sid in ids:
            skill_dir = skills_dir / sid
            skill_dir.mkdir()
            (skill_dir / "SKILL.md").write_text(
                f"---\nname: {sid}\ndescription: Demo.\n---\n\n{VALID_BOUNDARIES}",
                encoding="utf-8",
            )
            meta = meta_by_id.get(sid)
            if meta is not None:
                entries.append(
                    {
                        k: meta[k]
                        for k in (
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
                        "nameZh": "演示",
                        "nameEn": "Geo Demo",
                        "discipline": "gis-spatial",
                        "disciplineLabel": "GIS",
                        "badge": "内置",
                        "author": "EOStage",
                        "license": "MIT",
                        "version": "1.0.0",
                        "slashCommand": f"/{sid}",
                        "shortDescriptionZh": "演示",
                        "overviewZh": "演示",
                        "sharedComponents": [],
                        "sharedComponentNote": "",
                        "workbenchTool": None,
                        "exampleTasks": [],
                    }
                )
        manifest_path = root / "manifest.json"
        manifest_path.write_text(
            json.dumps(
                {
                    "schemaVersion": 2,
                    "totalSkills": stale_skill_count,
                    "skillCount": stale_skill_count,
                    "skills": entries,
                },
                ensure_ascii=False,
                indent=2,
            ),
            encoding="utf-8",
        )
        catalog_path = root / "geoscienceSkillsCatalog.ts"
        catalog_path.write_text(
            "export const GEOSCIENCE_SKILL_PACKAGES: readonly GeoscienceSkillPackage[] = [];",
            encoding="utf-8",
        )
        payloads_path = root / "geoscienceSkillsPayloads.ts"
        payloads_path.write_text(
            "export const GEOSCIENCE_SKILL_PAYLOADS: Readonly<Record<string, GeoscienceSkillPayload>> = {};",
            encoding="utf-8",
        )
        return skills_dir, manifest_path, catalog_path, payloads_path

    def test_build_synced_outputs_updates_skill_count_and_total_skills(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            skills_dir, manifest_path, catalog_path, payloads_path = self._seed_minimal_catalog(
                Path(tmp), stale_skill_count=1
            )
            manifest_text, catalog_text, payloads_text = sync.build_synced_outputs(
                skills_dir, manifest_path, catalog_path, payloads_path
            )
            manifest_path.write_text(manifest_text, encoding="utf-8")
            catalog_path.write_text(catalog_text, encoding="utf-8")
            payloads_path.write_text(payloads_text, encoding="utf-8")
            parsed = json.loads(manifest_text)
            self.assertEqual(parsed["skillCount"], len(parsed["skills"]))
            self.assertEqual(parsed["totalSkills"], len(parsed["skills"]))
            self.assertEqual(parsed["skillCount"], parsed["totalSkills"])
            self.assertEqual(
                sync.check_sync(skills_dir, manifest_path, catalog_path, payloads_path), []
            )

    def test_check_sync_detects_skill_count_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            skills_dir, manifest_path, catalog_path, payloads_path = self._seed_minimal_catalog(
                Path(tmp), stale_skill_count=1
            )
            manifest_text, catalog_text, payloads_text = sync.build_synced_outputs(
                skills_dir, manifest_path, catalog_path, payloads_path
            )
            parsed = json.loads(manifest_text)
            parsed["skillCount"] = len(parsed["skills"]) - 1
            manifest_path.write_text(
                json.dumps(parsed, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
            )
            catalog_path.write_text(catalog_text, encoding="utf-8")
            payloads_path.write_text(payloads_text, encoding="utf-8")
            errors = sync.check_sync(skills_dir, manifest_path, catalog_path, payloads_path)
            self.assertTrue(any("skillCount" in e for e in errors), errors)

    def test_unit_test_scripts_excluded_from_browser_payload_inlining(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            skills_dir, manifest_path, catalog_path, payloads_path = self._seed_minimal_catalog(
                Path(tmp), stale_skill_count=1
            )
            scripts_dir = skills_dir / "vector-zonal-analysis" / "scripts"
            scripts_dir.mkdir(parents=True, exist_ok=True)
            (scripts_dir / "run_tool.py").write_text("print('ok')\n", encoding="utf-8")
            (scripts_dir / "test_run_tool.py").write_text("assert True\n", encoding="utf-8")

            manifest_text, catalog_text, payloads_text = sync.build_synced_outputs(
                skills_dir, manifest_path, catalog_path, payloads_path
            )
            manifest_path.write_text(manifest_text, encoding="utf-8")
            catalog_path.write_text(catalog_text, encoding="utf-8")
            payloads_path.write_text(payloads_text, encoding="utf-8")

            parsed_manifest = json.loads(manifest_text)
            opgd_entry = next(s for s in parsed_manifest["skills"] if s["id"] == "vector-zonal-analysis")
            manifest_paths = {f["path"] for f in opgd_entry["files"]}
            self.assertIn("scripts/run_tool.py", manifest_paths)
            self.assertIn("scripts/test_run_tool.py", manifest_paths)

            payload_map = sync.load_payload_map(payloads_path)
            bundled = payload_map["vector-zonal-analysis"]["bundledFileContents"]
            self.assertIn("scripts/run_tool.py", bundled)
            self.assertNotIn("scripts/test_run_tool.py", bundled)
            self.assertEqual(
                sync.check_sync(skills_dir, manifest_path, catalog_path, payloads_path), []
            )


if __name__ == "__main__":
    unittest.main()