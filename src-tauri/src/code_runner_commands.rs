//! Unified Agent Code Runner Tauri IPC, cancellation registry, and dual-engine lineage.

use std::{
    collections::HashMap,
    fmt::Display,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Instant,
};

use insar_agent::{
    compute_target::MountBinding, data_uri::DataURI, geo_compute::*,
    local_files::WorkspacePathPolicy, script_artifact::*, session::StoreAccess,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::{
    agent::{agent_error, AgentHostState},
    code_runner_store::CodeRunnerStore,
    commands::validate_application_window,
    compute_local::{
        execute_geo_compute_request_with_stream, redact_paths_preserve_trace, StreamLogSink,
    },
    error::ShellError,
    gee_cloud_suite as gee,
    gee_cloud_suite::script_runner as gee_sr,
};

const MAX_LOG_BYTES: usize = 256 * 1024;
static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

fn err(code: &str, msg: impl Display) -> ShellError {
    let mut e = ShellError::with_code(code, "code_runner.error");
    e.context = Some(msg.to_string());
    e
}
fn me<E: Display>(c: &'static str) -> impl FnOnce(E) -> ShellError {
    move |e| err(c, e)
}

#[derive(Default)]
pub struct ActiveCodeRunRegistry(Mutex<HashMap<String, Arc<AtomicBool>>>);

impl ActiveCodeRunRegistry {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<AtomicBool>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn register(&self, id: &str) -> Arc<AtomicBool> {
        let t = Arc::new(AtomicBool::new(false));
        self.lock().insert(id.into(), Arc::clone(&t));
        t
    }
    pub fn cancel(&self, id: &str) -> bool {
        self.lock().get(id).is_some_and(|f| {
            f.store(true, Ordering::SeqCst);
            true
        })
    }
    pub fn remove(&self, id: &str) {
        self.lock().remove(id);
    }
    pub fn cancel_all(&self) {
        self.lock()
            .values()
            .for_each(|f| f.store(true, Ordering::SeqCst));
    }
}

struct RunGuard<'a>(&'a ActiveCodeRunRegistry, String);
impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        self.0.remove(&self.1);
    }
}

fn scrub(input: &str, pfx: &str, ci: bool, mask: &str) -> String {
    let (mut out, mut r, lp) = (
        String::with_capacity(input.len()),
        input,
        pfx.to_ascii_lowercase(),
    );
    while let Some(i) = if ci {
        r.to_ascii_lowercase().find(&lp)
    } else {
        r.find(pfx)
    } {
        out.push_str(&r[..i]);
        let a = &r[i + pfx.len()..];
        let n = a
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || b"._-~+/=".contains(b))
            .count();
        out.push_str(if n > 0 { mask } else { &r[i..i + pfx.len()] });
        r = &a[n..];
    }
    out + r
}

pub fn redact_code_runner_log(raw: &str, ws_root: Option<&Path>) -> String {
    let s = crate::external_gis_bridge::redact_sensitive_text(&redact_paths_preserve_trace(
        raw, ws_root,
    ))
    .replace("EOSTAGE_GEE_ACCESS_TOKEN", "[REDACTED_GEE_ENV]");
    let s = scrub(&s, "ya29.", false, "[REDACTED_OAUTH_TOKEN]");
    let s = scrub(&s, "Bearer ", true, "Bearer [REDACTED_TOKEN]");
    scrub(&s, "AIza", false, "[REDACTED_API_KEY]")
}

fn log_sink(app: AppHandle, run_id: String, sid: String, ws: PathBuf) -> StreamLogSink {
    let (tot, seq, tr): (Arc<AtomicUsize>, Arc<AtomicU64>, Arc<AtomicBool>) = Default::default();
    Arc::new(move |stream: &str, line: &str| {
        let txt = redact_code_runner_log(line, Some(&ws));
        let over = tot.fetch_add(txt.len(), Ordering::SeqCst) >= MAX_LOG_BYTES;
        if over && tr.swap(true, Ordering::SeqCst) {
            return;
        }
        let body = if over {
            "[log stream truncated at 256 KiB]"
        } else {
            &txt
        };
        let ev = json!({"run_id": run_id, "script_id": sid, "stream": stream, "text": body, "seq": seq.fetch_add(1, Ordering::SeqCst), "truncated": over});
        crate::emit_host_event(&app, "code_runner:log_chunk", ev);
    })
}

