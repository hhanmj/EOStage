//! Headless EO Harness CLI (`eostage-cli`), Control-Plane JSON-RPC 2.0 stdio
//! driver (`eostage.control-plane.v1`), and MCP (`2024-11-05` / `2025-03-26`)
//! stdio tool bridge with zero Tauri dependency.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bench_pilot::{self, PilotScorecard};
use crate::checkpoint::{
    CaptureCheckpointRequest, CheckpointNode, CheckpointStore, RewindMode, RewindReceipt,
    RewindRequest, SnapshotPolicy,
};
use crate::compute_target::{
    ComputeExecutionPlan, ComputeJobRequirements, ComputeJobSpec, ComputeTargetError,
    ComputeTargetRegistry, DataUri, RegisteredComputeTarget, TargetRecommendation,
};
use crate::control_plane_protocol::{
    BearerTokenAuth, ControlPlaneMethod, ControlPlaneRequest, ControlPlaneResponse,
    HealthCheckResult, JsonRpcError, JsonRpcId, ListTargetsResult, PlanComputeJobResult,
    TypedControlPlaneRequest, CONTROL_PLANE_PROTOCOL_VERSION, CONTROL_PLANE_TARGET_NOT_FOUND,
    CONTROL_PLANE_UNAUTHORIZED, CONTROL_PLANE_VALIDATION_FAILED, JSON_RPC_INTERNAL_ERROR,
    JSON_RPC_INVALID_PARAMS, JSON_RPC_INVALID_REQUEST, JSON_RPC_METHOD_NOT_FOUND,
    JSON_RPC_PARSE_ERROR, JSON_RPC_VERSION, MAX_JSON_RPC_MESSAGE_BYTES,
};
use crate::geo_compute::{self, LineageEntry};
use crate::lineage_export::{self, LineageExportOptions};
use crate::lineage_fingerprint::{self, FingerprintStrategy};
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
    McpBridge {
        port: Option<u16>,
        token_env: String,
    },
}

/// Default environment variable name carrying the per-session MCP bridge bearer token.
pub const DEFAULT_MCP_BRIDGE_TOKEN_ENV: &str = "EOSTAGE_MCP_TOKEN";

/// Optional environment variable overriding the `<app_data_dir>` root for
/// `<app_data_dir>/v3/mcp_host_endpoint.json` discovery.
pub const EOSTAGE_APP_DATA_DIR_ENV: &str = "EOSTAGE_APP_DATA_DIR";

/// Filename of the host-managed loopback MCP endpoint descriptor under `v3/`.
pub const MCP_HOST_ENDPOINT_FILENAME: &str = "mcp_host_endpoint.json";

const MCP_HOST_ENDPOINT_MAX_BYTES: usize = 16 * 1024;
const MCP_HOST_ENDPOINT_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const LEGACY_APP_DATA_DIR_NAMES: &[&str] = &["ScenePort", "InSAR Studio", "insar-studio"];

/// Persisted loopback MCP host descriptor written atomically with user-only
/// permissions (`0600` on Unix) by EOStage Desktop on startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpHostEndpointRecord {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub updated_at: String,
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
  mcp-bridge [--port <1..65535>] [--token-env <VAR>]\n\
\n\
Options:\n\
  -h, --help      Show this help message\n\
  -V, --version   Show version information\n"
}

fn take_flag_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, CliParseError> {
    *idx += 1;
    match args.get(*idx) {
        Some(val) if !val.is_empty() => {
            if val.starts_with("--") || (val.starts_with('-') && val != "-") {
                return Err(CliParseError::new(format!(
                    "missing required value for {flag} (found flag-like token '{val}')"
                )));
            }
            Ok(val.clone())
        }
        _ => Err(CliParseError::new(format!(
            "missing required value for {flag}"
        ))),
    }
}

/// Parses OS-native CLI arguments (excluding argv[0]), rejecting non-UTF-8
/// arguments cleanly with `CliParseError` instead of panicking.
pub fn parse_cli_os_args<I, S>(args: I) -> Result<CliCommand, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut utf8_args = Vec::new();
    for raw in args {
        let s = raw
            .into()
            .into_string()
            .map_err(|_| CliParseError::new("argument is not valid UTF-8"))?;
        utf8_args.push(s);
    }
    parse_cli_args(utf8_args)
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
        "mcp-bridge" | "--mcp-bridge" => parse_mcp_bridge_args(&items[1..]),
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
            "--targets" => {
                targets = Some(PathBuf::from(take_flag_value(args, &mut i, "--targets")?))
            }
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

    let spec = spec
        .ok_or_else(|| CliParseError::new("'plan-compute' requires --spec <json-file-or-stdin>"))?;
    let targets = targets
        .ok_or_else(|| CliParseError::new("'plan-compute' requires --targets <json-file>"))?;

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
                        workspace =
                            Some(PathBuf::from(take_flag_value(args, &mut i, "--workspace")?))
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
            let workspace = workspace
                .ok_or_else(|| CliParseError::new("'lineage verify' requires --workspace <dir>"))?;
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
                        workspace =
                            Some(PathBuf::from(take_flag_value(args, &mut i, "--workspace")?))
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
            let workspace = workspace
                .ok_or_else(|| CliParseError::new("'lineage export' requires --workspace <dir>"))?;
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
                        workspace =
                            Some(PathBuf::from(take_flag_value(args, &mut i, "--workspace")?))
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
                        workspace =
                            Some(PathBuf::from(take_flag_value(args, &mut i, "--workspace")?))
                    }
                    "--session" => session_id = take_flag_value(args, &mut i, "--session")?,
                    "--run-id" => run_id = take_flag_value(args, &mut i, "--run-id")?,
                    "--step" => {
                        let raw = take_flag_value(args, &mut i, "--step")?;
                        step_index = raw.parse::<u64>().map_err(|_| {
                            CliParseError::new(format!("invalid integer '{raw}' for --step"))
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
                        workspace =
                            Some(PathBuf::from(take_flag_value(args, &mut i, "--workspace")?))
                    }
                    "--session" => session_id = take_flag_value(args, &mut i, "--session")?,
                    "--to" | "--checkpoint" => {
                        let flag = args[i].as_str();
                        target_checkpoint_id = Some(take_flag_value(args, &mut i, flag)?)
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
            if mode == RewindMode::ForkBranch && new_branch.is_none() {
                return Err(CliParseError::new(
                    "'checkpoint rewind --mode fork_branch' requires --new-branch <name>",
                ));
            }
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

fn parse_mcp_bridge_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    let mut port: Option<u16> = None;
    let mut token_env = DEFAULT_MCP_BRIDGE_TOKEN_ENV.to_string();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--token" || arg.starts_with("--token=") {
            return Err(CliParseError::new(
                "passing bearer token via --token CLI argument is forbidden; set EOSTAGE_MCP_TOKEN environment variable instead",
            ));
        }
        match arg {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "--port" => {
                let raw = take_flag_value(args, &mut i, "--port")?;
                let parsed = raw.parse::<u16>().map_err(|_| {
                    CliParseError::new(format!("invalid --port value '{raw}' (expected 1..=65535)"))
                })?;
                if parsed == 0 {
                    return Err(CliParseError::new(
                        "invalid --port value '0' (expected 1..=65535)",
                    ));
                }
                port = Some(parsed);
            }
            "--token-env" => {
                let raw = take_flag_value(args, &mut i, "--token-env")?;
                if raw.trim().is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control())
                {
                    return Err(CliParseError::new("invalid --token-env variable name"));
                }
                token_env = raw;
            }
            other => {
                return Err(CliParseError::new(format!(
                    "unexpected argument '{other}' for 'mcp-bridge'"
                )));
            }
        }
        i += 1;
    }
    Ok(CliCommand::McpBridge { port, token_env })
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

const CONFINEMENT_ERROR: &str = "workspace path escapes configured workspace_root";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanComputeError {
    TargetNotFound(String),
    ValidationFailed(String),
}

impl PlanComputeError {
    pub fn rpc_code(&self) -> i32 {
        match self {
            Self::TargetNotFound(_) => CONTROL_PLANE_TARGET_NOT_FOUND,
            Self::ValidationFailed(_) => CONTROL_PLANE_VALIDATION_FAILED,
        }
    }

    fn code_str(&self) -> &'static str {
        match self {
            Self::TargetNotFound(_) => "target_not_found",
            Self::ValidationFailed(_) => "validation_failed",
        }
    }
}

impl fmt::Display for PlanComputeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TargetNotFound(msg) | Self::ValidationFailed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PlanComputeError {}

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

fn ensure_no_symlink_ancestors(path: &Path, label: &str) -> Result<(), String> {
    let components: Vec<Component<'_>> = path.components().collect();
    if components.len() <= 1 {
        return Ok(());
    }
    let mut cur = PathBuf::new();
    for comp in &components[..components.len() - 1] {
        cur.push(comp.as_os_str());
        if matches!(
            comp,
            Component::RootDir | Component::Prefix(_) | Component::CurDir
        ) {
            continue;
        }
        if is_os_root_symlink(&cur) {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "{label} ancestor '{}' is a symlink; failing closed",
                    cur.display()
                ));
            }
        }
    }
    Ok(())
}

fn ensure_no_symlink_components(path: &Path, label: &str) -> Result<(), String> {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp.as_os_str());
        if matches!(
            comp,
            Component::RootDir | Component::Prefix(_) | Component::CurDir
        ) {
            continue;
        }
        if is_os_root_symlink(&cur) {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "{label} component '{}' is a symlink; failing closed",
                    cur.display()
                ));
            }
        }
    }
    Ok(())
}

fn validate_and_canonicalize_workspace_root(root: &Path) -> Result<PathBuf, String> {
    ensure_no_symlink_ancestors(root, "workspace_root")?;
    ensure_safe_workspace_dir(root)?;
    fs::canonicalize(root).map_err(|e| {
        format!(
            "failed to canonicalize workspace_root '{}': {e}",
            root.display()
        )
    })
}

/// Resolves `requested` against an optional `configured_root`, rejecting
/// symlink escapes and path traversal outside `configured_root` with a generic
/// confinement error that does not leak external filesystem metadata.
pub fn resolve_confined_workspace_path(
    configured_root: Option<&Path>,
    requested: &Path,
) -> Result<PathBuf, String> {
    let Some(root) = configured_root else {
        return Ok(requested.to_path_buf());
    };
    let canon_root =
        validate_and_canonicalize_workspace_root(root).map_err(|_| CONFINEMENT_ERROR.to_owned())?;
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        canon_root.join(requested)
    };
    ensure_no_symlink_components(&candidate, "workspace")
        .map_err(|_| CONFINEMENT_ERROR.to_owned())?;
    let canon_target = fs::canonicalize(&candidate).map_err(|_| CONFINEMENT_ERROR.to_owned())?;
    if !canon_target.starts_with(&canon_root) {
        return Err(CONFINEMENT_ERROR.to_owned());
    }
    Ok(canon_target)
}

fn write_atomic_no_symlink(target_path: &Path, bytes: &[u8]) -> Result<(), String> {
    ensure_no_symlink_ancestors(target_path, "output path")?;
    if let Ok(meta) = fs::symlink_metadata(target_path) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing to write to symlink '{}'",
                target_path.display()
            ));
        }
        if meta.is_dir() {
            return Err(format!(
                "refusing to overwrite directory '{}'",
                target_path.display()
            ));
        }
    }

    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    ensure_no_symlink_components(parent, "output parent")?;
    if let Ok(pmeta) = fs::symlink_metadata(parent) {
        if pmeta.file_type().is_symlink() || !pmeta.is_dir() {
            return Err(format!(
                "output parent '{}' must be a real directory",
                parent.display()
            ));
        }
    } else {
        return Err(format!(
            "output parent directory '{}' does not exist",
            parent.display()
        ));
    }

    let file_name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export.json");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(
        ".{file_name}.tmp-{}-{nanos}-{seq}",
        std::process::id()
    ));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| format!("failed to create temp file '{}': {e}", tmp_path.display()))?;
    let write_res = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temp file '{}': {err}",
            tmp_path.display()
        ));
    }

    if fs::symlink_metadata(target_path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "refusing to write to symlink '{}'",
            target_path.display()
        ));
    }
    if let Err(err) = fs::rename(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to atomically replace '{}': {err}",
            target_path.display()
        ));
    }
    Ok(())
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<String, String> {
    ensure_no_symlink_ancestors(path, "input file")?;
    let path_meta = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot access '{}': {e}", path.display()))?;
    if path_meta.file_type().is_symlink() {
        return Err(format!("refusing to read symlink '{}'", path.display()));
    }
    if !path_meta.is_file() {
        return Err(format!("'{}' is not a regular file", path.display()));
    }
    if path_meta.len() > max_bytes as u64 {
        return Err(format!(
            "file '{}' exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }

    let file = File::open(path).map_err(|e| format!("failed to open '{}': {e}", path.display()))?;
    let fd_meta = file
        .metadata()
        .map_err(|e| format!("failed to inspect opened file '{}': {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fd_meta.dev() != path_meta.dev() || fd_meta.ino() != path_meta.ino() {
            return Err(format!(
                "refusing to read '{}': file changed between inspection and open",
                path.display()
            ));
        }
    }
    if !fd_meta.is_file() {
        return Err(format!("'{}' is not a regular file", path.display()));
    }
    if fd_meta.len() > max_bytes as u64 {
        return Err(format!(
            "file '{}' exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    let mut reader = BufReader::new(file);
    read_bounded_reader(&mut reader, max_bytes)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))
}

fn read_bounded_reader<R: BufRead>(reader: &mut R, max_bytes: usize) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("failed to read input stream: {e}")),
        };
        if n == 0 {
            break;
        }
        if buf.len().saturating_add(n) > max_bytes {
            return Err(format!("input exceeds maximum size of {max_bytes} bytes"));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    String::from_utf8(buf).map_err(|e| format!("input is not valid UTF-8: {e}"))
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
        let spec: ComputeJobSpec =
            serde_json::from_value(val).map_err(|e| format!("invalid ComputeJobSpec JSON: {e}"))?;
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
) -> Result<PlanComputeOutput, PlanComputeError> {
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

    let (selected_target_id, recommendation) = match explicit_target_id {
        Some(tid) => {
            let selected = registry.get(tid).ok_or_else(|| {
                PlanComputeError::TargetNotFound(format!(
                    "compute target '{tid}' is not registered"
                ))
            })?;
            selected.check_requirements(effective_reqs).map_err(|e| {
                PlanComputeError::ValidationFailed(format!(
                    "selected target '{tid}' does not satisfy requirements: {e}"
                ))
            })?;
            let rec = registry.recommend_target(&uris, effective_reqs).ok();
            (tid.to_owned(), rec)
        }
        None => {
            let rec = registry
                .recommend_target(&uris, effective_reqs)
                .map_err(|e| match e {
                    ComputeTargetError::TargetUnavailable(msg) => PlanComputeError::TargetNotFound(
                        format!("target recommendation failed: {msg}"),
                    ),
                    other => PlanComputeError::ValidationFailed(format!(
                        "target recommendation failed: {other}"
                    )),
                })?;
            (rec.target_id.clone(), Some(rec))
        }
    };

    let plan = registry
        .plan_job(&selected_target_id, spec)
        .map_err(|e| match e {
            ComputeTargetError::TargetUnavailable(msg) => PlanComputeError::TargetNotFound(
                format!("plan_job failed for target '{selected_target_id}': {msg}"),
            ),
            other => PlanComputeError::ValidationFailed(format!(
                "plan_job failed for target '{selected_target_id}': {other}"
            )),
        })?;

    let warnings = plan.warnings.clone();
    Ok(PlanComputeOutput {
        selected_target_id,
        recommendation,
        plan,
        warnings,
    })
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_confined_rel_path(rel_path: &str, label: &str) -> Result<PathBuf, String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(format!("{label} must be 1..=512 bytes"));
    }
    if trimmed.chars().any(char::is_control) || trimmed.contains('\\') || trimmed.starts_with('/') {
        return Err(format!(
            "{label} '{rel_path}' must be a confined relative POSIX path"
        ));
    }
    let mut normalized = PathBuf::new();
    let mut segment_count = 0usize;
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| format!("{label} contains non-UTF-8 segment"))?;
                if s.is_empty() {
                    return Err(format!("{label} contains empty path segment"));
                }
                normalized.push(s);
                segment_count += 1;
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(format!(
                    "{label} '{rel_path}' contains forbidden traversal or root component"
                ));
            }
        }
    }
    if segment_count == 0 {
        return Err(format!("{label} must not be empty"));
    }
    Ok(normalized)
}

