//! Read-only, submit, and download tools for the `hyp3` Agent toolset.
//!
//! Every entrypoint validates its complete typed input before touching the
//! runtime. Provider clients are created, used, and dropped on a dedicated OS
//! thread, never on a Tokio runtime thread.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use insar_agent_model::ToolDescription;
use insar_provider::hyp3::{
    validate_and_estimate_jobs, Hyp3CostTable, Hyp3Deployment, Hyp3ListJobsQuery,
    Hyp3NewJobRequest, Hyp3StatusCode,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{error::ShellError, hyp3::Hyp3RuntimeState};

pub const HYP3_AGENT_SYSTEM_PROMPT: &str = "\
HyP3 按需雷达处理套件：先 `hyp3_account_status` 确认账号与额度，再用 `hyp3_plan_jobs` 离线预估并校验 1..=50 个作业（仅显式设置 `validate_remote: true` 时才联网校验）。\
`hyp3_submit_jobs` 会消耗真实额度，必须经桌面持久化审批且显式传 `confirm_credit_spend: true`；未确认的余额或对账结果不得声称提交成功，严禁自动重试。\
`hyp3_list_jobs` 只读云端状态；`hyp3_download_job` 仅下载已同步且成功的产物，保存目录由用户偏好决定，模型不得提供路径。下载与提交都需要桌面持久化审批，计划模式只规划不执行。";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountArgs {}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanJobsArgs {
    pub jobs: Vec<Hyp3NewJobRequest>,
    #[serde(default)]
    pub validate_remote: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitJobsArgs {
    pub jobs: Vec<Hyp3NewJobRequest>,
    pub confirm_credit_spend: bool,
    #[serde(default)]
    pub deployment: Option<Hyp3Deployment>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListJobsArgs {
    #[serde(default)]
    pub status_code: Option<Hyp3StatusCode>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub job_type: Option<String>,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub end: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadJobArgs {
    pub job_id: String,
    pub filename: String,
    #[serde(default)]
    pub deployment: Option<Hyp3Deployment>,
}

fn invalid(message: impl std::fmt::Display) -> Value {
    sanitize(&json!({
        "ok": false,
        "code": "TOOL_ARGS_INVALID",
        "error": format!("TOOL_ARGS_INVALID: {message}"),
    }))
}

fn strip_internal_host_fields(input: &Value) -> Value {
    let mut clean = input.clone();
    if let Some(object) = clean.as_object_mut() {
        object.remove("_eostage_approval_plan_id");
        object.remove("_eostage_session_id");
        object.remove("_eostage_run_id");
        // Host-minted idempotency key remains in the frozen plan and its
        // approval digest, but is not an argument of the provider tool.
        object.remove("event_id");
    }
    clean
}

fn parse_args<T: serde::de::DeserializeOwned>(tool_id: &str, input: &Value) -> Result<T, Value> {
    if !input.is_object() {
        return Err(invalid("arguments must be an object"));
    };
    let clean = strip_internal_host_fields(input);
    serde_json::from_value(clean).map_err(|err| invalid(format!("{tool_id}: {err}")))
}

fn strict_raw_jobs(input: &Value) -> Result<(), Value> {
    let jobs = input
        .get("jobs")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("jobs must be an array"))?;
    strict_job_fields(jobs)
}

fn strict_job_fields(jobs: &[Value]) -> Result<(), Value> {
    let common = ["job_type", "name", "job_parameters"];
    let parameters: &[(&str, &[&str])] = &[
        (
            "RTC_GAMMA",
            &[
                "granules",
                "resolution",
                "dem_name",
                "radiometry",
                "scale",
                "speckle_filter",
                "dem_matching",
                "include_dem",
                "include_inc_map",
                "include_scattering_area",
                "include_rgb",
            ],
        ),
        (
            "INSAR_GAMMA",
            &[
                "granules",
                "looks",
                "phase_filter_parameter",
                "include_dem",
                "include_inc_map",
                "include_look_vectors",
                "include_los_displacement",
                "include_displacement_maps",
                "include_wrapped_phase",
                "apply_water_mask",
            ],
        ),
        (
            "INSAR_ISCE_BURST",
            &["granules", "looks", "apply_water_mask"],
        ),
        (
            "INSAR_ISCE_MULTI_BURST",
            &["reference", "secondary", "looks", "apply_water_mask"],
        ),
    ];
    for job in jobs {
        let object = job
            .as_object()
            .ok_or_else(|| invalid("job must be an object"))?;
        if object.keys().any(|key| !common.contains(&key.as_str())) {
            return Err(invalid("unknown job field"));
        }
        let kind = object.get("job_type").and_then(Value::as_str).unwrap_or("");
        let allowed = parameters
            .iter()
            .find(|(name, _)| *name == kind)
            .ok_or_else(|| invalid("invalid job_type"))?
            .1;
        let params = object
            .get("job_parameters")
            .and_then(Value::as_object)
            .ok_or_else(|| invalid("job_parameters must be an object"))?;
        if params.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err(invalid("unknown job parameter"));
        }
    }
    Ok(())
}

fn bounded_jobs(jobs: &[Hyp3NewJobRequest]) -> Result<(), Value> {
    if jobs.is_empty() || jobs.len() > 50 {
        return Err(invalid("jobs must contain 1..=50 entries"));
    }
    let values = serde_json::to_value(jobs).unwrap_or_default();
    strict_job_fields(values.as_array().map(Vec::as_slice).unwrap_or(&[]))?;
    // Perform the provider's offline validation before any provider call or
    // runtime read. This also rejects malformed granule IDs and parameters.
    validate_and_estimate_jobs(jobs, &Hyp3CostTable::default_fallback())
        .map(|_| ())
        .map_err(invalid)
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub fn extension_tools() -> Vec<ToolDescription> {
    vec![
        ToolDescription { name: "hyp3_account_status".into(), description: "读取 HyP3 账号状态与处理额度，不创建或修改任务".into(), parameters: serde_json::from_value(json!({"type":"object","additionalProperties":false,"properties":{}})).expect("static tool schema") },
        ToolDescription { name: "hyp3_plan_jobs".into(), description: "离线校验并估算 1..=50 个 HyP3 作业的额度，不提交、不扣费".into(), parameters: serde_json::from_value(json!({"type":"object","additionalProperties":false,"properties":{"jobs":{"type":"array","minItems":1,"maxItems":50,"items":{"$ref":"#/$defs/job"}},"validate_remote":{"type":"boolean","default":false,"description":"是否联网调用 HyP3 校验；默认 false，完全离线"}},"required":["jobs"],"$defs":{"rtc":{"type":"object","additionalProperties":false,"properties":{"granules":{"type":"array","minItems":1,"maxItems":1,"items":{"type":"string"}},"resolution":{"type":"number","enum":[30,20,10]},"dem_name":{"type":"string"},"radiometry":{"type":"string"},"scale":{"type":"string"},"speckle_filter":{"type":"boolean"},"dem_matching":{"type":"boolean"},"include_dem":{"type":"boolean"},"include_inc_map":{"type":"boolean"},"include_scattering_area":{"type":"boolean"},"include_rgb":{"type":"boolean"}},"required":["granules"]},"gamma":{"type":"object","additionalProperties":false,"properties":{"granules":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"string"}},"looks":{"type":"string"},"phase_filter_parameter":{"type":"number"},"include_dem":{"type":"boolean"},"include_inc_map":{"type":"boolean"},"include_look_vectors":{"type":"boolean"},"include_los_displacement":{"type":"boolean"},"include_displacement_maps":{"type":"boolean"},"include_wrapped_phase":{"type":"boolean"},"apply_water_mask":{"type":"boolean"}},"required":["granules"]},"burst":{"type":"object","additionalProperties":false,"properties":{"granules":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"string"}},"looks":{"type":"string"},"apply_water_mask":{"type":"boolean"}},"required":["granules"]},"multi":{"type":"object","additionalProperties":false,"properties":{"reference":{"type":"array","minItems":1,"maxItems":50,"items":{"type":"string"}},"secondary":{"type":"array","minItems":1,"maxItems":50,"items":{"type":"string"}},"looks":{"type":"string"},"apply_water_mask":{"type":"boolean"}},"required":["reference","secondary"]},"job":{"oneOf":[{"type":"object","additionalProperties":false,"properties":{"job_type":{"const":"RTC_GAMMA"},"name":{"type":"string"},"job_parameters":{"$ref":"#/$defs/rtc"}},"required":["job_type","job_parameters"]},{"type":"object","additionalProperties":false,"properties":{"job_type":{"const":"INSAR_GAMMA"},"name":{"type":"string"},"job_parameters":{"$ref":"#/$defs/gamma"}},"required":["job_type","job_parameters"]},{"type":"object","additionalProperties":false,"properties":{"job_type":{"const":"INSAR_ISCE_BURST"},"name":{"type":"string"},"job_parameters":{"$ref":"#/$defs/burst"}},"required":["job_type","job_parameters"]},{"type":"object","additionalProperties":false,"properties":{"job_type":{"const":"INSAR_ISCE_MULTI_BURST"},"name":{"type":"string"},"job_parameters":{"$ref":"#/$defs/multi"}},"required":["job_type","job_parameters"]}]}}})).expect("static tool schema") },
        ToolDescription { name: "hyp3_submit_jobs".into(), description: "提交 1..=50 个已审批的 HyP3 付费作业；必须确认花费，结果包含真实对账与本地持久化状态".into(), parameters: serde_json::from_value(json!({"type":"object","additionalProperties":false,"properties":{"deployment":{"type":"string","enum":["basic","plus"],"description":"可选；省略时宿主冻结当前偏好，批准后不再改变"},"jobs":{"type":"array","minItems":1,"maxItems":50,"items":{"oneOf":[{"type":"object","additionalProperties":false,"properties":{"job_type":{"enum":["RTC_GAMMA","INSAR_GAMMA","INSAR_ISCE_BURST","INSAR_ISCE_MULTI_BURST"]},"name":{"type":"string"},"job_parameters":{"type":"object"}},"required":["job_type","job_parameters"]}]}},"confirm_credit_spend":{"const":true}},"required":["jobs","confirm_credit_spend"]})).expect("static tool schema") },
        ToolDescription { name: "hyp3_list_jobs".into(), description: "只读查询云端 HyP3 作业状态，不触发对账写入或自动下载".into(), parameters: serde_json::from_value(json!({"type":"object","additionalProperties":false,"properties":{"status_code":{"type":"string","enum":["PENDING","RUNNING","SUCCEEDED","FAILED"]},"name":{"type":"string","maxLength":512},"job_type":{"type":"string","enum":["RTC_GAMMA","INSAR_GAMMA","INSAR_ISCE_BURST","INSAR_ISCE_MULTI_BURST"]},"start":{"type":"string","maxLength":64},"end":{"type":"string","maxLength":64},"limit":{"type":"integer","minimum":1,"maximum":50}}})).expect("static tool schema") },
        ToolDescription { name: "hyp3_download_job".into(), description: "下载已同步且成功的 HyP3 产物到用户偏好目录；不接收自定义路径".into(), parameters: serde_json::from_value(json!({"type":"object","additionalProperties":false,"properties":{"deployment":{"type":"string","enum":["basic","plus"],"description":"可选；省略时宿主冻结当前偏好，批准后不再改变"},"job_id":{"type":"string","pattern":"^[A-Za-z0-9_.-]+$","maxLength":512},"filename":{"type":"string","pattern":"^[A-Za-z0-9_.-]+$","maxLength":512}},"required":["job_id","filename"]})).expect("static tool schema") },
    ]
}