struct WsCtx {
    root: PathBuf,
    mounts: Vec<MountBinding>,
    ro: Vec<PathBuf>,
    aoi: Option<[f64; 4]>,
}

fn load_ws(app: &AppHandle, ws_id: &str) -> Result<WsCtx, ShellError> {
    let host = app
        .try_state::<AgentHostState>()
        .ok_or_else(|| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?;
    let (ws, mounts, sp) = host
        .application()
        .with_store(|s| {
            Ok::<_, String>((
                s.get_workspace(ws_id).map_err(|e| e.to_string())?,
                s.list_workspace_mounts(ws_id).map_err(|e| e.to_string())?,
                s.get_workspace_spatial_context(ws_id)
                    .map_err(|e| e.to_string())?,
            ))
        })
        .map_err(agent_error)?
        .map_err(me("CODE_RUNNER_STORE_LOOKUP"))?;
    let ws = ws.ok_or_else(|| err("CODE_RUNNER_WORKSPACE_NOT_FOUND", ws_id))?;
    let sr = Path::new(&ws.scratch_root);
    let root = ws
        .root_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| sr.parent().unwrap_or(sr).into());
    let (mut mounts_out, mut ro) = (Vec::new(), Vec::new());
    for m in mounts
        .into_iter()
        .filter(|m| m.access_mode.as_str() == "read_only_mount")
    {
        if let Ok(uri) = DataURI::parse(&m.uri) {
            if let DataURI::File { ref path } = uri {
                ro.push(path.clone());
            }
            mounts_out.push(MountBinding {
                alias: m.alias,
                uri,
                read_only: true,
            });
        }
    }
    let aoi = sp.and_then(|s| serde_json::from_str(s.aoi_bbox_json.as_deref()?).ok());
    Ok(WsCtx {
        root,
        mounts: mounts_out,
        ro,
        aoi,
    })
}

