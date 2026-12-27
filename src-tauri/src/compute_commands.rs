//! Strictly read-only, workspace-confined Tauri IPC commands for inspecting
//! `geo_compute` run manifests, hash-chained `lineage.jsonl`, quicklook PNG
//! thumbnails, and standalone zero-EOStage-dependency Python reproduction scripts.

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use insar_agent::geo_compute::{verify_lineage_chain, LineageEntry};
use insar_agent::session::StoreAccess;
use insar_agent::TaskStore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{Manager, WebviewWindow};

use crate::agent::{agent_error, AgentHostState};
use crate::commands::validate_application_window;
use crate::error::ShellError;

const MAX_MANIFEST_READ_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
const MAX_LINEAGE_READ_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
const MAX_QUICKLOOK_BYTES: u64 = 512 * 1024; // 512 KiB
const MAX_QUICKLOOK_DIMENSION: u32 = 2048;
const MAX_LINEAGE_LIMIT: usize = 200;
const DEFAULT_LINEAGE_LIMIT: usize = 50;
const MAX_SCRIPT_EMBED_BYTES: u64 = 512 * 1024; // 512 KiB
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunManifestView {
    pub workspace_id: String,
    pub run_id: String,
    pub manifest: Value,
    pub lineage_entry: Option<LineageEntry>,
    pub chain_verified: bool,
    pub repro_script: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceLineageView {
    pub workspace_id: String,
    pub entries: Vec<LineageEntry>,
    pub total_entries: usize,
    pub chain_verified: bool,
    pub chain_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageVerifyView {
    pub workspace_id: String,
    pub verified: bool,
    pub entry_count: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuicklookDataUrlView {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproScriptExportView {
    pub workspace_id: String,
    pub run_id: String,
    pub filename: String,
    pub python_script: String,
    pub script_sha256: Option<String>,
    pub embedded_source: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproScriptSaveResult {
    pub ok: bool,
    pub cancelled: bool,
    pub destination: Option<String>,
    pub bytes_written: u64,
}

fn compute_err(code: &'static str, detail: impl Into<String>) -> ShellError {
    let mut err = ShellError::with_code(code, "compute.error");
    err.context = Some(detail.into());
    err
}

fn validate_identifier(raw: &str, field: &str) -> Result<String, ShellError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(compute_err(
            "COMPUTE_INVALID_ID",
            format!("{field} must match ^[A-Za-z0-9_-]{{1,128}}$"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_rel_path_segments(rel_path: &str, field: &str) -> Result<Vec<String>, ShellError> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.chars().any(char::is_control)
        || trimmed.contains('\\')
        || trimmed.starts_with('/')
    {
        return Err(compute_err(
            "COMPUTE_INVALID_PATH",
            format!("{field} must be a safe relative POSIX path"),
        ));
    }
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| {
                    compute_err("COMPUTE_INVALID_PATH", format!("{field} must be UTF-8"))
                })?;
                if s.is_empty() {
                    return Err(compute_err(
                        "COMPUTE_INVALID_PATH",
                        format!("{field} contains an empty segment"),
                    ));
                }
                parts.push(s.to_owned());
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(compute_err(
                    "COMPUTE_PATH_TRAVERSAL_REJECTED",
                    format!("{field} must not contain traversal or root segments"),
                ));
            }
        }
    }
    Ok(parts)
}

fn resolve_workspace_root_and_scratch(
    store: &TaskStore,
    workspace_id: &str,
) -> Result<(PathBuf, PathBuf), ShellError> {
    let ws = store
        .get_workspace(workspace_id)
        .map_err(|err| compute_err("COMPUTE_STORE_ERROR", err.to_string()))?
        .ok_or_else(|| {
            compute_err(
                "WORKSPACE_NOT_FOUND",
                format!("workspace '{workspace_id}' not found"),
            )
        })?;
    let scratch = PathBuf::from(&ws.scratch_root);
    let root = ws
        .root_dir
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            scratch
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| scratch.clone())
        });
    Ok((root, scratch))
}

