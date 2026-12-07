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
}

fn invalid(message: impl std::fmt::Display) -> Value {
    sanitize(&json!({
        "ok": false,
        "code": "TOOL_ARGS_INVALID",
        "error": format!("TOOL_ARGS_INVALID: {message}"),
    }))
}

fn parse_args<T: serde::de::DeserializeOwned>(tool_id: &str, input: &Value) -> Result<T, Value> {
    if !input.is_object() {
        return Err(invalid("arguments must be an object"));
    };
    let mut clean = input.clone();
    if let Some(object) = clean.as_object_mut() {
        object.remove("_eostage_approval_plan_id");
        // Host-minted idempotency key remains in the frozen plan and its
        // approval digest, but is not an argument of the provider tool.
        object.remove("event_id");
    }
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
        ToolDescription { name: "hyp3_submit_jobs".into(), description: "提交 1..=50 个已审批的 HyP3 付费作业；必须确认花费，结果包含真实对账与本地持久化状态".into(), parameters: serde_json::from_value(json!({"type":"object","additionalProperties":false,"properties":{"jobs":{"type":"array","minItems":1,"maxItems":50,"items":{"oneOf":[{"type":"object","additionalProperties":false,"properties":{"job_type":{"enum":["RTC_GAMMA","INSAR_GAMMA","INSAR_ISCE_BURST","INSAR_ISCE_MULTI_BURST"]},"name":{"type":"string"},"job_parameters":{"type":"object"}},"required":["job_type","job_parameters"]}]}},"confirm_credit_spend":{"const":true}},"required":["jobs","confirm_credit_spend"]})).expect("static tool schema") },
        ToolDescription { name: "hyp3_list_jobs".into(), description: "只读查询云端 HyP3 作业状态，不触发对账写入或自动下载".into(), parameters: serde_json::from_value(json!({"type":"object","additionalProperties":false,"properties":{"status_code":{"type":"string","enum":["PENDING","RUNNING","SUCCEEDED","FAILED"]},"name":{"type":"string","maxLength":512},"job_type":{"type":"string","enum":["RTC_GAMMA","INSAR_GAMMA","INSAR_ISCE_BURST","INSAR_ISCE_MULTI_BURST"]},"start":{"type":"string","maxLength":64},"end":{"type":"string","maxLength":64},"limit":{"type":"integer","minimum":1,"maximum":50}}})).expect("static tool schema") },
        ToolDescription { name: "hyp3_download_job".into(), description: "下载已同步且成功的 HyP3 产物到用户偏好目录；不接收自定义路径".into(), parameters: serde_json::from_value(json!({"type":"object","additionalProperties":false,"properties":{"job_id":{"type":"string","pattern":"^[A-Za-z0-9_.-]+$","maxLength":512},"filename":{"type":"string","pattern":"^[A-Za-z0-9_.-]+$","maxLength":512}},"required":["job_id","filename"]})).expect("static tool schema") },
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
        Ok(Err(err)) => Err(tool_error(tool_id, &err.context.unwrap_or(err.message_key))),
        Err("timeout") => Err(tool_error(
            tool_id,
            "operation timed out; no retry was performed",
        )),
        Err(_) => Err(tool_error(tool_id, "worker stopped")),
    }
}

fn tool_error(tool_id: &str, message: &str) -> Value {
    sanitize(&json!({"ok":false,"tool_id":tool_id,"code":"HYP3_AGENT_ERROR","error":message}))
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
    let mut input = input.clone();
    if let Some(object) = input.as_object_mut() {
        object.remove("event_id");
        object.remove("_eostage_approval_plan_id");
    }
    let deployment = runtime.get_state(data_dir)?.prefs.deployment;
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
    if let Some(denied) = validate_input(tool_id, input) {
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
            let args: PlanJobsArgs = serde_json::from_value(input.clone()).expect("validated");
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
            let args: SubmitJobsArgs = serde_json::from_value(input.clone()).expect("validated");
            offload(tool_id, None, {
                let dir = data_dir.to_path_buf();
                let rt = runtime.clone();
                move || {
                    deployment(&dir, &rt)
                        .and_then(|d| rt.submit_jobs(&dir, d, &args.jobs, proxy_policy))
                        .map(|v| submission_payload(&v))
                }
            })
        }
        "hyp3_list_jobs" => {
            let args: ListJobsArgs = serde_json::from_value(input.clone()).expect("validated");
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
            let args: DownloadJobArgs = serde_json::from_value(input.clone()).expect("validated");
            offload(tool_id, None, {
                let dir = data_dir.to_path_buf();
                let rt = runtime.clone();
                move || {
                    let d = deployment(&dir, &rt)?;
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