fn store(w: &WebviewWindow, app: &AppHandle, ws_id: &str) -> Result<CodeRunnerStore, ShellError> {
    validate_application_window(w)?;
    Ok(CodeRunnerStore::from_workspace_root(
        &load_ws(app, ws_id)?.root,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct InspectScriptRequest {
    pub workspace_id: String,
    pub compute_target: ScriptComputeTarget,
    pub script_rel_path: String,
    pub source_code: String,
    pub parameters: Vec<ScriptParameterBinding>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ExecuteScriptRequest {
    pub workspace_id: String,
    pub artifact: ExecutableScriptArtifact,
    pub source_code: String,
    pub parameter_overrides: Option<Vec<ScriptParameterBinding>>,
    pub change_summary: Option<String>,
    pub created_by: Option<String>,
    pub approval_id: Option<String>,
    pub timeout_sec: Option<u64>,
    pub aoi_bbox_wgs84: Option<[f64; 4]>,
    pub run_id: Option<String>,
}

#[tauri::command]
pub fn code_runner_list_scripts(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
) -> Result<Vec<ExecutableScriptArtifact>, ShellError> {
    store(&w, &app, &workspace_id)?
        .list_scripts()
        .map_err(me("CODE_RUNNER_LIST_FAILED"))
}

#[tauri::command]
pub fn code_runner_get_script(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    script_id: String,
    version: Option<u32>,
) -> Result<Value, ShellError> {
    let (a, s, c, r) = store(&w, &app, &workspace_id)?
        .get_script(&script_id, version)
        .map_err(me("CODE_RUNNER_GET_FAILED"))?;
    Ok(json!({"artifact": a, "snapshot": s, "source_code": c, "revisions": r}))
}

#[tauri::command]
pub fn code_runner_inspect_script(
    w: WebviewWindow,
    app: AppHandle,
    request: InspectScriptRequest,
) -> Result<Value, ShellError> {
    let _ = store(&w, &app, &request.workspace_id)?;
    let code = inject_script_parameters(&request.source_code, &request.parameters)
        .map_err(me("CODE_RUNNER_PARAM_ERROR"))?;
    let (kind, sha) = (
        request.compute_target.source_kind(),
        sha256_hex(code.as_bytes()),
    );
    match request.compute_target {
        ScriptComputeTarget::CloudGee => {
            let r = gee_sr::inspect_gee_python_script(
                &app.path()
                    .app_data_dir()
                    .map_err(me("CODE_RUNNER_APP_DATA"))?,
                &code,
            );
            Ok(
                json!({"source_kind": kind, "sha256": sha, "approved": r.ok && !r.blocked, "approval_id": r.approval_id, "blocked_reasons": r.blocked_reasons, "findings": r.findings}),
            )
        }
        ScriptComputeTarget::LocalPythonGeoCompute => {
            let inp = GeoComputeInput {
                workspace_id: request.workspace_id,
                script_rel_path: request.script_rel_path,
                script_content: Some(code),
                timeout_sec: 120,
                ..Default::default()
            };
            validate_geo_compute_input(&inp).map_err(me("CODE_RUNNER_PREFLIGHT_FAILED"))?;
            Ok(
                json!({"source_kind": kind, "sha256": sha, "approved": true, "network_policy": "deny", "findings": []}),
            )
        }
        ScriptComputeTarget::CloudOpeneo => Err(err(
            "CODE_RUNNER_UNSUPPORTED_TARGET",
            "cloud_openeo reserved",
        )),
    }
}

#[tauri::command]
pub fn code_runner_get_version_diff(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    script_id: String,
    from_version: u32,
    to_version: u32,
) -> Result<LineDiffResult, ShellError> {
    store(&w, &app, &workspace_id)?
        .get_version_diff(&script_id, from_version, to_version)
        .map_err(me("CODE_RUNNER_DIFF_FAILED"))
}

#[tauri::command]
pub fn code_runner_rollback(
    w: WebviewWindow,
    app: AppHandle,
    workspace_id: String,
    script_id: String,
    target_version: u32,
    reason: Option<String>,
) -> Result<Value, ShellError> {
    let (a, s) = store(&w, &app, &workspace_id)?
        .rollback(&script_id, target_version, reason.as_deref())
        .map_err(me("CODE_RUNNER_ROLLBACK_FAILED"))?;
    Ok(json!({"artifact": a, "snapshot": s}))
}

#[tauri::command]
pub fn code_runner_cancel(
    w: WebviewWindow,
    registry: State<'_, ActiveCodeRunRegistry>,
    run_id: String,
) -> Result<Value, ShellError> {
    validate_application_window(&w)?;
    Ok(json!({"run_id": run_id, "cancelled": registry.cancel(&run_id)}))
}

#[tauri::command]
pub async fn code_runner_execute(
    w: WebviewWindow,
    app: AppHandle,
    request: ExecuteScriptRequest,
) -> Result<Value, ShellError> {
    validate_application_window(&w)?;
    tauri::async_runtime::spawn_blocking(move || exec_sync(&app, request))
        .await
        .map_err(me("CODE_RUNNER_JOIN_ERROR"))?
}

fn exec_sync(app: &AppHandle, mut req: ExecuteScriptRequest) -> Result<Value, ShellError> {
    validate_script_artifact(&req.artifact).map_err(me("CODE_RUNNER_INVALID_ARTIFACT"))?;
    if req.artifact.compute_target == ScriptComputeTarget::CloudOpeneo {
        return Err(err(
            "CODE_RUNNER_UNSUPPORTED_TARGET",
            "cloud_openeo reserved",
        ));
    }
    let ctx = load_ws(app, &req.workspace_id)?;
    let dir = app
        .path()
        .app_data_dir()
        .map_err(me("CODE_RUNNER_APP_DATA"))?;
    let params = req
        .parameter_overrides
        .take()
        .unwrap_or_else(|| req.artifact.parameters.clone());
    req.artifact.parameters = params.clone();
    let code = inject_script_parameters(&req.source_code, &params)
        .map_err(me("CODE_RUNNER_PARAM_ERROR"))?;
    let phash = serde_json::to_vec(&params).ok().map(|b| sha256_hex(&b));
    let st = CodeRunnerStore::from_workspace_root(&ctx.root);
    let sha = sha256_hex(code.as_bytes());
    let (art, snap) = match st.get_script(&req.artifact.script_id, None) {
        Ok((ex, sn, _, _)) if ex.current_sha256 == sha => (ex, sn),
        _ => st
            .save_revision(
                req.artifact,
                &code,
                req.change_summary
                    .as_deref()
                    .unwrap_or("code_runner_execute"),
                req.created_by.as_deref().unwrap_or("user"),
                None,
            )
            .map_err(me("CODE_RUNNER_STORE_ERROR"))?,
    };
    let run_id = req.run_id.unwrap_or_else(|| {
        format!(
            "cr-{}-{}",
            std::process::id(),
            RUN_SEQ.fetch_add(1, Ordering::Relaxed)
        )
    });
    let kind = art.compute_target.source_kind();
    let reg = app
        .try_state::<ActiveCodeRunRegistry>()
        .ok_or_else(|| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?;
    let flag = reg.register(&run_id);
    let _g = RunGuard(&reg, run_id.clone());
    let t0 = Instant::now();
    let emit = |s: &str, ms: Option<u64>| {
        crate::emit_host_event(
            app,
            "code_runner:status",
            json!({"run_id": run_id, "script_id": art.script_id, "version": snap.version, "status": s, "duration_ms": ms, "source_kind": kind}),
        )
    };
    emit("running", None);
    let sink = log_sink(
        app.clone(),
        run_id.clone(),
        art.script_id.clone(),
        ctx.root.clone(),
    );
    let meta = CodeRunnerLineageMeta {
        script_id: art.script_id.clone(),
        script_version: snap.version,
        compute_target: art.compute_target,
        source_kind: kind.into(),
        approval_id: req.approval_id.clone(),
        parameter_overrides_sha256: phash,
    };
    let pol = WorkspacePathPolicy::from_workspace_root(ctx.root.clone(), ctx.ro);

    let res = match art.compute_target {
        ScriptComputeTarget::LocalPythonGeoCompute => {
            let inp = GeoComputeInput {
                workspace_id: req.workspace_id,
                script_rel_path: art.script_rel_path.clone(),
                script_content: Some(code),
                env_name: art.env_name.clone(),
                input_mounts: art.input_mounts.iter().map(|m| m.alias.clone()).collect(),
                timeout_sec: req.timeout_sec.unwrap_or(180).clamp(5, 1800),
                auto_inspect: true,
                ..Default::default()
            };
            let out = execute_geo_compute_request_with_stream(
                &dir,
                &pol,
                &ctx.mounts,
                &inp,
                None,
                &flag,
                req.aoi_bbox_wgs84.or(ctx.aoi),
                None,
                Some(sink),
                Some(meta),
            )
            .map_err(me("CODE_RUNNER_LOCAL_FAILED"))?;
            serde_json::to_value(out).map_err(me("CODE_RUNNER_SERIALIZE"))
        }
        ScriptComputeTarget::CloudGee => {
            let rep = gee_sr::validate_gee_python_script_static(&dir, &code);
            if !rep.ok || rep.blocked {
                return Err(err(
                    "CODE_RUNNER_GEE_AUDIT_BLOCKED",
                    format!("{:?}", rep.blocked_reasons),
                ));
            }
            let appr = req
                .approval_id
                .as_deref()
                .ok_or_else(|| err("CODE_RUNNER_APPROVAL_REQUIRED", "approval_id required"))?;
            let t = req.timeout_sec.unwrap_or(180).clamp(10, 600);
            let cli = gee::build_gee_http_client(&dir, t).map_err(me("CODE_RUNNER_GEE_HTTP"))?;
            let (proj, tok) = gee::resolve_gee_access_token(&dir, &cli, None)
                .map_err(me("CODE_RUNNER_GEE_AUTH"))?;
            let aoi = req
                .aoi_bbox_wgs84
                .or(ctx.aoi)
                .unwrap_or([-180.0, -60.0, 180.0, 75.0]);
            let px = gee::detect_effective_proxy_url(&dir);
            let val = gee_sr::execute_approved_gee_script_with_options(
                &dir,
                appr,
                &code,
                &proj,
                &tok,
                aoi,
                px.as_deref(),
                Some(Arc::clone(&flag)),
                Some(t),
                Some(sink),
            )
            .map_err(|e| {
                err(
                    "CODE_RUNNER_GEE_FAILED",
                    redact_code_runner_log(&e, Some(&ctx.root)),
                )
            })?;
            let _ = append_lineage_entry(
                &pol.lineage_log,
                LineageEntry {
                    schema_version: 1,
                    lineage_entry_id: format!("le-{run_id}"),
                    run_id: run_id.clone(),
                    workspace_id: req.workspace_id,
                    target_id: "cloud_gee".into(),
                    timestamp_utc: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    script: GeoComputeScriptInfo {
                        rel_path: art.script_rel_path.clone(),
                        sha256: snap.sha256.clone(),
                    },
                    duration_ms: t0.elapsed().as_millis() as u64,
                    code_runner_meta: Some(meta),
                    ..Default::default()
                },
            );
            Ok(val)
        }
        ScriptComputeTarget::CloudOpeneo => unreachable!(),
    };
    let st_s = match (flag.load(Ordering::SeqCst), res.is_ok()) {
        (true, _) => "cancelled",
        (_, true) => "succeeded",
        _ => "failed",
    };
    emit(st_s, Some(t0.elapsed().as_millis() as u64));
    let out = json!({"run_id": run_id, "script_id": art.script_id, "version": snap.version, "source_kind": kind, "output": res?});
    crate::emit_host_event(app, "code_runner:artifact_updated", out.clone());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[test]
    fn redacts_gee_tokens_blocks_unsafe_code_and_cancels_under_4s() {
        let s = redact_code_runner_log("EOSTAGE_GEE_ACCESS_TOKEN=ya29.a0AfH6SM_secret Bearer eyJhbGciOiJSUzI1NiJ9.a AIzaSyDummyKey99", None);
        assert!(
            !s.contains("ya29.")
                && !s.contains("eyJhbGciOiJSUzI1NiJ9")
                && !s.contains("AIzaSyDummyKey99")
                && !s.contains("EOSTAGE_GEE_ACCESS_TOKEN")
        );
        let tmp = std::env::temp_dir();
        for bad in [
            "import subprocess\nsubprocess.run(['id'])",
            "eval('1+1')",
            "getattr(__builtins__, 'open')",
        ] {
            let rep = gee_sr::validate_gee_python_script_static(&tmp, bad);
            assert!(rep.blocked || !rep.ok);
        }
        assert_eq!(
            (
                ScriptComputeTarget::LocalPythonGeoCompute.source_kind(),
                ScriptComputeTarget::CloudGee.source_kind()
            ),
            ("geo_compute", "gee_cloud")
        );
        let reg = ActiveCodeRunRegistry::default();
        let flag = reg.register("cr-cancel-1");
        let mut cmd = Command::new("python3");
        cmd.args(["-c", "import time; time.sleep(30)"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn().expect("spawn python3");
        let t0 = Instant::now();
        assert!(reg.cancel("cr-cancel-1") && flag.load(Ordering::SeqCst));
        crate::compute_local::terminate_child_with_grace(&mut child, Duration::from_secs(1));
        assert!(t0.elapsed() < Duration::from_secs(4));
        reg.remove("cr-cancel-1");
        assert!(!reg.cancel("cr-cancel-1"));
    }
}
