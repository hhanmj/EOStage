//! InSAR "知微" (Zhiwei) AI Agent extension tools for local pure-Rust L2
//! processing (`SOP-01` / `SOP-02`), deterministic physics QC diagnosis, and
//! desktop live synchronization events.
//!
//! Security & Contract Boundaries:
//! - 3 read-only tools (`insar_project_inspect_qc`,
//!   `insar_preflight_local_dinsar`, `insar_preflight_local_sbas`) perform zero
//!   filesystem writes.
//! - 4 side-effect tools (`insar_project_create_or_configure`,
//!   `insar_run_local_dinsar`, `insar_run_local_sbas_and_mintpy`,
//!   `insar_push_result_to_map`) are `Tier::Confirm` and MUST pass persisted
//!   `AgentApprovalRow` + argument digest verification before execution.
//! - Every tool output is recursively sanitized (no local absolute paths,
//!   Windows drive letters, UNC paths, or signed URL tokens) and hard-capped
//!   to `MAX_SANITIZED_OUTPUT_BYTES` (24 KiB).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use insar_agent_model::ToolDescription;
use insar_burst_l2::{
    preflight_burst_pair, preflight_local_sbas_stack as engine_preflight_sbas,
    run_local_sbas_stack as engine_run_sbas, run_single_burst_dinsar, BurstIfgRequest,
    LocalEpochBurstInput, LocalSbasStackRequest, LocalStackNetworkConfig, UnwrapConfig,
    UnwrapMethod,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::ifg_manifest::IfgManifestRuntimeState;
use crate::insar_mintpy::InsarMintpyRuntimeState;
use crate::insar_project::{
    create_project, inspect_project, resolve_canonical_project_root, update_project_recipe,
    InsarL2EngineKind, InsarProjectCreateRequest, InsarProjectInspectRequest,
    InsarProjectRuntimeState, InsarProjectUpdateRecipeRequest, InsarSopRecipeId,
    LocalBurstPairInputs, LocalSbasEpochInput, LocalSbasStackInputs,
};

pub const INSAR_PROJECT_UPDATED_EVENT: &str = "insar:project-updated";
pub const INSAR_MAP_OVERLAY_READY_EVENT: &str = "insar:map-overlay-ready";
pub const MAX_SANITIZED_OUTPUT_BYTES: usize = 24 * 1024;
pub const PLAN_DIGEST_FIELD: &str = "_eostage_insar_plan_digest";

pub const READ_ONLY_TOOLS: &[&str] = &[
    "insar_project_inspect_qc",
    "insar_preflight_local_dinsar",
    "insar_preflight_local_sbas",
];

pub const SIDE_EFFECT_TOOLS: &[&str] = &[
    "insar_project_create_or_configure",
    "insar_run_local_dinsar",
    "insar_run_local_sbas_and_mintpy",
    "insar_push_result_to_map",
];

pub const INSAR_ASSISTANT_SYSTEM_PROMPT: &str = "\
知微本地 InSAR L2 编排与物理质检工具套件（SOP-01 / SOP-02）：\n\
- 只读检视与预检：`insar_project_inspect_qc`（物理 QC 诊断与参数建议）、`insar_preflight_local_dinsar`（单对/多 Burst D-InSAR 离线预检）、`insar_preflight_local_sbas`（多历元 SBAS 组网与同极化 VV/HH 预检）。\n\
- 需持久化审批（Confirm）：`insar_project_create_or_configure`、`insar_run_local_dinsar`、`insar_run_local_sbas_and_mintpy`、`insar_push_result_to_map`。上述 4 个副作用工具必须通过 `propose_plan` 冻结参数摘要并经用户确认，严禁绕过审批或自动重试失败任务。\n\
- 物理与兼容性约束：HyP3 兼容 SBAS 栈仅支持同极化 VV/HH（拒绝交叉极化 VH/HV）；DEM 覆盖率低于 99% 须提示 `INSAR_DEM_LOW_COVERAGE`；ESD 未收敛或残差 > 0.01 px 须提示 `INSAR_ESD_CONVERGENCE_WARN`；对流层高程相关 |r| >= 0.45 且尚未开启对流层改正时推荐 `tropoMethod: \"height_correlation\"`。\n\
- 多子条带 `subswaths`（IW1/IW2/IW3）为 Phase 3A 预留字段，当前仅校验并在非空时如实返回暂未开放。";

pub type InsarEventEmitter = Arc<dyn Fn(&str, Value) + Send + Sync>;

#[derive(Clone)]
pub struct InsarAssistantRuntime {
    pub project_state: InsarProjectRuntimeState,
    pub ifg_state: IfgManifestRuntimeState,
    #[allow(dead_code)]
    pub mintpy_runtime: InsarMintpyRuntimeState,
    emitter: Arc<std::sync::Mutex<Option<InsarEventEmitter>>>,
}

impl Default for InsarAssistantRuntime {
    fn default() -> Self {
        Self::new(
            InsarProjectRuntimeState::new(),
            IfgManifestRuntimeState::new(),
            InsarMintpyRuntimeState::new(),
        )
    }
}

impl InsarAssistantRuntime {
    pub fn new(
        project_state: InsarProjectRuntimeState,
        ifg_state: IfgManifestRuntimeState,
        mintpy_runtime: InsarMintpyRuntimeState,
    ) -> Self {
        Self {
            project_state,
            ifg_state,
            mintpy_runtime,
            emitter: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn set_emitter(&self, emitter: InsarEventEmitter) {
        if let Ok(mut slot) = self.emitter.lock() {
            *slot = Some(emitter);
        }
    }

    #[cfg(test)]
    pub fn with_emitter(self, emitter: InsarEventEmitter) -> Self {
        self.set_emitter(emitter);
        self
    }

    pub fn emit(&self, event: &str, payload: Value) {
        let emitter_opt = self.emitter.lock().ok().and_then(|s| s.clone());
        if let Some(emit_fn) = emitter_opt {
            emit_fn(event, payload);
        }
    }

    pub fn emit_project_updated(&self, project_id: &str, reason: &str, run_id: Option<&str>) {
        let mut payload = json!({
            "project_id": project_id,
            "reason": reason,
            "timestamp_ms": now_epoch_ms(),
        });
        if let (Some(rid), Some(obj)) = (run_id, payload.as_object_mut()) {
            obj.insert("run_id".to_owned(), Value::String(rid.to_owned()));
        }
        self.emit(INSAR_PROJECT_UPDATED_EVENT, payload);
    }

    pub fn emit_map_overlay_ready(
        &self,
        project_id: &str,
        source_kind: &str,
        layer_kind: &str,
        run_id: Option<&str>,
    ) {
        let mut payload = json!({
            "project_id": project_id,
            "source_kind": source_kind,
            "layer_kind": layer_kind,
        });
        if let (Some(rid), Some(obj)) = (run_id, payload.as_object_mut()) {
            obj.insert("run_id".to_owned(), Value::String(rid.to_owned()));
        }
        self.emit(INSAR_MAP_OVERLAY_READY_EVENT, payload);
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectQcArgs {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    root_dir: Option<String>,
    #[serde(default)]
    metrics_override: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreflightDinsarArgs {
    master_tiff: String,
    master_xml: String,
    secondary_tiff: String,
    secondary_xml: String,
    #[serde(default)]
    dem_path: Option<String>,
    #[serde(default)]
    master_eof: Option<String>,
    #[serde(default)]
    secondary_eof: Option<String>,
    #[serde(default)]
    multilook_range: Option<usize>,
    #[serde(default)]
    multilook_azimuth: Option<usize>,
    #[serde(default)]
    subswaths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SbasEpochArg {
    #[serde(default)]
    date: Option<String>,
    tiff_path: String,
    xml_path: String,
    #[serde(default)]
    eof_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreflightSbasArgs {
    epochs: Vec<SbasEpochArg>,
    #[serde(default)]
    dem_path: Option<String>,
    #[serde(default)]
    max_temporal_baseline_days: Option<f64>,
    #[serde(default)]
    max_perp_baseline_m: Option<f64>,
    #[serde(default)]
    k_nearest: Option<usize>,
    #[serde(default)]
    unwrap_method: Option<String>,
    #[serde(default)]
    coherence_threshold: Option<f64>,
    #[serde(default)]
    multilook_range: Option<usize>,
    #[serde(default)]
    multilook_azimuth: Option<usize>,
    #[serde(default)]
    subswaths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectCreateOrConfigureArgs {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    root_dir: Option<String>,
    #[serde(default)]
    active_recipe_id: Option<InsarSopRecipeId>,
    #[serde(default)]
    active_l2_engine: Option<InsarL2EngineKind>,
    #[serde(default)]
    param_overrides: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    dem_path: Option<String>,
    #[serde(default)]
    epochs: Option<Vec<SbasEpochArg>>,
    #[serde(default)]
    subswaths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunLocalDinsarArgs {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    root_dir: Option<String>,
    master_tiff: String,
    master_xml: String,
    secondary_tiff: String,
    secondary_xml: String,
    #[serde(default)]
    dem_path: Option<String>,
    #[serde(default)]
    master_eof: Option<String>,
    #[serde(default)]
    secondary_eof: Option<String>,
    #[serde(default)]
    multilook_range: Option<usize>,
    #[serde(default)]
    multilook_azimuth: Option<usize>,
    #[serde(default)]
    unwrap_method: Option<String>,
    #[serde(default)]
    coherence_threshold: Option<f64>,
    #[serde(default)]
    subswaths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunLocalSbasAndMintpyArgs {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    root_dir: Option<String>,
    epochs: Vec<SbasEpochArg>,
    #[serde(default)]
    dem_path: Option<String>,
    #[serde(default)]
    max_temporal_baseline_days: Option<f64>,
    #[serde(default)]
    max_perp_baseline_m: Option<f64>,
    #[serde(default)]
    k_nearest: Option<usize>,
    #[serde(default)]
    unwrap_method: Option<String>,
    #[serde(default)]
    coherence_threshold: Option<f64>,
    #[serde(default)]
    multilook_range: Option<usize>,
    #[serde(default)]
    multilook_azimuth: Option<usize>,
    #[serde(default)]
    run_mintpy: Option<bool>,
    #[serde(default)]
    subswaths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PushResultToMapArgs {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    root_dir: Option<String>,
    source_kind: String,
    layer_kind: String,
    #[serde(default)]
    run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QcFinding {
    pub code: String,
    pub severity: String,
    pub summary: String,
    pub evidence: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QcParamSuggestion {
    pub key: String,
    pub suggested_value: Value,
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QcDiagnosis {
    pub findings: Vec<QcFinding>,
    pub param_suggestions: Vec<QcParamSuggestion>,
}

pub fn is_insar_tool(tool_id: &str) -> bool {
    READ_ONLY_TOOLS.contains(&tool_id) || SIDE_EFFECT_TOOLS.contains(&tool_id)
}

pub fn is_read_only(tool_id: &str) -> bool {
    READ_ONLY_TOOLS.contains(&tool_id)
}

pub fn is_side_effect(tool_id: &str) -> bool {
    SIDE_EFFECT_TOOLS.contains(&tool_id)
}

pub fn extension_tools() -> Vec<ToolDescription> {
    let schemas: &[(&str, &str, Value)] = &[
        (
            "insar_project_inspect_qc",
            "只读检查标准化 InSAR 工程的物理质检报告（DEM 覆盖率、ESD 收敛、解缠连通性、高程对流层相关性），输出结构化诊断与参数建议，不修改任何文件",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project_id": { "type": "string", "maxLength": 128 },
                    "root_dir": { "type": "string", "maxLength": 1024 },
                    "metrics_override": { "type": "object" }
                }
            }),
        ),
        (
            "insar_preflight_local_dinsar",
            "只读预检单对本地 Burst D-InSAR 输入（路径安全、极化、轨道、DEM 覆盖），不写入任何产物；预留可选 subswaths 字段（IW1/IW2/IW3）",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "master_tiff": { "type": "string" },
                    "master_xml": { "type": "string" },
                    "secondary_tiff": { "type": "string" },
                    "secondary_xml": { "type": "string" },
                    "dem_path": { "type": "string" },
                    "master_eof": { "type": "string" },
                    "secondary_eof": { "type": "string" },
                    "multilook_range": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "multilook_azimuth": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "subswaths": { "type": "array", "maxItems": 3, "items": { "type": "string", "enum": ["IW1", "IW2", "IW3"] } }
                },
                "required": ["master_tiff", "master_xml", "secondary_tiff", "secondary_xml"]
            }),
        ),
        (
            "insar_preflight_local_sbas",
            "只读预检多历元本地 SBAS 组网计划（时间/垂直基线、连通性、同极化 VV/HH 兼容性），不创建输出目录",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "epochs": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "date": { "type": "string" },
                                "tiff_path": { "type": "string" },
                                "xml_path": { "type": "string" },
                                "eof_path": { "type": "string" }
                            },
                            "required": ["tiff_path", "xml_path"]
                        }
                    },
                    "dem_path": { "type": "string" },
                    "max_temporal_baseline_days": { "type": "number", "minimum": 1 },
                    "max_perp_baseline_m": { "type": "number", "minimum": 1 },
                    "k_nearest": { "type": "integer", "minimum": 1, "maximum": 20 },
                    "unwrap_method": { "type": "string", "enum": ["mcf", "quality_guided"] },
                    "coherence_threshold": { "type": "number", "minimum": 0, "maximum": 1 },
                    "multilook_range": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "multilook_azimuth": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "subswaths": { "type": "array", "maxItems": 3, "items": { "type": "string", "enum": ["IW1", "IW2", "IW3"] } }
                },
                "required": ["epochs"]
            }),
        ),
        (
            "insar_project_create_or_configure",
            "创建或配置标准化 InSAR 工程（SOP 配方、引擎、参数覆盖、历元池与 DEM）；必须经桌面持久化审批后执行",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project_id": { "type": "string", "maxLength": 128 },
                    "name": { "type": "string", "maxLength": 128 },
                    "root_dir": { "type": "string", "maxLength": 1024 },
                    "active_recipe_id": { "type": "string", "enum": ["sop_01_local_dinsar", "sop_02_local_sbas", "sop_03_hyp3_mintpy_sbas", "sop_04_external_timeseries"] },
                    "active_l2_engine": { "type": "string", "enum": ["rust_local", "hyp3_cloud", "external_ingest"] },
                    "param_overrides": { "type": "object" },
                    "dem_path": { "type": "string" },
                    "epochs": { "type": "array", "maxItems": 64, "items": { "type": "object", "additionalProperties": false, "properties": { "date": { "type": "string" }, "tiff_path": { "type": "string" }, "xml_path": { "type": "string" }, "eof_path": { "type": "string" } }, "required": ["tiff_path", "xml_path"] } },
                    "subswaths": { "type": "array", "maxItems": 3, "items": { "type": "string", "enum": ["IW1", "IW2", "IW3"] } }
                }
            }),
        ),
        (
            "insar_run_local_dinsar",
            "执行本地纯 Rust SOP-01 Burst D-InSAR 干涉处理并将结果写入授权工程目录；必须经桌面持久化审批后执行",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project_id": { "type": "string", "maxLength": 128 },
                    "root_dir": { "type": "string", "maxLength": 1024 },
                    "master_tiff": { "type": "string" },
                    "master_xml": { "type": "string" },
                    "secondary_tiff": { "type": "string" },
                    "secondary_xml": { "type": "string" },
                    "dem_path": { "type": "string" },
                    "master_eof": { "type": "string" },
                    "secondary_eof": { "type": "string" },
                    "multilook_range": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "multilook_azimuth": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "unwrap_method": { "type": "string", "enum": ["mcf", "quality_guided"] },
                    "coherence_threshold": { "type": "number", "minimum": 0, "maximum": 1 },
                    "subswaths": { "type": "array", "maxItems": 3, "items": { "type": "string", "enum": ["IW1", "IW2", "IW3"] } }
                },
                "required": ["master_tiff", "master_xml", "secondary_tiff", "secondary_xml"]
            }),
        ),
        (
            "insar_run_local_sbas_and_mintpy",
            "执行本地纯 Rust SOP-02 多历元 SBAS 干涉栈生成（仅同极化 VV/HH）及可选 MintPy L3 联动；必须经桌面持久化审批后执行",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project_id": { "type": "string", "maxLength": 128 },
                    "root_dir": { "type": "string", "maxLength": 1024 },
                    "epochs": { "type": "array", "minItems": 2, "maxItems": 64, "items": { "type": "object", "additionalProperties": false, "properties": { "date": { "type": "string" }, "tiff_path": { "type": "string" }, "xml_path": { "type": "string" }, "eof_path": { "type": "string" } }, "required": ["tiff_path", "xml_path"] } },
                    "dem_path": { "type": "string" },
                    "max_temporal_baseline_days": { "type": "number", "minimum": 1 },
                    "max_perp_baseline_m": { "type": "number", "minimum": 1 },
                    "k_nearest": { "type": "integer", "minimum": 1, "maximum": 20 },
                    "unwrap_method": { "type": "string", "enum": ["mcf", "quality_guided"] },
                    "coherence_threshold": { "type": "number", "minimum": 0, "maximum": 1 },
                    "multilook_range": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "multilook_azimuth": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "run_mintpy": { "type": "boolean" },
                    "subswaths": { "type": "array", "maxItems": 3, "items": { "type": "string", "enum": ["IW1", "IW2", "IW3"] } }
                },
                "required": ["epochs"]
            }),
        ),
        (
            "insar_push_result_to_map",
            "将工程中已验证的本地 InSAR 成果图层推送至主地图叠加展示；必须经桌面持久化审批后执行",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project_id": { "type": "string", "maxLength": 128 },
                    "root_dir": { "type": "string", "maxLength": 1024 },
                    "source_kind": { "type": "string", "enum": ["local_burst_dinsar", "local_sbas_mintpy"] },
                    "layer_kind": { "type": "string", "enum": ["los_displacement", "wrapped_phase", "coherence", "velocity"] },
                    "run_id": { "type": "string", "maxLength": 128 }
                },
                "required": ["source_kind", "layer_kind"]
            }),
        ),
    ];

    schemas
        .iter()
        .map(|(name, desc, schema)| ToolDescription {
            name: (*name).to_owned(),
            description: (*desc).to_owned(),
            parameters: schema.clone(),
        })
        .collect()
}