fn validate_mount_alias(alias: &str) -> Result<(), String> {
    let trimmed = alias.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || matches!(trimmed, "." | "..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!("invalid lineage input mount alias '{alias}'"));
    }
    Ok(())
}

fn validate_step_args(args: &[String]) -> Result<(), String> {
    for arg in args {
        if arg.contains('\0') {
            return Err("lineage step argument contains NUL byte".to_owned());
        }
    }
    Ok(())
}

fn check_relative_no_symlinks(
    canon_ws: &Path,
    rel: &Path,
    label: &str,
) -> Result<Option<PathBuf>, String> {
    let mut cur = canon_ws.to_path_buf();
    let comps: Vec<Component<'_>> = rel.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        cur.push(comp.as_os_str());
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "{label} '{}' is a symlink; failing closed",
                        cur.display()
                    ));
                }
                if idx + 1 < comps.len() && !meta.is_dir() {
                    return Err(format!(
                        "{label} ancestor '{}' is not a directory",
                        cur.display()
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(err) => {
                return Err(format!("cannot inspect {label} '{}': {err}", cur.display()));
            }
        }
    }
    let canon_path = fs::canonicalize(&cur)
        .map_err(|e| format!("failed to canonicalize {label} '{}': {e}", cur.display()))?;
    if !canon_path.starts_with(canon_ws) {
        return Err(format!(
            "{label} '{}' escapes workspace root",
            rel.display()
        ));
    }
    Ok(Some(canon_path))
}

enum LatestArtifactKind {
    Script,
    Output(FingerprintStrategy),
}

struct LatestRecordedArtifact {
    rel_path: String,
    digest: String,
    kind: LatestArtifactKind,
}

fn verify_lineage_entries_and_artifacts(
    canon_ws: &Path,
    lineage_path: &Path,
) -> Result<usize, String> {
    let file = File::open(lineage_path)
        .map_err(|e| format!("failed to open '{}': {e}", lineage_path.display()))?;
    let reader = BufReader::new(file);
    let mut count = 0usize;
    let mut latest_artifacts: BTreeMap<PathBuf, LatestRecordedArtifact> = BTreeMap::new();

    for (idx, line_res) in reader.lines().enumerate() {
        let line = line_res.map_err(|e| format!("failed reading lineage line {}: {e}", idx + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        let entry: LineageEntry = serde_json::from_str(&line)
            .map_err(|e| format!("lineage line {} invalid JSON: {e}", idx + 1))?;
        count += 1;

        for inp in &entry.inputs {
            validate_mount_alias(&inp.alias)?;
        }
        validate_step_args(&entry.args)?;

        let script_rel =
            validate_confined_rel_path(&entry.script.rel_path, "lineage script.rel_path")?;
        if !is_valid_sha256_hex(&entry.script.sha256) {
            return Err(format!(
                "lineage entry '{}' has invalid script.sha256 digest",
                entry.lineage_entry_id
            ));
        }
        latest_artifacts.insert(
            script_rel,
            LatestRecordedArtifact {
                rel_path: entry.script.rel_path.clone(),
                digest: entry.script.sha256.clone(),
                kind: LatestArtifactKind::Script,
            },
        );

        for out in &entry.outputs {
            let out_rel = validate_confined_rel_path(&out.rel_path, "lineage output.rel_path")?;
            let strategy = out
                .fingerprint_strategy
                .unwrap_or(FingerprintStrategy::Sha256Full);
            if strategy == FingerprintStrategy::RemoteEtag {
                if out.sha256.trim().is_empty() || out.sha256.chars().any(char::is_control) {
                    return Err(format!(
                        "lineage entry '{}' has invalid remote ETag for '{}'",
                        entry.lineage_entry_id, out.rel_path
                    ));
                }
                continue;
            }
            if !is_valid_sha256_hex(&out.sha256) {
                return Err(format!(
                    "lineage entry '{}' has invalid SHA-256 digest for output '{}'",
                    entry.lineage_entry_id, out.rel_path
                ));
            }
            latest_artifacts.insert(
                out_rel,
                LatestRecordedArtifact {
                    rel_path: out.rel_path.clone(),
                    digest: out.sha256.clone(),
                    kind: LatestArtifactKind::Output(strategy),
                },
            );
        }
    }

    for (rel_path, expected) in &latest_artifacts {
        match expected.kind {
            LatestArtifactKind::Script => {
                if let Some(script_abs) =
                    check_relative_no_symlinks(canon_ws, rel_path, "lineage script")?
                {
                    let meta = fs::symlink_metadata(&script_abs).map_err(|e| {
                        format!("cannot inspect script '{}': {e}", script_abs.display())
                    })?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err(format!(
                            "lineage script '{}' must be a regular file (not symlink)",
                            expected.rel_path
                        ));
                    }
                    let actual = geo_compute::sha256_file(&script_abs).map_err(|e| {
                        format!("failed hashing script '{}': {e}", expected.rel_path)
                    })?;
                    if !actual.eq_ignore_ascii_case(&expected.digest) {
                        return Err(format!(
                            "on-disk script digest mismatch for '{}' (expected {}, got {actual})",
                            expected.rel_path, expected.digest
                        ));
                    }
                }
            }
            LatestArtifactKind::Output(strategy) => {
                if let Some(out_abs) =
                    check_relative_no_symlinks(canon_ws, rel_path, "lineage output")?
                {
                    let actual = match strategy {
                        FingerprintStrategy::Sha256Full => {
                            let meta = fs::symlink_metadata(&out_abs).map_err(|e| {
                                format!("cannot inspect output '{}': {e}", out_abs.display())
                            })?;
                            if meta.file_type().is_symlink() || !meta.is_file() {
                                return Err(format!(
                                    "lineage output '{}' must be a regular file",
                                    expected.rel_path
                                ));
                            }
                            geo_compute::sha256_file(&out_abs).map_err(|e| {
                                format!("failed hashing output '{}': {e}", expected.rel_path)
                            })?
                        }
                        FingerprintStrategy::SampledSha256V1 => {
                            lineage_fingerprint::fingerprint_file_sampled(&out_abs, None)
                                .map_err(|e| {
                                    format!(
                                        "failed sampled fingerprint for '{}': {e}",
                                        expected.rel_path
                                    )
                                })?
                                .digest
                        }
                        FingerprintStrategy::SafeManifestSha256V1 => {
                            lineage_fingerprint::fingerprint_safe_directory(&out_abs, None)
                                .map_err(|e| {
                                    format!(
                                        "failed SAFE manifest fingerprint for '{}': {e}",
                                        expected.rel_path
                                    )
                                })?
                                .digest
                        }
                        FingerprintStrategy::RemoteEtag => continue,
                    };
                    if !actual.eq_ignore_ascii_case(&expected.digest) {
                        return Err(format!(
                            "on-disk output digest mismatch for '{}' (expected {}, got {actual})",
                            expected.rel_path, expected.digest
                        ));
                    }
                }
            }
        }
    }

    Ok(count)
}

fn resolve_safe_lineage_path(workspace: &Path) -> Result<(PathBuf, PathBuf), String> {
    ensure_no_symlink_ancestors(workspace, "workspace")?;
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
    let canon_ws = fs::canonicalize(workspace).map_err(|e| {
        format!(
            "failed to canonicalize workspace '{}': {e}",
            workspace.display()
        )
    })?;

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
        return Err(format!("'{}' is not a directory", dot_eostage.display()));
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

    let canon_lineage = fs::canonicalize(&lineage_path)
        .map_err(|e| format!("failed to canonicalize '{}': {e}", lineage_path.display()))?;
    if !canon_lineage.starts_with(&canon_ws) {
        return Err(format!(
            "lineage path '{}' escapes workspace root '{}'",
            canon_lineage.display(),
            canon_ws.display()
        ));
    }

    Ok((canon_ws, canon_lineage))
}

/// Verifies `.eostage/lineage.jsonl` SHA-256 hash chain and on-disk digests
/// for present workspace scripts and local outputs, failing closed on empty
/// ledgers, broken hashes, tampering, or symlinks.
pub fn verify_workspace_lineage(workspace: &Path) -> LineageVerifyReport {
    let default_lineage = workspace.join(".eostage").join("lineage.jsonl");
    let (canon_ws, lineage_path) = match resolve_safe_lineage_path(workspace) {
        Ok(pair) => pair,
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

    let entry_count = match geo_compute::verify_lineage_chain(&lineage_path) {
        Ok(count) => count,
        Err(err) => {
            return LineageVerifyReport {
                valid: false,
                workspace: workspace.display().to_string(),
                lineage_path: lineage_path.display().to_string(),
                entry_count: 0,
                error: Some(err.to_string()),
            };
        }
    };

    if entry_count == 0 {
        return LineageVerifyReport {
            valid: false,
            workspace: workspace.display().to_string(),
            lineage_path: lineage_path.display().to_string(),
            entry_count: 0,
            error: Some("lineage ledger is empty (0 entries); failing closed".to_owned()),
        };
    }

    if let Err(err) = verify_lineage_entries_and_artifacts(&canon_ws, &lineage_path) {
        return LineageVerifyReport {
            valid: false,
            workspace: workspace.display().to_string(),
            lineage_path: lineage_path.display().to_string(),
            entry_count,
            error: Some(err),
        };
    }

    LineageVerifyReport {
        valid: true,
        workspace: workspace.display().to_string(),
        lineage_path: lineage_path.display().to_string(),
        entry_count,
        error: None,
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
    InvalidUtf8,
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<BoundedLineRead, std::io::Error> {
    let mut collected: Vec<u8> = Vec::new();
    let mut oversized = false;

    loop {
        let available = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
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
    match String::from_utf8(collected) {
        Ok(line) => Ok(BoundedLineRead::Line(line)),
        Err(_) => Ok(BoundedLineRead::InvalidUtf8),
    }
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
    #[serde(default)]
    id: Option<JsonRpcId>,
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

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
}

fn is_real_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_file())
}

fn has_workspace_markers(dir: &Path) -> bool {
    is_real_dir(&dir.join(".eostage"))
        || is_real_file(&dir.join(crate::WORKSPACE_MANIFEST_REL_PATH))
        || is_real_file(&dir.join("project.eostage.json"))
        || is_real_file(&dir.join("workspace.json"))
}

fn has_real_lineage_file(dir: &Path) -> bool {
    is_real_dir(&dir.join(".eostage")) && is_real_file(&dir.join(".eostage").join("lineage.jsonl"))
}

fn list_workspaces_under(root: &Path) -> Result<Vec<Value>, String> {
    ensure_no_symlink_ancestors(root, "workspace root")?;
    ensure_safe_workspace_dir(root)?;
    let mut entries = Vec::new();

    if has_workspace_markers(root) {
        entries.push(json!({
            "name": root.file_name().and_then(|n| n.to_str()).unwrap_or("workspace"),
            "path": root.display().to_string(),
            "has_lineage": has_real_lineage_file(root),
        }));
    }

    let read_dir =
        fs::read_dir(root).map_err(|e| format!("failed to list '{}': {e}", root.display()))?;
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
        if has_workspace_markers(&path) {
            entries.push(json!({
                "name": entry.file_name().to_string_lossy().into_owned(),
                "path": path.display().to_string(),
                "has_lineage": has_real_lineage_file(&path),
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
/// `None` for valid JSON-RPC 2.0 notifications (omitted `id`), or `Some`
/// validated `ControlPlaneResponse`.
pub fn dispatch_control_plane_line_optional(
    line: &str,
    config: &ServeStdioConfig,
) -> Option<ControlPlaneResponse> {
    if line.len() > MAX_JSON_RPC_MESSAGE_BYTES {
        return Some(ControlPlaneResponse::err(
            JsonRpcId::Number(0),
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                format!(
                    "JSON-RPC payload {} bytes exceeds maximum {MAX_JSON_RPC_MESSAGE_BYTES} bytes",
                    line.len()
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

    let Some(raw_obj) = raw_val.as_object() else {
        return Some(ControlPlaneResponse::err(
            JsonRpcId::Number(0),
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                "JSON-RPC request must be a JSON object",
            ),
        ));
    };

    let id_field = raw_obj.get("id");
    let fallback_id = id_field
        .and_then(|v| serde_json::from_value::<JsonRpcId>(v.clone()).ok())
        .filter(|id| validate_stdio_id(id).is_ok())
        .unwrap_or(JsonRpcId::Number(0));

    if let Some(raw_id) = id_field {
        if raw_id.is_null() {
            return Some(ControlPlaneResponse::err(
                JsonRpcId::Number(0),
                JsonRpcError::new(
                    JSON_RPC_INVALID_REQUEST,
                    "JSON-RPC 'id' must be a string or integer, not null",
                ),
            ));
        }
        let parsed_id = match serde_json::from_value::<JsonRpcId>(raw_id.clone()) {
            Ok(id) => id,
            Err(err) => {
                return Some(ControlPlaneResponse::err(
                    JsonRpcId::Number(0),
                    JsonRpcError::new(
                        JSON_RPC_INVALID_REQUEST,
                        format!("invalid JSON-RPC 'id': {err}"),
                    ),
                ));
            }
        };
        if let Err(err) = validate_stdio_id(&parsed_id) {
            return Some(ControlPlaneResponse::err(JsonRpcId::Number(0), err));
        }
    }

    let envelope: StdioRpcEnvelope = match serde_json::from_value(raw_val) {
        Ok(env) => env,
        Err(err) => {
            return Some(ControlPlaneResponse::err(
                fallback_id,
                JsonRpcError::new(
                    JSON_RPC_INVALID_REQUEST,
                    format!("invalid JSON-RPC request envelope: {err}"),
                ),
            ));
        }
    };

    if envelope.jsonrpc != JSON_RPC_VERSION {
        return Some(ControlPlaneResponse::err(
            fallback_id,
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                format!(
                    "expected jsonrpc '{JSON_RPC_VERSION}', got '{}'",
                    envelope.jsonrpc
                ),
            ),
        ));
    }

    // Valid JSON-RPC 2.0 notifications omit `id` and emit no response.
    let id = envelope.id.clone()?;

    if let Some(auth) = config.auth.as_ref() {
        let auth_res = if let Some(header) = envelope.authorization.as_deref() {
            auth.verify_authorization_header(Some(header))
        } else if let Some(tok) = envelope.auth_token.as_deref() {
            auth.verify_raw_token(tok)
        } else {
            auth.verify_authorization_header(None)
        };
        if auth_res.is_err() {
            return Some(ControlPlaneResponse::err(
                id,
                JsonRpcError::new(CONTROL_PLANE_UNAUTHORIZED, "unauthorized"),
            ));
        }
    }

    if !envelope.params.is_null() && !envelope.params.is_object() {
        return Some(ControlPlaneResponse::err(
            id,
            JsonRpcError::new(
                JSON_RPC_INVALID_PARAMS,
                "JSON-RPC 'params' must be a JSON object",
            ),
        ));
    }

    if is_control_plane_v1_method(&envelope.method) {
        return Some(dispatch_v1_protocol_request(envelope, id, config));
    }

    let params_obj = if envelope.params.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        envelope.params
    };

    let resp = match envelope.method.as_str() {
        "health.ping" => {
            if let Err(err) = serde_json::from_value::<EmptyRpcParams>(params_obj) {
                return Some(ControlPlaneResponse::err(
                    id,
                    JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                ));
            }
            let payload = json!({
                "protocol_version": CONTROL_PLANE_PROTOCOL_VERSION,
                "status": "ok",
                "cli_version": CLI_VERSION,
                "registered_targets": config.registry.list_capabilities().len(),
            });
            response_ok_or_internal(id, &payload)
        }
        "workspace.list" => {
            let params: WorkspaceListParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    ));
                }
            };
            let requested_root = match params.root {
                Some(r) => PathBuf::from(r),
                None => match config.workspace_root.clone() {
                    Some(r) => r,
                    None => env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                },
            };
            let root = match resolve_confined_workspace_path(
                config.workspace_root.as_deref(),
                &requested_root,
            ) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(CONTROL_PLANE_VALIDATION_FAILED, err),
                    ));
                }
            };
            match list_workspaces_under(&root) {
                Ok(workspaces) => response_ok_or_internal(
                    id,
                    &json!({
                        "root": root.display().to_string(),
                        "workspaces": workspaces,
                    }),
                ),
                Err(err) => ControlPlaneResponse::err(
                    id,
                    JsonRpcError::new(CONTROL_PLANE_VALIDATION_FAILED, err),
                ),
            }
        }
        "compute.plan" => {
            let params: ComputePlanRpcParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    ));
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
                        return Some(ControlPlaneResponse::err(
                            id,
                            JsonRpcError::new(CONTROL_PLANE_VALIDATION_FAILED, err),
                        ));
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
                Ok(out) => response_ok_or_internal(id, &out),
                Err(err) => ControlPlaneResponse::err(
                    id,
                    JsonRpcError::new(err.rpc_code(), err.to_string()),
                ),
            }
        }
        "lineage.verify" => {
            let params: LineageVerifyRpcParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    ));
                }
            };
            let workspace = match resolve_confined_workspace_path(
                config.workspace_root.as_deref(),
                Path::new(&params.workspace),
            ) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(CONTROL_PLANE_VALIDATION_FAILED, err),
                    ));
                }
            };
            let report = verify_workspace_lineage(&workspace);
            response_ok_or_internal(id, &report)
        }
        "bench.run" => {
            if let Err(err) = serde_json::from_value::<EmptyRpcParams>(params_obj) {
                return Some(ControlPlaneResponse::err(
                    id,
                    JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                ));
            }
            match run_bench_pilot20_isolated() {
                Ok(scorecard) => response_ok_or_internal(id, &scorecard),
                Err(err) => {
                    ControlPlaneResponse::err(id, JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, err))
                }
            }
        }
        other => ControlPlaneResponse::err(
            id,
            JsonRpcError::new(
                JSON_RPC_METHOD_NOT_FOUND,
                format!("method not found: {other}"),
            ),
        ),
    };
    Some(resp)
}