pub fn validate_input(tool_id: &str, input: &Value) -> Option<Value> {
    let result = match tool_id {
        "hyp3_account_status" => parse_args::<AccountArgs>(tool_id, input).map(|_| ()),
        "hyp3_plan_jobs" => {
            if let Err(error) = strict_raw_jobs(input) {
                return Some(error);
            }
            let args = match parse_args::<PlanJobsArgs>(tool_id, input) {
                Ok(args) => args,
                Err(error) => return Some(error),
            };
            bounded_jobs(&args.jobs)
        }
        "hyp3_submit_jobs" => {
            if let Err(error) = strict_raw_jobs(input) {
                return Some(error);
            }
            let args = match parse_args::<SubmitJobsArgs>(tool_id, input) {
                Ok(args) => args,
                Err(error) => return Some(error),
            };
            if !args.confirm_credit_spend {
                return Some(invalid("confirm_credit_spend must be true"));
            }
            bounded_jobs(&args.jobs)
        }
        "hyp3_list_jobs" => {
            let args = match parse_args::<ListJobsArgs>(tool_id, input) {
                Ok(args) => args,
                Err(error) => return Some(error),
            };
            if args.limit.is_some_and(|limit| !(1..=50).contains(&limit)) {
                return Some(invalid("limit must be 1..=50"));
            }
            if args.name.as_deref().is_some_and(|name| {
                name.trim().is_empty() || name.len() > 512 || name.chars().any(char::is_control)
            }) {
                return Some(invalid("invalid name filter"));
            }
            if args.job_type.as_deref().is_some_and(|kind| {
                !matches!(
                    kind,
                    "RTC_GAMMA" | "INSAR_GAMMA" | "INSAR_ISCE_BURST" | "INSAR_ISCE_MULTI_BURST"
                )
            }) {
                return Some(invalid("invalid job_type filter"));
            }
            if [&args.start, &args.end]
                .into_iter()
                .flatten()
                .any(|value| value.len() > 64 || value.chars().any(char::is_control))
            {
                return Some(invalid("invalid time filter"));
            }
            Ok(())
        }
        "hyp3_download_job" => {
            let args = match parse_args::<DownloadJobArgs>(tool_id, input) {
                Ok(args) => args,
                Err(error) => return Some(error),
            };
            if !valid_id(&args.job_id) || !valid_id(&args.filename) {
                return Some(invalid("invalid job_id or filename"));
            }
            Ok(())
        }
        _ => return None,
    };
    result.err()
}