fn strip_control_fields(input: &Value) -> Value {
    let mut clean = input.clone();
    if let Some(obj) = clean.as_object_mut() {
        obj.remove("_eostage_approval_plan_id");
        obj.remove("_eostage_session_id");
        obj.remove("_eostage_run_id");
        obj.remove(PLAN_DIGEST_FIELD);
        obj.remove("event_id");
    }
    clean
}

fn canonicalize_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), canonicalize_value(v));
            }
            let mut out = Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_value).collect()),
        other => other.clone(),
    }
}

pub fn compute_plan_digest(tool_id: &str, input: &Value) -> String {
    let canonical = canonicalize_value(&strip_control_fields(input));
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-insar-plan-v1:");
    hasher.update(tool_id.as_bytes());
    hasher.update(b":");
    hasher.update(canonical.to_string().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn err_response(tool_id: &str, code: &str, message: impl std::fmt::Display) -> Value {
    sanitize(
        &json!({
            "ok": false,
            "tool_id": tool_id,
            "code": code,
            "error": message.to_string(),
        }),
        MAX_SANITIZED_OUTPUT_BYTES,
    )
}

fn parse_args<T: serde::de::DeserializeOwned>(tool_id: &str, input: &Value) -> Result<T, Value> {
    if !input.is_object() {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "arguments must be a JSON object",
        ));
    }
    let clean = strip_control_fields(input);
    serde_json::from_value(clean)
        .map_err(|e| err_response(tool_id, "TOOL_ARGS_INVALID", format!("{tool_id}: {e}")))
}

