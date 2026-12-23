#!/usr/bin/env python3
"""Incremental freeze gate for src-tauri/src/geodata_tools.rs.

Blocks new hardcoded open_geodata dataset keys, new pub/pub(crate) functions,
and unbounded line growth in src-tauri/src/geodata_tools.rs while still
permitting shrink refactors and small verified security/bugfix deltas.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

DEFAULT_ROOT = Path(__file__).resolve().parents[1]
TARGET_REL = Path("src-tauri/src/geodata_tools.rs")
SESSION_REL = Path("crates/insar-agent/src/session.rs")
BASELINE_REL = Path("contracts/v3/geodata-tools-freeze-baseline.json")

PUB_FN_RE = re.compile(r"^pub(?:\(crate\))?\s+(?:async\s+)?fn\s+([A-Za-z0-9_]+)", re.M)
DATASET_KEY_RE = re.compile(r"^[a-z0-9][a-z0-9_.-]{0,63}$")
MATCH_DATASET_RE = re.compile(r"\bmatch\s+dataset(?:\.as_str\(\))?\s*\{")
SESSION_FN_MARKER = "fn is_supported_open_geodata_dataset"
MAX_SECURITY_FIX_BUDGET = 40


def _skip_raw_string(text: str, start: int) -> int:
    """Return index immediately after a Rust raw string literal starting at `r`."""
    n = len(text)
    pos = start + 1
    hashes = 0
    while pos < n and text[pos] == "#":
        hashes += 1
        pos += 1
    if pos >= n or text[pos] != '"':
        return start + 1
    pos += 1
    terminator = '"' + ("#" * hashes)
    end = text.find(terminator, pos)
    if end < 0:
        return n
    return end + len(terminator)


def _skip_normal_string(text: str, start: int) -> int:
    """Return index immediately after a Rust normal string literal starting at `"`."""
    n = len(text)
    pos = start + 1
    while pos < n:
        ch = text[pos]
        if ch == "\\":
            pos += 2
            continue
        if ch == '"':
            return pos + 1
        pos += 1
    return n


def _skip_char_literal(text: str, start: int) -> int:
    """Return index after a Rust char literal, or start+1 if it is a lifetime."""
    n = len(text)
    if start + 2 >= n:
        return start + 1
    if text[start + 1] == "\\":
        end = text.find("'", start + 2)
        if end > start + 1 and end - start <= 10:
            return end + 1
        return start + 1
    if text[start + 2] == "'":
        return start + 3
    return start + 1


def _is_ident_char(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


def _unescape_simple_string(token: str) -> str:
    return token[1:-1]


def extract_brace_block(text: str, anchor_index: int) -> str:
    """Extract the first balanced `{ ... }` block starting at or after anchor_index."""
    n = len(text)
    pos = anchor_index
    depth = 0
    started = False
    open_pos = -1

    while pos < n:
        ch = text[pos]
        nxt = text[pos + 1] if pos + 1 < n else ""

        if ch == "/" and nxt == "/":
            nl = text.find("\n", pos + 2)
            pos = n if nl < 0 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            depth_c = 1
            pos += 2
            while pos < n and depth_c > 0:
                if text[pos] == "/" and pos + 1 < n and text[pos + 1] == "*":
                    depth_c += 1
                    pos += 2
                elif text[pos] == "*" and pos + 1 < n and text[pos + 1] == "/":
                    depth_c -= 1
                    pos += 2
                else:
                    pos += 1
            continue
        if ch == "r" and (pos == 0 or not _is_ident_char(text[pos - 1])):
            after = _skip_raw_string(text, pos)
            if after > pos + 1:
                pos = after
                continue
        if ch == '"':
            pos = _skip_normal_string(text, pos)
            continue
        if ch == "'":
            pos = _skip_char_literal(text, pos)
            continue
        if ch == "{":
            if not started:
                open_pos = pos
                started = True
            depth += 1
        elif ch == "}" and started:
            depth -= 1
            if depth == 0:
                return text[open_pos : pos + 1]
        pos += 1

    raise RuntimeError(f"unterminated brace block starting near offset {anchor_index}")


def _extract_strings_from_pattern(pattern_text: str) -> set[str]:
    """Extract string literals that match dataset key syntax from a match pattern."""
    keys: set[str] = set()
    n = len(pattern_text)
    pos = 0
    while pos < n:
        ch = pattern_text[pos]
        nxt = pattern_text[pos + 1] if pos + 1 < n else ""
        if ch == "/" and nxt == "/":
            nl = pattern_text.find("\n", pos + 2)
            pos = n if nl < 0 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            end = pattern_text.find("*/", pos + 2)
            pos = n if end < 0 else end + 2
            continue
        if ch == '"':
            end = _skip_normal_string(pattern_text, pos)
            if end <= n and pattern_text[end - 1] == '"':
                literal = _unescape_simple_string(pattern_text[pos:end])
                if DATASET_KEY_RE.fullmatch(literal):
                    keys.add(literal)
            pos = end
            continue
        pos += 1
    return keys


def extract_top_level_match_arm_keys(match_block: str) -> set[str]:
    """Extract string keys only from top-level arm patterns (LHS of `=>`)."""
    inner = match_block[1:-1]
    keys: set[str] = set()
    n = len(inner)
    pos = 0
    depth = 0
    in_pattern = True
    pat_start = 0

    while pos < n:
        ch = inner[pos]
        nxt = inner[pos + 1] if pos + 1 < n else ""

        if ch == "/" and nxt == "/":
            nl = inner.find("\n", pos + 2)
            pos = n if nl < 0 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            depth_c = 1
            pos += 2
            while pos < n and depth_c > 0:
                if inner[pos] == "/" and pos + 1 < n and inner[pos + 1] == "*":
                    depth_c += 1
                    pos += 2
                elif inner[pos] == "*" and pos + 1 < n and inner[pos + 1] == "/":
                    depth_c -= 1
                    pos += 2
                else:
                    pos += 1
            continue
        if ch == "r" and (pos == 0 or not _is_ident_char(inner[pos - 1])):
            after = _skip_raw_string(inner, pos)
            if after > pos + 1:
                pos = after
                continue
        if ch == '"':
            pos = _skip_normal_string(inner, pos)
            continue
        if ch == "'":
            pos = _skip_char_literal(inner, pos)
            continue

        if ch in "{([":
            depth += 1
        elif ch in "})]":
            if depth > 0:
                depth -= 1
                # A top-level block arm `{ ... }` ends the arm even without a trailing comma.
                if depth == 0 and not in_pattern and ch == "}":
                    in_pattern = True
                    pat_start = pos + 1
        elif depth == 0 and in_pattern and ch == "=" and nxt == ">":
            keys.update(_extract_strings_from_pattern(inner[pat_start:pos]))
            in_pattern = False
            pos += 2
            continue
        elif depth == 0 and not in_pattern and ch == ",":
            in_pattern = True
            pat_start = pos + 1
        pos += 1

    return keys


def _strip_comments_mask(text: str) -> str:
    """Replace comments and string/char contents with spaces to avoid false match hits."""
    out = list(text)
    n = len(text)
    pos = 0
    while pos < n:
        ch = text[pos]
        nxt = text[pos + 1] if pos + 1 < n else ""
        if ch == "/" and nxt == "/":
            nl = text.find("\n", pos + 2)
            end = n if nl < 0 else nl
            for idx in range(pos, end):
                out[idx] = " "
            pos = end + 1
            continue
        if ch == "/" and nxt == "*":
            depth_c = 1
            start = pos
            pos += 2
            while pos < n and depth_c > 0:
                if text[pos] == "/" and pos + 1 < n and text[pos + 1] == "*":
                    depth_c += 1
                    pos += 2
                elif text[pos] == "*" and pos + 1 < n and text[pos + 1] == "/":
                    depth_c -= 1
                    pos += 2
                else:
                    pos += 1
            for idx in range(start, pos):
                if out[idx] != "\n":
                    out[idx] = " "
            continue
        if ch == "r" and (pos == 0 or not _is_ident_char(text[pos - 1])):
            after = _skip_raw_string(text, pos)
            if after > pos + 1:
                for idx in range(pos, after):
                    if out[idx] != "\n":
                        out[idx] = " "
                pos = after
                continue
        if ch == '"':
            after = _skip_normal_string(text, pos)
            for idx in range(pos, after):
                if out[idx] != "\n":
                    out[idx] = " "
            pos = after
            continue
        if ch == "'":
            after = _skip_char_literal(text, pos)
            if after > pos + 1:
                for idx in range(pos, after):
                    if out[idx] != "\n":
                        out[idx] = " "
                pos = after
                continue
        pos += 1
    return "".join(out)


def extract_session_dataset_keys(session_text: str) -> set[str]:
    idx = session_text.find(SESSION_FN_MARKER)
    if idx < 0:
        raise RuntimeError(f"missing anchor {SESSION_FN_MARKER!r} in session.rs")
    block = extract_brace_block(session_text, idx)
    return _extract_strings_from_pattern(block)


def extract_geodata_dispatch_keys(geodata_text: str) -> set[str]:
    masked = _strip_comments_mask(geodata_text)
    keys: set[str] = set()
    match_count = 0
    for m in MATCH_DATASET_RE.finditer(masked):
        match_count += 1
        brace_pos = m.end() - 1
        block = extract_brace_block(geodata_text, brace_pos)
        keys.update(extract_top_level_match_arm_keys(block))
    if match_count == 0:
        raise RuntimeError("no `match dataset` dispatch blocks found in geodata_tools.rs")
    return keys


def compute_snapshot(root: Path) -> dict[str, object]:
    geodata_text = (root / TARGET_REL).read_text(encoding="utf-8")
    session_text = (root / SESSION_REL).read_text(encoding="utf-8")
    session_keys = extract_session_dataset_keys(session_text)
    dispatch_keys = extract_geodata_dispatch_keys(geodata_text)
    return {
        "schema_version": 1,
        "max_lines": len(geodata_text.splitlines()),
        "max_pub_fns": len(PUB_FN_RE.findall(geodata_text)),
        "frozen_dataset_keys": sorted(session_keys | dispatch_keys),
    }


def check_freeze(root: Path, security_fix_budget: int = 0) -> tuple[int, list[str], str]:
    baseline_path = root / BASELINE_REL
    target_path = root / TARGET_REL
    session_path = root / SESSION_REL

    for required in (baseline_path, target_path, session_path):
        if not required.is_file():
            return 1, [f"missing required file: {required}"], ""

    baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
    if baseline.get("schema_version") != 1:
        return 1, ["geodata-tools-freeze-baseline.json schema_version must be 1"], ""

    geodata_text = target_path.read_text(encoding="utf-8")
    session_text = session_path.read_text(encoding="utf-8")

    errors: list[str] = []
    line_count = len(geodata_text.splitlines())
    max_lines = int(baseline["max_lines"]) + security_fix_budget
    if line_count > max_lines:
        errors.append(
            f"{TARGET_REL.as_posix()} line count {line_count} exceeds frozen ceiling {max_lines}. "
            "Do not expand geodata_tools.rs; implement new sources via Skill/MCP/STAC or geo_compute."
        )

    pub_fns = PUB_FN_RE.findall(geodata_text)
    max_pub_fns = int(baseline["max_pub_fns"])
    if len(pub_fns) > max_pub_fns:
        errors.append(
            f"{TARGET_REL.as_posix()} pub fn count {len(pub_fns)} exceeds frozen ceiling {max_pub_fns}."
        )

    allowed_keys = set(baseline["frozen_dataset_keys"])
    try:
        current_session_keys = extract_session_dataset_keys(session_text)
        current_dispatch_keys = extract_geodata_dispatch_keys(geodata_text)
    except RuntimeError as exc:
        return 1, [str(exc)], ""

    new_session_keys = sorted(current_session_keys - allowed_keys)
    new_dispatch_keys = sorted(current_dispatch_keys - allowed_keys)
    if new_session_keys:
        errors.append(
            f"{SESSION_REL.as_posix()} added frozen open_geodata dataset keys: {new_session_keys}. "
            "Use Skill/MCP/STAC or geo_compute instead of expanding hardcoded dispatch tables."
        )
    if new_dispatch_keys:
        errors.append(
            f"{TARGET_REL.as_posix()} added frozen open_geodata dispatch keys: {new_dispatch_keys}. "
            "Use Skill/MCP/STAC or geo_compute instead of expanding hardcoded dispatch tables."
        )

    summary = (
        f"geodata_tools freeze gate passed "
        f"(lines={line_count}/{max_lines}, pub_fns={len(pub_fns)}/{max_pub_fns}, "
        f"session_keys={len(current_session_keys)}/{len(allowed_keys)}, "
        f"dispatch_keys={len(current_dispatch_keys)}/{len(allowed_keys)})."
    )
    return (1 if errors else 0), errors, summary


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=DEFAULT_ROOT,
        help="Repository root directory (defaults to this script's parent repo).",
    )
    parser.add_argument(
        "--security-fix-budget",
        type=int,
        default=0,
        help=f"Optional line budget (0..={MAX_SECURITY_FIX_BUDGET}) for verified security/bugfix patches without new datasets.",
    )
    parser.add_argument(
        "--print-baseline",
        action="store_true",
        help="Print deterministic baseline JSON computed from current files and exit 0.",
    )
    args = parser.parse_args(argv)

    if args.security_fix_budget < 0 or args.security_fix_budget > MAX_SECURITY_FIX_BUDGET:
        print(
            f"ERROR: --security-fix-budget must be within 0..={MAX_SECURITY_FIX_BUDGET}",
            file=sys.stderr,
        )
        return 2

    root = args.root.resolve()
    if args.print_baseline:
        print(json.dumps(compute_snapshot(root), indent=2) + "\n", end="")
        return 0

    exit_code, errors, summary = check_freeze(root, security_fix_budget=args.security_fix_budget)
    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return exit_code
    print(summary)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
