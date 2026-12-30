#!/usr/bin/env python3
"""Deterministic CI validator for bundled Agent Skills and AST script guard.

Stdlib-only Python 3 script (zero third-party packages, zero network calls).
Validates:
1. Open Agent Skills frontmatter keys (`name`, `description <= 1024`, `license`,
   `compatibility <= 500`, `allowed-tools`, nested `metadata`), supporting
   single-line, quoted, inline lists, and multi-line YAML block scalars
   (`|`, `>`, `|-`, `>-`); rejects duplicate keys.
2. `SKILL.md` progressive disclosure line budget (<= 500 lines), an explicit
   directory layout whitelist (`SKILL.md`, `LICENSE*`, `NOTICE`, `references/`,
   `scripts/`, `assets/`, `agents/`, `eval-viewer/`), and zero symlinks.
3. Localized card metadata across `zh-CN` / `en` / `ja` with zero CJK leaks in
   English fields (`ui/public/skills/manifest.json` + `ui/src/lib/pluginsLocale.ts`),
   fail-closed baseline skill count, and exact two-way disk/manifest id equality.
4. Static `ast.parse` security & portability guard for bundled Python scripts:
   - Rejects `eval`, `exec`, `compile`, `__import__`, `os.system`, `os.popen`,
     `os.exec*` / `os.spawn*`, `pty.spawn`, `subprocess.getoutput` /
     `getstatusoutput`, and any `subprocess.*(..., shell=<non-literal False>)`
   - Rejects dynamic dispatch indirection (`getattr` onto banned callables,
     banned callables used as first-class values, non-constant `import_module`)
   - Rejects `ctypes` / `pickle` / `marshal` / `shelve` imports
   - Rejects stdlib module name shadowing (`sys.stdlib_module_names`)
   - Rejects personal/machine absolute paths
   - Rejects unsafe Windows CP1252 console encoding pitfalls in `print` / stdout writes
   - Verifies matching unit test files exist for scripted skills
"""

from __future__ import annotations

import argparse
import ast
import json
import os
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
PYTHON_SHEBANG_RE = re.compile(r"^#!.*\bpython[0-9.]*\b")

# Fail-closed baseline: the repository ships 35 bundled skills. A sparse checkout,
# path refactor or accidental deletion must never turn the gate green with fewer.
MIN_BUILTIN_SKILL_COUNT = 35

PYTHON_SCRIPT_SUFFIXES = frozenset({".py", ".pyw"})
IGNORED_SKILL_DIR_NAMES = frozenset({"__pycache__"})
IGNORED_SKILL_FILE_SUFFIXES = frozenset({".pyc", ".pyo"})

# Explicit layout whitelist for bundled skill directories.
ALLOWED_ROOT_FILES = frozenset(
    {
        "SKILL.md",
        "LICENSE",
        "LICENSE.txt",
        "LICENSE.md",
        "NOTICE",
        "plugin.json",
        "skill.json",
    }
)
ALLOWED_SUBDIR_EXTENSIONS: dict[str, frozenset[str]] = {
    "references": frozenset({".md", ".txt", ".mplstyle"}),
    "scripts": frozenset({".py", ".pyw"}),
    "assets": frozenset(
        {".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg", ".pdf", ".json", ".html"}
    ),
    "agents": frozenset({".md", ".yaml", ".yml", ".json"}),
    "eval-viewer": frozenset({".html", ".py", ".md", ".css", ".js", ".json", ".svg"}),
}
HOST_SCRIPT_SUFFIXES = frozenset(
    {
        ".sh",
        ".bash",
        ".zsh",
        ".fish",
        ".ps1",
        ".psm1",
        ".bat",
        ".cmd",
        ".vbs",
        ".exe",
        ".dll",
        ".so",
        ".dylib",
        ".jar",
        ".msi",
    }
)

