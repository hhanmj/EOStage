//! Negative-capability boundary gate for Agent tools, skill declarations, and
//! embedded skill-pack catalog defaults (EOStage #113 / #138).

use insar_agent::catalog::{
    capability_boundaries, catalog, runtime_llm_description, validate, ExecutionMode,
    RESERVED_REDIRECT_TARGETS,
};
use insar_agent::guardrails::{
    check_local_inspect_remote_url, check_sentinel1_burst_resource,
    check_sync_search_async_product, CODE_LOCAL_INSPECT_REMOTE_URL,
    CODE_NON_SENTINEL1_BURST_OP, CODE_SYNC_SEARCH_ASYNC_PRODUCT,
};
use insar_agent::skill_catalog::BUILTIN_EMBEDDED_SKILL_CATALOG_JSON;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/insar-agent sits two levels below the repository root")
        .to_path_buf()
}

fn load_raw_catalog() -> Value {
    let raw = fs::read_to_string(repo_root().join("contracts/v3/agent-tool-catalog.v1.json"))
        .expect("agent-tool-catalog.v1.json must be readable");
    serde_json::from_str(&raw).expect("agent-tool-catalog.v1.json must be valid JSON")
}

fn parse_allowed_tools_from_frontmatter(markdown: &str) -> Vec<String> {
    let lines: Vec<&str> = markdown.lines().collect();
    if lines.first().map(|s| s.trim()) != Some("---") {
        return Vec::new();
    }
    let Some(end_idx) = lines.iter().skip(1).position(|l| l.trim() == "---") else {
        return Vec::new();
    };
    let fm = &lines[1..=end_idx];
    let mut out = Vec::new();
    let mut in_allowed = false;
    for line in fm {
        let trimmed = line.trim();
        if !line.starts_with([' ', '\t']) {
            if let Some(rest) = trimmed.strip_prefix("allowed-tools:") {
                let rest = rest.trim();
                if rest.starts_with('[') && rest.ends_with(']') {
                    for part in rest[1..rest.len() - 1].split(',') {
                        let cleaned = part.trim().trim_matches(['"', '\'']);
                        if !cleaned.is_empty() {
                            out.push(cleaned.to_owned());
                        }
                    }
                    in_allowed = false;
                } else if !rest.is_empty() {
                    out.push(rest.trim_matches(['"', '\'']).to_owned());
                    in_allowed = false;
                } else {
                    in_allowed = true;
                }
            } else {
                in_allowed = false;
            }
            continue;
        }
        if in_allowed {
            if let Some(item) = trimmed.strip_prefix("- ") {
                let cleaned = item.trim().trim_matches(['"', '\'']);
                if !cleaned.is_empty() {
                    out.push(cleaned.to_owned());
                }
            }
        }
    }
    out
}

fn collect_skill_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_skill_md_files(&path, out);
        } else if path.file_name().is_some_and(|n| n == "SKILL.md") {
            out.push(path);
        }
    }
}

#[test]
fn no_unknown_tool_aliases_in_builtin_skill_allowed_tools() {
    let parsed = catalog();
    validate(&parsed).expect("embedded catalog must pass validation");
    let raw = load_raw_catalog();

    let mut allowed_ids: BTreeSet<String> = BTreeSet::new();
    for tool in &parsed.tools {
        allowed_ids.insert(tool.tool_id.clone());
    }
    for rt in &parsed.runtime_tools {
        allowed_ids.insert(rt.tool_id.clone());
    }
    if let Some(primitives) = raw.get("orthogonal_primitives").and_then(Value::as_object) {
        for key in primitives.keys() {
            allowed_ids.insert(key.clone());
        }
    }

    let root = repo_root();
    let mut skill_files = Vec::new();
    for rel in [
        "ui/public/skills",
        "runtime/plugins",
        "crates/insar-agent/skills",
    ] {
        collect_skill_md_files(&root.join(rel), &mut skill_files);
    }
    skill_files.sort();
    assert!(
        skill_files.len() >= 50,
        "expected built-in, plugin, and embedded skills, found {}",
        skill_files.len()
    );

    let mut checked_entries = 0usize;
    let mut unknown = Vec::new();
    for skill_md in skill_files {
        let content = fs::read_to_string(&skill_md).expect("SKILL.md readable");
        let tools = parse_allowed_tools_from_frontmatter(&content);
        for tool in tools {
            checked_entries += 1;
            if !allowed_ids.contains(&tool) {
                let rel = skill_md
                    .strip_prefix(&root)
                    .unwrap_or(&skill_md)
                    .to_string_lossy()
                    .into_owned();
                unknown.push(format!("{rel}: unknown allowed-tools entry '{tool}'"));
            }
        }
    }
    assert!(
        checked_entries > 0,
        "expected at least one built-in skill to declare allowed-tools"
    );
    assert!(unknown.is_empty(), "{}", unknown.join("\n"));
}

