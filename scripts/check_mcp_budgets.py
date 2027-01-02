#!/usr/bin/env python3
"""CI hard gate for MCP Schema byte budgets, tool counts, and strict contracts.

Pure Python standard library (< 1s). Validates:
1. contracts/v3/agent-tool-catalog.v1.json (+ merged $defs across contracts/v3/*.schema.json)
2. crates/insar-agent/src/headless_cli.rs (mcp-stdio tools/list) and optional --headless-bin live probe
3. src-tauri/src/acp_mcp_bridge.rs (19 desktop MCP tools: 14 legacy + 5 catalog meta-tools)

Exit codes:
  0 - all budget and strict-contract checks pass
  1 - one or more checks violated (prints actual vs limit)
"""

from __future__ import annotations

import argparse
import json
import math
import re
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any


REPO_ROOT = Path(__file__).resolve().parent.parent

# Budget ceilings (UTF-8 compact JSON bytes & tool counts)
CATALOG_MAX_TOTAL_TOOLS = 75
CATALOG_MAX_DESC_BYTES = 420
CATALOG_MAX_COMPACT_BYTES = 66_500

HEADLESS_MAX_TOOLS = 5
HEADLESS_MAX_COMPACT_BYTES = 2_200

BRIDGE_MAX_TOTAL_TOOLS = 20
BRIDGE_META_MAX_COMPACT_BYTES = 3_800
BRIDGE_ALL_MAX_COMPACT_BYTES = 16_500

# Explicit allowlist of Rust-only input_ref identifiers in agent-tool-catalog.v1.json
# that are validated by typed Rust structs rather than JSON Schema $defs.
# Any OTHER unresolvable input_ref fails the gate immediately.
KNOWN_RUST_ONLY_INPUT_REFS: frozenset[str] = frozenset(
    {
        "AdminBoundarySearchRequest",
        "AgentBatchPageInput",
        "AgentCoordinateConvertInput",
        "AgentCreateTaskInput",
        "AgentExportTableInput",
        "AgentExportVectorInput",
        "AgentScanDirectoryInput",
        "AgentSearchProgressInput",
        "AgentTaskActionInput",
        "AgentWriteDocumentInput",
    }
)

# Minimal explicit allowlist for intentionally open object schemas whose keys are
# either polymorphic across providers/tools or strictly validated by typed Rust
# deserializers / key allowlists at runtime. Prevents new bare {"type": "object"}
# schemas from silently escaping strictness checks.
ALLOWED_OPEN_OBJECT_PATHS: frozenset[str] = frozenset(
    {
        # Marked x-insar-opaque-object in contracts/v3/provider-contract.schema.json
        "$defs.UnifiedSearchRequest.properties.aoi",
        "$defs.UnifiedSearchRequest.properties.filters",
        # Meta-tool dynamic parameter bag validated against target tool schema in catalog_protocol
        "eostage_execute.properties.params",
        # Multi-provider heterogeneous filter bag
        "eostage_search_satellite_scenes.properties.filters",
        # Inline QC metrics object validated against KNOWN_INSAR_QC_METRIC_KEYS in execute_insar_qc_diagnose
        "eostage_insar_qc_diagnose.properties.metrics",
        # Headless CLI typed Rust inputs with #[serde(deny_unknown_fields)] on nested structs
        "eo_physics_guard_check.properties.preflight",
        "eo_physics_guard_check.properties.postflight.items",
        "eo_physics_guard_check.properties.sar_scenes.items",
        "eo_compute_plan.properties.targets.items",
        "eo_compute_plan.properties.spec",
        "eo_compute_plan.properties.requirements",
    }
)


@dataclass
class CheckFailure:
    surface: str
    message: str


def estimate_tokens(utf8_bytes: int) -> int:
    return math.ceil(utf8_bytes / 3.8)


def compact_json_bytes(obj: Any) -> int:
    return len(json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode("utf-8"))


def format_budget_line(label: str, actual: int, limit: int, unit: str = "B") -> str:
    headroom = limit - actual
    if unit == "B":
        tokens = estimate_tokens(actual)
        return (
            f"  [budget] {label}: {actual} B (~{tokens} tok) / limit {limit} B "
            f"(headroom {headroom:+d} B)"
        )
    return f"  [budget] {label}: {actual} {unit} / limit {limit} {unit} (headroom {headroom:+d})"


def _schema_includes_object_type(schema: dict[str, Any]) -> bool:
    schema_type = schema.get("type")
    if schema_type == "object":
        return True
    if isinstance(schema_type, list) and "object" in schema_type:
        return True
    return False


