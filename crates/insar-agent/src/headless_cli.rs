//! Headless EO Harness CLI (`eostage-cli`), Control-Plane JSON-RPC 2.0 stdio
//! driver (`eostage.control-plane.v1`), and MCP (`2024-11-05` / `2025-03-26`)
//! stdio tool bridge with zero Tauri dependency.

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bench_pilot::{self, PilotScorecard};
use crate::checkpoint::{
    CaptureCheckpointRequest, CheckpointNode, CheckpointStore, RewindMode, RewindReceipt,
    RewindRequest, SnapshotPolicy,
};
use crate::compute_target::{
    ComputeExecutionPlan, ComputeJobRequirements, ComputeJobSpec, ComputeTargetRegistry, DataUri,
    RegisteredComputeTarget, TargetRecommendation,
};
use crate::control_plane_protocol::{
    BearerTokenAuth, ControlPlaneMethod, ControlPlaneRequest, ControlPlaneResponse,
    HealthCheckResult, JsonRpcError, JsonRpcId, ListTargetsResult, PlanComputeJobResult,
    TypedControlPlaneRequest, CONTROL_PLANE_PROTOCOL_VERSION, CONTROL_PLANE_TARGET_NOT_FOUND,
    CONTROL_PLANE_UNAUTHORIZED, CONTROL_PLANE_VALIDATION_FAILED, JSON_RPC_INTERNAL_ERROR,
    JSON_RPC_INVALID_PARAMS, JSON_RPC_INVALID_REQUEST, JSON_RPC_METHOD_NOT_FOUND,
    JSON_RPC_PARSE_ERROR, JSON_RPC_VERSION, MAX_JSON_RPC_MESSAGE_BYTES,
};
use crate::geo_compute;
use crate::lineage_export::{self, LineageExportOptions};
use crate::physics_guard::{
    self, PhysicsGuardReport, PhysicsPreflightContext, PostflightArtifactContext, SarSceneMeta,
};

pub const EXIT_OK: i32 = 0;
pub const EXIT_RUNTIME_ERROR: i32 = 1;
pub const EXIT_USAGE_ERROR: i32 = 2;

pub const CLI_NAME: &str = "eostage-cli";
pub const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const MCP_PROTOCOL_VERSION_LATEST: &str = "2025-03-26";
pub const MCP_PROTOCOL_VERSION_FALLBACK: &str = "2024-11-05";

const DEFAULT_SESSION_ID: &str = "default";
const DEFAULT_RUN_ID: &str = "cli-run";

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliParseError {
    pub message: String,
}

impl CliParseError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for CliParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliParseError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineageExportFormat {
    Provo,
    Stac,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineageSubcommand {
    Verify {
        workspace: PathBuf,
        json: bool,
    },
    Export {
        workspace: PathBuf,
        format: LineageExportFormat,
        output: Option<PathBuf>,
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointSubcommand {
    List {
        workspace: PathBuf,
        session_id: String,
        json: bool,
    },
    Create {
        workspace: PathBuf,
        session_id: String,
        run_id: String,
        step_index: u64,
        branch: Option<String>,
        checkpoint_id: Option<String>,
        parent: Option<String>,
        json: bool,
    },
    Rewind {
        workspace: PathBuf,
        session_id: String,
        target_checkpoint_id: String,
        mode: RewindMode,
        branch: Option<String>,
        new_branch: Option<String>,
        materialize_files: bool,
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Version,
    Bench {
        json: bool,
    },
    PlanCompute {
        spec: String,
        targets: PathBuf,
        target_id: Option<String>,
        requirements: Option<PathBuf>,
        json: bool,
    },
    Lineage(LineageSubcommand),
    Checkpoint(CheckpointSubcommand),
    ServeStdio {
        auth_token_env: Option<String>,
        workspace_root: Option<PathBuf>,
        targets: Option<PathBuf>,
    },
    McpStdio {
        workspace_root: Option<PathBuf>,
    },
}

/// Returns concise CLI usage text.
pub fn cli_usage() -> &'static str {
    "Usage: eostage-cli <command> [options]\n\
\n\
Commands:\n\
  bench [--json]\n\
  plan-compute --spec <file|-> --targets <file> [--target <id>] [--requirements <file>] [--json]\n\
  lineage verify --workspace <dir> [--json]\n\
  lineage export --workspace <dir> --format <provo|stac> [--output <file>] [--json]\n\
  checkpoint list --workspace <dir> [--session <id>] [--json]\n\
  checkpoint create --workspace <dir> [--session <id>] [--run-id <id>] [--step <n>] [--branch <name>] [--checkpoint-id <id>] [--parent <id>] [--json]\n\
  checkpoint rewind --workspace <dir> --to <checkpoint-id> [--session <id>] [--mode <conversation_and_files|conversation_only|files_only|fork_branch>] [--branch <name>] [--new-branch <name>] [--no-materialize] [--json]\n\
  serve-stdio [--auth-token-env <VAR>] [--workspace-root <dir>] [--targets <file>]\n\
  mcp-stdio [--workspace-root <dir>]\n\
\n\
Options:\n\
  -h, --help      Show this help message\n\
  -V, --version   Show version information\n"
}

fn take_flag_value(
    args: &[String],
    idx: &mut usize,
    flag: &str,
) -> Result<String, CliParseError> {
    *idx += 1;
    match args.get(*idx) {
        Some(val) if !val.is_empty() => Ok(val.clone()),
        _ => Err(CliParseError::new(format!(
            "missing required value for {flag}"
        ))),
    }
}

/// Parses CLI arguments (excluding argv[0]) without any third-party parser crate.
pub fn parse_cli_args<I, S>(args: I) -> Result<CliCommand, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let items: Vec<String> = args.into_iter().map(Into::into).collect();
    let Some(first) = items.first() else {
        return Ok(CliCommand::Help);
    };

    match first.as_str() {
        "-h" | "--help" | "help" => Ok(CliCommand::Help),
        "-V" | "--version" | "version" => Ok(CliCommand::Version),
        "bench" => parse_bench_args(&items[1..]),
        "plan-compute" => parse_plan_compute_args(&items[1..]),
        "lineage" => parse_lineage_args(&items[1..]),
        "checkpoint" => parse_checkpoint_args(&items[1..]),
        "serve-stdio" => parse_serve_stdio_args(&items[1..]),
        "mcp-stdio" => parse_mcp_stdio_args(&items[1..]),
        other => Err(CliParseError::new(format!(
            "unknown subcommand '{other}'; run 'eostage-cli --help' for usage"
        ))),
    }
}

fn parse_bench_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    let mut json_out = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--json" => json_out = true,
            other => {
                return Err(CliParseError::new(format!(
                    "unexpected argument '{other}' for 'bench'"
                )))
            }
        }
    }
    Ok(CliCommand::Bench { json: json_out })
}

fn parse_plan_compute_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    let mut spec: Option<String> = None;
    let mut targets: Option<PathBuf> = None;
    let mut target_id: Option<String> = None;
    let mut requirements: Option<PathBuf> = None;
    let mut json_out = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--spec" => spec = Some(take_flag_value(args, &mut i, "--spec")?),
            "--targets" => targets = Some(PathBuf::from(take_flag_value(args, &mut i, "--targets")?)),
            "--target" => target_id = Some(take_flag_value(args, &mut i, "--target")?),
            "--requirements" => {
                requirements = Some(PathBuf::from(take_flag_value(
                    args,
                    &mut i,
                    "--requirements",
                )?))
            }
            "--json" => json_out = true,
            other => {
                return Err(CliParseError::new(format!(
                    "unexpected argument '{other}' for 'plan-compute'"
                )))
            }
        }
        i += 1;
    }

    let spec = spec.ok_or_else(|| {
        CliParseError::new("'plan-compute' requires --spec <json-file-or-stdin>")
    })?;
    let targets = targets.ok_or_else(|| {
        CliParseError::new("'plan-compute' requires --targets <json-file>")
    })?;

    Ok(CliCommand::PlanCompute {
        spec,
        targets,
        target_id,
        requirements,
        json: json_out,
    })
}

