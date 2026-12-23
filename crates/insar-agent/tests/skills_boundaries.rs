//! Built-in and plugin skill boundary gate (issue #113).
//!
//! The Python gate in `scripts/sync_builtin_skills_catalog.py --check-boundaries`
//! runs in CI; this test enforces the same contract from the Rust workspace so a
//! skill without an English `## Boundaries` section, or a plugin manifest whose
//! `bundledSkills` paths drifted from disk, fails `cargo test` as well.
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SKILL_LINES: usize = 500;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/insar-agent sits two levels below the repository root")
        .to_path_buf()
}

fn fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|c| *c == first).count();
    (count >= 3).then_some((first, count))
}

fn closes_fence(line: &str, fence: (char, usize)) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let first = trimmed.chars().next().unwrap_or_default();
    first == fence.0 && trimmed.chars().all(|c| c == fence.0) && trimmed.chars().count() >= fence.1
}

/// The `## Boundaries` section body, ignoring fenced code blocks: a fenced
/// heading is not a declaration and a fenced `## ` line does not end one.
fn extract_boundaries_section(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut fence: Option<(char, usize)> = None;
    let mut start: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        if let Some(open) = fence_marker(line) {
            match fence {
                None => {
                    fence = Some(open);
                    continue;
                }
                Some(current) => {
                    if closes_fence(line, current) {
                        fence = None;
                    }
                    continue;
                }
            }
        }
        if fence.is_some() {
            continue;
        }
        match start {
            None => {
                if line.trim() == "## Boundaries" {
                    start = Some(idx + 1);
                }
            }
            Some(from) => {
                if line.trim_start().starts_with("## ") {
                    return Some(lines[from..idx].join("\n").trim().to_owned());
                }
            }
        }
    }
    start.map(|from| lines[from..].join("\n").trim().to_owned())
}

fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        ('\u{4e00}'..='\u{9fff}').contains(&c)
            || ('\u{3400}'..='\u{4dbf}').contains(&c)
            || ('\u{3000}'..='\u{303f}').contains(&c)
            || ('\u{ff00}'..='\u{ffef}').contains(&c)
    })
}

