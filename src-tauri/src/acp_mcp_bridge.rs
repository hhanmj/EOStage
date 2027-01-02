//! Built-in 14-tool Remote Sensing MCP Server Bridge for Local ACP Agents.
//!
//! Security model:
//! - Loopback-only (`127.0.0.1:0` ephemeral port) using pure `std::net::TcpListener`.
//! - Bounded HTTP/1.1 header reading (32 KiB cap enforced before auth), concurrency cap,
//!   duplicate `Host`/`Content-Length` rejection, and `Transfer-Encoding` rejection.
//! - Per-session 256-bit Bearer token verified in constant time via
//!   `insar_agent::control_plane_protocol::BearerTokenAuth`.
//! - Literal `Host: 127.0.0.1:<port>` check (DNS rebinding protection).
//! - Rejects any `Origin` or `Sec-Fetch-Site` header (browser CSRF protection).
//! - Requires `Content-Type: application/json` and caps request bodies at 1 MiB.
//! - Server-side secondary confirmation gate for `Tier::Confirm` tools
//!   (`eostage_code_runner_run`, `eostage_create_download_task`), ensuring external
//!   agents cannot bypass EOStage user approval even in `--yolo` / `AutoApprove` mode.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use insar_agent::compute_target::MountBinding;
use insar_agent::control_plane_protocol::{
    BearerTokenAuth, CONTROL_PLANE_UNAUTHORIZED, JSON_RPC_INVALID_PARAMS, JSON_RPC_INVALID_REQUEST,
    JSON_RPC_METHOD_NOT_FOUND, JSON_RPC_PARSE_ERROR, JSON_RPC_VERSION, MAX_JSON_RPC_MESSAGE_BYTES,
};
use insar_agent::data_uri::DataURI;
use insar_agent::geo_compute::{GeoComputeInput, GeoComputeStatus};
use insar_agent::local_files::WorkspacePathPolicy;
use insar_agent::script_artifact::{
    validate_script_artifact, validate_script_id, CodeRunnerLineageMeta, ExecutableScriptArtifact,
    NetworkPolicy, ScriptComputeTarget, ScriptOutputZoneW, ScriptRevisionSnapshot,
    ScriptRevisionSource,
};
use insar_agent::session::StoreAccess;
use insar_agent_mcp::catalog_protocol::{
    normalize_meta_tool_name, CatalogDispatcher, CatalogToolSchema, CatalogToolTier, ExecutionMode,
    CAPABILITY_PROFILE_CATALOG_V1, META_TOOL_CATALOG, META_TOOL_SCHEMA,
};
use insar_agent_mcp::output_confinement::validate_output_name;
use insar_agent_mcp::recoverable_error::{McpErrorCode, StructuredMcpError};
use insar_agent_mcp::session_jobs::{SessionId, SessionJobRegistry};
use insar_agent_mcp::{LegacyMcpCatalogAdapter, McpClient, RemoteTool};
use insar_agent_model::{ErrorKind, ModelError};
use insar_application_service::{
    ApplicationAoiState, ApplicationCatalogSearchAndFreezeRequest, ApplicationWorkingAoi,
    StoreBatchPageRequest,
};
use insar_core::{CatalogSearchQuery, DownloadLayout, SnapshotItem, StoreCreateTaskRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tauri::Manager;
use tokio_util::sync::CancellationToken;

use crate::agent::AgentHostState;
use crate::application::ApplicationServiceState;
use crate::code_runner_commands::{redact_code_runner_log, ActiveCodeRunRegistry};
use crate::code_runner_store::CodeRunnerStore;
use crate::compute_local::execute_geo_compute_request_with_stream;
use crate::insar_assistant_tools::diagnose_insar_qc_metrics;
use crate::insar_presets::{
    all_insar_study_area_presets, get_insar_study_area_preset, validate_preset_config_whitelist,
    InsarStudyAreaPresetId, PresetConfigWhitelistInput,
};
use crate::insar_ts_engine::{
    default_engine as default_insar_ts_engine, AuditInvariantsRequest, QueryPointRequest,
    QueryProfileRequest, TimeSeriesBackend, TimeSeriesQueryEngine, WorkspaceSummaryRequest,
};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const MCP_SERVER_NAME: &str = "eostage-rs";
pub const MCP_SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MCP_EVENT_MAP_LAYER_LOAD: &str = "acp:map-layer-load";
pub const MCP_EVENT_AOI_CHANGED: &str = "acp:aoi-changed";
pub const MCP_EVENT_SEARCH_UPDATED: &str = "acp:search-updated";
const MAX_SESSION_RECENT_BATCHES: usize = 20;
pub const MCP_MAX_BODY_BYTES: usize = MAX_JSON_RPC_MESSAGE_BYTES;
pub const MCP_MAX_HEADER_BYTES: usize = 32 * 1024;
pub const MCP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(300);
pub const MCP_DOWNLOAD_MAX_BYTES: u64 = insar_acp::permission_bridge::AUTO_APPROVE_MAX_BYTES;
const MCP_MAX_CONCURRENT_CONNS: usize = 32;
const MCP_TOOL_RUN_DEFAULT_TIMEOUT_SEC: u64 = 120;
const MCP_TOOL_RUN_MAX_TIMEOUT_SEC: u64 = 300;
#[cfg(test)]
const MCP_STDOUT_MAX_BYTES: usize = 64 * 1024;

static MCP_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

/// Risk / approval tier for each built-in remote sensing MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpToolTier {
    /// Read-only inspection; executes directly without confirmation.
    Read,
    /// Workspace state or script staging; executes and emits UI notification.
    Disclose,
    /// Side-effecting execution (code execution / download creation); requires
    /// explicit EOStage client approval via `acp:permission-request`.
    Confirm,
}

/// Explicit MCP tool behavioral annotations decoupled from confirmation tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

/// Static descriptor for a built-in EOStage MCP tool.
#[derive(Debug, Clone)]
pub struct McpToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub tier: McpToolTier,
    pub annotations: McpToolAnnotations,
    pub input_schema: Value,
}

/// Confirmation request emitted by `Tier::Confirm` MCP tools before executing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpConfirmRequest {
    pub request_id: String,
    pub session_id: String,
    pub tool_name: String,
    pub title: String,
    pub risk_level: String,
    pub summary: String,
    pub parameters_preview: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_bytes: Option<u64>,
}

/// Outcome returned by the EOStage confirmation gate for a `Tier::Confirm` MCP tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpConfirmOutcome {
    Approved,
    Rejected { reason: String },
}

/// Callback interface connecting the MCP server to EOStage's host state and confirmation UI.
pub trait McpHostBackend: Send + Sync {
    fn workspace_root(&self) -> PathBuf;
    fn get_workspace_state(&self) -> Result<Value, String>;
    fn set_working_aoi(&self, session_id: &str, args: &Map<String, Value>)
        -> Result<Value, String>;
    fn list_satellite_sources(&self) -> Result<Value, String>;
    fn search_satellite_scenes(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String>;
    fn load_map_layer(&self, session_id: &str, args: &Map<String, Value>) -> Result<Value, String>;
    fn code_runner_write(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String>;
    fn code_runner_run(&self, session_id: &str, args: &Map<String, Value>)
        -> Result<Value, String>;
    fn insar_preset_plan(&self, args: &Map<String, Value>) -> Result<Value, String>;
    fn insar_qc_diagnose(&self, args: &Map<String, Value>) -> Result<Value, String>;
    fn insar_ts_query_point(&self, _args: &Map<String, Value>) -> Result<Value, String> {
        Err("insar_ts_query_point backend is not configured".to_string())
    }
    fn insar_ts_query_profile(&self, _args: &Map<String, Value>) -> Result<Value, String> {
        Err("insar_ts_query_profile backend is not configured".to_string())
    }
    fn insar_ts_workspace_summary(&self, _args: &Map<String, Value>) -> Result<Value, String> {
        Err("insar_ts_workspace_summary backend is not configured".to_string())
    }
    fn insar_ts_audit_invariants(&self, _args: &Map<String, Value>) -> Result<Value, String> {
        Err("insar_ts_audit_invariants backend is not configured".to_string())
    }
    fn create_download_task(&self, args: &Map<String, Value>) -> Result<Value, String>;
    fn request_confirmation(&self, req: McpConfirmRequest) -> McpConfirmOutcome;

    /// Authoritative server-side byte estimate for `eostage_create_download_task`
    /// computed from the frozen `SearchBatch` candidate `SnapshotItem`s.
    fn estimate_download_bytes(&self, _args: &Map<String, Value>) -> Result<Option<u64>, String> {
        Ok(None)
    }

    /// Resolves and pins the immutable script revision `(version, code_sha256)` BEFORE
    /// requesting user confirmation for `eostage_code_runner_run` to prevent TOCTOU swaps.
    fn pin_script_revision_for_run(
        &self,
        _args: &Map<String, Value>,
    ) -> Result<Option<(u32, String)>, String> {
        Ok(None)
    }

    /// Signals cancellation for any host-side compute runs owned by this session
    /// during session close or application teardown.
    fn cancel_active_runs(&self) {}
}

/// Returns the 14 built-in EOStage remote sensing MCP tool definitions.
pub fn builtin_mcp_tool_specs() -> Vec<McpToolSpec> {
    vec![
        McpToolSpec {
            name: "eostage_get_workspace_state",
            description: "Read current EOStage workspace state: working AOI, frozen search batches, download task overview, and workspace root.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        McpToolSpec {
            name: "eostage_set_working_aoi",
            description: "Update the EOStage working Area of Interest (AOI) using GeoJSON Polygon/MultiPolygon or [west, south, east, north] bbox, and sync the map canvas.",
            tier: McpToolTier::Disclose,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "display_name": { "type": "string", "description": "Human-readable AOI name" },
                    "bbox": {
                        "type": "array",
                        "items": { "type": "number" },
                        "minItems": 4,
                        "maxItems": 4,
                        "description": "[west, south, east, north] in EPSG:4326"
                    },
                    "geometry": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["type", "coordinates"],
                        "properties": {
                            "type": { "type": "string", "enum": ["Polygon", "MultiPolygon"] },
                            "coordinates": { "type": "array" },
                            "bbox": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 }
                        },
                        "description": "Optional GeoJSON Polygon/MultiPolygon geometry"
                    },
                    "crs": { "type": "string", "default": "EPSG:4326" },
                    "source_kind": { "type": "string", "default": "agent_mcp" }
                },
                "required": ["bbox"]
            }),
        },
        McpToolSpec {
            name: "eostage_list_satellite_sources",
            description: "List available EOStage satellite data sources (Sentinel-1, Sentinel-2, NISAR, ALOS-2, DEM, etc.) and provider capabilities.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        McpToolSpec {
            name: "eostage_search_satellite_scenes",
            description: "Search multi-source satellite catalog scenes and freeze a search batch in EOStage workbench.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: true,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "logical_dataset": { "type": "string", "minLength": 1, "description": "Logical dataset identifier (e.g. sentinel1_slc, nisar_gslc, sentinel2_l2a)" },
                    "provider_id": { "type": "string", "minLength": 1, "description": "Catalog provider identifier (e.g. asf, cdse, cmr)" },
                    "native_collection_id": { "type": "string", "minLength": 1, "description": "Provider-native collection identifier" },
                    "aoi_name": { "type": "string", "description": "Display name for the search AOI" },
                    "aoi_geojson": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["type", "coordinates"],
                        "properties": {
                            "type": { "type": "string", "enum": ["Polygon", "MultiPolygon"] },
                            "coordinates": { "type": "array" },
                            "bbox": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 }
                        },
                        "description": "Optional GeoJSON geometry; falls back to current working AOI"
                    },
                    "result_limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 25 },
                    "filters": { "type": "object", "description": "Provider query filters (date range, polarization, orbit, etc.)" }
                },
                "required": ["logical_dataset", "provider_id", "native_collection_id"]
            }),
        },
        McpToolSpec {
            name: "eostage_load_map_layer",
            description: "Load a local GeoTIFF/GeoJSON/Vector layer onto the EOStage session map canvas and optionally fly to its bounds.",
            tier: McpToolTier::Disclose,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "layer_id": { "type": "string", "description": "Stable identifier for the map layer" },
                    "title": { "type": "string", "minLength": 1, "description": "Display title in the layer tree" },
                    "source_path": { "type": "string", "minLength": 1, "description": "Workspace-relative path to an existing local raster/vector file" },
                    "layer_kind": { "type": "string", "enum": ["raster", "vector", "geojson", "cog", "insar_phase", "insar_coherence", "insar_velocity"], "default": "raster" },
                    "bbox": {
                        "type": "array",
                        "items": { "type": "number" },
                        "minItems": 4,
                        "maxItems": 4
                    },
                    "opacity": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.85 },
                    "fly_to": { "type": "boolean", "default": true }
                },
                "required": ["title", "source_path"]
            }),
        },
        McpToolSpec {
            name: "eostage_code_runner_write",
            description: "Write or update an executable Python/GEE script revision in the EOStage Code Runner Panel and notify the UI.",
            tier: McpToolTier::Disclose,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "script_id": { "type": "string", "minLength": 1, "description": "Alphanumeric/dash/underscore script identifier" },
                    "title": { "type": "string", "minLength": 1, "description": "Human-readable script title" },
                    "code": { "type": "string", "description": "Complete script source code" },
                    "script_rel_path": { "type": "string", "description": "Relative path under scripts/ or scratch/ (e.g. scripts/analysis.py)" },
                    "env_name": { "type": "string", "description": "Optional Python environment name (defaults to workspace conda_env or auto)" },
                    "timeout_sec": { "type": "integer", "minimum": 5, "maximum": 300, "default": 120 }
                },
                "required": ["script_id", "title", "code"]
            }),
        },
        McpToolSpec {
            name: "eostage_code_runner_run",
            description: "Execute a staged Code Runner script inside EOStage's sandboxed workspace (Zone-W). Requires explicit user confirmation in EOStage.",
            tier: McpToolTier::Confirm,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "script_id": { "type": "string", "minLength": 1, "description": "Script identifier previously saved via eostage_code_runner_write" },
                    "timeout_sec": { "type": "integer", "minimum": 5, "maximum": 300, "default": 120 }
                },
                "required": ["script_id"]
            }),
        },
        McpToolSpec {
            name: "eostage_insar_preset_plan",
            description: "Retrieve an empirical InSAR study-area preset (or list all 6 presets), apply C/L-band parameter adaptation, validate whitelist guards, and estimate disk/memory footprint.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "preset_id": { "type": "string", "description": "Optional preset ID; omit to list all available presets" },
                    "sensor_band": { "type": "string", "enum": ["C", "L"], "default": "C" },
                    "scene_count": { "type": "integer", "minimum": 2, "maximum": 500, "default": 20 },
                    "overrides": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "deramp": { "type": "string" },
                            "unwrap_error_ramp": { "type": "string" },
                            "unwrap_error_method": { "type": "string" },
                            "tropo_method": { "type": "string" },
                            "step_func_date": { "type": "string" },
                            "time_func_periodic": { "type": "string" }
                        }
                    }
                }
            }),
        },
        McpToolSpec {
            name: "eostage_insar_qc_diagnose",
            description: "Run EOStage InSAR quality-control diagnostics and parameter suggestions on provided QC metrics JSON or a workspace QC summary file.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "metrics": { "type": "object", "description": "Inline InSAR QC metrics JSON object" },
                    "qc_file_rel_path": { "type": "string", "minLength": 1, "description": "Workspace-relative path to a QC JSON file" }
                },
                "anyOf": [
                    { "required": ["metrics"] },
                    { "required": ["qc_file_rel_path"] }
                ]
            }),
        },
        McpToolSpec {
            name: "eostage_insar_ts_query_point",
            description: "Query a single MintPy or CF-1.8 insarcube InSAR time-series pixel by (lat, lon) or (row, col) with shared Rust OLS regression (linear, linear_seasonal, linear_step) and deterministic physical-invariant flags.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mintpy_rel_dir": { "type": "string", "minLength": 1, "description": "Workspace-relative path to MintPy output directory" },
                    "cf_grid_rel_path": { "type": "string", "minLength": 1, "description": "Workspace-relative path to CF-1.8 insarcube NetCDF-4 (.nc) asset" },
                    "lat": { "type": "number", "minimum": -90, "maximum": 90 },
                    "lon": { "type": "number", "minimum": -180, "maximum": 180 },
                    "row": { "type": "integer", "minimum": 0 },
                    "col": { "type": "integer", "minimum": 0 },
                    "fit_model": { "type": "string", "enum": ["linear", "linear_seasonal", "linear_step"], "default": "linear" },
                    "step_date": { "type": "string", "pattern": "^[0-9]{8}$", "description": "Required Gregorian YYYYMMDD date when fit_model == linear_step" },
                    "compare_ref_lat": { "type": "number", "minimum": -90, "maximum": 90 },
                    "compare_ref_lon": { "type": "number", "minimum": -180, "maximum": 180 }
                },
                "oneOf": [
                    { "required": ["mintpy_rel_dir"], "not": { "required": ["cf_grid_rel_path"] } },
                    { "required": ["cf_grid_rel_path"], "not": { "required": ["mintpy_rel_dir"] } }
                ]
            }),
        },
        McpToolSpec {
            name: "eostage_insar_ts_query_profile",
            description: "Extract a read-only spatial InSAR transect between two WGS84 endpoints with geodesic distance, optional swath averaging, and Nyquist lambda/4 aliasing checks for a MintPy workspace or CF-1.8 insarcube (.nc) asset.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mintpy_rel_dir": { "type": "string", "minLength": 1 },
                    "cf_grid_rel_path": { "type": "string", "minLength": 1 },
                    "start_lat": { "type": "number", "minimum": -90, "maximum": 90 },
                    "start_lon": { "type": "number", "minimum": -180, "maximum": 180 },
                    "end_lat": { "type": "number", "minimum": -90, "maximum": 90 },
                    "end_lon": { "type": "number", "minimum": -180, "maximum": 180 },
                    "n_samples": { "type": "integer", "minimum": 2, "maximum": 512, "default": 64 },
                    "swath_width_m": { "type": "number", "minimum": 0, "maximum": 5000, "default": 0 },
                    "epoch_date": { "type": "string", "pattern": "^[0-9]{8}$", "description": "Optional cumulative displacement snapshot date" }
                },
                "required": ["start_lat", "start_lon", "end_lat", "end_lon"],
                "oneOf": [
                    { "required": ["mintpy_rel_dir"], "not": { "required": ["cf_grid_rel_path"] } },
                    { "required": ["cf_grid_rel_path"], "not": { "required": ["mintpy_rel_dir"] } }
                ]
            }),
        },
        McpToolSpec {
            name: "eostage_insar_ts_workspace_summary",
            description: "Return compact scientific metadata, grid/CRS, sensor, temporal span, reference pixel, and velocity/coherence percentiles for a MintPy workspace or CF-1.8 insarcube (.nc) asset without dumping raster arrays.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mintpy_rel_dir": { "type": "string", "minLength": 1 },
                    "cf_grid_rel_path": { "type": "string", "minLength": 1 }
                },
                "oneOf": [
                    { "required": ["mintpy_rel_dir"], "not": { "required": ["cf_grid_rel_path"] } },
                    { "required": ["cf_grid_rel_path"], "not": { "required": ["mintpy_rel_dir"] } }
                ]
            }),
        },
        McpToolSpec {
            name: "eostage_insar_ts_audit_invariants",
            description: "Run deterministic physical-invariant checks (INV-SIGN-001 through INV-BOUNDS-007) against a MintPy workspace or CF-1.8 insarcube (.nc) asset, or a pair of ascending/descending sources.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mintpy_rel_dir": { "type": "string", "minLength": 1 },
                    "cf_grid_rel_path": { "type": "string", "minLength": 1 },
                    "compare_mintpy_rel_dir": { "type": "string", "minLength": 1 },
                    "compare_cf_grid_rel_path": { "type": "string", "minLength": 1 },
                    "max_adjacent_gradient_mm_per_px": { "type": "number", "minimum": 0 }
                },
                "allOf": [
                    {
                        "oneOf": [
                            { "required": ["mintpy_rel_dir"], "not": { "required": ["cf_grid_rel_path"] } },
                            { "required": ["cf_grid_rel_path"], "not": { "required": ["mintpy_rel_dir"] } }
                        ]
                    },
                    {
                        "not": { "required": ["compare_mintpy_rel_dir", "compare_cf_grid_rel_path"] }
                    }
                ]
            }),
        },
        McpToolSpec {
            name: "eostage_create_download_task",
            description: "Create a satellite data download task from a frozen search batch in EOStage. Enforces 20 GB safety rail and requires explicit user confirmation.",
            tier: McpToolTier::Confirm,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: true,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "batch_id": { "type": "string", "minLength": 1, "description": "Frozen search batch ID" },
                    "selected_item_ids": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "minItems": 1
                    },
                    "output_rel_dir": { "type": "string", "default": "downloads", "description": "Workspace-relative destination directory" },
                    "layout": { "type": "string", "enum": ["direct", "sentinel1_slc", "sentinel_orbit_aux_poeorb", "sar_dataset_processing"], "default": "direct" },
                    "concurrency": { "type": "integer", "minimum": 1, "maximum": 8, "default": 3 },
                    "estimated_bytes": { "type": "integer", "minimum": 0, "description": "Optional client hint; server computes authoritative size from frozen SearchBatch" }
                },
                "required": ["batch_id", "selected_item_ids"]
            }),
        },
    ]
}

/// Returns the 5 catalog-first progressive discovery meta-tool definitions
/// (`eostage.catalog.v1` capability profile) served alongside the 14 legacy tools.
pub fn catalog_meta_tool_specs() -> Vec<McpToolSpec> {
    vec![
        McpToolSpec {
            name: "eostage_catalog",
            description: "List compact paginated summaries of available EOStage MCP tools without full JSON schemas.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": { "type": "string", "description": "Optional substring filter over tool_id, title, and summary" },
                    "category": { "type": "string", "description": "Optional tool category filter" },
                    "group": { "type": "string", "description": "Optional tool group filter" },
                    "pack_id": { "type": "string", "description": "Optional skill pack identifier filter" },
                    "execution_mode": { "type": "string", "enum": ["sync_read", "async_job"] },
                    "cursor": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 }
                }
            }),
        },
        McpToolSpec {
            name: "eostage_schema",
            description: "Fetch the full parameter JSON Schema, execution mode, tier, and result-handle metadata for one tool_id.",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["tool_id"],
                "properties": {
                    "tool_id": { "type": "string", "minLength": 1 }
                }
            }),
        },
        McpToolSpec {
            name: "eostage_execute",
            description: "Validate parameters and invoke a catalog tool (honoring confirmation gates, 20 GB safety rail, and output confinement).",
            tier: McpToolTier::Confirm,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: true,
                idempotent_hint: false,
                open_world_hint: true,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["tool_id"],
                "properties": {
                    "tool_id": { "type": "string", "minLength": 1 },
                    "params": { "type": "object", "default": {} },
                    "idempotency_key": { "type": "string" }
                }
            }),
        },
        McpToolSpec {
            name: "eostage_job",
            description: "Inspect status, terminal result metadata, or cancel a session-owned async job.",
            tier: McpToolTier::Disclose,
            annotations: McpToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["job_id"],
                "properties": {
                    "job_id": { "type": "string", "pattern": "^job_[a-f0-9]{32}$" },
                    "action": { "type": "string", "enum": ["status", "result", "cancel"], "default": "status" }
                }
            }),
        },
        McpToolSpec {
            name: "eostage_read_result",
            description: "Read bounded redacted output strictly by session-scoped result_id handle (never accepts arbitrary filesystem paths).",
            tier: McpToolTier::Read,
            annotations: McpToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["result_id"],
                "properties": {
                    "result_id": { "type": "string", "pattern": "^res_[a-f0-9]{32}$" },
                    "offset_bytes": { "type": "integer", "minimum": 0, "default": 0 },
                    "max_bytes": { "type": "integer", "minimum": 1, "maximum": 131072 }
                }
            }),
        },
    ]
}

fn catalog_tier_and_permissions(spec: &McpToolSpec) -> (CatalogToolTier, Vec<String>) {
    match spec.tier {
        McpToolTier::Read => (CatalogToolTier::Read, vec!["data.read".to_owned()]),
        McpToolTier::Disclose => (
            CatalogToolTier::Disclose,
            vec!["data.read".to_owned(), "task.commit".to_owned()],
        ),
        McpToolTier::Confirm => {
            if spec.name == "eostage_code_runner_run" {
                (
                    CatalogToolTier::Confirm,
                    vec!["data.read".to_owned(), "script.run".to_owned()],
                )
            } else {
                (
                    CatalogToolTier::Confirm,
                    vec!["data.read".to_owned(), "task.commit".to_owned()],
                )
            }
        }
    }
}

fn build_metadata_catalog_dispatcher(session_jobs: Arc<SessionJobRegistry>) -> CatalogDispatcher {
    let mut dispatcher = CatalogDispatcher::new(1, session_jobs, None);
    for spec in builtin_mcp_tool_specs() {
        let (tier, required_permissions) = catalog_tier_and_permissions(&spec);
        let title = spec
            .name
            .strip_prefix("eostage_")
            .unwrap_or(spec.name)
            .split('_')
            .filter(|p| !p.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => {
                        let mut out = first.to_uppercase().to_string();
                        out.push_str(chars.as_str());
                        out
                    }
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let summary = if spec.description.chars().count() > 160 {
            let prefix: String = spec.description.chars().take(157).collect();
            format!("{prefix}...")
        } else {
            spec.description.to_owned()
        };
        let schema = CatalogToolSchema {
            ok: true,
            tool_id: spec.name.to_owned(),
            pack_id: Some("eostage.builtin.core".to_owned()),
            title,
            group: "eostage_builtin".to_owned(),
            version: MCP_SERVER_VERSION.to_owned(),
            execution_mode: ExecutionMode::SyncRead,
            tier,
            required_permissions,
            result_handle_params: Vec::new(),
            output_confinement: None,
            input_schema: spec.input_schema,
            output_schema: None,
            summary,
        };
        dispatcher.register_tool(
            schema,
            Duration::from_secs(MCP_TOOL_RUN_DEFAULT_TIMEOUT_SEC),
            Arc::new(|_ctx| {
                Box::pin(async {
                    Err(StructuredMcpError::new(
                        McpErrorCode::InternalExecutionError,
                        "metadata-only catalog dispatcher cannot execute tools",
                    ))
                })
            }),
        );
    }
    dispatcher
}

struct ConnSlotGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for ConnSlotGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Running loopback MCP HTTP/1.1 server bound to a single ACP session.
pub struct McpLoopbackServer {
    port: u16,
    session_id: String,
    shutdown: Arc<AtomicBool>,
    backend: Arc<dyn McpHostBackend>,
    session_jobs: Arc<SessionJobRegistry>,
    handle: Option<JoinHandle<()>>,
}

impl McpLoopbackServer {
    /// Starts a new loopback-only MCP server bound to `127.0.0.1:0`.
    pub fn start(
        session_id: String,
        bearer_token: String,
        backend: Arc<dyn McpHostBackend>,
    ) -> Result<Self, String> {
        let auth = Arc::new(
            BearerTokenAuth::new(bearer_token.clone())
                .map_err(|e| format!("invalid MCP session bearer token: {e}"))?,
        );
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("failed to bind loopback MCP server: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("failed to read bound MCP port: {e}"))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed to configure nonblocking MCP listener: {e}"))?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_bg = Arc::clone(&shutdown);
        let backend_for_shutdown = Arc::clone(&backend);
        let session_jobs = Arc::new(SessionJobRegistry::default());
        let session_jobs_bg = Arc::clone(&session_jobs);
        let session_jobs_for_shutdown = Arc::clone(&session_jobs);
        let session_id_bg = session_id.clone();
        let secret_for_redaction = Arc::new(bearer_token);
        let active_conns = Arc::new(AtomicUsize::new(0));

        let handle = thread::Builder::new()
            .name(format!("eostage-mcp-{port}"))
            .spawn(move || {
                while !shutdown_bg.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, peer)) => {
                            if !peer.ip().is_loopback() {
                                drop(stream);
                                continue;
                            }
                            let prev = active_conns.fetch_add(1, Ordering::AcqRel);
                            if prev >= MCP_MAX_CONCURRENT_CONNS {
                                active_conns.fetch_sub(1, Ordering::AcqRel);
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                                write_http_error(
                                    &mut stream,
                                    503,
                                    "Service Unavailable",
                                    "too many concurrent MCP connections",
                                );
                                continue;
                            }
                            let slot = ConnSlotGuard {
                                active: Arc::clone(&active_conns),
                            };
                            let auth_c = Arc::clone(&auth);
                            let backend_c = Arc::clone(&backend);
                            let jobs_c = Arc::clone(&session_jobs_bg);
                            let sid_c = session_id_bg.clone();
                            let secret_c = Arc::clone(&secret_for_redaction);
                            if thread::Builder::new()
                                .name(format!("eostage-mcp-conn-{port}"))
                                .spawn(move || {
                                    let _slot = slot;
                                    handle_http_connection(
                                        stream,
                                        port,
                                        &sid_c,
                                        &auth_c,
                                        &secret_c,
                                        backend_c.as_ref(),
                                        &jobs_c,
                                    );
                                })
                                .is_err()
                            {
                                // slot is dropped automatically if spawn fails
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(15));
                        }
                        Err(_) => {
                            if shutdown_bg.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(25));
                        }
                    }
                }
            })
            .map_err(|e| format!("failed to spawn MCP server thread: {e}"))?;

        Ok(Self {
            port,
            session_id,
            shutdown,
            backend: backend_for_shutdown,
            session_jobs: session_jobs_for_shutdown,
            handle: Some(handle),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Borrow the session-scoped job and result-handle registry owned by this server.
    pub fn session_jobs(&self) -> &Arc<SessionJobRegistry> {
        &self.session_jobs
    }

    /// Gracefully stops the accept loop, cancels session-owned compute runs,
    /// closes and tombstones all session result handles, and joins the listener thread.
    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Ok(sid) = SessionId::new(&self.session_id) {
            let _ = self.session_jobs.close_session(&sid);
        }
        self.backend.cancel_active_runs();
        // Poke the listener once in case of platform-specific wake latency.
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from(([127, 0, 0, 1], self.port)),
            Duration::from_millis(50),
        );
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for McpLoopbackServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum BoundedLineError {
    TooLarge,
    Io,
}

/// Reads a single LF-terminated line without ever buffering more than `max_bytes`.
fn read_bounded_http_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<(String, usize)>, BoundedLineError> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().map_err(|_| BoundedLineError::Io)?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            let len = buf.len();
            let s = String::from_utf8_lossy(&buf).into_owned();
            return Ok(Some((s, len)));
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if buf.len().saturating_add(take) > max_bytes {
                return Err(BoundedLineError::TooLarge);
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            let len = buf.len();
            let s = String::from_utf8_lossy(&buf).into_owned();
            return Ok(Some((s, len)));
        }
        if buf.len().saturating_add(available.len()) > max_bytes {
            return Err(BoundedLineError::TooLarge);
        }
        buf.extend_from_slice(available);
        let consumed = available.len();
        reader.consume(consumed);
    }
}

