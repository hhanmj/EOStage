//! Local policy for a future ApplicationService tool adapter. No model input
//! can directly name a Tauri command or operate the task Store without approval.
use crate::{
    catalog,
    plan::{self, PlanError},
    run::{RunError, RunWriter},
};
use insar_store::TaskStore;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    Transient,
    InvalidParameters,
    Permission,
    Authentication,
    Unsupported,
    ResultUnknown,
    Business,
    Internal,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    RetryBounded,
    FixInput,
    Confirm,
    Login,
    ExplainUnsupported,
    ReadTask,
    Stop,
}
pub fn classify(code: &str) -> ErrorClass {
    match code {
        "transient" | "timeout" => ErrorClass::Transient,
        "invalid" => ErrorClass::InvalidParameters,
        "permission" => ErrorClass::Permission,
        "auth" => ErrorClass::Authentication,
        "unsupported" => ErrorClass::Unsupported,
        "unknown" => ErrorClass::ResultUnknown,
        "business" => ErrorClass::Business,
        _ => ErrorClass::Internal,
    }
}
impl From<crate::local_files::LocalFileError> for ErrorClass {
    fn from(error: crate::local_files::LocalFileError) -> Self {
        error.error_class()
    }
}

pub fn recovery(class: ErrorClass) -> Recovery {
    match class {
        ErrorClass::Transient => Recovery::RetryBounded,
        ErrorClass::InvalidParameters => Recovery::FixInput,
        ErrorClass::Permission => Recovery::Confirm,
        ErrorClass::Authentication => Recovery::Login,
        ErrorClass::Unsupported => Recovery::ExplainUnsupported,
        ErrorClass::ResultUnknown => Recovery::ReadTask,
        ErrorClass::Business | ErrorClass::Internal => Recovery::Stop,
    }
}
#[derive(Debug, Error)]
pub enum ExecutionError {
    #[error("tool missing from catalog or cannot be dispatched")]
    ToolDenied,
    /// A declared negative capability boundary rejected the call before any
    /// approval or execution; the structured rejection travels to the model and
    /// the run record.
    #[error("capability boundary rejected the call: {0:?}")]
    Guardrail(crate::guardrails::GuardrailRejection),
    /// The service refused a call that passed the catalog and input checks;
    /// the class says why (the host tells the model, L4 r7).
    #[error("the service refused the call: {0:?}")]
    Service(ErrorClass),
    #[error("result unknown: read task by id; do not replay")]
    ResultUnknown,
    #[error("same tool result repeated: stop and explain the blocker")]
    Stalled,
    #[error("task or landed artifact is not verified")]
    Unverified,
    #[error(transparent)]
    Plan(#[from] PlanError),
    #[error(transparent)]
    Run(#[from] RunError),
    #[error(transparent)]
    Store(#[from] insar_store::StoreError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub struct ToolResult {
    pub summary: Value,
    pub observed_at: String,
    pub source: String,
    /// Host-only facts for desktop event cards. Never traced or returned to
    /// the model; currently used only for authorized local export paths.
    pub local_summary: Option<Value>,
}

pub struct ReadOutcome {
    pub summary: Value,
    pub local_summary: Option<Value>,
}

/// Host-only read context. It is never serialized into tool input or traces.
#[derive(Default)]
pub struct ReadContext {
    pub message_file: Option<PathBuf>,
}

/// Host-only inputs for an already-authorized write. Batch rows and full-precision
/// working AOI geometries are loaded by the session after its ownership check;
/// they never come from model input.
#[derive(Default)]
pub struct SubmitContext<'a> {
    pub batch_items: Option<&'a [Value]>,
    pub working_aoi: Option<&'a Value>,
}

/// Desktop host composes this adapter from its one ApplicationService instance;
/// no independent Store opener, CLI runner or generic command passthrough.
pub trait ToolPort {
    fn read(&mut self, target_command: &str, input: &Value) -> Result<ToolResult, ErrorClass>;
    fn read_with_context(
        &mut self,
        target_command: &str,
        input: &Value,
        context: &ReadContext,
    ) -> Result<ToolResult, ErrorClass> {
        let _ = context;
        self.read(target_command, input)
    }
    fn submit(&mut self, target_command: &str, input: &Value) -> Result<ToolResult, ErrorClass>;
    fn submit_with_context(
        &mut self,
        target_command: &str,
        input: &Value,
        context: &SubmitContext<'_>,
    ) -> Result<ToolResult, ErrorClass> {
        let _ = context;
        self.submit(target_command, input)
    }
    fn task_state(&mut self, task_id: &str, event_id: &str) -> Result<Option<Value>, ErrorClass>;
}

pub struct Executor<P> {
    port: P,
    last_result: Option<(String, String, String)>,
    repeat: u8,
    /// Tasks whose `execution` event said `created=true`, in order, until
    /// the host takes them (`take_created_tasks`).
    created_tasks: Vec<String>,
    last_local_summary: Option<Value>,
}

fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        Value::Object(map) => {
            let mut sorted: Vec<(&String, &Value)> = map.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k.clone(), canonicalize_json(v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn input_fingerprint(input: &Value) -> String {
    let canonical = canonicalize_json(input);
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    format!("{:x}", Sha256::digest(bytes))
}
impl<P: ToolPort> Executor<P> {
    pub fn new(port: P) -> Self {
        Self {
            port,
            last_result: None,
            repeat: 0,
            created_tasks: Vec::new(),
            last_local_summary: None,
        }
    }
    /// Host-only export facts for the desktop event card, if the last
    /// authorized call produced a file. Never returned to the model.
    pub fn take_local_summary(&mut self) -> Option<Value> {
        self.last_local_summary.take()
    }
    /// Tasks this executor recorded as created since the last call, taken
    /// at the moment their `execution` event was written (so also when a
    /// later write of the same step failed).
    pub fn take_created_tasks(&mut self) -> Vec<String> {
        std::mem::take(&mut self.created_tasks)
    }
    pub fn into_port(self) -> P {
        self.port
    }
    pub fn call_read(
        &mut self,
        tool_id: &str,
        input: &Value,
        trace: &mut RunWriter,
    ) -> Result<Value, ExecutionError> {
        self.call_read_with_context(tool_id, input, trace, &ReadContext::default())
    }

    pub fn call_read_with_context(
        &mut self,
        tool_id: &str,
        input: &Value,
        trace: &mut RunWriter,
        context: &ReadContext,
    ) -> Result<Value, ExecutionError> {
        self.call_read_outcome_with_context(tool_id, input, trace, context)
            .map(|outcome| outcome.summary)
    }

    pub fn call_read_outcome_with_context(
        &mut self,
        tool_id: &str,
        input: &Value,
        trace: &mut RunWriter,
        context: &ReadContext,
    ) -> Result<ReadOutcome, ExecutionError> {
        self.call_read_outcome_with_context_and_tracer(tool_id, input, context, |kind, payload| {
            trace.append(kind, payload).map(|_| ())
        })
    }

    pub fn port_cloned(&self) -> P
    where
        P: Clone,
    {
        self.port.clone()
    }
    /// Runs policy checks and emits the pre-call `tool_call` trace event for a
    /// read-only built-in tool without invoking the underlying port. Callers
    /// can pair this with `port_cloned()` + `finalize_read_call()` so blocking
    /// reads never hold an `Executor` mutex across concurrent siblings.
    pub fn preflight_read_call<F>(
        &mut self,
        tool_id: &str,
        input: &Value,
        mut host_trace: F,
    ) -> Result<catalog::Tool, ExecutionError>
    where
        F: FnMut(&'static str, &Value) -> Result<(), RunError>,
    {
        let tool = catalog::resolve(tool_id).map_err(|_| ExecutionError::ToolDenied)?;
        // Disclosing an external request requires a separate session approval;
        // this API is restricted to tier 0 until that approval is available.
        if tool.effect != "read" || tool.confirmation != "none" {
            return Err(ExecutionError::ToolDenied);
        }
        let bounded = crate::host::bounded_input(tool_id, input);
        if !bounded {
            return Err(ExecutionError::ToolDenied);
        }
        if tool_id != "credential_readiness" {
            // Inputs may contain authorized absolute local paths. Preserve
            // their semantics for the service, but never let the run-record
            // privacy fence turn a valid call into AGENT_RECORD_FAILED.
            let trace_input = crate::host::sanitize(input);
            host_trace(
                "tool_call",
                &json!({"tool_id":tool_id,"version":tool.version,"tier":tool.confirmation,"input":trace_input}),
            )?;
        }
        Ok(tool)
    }
    /// Finalizes a read-only call whose port execution already completed
    /// outside the `Executor` lock.
    pub fn finalize_read_call<F>(
        &mut self,
        tool: &catalog::Tool,
        input: &Value,
        response: ToolResult,
        mut host_trace: F,
    ) -> Result<ReadOutcome, ExecutionError>
    where
        F: FnMut(&'static str, &Value) -> Result<(), RunError>,
    {
        let summary = if tool.tool_id == "credential_readiness" {
            catalog::credential_categories(&response.summary)
        } else {
            response.summary
        };
        if tool.tool_id == "credential_readiness" {
            host_trace(
                "tool_call",
                &json!({"tool_id":tool.tool_id,"version":tool.version,"tier":"none"}),
            )?;
        }
        let summary = self.record_with_tracer(
            &tool.tool_id,
            input,
            &summary,
            &response.observed_at,
            &response.source,
            &mut host_trace,
        )?;
        Ok(ReadOutcome {
            summary,
            local_summary: response.local_summary,
        })
    }
    /// Same read dispatch as `call_read_outcome_with_context`, but routes
    /// trace writes through a short-lived callback so callers never hold a
    /// shared `RunWriter` lock across blocking service calls.
    pub fn call_read_outcome_with_context_and_tracer<F>(
        &mut self,
        tool_id: &str,
        input: &Value,
        context: &ReadContext,
        mut host_trace: F,
    ) -> Result<ReadOutcome, ExecutionError>
    where
        F: FnMut(&'static str, &Value) -> Result<(), RunError>,
    {
        let tool = self.preflight_read_call(tool_id, input, &mut host_trace)?;
        let response = self
            .port
            .read_with_context(&tool.target_command, input, context)
            .map_err(ExecutionError::Service)?;
        self.finalize_read_call(&tool, input, response, &mut host_trace)
    }
    #[allow(
        clippy::too_many_arguments,
        reason = "approval context, Store revision and run trace are independent safety inputs"
    )]
    pub fn submit_approved(
        &mut self,
        store: &mut TaskStore,
        plan_id: &str,
        current_revision: i64,
        now: &str,
        tool_id: &str,
        input: &Value,
        trace: &mut RunWriter,
    ) -> Result<Value, ExecutionError> {
        let tool = authorize_step(store, plan_id, current_revision, now, tool_id, input)?;
        self.dispatch_authorized(&tool, input, trace, now)
    }

    /// Second half of `submit_approved`: call the port for a step that
    /// `authorize_step` accepted. A desktop host releases its Store lock between
    /// the two halves because the service itself takes that lock.
    pub fn dispatch_authorized(
        &mut self,
        tool: &catalog::Tool,
        input: &Value,
        trace: &mut RunWriter,
        now: &str,
    ) -> Result<Value, ExecutionError> {
        self.dispatch_authorized_with_context(tool, input, trace, now, &SubmitContext::default())
    }

    pub fn dispatch_authorized_with_context(
        &mut self,
        tool: &catalog::Tool,
        input: &Value,
        trace: &mut RunWriter,
        now: &str,
        context: &SubmitContext<'_>,
    ) -> Result<Value, ExecutionError> {
        self.dispatch_authorized_with_context_and_tracer(
            tool,
            input,
            now,
            context,
            |kind, payload| trace.append(kind, payload).map(|_| ()),
        )
    }

    /// Same authorized dispatch, with the host's trace fence in the loop so
    /// persistence faults cannot be mistaken for a successful side effect.
    pub fn dispatch_authorized_with_context_and_tracer<F>(
        &mut self,
        tool: &catalog::Tool,
        input: &Value,
        now: &str,
        context: &SubmitContext<'_>,
        mut host_trace: F,
    ) -> Result<Value, ExecutionError>
    where
        F: FnMut(&'static str, &Value) -> Result<(), RunError>,
    {
        self.last_local_summary = None;
        let task_id = input.get("task_id").and_then(Value::as_str);
        let event_id = input.get("event_id").and_then(Value::as_str);
        host_trace(
            "tool_call",
            &json!({"tool_id":tool.tool_id,"tier":tool.confirmation,"task_id":task_id,"event_id":event_id}),
        )?;
        let response = match self
            .port
            .submit_with_context(&tool.target_command, input, context)
        {
            Ok(value) => value,
            Err(ErrorClass::ResultUnknown) => {
                host_trace(
                    "execution",
                    &json!({"task_id":task_id,"event_id":event_id,"result":"unknown; readback"}),
                )?;
                let (Some(task_id), Some(event_id)) = (task_id, event_id) else {
                    return Err(ExecutionError::ResultUnknown);
                };
                match self.port.task_state(task_id, event_id) {
                    Ok(Some(value))
                        if value.get("last_event_id").and_then(Value::as_str) == Some(event_id) =>
                    {
                        ToolResult {
                            summary: value,
                            observed_at: now.into(),
                            source: "store_task_readback".into(),
                            local_summary: None,
                        }
                    }
                    _ => return Err(ExecutionError::ResultUnknown),
                }
            }
            Err(class) => return Err(ExecutionError::Service(class)),
        };
        if response.summary.get("ok") == Some(&json!(false)) {
            return Err(ExecutionError::Service(ErrorClass::Business));
        }
        self.last_local_summary = response.local_summary;
        if tool.confirmation == "plan_confirm" {
            let landed = response
                .summary
                .get("task_id")
                .and_then(Value::as_str)
                .or(task_id);
            // `created` tells a task this run created from one the service
            // reused (`agent_stop_all` cancels only the former).
            let created = response.summary.get("created").cloned();
            host_trace(
                "execution",
                &json!({"tool_id":tool.tool_id,"task_id":landed,"event_id":event_id,"created":created}),
            )?;
            if tool.tool_id == "create_task" && created == Some(json!(true)) {
                if let Some(landed) = landed {
                    self.created_tasks.push(landed.to_owned());
                }
            }
        }
        self.record_with_tracer(
            &tool.tool_id,
            input,
            &response.summary,
            &response.observed_at,
            &response.source,
            &mut host_trace,
        )
    }
    fn record(
        &mut self,
        id: &str,
        value: &Value,
        trace: &mut RunWriter,
        at: &str,
        source: &str,
    ) -> Result<Value, ExecutionError> {
        self.record_with_tracer(id, &Value::Null, value, at, source, &mut |kind, payload| {
            trace.append(kind, payload).map(|_| ())
        })
    }
    fn record_with_tracer<F>(
        &mut self,
        id: &str,
        input: &Value,
        value: &Value,
        at: &str,
        source: &str,
        host_trace: &mut F,
    ) -> Result<Value, ExecutionError>
    where
        F: FnMut(&'static str, &Value) -> Result<(), RunError>,
    {
        let safe = crate::run::safe_value(value)?;
        let semantic = crate::guardrails::strip_volatile_fields(&safe);
        let input_hash = input_fingerprint(input);
        let fingerprint = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&semantic).map_err(RunError::Json)?)
        );
        let non_terminal_search_poll =
            id == "search_progress" && value.get("terminal") == Some(&Value::Bool(false));
        if !non_terminal_search_poll
            && self.last_result.as_ref()
                == Some(&(id.into(), input_hash.clone(), fingerprint.clone()))
        {
            self.repeat = self.repeat.saturating_add(1);
            if self.repeat >= 2 {
                host_trace("gap", &json!({"tool_id":id,"reason":"repeated_result"}))?;
                return Err(ExecutionError::Stalled);
            }
        } else if !non_terminal_search_poll {
            self.repeat = 0;
            self.last_result = Some((id.into(), input_hash, fingerprint.clone()));
        }
        host_trace(
            "tool_result",
            &json!({"tool_id":id,"summary":safe,"sha256":fingerprint,"observed_at":at,"source":source}),
        )?;
        Ok(safe)
    }

    pub(crate) fn note_cached_tool(&mut self, id: &str) {
        if self.last_result.as_ref().map(|(prev, _, _)| prev.as_str()) != Some(id) {
            self.repeat = 0;
            self.last_result = Some((
                id.to_owned(),
                "__cached__".to_owned(),
                "__cached__".to_owned(),
            ));
        }
    }

    pub fn record_extension_execution(
        &mut self,
        tool_id: &str,
        event_id: &str,
        result: &Value,
        trace: &mut RunWriter,
        now: &str,
    ) -> Result<Value, ExecutionError> {
        trace.append(
            "execution",
            &json!({"tool_id": tool_id, "task_id": Value::Null, "event_id": event_id, "created": Value::Null}),
        )?;
        self.record(tool_id, result, trace, now, "extension_tool")
    }
}

/// Authorizes an approved extension side-effect GIS step (`gis_local_process`
/// or `gis_external_execute`) against the persisted `AgentApprovalRow` and
/// frozen `plan_json` before execution.
pub fn authorize_extension_step(
    store: &mut TaskStore,
    plan_id: &str,
    current_revision: i64,
    now: &str,
    tool_id: &str,
    input: &Value,
) -> Result<(), ExecutionError> {
    if !crate::permission::is_plannable_extension_side_effect_tool(tool_id) {
        return Err(ExecutionError::ToolDenied);
    }
    if let Some(rejection) = crate::guardrails::evaluate_pre_execution_guardrails(tool_id, input) {
        return Err(ExecutionError::Guardrail(rejection));
    }
    let approved = plan::require_approved(store, plan_id, current_revision, now)?;
    let intent: Value =
        serde_json::from_str(&approved.plan_json).map_err(|_| ExecutionError::ToolDenied)?;
    let steps = intent
        .get("steps")
        .and_then(Value::as_array)
        .ok_or(ExecutionError::ToolDenied)?;
    if !steps.iter().any(|step| {
        step.get("tool_id").and_then(Value::as_str) == Some(tool_id)
            && step.get("input") == Some(input)
            && step.get("event_id").and_then(Value::as_str).is_some()
            && step.get("event_id").and_then(Value::as_str)
                == input.get("event_id").and_then(Value::as_str)
    }) {
        return Err(ExecutionError::ToolDenied);
    }
    Ok(())
}

fn strip_internal_extension_keys(input: &Value) -> Value {
    let mut clean = input.clone();
    if let Some(obj) = clean.as_object_mut() {
        obj.remove("_eostage_approval_plan_id");
        obj.remove("_eostage_session_id");
        obj.remove("_eostage_run_id");
        obj.remove("event_id");
    }
    clean
}

/// Computes a lowercase hex SHA-256 digest over canonicalized host extension
/// arguments (excluding host identity/internal keys such as
/// `_eostage_approval_plan_id`, `_eostage_session_id` and `event_id`), allowing
/// persisted approval plans to bind exact invocation parameters without storing
/// unredacted host paths inside `plan_json`.
pub fn extension_input_sha256(input: &Value) -> Result<String, &'static str> {
    let clean = strip_internal_extension_keys(input);
    let canonical = plan::canonical_json(&clean).map_err(|_| "invalid extension input json")?;
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Verifies at the outer service dispatch boundary that a side-effecting
/// extension tool invocation carries a valid, non-expired Store approval plan
/// authorizing `tool_id` and matching exact invocation parameters.
pub fn verify_persisted_extension_approval(
    store: &mut TaskStore,
    plan_id: &str,
    tool_id: &str,
    input: &Value,
    now: &str,
) -> Result<(), &'static str> {
    let trimmed = plan_id.trim();
    if trimmed.is_empty() {
        return Err("missing approval plan_id");
    }
    let row = store
        .agent_plan(trimmed)
        .map_err(|_| "store read failed")?
        .ok_or("approval plan not found")?;
    let intent_preview: Value =
        serde_json::from_str(&row.plan_json).map_err(|_| "invalid plan json")?;
    let current_revision =
        plan::plan_revision(store, &intent_preview).map_err(|_| "store revision read failed")?;
    let approved =
        plan::require_approved(store, trimmed, current_revision, now).map_err(|e| match e {
            PlanError::Expired => "approval plan expired or invalid",
            _ => "approval plan not approved",
        })?;
    let intent: Value =
        serde_json::from_str(&approved.plan_json).map_err(|_| "invalid plan json")?;
    let steps = intent
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("plan missing steps")?;
    let incoming = strip_internal_extension_keys(input);
    let incoming_sha256 = extension_input_sha256(&incoming)?;
    if !steps.iter().any(|step| {
        if step.get("tool_id").and_then(Value::as_str) != Some(tool_id) {
            return false;
        }
        if let Some(expected_sha) = step.get("input_sha256").and_then(Value::as_str) {
            return expected_sha == incoming_sha256;
        }
        step.get("input")
            .is_some_and(|step_in| strip_internal_extension_keys(step_in) == incoming)
    }) {
        return Err("approved plan does not authorize tool_id and input");
    }
    Ok(())
}
/// card or permission mode), the step must be frozen in it verbatim, and every Store
/// object the step names must still be at the revision the plan saw.
pub fn authorize_step(
    store: &mut TaskStore,
    plan_id: &str,
    current_revision: i64,
    now: &str,
    tool_id: &str,
    input: &Value,
) -> Result<catalog::Tool, ExecutionError> {
    let approved = plan::require_approved(store, plan_id, current_revision, now)?;
    let intent: Value =
        serde_json::from_str(&approved.plan_json).map_err(|_| ExecutionError::ToolDenied)?;
    let steps = intent
        .get("steps")
        .and_then(Value::as_array)
        .ok_or(ExecutionError::ToolDenied)?;
    let tool = catalog::resolve(tool_id).map_err(|_| ExecutionError::ToolDenied)?;
    // The declared boundary is enforced again here, immediately before a step
    // that an approval or permission mode already accepted can execute.
    if let Some(rejection) = crate::guardrails::evaluate_pre_execution_guardrails(tool_id, input) {
        return Err(ExecutionError::Guardrail(rejection));
    }
    let needs_event = tool.confirmation == "plan_confirm";
    if !steps.iter().any(|step| {
        step.get("tool_id").and_then(Value::as_str) == Some(tool_id)
            && step.get("input") == Some(input)
            && (!needs_event
                || (step.get("event_id").and_then(Value::as_str).is_some()
                    && step.get("event_id").and_then(Value::as_str)
                        == input.get("event_id").and_then(Value::as_str)))
    }) {
        return Err(ExecutionError::ToolDenied);
    }
    let mut bounded = input.clone();
    if matches!(
        tool_id,
        "export_local_table" | "write_local_document" | "export_spatial_vector"
    ) {
        if let Some(object) = bounded.as_object_mut() {
            object.remove("event_id");
        }
    }
    if tool.confirmation == "none" || !crate::host::bounded_input(tool_id, &bounded) {
        return Err(ExecutionError::ToolDenied);
    }
    // The task revision belongs to the Store, not to the model/adapter's
    // `current_revision` argument. An old approved control must expire
    // before it reaches a provider or scheduler side effect.
    let revision_field = match tool_id {
        "update_download_task" => Some("expected_revision"),
        "task_action" => Some("revision"),
        _ => None,
    };
    if let Some(field) = revision_field {
        let task_id = input
            .get("task_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or(ExecutionError::ToolDenied)?;
        let task = store
            .load_task_record(task_id)?
            .ok_or(ExecutionError::ToolDenied)?;
        let expected = input
            .get(field)
            .and_then(Value::as_u64)
            .ok_or(ExecutionError::ToolDenied)?;
        if task.runtime.revision != expected {
            store.expire_agent_plan(plan_id)?;
            return Err(ExecutionError::Plan(PlanError::Expired));
        }
    }
    if tool_id == "create_task" {
        let batch_id = input
            .get("batch_id")
            .and_then(Value::as_str)
            .ok_or(ExecutionError::ToolDenied)?;
        // #22 B slice 2: existence only; no candidate array is decoded.
        if !store.search_batch_exists(batch_id)? {
            store.expire_agent_plan(plan_id)?;
            return Err(ExecutionError::Plan(PlanError::Expired));
        }
    }
    Ok(tool)
}

pub struct FileEvidence {
    pub bytes: u64,
    pub sha256: String,
}
pub fn check_file(
    path: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Result<FileEvidence, ExecutionError> {
    let mut file = File::open(path)?;
    if file.metadata()?.len() != expected_bytes {
        return Err(ExecutionError::Unverified);
    }
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut bytes = 0u64;
    loop {
        let count = file.read(&mut buf)?;
        if count == 0 {
            break;
        }
        bytes = bytes
            .checked_add(count as u64)
            .ok_or(ExecutionError::Unverified)?;
        hasher.update(&buf[..count]);
    }
    let sha256 = format!("{:x}", hasher.finalize());
    if bytes != expected_bytes || sha256 != expected_sha256 {
        return Err(ExecutionError::Unverified);
    }
    Ok(FileEvidence { bytes, sha256 })
}
/// Completion is never inferred from model text or a trace-only claim.
pub fn verify_task_file(
    store: &TaskStore,
    task_id: &str,
    path: &Path,
    bytes: u64,
    sha256: &str,
) -> Result<FileEvidence, ExecutionError> {
    let task = store
        .load_task(task_id)?
        .ok_or(ExecutionError::Unverified)?;
    if serde_json::to_value(&task.runtime.status).map_err(RunError::Json)? != "completed" {
        return Err(ExecutionError::Unverified);
    }
    let stored_result = store.load_download_snapshot(task_id)?;
    if !stored_result.results.iter().any(|result| {
        result.destination == path
            && result.bytes_written == bytes
            && serde_json::to_value(&result.outcome).ok().as_ref() == Some(&json!("completed"))
    }) {
        return Err(ExecutionError::Unverified);
    }
    let evidence = check_file(path, bytes, sha256)?;
    if let Some(ledger) = store.current_landed_artifact(&path.to_string_lossy())? {
        if ledger.source_task_id.as_deref() != Some(task_id)
            || ledger.size_bytes != bytes
            || ledger
                .sha256
                .as_deref()
                .is_some_and(|stored| stored != sha256)
        {
            return Err(ExecutionError::Unverified);
        }
    }
    Ok(evidence)
}