/// Processes a single JSON-RPC 2.0 request line for `serve-stdio` and returns
/// a validated `ControlPlaneResponse`. For notification-aware dispatch, use
/// [`dispatch_control_plane_line_optional`].
pub fn dispatch_control_plane_line(line: &str, config: &ServeStdioConfig) -> ControlPlaneResponse {
    dispatch_control_plane_line_optional(line, config).unwrap_or_else(|| {
        ControlPlaneResponse::err(
            JsonRpcId::Number(0),
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                "JSON-RPC notification produces no response",
            ),
        )
    })
}

fn dispatch_v1_protocol_request(
    envelope: StdioRpcEnvelope,
    id: JsonRpcId,
    config: &ServeStdioConfig,
) -> ControlPlaneResponse {
    let clean_json = match serde_json::to_string(&json!({
        "jsonrpc": envelope.jsonrpc,
        "id": id,
        "method": envelope.method,
        "params": envelope.params,
    })) {
        Ok(s) => s,
        Err(err) => {
            return ControlPlaneResponse::err(
                id,
                JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, err.to_string()),
            );
        }
    };

    let cp_req = match ControlPlaneRequest::from_json_str(&clean_json) {
        Ok(req) => req,
        Err(err) => {
            return ControlPlaneResponse::err(
                id,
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
                Err(err) => ControlPlaneResponse::err(
                    cp_req.id,
                    JsonRpcError::new(err.rpc_code(), err.to_string()),
                ),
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
            Ok(BoundedLineRead::InvalidUtf8) => {
                let resp = ControlPlaneResponse::err(
                    JsonRpcId::Number(0),
                    JsonRpcError::new(JSON_RPC_PARSE_ERROR, "parse error: line is not valid UTF-8"),
                );
                write_json_line(writer, &resp)?;
            }
            Ok(BoundedLineRead::Line(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(resp) = dispatch_control_plane_line_optional(trimmed, config) {
                    write_json_line(writer, &resp)?;
                }
            }
            Err(io_err) => {
                return Err(format!("stdin stream read error: {io_err}"));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal Spec-Compliant MCP Stdio Tool Bridge (`mcp-stdio`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct McpStdioConfig {
    pub workspace_root: Option<PathBuf>,
}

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

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct McpInitializeParams {
    #[serde(default)]
    protocol_version: Option<String>,
    #[serde(default)]
    capabilities: Option<Value>,
    #[serde(default)]
    client_info: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpToolsListParams {
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpGeoComputeStatsDto {
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    p2: Option<f64>,
    #[serde(default)]
    p50: Option<f64>,
    #[serde(default)]
    p98: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
}

impl From<McpGeoComputeStatsDto> for crate::geo_compute::GeoComputeStats {
    fn from(dto: McpGeoComputeStatsDto) -> Self {
        Self {
            min: dto.min,
            p2: dto.p2,
            p50: dto.p50,
            p98: dto.p98,
            max: dto.max,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpGeoComputeHealthCheckDto {
    #[serde(default)]
    crs: Option<String>,
    #[serde(default)]
    shape: Vec<usize>,
    #[serde(default)]
    dtype: Option<String>,
    #[serde(default)]
    nodata: Option<f64>,
    valid_fraction: f64,
    nan_fraction: f64,
    #[serde(default)]
    stats: Option<McpGeoComputeStatsDto>,
    #[serde(default)]
    warnings: Vec<String>,
}

impl From<McpGeoComputeHealthCheckDto> for crate::geo_compute::GeoComputeHealthCheck {
    fn from(dto: McpGeoComputeHealthCheckDto) -> Self {
        Self {
            crs: dto.crs,
            shape: dto.shape,
            dtype: dto.dtype,
            nodata: dto.nodata,
            valid_fraction: dto.valid_fraction,
            nan_fraction: dto.nan_fraction,
            stats: dto.stats.map(Into::into),
            warnings: dto.warnings,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpPostflightArtifactDto {
    rel_path: String,
    health_check: McpGeoComputeHealthCheckDto,
    #[serde(default)]
    vertical_datum: Option<crate::physics_guard::VerticalDatumKind>,
    #[serde(default)]
    is_cross_source_dem_diff: bool,
    #[serde(default)]
    is_constant_mask_expected: bool,
    #[serde(default)]
    physical_quantity: Option<String>,
    #[serde(default)]
    sar_mean_coherence: Option<f64>,
    #[serde(default)]
    sar_phase_closure_median_rad: Option<f64>,
    #[serde(default)]
    sar_phase_closure_valid_pixels: Option<usize>,
}

impl From<McpPostflightArtifactDto> for PostflightArtifactContext {
    fn from(dto: McpPostflightArtifactDto) -> Self {
        Self {
            rel_path: dto.rel_path,
            health_check: dto.health_check.into(),
            vertical_datum: dto.vertical_datum,
            is_cross_source_dem_diff: dto.is_cross_source_dem_diff,
            is_constant_mask_expected: dto.is_constant_mask_expected,
            physical_quantity: dto.physical_quantity,
            sar_mean_coherence: dto.sar_mean_coherence,
            sar_phase_closure_median_rad: dto.sar_phase_closure_median_rad,
            sar_phase_closure_valid_pixels: dto.sar_phase_closure_valid_pixels,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpPhysicsGuardArgs {
    #[serde(default)]
    preflight: Option<PhysicsPreflightContext>,
    #[serde(default)]
    postflight: Vec<McpPostflightArtifactDto>,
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
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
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
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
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
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["workspace"],
                    "properties": {
                        "workspace": { "type": "string", "minLength": 1 }
                    }
                }
            },
            {
                "name": "eo_bench_pilot20",
                "description": "Runs the deterministic offline EOStage-Bench Pilot 20 scientific guardrail benchmark suite.",
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false
                },
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {}
                }
            }
        ]
    })
}

fn mcp_tool_result_with_error(
    payload: &impl Serialize,
    is_error: bool,
) -> Result<Value, JsonRpcError> {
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
        "isError": is_error,
    }))
}

fn mcp_tool_error_result(message: &str, code: &str) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message,
            }
        ],
        "structuredContent": {
            "error": message,
            "code": code,
        },
        "isError": true,
    })
}

fn execute_mcp_tool(
    name: &str,
    arguments: Value,
    config: &McpStdioConfig,
) -> Result<Value, JsonRpcError> {
    if !arguments.is_null() && !arguments.is_object() {
        return Err(JsonRpcError::new(
            JSON_RPC_INVALID_PARAMS,
            "MCP tools/call 'arguments' must be a JSON object",
        ));
    }
    let args_obj = if arguments.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        arguments
    };

    let tool_defs = mcp_tool_definitions();
    let Some(tool_def) = tool_defs["tools"].as_array().and_then(|tools| {
        tools
            .iter()
            .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
    }) else {
        return Err(JsonRpcError::new(
            JSON_RPC_INVALID_PARAMS,
            format!("unknown tool: {name}"),
        ));
    };
    if let Err(err) =
        insar_agent_mcp::validate_params_against_schema(&tool_def["inputSchema"], &args_obj)
    {
        return Err(JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.message));
    }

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
                if parsed.script_content.is_some() && ctx.script_content.is_some() {
                    return Err(JsonRpcError::new(
                        JSON_RPC_INVALID_PARAMS,
                        "conflicting duplicate 'script_content' in both 'preflight' and top-level arguments",
                    ));
                }
                if parsed.script_rel_path.is_some() && ctx.script_rel_path.is_some() {
                    return Err(JsonRpcError::new(
                        JSON_RPC_INVALID_PARAMS,
                        "conflicting duplicate 'script_rel_path' in both 'preflight' and top-level arguments",
                    ));
                }
                if parsed.input_crs.is_some() && ctx.input_crs.is_some() {
                    return Err(JsonRpcError::new(
                        JSON_RPC_INVALID_PARAMS,
                        "conflicting duplicate 'input_crs' in both 'preflight' and top-level arguments",
                    ));
                }
                if let Some(rel_path) = parsed.script_rel_path {
                    ctx.script_rel_path = Some(rel_path);
                }
                if let Some(content) = parsed.script_content {
                    ctx.script_content = Some(content);
                }
                if let Some(crs) = parsed.input_crs {
                    ctx.input_crs = Some(crs);
                }
                ctx.sar_scenes.extend(parsed.sar_scenes);
                if let Some(coh) = parsed.sar_mean_coherence {
                    ctx.sar_scenes.push(SarSceneMeta {
                        scene_id: format!("scene_{}", ctx.sar_scenes.len()),
                        mean_coherence: Some(coh),
                        ..Default::default()
                    });
                }
                combined.merge(physics_guard::evaluate_preflight(&ctx));
            } else if has_shorthand {
                let mut scenes = parsed.sar_scenes;
                if let Some(coh) = parsed.sar_mean_coherence {
                    scenes.push(SarSceneMeta {
                        scene_id: format!("scene_{}", scenes.len()),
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
                let postflight: Vec<PostflightArtifactContext> =
                    parsed.postflight.into_iter().map(Into::into).collect();
                combined.merge(physics_guard::evaluate_postflight(&postflight));
            }

            mcp_tool_result_with_error(&combined, false)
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
            let registry = match load_registry_from_targets(targets) {
                Ok(reg) => reg,
                Err(err) => {
                    return Ok(mcp_tool_error_result(&err, "target_registration_failed"));
                }
            };
            match execute_plan_compute(
                &registry,
                &params.spec,
                params.target_id.as_deref(),
                params.requirements.as_ref(),
            ) {
                Ok(out) => mcp_tool_result_with_error(&out, false),
                Err(err) => Ok(mcp_tool_error_result(&err.to_string(), err.code_str())),
            }
        }
        "eo_lineage_verify" => {
            let params: LineageVerifyRpcParams = serde_json::from_value(args_obj)
                .map_err(|e| JsonRpcError::new(JSON_RPC_INVALID_PARAMS, e.to_string()))?;
            let resolved_ws = match resolve_confined_workspace_path(
                config.workspace_root.as_deref(),
                Path::new(&params.workspace),
            ) {
                Ok(p) => p,
                Err(err) => {
                    let report = LineageVerifyReport {
                        valid: false,
                        workspace: params.workspace,
                        lineage_path: String::new(),
                        entry_count: 0,
                        error: Some(err),
                    };
                    return mcp_tool_result_with_error(&report, true);
                }
            };
            let report = verify_workspace_lineage(&resolved_ws);
            mcp_tool_result_with_error(&report, !report.valid)
        }
        "eo_bench_pilot20" => {
            let _: EmptyRpcParams = serde_json::from_value(args_obj)
                .map_err(|e| JsonRpcError::new(JSON_RPC_INVALID_PARAMS, e.to_string()))?;
            let scorecard = run_bench_pilot20_isolated()
                .map_err(|e| JsonRpcError::new(JSON_RPC_INTERNAL_ERROR, e))?;
            mcp_tool_result_with_error(&scorecard, false)
        }
        other => Err(JsonRpcError::new(
            JSON_RPC_INVALID_PARAMS,
            format!("unknown tool: {other}"),
        )),
    }
}