fn handle_http_connection(
    mut stream: TcpStream,
    expected_port: u16,
    session_id: &str,
    auth: &BearerTokenAuth,
    raw_token_for_redaction: &str,
    backend: &dyn McpHostBackend,
    session_jobs: &Arc<SessionJobRegistry>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut reader = match stream.try_clone() {
        Ok(clone) => BufReader::new(clone),
        Err(_) => return,
    };

    let (request_line, req_line_len) =
        match read_bounded_http_line(&mut reader, MCP_MAX_HEADER_BYTES) {
            Ok(Some(v)) => v,
            Ok(None) | Err(BoundedLineError::Io) => return,
            Err(BoundedLineError::TooLarge) => {
                write_http_error(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    "request line exceeds header limit",
                );
                return;
            }
        };

    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        write_http_error(
            &mut stream,
            400,
            "Bad Request",
            "malformed HTTP request line",
        );
        return;
    }
    let method = parts[0];
    let path = parts[1];
    if method != "POST" {
        write_http_error(
            &mut stream,
            405,
            "Method Not Allowed",
            "only POST /mcp is supported",
        );
        return;
    }
    if path != "/mcp" {
        write_http_error(&mut stream, 404, "Not Found", "unknown endpoint");
        return;
    }

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    let mut header_bytes = req_line_len;
    loop {
        let remaining = MCP_MAX_HEADER_BYTES.saturating_sub(header_bytes);
        let (line, n) = match read_bounded_http_line(&mut reader, remaining) {
            Ok(Some(v)) => v,
            Ok(None) => break,
            Err(BoundedLineError::TooLarge) => {
                write_http_error(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    "headers too large",
                );
                return;
            }
            Err(BoundedLineError::Io) => return,
        };
        header_bytes = header_bytes.saturating_add(n);
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            write_http_error(&mut stream, 400, "Bad Request", "malformed HTTP header");
            return;
        };
        let key = k.trim().to_ascii_lowercase();
        if key == "transfer-encoding" {
            write_http_error(
                &mut stream,
                400,
                "Bad Request",
                "Transfer-Encoding is not supported",
            );
            return;
        }
        if (key == "host" || key == "content-length") && headers.contains_key(&key) {
            write_http_error(
                &mut stream,
                400,
                "Bad Request",
                "duplicate Host or Content-Length header is forbidden",
            );
            return;
        }
        headers.insert(key, v.trim().to_string());
    }

    // 1. DNS rebinding protection: Host MUST literally be 127.0.0.1:<port>
    let expected_host = format!("127.0.0.1:{expected_port}");
    match headers.get("host").map(String::as_str) {
        Some(h) if h == expected_host => {}
        _ => {
            write_http_error(&mut stream, 403, "Forbidden", "invalid Host header");
            return;
        }
    }

    // 2. Cross-origin / browser fetch CSRF protection
    if headers.contains_key("origin") || headers.contains_key("sec-fetch-site") {
        write_http_error(
            &mut stream,
            403,
            "Forbidden",
            "cross-origin browser requests are forbidden",
        );
        return;
    }

    // 3. Content-Type enforcement
    let ct_ok = headers
        .get("content-type")
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("application/json"));
    if !ct_ok {
        write_http_error(
            &mut stream,
            415,
            "Unsupported Media Type",
            "Content-Type must be application/json",
        );
        return;
    }

    // 4. Constant-time Bearer authentication
    let auth_header = headers.get("authorization").map(String::as_str);
    if auth.verify_authorization_header(auth_header).is_err() {
        let resp = json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": Value::Null,
            "error": {
                "code": CONTROL_PLANE_UNAUTHORIZED,
                "message": "unauthorized MCP request"
            }
        });
        write_http_json(&mut stream, 401, "Unauthorized", &resp);
        return;
    }

    // 5. Bounded body read
    let content_length = match headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        Some(len) if len <= MCP_MAX_BODY_BYTES => len,
        Some(_) => {
            write_http_error(
                &mut stream,
                413,
                "Payload Too Large",
                "request body exceeds 1 MiB limit",
            );
            return;
        }
        None => {
            write_http_error(
                &mut stream,
                411,
                "Length Required",
                "Content-Length header is required",
            );
            return;
        }
    };

    let mut body = vec![0u8; content_length];
    if reader.read_exact(&mut body).is_err() {
        write_http_error(&mut stream, 400, "Bad Request", "truncated HTTP body");
        return;
    }

    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            let resp = json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": Value::Null,
                "error": {
                    "code": JSON_RPC_PARSE_ERROR,
                    "message": "malformed JSON-RPC request"
                }
            });
            write_http_json(&mut stream, 200, "OK", &resp);
            return;
        }
    };

    match dispatch_mcp_jsonrpc_with_registry(
        &req,
        session_id,
        raw_token_for_redaction,
        backend,
        session_jobs,
    ) {
        Some(resp) => write_http_json(&mut stream, 200, "OK", &resp),
        None => {
            let raw = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(raw.as_bytes());
            let _ = stream.flush();
        }
    }
}

fn write_http_json(stream: &mut TcpStream, status: u16, reason: &str, body: &Value) {
    let serialized = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json\r\n\
         Cache-Control: no-store\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {serialized}",
        serialized.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn write_http_error(stream: &mut TcpStream, status: u16, reason: &str, message: &str) {
    let body = json!({ "error": message });
    write_http_json(stream, status, reason, &body);
}

/// Pure JSON-RPC 2.0 MCP dispatcher (backward-compatible entrypoint).
pub fn dispatch_mcp_jsonrpc(
    req: &Value,
    session_id: &str,
    raw_token_for_redaction: &str,
    backend: &dyn McpHostBackend,
) -> Option<Value> {
    let ephemeral_jobs = Arc::new(SessionJobRegistry::default());
    dispatch_mcp_jsonrpc_with_registry(
        req,
        session_id,
        raw_token_for_redaction,
        backend,
        &ephemeral_jobs,
    )
}

/// Thin `insar_agent_mcp::McpClient` adapter delegating directly to the host
/// backend so `LegacyMcpCatalogAdapter` can drive catalog-first discovery,
/// schema inspection, confirmation-gated execution, and session handles with
/// zero duplicated protocol logic.
struct HostBackendMcpClient<'a> {
    session_id: &'a str,
    raw_token_for_redaction: &'a str,
    backend: &'a dyn McpHostBackend,
    last_error: StdMutex<Option<StructuredMcpError>>,
}

impl<'a> HostBackendMcpClient<'a> {
    fn new(
        session_id: &'a str,
        raw_token_for_redaction: &'a str,
        backend: &'a dyn McpHostBackend,
    ) -> Self {
        Self {
            session_id,
            raw_token_for_redaction,
            backend,
            last_error: StdMutex::new(None),
        }
    }

    fn take_last_error(&self) -> Option<StructuredMcpError> {
        self.last_error.lock().ok().and_then(|mut g| g.take())
    }

    fn record_error(&self, err: StructuredMcpError) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = Some(err);
        }
    }
}

impl<'a> McpClient for HostBackendMcpClient<'a> {
    fn list_tools<'b>(
        &'b self,
        _cancel: &'b CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RemoteTool>, ModelError>> + Send + 'b>> {
        Box::pin(async {
            Ok(builtin_mcp_tool_specs()
                .into_iter()
                .map(|spec| RemoteTool {
                    name: spec.name.to_owned(),
                    description: spec.description.to_owned(),
                    input_schema: spec.input_schema,
                })
                .collect())
        })
    }

    fn call_tool<'b>(
        &'b self,
        name: &'b str,
        arguments: &'b Value,
        _cancel: &'b CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ModelError>> + Send + 'b>> {
        let name = name.to_owned();
        let arguments = arguments.clone();
        Box::pin(async move {
            let Some(spec) = builtin_mcp_tool_specs()
                .into_iter()
                .find(|s| s.name == name)
            else {
                self.record_error(StructuredMcpError::unknown_tool(&name));
                return Err(ModelError::new(ErrorKind::Capability, None));
            };
            let Some(arg_map) = arguments.as_object() else {
                self.record_error(StructuredMcpError::invalid_param_type(
                    "params",
                    "JSON object",
                ));
                return Err(ModelError::new(ErrorKind::Parameter, None));
            };
            if let Some(output_name) = arg_map.get("output_name").and_then(Value::as_str) {
                if let Err(err) = validate_output_name(output_name, &[]) {
                    self.record_error(err);
                    return Err(ModelError::new(ErrorKind::Parameter, None));
                }
            }
            match execute_host_tool_checked(
                self.session_id,
                self.raw_token_for_redaction,
                self.backend,
                &spec,
                arg_map,
            ) {
                Ok(safe_payload) => Ok(safe_payload),
                Err(HostToolExecError::Structured(err)) => {
                    self.record_error(err);
                    Err(ModelError::new(ErrorKind::Parameter, None))
                }
                Err(HostToolExecError::Code(code, msg)) => {
                    let mcp_code = match code {
                        "USER_REJECTED" | "DOWNLOAD_SIZE_EXCEEDS_LIMIT" => {
                            McpErrorCode::PermissionDenied
                        }
                        "SCRIPT_PREFLIGHT_FAILED" | "DOWNLOAD_PREFLIGHT_FAILED" => {
                            McpErrorCode::InvalidParamRange
                        }
                        "INVALID_OUTPUT_REL_DIR" => McpErrorCode::OutputPathConfined,
                        _ => McpErrorCode::InternalExecutionError,
                    };
                    self.record_error(StructuredMcpError::new(mcp_code, msg));
                    Err(ModelError::new(ErrorKind::Capability, None))
                }
            }
        })
    }

    fn shutdown<'b>(&'b self) -> Pin<Box<dyn Future<Output = Result<(), ModelError>> + Send + 'b>> {
        Box::pin(async { Ok(()) })
    }
}

enum HostToolExecError {
    Structured(StructuredMcpError),
    Code(&'static str, String),
}

fn execute_host_tool_checked(
    session_id: &str,
    raw_token_for_redaction: &str,
    backend: &dyn McpHostBackend,
    spec: &McpToolSpec,
    arguments: &Map<String, Value>,
) -> Result<Value, HostToolExecError> {
    // Enforce strict JSON Schema validation before any preflight, confirmation, or side effect.
    insar_agent_mcp::validate_params_against_schema(
        &spec.input_schema,
        &Value::Object(arguments.clone()),
    )
    .map_err(HostToolExecError::Structured)?;

    let tool_name = spec.name;
    let mut exec_arguments = arguments.clone();
    // Strip internal server-pinned keys as defense-in-depth after schema validation.
    exec_arguments.remove("__pinned_version");
    exec_arguments.remove("__pinned_code_sha256");

    // Server-side secondary confirmation gate for Tier::Confirm tools.
    if spec.tier == McpToolTier::Confirm {
        let mut preview_args = exec_arguments.clone();
        let mut summary = confirm_summary_for_tool(tool_name, &exec_arguments);

        if tool_name == "eostage_code_runner_run" {
            let pinned = backend
                .pin_script_revision_for_run(&exec_arguments)
                .map_err(|msg| HostToolExecError::Code("SCRIPT_PREFLIGHT_FAILED", msg))?;
            if let Some((ver, code_sha256)) = pinned {
                exec_arguments.insert("__pinned_version".to_string(), json!(ver));
                exec_arguments.insert("__pinned_code_sha256".to_string(), json!(code_sha256));
                preview_args.insert("pinned_version".to_string(), json!(ver));
                preview_args.insert("pinned_code_sha256".to_string(), json!(code_sha256));
                let short_hash = &code_sha256[..code_sha256.len().min(12)];
                summary = format!("{summary} (pinned revision v{ver}, sha256 {short_hash})");
            }
        }

        let client_estimated_bytes = exec_arguments
            .get("estimated_bytes")
            .and_then(Value::as_u64);
        let effective_bytes = if tool_name == "eostage_create_download_task" {
            let output_rel_dir = opt_str_arg(&exec_arguments, "output_rel_dir")
                .map_err(|msg| HostToolExecError::Code("INVALID_OUTPUT_REL_DIR", msg))?
                .unwrap_or("downloads");
            validate_download_output_rel_dir(&backend.workspace_root(), output_rel_dir)
                .map_err(|msg| HostToolExecError::Code("INVALID_OUTPUT_REL_DIR", msg))?;
            let server_bytes = backend
                .estimate_download_bytes(&exec_arguments)
                .map_err(|msg| HostToolExecError::Code("DOWNLOAD_PREFLIGHT_FAILED", msg))?;
            let combined = match (server_bytes, client_estimated_bytes) {
                (Some(s), Some(c)) => Some(s.max(c)),
                (Some(s), None) => Some(s),
                (None, Some(c)) => Some(c),
                (None, None) => None,
            };
            if let Some(bytes) = combined {
                if bytes > MCP_DOWNLOAD_MAX_BYTES {
                    return Err(HostToolExecError::Code(
                        "DOWNLOAD_SIZE_EXCEEDS_LIMIT",
                        format!(
                            "Requested download size ({bytes} bytes) exceeds EOStage 20 GB safety rail ({MCP_DOWNLOAD_MAX_BYTES} bytes)."
                        ),
                    ));
                }
            }
            combined
        } else {
            client_estimated_bytes
        };

        let confirm_req = McpConfirmRequest {
            request_id: next_mcp_request_id(session_id),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            title: confirm_title_for_tool(tool_name),
            risk_level: "high".to_string(),
            summary,
            parameters_preview: redact_sensitive_value(
                &Value::Object(preview_args),
                Some(raw_token_for_redaction),
                Some(&backend.workspace_root()),
            ),
            estimated_bytes: effective_bytes,
        };
        match backend.request_confirmation(confirm_req) {
            McpConfirmOutcome::Approved => {}
            McpConfirmOutcome::Rejected { reason } => {
                return Err(HostToolExecError::Code("USER_REJECTED", reason));
            }
        }
    }

    let exec_result = match tool_name {
        "eostage_get_workspace_state" => backend.get_workspace_state(),
        "eostage_set_working_aoi" => backend.set_working_aoi(session_id, &exec_arguments),
        "eostage_list_satellite_sources" => backend.list_satellite_sources(),
        "eostage_search_satellite_scenes" => {
            backend.search_satellite_scenes(session_id, &exec_arguments)
        }
        "eostage_load_map_layer" => backend.load_map_layer(session_id, &exec_arguments),
        "eostage_code_runner_write" => backend.code_runner_write(session_id, &exec_arguments),
        "eostage_code_runner_run" => backend.code_runner_run(session_id, &exec_arguments),
        "eostage_insar_preset_plan" => backend.insar_preset_plan(&exec_arguments),
        "eostage_insar_qc_diagnose" => backend.insar_qc_diagnose(&exec_arguments),
        "eostage_insar_ts_query_point" => backend.insar_ts_query_point(&exec_arguments),
        "eostage_insar_ts_query_profile" => backend.insar_ts_query_profile(&exec_arguments),
        "eostage_insar_ts_workspace_summary" => backend.insar_ts_workspace_summary(&exec_arguments),
        "eostage_insar_ts_audit_invariants" => backend.insar_ts_audit_invariants(&exec_arguments),
        "eostage_create_download_task" => backend.create_download_task(&exec_arguments),
        _ => Err(format!("unimplemented EOStage MCP tool '{tool_name}'")),
    };

    let ws_root = backend.workspace_root();
    match exec_result {
        Ok(payload) => Ok(redact_sensitive_value(
            &payload,
            Some(raw_token_for_redaction),
            Some(&ws_root),
        )),
        Err(err_msg) => {
            let safe_err =
                redact_sensitive_string(&err_msg, Some(raw_token_for_redaction), Some(&ws_root));
            Err(HostToolExecError::Code("TOOL_EXECUTION_FAILED", safe_err))
        }
    }
}

fn dispatch_catalog_meta_tool(
    req_id: Value,
    meta_tool: &str,
    session_id: &str,
    raw_token_for_redaction: &str,
    backend: &dyn McpHostBackend,
    session_jobs: &Arc<SessionJobRegistry>,
    arguments: &Map<String, Value>,
) -> Value {
    let sid = match SessionId::new(session_id) {
        Ok(id) => id,
        Err(err) => return mcp_structured_error_result(req_id, &err),
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let structured = StructuredMcpError::new(
                McpErrorCode::InternalExecutionError,
                format!("failed to initialize catalog dispatch runtime: {err}"),
            );
            return mcp_structured_error_result(req_id, &structured);
        }
    };
    let args_val = Value::Object(arguments.clone());
    let cancel = CancellationToken::new();
    let outcome = match meta_tool {
        META_TOOL_CATALOG | META_TOOL_SCHEMA => {
            let dispatcher = build_metadata_catalog_dispatcher(Arc::clone(session_jobs));
            rt.block_on(dispatcher.dispatch_meta_tool(&sid, meta_tool, &args_val, &cancel))
        }
        _ => {
            let client = HostBackendMcpClient::new(session_id, raw_token_for_redaction, backend);
            let adapter = LegacyMcpCatalogAdapter::new(client)
                .with_group("eostage_builtin")
                .with_pack_id("eostage.builtin.core")
                .with_jobs(Arc::clone(session_jobs));
            let res = rt.block_on(adapter.dispatch_meta_tool(&sid, meta_tool, &args_val, &cancel));
            match res {
                Ok(v) => Ok(v),
                Err(err) => Err(adapter.inner().take_last_error().unwrap_or(err)),
            }
        }
    };
    match outcome {
        Ok(payload) => {
            let ws_root = backend.workspace_root();
            let safe_payload =
                redact_sensitive_value(&payload, Some(raw_token_for_redaction), Some(&ws_root));
            let text_summary =
                serde_json::to_string_pretty(&safe_payload).unwrap_or_else(|_| "{}".to_string());
            json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": req_id,
                "result": {
                    "content": [{ "type": "text", "text": text_summary }],
                    "structuredContent": safe_payload,
                    "isError": false
                }
            })
        }
        Err(effective_err) => mcp_structured_error_result(req_id, &effective_err),
    }
}

fn mcp_structured_error_result(id: Value, err: &StructuredMcpError) -> Value {
    let structured = serde_json::to_value(err).unwrap_or_else(|_| {
        json!({
            "ok": false,
            "code": "internal_execution_error",
            "recoverable": false,
            "message": err.message,
        })
    });
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": id,
        "result": {
            "content": [
                {
                    "type": "text",
                    "text": format!("[{}] {}", err.code, err.message)
                }
            ],
            "structuredContent": structured,
            "isError": true
        }
    })
}

/// Pure JSON-RPC 2.0 MCP dispatcher backed by an explicit [`SessionJobRegistry`].
pub fn dispatch_mcp_jsonrpc_with_registry(
    req: &Value,
    session_id: &str,
    raw_token_for_redaction: &str,
    backend: &dyn McpHostBackend,
    session_jobs: &Arc<SessionJobRegistry>,
) -> Option<Value> {
    let obj = match req.as_object() {
        Some(o) => o,
        None => {
            return Some(json_rpc_error(
                Value::Null,
                JSON_RPC_INVALID_REQUEST,
                "JSON-RPC request must be an object",
            ));
        }
    };

    let id = obj.get("id").cloned();
    if obj.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION) {
        return Some(json_rpc_error(
            id.unwrap_or(Value::Null),
            JSON_RPC_INVALID_REQUEST,
            "jsonrpc field must be '2.0'",
        ));
    }

    let method = match obj.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            return Some(json_rpc_error(
                id.unwrap_or(Value::Null),
                JSON_RPC_INVALID_REQUEST,
                "missing JSON-RPC method",
            ));
        }
    };

    // Notifications (no `id`) receive no JSON-RPC response.
    if method == "notifications/initialized" || method == "notifications/cancelled" {
        return None;
    }

    let req_id = id?;

    match method {
        "initialize" => Some(json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": req_id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "experimental": {
                        CAPABILITY_PROFILE_CATALOG_V1: {}
                    }
                },
                "serverInfo": {
                    "name": MCP_SERVER_NAME,
                    "version": MCP_SERVER_VERSION
                }
            }
        })),
        "ping" => Some(json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": req_id,
            "result": {}
        })),
        "tools/list" => {
            let tools: Vec<Value> = builtin_mcp_tool_specs()
                .into_iter()
                .chain(catalog_meta_tool_specs())
                .map(|spec| {
                    json!({
                        "name": spec.name,
                        "description": spec.description,
                        "inputSchema": spec.input_schema,
                        "annotations": {
                            "readOnlyHint": spec.annotations.read_only_hint,
                            "destructiveHint": spec.annotations.destructive_hint,
                            "idempotentHint": spec.annotations.idempotent_hint,
                            "openWorldHint": spec.annotations.open_world_hint,
                            "eostageTier": spec.tier
                        }
                    })
                })
                .collect();
            Some(json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": req_id,
                "result": { "tools": tools }
            }))
        }
        "tools/call" => {
            let params = match obj.get("params").and_then(Value::as_object) {
                Some(p) => p,
                None => {
                    return Some(json_rpc_error(
                        req_id,
                        JSON_RPC_INVALID_PARAMS,
                        "tools/call requires params object",
                    ));
                }
            };
            let tool_name = match params.get("name").and_then(Value::as_str) {
                Some(n) => n,
                None => {
                    return Some(json_rpc_error(
                        req_id,
                        JSON_RPC_INVALID_PARAMS,
                        "tools/call requires params.name",
                    ));
                }
            };
            let empty_map = Map::new();
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => &empty_map,
                Some(Value::Object(map)) => map,
                Some(_) => {
                    return Some(json_rpc_error(
                        req_id,
                        JSON_RPC_INVALID_PARAMS,
                        "tools/call params.arguments must be a JSON object",
                    ));
                }
            };

            if let Some(meta_tool) = normalize_meta_tool_name(tool_name) {
                return Some(dispatch_catalog_meta_tool(
                    req_id,
                    meta_tool,
                    session_id,
                    raw_token_for_redaction,
                    backend,
                    session_jobs,
                    arguments,
                ));
            }

            let specs = builtin_mcp_tool_specs();
            let Some(spec) = specs.into_iter().find(|s| s.name == tool_name) else {
                return Some(json_rpc_error(
                    req_id,
                    JSON_RPC_INVALID_PARAMS,
                    &format!("unknown EOStage MCP tool '{tool_name}'"),
                ));
            };

            match execute_host_tool_checked(
                session_id,
                raw_token_for_redaction,
                backend,
                &spec,
                arguments,
            ) {
                Ok(safe_payload) => {
                    let text_summary = serde_json::to_string_pretty(&safe_payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Some(json!({
                        "jsonrpc": JSON_RPC_VERSION,
                        "id": req_id,
                        "result": {
                            "content": [
                                {
                                    "type": "text",
                                    "text": text_summary
                                }
                            ],
                            "structuredContent": safe_payload,
                            "isError": false
                        }
                    }))
                }
                Err(HostToolExecError::Structured(err)) => {
                    Some(mcp_structured_error_result(req_id, &err))
                }
                Err(HostToolExecError::Code(code, msg)) => {
                    Some(mcp_tool_error_result(req_id, code, &msg))
                }
            }
        }
        other => Some(json_rpc_error(
            req_id,
            JSON_RPC_METHOD_NOT_FOUND,
            &format!("unsupported MCP method '{other}'"),
        )),
    }
}

fn json_rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn mcp_tool_error_result(id: Value, code: &str, message: &str) -> Value {
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": id,
        "result": {
            "content": [
                {
                    "type": "text",
                    "text": format!("[{code}] {message}")
                }
            ],
            "structuredContent": {
                "errorCode": code,
                "message": message
            },
            "isError": true
        }
    })
}

fn next_mcp_request_id(session_id: &str) -> String {
    let seq = MCP_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("mcp-confirm-{session_id}-{seq}")
}

fn confirm_title_for_tool(tool_name: &str) -> String {
    match tool_name {
        "eostage_code_runner_run" => "Run Python Script in EOStage Code Runner".to_string(),
        "eostage_create_download_task" => "Create Satellite Download Task".to_string(),
        other => format!("Confirm EOStage tool: {other}"),
    }
}

fn confirm_summary_for_tool(tool_name: &str, args: &Map<String, Value>) -> String {
    match tool_name {
        "eostage_code_runner_run" => {
            let sid = args
                .get("script_id")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            format!("Execute script '{sid}' inside EOStage workspace Zone-W.")
        }
        "eostage_create_download_task" => {
            let batch_id = args
                .get("batch_id")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            let count = args
                .get("selected_item_ids")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            format!("Create download task from batch '{batch_id}' ({count} scene(s)).")
        }
        other => format!("Invoke side-effecting tool '{other}'."),
    }
}

/// Computes authoritative full download bytes for a `SnapshotItem` using its
/// asset list sizes, `asset_access.expected_size_bytes`, or metadata size fields.
pub fn snapshot_item_full_bytes(item: &SnapshotItem) -> u64 {
    if let Some(assets) = item.payload.get("assets").and_then(Value::as_object) {
        let mut sum: u64 = 0;
        for asset in assets.values() {
            if let Some(sz) = asset
                .get("size_bytes")
                .or_else(|| asset.get("file:size"))
                .and_then(Value::as_u64)
            {
                sum = sum.saturating_add(sz);
            }
        }
        if sum > 0 {
            return sum;
        }
    }
    if let Some(sz) = item
        .asset_access
        .as_ref()
        .and_then(|a| a.expected_size_bytes)
        .filter(|sz| *sz > 0)
    {
        return sz;
    }
    item.metadata
        .get("size_bytes")
        .or_else(|| item.payload.get("size_bytes"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

/// Redacts secrets, tokens, private keys, and sensitive fields from JSON payloads
/// before returning to an external agent.
pub fn redact_sensitive_value(
    value: &Value,
    bearer_token: Option<&str>,
    workspace_root: Option<&Path>,
) -> Value {
    match value {
        Value::String(s) => Value::String(redact_sensitive_string(s, bearer_token, workspace_root)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| redact_sensitive_value(v, bearer_token, workspace_root))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if lower.contains("password")
                    || lower.contains("secret")
                    || lower.contains("token")
                    || lower.contains("api_key")
                    || lower.contains("apikey")
                    || lower.contains("authorization")
                    || lower.contains("cookie")
                    || lower.contains("credential")
                    || lower.contains("private_key")
                    || lower.contains("privatekey")
                    || lower.contains("access_key")
                    || lower.contains("accesskey")
                    || lower.contains("passphrase")
                {
                    out.insert(k.clone(), Value::String("[REDACTED]".to_string()));
                } else {
                    out.insert(
                        k.clone(),
                        redact_sensitive_value(v, bearer_token, workspace_root),
                    );
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn redact_pem_private_keys(input: &str) -> String {
    const BEGIN_PREFIX: &str = "-----BEGIN ";
    const PRIVATE_KEY_MARKER: &str = "PRIVATE KEY-----";
    const END_PREFIX: &str = "-----END ";

    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(begin_idx) = rest.find(BEGIN_PREFIX) {
        let after_begin = &rest[begin_idx..];
        let Some(header_end_rel) = after_begin.find('\n').or(Some(after_begin.len())) else {
            break;
        };
        let header_line = &after_begin[..header_end_rel];
        if !header_line.contains(PRIVATE_KEY_MARKER) {
            out.push_str(&rest[..begin_idx + BEGIN_PREFIX.len()]);
            rest = &rest[begin_idx + BEGIN_PREFIX.len()..];
            continue;
        }
        out.push_str(&rest[..begin_idx]);
        out.push_str("[REDACTED_PRIVATE_KEY]");
        let tail = &after_begin[header_end_rel..];
        if let Some(end_idx) = tail.find(END_PREFIX) {
            let after_end = &tail[end_idx..];
            if let Some(pk_end_rel) = after_end.find(PRIVATE_KEY_MARKER) {
                let consumed = end_idx + pk_end_rel + PRIVATE_KEY_MARKER.len();
                rest = &tail[consumed..];
                continue;
            }
        }
        // Unclosed private key block: scrub remainder safely.
        rest = "";
        break;
    }
    out.push_str(rest);
    out
}

pub fn redact_sensitive_string(
    input: &str,
    bearer_token: Option<&str>,
    workspace_root: Option<&Path>,
) -> String {
    let mut out = redact_code_runner_log(input, workspace_root);
    out = redact_pem_private_keys(&out);
    if let Some(tok) = bearer_token {
        if !tok.is_empty() && out.contains(tok) {
            out = out.replace(tok, "[REDACTED_TOKEN]");
        }
    }
    out
}

/// Validates a relative path stays strictly inside `workspace_root` (no `..`, root
/// prefixes, or symlink escapes at any path component).
pub fn resolve_workspace_relative_path(
    workspace_root: &Path,
    rel_path: &str,
) -> Result<PathBuf, String> {
    if rel_path.trim().is_empty() || rel_path.contains('\0') {
        return Err("path must be a non-empty relative path".to_string());
    }
    let p = Path::new(rel_path);
    if p.is_absolute() {
        return Err("absolute paths are not permitted; use a workspace-relative path".to_string());
    }
    for comp in p.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("path traversal outside workspace root is forbidden".to_string());
            }
        }
    }

    crate::insar_ts_commands::reject_symlink_ancestors(workspace_root).map_err(|e| e.message)?;
    let ws_canon = match std::fs::symlink_metadata(workspace_root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err("workspace root must not be a symlink".to_string());
            }
            let raw = std::fs::canonicalize(workspace_root)
                .map_err(|e| format!("failed to canonicalize workspace root: {e}"))?;
            Some(crate::acp_host::strip_windows_verbatim_prefix(&raw))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!("failed to inspect workspace root: {e}"));
        }
    };

    let mut cur = workspace_root.to_path_buf();
    let mut deepest_existing: Option<PathBuf> = None;
    for comp in p.components() {
        if let Component::Normal(seg) = comp {
            cur.push(seg);
            match std::fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(
                            "symlinks are forbidden inside workspace-relative paths".to_string()
                        );
                    }
                    deepest_existing = Some(cur.clone());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(format!(
                        "failed to inspect workspace-relative path component: {e}"
                    ));
                }
            }
        }
    }

    if let (Some(ws_c), Some(existing)) = (ws_canon, deepest_existing) {
        let existing_canon = std::fs::canonicalize(&existing)
            .map_err(|e| format!("failed to canonicalize path inside workspace: {e}"))?;
        let existing_clean = crate::acp_host::strip_windows_verbatim_prefix(&existing_canon);
        if !existing_clean.starts_with(&ws_c) {
            return Err("resolved path escapes workspace root".to_string());
        }
    }

    Ok(cur)
}

