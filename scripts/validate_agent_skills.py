#!/usr/bin/env python3
"""Deterministic Agent Skills CI validator and static Python AST security guard.

Pure Python stdlib implementation (zero third-party dependencies, zero network
calls). Complements repository skill catalog sync checks by validating:

1. Discovery & metadata integrity across skill packages (`skills/`,
   `ui/public/skills/`, `runtime/plugins/*/skills/`, `crates/insar-agent/skills/`):
   - Fails closed on symlinked roots, symlinked skill/plugin directories, and
     symlinked manifests/scripts.
   - YAML frontmatter parsing (single-line, quoted, inline lists, multi-line
     block scalars, nested mappings/lists, duplicate key rejection).
   - Required `name` (kebab-case, matches directory name, unique globally) and
     `description` (non-empty, bounded length).
   - Validates frontmatter `allowed-tools` against `agent-tool-catalog.v1.json`
     when catalog checking is enabled.
   - Optional JSON manifest validity (`skill.json`, `plugin.json`,
     `skill-pack.manifest.v1.json`); rejects unreviewed self-granted
     `allow_network: true`.
2. Negative-capability / non-goal boundary contract checks:
   - Verifies explicit `## Boundaries` section (in post-frontmatter body,
     ignoring fenced code blocks, stopping on `# ` or `## `) declaring auth
     prerequisites (word-boundary regex) and out-of-scope operations, or
     structured `non_goals` / `out_of_scope` / `prohibited_actions` lists with
     English and auth-prerequisite enforcement.
   - Validates `contracts/v3/agent-tool-catalog.v1.json` capability boundaries
     when running in repository mode.
3. Reference integrity, path-traversal & symlink guard:
   - Rejects symlinks anywhere inside skill/plugin directories.
   - Scans dotfiles and dot-directories (ignoring only `.DS_Store` and
     `__pycache__`).
   - Verifies every relative file reference inside `SKILL.md` (ignoring inline
     backtick code spans for Markdown links) exists inside the skill directory,
     allows only `http:`, `https:`, and `mailto:` external schemes, and never
     escapes via `..`, absolute paths, or symlinks.
4. Size, binary & host-script guard:
   - Flags oversized `SKILL.md` files, excessive file sizes, inline base64/data
     blobs, unexpected binary files, and forbidden host shell scripts.
5. Static Python AST script security guard (default-deny):
   - Runs over every `.py` / `.pyw` / Python-shebang script under discovered
     skill and full `runtime/plugins/` trees and supports standalone
     `--check-script <path>` verification (including ancestor symlink checks).
   - Tracks module/function aliases across imports, assignments, `NamedExpr`
     (`:=`), and nested tuple/list unpacking; rejects non-call first-class
     references to banned callables; blocks dynamic execution/loading,
     platform OS/FFI modules, `importlib.util`/`machinery`, `asyncio`
     subprocess calls, `code`, MRO/frame reflection attributes, wildcard
     imports, network modules (unless explicitly allowlisted), unsafe
     `shutil.rmtree` (including `path=` keyword and dynamic targets), and
     sensitive host/Zone-F/credential path literals of any length.
   - Fails closed on `SyntaxError`, `UnicodeDecodeError`, `OSError`, or symlinks.
"""

from __future__ import annotations

import argparse
import ast
import json
import os
import re
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any
from urllib.parse import unquote

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_TOOL_CATALOG = REPO_ROOT / "contracts" / "v3" / "agent-tool-catalog.v1.json"

MIN_NAME_LEN = 1
MAX_NAME_LEN = 64
MIN_DESCRIPTION_LEN = 10
MAX_DESCRIPTION_LEN = 1024
MAX_COMPATIBILITY_LEN = 500

MAX_SKILL_MD_LINES = 500
MAX_SKILL_MD_BYTES = 64 * 1024
WARN_SKILL_MD_BYTES = 40 * 1024
MAX_SKILL_FILE_BYTES = 256 * 1024
MAX_SKILL_TOTAL_BYTES = 4 * 1024 * 1024
MAX_INLINE_LINE_CHARS = 4096

SKILL_SLUG_RE = re.compile(r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
BLOCK_SCALAR_RE = re.compile(r"^([|>])([+-]?\d*|\d*[+-]?)$")
CJK_RE = re.compile(
    r"[\u3000-\u303f\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uac00-\ud7af\uff00-\uffef]"
)
AUTH_PREREQ_RE = re.compile(
    r"\b(auth|authentication|credential|credentials|oauth|api\s+key|token|no\s+authentication)\b",
    re.IGNORECASE,
)
OUT_OF_SCOPE_RE = re.compile(
    r"\b(out\s+of\s+scope|out-of-scope|not\s+supported|do\s+not\s+use|non-goal|non-goals|prohibited)\b",
    re.IGNORECASE,
)
MD_LINK_RE = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")
INLINE_CODE_SPAN_RE = re.compile(r"`[^`]*`")
INLINE_REL_REF_RE = re.compile(
    r"`((?:references|scripts|assets|agents|eval-viewer)/[^`\s]+)`"
)
DATA_URI_BLOB_RE = re.compile(r"data:[a-zA-Z0-9.+/-]+;base64,[A-Za-z0-9+/=]{128,}")
SNAKE_CASE_RE = re.compile(r"^[a-z][a-z0-9_]*$")
UPPER_CODE_RE = re.compile(r"^[A-Z][A-Z0-9_]*$")
DRIVE_ABS_RE = re.compile(r"^[A-Za-z]:[\\/]")
URL_SCHEME_RE = re.compile(r"^([a-zA-Z][a-zA-Z0-9+.-]*):")
ALLOWED_EXTERNAL_SCHEMES = frozenset({"http", "https", "mailto"})
PYTHON_SHEBANG_RE = re.compile(r"^#!.*\bpython[0-9.]*\b")

PYTHON_SUFFIXES = frozenset({".py", ".pyw"})
IGNORED_DIR_NAMES = frozenset({"__pycache__"})
IGNORED_FILE_NAMES = frozenset({".DS_Store"})
IGNORED_FILE_SUFFIXES = frozenset({".pyc", ".pyo"})
MANIFEST_FILENAMES = frozenset({"skill.json", "plugin.json", "skill-pack.manifest.v1.json"})
NEG_CAP_FIELDS = ("non_goals", "out_of_scope", "prohibited_actions")

HOST_SCRIPT_FORBIDDEN_SUFFIXES = frozenset(
    {".sh", ".bash", ".zsh", ".fish", ".ps1", ".psm1", ".bat", ".cmd", ".vbs"}
)
BINARY_FORBIDDEN_SUFFIXES = (
    frozenset(
        {
            ".exe",
            ".dll",
            ".so",
            ".dylib",
            ".bin",
            ".msi",
            ".jar",
            ".zip",
            ".tar",
            ".gz",
            ".tgz",
            ".bz2",
            ".xz",
            ".7z",
            ".whl",
            ".sqlite",
            ".sqlite3",
            ".db",
            ".pyc",
            ".pyo",
        }
    )
    | HOST_SCRIPT_FORBIDDEN_SUFFIXES
)
ALLOWED_BINARY_ASSET_SUFFIXES = frozenset(
    {".png", ".jpg", ".jpeg", ".webp", ".gif", ".pdf", ".ico"}
)

ALLOWED_EXECUTION_MODES = frozenset(
    {"sync_read", "async_job", "local_inspect", "remote_mcp"}
)
RESERVED_REDIRECT_TARGETS = frozenset(
    {"manual_workflow", "external_plugin", "unsupported"}
)

# Forbidden AST categories (default-deny for Geo-Python scripts).
DYNAMIC_EXEC_BUILTINS = frozenset({"eval", "exec", "compile", "__import__", "execfile"})
REFLECTION_BUILTINS = frozenset({"globals", "locals", "vars"})
GUARDED_BUILTINS = DYNAMIC_EXEC_BUILTINS | REFLECTION_BUILTINS | frozenset({"getattr"})
REFLECTION_ATTRS = frozenset(
    {
        "__builtins__",
        "__dict__",
        "__globals__",
        "__subclasses__",
        "__bases__",
        "__base__",
        "__mro__",
        "f_globals",
        "f_builtins",
        "f_locals",
        "gi_frame",
        "cr_frame",
        "ag_frame",
    }
)
OPERATOR_DISPATCH_ATTRS = frozenset({"attrgetter", "methodcaller"})

OS_SPAWN_ATTRS = frozenset(
    {
        "system",
        "popen",
        "execl",
        "execle",
        "execlp",
        "execlpe",
        "execv",
        "execve",
        "execvp",
        "execvpe",
        "spawnl",
        "spawnle",
        "spawnlp",
        "spawnlpe",
        "spawnv",
        "spawnve",
        "spawnvp",
        "spawnvpe",
        "fork",
        "forkpty",
        "startfile",
        "posix_spawn",
        "posix_spawnp",
    }
)
PTY_ATTRS = frozenset({"spawn", "fork", "openpty"})
RUNPY_ATTRS = frozenset({"run_module", "run_path"})
ASYNCIO_SUBPROCESS_ATTRS = frozenset(
    {
        "create_subprocess_shell",
        "create_subprocess_exec",
        "subprocess_shell",
        "subprocess_exec",
    }
)
CODE_ATTRS = frozenset({"interact", "InteractiveInterpreter", "InteractiveConsole"})
SUBPROCESS_CALL_ATTRS = frozenset(
    {"run", "Popen", "call", "check_call", "check_output", "getoutput", "getstatusoutput"}
)
GENERIC_METHOD_NAMES = frozenset({"run", "call", "spawn"})

NETWORK_MODULES = frozenset(
    {
        "socket",
        "urllib",
        "http",
        "requests",
        "httpx",
        "aiohttp",
        "ftplib",
        "smtplib",
        "telnetlib",
        "paramiko",
        "websocket",
        "websockets",
        "ssl",
        "webbrowser",
    }
)

NATIVE_OR_DESER_MODULES = frozenset(
    {
        "ctypes",
        "_ctypes",
        "cffi",
        "pickle",
        "_pickle",
        "cPickle",
        "marshal",
        "shelve",
        "posix",
        "nt",
        "_posixsubprocess",
        "_imp",
        "code",
    }
)
FORBIDDEN_IMPORTLIB_SUBMODULES = frozenset({"util", "machinery"})
GUARDED_WILDCARD_MODULES = frozenset(
    {
        "os",
        "subprocess",
        "pty",
        "builtins",
        "importlib",
        "runpy",
        "operator",
        "functools",
        "shutil",
        "posix",
        "nt",
        "asyncio",
        "sys",
        "code",
        "pickle",
        "marshal",
        "ctypes",
        "_ctypes",
        "cffi",
        "shelve",
        "_imp",
        "_posixsubprocess",
    }
)

PATH_CONSTRUCTOR_NAMES = frozenset(
    {"Path", "PurePath", "PosixPath", "PurePosixPath", "WindowsPath", "PureWindowsPath"}
)

SENSITIVE_PATH_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("ssh_dir", re.compile(r"(?:^|[\\/\s~\"'])\.ssh(?:$|[\\/\s\"'])")),
    ("aws_dir", re.compile(r"(?:^|[\\/\s~\"'])\.aws(?:$|[\\/\s\"'])")),
    ("etc_passwd", re.compile(r"/etc/passwd\b")),
    ("etc_shadow", re.compile(r"/etc/shadow\b")),
    ("proc_environ", re.compile(r"/proc/(?:self|\d+)/environ\b")),
    ("netrc_file", re.compile(r"(?:^|[\\/\s~\"'])\.netrc\b")),
    (
        "dotenv_file",
        re.compile(
            r"(?:^|[\\/\s\"'])\.env(?:\.(?:local|production|staging|development))?(?:$|[\\/\s\"'])"
        ),
    ),
    ("zone_f_eostage", re.compile(r"(?:^|[\\/\s~\"'])\.eostage(?:$|[\\/\s\"'])")),
    ("zone_f_lineage", re.compile(r"\blineage\.jsonl\b")),
    ("cdsapirc", re.compile(r"(?:^|[\\/\s~\"'])\.cdsapirc\b")),
    ("urs_cookies", re.compile(r"(?:^|[\\/\s~\"'])\.urs_cookies\b")),
    ("dodsrc", re.compile(r"(?:^|[\\/\s~\"'])\.dodsrc\b")),
    ("gcloud_config", re.compile(r"\.config[\\/]gcloud(?:$|[\\/\s\"'])")),
    ("gcloud_adc", re.compile(r"\bapplication_default_credentials\.json\b")),
    ("earthengine_config", re.compile(r"\.config[\\/]earthengine(?:$|[\\/\s\"'])")),
    ("kube_dir", re.compile(r"(?:^|[\\/\s~\"'])\.kube(?:$|[\\/\s\"'])")),
    ("gnupg_dir", re.compile(r"(?:^|[\\/\s~\"'])\.gnupg(?:$|[\\/\s\"'])")),
)