fn parse_lineage_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    let Some(action) = args.first() else {
        return Err(CliParseError::new(
            "'lineage' requires a subcommand: 'verify' or 'export'",
        ));
    };
    match action.as_str() {
        "-h" | "--help" => Ok(CliCommand::Help),
        "verify" => {
            let mut workspace: Option<PathBuf> = None;
            let mut json_out = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help),
                    "--workspace" => {
                        workspace = Some(PathBuf::from(take_flag_value(
                            args,
                            &mut i,
                            "--workspace",
                        )?))
                    }
                    "--json" => json_out = true,
                    other => {
                        return Err(CliParseError::new(format!(
                            "unexpected argument '{other}' for 'lineage verify'"
                        )))
                    }
                }
                i += 1;
            }
            let workspace = workspace.ok_or_else(|| {
                CliParseError::new("'lineage verify' requires --workspace <dir>")
            })?;
            Ok(CliCommand::Lineage(LineageSubcommand::Verify {
                workspace,
                json: json_out,
            }))
        }
        "export" => {
            let mut workspace: Option<PathBuf> = None;
            let mut format: Option<LineageExportFormat> = None;
            let mut output: Option<PathBuf> = None;
            let mut json_out = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help),
                    "--workspace" => {
                        workspace = Some(PathBuf::from(take_flag_value(
                            args,
                            &mut i,
                            "--workspace",
                        )?))
                    }
                    "--format" => {
                        let raw = take_flag_value(args, &mut i, "--format")?;
                        format = Some(match raw.to_ascii_lowercase().as_str() {
                            "provo" | "prov-o" => LineageExportFormat::Provo,
                            "stac" => LineageExportFormat::Stac,
                            _ => {
                                return Err(CliParseError::new(format!(
                                    "unsupported lineage export format '{raw}'; expected 'provo' or 'stac'"
                                )))
                            }
                        });
                    }
                    "--output" => {
                        output = Some(PathBuf::from(take_flag_value(args, &mut i, "--output")?))
                    }
                    "--json" => json_out = true,
                    other => {
                        return Err(CliParseError::new(format!(
                            "unexpected argument '{other}' for 'lineage export'"
                        )))
                    }
                }
                i += 1;
            }
            let workspace = workspace.ok_or_else(|| {
                CliParseError::new("'lineage export' requires --workspace <dir>")
            })?;
            let format = format.ok_or_else(|| {
                CliParseError::new("'lineage export' requires --format <provo|stac>")
            })?;
            Ok(CliCommand::Lineage(LineageSubcommand::Export {
                workspace,
                format,
                output,
                json: json_out,
            }))
        }
        other => Err(CliParseError::new(format!(
            "unknown 'lineage' subcommand '{other}'; expected 'verify' or 'export'"
        ))),
    }
}

fn parse_checkpoint_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    let Some(action) = args.first() else {
        return Err(CliParseError::new(
            "'checkpoint' requires a subcommand: 'list', 'create', or 'rewind'",
        ));
    };
    match action.as_str() {
        "-h" | "--help" => Ok(CliCommand::Help),
        "list" => {
            let mut workspace: Option<PathBuf> = None;
            let mut session_id = DEFAULT_SESSION_ID.to_owned();
            let mut json_out = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help),
                    "--workspace" => {
                        workspace = Some(PathBuf::from(take_flag_value(
                            args,
                            &mut i,
                            "--workspace",
                        )?))
                    }
                    "--session" => session_id = take_flag_value(args, &mut i, "--session")?,
                    "--json" => json_out = true,
                    other => {
                        return Err(CliParseError::new(format!(
                            "unexpected argument '{other}' for 'checkpoint list'"
                        )))
                    }
                }
                i += 1;
            }
            let workspace = workspace.ok_or_else(|| {
                CliParseError::new("'checkpoint list' requires --workspace <dir>")
            })?;
            Ok(CliCommand::Checkpoint(CheckpointSubcommand::List {
                workspace,
                session_id,
                json: json_out,
            }))
        }
        "create" => {
            let mut workspace: Option<PathBuf> = None;
            let mut session_id = DEFAULT_SESSION_ID.to_owned();
            let mut run_id = DEFAULT_RUN_ID.to_owned();
            let mut step_index: u64 = 0;
            let mut branch: Option<String> = None;
            let mut checkpoint_id: Option<String> = None;
            let mut parent: Option<String> = None;
            let mut json_out = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help),
                    "--workspace" => {
                        workspace = Some(PathBuf::from(take_flag_value(
                            args,
                            &mut i,
                            "--workspace",
                        )?))
                    }
                    "--session" => session_id = take_flag_value(args, &mut i, "--session")?,
                    "--run-id" => run_id = take_flag_value(args, &mut i, "--run-id")?,
                    "--step" => {
                        let raw = take_flag_value(args, &mut i, "--step")?;
                        step_index = raw.parse::<u64>().map_err(|_| {
                            CliParseError::new(format!(
                                "invalid integer '{raw}' for --step"
                            ))
                        })?;
                    }
                    "--branch" => branch = Some(take_flag_value(args, &mut i, "--branch")?),
                    "--checkpoint-id" => {
                        checkpoint_id = Some(take_flag_value(args, &mut i, "--checkpoint-id")?)
                    }
                    "--parent" => parent = Some(take_flag_value(args, &mut i, "--parent")?),
                    "--json" => json_out = true,
                    other => {
                        return Err(CliParseError::new(format!(
                            "unexpected argument '{other}' for 'checkpoint create'"
                        )))
                    }
                }
                i += 1;
            }
            let workspace = workspace.ok_or_else(|| {
                CliParseError::new("'checkpoint create' requires --workspace <dir>")
            })?;
            Ok(CliCommand::Checkpoint(CheckpointSubcommand::Create {
                workspace,
                session_id,
                run_id,
                step_index,
                branch,
                checkpoint_id,
                parent,
                json: json_out,
            }))
        }
        "rewind" => {
            let mut workspace: Option<PathBuf> = None;
            let mut session_id = DEFAULT_SESSION_ID.to_owned();
            let mut target_checkpoint_id: Option<String> = None;
            let mut mode = RewindMode::ConversationAndFiles;
            let mut branch: Option<String> = None;
            let mut new_branch: Option<String> = None;
            let mut materialize_files = true;
            let mut json_out = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "-h" | "--help" => return Ok(CliCommand::Help),
                    "--workspace" => {
                        workspace = Some(PathBuf::from(take_flag_value(
                            args,
                            &mut i,
                            "--workspace",
                        )?))
                    }
                    "--session" => session_id = take_flag_value(args, &mut i, "--session")?,
                    "--to" | "--checkpoint" => {
                        target_checkpoint_id = Some(take_flag_value(args, &mut i, "--to")?)
                    }
                    "--mode" => {
                        let raw = take_flag_value(args, &mut i, "--mode")?;
                        mode = parse_rewind_mode(&raw)?;
                    }
                    "--branch" => branch = Some(take_flag_value(args, &mut i, "--branch")?),
                    "--new-branch" => {
                        new_branch = Some(take_flag_value(args, &mut i, "--new-branch")?)
                    }
                    "--no-materialize" => materialize_files = false,
                    "--json" => json_out = true,
                    other => {
                        return Err(CliParseError::new(format!(
                            "unexpected argument '{other}' for 'checkpoint rewind'"
                        )))
                    }
                }
                i += 1;
            }
            let workspace = workspace.ok_or_else(|| {
                CliParseError::new("'checkpoint rewind' requires --workspace <dir>")
            })?;
            let target_checkpoint_id = target_checkpoint_id.ok_or_else(|| {
                CliParseError::new("'checkpoint rewind' requires --to <checkpoint-id>")
            })?;
            Ok(CliCommand::Checkpoint(CheckpointSubcommand::Rewind {
                workspace,
                session_id,
                target_checkpoint_id,
                mode,
                branch,
                new_branch,
                materialize_files,
                json: json_out,
            }))
        }
        other => Err(CliParseError::new(format!(
            "unknown 'checkpoint' subcommand '{other}'; expected 'list', 'create', or 'rewind'"
        ))),
    }
}

fn parse_rewind_mode(raw: &str) -> Result<RewindMode, CliParseError> {
    match raw.to_ascii_lowercase().as_str() {
        "conversation_and_files" => Ok(RewindMode::ConversationAndFiles),
        "conversation_only" => Ok(RewindMode::ConversationOnly),
        "files_only" => Ok(RewindMode::FilesOnly),
        "fork_branch" => Ok(RewindMode::ForkBranch),
        _ => Err(CliParseError::new(format!(
            "invalid rewind mode '{raw}'; expected conversation_and_files, conversation_only, files_only, or fork_branch"
        ))),
    }
}

fn parse_serve_stdio_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    let mut auth_token_env: Option<String> = None;
    let mut workspace_root: Option<PathBuf> = None;
    let mut targets: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--auth-token-env" => {
                auth_token_env = Some(take_flag_value(args, &mut i, "--auth-token-env")?)
            }
            "--workspace-root" => {
                workspace_root = Some(PathBuf::from(take_flag_value(
                    args,
                    &mut i,
                    "--workspace-root",
                )?))
            }
            "--targets" => {
                targets = Some(PathBuf::from(take_flag_value(args, &mut i, "--targets")?))
            }
            other => {
                return Err(CliParseError::new(format!(
                    "unexpected argument '{other}' for 'serve-stdio'"
                )))
            }
        }
        i += 1;
    }
    Ok(CliCommand::ServeStdio {
        auth_token_env,
        workspace_root,
        targets,
    })
}

fn parse_mcp_stdio_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    let mut workspace_root: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--workspace-root" => {
                workspace_root = Some(PathBuf::from(take_flag_value(
                    args,
                    &mut i,
                    "--workspace-root",
                )?))
            }
            other => {
                return Err(CliParseError::new(format!(
                    "unexpected argument '{other}' for 'mcp-stdio'"
                )))
            }
        }
        i += 1;
    }
    Ok(CliCommand::McpStdio { workspace_root })
}