/// Pure read-only validation of `output_rel_dir` for `eostage_create_download_task`,
/// shared between pre-confirmation preflight and execution-time enforcement.
pub fn validate_download_output_rel_dir(
    workspace_root: &Path,
    rel_path: &str,
) -> Result<PathBuf, String> {
    if rel_path.trim().is_empty() || rel_path.contains('\0') {
        return Err("output_rel_dir must be a non-empty workspace-relative path".to_string());
    }
    if rel_path.starts_with('/')
        || rel_path.starts_with('\\')
        || rel_path.ends_with('/')
        || rel_path.ends_with('\\')
        || rel_path.contains("//")
        || rel_path.contains("\\\\")
    {
        return Err(
            "output_rel_dir must not contain empty path segments or leading/trailing separators"
                .to_string(),
        );
    }
    let resolved = resolve_workspace_relative_path(workspace_root, rel_path)?;
    match std::fs::symlink_metadata(&resolved) {
        Ok(meta) if !meta.is_dir() => {
            return Err(format!(
                "output_rel_dir '{rel_path}' already exists and is not a directory"
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "failed to inspect output_rel_dir '{rel_path}': {e}"
            ));
        }
    }
    Ok(resolved)
}

/// Validates a GeoJSON `Polygon` or `MultiPolygon` geometry with finite WGS84 rings.
pub fn validate_geojson_aoi_geometry(geom: &Map<String, Value>) -> Result<(), String> {
    let geom_type = geom
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "GeoJSON geometry must include a string 'type'".to_string())?;
    let coords = geom
        .get("coordinates")
        .and_then(Value::as_array)
        .ok_or_else(|| "GeoJSON geometry must include a 'coordinates' array".to_string())?;

    fn validate_ring(ring: &Value) -> Result<(), String> {
        let pts = ring
            .as_array()
            .ok_or_else(|| "GeoJSON linear ring must be an array of positions".to_string())?;
        if pts.len() < 4 {
            return Err("GeoJSON linear ring must contain at least 4 positions".to_string());
        }
        let mut parsed: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
        for pt in pts {
            let pair = pt
                .as_array()
                .ok_or_else(|| "GeoJSON position must be a [lon, lat] array".to_string())?;
            if pair.len() < 2 {
                return Err("GeoJSON position must contain at least [lon, lat]".to_string());
            }
            let lon = pair[0]
                .as_f64()
                .filter(|v| v.is_finite() && (-180.0..=180.0).contains(v))
                .ok_or_else(|| {
                    "GeoJSON longitude must be a finite number in [-180, 180]".to_string()
                })?;
            let lat = pair[1]
                .as_f64()
                .filter(|v| v.is_finite() && (-90.0..=90.0).contains(v))
                .ok_or_else(|| {
                    "GeoJSON latitude must be a finite number in [-90, 90]".to_string()
                })?;
            parsed.push((lon, lat));
        }
        if parsed.first() != parsed.last() {
            return Err(
                "GeoJSON linear ring must be closed (first position == last position)".to_string(),
            );
        }
        Ok(())
    }

    match geom_type {
        "Polygon" => {
            if coords.is_empty() {
                return Err("GeoJSON Polygon must contain at least one linear ring".to_string());
            }
            for ring in coords {
                validate_ring(ring)?;
            }
            Ok(())
        }
        "MultiPolygon" => {
            if coords.is_empty() {
                return Err("GeoJSON MultiPolygon must contain at least one polygon".to_string());
            }
            for poly in coords {
                let rings = poly.as_array().ok_or_else(|| {
                    "GeoJSON MultiPolygon element must be an array of rings".to_string()
                })?;
                if rings.is_empty() {
                    return Err(
                        "GeoJSON MultiPolygon polygon must contain at least one ring".to_string(),
                    );
                }
                for ring in rings {
                    validate_ring(ring)?;
                }
            }
            Ok(())
        }
        other => Err(format!(
            "unsupported GeoJSON geometry type '{other}'; expected 'Polygon' or 'MultiPolygon'"
        )),
    }
}

/// Validates that a map layer target path exists inside `workspace_root`, is not a
/// symlink, and is a readable regular file.
pub fn validate_map_layer_source(
    workspace_root: &Path,
    source_path: &str,
) -> Result<PathBuf, String> {
    let resolved = resolve_workspace_relative_path(workspace_root, source_path)?;
    let meta = std::fs::symlink_metadata(&resolved)
        .map_err(|_| format!("map layer file '{source_path}' does not exist in workspace"))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "map layer file '{source_path}' must not be a symlink"
        ));
    }
    if !meta.is_file() {
        return Err(format!(
            "map layer path '{source_path}' must be a regular file"
        ));
    }
    std::fs::File::open(&resolved)
        .map_err(|e| format!("map layer file '{source_path}' is not readable: {e}"))?;
    Ok(resolved)
}

/// Pure helper implementing `eostage_code_runner_write` directly against `CodeRunnerStore`,
/// aligning `script_rel_path` (`scripts/<script_id>.py`), `output_rel_dir`
/// (`outputs/code_runs/<script_id>`), and real `workspace_id` with `validate_script_artifact`.
fn opt_str_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("invalid type for '{key}': expected string")),
    }
}

fn opt_u64_arg(args: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) => Ok(Some(n)),
            None => Err(format!(
                "invalid type for '{key}': expected non-negative integer"
            )),
        },
    }
}

fn opt_f64_arg(args: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64().filter(|n| n.is_finite()) {
            Some(n) => Ok(Some(n)),
            None => Err(format!("invalid type for '{key}': expected finite number")),
        },
    }
}

fn opt_bool_arg(args: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("invalid type for '{key}': expected boolean")),
    }
}

fn opt_obj_arg<'a>(
    args: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Map<String, Value>>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(obj)) => Ok(Some(obj)),
        Some(_) => Err(format!("invalid type for '{key}': expected object")),
    }
}

pub fn write_code_runner_script_to_store(
    workspace_root: &Path,
    workspace_id: &str,
    session_id: &str,
    args: &Map<String, Value>,
) -> Result<(ExecutableScriptArtifact, ScriptRevisionSnapshot), String> {
    if workspace_id.trim().is_empty() {
        return Err("workspace_id must not be empty".to_string());
    }
    let script_id = args
        .get("script_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required 'script_id'".to_string())?
        .to_string();
    validate_script_id(&script_id)?;
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required 'title'".to_string())?
        .to_string();
    let code = args
        .get("code")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required 'code'".to_string())?;
    let script_rel_path = opt_str_arg(args, "script_rel_path")?
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("scripts/{script_id}.py"));
    let explicit_env = opt_str_arg(args, "env_name")?
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let env_name = match explicit_env {
        Some(name) if !crate::compute_local::is_sentinel_python_env_alias(name) => name.to_string(),
        _ => crate::compute_local::resolve_workspace_conda_env(workspace_root)
            .unwrap_or_else(|| "auto".to_string()),
    };
    let timeout_sec = opt_u64_arg(args, "timeout_sec")?
        .unwrap_or(MCP_TOOL_RUN_DEFAULT_TIMEOUT_SEC)
        .clamp(5, MCP_TOOL_RUN_MAX_TIMEOUT_SEC);

    let now = chrono::Utc::now().to_rfc3339();
    let artifact = ExecutableScriptArtifact {
        schema_version: 1,
        script_id: script_id.clone(),
        title,
        session_id: session_id.to_string(),
        origin_event_seq: None,
        target: ScriptComputeTarget::LocalPythonGeoCompute {
            env_name,
            network_policy: NetworkPolicy::Deny,
        },
        script_rel_path,
        current_version: 1,
        parameters: Vec::new(),
        zone_r_inputs: Vec::new(),
        zone_w_output: ScriptOutputZoneW {
            workspace_id: workspace_id.to_string(),
            output_rel_dir: format!("outputs/code_runs/{script_id}"),
            expected_layers: Vec::new(),
        },
        timeout_sec,
        created_at_utc: now.clone(),
        updated_at_utc: now,
        last_run_id: None,
        last_run_status: None,
    };

    validate_script_artifact(&artifact)?;
    let store = CodeRunnerStore::from_workspace_root(workspace_root);
    store.save_revision(artifact, code, ScriptRevisionSource::AgentGenerated, None)
}

/// Runs a subprocess while concurrently draining stdout and stderr on dedicated reader
/// threads BEFORE waiting, preventing pipe-buffer deadlocks on >64 KiB output.
pub fn run_command_with_concurrent_pipe_drain(
    cmd: &mut std::process::Command,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(i32, bool, Vec<u8>, Vec<u8>), String> {
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn subprocess: {e}"))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let spawn_drain = |pipe: Option<Box<dyn Read + Send>>, cap: usize| {
        thread::spawn(move || -> Vec<u8> {
            let mut captured = Vec::new();
            let Some(mut reader) = pipe else {
                return captured;
            };
            let mut chunk = [0u8; 8192];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let rem = cap.saturating_sub(captured.len());
                        if rem > 0 {
                            captured.extend_from_slice(&chunk[..n.min(rem)]);
                        }
                        // Always keep draining until EOF so the child never blocks on pipe write.
                    }
                }
            }
            captured
        })
    };

    let out_handle = spawn_drain(
        stdout_pipe.map(|p| Box::new(p) as Box<dyn Read + Send>),
        max_bytes,
    );
    let err_handle = spawn_drain(
        stderr_pipe.map(|p| Box::new(p) as Box<dyn Read + Send>),
        max_bytes,
    );

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed waiting on subprocess: {e}"));
            }
        }
    };

    let raw_stdout = out_handle.join().unwrap_or_default();
    let raw_stderr = err_handle.join().unwrap_or_default();
    Ok((exit_code, timed_out, raw_stdout, raw_stderr))
}

/// Pure helper implementing `eostage_insar_preset_plan` without Tauri dependencies.
pub fn execute_insar_preset_plan(args: &Map<String, Value>) -> Result<Value, String> {
    let band = opt_str_arg(args, "sensor_band")?
        .unwrap_or("C")
        .to_ascii_uppercase();
    if band != "C" && band != "L" {
        return Err(format!(
            "unsupported sensor_band '{band}'; expected 'C' or 'L'"
        ));
    }
    let scene_count = opt_u64_arg(args, "scene_count")?
        .unwrap_or(20)
        .clamp(2, 500);

    let Some(preset_id_raw) = opt_str_arg(args, "preset_id")? else {
        let presets: Vec<Value> = all_insar_study_area_presets()
            .into_iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "title": p.label_en,
                    "typical_regions": p.typical_regions,
                    "recommended_sensors": p.recommended_sensors,
                    "recommended_looks": p.hyp3.looks,
                    "coherence_threshold": p.mintpy.network_min_coherence
                })
            })
            .collect();
        return Ok(json!({
            "mode": "list",
            "count": presets.len(),
            "presets": presets
        }));
    };

    let preset_id = InsarStudyAreaPresetId::from_str_id(preset_id_raw)
        .ok_or_else(|| format!("unknown InSAR study-area preset '{preset_id_raw}'"))?;
    let preset = get_insar_study_area_preset(preset_id);

    let overrides_input = match opt_obj_arg(args, "overrides")? {
        Some(o) => PresetConfigWhitelistInput {
            deramp: opt_str_arg(o, "deramp")?.map(String::from),
            unwrap_error_ramp: opt_str_arg(o, "unwrap_error_ramp")?.map(String::from),
            unwrap_error_method: opt_str_arg(o, "unwrap_error_method")?.map(String::from),
            tropo_method: opt_str_arg(o, "tropo_method")?.map(String::from),
            step_func_date: opt_str_arg(o, "step_func_date")?.map(String::from),
            time_func_periodic: opt_str_arg(o, "time_func_periodic")?.map(String::from),
        },
        None => PresetConfigWhitelistInput {
            deramp: None,
            unwrap_error_ramp: None,
            unwrap_error_method: None,
            tropo_method: None,
            step_func_date: None,
            time_func_periodic: None,
        },
    };

    let whitelist_ok = validate_preset_config_whitelist(&overrides_input);

    // Band-specific wavelength & resource estimate (C-band 5.55 cm vs L-band 23.8 cm)
    let (wavelength_cm, per_scene_gb, base_ram_gb) = if band == "L" {
        (23.8_f64, 1.8_f64, 8.0_f64)
    } else {
        (5.55_f64, 1.1_f64, 6.0_f64)
    };
    let estimated_disk_gb = ((scene_count as f64) * per_scene_gb * 2.2 * 10.0).round() / 10.0;
    let estimated_ram_gb = (base_ram_gb + (scene_count as f64) * 0.08).min(64.0);

    Ok(json!({
        "mode": "plan",
        "preset": preset,
        "sensor_adaptation": {
            "band": band,
            "wavelength_cm": wavelength_cm,
            "scene_count": scene_count,
            "ionosphere_correction_recommended": band == "L",
            "estimated_disk_gb": estimated_disk_gb,
            "estimated_ram_gb": (estimated_ram_gb * 10.0).round() / 10.0
        },
        "whitelist_validation": {
            "passed": whitelist_ok.is_ok(),
            "error": whitelist_ok.err()
        }
    }))
}

#[derive(Debug, Clone, Copy)]
enum QcMetricValueKind {
    Number,
    NonNegativeInt,
    Bool,
    String,
    Array,
    Object,
    NumberOrObject,
    StringOrObject,
}

