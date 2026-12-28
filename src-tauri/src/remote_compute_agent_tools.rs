//! Standalone Agent extension tools for remote SSH/SLURM HPC InSAR compute.
//! 3 read-only tools + 3 `Tier::Confirm` write tools with frozen cost/risk annotations.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use insar_agent::insar_engine_adapter::{InsarStackJobSpec, SubmittedJobHandle};
use insar_agent::pullback_validator::DEFAULT_MAX_PULLBACK_BYTES;
use insar_agent::remote_transport::RemoteTransportExecutor;
use insar_agent_model::ToolDescription;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::insar_assistant_tools::{InsarAssistantRuntime, PLAN_DIGEST_FIELD};
use crate::remote_compute_commands::{
    engine_kind_from_str, get_profile, list_profiles, open_ctrl, open_ledger, open_tx,
    preflight_with_transport, pullback_with_profile, submit_with_transport,
    RemoteComputeRuntimeState as RcS, RemotePullbackIpcRequest,
};

pub const REMOTE_COMPUTE_SYSTEM_PROMPT: &str = "\
Remote SSH/SLURM HPC InSAR 编排工具（Zone-R TB 级原始 SLC/RSLC/CSLC 严禁回传本地，单次回传上限 256 MiB）：\n\
- 只读：`remote_compute_inspect_profiles`、`remote_compute_preflight_probe`、`remote_compute_poll_job`\n\
- 需确认（Tier::Confirm）：`remote_compute_submit_slurm`、`remote_compute_cancel_slurm`、`remote_compute_pullback_results`";

const READ_ONLY: &[&str] = &[
    "remote_compute_inspect_profiles",
    "remote_compute_preflight_probe",
    "remote_compute_poll_job",
];
const SIDE_EFFECT: &[&str] = &[
    "remote_compute_submit_slurm",
    "remote_compute_cancel_slurm",
    "remote_compute_pullback_results",
];
const MAX_PB_MB: u64 = DEFAULT_MAX_PULLBACK_BYTES / (1024 * 1024);
const TOOLS_JSON: &str = r#"[
{"name":"remote_compute_inspect_profiles","description":"只读列出非密钥 SSH/SLURM 档案与作业台账。","parameters":{"type":"object","additionalProperties":false,"properties":{"profile_id":{"type":"string","maxLength":64}}}},
{"name":"remote_compute_preflight_probe","description":"只读零写入远端预检并生成计划摘要。","parameters":{"type":"object","additionalProperties":false,"required":["profile_id","engine","zone_r_slc_dir","zone_r_dem_path","zone_w_run_dir","slurm_partition"],"properties":{"profile_id":{"type":"string"},"engine":{"type":"string","enum":["isce2","isce2_alos","gamma","isce3","dolphin"]},"zone_r_slc_dir":{"type":"string"},"zone_r_dem_path":{"type":"string"},"zone_w_run_dir":{"type":"string"},"slurm_partition":{"type":"string"},"slurm_account":{"type":"string"},"cpus_per_task":{"type":"integer"},"mem_gb":{"type":"integer"},"gpus":{"type":"integer"},"walltime_hours":{"type":"integer"}}}},
{"name":"remote_compute_poll_job","description":"只读轮询并对账远端 SLURM 作业状态。","parameters":{"type":"object","additionalProperties":false,"required":["profile_id","client_submission_token"],"properties":{"profile_id":{"type":"string"},"client_submission_token":{"type":"string"}}}},
{"name":"remote_compute_submit_slurm","description":"需确认：提交远端 SLURM 作业（冻结核时/GPU 与计划摘要）。","parameters":{"type":"object","additionalProperties":false,"required":["profile_id","engine","zone_r_slc_dir","zone_r_dem_path","zone_w_run_dir","slurm_partition","cpus_per_task","mem_gb","walltime_hours"],"properties":{"profile_id":{"type":"string"},"engine":{"type":"string","enum":["isce2","isce2_alos","gamma","isce3","dolphin"]},"zone_r_slc_dir":{"type":"string"},"zone_r_dem_path":{"type":"string"},"zone_w_run_dir":{"type":"string"},"slurm_partition":{"type":"string"},"slurm_account":{"type":"string"},"cpus_per_task":{"type":"integer"},"mem_gb":{"type":"integer"},"gpus":{"type":"integer"},"walltime_hours":{"type":"integer"},"max_pullback_mb":{"type":"integer","maximum":256}}}},
{"name":"remote_compute_cancel_slurm","description":"需确认：取消远端 SLURM 作业（scancel）。","parameters":{"type":"object","additionalProperties":false,"required":["profile_id","client_submission_token"],"properties":{"profile_id":{"type":"string"},"client_submission_token":{"type":"string"}}}},
{"name":"remote_compute_pullback_results","description":"需确认：回传 <=256 MiB 质检图与派生 H5 并注册到本地工程。","parameters":{"type":"object","additionalProperties":false,"required":["profile_id","engine","run_id","slurm_job_id","zone_r_slc_dir","zone_r_dem_path","zone_w_run_dir","slurm_partition","project_root"],"properties":{"profile_id":{"type":"string"},"engine":{"type":"string","enum":["isce2","isce2_alos","gamma","isce3","dolphin"]},"run_id":{"type":"string"},"slurm_job_id":{"type":"string"},"zone_r_slc_dir":{"type":"string"},"zone_r_dem_path":{"type":"string"},"zone_w_run_dir":{"type":"string"},"slurm_partition":{"type":"string"},"project_root":{"type":"string"},"max_pullback_mb":{"type":"integer","maximum":256}}}}
]"#;

