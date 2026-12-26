//! Standalone W3C PROV-O JSON-LD, STAC Processing Extension, and
//! zero-EOStage-dependency reproduction manifest exporter.
//!
//! Reads a workspace's host-owned `.eostage/lineage.jsonl`, verifies the full
//! SHA-256 hash chain, enforces strict workspace path confinement (never
//! escaping the workspace root and never bundling raw data mounts), and
//! produces portable provenance and replay artifacts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;

use crate::compute_target::EnvFingerprint;
use crate::geo_compute::{sha256_hex, verify_lineage_chain, GeoComputeError, LineageEntry};
use crate::lineage_fingerprint::FingerprintStrategy;

static EXPORT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub const STAC_PROCESSING_EXTENSION_URI: &str =
    "https://stac-extensions.github.io/processing/v1.2.0/schema.json";
pub const DEFAULT_STAC_PROCESSING_LEVEL: &str = "L2";
const MAX_COPY_SCRIPT_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum LineageExportError {
    #[error("lineage file not found: {0}")]
    NotFound(String),
    #[error("lineage hash chain verification failed: {0}")]
    ChainCorrupt(String),
    #[error("path escapes confined workspace root: {0}")]
    PathEscape(String),
    #[error("script integrity verification failed: {0}")]
    ScriptIntegrityMismatch(String),
    #[error("no lineage entries matched filter: {0}")]
    EmptySelection(String),
    #[error("io error: {0}")]
    Io(String),
}

