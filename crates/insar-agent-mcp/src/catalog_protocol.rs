//! Catalog-first progressive MCP discovery protocol (`catalog -> schema -> execute -> job -> read_result`).
//!
//! Reduces prompt schema bloat by advertising a compact paginated catalog,
//! fetching full parameter schemas on demand, validating arguments before
//! execution, dispatching sync or async session-scoped jobs with `*_result`
//! handle chaining, and wrapping any existing [`McpClient`] via
//! [`LegacyMcpCatalogAdapter`] with zero breaking changes.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use insar_agent_model::{ErrorKind, ModelError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::output_confinement::{
    resolve_confined_output_path, validate_output_name, ConfinedOutputTarget,
};
use crate::recoverable_error::{McpErrorCode, StructuredMcpError};
use crate::session_jobs::{
    parse_read_result_request, JobAction, JobResultPayload, JobSnapshot, JobStatus,
    ReadResultRequest, ReadResultResponse, ResolvedResultHandle, SessionId, SessionJobRegistry,
};
use crate::{McpClient, RemoteTool};

/// Capability profile identifier for the catalog-first protocol.
pub const CAPABILITY_PROFILE_CATALOG_V1: &str = "eostage.catalog.v1";

pub const META_TOOL_CATALOG: &str = "catalog";
pub const META_TOOL_SCHEMA: &str = "schema";
pub const META_TOOL_EXECUTE: &str = "execute";
pub const META_TOOL_JOB: &str = "job";
pub const META_TOOL_READ_RESULT: &str = "read_result";

pub const DEFAULT_CATALOG_LIMIT: usize = 20;
pub const MAX_CATALOG_LIMIT: usize = 100;
pub const DEFAULT_POLL_AFTER_MS: u64 = 500;
const MAX_SCHEMA_VALIDATION_DEPTH: usize = 16;

/// Execution mode advertised by a catalog tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    SyncRead,
    AsyncJob,
}

/// Risk/approval tier advertised by a catalog tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogToolTier {
    Read,
    Disclose,
    Confirm,
}

/// Output filename confinement rules declared by a disk-writing tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputConfinementSpec {
    pub requires_output_name: bool,
    #[serde(default)]
    pub allowed_extensions: Vec<String>,
}

/// Compact summary item returned by `catalog` (excludes full parameter schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogToolSummary {
    pub tool_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<String>,
    pub title: String,
    pub group: String,
    pub execution_mode: ExecutionMode,
    pub tier: CatalogToolTier,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepts_result_handles: Vec<String>,
    #[serde(default)]
    pub produces_result_handle: bool,
    pub summary: String,
}

/// Request payload for the `catalog` meta-tool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogRequest {
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default, alias = "category")]
    pub group: Option<String>,
    #[serde(default)]
    pub pack_id: Option<String>,
    #[serde(default)]
    pub execution_mode: Option<ExecutionMode>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Paginated response payload for the `catalog` meta-tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogResponse {
    pub ok: bool,
    pub catalog_revision: u64,
    pub items: Vec<CatalogToolSummary>,
    pub next_cursor: Option<String>,
    pub total_matched: usize,
}

/// Request payload for the `schema` meta-tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemaRequest {
    pub tool_id: String,
}

/// Full tool schema returned on demand by the `schema` meta-tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogToolSchema {
    pub ok: bool,
    pub tool_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<String>,
    pub title: String,
    pub group: String,
    pub version: String,
    pub execution_mode: ExecutionMode,
    pub tier: CatalogToolTier,
    #[serde(default)]
    pub required_permissions: Vec<String>,
    #[serde(default)]
    pub result_handle_params: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_confinement: Option<OutputConfinementSpec>,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    pub summary: String,
}

impl CatalogToolSchema {
    pub fn to_summary(&self) -> CatalogToolSummary {
        CatalogToolSummary {
            tool_id: self.tool_id.clone(),
            pack_id: self.pack_id.clone(),
            title: self.title.clone(),
            group: self.group.clone(),
            execution_mode: self.execution_mode,
            tier: self.tier,
            required_permissions: self.required_permissions.clone(),
            accepts_result_handles: self.result_handle_params.clone(),
            produces_result_handle: self.execution_mode == ExecutionMode::AsyncJob
                || self.output_confinement.is_some(),
            summary: self.summary.clone(),
        }
    }
}

/// Request payload for the `execute` meta-tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecuteRequest {
    pub tool_id: String,
    #[serde(default = "empty_json_object")]
    pub params: Value,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

fn empty_json_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// Response payload for the `execute` meta-tool (sync result or async `job_id`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecuteResponse {
    pub ok: bool,
    pub status: JobStatus,
    pub tool_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_after_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<JobResultPayload>,
}

/// Request payload for the `job` meta-tool (`action: status | result | cancel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRequest {
    pub job_id: String,
    #[serde(default)]
    pub action: JobAction,
}

/// Additive catalog-first MCP client trait preserving 100% backward
/// compatibility with [`McpClient`].
pub trait CatalogMcpClient: McpClient {
    fn catalog<'a>(
        &'a self,
        request: &'a CatalogRequest,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<CatalogResponse, StructuredMcpError>> + Send + 'a>>;

    fn schema<'a>(
        &'a self,
        tool_id: &'a str,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<CatalogToolSchema, StructuredMcpError>> + Send + 'a>>;

    fn execute<'a>(
        &'a self,
        session_id: &'a SessionId,
        request: &'a ExecuteRequest,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<ExecuteResponse, StructuredMcpError>> + Send + 'a>>;

    fn job<'a>(
        &'a self,
        session_id: &'a SessionId,
        request: &'a JobRequest,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<JobSnapshot, StructuredMcpError>> + Send + 'a>>;

    fn read_result<'a>(
        &'a self,
        session_id: &'a SessionId,
        request: &'a ReadResultRequest,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<ReadResultResponse, StructuredMcpError>> + Send + 'a>>;
}

/// Execution context passed to registered local/in-process catalog handlers.
#[derive(Debug, Clone)]
pub struct ToolExecutionContext {
    pub session_id: SessionId,
    pub tool_id: String,
    pub params: Value,
    pub resolved_handles: BTreeMap<String, ResolvedResultHandle>,
    pub confined_output: Option<ConfinedOutputTarget>,
    pub cancel: CancellationToken,
}

/// Output produced by a catalog tool handler.
#[derive(Debug, Clone)]
pub enum ToolExecutionOutput {
    File {
        target: ConfinedOutputTarget,
        media_type: String,
        summary: Option<Value>,
    },
    Value {
        label: String,
        media_type: String,
        value: Value,
        summary: Option<Value>,
    },
}

pub type CatalogToolHandler = Arc<
    dyn Fn(
            ToolExecutionContext,
        )
            -> Pin<Box<dyn Future<Output = Result<ToolExecutionOutput, StructuredMcpError>> + Send>>
        + Send
        + Sync,
>;

struct RegisteredCatalogTool {
    schema: CatalogToolSchema,
    handler: CatalogToolHandler,
    async_timeout: Duration,
}

/// Catalog-first local dispatcher supporting sync reads, async jobs,
/// `*_result` handle chaining, and confined output creation.
pub struct CatalogDispatcher {
    catalog_revision: u64,
    tools: BTreeMap<String, RegisteredCatalogTool>,
    jobs: Arc<SessionJobRegistry>,
    session_output_root: Option<PathBuf>,
}

impl CatalogDispatcher {
    pub fn new(
        catalog_revision: u64,
        jobs: Arc<SessionJobRegistry>,
        session_output_root: Option<PathBuf>,
    ) -> Self {
        Self {
            catalog_revision,
            tools: BTreeMap::new(),
            jobs,
            session_output_root,
        }
    }