pub fn is_remote_compute_tool(id: &str) -> bool {
    READ_ONLY.contains(&id) || SIDE_EFFECT.contains(&id)
}
pub fn is_read_only(id: &str) -> bool {
    READ_ONLY.contains(&id)
}
pub fn is_side_effect(id: &str) -> bool {
    SIDE_EFFECT.contains(&id)
}
pub fn extension_tools() -> Vec<ToolDescription> {
    serde_json::from_str(TOOLS_JSON).unwrap_or_default()
}
fn err_env(id: &str, code: &str, msg: &str) -> Value {
    json!({"ok":false,"tool_id":id,"code":code,"error":msg})
}
fn sh_err(id: &str, e: crate::ShellError) -> Value {
    err_env(id, &e.code, e.context.as_deref().unwrap_or(&e.message_key))
}
fn req_str<'a>(id: &str, v: &'a Value, k: &str) -> Result<&'a str, Value> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err_env(id, "INVALID_INPUT", &format!("Missing `{k}`")))
}
fn u64_or(v: &Value, k: &str, def: u64) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(def)
}

pub fn validate_input(id: &str, input: &Value) -> Option<Value> {
    if !is_remote_compute_tool(id) {
        return None;
    }
    if !input.is_object() {
        return Some(err_env(id, "INVALID_INPUT", "Expected JSON object"));
    }
    if input
        .get("max_pullback_mb")
        .and_then(Value::as_u64)
        .is_some_and(|m| m == 0 || m > MAX_PB_MB)
    {
        return Some(err_env(
            id,
            "PULLBACK_CAP_EXCEEDED",
            "max_pullback_mb must be 1..=256",
        ));
    }
    let keys: &[&str] = match id {
        "remote_compute_poll_job" | "remote_compute_cancel_slurm" => {
            &["profile_id", "client_submission_token"]
        }
        "remote_compute_preflight_probe" | "remote_compute_submit_slurm" => &[
            "profile_id",
            "engine",
            "zone_r_slc_dir",
            "zone_r_dem_path",
            "zone_w_run_dir",
            "slurm_partition",
        ],
        "remote_compute_pullback_results" => &[
            "profile_id",
            "engine",
            "run_id",
            "slurm_job_id",
            "project_root",
        ],
        _ => &[],
    };
    for k in keys {
        if let Err(e) = req_str(id, input, k) {
            return Some(e);
        }
    }
    if let Some(eng) = input.get("engine").and_then(Value::as_str) {
        if let Err(e) = engine_kind_from_str(eng) {
            return Some(sh_err(id, e));
        }
    }
    None
}

pub fn annotate_plan_step(id: &str, input: &Value) -> Result<Option<Map<String, Value>>, Value> {
    if !is_side_effect(id) {
        return Ok(None);
    }
    if let Some(err) = validate_input(id, input) {
        return Err(err);
    }
    let mut cleaned = input.clone();
    if let Some(o) = cleaned.as_object_mut() {
        o.remove("_eostage_approval_plan_id");
        o.remove(PLAN_DIGEST_FIELD);
    }
    let mut h = Sha256::new();
    h.update(b"eostage-remote-compute-v1:");
    h.update(id.as_bytes());
    h.update(
        serde_json::to_string(&cleaned)
            .unwrap_or_default()
            .as_bytes(),
    );
    let d: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let (cpus, gpus, hrs) = (
        u64_or(input, "cpus_per_task", 8),
        u64_or(input, "gpus", 0),
        u64_or(input, "walltime_hours", 4),
    );
    let pb = u64_or(input, "max_pullback_mb", MAX_PB_MB).min(MAX_PB_MB);
    Ok(json!({PLAN_DIGEST_FIELD:d,"plan_digest_sha256":d,"tier":"confirm","estimated_core_hours":cpus.saturating_mul(hrs),"estimated_gpu_hours":gpus.saturating_mul(hrs),"estimated_pullback_mb":pb,"zone_r_stays_remote":true,"raw_slc_pullback_forbidden":true}).as_object().cloned())
}

