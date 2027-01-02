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
    parse_read_result_request, sha256_hex, JobAction, JobResultPayload, JobSnapshot, JobStatus,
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
            produces_result_handle: true,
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
        if !crate::is_safe_boundary_text(tool_id)
            || !crate::is_safe_boundary_value(
                &Value::String(tool_id.to_owned()),
                false,
                true,
                false,
            )
        {
            return Err(StructuredMcpError::permission_denied(
                "Tool identifier failed MCP boundary safety validation.",
            ));
        }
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

        // Gate boundary safety BEFORE tool lookup or parameter validation so
        // untrusted credentials or host paths are never echoed in errors.
        if !crate::is_safe_boundary_text(&request.tool_id)
            || !crate::is_safe_boundary_value(
                &Value::String(request.tool_id.clone()),
                false,
                true,
                false,
            )
            || !crate::is_safe_boundary_value(&request.params, true, true, false)
            || request.idempotency_key.as_deref().is_some_and(|key| {
                !crate::is_safe_boundary_text(key)
                    || !crate::is_safe_boundary_value(
                        &Value::String(key.to_owned()),
                        false,
                        true,
                        false,
                    )
            })
        {
            return Err(StructuredMcpError::permission_denied(
                "Tool execution request failed MCP boundary safety validation.",
            ));
        }

        let entry = self
            .tools
            .get(&request.tool_id)
            .ok_or_else(|| StructuredMcpError::unknown_tool(&request.tool_id))?;

        validate_params_against_schema(&entry.schema.input_schema, &request.params)?;

        let params_digest = canonical_params_sha256(&request.params);

        // For async jobs, check idempotency BEFORE filesystem existence checks
        // so retrying a file-writing job with the same idempotency_key never
        // spuriously fails with OutputFileExists.
        if entry.schema.execution_mode == ExecutionMode::AsyncJob {
            if let Some(key) = request.idempotency_key.as_deref().filter(|k| !k.is_empty()) {
                if let Some(existing_snap) = self.jobs.lookup_idempotent_job(
                    session_id,
                    &entry.schema.tool_id,
                    key,
                    &params_digest,
                )? {
                    return idempotent_snapshot_to_response(&entry.schema.tool_id, existing_snap);
                }
            }
        }

        let confined_output = prepare_confined_output(
            self.session_output_root.as_deref(),
            entry.schema.output_confinement.as_ref(),
            &request.params,
        )?;

        let effective_handle_params = collect_native_handle_params(&entry.schema, &request.params);
        let resolved_handles = self.jobs.resolve_result_handles_with_policy(
            session_id,
            &request.params,
            &effective_handle_params,
            false,
        )?;

        match entry.schema.execution_mode {
            ExecutionMode::SyncRead => {
                self.jobs.check_handle_quota(session_id)?;
                let _reservation = match confined_output.as_ref() {
                    Some(target) => Some(self.jobs.reserve_output(target)?),
                    None => None,
                };
                let expected_target = confined_output.clone();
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
                self.finalize_sync_output(
                    session_id,
                    &entry.schema.tool_id,
                    expected_target.as_ref(),
                    output,
                )
            }
            ExecutionMode::AsyncJob => {
                let reservation = match confined_output.as_ref() {
                    Some(target) => Some(self.jobs.reserve_output(target)?),
                    None => None,
                };
                let created_job = self.jobs.create_job_with_params_digest(
                    session_id,
                    &entry.schema.tool_id,
                    request.idempotency_key.as_deref(),
                    Some(&params_digest),
                )?;
                let job_id = created_job.job_id;
                let job_cancel = created_job.cancel;
                if !created_job.created {
                    drop(reservation);
                    return idempotent_snapshot_to_response(
                        &entry.schema.tool_id,
                        created_job.snapshot,
                    );
                }

                let handler = Arc::clone(&entry.handler);
                let jobs = Arc::clone(&self.jobs);
                let sid = session_id.clone();
                let jid = job_id.clone();
                let tid = entry.schema.tool_id.clone();
                let timeout = entry.async_timeout;
                let expected_target = confined_output.clone();
                let ctx = ToolExecutionContext {
                    session_id: session_id.clone(),
                    tool_id: tid.clone(),
                    params: request.params.clone(),
                    resolved_handles,
                    confined_output,
                    cancel: job_cancel.clone(),
                };

                tokio::spawn(async move {
                    let _reservation_guard = reservation;
                    let _ = jobs.mark_running(&sid, &jid, 10);
                    let mut worker = tokio::spawn(handler(ctx));
                    let run_result = tokio::select! {
                        biased;
                        () = job_cancel.cancelled() => {
                            worker.abort();
                            Err(StructuredMcpError::job_cancelled(&jid))
                        }
                        timed = tokio::time::timeout(timeout, &mut worker) => {
                            match timed {
                                Ok(Ok(res)) => res,
                                Ok(Err(_join_err)) => Err(
                                    StructuredMcpError::internal_execution_error(
                                        "Async tool handler panicked.",
                                    ),
                                ),
                                Err(_) => {
                                    worker.abort();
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
                            if expected_target.as_ref() != Some(&target) {
                                let _ = jobs.fail_job(
                                    &sid,
                                    &jid,
                                    StructuredMcpError::permission_denied(
                                        "Tool returned an output path outside its reserved confined target.",
                                    ),
                                );
                            } else if let Err(err) = jobs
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
        if !crate::is_safe_boundary_text(&request.job_id)
            || !crate::is_safe_boundary_value(
                &Value::String(request.job_id.clone()),
                false,
                true,
                false,
            )
        {
            return Err(StructuredMcpError::permission_denied(
                "Job identifier failed MCP boundary safety validation.",
            ));
        }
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
        if !crate::is_safe_boundary_text(meta_tool)
            || !crate::is_safe_boundary_value(
                &Value::String(meta_tool.to_owned()),
                false,
                true,
                false,
            )
            || !crate::is_safe_boundary_value(arguments, true, true, false)
        {
            return Err(StructuredMcpError::permission_denied(
                "MCP meta-tool request failed boundary safety validation.",
            ));
        }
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
        expected_target: Option<&ConfinedOutputTarget>,
        output: ToolExecutionOutput,
    ) -> Result<ExecuteResponse, StructuredMcpError> {
        match output {
            ToolExecutionOutput::File {
                target,
                media_type,
                summary,
            } => {
                if expected_target != Some(&target) {
                    return Err(StructuredMcpError::permission_denied(
                        "Tool returned an output path outside its reserved confined target.",
                    ));
                }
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
                let full_scrubbed = crate::scrub_boundary_value_untruncated(&value)?;
                let bounded_output = crate::scrub_boundary_result_value(&full_scrubbed)?;
                let result = self.jobs.register_value_result(
                    session_id,
                    &label,
                    media_type,
                    full_scrubbed,
                    summary,
                )?;
                Ok(ExecuteResponse {
                    ok: true,
                    status: JobStatus::Succeeded,
                    tool_id: tool_id.to_owned(),
                    job_id: None,
                    poll_after_ms: None,
                    output: Some(bounded_output),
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
        if !crate::is_safe_boundary_text(meta_tool)
            || !crate::is_safe_boundary_value(
                &Value::String(meta_tool.to_owned()),
                false,
                true,
                false,
            )
            || !crate::is_safe_boundary_value(arguments, true, true, false)
        {
            return Err(StructuredMcpError::permission_denied(
                "MCP meta-tool request failed boundary safety validation.",
            ));
        }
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
            if !is_safe_remote_tool(&tool) {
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
        Box::pin(async move {
            let listed = self.inner.list_tools(cancel).await?;
            let mut approved = Vec::with_capacity(listed.len());
            for tool in listed {
                if let Some(allow) = &self.allowed_tools {
                    if !allow.contains(&tool.name) {
                        continue;
                    }
                }
                if !is_safe_remote_tool(&tool) {
                    return Err(ModelError::new(ErrorKind::Capability, None));
                }
                approved.push(tool);
            }
            Ok(approved)
        })
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        arguments: &'a Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ModelError>> + Send + 'a>> {
        if let Some(allow) = &self.allowed_tools {
            if !allow.contains(name) {
                return Box::pin(async { Err(ModelError::new(ErrorKind::Capability, None)) });
            }
        }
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
            if !crate::is_safe_boundary_text(tool_id)
                || !crate::is_safe_boundary_value(
                    &Value::String(tool_id.to_owned()),
                    false,
                    true,
                    false,
                )
            {
                return Err(StructuredMcpError::permission_denied(
                    "Tool identifier failed MCP boundary safety validation.",
                ));
            }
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
            if !crate::is_safe_boundary_text(&request.tool_id)
                || !crate::is_safe_boundary_value(
                    &Value::String(request.tool_id.clone()),
                    false,
                    true,
                    false,
                )
                || !crate::is_safe_boundary_value(&request.params, true, true, false)
            {
                return Err(StructuredMcpError::permission_denied(
                    "Legacy MCP arguments failed boundary safety validation.",
                ));
            }

            let (_revision, tools) = self.load_tools(cancel).await?;
            let tool = tools
                .iter()
                .find(|t| t.name == request.tool_id)
                .ok_or_else(|| StructuredMcpError::unknown_tool(&request.tool_id))?;

            let schema = self.remote_to_schema(tool);
            validate_params_against_schema(&schema.input_schema, &request.params)?;

            // Only resolve explicitly declared result-handle params on legacy tools
            // so ordinary legacy parameters (e.g., `include_result: true`) work unmodified.
            let _resolved = self.jobs.resolve_result_handles_with_policy(
                session_id,
                &request.params,
                &schema.result_handle_params,
                false,
            )?;

            // Pre-check handle quota before triggering remote side effects.
            self.jobs.check_handle_quota(session_id)?;

            let raw = self
                .inner
                .call_tool(&request.tool_id, &request.params, cancel)
                .await
                .map_err(model_error_to_structured)?;

            let full_scrubbed = crate::scrub_boundary_value_untruncated(&raw)?;
            let bounded_output = crate::scrub_boundary_result_value(&full_scrubbed)?;
            let result_payload = self.jobs.register_value_result(
                session_id,
                &format!("{}.json", request.tool_id),
                "application/json",
                full_scrubbed,
                None,
            )?;

            Ok(ExecuteResponse {
                ok: true,
                status: JobStatus::Succeeded,
                tool_id: request.tool_id.clone(),
                job_id: None,
                poll_after_ms: None,
                output: Some(bounded_output),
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
            if !crate::is_safe_boundary_text(&request.job_id)
                || !crate::is_safe_boundary_value(
                    &Value::String(request.job_id.clone()),
                    false,
                    true,
                    false,
                )
            {
                return Err(StructuredMcpError::permission_denied(
                    "Job identifier failed MCP boundary safety validation.",
                ));
            }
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

    // 3. String length bounds and pattern matching.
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
        if let Some(pattern) = schema_obj.get("pattern").and_then(Value::as_str) {
            if !matches_schema_pattern(pattern, text) {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    &format!("value does not match required pattern '{pattern}'"),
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
        let properties = schema_obj.get("properties").and_then(Value::as_object);
        if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
            for req in required {
                if let Some(req_key) = req.as_str() {
                    let missing = match obj.get(req_key) {
                        None => true,
                        Some(Value::Null) => {
                            let accepts_null = properties
                                .and_then(|props| props.get(req_key))
                                .and_then(|prop_schema| prop_schema.get("type"))
                                .is_some_and(|t| matches_schema_type(t, &Value::Null));
                            !accepts_null
                        }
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

        let deny_unknown = schema_obj
            .get("additionalProperties")
            .and_then(Value::as_bool)
            == Some(false);

        if deny_unknown {
            let mut allowed_keys: Vec<String> = properties
                .map(|props| props.keys().cloned().collect())
                .unwrap_or_default();
            allowed_keys.sort();
            for key in obj.keys() {
                let known = properties.is_some_and(|props| props.contains_key(key));
                if !known {
                    let field_name = if depth == 0 {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    return Err(StructuredMcpError::unknown_param_with_allowed(
                        &field_name,
                        &allowed_keys,
                    ));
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

    // 7. Composition combinators: allOf, anyOf, oneOf, not.
    if let Some(all_of) = schema_obj.get("allOf").and_then(Value::as_array) {
        for sub in all_of {
            validate_value_against_schema(sub, value, path, depth + 1)?;
        }
    }
    if let Some(any_of) = schema_obj.get("anyOf").and_then(Value::as_array) {
        if !any_of.is_empty() {
            let mut matched = false;
            for sub in any_of {
                if validate_value_against_schema(sub, value, path, depth + 1).is_ok() {
                    matched = true;
                    break;
                }
            }
            if !matched {
                let req_branches: Vec<String> = any_of
                    .iter()
                    .filter_map(|sub| {
                        let obj = sub.as_object()?;
                        if obj.len() == 1 {
                            let reqs = obj.get("required")?.as_array()?;
                            let keys: Vec<&str> = reqs.iter().filter_map(Value::as_str).collect();
                            if !keys.is_empty() {
                                return Some(keys.join("+"));
                            }
                        }
                        None
                    })
                    .collect();
                if req_branches.len() == any_of.len() {
                    return Err(StructuredMcpError::missing_required_param(&format!(
                        "one of ({})",
                        req_branches.join(" | ")
                    )));
                }
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    "value did not satisfy any allowed schema alternative (anyOf)",
                ));
            }
        }
    }
    if let Some(one_of) = schema_obj.get("oneOf").and_then(Value::as_array) {
        if !one_of.is_empty() {
            let mut match_count = 0usize;
            for sub in one_of {
                if validate_value_against_schema(sub, value, path, depth + 1).is_ok() {
                    match_count += 1;
                }
            }
            if match_count == 0 {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    "value did not satisfy any allowed schema alternative (oneOf)",
                ));
            }
            if match_count > 1 {
                return Err(StructuredMcpError::invalid_param_range(
                    path,
                    "value satisfied multiple mutually exclusive schema alternatives (oneOf)",
                ));
            }
        }
    }
    if let Some(not_schema) = schema_obj.get("not") {
        if validate_value_against_schema(not_schema, value, path, depth + 1).is_ok() {
            return Err(StructuredMcpError::invalid_param_range(
                path,
                "value matched forbidden 'not' schema constraint",
            ));
        }
    }

    Ok(())
}

const MAX_REGEX_STEPS: usize = 10_000;

fn has_unescaped_trailing_dollar(pattern: &str) -> bool {
    let Some(prefix) = pattern.strip_suffix('$') else {
        return false;
    };
    let trailing_backslashes = prefix.chars().rev().take_while(|&c| c == '\\').count();
    trailing_backslashes % 2 == 0
}

/// Pure-stdlib anchored pattern matcher covering the JSON Schema regex patterns
/// declared across EOStage MCP tool contracts (`^[0-9]{8}$`, `^job_[a-f0-9]{32}$`,
/// `^res_[a-f0-9]{32}$`, and general anchored literal/character-class/quantifier patterns).
fn matches_schema_pattern(pattern: &str, text: &str) -> bool {
    match pattern {
        "^[0-9]{8}$" => text.len() == 8 && text.bytes().all(|b| b.is_ascii_digit()),
        "^job_[a-f0-9]{32}$" => text
            .strip_prefix("job_")
            .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(is_lower_hex)),
        "^res_[a-f0-9]{32}$" => text
            .strip_prefix("res_")
            .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(is_lower_hex)),
        _ => {
            let anchored_start = pattern.starts_with('^');
            let after_start = pattern.strip_prefix('^').unwrap_or(pattern);
            let anchored_end = has_unescaped_trailing_dollar(after_start);
            let inner = if anchored_end {
                after_start.strip_suffix('$').unwrap_or(after_start)
            } else {
                after_start
            };
            let Some(tokens) = parse_simple_regex(inner) else {
                return true;
            };
            let chars: Vec<char> = text.chars().collect();
            let mut steps = 0usize;
            if anchored_start && anchored_end {
                match_regex_tokens(&tokens, &chars, 0, true, &mut steps).unwrap_or(false)
            } else if anchored_start {
                match_regex_tokens(&tokens, &chars, 0, false, &mut steps).unwrap_or(false)
            } else {
                for start in 0..=chars.len() {
                    match match_regex_tokens(&tokens, &chars, start, anchored_end, &mut steps) {
                        Some(true) => return true,
                        Some(false) => continue,
                        None => return false,
                    }
                }
                false
            }
        }
    }
}

fn is_lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

#[derive(Clone)]
enum ClassItem {
    Range(char, char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

impl ClassItem {
    fn matches(&self, ch: char) -> bool {
        match self {
            Self::Range(lo, hi) => ch >= *lo && ch <= *hi,
            Self::Digit => ch.is_ascii_digit(),
            Self::NonDigit => !ch.is_ascii_digit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
            Self::NonWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            Self::Space => ch.is_whitespace(),
            Self::NonSpace => !ch.is_whitespace(),
        }
    }
}

#[derive(Clone)]
enum RegexAtom {
    Literal(char),
    AnyChar,
    Class {
        items: Vec<ClassItem>,
        negated: bool,
    },
}

impl RegexAtom {
    fn matches(&self, ch: char) -> bool {
        match self {
            Self::Literal(c) => *c == ch,
            Self::AnyChar => true,
            Self::Class { items, negated } => {
                let matched = items.iter().any(|item| item.matches(ch));
                if *negated {
                    !matched
                } else {
                    matched
                }
            }
        }
    }
}

#[derive(Clone)]
struct RegexToken {
    atom: RegexAtom,
    min: usize,
    max: Option<usize>,
}

fn parse_class_escape(escaped: char) -> Option<ClassItem> {
    match escaped {
        'd' => Some(ClassItem::Digit),
        'D' => Some(ClassItem::NonDigit),
        'w' => Some(ClassItem::Word),
        'W' => Some(ClassItem::NonWord),
        's' => Some(ClassItem::Space),
        'S' => Some(ClassItem::NonSpace),
        't' => Some(ClassItem::Range('\t', '\t')),
        'n' => Some(ClassItem::Range('\n', '\n')),
        'r' => Some(ClassItem::Range('\r', '\r')),
        other if other.is_ascii_alphanumeric() => None,
        other => Some(ClassItem::Range(other, other)),
    }
}

fn parse_simple_regex(pattern: &str) -> Option<Vec<RegexToken>> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < chars.len() {
        let atom = match chars[i] {
            '\\' => {
                i += 1;
                let escaped = *chars.get(i)?;
                i += 1;
                match escaped {
                    'd' => RegexAtom::Class {
                        items: vec![ClassItem::Digit],
                        negated: false,
                    },
                    'D' => RegexAtom::Class {
                        items: vec![ClassItem::NonDigit],
                        negated: false,
                    },
                    'w' => RegexAtom::Class {
                        items: vec![ClassItem::Word],
                        negated: false,
                    },
                    'W' => RegexAtom::Class {
                        items: vec![ClassItem::NonWord],
                        negated: false,
                    },
                    's' => RegexAtom::Class {
                        items: vec![ClassItem::Space],
                        negated: false,
                    },
                    'S' => RegexAtom::Class {
                        items: vec![ClassItem::NonSpace],
                        negated: false,
                    },
                    't' => RegexAtom::Literal('\t'),
                    'n' => RegexAtom::Literal('\n'),
                    'r' => RegexAtom::Literal('\r'),
                    other if other.is_ascii_alphanumeric() => return None,
                    other => RegexAtom::Literal(other),
                }
            }
            '.' => {
                i += 1;
                RegexAtom::AnyChar
            }
            '[' => {
                i += 1;
                let negated = if i < chars.len() && chars[i] == '^' {
                    i += 1;
                    true
                } else {
                    false
                };
                let mut items = Vec::new();
                while i < chars.len() && chars[i] != ']' {
                    let first_item = if chars[i] == '\\' {
                        i += 1;
                        let escaped = *chars.get(i)?;
                        i += 1;
                        parse_class_escape(escaped)?
                    } else {
                        let ch = chars[i];
                        i += 1;
                        ClassItem::Range(ch, ch)
                    };
                    if let ClassItem::Range(start, end_eq) = first_item {
                        if start == end_eq
                            && i + 1 < chars.len()
                            && chars[i] == '-'
                            && chars[i + 1] != ']'
                        {
                            i += 1; // skip '-'
                            let end_char = if chars[i] == '\\' {
                                i += 1;
                                let escaped = *chars.get(i)?;
                                i += 1;
                                match parse_class_escape(escaped)? {
                                    ClassItem::Range(c, c2) if c == c2 => c,
                                    _ => return None,
                                }
                            } else {
                                let c = chars[i];
                                i += 1;
                                c
                            };
                            items.push(ClassItem::Range(start, end_char));
                            continue;
                        }
                    }
                    items.push(first_item);
                }
                if items.is_empty() || i >= chars.len() || chars[i] != ']' {
                    return None;
                }
                i += 1;
                RegexAtom::Class { items, negated }
            }
            '(' | ')' | '|' => return None,
            ch => {
                i += 1;
                RegexAtom::Literal(ch)
            }
        };
        let (min, max) = if i < chars.len() {
            match chars[i] {
                '?' => {
                    i += 1;
                    (0, Some(1))
                }
                '*' => {
                    i += 1;
                    (0, None)
                }
                '+' => {
                    i += 1;
                    (1, None)
                }
                '{' => {
                    i += 1;
                    let start = i;
                    while i < chars.len() && chars[i] != '}' {
                        i += 1;
                    }
                    if i >= chars.len() {
                        return None;
                    }
                    let spec: String = chars[start..i].iter().collect();
                    i += 1;
                    if let Some((a, b)) = spec.split_once(',') {
                        let lo = a.parse::<usize>().ok()?;
                        let hi = if b.is_empty() {
                            None
                        } else {
                            Some(b.parse::<usize>().ok()?)
                        };
                        (lo, hi)
                    } else {
                        let exact = spec.parse::<usize>().ok()?;
                        (exact, Some(exact))
                    }
                }
                _ => (1, Some(1)),
            }
        } else {
            (1, Some(1))
        };
        out.push(RegexToken { atom, min, max });
    }
    Some(out)
}

fn match_regex_tokens(
    tokens: &[RegexToken],
    chars: &[char],
    pos: usize,
    must_reach_end: bool,
    steps: &mut usize,
) -> Option<bool> {
    *steps += 1;
    if *steps > MAX_REGEX_STEPS {
        return None;
    }
    let Some((first, rest)) = tokens.split_first() else {
        return Some(!must_reach_end || pos == chars.len());
    };
    let max_possible = first
        .max
        .map_or(chars.len() - pos, |m| m.min(chars.len() - pos));
    let mut matched = 0usize;
    while matched < max_possible && first.atom.matches(chars[pos + matched]) {
        matched += 1;
    }
    if matched < first.min {
        return Some(false);
    }
    for take in (first.min..=matched).rev() {
        match match_regex_tokens(rest, chars, pos + take, must_reach_end, steps)? {
            true => return Some(true),
            false => continue,
        }
    }
    Some(false)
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
    let output_name_opt = match params.get("output_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.as_str()),
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type(
                "output_name",
                "string",
            ));
        }
    };

    if let Some(spec) = spec {
        let allowed_refs: Vec<&str> = spec.allowed_extensions.iter().map(String::as_str).collect();
        match output_name_opt {
            Some(name) => {
                if let Some(root) = session_output_root {
                    let target = resolve_confined_output_path(root, name, &allowed_refs)?;
                    return Ok(Some(target));
                }
                let _ = validate_output_name(name, &allowed_refs)?;
                return Err(StructuredMcpError::internal_execution_error(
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

pub fn normalize_meta_tool_name(name: &str) -> Option<&'static str> {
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
    const ALLOWED_CATALOG_FIELDS: &[&str] = &[
        "category",
        "cursor",
        "execution_mode",
        "group",
        "limit",
        "pack_id",
        "query",
    ];
    for key in obj.keys() {
        if !ALLOWED_CATALOG_FIELDS.contains(&key.as_str()) {
            let allowed: Vec<String> = ALLOWED_CATALOG_FIELDS
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            return Err(StructuredMcpError::unknown_param_with_allowed(
                key, &allowed,
            ));
        }
    }

    let parse_opt_string = |key: &str| -> Result<Option<String>, StructuredMcpError> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(StructuredMcpError::invalid_param_type(key, "string")),
        }
    };

    let query = parse_opt_string("query")?;
    let group_val = parse_opt_string("group")?;
    let category_val = parse_opt_string("category")?;
    let group = match (group_val, category_val) {
        (Some(g), Some(c)) => {
            if g.eq_ignore_ascii_case(&c) {
                Some(g)
            } else {
                return Err(StructuredMcpError::invalid_param_range(
                    "category",
                    "conflicting 'group' and 'category' filters cannot be specified together",
                ));
            }
        }
        (Some(g), None) => Some(g),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };
    let pack_id = parse_opt_string("pack_id")?;
    let cursor = parse_opt_string("cursor")?;

    let execution_mode = match obj.get("execution_mode") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match s.as_str() {
            "sync_read" => Some(ExecutionMode::SyncRead),
            "async_job" => Some(ExecutionMode::AsyncJob),
            _ => {
                return Err(StructuredMcpError::invalid_param_range(
                    "execution_mode",
                    "must be one of 'sync_read' or 'async_job'",
                ));
            }
        },
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type(
                "execution_mode",
                "string",
            ));
        }
    };

    let limit = match obj.get("limit") {
        None | Some(Value::Null) => None,
        Some(v) if v.is_i64() || v.is_u64() => {
            let Some(n) = v.as_u64() else {
                return Err(StructuredMcpError::invalid_param_range(
                    "limit",
                    "must be between 1 and 100",
                ));
            };
            let converted = usize::try_from(n).map_err(|_| {
                StructuredMcpError::invalid_param_range("limit", "must be between 1 and 100")
            })?;
            Some(converted)
        }
        Some(_) => {
            return Err(StructuredMcpError::invalid_param_type("limit", "integer"));
        }
    };

    Ok(CatalogRequest {
        query,
        group,
        pack_id,
        execution_mode,
        cursor,
        limit,
    })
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
            return Err(StructuredMcpError::unknown_param_with_allowed(
                key,
                &["tool_id".to_owned()],
            ));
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
    const ALLOWED_EXECUTE_FIELDS: &[&str] = &["idempotency_key", "params", "tool_id"];
    for key in obj.keys() {
        if !ALLOWED_EXECUTE_FIELDS.contains(&key.as_str()) {
            let allowed: Vec<String> = ALLOWED_EXECUTE_FIELDS
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            return Err(StructuredMcpError::unknown_param_with_allowed(
                key, &allowed,
            ));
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
    const ALLOWED_JOB_FIELDS: &[&str] = &["action", "job_id"];
    for key in obj.keys() {
        if !ALLOWED_JOB_FIELDS.contains(&key.as_str()) {
            let allowed: Vec<String> = ALLOWED_JOB_FIELDS.iter().map(|s| (*s).to_owned()).collect();
            return Err(StructuredMcpError::unknown_param_with_allowed(
                key, &allowed,
            ));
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

fn is_safe_remote_tool(tool: &RemoteTool) -> bool {
    crate::is_safe_boundary_text(&tool.name)
        && crate::is_safe_boundary_value(&Value::String(tool.name.clone()), false, true, false)
        && crate::is_safe_boundary_text(&tool.description)
        && crate::is_safe_boundary_value(
            &Value::String(tool.description.clone()),
            false,
            true,
            false,
        )
        && crate::is_safe_boundary_value(&tool.input_schema, false, true, false)
}

fn idempotent_snapshot_to_response(
    tool_id: &str,
    snap: JobSnapshot,
) -> Result<ExecuteResponse, StructuredMcpError> {
    match snap.status {
        JobStatus::Failed | JobStatus::TimedOut | JobStatus::Cancelled => {
            Err(snap.error.unwrap_or_else(|| {
                StructuredMcpError::internal_execution_error(
                    "Previous idempotent execution ended in a terminal error state.",
                )
            }))
        }
        JobStatus::Queued | JobStatus::Running | JobStatus::Succeeded => Ok(ExecuteResponse {
            ok: true,
            status: snap.status,
            tool_id: tool_id.to_owned(),
            job_id: Some(snap.job_id),
            poll_after_ms: Some(DEFAULT_POLL_AFTER_MS),
            output: None,
            result: snap.result,
        }),
    }
}

fn collect_native_handle_params(schema: &CatalogToolSchema, params: &Value) -> Vec<String> {
    let mut keys: Vec<String> = schema.result_handle_params.clone();
    let properties = schema
        .input_schema
        .get("properties")
        .and_then(Value::as_object);
    if let Some(obj) = params.as_object() {
        for key in obj.keys() {
            if !key.ends_with("_result") || keys.iter().any(|existing| existing == key) {
                continue;
            }
            let accepts_string = properties
                .and_then(|props| props.get(key))
                .and_then(|prop_schema| prop_schema.get("type"))
                .is_none_or(|t| matches_schema_type(t, &Value::String(String::new())));
            if accepts_string {
                keys.push(key.clone());
            }
        }
    }
    keys
}

/// Computes a deterministic SHA-256 over canonical key-sorted JSON so
/// idempotency checks remain invariant even if `serde_json/preserve_order` is
/// enabled anywhere in the workspace.
fn canonical_params_sha256(value: &Value) -> String {
    let mut out = Vec::with_capacity(256);
    write_canonical_json(value, &mut out);
    sha256_hex(&out)
}

fn write_canonical_json(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Object(map) => {
            out.push(b'{');
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            for (idx, (k, v)) in entries.into_iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                if let Ok(encoded_key) = serde_json::to_vec(k) {
                    out.extend_from_slice(&encoded_key);
                }
                out.push(b':');
                write_canonical_json(v, out);
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                write_canonical_json(item, out);
            }
            out.push(b']');
        }
        other => {
            if let Ok(encoded) = serde_json::to_vec(other) {
                out.extend_from_slice(&encoded);
            }
        }
    }
}

/// Extracts result-handle parameter names from a legacy flat MCP tool's JSON
/// Schema. Only string properties whose schema explicitly declares a `^res_`
/// handle pattern or `format: "eostage-result-handle"` are treated as handles,
/// preserving compatibility with ordinary legacy `*_result` parameters.
fn extract_result_handle_params(input_schema: &Value) -> Vec<String> {
    let Some(props) = input_schema.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut names: Vec<String> = props
        .iter()
        .filter(|(_, prop_schema)| is_explicit_result_handle_schema(prop_schema))
        .map(|(key, _)| key.clone())
        .collect();
    names.sort();
    names
}

fn is_explicit_result_handle_schema(prop_schema: &Value) -> bool {
    let Some(obj) = prop_schema.as_object() else {
        return false;
    };
    let accepts_string = obj
        .get("type")
        .is_some_and(|t| matches_schema_type(t, &Value::String(String::new())));
    if !accepts_string {
        return false;
    }
    let has_res_pattern = obj
        .get("pattern")
        .and_then(Value::as_str)
        .is_some_and(|p| p.starts_with("^res_"));
    let has_handle_format = obj
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|f| f == "eostage-result-handle");
    has_res_pattern || has_handle_format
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
                    "category": { "type": "string", "maxLength": 64 },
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
                &json!({"path": "relative_file.json"}),
                &cancel,
            )
            .await
            .expect_err("read_result must reject raw path field");
        assert_eq!(path_err.code, McpErrorCode::UnknownParam);
        assert_eq!(path_err.field.as_deref(), Some("path"));

        let abs_path_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "read_result",
                &json!({"path": "/etc/passwd"}),
                &cancel,
            )
            .await
            .expect_err("read_result must reject absolute host path at boundary");
        assert_eq!(abs_path_err.code, McpErrorCode::PermissionDenied);
        assert!(!abs_path_err.recoverable);
        assert!(!abs_path_err.message.contains("/etc/passwd"));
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
                            "track": { "type": "integer", "minimum": 1, "maximum": 175 },
                            "include_result": { "type": "boolean" },
                            "optional_result": { "type": ["string", "null"] }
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

        // Direct McpClient backward-compatible methods enforce allowed_tools.
        let legacy_tools = McpClient::list_tools(&adapter, &cancel)
            .await
            .expect("legacy list_tools");
        assert_eq!(legacy_tools.len(), 1);
        assert_eq!(legacy_tools[0].name, "search_scenes");

        let blocked_direct = McpClient::call_tool(&adapter, "blocked_tool", &json!({}), &cancel)
            .await
            .expect_err("direct call_tool must respect allowed_tools");
        assert_eq!(blocked_direct.kind, ErrorKind::Capability);
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        // Catalog-first mode respects allowlist and returns compact summaries.
        let cat = CatalogMcpClient::catalog(&adapter, &CatalogRequest::default(), &cancel)
            .await
            .expect("catalog");
        assert_eq!(cat.total_matched, 1);
        assert_eq!(cat.items[0].tool_id, "search_scenes");
        assert_eq!(cat.items[0].group, "satellite_search");
        assert_eq!(cat.items[0].tier, CatalogToolTier::Confirm);
        assert!(cat.items[0].produces_result_handle);

        // Ordinary legacy `include_result: true` and `optional_result: null` work unmodified.
        let legacy_ok = CatalogMcpClient::execute(
            &adapter,
            &session,
            &ExecuteRequest {
                tool_id: "search_scenes".into(),
                params: json!({
                    "track": 12,
                    "include_result": true,
                    "optional_result": null
                }),
                idempotency_key: None,
            },
            &cancel,
        )
        .await
        .expect("ordinary legacy *_result params must not be hijacked as handles");
        assert_eq!(legacy_ok.status, JobStatus::Succeeded);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Schema lookup works for allowed tool and returns UnknownTool for blocked tool.
        let schema = CatalogMcpClient::schema(&adapter, "search_scenes", &cancel)
            .await
            .expect("schema");
        assert_eq!(schema.tool_id, "search_scenes");
        assert!(schema.result_handle_params.is_empty());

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
        assert_eq!(calls.load(Ordering::Relaxed), 1);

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
        assert_eq!(calls.load(Ordering::Relaxed), 2);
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

    #[tokio::test]
    async fn p1_2_missing_session_output_root_is_non_recoverable() {
        let jobs = Arc::new(SessionJobRegistry::default());
        let mut dispatcher = CatalogDispatcher::new(1, jobs, None);
        dispatcher.register_tool(
            CatalogToolSchema {
                ok: true,
                tool_id: "insar.write_disk".into(),
                pack_id: None,
                title: "Write Disk".into(),
                group: "geo_compute".into(),
                version: "1.0.0".into(),
                execution_mode: ExecutionMode::SyncRead,
                tier: CatalogToolTier::Confirm,
                required_permissions: vec!["task.commit".into()],
                result_handle_params: vec![],
                output_confinement: Some(OutputConfinementSpec {
                    requires_output_name: true,
                    allowed_extensions: vec![".json".into()],
                }),
                input_schema: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["output_name"],
                    "properties": {
                        "output_name": { "type": "string", "minLength": 1 }
                    }
                }),
                output_schema: None,
                summary: "Disk writing tool.".into(),
            },
            Duration::from_secs(5),
            Arc::new(|_ctx| {
                Box::pin(async {
                    Ok(ToolExecutionOutput::Value {
                        label: "unused.json".into(),
                        media_type: "application/json".into(),
                        value: json!({}),
                        summary: None,
                    })
                })
            }),
        );

        let session = SessionId::generate();
        let cancel = CancellationToken::new();
        let err = dispatcher
            .execute(
                &session,
                &ExecuteRequest {
                    tool_id: "insar.write_disk".into(),
                    params: json!({"output_name": "valid.json"}),
                    idempotency_key: None,
                },
                &cancel,
            )
            .await
            .expect_err("missing session_output_root must fail non-recoverably");
        assert_eq!(err.code, McpErrorCode::InternalExecutionError);
        assert!(!err.recoverable);
    }

    #[tokio::test]
    async fn p1_3_boundary_filter_runs_first_and_errors_never_echo_secrets() {
        let jobs = Arc::new(SessionJobRegistry::default());
        let dispatcher = CatalogDispatcher::new(1, jobs, None);
        let session = SessionId::generate();
        let cancel = CancellationToken::new();

        // Sensitive credential in unknown argument key must fail at boundary with zero echo.
        let key_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "catalog",
                &json!({"Bearer_sk-proj-FAKE1234567890abcdef": "x"}),
                &cancel,
            )
            .await
            .expect_err("credential key must be rejected");
        assert_eq!(key_err.code, McpErrorCode::PermissionDenied);
        assert!(!key_err.recoverable);
        let serialized_key_err = key_err.to_json_value().to_string();
        assert!(!serialized_key_err.contains("sk-proj-FAKE1234567890abcdef"));

        // Host path in `tool_id` must be rejected at boundary without echoing.
        let tool_err = dispatcher
            .execute(
                &session,
                &ExecuteRequest {
                    tool_id: "/Users/alice/private/tool".into(),
                    params: json!({}),
                    idempotency_key: None,
                },
                &cancel,
            )
            .await
            .expect_err("host path in tool_id must fail");
        assert_eq!(tool_err.code, McpErrorCode::PermissionDenied);
        assert!(!tool_err
            .to_json_value()
            .to_string()
            .contains("/Users/alice"));

        // Credential in `job_id` must be rejected at boundary without echoing.
        let job_err = dispatcher
            .job(
                &session,
                &JobRequest {
                    job_id: "tok_FAKE9876543210abc".into(),
                    action: JobAction::Status,
                },
            )
            .expect_err("token in job_id must fail");
        assert_eq!(job_err.code, McpErrorCode::PermissionDenied);
        assert!(!job_err
            .to_json_value()
            .to_string()
            .contains("tok_FAKE9876543210abc"));

        // Direct StructuredMcpError constructors also sanitize secrets and omit unsafe `.field`.
        let direct = StructuredMcpError::unknown_param("Authorization: Bearer sk-proj-FAKE123456");
        let direct_str = direct.to_json_value().to_string();
        assert!(!direct_str.contains("sk-proj-FAKE123456"));
        assert!(direct.field.is_none());
    }

    #[tokio::test]
    async fn p1_4_approved_tools_composes_with_legacy_catalog_adapter() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mock = MockLegacyClient {
            calls: Arc::clone(&calls),
            tools: vec![
                RemoteTool {
                    name: "query_catalog".into(),
                    description: "Query remote catalog.".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["q"],
                        "properties": {
                            "q": { "type": "string" },
                            "prev_result": { "type": "string", "pattern": "^res_[a-f0-9]{32}$" }
                        }
                    }),
                },
                RemoteTool {
                    name: "unapproved_exec".into(),
                    description: "Hidden.".into(),
                    input_schema: json!({"type": "object"}),
                },
            ],
        };

        let approved =
            crate::ApprovedTools::new(mock, vec!["query_catalog".into()], Duration::from_secs(2));
        let adapter = LegacyMcpCatalogAdapter::new(approved).with_group("approved_legacy");
        let session = SessionId::generate();
        let cancel = CancellationToken::new();

        let cat = CatalogMcpClient::catalog(&adapter, &CatalogRequest::default(), &cancel)
            .await
            .expect("catalog via ApprovedTools");
        assert_eq!(cat.total_matched, 1);
        assert_eq!(cat.items[0].tool_id, "query_catalog");
        assert_eq!(cat.items[0].accepts_result_handles, vec!["prev_result"]);

        let ok = CatalogMcpClient::execute(
            &adapter,
            &session,
            &ExecuteRequest {
                tool_id: "query_catalog".into(),
                params: json!({"q": "sentinel-1"}),
                idempotency_key: None,
            },
            &cancel,
        )
        .await
        .expect("execute via ApprovedTools");
        assert_eq!(ok.status, JobStatus::Succeeded);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn p1_5_panic_catch_file_idempotency_and_output_reservation() {
        let root = TempDirGuard::new("p1_5");
        let jobs = Arc::new(SessionJobRegistry::default());
        let mut dispatcher =
            CatalogDispatcher::new(1, Arc::clone(&jobs), Some(root.path().to_path_buf()));

        // 1. Panicking async handler must transition to Failed (never wedge in Running).
        dispatcher.register_tool(
            CatalogToolSchema {
                ok: true,
                tool_id: "insar.panics".into(),
                pack_id: None,
                title: "Panicking Tool".into(),
                group: "geo_compute".into(),
                version: "1.0.0".into(),
                execution_mode: ExecutionMode::AsyncJob,
                tier: CatalogToolTier::Confirm,
                required_permissions: vec!["task.commit".into()],
                result_handle_params: vec![],
                output_confinement: None,
                input_schema: json!({"type": "object", "additionalProperties": false}),
                output_schema: None,
                summary: "Intentionally panics.".into(),
            },
            Duration::from_secs(5),
            Arc::new(|_ctx| {
                Box::pin(async move {
                    panic!("simulated worker panic");
                })
            }),
        );

        // 2. Slow file-writing async tool for idempotency & concurrent reservation tests.
        let write_runs = Arc::new(AtomicUsize::new(0));
        let write_runs_clone = Arc::clone(&write_runs);
        dispatcher.register_tool(
            CatalogToolSchema {
                ok: true,
                tool_id: "insar.write_file".into(),
                pack_id: None,
                title: "Write File".into(),
                group: "geo_compute".into(),
                version: "1.0.0".into(),
                execution_mode: ExecutionMode::AsyncJob,
                tier: CatalogToolTier::Confirm,
                required_permissions: vec!["task.commit".into()],
                result_handle_params: vec![],
                output_confinement: Some(OutputConfinementSpec {
                    requires_output_name: true,
                    allowed_extensions: vec![".json".into()],
                }),
                input_schema: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["output_name", "tag"],
                    "properties": {
                        "output_name": { "type": "string", "minLength": 1 },
                        "tag": { "type": "string", "minLength": 1 }
                    }
                }),
                output_schema: None,
                summary: "Writes confined JSON output.".into(),
            },
            Duration::from_secs(5),
            Arc::new(move |ctx| {
                let counter = Arc::clone(&write_runs_clone);
                Box::pin(async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    let target = ctx.confined_output.ok_or_else(|| {
                        StructuredMcpError::internal_execution_error("missing target")
                    })?;
                    let mut f = target.create_new_file()?;
                    f.write_all(br#"{"written":true}"#).map_err(|_| {
                        StructuredMcpError::internal_execution_error("write failed")
                    })?;
                    Ok(ToolExecutionOutput::File {
                        target,
                        media_type: "application/json".into(),
                        summary: None,
                    })
                })
            }),
        );

        let session = SessionId::generate();
        let cancel = CancellationToken::new();

        // Panic catch check.
        let panic_exec = dispatcher
            .execute(
                &session,
                &ExecuteRequest {
                    tool_id: "insar.panics".into(),
                    params: json!({}),
                    idempotency_key: None,
                },
                &cancel,
            )
            .await
            .expect("dispatch panicking tool");
        let panic_job_id = panic_exec.job_id.expect("panic job id");
        let mut failed_seen = false;
        for _ in 0..40 {
            let snap = dispatcher
                .job(
                    &session,
                    &JobRequest {
                        job_id: panic_job_id.clone(),
                        action: JobAction::Status,
                    },
                )
                .expect("poll panicking job");
            if snap.status == JobStatus::Failed {
                let err = snap.error.expect("panic error");
                assert_eq!(err.code, McpErrorCode::InternalExecutionError);
                assert!(!err.recoverable);
                failed_seen = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(failed_seen, "panicking async handler must settle to Failed");

        // Start file-writing job with idempotency key.
        let req = ExecuteRequest {
            tool_id: "insar.write_file".into(),
            params: json!({"output_name": "out.json", "tag": "v1"}),
            idempotency_key: Some("write-key-1".into()),
        };
        let first = dispatcher
            .execute(&session, &req, &cancel)
            .await
            .expect("first");
        let first_job_id = first.job_id.clone().expect("first job id");

        // Concurrent DIFFERENT call targeting the SAME `output_name` must immediately
        // get `OutputFileExists` due to in-flight output reservation!
        let race_err = dispatcher
            .execute(
                &session,
                &ExecuteRequest {
                    tool_id: "insar.write_file".into(),
                    params: json!({"output_name": "out.json", "tag": "v2"}),
                    idempotency_key: Some("write-key-other".into()),
                },
                &cancel,
            )
            .await
            .expect_err("concurrent writer on same output_name must be rejected by reservation");
        assert_eq!(race_err.code, McpErrorCode::OutputFileExists);
        assert!(race_err.recoverable);

        // Wait for first job to finish writing `out.json` to disk.
        let mut succeeded = false;
        for _ in 0..40 {
            let snap = dispatcher
                .job(
                    &session,
                    &JobRequest {
                        job_id: first_job_id.clone(),
                        action: JobAction::Result,
                    },
                )
                .expect("poll first write");
            if snap.status == JobStatus::Succeeded {
                succeeded = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(succeeded, "file-writing job should succeed");
        assert_eq!(write_runs.load(Ordering::SeqCst), 1);

        // Retrying with the SAME idempotency key + SAME params after file exists on disk
        // must return the cached succeeded job instead of failing with OutputFileExists!
        let retry = dispatcher
            .execute(&session, &req, &cancel)
            .await
            .expect("idempotent retry after file creation must succeed");
        assert_eq!(retry.job_id.as_deref(), Some(first_job_id.as_str()));
        assert_eq!(retry.status, JobStatus::Succeeded);
        assert!(retry.result.is_some());
        assert_eq!(write_runs.load(Ordering::SeqCst), 1);

        // Reusing the SAME idempotency key with DIFFERENT params must fail with InvalidParamRange!
        let mismatch = dispatcher
            .execute(
                &session,
                &ExecuteRequest {
                    tool_id: "insar.write_file".into(),
                    params: json!({"output_name": "out.json", "tag": "DIFFERENT"}),
                    idempotency_key: Some("write-key-1".into()),
                },
                &cancel,
            )
            .await
            .expect_err("idempotency key reuse with different params must be rejected");
        assert_eq!(mismatch.code, McpErrorCode::InvalidParamRange);
        assert_eq!(mismatch.field.as_deref(), Some("idempotency_key"));
    }

    #[tokio::test]
    async fn p2_2_catalog_parser_field_accuracy_non_string_output_and_nullable_required() {
        let jobs = Arc::new(SessionJobRegistry::default());
        let dispatcher = CatalogDispatcher::new(1, jobs, None);
        let session = SessionId::generate();
        let cancel = CancellationToken::new();

        // Descriptor includes `category`.
        let descriptors = catalog_meta_tool_descriptors();
        let cat_desc = descriptors
            .iter()
            .find(|d| d.name == META_TOOL_CATALOG)
            .expect("catalog descriptor");
        assert!(cat_desc.input_schema["properties"]
            .get("category")
            .is_some());

        // Invalid `execution_mode` returns InvalidParamRange on field `execution_mode`.
        let mode_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "catalog",
                &json!({"execution_mode": "bogus"}),
                &cancel,
            )
            .await
            .expect_err("invalid execution_mode must fail");
        assert_eq!(mode_err.code, McpErrorCode::InvalidParamRange);
        assert_eq!(mode_err.field.as_deref(), Some("execution_mode"));

        // Negative `limit` returns InvalidParamRange on field `limit`.
        let neg_err = dispatcher
            .dispatch_meta_tool(&session, "catalog", &json!({"limit": -5}), &cancel)
            .await
            .expect_err("negative limit must fail");
        assert_eq!(neg_err.code, McpErrorCode::InvalidParamRange);
        assert_eq!(neg_err.field.as_deref(), Some("limit"));

        // Conflicting `group` and `category` returns InvalidParamRange.
        let conflict_err = dispatcher
            .dispatch_meta_tool(
                &session,
                "catalog",
                &json!({"group": "a", "category": "b"}),
                &cancel,
            )
            .await
            .expect_err("conflicting group and category must fail");
        assert_eq!(conflict_err.code, McpErrorCode::InvalidParamRange);

        // Non-string `output_name` returns InvalidParamType("output_name", "string").
        let non_str = prepare_confined_output(None, None, &json!({"output_name": 123}))
            .expect_err("non-string output_name must fail with InvalidParamType");
        assert_eq!(non_str.code, McpErrorCode::InvalidParamType);
        assert_eq!(non_str.field.as_deref(), Some("output_name"));

        // Nullable required property accepts `null` when schema explicitly allows `null`.
        let nullable_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["opt_id"],
            "properties": {
                "opt_id": { "type": ["string", "null"] }
            }
        });
        validate_params_against_schema(&nullable_schema, &json!({"opt_id": null}))
            .expect("nullable required property must accept null");
    }

    #[tokio::test]
    async fn sensitive_summary_metadata_is_redacted_across_execute_job_and_read_result() {
        let root = TempDirGuard::new("summary_e2e");
        let jobs = Arc::new(SessionJobRegistry::default());
        let mut dispatcher =
            CatalogDispatcher::new(1, Arc::clone(&jobs), Some(root.path().to_path_buf()));

        let sensitive_key = format!("{}_{}", "api", "key");
        let secret_val = format!("{}_{}", "sample", "e2e_summary_secret");
        let sync_key = sensitive_key.clone();
        let sync_val = secret_val.clone();

        dispatcher.register_tool(
            CatalogToolSchema {
                ok: true,
                tool_id: "insar.sync_summary".into(),
                pack_id: None,
                title: "Sync Summary".into(),
                group: "geo_compute".into(),
                version: "1.0.0".into(),
                execution_mode: ExecutionMode::SyncRead,
                tier: CatalogToolTier::Read,
                required_permissions: vec!["data.read".into()],
                result_handle_params: vec![],
                output_confinement: None,
                input_schema: json!({"type": "object", "additionalProperties": false}),
                output_schema: None,
                summary: "Returns sync result with sensitive summary.".into(),
            },
            Duration::from_secs(5),
            Arc::new(move |_ctx| {
                let k = sync_key.clone();
                let v = sync_val.clone();
                Box::pin(async move {
                    let mut m = serde_json::Map::new();
                    m.insert(k, Value::String(v));
                    m.insert("ok_count".into(), json!(3));
                    Ok(ToolExecutionOutput::Value {
                        label: "sync.json".into(),
                        media_type: "application/json".into(),
                        value: json!({"ok": true}),
                        summary: Some(Value::Object(m)),
                    })
                })
            }),
        );

        let async_key = sensitive_key.clone();
        let async_val = secret_val.clone();
        dispatcher.register_tool(
            CatalogToolSchema {
                ok: true,
                tool_id: "insar.async_file_summary".into(),
                pack_id: None,
                title: "Async File Summary".into(),
                group: "geo_compute".into(),
                version: "1.0.0".into(),
                execution_mode: ExecutionMode::AsyncJob,
                tier: CatalogToolTier::Confirm,
                required_permissions: vec!["task.commit".into()],
                result_handle_params: vec![],
                output_confinement: Some(OutputConfinementSpec {
                    requires_output_name: true,
                    allowed_extensions: vec![".json".into()],
                }),
                input_schema: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["output_name"],
                    "properties": {
                        "output_name": { "type": "string", "minLength": 1 }
                    }
                }),
                output_schema: None,
                summary: "Writes file with sensitive summary.".into(),
            },
            Duration::from_secs(5),
            Arc::new(move |ctx| {
                let k = async_key.clone();
                let v = async_val.clone();
                Box::pin(async move {
                    let target = ctx.confined_output.ok_or_else(|| {
                        StructuredMcpError::internal_execution_error("missing target")
                    })?;
                    let mut f = target.create_new_file()?;
                    f.write_all(br#"{"status":"done"}"#).map_err(|_| {
                        StructuredMcpError::internal_execution_error("write failed")
                    })?;
                    let mut m = serde_json::Map::new();
                    m.insert(k, Value::String(v));
                    Ok(ToolExecutionOutput::File {
                        target,
                        media_type: "application/json".into(),
                        summary: Some(Value::Object(m)),
                    })
                })
            }),
        );

        let session = SessionId::generate();
        let cancel = CancellationToken::new();

        // 1. Sync value-backed execute + read_result must redact summary.
        let sync_exec = dispatcher
            .dispatch_meta_tool(
                &session,
                "execute",
                &json!({"tool_id": "insar.sync_summary", "params": {}}),
                &cancel,
            )
            .await
            .expect("sync execute");
        assert!(!sync_exec.to_string().contains(&secret_val));
        assert_eq!(
            sync_exec["result"]["summary"][&sensitive_key],
            json!("[redacted]")
        );
        let sync_res_id = sync_exec["result"]["result_id"]
            .as_str()
            .expect("sync result_id");
        let sync_read = dispatcher
            .dispatch_meta_tool(
                &session,
                "read_result",
                &json!({"result_id": sync_res_id}),
                &cancel,
            )
            .await
            .expect("sync read_result");
        assert!(!sync_read.to_string().contains(&secret_val));
        assert_eq!(
            sync_read["metadata"]["summary"][&sensitive_key],
            json!("[redacted]")
        );

        // 2. Async file-backed execute -> job -> read_result must redact summary.
        let async_exec = dispatcher
            .dispatch_meta_tool(
                &session,
                "execute",
                &json!({
                    "tool_id": "insar.async_file_summary",
                    "params": {"output_name": "summary_test.json"}
                }),
                &cancel,
            )
            .await
            .expect("async execute");
        let job_id = async_exec["job_id"].as_str().expect("job_id").to_owned();
        let mut done_snap = None;
        for _ in 0..40 {
            let snap = dispatcher
                .dispatch_meta_tool(
                    &session,
                    "job",
                    &json!({"job_id": job_id, "action": "result"}),
                    &cancel,
                )
                .await
                .expect("poll job");
            if snap["status"] == json!("succeeded") {
                done_snap = Some(snap);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let snap = done_snap.expect("async job succeeded");
        assert!(!snap.to_string().contains(&secret_val));
        assert_eq!(
            snap["result"]["summary"][&sensitive_key],
            json!("[redacted]")
        );
        let file_res_id = snap["result"]["result_id"]
            .as_str()
            .expect("file result_id");
        let file_read = dispatcher
            .dispatch_meta_tool(
                &session,
                "read_result",
                &json!({"result_id": file_res_id}),
                &cancel,
            )
            .await
            .expect("file read_result");
        assert!(!file_read.to_string().contains(&secret_val));
        assert_eq!(
            file_read["metadata"]["summary"][&sensitive_key],
            json!("[redacted]")
        );
    }

    #[test]
    fn unknown_param_errors_list_sorted_allowed_fields() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "zeta": { "type": "string" },
                "alpha": { "type": "integer" },
                "middle": { "type": "boolean" }
            }
        });
        let err = validate_params_against_schema(&schema, &json!({"bogus": 1}))
            .expect_err("unknown param must fail");
        assert_eq!(err.code, McpErrorCode::UnknownParam);
        assert_eq!(err.field.as_deref(), Some("bogus"));
        assert!(
            err.message.contains("bogus"),
            "message must name unknown field: {}",
            err.message
        );
        assert!(
            err.message.contains("alpha, middle, zeta"),
            "message must list sorted allowed fields: {}",
            err.message
        );

        let cat_err = parse_catalog_request(&json!({"bogus_cat": true}))
            .expect_err("catalog unknown param must fail");
        assert_eq!(cat_err.code, McpErrorCode::UnknownParam);
        assert!(cat_err.message.contains("bogus_cat"));
        assert!(cat_err
            .message
            .contains("category, cursor, execution_mode, group, limit, pack_id, query"));
    }

    #[test]
    fn schema_validation_enforces_combinators_and_patterns_as_recoverable() {
        let pattern_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "date": { "type": "string", "pattern": "^[0-9]{8}$" },
                "job_id": { "type": "string", "pattern": "^job_[a-f0-9]{32}$" },
                "result_id": { "type": "string", "pattern": "^res_[a-f0-9]{32}$" },
                "segment": { "type": "string", "pattern": "^[^/]+$" },
                "ident": { "type": "string", "pattern": "^\\w+$" },
                "filename": { "type": "string", "pattern": "^[\\w.-]+$" },
                "price_tag": { "type": "string", "pattern": "^price\\$" }
            }
        });
        assert!(validate_params_against_schema(
            &pattern_schema,
            &json!({
                "date": "20260115",
                "job_id": "job_0123456789abcdef0123456789abcdef",
                "result_id": "res_abcdef0123456789abcdef0123456789",
                "segment": "scene_01.tif",
                "ident": "alpha_123",
                "filename": "dem_v1.2-final.tif",
                "price_tag": "price$99"
            })
        )
        .is_ok());
        for bad in [
            json!({ "date": "2026-01-15" }),
            json!({ "job_id": "job_SHORT" }),
            json!({ "result_id": "res_ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ" }),
            json!({ "segment": "a/b" }),
            json!({ "ident": "bad-ident" }),
            json!({ "filename": "bad name!" }),
            json!({ "price_tag": "price99" }),
        ] {
            let err = validate_params_against_schema(&pattern_schema, &bad)
                .expect_err("pattern mismatch must fail");
            assert_eq!(err.code, McpErrorCode::InvalidParamRange);
            assert!(err.recoverable);
            assert_eq!(err.suggested_tool.as_deref(), Some("schema"));
        }

        // Unsupported letter escape (\b) must return None from parse_simple_regex rather than matching literal 'b'.
        assert!(parse_simple_regex(r"\bfoo").is_none());
        assert!(parse_simple_regex(r"[\b]").is_none());

        // Pathological ReDoS backtracking must terminate cleanly under the 10,000-step budget.
        let evil = "a".repeat(32) + "c";
        assert!(!matches_schema_pattern("^a*a*a*a*a*a*a*a*b$", &evil));

        // oneOf: exactly one coordinate pair must be provided
        let one_of_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "lat": { "type": "number" },
                "lon": { "type": "number" },
                "row": { "type": "integer" },
                "col": { "type": "integer" }
            },
            "oneOf": [
                { "required": ["lat", "lon"] },
                { "required": ["row", "col"] }
            ]
        });
        assert!(
            validate_params_against_schema(&one_of_schema, &json!({"lat": 1.0, "lon": 2.0}))
                .is_ok()
        );
        let neither = validate_params_against_schema(&one_of_schema, &json!({}))
            .expect_err("oneOf neither must fail");
        assert!(neither.recoverable);
        assert_eq!(neither.suggested_tool.as_deref(), Some("schema"));
        let both = validate_params_against_schema(
            &one_of_schema,
            &json!({"lat": 1.0, "lon": 2.0, "row": 3, "col": 4}),
        )
        .expect_err("oneOf both must fail");
        assert!(both.recoverable);

        // anyOf required-only branches -> MissingRequiredParam (recoverable)
        let any_of_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "metrics": { "type": "object" },
                "qc_file_rel_path": { "type": "string", "minLength": 1 }
            },
            "anyOf": [
                { "required": ["metrics"] },
                { "required": ["qc_file_rel_path"] }
            ]
        });
        let any_err = validate_params_against_schema(&any_of_schema, &json!({}))
            .expect_err("anyOf empty must fail");
        assert_eq!(any_err.code, McpErrorCode::MissingRequiredParam);
        assert!(any_err.recoverable);
        assert!(validate_params_against_schema(&any_of_schema, &json!({"metrics": {}})).is_ok());

        // allOf & not
        let combo_schema = json!({
            "type": "object",
            "properties": { "mode": { "type": "string" } },
            "allOf": [{ "required": ["mode"] }],
            "not": { "properties": { "mode": { "enum": ["forbidden"] } }, "required": ["mode"] }
        });
        assert!(validate_params_against_schema(&combo_schema, &json!({"mode": "safe"})).is_ok());
        assert!(validate_params_against_schema(&combo_schema, &json!({})).is_err());
        let not_err = validate_params_against_schema(&combo_schema, &json!({"mode": "forbidden"}))
            .expect_err("not schema must fail");
        assert!(not_err.recoverable);
    }
}