    pub fn jobs(&self) -> &Arc<SessionJobRegistry> {
        &self.jobs
    }

    /// Registers a tool schema and its async/sync handler.
    pub fn register_tool(
        &mut self,
        schema: CatalogToolSchema,
        async_timeout: Duration,
        handler: CatalogToolHandler,
    ) {
        self.tools.insert(
            schema.tool_id.clone(),
            RegisteredCatalogTool {
                schema,
                handler,
                async_timeout,
            },
        );
    }

    /// Lists compact tool summaries filtered and paginated according to `request`.
    pub fn catalog(&self, request: &CatalogRequest) -> Result<CatalogResponse, StructuredMcpError> {
        let summaries: Vec<CatalogToolSummary> = self
            .tools
            .values()
            .map(|entry| entry.schema.to_summary())
            .collect();
        paginate_catalog(self.catalog_revision, &summaries, request)
    }

    /// Returns full parameter schema for `tool_id`, or `unknown_tool`
    /// (`recoverable: true`, `suggested_tool: "catalog"`).
    pub fn schema(&self, tool_id: &str) -> Result<CatalogToolSchema, StructuredMcpError> {
        self.tools
            .get(tool_id)
            .map(|entry| entry.schema.clone())
            .ok_or_else(|| StructuredMcpError::unknown_tool(tool_id))
    }

    /// Validates parameters, resolves `*_result` handles, verifies output
    /// confinement, and runs either a sync read or an async background job.
    pub async fn execute(
        &self,
        session_id: &SessionId,
        request: &ExecuteRequest,
        cancel: &CancellationToken,
    ) -> Result<ExecuteResponse, StructuredMcpError> {
        if cancel.is_cancelled() {
            return Err(StructuredMcpError::new(
                McpErrorCode::JobCancelled,
                "Execution was cancelled before dispatch.",
            ));
        }

        let entry = self
            .tools
            .get(&request.tool_id)
            .ok_or_else(|| StructuredMcpError::unknown_tool(&request.tool_id))?;

        validate_params_against_schema(&entry.schema.input_schema, &request.params)?;

        if !crate::is_safe_boundary_value(&request.params, true, true, false) {
            return Err(StructuredMcpError::permission_denied(
                "Tool parameters failed MCP boundary safety validation.",
            ));
        }

        let confined_output = prepare_confined_output(
            self.session_output_root.as_deref(),
            entry.schema.output_confinement.as_ref(),
            &request.params,
        )?;

        let resolved_handles = self.jobs.resolve_result_handles(
            session_id,
            &request.params,
            &entry.schema.result_handle_params,
        )?;

        match entry.schema.execution_mode {
            ExecutionMode::SyncRead => {
                let ctx = ToolExecutionContext {
                    session_id: session_id.clone(),
                    tool_id: entry.schema.tool_id.clone(),
                    params: request.params.clone(),
                    resolved_handles,
                    confined_output,
                    cancel: cancel.clone(),
                };
                let output = tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        return Err(StructuredMcpError::new(
                            McpErrorCode::JobCancelled,
                            "Synchronous tool execution cancelled.",
                        ));
                    }
                    res = (entry.handler)(ctx) => res?,
                };
                self.finalize_sync_output(session_id, &entry.schema.tool_id, output)
            }
            ExecutionMode::AsyncJob => {
                let created_job = self.jobs.create_job(
                    session_id,
                    &entry.schema.tool_id,
                    request.idempotency_key.as_deref(),
                )?;
                let job_id = created_job.job_id;
                let job_cancel = created_job.cancel;
                if !created_job.created {
                    let existing_snap =
                        self.jobs
                            .query_job(session_id, &job_id, JobAction::Status)?;
                    return Ok(ExecuteResponse {
                        ok: true,
                        status: existing_snap.status,
                        tool_id: entry.schema.tool_id.clone(),
                        job_id: Some(job_id),
                        poll_after_ms: Some(DEFAULT_POLL_AFTER_MS),
                        output: None,
                        result: existing_snap.result,
                    });
                }

                let handler = Arc::clone(&entry.handler);
                let jobs = Arc::clone(&self.jobs);
                let sid = session_id.clone();
                let jid = job_id.clone();
                let tid = entry.schema.tool_id.clone();
                let timeout = entry.async_timeout;
                let ctx = ToolExecutionContext {
                    session_id: session_id.clone(),
                    tool_id: tid.clone(),
                    params: request.params.clone(),
                    resolved_handles,
                    confined_output,
                    cancel: job_cancel.clone(),
                };

                tokio::spawn(async move {
                    let _ = jobs.mark_running(&sid, &jid, 10);
                    let run_result = tokio::select! {
                        biased;
                        () = job_cancel.cancelled() => Err(StructuredMcpError::job_cancelled(&jid)),
                        timed = tokio::time::timeout(timeout, handler(ctx)) => {
                            match timed {
                                Ok(res) => res,
                                Err(_) => {
                                    job_cancel.cancel();
                                    Err(StructuredMcpError::job_timeout(&jid))
                                }
                            }
                        }
                    };
                    match run_result {
                        Ok(ToolExecutionOutput::File {
                            target,
                            media_type,
                            summary,
                        }) => {
                            if let Err(err) = jobs
                                .complete_job_with_file(&sid, &jid, &target, media_type, summary)
                            {
                                let _ = jobs.fail_job(&sid, &jid, err);
                            }
                        }
                        Ok(ToolExecutionOutput::Value {
                            label,
                            media_type,
                            value,
                            summary,
                        }) => {
                            if let Err(err) = jobs.complete_job_with_value(
                                &sid, &jid, &label, media_type, value, summary,
                            ) {
                                let _ = jobs.fail_job(&sid, &jid, err);
                            }
                        }
                        Err(err) => {
                            let _ = jobs.fail_job(&sid, &jid, err);
                        }
                    }
                });

                Ok(ExecuteResponse {
                    ok: true,
                    status: JobStatus::Queued,
                    tool_id: entry.schema.tool_id.clone(),
                    job_id: Some(job_id),
                    poll_after_ms: Some(DEFAULT_POLL_AFTER_MS),
                    output: None,
                    result: None,
                })
            }
        }
    }

    /// Queries or cancels a session-owned async job.
    pub fn job(
        &self,
        session_id: &SessionId,
        request: &JobRequest,
    ) -> Result<JobSnapshot, StructuredMcpError> {
        self.jobs
            .query_job(session_id, &request.job_id, request.action)
    }

    /// Reads bounded, integrity-verified content strictly by session-scoped `result_id`.
    pub fn read_result(
        &self,
        session_id: &SessionId,
        request: &ReadResultRequest,
    ) -> Result<ReadResultResponse, StructuredMcpError> {
        self.jobs.read_result(session_id, request)
    }

    /// Routes raw JSON calls to the 5 catalog-first meta-tools (`catalog`,
    /// `schema`, `execute`, `job`, `read_result` and their `eostage_*` aliases).
    pub async fn dispatch_meta_tool(
        &self,
        session_id: &SessionId,
        meta_tool: &str,
        arguments: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, StructuredMcpError> {
        match normalize_meta_tool_name(meta_tool) {
            Some(META_TOOL_CATALOG) => {
                let req = parse_catalog_request(arguments)?;
                let resp = self.catalog(&req)?;
                serialize_response(&resp)
            }
            Some(META_TOOL_SCHEMA) => {
                let req = parse_schema_request(arguments)?;
                let resp = self.schema(&req.tool_id)?;
                serialize_response(&resp)
            }
            Some(META_TOOL_EXECUTE) => {
                let req = parse_execute_request(arguments)?;
                let resp = self.execute(session_id, &req, cancel).await?;
                serialize_response(&resp)
            }
            Some(META_TOOL_JOB) => {
                let req = parse_job_request(arguments)?;
                let resp = self.job(session_id, &req)?;
                serialize_response(&resp)
            }
            Some(META_TOOL_READ_RESULT) => {
                let req = parse_read_result_request(arguments)?;
                let resp = self.read_result(session_id, &req)?;
                serialize_response(&resp)
            }
            _ => Err(StructuredMcpError::unknown_tool(meta_tool)),
        }
    }

    fn finalize_sync_output(
        &self,
        session_id: &SessionId,
        tool_id: &str,
        output: ToolExecutionOutput,
    ) -> Result<ExecuteResponse, StructuredMcpError> {
        match output {
            ToolExecutionOutput::File {
                target,
                media_type,
                summary,
            } => {
                let result = self
                    .jobs
                    .register_file_result(session_id, &target, media_type, summary)?;
                Ok(ExecuteResponse {
                    ok: true,
                    status: JobStatus::Succeeded,
                    tool_id: tool_id.to_owned(),
                    job_id: None,
                    poll_after_ms: None,
                    output: None,
                    result: Some(result),
                })
            }
            ToolExecutionOutput::Value {
                label,
                media_type,
                value,
                summary,
            } => {
                let scrubbed = crate::scrub_boundary_result_value(&value)?;
                let result = self.jobs.register_value_result(
                    session_id,
                    &label,
                    media_type,
                    scrubbed.clone(),
                    summary,
                )?;
                Ok(ExecuteResponse {
                    ok: true,
                    status: JobStatus::Succeeded,
                    tool_id: tool_id.to_owned(),
                    job_id: None,
                    poll_after_ms: None,
                    output: Some(scrubbed),
                    result: Some(result),
                })
            }
        }
    }
}