fn spec_from_input(id: &str, v: &Value) -> Result<InsarStackJobSpec, Value> {
    let eng = engine_kind_from_str(req_str(id, v, "engine")?).map_err(|e| sh_err(id, e))?;
    let pb = u64_or(v, "max_pullback_mb", MAX_PB_MB).min(MAX_PB_MB) * 1024 * 1024;
    let s = |k, d| v.get(k).and_then(Value::as_str).unwrap_or(d);
    let aoi = v
        .get("aoi_bbox_snwe")
        .cloned()
        .unwrap_or_else(|| json!([30.0, 31.0, 100.0, 101.0]));
    serde_json::from_value(json!({"target_profile_id":req_str(id,v,"profile_id")?,"project_id":s("project_id","default_project"),"run_id":s("run_id","remote_run"),"engine":eng,"sensor":s("sensor","sentinel-1"),"aoi_bbox_snwe":aoi,"zone_r_slc_dir":req_str(id,v,"zone_r_slc_dir")?,"zone_r_dem_path":req_str(id,v,"zone_r_dem_path")?,"zone_w_run_dir":req_str(id,v,"zone_w_run_dir")?,"slurm_partition":req_str(id,v,"slurm_partition")?,"slurm_account":v.get("slurm_account"),"cpus_per_task":u64_or(v,"cpus_per_task",8),"mem_gb":u64_or(v,"mem_gb",32),"gpus":u64_or(v,"gpus",0),"walltime_hours":u64_or(v,"walltime_hours",4),"max_pullback_bytes":pb}))
        .map_err(|e| err_env(id, "INVALID_INPUT", &e.to_string()))
}