def check_strict_object_schema(
    schema: Any,
    path: str,
    surface: str,
    failures: list[CheckFailure],
    *,
    allowed_open_paths: frozenset[str] = ALLOWED_OPEN_OBJECT_PATHS,
    defs: dict[str, dict[str, Any]] | None = None,
    visited_refs: set[str] | None = None,
) -> None:
    if not isinstance(schema, dict):
        return

    ref = schema.get("$ref")
    if isinstance(ref, str) and ref.strip() and defs is not None:
        target = ref.split("#/$defs/", 1)[1] if "#/$defs/" in ref else ref.strip()
        if visited_refs is None:
            visited_refs = set()
        if target not in defs:
            failures.append(
                CheckFailure(
                    surface,
                    f"{path}: unresolved transitive $ref '{ref}' (target '{target}' not found in $defs)",
                )
            )
        elif target not in visited_refs:
            visited_refs.add(target)
            check_strict_object_schema(
                defs[target],
                f"$defs.{target}",
                surface,
                failures,
                allowed_open_paths=allowed_open_paths,
                defs=defs,
                visited_refs=visited_refs,
            )

    if _schema_includes_object_type(schema):
        if "properties" in schema:
            if schema.get("additionalProperties") is not False:
                failures.append(
                    CheckFailure(
                        surface,
                        f"{path}: object schema with 'properties' must set additionalProperties=false",
                    )
                )
        elif schema.get("additionalProperties") is not False and path not in allowed_open_paths:
            failures.append(
                CheckFailure(
                    surface,
                    f"{path}: bare object schema without 'properties' or additionalProperties=false "
                    "(define explicit properties or add justified exemption)",
                )
            )

    props = schema.get("properties")
    if isinstance(props, dict):
        for key, sub in props.items():
            check_strict_object_schema(
                sub,
                f"{path}.properties.{key}",
                surface,
                failures,
                allowed_open_paths=allowed_open_paths,
                defs=defs,
                visited_refs=visited_refs,
            )

    items = schema.get("items")
    if isinstance(items, dict):
        check_strict_object_schema(
            items,
            f"{path}.items",
            surface,
            failures,
            allowed_open_paths=allowed_open_paths,
            defs=defs,
            visited_refs=visited_refs,
        )
    elif isinstance(items, list):
        for idx, sub in enumerate(items):
            check_strict_object_schema(
                sub,
                f"{path}.items[{idx}]",
                surface,
                failures,
                allowed_open_paths=allowed_open_paths,
                defs=defs,
                visited_refs=visited_refs,
            )

    for comb in ("oneOf", "anyOf", "allOf"):
        branches = schema.get(comb)
        if isinstance(branches, list):
            for idx, sub in enumerate(branches):
                check_strict_object_schema(
                    sub,
                    f"{path}.{comb}[{idx}]",
                    surface,
                    failures,
                    allowed_open_paths=allowed_open_paths,
                    defs=defs,
                    visited_refs=visited_refs,
                )


def extract_balanced_block(text: str, start_idx: int, open_ch: str, close_ch: str) -> tuple[str, int]:
    """Extract a balanced {...} or [...] block starting at start_idx, respecting strings and comments."""
    assert text[start_idx] == open_ch
    depth = 0
    in_str = False
    escaped = False
    i = start_idx
    n = len(text)
    while i < n:
        ch = text[i]
        if in_str:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_str = False
            i += 1
        else:
            if ch == '"':
                in_str = True
                i += 1
            elif ch == "/" and i + 1 < n and text[i + 1] == "/":
                i += 2
                while i < n and text[i] != "\n":
                    i += 1
            elif ch == "/" and i + 1 < n and text[i + 1] == "*":
                i += 2
                while i + 1 < n and not (text[i] == "*" and text[i + 1] == "/"):
                    i += 1
                i += 2
            elif ch == open_ch:
                depth += 1
                i += 1
            elif ch == close_ch:
                depth -= 1
                i += 1
                if depth == 0:
                    return text[start_idx:i], i
            else:
                i += 1
    raise ValueError(f"Unclosed {open_ch}...{close_ch} block starting at index {start_idx}")


