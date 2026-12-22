#!/usr/bin/env python3
"""Deterministic CI validator for bundled Agent Skills and AST script guard.

Stdlib-only Python 3 script (zero third-party packages, zero network calls).
Validates:
1. Open Agent Skills frontmatter keys (`name`, `description <= 1024`, `license`,
   `compatibility <= 500`, `allowed-tools`, nested `metadata`), supporting
   single-line, quoted, and multi-line YAML block scalars (`|`, `>`, `|-`, `>-`).
2. `SKILL.md` progressive disclosure line budget (<= 500 lines) and clean
   directory layout (`references/`, `scripts/`, `assets/`).
3. Localized card metadata across `zh-CN` / `en` / `ja` with zero CJK leaks in
   English fields (`ui/public/skills/manifest.json` + `ui/src/lib/pluginsLocale.ts`).
4. Static `ast.parse` security & portability guard for bundled Python scripts:
   - Rejects `eval`, `exec`, `os.system`, `os.popen`, and `subprocess.*(..., shell=True)`
   - Rejects stdlib module name shadowing (`sys.stdlib_module_names`)
   - Rejects personal/machine absolute paths
   - Rejects unsafe Windows CP1252 console encoding pitfalls in `print` / stdout writes
   - Verifies matching unit test files exist for scripted skills
"""

from __future__ import annotations

import argparse
import ast
import json
import re
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SKILLS_ROOT = REPO_ROOT / "ui" / "public" / "skills"
DEFAULT_MANIFEST = DEFAULT_SKILLS_ROOT / "manifest.json"
DEFAULT_LOCALE_FILE = REPO_ROOT / "ui" / "src" / "lib" / "pluginsLocale.ts"

ALLOWED_FRONTMATTER_KEYS = frozenset(
    {
        "name",
        "description",
        "license",
        "compatibility",
        "allowed-tools",
        "metadata",
    }
)
MAX_NAME_LEN = 64
MAX_DESCRIPTION_LEN = 1024
MAX_COMPATIBILITY_LEN = 500
MAX_SKILL_MD_LINES = 500

