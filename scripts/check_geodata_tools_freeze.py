#!/usr/bin/env python3
"""Incremental freeze gate for src-tauri/src/geodata_tools.rs.

Blocks new hardcoded open_geodata dataset keys, new pub/pub(crate)/pub(super)/
pub(in ...) functions, and unbounded line growth in src-tauri/src/geodata_tools.rs
while still permitting shrink refactors and small verified security/bugfix deltas.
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

PUB_FN_RE = re.compile(
    r"\bpub(?:\s*\((?!self\b)[^)]*\))?(?:\s+(?:const|async|unsafe|extern(?:\s+\"[^\"]*\")?))*\s+fn\s+([A-Za-z0-9_]+)"
)
DATASET_KEY_RE = re.compile(r"^[a-z0-9][a-z0-9_.-]{0,63}$")
DATASET_EXPR = (
    r"(?:[A-Za-z0-9_]+\.)*(?:dataset(?:_str|_lc)?|ds(?:_lc)?)"
    r"(?:\s*\.\s*(?:trim|to_ascii_lowercase|to_lowercase|as_str)\s*\(\s*\))*"
)
MATCH_DATASET_RE = re.compile(rf"\bmatch\s+{DATASET_EXPR}\s*\{{")
MATCHES_MACRO_RE = re.compile(rf"\bmatches!\s*\(\s*{DATASET_EXPR}\s*,")
EQ_DATASET_LHS_RE = re.compile(rf"\b{DATASET_EXPR}\s*(?P<op>==)")
EQ_DATASET_RHS_RE = re.compile(rf"(?P<op>==)\s*{DATASET_EXPR}\b")
SESSION_FN_MARKER = "fn is_supported_open_geodata_dataset"
ALLOWED_SESSION_CALLS = frozenset({"matches", "trim", "to_ascii_lowercase", "to_lowercase", "as_str"})
MAX_SECURITY_FIX_BUDGET = 40


def _is_ident_char(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


def _raw_string_end(text: str, pos: int) -> int | None:
    """If a Rust raw string (`r`, `br`, `cr`) starts at `pos`, return end index."""
    n = len(text)
    if pos >= n:
        return None
    if text[pos] == "r":
        if pos > 0 and _is_ident_char(text[pos - 1]):
            return None
        hash_start = pos + 1
    elif text[pos] in ("b", "c") and pos + 1 < n and text[pos + 1] == "r":
        if pos > 0 and _is_ident_char(text[pos - 1]):
            return None
        hash_start = pos + 2
    else:
        return None

    cursor = hash_start
    hashes = 0
    while cursor < n and text[cursor] == "#":
        hashes += 1
        cursor += 1
    if cursor >= n or text[cursor] != '"':
        return None
    cursor += 1
    terminator = '"' + ("#" * hashes)
    end = text.find(terminator, cursor)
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
        # Start searching AFTER the escaped character (e.g. `'\''`, `'\\'`).
        end = text.find("'", start + 3)
        if end > start + 2 and end - start <= 12:
            return end + 1
        return start + 1
    if text[start + 2] == "'":
        return start + 3
    return start + 1


def _skip_block_comment(text: str, start: int) -> int:
    n = len(text)
    depth = 1
    pos = start + 2
    while pos < n and depth > 0:
        if text[pos] == "/" and pos + 1 < n and text[pos + 1] == "*":
            depth += 1
            pos += 2
        elif text[pos] == "*" and pos + 1 < n and text[pos + 1] == "/":
            depth -= 1
            pos += 2
        else:
            pos += 1
    return pos


def _read_string_literal_value(text: str, pos: int) -> tuple[str, int, bool] | None:
    """Read a Rust normal or raw string literal at `pos`.

    Returns `(inner_text, end_index, is_raw)` or None if `pos` does not start a string.
    """
    raw_end = _raw_string_end(text, pos)
    if raw_end is not None:
        q_start = text.find('"', pos)
        q_end = text.rfind('"', q_start + 1, raw_end)
        return text[q_start + 1 : q_end], raw_end, True
    if pos < len(text) and text[pos] == '"':
        end = _skip_normal_string(text, pos)
        if end <= len(text) and end > pos + 1 and text[end - 1] == '"':
            return text[pos + 1 : end - 1], end, False
    return None


def _validate_dataset_literal(inner: str, is_raw: bool, context: str) -> str:
    if not is_raw and "\\" in inner:
        raise RuntimeError(
            f"escaped dataset pattern literal {inner!r} is forbidden in {context} (fail-closed)"
        )
    if not DATASET_KEY_RE.fullmatch(inner):
        raise RuntimeError(
            f"non-canonical dataset pattern literal {inner!r} is forbidden in {context} (fail-closed)"
        )
    return inner


def _strip_comments_mask(text: str, *, keep_string_quotes: bool = False) -> str:
    """Replace comments and string/char contents with spaces preserving byte offsets."""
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
            end = _skip_block_comment(text, pos)
            for idx in range(pos, end):
                if out[idx] != "\n":
                    out[idx] = " "
            pos = end
            continue
        raw_end = _raw_string_end(text, pos)
        if raw_end is not None:
            for idx in range(pos, raw_end):
                if out[idx] != "\n":
                    out[idx] = " "
            pos = raw_end
            continue
        if ch == '"':
            end = _skip_normal_string(text, pos)
            lo = pos + 1 if keep_string_quotes else pos
            hi = end - 1 if keep_string_quotes and end > pos + 1 and text[end - 1] == '"' else end
            for idx in range(lo, hi):
                if out[idx] != "\n":
                    out[idx] = " "
            pos = end
            continue
        if ch == "'":
            end = _skip_char_literal(text, pos)
            if end > pos + 1:
                for idx in range(pos, end):
                    if out[idx] != "\n":
                        out[idx] = " "
                pos = end
                continue
        pos += 1
    return "".join(out)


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
            pos = _skip_block_comment(text, pos)
            continue
        raw_end = _raw_string_end(text, pos)
        if raw_end is not None:
            pos = raw_end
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


def _extract_balanced_parens(text: str, open_paren_idx: int) -> str:
    """Extract inner content of balanced `(...)` starting at `open_paren_idx`."""
    n = len(text)
    pos = open_paren_idx
    depth = 0
    while pos < n:
        ch = text[pos]
        nxt = text[pos + 1] if pos + 1 < n else ""
        if ch == "/" and nxt == "/":
            nl = text.find("\n", pos + 2)
            pos = n if nl < 0 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            pos = _skip_block_comment(text, pos)
            continue
        raw_end = _raw_string_end(text, pos)
        if raw_end is not None:
            pos = raw_end
            continue
        if ch == '"':
            pos = _skip_normal_string(text, pos)
            continue
        if ch == "'":
            pos = _skip_char_literal(text, pos)
            continue
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return text[open_paren_idx + 1 : pos]
        pos += 1
    raise RuntimeError(f"unterminated parentheses starting near offset {open_paren_idx}")


def _strip_match_guard(pattern_text: str) -> str:
    """Return only the pattern portion before a top-level `if <guard>` clause."""
    n = len(pattern_text)
    pos = 0
    depth = 0
    while pos < n:
        ch = pattern_text[pos]
        nxt = pattern_text[pos + 1] if pos + 1 < n else ""
        if ch == "/" and nxt == "/":
            nl = pattern_text.find("\n", pos + 2)
            pos = n if nl < 0 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            pos = _skip_block_comment(pattern_text, pos)
            continue
        raw_end = _raw_string_end(pattern_text, pos)
        if raw_end is not None:
            pos = raw_end
            continue
        if ch == '"':
            pos = _skip_normal_string(pattern_text, pos)
            continue
        if ch == "'":
            pos = _skip_char_literal(pattern_text, pos)
            continue
        if ch in "{([":
            depth += 1
        elif ch in "})]" and depth > 0:
            depth -= 1
        elif depth == 0 and ch == "i" and nxt == "f":
            before_ok = pos == 0 or not _is_ident_char(pattern_text[pos - 1])
            after_ok = pos + 2 >= n or not _is_ident_char(pattern_text[pos + 2])
            if before_ok and after_ok:
                return pattern_text[:pos]
        pos += 1
    return pattern_text


def _extract_strings_from_pattern(pattern_text: str, *, context: str) -> set[str]:
    """Extract and strictly validate every string literal in a match pattern."""
    keys: set[str] = set()
    clean_pat = _strip_match_guard(pattern_text)
    n = len(clean_pat)
    pos = 0
    while pos < n:
        ch = clean_pat[pos]
        nxt = clean_pat[pos + 1] if pos + 1 < n else ""
        if ch == "/" and nxt == "/":
            nl = clean_pat.find("\n", pos + 2)
            pos = n if nl < 0 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            pos = _skip_block_comment(clean_pat, pos)
            continue
        lit = _read_string_literal_value(clean_pat, pos)
        if lit is not None:
            inner, end, is_raw = lit
            keys.add(_validate_dataset_literal(inner, is_raw, context))
            pos = end
            continue
        if ch == "'":
            pos = _skip_char_literal(clean_pat, pos)
            continue
        pos += 1
    return keys


def _skip_trivia(text: str, pos: int) -> int:
    """Skip ASCII whitespace, line comments, and nested block comments."""
    n = len(text)
    while pos < n:
        ch = text[pos]
        nxt = text[pos + 1] if pos + 1 < n else ""
        if ch.isspace():
            pos += 1
            continue
        if ch == "/" and nxt == "/":
            nl = text.find("\n", pos + 2)
            pos = n if nl < 0 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            pos = _skip_block_comment(text, pos)
            continue
        break
    return pos


def _arm_continues_after_block(text: str, pos_after_brace: int) -> bool:
    """Return True if a depth-0 match-arm block closing `}` does not end the arm."""
    cursor = _skip_trivia(text, pos_after_brace)
    n = len(text)
    if cursor >= n:
        return True
    ch = text[cursor]
    if ch in ",.;?+-*/%^&<>":
        return True
    if text.startswith(("==", "!=", "<=", ">=", "&&", "||"), cursor):
        return True
    for kw in ("else", "as"):
        kw_end = cursor + len(kw)
        if text.startswith(kw, cursor) and (kw_end >= n or not _is_ident_char(text[kw_end])):
            return True
    return False


def extract_top_level_match_arm_keys(match_block: str, *, context: str = "match dataset") -> set[str]:
    """Extract validated string keys only from top-level arm patterns (LHS of `=>`)."""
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
            pos = _skip_block_comment(inner, pos)
            continue
        raw_end = _raw_string_end(inner, pos)
        if raw_end is not None:
            pos = raw_end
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
                if (
                    depth == 0
                    and not in_pattern
                    and ch == "}"
                    and not _arm_continues_after_block(inner, pos + 1)
                ):
                    in_pattern = True
                    pat_start = pos + 1
        elif depth == 0 and in_pattern and ch == "=" and nxt == ">":
            keys.update(_extract_strings_from_pattern(inner[pat_start:pos], context=context))
            in_pattern = False
            pos += 2
            continue
        elif depth == 0 and not in_pattern and ch == ",":
            in_pattern = True
            pat_start = pos + 1
        pos += 1

    return keys


def extract_session_dataset_keys(session_text: str) -> set[str]:
    idx = session_text.find(SESSION_FN_MARKER)
    if idx < 0:
        raise RuntimeError(f"missing anchor {SESSION_FN_MARKER!r} in session.rs")
    block = extract_brace_block(session_text, idx)
    masked_block = _strip_comments_mask(block)
    # Fail closed if is_supported_open_geodata_dataset delegates to helper functions.
    for call_match in re.finditer(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*!?\s*\(", masked_block):
        ident = call_match.group(1)
        if ident not in ALLOWED_SESSION_CALLS:
            raise RuntimeError(
                f"{SESSION_REL.as_posix()} {SESSION_FN_MARKER} must not delegate to helper {ident!r} (fail-closed)"
            )
    return _extract_strings_from_pattern(block, context=SESSION_FN_MARKER)


def extract_geodata_dispatch_keys(geodata_text: str) -> set[str]:
    masked = _strip_comments_mask(geodata_text)
    keys: set[str] = set()
    match_count = 0

    for m in MATCH_DATASET_RE.finditer(masked):
        match_count += 1
        brace_pos = m.end() - 1
        block = extract_brace_block(geodata_text, brace_pos)
        keys.update(extract_top_level_match_arm_keys(block, context="geodata_tools.rs match"))

    for m in MATCHES_MACRO_RE.finditer(masked):
        match_count += 1
        open_paren = masked.find("(", m.start())
        inner = _extract_balanced_parens(geodata_text, open_paren)
        comma = _find_top_level_comma(inner)
        if comma >= 0:
            pat_text = inner[comma + 1 :]
            keys.update(_extract_strings_from_pattern(pat_text, context="geodata_tools.rs matches!"))

    for m in EQ_DATASET_LHS_RE.finditer(masked):
        pos = m.end("op")
        while pos < len(geodata_text) and geodata_text[pos].isspace():
            pos += 1
        lit = _read_string_literal_value(geodata_text, pos)
        if lit is not None:
            inner, _, is_raw = lit
            keys.add(_validate_dataset_literal(inner, is_raw, "geodata_tools.rs =="))

    for m in EQ_DATASET_RHS_RE.finditer(masked):
        end_pos = m.start("op")
        while end_pos > 0 and geodata_text[end_pos - 1].isspace():
            end_pos -= 1
        if end_pos > 0 and geodata_text[end_pos - 1] in ('"', '#'):
            line_start = geodata_text.rfind("\n", 0, end_pos) + 1
            pos = line_start
            last_lit: tuple[str, int, bool] | None = None
            while pos < end_pos:
                lit = _read_string_literal_value(geodata_text, pos)
                if lit is not None:
                    last_lit = lit
                    pos = lit[1]
                    continue
                pos += 1
            if last_lit is not None and last_lit[1] == end_pos:
                keys.add(_validate_dataset_literal(last_lit[0], last_lit[2], "geodata_tools.rs =="))

    if match_count == 0:
        raise RuntimeError("no dataset dispatch blocks found in geodata_tools.rs")
    return keys


def _find_top_level_comma(text: str) -> int:
    n = len(text)
    pos = 0
    depth = 0
    while pos < n:
        ch = text[pos]
        nxt = text[pos + 1] if pos + 1 < n else ""
        if ch == "/" and nxt == "/":
            nl = text.find("\n", pos + 2)
            pos = n if nl < 0 else nl + 1
            continue
        if ch == "/" and nxt == "*":
            pos = _skip_block_comment(text, pos)
            continue
        raw_end = _raw_string_end(text, pos)
        if raw_end is not None:
            pos = raw_end
            continue
        if ch == '"':
            pos = _skip_normal_string(text, pos)
            continue
        if ch == "'":
            pos = _skip_char_literal(text, pos)
            continue
        if ch in "{([":
            depth += 1
        elif ch in "})]" and depth > 0:
            depth -= 1
        elif depth == 0 and ch == ",":
            return pos
        pos += 1
    return -1


def count_pub_fns(geodata_text: str) -> int:
    masked_keep_quotes = _strip_comments_mask(geodata_text, keep_string_quotes=True)
    return len(PUB_FN_RE.findall(masked_keep_quotes))


def compute_snapshot(root: Path) -> dict[str, object]:
    geodata_text = (root / TARGET_REL).read_text(encoding="utf-8")
    session_text = (root / SESSION_REL).read_text(encoding="utf-8")
    session_keys = extract_session_dataset_keys(session_text)
    dispatch_keys = extract_geodata_dispatch_keys(geodata_text)
    return {
        "schema_version": 1,
        "max_lines": len(geodata_text.splitlines()),
        "max_pub_fns": count_pub_fns(geodata_text),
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

    pub_fn_count = count_pub_fns(geodata_text)
    max_pub_fns = int(baseline["max_pub_fns"])
    if pub_fn_count > max_pub_fns:
        errors.append(
            f"{TARGET_REL.as_posix()} pub fn count {pub_fn_count} exceeds frozen ceiling {max_pub_fns}."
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
        f"(lines={line_count}/{max_lines}, pub_fns={pub_fn_count}/{max_pub_fns}, "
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