/// Wraps any legacy flat [`McpClient`] into the catalog-first [`CatalogMcpClient`]
/// protocol while keeping [`McpClient`] behavior 100% backward compatible.
pub struct LegacyMcpCatalogAdapter<C> {
    inner: C,
    group: String,
    pack_id: Option<String>,
    allowed_tools: Option<HashSet<String>>,
    jobs: Arc<SessionJobRegistry>,
    cached_tools: RwLock<Option<(u64, Vec<RemoteTool>)>>,
}

impl<C: McpClient> LegacyMcpCatalogAdapter<C> {
    pub fn new(inner: C) -> Self {
        Self {
            inner,
            group: "legacy_mcp".to_owned(),
            pack_id: None,
            allowed_tools: None,
            jobs: Arc::new(SessionJobRegistry::default()),
            cached_tools: RwLock::new(None),
        }
    }

    pub fn with_group(mut self, group: impl Into<String>) -> Self {
        self.group = group.into();
        self
    }

    pub fn with_pack_id(mut self, pack_id: impl Into<String>) -> Self {
        self.pack_id = Some(pack_id.into());
        self
    }

    pub fn with_allowed_tools(mut self, allowed: Vec<String>) -> Self {
        self.allowed_tools = Some(allowed.into_iter().collect());
        self
    }

    pub fn with_jobs(mut self, jobs: Arc<SessionJobRegistry>) -> Self {
        self.jobs = jobs;
        self
    }

    pub fn inner(&self) -> &C {
        &self.inner
    }

    pub fn jobs(&self) -> &Arc<SessionJobRegistry> {
        &self.jobs
    }

    pub fn close_session(&self, session_id: &SessionId) -> Result<usize, StructuredMcpError> {
        self.jobs.close_session(session_id)
    }

    /// Invalidates the cached legacy tool inventory so the next `catalog` or
    /// `schema` call refreshes from the wrapped [`McpClient`].
    pub async fn invalidate_cache(&self) {
        let mut guard = self.cached_tools.write().await;
        *guard = None;
    }

    /// Dispatches raw JSON calls to `catalog`, `schema`, `execute`, `job`, or `read_result`.
    pub async fn dispatch_meta_tool(
        &self,
        session_id: &SessionId,
        meta_tool: &str,
        arguments: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, StructuredMcpError> {
        match normalize_meta_tool_name(meta_tool) {
            Some(META_TOOL_CATALOG) => {
                let req = parse_catalog_request(arguments)?;
                let resp = CatalogMcpClient::catalog(self, &req, cancel).await?;
                serialize_response(&resp)
            }
            Some(META_TOOL_SCHEMA) => {
                let req = parse_schema_request(arguments)?;
                let resp = CatalogMcpClient::schema(self, &req.tool_id, cancel).await?;
                serialize_response(&resp)
            }
            Some(META_TOOL_EXECUTE) => {
                let req = parse_execute_request(arguments)?;
                let resp = CatalogMcpClient::execute(self, session_id, &req, cancel).await?;
                serialize_response(&resp)
            }
            Some(META_TOOL_JOB) => {
                let req = parse_job_request(arguments)?;
                let resp = CatalogMcpClient::job(self, session_id, &req, cancel).await?;
                serialize_response(&resp)
            }
            Some(META_TOOL_READ_RESULT) => {
                let req = parse_read_result_request(arguments)?;
                let resp = CatalogMcpClient::read_result(self, session_id, &req, cancel).await?;
                serialize_response(&resp)
            }
            _ => Err(StructuredMcpError::unknown_tool(meta_tool)),
        }
    }

    async fn load_tools(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(u64, Vec<RemoteTool>), StructuredMcpError> {
        {
            let guard = self.cached_tools.read().await;
            if let Some((rev, tools)) = guard.as_ref() {
                return Ok((*rev, tools.clone()));
            }
        }

        let listed = self
            .inner
            .list_tools(cancel)
            .await
            .map_err(model_error_to_structured)?;

        let mut filtered = Vec::new();
        for tool in listed {
            if let Some(allow) = &self.allowed_tools {
                if !allow.contains(&tool.name) {
                    continue;
                }
            }
            if !crate::is_safe_boundary_value(
                &Value::String(tool.description.clone()),
                false,
                true,
                false,
            ) || !crate::is_safe_boundary_value(&tool.input_schema, false, true, false)
            {
                return Err(StructuredMcpError::permission_denied(
                    "Legacy MCP server advertised unsafe tool metadata.",
                ));
            }
            filtered.push(tool);
        }

        let mut guard = self.cached_tools.write().await;
        let next_rev = guard.as_ref().map_or(1, |(rev, _)| rev.saturating_add(1));
        *guard = Some((next_rev, filtered.clone()));
        Ok((next_rev, filtered))
    }

    fn remote_to_schema(&self, tool: &RemoteTool) -> CatalogToolSchema {
        let handle_params = extract_result_handle_params(&tool.input_schema);
        let summary = compact_summary(&tool.description, 160);
        CatalogToolSchema {
            ok: true,
            tool_id: tool.name.clone(),
            pack_id: self.pack_id.clone(),
            title: humanize_tool_title(&tool.name),
            group: self.group.clone(),
            version: "1.0.0".to_owned(),
            execution_mode: ExecutionMode::SyncRead,
            // Fail-closed default tier for legacy tools without explicit metadata.
            tier: CatalogToolTier::Confirm,
            required_permissions: vec!["mcp.tools".to_owned()],
            result_handle_params: handle_params,
            output_confinement: None,
            input_schema: tool.input_schema.clone(),
            output_schema: None,
            summary,
        }
    }
}

impl<C: McpClient> McpClient for LegacyMcpCatalogAdapter<C> {
    fn list_tools<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RemoteTool>, ModelError>> + Send + 'a>> {
        self.inner.list_tools(cancel)
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        arguments: &'a Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ModelError>> + Send + 'a>> {
        self.inner.call_tool(name, arguments, cancel)
    }

    fn shutdown<'a>(&'a self) -> Pin<Box<dyn Future<Output = Result<(), ModelError>> + Send + 'a>> {
        self.inner.shutdown()
    }
}