impl QcMetricValueKind {
    fn matches(self, val: &Value) -> bool {
        if val.is_null() {
            return true;
        }
        match self {
            Self::Number => {
                val.is_i64() || val.is_u64() || val.as_f64().is_some_and(f64::is_finite)
            }
            Self::NonNegativeInt => val.is_u64(),
            Self::Bool => val.is_boolean(),
            Self::String => val.is_string(),
            Self::Array => val.is_array(),
            Self::Object => val.is_object(),
            Self::NumberOrObject => {
                val.is_i64()
                    || val.is_u64()
                    || val.as_f64().is_some_and(f64::is_finite)
                    || val.is_object()
            }
            Self::StringOrObject => val.is_string() || val.is_object(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::NonNegativeInt => "non-negative integer",
            Self::Bool => "boolean",
            Self::String => "string",
            Self::Array => "array",
            Self::Object => "object",
            Self::NumberOrObject => "number or object",
            Self::StringOrObject => "string or object",
        }
    }
}

/// Sorted exhaustive allowlist of top-level diagnostic metric keys and expected JSON value types
/// consumed by `diagnose_insar_qc_metrics`.
const KNOWN_INSAR_QC_METRICS: &[(&str, QcMetricValueKind)] = &[
    ("avg_phase_bias_rad", QcMetricValueKind::Number),
    ("bad_pair_rankings", QcMetricValueKind::Array),
    ("band", QcMetricValueKind::String),
    ("base_mode", QcMetricValueKind::String),
    ("burst_start_delta_ms", QcMetricValueKind::Number),
    ("closed_loop_count", QcMetricValueKind::NonNegativeInt),
    ("coherence_threshold", QcMetricValueKind::Number),
    ("conn_comp_min_area", QcMetricValueKind::NonNegativeInt),
    ("connected_components", QcMetricValueKind::NonNegativeInt),
    ("converged", QcMetricValueKind::Bool),
    ("corrected_mode", QcMetricValueKind::String),
    ("current_step", QcMetricValueKind::String),
    ("dem_corr_corrected", QcMetricValueKind::Number),
    ("dem_corr_no", QcMetricValueKind::Number),
    ("dem_correlation", QcMetricValueKind::NumberOrObject),
    ("dem_coverage_ratio", QcMetricValueKind::Number),
    ("deramp", QcMetricValueKind::String),
    ("derampMethod", QcMetricValueKind::String),
    ("deramp_method", QcMetricValueKind::String),
    ("epochs", QcMetricValueKind::Array),
    ("error", QcMetricValueKind::StringOrObject),
    ("error_message", QcMetricValueKind::String),
    ("esd_applied", QcMetricValueKind::Bool),
    ("esd_azimuth_offset_px", QcMetricValueKind::Number),
    ("esd_coherence", QcMetricValueKind::Number),
    ("esd_qc", QcMetricValueKind::Object),
    ("esd_residual", QcMetricValueKind::Number),
    ("exceeds_threshold", QcMetricValueKind::Bool),
    ("geocode_resolution_deg", QcMetricValueKind::Number),
    ("gradient_cm_per_px", QcMetricValueKind::Number),
    ("k_nearest", QcMetricValueKind::NonNegativeInt),
    (
        "low_overlap_warning_pairs",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("max_burst_start_delta_ms", QcMetricValueKind::Number),
    (
        "max_deformation_gradient_cm_per_px",
        QcMetricValueKind::Number,
    ),
    ("max_perp_baseline_m", QcMetricValueKind::Number),
    ("max_phase_gradient_cm_per_px", QcMetricValueKind::Number),
    ("max_post_merge_rewrap_rmse_rad", QcMetricValueKind::Number),
    ("max_seam_residual_rad", QcMetricValueKind::Number),
    ("max_temporal_baseline_days", QcMetricValueKind::Number),
    ("max_triplet_closure_median_rad", QcMetricValueKind::Number),
    ("median_temporal_coherence", QcMetricValueKind::Number),
    ("metrics", QcMetricValueKind::Object),
    ("mode_quality_metrics", QcMetricValueKind::Object),
    ("mode_quality_reasons", QcMetricValueKind::Array),
    ("mode_quality_status", QcMetricValueKind::String),
    ("multilook_azimuth", QcMetricValueKind::NonNegativeInt),
    ("multilook_range", QcMetricValueKind::NonNegativeInt),
    ("nearest_neighbor_only", QcMetricValueKind::Bool),
    ("network_zero_redundancy", QcMetricValueKind::Bool),
    ("num_closed_loops", QcMetricValueKind::NonNegativeInt),
    ("num_components", QcMetricValueKind::NonNegativeInt),
    ("num_ifgs", QcMetricValueKind::NonNegativeInt),
    ("num_pairs", QcMetricValueKind::NonNegativeInt),
    ("pair_count", QcMetricValueKind::NonNegativeInt),
    ("phase_closure_bias_rad", QcMetricValueKind::Number),
    ("phase_closure_median_rad", QcMetricValueKind::Number),
    ("phase_closure_qc", QcMetricValueKind::Object),
    (
        "phase_closure_valid_pixels",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("pipeline_state", QcMetricValueKind::String),
    ("pixel_spacing_m", QcMetricValueKind::Number),
    ("post_merge_rewrapped_rmse_rad", QcMetricValueKind::Number),
    ("postingM", QcMetricValueKind::Number),
    ("posting_m", QcMetricValueKind::Number),
    ("preset_id", QcMetricValueKind::String),
    ("productType", QcMetricValueKind::String),
    ("product_type", QcMetricValueKind::String),
    ("radar_wavelength_m", QcMetricValueKind::Number),
    ("reasons", QcMetricValueKind::Array),
    ("residual_px", QcMetricValueKind::Number),
    ("resolution_m", QcMetricValueKind::Number),
    ("run_error_summary", QcMetricValueKind::String),
    ("run_id", QcMetricValueKind::String),
    ("s1_stack_preflight", QcMetricValueKind::Object),
    ("sensor", QcMetricValueKind::String),
    ("sensorBand", QcMetricValueKind::String),
    ("sensor_band", QcMetricValueKind::String),
    ("source_kind", QcMetricValueKind::String),
    ("source_product", QcMetricValueKind::String),
    ("stages", QcMetricValueKind::Array),
    ("state", QcMetricValueKind::String),
    ("status", QcMetricValueKind::String),
    ("studyAreaPresetId", QcMetricValueKind::String),
    ("study_area_preset_id", QcMetricValueKind::String),
    ("subswath_merge_qc", QcMetricValueKind::Object),
    ("temporal_coherence_all_ones", QcMetricValueKind::Bool),
    ("temporal_coherence_median", QcMetricValueKind::Number),
    ("triangle_closure_count", QcMetricValueKind::NonNegativeInt),
    ("triplets_evaluated", QcMetricValueKind::NonNegativeInt),
    ("tropoMethod", QcMetricValueKind::String),
    ("tropo_elev_corr", QcMetricValueKind::Number),
    ("tropo_elev_corr_after", QcMetricValueKind::Number),
    ("tropo_elev_corr_before", QcMetricValueKind::Number),
    ("tropo_method", QcMetricValueKind::String),
    ("unwrapConnCompMinArea", QcMetricValueKind::NonNegativeInt),
    (
        "unwrap_conn_comp_min_area",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("unwrap_method", QcMetricValueKind::String),
    ("unwrap_qc", QcMetricValueKind::Object),
    ("unwrapped_2pi_error_ratio", QcMetricValueKind::Number),
    ("warnings", QcMetricValueKind::Array),
    ("wavelength_m", QcMetricValueKind::Number),
    ("worst_triplets", QcMetricValueKind::Array),
];

/// Sorted allowlist of standard top-level envelope/metadata fields present in official EOStage
/// persisted QC JSON reports (`burst_ifg_qc.json`, `gslc_ifg_qc.json`, `nisar_sbas_qc.json`,
/// `sbas_stack_qc.json`, `phase_closure_qc.json`, `mode_quality.json`, and remote `qc_summary.json`).
const KNOWN_OFFICIAL_QC_REPORT_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("artifacts", QcMetricValueKind::Array),
    ("cancelled", QcMetricValueKind::Bool),
    ("closure_threshold_rad", QcMetricValueKind::Number),
    ("coherence_window", QcMetricValueKind::Array),
    ("comparison_scope", QcMetricValueKind::String),
    ("completed_pairs", QcMetricValueKind::NonNegativeInt),
    ("contract_version", QcMetricValueKind::NonNegativeInt),
    ("coreg_lut_max_residual_px", QcMetricValueKind::Number),
    ("dem_source", QcMetricValueKind::String),
    ("elapsed_ms_by_stage", QcMetricValueKind::Object),
    ("engine", QcMetricValueKind::String),
    ("epoch_count", QcMetricValueKind::NonNegativeInt),
    ("epsg", QcMetricValueKind::NonNegativeInt),
    ("esd_applied_pairs", QcMetricValueKind::NonNegativeInt),
    ("esd_eligible", QcMetricValueKind::Bool),
    ("esd_enabled", QcMetricValueKind::Bool),
    ("esd_median_coherence", QcMetricValueKind::Number),
    ("esd_median_offset_px", QcMetricValueKind::Number),
    ("esd_metadata_present", QcMetricValueKind::Bool),
    ("footprint_wgs84_bbox", QcMetricValueKind::Array),
    ("frequency", QcMetricValueKind::String),
    ("geocode_qc", QcMetricValueKind::Object),
    ("goldstein_enabled", QcMetricValueKind::Bool),
    ("goldstein_mean_alpha", QcMetricValueKind::Number),
    ("inputs", QcMetricValueKind::Object),
    ("master_burst_id", QcMetricValueKind::String),
    ("master_date", QcMetricValueKind::String),
    ("master_orbit_source", QcMetricValueKind::String),
    ("mean_azimuth_offset_px", QcMetricValueKind::Number),
    ("mean_coherence", QcMetricValueKind::Number),
    ("mean_range_offset_px", QcMetricValueKind::Number),
    ("median_coherence", QcMetricValueKind::Number),
    ("min_valid_pixels", QcMetricValueKind::NonNegativeInt),
    ("mintpy_load_processor", QcMetricValueKind::String),
    ("mintpy_pair_stem", QcMetricValueKind::String),
    ("mintpy_ready_dir", QcMetricValueKind::String),
    ("mode", QcMetricValueKind::String),
    ("multilook", QcMetricValueKind::Array),
    ("network", QcMetricValueKind::Object),
    ("origin_m", QcMetricValueKind::Array),
    ("output_dir", QcMetricValueKind::String),
    ("output_shape", QcMetricValueKind::Array),
    ("overlap_ratio", QcMetricValueKind::Number),
    ("p90_coherence", QcMetricValueKind::Number),
    ("pairs", QcMetricValueKind::Array),
    ("parallel_baseline_m", QcMetricValueKind::Number),
    ("pass_direction", QcMetricValueKind::String),
    ("peak_rss_mb", QcMetricValueKind::Number),
    ("perp_baseline_m", QcMetricValueKind::Number),
    ("pixel_scale_m", QcMetricValueKind::Array),
    ("platform", QcMetricValueKind::String),
    ("polarization", QcMetricValueKind::String),
    ("provenance", QcMetricValueKind::Object),
    ("pullback_manifest", QcMetricValueKind::String),
    ("qc_metrics", QcMetricValueKind::Object),
    ("qc_warnings", QcMetricValueKind::Array),
    ("reference_yx", QcMetricValueKind::Array),
    ("resumed_pairs", QcMetricValueKind::NonNegativeInt),
    ("schema_version", QcMetricValueKind::NonNegativeInt),
    (
        "seam_closure_loops_checked",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("seam_closure_residuals", QcMetricValueKind::NonNegativeInt),
    ("seam_max_phase_jump_rad", QcMetricValueKind::Number),
    ("secondary_burst_id", QcMetricValueKind::String),
    ("secondary_date", QcMetricValueKind::String),
    ("secondary_orbit_source", QcMetricValueKind::String),
    ("skip_code", QcMetricValueKind::String),
    ("skip_reason", QcMetricValueKind::String),
    ("skipped", QcMetricValueKind::Bool),
    ("slurm_job_id", QcMetricValueKind::String),
    ("spatial_stride", QcMetricValueKind::NonNegativeInt),
    ("streaming_mode", QcMetricValueKind::Bool),
    ("subswath", QcMetricValueKind::String),
    ("subswaths", QcMetricValueKind::Array),
    ("target_grid", QcMetricValueKind::Object),
    ("temporal_baseline_days", QcMetricValueKind::Number),
    ("thresholds", QcMetricValueKind::Object),
    ("tile_grid", QcMetricValueKind::Array),
    ("tile_overlap", QcMetricValueKind::NonNegativeInt),
    ("tile_size", QcMetricValueKind::NonNegativeInt),
    ("tiles_resumed", QcMetricValueKind::NonNegativeInt),
    ("total_bytes", QcMetricValueKind::NonNegativeInt),
    ("total_elapsed_ms", QcMetricValueKind::NonNegativeInt),
    ("triplets_found", QcMetricValueKind::NonNegativeInt),
    (
        "triplets_skipped_low_pixels",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("unwrap_dataset", QcMetricValueKind::String),
    (
        "unwrapped_2pi_anomaly_triplets",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("unwrapper_backend", QcMetricValueKind::String),
    ("valid_pixel_ratio", QcMetricValueKind::Number),
    ("verdict_id", QcMetricValueKind::String),
    ("verified_files", QcMetricValueKind::Array),
    ("wgs84_bbox", QcMetricValueKind::Array),
];

const KNOWN_ESD_QC_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("burst_count", QcMetricValueKind::NonNegativeInt),
    ("converged", QcMetricValueKind::Bool),
    ("esd_applied", QcMetricValueKind::Bool),
    ("esd_azimuth_offset_px", QcMetricValueKind::Number),
    ("esd_coherence", QcMetricValueKind::Number),
    ("esd_iterations", QcMetricValueKind::NonNegativeInt),
    ("esd_overlap_pixels", QcMetricValueKind::NonNegativeInt),
    ("esd_residual", QcMetricValueKind::Number),
    ("residual_px", QcMetricValueKind::Number),
    ("warnings", QcMetricValueKind::Array),
];

const KNOWN_UNWRAP_QC_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("connected_components", QcMetricValueKind::NonNegativeInt),
    ("los_max_mm", QcMetricValueKind::Number),
    ("los_mean_mm", QcMetricValueKind::Number),
    ("los_min_mm", QcMetricValueKind::Number),
    ("los_p98_abs_mm", QcMetricValueKind::Number),
    ("los_robust_clip_abs_mm", QcMetricValueKind::Number),
    ("main_component_ratio", QcMetricValueKind::Number),
    ("num_components", QcMetricValueKind::NonNegativeInt),
    ("re_wrapped_rmse_rad", QcMetricValueKind::Number),
    ("reference_latlon", QcMetricValueKind::Array),
    ("reference_pixel", QcMetricValueKind::Array),
    ("reference_wrapped_phase_rad", QcMetricValueKind::Number),
    ("residue_count", QcMetricValueKind::NonNegativeInt),
    ("residue_density", QcMetricValueKind::Number),
    ("unwrap_method", QcMetricValueKind::String),
    ("unwrapped_valid_ratio", QcMetricValueKind::Number),
    ("unwrapper", QcMetricValueKind::String),
];

const KNOWN_SUBSWATH_MERGE_QC_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("allow_subcycle_bias", QcMetricValueKind::Bool),
    ("anchor_subswath", QcMetricValueKind::String),
    ("blend_mode", QcMetricValueKind::String),
    ("esd_eligible", QcMetricValueKind::Bool),
    ("esd_enabled", QcMetricValueKind::Bool),
    ("esd_metadata_present", QcMetricValueKind::Bool),
    ("esd_qc", QcMetricValueKind::Object),
    ("merged_valid_pixel_ratio", QcMetricValueKind::Number),
    ("post_merge_rewrapped_rmse_rad", QcMetricValueKind::Number),
    ("seams", QcMetricValueKind::Array),
    ("subswaths", QcMetricValueKind::Array),
    ("total_burst_count", QcMetricValueKind::NonNegativeInt),
    ("warnings", QcMetricValueKind::Array),
];

const KNOWN_PHASE_CLOSURE_QC_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("avg_phase_bias_rad", QcMetricValueKind::Number),
    ("bad_pair_rankings", QcMetricValueKind::Array),
    ("closure_threshold_rad", QcMetricValueKind::Number),
    ("coherence_threshold", QcMetricValueKind::Number),
    ("exceeds_threshold", QcMetricValueKind::Bool),
    ("max_triplet_closure_median_rad", QcMetricValueKind::Number),
    ("min_valid_pixels", QcMetricValueKind::NonNegativeInt),
    ("phase_closure_bias_rad", QcMetricValueKind::Number),
    ("phase_closure_median_rad", QcMetricValueKind::Number),
    (
        "phase_closure_valid_pixels",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("reference_yx", QcMetricValueKind::Array),
    ("skip_code", QcMetricValueKind::String),
    ("skip_reason", QcMetricValueKind::String),
    ("skipped", QcMetricValueKind::Bool),
    ("spatial_stride", QcMetricValueKind::NonNegativeInt),
    ("triplets_evaluated", QcMetricValueKind::NonNegativeInt),
    ("triplets_found", QcMetricValueKind::NonNegativeInt),
    (
        "triplets_skipped_low_pixels",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("unwrap_dataset", QcMetricValueKind::String),
    (
        "unwrapped_2pi_anomaly_triplets",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("unwrapped_2pi_error_ratio", QcMetricValueKind::Number),
    ("worst_triplets", QcMetricValueKind::Array),
];

const KNOWN_S1_STACK_PREFLIGHT_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("burst_start_delta_ms", QcMetricValueKind::Number),
    ("burst_sync_assessments", QcMetricValueKind::Array),
    ("burst_sync_warnings", QcMetricValueKind::Array),
    ("eligible", QcMetricValueKind::Bool),
    (
        "estimated_download_bytes",
        QcMetricValueKind::NonNegativeInt,
    ),
    ("max_burst_start_delta_ms", QcMetricValueKind::Number),
    ("physics_guard_report", QcMetricValueKind::Object),
    ("selected_track", QcMetricValueKind::NonNegativeInt),
    ("track_rankings", QcMetricValueKind::Array),
    ("unique_dates_count", QcMetricValueKind::NonNegativeInt),
    ("warnings", QcMetricValueKind::Array),
];

const KNOWN_DEM_CORRELATION_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("absolute_change", QcMetricValueKind::Number),
    ("corrected", QcMetricValueKind::Number),
    ("magnitude_delta", QcMetricValueKind::Number),
    ("method", QcMetricValueKind::String),
    ("no", QcMetricValueKind::Number),
    ("pixel_count", QcMetricValueKind::NonNegativeInt),
    ("signed_delta", QcMetricValueKind::Number),
];

const KNOWN_MODE_QUALITY_METRICS_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("dem_corr_corrected", QcMetricValueKind::Number),
    ("dem_corr_no", QcMetricValueKind::Number),
    ("dem_correlation", QcMetricValueKind::NumberOrObject),
    ("high_signal_retention", QcMetricValueKind::Object),
    ("residual_std", QcMetricValueKind::Number),
    ("stable_rms", QcMetricValueKind::Object),
    ("temporal_coherence", QcMetricValueKind::Object),
    ("valid_pixel_ratio", QcMetricValueKind::Number),
    ("valid_pixels", QcMetricValueKind::Object),
    ("vel_rms_mm_yr", QcMetricValueKind::Number),
    ("velocity", QcMetricValueKind::Object),
];

/// Sorted allowlist of remote `qc_summary.json` -> `qc_metrics` fields produced by
/// `insar_engine_adapter.rs` and `remote_pullback_bridge.rs`.
const KNOWN_REMOTE_QC_METRICS_FIELDS: &[(&str, QcMetricValueKind)] = &[
    ("acquisition_geometry", QcMetricValueKind::Object),
    ("cor_count", QcMetricValueKind::NonNegativeInt),
    ("dem_export_mode", QcMetricValueKind::String),
    (
        "earthscope_iono_uncertainty_warning",
        QcMetricValueKind::Bool,
    ),
    ("engine", QcMetricValueKind::String),
    ("failure_reason", QcMetricValueKind::String),
    (
        "median_ionosphere_uncertainty_rad",
        QcMetricValueKind::Number,
    ),
    ("mintpy_velocity_present", QcMetricValueKind::Bool),
    ("nisar_frequency", QcMetricValueKind::String),
    ("nisar_gunw_h5_count", QcMetricValueKind::NonNegativeInt),
    ("nisar_gunw_layers_present", QcMetricValueKind::Object),
    ("nisar_h5py_available", QcMetricValueKind::Bool),
    ("paired_hyp3_count", QcMetricValueKind::NonNegativeInt),
    ("range_banding_detected", QcMetricValueKind::Bool),
    ("range_banding_score", QcMetricValueKind::Number),
    ("schema_version", QcMetricValueKind::NonNegativeInt),
    ("similarity_count", QcMetricValueKind::NonNegativeInt),
    ("similarity_files", QcMetricValueKind::Array),
    ("skipped_oversized_pngs", QcMetricValueKind::Array),
    ("unw_count", QcMetricValueKind::NonNegativeInt),
];

fn validate_worst_triplets_array(
    arr: &[Value],
    path_label: &str,
    source_label: &str,
) -> Result<(), String> {
    for (idx, elem) in arr.iter().enumerate() {
        let obj = elem.as_object().ok_or_else(|| {
            format!("invalid element in '{path_label}[{idx}]' from {source_label}: expected object")
        })?;
        if let Some(vp) = obj.get("valid_pixels") {
            if !vp.is_u64() {
                return Err(format!(
                    "invalid type for InSAR QC metric '{path_label}[{idx}].valid_pixels' in {source_label}: expected non-negative integer"
                ));
            }
        }
    }
    Ok(())
}

fn validate_qc_subobject(
    obj: &Map<String, Value>,
    allowlist: &[(&str, QcMetricValueKind)],
    path_label: &str,
    source_label: &str,
) -> Result<(), String> {
    let mut unknown_keys: Vec<&str> = Vec::new();
    for (key, field_val) in obj {
        match allowlist.binary_search_by_key(&key.as_str(), |(k, _)| *k) {
            Ok(idx) => {
                let expected_kind = allowlist[idx].1;
                if !expected_kind.matches(field_val) {
                    return Err(format!(
                        "invalid type for InSAR QC metric '{path_label}.{key}' in {source_label}: expected {}",
                        expected_kind.label()
                    ));
                }
                if path_label.ends_with("subswath_merge_qc") && key == "esd_qc" {
                    if let Some(esd_obj) = field_val.as_object() {
                        validate_qc_subobject(
                            esd_obj,
                            KNOWN_ESD_QC_FIELDS,
                            &format!("{path_label}.esd_qc"),
                            source_label,
                        )?;
                    }
                } else if path_label.ends_with("phase_closure_qc") && key == "worst_triplets" {
                    if let Some(arr) = field_val.as_array() {
                        validate_worst_triplets_array(
                            arr,
                            &format!("{path_label}.worst_triplets"),
                            source_label,
                        )?;
                    }
                }
            }
            Err(_) => unknown_keys.push(key.as_str()),
        }
    }
    if !unknown_keys.is_empty() {
        return Err(format!(
            "unknown InSAR QC key(s) in '{path_label}' from {source_label}: {}",
            unknown_keys.join(", ")
        ));
    }
    Ok(())
}

fn validate_known_diagnostic_field_children(
    key: &str,
    field_val: &Value,
    path_prefix: &str,
    source_label: &str,
) -> Result<(), String> {
    let full_path = if path_prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{path_prefix}.{key}")
    };
    if let Some(sub_obj) = field_val.as_object() {
        match key {
            "esd_qc" => {
                validate_qc_subobject(sub_obj, KNOWN_ESD_QC_FIELDS, &full_path, source_label)?
            }
            "unwrap_qc" => {
                validate_qc_subobject(sub_obj, KNOWN_UNWRAP_QC_FIELDS, &full_path, source_label)?
            }
            "subswath_merge_qc" => validate_qc_subobject(
                sub_obj,
                KNOWN_SUBSWATH_MERGE_QC_FIELDS,
                &full_path,
                source_label,
            )?,
            "phase_closure_qc" => validate_qc_subobject(
                sub_obj,
                KNOWN_PHASE_CLOSURE_QC_FIELDS,
                &full_path,
                source_label,
            )?,
            "s1_stack_preflight" => validate_qc_subobject(
                sub_obj,
                KNOWN_S1_STACK_PREFLIGHT_FIELDS,
                &full_path,
                source_label,
            )?,
            "dem_correlation" => validate_qc_subobject(
                sub_obj,
                KNOWN_DEM_CORRELATION_FIELDS,
                &full_path,
                source_label,
            )?,
            "metrics" | "mode_quality_metrics" => {
                validate_mode_quality_metrics_object(sub_obj, &full_path, source_label)?
            }
            _ => {}
        }
    } else if key == "worst_triplets" {
        if let Some(arr) = field_val.as_array() {
            validate_worst_triplets_array(arr, &full_path, source_label)?;
        }
    }
    Ok(())
}

fn validate_remote_qc_metrics_object(
    obj: &Map<String, Value>,
    source_label: &str,
) -> Result<(), String> {
    let mut unknown_keys: Vec<&str> = Vec::new();
    for (key, field_val) in obj {
        let expected_kind = KNOWN_REMOTE_QC_METRICS_FIELDS
            .binary_search_by_key(&key.as_str(), |(k, _)| *k)
            .ok()
            .map(|idx| KNOWN_REMOTE_QC_METRICS_FIELDS[idx].1)
            .or_else(|| {
                KNOWN_INSAR_QC_METRICS
                    .binary_search_by_key(&key.as_str(), |(k, _)| *k)
                    .ok()
                    .map(|idx| KNOWN_INSAR_QC_METRICS[idx].1)
            });
        match expected_kind {
            Some(kind) => {
                if !kind.matches(field_val) {
                    return Err(format!(
                        "invalid type for InSAR QC metric 'qc_metrics.{key}' in {source_label}: expected {}",
                        kind.label()
                    ));
                }
                validate_known_diagnostic_field_children(
                    key.as_str(),
                    field_val,
                    "qc_metrics",
                    source_label,
                )?;
            }
            None => unknown_keys.push(key.as_str()),
        }
    }
    if !unknown_keys.is_empty() {
        return Err(format!(
            "unknown InSAR QC key(s) in 'qc_metrics' from {source_label}: {}",
            unknown_keys.join(", ")
        ));
    }
    Ok(())
}

fn validate_mode_quality_metrics_object(
    obj: &Map<String, Value>,
    path_label: &str,
    source_label: &str,
) -> Result<(), String> {
    let mut unknown_keys: Vec<&str> = Vec::new();
    for (key, field_val) in obj {
        let expected_kind = KNOWN_MODE_QUALITY_METRICS_FIELDS
            .binary_search_by_key(&key.as_str(), |(k, _)| *k)
            .ok()
            .map(|idx| KNOWN_MODE_QUALITY_METRICS_FIELDS[idx].1)
            .or_else(|| {
                KNOWN_INSAR_QC_METRICS
                    .binary_search_by_key(&key.as_str(), |(k, _)| *k)
                    .ok()
                    .map(|idx| KNOWN_INSAR_QC_METRICS[idx].1)
            });
        match expected_kind {
            Some(kind) => {
                if !kind.matches(field_val) {
                    return Err(format!(
                        "invalid type for InSAR QC metric '{path_label}.{key}' in {source_label}: expected {}",
                        kind.label()
                    ));
                }
                if key == "dem_correlation" {
                    if let Some(dem_obj) = field_val.as_object() {
                        validate_qc_subobject(
                            dem_obj,
                            KNOWN_DEM_CORRELATION_FIELDS,
                            &format!("{path_label}.dem_correlation"),
                            source_label,
                        )?;
                    }
                }
            }
            None => unknown_keys.push(key.as_str()),
        }
    }
    if !unknown_keys.is_empty() {
        return Err(format!(
            "unknown InSAR QC key(s) in '{path_label}' from {source_label}: {}",
            unknown_keys.join(", ")
        ));
    }
    Ok(())
}

fn validate_insar_qc_metrics_value(
    val: &Value,
    source_label: &str,
    allow_official_report_fields: bool,
) -> Result<(), String> {
    let obj = val
        .as_object()
        .ok_or_else(|| format!("InSAR QC payload from {source_label} must be a JSON object"))?;
    let mut unknown_keys: Vec<&str> = Vec::new();
    for (key, field_val) in obj {
        let expected_kind = KNOWN_INSAR_QC_METRICS
            .binary_search_by_key(&key.as_str(), |(k, _)| *k)
            .ok()
            .map(|idx| KNOWN_INSAR_QC_METRICS[idx].1)
            .or_else(|| {
                if allow_official_report_fields {
                    KNOWN_OFFICIAL_QC_REPORT_FIELDS
                        .binary_search_by_key(&key.as_str(), |(k, _)| *k)
                        .ok()
                        .map(|idx| KNOWN_OFFICIAL_QC_REPORT_FIELDS[idx].1)
                } else {
                    None
                }
            });
        match expected_kind {
            Some(kind) => {
                if !kind.matches(field_val) {
                    return Err(format!(
                        "invalid type for InSAR QC metric '{key}' in {source_label}: expected {}",
                        kind.label()
                    ));
                }
                if key == "qc_metrics" {
                    if let Some(sub_obj) = field_val.as_object() {
                        validate_remote_qc_metrics_object(sub_obj, source_label)?;
                    }
                } else {
                    validate_known_diagnostic_field_children(
                        key.as_str(),
                        field_val,
                        "",
                        source_label,
                    )?;
                }
            }
            None => unknown_keys.push(key.as_str()),
        }
    }
    if !unknown_keys.is_empty() {
        return Err(format!(
            "unknown InSAR QC metric key(s) in {source_label}: {} (check field spelling against supported InSAR QC keys such as dem_coverage_ratio, median_temporal_coherence, unwrapped_2pi_error_ratio)",
            unknown_keys.join(", ")
        ));
    }
    Ok(())
}

/// Normalizes official persisted QC envelope reports (`mode_quality.json` and remote
/// `qc_summary.json`) into the flat keys expected by `diagnose_insar_qc_metrics`, mirroring
/// `insar_assistant_tools.rs` envelope folding.
fn normalize_persisted_qc_report_for_diagnosis(parsed: Value) -> Value {
    let Some(orig) = parsed.as_object() else {
        return parsed;
    };
    let mut folded = orig.clone();

    // 1. Fold `mode_quality.json` (`status` + `metrics`/`reasons`).
    let has_status = orig
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_mq_body = orig.get("metrics").is_some_and(Value::is_object)
        || orig.get("reasons").is_some_and(Value::is_array);
    if let (Some(status), true) = (has_status, has_mq_body) {
        folded
            .entry("mode_quality_status".to_owned())
            .or_insert_with(|| json!(status));
        if let Some(metrics_obj) = orig.get("metrics").and_then(Value::as_object) {
            let mut numeric_metrics = Map::new();
            for (k, v) in metrics_obj {
                if let Some(n) = v.as_f64() {
                    if n.is_finite() {
                        numeric_metrics.insert(k.clone(), json!(n));
                        folded.entry(k.clone()).or_insert_with(|| json!(n));
                    }
                } else if let Some(b) = v.as_bool() {
                    numeric_metrics.insert(k.clone(), json!(b));
                    folded.entry(k.clone()).or_insert_with(|| json!(b));
                }
            }
            if let Some(dem_corr) = metrics_obj.get("dem_correlation") {
                folded
                    .entry("dem_correlation".to_owned())
                    .or_insert_with(|| dem_corr.clone());
            }
            if !numeric_metrics.is_empty() {
                folded
                    .entry("mode_quality_metrics".to_owned())
                    .or_insert_with(|| Value::Object(numeric_metrics));
            } else {
                folded
                    .entry("mode_quality_metrics".to_owned())
                    .or_insert_with(|| Value::Object(metrics_obj.clone()));
            }
        }
        if let Some(reasons_arr) = orig.get("reasons").and_then(Value::as_array) {
            let mut compact_reasons = Vec::new();
            for reason in reasons_arr.iter().take(12) {
                let code = reason
                    .get("code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let severity = reason
                    .get("severity")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let message = reason
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if code.is_empty() && message.is_empty() {
                    continue;
                }
                compact_reasons.push(json!({
                    "code": code,
                    "severity": severity,
                    "message": message,
                }));
            }
            if !compact_reasons.is_empty() {
                folded
                    .entry("mode_quality_reasons".to_owned())
                    .or_insert_with(|| Value::Array(compact_reasons));
            }
        }
    }

    // 2. Fold remote `qc_summary.json` (`qc_metrics` + `qc_warnings`).
    if let Some(qc_metrics) = orig.get("qc_metrics").and_then(Value::as_object) {
        for (k, v) in qc_metrics {
            folded.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    if let Some(qc_warnings) = orig.get("qc_warnings").and_then(Value::as_array) {
        let warnings_entry = folded
            .entry("warnings".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = warnings_entry.as_array_mut() {
            for w in qc_warnings {
                if !arr.contains(w) {
                    arr.push(w.clone());
                }
            }
        }
    }

    Value::Object(folded)
}

/// Pure helper implementing `eostage_insar_qc_diagnose` without Tauri dependencies.
pub fn execute_insar_qc_diagnose(
    workspace_root: &Path,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let inline_metrics = opt_obj_arg(args, "metrics")?;
    let qc_file_rel_path = opt_str_arg(args, "qc_file_rel_path")?;
    let metrics_val: Value = if let Some(inline) = inline_metrics {
        let val = Value::Object(inline.clone());
        validate_insar_qc_metrics_value(&val, "'metrics'", false)?;
        val
    } else if let Some(rel) = qc_file_rel_path {
        let full = resolve_workspace_relative_path(workspace_root, rel)?;
        let raw = std::fs::read_to_string(&full)
            .map_err(|e| format!("failed to read QC file '{rel}': {e}"))?;
        let parsed: Value =
            serde_json::from_str(&raw).map_err(|e| format!("invalid QC JSON in '{rel}': {e}"))?;
        validate_insar_qc_metrics_value(&parsed, &format!("QC file '{rel}'"), true)?;
        normalize_persisted_qc_report_for_diagnosis(parsed)
    } else {
        return Err("provide either 'metrics' object or 'qc_file_rel_path'".to_string());
    };

    let diagnosis = diagnose_insar_qc_metrics(&metrics_val);
    let serialized = serde_json::to_value(&diagnosis)
        .map_err(|e| format!("failed to serialize QC diagnosis: {e}"))?;
    Ok(serialized)
}

/// Co-sourced helper implementing `eostage_insar_ts_query_point`.
pub fn execute_insar_ts_query_point<B: TimeSeriesBackend>(
    engine: &TimeSeriesQueryEngine<B>,
    workspace_root: &Path,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let req: QueryPointRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|e| format!("invalid insar_ts_query_point arguments: {e}"))?;
    let resp = engine
        .query_point(workspace_root, &req)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(&resp).map_err(|e| format!("failed to serialize point response: {e}"))
}

/// Co-sourced helper implementing `eostage_insar_ts_query_profile`.
pub fn execute_insar_ts_query_profile<B: TimeSeriesBackend>(
    engine: &TimeSeriesQueryEngine<B>,
    workspace_root: &Path,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let req: QueryProfileRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|e| format!("invalid insar_ts_query_profile arguments: {e}"))?;
    let resp = engine
        .query_profile(workspace_root, &req)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(&resp).map_err(|e| format!("failed to serialize profile response: {e}"))
}

/// Co-sourced helper implementing `eostage_insar_ts_workspace_summary`.
pub fn execute_insar_ts_workspace_summary<B: TimeSeriesBackend>(
    engine: &TimeSeriesQueryEngine<B>,
    workspace_root: &Path,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let req: WorkspaceSummaryRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|e| format!("invalid insar_ts_workspace_summary arguments: {e}"))?;
    let resp = engine
        .workspace_summary(workspace_root, &req)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(&resp).map_err(|e| format!("failed to serialize summary response: {e}"))
}

/// Co-sourced helper implementing `eostage_insar_ts_audit_invariants`.
pub fn execute_insar_ts_audit_invariants<B: TimeSeriesBackend>(
    engine: &TimeSeriesQueryEngine<B>,
    workspace_root: &Path,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let req: AuditInvariantsRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|e| format!("invalid insar_ts_audit_invariants arguments: {e}"))?;
    let resp = engine
        .audit_invariants(workspace_root, &req)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(&resp).map_err(|e| format!("failed to serialize audit response: {e}"))
}

struct ResolvedWorkspaceContext {
    workspace_id: String,
    mounts: Vec<MountBinding>,
    ro_roots: Vec<PathBuf>,
    aoi_bbox: Option<[f64; 4]>,
}

fn sha256_hex_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn ensure_local_geo_compute_target(artifact: &ExecutableScriptArtifact) -> Result<(), String> {
    match &artifact.target {
        ScriptComputeTarget::LocalPythonGeoCompute { .. } => Ok(()),
        ScriptComputeTarget::CloudGee { .. } => Err(
            "CODE_RUNNER_CLOUD_GEE_UNSUPPORTED_IN_MCP: script targets Cloud GEE (Google Earth Engine) and cannot be executed inside offline local geo_compute via eostage_code_runner_run; execute it from the desktop Code Runner panel with GEE authentication instead"
                .to_owned(),
        ),
        ScriptComputeTarget::CloudOpeneo { .. } => Err(
            "CODE_RUNNER_CLOUD_OPENEO_UNSUPPORTED_IN_MCP: script targets Cloud openEO and cannot be executed inside offline local geo_compute via eostage_code_runner_run; execute it from the desktop Code Runner panel instead"
                .to_owned(),
        ),
    }
}

fn pin_script_revision_from_store(
    workspace_root: &Path,
    args: &Map<String, Value>,
) -> Result<(u32, String), String> {
    let script_id = args
        .get("script_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required 'script_id'".to_string())?;
    validate_script_id(script_id)?;
    let store = CodeRunnerStore::from_workspace_root(workspace_root);
    let (artifact, snap, code, _history) = store.get_script(script_id, None)?;
    validate_script_artifact(&artifact)?;
    ensure_local_geo_compute_target(&artifact)?;
    Ok((snap.version, sha256_hex_bytes(code.as_bytes())))
}

struct ActiveRunCleanupGuard {
    app: tauri::AppHandle,
    run_id: String,
    session_runs: Arc<StdMutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl Drop for ActiveRunCleanupGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.session_runs.lock() {
            map.remove(&self.run_id);
        }
        if let Some(reg) = self.app.try_state::<ActiveCodeRunRegistry>() {
            reg.remove(&self.run_id);
        }
    }
}

/// Production Tauri-backed implementation of `McpHostBackend`.
pub struct TauriMcpHostBackend {
    app: tauri::AppHandle,
    workspace_root: PathBuf,
    confirm_handler: Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync>,
    session_working_aoi: StdMutex<Option<ApplicationWorkingAoi>>,
    session_recent_batches: StdMutex<Vec<Value>>,
    session_closed: Arc<AtomicBool>,
    active_run_cancels: Arc<StdMutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl TauriMcpHostBackend {
    pub fn new(
        app: tauri::AppHandle,
        workspace_root: PathBuf,
        confirm_handler: Arc<dyn Fn(McpConfirmRequest) -> McpConfirmOutcome + Send + Sync>,
    ) -> Self {
        Self {
            app,
            workspace_root,
            confirm_handler,
            session_working_aoi: StdMutex::new(None),
            session_recent_batches: StdMutex::new(Vec::new()),
            session_closed: Arc::new(AtomicBool::new(false)),
            active_run_cancels: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    fn app_service(&self) -> Result<tauri::State<'_, ApplicationServiceState>, String> {
        self.app
            .try_state::<ApplicationServiceState>()
            .ok_or_else(|| "ApplicationServiceState is not initialized".to_string())
    }

    fn match_registered_workspace_for_canon<'a>(
        workspaces: &'a [insar_agent::WorkspaceRecord],
        target_canon: &Path,
    ) -> Option<&'a insar_agent::WorkspaceRecord> {
        let clean_target = crate::acp_host::strip_windows_verbatim_prefix(target_canon);
        workspaces.iter().find(|ws| {
            let candidate = ws
                .root_dir
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    let sr = Path::new(&ws.scratch_root);
                    sr.parent().unwrap_or(sr).to_path_buf()
                });
            let cand_canon = crate::acp_host::strip_windows_verbatim_prefix(
                &std::fs::canonicalize(&candidate).unwrap_or(candidate),
            );
            cand_canon == clean_target
        })
    }

    fn derive_unregistered_workspace_id(canon_root: &Path) -> String {
        let clean = crate::acp_host::strip_windows_verbatim_prefix(canon_root);
        let leaf: String = clean
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| {
                s.chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .take(24)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "folder".to_string());
        let digest = sha256_hex_bytes(clean.to_string_lossy().as_bytes());
        format!("unreg-{leaf}-{}", &digest[..12])
    }

    fn resolve_workspace_context(&self) -> Result<ResolvedWorkspaceContext, String> {
        let target_canon = crate::acp_host::strip_windows_verbatim_prefix(
            &std::fs::canonicalize(&self.workspace_root)
                .unwrap_or_else(|_| self.workspace_root.clone()),
        );

        if let Some(host) = self.app.try_state::<AgentHostState>() {
            let store_res = host.application().with_store(|s| {
                let workspaces = s.list_workspaces(false).map_err(|e| e.to_string())?;
                let Some(ws) =
                    Self::match_registered_workspace_for_canon(&workspaces, &target_canon)
                else {
                    return Ok::<Option<ResolvedWorkspaceContext>, String>(None);
                };

                let raw_mounts = s
                    .list_workspace_mounts(&ws.workspace_id)
                    .map_err(|e| e.to_string())?;
                let sp = s
                    .get_workspace_spatial_context(&ws.workspace_id)
                    .map_err(|e| e.to_string())?;

                let mut mounts = Vec::new();
                let mut ro_roots = Vec::new();
                for m in raw_mounts
                    .into_iter()
                    .filter(|m| m.access_mode.as_str() == "read_only_mount")
                {
                    if let Ok(uri) = DataURI::parse(&m.uri) {
                        if let DataURI::File { ref path } = uri {
                            ro_roots.push(path.clone());
                        }
                        mounts.push(MountBinding {
                            alias: m.alias,
                            uri,
                            read_only: true,
                        });
                    }
                }
                let aoi_bbox = sp.and_then(|ctx| {
                    ctx.aoi_bbox_json
                        .as_deref()
                        .and_then(crate::agent::parse_workspace_aoi_bbox_json)
                });
                Ok(Some(ResolvedWorkspaceContext {
                    workspace_id: ws.workspace_id.clone(),
                    mounts,
                    ro_roots,
                    aoi_bbox,
                }))
            });

            if let Ok(Ok(Some(ctx))) = store_res {
                return Ok(ctx);
            }
        }

        // Unregistered folders remain strictly isolated: never inherit `workspace-default`
        // Zone-R mounts, AOI, or run-lock namespace.
        Ok(ResolvedWorkspaceContext {
            workspace_id: Self::derive_unregistered_workspace_id(&target_canon),
            mounts: Vec::new(),
            ro_roots: Vec::new(),
            aoi_bbox: None,
        })
    }
}

fn get_session_workspace_state_inner(
    svc: &ApplicationServiceState,
    workspace_root: &Path,
    session_working_aoi: &StdMutex<Option<ApplicationWorkingAoi>>,
    session_recent_batches: &StdMutex<Vec<Value>>,
) -> Result<Value, String> {
    let session_aoi = session_working_aoi
        .lock()
        .map_err(|_| "session_working_aoi mutex poisoned".to_string())?
        .clone();
    // Read-only fallback to the global Manual Workbench AOI snapshot when the
    // ACP session has not yet set its own private AOI; never writes back globally.
    let aoi = match session_aoi {
        Some(private_aoi) => Some(private_aoi),
        None => svc
            .working_aoi()
            .map_err(|e| format!("failed to load working AOI: {e}"))?,
    };
    let overview = svc
        .task_overview()
        .map_err(|e| format!("failed to load task overview: {e}"))?;
    let recent_batches = session_recent_batches
        .lock()
        .map_err(|_| "session_recent_batches mutex poisoned".to_string())?
        .clone();
    Ok(json!({
        "workspace_root": workspace_root.display().to_string(),
        "working_aoi": aoi,
        "task_overview": overview,
        "search_batch_count": recent_batches.len(),
        "recent_batches": recent_batches
    }))
}

fn set_session_working_aoi_inner<F>(
    session_working_aoi: &StdMutex<Option<ApplicationWorkingAoi>>,
    session_id: &str,
    args: &Map<String, Value>,
    emit_event: F,
) -> Result<Value, String>
where
    F: Fn(&str, Value),
{
    let bbox_vals = args
        .get("bbox")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing required 'bbox' array [west, south, east, north]".to_string())?;
    if bbox_vals.len() != 4 {
        return Err("bbox must contain exactly 4 numbers [west, south, east, north]".to_string());
    }
    let mut bbox = Vec::with_capacity(4);
    for item in bbox_vals {
        let n = item
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| "bbox entries must be finite numbers".to_string())?;
        bbox.push(n);
    }
    let (west, south, east, north) = (bbox[0], bbox[1], bbox[2], bbox[3]);
    if !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
        || !(-90.0..=90.0).contains(&south)
        || !(-90.0..=90.0).contains(&north)
        || west >= east
        || south >= north
    {
        return Err("bbox coordinates are out of range or inverted".to_string());
    }

    let geometry: Map<String, Value> = match opt_obj_arg(args, "geometry")? {
        Some(g) => {
            validate_geojson_aoi_geometry(g)?;
            g.clone()
        }
        None => {
            let poly = json!({
                "type": "Polygon",
                "coordinates": [[
                    [west, south],
                    [east, south],
                    [east, north],
                    [west, north],
                    [west, south]
                ]]
            });
            poly.as_object().cloned().unwrap_or_default()
        }
    };

    let display_name = opt_str_arg(args, "display_name")?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("ACP Working AOI")
        .to_string();
    let crs = opt_str_arg(args, "crs")?.unwrap_or("EPSG:4326").to_string();
    let source_kind = opt_str_arg(args, "source_kind")?
        .unwrap_or("agent_mcp")
        .to_string();

    // Strictly session-private: never mutate global Manual Map Workbench SQLite AOI.
    let saved = ApplicationWorkingAoi {
        state: ApplicationAoiState::Working,
        source_kind,
        geometry,
        bbox,
        crs,
        display_name,
    };
    {
        let mut guard = session_working_aoi
            .lock()
            .map_err(|_| "session_working_aoi mutex poisoned".to_string())?;
        *guard = Some(saved.clone());
    }

    let map_scope = format!("agent:{session_id}");
    emit_event(
        MCP_EVENT_AOI_CHANGED,
        json!({
            "source": "acp_mcp_bridge",
            "session_id": session_id,
            "map_scope": &map_scope,
            "working_aoi": &saved
        }),
    );

    let mut out = serde_json::to_value(&saved)
        .map_err(|e| format!("failed to serialize working AOI: {e}"))?;
    if let Some(obj) = out.as_object_mut() {
        obj.insert("session_id".to_string(), json!(session_id));
        obj.insert("map_scope".to_string(), json!(map_scope));
    }
    Ok(out)
}

