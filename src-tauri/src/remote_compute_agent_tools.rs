//! Agent extension tools for remote SSH/SLURM HPC InSAR compute bridges.
//!
//! 3 read-only tools (`Tier::Read`) and 3 confirmation-gated write tools (`Tier::Confirm`).

use std::path::Path;
use std::sync::Arc;

use insar_agent::insar_engine_adapter::{InsarStackJobSpec, SubmittedJobHandle};
use insar_agent::pullback_validator::DEFAULT_MAX_PULLBACK_BYTES;
use insar_agent_model::ToolDescription;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::gee_cloud_suite::sanitize_for_agent_trace;
use crate::insar_assistant_tools::InsarAssistantRuntime;
use crate::insar_project::InsarSopRecipeId;
use crate::remote_compute_commands::{
    engine_kind_from_str, get_profile, list_profiles, open_shared_ctrl, open_tx,
    preflight_with_transport, pullback_with_profile, submit_with_shared_ledger,
    verify_token_profile_binding, RemoteComputeRuntimeState, RemotePullbackIpcRequest,
    RemoteSshProfileRecord, TransportCloseGuard,
};
use crate::remote_pullback_bridge::RemotePullbackLandReceipt;

pub const REMOTE_COMPUTE_PLAN_DIGEST_FIELD: &str = "_eostage_remote_compute_plan_digest";

pub const READ_ONLY_TOOLS: &[&str] = &[
    "remote_compute_list_profiles",
    "remote_compute_preflight",
    "remote_compute_poll_slurm",
];
pub const SIDE_EFFECT_TOOLS: &[&str] = &[
    "remote_compute_submit_slurm",
    "remote_compute_cancel_slurm",
    "remote_compute_pullback_results",
];
pub const REMOTE_COMPUTE_SYSTEM_PROMPT: &str =
    "\n\n### Remote SSH/SLURM HPC InSAR Compute Bridge\n\
- Data-gravity rule: Zone R (raw Sentinel-1/ALOS-2/NISAR SLC & DEM) stays on the remote cluster; Zone W holds scratch; only small Zone L QC/derived outputs (<=256 MiB) are pulled back.\n\
- Tool tiers: Read (`remote_compute_list_profiles`, `remote_compute_preflight`, `remote_compute_poll_slurm`); Confirm via `propose_plan` (`remote_compute_submit_slurm`, `remote_compute_cancel_slurm`, `remote_compute_pullback_results`). Never call write tools directly; always pass `expected_plan_digest_sha256` from preflight into `propose_plan`.\n";

pub fn is_remote_compute_tool(id: &str) -> bool {
    READ_ONLY_TOOLS.contains(&id) || SIDE_EFFECT_TOOLS.contains(&id)
}
pub fn is_read_only(id: &str) -> bool {
    READ_ONLY_TOOLS.contains(&id)
}
pub fn is_side_effect(id: &str) -> bool {
    SIDE_EFFECT_TOOLS.contains(&id)
}

fn s_prop(d: &str) -> Value {
    json!({"type": "string", "description": d})
}
fn i_prop(d: &str) -> Value {
    json!({"type": "integer", "description": d})
}
fn n_prop(d: &str) -> Value {
    json!({"type": "number", "description": d})
}
fn b_prop(d: &str) -> Value {
    json!({"type": "boolean", "description": d})
}
fn mk_tool(name: &str, desc: &str, props: Value, req: &[&str]) -> ToolDescription {
    ToolDescription {
        name: name.into(),
        description: desc.into(),
        parameters: json!({
            "type": "object",
            "properties": props,
            "required": req,
            "additionalProperties": false,
        }),
    }
}