SKILL_SLUG_RE = re.compile(r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
BLOCK_SCALAR_RE = re.compile(r"^([|>])([+-]?\d*|\d*[+-]?)$")
CJK_RE = re.compile(r"[\u3000-\u303f\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uac00-\ud7af\uff00-\uffef]")

SUBPROCESS_CALL_NAMES = frozenset({"run", "Popen", "call", "check_call", "check_output"})

PERSONAL_ABS_PATH_PREFIXES = (
    "/" + "Users/",
    "/" + "home/",
    "C:" + "\\Users\\",
    "C:" + "/Users/",
)


def _strip_yaml_quotes(value: str) -> str:
    val = value.strip()
    if len(val) >= 2 and ((val[0] == '"' and val[-1] == '"') or (val[0] == "'" and val[-1] == "'")):
        return val[1:-1]
    return val


def parse_yaml_frontmatter(markdown: str) -> tuple[dict[str, Any] | None, list[str]]:
    """Deterministic stdlib YAML frontmatter parser for Open Agent Skills."""
    errors: list[str] = []
    text = markdown.lstrip("\ufeff")
    lines = text.splitlines()
    if not lines or lines[0].strip() != "---":
        return None, ["SKILL.md must begin with a YAML frontmatter '---' delimiter"]

    end_idx: int | None = None
    for idx in range(1, len(lines)):
        if lines[idx].strip() == "---":
            end_idx = idx
            break
    if end_idx is None:
        return None, ["SKILL.md YAML frontmatter is missing closing '---' delimiter"]

    fm_lines = lines[1:end_idx]
    data: dict[str, Any] = {}
    i = 0
    while i < len(fm_lines):
        raw_line = fm_lines[i]
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("#"):
            i += 1
            continue
        if raw_line[0].isspace():
            errors.append(f"Unexpected indented line in frontmatter at line {i + 2}: {stripped!r}")
            i += 1
            continue
        if ":" not in raw_line:
            errors.append(f"Malformed frontmatter line {i + 2} (missing ':'): {stripped!r}")
            i += 1
            continue

        key, raw_val = raw_line.split(":", 1)
        key = key.strip()
        val = raw_val.strip()

        block_match = BLOCK_SCALAR_RE.match(val)
        if block_match:
            style = block_match.group(1)
            chomp = block_match.group(2)
            i += 1
            block_lines: list[str] = []
            base_indent: int | None = None
            while i < len(fm_lines):
                cand = fm_lines[i]
                if not cand.strip():
                    block_lines.append("")
                    i += 1
                    continue
                indent = len(cand) - len(cand.lstrip(" \t"))
                if indent == 0:
                    break
                if base_indent is None:
                    base_indent = indent
                cut = min(indent, base_indent)
                block_lines.append(cand[cut:])
                i += 1
            while block_lines and block_lines[-1] == "" and "-" in chomp:
                block_lines.pop()
            if style == ">":
                folded_parts: list[str] = []
                paragraph: list[str] = []
                for bl in block_lines:
                    if bl.strip() == "":
                        if paragraph:
                            folded_parts.append(" ".join(paragraph))
                            paragraph = []
                        folded_parts.append("")
                    else:
                        paragraph.append(bl.strip())
                if paragraph:
                    folded_parts.append(" ".join(paragraph))
                data[key] = "\n".join(folded_parts).strip()
            else:
                data[key] = "\n".join(block_lines).strip()
            continue

        if val == "":
            # Nested mapping (e.g. metadata:) or sequence (e.g. allowed-tools:)
            i += 1
            nested_lines: list[str] = []
            while i < len(fm_lines):
                cand = fm_lines[i]
                if not cand.strip() or cand.lstrip().startswith("#"):
                    i += 1
                    continue
                if not cand[0].isspace():
                    break
                nested_lines.append(cand.strip())
                i += 1
            if nested_lines and all(nl.startswith("- ") for nl in nested_lines):
                data[key] = [_strip_yaml_quotes(nl[2:]) for nl in nested_lines]
            else:
                nested_map: dict[str, str] = {}
                for nl in nested_lines:
                    if ":" not in nl:
                        errors.append(f"Malformed nested entry under '{key}': {nl!r}")
                        continue
                    nk, nv = nl.split(":", 1)
                    nested_map[nk.strip()] = _strip_yaml_quotes(nv)
                data[key] = nested_map
            continue

        data[key] = _strip_yaml_quotes(val)
        i += 1

    return data, errors


def validate_skill_directory(skill_dir: Path) -> list[str]:
    """Validate a single skill folder's SKILL.md, layout, and Python scripts."""
    errors: list[str] = []
    slug = skill_dir.name
    skill_md = skill_dir / "SKILL.md"
    if not skill_md.is_file():
        return [f"{slug}: missing SKILL.md"]

    raw_md = skill_md.read_text(encoding="utf-8")
    lines = raw_md.splitlines()
    if len(lines) > MAX_SKILL_MD_LINES:
        errors.append(
            f"{slug}: SKILL.md has {len(lines)} lines (exceeds {MAX_SKILL_MD_LINES}-line progressive disclosure limit)"
        )

    fm, fm_errors = parse_yaml_frontmatter(raw_md)
    for err in fm_errors:
        errors.append(f"{slug}: {err}")

    if fm is not None:
        unknown_keys = sorted(set(fm.keys()) - ALLOWED_FRONTMATTER_KEYS)
        if unknown_keys:
            errors.append(
                f"{slug}: unexpected frontmatter keys {unknown_keys}; allowed: {sorted(ALLOWED_FRONTMATTER_KEYS)}"
            )

        name = fm.get("name")
        if not isinstance(name, str) or not name.strip():
            errors.append(f"{slug}: frontmatter 'name' is required and must be a non-empty string")
        else:
            if len(name) > MAX_NAME_LEN:
                errors.append(f"{slug}: frontmatter 'name' length {len(name)} exceeds {MAX_NAME_LEN}")
            if not SKILL_SLUG_RE.match(name):
                errors.append(f"{slug}: frontmatter 'name' ({name!r}) must be lowercase hyphen-case")
            if name != slug:
                errors.append(f"{slug}: frontmatter 'name' ({name!r}) must match directory name ({slug!r})")

        desc = fm.get("description")
        if not isinstance(desc, str) or not desc.strip():
            errors.append(f"{slug}: frontmatter 'description' is required and must be a non-empty string")
        else:
            if len(desc) > MAX_DESCRIPTION_LEN:
                errors.append(
                    f"{slug}: frontmatter 'description' length {len(desc)} exceeds {MAX_DESCRIPTION_LEN}"
                )
            if "<" in desc or ">" in desc:
                errors.append(f"{slug}: frontmatter 'description' must not contain angle brackets (< or >)")

        compat = fm.get("compatibility")
        if compat is not None:
            if not isinstance(compat, str):
                errors.append(f"{slug}: frontmatter 'compatibility' must be a string")
            elif len(compat) > MAX_COMPATIBILITY_LEN:
                errors.append(
                    f"{slug}: frontmatter 'compatibility' length {len(compat)} exceeds {MAX_COMPATIBILITY_LEN}"
                )

        if "license" in fm and not isinstance(fm["license"], str):
            errors.append(f"{slug}: frontmatter 'license' must be a string")

        if "allowed-tools" in fm and not isinstance(fm["allowed-tools"], (str, list)):
            errors.append(f"{slug}: frontmatter 'allowed-tools' must be a string or list")

        if "metadata" in fm and not isinstance(fm["metadata"], dict):
            errors.append(f"{slug}: frontmatter 'metadata' must be a key-value mapping")

    # Validate Python helper scripts & test coverage
    errors.extend(validate_skill_python_scripts(skill_dir))
    return errors


def _has_utf8_console_guard(source: str) -> bool:
    return (
        "reconfigure(" in source
        or "TextIOWrapper(" in source
        or "PYTHONUTF8" in source
    )


def _node_contains_non_ascii_literal(node: ast.AST) -> bool:
    for sub in ast.walk(node):
        if isinstance(sub, ast.Constant) and isinstance(sub.value, str):
            if any(ord(ch) > 127 for ch in sub.value):
                return True
    return False


def _is_true_constant(node: ast.AST) -> bool:
    return isinstance(node, ast.Constant) and node.value is True


def validate_python_script_ast(script_path: Path, display_name: str) -> list[str]:
    """Static AST security and portability guard for a single Python script."""
    errors: list[str] = []
    stdlib_names = getattr(sys, "stdlib_module_names", frozenset())

    stem = script_path.stem
    if stem != "__init__" and not stem.startswith("test_") and stem in stdlib_names:
        errors.append(
            f"{display_name}: filename '{script_path.name}' shadows Python stdlib module '{stem}'"
        )

    try:
        source = script_path.read_text(encoding="utf-8")
    except UnicodeDecodeError as exc:
        return [f"{display_name}: file is not valid UTF-8 ({exc})"]

    for line_no, line in enumerate(source.splitlines(), start=1):
        for prefix in PERSONAL_ABS_PATH_PREFIXES:
            if prefix in line:
                errors.append(
                    f"{display_name}:{line_no}: contains hardcoded personal/machine path prefix '{prefix}'"
                )

    try:
        tree = ast.parse(source, filename=str(script_path))
    except SyntaxError as exc:
        return [f"{display_name}:{exc.lineno}: Python syntax error: {exc.msg}"]

    os_aliases: set[str] = {"os"}
    subprocess_aliases: set[str] = {"subprocess"}
    direct_forbidden_os: set[str] = set()
    direct_subprocess_fns: set[str] = set()

    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                bound = alias.asname or alias.name
                if alias.name == "os":
                    os_aliases.add(bound)
                elif alias.name == "subprocess":
                    subprocess_aliases.add(bound)
        elif isinstance(node, ast.ImportFrom):
            if node.module == "os":
                for alias in node.names:
                    if alias.name in {"system", "popen"}:
                        direct_forbidden_os.add(alias.asname or alias.name)
            elif node.module == "subprocess":
                for alias in node.names:
                    if alias.name in SUBPROCESS_CALL_NAMES:
                        direct_subprocess_fns.add(alias.asname or alias.name)

    has_utf8_guard = _has_utf8_console_guard(source)

    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        fn = node.func
        if isinstance(fn, ast.Name):
            if fn.id in {"eval", "exec"}:
                errors.append(f"{display_name}:{node.lineno}: forbidden dynamic execution call '{fn.id}()'")
            elif fn.id in direct_forbidden_os:
                errors.append(f"{display_name}:{node.lineno}: forbidden OS shell call '{fn.id}()'")
            elif fn.id in direct_subprocess_fns:
                for kw in node.keywords:
                    if kw.arg == "shell" and _is_true_constant(kw.value):
                        errors.append(
                            f"{display_name}:{node.lineno}: unsafe subprocess call '{fn.id}(..., shell=True)'"
                        )
            elif fn.id == "print" and not has_utf8_guard:
                if any(_node_contains_non_ascii_literal(arg) for arg in node.args):
                    errors.append(
                        f"{display_name}:{node.lineno}: non-ASCII literal in print() risks Windows CP1252 UnicodeEncodeError"
                    )
        elif isinstance(fn, ast.Attribute):
            if (
                isinstance(fn.value, ast.Name)
                and fn.value.id in os_aliases
                and fn.attr in {"system", "popen"}
            ):
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden call '{fn.value.id}.{fn.attr}()'"
                )
            elif (
                isinstance(fn.value, ast.Name)
                and fn.value.id in subprocess_aliases
                and fn.attr in SUBPROCESS_CALL_NAMES
            ):
                for kw in node.keywords:
                    if kw.arg == "shell" and _is_true_constant(kw.value):
                        errors.append(
                            f"{display_name}:{node.lineno}: unsafe '{fn.value.id}.{fn.attr}(..., shell=True)'"
                        )
            elif (
                fn.attr == "write"
                and isinstance(fn.value, ast.Attribute)
                and fn.value.attr in {"stdout", "stderr"}
                and not has_utf8_guard
            ):
                if any(_node_contains_non_ascii_literal(arg) for arg in node.args):
                    errors.append(
                        f"{display_name}:{node.lineno}: non-ASCII literal in stdout/stderr write risks Windows CP1252 UnicodeEncodeError"
                    )

    return errors