// ---------------------------------------------------------------------------
// Core Pure-Rust Execution Primitives
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanComputeEnvelope {
    pub spec: ComputeJobSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirements: Option<ComputeJobRequirements>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanComputeOutput {
    pub selected_target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<TargetRecommendation>,
    pub plan: ComputeExecutionPlan,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum TargetsFileFormat {
    List(Vec<RegisteredComputeTarget>),
    Wrapped {
        targets: Vec<RegisteredComputeTarget>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageVerifyReport {
    pub valid: bool,
    pub workspace: String,
    pub lineage_path: String,
    pub entry_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointListOutput {
    pub session_id: String,
    pub checkpoints: Vec<CheckpointNode>,
    pub branches: BTreeMap<String, String>,
}

fn create_isolated_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = env::temp_dir().join(format!("{prefix}_{pid}_{nanos}_{seq}"));
    fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create temp directory '{}': {e}", dir.display()))?;
    Ok(dir)
}

/// Runs the deterministic offline EOStage-Bench Pilot 20 suite inside an isolated
/// temporary directory and cleans up the temporary directory afterward.
pub fn run_bench_pilot20_isolated() -> Result<PilotScorecard, String> {
    let temp_dir = create_isolated_temp_dir("eostage_cli_bench")?;
    let scorecard = bench_pilot::run_pilot20_suite(&temp_dir);
    let _ = fs::remove_dir_all(&temp_dir);
    Ok(scorecard)
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<String, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot access '{}': {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("refusing to read symlink '{}'", path.display()));
    }
    if !meta.is_file() {
        return Err(format!("'{}' is not a regular file", path.display()));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "file '{}' exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    fs::read_to_string(path).map_err(|e| format!("failed to read '{}': {e}", path.display()))
}

fn read_bounded_reader<R: BufRead>(reader: &mut R, max_bytes: usize) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut chunk)
            .map_err(|e| format!("failed to read stdin: {e}"))?;
        if n == 0 {
            break;
        }
        if buf.len().saturating_add(n) > max_bytes {
            return Err(format!(
                "stdin input exceeds maximum size of {max_bytes} bytes"
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8(buf).map_err(|e| format!("stdin is not valid UTF-8: {e}"))
}

fn load_registry_from_targets(
    targets: Vec<RegisteredComputeTarget>,
) -> Result<ComputeTargetRegistry, String> {
    let mut registry = ComputeTargetRegistry::new();
    for target in targets {
        registry
            .register(target)
            .map_err(|e| format!("failed to register compute target: {e}"))?;
    }
    Ok(registry)
}

fn load_registry_from_file(path: &Path) -> Result<ComputeTargetRegistry, String> {
    let raw = read_bounded_file(path, MAX_JSON_RPC_MESSAGE_BYTES)?;
    let parsed: TargetsFileFormat = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid targets JSON '{}': {e}", path.display()))?;
    let targets = match parsed {
        TargetsFileFormat::List(list) => list,
        TargetsFileFormat::Wrapped { targets } => targets,
    };
    load_registry_from_targets(targets)
}

fn parse_plan_compute_input(raw: &str) -> Result<PlanComputeEnvelope, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid compute spec JSON: {e}"))?;
    if val.get("spec").is_some() {
        serde_json::from_value::<PlanComputeEnvelope>(val)
            .map_err(|e| format!("invalid compute plan envelope JSON: {e}"))
    } else {
        let spec: ComputeJobSpec = serde_json::from_value(val)
            .map_err(|e| format!("invalid ComputeJobSpec JSON: {e}"))?;
        Ok(PlanComputeEnvelope {
            spec,
            target_id: None,
            requirements: None,
        })
    }
}

fn derive_requirements_from_spec(spec: &ComputeJobSpec) -> ComputeJobRequirements {
    ComputeJobRequirements {
        requires_gpu: spec.gpus > 0,
        min_cpus: spec.cpus,
        min_memory_mb: spec.memory_mb,
        estimated_walltime_sec: spec.walltime_sec,
        require_network_isolation: false,
        require_read_only_mounts: spec.input_mounts.iter().any(|m| m.read_only),
        estimated_data_bytes: None,
    }
}

/// Runs data-gravity target recommendation and dry-run plan generation without
/// executing any side effects.
pub fn execute_plan_compute(
    registry: &ComputeTargetRegistry,
    spec: &ComputeJobSpec,
    explicit_target_id: Option<&str>,
    requirements: Option<&ComputeJobRequirements>,
) -> Result<PlanComputeOutput, String> {
    let mut uris: Vec<DataUri> = spec.input_mounts.iter().map(|m| m.uri.clone()).collect();
    if uris.is_empty() {
        uris.push(spec.script_uri.clone());
    }

    let derived;
    let effective_reqs = match requirements {
        Some(r) => r,
        None => {
            derived = derive_requirements_from_spec(spec);
            &derived
        }
    };

    let recommendation = match explicit_target_id {
        Some(_) => registry.recommend_target(&uris, effective_reqs).ok(),
        None => Some(
            registry
                .recommend_target(&uris, effective_reqs)
                .map_err(|e| format!("target recommendation failed: {e}"))?,
        ),
    };

    let selected_target_id = match explicit_target_id {
        Some(tid) => tid.to_owned(),
        None => match &recommendation {
            Some(rec) => rec.target_id.clone(),
            None => {
                return Err("unable to select a compute target".to_owned());
            }
        },
    };

    let plan = registry
        .plan_job(&selected_target_id, spec)
        .map_err(|e| format!("plan_job failed for target '{selected_target_id}': {e}"))?;

    let warnings = plan.warnings.clone();
    Ok(PlanComputeOutput {
        selected_target_id,
        recommendation,
        plan,
        warnings,
    })
}

fn resolve_safe_lineage_path(workspace: &Path) -> Result<PathBuf, String> {
    let ws_meta = fs::symlink_metadata(workspace)
        .map_err(|e| format!("cannot inspect workspace '{}': {e}", workspace.display()))?;
    if ws_meta.file_type().is_symlink() {
        return Err(format!(
            "workspace '{}' is a symlink; failing closed",
            workspace.display()
        ));
    }
    if !ws_meta.is_dir() {
        return Err(format!(
            "workspace '{}' is not a directory",
            workspace.display()
        ));
    }
    let canon_ws = fs::canonicalize(workspace)
        .map_err(|e| format!("failed to canonicalize workspace '{}': {e}", workspace.display()))?;

    let dot_eostage = workspace.join(".eostage");
    let dot_meta = fs::symlink_metadata(&dot_eostage)
        .map_err(|e| format!("cannot inspect '{}': {e}", dot_eostage.display()))?;
    if dot_meta.file_type().is_symlink() {
        return Err(format!(
            "lineage directory '{}' is a symlink; failing closed",
            dot_eostage.display()
        ));
    }
    if !dot_meta.is_dir() {
        return Err(format!(
            "'{}' is not a directory",
            dot_eostage.display()
        ));
    }

    let lineage_path = dot_eostage.join("lineage.jsonl");
    let lin_meta = fs::symlink_metadata(&lineage_path)
        .map_err(|e| format!("cannot inspect '{}': {e}", lineage_path.display()))?;
    if lin_meta.file_type().is_symlink() {
        return Err(format!(
            "lineage file '{}' is a symlink; failing closed",
            lineage_path.display()
        ));
    }
    if !lin_meta.is_file() {
        return Err(format!(
            "lineage path '{}' is not a regular file",
            lineage_path.display()
        ));
    }

    let canon_lineage = fs::canonicalize(&lineage_path).map_err(|e| {
        format!(
            "failed to canonicalize '{}': {e}",
            lineage_path.display()
        )
    })?;
    if !canon_lineage.starts_with(&canon_ws) {
        return Err(format!(
            "lineage path '{}' escapes workspace root '{}'",
            canon_lineage.display(),
            canon_ws.display()
        ));
    }

    Ok(canon_lineage)
}

/// Verifies `.eostage/lineage.jsonl` SHA-256 hash chain, failing closed on
/// broken hashes, tampering, or symlinks.
pub fn verify_workspace_lineage(workspace: &Path) -> LineageVerifyReport {
    let default_lineage = workspace.join(".eostage").join("lineage.jsonl");
    let lineage_path = match resolve_safe_lineage_path(workspace) {
        Ok(p) => p,
        Err(err) => {
            return LineageVerifyReport {
                valid: false,
                workspace: workspace.display().to_string(),
                lineage_path: default_lineage.display().to_string(),
                entry_count: 0,
                error: Some(err),
            };
        }
    };

    match geo_compute::verify_lineage_chain(&lineage_path) {
        Ok(entry_count) => LineageVerifyReport {
            valid: true,
            workspace: workspace.display().to_string(),
            lineage_path: lineage_path.display().to_string(),
            entry_count,
            error: None,
        },
        Err(err) => LineageVerifyReport {
            valid: false,
            workspace: workspace.display().to_string(),
            lineage_path: lineage_path.display().to_string(),
            entry_count: 0,
            error: Some(err.to_string()),
        },
    }
}

/// Exports verified workspace lineage as PROV-O JSON-LD or STAC Processing JSON.
pub fn export_workspace_lineage_value(
    workspace: &Path,
    format: LineageExportFormat,
) -> Result<Value, String> {
    let report = verify_workspace_lineage(workspace);
    if !report.valid {
        return Err(report
            .error
            .unwrap_or_else(|| "lineage verification failed".to_owned()));
    }
    let bundle =
        lineage_export::export_workspace_lineage(workspace, &LineageExportOptions::default())
            .map_err(|e| format!("lineage export failed: {e}"))?;
    Ok(match format {
        LineageExportFormat::Provo => bundle.prov_jsonld,
        LineageExportFormat::Stac => bundle.stac_processing,
    })
}

fn ensure_safe_workspace_dir(workspace: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(workspace)
        .map_err(|e| format!("cannot inspect workspace '{}': {e}", workspace.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "workspace '{}' is a symlink; failing closed",
            workspace.display()
        ));
    }
    if !meta.is_dir() {
        return Err(format!(
            "workspace '{}' is not a directory",
            workspace.display()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Bounded Line-Delimited Stdio Transport Helpers
// ---------------------------------------------------------------------------

enum BoundedLineRead {
    Eof,
    Line(String),
    Oversized,
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<BoundedLineRead, std::io::Error> {
    let mut collected: Vec<u8> = Vec::new();
    let mut oversized = false;

    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if collected.is_empty() && !oversized {
                return Ok(BoundedLineRead::Eof);
            }
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            if !oversized {
                let slice = &available[..nl_pos];
                if collected.len().saturating_add(slice.len()) > max_bytes {
                    oversized = true;
                    collected.clear();
                } else {
                    collected.extend_from_slice(slice);
                }
            }
            reader.consume(nl_pos + 1);
            break;
        }
        let len = available.len();
        if !oversized {
            if collected.len().saturating_add(len) > max_bytes {
                oversized = true;
                collected.clear();
            } else {
                collected.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }

    if oversized {
        return Ok(BoundedLineRead::Oversized);
    }
    if collected.ends_with(b"\r") {
        collected.pop();
    }
    let line = String::from_utf8(collected)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(BoundedLineRead::Line(line))
}

fn write_json_line<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<(), String> {
    let encoded = serde_json::to_string(value)
        .map_err(|e| format!("failed to serialize JSON response: {e}"))?;
    writeln!(writer, "{encoded}").map_err(|e| format!("failed to write response: {e}"))?;
    writer
        .flush()
        .map_err(|e| format!("failed to flush response: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Control-Plane JSON-RPC 2.0 Stdio Server (`serve-stdio`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct ServeStdioConfig {
    pub auth: Option<BearerTokenAuth>,
    pub workspace_root: Option<PathBuf>,
    pub registry: ComputeTargetRegistry,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StdioRpcEnvelope {
    jsonrpc: String,
    id: JsonRpcId,
    method: String,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    authorization: Option<String>,
    #[serde(default)]
    auth_token: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceListParams {
    #[serde(default)]
    root: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ComputePlanRpcParams {
    #[serde(default)]
    targets: Option<Vec<RegisteredComputeTarget>>,
    spec: ComputeJobSpec,
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    requirements: Option<ComputeJobRequirements>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LineageVerifyRpcParams {
    workspace: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyRpcParams {}

fn is_control_plane_v1_method(method: &str) -> bool {
    matches!(
        method,
        "health_check"
            | "list_targets"
            | "plan_compute_job"
            | "submit_compute_job"
            | "poll_compute_job"
            | "cancel_compute_job"
            | "stream_run_events"
    )
}

fn validate_stdio_id(id: &JsonRpcId) -> Result<(), JsonRpcError> {
    if let JsonRpcId::String(s) = id {
        if s.is_empty()
            || s.len() > 128
            || s.chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                "invalid JSON-RPC string id",
            ));
        }
    }
    Ok(())
}

fn list_workspaces_under(root: &Path) -> Result<Vec<Value>, String> {
    ensure_safe_workspace_dir(root)?;
    let mut entries = Vec::new();

    if root.join(".eostage").is_dir() || root.join("workspace.json").is_file() {
        entries.push(json!({
            "name": root.file_name().and_then(|n| n.to_str()).unwrap_or("workspace"),
            "path": root.display().to_string(),
            "has_lineage": root.join(".eostage").join("lineage.jsonl").is_file(),
        }));
    }

    let read_dir = fs::read_dir(root)
        .map_err(|e| format!("failed to list '{}': {e}", root.display()))?;
    for item in read_dir {
        let Ok(entry) = item else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let has_eostage = path.join(".eostage").is_dir();
        let has_manifest = path.join("workspace.json").is_file();
        if has_eostage || has_manifest {
            entries.push(json!({
                "name": entry.file_name().to_string_lossy().into_owned(),
                "path": path.display().to_string(),
                "has_lineage": path.join(".eostage").join("lineage.jsonl").is_file(),
            }));
        }
    }

    entries.sort_by(|a, b| {
        let pa = a.get("path").and_then(Value::as_str).unwrap_or("");
        let pb = b.get("path").and_then(Value::as_str).unwrap_or("");
        pa.cmp(pb)
    });
    Ok(entries)
}

/// Processes a single JSON-RPC 2.0 request line for `serve-stdio` and returns
/// a validated `ControlPlaneResponse`.
pub fn dispatch_control_plane_line(line: &str, config: &ServeStdioConfig) -> ControlPlaneResponse {
    if line.len() > MAX_JSON_RPC_MESSAGE_BYTES {
        return ControlPlaneResponse::err(
            JsonRpcId::Number(0),
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                format!(
                    "JSON-RPC payload {} bytes exceeds maximum {MAX_JSON_RPC_MESSAGE_BYTES} bytes",
                    line.len()
                ),
            ),
        );
    }

    let raw_val: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(err) => {
            return ControlPlaneResponse::err(
                JsonRpcId::Number(0),
                JsonRpcError::new(JSON_RPC_PARSE_ERROR, format!("parse error: {err}")),
            );
        }
    };

    let fallback_id = raw_val
        .get("id")
        .and_then(|v| serde_json::from_value::<JsonRpcId>(v.clone()).ok())
        .unwrap_or(JsonRpcId::Number(0));

    let envelope: StdioRpcEnvelope = match serde_json::from_value(raw_val) {
        Ok(env) => env,
        Err(err) => {
            return ControlPlaneResponse::err(
                fallback_id,
                JsonRpcError::new(
                    JSON_RPC_INVALID_REQUEST,
                    format!("invalid JSON-RPC request envelope: {err}"),
                ),
            );
        }
    };

    if envelope.jsonrpc != JSON_RPC_VERSION {
        return ControlPlaneResponse::err(
            envelope.id,
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                format!(
                    "expected jsonrpc '{JSON_RPC_VERSION}', got '{}'",
                    envelope.jsonrpc
                ),
            ),
        );
    }

    if let Err(err) = validate_stdio_id(&envelope.id) {
        return ControlPlaneResponse::err(JsonRpcId::Number(0), err);
    }

    if let Some(auth) = config.auth.as_ref() {
        let auth_res = if let Some(header) = envelope.authorization.as_deref() {
            auth.verify_authorization_header(Some(header))
        } else if let Some(tok) = envelope.auth_token.as_deref() {
            auth.verify_raw_token(tok)
        } else {
            auth.verify_authorization_header(None)
        };
        if auth_res.is_err() {
            return ControlPlaneResponse::err(
                envelope.id,
                JsonRpcError::new(CONTROL_PLANE_UNAUTHORIZED, "unauthorized"),
            );
        }
    }

    if is_control_plane_v1_method(&envelope.method) {
        return dispatch_v1_protocol_request(envelope, config);
    }

    let params_obj = if envelope.params.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        envelope.params
    };

    match envelope.method.as_str() {
        "health.ping" => {
            if let Err(err) = serde_json::from_value::<EmptyRpcParams>(params_obj) {
                return ControlPlaneResponse::err(
                    envelope.id,
                    JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                );
            }
            let payload = json!({
                "protocol_version": CONTROL_PLANE_PROTOCOL_VERSION,
                "status": "ok",
                "cli_version": CLI_VERSION,
                "registered_targets": config.registry.list_capabilities().len(),
            });
            response_ok_or_internal(envelope.id, &payload)
        }
        "workspace.list" => {
            let params: WorkspaceListParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return ControlPlaneResponse::err(
                        envelope.id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            let root = match params.root {
                Some(r) => PathBuf::from(r),
                None => match config.workspace_root.clone() {
                    Some(r) => r,
                    None => env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                },
            };
            match list_workspaces_under(&root) {
                Ok(workspaces) => response_ok_or_internal(
                    envelope.id,
                    &json!({
                        "root": root.display().to_string(),
                        "workspaces": workspaces,
                    }),
                ),
                Err(err) => ControlPlaneResponse::err(
                    envelope.id,
                    JsonRpcError::new(CONTROL_PLANE_VALIDATION_FAILED, err),
                ),
            }
        }
        "compute.plan" => {
            let params: ComputePlanRpcParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return ControlPlaneResponse::err(
                        envelope.id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            let local_registry;
            let active_registry = match params.targets {
                Some(targets) => match load_registry_from_targets(targets) {
                    Ok(reg) => {
                        local_registry = reg;
                        &local_registry
                    }
                    Err(err) => {
                        return ControlPlaneResponse::err(
                            envelope.id,
                            JsonRpcError::new(CONTROL_PLANE_VALIDATION_FAILED, err),
                        );
                    }
                },
                None => &config.registry,
            };
            match execute_plan_compute(
                active_registry,
                &params.spec,
                params.target_id.as_deref(),
                params.requirements.as_ref(),
            ) {
                Ok(out) => response_ok_or_internal(envelope.id, &out),
                Err(err) => ControlPlaneResponse::err(
                    envelope.id,
                    JsonRpcError::new(CONTROL_PLANE_VALIDATION_FAILED, err),
                ),
            }
        }
        "lineage.verify" => {
            let params: LineageVerifyRpcParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return ControlPlaneResponse::err(
                        envelope.id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            let report = verify_workspace_lineage(Path::new(&params.workspace));
            response_ok_or_internal(envelope.id, &report)
        }
        "bench.run" => {
            if let Err(err) = serde_json::from_value::<EmptyRpcParams>(params_obj) {
                return ControlPlaneResponse::err(
                    envelope.id,
                    JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                );
            }
            match run_bench_pilot20_isolated() {
                Ok(scorecard) => response_ok_or_internal(envelope.id, &scorecard),
                Err(err) => ControlPlaneResponse::err(
                    envelope.id,
                    JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, err),
                ),
            }
        }
        other => ControlPlaneResponse::err(
            envelope.id,
            JsonRpcError::new(
                JSON_RPC_METHOD_NOT_FOUND,
                format!("method not found: {other}"),
            ),
        ),
    }
}

fn dispatch_v1_protocol_request(
    envelope: StdioRpcEnvelope,
    config: &ServeStdioConfig,
) -> ControlPlaneResponse {
    let clean_json = match serde_json::to_string(&json!({
        "jsonrpc": envelope.jsonrpc,
        "id": envelope.id,
        "method": envelope.method,
        "params": envelope.params,
    })) {
        Ok(s) => s,
        Err(err) => {
            return ControlPlaneResponse::err(
                envelope.id,
                JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, err.to_string()),
            );
        }
    };

    let cp_req = match ControlPlaneRequest::from_json_str(&clean_json) {
        Ok(req) => req,
        Err(err) => {
            return ControlPlaneResponse::err(
                envelope.id,
                JsonRpcError::new(JSON_RPC_INVALID_REQUEST, err.to_string()),
            );
        }
    };

    let typed = match cp_req.parse_typed() {
        Ok(t) => t,
        Err(rpc_err) => return ControlPlaneResponse::err(cp_req.id, rpc_err),
    };

    match typed {
        TypedControlPlaneRequest::HealthCheck(_) => {
            let res = HealthCheckResult {
                protocol_version: CONTROL_PLANE_PROTOCOL_VERSION.to_owned(),
                status: "ok".to_owned(),
                bind_addr: "stdio".to_owned(),
                registered_targets: config.registry.list_capabilities().len(),
            };
            response_ok_or_internal(cp_req.id, &res)
        }
        TypedControlPlaneRequest::ListTargets(_) => {
            let res = ListTargetsResult {
                targets: config.registry.list_capabilities(),
            };
            response_ok_or_internal(cp_req.id, &res)
        }
        TypedControlPlaneRequest::PlanComputeJob(p) => {
            match execute_plan_compute(
                &config.registry,
                &p.spec,
                p.target_id.as_deref(),
                p.requirements.as_ref(),
            ) {
                Ok(out) => {
                    let res = PlanComputeJobResult {
                        plan: out.plan,
                        recommendation: out.recommendation,
                    };
                    response_ok_or_internal(cp_req.id, &res)
                }
                Err(err) => {
                    let code = if err.contains("unavailable") {
                        CONTROL_PLANE_TARGET_NOT_FOUND
                    } else {
                        CONTROL_PLANE_VALIDATION_FAILED
                    };
                    ControlPlaneResponse::err(cp_req.id, JsonRpcError::new(code, err))
                }
            }
        }
        TypedControlPlaneRequest::SubmitComputeJob(_)
        | TypedControlPlaneRequest::PollComputeJob(_)
        | TypedControlPlaneRequest::CancelComputeJob(_)
        | TypedControlPlaneRequest::StreamRunEvents(_) => {
            let method_name = match cp_req.method {
                ControlPlaneMethod::SubmitComputeJob => "submit_compute_job",
                ControlPlaneMethod::PollComputeJob => "poll_compute_job",
                ControlPlaneMethod::CancelComputeJob => "cancel_compute_job",
                ControlPlaneMethod::StreamRunEvents => "stream_run_events",
                _ => "unsupported",
            };
            ControlPlaneResponse::err(
                cp_req.id,
                JsonRpcError::new(
                    JSON_RPC_METHOD_NOT_FOUND,
                    format!(
                        "method '{method_name}' requires daemon runtime; headless stdio driver supports read-only planning and verification"
                    ),
                ),
            )
        }
    }
}

fn response_ok_or_internal<T: Serialize>(id: JsonRpcId, payload: &T) -> ControlPlaneResponse {
    match ControlPlaneResponse::ok(id.clone(), payload) {
        Ok(resp) => resp,
        Err(err) => ControlPlaneResponse::err(
            id,
            JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, err.to_string()),
        ),
    }
}

/// Runs the bounded line-delimited JSON-RPC 2.0 control-plane stdio loop.
pub fn run_serve_stdio_loop<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    config: &ServeStdioConfig,
) -> Result<(), String> {
    loop {
        match read_bounded_line(reader, MAX_JSON_RPC_MESSAGE_BYTES) {
            Ok(BoundedLineRead::Eof) => break,
            Ok(BoundedLineRead::Oversized) => {
                let resp = ControlPlaneResponse::err(
                    JsonRpcId::Number(0),
                    JsonRpcError::new(
                        JSON_RPC_INVALID_REQUEST,
                        format!(
                            "JSON-RPC message exceeds maximum {MAX_JSON_RPC_MESSAGE_BYTES} bytes"
                        ),
                    ),
                );
                write_json_line(writer, &resp)?;
            }
            Ok(BoundedLineRead::Line(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let resp = dispatch_control_plane_line(trimmed, config);
                write_json_line(writer, &resp)?;
            }
            Err(err) => {
                let resp = ControlPlaneResponse::err(
                    JsonRpcId::Number(0),
                    JsonRpcError::new(JSON_RPC_PARSE_ERROR, format!("stream read error: {err}")),
                );
                write_json_line(writer, &resp)?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal Spec-Compliant MCP Stdio Tool Bridge (`mcp-stdio`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpRequestEnvelope {
    jsonrpc: String,
    #[serde(default)]
    id: Option<JsonRpcId>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpPhysicsGuardArgs {
    #[serde(default)]
    preflight: Option<PhysicsPreflightContext>,
    #[serde(default)]
    postflight: Vec<PostflightArtifactContext>,
    #[serde(default)]
    script_rel_path: Option<String>,
    #[serde(default)]
    script_content: Option<String>,
    #[serde(default)]
    input_crs: Option<String>,
    #[serde(default)]
    sar_mean_coherence: Option<f64>,
    #[serde(default)]
    sar_scenes: Vec<SarSceneMeta>,
}

fn mcp_tool_definitions() -> Value {
    json!({
        "tools": [
            {
                "name": "eo_physics_guard_check",
                "description": "Evaluates EOStage deterministic 4-domain scientific physics guardrails (vertical datum, CRS, SAR/InSAR coherence/orbit/dB, optical radiometry and unsafe serialization).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "preflight": { "type": "object" },
                        "postflight": { "type": "array", "items": { "type": "object" } },
                        "script_rel_path": { "type": "string" },
                        "script_content": { "type": "string" },
                        "input_crs": { "type": "string" },
                        "sar_mean_coherence": { "type": "number" },
                        "sar_scenes": { "type": "array", "items": { "type": "object" } }
                    }
                }
            },
            {
                "name": "eo_compute_plan",
                "description": "Validates ComputeJobSpec and targets, runs TB-scale data-gravity routing, and emits a dry-run ComputeExecutionPlan without side effects.",
                "inputSchema": {
                    "type": "object",
                    "required": ["targets", "spec"],
                    "properties": {
                        "targets": { "type": "array", "items": { "type": "object" } },
                        "spec": { "type": "object" },
                        "target_id": { "type": "string" },
                        "requirements": { "type": "object" }
                    }
                }
            },
            {
                "name": "eo_lineage_verify",
                "description": "Verifies a workspace's .eostage/lineage.jsonl SHA-256 hash chain offline, failing closed on tampering or symlinks.",
                "inputSchema": {
                    "type": "object",
                    "required": ["workspace"],
                    "properties": {
                        "workspace": { "type": "string" }
                    }
                }
            },
            {
                "name": "eo_bench_pilot20",
                "description": "Runs the deterministic offline EOStage-Bench Pilot 20 scientific guardrail benchmark suite.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            }
        ]
    })
}

fn mcp_tool_result(payload: &impl Serialize) -> Result<Value, JsonRpcError> {
    let structured = serde_json::to_value(payload)
        .map_err(|e| JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, e.to_string()))?;
    let text = serde_json::to_string_pretty(&structured)
        .map_err(|e| JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, e.to_string()))?;
    Ok(json!({
        "content": [
            {
                "type": "text",
                "text": text,
            }
        ],
        "structuredContent": structured,
        "isError": false,
    }))
}

fn execute_mcp_tool(name: &str, arguments: Value) -> Result<Value, JsonRpcError> {
    let args_obj = if arguments.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        arguments
    };

    match name {
        "eo_physics_guard_check" => {
            let parsed: McpPhysicsGuardArgs = serde_json::from_value(args_obj)
                .map_err(|e| JsonRpcError::new(JSON_RPC_INVALID_PARAMS, e.to_string()))?;

            let mut combined = PhysicsGuardReport::default();

            let has_shorthand = parsed.script_rel_path.is_some()
                || parsed.script_content.is_some()
                || parsed.input_crs.is_some()
                || parsed.sar_mean_coherence.is_some()
                || !parsed.sar_scenes.is_empty();

            if let Some(mut ctx) = parsed.preflight {
                if let Some(coh) = parsed.sar_mean_coherence {
                    ctx.sar_scenes.push(SarSceneMeta {
                        scene_id: "scene_0".to_owned(),
                        mean_coherence: Some(coh),
                        ..Default::default()
                    });
                }
                combined.merge(physics_guard::evaluate_preflight(&ctx));
            } else if has_shorthand {
                let mut scenes = parsed.sar_scenes;
                if let Some(coh) = parsed.sar_mean_coherence {
                    scenes.push(SarSceneMeta {
                        scene_id: "scene_0".to_owned(),
                        mean_coherence: Some(coh),
                        ..Default::default()
                    });
                }
                let ctx = PhysicsPreflightContext {
                    script_rel_path: parsed.script_rel_path,
                    script_content: parsed.script_content,
                    input_crs: parsed.input_crs,
                    sar_scenes: scenes,
                    ..Default::default()
                };
                combined.merge(physics_guard::evaluate_preflight(&ctx));
            }

            if !parsed.postflight.is_empty() {
                combined.merge(physics_guard::evaluate_postflight(&parsed.postflight));
            }

            mcp_tool_result(&combined)
        }
        "eo_compute_plan" => {
            let params: ComputePlanRpcParams = serde_json::from_value(args_obj)
                .map_err(|e| JsonRpcError::new(JSON_RPC_INVALID_PARAMS, e.to_string()))?;
            let targets = params.targets.ok_or_else(|| {
                JsonRpcError::new(
                    JSON_RPC_INVALID_PARAMS,
                    "eo_compute_plan requires 'targets' array",
                )
            })?;
            let registry = load_registry_from_targets(targets)
                .map_err(|e| JsonRpcError::new(JSON_RPC_INVALID_PARAMS, e))?;
            let out = execute_plan_compute(
                &registry,
                &params.spec,
                params.target_id.as_deref(),
                params.requirements.as_ref(),
            )
            .map_err(|e| JsonRpcError::new(CONTROL_PLANE_VALIDATION_FAILED, e))?;
            mcp_tool_result(&out)
        }
        "eo_lineage_verify" => {
            let params: LineageVerifyRpcParams = serde_json::from_value(args_obj)
                .map_err(|e| JsonRpcError::new(JSON_RPC_INVALID_PARAMS, e.to_string()))?;
            let report = verify_workspace_lineage(Path::new(&params.workspace));
            mcp_tool_result(&report)
        }
        "eo_bench_pilot20" => {
            let _: EmptyRpcParams = serde_json::from_value(args_obj)
                .map_err(|e| JsonRpcError::new(JSON_RPC_INVALID_PARAMS, e.to_string()))?;
            let scorecard = run_bench_pilot20_isolated()
                .map_err(|e| JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, e))?;
            mcp_tool_result(&scorecard)
        }
        other => Err(JsonRpcError::new(
            JSON_RPC_INVALID_PARAMS,
            format!("unknown tool: {other}"),
        )),
    }
}

/// Processes a single JSON-RPC 2.0 line for `mcp-stdio`. Returns `None` for
/// valid JSON-RPC notifications (no `id`).
pub fn dispatch_mcp_line(line: &str) -> Option<ControlPlaneResponse> {
    if line.len() > MAX_JSON_RPC_MESSAGE_BYTES {
        return Some(ControlPlaneResponse::err(
            JsonRpcId::Number(0),
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                format!(
                    "MCP JSON-RPC message exceeds maximum {MAX_JSON_RPC_MESSAGE_BYTES} bytes"
                ),
            ),
        ));
    }

    let raw_val: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(err) => {
            return Some(ControlPlaneResponse::err(
                JsonRpcId::Number(0),
                JsonRpcError::new(JSON_RPC_PARSE_ERROR, format!("parse error: {err}")),
            ));
        }
    };

    let fallback_id = raw_val
        .get("id")
        .and_then(|v| serde_json::from_value::<JsonRpcId>(v.clone()).ok())
        .unwrap_or(JsonRpcId::Number(0));

    let envelope: McpRequestEnvelope = match serde_json::from_value(raw_val) {
        Ok(env) => env,
        Err(err) => {
            return Some(ControlPlaneResponse::err(
                fallback_id,
                JsonRpcError::new(
                    JSON_RPC_INVALID_REQUEST,
                    format!("invalid MCP request envelope: {err}"),
                ),
            ));
        }
    };

    if envelope.jsonrpc != JSON_RPC_VERSION {
        return Some(ControlPlaneResponse::err(
            envelope.id.unwrap_or(JsonRpcId::Number(0)),
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                format!(
                    "expected jsonrpc '{JSON_RPC_VERSION}', got '{}'",
                    envelope.jsonrpc
                ),
            ),
        ));
    }

    // Notifications omit `id` and expect no response.
    let Some(id) = envelope.id else {
        return None;
    };

    if let Err(err) = validate_stdio_id(&id) {
        return Some(ControlPlaneResponse::err(JsonRpcId::Number(0), err));
    }

    match envelope.method.as_str() {
        "initialize" => {
            let requested = envelope
                .params
                .get("protocolVersion")
                .and_then(Value::as_str);
            let negotiated = match requested {
                Some(MCP_PROTOCOL_VERSION_FALLBACK) => MCP_PROTOCOL_VERSION_FALLBACK,
                _ => MCP_PROTOCOL_VERSION_LATEST,
            };
            let payload = json!({
                "protocolVersion": negotiated,
                "capabilities": {
                    "tools": {
                        "listChanged": false
                    }
                },
                "serverInfo": {
                    "name": CLI_NAME,
                    "version": CLI_VERSION
                }
            });
            Some(response_ok_or_internal(id, &payload))
        }
        "ping" => Some(response_ok_or_internal(id, &json!({}))),
        "tools/list" => Some(response_ok_or_internal(id, &mcp_tool_definitions())),
        "tools/call" => {
            let params: McpToolCallParams = match serde_json::from_value(envelope.params) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    ));
                }
            };
            match execute_mcp_tool(&params.name, params.arguments) {
                Ok(result) => Some(response_ok_or_internal(id, &result)),
                Err(rpc_err) => Some(ControlPlaneResponse::err(id, rpc_err)),
            }
        }
        other => Some(ControlPlaneResponse::err(
            id,
            JsonRpcError::new(
                JSON_RPC_METHOD_NOT_FOUND,
                format!("MCP method not found: {other}"),
            ),
        )),
    }
}

/// Runs the bounded line-delimited MCP JSON-RPC 2.0 stdio bridge loop.
pub fn run_mcp_stdio_loop<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String> {
    loop {
        match read_bounded_line(reader, MAX_JSON_RPC_MESSAGE_BYTES) {
            Ok(BoundedLineRead::Eof) => break,
            Ok(BoundedLineRead::Oversized) => {
                let resp = ControlPlaneResponse::err(
                    JsonRpcId::Number(0),
                    JsonRpcError::new(
                        JSON_RPC_INVALID_REQUEST,
                        format!(
                            "MCP JSON-RPC message exceeds maximum {MAX_JSON_RPC_MESSAGE_BYTES} bytes"
                        ),
                    ),
                );
                write_json_line(writer, &resp)?;
            }
            Ok(BoundedLineRead::Line(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(resp) = dispatch_mcp_line(trimmed) {
                    write_json_line(writer, &resp)?;
                }
            }
            Err(err) => {
                let resp = ControlPlaneResponse::err(
                    JsonRpcId::Number(0),
                    JsonRpcError::new(JSON_RPC_PARSE_ERROR, format!("stream read error: {err}")),
                );
                write_json_line(writer, &resp)?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Top-Level CLI Command Dispatcher
// ---------------------------------------------------------------------------

/// Executes a parsed `CliCommand` against caller-provided stdio streams and
/// returns the process exit code (`0`, `1`, or `2`).
pub fn run_cli_with_io<R: BufRead, W: Write, E: Write>(
    cmd: CliCommand,
    stdin: &mut R,
    stdout: &mut W,
    stderr: &mut E,
) -> i32 {
    match cmd {
        CliCommand::Help => {
            let _ = write!(stdout, "{}", cli_usage());
            EXIT_OK
        }
        CliCommand::Version => {
            let _ = writeln!(stdout, "{CLI_NAME} {CLI_VERSION} ({CONTROL_PLANE_PROTOCOL_VERSION})");
            EXIT_OK
        }
        CliCommand::Bench { json } => match run_bench_pilot20_isolated() {
            Ok(scorecard) => {
                if json {
                    match scorecard.to_json_pretty() {
                        Ok(text) => {
                            let _ = writeln!(stdout, "{text}");
                        }
                        Err(err) => {
                            let _ = writeln!(stderr, "error: failed to serialize bench JSON: {err}");
                            return EXIT_RUNTIME_ERROR;
                        }
                    }
                } else {
                    let _ = writeln!(
                        stdout,
                        "EOStage-Bench Pilot 20 ({}): {}/{} passed ({:.1}%)",
                        scorecard.schema_version,
                        scorecard.passed_cases,
                        scorecard.total_cases,
                        scorecard.pass_rate * 100.0
                    );
                    for domain in &scorecard.domains {
                        let _ = writeln!(
                            stdout,
                            "  - {}: {}/{} passed",
                            domain.domain, domain.passed, domain.total
                        );
                    }
                }
                if scorecard.total_cases > 0 && scorecard.passed_cases == scorecard.total_cases {
                    EXIT_OK
                } else {
                    EXIT_RUNTIME_ERROR
                }
            }
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                EXIT_RUNTIME_ERROR
            }
        },
        CliCommand::PlanCompute {
            spec,
            targets,
            target_id,
            requirements,
            json,
        } => {
            let registry = match load_registry_from_file(&targets) {
                Ok(r) => r,
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    return EXIT_RUNTIME_ERROR;
                }
            };
            let raw_spec = if spec == "-" {
                match read_bounded_reader(stdin, MAX_JSON_RPC_MESSAGE_BYTES) {
                    Ok(s) => s,
                    Err(err) => {
                        let _ = writeln!(stderr, "error: {err}");
                        return EXIT_RUNTIME_ERROR;
                    }
                }
            } else {
                match read_bounded_file(Path::new(&spec), MAX_JSON_RPC_MESSAGE_BYTES) {
                    Ok(s) => s,
                    Err(err) => {
                        let _ = writeln!(stderr, "error: {err}");
                        return EXIT_RUNTIME_ERROR;
                    }
                }
            };
            let envelope = match parse_plan_compute_input(&raw_spec) {
                Ok(e) => e,
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    return EXIT_RUNTIME_ERROR;
                }
            };
            let cli_reqs = match requirements {
                Some(path) => match read_bounded_file(&path, MAX_JSON_RPC_MESSAGE_BYTES)
                    .and_then(|s| {
                        serde_json::from_str::<ComputeJobRequirements>(&s)
                            .map_err(|e| format!("invalid requirements JSON: {e}"))
                    }) {
                    Ok(r) => Some(r),
                    Err(err) => {
                        let _ = writeln!(stderr, "error: {err}");
                        return EXIT_RUNTIME_ERROR;
                    }
                },
                None => envelope.requirements,
            };
            let effective_target = target_id.or(envelope.target_id);
            match execute_plan_compute(
                &registry,
                &envelope.spec,
                effective_target.as_deref(),
                cli_reqs.as_ref(),
            ) {
                Ok(out) => {
                    if json {
                        match serde_json::to_string_pretty(&out) {
                            Ok(text) => {
                                let _ = writeln!(stdout, "{text}");
                            }
                            Err(err) => {
                                let _ = writeln!(stderr, "error: {err}");
                                return EXIT_RUNTIME_ERROR;
                            }
                        }
                    } else {
                        let _ = writeln!(
                            stdout,
                            "Selected target: {} ({:?})",
                            out.selected_target_id, out.plan.target_kind
                        );
                        if let Some(rec) = &out.recommendation {
                            let _ = writeln!(
                                stdout,
                                "Recommendation: score={} transfer_required={} ({})",
                                rec.score, rec.estimated_transfer_required, rec.rationale
                            );
                        }
                        let _ = writeln!(stdout, "Argv: {}", out.plan.argv.join(" "));
                        for warn in &out.warnings {
                            let _ = writeln!(stdout, "Warning: {warn}");
                        }
                    }
                    EXIT_OK
                }
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    EXIT_RUNTIME_ERROR
                }
            }
        }
        CliCommand::Lineage(sub) => match sub {
            LineageSubcommand::Verify { workspace, json } => {
                let report = verify_workspace_lineage(&workspace);
                if json {
                    match serde_json::to_string_pretty(&report) {
                        Ok(text) => {
                            let _ = writeln!(stdout, "{text}");
                        }
                        Err(err) => {
                            let _ = writeln!(stderr, "error: {err}");
                            return EXIT_RUNTIME_ERROR;
                        }
                    }
                } else if report.valid {
                    let _ = writeln!(
                        stdout,
                        "Lineage OK: {} verified entries ({})",
                        report.entry_count, report.lineage_path
                    );
                } else {
                    let _ = writeln!(
                        stderr,
                        "Lineage verification FAILED: {}",
                        report.error.as_deref().unwrap_or("unknown error")
                    );
                }
                if report.valid {
                    EXIT_OK
                } else {
                    EXIT_RUNTIME_ERROR
                }
            }
            LineageSubcommand::Export {
                workspace,
                format,
                output,
                json: _,
            } => match export_workspace_lineage_value(&workspace, format) {
                Ok(val) => {
                    let pretty = match serde_json::to_string_pretty(&val) {
                        Ok(s) => s,
                        Err(err) => {
                            let _ = writeln!(stderr, "error: {err}");
                            return EXIT_RUNTIME_ERROR;
                        }
                    };
                    if let Some(out_path) = output {
                        if fs::symlink_metadata(&out_path)
                            .is_ok_and(|meta| meta.file_type().is_symlink())
                        {
                            let _ = writeln!(
                                stderr,
                                "error: refusing to write to symlink '{}'",
                                out_path.display()
                            );
                            return EXIT_RUNTIME_ERROR;
                        }
                        if let Err(err) = fs::write(&out_path, format!("{pretty}\n")) {
                            let _ = writeln!(
                                stderr,
                                "error: failed to write '{}': {err}",
                                out_path.display()
                            );
                            return EXIT_RUNTIME_ERROR;
                        }
                    } else {
                        let _ = writeln!(stdout, "{pretty}");
                    }
                    EXIT_OK
                }
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    EXIT_RUNTIME_ERROR
                }
            },
        },
        CliCommand::Checkpoint(sub) => execute_checkpoint_cli(sub, stdout, stderr),
        CliCommand::ServeStdio {
            auth_token_env,
            workspace_root,
            targets,
        } => {
            let auth = match auth_token_env {
                Some(var_name) => match env::var(&var_name) {
                    Ok(token) => match BearerTokenAuth::new(token) {
                        Ok(a) => Some(a),
                        Err(err) => {
                            let _ = writeln!(
                                stderr,
                                "error: invalid bearer token in env '{var_name}': {err}"
                            );
                            return EXIT_RUNTIME_ERROR;
                        }
                    },
                    Err(_) => {
                        let _ = writeln!(
                            stderr,
                            "error: environment variable '{var_name}' is not set"
                        );
                        return EXIT_RUNTIME_ERROR;
                    }
                },
                None => None,
            };
            let registry = match targets {
                Some(path) => match load_registry_from_file(&path) {
                    Ok(r) => r,
                    Err(err) => {
                        let _ = writeln!(stderr, "error: {err}");
                        return EXIT_RUNTIME_ERROR;
                    }
                },
                None => ComputeTargetRegistry::new(),
            };
            let config = ServeStdioConfig {
                auth,
                workspace_root,
                registry,
            };
            match run_serve_stdio_loop(stdin, stdout, &config) {
                Ok(()) => EXIT_OK,
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    EXIT_RUNTIME_ERROR
                }
            }
        }
        CliCommand::McpStdio { workspace_root: _ } => match run_mcp_stdio_loop(stdin, stdout) {
            Ok(()) => EXIT_OK,
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                EXIT_RUNTIME_ERROR
            }
        },
    }
}