UNSAFE_RMTREE_LITERALS = frozenset(
    {"/", "\\", "~", "..", ".", "/etc", "/usr", "/var", "/bin", "/home", "/Users", "/tmp"}
)

# Host-reviewed repository allowlist for skill manifests that explicitly request
# `allow_network: true` (fail-closed: unreviewed skill-local manifests cannot
# self-grant network access in CI).
REVIEWED_NETWORK_SKILL_MANIFESTS: frozenset[str] = frozenset(
    {
        "ui/public/skills/ecmwf-era5-atmospheric-analysis/skill.json",
    }
)

# Reviewed, narrowly-scoped module exemptions for pre-existing legacy scripts
# bundled under ui/public/skills/. Dynamic execution, ctypes, pickle, os.system,
# shell=True, destructive rmtree, and sensitive path access remain unconditionally
# blocked even for allowlisted paths. Standalone --check-script NEVER uses this table.
LEGACY_BUNDLE_CAPABILITY_ALLOWLIST: dict[str, frozenset[str]] = {
    "ui/public/skills/ecmwf-open-data/scripts/ecmwf_status.py": frozenset({"urllib"}),
    "ui/public/skills/ecmwf-open-data/scripts/odcatalog.py": frozenset({"urllib"}),
    "ui/public/skills/ecmwf-open-data/scripts/odpoint.py": frozenset({"sibling_import"}),
    "ui/public/skills/ecmwf-open-data/scripts/test_ecmwf_scripts.py": frozenset(
        {"urllib", "importlib_util"}
    ),
    "ui/public/skills/landsat-observation-availability/scripts/landsat_mpc_availability.py": frozenset(
        {"urllib"}
    ),
    "ui/public/skills/skill-creator/eval-viewer/generate_review.py": frozenset(
        {"http_server", "browser_open", "safe_subprocess"}
    ),
    "ui/public/skills/skill-creator/scripts/improve_description.py": frozenset(
        {"safe_subprocess"}
    ),
    "ui/public/skills/skill-creator/scripts/run_eval.py": frozenset({"safe_subprocess"}),
    "ui/public/skills/skill-creator/scripts/run_loop.py": frozenset({"browser_open"}),
    "ui/public/skills/skill-creator/scripts/test_skill_creator_scripts.py": frozenset(
        {"importlib_util"}
    ),
}

# Standard macOS OS-level symlinked system prefixes above temp/workspace dirs.
MACOS_SYSTEM_SYMLINK_ROOTS = frozenset({Path("/var"), Path("/tmp"), Path("/etc")})


@dataclass(frozen=True)
class Finding:
    code: str
    category: str
    path: str
    line: int | None
    message: str


def _rel_display(path: Path, base: Path) -> str:
    try:
        return path.relative_to(base).as_posix()
    except ValueError:
        return path.as_posix()


def _strip_yaml_quotes(value: str) -> str:
    val = value.strip()
    if len(val) >= 2 and (
        (val[0] == '"' and val[-1] == '"') or (val[0] == "'" and val[-1] == "'")
    ):
        return val[1:-1]
    return val


def _has_python_shebang(path: Path) -> bool:
    try:
        with path.open("rb") as handle:
            first_line = handle.readline(256)
    except OSError:
        return False
    return bool(PYTHON_SHEBANG_RE.match(first_line.decode("utf-8", errors="replace")))


def _has_symlink_ancestor(path: Path, anchor_root: Path | None = None) -> Path | None:
    """Return the first symlink component along `path`, or None if clean.

    When `anchor_root` is provided and `path` sits beneath it, checks every
    component from `anchor_root` (inclusive) down to `path`. Otherwise checks
    from filesystem root downward while skipping standard macOS OS symlinks
    (`/var`, `/tmp`, `/etc`).
    """
    abs_path = Path(os.path.abspath(path))
    if anchor_root is not None:
        abs_anchor = Path(os.path.abspath(anchor_root))
        try:
            rel = abs_path.relative_to(abs_anchor)
        except ValueError:
            rel = None
        if rel is not None:
            cursor = abs_anchor
            if cursor.is_symlink():
                return cursor
            for part in rel.parts:
                cursor = cursor / part
                if cursor.is_symlink():
                    return cursor
            return None

    cursor = Path(abs_path.anchor)
    for part in abs_path.parts[1:]:
        cursor = cursor / part
        if cursor.is_symlink():
            if sys.platform == "darwin" and cursor in MACOS_SYSTEM_SYMLINK_ROOTS:
                continue
            return cursor
    return None


def parse_yaml_frontmatter(markdown: str) -> tuple[dict[str, Any] | None, str, int, list[str]]:
    """Parse YAML frontmatter using pure stdlib; return (data, body, body_start_line, errors)."""
    errors: list[str] = []
    text = markdown.lstrip("\ufeff")
    lines = text.splitlines()
    if not lines or lines[0].rstrip() != "---":
        return None, text, 1, ["SKILL.md must begin with a YAML frontmatter '---' delimiter"]

    end_idx: int | None = None
    for idx in range(1, len(lines)):
        if lines[idx].rstrip() == "---":
            end_idx = idx
            break
    if end_idx is None:
        return None, text, 1, ["SKILL.md YAML frontmatter is missing closing '---' delimiter"]

    fm_lines = lines[1:end_idx]
    body = "\n".join(lines[end_idx + 1 :])
    body_start_line = end_idx + 2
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
        if key in data:
            errors.append(f"Duplicate frontmatter key '{key}' at line {i + 2}")

        if val.startswith("[") and val.endswith("]"):
            inner = val[1:-1].strip()
            if not inner:
                data[key] = []
            else:
                data[key] = [
                    _strip_yaml_quotes(part) for part in inner.split(",") if part.strip()
                ]
            i += 1
            continue
        if val.startswith("[") or val.startswith("{"):
            errors.append(f"Malformed inline YAML value for '{key}' at line {i + 2}: {val!r}")
            data[key] = val
            i += 1
            continue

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
                block_lines.append(cand[min(indent, base_indent) :])
                i += 1
            while block_lines and block_lines[-1] == "" and "-" in chomp:
                block_lines.pop()
            if style == ">":
                folded: list[str] = []
                paragraph: list[str] = []
                for bl in block_lines:
                    if bl.strip() == "":
                        if paragraph:
                            folded.append(" ".join(paragraph))
                            paragraph = []
                        folded.append("")
                    else:
                        paragraph.append(bl.strip())
                if paragraph:
                    folded.append(" ".join(paragraph))
                data[key] = "\n".join(folded).strip()
            else:
                data[key] = "\n".join(block_lines).strip()
            continue

        if val == "":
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
            elif nested_lines:
                nested_map: dict[str, str] = {}
                for nl in nested_lines:
                    if ":" not in nl:
                        errors.append(f"Malformed nested entry under '{key}': {nl!r}")
                        continue
                    nk, nv = nl.split(":", 1)
                    nested_map[nk.strip()] = _strip_yaml_quotes(nv)
                data[key] = nested_map
            else:
                data[key] = ""
            continue

        data[key] = _strip_yaml_quotes(val)
        i += 1

    return data, body, body_start_line, errors


def _fence_marker(line: str) -> tuple[str, int] | None:
    trimmed = line.lstrip(" ")
    if len(line) - len(trimmed) > 3 or not trimmed:
        return None
    first = trimmed[0]
    if first not in ("`", "~"):
        return None
    count = len(trimmed) - len(trimmed.lstrip(first))
    return (first, count) if count >= 3 else None


def _closes_fence(line: str, fence: tuple[str, int]) -> bool:
    trimmed = line.strip()
    return (
        bool(trimmed)
        and all(ch == fence[0] for ch in trimmed)
        and len(trimmed) >= fence[1]
    )


def _strip_fenced_blocks_with_lines(text: str) -> list[tuple[int, str]]:
    """Return (1-based line number, line) tuples excluding fenced code blocks."""
    out: list[tuple[int, str]] = []
    fence: tuple[str, int] | None = None
    for idx, line in enumerate(text.splitlines(), start=1):
        marker = _fence_marker(line)
        if marker is not None:
            if fence is None:
                fence = marker
                continue
            if _closes_fence(line, fence):
                fence = None
                continue
        if fence is None:
            out.append((idx, line))
    return out


def extract_markdown_section(text: str, heading: str) -> str | None:
    """Extract body under an exact `## ...` heading, ignoring fenced code blocks.

    Terminates on the next `# ` or `## ` heading outside a code fence.
    """
    target = heading.strip()
    lines = _strip_fenced_blocks_with_lines(text)
    start_idx: int | None = None
    for pos, (_, line) in enumerate(lines):
        stripped = line.strip()
        if start_idx is None:
            if stripped == target:
                start_idx = pos + 1
        else:
            lstrip = line.lstrip()
            if lstrip.startswith("## ") or lstrip.startswith("# "):
                return "\n".join(item for _, item in lines[start_idx:pos]).strip()
    if start_idx is None:
        return None
    return "\n".join(item for _, item in lines[start_idx:]).strip()


def _validate_negcap_list(
    field_name: str, value: Any, rel_path: str, errors: list[Finding]
) -> list[str] | None:
    if not isinstance(value, list) or not value:
        errors.append(
            Finding(
                "NEGCAP_INVALID_FORMAT",
                "boundary",
                rel_path,
                None,
                f"'{field_name}' must be a non-empty list of non-empty strings",
            )
        )
        return None
    seen: set[str] = set()
    cleaned: list[str] = []
    ok = True
    for item in value:
        if not isinstance(item, str) or not item.strip():
            errors.append(
                Finding(
                    "NEGCAP_INVALID_ENTRY",
                    "boundary",
                    rel_path,
                    None,
                    f"'{field_name}' entries must be non-empty strings (got {item!r})",
                )
            )
            ok = False
            continue
        norm = item.strip().lower()
        if norm in seen:
            errors.append(
                Finding(
                    "NEGCAP_DUPLICATE_ENTRY",
                    "boundary",
                    rel_path,
                    None,
                    f"'{field_name}' contains duplicate entry {item!r}",
                )
            )
            ok = False
        seen.add(norm)
        cleaned.append(item.strip())
    return cleaned if ok else None