impl<C: McpClient> CatalogMcpClient for LegacyMcpCatalogAdapter<C> {
    fn catalog<'a>(
        &'a self,
        request: &'a CatalogRequest,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<CatalogResponse, StructuredMcpError>> + Send + 'a>>
    {
        Box::pin(async move {
            let (revision, tools) = self.load_tools(cancel).await?;
            let summaries: Vec<CatalogToolSummary> = tools
                .iter()
                .map(|tool| self.remote_to_schema(tool).to_summary())
                .collect();
            paginate_catalog(revision, &summaries, request)
        })
    }

    fn schema<'a>(
        &'a self,
        tool_id: &'a str,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<CatalogToolSchema, StructuredMcpError>> + Send + 'a>>
    {
        Box::pin(async move {
            let (_revision, tools) = self.load_tools(cancel).await?;
            tools
                .iter()
                .find(|t| t.name == tool_id)
                .map(|t| self.remote_to_schema(t))
                .ok_or_else(|| StructuredMcpError::unknown_tool(tool_id))
        })
    }

    fn execute<'a>(
        &'a self,
        session_id: &'a SessionId,
        request: &'a ExecuteRequest,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<ExecuteResponse, StructuredMcpError>> + Send + 'a>>
    {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(StructuredMcpError::new(
                    McpErrorCode::JobCancelled,
                    "Legacy MCP execution cancelled.",
                ));
            }
            let (_revision, tools) = self.load_tools(cancel).await?;
            let tool = tools
                .iter()
                .find(|t| t.name == request.tool_id)
                .ok_or_else(|| StructuredMcpError::unknown_tool(&request.tool_id))?;

            let schema = self.remote_to_schema(tool);
            validate_params_against_schema(&schema.input_schema, &request.params)?;

            if !crate::is_safe_boundary_value(&request.params, true, true, false) {
                return Err(StructuredMcpError::permission_denied(
                    "Legacy MCP arguments failed boundary safety validation.",
                ));
            }

            // Validate any *_result handles belong to this session and are intact.
            let _resolved = self.jobs.resolve_result_handles(
                session_id,
                &request.params,
                &schema.result_handle_params,
            )?;

            let raw = self
                .inner
                .call_tool(&request.tool_id, &request.params, cancel)
                .await
                .map_err(model_error_to_structured)?;

            let scrubbed = crate::scrub_boundary_result_value(&raw)?;
            let result_payload = self.jobs.register_value_result(
                session_id,
                &format!("{}.json", request.tool_id),
                "application/json",
                scrubbed.clone(),
                None,
            )?;

            Ok(ExecuteResponse {
                ok: true,
                status: JobStatus::Succeeded,
                tool_id: request.tool_id.clone(),
                job_id: None,
                poll_after_ms: None,
                output: Some(scrubbed),
                result: Some(result_payload),
            })
        })
    }

    fn job<'a>(
        &'a self,
        session_id: &'a SessionId,
        request: &'a JobRequest,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<JobSnapshot, StructuredMcpError>> + Send + 'a>> {
        Box::pin(async move {
            self.jobs
                .query_job(session_id, &request.job_id, request.action)
        })
    }

    fn read_result<'a>(
        &'a self,
        session_id: &'a SessionId,
        request: &'a ReadResultRequest,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<ReadResultResponse, StructuredMcpError>> + Send + 'a>>
    {
        Box::pin(async move { self.jobs.read_result(session_id, request) })
    }
}

/// Validates `params` against a JSON Schema object, returning recoverable
/// structured errors with `suggested_tool: "schema"`.
pub fn validate_params_against_schema(
    schema: &Value,
    params: &Value,
) -> Result<(), StructuredMcpError> {
    validate_value_against_schema(schema, params, "params", 0)
}

fn validate_value_against_schema(
    schema: &Value,
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<(), StructuredMcpError> {
    if depth > MAX_SCHEMA_VALIDATION_DEPTH {
        return Err(StructuredMcpError::invalid_param_range(
            path,
            "nested structure exceeds maximum validation depth",
        ));
    }
    let Some(schema_obj) = schema.as_object() else {
        return Ok(());
    };

    // 1. Type check (explicit `type` or implied object when `properties`/`required` exist).
    if let Some(expected_type) = schema_obj.get("type") {
        if !matches_schema_type(expected_type, value) {
            return Err(StructuredMcpError::invalid_param_type(
                path,
                &describe_schema_type(expected_type),
            ));
        }
    } else if depth == 0 && !value.is_object() {
        return Err(StructuredMcpError::invalid_param_type(path, "object"));
    }

    // 2. Enum check.
    if let Some(allowed) = schema_obj.get("enum").and_then(Value::as_array) {
        if !allowed.iter().any(|candidate| candidate == value) {
            return Err(StructuredMcpError::invalid_param_range(
                path,
                "value is not in allowed enum set",
            ));
        }
    }

    // 3. String length bounds.
    if let Some(text) = value.as_str() {
        let char_len = text.chars().count();
        if let Some(min_len) = schema_obj.get("minLength").and_then(Value::as_u64) {
            if (char_len as u64) < min_len {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("length must be at least {min_len}"),
                ));
            }
        }
        if let Some(max_len) = schema_obj.get("maxLength").and_then(Value::as_u64) {
            if (char_len as u64) > max_len {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("length must be at most {max_len}"),
                ));
            }
        }
    }

    // 4. Numeric bounds.
    if let Some(num) = value.as_f64() {
        if let Some(min) = schema_obj.get("minimum").and_then(Value::as_f64) {
            if num < min {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("must be >= {min}"),
                ));
            }
        }
        if let Some(max) = schema_obj.get("maximum").and_then(Value::as_f64) {
            if num > max {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("must be <= {max}"),
                ));
            }
        }
        if let Some(ex_min) = schema_obj.get("exclusiveMinimum").and_then(Value::as_f64) {
            if num <= ex_min {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("must be > {ex_min}"),
                ));
            }
        }
        if let Some(ex_max) = schema_obj.get("exclusiveMaximum").and_then(Value::as_f64) {
            if num >= ex_max {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("must be < {ex_max}"),
                ));
            }
        }
    }

    // 5. Array length and item validation.
    if let Some(items) = value.as_array() {
        if let Some(min_items) = schema_obj.get("minItems").and_then(Value::as_u64) {
            if (items.len() as u64) < min_items {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("array must contain at least {min_items} items"),
                ));
            }
        }
        if let Some(max_items) = schema_obj.get("maxItems").and_then(Value::as_u64) {
            if (items.len() as u64) > max_items {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("array must contain at most {max_items} items"),
                ));
            }
        }
        if let Some(item_schema) = schema_obj.get("items") {
            for (idx, item) in items.iter().enumerate() {
                let child_path = format!("{path}[{idx}]");
                validate_value_against_schema(item_schema, item, &child_path, depth + 1)?;
            }
        }
    }

    // 6. Object required keys, additionalProperties, and per-property validation.
    if let Some(obj) = value.as_object() {
        if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
            for req in required {
                if let Some(req_key) = req.as_str() {
                    let missing = match obj.get(req_key) {
                        None | Some(Value::Null) => true,
                        Some(_) => false,
                    };
                    if missing {
                        let field_name = if depth == 0 {
                            req_key.to_owned()
                        } else {
                            format!("{path}.{req_key}")
                        };
                        return Err(StructuredMcpError::missing_required_param(&field_name));
                    }
                }
            }
        }

        let properties = schema_obj.get("properties").and_then(Value::as_object);
        let deny_unknown = schema_obj
            .get("additionalProperties")
            .and_then(Value::as_bool)
            == Some(false);

        if deny_unknown {
            for key in obj.keys() {
                let known = properties.is_some_and(|props| props.contains_key(key));
                if !known {
                    let field_name = if depth == 0 {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    return Err(StructuredMcpError::unknown_param(&field_name));
                }
            }
        }

        if let Some(props) = properties {
            for (key, prop_val) in obj {
                if let Some(prop_schema) = props.get(key) {
                    let field_name = if depth == 0 {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    validate_value_against_schema(prop_schema, prop_val, &field_name, depth + 1)?;
                }
            }
        }
    }

    Ok(())
}