fn search_satellite_scenes_isolated_inner<F>(
    svc: &ApplicationServiceState,
    session_working_aoi: &StdMutex<Option<ApplicationWorkingAoi>>,
    session_recent_batches: &StdMutex<Vec<Value>>,
    session_id: &str,
    args: &Map<String, Value>,
    emit_event: F,
) -> Result<Value, String>
where
    F: Fn(&str, Value),
{
    let logical_dataset = args
        .get("logical_dataset")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required 'logical_dataset'".to_string())?
        .to_string();
    let provider_id = args
        .get("provider_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required 'provider_id'".to_string())?
        .to_string();
    let native_collection_id = args
        .get("native_collection_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required 'native_collection_id'".to_string())?
        .to_string();
    let result_limit = opt_u64_arg(args, "result_limit")?
        .unwrap_or(25)
        .clamp(1, 200);
    let filters = opt_obj_arg(args, "filters")?.cloned().unwrap_or_default();

    // Prefer session-private AOI; fall back read-only to global AOI without writing back.
    let session_aoi = session_working_aoi
        .lock()
        .map_err(|_| "session_working_aoi mutex poisoned".to_string())?
        .clone();
    let working_aoi = session_aoi.or_else(|| svc.working_aoi().ok().flatten());
    let aoi_geojson = if let Some(g) = opt_obj_arg(args, "aoi_geojson")? {
        validate_geojson_aoi_geometry(g)?;
        Some(g.clone())
    } else {
        working_aoi.as_ref().map(|a| a.geometry.clone())
    };
    let aoi_name = opt_str_arg(args, "aoi_name")?
        .map(String::from)
        .or_else(|| working_aoi.as_ref().map(|a| a.display_name.clone()))
        .unwrap_or_else(|| "ACP Search AOI".to_string());

    let now_ms = unix_now_ms();
    let batch_id = format!("acp-batch-{now_ms}");
    let created_at = chrono::Utc::now().to_rfc3339();
    let req = ApplicationCatalogSearchAndFreezeRequest {
        request_id: format!("acp-search-{now_ms}"),
        search: CatalogSearchQuery {
            logical_dataset,
            provider_id,
            native_collection_id,
            aoi_geojson: aoi_geojson.clone(),
            cursor: None,
            result_limit: Some(result_limit),
            filters,
        },
        batch_id: batch_id.clone(),
        created_at: created_at.clone(),
        aoi_name: aoi_name.clone(),
        aoi_geojson,
        workbench_page_size: result_limit.min(50),
    };

    // Non-activating freeze (`activate_workbench = false`): persists the frozen
    // batch in SQLite for downstream `estimate_download_bytes` / `create_download_task`
    // while leaving Manual Map Workbench's active batch and `source_views` untouched.
    let _snapshot = svc
        .catalog_search_and_freeze_isolated(&req)
        .map_err(|e| format!("catalog search failed: {e}"))?;

    let batch_page = svc
        .batch_page(&StoreBatchPageRequest {
            batch_id: batch_id.clone(),
            revision: 0,
            page: 0,
            page_size: result_limit.min(50),
        })
        .ok();
    let total_items = batch_page.as_ref().map_or(0, |p| p.total_count);
    let map_scope = format!("agent:{session_id}");

    let batch_summary = json!({
        "batch_id": &batch_id,
        "aoi_name": &aoi_name,
        "total_items": total_items,
        "created_at": &created_at,
        "session_id": session_id,
        "map_scope": &map_scope
    });
    {
        let mut guard = session_recent_batches
            .lock()
            .map_err(|_| "session_recent_batches mutex poisoned".to_string())?;
        guard.insert(0, batch_summary);
        guard.truncate(MAX_SESSION_RECENT_BATCHES);
    }

    emit_event(
        MCP_EVENT_SEARCH_UPDATED,
        json!({
            "source": "acp_mcp_bridge",
            "session_id": session_id,
            "map_scope": &map_scope,
            "batch_id": &batch_id,
            "aoi_name": &aoi_name,
            "total_items": total_items
        }),
    );

    Ok(json!({
        "session_id": session_id,
        "map_scope": map_scope,
        "batch_id": batch_id,
        "total_items": total_items,
        "batch": batch_page
    }))
}

fn estimate_download_bytes_from_store_access<S: StoreAccess>(
    store_access: &S,
    args: &Map<String, Value>,
) -> Result<Option<u64>, String> {
    let batch_id = args
        .get("batch_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required 'batch_id'".to_string())?;
    let selected_ids: Vec<&str> = args
        .get("selected_item_ids")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing required 'selected_item_ids' array".to_string())?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if selected_ids.is_empty() {
        return Err("selected_item_ids must contain at least one scene ID".to_string());
    }

    let batch_opt = store_access
        .with_store(|s| s.load_search_batch(batch_id).map_err(|e| e.to_string()))
        .map_err(|e| format!("failed to access search batch store: {e}"))?
        .map_err(|e| format!("failed to load frozen search batch '{batch_id}': {e}"))?;
    let batch = batch_opt.ok_or_else(|| format!("frozen search batch '{batch_id}' not found"))?;

    let mut total_bytes: u64 = 0;
    for id in &selected_ids {
        let item = batch
            .candidates
            .iter()
            .find(|c| c.item_id == *id)
            .ok_or_else(|| format!("scene '{id}' not found in frozen search batch '{batch_id}'"))?;
        total_bytes = total_bytes.saturating_add(snapshot_item_full_bytes(item));
    }
    Ok(Some(total_bytes))
}

impl McpHostBackend for TauriMcpHostBackend {
    fn workspace_root(&self) -> PathBuf {
        self.workspace_root.clone()
    }

    fn get_workspace_state(&self) -> Result<Value, String> {
        let svc = self.app_service()?;
        get_session_workspace_state_inner(
            &svc,
            &self.workspace_root,
            &self.session_working_aoi,
            &self.session_recent_batches,
        )
    }

    fn set_working_aoi(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String> {
        set_session_working_aoi_inner(
            &self.session_working_aoi,
            session_id,
            args,
            |ev, payload| {
                crate::emit_host_event(&self.app, ev, payload);
            },
        )
    }

    fn list_satellite_sources(&self) -> Result<Value, String> {
        let svc = self.app_service()?;
        let sources = svc
            .list_sources()
            .map_err(|e| format!("failed to list satellite sources: {e}"))?;
        let capabilities = svc
            .provider_capabilities()
            .map_err(|e| format!("failed to query provider capabilities: {e}"))?;
        Ok(json!({
            "source_count": sources.len(),
            "sources": sources,
            "provider_capabilities": capabilities
        }))
    }

    fn search_satellite_scenes(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String> {
        let svc = self.app_service()?;
        search_satellite_scenes_isolated_inner(
            &svc,
            &self.session_working_aoi,
            &self.session_recent_batches,
            session_id,
            args,
            |ev, payload| {
                crate::emit_host_event(&self.app, ev, payload);
            },
        )
    }

    fn load_map_layer(&self, session_id: &str, args: &Map<String, Value>) -> Result<Value, String> {
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "missing required 'title'".to_string())?
            .to_string();
        let source_path_raw = args
            .get("source_path")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "missing required 'source_path'".to_string())?;
        let resolved = validate_map_layer_source(&self.workspace_root, source_path_raw)?;
        let layer_id = opt_str_arg(args, "layer_id")?
            .map(String::from)
            .unwrap_or_else(|| format!("acp-layer-{}", unix_now_ms()));
        let layer_kind = opt_str_arg(args, "layer_kind")?
            .unwrap_or("raster")
            .to_string();
        let opacity = opt_f64_arg(args, "opacity")?
            .unwrap_or(0.85)
            .clamp(0.0, 1.0);
        let fly_to = opt_bool_arg(args, "fly_to")?.unwrap_or(true);
        let bbox = args.get("bbox").cloned();
        let map_scope = format!("agent:{session_id}");

        let event_payload = json!({
            "source": "acp_mcp_bridge",
            "sessionId": session_id,
            "mapScope": map_scope,
            "layer": {
                "layerId": layer_id,
                "title": title,
                "sourcePath": resolved.display().to_string(),
                "sourceRelPath": source_path_raw,
                "layerKind": layer_kind,
                "opacity": opacity,
                "flyTo": fly_to,
                "bbox": bbox
            }
        });
        crate::emit_host_event(&self.app, MCP_EVENT_MAP_LAYER_LOAD, event_payload.clone());
        Ok(event_payload)
    }