SUBPROCESS_SHELL_FNS = frozenset({"run", "Popen", "call", "check_call", "check_output"})
SUBPROCESS_SHELL_ALWAYS_FNS = frozenset({"getoutput", "getstatusoutput"})
BANNED_BUILTIN_CALLABLES = frozenset({"eval", "exec", "compile", "__import__"})
BANNED_OS_ATTRS = frozenset(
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
BANNED_PTY_ATTRS = frozenset({"spawn", "fork", "openpty"})
BANNED_MODULES = frozenset({"ctypes", "pickle", "_pickle", "cPickle", "marshal", "shelve"})
# Execution / reflection modules that must never be loaded dynamically through
# importlib.import_module(): a runtime-resolved alias would bypass every
# static attribute check (for example import_module("os").system(...)).
DANGEROUS_DYNAMIC_IMPORT_MODULES = frozenset(
    {"os", "subprocess", "pty", "builtins", "importlib", "operator", "functools", "sys"}
)
REFLECTION_BUILTINS = frozenset({"globals", "locals", "vars"})
BANNED_REFLECTION_ATTRS = frozenset({"__builtins__", "__dict__", "__globals__"})
BANNED_OPERATOR_ATTRS = frozenset({"attrgetter", "methodcaller"})
# Attribute names that are unsafe when they appear on a receiver that is not a
# bare module alias (chained calls, subscripts, call results).
CHAINED_BANNED_ATTRS = (
    BANNED_OS_ATTRS
    | SUBPROCESS_SHELL_ALWAYS_FNS
    | SUBPROCESS_SHELL_FNS
    | BANNED_PTY_ATTRS
    | BANNED_BUILTIN_CALLABLES
    | BANNED_OPERATOR_ATTRS
    | REFLECTION_BUILTINS
    | frozenset({"import_module", "__import__"})
)
BANNED_ATTR_NAMES = (
    BANNED_BUILTIN_CALLABLES
    | BANNED_OS_ATTRS
    | SUBPROCESS_SHELL_ALWAYS_FNS
    | SUBPROCESS_SHELL_FNS
    | REFLECTION_BUILTINS
    | BANNED_REFLECTION_ATTRS
    | BANNED_OPERATOR_ATTRS
    | frozenset({"import_module"})
)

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
    if not lines or lines[0].rstrip() != "---":
        return None, ["SKILL.md must begin with a YAML frontmatter '---' delimiter"]

    # The closing delimiter must start at column 0: a `---` line indented inside a
    # YAML block scalar is content, not the frontmatter terminator.
    end_idx: int | None = None
    for idx in range(1, len(lines)):
        if lines[idx].rstrip() == "---":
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

        if key in data:
            errors.append(f"Duplicate frontmatter key '{key}' at line {i + 2}")

        if val.startswith("[") and val.endswith("]"):
            inner = val[1:-1].strip()
            if not inner:
                data[key] = []
            else:
                items: list[str] = []
                for part in inner.split(","):
                    item = _strip_yaml_quotes(part)
                    if item:
                        items.append(item)
                data[key] = items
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


def _has_utf8_console_guard(tree: ast.AST) -> bool:
    """AST-level detection of an explicit UTF-8 console reconfiguration.

    Comment or docstring mentions of `PYTHONUTF8` must not satisfy the guard, so
    only an actual `reconfigure()` / `TextIOWrapper()` call or a `PYTHONUTF8`
    environment key counts.
    """
    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            fn = node.func
            if isinstance(fn, ast.Attribute) and fn.attr in {"reconfigure", "TextIOWrapper"}:
                return True
            if isinstance(fn, ast.Name) and fn.id == "TextIOWrapper":
                return True
            if isinstance(fn, ast.Attribute) and fn.attr == "setdefault":
                if any(
                    isinstance(arg, ast.Constant) and arg.value == "PYTHONUTF8"
                    for arg in node.args
                ):
                    return True
        elif isinstance(node, ast.Subscript):
            if isinstance(node.slice, ast.Constant) and node.slice.value == "PYTHONUTF8":
                return True
        elif isinstance(node, ast.Dict):
            for key in node.keys:
                if isinstance(key, ast.Constant) and key.value == "PYTHONUTF8":
                    return True
    return False


def _node_contains_non_ascii_literal(node: ast.AST) -> bool:
    for sub in ast.walk(node):
        if isinstance(sub, ast.Constant) and isinstance(sub.value, str):
            if any(ord(ch) > 127 for ch in sub.value):
                return True
    return False


def _constant_str(node: ast.AST | None) -> str | None:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    return None


def _subprocess_shell_violation(node: ast.Call) -> str | None:
    """Return a violation label when a subprocess call may run through a shell.

    Only a literal `shell=False` (or omitting `shell` entirely) is accepted; any
    other value, and `**kwargs` unpacking (which may carry `shell`), rejects.
    """
    for kw in node.keywords:
        if kw.arg is None:
            return "**kwargs"
        if kw.arg != "shell":
            continue
        value = kw.value
        if isinstance(value, ast.Constant) and value.value is False:
            continue
        if isinstance(value, ast.Constant) and value.value is True:
            return "shell=True"
        return "shell=<dynamic>"
    return None


def _subprocess_extra_errors(node: ast.Call, call_label: str) -> list[str]:
    """Reject positional or unpacked subprocess arguments that could carry `shell`.

    `subprocess.Popen` accepts many positional parameters (its `shell` flag is the
    ninth), so only the first positional argument (`args`) is allowed; every other
    parameter must be keyword-only, and `*args` unpacking is never accepted.
    """
    if any(isinstance(arg, ast.Starred) for arg in node.args):
        return [
            f"unsafe subprocess call '{call_label}(..., *args)' may forward shell positionally"
        ]
    if len(node.args) > 1:
        return [
            f"unsafe subprocess call '{call_label}(...)' passes positional arguments beyond args; "
            "pass every other subprocess parameter by keyword"
        ]
    return []


def _import_module_errors(node: ast.Call, call_label: str) -> list[str]:
    """Validate importlib.import_module(): constant name, no banned module, no package escape."""
    module_name = _constant_str(node.args[0] if node.args else None)
    if module_name is None:
        module_name = _constant_str(
            next((kw.value for kw in node.keywords if kw.arg == "name"), None)
        )
    if module_name is None:
        return [f"dynamic import call '{call_label}()' requires a constant module name"]
    if module_name.startswith("..") or (
        module_name.startswith(".") and not module_name.lstrip(".")
    ):
        return [
            f"import call '{call_label}()' relative import escapes the package: {module_name!r}"
        ]
    top = module_name.lstrip(".").split(".")[0]
    if top in BANNED_MODULES:
        return [
            f"import call '{call_label}()' targets banned module '{top}' ({module_name!r})"
        ]
    if top in DANGEROUS_DYNAMIC_IMPORT_MODULES:
        return [
            f"import call '{call_label}()' dynamically loads managed module '{top}' ({module_name!r})"
        ]
    return []


BUILTIN_CALLABLE_ERROR = {
    "eval": "forbidden dynamic execution call",
    "exec": "forbidden dynamic execution call",
    "compile": "forbidden dynamic compilation call",
    "__import__": "forbidden dynamic import call",
}


def validate_python_script_ast(script_path: Path, display_name: str) -> list[str]:
    """Static AST security and portability guard for a single Python script."""
    errors: list[str] = []
    stdlib_names = getattr(sys, "stdlib_module_names", frozenset())

    stem = script_path.stem
    lowered_stem = stem.lower()
    if (
        lowered_stem != "__init__"
        and not lowered_stem.startswith("test_")
        and lowered_stem in stdlib_names
    ):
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
    pty_aliases: set[str] = {"pty"}
    importlib_aliases: set[str] = {"importlib"}
    builtins_aliases: set[str] = {"builtins"}
    operator_aliases: set[str] = {"operator"}
    functools_aliases: set[str] = {"functools"}
    sys_aliases: set[str] = {"sys"}
    direct_banned_builtins: dict[str, str] = {}
    direct_forbidden_os: set[str] = set()
    direct_subprocess_fns: set[str] = set()
    direct_subprocess_always: set[str] = set()
    direct_forbidden_pty: set[str] = set()
    direct_import_module: set[str] = set()
    direct_operator_dispatchers: set[str] = set()
    direct_partial_fns: set[str] = set()

    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                top = alias.name.split(".")[0]
                if top in BANNED_MODULES:
                    errors.append(
                        f"{display_name}:{node.lineno}: forbidden module import '{alias.name}'"
                    )
                    continue
                bound = alias.asname or top
                if top == "os":
                    os_aliases.add(bound)
                elif top == "subprocess":
                    subprocess_aliases.add(bound)
                elif top == "pty":
                    pty_aliases.add(bound)
                elif top == "importlib":
                    importlib_aliases.add(bound)
                elif top == "builtins":
                    builtins_aliases.add(bound)
                elif top == "operator":
                    operator_aliases.add(bound)
                elif top == "functools":
                    functools_aliases.add(bound)
                elif top == "sys":
                    sys_aliases.add(bound)
        elif isinstance(node, ast.ImportFrom):
            module = node.module or ""
            top = module.split(".")[0]
            if top in BANNED_MODULES:
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden module import 'from {module} import ...'"
                )
                continue
            for alias in node.names:
                bound = alias.asname or alias.name
                if module == "os":
                    if alias.name in BANNED_OS_ATTRS:
                        direct_forbidden_os.add(bound)
                elif module == "subprocess":
                    if alias.name in SUBPROCESS_SHELL_FNS:
                        direct_subprocess_fns.add(bound)
                    elif alias.name in SUBPROCESS_SHELL_ALWAYS_FNS:
                        direct_subprocess_always.add(bound)
                elif module == "pty":
                    if alias.name in BANNED_PTY_ATTRS:
                        direct_forbidden_pty.add(bound)
                elif module == "importlib":
                    if alias.name == "import_module":
                        direct_import_module.add(bound)
                    elif alias.name == "__import__":
                        direct_banned_builtins[bound] = alias.name
                elif module == "builtins":
                    if alias.name in BANNED_BUILTIN_CALLABLES:
                        direct_banned_builtins[bound] = alias.name
                elif module == "operator":
                    if alias.name in BANNED_OPERATOR_ATTRS:
                        direct_operator_dispatchers.add(bound)
                elif module == "functools":
                    if alias.name == "partial":
                        direct_partial_fns.add(bound)
                elif module == "sys":
                    if alias.name == "modules":
                        errors.append(
                            f"{display_name}:{node.lineno}: forbidden import 'from sys import modules'"
                        )

    # Track module alias assignments (for example `sp = subprocess` or
    # `o = os`) so calls routed through an alias still hit the same attribute
    # and shell checks instead of slipping past the static gate.
    module_alias_sets: tuple[set[str], ...] = (
        os_aliases,
        subprocess_aliases,
        pty_aliases,
        importlib_aliases,
        builtins_aliases,
        operator_aliases,
        functools_aliases,
        sys_aliases,
    )
    alias_changed = True
    while alias_changed:
        alias_changed = False
        for alias_node in ast.walk(tree):
            alias_value: ast.AST | None = None
            alias_targets: list[ast.AST] = []
            if isinstance(alias_node, ast.Assign):
                alias_value = alias_node.value
                alias_targets = list(alias_node.targets)
            elif isinstance(alias_node, ast.AnnAssign) and alias_node.value is not None:
                alias_value = alias_node.value
                alias_targets = [alias_node.target]
            if not isinstance(alias_value, ast.Name):
                continue
            for aliases in module_alias_sets:
                if alias_value.id not in aliases:
                    continue
                for target in alias_targets:
                    if isinstance(target, ast.Name) and target.id not in aliases:
                        aliases.add(target.id)
                        alias_changed = True

    has_utf8_guard = _has_utf8_console_guard(tree)

    def _banned_value_target(node: ast.AST) -> str | None:
        """Name the banned callable a non-call node refers to, if any."""
        if isinstance(node, ast.Name):
            if (
                node.id in BANNED_BUILTIN_CALLABLES
                or node.id in direct_banned_builtins
                or node.id in direct_forbidden_os
                or node.id in direct_subprocess_fns
                or node.id in direct_subprocess_always
                or node.id in direct_forbidden_pty
                or node.id in direct_operator_dispatchers
            ):
                return node.id
            if node.id in REFLECTION_BUILTINS and isinstance(node.ctx, ast.Load):
                return node.id
            return None
        if isinstance(node, ast.Attribute) and isinstance(node.value, ast.Name):
            owner = node.value.id
            if owner in operator_aliases and node.attr in BANNED_OPERATOR_ATTRS:
                return f"{owner}.{node.attr}"
            if owner in os_aliases and node.attr in BANNED_OS_ATTRS:
                return f"{owner}.{node.attr}"
            if owner in subprocess_aliases and node.attr in SUBPROCESS_SHELL_ALWAYS_FNS:
                return f"{owner}.{node.attr}"
            if owner in subprocess_aliases and node.attr in SUBPROCESS_SHELL_FNS:
                return f"{owner}.{node.attr}"
            if owner in pty_aliases and node.attr in BANNED_PTY_ATTRS:
                return f"{owner}.{node.attr}"
            if owner in builtins_aliases and node.attr in BANNED_BUILTIN_CALLABLES:
                return f"{owner}.{node.attr}"
            if owner in importlib_aliases and node.attr == "__import__":
                return f"{owner}.{node.attr}"
        return None

    call_func_nodes: set[int] = set()
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        call_func_nodes.add(id(node.func))
        fn = node.func

        is_getattr_call = (
            isinstance(fn, ast.Name) and fn.id == "getattr"
        ) or (
            isinstance(fn, ast.Attribute)
            and fn.attr == "getattr"
            and isinstance(fn.value, ast.Name)
            and fn.value.id in builtins_aliases
        )
        if is_getattr_call:
            attr_node = (
                node.args[1]
                if len(node.args) >= 2
                else next((kw.value for kw in node.keywords if kw.arg == "name"), None)
            )
            attr_name = _constant_str(attr_node)
            if attr_name is None:
                errors.append(
                    f"{display_name}:{node.lineno}: dynamic getattr attribute name is not allowed"
                )
            elif attr_name in BANNED_ATTR_NAMES:
                errors.append(
                    f"{display_name}:{node.lineno}: getattr indirection to banned callable '{attr_name}'"
                )

        if isinstance(fn, ast.Name):
            builtin_name = (
                fn.id if fn.id in BANNED_BUILTIN_CALLABLES else direct_banned_builtins.get(fn.id)
            )
            if builtin_name is not None:
                errors.append(
                    f"{display_name}:{node.lineno}: {BUILTIN_CALLABLE_ERROR[builtin_name]} '{fn.id}()'"
                )
            elif fn.id in direct_forbidden_os:
                errors.append(f"{display_name}:{node.lineno}: forbidden OS shell call '{fn.id}()'")
            elif fn.id in direct_subprocess_always:
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden subprocess shell call '{fn.id}()'"
                )
            elif fn.id in direct_forbidden_pty:
                errors.append(f"{display_name}:{node.lineno}: forbidden pty call '{fn.id}()'")
            elif fn.id in direct_subprocess_fns:
                violation = _subprocess_shell_violation(node)
                if violation is not None:
                    errors.append(
                        f"{display_name}:{node.lineno}: unsafe subprocess call '{fn.id}(..., {violation})'"
                    )
                for extra in _subprocess_extra_errors(node, fn.id):
                    errors.append(f"{display_name}:{node.lineno}: {extra}")
            elif fn.id in direct_import_module:
                for problem in _import_module_errors(node, fn.id):
                    errors.append(f"{display_name}:{node.lineno}: {problem}")
            elif fn.id in direct_operator_dispatchers:
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden reflection dispatcher '{fn.id}()'"
                )
            elif fn.id in REFLECTION_BUILTINS:
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden reflection call '{fn.id}()'"
                )
            elif fn.id in direct_partial_fns:
                banned_target = next(
                    (
                        target
                        for arg in node.args
                        if (target := _banned_value_target(arg)) is not None
                    ),
                    None,
                )
                if banned_target is not None:
                    errors.append(
                        f"{display_name}:{node.lineno}: forbidden functools.partial applied to "
                        f"banned callable '{banned_target}'"
                    )
            elif fn.id == "print" and not has_utf8_guard:
                if any(_node_contains_non_ascii_literal(arg) for arg in node.args):
                    errors.append(
                        f"{display_name}:{node.lineno}: non-ASCII literal in print() risks Windows CP1252 UnicodeEncodeError"
                    )
        elif isinstance(fn, ast.Attribute):
            owner = fn.value.id if isinstance(fn.value, ast.Name) else None
            if owner is None and fn.attr in CHAINED_BANNED_ATTRS:
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden '{fn.attr}()' call on a chained or "
                    "subscripted receiver"
                )
            if owner in os_aliases and fn.attr in BANNED_OS_ATTRS:
                errors.append(f"{display_name}:{node.lineno}: forbidden call '{owner}.{fn.attr}()'")
            elif owner in subprocess_aliases and fn.attr in SUBPROCESS_SHELL_ALWAYS_FNS:
                errors.append(f"{display_name}:{node.lineno}: forbidden call '{owner}.{fn.attr}()'")
            elif owner in subprocess_aliases and fn.attr in SUBPROCESS_SHELL_FNS:
                violation = _subprocess_shell_violation(node)
                if violation is not None:
                    errors.append(
                        f"{display_name}:{node.lineno}: unsafe '{owner}.{fn.attr}(..., {violation})'"
                    )
                for extra in _subprocess_extra_errors(node, f"{owner}.{fn.attr}"):
                    errors.append(f"{display_name}:{node.lineno}: {extra}")
            elif owner in pty_aliases and fn.attr in BANNED_PTY_ATTRS:
                errors.append(f"{display_name}:{node.lineno}: forbidden call '{owner}.{fn.attr}()'")
            elif owner in builtins_aliases and fn.attr in BANNED_BUILTIN_CALLABLES:
                errors.append(
                    f"{display_name}:{node.lineno}: {BUILTIN_CALLABLE_ERROR[fn.attr]} '{owner}.{fn.attr}()'"
                )
            elif owner in builtins_aliases and fn.attr in REFLECTION_BUILTINS:
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden reflection call '{owner}.{fn.attr}()'"
                )
            elif owner in operator_aliases and fn.attr in BANNED_OPERATOR_ATTRS:
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden reflection dispatcher '{owner}.{fn.attr}()'"
                )
            elif owner in functools_aliases and fn.attr == "partial":
                banned_target = next(
                    (
                        target
                        for arg in node.args
                        if (target := _banned_value_target(arg)) is not None
                    ),
                    None,
                )
                if banned_target is not None:
                    errors.append(
                        f"{display_name}:{node.lineno}: forbidden functools.partial applied to "
                        f"banned callable '{banned_target}'"
                    )
            elif owner in importlib_aliases and fn.attr == "__import__":
                errors.append(
                    f"{display_name}:{node.lineno}: {BUILTIN_CALLABLE_ERROR['__import__']} '{owner}.{fn.attr}()'"
                )
            elif owner in importlib_aliases and fn.attr == "import_module":
                for problem in _import_module_errors(node, f"{owner}.{fn.attr}"):
                    errors.append(f"{display_name}:{node.lineno}: {problem}")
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

    for node in ast.walk(tree):
        if id(node) in call_func_nodes:
            continue
        target = _banned_value_target(node)
        if target is not None:
            errors.append(
                f"{display_name}:{node.lineno}: forbidden reference to '{target}' as a value "
                "(dynamic dispatch indirection)"
            )

    for node in ast.walk(tree):
        if isinstance(node, ast.Name):
            if node.id == "__builtins__" and isinstance(node.ctx, ast.Load):
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden reflection reference to '__builtins__'"
                )
        elif isinstance(node, ast.Attribute):
            if node.attr in BANNED_REFLECTION_ATTRS:
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden reflection attribute access '.{node.attr}'"
                )
            elif node.attr == "modules":
                errors.append(
                    f"{display_name}:{node.lineno}: forbidden sys.modules access (dynamic module registry)"
                )

    return errors