impl From<std::io::Error> for LineageExportError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<GeoComputeError> for LineageExportError {
    fn from(err: GeoComputeError) -> Self {
        match err {
            GeoComputeError::LineageCorrupt(msg) => Self::ChainCorrupt(msg),
            GeoComputeError::SecurityRejected(msg) => Self::PathEscape(msg),
            other => Self::Io(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageExportOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default = "default_processing_level")]
    pub processing_level: String,
    #[serde(default = "default_software_version")]
    pub eostage_version: String,
}

fn default_processing_level() -> String {
    DEFAULT_STAC_PROCESSING_LEVEL.to_owned()
}

fn default_software_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

impl Default for LineageExportOptions {
    fn default() -> Self {
        Self {
            run_id: None,
            processing_level: default_processing_level(),
            eostage_version: default_software_version(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReproOutputExpectation {
    pub rel_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_strategy: Option<FingerprintStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_fraction: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReproStep {
    pub order: usize,
    pub lineage_entry_id: String,
    pub run_id: String,
    pub timestamp_utc: String,
    pub script_rel_path: String,
    pub script_sha256: String,
    pub args: Vec<String>,
    pub input_mount_aliases: Vec<String>,
    pub env_fingerprint: EnvFingerprint,
    pub expected_outputs: Vec<ReproOutputExpectation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StandaloneReproManifest {
    pub schema_version: u32,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filtered_run_id: Option<String>,
    pub entries_count: usize,
    pub proj_network: String,
    pub mounts_template: BTreeMap<String, String>,
    pub pinned_environment: EnvFingerprint,
    pub steps: Vec<ReproStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineageExportBundle {
    pub prov_jsonld: Value,
    pub stac_processing: Value,
    pub repro_manifest: StandaloneReproManifest,
    pub reproduce_py: String,
    pub reproduce_sh: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrittenExportBundle {
    pub out_dir: PathBuf,
    pub prov_jsonld_path: PathBuf,
    pub stac_processing_path: PathBuf,
    pub repro_manifest_path: PathBuf,
    pub mounts_example_path: PathBuf,
    pub reproduce_py_path: PathBuf,
    pub reproduce_sh_path: PathBuf,
    pub copied_scripts: Vec<String>,
}

fn validate_confined_rel_path(
    rel_path: &str,
    field: &str,
) -> Result<Vec<String>, LineageExportError> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.chars().any(char::is_control)
        || trimmed.contains('\\')
        || trimmed.starts_with('/')
    {
        return Err(LineageExportError::PathEscape(format!(
            "{field} '{rel_path}' is not a safe relative POSIX path"
        )));
    }
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| {
                    LineageExportError::PathEscape(format!("{field} must be valid UTF-8"))
                })?;
                if s.is_empty() {
                    return Err(LineageExportError::PathEscape(format!(
                        "{field} contains empty segment"
                    )));
                }
                parts.push(s.to_owned());
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(LineageExportError::PathEscape(format!(
                    "{field} '{rel_path}' contains forbidden traversal or root component"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(LineageExportError::PathEscape(format!(
            "{field} must not be empty"
        )));
    }
    Ok(parts)
}

fn resolve_confined_existing_file(
    workspace_root: &Path,
    rel_parts: &[String],
    field: &str,
) -> Result<PathBuf, LineageExportError> {
    let root_canon = fs::canonicalize(workspace_root)?;
    let mut cursor = root_canon.clone();
    for part in rel_parts {
        cursor.push(part);
        let meta = fs::symlink_metadata(&cursor).map_err(|err| {
            LineageExportError::NotFound(format!("{field} '{}': {err}", cursor.display()))
        })?;
        if meta.file_type().is_symlink() {
            return Err(LineageExportError::PathEscape(format!(
                "{field} traverses forbidden symlink"
            )));
        }
    }
    let target_canon = fs::canonicalize(&cursor)?;
    if !target_canon.starts_with(&root_canon) {
        return Err(LineageExportError::PathEscape(format!(
            "{field} escapes workspace root"
        )));
    }
    if !target_canon.is_file() {
        return Err(LineageExportError::PathEscape(format!(
            "{field} is not a regular file"
        )));
    }
    Ok(target_canon)
}

fn mount_env_placeholder(alias: &str) -> String {
    let sanitized: String = alias
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    let suffix = if sanitized.is_empty() {
        "DATA".to_owned()
    } else {
        sanitized
    };
    format!("${{EOSTAGE_MOUNT_{suffix}}}")
}

fn mount_env_var_name(alias: &str) -> String {
    let sanitized: String = alias
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "EOSTAGE_MOUNT_DATA".to_owned()
    } else {
        format!("EOSTAGE_MOUNT_{sanitized}")
    }
}

fn sanitize_single_line(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn validate_mount_alias(alias: &str) -> Result<(), LineageExportError> {
    if alias.is_empty()
        || alias.len() > 64
        || alias == "."
        || alias == ".."
        || !alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(LineageExportError::PathEscape(format!(
            "invalid mount alias '{}': must match [A-Za-z0-9._-]+ (1..=64 bytes)",
            sanitize_single_line(alias)
        )));
    }
    Ok(())
}

fn validate_step_args(args: &[String]) -> Result<(), LineageExportError> {
    for arg in args {
        if arg.contains('\0') {
            return Err(LineageExportError::PathEscape(
                "step argument contains forbidden NUL byte".into(),
            ));
        }
    }
    Ok(())
}

fn shell_single_quote(arg: &str) -> String {
    let clean = arg.replace('\0', "");
    format!("'{}'", clean.replace('\'', "'\"'\"'"))
}

fn read_verified_lineage_entries(
    workspace_root: &Path,
    run_id_filter: Option<&str>,
) -> Result<Vec<LineageEntry>, LineageExportError> {
    let lineage_path = resolve_confined_existing_file(
        workspace_root,
        &[".eostage".to_owned(), "lineage.jsonl".to_owned()],
        ".eostage/lineage.jsonl",
    )?;
    verify_lineage_chain(&lineage_path)?;

    let file = File::open(&lineage_path)?;
    let reader = BufReader::new(file);
    let mut entries = Vec::new();
    for (idx, line_res) in reader.lines().enumerate() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: LineageEntry = serde_json::from_str(trimmed).map_err(|err| {
            LineageExportError::ChainCorrupt(format!("line {} invalid JSON: {err}", idx + 1))
        })?;
        // Enforce strict confinement on every recorded relative path, alias, and arg.
        validate_confined_rel_path(&parsed.script.rel_path, "script.rel_path")?;
        validate_step_args(&parsed.args)?;
        for inp in &parsed.inputs {
            validate_mount_alias(&inp.alias)?;
        }
        for out in &parsed.outputs {
            validate_confined_rel_path(&out.rel_path, "output.rel_path")?;
        }
        if let Some(target_run) = run_id_filter {
            if parsed.run_id != target_run {
                continue;
            }
        }
        entries.push(parsed);
    }

    if entries.is_empty() {
        let detail = run_id_filter
            .map(|r| format!("run_id='{r}'"))
            .unwrap_or_else(|| "workspace lineage.jsonl is empty".to_owned());
        return Err(LineageExportError::EmptySelection(detail));
    }
    Ok(entries)
}

/// Builds a W3C PROV-O JSON-LD graph, STAC Processing Extension fragment, and
/// zero-EOStage-dependency reproduction manifest from `.eostage/lineage.jsonl`.
pub fn export_workspace_lineage(
    workspace_root: &Path,
    options: &LineageExportOptions,
) -> Result<LineageExportBundle, LineageExportError> {
    let entries = read_verified_lineage_entries(workspace_root, options.run_id.as_deref())?;
    export_entries_to_bundle(&entries, options)
}

/// Pure transformation from validated `LineageEntry` records to a portable
/// `LineageExportBundle` (useful for unit tests and in-memory pipelines).
pub fn export_entries_to_bundle(
    entries: &[LineageEntry],
    options: &LineageExportOptions,
) -> Result<LineageExportBundle, LineageExportError> {
    if entries.is_empty() {
        return Err(LineageExportError::EmptySelection(
            "no lineage entries supplied".into(),
        ));
    }
    for entry in entries {
        validate_confined_rel_path(&entry.script.rel_path, "script.rel_path")?;
        validate_step_args(&entry.args)?;
        for inp in &entry.inputs {
            validate_mount_alias(&inp.alias)?;
        }
        for out in &entry.outputs {
            validate_confined_rel_path(&out.rel_path, "output.rel_path")?;
        }
    }

    let workspace_id = entries[0].workspace_id.clone();
    let pinned_environment = entries
        .last()
        .map(|e| e.env_fingerprint.clone())
        .unwrap_or_default();

    let mut mounts_template: BTreeMap<String, String> = BTreeMap::new();
    let mut graph_nodes: Vec<Value> = Vec::new();
    let mut seen_node_ids: BTreeSet<String> = BTreeSet::new();
    let mut output_entity_by_rel_path: BTreeMap<String, String> = BTreeMap::new();

    let software_agent_id = format!("urn:eostage:agent:eostage:{}", options.eostage_version);
    seen_node_ids.insert(software_agent_id.clone());
    graph_nodes.push(json!({
        "@id": software_agent_id,
        "@type": ["prov:Agent", "prov:SoftwareAgent"],
        "eostage:software": "EOStage",
        "eostage:version": options.eostage_version,
        "eostage:pythonVersion": pinned_environment.python_version,
        "eostage:envKind": pinned_environment.kind,
        "eostage:envName": pinned_environment.name,
        "eostage:keyPackages": pinned_environment.key_packages
    }));

    let mut stac_software: BTreeMap<String, Value> = BTreeMap::new();
    stac_software.insert("EOStage".to_owned(), json!(options.eostage_version));
    for entry in entries {
        if !entry.env_fingerprint.python_version.trim().is_empty() {
            stac_software.insert(
                "Python".to_owned(),
                json!(entry.env_fingerprint.python_version),
            );
        }
        for (pkg, ver) in &entry.env_fingerprint.key_packages {
            stac_software.insert(pkg.clone(), json!(ver));
        }
    }

    let mut stac_assets: BTreeMap<String, Value> = BTreeMap::new();
    let mut stac_links: Vec<Value> = Vec::new();
    let mut stac_seen_mounts: BTreeSet<String> = BTreeSet::new();
    let mut lineage_summary_parts: Vec<String> = Vec::new();
    let mut script_expressions: Vec<String> = Vec::new();
    let mut steps: Vec<ReproStep> = Vec::with_capacity(entries.len());

    for (step_idx, entry) in entries.iter().enumerate() {
        let activity_id = format!("urn:eostage:activity:{}", entry.lineage_entry_id);
        let args_json = serde_json::to_string(&entry.args).unwrap_or_else(|_| "[]".to_owned());
        let plan_discriminant = sha256_hex(
            format!(
                "{}\0{}\0{args_json}",
                entry.script.sha256, entry.script.rel_path
            )
            .as_bytes(),
        );
        let plan_id = format!(
            "urn:eostage:plan:{}:{}",
            entry.script.sha256,
            &plan_discriminant[..16]
        );

        if seen_node_ids.insert(plan_id.clone()) {
            graph_nodes.push(json!({
                "@id": plan_id,
                "@type": ["prov:Entity", "prov:Plan"],
                "eostage:scriptRelPath": entry.script.rel_path,
                "eostage:sha256": entry.script.sha256,
                "eostage:args": entry.args
            }));
        }

        let mut used_ids: Vec<String> = vec![plan_id.clone()];
        let mut input_entity_ids: Vec<String> = Vec::new();
        let mut step_mount_aliases: Vec<String> = Vec::new();

        for (in_idx, inp) in entry.inputs.iter().enumerate() {
            let placeholder = mount_env_placeholder(&inp.alias);
            mounts_template.insert(inp.alias.clone(), placeholder.clone());
            step_mount_aliases.push(inp.alias.clone());

            let entity_id = format!(
                "urn:eostage:entity:input:{}:{}:{in_idx}",
                entry.lineage_entry_id, inp.alias
            );
            if seen_node_ids.insert(entity_id.clone()) {
                graph_nodes.push(json!({
                    "@id": entity_id,
                    "@type": "prov:Entity",
                    "eostage:mountAlias": inp.alias,
                    "eostage:mountPlaceholder": placeholder,
                    "eostage:access": inp.access
                }));
            }
            used_ids.push(entity_id.clone());
            input_entity_ids.push(entity_id);

            if stac_seen_mounts.insert(inp.alias.clone()) {
                stac_links.push(json!({
                    "rel": "derived_from",
                    "href": placeholder,
                    "title": format!("mount:{}", inp.alias),
                    "type": "application/octet-stream"
                }));
            }
        }

        // Link to prior outputs if an argument references an earlier output rel_path.
        for arg in &entry.args {
            if let Some(prev_entity_id) = output_entity_by_rel_path.get(arg) {
                if !used_ids.contains(prev_entity_id) {
                    used_ids.push(prev_entity_id.clone());
                }
                if !input_entity_ids.contains(prev_entity_id) {
                    input_entity_ids.push(prev_entity_id.clone());
                }
            }
        }

        if seen_node_ids.insert(activity_id.clone()) {
            graph_nodes.push(json!({
                "@id": activity_id,
                "@type": "prov:Activity",
                "prov:startedAtTime": {
                    "@value": entry.timestamp_utc,
                    "@type": "xsd:dateTime"
                },
                "prov:wasAssociatedWith": { "@id": software_agent_id },
                "prov:used": used_ids.iter().map(|id| json!({ "@id": id })).collect::<Vec<_>>(),
                "eostage:runId": entry.run_id,
                "eostage:targetId": entry.target_id,
                "eostage:exitCode": entry.exit_code,
                "eostage:durationMs": entry.duration_ms
            }));
        }

        let mut expected_outputs = Vec::with_capacity(entry.outputs.len());
        for out in &entry.outputs {
            let normalized_rel =
                validate_confined_rel_path(&out.rel_path, "output.rel_path")?.join("/");
            let path_discriminant = sha256_hex(normalized_rel.as_bytes());
            let out_entity_id = format!(
                "urn:eostage:entity:output:{}:{}:{}",
                entry.lineage_entry_id,
                out.sha256,
                &path_discriminant[..16]
            );
            output_entity_by_rel_path.insert(normalized_rel.clone(), out_entity_id.clone());
            if normalized_rel != out.rel_path {
                output_entity_by_rel_path.insert(out.rel_path.clone(), out_entity_id.clone());
            }

            let derived_from: Vec<Value> = if input_entity_ids.is_empty() {
                vec![json!({ "@id": plan_id })]
            } else {
                input_entity_ids
                    .iter()
                    .map(|id| json!({ "@id": id }))
                    .collect()
            };

            let strategy = out
                .fingerprint_strategy
                .unwrap_or(FingerprintStrategy::Sha256Full);

            if seen_node_ids.insert(out_entity_id.clone()) {
                graph_nodes.push(json!({
                    "@id": out_entity_id,
                    "@type": "prov:Entity",
                    "eostage:relPath": out.rel_path,
                    "eostage:sha256": out.sha256,
                    "eostage:fingerprintStrategy": strategy.as_str(),
                    "eostage:sizeBytes": out.size_bytes,
                    "eostage:crs": out.crs,
                    "eostage:validFraction": out.valid_fraction,
                    "prov:wasGeneratedBy": { "@id": activity_id },
                    "prov:wasDerivedFrom": derived_from
                }));
            }

            let base_key = out
                .rel_path
                .replace(['/', '\\', ' '], "_")
                .trim_matches('_')
                .to_owned();
            let base_key = if base_key.is_empty() {
                format!("output_{}", step_idx + 1)
            } else {
                base_key
            };
            let asset_key = if !stac_assets.contains_key(&base_key) {
                base_key
            } else {
                let mut candidate = format!("{base_key}_step{}", step_idx + 1);
                let mut dup = 2usize;
                while stac_assets.contains_key(&candidate) {
                    candidate = format!("{base_key}_step{}_{dup}", step_idx + 1);
                    dup += 1;
                }
                candidate
            };
            let mut asset_obj = serde_json::Map::new();
            asset_obj.insert("href".to_owned(), json!(out.rel_path));
            asset_obj.insert("roles".to_owned(), json!(["data"]));
            asset_obj.insert("file:size".to_owned(), json!(out.size_bytes));
            if strategy == FingerprintStrategy::Sha256Full {
                asset_obj.insert(
                    "file:checksum".to_owned(),
                    json!(format!("sha256:{}", out.sha256)),
                );
            } else {
                asset_obj.insert(
                    "eostage:fingerprintStrategy".to_owned(),
                    json!(strategy.as_str()),
                );
                asset_obj.insert("eostage:fingerprintDigest".to_owned(), json!(out.sha256));
            }
            asset_obj.insert("proj:code".to_owned(), json!(out.crs));
            stac_assets.insert(asset_key, Value::Object(asset_obj));

            expected_outputs.push(ReproOutputExpectation {
                rel_path: out.rel_path.clone(),
                sha256: out.sha256.clone(),
                size_bytes: out.size_bytes,
                fingerprint_strategy: Some(strategy),
                crs: out.crs.clone(),
                valid_fraction: out.valid_fraction,
            });
        }

        lineage_summary_parts.push(format!(
            "step {} ({}): {}",
            step_idx + 1,
            entry.run_id,
            entry.script.rel_path
        ));
        script_expressions.push(entry.script.rel_path.clone());

        steps.push(ReproStep {
            order: step_idx + 1,
            lineage_entry_id: entry.lineage_entry_id.clone(),
            run_id: entry.run_id.clone(),
            timestamp_utc: entry.timestamp_utc.clone(),
            script_rel_path: entry.script.rel_path.clone(),
            script_sha256: entry.script.sha256.clone(),
            args: entry.args.clone(),
            input_mount_aliases: step_mount_aliases,
            env_fingerprint: entry.env_fingerprint.clone(),
            expected_outputs,
        });
    }

    let prov_jsonld = json!({
        "@context": {
            "prov": "http://www.w3.org/ns/prov#",
            "xsd": "http://www.w3.org/2001/XMLSchema#",
            "eostage": "urn:eostage:provenance#"
        },
        "@graph": graph_nodes
    });

    let stac_processing = json!({
        "stac_extensions": [STAC_PROCESSING_EXTENSION_URI],
        "properties": {
            "processing:level": options.processing_level,
            "processing:lineage": lineage_summary_parts.join(" -> "),
            "processing:software": stac_software,
            "processing:expression": {
                "format": "python",
                "expression": script_expressions.join(" && ")
            }
        },
        "assets": stac_assets,
        "links": stac_links
    });

    let repro_manifest = StandaloneReproManifest {
        schema_version: 1,
        workspace_id,
        filtered_run_id: options.run_id.clone(),
        entries_count: steps.len(),
        proj_network: "OFF".to_owned(),
        mounts_template,
        pinned_environment,
        steps,
    };

    let reproduce_py = build_standalone_reproduce_py(&repro_manifest);
    let reproduce_sh = build_standalone_reproduce_sh(&repro_manifest);

    Ok(LineageExportBundle {
        prov_jsonld,
        stac_processing,
        repro_manifest,
        reproduce_py,
        reproduce_sh,
    })
}

fn build_standalone_reproduce_py(manifest: &StandaloneReproManifest) -> String {
    let manifest_json = serde_json::to_string(manifest).unwrap_or_else(|_| "{}".to_owned());
    let manifest_b64 = base64::engine::general_purpose::STANDARD.encode(manifest_json.as_bytes());
    let ws_comment = sanitize_single_line(&manifest.workspace_id);

    let mut out = String::new();
    out.push_str("#!/usr/bin/env python3\n");
    out.push_str("# Zero-EOStage-dependency standalone lineage replay runner.\n");
    out.push_str(&format!("# Workspace: {ws_comment}\n"));
    out.push_str(&format!("# Steps: {}\n\n", manifest.steps.len()));
    out.push_str(
        "import argparse\nimport base64\nimport hashlib\nimport json\nimport os\nimport runpy\nimport struct\nimport sys\nfrom pathlib import Path\n\n",
    );
    out.push_str("FULL_HASH_THRESHOLD_BYTES = 64 * 1024 * 1024\n");
    out.push_str("SAMPLE_WINDOW_BYTES = 1024 * 1024\n");
    out.push_str("SAMPLED_DOMAIN = b\"eostage-sampled-v1\\x00\"\n");
    out.push_str("SAFE_DOMAIN = b\"eostage-safe-manifest-v1\\x00\"\n\n");
    out.push_str(&format!(
        "MANIFEST = json.loads(base64.b64decode(\"{manifest_b64}\").decode(\"utf-8\"))\n\n"
    ));
    out.push_str("def _sha256_file(path: Path) -> str:\n");
    out.push_str("    h = hashlib.sha256()\n");
    out.push_str("    with path.open(\"rb\") as fh:\n");
    out.push_str("        for chunk in iter(lambda: fh.read(65536), b\"\"):\n");
    out.push_str("            h.update(chunk)\n");
    out.push_str("    return h.hexdigest()\n\n");
    out.push_str(
        "def _sampled_sha256_v1(path: Path, window_bytes: int = SAMPLE_WINDOW_BYTES) -> str:\n",
    );
    out.push_str("    size_bytes = path.stat().st_size\n");
    out.push_str("    h = hashlib.sha256()\n");
    out.push_str("    h.update(SAMPLED_DOMAIN)\n");
    out.push_str("    h.update(struct.pack(\"<Q\", size_bytes))\n");
    out.push_str("    read_len = min(size_bytes, window_bytes)\n");
    out.push_str("    if read_len > 0:\n");
    out.push_str("        head_off = 0\n");
    out.push_str("        mid_off = min(size_bytes // 2, max(0, size_bytes - read_len))\n");
    out.push_str("        tail_off = max(0, size_bytes - read_len)\n");
    out.push_str("        with path.open(\"rb\") as fh:\n");
    out.push_str("            for off in (head_off, mid_off, tail_off):\n");
    out.push_str("                fh.seek(off)\n");
    out.push_str("                buf = fh.read(read_len)\n");
    out.push_str("                if len(buf) != read_len:\n");
    out.push_str(
        "                    raise RuntimeError(f\"Short read during sampled hash of {path}\")\n",
    );
    out.push_str("                h.update(buf)\n");
    out.push_str("    return h.hexdigest()\n\n");
    out.push_str("def _safe_manifest_sha256_v1(safe_dir: Path) -> str:\n");
    out.push_str("    manifest_path = safe_dir / \"manifest.safe\"\n");
    out.push_str("    if not manifest_path.is_file() or manifest_path.is_symlink():\n");
    out.push_str("        raise FileNotFoundError(f\"Missing manifest.safe in {safe_dir}\")\n");
    out.push_str("    entries = {}\n");
    out.push_str("    for root, dirs, files in os.walk(safe_dir, followlinks=False):\n");
    out.push_str("        root_p = Path(root)\n");
    out.push_str("        for name in sorted(dirs):\n");
    out.push_str("            if (root_p / name).is_symlink():\n");
    out.push_str(
        "                raise RuntimeError(f\"Forbidden symlink in SAFE dir: {root_p / name}\")\n",
    );
    out.push_str("        for name in sorted(files):\n");
    out.push_str("            child = root_p / name\n");
    out.push_str("            if child.is_symlink():\n");
    out.push_str(
        "                raise RuntimeError(f\"Forbidden symlink in SAFE dir: {child}\")\n",
    );
    out.push_str("            rel = child.relative_to(safe_dir).as_posix()\n");
    out.push_str("            entries[rel] = (child, child.stat().st_size)\n");
    out.push_str("    h = hashlib.sha256()\n");
    out.push_str("    h.update(SAFE_DOMAIN)\n");
    out.push_str("    h.update(_sha256_file(manifest_path).encode(\"utf-8\"))\n");
    out.push_str("    h.update(b\"\\x00\")\n");
    out.push_str("    for rel in sorted(entries):\n");
    out.push_str("        child, sz = entries[rel]\n");
    out.push_str("        h.update(rel.encode(\"utf-8\"))\n");
    out.push_str("        h.update(b\"\\x00\")\n");
    out.push_str("        h.update(struct.pack(\"<Q\", sz))\n");
    out.push_str("        lower = rel.lower()\n");
    out.push_str("        if lower.startswith(\"annotation/\") and lower.endswith(\".xml\"):\n");
    out.push_str("            h.update(b\"xml:\")\n");
    out.push_str("            h.update(_sha256_file(child).encode(\"utf-8\"))\n");
    out.push_str("        elif lower.startswith(\"measurement/\") and (lower.endswith(\".tiff\") or lower.endswith(\".tif\")):\n");
    out.push_str("            if sz <= FULL_HASH_THRESHOLD_BYTES:\n");
    out.push_str("                strat, dig = \"sha256_full\", _sha256_file(child)\n");
    out.push_str("            else:\n");
    out.push_str("                strat, dig = \"sampled_sha256_v1\", _sampled_sha256_v1(child)\n");
    out.push_str("            h.update(f\"meas:{strat}:{dig}\".encode(\"utf-8\"))\n");
    out.push_str("        h.update(b\"\\x00\")\n");
    out.push_str("    return h.hexdigest()\n\n");
    out.push_str("def _verify_output(out_path: Path, exp: dict) -> None:\n");
    out.push_str("    strategy = exp.get(\"fingerprint_strategy\") or \"sha256_full\"\n");
    out.push_str("    if strategy == \"safe_manifest_sha256_v1\":\n");
    out.push_str("        if not out_path.is_dir():\n");
    out.push_str("            raise FileNotFoundError(f\"Expected SAFE output directory missing: {out_path}\")\n");
    out.push_str("        actual = _safe_manifest_sha256_v1(out_path)\n");
    out.push_str("    elif strategy == \"sampled_sha256_v1\":\n");
    out.push_str("        if not out_path.is_file():\n");
    out.push_str("            raise FileNotFoundError(f\"Expected output missing: {out_path}\")\n");
    out.push_str("        actual = _sampled_sha256_v1(out_path)\n");
    out.push_str("    elif strategy == \"remote_etag\":\n");
    out.push_str("        return\n");
    out.push_str("    else:\n");
    out.push_str("        if not out_path.is_file():\n");
    out.push_str("            raise FileNotFoundError(f\"Expected output missing: {out_path}\")\n");
    out.push_str("        actual = _sha256_file(out_path)\n");
    out.push_str("    if actual.lower() != exp[\"sha256\"].lower():\n");
    out.push_str("        raise RuntimeError(f\"Output {strategy} mismatch for {out_path}\")\n\n");
    out.push_str("def _resolve_mounts(template: dict) -> dict:\n");
    out.push_str("    resolved = {}\n");
    out.push_str("    for alias, placeholder in template.items():\n");
    out.push_str("        env_key = placeholder.strip(\"${}\")\n");
    out.push_str("        val = os.environ.get(env_key)\n");
    out.push_str("        if val:\n");
    out.push_str("            resolved[alias] = val\n");
    out.push_str("    return resolved\n\n");
    out.push_str("def main() -> None:\n");
    out.push_str("    parser = argparse.ArgumentParser(description=\"Replay lineage steps without EOStage\")\n");
    out.push_str("    parser.add_argument(\"--verify\", action=\"store_true\", help=\"Verify script and output checksums\")\n");
    out.push_str("    args = parser.parse_args()\n");
    out.push_str("    bundle_root = Path.cwd().resolve()\n");
    out.push_str("    os.environ[\"PROJ_NETWORK\"] = \"OFF\"\n");
    out.push_str("    scratch = Path(os.environ.setdefault(\"EOSTAGE_WORKSPACE_SCRATCH\", str((bundle_root / \"scratch\").resolve())))\n");
    out.push_str("    outputs = Path(os.environ.setdefault(\"EOSTAGE_OUTPUTS_DIR\", str((scratch / \"outputs\").resolve())))\n");
    out.push_str("    scratch.mkdir(parents=True, exist_ok=True)\n");
    out.push_str("    outputs.mkdir(parents=True, exist_ok=True)\n");
    out.push_str("    mounts = _resolve_mounts(MANIFEST.get(\"mounts_template\", {}))\n");
    out.push_str("    os.environ.setdefault(\"EOSTAGE_MOUNTS_JSON\", json.dumps(mounts))\n");
    out.push_str("    for step in MANIFEST.get(\"steps\", []):\n");
    out.push_str("        script_path = (bundle_root / step[\"script_rel_path\"]).resolve()\n");
    out.push_str("        if not script_path.is_file():\n");
    out.push_str("            raise FileNotFoundError(f\"Missing script: {script_path}\")\n");
    out.push_str("        if args.verify:\n");
    out.push_str("            actual = _sha256_file(script_path)\n");
    out.push_str("            expected = step[\"script_sha256\"]\n");
    out.push_str("            if actual.lower() != expected.lower():\n");
    out.push_str(
        "                raise RuntimeError(f\"Script SHA-256 mismatch for {script_path}\")\n",
    );
    out.push_str("        sys.argv = [str(script_path), *step.get(\"args\", [])]\n");
    out.push_str("        os.chdir(scratch)\n");
    out.push_str("        try:\n");
    out.push_str("            runpy.run_path(str(script_path), run_name=\"__main__\")\n");
    out.push_str("        except SystemExit as exc:\n");
    out.push_str(
        "            if not (exc.code is None or (isinstance(exc.code, int) and exc.code == 0)):\n",
    );
    out.push_str("                raise\n");
    out.push_str("        finally:\n");
    out.push_str("            os.chdir(bundle_root)\n");
    out.push_str("        if args.verify:\n");
    out.push_str("            for exp in step.get(\"expected_outputs\", []):\n");
    out.push_str("                out_path = bundle_root / exp[\"rel_path\"]\n");
    out.push_str("                _verify_output(out_path, exp)\n\n");
    out.push_str("if __name__ == \"__main__\":\n");
    out.push_str("    main()\n");
    out
}

fn build_standalone_reproduce_sh(manifest: &StandaloneReproManifest) -> String {
    let mounts_json =
        serde_json::to_string(&manifest.mounts_template).unwrap_or_else(|_| "{}".to_owned());
    let mounts_b64 = base64::engine::general_purpose::STANDARD.encode(mounts_json.as_bytes());

    let mut out = String::new();
    out.push_str("#!/usr/bin/env sh\n");
    out.push_str("# Zero-EOStage-dependency standalone POSIX shell replay script.\n");
    out.push_str("set -eu\n");
    out.push_str("BUNDLE_ROOT=\"$(pwd)\"\n");
    out.push_str("export PROJ_NETWORK=OFF\n");
    out.push_str(
        "export EOSTAGE_WORKSPACE_SCRATCH=\"${EOSTAGE_WORKSPACE_SCRATCH:-$BUNDLE_ROOT/scratch}\"\n",
    );
    out.push_str("export EOSTAGE_OUTPUTS_DIR=\"${EOSTAGE_OUTPUTS_DIR:-$EOSTAGE_WORKSPACE_SCRATCH/outputs}\"\n");
    out.push_str("mkdir -p \"$EOSTAGE_WORKSPACE_SCRATCH\" \"$EOSTAGE_OUTPUTS_DIR\"\n");
    for alias in manifest.mounts_template.keys() {
        let safe_alias = sanitize_single_line(alias);
        let var = mount_env_var_name(&safe_alias);
        out.push_str(&format!(
            "# Required external data mount '{safe_alias}': export {var}=/path/to/{safe_alias}\n"
        ));
    }
    out.push_str(&format!(
        "if [ -z \"${{EOSTAGE_MOUNTS_JSON:-}}\" ]; then\n  EOSTAGE_MOUNTS_JSON=\"$(python3 -c 'import base64,json,os; t=json.loads(base64.b64decode(\"{mounts_b64}\").decode()); print(json.dumps({{k: os.environ[v.strip(\"${{}}\")] for k, v in t.items() if v.strip(\"${{}}\") in os.environ and os.environ[v.strip(\"${{}}\")]}}))')\"\n  export EOSTAGE_MOUNTS_JSON\nfi\n"
    ));
    for step in &manifest.steps {
        let mut cmd_parts = vec![
            "python3".to_owned(),
            format!(
                "\"$BUNDLE_ROOT\"/{}",
                shell_single_quote(&step.script_rel_path)
            ),
        ];
        for arg in &step.args {
            cmd_parts.push(shell_single_quote(arg));
        }
        out.push_str("(cd \"$EOSTAGE_WORKSPACE_SCRATCH\" && ");
        out.push_str(&cmd_parts.join(" "));
        out.push_str(")\n");
    }
    out
}

fn is_os_root_symlink(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(path.to_str(), Some("/tmp" | "/var" | "/etc"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

fn ensure_no_symlink_ancestors(path: &Path, label: &str) -> Result<(), LineageExportError> {
    let mut cursor = PathBuf::new();
    let mut comps = path.components().peekable();
    while let Some(comp) = comps.next() {
        cursor.push(comp.as_os_str());
        let is_strict_ancestor = comps.peek().is_some();
        if is_strict_ancestor && is_os_root_symlink(&cursor) {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&cursor) {
            if meta.file_type().is_symlink() {
                return Err(LineageExportError::PathEscape(format!(
                    "{label} traverses forbidden symlink '{}'",
                    cursor.display()
                )));
            }
        }
    }
    Ok(())
}

fn canonicalize_existing_ancestor(path: &Path) -> Result<PathBuf, LineageExportError> {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canon) = fs::canonicalize(cursor) {
            let mut joined = canon;
            for part in tail.iter().rev() {
                joined.push(part);
            }
            return Ok(joined);
        }
        let Some(name) = cursor.file_name() else {
            return Err(LineageExportError::PathEscape(format!(
                "cannot resolve canonical ancestor for '{}'",
                path.display()
            )));
        };
        tail.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            return Err(LineageExportError::PathEscape(format!(
                "cannot resolve canonical ancestor for '{}'",
                path.display()
            )));
        };
        cursor = parent;
        if cursor.as_os_str().is_empty() {
            let cwd = std::env::current_dir()?;
            let mut joined = fs::canonicalize(cwd)?;
            for part in tail.iter().rev() {
                joined.push(part);
            }
            return Ok(joined);
        }
    }
}

fn ensure_confined_dir(
    out_root_canon: &Path,
    rel_parts: &[String],
) -> Result<PathBuf, LineageExportError> {
    let mut cursor = out_root_canon.to_path_buf();
    for part in rel_parts {
        cursor.push(part);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(LineageExportError::PathEscape(format!(
                        "export destination traverses forbidden symlink '{}'",
                        cursor.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(LineageExportError::PathEscape(format!(
                        "export destination component '{}' is not a directory",
                        cursor.display()
                    )));
                }
            }
            Err(_) => {
                fs::create_dir(&cursor)?;
            }
        }
    }
    Ok(cursor)
}

fn write_atomic_no_symlink(target_path: &Path, bytes: &[u8]) -> Result<(), LineageExportError> {
    if let Ok(meta) = fs::symlink_metadata(target_path) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Err(LineageExportError::PathEscape(format!(
                "refusing to overwrite symlink or directory '{}'",
                target_path.display()
            )));
        }
    }
    let parent = target_path.parent().ok_or_else(|| {
        LineageExportError::PathEscape(format!(
            "export target '{}' has no parent directory",
            target_path.display()
        ))
    })?;
    let seq = EXPORT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    let mut fh = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;
    if let Err(err) = fh.write_all(bytes).and_then(|()| fh.sync_all()) {
        drop(fh);
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    drop(fh);
    if let Ok(meta) = fs::symlink_metadata(target_path) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&tmp_path);
            return Err(LineageExportError::PathEscape(format!(
                "refusing to replace symlink '{}'",
                target_path.display()
            )));
        }
    }
    if let Err(err) = fs::rename(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

/// Exports the verified provenance bundle to `out_dir`, copying only
/// SHA-256-verified scripts confined inside `workspace_root` (never copying raw
/// read-only data mounts).
pub fn write_export_bundle_to_dir(
    workspace_root: &Path,
    out_dir: &Path,
    options: &LineageExportOptions,
) -> Result<WrittenExportBundle, LineageExportError> {
    ensure_no_symlink_ancestors(out_dir, "out_dir")?;
    let ws_canon = fs::canonicalize(workspace_root)?;
    let out_canon_pre = canonicalize_existing_ancestor(out_dir)?;
    if out_canon_pre == ws_canon
        || out_canon_pre.starts_with(&ws_canon)
        || ws_canon.starts_with(&out_canon_pre)
    {
        return Err(LineageExportError::PathEscape(
            "out_dir must not overlap or alias workspace_root".into(),
        ));
    }

    let bundle = export_workspace_lineage(workspace_root, options)?;

    fs::create_dir_all(out_dir)?;
    ensure_no_symlink_ancestors(out_dir, "out_dir")?;
    let out_canon = fs::canonicalize(out_dir)?;
    if out_canon == ws_canon || out_canon.starts_with(&ws_canon) || ws_canon.starts_with(&out_canon)
    {
        return Err(LineageExportError::PathEscape(
            "out_dir must not overlap or alias workspace_root".into(),
        ));
    }

    let prov_dir = ensure_confined_dir(&out_canon, &["provenance".to_owned()])?;

    let prov_jsonld_path = prov_dir.join("prov.jsonld");
    let stac_processing_path = prov_dir.join("stac_processing.json");
    let repro_manifest_path = out_canon.join("repro_manifest.json");
    let mounts_example_path = out_canon.join("mounts.example.json");
    let reproduce_py_path = out_canon.join("reproduce.py");
    let reproduce_sh_path = out_canon.join("reproduce.sh");

    write_pretty_json(&prov_jsonld_path, &bundle.prov_jsonld)?;
    write_pretty_json(&stac_processing_path, &bundle.stac_processing)?;
    write_pretty_json(
        &repro_manifest_path,
        &serde_json::to_value(&bundle.repro_manifest)
            .map_err(|e| LineageExportError::Io(e.to_string()))?,
    )?;
    write_pretty_json(
        &mounts_example_path,
        &serde_json::to_value(&bundle.repro_manifest.mounts_template)
            .map_err(|e| LineageExportError::Io(e.to_string()))?,
    )?;
    write_atomic_no_symlink(&reproduce_py_path, bundle.reproduce_py.as_bytes())?;
    write_atomic_no_symlink(&reproduce_sh_path, bundle.reproduce_sh.as_bytes())?;

    let mut copied_scripts = Vec::new();
    let mut seen_scripts = BTreeSet::new();
    for step in &bundle.repro_manifest.steps {
        if !seen_scripts.insert(step.script_rel_path.clone()) {
            continue;
        }
        let parts = validate_confined_rel_path(&step.script_rel_path, "script_rel_path")?;
        let src_path = resolve_confined_existing_file(workspace_root, &parts, "script_rel_path")?;
        let link_meta = fs::symlink_metadata(&src_path)?;
        if link_meta.file_type().is_symlink() || !link_meta.is_file() {
            return Err(LineageExportError::PathEscape(format!(
                "script '{}' is not a regular file",
                step.script_rel_path
            )));
        }
        if link_meta.len() > MAX_COPY_SCRIPT_BYTES {
            return Err(LineageExportError::PathEscape(format!(
                "script '{}' exceeds 2 MiB export limit",
                step.script_rel_path
            )));
        }
        // Single-read TOCTOU-free copy: hash and write from the exact same buffer.
        let fh = File::open(&src_path)?;
        let mut script_bytes = Vec::new();
        fh.take(MAX_COPY_SCRIPT_BYTES.saturating_add(1))
            .read_to_end(&mut script_bytes)?;
        if script_bytes.len() as u64 > MAX_COPY_SCRIPT_BYTES {
            return Err(LineageExportError::PathEscape(format!(
                "script '{}' exceeds 2 MiB export limit",
                step.script_rel_path
            )));
        }
        let actual_sha = sha256_hex(&script_bytes);
        if !actual_sha.eq_ignore_ascii_case(&step.script_sha256) {
            return Err(LineageExportError::ScriptIntegrityMismatch(format!(
                "script '{}' SHA-256 mismatch (expected {}, actual {actual_sha})",
                step.script_rel_path, step.script_sha256
            )));
        }
        let (dir_parts, file_part) = parts.split_at(parts.len().saturating_sub(1));
        let dst_parent = ensure_confined_dir(&out_canon, dir_parts)?;
        let dst_path = dst_parent.join(&file_part[0]);
        write_atomic_no_symlink(&dst_path, &script_bytes)?;
        copied_scripts.push(step.script_rel_path.clone());
    }

    Ok(WrittenExportBundle {
        out_dir: out_canon,
        prov_jsonld_path,
        stac_processing_path,
        repro_manifest_path,
        mounts_example_path,
        reproduce_py_path,
        reproduce_sh_path,
        copied_scripts,
    })
}

fn write_pretty_json(path: &Path, val: &Value) -> Result<(), LineageExportError> {
    let mut bytes =
        serde_json::to_vec_pretty(val).map_err(|e| LineageExportError::Io(e.to_string()))?;
    bytes.push(b'\n');
    write_atomic_no_symlink(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo_compute::{
        append_lineage_entry, sha256_hex, GeoComputeScriptInfo, LineageInput, LineageOutput,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_ws(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-lin-export-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(dir.join(".eostage")).unwrap();
        fs::create_dir_all(dir.join("scripts")).unwrap();
        fs::create_dir_all(dir.join("scratch/outputs")).unwrap();
        dir
    }

    #[test]
    fn prov_o_stac_and_repro_bundle_roundtrip_with_run_filter_and_zero_mount_leak() {
        let ws = temp_ws("roundtrip");
        let raw_mount = temp_ws("raw-tb-mount");
        let huge_stub = raw_mount.join("S1A_IW_SLC_HUGE.zip");
        fs::write(&huge_stub, b"RAW-MOUNT-DO-NOT-BUNDLE").unwrap();

        let s1 = "print('step1')\n";
        let s2 = "print('step2')\n";
        let s1_sha = sha256_hex(s1.as_bytes());
        let s2_sha = sha256_hex(s2.as_bytes());
        fs::write(ws.join("scripts/step1.py"), s1).unwrap();
        fs::write(ws.join("scripts/step2.py"), s2).unwrap();

        let lineage_path = ws.join(".eostage/lineage.jsonl");
        let env = EnvFingerprint {
            kind: "conda".into(),
            name: "geo-sci".into(),
            python_version: "3.11.9".into(),
            key_packages: BTreeMap::from([
                ("rasterio".to_owned(), "1.4.2".to_owned()),
                ("numpy".to_owned(), "2.1.0".to_owned()),
            ]),
        };

        let e1 = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_001".into(),
            run_id: "run_001".into(),
            workspace_id: "ws-sci".into(),
            session_id: Some("sess-1".into()),
            timestamp_utc: "2026-12-25T10:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![LineageInput {
                alias: "raw_s1".into(),
                uri: format!("file://{}", raw_mount.display()),
                access: "read_only_mount".into(),
            }],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/step1.py".into(),
                sha256: s1_sha.clone(),
            },
            args: vec!["--orbit".into(), "113".into()],
            env_fingerprint: env.clone(),
            exit_code: 0,
            duration_ms: 150,
            outputs: vec![LineageOutput {
                rel_path: "scratch/outputs/step1.tif".into(),
                sha256: "1".repeat(64),
                size_bytes: 4096,
                fingerprint_strategy: None,
                valid_fraction: Some(0.95),
                crs: Some("EPSG:32649".into()),
            }],
            prev_entry_sha256: String::new(),
        };
        let e2 = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_002".into(),
            run_id: "run_002".into(),
            workspace_id: "ws-sci".into(),
            session_id: Some("sess-1".into()),
            timestamp_utc: "2026-12-25T10:05:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/step2.py".into(),
                sha256: s2_sha,
            },
            args: vec!["scratch/outputs/step1.tif".into()],
            env_fingerprint: env,
            exit_code: 0,
            duration_ms: 80,
            outputs: vec![LineageOutput {
                rel_path: "scratch/outputs/final.tif".into(),
                sha256: "2".repeat(64),
                size_bytes: 2048,
                fingerprint_strategy: None,
                valid_fraction: Some(0.98),
                crs: Some("EPSG:32649".into()),
            }],
            prev_entry_sha256: String::new(),
        };
        append_lineage_entry(&lineage_path, e1).unwrap();
        append_lineage_entry(&lineage_path, e2).unwrap();

        let bundle = export_workspace_lineage(&ws, &LineageExportOptions::default()).unwrap();

        // 1. Verify W3C PROV-O JSON-LD structure
        let graph = bundle.prov_jsonld["@graph"].as_array().unwrap();
        let has_type = |t: &str| {
            graph.iter().any(|n| match &n["@type"] {
                Value::String(s) => s == t,
                Value::Array(arr) => arr.iter().any(|v| v.as_str() == Some(t)),
                _ => false,
            })
        };
        assert!(has_type("prov:Agent"));
        assert!(has_type("prov:Activity"));
        assert!(has_type("prov:Entity"));
        let prov_str = serde_json::to_string(&bundle.prov_jsonld).unwrap();
        assert!(prov_str.contains("prov:used"));
        assert!(prov_str.contains("prov:wasGeneratedBy"));
        assert!(prov_str.contains("prov:wasDerivedFrom"));
        // Must never leak raw mount path into PROV-O output!
        assert!(!prov_str.contains(&raw_mount.to_string_lossy().to_string()));
        assert!(prov_str.contains("${EOSTAGE_MOUNT_RAW_S1}"));

        // 2. Verify STAC Processing Extension fragment
        assert_eq!(
            bundle.stac_processing["properties"]["processing:level"],
            json!("L2")
        );
        assert!(bundle.stac_processing["properties"]["processing:lineage"]
            .as_str()
            .unwrap()
            .contains("scripts/step1.py"));
        assert_eq!(
            bundle.stac_processing["properties"]["processing:software"]["rasterio"],
            json!("1.4.2")
        );

        // 3. Verify Standalone Reproduction Manifest & runners
        assert_eq!(bundle.repro_manifest.entries_count, 2);
        assert_eq!(
            bundle
                .repro_manifest
                .mounts_template
                .get("raw_s1")
                .map(String::as_str),
            Some("${EOSTAGE_MOUNT_RAW_S1}")
        );
        assert!(bundle.reproduce_py.contains("#!/usr/bin/env python3"));
        assert!(bundle.reproduce_py.contains("PROJ_NETWORK"));
        assert!(bundle.reproduce_py.contains("_sampled_sha256_v1"));
        assert!(bundle.reproduce_py.contains("os.chdir(scratch)"));
        assert!(!bundle.reproduce_py.contains("import eostage"));
        assert!(bundle.reproduce_sh.contains("export PROJ_NETWORK=OFF"));
        assert!(bundle.reproduce_sh.contains("export EOSTAGE_MOUNTS_JSON"));
        assert!(bundle
            .reproduce_sh
            .contains("(cd \"$EOSTAGE_WORKSPACE_SCRATCH\" && python3 \"$BUNDLE_ROOT\"/'scripts/step1.py' '--orbit' '113')"));

        // 4. Optional run_id filter
        let filtered = export_workspace_lineage(
            &ws,
            &LineageExportOptions {
                run_id: Some("run_001".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(filtered.repro_manifest.entries_count, 1);
        assert_eq!(filtered.repro_manifest.steps[0].run_id, "run_001");

        // 5. Write bundle to disk: scripts copied & verified, raw TB mount NEVER bundled
        let out_dir = temp_ws("out-bundle");
        let written =
            write_export_bundle_to_dir(&ws, &out_dir, &LineageExportOptions::default()).unwrap();
        assert!(written.prov_jsonld_path.is_file());
        assert!(written.stac_processing_path.is_file());
        assert!(written.repro_manifest_path.is_file());
        assert!(written.mounts_example_path.is_file());
        assert!(written.reproduce_py_path.is_file());
        assert!(written.reproduce_sh_path.is_file());
        assert_eq!(written.copied_scripts.len(), 2);
        assert!(!out_dir.join("S1A_IW_SLC_HUGE.zip").exists());

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&raw_mount);
        let _ = fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn rejects_path_escape_tampered_chain_and_symlink_escape() {
        let ws = temp_ws("escape");
        let lineage_path = ws.join(".eostage/lineage.jsonl");

        // 1. Path traversal in script.rel_path rejected
        let bad_entry = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_bad".into(),
            run_id: "run_bad".into(),
            workspace_id: "ws-bad".into(),
            session_id: None,
            timestamp_utc: "2026-12-25T10:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "../outside_secret.py".into(),
                sha256: "a".repeat(64),
            },
            args: vec![],
            env_fingerprint: EnvFingerprint::default(),
            exit_code: 0,
            duration_ms: 10,
            outputs: vec![],
            prev_entry_sha256: String::new(),
        };
        append_lineage_entry(&lineage_path, bad_entry).unwrap();
        let err = export_workspace_lineage(&ws, &LineageExportOptions::default()).unwrap_err();
        assert!(matches!(err, LineageExportError::PathEscape(_)), "{err:?}");

        // 2. Output path traversal rejected in pure export_entries_to_bundle
        let bad_out = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_bad_out".into(),
            run_id: "run_bad_out".into(),
            workspace_id: "ws-bad".into(),
            session_id: None,
            timestamp_utc: "2026-12-25T10:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/ok.py".into(),
                sha256: "a".repeat(64),
            },
            args: vec![],
            env_fingerprint: EnvFingerprint::default(),
            exit_code: 0,
            duration_ms: 10,
            outputs: vec![LineageOutput {
                rel_path: "../../etc/passwd".into(),
                sha256: "b".repeat(64),
                size_bytes: 10,
                fingerprint_strategy: None,
                valid_fraction: None,
                crs: None,
            }],
            prev_entry_sha256: String::new(),
        };
        let out_err =
            export_entries_to_bundle(&[bad_out], &LineageExportOptions::default()).unwrap_err();
        assert!(
            matches!(out_err, LineageExportError::PathEscape(_)),
            "{out_err:?}"
        );