#[cfg(target_os = "macos")]
fn is_macos_system_root_symlink(path: &Path) -> bool {
    let expected = match path.to_str() {
        Some("/var") => "private/var",
        Some("/tmp") => "private/tmp",
        Some("/etc") => "private/etc",
        _ => return false,
    };
    fs::read_link(path)
        .map(|target| {
            let s = target.to_string_lossy();
            s == expected || s == format!("/{expected}")
        })
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_macos_system_root_symlink(_path: &Path) -> bool {
    false
}

fn validate_safe_path(
    tool_id: &str,
    label: &str,
    raw: &str,
    must_exist: bool,
    allow_dir: bool,
) -> Result<PathBuf, Value> {
    if raw.chars().any(char::is_control) {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            format!("{label} must not contain control characters"),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            format!("{label} must not be empty"),
        ));
    }
    if trimmed.starts_with("\\\\") {
        return Err(err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            format!("{label} must not be a UNC path"),
        ));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            format!("{label} must be an absolute path"),
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            format!("{label} must not contain parent traversal segments (`..`)"),
        ));
    }
    let mut accum = PathBuf::new();
    let total = path.components().count();
    for (idx, comp) in path.components().enumerate() {
        accum.push(comp.as_os_str());
        if idx + 1 >= total {
            break;
        }
        if let Ok(md) = fs::symlink_metadata(&accum) {
            if md.file_type().is_symlink() && !is_macos_system_root_symlink(&accum) {
                return Err(err_response(
                    tool_id,
                    "INSAR_PROJECT_OUTSIDE_ROOT",
                    format!("{label} must not traverse a symlinked directory"),
                ));
            }
        }
    }
    if let Ok(md) = fs::symlink_metadata(&path) {
        if md.file_type().is_symlink() {
            return Err(err_response(
                tool_id,
                "INSAR_PROJECT_OUTSIDE_ROOT",
                format!("{label} must not be a symlink"),
            ));
        }
        if !allow_dir && !md.is_file() {
            return Err(err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("{label} must be a regular file"),
            ));
        }
    } else if must_exist {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            format!("{label} does not exist"),
        ));
    }
    Ok(path)
}

fn validate_subswaths(tool_id: &str, subswaths: Option<&[String]>) -> Result<(), Value> {
    let Some(list) = subswaths else {
        return Ok(());
    };
    if list.len() > 3 {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "subswaths supports at most 3 entries (IW1/IW2/IW3)",
        ));
    }
    for item in list {
        if !matches!(item.as_str(), "IW1" | "IW2" | "IW3") {
            return Err(err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("unsupported subswath `{item}`; expected IW1, IW2, or IW3"),
            ));
        }
    }
    if !list.is_empty() {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "multi-subswath (IW1/IW2/IW3) merging is reserved for Phase 3A and is not yet enabled; omit subswaths to run single-subswath processing",
        ));
    }
    Ok(())
}