/// Run blocking provider/runtime work away from the caller's Tokio thread.
/// A receiver timeout does not cancel downloads: the user-requested transfer
/// continues, and the polling entrypoint reports its actual current state.
fn offload<T: Send + 'static>(
    tool_id: &str,
    timeout: Option<Duration>,
    work: impl FnOnce() -> Result<T, ShellError> + Send + 'static,
) -> Result<T, Value> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name(format!("{tool_id}-worker"))
        .spawn(move || {
            let result = work();
            let _ = tx.send(result);
        })
        .map_err(|err| tool_error(tool_id, &format!("worker start failed: {err}")))?;
    let received = match timeout {
        Some(timeout) => rx.recv_timeout(timeout).map_err(|_| "timeout"),
        None => rx.recv().map_err(|_| "disconnected"),
    };
    match received {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(err)) => Err(tool_error_with_code(
            tool_id,
            &err.code,
            &err.context.unwrap_or(err.message_key),
        )),
        Err("timeout") => Err(tool_error(
            tool_id,
            "operation timed out; no retry was performed",
        )),
        Err(_) => Err(tool_error(tool_id, "worker stopped")),
    }
}

fn tool_error(tool_id: &str, message: &str) -> Value {
    tool_error_with_code(tool_id, "HYP3_AGENT_ERROR", message)
}

fn tool_error_with_code(tool_id: &str, code: &str, message: &str) -> Value {
    sanitize(&json!({"ok":false,"tool_id":tool_id,"code":code,"error":message}))
}

pub fn sanitize(value: &Value) -> Value {
    // The shared sanitizer recursively removes URLs, credentials, output
    // paths, and token-bearing fields. A second pass catches Windows/Unix
    // paths embedded in prose error messages as well as whole strings.
    let first = crate::gee_cloud_suite::sanitize_for_agent_trace(value);
    match first {
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(k, v)| (k, sanitize(&v))).collect())
        }
        Value::Array(values) => Value::Array(values.iter().map(sanitize).collect()),
        Value::String(text) => Value::String(scrub_text(&text)),
        other => other,
    }
}

fn user_path_prefix() -> &'static str {
    concat!("/", "Users/")
}

fn scrub_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if i > 0 && !out.ends_with('\n') {
            out.push('\n');
        }
        let mut rest = line;
        loop {
            let Some(start) = rest.find(['/', '\\']).map(|start| {
                let prefix = &rest[..start];
                if prefix
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric())
                {
                    return None;
                }
                Some(start)
            }) else {
                out.push_str(rest);
                break;
            };
            let Some(start) = start else {
                out.push_str(rest);
                break;
            };
            let before = &rest[..start];
            out.push_str(before);
            // Strip to the next whitespace; punctuation in error prose is kept.
            let tail = &rest[start..];
            let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
            let candidate = &tail[..end];
            let looks_local = candidate.starts_with(user_path_prefix())
                || candidate.starts_with("/home/")
                || candidate.starts_with("/var/")
                || candidate.starts_with(concat!("/", "Volumes/"))
                || candidate.contains(":\\")
                || candidate.starts_with("\\\\");
            if looks_local {
                out.push_str("[local]");
            } else {
                out.push_str(candidate);
            }
            rest = &tail[end..];
        }
    }
    if out.to_ascii_lowercase().contains("signature=")
        || out.to_ascii_lowercase().contains("x-amz-security-token=")
    {
        return "[redacted]".to_owned();
    }
    out
}