def parse_rust_json_literal(raw: str) -> Any:
    """Parse a pure Rust serde_json::json!(...) literal, safely stripping comments and trailing commas outside strings."""
    # Pass 1: strip // and /* ... */ comments outside string literals
    no_comments: list[str] = []
    in_str = False
    escaped = False
    i = 0
    n = len(raw)
    while i < n:
        ch = raw[i]
        if in_str:
            no_comments.append(ch)
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_str = False
            i += 1
        else:
            if ch == '"':
                in_str = True
                no_comments.append(ch)
                i += 1
            elif ch == "/" and i + 1 < n and raw[i + 1] == "/":
                i += 2
                while i < n and raw[i] != "\n":
                    i += 1
            elif ch == "/" and i + 1 < n and raw[i + 1] == "*":
                i += 2
                while i + 1 < n and not (raw[i] == "*" and raw[i + 1] == "/"):
                    i += 1
                if i + 1 >= n:
                    raise ValueError("Unclosed /* ... */ block comment in Rust JSON literal")
                i += 2
            else:
                no_comments.append(ch)
                i += 1

    # Pass 2: strip trailing commas before } or ] outside string literals
    stripped = "".join(no_comments)
    out_chars: list[str] = []
    in_str = False
    escaped = False
    i = 0
    m = len(stripped)
    while i < m:
        ch = stripped[i]
        if in_str:
            out_chars.append(ch)
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_str = False
            i += 1
        else:
            if ch == '"':
                in_str = True
                out_chars.append(ch)
                i += 1
            elif ch == ",":
                j = i + 1
                while j < m and stripped[j] in " \t\r\n":
                    j += 1
                if j < m and stripped[j] in "}]":
                    i += 1  # drop trailing comma
                else:
                    out_chars.append(ch)
                    i += 1
            else:
                out_chars.append(ch)
                i += 1

    return json.loads("".join(out_chars))


def load_merged_schema_defs(schema_dir: Path) -> dict[str, dict[str, Any]]:
    defs: dict[str, dict[str, Any]] = {}
    for schema_path in sorted(schema_dir.glob("*.schema.json")):
        doc = json.loads(schema_path.read_text(encoding="utf-8"))
        file_defs = doc.get("$defs")
        if isinstance(file_defs, dict):
            for def_name, def_schema in file_defs.items():
                defs[def_name] = def_schema
    return defs


def check_catalog_surface(
    catalog_path: Path,
    schema_dir: Path,
    *,
    max_total_tools: int = CATALOG_MAX_TOTAL_TOOLS,
    max_desc_bytes: int = CATALOG_MAX_DESC_BYTES,
    max_compact_bytes: int = CATALOG_MAX_COMPACT_BYTES,
    known_rust_only_refs: frozenset[str] = KNOWN_RUST_ONLY_INPUT_REFS,
    allowed_open_paths: frozenset[str] = ALLOWED_OPEN_OBJECT_PATHS,
) -> tuple[list[str], list[CheckFailure]]:
    surface = "agent-tool-catalog.v1.json"
    report: list[str] = []
    failures: list[CheckFailure] = []

    catalog = json.loads(catalog_path.read_text(encoding="utf-8"))
    defs = load_merged_schema_defs(schema_dir)

    tools = catalog.get("tools", [])
    runtime_tools = catalog.get("runtime_tools", [])
    total_tools = len(tools) + len(runtime_tools)
    compact_bytes = compact_json_bytes(catalog)

    report.append(format_budget_line(f"{surface} total_tools", total_tools, max_total_tools, "tools"))
    report.append(format_budget_line(f"{surface} compact_json", compact_bytes, max_compact_bytes, "B"))

    if total_tools > max_total_tools:
        failures.append(
            CheckFailure(surface, f"total_tools actual={total_tools} exceeds limit={max_total_tools}")
        )
    if compact_bytes > max_compact_bytes:
        failures.append(
            CheckFailure(
                surface,
                f"compact_json actual={compact_bytes} B exceeds limit={max_compact_bytes} B",
            )
        )

    max_observed_desc = 0
    max_observed_name = ""
    checked_catalog_schemas = 0
    rust_only_ref_count = 0
    visited_refs: set[str] = set()

    for entry in tools + runtime_tools:
        name = entry.get("tool_id") or entry.get("name") or entry.get("id") or "<unnamed>"
        desc = entry.get("description") or entry.get("summary") or ""
        desc_bytes = len(desc.encode("utf-8"))
        if desc_bytes > max_observed_desc:
            max_observed_desc = desc_bytes
            max_observed_name = name
        if desc_bytes > max_desc_bytes:
            failures.append(
                CheckFailure(
                    surface,
                    f"tool '{name}' description actual={desc_bytes} B exceeds limit={max_desc_bytes} B",
                )
            )
        if "input_schema" in entry:
            checked_catalog_schemas += 1
            check_strict_object_schema(
                entry["input_schema"],
                f"{name}.input_schema",
                surface,
                failures,
                allowed_open_paths=allowed_open_paths,
                defs=defs,
                visited_refs=visited_refs,
            )
        input_ref = entry.get("input_ref")
        if isinstance(input_ref, str) and input_ref.strip():
            def_name = input_ref.split("#/$defs/", 1)[1] if "#/$defs/" in input_ref else input_ref.strip()
            if def_name in defs:
                checked_catalog_schemas += 1
                visited_refs.add(def_name)
                check_strict_object_schema(
                    defs[def_name],
                    f"$defs.{def_name}",
                    surface,
                    failures,
                    allowed_open_paths=allowed_open_paths,
                    defs=defs,
                    visited_refs=visited_refs,
                )
            elif def_name in known_rust_only_refs:
                rust_only_ref_count += 1
            else:
                failures.append(
                    CheckFailure(
                        surface,
                        f"tool '{name}' references unresolved input_ref '{input_ref}' "
                        "(not found in contracts/v3/*.schema.json $defs or KNOWN_RUST_ONLY_INPUT_REFS)",
                    )
                )

    if checked_catalog_schemas <= 0:
        failures.append(
            CheckFailure(
                surface,
                "checked_catalog_schemas == 0 (catalog input_ref strictness gate did not verify any schema)",
            )
        )

    report.append(
        f"  [strict] {surface} checked_catalog_schemas={checked_catalog_schemas} "
        f"(rust_only_allowlisted={rust_only_ref_count}, merged_defs={len(defs)})"
    )
    report.append(
        format_budget_line(
            f"{surface} max_desc ({max_observed_name})",
            max_observed_desc,
            max_desc_bytes,
            "B",
        )
    )
    return report, failures