def _iter_skill_entries(skill_dir: Path) -> tuple[list[Path], list[Path]]:
    """Walk a skill directory without following symlinks.

    Returns (relative file paths, relative symlink paths); hidden entries,
    `__pycache__` directories and Python bytecode are excluded like build.rs does.
    """
    files: list[Path] = []
    symlinks: list[Path] = []
    for root, dirs, filenames in os.walk(skill_dir, followlinks=False):
        root_path = Path(root)
        for name in list(dirs):
            candidate = root_path / name
            rel = candidate.relative_to(skill_dir)
            if candidate.is_symlink():
                symlinks.append(rel)
                dirs.remove(name)
                continue
            if name.startswith(".") or name in IGNORED_SKILL_DIR_NAMES:
                dirs.remove(name)
        for name in filenames:
            candidate = root_path / name
            rel = candidate.relative_to(skill_dir)
            if candidate.is_symlink():
                symlinks.append(rel)
                continue
            if name.startswith(".") or candidate.suffix.lower() in IGNORED_SKILL_FILE_SUFFIXES:
                continue
            files.append(rel)
    files.sort()
    symlinks.sort()
    return files, symlinks


def _python_shebang(path: Path) -> bool:
    try:
        with path.open("rb") as handle:
            first_line = handle.readline(200)
    except OSError:
        return False
    return bool(PYTHON_SHEBANG_RE.match(first_line.decode("utf-8", errors="replace")))