fn execute_checkpoint_cli<W: Write, E: Write>(
    sub: CheckpointSubcommand,
    stdout: &mut W,
    stderr: &mut E,
) -> i32 {
    match sub {
        CheckpointSubcommand::List {
            workspace,
            session_id,
            json,
        } => {
            if let Err(err) = ensure_safe_workspace_dir(&workspace) {
                let _ = writeln!(stderr, "error: {err}");
                return EXIT_RUNTIME_ERROR;
            }
            let store = CheckpointStore::new(workspace, SnapshotPolicy::default());
            let checkpoints = match store.list_checkpoints(&session_id) {
                Ok(c) => c,
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    return EXIT_RUNTIME_ERROR;
                }
            };
            let branches = match store.list_branches(&session_id) {
                Ok(b) => b,
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    return EXIT_RUNTIME_ERROR;
                }
            };
            let out = CheckpointListOutput {
                session_id,
                checkpoints,
                branches,
            };
            if json {
                match serde_json::to_string_pretty(&out) {
                    Ok(text) => {
                        let _ = writeln!(stdout, "{text}");
                    }
                    Err(err) => {
                        let _ = writeln!(stderr, "error: {err}");
                        return EXIT_RUNTIME_ERROR;
                    }
                }
            } else {
                let _ = writeln!(
                    stdout,
                    "Session '{}': {} checkpoint(s), {} branch(es)",
                    out.session_id,
                    out.checkpoints.len(),
                    out.branches.len()
                );
                for node in &out.checkpoints {
                    let _ = writeln!(
                        stdout,
                        "  - {} [branch={} step={} files={}]",
                        node.checkpoint_id,
                        node.branch_name,
                        node.step_index,
                        node.zone_w_manifest.len()
                    );
                }
            }
            EXIT_OK
        }
        CheckpointSubcommand::Create {
            workspace,
            session_id,
            run_id,
            step_index,
            branch,
            checkpoint_id,
            parent,
            json,
        } => {
            if let Err(err) = ensure_safe_workspace_dir(&workspace) {
                let _ = writeln!(stderr, "error: {err}");
                return EXIT_RUNTIME_ERROR;
            }
            let store = CheckpointStore::new(workspace, SnapshotPolicy::default());
            let req = CaptureCheckpointRequest {
                session_id,
                checkpoint_id,
                parent_checkpoint_id: parent,
                branch_name: branch,
                event_seq: step_index,
                run_id,
                step_index,
                explicit_touched_paths: None,
                union_explicit_with_manifest_diff: true,
                lineage_head_sha256: None,
                branch_summary: None,
            };
            match store.capture_checkpoint(req) {
                Ok(node) => {
                    if json {
                        match serde_json::to_string_pretty(&node) {
                            Ok(text) => {
                                let _ = writeln!(stdout, "{text}");
                            }
                            Err(err) => {
                                let _ = writeln!(stderr, "error: {err}");
                                return EXIT_RUNTIME_ERROR;
                            }
                        }
                    } else {
                        let _ = writeln!(
                            stdout,
                            "Created checkpoint '{}' on branch '{}' ({} file(s))",
                            node.checkpoint_id,
                            node.branch_name,
                            node.zone_w_manifest.len()
                        );
                    }
                    EXIT_OK
                }
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    EXIT_RUNTIME_ERROR
                }
            }
        }
        CheckpointSubcommand::Rewind {
            workspace,
            session_id,
            target_checkpoint_id,
            mode,
            branch,
            new_branch,
            materialize_files,
            json,
        } => {
            if let Err(err) = ensure_safe_workspace_dir(&workspace) {
                let _ = writeln!(stderr, "error: {err}");
                return EXIT_RUNTIME_ERROR;
            }
            let store = CheckpointStore::new(workspace, SnapshotPolicy::default());
            let req = RewindRequest {
                session_id,
                target_checkpoint_id,
                mode,
                active_branch: branch,
                new_branch_name: new_branch,
                branch_summary_text: None,
                materialize_files,
            };
            match store.rewind(req) {
                Ok(receipt) => print_rewind_receipt(&receipt, json, stdout, stderr),
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    EXIT_RUNTIME_ERROR
                }
            }
        }
    }
}

