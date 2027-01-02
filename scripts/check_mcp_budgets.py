#!/usr/bin/env python3
"""CI hard gate for MCP Schema byte budgets, tool counts, and strict contracts.

Pure Python standard library (< 1s). Validates:
1. contracts/v3/agent-tool-catalog.v1.json (+ resolved $defs in provider-contract.schema.json)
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
BRIDGE_ALL_MAX_COMPACT_BYTES = 15_250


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


def check_strict_object_schema(
    schema: Any,
    path: str,
    surface: str,
    failures: list[CheckFailure],
) -> None:
    if not isinstance(schema, dict):
        return
    if schema.get("type") == "object" and "properties" in schema:
        if schema.get("additionalProperties") is not False:
            failures.append(
                CheckFailure(
                    surface,
                    f"{path}: object schema with 'properties' must set additionalProperties=false",
                )
            )
    props = schema.get("properties")
    if isinstance(props, dict):
        for key, sub in props.items():
            check_strict_object_schema(sub, f"{path}.properties.{key}", surface, failures)
    items = schema.get("items")
    if isinstance(items, dict):
        check_strict_object_schema(items, f"{path}.items", surface, failures)


def extract_balanced_block(text: str, start_idx: int, open_ch: str, close_ch: str) -> tuple[str, int]:
    """Extract a balanced {...} or [...] block starting at start_idx, respecting strings."""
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
        else:
            if ch == '"':
                in_str = True
            elif ch == open_ch:
                depth += 1
            elif ch == close_ch:
                depth -= 1
                if depth == 0:
                    return text[start_idx : i + 1], i + 1
        i += 1
    raise ValueError(f"Unclosed {open_ch}...{close_ch} block starting at index {start_idx}")


def parse_rust_json_literal(raw: str) -> Any:
    """Parse a pure Rust serde_json::json!(...) literal (removing line comments/trailing commas)."""
    # Strip // comments outside strings
    out_chars: list[str] = []
    in_str = False
    escaped = False
    i = 0
    n = len(raw)
    while i < n:
        ch = raw[i]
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
            elif ch == "/" and i + 1 < n and raw[i + 1] == "/":
                while i < n and raw[i] != "\n":
                    i += 1
            else:
                out_chars.append(ch)
                i += 1
    cleaned = "".join(out_chars)
    cleaned = re.sub(r",(\s*[}\]])", r"\1", cleaned)
    return json.loads(cleaned)


def check_catalog_surface(
    catalog_path: Path,
    provider_schema_path: Path,
    *,
    max_total_tools: int = CATALOG_MAX_TOTAL_TOOLS,
    max_desc_bytes: int = CATALOG_MAX_DESC_BYTES,
    max_compact_bytes: int = CATALOG_MAX_COMPACT_BYTES,
) -> tuple[list[str], list[CheckFailure]]:
    surface = "agent-tool-catalog.v1.json"
    report: list[str] = []
    failures: list[CheckFailure] = []

    catalog = json.loads(catalog_path.read_text(encoding="utf-8"))
    provider_schema = json.loads(provider_schema_path.read_text(encoding="utf-8"))
    defs = provider_schema.get("$defs", {})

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
            check_strict_object_schema(entry["input_schema"], f"{name}.input_schema", surface, failures)
        input_ref = entry.get("input_ref")
        if isinstance(input_ref, str) and "#/$defs/" in input_ref:
            def_name = input_ref.split("#/$defs/", 1)[1]
            if def_name not in defs:
                failures.append(CheckFailure(surface, f"tool '{name}' references missing $def '{def_name}'"))
            else:
                check_strict_object_schema(defs[def_name], f"$defs.{def_name}", surface, failures)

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
        check_strict_object_schema(schema, name, surface, failures)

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
    for resp in responses:
        if resp.get("id") == 2 and "result" in resp and "tools" in resp["result"]:
            return resp["result"]["tools"]
    raise RuntimeError(f"tools/list response not found in headless binary output: {proc.stdout!r}")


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
            schema_m = re.search(r"input_schema:\s*json!\(\s*\{", spec_block)
            if not (name_m and desc_m and tier_m and schema_m):
                raise ValueError(f"Malformed McpToolSpec in {fn_name}: {spec_block[:120]!r}")
            schema_start = schema_m.end() - 1
            raw_schema, _ = extract_balanced_block(spec_block, schema_start, "{", "}")
            schema_obj = parse_rust_json_literal(raw_schema)
            name = name_m.group(1)
            desc = json.loads(f'"{desc_m.group(1)}"')
            tier = tier_m.group(1)
            tier_str = tier.lower()
            specs.append(
                {
                    "name": name,
                    "description": desc,
                    "inputSchema": schema_obj,
                    "annotations": {
                        "readOnlyHint": tier == "Read",
                        "destructiveHint": tier == "Confirm",
                        "idempotentHint": tier == "Read" or name == "eostage_job",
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
        name = tool["name"]
        check_strict_object_schema(tool["inputSchema"], name, surface, failures)
        ann = tool["annotations"]
        if name == "eostage_execute":
            if ann["readOnlyHint"] is not False or ann["destructiveHint"] is not True or ann["idempotentHint"] is not False:
                failures.append(
                    CheckFailure(surface, f"eostage_execute annotations mismatch: {ann}")
                )
        elif name == "eostage_job":
            if ann["readOnlyHint"] is not False or ann["destructiveHint"] is not False or ann["idempotentHint"] is not True:
                failures.append(
                    CheckFailure(surface, f"eostage_job annotations mismatch: {ann}")
                )

    return report, failures


def run_self_test() -> int:
    """Verify both positive pass and negative fail paths with synthetic fixtures."""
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
                            "properties": {"aoi": {"type": "string"}},
                        },
                        "LeakyInput": {
                            "type": "object",
                            "properties": {"aoi": {"type": "string"}},
                        },
                    }
                }
            ),
            encoding="utf-8",
        )

        # 1. Positive catalog pass
        good_cat = tmp_dir / "good-catalog.json"
        good_cat.write_text(
            json.dumps(
                {
                    "tools": [
                        {
                            "name": "sample_tool",
                            "description": "Compact tool description.",
                            "input_ref": "provider.schema.json#/$defs/GoodInput",
                        }
                    ],
                    "runtime_tools": [],
                }
            ),
            encoding="utf-8",
        )
        _, failures = check_catalog_surface(
            good_cat, provider_schema, max_total_tools=5, max_desc_bytes=120, max_compact_bytes=2000
        )
        assert not failures, f"positive catalog test failed: {failures}"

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

        # 4. Negative: missing additionalProperties: false
        leaky_cat = tmp_dir / "leaky-catalog.json"
        leaky_cat.write_text(
            json.dumps(
                {
                    "tools": [
                        {
                            "name": "leaky_tool",
                            "description": "Missing additionalProperties.",
                            "input_ref": "provider.schema.json#/$defs/LeakyInput",
                        }
                    ],
                    "runtime_tools": [],
                }
            ),
            encoding="utf-8",
        )
        _, failures = check_catalog_surface(
            leaky_cat, provider_schema, max_total_tools=5, max_desc_bytes=120, max_compact_bytes=2000
        )
        assert any("additionalProperties=false" in f.message for f in failures), (
            f"expected strict schema failure: {failures}"
        )

    print("check_mcp_budgets.py --self-test: PASS (1 positive + 3 negative cases verified)")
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

    catalog_path = REPO_ROOT / "contracts" / "v3" / "agent-tool-catalog.v1.json"
    provider_schema_path = REPO_ROOT / "contracts" / "v3" / "provider-contract.schema.json"
    headless_rs = REPO_ROOT / "crates" / "insar-agent" / "src" / "headless_cli.rs"
    bridge_rs = REPO_ROOT / "src-tauri" / "src" / "acp_mcp_bridge.rs"

    rep, fails = check_catalog_surface(catalog_path, provider_schema_path)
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
