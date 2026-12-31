//! Negative-capability boundary gate for Agent tools, runtime tools, skill
//! declarations, and embedded skill-pack catalog defaults (EOStage #113 / #138).

use insar_agent::catalog::{
    boundary_scenario, capability_boundaries, catalog, runtime_llm_description, validate,
    ExecutionMode, RESERVED_REDIRECT_TARGETS,
};
use insar_agent::guardrails::{
    check_local_inspect_remote_url, check_sentinel1_burst_resource,
    check_sync_search_async_product, evaluate_pre_execution_guardrails,
    CODE_GEE_UNSCALED_LANDSAT_DN, CODE_LOCAL_INSPECT_REMOTE_URL, CODE_NON_SENTINEL1_BURST_OP,
    CODE_SYNC_SEARCH_ASYNC_PRODUCT,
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
    let text = markdown.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = text.lines().collect();
    if lines.first().map(|s| s.trim_end()) != Some("---") {
        return Vec::new();
    }
    let Some(end_idx) = lines.iter().skip(1).position(|l| l.trim_end() == "---") else {
        return Vec::new();
    };
    let fm = &lines[1..1 + end_idx];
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
    for entry in entries {
        let entry = entry.expect("readable directory entry");
        let path = entry.path();
        let ft = entry.file_type().expect("file_type readable");
        assert!(
            !ft.is_symlink(),
            "symbolic links are forbidden inside skill trees: {}",
            path.display()
        );
        if ft.is_dir() {
            collect_skill_md_files(&path, out);
        } else if ft.is_file() && path.file_name().is_some_and(|n| n == "SKILL.md") {
            out.push(path);
        }
    }
}