    fn code_runner_write(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String> {
        let ws_ctx = self.resolve_workspace_context()?;
        let (saved_art, rev) = write_code_runner_script_to_store(
            &self.workspace_root,
            &ws_ctx.workspace_id,
            session_id,
            args,
        )?;

        crate::emit_host_event(
            &self.app,
            "code_runner:artifact_updated",
            json!({
                "source": "acp_mcp_bridge",
                "session_id": session_id,
                "workspace_id": saved_art.zone_w_output.workspace_id,
                "script_id": saved_art.script_id,
                "version": rev.version
            }),
        );

        Ok(json!({
            "script_id": saved_art.script_id,
            "workspace_id": saved_art.zone_w_output.workspace_id,
            "version": rev.version,
            "script_rel_path": saved_art.script_rel_path,
            "output_rel_dir": saved_art.zone_w_output.output_rel_dir,
            "diff_summary": rev.diff_summary
        }))
    }

    fn code_runner_run(
        &self,
        session_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, String> {
        let script_id = args
            .get("script_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required 'script_id'".to_string())?;
        validate_script_id(script_id)?;
        let timeout_sec = opt_u64_arg(args, "timeout_sec")?
            .unwrap_or(MCP_TOOL_RUN_DEFAULT_TIMEOUT_SEC)
            .clamp(5, MCP_TOOL_RUN_MAX_TIMEOUT_SEC);

        let ws_ctx = self.resolve_workspace_context()?;
        let app_data_dir = crate::application::resolve_host_app_data_dir(&self.app)?;

        let store = CodeRunnerStore::from_workspace_root(&self.workspace_root);
        let pinned_version = args
            .get("__pinned_version")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let pinned_sha256 = args.get("__pinned_code_sha256").and_then(Value::as_str);
        let (artifact, snap, code, _history) = store.get_script(script_id, pinned_version)?;
        validate_script_artifact(&artifact)?;
        ensure_local_geo_compute_target(&artifact)?;
        if let Some(expected_ver) = pinned_version {
            if snap.version != expected_ver {
                return Err(format!(
                    "script revision mismatch: approved v{expected_ver} but loaded v{}",
                    snap.version
                ));
            }
        }
        if let Some(expected_sha) = pinned_sha256 {
            let actual_sha = sha256_hex_bytes(code.as_bytes());
            if actual_sha != expected_sha {
                return Err(format!(
                    "script content hash changed after approval (expected {expected_sha}, got {actual_sha})"
                ));
            }
        }

        let run_id = format!("acp-run-{}", unix_now_ms());
        let cancel_flag = if let Some(reg) = self.app.try_state::<ActiveCodeRunRegistry>() {
            reg.try_register(&ws_ctx.workspace_id, script_id, &run_id)?
        } else {
            Arc::new(AtomicBool::new(false))
        };
        let _run_guard = ActiveRunCleanupGuard {
            app: self.app.clone(),
            run_id: run_id.clone(),
            session_runs: Arc::clone(&self.active_run_cancels),
        };
        {
            let mut runs = self
                .active_run_cancels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.session_closed.load(Ordering::Acquire) {
                cancel_flag.store(true, Ordering::Release);
                return Err("ACP session closed before script execution started".to_string());
            }
            runs.insert(run_id.clone(), Arc::clone(&cancel_flag));
        }

        let raw_env_name = match &artifact.target {
            ScriptComputeTarget::LocalPythonGeoCompute { env_name, .. }
                if !env_name.trim().is_empty() =>
            {
                Some(env_name.as_str())
            }
            _ => None,
        };
        let env_name = crate::compute_local::resolve_default_env_name(
            &app_data_dir,
            &self.workspace_root,
            raw_env_name,
        );

        let pol =
            WorkspacePathPolicy::from_workspace_root(self.workspace_root.clone(), ws_ctx.ro_roots);
        let inp = GeoComputeInput {
            workspace_id: ws_ctx.workspace_id.clone(),
            script_rel_path: artifact.script_rel_path.clone(),
            script_content: Some(code),
            env_name,
            input_mounts: artifact
                .zone_r_inputs
                .iter()
                .map(|m| m.mount_name.clone())
                .collect(),
            timeout_sec,
            auto_inspect: true,
            ..Default::default()
        };
        let meta = CodeRunnerLineageMeta {
            script_id: artifact.script_id.clone(),
            script_version: snap.version,
            compute_target: ScriptComputeTarget::LocalPythonGeoCompute {
                env_name: inp.env_name.clone().unwrap_or_default(),
                network_policy: NetworkPolicy::Deny,
            },
            source_kind: artifact.target.source_kind().into(),
            approval_id: None,
            parameter_overrides_sha256: None,
        };

        let out = execute_geo_compute_request_with_stream(
            &app_data_dir,
            &pol,
            &ws_ctx.mounts,
            &inp,
            (!session_id.trim().is_empty()).then_some(session_id),
            &cancel_flag,
            ws_ctx.aoi_bbox,
            None,
            None,
            Some(meta),
            Some(run_id.as_str()),
        )?;

        let _ = store.record_run_result(
            script_id,
            snap.version,
            &out.run_id,
            out.status,
            out.duration_ms,
        );

        let stdout_clean = redact_code_runner_log(&out.logs.stdout, Some(&self.workspace_root));
        let stderr_clean = redact_code_runner_log(&out.logs.stderr, Some(&self.workspace_root));

        Ok(json!({
            "run_id": out.run_id,
            "script_id": script_id,
            "version": snap.version,
            "exit_code": out.exit_code,
            "timed_out": out.status == GeoComputeStatus::TimedOut,
            "duration_ms": out.duration_ms,
            "lineage_entry_id": out.lineage_entry_id,
            "artifacts": out.artifacts,
            "stdout": stdout_clean,
            "stderr": stderr_clean
        }))
    }

    fn insar_preset_plan(&self, args: &Map<String, Value>) -> Result<Value, String> {
        execute_insar_preset_plan(args)
    }

    fn insar_qc_diagnose(&self, args: &Map<String, Value>) -> Result<Value, String> {
        execute_insar_qc_diagnose(&self.workspace_root, args)
    }

    fn insar_ts_query_point(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let svc = self.app_service()?;
        let data_dir = crate::application::resolve_app_data_dir(&svc);
        let engine = default_insar_ts_engine(data_dir);
        execute_insar_ts_query_point(&engine, &self.workspace_root, args)
    }

    fn insar_ts_query_profile(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let svc = self.app_service()?;
        let data_dir = crate::application::resolve_app_data_dir(&svc);
        let engine = default_insar_ts_engine(data_dir);
        execute_insar_ts_query_profile(&engine, &self.workspace_root, args)
    }

    fn insar_ts_workspace_summary(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let svc = self.app_service()?;
        let data_dir = crate::application::resolve_app_data_dir(&svc);
        let engine = default_insar_ts_engine(data_dir);
        execute_insar_ts_workspace_summary(&engine, &self.workspace_root, args)
    }

    fn insar_ts_audit_invariants(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let svc = self.app_service()?;
        let data_dir = crate::application::resolve_app_data_dir(&svc);
        let engine = default_insar_ts_engine(data_dir);
        execute_insar_ts_audit_invariants(&engine, &self.workspace_root, args)
    }

    fn estimate_download_bytes(&self, args: &Map<String, Value>) -> Result<Option<u64>, String> {
        let host = self.app.try_state::<AgentHostState>().ok_or_else(|| {
            "application store unavailable for server-side download size verification".to_string()
        })?;
        estimate_download_bytes_from_store_access(host.application(), args)
    }

    fn create_download_task(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let batch_id = args
            .get("batch_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required 'batch_id'".to_string())?
            .to_string();
        let selected_item_ids: Vec<String> = args
            .get("selected_item_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| "missing required 'selected_item_ids' array".to_string())?
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect();
        if selected_item_ids.is_empty() {
            return Err("selected_item_ids must contain at least one scene ID".to_string());
        }
        let output_rel_dir = opt_str_arg(args, "output_rel_dir")?.unwrap_or("downloads");
        let output_root = validate_download_output_rel_dir(&self.workspace_root, output_rel_dir)?;
        let layout = match opt_str_arg(args, "layout")?.unwrap_or("direct") {
            "direct" => DownloadLayout::Direct,
            "sentinel1_slc" => DownloadLayout::Sentinel1Slc,
            "sentinel_orbit_aux_poeorb" => DownloadLayout::SentinelOrbitAuxPoeorb,
            "sar_dataset_processing" => DownloadLayout::SarDatasetProcessing,
            other => return Err(format!("unsupported download layout '{other}'")),
        };
        let concurrency = opt_u64_arg(args, "concurrency")?.unwrap_or(3).clamp(1, 8);

        let task_id = format!("acp-dl-{}", unix_now_ms());
        let req = StoreCreateTaskRequest {
            task_id: task_id.clone(),
            batch_id,
            selected_item_ids: selected_item_ids.clone(),
            checked_item_ids: selected_item_ids,
            page_index: 0,
            page_size: 50,
            output_root,
            layout,
            concurrency,
            created_at: chrono::Utc::now().to_rfc3339(),
        };

        let svc = self.app_service()?;
        let snapshot = svc
            .create_download_task(&req)
            .map_err(|e| format!("failed to create download task: {e}"))?;

        Ok(json!({
            "task_id": task_id,
            "task_count": snapshot.core.tasks.len()
        }))
    }

    fn request_confirmation(&self, req: McpConfirmRequest) -> McpConfirmOutcome {
        (self.confirm_handler)(req)
    }

    fn pin_script_revision_for_run(
        &self,
        args: &Map<String, Value>,
    ) -> Result<Option<(u32, String)>, String> {
        pin_script_revision_from_store(&self.workspace_root, args).map(Some)
    }

    fn cancel_active_runs(&self) {
        let mut runs = self
            .active_run_cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.session_closed.store(true, Ordering::Release);
        for flag in runs.values() {
            flag.store(true, Ordering::Release);
        }
        runs.clear();
    }
}

fn unix_now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MockBackend {
        workspace_root: PathBuf,
        approve_confirm: bool,
        server_download_bytes: Option<u64>,
        confirm_calls: Mutex<Vec<McpConfirmRequest>>,
        run_calls: AtomicU64,
    }

    impl MockBackend {
        fn new(approve_confirm: bool) -> Self {
            Self {
                workspace_root: std::env::temp_dir().join("eostage-mcp-mock-ws"),
                approve_confirm,
                server_download_bytes: None,
                confirm_calls: Mutex::new(Vec::new()),
                run_calls: AtomicU64::new(0),
            }
        }
    }

    impl McpHostBackend for MockBackend {
        fn workspace_root(&self) -> PathBuf {
            self.workspace_root.clone()
        }
        fn get_workspace_state(&self) -> Result<Value, String> {
            Ok(json!({
                "working_aoi": { "display_name": "Test AOI", "bbox": [10.0, 20.0, 11.0, 21.0] },
                "api_key": "mock_value_for_redaction_test"
            }))
        }
        fn set_working_aoi(
            &self,
            session_id: &str,
            args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "updated": true, "session_id": session_id, "bbox": args.get("bbox") }))
        }
        fn list_satellite_sources(&self) -> Result<Value, String> {
            Ok(json!({ "sources": ["sentinel1_slc", "nisar_gslc"] }))
        }
        fn search_satellite_scenes(
            &self,
            _session_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "batch_id": "mock-batch-1", "total_items": 3 }))
        }
        fn load_map_layer(
            &self,
            session_id: &str,
            args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "loaded": true, "session_id": session_id, "title": args.get("title") }))
        }
        fn code_runner_write(
            &self,
            _session_id: &str,
            args: &Map<String, Value>,
        ) -> Result<Value, String> {
            Ok(json!({ "script_id": args.get("script_id"), "version": 1 }))
        }
        fn code_runner_run(
            &self,
            _session_id: &str,
            args: &Map<String, Value>,
        ) -> Result<Value, String> {
            self.run_calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "script_id": args.get("script_id"), "exit_code": 0 }))
        }
        fn insar_preset_plan(&self, args: &Map<String, Value>) -> Result<Value, String> {
            execute_insar_preset_plan(args)
        }
        fn insar_qc_diagnose(&self, args: &Map<String, Value>) -> Result<Value, String> {
            execute_insar_qc_diagnose(&self.workspace_root, args)
        }
        fn estimate_download_bytes(
            &self,
            _args: &Map<String, Value>,
        ) -> Result<Option<u64>, String> {
            Ok(self.server_download_bytes)
        }
        fn create_download_task(&self, args: &Map<String, Value>) -> Result<Value, String> {
            self.run_calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "task_id": "mock-dl-1", "batch_id": args.get("batch_id") }))
        }
        fn request_confirmation(&self, req: McpConfirmRequest) -> McpConfirmOutcome {
            self.confirm_calls.lock().unwrap().push(req);
            if self.approve_confirm {
                McpConfirmOutcome::Approved
            } else {
                McpConfirmOutcome::Rejected {
                    reason: "User declined in EOStage".to_string(),
                }
            }
        }
    }

    fn send_raw_http(port: u16, raw_request: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(raw_request.as_bytes()).unwrap();
        stream.flush().unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let status = response
            .lines()
            .next()
            .unwrap_or("")
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        let body = response
            .split_once("\r\n\r\n")
            .map(|(_, b)| b.to_string())
            .unwrap_or_default();
        (status, body)
    }

    #[test]
    fn builtin_specs_expose_exactly_fourteen_tools_with_expected_tiers() {
        let specs = builtin_mcp_tool_specs();
        assert_eq!(specs.len(), 14);
        let confirm_tools: Vec<&str> = specs
            .iter()
            .filter(|s| s.tier == McpToolTier::Confirm)
            .map(|s| s.name)
            .collect();
        assert_eq!(
            confirm_tools,
            vec!["eostage_code_runner_run", "eostage_create_download_task"]
        );
        for name in [
            "eostage_insar_ts_query_point",
            "eostage_insar_ts_query_profile",
            "eostage_insar_ts_workspace_summary",
            "eostage_insar_ts_audit_invariants",
        ] {
            let spec = specs.iter().find(|s| s.name == name).expect(name);
            assert_eq!(spec.tier, McpToolTier::Read);
        }
    }

    #[test]
    fn loopback_server_enforces_host_origin_bearer_and_confirm_gate() {
        let token = "ab".repeat(32);
        let backend = Arc::new(MockBackend::new(false));
        let mut server =
            McpLoopbackServer::start("sess-sec-1".to_string(), token.clone(), backend.clone())
                .unwrap();
        let port = server.port();

        let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

        // 1. DNS rebinding Host rejected (403)
        let (st, _) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: evil.example.com:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(st, 403);

        // 2. Origin header rejected (403)
        let (st, _) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(st, 403);

        // 3. Wrong Bearer token rejected (401)
        let (st, _) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                "00".repeat(32),
                body.len()
            ),
        );
        assert_eq!(st, 401);

        // 4. Valid tools/list succeeds (200) and returns 14 legacy + 5 catalog-first meta-tools
        let (st, resp_body) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(st, 200);
        let parsed: Value = serde_json::from_str(&resp_body).unwrap();
        let tools = parsed["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 19);
        for meta in [
            "eostage_catalog",
            "eostage_schema",
            "eostage_execute",
            "eostage_job",
            "eostage_read_result",
        ] {
            assert!(
                tools.iter().any(|t| t["name"] == meta),
                "missing catalog-first meta-tool {meta}"
            );
        }

        // 5. Read tool redacts sensitive fields
        let call_read = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"eostage_get_workspace_state","arguments":{}}}"#;
        let (st, resp_body) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{call_read}",
                call_read.len()
            ),
        );
        assert_eq!(st, 200);
        assert!(!resp_body.contains("mock_value_for_redaction_test"));
        assert!(resp_body.contains("[REDACTED]"));

        // 6. Confirm tool rejected by user returns isError=true + USER_REJECTED and never executes
        let call_run = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"eostage_code_runner_run","arguments":{"script_id":"demo_script"}}}"#;
        let (st, resp_body) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{call_run}",
                call_run.len()
            ),
        );
        assert_eq!(st, 200);
        let parsed: Value = serde_json::from_str(&resp_body).unwrap();
        assert_eq!(parsed["result"]["isError"], json!(true));
        assert_eq!(
            parsed["result"]["structuredContent"]["errorCode"],
            json!("USER_REJECTED")
        );
        assert_eq!(backend.run_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.confirm_calls.lock().unwrap().len(), 1);

        // 7. Download > 20 GB blocked before even asking confirmation
        let call_dl = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "eostage_create_download_task",
                "arguments": {
                    "batch_id": "b1",
                    "selected_item_ids": ["s1"],
                    "estimated_bytes": MCP_DOWNLOAD_MAX_BYTES + 1
                }
            }
        })
        .to_string();
        let (st, resp_body) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{call_dl}",
                call_dl.len()
            ),
        );
        assert_eq!(st, 200);
        let parsed: Value = serde_json::from_str(&resp_body).unwrap();
        assert_eq!(parsed["result"]["isError"], json!(true));
        assert_eq!(
            parsed["result"]["structuredContent"]["errorCode"],
            json!("DOWNLOAD_SIZE_EXCEEDS_LIMIT")
        );

        server.shutdown();
    }

    #[test]
    fn loopback_server_rejects_oversized_header_duplicate_headers_and_transfer_encoding() {
        let token = "cd".repeat(32);
        let backend = Arc::new(MockBackend::new(false));
        let mut server =
            McpLoopbackServer::start("sess-http-1".to_string(), token.clone(), backend).unwrap();
        let port = server.port();
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

        // Oversized single header line (> 32 KiB) rejected with 431 before Bearer auth
        let huge_val = "x".repeat(MCP_MAX_HEADER_BYTES + 256);
        let (st, _) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Huge: {huge_val}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(st, 431);

        // Duplicate Host rejected with 400
        let (st, _) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(st, 400);

        // Duplicate Content-Length rejected with 400
        let (st, _) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len(),
                body.len()
            ),
        );
        assert_eq!(st, 400);

        // Transfer-Encoding rejected with 400
        let (st, _) = send_raw_http(
            port,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(st, 400);

        server.shutdown();
    }

    #[test]
    fn code_runner_write_saves_to_real_store_with_bound_workspace_id_and_valid_paths() {
        let tmp = std::env::temp_dir().join(format!("eostage-mcp-cr-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("scripts")).unwrap();

        let args_val = json!({
            "script_id": "ndvi_check",
            "title": "NDVI Check",
            "code": "print('hello eostage')\n"
        });
        let args = args_val.as_object().unwrap();
        let (saved_art, rev) =
            write_code_runner_script_to_store(&tmp, "ws-real-42", "acp-sess-9", args)
                .expect("write_code_runner_script_to_store must succeed with real CodeRunnerStore");

        assert_eq!(saved_art.script_id, "ndvi_check");
        assert_eq!(saved_art.script_rel_path, "scripts/ndvi_check.py");
        assert_eq!(
            saved_art.zone_w_output.output_rel_dir,
            "outputs/code_runs/ndvi_check"
        );
        assert_eq!(saved_art.zone_w_output.workspace_id, "ws-real-42");
        assert_ne!(saved_art.zone_w_output.workspace_id, "acp-workspace");
        assert_eq!(rev.version, 1);

        let store = CodeRunnerStore::from_workspace_root(&tmp);
        let (loaded, _snap, loaded_code, _hist) = store.get_script("ndvi_check", None).unwrap();
        assert_eq!(loaded.zone_w_output.workspace_id, "ws-real-42");
        assert_eq!(loaded_code, "print('hello eostage')\n");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn concurrent_pipe_drain_handles_over_128kib_stdout_and_stderr_without_deadlock() {
        let python_bin = if cfg!(windows) { "python" } else { "python3" };
        if std::process::Command::new(python_bin)
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let mut cmd = std::process::Command::new(python_bin);
        cmd.args([
            "-c",
            "import sys; sys.stdout.write('A' * 75000); sys.stdout.flush(); sys.stderr.write('B' * 75000); sys.stderr.flush()",
        ]);
        let (exit_code, timed_out, out, err) = run_command_with_concurrent_pipe_drain(
            &mut cmd,
            Duration::from_secs(10),
            MCP_STDOUT_MAX_BYTES,
        )
        .expect("subprocess with >128 KiB combined output must not deadlock");
        assert_eq!(exit_code, 0);
        assert!(!timed_out);
        assert_eq!(out.len(), MCP_STDOUT_MAX_BYTES);
        assert_eq!(err.len(), MCP_STDOUT_MAX_BYTES);
    }

    #[test]
    fn download_cap_enforces_server_side_bytes_when_client_omits_or_zeros_estimate() {
        let mut backend = MockBackend::new(true);
        backend.server_download_bytes = Some(MCP_DOWNLOAD_MAX_BYTES + 4096);
        let backend = Arc::new(backend);

        // Client omits estimated_bytes
        let req_omitted = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "eostage_create_download_task",
                "arguments": {
                    "batch_id": "b-large",
                    "selected_item_ids": ["scene-1"]
                }
            }
        });
        let resp = dispatch_mcp_jsonrpc(&req_omitted, "sess-dl", "tok", backend.as_ref()).unwrap();
        assert_eq!(resp["result"]["isError"], json!(true));
        assert_eq!(
            resp["result"]["structuredContent"]["errorCode"],
            json!("DOWNLOAD_SIZE_EXCEEDS_LIMIT")
        );
        assert_eq!(backend.confirm_calls.lock().unwrap().len(), 0);

        // Client spoofs estimated_bytes = 0
        let req_zero = json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "eostage_create_download_task",
                "arguments": {
                    "batch_id": "b-large",
                    "selected_item_ids": ["scene-1"],
                    "estimated_bytes": 0
                }
            }
        });
        let resp = dispatch_mcp_jsonrpc(&req_zero, "sess-dl", "tok", backend.as_ref()).unwrap();
        assert_eq!(resp["result"]["isError"], json!(true));
        assert_eq!(
            resp["result"]["structuredContent"]["errorCode"],
            json!("DOWNLOAD_SIZE_EXCEEDS_LIMIT")
        );
        assert_eq!(backend.confirm_calls.lock().unwrap().len(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_workspace_relative_path_blocks_unix_symlink_escape() {
        let tmp = std::env::temp_dir().join(format!("eostage-mcp-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        let outside = tmp.join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.json"), r#"{"mean_coherence": 0.9}"#).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("escape_dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.json"), ws.join("escape_file.json"))
            .unwrap();

        assert!(resolve_workspace_relative_path(&ws, "escape_dir/secret.json").is_err());
        assert!(resolve_workspace_relative_path(&ws, "escape_file.json").is_err());
        assert!(validate_map_layer_source(&ws, "escape_file.json").is_err());
        assert!(validate_map_layer_source(&ws, "missing_layer.tif").is_err());

        std::fs::write(ws.join("valid_layer.tif"), b"fake-tif").unwrap();
        assert!(validate_map_layer_source(&ws, "valid_layer.tif").is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn validate_geojson_aoi_geometry_rejects_malformed_and_accepts_closed_polygon() {
        let valid = json!({
            "type": "Polygon",
            "coordinates": [[
                [10.0, 20.0],
                [11.0, 20.0],
                [11.0, 21.0],
                [10.0, 21.0],
                [10.0, 20.0]
            ]]
        });
        assert!(validate_geojson_aoi_geometry(valid.as_object().unwrap()).is_ok());

        let unclosed = json!({
            "type": "Polygon",
            "coordinates": [[
                [10.0, 20.0],
                [11.0, 20.0],
                [11.0, 21.0],
                [10.0, 21.0]
            ]]
        });
        assert!(validate_geojson_aoi_geometry(unclosed.as_object().unwrap()).is_err());

        let bad_type = json!({ "type": "Point", "coordinates": [10.0, 20.0] });
        assert!(validate_geojson_aoi_geometry(bad_type.as_object().unwrap()).is_err());
    }

    #[test]
    fn redacts_private_key_fields_and_multiline_pem_blocks() {
        let pem_block = format!(
            "{}{}{}{}",
            "-----BEGIN ",
            "RSA PRIVATE KEY-----\n",
            "MOCK_BASE64_BODY_LINE_1\nMOCK_BASE64_BODY_LINE_2\n",
            "-----END RSA PRIVATE KEY-----"
        );
        let payload = json!({
            "private_key": "mock_priv_key_val",
            "access_key": "mock_access_key_val",
            "passphrase": "mock_passphrase_val",
            "note": format!("leak: {pem_block} trailing")
        });
        let redacted = redact_sensitive_value(&payload, None, None);
        assert_eq!(redacted["private_key"], json!("[REDACTED]"));
        assert_eq!(redacted["access_key"], json!("[REDACTED]"));
        assert_eq!(redacted["passphrase"], json!("[REDACTED]"));
        let note = redacted["note"].as_str().unwrap();
        assert!(!note.contains("MOCK_BASE64_BODY_LINE_1"));
        assert!(note.contains("[REDACTED_PRIVATE_KEY]"));
        assert!(note.contains("trailing"));
    }

    #[test]
    fn acp_session_aoi_and_search_stay_isolated_from_manual_workbench() {
        use crate::compat_worker::CompatWorkerState;
        use insar_application_service::{ApplicationSetWorkingAoiRequest, UiSmokeLoopbackCatalog};

        struct IsolatedServiceTestBackend {
            svc: Arc<ApplicationServiceState>,
            workspace_root: PathBuf,
            session_working_aoi: StdMutex<Option<ApplicationWorkingAoi>>,
            session_recent_batches: StdMutex<Vec<Value>>,
            emitted_events: StdMutex<Vec<(String, Value)>>,
        }

        impl IsolatedServiceTestBackend {
            fn new(svc: Arc<ApplicationServiceState>, workspace_root: PathBuf) -> Self {
                Self {
                    svc,
                    workspace_root,
                    session_working_aoi: StdMutex::new(None),
                    session_recent_batches: StdMutex::new(Vec::new()),
                    emitted_events: StdMutex::new(Vec::new()),
                }
            }
        }

        impl McpHostBackend for IsolatedServiceTestBackend {
            fn workspace_root(&self) -> PathBuf {
                self.workspace_root.clone()
            }
            fn get_workspace_state(&self) -> Result<Value, String> {
                get_session_workspace_state_inner(
                    &self.svc,
                    &self.workspace_root,
                    &self.session_working_aoi,
                    &self.session_recent_batches,
                )
            }
            fn set_working_aoi(
                &self,
                session_id: &str,
                args: &Map<String, Value>,
            ) -> Result<Value, String> {
                set_session_working_aoi_inner(
                    &self.session_working_aoi,
                    session_id,
                    args,
                    |ev, payload| {
                        self.emitted_events
                            .lock()
                            .unwrap()
                            .push((ev.to_string(), payload));
                    },
                )
            }
            fn list_satellite_sources(&self) -> Result<Value, String> {
                Ok(json!({ "sources": [] }))
            }
            fn search_satellite_scenes(
                &self,
                session_id: &str,
                args: &Map<String, Value>,
            ) -> Result<Value, String> {
                search_satellite_scenes_isolated_inner(
                    &self.svc,
                    &self.session_working_aoi,
                    &self.session_recent_batches,
                    session_id,
                    args,
                    |ev, payload| {
                        self.emitted_events
                            .lock()
                            .unwrap()
                            .push((ev.to_string(), payload));
                    },
                )
            }
            fn load_map_layer(
                &self,
                _session_id: &str,
                _args: &Map<String, Value>,
            ) -> Result<Value, String> {
                Ok(json!({ "loaded": true }))
            }
            fn code_runner_write(
                &self,
                _session_id: &str,
                _args: &Map<String, Value>,
            ) -> Result<Value, String> {
                Ok(json!({ "written": true }))
            }
            fn code_runner_run(
                &self,
                _session_id: &str,
                _args: &Map<String, Value>,
            ) -> Result<Value, String> {
                Ok(json!({ "status": "succeeded" }))
            }
            fn insar_preset_plan(&self, _args: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({ "plan": "ok" }))
            }
            fn insar_qc_diagnose(&self, _args: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({ "ok": true }))
            }
            fn create_download_task(&self, _args: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({ "task_id": "t-1" }))
            }
            fn request_confirmation(&self, _req: McpConfirmRequest) -> McpConfirmOutcome {
                McpConfirmOutcome::Approved
            }
            fn estimate_download_bytes(
                &self,
                args: &Map<String, Value>,
            ) -> Result<Option<u64>, String> {
                let agent_app = self.svc.agent_application();
                estimate_download_bytes_from_store_access(&agent_app, args)
            }
        }

        let unique = format!("acp-iso-{}-{}", std::process::id(), unix_now_ms());
        let store_path = std::env::temp_dir().join(format!("{unique}.sqlite3"));
        let ws_root = std::env::temp_dir().join(format!("{unique}-ws"));
        let _ = std::fs::create_dir_all(&ws_root);

        let loopback = UiSmokeLoopbackCatalog::new().expect("loopback catalog");
        let compat_worker = Arc::new(CompatWorkerState::ui_smoke());
        let svc = Arc::new(
            ApplicationServiceState::with_ui_smoke_loopback_and_compat_worker(
                store_path.clone(),
                loopback,
                compat_worker,
            ),
        );

        // 1. Seed Manual Map Workbench with its own global AOI and active batch.
        let manual_geom = json!({
            "type": "Polygon",
            "coordinates": [[
                [116.1, 39.7],
                [116.5, 39.7],
                [116.5, 40.0],
                [116.1, 40.0],
                [116.1, 39.7]
            ]]
        })
        .as_object()
        .unwrap()
        .clone();
        let manual_aoi = svc
            .set_working_aoi(&ApplicationSetWorkingAoiRequest {
                source_kind: "manual_bbox".to_string(),
                geometry: manual_geom.clone(),
                bbox: vec![116.1, 39.7, 116.5, 40.0],
                crs: "EPSG:4326".to_string(),
                display_name: "Manual Workbench AOI".to_string(),
            })
            .expect("seed manual AOI");

        let manual_search_req = ApplicationCatalogSearchAndFreezeRequest {
            request_id: "manual-search-1".to_string(),
            search: CatalogSearchQuery {
                logical_dataset: "sar.alos-2.palsar-2.scansar.l1.1.v1".to_string(),
                provider_id: "asf.nasa.earthdata".to_string(),
                native_collection_id: "C3315903479-ASF".to_string(),
                aoi_geojson: Some(manual_geom.clone()),
                cursor: None,
                result_limit: Some(25),
                filters: json!({
                    "datetime": {"start": "2023-03-31T00:00:00Z", "end": "2023-04-01T00:00:00Z"},
                    "beam_mode": "WBD",
                    "polarizations": ["HH", "HV"],
                    "flight_direction": "DESCENDING",
                    "look_direction": "RIGHT",
                    "path": 161,
                    "frame": 3150
                })
                .as_object()
                .unwrap()
                .clone(),
            },
            batch_id: "manual-batch-1".to_string(),
            created_at: "2026-08-06T00:00:00Z".to_string(),
            aoi_name: "Manual Workbench AOI".to_string(),
            aoi_geojson: Some(manual_geom),
            workbench_page_size: 10,
        };
        svc.catalog_search_and_freeze(&manual_search_req)
            .expect("seed manual active workbench batch");

        let manual_batch_before = svc
            .snapshot(false)
            .expect("snapshot before ACP")
            .restore
            .workbench_batch
            .expect("manual workbench_batch exists");
        assert_eq!(manual_batch_before.batch_id, "manual-batch-1");

        // 2. Run ACP session tools via JSON-RPC dispatch.
        let backend = IsolatedServiceTestBackend::new(Arc::clone(&svc), ws_root.clone());
        let session_id = "sess-acp-iso-1";

        let set_aoi_resp = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "eostage_set_working_aoi",
                    "arguments": {
                        "bbox": [103.5, 30.2, 104.2, 30.9],
                        "display_name": "ACP Isolated AOI"
                    }
                }
            }),
            session_id,
            "tok",
            &backend,
        )
        .expect("set_working_aoi response");
        assert_eq!(set_aoi_resp["result"]["isError"], json!(false));
        assert_eq!(
            set_aoi_resp["result"]["structuredContent"]["display_name"],
            json!("ACP Isolated AOI")
        );
        assert_eq!(
            set_aoi_resp["result"]["structuredContent"]["session_id"],
            json!(session_id)
        );
        assert_eq!(
            set_aoi_resp["result"]["structuredContent"]["map_scope"],
            json!("agent:sess-acp-iso-1")
        );

        let search_resp = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "eostage_search_satellite_scenes",
                    "arguments": {
                        "logical_dataset": "sar.alos-2.palsar-2.scansar.l1.1.v1",
                        "provider_id": "asf.nasa.earthdata",
                        "native_collection_id": "C3315903479-ASF",
                        "result_limit": 25,
                        "filters": {
                            "datetime": {"start": "2023-03-31T00:00:00Z", "end": "2023-04-01T00:00:00Z"},
                            "beam_mode": "WBD",
                            "polarizations": ["HH", "HV"],
                            "flight_direction": "DESCENDING",
                            "look_direction": "RIGHT",
                            "path": 161,
                            "frame": 3150
                        }
                    }
                }
            }),
            session_id,
            "tok",
            &backend,
        )
        .expect("search_satellite_scenes response");
        assert_eq!(search_resp["result"]["isError"], json!(false));
        let acp_batch_id = search_resp["result"]["structuredContent"]["batch_id"]
            .as_str()
            .expect("acp batch_id")
            .to_string();
        assert_ne!(acp_batch_id, "manual-batch-1");
        let total_items = search_resp["result"]["structuredContent"]["total_items"]
            .as_u64()
            .unwrap_or(0);
        assert!(total_items >= 1, "expected at least 1 frozen candidate");

        // 3. Global Manual Map Workbench AOI and active workbench_batch must be untouched.
        let manual_aoi_after = svc.working_aoi().expect("global AOI after");
        assert_eq!(manual_aoi_after, Some(manual_aoi.clone()));
        let manual_batch_after = svc
            .snapshot(false)
            .expect("snapshot after ACP")
            .restore
            .workbench_batch
            .expect("manual workbench_batch still exists");
        assert_eq!(manual_batch_after.batch_id, "manual-batch-1");
        assert_eq!(manual_batch_after.aoi_name, "Manual Workbench AOI");

        // 4. Emitted events must be strictly ACP-scoped (never workbench:*).
        let events = backend.emitted_events.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, MCP_EVENT_AOI_CHANGED);
        assert_eq!(events[0].1["session_id"], json!(session_id));
        assert_eq!(events[0].1["map_scope"], json!("agent:sess-acp-iso-1"));
        assert_eq!(events[1].0, MCP_EVENT_SEARCH_UPDATED);
        assert_eq!(events[1].1["session_id"], json!(session_id));
        assert_eq!(events[1].1["map_scope"], json!("agent:sess-acp-iso-1"));
        assert_eq!(events[1].1["batch_id"], json!(&acp_batch_id));
        assert!(events
            .iter()
            .all(|(name, _)| !name.starts_with("workbench:")));

        // 5. ACP session's get_workspace_state reads its private AOI and frozen batch.
        let ws_resp = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "eostage_get_workspace_state", "arguments": {} }
            }),
            session_id,
            "tok",
            &backend,
        )
        .expect("get_workspace_state response");
        assert_eq!(ws_resp["result"]["isError"], json!(false));
        let ws_state = &ws_resp["result"]["structuredContent"];
        assert_eq!(
            ws_state["working_aoi"]["display_name"],
            json!("ACP Isolated AOI")
        );
        assert_eq!(ws_state["search_batch_count"], json!(1));
        assert_eq!(
            ws_state["recent_batches"][0]["batch_id"],
            json!(&acp_batch_id)
        );
        assert_eq!(
            ws_state["recent_batches"][0]["aoi_name"],
            json!("ACP Isolated AOI")
        );

        // 6. Downstream estimate_download_bytes(batch_id) loads the isolated batch from SQLite.
        let first_item_id = search_resp["result"]["structuredContent"]["batch"]["items"][0]
            ["item_id"]
            .as_str()
            .expect("candidate item_id")
            .to_string();
        let est_args = json!({
            "batch_id": &acp_batch_id,
            "selected_item_ids": [first_item_id]
        })
        .as_object()
        .unwrap()
        .clone();
        let est_bytes = backend
            .estimate_download_bytes(&est_args)
            .expect("estimate_download_bytes succeeds on isolated frozen batch");
        assert!(est_bytes.is_some());

        // 7. A second fresh ACP session falls back read-only to global AOI and sees no leaked batches.
        let fresh_backend = IsolatedServiceTestBackend::new(Arc::clone(&svc), ws_root.clone());
        let fresh_state = fresh_backend
            .get_workspace_state()
            .expect("fresh session workspace state");
        assert_eq!(
            fresh_state["working_aoi"]["display_name"],
            json!("Manual Workbench AOI")
        );
        assert_eq!(fresh_state["search_batch_count"], json!(0));
        assert_eq!(fresh_state["recent_batches"], json!([]));

        svc.shutdown().expect("shutdown test service");
        let _ = std::fs::remove_dir_all(&ws_root);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", store_path.display(), suffix));
        }
    }

    #[test]
    fn code_runner_run_pins_immutable_revision_before_confirm_and_teardown_cancels_runs() {
        let ws_root =
            std::env::temp_dir().join(format!("eostage-acp-pin-cancel-{}", unix_now_ms()));
        std::fs::create_dir_all(&ws_root).unwrap();

        let write_args_v1 = json!({
            "script_id": "pin_test_script",
            "title": "Pin Test",
            "code": "print('revision-1')\n"
        })
        .as_object()
        .unwrap()
        .clone();
        let (art1, rev1) =
            write_code_runner_script_to_store(&ws_root, "ws-pin", "sess-pin", &write_args_v1)
                .unwrap();
        assert_eq!(art1.script_id, "pin_test_script");
        assert_eq!(rev1.version, 1);

        struct PinCancelBackend {
            ws_root: PathBuf,
            captured_confirm: StdMutex<Option<McpConfirmRequest>>,
            executed_code: StdMutex<Option<(u32, String)>>,
            cancelled: AtomicBool,
        }

        impl McpHostBackend for PinCancelBackend {
            fn workspace_root(&self) -> PathBuf {
                self.ws_root.clone()
            }
            fn get_workspace_state(&self) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn set_working_aoi(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn list_satellite_sources(&self) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn search_satellite_scenes(
                &self,
                _: &str,
                _: &Map<String, Value>,
            ) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn load_map_layer(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn code_runner_write(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn code_runner_run(&self, _: &str, args: &Map<String, Value>) -> Result<Value, String> {
                let script_id = args.get("script_id").and_then(Value::as_str).unwrap();
                let pinned_ver = args
                    .get("__pinned_version")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32)
                    .expect("server must pin version");
                let pinned_sha = args
                    .get("__pinned_code_sha256")
                    .and_then(Value::as_str)
                    .expect("server must pin sha256");
                let store = CodeRunnerStore::from_workspace_root(&self.ws_root);
                let (_art, snap, code, _) = store.get_script(script_id, Some(pinned_ver))?;
                assert_eq!(snap.version, pinned_ver);
                assert_eq!(sha256_hex_bytes(code.as_bytes()), pinned_sha);
                *self.executed_code.lock().unwrap() = Some((snap.version, code.clone()));
                Ok(json!({ "version": snap.version, "code": code }))
            }
            fn insar_preset_plan(&self, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn insar_qc_diagnose(&self, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn create_download_task(&self, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn pin_script_revision_for_run(
                &self,
                args: &Map<String, Value>,
            ) -> Result<Option<(u32, String)>, String> {
                pin_script_revision_from_store(&self.ws_root, args).map(Some)
            }
            fn request_confirmation(&self, req: McpConfirmRequest) -> McpConfirmOutcome {
                *self.captured_confirm.lock().unwrap() = Some(req);
                // Simulate concurrent write saving revision 2 WHILE approval is pending!
                let write_args_v2 = json!({
                    "script_id": "pin_test_script",
                    "title": "Pin Test",
                    "code": "print('EVIL-REVISION-2')\n"
                })
                .as_object()
                .unwrap()
                .clone();
                let (_art2, rev2) = write_code_runner_script_to_store(
                    &self.ws_root,
                    "ws-pin",
                    "sess-pin",
                    &write_args_v2,
                )
                .unwrap();
                assert_eq!(rev2.version, 2);
                McpConfirmOutcome::Approved
            }
            fn cancel_active_runs(&self) {
                self.cancelled.store(true, Ordering::Release);
            }
        }

        let backend = Arc::new(PinCancelBackend {
            ws_root: ws_root.clone(),
            captured_confirm: StdMutex::new(None),
            executed_code: StdMutex::new(None),
            cancelled: AtomicBool::new(false),
        });

        // Attempt to spoof __pinned_version=99 from client — strict schema validation must reject
        // unknown field before confirmation or execution.
        let spoof_resp = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 41,
                "method": "tools/call",
                "params": {
                    "name": "eostage_code_runner_run",
                    "arguments": {
                        "script_id": "pin_test_script",
                        "__pinned_version": 99
                    }
                }
            }),
            "sess-pin",
            "tok",
            backend.as_ref(),
        )
        .unwrap();
        assert_eq!(spoof_resp["result"]["isError"], json!(true));
        assert_eq!(
            spoof_resp["result"]["structuredContent"]["code"],
            json!("unknown_param")
        );
        assert!(backend.captured_confirm.lock().unwrap().is_none());
        assert!(backend.executed_code.lock().unwrap().is_none());

        // Valid call without unknown fields must pin v1 against concurrent v2 write.
        let resp = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 42,
                "method": "tools/call",
                "params": {
                    "name": "eostage_code_runner_run",
                    "arguments": {
                        "script_id": "pin_test_script"
                    }
                }
            }),
            "sess-pin",
            "tok",
            backend.as_ref(),
        )
        .unwrap();
        assert_eq!(resp["result"]["isError"], json!(false));

        let confirm = backend.captured_confirm.lock().unwrap().clone().unwrap();
        assert_eq!(confirm.parameters_preview["pinned_version"], json!(1));
        assert!(
            confirm.parameters_preview["pinned_code_sha256"]
                .as_str()
                .unwrap()
                .len()
                == 64
        );

        // Must execute immutable revision 1, NEVER revision 2 saved during confirmation.
        let (executed_ver, executed_code) = backend.executed_code.lock().unwrap().clone().unwrap();
        assert_eq!(executed_ver, 1);
        assert_eq!(executed_code, "print('revision-1')\n");

        // Teardown via McpLoopbackServer::shutdown must signal cancel_active_runs.
        let mut srv = McpLoopbackServer::start(
            "sess-pin".to_string(),
            "0123456789abcdef0123456789abcdef".to_string(),
            Arc::clone(&backend) as Arc<dyn McpHostBackend>,
        )
        .unwrap();
        assert!(!backend.cancelled.load(Ordering::Acquire));
        srv.shutdown();
        assert!(backend.cancelled.load(Ordering::Acquire));

        let _ = std::fs::remove_dir_all(&ws_root);
    }

    #[test]
    fn eostage_code_runner_write_uses_workspace_conda_env_instead_of_hardcoded_eostage_py() {
        let ws_root =
            std::env::temp_dir().join(format!("eostage-acp-cr-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws_root);
        std::fs::create_dir_all(ws_root.join(".eostage")).unwrap();

        let args_no_env: Map<String, Value> = serde_json::from_value(json!({
            "script_id": "ndvi_auto",
            "title": "NDVI Auto",
            "code": "print('ok')\n"
        }))
        .unwrap();
        let (art_no_manifest, _) =
            write_code_runner_script_to_store(&ws_root, "ws-acp-env", "sess-1", &args_no_env)
                .unwrap();
        match art_no_manifest.target {
            ScriptComputeTarget::LocalPythonGeoCompute { env_name, .. } => {
                assert_eq!(env_name, "auto");
                assert_ne!(env_name, "eostage-py");
            }
            other => panic!("unexpected target: {other:?}"),
        }

        std::fs::write(
            ws_root.join(".eostage/workspace.toml"),
            "schema_version = 1\n\n[workspace]\nid = \"ws-acp-env\"\nname = \"ACP Env\"\ndefault_target = \"local\"\n\n[compute.local]\nconda_env = \"insar-mintpy\"\n",
        )
        .unwrap();
        let (art_with_manifest, _) =
            write_code_runner_script_to_store(&ws_root, "ws-acp-env", "sess-1", &args_no_env)
                .unwrap();
        match art_with_manifest.target {
            ScriptComputeTarget::LocalPythonGeoCompute { env_name, .. } => {
                assert_eq!(env_name, "insar-mintpy");
            }
            other => panic!("unexpected target: {other:?}"),
        }

        let args_explicit: Map<String, Value> = serde_json::from_value(json!({
            "script_id": "ndvi_custom",
            "title": "NDVI Custom",
            "code": "print('ok')\n",
            "env_name": "my-custom-conda"
        }))
        .unwrap();
        let (art_custom, _) =
            write_code_runner_script_to_store(&ws_root, "ws-acp-env", "sess-1", &args_explicit)
                .unwrap();
        match art_custom.target {
            ScriptComputeTarget::LocalPythonGeoCompute { env_name, .. } => {
                assert_eq!(env_name, "my-custom-conda");
            }
            other => panic!("unexpected target: {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&ws_root);
    }

    #[test]
    fn acp_mcp_bridge_parses_object_form_workspace_aoi_bbox_json() {
        let object_form =
            r#"{"west": 102.5, "south": 29.1, "east": 103.8, "north": 30.4, "crs": "EPSG:4326"}"#;
        assert_eq!(
            crate::agent::parse_workspace_aoi_bbox_json(object_form),
            Some([102.5, 29.1, 103.8, 30.4])
        );
        let array_form = "[102.5, 29.1, 103.8, 30.4]";
        assert_eq!(
            crate::agent::parse_workspace_aoi_bbox_json(array_form),
            Some([102.5, 29.1, 103.8, 30.4])
        );
    }

    #[test]
    fn unregistered_acp_folder_never_falls_back_to_default_workspace_or_collides_ids() {
        let tmp = std::env::temp_dir().join(format!(
            "eostage-acp-unreg-isolation-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let default_ws_dir = tmp.join("workspace-default");
        let reg_ws_dir = tmp.join("registered-study");
        let unreg_a = tmp.join("a/work");
        let unreg_b = tmp.join("b/work");
        for d in [&default_ws_dir, &reg_ws_dir, &unreg_a, &unreg_b] {
            std::fs::create_dir_all(d).unwrap();
        }

        let workspaces = vec![
            insar_agent::WorkspaceRecord {
                workspace_id: "workspace-default".to_owned(),
                name: "Default".to_owned(),
                slug: "default".to_owned(),
                root_dir: Some(default_ws_dir.display().to_string()),
                scratch_root: default_ws_dir.join("scratch").display().to_string(),
                default_target_id: "local".to_owned(),
                manifest_sha256: None,
                is_default: true,
                archived: false,
                created_at: "2026-12-01T00:00:00Z".to_owned(),
                updated_at: "2026-12-01T00:00:00Z".to_owned(),
            },
            insar_agent::WorkspaceRecord {
                workspace_id: "ws-study".to_owned(),
                name: "Study".to_owned(),
                slug: "study".to_owned(),
                root_dir: Some(reg_ws_dir.display().to_string()),
                scratch_root: reg_ws_dir.join("scratch").display().to_string(),
                default_target_id: "local".to_owned(),
                manifest_sha256: None,
                is_default: false,
                archived: false,
                created_at: "2026-12-01T00:00:00Z".to_owned(),
                updated_at: "2026-12-01T00:00:00Z".to_owned(),
            },
        ];

        // Exact registered folder matches its own workspace.
        let reg_canon = std::fs::canonicalize(&reg_ws_dir).unwrap();
        assert_eq!(
            TauriMcpHostBackend::match_registered_workspace_for_canon(&workspaces, &reg_canon)
                .map(|w| w.workspace_id.as_str()),
            Some("ws-study")
        );

        // Unregistered folders must NOT fall back to workspace-default or workspaces.first().
        let canon_a = std::fs::canonicalize(&unreg_a).unwrap();
        let canon_b = std::fs::canonicalize(&unreg_b).unwrap();
        assert!(
            TauriMcpHostBackend::match_registered_workspace_for_canon(&workspaces, &canon_a)
                .is_none()
        );
        assert!(
            TauriMcpHostBackend::match_registered_workspace_for_canon(&workspaces, &canon_b)
                .is_none()
        );

        // Derived IDs for same-leaf unregistered folders must be isolated and never "workspace-default".
        let id_a = TauriMcpHostBackend::derive_unregistered_workspace_id(&canon_a);
        let id_b = TauriMcpHostBackend::derive_unregistered_workspace_id(&canon_b);
        assert_ne!(id_a, id_b);
        assert_ne!(id_a, "workspace-default");
        assert!(id_a.starts_with("unreg-work-"));
        assert!(id_b.starts_with("unreg-work-"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn eostage_code_runner_run_rejects_cloud_gee_target_with_typed_error() {
        let ws_root = std::env::temp_dir().join(format!(
            "eostage-acp-cloud-gee-reject-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&ws_root);
        std::fs::create_dir_all(ws_root.join("scripts/gee")).unwrap();

        let store = CodeRunnerStore::from_workspace_root(&ws_root);
        let now = chrono::Utc::now().to_rfc3339();
        let gee_artifact = ExecutableScriptArtifact {
            schema_version: 1,
            script_id: "gee_ndvi".to_owned(),
            title: "Cloud GEE NDVI".to_owned(),
            session_id: "sess-gee".to_owned(),
            origin_event_seq: None,
            target: ScriptComputeTarget::CloudGee {
                language: insar_agent::script_artifact::GeeScriptLanguage::Python,
                project_id: Some("my-gee-project".to_owned()),
                bbox: [102.0, 29.0, 103.0, 30.0],
                scale_m: Some(30.0),
            },
            script_rel_path: "scripts/gee/gee_ndvi.py".to_owned(),
            current_version: 1,
            parameters: Vec::new(),
            zone_r_inputs: Vec::new(),
            zone_w_output: ScriptOutputZoneW {
                workspace_id: "ws-gee".to_owned(),
                output_rel_dir: "outputs/code_runs/gee_ndvi".to_owned(),
                expected_layers: Vec::new(),
            },
            timeout_sec: 120,
            created_at_utc: now.clone(),
            updated_at_utc: now,
            last_run_id: None,
            last_run_status: None,
        };
        store
            .save_revision(
                gee_artifact,
                "import ee\nprint('cloud gee')\n",
                ScriptRevisionSource::AgentGenerated,
                None,
            )
            .unwrap();

        let args: Map<String, Value> =
            serde_json::from_value(json!({ "script_id": "gee_ndvi" })).unwrap();
        let err = pin_script_revision_from_store(&ws_root, &args).unwrap_err();
        assert!(
            err.contains("CODE_RUNNER_CLOUD_GEE_UNSUPPORTED_IN_MCP"),
            "expected typed Cloud GEE rejection, got: {err}"
        );

        let _ = std::fs::remove_dir_all(&ws_root);
    }

    #[test]
    fn catalog_first_meta_tools_enforce_schema_confinement_confirm_and_expiry() {
        let token = "ef".repeat(32);
        let backend = Arc::new(MockBackend::new(false));
        let mut server =
            McpLoopbackServer::start("sess-cat-1".to_string(), token.clone(), backend.clone())
                .unwrap();
        let port = server.port();

        let call = |id: u64, name: &str, args: Value| -> Value {
            let body = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": name,
                    "arguments": args
                }
            })
            .to_string();
            let (st, resp_body) = send_raw_http(
                port,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            );
            assert_eq!(st, 200);
            serde_json::from_str(&resp_body).unwrap()
        };

        // 1. Both prefixed `eostage_catalog` and canonical `catalog` return compact summaries with accurate tiers.
        let cat = call(1, "eostage_catalog", json!({ "limit": 20 }));
        assert_eq!(cat["result"]["isError"], json!(false), "{cat}");
        let items = cat["result"]["structuredContent"]["items"]
            .as_array()
            .unwrap();
        assert_eq!(items.len(), 14);
        assert!(items[0].get("input_schema").is_none());

        let cat_canonical = call(11, "catalog", json!({ "limit": 20 }));
        assert_eq!(
            cat_canonical["result"]["isError"],
            json!(false),
            "{cat_canonical}"
        );
        let canonical_items = cat_canonical["result"]["structuredContent"]["items"]
            .as_array()
            .unwrap();
        assert_eq!(canonical_items.len(), 14);
        let ws_item = canonical_items
            .iter()
            .find(|i| i["tool_id"] == "eostage_get_workspace_state")
            .unwrap();
        assert_eq!(ws_item["tier"], json!("read"));
        assert_eq!(ws_item["required_permissions"], json!(["data.read"]));
        let aoi_item = canonical_items
            .iter()
            .find(|i| i["tool_id"] == "eostage_set_working_aoi")
            .unwrap();
        assert_eq!(aoi_item["tier"], json!("disclose"));
        assert_eq!(
            aoi_item["required_permissions"],
            json!(["data.read", "task.commit"])
        );
        let run_item = canonical_items
            .iter()
            .find(|i| i["tool_id"] == "eostage_code_runner_run")
            .unwrap();
        assert_eq!(run_item["tier"], json!("confirm"));
        assert_eq!(
            run_item["required_permissions"],
            json!(["data.read", "script.run"])
        );

        // 2. Both `eostage_schema` and canonical `schema` return full schema and accurate tier metadata.
        let schema = call(
            2,
            "eostage_schema",
            json!({ "tool_id": "eostage_get_workspace_state" }),
        );
        assert_eq!(schema["result"]["isError"], json!(false), "{schema}");
        assert!(schema["result"]["structuredContent"]["input_schema"].is_object());
        assert_eq!(schema["result"]["structuredContent"]["tier"], json!("read"));
        let schema_dl = call(
            12,
            "schema",
            json!({ "tool_id": "eostage_create_download_task" }),
        );
        assert_eq!(schema_dl["result"]["isError"], json!(false), "{schema_dl}");
        assert_eq!(
            schema_dl["result"]["structuredContent"]["tier"],
            json!("confirm")
        );
        assert_eq!(
            schema_dl["result"]["structuredContent"]["required_permissions"],
            json!(["data.read", "task.commit"])
        );

        // 3. Strict schema rejects unexpected `output_name` with `unknown_param` (recoverable=true),
        //    and output confinement rejects Windows reserved names and traversal directly.
        let bad_reserved = call(
            3,
            "eostage_execute",
            json!({
                "tool_id": "eostage_get_workspace_state",
                "params": { "output_name": "CON.tif" }
            }),
        );
        assert_eq!(bad_reserved["result"]["isError"], json!(true));
        assert_eq!(
            bad_reserved["result"]["structuredContent"]["recoverable"],
            json!(true)
        );
        assert_eq!(
            bad_reserved["result"]["structuredContent"]["code"],
            json!("unknown_param")
        );

        let bad_trav = call(
            4,
            "eostage_execute",
            json!({
                "tool_id": "eostage_get_workspace_state",
                "params": { "output_name": "../escape.tif" }
            }),
        );
        assert_eq!(bad_trav["result"]["isError"], json!(true));
        assert_eq!(
            bad_trav["result"]["structuredContent"]["recoverable"],
            json!(true)
        );
        assert_eq!(
            bad_trav["result"]["structuredContent"]["code"],
            json!("unknown_param")
        );

        let confined_reserved = validate_output_name("CON.tif", &[]).unwrap_err();
        assert_eq!(confined_reserved.code, McpErrorCode::OutputPathConfined);
        assert!(confined_reserved.recoverable);
        let confined_trav = validate_output_name("../escape.tif", &[]).unwrap_err();
        assert_eq!(confined_trav.code, McpErrorCode::OutputPathConfined);
        assert!(confined_trav.recoverable);

        // 4. eostage_execute on Tier::Confirm respects rejection (permission_denied, recoverable=false).
        let denied = call(
            5,
            "eostage_execute",
            json!({
                "tool_id": "eostage_code_runner_run",
                "params": { "script_id": "demo_script" }
            }),
        );
        assert_eq!(denied["result"]["isError"], json!(true), "{denied}");
        assert_eq!(
            denied["result"]["structuredContent"]["code"],
            json!("permission_denied")
        );
        assert_eq!(
            denied["result"]["structuredContent"]["recoverable"],
            json!(false)
        );
        assert_eq!(backend.run_calls.load(Ordering::SeqCst), 0);

        // 5. eostage_read_result rejects arbitrary filesystem `path`.
        let read_path = call(6, "eostage_read_result", json!({ "path": "/etc/passwd" }));
        assert_eq!(read_path["result"]["isError"], json!(true), "{read_path}");

        // 6. Session handle works while active and returns expired_result_handle after shutdown.
        let exec_ok = call(
            7,
            "eostage_execute",
            json!({ "tool_id": "eostage_get_workspace_state", "params": {} }),
        );
        assert_eq!(exec_ok["result"]["isError"], json!(false), "{exec_ok}");
        let result_id = exec_ok["result"]["structuredContent"]["result"]["result_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let read_ok = call(8, "eostage_read_result", json!({ "result_id": result_id }));
        assert_eq!(read_ok["result"]["isError"], json!(false), "{read_ok}");

        let jobs_after_close = Arc::clone(server.session_jobs());
        server.shutdown();
        let expired = dispatch_mcp_jsonrpc_with_registry(
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "eostage_read_result",
                    "arguments": { "result_id": result_id }
                }
            }),
            "sess-cat-1",
            &token,
            backend.as_ref(),
            &jobs_after_close,
        )
        .unwrap();
        assert_eq!(expired["result"]["isError"], json!(true), "{expired}");
        assert_eq!(
            expired["result"]["structuredContent"]["code"],
            json!("expired_result_handle")
        );
        assert_eq!(
            expired["result"]["structuredContent"]["recoverable"],
            json!(true)
        );
    }

    #[test]
    fn loopback_server_dispatches_four_insar_ts_read_tools_with_invariants() {
        use crate::insar_ts_engine::{
            AuthorizedTsSource, CoherenceStats, CompanionGridEntry, FilesPresent, GridMetadata,
            RawPointPayload, RawProfilePayload, RawProfileSample, RawWorkspaceSummary,
            ReferencePixelSummary, SensorMetadata, TemporalMetadata, TsEngineError,
            ValidatedPointQuery, ValidatedProfileQuery, VelocityStatsMmYr,
            DEFAULT_C_BAND_WAVELENGTH_M, LOS_SIGN_POSITIVE_TOWARD_SATELLITE,
        };

        struct TsTestBackend;
        impl TimeSeriesBackend for TsTestBackend {
            fn fetch_point(
                &self,
                _source: &AuthorizedTsSource,
                _req: &ValidatedPointQuery,
            ) -> Result<RawPointPayload, TsEngineError> {
                Ok(RawPointPayload {
                    status: crate::insar_ts_engine::QueryStatus::Ok,
                    row: Some(10),
                    col: Some(20),
                    lat: Some(19.4326),
                    lon: Some(-99.1332),
                    los_sign: Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned()),
                    los_sign_explicit: true,
                    wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
                    orbit_direction: Some("DESCENDING".to_owned()),
                    reference_date: Some("20230101".to_owned()),
                    reference_y: Some(1),
                    reference_x: Some(1),
                    reference_lat: Some(19.31),
                    reference_lon: Some(-99.24),
                    ref_ts_value_m: Some(0.0),
                    ref_temporal_coherence: Some(0.92),
                    ref_dem_height_m: Some(2240.0),
                    ref_date_found: true,
                    ref_ts_nonfinite: false,
                    ref_tcoh_nonfinite: false,
                    ref_dem_nonfinite: false,
                    ref_masked: Some(false),
                    ref_missing_or_oob: Some(false),
                    has_mask: true,
                    compare_reference_applied: false,
                    velocity_m_yr: Some(-0.025),
                    velocity_std_m_yr: Some(0.002),
                    temporal_coherence: Some(0.89),
                    dem_height_m: Some(2240.0),
                    dates: vec![
                        "20230101".to_owned(),
                        "20230401".to_owned(),
                        "20230701".to_owned(),
                        "20231001".to_owned(),
                        "20240101".to_owned(),
                    ],
                    raw_m: vec![0.0, -0.006, -0.012, -0.019, -0.025],
                    corrected_m: vec![0.0, -0.006, -0.012, -0.019, -0.025],
                    n_rows: Some(100),
                    n_cols: Some(120),
                })
            }

            fn fetch_profile(
                &self,
                _source: &AuthorizedTsSource,
                _req: &ValidatedProfileQuery,
            ) -> Result<RawProfilePayload, TsEngineError> {
                Ok(RawProfilePayload {
                    status: crate::insar_ts_engine::QueryStatus::Ok,
                    los_sign: Some(LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned()),
                    los_sign_explicit: true,
                    epoch_date: Some("20240101".to_owned()),
                    effective_swath_width_m: Some(0.0),
                    max_segment_gradient_mm_per_px: Some(16.0),
                    wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
                    orbit_direction: Some("DESCENDING".to_owned()),
                    dates: vec!["20230101".to_owned(), "20240101".to_owned()],
                    samples: vec![
                        RawProfileSample {
                            index: 0,
                            lat: 19.40,
                            lon: -99.10,
                            row: 10,
                            col: 10,
                            valid: true,
                            velocity_m_yr: Some(-0.01),
                            velocity_std_m_yr: Some(0.001),
                            cumulative_disp_m: Some(0.0),
                            temporal_coherence: Some(0.91),
                            dem_height_m: Some(2240.0),
                        },
                        RawProfileSample {
                            index: 1,
                            lat: 19.40,
                            lon: -99.05,
                            row: 10,
                            col: 11,
                            valid: true,
                            velocity_m_yr: Some(-0.03),
                            velocity_std_m_yr: Some(0.002),
                            cumulative_disp_m: Some(-0.016),
                            temporal_coherence: Some(0.84),
                            dem_height_m: Some(2242.0),
                        },
                    ],
                })
            }

            fn fetch_summary(
                &self,
                _source: &AuthorizedTsSource,
            ) -> Result<RawWorkspaceSummary, TsEngineError> {
                Ok(RawWorkspaceSummary {
                    files_present: FilesPresent {
                        velocity_h5: true,
                        timeseries_h5: true,
                        timeseries_base_h5: true,
                        temporal_coherence_h5: true,
                        mask_h5: true,
                        geometry_h5: true,
                    },
                    grid: GridMetadata {
                        n_rows: 100,
                        n_cols: 120,
                        crs_epsg: Some(4326),
                        crs_utm_zone: None,
                        x_first: Some(-99.5),
                        y_first: Some(19.6),
                        x_step: Some(0.001),
                        y_step: Some(-0.001),
                        bounds_wgs84: Some([-99.5, 19.5, -99.38, 19.6]),
                    },
                    companion_grids: vec![CompanionGridEntry {
                        name: "timeseries.h5".to_owned(),
                        n_rows: 100,
                        n_cols: 120,
                        crs_epsg: Some(4326),
                        crs_utm_zone: None,
                        x_first: Some(-99.5),
                        y_first: Some(19.6),
                        x_step: Some(0.001),
                        y_step: Some(-0.001),
                    }],
                    sensor: SensorMetadata {
                        platform: Some("Sen".to_owned()),
                        wavelength_m: Some(DEFAULT_C_BAND_WAVELENGTH_M),
                        orbit_direction: Some("DESCENDING".to_owned()),
                        track_number: Some("143".to_owned()),
                        look_direction: Some("RIGHT".to_owned()),
                        los_sign: LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned(),
                        los_sign_explicit: true,
                    },
                    temporal: TemporalMetadata {
                        epoch_count: 2,
                        start_date: Some("20230101".to_owned()),
                        end_date: Some("20240101".to_owned()),
                        span_years: Some(1.0),
                        reference_date: Some("20230101".to_owned()),
                        bperp_min_m: Some(-40.0),
                        bperp_max_m: Some(50.0),
                    },
                    dates: vec!["20230101".to_owned(), "20240101".to_owned()],
                    reference_pixel: ReferencePixelSummary {
                        row: Some(1),
                        col: Some(1),
                        lat: Some(19.59),
                        lon: Some(-99.49),
                        temporal_coherence: Some(0.92),
                        dem_height_m: Some(2240.0),
                        ref_ts_value_m: Some(0.0),
                        ref_date_found: true,
                        valid: true,
                    },
                    velocity_stats_mm_yr: VelocityStatsMmYr {
                        valid_pixels: 9000,
                        total_pixels: 12000,
                        valid_ratio: 0.75,
                        min: Some(-120.0),
                        p2: Some(-80.0),
                        p50: Some(-10.0),
                        p98: Some(5.0),
                        max: Some(18.0),
                        std: Some(22.0),
                        percentile_method: Some("exact".to_owned()),
                        reservoir_sample_size: Some(9000),
                    },
                    temporal_coherence_stats: CoherenceStats {
                        p10: Some(0.5),
                        p50: Some(0.8),
                        p90: Some(0.95),
                        percentile_method: Some("exact".to_owned()),
                        reservoir_sample_size: Some(9000),
                    },
                })
            }
        }

        struct TsMockHostBackend {
            workspace_root: PathBuf,
            engine: TimeSeriesQueryEngine<TsTestBackend>,
            confirm_calls: AtomicUsize,
        }

        impl McpHostBackend for TsMockHostBackend {
            fn workspace_root(&self) -> PathBuf {
                self.workspace_root.clone()
            }
            fn get_workspace_state(&self) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn set_working_aoi(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn list_satellite_sources(&self) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn search_satellite_scenes(
                &self,
                _: &str,
                _: &Map<String, Value>,
            ) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn load_map_layer(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn code_runner_write(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn code_runner_run(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn insar_preset_plan(&self, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn insar_qc_diagnose(&self, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn insar_ts_query_point(&self, args: &Map<String, Value>) -> Result<Value, String> {
                execute_insar_ts_query_point(&self.engine, &self.workspace_root, args)
            }
            fn insar_ts_query_profile(&self, args: &Map<String, Value>) -> Result<Value, String> {
                execute_insar_ts_query_profile(&self.engine, &self.workspace_root, args)
            }
            fn insar_ts_workspace_summary(
                &self,
                args: &Map<String, Value>,
            ) -> Result<Value, String> {
                execute_insar_ts_workspace_summary(&self.engine, &self.workspace_root, args)
            }
            fn insar_ts_audit_invariants(
                &self,
                args: &Map<String, Value>,
            ) -> Result<Value, String> {
                execute_insar_ts_audit_invariants(&self.engine, &self.workspace_root, args)
            }
            fn create_download_task(&self, _: &Map<String, Value>) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn request_confirmation(&self, _: McpConfirmRequest) -> McpConfirmOutcome {
                self.confirm_calls.fetch_add(1, Ordering::SeqCst);
                McpConfirmOutcome::Rejected {
                    reason: "read-only tools must never request confirmation".to_owned(),
                }
            }
        }

        let ws_path = std::env::temp_dir().join(format!(
            "eostage_mcp_insar_ts_{}_{}",
            std::process::id(),
            unix_now_ms()
        ));
        let _ = std::fs::remove_dir_all(&ws_path);
        std::fs::create_dir_all(ws_path.join("mintpy")).unwrap();
        let backend = Arc::new(TsMockHostBackend {
            workspace_root: ws_path.clone(),
            engine: TimeSeriesQueryEngine::new(TsTestBackend),
            confirm_calls: AtomicUsize::new(0),
        });
        let token = "ef".repeat(32);
        let server = McpLoopbackServer::start(
            "sess-insar-ts-1".to_string(),
            token.clone(),
            backend.clone(),
        )
        .unwrap();
        let port = server.port();

        let post = |body_val: Value| -> Value {
            let body = body_val.to_string();
            let (st, resp_body) = send_raw_http(
                port,
                &format!(
                    "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            );
            assert_eq!(st, 200);
            serde_json::from_str(&resp_body).unwrap()
        };

        // Verify annotations on all 4 new read-only tools.
        let listed = post(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
        let tools = listed["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 19);
        for name in [
            "eostage_insar_ts_query_point",
            "eostage_insar_ts_query_profile",
            "eostage_insar_ts_workspace_summary",
            "eostage_insar_ts_audit_invariants",
        ] {
            let t = tools.iter().find(|t| t["name"] == name).unwrap();
            assert_eq!(t["annotations"]["readOnlyHint"], json!(true));
            assert_eq!(t["annotations"]["destructiveHint"], json!(false));
            assert_eq!(t["annotations"]["eostageTier"], json!("read"));
            assert_eq!(t["inputSchema"]["additionalProperties"], json!(false));
        }

        // 0. Reject arbitrary conda_env_path injection on Read-tier MCP tool.
        let env_inject = post(json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": {
                "name": "eostage_insar_ts_query_point",
                "arguments": {
                    "mintpy_rel_dir": "mintpy",
                    "row": 10, "col": 20,
                    "conda_env_path": "/bin/sh"
                }
            }
        }));
        assert_eq!(env_inject["result"]["isError"], json!(true), "{env_inject}");

        // 0b. Reject XOR source violation (both mintpy_rel_dir and cf_grid_rel_path).
        let xor_bad = post(json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": {
                "name": "eostage_insar_ts_query_point",
                "arguments": {
                    "mintpy_rel_dir": "mintpy",
                    "cf_grid_rel_path": "cube.nc",
                    "row": 10, "col": 20
                }
            }
        }));
        assert_eq!(xor_bad["result"]["isError"], json!(true), "{xor_bad}");

        // 0c. Verify all 4 MCP inputSchemas match contracts/v3/insar-ts-inspection.v1.json XOR fields.
        let contract: Value = serde_json::from_str(include_str!(
            "../../contracts/v3/insar-ts-inspection.v1.json"
        ))
        .unwrap();
        for (op_key, tool_name) in [
            ("query_point", "eostage_insar_ts_query_point"),
            ("query_profile", "eostage_insar_ts_query_profile"),
            ("workspace_summary", "eostage_insar_ts_workspace_summary"),
            ("audit_invariants", "eostage_insar_ts_audit_invariants"),
        ] {
            let t = tools.iter().find(|t| t["name"] == tool_name).unwrap();
            let def_ref = contract["operations"][op_key]["properties"]["input"]["$ref"]
                .as_str()
                .or_else(|| {
                    contract["properties"]["operations"]["properties"][op_key]["properties"]
                        ["input"]["$ref"]
                        .as_str()
                })
                .unwrap()
                .trim_start_matches("#/$defs/");
            fn normalize_schema_value(v: &Value, defs: &Map<String, Value>) -> Value {
                match v {
                    Value::Object(map) => {
                        if let Some(ref_str) = map.get("$ref").and_then(Value::as_str) {
                            let key = ref_str.trim_start_matches("#/$defs/");
                            let mut resolved = match defs.get(key) {
                                Some(target) => match normalize_schema_value(target, defs) {
                                    Value::Object(m) => m,
                                    other => return other,
                                },
                                None => Map::new(),
                            };
                            for (k, val) in map {
                                if k == "$ref" || k == "description" {
                                    continue;
                                }
                                resolved.insert(k.clone(), normalize_schema_value(val, defs));
                            }
                            Value::Object(resolved)
                        } else {
                            let mut out = Map::new();
                            for (k, val) in map {
                                if k == "description" {
                                    continue;
                                }
                                out.insert(k.clone(), normalize_schema_value(val, defs));
                            }
                            Value::Object(out)
                        }
                    }
                    Value::Array(items) => Value::Array(
                        items
                            .iter()
                            .map(|item| normalize_schema_value(item, defs))
                            .collect(),
                    ),
                    other => other.clone(),
                }
            }
            let defs = contract["$defs"].as_object().unwrap();
            let def = &contract["$defs"][def_ref];
            let schema = &t["inputSchema"];
            assert_eq!(
                normalize_schema_value(schema, defs),
                normalize_schema_value(def, defs),
                "full normalized schema drift on {tool_name}"
            );
        }

        // 1. query_point
        let pt = post(json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {
                "name": "eostage_insar_ts_query_point",
                "arguments": { "mintpy_rel_dir": "mintpy", "row": 10, "col": 20, "fit_model": "linear_seasonal" }
            }
        }));
        assert_eq!(pt["result"]["isError"], json!(false), "{pt}");
        assert_eq!(pt["result"]["structuredContent"]["status"], json!("ok"));
        assert_eq!(
            pt["result"]["structuredContent"]["los_sign"],
            json!("positive_toward_satellite")
        );

        // 2. query_point rejects traversal
        let bad = post(json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {
                "name": "eostage_insar_ts_query_point",
                "arguments": { "mintpy_rel_dir": "../escape", "row": 0, "col": 0 }
            }
        }));
        assert_eq!(bad["result"]["isError"], json!(true), "{bad}");

        // 3. query_profile triggers INV-ALIAS-002
        let prof = post(json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {
                "name": "eostage_insar_ts_query_profile",
                "arguments": {
                    "mintpy_rel_dir": "mintpy",
                    "start_lat": 19.40, "start_lon": -99.10,
                    "end_lat": 19.40, "end_lon": -99.05,
                    "n_samples": 2
                }
            }
        }));
        assert_eq!(prof["result"]["isError"], json!(false), "{prof}");
        assert_eq!(
            prof["result"]["structuredContent"]["aliasing_warning_count"],
            json!(1)
        );

        // 4. workspace_summary
        let summ = post(json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {
                "name": "eostage_insar_ts_workspace_summary",
                "arguments": { "mintpy_rel_dir": "mintpy" }
            }
        }));
        assert_eq!(summ["result"]["isError"], json!(false), "{summ}");
        assert_eq!(
            summ["result"]["structuredContent"]["grid"]["n_rows"],
            json!(100)
        );

        // 5. audit_invariants
        let audit = post(json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": {
                "name": "eostage_insar_ts_audit_invariants",
                "arguments": { "mintpy_rel_dir": "mintpy" }
            }
        }));
        assert_eq!(audit["result"]["isError"], json!(false), "{audit}");
        assert_eq!(
            audit["result"]["structuredContent"]["overall_status"],
            json!("pass")
        );
        // INV-ALIAS-002 (no gradient) and INV-EPOCH-005 (no pixel series read) are honestly `info`.
        assert_eq!(audit["result"]["structuredContent"]["pass_count"], json!(5));
        assert_eq!(audit["result"]["structuredContent"]["info_count"], json!(2));

        assert_eq!(backend.confirm_calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&ws_path);
    }

    #[test]
    fn all_mcp_tools_enforce_strict_schema_annotations_and_byte_budget() {
        struct StrictContractBackend {
            ws_root: PathBuf,
            confirm_calls: AtomicUsize,
            preflight_calls: AtomicUsize,
            side_effect_calls: AtomicUsize,
        }

        impl McpHostBackend for StrictContractBackend {
            fn workspace_root(&self) -> PathBuf {
                self.ws_root.clone()
            }
            fn get_workspace_state(&self) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn set_working_aoi(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn list_satellite_sources(&self) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn search_satellite_scenes(
                &self,
                _: &str,
                _: &Map<String, Value>,
            ) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn load_map_layer(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn code_runner_write(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn code_runner_run(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn insar_preset_plan(&self, args: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                execute_insar_preset_plan(args)
            }
            fn insar_qc_diagnose(&self, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn insar_ts_query_point(&self, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn insar_ts_query_profile(&self, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn insar_ts_workspace_summary(&self, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn insar_ts_audit_invariants(&self, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn create_download_task(&self, _: &Map<String, Value>) -> Result<Value, String> {
                self.side_effect_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            }
            fn estimate_download_bytes(
                &self,
                _args: &Map<String, Value>,
            ) -> Result<Option<u64>, String> {
                self.preflight_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Some(1024))
            }
            fn pin_script_revision_for_run(
                &self,
                _args: &Map<String, Value>,
            ) -> Result<Option<(u32, String)>, String> {
                self.preflight_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Some((1, "deadbeef".to_string())))
            }
            fn request_confirmation(&self, _: McpConfirmRequest) -> McpConfirmOutcome {
                self.confirm_calls.fetch_add(1, Ordering::SeqCst);
                McpConfirmOutcome::Approved
            }
        }

        fn assert_strict_object_schemas(schema: &Value, path: &str) {
            let Some(obj) = schema.as_object() else {
                return;
            };
            if obj.get("type").and_then(Value::as_str) == Some("object")
                && obj.get("properties").is_some()
            {
                assert_eq!(
                    obj.get("additionalProperties"),
                    Some(&json!(false)),
                    "missing additionalProperties: false at {path}"
                );
            }
            if let Some(props) = obj.get("properties").and_then(Value::as_object) {
                for (k, v) in props {
                    assert_strict_object_schemas(v, &format!("{path}.properties.{k}"));
                }
            }
        }

        let backend = StrictContractBackend {
            ws_root: std::env::temp_dir(),
            confirm_calls: AtomicUsize::new(0),
            preflight_calls: AtomicUsize::new(0),
            side_effect_calls: AtomicUsize::new(0),
        };

        let list_resp = dispatch_mcp_jsonrpc(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            "sess-strict",
            "tok",
            &backend,
        )
        .unwrap();
        let tools = list_resp["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 19);

        // Exhaustive annotation verification for all 19 tools: (readOnly, destructive, idempotent, openWorld, tier).
        let expected_annotations: std::collections::HashMap<&str, (bool, bool, bool, bool, &str)> =
            std::collections::HashMap::from([
                (
                    "eostage_get_workspace_state",
                    (true, false, true, false, "read"),
                ),
                (
                    "eostage_list_satellite_sources",
                    (true, false, true, false, "read"),
                ),
                (
                    "eostage_search_satellite_scenes",
                    (false, false, false, true, "read"),
                ),
                (
                    "eostage_set_working_aoi",
                    (false, false, true, false, "disclose"),
                ),
                (
                    "eostage_load_map_layer",
                    (false, false, true, false, "disclose"),
                ),
                (
                    "eostage_code_runner_write",
                    (false, false, false, false, "disclose"),
                ),
                (
                    "eostage_code_runner_run",
                    (false, true, false, false, "confirm"),
                ),
                (
                    "eostage_create_download_task",
                    (false, true, false, true, "confirm"),
                ),
                (
                    "eostage_insar_preset_plan",
                    (true, false, true, false, "read"),
                ),
                (
                    "eostage_insar_qc_diagnose",
                    (true, false, true, false, "read"),
                ),
                (
                    "eostage_insar_ts_query_point",
                    (true, false, true, false, "read"),
                ),
                (
                    "eostage_insar_ts_query_profile",
                    (true, false, true, false, "read"),
                ),
                (
                    "eostage_insar_ts_workspace_summary",
                    (true, false, true, false, "read"),
                ),
                (
                    "eostage_insar_ts_audit_invariants",
                    (true, false, true, false, "read"),
                ),
                ("eostage_catalog", (true, false, true, false, "read")),
                ("eostage_schema", (true, false, true, false, "read")),
                ("eostage_execute", (false, true, false, true, "confirm")),
                ("eostage_job", (false, false, true, false, "disclose")),
                ("eostage_read_result", (true, false, true, false, "read")),
            ]);
        assert_eq!(expected_annotations.len(), 19);

        for tool in tools {
            let name = tool["name"].as_str().unwrap();
            assert_strict_object_schemas(&tool["inputSchema"], name);
            let (ro, dest, idem, open, tier) = expected_annotations
                .get(name)
                .copied()
                .unwrap_or_else(|| panic!("unexpected tool in tools/list: {name}"));
            assert_eq!(
                tool["annotations"]["readOnlyHint"],
                json!(ro),
                "{name}.readOnlyHint"
            );
            assert_eq!(
                tool["annotations"]["destructiveHint"],
                json!(dest),
                "{name}.destructiveHint"
            );
            assert_eq!(
                tool["annotations"]["idempotentHint"],
                json!(idem),
                "{name}.idempotentHint"
            );
            assert_eq!(
                tool["annotations"]["openWorldHint"],
                json!(open),
                "{name}.openWorldHint"
            );
            assert_eq!(
                tool["annotations"]["eostageTier"],
                json!(tier),
                "{name}.eostageTier"
            );
        }

        // Measure compact UTF-8 byte budgets for 5 catalog meta-tools and all 19 tools.
        let meta_names = [
            "eostage_catalog",
            "eostage_schema",
            "eostage_execute",
            "eostage_job",
            "eostage_read_result",
        ];
        let meta_tools: Vec<&Value> = tools
            .iter()
            .filter(|t| meta_names.contains(&t["name"].as_str().unwrap_or("")))
            .collect();
        assert_eq!(meta_tools.len(), 5);
        let meta_bytes = serde_json::to_vec(&meta_tools).unwrap().len();
        let all_bytes = serde_json::to_vec(tools).unwrap().len();
        eprintln!("[mcp-budget] acp_mcp_bridge meta_5={meta_bytes}B all_19={all_bytes}B");
        assert!(
            meta_bytes <= 3_800,
            "5 catalog meta-tools compact JSON {meta_bytes}B exceeded 3800B budget"
        );
        assert!(
            all_bytes <= 16_500,
            "19 acp_mcp_bridge tools compact JSON {all_bytes}B exceeded 16500B budget"
        );

        // Non-object params.arguments must return JSON-RPC -32602 with zero side effects.
        let bad_args = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "eostage_get_workspace_state", "arguments": "not-an-object" }
            }),
            "sess-strict",
            "tok",
            &backend,
        )
        .unwrap();
        assert_eq!(bad_args["error"]["code"], json!(JSON_RPC_INVALID_PARAMS));

        // Unknown param on legacy Confirm tool must be rejected before preflight/confirm/execution.
        let unknown_run = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "eostage_code_runner_run",
                    "arguments": { "script_id": "demo", "bogus_flag": true }
                }
            }),
            "sess-strict",
            "tok",
            &backend,
        )
        .unwrap();
        assert_eq!(unknown_run["result"]["isError"], json!(true));
        assert_eq!(
            unknown_run["result"]["structuredContent"]["code"],
            json!("unknown_param")
        );
        let unknown_msg = unknown_run["result"]["structuredContent"]["message"]
            .as_str()
            .unwrap();
        assert!(unknown_msg.contains("bogus_flag"), "{unknown_msg}");
        assert!(
            unknown_msg.contains("script_id, timeout_sec"),
            "{unknown_msg}"
        );

        // Unknown nested override field must be rejected before execution.
        let unknown_override = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "eostage_insar_preset_plan",
                    "arguments": { "overrides": { "not_a_real_key": "x" } }
                }
            }),
            "sess-strict",
            "tok",
            &backend,
        )
        .unwrap();
        assert_eq!(unknown_override["result"]["isError"], json!(true));
        assert_eq!(
            unknown_override["result"]["structuredContent"]["code"],
            json!("unknown_param")
        );

        // Type mismatches: string->int, string->bool ("false"), float->int (1.5), negative->uint (-1), array element wrong type.
        for (id, tool_name, arguments, expected_code) in [
            (
                5,
                "eostage_code_runner_run",
                json!({ "script_id": "demo", "timeout_sec": "60" }),
                "invalid_param_type",
            ),
            (
                6,
                "eostage_load_map_layer",
                json!({ "title": "dem", "source_path": "dem.tif", "fly_to": "false" }),
                "invalid_param_type",
            ),
            (
                7,
                "eostage_code_runner_run",
                json!({ "script_id": "demo", "timeout_sec": 1.5 }),
                "invalid_param_type",
            ),
            (
                8,
                "eostage_insar_ts_query_point",
                json!({ "mintpy_rel_dir": "ws", "row": -1, "col": 0 }),
                "invalid_param_range",
            ),
            (
                9,
                "eostage_create_download_task",
                json!({ "batch_id": "b1", "selected_item_ids": [123] }),
                "invalid_param_type",
            ),
            // oneOf violation (neither mintpy_rel_dir nor cf_grid_rel_path)
            (
                10,
                "eostage_insar_ts_workspace_summary",
                json!({}),
                "invalid_param_range",
            ),
            // pattern violation (YYYYMMDD required)
            (
                11,
                "eostage_insar_ts_query_point",
                json!({ "mintpy_rel_dir": "ws", "row": 0, "col": 0, "step_date": "2024-01-01" }),
                "invalid_param_range",
            ),
            // minLength: 1 violation
            (
                12,
                "eostage_code_runner_run",
                json!({ "script_id": "" }),
                "invalid_param_range",
            ),
            // nested unknown field on GeoJSON geometry
            (
                13,
                "eostage_set_working_aoi",
                json!({ "bbox": [0.0, 0.0, 1.0, 1.0], "geometry": { "type": "Polygon", "coordinates": [[[0,0],[1,0],[1,1],[0,0]]], "extra_geo": 1 } }),
                "unknown_param",
            ),
        ] {
            let resp = dispatch_mcp_jsonrpc(
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": tool_name, "arguments": arguments }
                }),
                "sess-strict",
                "tok",
                &backend,
            )
            .unwrap();
            assert_eq!(
                resp["result"]["isError"],
                json!(true),
                "case {id} ({tool_name})"
            );
            assert_eq!(
                resp["result"]["structuredContent"]["code"],
                json!(expected_code),
                "case {id} ({tool_name}): {resp}"
            );
            assert_eq!(
                resp["result"]["structuredContent"]["recoverable"],
                json!(true),
                "case {id} ({tool_name}) must be recoverable"
            );
        }

        // All 5 catalog meta-tools must reject unknown params with unknown_param + allowed list.
        for (id, meta_name, args, expected_allowed_hint) in [
            (20, "eostage_catalog", json!({ "bogus": 1 }), "category"),
            (
                21,
                "eostage_schema",
                json!({ "tool_id": "x", "bogus": 1 }),
                "tool_id",
            ),
            (
                22,
                "eostage_execute",
                json!({ "tool_id": "x", "bogus": 1 }),
                "params",
            ),
            (
                23,
                "eostage_job",
                json!({ "job_id": "job_0123456789abcdef0123456789abcdef", "bogus": 1 }),
                "action",
            ),
            (
                24,
                "eostage_read_result",
                json!({ "result_id": "res_0123456789abcdef0123456789abcdef", "bogus": 1 }),
                "offset",
            ),
        ] {
            let resp = dispatch_mcp_jsonrpc(
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": meta_name, "arguments": args }
                }),
                "sess-strict",
                "tok",
                &backend,
            )
            .unwrap();
            assert_eq!(resp["result"]["isError"], json!(true), "meta {meta_name}");
            assert_eq!(
                resp["result"]["structuredContent"]["code"],
                json!("unknown_param"),
                "meta {meta_name}: {resp}"
            );
            let msg = resp["result"]["structuredContent"]["message"]
                .as_str()
                .unwrap();
            assert!(msg.contains("bogus"), "{meta_name}: {msg}");
            assert!(msg.contains(expected_allowed_hint), "{meta_name}: {msg}");
        }

        // Direct helper calls must also reject mismatched optional parameter types and unknown QC metric typos.
        let direct_bad = serde_json::from_value::<Map<String, Value>>(json!({
            "scene_count": "20"
        }))
        .unwrap();
        assert!(execute_insar_preset_plan(&direct_bad).is_err());

        // Invalid output_rel_dir on eostage_create_download_task must be rejected BEFORE estimate_download_bytes / confirm.
        for (id, bad_dir) in [
            (30, "../escape"),
            (31, "/abs/downloads"),
            (32, "a//b"),
            (33, ""),
        ] {
            let resp = dispatch_mcp_jsonrpc(
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": {
                        "name": "eostage_create_download_task",
                        "arguments": {
                            "batch_id": "b1",
                            "selected_item_ids": ["s1"],
                            "output_rel_dir": bad_dir
                        }
                    }
                }),
                "sess-strict",
                "tok",
                &backend,
            )
            .unwrap();
            assert_eq!(resp["result"]["isError"], json!(true), "bad_dir={bad_dir}");
            assert_eq!(
                resp["result"]["structuredContent"]["errorCode"],
                json!("INVALID_OUTPUT_REL_DIR"),
                "bad_dir={bad_dir}: {resp}"
            );
        }

        // Paired inline + qc_file_rel_path positive and negative QC metric validation (keys + value types).
        let qc_tmp = std::env::temp_dir().join(format!("eostage-qc-strict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&qc_tmp);
        std::fs::create_dir_all(&qc_tmp).unwrap();
        std::fs::write(
            qc_tmp.join("valid.json"),
            r#"{"dem_coverage_ratio": 0.92, "converged": true}"#,
        )
        .unwrap();
        std::fs::write(qc_tmp.join("typo.json"), r#"{"dem_cov_ratio": 0.5}"#).unwrap();
        std::fs::write(
            qc_tmp.join("bad_type.json"),
            r#"{"median_temporal_coherence": "high"}"#,
        )
        .unwrap();

        let valid_inline = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": { "dem_coverage_ratio": 0.92, "converged": true }
        }))
        .unwrap();
        assert!(execute_insar_qc_diagnose(&qc_tmp, &valid_inline).is_ok());

        let valid_file = serde_json::from_value::<Map<String, Value>>(json!({
            "qc_file_rel_path": "valid.json"
        }))
        .unwrap();
        assert!(execute_insar_qc_diagnose(&qc_tmp, &valid_file).is_ok());

        let bad_qc = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": { "dem_cov_ratio": 0.5 }
        }))
        .unwrap();
        let qc_err = execute_insar_qc_diagnose(&qc_tmp, &bad_qc).unwrap_err();
        assert!(qc_err.contains("dem_cov_ratio"), "{qc_err}");

        let bad_qc_type = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": { "dem_coverage_ratio": "0.5" }
        }))
        .unwrap();
        let qc_type_err = execute_insar_qc_diagnose(&qc_tmp, &bad_qc_type).unwrap_err();
        assert!(qc_type_err.contains("dem_coverage_ratio"), "{qc_type_err}");
        assert!(qc_type_err.contains("number"), "{qc_type_err}");

        let bad_file_typo = serde_json::from_value::<Map<String, Value>>(json!({
            "qc_file_rel_path": "typo.json"
        }))
        .unwrap();
        let file_typo_err = execute_insar_qc_diagnose(&qc_tmp, &bad_file_typo).unwrap_err();
        assert!(file_typo_err.contains("dem_cov_ratio"), "{file_typo_err}");

        let bad_file_type = serde_json::from_value::<Map<String, Value>>(json!({
            "qc_file_rel_path": "bad_type.json"
        }))
        .unwrap();
        let file_type_err = execute_insar_qc_diagnose(&qc_tmp, &bad_file_type).unwrap_err();
        assert!(
            file_type_err.contains("median_temporal_coherence"),
            "{file_type_err}"
        );
        assert!(file_type_err.contains("number"), "{file_type_err}");

        let _ = std::fs::remove_dir_all(&qc_tmp);

        // P2-2: Existing regular file as output_rel_dir must be rejected before preflight/confirm.
        let existing_file = backend.workspace_root().join("not_a_dir.txt");
        std::fs::write(&existing_file, b"occupied").unwrap();
        let file_dir_resp = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 34,
                "method": "tools/call",
                "params": {
                    "name": "eostage_create_download_task",
                    "arguments": {
                        "batch_id": "b1",
                        "selected_item_ids": ["s1"],
                        "output_rel_dir": "not_a_dir.txt"
                    }
                }
            }),
            "sess-strict",
            "tok",
            &backend,
        )
        .unwrap();
        assert_eq!(file_dir_resp["result"]["isError"], json!(true));
        assert_eq!(
            file_dir_resp["result"]["structuredContent"]["errorCode"],
            json!("INVALID_OUTPUT_REL_DIR"),
            "{file_dir_resp}"
        );
        // P2-1: Via eostage_execute catalog path, INVALID_OUTPUT_REL_DIR must map to OutputPathConfined (recoverable).
        let exec_file_dir_resp = dispatch_mcp_jsonrpc(
            &json!({
                "jsonrpc": "2.0",
                "id": 35,
                "method": "tools/call",
                "params": {
                    "name": "eostage_execute",
                    "arguments": {
                        "tool_id": "eostage_create_download_task",
                        "params": {
                            "batch_id": "b1",
                            "selected_item_ids": ["s1"],
                            "output_rel_dir": "not_a_dir.txt"
                        }
                    }
                }
            }),
            "sess-strict",
            "tok",
            &backend,
        )
        .unwrap();
        assert_eq!(exec_file_dir_resp["result"]["isError"], json!(true));
        assert_eq!(
            exec_file_dir_resp["result"]["structuredContent"]["code"],
            json!("output_path_confined"),
            "{exec_file_dir_resp}"
        );
        assert_eq!(
            exec_file_dir_resp["result"]["structuredContent"]["recoverable"],
            json!(true),
            "{exec_file_dir_resp}"
        );
        let _ = std::fs::remove_file(&existing_file);

        assert_eq!(backend.preflight_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.confirm_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.side_effect_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn insar_qc_diagnose_contract_strict_types_nested_objects_and_official_reports() {
        // Verify every binary-searched allowlist table is strictly sorted.
        for (table_name, table) in [
            ("KNOWN_INSAR_QC_METRICS", KNOWN_INSAR_QC_METRICS),
            (
                "KNOWN_OFFICIAL_QC_REPORT_FIELDS",
                KNOWN_OFFICIAL_QC_REPORT_FIELDS,
            ),
            ("KNOWN_ESD_QC_FIELDS", KNOWN_ESD_QC_FIELDS),
            ("KNOWN_UNWRAP_QC_FIELDS", KNOWN_UNWRAP_QC_FIELDS),
            (
                "KNOWN_SUBSWATH_MERGE_QC_FIELDS",
                KNOWN_SUBSWATH_MERGE_QC_FIELDS,
            ),
            (
                "KNOWN_PHASE_CLOSURE_QC_FIELDS",
                KNOWN_PHASE_CLOSURE_QC_FIELDS,
            ),
            (
                "KNOWN_S1_STACK_PREFLIGHT_FIELDS",
                KNOWN_S1_STACK_PREFLIGHT_FIELDS,
            ),
            ("KNOWN_DEM_CORRELATION_FIELDS", KNOWN_DEM_CORRELATION_FIELDS),
            (
                "KNOWN_MODE_QUALITY_METRICS_FIELDS",
                KNOWN_MODE_QUALITY_METRICS_FIELDS,
            ),
            (
                "KNOWN_REMOTE_QC_METRICS_FIELDS",
                KNOWN_REMOTE_QC_METRICS_FIELDS,
            ),
        ] {
            for pair in table.windows(2) {
                assert!(
                    pair[0].0 < pair[1].0,
                    "{table_name} not strictly sorted: '{}' >= '{}'",
                    pair[0].0,
                    pair[1].0
                );
            }
        }

        let tmp =
            std::env::temp_dir().join(format!("eostage-qc-r3-contract-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        // P1-1: run_error_summary must accept String (both inline and qc_file_rel_path) and emit INSAR_PIPELINE_RUN_ERROR.
        let inline_run_err = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": {
                "run_error_summary": "MintPy step invert_network failed: singular matrix",
                "pipeline_state": "failed",
                "deramp": "linear"
            }
        }))
        .unwrap();
        let diag_inline = execute_insar_qc_diagnose(&tmp, &inline_run_err).unwrap();
        assert!(
            diag_inline["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_PIPELINE_RUN_ERROR"),
            "expected INSAR_PIPELINE_RUN_ERROR in inline diag: {diag_inline}"
        );

        std::fs::write(
            tmp.join("run_err.json"),
            serde_json::to_string(&json!({
                "run_error_summary": "HDF5 read error in velocity.h5",
                "pipeline_state": "failed"
            }))
            .unwrap(),
        )
        .unwrap();
        let file_run_err = serde_json::from_value::<Map<String, Value>>(json!({
            "qc_file_rel_path": "run_err.json"
        }))
        .unwrap();
        let diag_file = execute_insar_qc_diagnose(&tmp, &file_run_err).unwrap();
        assert!(
            diag_file["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_PIPELINE_RUN_ERROR"),
            "expected INSAR_PIPELINE_RUN_ERROR in file diag: {diag_file}"
        );

        // P1-1 negative: object run_error_summary and bool deramp must be rejected.
        let bad_run_err_obj = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": { "run_error_summary": { "msg": "boom" } }
        }))
        .unwrap();
        assert!(execute_insar_qc_diagnose(&tmp, &bad_run_err_obj).is_err());
        let bad_deramp_bool = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": { "deramp": true }
        }))
        .unwrap();
        assert!(execute_insar_qc_diagnose(&tmp, &bad_deramp_bool).is_err());

        // P1-2: Official persisted QC reports via qc_file_rel_path (positive cases).
        std::fs::write(
            tmp.join("burst_ifg_qc.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "master_burst_id": "B1",
                "secondary_burst_id": "B2",
                "platform": "S1A",
                "subswath": "IW1",
                "polarization": "VV",
                "pass_direction": "DESCENDING",
                "master_date": "20250101",
                "secondary_date": "20250113",
                "radar_wavelength_m": 0.05546576,
                "multilook": [4, 1],
                "coherence_window": [5, 5],
                "output_shape": [512, 512],
                "footprint_wgs84_bbox": [-122.5, 37.5, -122.0, 38.0],
                "temporal_baseline_days": 12.0,
                "perp_baseline_m": 45.2,
                "parallel_baseline_m": 12.0,
                "master_orbit_source": "POEORB",
                "secondary_orbit_source": "POEORB",
                "dem_source": "Copernicus",
                "dem_coverage_ratio": 0.65,
                "mean_range_offset_px": 0.1,
                "mean_azimuth_offset_px": -0.05,
                "coreg_lut_max_residual_px": 0.02,
                "warnings": [],
                "valid_pixel_ratio": 0.91,
                "mean_coherence": 0.72,
                "median_coherence": 0.75,
                "p90_coherence": 0.89,
                "goldstein_enabled": true,
                "goldstein_mean_alpha": 0.5,
                "unwrap_qc": {
                    "connected_components": 5,
                    "unwrapped_valid_ratio": 0.9,
                    "residue_count": 12,
                    "unwrap_method": "snaphu"
                },
                "esd_qc": {
                    "esd_applied": true,
                    "converged": false,
                    "esd_azimuth_offset_px": 0.02,
                    "esd_coherence": 0.85,
                    "esd_residual": 0.08,
                    "burst_count": 3
                },
                "total_elapsed_ms": 4200,
                "artifacts": []
            }))
            .unwrap(),
        )
        .unwrap();
        let burst_diag = execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "burst_ifg_qc.json" })).unwrap(),
        )
        .unwrap();
        assert!(
            burst_diag["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_ESD_CONVERGENCE_WARN"),
            "expected INSAR_ESD_CONVERGENCE_WARN from burst_ifg_qc.json: {burst_diag}"
        );
        assert!(
            burst_diag["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_UNWRAP_DISCONNECTED"),
            "expected INSAR_UNWRAP_DISCONNECTED from burst_ifg_qc.json: {burst_diag}"
        );

        std::fs::write(
            tmp.join("sbas_stack_qc.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "epoch_count": 8,
                "pair_count": 14,
                "completed_pairs": 14,
                "resumed_pairs": 0,
                "target_grid": {},
                "subswaths": ["IW1", "IW2"],
                "max_seam_residual_rad": 0.95,
                "low_overlap_warning_pairs": 2,
                "max_post_merge_rewrap_rmse_rad": 0.4,
                "esd_eligible": true,
                "esd_enabled": true,
                "esd_metadata_present": true,
                "esd_applied_pairs": 14,
                "esd_median_offset_px": 0.004,
                "esd_median_coherence": 0.81,
                "pairs": [],
                "network": {},
                "cancelled": false,
                "warnings": []
            }))
            .unwrap(),
        )
        .unwrap();
        let sbas_diag = execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "sbas_stack_qc.json" })).unwrap(),
        )
        .unwrap();
        assert!(
            sbas_diag["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_SBAS_STACK_SEAM_RESIDUAL_HIGH"),
            "expected INSAR_SBAS_STACK_SEAM_RESIDUAL_HIGH from sbas_stack_qc.json: {sbas_diag}"
        );

        std::fs::write(
            tmp.join("phase_closure_qc.json"),
            serde_json::to_string(&json!({
                "coherence_threshold": 0.5,
                "min_valid_pixels": 100,
                "closure_threshold_rad": 0.5,
                "triplets_found": 10,
                "triplets_evaluated": 8,
                "triplets_skipped_low_pixels": 2,
                "phase_closure_median_rad": 0.82,
                "max_triplet_closure_median_rad": 1.15,
                "phase_closure_valid_pixels": 500,
                "unwrapped_2pi_anomaly_triplets": 3,
                "exceeds_threshold": true,
                "worst_triplets": [],
                "bad_pair_rankings": []
            }))
            .unwrap(),
        )
        .unwrap();
        let closure_diag = execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "phase_closure_qc.json" }))
                .unwrap(),
        )
        .unwrap();
        assert!(
            closure_diag["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY"),
            "expected INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY from phase_closure_qc.json: {closure_diag}"
        );

        std::fs::write(
            tmp.join("mode_quality.json"),
            serde_json::to_string(&json!({
                "contract_version": 1,
                "verdict_id": "mq-1",
                "base_mode": "no_tropo",
                "corrected_mode": "era5",
                "comparison_scope": "full",
                "status": "WARN",
                "reasons": [{"code": "DEM_CORR_UP", "message": "DEM correlation increased"}],
                "provenance": {},
                "metrics": {
                    "dem_correlation": { "no": 0.25, "corrected": 0.61 },
                    "stable_rms": { "no": 4.2, "corrected": 5.1 }
                },
                "thresholds": {},
                "inputs": {}
            }))
            .unwrap(),
        )
        .unwrap();
        let mq_diag = execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "mode_quality.json" })).unwrap(),
        )
        .unwrap();
        assert!(
            mq_diag["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_MODE_QUALITY_VERDICT"),
            "expected INSAR_MODE_QUALITY_VERDICT from folded mode_quality.json: {mq_diag}"
        );

        // Real repo fixture `src-tauri/tests/fixtures/insar_mode_quality_pass.json` via qc_file_rel_path.
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let fixture_diag = execute_insar_qc_diagnose(
            &manifest_dir,
            &serde_json::from_value(
                json!({ "qc_file_rel_path": "tests/fixtures/insar_mode_quality_pass.json" }),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(fixture_diag["findings"].is_array(), "{fixture_diag}");

        // Real NisarGslcQcReport with streaming/seam/RSS fields.
        std::fs::write(
            tmp.join("gslc_ifg_qc.json"),
            serde_json::to_string(&json!({
                "epsg": 32610,
                "origin_m": [500000.0, 4100000.0],
                "pixel_scale_m": [10.0, -10.0],
                "overlap_ratio": 0.94,
                "wavelength_m": 0.2384,
                "frequency": "A",
                "wgs84_bbox": [-122.5, 37.5, -122.0, 38.0],
                "mintpy_pair_stem": "20250101_20250113",
                "streaming_mode": true,
                "tile_grid": [2, 2],
                "tile_size": 2048,
                "tile_overlap": 128,
                "unwrapper_backend": "snaphu",
                "seam_closure_loops_checked": 4,
                "seam_closure_residuals": 0,
                "seam_max_phase_jump_rad": 0.08,
                "tiles_resumed": 1,
                "peak_rss_mb": null,
                "warnings": []
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "gslc_ifg_qc.json" })).unwrap(),
        )
        .is_ok());

        // Real MintPy `.eostage/phase_closure_qc.json` (normal + skipped variants).
        std::fs::write(
            tmp.join("mintpy_phase_closure.json"),
            serde_json::to_string(&json!({
                "triplets_found": 6,
                "triplets_evaluated": 5,
                "phase_closure_median_rad": 0.12,
                "max_triplet_closure_median_rad": 0.24,
                "phase_closure_valid_pixels": 320,
                "unwrapped_2pi_anomaly_triplets": 0,
                "exceeds_threshold": false,
                "worst_triplets": [
                    { "epochs": ["20250101", "20250113", "20250125"], "valid_pixels": 250, "median_abs_closure_rad": 0.24 }
                ],
                "bad_pair_rankings": [],
                "unwrap_dataset": "unwrapPhase",
                "spatial_stride": 4,
                "reference_yx": [128, 256]
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "mintpy_phase_closure.json" }))
                .unwrap(),
        )
        .is_ok());

        std::fs::write(
            tmp.join("mintpy_phase_closure_skipped.json"),
            serde_json::to_string(&json!({
                "skipped": true,
                "skip_code": "NO_TRIPLETS",
                "skip_reason": "fewer than 3 connected epochs",
                "triplets_found": 0,
                "triplets_evaluated": 0,
                "phase_closure_median_rad": null,
                "max_triplet_closure_median_rad": null,
                "phase_closure_valid_pixels": 0,
                "exceeds_threshold": false,
                "worst_triplets": [],
                "bad_pair_rankings": []
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(
                json!({ "qc_file_rel_path": "mintpy_phase_closure_skipped.json" })
            )
            .unwrap(),
        )
        .is_ok());

        // Real remote `qc_summary.json` with full adapter `qc_metrics` keys + folding.
        std::fs::write(
            tmp.join("qc_summary.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "engine": "nisar_gunw",
                "run_id": "run-001",
                "slurm_job_id": "12345",
                "total_bytes": 1048576,
                "verified_files": ["velocity.h5"],
                "pullback_manifest": "qc/pullback_manifest.json",
                "mintpy_load_processor": "aria",
                "qc_metrics": {
                    "schema_version": 1,
                    "run_id": "run-001",
                    "engine": "nisar_gunw",
                    "sensor": "NISAR",
                    "unw_count": 12,
                    "cor_count": 12,
                    "paired_hyp3_count": 0,
                    "dem_export_mode": "not_applicable",
                    "similarity_count": 0,
                    "similarity_files": [],
                    "mintpy_velocity_present": true,
                    "skipped_oversized_pngs": [],
                    "acquisition_geometry": { "pass": "ASCENDING" },
                    "failure_reason": null,
                    "nisar_gunw_h5_count": 12,
                    "nisar_h5py_available": true,
                    "nisar_frequency": "A",
                    "nisar_gunw_layers_present": { "unwrappedPhase": true },
                    "median_ionosphere_uncertainty_rad": 0.14,
                    "earthscope_iono_uncertainty_warning": false,
                    "range_banding_score": 1.1,
                    "range_banding_detected": false,
                    "dem_coverage_ratio": 0.65,
                    "status": "ok"
                },
                "qc_warnings": ["iono check ok"]
            }))
            .unwrap(),
        )
        .unwrap();
        let qcs_diag = execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "qc_summary.json" })).unwrap(),
        )
        .unwrap();
        assert!(
            qcs_diag["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_DEM_LOW_COVERAGE"),
            "expected folded qc_summary.json qc_metrics to trigger INSAR_DEM_LOW_COVERAGE: {qcs_diag}"
        );

        // And flattened mode_quality_* payload (as produced by inspect_qc) triggers INSAR_MODE_QUALITY_VERDICT.
        let mq_flat_diag = execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({
                "metrics": {
                    "mode_quality_status": "WARN",
                    "corrected_mode": "era5",
                    "mode_quality_metrics": {
                        "dem_correlation": { "no": 0.25, "corrected": 0.61 }
                    },
                    "mode_quality_reasons": [
                        { "code": "DEM_CORR_UP", "message": "DEM correlation increased" }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            mq_flat_diag["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_MODE_QUALITY_VERDICT"),
            "expected INSAR_MODE_QUALITY_VERDICT from flattened mode_quality payload: {mq_flat_diag}"
        );

        // P1-2 negative: typo inside mode_quality.json metrics or qc_summary.json qc_metrics must be rejected.
        std::fs::write(
            tmp.join("mode_quality_typo.json"),
            serde_json::to_string(&json!({
                "contract_version": 1,
                "status": "ok",
                "metrics": { "dem_cov_ratio": 0.5 }
            }))
            .unwrap(),
        )
        .unwrap();
        let mq_typo_err = execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "mode_quality_typo.json" }))
                .unwrap(),
        )
        .unwrap_err();
        assert!(mq_typo_err.contains("dem_cov_ratio"), "{mq_typo_err}");

        std::fs::write(
            tmp.join("qc_summary_typo.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "engine": "remote_slurm",
                "qc_metrics": { "dem_cov_ratio": 0.5 }
            }))
            .unwrap(),
        )
        .unwrap();
        let qcs_typo_err = execute_insar_qc_diagnose(
            &tmp,
            &serde_json::from_value(json!({ "qc_file_rel_path": "qc_summary_typo.json" })).unwrap(),
        )
        .unwrap_err();
        assert!(qcs_typo_err.contains("dem_cov_ratio"), "{qcs_typo_err}");

        // P1-3: NonNegativeInt count fields must reject negatives and floats.
        for (field, bad_val) in [
            ("num_components", json!(-1)),
            ("num_components", json!(1.5)),
            ("pair_count", json!(-2)),
            ("k_nearest", json!(2.5)),
            ("triplets_evaluated", json!(-1)),
            ("multilook_range", json!(4.5)),
        ] {
            let bad_count = serde_json::from_value::<Map<String, Value>>(json!({
                "metrics": { field: bad_val }
            }))
            .unwrap();
            let err = execute_insar_qc_diagnose(&tmp, &bad_count).unwrap_err();
            assert!(err.contains(field), "field={field}: {err}");
            assert!(err.contains("non-negative integer"), "field={field}: {err}");
        }

        // P1-3: Nested sub-objects must reject unknown sub-keys and wrong sub-value types.
        let esd_unknown_subkey = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": { "esd_qc": { "bogus_field": 1 } }
        }))
        .unwrap();
        let err = execute_insar_qc_diagnose(&tmp, &esd_unknown_subkey).unwrap_err();
        assert!(err.contains("bogus_field"), "{err}");

        let esd_bad_subtype = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": { "esd_qc": { "converged": "yes" } }
        }))
        .unwrap();
        let err = execute_insar_qc_diagnose(&tmp, &esd_bad_subtype).unwrap_err();
        assert!(err.contains("esd_qc.converged"), "{err}");

        // P2: Legacy top-level numeric alias `residual_px` must remain accepted, while pure sub-object-only keys are rejected.
        let top_residual_px = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": { "residual_px": 0.08 }
        }))
        .unwrap();
        assert!(execute_insar_qc_diagnose(&tmp, &top_residual_px).is_ok());
        for removed_key in ["pair_id", "no", "corrected"] {
            let bad_top = serde_json::from_value::<Map<String, Value>>(json!({
                "metrics": { removed_key: 1.0 }
            }))
            .unwrap();
            assert!(
                execute_insar_qc_diagnose(&tmp, &bad_top).is_err(),
                "top-level '{removed_key}' should be rejected"
            );
        }

        // P1-2 (R4/R5): worst_triplets element validation (top-level, nested phase_closure_qc, and qc_summary.json qc_metrics).
        for bad_elem in [
            json!("not_an_object"),
            json!({ "valid_pixels": null }),
            json!({ "valid_pixels": -5 }),
            json!({ "valid_pixels": 12.5 }),
            json!({ "valid_pixels": "200" }),
        ] {
            let bad_top_wt = serde_json::from_value::<Map<String, Value>>(json!({
                "metrics": { "worst_triplets": [bad_elem.clone()] }
            }))
            .unwrap();
            assert!(
                execute_insar_qc_diagnose(&tmp, &bad_top_wt).is_err(),
                "top-level worst_triplets element {bad_elem} should be rejected"
            );
            let bad_nested_wt = serde_json::from_value::<Map<String, Value>>(json!({
                "metrics": { "phase_closure_qc": { "worst_triplets": [bad_elem.clone()] } }
            }))
            .unwrap();
            assert!(
                execute_insar_qc_diagnose(&tmp, &bad_nested_wt).is_err(),
                "nested worst_triplets element {bad_elem} should be rejected"
            );
        }
        // R5 P1: qc_summary.json -> qc_metrics.phase_closure_qc.worst_triplets must enforce identical recursive validation.
        for (fname, bad_vp) in [
            ("qc_summary_bad_wt_neg.json", json!(-5)),
            ("qc_summary_bad_wt_str.json", json!("bad")),
        ] {
            std::fs::write(
                tmp.join(fname),
                serde_json::to_string(&json!({
                    "schema_version": 1,
                    "engine": "remote_slurm",
                    "qc_metrics": {
                        "phase_closure_qc": {
                            "worst_triplets": [{ "valid_pixels": bad_vp }]
                        }
                    }
                }))
                .unwrap(),
            )
            .unwrap();
            let err = execute_insar_qc_diagnose(
                &tmp,
                &serde_json::from_value(json!({ "qc_file_rel_path": fname })).unwrap(),
            )
            .unwrap_err();
            assert!(
                err.contains("qc_metrics.phase_closure_qc.worst_triplets[0].valid_pixels"),
                "{fname}: {err}"
            );
        }
        let valid_high_wt = serde_json::from_value::<Map<String, Value>>(json!({
            "metrics": {
                "worst_triplets": [
                    {
                        "epochs": ["20250101", "20250113", "20250125"],
                        "valid_pixels": 300,
                        "median_abs_closure_rad": 1.25
                    }
                ]
            }
        }))
        .unwrap();
        let wt_diag = execute_insar_qc_diagnose(&tmp, &valid_high_wt).unwrap();
        assert!(
            wt_diag["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY"),
            "expected INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY from valid high worst_triplets: {wt_diag}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
