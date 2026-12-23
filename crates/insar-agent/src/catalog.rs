use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use thiserror::Error;

mod generated {
    include!("generated_catalog.rs");
}

pub const CAPABILITY_EXECUTION_MODES: &[&str] = generated::CAPABILITY_EXECUTION_MODES;
pub const RESERVED_REDIRECT_TARGETS: &[&str] = generated::RESERVED_REDIRECT_TARGETS;
/// Tools the host exposes beside the command catalog (host-synthesized tools,
/// desktop extension tools, and the dynamic `mcp__*` connectors).
pub const RUNTIME_TOOL_IDS: &[&str] = generated::RUNTIME_TOOL_IDS;

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    pub schema_version: u32,
    pub catalog_id: String,
    pub tools: Vec<Tool>,
    pub runtime_tools: Vec<RuntimeTool>,
    pub remote_mcp_default_boundaries: CapabilityBoundaries,
}

/// A tool with no command row in the catalog that the host still offers the
/// model; it declares only its negative capability boundaries.
#[derive(Debug, Clone, Deserialize)]
pub struct RuntimeTool {
    pub tool_id: String,
    pub capability_boundaries: CapabilityBoundaries,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    SyncRead,
    AsyncJob,
    LocalInspect,
    RemoteMcp,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NotSupportedScenario {
    pub scenario: String,
    pub redirect_to: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// Machine-readable scenario code a runtime guardrail enforces. The
    /// guardrail reads its scenario text and redirect target from here, so the
    /// declaration stays the single source of truth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CapabilityBoundaries {
    pub execution_mode: ExecutionMode,
    pub requires_credentials: Vec<String>,
    pub not_supported: Vec<NotSupportedScenario>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Tool {
    pub tool_id: String,
    pub version: u32,
    pub description: String,
    pub target_command: String,
    pub input_ref: String,
    pub output_ref: String,
    pub job: String,
    pub effect: String,
    pub confirmation: String,
    pub evidence: Vec<String>,
    pub redaction: Vec<String>,
    pub deterministic: bool,
    pub page_limit: Option<u32>,
    pub capability_boundaries: CapabilityBoundaries,
}

impl Tool {
    /// Assembles the LLM-facing tool description deterministically, appending
    /// standardized `DO NOT USE FOR: <scenario> -> use <redirect_to>` clauses
    /// for every declared negative capability boundary.
    pub fn llm_description(&self) -> String {
        assemble_tool_description(self)
    }
}

pub fn assemble_tool_description(tool: &Tool) -> String {
    append_boundaries(tool.description.trim(), &tool.capability_boundaries)
}

/// Appends the `DO NOT USE FOR: <scenario> -> use <redirect_to>` clauses of a
/// declared boundary set to a base description.
pub fn append_boundaries(base: &str, boundaries: &CapabilityBoundaries) -> String {
    let mut assembled = base.trim().to_owned();
    for entry in &boundaries.not_supported {
        let scenario = entry.scenario.trim();
        let redirect_to = entry.redirect_to.trim();
        if !scenario.is_empty() && !redirect_to.is_empty() {
            assembled.push_str("\nDO NOT USE FOR: ");
            assembled.push_str(scenario);
            assembled.push_str(" -> use ");
            assembled.push_str(redirect_to);
        }
    }
    assembled
}

/// Declared capability boundaries of any model-facing tool: a catalog tool,
/// a runtime tool (host-synthesized or desktop extension), or the default
/// policy for a dynamic `mcp__*` connector tool.
pub fn capability_boundaries(tool_id: &str) -> Option<CapabilityBoundaries> {
    let catalog = catalog();
    if let Some(tool) = catalog.tools.into_iter().find(|t| t.tool_id == tool_id) {
        return Some(tool.capability_boundaries);
    }
    if let Some(tool) = catalog
        .runtime_tools
        .into_iter()
        .find(|t| t.tool_id == tool_id)
    {
        return Some(tool.capability_boundaries);
    }
    if tool_id.starts_with("mcp__") {
        return Some(catalog.remote_mcp_default_boundaries);
    }
    None
}

/// The boundary entry a runtime guardrail enforces, by its scenario code.
/// `None` means the tool declares no such boundary and the guardrail stays
/// silent for it.
pub fn boundary_scenario(tool_id: &str, code: &str) -> Option<NotSupportedScenario> {
    capability_boundaries(tool_id)?
        .not_supported
        .into_iter()
        .find(|entry| entry.code.as_deref() == Some(code))
}

/// Description of a runtime/extension tool with its declared negative
/// boundaries appended, so the model sees what the registration comment would
/// otherwise hide. `mcp__*` tools use the default remote MCP policy.
pub fn runtime_llm_description(tool_id: &str, base_description: &str) -> String {
    match capability_boundaries(tool_id) {
        Some(boundaries) => append_boundaries(base_description, &boundaries),
        None => base_description.trim().to_owned(),
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CatalogError {
    #[error("invalid agent tool catalog: {0}")]
    Invalid(String),
    #[error("agent tool not registered: {0}")]
    UnknownTool(String),
}

// These command symbols are the only Tauri entry points admitted in A1a; their
// command registration is checked against src-tauri/src/lib.rs in catalog tests.
const REGISTERED_READ_COMMANDS: &[&str] = &[
    "application_service_readiness",
    "application_provider_capabilities",
    "application_working_aoi",
    "application_admin_boundary_search",
    "application_workbench_page",
    "application_download_task_page",
    "application_download_task_event_page",
    "credential_status",
    "application_list_sources",
    "application_account_session_statuses",
    "application_task_overview",
    "application_batch_page",
    "application_search_progress",
    "application_gis_raster_inspect",
    "application_coordinate_convert",
    "application_scan_local_directory",
];
// Provider requests or disclosed workspace mutations: disclosed per plan, never silent.
const REGISTERED_DISCLOSE_COMMANDS: &[&str] =
    &["application_search_start", "application_set_working_aoi"];
const REGISTERED_WRITE_COMMANDS: &[&str] = &[
    "application_update_download_task",
    "application_create_task",
    "application_task_action",
    "application_export_local_table",
    "application_write_local_document",
    "application_export_spatial_vector",
];
const REJECTED_COMMANDS: &[&str] = &[
    "credential_reveal",
    "credential_read_for_edit",
    "credential_earthdata_auth",
    "credential_bhoonidhi_auth",
    "application_cdse_login",
    "application_usgs_login",
    "application_cdse_logout",
    "application_usgs_logout",
    "acceptance_bhoonidhi_auth_generation",
    "acceptance_bhoonidhi_auth_revoke_once",
];

pub fn catalog() -> Catalog {
    serde_json::from_str(include_str!(
        "../../../contracts/v3/agent-tool-catalog.v1.json"
    ))
    .expect("embedded catalog is valid")
}

pub fn validate(catalog: &Catalog) -> Result<(), CatalogError> {
    if catalog.schema_version != 1 || catalog.catalog_id != "eostage.agent-tools.v1" {
        return Err(CatalogError::Invalid("version".into()));
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for tool in &catalog.tools {
        if !seen.insert(tool.tool_id.as_str())
            || tool.version == 0
            || tool.description.is_empty()
            || tool.job.is_empty()
            || tool.evidence.is_empty()
            || tool.input_ref.is_empty()
            || tool.output_ref.is_empty()
            || tool.tool_id.trim() != tool.tool_id
        {
            return Err(CatalogError::Invalid(tool.tool_id.clone()));
        }
        if REJECTED_COMMANDS.contains(&tool.target_command.as_str())
            || tool.target_command.starts_with("credential_save_")
            || tool.target_command.starts_with("credential_clear_")
            || tool.target_command.starts_with("ui_smoke_")
            || !(REGISTERED_READ_COMMANDS.contains(&tool.target_command.as_str())
                || REGISTERED_DISCLOSE_COMMANDS.contains(&tool.target_command.as_str())
                || REGISTERED_WRITE_COMMANDS.contains(&tool.target_command.as_str()))
        {
            return Err(CatalogError::Invalid(tool.target_command.clone()));
        }
        let write = matches!(tool.effect.as_str(), "commit" | "external_write");
        let valid_tier = if write {
            tool.confirmation == "plan_confirm"
                && REGISTERED_WRITE_COMMANDS.contains(&tool.target_command.as_str())
        } else if tool.effect == "read_external" {
            tool.confirmation == "disclose"
                && REGISTERED_DISCLOSE_COMMANDS.contains(&tool.target_command.as_str())
        } else {
            tool.effect == "read"
                && tool.confirmation == "none"
                && REGISTERED_READ_COMMANDS.contains(&tool.target_command.as_str())
        };
        if !valid_tier
            || (tool.target_command == "application_update_download_task"
                && tool.tool_id != "update_download_task")
        {
            return Err(CatalogError::Invalid(tool.tool_id.clone()));
        }
        if matches!(
            tool.tool_id.as_str(),
            "credential_readiness" | "account_readiness"
        ) && (tool.redaction != ["credential_category"]
            || tool.output_ref != "AgentCredentialCategoryOutput")
        {
            return Err(CatalogError::Invalid("credential projection".into()));
        }
    }
    let runtime_ids: HashSet<&str> = catalog
        .runtime_tools
        .iter()
        .map(|tool| tool.tool_id.as_str())
        .collect();
    if runtime_ids.len() != catalog.runtime_tools.len() {
        return Err(CatalogError::Invalid("duplicate runtime tool".into()));
    }
    // Catalog tools' boundaries are checked once every tool id is known.
    for tool in &catalog.tools {
        if !validate_boundaries(
            tool.tool_id.as_str(),
            &tool.capability_boundaries,
            &seen,
            &runtime_ids,
        ) {
            return Err(CatalogError::Invalid(tool.tool_id.clone()));
        }
    }
    for tool in &catalog.runtime_tools {
        if seen.contains(tool.tool_id.as_str())
            || !valid_tool_id(&tool.tool_id)
            || !validate_boundaries(
                &tool.tool_id,
                &tool.capability_boundaries,
                &seen,
                &runtime_ids,
            )
        {
            return Err(CatalogError::Invalid(tool.tool_id.clone()));
        }
    }
    if !validate_boundaries(
        "remote_mcp_default_boundaries",
        &catalog.remote_mcp_default_boundaries,
        &seen,
        &runtime_ids,
    ) {
        return Err(CatalogError::Invalid(
            "remote_mcp_default_boundaries".into(),
        ));
    }
    let mut known_runtime: Vec<&str> = runtime_ids.into_iter().collect();
    known_runtime.sort_unstable();
    let mut generated_runtime: Vec<&str> = generated::RUNTIME_TOOL_IDS.to_vec();
    generated_runtime.sort_unstable();
    if known_runtime != generated_runtime {
        return Err(CatalogError::Invalid("generated binding drift".into()));
    }
    if seen.len() != generated::TOOL_IDS.len()
        || !generated::TOOL_IDS.iter().all(|id| seen.contains(*id))
    {
        return Err(CatalogError::Invalid("generated binding drift".into()));
    }
    Ok(())
}

fn valid_tool_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A credential token is a lowercase snake_case key; anything else (for
/// example `cdse=secret`) would smuggle a value into a status field.
fn valid_credential_token(token: &str) -> bool {
    let mut chars = token.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Validates one boundary set against the known catalog and runtime tools.
/// A redirect must name a real tool or a reserved keyword, and a tool may
/// never redirect to itself (that is a model guidance loop).
fn validate_boundaries(
    tool_id: &str,
    boundaries: &CapabilityBoundaries,
    catalog_ids: &HashSet<&str>,
    runtime_ids: &HashSet<&str>,
) -> bool {
    if !CAPABILITY_EXECUTION_MODES.iter().any(|mode| {
        serde_json::to_value(boundaries.execution_mode)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .is_some_and(|value| value == *mode)
    }) {
        return false;
    }
    if boundaries
        .requires_credentials
        .iter()
        .any(|key| !valid_credential_token(key))
    {
        return false;
    }
    let mut codes: HashSet<&str> = HashSet::new();
    for entry in &boundaries.not_supported {
        if entry.scenario.trim().is_empty() || entry.redirect_to.trim().is_empty() {
            return false;
        }
        if let Some(reason) = &entry.reason {
            if reason.trim().is_empty() {
                return false;
            }
        }
        let target = entry.redirect_to.as_str();
        if target == tool_id
            || !(catalog_ids.contains(target)
                || runtime_ids.contains(target)
                || RESERVED_REDIRECT_TARGETS.contains(&target))
        {
            return false;
        }
        if let Some(code) = &entry.code {
            let mut chars = code.chars();
            let shape_ok = chars.next().is_some_and(|c| c.is_ascii_uppercase())
                && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if !shape_ok || !codes.insert(code.as_str()) {
                return false;
            }
        }
    }
    true
}

pub fn resolve(id: &str) -> Result<Tool, CatalogError> {
    let catalog = catalog();
    validate(&catalog)?;
    catalog
        .tools
        .into_iter()
        .find(|tool| tool.tool_id == id)
        .ok_or_else(|| CatalogError::UnknownTool(id.into()))
}

/// Projects existing desktop credential status to categories only. Never pass
/// its original object, masked identities, or empty edit fields to a model/MCP.
pub fn credential_categories(raw: &Value) -> Value {
    let mut output = serde_json::Map::new();
    for provider in [
        "cdse",
        "usgs",
        "earthdata",
        "bhoonidhi",
        "opentopography",
        "gacos",
    ] {
        let state = raw.get(provider).and_then(Value::as_str).unwrap_or("");
        output.insert(
            provider.to_owned(),
            json!(if state.is_empty()
                || matches!(state, "none" | "failed" | "incomplete" | "unavailable")
            {
                "failed"
            } else {
                "ready"
            }),
        );
    }
    Value::Object(output)
}