def extract_headless_tools_from_source(headless_rs: Path) -> list[dict[str, Any]]:
    src = headless_rs.read_text(encoding="utf-8")
    fn_match = re.search(r"fn\s+mcp_tool_definitions\b", src)
    if not fn_match:
        raise ValueError(f"Could not find fn mcp_tool_definitions in {headless_rs}")
    json_match = re.search(r"json!\(\s*\{", src[fn_match.start() :])
    if not json_match:
        raise ValueError(f"Could not find json!({{ ... }}) inside mcp_tool_definitions in {headless_rs}")
    obj_start = fn_match.start() + json_match.end() - 1
    raw_obj, _ = extract_balanced_block(src, obj_start, "{", "}")
    parsed = parse_rust_json_literal(raw_obj)
    tools = parsed.get("tools") if isinstance(parsed, dict) else None
    if not isinstance(tools, list):
        raise ValueError("mcp_tool_definitions did not contain a 'tools' JSON array")
    return tools


def check_tool_list_budget(
    surface: str,
    tools: list[dict[str, Any]],
    *,
    max_tools: int,
    max_compact_bytes: int,
    allowed_open_paths: frozenset[str] = ALLOWED_OPEN_OBJECT_PATHS,
) -> tuple[list[str], list[CheckFailure]]:
    report: list[str] = []
    failures: list[CheckFailure] = []

    count = len(tools)
    size_bytes = compact_json_bytes(tools)
    report.append(format_budget_line(f"{surface} tool_count", count, max_tools, "tools"))
    report.append(format_budget_line(f"{surface} result.tools", size_bytes, max_compact_bytes, "B"))

    if count > max_tools:
        failures.append(CheckFailure(surface, f"tool_count actual={count} exceeds limit={max_tools}"))
    if size_bytes > max_compact_bytes:
        failures.append(
            CheckFailure(
                surface,
                f"result.tools actual={size_bytes} B exceeds limit={max_compact_bytes} B",
            )
        )

    for tool in tools:
        name = tool.get("name", "<unnamed>")
        schema = tool.get("inputSchema")
        if not isinstance(schema, dict):
            failures.append(CheckFailure(surface, f"tool '{name}' missing inputSchema object"))
            continue
        check_strict_object_schema(
            schema,
            name,
            surface,
            failures,
            allowed_open_paths=allowed_open_paths,
        )

    return report, failures


def find_first_json_diff(left: Any, right: Any, path: str = "$") -> str | None:
    if type(left) is not type(right):
        return f"{path}: type mismatch ({type(left).__name__} vs {type(right).__name__})"
    if isinstance(left, dict):
        left_keys = set(left.keys())
        right_keys = set(right.keys())
        if left_keys != right_keys:
            only_left = sorted(left_keys - right_keys)
            only_right = sorted(right_keys - left_keys)
            return f"{path}: key mismatch (only_static={only_left}, only_live={only_right})"
        for k in sorted(left_keys):
            diff = find_first_json_diff(left[k], right[k], f"{path}.{k}")
            if diff is not None:
                return diff
        return None
    if isinstance(left, list):
        if len(left) != len(right):
            return f"{path}: list length mismatch ({len(left)} vs {len(right)})"
        for idx, (a, b) in enumerate(zip(left, right)):
            diff = find_first_json_diff(a, b, f"{path}[{idx}]")
            if diff is not None:
                return diff
        return None
    if left != right:
        return f"{path}: value mismatch ({left!r} vs {right!r})"
    return None