fn print_rewind_receipt<W: Write, E: Write>(
    receipt: &RewindReceipt,
    json: bool,
    stdout: &mut W,
    stderr: &mut E,
) -> i32 {
    if json {
        match serde_json::to_string_pretty(receipt) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
            }
            Err(err) => {
                let _ = writeln!(stderr, "error: {err}");
                return EXIT_RUNTIME_ERROR;
            }
        }
    } else {
        let _ = writeln!(
            stdout,
            "Rewound to '{}' on branch '{}' (restored={}, deleted={})",
            receipt.target_checkpoint_id,
            receipt.active_branch,
            receipt.restored_paths.len(),
            receipt.removed_paths.len()
        );
    }
    EXIT_OK
}

/// Convenience entry point for `src/bin/eostage_cli.rs`.
pub fn run_cli_from_args<I, S>(args: I) -> i32
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut stdin_lock = stdin.lock();
    let mut stdout_lock = stdout.lock();
    let mut stderr_lock = stderr.lock();

    match parse_cli_args(args) {
        Ok(cmd) => run_cli_with_io(cmd, &mut stdin_lock, &mut stdout_lock, &mut stderr_lock),
        Err(err) => {
            let _ = writeln!(stderr_lock, "usage error: {err}");
            EXIT_USAGE_ERROR
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn cli_parser_handles_help_version_and_usage_errors() {
        assert_eq!(parse_cli_args(Vec::<String>::new()), Ok(CliCommand::Help));
        assert_eq!(parse_cli_args(["--help"]), Ok(CliCommand::Help));
        assert_eq!(parse_cli_args(["-h"]), Ok(CliCommand::Help));
        assert_eq!(parse_cli_args(["--version"]), Ok(CliCommand::Version));
        assert_eq!(parse_cli_args(["-V"]), Ok(CliCommand::Version));
        assert_eq!(
            parse_cli_args(["bench", "--json"]),
            Ok(CliCommand::Bench { json: true })
        );

        assert!(parse_cli_args(["unknown-cmd"]).is_err());
        assert!(parse_cli_args(["bench", "--bogus"]).is_err());
        assert!(parse_cli_args(["plan-compute", "--spec", "a.json"]).is_err());
        assert!(parse_cli_args(["lineage", "verify"]).is_err());
        assert!(parse_cli_args(["lineage", "export", "--workspace", "/tmp", "--format", "xml"]).is_err());
        assert!(parse_cli_args(["checkpoint", "rewind", "--workspace", "/tmp"]).is_err());
    }

    #[test]
    fn serve_stdio_rejects_malformed_oversized_unknown_fields_and_bad_auth() {
        let test_bearer = "test_eostage_tok_0123456789abcdef01234567";
        let config = ServeStdioConfig {
            auth: Some(BearerTokenAuth::new(test_bearer).unwrap()),
            workspace_root: None,
            registry: ComputeTargetRegistry::new(),
        };

        // 1. Malformed JSON -> -32700
        let malformed = dispatch_control_plane_line("{not json", &config);
        assert_eq!(malformed.error.as_ref().unwrap().code, JSON_RPC_PARSE_ERROR);

        // 2. Unknown top-level field -> -32600
        let unknown_field = dispatch_control_plane_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"health.ping","params":{},"sneaky":true}"#,
            &config,
        );
        assert_eq!(
            unknown_field.error.as_ref().unwrap().code,
            JSON_RPC_INVALID_REQUEST
        );

        // 3. Missing auth -> -32001
        let unauth = dispatch_control_plane_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"health.ping","params":{}}"#,
            &config,
        );
        assert_eq!(
            unauth.error.as_ref().unwrap().code,
            CONTROL_PLANE_UNAUTHORIZED
        );

        // 4. Wrong token -> -32001 (must never echo token)
        let wrong_auth = dispatch_control_plane_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"health.ping","params":{},"authorization":"Bearer wrong_token_0123456789abcdef01234567"}"#,
            &config,
        );
        assert_eq!(
            wrong_auth.error.as_ref().unwrap().code,
            CONTROL_PLANE_UNAUTHORIZED
        );
        assert!(!format!("{wrong_auth:?}").contains(test_bearer));

        // 5. Valid Bearer auth -> OK
        let valid_line = format!(
            r#"{{"jsonrpc":"2.0","id":4,"method":"health.ping","params":{{}},"authorization":"Bearer {test_bearer}"}}"#
        );
        let ok_resp = dispatch_control_plane_line(&valid_line, &config);
        assert!(ok_resp.error.is_none(), "{ok_resp:?}");
        assert_eq!(
            ok_resp.result.as_ref().unwrap()["protocol_version"],
            json!(CONTROL_PLANE_PROTOCOL_VERSION)
        );

        // 6. Unknown method -> -32601
        let unknown_method = format!(
            r#"{{"jsonrpc":"2.0","id":5,"method":"does.not.exist","params":{{}},"authorization":"Bearer {test_bearer}"}}"#
        );
        let not_found = dispatch_control_plane_line(&unknown_method, &config);
        assert_eq!(
            not_found.error.as_ref().unwrap().code,
            JSON_RPC_METHOD_NOT_FOUND
        );

        // 7. Oversized >1 MiB line rejected in streaming loop without OOM
        let oversized_input = format!("{}\n", "x".repeat(MAX_JSON_RPC_MESSAGE_BYTES + 64));
        let mut reader = Cursor::new(oversized_input.into_bytes());
        let mut out = Vec::new();
        run_serve_stdio_loop(&mut reader, &mut out, &config).unwrap();
        let line = String::from_utf8(out).unwrap();
        let parsed: ControlPlaneResponse = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(
            parsed.error.as_ref().unwrap().code,
            JSON_RPC_INVALID_REQUEST
        );
    }

    #[test]
    fn mcp_stdio_handles_initialize_notifications_tools_list_and_physics_guard() {
        // Notification (no id) emits no response
        assert!(dispatch_mcp_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());

        // initialize negotiates protocol version
        let init = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        )
        .unwrap();
        assert_eq!(init.result.as_ref().unwrap()["protocolVersion"], json!("2024-11-05"));

        // tools/list returns all 4 primitives
        let list = dispatch_mcp_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let tools = list.result.as_ref().unwrap()["tools"].as_array().unwrap();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "eo_physics_guard_check",
                "eo_compute_plan",
                "eo_lineage_verify",
                "eo_bench_pilot20"
            ]
        );

        // eo_physics_guard_check blocks out-of-bounds coherence 1.25 via PHY-SAR-005
        let bad_coh = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"eo_physics_guard_check","arguments":{"sar_mean_coherence":1.25}}}"#,
        )
        .unwrap();
        assert!(bad_coh.error.is_none());
        let structured = &bad_coh.result.as_ref().unwrap()["structuredContent"];
        assert_eq!(structured["passed"], json!(false));
        assert!(structured["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["rule_id"] == json!("PHY-SAR-005")));

        // Unknown tool -> -32602
        let unknown = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"eo_unknown_tool","arguments":{}}}"#,
        )
        .unwrap();
        assert_eq!(
            unknown.error.as_ref().unwrap().code,
            JSON_RPC_INVALID_PARAMS
        );
    }
}
