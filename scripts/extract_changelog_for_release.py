from __future__ import annotations

import argparse
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CHANGELOG = ROOT / "CHANGELOG.md"


def normalise_version(value: str) -> str:
    version = value.strip()
    if version.startswith("refs/tags/"):
        version = version.removeprefix("refs/tags/")
    if version.startswith(("v", "V")):
        version = version[1:]
    return version


def extract_entry(text: str, version: str) -> tuple[str, str, str]:
    pattern = re.compile(
        rf"^## \[{re.escape(version)}\] - (?P<date>\d{{4}}-\d{{2}}-\d{{2}})\s*$",
        re.MULTILINE,
    )
    match = pattern.search(text)
    if not match:
        raise SystemExit(f"CHANGELOG.md does not contain an entry for version {version}.")

    start = match.end()
    next_match = re.search(r"^## \[", text[start:], re.MULTILINE)
    end = start + next_match.start() if next_match else len(text)
    body = text[start:end].strip()
    if not body:
        raise SystemExit(f"CHANGELOG.md entry for version {version} is empty.")
    if re.search(r"^## ", body, re.MULTILINE) or (
        re.search(r"^### 概要\s*$", body, re.MULTILINE)
        and re.search(r"^### Summary\s*$", body, re.MULTILINE)
    ):
        released = re.search(
            r"^## \[([vV]?\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\] - \d{4}-\d{2}-\d{2}\s*$",
            text[end:],
            re.MULTILINE,
        )
        previous = normalise_version(released.group(1)) if released else None
        body = bilingual_notes(body, version, previous)
    return version, match.group("date"), body


SECTIONS = [
    "## 概要", "## 问题修复", "## 新功能", "## 体验优化",
    "---",
    "## Summary", "## Bug Fixes", "## New Features", "## Improvements",
]
FOOTER = "[完整变更 / Full Changelog](https://github.com/hhanmj/EOStage/compare/"


def bilingual_notes(body: str, version: str, previous: str | None) -> str:
    lines = body.splitlines()
    if not any(line.startswith("## ") for line in lines):
        lines = [line[1:] if line.startswith("### ") and line[1:].rstrip() in SECTIONS else line
                 for line in lines]
        body = "\n".join(lines)
    markers = [line.rstrip() for line in lines if line.startswith("## ") or line.rstrip() == "---"]
    if markers != SECTIONS:
        raise SystemExit(f"Invalid bilingual headings or divider for {version}. See docs/release.md.")

    links = [line for line in lines if "Full Changelog" in line or "/compare/" in line]
    if links:
        pattern = rf"{re.escape(FOOTER)}v[\w.-]+\.\.\.v{re.escape(version)}\)"
        if links != [lines[-1]] or not re.fullmatch(pattern, lines[-1]):
            raise SystemExit(f"Expected one final Full Changelog link for {version}.")
        return body
    if not previous:
        raise SystemExit(f"Missing previous version for {version}. Provide a Full Changelog link.")
    return f"{body}\n\n{FOOTER}v{previous}...v{version})"


def main() -> int:
    parser = argparse.ArgumentParser(description="Extract a GitHub Release body from CHANGELOG.md.")
    parser.add_argument("--version", required=True, help="Version or tag, for example v2.1.7.")
    parser.add_argument(
        "--changelog",
        default=str(CHANGELOG),
        help="Path to CHANGELOG.md.",
    )
    parser.add_argument("--output", required=True, help="Release notes output path.")
    args = parser.parse_args()

    version = normalise_version(args.version)
    changelog = Path(args.changelog)
    output = Path(args.output)
    text = changelog.read_text(encoding="utf-8")
    _, _, body = extract_entry(text, version)
    notes = body + "\n"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(notes, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