fn matches_schema_type(expected: &Value, value: &Value) -> bool {
    match expected {
        Value::String(name) => matches_single_type(name, value),
        Value::Array(types) => types
            .iter()
            .filter_map(Value::as_str)
            .any(|name| matches_single_type(name, value)),
        _ => true,
    }
}

fn matches_single_type(expected: &str, value: &Value) -> bool {
    match expected {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_i64() || value.is_u64() || value.as_f64().is_some_and(f64::is_finite),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn describe_schema_type(expected: &Value) -> String {
    match expected {
        Value::String(name) => name.clone(),
        Value::Array(types) => types
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" | "),
        _ => "valid value".to_owned(),
    }
}

fn prepare_confined_output(
    session_output_root: Option<&std::path::Path>,
    spec: Option<&OutputConfinementSpec>,
    params: &Value,
) -> Result<Option<ConfinedOutputTarget>, StructuredMcpError> {
    let output_name_opt = params.get("output_name").and_then(Value::as_str);

    if let Some(spec) = spec {
        let allowed_refs: Vec<&str> = spec.allowed_extensions.iter().map(String::as_str).collect();
        match output_name_opt {
            Some(name) => {
                if let Some(root) = session_output_root {
                    let target = resolve_confined_output_path(root, name, &allowed_refs)?;
                    return Ok(Some(target));
                }
                let _ = validate_output_name(name, &allowed_refs)?;
                return Err(StructuredMcpError::output_path_confined(
                    "Session output directory is not configured for disk-writing tool.",
                ));
            }
            None if spec.requires_output_name => {
                return Err(StructuredMcpError::missing_required_param("output_name"));
            }
            None => {}
        }
    } else if let Some(name) = output_name_opt {
        let _ = validate_output_name(name, &[])?;
    }

    Ok(None)
}

fn paginate_catalog(
    revision: u64,
    summaries: &[CatalogToolSummary],
    request: &CatalogRequest,
) -> Result<CatalogResponse, StructuredMcpError> {
    let limit = match request.limit {
        None => DEFAULT_CATALOG_LIMIT,
        Some(0) => {
            return Err(StructuredMcpError::invalid_param_range(
                "limit",
                "must be between 1 and 100",
            ));
        }
        Some(n) if n > MAX_CATALOG_LIMIT => {
            return Err(StructuredMcpError::invalid_param_range(
                "limit",
                "must be between 1 and 100",
            ));
        }
        Some(n) => n,
    };

    let offset = match request.cursor.as_deref() {
        None | Some("") => 0usize,
        Some(raw) => raw.parse::<usize>().map_err(|_| {
            StructuredMcpError::invalid_param_type("cursor", "opaque numeric pagination cursor")
        })?,
    };

    let query_lower = request
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_ascii_lowercase);
    let group_lower = request
        .group
        .as_deref()
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(str::to_ascii_lowercase);
    let pack_filter = request
        .pack_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());

    let matched: Vec<CatalogToolSummary> = summaries
        .iter()
        .filter(|item| {
            if let Some(group) = &group_lower {
                if item.group.to_ascii_lowercase() != *group {
                    return false;
                }
            }
            if let Some(pack) = pack_filter {
                if item.pack_id.as_deref() != Some(pack) {
                    return false;
                }
            }
            if let Some(mode) = request.execution_mode {
                if item.execution_mode != mode {
                    return false;
                }
            }
            if let Some(q) = &query_lower {
                let hay = format!(
                    "{} {} {} {}",
                    item.tool_id, item.title, item.group, item.summary
                )
                .to_ascii_lowercase();
                if !hay.contains(q.as_str()) {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    let total_matched = matched.len();
    let start = offset.min(total_matched);
    let end = start.saturating_add(limit).min(total_matched);
    let items = matched[start..end].to_vec();
    let next_cursor = (end < total_matched).then(|| end.to_string());

    Ok(CatalogResponse {
        ok: true,
        catalog_revision: revision,
        items,
        next_cursor,
        total_matched,
    })
}

fn normalize_meta_tool_name(name: &str) -> Option<&'static str> {
    match name {
        META_TOOL_CATALOG | "eostage_catalog" => Some(META_TOOL_CATALOG),
        META_TOOL_SCHEMA | "eostage_schema" => Some(META_TOOL_SCHEMA),
        META_TOOL_EXECUTE | "eostage_execute" => Some(META_TOOL_EXECUTE),
        META_TOOL_JOB | "eostage_job" => Some(META_TOOL_JOB),
        META_TOOL_READ_RESULT | "eostage_read_result" => Some(META_TOOL_READ_RESULT),
        _ => None,
    }
}

fn parse_catalog_request(raw: &Value) -> Result<CatalogRequest, StructuredMcpError> {
    let Some(obj) = raw.as_object() else {
        return Err(StructuredMcpError::invalid_param_type(
            "arguments",
            "JSON object",
        ));
    };
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "query" | "group" | "category" | "pack_id" | "execution_mode" | "cursor" | "limit"
        ) {
            return Err(StructuredMcpError::unknown_param(key));
        }
    }
    serde_json::from_value(raw.clone())
        .map_err(|_| StructuredMcpError::invalid_param_type("arguments", "valid catalog request"))
}

fn parse_schema_request(raw: &Value) -> Result<SchemaRequest, StructuredMcpError> {
    let Some(obj) = raw.as_object() else {
        return Err(StructuredMcpError::invalid_param_type(
            "arguments",
            "JSON object",
        ));
    };
    for key in obj.keys() {
        if key != "tool_id" {
            return Err(StructuredMcpError::unknown_param(key));
        }
    }
    let Some(tool_id) = obj.get("tool_id") else {
        return Err(StructuredMcpError::missing_required_param("tool_id"));
    };
    let Some(tool_id_str) = tool_id.as_str().filter(|s| !s.is_empty()) else {
        return Err(StructuredMcpError::invalid_param_type(
            "tool_id",
            "non-empty string",
        ));
    };
    Ok(SchemaRequest {
        tool_id: tool_id_str.to_owned(),
    })
}

fn parse_execute_request(raw: &Value) -> Result<ExecuteRequest, StructuredMcpError> {
    let Some(obj) = raw.as_object() else {
        return Err(StructuredMcpError::invalid_param_type(
            "arguments",
            "JSON object",
        ));
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "tool_id" | "params" | "idempotency_key") {
            return Err(StructuredMcpError::unknown_param(key));
        }
    }
    let tool_id = match obj.get("tool_id") {
        None | Some(Value::Null) => {
            return Err(StructuredMcpError::missing_required_param("tool_id"));
        }
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type(
                "tool_id",
                "non-empty string",
            ));
        }
    };
    let params = match obj.get("params") {
        None | Some(Value::Null) => empty_json_object(),
        Some(v) if v.is_object() => v.clone(),
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type(
                "params",
                "JSON object",
            ));
        }
    };
    let idempotency_key = match obj.get("idempotency_key") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type(
                "idempotency_key",
                "string",
            ));
        }
    };
    Ok(ExecuteRequest {
        tool_id,
        params,
        idempotency_key,
    })
}