def collect_skill_entries(skill_dir: Path) -> tuple[list[Path], list[str]]:
    """Return (Python script rel paths, layout errors) for one skill directory."""
    slug = skill_dir.name
    errors: list[str] = []
    python_scripts: list[Path] = []
    files, symlinks = _iter_skill_entries(skill_dir)

    for rel in symlinks:
        errors.append(f"{slug}: symbolic links are not allowed in bundled skills: {rel.as_posix()}")

    for rel in files:
        path = skill_dir / rel
        suffix = path.suffix.lower()
        is_python = suffix in PYTHON_SCRIPT_SUFFIXES
        python_shebang = (not is_python) and suffix == "" and _python_shebang(path)
        if is_python or python_shebang:
            python_scripts.append(rel)

        parts = rel.parts
        if len(parts) == 1:
            if rel.name not in ALLOWED_ROOT_FILES:
                errors.append(f"{slug}: unauthorized skill file layout: {rel.as_posix()}")
            continue
        top = parts[0]
        allowed_exts = ALLOWED_SUBDIR_EXTENSIONS.get(top)
        if allowed_exts is None:
            errors.append(
                f"{slug}: unauthorized skill directory '{top}/': {rel.as_posix()}"
            )
            continue
        if suffix in allowed_exts:
            continue
        if top == "scripts" and python_shebang:
            continue
        if suffix in HOST_SCRIPT_SUFFIXES:
            errors.append(
                f"{slug}: unauthorized host script type '{suffix}': {rel.as_posix()}"
            )
        else:
            errors.append(
                f"{slug}: unauthorized file type for '{top}/': {rel.as_posix()}"
            )

    return python_scripts, errors