pub fn extension_tools() -> Vec<ToolDescription> {
    let spec_props = json!({
        "profile_id": s_prop("Saved remote SSH/SLURM profile ID."),
        "engine": s_prop("isce2_tops_stack | isce2_alos_stack | gamma_commercial | isce3_compass_nisar | opera_dolphin"),
        "project_id": s_prop("Local InSAR project ID."),
        "run_id": s_prop("Unique run ID."),
        "sensor": s_prop("sentinel-1 | alos-2 | nisar"),
        "aoi_bbox_snwe": {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4},
        "zone_r_slc_dir": s_prop("Remote Zone R raw SLC directory (never pulled back)."),
        "zone_r_dem_path": s_prop("Remote Zone R DEM path."),
        "zone_w_run_dir": s_prop("Remote Zone W run scratch directory."),
        "slurm_partition": s_prop("SLURM partition."),
        "slurm_account": s_prop("Optional SLURM account."),
        "cpus_per_task": i_prop("CPUs per task."),
        "mem_gb": i_prop("Memory in GB."),
        "gpus": i_prop("GPUs (0 for CPU)."),
        "walltime_hours": i_prop("Walltime in hours."),
        "run_remote_mintpy": b_prop("Whether to run remote MintPy time-series inversion after stack processing to export derived geocoded velocity (default false)."),
        "max_pullback_bytes": json!({"type": "integer", "description": "Max Zone L pullback quota in bytes (<=256 MiB / 268435456 bytes).", "minimum": 1, "maximum": DEFAULT_MAX_PULLBACK_BYTES}),
        "expected_plan_digest_sha256": s_prop("SHA-256 plan digest returned by remote_compute_preflight."),
        "estimated_core_hours": n_prop("Estimated SLURM CPU core-hours for confirmation card."),
        "estimated_gpu_hours": n_prop("Estimated SLURM GPU-hours for confirmation card."),
        "estimated_pullback_mb": n_prop("Estimated Zone L pullback size in MB for confirmation card.")
    });
    let req = &[
        "profile_id",
        "engine",
        "project_id",
        "run_id",
        "sensor",
        "aoi_bbox_snwe",
        "zone_r_slc_dir",
        "zone_r_dem_path",
        "zone_w_run_dir",
        "slurm_partition",
        "cpus_per_task",
        "mem_gb",
        "gpus",
        "walltime_hours",
    ];
    let submit_req = &[
        "profile_id",
        "engine",
        "project_id",
        "run_id",
        "sensor",
        "aoi_bbox_snwe",
        "zone_r_slc_dir",
        "zone_r_dem_path",
        "zone_w_run_dir",
        "slurm_partition",
        "cpus_per_task",
        "mem_gb",
        "gpus",
        "walltime_hours",
        "expected_plan_digest_sha256",
    ];
    vec![
        mk_tool(
            "remote_compute_list_profiles",
            "Read-only: list saved non-secret remote SSH/SLURM profiles.",
            json!({}),
            &[],
        ),
        mk_tool(
            "remote_compute_preflight",
            "Read-only: probe remote HPC cluster and generate deterministic SLURM plan digest.",
            spec_props.clone(),
            req,
        ),
        mk_tool(
            "remote_compute_poll_slurm",
            "Read-only: poll & reconcile SLURM job status.",
            json!({"profile_id": s_prop("Profile ID."), "submission_id": s_prop("Submission ID returned by remote_compute_submit_slurm.")}),
            &["profile_id", "submission_id"],
        ),
        mk_tool(
            "remote_compute_submit_slurm",
            "Confirm-gated (propose_plan required): submit idempotent SLURM job on remote HPC.",
            spec_props,
            submit_req,
        ),
        mk_tool(
            "remote_compute_cancel_slurm",
            "Confirm-gated (propose_plan required): cancel active SLURM job via scancel.",
            json!({"profile_id": s_prop("Profile ID."), "submission_id": s_prop("Submission ID returned by remote_compute_submit_slurm.")}),
            &["profile_id", "submission_id"],
        ),
        mk_tool(
            "remote_compute_pullback_results",
            "Confirm-gated (propose_plan required): pull back validated Zone L QC/derived outputs (<=256 MiB, never raw SLC).", 
            json!({
                "profile_id": s_prop("Profile ID."),
                "engine": s_prop("Remote engine."),
                "project_id": s_prop("Project ID."),
                "run_id": s_prop("Run ID."),
                "job_id": s_prop("SLURM job ID or submission_id."),
                "zone_w_run_dir": s_prop("Remote Zone W run dir."),
                "project_root": s_prop("Local InSAR project root directory."),
                "sensor": s_prop("Optional sensor."),
                "aoi_bbox_snwe": {"type": "array", "items": {"type": "number"}},
                "estimated_pullback_mb": n_prop("Estimated Zone L pullback size in MB.")
            }),
            &["profile_id", "engine", "project_id", "run_id", "job_id", "zone_w_run_dir", "project_root"],
        ),
    ]
}

fn err_val(tool_id: &str, code: &str, msg: impl Into<String>) -> Value {
    sanitize_for_agent_trace(&json!({
        "ok": false,
        "tool_id": tool_id,
        "code": code,
        "error": msg.into()
    }))
}

fn strip_internal_fields(input: &Value) -> Value {
    let mut out = input.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.retain(|k, _| !k.starts_with("_eostage_"));
    }
    out
}

fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted = Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for k in keys {
                if let Some(v) = map.get(k) {
                    sorted.insert(k.clone(), canonicalize_json(v));
                }
            }
            Value::Object(sorted)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json).collect()),
        other => other.clone(),
    }
}

pub fn canonical_json_sha256(value: &Value) -> Result<String, String> {
    let stripped = strip_internal_fields(value);
    let canon = canonicalize_json(&stripped);
    let bytes = serde_json::to_vec(&canon).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(format!("{:x}", hasher.finalize()))
}

fn req_s<'a>(i: &'a Value, k: &str, t: &str) -> Result<&'a str, Value> {
    i.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err_val(t, "TOOL_ARGS_INVALID", format!("Missing `{k}`")))
}

fn req_submission_id<'a>(i: &'a Value, t: &str) -> Result<&'a str, Value> {
    i.get("submission_id")
        .or_else(|| i.get("client_submission_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err_val(t, "TOOL_ARGS_INVALID", "Missing `submission_id`"))
}

fn project_agent_json(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                let new_k = if k == "client_submission_token" {
                    "submission_id".to_owned()
                } else {
                    k
                };
                out.insert(new_k, project_agent_json(v));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(project_agent_json).collect()),
        other => other,
    }
}