        // 3. Tampered lineage.jsonl rejected fail-closed
        fs::write(&lineage_path, "{\"tampered\":true}\n").unwrap();
        let corrupt = export_workspace_lineage(&ws, &LineageExportOptions::default()).unwrap_err();
        assert!(
            matches!(corrupt, LineageExportError::ChainCorrupt(_)),
            "{corrupt:?}"
        );

        // 4. Symlink escape on .eostage directory rejected
        #[cfg(unix)]
        {
            let ext = temp_ws("ext-dot");
            let sym_ws = temp_ws("sym-ws");
            let _ = fs::remove_dir_all(sym_ws.join(".eostage"));
            std::os::unix::fs::symlink(ext.join(".eostage"), sym_ws.join(".eostage")).unwrap();
            let sym_err =
                export_workspace_lineage(&sym_ws, &LineageExportOptions::default()).unwrap_err();
            assert!(
                matches!(sym_err, LineageExportError::PathEscape(_)),
                "{sym_err:?}"
            );
            let _ = fs::remove_dir_all(&ext);
            let _ = fs::remove_dir_all(&sym_ws);
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn rejects_shell_injection_alias_overlapping_out_dir_and_symlink_out_dir() {
        let ws = temp_ws("p0-hardening");
        let s1 = "print('keep-intact')\n";
        let s1_sha = sha256_hex(s1.as_bytes());
        fs::write(ws.join("scripts/step1.py"), s1).unwrap();

        // 1. Shell-injection mount alias rejected
        let bad_alias_entry = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_inj".into(),
            run_id: "run_inj".into(),
            workspace_id: "ws-inj".into(),
            session_id: None,
            timestamp_utc: "2026-12-25T10:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![LineageInput {
                alias: "raw\nrm -rf / #".into(),
                uri: "file:///data".into(),
                access: "read_only_mount".into(),
            }],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/step1.py".into(),
                sha256: s1_sha.clone(),
            },
            args: vec![],
            env_fingerprint: EnvFingerprint::default(),
            exit_code: 0,
            duration_ms: 10,
            outputs: vec![],
            prev_entry_sha256: String::new(),
        };
        let inj_err =
            export_entries_to_bundle(&[bad_alias_entry], &LineageExportOptions::default())
                .unwrap_err();
        assert!(matches!(inj_err, LineageExportError::PathEscape(_)));

        // 2. Write valid lineage and reject out_dir == workspace_root (no self-truncation!)
        let good_entry = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_ok".into(),
            run_id: "run_ok".into(),
            workspace_id: "ws-ok".into(),
            session_id: None,
            timestamp_utc: "2026-12-25T10:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/step1.py".into(),
                sha256: s1_sha,
            },
            args: vec![],
            env_fingerprint: EnvFingerprint::default(),
            exit_code: 0,
            duration_ms: 10,
            outputs: vec![],
            prev_entry_sha256: String::new(),
        };
        append_lineage_entry(&ws.join(".eostage/lineage.jsonl"), good_entry).unwrap();

        let overlap_err =
            write_export_bundle_to_dir(&ws, &ws, &LineageExportOptions::default()).unwrap_err();
        assert!(matches!(overlap_err, LineageExportError::PathEscape(_)));
        assert_eq!(fs::read_to_string(ws.join("scripts/step1.py")).unwrap(), s1);

        let sub_overlap_err =
            write_export_bundle_to_dir(&ws, &ws.join("exports"), &LineageExportOptions::default())
                .unwrap_err();
        assert!(matches!(sub_overlap_err, LineageExportError::PathEscape(_)));

        // 3. Reject symlink out_dir
        #[cfg(unix)]
        {
            let real_out = temp_ws("real-out");
            let sym_out = std::env::temp_dir().join(format!(
                "eostage-sym-out-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::os::unix::fs::symlink(&real_out, &sym_out).unwrap();
            let sym_err =
                write_export_bundle_to_dir(&ws, &sym_out, &LineageExportOptions::default())
                    .unwrap_err();
            assert!(
                matches!(&sym_err, LineageExportError::PathEscape(msg) if msg.contains("eostage-sym-out")),
                "expected sym_out rejection, got {sym_err:?}"
            );
            let _ = fs::remove_file(&sym_out);
            let _ = fs::remove_dir_all(&real_out);
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn preserves_sampled_strategy_and_deduplicates_multistep_prov_and_stac_correctly() {
        let sha = sha256_hex(b"print('shared')\n");
        let e1 = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_m1".into(),
            run_id: "run_m1".into(),
            workspace_id: "ws-multi".into(),
            session_id: None,
            timestamp_utc: "2026-12-25T10:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/run.py".into(),
                sha256: sha.clone(),
            },
            args: vec!["--tile".into(), "A".into()],
            env_fingerprint: EnvFingerprint {
                kind: "conda".into(),
                name: "env1".into(),
                python_version: "3.11.9".into(),
                key_packages: BTreeMap::from([("rasterio".to_owned(), "1.4.2".to_owned())]),
            },
            exit_code: 0,
            duration_ms: 100,
            outputs: vec![LineageOutput {
                rel_path: "scratch/outputs/mosaic.tif".into(),
                sha256: "a".repeat(64),
                size_bytes: 128 * 1024 * 1024,
                fingerprint_strategy: Some(FingerprintStrategy::SampledSha256V1),
                valid_fraction: Some(0.9),
                crs: Some("EPSG:32649".into()),
            }],
            prev_entry_sha256: String::new(),
        };
        let e2 = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_m2".into(),
            run_id: "run_m2".into(),
            workspace_id: "ws-multi".into(),
            session_id: None,
            timestamp_utc: "2026-12-25T10:05:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/run.py".into(),
                sha256: sha,
            },
            args: vec!["--tile".into(), "B".into()],
            env_fingerprint: EnvFingerprint {
                kind: "conda".into(),
                name: "env2".into(),
                python_version: "3.11.9".into(),
                key_packages: BTreeMap::from([("scipy".to_owned(), "1.14.0".to_owned())]),
            },
            exit_code: 0,
            duration_ms: 110,
            outputs: vec![LineageOutput {
                rel_path: "scratch/outputs/mosaic.tif".into(),
                sha256: "b".repeat(64),
                size_bytes: 4096,
                fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                valid_fraction: Some(0.95),
                crs: Some("EPSG:32649".into()),
            }],
            prev_entry_sha256: String::new(),
        };

        let bundle = export_entries_to_bundle(&[e1, e2], &LineageExportOptions::default()).unwrap();

        // 1. Distinct prov:Plan nodes for same script with different args
        let graph = bundle.prov_jsonld["@graph"].as_array().unwrap();
        let plans: Vec<&Value> = graph
            .iter()
            .filter(|n| {
                n["@type"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("prov:Plan")))
            })
            .collect();
        assert_eq!(plans.len(), 2);
        assert_ne!(plans[0]["@id"], plans[1]["@id"]);

        // 2. Distinct stac_assets keys for overwritten output rel_path, and sampled digest not mislabeled
        let assets = bundle.stac_processing["assets"].as_object().unwrap();
        assert_eq!(assets.len(), 2);
        let first_asset = assets.get("scratch_outputs_mosaic.tif").unwrap();
        assert!(first_asset.get("file:checksum").is_none());
        assert_eq!(
            first_asset["eostage:fingerprintStrategy"],
            json!("sampled_sha256_v1")
        );
        let second_asset = assets.get("scratch_outputs_mosaic.tif_step2").unwrap();
        assert_eq!(
            second_asset["file:checksum"],
            json!(format!("sha256:{}", "b".repeat(64)))
        );

        // 3. processing:software aggregates packages across all steps
        let software = bundle.stac_processing["properties"]["processing:software"]
            .as_object()
            .unwrap();
        assert_eq!(software.get("rasterio"), Some(&json!("1.4.2")));
        assert_eq!(software.get("scipy"), Some(&json!("1.14.0")));

        // 4. repro_manifest preserves fingerprint_strategy on expected_outputs
        assert_eq!(
            bundle.repro_manifest.steps[0].expected_outputs[0].fingerprint_strategy,
            Some(FingerprintStrategy::SampledSha256V1)
        );
        assert_eq!(
            bundle.repro_manifest.steps[1].expected_outputs[0].fingerprint_strategy,
            Some(FingerprintStrategy::Sha256Full)
        );
    }

    #[test]
    fn prov_o_emits_distinct_entities_for_identical_digest_outputs_with_different_paths() {
        let shared_digest = "c".repeat(64);
        let s1_sha = sha256_hex(b"print('dup')\n");
        let s2_sha = sha256_hex(b"print('consume')\n");
        let e1 = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_dup_1".into(),
            run_id: "run_dup_1".into(),
            workspace_id: "ws-dup".into(),
            session_id: None,
            timestamp_utc: "2026-12-25T11:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/dup.py".into(),
                sha256: s1_sha,
            },
            args: vec![],
            env_fingerprint: EnvFingerprint::default(),
            exit_code: 0,
            duration_ms: 25,
            outputs: vec![
                LineageOutput {
                    rel_path: "scratch/outputs/copy_a.tif".into(),
                    sha256: shared_digest.clone(),
                    size_bytes: 1024,
                    fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                    valid_fraction: Some(1.0),
                    crs: Some("EPSG:32649".into()),
                },
                LineageOutput {
                    rel_path: "scratch/outputs/copy_b.tif".into(),
                    sha256: shared_digest.clone(),
                    size_bytes: 1024,
                    fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                    valid_fraction: Some(1.0),
                    crs: Some("EPSG:32649".into()),
                },
            ],
            prev_entry_sha256: String::new(),
        };
        let e2 = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin_dup_2".into(),
            run_id: "run_dup_2".into(),
            workspace_id: "ws-dup".into(),
            session_id: None,
            timestamp_utc: "2026-12-25T11:01:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/consume.py".into(),
                sha256: s2_sha,
            },
            args: vec!["scratch/outputs/copy_b.tif".into()],
            env_fingerprint: EnvFingerprint::default(),
            exit_code: 0,
            duration_ms: 15,
            outputs: vec![LineageOutput {
                rel_path: "scratch/outputs/downstream.tif".into(),
                sha256: "d".repeat(64),
                size_bytes: 512,
                fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                valid_fraction: Some(1.0),
                crs: Some("EPSG:32649".into()),
            }],
            prev_entry_sha256: String::new(),
        };

        let bundle = export_entries_to_bundle(&[e1, e2], &LineageExportOptions::default()).unwrap();
        let graph = bundle.prov_jsonld["@graph"].as_array().unwrap();

        let step1_outputs: Vec<&Value> = graph
            .iter()
            .filter(|n| {
                n["prov:wasGeneratedBy"]["@id"].as_str() == Some("urn:eostage:activity:lin_dup_1")
            })
            .collect();
        assert_eq!(
            step1_outputs.len(),
            2,
            "identical-digest outputs at distinct rel_paths must emit two distinct prov:Entity nodes"
        );
        let entity_a = step1_outputs
            .iter()
            .find(|n| n["eostage:relPath"].as_str() == Some("scratch/outputs/copy_a.tif"))
            .expect("copy_a entity present");
        let entity_b = step1_outputs
            .iter()
            .find(|n| n["eostage:relPath"].as_str() == Some("scratch/outputs/copy_b.tif"))
            .expect("copy_b entity present");
        let id_a = entity_a["@id"].as_str().unwrap();
        let id_b = entity_b["@id"].as_str().unwrap();
        assert_ne!(id_a, id_b);
        assert_eq!(
            entity_a["eostage:sha256"].as_str(),
            Some(shared_digest.as_str())
        );
        assert_eq!(
            entity_b["eostage:sha256"].as_str(),
            Some(shared_digest.as_str())
        );

        // Downstream step referencing copy_b.tif must link specifically to entity_b, not entity_a.
        let step2_activity = graph
            .iter()
            .find(|n| n["@id"].as_str() == Some("urn:eostage:activity:lin_dup_2"))
            .expect("step 2 activity present");
        let used_ids: Vec<&str> = step2_activity["prov:used"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["@id"].as_str())
            .collect();
        assert!(used_ids.contains(&id_b), "used_ids={used_ids:?}");
        assert!(!used_ids.contains(&id_a), "used_ids={used_ids:?}");

        let downstream_entity = graph
            .iter()
            .find(|n| n["eostage:relPath"].as_str() == Some("scratch/outputs/downstream.tif"))
            .expect("downstream entity present");
        let derived_ids: Vec<&str> = downstream_entity["prov:wasDerivedFrom"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["@id"].as_str())
            .collect();
        assert!(derived_ids.contains(&id_b), "derived_ids={derived_ids:?}");
        assert!(!derived_ids.contains(&id_a), "derived_ids={derived_ids:?}");
    }

    #[test]
    fn replay_runner_continues_after_sys_exit_zero_and_fails_on_nonzero_exit() {
        let python_bin = ["python3", "python"].into_iter().find(|bin| {
            std::process::Command::new(bin)
                .arg("--version")
                .output()
                .is_ok_and(|out| out.status.success())
        });
        let Some(python_bin) = python_bin else {
            return;
        };

        let ws = temp_ws("sys-exit-replay");
        let s1 = "import os, sys\nwith open(os.path.join(os.environ['EOSTAGE_OUTPUTS_DIR'], 'step1.txt'), 'w', encoding='utf-8') as fh:\n    fh.write('step1-ok')\nsys.exit(0)\n";
        let s2 = "import os\nwith open(os.path.join(os.environ['EOSTAGE_OUTPUTS_DIR'], 'step1.txt'), 'r', encoding='utf-8') as fh:\n    prev = fh.read()\nwith open(os.path.join(os.environ['EOSTAGE_OUTPUTS_DIR'], 'step2.txt'), 'w', encoding='utf-8') as fh:\n    fh.write(prev + '+step2-ok')\nraise SystemExit()\n";
        let s1_sha = sha256_hex(s1.as_bytes());
        let s2_sha = sha256_hex(s2.as_bytes());
        fs::write(ws.join("scripts/step1.py"), s1).unwrap();
        fs::write(ws.join("scripts/step2.py"), s2).unwrap();

        let out1_sha = sha256_hex(b"step1-ok");
        let out2_sha = sha256_hex(b"step1-ok+step2-ok");
        let lineage_path = ws.join(".eostage/lineage.jsonl");
        append_lineage_entry(
            &lineage_path,
            LineageEntry {
                schema_version: 1,
                lineage_entry_id: "lin_exit_1".into(),
                run_id: "run_exit_1".into(),
                workspace_id: "ws-exit".into(),
                session_id: None,
                timestamp_utc: "2026-12-25T12:00:00Z".into(),
                target_id: "local".into(),
                inputs: vec![],
                script: GeoComputeScriptInfo {
                    rel_path: "scripts/step1.py".into(),
                    sha256: s1_sha,
                },
                args: vec![],
                env_fingerprint: EnvFingerprint::default(),
                exit_code: 0,
                duration_ms: 10,
                outputs: vec![LineageOutput {
                    rel_path: "scratch/outputs/step1.txt".into(),
                    sha256: out1_sha,
                    size_bytes: 8,
                    fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                    valid_fraction: None,
                    crs: None,
                }],
                prev_entry_sha256: String::new(),
            },
        )
        .unwrap();
        append_lineage_entry(
            &lineage_path,
            LineageEntry {
                schema_version: 1,
                lineage_entry_id: "lin_exit_2".into(),
                run_id: "run_exit_2".into(),
                workspace_id: "ws-exit".into(),
                session_id: None,
                timestamp_utc: "2026-12-25T12:01:00Z".into(),
                target_id: "local".into(),
                inputs: vec![],
                script: GeoComputeScriptInfo {
                    rel_path: "scripts/step2.py".into(),
                    sha256: s2_sha,
                },
                args: vec![],
                env_fingerprint: EnvFingerprint::default(),
                exit_code: 0,
                duration_ms: 10,
                outputs: vec![LineageOutput {
                    rel_path: "scratch/outputs/step2.txt".into(),
                    sha256: out2_sha,
                    size_bytes: 17,
                    fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                    valid_fraction: None,
                    crs: None,
                }],
                prev_entry_sha256: String::new(),
            },
        )
        .unwrap();

        let out_dir = temp_ws("sys-exit-out");
        let written =
            write_export_bundle_to_dir(&ws, &out_dir, &LineageExportOptions::default()).unwrap();

        // 1. Both steps run and pass --verify even though step 1 calls sys.exit(0) and step 2 raises SystemExit().
        let run_ok = std::process::Command::new(python_bin)
            .arg(&written.reproduce_py_path)
            .arg("--verify")
            .current_dir(&written.out_dir)
            .output()
            .expect("reproduce.py executes");
        assert!(
            run_ok.status.success(),
            "expected success, stdout={}, stderr={}",
            String::from_utf8_lossy(&run_ok.stdout),
            String::from_utf8_lossy(&run_ok.stderr)
        );
        assert_eq!(
            fs::read_to_string(written.out_dir.join("scratch/outputs/step1.txt")).unwrap(),
            "step1-ok"
        );
        assert_eq!(
            fs::read_to_string(written.out_dir.join("scratch/outputs/step2.txt")).unwrap(),
            "step1-ok+step2-ok"
        );

        // 2. Verify step 1 output verification actually runs after sys.exit(0): mismatch must fail.
        let ws_mismatch = temp_ws("sys-exit-mismatch");
        let bad_s1 = "import os, sys\nwith open(os.path.join(os.environ['EOSTAGE_OUTPUTS_DIR'], 'step1.txt'), 'w', encoding='utf-8') as fh:\n    fh.write('wrong-content')\nsys.exit(0)\n";
        fs::write(ws_mismatch.join("scripts/step1.py"), bad_s1).unwrap();
        append_lineage_entry(
            &ws_mismatch.join(".eostage/lineage.jsonl"),
            LineageEntry {
                schema_version: 1,
                lineage_entry_id: "lin_mis_1".into(),
                run_id: "run_mis_1".into(),
                workspace_id: "ws-mis".into(),
                session_id: None,
                timestamp_utc: "2026-12-25T12:02:00Z".into(),
                target_id: "local".into(),
                inputs: vec![],
                script: GeoComputeScriptInfo {
                    rel_path: "scripts/step1.py".into(),
                    sha256: sha256_hex(bad_s1.as_bytes()),
                },
                args: vec![],
                env_fingerprint: EnvFingerprint::default(),
                exit_code: 0,
                duration_ms: 10,
                outputs: vec![LineageOutput {
                    rel_path: "scratch/outputs/step1.txt".into(),
                    sha256: sha256_hex(b"expected-content"),
                    size_bytes: 16,
                    fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
                    valid_fraction: None,
                    crs: None,
                }],
                prev_entry_sha256: String::new(),
            },
        )
        .unwrap();
        let out_mismatch = temp_ws("sys-exit-mismatch-out");
        let written_mismatch = write_export_bundle_to_dir(
            &ws_mismatch,
            &out_mismatch,
            &LineageExportOptions::default(),
        )
        .unwrap();
        let run_mismatch = std::process::Command::new(python_bin)
            .arg(&written_mismatch.reproduce_py_path)
            .arg("--verify")
            .current_dir(&written_mismatch.out_dir)
            .output()
            .expect("mismatch reproduce.py executes");
        assert!(
            !run_mismatch.status.success(),
            "output digest mismatch after sys.exit(0) must fail --verify"
        );

        // 3. Non-zero int and string SystemExit values must fail and abort subsequent steps.
        for (tag, exit_stmt, expected_code) in [
            ("nonzero-int", "import sys\nsys.exit(3)\n", Some(3)),
            (
                "string-msg",
                "import sys\nsys.exit('step1 failed')\n",
                Some(1),
            ),
        ] {
            let ws_fail = temp_ws(tag);
            let step2_marker = "import os\nwith open(os.path.join(os.environ['EOSTAGE_OUTPUTS_DIR'], 'should_not_run.txt'), 'w', encoding='utf-8') as fh:\n    fh.write('ran')\n";
            fs::write(ws_fail.join("scripts/fail1.py"), exit_stmt).unwrap();
            fs::write(ws_fail.join("scripts/never2.py"), step2_marker).unwrap();
            let lp = ws_fail.join(".eostage/lineage.jsonl");
            append_lineage_entry(
                &lp,
                LineageEntry {
                    schema_version: 1,
                    lineage_entry_id: format!("lin_{tag}_1"),
                    run_id: format!("run_{tag}_1"),
                    workspace_id: "ws-fail".into(),
                    session_id: None,
                    timestamp_utc: "2026-12-25T12:03:00Z".into(),
                    target_id: "local".into(),
                    inputs: vec![],
                    script: GeoComputeScriptInfo {
                        rel_path: "scripts/fail1.py".into(),
                        sha256: sha256_hex(exit_stmt.as_bytes()),
                    },
                    args: vec![],
                    env_fingerprint: EnvFingerprint::default(),
                    exit_code: 0,
                    duration_ms: 10,
                    outputs: vec![],
                    prev_entry_sha256: String::new(),
                },
            )
            .unwrap();
            append_lineage_entry(
                &lp,
                LineageEntry {
                    schema_version: 1,
                    lineage_entry_id: format!("lin_{tag}_2"),
                    run_id: format!("run_{tag}_2"),
                    workspace_id: "ws-fail".into(),
                    session_id: None,
                    timestamp_utc: "2026-12-25T12:04:00Z".into(),
                    target_id: "local".into(),
                    inputs: vec![],
                    script: GeoComputeScriptInfo {
                        rel_path: "scripts/never2.py".into(),
                        sha256: sha256_hex(step2_marker.as_bytes()),
                    },
                    args: vec![],
                    env_fingerprint: EnvFingerprint::default(),
                    exit_code: 0,
                    duration_ms: 10,
                    outputs: vec![],
                    prev_entry_sha256: String::new(),
                },
            )
            .unwrap();
            let out_fail = temp_ws(&format!("{tag}-out"));
            let written_fail =
                write_export_bundle_to_dir(&ws_fail, &out_fail, &LineageExportOptions::default())
                    .unwrap();
            let res = std::process::Command::new(python_bin)
                .arg(&written_fail.reproduce_py_path)
                .current_dir(&written_fail.out_dir)
                .output()
                .expect("failing reproduce.py executes");
            assert_eq!(res.status.code(), expected_code, "tag={tag}");
            assert!(
                !written_fail
                    .out_dir
                    .join("scratch/outputs/should_not_run.txt")
                    .exists(),
                "step 2 must not execute after non-zero exit for {tag}"
            );
            let _ = fs::remove_dir_all(&ws_fail);
            let _ = fs::remove_dir_all(&out_fail);
        }

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&out_dir);
        let _ = fs::remove_dir_all(&ws_mismatch);
        let _ = fs::remove_dir_all(&out_mismatch);
    }
}