#[test]
fn frontmatter_parser_handles_empty_bom_and_indented_block_scalar_delimiters() {
    assert!(parse_allowed_tools_from_frontmatter("---\n---\nbody\n").is_empty());

    let bom_doc = "\u{feff}---\nname: demo\nallowed-tools:\n  - geo_inspect\n---\nbody\n";
    assert_eq!(
        parse_allowed_tools_from_frontmatter(bom_doc),
        vec!["geo_inspect"]
    );

    let indented_delim = concat!(
        "---\n",
        "name: demo\n",
        "description: |\n",
        "  Line one\n",
        "  ---\n",
        "  Line two\n",
        "allowed-tools: [geo_compute, skill_read]\n",
        "---\n",
        "body\n",
    );
    assert_eq!(
        parse_allowed_tools_from_frontmatter(indented_delim),
        vec!["geo_compute", "skill_read"]
    );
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
        "skills",
        "ui/public/skills",
        "runtime/plugins",
        "crates/insar-agent/skills",
    ] {
        let dir = root.join(rel);
        if dir.exists() {
            let meta = fs::symlink_metadata(&dir).expect("root metadata readable");
            assert!(
                !meta.file_type().is_symlink(),
                "skill root must not be a symlink: {}",
                dir.display()
            );
            collect_skill_md_files(&dir, &mut skill_files);
        }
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
    let raw_runtime_tools = raw["runtime_tools"]
        .as_array()
        .expect("runtime_tools array present");
    assert_eq!(raw_tools.len(), parsed.tools.len());
    assert_eq!(raw_runtime_tools.len(), parsed.runtime_tools.len());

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
                assert_eq!(
                    ann["destructive"].as_bool(),
                    Some(false),
                    "{}",
                    tool.tool_id
                );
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

    // Validate all runtime_tools (including open_science_*) against their declared effects.
    let runtime_ids: BTreeSet<&str> = parsed
        .runtime_tools
        .iter()
        .map(|rt| rt.tool_id.as_str())
        .collect();
    for expected in [
        "open_science_discover",
        "open_science_query_vector",
        "open_science_materialize",
    ] {
        assert!(
            runtime_ids.contains(expected),
            "expected rebased runtime tool '{expected}' to be present"
        );
    }

    for (rt, raw_rt) in parsed.runtime_tools.iter().zip(raw_runtime_tools.iter()) {
        assert_eq!(
            raw_rt["tool_id"].as_str(),
            Some(rt.tool_id.as_str()),
            "raw and parsed runtime_tools ordering must match"
        );
        let cb = &rt.capability_boundaries;
        assert!(
            !cb.not_supported.is_empty(),
            "runtime tool {} must declare at least one negative-capability boundary",
            rt.tool_id
        );
        let effect = raw_rt["effect"]
            .as_str()
            .unwrap_or_else(|| panic!("runtime tool {} is missing effect declaration", rt.tool_id));
        match effect {
            "read" => {
                assert!(
                    matches!(
                        cb.execution_mode,
                        ExecutionMode::SyncRead | ExecutionMode::LocalInspect
                    ),
                    "read-only runtime tool {} must not use {:?}",
                    rt.tool_id,
                    cb.execution_mode
                );
            }
            "write" => {
                assert!(
                    matches!(
                        cb.execution_mode,
                        ExecutionMode::LocalInspect | ExecutionMode::AsyncJob
                    ),
                    "write runtime tool {} must not use {:?}",
                    rt.tool_id,
                    cb.execution_mode
                );
            }
            other => panic!("unexpected effect '{other}' on runtime tool {}", rt.tool_id),
        }
        for scenario in &cb.not_supported {
            assert!(
                !scenario.scenario.trim().is_empty(),
                "{}: empty scenario",
                rt.tool_id
            );
            assert_ne!(
                scenario.redirect_to, rt.tool_id,
                "{}: self-redirect",
                rt.tool_id
            );
            assert!(
                valid_targets.contains(scenario.redirect_to.as_str()),
                "{}: unknown redirect_to '{}'",
                rt.tool_id,
                scenario.redirect_to
            );
        }
    }

    // Validate default remote MCP boundaries.
    let mcp = &parsed.remote_mcp_default_boundaries;
    assert_eq!(mcp.execution_mode, ExecutionMode::RemoteMcp);
    assert!(!mcp.not_supported.is_empty());
    for scenario in &mcp.not_supported {
        assert!(!scenario.scenario.trim().is_empty());
        assert!(
            valid_targets.contains(scenario.redirect_to.as_str()),
            "remote_mcp_default_boundaries: unknown redirect_to '{}'",
            scenario.redirect_to
        );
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
    let burst_expected = boundary_scenario("search_start", CODE_NON_SENTINEL1_BURST_OP)
        .expect("catalog declares NON_SENTINEL1_BURST_OPERATION");
    assert_eq!(burst_rejection.code, CODE_NON_SENTINEL1_BURST_OP);
    assert_eq!(burst_rejection.tool_id, "search_start");
    assert_eq!(
        burst_rejection.suggested_tool_id,
        burst_expected.redirect_to
    );

    let async_rejection = check_sync_search_async_product(
        "search_start",
        &json!({ "resource_id": "atmospheric.gacos.ztd.v1" }),
    )
    .expect("sync search for async-delivery product must be rejected");
    let async_expected = boundary_scenario("search_start", CODE_SYNC_SEARCH_ASYNC_PRODUCT)
        .expect("catalog declares SYNC_SEARCH_ASYNC_PRODUCT");
    assert_eq!(async_rejection.code, CODE_SYNC_SEARCH_ASYNC_PRODUCT);
    assert_eq!(
        async_rejection.suggested_tool_id,
        async_expected.redirect_to
    );

    let remote_rejection = check_local_inspect_remote_url(
        "local_raster_inspect",
        &json!({ "path": "https://example.org/scene.tif" }),
    )
    .expect("local inspect with remote URL must be rejected");
    let remote_expected = boundary_scenario("local_raster_inspect", CODE_LOCAL_INSPECT_REMOTE_URL)
        .expect("catalog declares LOCAL_INSPECT_REMOTE_URL");
    assert_eq!(remote_rejection.code, CODE_LOCAL_INSPECT_REMOTE_URL);
    assert_eq!(
        remote_rejection.suggested_tool_id,
        remote_expected.redirect_to
    );

    let gee_rejection = evaluate_pre_execution_guardrails(
        "gee_cloud_analyze",
        &json!({
            "dataset": "LANDSAT/LC08/C02/T1_L2",
            "apply_scale_factors": false,
            "script": "img.normalizedDifference(['SR_B5', 'SR_B4']).reduceRegion(ee.Reducer.mean())"
        }),
    )
    .expect("unscaled Landsat C2 L2 DN analysis must be rejected");
    let gee_expected = boundary_scenario("gee_cloud_analyze", CODE_GEE_UNSCALED_LANDSAT_DN)
        .expect("catalog declares GEE_UNSCALED_LANDSAT_DN");
    assert_eq!(gee_rejection.code, CODE_GEE_UNSCALED_LANDSAT_DN);
    assert_eq!(gee_rejection.suggested_tool_id, gee_expected.redirect_to);

    // Confirm description assembly is deterministic and includes declared clauses.
    let desc_a = runtime_llm_description("mcp__demo__tool", "Demo remote tool");
    let desc_b = runtime_llm_description("mcp__demo__tool", "Demo remote tool");
    assert_eq!(desc_a, desc_b);
    let mcp_bounds =
        capability_boundaries("mcp__demo__tool").expect("mcp__* inherits default boundaries");
    assert!(!mcp_bounds.not_supported.is_empty());
    assert!(desc_a.contains("DO NOT USE FOR: "));
}