def validate_skill_python_scripts(skill_dir: Path) -> list[str]:
    """Validate skill layout and all Python scripts, verifying matching tests."""
    errors: list[str] = []
    slug = skill_dir.name
    python_scripts, layout_errors = collect_skill_entries(skill_dir)
    errors.extend(layout_errors)
    if not python_scripts:
        return errors

    helper_scripts: list[Path] = []
    test_scripts: list[Path] = []
    for rel in python_scripts:
        py_file = skill_dir / rel
        errors.extend(validate_python_script_ast(py_file, f"{slug}/{rel.as_posix()}"))
        lowered_name = py_file.name.lower()
        if lowered_name == "__init__.py":
            continue
        if (
            lowered_name.startswith("test_")
            or lowered_name.endswith("_test.py")
            or "tests" in (part.lower() for part in rel.parts)
        ):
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
    pair_re = re.compile(
        r"^\s*(?:\"([^\"]+)\"|'([^']+)'|([a-zA-Z0-9_-]+))\s*:\s*(?:\"([^\"]*)\"|'([^']*)'|`([^`]*)`)\s*,?\s*$"
    )
    for line in body.splitlines():
        m = pair_re.match(line)
        if m:
            key = m.group(1) or m.group(2) or m.group(3)
            value = m.group(4) or m.group(5) or m.group(6) or ""
            result[key] = value
    return result