fn declares_auth_prerequisites(section: &str) -> bool {
    let lower = section.to_ascii_lowercase();
    ["auth", "credential", "oauth", "api key", "token"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn declares_out_of_scope(section: &str) -> bool {
    let lower = section.to_ascii_lowercase();
    [
        "out of scope",
        "out-of-scope",
        "not supported",
        "do not use",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn validate_skill(rel: &str, text: &str) -> Vec<String> {
    let mut errors = Vec::new();
    let line_count = text.lines().count();
    if line_count > MAX_SKILL_LINES {
        errors.push(format!(
            "{rel}: exceeds {MAX_SKILL_LINES} lines ({line_count} lines)"
        ));
    }
    match extract_boundaries_section(text) {
        None => errors.push(format!("{rel}: missing non-empty '## Boundaries' section")),
        Some(section) if section.is_empty() => {
            errors.push(format!("{rel}: missing non-empty '## Boundaries' section"))
        }
        Some(section) => {
            if has_cjk(&section) {
                errors.push(format!(
                    "{rel}: '## Boundaries' section contains CJK characters (must be English only)"
                ));
            }
            if !declares_auth_prerequisites(&section) {
                errors.push(format!(
                    "{rel}: '## Boundaries' section must declare auth prerequisites"
                ));
            }
            if !declares_out_of_scope(&section) {
                errors.push(format!(
                    "{rel}: '## Boundaries' section must declare out-of-scope operations"
                ));
            }
        }
    }
    errors
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

#[test]
fn every_built_in_skill_declares_english_boundaries() {
    let root = repo_root();
    let skills_dir = root.join("ui/public/skills");
    let mut errors = Vec::new();
    let mut checked = 0usize;
    for entry in fs::read_dir(&skills_dir).expect("ui/public/skills exists") {
        let path = entry.expect("readable entry").path();
        let skill_md = path.join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        checked += 1;
        let rel = skill_md
            .strip_prefix(&root)
            .unwrap_or(&skill_md)
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(&skill_md).expect("skill file is readable");
        errors.extend(validate_skill(&rel, &text));
    }
    assert!(
        checked >= 29,
        "expected every built-in skill (29) to be checked, saw {checked}"
    );
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn every_plugin_manifest_declares_every_bundled_skill_path_exactly() {
    let root = repo_root();
    let plugins_dir = root.join("runtime/plugins");
    let mut declared: BTreeSet<PathBuf> = BTreeSet::new();
    let mut errors = Vec::new();
    let mut manifests = 0usize;
    for entry in fs::read_dir(&plugins_dir).expect("runtime/plugins exists") {
        let path = entry.expect("readable entry").path();
        let manifest = path.join("plugin.json");
        if !manifest.is_file() {
            continue;
        }
        manifests += 1;
        let rel_manifest = manifest
            .strip_prefix(&root)
            .unwrap_or(&manifest)
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(&manifest).expect("plugin.json is readable");
        let data: Value = serde_json::from_str(&text).expect("plugin.json is valid JSON");
        let bundled = data.get("bundledSkills").and_then(Value::as_array);
        let Some(bundled) = bundled.filter(|items| !items.is_empty()) else {
            errors.push(format!(
                "{rel_manifest}: bundledSkills must be a non-empty list"
            ));
            continue;
        };
        let plugin_dir = path.canonicalize().expect("plugin directory resolves");
        for item in bundled {
            let Some(relative) = item.get("path").and_then(Value::as_str) else {
                errors.push(format!(
                    "{rel_manifest}: bundledSkills entry is missing a path"
                ));
                continue;
            };
            let candidate = plugin_dir.join(relative);
            let Ok(resolved) = candidate.canonicalize() else {
                errors.push(format!(
                    "{rel_manifest}: bundledSkills path does not exist: {relative}"
                ));
                continue;
            };
            if !resolved.starts_with(&plugin_dir) {
                errors.push(format!(
                    "{rel_manifest}: bundledSkills path escapes the plugin directory: {relative}"
                ));
                continue;
            }
            if !declared.insert(resolved) {
                errors.push(format!(
                    "{rel_manifest}: bundledSkills path is declared twice: {relative}"
                ));
            }
        }
    }
    assert!(
        manifests >= 12,
        "expected the plugin manifests, saw {manifests}"
    );
    let mut on_disk: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&plugins_dir).expect("runtime/plugins exists") {
        let plugin = entry.expect("readable entry").path();
        let skills_root = plugin.join("skills");
        if skills_root.is_dir() {
            collect_files(&skills_root, &mut on_disk);
        }
    }
    let disk_skills: BTreeSet<PathBuf> = on_disk
        .into_iter()
        .filter(|path| path.file_name().is_some_and(|name| name == "SKILL.md"))
        .filter_map(|path| path.canonicalize().ok())
        .collect();
    for orphan in disk_skills.difference(&declared) {
        let rel = orphan
            .strip_prefix(root.canonicalize().expect("root resolves"))
            .unwrap_or(orphan)
            .to_string_lossy()
            .replace('\\', "/");
        errors.push(format!(
            "{rel}: SKILL.md is not declared by its plugin.json bundledSkills"
        ));
    }
    for skill in &disk_skills {
        let rel = skill
            .strip_prefix(root.canonicalize().expect("root resolves"))
            .unwrap_or(skill)
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(skill).expect("plugin SKILL.md is readable");
        errors.extend(validate_skill(&rel, &text));
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn fenced_code_blocks_cannot_forge_or_truncate_a_boundaries_section() {
    let fenced_only = "# Title\n\n```markdown\n## Boundaries\n\n- **Auth prerequisites**: fake\n- **Out of scope**: not supported\n```\n";
    assert!(extract_boundaries_section(fenced_only).is_none());
    assert!(!validate_skill("demo/SKILL.md", fenced_only).is_empty());

    let real_after_fence = "# Title\n\n```markdown\n## Boundaries\n\nfake\n```\n\n## Boundaries\n\n- **Auth prerequisites**: No credentials are required.\n- **Out of scope**: Do not use for unrelated work.\n";
    let section = extract_boundaries_section(real_after_fence).expect("real section");
    assert!(!section.contains("fake"), "{section}");
    assert!(validate_skill("demo/SKILL.md", real_after_fence).is_empty());

    let fenced_heading_inside = "## Boundaries\n\n- **Auth prerequisites**: No credentials are required.\n- **Out of scope**: Do not use for unrelated work.\n\n```markdown\n## Not a heading\n```\n\nTail paragraph.\n";
    let section = extract_boundaries_section(fenced_heading_inside).expect("section");
    assert!(
        section.contains("Tail paragraph."),
        "a fenced heading must not end the section: {section}"
    );
}