def validate_skill_python_scripts(skill_dir: Path) -> list[str]:
    """Validate all Python scripts in a skill directory and verify matching tests."""
    errors: list[str] = []
    slug = skill_dir.name
    all_py = sorted(
        p
        for p in skill_dir.rglob("*.py")
        if "__pycache__" not in p.parts
    )
    if not all_py:
        return errors

    helper_scripts: list[Path] = []
    test_scripts: list[Path] = []
    for py_file in all_py:
        rel = py_file.relative_to(skill_dir).as_posix()
        errors.extend(validate_python_script_ast(py_file, f"{slug}/{rel}"))
        if py_file.name == "__init__.py":
            continue
        if py_file.name.startswith("test_") or py_file.name.endswith("_test.py") or "tests" in py_file.parts:
            test_scripts.append(py_file)
        else:
            helper_scripts.append(py_file)

    if helper_scripts and not test_scripts:
        errors.append(
            f"{slug}: scripted skill has {len(helper_scripts)} Python script(s) but no matching test_*.py unit test"
        )
    return errors


def _extract_ja_skill_names(locale_source: str) -> dict[str, str]:
    """Extract GEOSCIENCE_SKILL_JA_NAMES entries from ui/src/lib/pluginsLocale.ts."""
    marker = "export const GEOSCIENCE_SKILL_JA_NAMES"
    start = locale_source.find(marker)
    if start < 0:
        return {}
    brace_start = locale_source.find("{", start)
    brace_end = locale_source.find("};", brace_start)
    if brace_start < 0 or brace_end < 0:
        return {}
    body = locale_source[brace_start + 1 : brace_end]
    result: dict[str, str] = {}
    pair_re = re.compile(r'^\s*(?:"([^"]+)"|([a-zA-Z0-9_-]+))\s*:\s*"([^"]*)"\s*,?\s*$')
    for line in body.splitlines():
        m = pair_re.match(line)
        if m:
            key = m.group(1) or m.group(2)
            result[key] = m.group(3)
    return result