def _extract_en_plugin_blocks(locale_source: str) -> list[tuple[int, str]]:
    """Extract string literals inside `en: { ... }` blocks of BUNDLED_PLUGIN_LOCALIZATION.

    Scans character by character so braces or quotes inside string literals never
    shift the block depth, and single-quoted / template literals are covered too.
    """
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
    en_start_re = re.compile(r"(?<![A-Za-z0-9_$])en\s*:\s*\{")
    i = 0
    n = len(section)
    while i < n:
        ch = section[i]
        if not in_en:
            if ch == "e":
                block_match = en_start_re.match(section, i)
                if block_match:
                    in_en = True
                    depth = 1
                    i = block_match.end()
                    continue
            if ch in "\"'`":
                i = _skip_ts_string(section, i)
                continue
            i += 1
            continue
        if ch in "\"'`":
            content, next_index = _read_ts_string(section, i)
            line_no = base_line + section.count("\n", 0, i)
            findings.append((line_no, content))
            i = next_index
            continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth <= 0:
                in_en = False
        i += 1
    return findings


def _read_ts_string(text: str, start: int) -> tuple[str, int]:
    """Read a JS string/template literal starting at `start`; return (body, next index)."""
    quote = text[start]
    out: list[str] = []
    i = start + 1
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "\\" and i + 1 < n:
            out.append(text[i + 1])
            i += 2
            continue
        if ch == quote:
            return "".join(out), i + 1
        out.append(ch)
        i += 1
    return "".join(out), n