/// Ensures `target` is not a symlink and its canonical path resides strictly
/// inside the canonical `base` directory.
fn open_confined_regular_file(
    base: &Path,
    rel_parts: &[String],
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, ShellError> {
    let base_canon = fs::canonicalize(base).map_err(|err| {
        compute_err(
            "COMPUTE_PATH_NOT_FOUND",
            format!("{label} base directory unavailable: {err}"),
        )
    })?;
    // Walk segment-by-segment rejecting any symlink along the chain.
    let mut cursor = base_canon.clone();
    for part in rel_parts {
        cursor.push(part);
        let meta = fs::symlink_metadata(&cursor).map_err(|err| {
            compute_err(
                "COMPUTE_PATH_NOT_FOUND",
                format!("{label} not found: {err}"),
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(compute_err(
                "COMPUTE_SYMLINK_REJECTED",
                format!("{label} must not traverse symlinks"),
            ));
        }
    }
    let meta = fs::symlink_metadata(&cursor)
        .map_err(|err| compute_err("COMPUTE_PATH_NOT_FOUND", format!("{label} missing: {err}")))?;
    if !meta.is_file() {
        return Err(compute_err(
            "COMPUTE_NOT_A_FILE",
            format!("{label} must be a regular file"),
        ));
    }
    if meta.len() > max_bytes {
        return Err(compute_err(
            "COMPUTE_PAYLOAD_TOO_LARGE",
            format!("{label} exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    let target_canon = fs::canonicalize(&cursor)
        .map_err(|err| compute_err("COMPUTE_IO_ERROR", format!("canonicalize failed: {err}")))?;
    if !target_canon.starts_with(&base_canon) {
        return Err(compute_err(
            "COMPUTE_PATH_TRAVERSAL_REJECTED",
            format!("{label} escapes confined workspace root"),
        ));
    }
    let mut fh = File::open(&target_canon)
        .map_err(|err| compute_err("COMPUTE_IO_ERROR", format!("failed to open {label}: {err}")))?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    let mut limited = fh.by_ref().take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut buf)
        .map_err(|err| compute_err("COMPUTE_IO_ERROR", format!("failed to read {label}: {err}")))?;
    if (buf.len() as u64) > max_bytes {
        return Err(compute_err(
            "COMPUTE_PAYLOAD_TOO_LARGE",
            format!("{label} grew beyond maximum size of {max_bytes} bytes"),
        ));
    }
    Ok(buf)
}

/// Validates PNG magic signature and IHDR width/height bounds without external crates.
fn validate_png_dimensions(bytes: &[u8]) -> Result<(u32, u32), ShellError> {
    if bytes.len() < 24 || bytes[..8] != PNG_MAGIC || &bytes[12..16] != b"IHDR" {
        return Err(compute_err(
            "COMPUTE_INVALID_PNG",
            "quicklook file is not a valid PNG image",
        ));
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0
        || height == 0
        || width > MAX_QUICKLOOK_DIMENSION
        || height > MAX_QUICKLOOK_DIMENSION
    {
        return Err(compute_err(
            "COMPUTE_INVALID_PNG_DIMENSIONS",
            format!("quicklook dimensions {width}x{height} exceed {MAX_QUICKLOOK_DIMENSION}x{MAX_QUICKLOOK_DIMENSION}"),
        ));
    }
    Ok((width, height))
}

fn sanitize_comment_value(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_control() || c == '\r' || c == '\n' {
                ' '
            } else if c == '"' {
                '\''
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn read_lineage_all(
    workspace_root: &Path,
) -> Result<(Vec<LineageEntry>, bool, Option<String>), ShellError> {
    let lineage_path = workspace_root.join(".eostage").join("lineage.jsonl");
    if !lineage_path.exists() {
        let dot_dir = workspace_root.join(".eostage");
        if let Ok(meta) = fs::symlink_metadata(&dot_dir) {
            if meta.file_type().is_symlink() {
                return Err(compute_err(
                    "COMPUTE_SYMLINK_REJECTED",
                    ".eostage directory must not be a symlink",
                ));
            }
        }
        return Ok((Vec::new(), true, None));
    }
    let bytes = open_confined_regular_file(
        workspace_root,
        &[".eostage".to_owned(), "lineage.jsonl".to_owned()],
        MAX_LINEAGE_READ_BYTES,
        "lineage.jsonl",
    )?;
    let raw = String::from_utf8(bytes)
        .map_err(|err| compute_err("COMPUTE_IO_ERROR", format!("lineage UTF-8 error: {err}")))?;
    let (mut chain_verified, mut chain_error) = match verify_lineage_chain(&lineage_path) {
        Ok(_) => (true, None),
        Err(err) => (false, Some(err.to_string())),
    };
    let mut entries = Vec::new();
    let mut parse_errors = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<LineageEntry>(trimmed) {
            Ok(entry) => entries.push(entry),
            Err(_) => {
                parse_errors += 1;
            }
        }
    }
    if parse_errors > 0 {
        chain_verified = false;
        if chain_error.is_none() {
            chain_error = Some(format!(
                "{parse_errors} malformed lineage record(s) failed JSON parsing"
            ));
        }
    }
    Ok((entries, chain_verified, chain_error))
}

/// Resolved provenance metadata derived from verified `LineageEntry` first,
/// falling back to `run_manifest.json` (supporting both flat `compute_local.rs`
/// keys `script_rel_path`/`script_sha256` and nested `script.{rel_path,sha256}`).
struct ResolvedReproMetadata {
    run_id: String,
    script_rel_path: Option<String>,
    script_sha256: Option<String>,
    lineage_entry_id: String,
    env_name: String,
    python_version: String,
    args: Vec<String>,
}

fn resolve_repro_metadata(
    manifest: &Value,
    lineage_entry: Option<&LineageEntry>,
) -> ResolvedReproMetadata {
    let run_id = lineage_entry
        .map(|e| e.run_id.clone())
        .or_else(|| {
            manifest
                .get("run_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "unknown".to_owned());
    let script_rel_path = lineage_entry
        .map(|e| e.script.rel_path.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            manifest
                .get("script_rel_path")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            manifest
                .get("script")
                .and_then(|s| s.get("rel_path"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let script_sha256 = lineage_entry
        .map(|e| e.script.sha256.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            manifest
                .get("script_sha256")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            manifest
                .get("script")
                .and_then(|s| s.get("sha256"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let lineage_entry_id = lineage_entry
        .map(|e| e.lineage_entry_id.clone())
        .or_else(|| {
            manifest
                .get("lineage_entry_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "unknown".to_owned());
    let env_name = lineage_entry
        .map(|e| e.env_fingerprint.name.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            manifest
                .get("env_fingerprint")
                .and_then(|e| e.get("name").or_else(|| e.get("env_name")))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "python3".to_owned());
    let python_version = lineage_entry
        .map(|e| e.env_fingerprint.python_version.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            manifest
                .get("env_fingerprint")
                .and_then(|e| e.get("python_version"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "3.x".to_owned());
    let args = if let Some(entry) = lineage_entry {
        entry.args.clone()
    } else {
        manifest
            .get("args")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    ResolvedReproMetadata {
        run_id,
        script_rel_path,
        script_sha256,
        lineage_entry_id,
        env_name,
        python_version,
        args,
    }
}

/// Generates a standalone, zero-EOStage-dependency Python 3 reproduction script
/// from a `run_manifest.json` value and optional verified script source bytes.
///
/// Header metadata is emitted strictly as single-line `#` comments with control
/// characters stripped, and all runtime strings are base64-encoded so untrusted
/// manifest fields can never break out into executable Python syntax.
pub fn build_standalone_python_repro_script(
    manifest: &Value,
    script_source: Option<&str>,
) -> String {
    build_standalone_python_repro_script_with_lineage(manifest, None, script_source)
}

/// Variant of [`build_standalone_python_repro_script`] that prefers verified
/// `LineageEntry` fields (`script`, `args`, `env_fingerprint`) over the manifest.
pub fn build_standalone_python_repro_script_with_lineage(
    manifest: &Value,
    lineage_entry: Option<&LineageEntry>,
    script_source: Option<&str>,
) -> String {
    let meta = resolve_repro_metadata(manifest, lineage_entry);
    let run_id = sanitize_comment_value(&meta.run_id);
    let script_rel_raw = meta
        .script_rel_path
        .as_deref()
        .unwrap_or("scripts/analysis.py");
    let script_rel_comment = sanitize_comment_value(script_rel_raw);
    let script_sha = sanitize_comment_value(meta.script_sha256.as_deref().unwrap_or("unknown"));
    let lineage_id = sanitize_comment_value(&meta.lineage_entry_id);
    let env_name = sanitize_comment_value(&meta.env_name);
    let py_version = sanitize_comment_value(&meta.python_version);
    let args_json = serde_json::to_string(&meta.args).unwrap_or_else(|_| "[]".to_owned());
    let args_b64 = base64::engine::general_purpose::STANDARD.encode(args_json.as_bytes());
    let rel_b64 = base64::engine::general_purpose::STANDARD.encode(script_rel_raw.as_bytes());

    let mut out = String::new();
    out.push_str("#!/usr/bin/env python3\n");
    out.push_str("# Standalone scientific reproduction script (zero EOStage dependency).\n");
    out.push_str(&format!("# Run ID: {run_id}\n"));
    out.push_str(&format!("# Script: {script_rel_comment}\n"));
    out.push_str(&format!("# Script SHA-256: {script_sha}\n"));
    out.push_str(&format!("# Lineage Entry: {lineage_id}\n"));
    out.push_str(&format!(
        "# Environment: {env_name} (Python {py_version})\n\n"
    ));
    out.push_str(
        "import base64\nimport json\nimport os\nimport runpy\nimport sys\nfrom pathlib import Path\n",
    );
    if let Some(src) = script_source {
        let src_b64 = base64::engine::general_purpose::STANDARD.encode(src.as_bytes());
        out.push_str("import tempfile\n\n");
        out.push_str(&format!(
            "SCRIPT_ARGS = json.loads(base64.b64decode(\"{args_b64}\").decode(\"utf-8\"))\n"
        ));
        out.push_str(&format!("EMBEDDED_SOURCE_B64 = \"{src_b64}\"\n\n"));
        out.push_str("def main() -> None:\n");
        out.push_str("    os.environ.setdefault(\"PROJ_NETWORK\", \"OFF\")\n");
        out.push_str("    os.environ.setdefault(\"EOSTAGE_MOUNTS_JSON\", \"{}\")\n");
        out.push_str("    scratch_dir = Path(\n");
        out.push_str("        os.environ.setdefault(\n");
        out.push_str("            \"EOSTAGE_WORKSPACE_SCRATCH\",\n");
        out.push_str("            str((Path.cwd() / \"eostage_repro_scratch\").resolve()),\n");
        out.push_str("        )\n");
        out.push_str("    )\n");
        out.push_str("    outputs_dir = Path(\n");
        out.push_str("        os.environ.setdefault(\n");
        out.push_str("            \"EOSTAGE_OUTPUTS_DIR\",\n");
        out.push_str("            str((scratch_dir / \"outputs\").resolve()),\n");
        out.push_str("        )\n");
        out.push_str("    )\n");
        out.push_str("    scratch_dir.mkdir(parents=True, exist_ok=True)\n");
        out.push_str("    outputs_dir.mkdir(parents=True, exist_ok=True)\n");
        out.push_str(
            "    source_bytes = base64.b64decode(EMBEDDED_SOURCE_B64.encode(\"ascii\"))\n",
        );
        out.push_str("    with tempfile.NamedTemporaryFile(mode=\"wb\", suffix=\".py\", delete=False) as fh:\n");
        out.push_str("        fh.write(source_bytes)\n");
        out.push_str("        script_path = Path(fh.name)\n");
        out.push_str("    try:\n");
        out.push_str("        sys.argv = [str(script_path), *SCRIPT_ARGS]\n");
        out.push_str("        runpy.run_path(str(script_path), run_name=\"__main__\")\n");
        out.push_str("    finally:\n");
        out.push_str("        script_path.unlink(missing_ok=True)\n\n");
    } else {
        out.push_str(&format!(
            "\nSCRIPT_REL_PATH = base64.b64decode(\"{rel_b64}\").decode(\"utf-8\")\n"
        ));
        out.push_str(&format!(
            "SCRIPT_ARGS = json.loads(base64.b64decode(\"{args_b64}\").decode(\"utf-8\"))\n\n"
        ));
        out.push_str("def main() -> None:\n");
        out.push_str("    os.environ.setdefault(\"PROJ_NETWORK\", \"OFF\")\n");
        out.push_str("    os.environ.setdefault(\"EOSTAGE_MOUNTS_JSON\", \"{}\")\n");
        out.push_str("    scratch_dir = Path(\n");
        out.push_str("        os.environ.setdefault(\n");
        out.push_str("            \"EOSTAGE_WORKSPACE_SCRATCH\",\n");
        out.push_str("            str((Path.cwd() / \"eostage_repro_scratch\").resolve()),\n");
        out.push_str("        )\n");
        out.push_str("    )\n");
        out.push_str("    outputs_dir = Path(\n");
        out.push_str("        os.environ.setdefault(\n");
        out.push_str("            \"EOSTAGE_OUTPUTS_DIR\",\n");
        out.push_str("            str((scratch_dir / \"outputs\").resolve()),\n");
        out.push_str("        )\n");
        out.push_str("    )\n");
        out.push_str("    scratch_dir.mkdir(parents=True, exist_ok=True)\n");
        out.push_str("    outputs_dir.mkdir(parents=True, exist_ok=True)\n");
        out.push_str("    script_path = Path(SCRIPT_REL_PATH)\n");
        out.push_str("    if not script_path.is_file():\n");
        out.push_str(
            "        raise FileNotFoundError(f\"Missing script artifact: {script_path}\")\n",
        );
        out.push_str("    sys.argv = [str(script_path), *SCRIPT_ARGS]\n");
        out.push_str("    runpy.run_path(str(script_path), run_name=\"__main__\")\n\n");
    }
    out.push_str("if __name__ == \"__main__\":\n    main()\n");
    out
}

/// Core testable implementation of `compute_read_run_manifest`.
pub fn read_run_manifest_core(
    workspace_id: &str,
    workspace_root: &Path,
    scratch_root: &Path,
    run_id: &str,
) -> Result<RunManifestView, ShellError> {
    let ws_id = validate_identifier(workspace_id, "workspace_id")?;
    let r_id = validate_identifier(run_id, "run_id")?;
    let bytes = open_confined_regular_file(
        scratch_root,
        &[
            ".runs".to_owned(),
            r_id.clone(),
            "run_manifest.json".to_owned(),
        ],
        MAX_MANIFEST_READ_BYTES,
        "run_manifest.json",
    )?;
    let manifest: Value = serde_json::from_slice(&bytes)
        .map_err(|err| compute_err("COMPUTE_MANIFEST_INVALID", format!("invalid JSON: {err}")))?;
    let (entries, chain_verified, _) = read_lineage_all(workspace_root)?;
    let lineage_entry = entries.into_iter().find(|e| e.run_id == r_id);
    let repro_script =
        build_standalone_python_repro_script_with_lineage(&manifest, lineage_entry.as_ref(), None);
    Ok(RunManifestView {
        workspace_id: ws_id,
        run_id: r_id,
        manifest,
        lineage_entry,
        chain_verified,
        repro_script,
    })
}

/// Core testable implementation of `compute_read_lineage_entries`.
pub fn read_lineage_entries_core(
    workspace_id: &str,
    workspace_root: &Path,
    limit: Option<usize>,
) -> Result<WorkspaceLineageView, ShellError> {
    let ws_id = validate_identifier(workspace_id, "workspace_id")?;
    let capped = limit
        .unwrap_or(DEFAULT_LINEAGE_LIMIT)
        .clamp(1, MAX_LINEAGE_LIMIT);
    let (mut entries, chain_verified, chain_error) = read_lineage_all(workspace_root)?;
    let total_entries = entries.len();
    entries.reverse();
    entries.truncate(capped);
    Ok(WorkspaceLineageView {
        workspace_id: ws_id,
        entries,
        total_entries,
        chain_verified,
        chain_error,
    })
}

/// Core testable implementation of `compute_verify_lineage_chain`.
pub fn verify_lineage_chain_core(
    workspace_id: &str,
    workspace_root: &Path,
) -> Result<LineageVerifyView, ShellError> {
    let ws_id = validate_identifier(workspace_id, "workspace_id")?;
    let lineage_path = workspace_root.join(".eostage").join("lineage.jsonl");
    if !lineage_path.exists() {
        let dot_dir = workspace_root.join(".eostage");
        if let Ok(meta) = fs::symlink_metadata(&dot_dir) {
            if meta.file_type().is_symlink() {
                return Err(compute_err(
                    "COMPUTE_SYMLINK_REJECTED",
                    ".eostage directory must not be a symlink",
                ));
            }
        }
        return Ok(LineageVerifyView {
            workspace_id: ws_id,
            verified: true,
            entry_count: 0,
            error: None,
        });
    }
    let _bytes = open_confined_regular_file(
        workspace_root,
        &[".eostage".to_owned(), "lineage.jsonl".to_owned()],
        MAX_LINEAGE_READ_BYTES,
        "lineage.jsonl",
    )?;
    match verify_lineage_chain(&lineage_path) {
        Ok(count) => Ok(LineageVerifyView {
            workspace_id: ws_id,
            verified: true,
            entry_count: count,
            error: None,
        }),
        Err(err) => Ok(LineageVerifyView {
            workspace_id: ws_id,
            verified: false,
            entry_count: 0,
            error: Some(err.to_string()),
        }),
    }
}

/// Core testable implementation of `compute_read_quicklook_data_url`.
pub fn read_quicklook_data_url_core(
    scratch_root: &Path,
    png_rel_path: &str,
) -> Result<QuicklookDataUrlView, ShellError> {
    let parts = validate_rel_path_segments(png_rel_path, "png_rel_path")?;
    if parts.len() < 3 || parts[0] != "scratch" || parts[1] != ".runs" {
        return Err(compute_err(
            "COMPUTE_PATH_TRAVERSAL_REJECTED",
            "png_rel_path must reside inside scratch/.runs/",
        ));
    }
    let last = &parts[parts.len() - 1];
    if !last.to_ascii_lowercase().ends_with(".png") {
        return Err(compute_err(
            "COMPUTE_INVALID_PNG",
            "png_rel_path must end with .png",
        ));
    }
    // Parts after "scratch/" are confined directly under `scratch_root`.
    let rel_under_scratch = &parts[1..];
    let bytes = open_confined_regular_file(
        scratch_root,
        rel_under_scratch,
        MAX_QUICKLOOK_BYTES,
        "quicklook PNG",
    )?;
    let (width, height) = validate_png_dimensions(&bytes)?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(QuicklookDataUrlView {
        data_url: format!("data:image/png;base64,{encoded}"),
        width,
        height,
        size_bytes: bytes.len() as u64,
    })
}

/// Core testable implementation of `compute_export_repro_script`.
pub fn export_repro_script_core(
    workspace_id: &str,
    workspace_root: &Path,
    scratch_root: &Path,
    run_id: &str,
) -> Result<ReproScriptExportView, ShellError> {
    let view = read_run_manifest_core(workspace_id, workspace_root, scratch_root, run_id)?;
    // Fail closed whenever lineage chain verification failed, even if the
    // target run's entry was deleted or corrupted out of lineage.jsonl.
    if !view.chain_verified {
        return Err(compute_err(
            "COMPUTE_LINEAGE_CORRUPT",
            "cannot export repro script from an unverified or corrupted lineage chain",
        ));
    }
    let meta = resolve_repro_metadata(&view.manifest, view.lineage_entry.as_ref());
    let expected_sha256 = meta
        .script_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let embedded = if let Some(rel) = meta.script_rel_path.as_deref() {
        let parts = validate_rel_path_segments(rel, "script_rel_path")?;
        if parts.len() >= 2 && matches!(parts[0].as_str(), "scripts" | "scratch") {
            match open_confined_regular_file(
                workspace_root,
                &parts,
                MAX_SCRIPT_EMBED_BYTES,
                "script artifact",
            ) {
                Ok(bytes) => {
                    let Some(expected) = expected_sha256.as_deref() else {
                        return Err(compute_err(
                            "COMPUTE_SCRIPT_SHA_MISSING",
                            "cannot embed script source without an authoritative script SHA-256",
                        ));
                    };
                    let actual_sha = insar_agent::geo_compute::sha256_hex(&bytes);
                    if !actual_sha.eq_ignore_ascii_case(expected) {
                        return Err(compute_err(
                            "COMPUTE_SCRIPT_SHA_MISMATCH",
                            format!(
                                "script SHA-256 mismatch (expected {expected}, actual {actual_sha})"
                            ),
                        ));
                    }
                    String::from_utf8(bytes).ok()
                }
                Err(err) if err.code == "COMPUTE_PATH_NOT_FOUND" => None,
                Err(err) => return Err(err),
            }
        } else {
            None
        }
    } else {
        None
    };
    let python_script = build_standalone_python_repro_script_with_lineage(
        &view.manifest,
        view.lineage_entry.as_ref(),
        embedded.as_deref(),
    );
    Ok(ReproScriptExportView {
        workspace_id: view.workspace_id,
        run_id: view.run_id.clone(),
        filename: format!("repro_{}.py", view.run_id),
        python_script,
        script_sha256: expected_sha256,
        embedded_source: embedded.is_some(),
    })
}

#[tauri::command]
pub async fn compute_read_run_manifest(
    window: WebviewWindow,
    workspace_id: String,
    run_id: String,
) -> Result<RunManifestView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (root, scratch) = app
            .state::<AgentHostState>()
            .application()
            .with_store(|store| resolve_workspace_root_and_scratch(store, &workspace_id))
            .map_err(agent_error)??;
        read_run_manifest_core(&workspace_id, &root, &scratch, &run_id)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn compute_read_lineage_entries(
    window: WebviewWindow,
    workspace_id: String,
    limit: Option<usize>,
) -> Result<WorkspaceLineageView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (root, _) = app
            .state::<AgentHostState>()
            .application()
            .with_store(|store| resolve_workspace_root_and_scratch(store, &workspace_id))
            .map_err(agent_error)??;
        read_lineage_entries_core(&workspace_id, &root, limit)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

/// RFC §3.1 canonical alias for `compute_read_lineage_entries`.
#[tauri::command]
pub async fn compute_read_workspace_lineage(
    window: WebviewWindow,
    workspace_id: String,
    limit: Option<usize>,
) -> Result<WorkspaceLineageView, ShellError> {
    compute_read_lineage_entries(window, workspace_id, limit).await
}

#[tauri::command]
pub async fn compute_verify_lineage_chain(
    window: WebviewWindow,
    workspace_id: String,
) -> Result<LineageVerifyView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (root, _) = app
            .state::<AgentHostState>()
            .application()
            .with_store(|store| resolve_workspace_root_and_scratch(store, &workspace_id))
            .map_err(agent_error)??;
        verify_lineage_chain_core(&workspace_id, &root)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn compute_read_quicklook_data_url(
    window: WebviewWindow,
    workspace_id: String,
    png_rel_path: String,
) -> Result<QuicklookDataUrlView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (_, scratch) = app
            .state::<AgentHostState>()
            .application()
            .with_store(|store| resolve_workspace_root_and_scratch(store, &workspace_id))
            .map_err(agent_error)??;
        read_quicklook_data_url_core(&scratch, &png_rel_path)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn compute_export_repro_script(
    window: WebviewWindow,
    workspace_id: String,
    run_id: String,
) -> Result<ReproScriptExportView, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (root, scratch) = app
            .state::<AgentHostState>()
            .application()
            .with_store(|store| resolve_workspace_root_and_scratch(store, &workspace_id))
            .map_err(agent_error)??;
        export_repro_script_core(&workspace_id, &root, &scratch, &run_id)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn compute_save_repro_script(
    window: WebviewWindow,
    workspace_id: String,
    run_id: String,
) -> Result<ReproScriptSaveResult, ShellError> {
    use tauri_plugin_dialog::DialogExt as _;

    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let app_for_export = app.clone();
    let repro = tauri::async_runtime::spawn_blocking(move || {
        let (root, scratch) = app_for_export
            .state::<AgentHostState>()
            .application()
            .with_store(|store| resolve_workspace_root_and_scratch(store, &workspace_id))
            .map_err(agent_error)??;
        export_repro_script_core(&workspace_id, &root, &scratch, &run_id)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

    let suggested_name = repro.filename.clone();
    let app_for_dialog = app.clone();
    let window_for_dialog = window.clone();
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        app_for_dialog
            .dialog()
            .file()
            .set_parent(&window_for_dialog)
            .set_file_name(&suggested_name)
            .add_filter("Python", &["py"])
            .blocking_save_file()
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?;

    let Some(destination_fp) = chosen else {
        return Ok(ReproScriptSaveResult {
            ok: true,
            cancelled: true,
            destination: None,
            bytes_written: 0,
        });
    };
    let destination = destination_fp
        .into_path()
        .map_err(|err| compute_err("COMPUTE_SAVE_INVALID_DESTINATION", err.to_string()))?;
    let bytes = repro.python_script.into_bytes();
    let bytes_written = bytes.len() as u64;
    let dest_display = destination.to_string_lossy().into_owned();
    tauri::async_runtime::spawn_blocking(move || write_file_atomic(&destination, &bytes))
        .await
        .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;

    Ok(ReproScriptSaveResult {
        ok: true,
        cancelled: false,
        destination: Some(dest_display),
        bytes_written,
    })
}

static ATOMIC_SAVE_SEQ: AtomicU64 = AtomicU64::new(1);

fn write_file_atomic(destination: &Path, bytes: &[u8]) -> Result<(), ShellError> {
    let parent = destination.parent().ok_or_else(|| {
        compute_err(
            "COMPUTE_SAVE_INVALID_DESTINATION",
            "destination path has no parent directory",
        )
    })?;
    let file_name = destination
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repro.py");
    let seq = ATOMIC_SAVE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_res: std::io::Result<()> = (|| {
        use std::io::Write as _;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, destination)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(compute_err("COMPUTE_SAVE_FAILED", err.to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_agent::compute_target::EnvFingerprint;
    use insar_agent::geo_compute::{append_lineage_entry, GeoComputeScriptInfo};
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_ws(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "eostage-compute-cmds-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("scratch/.runs/run-1/quicklooks")).unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::create_dir_all(root.join(".eostage")).unwrap();
        root
    }

    fn minimal_png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(32);
        bytes.extend_from_slice(&PNG_MAGIC);
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes.extend_from_slice(&[0; 4]); // placeholder CRC
        bytes
    }

    #[test]
    fn quicklook_rejects_traversal_symlinks_bad_magic_and_oversized_files() {
        let root = temp_ws("quicklook");
        let scratch = root.join("scratch");
        let ql = scratch.join(".runs/run-1/quicklooks/art.png");
        fs::write(&ql, minimal_png(64, 32)).unwrap();

        let ok = read_quicklook_data_url_core(&scratch, "scratch/.runs/run-1/quicklooks/art.png")
            .unwrap();
        assert_eq!(ok.width, 64);
        assert_eq!(ok.height, 32);
        assert!(ok.data_url.starts_with("data:image/png;base64,"));

        // Traversal rejected
        assert!(read_quicklook_data_url_core(&scratch, "scratch/.runs/../secret.png").is_err());
        assert!(read_quicklook_data_url_core(&scratch, "scripts/not_a_quicklook.png").is_err());

        // Bad magic bytes rejected
        let bad_png = scratch.join(".runs/run-1/quicklooks/bad.png");
        fs::write(&bad_png, b"not-a-png-at-all").unwrap();
        assert!(
            read_quicklook_data_url_core(&scratch, "scratch/.runs/run-1/quicklooks/bad.png")
                .is_err()
        );

        // Oversized (> 512 KiB) rejected
        let big_png = scratch.join(".runs/run-1/quicklooks/big.png");
        let mut oversized = minimal_png(16, 16);
        oversized.resize((MAX_QUICKLOOK_BYTES as usize) + 1, 0);
        fs::write(&big_png, oversized).unwrap();
        let err = read_quicklook_data_url_core(&scratch, "scratch/.runs/run-1/quicklooks/big.png")
            .unwrap_err();
        assert_eq!(err.code, "COMPUTE_PAYLOAD_TOO_LARGE");

        // Excessive dimensions (> 2048) rejected
        let huge_dim = scratch.join(".runs/run-1/quicklooks/hugedim.png");
        fs::write(&huge_dim, minimal_png(4096, 128)).unwrap();
        assert!(read_quicklook_data_url_core(
            &scratch,
            "scratch/.runs/run-1/quicklooks/hugedim.png"
        )
        .is_err());

        // Symlink escaping scratch/.runs/ rejected
        #[cfg(unix)]
        {
            let outside = root.join("outside.png");
            fs::write(&outside, minimal_png(16, 16)).unwrap();
            let link = scratch.join(".runs/run-1/quicklooks/link.png");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let sym_err =
                read_quicklook_data_url_core(&scratch, "scratch/.runs/run-1/quicklooks/link.png")
                    .unwrap_err();
            assert_eq!(sym_err.code, "COMPUTE_SYMLINK_REJECTED");
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lineage_chain_verification_detects_tampering_and_repro_script_is_standalone() {
        let root = temp_ws("lineage");
        let scratch = root.join("scratch");
        let script_src = "print('hello science')\n";
        let script_sha = insar_agent::geo_compute::sha256_hex(script_src.as_bytes());
        let script_path = root.join("scripts/ndvi.py");
        fs::write(&script_path, script_src).unwrap();

        let manifest = json!({
            "run_id": "run-1",
            "script": { "rel_path": "scripts/ndvi.py", "sha256": script_sha },
            "args": ["--band", "4"],
            "env_fingerprint": { "name": "insar", "python_version": "3.11" },
            "lineage_entry_id": "lin-1"
        });
        fs::write(
            scratch.join(".runs/run-1/run_manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let lineage_path = root.join(".eostage/lineage.jsonl");
        let make_entry = |id: &str, run_id: &str| LineageEntry {
            schema_version: 1,
            lineage_entry_id: id.into(),
            run_id: run_id.into(),
            workspace_id: "ws-1".into(),
            session_id: Some("sess-1".into()),
            timestamp_utc: "2026-12-25T00:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/ndvi.py".into(),
                sha256: script_sha.clone(),
            },
            args: vec!["--band".into(), "4".into()],
            env_fingerprint: EnvFingerprint {
                kind: "conda".into(),
                name: "insar".into(),
                python_version: "3.11".into(),
                key_packages: Default::default(),
            },
            exit_code: 0,
            duration_ms: 42,
            outputs: vec![],
            prev_entry_sha256: String::new(),
            code_runner_meta: None,
        };
        append_lineage_entry(&lineage_path, make_entry("lin-1", "run-1")).unwrap();
        append_lineage_entry(&lineage_path, make_entry("lin-2", "run-2")).unwrap();

        let verify_ok = verify_lineage_chain_core("ws-1", &root).unwrap();
        assert!(verify_ok.verified);
        assert_eq!(verify_ok.entry_count, 2);

        let listed = read_lineage_entries_core("ws-1", &root, Some(10)).unwrap();
        assert!(listed.chain_verified);
        assert_eq!(listed.total_entries, 2);
        assert_eq!(listed.entries[0].lineage_entry_id, "lin-2");

        let repro = export_repro_script_core("ws-1", &root, &scratch, "run-1").unwrap();
        assert!(repro.embedded_source);
        assert!(repro.python_script.contains("#!/usr/bin/env python3"));
        assert!(repro.python_script.contains("PROJ_NETWORK"));
        assert!(repro.python_script.contains("EOSTAGE_WORKSPACE_SCRATCH"));
        assert!(repro.python_script.contains("EOSTAGE_OUTPUTS_DIR"));
        assert!(repro
            .python_script
            .contains("outputs_dir.mkdir(parents=True, exist_ok=True)"));
        assert!(!repro.python_script.contains("import eostage"));
        assert!(!repro.python_script.contains("import insar"));

        // External-path repro branch (no embedded source) must also initialize both runtime env vars.
        let external_py = build_standalone_python_repro_script(&manifest, None);
        assert!(external_py.contains("EOSTAGE_WORKSPACE_SCRATCH"));
        assert!(external_py.contains("EOSTAGE_OUTPUTS_DIR"));
        assert!(external_py.contains("scratch_dir.mkdir(parents=True, exist_ok=True)"));
        assert!(external_py.contains("outputs_dir.mkdir(parents=True, exist_ok=True)"));

        // Tamper with line 1 -> hash chain check MUST fail!
        let content = fs::read_to_string(&lineage_path).unwrap();
        let tampered = content.replace("lin-1", "lin-X");
        fs::write(&lineage_path, tampered).unwrap();
        let verify_bad = verify_lineage_chain_core("ws-1", &root).unwrap();
        assert!(!verify_bad.verified);
        assert!(verify_bad.error.is_some());

        // Manifest reader rejects traversal and invalid run_id.
        assert!(read_run_manifest_core("ws-1", &root, &scratch, "../escape").is_err());
        assert!(read_run_manifest_core("ws-1", &root, &scratch, "run/1").is_err());

        // Docstring breakout metadata cannot escape Python comments.
        let evil_manifest = json!({
            "run_id": "run-evil\n\"\"\"\nimport os; os.system('pwn')\n\"\"\"",
            "script": { "rel_path": "scripts/x\"\"\"\nboom.py", "sha256": "deadbeef" },
            "args": ["--msg", "a\n\"\"\"b\u{2028}c"],
            "env_fingerprint": { "name": "bad\"\"\"\nenv", "python_version": "3.11\nevil()" },
            "lineage_entry_id": "lin\"\"\"\n1"
        });
        let safe_py = build_standalone_python_repro_script(&evil_manifest, Some("print(1)\n"));
        assert!(!safe_py.contains("\nimport os; os.system"));
        assert!(!safe_py.contains("\"\"\""));
        assert!(!safe_py.contains("\nevil()"));

        // Tampered script bytes rejected before embedding.
        fs::write(&script_path, "print('TAMPERED')\n").unwrap();
        fs::write(&lineage_path, content).unwrap();
        let sha_err = export_repro_script_core("ws-1", &root, &scratch, "run-1").unwrap_err();
        assert_eq!(sha_err.code, "COMPUTE_SCRIPT_SHA_MISMATCH");

        // .eostage directory symlink rejected by lineage verifier and reader.
        #[cfg(unix)]
        {
            let ext_dot = root.join("external_dot");
            fs::create_dir_all(&ext_dot).unwrap();
            let sym_root = temp_ws("lineage-sym");
            let _ = fs::remove_dir_all(sym_root.join(".eostage"));
            std::os::unix::fs::symlink(&ext_dot, sym_root.join(".eostage")).unwrap();
            assert_eq!(
                verify_lineage_chain_core("ws-1", &sym_root)
                    .unwrap_err()
                    .code,
                "COMPUTE_SYMLINK_REJECTED"
            );
            assert_eq!(
                read_lineage_entries_core("ws-1", &sym_root, Some(10))
                    .unwrap_err()
                    .code,
                "COMPUTE_SYMLINK_REJECTED"
            );
            let _ = fs::remove_dir_all(&sym_root);
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn export_repro_script_supports_flat_compute_local_manifest_and_fails_closed_on_corrupt_lineage(
    ) {
        let root = temp_ws("flat-manifest");
        let scratch = root.join("scratch");
        let script_src = "import sys\nprint('args:', sys.argv[1:])\n";
        let script_sha = insar_agent::geo_compute::sha256_hex(script_src.as_bytes());
        let script_path = root.join("scripts/flat_demo.py");
        fs::write(&script_path, script_src).unwrap();

        // Exact flat schema written by `compute_local::execute_geo_compute_request`
        // (no nested `script`, no `args`, no `env_fingerprint`).
        let flat_manifest = json!({
            "schema_version": 1,
            "run_id": "run-flat-1",
            "lineage_entry_id": "lin-flat-1",
            "workspace_id": "ws-flat",
            "script_rel_path": "scripts/flat_demo.py",
            "script_sha256": script_sha,
            "sandbox_enforcement": "strict",
            "exit_code": 0,
            "truncated": false,
            "complete": true,
            "duration_ms": 120
        });
        fs::create_dir_all(scratch.join(".runs/run-flat-1")).unwrap();
        fs::write(
            scratch.join(".runs/run-flat-1/run_manifest.json"),
            serde_json::to_vec_pretty(&flat_manifest).unwrap(),
        )
        .unwrap();

        let lineage_path = root.join(".eostage/lineage.jsonl");
        let entry = LineageEntry {
            schema_version: 1,
            lineage_entry_id: "lin-flat-1".into(),
            run_id: "run-flat-1".into(),
            workspace_id: "ws-flat".into(),
            session_id: Some("sess-flat".into()),
            timestamp_utc: "2026-12-25T00:00:00Z".into(),
            target_id: "local".into(),
            inputs: vec![],
            script: GeoComputeScriptInfo {
                rel_path: "scripts/flat_demo.py".into(),
                sha256: script_sha.clone(),
            },
            args: vec!["--tile".into(), "48Q".into()],
            env_fingerprint: EnvFingerprint {
                kind: "conda".into(),
                name: "insar-py312".into(),
                python_version: "3.12".into(),
                key_packages: Default::default(),
            },
            exit_code: 0,
            duration_ms: 120,
            outputs: vec![],
            prev_entry_sha256: String::new(),
            code_runner_meta: None,
        };
        append_lineage_entry(&lineage_path, entry).unwrap();

        // Real flat manifest + LineageEntry embeds verified source, preserves args & env.
        let repro = export_repro_script_core("ws-flat", &root, &scratch, "run-flat-1").unwrap();
        assert!(repro.embedded_source);
        assert_eq!(repro.script_sha256.as_deref(), Some(script_sha.as_str()));
        assert!(repro
            .python_script
            .contains("# Environment: insar-py312 (Python 3.12)"));
        let expected_args_b64 =
            base64::engine::general_purpose::STANDARD.encode(br#"["--tile","48Q"]"#);
        assert!(repro.python_script.contains(&expected_args_b64));
        assert!(repro.python_script.contains("EMBEDDED_SOURCE_B64"));

        // Tampered script file is rejected before embedding.
        fs::write(&script_path, "print('evil')\n").unwrap();
        let mismatch =
            export_repro_script_core("ws-flat", &root, &scratch, "run-flat-1").unwrap_err();
        assert_eq!(mismatch.code, "COMPUTE_SCRIPT_SHA_MISMATCH");

        // Restore script, then corrupt lineage.jsonl removing target run_id -> MUST fail closed!
        fs::write(&script_path, script_src).unwrap();
        fs::write(&lineage_path, "{not-valid-json}\n").unwrap();
        let corrupt =
            export_repro_script_core("ws-flat", &root, &scratch, "run-flat-1").unwrap_err();
        assert_eq!(corrupt.code, "COMPUTE_LINEAGE_CORRUPT");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_file_atomic_writes_overwrites_and_cleans_up_tmp() {
        let root = temp_ws("atomic-save");
        let dest = root.join("repro_run.py");

        write_file_atomic(&dest, b"# first\n").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"# first\n");

        write_file_atomic(&dest, b"# second\n").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"# second\n");

        let leftovers: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no .tmp file should remain: {leftovers:?}"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