def _validate_skill_boundaries(
    skill_md_body: str,
    fm: dict[str, Any] | None,
    manifest_negcap: dict[str, Any],
    rel_skill_md: str,
    is_legacy_embedded_insar: bool,
    errors: list[Finding],
    warnings: list[Finding],
) -> None:
    structured_entries: list[str] = []
    has_structured_negcap = False
    for source_label, container in (("frontmatter", fm), ("manifest", manifest_negcap)):
        if not isinstance(container, dict):
            continue
        for field in NEG_CAP_FIELDS:
            if field in container:
                parsed = _validate_negcap_list(
                    f"{source_label}.{field}", container[field], rel_skill_md, errors
                )
                if parsed is not None:
                    has_structured_negcap = True
                    structured_entries.extend(parsed)

    boundaries_section = extract_markdown_section(skill_md_body, "## Boundaries")
    if boundaries_section is not None:
        if not boundaries_section:
            errors.append(
                Finding(
                    "BOUNDARIES_EMPTY",
                    "boundary",
                    rel_skill_md,
                    None,
                    "'## Boundaries' section must not be empty",
                )
            )
            return
        if CJK_RE.search(boundaries_section):
            errors.append(
                Finding(
                    "BOUNDARIES_NON_ENGLISH",
                    "boundary",
                    rel_skill_md,
                    None,
                    "'## Boundaries' section must be written in English (no CJK characters)",
                )
            )
        if not AUTH_PREREQ_RE.search(boundaries_section):
            errors.append(
                Finding(
                    "BOUNDARIES_MISSING_AUTH",
                    "boundary",
                    rel_skill_md,
                    None,
                    "'## Boundaries' section must declare auth/credential prerequisites",
                )
            )
        if not OUT_OF_SCOPE_RE.search(boundaries_section):
            errors.append(
                Finding(
                    "BOUNDARIES_MISSING_OUT_OF_SCOPE",
                    "boundary",
                    rel_skill_md,
                    None,
                    "'## Boundaries' section must declare out-of-scope / prohibited operations",
                )
            )
        return

    if has_structured_negcap:
        combined = "\n".join(structured_entries)
        if CJK_RE.search(combined):
            errors.append(
                Finding(
                    "BOUNDARIES_NON_ENGLISH",
                    "boundary",
                    rel_skill_md,
                    None,
                    "structured negative-capability entries must be written in English (no CJK characters)",
                )
            )
        if not AUTH_PREREQ_RE.search(combined):
            errors.append(
                Finding(
                    "BOUNDARIES_MISSING_AUTH",
                    "boundary",
                    rel_skill_md,
                    None,
                    "structured negative-capability declaration must state auth/credential prerequisites",
                )
            )
        return

    if is_legacy_embedded_insar:
        legacy_section = extract_markdown_section(skill_md_body, "## 明确局限")
        if legacy_section:
            warnings.append(
                Finding(
                    "BOUNDARIES_LEGACY_LOCALIZED",
                    "boundary",
                    rel_skill_md,
                    None,
                    "embedded InSAR skill uses localized '## 明确局限' instead of canonical English '## Boundaries'",
                )
            )
            return

    errors.append(
        Finding(
            "BOUNDARIES_MISSING",
            "boundary",
            rel_skill_md,
            None,
            "missing negative-capability boundary declaration ('## Boundaries' or structured non_goals/out_of_scope/prohibited_actions)",
        )
    )


def _check_reference_target(
    raw_ref: str,
    line_no: int,
    skill_dir: Path,
    rel_skill_md: str,
    errors: list[Finding],
) -> None:
    ref = raw_ref.strip().strip("<>").strip()
    if not ref or ref.startswith("#"):
        return

    scheme_match = URL_SCHEME_RE.match(ref)
    if scheme_match and not DRIVE_ABS_RE.match(ref):
        scheme = scheme_match.group(1).lower()
        if scheme in ALLOWED_EXTERNAL_SCHEMES:
            return
        errors.append(
            Finding(
                "REF_FORBIDDEN_SCHEME",
                "reference",
                rel_skill_md,
                line_no,
                f"forbidden URI scheme '{scheme}:' in reference: {raw_ref!r}",
            )
        )
        return

    cleaned = ref.split("#", 1)[0].split("?", 1)[0].strip()
    if not cleaned:
        return
    decoded = unquote(cleaned)

    if decoded.startswith(("/", "\\")) or DRIVE_ABS_RE.match(decoded):
        errors.append(
            Finding(
                "REF_ABSOLUTE_PATH",
                "reference",
                rel_skill_md,
                line_no,
                f"relative reference must not be an absolute path: {raw_ref!r}",
            )
        )
        return

    normalized_slashes = decoded.replace("\\", "/")
    parts = [part for part in normalized_slashes.split("/") if part]
    if ".." in parts:
        errors.append(
            Finding(
                "REF_PATH_TRAVERSAL",
                "reference",
                rel_skill_md,
                line_no,
                f"reference escapes skill directory via '..': {raw_ref!r}",
            )
        )
        return

    cursor = skill_dir
    for part in parts:
        if part == ".":
            continue
        cursor = cursor / part
        if cursor.is_symlink():
            errors.append(
                Finding(
                    "REF_SYMLINK_ESCAPE",
                    "reference",
                    rel_skill_md,
                    line_no,
                    f"reference traverses a symbolic link: {raw_ref!r}",
                )
            )
            return

    try:
        resolved_root = skill_dir.resolve(strict=True)
        resolved_target = cursor.resolve(strict=False)
        resolved_target.relative_to(resolved_root)
    except (OSError, ValueError):
        errors.append(
            Finding(
                "REF_OUTSIDE_SKILL_DIR",
                "reference",
                rel_skill_md,
                line_no,
                f"reference resolves outside skill directory: {raw_ref!r}",
            )
        )
        return

    if not cursor.exists():
        errors.append(
            Finding(
                "REF_MISSING",
                "reference",
                rel_skill_md,
                line_no,
                f"referenced file does not exist within skill directory: {raw_ref!r}",
            )
        )


def _validate_markdown_references(
    body: str,
    body_start_line: int,
    skill_dir: Path,
    rel_skill_md: str,
    errors: list[Finding],
) -> None:
    for rel_line_no, line in _strip_fenced_blocks_with_lines(body):
        abs_line_no = body_start_line + rel_line_no - 1
        seen_on_line: set[str] = set()
        line_no_inline_code = INLINE_CODE_SPAN_RE.sub("", line)
        for match in MD_LINK_RE.finditer(line_no_inline_code):
            target = match.group(1).strip()
            if " " in target and not (target.startswith("<") and target.endswith(">")):
                target = target.split(" ", 1)[0]
            if target not in seen_on_line:
                seen_on_line.add(target)
                _check_reference_target(target, abs_line_no, skill_dir, rel_skill_md, errors)
        for match in INLINE_REL_REF_RE.finditer(line):
            target = match.group(1).strip().rstrip(".,;:")
            if any(ch in target for ch in ("*", "<", ">", "{", "}")):
                continue
            if target not in seen_on_line:
                seen_on_line.add(target)
                _check_reference_target(target, abs_line_no, skill_dir, rel_skill_md, errors)


# ---------------------------------------------------------------------------
# Static Python AST Security Guard
# ---------------------------------------------------------------------------

def _const_str(node: ast.AST | None) -> str | None:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    return None


def _reconstruct_path_literal(node: ast.AST) -> str | None:
    """Fold literal path expressions including multi-arg Path, joinpath, and expanduser."""
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
        left = _reconstruct_path_literal(node.left)
        right = _reconstruct_path_literal(node.right)
        if left is not None and right is not None:
            return left + right
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Div):
        left = _reconstruct_path_literal(node.left)
        right = _reconstruct_path_literal(node.right)
        if left is not None and right is not None:
            return _join_folded_segments([left, right])
    if isinstance(node, ast.JoinedStr):
        parts: list[str] = []
        for value in node.values:
            if isinstance(value, ast.Constant) and isinstance(value.value, str):
                parts.append(value.value)
            else:
                # Interpolated expressions are dynamic/unknown; fail closed.
                return None
        return "".join(parts)
    if isinstance(node, ast.Call):
        fn = node.func
        is_path_ctor = (
            isinstance(fn, ast.Name) and fn.id in PATH_CONSTRUCTOR_NAMES
        ) or (isinstance(fn, ast.Attribute) and fn.attr in PATH_CONSTRUCTOR_NAMES)
        if is_path_ctor and node.args:
            segs = [_reconstruct_path_literal(arg) for arg in node.args]
            if all(s is not None for s in segs):
                return _join_folded_segments([s for s in segs if s is not None])
        if isinstance(fn, ast.Attribute):
            if fn.attr == "home":
                return "~"
            if fn.attr == "expanduser":
                if node.args:
                    return _reconstruct_path_literal(node.args[0])
                return _reconstruct_path_literal(fn.value)
            if fn.attr == "joinpath":
                base = _reconstruct_path_literal(fn.value)
                segs = [_reconstruct_path_literal(arg) for arg in node.args]
                if base is not None and all(s is not None for s in segs):
                    return _join_folded_segments(
                        [base, *(s for s in segs if s is not None)]
                    )
            if fn.attr == "join":
                segs = [_reconstruct_path_literal(arg) for arg in node.args]
                if segs and all(s is not None for s in segs):
                    return _join_folded_segments([s for s in segs if s is not None])
    return None


def _join_folded_segments(segments: list[str]) -> str:
    acc = ""
    for seg in segments:
        norm_seg = seg.replace("\\", "/")
        if not acc:
            acc = norm_seg
        elif norm_seg.startswith("/") or DRIVE_ABS_RE.match(norm_seg):
            acc = norm_seg
        else:
            acc = f"{acc.rstrip('/')}/{norm_seg.lstrip('/')}"
    return acc


def _is_unsafe_rmtree_target(node: ast.AST | None) -> str | None:
    if node is None:
        return "<missing>"
    target = _reconstruct_path_literal(node)
    if target is None:
        return "<dynamic>"
    norm = target.strip().replace("\\", "/")
    if norm in UNSAFE_RMTREE_LITERALS or norm.startswith(
        ("~", "/etc", "/usr", "/var", "/bin", "/System", "/Users", "/home")
    ):
        return target
    if DRIVE_ABS_RE.match(target):
        return target
    if norm == "/" or norm.startswith("/"):
        return target
    parts = [p for p in norm.split("/") if p]
    if ".." in parts:
        return target
    return None


def _subprocess_shell_violation(node: ast.Call) -> str | None:
    if any(isinstance(arg, ast.Starred) for arg in node.args):
        return "*args"
    if len(node.args) > 1:
        return "positional_args_beyond_cmd"
    for kw in node.keywords:
        if kw.arg is None:
            return "**kwargs"
        if kw.arg == "shell":
            if isinstance(kw.value, ast.Constant) and kw.value.value is False:
                continue
            return (
                "shell=True"
                if (isinstance(kw.value, ast.Constant) and kw.value.value is True)
                else "shell=<dynamic>"
            )
    return None