/// Processes a single JSON-RPC 2.0 line for `mcp-stdio` with explicit
/// [`McpStdioConfig`]. Returns `None` for valid JSON-RPC notifications (no `id`).
pub fn dispatch_mcp_line_with_config(
    line: &str,
    config: &McpStdioConfig,
) -> Option<ControlPlaneResponse> {
    if line.len() > MAX_JSON_RPC_MESSAGE_BYTES {
        return Some(ControlPlaneResponse::err(
            JsonRpcId::Number(0),
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                format!("MCP JSON-RPC message exceeds maximum {MAX_JSON_RPC_MESSAGE_BYTES} bytes"),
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

    let Some(raw_obj) = raw_val.as_object() else {
        return Some(ControlPlaneResponse::err(
            JsonRpcId::Number(0),
            JsonRpcError::new(
                JSON_RPC_INVALID_REQUEST,
                "MCP JSON-RPC request must be a JSON object",
            ),
        ));
    };

    let id_field = raw_obj.get("id");
    let fallback_id = id_field
        .and_then(|v| serde_json::from_value::<JsonRpcId>(v.clone()).ok())
        .filter(|id| validate_stdio_id(id).is_ok())
        .unwrap_or(JsonRpcId::Number(0));

    if let Some(raw_id) = id_field {
        if raw_id.is_null() {
            return Some(ControlPlaneResponse::err(
                JsonRpcId::Number(0),
                JsonRpcError::new(
                    JSON_RPC_INVALID_REQUEST,
                    "JSON-RPC 'id' must be a string or integer, not null",
                ),
            ));
        }
        let parsed_id = match serde_json::from_value::<JsonRpcId>(raw_id.clone()) {
            Ok(id) => id,
            Err(err) => {
                return Some(ControlPlaneResponse::err(
                    JsonRpcId::Number(0),
                    JsonRpcError::new(
                        JSON_RPC_INVALID_REQUEST,
                        format!("invalid JSON-RPC 'id': {err}"),
                    ),
                ));
            }
        };
        if let Err(err) = validate_stdio_id(&parsed_id) {
            return Some(ControlPlaneResponse::err(JsonRpcId::Number(0), err));
        }
    }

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
            fallback_id,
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
    let id = envelope.id?;

    if !envelope.params.is_null() && !envelope.params.is_object() {
        return Some(ControlPlaneResponse::err(
            id,
            JsonRpcError::new(
                JSON_RPC_INVALID_PARAMS,
                "JSON-RPC 'params' must be a JSON object",
            ),
        ));
    }
    let params_obj = if envelope.params.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        envelope.params
    };

    match envelope.method.as_str() {
        "initialize" => {
            let init_params: McpInitializeParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    ));
                }
            };
            let _ = (&init_params.capabilities, &init_params.client_info);
            let negotiated = match init_params.protocol_version.as_deref() {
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
        "ping" => {
            if let Err(err) = serde_json::from_value::<EmptyRpcParams>(params_obj) {
                return Some(ControlPlaneResponse::err(
                    id,
                    JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                ));
            }
            Some(response_ok_or_internal(id, &json!({})))
        }
        "tools/list" => {
            let list_params: McpToolsListParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    ));
                }
            };
            let _ = &list_params.cursor;
            Some(response_ok_or_internal(id, &mcp_tool_definitions()))
        }
        "tools/call" => {
            let params: McpToolCallParams = match serde_json::from_value(params_obj) {
                Ok(p) => p,
                Err(err) => {
                    return Some(ControlPlaneResponse::err(
                        id,
                        JsonRpcError::new(JSON_RPC_INVALID_PARAMS, err.to_string()),
                    ));
                }
            };
            match execute_mcp_tool(&params.name, params.arguments, config) {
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

/// Processes a single JSON-RPC 2.0 line for `mcp-stdio` with default
/// (unconfined) configuration. Returns `None` for valid JSON-RPC notifications.
pub fn dispatch_mcp_line(line: &str) -> Option<ControlPlaneResponse> {
    dispatch_mcp_line_with_config(line, &McpStdioConfig::default())
}

/// Runs the bounded line-delimited MCP JSON-RPC 2.0 stdio bridge loop with
/// explicit [`McpStdioConfig`].
pub fn run_mcp_stdio_loop_with_config<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    config: &McpStdioConfig,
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
            Ok(BoundedLineRead::InvalidUtf8) => {
                let resp = ControlPlaneResponse::err(
                    JsonRpcId::Number(0),
                    JsonRpcError::new(JSON_RPC_PARSE_ERROR, "parse error: line is not valid UTF-8"),
                );
                write_json_line(writer, &resp)?;
            }
            Ok(BoundedLineRead::Line(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(resp) = dispatch_mcp_line_with_config(trimmed, config) {
                    write_json_line(writer, &resp)?;
                }
            }
            Err(io_err) => {
                return Err(format!("stdin stream read error: {io_err}"));
            }
        }
    }
    Ok(())
}

/// Runs the bounded line-delimited MCP JSON-RPC 2.0 stdio bridge loop with
/// default (unconfined) configuration.
pub fn run_mcp_stdio_loop<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String> {
    run_mcp_stdio_loop_with_config(reader, writer, &McpStdioConfig::default())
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
            let _ = writeln!(
                stdout,
                "{CLI_NAME} {CLI_VERSION} ({CONTROL_PLANE_PROTOCOL_VERSION})"
            );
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
                            let _ =
                                writeln!(stderr, "error: failed to serialize bench JSON: {err}");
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
                            domain.domain.as_str(),
                            domain.passed_cases,
                            domain.total_cases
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
                Some(path) => {
                    match read_bounded_file(&path, MAX_JSON_RPC_MESSAGE_BYTES).and_then(|s| {
                        serde_json::from_str::<ComputeJobRequirements>(&s)
                            .map_err(|e| format!("invalid requirements JSON: {e}"))
                    }) {
                        Ok(r) => Some(r),
                        Err(err) => {
                            let _ = writeln!(stderr, "error: {err}");
                            return EXIT_RUNTIME_ERROR;
                        }
                    }
                }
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
                json,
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
                        let payload = format!("{pretty}\n");
                        if let Err(err) = write_atomic_no_symlink(&out_path, payload.as_bytes()) {
                            let _ = writeln!(stderr, "error: {err}");
                            return EXIT_RUNTIME_ERROR;
                        }
                        if json {
                            let receipt = json!({
                                "exported": true,
                                "workspace": workspace.display().to_string(),
                                "format": format,
                                "output": out_path.display().to_string(),
                            });
                            match serde_json::to_string_pretty(&receipt) {
                                Ok(text) => {
                                    let _ = writeln!(stdout, "{text}");
                                }
                                Err(err) => {
                                    let _ = writeln!(stderr, "error: {err}");
                                    return EXIT_RUNTIME_ERROR;
                                }
                            }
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
            let workspace_root = match workspace_root {
                Some(root) => match validate_and_canonicalize_workspace_root(&root) {
                    Ok(canon) => Some(canon),
                    Err(err) => {
                        let _ = writeln!(stderr, "error: invalid --workspace-root: {err}");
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
        CliCommand::McpStdio { workspace_root } => {
            let workspace_root = match workspace_root {
                Some(root) => match validate_and_canonicalize_workspace_root(&root) {
                    Ok(canon) => Some(canon),
                    Err(err) => {
                        let _ = writeln!(stderr, "error: invalid --workspace-root: {err}");
                        return EXIT_RUNTIME_ERROR;
                    }
                },
                None => None,
            };
            let config = McpStdioConfig { workspace_root };
            match run_mcp_stdio_loop_with_config(stdin, stdout, &config) {
                Ok(()) => EXIT_OK,
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    EXIT_RUNTIME_ERROR
                }
            }
        }
        CliCommand::McpBridge { port, token_env } => {
            let env_token = env::var(&token_env).ok().filter(|v| !v.trim().is_empty());
            let run_result = match (port, env_token) {
                // Explicit --port + token env: strict mode (no silent endpoint override).
                (Some(explicit_port), Some(explicit_token)) => run_mcp_bridge_loop_with_token(
                    stdin,
                    stdout,
                    stderr,
                    explicit_port,
                    &explicit_token,
                ),
                // Explicit --port without token env: match pinned port in endpoint file, stay strict.
                (Some(explicit_port), None) => {
                    match discover_live_mcp_host_endpoint(Some(explicit_port)) {
                        Ok(record) => run_mcp_bridge_loop_with_token(
                            stdin,
                            stdout,
                            stderr,
                            record.port,
                            &record.token,
                        ),
                        Err(err) => Err(err),
                    }
                }
                // Zero-config auto-discovery mode: auto-rediscover once per failed/401/403
                // request so long-lived external clients survive EOStage Desktop restarts.
                (None, _) => match discover_live_mcp_host_endpoint(None) {
                    Ok(record) => run_mcp_bridge_loop_with_auto_rediscovery(
                        stdin,
                        stdout,
                        stderr,
                        record.port,
                        &record.token,
                        || discover_live_mcp_host_endpoint(None),
                    ),
                    Err(err) => Err(err),
                },
            };
            match run_result {
                Ok(()) => EXIT_OK,
                Err(err) => {
                    let _ = writeln!(stderr, "error: {err}");
                    EXIT_RUNTIME_ERROR
                }
            }
        }
    }
}

/// Formats the current UTC wall-clock time as an ISO-8601 `YYYY-MM-DDTHH:MM:SSZ` string
/// without adding any date/time crate dependency.
pub fn format_utc_iso8601_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_secs_iso8601(secs)
}

fn format_unix_secs_iso8601(total_secs: u64) -> String {
    let days = (total_secs / 86_400) as i64;
    let rem = total_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    // Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Returns `<app_data_dir>/v3/mcp_host_endpoint.json`.
pub fn mcp_host_endpoint_path_in_app_data_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("v3").join(MCP_HOST_ENDPOINT_FILENAME)
}

/// Pure candidate generator mirroring `insar-application-service`'s desktop
/// app-data directory rules across macOS, Windows, and Linux.
pub fn resolve_mcp_host_endpoint_candidates_from_env(
    eostage_app_data_dir: Option<PathBuf>,
    local_appdata: Option<PathBuf>,
    appdata: Option<PathBuf>,
    xdg_data_home: Option<PathBuf>,
    home: Option<PathBuf>,
    is_windows: bool,
    is_macos: bool,
) -> Vec<PathBuf> {
    if let Some(explicit) = eostage_app_data_dir {
        return vec![mcp_host_endpoint_path_in_app_data_dir(&explicit)];
    }

    let mut bases: Vec<PathBuf> = Vec::new();
    if is_windows {
        match (local_appdata, appdata) {
            (Some(la), Some(ad)) => {
                let same_profile_root = la.parent().is_some() && la.parent() == ad.parent();
                bases.push(la);
                if same_profile_root && !bases.contains(&ad) {
                    bases.push(ad);
                }
            }
            (Some(la), None) => bases.push(la),
            (None, Some(ad)) => bases.push(ad),
            (None, None) => {}
        }
    } else if let Some(la) = local_appdata {
        // Unix parity with `insar_application_service::default_store_path` isolated profiles.
        bases.push(la);
    } else if is_macos {
        if let Some(h) = home {
            bases.push(h.join("Library").join("Application Support"));
        }
    } else if let Some(xdg) = xdg_data_home {
        bases.push(xdg);
    } else if let Some(h) = home {
        bases.push(h.join(".local").join("share"));
    }

    if bases.is_empty() {
        bases.push(env::temp_dir());
    }

    let mut candidates = Vec::new();
    for base in &bases {
        candidates.push(mcp_host_endpoint_path_in_app_data_dir(
            &base.join("EOStage"),
        ));
    }
    for base in &bases {
        for legacy in LEGACY_APP_DATA_DIR_NAMES {
            candidates.push(mcp_host_endpoint_path_in_app_data_dir(&base.join(legacy)));
        }
    }
    candidates
}

/// Resolves ordered candidate paths for `<app_data_dir>/v3/mcp_host_endpoint.json`
/// from the current process environment.
pub fn resolve_mcp_host_endpoint_candidates() -> Vec<PathBuf> {
    let non_empty = |key: &str| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    resolve_mcp_host_endpoint_candidates_from_env(
        non_empty(EOSTAGE_APP_DATA_DIR_ENV),
        non_empty("LOCALAPPDATA"),
        non_empty("APPDATA"),
        non_empty("XDG_DATA_HOME"),
        non_empty("HOME"),
        cfg!(target_os = "windows"),
        cfg!(target_os = "macos"),
    )
}

fn validate_mcp_host_endpoint_record(record: &McpHostEndpointRecord) -> Result<(), String> {
    if record.port == 0 {
        return Err("MCP host endpoint port must be in 1..=65535".to_string());
    }
    if record.pid == 0 {
        return Err("MCP host endpoint pid must be non-zero".to_string());
    }
    if record.token.trim().len() < 32 || record.token.chars().any(|c| c.is_control()) {
        return Err("MCP host endpoint bearer token is invalid".to_string());
    }
    if record.updated_at.trim().is_empty() || record.updated_at.chars().any(|c| c.is_control()) {
        return Err("MCP host endpoint updated_at timestamp is invalid".to_string());
    }
    Ok(())
}

/// Atomically writes `{ "port", "token", "pid", "updated_at" }` to `target` with
/// user-only permissions (`0700` dir / `0600` file on Unix) and fail-closed
/// symlink guards. Never includes the bearer token in error messages.
pub fn write_mcp_host_endpoint_atomic(
    target: &Path,
    record: &McpHostEndpointRecord,
) -> Result<(), String> {
    validate_mcp_host_endpoint_record(record)?;
    let dir = target
        .parent()
        .ok_or_else(|| "MCP host endpoint path has no parent directory".to_string())?;
    ensure_no_symlink_ancestors(target, "mcp_host_endpoint")?;
    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing to overwrite symlinked MCP host endpoint '{}'",
                target.display()
            ));
        }
    }

    fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create MCP host endpoint directory: {e}"))?;
    ensure_no_symlink_ancestors(target, "mcp_host_endpoint")?;
    let dir_meta = fs::symlink_metadata(dir)
        .map_err(|e| format!("failed to inspect MCP host endpoint directory: {e}"))?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err("MCP host endpoint parent must be a real directory".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("failed to set 0700 permissions on MCP endpoint dir: {e}"))?;
        let verified = fs::symlink_metadata(dir)
            .map_err(|e| format!("failed to verify MCP endpoint dir permissions: {e}"))?;
        if verified.permissions().mode() & 0o077 != 0 {
            return Err("MCP endpoint dir permissions are too permissive".to_string());
        }
    }

    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|e| format!("failed to serialize MCP host endpoint: {e}"))?;
    let tmp = dir.join(format!(
        ".{MCP_HOST_ENDPOINT_FILENAME}.tmp-{}-{}",
        std::process::id(),
        TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    let write_res = {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&tmp).and_then(|mut f| {
            f.write_all(&bytes)?;
            f.sync_all()
        })
    };
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to write MCP host endpoint temp file: {e}"));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "failed to set 0600 permissions on MCP host endpoint file: {e}"
            ));
        }
        let verified = match fs::symlink_metadata(&tmp) {
            Ok(m) => m,
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(format!(
                    "failed to verify MCP host endpoint file permissions: {e}"
                ));
            }
        };
        if verified.permissions().mode() & 0o077 != 0 {
            let _ = fs::remove_file(&tmp);
            return Err("MCP host endpoint file permissions are too permissive".to_string());
        }
    }

    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "refusing to replace symlinked MCP host endpoint '{}'",
                target.display()
            ));
        }
    }

    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed to commit MCP host endpoint file: {e}")
    })
}