pub fn validate_input(tool_id: &str, input: &Value) -> Option<Value> {
    if !is_insar_tool(tool_id) {
        return None;
    }
    let res = match tool_id {
        "insar_project_inspect_qc" => parse_args::<InspectQcArgs>(tool_id, input).and_then(|a| {
            if let Some(ref rd) = a.root_dir {
                validate_safe_path(tool_id, "root_dir", rd, false, true)?;
            }
            Ok(())
        }),
        "insar_preflight_local_dinsar" => parse_args::<PreflightDinsarArgs>(tool_id, input)
            .and_then(|a| {
                validate_subswaths(tool_id, a.subswaths.as_deref())?;
                validate_safe_path(tool_id, "master_tiff", &a.master_tiff, false, false)?;
                validate_safe_path(tool_id, "master_xml", &a.master_xml, false, false)?;
                validate_safe_path(tool_id, "secondary_tiff", &a.secondary_tiff, false, false)?;
                validate_safe_path(tool_id, "secondary_xml", &a.secondary_xml, false, false)?;
                if let Some(ref p) = a.dem_path {
                    validate_safe_path(tool_id, "dem_path", p, false, false)?;
                }
                if let Some(ref p) = a.master_eof {
                    validate_safe_path(tool_id, "master_eof", p, false, false)?;
                }
                if let Some(ref p) = a.secondary_eof {
                    validate_safe_path(tool_id, "secondary_eof", p, false, false)?;
                }
                Ok(())
            }),
        "insar_preflight_local_sbas" => {
            parse_args::<PreflightSbasArgs>(tool_id, input).and_then(|a| {
                validate_subswaths(tool_id, a.subswaths.as_deref())?;
                if a.epochs.len() < 2 {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "SBAS preflight requires at least 2 epochs",
                    ));
                }
                for (i, ep) in a.epochs.iter().enumerate() {
                    validate_safe_path(
                        tool_id,
                        &format!("epochs[{i}].tiff_path"),
                        &ep.tiff_path,
                        false,
                        false,
                    )?;
                    validate_safe_path(
                        tool_id,
                        &format!("epochs[{i}].xml_path"),
                        &ep.xml_path,
                        false,
                        false,
                    )?;
                    if let Some(ref eof) = ep.eof_path {
                        validate_safe_path(
                            tool_id,
                            &format!("epochs[{i}].eof_path"),
                            eof,
                            false,
                            false,
                        )?;
                    }
                }
                if let Some(ref p) = a.dem_path {
                    validate_safe_path(tool_id, "dem_path", p, false, false)?;
                }
                Ok(())
            })
        }
        "insar_project_create_or_configure" => {
            parse_args::<ProjectCreateOrConfigureArgs>(tool_id, input).and_then(|a| {
                validate_subswaths(tool_id, a.subswaths.as_deref())?;
                if let Some(ref rd) = a.root_dir {
                    validate_safe_path(tool_id, "root_dir", rd, false, true)?;
                }
                if let Some(ref p) = a.dem_path {
                    validate_safe_path(tool_id, "dem_path", p, false, false)?;
                }
                if let Some(ref epochs) = a.epochs {
                    for (i, ep) in epochs.iter().enumerate() {
                        validate_safe_path(
                            tool_id,
                            &format!("epochs[{i}].tiff_path"),
                            &ep.tiff_path,
                            false,
                            false,
                        )?;
                        validate_safe_path(
                            tool_id,
                            &format!("epochs[{i}].xml_path"),
                            &ep.xml_path,
                            false,
                            false,
                        )?;
                        if let Some(ref eof) = ep.eof_path {
                            validate_safe_path(
                                tool_id,
                                &format!("epochs[{i}].eof_path"),
                                eof,
                                false,
                                false,
                            )?;
                        }
                    }
                }
                if a.project_id.is_none() && (a.name.is_none() || a.root_dir.is_none()) {
                    return Err(err_response(
                    tool_id,
                    "TOOL_ARGS_INVALID",
                    "either project_id (configure) or both name and root_dir (create) are required",
                ));
                }
                Ok(())
            })
        }
        "insar_run_local_dinsar" => {
            parse_args::<RunLocalDinsarArgs>(tool_id, input).and_then(|a| {
                validate_subswaths(tool_id, a.subswaths.as_deref())?;
                if let Some(ref rd) = a.root_dir {
                    validate_safe_path(tool_id, "root_dir", rd, false, true)?;
                }
                validate_safe_path(tool_id, "master_tiff", &a.master_tiff, false, false)?;
                validate_safe_path(tool_id, "master_xml", &a.master_xml, false, false)?;
                validate_safe_path(tool_id, "secondary_tiff", &a.secondary_tiff, false, false)?;
                validate_safe_path(tool_id, "secondary_xml", &a.secondary_xml, false, false)?;
                if let Some(ref p) = a.dem_path {
                    validate_safe_path(tool_id, "dem_path", p, false, false)?;
                }
                if let Some(ref p) = a.master_eof {
                    validate_safe_path(tool_id, "master_eof", p, false, false)?;
                }
                if let Some(ref p) = a.secondary_eof {
                    validate_safe_path(tool_id, "secondary_eof", p, false, false)?;
                }
                Ok(())
            })
        }
        "insar_run_local_sbas_and_mintpy" => {
            parse_args::<RunLocalSbasAndMintpyArgs>(tool_id, input).and_then(|a| {
                validate_subswaths(tool_id, a.subswaths.as_deref())?;
                if let Some(ref rd) = a.root_dir {
                    validate_safe_path(tool_id, "root_dir", rd, false, true)?;
                }
                if a.epochs.len() < 2 {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "SBAS execution requires at least 2 epochs",
                    ));
                }
                for (i, ep) in a.epochs.iter().enumerate() {
                    validate_safe_path(
                        tool_id,
                        &format!("epochs[{i}].tiff_path"),
                        &ep.tiff_path,
                        false,
                        false,
                    )?;
                    validate_safe_path(
                        tool_id,
                        &format!("epochs[{i}].xml_path"),
                        &ep.xml_path,
                        false,
                        false,
                    )?;
                    if let Some(ref eof) = ep.eof_path {
                        validate_safe_path(
                            tool_id,
                            &format!("epochs[{i}].eof_path"),
                            eof,
                            false,
                            false,
                        )?;
                    }
                }
                if let Some(ref p) = a.dem_path {
                    validate_safe_path(tool_id, "dem_path", p, false, false)?;
                }
                Ok(())
            })
        }
        "insar_push_result_to_map" => {
            parse_args::<PushResultToMapArgs>(tool_id, input).and_then(|a| {
                if let Some(ref rd) = a.root_dir {
                    validate_safe_path(tool_id, "root_dir", rd, false, true)?;
                }
                if !matches!(
                    a.source_kind.as_str(),
                    "local_burst_dinsar" | "local_sbas_mintpy"
                ) {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "invalid source_kind",
                    ));
                }
                if !matches!(
                    a.layer_kind.as_str(),
                    "los_displacement" | "wrapped_phase" | "coherence" | "velocity"
                ) {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "invalid layer_kind",
                    ));
                }
                Ok(())
            })
        }
        _ => return None,
    };
    res.err()
}

pub fn validate_execution_input(tool_id: &str, input: &Value) -> Option<Value> {
    if let Some(err) = validate_input(tool_id, input) {
        return Some(err);
    }
    if is_side_effect(tool_id) {
        if let Some(frozen) = input.get(PLAN_DIGEST_FIELD).and_then(Value::as_str) {
            let actual = compute_plan_digest(tool_id, input);
            if frozen != actual {
                return Some(err_response(
                    tool_id,
                    "AGENT_APPROVAL_REQUIRED",
                    "INSAR_LOCAL_L2_APPROVAL_REQUIRED: plan arguments differ from approved digest",
                ));
            }
        }
    }
    None
}

pub fn annotate_plan_step(
    tool_id: &str,
    input: &Value,
) -> Result<Option<Map<String, Value>>, Value> {
    if !is_side_effect(tool_id) {
        return Ok(None);
    }
    if let Some(err) = validate_input(tool_id, input) {
        return Err(err);
    }
    let digest = compute_plan_digest(tool_id, input);
    let mut ann = Map::new();
    ann.insert(PLAN_DIGEST_FIELD.to_owned(), Value::String(digest));
    Ok(Some(ann))
}