def _check_sensitive_string(
    value: str,
    lineno: int | None,
    display_path: str,
    errors: list[Finding],
    reported_keys: set[tuple[int | None, str]],
) -> None:
    if not value or not value.strip():
        return
    for label, pattern in SENSITIVE_PATH_PATTERNS:
        if pattern.search(value):
            dedup = (lineno, label)
            if dedup in reported_keys:
                continue
            reported_keys.add(dedup)
            snippet = value.strip()
            if len(snippet) > 120:
                snippet = snippet[:117] + "..."
            errors.append(
                Finding(
                    "AST_SENSITIVE_PATH",
                    "ast_security",
                    display_path,
                    lineno,
                    f"forbidden reference to sensitive host path ({label}): {snippet!r}",
                )
            )


def _node_contains_call_or_subscript(node: ast.AST) -> bool:
    return any(isinstance(sub, (ast.Call, ast.Subscript)) for sub in ast.walk(node))


def _iter_assignment_pairs(target: ast.AST, value: ast.AST) -> list[tuple[str, ast.AST]]:
    """Flatten simple assignments and nested tuple/list unpacking pairs."""
    if isinstance(target, ast.Name):
        return [(target.id, value)]
    if isinstance(target, (ast.Tuple, ast.List)) and isinstance(
        value, (ast.Tuple, ast.List)
    ):
        pairs: list[tuple[str, ast.AST]] = []
        for sub_t, sub_v in zip(target.elts, value.elts):
            pairs.extend(_iter_assignment_pairs(sub_t, sub_v))
        return pairs
    return []


def _banned_value_target(
    node: ast.AST,
    module_aliases: dict[str, set[str]],
    direct_aliases: dict[str, str],
) -> str | None:
    """Return canonical forbidden callable name for a non-call value node, if any."""
    if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load):
        if node.id in direct_aliases:
            return direct_aliases[node.id]
        if node.id in DYNAMIC_EXEC_BUILTINS or node.id in REFLECTION_BUILTINS:
            return node.id
        return None
    if isinstance(node, ast.Attribute) and isinstance(node.value, ast.Name):
        canonical = _resolve_attr_target(node.value.id, node.attr, module_aliases)
        if canonical is not None and canonical not in {"shutil.rmtree", "functools.partial"}:
            return canonical
    return None


