import unittest

if __package__:
    from .extract_changelog_for_release import CHANGELOG, extract_entry
else:
    from extract_changelog_for_release import CHANGELOG, extract_entry

HEADER = "## [0.1.4] - 2026-12-23\n\n"
BODY = """## 概要
概述
## 问题修复
- 修复
## 新功能
- 新增
## 体验优化
- 优化

---

## Summary
Overview
## Bug Fixes
- Fixed
## New Features
- Added
## Improvements
- Improved"""
LINK = "[完整变更 / Full Changelog](https://github.com/hhanmj/EOStage/compare/v0.1.3...v0.1.4)"
OLDER = "\n\n## [0.1.3] - 2026-12-22\n\n### 新功能\n- 新增"


class ReleaseNotesTests(unittest.TestCase):
    def test_workflow_publishes_clean_notes(self):
        workflow = (CHANGELOG.parent / ".github/workflows/release.yml").read_text(encoding="utf-8")
        self.assertEqual(workflow.count('--title "EOStage v${EXPECTED_VERSION}"'), 2)
        self.assertNotIn("## Checksums (SHA-256)", workflow)

    def test_generate_footer(self):
        _, _, notes = extract_entry(HEADER + BODY + OLDER, "0.1.4")
        self.assertEqual(notes, BODY + "\n\n" + LINK)
        self.assertNotIn("## Checksums", notes)
        self.assertNotIn("下载说明", notes)

    def test_previous_release_skips_unreleased_and_normalizes_tags(self):
        for prefix in ("v", "V"):
            history = "\n\n## [Unreleased]\nPending" + OLDER.replace("[0.1.3]", f"[{prefix}0.1.3]")
            self.assertEqual(extract_entry(HEADER + BODY + history, "0.1.4")[2], BODY + "\n\n" + LINK)

    def test_level_three_bilingual_headings(self):
        nested = BODY.replace("## ", "### ")
        for footer in ("", "\n\n" + LINK):
            notes = extract_entry(HEADER + nested + footer + OLDER, "0.1.4")[2]
            self.assertEqual(notes, BODY + "\n\n" + LINK)

    def test_preserve_footer_without_history(self):
        body = BODY + "\n\n" + LINK
        self.assertEqual(extract_entry(HEADER + body, "0.1.4")[2], body)

    def test_invalid_template(self):
        for body in (BODY.replace("---", ""), BODY.replace("## Summary", "## Bug Fixes"),
                     BODY + "\n" + LINK + "\n" + LINK, BODY + "\n## Checksums (SHA-256)"):
            with self.subTest(body=body), self.assertRaises(SystemExit):
                extract_entry(HEADER + body + OLDER, "0.1.4")

    def test_legacy_entries(self):
        text = CHANGELOG.read_text(encoding="utf-8")
        for version in ("0.1.3", "0.1.2", "0.1.1"):
            expected = text.split(f"## [{version}] - ", 1)[1].split("\n", 1)[1].split("\n## [", 1)[0]
            self.assertEqual(extract_entry(text, version)[2], expected.strip())


if __name__ == "__main__":
    unittest.main()