/// Deterministic physical QC diagnosis rules shared by `insar_project_inspect_qc`
/// and regression tests.
pub fn diagnose_insar_qc_metrics(metrics: &Value) -> QcDiagnosis {
    let mut findings = Vec::new();
    let mut param_suggestions = Vec::new();

    if let Some(cov) = metrics.get("dem_coverage_ratio").and_then(Value::as_f64) {
        if cov.is_finite() && cov < 0.99 {
            let mut ev = Map::new();
            ev.insert("dem_coverage_ratio".to_owned(), json!(cov));
            findings.push(QcFinding {
                code: "INSAR_DEM_LOW_COVERAGE".to_owned(),
                severity: "WARN".to_owned(),
                summary: format!(
                    "DEM coverage is {:.1}%, below the 99.0% threshold required for clean topographic phase removal.",
                    cov * 100.0
                ),
                evidence: ev,
            });
        }
    }

    let esd_obj = metrics.get("esd_qc").unwrap_or(metrics);
    let esd_residual = esd_obj
        .get("residual_px")
        .or_else(|| esd_obj.get("esd_residual"))
        .and_then(Value::as_f64);
    let esd_converged = esd_obj.get("converged").and_then(Value::as_bool);
    if esd_converged == Some(false) || esd_residual.is_some_and(|r| r.is_finite() && r > 0.01) {
        let mut ev = Map::new();
        if let Some(r) = esd_residual {
            ev.insert("residual_px".to_owned(), json!(r));
        }
        if let Some(c) = esd_converged {
            ev.insert("converged".to_owned(), json!(c));
        }
        findings.push(QcFinding {
            code: "INSAR_ESD_CONVERGENCE_WARN".to_owned(),
            severity: "WARN".to_owned(),
            summary: "ESD azimuth refinement did not fully converge or exceeded 0.01 px residual."
                .to_owned(),
            evidence: ev,
        });
    }

    let unwrap_obj = metrics.get("unwrap_qc").unwrap_or(metrics);
    let num_components = unwrap_obj
        .get("num_components")
        .or_else(|| unwrap_obj.get("connected_components"))
        .and_then(Value::as_u64);
    let warnings_fallback = metrics
        .get("warnings")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|w| {
                w.as_str()
                    .is_some_and(|s| s.contains("MCF_FALLBACK_TO_QGFF"))
            })
        });
    if num_components.is_some_and(|n| n > 1) || warnings_fallback {
        let mut ev = Map::new();
        if let Some(n) = num_components {
            ev.insert("num_components".to_owned(), json!(n));
        }
        if warnings_fallback {
            ev.insert("mcf_fallback_to_qgff".to_owned(), json!(true));
        }
        findings.push(QcFinding {
            code: "INSAR_UNWRAP_DISCONNECTED".to_owned(),
            severity: "WARN".to_owned(),
            summary:
                "Phase unwrapping produced multiple disconnected components or fell back to QGFF."
                    .to_owned(),
            evidence: ev,
        });
        param_suggestions.push(QcParamSuggestion {
            key: "coherenceThreshold".to_owned(),
            suggested_value: json!(0.3),
            rationale: "Raise coherence threshold slightly to mask noisy water/decorrelated pixels before unwrapping.".to_owned(),
        });
        param_suggestions.push(QcParamSuggestion {
            key: "unwrapErrorMethod".to_owned(),
            suggested_value: json!("bridging_phase_closure"),
            rationale: "Enable bridging + phase closure to resolve 2pi jumps across disconnected components.".to_owned(),
        });
    }

    let tropo_corr = metrics
        .get("tropo_elev_corr")
        .or_else(|| metrics.get("tropo_elev_corr_before"))
        .and_then(Value::as_f64);
    let tropo_method = metrics
        .get("tropo_method")
        .or_else(|| metrics.get("tropoMethod"))
        .and_then(Value::as_str)
        .unwrap_or("no")
        .trim()
        .to_ascii_lowercase();
    if tropo_method == "no" && tropo_corr.is_some_and(|r| r.is_finite() && r.abs() >= 0.45) {
        let r = tropo_corr.unwrap_or(0.0);
        let mut ev = Map::new();
        ev.insert("tropo_elev_corr".to_owned(), json!(r));
        if let Some(after) = metrics.get("tropo_elev_corr_after").and_then(Value::as_f64) {
            ev.insert("tropo_elev_corr_after".to_owned(), json!(after));
        }
        findings.push(QcFinding {
            code: "INSAR_TROPO_ELEVATION_CORR_HIGH".to_owned(),
            severity: "RISK".to_owned(),
            summary: format!(
                "Strong elevation-correlated tropospheric delay (r = {r:.3}) detected while tropoMethod=no."
            ),
            evidence: ev,
        });
        param_suggestions.push(QcParamSuggestion {
            key: "tropoMethod".to_owned(),
            suggested_value: json!("height_correlation"),
            rationale: format!(
                "Apply linear height_correlation removal to reduce stratified delay correlation (|r|={:.3} >= 0.45).",
                r.abs()
            ),
        });
    }

    QcDiagnosis {
        findings,
        param_suggestions,
    }
}

pub fn execute(
    tool_id: &str,
    input: &Value,
    data_dir: &Path,
    runtime: &InsarAssistantRuntime,
) -> Value {
    let raw = match tool_id {
        "insar_project_inspect_qc" => exec_inspect_qc(input, data_dir, runtime),
        "insar_preflight_local_dinsar" => exec_preflight_dinsar(input),
        "insar_preflight_local_sbas" => exec_preflight_sbas(input),
        "insar_project_create_or_configure" => exec_create_or_configure(input, data_dir, runtime),
        "insar_run_local_dinsar" => exec_run_local_dinsar(input, data_dir, runtime),
        "insar_run_local_sbas_and_mintpy" => {
            exec_run_local_sbas_and_mintpy(input, data_dir, runtime)
        }
        "insar_push_result_to_map" => exec_push_result_to_map(input, data_dir, runtime),
        _ => err_response(tool_id, "TOOL_ARGS_INVALID", "unknown InSAR tool"),
    };
    sanitize(&raw, MAX_SANITIZED_OUTPUT_BYTES)
}

fn exec_inspect_qc(input: &Value, data_dir: &Path, runtime: &InsarAssistantRuntime) -> Value {
    let tool_id = "insar_project_inspect_qc";
    let args: InspectQcArgs = match parse_args(tool_id, input) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let mut merged_metrics = Map::new();
    let mut project_summary = Value::Null;
    if args.project_id.is_some() || args.root_dir.is_some() {
        match inspect_project(
            &runtime.project_state,
            &runtime.ifg_state,
            data_dir,
            &InsarProjectInspectRequest {
                project_id: args.project_id.clone(),
                root_dir: args.root_dir.clone(),
            },
        ) {
            Ok(insp) => {
                for qc in &insp.qc_reports {
                    for (k, v) in &qc.metrics {
                        merged_metrics.insert(k.clone(), v.clone());
                    }
                    if !qc.warnings.is_empty() {
                        let arr = merged_metrics
                            .entry("warnings".to_owned())
                            .or_insert_with(|| Value::Array(Vec::new()));
                        if let Some(vec) = arr.as_array_mut() {
                            for w in &qc.warnings {
                                vec.push(Value::String(w.clone()));
                            }
                        }
                    }
                }
                if let Some(tm) = insp.effective_params.get("tropo_method") {
                    merged_metrics
                        .entry("tropo_method".to_owned())
                        .or_insert_with(|| tm.clone());
                }
                project_summary = json!({
                    "project_id": insp.manifest.project_id,
                    "name": insp.manifest.name,
                    "active_recipe_id": insp.manifest.active_recipe_id,
                    "active_l2_engine": insp.manifest.active_l2_engine,
                    "node_count": insp.qc_reports.len(),
                });
            }
            Err(err) => {
                return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key));
            }
        }
    }
    if let Some(Value::Object(override_map)) = args.metrics_override {
        for (k, v) in override_map {
            merged_metrics.insert(k, v);
        }
    }
    let diagnosis = diagnose_insar_qc_metrics(&Value::Object(merged_metrics));
    json!({
        "ok": true,
        "tool_id": tool_id,
        "project": project_summary,
        "findings": diagnosis.findings,
        "param_suggestions": diagnosis.param_suggestions,
    })
}