fn deployment(data_dir: &Path, runtime: &Hyp3RuntimeState) -> Result<Hyp3Deployment, ShellError> {
    runtime
        .get_state(data_dir)
        .map(|state| state.prefs.deployment)
}

/// Resolve the deployment once while building the plan. The returned host
/// annotation is frozen into the approved step and reused at execution.
pub fn resolve_plan_deployment(
    tool_id: &str,
    input: &Value,
    data_dir: &Path,
    runtime: &Hyp3RuntimeState,
) -> Result<Hyp3Deployment, ShellError> {
    if let Some(error) = validate_input(tool_id, input) {
        return Err(ShellError::application_service_with_context(
            "TOOL_ARGS_INVALID",
            error
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("invalid arguments")
                .to_owned(),
        ));
    }
    if let Some(value) = input.get("deployment") {
        return serde_json::from_value::<Hyp3Deployment>(value.clone()).map_err(|error| {
            ShellError::application_service_with_context("TOOL_ARGS_INVALID", error.to_string())
        });
    }
    deployment(data_dir, runtime)
}

pub fn validate_execution_input(tool_id: &str, input: &Value) -> Option<Value> {
    if !matches!(tool_id, "hyp3_submit_jobs" | "hyp3_download_job") {
        return validate_input(tool_id, input);
    }
    if let Some(error) = validate_input(tool_id, input) {
        return Some(error);
    }
    let deployment = match tool_id {
        "hyp3_submit_jobs" => {
            parse_args::<SubmitJobsArgs>(tool_id, input).map(|args| args.deployment)
        }
        _ => parse_args::<DownloadJobArgs>(tool_id, input).map(|args| args.deployment),
    };
    match deployment {
        Ok(Some(_)) => None,
        Ok(None) => Some(invalid(
            "approved write execution requires an explicit frozen deployment",
        )),
        Err(error) => Some(error),
    }
}

/// Encode immutable approval details inside the existing snapshot product
/// field, preserving v3 old-reader compatibility (no unknown JSON fields).
pub fn plan_snapshot(
    tool_id: &str,
    input: &Value,
    data_dir: &Path,
    runtime: &Hyp3RuntimeState,
) -> Result<Option<Value>, ShellError> {
    if !matches!(tool_id, "hyp3_submit_jobs" | "hyp3_download_job") {
        return Ok(None);
    }
    if let Some(error) = validate_input(tool_id, input) {
        return Err(ShellError::application_service_with_context(
            "TOOL_ARGS_INVALID",
            error
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("invalid arguments")
                .to_owned(),
        ));
    }
    let input = strip_internal_host_fields(input);
    let deployment = resolve_plan_deployment(tool_id, &input, data_dir, runtime)?;
    let mut details = json!({
        "version": 1,
        "operation": tool_id,
        "deployment": deployment.as_str(),
        "job_count": 0,
        "job_types": {},
        "estimated_credits": null,
        "costs_source": "default",
        "previews": [],
        "job_id": null,
        "filename": null,
    });
    let mut selected = Vec::new();
    if tool_id == "hyp3_submit_jobs" {
        let args: SubmitJobsArgs = serde_json::from_value(input.clone()).map_err(|error| {
            ShellError::application_service_with_context("TOOL_ARGS_INVALID", error.to_string())
        })?;
        let validation = validate_and_estimate_jobs(&args.jobs, &Hyp3CostTable::default_fallback())
            .map_err(|error| {
                ShellError::application_service_with_context("HYP3_PLAN_INVALID", error.to_string())
            })?;
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        let mut previews = Vec::new();
        for job in &args.jobs {
            let (kind, preview) = match job {
                Hyp3NewJobRequest::RtcGamma { job_parameters, .. } => {
                    ("RTC_GAMMA", job_parameters.granules[0].clone())
                }
                Hyp3NewJobRequest::InsarGamma { job_parameters, .. } => {
                    ("INSAR_GAMMA", job_parameters.granules.join(" + "))
                }
                Hyp3NewJobRequest::InsarIsceBurst { job_parameters, .. } => {
                    ("INSAR_ISCE_BURST", job_parameters.granules.join(" + "))
                }
                Hyp3NewJobRequest::InsarIsceMultiBurst { job_parameters, .. } => (
                    "INSAR_ISCE_MULTI_BURST",
                    format!(
                        "{} + {}",
                        job_parameters.reference.join(", "),
                        job_parameters.secondary.join(", ")
                    ),
                ),
            };
            *counts.entry(kind.to_owned()).or_default() += 1;
            previews.push(json!({"job_type":kind,"scenes":preview}));
            selected.push(json!({"scene_id":format!("{kind}: {preview}")}));
        }
        details["job_count"] = json!(args.jobs.len());
        details["job_types"] = json!(counts);
        details["estimated_credits"] = json!(validation.total_credits);
        details["previews"] = json!(previews);
    } else {
        let args: DownloadJobArgs = serde_json::from_value(input.clone()).map_err(|error| {
            ShellError::application_service_with_context("TOOL_ARGS_INVALID", error.to_string())
        })?;
        details["job_count"] = json!(1);
        details["job_id"] = json!(args.job_id);
        details["filename"] = json!(args.filename);
        selected.push(json!({"scene_id":args.filename.clone()}));
    }
    let encoded = serde_json::to_string(&details).unwrap_or_default();
    Ok(Some(json!({
        "source": "hyp3",
        "range": {
            "aoi_name": deployment.as_str(),
            "area_km2": null,
            "time_range": null,
            "product": format!("hyp3:v1:{encoded}"),
        },
        "estimated_bytes": null,
        "output_dir": details["filename"].clone(),
        "result_count": details["job_count"].clone(),
        "orbit_directions": [],
        "selected_items_preview": selected,
    })))
}