def _extract_en_plugin_blocks(locale_source: str) -> list[tuple[int, str]]:
    """Extract string literals inside `en: { ... }` blocks of BUNDLED_PLUGIN_LOCALIZATION."""
    marker = "export const BUNDLED_PLUGIN_LOCALIZATION"
    start = locale_source.find(marker)
    if start < 0:
        return []
    end = locale_source.find("export const GEOSCIENCE_SKILL_JA_NAMES", start)
    section = locale_source[start : end if end > 0 else len(locale_source)]
    base_line = locale_source[:start].count("\n") + 1
    findings: list[tuple[int, str]] = []
    in_en = False
    depth = 0
    for offset, line in enumerate(section.splitlines()):
        stripped = line.strip()
        if not in_en and re.match(r"^en\s*:\s*\{", stripped):
            in_en = True
            depth = line.count("{") - line.count("}")
            continue
        if in_en:
            for m in re.finditer(r'"([^"]*)"', line):
                findings.append((base_line + offset, m.group(1)))
            depth += line.count("{") - line.count("}")
            if depth <= 0:
                in_en = False
    return findings


def _validate_manifest_file_entries(
    skills_root: Path,
    slug: str,
    entry: dict[str, Any],
) -> list[str]:
    """Verify manifest file entries exist on disk and never list Python bytecode caches."""
    errors: list[str] = []
    manifest_files = entry.get("files") or []
    if not isinstance(manifest_files, list):
        return [f"manifest.json:{slug}: 'files' must be a list"]

    for fmeta in manifest_files:
        rel = fmeta.get("path") if isinstance(fmeta, dict) else None
        if not isinstance(rel, str) or not rel:
            errors.append(f"manifest.json:{slug}: file entry missing string 'path': {fmeta!r}")
            continue
        if "__pycache__" in Path(rel).parts or rel.endswith((".pyc", ".pyo")):
            errors.append(
                f"manifest.json:{slug}: Python bytecode cache must not be listed as a bundled file: {rel!r}"
            )
            continue
        if not (skills_root / slug / rel).is_file():
            errors.append(f"manifest.json:{slug}: listed file does not exist on disk: {rel!r}")

    declared_count = entry.get("fileCount")
    if isinstance(declared_count, int) and declared_count != len(manifest_files):
        errors.append(
            f"manifest.json:{slug}: 'fileCount' ({declared_count}) does not match "
            f"listed files ({len(manifest_files)})"
        )

    return errors