def validate_python_script_ast(
    script_path: Path,
    display_path: str,
    *,
    allow_network: bool = False,
    legacy_exemptions: frozenset[str] = frozenset(),
    anchor_root: Path | None = None,
) -> tuple[list[Finding], list[Finding]]:
    """Statically parse and security-check a Python script using `ast.parse()`."""
    errors: list[Finding] = []
    allowlisted: list[Finding] = []

    symlink_hit = _has_symlink_ancestor(script_path, anchor_root=anchor_root)
    if symlink_hit is not None:
        errors.append(
            Finding(
                "AST_SYMLINK_SCRIPT",
                "ast_security",
                display_path,
                None,
                f"symbolic link is forbidden for Python script or ancestor: {symlink_hit.as_posix()}",
            )
        )
        return errors, allowlisted

    try:
        source = script_path.read_text(encoding="utf-8")
    except UnicodeDecodeError as exc:
        return [
            Finding(
                "AST_ENCODING_ERROR",
                "ast_security",
                display_path,
                None,
                f"script is not valid UTF-8: {exc}",
            )
        ], allowlisted
    except OSError as exc:
        return [
            Finding(
                "AST_READ_ERROR",
                "ast_security",
                display_path,
                None,
                f"unable to read script: {exc}",
            )
        ], allowlisted

    try:
        tree = ast.parse(source, filename=display_path)
    except SyntaxError as exc:
        return [
            Finding(
                "AST_SYNTAX_ERROR",
                "ast_security",
                display_path,
                exc.lineno,
                f"Python syntax error (fail-closed): {exc.msg}",
            )
        ], allowlisted

    allow_all_network = allow_network
    allow_urllib = allow_all_network or ("urllib" in legacy_exemptions)
    allow_http_server = allow_all_network or ("http_server" in legacy_exemptions)
    allow_browser_open = allow_all_network or ("browser_open" in legacy_exemptions)
    allow_safe_subprocess = "safe_subprocess" in legacy_exemptions
    allow_sibling_import = "sibling_import" in legacy_exemptions
    allow_importlib_util = "importlib_util" in legacy_exemptions

    module_aliases: dict[str, set[str]] = {
        "os": {"os"},
        "subprocess": {"subprocess"},
        "pty": {"pty"},
        "importlib": {"importlib"},
        "builtins": {"builtins"},
        "operator": {"operator"},
        "functools": {"functools"},
        "shutil": {"shutil"},
        "runpy": {"runpy"},
        "sys": {"sys"},
        "pickle": {"pickle"},
        "marshal": {"marshal"},
        "asyncio": {"asyncio"},
        "code": {"code"},
    }
    direct_aliases: dict[str, str] = {}

    def _is_network_import_allowed(full_name: str, top: str) -> str | None:
        if allow_all_network:
            return "AST_ALLOWLISTED_NETWORK"
        if top == "urllib" and allow_urllib:
            return "AST_ALLOWLISTED_URLLIB"
        if full_name == "http.server" and allow_http_server:
            return "AST_ALLOWLISTED_HTTP_SERVER"
        if top == "webbrowser" and allow_browser_open:
            return "AST_ALLOWLISTED_BROWSER"
        return None

    def _record_import(top: str, full_name: str, bound: str, lineno: int) -> None:
        if top in NATIVE_OR_DESER_MODULES:
            errors.append(
                Finding(
                    "AST_FORBIDDEN_IMPORT",
                    "ast_security",
                    display_path,
                    lineno,
                    f"forbidden native/OS/deserialization module import '{full_name}'",
                )
            )
            if top in module_aliases:
                module_aliases[top].add(bound)
            return
        if full_name in {"importlib.util", "importlib.machinery"}:
            if full_name == "importlib.util" and allow_importlib_util:
                allowlisted.append(
                    Finding(
                        "AST_ALLOWLISTED_IMPORTLIB_UTIL",
                        "allowlist",
                        display_path,
                        lineno,
                        f"'{full_name}' permitted by legacy unit-test allowlist",
                    )
                )
            else:
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_IMPORT",
                        "ast_security",
                        display_path,
                        lineno,
                        f"forbidden importlib loader submodule import '{full_name}'",
                    )
                )
            module_aliases["importlib"].add(bound)
            return
        if top in NETWORK_MODULES:
            allow_code = _is_network_import_allowed(full_name, top)
            if allow_code is not None:
                allowlisted.append(
                    Finding(
                        allow_code,
                        "allowlist",
                        display_path,
                        lineno,
                        f"network import '{full_name}' permitted by explicit allowlist",
                    )
                )
            else:
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_NETWORK_IMPORT",
                        "ast_security",
                        display_path,
                        lineno,
                        f"forbidden network/exfiltration module import '{full_name}' (default-deny)",
                    )
                )
            return
        if full_name == "asyncio.subprocess" or full_name.startswith("asyncio.subprocess."):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_SUBPROCESS_IMPORT",
                    "ast_security",
                    display_path,
                    lineno,
                    f"forbidden asyncio subprocess import '{full_name}'",
                )
            )
            module_aliases["asyncio"].add(bound)
            return
        if top == "subprocess":
            if allow_safe_subprocess:
                allowlisted.append(
                    Finding(
                        "AST_ALLOWLISTED_SUBPROCESS",
                        "allowlist",
                        display_path,
                        lineno,
                        f"subprocess import '{full_name}' permitted under shell=False legacy allowlist",
                    )
                )
            else:
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_SUBPROCESS_IMPORT",
                        "ast_security",
                        display_path,
                        lineno,
                        f"forbidden subprocess import '{full_name}'",
                    )
                )
            module_aliases["subprocess"].add(bound)
            return
        if top == "pty":
            errors.append(
                Finding(
                    "AST_FORBIDDEN_PTY_IMPORT",
                    "ast_security",
                    display_path,
                    lineno,
                    f"forbidden pty import '{full_name}'",
                )
            )
            module_aliases["pty"].add(bound)
            return
        if top in module_aliases:
            module_aliases[top].add(bound)

    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                top = alias.name.split(".", 1)[0]
                bound = alias.asname or top
                _record_import(top, alias.name, bound, node.lineno)
        elif isinstance(node, ast.ImportFrom):
            module = node.module or ""
            top = module.split(".", 1)[0]
            if top in NATIVE_OR_DESER_MODULES:
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_IMPORT",
                        "ast_security",
                        display_path,
                        node.lineno,
                        f"forbidden native/OS/deserialization import 'from {module} import ...'",
                    )
                )
                continue
            if module in {"importlib.util", "importlib.machinery"}:
                if module == "importlib.util" and allow_importlib_util:
                    allowlisted.append(
                        Finding(
                            "AST_ALLOWLISTED_IMPORTLIB_UTIL",
                            "allowlist",
                            display_path,
                            node.lineno,
                            f"'from {module} import ...' permitted by legacy unit-test allowlist",
                        )
                    )
                else:
                    errors.append(
                        Finding(
                            "AST_FORBIDDEN_IMPORT",
                            "ast_security",
                            display_path,
                            node.lineno,
                            f"forbidden importlib loader import 'from {module} import ...'",
                        )
                    )
                continue
            if top in NETWORK_MODULES:
                allow_code = _is_network_import_allowed(module, top)
                if allow_code is not None:
                    allowlisted.append(
                        Finding(
                            allow_code,
                            "allowlist",
                            display_path,
                            node.lineno,
                            f"network import 'from {module} import ...' permitted by explicit allowlist",
                        )
                    )
                else:
                    errors.append(
                        Finding(
                            "AST_FORBIDDEN_NETWORK_IMPORT",
                            "ast_security",
                            display_path,
                            node.lineno,
                            f"forbidden network/exfiltration import 'from {module} import ...' (default-deny)",
                        )
                    )
                continue
            if top == "subprocess":
                if not allow_safe_subprocess:
                    errors.append(
                        Finding(
                            "AST_FORBIDDEN_SUBPROCESS_IMPORT",
                            "ast_security",
                            display_path,
                            node.lineno,
                            f"forbidden subprocess import 'from {module} import ...'",
                        )
                    )
                else:
                    allowlisted.append(
                        Finding(
                            "AST_ALLOWLISTED_SUBPROCESS",
                            "allowlist",
                            display_path,
                            node.lineno,
                            f"subprocess import 'from {module} import ...' permitted under shell=False legacy allowlist",
                        )
                    )
            if module == "asyncio.subprocess" or module.startswith("asyncio.subprocess."):
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_SUBPROCESS_IMPORT",
                        "ast_security",
                        display_path,
                        node.lineno,
                        f"forbidden asyncio subprocess import 'from {module} import ...'",
                    )
                )
            if top == "pty":
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_PTY_IMPORT",
                        "ast_security",
                        display_path,
                        node.lineno,
                        f"forbidden pty import 'from {module} import ...'",
                    )
                )
            for alias in node.names:
                if alias.name == "*" and top in GUARDED_WILDCARD_MODULES:
                    errors.append(
                        Finding(
                            "AST_WILDCARD_IMPORT",
                            "ast_security",
                            display_path,
                            node.lineno,
                            f"wildcard import 'from {module} import *' is forbidden",
                        )
                    )
                    continue
                bound = alias.asname or alias.name
                if module == "os" and alias.name in OS_SPAWN_ATTRS:
                    direct_aliases[bound] = f"os.{alias.name}"
                elif module == "subprocess" and alias.name in SUBPROCESS_CALL_ATTRS:
                    direct_aliases[bound] = f"subprocess.{alias.name}"
                elif module == "pty" and alias.name in PTY_ATTRS:
                    direct_aliases[bound] = f"pty.{alias.name}"
                elif module in {"asyncio", "asyncio.subprocess"}:
                    if alias.name in ASYNCIO_SUBPROCESS_ATTRS:
                        direct_aliases[bound] = f"asyncio.{alias.name}"
                    elif module == "asyncio" and alias.name == "subprocess":
                        errors.append(
                            Finding(
                                "AST_FORBIDDEN_SUBPROCESS_IMPORT",
                                "ast_security",
                                display_path,
                                node.lineno,
                                "forbidden asyncio subprocess import 'from asyncio import subprocess'",
                            )
                        )
                        module_aliases["asyncio"].add(bound)
                elif module == "importlib":
                    if alias.name in {"import_module", "__import__"}:
                        direct_aliases[bound] = f"importlib.{alias.name}"
                    elif alias.name in FORBIDDEN_IMPORTLIB_SUBMODULES:
                        if alias.name == "util" and allow_importlib_util:
                            allowlisted.append(
                                Finding(
                                    "AST_ALLOWLISTED_IMPORTLIB_UTIL",
                                    "allowlist",
                                    display_path,
                                    node.lineno,
                                    "'from importlib import util' permitted by legacy unit-test allowlist",
                                )
                            )
                        else:
                            errors.append(
                                Finding(
                                    "AST_FORBIDDEN_IMPORT",
                                    "ast_security",
                                    display_path,
                                    node.lineno,
                                    f"forbidden importlib loader import 'from importlib import {alias.name}'",
                                )
                            )
                elif module == "builtins":
                    if alias.name in GUARDED_BUILTINS:
                        direct_aliases[bound] = (
                            "builtins.getattr" if alias.name == "getattr" else alias.name
                        )
                elif module == "operator" and alias.name in OPERATOR_DISPATCH_ATTRS:
                    direct_aliases[bound] = f"operator.{alias.name}"
                elif module == "runpy" and alias.name in RUNPY_ATTRS:
                    direct_aliases[bound] = f"runpy.{alias.name}"
                elif module == "shutil" and alias.name == "rmtree":
                    direct_aliases[bound] = "shutil.rmtree"
                elif module == "functools" and alias.name == "partial":
                    direct_aliases[bound] = "functools.partial"
                elif module == "sys" and alias.name == "modules":
                    errors.append(
                        Finding(
                            "AST_FORBIDDEN_REFLECTION",
                            "ast_security",
                            display_path,
                            node.lineno,
                            "forbidden import 'from sys import modules'",
                        )
                    )

    # Fixed-point alias propagation across Assign, AnnAssign, NamedExpr, and
    # nested tuple/list unpacking.
    changed = True
    while changed:
        changed = False
        for node in ast.walk(tree):
            pairs: list[tuple[str, ast.AST]] = []
            if isinstance(node, ast.Assign):
                for target in node.targets:
                    pairs.extend(_iter_assignment_pairs(target, node.value))
            elif isinstance(node, ast.AnnAssign) and node.value is not None:
                pairs.extend(_iter_assignment_pairs(node.target, node.value))
            elif isinstance(node, ast.NamedExpr):
                pairs.extend(_iter_assignment_pairs(node.target, node.value))
            for target_name, value in pairs:
                if isinstance(value, ast.Name):
                    for aliases in module_aliases.values():
                        if value.id in aliases and target_name not in aliases:
                            aliases.add(target_name)
                            changed = True
                    resolved_fn = direct_aliases.get(value.id)
                    if resolved_fn is None and value.id in GUARDED_BUILTINS:
                        resolved_fn = (
                            "builtins.getattr" if value.id == "getattr" else value.id
                        )
                    if resolved_fn is not None and target_name not in direct_aliases:
                        direct_aliases[target_name] = resolved_fn
                        changed = True
                elif isinstance(value, ast.Attribute) and isinstance(value.value, ast.Name):
                    canonical = _resolve_attr_target(
                        value.value.id, value.attr, module_aliases
                    )
                    if canonical is None and (
                        value.value.id in module_aliases["builtins"]
                        and value.attr == "getattr"
                    ):
                        canonical = "builtins.getattr"
                    if canonical is not None and target_name not in direct_aliases:
                        direct_aliases[target_name] = canonical
                        changed = True

    reported_sensitive: set[tuple[int | None, str]] = set()
    call_func_nodes: set[int] = set()
    unambiguous_chained_attrs = (
        OS_SPAWN_ATTRS
        | (SUBPROCESS_CALL_ATTRS - GENERIC_METHOD_NAMES)
        | (PTY_ATTRS - GENERIC_METHOD_NAMES)
        | ASYNCIO_SUBPROCESS_ATTRS
        | DYNAMIC_EXEC_BUILTINS
        | OPERATOR_DISPATCH_ATTRS
        | RUNPY_ATTRS
        | CODE_ATTRS
        | {"import_module"}
    )

    for node in ast.walk(tree):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            _check_sensitive_string(
                node.value, node.lineno, display_path, errors, reported_sensitive
            )
        elif isinstance(node, (ast.BinOp, ast.Call, ast.JoinedStr)):
            folded = _reconstruct_path_literal(node)
            if folded is not None:
                _check_sensitive_string(
                    folded,
                    getattr(node, "lineno", None),
                    display_path,
                    errors,
                    reported_sensitive,
                )

        if isinstance(node, ast.Attribute) and node.attr in REFLECTION_ATTRS:
            errors.append(
                Finding(
                    "AST_FORBIDDEN_REFLECTION",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden reflection attribute access '.{node.attr}'",
                )
            )
        if (
            isinstance(node, ast.Attribute)
            and node.attr == "modules"
            and isinstance(node.value, ast.Name)
            and node.value.id in module_aliases["sys"]
        ):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_REFLECTION",
                    "ast_security",
                    display_path,
                    node.lineno,
                    "forbidden sys.modules access",
                )
            )
        if (
            isinstance(node, ast.Name)
            and node.id == "__builtins__"
            and isinstance(node.ctx, ast.Load)
        ):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_REFLECTION",
                    "ast_security",
                    display_path,
                    node.lineno,
                    "forbidden reflection reference '__builtins__'",
                )
            )

        if not isinstance(node, ast.Call):
            continue

        fn = node.func
        call_func_nodes.add(id(fn))
        canonical: str | None = None
        if isinstance(fn, ast.Name):
            canonical = direct_aliases.get(fn.id)
            if canonical is None and fn.id in DYNAMIC_EXEC_BUILTINS:
                canonical = fn.id
            elif canonical is None and fn.id in REFLECTION_BUILTINS:
                canonical = fn.id
            elif canonical is None and fn.id == "getattr":
                canonical = "builtins.getattr"
        elif isinstance(fn, ast.Attribute):
            if isinstance(fn.value, ast.Name):
                canonical = _resolve_attr_target(
                    fn.value.id, fn.attr, module_aliases
                )
                if fn.value.id in module_aliases["builtins"] and fn.attr == "getattr":
                    canonical = "builtins.getattr"
            else:
                if fn.attr in unambiguous_chained_attrs:
                    errors.append(
                        Finding(
                            "AST_CHAINED_FORBIDDEN_CALL",
                            "ast_security",
                            display_path,
                            node.lineno,
                            f"forbidden chained call '.{fn.attr}()'",
                        )
                    )
                    continue
                if fn.attr in GENERIC_METHOD_NAMES and _node_contains_call_or_subscript(
                    fn.value
                ):
                    errors.append(
                        Finding(
                            "AST_CHAINED_FORBIDDEN_CALL",
                            "ast_security",
                            display_path,
                            node.lineno,
                            f"forbidden chained call '.{fn.attr}()' on dynamic receiver",
                        )
                    )
                    continue

        if canonical is None:
            continue

        if canonical in DYNAMIC_EXEC_BUILTINS or canonical == "importlib.__import__":
            errors.append(
                Finding(
                    "AST_FORBIDDEN_EXEC",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden dynamic execution/import call '{canonical}()'",
                )
            )
        elif canonical == "importlib.import_module":
            mod_name = _const_str(node.args[0] if node.args else None)
            if mod_name is None:
                mod_name = _const_str(
                    next((kw.value for kw in node.keywords if kw.arg == "name"), None)
                )
            if allow_sibling_import and mod_name and re.fullmatch(r"[a-z_][a-z0-9_]*", mod_name):
                top = mod_name.split(".", 1)[0]
                if top not in (
                    NATIVE_OR_DESER_MODULES
                    | NETWORK_MODULES
                    | {
                        "os",
                        "subprocess",
                        "pty",
                        "builtins",
                        "importlib",
                        "runpy",
                        "sys",
                        "asyncio",
                    }
                ):
                    allowlisted.append(
                        Finding(
                            "AST_ALLOWLISTED_SIBLING_IMPORT",
                            "allowlist",
                            display_path,
                            node.lineno,
                            f"sibling import_module({mod_name!r}) permitted by legacy allowlist",
                        )
                    )
                    continue
            errors.append(
                Finding(
                    "AST_FORBIDDEN_IMPORT_MODULE",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden dynamic import call 'importlib.import_module({mod_name!r})'",
                )
            )
        elif canonical in REFLECTION_BUILTINS:
            errors.append(
                Finding(
                    "AST_FORBIDDEN_REFLECTION",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden reflection call '{canonical}()'",
                )
            )
        elif canonical == "builtins.getattr":
            attr_node = (
                node.args[1]
                if len(node.args) >= 2
                else next((kw.value for kw in node.keywords if kw.arg == "name"), None)
            )
            attr_name = _const_str(attr_node)
            if attr_name is None:
                errors.append(
                    Finding(
                        "AST_DYNAMIC_GETATTR",
                        "ast_security",
                        display_path,
                        node.lineno,
                        "dynamic getattr() attribute name is forbidden",
                    )
                )
            elif attr_name in (
                DYNAMIC_EXEC_BUILTINS
                | OS_SPAWN_ATTRS
                | SUBPROCESS_CALL_ATTRS
                | PTY_ATTRS
                | ASYNCIO_SUBPROCESS_ATTRS
                | REFLECTION_BUILTINS
                | REFLECTION_ATTRS
                | {"import_module"}
            ):
                errors.append(
                    Finding(
                        "AST_GETATTR_FORBIDDEN_TARGET",
                        "ast_security",
                        display_path,
                        node.lineno,
                        f"getattr() targets forbidden attribute '{attr_name}'",
                    )
                )
        elif canonical.startswith("os."):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_OS_CALL",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden OS process/shell call '{canonical}()'",
                )
            )
        elif canonical.startswith("pty."):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_PTY_CALL",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden pty call '{canonical}()'",
                )
            )
        elif canonical.startswith("asyncio."):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_SUBPROCESS_CALL",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden asyncio subprocess call '{canonical}()'",
                )
            )
        elif canonical.startswith("code."):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_EXEC",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden interactive code call '{canonical}()'",
                )
            )
        elif canonical.startswith("runpy."):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_EXEC",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden dynamic runner call '{canonical}()'",
                )
            )
        elif canonical.startswith("operator."):
            errors.append(
                Finding(
                    "AST_FORBIDDEN_REFLECTION",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden reflection dispatcher '{canonical}()'",
                )
            )
        elif canonical.startswith("subprocess."):
            sub_fn = canonical.split(".", 1)[1]
            if sub_fn in {"getoutput", "getstatusoutput"}:
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_SUBPROCESS_CALL",
                        "ast_security",
                        display_path,
                        node.lineno,
                        f"forbidden shell subprocess call '{canonical}()'",
                    )
                )
            elif not allow_safe_subprocess:
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_SUBPROCESS_CALL",
                        "ast_security",
                        display_path,
                        node.lineno,
                        f"forbidden subprocess call '{canonical}()'",
                    )
                )
            else:
                violation = _subprocess_shell_violation(node)
                if violation is not None:
                    errors.append(
                        Finding(
                            "AST_UNSAFE_SUBPROCESS_SHELL",
                            "ast_security",
                            display_path,
                            node.lineno,
                            f"unsafe subprocess call '{canonical}(..., {violation})'",
                        )
                    )
        elif canonical in {"pickle.load", "pickle.loads", "marshal.load", "marshal.loads"}:
            errors.append(
                Finding(
                    "AST_FORBIDDEN_DESERIALIZE",
                    "ast_security",
                    display_path,
                    node.lineno,
                    f"forbidden unsafe deserialization call '{canonical}()'",
                )
            )
        elif canonical == "shutil.rmtree":
            target_node = (
                node.args[0]
                if node.args
                else next((kw.value for kw in node.keywords if kw.arg == "path"), None)
            )
            unsafe = _is_unsafe_rmtree_target(target_node)
            if unsafe is not None:
                errors.append(
                    Finding(
                        "AST_UNSAFE_RMTREE",
                        "ast_security",
                        display_path,
                        node.lineno,
                        f"shutil.rmtree() targets unsafe or non-confined path {unsafe!r}",
                    )
                )
        elif canonical == "functools.partial" and node.args:
            first = node.args[0]
            target_label = _banned_value_target(first, module_aliases, direct_aliases)
            if target_label is None and isinstance(first, ast.Name) and first.id == "getattr":
                target_label = "builtins.getattr"
            if target_label is not None:
                errors.append(
                    Finding(
                        "AST_FORBIDDEN_PARTIAL",
                        "ast_security",
                        display_path,
                        node.lineno,
                        f"functools.partial() wraps forbidden callable '{target_label}'",
                    )
                )

    # Reject non-call first-class value references to banned callables.
    for node in ast.walk(tree):
        if id(node) in call_func_nodes:
            continue
        target = _banned_value_target(node, module_aliases, direct_aliases)
        if target is not None:
            errors.append(
                Finding(
                    "AST_FORBIDDEN_VALUE_REF",
                    "ast_security",
                    display_path,
                    getattr(node, "lineno", None),
                    f"forbidden reference to '{target}' as a first-class value",
                )
            )

    return errors, allowlisted