/// Removes `target` only when it is a regular non-symlink file owned by `(expected_pid, expected_port)`.
pub fn remove_mcp_host_endpoint_if_owned(target: &Path, expected_pid: u32, expected_port: u16) {
    let Ok(record) = read_verified_mcp_host_endpoint(target) else {
        return;
    };
    if record.pid == expected_pid && record.port == expected_port {
        let _ = fs::remove_file(target);
    }
}

/// Reads and security-validates an endpoint file at `path` (non-symlink ancestors & leaf,
/// bounded size, Unix `dev`/`ino` match + `0600` mode check, valid record schema).
pub fn read_verified_mcp_host_endpoint(path: &Path) -> Result<McpHostEndpointRecord, String> {
    ensure_no_symlink_ancestors(path, "mcp_host_endpoint")?;
    let lmeta = fs::symlink_metadata(path).map_err(|e| {
        format!(
            "MCP host endpoint file unavailable at '{}': {e}",
            path.display()
        )
    })?;
    if lmeta.file_type().is_symlink() {
        return Err(format!(
            "refusing to read symlinked MCP host endpoint '{}'",
            path.display()
        ));
    }
    if !lmeta.is_file() {
        return Err(format!(
            "MCP host endpoint '{}' is not a regular file",
            path.display()
        ));
    }
    if lmeta.len() > MCP_HOST_ENDPOINT_MAX_BYTES as u64 {
        return Err(format!(
            "MCP host endpoint '{}' exceeds {} byte safety limit",
            path.display(),
            MCP_HOST_ENDPOINT_MAX_BYTES
        ));
    }

    let file = File::open(path)
        .map_err(|e| format!("failed to open MCP host endpoint '{}': {e}", path.display()))?;
    let fd_meta = file.metadata().map_err(|e| {
        format!(
            "failed to inspect MCP host endpoint '{}': {e}",
            path.display()
        )
    })?;
    if !fd_meta.is_file() {
        return Err(format!(
            "MCP host endpoint '{}' is not a regular file",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if fd_meta.dev() != lmeta.dev() || fd_meta.ino() != lmeta.ino() {
            return Err(format!(
                "MCP host endpoint '{}' changed during open; failing closed",
                path.display()
            ));
        }
        if fd_meta.permissions().mode() & 0o077 != 0 {
            return Err(format!(
                "MCP host endpoint '{}' has insecure permissions (expected user-only 0600)",
                path.display()
            ));
        }
    }

    let mut raw = Vec::new();
    file.take((MCP_HOST_ENDPOINT_MAX_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("failed to read MCP host endpoint '{}': {e}", path.display()))?;
    if raw.len() > MCP_HOST_ENDPOINT_MAX_BYTES {
        return Err(format!(
            "MCP host endpoint '{}' exceeds {} byte safety limit",
            path.display(),
            MCP_HOST_ENDPOINT_MAX_BYTES
        ));
    }

    let record: McpHostEndpointRecord = serde_json::from_slice(&raw).map_err(|_| {
        format!(
            "MCP host endpoint '{}' contains invalid JSON",
            path.display()
        )
    })?;
    validate_mcp_host_endpoint_record(&record)?;
    Ok(record)
}

fn probe_loopback_mcp_port(port: u16) -> Result<(), String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, MCP_HOST_ENDPOINT_PROBE_TIMEOUT)
        .map(|_| ())
        .map_err(|e| format!("loopback 127.0.0.1:{port} unreachable ({e})"))
}

/// Discovers and verifies the active EOStage Desktop loopback MCP endpoint from
/// `<app_data_dir>/v3/mcp_host_endpoint.json`.
pub fn discover_live_mcp_host_endpoint(
    expected_port: Option<u16>,
) -> Result<McpHostEndpointRecord, String> {
    let candidates = resolve_mcp_host_endpoint_candidates();
    discover_live_mcp_host_endpoint_in(&candidates, expected_port)
}

pub fn discover_live_mcp_host_endpoint_in(
    candidates: &[PathBuf],
    expected_port: Option<u16>,
) -> Result<McpHostEndpointRecord, String> {
    let mut last_detail: Option<String> = None;
    let primary_display = candidates
        .first()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| MCP_HOST_ENDPOINT_FILENAME.to_string());

    for cand in candidates {
        if fs::symlink_metadata(cand).is_err() {
            continue;
        }
        let record = match read_verified_mcp_host_endpoint(cand) {
            Ok(r) => r,
            Err(err) => {
                last_detail = Some(err);
                continue;
            }
        };
        if let Some(port) = expected_port {
            if record.port != port {
                last_detail = Some(format!(
                    "endpoint at '{}' is listening on port {}, which does not match requested --port {port}",
                    cand.display(),
                    record.port
                ));
                continue;
            }
        }
        if let Err(err) = probe_loopback_mcp_port(record.port) {
            last_detail = Some(format!(
                "EOStage Desktop does not appear to be running (stale endpoint at '{}' for PID {}: {err})",
                cand.display(),
                record.pid
            ));
            continue;
        }
        return Ok(record);
    }

    if let Some(detail) = last_detail {
        Err(format!(
            "{detail}. Please launch EOStage Desktop and retry."
        ))
    } else if let Some(port) = expected_port {
        Err(format!(
            "EOStage Desktop is not currently running or bearer token env var is unset (no matching MCP endpoint for port {port} at '{primary_display}'). Launch EOStage Desktop or set {DEFAULT_MCP_BRIDGE_TOKEN_ENV}."
        ))
    } else {
        Err(format!(
            "EOStage Desktop is not currently running (MCP endpoint file not found at '{primary_display}'). Please launch EOStage Desktop first, or pass --port <PORT> with {DEFAULT_MCP_BRIDGE_TOKEN_ENV}."
        ))
    }
}

const MCP_BRIDGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
// Server permits up to 300s for user confirmation + 300s for script execution;
// leave 60s headroom for process/setup overhead so valid tool calls never time out early.
const MCP_BRIDGE_READ_TIMEOUT: Duration = Duration::from_secs(660);
const MCP_BRIDGE_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const MCP_BRIDGE_MAX_HEADER_BYTES: usize = 32 * 1024;

/// Stateless stdio NDJSON <-> loopback HTTP/1.1 MCP JSON-RPC 2.0 proxy with
/// fixed `(port, bearer_token)` (strict mode for explicit `--port` sessions).
///
/// Never logs or echoes `bearer_token` in stdout or stderr.
pub fn run_mcp_bridge_loop_with_token<R: BufRead, W: Write, E: Write>(
    stdin: &mut R,
    stdout: &mut W,
    stderr: &mut E,
    port: u16,
    bearer_token: &str,
) -> Result<(), String> {
    run_mcp_bridge_loop_inner::<R, W, E, fn() -> Result<McpHostEndpointRecord, String>>(
        stdin,
        stdout,
        stderr,
        port,
        bearer_token,
        None,
    )
}

/// Auto-rediscovering stdio NDJSON <-> loopback HTTP/1.1 MCP proxy for long-lived
/// external MCP clients. When a request hits a connection failure or HTTP 401/403
/// (e.g. after EOStage Desktop restarts on a new ephemeral port and fresh 256-bit
/// bearer token), invokes `rediscover` once, updates `(port, token)`, and retries
/// the request transparently. Never logs or echoes any bearer token.
pub fn run_mcp_bridge_loop_with_auto_rediscovery<R, W, E, F>(
    stdin: &mut R,
    stdout: &mut W,
    stderr: &mut E,
    initial_port: u16,
    initial_token: &str,
    rediscover: F,
) -> Result<(), String>
where
    R: BufRead,
    W: Write,
    E: Write,
    F: FnMut() -> Result<McpHostEndpointRecord, String>,
{
    run_mcp_bridge_loop_inner(
        stdin,
        stdout,
        stderr,
        initial_port,
        initial_token,
        Some(rediscover),
    )
}