fn parse_spec(i: &Value, t: &str) -> Result<InsarStackJobSpec, Value> {
    let eng = engine_kind_from_str(req_s(i, "engine", t)?)
        .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
    let b = i
        .get("aoi_bbox_snwe")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 4)
        .and_then(|a| {
            Some([
                a[0].as_f64()?,
                a[1].as_f64()?,
                a[2].as_f64()?,
                a[3].as_f64()?,
            ])
        })
        .ok_or_else(|| err_val(t, "TOOL_ARGS_INVALID", "aoi_bbox_snwe must be [S,N,W,E]"))?;
    let u = |k: &str, d: u64| i.get(k).and_then(Value::as_u64).unwrap_or(d);
    Ok(InsarStackJobSpec {
        target_profile_id: req_s(i, "profile_id", t)?.into(),
        project_id: req_s(i, "project_id", t)?.into(),
        run_id: req_s(i, "run_id", t)?.into(),
        engine: eng,
        sensor: req_s(i, "sensor", t)?.into(),
        aoi_bbox_snwe: b,
        zone_r_slc_dir: req_s(i, "zone_r_slc_dir", t)?.into(),
        zone_r_dem_path: req_s(i, "zone_r_dem_path", t)?.into(),
        zone_r_aux_dir: i
            .get("zone_r_aux_dir")
            .and_then(Value::as_str)
            .map(str::to_owned),
        zone_r_orbit_dir: i
            .get("zone_r_orbit_dir")
            .and_then(Value::as_str)
            .map(str::to_owned),
        zone_w_run_dir: req_s(i, "zone_w_run_dir", t)?.into(),
        slurm_partition: req_s(i, "slurm_partition", t)?.into(),
        slurm_account: i
            .get("slurm_account")
            .and_then(Value::as_str)
            .map(str::to_owned),
        cpus_per_task: u("cpus_per_task", 8) as u32,
        mem_gb: u("mem_gb", 32) as u32,
        gpus: u("gpus", 0) as u32,
        walltime_hours: u("walltime_hours", 12) as u32,
        engine_params: i.get("engine_params").cloned().unwrap_or_else(|| json!({})),
        run_remote_mintpy: i
            .get("run_remote_mintpy")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        max_pullback_bytes: u("max_pullback_bytes", DEFAULT_MAX_PULLBACK_BYTES),
    })
}

fn build_pullback_spec(
    pid: &str,
    eng: insar_agent::insar_engine_adapter::InsarRemoteEngineKind,
    proj_id: &str,
    rid: &str,
    zw: &str,
    p: &RemoteSshProfileRecord,
    i: &Value,
) -> InsarStackJobSpec {
    InsarStackJobSpec {
        target_profile_id: pid.into(),
        project_id: proj_id.into(),
        run_id: rid.into(),
        engine: eng,
        sensor: i
            .get("sensor")
            .and_then(Value::as_str)
            .unwrap_or("sentinel-1")
            .into(),
        aoi_bbox_snwe: [0.0, 1.0, 0.0, 1.0],
        zone_r_slc_dir: "/zone_r".into(),
        zone_r_dem_path: "/zone_r/dem".into(),
        zone_r_aux_dir: None,
        zone_r_orbit_dir: None,
        zone_w_run_dir: zw.into(),
        slurm_partition: p
            .default_partition
            .clone()
            .unwrap_or_else(|| "normal".into()),
        slurm_account: p.default_account.clone(),
        cpus_per_task: 8,
        mem_gb: 32,
        gpus: 0,
        walltime_hours: 12,
        engine_params: json!({}),
        run_remote_mintpy: false,
        max_pullback_bytes: DEFAULT_MAX_PULLBACK_BYTES,
    }
}

fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn validate_input(t: &str, i: &Value) -> Option<Value> {
    if !is_remote_compute_tool(t) {
        return None;
    }
    let r = match t {
        "remote_compute_list_profiles" => Ok(()),
        "remote_compute_preflight" => parse_spec(i, t).map(|_| ()),
        "remote_compute_submit_slurm" => parse_spec(i, t).and_then(|_| {
            let digest = req_s(i, "expected_plan_digest_sha256", t)?;
            if !is_valid_sha256_hex(digest) {
                return Err(err_val(
                    t,
                    "TOOL_ARGS_INVALID",
                    "expected_plan_digest_sha256 must be a 64-character lowercase hexadecimal SHA-256 digest",
                ));
            }
            Ok(())
        }),
        "remote_compute_poll_slurm" | "remote_compute_cancel_slurm" => req_s(i, "profile_id", t)
            .and_then(|_| req_submission_id(i, t).map(|_| ())),
        "remote_compute_pullback_results" => [
            "profile_id",
            "engine",
            "project_id",
            "run_id",
            "job_id",
            "zone_w_run_dir",
            "project_root",
        ]
        .iter()
        .try_for_each(|k| req_s(i, k, t).map(|_| ())),
        _ => Ok(()),
    };
    r.err()
}

pub fn validate_execution_input(t: &str, i: &Value) -> Option<Value> {
    if !is_remote_compute_tool(t) {
        return None;
    }
    if let Some(err) = validate_input(t, i) {
        return Some(err);
    }
    if !is_side_effect(t) {
        return None;
    }
    let Some(recorded_digest) = i
        .get(REMOTE_COMPUTE_PLAN_DIGEST_FIELD)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Some(err_val(
            t,
            "ERR_APPROVAL_REQUIRED",
            "Approved remote_compute write execution requires a frozen plan digest from propose_plan",
        ));
    };
    let computed_digest = match canonical_json_sha256(i) {
        Ok(d) => d,
        Err(e) => {
            return Some(err_val(
                t,
                "ERR_PLAN_DIGEST_MISMATCH",
                format!("Failed to hash execution arguments: {e}"),
            ));
        }
    };
    if computed_digest != recorded_digest {
        return Some(err_val(
            t,
            "ERR_PLAN_DIGEST_MISMATCH",
            "Execution arguments do not match the frozen approved plan digest",
        ));
    }
    None
}