pub(crate) fn submission_payload(response: &crate::hyp3::Hyp3SubmitResponse) -> Value {
    let mut value = serde_json::to_value(response).unwrap_or(Value::Null);
    let successful = !response.reconciliation_required
        && response.local_persistence_status == crate::hyp3::Hyp3LocalPersistenceStatus::Persisted;
    if let Some(object) = value.as_object_mut() {
        object.insert("ok".into(), Value::Bool(successful));
    }
    value
}

pub fn execute(
    tool_id: &str,
    input: &Value,
    data_dir: &Path,
    runtime: &Hyp3RuntimeState,
    proxy_policy: insar_core::ProxyPolicy,
    recorder: Option<crate::hyp3::ExternalTaskRecorder>,
) -> Value {
    if let Some(denied) = validate_execution_input(tool_id, input) {
        return denied;
    }
    let mut input = input.clone();
    if let Some(object) = input.as_object_mut() {
        object.remove("_eostage_approval_plan_id");
        object.remove("event_id");
    }
    // Token/argument failures below are structured tool results, not panics.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match tool_id {
        "hyp3_account_status" => offload(tool_id, Some(Duration::from_secs(90)), {
            let dir = data_dir.to_path_buf();
            let rt = runtime.clone();
            move || {
                deployment(&dir, &rt)
                    .and_then(|d| rt.refresh_account_and_costs(d, proxy_policy))
                    .map(|v| serde_json::to_value(v).unwrap_or(Value::Null))
            }
        }),
        "hyp3_plan_jobs" => {
            let args: PlanJobsArgs =
                serde_json::from_value(strip_internal_host_fields(&input)).expect("validated");
            if !args.validate_remote {
                offload(tool_id, Some(Duration::from_secs(90)), move || {
                    match validate_and_estimate_jobs(&args.jobs, &Hyp3CostTable::default_fallback())
                    {
                        Ok(validation) => Ok(json!({
                            "ok": true,
                            "validation": validation,
                            "server_validated_count": 0,
                            "remote_validated": false,
                            "costs_source": "default",
                        })),
                        Err(error) => {
                            Err(crate::error::ShellError::application_service_with_context(
                                "HYP3_PLAN_INVALID",
                                error.to_string(),
                            ))
                        }
                    }
                })
            } else {
                offload(tool_id, Some(Duration::from_secs(90)), {
                    let dir = data_dir.to_path_buf();
                    let rt = runtime.clone();
                    move || {
                        deployment(&dir, &rt)
                            .and_then(|d| rt.validate_jobs(&dir, d, &args.jobs, proxy_policy))
                            .map(|v| {
                                let mut value = serde_json::to_value(v).unwrap_or(Value::Null);
                                if let Some(object) = value.as_object_mut() {
                                    object.insert("remote_validated".into(), json!(true));
                                    object
                                        .insert("costs_source".into(), json!("remote_or_fallback"));
                                }
                                value
                            })
                    }
                })
            }
        }
        "hyp3_submit_jobs" => {
            let args: SubmitJobsArgs =
                serde_json::from_value(strip_internal_host_fields(&input)).expect("validated");
            offload(tool_id, None, {
                let dir = data_dir.to_path_buf();
                let rt = runtime.clone();
                move || {
                    let d = args.deployment.expect("validated frozen deployment");
                    rt.submit_jobs(&dir, d, &args.jobs, proxy_policy)
                        .map(|v| submission_payload(&v))
                }
            })
        }
        "hyp3_list_jobs" => {
            let args: ListJobsArgs =
                serde_json::from_value(strip_internal_host_fields(&input)).expect("validated");
            offload(tool_id, Some(Duration::from_secs(90)), {
                let dir = data_dir.to_path_buf();
                let rt = runtime.clone();
                move || {
                    deployment(&dir, &rt).and_then(|d| {
                        let query = Hyp3ListJobsQuery {
                            status_code: args.status_code,
                            name: args.name,
                            job_type: args.job_type,
                            start: args.start,
                            end: args.end,
                        };
                        let mut listed = rt.list_jobs_for_agent(&dir, d, &query, proxy_policy)?;
                        let limit = args.limit.unwrap_or(10);
                        listed.jobs.truncate(limit);
                        listed.truncated |= listed.jobs.len() == limit;
                        Ok(serde_json::to_value(listed).unwrap_or(Value::Null))
                    })
                }
            })
        }
        "hyp3_download_job" => {
            let args: DownloadJobArgs =
                serde_json::from_value(strip_internal_host_fields(&input)).expect("validated");
            offload(tool_id, None, {
                let dir = data_dir.to_path_buf();
                let rt = runtime.clone();
                move || {
                    let d = args.deployment.expect("validated frozen deployment");
                    let started = rt.start_file_download(
                        &dir,
                        d,
                        &args.job_id,
                        &args.filename,
                        None,
                        proxy_policy,
                        recorder,
                    )?;
                    let destination = started.progress.destination_path.clone();
                    let deadline = Instant::now() + Duration::from_secs(2);
                    loop {
                        if started.progress.status != "downloading" {
                            break;
                        }
                        let state = rt.get_state(&dir)?;
                        if let Some(found) = state.active_downloads.into_iter().find(|p| {
                            p.deployment == d
                                && p.job_id == args.job_id
                                && p.filename == args.filename
                                && destination.as_deref() == p.destination_path.as_deref()
                        }) {
                            if found.status != "downloading" {
                                break;
                            }
                        }
                        if Instant::now() >= deadline {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    let state = rt.get_state(&dir)?;
                    let progress = state
                        .active_downloads
                        .into_iter()
                        .find(|p| {
                            p.deployment == d
                                && p.job_id == args.job_id
                                && p.filename == args.filename
                                && destination.as_deref() == p.destination_path.as_deref()
                        })
                        .unwrap_or(started.progress);
                    Ok(serde_json::to_value(json!({
                        "ok": matches!(progress.status.as_str(), "downloading" | "completed" | "cancelled"),
                        "job_id": progress.job_id,
                        "status": progress.status,
                        "file_saved": progress.file_saved,
                        "task_recorded": progress.task_recorded,
                        "task_id": progress.task_id.filter(|_| progress.task_recorded),
                        "task_record_error": progress.task_record_error,
                        "bytes_downloaded": progress.bytes_downloaded,
                        "total_bytes": progress.total_bytes,
                        "speed_bps": progress.speed_bps,
                        "download_started": true,
                        "already_downloaded": started.already_downloaded,
                        "wait_elapsed": true,
                    }))
                    .unwrap_or(Value::Null))
                }
            })
        }
        _ => Err(invalid("unknown hyp3 tool")),
    }));
    match result {
        Ok(Ok(value)) => {
            let mut value = sanitize(&value);
            if let Some(obj) = value.as_object_mut() {
                obj.entry("tool_id").or_insert_with(|| json!(tool_id));
                obj.entry("ok").or_insert(json!(true));
            }
            value
        }
        Ok(Err(value)) => value,
        Err(_) => tool_error(tool_id, "provider operation failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_host_hyp3_pending_approval_freezes_deployment_across_pref_switch() {
        use crate::agent::DesktopGeeAgentService;
        use insar_agent::session::HostError;
        use insar_agent::{
            permission::PermissionMode,
            session::{AgentHost, ModelSource, OpenedModel, SendContext},
        };
        use insar_agent_model::{
            agent::Model, CancellationToken, Completion, Message, ModelError, ModelEvent, ToolCall,
            ToolDescription,
        };
        use insar_application_service::AgentApplication;
        use std::collections::VecDeque;
        use std::future::Future;
        use std::pin::Pin;
        use std::sync::{Arc, Mutex};

        struct ScriptedModel {
            turns: Arc<Mutex<VecDeque<Completion>>>,
            schemas: Arc<Mutex<Vec<Value>>>,
        }
        impl Model for ScriptedModel {
            fn complete<'a>(
                &'a self,
                _messages: &'a [Message],
                tools: &'a [ToolDescription],
                _cancel: &'a CancellationToken,
                _emit: &'a mut (dyn FnMut(ModelEvent) + Send),
            ) -> Pin<Box<dyn Future<Output = Result<Completion, ModelError>> + Send + 'a>>
            {
                if let Some(plan) = tools.iter().find(|tool| tool.name == "propose_plan") {
                    self.schemas.lock().unwrap().push(plan.parameters.clone());
                }
                let next = self
                    .turns
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(Completion {
                        text: r#"{"text":"done","claims":[]}"#.to_owned(),
                        ..Completion::default()
                    });
                Box::pin(async move { Ok(next) })
            }
            fn request_body(
                &self,
                _: &[Message],
                _: &[ToolDescription],
            ) -> Option<Result<Value, ModelError>> {
                None
            }
        }
        struct ScriptedSource(Arc<Mutex<VecDeque<Completion>>>, Arc<Mutex<Vec<Value>>>);
        impl ModelSource for ScriptedSource {
            fn open(&self) -> Result<OpenedModel, HostError> {
                Ok(OpenedModel {
                    model: Box::new(ScriptedModel {
                        turns: self.0.clone(),
                        schemas: self.1.clone(),
                    }),
                    route: "test/scripted".to_owned(),
                })
            }
        }

        let root = std::env::temp_dir().join(format!(
            "hyp3-real-host-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let service = insar_application_service::ApplicationService::new(
            insar_application_service::ApplicationServiceConfig::business_store(
                root.join("store.sqlite"),
            ),
        );
        service.startup().unwrap();
        let app = AgentApplication(Arc::new(service));
        let runtime = crate::hyp3::Hyp3RuntimeState::new();
        runtime
            .save_prefs(
                &root,
                crate::hyp3::Hyp3Prefs {
                    deployment: insar_provider::hyp3::Hyp3Deployment::Basic,
                    ..Default::default()
                },
            )
            .unwrap();
        let runtime_for_switch = runtime.clone();
        let svc = DesktopGeeAgentService {
            inner: app.clone(),
            hyp3_runtime: Some(runtime),
            insar_runtime: None,
        };
        let turns = Arc::new(Mutex::new(VecDeque::new()));
        let schemas = Arc::new(Mutex::new(Vec::new()));
        let host = AgentHost::open(
            root.clone(),
            svc,
            ScriptedSource(turns.clone(), schemas.clone()),
        )
        .unwrap();
        let valid_job = json!({"job_type":"RTC_GAMMA","job_parameters":{"granules":["S1A_IW_GRDH_1SDV_20210214T154837_20210214T154901_036588_044C54_032E-GRD_HD"]}});
        for (tool_id, tool_input) in [
            (
                "hyp3_submit_jobs",
                json!({"jobs":[valid_job],"confirm_credit_spend":true}),
            ),
            (
                "hyp3_download_job",
                json!({"job_id":"cloud-job","filename":"product.zip"}),
            ),
        ] {
            runtime_for_switch
                .save_prefs(
                    &root,
                    crate::hyp3::Hyp3Prefs {
                        deployment: insar_provider::hyp3::Hyp3Deployment::Basic,
                        ..Default::default()
                    },
                )
                .unwrap();
            if tool_id == "hyp3_download_job" {
                let store = json!({
                    "schema_version": 1,
                    "jobs": [{
                        "deployment": "basic",
                        "last_synced_at": "2026-12-01T00:00:00Z",
                        "local_project_name": null,
                        "local_downloads": {},
                        "job": {
                            "job_id": "cloud-job",
                            "job_type": "INSAR_ISCE_BURST",
                            "status_code": "SUCCEEDED",
                            "request_time": "2026-12-01T00:00:00Z",
                            "expiration_time": "2099-01-01T00:00:00Z",
                            "files": [{"filename":"product.zip","size":null,"url":"https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/cloud-job/product.zip"}],
                            "browse_images": [], "thumbnail_images": [], "logs": []
                        }
                    }],
                    "materialized_workspaces": [],
                    "job_name_aliases": {}
                });
                std::fs::write(
                    root.join(crate::hyp3::HYP3_JOBS_FILENAME),
                    serde_json::to_vec(&store).unwrap(),
                )
                .unwrap();
            }
            let session = host
                .session_create(Some(format!("hyp3-{tool_id}")))
                .unwrap()
                .session_id;
            host.permission_mode_set_session(&session, Some(PermissionMode::ConfirmChanges))
                .unwrap();
            turns.lock().unwrap().push_back(Completion {
            tool_calls: vec![ToolCall {
                id: format!("propose-{tool_id}"), name: "propose_plan".to_owned(),
                arguments: json!({"steps":[{"tool_id":tool_id,"label_zh":"HyP3 已审批操作","input":tool_input}]}),
            }],
            ..Completion::default()
        });
            turns.lock().unwrap().push_back(Completion {
                text: r#"{"text":"等待批准","claims":[]}"#.to_owned(),
                ..Completion::default()
            });
            let run = host
                .send(&session, "HyP3 提交处理或下载计划", SendContext::default())
                .unwrap();
            let mut parked = false;
            for _ in 0..300 {
                if host
                    .sessions_list()
                    .unwrap()
                    .into_iter()
                    .find(|s| s.session_id == session)
                    .and_then(|s| s.last_run_status)
                    .as_deref()
                    == Some("awaiting_approval")
                {
                    parked = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                parked,
                "{tool_id} real proposal must produce a confirm card: {:?}",
                host.run_open(&run)
            );
            let conn = rusqlite::Connection::open(root.join("store.sqlite")).unwrap();
            let (plan_id, plan_json): (String, String) = conn.query_row(
            "SELECT plan_id, plan_json FROM agent_plans WHERE session_id=?1 ORDER BY rowid DESC LIMIT 1",
            [&session], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
            let intent: Value = serde_json::from_str(&plan_json).unwrap();
            let snapshot = &intent["card_snapshot"];
            let product = snapshot["range"]["product"].as_str().unwrap();
            let details: Value =
                serde_json::from_str(product.strip_prefix("hyp3:v1:").unwrap()).unwrap();
            assert_eq!(details["deployment"], "basic");
            assert_eq!(intent["steps"][0]["input"]["deployment"], "basic");
            assert_eq!(details["operation"], tool_id);
            assert_eq!(snapshot["result_count"], 1);
            if tool_id == "hyp3_submit_jobs" {
                assert_eq!(details["job_types"]["RTC_GAMMA"], 1);
                assert_eq!(details["estimated_credits"], 5.0);
                assert!(details["previews"][0]["scenes"]
                    .as_str()
                    .unwrap()
                    .contains("S1A_IW_GRDH"));
            } else {
                assert_eq!(details["job_id"], "cloud-job");
                assert_eq!(details["filename"], "product.zip");
            }
            assert!(
                intent["steps"][0]["input"]["event_id"].as_str().is_some(),
                "frozen idempotency key retained"
            );
            // Change the live preference only after the card is frozen. The
            // approved step must keep targeting basic.
            runtime_for_switch
                .save_prefs(
                    &root,
                    crate::hyp3::Hyp3Prefs {
                        deployment: insar_provider::hyp3::Hyp3Deployment::Plus,
                        ..Default::default()
                    },
                )
                .unwrap();
            if tool_id == "hyp3_submit_jobs" {
                // Deterministic runtime I/O failure avoids a real paid call.
                std::fs::create_dir_all(root.join("hyp3_jobs.v1.json")).unwrap();
            }
            host.plan_approve(&plan_id, snapshot.clone(), None).unwrap();
            let mut terminal = None;
            for _ in 0..300 {
                let Ok(detail) = host.run_open(&run) else {
                    continue;
                };
                if matches!(
                    detail.run.status.as_str(),
                    "completed" | "failed" | "cancelled" | "interrupted"
                ) {
                    terminal = Some(detail);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let detail = terminal.expect("approved run terminates");
            let execution = detail
                .events
                .iter()
                .find(|event| event.kind == "execution" && event.payload["tool_id"] == tool_id)
                .expect("runtime dispatch recorded");
            assert!(
                !format!("{execution:?}").contains("unknown field `event_id`"),
                "{execution:?}"
            );
            assert!(
                !format!("{detail:?}").contains("TOOL_ARGS_INVALID"),
                "{detail:?}"
            );
            if tool_id == "hyp3_download_job" {
                // Only basic has this synced job; plus would fail earlier with
                // job-not-found instead of reaching output-dir validation.
                assert!(
                    format!("{detail:?}").contains("HYP3_OUTPUT_DIR_REQUIRED"),
                    "{detail:?}"
                );
            } else {
                std::fs::remove_dir(root.join("hyp3_jobs.v1.json")).unwrap();
            }
        }
        assert!(
            schemas.lock().unwrap().iter().any(|schema| {
                schema
                    .pointer("/properties/steps/items/anyOf")
                    .and_then(Value::as_array)
                    .is_some_and(|steps| {
                        ["hyp3_submit_jobs", "hyp3_download_job"]
                            .iter()
                            .all(|name| {
                                steps.iter().any(|step| {
                                    step.pointer("/properties/tool_id/enum/0")
                                        .and_then(Value::as_str)
                                        == Some(*name)
                                })
                            })
                    })
            }),
            "propose_plan advertises strict HyP3 step schemas"
        );
        app.0.shutdown().ok();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn strict_arguments_reject_unknown_fields_limits_paths_and_types() {
        for (tool, args) in [
            ("hyp3_account_status", json!({"extra": true})),
            ("hyp3_plan_jobs", json!({"jobs": []})),
            (
                "hyp3_plan_jobs",
                json!({"jobs": [{"job_type":"RTC_GAMMA","job_parameters":{"granules":["S1A_IW_GRDH_1SDV_20210214T154837_20210214T154901_036588_044C54_032E-GRD_HD"]},"extra":1}]}),
            ),
            (
                "hyp3_submit_jobs",
                json!({"jobs": [], "confirm_credit_spend": false}),
            ),
            ("hyp3_list_jobs", json!({"limit": 51})),
            ("hyp3_list_jobs", json!({"limit": 0})),
            ("hyp3_list_jobs", json!({"status_code": "UNKNOWN"})),
            (
                "hyp3_download_job",
                json!({"job_id":"x","filename":"a.zip","output_dir":"/tmp/out"}),
            ),
            (
                "hyp3_download_job",
                json!({"job_id":"x","filename":"../a.zip"}),
            ),
            ("hyp3_download_job", json!({"job_id":1,"filename":"a.zip"})),
        ] {
            let denied =
                validate_input(tool, &args).unwrap_or_else(|| panic!("accepted {tool}: {args}"));
            assert_eq!(denied["ok"], false, "{tool}: {args}");
            assert!(!validate_input(tool, &args)
                .unwrap()
                .to_string()
                .contains("/tmp/out"));
        }
    }

    #[test]
    fn approved_write_execution_requires_frozen_deployment() {
        for (tool_id, input) in [
            (
                "hyp3_download_job",
                json!({"job_id":"job","filename":"product.zip"}),
            ),
            (
                "hyp3_submit_jobs",
                json!({"jobs":[{"job_type":"RTC_GAMMA","job_parameters":{"granules":["S1A_IW_GRDH_1SDV_20210214T154837_20210214T154901_036588_044C54_032E-GRD_HD"]}}],"confirm_credit_spend":true}),
            ),
        ] {
            assert!(
                validate_execution_input(tool_id, &input).is_some(),
                "missing deployment must fail closed"
            );
            let mut frozen = input.clone();
            frozen["deployment"] = json!("basic");
            assert!(validate_execution_input(tool_id, &frozen).is_none());
        }
    }

    #[test]
    fn planning_is_offline_by_default_and_ignores_host_event_envelope() {
        let root =
            std::env::temp_dir().join(format!("hyp3-offline-{}-missing", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let runtime = Hyp3RuntimeState::new();
        for remote in [None, Some(false)] {
            let mut args = json!({
                "jobs": [{"job_type":"RTC_GAMMA","job_parameters":{"granules":["S1A_IW_GRDH_1SDV_20210214T154837_20210214T154901_036588_044C54_032E-GRD_HD"]}}],
                "event_id": "host-event",
                "_eostage_approval_plan_id": "host-plan",
            });
            if let Some(remote) = remote {
                args["validate_remote"] = json!(remote);
            }
            let result = execute(
                "hyp3_plan_jobs",
                &args,
                &root,
                &runtime,
                insar_core::ProxyPolicy::Direct,
                None,
            );
            assert_eq!(result["ok"], true, "{result}");
            assert_eq!(result["remote_validated"], false);
            assert_eq!(result["costs_source"], "default");
            assert_eq!(result["validation"]["total_credits"], 5.0);
        }
        assert!(
            !root.exists(),
            "offline planning must not create the data directory"
        );
    }

    #[test]
    fn submission_payload_preserves_partial_reconciliation_and_persistence_failure() {
        let mut response = crate::hyp3::Hyp3SubmitResponse {
            submitted_jobs: vec![],
            confirmed_job_ids: vec!["cloud-job".into()],
            total_credits_estimated: 1.0,
            partial_error: Some(format!("partial {}private/x", user_path_prefix())),
            failed_from_index: Some(0),
            local_persistence_status: crate::hyp3::Hyp3LocalPersistenceStatus::Failed,
            local_persistence_error: Some("disk /home/private".into()),
            reconciliation_required: true,
            reconciliation_chunks: vec![],
        };
        let payload = submission_payload(&response);
        assert_eq!(payload["ok"], false);
        assert_eq!(payload["reconciliation_required"], true);
        assert_eq!(payload["confirmed_job_ids"][0], "cloud-job");
        assert_eq!(payload["local_persistence_status"], "failed");
        assert!(!sanitize(&payload).to_string().contains(user_path_prefix()));
        response.reconciliation_required = false;
        response.local_persistence_status = crate::hyp3::Hyp3LocalPersistenceStatus::Persisted;
        assert_eq!(submission_payload(&response)["ok"], true);
    }

    #[test]
    fn download_response_never_exposes_unrecorded_task_ids() {
        let value =
            json!({"task_recorded":false,"task_id":null,"status":"completed_with_task_error"});
        assert_eq!(sanitize(&value)["task_id"], Value::Null);
    }

    #[test]
    fn sanitizer_strips_embedded_unix_windows_paths_and_signed_urls() {
        let value = json!({"error":format!("failed at {}person/a.zip and C:\\data\\b.zip https://cdn.example/a?Signature=secret", user_path_prefix()), "url":"https://x/?token=x"});
        let clean = sanitize(&value).to_string();
        assert!(!clean.contains(user_path_prefix()));
        assert!(!clean.contains("C:\\"));
        assert!(!clean.contains("Signature="));
        assert!(!clean.contains("token"));
    }
}
