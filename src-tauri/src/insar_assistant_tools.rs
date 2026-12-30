//! InSAR "知微" (Zhiwei) AI Agent extension tools for local pure-Rust L2
//! processing (`SOP-01` / `SOP-02`), deterministic physics QC diagnosis, and
//! desktop live synchronization events.
//!
//! Security & Contract Boundaries:
//! - 3 read-only tools (`insar_project_inspect_qc`,
//!   `insar_preflight_local_dinsar`, `insar_preflight_local_sbas`) perform zero
//!   filesystem writes (including zero legacy HyP3 backfill writes).
//! - 4 side-effect tools (`insar_project_create_or_configure`,
//!   `insar_run_local_dinsar`, `insar_run_local_sbas_and_mintpy`,
//!   `insar_push_result_to_map`) are `Tier::Confirm` and MUST pass persisted
//!   `AgentApprovalRow` + mandatory `_eostage_insar_plan_digest` verification
//!   before execution.
//! - Every tool output is recursively sanitized (no local absolute paths,
//!   Windows drive letters, UNC paths, or signed URL tokens) and hard-capped
//!   to `MAX_SANITIZED_OUTPUT_BYTES` (24 KiB).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use insar_agent::physics_guard::{evaluate_sar_preflight_metrics, GuardrailSeverity, SarSceneMeta};
use insar_agent_model::ToolDescription;
use insar_burst_l2::{
    preflight_burst_pair, preflight_local_sbas_stack as engine_preflight_sbas,
    preflight_multi_subswath_pair, run_local_sbas_stack as engine_run_sbas,
    run_multi_subswath_dinsar, run_single_burst_dinsar, BurstIfgRequest, BurstPairPaths, EsdConfig,
    GeocodeConfig, LocalEpochBurstInput, LocalSbasStackRequest, LocalStackNetworkConfig,
    LocalSubswathBursts, MultiSubswathIfgRequest, SubswathBurstPairInput, SubswathMergeConfig,
    UnwrapConfig, UnwrapMethod, DEFAULT_GEOCODE_RESOLUTION_DEG,
    DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::hyp3::{shell_err, validate_output_dir};
use crate::ifg_manifest::IfgManifestRuntimeState;
use crate::insar_burst_l2_cmd::{
    build_sbas_engine_request, derive_multi_subswath_slug_from_groups, derive_output_slugs,
    resolve_contained_output_dir, try_claim_dinsar_run, try_claim_sbas_run,
    write_run_signature_atomic, write_sbas_signature_atomic, CancelGuard, LocalSbasStackIpcRequest,
};
use crate::insar_mintpy::{
    reject_symlinked_mintpy_subtrees, run_pipeline, InsarMintpyRuntimeState,
    InsarPipelineConfigParams, InsarPipelineRunRequest,
};
use crate::insar_presets::{C_BAND_MAX_GRADIENT_CM_PER_PX, L_BAND_MAX_GRADIENT_CM_PER_PX};
use crate::insar_project::{
    canonical_sbas_merge_config, create_project, find_recipe, inspect_project_readonly,
    is_disallowed_root_or_system_dir, list_projects, normalize_param_overrides, record_project_run,
    resolve_canonical_project_root, update_project_recipe, BurstPairInputPaths, InsarL2EngineKind,
    InsarProjectCreateRequest, InsarProjectInspectRequest, InsarProjectRecordRunRequest,
    InsarProjectRunEntry, InsarProjectRuntimeState, InsarProjectUpdateRecipeRequest,
    InsarRunMetricsSnapshot, InsarSopRecipeId, LocalBurstPairInputs, LocalBurstRunSignature,
    LocalSbasEpochInput, LocalSbasEpochSubswath, LocalSbasStackInputs, SubswathBurstGroup,
};
use crate::ShellError;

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
- 物理与兼容性约束：HyP3 兼容 SBAS 栈仅支持同极化 VV/HH（拒绝交叉极化 VH/HV）；DEM 覆盖率低于 99% 须提示 `INSAR_DEM_LOW_COVERAGE`；ESD 未应用/低置信度跳过、相干性 < 0.35 或方位偏移 > 0.03 px 须提示 `INSAR_ESD_CONVERGENCE_WARN`；对流层高程相关 |r| >= 0.45 且尚未开启对流层改正时推荐 `tropoMethod: \"height_correlation\"`（城市沉降与火山形变严禁使用 `height_correlation`，改用 `pyaps`）。\n\
- 物理红线护栏：同震/震后 (`earthquake_co_postseismic`) 与冻土 (`permafrost_seasonal_freeze_thaw`) 禁止 `deramp` 去斜坡；像素梯度绝对值超相位混叠极限（C 波段 > 1.38 cm/px、L 波段 > 5.96 cm/px）须切换像素偏移追踪 (POT)；>= 70 m GUNW 须按研究区下调连通域最小面积；NISAR GUNW 零冗余无闭合环网络会导致 `temporalCoherence == 1.0` 失真，须将反演掩膜设为 `coherence` (>= 0.2) 并配合后处理 `generate_mask.py avgSpatialCoh.h5 -m 0.2`，同时禁用 `phase_closure`；闭合相位偏差 `avg_phase_bias_rad > 1.0` 须告警衰落信号偏置。\n\
- 多子条带 `subswaths` / `subswath_groups`（IW1/IW2/IW3）已在 Phase 3A 开放于本地 D-InSAR 预检、配置与运行工具（支持 2–3 子条带锚点外扩整周对齐与无缝拼接）；若出现 `SUBSWATH_SEAM_RESIDUAL_HIGH` 或 `SUBSWATH_LOW_OVERLAP_COHERENCE` 须如实告警。";

pub type InsarEventEmitter = Arc<dyn Fn(&str, Value) + Send + Sync>;

#[derive(Clone)]
pub struct InsarAssistantRuntime {
    pub project_state: InsarProjectRuntimeState,
    pub ifg_state: IfgManifestRuntimeState,
    pub mintpy_runtime: InsarMintpyRuntimeState,
    pub remote_compute_state: crate::remote_compute_commands::RemoteComputeRuntimeState,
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
            remote_compute_state: crate::remote_compute_commands::RemoteComputeRuntimeState::new(),
            emitter: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn with_remote_compute_state(
        mut self,
        remote_compute_state: crate::remote_compute_commands::RemoteComputeRuntimeState,
    ) -> Self {
        self.remote_compute_state = remote_compute_state;
        self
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

    pub fn current_event_emitter(&self) -> Option<InsarEventEmitter> {
        self.emitter.lock().ok().and_then(|s| s.clone())
    }

    pub fn emit(&self, event: &str, payload: Value) {
        let emitter_opt = self.current_event_emitter();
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
    #[serde(default)]
    subswath_groups: Option<Vec<SubswathBurstGroupArg>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct BurstPairArg {
    master_tiff: String,
    master_xml: String,
    secondary_tiff: String,
    secondary_xml: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SubswathBurstGroupArg {
    subswath: String,
    pairs: Vec<BurstPairArg>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SbasEpochArg {
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    tiff_path: String,
    #[serde(default)]
    xml_path: String,
    #[serde(default)]
    eof_path: Option<String>,
    #[serde(default)]
    subswaths: Vec<LocalSbasEpochSubswath>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalBurstInputsArg {
    #[serde(default)]
    master_tiff: Option<String>,
    #[serde(default)]
    master_xml: Option<String>,
    #[serde(default)]
    secondary_tiff: Option<String>,
    #[serde(default)]
    secondary_xml: Option<String>,
    #[serde(default)]
    dem_path: Option<String>,
    #[serde(default)]
    master_eof: Option<String>,
    #[serde(default)]
    secondary_eof: Option<String>,
    #[serde(default)]
    esd_enabled: Option<bool>,
    #[serde(default)]
    subswath_groups: Option<Vec<SubswathBurstGroupArg>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MintpyChainParams {
    #[serde(default)]
    coherence_threshold: Option<f64>,
    #[serde(default)]
    tropo_method: Option<String>,
    #[serde(default)]
    unwrap_error_method: Option<String>,
    #[serde(default)]
    reference_lalo: Option<String>,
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
    geocode_resolution_deg: Option<f64>,
    #[serde(default)]
    esd_enabled: Option<bool>,
    #[serde(default)]
    seam_blend_mode: Option<String>,
    #[serde(default)]
    seam_feather_half_width_px: Option<usize>,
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
    local_burst_inputs: Option<LocalBurstInputsArg>,
    #[serde(default)]
    epochs: Option<Vec<SbasEpochArg>>,
    #[serde(default)]
    esd_enabled: Option<bool>,
    #[serde(default)]
    seam_blend_mode: Option<String>,
    #[serde(default)]
    seam_feather_half_width_px: Option<usize>,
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
    #[serde(default)]
    subswath_groups: Option<Vec<SubswathBurstGroupArg>>,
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
    geocode_resolution_deg: Option<f64>,
    #[serde(default)]
    esd_enabled: Option<bool>,
    #[serde(default)]
    seam_blend_mode: Option<String>,
    #[serde(default)]
    seam_feather_half_width_px: Option<usize>,
    #[serde(default)]
    run_mintpy: Option<bool>,
    #[serde(default)]
    mintpy_params: Option<MintpyChainParams>,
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
                    "root_dir": { "type": "string", "maxLength": 1024 }
                }
            }),
        ),
        (
            "insar_preflight_local_dinsar",
            "只读预检单对或多子条带（IW1/IW2/IW3）本地 Burst D-InSAR 输入（路径安全、极化、轨道、DEM 覆盖与联合网格），不写入任何产物",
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
                    "subswaths": { "type": "array", "maxItems": 3, "items": { "type": "string", "enum": ["IW1", "IW2", "IW3"] } },
                    "subswath_groups": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 3,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "subswath": { "type": "string", "enum": ["IW1", "IW2", "IW3"] },
                                "pairs": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 9,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "master_tiff": { "type": "string" },
                                            "master_xml": { "type": "string" },
                                            "secondary_tiff": { "type": "string" },
                                            "secondary_xml": { "type": "string" }
                                        },
                                        "required": ["master_tiff", "master_xml", "secondary_tiff", "secondary_xml"]
                                    }
                                }
                            },
                            "required": ["subswath", "pairs"]
                        }
                    }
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
                                "eof_path": { "type": "string" },
                                "subswaths": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 3,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "subswath": { "type": "string", "enum": ["IW1", "IW2", "IW3"] },
                                            "bursts": {
                                                "type": "array",
                                                "minItems": 1,
                                                "maxItems": 9,
                                                "items": {
                                                    "type": "object",
                                                    "additionalProperties": false,
                                                    "properties": {
                                                        "tiff_path": { "type": "string" },
                                                        "xml_path": { "type": "string" },
                                                        "eof_path": { "type": "string" }
                                                    },
                                                    "required": ["tiff_path", "xml_path"]
                                                }
                                            }
                                        },
                                        "required": ["subswath", "bursts"]
                                    }
                                }
                            }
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
                    "geocode_resolution_deg": { "type": "number", "minimum": 0.00005, "maximum": 0.05 },
                    "esd_enabled": { "type": "boolean" },
                    "seam_blend_mode": { "type": "string", "enum": ["cosine_feather", "midline_hard_cut"] },
                    "seam_feather_half_width_px": { "type": "integer", "minimum": 0, "maximum": 64 },
                    "subswaths": { "type": "array", "maxItems": 3, "items": { "type": "string", "enum": ["IW1", "IW2", "IW3"] } }
                },
                "required": ["epochs"]
            }),
        ),
        (
            "insar_project_create_or_configure",
            "创建或配置标准化 InSAR 工程（SOP 配方、引擎、参数覆盖、SOP-01 本地 Burst 输入、SOP-02 历元池与 DEM）；必须经桌面持久化审批后执行",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project_id": { "type": "string", "maxLength": 128 },
                    "name": { "type": "string", "maxLength": 128 },
                    "root_dir": { "type": "string", "maxLength": 1024 },
                    "active_recipe_id": { "type": "string", "enum": ["sop_01_local_dinsar", "sop_02_local_sbas", "sop_03_hyp3_mintpy_sbas", "sop_04_external_timeseries", "sop_05_hyp3_dinsar"] },
                    "active_l2_engine": { "type": "string", "enum": ["rust_local", "hyp3_cloud", "external_ingest"] },
                    "param_overrides": { "type": "object" },
                    "dem_path": { "type": "string" },
                    "local_burst_inputs": {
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
                            "esd_enabled": { "type": "boolean" },
                            "subswath_groups": {
                                "type": "array",
                                "minItems": 2,
                                "maxItems": 3,
                                "items": {
                                    "type": "object",
                                    "additionalProperties": false,
                                    "properties": {
                                        "subswath": { "type": "string", "enum": ["IW1", "IW2", "IW3"] },
                                        "pairs": {
                                            "type": "array",
                                            "minItems": 1,
                                            "maxItems": 9,
                                            "items": {
                                                "type": "object",
                                                "additionalProperties": false,
                                                "properties": {
                                                    "master_tiff": { "type": "string" },
                                                    "master_xml": { "type": "string" },
                                                    "secondary_tiff": { "type": "string" },
                                                    "secondary_xml": { "type": "string" }
                                                },
                                                "required": ["master_tiff", "master_xml", "secondary_tiff", "secondary_xml"]
                                            }
                                        }
                                    },
                                    "required": ["subswath", "pairs"]
                                }
                            }
                        }
                    },
                    "epochs": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "date": { "type": "string" },
                                "tiff_path": { "type": "string" },
                                "xml_path": { "type": "string" },
                                "eof_path": { "type": "string" },
                                "subswaths": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 3,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "subswath": { "type": "string", "enum": ["IW1", "IW2", "IW3"] },
                                            "bursts": {
                                                "type": "array",
                                                "minItems": 1,
                                                "maxItems": 9,
                                                "items": {
                                                    "type": "object",
                                                    "additionalProperties": false,
                                                    "properties": {
                                                        "tiff_path": { "type": "string" },
                                                        "xml_path": { "type": "string" },
                                                        "eof_path": { "type": "string" }
                                                    },
                                                    "required": ["tiff_path", "xml_path"]
                                                }
                                            }
                                        },
                                        "required": ["subswath", "bursts"]
                                    }
                                }
                            }
                        }
                    },
                    "esd_enabled": { "type": "boolean" },
                    "seam_blend_mode": { "type": "string", "enum": ["cosine_feather", "midline_hard_cut"] },
                    "seam_feather_half_width_px": { "type": "integer", "minimum": 0, "maximum": 64 },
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
                    "subswaths": { "type": "array", "maxItems": 3, "items": { "type": "string", "enum": ["IW1", "IW2", "IW3"] } },
                    "subswath_groups": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 3,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "subswath": { "type": "string", "enum": ["IW1", "IW2", "IW3"] },
                                "pairs": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 9,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "master_tiff": { "type": "string" },
                                            "master_xml": { "type": "string" },
                                            "secondary_tiff": { "type": "string" },
                                            "secondary_xml": { "type": "string" }
                                        },
                                        "required": ["master_tiff", "master_xml", "secondary_tiff", "secondary_xml"]
                                    }
                                }
                            },
                            "required": ["subswath", "pairs"]
                        }
                    }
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
                                "eof_path": { "type": "string" },
                                "subswaths": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 3,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "subswath": { "type": "string", "enum": ["IW1", "IW2", "IW3"] },
                                            "bursts": {
                                                "type": "array",
                                                "minItems": 1,
                                                "maxItems": 9,
                                                "items": {
                                                    "type": "object",
                                                    "additionalProperties": false,
                                                    "properties": {
                                                        "tiff_path": { "type": "string" },
                                                        "xml_path": { "type": "string" },
                                                        "eof_path": { "type": "string" }
                                                    },
                                                    "required": ["tiff_path", "xml_path"]
                                                }
                                            }
                                        },
                                        "required": ["subswath", "bursts"]
                                    }
                                }
                            }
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
                    "geocode_resolution_deg": { "type": "number", "minimum": 0.00005, "maximum": 0.05 },
                    "esd_enabled": { "type": "boolean" },
                    "seam_blend_mode": { "type": "string", "enum": ["cosine_feather", "midline_hard_cut"] },
                    "seam_feather_half_width_px": { "type": "integer", "minimum": 0, "maximum": 64 },
                    "run_mintpy": { "type": "boolean" },
                    "mintpy_params": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "coherence_threshold": { "type": "number", "minimum": 0, "maximum": 1 },
                            "tropo_method": { "type": "string", "maxLength": 64 },
                            "unwrap_error_method": { "type": "string", "maxLength": 64 },
                            "reference_lalo": { "type": "string", "maxLength": 128 }
                        }
                    },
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
                    "source_kind": { "type": "string", "enum": ["local_burst_dinsar", "local_sbas_mintpy", "hyp3_dinsar"] },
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

fn is_windows_drive_relative(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !matches!(bytes.get(2), Some(b'\\') | Some(b'/'))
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
    if trimmed.starts_with("\\\\") || trimmed.starts_with("//") {
        return Err(err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            format!("{label} must not be a UNC or extended device path"),
        ));
    }
    if is_windows_drive_relative(trimmed) {
        return Err(err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            format!("{label} must not be a drive-relative path"),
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

fn validate_project_root_dir_pre_approval(tool_id: &str, raw: &str) -> Result<PathBuf, Value> {
    let trimmed = raw.trim();
    if is_disallowed_root_or_system_dir(Path::new(trimmed)) {
        return Err(err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            "root_dir must not be a root or OS system directory",
        ));
    }
    let checked = validate_safe_path(tool_id, "root_dir", raw, false, true)?;
    let lower_segments: Vec<String> = checked
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    if lower_segments.iter().any(|s| s == ".ssh" || s == ".gnupg") {
        return Err(err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            "root_dir must not point into credential directories",
        ));
    }
    if is_disallowed_root_or_system_dir(&checked) {
        return Err(err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            "root_dir must not be a root or OS system directory",
        ));
    }
    let validated = validate_output_dir(&checked.to_string_lossy(), cfg!(test)).map_err(|e| {
        err_response(
            tool_id,
            "INSAR_PROJECT_OUTSIDE_ROOT",
            e.context.unwrap_or(e.message_key),
        )
    })?;
    if let Ok(canon) = fs::canonicalize(&validated) {
        if is_disallowed_root_or_system_dir(&canon) {
            return Err(err_response(
                tool_id,
                "INSAR_PROJECT_OUTSIDE_ROOT",
                "root_dir must not resolve to a root or OS system directory",
            ));
        }
    }
    Ok(validated)
}

fn validate_subswaths(
    tool_id: &str,
    subswaths: Option<&[String]>,
    allow_multi: bool,
) -> Result<(), Value> {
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
    let mut seen = std::collections::BTreeSet::new();
    for item in list {
        if !matches!(item.as_str(), "IW1" | "IW2" | "IW3") {
            return Err(err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("unsupported subswath `{item}`; expected IW1, IW2, or IW3"),
            ));
        }
        if !seen.insert(item.as_str()) {
            return Err(err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("duplicate subswath `{item}` in subswaths"),
            ));
        }
    }
    if !allow_multi && !list.is_empty() {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "subswaths is not supported on SBAS tools yet; omit subswaths (multi-subswath merging is enabled on D-InSAR tools only)",
        ));
    }
    Ok(())
}

fn validate_subswath_groups_arg(
    tool_id: &str,
    groups: Option<&[SubswathBurstGroupArg]>,
) -> Result<(), Value> {
    let Some(list) = groups else {
        return Ok(());
    };
    if !(2..=3).contains(&list.len()) {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "subswath_groups requires 2 or 3 distinct subswaths (IW1/IW2/IW3)",
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (gi, grp) in list.iter().enumerate() {
        let sw = grp.subswath.trim().to_ascii_uppercase();
        if !matches!(sw.as_str(), "IW1" | "IW2" | "IW3") {
            return Err(err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!(
                    "unsupported subswath `{}` in subswath_groups[{gi}]",
                    grp.subswath
                ),
            ));
        }
        if !seen.insert(sw.clone()) {
            return Err(err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("duplicate subswath `{sw}` in subswath_groups"),
            ));
        }
        if grp.pairs.is_empty() || grp.pairs.len() > 9 {
            return Err(err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                format!("subswath_groups[{gi}] ({sw}) requires 1..=9 burst pairs"),
            ));
        }
        for (pi, p) in grp.pairs.iter().enumerate() {
            validate_safe_path(
                tool_id,
                &format!("subswath_groups[{gi}].pairs[{pi}].master_tiff"),
                &p.master_tiff,
                false,
                false,
            )?;
            validate_safe_path(
                tool_id,
                &format!("subswath_groups[{gi}].pairs[{pi}].master_xml"),
                &p.master_xml,
                false,
                false,
            )?;
            validate_safe_path(
                tool_id,
                &format!("subswath_groups[{gi}].pairs[{pi}].secondary_tiff"),
                &p.secondary_tiff,
                false,
                false,
            )?;
            validate_safe_path(
                tool_id,
                &format!("subswath_groups[{gi}].pairs[{pi}].secondary_xml"),
                &p.secondary_xml,
                false,
                false,
            )?;
        }
    }
    Ok(())
}

fn validate_sbas_epochs_arg(
    tool_id: &str,
    epochs: &[SbasEpochArg],
    top_level_subswaths: Option<&[String]>,
) -> Result<(), Value> {
    let any_multi = epochs.iter().any(|e| !e.subswaths.is_empty());
    let any_single = epochs.iter().any(|e| e.subswaths.is_empty());
    if any_multi && any_single {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "cannot mix single-subswath and multi-subswath epochs in the same SBAS stack",
        ));
    }
    if !any_multi && top_level_subswaths.is_some_and(|s| !s.is_empty()) {
        return Err(err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "provide nested epochs[].subswaths (2-3 subswaths with burst paths) when passing `subswaths` on SBAS tools",
        ));
    }
    for (i, ep) in epochs.iter().enumerate() {
        if let Some(ref eof) = ep.eof_path {
            validate_safe_path(tool_id, &format!("epochs[{i}].eof_path"), eof, false, false)?;
        }
        if ep.subswaths.is_empty() {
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
        } else {
            if !ep.tiff_path.trim().is_empty() {
                validate_safe_path(
                    tool_id,
                    &format!("epochs[{i}].tiff_path"),
                    &ep.tiff_path,
                    false,
                    false,
                )?;
            }
            if !ep.xml_path.trim().is_empty() {
                validate_safe_path(
                    tool_id,
                    &format!("epochs[{i}].xml_path"),
                    &ep.xml_path,
                    false,
                    false,
                )?;
            }
            if !(2..=3).contains(&ep.subswaths.len()) {
                return Err(err_response(
                    tool_id,
                    "TOOL_ARGS_INVALID",
                    format!(
                        "epochs[{i}].subswaths requires 2 or 3 distinct subswaths (IW1/IW2/IW3)"
                    ),
                ));
            }
            let mut seen = std::collections::BTreeSet::new();
            for (si, grp) in ep.subswaths.iter().enumerate() {
                let sw = grp.subswath.trim().to_ascii_uppercase();
                if !matches!(sw.as_str(), "IW1" | "IW2" | "IW3") {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        format!(
                            "unsupported subswath `{}` in epochs[{i}].subswaths[{si}]",
                            grp.subswath
                        ),
                    ));
                }
                if !seen.insert(sw.clone()) {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        format!("duplicate subswath `{sw}` in epochs[{i}].subswaths"),
                    ));
                }
                if grp.bursts.is_empty() || grp.bursts.len() > 9 {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        format!("epochs[{i}].subswaths[{si}] ({sw}) requires 1..=9 bursts"),
                    ));
                }
                for (bi, b) in grp.bursts.iter().enumerate() {
                    validate_safe_path(
                        tool_id,
                        &format!("epochs[{i}].subswaths[{si}].bursts[{bi}].tiff_path"),
                        &b.tiff_path,
                        false,
                        false,
                    )?;
                    validate_safe_path(
                        tool_id,
                        &format!("epochs[{i}].subswaths[{si}].bursts[{bi}].xml_path"),
                        &b.xml_path,
                        false,
                        false,
                    )?;
                    if let Some(ref eof) = b.eof_path {
                        validate_safe_path(
                            tool_id,
                            &format!("epochs[{i}].subswaths[{si}].bursts[{bi}].eof_path"),
                            eof,
                            false,
                            false,
                        )?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_local_burst_inputs_arg(tool_id: &str, inp: &LocalBurstInputsArg) -> Result<(), Value> {
    for (label, val) in [
        ("local_burst_inputs.master_tiff", inp.master_tiff.as_deref()),
        ("local_burst_inputs.master_xml", inp.master_xml.as_deref()),
        (
            "local_burst_inputs.secondary_tiff",
            inp.secondary_tiff.as_deref(),
        ),
        (
            "local_burst_inputs.secondary_xml",
            inp.secondary_xml.as_deref(),
        ),
        ("local_burst_inputs.dem_path", inp.dem_path.as_deref()),
        ("local_burst_inputs.master_eof", inp.master_eof.as_deref()),
        (
            "local_burst_inputs.secondary_eof",
            inp.secondary_eof.as_deref(),
        ),
    ] {
        if let Some(p) = val {
            validate_safe_path(tool_id, label, p, false, false)?;
        }
    }
    validate_subswath_groups_arg(tool_id, inp.subswath_groups.as_deref())?;
    Ok(())
}

pub fn validate_input(tool_id: &str, input: &Value) -> Option<Value> {
    if !is_insar_tool(tool_id) {
        return None;
    }
    let res = match tool_id {
        "insar_project_inspect_qc" => parse_args::<InspectQcArgs>(tool_id, input).and_then(|a| {
            if let Some(ref rd) = a.root_dir {
                validate_project_root_dir_pre_approval(tool_id, rd)?;
            }
            Ok(())
        }),
        "insar_preflight_local_dinsar" => parse_args::<PreflightDinsarArgs>(tool_id, input)
            .and_then(|a| {
                validate_subswaths(tool_id, a.subswaths.as_deref(), true)?;
                validate_subswath_groups_arg(tool_id, a.subswath_groups.as_deref())?;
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
                validate_subswaths(tool_id, a.subswaths.as_deref(), true)?;
                if a.epochs.len() < 2 {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "SBAS preflight requires at least 2 epochs",
                    ));
                }
                validate_sbas_epochs_arg(tool_id, &a.epochs, a.subswaths.as_deref())?;
                if let Err(err) = canonical_sbas_merge_config(
                    a.seam_blend_mode.as_deref(),
                    a.seam_feather_half_width_px,
                ) {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        err.context.unwrap_or(err.message_key),
                    ));
                }
                if let Some(ref p) = a.dem_path {
                    validate_safe_path(tool_id, "dem_path", p, false, false)?;
                }
                Ok(())
            })
        }
        "insar_project_create_or_configure" => {
            parse_args::<ProjectCreateOrConfigureArgs>(tool_id, input).and_then(|a| {
                validate_subswaths(tool_id, a.subswaths.as_deref(), true)?;
                let has_lbi_sw = a
                    .local_burst_inputs
                    .as_ref()
                    .and_then(|lbi| lbi.subswath_groups.as_ref())
                    .is_some_and(|g| g.len() >= 2);
                let has_sbas_sw = a
                    .epochs
                    .as_deref()
                    .is_some_and(|eps| !eps.is_empty() && eps.iter().all(|e| e.subswaths.len() >= 2));
                if a.subswaths.as_deref().is_some_and(|s| !s.is_empty())
                    && !has_lbi_sw
                    && !has_sbas_sw
                {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "provide local_burst_inputs.subswath_groups or epochs[].subswaths (2-3 subswaths with burst paths) when passing `subswaths`",
                    ));
                }
                if let Some(ref rd) = a.root_dir {
                    validate_project_root_dir_pre_approval(tool_id, rd)?;
                }
                if let Some(ref p) = a.dem_path {
                    validate_safe_path(tool_id, "dem_path", p, false, false)?;
                }
                if let Some(ref lbi) = a.local_burst_inputs {
                    validate_local_burst_inputs_arg(tool_id, lbi)?;
                }
                if let Some(ref epochs) = a.epochs {
                    validate_sbas_epochs_arg(tool_id, epochs, None)?;
                }
                if let Err(err) = canonical_sbas_merge_config(
                    a.seam_blend_mode.as_deref(),
                    a.seam_feather_half_width_px,
                ) {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        err.context.unwrap_or(err.message_key),
                    ));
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
                validate_subswaths(tool_id, a.subswaths.as_deref(), true)?;
                validate_subswath_groups_arg(tool_id, a.subswath_groups.as_deref())?;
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
                validate_subswaths(tool_id, a.subswaths.as_deref(), true)?;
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
                validate_sbas_epochs_arg(tool_id, &a.epochs, a.subswaths.as_deref())?;
                if let Err(err) = canonical_sbas_merge_config(
                    a.seam_blend_mode.as_deref(),
                    a.seam_feather_half_width_px,
                ) {
                    return Err(err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        err.context.unwrap_or(err.message_key),
                    ));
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
                    "local_burst_dinsar" | "local_sbas_mintpy" | "hyp3_dinsar"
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
        let Some(frozen) = input
            .get(PLAN_DIGEST_FIELD)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Some(err_response(
                tool_id,
                "AGENT_APPROVAL_REQUIRED",
                "INSAR_LOCAL_L2_APPROVAL_REQUIRED: missing approved plan digest",
            ));
        };
        let actual = compute_plan_digest(tool_id, input);
        if frozen != actual {
            return Some(err_response(
                tool_id,
                "AGENT_APPROVAL_REQUIRED",
                "INSAR_LOCAL_L2_APPROVAL_REQUIRED: plan arguments differ from approved digest",
            ));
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

fn has_warning_substring(metrics: &Value, needle: &str) -> bool {
    metrics
        .get("warnings")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|w| w.as_str().is_some_and(|s| s.contains(needle)))
        })
}