pub fn annotate_plan_step(t: &str, i: &Value) -> Result<Option<Map<String, Value>>, Value> {
    if !is_side_effect(t) {
        return Ok(None);
    }
    if let Some(err) = validate_input(t, i) {
        return Err(err);
    }

    let mut ann = Map::new();
    ann.insert("zone_r_stays_remote".into(), json!(true));
    ann.insert("raw_slc_pullback_forbidden".into(), json!(true));

    if t == "remote_compute_submit_slurm" {
        let cpus = i
            .get("cpus_per_task")
            .and_then(Value::as_f64)
            .unwrap_or(8.0);
        let gpus = i.get("gpus").and_then(Value::as_f64).unwrap_or(0.0);
        let walltime = i
            .get("walltime_hours")
            .and_then(Value::as_f64)
            .unwrap_or(12.0);
        let max_pb_bytes = i
            .get("max_pullback_bytes")
            .and_then(Value::as_f64)
            .unwrap_or(DEFAULT_MAX_PULLBACK_BYTES as f64);
        let est_core_h = i
            .get("estimated_core_hours")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(cpus * walltime);
        let est_gpu_h = i
            .get("estimated_gpu_hours")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(gpus * walltime);
        let est_pb_mb = i
            .get("estimated_pullback_mb")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or((max_pb_bytes / (1024.0 * 1024.0)).round());
        ann.insert("estimated_core_hours".into(), json!(est_core_h));
        ann.insert("estimated_gpu_hours".into(), json!(est_gpu_h));
        ann.insert("estimated_pullback_mb".into(), json!(est_pb_mb));
        if let Some(exp) = i
            .get("expected_plan_digest_sha256")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ann.insert("expected_plan_digest_sha256".into(), json!(exp));
        }
    } else if t == "remote_compute_pullback_results" {
        let est_pb_mb = i
            .get("estimated_pullback_mb")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(120.0);
        ann.insert("estimated_pullback_mb".into(), json!(est_pb_mb));
    }

    // Compute tamper-proof SHA-256 over the exact post-annotation execution object
    // (with internal `_eostage_*` fields stripped) so `validate_execution_input`
    // detects any parameter mutation between approval and execution.
    let mut frozen = strip_internal_fields(i);
    if let Some(obj) = frozen.as_object_mut() {
        for (k, v) in &ann {
            obj.insert(k.clone(), v.clone());
        }
    }
    let digest = canonical_json_sha256(&frozen)
        .map_err(|e| err_val(t, "TOOL_ARGS_INVALID", format!("digest failed: {e}")))?;
    ann.insert(REMOTE_COMPUTE_PLAN_DIGEST_FIELD.into(), json!(digest));

    Ok(Some(ann))
}

fn logical_relative_path(base: &Path, full: &Path) -> String {
    full.strip_prefix(base)
        .ok()
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        .filter(|s| !s.is_empty())
        .or_else(|| full.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "artifact".to_owned())
}

fn redact_pullback_receipt(project_root: &Path, receipt: &RemotePullbackLandReceipt) -> Value {
    let quicklooks: Vec<String> = receipt
        .quicklook_png_paths
        .iter()
        .map(|p| logical_relative_path(project_root, p))
        .collect();
    json!({
        "stack_id": receipt.stack_id,
        "stack_rel_dir": logical_relative_path(project_root, &receipt.stack_dir),
        "handoff_rel_dir": logical_relative_path(project_root, &receipt.handoff_dir),
        "qc_summary_rel_path": logical_relative_path(project_root, &receipt.qc_summary_path),
        "pullback_manifest_rel_path": logical_relative_path(project_root, &receipt.pullback_manifest_path),
        "recommended_mintpy_cfg_rel_path": receipt
            .recommended_mintpy_cfg_path
            .as_deref()
            .map(|p| logical_relative_path(project_root, p)),
        "dolphin_handoff_hint": receipt.dolphin_handoff_hint,
        "direct_velocity_h5_rel_path": receipt
            .direct_velocity_h5_path
            .as_deref()
            .map(|p| logical_relative_path(project_root, p)),
        "quicklook_rel_paths": quicklooks,
        "verified_files": receipt.verified_files,
        "total_bytes": receipt.total_bytes,
        "manifest_registered": receipt.manifest_registered,
        "project_updated": receipt.project_updated,
        "project_id": receipt.project_id,
    })
}