def _resolve_attr_target(
    owner: str, attr: str, module_aliases: dict[str, set[str]]
) -> str | None:
    if owner in module_aliases["os"] and attr in OS_SPAWN_ATTRS:
        return f"os.{attr}"
    if owner in module_aliases["subprocess"] and attr in SUBPROCESS_CALL_ATTRS:
        return f"subprocess.{attr}"
    if owner in module_aliases["pty"] and attr in PTY_ATTRS:
        return f"pty.{attr}"
    if owner in module_aliases["asyncio"] and attr in ASYNCIO_SUBPROCESS_ATTRS:
        return f"asyncio.{attr}"
    if owner in module_aliases["code"] and attr in CODE_ATTRS:
        return f"code.{attr}"
    if owner in module_aliases["importlib"] and attr in {"import_module", "__import__"}:
        return f"importlib.{attr}"
    if owner in module_aliases["builtins"] and attr in (
        DYNAMIC_EXEC_BUILTINS | REFLECTION_BUILTINS
    ):
        return attr
    if owner in module_aliases["operator"] and attr in OPERATOR_DISPATCH_ATTRS:
        return f"operator.{attr}"
    if owner in module_aliases["runpy"] and attr in RUNPY_ATTRS:
        return f"runpy.{attr}"
    if owner in module_aliases["shutil"] and attr == "rmtree":
        return "shutil.rmtree"
    if owner in module_aliases["functools"] and attr == "partial":
        return "functools.partial"
    if owner in module_aliases["pickle"] and attr in {"load", "loads"}:
        return f"pickle.{attr}"
    if owner in module_aliases["marshal"] and attr in {"load", "loads"}:
        return f"marshal.{attr}"
    return None


# ---------------------------------------------------------------------------
# Skill Discovery, Size/Binary Checks, Manifest & Catalog Validation
# ---------------------------------------------------------------------------

def discover_skill_dirs(
    repo_root: Path,
    explicit_roots: list[Path] | None = None,
    errors: list[Finding] | None = None,
) -> list[Path]:
    """Discover all directories containing `SKILL.md`, rejecting symlinks fail-closed."""
    if explicit_roots:
        roots = explicit_roots
    else:
        roots = [
            repo_root / "skills",
            repo_root / "ui" / "public" / "skills",
            repo_root / "runtime" / "plugins",
            repo_root / "crates" / "insar-agent" / "skills",
        ]
    found: list[Path] = []
    seen: set[Path] = set()
    reported_symlinks: set[str] = set()

    def _flag_symlink(path: Path, message: str) -> None:
        if errors is None:
            return
        rel = _rel_display(path, repo_root)
        if rel not in reported_symlinks:
            reported_symlinks.add(rel)
            errors.append(Finding("SYMLINK_FORBIDDEN", "layout", rel, None, message))

    for root in roots:
        if root.is_symlink():
            _flag_symlink(root, "symbolic link root directory is forbidden")
            continue
        if not root.is_dir():
            continue
        for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
            root_path = Path(dirpath)
            kept_dirs: list[str] = []
            for dname in sorted(dirnames):
                cand = root_path / dname
                if cand.is_symlink():
                    _flag_symlink(cand, "symbolic link directory is forbidden")
                    continue
                if dname in IGNORED_DIR_NAMES:
                    continue
                kept_dirs.append(dname)
            dirnames[:] = kept_dirs
            if "SKILL.md" in filenames:
                skill_md = root_path / "SKILL.md"
                if skill_md.is_symlink():
                    _flag_symlink(skill_md, "SKILL.md must not be a symbolic link")
                    continue
                resolved = root_path.resolve()
                if resolved not in seen:
                    seen.add(resolved)
                    found.append(root_path)
    found.sort(key=lambda p: _rel_display(p, repo_root))
    return found


def _validate_manifest_file(
    manifest_path: Path, rel_manifest: str, errors: list[Finding]
) -> dict[str, Any] | None:
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        errors.append(
            Finding(
                "MANIFEST_INVALID_JSON",
                "manifest",
                rel_manifest,
                None,
                f"invalid JSON manifest: {exc}",
            )
        )
        return None
    if not isinstance(data, dict):
        errors.append(
            Finding(
                "MANIFEST_INVALID_TYPE",
                "manifest",
                rel_manifest,
                None,
                "JSON manifest root must be an object",
            )
        )
        return None
    if "allow_network" in data and not isinstance(data["allow_network"], bool):
        errors.append(
            Finding(
                "MANIFEST_INVALID_FLAG",
                "manifest",
                rel_manifest,
                None,
                "'allow_network' must be a boolean",
            )
        )
    return data