#[test]
fn read_only_tools_never_claim_write_or_async_mutations() {
    let parsed = catalog();
    let raw = load_raw_catalog();
    let raw_tools = raw["tools"].as_array().expect("tools array present");
    assert_eq!(raw_tools.len(), parsed.tools.len());

    let valid_targets: BTreeSet<&str> = parsed
        .tools
        .iter()
        .map(|t| t.tool_id.as_str())
        .chain(parsed.runtime_tools.iter().map(|t| t.tool_id.as_str()))
        .chain(RESERVED_REDIRECT_TARGETS.iter().copied())
        .collect();

    for (tool, raw_tool) in parsed.tools.iter().zip(raw_tools.iter()) {
        assert_eq!(
            raw_tool["tool_id"].as_str(),
            Some(tool.tool_id.as_str()),
            "raw and parsed catalog ordering must match"
        );
        let ann = &raw_tool["mcp_annotations"];
        let cb = &tool.capability_boundaries;
        assert!(
            !cb.not_supported.is_empty(),
            "{} must declare at least one negative-capability boundary",
            tool.tool_id
        );

        match tool.effect.as_str() {
            "read" => {
                assert_eq!(tool.confirmation, "none", "{}", tool.tool_id);
                assert!(
                    matches!(
                        cb.execution_mode,
                        ExecutionMode::SyncRead | ExecutionMode::LocalInspect
                    ),
                    "read-only tool {} must not use {:?}",
                    tool.tool_id,
                    cb.execution_mode
                );
                assert_eq!(
                    ann["readOnly"].as_bool(),
                    Some(true),
                    "{} must declare mcp_annotations.readOnly=true",
                    tool.tool_id
                );
                assert_eq!(
                    ann["destructive"].as_bool(),
                    Some(false),
                    "{} must declare mcp_annotations.destructive=false",
                    tool.tool_id
                );
            }
            "read_external" => {
                assert_eq!(tool.confirmation, "disclose", "{}", tool.tool_id);
                assert_eq!(
                    cb.execution_mode,
                    ExecutionMode::SyncRead,
                    "{}",
                    tool.tool_id
                );
                assert_eq!(ann["destructive"].as_bool(), Some(false), "{}", tool.tool_id);
            }
            "commit" | "external_write" => {
                assert_eq!(tool.confirmation, "plan_confirm", "{}", tool.tool_id);
                assert_eq!(
                    cb.execution_mode,
                    ExecutionMode::AsyncJob,
                    "{}",
                    tool.tool_id
                );
                assert_eq!(ann["readOnly"].as_bool(), Some(false), "{}", tool.tool_id);
            }
            other => panic!("unexpected effect '{other}' on {}", tool.tool_id),
        }

        for scenario in &cb.not_supported {
            assert!(
                !scenario.scenario.trim().is_empty(),
                "{}: empty scenario",
                tool.tool_id
            );
            assert_ne!(
                scenario.redirect_to, tool.tool_id,
                "{}: self-redirect",
                tool.tool_id
            );
            assert!(
                valid_targets.contains(scenario.redirect_to.as_str()),
                "{}: unknown redirect_to '{}'",
                tool.tool_id,
                scenario.redirect_to
            );
        }
    }
}

#[test]
fn embedded_builtin_skill_catalog_is_default_deny_read_only() {
    let val: Value = serde_json::from_str(BUILTIN_EMBEDDED_SKILL_CATALOG_JSON)
        .expect("embedded skill catalog JSON must parse");
    let entries = val["entries"].as_array().expect("entries array present");
    assert!(!entries.is_empty(), "embedded catalog must not be empty");
    for entry in entries {
        let id = entry["id"].as_str().unwrap_or("<missing>");
        let perms = &entry["permissions"];
        assert_eq!(perms["data.read"].as_bool(), Some(true), "{id}");
        assert_eq!(perms["task.commit"].as_bool(), Some(false), "{id}");
        assert_eq!(perms["script.run"].as_bool(), Some(false), "{id}");
        assert_eq!(perms["mcp.tools"].as_bool(), Some(false), "{id}");
    }
}

#[test]
fn guardrails_emit_structured_rejections_aligned_with_catalog_boundaries() {
    let burst_rejection = check_sentinel1_burst_resource(
        "search_start",
        &json!({
            "resource_id": "optical.sentinel-2.l2a.v1",
            "filters": { "product_type": "BURST" }
        }),
    )
    .expect("non-Sentinel-1 burst request must be rejected");
    assert_eq!(burst_rejection.code, CODE_NON_SENTINEL1_BURST_OP);
    assert_eq!(burst_rejection.tool_id, "search_start");
    assert!(!burst_rejection.suggested_tool_id.trim().is_empty());

    let async_rejection = check_sync_search_async_product(
        "search_start",
        &json!({ "resource_id": "atmospheric.gacos.ztd.v1" }),
    )
    .expect("sync search for async-delivery product must be rejected");
    assert_eq!(async_rejection.code, CODE_SYNC_SEARCH_ASYNC_PRODUCT);
    assert_eq!(async_rejection.suggested_tool_id, "manual_workflow");

    let remote_rejection = check_local_inspect_remote_url(
        "local_raster_inspect",
        &json!({ "path": "https://example.org/scene.tif" }),
    )
    .expect("local inspect with remote URL must be rejected");
    assert_eq!(remote_rejection.code, CODE_LOCAL_INSPECT_REMOTE_URL);
    assert!(!remote_rejection.suggested_tool_id.trim().is_empty());

    // Confirm description assembly is deterministic and includes declared clauses.
    let desc_a = runtime_llm_description("mcp__demo__tool", "Demo remote tool");
    let desc_b = runtime_llm_description("mcp__demo__tool", "Demo remote tool");
    assert_eq!(desc_a, desc_b);
    let mcp_bounds =
        capability_boundaries("mcp__demo__tool").expect("mcp__* inherits default boundaries");
    assert!(!mcp_bounds.not_supported.is_empty());
    assert!(desc_a.contains("DO NOT USE FOR: "));
}