def validate_localized_metadata(
    skills_root: Path,
    manifest_path: Path,
    locale_file_path: Path | None,
) -> list[str]:
    """Validate zh-CN / en / ja card metadata completeness and zero CJK leaks in en fields."""
    errors: list[str] = []
    skill_dirs = sorted(p.name for p in skills_root.iterdir() if p.is_dir())

    if not manifest_path.is_file():
        return [f"manifest.json not found at {manifest_path}"]

    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    skills_list = manifest.get("skills", [])
    by_id = {entry.get("id"): entry for entry in skills_list if isinstance(entry, dict)}

    for slug in skill_dirs:
        entry = by_id.get(slug)
        if not entry:
            errors.append(f"manifest.json: missing entry for bundled skill '{slug}'")
            continue
        if not str(entry.get("nameZh", "")).strip():
            errors.append(f"manifest.json:{slug}: missing non-empty 'nameZh' (zh-CN)")
        if not str(entry.get("shortDescriptionZh", "")).strip():
            errors.append(f"manifest.json:{slug}: missing non-empty 'shortDescriptionZh' (zh-CN)")
        name_en = str(entry.get("nameEn", "")).strip()
        if not name_en:
            errors.append(f"manifest.json:{slug}: missing non-empty 'nameEn' (en)")
        for en_field in ("id", "nameEn", "slashCommand", "license", "version"):
            val = str(entry.get(en_field, ""))
            if CJK_RE.search(val):
                errors.append(
                    f"manifest.json:{slug}: CJK character leaked into English field '{en_field}': {val!r}"
                )
        errors.extend(_validate_manifest_file_entries(skills_root, slug, entry))

    if locale_file_path is not None and locale_file_path.is_file():
        locale_src = locale_file_path.read_text(encoding="utf-8")
        ja_names = _extract_ja_skill_names(locale_src)
        for slug in skill_dirs:
            ja_val = ja_names.get(slug, "").strip()
            if not ja_val:
                errors.append(
                    f"pluginsLocale.ts:{slug}: missing Japanese (ja) localized title in GEOSCIENCE_SKILL_JA_NAMES"
                )
        for line_no, text in _extract_en_plugin_blocks(locale_src):
            if CJK_RE.search(text):
                errors.append(
                    f"pluginsLocale.ts:{line_no}: CJK character leaked into English localization string: {text!r}"
                )

    return errors


def run_contract_validation(
    skills_root: Path = DEFAULT_SKILLS_ROOT,
    manifest_path: Path | None = DEFAULT_MANIFEST,
    locale_file_path: Path | None = DEFAULT_LOCALE_FILE,
) -> tuple[int, list[str]]:
    """Run all deterministic skill contract checks and return (skill_count, errors)."""
    if not skills_root.is_dir():
        return 0, [f"Skills root directory does not exist: {skills_root}"]

    skill_dirs = sorted(p for p in skills_root.iterdir() if p.is_dir())
    errors: list[str] = []
    for skill_dir in skill_dirs:
        errors.extend(validate_skill_directory(skill_dir))

    if manifest_path is not None:
        errors.extend(validate_localized_metadata(skills_root, manifest_path, locale_file_path))

    return len(skill_dirs), errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Validate bundled Agent Skills contract and AST security.")
    parser.add_argument("--skills-root", type=Path, default=DEFAULT_SKILLS_ROOT)
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--locale-file", type=Path, default=DEFAULT_LOCALE_FILE)
    parser.add_argument("--skip-localization", action="store_true")
    args = parser.parse_args(argv)

    manifest = None if args.skip_localization else args.manifest
    locale_file = None if args.skip_localization else args.locale_file
    skill_count, errors = run_contract_validation(args.skills_root, manifest, locale_file)
    if errors:
        print(f"Skills contract validation FAILED ({len(errors)} error(s) across {skill_count} skills):")
        for err in errors:
            print(f"  - {err}")
        return 1

    print(f"Skills contract validation PASSED ({skill_count} bundled skills verified).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