def _load_allowed_tool_ids(catalog_path: Path) -> set[str] | None:
    if not catalog_path.is_file():
        return None
    try:
        data = json.loads(catalog_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    allowed: set[str] = set()
    for section in ("tools", "runtime_tools"):
        items = data.get(section)
        if isinstance(items, list):
            for item in items:
                if isinstance(item, dict) and isinstance(item.get("tool_id"), str):
                    allowed.add(item["tool_id"])
    primitives = data.get("orthogonal_primitives")
    if isinstance(primitives, dict):
        allowed.update(k for k in primitives.keys() if isinstance(k, str))
    return allowed


def _validate_tool_catalog_boundaries(
    catalog_path: Path,
    repo_root: Path,
    errors: list[Finding],
    *,
    strict: bool = False,
) -> None:
    if not catalog_path.is_file():
        if strict:
            errors.append(
                Finding(
                    "CATALOG_MISSING",
                    "boundary",
                    _rel_display(catalog_path, repo_root),
                    None,
                    "required tool catalog is missing in --strict mode",
                )
            )
        return
    rel = _rel_display(catalog_path, repo_root)
    try:
        data = json.loads(catalog_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        errors.append(
            Finding("CATALOG_INVALID_JSON", "boundary", rel, None, f"cannot parse catalog: {exc}")
        )
        return
    tools = data.get("tools")
    runtime_tools = data.get("runtime_tools")
    if not isinstance(tools, list) or not isinstance(runtime_tools, list):
        errors.append(
            Finding("CATALOG_SCHEMA_INVALID", "boundary", rel, None, "tools/runtime_tools must be lists")
        )
        return
    tool_ids = {t.get("tool_id") for t in tools if isinstance(t, dict) and isinstance(t.get("tool_id"), str)}
    runtime_ids = {
        t.get("tool_id") for t in runtime_tools if isinstance(t, dict) and isinstance(t.get("tool_id"), str)
    }
    valid_targets = tool_ids | runtime_ids | RESERVED_REDIRECT_TARGETS

    def _check_entry(entry_id: str, boundaries: Any) -> None:
        if not isinstance(boundaries, dict):
            errors.append(
                Finding(
                    "CATALOG_MISSING_BOUNDARIES",
                    "boundary",
                    rel,
                    None,
                    f"{entry_id}: missing capability_boundaries object",
                )
            )
            return
        mode = boundaries.get("execution_mode")
        if mode not in ALLOWED_EXECUTION_MODES:
            errors.append(
                Finding(
                    "CATALOG_INVALID_EXEC_MODE",
                    "boundary",
                    rel,
                    None,
                    f"{entry_id}: invalid execution_mode {mode!r}",
                )
            )
        creds = boundaries.get("requires_credentials", [])
        if not isinstance(creds, list) or any(
            not isinstance(c, str) or not SNAKE_CASE_RE.match(c) for c in creds
        ):
            errors.append(
                Finding(
                    "CATALOG_INVALID_CREDENTIALS",
                    "boundary",
                    rel,
                    None,
                    f"{entry_id}: requires_credentials must be lowercase snake_case keys",
                )
            )
        not_supported = boundaries.get("not_supported")
        if not isinstance(not_supported, list) or not not_supported:
            errors.append(
                Finding(
                    "CATALOG_EMPTY_NOT_SUPPORTED",
                    "boundary",
                    rel,
                    None,
                    f"{entry_id}: capability_boundaries.not_supported must be non-empty",
                )
            )
            return
        seen_codes: set[str] = set()
        for item in not_supported:
            if not isinstance(item, dict):
                errors.append(
                    Finding(
                        "CATALOG_INVALID_SCENARIO",
                        "boundary",
                        rel,
                        None,
                        f"{entry_id}: not_supported item must be an object",
                    )
                )
                continue
            scenario = item.get("scenario")
            redirect_to = item.get("redirect_to")
            if not isinstance(scenario, str) or not scenario.strip():
                errors.append(
                    Finding(
                        "CATALOG_EMPTY_SCENARIO",
                        "boundary",
                        rel,
                        None,
                        f"{entry_id}: not_supported.scenario must be non-empty",
                    )
                )
            if not isinstance(redirect_to, str) or not redirect_to.strip():
                errors.append(
                    Finding(
                        "CATALOG_EMPTY_REDIRECT",
                        "boundary",
                        rel,
                        None,
                        f"{entry_id}: not_supported.redirect_to must be non-empty",
                    )
                )
            elif redirect_to == entry_id:
                errors.append(
                    Finding(
                        "CATALOG_SELF_REDIRECT",
                        "boundary",
                        rel,
                        None,
                        f"{entry_id}: not_supported.redirect_to must not self-redirect",
                    )
                )
            elif redirect_to not in valid_targets:
                errors.append(
                    Finding(
                        "CATALOG_UNKNOWN_REDIRECT",
                        "boundary",
                        rel,
                        None,
                        f"{entry_id}: unknown redirect_to {redirect_to!r}",
                    )
                )
            code = item.get("code")
            if code is not None:
                if not isinstance(code, str) or not UPPER_CODE_RE.match(code):
                    errors.append(
                        Finding(
                            "CATALOG_INVALID_CODE",
                            "boundary",
                            rel,
                            None,
                            f"{entry_id}: invalid boundary code {code!r}",
                        )
                    )
                elif code in seen_codes:
                    errors.append(
                        Finding(
                            "CATALOG_DUPLICATE_CODE",
                            "boundary",
                            rel,
                            None,
                            f"{entry_id}: duplicate boundary code {code!r}",
                        )
                    )
                else:
                    seen_codes.add(code)

    for tool in tools:
        if isinstance(tool, dict):
            _check_entry(str(tool.get("tool_id")), tool.get("capability_boundaries"))
    for tool in runtime_tools:
        if isinstance(tool, dict):
            _check_entry(str(tool.get("tool_id")), tool.get("capability_boundaries"))
    if "remote_mcp_default_boundaries" in data:
        _check_entry("remote_mcp_default_boundaries", data["remote_mcp_default_boundaries"])


def _check_file_entry(
    cand: Path,
    repo_root: Path,
    *,
    allow_network: bool,
    errors: list[Finding],
    allowlisted: list[Finding],
    checked_scripts: set[Path],
) -> int:
    """Validate one regular file for size, binary/shell extension, and Python AST."""
    rel_file = _rel_display(cand, repo_root)
    suffix = cand.suffix.lower()
    if cand.name in IGNORED_FILE_NAMES or suffix in IGNORED_FILE_SUFFIXES:
        return 0
    try:
        size = cand.stat().st_size
    except OSError as exc:
        errors.append(
            Finding("FILE_STAT_ERROR", "size", rel_file, None, f"cannot stat file: {exc}")
        )
        return 0
    if size > MAX_SKILL_FILE_BYTES:
        errors.append(
            Finding(
                "SIZE_FILE_TOO_LARGE",
                "size",
                rel_file,
                None,
                f"file size {size} bytes exceeds limit {MAX_SKILL_FILE_BYTES}",
            )
        )
    if suffix in HOST_SCRIPT_FORBIDDEN_SUFFIXES:
        errors.append(
            Finding(
                "HOST_SCRIPT_FORBIDDEN",
                "size",
                rel_file,
                None,
                f"forbidden host shell/script file extension '{suffix}'",
            )
        )
    elif suffix in BINARY_FORBIDDEN_SUFFIXES:
        errors.append(
            Finding(
                "BINARY_FORBIDDEN_EXT",
                "size",
                rel_file,
                None,
                f"forbidden binary/archive file extension '{suffix}'",
            )
        )
    elif suffix not in ALLOWED_BINARY_ASSET_SUFFIXES:
        try:
            sample = cand.read_bytes()[:8192]
        except OSError:
            sample = b""
        if b"\x00" in sample:
            errors.append(
                Finding(
                    "BINARY_UNEXPECTED",
                    "size",
                    rel_file,
                    None,
                    "unexpected binary content (NUL bytes) in non-asset file",
                )
            )
    is_python = suffix in PYTHON_SUFFIXES or (suffix == "" and _has_python_shebang(cand))
    if is_python:
        resolved = cand.resolve()
        if resolved not in checked_scripts:
            checked_scripts.add(resolved)
            exemptions = LEGACY_BUNDLE_CAPABILITY_ALLOWLIST.get(rel_file, frozenset())
            ast_errors, ast_allow = validate_python_script_ast(
                cand,
                rel_file,
                allow_network=allow_network,
                legacy_exemptions=exemptions,
                anchor_root=repo_root,
            )
            errors.extend(ast_errors)
            allowlisted.extend(ast_allow)
    return size


def validate_skill_dir(
    skill_dir: Path,
    repo_root: Path,
    seen_names: dict[str, str],
    errors: list[Finding],
    warnings: list[Finding],
    allowlisted: list[Finding],
    checked_scripts: set[Path],
    *,
    allowed_tool_ids: set[str] | None = None,
) -> None:
    rel_dir = _rel_display(skill_dir, repo_root)
    skill_md = skill_dir / "SKILL.md"
    rel_skill_md = _rel_display(skill_md, repo_root)

    if skill_dir.is_symlink() or skill_md.is_symlink():
        errors.append(
            Finding(
                "SYMLINK_FORBIDDEN",
                "layout",
                rel_skill_md,
                None,
                "skill directory and SKILL.md must not be symbolic links",
            )
        )
        return

    try:
        raw_bytes = skill_md.read_bytes()
        text = raw_bytes.decode("utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        errors.append(
            Finding(
                "SKILL_MD_UNREADABLE",
                "frontmatter",
                rel_skill_md,
                None,
                f"unable to read SKILL.md as UTF-8: {exc}",
            )
        )
        return

    lines = text.splitlines()
    if len(lines) > MAX_SKILL_MD_LINES:
        errors.append(
            Finding(
                "SIZE_SKILL_MD_LINES",
                "size",
                rel_skill_md,
                None,
                f"SKILL.md has {len(lines)} lines (limit {MAX_SKILL_MD_LINES})",
            )
        )
    if len(raw_bytes) > MAX_SKILL_MD_BYTES:
        errors.append(
            Finding(
                "SIZE_SKILL_MD_BYTES",
                "size",
                rel_skill_md,
                None,
                f"SKILL.md is {len(raw_bytes)} bytes (limit {MAX_SKILL_MD_BYTES})",
            )
        )
    elif len(raw_bytes) > WARN_SKILL_MD_BYTES:
        warnings.append(
            Finding(
                "SIZE_SKILL_MD_LARGE",
                "size",
                rel_skill_md,
                None,
                f"SKILL.md is {len(raw_bytes)} bytes (consider moving detail into references/)",
            )
        )
    for line_no, line in enumerate(lines, start=1):
        if DATA_URI_BLOB_RE.search(line):
            errors.append(
                Finding(
                    "SIZE_INLINE_BLOB",
                    "size",
                    rel_skill_md,
                    line_no,
                    "inline base64 data URI blob is forbidden inside SKILL.md",
                )
            )
        elif len(line) > MAX_INLINE_LINE_CHARS:
            errors.append(
                Finding(
                    "SIZE_INLINE_LINE",
                    "size",
                    rel_skill_md,
                    line_no,
                    f"oversized single line ({len(line)} chars > {MAX_INLINE_LINE_CHARS})",
                )
            )

    fm, body, body_start_line, fm_errors = parse_yaml_frontmatter(text)
    for msg in fm_errors:
        errors.append(Finding("FRONTMATTER_PARSE", "frontmatter", rel_skill_md, None, msg))

    if fm is not None:
        name = fm.get("name")
        if not isinstance(name, str) or not name.strip():
            errors.append(
                Finding(
                    "FRONTMATTER_NAME_MISSING",
                    "frontmatter",
                    rel_skill_md,
                    None,
                    "frontmatter 'name' is required and must be a non-empty string",
                )
            )
        else:
            if not (MIN_NAME_LEN <= len(name) <= MAX_NAME_LEN):
                errors.append(
                    Finding(
                        "FRONTMATTER_NAME_LENGTH",
                        "frontmatter",
                        rel_skill_md,
                        None,
                        f"frontmatter 'name' length {len(name)} out of bounds ({MIN_NAME_LEN}..{MAX_NAME_LEN})",
                    )
                )
            if not SKILL_SLUG_RE.match(name):
                errors.append(
                    Finding(
                        "FRONTMATTER_NAME_FORMAT",
                        "frontmatter",
                        rel_skill_md,
                        None,
                        f"frontmatter 'name' ({name!r}) must be kebab-case",
                    )
                )
            if name != skill_dir.name:
                errors.append(
                    Finding(
                        "FRONTMATTER_NAME_MISMATCH",
                        "frontmatter",
                        rel_skill_md,
                        None,
                        f"frontmatter 'name' ({name!r}) must match folder name ({skill_dir.name!r})",
                    )
                )
            prev = seen_names.get(name)
            if prev is not None:
                errors.append(
                    Finding(
                        "FRONTMATTER_DUPLICATE_NAME",
                        "frontmatter",
                        rel_skill_md,
                        None,
                        f"duplicate skill name {name!r} (already declared in {prev})",
                    )
                )
            else:
                seen_names[name] = rel_skill_md

        desc = fm.get("description")
        if not isinstance(desc, str) or not desc.strip():
            errors.append(
                Finding(
                    "FRONTMATTER_DESC_MISSING",
                    "frontmatter",
                    rel_skill_md,
                    None,
                    "frontmatter 'description' is required and must be a non-empty string",
                )
            )
        else:
            desc_len = len(desc.strip())
            if desc_len < MIN_DESCRIPTION_LEN:
                errors.append(
                    Finding(
                        "FRONTMATTER_DESC_TOO_SHORT",
                        "frontmatter",
                        rel_skill_md,
                        None,
                        f"frontmatter 'description' length {desc_len} is below minimum {MIN_DESCRIPTION_LEN}",
                    )
                )
            elif desc_len > MAX_DESCRIPTION_LEN:
                errors.append(
                    Finding(
                        "FRONTMATTER_DESC_TOO_LONG",
                        "frontmatter",
                        rel_skill_md,
                        None,
                        f"frontmatter 'description' length {desc_len} exceeds maximum {MAX_DESCRIPTION_LEN}",
                    )
                )

        if "compatibility" in fm:
            compat = fm["compatibility"]
            if not isinstance(compat, str) or len(compat) > MAX_COMPATIBILITY_LEN:
                errors.append(
                    Finding(
                        "FRONTMATTER_COMPATIBILITY_INVALID",
                        "frontmatter",
                        rel_skill_md,
                        None,
                        f"frontmatter 'compatibility' must be a string <= {MAX_COMPATIBILITY_LEN} chars",
                    )
                )

        if "allowed-tools" in fm and allowed_tool_ids is not None:
            raw_tools = fm["allowed-tools"]
            if isinstance(raw_tools, str):
                tool_entries = [raw_tools] if raw_tools.strip() else []
            elif isinstance(raw_tools, list):
                tool_entries = [t for t in raw_tools if isinstance(t, str)]
                if len(tool_entries) != len(raw_tools):
                    errors.append(
                        Finding(
                            "FRONTMATTER_ALLOWED_TOOLS_INVALID",
                            "frontmatter",
                            rel_skill_md,
                            None,
                            "frontmatter 'allowed-tools' entries must be strings",
                        )
                    )
            else:
                errors.append(
                    Finding(
                        "FRONTMATTER_ALLOWED_TOOLS_INVALID",
                        "frontmatter",
                        rel_skill_md,
                        None,
                        "frontmatter 'allowed-tools' must be a string or list of strings",
                    )
                )
                tool_entries = []
            for tool_id in tool_entries:
                if tool_id not in allowed_tool_ids:
                    errors.append(
                        Finding(
                            "FRONTMATTER_UNKNOWN_TOOL",
                            "frontmatter",
                            rel_skill_md,
                            None,
                            f"unknown allowed-tools entry {tool_id!r} not in tool catalog",
                        )
                    )

    # Local JSON manifests: merge NEG_CAP_FIELDS and fail closed on unreviewed allow_network.
    manifest_negcap: dict[str, Any] = {}
    allow_network = False
    for manifest_name in sorted(MANIFEST_FILENAMES):
        cand = skill_dir / manifest_name
        if cand.is_symlink():
            errors.append(
                Finding(
                    "SYMLINK_FORBIDDEN",
                    "layout",
                    _rel_display(cand, repo_root),
                    None,
                    "manifest file must not be a symbolic link",
                )
            )
            continue
        if cand.is_file():
            rel_manifest = _rel_display(cand, repo_root)
            parsed = _validate_manifest_file(cand, rel_manifest, errors)
            if parsed is not None:
                for field in NEG_CAP_FIELDS:
                    if field in parsed:
                        if field not in manifest_negcap:
                            manifest_negcap[field] = parsed[field]
                        elif isinstance(manifest_negcap[field], list) and isinstance(
                            parsed[field], list
                        ):
                            manifest_negcap[field] = (
                                manifest_negcap[field] + parsed[field]
                            )
                        else:
                            manifest_negcap[field] = parsed[field]
                if parsed.get("allow_network") is True:
                    if rel_manifest in REVIEWED_NETWORK_SKILL_MANIFESTS:
                        allow_network = True
                    else:
                        errors.append(
                            Finding(
                                "MANIFEST_UNAPPROVED_NETWORK",
                                "manifest",
                                rel_manifest,
                                None,
                                "skill-local 'allow_network: true' is not in the reviewed repository allowlist",
                            )
                        )

    is_legacy_embedded_insar = rel_dir.startswith("crates/insar-agent/skills/")
    _validate_skill_boundaries(
        body,
        fm,
        manifest_negcap,
        rel_skill_md,
        is_legacy_embedded_insar,
        errors,
        warnings,
    )

    _validate_markdown_references(body, body_start_line, skill_dir, rel_skill_md, errors)

    # Walk skill directory without following symlinks; scan dotfiles/dot-dirs too.
    total_bytes = 0
    for root, dirs, files in os.walk(skill_dir, followlinks=False):
        root_path = Path(root)
        kept_dirs: list[str] = []
        for dname in sorted(dirs):
            cand = root_path / dname
            if cand.is_symlink():
                errors.append(
                    Finding(
                        "SYMLINK_FORBIDDEN",
                        "layout",
                        _rel_display(cand, repo_root),
                        None,
                        "symbolic link directory is forbidden inside skill package",
                    )
                )
                continue
            if dname in IGNORED_DIR_NAMES:
                continue
            kept_dirs.append(dname)
        dirs[:] = kept_dirs
        for fname in sorted(files):
            cand = root_path / fname
            if cand.is_symlink():
                errors.append(
                    Finding(
                        "SYMLINK_FORBIDDEN",
                        "layout",
                        _rel_display(cand, repo_root),
                        None,
                        "symbolic link file is forbidden inside skill package",
                    )
                )
                continue
            total_bytes += _check_file_entry(
                cand,
                repo_root,
                allow_network=allow_network,
                errors=errors,
                allowlisted=allowlisted,
                checked_scripts=checked_scripts,
            )

    if total_bytes > MAX_SKILL_TOTAL_BYTES:
        errors.append(
            Finding(
                "SIZE_TOTAL_TOO_LARGE",
                "size",
                rel_dir,
                None,
                f"skill package total size {total_bytes} bytes exceeds limit {MAX_SKILL_TOTAL_BYTES}",
            )
        )


def validate_repository(
    repo_root: Path,
    *,
    explicit_roots: list[Path] | None = None,
    check_catalog: bool = True,
    strict: bool = False,
    tool_catalog_path: Path = DEFAULT_TOOL_CATALOG,
) -> dict[str, Any]:
    errors: list[Finding] = []
    warnings: list[Finding] = []
    allowlisted: list[Finding] = []
    seen_names: dict[str, str] = {}
    checked_scripts: set[Path] = set()

    allowed_tool_ids = _load_allowed_tool_ids(tool_catalog_path) if check_catalog else None

    skill_dirs = discover_skill_dirs(repo_root, explicit_roots, errors=errors)
    if not skill_dirs:
        errors.append(
            Finding(
                "NO_SKILLS_FOUND",
                "discovery",
                _rel_display(repo_root, repo_root),
                None,
                "no skill directories containing SKILL.md were discovered",
            )
        )

    for skill_dir in skill_dirs:
        validate_skill_dir(
            skill_dir,
            repo_root,
            seen_names,
            errors,
            warnings,
            allowlisted,
            checked_scripts,
            allowed_tool_ids=allowed_tool_ids,
        )

    # Walk ALL files and directories under runtime/plugins/ (not only scripts/*.py).
    if explicit_roots is None:
        plugins_root = repo_root / "runtime" / "plugins"
        if plugins_root.is_symlink():
            errors.append(
                Finding(
                    "SYMLINK_FORBIDDEN",
                    "layout",
                    _rel_display(plugins_root, repo_root),
                    None,
                    "runtime/plugins must not be a symbolic link",
                )
            )
        elif plugins_root.is_dir():
            seen_symlinks = {f.path for f in errors if f.code == "SYMLINK_FORBIDDEN"}
            for dirpath, dirnames, filenames in os.walk(plugins_root, followlinks=False):
                dp = Path(dirpath)
                kept_dirs: list[str] = []
                for dname in sorted(dirnames):
                    cand = dp / dname
                    if cand.is_symlink():
                        rel = _rel_display(cand, repo_root)
                        if rel not in seen_symlinks:
                            seen_symlinks.add(rel)
                            errors.append(
                                Finding(
                                    "SYMLINK_FORBIDDEN",
                                    "layout",
                                    rel,
                                    None,
                                    "symbolic link directory is forbidden under runtime/plugins",
                                )
                            )
                        continue
                    if dname in IGNORED_DIR_NAMES:
                        continue
                    kept_dirs.append(dname)
                dirnames[:] = kept_dirs
                for fname in sorted(filenames):
                    cand = dp / fname
                    rel = _rel_display(cand, repo_root)
                    if cand.is_symlink():
                        if rel not in seen_symlinks:
                            seen_symlinks.add(rel)
                            errors.append(
                                Finding(
                                    "SYMLINK_FORBIDDEN",
                                    "layout",
                                    rel,
                                    None,
                                    "symbolic link file is forbidden under runtime/plugins",
                                )
                            )
                        continue
                    if fname == "plugin.json":
                        _validate_manifest_file(cand, rel, errors)
                    _check_file_entry(
                        cand,
                        repo_root,
                        allow_network=False,
                        errors=errors,
                        allowlisted=allowlisted,
                        checked_scripts=checked_scripts,
                    )

    if check_catalog and explicit_roots is None:
        _validate_tool_catalog_boundaries(
            tool_catalog_path, repo_root, errors, strict=strict
        )

    if strict:
        remaining_warnings: list[Finding] = []
        for warn in warnings:
            if warn.code == "BOUNDARIES_LEGACY_LOCALIZED":
                remaining_warnings.append(warn)
            else:
                errors.append(
                    Finding(
                        f"STRICT_{warn.code}",
                        warn.category,
                        warn.path,
                        warn.line,
                        f"promoted warning in --strict mode: {warn.message}",
                    )
                )
        warnings = remaining_warnings

    sort_key = lambda f: (f.path, f.line or 0, f.code, f.message)
    errors.sort(key=sort_key)
    warnings.sort(key=sort_key)
    allowlisted.sort(key=sort_key)

    return {
        "ok": len(errors) == 0,
        "mode": "repository",
        "skills_checked": len(skill_dirs),
        "scripts_checked": len(checked_scripts),
        "errors": [asdict(f) for f in errors],
        "warnings": [asdict(f) for f in warnings],
        "allowlisted": [asdict(f) for f in allowlisted],
    }


def _emit_report(report: dict[str, Any], as_json: bool) -> int:
    if as_json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    elif report["ok"]:
        mode = report["mode"]
        if mode == "script":
            print(f"Agent Skills AST script guard PASSED ({report['scripts_checked']} script verified).")
        else:
            print(
                f"Agent Skills validation PASSED "
                f"({report['skills_checked']} skills, {report['scripts_checked']} scripts, "
                f"{len(report['warnings'])} warning(s), {len(report['allowlisted'])} allowlisted)."
            )
            for warn in report["warnings"]:
                print(f"  WARN [{warn['code']}] {warn['path']}: {warn['message']}")
    else:
        print(
            f"Agent Skills validation FAILED ({len(report['errors'])} error(s)):",
            file=sys.stdout,
        )
        for err in report["errors"]:
            loc = f"{err['path']}:{err['line']}" if err["line"] is not None else err["path"]
            print(f"  ERROR [{err['code']}] {loc}: {err['message']}")
    return 0 if report["ok"] else 1


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Deterministic Agent Skills CI validator and static Python AST security guard."
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=REPO_ROOT,
        help="Repository root to scan (default: repo containing this script).",
    )
    parser.add_argument(
        "--skills-root",
        type=Path,
        action="append",
        dest="skills_roots",
        default=None,
        help="Explicit skill root directory to scan (repeatable).",
    )
    parser.add_argument(
        "--check-script",
        type=Path,
        default=None,
        help="Standalone AST security check for a single Python script (default-deny).",
    )
    parser.add_argument(
        "--allow-network",
        action="store_true",
        help="Opt-in flag allowing network imports in standalone --check-script mode.",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Enable strict CI validation mode (fail closed on all contract, boundary, size, and AST errors).",
    )
    parser.add_argument(
        "--skip-catalog",
        action="store_true",
        help="Skip agent-tool-catalog.v1.json boundary validation.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        dest="as_json",
        help="Emit machine-readable JSON report.",
    )
    args = parser.parse_args(argv)

    if args.check_script is not None:
        script_path = args.check_script
        errors, allowlisted = validate_python_script_ast(
            script_path,
            script_path.as_posix(),
            allow_network=args.allow_network,
            anchor_root=args.repo_root if script_path.is_absolute() else None,
        )
        sort_key = lambda f: (f.path, f.line or 0, f.code, f.message)
        errors.sort(key=sort_key)
        allowlisted.sort(key=sort_key)
        report = {
            "ok": len(errors) == 0,
            "mode": "script",
            "skills_checked": 0,
            "scripts_checked": 1,
            "errors": [asdict(f) for f in errors],
            "warnings": [],
            "allowlisted": [asdict(f) for f in allowlisted],
        }
        return _emit_report(report, args.as_json)

    report = validate_repository(
        args.repo_root,
        explicit_roots=args.skills_roots,
        check_catalog=not args.skip_catalog,
        strict=args.strict,
    )
    return _emit_report(report, args.as_json)


if __name__ == "__main__":
    raise SystemExit(main())