def check_tool_list_parity(
    static_tools: list[dict[str, Any]],
    live_tools: list[dict[str, Any]],
    surface: str = "headless_cli (drift)",
) -> tuple[list[str], list[CheckFailure]]:
    report: list[str] = []
    failures: list[CheckFailure] = []
    live_bytes = compact_json_bytes(live_tools)
    first_diff = find_first_json_diff(static_tools, live_tools)
    if first_diff is not None:
        failures.append(
            CheckFailure(
                surface,
                f"static vs live mcp-stdio structural mismatch: {first_diff}",
            )
        )
    else:
        report.append(
            f"  [parity] headless_cli static == live mcp-stdio "
            f"({len(live_tools)} tools, {live_bytes} B exact JSON structural match)"
        )
    return report, failures


def probe_headless_binary(headless_bin: Path) -> list[dict[str, Any]]:
    payload = (
        json.dumps(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2024-11-05", "capabilities": {}},
            },
            separators=(",", ":"),
        )
        + "\n"
        + json.dumps(
            {"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}},
            separators=(",", ":"),
        )
        + "\n"
        + json.dumps(
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            separators=(",", ":"),
        )
        + "\n"
    )
    proc = subprocess.run(
        [str(headless_bin), "mcp-stdio"],
        input=payload,
        text=True,
        capture_output=True,
        timeout=15,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"headless binary exited with {proc.returncode}: {proc.stderr.strip()}"
        )
    responses = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
    init_resp = next((r for r in responses if r.get("id") == 1), None)
    if not init_resp or "result" not in init_resp or "error" in init_resp:
        raise RuntimeError(f"initialize handshake failed in headless binary output: {init_resp!r}")
    init_result = init_resp["result"]
    if not init_result.get("protocolVersion") or not init_result.get("serverInfo"):
        raise RuntimeError(f"initialize handshake missing protocolVersion/serverInfo: {init_result!r}")

    for resp in responses:
        if resp.get("id") == 2 and "result" in resp and "tools" in resp["result"]:
            return resp["result"]["tools"]
    raise RuntimeError(f"tools/list response not found in headless binary output: {proc.stdout!r}")


def _parse_bool_field(block: str, field: str) -> bool:
    m = re.search(rf"{field}\s*:\s*(true|false)\b", block)
    if not m:
        raise ValueError(f"Missing boolean field '{field}' in McpToolAnnotations: {block!r}")
    return m.group(1) == "true"


def extract_bridge_tools_from_source(bridge_rs: Path) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    src = bridge_rs.read_text(encoding="utf-8")

    def parse_spec_fn(fn_name: str) -> list[dict[str, Any]]:
        fn_match = re.search(rf"pub\s+fn\s+{fn_name}\s*\(\s*\)\s*->\s*Vec<McpToolSpec>\s*\{{", src)
        if not fn_match:
            raise ValueError(f"Could not find pub fn {fn_name} in {bridge_rs}")
        brace_idx = fn_match.end() - 1
        fn_body, _ = extract_balanced_block(src, brace_idx, "{", "}")
        specs: list[dict[str, Any]] = []
        pos = 0
        while True:
            m = re.search(r"McpToolSpec\s*\{", fn_body[pos:])
            if not m:
                break
            spec_start = pos + m.end() - 1
            spec_block, next_pos = extract_balanced_block(fn_body, spec_start, "{", "}")
            pos = next_pos

            name_m = re.search(r'name:\s*"([^"]+)"', spec_block)
            desc_m = re.search(r'description:\s*"((?:[^"\\]|\\.)*)"', spec_block)
            tier_m = re.search(r"tier:\s*McpToolTier::(Read|Disclose|Confirm)", spec_block)
            ann_m = re.search(r"annotations:\s*McpToolAnnotations\s*\{", spec_block)
            schema_m = re.search(r"input_schema:\s*json!\(\s*\{", spec_block)
            if not (name_m and desc_m and tier_m and ann_m and schema_m):
                raise ValueError(f"Malformed McpToolSpec in {fn_name}: {spec_block[:160]!r}")

            ann_start = ann_m.end() - 1
            ann_block, _ = extract_balanced_block(spec_block, ann_start, "{", "}")
            schema_start = schema_m.end() - 1
            raw_schema, _ = extract_balanced_block(spec_block, schema_start, "{", "}")
            schema_obj = parse_rust_json_literal(raw_schema)

            name = name_m.group(1)
            desc = json.loads(f'"{desc_m.group(1)}"')
            tier_str = tier_m.group(1).lower()
            specs.append(
                {
                    "name": name,
                    "description": desc,
                    "inputSchema": schema_obj,
                    "annotations": {
                        "readOnlyHint": _parse_bool_field(ann_block, "read_only_hint"),
                        "destructiveHint": _parse_bool_field(ann_block, "destructive_hint"),
                        "idempotentHint": _parse_bool_field(ann_block, "idempotent_hint"),
                        "openWorldHint": _parse_bool_field(ann_block, "open_world_hint"),
                        "eostageTier": tier_str,
                    },
                }
            )
        return specs

    legacy = parse_spec_fn("builtin_mcp_tool_specs")
    meta = parse_spec_fn("catalog_meta_tool_specs")
    return legacy, meta