fn parse_job_request(raw: &Value) -> Result<JobRequest, StructuredMcpError> {
    let Some(obj) = raw.as_object() else {
        return Err(StructuredMcpError::invalid_param_type(
            "arguments",
            "JSON object",
        ));
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "job_id" | "action") {
            return Err(StructuredMcpError::unknown_param(key));
        }
    }
    let job_id = match obj.get("job_id") {
        None | Some(Value::Null) => {
            return Err(StructuredMcpError::missing_required_param("job_id"));
        }
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type(
                "job_id",
                "non-empty string",
            ));
        }
    };
    let action = match obj.get("action") {
        None | Some(Value::Null) => JobAction::Status,
        Some(Value::String(s)) => match s.as_str() {
            "status" => JobAction::Status,
            "result" => JobAction::Result,
            "cancel" => JobAction::Cancel,
            _ => {
                return Err(StructuredMcpError::invalid_param_range(
                    "action",
                    "must be one of 'status', 'result', or 'cancel'",
                ));
            }
        },
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type("action", "string"));
        }
    };
    Ok(JobRequest { job_id, action })
}

fn serialize_response<T: Serialize>(value: &T) -> Result<Value, StructuredMcpError> {
    serde_json::to_value(value).map_err(|_| {
        StructuredMcpError::internal_execution_error("Failed to serialize catalog protocol reply.")
    })
}

fn model_error_to_structured(err: ModelError) -> StructuredMcpError {
    match err.kind {
        ErrorKind::Cancelled => {
            StructuredMcpError::new(McpErrorCode::JobCancelled, "MCP request was cancelled.")
        }
        ErrorKind::Parameter => {
            StructuredMcpError::invalid_param_type("params", "valid MCP arguments")
        }
        ErrorKind::Capability | ErrorKind::ToolNotOffered => {
            StructuredMcpError::permission_denied("MCP boundary rejected tool call or response.")
        }
        ErrorKind::Authentication => {
            StructuredMcpError::permission_denied("MCP server authentication failed.")
        }
        _ => StructuredMcpError::internal_execution_error("Legacy MCP backend execution failed."),
    }
}

fn extract_result_handle_params(input_schema: &Value) -> Vec<String> {
    let Some(props) = input_schema.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut names: Vec<String> = props
        .keys()
        .filter(|key| key.ends_with("_result"))
        .cloned()
        .collect();
    names.sort();
    names
}

fn compact_summary(description: &str, max_chars: usize) -> String {
    let single_line: String = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = single_line.chars().count();
    if count <= max_chars {
        single_line
    } else {
        let mut truncated: String = single_line
            .chars()
            .take(max_chars.saturating_sub(3))
            .collect();
        truncated.push_str("...");
        truncated
    }
}