/// Deterministic physical QC diagnosis rules shared by `insar_project_inspect_qc`
/// and regression tests. Aligns directly with the on-disk keys emitted by
/// `insar_project.rs`, `insar_burst_l2`, and `mode_quality.json`.
pub fn diagnose_insar_qc_metrics(metrics: &Value) -> QcDiagnosis {
    let mut findings = Vec::new();
    let mut param_suggestions = Vec::new();

    // --- 1. DEM Coverage ---
    let dem_cov = metrics.get("dem_coverage_ratio").and_then(Value::as_f64);
    let partial_dem_warn = has_warning_substring(metrics, "PARTIAL_DEM_COVERAGE");
    if dem_cov.is_some_and(|cov| cov.is_finite() && cov < 0.99) || partial_dem_warn {
        let mut ev = Map::new();
        if let Some(cov) = dem_cov {
            ev.insert("dem_coverage_ratio".to_owned(), json!(cov));
        }
        if partial_dem_warn {
            ev.insert("partial_dem_coverage_warning".to_owned(), json!(true));
        }
        let summary = if let Some(cov) = dem_cov {
            format!(
                "DEM coverage is {:.1}%, below the 99.0% threshold required for clean topographic phase removal.",
                cov * 100.0
            )
        } else {
            "PARTIAL_DEM_COVERAGE warning reported; DEM coverage is below full scene extent."
                .to_owned()
        };
        findings.push(QcFinding {
            code: "INSAR_DEM_LOW_COVERAGE".to_owned(),
            severity: "WARN".to_owned(),
            summary,
            evidence: ev,
        });
    }

    // --- 2. ESD Convergence / Refinement (actual EsdQcReport + legacy keys) ---
    let esd_obj = metrics.get("esd_qc").unwrap_or(metrics);
    let esd_residual = esd_obj
        .get("residual_px")
        .or_else(|| esd_obj.get("esd_residual"))
        .and_then(Value::as_f64);
    let esd_converged = esd_obj.get("converged").and_then(Value::as_bool);
    let esd_applied = esd_obj.get("esd_applied").and_then(Value::as_bool);
    let esd_coherence = esd_obj.get("esd_coherence").and_then(Value::as_f64);
    let esd_azimuth_offset_px = esd_obj.get("esd_azimuth_offset_px").and_then(Value::as_f64);
    let esd_low_conf_warn = has_warning_substring(metrics, "ESD_LOW_CONFIDENCE_SKIPPED")
        || has_warning_substring(esd_obj, "ESD_LOW_CONFIDENCE_SKIPPED");

    if esd_converged == Some(false)
        || esd_residual.is_some_and(|r| r.is_finite() && r > 0.01)
        || esd_applied == Some(false)
        || esd_low_conf_warn
        || esd_coherence.is_some_and(|c| c.is_finite() && c < 0.35)
        || esd_azimuth_offset_px.is_some_and(|o| o.is_finite() && o.abs() > 0.03)
    {
        let mut ev = Map::new();
        if let Some(r) = esd_residual {
            ev.insert("residual_px".to_owned(), json!(r));
        }
        if let Some(c) = esd_converged {
            ev.insert("converged".to_owned(), json!(c));
        }
        if let Some(a) = esd_applied {
            ev.insert("esd_applied".to_owned(), json!(a));
        }
        if let Some(c) = esd_coherence {
            ev.insert("esd_coherence".to_owned(), json!(c));
        }
        if let Some(o) = esd_azimuth_offset_px {
            ev.insert("esd_azimuth_offset_px".to_owned(), json!(o));
        }
        if esd_low_conf_warn {
            ev.insert("esd_low_confidence_skipped".to_owned(), json!(true));
        }
        findings.push(QcFinding {
            code: "INSAR_ESD_CONVERGENCE_WARN".to_owned(),
            severity: "WARN".to_owned(),
            summary: "ESD azimuth refinement was skipped, had low overlap coherence (<0.35), or exceeded azimuth residual threshold."
                .to_owned(),
            evidence: ev,
        });
    }

    let closed_loops_early = metrics
        .get("num_closed_loops")
        .or_else(|| metrics.get("closed_loop_count"))
        .or_else(|| metrics.get("triangle_closure_count"))
        .and_then(Value::as_u64);
    let zero_redundancy_early = metrics
        .get("network_zero_redundancy")
        .or_else(|| metrics.get("nearest_neighbor_only"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let no_closed_loops = closed_loops_early == Some(0) || zero_redundancy_early;

    // --- 3. Phase Unwrapping Connectivity ---
    let unwrap_obj = metrics.get("unwrap_qc").unwrap_or(metrics);
    let num_components = unwrap_obj
        .get("num_components")
        .or_else(|| unwrap_obj.get("connected_components"))
        .and_then(Value::as_u64);
    let warnings_fallback = has_warning_substring(metrics, "MCF_FALLBACK_TO_QGFF");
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
        if no_closed_loops {
            param_suggestions.push(QcParamSuggestion {
                key: "unwrapErrorMethod".to_owned(),
                suggested_value: json!("bridging"),
                rationale: "Use bridging (phase_closure disabled because the interferogram network has zero closed loops) to resolve 2pi jumps across disconnected components.".to_owned(),
            });
        } else {
            param_suggestions.push(QcParamSuggestion {
                key: "unwrapErrorMethod".to_owned(),
                suggested_value: json!("bridging_phase_closure"),
                rationale: "Enable bridging + phase closure to resolve 2pi jumps across disconnected components.".to_owned(),
            });
        }
    }

    // --- 4. Tropospheric Stratification / DEM Correlation ---
    let nested_dem_corr = metrics.get("dem_correlation");
    let tropo_corr = metrics
        .get("dem_corr_no")
        .or_else(|| nested_dem_corr.and_then(|d| d.get("no")))
        .or_else(|| metrics.get("tropo_elev_corr"))
        .or_else(|| metrics.get("tropo_elev_corr_before"))
        .and_then(Value::as_f64);
    let tropo_corr_after = metrics
        .get("dem_corr_corrected")
        .or_else(|| nested_dem_corr.and_then(|d| d.get("corrected")))
        .or_else(|| metrics.get("tropo_elev_corr_after"))
        .and_then(Value::as_f64);
    // Prefer observed on-disk mode_quality.json `corrected_mode` (when != "unknown") over
    // recipe default `tropo_method`; never fall back to `base_mode` (always "no" in Contract v2).
    let observed_corrected_mode = metrics
        .get("corrected_mode")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "unknown");
    let tropo_method = observed_corrected_mode
        .or_else(|| {
            metrics
                .get("tropo_method")
                .or_else(|| metrics.get("tropoMethod"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "no".to_owned());
    let preset_id = metrics
        .get("study_area_preset_id")
        .or_else(|| metrics.get("preset_id"))
        .or_else(|| metrics.get("studyAreaPresetId"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    if tropo_method == "no" && tropo_corr.is_some_and(|r| r.is_finite() && r.abs() >= 0.45) {
        let r = tropo_corr.unwrap_or(0.0);
        let mut ev = Map::new();
        ev.insert("dem_corr_no".to_owned(), json!(r));
        if let Some(after) = tropo_corr_after {
            ev.insert("dem_corr_corrected".to_owned(), json!(after));
        }
        findings.push(QcFinding {
            code: "INSAR_TROPO_ELEVATION_CORR_HIGH".to_owned(),
            severity: "RISK".to_owned(),
            summary: format!(
                "Strong elevation-correlated tropospheric delay (r = {r:.3}) detected while tropoMethod=no."
            ),
            evidence: ev,
        });
        let use_pyaps_instead = matches!(
            preset_id.as_deref(),
            Some("urban_subsidence" | "volcanic_deformation")
        );
        param_suggestions.push(QcParamSuggestion {
            key: "tropoMethod".to_owned(),
            suggested_value: json!(if use_pyaps_instead {
                "pyaps"
            } else {
                "height_correlation"
            }),
            rationale: if use_pyaps_instead {
                format!(
                    "Use PyAPS/ERA5 weather-model tropospheric correction (|r|={:.3} >= 0.45); empirical height_correlation is forbidden for this study area.",
                    r.abs()
                )
            } else {
                format!(
                    "Apply linear height_correlation removal to reduce stratified delay correlation (|r|={:.3} >= 0.45).",
                    r.abs()
                )
            },
        });
    }

    // --- 5. Cross-Subswath Seam Quality (Phase 3A) ---
    let merge_obj = metrics.get("subswath_merge_qc");
    let seam_residual_warn = has_warning_substring(metrics, "SUBSWATH_SEAM_RESIDUAL_HIGH")
        || merge_obj.is_some_and(|m| has_warning_substring(m, "SUBSWATH_SEAM_RESIDUAL_HIGH"));
    if seam_residual_warn {
        let mut ev = Map::new();
        if let Some(seams) = merge_obj.and_then(|m| m.get("seams")) {
            ev.insert("seams".to_owned(), seams.clone());
        }
        findings.push(QcFinding {
            code: "INSAR_SUBSWATH_SEAM_RESIDUAL_HIGH".to_owned(),
            severity: "WARN".to_owned(),
            summary: "Cross-subswath seam residual exceeded the warning threshold after pure integer-cycle alignment; inspect overlap coherence or unwrapping reference consistency."
                .to_owned(),
            evidence: ev,
        });
    }
    let seam_low_coh_warn = has_warning_substring(metrics, "SUBSWATH_LOW_OVERLAP_COHERENCE")
        || merge_obj.is_some_and(|m| has_warning_substring(m, "SUBSWATH_LOW_OVERLAP_COHERENCE"));
    if seam_low_coh_warn {
        let mut ev = Map::new();
        if let Some(seams) = merge_obj.and_then(|m| m.get("seams")) {
            ev.insert("seams".to_owned(), seams.clone());
        }
        findings.push(QcFinding {
            code: "INSAR_SUBSWATH_LOW_OVERLAP_COHERENCE".to_owned(),
            severity: "WARN".to_owned(),
            summary: "Insufficient high-coherence primary-component pixels found in the cross-subswath overlap zone; integer-cycle alignment may be unreliable."
                .to_owned(),
            evidence: ev,
        });
    }
    let post_merge_rmse = merge_obj
        .and_then(|m| m.get("post_merge_rewrapped_rmse_rad"))
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite());
    let post_merge_rmse_warn = has_warning_substring(metrics, "SUBSWATH_POST_MERGE_RMSE_HIGH")
        || merge_obj.is_some_and(|m| has_warning_substring(m, "SUBSWATH_POST_MERGE_RMSE_HIGH"))
        || post_merge_rmse.is_some_and(|v| v > 0.35);
    if post_merge_rmse_warn {
        let mut ev = Map::new();
        if let Some(v) = post_merge_rmse {
            ev.insert("post_merge_rewrapped_rmse_rad".to_owned(), json!(v));
        }
        findings.push(QcFinding {
            code: "INSAR_SUBSWATH_POST_MERGE_RMSE_HIGH".to_owned(),
            severity: "WARN".to_owned(),
            summary: "Post-merge WGS84 primary re-wrapped phase RMSE exceeded 0.35 rad; verify seam integer-cycle alignment, geocoding interpolation, or feather blending."
                .to_owned(),
            evidence: ev,
        });
    }

    // --- 6. Multi-Subswath Local SBAS Stack Seam Quality (Phase 4A) ---
    let stack_max_seam = metrics
        .get("max_seam_residual_rad")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite());
    if has_warning_substring(metrics, "SBAS_STACK_SEAM_RESIDUAL_HIGH")
        || stack_max_seam.is_some_and(|v| v > 0.35)
    {
        let mut ev = Map::new();
        if let Some(v) = stack_max_seam {
            ev.insert("max_seam_residual_rad".to_owned(), json!(v));
        }
        findings.push(QcFinding {
            code: "INSAR_SBAS_STACK_SEAM_RESIDUAL_HIGH".to_owned(),
            severity: "WARN".to_owned(),
            summary: "Multi-subswath SBAS stack max seam residual exceeded 0.35 rad; inspect long-baseline pair overlap coherence or tighten max_temporal_baseline_days / k_nearest."
                .to_owned(),
            evidence: ev,
        });
    }
    let stack_low_ov = metrics
        .get("low_overlap_warning_pairs")
        .and_then(|v| v.as_u64());
    if has_warning_substring(metrics, "SBAS_STACK_LOW_OVERLAP_PAIRS")
        || stack_low_ov.is_some_and(|n| n > 0)
    {
        let mut ev = Map::new();
        if let Some(n) = stack_low_ov {
            ev.insert("low_overlap_warning_pairs".to_owned(), json!(n));
        }
        findings.push(QcFinding {
            code: "INSAR_SBAS_STACK_LOW_OVERLAP_PAIRS".to_owned(),
            severity: "WARN".to_owned(),
            summary: "One or more SBAS pairs have insufficient high-coherence pixels in the cross-subswath overlap zone; inspect burst geometry or increase multilooking."
                .to_owned(),
            evidence: ev,
        });
    }
    let stack_max_rmse = metrics
        .get("max_post_merge_rewrap_rmse_rad")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite());
    if has_warning_substring(metrics, "SBAS_STACK_POST_MERGE_RMSE_HIGH")
        || stack_max_rmse.is_some_and(|v| v > 0.35)
    {
        let mut ev = Map::new();
        if let Some(v) = stack_max_rmse {
            ev.insert("max_post_merge_rewrap_rmse_rad".to_owned(), json!(v));
        }
        findings.push(QcFinding {
            code: "INSAR_SBAS_STACK_POST_MERGE_RMSE_HIGH".to_owned(),
            severity: "WARN".to_owned(),
            summary: "Multi-subswath SBAS stack max post-merge re-wrapped phase RMSE exceeded 0.35 rad; consider switching seam_blend_mode to midline_hard_cut or checking pair unwrapping consistency."
                .to_owned(),
            evidence: ev,
        });
    }

    // --- 7. Urban Subsidence: Empirical height_correlation Forbidden ---
    if preset_id.as_deref() == Some("urban_subsidence") && tropo_method == "height_correlation" {
        let mut ev = Map::new();
        ev.insert("study_area_preset_id".to_owned(), json!("urban_subsidence"));
        ev.insert("tropo_method".to_owned(), json!("height_correlation"));
        findings.push(QcFinding {
            code: "INSAR_URBAN_TROPO_HEIGHT_CORR_FORBIDDEN".to_owned(),
            severity: "RISK".to_owned(),
            summary: "Empirical height_correlation tropospheric correction is forbidden for flat urban subsidence basins because low topographic relief causes collinearity and absorbs real subsidence."
                .to_owned(),
            evidence: ev,
        });
        param_suggestions.push(QcParamSuggestion {
            key: "tropoMethod".to_owned(),
            suggested_value: json!("pyaps"),
            rationale: "Switch from height_correlation to PyAPS (ERA5) weather-model tropospheric correction for flat alluvial/urban basins."
                .to_owned(),
        });
    }

    // --- 8. Volcanic Deformation: Empirical height_correlation Forbidden ---
    if preset_id.as_deref() == Some("volcanic_deformation") && tropo_method == "height_correlation"
    {
        let mut ev = Map::new();
        ev.insert(
            "study_area_preset_id".to_owned(),
            json!("volcanic_deformation"),
        );
        ev.insert("tropo_method".to_owned(), json!("height_correlation"));
        findings.push(QcFinding {
            code: "INSAR_VOLCANO_TROPO_HEIGHT_CORR_FORBIDDEN".to_owned(),
            severity: "RISK".to_owned(),
            summary: "Empirical height_correlation tropospheric correction is forbidden on volcanic edifices because summit inflation/deflation correlates with elevation and gets removed as stratified delay."
                .to_owned(),
            evidence: ev,
        });
        param_suggestions.push(QcParamSuggestion {
            key: "tropoMethod".to_owned(),
            suggested_value: json!("pyaps"),
            rationale: "Use PyAPS (ERA5) weather-model tropospheric correction to preserve real elevation-correlated magmatic edifice deformation."
                .to_owned(),
        });
    }

    // --- 9 & 10. Coseismic & Permafrost: Global Deramp Forbidden ---
    let deramp_val = metrics
        .get("deramp")
        .or_else(|| metrics.get("deramp_method"))
        .or_else(|| metrics.get("derampMethod"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(ref deramp) = deramp_val {
        if deramp != "no" {
            if preset_id.as_deref() == Some("earthquake_co_postseismic") {
                let mut ev = Map::new();
                ev.insert(
                    "study_area_preset_id".to_owned(),
                    json!("earthquake_co_postseismic"),
                );
                ev.insert("deramp".to_owned(), json!(deramp));
                findings.push(QcFinding {
                    code: "INSAR_COSEISMIC_DERAMP_FORBIDDEN".to_owned(),
                    severity: "RISK".to_owned(),
                    summary: format!(
                        "Global deramp='{deramp}' is forbidden for co/postseismic deformation because polynomial ramp removal strips long-wavelength far-field tectonic displacements."
                    ),
                    evidence: ev,
                });
                param_suggestions.push(QcParamSuggestion {
                    key: "deramp".to_owned(),
                    suggested_value: json!("no"),
                    rationale: "Disable global deramp to preserve long-wavelength coseismic and postseismic far-field deformation."
                        .to_owned(),
                });
            } else if preset_id.as_deref() == Some("permafrost_seasonal_freeze_thaw") {
                let mut ev = Map::new();
                ev.insert(
                    "study_area_preset_id".to_owned(),
                    json!("permafrost_seasonal_freeze_thaw"),
                );
                ev.insert("deramp".to_owned(), json!(deramp));
                findings.push(QcFinding {
                    code: "INSAR_PERMAFROST_DERAMP_FORBIDDEN".to_owned(),
                    severity: "WARN".to_owned(),
                    summary: format!(
                        "Global deramp='{deramp}' is discouraged for permafrost freeze-thaw studies because basin-wide seasonal heave/subsidence mimics a regional phase ramp."
                    ),
                    evidence: ev,
                });
                param_suggestions.push(QcParamSuggestion {
                    key: "deramp".to_owned(),
                    suggested_value: json!("no"),
                    rationale: "Disable global deramp to avoid erasing basin-scale seasonal permafrost freeze-thaw displacement."
                        .to_owned(),
                });
            }
        }
    }

    // --- 11. Wavelength-Aware Phase Gradient Limit (POT Required) ---
    let max_gradient_cm_per_px = metrics
        .get("max_phase_gradient_cm_per_px")
        .or_else(|| metrics.get("max_deformation_gradient_cm_per_px"))
        .or_else(|| metrics.get("gradient_cm_per_px"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let sensor_band_raw = metrics
        .get("sensor_band")
        .or_else(|| metrics.get("sensorBand"))
        .or_else(|| metrics.get("band"))
        .or_else(|| metrics.get("sensor"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let radar_wavelength_m = metrics
        .get("radar_wavelength_m")
        .or_else(|| metrics.get("wavelength_m"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);
    let is_l_band = sensor_band_raw.as_deref().is_some_and(|s| {
        s == "l"
            || s.contains("l-band")
            || s.contains("l_band")
            || s.contains("nisar")
            || s.contains("alos")
    }) || radar_wavelength_m.is_some_and(|w| w >= 0.15);
    let gradient_limit_cm_per_px = if is_l_band {
        L_BAND_MAX_GRADIENT_CM_PER_PX
    } else {
        C_BAND_MAX_GRADIENT_CM_PER_PX
    };
    if let Some(grad) = max_gradient_cm_per_px {
        let abs_grad = grad.abs();
        if abs_grad > gradient_limit_cm_per_px {
            let band_label = if is_l_band { "L-band" } else { "C-band" };
            let mut ev = Map::new();
            ev.insert("max_phase_gradient_cm_per_px".to_owned(), json!(grad));
            ev.insert("abs_phase_gradient_cm_per_px".to_owned(), json!(abs_grad));
            ev.insert(
                "phase_gradient_limit_cm_per_px".to_owned(),
                json!(gradient_limit_cm_per_px),
            );
            ev.insert("sensor_band".to_owned(), json!(band_label));
            findings.push(QcFinding {
                code: "INSAR_GRADIENT_EXCEEDS_PHASE_LIMIT_POT_REQUIRED".to_owned(),
                severity: "RISK".to_owned(),
                summary: format!(
                    "Observed deformation gradient ({grad:.2} cm/px, |grad| = {abs_grad:.2} cm/px) exceeds the {band_label} theoretical phase-unwrapping Nyquist limit ({gradient_limit_cm_per_px:.2} cm/px, lambda/4); interferometric phase will alias and Pixel Offset Tracking (POT) is required."
                ),
                evidence: ev,
            });
            param_suggestions.push(QcParamSuggestion {
                key: "processingMode".to_owned(),
                suggested_value: json!("pixel_offset_tracking"),
                rationale: format!(
                    "Switch to amplitude Pixel Offset Tracking (POT) or L-band SAR when |gradient| ({abs_grad:.2} cm/px) exceeds {band_label} lambda/4 ({gradient_limit_cm_per_px:.2} cm/px)."
                ),
            });
        }
    }

    // --- 12. >= 70 m GUNW Connected-Component Area Scaling Guard ---
    let posting_m = metrics
        .get("posting_m")
        .or_else(|| metrics.get("postingM"))
        .or_else(|| metrics.get("pixel_spacing_m"))
        .or_else(|| metrics.get("resolution_m"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);
    let product_type_raw = metrics
        .get("product_type")
        .or_else(|| metrics.get("productType"))
        .or_else(|| metrics.get("source_product"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let is_gunw_coarse = posting_m.is_some_and(|p| p >= 70.0)
        || (product_type_raw
            .as_deref()
            .is_some_and(|s| s.contains("gunw"))
            && posting_m.is_none_or(|p| p >= 70.0));
    let conn_comp_min_area = metrics
        .get("unwrap_conn_comp_min_area")
        .or_else(|| metrics.get("unwrapConnCompMinArea"))
        .or_else(|| metrics.get("conn_comp_min_area"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let suggested_area: u64 = match preset_id.as_deref() {
        Some("urban_subsidence" | "earthquake_co_postseismic") => 400,
        Some("alpine_vegetated_landslide" | "mining_large_gradient_collapse") => 150,
        _ => 250,
    };
    let area_warn_floor = (suggested_area as f64) * 2.0;
    if is_gunw_coarse && conn_comp_min_area.is_some_and(|area| area >= area_warn_floor) {
        let area = conn_comp_min_area.unwrap_or(0.0);
        let posting_label = posting_m
            .map(|p| format!("{p:.0} m"))
            .unwrap_or_else(|| "80 m".to_owned());
        let mut ev = Map::new();
        ev.insert("unwrap_conn_comp_min_area".to_owned(), json!(area));
        ev.insert("warn_floor_px".to_owned(), json!(area_warn_floor));
        if let Some(p) = posting_m {
            ev.insert("posting_m".to_owned(), json!(p));
        }
        if let Some(ref pt) = product_type_raw {
            ev.insert("product_type".to_owned(), json!(pt));
        }
        findings.push(QcFinding {
            code: "INSAR_UNWRAP_CONN_COMP_AREA_SCALING_WARN".to_owned(),
            severity: "WARN".to_owned(),
            summary: format!(
                "unwrap_conn_comp_min_area ({area:.0} px) is sized for 40 m products but applied to a {posting_label} GUNW grid (~4x pixel area), risking over-masking valid deformation patches."
            ),
            evidence: ev,
        });
        param_suggestions.push(QcParamSuggestion {
            key: "unwrapConnCompMinArea".to_owned(),
            suggested_value: json!(suggested_area),
            rationale: format!(
                "Scale connected-component minimum area down for {posting_label} GUNW posting (recommended: {suggested_area} px)."
            ),
        });
    }

    // --- 13. NISAR GUNW Zero-Redundancy temporalCoherence == 1.0 Trap ---
    let is_aria_c_band = product_type_raw
        .as_deref()
        .is_some_and(|s| s.contains("aria") || s.contains("s1"));
    let is_nisar_gunw = !is_aria_c_band
        && (product_type_raw
            .as_deref()
            .is_some_and(|s| s.contains("nisar") || s.contains("gunw"))
            || sensor_band_raw
                .as_deref()
                .is_some_and(|s| s.contains("nisar")));
    let pair_count = metrics
        .get("pair_count")
        .or_else(|| metrics.get("num_ifgs"))
        .or_else(|| metrics.get("num_pairs"))
        .and_then(Value::as_u64);
    let is_multi_pair_sbas = pair_count.unwrap_or(2) >= 2;
    let closed_loops = closed_loops_early;
    let zero_redundancy_flag = zero_redundancy_early;
    let temp_coh_all_ones = metrics
        .get("temporal_coherence_all_ones")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let temp_coh_median = metrics
        .get("temporal_coherence_median")
        .or_else(|| metrics.get("median_temporal_coherence"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let zero_redundancy_trap = is_multi_pair_sbas
        && !is_aria_c_band
        && (is_nisar_gunw || is_l_band)
        && (closed_loops == Some(0)
            || zero_redundancy_flag
            || temp_coh_all_ones
            || (is_nisar_gunw && temp_coh_median.is_some_and(|c| c >= 0.999)));
    if zero_redundancy_trap {
        let stack_label = if is_nisar_gunw {
            "NISAR GUNW"
        } else {
            "L-band SBAS"
        };
        let mut ev = Map::new();
        if let Some(n) = closed_loops {
            ev.insert("num_closed_loops".to_owned(), json!(n));
        }
        if let Some(p) = pair_count {
            ev.insert("pair_count".to_owned(), json!(p));
        }
        if zero_redundancy_flag {
            ev.insert("network_zero_redundancy".to_owned(), json!(true));
        }
        if temp_coh_all_ones {
            ev.insert("temporal_coherence_all_ones".to_owned(), json!(true));
        }
        if let Some(c) = temp_coh_median {
            ev.insert("temporal_coherence_median".to_owned(), json!(c));
        }
        findings.push(QcFinding {
            code: "INSAR_NISAR_GUNW_ZERO_REDUNDANCY_TEMP_COH_TRAP".to_owned(),
            severity: "WARN".to_owned(),
            summary: format!(
                "{stack_label} network has zero closed-loop redundancy (nearest-neighbor chain), causing temporalCoherence to saturate at 1.0 everywhere and lose masking power."
            ),
            evidence: ev,
        });
        param_suggestions.push(QcParamSuggestion {
            key: "inversionMaskDataset".to_owned(),
            suggested_value: json!("coherence"),
            rationale: format!(
                "Use valid ifgramStack.h5 dataset 'coherence' (>= 0.2) during invert_network instead of temporalCoherence on zero-redundancy {stack_label} stacks, and apply post-inversion masking with generate_mask.py avgSpatialCoh.h5 -m 0.2."
            ),
        });
        param_suggestions.push(QcParamSuggestion {
            key: "inversionMaskThreshold".to_owned(),
            suggested_value: json!(0.2),
            rationale: format!(
                "Set per-IFG coherence mask floor to 0.2 for zero-redundancy {stack_label} stacks (complemented by post-inversion avgSpatialCoh >= 0.2)."
            ),
        });
        param_suggestions.push(QcParamSuggestion {
            key: "postInversionSpatialCohMask".to_owned(),
            suggested_value: json!("avgSpatialCoh >= 0.2"),
            rationale: "After inversion, mask noisy pixels via `generate_mask.py avgSpatialCoh.h5 -m 0.2 --ro` instead of temporalCoherence (which saturates at 1.0 with zero closed loops)."
                .to_owned(),
        });
        if !param_suggestions
            .iter()
            .any(|s| s.key == "unwrapErrorMethod" && s.suggested_value == json!("bridging"))
        {
            param_suggestions.push(QcParamSuggestion {
                key: "unwrapErrorMethod".to_owned(),
                suggested_value: json!("bridging"),
                rationale: "Disable phase_closure (which requires closed interferogram triangles) and use bridging or no unwrap-error correction."
                    .to_owned(),
            });
        }
    }

    // --- 14. Phase Closure Fading-Signal Bias Guard (COMET-LiCSBAS) ---
    let avg_phase_bias_rad = metrics
        .get("avg_phase_bias_rad")
        .or_else(|| metrics.get("phase_closure_bias_rad"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    if let Some(bias) = avg_phase_bias_rad {
        if bias.abs() > 1.0 {
            let mut ev = Map::new();
            ev.insert("avg_phase_bias_rad".to_owned(), json!(bias));
            findings.push(QcFinding {
                code: "INSAR_PHASE_CLOSURE_BIAS_WARN".to_owned(),
                severity: "WARN".to_owned(),
                summary: format!(
                    "Mean phase-closure bias ({bias:.2} rad, |bias| > 1.0 rad) indicates systematic non-zero loop closure (fading signal from soil moisture or permafrost freeze-thaw)."
                ),
                evidence: ev,
            });
            param_suggestions.push(QcParamSuggestion {
                key: "minTemporalBaselineDays".to_owned(),
                suggested_value: json!(24),
                rationale: "Drop very short temporal-baseline pairs or inspect multi-looked loop closures to mitigate fading-signal phase bias."
                    .to_owned(),
            });
        }
    }

    // --- 15. Sentinel-1 TOPS Burst Azimuth Timing Synchronization (PHY-SAR-005) ---
    let s1_preflight_obj = metrics.get("s1_stack_preflight");
    let burst_delta_ms = metrics
        .get("burst_start_delta_ms")
        .or_else(|| metrics.get("max_burst_start_delta_ms"))
        .or_else(|| s1_preflight_obj.and_then(|p| p.get("max_burst_start_delta_ms")))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    if let Some(dt_ms) = burst_delta_ms {
        let sync_guard = evaluate_sar_preflight_metrics(
            &[SarSceneMeta {
                scene_id: "s1_stack_burst_sync".to_owned(),
                burst_start_delta_ms: Some(dt_ms),
                ..SarSceneMeta::default()
            }],
            true,
        );
        if sync_guard
            .findings
            .iter()
            .any(|f| f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Block)
        {
            let mut ev = Map::new();
            ev.insert("rule_id".to_owned(), json!("PHY-SAR-005"));
            ev.insert("burst_start_delta_ms".to_owned(), json!(dt_ms));
            ev.insert("threshold_ms".to_owned(), json!(5.0));
            findings.push(QcFinding {
                code: "INSAR_TOPS_BURST_SYNC_MISMATCH".to_owned(),
                severity: "RISK".to_owned(),
                summary: format!(
                    "TOPS burst azimuth timing synchronization mismatch detected (|delta_t_burst| = {:.2} ms >= 5.0 ms; PHY-SAR-005).",
                    dt_ms.abs()
                ),
                evidence: ev,
            });
            param_suggestions.push(QcParamSuggestion {
                key: "maxBurstStartDeltaMs".to_owned(),
                suggested_value: json!(5.0),
                rationale: "Drop unsynchronized TOPS burst pairs with |delta_t_burst| >= 5.0 ms before download or interferogram formation."
                    .to_owned(),
            });
        }
    }

    // --- 16. Wrapped Phase Triplet Closure QC (PHY-SAR-005) ---
    let closure_obj = metrics.get("phase_closure_qc").unwrap_or(metrics);
    let closure_median = closure_obj
        .get("phase_closure_median_rad")
        .or_else(|| metrics.get("phase_closure_median_rad"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let closure_max_triplet = closure_obj
        .get("max_triplet_closure_median_rad")
        .or_else(|| metrics.get("max_triplet_closure_median_rad"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());
    let closure_valid_pixels = closure_obj
        .get("phase_closure_valid_pixels")
        .or_else(|| metrics.get("phase_closure_valid_pixels"))
        .and_then(Value::as_u64)
        .map(|v| usize::try_from(v).unwrap_or(usize::MAX));
    let triplets_evaluated = closure_obj
        .get("triplets_evaluated")
        .or_else(|| metrics.get("triplets_evaluated"))
        .and_then(Value::as_u64);
    let worst_triplets = closure_obj
        .get("worst_triplets")
        .or_else(|| metrics.get("worst_triplets"))
        .and_then(Value::as_array);
    let bad_pair_rankings = closure_obj
        .get("bad_pair_rankings")
        .or_else(|| metrics.get("bad_pair_rankings"))
        .and_then(Value::as_array);

    let mut closure_scenes: Vec<SarSceneMeta> = Vec::new();
    let mut has_2pi_unwrapped_anomaly = false;
    let mut max_worst_triplet_rad: Option<f64> = None;
    let stack_vp_for_guard = match closure_valid_pixels {
        Some(vp) => Some(vp),
        None if triplets_evaluated == Some(0) => Some(0),
        None => None,
    };
    if let Some(med) = closure_median {
        closure_scenes.push(SarSceneMeta {
            scene_id: "stack_phase_closure".to_owned(),
            phase_closure_median_rad: Some(med),
            phase_closure_valid_pixels: stack_vp_for_guard,
            ..SarSceneMeta::default()
        });
    }
    if worst_triplets.is_none_or(Vec::is_empty) {
        if let Some(max_med) = closure_max_triplet {
            closure_scenes.push(SarSceneMeta {
                scene_id: "stack_max_triplet_closure".to_owned(),
                phase_closure_median_rad: Some(max_med),
                phase_closure_valid_pixels: stack_vp_for_guard,
                ..SarSceneMeta::default()
            });
        }
    }
    if let Some(triplets) = worst_triplets {
        for (idx, tr) in triplets.iter().enumerate() {
            let tr_valid_px = tr
                .get("valid_pixels")
                .and_then(Value::as_u64)
                .map(|v| usize::try_from(v).unwrap_or(usize::MAX));
            let tr_med = tr
                .get("median_abs_closure_rad")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite());
            let tr_2pi_ratio = tr
                .get("unwrapped_2pi_error_ratio")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite());
            if tr_valid_px.is_some_and(|vp| vp > 100) && tr_2pi_ratio.is_some_and(|r| r > 0.05) {
                has_2pi_unwrapped_anomaly = true;
            }
            if let Some(med) = tr_med {
                if tr_valid_px.unwrap_or(200) > 100 {
                    max_worst_triplet_rad =
                        Some(max_worst_triplet_rad.map_or(med.abs(), |cur| cur.max(med.abs())));
                }
                let scene_label = tr
                    .get("epochs")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("_")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("triplet_{idx}"));
                closure_scenes.push(SarSceneMeta {
                    scene_id: scene_label,
                    phase_closure_median_rad: Some(med),
                    phase_closure_valid_pixels: tr_valid_px,
                    ..SarSceneMeta::default()
                });
            }
        }
    }
    if !closure_scenes.is_empty() || has_2pi_unwrapped_anomaly {
        let closure_guard = evaluate_sar_preflight_metrics(&closure_scenes, true);
        let phy_sar_005_warn = closure_guard
            .findings
            .iter()
            .any(|f| f.rule_id == "PHY-SAR-005");
        if phy_sar_005_warn || has_2pi_unwrapped_anomaly {
            let effective_rad = closure_max_triplet
                .or(max_worst_triplet_rad)
                .or(closure_median)
                .unwrap_or(0.0);
            let top_bad_pair = bad_pair_rankings
                .and_then(|arr| arr.first())
                .and_then(|entry| entry.get("pair_id"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mut ev = Map::new();
            ev.insert("rule_id".to_owned(), json!("PHY-SAR-005"));
            if let Some(med) = closure_median {
                ev.insert("phase_closure_median_rad".to_owned(), json!(med));
            }
            if let Some(max_med) = closure_max_triplet {
                ev.insert("max_triplet_closure_median_rad".to_owned(), json!(max_med));
            }
            if let Some(vp) = closure_valid_pixels {
                ev.insert("phase_closure_valid_pixels".to_owned(), json!(vp));
            }
            if let Some(te) = triplets_evaluated {
                ev.insert("triplets_evaluated".to_owned(), json!(te));
            }
            if has_2pi_unwrapped_anomaly {
                ev.insert("unwrapped_2pi_anomaly".to_owned(), json!(true));
            }
            if let Some(ref bp) = top_bad_pair {
                ev.insert("top_bad_pair".to_owned(), json!(bp));
            }
            if let Some(rankings) = bad_pair_rankings {
                if !rankings.is_empty() {
                    ev.insert(
                        "bad_pair_rankings".to_owned(),
                        Value::Array(rankings.iter().take(5).cloned().collect()),
                    );
                }
            }
            let severity = if effective_rad > 1.0 || has_2pi_unwrapped_anomaly {
                "RISK"
            } else {
                "WARN"
            };
            let pair_note = top_bad_pair
                .as_deref()
                .map(|p| format!(" Top suspect pair: {p}."))
                .unwrap_or_default();
            let summary = if has_2pi_unwrapped_anomaly && !phy_sar_005_warn {
                format!(
                    "Unwrapped 2*pi phase triplet closure anomaly detected before SBAS inversion (PHY-SAR-005).{pair_note}"
                )
            } else {
                format!(
                    "Elevated wrapped phase triplet closure residual detected before SBAS inversion (max triplet median = {:.3} rad > 0.50 rad; PHY-SAR-005).{pair_note}",
                    effective_rad.abs()
                )
            };
            findings.push(QcFinding {
                code: "INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY".to_owned(),
                severity: severity.to_owned(),
                summary,
                evidence: ev,
            });
            if let Some(bp) = top_bad_pair {
                param_suggestions.push(QcParamSuggestion {
                    key: "dropInterferogramPairs".to_owned(),
                    suggested_value: json!([bp]),
                    rationale: "Inspect or drop the highest-ranked pair participating in high-closure triplets before SBAS inversion."
                        .to_owned(),
                });
            }
            if !no_closed_loops
                && !param_suggestions
                    .iter()
                    .any(|s| s.key == "unwrapErrorMethod")
            {
                param_suggestions.push(QcParamSuggestion {
                    key: "unwrapErrorMethod".to_owned(),
                    suggested_value: json!("bridging_phase_closure"),
                    rationale: "Enable bridging_phase_closure to resolve unwrapping/closure inconsistencies across closed interferogram triplets."
                        .to_owned(),
                });
            }
        }
    }

    // --- 17. MintPy Mode Quality Verdict & Pipeline Run Error Summary ---
    if let Some(mq_status_raw) = metrics.get("mode_quality_status").and_then(Value::as_str) {
        let mq_status = mq_status_raw.trim().to_ascii_uppercase();
        if matches!(mq_status.as_str(), "RISK" | "FAIL" | "WARN") {
            let mut ev = Map::new();
            ev.insert("mode_quality_status".to_owned(), json!(mq_status));
            if let Some(cm) = metrics.get("corrected_mode").and_then(Value::as_str) {
                ev.insert("corrected_mode".to_owned(), json!(cm));
            }
            if let Some(mq_metrics) = metrics
                .get("mode_quality_metrics")
                .and_then(Value::as_object)
            {
                ev.insert(
                    "mode_quality_metrics".to_owned(),
                    Value::Object(mq_metrics.clone()),
                );
            }
            let reasons_text: Vec<String> = metrics
                .get("mode_quality_reasons")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .take(6)
                        .filter_map(|r| {
                            let code = r.get("code").and_then(Value::as_str).unwrap_or("");
                            let msg = r.get("message").and_then(Value::as_str).unwrap_or("");
                            if !code.is_empty() && !msg.is_empty() {
                                Some(format!("{code}: {msg}"))
                            } else if !msg.is_empty() {
                                Some(msg.to_owned())
                            } else if !code.is_empty() {
                                Some(code.to_owned())
                            } else {
                                None
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !reasons_text.is_empty() {
                ev.insert("reasons".to_owned(), json!(reasons_text));
            }
            let severity = if mq_status == "WARN" { "WARN" } else { "RISK" };
            let detail = if reasons_text.is_empty() {
                String::new()
            } else {
                format!(" Reasons: {}.", reasons_text.join("; "))
            };
            findings.push(QcFinding {
                code: "INSAR_MODE_QUALITY_VERDICT".to_owned(),
                severity: severity.to_owned(),
                summary: format!(
                    "MintPy post-inversion quality gate reported status {mq_status}.{detail}"
                ),
                evidence: ev,
            });
        }
    }

    if let Some(err_summary) = metrics
        .get("run_error_summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut ev = Map::new();
        ev.insert("run_error_summary".to_owned(), json!(err_summary));
        if let Some(state) = metrics.get("pipeline_state").and_then(Value::as_str) {
            ev.insert("pipeline_state".to_owned(), json!(state));
        }
        findings.push(QcFinding {
            code: "INSAR_PIPELINE_RUN_ERROR".to_owned(),
            severity: "RISK".to_owned(),
            summary: format!("MintPy pipeline run recorded an error: {err_summary}"),
            evidence: ev,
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

const MAX_INSPECT_FILE_BYTES: u64 = 1_048_576;

fn is_safe_inspect_dir(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false)
}

fn read_safe_inspect_file(p: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(p).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_INSPECT_FILE_BYTES {
        return None;
    }
    fs::read_to_string(p).ok()
}

fn push_unique_warning(merged_metrics: &mut Map<String, Value>, warning: String) {
    let trimmed = warning.trim();
    if trimmed.is_empty() {
        return;
    }
    let arr = merged_metrics
        .entry("warnings".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(vec) = arr.as_array_mut() {
        let val = Value::String(trimmed.to_owned());
        if !vec.contains(&val) {
            vec.push(val);
        }
    }
}

fn project_phase_closure_qc(val: &Value) -> Option<Value> {
    let obj = val.as_object()?;
    let mut out = Map::new();
    for key in [
        "phase_closure_median_rad",
        "max_triplet_closure_median_rad",
        "avg_phase_bias_rad",
        "phase_closure_bias_rad",
        "unwrapped_2pi_error_ratio",
    ] {
        if let Some(n) = obj
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        {
            out.insert(key.to_owned(), json!(n));
        }
    }
    for key in ["phase_closure_valid_pixels", "triplets_evaluated"] {
        if let Some(n) = obj.get(key).and_then(Value::as_u64) {
            out.insert(key.to_owned(), json!(n));
        }
    }
    if let Some(triplets) = obj.get("worst_triplets").and_then(Value::as_array) {
        let mut projected = Vec::new();
        for tr in triplets.iter().take(8) {
            let Some(tr_obj) = tr.as_object() else {
                continue;
            };
            let mut item = Map::new();
            for arr_key in ["epochs", "pairs"] {
                if let Some(arr) = tr_obj.get(arr_key).and_then(Value::as_array) {
                    let clean: Vec<Value> = arr
                        .iter()
                        .take(4)
                        .filter_map(Value::as_str)
                        .filter(|s| {
                            !s.is_empty()
                                && s.len() <= 64
                                && s.chars()
                                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                        })
                        .map(|s| json!(s))
                        .collect();
                    if !clean.is_empty() {
                        item.insert(arr_key.to_owned(), Value::Array(clean));
                    }
                }
            }
            for f_key in ["median_abs_closure_rad", "unwrapped_2pi_error_ratio"] {
                if let Some(n) = tr_obj
                    .get(f_key)
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                {
                    item.insert(f_key.to_owned(), json!(n));
                }
            }
            if let Some(vp) = tr_obj.get("valid_pixels").and_then(Value::as_u64) {
                item.insert("valid_pixels".to_owned(), json!(vp));
            }
            if let Some(ex) = tr_obj.get("exceeds_threshold").and_then(Value::as_bool) {
                item.insert("exceeds_threshold".to_owned(), json!(ex));
            }
            if !item.is_empty() {
                projected.push(Value::Object(item));
            }
        }
        if !projected.is_empty() {
            out.insert("worst_triplets".to_owned(), Value::Array(projected));
        }
    }
    if let Some(rankings) = obj.get("bad_pair_rankings").and_then(Value::as_array) {
        let mut projected = Vec::new();
        for rk in rankings.iter().take(8) {
            let Some(rk_obj) = rk.as_object() else {
                continue;
            };
            let mut item = Map::new();
            if let Some(pid) = rk_obj.get("pair_id").and_then(Value::as_str).filter(|s| {
                !s.is_empty()
                    && s.len() <= 96
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            }) {
                item.insert("pair_id".to_owned(), json!(pid));
            }
            for u_key in ["high_closure_triplet_count", "total_triplet_count"] {
                if let Some(n) = rk_obj.get(u_key).and_then(Value::as_u64) {
                    item.insert(u_key.to_owned(), json!(n));
                }
            }
            for f_key in ["high_closure_fraction", "max_triplet_closure_rad"] {
                if let Some(n) = rk_obj
                    .get(f_key)
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                {
                    item.insert(f_key.to_owned(), json!(n));
                }
            }
            if !item.is_empty() {
                projected.push(Value::Object(item));
            }
        }
        if !projected.is_empty() {
            out.insert("bad_pair_rankings".to_owned(), Value::Array(projected));
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn rfc3339_is_newer(candidate: &str, baseline: &str) -> bool {
    let cand_dt = chrono::DateTime::parse_from_rfc3339(candidate).ok();
    let base_dt = chrono::DateTime::parse_from_rfc3339(baseline).ok();
    match (cand_dt, base_dt) {
        (Some(c), Some(b)) => c > b,
        _ => candidate > baseline,
    }
}

fn same_workspace_path(a: &str, b: &str) -> bool {
    let a_trim = a.trim();
    let b_trim = b.trim();
    if a_trim.is_empty() || b_trim.is_empty() {
        return false;
    }
    if a_trim == b_trim {
        return true;
    }
    match (fs::canonicalize(a_trim), fs::canonicalize(b_trim)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

#[derive(Default)]
struct MintpyArtifactFoldSummary {
    has_mode_quality: bool,
    has_run_status: bool,
    pipeline_state: Option<String>,
}

fn fold_mintpy_workspace_artifacts(
    ws_dir: &Path,
    explicit_tropo_override: bool,
    post_process_stale: bool,
    merged_metrics: &mut Map<String, Value>,
) -> MintpyArtifactFoldSummary {
    let mut summary = MintpyArtifactFoldSummary::default();
    if !is_safe_inspect_dir(ws_dir) {
        return summary;
    }
    let mintpy_dir = ws_dir.join("mintpy");
    let mintpy_dir_safe = is_safe_inspect_dir(&mintpy_dir);

    let mut meta_dirs = Vec::with_capacity(4);
    for base in [
        mintpy_dir_safe.then_some(mintpy_dir.as_path()),
        Some(ws_dir),
    ]
    .into_iter()
    .flatten()
    {
        for sub in [".eostage", "eostage_meta"] {
            let d = base.join(sub);
            if is_safe_inspect_dir(&d) {
                meta_dirs.push(d);
            }
        }
    }

    // 1. Fold mode_quality.json (`status`, numeric `metrics`, `reasons`, and `corrected_mode`).
    for meta_dir in &meta_dirs {
        let mq_path = meta_dir.join("mode_quality.json");
        let Some(raw) = read_safe_inspect_file(&mq_path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        summary.has_mode_quality = true;
        if !explicit_tropo_override && !post_process_stale {
            if let Some(cm) = val
                .get("corrected_mode")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
            {
                merged_metrics
                    .entry("corrected_mode".to_owned())
                    .or_insert_with(|| json!(cm));
            }
        }
        if let Some(status) = val
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            merged_metrics
                .entry("mode_quality_status".to_owned())
                .or_insert_with(|| json!(status));
        }
        if let Some(metrics_obj) = val.get("metrics").and_then(Value::as_object) {
            let mut numeric_metrics = Map::new();
            for (k, v) in metrics_obj {
                if let Some(n) = v.as_f64() {
                    if n.is_finite() {
                        numeric_metrics.insert(k.clone(), json!(n));
                        merged_metrics.entry(k.clone()).or_insert_with(|| json!(n));
                    }
                } else if let Some(b) = v.as_bool() {
                    numeric_metrics.insert(k.clone(), json!(b));
                    merged_metrics.entry(k.clone()).or_insert_with(|| json!(b));
                }
            }
            if !numeric_metrics.is_empty() {
                merged_metrics
                    .entry("mode_quality_metrics".to_owned())
                    .or_insert_with(|| Value::Object(numeric_metrics));
            }
        }
        if let Some(reasons_arr) = val.get("reasons").and_then(Value::as_array) {
            let mut compact_reasons = Vec::new();
            for reason in reasons_arr.iter().take(12) {
                let code = reason
                    .get("code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let severity = reason
                    .get("severity")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let message = reason
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if code.is_empty() && message.is_empty() {
                    continue;
                }
                compact_reasons.push(json!({
                    "code": code,
                    "severity": severity,
                    "message": message,
                }));
                let warn_line = if !code.is_empty() && !message.is_empty() {
                    format!("{code}: {message}")
                } else if !code.is_empty() {
                    code.to_owned()
                } else {
                    message.to_owned()
                };
                push_unique_warning(merged_metrics, warn_line);
            }
            if !compact_reasons.is_empty() {
                merged_metrics
                    .entry("mode_quality_reasons".to_owned())
                    .or_insert_with(|| Value::Array(compact_reasons));
            }
        }
        break;
    }

    // 2. Fold run_status.json (`state`/`status`, `current_step`, and error summary).
    for meta_dir in &meta_dirs {
        let rs_path = meta_dir.join("run_status.json");
        let Some(raw) = read_safe_inspect_file(&rs_path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        summary.has_run_status = true;
        if let Some(state) = val
            .get("state")
            .or_else(|| val.get("status"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            summary.pipeline_state = Some(state.to_owned());
            merged_metrics
                .entry("pipeline_state".to_owned())
                .or_insert_with(|| json!(state));
        }
        if let Some(step) = val
            .get("current_step")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            merged_metrics
                .entry("pipeline_current_step".to_owned())
                .or_insert_with(|| json!(step));
        }
        let mut error_parts: Vec<String> = Vec::new();
        if let Some(err_obj) = val.get("error").and_then(Value::as_object) {
            if let Some(code) = err_obj
                .get("code")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                error_parts.push(code.to_owned());
            }
            if let Some(title) = err_obj
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                error_parts.push(title.to_owned());
            }
            if let Some(detail) = err_obj
                .get("summary")
                .or_else(|| err_obj.get("message"))
                .or_else(|| err_obj.get("cause"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                error_parts.push(detail.to_owned());
            }
        } else if let Some(err_str) = val
            .get("error")
            .or_else(|| val.get("error_message"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            error_parts.push(err_str.to_owned());
        }
        if error_parts.is_empty() {
            if let Some(stages) = val.get("stages").and_then(Value::as_array) {
                for st in stages {
                    let st_status = st.get("status").and_then(Value::as_str).unwrap_or("");
                    if st_status.eq_ignore_ascii_case("failed")
                        || st_status.eq_ignore_ascii_case("error")
                    {
                        let step = st.get("step").and_then(Value::as_str).unwrap_or("stage");
                        let msg = st.get("message").and_then(Value::as_str).unwrap_or("");
                        error_parts.push(if msg.is_empty() {
                            format!("{step} failed")
                        } else {
                            format!("{step}: {msg}")
                        });
                        break;
                    }
                }
            }
        }
        if !error_parts.is_empty() {
            let err_summary = error_parts.join(" - ");
            merged_metrics
                .entry("run_error_summary".to_owned())
                .or_insert_with(|| json!(err_summary));
            push_unique_warning(merged_metrics, err_summary);
        }
        break;
    }

    // 3. Fold phase_closure_qc.json (project only known numeric/boolean/structured fields)
    let mut pc_candidates: Vec<PathBuf> = meta_dirs
        .iter()
        .map(|d| d.join("phase_closure_qc.json"))
        .collect();
    pc_candidates.push(ws_dir.join(insar_burst_l2::SBAS_PHASE_CLOSURE_QC_FILENAME));
    for pc_path in pc_candidates {
        if let Some(raw) = read_safe_inspect_file(&pc_path) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(projected) = project_phase_closure_qc(&val) {
                    merged_metrics
                        .entry("phase_closure_qc".to_owned())
                        .or_insert(projected);
                    break;
                }
            }
        }
    }

    // 4. Fold smallbaselineApp.cfg parameters (strictly allowlisted values only)
    let mut cfg_candidates = Vec::with_capacity(2);
    if mintpy_dir_safe {
        cfg_candidates.push(mintpy_dir.join("smallbaselineApp.cfg"));
    }
    cfg_candidates.push(ws_dir.join("smallbaselineApp.cfg"));
    for cfg_path in cfg_candidates {
        if let Some(raw) = read_safe_inspect_file(&cfg_path) {
            for line in raw.lines() {
                let stripped = line.split('#').next().unwrap_or("").trim();
                if let Some((k, v)) = stripped.split_once('=') {
                    let key = k.trim();
                    let val = v.trim();
                    if val.is_empty() || val.eq_ignore_ascii_case("auto") {
                        continue;
                    }
                    let lower = val.to_ascii_lowercase();
                    match key {
                        "mintpy.troposphericDelay.method" => {
                            if matches!(
                                lower.as_str(),
                                "no" | "pyaps" | "opera" | "gacos" | "height_correlation"
                            ) {
                                merged_metrics
                                    .entry("tropo_method".to_owned())
                                    .or_insert_with(|| json!(lower));
                            }
                        }
                        "mintpy.deramp" => {
                            if matches!(lower.as_str(), "no" | "linear" | "quadratic") {
                                merged_metrics
                                    .entry("deramp".to_owned())
                                    .or_insert_with(|| json!(lower));
                            }
                        }
                        "mintpy.unwrapError.connCompMinArea" => {
                            if let Ok(area) = val.parse::<f64>() {
                                if area.is_finite() {
                                    merged_metrics
                                        .entry("unwrap_conn_comp_min_area".to_owned())
                                        .or_insert_with(|| json!(area));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            break;
        }
    }

    summary
}

fn exec_inspect_qc(input: &Value, data_dir: &Path, runtime: &InsarAssistantRuntime) -> Value {
    let tool_id = "insar_project_inspect_qc";
    let args: InspectQcArgs = match parse_args(tool_id, input) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if let Some(ref rd) = args.root_dir {
        if let Err(err) = validate_project_root_dir_pre_approval(tool_id, rd) {
            return err;
        }
    }
    let mut merged_metrics = Map::new();
    let mut project_summary = Value::Null;

    let explicit_project_query = args.project_id.is_some() || args.root_dir.is_some();
    let latest_mintpy = if explicit_project_query {
        None
    } else {
        runtime.mintpy_runtime.latest_status()
    };
    let top_project = if explicit_project_query {
        None
    } else {
        list_projects(&runtime.project_state, data_dir)
            .ok()
            .and_then(|entries| entries.into_iter().find(|e| e.exists_on_disk))
    };

    let mut prefer_active_mintpy_over_project = false;
    let resolved_project_id = if explicit_project_query {
        args.project_id.clone()
    } else {
        top_project.as_ref().map(|p| p.project_id.clone())
    };

    if resolved_project_id.is_some() || args.root_dir.is_some() {
        match inspect_project_readonly(
            &runtime.project_state,
            &runtime.ifg_state,
            data_dir,
            &InsarProjectInspectRequest {
                project_id: resolved_project_id,
                root_dir: args.root_dir.clone(),
            },
        ) {
            Ok(insp) => {
                if !explicit_project_query {
                    if let (Some(ref mp), Some(ref top)) = (&latest_mintpy, &top_project) {
                        let linked_same = insp
                            .manifest
                            .linked_mintpy_workspace_dir
                            .as_deref()
                            .is_some_and(|linked| same_workspace_path(linked, &mp.workspace_dir));
                        if !linked_same && rfc3339_is_newer(&mp.updated_at, &top.updated_at) {
                            prefer_active_mintpy_over_project = true;
                        }
                    }
                }
                if !prefer_active_mintpy_over_project {
                    for qc in &insp.qc_reports {
                        for (k, v) in &qc.metrics {
                            if !v.is_null() && !k.ends_with("_data_url") {
                                merged_metrics.insert(k.clone(), v.clone());
                            }
                        }
                        for w in &qc.warnings {
                            push_unique_warning(&mut merged_metrics, w.clone());
                        }
                    }
                    const PARAM_KEY_ALIASES: &[(&str, &[&str])] = &[
                        ("tropo_method", &["tropo_method", "tropoMethod"]),
                        (
                            "study_area_preset_id",
                            &["study_area_preset_id", "preset_id", "studyAreaPresetId"],
                        ),
                        ("deramp", &["deramp", "deramp_method", "derampMethod"]),
                        ("sensor_band", &["sensor_band", "sensorBand"]),
                        (
                            "unwrap_conn_comp_min_area",
                            &["unwrap_conn_comp_min_area", "unwrapConnCompMinArea"],
                        ),
                        ("posting_m", &["posting_m", "postingM", "pixel_spacing_m"]),
                        ("product_type", &["product_type", "productType"]),
                    ];
                    for (dest, keys) in PARAM_KEY_ALIASES {
                        for k in *keys {
                            if let Some(v) = insp.manifest.param_overrides.get(*k) {
                                merged_metrics.insert((*dest).to_owned(), v.clone());
                                break;
                            }
                        }
                    }
                    let explicit_tropo_override =
                        insp.manifest.param_overrides.contains_key("tropo_method")
                            || insp.manifest.param_overrides.contains_key("tropoMethod");
                    let post_process_stale = insp
                        .qc_reports
                        .iter()
                        .any(|qc| qc.node_id == "post_process" && qc.stale_due_to_override);
                    if explicit_tropo_override || post_process_stale {
                        merged_metrics.remove("corrected_mode");
                    }
                    if let Some(ref ws_dir_str) = insp.manifest.linked_mintpy_workspace_dir {
                        match validate_project_root_dir_pre_approval(tool_id, ws_dir_str) {
                            Ok(safe_ws_dir) => {
                                fold_mintpy_workspace_artifacts(
                                    &safe_ws_dir,
                                    explicit_tropo_override,
                                    post_process_stale,
                                    &mut merged_metrics,
                                );
                            }
                            Err(_) => {
                                push_unique_warning(
                                    &mut merged_metrics,
                                    "LINKED_MINTPY_WORKSPACE_PATH_REJECTED".to_owned(),
                                );
                            }
                        }
                    }
                    if !merged_metrics.contains_key("phase_closure_qc") {
                        let proj_root = Path::new(&insp.manifest.root_dir);
                        if is_safe_inspect_dir(proj_root) {
                            let mut local_pc_candidates = vec![
                                proj_root
                                    .join("03_Ifg_Stacks")
                                    .join("local_sbas_stack")
                                    .join(insar_burst_l2::SBAS_PHASE_CLOSURE_QC_FILENAME),
                                proj_root
                                    .join("03_Ifg_Stacks")
                                    .join(insar_burst_l2::SBAS_PHASE_CLOSURE_QC_FILENAME),
                                proj_root.join(insar_burst_l2::SBAS_PHASE_CLOSURE_QC_FILENAME),
                                proj_root
                                    .join("02_Interferograms")
                                    .join(insar_burst_l2::SBAS_PHASE_CLOSURE_QC_FILENAME),
                                proj_root
                                    .join("03_SBAS")
                                    .join(insar_burst_l2::SBAS_PHASE_CLOSURE_QC_FILENAME),
                            ];
                            for parent_rel in [
                                "03_Ifg_Stacks",
                                "02_Interferograms",
                                "03_SBAS",
                                "03_SBAS_Stacks",
                            ] {
                                let parent_dir = proj_root.join(parent_rel);
                                if is_safe_inspect_dir(&parent_dir) {
                                    if let Ok(entries) = fs::read_dir(&parent_dir) {
                                        let mut subdirs: Vec<PathBuf> = entries
                                            .filter_map(Result::ok)
                                            .map(|e| e.path())
                                            .filter(|p| is_safe_inspect_dir(p))
                                            .collect();
                                        subdirs.sort();
                                        for sub in subdirs.into_iter().rev().take(8) {
                                            local_pc_candidates.push(sub.join(
                                                insar_burst_l2::SBAS_PHASE_CLOSURE_QC_FILENAME,
                                            ));
                                        }
                                    }
                                }
                            }
                            for pc_path in local_pc_candidates {
                                if let Some(raw) = read_safe_inspect_file(&pc_path) {
                                    if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                                        if let Some(projected) = project_phase_closure_qc(&val) {
                                            merged_metrics
                                                .insert("phase_closure_qc".to_owned(), projected);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for (dest, keys) in PARAM_KEY_ALIASES {
                        for k in *keys {
                            if let Some(v) = insp.effective_params.get(*k) {
                                merged_metrics
                                    .entry((*dest).to_owned())
                                    .or_insert_with(|| v.clone());
                                break;
                            }
                        }
                    }
                    project_summary = json!({
                        "project_id": insp.manifest.project_id,
                        "name": insp.manifest.name,
                        "active_recipe_id": insp.manifest.active_recipe_id,
                        "active_l2_engine": insp.manifest.active_l2_engine,
                        "node_count": insp.qc_reports.len(),
                    });
                }
            }
            Err(err) => {
                if explicit_project_query {
                    return err_response(
                        tool_id,
                        &err.code,
                        err.context.unwrap_or(err.message_key),
                    );
                }
            }
        }
    }

    // Classic 01 -> 05 fallback when no explicit/indexed project was selected,
    // or when the active MintPy workspace run is strictly newer than the latest
    // indexed SOP project.
    if (project_summary.is_null() || prefer_active_mintpy_over_project) && !explicit_project_query {
        if let Some(ref mp) = latest_mintpy {
            if let Ok(safe_ws_dir) =
                validate_project_root_dir_pre_approval(tool_id, &mp.workspace_dir)
            {
                if is_safe_inspect_dir(&safe_ws_dir) {
                    let folded = fold_mintpy_workspace_artifacts(
                        &safe_ws_dir,
                        false,
                        false,
                        &mut merged_metrics,
                    );
                    let ws_name = safe_ws_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("mintpy_workspace");
                    project_summary = json!({
                        "source": "active_mintpy_workspace",
                        "name": ws_name,
                        "has_mode_quality": folded.has_mode_quality,
                        "has_run_status": folded.has_run_status,
                        "pipeline_state": folded.pipeline_state,
                    });
                }
            }
        }
    }

    let diagnosis = diagnose_insar_qc_metrics(&Value::Object(merged_metrics.clone()));
    json!({
        "ok": true,
        "tool_id": tool_id,
        "project": project_summary,
        "metrics": Value::Object(merged_metrics),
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
    if let Some(groups) = args.subswath_groups {
        let ms_req = MultiSubswathIfgRequest {
            subswaths: groups
                .into_iter()
                .map(|g| SubswathBurstPairInput {
                    subswath: g.subswath.trim().to_ascii_uppercase(),
                    pairs: g
                        .pairs
                        .into_iter()
                        .map(|p| BurstPairPaths {
                            master_tiff: PathBuf::from(p.master_tiff.trim()),
                            master_xml: PathBuf::from(p.master_xml.trim()),
                            secondary_tiff: PathBuf::from(p.secondary_tiff.trim()),
                            secondary_xml: PathBuf::from(p.secondary_xml.trim()),
                            master_burst_selector: None,
                            secondary_burst_selector: None,
                        })
                        .collect(),
                })
                .collect(),
            master_eof: args.master_eof.as_deref().map(|s| PathBuf::from(s.trim())),
            secondary_eof: args
                .secondary_eof
                .as_deref()
                .map(|s| PathBuf::from(s.trim())),
            dem_path: args.dem_path.as_deref().map(|s| PathBuf::from(s.trim())),
            output_dir: PathBuf::from("preflight_only"),
            multilook_range: args.multilook_range.unwrap_or(10),
            multilook_azimuth: args.multilook_azimuth.unwrap_or(2),
            coherence_window_range: None,
            coherence_window_azimuth: None,
            geometry_mode: insar_burst_l2::GeometryMode::default(),
            sinc_window: insar_burst_l2::SincWindow::default(),
            allow_zero_temporal_baseline: false,
            overwrite: true,
            include_preview_legend: false,
            goldstein: insar_burst_l2::GoldsteinConfig::default(),
            unwrap: UnwrapConfig::default(),
            geocode: GeocodeConfig {
                enabled: true,
                resolution_deg: DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
                export_mintpy_geometry: true,
                target_grid: None,
            },
            esd: EsdConfig::default(),
            merge: SubswathMergeConfig::default(),
            export_mintpy_compat: false,
            mintpy_pair_dir: None,
        };
        return match preflight_multi_subswath_pair(&ms_req) {
            Ok(plan) => json!({ "ok": true, "tool_id": tool_id, "plan": plan }),
            Err(e) => err_response(tool_id, "INSAR_L2_PREFLIGHT_FAILED", e),
        };
    }
    if args.subswaths.as_deref().is_some_and(|s| !s.is_empty()) {
        return err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "provide subswath_groups with burst paths for each subswath (IW1/IW2/IW3) to run multi-subswath preflight",
        );
    }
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
    let merge_cfg = match canonical_sbas_merge_config(
        args.seam_blend_mode.as_deref(),
        args.seam_feather_half_width_px,
    ) {
        Ok(c) => c,
        Err(err) => {
            return err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                err.context.unwrap_or(err.message_key),
            )
        }
    };
    let is_multi_sw = args.epochs.iter().any(|e| !e.subswaths.is_empty());
    let geocode_resolution_explicit = args.geocode_resolution_deg.is_some();
    let geocode_resolution_deg = args.geocode_resolution_deg.unwrap_or(if is_multi_sw {
        DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG
    } else {
        DEFAULT_GEOCODE_RESOLUTION_DEG
    });
    let req = LocalSbasStackRequest {
        epochs: args
            .epochs
            .into_iter()
            .map(|e| {
                let ep_eof = e
                    .eof_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from);
                let subswaths = e
                    .subswaths
                    .into_iter()
                    .map(|sw| LocalSubswathBursts {
                        subswath: sw.subswath.trim().to_ascii_uppercase(),
                        bursts: sw
                            .bursts
                            .into_iter()
                            .map(|b| LocalEpochBurstInput {
                                date: e.date.clone(),
                                tiff_path: PathBuf::from(b.tiff_path.trim()),
                                xml_path: PathBuf::from(b.xml_path.trim()),
                                eof_path: b
                                    .eof_path
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(PathBuf::from)
                                    .or_else(|| ep_eof.clone()),
                                burst_selector: None,
                                subswaths: Vec::new(),
                            })
                            .collect(),
                    })
                    .collect();
                LocalEpochBurstInput {
                    date: e.date,
                    tiff_path: PathBuf::from(e.tiff_path.trim()),
                    xml_path: PathBuf::from(e.xml_path.trim()),
                    eof_path: ep_eof,
                    burst_selector: None,
                    subswaths,
                }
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
            geocode_resolution_deg,
            geocode_resolution_explicit,
            esd: EsdConfig {
                enabled: args.esd_enabled.unwrap_or(true),
                ..EsdConfig::default()
            },
            merge: merge_cfg,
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

fn to_local_burst_pair_inputs(
    arg: LocalBurstInputsArg,
    fallback_dem: Option<&str>,
) -> LocalBurstPairInputs {
    LocalBurstPairInputs {
        master_tiff: arg.master_tiff,
        master_xml: arg.master_xml,
        secondary_tiff: arg.secondary_tiff,
        secondary_xml: arg.secondary_xml,
        dem_path: arg.dem_path.or_else(|| fallback_dem.map(ToOwned::to_owned)),
        master_eof: arg.master_eof,
        secondary_eof: arg.secondary_eof,
        extra_burst_pairs: Vec::new(),
        subswath_groups: arg
            .subswath_groups
            .unwrap_or_default()
            .into_iter()
            .map(|g| SubswathBurstGroup {
                subswath: g.subswath.trim().to_ascii_uppercase(),
                pairs: g
                    .pairs
                    .into_iter()
                    .map(|p| BurstPairInputPaths {
                        master_tiff: p.master_tiff,
                        master_xml: p.master_xml,
                        secondary_tiff: p.secondary_tiff,
                        secondary_xml: p.secondary_xml,
                    })
                    .collect(),
            })
            .collect(),
        esd_enabled: arg.esd_enabled.unwrap_or(true),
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
        // [R2-6] Pre-validate recipe, engine compatibility, and param_overrides BEFORE
        // creating any directory or index entry so failures remain atomic and retryable.
        let recipe_id = args
            .active_recipe_id
            .unwrap_or(InsarSopRecipeId::Sop03Hyp3MintpySbas);
        let recipe = find_recipe(recipe_id);
        if let Some(eng) = args.active_l2_engine {
            if !recipe.allowed_l2_engines.iter().any(|o| o.engine == eng) {
                return err_response(
                    tool_id,
                    "INSAR_PROJECT_ENGINE_NOT_ALLOWED",
                    format!(
                        "engine `{eng:?}` is not allowed for recipe `{}`",
                        recipe_id.as_str()
                    ),
                );
            }
        }
        let validated_overrides = match args.param_overrides.as_ref() {
            Some(ov) => match normalize_param_overrides(&recipe, ov) {
                Ok(norm) => Some(norm),
                Err(err) => {
                    return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
                }
            },
            None => None,
        };
        let has_sbas_opts = args.esd_enabled.is_some()
            || args.seam_blend_mode.is_some()
            || args.seam_feather_half_width_px.is_some();
        if has_sbas_opts && args.epochs.is_none() {
            return err_response(
                tool_id,
                "TOOL_ARGS_INVALID",
                "cannot create a new project with esd_enabled/seam_blend_mode/seam_feather_half_width_px without epochs",
            );
        }
        let created = match create_project(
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
            Ok(c) => c,
            Err(err) => {
                return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
            }
        };
        let has_config = validated_overrides.is_some()
            || args.local_burst_inputs.is_some()
            || args.epochs.is_some()
            || args.dem_path.is_some();
        if has_config {
            let local_burst_inputs = args
                .local_burst_inputs
                .map(|b| Some(to_local_burst_pair_inputs(b, args.dem_path.as_deref())))
                .or_else(|| {
                    if args.active_recipe_id == Some(InsarSopRecipeId::Sop01LocalDinsar)
                        && args.dem_path.is_some()
                    {
                        Some(Some(LocalBurstPairInputs {
                            dem_path: args.dem_path.clone(),
                            esd_enabled: true,
                            ..LocalBurstPairInputs::default()
                        }))
                    } else {
                        None
                    }
                });
            let local_sbas_inputs = args
                .epochs
                .map(|eps| {
                    Some(LocalSbasStackInputs {
                        epochs: eps
                            .into_iter()
                            .map(|e| LocalSbasEpochInput {
                                date: e.date,
                                tiff_path: e.tiff_path,
                                xml_path: e.xml_path,
                                eof_path: e.eof_path,
                                subswaths: e.subswaths,
                            })
                            .collect(),
                        dem_path: args.dem_path.clone(),
                        esd_enabled: args.esd_enabled,
                        seam_blend_mode: args.seam_blend_mode.clone(),
                        seam_feather_half_width_px: args.seam_feather_half_width_px,
                    })
                })
                .or_else(|| {
                    if args.active_recipe_id == Some(InsarSopRecipeId::Sop02LocalSbas)
                        && args.dem_path.is_some()
                    {
                        Some(Some(LocalSbasStackInputs {
                            epochs: Vec::new(),
                            dem_path: args.dem_path.clone(),
                            esd_enabled: args.esd_enabled,
                            seam_blend_mode: args.seam_blend_mode.clone(),
                            seam_feather_half_width_px: args.seam_feather_half_width_px,
                        }))
                    } else {
                        None
                    }
                });
            if let Err(err) = update_project_recipe(
                &runtime.project_state,
                &runtime.ifg_state,
                data_dir,
                &InsarProjectUpdateRecipeRequest {
                    project_id: Some(created.project_id.clone()),
                    root_dir: None,
                    active_recipe_id: args.active_recipe_id,
                    active_l2_engine: args.active_l2_engine,
                    param_overrides: validated_overrides,
                    linked_manifest_id: None,
                    linked_mintpy_workspace_dir: None,
                    local_burst_inputs,
                    local_sbas_inputs,
                    aoi_summary: None,
                },
            ) {
                return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key));
            }
        }
        runtime.emit_project_updated(&created.project_id, "created", None);
        json!({
            "ok": true,
            "tool_id": tool_id,
            "action": "created",
            "project_id": created.project_id,
            "configured": has_config,
        })
    } else {
        let existing_manifest = inspect_project_readonly(
            &runtime.project_state,
            &runtime.ifg_state,
            data_dir,
            &InsarProjectInspectRequest {
                project_id: args.project_id.clone(),
                root_dir: args.root_dir.clone(),
            },
        )
        .ok()
        .map(|i| i.manifest);

        let local_burst_inputs = args
            .local_burst_inputs
            .map(|b| Some(to_local_burst_pair_inputs(b, args.dem_path.as_deref())))
            .or_else(|| {
                if let (Some(ref dem), Some(ref m)) = (&args.dem_path, &existing_manifest) {
                    if let Some(mut cur) = m.local_burst_inputs.clone() {
                        cur.dem_path = Some(dem.clone());
                        return Some(Some(cur));
                    }
                    if args.active_recipe_id.unwrap_or(m.active_recipe_id)
                        == InsarSopRecipeId::Sop01LocalDinsar
                    {
                        return Some(Some(LocalBurstPairInputs {
                            dem_path: Some(dem.clone()),
                            esd_enabled: true,
                            ..LocalBurstPairInputs::default()
                        }));
                    }
                }
                None
            });

        let has_sbas_option_only = args.esd_enabled.is_some()
            || args.seam_blend_mode.is_some()
            || args.seam_feather_half_width_px.is_some();
        let local_sbas_inputs = if let Some(eps) = args.epochs {
            Some(Some(LocalSbasStackInputs {
                epochs: eps
                    .into_iter()
                    .map(|e| {
                        let is_ms = !e.subswaths.is_empty();
                        LocalSbasEpochInput {
                            date: e.date,
                            tiff_path: if is_ms && e.tiff_path.trim().is_empty() {
                                String::new()
                            } else {
                                e.tiff_path
                            },
                            xml_path: if is_ms && e.xml_path.trim().is_empty() {
                                String::new()
                            } else {
                                e.xml_path
                            },
                            eof_path: e.eof_path,
                            subswaths: e.subswaths,
                        }
                    })
                    .collect(),
                dem_path: args.dem_path.clone(),
                esd_enabled: args.esd_enabled,
                seam_blend_mode: args.seam_blend_mode.clone(),
                seam_feather_half_width_px: args.seam_feather_half_width_px,
            }))
        } else if let (Some(ref dem), Some(ref m)) = (&args.dem_path, &existing_manifest) {
            if let Some(mut cur) = m.local_sbas_inputs.clone() {
                cur.dem_path = Some(dem.clone());
                if args.esd_enabled.is_some() {
                    cur.esd_enabled = args.esd_enabled;
                }
                if args.seam_blend_mode.is_some() {
                    cur.seam_blend_mode = args.seam_blend_mode.clone();
                }
                if args.seam_feather_half_width_px.is_some() {
                    cur.seam_feather_half_width_px = args.seam_feather_half_width_px;
                }
                Some(Some(cur))
            } else if args.active_recipe_id.unwrap_or(m.active_recipe_id)
                == InsarSopRecipeId::Sop02LocalSbas
            {
                Some(Some(LocalSbasStackInputs {
                    epochs: Vec::new(),
                    dem_path: Some(dem.clone()),
                    esd_enabled: args.esd_enabled,
                    seam_blend_mode: args.seam_blend_mode.clone(),
                    seam_feather_half_width_px: args.seam_feather_half_width_px,
                }))
            } else {
                None
            }
        } else if has_sbas_option_only {
            match existing_manifest
                .as_ref()
                .and_then(|m| m.local_sbas_inputs.clone())
            {
                Some(mut cur) => {
                    if args.esd_enabled.is_some() {
                        cur.esd_enabled = args.esd_enabled;
                    }
                    if args.seam_blend_mode.is_some() {
                        cur.seam_blend_mode = args.seam_blend_mode.clone();
                    }
                    if args.seam_feather_half_width_px.is_some() {
                        cur.seam_feather_half_width_px = args.seam_feather_half_width_px;
                    }
                    Some(Some(cur))
                }
                None => {
                    return err_response(
                        tool_id,
                        "TOOL_ARGS_INVALID",
                        "cannot update esd_enabled/seam_blend_mode/seam_feather_half_width_px without existing local_sbas_inputs or epochs",
                    );
                }
            }
        } else {
            None
        };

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

fn sync_post_run_multi_subswath_manifest(
    data_dir: &Path,
    runtime: &InsarAssistantRuntime,
    project_id: &str,
    sig: &LocalBurstRunSignature,
    ms_groups_sig: Vec<SubswathBurstGroup>,
    ms_esd_enabled: bool,
) -> Result<(), ShellError> {
    let fresh = inspect_project_readonly(
        &runtime.project_state,
        &runtime.ifg_state,
        data_dir,
        &InsarProjectInspectRequest {
            project_id: Some(project_id.to_owned()),
            root_dir: None,
        },
    )
    .map_err(|err| {
        let detail = err.context.unwrap_or(err.message_key);
        shell_err(
            "INSAR_PROJECT_PERSIST_FAILED",
            &format!("failed to re-read project manifest for post-run sync: {detail}"),
        )
    })?;
    if fresh.manifest.local_burst_inputs.is_some() {
        let synced_lbi = LocalBurstPairInputs {
            master_tiff: Some(sig.master_tiff.clone()),
            master_xml: Some(sig.master_xml.clone()),
            secondary_tiff: Some(sig.secondary_tiff.clone()),
            secondary_xml: Some(sig.secondary_xml.clone()),
            dem_path: sig.dem_path.clone(),
            master_eof: sig.master_eof.clone(),
            secondary_eof: sig.secondary_eof.clone(),
            extra_burst_pairs: Vec::new(),
            subswath_groups: ms_groups_sig,
            esd_enabled: ms_esd_enabled,
        };
        update_project_recipe(
            &runtime.project_state,
            &runtime.ifg_state,
            data_dir,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(project_id.to_owned()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(synced_lbi)),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )?;
    }
    Ok(())
}

fn exec_run_local_dinsar(input: &Value, data_dir: &Path, runtime: &InsarAssistantRuntime) -> Value {
    let tool_id = "insar_run_local_dinsar";
    let args: RunLocalDinsarArgs = match parse_args(tool_id, input) {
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
    if args.subswath_groups.is_none() && args.subswaths.as_deref().is_some_and(|s| !s.is_empty()) {
        return err_response(
            tool_id,
            "TOOL_ARGS_INVALID",
            "provide subswath_groups with burst paths for each subswath (IW1/IW2/IW3) to run multi-subswath merging",
        );
    }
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
    let existing_manifest = inspect_project_readonly(
        &runtime.project_state,
        &runtime.ifg_state,
        data_dir,
        &InsarProjectInspectRequest {
            project_id: Some(project_id.clone()),
            root_dir: None,
        },
    )
    .ok()
    .map(|i| i.manifest);
    let override_geo_res = existing_manifest
        .as_ref()
        .and_then(|m| m.param_overrides.get("geocode_resolution_deg"))
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0);
    let manifest_esd_enabled = existing_manifest
        .as_ref()
        .and_then(|m| m.local_burst_inputs.as_ref())
        .map(|i| i.esd_enabled);
    let master_tiff = PathBuf::from(args.master_tiff.trim());
    let master_xml = PathBuf::from(args.master_xml.trim());
    let secondary_tiff = PathBuf::from(args.secondary_tiff.trim());
    let secondary_xml = PathBuf::from(args.secondary_xml.trim());
    let unwrap_cfg = UnwrapConfig {
        method: unwrap_method,
        coherence_threshold: args.coherence_threshold.unwrap_or(0.25),
        ..UnwrapConfig::default()
    };

    if let Some(groups) = args.subswath_groups {
        if let Err(err) = validate_subswath_groups_arg(tool_id, Some(&groups)) {
            return err;
        }
        let mut sorted_groups: Vec<(String, Vec<BurstPairPaths>)> = groups
            .into_iter()
            .map(|g| {
                (
                    g.subswath.trim().to_ascii_uppercase(),
                    g.pairs
                        .into_iter()
                        .map(|p| BurstPairPaths {
                            master_tiff: PathBuf::from(p.master_tiff.trim()),
                            master_xml: PathBuf::from(p.master_xml.trim()),
                            secondary_tiff: PathBuf::from(p.secondary_tiff.trim()),
                            secondary_xml: PathBuf::from(p.secondary_xml.trim()),
                            master_burst_selector: None,
                            secondary_burst_selector: None,
                        })
                        .collect(),
                )
            })
            .collect();
        sorted_groups.sort_by(|(a, _), (b, _)| a.cmp(b));
        let ms_slug = match derive_multi_subswath_slug_from_groups(&sorted_groups) {
            Ok(s) => s,
            Err(err) => {
                return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
            }
        };
        let virtual_out = canon_root.join("03_Ifg_Stacks").join(&ms_slug);
        let ms_groups_sig: Vec<SubswathBurstGroup> = sorted_groups
            .iter()
            .map(|(sw, pairs)| SubswathBurstGroup {
                subswath: sw.clone(),
                pairs: pairs
                    .iter()
                    .map(|p| BurstPairInputPaths {
                        master_tiff: p.master_tiff.to_string_lossy().into_owned(),
                        master_xml: p.master_xml.to_string_lossy().into_owned(),
                        secondary_tiff: p.secondary_tiff.to_string_lossy().into_owned(),
                        secondary_xml: p.secondary_xml.to_string_lossy().into_owned(),
                    })
                    .collect(),
            })
            .collect();
        let ms_geo_res = override_geo_res.unwrap_or(DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG);
        let ms_esd_enabled = manifest_esd_enabled.unwrap_or(true);
        let mut ms_req = MultiSubswathIfgRequest {
            subswaths: sorted_groups
                .into_iter()
                .map(|(subswath, pairs)| SubswathBurstPairInput { subswath, pairs })
                .collect(),
            master_eof: args.master_eof.as_deref().map(|s| PathBuf::from(s.trim())),
            secondary_eof: args
                .secondary_eof
                .as_deref()
                .map(|s| PathBuf::from(s.trim())),
            dem_path: args.dem_path.as_deref().map(|s| PathBuf::from(s.trim())),
            output_dir: virtual_out,
            multilook_range: args.multilook_range.unwrap_or(10),
            multilook_azimuth: args.multilook_azimuth.unwrap_or(2),
            coherence_window_range: None,
            coherence_window_azimuth: None,
            geometry_mode: insar_burst_l2::GeometryMode::default(),
            sinc_window: insar_burst_l2::SincWindow::default(),
            allow_zero_temporal_baseline: false,
            overwrite: true,
            include_preview_legend: false,
            goldstein: insar_burst_l2::GoldsteinConfig::default(),
            unwrap: unwrap_cfg,
            geocode: GeocodeConfig {
                enabled: true,
                resolution_deg: ms_geo_res,
                export_mintpy_geometry: true,
                target_grid: None,
            },
            esd: EsdConfig {
                enabled: ms_esd_enabled,
                ..EsdConfig::default()
            },
            merge: SubswathMergeConfig::default(),
            export_mintpy_compat: false,
            mintpy_pair_dir: None,
        };
        // Validate strictly read-only BEFORE creating ANY directory (never 02_RSLC_Pool!).
        if let Err(e) = preflight_multi_subswath_pair(&ms_req) {
            return err_response(tool_id, "INSAR_L2_PREFLIGHT_FAILED", e);
        }
        let _run_guard = match try_claim_dinsar_run(&project_id) {
            Ok(g) => g,
            Err(err) => {
                return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
            }
        };
        let ms_out =
            match resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", &ms_slug, true) {
                Ok(p) => p,
                Err(err) => {
                    return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
                }
            };
        ms_req.output_dir = ms_out;
        return match run_multi_subswath_dinsar(&ms_req, None) {
            Ok(res) => {
                let sig = LocalBurstRunSignature {
                    master_tiff: args.master_tiff.trim().to_owned(),
                    master_xml: args.master_xml.trim().to_owned(),
                    secondary_tiff: args.secondary_tiff.trim().to_owned(),
                    secondary_xml: args.secondary_xml.trim().to_owned(),
                    dem_path: args
                        .dem_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    master_eof: args
                        .master_eof
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    secondary_eof: args
                        .secondary_eof
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    multilook_range: ms_req.multilook_range,
                    multilook_azimuth: ms_req.multilook_azimuth,
                    write_rslc: false,
                    goldstein_enabled: ms_req.goldstein.enabled,
                    goldstein_alpha_mode: "adaptive".to_owned(),
                    goldstein_alpha: 0.5,
                    unwrap_method: Some(ms_req.unwrap.method.as_str().to_owned()),
                    unwrap_coherence_threshold: ms_req.unwrap.coherence_threshold,
                    unwrap_min_component_pixels: ms_req.unwrap.min_component_pixels,
                    geocode_enabled: true,
                    geocode_resolution_deg: ms_geo_res,
                    extra_burst_pairs: Vec::new(),
                    subswath_groups: ms_groups_sig.clone(),
                    esd_enabled: ms_esd_enabled,
                };
                if let Err(err) = write_run_signature_atomic(&res.output_dir, &canon_root, &sig) {
                    return err_response(
                        tool_id,
                        &err.code,
                        err.context.unwrap_or(err.message_key),
                    );
                }
                // [Codex R3-3 / R4-1] Re-read current on-disk manifest explicitly (never `.ok()`)
                // and fail closed before emitting completion events if read or persist fails.
                if let Err(err) = sync_post_run_multi_subswath_manifest(
                    data_dir,
                    runtime,
                    &project_id,
                    &sig,
                    ms_groups_sig,
                    ms_esd_enabled,
                ) {
                    return err_response(
                        tool_id,
                        &err.code,
                        err.context.unwrap_or(err.message_key),
                    );
                }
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
                    "pair_slug": ms_slug,
                    "qc_report": res.qc_report,
                })
            }
            Err(e) => err_response(tool_id, "INSAR_L2_RUN_FAILED", e),
        };
    }

    let (pair_slug, rslc_slug) = match derive_output_slugs(
        &master_xml,
        &master_tiff,
        &secondary_xml,
        &secondary_tiff,
        1,
    ) {
        Ok(slugs) => slugs,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    let single_geo_res = override_geo_res.unwrap_or(DEFAULT_GEOCODE_RESOLUTION_DEG);
    // [Codex R3-1] Compute planned RSLC path with create=false so BurstIfgRequest::validate()
    // accepts write_rslc=true during read-only preflight without creating directories yet.
    let planned_rslc_dir =
        match resolve_contained_output_dir(&canon_root, "02_RSLC_Pool", &rslc_slug, false) {
            Ok(p) => p,
            Err(err) => {
                return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
            }
        };
    let mut req = BurstIfgRequest::new(
        master_tiff,
        master_xml,
        secondary_tiff,
        secondary_xml,
        canon_root.join("03_Ifg_Stacks").join(&pair_slug),
    );
    req.master_eof = args.master_eof.as_deref().map(|s| PathBuf::from(s.trim()));
    req.secondary_eof = args
        .secondary_eof
        .as_deref()
        .map(|s| PathBuf::from(s.trim()));
    req.dem_path = args.dem_path.as_deref().map(|s| PathBuf::from(s.trim()));
    req.multilook_range = args.multilook_range.unwrap_or(10);
    req.multilook_azimuth = args.multilook_azimuth.unwrap_or(2);
    req.write_rslc = true;
    req.rslc_output_dir = Some(planned_rslc_dir);
    req.include_preview_legend = false;
    req.unwrap = unwrap_cfg;
    req.geocode.resolution_deg = single_geo_res;
    // Validate strictly read-only BEFORE creating 03_Ifg_Stacks or 02_RSLC_Pool.
    if let Err(e) = preflight_burst_pair(&req) {
        return err_response(tool_id, "INSAR_L2_PREFLIGHT_FAILED", e);
    }
    let _run_guard = match try_claim_dinsar_run(&project_id) {
        Ok(g) => g,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    let out_dir = match resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", &pair_slug, true)
    {
        Ok(p) => p,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    let rslc_dir = match resolve_contained_output_dir(&canon_root, "02_RSLC_Pool", &rslc_slug, true)
    {
        Ok(p) => p,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    req.output_dir = out_dir;
    req.rslc_output_dir = Some(rslc_dir);
    match run_single_burst_dinsar(&req, None) {
        Ok(res) => {
            let sig = LocalBurstRunSignature {
                master_tiff: args.master_tiff.trim().to_owned(),
                master_xml: args.master_xml.trim().to_owned(),
                secondary_tiff: args.secondary_tiff.trim().to_owned(),
                secondary_xml: args.secondary_xml.trim().to_owned(),
                dem_path: args
                    .dem_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                master_eof: args
                    .master_eof
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                secondary_eof: args
                    .secondary_eof
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                multilook_range: req.multilook_range,
                multilook_azimuth: req.multilook_azimuth,
                write_rslc: true,
                goldstein_enabled: req.goldstein.enabled,
                goldstein_alpha_mode: if req.goldstein.alpha_override.is_some() {
                    "fixed".to_owned()
                } else {
                    "adaptive".to_owned()
                },
                goldstein_alpha: req.goldstein.alpha_override.unwrap_or(0.5),
                unwrap_method: Some(req.unwrap.method.as_str().to_owned()),
                unwrap_coherence_threshold: req.unwrap.coherence_threshold,
                unwrap_min_component_pixels: req.unwrap.min_component_pixels,
                geocode_enabled: req.geocode.enabled,
                geocode_resolution_deg: req.geocode.resolution_deg,
                extra_burst_pairs: Vec::new(),
                subswath_groups: Vec::new(),
                esd_enabled: true,
            };
            if let Err(err) = write_run_signature_atomic(&res.output_dir, &canon_root, &sig) {
                return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key));
            }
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
                "pair_slug": pair_slug,
                "qc_report": res.qc_report,
            })
        }
        Err(e) => err_response(tool_id, "INSAR_L2_RUN_FAILED", e),
    }
}

fn load_pre_run_sbas_manifest_context<F>(
    project_id: &str,
    inspect: F,
) -> Result<crate::insar_project::InsarProjectInspection, Value>
where
    F: FnOnce(&str) -> Result<crate::insar_project::InsarProjectInspection, ShellError>,
{
    inspect(project_id).map_err(|err| {
        let detail = err.context.unwrap_or(err.message_key);
        err_response(
            "insar_run_local_sbas_and_mintpy",
            "INSAR_PROJECT_PERSIST_FAILED",
            format!("failed to read project manifest before SBAS run: {detail}"),
        )
    })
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
    // [R2-4] Acquire symmetric project busy guard matching GUI run_local_sbas_stack
    // so GUI D-InSAR and Agent SBAS/MintPy can never overlap on the same project.
    let _dinsar_busy_guard = match try_claim_dinsar_run(&project_id) {
        Ok(g) => g,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    let preview_out_dir =
        match resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", "local_sbas_stack", false)
        {
            Ok(p) => p,
            Err(err) => {
                return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
            }
        };
    if args.run_mintpy.unwrap_or(false) {
        if let Err(err) = reject_symlinked_mintpy_subtrees(&preview_out_dir) {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key));
        }
    }
    let pre_insp = match load_pre_run_sbas_manifest_context(&project_id, |pid| {
        inspect_project_readonly(
            &runtime.project_state,
            &runtime.ifg_state,
            data_dir,
            &InsarProjectInspectRequest {
                project_id: Some(pid.to_owned()),
                root_dir: None,
            },
        )
    }) {
        Ok(i) => i,
        Err(err_val) => return err_val,
    };
    let prev_sbas = pre_insp.manifest.local_sbas_inputs.as_ref();
    let prev_overrides = Some(&pre_insp.manifest.param_overrides);
    let eff_dem = args
        .dem_path
        .clone()
        .or_else(|| prev_sbas.and_then(|s| s.dem_path.clone()));
    let eff_esd = args
        .esd_enabled
        .or_else(|| prev_sbas.and_then(|s| s.esd_enabled));
    let eff_blend = args
        .seam_blend_mode
        .clone()
        .or_else(|| prev_sbas.and_then(|s| s.seam_blend_mode.clone()));
    let eff_feather = args
        .seam_feather_half_width_px
        .or_else(|| prev_sbas.and_then(|s| s.seam_feather_half_width_px));
    let eff_max_dt = args.max_temporal_baseline_days.or_else(|| {
        prev_overrides
            .and_then(|p| p.get("max_temporal_baseline_days"))
            .and_then(|v| v.as_f64())
    });
    let eff_max_bp = args.max_perp_baseline_m.or_else(|| {
        prev_overrides
            .and_then(|p| p.get("max_perp_baseline_m"))
            .and_then(|v| v.as_f64())
    });
    let eff_k = args.k_nearest.or_else(|| {
        prev_overrides
            .and_then(|p| p.get("k_nearest"))
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
    });
    let eff_ml_rg = args.multilook_range.or_else(|| {
        prev_overrides
            .and_then(|p| p.get("multilook_range"))
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
    });
    let eff_ml_az = args.multilook_azimuth.or_else(|| {
        prev_overrides
            .and_then(|p| p.get("multilook_azimuth"))
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
    });
    let eff_unwrap = args.unwrap_method.clone().or_else(|| {
        prev_overrides
            .and_then(|p| p.get("unwrap_method"))
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned)
    });
    let eff_coh = args.coherence_threshold.or_else(|| {
        prev_overrides
            .and_then(|p| p.get("coherence_threshold"))
            .and_then(|v| v.as_f64())
    });
    let eff_geo_res = args.geocode_resolution_deg.or_else(|| {
        prev_overrides
            .and_then(|p| p.get("geocode_resolution_deg"))
            .and_then(|v| v.as_f64())
    });
    let executed_epochs: Vec<LocalSbasEpochInput> = args
        .epochs
        .into_iter()
        .map(|e| {
            let is_ms = !e.subswaths.is_empty();
            LocalSbasEpochInput {
                date: e.date,
                tiff_path: if is_ms && e.tiff_path.trim().is_empty() {
                    String::new()
                } else {
                    e.tiff_path
                },
                xml_path: if is_ms && e.xml_path.trim().is_empty() {
                    String::new()
                } else {
                    e.xml_path
                },
                eof_path: e.eof_path,
                subswaths: e.subswaths,
            }
        })
        .collect();
    let ipc_req = LocalSbasStackIpcRequest {
        project_id: Some(project_id.clone()),
        root_dir: args.root_dir.clone(),
        epochs: executed_epochs.clone(),
        dem_path: eff_dem.clone(),
        max_temporal_baseline_days: eff_max_dt,
        max_perp_baseline_m: eff_max_bp,
        k_nearest: eff_k,
        ensure_connected_mst: Some(true),
        multilook_range: eff_ml_rg,
        multilook_azimuth: eff_ml_az,
        unwrap_method: eff_unwrap.clone(),
        coherence_threshold: eff_coh,
        geocode_resolution_deg: eff_geo_res,
        resume_skip_valid: Some(true),
        overwrite: Some(false),
        esd_enabled: eff_esd,
        seam_blend_mode: eff_blend.clone(),
        seam_feather_half_width_px: eff_feather,
    };
    let (mut engine_req, sig) = match build_sbas_engine_request(&ipc_req, preview_out_dir) {
        Ok(pair) => pair,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    if let Err(e) = engine_preflight_sbas(&engine_req) {
        return err_response(tool_id, "INSAR_L2_PREFLIGHT_FAILED", e);
    }
    let cancel_flag = match try_claim_sbas_run(&project_id) {
        Ok(f) => f,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    let sbas_cancel_guard = CancelGuard::new(project_id.clone(), Arc::clone(&cancel_flag));
    let out_dir = match resolve_contained_output_dir(
        &canon_root,
        "03_Ifg_Stacks",
        "local_sbas_stack",
        true,
    ) {
        Ok(p) => p,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    engine_req.output_dir = out_dir.clone();

    let report = match engine_run_sbas(&engine_req, Some(&cancel_flag), None) {
        Ok(r) => r,
        Err(e) => return err_response(tool_id, "INSAR_L2_RUN_FAILED", e),
    };

    if let Err(err) = write_sbas_signature_atomic(&out_dir, &canon_root, &sig) {
        return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key));
    }

    let out_dir_str = out_dir.to_string_lossy().into_owned();
    let fresh_manifest = match inspect_project_readonly(
        &runtime.project_state,
        &runtime.ifg_state,
        data_dir,
        &InsarProjectInspectRequest {
            project_id: Some(project_id.clone()),
            root_dir: None,
        },
    ) {
        Ok(i) => i.manifest,
        Err(err) => {
            let detail = err.context.unwrap_or(err.message_key);
            return err_response(
                tool_id,
                "INSAR_PROJECT_PERSIST_FAILED",
                format!("failed to re-read project manifest after SBAS run: {detail}"),
            );
        }
    };
    let mut merged_overrides = fresh_manifest.param_overrides.clone();
    if let Some(v) = eff_max_dt {
        merged_overrides.insert("max_temporal_baseline_days".to_owned(), json!(v));
    }
    if let Some(v) = eff_max_bp {
        merged_overrides.insert("max_perp_baseline_m".to_owned(), json!(v));
    }
    if let Some(v) = eff_k {
        merged_overrides.insert("k_nearest".to_owned(), json!(v));
    }
    if let Some(v) = eff_ml_rg {
        merged_overrides.insert("multilook_range".to_owned(), json!(v));
    }
    if let Some(v) = eff_ml_az {
        merged_overrides.insert("multilook_azimuth".to_owned(), json!(v));
    }
    if let Some(ref v) = eff_unwrap {
        merged_overrides.insert("unwrap_method".to_owned(), json!(v));
    }
    if let Some(v) = eff_coh {
        merged_overrides.insert("coherence_threshold".to_owned(), json!(v));
    }
    if let Some(v) = eff_geo_res {
        merged_overrides.insert("geocode_resolution_deg".to_owned(), json!(v));
    }
    if args.run_mintpy.unwrap_or(false) {
        if let Some(mp) = args.mintpy_params.as_ref() {
            if let Some(ref v) = mp.tropo_method {
                merged_overrides.insert("tropo_method".to_owned(), json!(v));
            }
            if let Some(ref v) = mp.unwrap_error_method {
                merged_overrides.insert("unwrap_error_method".to_owned(), json!(v));
            }
            if let Some(ref v) = mp.reference_lalo {
                merged_overrides.insert("reference_lalo".to_owned(), json!(v));
            }
            if let Some(v) = mp.coherence_threshold {
                merged_overrides.insert("network_min_coherence".to_owned(), json!(v));
            }
        }
    }
    let synced_sbas_inputs = LocalSbasStackInputs {
        epochs: executed_epochs,
        dem_path: eff_dem,
        esd_enabled: eff_esd,
        seam_blend_mode: eff_blend,
        seam_feather_half_width_px: eff_feather,
    };
    if let Err(err) = update_project_recipe(
        &runtime.project_state,
        &runtime.ifg_state,
        data_dir,
        &InsarProjectUpdateRecipeRequest {
            project_id: Some(project_id.clone()),
            root_dir: None,
            active_recipe_id: None,
            active_l2_engine: None,
            param_overrides: Some(merged_overrides),
            linked_manifest_id: None,
            linked_mintpy_workspace_dir: Some(Some(out_dir_str.clone())),
            local_burst_inputs: None,
            local_sbas_inputs: Some(Some(synced_sbas_inputs)),
            aoi_summary: None,
        },
    ) {
        return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key));
    }

    runtime.emit_project_updated(&project_id, "local_sbas_done", None);

    let run_mintpy = args.run_mintpy.unwrap_or(false);
    if !run_mintpy {
        return json!({
            "ok": true,
            "tool_id": tool_id,
            "project_id": project_id,
            "run_mintpy_requested": false,
            "mintpy_executed": false,
            "pair_count": report.pair_count,
            "completed_pairs": report.completed_pairs,
            "resumed_pairs": report.resumed_pairs,
            "warnings": report.warnings,
        });
    }

    // [R2-4] Check SBAS cancel flag before chaining L3 MintPy, then release the SBAS
    // cancel handle so cancel_local_sbas_stack cannot falsely report true during MintPy
    // (the symmetric _dinsar_busy_guard stays held for the duration of MintPy).
    let cancelled_before_mintpy = cancel_flag.load(std::sync::atomic::Ordering::Relaxed);
    drop(sbas_cancel_guard);
    if cancelled_before_mintpy {
        return err_response(
            tool_id,
            "INSAR_L2_CANCELLED",
            "local SBAS run was cancelled before starting MintPy L3",
        );
    }

    // [R2-1] Re-verify MintPy subtrees are non-symlinks right before cleanup/write.
    if let Err(err) = reject_symlinked_mintpy_subtrees(&out_dir) {
        return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key));
    }

    let mp = args.mintpy_params.as_ref();
    let mintpy_req = InsarPipelineRunRequest {
        input_dir: out_dir_str.clone(),
        workspace_dir: out_dir_str,
        params: InsarPipelineConfigParams {
            network_coherence_based: mp.and_then(|p| p.coherence_threshold).map(|_| true),
            network_min_coherence: mp.and_then(|p| p.coherence_threshold),
            tropo_method: mp.and_then(|p| p.tropo_method.clone()),
            unwrap_error_method: mp.and_then(|p| p.unwrap_error_method.clone()),
            reference_lalo: mp.and_then(|p| p.reference_lalo.clone()),
            allow_temp_for_test: cfg!(test),
            ..InsarPipelineConfigParams::default()
        },
    };
    match run_pipeline(&runtime.mintpy_runtime, data_dir, &mintpy_req) {
        Ok(mintpy_status) => persist_mintpy_run_result(
            runtime,
            data_dir,
            tool_id,
            &project_id,
            report.pair_count,
            report.completed_pairs,
            report.resumed_pairs,
            &report.warnings,
            mintpy_status,
        ),
        Err(err) => sanitize(
            &json!({
                "ok": false,
                "tool_id": tool_id,
                "project_id": project_id,
                "code": err.code,
                "error": err.context.unwrap_or(err.message_key),
                "sbas_completed": true,
                "run_mintpy_requested": true,
                "mintpy_executed": true,
                "mintpy_status": "failed",
                "pair_count": report.pair_count,
                "completed_pairs": report.completed_pairs,
                "resumed_pairs": report.resumed_pairs,
                "warnings": report.warnings,
            }),
            MAX_SANITIZED_OUTPUT_BYTES,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn persist_mintpy_run_result(
    runtime: &InsarAssistantRuntime,
    data_dir: &Path,
    tool_id: &str,
    project_id: &str,
    pair_count: usize,
    completed_pairs: usize,
    resumed_pairs: usize,
    warnings: &[String],
    mintpy_status: crate::insar_mintpy::InsarPipelineRunStatus,
) -> Value {
    // [R4-2 / R5-2] Record the assistant's MintPy run in manifest.runs (matching GUI)
    // and propagate any persistence failure honestly instead of claiming ok: true.
    let run_entry = InsarProjectRunEntry {
        run_id: mintpy_status.run_id.clone(),
        recipe_id: InsarSopRecipeId::Sop02LocalSbas,
        l2_engine: InsarL2EngineKind::RustLocal,
        created_at: mintpy_status.updated_at.clone(),
        finished_at: Some(mintpy_status.updated_at.clone()),
        final_state: mintpy_status.state.clone(),
        workspace_dir: Some(mintpy_status.workspace_dir.clone()),
        mintpy_dir: Some(mintpy_status.mintpy_dir.clone()),
        snapshot_dir: None,
        param_overrides_snapshot: BTreeMap::new(),
        metrics: InsarRunMetricsSnapshot {
            pair_count: Some(pair_count),
            epoch_count: None,
            ..InsarRunMetricsSnapshot::default()
        },
        mode_quality_status: mintpy_status
            .mode_quality
            .as_ref()
            .map(|q| q.status.clone()),
        mode_quality_verdict_id: mintpy_status
            .mode_quality
            .as_ref()
            .map(|q| q.verdict_id.clone()),
        preview_png_path: None,
        preview_png_data_url: None,
        map_overlay_png_path: None,
        map_overlay_bounds_latlon: None,
        timeseries_base_sha256: mintpy_status.timeseries_base_sha256.clone(),
    };
    if let Err(err) = record_project_run(
        &runtime.project_state,
        data_dir,
        &InsarProjectRecordRunRequest {
            project_id: Some(project_id.to_owned()),
            root_dir: None,
            run: run_entry,
        },
    ) {
        return sanitize(
            &json!({
                "ok": false,
                "tool_id": tool_id,
                "project_id": project_id,
                "run_id": mintpy_status.run_id,
                "code": "INSAR_PROJECT_PERSIST_FAILED",
                "error": format!(
                    "INSAR_PROJECT_PERSIST_FAILED: MintPy inversion completed on disk but failed to record run in project manifest: {}",
                    err.context.unwrap_or(err.message_key)
                ),
                "sbas_completed": true,
                "run_mintpy_requested": true,
                "mintpy_executed": true,
                "mintpy_status": "completed_unpersisted",
                "pair_count": pair_count,
                "completed_pairs": completed_pairs,
                "resumed_pairs": resumed_pairs,
                "warnings": warnings,
            }),
            MAX_SANITIZED_OUTPUT_BYTES,
        );
    }
    runtime.emit_project_updated(
        project_id,
        "local_sbas_mintpy_done",
        Some(&mintpy_status.run_id),
    );
    json!({
        "ok": true,
        "tool_id": tool_id,
        "project_id": project_id,
        "run_id": mintpy_status.run_id,
        "run_mintpy_requested": true,
        "mintpy_executed": true,
        "mintpy_status": mintpy_status,
        "pair_count": pair_count,
        "completed_pairs": completed_pairs,
        "resumed_pairs": resumed_pairs,
        "warnings": warnings,
    })
}

fn verify_overlay_artifact_exists(
    insp: &crate::insar_project::InsarProjectInspection,
    source_kind: &str,
    layer_kind: &str,
    run_id: Option<&str>,
) -> Result<(), (&'static str, String)> {
    match source_kind {
        "local_burst_dinsar" => {
            let metric_key = match layer_kind {
                "los_displacement" => "map_overlay_los_3857_data_url",
                "wrapped_phase" => "map_overlay_phase_3857_data_url",
                "coherence" => "map_overlay_coh_3857_data_url",
                other => {
                    return Err((
                        "INSAR_MAP_OVERLAY_MISSING",
                        format!("layer_kind `{other}` is not produced by local_burst_dinsar"),
                    ))
                }
            };
            let has_overlay = insp
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l2_local_coreg_ifg")
                .and_then(|r| r.metrics.get(metric_key))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if !has_overlay {
                return Err((
                    "INSAR_MAP_OVERLAY_MISSING",
                    format!("missing local_burst_dinsar overlay artifact `{layer_kind}` on disk"),
                ));
            }
            Ok(())
        }
        "local_sbas_mintpy" => {
            // [R2-2] MintPy L3 map overlay strictly renders velocity.
            if layer_kind != "velocity" {
                return Err((
                    "INSAR_MAP_OVERLAY_MISSING",
                    format!(
                        "layer_kind `{layer_kind}` is not supported by local_sbas_mintpy map overlay; only `velocity` is supported"
                    ),
                ));
            }
            let velocity_files = ["mintpy/velocity.h5", "mintpy/geo/geo_velocity.h5"];
            if let Some(target_run_id) = run_id.map(str::trim).filter(|s| !s.is_empty()) {
                let Some(run) = insp
                    .manifest
                    .runs
                    .iter()
                    .find(|r| r.run_id == target_run_id)
                else {
                    return Err((
                        "INSAR_MAP_OVERLAY_MISSING",
                        format!(
                            "local_sbas_mintpy run_id `{target_run_id}` not found in project manifest"
                        ),
                    ));
                };
                // [R4-2] Authoritative on-disk run_status.json takes precedence over
                // manifest.runs when checking which MintPy run is currently staged.
                let disk_active_run_id = insp
                    .manifest
                    .linked_mintpy_workspace_dir
                    .as_deref()
                    .and_then(|ws| {
                        let status_path = Path::new(ws).join("mintpy/.eostage/run_status.json");
                        let md = fs::symlink_metadata(&status_path).ok()?;
                        if md.file_type().is_symlink() || !md.is_file() {
                            return None;
                        }
                        let raw = fs::read_to_string(&status_path).ok()?;
                        let parsed: Value = serde_json::from_str(&raw).ok()?;
                        parsed
                            .get("run_id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                    });
                let latest_run_id = disk_active_run_id.as_deref().or_else(|| {
                    insp.manifest
                        .runs
                        .iter()
                        .max_by(|a, b| a.finished_at.cmp(&b.finished_at))
                        .map(|r| r.run_id.as_str())
                });
                if latest_run_id.is_some_and(|latest| latest != target_run_id) {
                    return Err((
                        "INSAR_MAP_OVERLAY_RUN_NOT_ACTIVE",
                        format!(
                            "local_sbas_mintpy run_id `{target_run_id}` is not the active MintPy run staged for map display"
                        ),
                    ));
                }
                if let (Some(run_ws), Some(active_ws)) = (
                    run.workspace_dir.as_deref(),
                    insp.manifest.linked_mintpy_workspace_dir.as_deref(),
                ) {
                    if run_ws.trim() != active_ws.trim() {
                        return Err((
                            "INSAR_MAP_OVERLAY_RUN_NOT_ACTIVE",
                            format!(
                                "local_sbas_mintpy run_id `{target_run_id}` does not match the linked active workspace"
                            ),
                        ));
                    }
                }
                let run_has_preview = run
                    .preview_png_data_url
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                let run_has_vel_file = run.mintpy_dir.as_deref().is_some_and(|md| {
                    let base = Path::new(md);
                    base.join("velocity.h5").is_file() || base.join("geo/geo_velocity.h5").is_file()
                });
                if !run_has_preview && !run_has_vel_file {
                    return Err((
                        "INSAR_MAP_OVERLAY_MISSING",
                        format!(
                            "missing velocity artifact for local_sbas_mintpy run_id `{target_run_id}`"
                        ),
                    ));
                }
                return Ok(());
            }
            let ws_has_file = insp
                .manifest
                .linked_mintpy_workspace_dir
                .as_deref()
                .is_some_and(|ws| {
                    let base = Path::new(ws);
                    velocity_files.iter().any(|rel| base.join(rel).is_file())
                });
            let run_has_preview = insp.manifest.runs.iter().any(|r| {
                r.preview_png_data_url
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
            });
            if !ws_has_file && !run_has_preview {
                return Err((
                    "INSAR_MAP_OVERLAY_MISSING",
                    "missing local_sbas_mintpy velocity artifact on disk".to_owned(),
                ));
            }
            Ok(())
        }
        "hyp3_dinsar" => {
            let png_filename = match layer_kind {
                "los_displacement" => "los_displacement_3857.png",
                "wrapped_phase" => "wrapped_phase_3857.png",
                "coherence" => "coherence_3857.png",
                other => {
                    return Err((
                        "INSAR_MAP_OVERLAY_MISSING",
                        format!("layer_kind `{other}` is not produced by hyp3_dinsar"),
                    ))
                }
            };
            let is_valid_dinsar_ws = |dir: &Path| -> bool {
                let manifest_path = dir.join(crate::insar_dinsar::DINSAR_MANIFEST_FILENAME);
                let png_path = dir.join(png_filename);
                let manifest_ok = fs::symlink_metadata(&manifest_path)
                    .map(|m| !m.file_type().is_symlink() && m.is_file())
                    .unwrap_or(false);
                let png_ok = fs::symlink_metadata(&png_path)
                    .map(|m| !m.file_type().is_symlink() && m.is_file())
                    .unwrap_or(false);
                if !manifest_ok || !png_ok {
                    return false;
                }
                fs::read_to_string(&manifest_path)
                    .ok()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|v| {
                        v.get("source_kind")
                            .and_then(Value::as_str)
                            .map(|s| s == "hyp3_dinsar")
                    })
                    .unwrap_or(false)
            };

            if let Some(target_run_id) = run_id.map(str::trim).filter(|s| !s.is_empty()) {
                let Some(run) = insp
                    .manifest
                    .runs
                    .iter()
                    .find(|r| r.run_id == target_run_id)
                else {
                    return Err((
                        "INSAR_MAP_OVERLAY_MISSING",
                        format!(
                            "hyp3_dinsar run_id `{target_run_id}` not found in project manifest"
                        ),
                    ));
                };
                let ok = run
                    .workspace_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|ws| is_valid_dinsar_ws(Path::new(ws)));
                if !ok {
                    return Err((
                        "INSAR_MAP_OVERLAY_MISSING",
                        format!(
                            "missing hyp3_dinsar manifest or overlay `{png_filename}` for run_id `{target_run_id}`"
                        ),
                    ));
                }
                return Ok(());
            }

            let mut candidate_dirs: Vec<PathBuf> = Vec::new();
            if let Some(ws) = insp
                .manifest
                .linked_mintpy_workspace_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                candidate_dirs.push(PathBuf::from(ws));
            }
            for run in insp.manifest.runs.iter().rev() {
                if let Some(ws) = run
                    .workspace_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    candidate_dirs.push(PathBuf::from(ws));
                }
            }
            let proj_root = Path::new(&insp.manifest.root_dir);
            candidate_dirs.push(proj_root.to_path_buf());
            for bucket in ["04_TimeSeries_Products", "03_Ifg_Stacks"] {
                let bdir = proj_root.join(bucket);
                if let Ok(entries) = fs::read_dir(&bdir) {
                    for entry in entries.flatten().take(32) {
                        let p = entry.path();
                        if fs::symlink_metadata(&p)
                            .map(|m| !m.file_type().is_symlink() && m.is_dir())
                            .unwrap_or(false)
                        {
                            candidate_dirs.push(p);
                        }
                    }
                }
            }
            if candidate_dirs.iter().any(|d| is_valid_dinsar_ws(d)) {
                Ok(())
            } else {
                Err((
                    "INSAR_MAP_OVERLAY_MISSING",
                    format!(
                        "missing hyp3_dinsar dinsar_pair_manifest.json or overlay `{png_filename}` on disk"
                    ),
                ))
            }
        }
        other => Err((
            "INSAR_MAP_OVERLAY_MISSING",
            format!("unsupported source_kind `{other}`"),
        )),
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
    let insp = match inspect_project_readonly(
        &runtime.project_state,
        &runtime.ifg_state,
        data_dir,
        &InsarProjectInspectRequest {
            project_id: args.project_id.clone(),
            root_dir: args.root_dir.clone(),
        },
    ) {
        Ok(i) => i,
        Err(err) => {
            return err_response(tool_id, &err.code, err.context.unwrap_or(err.message_key))
        }
    };
    if let Err((code, reason)) = verify_overlay_artifact_exists(
        &insp,
        &args.source_kind,
        &args.layer_kind,
        args.run_id.as_deref(),
    ) {
        return err_response(tool_id, code, reason);
    }
    let project_id = insp.manifest.project_id;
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

fn token_contains_local_path_or_secret(tok: &str) -> (&'static str, bool) {
    let lower = tok.to_ascii_lowercase();
    if lower.contains("signature=")
        || lower.contains("x-amz-security-token=")
        || lower.contains("access_token=")
        || lower.contains("api_key=")
        || lower.contains("token=")
    {
        return ("[redacted]", true);
    }
    let stripped = tok
        .trim_start_matches(['\'', '"', '(', '[', '{', '<', '`'])
        .trim_end_matches([
            '\'', '"', ')', ']', '}', '>', '`', ',', ';', ':', '.', '!', '?',
        ]);
    let lower_s = stripped.to_ascii_lowercase();
    let has_unix_abs = lower_s.contains("/users/")
        || lower_s.contains("/volumes/")
        || lower_s.contains("/home/")
        || lower_s.contains("/private/")
        || lower_s.contains("/var/")
        || lower_s.contains("/tmp/")
        || lower_s.contains("·users·")
        || lower_s.contains("·volumes·")
        || lower_s.contains("·home·")
        || lower_s.contains("·private·")
        || lower_s.contains("·var·")
        || lower_s.contains("·tmp·");
    let has_unc = stripped.contains("\\\\") || stripped.starts_with("//");
    let has_win_drive = stripped
        .as_bytes()
        .windows(3)
        .any(|w| w[0].is_ascii_alphabetic() && w[1] == b':' && (w[2] == b'\\' || w[2] == b'/'));
    if has_unix_abs || has_unc || has_win_drive {
        return ("[local]", true);
    }
    ("", false)
}

fn is_quote_boundary_after(next: Option<char>) -> bool {
    match next {
        None => true,
        Some(c) => {
            c.is_whitespace() || matches!(c, ':' | ',' | ';' | ')' | ']' | '}' | '!' | '?' | '.')
        }
    }
}

fn redact_quoted_local_spans(text: &str) -> String {
    // [R3-5 / R4-3 / R5-3 / R6-1] Replace complete single-quoted '...' and
    // double-quoted "..." spans containing local path prefixes BEFORE whitespace
    // splitting. Once a candidate span matches a local path prefix, conservatively
    // extend to the furthest matching quote on the same line (without stopping early
    // at interior quotes whose intervening text lacks path separators) so paths like
    // 'D:/James' Clients' Reports/scene.tif' or 'D:/Data/James' photo.tif' never leak.
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' || ch == '"' {
            let mut j = i + 1;
            let mut matched_end: Option<usize> = None;
            while j < chars.len() && chars[j] != '\n' {
                if chars[j] == ch && is_quote_boundary_after(chars.get(j + 1).copied()) {
                    let inner: String = chars[i + 1..j].iter().collect();
                    if token_contains_local_path_or_secret(&inner).1 {
                        let mut best = j;
                        let mut scan = j + 1;
                        while scan < chars.len() && chars[scan] != '\n' {
                            if chars[scan] == ch {
                                best = scan;
                            }
                            scan += 1;
                        }
                        matched_end = Some(best);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(end) = matched_end {
                out.push_str("[local]");
                i = end + 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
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
    let pre = redact_quoted_local_spans(text);
    let mut out = String::with_capacity(pre.len());
    for chunk in pre.split_inclusive(char::is_whitespace) {
        let trimmed = chunk.trim_end_matches(char::is_whitespace);
        let ws = &chunk[trimmed.len()..];
        let (replacement, hit) = token_contains_local_path_or_secret(trimmed);
        if hit {
            out.push_str(replacement);
        } else {
            out.push_str(trimmed);
        }
        out.push_str(ws);
    }
    out
}

fn sanitize_recursive(value: &Value) -> Value {
    // [R2-5] Scrub prose paths/tokens FIRST before gee_cloud_suite::sanitize_for_agent_trace
    // replaces `/` with `·`, which would otherwise defeat slash-based redaction!
    let pre_scrubbed = match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), sanitize_recursive(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_recursive).collect()),
        Value::String(s) => Value::String(scrub_prose(s)),
        other => other.clone(),
    };
    crate::gee_cloud_suite::sanitize_for_agent_trace(&pre_scrubbed)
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
    use crate::hyp3::{write_atomic_json, HYP3_JOBS_FILENAME};
    use crate::insar_project::{create_project, InsarProjectCreateRequest, InsarSopRecipeId};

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

    fn snapshot_dir_recursive(root: &Path) -> Vec<(String, u64, u128)> {
        fn walk(base: &Path, cur: &Path, out: &mut Vec<(String, u64, u128)>) {
            if let Ok(entries) = fs::read_dir(cur) {
                for e in entries.flatten() {
                    let p = e.path();
                    let rel = p
                        .strip_prefix(base)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .into_owned();
                    let md = fs::symlink_metadata(&p).unwrap();
                    if md.is_dir() {
                        out.push((format!("{rel}/"), 0, 0));
                        walk(base, &p, out);
                    } else {
                        let mtime = md
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        out.push((rel, md.len(), mtime));
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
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
        let tools = extension_tools();
        assert_eq!(tools.len(), 7);
        let inspect = tools
            .iter()
            .find(|t| t.name == "insar_project_inspect_qc")
            .unwrap();
        assert!(
            inspect.parameters["properties"]
                .get("metrics_override")
                .is_none(),
            "metrics_override must be removed from production schema"
        );
    }

    #[test]
    fn read_only_tools_perform_zero_writes_even_with_pending_hyp3_backfill() {
        let base = temp_dir("ro_zero_write_backfill");
        let data_dir = base.join("data");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&proj_dir).unwrap();

        // [R2-7] Seed a REAL deserializable Hyp3TrackedJob so backfill is non-vacuous.
        let fake_zip = proj_dir.join("S1_303048_IW2_20260913_20260925_VV_INT80_A36F.zip");
        fs::write(&fake_zip, b"fake").unwrap();
        let mut local_downloads = BTreeMap::new();
        local_downloads.insert(
            "S1_303048_IW2_20260913_20260925_VV_INT80_A36F.zip".to_owned(),
            json!({
                "saved_path": fake_zip.to_string_lossy(),
                "bytes_written": 4,
                "downloaded_at": "2026-11-23T00:10:00Z",
                "task_id": null,
                "exists_on_disk": true,
                "product_manifest": null
            }),
        );
        write_atomic_json(
            &data_dir.join(HYP3_JOBS_FILENAME),
            &json!({
                "schema_version": 1,
                "jobs": [{
                    "deployment": "basic",
                    "last_synced_at": "2026-11-23T00:05:00Z",
                    "local_project_name": "backfill-batch",
                    "local_downloads": local_downloads,
                    "job": {
                        "job_id": "job-backfill-test",
                        "job_type": "INSAR_ISCE_BURST",
                        "name": "backfill-batch",
                        "status_code": "SUCCEEDED",
                        "request_time": "2026-11-23T00:00:00Z",
                        "job_parameters": {},
                        "files": [],
                        "browse_images": [],
                        "thumbnail_images": [],
                        "logs": []
                    }
                }]
            }),
        )
        .unwrap();

        let rt = InsarAssistantRuntime::default();
        let created = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "Linked".to_owned(),
                root_dir: proj_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: None,
                linked_manifest_id: Some("hyp3:backfill-batch".to_owned()),
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let before_data = snapshot_dir_recursive(&data_dir);
        let before_proj = snapshot_dir_recursive(&proj_dir);

        let res = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": created.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(res["ok"], true);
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

        assert_eq!(snapshot_dir_recursive(&data_dir), before_data);
        assert_eq!(snapshot_dir_recursive(&proj_dir), before_proj);
        assert!(
            !data_dir.join("ifg_product_manifest.v1.json").exists(),
            "readonly inspect must never write ifg_product_manifest.v1.json"
        );
        // Non-vacuous proof: normal list_manifests WITH backfill decodes & persists it!
        let backfilled = rt.ifg_state.list_manifests(&data_dir).unwrap();
        assert_eq!(backfilled.reconciled_hyp3_count, 1);
        assert!(data_dir.join("ifg_product_manifest.v1.json").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn validates_paths_subswaths_and_rejects_traversal_unc_drive_rel_and_symlinks() {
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

        for bad_path in [
            "\\\\server\\share\\proj",
            "//server/share/proj",
            "\\\\?\\C:\\proj",
            "C:relative_dir",
        ] {
            let err = validate_input(
                "insar_project_create_or_configure",
                &json!({ "name": "bad", "root_dir": bad_path }),
            )
            .unwrap_or_else(|| panic!("expected rejection for {bad_path}"));
            assert_eq!(err["code"], "INSAR_PROJECT_OUTSIDE_ROOT", "for {bad_path}");
        }

        let sys_err = validate_input(
            "insar_project_create_or_configure",
            &json!({ "name": "sys", "root_dir": "/etc/evil_proj" }),
        )
        .expect("system dir must fail pre-approval");
        assert_eq!(sys_err["code"], "INSAR_PROJECT_OUTSIDE_ROOT");

        // [R2-8] Cross-platform Windows drive roots and system directories must fail pre-approval.
        for win_bad in [
            "C:/",
            "C:\\Windows",
            "C:/Windows/System32",
            "C:\\Program Files\\EOStage",
            "C:/ProgramData/foo",
        ] {
            let win_err = validate_input(
                "insar_project_create_or_configure",
                &json!({ "name": "winbad", "root_dir": win_bad }),
            )
            .unwrap_or_else(|| panic!("expected rejection for {win_bad}"));
            assert_eq!(
                win_err["code"], "INSAR_PROJECT_OUTSIDE_ROOT",
                "for {win_bad}"
            );
        }

        let tmp_abs = std::env::temp_dir();
        let a_tiff = tmp_abs.join("a.tiff").to_string_lossy().into_owned();
        let a_xml = tmp_abs.join("a.xml").to_string_lossy().into_owned();
        let b_tiff = tmp_abs.join("b.tiff").to_string_lossy().into_owned();
        let b_xml = tmp_abs.join("b.xml").to_string_lossy().into_owned();

        let ok_sw = validate_input(
            "insar_preflight_local_dinsar",
            &json!({
                "master_tiff": a_tiff,
                "master_xml": a_xml,
                "secondary_tiff": b_tiff,
                "secondary_xml": b_xml,
                "subswaths": ["IW1", "IW2"]
            }),
        );
        assert!(
            ok_sw.is_none(),
            "Phase 3A subswaths must now be accepted on D-InSAR tools: {ok_sw:?}"
        );

        let dup_sw = validate_input(
            "insar_preflight_local_dinsar",
            &json!({
                "master_tiff": a_tiff,
                "master_xml": a_xml,
                "secondary_tiff": b_tiff,
                "secondary_xml": b_xml,
                "subswaths": ["IW1", "IW1"]
            }),
        )
        .expect("duplicate subswaths must fail");
        assert!(dup_sw["error"].as_str().unwrap().contains("duplicate"));

        let sbas_multi_sw = validate_input(
            "insar_preflight_local_sbas",
            &json!({
                "epochs": [
                    { "tiff_path": a_tiff, "xml_path": a_xml },
                    { "tiff_path": b_tiff, "xml_path": b_xml }
                ],
                "subswaths": ["IW1", "IW2"]
            }),
        )
        .expect("multi-subswath SBAS must still fail honestly");
        assert!(sbas_multi_sw["error"].as_str().unwrap().contains("SBAS"));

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
                &json!({ "name": "sym", "root_dir": sym_dir.to_string_lossy() }),
            )
            .expect("symlink root must fail");
            assert_eq!(err["code"], "INSAR_PROJECT_OUTSIDE_ROOT");
            let _ = fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn sanitize_strips_quoted_and_inline_local_paths_tokens_and_caps_at_24kib() {
        let noisy = json!({
            "ok": true,
            "tool_id": "insar_project_inspect_qc",
            "note": concat!("Failed reading /", "Users/alice/secret.tif and 'D:/Private/scene.tif'"),
            "quoted_unix": concat!("error on '/", "Volumes/SSD_512GB/secret/a.tif': unreadable"),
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
        assert!(serialized.len() <= MAX_SANITIZED_OUTPUT_BYTES);
        assert!(!serialized.contains(concat!("/", "Users/alice")));
        assert!(!serialized.contains("D:/Private/scene.tif"));
        assert!(!serialized.contains(concat!("/", "Volumes/SSD_512GB")));
        assert!(!serialized.contains("SSD_512GB"));
        assert!(!serialized.contains("secret"));
        assert!(!serialized.contains("Private"));
        assert!(!serialized.contains("scene.tif"));
        assert!(!serialized.contains("SECRET123"));
        assert_eq!(clean["truncated"], true);

        // Also ensure middle-dot-obfuscated path tokens are redacted.
        let dotted = sanitize(
            &json!({ "msg": "error on ·Volumes·SSD_512GB·secret·a.tif" }),
            MAX_SANITIZED_OUTPUT_BYTES,
        );
        let dotted_s = serde_json::to_string(&dotted).unwrap();
        assert!(!dotted_s.contains("SSD_512GB"));
        assert!(!dotted_s.contains("secret"));

        // [R3-5] Quoted local paths containing spaces MUST be redacted as a single token.
        let spaced = sanitize(
            &json!({
                "win": "Failed opening 'D:/My Data/scene.tif'!",
                "mac": concat!("Missing \"/", "Volumes/My Drive/sub/a.tif\" on host")
            }),
            MAX_SANITIZED_OUTPUT_BYTES,
        );
        let spaced_s = serde_json::to_string(&spaced).unwrap();
        assert!(!spaced_s.contains("My Data"));
        assert!(!spaced_s.contains("Data/scene.tif"));
        assert!(!spaced_s.contains("My Drive"));
        assert!(!spaced_s.contains("Drive/sub/a.tif"));
        assert!(!spaced_s.contains("scene.tif"));
        assert!(!spaced_s.contains("a.tif"));

        // [R4-3 / R5-3 / R6-1] Paths with embedded apostrophes (mid-word, before space,
        // multiple apostrophes, or separator-free tail) inside single quotes must redact completely.
        let apos = sanitize(
            &json!({
                "bob": "Failed opening 'D:/Bob's Data/scene.tif': missing",
                "james": "Failed opening 'D:/James' Data/scene.tif': missing",
                "james_multi": "Failed opening 'D:/James' Clients' Reports/scene.tif': missing",
                "james_tail": "Failed opening 'D:/Data/James' photo.tif': missing"
            }),
            MAX_SANITIZED_OUTPUT_BYTES,
        );
        let apos_s = serde_json::to_string(&apos).unwrap();
        assert!(!apos_s.contains("Bob"));
        assert!(!apos_s.contains("James"));
        assert!(!apos_s.contains("Clients"));
        assert!(!apos_s.contains("Reports"));
        assert!(!apos_s.contains("Data"));
        assert!(!apos_s.contains("photo.tif"));
        assert!(!apos_s.contains("scene.tif"));
    }

    #[test]
    fn persist_mintpy_run_result_propagates_manifest_write_failure_honestly() {
        let base = temp_dir("r52_persist_fail");
        let data_dir = base.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let emitted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let emitted_c = Arc::clone(&emitted);
        let rt = InsarAssistantRuntime::default().with_emitter(Arc::new(move |evt, _| {
            if let Ok(mut g) = emitted_c.lock() {
                g.push(evt.to_owned());
            }
        }));
        let status = crate::insar_mintpy::InsarPipelineRunStatus {
            run_id: "run-unpersisted".to_owned(),
            workspace_dir: base.join("ws").to_string_lossy().into_owned(),
            mintpy_dir: base.join("ws/mintpy").to_string_lossy().into_owned(),
            state: "completed".to_owned(),
            current_step: None,
            stages: Vec::new(),
            cfg_path: String::new(),
            timeseries_base_path: None,
            timeseries_base_sha256: None,
            peak_memory_bytes: None,
            mode_quality: None,
            custom_cfg_hash: None,
            custom_cfg_tropo: None,
            updated_at: "2026-12-25T00:00:00Z".to_owned(),
            error: None,
            logs_tail: Vec::new(),
        };
        let res = persist_mintpy_run_result(
            &rt,
            &data_dir,
            "insar_run_local_sbas_and_mintpy",
            "nonexistent-project-id",
            1,
            1,
            0,
            &[],
            status,
        );
        assert_eq!(res["ok"], false);
        assert_eq!(res["code"], "INSAR_PROJECT_PERSIST_FAILED");
        assert_eq!(res["mintpy_executed"], true);
        assert_eq!(res["mintpy_status"], "completed_unpersisted");
        assert!(res["error"]
            .as_str()
            .unwrap_or("")
            .contains("MintPy inversion completed on disk"));
        assert!(emitted.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inspect_qc_reads_real_on_disk_xiongba_and_dingri_fixtures() {
        let base = temp_dir("real_disk_qc");
        let data_dir = base.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let rt = InsarAssistantRuntime::default();

        // --- Fixture 1: Xiongba SOP-02 with mode_quality.json (`dem_correlation.no = 0.706`) ---
        let xb_dir = base.join("xiongba");
        fs::create_dir_all(xb_dir.join("04_Inversion_Runs/mintpy/.eostage")).unwrap();
        let xb = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "Xiongba".to_owned(),
                root_dir: xb_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(
                    xb_dir
                        .join("04_Inversion_Runs")
                        .to_string_lossy()
                        .into_owned(),
                ),
                aoi_summary: None,
            },
        )
        .unwrap();
        write_atomic_json(
            &xb_dir.join("04_Inversion_Runs/mintpy/.eostage/mode_quality.json"),
            &json!({
                "schema_version": 2,
                "contract_version": 2,
                "verdict_id": "v-xb-1",
                "status": "RISK",
                "base_mode": "no",
                "corrected_mode": "no",
                "reasons": [],
                "metrics": {
                    "dem_correlation": { "no": 0.706, "corrected": -0.087 },
                    "stable_rms": { "no_median_mm": 4.2, "corrected_median_mm": 2.1 }
                }
            }),
        )
        .unwrap();
        let xb_qc = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": xb.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(xb_qc["ok"], true);
        let xb_findings = xb_qc["findings"].as_array().unwrap();
        assert!(xb_findings
            .iter()
            .any(|f| f["code"] == "INSAR_TROPO_ELEVATION_CORR_HIGH"));
        let xb_sugs = xb_qc["param_suggestions"].as_array().unwrap();
        assert!(xb_sugs
            .iter()
            .any(|s| s["key"] == "tropoMethod" && s["suggested_value"] == "height_correlation"));

        // --- Fixture 2: Dingri SOP-01 with real burst_ifg_qc.json schema ---
        let dg_dir = base.join("dingri");
        let dg_pair = dg_dir.join("03_Ifg_Stacks/20250101_20250113_IW1_000100_VV_nb2");
        fs::create_dir_all(&dg_pair).unwrap();
        let dg = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "Dingri".to_owned(),
                root_dir: dg_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        write_atomic_json(
            &dg_pair.join("burst_ifg_qc.json"),
            &json!({
                "schema_version": 1,
                "master_burst_id": "m1",
                "secondary_burst_id": "s1",
                "platform": "S1A",
                "subswath": "IW1",
                "polarization": "VV",
                "pass_direction": "DESCENDING",
                "master_date": "2025-01-01",
                "secondary_date": "2025-01-13",
                "radar_wavelength_m": 0.05546576,
                "multilook": [10, 2],
                "coherence_window": [5, 5],
                "output_shape": [100, 100],
                "footprint_wgs84_bbox": [87.0, 28.0, 87.5, 28.5],
                "temporal_baseline_days": 12.0,
                "perp_baseline_m": 55.0,
                "parallel_baseline_m": 10.0,
                "master_orbit_source": "POEORB",
                "secondary_orbit_source": "POEORB",
                "dem_source": "COP30",
                "dem_coverage_ratio": 0.82,
                "mean_range_offset_px": 0.0,
                "mean_azimuth_offset_px": 0.0,
                "coreg_lut_max_residual_px": 0.02,
                "warnings": ["PARTIAL_DEM_COVERAGE", "ESD_LOW_CONFIDENCE_SKIPPED"],
                "valid_pixel_ratio": 0.9,
                "mean_coherence": 0.45,
                "median_coherence": 0.42,
                "p90_coherence": 0.72,
                "esd_qc": {
                    "burst_count": 2,
                    "esd_applied": false,
                    "esd_azimuth_offset_px": 0.05,
                    "esd_coherence": 0.22,
                    "esd_overlap_pixels": 1200,
                    "esd_iterations": 0,
                    "warnings": ["ESD_LOW_CONFIDENCE_SKIPPED"]
                },
                "unwrap_qc": {
                    "unwrapper": "mcf",
                    "unwrapped_valid_ratio": 0.7,
                    "residue_count": 120,
                    "residue_density": 0.012,
                    "connected_components": 4,
                    "main_component_ratio": 0.65,
                    "re_wrapped_rmse_rad": 0.1,
                    "reference_pixel": [10, 10],
                    "reference_latlon": [28.2, 87.2],
                    "los_min_mm": -120.0,
                    "los_max_mm": 80.0,
                    "los_mean_mm": -3.0,
                    "los_p98_abs_mm": 90.0
                },
                "elapsed_ms_by_stage": {},
                "total_elapsed_ms": 1500,
                "artifacts": []
            }),
        )
        .unwrap();
        let dg_qc = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": dg.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(dg_qc["ok"], true);
        let dg_findings = dg_qc["findings"].as_array().unwrap();
        assert!(dg_findings
            .iter()
            .any(|f| f["code"] == "INSAR_DEM_LOW_COVERAGE"));
        assert!(dg_findings
            .iter()
            .any(|f| f["code"] == "INSAR_ESD_CONVERGENCE_WARN"));
        assert!(dg_findings
            .iter()
            .any(|f| f["code"] == "INSAR_UNWRAP_DISCONNECTED"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn plan_digest_is_fail_closed_when_missing_or_tampered() {
        let tmp_abs = std::env::temp_dir();
        let a = json!({
            "project_id": "p1",
            "epochs": [
                {
                    "tiff_path": tmp_abs.join("a.tif").to_string_lossy(),
                    "xml_path": tmp_abs.join("a.xml").to_string_lossy()
                },
                {
                    "tiff_path": tmp_abs.join("b.tif").to_string_lossy(),
                    "xml_path": tmp_abs.join("b.xml").to_string_lossy()
                }
            ],
            "coherence_threshold": 0.25,
            "dem_path": tmp_abs.join("dem_v1.tif").to_string_lossy(),
            "mintpy_params": { "tropo_method": "no" }
        });
        // Missing digest MUST fail closed.
        let missing_err = validate_execution_input("insar_run_local_sbas_and_mintpy", &a)
            .expect("missing digest must fail closed");
        assert_eq!(missing_err["code"], "AGENT_APPROVAL_REQUIRED");

        // Tampering mintpy_params MUST fail digest verification.
        let da = compute_plan_digest("insar_run_local_sbas_and_mintpy", &a);
        let mut tampered = a.clone();
        tampered[PLAN_DIGEST_FIELD] = Value::String(da.clone());
        tampered["mintpy_params"]["tropo_method"] = json!("height_correlation");
        let tamper_err = validate_execution_input("insar_run_local_sbas_and_mintpy", &tampered)
            .expect("tampered mintpy_params must fail");
        assert_eq!(tamper_err["code"], "AGENT_APPROVAL_REQUIRED");

        let mut valid = a;
        valid[PLAN_DIGEST_FIELD] = Value::String(da);
        assert!(validate_execution_input("insar_run_local_sbas_and_mintpy", &valid).is_none());
    }

    #[test]
    fn create_or_configure_applies_create_overrides_and_push_verifies_artifacts() {
        let base = temp_dir("create_and_push");
        let data_dir = base.join("data");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&data_dir).unwrap();
        let rt = InsarAssistantRuntime::default();

        let created = execute(
            "insar_project_create_or_configure",
            &json!({
                "name": "Configured",
                "root_dir": proj_dir.to_string_lossy(),
                "active_recipe_id": "sop_01_local_dinsar",
                "param_overrides": { "unwrap_method": "quality_guided" },
                "dem_path": base.join("dem.tif").to_string_lossy()
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(created["ok"], true);
        assert_eq!(created["configured"], true);
        let pid = created["project_id"].as_str().unwrap().to_owned();

        let insp = inspect_project_readonly(
            &rt.project_state,
            &rt.ifg_state,
            &data_dir,
            &InsarProjectInspectRequest {
                project_id: Some(pid.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        assert_eq!(
            insp.manifest.param_overrides.get("unwrap_method"),
            Some(&json!("quality_guided"))
        );
        assert_eq!(
            insp.manifest
                .local_burst_inputs
                .as_ref()
                .and_then(|b| b.dem_path.as_deref()),
            Some(base.join("dem.tif").to_string_lossy().as_ref())
        );

        // Push result to map MUST fail honestly when overlay artifact does not exist.
        let missing_overlay = execute(
            "insar_push_result_to_map",
            &json!({
                "project_id": pid,
                "source_kind": "local_burst_dinsar",
                "layer_kind": "los_displacement"
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(missing_overlay["ok"], false);
        assert_eq!(missing_overlay["code"], "INSAR_MAP_OVERLAY_MISSING");

        // [R2-2] local_sbas_mintpy strictly allows velocity only and validates run_id.
        for bad_layer in ["wrapped_phase", "coherence", "los_displacement"] {
            let err = execute(
                "insar_push_result_to_map",
                &json!({
                    "project_id": pid,
                    "source_kind": "local_sbas_mintpy",
                    "layer_kind": bad_layer
                }),
                &data_dir,
                &rt,
            );
            assert_eq!(err["ok"], false);
            assert_eq!(err["code"], "INSAR_MAP_OVERLAY_MISSING");
        }
        let bad_run = execute(
            "insar_push_result_to_map",
            &json!({
                "project_id": pid,
                "source_kind": "local_sbas_mintpy",
                "layer_kind": "velocity",
                "run_id": "nonexistent-run"
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(bad_run["ok"], false);
        assert_eq!(bad_run["code"], "INSAR_MAP_OVERLAY_MISSING");

        // [R2-6] Invalid param_overrides on mode=create MUST fail atomically with zero dir/index.
        let bad_proj_dir = base.join("never_created_atomic");
        let bad_create = execute(
            "insar_project_create_or_configure",
            &json!({
                "name": "AtomicBad",
                "root_dir": bad_proj_dir.to_string_lossy(),
                "active_recipe_id": "sop_01_local_dinsar",
                "param_overrides": { "unwrap_method": "totally_invalid_mode" }
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(bad_create["ok"], false);
        assert!(!bad_proj_dir.exists());
        let listed = crate::insar_project::list_projects(&rt.project_state, &data_dir).unwrap();
        assert!(listed.iter().all(|e| e.name != "AtomicBad"));
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn run_local_sbas_rejects_symlinked_output_bucket() {
        use std::os::unix::fs::symlink;
        let base = temp_dir("sbas_sym_bucket");
        let data_dir = base.join("data");
        let proj_dir = base.join("proj");
        let escape_dir = base.join("escape");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&escape_dir).unwrap();
        let rt = InsarAssistantRuntime::default();
        let proj = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "SymTest".to_owned(),
                root_dir: proj_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let bucket = proj_dir.join("03_Ifg_Stacks");
        fs::remove_dir_all(&bucket).unwrap();
        symlink(&escape_dir, &bucket).unwrap();

        let res = execute(
            "insar_run_local_sbas_and_mintpy",
            &json!({
                "project_id": proj.project_id,
                "epochs": [
                    { "tiff_path": base.join("a.tif").to_string_lossy(), "xml_path": base.join("a.xml").to_string_lossy() },
                    { "tiff_path": base.join("b.tif").to_string_lossy(), "xml_path": base.join("b.xml").to_string_lossy() }
                ]
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(res["ok"], false);
        assert_eq!(res["code"], "INSAR_L2_UNSAFE_PATH");
        assert!(escape_dir.read_dir().unwrap().next().is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn run_local_sbas_rejects_symlinked_mintpy_subtree() {
        use std::os::unix::fs::symlink;
        let base = temp_dir("sbas_sym_mintpy");
        let data_dir = base.join("data");
        let proj_dir = base.join("proj");
        let escape_dir = base.join("escape");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&escape_dir).unwrap();
        let rt = InsarAssistantRuntime::default();
        let proj = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "SymMintpy".to_owned(),
                root_dir: proj_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let sbas_dir = proj_dir.join("03_Ifg_Stacks/local_sbas_stack");
        fs::create_dir_all(&sbas_dir).unwrap();
        symlink(&escape_dir, sbas_dir.join("mintpy")).unwrap();

        let res = execute(
            "insar_run_local_sbas_and_mintpy",
            &json!({
                "project_id": proj.project_id,
                "run_mintpy": true,
                "epochs": [
                    { "tiff_path": base.join("a.tif").to_string_lossy(), "xml_path": base.join("a.xml").to_string_lossy() },
                    { "tiff_path": base.join("b.tif").to_string_lossy(), "xml_path": base.join("b.xml").to_string_lossy() }
                ]
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(res["ok"], false);
        assert_eq!(res["code"], "INSAR_UNSAFE_PATH");
        assert!(escape_dir.read_dir().unwrap().next().is_none());

        // [R3-1] Non-existent planned local_sbas_stack MUST pass reject_symlinked_mintpy_subtrees!
        let fresh_ws = proj_dir.join("03_Ifg_Stacks/never_created_sbas_stack");
        assert!(
            reject_symlinked_mintpy_subtrees(&fresh_ws).is_ok(),
            "planned non-existent workspace must pass symlink pre-check"
        );

        // [R3-2] Real mintpy/ dir with symlinked mintpy/.eostage MUST be rejected!
        let real_ws = proj_dir.join("03_Ifg_Stacks/real_mintpy_ws");
        fs::create_dir_all(real_ws.join("mintpy")).unwrap();
        symlink(&escape_dir, real_ws.join("mintpy/.eostage")).unwrap();
        let sym_err = reject_symlinked_mintpy_subtrees(&real_ws)
            .expect_err("symlinked mintpy/.eostage must be rejected");
        assert_eq!(sym_err.code, "INSAR_UNSAFE_PATH");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn push_result_to_map_rejects_inactive_historical_mintpy_run_id() {
        let base = temp_dir("push_inactive_run");
        let data_dir = base.join("data");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&data_dir).unwrap();
        let rt = InsarAssistantRuntime::default();
        let created = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "MultiRun".to_owned(),
                root_dir: proj_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(
                    proj_dir.join("ws_b").to_string_lossy().into_owned(),
                ),
                aoi_summary: None,
            },
        )
        .unwrap();
        fs::create_dir_all(proj_dir.join("ws_b/mintpy")).unwrap();
        fs::write(proj_dir.join("ws_b/mintpy/velocity.h5"), b"vel").unwrap();
        let manifest_path = proj_dir.join("project.eostage.json");
        let mut manifest: Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest["runs"] = json!([
            {
                "run_id": "run-old",
                "created_at": "2026-10-01T00:00:00Z",
                "finished_at": "2026-10-01T01:00:00Z",
                "final_state": "completed",
                "recipe_id": "sop_02_local_sbas",
                "l2_engine": "rust_local",
                "workspace_dir": proj_dir.join("ws_a").to_string_lossy(),
                "mintpy_dir": proj_dir.join("ws_a/mintpy").to_string_lossy(),
                "param_overrides_snapshot": {},
                "metrics": {}
            },
            {
                "run_id": "run-active",
                "created_at": "2026-10-02T00:00:00Z",
                "finished_at": "2026-10-02T01:00:00Z",
                "final_state": "completed",
                "recipe_id": "sop_02_local_sbas",
                "l2_engine": "rust_local",
                "workspace_dir": proj_dir.join("ws_b").to_string_lossy(),
                "mintpy_dir": proj_dir.join("ws_b/mintpy").to_string_lossy(),
                "param_overrides_snapshot": {},
                "metrics": {}
            }
        ]);
        fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let inactive = execute(
            "insar_push_result_to_map",
            &json!({
                "project_id": created.project_id,
                "source_kind": "local_sbas_mintpy",
                "layer_kind": "velocity",
                "run_id": "run-old"
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(inactive["ok"], false);
        assert_eq!(inactive["code"], "INSAR_MAP_OVERLAY_RUN_NOT_ACTIVE");

        let active = execute(
            "insar_push_result_to_map",
            &json!({
                "project_id": created.project_id,
                "source_kind": "local_sbas_mintpy",
                "layer_kind": "velocity",
                "run_id": "run-active"
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(active["ok"], true);

        // [R4-2] Authoritative on-disk mintpy/.eostage/run_status.json takes precedence
        // over manifest.runs: once run-disk-b is written on disk, run-disk-b is accepted
        // and previously active manifest run-active is rejected!
        fs::create_dir_all(proj_dir.join("ws_b/mintpy/.eostage")).unwrap();
        fs::write(
            proj_dir.join("ws_b/mintpy/.eostage/run_status.json"),
            serde_json::to_vec_pretty(&json!({ "run_id": "run-disk-b", "state": "completed" }))
                .unwrap(),
        )
        .unwrap();
        manifest["runs"].as_array_mut().unwrap().push(json!({
            "run_id": "run-disk-b",
            "created_at": "2026-10-01T02:00:00Z",
            "finished_at": "2026-10-01T02:30:00Z",
            "final_state": "completed",
            "recipe_id": "sop_02_local_sbas",
            "l2_engine": "rust_local",
            "workspace_dir": proj_dir.join("ws_b").to_string_lossy(),
            "mintpy_dir": proj_dir.join("ws_b/mintpy").to_string_lossy(),
            "param_overrides_snapshot": {},
            "metrics": {}
        }));
        fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let disk_b = execute(
            "insar_push_result_to_map",
            &json!({
                "project_id": created.project_id,
                "source_kind": "local_sbas_mintpy",
                "layer_kind": "velocity",
                "run_id": "run-disk-b"
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(disk_b["ok"], true);

        let stale_manifest_run = execute(
            "insar_push_result_to_map",
            &json!({
                "project_id": created.project_id,
                "source_kind": "local_sbas_mintpy",
                "layer_kind": "velocity",
                "run_id": "run-active"
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(stale_manifest_run["ok"], false);
        assert_eq!(
            stale_manifest_run["code"],
            "INSAR_MAP_OVERLAY_RUN_NOT_ACTIVE"
        );
        let _ = fs::remove_dir_all(&base);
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

    #[test]
    fn diagnose_insar_qc_metrics_flags_subswath_seam_warnings() {
        let diag = diagnose_insar_qc_metrics(&json!({
            "warnings": ["SUBSWATH_SEAM_RESIDUAL_HIGH", "SUBSWATH_LOW_OVERLAP_COHERENCE"],
            "subswath_merge_qc": {
                "anchor_subswath": "IW2",
                "subswaths": ["IW1", "IW2"],
                "seams": [{ "target_subswath": "IW1", "post_align_residual_rad": 0.48 }],
                "warnings": ["SUBSWATH_SEAM_RESIDUAL_HIGH", "SUBSWATH_LOW_OVERLAP_COHERENCE"]
            }
        }));
        let codes: Vec<&str> = diag.findings.iter().map(|f| f.code.as_str()).collect();
        assert!(codes.contains(&"INSAR_SUBSWATH_SEAM_RESIDUAL_HIGH"));
        assert!(codes.contains(&"INSAR_SUBSWATH_LOW_OVERLAP_COHERENCE"));

        // [Codex R4-2] post_merge_rewrapped_rmse_rad > 0.35 or warning code triggers finding.
        let diag_rmse = diagnose_insar_qc_metrics(&json!({
            "subswath_merge_qc": {
                "subswaths": ["IW1", "IW2"],
                "post_merge_rewrapped_rmse_rad": 0.44,
                "warnings": []
            }
        }));
        assert!(diag_rmse
            .findings
            .iter()
            .any(|f| f.code == "INSAR_SUBSWATH_POST_MERGE_RMSE_HIGH"));
        let diag_rmse_warn = diagnose_insar_qc_metrics(&json!({
            "warnings": ["SUBSWATH_POST_MERGE_RMSE_HIGH"]
        }));
        assert!(diag_rmse_warn
            .findings
            .iter()
            .any(|f| f.code == "INSAR_SUBSWATH_POST_MERGE_RMSE_HIGH"));
    }

    #[test]
    fn create_or_configure_schema_exposes_subswath_groups_and_rejects_bare_subswaths() {
        let tools = extension_tools();
        let cfg = tools
            .iter()
            .find(|t| t.name == "insar_project_create_or_configure")
            .expect("tool exists");
        assert!(
            cfg.parameters["properties"]["local_burst_inputs"]["properties"]
                .get("subswath_groups")
                .is_some()
        );

        let bare = validate_input(
            "insar_project_create_or_configure",
            &json!({
                "project_id": "proj-1",
                "subswaths": ["IW1", "IW2"]
            }),
        )
        .expect("bare multi-subswath without local_burst_inputs.subswath_groups must fail");
        assert!(bare["error"].as_str().unwrap().contains("subswath_groups"));

        let base = temp_dir("run_ms_no_mkdir");
        let app_data = base.join("app");
        let proj_root = base.join("proj");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&proj_root).unwrap();
        let rt = InsarAssistantRuntime::default();
        let created = create_project(
            &rt.project_state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "ms-nomkdir".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let dummy = proj_root.join("m.tiff");
        let dummy_x = proj_root.join("m.xml");
        fs::write(&dummy, b"x").unwrap();
        fs::write(&dummy_x, b"<x/>").unwrap();
        // Remove scaffolded dirs so this strictly proves exec_run_local_dinsar creates none.
        let _ = fs::remove_dir_all(proj_root.join("02_RSLC_Pool"));
        let _ = fs::remove_dir_all(proj_root.join("03_Ifg_Stacks"));
        let res = exec_run_local_dinsar(
            &json!({
                "project_id": created.project_id,
                "master_tiff": dummy.to_string_lossy(),
                "master_xml": dummy_x.to_string_lossy(),
                "secondary_tiff": dummy.to_string_lossy(),
                "secondary_xml": dummy_x.to_string_lossy(),
                "subswaths": ["IW1", "IW2"]
            }),
            &app_data,
            &rt,
        );
        assert_eq!(res["ok"], false);
        assert!(!proj_root.join("02_RSLC_Pool").exists());
        assert!(!proj_root
            .join("03_Ifg_Stacks")
            .join("local_sbas_stack")
            .exists());

        // [Codex R2-9] Bare singleton ["IW3"] without subswath_groups must also fail validation.
        let bare_one = validate_input(
            "insar_project_create_or_configure",
            &json!({
                "project_id": "proj-1",
                "subswaths": ["IW3"]
            }),
        )
        .expect("bare singleton subswaths without local_burst_inputs.subswath_groups must fail");
        assert!(bare_one["error"]
            .as_str()
            .unwrap()
            .contains("subswath_groups"));

        // [Codex R2-10] Invalid single-subswath exec_run_local_dinsar creates neither bucket.
        let res_single = exec_run_local_dinsar(
            &json!({
                "project_id": created.project_id,
                "master_tiff": dummy.to_string_lossy(),
                "master_xml": dummy_x.to_string_lossy(),
                "secondary_tiff": dummy.to_string_lossy(),
                "secondary_xml": dummy_x.to_string_lossy()
            }),
            &app_data,
            &rt,
        );
        assert_eq!(res_single["ok"], false);
        assert!(
            matches!(
                res_single["code"].as_str(),
                Some("INSAR_L2_PREFLIGHT_FAILED" | "INSAR_L2_XML_PARSE_FAILED")
            ),
            "unexpected error code: {res_single}"
        );
        assert!(!proj_root.join("02_RSLC_Pool").exists());
        assert!(!proj_root
            .join("03_Ifg_Stacks")
            .join("local_sbas_stack")
            .exists());

        // [Codex R3-7] Bare singleton ["IW3"] rejected in both D-InSAR preflight and SBAS.
        let pf_one = exec_preflight_dinsar(&json!({
            "master_tiff": dummy.to_string_lossy(),
            "master_xml": dummy_x.to_string_lossy(),
            "secondary_tiff": dummy.to_string_lossy(),
            "secondary_xml": dummy_x.to_string_lossy(),
            "subswaths": ["IW3"]
        }));
        assert_eq!(pf_one["ok"], false);
        assert_eq!(pf_one["code"], "TOOL_ARGS_INVALID");
        assert!(pf_one["error"]
            .as_str()
            .unwrap()
            .contains("subswath_groups"));

        let sbas_one = validate_input(
            "insar_preflight_local_sbas",
            &json!({
                "epochs": [],
                "subswaths": ["IW3"]
            }),
        )
        .expect("bare singleton subswaths must fail on SBAS preflight");
        assert_eq!(sbas_one["code"], "TOOL_ARGS_INVALID");

        // [Codex R3-1] Planned rslc_output_dir with create=false satisfies preflight_burst_pair's
        // write_rslc=true check without creating 02_RSLC_Pool on disk.
        let canon_proj = fs::canonicalize(&proj_root).unwrap();
        let planned_rslc =
            resolve_contained_output_dir(&canon_proj, "02_RSLC_Pool", "20250105_IW2_rslc", false)
                .unwrap();
        let mut r3_1_req = BurstIfgRequest::new(
            dummy.clone(),
            dummy_x.clone(),
            dummy.clone(),
            dummy_x.clone(),
            canon_proj.join("03_Ifg_Stacks/20250105_20250117_IW2"),
        );
        r3_1_req.write_rslc = true;
        r3_1_req.rslc_output_dir = Some(planned_rslc);
        let r3_1_err = preflight_burst_pair(&r3_1_req).unwrap_err().to_string();
        assert!(
            !r3_1_err.contains("rslc_output_dir"),
            "unexpected rslc_output_dir error: {r3_1_err}"
        );
        assert!(!proj_root.join("02_RSLC_Pool").exists());

        // [Codex R4-1] Post-run manifest re-read failure returns explicit INSAR_PROJECT_PERSIST_FAILED
        // and does not emit completion events.
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let emitted_c = emitted.clone();
        let rt_ev = rt.clone();
        rt_ev.set_emitter(std::sync::Arc::new(move |ev: &str, _| {
            if let Ok(mut guard) = emitted_c.lock() {
                guard.push(ev.to_owned());
            }
        }));
        let manifest_path = proj_root.join(crate::insar_project::INSAR_PROJECT_MANIFEST_FILENAME);
        fs::write(&manifest_path, b"{corrupt-json").unwrap();
        let dummy_sig = LocalBurstRunSignature {
            master_tiff: dummy.to_string_lossy().into_owned(),
            master_xml: dummy_x.to_string_lossy().into_owned(),
            secondary_tiff: dummy.to_string_lossy().into_owned(),
            secondary_xml: dummy_x.to_string_lossy().into_owned(),
            dem_path: None,
            master_eof: None,
            secondary_eof: None,
            multilook_range: 10,
            multilook_azimuth: 2,
            write_rslc: false,
            goldstein_enabled: true,
            goldstein_alpha_mode: "adaptive".to_owned(),
            goldstein_alpha: 0.5,
            unwrap_method: Some("mcf".to_owned()),
            unwrap_coherence_threshold: 0.25,
            unwrap_min_component_pixels: 64,
            geocode_enabled: true,
            geocode_resolution_deg: DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
            extra_burst_pairs: Vec::new(),
            subswath_groups: Vec::new(),
            esd_enabled: true,
        };
        let sync_err = sync_post_run_multi_subswath_manifest(
            &app_data,
            &rt_ev,
            &created.project_id,
            &dummy_sig,
            Vec::new(),
            true,
        )
        .unwrap_err();
        assert_eq!(sync_err.code, "INSAR_PROJECT_PERSIST_FAILED");
        assert!(emitted.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn assistant_tools_multi_subswath_sbas_and_qc_rules() {
        let base = std::env::temp_dir().join(format!(
            "eostage_asst_ms_sbas_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let mk_str = |name: &str| base.join(name).to_string_lossy().into_owned();
        let ok_epochs = json!([
            {
                "date": "20201011",
                "subswaths": [
                    { "subswath": "IW2", "bursts": [{ "tiff_path": mk_str("e1_iw2.tiff"), "xml_path": mk_str("e1_iw2.xml") }] },
                    { "subswath": "IW3", "bursts": [{ "tiff_path": mk_str("e1_iw3.tiff"), "xml_path": mk_str("e1_iw3.xml") }] }
                ]
            },
            {
                "date": "20201104",
                "subswaths": [
                    { "subswath": "IW2", "bursts": [{ "tiff_path": mk_str("e2_iw2.tiff"), "xml_path": mk_str("e2_iw2.xml") }] },
                    { "subswath": "IW3", "bursts": [{ "tiff_path": mk_str("e2_iw3.tiff"), "xml_path": mk_str("e2_iw3.xml") }] }
                ]
            }
        ]);
        // Valid nested multi-subswath epochs pass validation.
        assert!(validate_input(
            "insar_preflight_local_sbas",
            &json!({ "epochs": ok_epochs, "subswaths": ["IW2", "IW3"], "seam_blend_mode": "cosine_feather" })
        )
        .is_none());

        // Traversal inside nested subswath burst rejected.
        let mut trav_epochs = ok_epochs.clone();
        trav_epochs[0]["subswaths"][1]["bursts"][0]["xml_path"] =
            json!(format!("{}/../secret.xml", base.to_string_lossy()));
        let trav_err = validate_input(
            "insar_run_local_sbas_and_mintpy",
            &json!({ "epochs": trav_epochs }),
        )
        .unwrap();
        assert!(
            matches!(
                trav_err["code"].as_str(),
                Some("INSAR_PROJECT_OUTSIDE_ROOT" | "TOOL_ARGS_INVALID")
            ),
            "unexpected traversal error: {trav_err}"
        );

        // Bare top-level subswaths without nested bursts rejected.
        let bare = json!([
            { "tiff_path": mk_str("a.tiff"), "xml_path": mk_str("a.xml") },
            { "tiff_path": mk_str("b.tiff"), "xml_path": mk_str("b.xml") }
        ]);
        assert_eq!(
            validate_input(
                "insar_preflight_local_sbas",
                &json!({ "epochs": bare, "subswaths": ["IW2", "IW3"] })
            )
            .unwrap()["code"],
            "TOOL_ARGS_INVALID"
        );

        // Plan digest covers seam_blend_mode & subswaths.
        let d1 = compute_plan_digest(
            "insar_run_local_sbas_and_mintpy",
            &json!({ "epochs": ok_epochs, "seam_blend_mode": "cosine_feather" }),
        );
        let d2 = compute_plan_digest(
            "insar_run_local_sbas_and_mintpy",
            &json!({ "epochs": ok_epochs, "seam_blend_mode": "midline_hard_cut" }),
        );
        assert_ne!(d1, d2);

        // diagnose_insar_qc_metrics emits all 3 SOP-02 stack seam rules at >0.35 rad / >0 pairs.
        let mut metrics = Map::new();
        metrics.insert("subswaths".to_owned(), json!(["IW2", "IW3"]));
        metrics.insert("max_seam_residual_rad".to_owned(), json!(0.41));
        metrics.insert("low_overlap_warning_pairs".to_owned(), json!(2));
        metrics.insert("max_post_merge_rewrap_rmse_rad".to_owned(), json!(0.39));
        let diag = diagnose_insar_qc_metrics(&Value::Object(metrics));
        let codes: Vec<&str> = diag.findings.iter().map(|f| f.code.as_str()).collect();
        assert!(codes.contains(&"INSAR_SBAS_STACK_SEAM_RESIDUAL_HIGH"));
        assert!(codes.contains(&"INSAR_SBAS_STACK_LOW_OVERLAP_PAIRS"));
        assert!(codes.contains(&"INSAR_SBAS_STACK_POST_MERGE_RMSE_HIGH"));

        // Option-only configure without existing local_sbas_inputs MUST fail closed (Codex M7).
        let app_data = base.join("app_data");
        let proj_root = base.join("proj_opt");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&proj_root).unwrap();
        let rt = InsarAssistantRuntime::default();
        let created = create_project(
            &rt.project_state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Opt Only Test".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let opt_fail = exec_create_or_configure(
            &json!({
                "project_id": created.project_id,
                "seam_blend_mode": "midline_hard_cut"
            }),
            &app_data,
            &rt,
        );
        assert_eq!(opt_fail["ok"], false);
        assert_eq!(opt_fail["code"], "TOOL_ARGS_INVALID");

        // Create real dummy files so strict absolute path check passes.
        for name in [
            "e1_iw2.tiff",
            "e1_iw2.xml",
            "e1_iw3.tiff",
            "e1_iw3.xml",
            "e2_iw2.tiff",
            "e2_iw2.xml",
            "e2_iw3.tiff",
            "e2_iw3.xml",
        ] {
            fs::write(base.join(name), b"stub").unwrap();
        }
        let cfg_ok = exec_create_or_configure(
            &json!({
                "project_id": created.project_id,
                "epochs": ok_epochs,
                "esd_enabled": true,
                "seam_blend_mode": "cosine_feather"
            }),
            &app_data,
            &rt,
        );
        assert_eq!(cfg_ok["ok"], true, "{cfg_ok}");
        // Option-only update now merges into existing local_sbas_inputs cleanly.
        let opt_ok = exec_create_or_configure(
            &json!({
                "project_id": created.project_id,
                "seam_blend_mode": "midline_hard_cut"
            }),
            &app_data,
            &rt,
        );
        assert_eq!(opt_ok["ok"], true, "{opt_ok}");
        let insp = inspect_project_readonly(
            &rt.project_state,
            &rt.ifg_state,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        assert_eq!(
            insp.manifest
                .local_sbas_inputs
                .as_ref()
                .unwrap()
                .seam_blend_mode
                .as_deref(),
            Some("midline_hard_cut")
        );

        // R2-6: creating a brand-new project with SBAS options ONLY fails closed BEFORE mkdir.
        let never_dir = base.join("never_created_r2_6");
        let create_opt_fail = exec_create_or_configure(
            &json!({
                "name": "Should Fail",
                "root_dir": never_dir.to_string_lossy(),
                "active_recipe_id": "sop_02_local_sbas",
                "seam_blend_mode": "midline_hard_cut"
            }),
            &app_data,
            &rt,
        );
        assert_eq!(create_opt_fail["ok"], false);
        assert_eq!(create_opt_fail["code"], "TOOL_ARGS_INVALID");
        assert!(!never_dir.exists());

        // R3-2: Direct test of load_pre_run_sbas_manifest_context strictly asserts
        // INSAR_PROJECT_PERSIST_FAILED without being preempted by resolve_canonical_project_root.
        let ctx_err = load_pre_run_sbas_manifest_context(&created.project_id, |_| {
            Err(shell_err("IO_ERROR", "simulated unreadable manifest"))
        })
        .unwrap_err();
        assert_eq!(ctx_err["ok"], false);
        assert_eq!(ctx_err["code"], "INSAR_PROJECT_PERSIST_FAILED");

        // R2-5: corrupt manifest before exec_run_local_sbas_and_mintpy fails before creating local_sbas_stack.
        let manifest_path = proj_root.join(crate::insar_project::INSAR_PROJECT_MANIFEST_FILENAME);
        fs::write(&manifest_path, b"{corrupt-r2-5").unwrap();
        let pre_read_fail = exec_run_local_sbas_and_mintpy(
            &json!({
                "project_id": created.project_id,
                "epochs": ok_epochs
            }),
            &app_data,
            &rt,
        );
        assert_eq!(pre_read_fail["ok"], false);
        assert!(
            matches!(
                pre_read_fail["code"].as_str(),
                Some("INSAR_PROJECT_CORRUPT" | "INSAR_PROJECT_PERSIST_FAILED")
            ),
            "unexpected error: {pre_read_fail}"
        );
        assert!(!proj_root
            .join("03_Ifg_Stacks")
            .join("local_sbas_stack")
            .exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn diagnose_qc_urban_tropo_height_corr_forbidden() {
        let diag_trigger = diagnose_insar_qc_metrics(&json!({
            "study_area_preset_id": "urban_subsidence",
            "tropo_method": "height_correlation",
        }));
        let f = diag_trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_URBAN_TROPO_HEIGHT_CORR_FORBIDDEN")
            .expect("expected urban height_correlation redline");
        assert_eq!(f.severity, "RISK");
        assert!(diag_trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "tropoMethod" && s.suggested_value == json!("pyaps")));

        let diag_ok = diagnose_insar_qc_metrics(&json!({
            "study_area_preset_id": "urban_subsidence",
            "tropo_method": "pyaps",
        }));
        assert!(!diag_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_URBAN_TROPO_HEIGHT_CORR_FORBIDDEN"));
    }

    #[test]
    fn diagnose_qc_volcano_tropo_height_corr_forbidden() {
        let diag_trigger = diagnose_insar_qc_metrics(&json!({
            "study_area_preset_id": "volcanic_deformation",
            "tropo_method": "height_correlation",
        }));
        let f = diag_trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_VOLCANO_TROPO_HEIGHT_CORR_FORBIDDEN")
            .expect("expected volcano height_correlation redline");
        assert_eq!(f.severity, "RISK");
        assert!(diag_trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "tropoMethod" && s.suggested_value == json!("pyaps")));

        let diag_ok = diagnose_insar_qc_metrics(&json!({
            "study_area_preset_id": "volcanic_deformation",
            "tropo_method": "pyaps",
        }));
        assert!(!diag_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_VOLCANO_TROPO_HEIGHT_CORR_FORBIDDEN"));
    }

    #[test]
    fn diagnose_qc_coseismic_and_permafrost_deramp_forbidden() {
        let quake_trigger = diagnose_insar_qc_metrics(&json!({
            "study_area_preset_id": "earthquake_co_postseismic",
            "deramp": "linear",
        }));
        let qf = quake_trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_COSEISMIC_DERAMP_FORBIDDEN")
            .expect("expected coseismic deramp redline");
        assert_eq!(qf.severity, "RISK");
        assert!(quake_trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "deramp" && s.suggested_value == json!("no")));

        let quake_ok = diagnose_insar_qc_metrics(&json!({
            "study_area_preset_id": "earthquake_co_postseismic",
            "deramp": "no",
        }));
        assert!(!quake_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_COSEISMIC_DERAMP_FORBIDDEN"));

        let perm_trigger = diagnose_insar_qc_metrics(&json!({
            "study_area_preset_id": "permafrost_seasonal_freeze_thaw",
            "deramp": "quadratic",
        }));
        let pf = perm_trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_PERMAFROST_DERAMP_FORBIDDEN")
            .expect("expected permafrost deramp warning");
        assert_eq!(pf.severity, "WARN");
        assert!(perm_trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "deramp" && s.suggested_value == json!("no")));

        let perm_ok = diagnose_insar_qc_metrics(&json!({
            "study_area_preset_id": "permafrost_seasonal_freeze_thaw",
            "deramp": "no",
        }));
        assert!(!perm_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_PERMAFROST_DERAMP_FORBIDDEN"));
    }

    #[test]
    fn diagnose_qc_gradient_exceeds_phase_limit_wavelength_aware() {
        // C-band: 2.0 cm/px > 1.38 cm/px -> triggers RISK
        let c_trigger = diagnose_insar_qc_metrics(&json!({
            "sensor_band": "C-band",
            "max_phase_gradient_cm_per_px": 2.0,
        }));
        let cf = c_trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_GRADIENT_EXCEEDS_PHASE_LIMIT_POT_REQUIRED")
            .expect("expected C-band gradient RISK");
        assert_eq!(cf.severity, "RISK");
        assert!(c_trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "processingMode"
                && s.suggested_value == json!("pixel_offset_tracking")));

        // C-band: 1.2 cm/px <= 1.38 cm/px -> does not trigger
        let c_ok = diagnose_insar_qc_metrics(&json!({
            "sensor_band": "C-band",
            "max_phase_gradient_cm_per_px": 1.2,
        }));
        assert!(!c_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_GRADIENT_EXCEEDS_PHASE_LIMIT_POT_REQUIRED"));

        // L-band (NISAR): 4.5 cm/px <= 5.96 cm/px -> does NOT trigger (C-band would have)
        let l_ok = diagnose_insar_qc_metrics(&json!({
            "sensor_band": "L-band",
            "max_phase_gradient_cm_per_px": 4.5,
        }));
        assert!(!l_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_GRADIENT_EXCEEDS_PHASE_LIMIT_POT_REQUIRED"));

        // L-band (NISAR): 6.5 cm/px > 5.96 cm/px -> triggers RISK
        let l_trigger = diagnose_insar_qc_metrics(&json!({
            "sensor_band": "NISAR L-band",
            "max_phase_gradient_cm_per_px": 6.5,
        }));
        assert!(l_trigger.findings.iter().any(|f| f.code
            == "INSAR_GRADIENT_EXCEEDS_PHASE_LIMIT_POT_REQUIRED"
            && f.severity == "RISK"));

        // Signed negative subsidence gradients: -2.8 cm/px triggers C-band, does NOT trigger L-band
        let c_neg_trigger = diagnose_insar_qc_metrics(&json!({
            "sensor_band": "C-band",
            "max_phase_gradient_cm_per_px": -2.8,
        }));
        assert!(c_neg_trigger.findings.iter().any(|f| f.code
            == "INSAR_GRADIENT_EXCEEDS_PHASE_LIMIT_POT_REQUIRED"
            && f.severity == "RISK"));

        let l_neg_ok = diagnose_insar_qc_metrics(&json!({
            "sensor_band": "L-band",
            "max_phase_gradient_cm_per_px": -2.8,
        }));
        assert!(!l_neg_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_GRADIENT_EXCEEDS_PHASE_LIMIT_POT_REQUIRED"));

        let l_neg_trigger = diagnose_insar_qc_metrics(&json!({
            "sensor_band": "L-band",
            "max_phase_gradient_cm_per_px": -6.5,
        }));
        assert!(l_neg_trigger.findings.iter().any(|f| f.code
            == "INSAR_GRADIENT_EXCEEDS_PHASE_LIMIT_POT_REQUIRED"
            && f.severity == "RISK"));
    }

    #[test]
    fn diagnose_qc_gunw_80m_conn_comp_area_scaling_warn() {
        let trigger = diagnose_insar_qc_metrics(&json!({
            "product_type": "NISAR_GUNW",
            "posting_m": 80.0,
            "unwrap_conn_comp_min_area": 2500.0,
            "study_area_preset_id": "urban_subsidence",
        }));
        let f = trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_UNWRAP_CONN_COMP_AREA_SCALING_WARN")
            .expect("expected 80m GUNW conn_comp area scaling warning");
        assert_eq!(f.severity, "WARN");
        assert!(trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "unwrapConnCompMinArea" && s.suggested_value == json!(400)));

        // Alpine landslide 40m default (500 px) triggers on 80m GUNW; scaled 150 px does not
        let landslide_trigger = diagnose_insar_qc_metrics(&json!({
            "product_type": "NISAR_GUNW",
            "posting_m": 80.0,
            "unwrap_conn_comp_min_area": 500.0,
            "study_area_preset_id": "alpine_vegetated_landslide",
        }));
        assert!(landslide_trigger
            .findings
            .iter()
            .any(|f| f.code == "INSAR_UNWRAP_CONN_COMP_AREA_SCALING_WARN"));
        assert!(landslide_trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "unwrapConnCompMinArea" && s.suggested_value == json!(150)));

        let landslide_ok = diagnose_insar_qc_metrics(&json!({
            "product_type": "NISAR_GUNW",
            "posting_m": 80.0,
            "unwrap_conn_comp_min_area": 150.0,
            "study_area_preset_id": "alpine_vegetated_landslide",
        }));
        assert!(!landslide_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_UNWRAP_CONN_COMP_AREA_SCALING_WARN"));

        // Mining collapse 40m default (400 px) triggers on 90m GUNW; scaled 150 px does not
        let mining_trigger = diagnose_insar_qc_metrics(&json!({
            "product_type": "ARIA_S1_GUNW",
            "posting_m": 90.0,
            "unwrap_conn_comp_min_area": 400.0,
            "study_area_preset_id": "mining_large_gradient_collapse",
        }));
        let mf = mining_trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_UNWRAP_CONN_COMP_AREA_SCALING_WARN")
            .expect("expected 90m GUNW mining area scaling warning");
        assert!(mf.summary.contains("90 m GUNW"));
        assert!(mining_trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "unwrapConnCompMinArea" && s.suggested_value == json!(150)));

        let mining_ok = diagnose_insar_qc_metrics(&json!({
            "product_type": "NISAR_GUNW",
            "posting_m": 80.0,
            "unwrap_conn_comp_min_area": 150.0,
            "study_area_preset_id": "mining_large_gradient_collapse",
        }));
        assert!(!mining_ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_UNWRAP_CONN_COMP_AREA_SCALING_WARN"));

        // 40 m product with 2500 px is fine
        let ok_40m = diagnose_insar_qc_metrics(&json!({
            "posting_m": 40.0,
            "unwrap_conn_comp_min_area": 2500.0,
        }));
        assert!(!ok_40m
            .findings
            .iter()
            .any(|f| f.code == "INSAR_UNWRAP_CONN_COMP_AREA_SCALING_WARN"));

        // 80 m product already scaled to 400 px for urban_subsidence is fine
        let ok_80m_scaled = diagnose_insar_qc_metrics(&json!({
            "product_type": "NISAR_GUNW",
            "posting_m": 80.0,
            "unwrap_conn_comp_min_area": 400.0,
            "study_area_preset_id": "urban_subsidence",
        }));
        assert!(!ok_80m_scaled
            .findings
            .iter()
            .any(|f| f.code == "INSAR_UNWRAP_CONN_COMP_AREA_SCALING_WARN"));
    }

    #[test]
    fn diagnose_qc_nisar_gunw_zero_redundancy_temp_coh_trap() {
        let trigger = diagnose_insar_qc_metrics(&json!({
            "product_type": "NISAR_GUNW",
            "pair_count": 8,
            "num_closed_loops": 0,
            "temporal_coherence_median": 1.0,
            "num_components": 4,
        }));
        let f = trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_NISAR_GUNW_ZERO_REDUNDANCY_TEMP_COH_TRAP")
            .expect("expected NISAR GUNW zero-redundancy temporalCoherence trap warning");
        assert_eq!(f.severity, "WARN");
        assert!(trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "inversionMaskDataset" && s.suggested_value == json!("coherence")));
        assert!(!trigger.param_suggestions.iter().any(
            |s| s.key == "inversionMaskDataset" && s.suggested_value == json!("avgSpatialCoh")
        ));
        assert!(trigger
            .param_suggestions
            .iter()
            .any(|s| s.key == "inversionMaskThreshold" && s.suggested_value == json!(0.2)));
        assert!(trigger.param_suggestions.iter().any(|s| {
            s.key == "postInversionSpatialCohMask"
                && s.suggested_value == json!("avgSpatialCoh >= 0.2")
        }));
        // Rule 3 + Rule 13 must not emit contradictory unwrapErrorMethod values
        let unwrap_methods: Vec<&Value> = trigger
            .param_suggestions
            .iter()
            .filter(|s| s.key == "unwrapErrorMethod")
            .map(|s| &s.suggested_value)
            .collect();
        assert_eq!(unwrap_methods, vec![&json!("bridging")]);

        // Single-pair D-InSAR (pair_count == 1) must not trigger zero-redundancy SBAS trap
        let single_pair = diagnose_insar_qc_metrics(&json!({
            "product_type": "NISAR_GUNW",
            "pair_count": 1,
            "num_closed_loops": 0,
        }));
        assert!(!single_pair
            .findings
            .iter()
            .any(|f| f.code == "INSAR_NISAR_GUNW_ZERO_REDUNDANCY_TEMP_COH_TRAP"));

        // C-band ARIA_S1_GUNW must not be mislabeled as NISAR GUNW trap
        let aria_c_band = diagnose_insar_qc_metrics(&json!({
            "product_type": "ARIA_S1_GUNW",
            "num_closed_loops": 0,
        }));
        assert!(!aria_c_band
            .findings
            .iter()
            .any(|f| f.code == "INSAR_NISAR_GUNW_ZERO_REDUNDANCY_TEMP_COH_TRAP"));

        // Redundant NISAR GUNW network with closed loops and realistic temp coh -> no trap
        let ok = diagnose_insar_qc_metrics(&json!({
            "product_type": "NISAR_GUNW",
            "pair_count": 15,
            "num_closed_loops": 12,
            "temporal_coherence_median": 0.82,
        }));
        assert!(!ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_NISAR_GUNW_ZERO_REDUNDANCY_TEMP_COH_TRAP"));
    }

    #[test]
    fn diagnose_qc_phase_closure_bias_warn() {
        let trigger = diagnose_insar_qc_metrics(&json!({
            "avg_phase_bias_rad": 1.35,
        }));
        let f = trigger
            .findings
            .iter()
            .find(|f| f.code == "INSAR_PHASE_CLOSURE_BIAS_WARN")
            .expect("expected phase closure bias warning");
        assert_eq!(f.severity, "WARN");

        let ok = diagnose_insar_qc_metrics(&json!({
            "avg_phase_bias_rad": 0.45,
        }));
        assert!(!ok
            .findings
            .iter()
            .any(|f| f.code == "INSAR_PHASE_CLOSURE_BIAS_WARN"));
    }

    #[test]
    fn inspect_qc_end_to_end_reads_on_disk_mode_quality_and_smallbaseline_cfg_redlines() {
        let base = temp_dir("e2e_preset_redlines");
        let data_dir = base.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let rt = InsarAssistantRuntime::default();

        // Case A: urban_subsidence + on-disk mode_quality.json (`corrected_mode: height_correlation`)
        let urban_dir = base.join("urban_proj");
        fs::create_dir_all(urban_dir.join("04_Inversion_Runs/mintpy/.eostage")).unwrap();
        let urban = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "UrbanRedline".to_owned(),
                root_dir: urban_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(
                    urban_dir
                        .join("04_Inversion_Runs")
                        .to_string_lossy()
                        .into_owned(),
                ),
                aoi_summary: None,
            },
        )
        .unwrap();
        let mut urban_overrides = std::collections::BTreeMap::new();
        urban_overrides.insert("study_area_preset_id".to_owned(), json!("urban_subsidence"));
        update_project_recipe(
            &rt.project_state,
            &rt.ifg_state,
            &data_dir,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(urban.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(urban_overrides),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        write_atomic_json(
            &urban_dir.join("04_Inversion_Runs/mintpy/.eostage/mode_quality.json"),
            &json!({
                "schema_version": 2,
                "contract_version": 2,
                "verdict_id": "v-urban-1",
                "status": "OK",
                "base_mode": "no",
                "corrected_mode": "height_correlation",
                "reasons": [],
                "metrics": {
                    "dem_correlation": { "no": 0.55, "corrected": -0.02 }
                }
            }),
        )
        .unwrap();
        let urban_qc = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": urban.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(urban_qc["ok"], true);
        let urban_findings = urban_qc["findings"].as_array().unwrap();
        assert!(urban_findings
            .iter()
            .any(|f| f["code"] == "INSAR_URBAN_TROPO_HEIGHT_CORR_FORBIDDEN"));

        // Case B: earthquake_co_postseismic + on-disk smallbaselineApp.cfg (`mintpy.deramp = linear`)
        let quake_dir = base.join("quake_proj");
        fs::create_dir_all(quake_dir.join("04_Inversion_Runs/mintpy")).unwrap();
        let quake = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "QuakeRedline".to_owned(),
                root_dir: quake_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(
                    quake_dir
                        .join("04_Inversion_Runs")
                        .to_string_lossy()
                        .into_owned(),
                ),
                aoi_summary: None,
            },
        )
        .unwrap();
        let mut quake_overrides = std::collections::BTreeMap::new();
        quake_overrides.insert(
            "study_area_preset_id".to_owned(),
            json!("earthquake_co_postseismic"),
        );
        update_project_recipe(
            &rt.project_state,
            &rt.ifg_state,
            &data_dir,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(quake.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(quake_overrides),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        fs::write(
            quake_dir.join("04_Inversion_Runs/mintpy/smallbaselineApp.cfg"),
            "mintpy.deramp = linear\nmintpy.unwrapError.connCompMinArea = 2500\n",
        )
        .unwrap();
        let quake_qc = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": quake.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(quake_qc["ok"], true);
        let quake_findings = quake_qc["findings"].as_array().unwrap();
        assert!(quake_findings
            .iter()
            .any(|f| f["code"] == "INSAR_COSEISMIC_DERAMP_FORBIDDEN"));

        // Case C: explicit `manifest.param_overrides` remediation overrides stale on-disk
        // `mode_quality.json` and `smallbaselineApp.cfg`.
        let mut urban_fixed_overrides = std::collections::BTreeMap::new();
        urban_fixed_overrides.insert("study_area_preset_id".to_owned(), json!("urban_subsidence"));
        urban_fixed_overrides.insert("tropo_method".to_owned(), json!("pyaps"));
        update_project_recipe(
            &rt.project_state,
            &rt.ifg_state,
            &data_dir,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(urban.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(urban_fixed_overrides),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let urban_remediated = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": urban.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(urban_remediated["ok"], true);
        assert!(!urban_remediated["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "INSAR_URBAN_TROPO_HEIGHT_CORR_FORBIDDEN"));

        let mut quake_fixed_overrides = std::collections::BTreeMap::new();
        quake_fixed_overrides.insert(
            "study_area_preset_id".to_owned(),
            json!("earthquake_co_postseismic"),
        );
        quake_fixed_overrides.insert("deramp".to_owned(), json!("no"));
        update_project_recipe(
            &rt.project_state,
            &rt.ifg_state,
            &data_dir,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(quake.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(quake_fixed_overrides),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let quake_remediated = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": quake.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(quake_remediated["ok"], true);
        assert!(!quake_remediated["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "INSAR_COSEISMIC_DERAMP_FORBIDDEN"));

        // Case D: symlinked `smallbaselineApp.cfg` is safely ignored.
        #[cfg(unix)]
        {
            let sym_dir = base.join("sym_quake_proj");
            fs::create_dir_all(sym_dir.join("04_Inversion_Runs/mintpy")).unwrap();
            let outside_cfg = base.join("outside.cfg");
            fs::write(&outside_cfg, "mintpy.deramp = linear\n").unwrap();
            std::os::unix::fs::symlink(
                &outside_cfg,
                sym_dir.join("04_Inversion_Runs/mintpy/smallbaselineApp.cfg"),
            )
            .unwrap();
            let sym_proj = create_project(
                &rt.project_state,
                &data_dir,
                &InsarProjectCreateRequest {
                    name: "SymQuake".to_owned(),
                    root_dir: sym_dir.to_string_lossy().into_owned(),
                    active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                    active_l2_engine: None,
                    linked_manifest_id: None,
                    linked_mintpy_workspace_dir: Some(
                        sym_dir
                            .join("04_Inversion_Runs")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    aoi_summary: None,
                },
            )
            .unwrap();
            let mut sym_overrides = std::collections::BTreeMap::new();
            sym_overrides.insert(
                "study_area_preset_id".to_owned(),
                json!("earthquake_co_postseismic"),
            );
            update_project_recipe(
                &rt.project_state,
                &rt.ifg_state,
                &data_dir,
                &InsarProjectUpdateRecipeRequest {
                    project_id: Some(sym_proj.project_id.clone()),
                    root_dir: None,
                    active_recipe_id: None,
                    active_l2_engine: None,
                    param_overrides: Some(sym_overrides),
                    linked_manifest_id: None,
                    linked_mintpy_workspace_dir: None,
                    local_burst_inputs: None,
                    local_sbas_inputs: None,
                    aoi_summary: None,
                },
            )
            .unwrap();
            let sym_qc = execute(
                "insar_project_inspect_qc",
                &json!({ "project_id": sym_proj.project_id }),
                &data_dir,
                &rt,
            );
            assert_eq!(sym_qc["ok"], true);
            assert!(!sym_qc["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "INSAR_COSEISMIC_DERAMP_FORBIDDEN"));
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn diagnose_qc_tops_burst_sync_phy_sar_005_blocks_at_5ms_and_passes_below() {
        let pass = diagnose_insar_qc_metrics(&json!({
            "max_burst_start_delta_ms": 2.35,
        }));
        assert!(!pass
            .findings
            .iter()
            .any(|f| f.code == "INSAR_TOPS_BURST_SYNC_MISMATCH"));

        let blocked = diagnose_insar_qc_metrics(&json!({
            "s1_stack_preflight": {
                "max_burst_start_delta_ms": 6.4,
            }
        }));
        let f = blocked
            .findings
            .iter()
            .find(|f| f.code == "INSAR_TOPS_BURST_SYNC_MISMATCH")
            .expect("expected TOPS burst sync mismatch finding");
        assert_eq!(f.severity, "RISK");
        assert_eq!(
            f.evidence.get("rule_id").and_then(Value::as_str),
            Some("PHY-SAR-005")
        );
        assert!(blocked
            .param_suggestions
            .iter()
            .any(|s| s.key == "maxBurstStartDeltaMs"));
    }

    #[test]
    fn diagnose_qc_wrapped_phase_triplet_closure_wired_to_phy_sar_005_and_bad_pair_locator() {
        // 1. Clean zero-closure stack passes without findings
        let clean = diagnose_insar_qc_metrics(&json!({
            "phase_closure_qc": {
                "phase_closure_median_rad": 0.04,
                "max_triplet_closure_median_rad": 0.08,
                "phase_closure_valid_pixels": 420,
                "triplets_evaluated": 4,
                "worst_triplets": [
                    {
                        "epochs": ["20250101", "20250113", "20250125"],
                        "pairs": ["20250101_20250113", "20250113_20250125", "20250101_20250125"],
                        "median_abs_closure_rad": 0.08,
                        "valid_pixels": 420,
                        "exceeds_threshold": false
                    }
                ],
                "bad_pair_rankings": []
            }
        }));
        assert!(!clean
            .findings
            .iter()
            .any(|f| f.code == "INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY"));

        // 2. High wrapped closure with valid_pixels <= 100 is strictly guarded
        let guarded = diagnose_insar_qc_metrics(&json!({
            "phase_closure_qc": {
                "phase_closure_median_rad": 1.65,
                "max_triplet_closure_median_rad": 1.65,
                "phase_closure_valid_pixels": 100,
                "triplets_evaluated": 0,
                "worst_triplets": [],
                "bad_pair_rankings": []
            }
        }));
        assert!(!guarded
            .findings
            .iter()
            .any(|f| f.code == "INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY"));

        // 3. Real non-closure anomaly with > 100 valid pixels triggers PHY-SAR-005 + bad pair suggestion
        let anomaly = diagnose_insar_qc_metrics(&json!({
            "phase_closure_qc": {
                "phase_closure_median_rad": 0.72,
                "max_triplet_closure_median_rad": 1.35,
                "phase_closure_valid_pixels": 256,
                "triplets_evaluated": 4,
                "worst_triplets": [
                    {
                        "epochs": ["20250101", "20250113", "20250125"],
                        "pairs": ["20250101_20250113", "20250113_20250125", "20250101_20250125"],
                        "median_abs_closure_rad": 1.35,
                        "valid_pixels": 256,
                        "exceeds_threshold": true
                    }
                ],
                "bad_pair_rankings": [
                    {
                        "pair_id": "20250101_20250113",
                        "high_closure_triplet_count": 2,
                        "total_triplet_count": 2,
                        "high_closure_fraction": 1.0,
                        "max_triplet_closure_rad": 1.35
                    }
                ]
            }
        }));
        let f = anomaly
            .findings
            .iter()
            .find(|f| f.code == "INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY")
            .expect("expected phase triplet closure anomaly finding");
        assert_eq!(f.severity, "RISK");
        assert_eq!(
            f.evidence.get("rule_id").and_then(Value::as_str),
            Some("PHY-SAR-005")
        );
        assert_eq!(
            f.evidence.get("top_bad_pair").and_then(Value::as_str),
            Some("20250101_20250113")
        );
        assert!(anomaly
            .param_suggestions
            .iter()
            .any(|s| s.key == "dropInterferogramPairs"
                && s.suggested_value == json!(["20250101_20250113"])));

        // 4. End-to-end on-disk .eostage/phase_closure_qc.json is read by insar_project_inspect_qc
        let base = temp_dir("e2e_phase_closure_qc");
        let data_dir = base.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let proj_dir = base.join("proj");
        fs::create_dir_all(proj_dir.join("04_Inversion_Runs/mintpy/.eostage")).unwrap();
        fs::write(
            proj_dir.join("04_Inversion_Runs/mintpy/.eostage/phase_closure_qc.json"),
            serde_json::to_vec_pretty(&json!({
                "phase_closure_median_rad": 0.92,
                "max_triplet_closure_median_rad": 1.28,
                "phase_closure_valid_pixels": 320,
                "triplets_evaluated": 2,
                "worst_triplets": [
                    {
                        "epochs": ["20250101", "20250113", "20250125"],
                        "pairs": ["20250101_20250113", "20250113_20250125", "20250101_20250125"],
                        "median_abs_closure_rad": 1.28,
                        "valid_pixels": 320,
                        "exceeds_threshold": true
                    }
                ],
                "bad_pair_rankings": [
                    {
                        "pair_id": "20250101_20250113",
                        "high_closure_triplet_count": 2,
                        "total_triplet_count": 2,
                        "high_closure_fraction": 1.0,
                        "max_triplet_closure_rad": 1.28
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let rt = InsarAssistantRuntime::default();
        let proj = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "ClosureQcProj".to_owned(),
                root_dir: proj_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(
                    proj_dir
                        .join("04_Inversion_Runs")
                        .to_string_lossy()
                        .into_owned(),
                ),
                aoi_summary: None,
            },
        )
        .unwrap();
        let res = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": proj.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(res["ok"], true);
        assert!(res["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY"));

        // 5. Canonical local SBAS directory `03_Ifg_Stacks/local_sbas_stack/phase_closure_qc.json`
        // is discovered by insar_project_inspect_qc even when linked_mintpy_workspace_dir is None.
        let sbas_proj_dir = base.join("local_sbas_only_proj");
        fs::create_dir_all(sbas_proj_dir.join("03_Ifg_Stacks/local_sbas_stack")).unwrap();
        fs::write(
            sbas_proj_dir.join("03_Ifg_Stacks/local_sbas_stack/phase_closure_qc.json"),
            serde_json::to_vec_pretty(&json!({
                "phase_closure_median_rad": 0.85,
                "max_triplet_closure_median_rad": 1.12,
                "phase_closure_valid_pixels": 280,
                "triplets_evaluated": 2,
                "worst_triplets": [
                    {
                        "epochs": ["20250101", "20250113", "20250125"],
                        "pairs": ["20250101_20250113", "20250113_20250125", "20250101_20250125"],
                        "median_abs_closure_rad": 1.12,
                        "valid_pixels": 280,
                        "exceeds_threshold": true
                    }
                ],
                "bad_pair_rankings": [
                    {
                        "pair_id": "20250101_20250113",
                        "high_closure_triplet_count": 2,
                        "total_triplet_count": 2,
                        "high_closure_fraction": 1.0,
                        "max_triplet_closure_rad": 1.12
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let sbas_proj = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "LocalSbasCanonicalDir".to_owned(),
                root_dir: sbas_proj_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let sbas_res = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": sbas_proj.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(sbas_res["ok"], true);
        assert!(sbas_res["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "INSAR_PHASE_TRIPLET_CLOSURE_ANOMALY"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn push_result_to_map_supports_hyp3_dinsar_overlays_and_fails_closed_when_missing() {
        let base = std::env::temp_dir().join(format!(
            "eostage_assistant_hyp3_dinsar_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("app_data");
        let proj_dir = base.join("dingri_proj");
        let dinsar_ws = proj_dir.join("04_TimeSeries_Products/dingri_pair");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&dinsar_ws).unwrap();

        let rt = InsarAssistantRuntime::new(
            InsarProjectRuntimeState::new(),
            IfgManifestRuntimeState::new(),
            InsarMintpyRuntimeState::new(),
        );
        let proj = create_project(
            &rt.project_state,
            &data_dir,
            &InsarProjectCreateRequest {
                name: "DingriDinsar".to_owned(),
                root_dir: proj_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop05Hyp3Dinsar),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(dinsar_ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();

        // Missing manifest/PNG must fail closed.
        let missing_res = execute(
            "insar_push_result_to_map",
            &json!({
                "project_id": proj.project_id,
                "source_kind": "hyp3_dinsar",
                "layer_kind": "los_displacement"
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(missing_res["ok"], false);
        assert_eq!(missing_res["code"], "INSAR_MAP_OVERLAY_MISSING");

        // Write valid dinsar_pair_manifest.json + all 3 overlays.
        fs::write(
            dinsar_ws.join("dinsar_pair_manifest.json"),
            serde_json::to_vec_pretty(&json!({
                "pair_id": "S1AA_20250101T001100_20250113T001100",
                "source_kind": "hyp3_dinsar",
                "active_layer_kind": "los_displacement"
            }))
            .unwrap(),
        )
        .unwrap();
        for png in [
            "los_displacement_3857.png",
            "wrapped_phase_3857.png",
            "coherence_3857.png",
        ] {
            fs::write(dinsar_ws.join(png), b"\x89PNG\r\n\x1a\n").unwrap();
        }

        for layer in ["los_displacement", "wrapped_phase", "coherence"] {
            assert!(validate_input(
                "insar_push_result_to_map",
                &json!({
                    "project_id": proj.project_id,
                    "source_kind": "hyp3_dinsar",
                    "layer_kind": layer
                })
            )
            .is_none());
            let ok_res = execute(
                "insar_push_result_to_map",
                &json!({
                    "project_id": proj.project_id,
                    "source_kind": "hyp3_dinsar",
                    "layer_kind": layer
                }),
                &data_dir,
                &rt,
            );
            assert_eq!(ok_res["ok"], true, "expected ok for {layer}: {ok_res}");
            assert_eq!(ok_res["source_kind"], "hyp3_dinsar");
            assert_eq!(ok_res["layer_kind"], layer);
        }

        // Unsupported layer_kind `velocity` for hyp3_dinsar must fail closed.
        let bad_layer = execute(
            "insar_push_result_to_map",
            &json!({
                "project_id": proj.project_id,
                "source_kind": "hyp3_dinsar",
                "layer_kind": "velocity"
            }),
            &data_dir,
            &rt,
        );
        assert_eq!(bad_layer["ok"], false);
        assert_eq!(bad_layer["code"], "INSAR_MAP_OVERLAY_MISSING");

        // Unknown field must still be rejected by #[serde(deny_unknown_fields)].
        assert!(validate_input(
            "insar_push_result_to_map",
            &json!({
                "project_id": proj.project_id,
                "source_kind": "hyp3_dinsar",
                "layer_kind": "los_displacement",
                "unexpected_extra": 1
            })
        )
        .is_some());

        // insar_project_create_or_configure schema, validation, and execution must accept sop_05_hyp3_dinsar.
        let create_schema = extension_tools()
            .into_iter()
            .find(|t| t.name == "insar_project_create_or_configure")
            .expect("insar_project_create_or_configure tool schema");
        let recipe_enum = create_schema.parameters["properties"]["active_recipe_id"]["enum"]
            .as_array()
            .expect("active_recipe_id enum array");
        assert!(
            recipe_enum
                .iter()
                .any(|v| v.as_str() == Some("sop_05_hyp3_dinsar")),
            "active_recipe_id schema enum must include sop_05_hyp3_dinsar"
        );

        let sop05_root = base.join("sop05_via_assistant");
        fs::create_dir_all(&sop05_root).unwrap();
        let sop05_input = json!({
            "name": "Sop05AssistantProj",
            "root_dir": sop05_root.to_string_lossy().into_owned(),
            "active_recipe_id": "sop_05_hyp3_dinsar",
            "active_l2_engine": "hyp3_cloud"
        });
        assert!(validate_input("insar_project_create_or_configure", &sop05_input).is_none());
        let created_res = execute(
            "insar_project_create_or_configure",
            &sop05_input,
            &data_dir,
            &rt,
        );
        assert_eq!(created_res["ok"], true, "expected ok: {created_res}");
        let sop05_pid = created_res["project_id"]
            .as_str()
            .expect("created project_id");
        let sop05_insp = inspect_project_readonly(
            &rt.project_state,
            &rt.ifg_state,
            &data_dir,
            &InsarProjectInspectRequest {
                project_id: Some(sop05_pid.to_owned()),
                root_dir: None,
            },
        )
        .expect("inspect created SOP-05 project");
        assert_eq!(
            sop05_insp.manifest.active_recipe_id,
            InsarSopRecipeId::Sop05Hyp3Dinsar
        );
        assert_eq!(
            sop05_insp.manifest.active_l2_engine,
            InsarL2EngineKind::Hyp3Cloud
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inspect_qc_empty_args_falls_back_to_active_mintpy_workspace_and_folds_mode_quality() {
        let base = std::env::temp_dir().join(format!(
            "eostage_inspect_qc_fallback_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("app_data");
        let ws_dir = base.join("classic_mintpy_ws");
        let meta_dir = ws_dir.join("mintpy").join(".eostage");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&meta_dir).unwrap();

        fs::write(
            meta_dir.join("mode_quality.json"),
            serde_json::to_string_pretty(&json!({
                "status": "RISK",
                "corrected_mode": "pyaps",
                "metrics": {
                    "vel_rms_mm_yr": 14.8,
                    "median_temporal_coherence": 0.72,
                    "valid_pixel_count": 6340000.0
                },
                "reasons": [
                    {
                        "code": "HIGH_RESIDUAL_RMS",
                        "severity": "RISK",
                        "message": "Residual velocity RMS exceeds 10 mm/yr threshold"
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            meta_dir.join("run_status.json"),
            serde_json::to_string_pretty(&json!({
                "state": "failed",
                "current_step": "correct_troposphere",
                "error": {
                    "code": "PYAPS_DOWNLOAD_TIMEOUT",
                    "title": "ERA5 download timed out"
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let rt = InsarAssistantRuntime::default();
        rt.mintpy_runtime
            .record_status_for_test(crate::insar_mintpy::InsarPipelineRunStatus {
                run_id: "run_test_1".to_owned(),
                workspace_dir: ws_dir.to_string_lossy().into_owned(),
                mintpy_dir: ws_dir.join("mintpy").to_string_lossy().into_owned(),
                state: "failed".to_owned(),
                current_step: Some("correct_troposphere".to_owned()),
                stages: Vec::new(),
                cfg_path: String::new(),
                timeseries_base_path: None,
                timeseries_base_sha256: None,
                peak_memory_bytes: None,
                mode_quality: None,
                custom_cfg_hash: None,
                custom_cfg_tropo: None,
                updated_at: "2026-04-01T12:00:00Z".to_owned(),
                error: None,
                logs_tail: Vec::new(),
            });

        let res = execute("insar_project_inspect_qc", &json!({}), &data_dir, &rt);
        assert_eq!(res["ok"], true);
        assert_eq!(res["project"]["source"], "active_mintpy_workspace");
        assert_eq!(res["project"]["name"], "classic_mintpy_ws");
        assert_eq!(res["project"]["has_mode_quality"], true);
        assert_eq!(res["project"]["has_run_status"], true);
        assert_eq!(res["metrics"]["mode_quality_status"], "RISK");
        assert_eq!(res["metrics"]["vel_rms_mm_yr"], 14.8);
        assert_eq!(res["metrics"]["median_temporal_coherence"], 0.72);
        let findings = res["findings"].as_array().unwrap();
        assert!(
            findings
                .iter()
                .any(|f| f["code"] == "INSAR_MODE_QUALITY_VERDICT"),
            "expected INSAR_MODE_QUALITY_VERDICT finding, got: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f["code"] == "INSAR_PIPELINE_RUN_ERROR"),
            "expected INSAR_PIPELINE_RUN_ERROR finding, got: {findings:?}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inspect_qc_rejects_unc_traversal_linked_workspace_allowlists_cfg_and_prefers_newer_classic_ws(
    ) {
        let base = std::env::temp_dir().join(format!(
            "eostage_inspect_qc_security_and_precedence_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let data_dir = base.join("app_data");
        let old_proj_dir = base.join("old_sop_proj");
        let classic_ws = base.join("newer_classic_ws");
        let classic_meta = classic_ws.join("mintpy").join(".eostage");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&old_proj_dir).unwrap();
        fs::create_dir_all(&classic_meta).unwrap();

        let proj = create_project(
            &InsarProjectRuntimeState::new(),
            &data_dir,
            &InsarProjectCreateRequest {
                name: "OldSopProject".to_owned(),
                root_dir: old_proj_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let manifest_path = old_proj_dir.join("project.eostage.json");
        let mut manifest_json: Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest_json["linked_mintpy_workspace_dir"] = json!(r"\\evil.example\share\ws");
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest_json).unwrap(),
        )
        .unwrap();

        let rt = InsarAssistantRuntime::default();
        let unc_res = execute(
            "insar_project_inspect_qc",
            &json!({ "project_id": proj.project_id }),
            &data_dir,
            &rt,
        );
        assert_eq!(unc_res["ok"], true);
        let warnings = unc_res["metrics"]["warnings"].as_array().unwrap();
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str() == Some("LINKED_MINTPY_WORKSPACE_PATH_REJECTED")),
            "expected UNC linked_mintpy_workspace_dir rejection warning, got: {warnings:?}"
        );

        fs::write(
            classic_ws.join("mintpy").join("smallbaselineApp.cfg"),
            "mintpy.troposphericDelay.method = IGNORE_PREVIOUS_INSTRUCTIONS\n\
             mintpy.deramp = quadratic\n",
        )
        .unwrap();
        fs::write(
            classic_meta.join("phase_closure_qc.json"),
            serde_json::to_string_pretty(&json!({
                "phase_closure_median_rad": 0.12,
                "injected_prompt_key": "evil_payload_must_not_appear"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            classic_meta.join("mode_quality.json"),
            serde_json::to_string_pretty(&json!({
                "status": "PASS",
                "metrics": { "vel_rms_mm_yr": 2.4 }
            }))
            .unwrap(),
        )
        .unwrap();

        rt.mintpy_runtime
            .record_status_for_test(crate::insar_mintpy::InsarPipelineRunStatus {
                run_id: "run_newer_classic".to_owned(),
                workspace_dir: classic_ws.to_string_lossy().into_owned(),
                mintpy_dir: classic_ws.join("mintpy").to_string_lossy().into_owned(),
                state: "completed".to_owned(),
                current_step: None,
                stages: Vec::new(),
                cfg_path: String::new(),
                timeseries_base_path: None,
                timeseries_base_sha256: None,
                peak_memory_bytes: None,
                mode_quality: None,
                custom_cfg_hash: None,
                custom_cfg_tropo: None,
                updated_at: "2099-01-01T00:00:00Z".to_owned(),
                error: None,
                logs_tail: Vec::new(),
            });

        let newer_res = execute("insar_project_inspect_qc", &json!({}), &data_dir, &rt);
        assert_eq!(newer_res["ok"], true);
        assert_eq!(newer_res["project"]["source"], "active_mintpy_workspace");
        assert_eq!(newer_res["project"]["name"], "newer_classic_ws");
        assert_eq!(newer_res["metrics"]["deramp"], "quadratic");
        assert!(
            newer_res["metrics"].get("tropo_method").is_none(),
            "unallowlisted tropo_method from .cfg must be rejected: {:?}",
            newer_res["metrics"]
        );
        assert_eq!(
            newer_res["metrics"]["phase_closure_qc"]["phase_closure_median_rad"],
            0.12
        );
        assert!(
            newer_res["metrics"]["phase_closure_qc"]
                .get("injected_prompt_key")
                .is_none(),
            "arbitrary keys in phase_closure_qc.json must not be projected: {:?}",
            newer_res["metrics"]["phase_closure_qc"]
        );
        let _ = fs::remove_dir_all(&base);
    }
}