fn exec_preflight_dinsar(input: &Value) -> Value {
    let tool_id = "insar_preflight_local_dinsar";
    let args: PreflightDinsarArgs = match parse_args(tool_id, input) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let mut req = BurstIfgRequest::new(
        PathBuf::from(args.master_tiff.trim()),
        PathBuf::from(args.master_xml.trim()),
        PathBuf::from(args.secondary_tiff.trim()),
        PathBuf::from(args.secondary_xml.trim()),
        PathBuf::from("preflight_only"),
    );
    req.master_eof = args.master_eof.as_deref().map(|s| PathBuf::from(s.trim()));
    req.secondary_eof = args
        .secondary_eof
        .as_deref()
        .map(|s| PathBuf::from(s.trim()));
    req.dem_path = args.dem_path.as_deref().map(|s| PathBuf::from(s.trim()));
    req.multilook_range = args.multilook_range.unwrap_or(10);
    req.multilook_azimuth = args.multilook_azimuth.unwrap_or(2);
    match preflight_burst_pair(&req) {
        Ok(plan) => json!({
            "ok": true,
            "tool_id": tool_id,
            "plan": plan,
        }),
        Err(e) => err_response(tool_id, "INSAR_L2_PREFLIGHT_FAILED", e),
    }
}

fn exec_preflight_sbas(input: &Value) -> Value {
    let tool_id = "insar_preflight_local_sbas";
    let args: PreflightSbasArgs = match parse_args(tool_id, input) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let unwrap_method = match args.unwrap_method.as_deref() {
        Some(raw) => match UnwrapMethod::parse(raw) {
            Ok(m) => m,
            Err(e) => return err_response(tool_id, "TOOL_ARGS_INVALID", e),
        },
        None => UnwrapMethod::Mcf,
    };
    let req = LocalSbasStackRequest {
        epochs: args
            .epochs
            .into_iter()
            .map(|e| LocalEpochBurstInput {
                date: e.date,
                tiff_path: PathBuf::from(e.tiff_path.trim()),
                xml_path: PathBuf::from(e.xml_path.trim()),
                eof_path: e.eof_path.as_deref().map(|s| PathBuf::from(s.trim())),
                burst_selector: None,
            })
            .collect(),
        dem_path: args.dem_path.as_deref().map(|s| PathBuf::from(s.trim())),
        output_dir: PathBuf::from("preflight_only"),
        network: LocalStackNetworkConfig {
            max_temporal_baseline_days: args.max_temporal_baseline_days.unwrap_or(60.0),
            max_perp_baseline_m: args.max_perp_baseline_m.unwrap_or(200.0),
            k_nearest: args.k_nearest.unwrap_or(3),
            multilook_range: args.multilook_range.unwrap_or(10),
            multilook_azimuth: args.multilook_azimuth.unwrap_or(2),
            unwrap: UnwrapConfig {
                method: unwrap_method,
                coherence_threshold: args.coherence_threshold.unwrap_or(0.25),
                ..UnwrapConfig::default()
            },
            ..LocalStackNetworkConfig::default()
        },
    };
    match engine_preflight_sbas(&req) {
        Ok(plan) => json!({
            "ok": true,
            "tool_id": tool_id,
            "plan": plan,
        }),
        Err(e) => err_response(tool_id, "INSAR_L2_PREFLIGHT_FAILED", e),
    }
}

fn exec_create_or_configure(
    input: &Value,
    data_dir: &Path,
    runtime: &InsarAssistantRuntime,
) -> Value {
    let tool_id = "insar_project_create_or_configure";
    let args: ProjectCreateOrConfigureArgs = match parse_args(tool_id, input) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if args.project_id.is_none() {
        let name = args.name.unwrap_or_default();
        let root_dir = args.root_dir.unwrap_or_default();
        match create_project(
            &runtime.project_state,
            data_dir,
            &InsarProjectCreateRequest {
                name,
                root_dir,
                active_recipe_id: args.active_recipe_id,
                active_l2_engine: args.active_l2_engine,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        ) {
            Ok(created) => {
                runtime.emit_project_updated(&created.project_id, "created", None);
                json!({
                    "ok": true,
                    "tool_id": tool_id,
                    "action": "created",
                    "project_id": created.project_id,
                })
            }
            Err(err) => err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key)),
        }
    } else {
        let local_sbas_inputs = args.epochs.map(|eps| {
            Some(LocalSbasStackInputs {
                epochs: eps
                    .into_iter()
                    .map(|e| LocalSbasEpochInput {
                        date: e.date,
                        tiff_path: e.tiff_path,
                        xml_path: e.xml_path,
                        eof_path: e.eof_path,
                    })
                    .collect(),
                dem_path: args.dem_path.clone(),
            })
        });
        let local_burst_inputs: Option<Option<LocalBurstPairInputs>> = None;
        match update_project_recipe(
            &runtime.project_state,
            &runtime.ifg_state,
            data_dir,
            &InsarProjectUpdateRecipeRequest {
                project_id: args.project_id,
                root_dir: args.root_dir,
                active_recipe_id: args.active_recipe_id,
                active_l2_engine: args.active_l2_engine,
                param_overrides: args.param_overrides,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs,
                local_sbas_inputs,
                aoi_summary: None,
            },
        ) {
            Ok(updated) => {
                let pid = updated.manifest.project_id.clone();
                runtime.emit_project_updated(&pid, "configured", None);
                json!({
                    "ok": true,
                    "tool_id": tool_id,
                    "action": "configured",
                    "project_id": pid,
                })
            }
            Err(err) => err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key)),
        }
    }
}