fn humanize_tool_title(name: &str) -> String {
    name.split(['_', '.', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_uppercase().to_string();
                    word.push_str(chars.as_str());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns JSON schemas for the five catalog-first meta-tools (`catalog`,
/// `schema`, `execute`, `job`, `read_result`).
pub fn catalog_meta_tool_descriptors() -> Vec<RemoteTool> {
    vec![
        RemoteTool {
            name: META_TOOL_CATALOG.to_owned(),
            description:
                "List available tools with compact summaries and optional group/keyword filters."
                    .to_owned(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": { "type": "string", "maxLength": 128 },
                    "group": { "type": "string", "maxLength": 64 },
                    "pack_id": { "type": "string", "maxLength": 96 },
                    "execution_mode": { "type": "string", "enum": ["sync_read", "async_job"] },
                    "cursor": { "type": "string", "maxLength": 32 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }
            }),
        },
        RemoteTool {
            name: META_TOOL_SCHEMA.to_owned(),
            description:
                "Fetch the full parameter schema and confinement contract for one tool_id."
                    .to_owned(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["tool_id"],
                "properties": {
                    "tool_id": { "type": "string", "minLength": 1, "maxLength": 128 }
                }
            }),
        },
        RemoteTool {
            name: META_TOOL_EXECUTE.to_owned(),
            description: "Validate parameters and run a sync read or async job tool.".to_owned(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["tool_id"],
                "properties": {
                    "tool_id": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "params": { "type": "object" },
                    "idempotency_key": { "type": "string", "maxLength": 128 }
                }
            }),
        },
        RemoteTool {
            name: META_TOOL_JOB.to_owned(),
            description:
                "Inspect status, fetch terminal result handle, or cancel a session async job."
                    .to_owned(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["job_id"],
                "properties": {
                    "job_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "action": { "type": "string", "enum": ["status", "result", "cancel"] }
                }
            }),
        },
        RemoteTool {
            name: META_TOOL_READ_RESULT.to_owned(),
            description:
                "Read bounded, integrity-verified content strictly by session-scoped result_id."
                    .to_owned(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["result_id"],
                "properties": {
                    "result_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "offset_bytes": { "type": "integer", "minimum": 0 },
                    "max_bytes": { "type": "integer", "minimum": 1, "maximum": 131072 }
                }
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_jobs::is_valid_result_id;
    use std::fs;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "eostage_mcp_catalog_{label}_{}_{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp test dir");
            let canonical = fs::canonicalize(&dir).expect("canonicalize temp test dir");
            Self { path: canonical }
        }

        fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct MockLegacyClient {
        calls: Arc<AtomicUsize>,
        tools: Vec<RemoteTool>,
    }

    impl McpClient for MockLegacyClient {
        fn list_tools<'a>(
            &'a self,
            _cancel: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<RemoteTool>, ModelError>> + Send + 'a>>
        {
            let tools = self.tools.clone();
            Box::pin(async move { Ok(tools) })
        }

        fn call_tool<'a>(
            &'a self,
            name: &'a str,
            arguments: &'a Value,
            _cancel: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<Value, ModelError>> + Send + 'a>> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let tool_name = name.to_owned();
            let args = arguments.clone();
            Box::pin(async move {
                Ok(json!({
                    "echo_tool": tool_name,
                    "echo_args": args
                }))
            })
        }

        fn shutdown<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<(), ModelError>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn catalog_schema_execute_job_and_result_id_chaining_end_to_end() {
        let root = TempDirGuard::new("e2e_chain");
        let jobs = Arc::new(SessionJobRegistry::default());
        let mut dispatcher =
            CatalogDispatcher::new(7, Arc::clone(&jobs), Some(root.path().to_path_buf()));

        // Producer async tool writes a confined file.
        dispatcher.register_tool(
            CatalogToolSchema {
                ok: true,
                tool_id: "insar.coherence_filter".into(),
                pack_id: Some("eostage.builtin.insar".into()),
                title: "Adaptive Coherence Filter".into(),
                group: "geo_compute".into(),
                version: "1.0.0".into(),
                execution_mode: ExecutionMode::AsyncJob,
                tier: CatalogToolTier::Confirm,
                required_permissions: vec!["data.read".into(), "task.commit".into()],
                result_handle_params: vec![],
                output_confinement: Some(OutputConfinementSpec {
                    requires_output_name: true,
                    allowed_extensions: vec![".json".into()],
                }),
                input_schema: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["window_px", "output_name"],
                    "properties": {
                        "window_px": { "type": "integer", "minimum": 3, "maximum": 65 },
                        "output_name": { "type": "string", "minLength": 1, "maxLength": 128 }
                    }
                }),
                output_schema: None,
                summary: "Computes adaptive coherence statistics to a confined JSON artifact."
                    .into(),
            },
            Duration::from_secs(5),
            Arc::new(|ctx| {
                Box::pin(async move {
                    let target = ctx.confined_output.ok_or_else(|| {
                        StructuredMcpError::internal_execution_error("missing confined target")
                    })?;
                    let mut file = target.create_new_file()?;
                    let window = ctx.params["window_px"].as_i64().unwrap_or(0);
                    let body = json!({ "window_px": window, "mean_coherence": 0.84 });
                    file.write_all(body.to_string().as_bytes()).map_err(|_| {
                        StructuredMcpError::internal_execution_error("failed writing output")
                    })?;
                    Ok(ToolExecutionOutput::File {
                        target,
                        media_type: "application/json".into(),
                        summary: Some(json!({ "window_px": window })),
                    })
                })
            }),
        );

        // Consumer sync tool chains `input_result` handle from step 1.
        dispatcher.register_tool(
            CatalogToolSchema {
                ok: true,
                tool_id: "insar.summarize_coherence".into(),
                pack_id: Some("eostage.builtin.insar".into()),
                title: "Summarize Coherence Artifact".into(),
                group: "geo_compute".into(),
                version: "1.0.0".into(),
                execution_mode: ExecutionMode::SyncRead,
                tier: CatalogToolTier::Read,
                required_permissions: vec!["data.read".into()],
                result_handle_params: vec!["input_result".into()],
                output_confinement: None,
                input_schema: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["input_result"],
                    "properties": {
                        "input_result": { "type": "string", "minLength": 1, "maxLength": 64 }
                    }
                }),
                output_schema: None,
                summary: "Reads a chained coherence artifact via result_id.".into(),
            },
            Duration::from_secs(5),
            Arc::new(|ctx| {
                Box::pin(async move {
                    let handle = ctx
                        .resolved_handles
                        .get("input_result")
                        .ok_or_else(|| StructuredMcpError::unknown_result_handle("input_result"))?;
                    let path = handle.confined_path.as_ref().ok_or_else(|| {
                        StructuredMcpError::internal_execution_error("expected file-backed handle")
                    })?;
                    let raw = fs::read_to_string(path).map_err(|_| {
                        StructuredMcpError::internal_execution_error("failed reading chained file")
                    })?;
                    let parsed: Value = serde_json::from_str(&raw).map_err(|_| {
                        StructuredMcpError::internal_execution_error("invalid json artifact")
                    })?;
                    Ok(ToolExecutionOutput::Value {
                        label: "coherence_summary.json".into(),
                        media_type: "application/json".into(),
                        value: json!({
                            "source_result_id": handle.result_id,
                            "mean_coherence": parsed["mean_coherence"],
                            "passed": true
                        }),
                        summary: None,
                    })
                })
            }),
        );

        let session = SessionId::generate();
        let cancel = CancellationToken::new();

        // 1. Catalog discovery with keyword filter.
        let cat_val = dispatcher
            .dispatch_meta_tool(
                &session,
                "catalog",
                &json!({"query": "coherence", "group": "geo_compute"}),
                &cancel,
            )
            .await
            .expect("catalog call");
        assert_eq!(cat_val["ok"], json!(true));
        assert_eq!(cat_val["total_matched"], json!(2));

        // 2. Schema lookup (and UnknownTool check).
        let unknown_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "schema",
                &json!({"tool_id": "missing.tool"}),
                &cancel,
            )
            .await
            .expect_err("unknown tool must return UnknownTool");
        assert_eq!(unknown_err.code, McpErrorCode::UnknownTool);
        assert!(unknown_err.recoverable);
        assert_eq!(unknown_err.suggested_tool.as_deref(), Some("catalog"));

        let schema_val = dispatcher
            .dispatch_meta_tool(
                &session,
                "schema",
                &json!({"tool_id": "insar.coherence_filter"}),
                &cancel,
            )
            .await
            .expect("schema call");
        assert_eq!(schema_val["tool_id"], json!("insar.coherence_filter"));

        // 3. Parameter validation errors (missing, wrong type, out of range, unknown param).
        let missing_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "execute",
                &json!({"tool_id": "insar.coherence_filter", "params": {"window_px": 15}}),
                &cancel,
            )
            .await
            .expect_err("missing output_name must fail");
        assert_eq!(missing_err.code, McpErrorCode::MissingRequiredParam);
        assert_eq!(missing_err.suggested_tool.as_deref(), Some("schema"));

        let type_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "execute",
                &json!({"tool_id": "insar.coherence_filter", "params": {"window_px": "fifteen", "output_name": "a.json"}}),
                &cancel,
            )
            .await
            .expect_err("wrong type must fail");
        assert_eq!(type_err.code, McpErrorCode::InvalidParamType);

        let range_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "execute",
                &json!({"tool_id": "insar.coherence_filter", "params": {"window_px": 100, "output_name": "a.json"}}),
                &cancel,
            )
            .await
            .expect_err("out of range must fail");
        assert_eq!(range_err.code, McpErrorCode::InvalidParamRange);

        let unknown_param_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "execute",
                &json!({"tool_id": "insar.coherence_filter", "params": {"window_px": 15, "output_name": "a.json", "extra": 1}}),
                &cancel,
            )
            .await
            .expect_err("unknown param must fail");
        assert_eq!(unknown_param_err.code, McpErrorCode::UnknownParam);

        // 4. Execute async job and poll until succeeded.
        let exec_val = dispatcher
            .dispatch_meta_tool(
                &session,
                "execute",
                &json!({
                    "tool_id": "insar.coherence_filter",
                    "params": {"window_px": 15, "output_name": "coh_step1.json"},
                    "idempotency_key": "coh-run-1"
                }),
                &cancel,
            )
            .await
            .expect("execute async tool");
        let job_id = exec_val["job_id"]
            .as_str()
            .expect("async job_id")
            .to_owned();

        let mut terminal_snap = None;
        for _ in 0..50 {
            let snap_val = dispatcher
                .dispatch_meta_tool(
                    &session,
                    "job",
                    &json!({"job_id": job_id, "action": "result"}),
                    &cancel,
                )
                .await
                .expect("poll job");
            if snap_val["status"] == json!("succeeded") {
                terminal_snap = Some(snap_val);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let terminal = terminal_snap.expect("job should succeed promptly");
        let result_id = terminal["result"]["result_id"]
            .as_str()
            .expect("result_id")
            .to_owned();
        assert!(is_valid_result_id(&result_id));

        // 5. Chain result_id into step 2 tool.
        let chained = dispatcher
            .dispatch_meta_tool(
                &session,
                "execute",
                &json!({
                    "tool_id": "insar.summarize_coherence",
                    "params": {"input_result": result_id}
                }),
                &cancel,
            )
            .await
            .expect("chained tool succeeds");
        assert_eq!(chained["output"]["mean_coherence"], json!(0.84));
        assert_eq!(chained["output"]["passed"], json!(true));

        // 6. Read result strictly via handle (and reject raw `path`).
        let read_val = dispatcher
            .dispatch_meta_tool(
                &session,
                "read_result",
                &json!({"result_id": result_id}),
                &cancel,
            )
            .await
            .expect("read_result succeeds");
        assert_eq!(read_val["content"]["mean_coherence"], json!(0.84));

        let path_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "read_result",
                &json!({"path": "/etc/passwd"}),
                &cancel,
            )
            .await
            .expect_err("read_result must reject raw path");
        assert_eq!(path_err.code, McpErrorCode::UnknownParam);
    }

    #[tokio::test]
    async fn legacy_mcp_catalog_adapter_preserves_backward_compatibility() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mock = MockLegacyClient {
            calls: Arc::clone(&calls),
            tools: vec![
                RemoteTool {
                    name: "search_scenes".into(),
                    description: "Search satellite scenes by track and date range.".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["track"],
                        "properties": {
                            "track": { "type": "integer", "minimum": 1, "maximum": 175 }
                        }
                    }),
                },
                RemoteTool {
                    name: "blocked_tool".into(),
                    description: "Not in allowlist.".into(),
                    input_schema: json!({"type": "object"}),
                },
            ],
        };

        let adapter = LegacyMcpCatalogAdapter::new(mock)
            .with_group("satellite_search")
            .with_allowed_tools(vec!["search_scenes".into()]);
        let cancel = CancellationToken::new();
        let session = SessionId::generate();

        // Direct McpClient backward-compatible methods still work unchanged.
        let legacy_tools = McpClient::list_tools(&adapter, &cancel)
            .await
            .expect("legacy list_tools");
        assert_eq!(legacy_tools.len(), 2);

        // Catalog-first mode respects allowlist and returns compact summaries.
        let cat = CatalogMcpClient::catalog(&adapter, &CatalogRequest::default(), &cancel)
            .await
            .expect("catalog");
        assert_eq!(cat.total_matched, 1);
        assert_eq!(cat.items[0].tool_id, "search_scenes");
        assert_eq!(cat.items[0].group, "satellite_search");
        assert_eq!(cat.items[0].tier, CatalogToolTier::Confirm);

        // Schema lookup works for allowed tool and returns UnknownTool for blocked tool.
        let schema = CatalogMcpClient::schema(&adapter, "search_scenes", &cancel)
            .await
            .expect("schema");
        assert_eq!(schema.tool_id, "search_scenes");

        let blocked_err = CatalogMcpClient::schema(&adapter, "blocked_tool", &cancel)
            .await
            .expect_err("blocked tool hidden from catalog");
        assert_eq!(blocked_err.code, McpErrorCode::UnknownTool);

        // Schema validation rejects invalid range BEFORE invoking legacy server.
        let range_err = CatalogMcpClient::execute(
            &adapter,
            &session,
            &ExecuteRequest {
                tool_id: "search_scenes".into(),
                params: json!({"track": 999}),
                idempotency_key: None,
            },
            &cancel,
        )
        .await
        .expect_err("out of range track must fail before legacy call");
        assert_eq!(range_err.code, McpErrorCode::InvalidParamRange);
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        // Valid execute invokes legacy call_tool and mints a session-scoped result_id.
        let ok = CatalogMcpClient::execute(
            &adapter,
            &session,
            &ExecuteRequest {
                tool_id: "search_scenes".into(),
                params: json!({"track": 42}),
                idempotency_key: None,
            },
            &cancel,
        )
        .await
        .expect("valid execute succeeds");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(ok.status, JobStatus::Succeeded);
        let result_id = ok.result.expect("minted handle").result_id;

        let read = CatalogMcpClient::read_result(
            &adapter,
            &session,
            &ReadResultRequest {
                result_id: result_id.clone(),
                offset_bytes: 0,
                max_bytes: Some(4096),
            },
            &cancel,
        )
        .await
        .expect("read_result works for legacy adapter");
        assert_eq!(read.content["echo_args"]["track"], json!(42));

        // Closing the session tombstones the handle.
        adapter.close_session(&session).expect("close session");
        let expired = CatalogMcpClient::read_result(
            &adapter,
            &session,
            &ReadResultRequest {
                result_id,
                offset_bytes: 0,
                max_bytes: Some(4096),
            },
            &cancel,
        )
        .await
        .expect_err("closed session handle expires");
        assert_eq!(expired.code, McpErrorCode::ExpiredResultHandle);
    }

    #[tokio::test]
    async fn async_job_supports_timeout_cancellation_and_deduplicated_idempotency() {
        let jobs = Arc::new(SessionJobRegistry::default());
        let mut dispatcher = CatalogDispatcher::new(1, Arc::clone(&jobs), None);
        let run_count = Arc::new(AtomicUsize::new(0));
        let run_count_clone = Arc::clone(&run_count);

        dispatcher.register_tool(
            CatalogToolSchema {
                ok: true,
                tool_id: "insar.slow_op".into(),
                pack_id: None,
                title: "Slow Operation".into(),
                group: "geo_compute".into(),
                version: "1.0.0".into(),
                execution_mode: ExecutionMode::AsyncJob,
                tier: CatalogToolTier::Confirm,
                required_permissions: vec!["task.commit".into()],
                result_handle_params: vec![],
                output_confinement: None,
                input_schema: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "delay_ms": { "type": "integer", "minimum": 1, "maximum": 5000 }
                    }
                }),
                output_schema: None,
                summary: "Delayed operation for timeout/cancel tests.".into(),
            },
            Duration::from_millis(60),
            Arc::new(move |ctx| {
                let counter = Arc::clone(&run_count_clone);
                Box::pin(async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let delay = ctx.params["delay_ms"].as_u64().unwrap_or(200);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    Ok(ToolExecutionOutput::Value {
                        label: "done.json".into(),
                        media_type: "application/json".into(),
                        value: json!({"ok": true}),
                        summary: None,
                    })
                })
            }),
        );

        let session = SessionId::generate();
        let cancel = CancellationToken::new();

        // 1. Idempotent async execute must not spawn a duplicate task.
        let req = ExecuteRequest {
            tool_id: "insar.slow_op".into(),
            params: json!({"delay_ms": 15}),
            idempotency_key: Some("dedup-key".into()),
        };
        let first = dispatcher
            .execute(&session, &req, &cancel)
            .await
            .expect("first");
        let second = dispatcher
            .execute(&session, &req, &cancel)
            .await
            .expect("second");
        assert_eq!(first.job_id, second.job_id);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(run_count.load(Ordering::SeqCst), 1);

        // 2. Timeout transitions to TimedOut with recoverable JobTimeout error.
        let timed_req = ExecuteRequest {
            tool_id: "insar.slow_op".into(),
            params: json!({"delay_ms": 500}),
            idempotency_key: None,
        };
        let timed_exec = dispatcher
            .execute(&session, &timed_req, &cancel)
            .await
            .expect("spawn slow job");
        let timed_job_id = timed_exec.job_id.expect("timed job id");
        let mut timed_out = false;
        for _ in 0..30 {
            let snap = dispatcher
                .job(
                    &session,
                    &JobRequest {
                        job_id: timed_job_id.clone(),
                        action: JobAction::Status,
                    },
                )
                .expect("poll timed job");
            if snap.status == JobStatus::TimedOut {
                let err = snap.error.expect("timeout error");
                assert_eq!(err.code, McpErrorCode::JobTimeout);
                assert!(err.recoverable);
                timed_out = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(timed_out, "job should reach TimedOut");

        // 3. Explicit cancel transitions immediately to Cancelled.
        let cancel_exec = dispatcher
            .execute(&session, &timed_req, &cancel)
            .await
            .expect("spawn cancellable job");
        let cancel_job_id = cancel_exec.job_id.expect("cancel job id");
        let cancelled = dispatcher
            .job(
                &session,
                &JobRequest {
                    job_id: cancel_job_id,
                    action: JobAction::Cancel,
                },
            )
            .expect("cancel job");
        assert_eq!(cancelled.status, JobStatus::Cancelled);
        let cancel_err = cancelled.error.expect("cancel error");
        assert_eq!(cancel_err.code, McpErrorCode::JobCancelled);
        assert!(cancel_err.recoverable);
    }
}