def _skip_ts_string(text: str, start: int) -> int:
    _, next_index = _read_ts_string(text, start)
    return next_index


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
    expected_count = len(skills_list)
    total_skills = manifest.get("totalSkills")
    skill_count = manifest.get("skillCount")
    if total_skills != expected_count:
        errors.append(
            f"manifest.json: totalSkills ({total_skills!r}) != len(skills) ({expected_count})"
        )
    if skill_count != expected_count:
        errors.append(
            f"manifest.json: skillCount ({skill_count!r}) != len(skills) ({expected_count})"
        )
    if skill_count != total_skills:
        errors.append(
            f"manifest.json: skillCount ({skill_count!r}) != totalSkills ({total_skills!r})"
        )
    by_id = {
        entry.get("id"): entry
        for entry in skills_list
        if isinstance(entry, dict) and isinstance(entry.get("id"), str)
    }

    # Fail-closed two-way id equality: manifest entries with no directory on disk.
    for orphan_id in sorted(set(by_id) - set(skill_dirs)):
        errors.append(
            f"manifest.json: skill '{orphan_id}' has no bundled directory under {skills_root}"
        )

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
    if len(skill_dirs) < MIN_BUILTIN_SKILL_COUNT:
        errors.append(
            f"skills root has {len(skill_dirs)} skill director{'y' if len(skill_dirs) == 1 else 'ies'} "
            f"(fail-closed baseline requires >= {MIN_BUILTIN_SKILL_COUNT}): {skills_root}"
        )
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