fn exec_run_local_dinsar(input: &Value, data_dir: &Path, runtime: &InsarAssistantRuntime) -> Value {
    let tool_id = "insar_run_local_dinsar";
    let args: RunLocalDinsarArgs = match parse_args(tool_id, input) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let (project_id, canon_root) = match resolve_canonical_project_root(
        &runtime.project_state,
        data_dir,
        args.project_id.as_deref(),
        args.root_dir.as_deref(),
    ) {
        Ok(pair) => pair,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    let unwrap_method = match args.unwrap_method.as_deref() {
        Some(raw) => match UnwrapMethod::parse(raw) {
            Ok(m) => m,
            Err(e) => return err_response(tool_id, "TOOL_ARGS_INVALID", e),
        },
        None => UnwrapMethod::Mcf,
    };
    let out_dir = canon_root.join("03_Ifg_Stacks").join("agent_burst_pair");
    let mut req = BurstIfgRequest::new(
        PathBuf::from(args.master_tiff.trim()),
        PathBuf::from(args.master_xml.trim()),
        PathBuf::from(args.secondary_tiff.trim()),
        PathBuf::from(args.secondary_xml.trim()),
        out_dir,
    );
    req.master_eof = args.master_eof.as_deref().map(|s| PathBuf::from(s.trim()));
    req.secondary_eof = args
        .secondary_eof
        .as_deref()
        .map(|s| PathBuf::from(s.trim()));
    req.dem_path = args.dem_path.as_deref().map(|s| PathBuf::from(s.trim()));
    req.multilook_range = args.multilook_range.unwrap_or(10);
    req.multilook_azimuth = args.multilook_azimuth.unwrap_or(2);
    req.unwrap = UnwrapConfig {
        method: unwrap_method,
        coherence_threshold: args.coherence_threshold.unwrap_or(0.25),
        ..UnwrapConfig::default()
    };
    match run_single_burst_dinsar(&req, None) {
        Ok(res) => {
            runtime.emit_project_updated(&project_id, "local_dinsar_done", None);
            runtime.emit_map_overlay_ready(
                &project_id,
                "local_burst_dinsar",
                "los_displacement",
                None,
            );
            json!({
                "ok": true,
                "tool_id": tool_id,
                "project_id": project_id,
                "qc_report": res.qc_report,
            })
        }
        Err(e) => err_response(tool_id, "INSAR_L2_RUN_FAILED", e),
    }
}

fn exec_run_local_sbas_and_mintpy(
    input: &Value,
    data_dir: &Path,
    runtime: &InsarAssistantRuntime,
) -> Value {
    let tool_id = "insar_run_local_sbas_and_mintpy";
    let args: RunLocalSbasAndMintpyArgs = match parse_args(tool_id, input) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let (project_id, canon_root) = match resolve_canonical_project_root(
        &runtime.project_state,
        data_dir,
        args.project_id.as_deref(),
        args.root_dir.as_deref(),
    ) {
        Ok(pair) => pair,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    let unwrap_method = match args.unwrap_method.as_deref() {
        Some(raw) => match UnwrapMethod::parse(raw) {
            Ok(m) => m,
            Err(e) => return err_response(tool_id, "TOOL_ARGS_INVALID", e),
        },
        None => UnwrapMethod::Mcf,
    };
    let out_dir = canon_root.join("03_Ifg_Stacks").join("local_sbas_stack");
    let req = LocalSbasStackRequest {
        epochs: args
            .epochs
            .into_iter()
            .map(|e| LocalEpochBurstInput {
                date: e.date,
                tiff_path: PathBuf::from(e.tiff_path.trim()),
                xml_path: PathBuf::from(e.xml_path.trim()),
                eof_path: e.eof_path.as_deref().map(|s| PathBuf::from(s.trim())),
                burst_selector: None,
            })
            .collect(),
        dem_path: args.dem_path.as_deref().map(|s| PathBuf::from(s.trim())),
        output_dir: out_dir,
        network: LocalStackNetworkConfig {
            max_temporal_baseline_days: args.max_temporal_baseline_days.unwrap_or(60.0),
            max_perp_baseline_m: args.max_perp_baseline_m.unwrap_or(200.0),
            k_nearest: args.k_nearest.unwrap_or(3),
            multilook_range: args.multilook_range.unwrap_or(10),
            multilook_azimuth: args.multilook_azimuth.unwrap_or(2),
            unwrap: UnwrapConfig {
                method: unwrap_method,
                coherence_threshold: args.coherence_threshold.unwrap_or(0.25),
                ..UnwrapConfig::default()
            },
            ..LocalStackNetworkConfig::default()
        },
    };
    match engine_run_sbas(&req, None, None) {
        Ok(report) => {
            runtime.emit_project_updated(&project_id, "local_sbas_done", None);
            let run_mintpy = args.run_mintpy.unwrap_or(false);
            json!({
                "ok": true,
                "tool_id": tool_id,
                "project_id": project_id,
                "run_mintpy_requested": run_mintpy,
                "pair_count": report.pair_count,
                "completed_pairs": report.completed_pairs,
                "resumed_pairs": report.resumed_pairs,
                "warnings": report.warnings,
            })
        }
        Err(e) => err_response(tool_id, "INSAR_L2_RUN_FAILED", e),
    }
}

fn exec_push_result_to_map(
    input: &Value,
    data_dir: &Path,
    runtime: &InsarAssistantRuntime,
) -> Value {
    let tool_id = "insar_push_result_to_map";
    let args: PushResultToMapArgs = match parse_args(tool_id, input) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let (project_id, _canon_root) = match resolve_canonical_project_root(
        &runtime.project_state,
        data_dir,
        args.project_id.as_deref(),
        args.root_dir.as_deref(),
    ) {
        Ok(pair) => pair,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    runtime.emit_map_overlay_ready(
        &project_id,
        &args.source_kind,
        &args.layer_kind,
        args.run_id.as_deref(),
    );
    json!({
        "ok": true,
        "tool_id": tool_id,
        "project_id": project_id,
        "source_kind": args.source_kind,
        "layer_kind": args.layer_kind,
        "emitted": true,
    })
}

fn scrub_prose(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.contains("signature=")
        || lower.contains("x-amz-security-token=")
        || lower.contains("access_token=")
        || lower.contains("api_key=")
    {
        return "[redacted]".to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for (idx, chunk) in text.split_inclusive(char::is_whitespace).enumerate() {
        let _ = idx;
        let trimmed = chunk.trim_end_matches(char::is_whitespace);
        let ws = &chunk[trimmed.len()..];
        let lower_tok = trimmed.to_ascii_lowercase();
        let is_local_abs = trimmed.starts_with(concat!("/", "Users/"))
            || trimmed.starts_with(concat!("/", "Volumes/"))
            || trimmed.starts_with("/home/")
            || trimmed.starts_with("/var/")
            || trimmed.starts_with("/private/")
            || trimmed.starts_with("/tmp/")
            || trimmed.starts_with("\\\\")
            || (trimmed.len() >= 3
                && trimmed.as_bytes()[0].is_ascii_alphabetic()
                && trimmed.as_bytes()[1] == b':'
                && (trimmed.as_bytes()[2] == b'\\' || trimmed.as_bytes()[2] == b'/'));
        let is_secret = lower_tok.contains("signature=")
            || lower_tok.contains("x-amz-security-token=")
            || lower_tok.contains("token=");
        if is_secret {
            out.push_str("[redacted]");
        } else if is_local_abs {
            out.push_str("[local]");
        } else {
            out.push_str(trimmed);
        }
        out.push_str(ws);
    }
    out
}

fn sanitize_recursive(value: &Value) -> Value {
    let first = crate::gee_cloud_suite::sanitize_for_agent_trace(value);
    match first {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, sanitize_recursive(&v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_recursive).collect()),
        Value::String(s) => Value::String(scrub_prose(&s)),
        other => other,
    }
}

/// Recursively sanitizes tool output (stripping local absolute paths, Windows
/// drive letters, UNC paths, and signed URL tokens) and enforces a hard byte
/// cap (`max_bytes`, 24 KiB in production).
pub fn sanitize(value: &Value, max_bytes: usize) -> Value {
    let mut cleaned = sanitize_recursive(value);
    if serde_json::to_vec(&cleaned)
        .map(|b| b.len() <= max_bytes)
        .unwrap_or(false)
    {
        return cleaned;
    }
    if let Value::Object(ref mut map) = cleaned {
        map.insert("truncated".to_owned(), Value::Bool(true));
        for key in [
            "findings",
            "warnings",
            "param_suggestions",
            "pairs",
            "epochs",
        ] {
            while serde_json::to_vec(map)
                .map(|b| b.len() > max_bytes)
                .unwrap_or(true)
            {
                let Some(arr) = map.get_mut(key).and_then(Value::as_array_mut) else {
                    break;
                };
                if arr.pop().is_none() {
                    break;
                }
            }
        }
    }
    if serde_json::to_vec(&cleaned)
        .map(|b| b.len() <= max_bytes)
        .unwrap_or(false)
    {
        return cleaned;
    }
    let ok = cleaned.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let tool_id = cleaned
        .get("tool_id")
        .and_then(Value::as_str)
        .unwrap_or("insar_tool")
        .to_owned();
    json!({
        "ok": ok,
        "tool_id": tool_id,
        "truncated": true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage_insar_agent_{tag}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn snapshot_dir(root: &Path) -> Vec<(String, u64)> {
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir(root) {
            for e in entries.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                let len = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                out.push((name, len));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn read_only_and_side_effect_sets_are_disjoint_and_match_catalog() {
        assert_eq!(READ_ONLY_TOOLS.len(), 3);
        assert_eq!(SIDE_EFFECT_TOOLS.len(), 4);
        for t in READ_ONLY_TOOLS {
            assert!(is_read_only(t));
            assert!(!is_side_effect(t));
        }
        for t in SIDE_EFFECT_TOOLS {
            assert!(!is_read_only(t));
            assert!(is_side_effect(t));
        }
        assert_eq!(extension_tools().len(), 7);
    }

    #[test]
    fn read_only_tools_perform_zero_writes() {
        let base = temp_dir("ro_zero_write");
        let data_dir = base.join("data");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&proj_dir).unwrap();
        let rt = InsarAssistantRuntime::new(
            InsarProjectRuntimeState::new(),
            IfgManifestRuntimeState::new(),
            InsarMintpyRuntimeState::new(),
        );
        let before_data = snapshot_dir(&data_dir);
        let before_proj = snapshot_dir(&proj_dir);

        let _ = execute(
            "insar_project_inspect_qc",
            &json!({
                "metrics_override": {
                    "dem_coverage_ratio": 0.995,
                    "tropo_elev_corr": 0.1,
                    "tropo_method": "no"
                }
            }),
            &data_dir,
            &rt,
        );
        let _ = execute(
            "insar_preflight_local_dinsar",
            &json!({
                "master_tiff": proj_dir.join("m.tiff").to_string_lossy(),
                "master_xml": proj_dir.join("m.xml").to_string_lossy(),
                "secondary_tiff": proj_dir.join("s.tiff").to_string_lossy(),
                "secondary_xml": proj_dir.join("s.xml").to_string_lossy()
            }),
            &data_dir,
            &rt,
        );
        let _ = execute(
            "insar_preflight_local_sbas",
            &json!({
                "epochs": [
                    { "tiff_path": proj_dir.join("e1.tiff").to_string_lossy(), "xml_path": proj_dir.join("e1.xml").to_string_lossy() },
                    { "tiff_path": proj_dir.join("e2.tiff").to_string_lossy(), "xml_path": proj_dir.join("e2.xml").to_string_lossy() }
                ]
            }),
            &data_dir,
            &rt,
        );

        assert_eq!(snapshot_dir(&data_dir), before_data);
        assert_eq!(snapshot_dir(&proj_dir), before_proj);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn validates_paths_subswaths_and_rejects_traversal_and_symlinks() {
        let trav = validate_input(
            "insar_preflight_local_dinsar",
            &json!({
                "master_tiff": "/tmp/../etc/passwd",
                "master_xml": "/tmp/a.xml",
                "secondary_tiff": "/tmp/b.tiff",
                "secondary_xml": "/tmp/b.xml"
            }),
        )
        .expect("traversal must fail");
        assert_eq!(trav["code"], "INSAR_PROJECT_OUTSIDE_ROOT");

        let unc = validate_input(
            "insar_project_create_or_configure",
            &json!({
                "name": "bad",
                "root_dir": "\\\\server\\share\\proj"
            }),
        )
        .expect("UNC must fail");
        assert_eq!(unc["code"], "INSAR_PROJECT_OUTSIDE_ROOT");

        let bad_sw = validate_input(
            "insar_preflight_local_dinsar",
            &json!({
                "master_tiff": "/tmp/a.tiff",
                "master_xml": "/tmp/a.xml",
                "secondary_tiff": "/tmp/b.tiff",
                "secondary_xml": "/tmp/b.xml",
                "subswaths": ["IW1", "IW2"]
            }),
        )
        .expect("non-empty subswaths reserved for Phase 3A");
        assert!(bad_sw["error"].as_str().unwrap().contains("Phase 3A"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let base = temp_dir("sym_reject");
            let real_dir = base.join("real");
            let sym_dir = base.join("sym");
            fs::create_dir_all(&real_dir).unwrap();
            symlink(&real_dir, &sym_dir).unwrap();
            let err = validate_input(
                "insar_project_create_or_configure",
                &json!({
                    "name": "sym",
                    "root_dir": sym_dir.to_string_lossy()
                }),
            )
            .expect("symlink root must fail");
            assert_eq!(err["code"], "INSAR_PROJECT_OUTSIDE_ROOT");
            let _ = fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn sanitize_strips_local_paths_tokens_and_caps_at_24kib() {
        let noisy = json!({
            "ok": true,
            "tool_id": "insar_project_inspect_qc",
            "note": concat!("Failed reading /", "Users/alice/secret.tif and C:\\Users\\bob\\a.tif"),
            "token_note": "https://example.com/a?X-Amz-Security-Token=SECRET123&Signature=ABC",
            "findings": (0..400).map(|i| json!({
                "code": format!("WARN_{i}"),
                "severity": "WARN",
                "summary": "x".repeat(120),
                "evidence": {}
            })).collect::<Vec<_>>()
        });
        let clean = sanitize(&noisy, MAX_SANITIZED_OUTPUT_BYTES);
        let serialized = serde_json::to_string(&clean).unwrap();
        assert!(
            serialized.len() <= MAX_SANITIZED_OUTPUT_BYTES,
            "sanitized size {} exceeds 24 KiB",
            serialized.len()
        );
        assert!(!serialized.contains(concat!("/", "Users/alice")));
        assert!(!serialized.contains("C:\\Users\\bob"));
        assert!(!serialized.contains("SECRET123"));
        assert_eq!(clean["truncated"], true);
    }

    #[test]
    fn physics_qc_rules_diagnose_xiongba_and_dingri_deterministically() {
        let xiongba = diagnose_insar_qc_metrics(&json!({
            "dem_coverage_ratio": 1.0,
            "tropo_elev_corr_before": 0.706,
            "tropo_elev_corr_after": -0.087,
            "tropo_method": "no"
        }));
        assert!(xiongba
            .findings
            .iter()
            .any(|f| f.code == "INSAR_TROPO_ELEVATION_CORR_HIGH"));
        assert!(xiongba
            .param_suggestions
            .iter()
            .any(|s| s.key == "tropoMethod" && s.suggested_value == "height_correlation"));

        let dingri = diagnose_insar_qc_metrics(&json!({
            "dem_coverage_ratio": 0.82,
            "esd_qc": { "residual_px": 0.03, "converged": false },
            "unwrap_qc": { "num_components": 4 },
            "warnings": ["MCF_FALLBACK_TO_QGFF"]
        }));
        assert!(dingri
            .findings
            .iter()
            .any(|f| f.code == "INSAR_DEM_LOW_COVERAGE"));
        assert!(dingri
            .findings
            .iter()
            .any(|f| f.code == "INSAR_ESD_CONVERGENCE_WARN"));
        assert!(dingri
            .param_suggestions
            .iter()
            .any(|s| s.key == "coherenceThreshold"));
        assert!(
            dingri
                .param_suggestions
                .iter()
                .any(|s| s.key == "unwrapErrorMethod"
                    && s.suggested_value == "bridging_phase_closure")
        );
    }

    #[test]
    fn plan_digest_is_deterministic_and_detects_tampered_params() {
        let a = json!({
            "project_id": "p1",
            "epochs": [
                { "tiff_path": "/tmp/a.tif", "xml_path": "/tmp/a.xml" },
                { "tiff_path": "/tmp/b.tif", "xml_path": "/tmp/b.xml" }
            ],
            "coherence_threshold": 0.25,
            "dem_path": "/tmp/dem_v1.tif"
        });
        let b = json!({
            "dem_path": "/tmp/dem_v1.tif",
            "coherence_threshold": 0.25,
            "project_id": "p1",
            "epochs": [
                { "xml_path": "/tmp/a.xml", "tiff_path": "/tmp/a.tif" },
                { "xml_path": "/tmp/b.xml", "tiff_path": "/tmp/b.tif" }
            ],
            "_eostage_approval_plan_id": "plan-123"
        });
        let da = compute_plan_digest("insar_run_local_sbas_and_mintpy", &a);
        let db = compute_plan_digest("insar_run_local_sbas_and_mintpy", &b);
        assert_eq!(da, db);

        let mut tampered = a.clone();
        tampered[PLAN_DIGEST_FIELD] = Value::String(da);
        tampered["dem_path"] = json!("/tmp/dem_v2.tif");
        let err = validate_execution_input("insar_run_local_sbas_and_mintpy", &tampered)
            .expect("tampered digest must fail");
        assert_eq!(err["code"], "AGENT_APPROVAL_REQUIRED");
    }

    #[test]
    fn runtime_emitter_delivers_project_updated_and_map_overlay_ready_payloads() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
        let seen_clone = Arc::clone(&seen);
        let rt = InsarAssistantRuntime::default().with_emitter(Arc::new(move |evt, payload| {
            if let Ok(mut guard) = seen_clone.lock() {
                guard.push((evt.to_owned(), payload));
            }
        }));
        rt.emit_project_updated("p1", "local_sbas_done", Some("run-1"));
        rt.emit_map_overlay_ready("p1", "local_sbas_mintpy", "velocity", Some("run-1"));
        let events = seen.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, INSAR_PROJECT_UPDATED_EVENT);
        assert_eq!(events[0].1["project_id"], "p1");
        assert_eq!(events[0].1["reason"], "local_sbas_done");
        assert_eq!(events[1].0, INSAR_MAP_OVERLAY_READY_EVENT);
        assert_eq!(events[1].1["layer_kind"], "velocity");
    }
}