pub fn execute(
    id: &str,
    input: &Value,
    d: &Path,
    rc: &RcS,
    insar: Option<&InsarAssistantRuntime>,
) -> Value {
    if let Some(err) = validate_input(id, input) {
        return err;
    }
    let cancel = rc.register_cancel_flag();
    let se = |e| sh_err(id, e);
    let run = || -> Result<Value, Value> {
        match id {
            "remote_compute_inspect_profiles" => {
                let f = input.get("profile_id").and_then(Value::as_str);
                let profiles: Vec<Value> = list_profiles(rc, d).map_err(se)?.into_iter().filter(|p| f.is_none_or(|x| x == p.profile_id))
                    .map(|p| json!({"profile_id":p.profile_id,"display_name":p.display_name,"host":p.host,"port":p.port,"user":p.user,"default_partition":p.default_partition})).collect();
                let jobs = open_ledger(d)
                    .map(|l| l.list_all().into_iter().cloned().collect::<Vec<_>>())
                    .unwrap_or_default();
                Ok(json!({"ok":true,"tool_id":id,"profiles":profiles,"jobs":jobs}))
            }
            "remote_compute_preflight_probe" => {
                let spec = spec_from_input(id, input)?;
                let prof = get_profile(rc, d, &spec.target_profile_id).map_err(se)?;
                let res = preflight_with_transport(&spec, &open_tx(&prof).map_err(se)?, &cancel)
                    .map_err(se)?;
                Ok(
                    json!({"ok":true,"tool_id":id,"preflight":res.preflight,"plan_digest_sha256":res.plan.plan_digest_sha256,"entry_sbatch_path":res.plan.entry_sbatch_path}),
                )
            }
            "remote_compute_poll_job" | "remote_compute_cancel_slurm" => {
                let prof = get_profile(rc, d, req_str(id, input, "profile_id")?).map_err(se)?;
                let (tok, ctrl) = (
                    req_str(id, input, "client_submission_token")?,
                    open_ctrl(d, &prof).map_err(se)?,
                );
                if id == "remote_compute_poll_job" {
                    let r = ctrl
                        .poll_and_reconcile(tok, &cancel)
                        .map_err(|e| err_env(id, "REMOTE_POLL_FAILED", &e.to_string()))?;
                    Ok(json!({"ok":true,"tool_id":id,"reconcile":r}))
                } else {
                    let r = ctrl
                        .cancel(tok, &cancel)
                        .map_err(|e| err_env(id, "REMOTE_CANCEL_FAILED", &e.to_string()))?;
                    Ok(json!({"ok":true,"tool_id":id,"receipt":r}))
                }
            }
            "remote_compute_submit_slurm" => {
                let spec = spec_from_input(id, input)?;
                let prof = get_profile(rc, d, &spec.target_profile_id).map_err(se)?;
                let tx: Arc<dyn RemoteTransportExecutor> = Arc::new(open_tx(&prof).map_err(se)?);
                let pre = preflight_with_transport(&spec, tx.as_ref(), &cancel).map_err(se)?;
                let h = submit_with_transport(
                    open_ledger(d).map_err(se)?,
                    prof.user,
                    &spec,
                    &pre.plan,
                    tx,
                    &cancel,
                )
                .map_err(se)?;
                Ok(json!({"ok":true,"tool_id":id,"handle":h}))
            }
            "remote_compute_pullback_results" => {
                let spec = spec_from_input(id, input)?;
                let prof = get_profile(rc, d, &spec.target_profile_id).map_err(se)?;
                let rt =
                    insar.ok_or_else(|| err_env(id, "INSAR_RUNTIME_UNAVAILABLE", "No runtime"))?;
                let jid = req_str(id, input, "slurm_job_id")?;
                let hv = json!({"engine":spec.engine,"project_id":spec.project_id,"run_id":spec.run_id,"client_submission_token":"","slurm_job_id":jid,"slurm_job_name":format!("eostage_{}",spec.run_id),"dependent_job_ids":[],"plan_digest_sha256":"","zone_w_run_dir":spec.zone_w_run_dir,"reused_existing_job":false});
                let handle: SubmittedJobHandle = serde_json::from_value(hv)
                    .map_err(|e| err_env(id, "INVALID_INPUT", &e.to_string()))?;
                let req = RemotePullbackIpcRequest {
                    spec,
                    handle,
                    project_root: PathBuf::from(req_str(id, input, "project_root")?),
                    recipe_id: None,
                };
                let r = pullback_with_profile(
                    d,
                    &prof,
                    req,
                    &rt.ifg_state,
                    &rt.project_state,
                    None,
                    &cancel,
                )
                .map_err(se)?;
                Ok(json!({"ok":true,"tool_id":id,"receipt":r}))
            }
            _ => Err(err_env(id, "UNKNOWN_TOOL", "Unknown tool")),
        }
    };
    run().unwrap_or_else(|e| e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_tools_require_confirm_and_freeze_core_hours() {
        assert_eq!(extension_tools().len(), 6);
        for ro in READ_ONLY {
            assert!(
                is_read_only(ro)
                    && !is_side_effect(ro)
                    && annotate_plan_step(ro, &json!({})).unwrap().is_none()
            );
        }
        for wr in SIDE_EFFECT {
            assert!(!is_read_only(wr) && is_side_effect(wr));
        }
        let mut inp: Value = serde_json::from_str(r#"{"profile_id":"hpc1","engine":"isce2","zone_r_slc_dir":"/data/slc","zone_r_dem_path":"/data/dem","zone_w_run_dir":"/scratch/r1","slurm_partition":"gpu","cpus_per_task":16,"mem_gb":64,"gpus":2,"walltime_hours":6,"max_pullback_mb":128}"#).unwrap();
        let ann = annotate_plan_step("remote_compute_submit_slurm", &inp)
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                ann["tier"].as_str(),
                ann["estimated_core_hours"].as_u64(),
                ann["estimated_gpu_hours"].as_u64(),
                ann["estimated_pullback_mb"].as_u64(),
                ann["zone_r_stays_remote"].as_bool(),
                ann["raw_slc_pullback_forbidden"].as_bool(),
                ann["plan_digest_sha256"].as_str().map(str::len)
            ),
            (
                Some("confirm"),
                Some(96),
                Some(12),
                Some(128),
                Some(true),
                Some(true),
                Some(64)
            )
        );
        inp["max_pullback_mb"] = json!(512);
        assert_eq!(
            annotate_plan_step("remote_compute_submit_slurm", &inp).unwrap_err()["code"],
            "PULLBACK_CAP_EXCEEDED"
        );
    }
}