fn run_mcp_bridge_loop_inner<R, W, E, F>(
    stdin: &mut R,
    stdout: &mut W,
    stderr: &mut E,
    initial_port: u16,
    initial_token: &str,
    mut rediscover: Option<F>,
) -> Result<(), String>
where
    R: BufRead,
    W: Write,
    E: Write,
    F: FnMut() -> Result<McpHostEndpointRecord, String>,
{
    if initial_port == 0 {
        return Err("mcp-bridge port must be in 1..=65535".to_string());
    }
    if initial_token.trim().is_empty() || initial_token.chars().any(|c| c.is_control()) {
        return Err("mcp-bridge bearer token is empty or contains control characters".to_string());
    }

    let mut current_port = initial_port;
    let mut current_addr = SocketAddr::from(([127, 0, 0, 1], current_port));
    let mut current_token = initial_token.to_owned();
    let mut line_buf = Vec::new();

    loop {
        line_buf.clear();
        let bytes_read =
            read_bounded_mcp_bridge_line(stdin, &mut line_buf, MAX_JSON_RPC_MESSAGE_BYTES)?;
        if bytes_read == 0 {
            break;
        }
        if line_buf.len() > MAX_JSON_RPC_MESSAGE_BYTES {
            let err_resp = json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": Value::Null,
                "error": {
                    "code": JSON_RPC_INVALID_REQUEST,
                    "message": format!("JSON-RPC message exceeds {} byte limit", MAX_JSON_RPC_MESSAGE_BYTES),
                }
            });
            writeln!(stdout, "{err_resp}").map_err(|e| format!("failed to write stdout: {e}"))?;
            stdout
                .flush()
                .map_err(|e| format!("failed to flush stdout: {e}"))?;
            continue;
        }
        let line = match std::str::from_utf8(&line_buf) {
            Ok(s) => s.trim(),
            Err(_) => {
                let err_resp = json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "id": Value::Null,
                    "error": {
                        "code": JSON_RPC_PARSE_ERROR,
                        "message": "input line is not valid UTF-8",
                    }
                });
                writeln!(stdout, "{err_resp}")
                    .map_err(|e| format!("failed to write stdout: {e}"))?;
                stdout
                    .flush()
                    .map_err(|e| format!("failed to flush stdout: {e}"))?;
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }

        let parsed: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => {
                let err_resp = json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "id": Value::Null,
                    "error": {
                        "code": JSON_RPC_PARSE_ERROR,
                        "message": "malformed JSON-RPC payload",
                    }
                });
                writeln!(stdout, "{err_resp}")
                    .map_err(|e| format!("failed to write stdout: {e}"))?;
                stdout
                    .flush()
                    .map_err(|e| format!("failed to flush stdout: {e}"))?;
                continue;
            }
        };
        let req_id = parsed.get("id").cloned();

        let mut response =
            post_mcp_http_loopback(current_addr, current_port, &current_token, line.as_bytes());
        let needs_rediscover = match &response {
            Err(_) => true,
            Ok((status, _)) => *status == 401 || *status == 403,
        };
        if needs_rediscover {
            if let Some(ref mut rediscover_fn) = rediscover {
                if let Ok(fresh) = rediscover_fn() {
                    let valid_fresh = fresh.port != 0
                        && !fresh.token.trim().is_empty()
                        && !fresh.token.chars().any(|c| c.is_control());
                    if valid_fresh && (fresh.port != current_port || fresh.token != current_token) {
                        current_port = fresh.port;
                        current_addr = SocketAddr::from(([127, 0, 0, 1], current_port));
                        current_token = fresh.token;
                        let _ = writeln!(
                            stderr,
                            "mcp-bridge: reconnected to refreshed EOStage Desktop endpoint on 127.0.0.1:{current_port}"
                        );
                        response = post_mcp_http_loopback(
                            current_addr,
                            current_port,
                            &current_token,
                            line.as_bytes(),
                        );
                    }
                }
            }
        }

        match response {
            Ok((status, body)) => {
                let trimmed = body.trim();
                // JSON-RPC 2.0 §4.1: Notifications (messages without an `id`)
                // MUST NOT receive any response frame on stdout, even if
                // upstream returned an HTTP 401/4xx JSON error body.
                let Some(id) = req_id else {
                    if status >= 400 {
                        let _ = writeln!(
                            stderr,
                            "mcp-bridge: upstream returned HTTP {status} for notification"
                        );
                    }
                    continue;
                };
                if status == 202 || status == 204 || trimmed.is_empty() {
                    continue;
                }
                if status == 200 {
                    // Compact to single-line NDJSON for strict stdio MCP framing.
                    let out_line = match serde_json::from_str::<Value>(trimmed) {
                        Ok(val) => {
                            serde_json::to_string(&val).unwrap_or_else(|_| trimmed.to_string())
                        }
                        Err(_) => trimmed.replace(['\r', '\n'], " "),
                    };
                    writeln!(stdout, "{out_line}")
                        .map_err(|e| format!("failed to write stdout: {e}"))?;
                    stdout
                        .flush()
                        .map_err(|e| format!("failed to flush stdout: {e}"))?;
                } else if let Ok(mut val) = serde_json::from_str::<Value>(trimmed) {
                    if val.get("jsonrpc").is_some() {
                        // Preserve the incoming request `id` when upstream
                        // HTTP 401/4xx JSON-RPC errors omit or null `id` so
                        // strict stdio clients never hang awaiting correlation.
                        if let Some(obj) = val.as_object_mut() {
                            if obj.get("id").is_none_or(Value::is_null) {
                                obj.insert("id".to_string(), id);
                            }
                        }
                        let out_line =
                            serde_json::to_string(&val).unwrap_or_else(|_| trimmed.to_string());
                        writeln!(stdout, "{out_line}")
                            .map_err(|e| format!("failed to write stdout: {e}"))?;
                        stdout
                            .flush()
                            .map_err(|e| format!("failed to flush stdout: {e}"))?;
                    } else {
                        let code = if status == 401 || status == 403 {
                            CONTROL_PLANE_UNAUTHORIZED
                        } else {
                            JSON_RPC_INTERNAL_ERROR
                        };
                        let err_resp = json!({
                            "jsonrpc": JSON_RPC_VERSION,
                            "id": id,
                            "error": {
                                "code": code,
                                "message": format!("EOStage MCP bridge HTTP error {status}"),
                            }
                        });
                        writeln!(stdout, "{err_resp}")
                            .map_err(|e| format!("failed to write stdout: {e}"))?;
                        stdout
                            .flush()
                            .map_err(|e| format!("failed to flush stdout: {e}"))?;
                    }
                } else {
                    let code = if status == 401 || status == 403 {
                        CONTROL_PLANE_UNAUTHORIZED
                    } else {
                        JSON_RPC_INTERNAL_ERROR
                    };
                    let err_resp = json!({
                        "jsonrpc": JSON_RPC_VERSION,
                        "id": id,
                        "error": {
                            "code": code,
                            "message": format!("EOStage MCP bridge HTTP error {status}"),
                        }
                    });
                    writeln!(stdout, "{err_resp}")
                        .map_err(|e| format!("failed to write stdout: {e}"))?;
                    stdout
                        .flush()
                        .map_err(|e| format!("failed to flush stdout: {e}"))?;
                }
            }
            Err(err) => {
                let _ = writeln!(stderr, "mcp-bridge: {err}");
                if let Some(id) = req_id {
                    let err_resp = json!({
                        "jsonrpc": JSON_RPC_VERSION,
                        "id": id,
                        "error": {
                            "code": JSON_RPC_INTERNAL_ERROR,
                            "message": err,
                        }
                    });
                    writeln!(stdout, "{err_resp}")
                        .map_err(|e| format!("failed to write stdout: {e}"))?;
                    stdout
                        .flush()
                        .map_err(|e| format!("failed to flush stdout: {e}"))?;
                }
            }
        }
    }
    Ok(())
}

fn read_bounded_mcp_bridge_line<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<usize, String> {
    let mut total = 0usize;
    loop {
        let buf = reader
            .fill_buf()
            .map_err(|e| format!("failed to read stdin: {e}"))?;
        if buf.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let slice = &buf[..=pos];
            total += slice.len();
            if out.len() <= max_bytes {
                let take = (max_bytes + 1).saturating_sub(out.len()).min(slice.len());
                out.extend_from_slice(&slice[..take]);
            }
            let consumed = slice.len();
            reader.consume(consumed);
            return Ok(total);
        } else {
            let len = buf.len();
            total += len;
            if out.len() <= max_bytes {
                let take = (max_bytes + 1).saturating_sub(out.len()).min(len);
                out.extend_from_slice(&buf[..take]);
            }
            reader.consume(len);
        }
    }
}

/// Reads a single LF-terminated HTTP header/status/chunk line while strictly
/// bounding memory and bytes consumed to `max_bytes` BEFORE returning.
fn read_bounded_http_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
    limit_err: &str,
) -> Result<Option<(String, usize)>, String> {
    let mut raw = Vec::new();
    loop {
        let buf = reader
            .fill_buf()
            .map_err(|e| format!("failed to read HTTP stream: {e}"))?;
        if buf.is_empty() {
            if raw.is_empty() {
                return Ok(None);
            }
            let n = raw.len();
            let s = String::from_utf8(raw)
                .map_err(|_| "HTTP header line is not valid UTF-8".to_string())?;
            return Ok(Some((s, n)));
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if raw.len().saturating_add(take) > max_bytes {
                reader.consume(take);
                return Err(limit_err.to_string());
            }
            raw.extend_from_slice(&buf[..take]);
            reader.consume(take);
            let n = raw.len();
            let s = String::from_utf8(raw)
                .map_err(|_| "HTTP header line is not valid UTF-8".to_string())?;
            return Ok(Some((s, n)));
        }
        let len = buf.len();
        if raw.len().saturating_add(len) > max_bytes {
            reader.consume(len);
            return Err(limit_err.to_string());
        }
        raw.extend_from_slice(buf);
        reader.consume(len);
    }
}