def check_bridge_surface(
    bridge_rs: Path,
    *,
    max_total_tools: int = BRIDGE_MAX_TOTAL_TOOLS,
    max_meta_bytes: int = BRIDGE_META_MAX_COMPACT_BYTES,
    max_all_bytes: int = BRIDGE_ALL_MAX_COMPACT_BYTES,
) -> tuple[list[str], list[CheckFailure]]:
    surface = "acp_mcp_bridge"
    legacy, meta = extract_bridge_tools_from_source(bridge_rs)
    all_tools = legacy + meta

    report: list[str] = []
    failures: list[CheckFailure] = []

    meta_bytes = compact_json_bytes(meta)
    all_bytes = compact_json_bytes(all_tools)

    report.append(format_budget_line(f"{surface} total_tools", len(all_tools), max_total_tools, "tools"))
    report.append(format_budget_line(f"{surface} meta_5", meta_bytes, max_meta_bytes, "B"))
    report.append(format_budget_line(f"{surface} all_19", all_bytes, max_all_bytes, "B"))

    if len(all_tools) > max_total_tools:
        failures.append(
            CheckFailure(surface, f"total_tools actual={len(all_tools)} exceeds limit={max_total_tools}")
        )
    if meta_bytes > max_meta_bytes:
        failures.append(
            CheckFailure(surface, f"meta_5 actual={meta_bytes} B exceeds limit={max_meta_bytes} B")
        )
    if all_bytes > max_all_bytes:
        failures.append(
            CheckFailure(surface, f"all_19 actual={all_bytes} B exceeds limit={max_all_bytes} B")
        )

    for tool in all_tools:
        check_strict_object_schema(tool["inputSchema"], tool["name"], surface, failures)

    return report, failures