pub fn execute(
    t: &str,
    i: &Value,
    d: &Path,
    rc: &RemoteComputeRuntimeState,
    rt: Option<&InsarAssistantRuntime>,
) -> Value {
    let out = match t {
        "remote_compute_list_profiles" => match list_profiles(rc, d) {
            Ok(p) => {
                let redacted: Vec<Value> = p
                    .into_iter()
                    .map(|prof| {
                        json!({
                            "profile_id": prof.profile_id,
                            "display_name": prof.display_name,
                            "host": prof.host,
                            "port": prof.port,
                            "user": prof.user,
                            "host_key_policy": prof.host_key_policy,
                            "default_zone_r_root": prof.default_zone_r_root,
                            "default_zone_w_root": prof.default_zone_w_root,
                            "default_partition": prof.default_partition,
                            "default_account": prof.default_account,
                            "connect_timeout_secs": prof.connect_timeout_secs,
                        })
                    })
                    .collect();
                json!({"ok": true, "tool_id": t, "profiles": redacted})
            }
            Err(e) => err_val(t, &e.code, e.context.unwrap_or(e.message_key)),
        },
        "remote_compute_preflight" => (|| -> Result<Value, Value> {
            let sp = parse_spec(i, t)?;
            let p = get_profile(rc, d, &sp.target_profile_id)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let tx = open_tx(&p)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let _guard = TransportCloseGuard(Arc::clone(&tx));
            let res = preflight_with_transport(&sp, tx.as_ref(), &rc.register_cancel_flag())
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            Ok(json!({
                "ok": true,
                "tool_id": t,
                "preflight": res.preflight,
                "plan_digest_sha256": res.plan.plan_digest_sha256,
                "script_count": res.plan.files_to_upload.len(),
                "stage_chain_count": res.plan.stage_chain_count,
                "estimated_disk_gb": res.plan.estimated_disk_gb,
                "estimated_core_hours": (sp.cpus_per_task as f64) * (sp.walltime_hours as f64),
                "estimated_gpu_hours": (sp.gpus as f64) * (sp.walltime_hours as f64),
                "estimated_pullback_mb": ((sp.max_pullback_bytes as f64) / (1024.0 * 1024.0)).round(),
            }))
        })()
        .unwrap_or_else(|e| e),
        "remote_compute_submit_slurm" => (|| -> Result<Value, Value> {
            let sp = parse_spec(i, t)?;
            let expected_digest = i
                .get("expected_plan_digest_sha256")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let p = get_profile(rc, d, &sp.target_profile_id)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let tx = open_tx(&p)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let _guard = TransportCloseGuard(Arc::clone(&tx));
            let c = rc.register_cancel_flag();
            let pre = preflight_with_transport(&sp, tx.as_ref(), &c)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let h = submit_with_shared_ledger(
                rc,
                d,
                p.user.clone(),
                &sp,
                &pre.plan,
                expected_digest,
                tx,
                &c,
            )
            .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            Ok(json!({"ok": true, "tool_id": t, "handle": h}))
        })()
        .unwrap_or_else(|e| e),
        "remote_compute_poll_slurm" => (|| -> Result<Value, Value> {
            let (pid, sid) = (req_s(i, "profile_id", t)?, req_submission_id(i, t)?);
            let p = get_profile(rc, d, pid)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            verify_token_profile_binding(rc, d, &p.profile_id, sid)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let tx = open_tx(&p)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let _guard = TransportCloseGuard(Arc::clone(&tx));
            let r = open_shared_ctrl(rc, d, &p, tx)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?
                .poll_and_reconcile(sid, &rc.register_cancel_flag())
                .map_err(|e| err_val(t, "REMOTE_POLL_FAILED", e.to_string()))?;
            Ok(json!({"ok": true, "tool_id": t, "status": r}))
        })()
        .unwrap_or_else(|e| e),
        "remote_compute_cancel_slurm" => (|| -> Result<Value, Value> {
            let (pid, sid) = (req_s(i, "profile_id", t)?, req_submission_id(i, t)?);
            let p = get_profile(rc, d, pid)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            verify_token_profile_binding(rc, d, &p.profile_id, sid)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let tx = open_tx(&p)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let _guard = TransportCloseGuard(Arc::clone(&tx));
            let r = open_shared_ctrl(rc, d, &p, tx)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?
                .cancel(sid, &rc.register_cancel_flag())
                .map_err(|e| err_val(t, "REMOTE_CANCEL_FAILED", e.to_string()))?;
            Ok(json!({"ok": true, "tool_id": t, "receipt": r}))
        })()
        .unwrap_or_else(|e| e),
        "remote_compute_pullback_results" => (|| -> Result<Value, Value> {
            let (pid, eng_s, proj_id, rid, jid, zw, pr) = (
                req_s(i, "profile_id", t)?,
                req_s(i, "engine", t)?,
                req_s(i, "project_id", t)?,
                req_s(i, "run_id", t)?,
                req_s(i, "job_id", t)?,
                req_s(i, "zone_w_run_dir", t)?,
                req_s(i, "project_root", t)?,
            );
            let eng = engine_kind_from_str(eng_s)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let p = get_profile(rc, d, pid)
                .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            let project_root_path = Path::new(pr);
            let spec = build_pullback_spec(pid, eng, proj_id, rid, zw, &p, i);
            let handle = SubmittedJobHandle {
                engine: eng,
                project_id: proj_id.into(),
                run_id: rid.into(),
                plan_digest_sha256: String::new(),
                client_submission_token: jid.into(),
                slurm_job_id: jid.into(),
                slurm_job_name: String::new(),
                dependent_job_ids: vec![],
                zone_w_run_dir: zw.into(),
                reused_existing_job: false,
            };
            let req = RemotePullbackIpcRequest {
                spec,
                handle,
                project_root: project_root_path.to_path_buf(),
                recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
            };
            let (ifg, proj) = rt
                .map(|r| (r.ifg_state.clone(), r.project_state.clone()))
                .unwrap_or_default();
            let emitter = rt.and_then(InsarAssistantRuntime::current_event_emitter);
            let r = pullback_with_profile(
                rc,
                d,
                &p,
                req,
                &ifg,
                &proj,
                emitter.as_ref(),
                &rc.register_cancel_flag(),
            )
            .map_err(|e| err_val(t, &e.code, e.context.unwrap_or(e.message_key)))?;
            Ok(json!({
                "ok": true,
                "tool_id": t,
                "receipt": redact_pullback_receipt(project_root_path, &r),
            }))
        })()
        .unwrap_or_else(|e| e),
        _ => err_val(t, "TOOL_UNKNOWN", format!("Unknown `{t}`")),
    };
    sanitize_for_agent_trace(&project_agent_json(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_agent::permission::Tier;

    #[test]
    fn registers_three_read_and_three_confirm_tools_and_enforces_digest() {
        assert_eq!(extension_tools().len(), 6);
        for t in READ_ONLY_TOOLS {
            assert!(is_read_only(t) && !is_side_effect(t));
        }
        for t in SIDE_EFFECT_TOOLS {
            assert!(is_side_effect(t) && !is_read_only(t));
            assert_eq!(Tier::of_tool(t), Tier::Confirm);
        }

        let valid_submit = json!({
            "profile_id": "hpc-a",
            "engine": "isce2_tops_stack",
            "project_id": "proj-1",
            "run_id": "run-1",
            "sensor": "sentinel-1",
            "aoi_bbox_snwe": [30.0, 31.0, 100.0, 101.0],
            "zone_r_slc_dir": "/data/slc",
            "zone_r_dem_path": "/data/dem.wgs84",
            "zone_w_run_dir": "/scratch/u/run-1",
            "slurm_partition": "gpu",
            "cpus_per_task": 8,
            "mem_gb": 32,
            "gpus": 1,
            "walltime_hours": 6,
            "expected_plan_digest_sha256": "a".repeat(64)
        });
        assert!(validate_input("remote_compute_submit_slurm", &valid_submit).is_none());
        // Without frozen plan digest, execution validation must reject!
        let missing = validate_execution_input("remote_compute_submit_slurm", &valid_submit)
            .expect("must reject unannotated write execution");
        assert_eq!(missing["code"], "ERR_APPROVAL_REQUIRED");

        // Annotate via propose_plan -> freezes estimates + tamper-proof digest.
        let ann = annotate_plan_step("remote_compute_submit_slurm", &valid_submit)
            .unwrap()
            .expect("side effect tool must return annotations");
        assert_eq!(ann["zone_r_stays_remote"], json!(true));
        assert_eq!(ann["raw_slc_pullback_forbidden"], json!(true));
        assert_eq!(ann["estimated_core_hours"], json!(48.0));
        assert_eq!(ann["estimated_gpu_hours"], json!(6.0));
        assert_eq!(ann["expected_plan_digest_sha256"], json!("a".repeat(64)));
        assert!(ann.contains_key(REMOTE_COMPUTE_PLAN_DIGEST_FIELD));

        let mut approved = valid_submit.clone();
        for (k, v) in ann {
            approved.as_object_mut().unwrap().insert(k, v);
        }
        approved
            .as_object_mut()
            .unwrap()
            .insert("_eostage_approval_plan_id".into(), json!("plan-1"));
        assert!(validate_execution_input("remote_compute_submit_slurm", &approved).is_none());

        // Tampering with any parameter after approval must be rejected!
        let mut tampered = approved.clone();
        tampered
            .as_object_mut()
            .unwrap()
            .insert("walltime_hours".into(), json!(99));
        let denied = validate_execution_input("remote_compute_submit_slurm", &tampered)
            .expect("tampered arguments must be rejected");
        assert_eq!(denied["code"], "ERR_PLAN_DIGEST_MISMATCH");
    }

    #[test]
    fn redact_pullback_receipt_strips_absolute_paths() {
        let root = std::env::temp_dir().join("eostage_redact_secret_root/projects/my_insar");
        let root_str = root.to_string_lossy().into_owned();
        let receipt = RemotePullbackLandReceipt {
            stack_id: "remote_hpc:isce2:r1".into(),
            stack_dir: root.join("03_Ifg_Stacks/remote_isce2_r1"),
            handoff_dir: root.join("04_Inversion_Runs/remote_r1"),
            qc_summary_path: root.join("03_Ifg_Stacks/remote_isce2_r1/qc/qc_summary.json"),
            pullback_manifest_path: root
                .join("03_Ifg_Stacks/remote_isce2_r1/qc/pullback_manifest.v1.json"),
            recommended_mintpy_cfg_path: Some(
                root.join("04_Inversion_Runs/remote_r1/recommended_mintpy.cfg"),
            ),
            dolphin_handoff_hint: None,
            direct_velocity_h5_path: Some(
                root.join("03_Ifg_Stacks/remote_isce2_r1/derived/geo_velocity.h5"),
            ),
            quicklook_png_paths: vec![root.join("03_Ifg_Stacks/remote_isce2_r1/qc/coherence.png")],
            verified_files: vec!["qc/coherence.png".into()],
            total_bytes: 128,
            manifest_registered: true,
            project_updated: true,
            project_id: Some("proj-1".into()),
        };
        let redacted = sanitize_for_agent_trace(&redact_pullback_receipt(&root, &receipt));
        let serialized = serde_json::to_string(&redacted).unwrap();
        assert!(!serialized.contains(&root_str));
        assert_eq!(
            redacted["stack_rel_dir"],
            json!("03_Ifg_Stacks/remote_isce2_r1")
        );
        assert_eq!(
            redacted["direct_velocity_h5_rel_path"],
            json!("03_Ifg_Stacks/remote_isce2_r1/derived/geo_velocity.h5")
        );
    }

    #[test]
    fn submit_slurm_schema_and_validation_require_64_char_lowercase_hex_digest() {
        let submit_tool = extension_tools()
            .into_iter()
            .find(|t| t.name == "remote_compute_submit_slurm")
            .expect("remote_compute_submit_slurm must be registered");
        let required = submit_tool.parameters["required"]
            .as_array()
            .expect("required array");
        assert!(
            required
                .iter()
                .any(|v| v.as_str() == Some("expected_plan_digest_sha256")),
            "remote_compute_submit_slurm schema must require expected_plan_digest_sha256"
        );

        let base_submit = json!({
            "profile_id": "hpc-a",
            "engine": "isce2_tops_stack",
            "project_id": "proj-1",
            "run_id": "run-1",
            "sensor": "sentinel-1",
            "aoi_bbox_snwe": [30.0, 31.0, 100.0, 101.0],
            "zone_r_slc_dir": "/data/slc",
            "zone_r_dem_path": "/data/dem.wgs84",
            "zone_w_run_dir": "/scratch/u/run-1",
            "slurm_partition": "gpu",
            "cpus_per_task": 8,
            "mem_gb": 32,
            "gpus": 1,
            "walltime_hours": 6
        });
        // Missing digest must be rejected in validate_input, annotate_plan_step, and validate_execution_input.
        let err_missing = validate_input("remote_compute_submit_slurm", &base_submit)
            .expect("missing digest must be rejected");
        assert_eq!(err_missing["code"], "TOOL_ARGS_INVALID");
        assert!(annotate_plan_step("remote_compute_submit_slurm", &base_submit).is_err());
        let exec_missing = validate_execution_input("remote_compute_submit_slurm", &base_submit)
            .expect("missing digest must be rejected at execution");
        assert_eq!(exec_missing["code"], "TOOL_ARGS_INVALID");

        // Malformed digests (empty, short, uppercase hex, non-hex) must all be rejected.
        for bad in [
            "".to_owned(),
            "abc123".to_owned(),
            "A".repeat(64),
            format!("{}g", "0".repeat(63)),
            "0".repeat(63),
            "0".repeat(65),
        ] {
            let mut payload = base_submit.clone();
            payload
                .as_object_mut()
                .unwrap()
                .insert("expected_plan_digest_sha256".into(), json!(bad));
            let err = validate_input("remote_compute_submit_slurm", &payload)
                .expect("malformed digest must be rejected");
            assert_eq!(err["code"], "TOOL_ARGS_INVALID");
            assert!(annotate_plan_step("remote_compute_submit_slurm", &payload).is_err());
        }

        // Valid 64-char lowercase hex digest is accepted.
        let valid_digest = "0123456789abcdef".repeat(4);
        let mut valid_payload = base_submit;
        valid_payload
            .as_object_mut()
            .unwrap()
            .insert("expected_plan_digest_sha256".into(), json!(valid_digest));
        assert!(validate_input("remote_compute_submit_slurm", &valid_payload).is_none());
        assert!(
            annotate_plan_step("remote_compute_submit_slurm", &valid_payload)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn extension_tools_pass_outbound_safe_value_across_all_protocols_and_enforce_closed_schemas() {
        use insar_agent_model::{transport::ModelRoute, Message, Protocol};

        let tools = extension_tools();
        assert_eq!(tools.len(), 6);
        for tool in &tools {
            assert_eq!(
                tool.parameters["additionalProperties"],
                json!(false),
                "tool `{}` must set additionalProperties=false",
                tool.name
            );
            let serialized = serde_json::to_string(&tool.parameters).unwrap();
            assert!(
                !serialized.contains("client_submission_token"),
                "tool `{}` schema must not expose sensitive key client_submission_token",
                tool.name
            );
        }

        let msgs = vec![
            Message {
                role: "system".into(),
                content: REMOTE_COMPUTE_SYSTEM_PROMPT.into(),
            },
            Message {
                role: "user".into(),
                content: "Check remote HPC profiles and poll SLURM status.".into(),
            },
        ];
        for (protocol, url) in [
            (Protocol::ChatCompletions, "https://example.invalid/v1"),
            (Protocol::Responses, "https://example.invalid/v1"),
            (Protocol::AnthropicMessages, "https://example.invalid"),
            (
                Protocol::GoogleGemini,
                "https://generativelanguage.googleapis.com/v1beta",
            ),
        ] {
            let route = ModelRoute::new(protocol, url, "test-model")
                .expect("route")
                .with_max_output_tokens(Some(16384));
            let (_, body) = route.request(&msgs, &tools).expect("request body");
            assert_eq!(
                insar_agent::run::safe_value(&body)
                    .unwrap_or_else(|e| panic!("outbound blocked on {:?}: {e}", protocol)),
                body
            );
        }
    }

    #[test]
    fn submission_id_projection_survives_agent_trace_and_accepts_legacy_alias() {
        use insar_agent::compute_target::ComputeJobState;
        use insar_agent::insar_engine_adapter::InsarRemoteEngineKind;
        use insar_agent::slurm_controller::{
            ReconcileSource, SlurmCancelReceipt, SlurmReconcileResult,
        };

        // Both canonical `submission_id` and legacy `client_submission_token` are accepted on input.
        for tool in ["remote_compute_poll_slurm", "remote_compute_cancel_slurm"] {
            assert!(validate_input(
                tool,
                &json!({"profile_id": "hpc-a", "submission_id": "sub-123"})
            )
            .is_none());
            assert!(validate_input(
                tool,
                &json!({"profile_id": "hpc-a", "client_submission_token": "sub-legacy"})
            )
            .is_none());
            let missing = validate_input(tool, &json!({"profile_id": "hpc-a"}))
                .expect("missing submission_id must fail");
            assert_eq!(missing["code"], "TOOL_ARGS_INVALID");
        }

        // Projected outputs for submit / poll / cancel preserve `submission_id` across sanitize + safe_value.
        let handle = SubmittedJobHandle {
            engine: InsarRemoteEngineKind::Isce2TopsStack,
            project_id: "proj-1".into(),
            run_id: "run-1".into(),
            plan_digest_sha256: "a".repeat(64),
            client_submission_token: "sub-001".into(),
            slurm_job_id: "12345".into(),
            slurm_job_name: "eostage-run-1".into(),
            dependent_job_ids: vec![],
            zone_w_run_dir: "/scratch/u/run-1".into(),
            reused_existing_job: false,
        };
        let status = SlurmReconcileResult {
            client_submission_token: "sub-001".into(),
            slurm_job_id: Some("12345".into()),
            state: ComputeJobState::Running,
            raw_slurm_state: Some("RUNNING".into()),
            elapsed: Some("00:12:34".into()),
            reason: None,
            exit_code: None,
            reconnected: false,
            source: ReconcileSource::Squeue,
        };
        let receipt = SlurmCancelReceipt {
            client_submission_token: "sub-001".into(),
            cancelled_job_ids: vec!["12345".into()],
            already_terminal: false,
        };

        for (label, envelope) in [
            (
                "handle",
                json!({"ok": true, "tool_id": "remote_compute_submit_slurm", "handle": handle}),
            ),
            (
                "status",
                json!({"ok": true, "tool_id": "remote_compute_poll_slurm", "status": status}),
            ),
            (
                "receipt",
                json!({"ok": true, "tool_id": "remote_compute_cancel_slurm", "receipt": receipt}),
            ),
        ] {
            let projected = sanitize_for_agent_trace(&project_agent_json(envelope));
            assert_eq!(projected[label]["submission_id"], json!("sub-001"));
            assert!(projected[label].get("client_submission_token").is_none());
            assert_eq!(
                insar_agent::run::safe_value(&projected)
                    .unwrap_or_else(|e| panic!("{label} blocked by safe_value: {e}")),
                projected
            );
        }
    }

    #[test]
    fn default_max_pullback_bytes_in_parse_spec_and_pullback_passes_validate_common() {
        use insar_agent::insar_engine_adapter::InsarRemoteEngineKind;

        let omitted_quota_input = json!({
            "profile_id": "hpc-a",
            "engine": "isce2_tops_stack",
            "project_id": "proj-1",
            "run_id": "run-1",
            "sensor": "sentinel-1",
            "aoi_bbox_snwe": [30.0, 31.0, 100.0, 101.0],
            "zone_r_slc_dir": "/data/slc",
            "zone_r_dem_path": "/data/dem.wgs84",
            "zone_w_run_dir": "/scratch/u/run-1",
            "slurm_partition": "gpu",
            "cpus_per_task": 8,
            "mem_gb": 32,
            "gpus": 1,
            "walltime_hours": 6
        });
        let parsed = parse_spec(&omitted_quota_input, "remote_compute_preflight")
            .expect("parse_spec must succeed when max_pullback_bytes is omitted");
        assert_eq!(parsed.max_pullback_bytes, DEFAULT_MAX_PULLBACK_BYTES);
        parsed
            .validate_common()
            .expect("parse_spec default max_pullback_bytes must pass validate_common()");

        let profile: RemoteSshProfileRecord = serde_json::from_str(
            r#"{"profile_id":"hpc-a","display_name":"HPC A","host":"hpc.edu","user":"u","auth":{"mode":"ssh_agent"}}"#, 
        )
        .unwrap();
        let pb_spec = build_pullback_spec(
            "hpc-a",
            InsarRemoteEngineKind::Isce2TopsStack,
            "proj-1",
            "run-1",
            "/scratch/u/run-1",
            &profile,
            &json!({}),
        );
        assert_eq!(pb_spec.max_pullback_bytes, DEFAULT_MAX_PULLBACK_BYTES);
        pb_spec
            .validate_common()
            .expect("pullback spec default max_pullback_bytes must pass validate_common()");
    }

    #[test]
    fn preflight_and_submit_schemas_expose_run_remote_mintpy_boolean() {
        let tools = extension_tools();
        for tool_name in ["remote_compute_preflight", "remote_compute_submit_slurm"] {
            let tool = tools
                .iter()
                .find(|t| t.name == tool_name)
                .unwrap_or_else(|| panic!("{tool_name} must be registered"));
            let prop = &tool.parameters["properties"]["run_remote_mintpy"];
            assert_eq!(
                prop["type"],
                json!("boolean"),
                "{tool_name} schema must expose boolean run_remote_mintpy"
            );
        }

        let with_mintpy = json!({
            "profile_id": "hpc-a",
            "engine": "isce2_tops_stack",
            "project_id": "proj-1",
            "run_id": "run-1",
            "sensor": "sentinel-1",
            "aoi_bbox_snwe": [30.0, 31.0, 100.0, 101.0],
            "zone_r_slc_dir": "/data/slc",
            "zone_r_dem_path": "/data/dem.wgs84",
            "zone_w_run_dir": "/scratch/u/run-1",
            "slurm_partition": "gpu",
            "cpus_per_task": 8,
            "mem_gb": 32,
            "gpus": 0,
            "walltime_hours": 6,
            "run_remote_mintpy": true
        });
        let parsed = parse_spec(&with_mintpy, "remote_compute_preflight").unwrap();
        assert!(parsed.run_remote_mintpy);
    }
}
