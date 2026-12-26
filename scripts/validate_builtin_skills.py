#!/usr/bin/env python3
"""Validate built-in skills under `ui/public/skills/` against EOStage governance rules.

Checks:
1. Directory <-> manifest.json 1-to-1 sync, unique IDs, and totalSkills/skillCount parity.
2. YAML frontmatter presence, kebab-case `name` matching directory name, non-empty `description` and `license`.
3. Context length budgets (lines <= 500, chars <= 14000 with explicit upstream grandfather allowlist).
4. Relative Markdown link integrity across SKILL.md and references/*.md.
5. Absence of URL query/fragment strings in SKILL.md that trigger outbound sanitizer.
6. Parity with `ui/src/lib/geoscienceSkillsCatalog.ts` and `ui/src/lib/pluginsLocale.ts`.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SKILLS_DIR = ROOT / "ui" / "public" / "skills"
MANIFEST_PATH = SKILLS_DIR / "manifest.json"
CATALOG_TS_PATH = ROOT / "ui" / "src" / "lib" / "geoscienceSkillsCatalog.ts"
PLUGINS_LOCALE_PATH = ROOT / "ui" / "src" / "lib" / "pluginsLocale.ts"

KEBAB_RE = re.compile(r"^[a-z0-9]+(-[a-z0-9]+)*$")
MD_LINK_RE = re.compile(r"\[[^\]]+\]\(([^)]+)\)")
URL_QUERY_OR_FRAG_RE = re.compile(r"https?://[^\s)\]>\"']+[?#][^\s)\]>\"']*")

MAX_SKILL_LINES = 500
MAX_SKILL_CHARS = 14000
# Explicit grandfather allowlist for upstream third-party skill packages.
UPSTREAM_CHAR_BUDGET_OVERRIDES: dict[str, int] = {
    "skill-creator": 35000,
}


def parse_frontmatter(text: str) -> dict[str, str] | None:
    if not text.startswith("---\n"):
        return None
    parts = text.split("---", 2)
    if len(parts) < 3:
        return None
    fm_block = parts[1]
    result: dict[str, str] = {}
    for line in fm_block.splitlines():
        if ":" not in line or line.startswith((" ", "\t", "#")):
            continue
        key, val = line.split(":", 1)
        result[key.strip()] = val.strip().strip("\"'")
    return result


def check_markdown_links(md_path: Path, skill_root: Path) -> list[str]:
    errors: list[str] = []
    text = md_path.read_text(encoding="utf-8")
    for raw_target in MD_LINK_RE.findall(text):
        target = raw_target.strip()
        if not target or target.startswith(("http://", "https://", "#", "mailto:")):
            continue
        rel_part = target.split("#", 1)[0].split("?", 1)[0]
        if not rel_part:
            continue
        resolved = (md_path.parent / rel_part).resolve()
        if not resolved.is_relative_to(skill_root.resolve()):
            errors.append(f"{md_path.relative_to(ROOT)}: link escapes skill directory: {raw_target!r}")
        elif not resolved.exists():
            errors.append(f"{md_path.relative_to(ROOT)}: broken relative link: {raw_target!r}")
    return errors


def load_ts_catalog_ids() -> list[str]:
    ts_txt = CATALOG_TS_PATH.read_text(encoding="utf-8")
    match = re.search(
        r"GEOSCIENCE_SKILL_PACKAGES:\s*readonly\s+GeoscienceSkillPackage\[\]\s*=\s*(\[\s*\{[\s\S]*\n\]);",
        ts_txt,
    )
    if match is None:
        raise ValueError("Failed to parse GEOSCIENCE_SKILL_PACKAGES from ui/src/lib/geoscienceSkillsCatalog.ts")
    return [item["id"] for item in json.loads(match.group(1))]


def load_locale_ja_keys() -> set[str]:
    locale_txt = PLUGINS_LOCALE_PATH.read_text(encoding="utf-8")
    match = re.search(
        r"export\s+const\s+GEOSCIENCE_SKILL_JA_NAMES:\s*Record<string,\s*string>\s*=\s*\{([\s\S]*?)\n\};",
        locale_txt,
    )
    if match is None:
        raise ValueError("Failed to parse GEOSCIENCE_SKILL_JA_NAMES from ui/src/lib/pluginsLocale.ts")
    block = match.group(1)
    keys: set[str] = set()
    for line in block.splitlines():
        m = re.match(r'\s*(?:"([^"]+)"|([a-zA-Z0-9_-]+))\s*:', line)
        if m:
            keys.add(m.group(1) or m.group(2))
    return keys


def main() -> int:
    errors: list[str] = []

    if not MANIFEST_PATH.is_file():
        print(f"ERROR: missing manifest: {MANIFEST_PATH}", file=sys.stderr)
        return 1

    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    skills = manifest.get("skills", [])
    manifest_ids = [s.get("id", "") for s in skills]

    if len(manifest_ids) != len(set(manifest_ids)):
        errors.append("manifest.json: duplicate skill IDs detected")

    if manifest.get("totalSkills") != len(skills):
        errors.append(
            f"manifest.json: totalSkills ({manifest.get('totalSkills')}) != len(skills) ({len(skills)})"
        )
    if "skillCount" in manifest and manifest.get("skillCount") != len(skills):
        errors.append(
            f"manifest.json: skillCount ({manifest.get('skillCount')}) != len(skills) ({len(skills)})"
        )

    disk_dirs = sorted(p.name for p in SKILLS_DIR.iterdir() if p.is_dir())
    manifest_id_set = set(manifest_ids)
    disk_dir_set = set(disk_dirs)

    for extra in sorted(disk_dir_set - manifest_id_set):
        errors.append(f"ui/public/skills/{extra}: directory missing from manifest.json")
    for missing in sorted(manifest_id_set - disk_dir_set):
        errors.append(f"manifest.json: skill {missing!r} has no directory under ui/public/skills/")

    # Validate each skill directory
    for sid in disk_dirs:
        skill_root = SKILLS_DIR / sid
        if not KEBAB_RE.match(sid):
            errors.append(f"ui/public/skills/{sid}: directory name must be lowercase kebab-case")

        skill_md_path = skill_root / "SKILL.md"
        if not skill_md_path.is_file():
            errors.append(f"ui/public/skills/{sid}: missing SKILL.md")
            continue

        text = skill_md_path.read_text(encoding="utf-8")
        lines = text.splitlines()
        char_limit = UPSTREAM_CHAR_BUDGET_OVERRIDES.get(sid, MAX_SKILL_CHARS)

        if len(lines) > MAX_SKILL_LINES:
            errors.append(f"ui/public/skills/{sid}/SKILL.md: {len(lines)} lines exceeds limit {MAX_SKILL_LINES}")
        if len(text) > char_limit:
            errors.append(f"ui/public/skills/{sid}/SKILL.md: {len(text)} chars exceeds limit {char_limit}")

        fm = parse_frontmatter(text)
        if fm is None:
            errors.append(f"ui/public/skills/{sid}/SKILL.md: missing or invalid YAML frontmatter")
        else:
            if fm.get("name") != sid:
                errors.append(
                    f"ui/public/skills/{sid}/SKILL.md: frontmatter name {fm.get('name')!r} != dir name {sid!r}"
                )
            if not fm.get("description"):
                errors.append(f"ui/public/skills/{sid}/SKILL.md: frontmatter description is empty")

        if m := URL_QUERY_OR_FRAG_RE.search(text):
            errors.append(
                f"ui/public/skills/{sid}/SKILL.md: URL query/fragment triggers outbound sanitizer: {m.group(0)!r}"
            )

        errors.extend(check_markdown_links(skill_md_path, skill_root))
        ref_dir = skill_root / "references"
        if ref_dir.is_dir():
            for ref_md in sorted(ref_dir.rglob("*.md")):
                errors.extend(check_markdown_links(ref_md, skill_root))

    # Validate manifest entries have license & author
    for entry in skills:
        sid = entry.get("id", "<unknown>")
        if not entry.get("license") or "未声明" in str(entry.get("license")):
            errors.append(f"manifest.json:{sid}: missing valid license")
        if not entry.get("author"):
            errors.append(f"manifest.json:{sid}: missing author")

    # Validate TS catalog parity
    try:
        ts_ids = load_ts_catalog_ids()
        if ts_ids != manifest_ids:
            errors.append(
                f"ui/src/lib/geoscienceSkillsCatalog.ts: skill IDs ({len(ts_ids)}) out of sync with manifest.json ({len(manifest_ids)})"
            )
    except Exception as exc:
        errors.append(str(exc))

    # Validate JA localization coverage
    try:
        ja_keys = load_locale_ja_keys()
        for sid in manifest_ids:
            if sid not in ja_keys:
                errors.append(f"ui/src/lib/pluginsLocale.ts: missing GEOSCIENCE_SKILL_JA_NAMES entry for {sid!r}")
    except Exception as exc:
        errors.append(str(exc))

    if errors:
        print(f"Built-in skills validation FAILED ({len(errors)} issue(s)):", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print(f"Built-in skills validation PASSED ({len(skills)} skills checked).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