fn post_mcp_http_loopback(
    addr: SocketAddr,
    port: u16,
    bearer_token: &str,
    body: &[u8],
) -> Result<(u16, String), String> {
    let mut stream = TcpStream::connect_timeout(&addr, MCP_BRIDGE_CONNECT_TIMEOUT)
        .map_err(|e| format!("failed to connect to EOStage MCP server on 127.0.0.1:{port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(MCP_BRIDGE_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(MCP_BRIDGE_WRITE_TIMEOUT));

    let header = format!(
        "POST /mcp HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json\r\n\
         Authorization: Bearer {bearer_token}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("failed to send HTTP request to EOStage MCP server: {e}"))?;

    let mut reader = BufReader::new(stream);
    let Some((status_line, n)) = read_bounded_http_line(
        &mut reader,
        MCP_BRIDGE_MAX_HEADER_BYTES,
        "HTTP response status line exceeded safety limit",
    )?
    else {
        return Err("EOStage MCP server closed connection before responding".to_string());
    };
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| "invalid HTTP status line from EOStage MCP server".to_string())?;

    let mut header_bytes = n;
    let mut content_length: Option<usize> = None;
    let mut has_transfer_encoding = false;
    let mut is_chunked = false;
    loop {
        let remaining = MCP_BRIDGE_MAX_HEADER_BYTES.saturating_sub(header_bytes);
        if remaining == 0 {
            return Err("HTTP response headers exceeded safety limit".to_string());
        }
        let Some((line, read)) = read_bounded_http_line(
            &mut reader,
            remaining,
            "HTTP response headers exceeded safety limit",
        )?
        else {
            break;
        };
        header_bytes += read;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            let name_lower = name.trim().to_ascii_lowercase();
            let val_trimmed = val.trim();
            if name_lower == "content-length" {
                if content_length.is_some() {
                    return Err("duplicate Content-Length header in HTTP response".to_string());
                }
                content_length =
                    Some(val_trimmed.parse::<usize>().map_err(|_| {
                        "invalid Content-Length header in HTTP response".to_string()
                    })?);
            } else if name_lower == "transfer-encoding" {
                has_transfer_encoding = true;
                if val_trimmed.to_ascii_lowercase().contains("chunked") {
                    is_chunked = true;
                }
            }
        }
    }

    if has_transfer_encoding && content_length.is_some() {
        return Err(
            "ambiguous HTTP response with both Transfer-Encoding and Content-Length".to_string(),
        );
    }

    let body_bytes = if is_chunked {
        read_chunked_http_body(&mut reader, MAX_JSON_RPC_MESSAGE_BYTES)?
    } else if let Some(len) = content_length {
        if len > MAX_JSON_RPC_MESSAGE_BYTES {
            return Err("HTTP response body exceeded 1 MiB limit".to_string());
        }
        let mut buf = vec![0u8; len];
        reader
            .read_exact(&mut buf)
            .map_err(|e| format!("failed to read HTTP response body: {e}"))?;
        buf
    } else {
        let mut buf = Vec::new();
        reader
            .take((MAX_JSON_RPC_MESSAGE_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed to read HTTP response body: {e}"))?;
        if buf.len() > MAX_JSON_RPC_MESSAGE_BYTES {
            return Err("HTTP response body exceeded 1 MiB limit".to_string());
        }
        buf
    };

    let body_str = String::from_utf8(body_bytes)
        .map_err(|_| "EOStage MCP server returned non-UTF-8 body".to_string())?;
    Ok((status_code, body_str))
}

fn read_chunked_http_body<R: BufRead>(reader: &mut R, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some((size_line, _)) =
        read_bounded_http_line(reader, 1024, "HTTP chunk size line exceeded safety limit")?
    {
        let size_hex = size_line.trim().split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| "invalid HTTP chunk size".to_string())?;
        if chunk_size == 0 {
            break;
        }
        if out.len().saturating_add(chunk_size) > max_bytes {
            return Err("chunked HTTP response exceeded 1 MiB limit".to_string());
        }
        let start = out.len();
        out.resize(start + chunk_size, 0);
        reader
            .read_exact(&mut out[start..])
            .map_err(|e| format!("failed to read HTTP chunk body: {e}"))?;
        let mut crlf = [0u8; 2];
        let _ = reader.read_exact(&mut crlf);
    }
    Ok(out)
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

/// OS-native convenience entry point for `src/bin/eostage_cli.rs` that
/// avoids panicking on non-UTF-8 arguments and exits with `EXIT_USAGE_ERROR`.
pub fn run_cli_from_os_args<I, S>(args: I) -> i32
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut stdin_lock = stdin.lock();
    let mut stdout_lock = stdout.lock();
    let mut stderr_lock = stderr.lock();

    match parse_cli_os_args(args) {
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
        assert!(parse_cli_args([
            "lineage",
            "export",
            "--workspace",
            "/tmp",
            "--format",
            "xml"
        ])
        .is_err());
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
        assert!(
            dispatch_mcp_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );

        // initialize negotiates protocol version
        let init = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        )
        .unwrap();
        assert_eq!(
            init.result.as_ref().unwrap()["protocolVersion"],
            json!("2024-11-05")
        );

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

    #[test]
    fn mcp_stdio_enforces_strict_schema_validation_and_byte_budget() {
        let defs = mcp_tool_definitions();
        let tools = defs["tools"].as_array().expect("tools array");
        assert!(
            tools.len() <= 5,
            "headless mcp-stdio tool count {} exceeds ceiling 5",
            tools.len()
        );
        for tool in tools {
            let name = tool["name"].as_str().unwrap_or("<unnamed>");
            assert_eq!(
                tool["inputSchema"]["additionalProperties"],
                json!(false),
                "headless MCP tool '{name}' must set additionalProperties: false"
            );
            assert_eq!(tool["annotations"]["readOnlyHint"], json!(true), "{name}");
            assert_eq!(
                tool["annotations"]["destructiveHint"],
                json!(false),
                "{name}"
            );
            assert_eq!(tool["annotations"]["idempotentHint"], json!(true), "{name}");
            assert_eq!(tool["annotations"]["openWorldHint"], json!(false), "{name}");
        }
        let compact_bytes = serde_json::to_vec(&defs["tools"]).unwrap().len();
        assert!(
            compact_bytes <= 2200,
            "headless mcp-stdio compact tools schema {compact_bytes} B exceeds 2200 B ceiling"
        );

        // Unknown field on eo_physics_guard_check -> -32602 naming unknown & sorted allowed fields.
        let unknown_field = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"eo_physics_guard_check","arguments":{"bogus_flag":true}}}"#,
        )
        .unwrap();
        let err = unknown_field
            .error
            .as_ref()
            .expect("must reject unknown field");
        assert_eq!(err.code, JSON_RPC_INVALID_PARAMS);
        assert!(err.message.contains("bogus_flag"), "{}", err.message);
        assert!(
            err.message.contains("input_crs, postflight, preflight, sar_mean_coherence, sar_scenes, script_content, script_rel_path"),
            "{}",
            err.message
        );

        // Type mismatch (string instead of number) -> -32602.
        let bad_type = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"eo_physics_guard_check","arguments":{"sar_mean_coherence":"0.5"}}}"#,
        )
        .unwrap();
        assert_eq!(
            bad_type.error.as_ref().expect("must reject bad type").code,
            JSON_RPC_INVALID_PARAMS
        );

        // Unknown field on zero-arg tool eo_bench_pilot20 -> -32602.
        let bench_extra = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"eo_bench_pilot20","arguments":{"extra":1}}}"#,
        )
        .unwrap();
        let bench_err = bench_extra.error.as_ref().expect("must reject extra arg");
        assert_eq!(bench_err.code, JSON_RPC_INVALID_PARAMS);
        assert!(bench_err.message.contains("extra"), "{}", bench_err.message);

        // Non-object arguments -> -32602.
        let bad_args = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"eo_lineage_verify","arguments":"not-an-object"}}"#,
        )
        .unwrap();
        assert_eq!(
            bad_args
                .error
                .as_ref()
                .expect("must reject non-object args")
                .code,
            JSON_RPC_INVALID_PARAMS
        );

        // Nested unknown fields in physics_guard preflight and sar_scenes -> -32602.
        let bad_nested_sar = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"eo_physics_guard_check","arguments":{"sar_scenes":[{"scene_id":"s1","mean_coherense":0.3}]}}}"#,
        )
        .unwrap();
        let sar_err = bad_nested_sar
            .error
            .as_ref()
            .expect("must reject typo in sar_scenes");
        assert_eq!(sar_err.code, JSON_RPC_INVALID_PARAMS);
        assert!(
            sar_err.message.contains("mean_coherense"),
            "{}",
            sar_err.message
        );

        let bad_nested_preflight = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"eo_physics_guard_check","arguments":{"preflight":{"dem_vertical_datum_typo":"egm2008"}}}}"#,
        )
        .unwrap();
        let pre_err = bad_nested_preflight
            .error
            .as_ref()
            .expect("must reject typo in preflight");
        assert_eq!(pre_err.code, JSON_RPC_INVALID_PARAMS);
        assert!(
            pre_err.message.contains("dem_vertical_datum_typo"),
            "{}",
            pre_err.message
        );

        // Nested unknown field inside eo_compute_plan targets -> -32602.
        let bad_target = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"eo_compute_plan","arguments":{"targets":[{"type":"local_host","target_id":"local-1","workspace_root":"/tmp","python_bin":"/usr/bin/python3","max_concurrency":1,"supports_gpu":false,"max_walltime_sec":60,"bogus_target_field":true}],"spec":{"job_id":"j1","workspace_id":"w1","job_name":"n1","script_uri":{"scheme":"local","path":"/tmp/s.py"},"working_dir_uri":{"scheme":"local","path":"/tmp"},"output_dir_uri":{"scheme":"local","path":"/tmp/out"},"walltime_sec":60}}}}"#,
        )
        .unwrap();
        let tgt_err = bad_target
            .error
            .as_ref()
            .expect("must reject unknown target field");
        assert_eq!(tgt_err.code, JSON_RPC_INVALID_PARAMS);
        assert!(
            tgt_err.message.contains("bogus_target_field"),
            "{}",
            tgt_err.message
        );

        // Postflight strict MCP boundary DTO: valid full health_check + stats succeeds.
        let valid_postflight_full = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":"eo_physics_guard_check","arguments":{"postflight":[{"rel_path":"out/vel.tif","health_check":{"crs":"EPSG:4326","shape":[128,128],"dtype":"float32","nodata":-9999.0,"valid_fraction":0.95,"nan_fraction":0.05,"stats":{"min":-10.0,"p2":-5.0,"p50":0.1,"p98":5.0,"max":10.0},"warnings":[]}}]}}}"#,
        )
        .unwrap();
        assert!(
            valid_postflight_full.error.is_none(),
            "valid postflight full failed: {:?}",
            valid_postflight_full.error
        );

        // Postflight strict MCP boundary DTO: optional health_check fields omitted succeeds.
        let valid_postflight_min = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":18,"method":"tools/call","params":{"name":"eo_physics_guard_check","arguments":{"postflight":[{"rel_path":"out/vel.tif","health_check":{"valid_fraction":0.95,"nan_fraction":0.05}}]}}}"#,
        )
        .unwrap();
        assert!(
            valid_postflight_min.error.is_none(),
            "valid postflight minimal failed: {:?}",
            valid_postflight_min.error
        );

        // Postflight strict MCP boundary DTO: typo in stats must reject with -32602.
        let bad_stats_typo = dispatch_mcp_line(
            r#"{"jsonrpc":"2.0","id":19,"method":"tools/call","params":{"name":"eo_physics_guard_check","arguments":{"postflight":[{"rel_path":"out/vel.tif","health_check":{"valid_fraction":0.95,"nan_fraction":0.05,"stats":{"min_val_typo":0.0}}}]}}}"#,
        )
        .unwrap();
        let stats_err = bad_stats_typo
            .error
            .as_ref()
            .expect("must reject min_val_typo in postflight health_check.stats");
        assert_eq!(stats_err.code, JSON_RPC_INVALID_PARAMS);
        assert!(
            stats_err.message.contains("min_val_typo"),
            "{}",
            stats_err.message
        );
    }

    #[test]
    fn parse_mcp_bridge_args_supports_auto_discovery_explicit_port_and_rejects_cli_token() {
        assert_eq!(
            parse_cli_args(["mcp-bridge"]).unwrap(),
            CliCommand::McpBridge {
                port: None,
                token_env: DEFAULT_MCP_BRIDGE_TOKEN_ENV.to_string(),
            }
        );
        assert_eq!(
            parse_cli_args(["--mcp-bridge"]).unwrap(),
            CliCommand::McpBridge {
                port: None,
                token_env: DEFAULT_MCP_BRIDGE_TOKEN_ENV.to_string(),
            }
        );
        assert_eq!(
            parse_cli_args(["--mcp-bridge", "--port", "41234"]).unwrap(),
            CliCommand::McpBridge {
                port: Some(41234),
                token_env: DEFAULT_MCP_BRIDGE_TOKEN_ENV.to_string(),
            }
        );
        assert_eq!(
            parse_cli_args(["mcp-bridge", "--port", "41234"]).unwrap(),
            CliCommand::McpBridge {
                port: Some(41234),
                token_env: DEFAULT_MCP_BRIDGE_TOKEN_ENV.to_string(),
            }
        );
        assert_eq!(
            parse_cli_args([
                "mcp-bridge",
                "--port",
                "41234",
                "--token-env",
                "CUSTOM_MCP_TOKEN",
            ])
            .unwrap(),
            CliCommand::McpBridge {
                port: Some(41234),
                token_env: "CUSTOM_MCP_TOKEN".to_string(),
            }
        );

        let token_err =
            parse_cli_args(["mcp-bridge", "--port", "41234", "--token", "secret"]).unwrap_err();
        assert!(token_err.to_string().contains("forbidden"));

        let token_eq_err =
            parse_cli_args(["mcp-bridge", "--port", "41234", "--token=secret"]).unwrap_err();
        assert!(token_eq_err.to_string().contains("forbidden"));

        assert!(parse_cli_args(["mcp-bridge", "--port", "0"]).is_err());
    }

    #[test]
    fn mcp_host_endpoint_write_read_permissions_symlink_and_owned_cleanup() {
        let tmp = create_isolated_temp_dir("mcp_endpoint_rw").unwrap();
        let endpoint_path = mcp_host_endpoint_path_in_app_data_dir(&tmp);
        let secret_token = "a1b2c3d4".repeat(8);
        let rec = McpHostEndpointRecord {
            port: 54321,
            token: secret_token.clone(),
            pid: std::process::id(),
            updated_at: format_utc_iso8601_now(),
        };

        // Zero side effects before rejection on invalid port or short token.
        let mut bad = rec.clone();
        bad.port = 0;
        assert!(write_mcp_host_endpoint_atomic(&endpoint_path, &bad).is_err());
        assert!(!endpoint_path.exists());

        write_mcp_host_endpoint_atomic(&endpoint_path, &rec).expect("atomic write succeeds");
        assert!(endpoint_path.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let fmode = fs::symlink_metadata(&endpoint_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(fmode, 0o600, "endpoint file must be 0600");
            let dmode = fs::symlink_metadata(endpoint_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dmode, 0o700, "endpoint parent dir must be 0700");
        }

        let loaded = read_verified_mcp_host_endpoint(&endpoint_path).expect("read verified");
        assert_eq!(loaded, rec);

        // Removing with mismatched PID or port must NOT delete another instance's endpoint.
        remove_mcp_host_endpoint_if_owned(&endpoint_path, rec.pid.wrapping_add(1), rec.port);
        assert!(endpoint_path.exists());
        remove_mcp_host_endpoint_if_owned(&endpoint_path, rec.pid, rec.port.wrapping_add(1));
        assert!(endpoint_path.exists());

        // Overly permissive permissions fail closed on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&endpoint_path, fs::Permissions::from_mode(0o644)).unwrap();
            let err = read_verified_mcp_host_endpoint(&endpoint_path).unwrap_err();
            assert!(err.contains("insecure permissions"));
            assert!(!err.contains(&secret_token));
            fs::set_permissions(&endpoint_path, fs::Permissions::from_mode(0o600)).unwrap();
        }

        // Owned cleanup removes the file.
        remove_mcp_host_endpoint_if_owned(&endpoint_path, rec.pid, rec.port);
        assert!(!endpoint_path.exists());

        // Symlinked target is rejected on both read and write.
        #[cfg(unix)]
        {
            let target_real = tmp.join("real.json");
            fs::write(&target_real, "{}").unwrap();
            std::os::unix::fs::symlink(&target_real, &endpoint_path).unwrap();
            assert!(write_mcp_host_endpoint_atomic(&endpoint_path, &rec).is_err());
            assert!(read_verified_mcp_host_endpoint(&endpoint_path).is_err());
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn mcp_host_endpoint_discovery_handles_missing_stale_and_live_loopback() {
        use std::net::TcpListener;

        let tmp = create_isolated_temp_dir("mcp_endpoint_discover").unwrap();
        let endpoint_path = mcp_host_endpoint_path_in_app_data_dir(&tmp);
        let secret_token = "f0e1d2c3".repeat(8);

        // 1. Missing file -> actionable message without token leak.
        let missing_err =
            discover_live_mcp_host_endpoint_in(std::slice::from_ref(&endpoint_path), None)
                .unwrap_err();
        assert!(missing_err.contains("EOStage Desktop is not currently running"));
        assert!(!missing_err.contains(&secret_token));

        // 2. Stale/closed loopback port -> actionable message without token leak.
        let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let stale_rec = McpHostEndpointRecord {
            port: closed_port,
            token: secret_token.clone(),
            pid: 999_999,
            updated_at: format_utc_iso8601_now(),
        };
        write_mcp_host_endpoint_atomic(&endpoint_path, &stale_rec).unwrap();
        let stale_err =
            discover_live_mcp_host_endpoint_in(std::slice::from_ref(&endpoint_path), None)
                .unwrap_err();
        assert!(stale_err.contains("launch EOStage Desktop"));
        assert!(!stale_err.contains(&secret_token));

        // 3. Live loopback listener -> discovery succeeds and returns matching record.
        let live_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let live_port = live_listener.local_addr().unwrap().port();
        let live_rec = McpHostEndpointRecord {
            port: live_port,
            token: secret_token.clone(),
            pid: std::process::id(),
            updated_at: format_utc_iso8601_now(),
        };
        write_mcp_host_endpoint_atomic(&endpoint_path, &live_rec).unwrap();
        let found = discover_live_mcp_host_endpoint_in(std::slice::from_ref(&endpoint_path), None)
            .expect("live discovery must succeed");
        assert_eq!(found, live_rec);

        // 4. Candidate path resolution respects explicit EOSTAGE_APP_DATA_DIR & platform defaults.
        let explicit_cands = resolve_mcp_host_endpoint_candidates_from_env(
            Some(PathBuf::from("/custom/eostage-data")),
            Some(PathBuf::from("/ignored/local")),
            None,
            None,
            Some(PathBuf::from("/ignored/home")),
            false,
            true,
        );
        assert_eq!(
            explicit_cands,
            vec![PathBuf::from(
                "/custom/eostage-data/v3/mcp_host_endpoint.json"
            )]
        );
        let win_cands = resolve_mcp_host_endpoint_candidates_from_env(
            None,
            Some(PathBuf::from(r"C:\Users\demo\AppData\Local")),
            Some(PathBuf::from(r"C:\Users\demo\AppData\Roaming")),
            None,
            None,
            true,
            false,
        );
        assert_eq!(
            win_cands[0],
            PathBuf::from(r"C:\Users\demo\AppData\Local")
                .join("EOStage")
                .join("v3")
                .join("mcp_host_endpoint.json")
        );
        // Isolated Windows LOCALAPPDATA profile must NOT fall through to unrelated APPDATA.
        let isolated_win_cands = resolve_mcp_host_endpoint_candidates_from_env(
            None,
            Some(PathBuf::from("/isolated/profile/local")),
            Some(PathBuf::from("/real-user/AppData/Roaming")),
            None,
            None,
            true,
            false,
        );
        assert!(
            isolated_win_cands
                .iter()
                .all(|p| !p.starts_with("/real-user/AppData/Roaming")),
            "isolated Windows LOCALAPPDATA must not fall through to real APPDATA: {isolated_win_cands:?}"
        );

        drop(live_listener);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn mcp_bridge_explicit_port_and_token_env_bypasses_endpoint_file() {
        use std::io::Cursor;
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let secret_token = "99887766".repeat(8);
        let custom_env = format!("EOSTAGE_TEST_EXPLICIT_MCP_TOK_{}", std::process::id());
        let expected_auth = format!("authorization: bearer {secret_token}");

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut seen_auth = false;
            let mut content_len = 0usize;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                let t = h.trim();
                if t.is_empty() {
                    break;
                }
                let lower = t.to_ascii_lowercase();
                if lower == expected_auth {
                    seen_auth = true;
                }
                if let Some(rest) = lower.strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap();
                }
            }
            assert!(seen_auth);
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body).unwrap();
            let resp_body = r#"{"jsonrpc":"2.0","id":7,"result":{"ok":true}}"#;
            let http = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            stream.write_all(http.as_bytes()).unwrap();
        });

        env::set_var(&custom_env, &secret_token);
        let cmd = parse_cli_args([
            "mcp-bridge",
            "--port",
            &port.to_string(),
            "--token-env",
            &custom_env,
        ])
        .unwrap();
        let mut stdin = Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit_code = run_cli_with_io(cmd, &mut stdin, &mut stdout, &mut stderr);
        env::remove_var(&custom_env);
        server.join().unwrap();

        assert_eq!(exit_code, EXIT_OK);
        let out_str = String::from_utf8(stdout).unwrap();
        let err_str = String::from_utf8(stderr).unwrap();
        assert!(!out_str.contains(&secret_token));
        assert!(!err_str.contains(&secret_token));
        let parsed: Value = serde_json::from_str(out_str.trim()).unwrap();
        assert_eq!(parsed["id"], json!(7));
        assert_eq!(parsed["result"]["ok"], json!(true));
    }

    #[test]
    fn mcp_bridge_explicit_port_and_token_env_stays_strict_on_401() {
        use std::io::Cursor;
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let secret_token = "77665544".repeat(8);
        let custom_env = format!("EOSTAGE_TEST_STRICT_401_MCP_TOK_{}", std::process::id());

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut content_len = 0usize;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                let t = h.trim();
                if t.is_empty() {
                    break;
                }
                if let Some(rest) = t.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body).unwrap();
            let err_body =
                r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"unauthorized"}}"#;
            let http = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                err_body.len(),
                err_body
            );
            stream.write_all(http.as_bytes()).unwrap();
        });

        env::set_var(&custom_env, &secret_token);
        let cmd = parse_cli_args([
            "mcp-bridge",
            "--port",
            &port.to_string(),
            "--token-env",
            &custom_env,
        ])
        .unwrap();
        let mut stdin = Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":19,\"method\":\"ping\"}\n");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit_code = run_cli_with_io(cmd, &mut stdin, &mut stdout, &mut stderr);
        env::remove_var(&custom_env);
        server.join().unwrap();

        assert_eq!(exit_code, EXIT_OK);
        let out_str = String::from_utf8(stdout).unwrap();
        let err_str = String::from_utf8(stderr).unwrap();
        assert!(!out_str.contains(&secret_token));
        assert!(!err_str.contains(&secret_token));
        assert!(
            !err_str.contains("reconnected to refreshed"),
            "explicit --port + token env must never auto-rediscover"
        );
        let parsed: Value = serde_json::from_str(out_str.trim()).unwrap();
        assert_eq!(parsed["id"], json!(19));
        assert_eq!(parsed["error"]["code"], json!(CONTROL_PLANE_UNAUTHORIZED));
    }

    #[test]
    fn mcp_bridge_auto_rediscovers_after_host_restart_and_token_rotation() {
        use std::io::Cursor;
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        use std::sync::Arc;
        use std::thread;

        let tmp = create_isolated_temp_dir("mcp_bridge_restart").unwrap();
        let endpoint_path = mcp_host_endpoint_path_in_app_data_dir(&tmp);

        let token1 = "11112222".repeat(8);
        let token2 = "33334444".repeat(8);
        let token3 = "55556666".repeat(8);

        // Server 1 handles request #1 then exits (simulating EOStage shutdown -> connection refused).
        let listener1 = TcpListener::bind("127.0.0.1:0").unwrap();
        let port1 = listener1.local_addr().unwrap().port();
        // Server 2 handles request #2 with token2, then returns HTTP 401 on request #3 (simulating token rotation).
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        // Server 3 handles retried request #3 with token3.
        let listener3 = TcpListener::bind("127.0.0.1:0").unwrap();
        let port3 = listener3.local_addr().unwrap().port();

        write_mcp_host_endpoint_atomic(
            &endpoint_path,
            &McpHostEndpointRecord {
                port: port1,
                token: token1.clone(),
                pid: std::process::id(),
                updated_at: format_utc_iso8601_now(),
            },
        )
        .unwrap();

        let serve_one = |listener: &TcpListener, expected_tok: &str, generation: &str| {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut auth_ok = false;
            let mut content_len = 0usize;
            let expected_hdr = format!("authorization: bearer {expected_tok}");
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                let t = h.trim();
                if t.is_empty() {
                    break;
                }
                let lower = t.to_ascii_lowercase();
                if lower == expected_hdr {
                    auth_ok = true;
                }
                if let Some(rest) = lower.strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body).unwrap();
            let req: Value = serde_json::from_slice(&body).unwrap();
            if !auth_ok {
                let err_body = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"unauthorized"}}"#;
                let http = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    err_body.len(),
                    err_body
                );
                stream.write_all(http.as_bytes()).unwrap();
                return;
            }
            let resp_body = serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": { "gen": generation }
            }))
            .unwrap();
            let http = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            stream.write_all(http.as_bytes()).unwrap();
        };

        let ep_for_s1 = endpoint_path.clone();
        let tok1_s = token1.clone();
        let tok2_s = token2.clone();
        let t1 = thread::spawn(move || {
            let (mut stream, _) = listener1.accept().unwrap();
            // Simulate EOStage restarting onto port2/token2 and closing listener1
            // BEFORE delivering reply #1 so request #2 deterministically sees
            // ECONNREFUSED on port1 and the fresh port2 endpoint file on disk.
            write_mcp_host_endpoint_atomic(
                &ep_for_s1,
                &McpHostEndpointRecord {
                    port: port2,
                    token: tok2_s,
                    pid: std::process::id(),
                    updated_at: format_utc_iso8601_now(),
                },
            )
            .unwrap();
            drop(listener1);

            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let expected_hdr = format!("authorization: bearer {tok1_s}");
            let mut auth_ok = false;
            let mut content_len = 0usize;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                let t = h.trim();
                if t.is_empty() {
                    break;
                }
                let lower = t.to_ascii_lowercase();
                if lower == expected_hdr {
                    auth_ok = true;
                }
                if let Some(rest) = lower.strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap();
                }
            }
            assert!(auth_ok);
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body).unwrap();
            let req: Value = serde_json::from_slice(&body).unwrap();
            let resp_body = serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": { "gen": "gen1" }
            }))
            .unwrap();
            let http = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            stream.write_all(http.as_bytes()).unwrap();
        });

        let ep_for_s2 = endpoint_path.clone();
        let tok2_s2 = token2.clone();
        let tok3_s2 = token3.clone();
        let t2 = thread::spawn(move || {
            // Request #2 succeeds after connection-refused rediscovery.
            // Ignore any zero-byte TCP probe from probe_loopback_mcp_port.
            loop {
                let (mut stream, _) = listener2.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    continue;
                }
                let expected_hdr = format!("authorization: bearer {tok2_s2}");
                let mut auth_ok = false;
                let mut content_len = 0usize;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    let t = h.trim();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if lower == expected_hdr {
                        auth_ok = true;
                    }
                    if let Some(rest) = lower.strip_prefix("content-length:") {
                        content_len = rest.trim().parse().unwrap();
                    }
                }
                assert!(auth_ok, "retried request #2 must carry fresh token2");
                let mut body = vec![0u8; content_len];
                reader.read_exact(&mut body).unwrap();
                let req: Value = serde_json::from_slice(&body).unwrap();
                // Rotate endpoint to server 3 BEFORE sending reply #2 so request #3
                // sees HTTP 401 on server 2 and immediately rediscovers server 3.
                write_mcp_host_endpoint_atomic(
                    &ep_for_s2,
                    &McpHostEndpointRecord {
                        port: port3,
                        token: tok3_s2,
                        pid: std::process::id(),
                        updated_at: format_utc_iso8601_now(),
                    },
                )
                .unwrap();
                let resp_body = serde_json::to_string(&json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": { "gen": "gen2" }
                }))
                .unwrap();
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                stream.write_all(http.as_bytes()).unwrap();
                break;
            }
            serve_one(&listener2, "different-token-triggers-401", "never");
        });

        let tok3_s3 = token3.clone();
        let t3 = thread::spawn(move || loop {
            let (mut stream, _) = listener3.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let expected_hdr = format!("authorization: bearer {tok3_s3}");
            let mut auth_ok = false;
            let mut content_len = 0usize;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                let t = h.trim();
                if t.is_empty() {
                    break;
                }
                let lower = t.to_ascii_lowercase();
                if lower == expected_hdr {
                    auth_ok = true;
                }
                if let Some(rest) = lower.strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap();
                }
            }
            assert!(auth_ok, "retried request #3 must carry fresh token3");
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body).unwrap();
            let req: Value = serde_json::from_slice(&body).unwrap();
            let resp_body = serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": { "gen": "gen3" }
            }))
            .unwrap();
            let http = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            stream.write_all(http.as_bytes()).unwrap();
            break;
        });

        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}\n"
        );
        let mut stdin = Cursor::new(input.as_bytes());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let rediscover_calls = Arc::new(AtomicUsize::new(0));
        let rc = Arc::clone(&rediscover_calls);
        let ep_for_rediscover = endpoint_path.clone();

        run_mcp_bridge_loop_with_auto_rediscovery(
            &mut stdin,
            &mut stdout,
            &mut stderr,
            port1,
            &token1,
            move || {
                rc.fetch_add(1, AtomicOrdering::SeqCst);
                discover_live_mcp_host_endpoint_in(std::slice::from_ref(&ep_for_rediscover), None)
            },
        )
        .expect("auto-rediscovery loop must survive restart and token rotation");

        t1.join().unwrap();
        t2.join().unwrap();
        t3.join().unwrap();

        assert_eq!(rediscover_calls.load(AtomicOrdering::SeqCst), 2);
        let out_str = String::from_utf8(stdout).unwrap();
        let err_str = String::from_utf8(stderr).unwrap();
        for tok in [&token1, &token2, &token3] {
            assert!(!out_str.contains(tok), "stdout must never leak token");
            assert!(!err_str.contains(tok), "stderr must never leak token");
        }
        let lines: Vec<&str> = out_str.lines().collect();
        assert_eq!(lines.len(), 3);
        let r1: Value = serde_json::from_str(lines[0]).unwrap();
        let r2: Value = serde_json::from_str(lines[1]).unwrap();
        let r3: Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(r1["result"]["gen"], json!("gen1"));
        assert_eq!(r2["result"]["gen"], json!("gen2"));
        assert_eq!(r3["result"]["gen"], json!("gen3"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn mcp_bridge_loop_forwards_ndjson_with_bearer_and_never_leaks_token() {
        use std::io::Cursor;
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let secret_token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let expected_auth = format!("authorization: bearer {secret_token}");
        let expected_host = format!("host: 127.0.0.1:{port}");

        let server = thread::spawn(move || {
            for idx in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                reader.read_line(&mut req_line).unwrap();
                assert!(req_line.starts_with("POST /mcp HTTP/1.1"));

                let mut seen_host = false;
                let mut seen_auth = false;
                let mut seen_ct = false;
                let mut content_len = 0usize;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    let trimmed = h.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    let lower = trimmed.to_ascii_lowercase();
                    if lower == expected_host {
                        seen_host = true;
                    }
                    if lower == expected_auth {
                        seen_auth = true;
                    }
                    if lower == "content-type: application/json" {
                        seen_ct = true;
                    }
                    if let Some(rest) = lower.strip_prefix("content-length:") {
                        content_len = rest.trim().parse().unwrap();
                    }
                }
                assert!(seen_host, "missing exact loopback Host header");
                assert!(seen_auth, "missing Authorization Bearer header");
                assert!(seen_ct, "missing Content-Type header");

                let mut body = vec![0u8; content_len];
                reader.read_exact(&mut body).unwrap();
                let req_json: Value = serde_json::from_slice(&body).unwrap();

                match idx {
                    0 => {
                        let resp_body = serde_json::to_string(&json!({
                            "jsonrpc": "2.0",
                            "id": req_json["id"],
                            "result": { "protocolVersion": "2025-03-26" }
                        }))
                        .unwrap();
                        let http = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp_body.len(),
                            resp_body
                        );
                        stream.write_all(http.as_bytes()).unwrap();
                    }
                    1 => {
                        // Notification -> 202 Accepted with empty body
                        let http = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        stream.write_all(http.as_bytes()).unwrap();
                    }
                    _ => {
                        // Simulate 401 Unauthorized without JSON body
                        let http = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 12\r\nConnection: close\r\n\r\nunauthorized";
                        stream.write_all(http.as_bytes()).unwrap();
                    }
                }
            }
        });

        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n"
        );
        let mut stdin = Cursor::new(input.as_bytes());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        run_mcp_bridge_loop_with_token(&mut stdin, &mut stdout, &mut stderr, port, secret_token)
            .unwrap();
        server.join().unwrap();

        let out_str = String::from_utf8(stdout).unwrap();
        let err_str = String::from_utf8(stderr).unwrap();
        assert!(!out_str.contains(secret_token));
        assert!(!err_str.contains(secret_token));

        let lines: Vec<&str> = out_str.lines().collect();
        assert_eq!(lines.len(), 2, "notification should emit no stdout line");

        let r1: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(r1["id"], json!(1));
        assert_eq!(r1["result"]["protocolVersion"], json!("2025-03-26"));

        let r2: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(r2["id"], json!(2));
        assert_eq!(r2["error"]["code"], json!(CONTROL_PLANE_UNAUTHORIZED));
    }

    #[test]
    fn mcp_bridge_preserves_request_id_on_401_json_and_silences_notifications() {
        use std::io::Cursor;
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mock_token = "test_".to_string() + &"ab".repeat(24);

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                reader.read_line(&mut req_line).unwrap();
                let mut content_len = 0usize;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    let trimmed = h.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some(rest) = trimmed.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        content_len = rest.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0u8; content_len];
                reader.read_exact(&mut body).unwrap();

                // Return HTTP 401 with JSON-RPC error carrying `"id": null` (exact
                // shape emitted by `acp_mcp_bridge.rs` on bearer rejection).
                let resp_body = serde_json::to_string(&json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32001, "message": "unauthorized" }
                }))
                .unwrap();
                let http = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                stream.write_all(http.as_bytes()).unwrap();
            }
        });

        // Request #1 has `id: 42`; message #2 is a JSON-RPC Notification (no `id`).
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":42,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n"
        );
        let mut stdin = Cursor::new(input.as_bytes());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        run_mcp_bridge_loop_with_token(&mut stdin, &mut stdout, &mut stderr, port, &mock_token)
            .unwrap();
        server.join().unwrap();

        let out_str = String::from_utf8(stdout).unwrap();
        let lines: Vec<&str> = out_str.lines().collect();
        assert_eq!(
            lines.len(),
            1,
            "notification must emit zero stdout lines even on 401 JSON-RPC error"
        );
        let r1: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(
            r1["id"],
            json!(42),
            "401 JSON-RPC error with id:null must be rewritten to incoming request id"
        );
        assert_eq!(r1["error"]["code"], json!(-32001));
    }

    #[test]
    fn mcp_bridge_rejects_oversized_http_response_headers() {
        use std::io::Cursor;
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mock_token = "test_".to_string() + &"cd".repeat(24);

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let huge_header = format!(
                "HTTP/1.1 200 OK\r\nX-Huge: {}\r\n\r\n",
                "A".repeat(MCP_BRIDGE_MAX_HEADER_BYTES + 1024)
            );
            let _ = stream.write_all(huge_header.as_bytes());
        });

        let input = "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/list\"}\n";
        let mut stdin = Cursor::new(input.as_bytes());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        run_mcp_bridge_loop_with_token(&mut stdin, &mut stdout, &mut stderr, port, &mock_token)
            .unwrap();
        server.join().unwrap();

        let out_str = String::from_utf8(stdout).unwrap();
        let resp: Value = serde_json::from_str(out_str.trim()).unwrap();
        assert_eq!(resp["id"], json!(9));
        assert_eq!(resp["error"]["code"], json!(JSON_RPC_INTERNAL_ERROR));
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("safety limit"));
    }
}