def run_self_test() -> int:
    """Verify positive pass and negative fail paths with synthetic fixtures."""
    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        provider_schema = tmp_dir / "provider.schema.json"
        provider_schema.write_text(
            json.dumps(
                {
                    "$defs": {
                        "GoodInput": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "aoi": {"type": "string"},
                                "items_list": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": False,
                                        "properties": {"id": {"type": "string"}},
                                    },
                                },
                            },
                        },
                        "LeakyInput": {
                            "type": "object",
                            "properties": {"aoi": {"type": "string"}},
                        },
                        "LeakyUnionObj": {
                            "type": ["object", "null"],
                            "properties": {"x": {"type": "string"}},
                        },
                        "LeakyBareObj": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "payload": {"type": "object"},
                            },
                        },
                        "LeakyOneOf": {
                            "oneOf": [
                                {
                                    "type": "object",
                                    "properties": {"a": {"type": "string"}},
                                }
                            ]
                        },
                    }
                }
            ),
            encoding="utf-8",
        )

        # 1. Positive catalog pass using bare input_ref (matches real agent-tool-catalog.v1.json)
        good_cat = tmp_dir / "good-catalog.json"
        good_cat.write_text(
            json.dumps(
                {
                    "tools": [
                        {
                            "name": "sample_tool",
                            "description": "Compact tool description.",
                            "input_ref": "GoodInput",
                        }
                    ],
                    "runtime_tools": [],
                }
            ),
            encoding="utf-8",
        )
        rep, failures = check_catalog_surface(
            good_cat,
            tmp_dir,
            max_total_tools=5,
            max_desc_bytes=120,
            max_compact_bytes=2000,
            known_rust_only_refs=frozenset(),
        )
        assert not failures, f"positive catalog test failed: {failures}"
        assert any("checked_catalog_schemas=1" in line for line in rep), f"missing checked count: {rep}"

        # 2. Negative: over tool count ceiling
        _, failures = check_tool_list_budget(
            "self-test-count",
            [
                {
                    "name": f"t{i}",
                    "description": "d",
                    "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
                }
                for i in range(6)
            ],
            max_tools=5,
            max_compact_bytes=5000,
        )
        assert any("actual=6 exceeds limit=5" in f.message for f in failures), f"expected count failure: {failures}"

        # 3. Negative: over byte budget ceiling
        _, failures = check_tool_list_budget(
            "self-test-bytes",
            [
                {
                    "name": "big_tool",
                    "description": "x" * 300,
                    "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
                }
            ],
            max_tools=5,
            max_compact_bytes=200,
        )
        assert any("exceeds limit=200 B" in f.message for f in failures), f"expected byte failure: {failures}"

        # 4. Negative: bare input_ref missing additionalProperties: false
        leaky_cat = tmp_dir / "leaky-catalog.json"
        leaky_cat.write_text(
            json.dumps(
                {
                    "tools": [
                        {
                            "name": "leaky_tool",
                            "description": "Missing additionalProperties.",
                            "input_ref": "LeakyInput",
                        }
                    ],
                    "runtime_tools": [],
                }
            ),
            encoding="utf-8",
        )
        _, failures = check_catalog_surface(
            leaky_cat,
            tmp_dir,
            max_total_tools=5,
            max_desc_bytes=120,
            max_compact_bytes=2000,
            known_rust_only_refs=frozenset(),
        )
        assert any("additionalProperties=false" in f.message for f in failures), (
            f"expected strict schema failure: {failures}"
        )

        # 5. Negative: unresolved input_ref must fail (no silent skip)
        missing_ref_cat = tmp_dir / "missing-ref-catalog.json"
        missing_ref_cat.write_text(
            json.dumps(
                {
                    "tools": [
                        {
                            "name": "ghost_tool",
                            "description": "Ghost ref.",
                            "input_ref": "DoesNotExistInput",
                        }
                    ],
                    "runtime_tools": [],
                }
            ),
            encoding="utf-8",
        )
        _, failures = check_catalog_surface(
            missing_ref_cat,
            tmp_dir,
            max_total_tools=5,
            max_desc_bytes=120,
            max_compact_bytes=2000,
            known_rust_only_refs=frozenset(),
        )
        assert any("unresolved input_ref" in f.message for f in failures), (
            f"expected unresolved input_ref failure: {failures}"
        )

        # 6. Negative: union ["object", "null"], bare {"type":"object"}, and oneOf branch strictness
        for def_name, expected_substr in [
            ("LeakyUnionObj", "additionalProperties=false"),
            ("LeakyBareObj", "bare object schema"),
            ("LeakyOneOf", "additionalProperties=false"),
        ]:
            sub_cat = tmp_dir / f"{def_name}.json"
            sub_cat.write_text(
                json.dumps(
                    {
                        "tools": [{"name": "t", "description": "d", "input_ref": def_name}],
                        "runtime_tools": [],
                    }
                ),
                encoding="utf-8",
            )
            _, failures = check_catalog_surface(
                sub_cat,
                tmp_dir,
                max_total_tools=5,
                max_desc_bytes=120,
                max_compact_bytes=2000,
                known_rust_only_refs=frozenset(),
            )
            assert any(expected_substr in f.message for f in failures), (
                f"expected '{expected_substr}' failure for {def_name}: {failures}"
            )

        # 7. Rust JSON literal parser: /* ... */ block comments, // comments, and commas inside strings
        parsed = parse_rust_json_literal(
            """
            {
                /* block comment with "quotes" and {braces} */
                "pattern": "a, } b, ] /* not a comment */ // still string", // line comment
                "arr": [1, 2, /* trailing */ ],
            }
            """
        )
        assert parsed["pattern"] == "a, } b, ] /* not a comment */ // still string"
        assert parsed["arr"] == [1, 2]

        # 8. Negative: transitive $ref pointing to a leaky $def (and missing $ref) must be caught
        ref_schema = tmp_dir / "transitive.schema.json"
        ref_schema.write_text(
            json.dumps(
                {
                    "$defs": {
                        "OuterWithLeakyRef": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "range": {"$ref": "#/$defs/LeakyNestedTarget"},
                            },
                        },
                        "LeakyNestedTarget": {
                            "type": "object",
                            "properties": {"start": {"type": "string"}},
                        },
                        "OuterWithMissingRef": {
                            "type": "object",
                            "additionalProperties": False,
                            "properties": {
                                "ghost": {"$ref": "#/$defs/NoSuchTarget"},
                            },
                        },
                    }
                }
            ),
            encoding="utf-8",
        )
        for def_name, expected_substr in [
            ("OuterWithLeakyRef", "additionalProperties=false"),
            ("OuterWithMissingRef", "unresolved transitive $ref"),
        ]:
            ref_cat = tmp_dir / f"{def_name}.json"
            ref_cat.write_text(
                json.dumps(
                    {
                        "tools": [{"name": "t", "description": "d", "input_ref": def_name}],
                        "runtime_tools": [],
                    }
                ),
                encoding="utf-8",
            )
            _, failures = check_catalog_surface(
                ref_cat,
                tmp_dir,
                max_total_tools=5,
                max_desc_bytes=120,
                max_compact_bytes=2000,
                known_rust_only_refs=frozenset(),
            )
            assert any(expected_substr in f.message for f in failures), (
                f"expected '{expected_substr}' for {def_name}: {failures}"
            )

        # 9. Negative: equal-byte but different-content structural drift must be caught
        static_sample = [{"name": "t", "description": "aaa", "inputSchema": {"type": "object", "additionalProperties": False, "properties": {}}}]
        live_sample = [{"name": "t", "description": "bbb", "inputSchema": {"type": "object", "additionalProperties": False, "properties": {}}}]
        assert compact_json_bytes(static_sample) == compact_json_bytes(live_sample)
        _, drift_failures = check_tool_list_parity(static_sample, live_sample)
        assert any("value mismatch" in f.message for f in drift_failures), (
            f"expected equal-byte structural drift failure: {drift_failures}"
        )

        # 10. Negative: Python True == 1 must not bypass JSON structural parity
        bool_sample = [{"name": "t", "description": "d", "annotations": {"readOnlyHint": True}}]
        int_sample = [{"name": "t", "description": "d", "annotations": {"readOnlyHint": 1}}]
        assert bool_sample == int_sample  # Python bool/int equality quirk
        _, bool_int_failures = check_tool_list_parity(bool_sample, int_sample)
        assert any("type mismatch" in f.message for f in bool_int_failures), (
            f"expected True vs 1 type mismatch failure: {bool_int_failures}"
        )

    print("check_mcp_budgets.py --self-test: PASS (positive + 9 negative/parser/parity cases verified)")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Validate MCP schema byte budgets and strict contracts.")
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in positive and negative gate self-tests and exit.",
    )
    parser.add_argument(
        "--headless-bin",
        type=Path,
        default=None,
        help="Optional path to compiled headless MCP binary to probe via `mcp-stdio`.",
    )
    args = parser.parse_args()

    if args.self_test:
        return run_self_test()

    t0 = time.monotonic()
    all_reports: list[str] = []
    all_failures: list[CheckFailure] = []

    contracts_dir = REPO_ROOT / "contracts" / "v3"
    catalog_path = contracts_dir / "agent-tool-catalog.v1.json"
    headless_rs = REPO_ROOT / "crates" / "insar-agent" / "src" / "headless_cli.rs"
    bridge_rs = REPO_ROOT / "src-tauri" / "src" / "acp_mcp_bridge.rs"

    rep, fails = check_catalog_surface(catalog_path, contracts_dir)
    all_reports.extend(rep)
    all_failures.extend(fails)

    headless_tools = extract_headless_tools_from_source(headless_rs)
    rep, fails = check_tool_list_budget(
        "headless_cli (static)",
        headless_tools,
        max_tools=HEADLESS_MAX_TOOLS,
        max_compact_bytes=HEADLESS_MAX_COMPACT_BYTES,
    )
    all_reports.extend(rep)
    all_failures.extend(fails)

    if args.headless_bin is not None:
        live_tools = probe_headless_binary(args.headless_bin)
        rep, fails = check_tool_list_budget(
            "headless_cli (live mcp-stdio)",
            live_tools,
            max_tools=HEADLESS_MAX_TOOLS,
            max_compact_bytes=HEADLESS_MAX_COMPACT_BYTES,
        )
        all_reports.extend(rep)
        all_failures.extend(fails)

        rep, fails = check_tool_list_parity(headless_tools, live_tools)
        all_reports.extend(rep)
        all_failures.extend(fails)

    rep, fails = check_bridge_surface(bridge_rs)
    all_reports.extend(rep)
    all_failures.extend(fails)

    elapsed_ms = (time.monotonic() - t0) * 1000.0
    print("MCP Schema Budget & Strict Contract Gate:")
    for line in all_reports:
        print(line)

    if all_failures:
        print(f"FAIL ({len(all_failures)} violation(s), {elapsed_ms:.1f} ms):", file=sys.stderr)
        for fail in all_failures:
            print(f"  - [{fail.surface}] {fail.message}", file=sys.stderr)
        return 1

    print(f"PASS (0 violations, {elapsed_ms:.1f} ms)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
