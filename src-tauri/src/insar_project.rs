//! Standardized InSAR project manifest (`project.eostage.json` v1), declarative
//! 4-SOP recipe registry, non-destructive disk scanner, and truthful per-stage
//! QC report aggregator.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ShellError;
use crate::hyp3::{
    now_rfc3339, open_dir_with_os, shell_err, validate_output_dir, write_atomic_json,
};
use crate::ifg_manifest::{IfgManifestRuntimeState, IfgStackSummary};
use crate::insar_mintpy::{
    collect_gacos_signatures_for_dir, collect_relative_pair_signature,
    compute_stage_fingerprint_with_context, encode_safe_png_data_url, locate_effective_input_root,
    resolve_custom_cfg_context, resolve_gacos_dir_for_cfg, resolve_legacy_disk_custom_cfg_context,
    stage_expected_outputs_exist, InsarModeQualityVerdict, InsarPipelineConfigParams,
    InsarPipelineRunStatus,
};

const MAX_SNAPSHOT_PNG_BYTES: u64 = 8 * 1024 * 1024;

pub const INSAR_PROJECT_SCHEMA_VERSION: u32 = 1;
pub const INSAR_PROJECTS_INDEX_FILENAME: &str = "insar_projects_index.v1.json";
pub const INSAR_PROJECT_MANIFEST_FILENAME: &str = "project.eostage.json";

const EOSTAGE_META_DIR: &str = ".eostage";
const STAGES_SUBDIR: &str = "stages";
const RUN_STATUS_FILENAME: &str = "run_status.json";
const MODE_QUALITY_FILENAME: &str = "mode_quality.json";
const CORRECTIONS_REPORT_FILENAME: &str = "corrections_report.json";
const STAGE_MARKER_SCHEMA_VERSION: u32 = 2;

const MAX_SCAN_DEPTH: usize = 3;
const MAX_SCAN_ENTRIES: usize = 4_000;
const MAX_INDEX_ENTRIES: usize = 256;

const BUCKET_SPECS: &[(&str, &str, &str)] = &[
    ("01_inputs", "01_Inputs", "no_inputs"),
    ("02_rslc_pool", "02_RSLC_Pool", "no_local_rslc"),
    ("03_ifg_stacks", "03_Ifg_Stacks", "no_ifg_stacks"),
    (
        "04_inversion_runs",
        "04_Inversion_Runs",
        "no_inversion_runs",
    ),
];

const MINTPY_STAGE_ORDER: &[&str] = &[
    "load_data",
    "modify_network",
    "reference_point",
    "correct_unwrap_error",
    "invert_network",
    "correct_SET",
    "correct_troposphere",
];

#[derive(Clone, Default)]
pub struct InsarProjectRuntimeState {
    io_lock: Arc<Mutex<()>>,
}

impl InsarProjectRuntimeState {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InsarSopRecipeId {
    #[serde(rename = "sop_01_local_dinsar", alias = "sop01_local_dinsar")]
    Sop01LocalDinsar,
    #[serde(
        rename = "sop_02_local_sbas",
        alias = "sop_02_local_ipgs",
        alias = "sop02_local_ipgs",
        alias = "sop02_local_sbas"
    )]
    Sop02LocalSbas,
    #[serde(rename = "sop_03_hyp3_mintpy_sbas", alias = "sop03_hyp3_mintpy_sbas")]
    Sop03Hyp3MintpySbas,
    #[serde(
        rename = "sop_04_external_timeseries",
        alias = "sop04_external_timeseries"
    )]
    Sop04ExternalTimeseries,
    #[serde(rename = "sop_05_hyp3_dinsar", alias = "sop05_hyp3_dinsar")]
    Sop05Hyp3Dinsar,
}

impl InsarSopRecipeId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sop01LocalDinsar => "sop_01_local_dinsar",
            Self::Sop02LocalSbas => "sop_02_local_sbas",
            Self::Sop03Hyp3MintpySbas => "sop_03_hyp3_mintpy_sbas",
            Self::Sop04ExternalTimeseries => "sop_04_external_timeseries",
            Self::Sop05Hyp3Dinsar => "sop_05_hyp3_dinsar",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsarL2EngineKind {
    RustLocal,
    Hyp3Cloud,
    NisarL2Local,
    ExternalIngest,
    RemoteSshSlurm,
}

/// Non-secret remote HPC compute binding persisted inside an InSAR project manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteComputeProjectBinding {
    pub profile_id: String,
    pub engine_kind: String,
    pub remote_work_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_slurm_job_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsarEngineSupportState {
    Executable,
    PlannedL2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InsarSopLayer {
    #[serde(rename = "L1")]
    L1,
    #[serde(rename = "L2")]
    L2,
    #[serde(rename = "L3")]
    L3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageQcStatus {
    Pass,
    Warn,
    Block,
    Cached,
    Skipped,
    Running,
    Pending,
    Planned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsarSopEngineOption {
    pub engine: InsarL2EngineKind,
    pub support_state: InsarEngineSupportState,
    pub label_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsarSopNode {
    pub node_id: String,
    pub layer: InsarSopLayer,
    pub order: u32,
    pub label_key: String,
    #[serde(default)]
    pub locked_params: Vec<String>,
    #[serde(default)]
    pub default_params: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub upstream_node_ids: Vec<String>,
    #[serde(default)]
    pub affected_param_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsarSopRecipe {
    pub recipe_id: InsarSopRecipeId,
    pub label_key: String,
    pub description_key: String,
    pub default_l2_engine: InsarL2EngineKind,
    pub engine_support_state: InsarEngineSupportState,
    pub allowed_l2_engines: Vec<InsarSopEngineOption>,
    pub nodes: Vec<InsarSopNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsarProjectIndexEntry {
    pub project_id: String,
    pub name: String,
    pub root_dir: String,
    pub updated_at: String,
    pub exists_on_disk: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InsarProjectAoiSummary {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub bbox_wgs84: Option<[f64; 4]>,
    #[serde(default)]
    pub crs_epsg: Option<i64>,
    #[serde(default)]
    pub orbit_direction: Option<String>,
    #[serde(default)]
    pub relative_orbit: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InsarRunMetricsSnapshot {
    #[serde(default)]
    pub pair_count: Option<usize>,
    #[serde(default)]
    pub epoch_count: Option<usize>,
    #[serde(default)]
    pub min_mm_yr: Option<f64>,
    #[serde(default)]
    pub max_mm_yr: Option<f64>,
    #[serde(default)]
    pub mean_mm_yr: Option<f64>,
    #[serde(default)]
    pub p98_abs_mm_yr: Option<f64>,
    #[serde(default)]
    pub valid_sampled_pixels: Option<u64>,
    #[serde(default)]
    pub duration_ms_total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colormap: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsarProjectRunEntry {
    pub run_id: String,
    pub recipe_id: InsarSopRecipeId,
    pub l2_engine: InsarL2EngineKind,
    pub created_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
    pub final_state: String,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default)]
    pub mintpy_dir: Option<String>,
    #[serde(default)]
    pub snapshot_dir: Option<String>,
    #[serde(default)]
    pub param_overrides_snapshot: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub metrics: InsarRunMetricsSnapshot,
    #[serde(default)]
    pub mode_quality_status: Option<String>,
    #[serde(default)]
    pub mode_quality_verdict_id: Option<String>,
    #[serde(default)]
    pub preview_png_path: Option<String>,
    #[serde(default)]
    pub preview_png_data_url: Option<String>,
    #[serde(default)]
    pub map_overlay_png_path: Option<String>,
    #[serde(default)]
    pub map_overlay_bounds_latlon: Option<[f64; 4]>,
    #[serde(default)]
    pub timeseries_base_sha256: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BurstPairInputPaths {
    pub master_tiff: String,
    pub master_xml: String,
    pub secondary_tiff: String,
    pub secondary_xml: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubswathBurstGroup {
    pub subswath: String,
    #[serde(default)]
    pub pairs: Vec<BurstPairInputPaths>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBurstPairInputs {
    #[serde(default)]
    pub master_tiff: Option<String>,
    #[serde(default)]
    pub master_xml: Option<String>,
    #[serde(default)]
    pub secondary_tiff: Option<String>,
    #[serde(default)]
    pub secondary_xml: Option<String>,
    #[serde(default)]
    pub dem_path: Option<String>,
    #[serde(default)]
    pub master_eof: Option<String>,
    #[serde(default)]
    pub secondary_eof: Option<String>,
    #[serde(default)]
    pub extra_burst_pairs: Vec<BurstPairInputPaths>,
    #[serde(default)]
    pub subswath_groups: Vec<SubswathBurstGroup>,
    #[serde(default = "default_true_sig")]
    pub esd_enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSbasSubswathBurst {
    pub tiff_path: String,
    pub xml_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eof_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSbasEpochSubswath {
    pub subswath: String,
    pub bursts: Vec<LocalSbasSubswathBurst>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSbasEpochInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default)]
    pub tiff_path: String,
    #[serde(default)]
    pub xml_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eof_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subswaths: Vec<LocalSbasEpochSubswath>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSbasStackInputs {
    #[serde(default)]
    pub epochs: Vec<LocalSbasEpochInput>,
    #[serde(default)]
    pub dem_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esd_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seam_blend_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seam_feather_half_width_px: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsarProjectManifest {
    pub schema_version: u32,
    pub project_id: String,
    pub name: String,
    pub root_dir: String,
    pub created_at: String,
    pub updated_at: String,
    pub active_recipe_id: InsarSopRecipeId,
    pub active_l2_engine: InsarL2EngineKind,
    #[serde(default)]
    pub linked_manifest_id: Option<String>,
    #[serde(default)]
    pub linked_mintpy_workspace_dir: Option<String>,
    #[serde(default)]
    pub local_burst_inputs: Option<LocalBurstPairInputs>,
    #[serde(default)]
    pub local_sbas_inputs: Option<LocalSbasStackInputs>,
    #[serde(default)]
    pub aoi_summary: Option<InsarProjectAoiSummary>,
    #[serde(default)]
    pub param_overrides: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_compute_binding: Option<RemoteComputeProjectBinding>,
    #[serde(default)]
    pub runs: Vec<InsarProjectRunEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsarAssetNode {
    pub asset_id: String,
    pub bucket: String,
    pub label: String,
    pub abs_path: String,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    pub exists_on_disk: bool,
    #[serde(default)]
    pub producer_node_id: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub metadata_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsarAssetBucket {
    pub bucket_key: String,
    pub dir_name: String,
    pub dir_path: String,
    pub exists_on_disk: bool,
    pub items: Vec<InsarAssetNode>,
    #[serde(default)]
    pub empty_reason: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAssetTreeSnapshot {
    pub project_root: String,
    pub scanned_at: String,
    pub buckets: Vec<InsarAssetBucket>,
    pub total_entries_scanned: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageQcReport {
    pub node_id: String,
    pub layer: InsarSopLayer,
    pub status: StageQcStatus,
    pub stale_due_to_override: bool,
    #[serde(default)]
    pub metrics: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub info_notes: Vec<String>,
    #[serde(default)]
    pub blocking_error: Option<String>,
    #[serde(default)]
    pub evidence_paths: Vec<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsarProjectInspection {
    pub manifest: InsarProjectManifest,
    pub recipe: InsarSopRecipe,
    pub available_recipes: Vec<InsarSopRecipe>,
    pub assets: ProjectAssetTreeSnapshot,
    pub qc_reports: Vec<StageQcReport>,
    pub effective_params: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsarProjectCreateRequest {
    pub name: String,
    pub root_dir: String,
    #[serde(default)]
    pub active_recipe_id: Option<InsarSopRecipeId>,
    #[serde(default)]
    pub active_l2_engine: Option<InsarL2EngineKind>,
    #[serde(default)]
    pub linked_manifest_id: Option<String>,
    #[serde(default)]
    pub linked_mintpy_workspace_dir: Option<String>,
    #[serde(default)]
    pub aoi_summary: Option<InsarProjectAoiSummary>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsarProjectOpenRequest {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsarProjectInspectRequest {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InsarProjectUpdateRecipeRequest {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
    #[serde(default)]
    pub active_recipe_id: Option<InsarSopRecipeId>,
    #[serde(default)]
    pub active_l2_engine: Option<InsarL2EngineKind>,
    #[serde(default)]
    pub param_overrides: Option<BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    pub linked_manifest_id: Option<Option<String>>,
    #[serde(default)]
    pub linked_mintpy_workspace_dir: Option<Option<String>>,
    #[serde(default)]
    pub local_burst_inputs: Option<Option<LocalBurstPairInputs>>,
    #[serde(default)]
    pub local_sbas_inputs: Option<Option<LocalSbasStackInputs>>,
    #[serde(default)]
    pub aoi_summary: Option<Option<InsarProjectAoiSummary>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsarProjectRecordRunRequest {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
    pub run: InsarProjectRunEntry,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsarProjectOpenDirRequest {
    pub project_id: String,
    #[serde(default)]
    pub target_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedProjectIndex {
    schema_version: u32,
    #[serde(default)]
    entries: Vec<PersistedIndexEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedIndexEntry {
    project_id: String,
    name: String,
    root_dir: String,
    updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
struct StageDoneMarkerLite {
    schema_version: u32,
    #[serde(default)]
    fingerprint: String,
    #[serde(default)]
    duration_ms: u64,
}

fn s(v: &str) -> String {
    v.to_owned()
}

fn json_bool(v: bool) -> serde_json::Value {
    serde_json::Value::Bool(v)
}

fn json_str(v: &str) -> serde_json::Value {
    serde_json::Value::String(v.to_owned())
}

fn json_f64(v: f64) -> serde_json::Value {
    serde_json::json!(v)
}

fn mintpy_l3_nodes(upstream_of_load_data: &str) -> Vec<InsarSopNode> {
    vec![
        InsarSopNode {
            node_id: s("load_data"),
            layer: InsarSopLayer::L3,
            order: 40,
            label_key: s("panels.hyp3.pipelineStepLoadData"),
            locked_params: vec![s("input_format")],
            default_params: BTreeMap::from([(s("input_format"), json_str("hyp3_geotiff"))]),
            upstream_node_ids: vec![s(upstream_of_load_data)],
            affected_param_keys: vec![
                s("nisar_apply_ionosphere_correction"),
                s("nisar_frequency"),
                s("nisar_polarization"),
            ],
        },
        InsarSopNode {
            node_id: s("modify_network"),
            layer: InsarSopLayer::L3,
            order: 50,
            label_key: s("panels.hyp3.pipelineStepModifyNetwork"),
            locked_params: vec![],
            default_params: BTreeMap::from([
                (s("network_coherence_based"), json_bool(true)),
                (s("network_min_coherence"), json_f64(0.45)),
                (s("network_keep_min_span_tree"), json_bool(true)),
            ]),
            upstream_node_ids: vec![s("load_data")],
            affected_param_keys: vec![
                s("network_coherence_based"),
                s("network_min_coherence"),
                s("network_keep_min_span_tree"),
            ],
        },
        InsarSopNode {
            node_id: s("reference_point"),
            layer: InsarSopLayer::L3,
            order: 60,
            label_key: s("panels.hyp3.pipelineStepReferencePoint"),
            locked_params: vec![],
            default_params: BTreeMap::from([(s("reference_lalo"), json_str(""))]),
            upstream_node_ids: vec![s("modify_network")],
            affected_param_keys: vec![s("reference_lalo")],
        },
        InsarSopNode {
            node_id: s("correct_unwrap_error"),
            layer: InsarSopLayer::L3,
            order: 70,
            label_key: s("panels.hyp3.pipelineStepUnwrapError"),
            locked_params: vec![],
            default_params: BTreeMap::from([(s("unwrap_error_method"), json_str("no"))]),
            upstream_node_ids: vec![s("reference_point")],
            affected_param_keys: vec![s("unwrap_error_method")],
        },
        InsarSopNode {
            node_id: s("invert_network"),
            layer: InsarSopLayer::L3,
            order: 80,
            label_key: s("panels.hyp3.pipelineStepInvertNetwork"),
            locked_params: vec![],
            default_params: BTreeMap::from([(s("inversion_weight_func"), json_str("var"))]),
            upstream_node_ids: vec![s("correct_unwrap_error")],
            affected_param_keys: vec![s("inversion_weight_func")],
        },
        InsarSopNode {
            node_id: s("correct_troposphere"),
            layer: InsarSopLayer::L3,
            order: 90,
            label_key: s("panels.hyp3.pipelineStepCorrectTroposphere"),
            locked_params: vec![],
            default_params: BTreeMap::from([(s("tropo_method"), json_str("no"))]),
            upstream_node_ids: vec![s("invert_network")],
            affected_param_keys: vec![s("tropo_method")],
        },
        InsarSopNode {
            node_id: s("post_process"),
            layer: InsarSopLayer::L3,
            order: 100,
            label_key: s("panels.hyp3.pipelineStepPostProcess"),
            locked_params: vec![s("mode_quality_contract_version")],
            default_params: BTreeMap::from([(
                s("mode_quality_contract_version"),
                serde_json::json!(2),
            )]),
            upstream_node_ids: vec![s("correct_troposphere")],
            affected_param_keys: vec![],
        },
    ]
}

/// Declarative single source of truth for the 4 standard InSAR SOP recipes.
pub fn builtin_sop_recipes() -> Vec<InsarSopRecipe> {
    let mut sop3_nodes = vec![
        InsarSopNode {
            node_id: s("l1_scene_pairing"),
            layer: InsarSopLayer::L1,
            order: 10,
            label_key: s("panels.insarPipeline.nodeScenePairing"),
            locked_params: vec![],
            default_params: BTreeMap::new(),
            upstream_node_ids: vec![],
            affected_param_keys: vec![],
        },
        InsarSopNode {
            node_id: s("l2_hyp3_cloud_jobs"),
            layer: InsarSopLayer::L2,
            order: 20,
            label_key: s("panels.insarPipeline.nodeHyp3CloudJobs"),
            locked_params: vec![s("l2_engine")],
            default_params: BTreeMap::from([(s("l2_engine"), json_str("hyp3_cloud"))]),
            upstream_node_ids: vec![s("l1_scene_pairing")],
            affected_param_keys: vec![],
        },
        InsarSopNode {
            node_id: s("l2_stack_prepare"),
            layer: InsarSopLayer::L2,
            order: 30,
            label_key: s("panels.hyp3.pipelineStepWorkspacePrepare"),
            locked_params: vec![],
            default_params: BTreeMap::new(),
            upstream_node_ids: vec![s("l2_hyp3_cloud_jobs")],
            affected_param_keys: vec![],
        },
    ];
    sop3_nodes.extend(mintpy_l3_nodes("l2_stack_prepare"));

    let mut sop4_nodes = vec![
        InsarSopNode {
            node_id: s("l1_external_import"),
            layer: InsarSopLayer::L1,
            order: 10,
            label_key: s("panels.insarPipeline.nodeExternalImport"),
            locked_params: vec![],
            default_params: BTreeMap::new(),
            upstream_node_ids: vec![],
            affected_param_keys: vec![],
        },
        InsarSopNode {
            node_id: s("l2_stack_prepare"),
            layer: InsarSopLayer::L2,
            order: 20,
            label_key: s("panels.hyp3.pipelineStepWorkspacePrepare"),
            locked_params: vec![],
            default_params: BTreeMap::new(),
            upstream_node_ids: vec![s("l1_external_import")],
            affected_param_keys: vec![],
        },
    ];
    sop4_nodes.extend(mintpy_l3_nodes("l2_stack_prepare"));

    vec![
        InsarSopRecipe {
            recipe_id: InsarSopRecipeId::Sop01LocalDinsar,
            label_key: s("panels.insarSop.sop01Label"),
            description_key: s("panels.insarSop.sop01Desc"),
            default_l2_engine: InsarL2EngineKind::RustLocal,
            engine_support_state: InsarEngineSupportState::Executable,
            allowed_l2_engines: vec![InsarSopEngineOption {
                engine: InsarL2EngineKind::RustLocal,
                support_state: InsarEngineSupportState::Executable,
                label_key: s("panels.insarSop.engineRustLocal"),
            }],
            nodes: vec![
                InsarSopNode {
                    node_id: s("l1_rslc_select"),
                    layer: InsarSopLayer::L1,
                    order: 10,
                    label_key: s("panels.insarPipeline.nodeRslcSelect"),
                    locked_params: vec![],
                    default_params: BTreeMap::new(),
                    upstream_node_ids: vec![],
                    affected_param_keys: vec![],
                },
                InsarSopNode {
                    node_id: s("l1_dem_orbit"),
                    layer: InsarSopLayer::L1,
                    order: 20,
                    label_key: s("panels.insarPipeline.nodeDemOrbit"),
                    locked_params: vec![],
                    default_params: BTreeMap::new(),
                    upstream_node_ids: vec![s("l1_rslc_select")],
                    affected_param_keys: vec![],
                },
                InsarSopNode {
                    node_id: s("l2_local_coreg_ifg"),
                    layer: InsarSopLayer::L2,
                    order: 30,
                    label_key: s("panels.insarPipeline.nodeLocalCoregIfg"),
                    locked_params: vec![],
                    default_params: BTreeMap::from([
                        (s("multilook_range"), serde_json::json!(10)),
                        (s("multilook_azimuth"), serde_json::json!(2)),
                        (s("write_rslc"), json_bool(true)),
                        (s("goldstein_enabled"), json_bool(true)),
                        (s("goldstein_alpha_mode"), json_str("adaptive")),
                        (s("goldstein_alpha"), serde_json::json!(0.5)),
                    ]),
                    upstream_node_ids: vec![s("l1_dem_orbit")],
                    affected_param_keys: vec![
                        s("multilook_range"),
                        s("multilook_azimuth"),
                        s("write_rslc"),
                        s("goldstein_enabled"),
                        s("goldstein_alpha_mode"),
                        s("goldstein_alpha"),
                    ],
                },
                InsarSopNode {
                    node_id: s("l2_local_unwrap"),
                    layer: InsarSopLayer::L2,
                    order: 40,
                    label_key: s("panels.insarPipeline.nodeLocalUnwrap"),
                    locked_params: vec![],
                    default_params: BTreeMap::from([
                        (s("unwrap_method"), serde_json::json!("mcf")),
                        (s("unwrap_coherence_threshold"), serde_json::json!(0.25)),
                        (s("unwrap_min_component_pixels"), serde_json::json!(64)),
                    ]),
                    upstream_node_ids: vec![s("l2_local_coreg_ifg")],
                    affected_param_keys: vec![
                        s("unwrap_method"),
                        s("unwrap_coherence_threshold"),
                        s("unwrap_min_component_pixels"),
                    ],
                },
                InsarSopNode {
                    node_id: s("l3_dinsar_geocode_qc"),
                    layer: InsarSopLayer::L3,
                    order: 50,
                    label_key: s("panels.insarPipeline.nodeDinsarGeocodeQc"),
                    locked_params: vec![],
                    default_params: BTreeMap::from([
                        (s("geocode_enabled"), json_bool(true)),
                        (
                            s("geocode_resolution_deg"),
                            serde_json::json!(insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG),
                        ),
                    ]),
                    upstream_node_ids: vec![s("l2_local_unwrap")],
                    affected_param_keys: vec![s("geocode_enabled"), s("geocode_resolution_deg")],
                },
            ],
        },
        InsarSopRecipe {
            recipe_id: InsarSopRecipeId::Sop02LocalSbas,
            label_key: s("panels.insarSop.sop02Label"),
            description_key: s("panels.insarSop.sop02Desc"),
            default_l2_engine: InsarL2EngineKind::RustLocal,
            engine_support_state: InsarEngineSupportState::Executable,
            allowed_l2_engines: vec![InsarSopEngineOption {
                engine: InsarL2EngineKind::RustLocal,
                support_state: InsarEngineSupportState::Executable,
                label_key: s("panels.insarSop.engineRustLocal"),
            }],
            nodes: {
                let mut sop2_nodes = vec![
                    InsarSopNode {
                        node_id: s("l1_rslc_pool"),
                        layer: InsarSopLayer::L1,
                        order: 10,
                        label_key: s("panels.insarPipeline.nodeRslcPool"),
                        locked_params: vec![],
                        default_params: BTreeMap::new(),
                        upstream_node_ids: vec![],
                        affected_param_keys: vec![],
                    },
                    InsarSopNode {
                        node_id: s("l1_baseline_plan"),
                        layer: InsarSopLayer::L1,
                        order: 20,
                        label_key: s("panels.insarPipeline.nodeBaselinePlan"),
                        locked_params: vec![],
                        default_params: BTreeMap::from([
                            (s("max_temporal_baseline_days"), serde_json::json!(60.0)),
                            (s("max_perp_baseline_m"), serde_json::json!(200.0)),
                            (s("k_nearest"), serde_json::json!(3)),
                        ]),
                        upstream_node_ids: vec![s("l1_rslc_pool")],
                        affected_param_keys: vec![
                            s("max_temporal_baseline_days"),
                            s("max_perp_baseline_m"),
                            s("k_nearest"),
                        ],
                    },
                    InsarSopNode {
                        node_id: s("l2_local_ifg_stack"),
                        layer: InsarSopLayer::L2,
                        order: 30,
                        label_key: s("panels.insarPipeline.nodeLocalIfgStack"),
                        locked_params: vec![],
                        default_params: BTreeMap::from([
                            (s("unwrap_method"), json_str("mcf")),
                            (s("coherence_threshold"), serde_json::json!(0.25)),
                            (s("multilook_range"), serde_json::json!(10)),
                            (s("multilook_azimuth"), serde_json::json!(2)),
                        ]),
                        upstream_node_ids: vec![s("l1_baseline_plan")],
                        affected_param_keys: vec![
                            s("max_temporal_baseline_days"),
                            s("max_perp_baseline_m"),
                            s("k_nearest"),
                            s("unwrap_method"),
                            s("coherence_threshold"),
                            s("multilook_range"),
                            s("multilook_azimuth"),
                        ],
                    },
                ];
                sop2_nodes.extend(mintpy_l3_nodes("l2_local_ifg_stack"));
                sop2_nodes
            },
        },
        InsarSopRecipe {
            recipe_id: InsarSopRecipeId::Sop03Hyp3MintpySbas,
            label_key: s("panels.insarSop.sop03Label"),
            description_key: s("panels.insarSop.sop03Desc"),
            default_l2_engine: InsarL2EngineKind::Hyp3Cloud,
            engine_support_state: InsarEngineSupportState::Executable,
            allowed_l2_engines: vec![
                InsarSopEngineOption {
                    engine: InsarL2EngineKind::Hyp3Cloud,
                    support_state: InsarEngineSupportState::Executable,
                    label_key: s("panels.insarSop.engineHyp3Cloud"),
                },
                InsarSopEngineOption {
                    engine: InsarL2EngineKind::RemoteSshSlurm,
                    support_state: InsarEngineSupportState::Executable,
                    label_key: s("panels.insarSop.engineRemoteSshSlurm"),
                },
                InsarSopEngineOption {
                    engine: InsarL2EngineKind::ExternalIngest,
                    support_state: InsarEngineSupportState::Executable,
                    label_key: s("panels.insarSop.engineExternalIngest"),
                },
            ],
            nodes: sop3_nodes,
        },
        InsarSopRecipe {
            recipe_id: InsarSopRecipeId::Sop04ExternalTimeseries,
            label_key: s("panels.insarSop.sop04Label"),
            description_key: s("panels.insarSop.sop04Desc"),
            default_l2_engine: InsarL2EngineKind::ExternalIngest,
            engine_support_state: InsarEngineSupportState::Executable,
            allowed_l2_engines: vec![
                InsarSopEngineOption {
                    engine: InsarL2EngineKind::ExternalIngest,
                    support_state: InsarEngineSupportState::Executable,
                    label_key: s("panels.insarSop.engineExternalIngest"),
                },
                InsarSopEngineOption {
                    engine: InsarL2EngineKind::RemoteSshSlurm,
                    support_state: InsarEngineSupportState::Executable,
                    label_key: s("panels.insarSop.engineRemoteSshSlurm"),
                },
                InsarSopEngineOption {
                    engine: InsarL2EngineKind::NisarL2Local,
                    support_state: InsarEngineSupportState::Executable,
                    label_key: s("panels.insarSop.engineNisarL2Local"),
                },
            ],
            nodes: sop4_nodes,
        },
        InsarSopRecipe {
            recipe_id: InsarSopRecipeId::Sop05Hyp3Dinsar,
            label_key: s("panels.insarSop.sop05Label"),
            description_key: s("panels.insarSop.sop05Desc"),
            default_l2_engine: InsarL2EngineKind::Hyp3Cloud,
            engine_support_state: InsarEngineSupportState::Executable,
            allowed_l2_engines: vec![InsarSopEngineOption {
                engine: InsarL2EngineKind::Hyp3Cloud,
                support_state: InsarEngineSupportState::Executable,
                label_key: s("panels.insarSop.engineHyp3Cloud"),
            }],
            nodes: vec![
                InsarSopNode {
                    node_id: s("l1_pair_select"),
                    layer: InsarSopLayer::L1,
                    order: 10,
                    label_key: s("panels.insarPipeline.nodeDinsarPairSelect"),
                    locked_params: vec![],
                    default_params: BTreeMap::new(),
                    upstream_node_ids: vec![],
                    affected_param_keys: vec![],
                },
                InsarSopNode {
                    node_id: s("l2_hyp3_single_pair"),
                    layer: InsarSopLayer::L2,
                    order: 20,
                    label_key: s("panels.insarPipeline.nodeHyp3SinglePair"),
                    locked_params: vec![s("l2_engine")],
                    default_params: BTreeMap::from([
                        (s("l2_engine"), json_str("hyp3_cloud")),
                        (s("include_wrapped_phase"), json_bool(true)),
                        (s("include_dem"), json_bool(true)),
                        (s("include_los_displacement"), json_bool(true)),
                    ]),
                    upstream_node_ids: vec![s("l1_pair_select")],
                    affected_param_keys: vec![
                        s("include_wrapped_phase"),
                        s("include_dem"),
                        s("include_los_displacement"),
                    ],
                },
                InsarSopNode {
                    node_id: s("l3_dinsar_map_qc"),
                    layer: InsarSopLayer::L3,
                    order: 30,
                    label_key: s("panels.insarPipeline.nodeDinsarMapQc"),
                    locked_params: vec![],
                    default_params: BTreeMap::from([
                        (s("min_coherence"), json_f64(0.25)),
                        (s("apply_water_mask"), json_bool(true)),
                        (s("fringe_scale"), json_f64(1.0)),
                    ]),
                    upstream_node_ids: vec![s("l2_hyp3_single_pair")],
                    affected_param_keys: vec![
                        s("min_coherence"),
                        s("apply_water_mask"),
                        s("fringe_scale"),
                    ],
                },
            ],
        },
    ]
}

pub(crate) fn find_recipe(recipe_id: InsarSopRecipeId) -> InsarSopRecipe {
    builtin_sop_recipes()
        .into_iter()
        .find(|r| r.recipe_id == recipe_id)
        .expect("all InsarSopRecipeId variants exist in builtin_sop_recipes")
}

fn recipe_default_params(recipe: &InsarSopRecipe) -> BTreeMap<String, serde_json::Value> {
    let mut defaults = BTreeMap::new();
    for node in &recipe.nodes {
        for (k, v) in &node.default_params {
            defaults.insert(k.clone(), v.clone());
        }
    }
    defaults
}

fn recipe_locked_params(recipe: &InsarSopRecipe) -> BTreeSet<String> {
    let mut locked = BTreeSet::new();
    for node in &recipe.nodes {
        for k in &node.locked_params {
            locked.insert(k.clone());
        }
    }
    locked
}

fn json_values_equivalent(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a, b) {
        (serde_json::Value::Number(na), serde_json::Value::Number(nb)) => {
            match (na.as_f64(), nb.as_f64()) {
                (Some(fa), Some(fb)) if fa.is_finite() && fb.is_finite() => (fa - fb).abs() < 1e-9,
                _ => na == nb,
            }
        }
        (serde_json::Value::String(sa), serde_json::Value::String(sb)) => sa.trim() == sb.trim(),
        _ => a == b,
    }
}

/// Validates that no locked param is overridden and strips entries that equal
/// the recipe's own defaults so `param_overrides` holds strictly true diffs.
pub(crate) fn normalize_param_overrides(
    recipe: &InsarSopRecipe,
    incoming: &BTreeMap<String, serde_json::Value>,
) -> Result<BTreeMap<String, serde_json::Value>, ShellError> {
    let locked = recipe_locked_params(recipe);
    let defaults = recipe_default_params(recipe);
    let mut normalized = BTreeMap::new();
    for (key, value) in incoming {
        let trimmed_key = key.trim();
        if trimmed_key.is_empty() || trimmed_key.chars().any(char::is_control) {
            return Err(shell_err(
                "INSAR_PROJECT_INVALID_PARAM",
                "Parameter override key must be a non-empty identifier without control characters.",
            ));
        }
        if locked.contains(trimmed_key) {
            return Err(shell_err(
                "INSAR_PROJECT_LOCKED_PARAM",
                &format!(
                    "Parameter `{trimmed_key}` is locked by recipe `{}` and cannot be overridden.",
                    recipe.recipe_id.as_str()
                ),
            ));
        }
        if trimmed_key == "unwrap_method" {
            let Some(raw) = value.as_str() else {
                return Err(shell_err(
                    "INSAR_PROJECT_INVALID_PARAM",
                    "Parameter `unwrap_method` must be a string ('mcf' or 'quality_guided').",
                ));
            };
            insar_burst_l2::UnwrapMethod::parse(raw)
                .map_err(|e| shell_err("INSAR_PROJECT_INVALID_PARAM", &e.to_string()))?;
        }
        if let Some(default_val) = defaults.get(trimmed_key) {
            if json_values_equivalent(value, default_val) {
                continue;
            }
        }
        normalized.insert(trimmed_key.to_owned(), value.clone());
    }
    Ok(normalized)
}

fn validate_engine_allowed(
    recipe: &InsarSopRecipe,
    engine: InsarL2EngineKind,
) -> Result<(), ShellError> {
    if recipe
        .allowed_l2_engines
        .iter()
        .any(|opt| opt.engine == engine)
    {
        Ok(())
    } else {
        Err(shell_err(
            "INSAR_PROJECT_ENGINE_NOT_ALLOWED",
            &format!(
                "Selected L2 engine `{engine:?}` is not allowed for recipe `{}`.",
                recipe.recipe_id.as_str()
            ),
        ))
    }
}

fn make_project_id(root_str: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-insar-project-v1:");
    hasher.update(root_str.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("proj_{hex}")
}

fn make_asset_id(bucket: &str, abs_path: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"eostage-asset-v1:");
    hasher.update(bucket.as_bytes());
    hasher.update(b":");
    hasher.update(abs_path.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("ast_{hex}")
}

fn index_path(data_dir: &Path) -> PathBuf {
    data_dir.join(INSAR_PROJECTS_INDEX_FILENAME)
}

fn load_index_unlocked(data_dir: &Path) -> Result<PersistedProjectIndex, ShellError> {
    let path = index_path(data_dir);
    if !path.is_file() {
        return Ok(PersistedProjectIndex {
            schema_version: INSAR_PROJECT_SCHEMA_VERSION,
            entries: Vec::new(),
        });
    }
    let meta = fs::symlink_metadata(&path).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_INDEX_IO",
            &format!("Failed to inspect project index: {e}"),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(shell_err(
            "INSAR_PROJECT_UNSAFE_PATH",
            "Refusing to read symlinked project index.",
        ));
    }
    let text = fs::read_to_string(&path).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_INDEX_IO",
            &format!("Failed to read project index: {e}"),
        )
    })?;
    let parsed: PersistedProjectIndex = serde_json::from_str(&text).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_INDEX_CORRUPT",
            &format!("Invalid project index JSON: {e}"),
        )
    })?;
    Ok(parsed)
}

fn save_index_unlocked(data_dir: &Path, index: &PersistedProjectIndex) -> Result<(), ShellError> {
    fs::create_dir_all(data_dir).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_INDEX_IO",
            &format!("Failed to create app data dir: {e}"),
        )
    })?;
    write_atomic_json(&index_path(data_dir), index)
}

fn upsert_index_entry(index: &mut PersistedProjectIndex, manifest: &InsarProjectManifest) {
    index
        .entries
        .retain(|e| e.project_id != manifest.project_id && e.root_dir != manifest.root_dir);
    index.entries.insert(
        0,
        PersistedIndexEntry {
            project_id: manifest.project_id.clone(),
            name: manifest.name.clone(),
            root_dir: manifest.root_dir.clone(),
            updated_at: manifest.updated_at.clone(),
        },
    );
    if index.entries.len() > MAX_INDEX_ENTRIES {
        index.entries.truncate(MAX_INDEX_ENTRIES);
    }
}

fn validate_non_symlink_manifest_path(root: &Path) -> Result<PathBuf, ShellError> {
    let root_meta = fs::symlink_metadata(root).map_err(|_| {
        shell_err(
            "INSAR_PROJECT_NOT_FOUND",
            "Project root directory does not exist.",
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(shell_err(
            "INSAR_PROJECT_UNSAFE_PATH",
            "Refusing to access symlinked or non-directory project root.",
        ));
    }
    let manifest_path = root.join(INSAR_PROJECT_MANIFEST_FILENAME);
    let m_meta = fs::symlink_metadata(&manifest_path).map_err(|_| {
        shell_err(
            "INSAR_PROJECT_NOT_FOUND",
            "project.eostage.json was not found in project root.",
        )
    })?;
    if m_meta.file_type().is_symlink() || !m_meta.is_file() {
        return Err(shell_err(
            "INSAR_PROJECT_UNSAFE_PATH",
            "Refusing to read symlinked project.eostage.json.",
        ));
    }
    Ok(manifest_path)
}

fn reject_traversal_or_relative(label: &str, raw: &str) -> Result<PathBuf, ShellError> {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_INPUT",
            &format!("{label} must be non-empty and free of control characters."),
        ));
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(shell_err(
            "INSAR_PROJECT_UNSAFE_PATH",
            &format!("{label} must be an absolute path."),
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(shell_err(
            "INSAR_PROJECT_UNSAFE_PATH",
            &format!("{label} must not contain parent traversal segments (`..`)."),
        ));
    }
    Ok(path)
}

fn validate_optional_abs_dir(label: &str, raw: Option<&str>) -> Result<Option<String>, ShellError> {
    let Some(val) = opt_trimmed(raw) else {
        return Ok(None);
    };
    let path = reject_traversal_or_relative(label, &val)?;
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                &format!("{label} must not be a symlink or non-directory."),
            ));
        }
        let canon = fs::canonicalize(&path).map_err(|e| {
            shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                &format!("Failed to canonicalize {label}: {e}"),
            )
        })?;
        return Ok(Some(canon.to_string_lossy().into_owned()));
    }
    Ok(Some(val))
}

fn sanitize_run_segment(run_id: &str) -> Result<String, ShellError> {
    let trimmed = run_id.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains("..")
    {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_INPUT",
            "Run entry run_id must be a safe single path segment.",
        ));
    }
    Ok(trimmed.to_owned())
}

fn load_manifest_from_root(root: &Path) -> Result<InsarProjectManifest, ShellError> {
    let manifest_path = validate_non_symlink_manifest_path(root)?;
    let canon_root = fs::canonicalize(root).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_UNSAFE_PATH",
            &format!("Failed to canonicalize project root: {e}"),
        )
    })?;
    let text = fs::read_to_string(&manifest_path).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_READ_FAILED",
            &format!("Failed to read project manifest: {e}"),
        )
    })?;
    let mut manifest: InsarProjectManifest = serde_json::from_str(&text).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_CORRUPT",
            &format!("Invalid project.eostage.json: {e}"),
        )
    })?;
    if manifest.schema_version != INSAR_PROJECT_SCHEMA_VERSION {
        return Err(shell_err(
            "INSAR_PROJECT_SCHEMA_UNSUPPORTED",
            &format!(
                "Unsupported project schema_version: {}",
                manifest.schema_version
            ),
        ));
    }
    // Unconditionally clamp root_dir to the actual canonicalized directory on disk
    // so an external/forged manifest cannot poison the global index or escape scope.
    let canon_str = canon_root.to_string_lossy().into_owned();
    manifest.root_dir = canon_str;
    Ok(manifest)
}

fn save_manifest_to_root(root: &Path, manifest: &InsarProjectManifest) -> Result<(), ShellError> {
    let root_meta = fs::symlink_metadata(root).map_err(|_| {
        shell_err(
            "INSAR_PROJECT_NOT_FOUND",
            "Project root directory does not exist.",
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(shell_err(
            "INSAR_PROJECT_UNSAFE_PATH",
            "Refusing to write into symlinked or non-directory project root.",
        ));
    }
    let manifest_path = root.join(INSAR_PROJECT_MANIFEST_FILENAME);
    if let Ok(existing) = fs::symlink_metadata(&manifest_path) {
        if existing.file_type().is_symlink() {
            return Err(shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                "Refusing to overwrite symlinked project.eostage.json.",
            ));
        }
    }
    write_atomic_json(&manifest_path, manifest)
}

fn resolve_target_root_unlocked(
    data_dir: &Path,
    project_id: Option<&str>,
    root_dir: Option<&str>,
) -> Result<PathBuf, ShellError> {
    if let Some(raw_root) = root_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = reject_traversal_or_relative("root_dir", raw_root)?;
        let meta = fs::symlink_metadata(&candidate).map_err(|_| {
            shell_err(
                "INSAR_PROJECT_NOT_FOUND",
                "Project root directory does not exist.",
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                "Refusing to access symlinked or non-directory project root.",
            ));
        }
        return fs::canonicalize(&candidate).map_err(|e| {
            shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                &format!("Failed to canonicalize project root: {e}"),
            )
        });
    }
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        let index = load_index_unlocked(data_dir)?;
        let entry = index
            .entries
            .into_iter()
            .find(|e| e.project_id == pid)
            .ok_or_else(|| {
                shell_err(
                    "INSAR_PROJECT_NOT_FOUND",
                    "Project ID was not found in index.",
                )
            })?;
        let candidate = reject_traversal_or_relative("indexed root_dir", &entry.root_dir)?;
        let meta = fs::symlink_metadata(&candidate).map_err(|_| {
            shell_err(
                "INSAR_PROJECT_NOT_FOUND",
                "Indexed project root directory no longer exists.",
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                "Refusing to access symlinked indexed project root.",
            ));
        }
        return fs::canonicalize(&candidate).map_err(|e| {
            shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                &format!("Failed to canonicalize indexed project root: {e}"),
            )
        });
    }
    Err(shell_err(
        "INSAR_PROJECT_INVALID_INPUT",
        "Either project_id or root_dir must be provided.",
    ))
}

fn opt_trimmed(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn validate_optional_path_str(
    label: &str,
    raw: Option<&str>,
) -> Result<Option<String>, ShellError> {
    let Some(raw_str) = raw else {
        return Ok(None);
    };
    if raw_str.chars().any(char::is_control) {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_INPUT",
            &format!("{label} contains invalid control characters."),
        ));
    }
    let Some(val) = opt_trimmed(Some(raw_str)) else {
        return Ok(None);
    };
    Ok(Some(val))
}

fn validate_optional_strict_path_str(
    label: &str,
    raw: Option<&str>,
) -> Result<Option<String>, ShellError> {
    let Some(raw_str) = raw else {
        return Ok(None);
    };
    if raw_str.chars().any(char::is_control) {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_INPUT",
            &format!("{label} contains invalid control characters."),
        ));
    }
    if raw_str.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(validate_nested_subswath_path_str(label, raw_str)?))
}

fn validate_nested_subswath_path_str(label: &str, raw: &str) -> Result<String, ShellError> {
    if raw.chars().any(char::is_control) {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_INPUT",
            &format!("{label} contains invalid control characters."),
        ));
    }
    let val = raw.trim();
    if val.is_empty() {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_PARAM",
            &format!("{label} must not be empty."),
        ));
    }
    if val.starts_with("\\\\") || val.starts_with("//") {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_PARAM",
            &format!("{label} must not use UNC or device path prefixes."),
        ));
    }
    let path = Path::new(val);
    if !path.is_absolute() {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_PARAM",
            &format!("{label} must be an absolute path."),
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_PARAM",
            &format!("{label} must not contain parent traversal segments (`..`)."),
        ));
    }
    let mut accum = PathBuf::new();
    for comp in path.components() {
        accum.push(comp.as_os_str());
        if let Ok(md) = fs::symlink_metadata(&accum) {
            if md.file_type().is_symlink() {
                #[cfg(target_os = "macos")]
                {
                    let expected = match accum.to_str() {
                        Some("/var") => Some("private/var"),
                        Some("/tmp") => Some("private/tmp"),
                        Some("/etc") => Some("private/etc"),
                        _ => None,
                    };
                    if let Some(exp) = expected {
                        let is_sys_root = fs::read_link(&accum)
                            .map(|target| {
                                let t = target.to_string_lossy();
                                t == exp || t == format!("/{exp}")
                            })
                            .unwrap_or(false);
                        if is_sys_root {
                            continue;
                        }
                    }
                }
                return Err(shell_err(
                    "INSAR_PROJECT_INVALID_PARAM",
                    &format!("{label} must not reference or traverse a symlink."),
                ));
            }
        }
    }
    Ok(val.to_owned())
}

fn scan_bucket_dir(
    bucket_key: &str,
    dir_name: &str,
    bucket_dir: &Path,
    empty_reason_default: &str,
    remaining_budget: &mut usize,
    skip_top_level_dirs: Option<&BTreeSet<String>>,
) -> InsarAssetBucket {
    let dir_path_str = bucket_dir.to_string_lossy().into_owned();
    let dir_meta = fs::symlink_metadata(bucket_dir);
    let exists_on_disk = match dir_meta {
        Ok(ref m) => !m.file_type().is_symlink() && m.is_dir(),
        Err(_) => false,
    };
    if !exists_on_disk {
        return InsarAssetBucket {
            bucket_key: bucket_key.to_owned(),
            dir_name: dir_name.to_owned(),
            dir_path: dir_path_str,
            exists_on_disk: false,
            items: Vec::new(),
            empty_reason: Some("bucket_dir_missing".to_owned()),
            truncated: false,
        };
    }

    let mut items = Vec::new();
    let mut truncated = false;
    let mut stack: Vec<(PathBuf, usize)> = vec![(bucket_dir.to_path_buf(), 0)];

    while let Some((current, depth)) = stack.pop() {
        if *remaining_budget == 0 {
            truncated = true;
            break;
        }
        let Ok(read_dir) = fs::read_dir(&current) else {
            continue;
        };
        let mut entries: Vec<_> = read_dir.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if *remaining_budget == 0 {
                truncated = true;
                break;
            }
            let fname_os = entry.file_name();
            let Some(fname) = fname_os.to_str() else {
                continue;
            };
            // Skip dotfiles, macOS AppleDouble sidecars, and hidden metadata like .eostage / .eostage_l2_run_signature.json
            if fname.starts_with('.') || fname.starts_with("._") || fname == ".DS_Store" {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            // Skip managed run snapshot subdirectories already listed via manifest.runs.
            if depth == 0
                && meta.is_dir()
                && skip_top_level_dirs.is_some_and(|set| set.contains(fname))
            {
                continue;
            }
            *remaining_budget = remaining_budget.saturating_sub(1);

            let rel = path
                .strip_prefix(bucket_dir)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|| fname.to_owned());
            let abs_str = path.to_string_lossy().into_owned();
            if meta.is_file() {
                items.push(InsarAssetNode {
                    asset_id: make_asset_id(bucket_key, &abs_str),
                    bucket: bucket_key.to_owned(),
                    label: rel,
                    abs_path: abs_str,
                    size_bytes: Some(meta.len()),
                    exists_on_disk: true,
                    producer_node_id: None,
                    run_id: None,
                    metadata_hint: None,
                });
            } else if meta.is_dir() && depth + 1 < MAX_SCAN_DEPTH {
                stack.push((path, depth + 1));
            }
        }
    }

    items.sort_by(|a, b| a.label.cmp(&b.label));
    let empty_reason = if items.is_empty() {
        Some(empty_reason_default.to_owned())
    } else {
        None
    };

    InsarAssetBucket {
        bucket_key: bucket_key.to_owned(),
        dir_name: dir_name.to_owned(),
        dir_path: dir_path_str,
        exists_on_disk: true,
        items,
        empty_reason,
        truncated,
    }
}

fn scan_project_assets(
    manifest: &InsarProjectManifest,
    linked_stack: Option<&IfgStackSummary>,
) -> ProjectAssetTreeSnapshot {
    let root = Path::new(&manifest.root_dir);
    let mut remaining = MAX_SCAN_ENTRIES;
    let mut buckets = Vec::with_capacity(BUCKET_SPECS.len());
    let mut global_truncated = false;

    let recorded_run_ids: BTreeSet<String> =
        manifest.runs.iter().map(|r| r.run_id.clone()).collect();

    for &(bucket_key, dir_name, empty_reason_default) in BUCKET_SPECS {
        let skip_dirs = if bucket_key == "04_inversion_runs" && !recorded_run_ids.is_empty() {
            Some(&recorded_run_ids)
        } else {
            None
        };
        let mut bucket = scan_bucket_dir(
            bucket_key,
            dir_name,
            &root.join(dir_name),
            empty_reason_default,
            &mut remaining,
            skip_dirs,
        );
        if bucket.truncated {
            global_truncated = true;
        }

        // Non-destructive adopted references in 03_ifg_stacks and 04_inversion_runs.
        if bucket_key == "03_ifg_stacks" {
            if let Some(stack) = linked_stack {
                let ref_path = stack
                    .workspace_dir
                    .as_deref()
                    .or(stack.root_dir.as_deref())
                    .unwrap_or("")
                    .to_owned();
                let exists = !ref_path.is_empty()
                    && fs::symlink_metadata(&ref_path)
                        .map(|m| !m.file_type().is_symlink() && (m.is_dir() || m.is_file()))
                        .unwrap_or(false);
                bucket.items.push(InsarAssetNode {
                    asset_id: format!("linked_stack:{}", stack.stack_id),
                    bucket: bucket_key.to_owned(),
                    label: format!("{} ({} pairs)", stack.name, stack.ready_product_count),
                    abs_path: ref_path,
                    size_bytes: Some(stack.total_bytes),
                    exists_on_disk: exists,
                    producer_node_id: Some("l2_stack_prepare".to_owned()),
                    run_id: None,
                    metadata_hint: Some(format!("manifest:{}", stack.stack_id)),
                });
            }
        } else if bucket_key == "04_inversion_runs" {
            for run in &manifest.runs {
                let ref_path = run
                    .mintpy_dir
                    .as_deref()
                    .or(run.workspace_dir.as_deref())
                    .unwrap_or("")
                    .to_owned();
                let exists = !ref_path.is_empty()
                    && fs::symlink_metadata(&ref_path)
                        .map(|m| !m.file_type().is_symlink() && (m.is_dir() || m.is_file()))
                        .unwrap_or(false);
                bucket.items.push(InsarAssetNode {
                    asset_id: format!("run:{}", run.run_id),
                    bucket: bucket_key.to_owned(),
                    label: format!("{} [{}]", run.run_id, run.final_state),
                    abs_path: ref_path,
                    size_bytes: None,
                    exists_on_disk: exists,
                    producer_node_id: Some("post_process".to_owned()),
                    run_id: Some(run.run_id.clone()),
                    metadata_hint: run.mode_quality_status.clone(),
                });
            }
            if let Some(ws) = manifest.linked_mintpy_workspace_dir.as_deref() {
                if !bucket.items.iter().any(|it| it.abs_path == ws) {
                    let exists = fs::symlink_metadata(ws)
                        .map(|m| !m.file_type().is_symlink() && (m.is_dir() || m.is_file()))
                        .unwrap_or(false);
                    bucket.items.push(InsarAssetNode {
                        asset_id: make_asset_id("linked_mintpy_ws", ws),
                        bucket: bucket_key.to_owned(),
                        label: "linked_mintpy_workspace".to_owned(),
                        abs_path: ws.to_owned(),
                        size_bytes: None,
                        exists_on_disk: exists,
                        producer_node_id: Some("invert_network".to_owned()),
                        run_id: None,
                        metadata_hint: Some("linked_reference".to_owned()),
                    });
                }
            }
        }

        if !bucket.items.is_empty() {
            bucket.empty_reason = None;
        }
        buckets.push(bucket);
    }

    ProjectAssetTreeSnapshot {
        project_root: manifest.root_dir.clone(),
        scanned_at: now_rfc3339(),
        buckets,
        total_entries_scanned: MAX_SCAN_ENTRIES.saturating_sub(remaining),
        truncated: global_truncated,
    }
}

fn resolve_mintpy_and_workspace_dirs(raw_path: &str) -> (PathBuf, PathBuf) {
    let p = PathBuf::from(raw_path);
    if p.join(EOSTAGE_META_DIR).is_dir() {
        let ws = if p.file_name().and_then(|s| s.to_str()) == Some("mintpy") {
            p.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| p.clone())
        } else {
            p.clone()
        };
        return (ws, p);
    }
    let nested = p.join("mintpy");
    if nested.join(EOSTAGE_META_DIR).is_dir() {
        return (p, nested);
    }
    (p.clone(), nested)
}

fn read_stage_marker_lite(mintpy_dir: &Path, step: &str) -> Option<(StageDoneMarkerLite, PathBuf)> {
    let path = mintpy_dir
        .join(EOSTAGE_META_DIR)
        .join(STAGES_SUBDIR)
        .join(format!("{step}.done.json"));
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    let marker: StageDoneMarkerLite = serde_json::from_str(&text).ok()?;
    if marker.schema_version != STAGE_MARKER_SCHEMA_VERSION {
        return None;
    }
    Some((marker, path))
}

fn read_run_status_lite(mintpy_dir: &Path) -> Option<(InsarPipelineRunStatus, PathBuf)> {
    let path = mintpy_dir.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME);
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    let status: InsarPipelineRunStatus = serde_json::from_str(&text).ok()?;
    Some((status, path))
}

fn read_mode_quality_lite(mintpy_dir: &Path) -> Option<(InsarModeQualityVerdict, PathBuf)> {
    let path = mintpy_dir
        .join(EOSTAGE_META_DIR)
        .join(MODE_QUALITY_FILENAME);
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    let verdict: InsarModeQualityVerdict = serde_json::from_str(&text).ok()?;
    Some((verdict, path))
}

fn params_from_effective_map(
    eff: &BTreeMap<String, serde_json::Value>,
) -> InsarPipelineConfigParams {
    let get_str = |k: &str| {
        eff.get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let get_bool = |k: &str| eff.get(k).and_then(|v| v.as_bool());
    let get_f64 = |k: &str| {
        eff.get(k)
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
    };
    let get_u32 = |k: &str| {
        eff.get(k)
            .and_then(|v| v.as_u64())
            .and_then(|v| u32::try_from(v).ok())
    };
    InsarPipelineConfigParams {
        network_coherence_based: get_bool("network_coherence_based"),
        network_min_coherence: get_f64("network_min_coherence"),
        network_keep_min_span_tree: get_bool("network_keep_min_span_tree"),
        network_temp_base_max: get_f64("network_temp_base_max"),
        network_perp_base_max: get_f64("network_perp_base_max"),
        network_conn_num_max: get_u32("network_conn_num_max"),
        reference_lalo: get_str("reference_lalo"),
        reference_min_coherence: get_f64("reference_min_coherence"),
        unwrap_error_method: get_str("unwrap_error_method").map(|raw| {
            let lower = raw.to_ascii_lowercase().replace('-', "_");
            if lower == "bridging_phase_closure" {
                "bridging+phase_closure".to_owned()
            } else {
                lower
            }
        }),
        unwrap_conn_comp_min_area: get_f64("unwrap_conn_comp_min_area"),
        unwrap_error_ramp: get_str("unwrap_error_ramp"),
        unwrap_error_bridge_pts_radius: get_u32("unwrap_error_bridge_pts_radius"),
        tropo_method: get_str("tropo_method"),
        inversion_weight_func: get_str("inversion_weight_func"),
        inversion_mask_dataset: get_str("inversion_mask_dataset"),
        inversion_mask_threshold: get_f64("inversion_mask_threshold"),
        min_temp_coh: get_f64("min_temp_coh"),
        shadow_mask: get_bool("shadow_mask"),
        solid_earth_tides: get_bool("solid_earth_tides"),
        ionospheric_delay_method: get_str("ionospheric_delay_method"),
        deramp: get_str("deramp"),
        topographic_residual: get_bool("topographic_residual"),
        topographic_residual_poly_order: get_u32("topographic_residual_poly_order"),
        topographic_residual_step_func_date: get_str("topographic_residual_step_func_date"),
        residual_rms_cutoff: get_f64("residual_rms_cutoff"),
        time_func_polynomial: get_u32("time_func_polynomial"),
        time_func_periodic: get_str("time_func_periodic"),
        time_func_log: get_str("time_func_log"),
        sensor_band: get_str("sensor_band"),
        study_area_preset_id: get_str("study_area_preset_id"),
        nisar_apply_ionosphere_correction: get_bool("nisar_apply_ionosphere_correction"),
        nisar_frequency: get_str("nisar_frequency").map(|s| {
            let up = s.to_ascii_uppercase();
            if up == "B" || up == "FREQUENCYB" {
                "B".to_owned()
            } else {
                "A".to_owned()
            }
        }),
        nisar_polarization: get_str("nisar_polarization").and_then(|s| {
            let up = s.to_ascii_uppercase();
            if up == "AUTO" {
                None
            } else {
                Some(up)
            }
        }),
        ..Default::default()
    }
}

pub(crate) const L2_RUN_SIGNATURE_FILENAME: &str = ".eostage_l2_run_signature.json";
pub(crate) const L2_SBAS_SIGNATURE_FILENAME: &str = ".eostage_l2_sbas_signature.json";
pub(crate) const L2_SBAS_SIGNATURE_SCHEMA_VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LocalSbasStackSignature {
    pub schema_version: u32,
    pub epochs: Vec<LocalSbasEpochInput>,
    #[serde(default)]
    pub dem_path: Option<String>,
    pub max_temporal_baseline_days: f64,
    pub max_perp_baseline_m: f64,
    pub k_nearest: usize,
    pub unwrap_method: String,
    pub coherence_threshold: f64,
    pub multilook_range: usize,
    pub multilook_azimuth: usize,
    #[serde(default)]
    pub input_file_revisions: BTreeMap<String, String>,
    #[serde(default)]
    pub subswaths: Vec<String>,
    #[serde(default)]
    pub subswath_file_revisions: BTreeMap<String, String>,
    #[serde(default)]
    pub effective_geocode_resolution_deg: Option<f64>,
    #[serde(default = "default_true_sig")]
    pub esd_enabled: bool,
    #[serde(default)]
    pub merge_config_json: String,
}

pub(crate) fn canonical_sbas_merge_config(
    blend_mode: Option<&str>,
    half_width_px: Option<usize>,
) -> Result<insar_burst_l2::SubswathMergeConfig, ShellError> {
    let mode = match blend_mode
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("cosine_feather") => insar_burst_l2::SeamBlendMode::CosineFeather {
            half_width_px: half_width_px.unwrap_or(6),
        },
        Some("midline_hard_cut") => insar_burst_l2::SeamBlendMode::MidlineHardCut,
        Some(other) => {
            return Err(shell_err(
                "INSAR_L2_INVALID_INPUT",
                &format!(
                    "Unsupported seam_blend_mode `{other}`; expected `cosine_feather` or `midline_hard_cut`."
                ),
            ));
        }
    };
    let cfg = insar_burst_l2::SubswathMergeConfig {
        blend_mode: mode,
        ..insar_burst_l2::SubswathMergeConfig::default()
    };
    cfg.validate()
        .map_err(|e| shell_err("INSAR_L2_INVALID_INPUT", &e.to_string()))?;
    Ok(cfg)
}

const NISAR_GSLC_SBAS_SIGNATURE_FILENAME: &str = ".eostage_sbas_signature.json";

struct LoadedSbasStackQc {
    qc_path: PathBuf,
    report: insar_burst_l2::SbasStackReport,
    signature: Option<LocalSbasStackSignature>,
    is_nisar_gslc: bool,
    nisar_sbas_signature_valid: bool,
}

fn load_sbas_run_signature(stack_dir: &Path, canon_root: &Path) -> Option<LocalSbasStackSignature> {
    let sig_path = stack_dir.join(L2_SBAS_SIGNATURE_FILENAME);
    let meta = fs::symlink_metadata(&sig_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() == 0 {
        return None;
    }
    let canon_sig = fs::canonicalize(&sig_path).ok()?;
    if !canon_sig.starts_with(canon_root) {
        return None;
    }
    let text = fs::read_to_string(&canon_sig).ok()?;
    serde_json::from_str::<LocalSbasStackSignature>(&text).ok()
}

fn has_valid_nisar_sbas_signature(stack_dir: &Path, canon_root: &Path) -> bool {
    let sig_path = stack_dir.join(NISAR_GSLC_SBAS_SIGNATURE_FILENAME);
    let Ok(meta) = fs::symlink_metadata(&sig_path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() == 0 {
        return false;
    }
    let Ok(canon_sig) = fs::canonicalize(&sig_path) else {
        return false;
    };
    if !canon_sig.starts_with(canon_root) {
        return false;
    }
    let Ok(text) = fs::read_to_string(&canon_sig) else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            v.get("signature")
                .and_then(|s| s.as_str())
                .map(str::to_owned)
        })
        .is_some_and(|s| !s.trim().is_empty())
}

fn nisar_gslc_sbas_to_stack_qc(
    r: insar_burst_l2::nisar_gslc::NisarGslcSbasReport,
) -> insar_burst_l2::SbasStackReport {
    let target_grid = insar_burst_l2::TargetGrid {
        west_deg: 0.0,
        north_deg: 0.0,
        width: 0,
        height: 0,
        resolution_deg: 0.0,
    };
    let pairs = r
        .pairs
        .into_iter()
        .map(|p| {
            let parts: Vec<&str> = p.pair_stem.split('_').collect();
            let reference_date = parts.get(1).copied().unwrap_or_default().to_owned();
            let secondary_date = parts.get(2).copied().unwrap_or_default().to_owned();
            insar_burst_l2::SbasPairResultSummary {
                pair_slug: p.pair_stem.clone(),
                hyp3_stem: p.pair_stem,
                reference_date,
                secondary_date,
                temporal_baseline_days: p.temporal_baseline_days,
                perp_baseline_m: 0.0,
                skipped_resumed: p.resumed,
                mean_coherence: p.mean_coherence,
                valid_pixel_ratio: 1.0,
                unwrapped_valid_ratio: p.unwrapped_valid_ratio,
                unwrapper: "mcf".to_owned(),
                elapsed_ms: 0,
                subswath_merge_qc: None,
                esd_qc: None,
                warnings: Vec::new(),
            }
        })
        .collect();
    insar_burst_l2::SbasStackReport {
        schema_version: r.schema_version,
        epoch_count: r.epoch_count,
        pair_count: r.pair_count,
        completed_pairs: r.completed_pairs,
        resumed_pairs: r.resumed_pairs,
        target_grid,
        dem_source: "NISAR_GSLC_UTM".to_owned(),
        subswaths: Vec::new(),
        max_seam_residual_rad: None,
        low_overlap_warning_pairs: 0,
        max_post_merge_rewrap_rmse_rad: None,
        esd_eligible: false,
        esd_enabled: false,
        esd_metadata_present: false,
        esd_applied_pairs: 0,
        esd_median_offset_px: None,
        esd_median_coherence: None,
        pairs,
        network: insar_burst_l2::SbasNetworkPlan {
            epochs: Vec::new(),
            pairs: Vec::new(),
            reference_epoch_index: 0,
            connected_components: 1,
            target_grid,
            dem_source: "NISAR_GSLC_UTM".to_owned(),
            subswaths: Vec::new(),
            effective_geocode_resolution_deg: 0.0,
            warnings: Vec::new(),
        },
        total_elapsed_ms: r.total_elapsed_ms,
        cancelled: false,
        warnings: r.warnings,
    }
}

fn find_latest_sbas_stack_qc(canon_root: &Path) -> Option<LoadedSbasStackQc> {
    let stacks_dir = canon_root.join("03_Ifg_Stacks");
    let stacks_meta = fs::symlink_metadata(&stacks_dir).ok()?;
    if stacks_meta.file_type().is_symlink() || !stacks_meta.is_dir() {
        return None;
    }
    let read_dir = fs::read_dir(&stacks_dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, PathBuf, PathBuf, bool)> = Vec::new();
    for entry in read_dir.flatten().take(MAX_BURST_QC_SCAN_DIRS) {
        let dir_path = entry.path();
        let Ok(d_meta) = fs::symlink_metadata(&dir_path) else {
            continue;
        };
        if d_meta.file_type().is_symlink() || !d_meta.is_dir() {
            continue;
        }
        for (fname, is_nisar) in [
            (insar_burst_l2::SBAS_STACK_QC_FILENAME, false),
            (
                insar_burst_l2::nisar_gslc::NISAR_GSLC_SBAS_QC_FILENAME,
                true,
            ),
        ] {
            let qc_path = dir_path.join(fname);
            let Ok(q_meta) = fs::symlink_metadata(&qc_path) else {
                continue;
            };
            if q_meta.file_type().is_symlink() || !q_meta.is_file() {
                continue;
            }
            if q_meta.len() == 0 || q_meta.len() > MAX_BURST_QC_JSON_BYTES {
                continue;
            }
            let Ok(canon_qc) = fs::canonicalize(&qc_path) else {
                continue;
            };
            if !canon_qc.starts_with(canon_root) {
                continue;
            }
            let mtime = q_meta
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            candidates.push((mtime, dir_path.clone(), canon_qc, is_nisar));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.2.cmp(&a.2)));
    for (_, stack_dir, qc_path, is_nisar) in candidates {
        let Ok(text) = fs::read_to_string(&qc_path) else {
            continue;
        };
        let report = if is_nisar {
            let Ok(nr) =
                serde_json::from_str::<insar_burst_l2::nisar_gslc::NisarGslcSbasReport>(&text)
            else {
                continue;
            };
            nisar_gslc_sbas_to_stack_qc(nr)
        } else {
            let Ok(sr) = serde_json::from_str::<insar_burst_l2::SbasStackReport>(&text) else {
                continue;
            };
            sr
        };
        let signature = if is_nisar {
            None
        } else {
            load_sbas_run_signature(&stack_dir, canon_root)
        };
        let nisar_sbas_signature_valid =
            is_nisar && has_valid_nisar_sbas_signature(&stack_dir, canon_root);
        return Some(LoadedSbasStackQc {
            qc_path,
            report,
            signature,
            is_nisar_gslc: is_nisar,
            nisar_sbas_signature_valid,
        });
    }
    None
}

fn file_revision_token(path: &Path) -> Option<String> {
    let md = fs::metadata(path).ok()?;
    let (secs, nanos) = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    Some(format!("{}:{secs}:{nanos}", md.len()))
}

/// Computes `(pool_stale, baseline_stale, stack_stale)` cascading downstream along SOP-02.
fn compute_sop02_stale_flags(
    manifest: &InsarProjectManifest,
    effective_params: &BTreeMap<String, serde_json::Value>,
    sqc: &LoadedSbasStackQc,
) -> (bool, bool, bool) {
    // NISAR GSLC SBAS stacks are fingerprinted by `.eostage_sbas_signature.json`,
    // not Sentinel-1 Burst L2's `.eostage_l2_sbas_signature.json` or `[10, 2]` multilook.
    if sqc.is_nisar_gslc {
        return if sqc.nisar_sbas_signature_valid {
            (false, false, false)
        } else {
            (true, true, true)
        };
    }
    // Missing signature on an existing SBAS stack directory must be treated as untrusted/stale.
    let Some(ref sig) = sqc.signature else {
        return (true, true, true);
    };
    let inputs = manifest.local_sbas_inputs.as_ref();
    let is_multi_sw = !sig.subswaths.is_empty()
        || inputs.is_some_and(|i| i.epochs.iter().any(|e| !e.subswaths.is_empty()));
    let has_inputs = !sig.epochs.is_empty() || sig.dem_path.is_some();
    let sig_ver_ok = if is_multi_sw {
        sig.schema_version >= L2_SBAS_SIGNATURE_SCHEMA_VERSION
    } else {
        sig.schema_version >= 2
    };
    let missing_expected_rev = has_inputs
        && (!sig_ver_ok
            || (sig.input_file_revisions.is_empty() && sig.subswath_file_revisions.is_empty())
            || sig
                .dem_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some_and(|p| {
                    !sig.input_file_revisions.contains_key(p)
                        && !sig.subswath_file_revisions.contains_key(p)
                })
            || sig.epochs.iter().any(|e| {
                if !e.subswaths.is_empty() {
                    e.subswaths.iter().any(|sw| {
                        sw.bursts.iter().any(|b| {
                            !sig.subswath_file_revisions.contains_key(b.tiff_path.trim())
                                || !sig.subswath_file_revisions.contains_key(b.xml_path.trim())
                                || b.eof_path
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .is_some_and(|p| !sig.subswath_file_revisions.contains_key(p))
                        })
                    })
                } else {
                    !sig.input_file_revisions.contains_key(e.tiff_path.trim())
                        || !sig.input_file_revisions.contains_key(e.xml_path.trim())
                        || e.eof_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .is_some_and(|p| !sig.input_file_revisions.contains_key(p))
                }
            }));
    let rev_changed = missing_expected_rev
        || sig.input_file_revisions.iter().any(|(path, expected)| {
            file_revision_token(Path::new(path)).as_deref() != Some(expected.as_str())
        })
        || sig.subswath_file_revisions.iter().any(|(path, expected)| {
            file_revision_token(Path::new(path)).as_deref() != Some(expected.as_str())
        });
    let pool_stale = rev_changed
        || if let Some(inp) = inputs {
            if inp.epochs.is_empty() {
                false
            } else {
                let cur_dem = normalize_opt_str(inp.dem_path.as_deref());
                let sig_dem = normalize_opt_str(sig.dem_path.as_deref());
                cur_dem != sig_dem
                    || inp.epochs.len() != sig.epochs.len()
                    || inp.epochs.iter().zip(sig.epochs.iter()).any(|(a, b)| {
                        if !a.subswaths.is_empty() || !b.subswaths.is_empty() {
                            if a.subswaths.len() != b.subswaths.len()
                                || normalize_opt_str(a.eof_path.as_deref())
                                    != normalize_opt_str(b.eof_path.as_deref())
                            {
                                return true;
                            }
                            let mut asw: Vec<&LocalSbasEpochSubswath> =
                                a.subswaths.iter().collect();
                            let mut bsw: Vec<&LocalSbasEpochSubswath> =
                                b.subswaths.iter().collect();
                            asw.sort_by(|x, y| {
                                x.subswath
                                    .trim()
                                    .to_ascii_uppercase()
                                    .cmp(&y.subswath.trim().to_ascii_uppercase())
                            });
                            bsw.sort_by(|x, y| {
                                x.subswath
                                    .trim()
                                    .to_ascii_uppercase()
                                    .cmp(&y.subswath.trim().to_ascii_uppercase())
                            });
                            asw.iter().zip(bsw.iter()).any(|(ga, gb)| {
                                !ga.subswath.trim().eq_ignore_ascii_case(gb.subswath.trim())
                                    || ga.bursts.len() != gb.bursts.len()
                                    || ga.bursts.iter().zip(gb.bursts.iter()).any(|(ba, bb)| {
                                        ba.tiff_path.trim() != bb.tiff_path.trim()
                                            || ba.xml_path.trim() != bb.xml_path.trim()
                                            || normalize_opt_str(ba.eof_path.as_deref())
                                                != normalize_opt_str(bb.eof_path.as_deref())
                                    })
                            })
                        } else {
                            a.tiff_path.trim() != b.tiff_path.trim()
                                || a.xml_path.trim() != b.xml_path.trim()
                                || normalize_opt_str(a.eof_path.as_deref())
                                    != normalize_opt_str(b.eof_path.as_deref())
                        }
                    })
            }
        } else {
            false
        };
    let cur_max_dt = effective_params
        .get("max_temporal_baseline_days")
        .and_then(|v| v.as_f64())
        .unwrap_or(60.0);
    let cur_max_bp = effective_params
        .get("max_perp_baseline_m")
        .and_then(|v| v.as_f64())
        .unwrap_or(200.0);
    let cur_k = effective_params
        .get("k_nearest")
        .and_then(|v| v.as_u64())
        .unwrap_or(3) as usize;
    let baseline_stale = pool_stale
        || (cur_max_dt - sig.max_temporal_baseline_days).abs() > 1e-6
        || (cur_max_bp - sig.max_perp_baseline_m).abs() > 1e-6
        || cur_k != sig.k_nearest;

    let cur_unw = effective_params
        .get("unwrap_method")
        .and_then(|v| v.as_str())
        .unwrap_or("mcf");
    let cur_coh = effective_params
        .get("coherence_threshold")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.25);
    let cur_ml_rg = effective_params
        .get("multilook_range")
        .and_then(|v| v.as_u64())
        .unwrap_or(10) as usize;
    let cur_ml_az = effective_params
        .get("multilook_azimuth")
        .and_then(|v| v.as_u64())
        .unwrap_or(2) as usize;
    let cur_geo_res = if manifest
        .param_overrides
        .contains_key("geocode_resolution_deg")
    {
        manifest
            .param_overrides
            .get("geocode_resolution_deg")
            .and_then(|v| v.as_f64())
            .unwrap_or(insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG)
    } else if is_multi_sw {
        insar_burst_l2::DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG
    } else {
        insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG
    };
    let geo_res_stale = {
        let sig_res = sig
            .effective_geocode_resolution_deg
            .unwrap_or(insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG);
        (cur_geo_res - sig_res).abs() > 1e-9
    };
    let multi_cfg_stale = if is_multi_sw {
        let cur_esd = inputs.and_then(|i| i.esd_enabled).unwrap_or(true);
        let cur_merge_json = canonical_sbas_merge_config(
            inputs.and_then(|i| i.seam_blend_mode.as_deref()),
            inputs.and_then(|i| i.seam_feather_half_width_px),
        )
        .ok()
        .and_then(|c| serde_json::to_string(&c).ok())
        .unwrap_or_default();
        let esd_stale = cur_esd != sig.esd_enabled;
        let merge_stale =
            !sig.merge_config_json.is_empty() && cur_merge_json != sig.merge_config_json;
        esd_stale || merge_stale
    } else {
        false
    };
    let stack_stale = baseline_stale
        || cur_unw != sig.unwrap_method
        || (cur_coh - sig.coherence_threshold).abs() > 1e-6
        || cur_ml_rg != sig.multilook_range
        || cur_ml_az != sig.multilook_azimuth
        || geo_res_stale
        || multi_cfg_stale;
    (pool_stale, baseline_stale, stack_stale)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct LocalBurstRunSignature {
    pub master_tiff: String,
    pub master_xml: String,
    pub secondary_tiff: String,
    pub secondary_xml: String,
    #[serde(default)]
    pub dem_path: Option<String>,
    #[serde(default)]
    pub master_eof: Option<String>,
    #[serde(default)]
    pub secondary_eof: Option<String>,
    pub multilook_range: usize,
    pub multilook_azimuth: usize,
    pub write_rslc: bool,
    #[serde(default = "default_true_sig")]
    pub goldstein_enabled: bool,
    #[serde(default = "default_goldstein_mode")]
    pub goldstein_alpha_mode: String,
    #[serde(default = "default_goldstein_alpha")]
    pub goldstein_alpha: f64,
    #[serde(default)]
    pub unwrap_method: Option<String>,
    #[serde(default = "default_unwrap_coh")]
    pub unwrap_coherence_threshold: f64,
    #[serde(default = "default_unwrap_min_px")]
    pub unwrap_min_component_pixels: usize,
    #[serde(default = "default_true_sig")]
    pub geocode_enabled: bool,
    #[serde(default = "default_geocode_res")]
    pub geocode_resolution_deg: f64,
    #[serde(default)]
    pub extra_burst_pairs: Vec<BurstPairInputPaths>,
    #[serde(default)]
    pub subswath_groups: Vec<SubswathBurstGroup>,
    #[serde(default = "default_true_sig")]
    pub esd_enabled: bool,
}

fn default_true_sig() -> bool {
    true
}
fn default_goldstein_mode() -> String {
    "adaptive".to_owned()
}
fn default_goldstein_alpha() -> f64 {
    0.5
}
fn default_unwrap_coh() -> f64 {
    0.25
}
fn default_unwrap_min_px() -> usize {
    64
}
fn default_geocode_res() -> f64 {
    insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG
}

struct LoadedBurstIfgQc {
    qc_path: PathBuf,
    report: insar_burst_l2::BurstIfgQcReport,
    signature: Option<LocalBurstRunSignature>,
    is_nisar_gslc: bool,
    wrapped_phase_preview_data_url: Option<String>,
    coherence_preview_data_url: Option<String>,
    filtered_phase_preview_data_url: Option<String>,
    unwrapped_phase_preview_data_url: Option<String>,
    los_displacement_preview_data_url: Option<String>,
    map_overlay_los_3857_data_url: Option<String>,
    map_overlay_phase_3857_data_url: Option<String>,
    map_overlay_coh_3857_data_url: Option<String>,
}

const MAX_BURST_QC_JSON_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BURST_SIG_JSON_BYTES: u64 = 64 * 1024;
const MAX_BURST_QC_SCAN_DIRS: usize = 256;

fn load_burst_run_signature(pair_dir: &Path, canon_root: &Path) -> Option<LocalBurstRunSignature> {
    let sig_path = pair_dir.join(L2_RUN_SIGNATURE_FILENAME);
    let meta = fs::symlink_metadata(&sig_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    if meta.len() == 0 || meta.len() > MAX_BURST_SIG_JSON_BYTES {
        return None;
    }
    let canon_sig = fs::canonicalize(&sig_path).ok()?;
    if !canon_sig.starts_with(canon_root) {
        return None;
    }
    let text = fs::read_to_string(&canon_sig).ok()?;
    serde_json::from_str::<LocalBurstRunSignature>(&text).ok()
}

fn normalize_opt_str(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Computes honest 5-step `(rslc, dem_orbit, coreg, unwrap, geocode)` stale flags
/// cascading downstream along the SOP-01 DAG.
fn compute_sop01_stale_flags(
    manifest: &InsarProjectManifest,
    effective_params: &BTreeMap<String, serde_json::Value>,
    bqc: &LoadedBurstIfgQc,
) -> (bool, bool, bool, bool, bool) {
    // NISAR GSLC pairs are already geocoded on UTM and do not use Sentinel-1 Burst L2's
    // `[10, 2]` multilook defaults or `.eostage_l2_run_signature.json`.
    if bqc.is_nisar_gslc {
        return (false, false, false, false, false);
    }
    let cur_ml_rg = effective_params
        .get("multilook_range")
        .and_then(|v| v.as_u64())
        .unwrap_or(10) as usize;
    let cur_ml_az = effective_params
        .get("multilook_azimuth")
        .and_then(|v| v.as_u64())
        .unwrap_or(2) as usize;
    let cur_write_rslc = effective_params
        .get("write_rslc")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let cur_gold_en = effective_params
        .get("goldstein_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let cur_gold_mode = effective_params
        .get("goldstein_alpha_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("adaptive");
    let cur_gold_alpha = effective_params
        .get("goldstein_alpha")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.5);
    let cur_unw_method = effective_params
        .get("unwrap_method")
        .and_then(|v| v.as_str())
        .unwrap_or("mcf");
    let cur_unw_coh = effective_params
        .get("unwrap_coherence_threshold")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.25);
    let cur_unw_min = effective_params
        .get("unwrap_min_component_pixels")
        .and_then(|v| v.as_u64())
        .unwrap_or(64) as usize;
    let cur_geo_en = effective_params
        .get("geocode_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let cur_geo_res = effective_params
        .get("geocode_resolution_deg")
        .and_then(|v| v.as_f64())
        .unwrap_or(insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG);

    let inputs = manifest.local_burst_inputs.as_ref();
    let cur_mt = normalize_opt_str(inputs.and_then(|i| i.master_tiff.as_deref()));
    let cur_mx = normalize_opt_str(inputs.and_then(|i| i.master_xml.as_deref()));
    let cur_st = normalize_opt_str(inputs.and_then(|i| i.secondary_tiff.as_deref()));
    let cur_sx = normalize_opt_str(inputs.and_then(|i| i.secondary_xml.as_deref()));
    let cur_dem = normalize_opt_str(inputs.and_then(|i| i.dem_path.as_deref()));
    let cur_meof = normalize_opt_str(inputs.and_then(|i| i.master_eof.as_deref()));
    let cur_seof = normalize_opt_str(inputs.and_then(|i| i.secondary_eof.as_deref()));
    let cur_extra = inputs
        .map(|i| i.extra_burst_pairs.as_slice())
        .unwrap_or(&[]);
    let cur_sw_groups = inputs.map(|i| i.subswath_groups.as_slice()).unwrap_or(&[]);
    let is_multi_sw = match inputs {
        Some(_) => cur_sw_groups.len() >= 2,
        None => bqc
            .signature
            .as_ref()
            .is_some_and(|sig| sig.subswath_groups.len() >= 2),
    };
    let has_explicit_geo_res = manifest
        .param_overrides
        .contains_key("geocode_resolution_deg");
    let cur_geo_en = if is_multi_sw { true } else { cur_geo_en };
    let cur_geo_res = if is_multi_sw && !has_explicit_geo_res {
        insar_burst_l2::DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG
    } else {
        cur_geo_res
    };
    let cur_esd_en = match inputs {
        Some(i) => i.esd_enabled,
        None => bqc
            .signature
            .as_ref()
            .map(|s| s.esd_enabled)
            .unwrap_or(true),
    };
    let has_multi_burst = match inputs {
        Some(_) => !cur_extra.is_empty() || cur_sw_groups.iter().any(|g| g.pairs.len() > 1),
        None => bqc.signature.as_ref().is_some_and(|sig| {
            !sig.extra_burst_pairs.is_empty()
                || sig.subswath_groups.iter().any(|g| g.pairs.len() > 1)
        }),
    };

    if let Some(ref sig) = bqc.signature {
        let extra_matches = cur_extra.len() == sig.extra_burst_pairs.len()
            && cur_extra
                .iter()
                .zip(sig.extra_burst_pairs.iter())
                .all(|(a, b)| {
                    a.master_tiff.trim() == b.master_tiff.trim()
                        && a.master_xml.trim() == b.master_xml.trim()
                        && a.secondary_tiff.trim() == b.secondary_tiff.trim()
                        && a.secondary_xml.trim() == b.secondary_xml.trim()
                });
        let mut cur_sw_sorted: Vec<&SubswathBurstGroup> = cur_sw_groups.iter().collect();
        cur_sw_sorted.sort_by(|a, b| {
            a.subswath
                .trim()
                .to_ascii_uppercase()
                .cmp(&b.subswath.trim().to_ascii_uppercase())
        });
        let mut sig_sw_sorted: Vec<&SubswathBurstGroup> = sig.subswath_groups.iter().collect();
        sig_sw_sorted.sort_by(|a, b| {
            a.subswath
                .trim()
                .to_ascii_uppercase()
                .cmp(&b.subswath.trim().to_ascii_uppercase())
        });
        let sw_groups_match = cur_sw_sorted.len() == sig_sw_sorted.len()
            && cur_sw_sorted
                .iter()
                .zip(sig_sw_sorted.iter())
                .all(|(ga, gb)| {
                    ga.subswath.trim().eq_ignore_ascii_case(gb.subswath.trim())
                        && ga.pairs.len() == gb.pairs.len()
                        && ga.pairs.iter().zip(gb.pairs.iter()).all(|(a, b)| {
                            a.master_tiff.trim() == b.master_tiff.trim()
                                && a.master_xml.trim() == b.master_xml.trim()
                                && a.secondary_tiff.trim() == b.secondary_tiff.trim()
                                && a.secondary_xml.trim() == b.secondary_xml.trim()
                        })
                });
        let rslc_stale = inputs.is_some()
            && ((cur_mt.is_some() && cur_mt.as_deref() != Some(sig.master_tiff.trim()))
                || (cur_mx.is_some() && cur_mx.as_deref() != Some(sig.master_xml.trim()))
                || (cur_st.is_some() && cur_st.as_deref() != Some(sig.secondary_tiff.trim()))
                || (cur_sx.is_some() && cur_sx.as_deref() != Some(sig.secondary_xml.trim()))
                || !extra_matches
                || !sw_groups_match);
        let dem_orbit_stale = rslc_stale
            || (inputs.is_some()
                && (cur_dem != normalize_opt_str(sig.dem_path.as_deref())
                    || cur_meof != normalize_opt_str(sig.master_eof.as_deref())
                    || cur_seof != normalize_opt_str(sig.secondary_eof.as_deref())));
        let eff_write_rslc = if is_multi_sw || has_multi_burst {
            false
        } else {
            cur_write_rslc
        };
        let coreg_stale = rslc_stale
            || dem_orbit_stale
            || cur_ml_rg != sig.multilook_range
            || cur_ml_az != sig.multilook_azimuth
            || eff_write_rslc != sig.write_rslc
            || (has_multi_burst && cur_esd_en != sig.esd_enabled)
            || cur_gold_en != sig.goldstein_enabled
            || cur_gold_mode != sig.goldstein_alpha_mode
            || (cur_gold_mode == "fixed" && (cur_gold_alpha - sig.goldstein_alpha).abs() > 1e-6);
        let unwrap_method_stale = match sig.unwrap_method.as_deref() {
            Some(sig_method) => cur_unw_method != sig_method,
            // Legacy pre-Slice-3A signatures without `unwrap_method`: keep untouched
            // projects fresh unless the user explicitly overrides away from QGFF.
            None => manifest
                .param_overrides
                .get("unwrap_method")
                .and_then(|v| v.as_str())
                .map(|ov| ov != "quality_guided")
                .unwrap_or(false),
        };
        let unwrap_stale = coreg_stale
            || unwrap_method_stale
            || (cur_unw_coh - sig.unwrap_coherence_threshold).abs() > 1e-6
            || cur_unw_min != sig.unwrap_min_component_pixels;
        let geocode_stale = unwrap_stale
            || cur_geo_en != sig.geocode_enabled
            || (cur_geo_en && (cur_geo_res - sig.geocode_resolution_deg).abs() > 1e-5);
        (
            rslc_stale,
            dem_orbit_stale,
            coreg_stale,
            unwrap_stale,
            geocode_stale,
        )
    } else {
        // Legacy run directories without `.eostage_l2_run_signature.json`.
        let dem_orbit_stale = inputs.is_some()
            && (cur_dem.is_some() != (bqc.report.dem_source == "external_geotiff")
                || cur_meof.is_some() != (bqc.report.master_orbit_source != "xml_annotation")
                || cur_seof.is_some() != (bqc.report.secondary_orbit_source != "xml_annotation"));
        let coreg_stale = dem_orbit_stale
            || [cur_ml_rg, cur_ml_az] != bqc.report.multilook
            || cur_gold_en != bqc.report.goldstein_enabled;
        let unwrap_stale = coreg_stale || bqc.report.unwrap_qc.is_none();
        let geocode_stale = unwrap_stale || (cur_geo_en && bqc.report.geocode_qc.is_none());
        (
            false,
            dem_orbit_stale,
            coreg_stale,
            unwrap_stale,
            geocode_stale,
        )
    }
}

fn nisar_gslc_qc_to_burst_qc(
    r: insar_burst_l2::nisar_gslc::NisarGslcQcReport,
) -> insar_burst_l2::BurstIfgQcReport {
    let geocode_qc = Some(insar_burst_l2::GeocodeQcReport {
        crs_epsg: r.epsg,
        width: r.output_shape[1],
        height: r.output_shape[0],
        resolution_deg: 0.0,
        wgs84_bbox: r.wgs84_bbox,
        valid_pixel_ratio: r.valid_pixel_ratio,
        dem_fallback_ratio: 0.0,
    });
    insar_burst_l2::BurstIfgQcReport {
        schema_version: r.schema_version,
        master_burst_id: format!("NISAR_GSLC_{}_{}", r.master_date, r.frequency),
        secondary_burst_id: format!("NISAR_GSLC_{}_{}", r.secondary_date, r.frequency),
        platform: "NISAR".to_owned(),
        subswath: format!("FREQ_{}", r.frequency),
        polarization: r.polarization,
        pass_direction: r.pass_direction,
        master_date: r.master_date,
        secondary_date: r.secondary_date,
        radar_wavelength_m: r.wavelength_m,
        multilook: r.multilook.unwrap_or([1, 1]),
        coherence_window: [5, 5],
        output_shape: r.output_shape,
        footprint_wgs84_bbox: r.wgs84_bbox,
        temporal_baseline_days: r.temporal_baseline_days,
        perp_baseline_m: 0.0,
        parallel_baseline_m: 0.0,
        master_orbit_source: "NISAR_GSLC_UTM".to_owned(),
        secondary_orbit_source: "NISAR_GSLC_UTM".to_owned(),
        dem_source: "NISAR_GSLC_UTM".to_owned(),
        dem_coverage_ratio: r.overlap_ratio,
        mean_range_offset_px: 0.0,
        mean_azimuth_offset_px: 0.0,
        coreg_lut_max_residual_px: 0.0,
        warnings: r.warnings,
        valid_pixel_ratio: r.valid_pixel_ratio,
        mean_coherence: r.mean_coherence,
        median_coherence: r.mean_coherence,
        p90_coherence: r.mean_coherence,
        goldstein_enabled: r.goldstein_mean_alpha > 0.0,
        goldstein_mean_alpha: r.goldstein_mean_alpha,
        unwrap_qc: Some(r.unwrap_qc),
        geocode_qc,
        esd_qc: None,
        subswath_merge_qc: None,
        elapsed_ms_by_stage: BTreeMap::new(),
        total_elapsed_ms: r.total_elapsed_ms,
        artifacts: r.artifacts,
    }
}

fn find_latest_burst_ifg_qc(canon_root: &Path) -> Option<LoadedBurstIfgQc> {
    let stacks_dir = canon_root.join("03_Ifg_Stacks");
    let stacks_meta = fs::symlink_metadata(&stacks_dir).ok()?;
    if stacks_meta.file_type().is_symlink() || !stacks_meta.is_dir() {
        return None;
    }
    let read_dir = fs::read_dir(&stacks_dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, PathBuf, PathBuf, bool)> = Vec::new();
    for entry in read_dir.flatten().take(MAX_BURST_QC_SCAN_DIRS) {
        let dir_path = entry.path();
        let Ok(d_meta) = fs::symlink_metadata(&dir_path) else {
            continue;
        };
        if d_meta.file_type().is_symlink() || !d_meta.is_dir() {
            continue;
        }
        for (fname, is_nisar) in [
            ("burst_ifg_qc.json", false),
            (insar_burst_l2::nisar_gslc::NISAR_GSLC_QC_FILENAME, true),
        ] {
            let qc_path = dir_path.join(fname);
            let Ok(q_meta) = fs::symlink_metadata(&qc_path) else {
                continue;
            };
            if q_meta.file_type().is_symlink() || !q_meta.is_file() {
                continue;
            }
            if q_meta.len() == 0 || q_meta.len() > MAX_BURST_QC_JSON_BYTES {
                continue;
            }
            let Ok(canon_qc) = fs::canonicalize(&qc_path) else {
                continue;
            };
            if !canon_qc.starts_with(canon_root) {
                continue;
            }
            let mtime = q_meta
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            candidates.push((mtime, dir_path.clone(), canon_qc, is_nisar));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.2.cmp(&a.2)));
    for (_, pair_dir, qc_path, is_nisar) in candidates {
        let Ok(text) = fs::read_to_string(&qc_path) else {
            continue;
        };
        let report = if is_nisar {
            let Ok(nr) =
                serde_json::from_str::<insar_burst_l2::nisar_gslc::NisarGslcQcReport>(&text)
            else {
                continue;
            };
            nisar_gslc_qc_to_burst_qc(nr)
        } else {
            let Ok(br) = serde_json::from_str::<insar_burst_l2::BurstIfgQcReport>(&text) else {
                continue;
            };
            br
        };
        let signature = load_burst_run_signature(&pair_dir, canon_root);
        let wp_url = encode_safe_png_data_url(
            &pair_dir.join("wrapped_phase_preview.png"),
            Some(canon_root),
        );
        let coh_url =
            encode_safe_png_data_url(&pair_dir.join("coherence_preview.png"), Some(canon_root));
        let filt_url = encode_safe_png_data_url(
            &pair_dir.join("filtered_phase_preview.png"),
            Some(canon_root),
        );
        let unw_url = encode_safe_png_data_url(
            &pair_dir.join("unwrapped_phase_preview.png"),
            Some(canon_root),
        );
        let los_url = encode_safe_png_data_url(
            &pair_dir.join("los_displacement_preview.png"),
            Some(canon_root),
        );
        let map_los_url = encode_safe_png_data_url(
            &pair_dir.join("los_displacement_map_3857.png"),
            Some(canon_root),
        );
        let map_phase_url = encode_safe_png_data_url(
            &pair_dir.join("wrapped_phase_map_3857.png"),
            Some(canon_root),
        );
        let map_coh_url =
            encode_safe_png_data_url(&pair_dir.join("coherence_map_3857.png"), Some(canon_root));
        return Some(LoadedBurstIfgQc {
            qc_path,
            report,
            signature,
            is_nisar_gslc: is_nisar,
            wrapped_phase_preview_data_url: wp_url,
            coherence_preview_data_url: coh_url,
            filtered_phase_preview_data_url: filt_url,
            unwrapped_phase_preview_data_url: unw_url,
            los_displacement_preview_data_url: los_url,
            map_overlay_los_3857_data_url: map_los_url,
            map_overlay_phase_3857_data_url: map_phase_url,
            map_overlay_coh_3857_data_url: map_coh_url,
        });
    }
    None
}

/// Resolves and canonicalizes a registered project root directory safely.
pub(crate) fn resolve_canonical_project_root(
    state: &InsarProjectRuntimeState,
    data_dir: &Path,
    project_id: Option<&str>,
    root_dir: Option<&str>,
) -> Result<(String, PathBuf), ShellError> {
    let _guard = state
        .io_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = resolve_target_root_unlocked(data_dir, project_id, root_dir)?;
    let manifest = load_manifest_from_root(&root)?;
    let canon_root = fs::canonicalize(&root).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_UNSAFE_PATH",
            &format!("Failed to canonicalize project root: {e}"),
        )
    })?;
    Ok((manifest.project_id, canon_root))
}

fn aggregate_stage_qc_reports(
    manifest: &InsarProjectManifest,
    recipe: &InsarSopRecipe,
    effective_params: &BTreeMap<String, serde_json::Value>,
    linked_stack: Option<&IfgStackSummary>,
) -> Vec<StageQcReport> {
    let is_sop01_local = manifest.active_recipe_id == InsarSopRecipeId::Sop01LocalDinsar;
    let is_sop02_local = manifest.active_recipe_id == InsarSopRecipeId::Sop02LocalSbas;
    let is_sop05_hyp3_dinsar = manifest.active_recipe_id == InsarSopRecipeId::Sop05Hyp3Dinsar;
    let selected_engine_option = recipe
        .allowed_l2_engines
        .iter()
        .find(|o| o.engine == manifest.active_l2_engine);
    let is_planned_engine = recipe.engine_support_state == InsarEngineSupportState::PlannedL2
        || selected_engine_option
            .is_some_and(|o| o.support_state == InsarEngineSupportState::PlannedL2)
        || (!is_sop01_local
            && !is_sop02_local
            && manifest.active_l2_engine == InsarL2EngineKind::RustLocal);
    let latest_burst_qc = if is_sop01_local {
        fs::canonicalize(&manifest.root_dir)
            .ok()
            .and_then(|canon| find_latest_burst_ifg_qc(&canon))
    } else {
        None
    };
    let latest_sbas_qc = if is_sop02_local {
        fs::canonicalize(&manifest.root_dir)
            .ok()
            .and_then(|canon| find_latest_sbas_stack_qc(&canon))
    } else {
        None
    };
    let (sbas_pool_stale, sbas_baseline_stale, sbas_stack_stale) = if is_sop02_local {
        latest_sbas_qc
            .as_ref()
            .map(|sqc| compute_sop02_stale_flags(manifest, effective_params, sqc))
            .unwrap_or((false, false, false))
    } else {
        (false, false, false)
    };

    let ws_pair = manifest
        .linked_mintpy_workspace_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(resolve_mintpy_and_workspace_dirs);

    let run_status_pair = ws_pair
        .as_ref()
        .and_then(|(_, md)| read_run_status_lite(md));
    let mode_quality_pair = ws_pair
        .as_ref()
        .and_then(|(_, md)| read_mode_quality_lite(md));
    let mut cfg_params = params_from_effective_map(effective_params);
    let cfg_text = ws_pair
        .as_ref()
        .and_then(|(_, md)| fs::read_to_string(md.join("smallbaselineApp.cfg")).ok());
    let cfg_is_nisar_gslc = cfg_text
        .as_deref()
        .is_some_and(|txt| txt.contains("# EOStage-Source: nisar_l2_gslc"));
    let cfg_is_nisar_gunw = cfg_text
        .as_deref()
        .is_some_and(|txt| txt.contains("# EOStage-Source: nisar_l2_gunw"));
    let ws_is_nisar_gslc = ws_pair
        .as_ref()
        .is_some_and(|(ws, _)| crate::insar_mintpy::is_nisar_gslc_mintpy_dir(ws));
    let is_nisar_gslc_workspace = cfg_is_nisar_gslc || ws_is_nisar_gslc;
    let is_nisar_gunw_workspace = !is_nisar_gslc_workspace
        && (linked_stack
            .is_some_and(|s| s.source_kind == crate::ifg_manifest::IfgSourceKind::NisarGunw)
            || manifest.active_l2_engine == InsarL2EngineKind::NisarL2Local
            || cfg_is_nisar_gunw);
    if is_nisar_gunw_workspace {
        if cfg_params.nisar_apply_ionosphere_correction.is_none() {
            cfg_params.nisar_apply_ionosphere_correction = Some(true);
        }
        if cfg_params.nisar_frequency.is_none() {
            cfg_params.nisar_frequency = Some("A".to_owned());
        }
    }
    let (custom_cfg_hash, custom_cfg_tropo) = ws_pair
        .as_ref()
        .map(|(_, md)| resolve_custom_cfg_context(md, run_status_pair.as_ref().map(|(rs, _)| rs)))
        .unwrap_or((None, None));
    let (legacy_cfg_hash, legacy_cfg_tropo) = ws_pair
        .as_ref()
        .map(|(_, md)| {
            resolve_legacy_disk_custom_cfg_context(md, run_status_pair.as_ref().map(|(rs, _)| rs))
        })
        .unwrap_or((None, None));
    let effective_tropo = custom_cfg_tropo
        .as_deref()
        .or(cfg_params.tropo_method.as_deref())
        .unwrap_or("no")
        .trim()
        .to_ascii_lowercase();
    let effective_unwrap = cfg_params
        .unwrap_error_method
        .as_deref()
        .unwrap_or("no")
        .trim()
        .to_ascii_lowercase();

    let mut reports = Vec::with_capacity(recipe.nodes.len());
    let mut prev_fp = "root".to_owned();
    let mut legacy_prev_fp = "root".to_owned();
    let mut any_upstream_stale = false;
    let mut gacos_sigs: Option<Vec<String>> = None;

    for node in &recipe.nodes {
        let mut metrics = BTreeMap::new();
        let mut warnings = Vec::new();
        let mut info_notes = Vec::new();
        let mut evidence_paths = Vec::new();
        let mut blocking_error = None;
        let mut stale_due_to_override = false;
        let mut duration_ms = None;
        let mut fingerprint = None;

        let is_node_planned = is_planned_engine
            && (node.layer == InsarSopLayer::L2 || node.layer == InsarSopLayer::L3);

        if is_node_planned {
            reports.push(StageQcReport {
                node_id: node.node_id.clone(),
                layer: node.layer,
                status: StageQcStatus::Planned,
                stale_due_to_override: false,
                metrics,
                warnings,
                info_notes,
                blocking_error,
                evidence_paths,
                duration_ms,
                fingerprint,
            });
            continue;
        }

        if is_sop01_local {
            let (rslc_stale, dem_orbit_stale, coreg_stale, unwrap_stale, geocode_stale) =
                latest_burst_qc
                    .as_ref()
                    .map(|bqc| compute_sop01_stale_flags(manifest, effective_params, bqc))
                    .unwrap_or((false, false, false, false, false));
            let stale_due_to_override = match node.node_id.as_str() {
                "l1_rslc_select" => rslc_stale,
                "l1_dem_orbit" => dem_orbit_stale,
                "l2_local_coreg_ifg" => coreg_stale,
                "l2_local_unwrap" => unwrap_stale,
                "l3_dinsar_geocode_qc" => geocode_stale,
                _ => false,
            };
            let status = match node.node_id.as_str() {
                "l1_rslc_select" => {
                    let bound_ok = manifest.local_burst_inputs.as_ref().is_some_and(|inp| {
                        [
                            inp.master_tiff.as_deref(),
                            inp.master_xml.as_deref(),
                            inp.secondary_tiff.as_deref(),
                            inp.secondary_xml.as_deref(),
                        ]
                        .iter()
                        .all(|p| p.map(str::trim).is_some_and(|s| !s.is_empty()))
                    });
                    if let Some(ref bqc) = latest_burst_qc {
                        metrics.insert(s("master_burst_id"), json_str(&bqc.report.master_burst_id));
                        metrics.insert(
                            s("secondary_burst_id"),
                            json_str(&bqc.report.secondary_burst_id),
                        );
                        metrics.insert(s("subswath"), json_str(&bqc.report.subswath));
                        metrics.insert(s("polarization"), json_str(&bqc.report.polarization));
                        metrics.insert(s("master_date"), json_str(&bqc.report.master_date));
                        metrics.insert(s("secondary_date"), json_str(&bqc.report.secondary_date));
                        evidence_paths.push(bqc.qc_path.to_string_lossy().into_owned());
                        StageQcStatus::Pass
                    } else if bound_ok {
                        StageQcStatus::Pass
                    } else {
                        StageQcStatus::Pending
                    }
                }
                "l1_dem_orbit" => {
                    if let Some(ref bqc) = latest_burst_qc {
                        metrics.insert(s("dem_source"), json_str(&bqc.report.dem_source));
                        metrics.insert(
                            s("dem_coverage_ratio"),
                            json_f64(bqc.report.dem_coverage_ratio),
                        );
                        metrics.insert(
                            s("master_orbit_source"),
                            json_str(&bqc.report.master_orbit_source),
                        );
                        metrics.insert(
                            s("secondary_orbit_source"),
                            json_str(&bqc.report.secondary_orbit_source),
                        );
                        metrics.insert(s("perp_baseline_m"), json_f64(bqc.report.perp_baseline_m));
                        metrics.insert(
                            s("temporal_baseline_days"),
                            json_f64(bqc.report.temporal_baseline_days),
                        );
                        for w in &bqc.report.warnings {
                            if w != insar_burst_l2::MCF_FALLBACK_WARNING {
                                warnings.push(w.clone());
                            }
                        }
                        evidence_paths.push(bqc.qc_path.to_string_lossy().into_owned());
                        if warnings.iter().any(|w| {
                            w == "NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED"
                                || w == "PARTIAL_DEM_COVERAGE"
                        }) {
                            StageQcStatus::Warn
                        } else {
                            StageQcStatus::Pass
                        }
                    } else {
                        StageQcStatus::Pending
                    }
                }
                "l2_local_coreg_ifg" => {
                    if let Some(ref bqc) = latest_burst_qc {
                        metrics.insert(s("mean_coherence"), json_f64(bqc.report.mean_coherence));
                        metrics
                            .insert(s("median_coherence"), json_f64(bqc.report.median_coherence));
                        metrics.insert(s("p90_coherence"), json_f64(bqc.report.p90_coherence));
                        metrics.insert(
                            s("valid_pixel_ratio"),
                            json_f64(bqc.report.valid_pixel_ratio),
                        );
                        metrics.insert(s("perp_baseline_m"), json_f64(bqc.report.perp_baseline_m));
                        metrics.insert(
                            s("temporal_baseline_days"),
                            json_f64(bqc.report.temporal_baseline_days),
                        );
                        metrics.insert(
                            s("parallel_baseline_m"),
                            json_f64(bqc.report.parallel_baseline_m),
                        );
                        metrics.insert(s("dem_source"), json_str(&bqc.report.dem_source));
                        metrics.insert(
                            s("dem_coverage_ratio"),
                            json_f64(bqc.report.dem_coverage_ratio),
                        );
                        metrics.insert(
                            s("mean_range_offset_px"),
                            json_f64(bqc.report.mean_range_offset_px),
                        );
                        metrics.insert(
                            s("mean_azimuth_offset_px"),
                            json_f64(bqc.report.mean_azimuth_offset_px),
                        );
                        metrics.insert(
                            s("coreg_lut_max_residual_px"),
                            json_f64(bqc.report.coreg_lut_max_residual_px),
                        );
                        metrics.insert(s("multilook"), serde_json::json!(bqc.report.multilook));
                        metrics.insert(
                            s("output_shape"),
                            serde_json::json!(bqc.report.output_shape),
                        );
                        metrics.insert(
                            s("radar_wavelength_m"),
                            json_f64(bqc.report.radar_wavelength_m),
                        );
                        if let Some(ref wp_url) = bqc.wrapped_phase_preview_data_url {
                            metrics.insert(s("wrapped_phase_preview_data_url"), json_str(wp_url));
                        }
                        if let Some(ref coh_url) = bqc.coherence_preview_data_url {
                            metrics.insert(s("coherence_preview_data_url"), json_str(coh_url));
                        }
                        if let Some(ref filt_url) = bqc.filtered_phase_preview_data_url {
                            metrics
                                .insert(s("filtered_phase_preview_data_url"), json_str(filt_url));
                        }
                        if let Some(ref unw_url) = bqc.unwrapped_phase_preview_data_url {
                            metrics
                                .insert(s("unwrapped_phase_preview_data_url"), json_str(unw_url));
                        }
                        if let Some(ref los_url) = bqc.los_displacement_preview_data_url {
                            metrics
                                .insert(s("los_displacement_preview_data_url"), json_str(los_url));
                        }
                        if let Some(ref map_los) = bqc.map_overlay_los_3857_data_url {
                            metrics.insert(s("map_overlay_los_3857_data_url"), json_str(map_los));
                        }
                        if let Some(ref map_ph) = bqc.map_overlay_phase_3857_data_url {
                            metrics.insert(s("map_overlay_phase_3857_data_url"), json_str(map_ph));
                        }
                        if let Some(ref map_coh) = bqc.map_overlay_coh_3857_data_url {
                            metrics.insert(s("map_overlay_coh_3857_data_url"), json_str(map_coh));
                        }
                        if let Some(ref uqc) = bqc.report.unwrap_qc {
                            metrics.insert(
                                s("reference_latlon"),
                                serde_json::json!(uqc.reference_latlon),
                            );
                            metrics.insert(s("los_p98_abs_mm"), json_f64(uqc.los_p98_abs_mm));
                            metrics.insert(
                                s("los_robust_clip_abs_mm"),
                                json_f64(uqc.los_robust_clip_abs_mm),
                            );
                            metrics.insert(s("los_min_mm"), json_f64(uqc.los_min_mm));
                            metrics.insert(s("los_max_mm"), json_f64(uqc.los_max_mm));
                            metrics.insert(s("los_mean_mm"), json_f64(uqc.los_mean_mm));
                        }
                        if let Some(ref gqc) = bqc.report.geocode_qc {
                            metrics.insert(
                                s("geocoded_wgs84_bbox"),
                                serde_json::json!(gqc.wgs84_bbox),
                            );
                        }
                        if let Some(ref eqc) = bqc.report.esd_qc {
                            metrics.insert(s("burst_count"), serde_json::json!(eqc.burst_count));
                            metrics.insert(s("esd_applied"), serde_json::json!(eqc.esd_applied));
                            metrics.insert(
                                s("esd_azimuth_offset_px"),
                                json_f64(eqc.esd_azimuth_offset_px),
                            );
                            metrics.insert(s("esd_coherence"), json_f64(eqc.esd_coherence));
                            metrics.insert(
                                s("esd_overlap_pixels"),
                                serde_json::json!(eqc.esd_overlap_pixels),
                            );
                        }
                        if let Some(ref mqc) = bqc.report.subswath_merge_qc {
                            if let Ok(val) = serde_json::to_value(mqc) {
                                metrics.insert(s("subswath_merge_qc"), val);
                            }
                            metrics.insert(s("esd_eligible"), serde_json::json!(mqc.esd_eligible));
                            metrics.insert(s("esd_enabled"), serde_json::json!(mqc.esd_enabled));
                            metrics.insert(
                                s("esd_metadata_present"),
                                serde_json::json!(mqc.esd_metadata_present),
                            );
                            for w in &mqc.warnings {
                                if !warnings.contains(w) {
                                    warnings.push(w.clone());
                                }
                            }
                        }
                        for w in &bqc.report.warnings {
                            if w != insar_burst_l2::MCF_FALLBACK_WARNING && !warnings.contains(w) {
                                warnings.push(w.clone());
                            }
                        }
                        evidence_paths.push(bqc.qc_path.to_string_lossy().into_owned());
                        duration_ms = bqc
                            .report
                            .elapsed_ms_by_stage
                            .get("interferogram")
                            .copied()
                            .or(Some(bqc.report.total_elapsed_ms));
                        if !warnings.is_empty() || bqc.report.mean_coherence < 0.35 {
                            StageQcStatus::Warn
                        } else {
                            StageQcStatus::Pass
                        }
                    } else {
                        StageQcStatus::Pending
                    }
                }
                "l2_local_unwrap" => {
                    if let Some(ref bqc) = latest_burst_qc {
                        if let Some(ref uqc) = bqc.report.unwrap_qc {
                            metrics
                                .insert(s("unwrap_method"), json_str(uqc.unwrap_method.as_str()));
                            metrics.insert(
                                s("unwrapped_valid_ratio"),
                                json_f64(uqc.unwrapped_valid_ratio),
                            );
                            metrics
                                .insert(s("residue_count"), serde_json::json!(uqc.residue_count));
                            metrics.insert(s("residue_density"), json_f64(uqc.residue_density));
                            metrics.insert(
                                s("connected_components"),
                                serde_json::json!(uqc.connected_components),
                            );
                            metrics.insert(
                                s("main_component_ratio"),
                                json_f64(uqc.main_component_ratio),
                            );
                            metrics.insert(
                                s("re_wrapped_rmse_rad"),
                                json_f64(uqc.re_wrapped_rmse_rad),
                            );
                            metrics.insert(
                                s("reference_pixel"),
                                serde_json::json!(uqc.reference_pixel),
                            );
                            metrics.insert(
                                s("reference_latlon"),
                                serde_json::json!(uqc.reference_latlon),
                            );
                            metrics.insert(s("los_min_mm"), json_f64(uqc.los_min_mm));
                            metrics.insert(s("los_max_mm"), json_f64(uqc.los_max_mm));
                            metrics.insert(s("los_mean_mm"), json_f64(uqc.los_mean_mm));
                            metrics.insert(s("los_p98_abs_mm"), json_f64(uqc.los_p98_abs_mm));
                            metrics.insert(
                                s("los_robust_clip_abs_mm"),
                                json_f64(uqc.los_robust_clip_abs_mm),
                            );
                            if let Some(ref unw_url) = bqc.unwrapped_phase_preview_data_url {
                                metrics.insert(
                                    s("unwrapped_phase_preview_data_url"),
                                    json_str(unw_url),
                                );
                            }
                            if let Some(ref los_url) = bqc.los_displacement_preview_data_url {
                                metrics.insert(
                                    s("los_displacement_preview_data_url"),
                                    json_str(los_url),
                                );
                            }
                            for w in &bqc.report.warnings {
                                if w == insar_burst_l2::MCF_FALLBACK_WARNING {
                                    warnings.push(w.clone());
                                }
                            }
                            duration_ms = bqc.report.elapsed_ms_by_stage.get("unwrap").copied();
                            evidence_paths.push(bqc.qc_path.to_string_lossy().into_owned());
                            if uqc.re_wrapped_rmse_rad > 1e-4
                                || uqc.unwrapped_valid_ratio < 0.50
                                || !warnings.is_empty()
                            {
                                StageQcStatus::Warn
                            } else {
                                StageQcStatus::Pass
                            }
                        } else {
                            StageQcStatus::Pending
                        }
                    } else {
                        StageQcStatus::Pending
                    }
                }
                "l3_dinsar_geocode_qc" => {
                    if let Some(ref bqc) = latest_burst_qc {
                        if let Some(ref gqc) = bqc.report.geocode_qc {
                            metrics.insert(s("geocode_crs_epsg"), serde_json::json!(gqc.crs_epsg));
                            metrics.insert(
                                s("geocode_shape"),
                                serde_json::json!([gqc.height, gqc.width]),
                            );
                            metrics
                                .insert(s("geocode_resolution_deg"), json_f64(gqc.resolution_deg));
                            metrics.insert(
                                s("geocoded_wgs84_bbox"),
                                serde_json::json!(gqc.wgs84_bbox),
                            );
                            metrics.insert(
                                s("geocode_valid_pixel_ratio"),
                                json_f64(gqc.valid_pixel_ratio),
                            );
                            metrics
                                .insert(s("dem_fallback_ratio"), json_f64(gqc.dem_fallback_ratio));
                            if let Some(ref map_los) = bqc.map_overlay_los_3857_data_url {
                                metrics
                                    .insert(s("map_overlay_los_3857_data_url"), json_str(map_los));
                            }
                            if let Some(ref mqc) = bqc.report.subswath_merge_qc {
                                if let Ok(val) = serde_json::to_value(mqc) {
                                    metrics.insert(s("subswath_merge_qc"), val);
                                }
                                metrics
                                    .insert(s("esd_eligible"), serde_json::json!(mqc.esd_eligible));
                                metrics
                                    .insert(s("esd_enabled"), serde_json::json!(mqc.esd_enabled));
                                metrics.insert(
                                    s("esd_metadata_present"),
                                    serde_json::json!(mqc.esd_metadata_present),
                                );
                                if let Some(eqc) =
                                    mqc.esd_qc.as_ref().or(bqc.report.esd_qc.as_ref())
                                {
                                    metrics.insert(
                                        s("esd_applied"),
                                        serde_json::json!(eqc.esd_applied),
                                    );
                                    metrics.insert(
                                        s("esd_azimuth_offset_px"),
                                        json_f64(eqc.esd_azimuth_offset_px),
                                    );
                                    metrics.insert(s("esd_coherence"), json_f64(eqc.esd_coherence));
                                    metrics.insert(
                                        s("esd_overlap_pixels"),
                                        serde_json::json!(eqc.esd_overlap_pixels),
                                    );
                                }
                                for w in &mqc.warnings {
                                    if !warnings.contains(w) {
                                        warnings.push(w.clone());
                                    }
                                }
                                if mqc.post_merge_rewrapped_rmse_rad.is_some_and(|v| v > 0.35)
                                    && !warnings
                                        .iter()
                                        .any(|w| w == "SUBSWATH_POST_MERGE_RMSE_HIGH")
                                {
                                    warnings.push("SUBSWATH_POST_MERGE_RMSE_HIGH".to_owned());
                                }
                            }
                            duration_ms = bqc.report.elapsed_ms_by_stage.get("geocode").copied();
                            evidence_paths.push(bqc.qc_path.to_string_lossy().into_owned());
                            if gqc.valid_pixel_ratio < 0.50 || !warnings.is_empty() {
                                StageQcStatus::Warn
                            } else {
                                StageQcStatus::Pass
                            }
                        } else {
                            StageQcStatus::Pending
                        }
                    } else {
                        StageQcStatus::Pending
                    }
                }
                _ => StageQcStatus::Pending,
            };
            reports.push(StageQcReport {
                node_id: node.node_id.clone(),
                layer: node.layer,
                status,
                stale_due_to_override,
                metrics,
                warnings,
                info_notes,
                blocking_error,
                evidence_paths,
                duration_ms,
                fingerprint,
            });
            continue;
        }

        if is_sop05_hyp3_dinsar {
            let dinsar_manifest_path = manifest
                .linked_mintpy_workspace_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|ws| Path::new(ws).join(crate::insar_dinsar::DINSAR_MANIFEST_FILENAME))
                .filter(|p| {
                    fs::symlink_metadata(p)
                        .map(|m| !m.file_type().is_symlink() && m.is_file())
                        .unwrap_or(false)
                })
                .or_else(|| {
                    manifest.runs.iter().rev().find_map(|r| {
                        let ws = r.workspace_dir.as_deref()?.trim();
                        if ws.is_empty() {
                            return None;
                        }
                        let p = Path::new(ws).join(crate::insar_dinsar::DINSAR_MANIFEST_FILENAME);
                        fs::symlink_metadata(&p)
                            .ok()
                            .filter(|m| !m.file_type().is_symlink() && m.is_file())
                            .map(|_| p)
                    })
                });
            let parsed_dinsar: Option<serde_json::Value> = dinsar_manifest_path
                .as_ref()
                .and_then(|p| fs::read_to_string(p).ok())
                .and_then(|raw| serde_json::from_str(&raw).ok());
            let status = match node.node_id.as_str() {
                "l1_pair_select" => {
                    if parsed_dinsar.is_some() || linked_stack.is_some() {
                        StageQcStatus::Pass
                    } else {
                        StageQcStatus::Pending
                    }
                }
                "l2_hyp3_single_pair" => {
                    if let Some(ref dm) = parsed_dinsar {
                        if let Some(pid) = dm.get("pair_id").and_then(serde_json::Value::as_str) {
                            metrics.insert(s("pair_id"), json_str(pid));
                        }
                        if let Some(rd) =
                            dm.get("reference_date").and_then(serde_json::Value::as_str)
                        {
                            metrics.insert(s("reference_date"), json_str(rd));
                        }
                        if let Some(sd) =
                            dm.get("secondary_date").and_then(serde_json::Value::as_str)
                        {
                            metrics.insert(s("secondary_date"), json_str(sd));
                        }
                        if let Some(ref p) = dinsar_manifest_path {
                            evidence_paths.push(p.to_string_lossy().into_owned());
                        }
                        StageQcStatus::Pass
                    } else {
                        StageQcStatus::Pending
                    }
                }
                "l3_dinsar_map_qc" => {
                    if let Some(ref dm) = parsed_dinsar {
                        if let Some(stats) = dm.get("stats") {
                            if let Some(mc) = stats
                                .get("median_coherence")
                                .and_then(serde_json::Value::as_f64)
                            {
                                metrics.insert(s("median_coherence"), json_f64(mc));
                            }
                            if let Some(vr) =
                                stats.get("valid_ratio").and_then(serde_json::Value::as_f64)
                            {
                                metrics.insert(s("valid_ratio"), json_f64(vr));
                            }
                            if let Some(vabs) = stats
                                .get("display_vabs_mm")
                                .and_then(serde_json::Value::as_f64)
                            {
                                metrics.insert(s("display_vabs_mm"), json_f64(vabs));
                            }
                        }
                        if let Some(ref p) = dinsar_manifest_path {
                            evidence_paths.push(p.to_string_lossy().into_owned());
                        }
                        let low_coh = dm
                            .get("stats")
                            .and_then(|st| st.get("median_coherence"))
                            .and_then(serde_json::Value::as_f64)
                            .is_some_and(|mc| mc < 0.25);
                        if low_coh {
                            StageQcStatus::Warn
                        } else {
                            StageQcStatus::Pass
                        }
                    } else {
                        StageQcStatus::Pending
                    }
                }
                _ => StageQcStatus::Pending,
            };
            reports.push(StageQcReport {
                node_id: node.node_id.clone(),
                layer: node.layer,
                status,
                stale_due_to_override: false,
                metrics,
                warnings,
                info_notes,
                blocking_error,
                evidence_paths,
                duration_ms,
                fingerprint,
            });
            continue;
        }

        let status = match node.node_id.as_str() {
            "l1_rslc_pool" => {
                stale_due_to_override = sbas_pool_stale;
                if sbas_pool_stale {
                    any_upstream_stale = true;
                }
                let epoch_count = manifest
                    .local_sbas_inputs
                    .as_ref()
                    .map(|i| i.epochs.len())
                    .unwrap_or(0);
                metrics.insert(s("epoch_count"), serde_json::json!(epoch_count));
                if let Some(ref sqc) = latest_sbas_qc {
                    metrics.insert(s("pair_count"), serde_json::json!(sqc.report.pair_count));
                    metrics.insert(s("dem_source"), json_str(&sqc.report.dem_source));
                    evidence_paths.push(sqc.qc_path.to_string_lossy().into_owned());
                    StageQcStatus::Pass
                } else if epoch_count >= 2 {
                    StageQcStatus::Pass
                } else {
                    StageQcStatus::Pending
                }
            }
            "l1_baseline_plan" => {
                stale_due_to_override = sbas_baseline_stale;
                if sbas_baseline_stale {
                    any_upstream_stale = true;
                }
                if let Some(ref sqc) = latest_sbas_qc {
                    metrics.insert(s("epoch_count"), serde_json::json!(sqc.report.epoch_count));
                    metrics.insert(s("pair_count"), serde_json::json!(sqc.report.pair_count));
                    metrics.insert(
                        s("connected_components"),
                        serde_json::json!(sqc.report.network.connected_components),
                    );
                    if let Ok(net_val) = serde_json::to_value(&sqc.report.network) {
                        metrics.insert(s("sbas_network"), net_val);
                    }
                    evidence_paths.push(sqc.qc_path.to_string_lossy().into_owned());
                    if sqc.report.network.connected_components > 1 {
                        StageQcStatus::Warn
                    } else {
                        StageQcStatus::Pass
                    }
                } else {
                    StageQcStatus::Pending
                }
            }
            "l2_local_ifg_stack" => {
                stale_due_to_override = sbas_stack_stale;
                if sbas_stack_stale {
                    any_upstream_stale = true;
                }
                if let Some(ref sqc) = latest_sbas_qc {
                    metrics.insert(s("epoch_count"), serde_json::json!(sqc.report.epoch_count));
                    metrics.insert(s("pair_count"), serde_json::json!(sqc.report.pair_count));
                    metrics.insert(
                        s("completed_pairs"),
                        serde_json::json!(sqc.report.completed_pairs),
                    );
                    metrics.insert(
                        s("resumed_pairs"),
                        serde_json::json!(sqc.report.resumed_pairs),
                    );
                    metrics.insert(s("dem_source"), json_str(&sqc.report.dem_source));
                    if !sqc.report.subswaths.is_empty() {
                        metrics.insert(s("subswaths"), serde_json::json!(sqc.report.subswaths));
                    }
                    if let Some(res) = sqc.report.max_seam_residual_rad {
                        metrics.insert(s("max_seam_residual_rad"), json_f64(res));
                    }
                    if sqc.report.low_overlap_warning_pairs > 0 || !sqc.report.subswaths.is_empty()
                    {
                        metrics.insert(
                            s("low_overlap_warning_pairs"),
                            serde_json::json!(sqc.report.low_overlap_warning_pairs),
                        );
                    }
                    if let Some(rmse) = sqc.report.max_post_merge_rewrap_rmse_rad {
                        metrics.insert(s("max_post_merge_rewrap_rmse_rad"), json_f64(rmse));
                    }
                    metrics.insert(
                        s("esd_eligible"),
                        serde_json::json!(sqc.report.esd_eligible),
                    );
                    metrics.insert(s("esd_enabled"), serde_json::json!(sqc.report.esd_enabled));
                    metrics.insert(
                        s("esd_metadata_present"),
                        serde_json::json!(sqc.report.esd_metadata_present),
                    );
                    metrics.insert(
                        s("esd_applied_pairs"),
                        serde_json::json!(sqc.report.esd_applied_pairs),
                    );
                    if let Some(off) = sqc.report.esd_median_offset_px {
                        metrics.insert(s("esd_median_offset_px"), json_f64(off));
                    }
                    if let Some(coh) = sqc.report.esd_median_coherence {
                        metrics.insert(s("esd_median_coherence"), json_f64(coh));
                    }
                    if let Ok(net_val) = serde_json::to_value(&sqc.report.network) {
                        metrics.insert(s("sbas_network"), net_val);
                    }
                    if let Ok(grid_val) = serde_json::to_value(sqc.report.target_grid) {
                        metrics.insert(s("target_grid"), grid_val);
                    }
                    duration_ms = Some(sqc.report.total_elapsed_ms);
                    evidence_paths.push(sqc.qc_path.to_string_lossy().into_owned());
                    let is_connected = sqc.report.network.connected_components <= 1;
                    if !is_connected {
                        warnings.push("SBAS_NETWORK_DISCONNECTED".to_owned());
                        for w in &sqc.report.warnings {
                            warnings.push(w.clone());
                        }
                        StageQcStatus::Warn
                    } else if sqc.report.warnings.is_empty() {
                        StageQcStatus::Pass
                    } else {
                        let is_minority_localized_notice = |w: &str| {
                            let upper = w.to_ascii_uppercase();
                            upper.contains("SUBSWATH_LOW_OVERLAP_COHERENCE")
                                || upper.contains("SUBSWATH_SEAM_RESIDUAL")
                                || upper.contains("SBAS_STACK_LOW_OVERLAP_PAIRS")
                                || upper.contains("SBAS_STACK_SEAM_RESIDUAL_HIGH")
                                || upper.contains("SBAS_SUBSWATH_SEAM_RESIDUAL_HIGH")
                                || upper.contains("SBAS_STACK_POST_MERGE_RMSE_HIGH")
                                || upper.contains("ESD_LOW_CONFIDENCE_SKIPPED")
                        };
                        let has_esd_skip_warning = sqc.report.warnings.iter().any(|w| {
                            w.to_ascii_uppercase()
                                .contains("ESD_LOW_CONFIDENCE_SKIPPED")
                        });
                        let total_pairs = sqc.report.pair_count.max(sqc.report.pairs.len());
                        let completed_or_resumed =
                            sqc.report.completed_pairs + sqc.report.resumed_pairs;
                        let flagged_pair_count = if !sqc.report.pairs.is_empty() {
                            sqc.report
                                .pairs
                                .iter()
                                .filter(|p| {
                                    p.warnings.iter().any(|w| is_minority_localized_notice(w))
                                        || p.subswath_merge_qc.as_ref().is_some_and(|mqc| {
                                            mqc.warnings
                                                .iter()
                                                .any(|w| is_minority_localized_notice(w))
                                                || mqc.seams.iter().any(|seam| {
                                                    !seam.aligned_ok
                                                        || seam.warnings.iter().any(|w| {
                                                            is_minority_localized_notice(w)
                                                        })
                                                })
                                        })
                                })
                                .count()
                        } else {
                            sqc.report.low_overlap_warning_pairs
                        };
                        let empty_pairs_esd_unknown =
                            sqc.report.pairs.is_empty() && has_esd_skip_warning;
                        let minority_localized_only = is_connected
                            && !empty_pairs_esd_unknown
                            && total_pairs >= 3
                            && completed_or_resumed > 0
                            && flagged_pair_count * 100 < total_pairs * 30
                            && sqc
                                .report
                                .warnings
                                .iter()
                                .all(|w| is_minority_localized_notice(w));
                        if minority_localized_only {
                            for w in &sqc.report.warnings {
                                info_notes.push(w.clone());
                            }
                            StageQcStatus::Pass
                        } else {
                            for w in &sqc.report.warnings {
                                warnings.push(w.clone());
                            }
                            StageQcStatus::Warn
                        }
                    }
                } else {
                    StageQcStatus::Pending
                }
            }
            "l1_scene_pairing" | "l1_external_import" => {
                if let Some(stack) = linked_stack {
                    metrics.insert(s("product_count"), serde_json::json!(stack.product_count));
                    metrics.insert(s("epoch_count"), serde_json::json!(stack.epoch_dates.len()));
                    if let Some(root) = stack.root_dir.as_deref() {
                        evidence_paths.push(root.to_owned());
                    }
                    if stack.product_count > 0 {
                        StageQcStatus::Pass
                    } else {
                        StageQcStatus::Pending
                    }
                } else {
                    StageQcStatus::Pending
                }
            }
            "l2_hyp3_cloud_jobs" => {
                if let Some(stack) = linked_stack {
                    metrics.insert(
                        s("ready_product_count"),
                        serde_json::json!(stack.ready_product_count),
                    );
                    if stack.ready_product_count > 0 {
                        StageQcStatus::Pass
                    } else {
                        StageQcStatus::Pending
                    }
                } else {
                    StageQcStatus::Pending
                }
            }
            "l2_stack_prepare" => {
                let mut status_override_block = false;
                if let Some((rs, _)) = run_status_pair.as_ref() {
                    if rs.state == "failed"
                        && matches!(
                            rs.current_step.as_deref(),
                            Some("probe" | "clip_align" | "adapt_nisar_gunw")
                        )
                    {
                        blocking_error = Some(
                            rs.error
                                .as_ref()
                                .map(|e| format!("[{}] {}", e.code, e.summary))
                                .unwrap_or_else(|| {
                                    format!(
                                        "Stage `{}` failed",
                                        rs.current_step.as_deref().unwrap_or("l2_stack_prepare")
                                    )
                                }),
                        );
                        status_override_block = true;
                    }
                }
                if status_override_block {
                    StageQcStatus::Block
                } else if manifest.linked_manifest_id.is_none() {
                    StageQcStatus::Pending
                } else if let Some(stack) = linked_stack {
                    metrics.insert(s("product_count"), serde_json::json!(stack.product_count));
                    metrics.insert(
                        s("ready_product_count"),
                        serde_json::json!(stack.ready_product_count),
                    );
                    metrics.insert(s("epoch_count"), serde_json::json!(stack.epoch_dates.len()));
                    metrics.insert(
                        s("has_conncomp_all"),
                        serde_json::json!(stack.has_conncomp_all),
                    );
                    metrics.insert(s("total_bytes"), serde_json::json!(stack.total_bytes));
                    if let Some(epsg) = stack.crs_epsg {
                        metrics.insert(s("crs_epsg"), serde_json::json!(epsg));
                    }
                    if let Some(clip) = stack.needs_clip_align {
                        metrics.insert(s("needs_clip_align"), serde_json::json!(clip));
                    }
                    if let Some(ws) = stack.workspace_dir.as_deref().or(stack.root_dir.as_deref()) {
                        evidence_paths.push(ws.to_owned());
                    }
                    if stack.source_kind == crate::ifg_manifest::IfgSourceKind::RemoteHpc {
                        if stack.corrupt_count > 0 || stack.missing_path_count > 0 {
                            blocking_error = Some(if stack.corrupt_count > 0 {
                                format!(
                                    "{} corrupt product(s) in linked remote HPC stack",
                                    stack.corrupt_count
                                )
                            } else {
                                format!(
                                    "{} missing file(s) in linked remote HPC stack",
                                    stack.missing_path_count
                                )
                            });
                            StageQcStatus::Block
                        } else if stack.mintpy_ready {
                            info_notes.push(
                                "Remote SSH/SLURM HPC pullback verified (derived velocity.h5 or recommended_mintpy.cfg ready)."
                                    .to_owned(),
                            );
                            StageQcStatus::Pass
                        } else {
                            warnings.push(
                                "Remote SSH/SLURM HPC pullback contains QC summary/quicklooks only (e.g. ISCE3 COMPASS); direct MintPy inversion requires derived velocity.h5 or handoff cfg."
                                    .to_owned(),
                            );
                            StageQcStatus::Warn
                        }
                    } else if stack.corrupt_count > 0
                        || stack.missing_path_count > 0
                        || !stack.mintpy_ready
                    {
                        blocking_error = Some(if stack.corrupt_count > 0 {
                            format!("{} corrupt product(s) in linked stack", stack.corrupt_count)
                        } else if stack.missing_path_count > 0 {
                            format!(
                                "{} missing file(s) in linked stack",
                                stack.missing_path_count
                            )
                        } else {
                            "Linked interferogram stack is not MintPy-ready".to_owned()
                        });
                        StageQcStatus::Block
                    } else {
                        if !stack.duplicate_pair_warnings.is_empty() {
                            warnings.extend(stack.duplicate_pair_warnings.clone());
                        }
                        if stack.needs_clip_align == Some(true) {
                            warnings.push(
                                "Stack requires spatial clip/align before inversion".to_owned(),
                            );
                        }
                        if !stack.has_conncomp_all {
                            warnings.push("One or more pairs lack conncomp layers; keep unwrap_error_method=no".to_owned());
                        }
                        if warnings.is_empty() {
                            StageQcStatus::Pass
                        } else {
                            StageQcStatus::Warn
                        }
                    }
                } else {
                    blocking_error =
                        Some("Linked manifest ID was not found in IFG manifest store".to_owned());
                    StageQcStatus::Block
                }
            }
            step if MINTPY_STAGE_ORDER.contains(&step) => {
                let marker_pair = ws_pair
                    .as_ref()
                    .and_then(|(_, md)| read_stage_marker_lite(md, step));
                let run_stage_rec = run_status_pair
                    .as_ref()
                    .and_then(|(rs, _)| rs.stages.iter().find(|st| st.step == step));
                let is_running_here = run_status_pair.as_ref().is_some_and(|(rs, _)| {
                    rs.state == "running" && rs.current_step.as_deref() == Some(step)
                });
                let failed_here_error = run_status_pair.as_ref().and_then(|(rs, _)| {
                    if rs.state == "failed" && rs.current_step.as_deref() == Some(step) {
                        Some(
                            rs.error
                                .as_ref()
                                .map(|e| format!("[{}] {}", e.code, e.summary))
                                .unwrap_or_else(|| format!("Stage `{step}` failed")),
                        )
                    } else {
                        None
                    }
                });

                let pair_signatures: Vec<String> = if step == "load_data" {
                    ws_pair
                        .as_ref()
                        .map(|(ws, _)| {
                            let eff_root = locate_effective_input_root(ws, ws);
                            collect_relative_pair_signature(&eff_root)
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };

                // Chain intermediate `correct_SET` fingerprint before `correct_troposphere`
                // whenever `correct_SET` is not a standalone recipe node so `prev_fp` matches
                // `STAGE_ORDER` in `insar_mintpy.rs` identically.
                if step == "correct_troposphere"
                    && !recipe.nodes.iter().any(|n| n.node_id == "correct_SET")
                {
                    prev_fp = compute_stage_fingerprint_with_context(
                        "correct_SET",
                        &prev_fp,
                        &[],
                        &[],
                        &cfg_params,
                        custom_cfg_tropo.as_deref(),
                        custom_cfg_hash.as_deref(),
                    );
                    if legacy_cfg_hash.is_some() {
                        legacy_prev_fp = compute_stage_fingerprint_with_context(
                            "correct_SET",
                            &legacy_prev_fp,
                            &[],
                            &[],
                            &cfg_params,
                            legacy_cfg_tropo.as_deref(),
                            legacy_cfg_hash.as_deref(),
                        );
                    }
                }

                let expected_fp = if step == "load_data" {
                    if !pair_signatures.is_empty() {
                        compute_stage_fingerprint_with_context(
                            step,
                            "root",
                            &pair_signatures,
                            &[],
                            &cfg_params,
                            custom_cfg_tropo.as_deref(),
                            custom_cfg_hash.as_deref(),
                        )
                    } else {
                        marker_pair
                            .as_ref()
                            .map(|(m, _)| m.fingerprint.clone())
                            .unwrap_or_else(|| "root".to_owned())
                    }
                } else {
                    let gs: &[String] =
                        if step == "correct_troposphere" && effective_tropo == "gacos" {
                            if gacos_sigs.is_none() {
                                gacos_sigs =
                                    ws_pair.as_ref().map(|(ws, md)| {
                                        let cfg_opt = (custom_cfg_hash.is_some()
                                            || legacy_cfg_hash.is_some())
                                        .then(|| md.join("smallbaselineApp.cfg"));
                                        collect_gacos_signatures_for_dir(
                                            &resolve_gacos_dir_for_cfg(ws, md, cfg_opt.as_deref()),
                                        )
                                    });
                            }
                            gacos_sigs.as_deref().unwrap_or(&[])
                        } else {
                            &[]
                        };
                    compute_stage_fingerprint_with_context(
                        step,
                        &prev_fp,
                        &[],
                        gs,
                        &cfg_params,
                        custom_cfg_tropo.as_deref(),
                        custom_cfg_hash.as_deref(),
                    )
                };

                let legacy_expected_fp = if legacy_cfg_hash.is_some() {
                    let lfp = if step == "load_data" {
                        if !pair_signatures.is_empty() {
                            compute_stage_fingerprint_with_context(
                                step,
                                "root",
                                &pair_signatures,
                                &[],
                                &cfg_params,
                                legacy_cfg_tropo.as_deref(),
                                legacy_cfg_hash.as_deref(),
                            )
                        } else {
                            marker_pair
                                .as_ref()
                                .map(|(m, _)| m.fingerprint.clone())
                                .unwrap_or_else(|| "root".to_owned())
                        }
                    } else {
                        let legacy_tropo = legacy_cfg_tropo.as_deref().unwrap_or(&effective_tropo);
                        let gs: &[String] =
                            if step == "correct_troposphere" && legacy_tropo == "gacos" {
                                if gacos_sigs.is_none() {
                                    gacos_sigs = ws_pair.as_ref().map(|(ws, md)| {
                                        let cfg_opt = (custom_cfg_hash.is_some()
                                            || legacy_cfg_hash.is_some())
                                        .then(|| md.join("smallbaselineApp.cfg"));
                                        collect_gacos_signatures_for_dir(
                                            &resolve_gacos_dir_for_cfg(ws, md, cfg_opt.as_deref()),
                                        )
                                    });
                                }
                                gacos_sigs.as_deref().unwrap_or(&[])
                            } else {
                                &[]
                            };
                        compute_stage_fingerprint_with_context(
                            step,
                            &legacy_prev_fp,
                            &[],
                            gs,
                            &cfg_params,
                            legacy_cfg_tropo.as_deref(),
                            legacy_cfg_hash.as_deref(),
                        )
                    };
                    legacy_prev_fp = lfp.clone();
                    Some(lfp)
                } else {
                    None
                };

                fingerprint = Some(expected_fp.clone());
                prev_fp = expected_fp.clone();

                let is_disabled_step = (step == "correct_troposphere"
                    && effective_tropo == "no"
                    && run_stage_rec
                        .is_none_or(|r| r.status != "completed" && r.status != "skipped_cached"))
                    || (step == "correct_unwrap_error"
                        && effective_unwrap == "no"
                        && run_stage_rec.is_some_and(|r| r.status == "skipped_disabled"));

                if let Some((marker, marker_path)) = marker_pair {
                    evidence_paths.push(marker_path.to_string_lossy().into_owned());
                    duration_ms = Some(marker.duration_ms);
                    let marker_matches = marker.fingerprint == expected_fp
                        || legacy_expected_fp.as_deref() == Some(marker.fingerprint.as_str());
                    let step_has_param_override = node
                        .affected_param_keys
                        .iter()
                        .any(|k| manifest.param_overrides.contains_key(k));
                    let run_confirms_marker = marker_matches
                        && !step_has_param_override
                        && run_stage_rec.is_some_and(|r| {
                            (r.status == "completed"
                                || r.status == "skipped_cached"
                                || r.status == "skipped_disabled")
                                && r.fingerprint == marker.fingerprint
                        });
                    let outputs_ok = is_disabled_step
                        || ws_pair
                            .as_ref()
                            .is_some_and(|(_, md)| stage_expected_outputs_exist(md, step));
                    if !marker_matches || any_upstream_stale {
                        stale_due_to_override = true;
                        any_upstream_stale = true;
                        warnings.push(
                            "Stage cache invalidated by current recipe parameter overrides or changed inputs"
                                .to_owned(),
                        );
                        StageQcStatus::Pending
                    } else if let Some(err_msg) = failed_here_error {
                        blocking_error = Some(err_msg);
                        StageQcStatus::Block
                    } else if is_disabled_step
                        || (run_confirms_marker
                            && run_stage_rec.is_some_and(|r| r.status == "skipped_disabled"))
                    {
                        StageQcStatus::Skipped
                    } else if is_running_here {
                        StageQcStatus::Running
                    } else if !outputs_ok {
                        warnings.push(format!(
                            "Expected MintPy output artifact for `{step}` is missing on disk"
                        ));
                        StageQcStatus::Pending
                    } else if run_stage_rec
                        .is_some_and(|r| !r.skipped_cached && r.status == "completed")
                    {
                        StageQcStatus::Pass
                    } else {
                        StageQcStatus::Cached
                    }
                } else if is_running_here {
                    StageQcStatus::Running
                } else if any_upstream_stale {
                    stale_due_to_override = true;
                    StageQcStatus::Pending
                } else if let Some(err_msg) = failed_here_error {
                    blocking_error = Some(err_msg);
                    StageQcStatus::Block
                } else if step == "correct_troposphere" && effective_tropo == "no" {
                    StageQcStatus::Skipped
                } else {
                    StageQcStatus::Pending
                }
            }
            "post_process" => {
                if any_upstream_stale {
                    stale_due_to_override = true;
                    warnings.push(
                        "Post-processing QC verdict is stale due to upstream parameter override"
                            .to_owned(),
                    );
                    StageQcStatus::Pending
                } else if let Some((verdict, verdict_path)) = mode_quality_pair.as_ref() {
                    evidence_paths.push(verdict_path.to_string_lossy().into_owned());
                    if let Some((_, md)) = ws_pair.as_ref() {
                        let corr_path = md.join(EOSTAGE_META_DIR).join(CORRECTIONS_REPORT_FILENAME);
                        if corr_path.is_file() {
                            evidence_paths.push(corr_path.to_string_lossy().into_owned());
                        }
                    }
                    if !verdict.verdict_id.is_empty() {
                        metrics.insert(s("verdict_id"), json_str(&verdict.verdict_id));
                    }
                    metrics.insert(s("mode_quality_status"), json_str(&verdict.status));
                    if !verdict.base_mode.is_empty() {
                        metrics.insert(s("base_mode"), json_str(&verdict.base_mode));
                    }
                    if !verdict.corrected_mode.is_empty() {
                        metrics.insert(s("corrected_mode"), json_str(&verdict.corrected_mode));
                    }
                    if let Some(stable) = verdict.metrics.get("stable_rms") {
                        if let Some(v) = stable
                            .get("no_median_mm")
                            .and_then(|x| x.as_f64())
                            .filter(|x| x.is_finite())
                        {
                            metrics.insert(s("stable_rms_no_median_mm"), json_f64(v));
                        }
                        if let Some(v) = stable
                            .get("corrected_median_mm")
                            .and_then(|x| x.as_f64())
                            .filter(|x| x.is_finite())
                        {
                            metrics.insert(s("stable_rms_corrected_median_mm"), json_f64(v));
                        }
                    }
                    if let Some(dem) = verdict.metrics.get("dem_correlation") {
                        if let Some(v) = dem
                            .get("no")
                            .and_then(|x| x.as_f64())
                            .filter(|x| x.is_finite())
                        {
                            metrics.insert(s("dem_corr_no"), json_f64(v));
                        }
                        if let Some(v) = dem
                            .get("corrected")
                            .and_then(|x| x.as_f64())
                            .filter(|x| x.is_finite())
                        {
                            metrics.insert(s("dem_corr_corrected"), json_f64(v));
                        }
                    }
                    if let Some(valid) = verdict.metrics.get("valid_pixels") {
                        if let Some(v) = valid
                            .get("retention_ratio")
                            .and_then(|x| x.as_f64())
                            .filter(|x| x.is_finite())
                        {
                            metrics.insert(s("valid_retention_ratio"), json_f64(v));
                        }
                    }

                    let status_upper = verdict.status.trim().to_ascii_uppercase();
                    let only_signal_unverified = !verdict.reasons.is_empty()
                        && verdict.reasons.iter().all(|r| {
                            r.code
                                .trim()
                                .eq_ignore_ascii_case("SIGNAL_RETENTION_UNVERIFIED")
                        });
                    let retention_ok = verdict
                        .metrics
                        .get("valid_pixels")
                        .and_then(|v| v.get("retention_ratio"))
                        .and_then(|x| x.as_f64())
                        .filter(|x| x.is_finite())
                        .is_some_and(|r| r >= 0.80);
                    let stable_ok = verdict.metrics.get("stable_rms").is_some_and(|s_obj| {
                        let med_ok = s_obj
                            .get("median_ratio")
                            .and_then(|x| x.as_f64())
                            .filter(|x| x.is_finite())
                            .is_some_and(|r| r <= 1.10);
                        let p95_ok = s_obj
                            .get("p95_ratio")
                            .and_then(|x| x.as_f64())
                            .filter(|x| x.is_finite())
                            .is_some_and(|r| r <= 1.10);
                        med_ok && p95_ok
                    });
                    if status_upper == "RISK" && only_signal_unverified && retention_ok && stable_ok
                    {
                        for reason in &verdict.reasons {
                            if !reason.message.trim().is_empty() {
                                info_notes.push(format!("[{}] {}", reason.code, reason.message));
                            }
                        }
                        StageQcStatus::Pass
                    } else {
                        for reason in &verdict.reasons {
                            if !reason.message.trim().is_empty() {
                                warnings.push(format!("[{}] {}", reason.code, reason.message));
                            }
                        }
                        match status_upper.as_str() {
                            "PASS" => StageQcStatus::Pass,
                            "RISK" | "WARN" | "INCONCLUSIVE" => StageQcStatus::Warn,
                            "FAIL" => {
                                blocking_error = warnings.first().cloned().or_else(|| {
                                    Some(format!("Quality gate returned status {status_upper}"))
                                });
                                StageQcStatus::Block
                            }
                            _ => StageQcStatus::Warn,
                        }
                    }
                } else {
                    StageQcStatus::Pending
                }
            }
            _ => StageQcStatus::Pending,
        };

        reports.push(StageQcReport {
            node_id: node.node_id.clone(),
            layer: node.layer,
            status,
            stale_due_to_override,
            metrics,
            warnings,
            info_notes,
            blocking_error,
            evidence_paths,
            duration_ms,
            fingerprint,
        });
    }

    reports
}

fn find_linked_stack(
    data_dir: &Path,
    ifg_state: &IfgManifestRuntimeState,
    linked_manifest_id: Option<&str>,
    allow_backfill: bool,
) -> Option<IfgStackSummary> {
    let target_id = opt_trimmed(linked_manifest_id)?;
    let list = if allow_backfill {
        ifg_state.list_manifests(data_dir).ok()?
    } else {
        ifg_state.list_manifests_readonly(data_dir).ok()?
    };
    list.stacks.into_iter().find(|s| s.stack_id == target_id)
}

pub(crate) fn is_disallowed_root_or_system_dir(canon: &Path) -> bool {
    if canon.parent().is_none() {
        return true;
    }
    // Reject obvious OS root directories (e.g. /etc, /usr, /bin, /System, C:\Windows).
    let norm = canon
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let trimmed = norm.trim_end_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    // Cross-platform Windows drive root & OS system directory rejection.
    if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        return true;
    }
    if trimmed.len() >= 3
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
        && trimmed.as_bytes()[2] == b'/'
    {
        let rest = &trimmed[3..];
        const WIN_FORBIDDEN_PREFIXES: &[&str] = &[
            "windows",
            "program files",
            "program files (x86)",
            "programdata",
            "system volume information",
            "$recycle.bin",
        ];
        if WIN_FORBIDDEN_PREFIXES
            .iter()
            .any(|p| rest == *p || rest.starts_with(&format!("{p}/")))
            || rest.split('/').any(|seg| seg == "system32")
        {
            return true;
        }
    }
    const FORBIDDEN_EXACT: &[&str] = &[
        "/bin",
        "/boot",
        "/dev",
        "/etc",
        "/home",
        "/lib",
        "/lib64",
        "/opt",
        "/private",
        "/private/etc",
        "/private/var",
        "/proc",
        "/root",
        "/run",
        "/sbin",
        "/sys",
        "/system",
        "/usr",
        "/users",
        "/var",
        "/volumes",
    ];
    FORBIDDEN_EXACT.contains(&trimmed)
        || trimmed.starts_with("/etc/")
        || trimmed.starts_with("/private/etc/")
        || trimmed.starts_with("/proc/")
        || trimmed.starts_with("/sys/")
        || trimmed.starts_with("/dev/")
        || trimmed.starts_with("/system/")
}

/// Validates an external workspace or mintpy directory referenced by a manifest
/// JSON before granting read or open-dir access. Never allows `/`, system
/// directories, traversal, or symlink targets.
fn validate_managed_external_dir(raw: &str, allow_temp_for_test: bool) -> Option<PathBuf> {
    let checked = reject_traversal_or_relative("external_dir", raw).ok()?;
    let validated = validate_output_dir(&checked.to_string_lossy(), allow_temp_for_test).ok()?;
    let meta = fs::symlink_metadata(&validated).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let canon = fs::canonicalize(&validated).ok()?;
    if is_disallowed_root_or_system_dir(&canon) {
        return None;
    }
    Some(canon)
}

fn build_inspection(
    data_dir: &Path,
    ifg_state: &IfgManifestRuntimeState,
    mut manifest: InsarProjectManifest,
    allow_backfill: bool,
) -> InsarProjectInspection {
    let available_recipes = builtin_sop_recipes();
    let recipe = available_recipes
        .iter()
        .find(|r| r.recipe_id == manifest.active_recipe_id)
        .cloned()
        .unwrap_or_else(|| find_recipe(manifest.active_recipe_id));
    let mut effective_params = recipe_default_params(&recipe);
    for (k, v) in &manifest.param_overrides {
        effective_params.insert(k.clone(), v.clone());
    }
    let linked_stack = find_linked_stack(
        data_dir,
        ifg_state,
        manifest.linked_manifest_id.as_deref(),
        allow_backfill,
    );
    let assets = scan_project_assets(&manifest, linked_stack.as_ref());
    let qc_reports =
        aggregate_stage_qc_reports(&manifest, &recipe, &effective_params, linked_stack.as_ref());

    // Hydrate WebView-safe preview_png_data_url for historical runs (kept out of on-disk manifest).
    // Never trust an unconstrained forged `run.snapshot_dir` from manifest JSON:
    // previews must live strictly inside canonical `root_dir` or inside a
    // validated workspace/mintpy directory belonging to this run.
    let canon_root = fs::canonicalize(&manifest.root_dir).ok();
    for run in &mut manifest.runs {
        run.preview_png_data_url = run.preview_png_path.as_deref().and_then(|raw_path| {
            let png_path = reject_traversal_or_relative("preview_png_path", raw_path).ok()?;
            let canon_png = fs::canonicalize(&png_path).ok()?;

            let mut allowed_roots: Vec<PathBuf> = Vec::new();
            if let Some(ref cr) = canon_root {
                allowed_roots.push(cr.clone());
            }
            if let Some(ws_raw) = run.workspace_dir.as_deref() {
                if let Some(canon_ws) = validate_managed_external_dir(ws_raw, cfg!(test)) {
                    allowed_roots.push(canon_ws);
                }
            }
            if let Some(md_raw) = run.mintpy_dir.as_deref() {
                if let Some(canon_md) = validate_managed_external_dir(md_raw, cfg!(test)) {
                    allowed_roots.push(canon_md);
                }
            }
            if let Some(matched_root) = allowed_roots.iter().find(|r| canon_png.starts_with(r)) {
                encode_safe_png_data_url(&png_path, Some(matched_root))
            } else {
                None
            }
        });
    }

    InsarProjectInspection {
        manifest,
        recipe,
        available_recipes,
        assets,
        qc_reports,
        effective_params,
    }
}

pub fn list_projects(
    state: &InsarProjectRuntimeState,
    data_dir: &Path,
) -> Result<Vec<InsarProjectIndexEntry>, ShellError> {
    let index = {
        let _guard = state
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        load_index_unlocked(data_dir)?
    };
    let mut entries: Vec<InsarProjectIndexEntry> = index
        .entries
        .into_iter()
        .map(|e| {
            let exists_on_disk = fs::symlink_metadata(&e.root_dir)
                .map(|m| !m.file_type().is_symlink() && m.is_dir())
                .unwrap_or(false)
                && fs::symlink_metadata(
                    Path::new(&e.root_dir).join(INSAR_PROJECT_MANIFEST_FILENAME),
                )
                .map(|m| !m.file_type().is_symlink() && m.is_file())
                .unwrap_or(false);
            InsarProjectIndexEntry {
                project_id: e.project_id,
                name: e.name,
                root_dir: e.root_dir,
                updated_at: e.updated_at,
                exists_on_disk,
            }
        })
        .collect();
    entries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(entries)
}

pub fn create_project(
    state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &InsarProjectCreateRequest,
) -> Result<InsarProjectManifest, ShellError> {
    let name = req.name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_INPUT",
            "Project name must be non-empty and free of control characters.",
        ));
    }
    let raw_root = req.root_dir.trim();
    if raw_root.is_empty() || raw_root.chars().any(char::is_control) {
        return Err(shell_err(
            "INSAR_PROJECT_INVALID_INPUT",
            "Project root_dir must be non-empty and free of control characters.",
        ));
    }
    let linked_manifest_id =
        validate_optional_path_str("linked_manifest_id", req.linked_manifest_id.as_deref())?;
    let linked_mintpy_workspace_dir = validate_optional_abs_dir(
        "linked_mintpy_workspace_dir",
        req.linked_mintpy_workspace_dir.as_deref(),
    )?;

    let recipe_id = req
        .active_recipe_id
        .unwrap_or(InsarSopRecipeId::Sop03Hyp3MintpySbas);
    let recipe = find_recipe(recipe_id);
    let active_l2_engine = req.active_l2_engine.unwrap_or(recipe.default_l2_engine);
    validate_engine_allowed(&recipe, active_l2_engine)?;

    let checked_root = reject_traversal_or_relative("root_dir", raw_root)?;
    if let Ok(meta) = fs::symlink_metadata(&checked_root) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                "Refusing to create project inside a symlink or non-directory path.",
            ));
        }
    }
    let validated_root = validate_output_dir(raw_root, cfg!(test))?;
    // Never silently overwrite an existing project manifest!
    let existing_manifest = validated_root.join(INSAR_PROJECT_MANIFEST_FILENAME);
    if fs::symlink_metadata(&existing_manifest).is_ok() {
        return Err(shell_err(
            "INSAR_PROJECT_ALREADY_EXISTS",
            "A project.eostage.json already exists in this directory; use open_project to adopt it losslessly.",
        ));
    }
    fs::create_dir_all(&validated_root).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_CREATE_FAILED",
            &format!("Failed to create project root directory: {e}"),
        )
    })?;
    let canon_root = fs::canonicalize(&validated_root).map_err(|e| {
        shell_err(
            "INSAR_PROJECT_CREATE_FAILED",
            &format!("Failed to canonicalize project root directory: {e}"),
        )
    })?;
    // Non-destructively ensure the 4 canonical bucket directories exist.
    for &(_, dir_name, _) in BUCKET_SPECS {
        let bucket = canon_root.join(dir_name);
        if let Ok(meta) = fs::symlink_metadata(&bucket) {
            if meta.file_type().is_symlink() {
                return Err(shell_err(
                    "INSAR_PROJECT_UNSAFE_PATH",
                    &format!("Refusing to use symlinked bucket directory `{dir_name}`."),
                ));
            }
        }
        fs::create_dir_all(&bucket).map_err(|e| {
            shell_err(
                "INSAR_PROJECT_CREATE_FAILED",
                &format!("Failed to create bucket directory `{dir_name}`: {e}"),
            )
        })?;
    }

    let root_str = canon_root.to_string_lossy().into_owned();
    let now = now_rfc3339();
    let manifest = InsarProjectManifest {
        schema_version: INSAR_PROJECT_SCHEMA_VERSION,
        project_id: make_project_id(&root_str),
        name: name.to_owned(),
        root_dir: root_str,
        created_at: now.clone(),
        updated_at: now,
        active_recipe_id: recipe_id,
        active_l2_engine,
        linked_manifest_id,
        linked_mintpy_workspace_dir,
        local_burst_inputs: None,
        local_sbas_inputs: None,
        aoi_summary: req.aoi_summary.clone(),
        param_overrides: BTreeMap::new(),
        remote_compute_binding: None,
        runs: Vec::new(),
    };

    let _guard = state
        .io_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    save_manifest_to_root(&canon_root, &manifest)?;
    let mut index = load_index_unlocked(data_dir)?;
    upsert_index_entry(&mut index, &manifest);
    save_index_unlocked(data_dir, &index)?;
    Ok(manifest)
}

/// Links a validated remote SSH/SLURM pullback run into an existing InSAR project manifest.
#[allow(clippy::too_many_arguments)]
pub fn register_remote_pullback_run(
    state: &InsarProjectRuntimeState,
    data_dir: &Path,
    project_root: &Path,
    linked_manifest_id: &str,
    linked_mintpy_workspace_dir: Option<&str>,
    binding: RemoteComputeProjectBinding,
    run_entry: InsarProjectRunEntry,
    recipe_id: InsarSopRecipeId,
) -> Result<InsarProjectManifest, ShellError> {
    let _guard = state
        .io_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut manifest = load_manifest_from_root(project_root)?;
    let current_allows_remote = find_recipe(manifest.active_recipe_id)
        .allowed_l2_engines
        .iter()
        .any(|o| o.engine == InsarL2EngineKind::RemoteSshSlurm);
    if !current_allows_remote {
        let requested_allows_remote = find_recipe(recipe_id)
            .allowed_l2_engines
            .iter()
            .any(|o| o.engine == InsarL2EngineKind::RemoteSshSlurm);
        manifest.active_recipe_id = if requested_allows_remote {
            recipe_id
        } else {
            InsarSopRecipeId::Sop03Hyp3MintpySbas
        };
    }
    manifest.active_l2_engine = InsarL2EngineKind::RemoteSshSlurm;
    manifest.linked_manifest_id = Some(linked_manifest_id.to_owned());
    if let Some(ws) = linked_mintpy_workspace_dir {
        manifest.linked_mintpy_workspace_dir = Some(ws.to_owned());
    }
    manifest.remote_compute_binding = Some(binding);
    manifest.runs.retain(|r| r.run_id != run_entry.run_id);
    manifest.runs.push(run_entry);
    manifest.updated_at = now_rfc3339();
    save_manifest_to_root(project_root, &manifest)?;
    let mut index = load_index_unlocked(data_dir)?;
    upsert_index_entry(&mut index, &manifest);
    save_index_unlocked(data_dir, &index)?;
    Ok(manifest)
}

pub fn open_project(
    state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &InsarProjectOpenRequest,
) -> Result<InsarProjectManifest, ShellError> {
    let _guard = state
        .io_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root =
        resolve_target_root_unlocked(data_dir, req.project_id.as_deref(), req.root_dir.as_deref())?;
    let manifest = load_manifest_from_root(&root)?;
    let mut index = load_index_unlocked(data_dir)?;
    upsert_index_entry(&mut index, &manifest);
    save_index_unlocked(data_dir, &index)?;
    Ok(manifest)
}

pub fn inspect_project(
    state: &InsarProjectRuntimeState,
    ifg_state: &IfgManifestRuntimeState,
    data_dir: &Path,
    req: &InsarProjectInspectRequest,
) -> Result<InsarProjectInspection, ShellError> {
    let manifest = {
        let _guard = state
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = resolve_target_root_unlocked(
            data_dir,
            req.project_id.as_deref(),
            req.root_dir.as_deref(),
        )?;
        load_manifest_from_root(&root)?
    };
    Ok(build_inspection(data_dir, ifg_state, manifest, true))
}

/// Strictly zero-write inspection variant for read-only agent tools: never
/// triggers legacy HyP3 manifest backfill writes on disk.
pub fn inspect_project_readonly(
    state: &InsarProjectRuntimeState,
    ifg_state: &IfgManifestRuntimeState,
    data_dir: &Path,
    req: &InsarProjectInspectRequest,
) -> Result<InsarProjectInspection, ShellError> {
    let manifest = {
        let _guard = state
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = resolve_target_root_unlocked(
            data_dir,
            req.project_id.as_deref(),
            req.root_dir.as_deref(),
        )?;
        load_manifest_from_root(&root)?
    };
    Ok(build_inspection(data_dir, ifg_state, manifest, false))
}

pub fn update_project_recipe(
    state: &InsarProjectRuntimeState,
    ifg_state: &IfgManifestRuntimeState,
    data_dir: &Path,
    req: &InsarProjectUpdateRecipeRequest,
) -> Result<InsarProjectInspection, ShellError> {
    let manifest = {
        let _guard = state
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = resolve_target_root_unlocked(
            data_dir,
            req.project_id.as_deref(),
            req.root_dir.as_deref(),
        )?;
        let mut manifest = load_manifest_from_root(&root)?;

        let recipe_changed = req
            .active_recipe_id
            .is_some_and(|next_id| next_id != manifest.active_recipe_id);
        let next_recipe_id = req.active_recipe_id.unwrap_or(manifest.active_recipe_id);
        let recipe = find_recipe(next_recipe_id);

        let next_engine = if let Some(explicit_engine) = req.active_l2_engine {
            validate_engine_allowed(&recipe, explicit_engine)?;
            explicit_engine
        } else if recipe_changed {
            // Reset to the newly selected recipe's default engine so switching
            // SOP-01 (rust_local) back to SOP-03 never leaves rust_local sticky.
            recipe.default_l2_engine
        } else if recipe
            .allowed_l2_engines
            .iter()
            .any(|o| o.engine == manifest.active_l2_engine)
        {
            manifest.active_l2_engine
        } else {
            recipe.default_l2_engine
        };

        let raw_overrides = req
            .param_overrides
            .as_ref()
            .unwrap_or(&manifest.param_overrides);
        let normalized_overrides = normalize_param_overrides(&recipe, raw_overrides)?;

        if let Some(ref maybe_mid) = req.linked_manifest_id {
            manifest.linked_manifest_id =
                validate_optional_path_str("linked_manifest_id", maybe_mid.as_deref())?;
        }
        if let Some(ref maybe_ws) = req.linked_mintpy_workspace_dir {
            manifest.linked_mintpy_workspace_dir =
                validate_optional_abs_dir("linked_mintpy_workspace_dir", maybe_ws.as_deref())?;
        }
        if let Some(ref maybe_burst) = req.local_burst_inputs {
            manifest.local_burst_inputs = match maybe_burst {
                None => None,
                Some(inp) => Some(LocalBurstPairInputs {
                    master_tiff: validate_optional_path_str(
                        "local_burst_inputs.master_tiff",
                        inp.master_tiff.as_deref(),
                    )?,
                    master_xml: validate_optional_path_str(
                        "local_burst_inputs.master_xml",
                        inp.master_xml.as_deref(),
                    )?,
                    secondary_tiff: validate_optional_path_str(
                        "local_burst_inputs.secondary_tiff",
                        inp.secondary_tiff.as_deref(),
                    )?,
                    secondary_xml: validate_optional_path_str(
                        "local_burst_inputs.secondary_xml",
                        inp.secondary_xml.as_deref(),
                    )?,
                    dem_path: validate_optional_path_str(
                        "local_burst_inputs.dem_path",
                        inp.dem_path.as_deref(),
                    )?,
                    master_eof: validate_optional_path_str(
                        "local_burst_inputs.master_eof",
                        inp.master_eof.as_deref(),
                    )?,
                    secondary_eof: validate_optional_path_str(
                        "local_burst_inputs.secondary_eof",
                        inp.secondary_eof.as_deref(),
                    )?,
                    extra_burst_pairs: {
                        if inp.extra_burst_pairs.len() > 8 {
                            return Err(shell_err(
                                "INSAR_PROJECT_INVALID_PARAM",
                                &format!(
                                    "At most 8 adjacent extra burst pairs are supported (got {}).",
                                    inp.extra_burst_pairs.len()
                                ),
                            ));
                        }
                        let mut out = Vec::with_capacity(inp.extra_burst_pairs.len());
                        for (idx, p) in inp.extra_burst_pairs.iter().enumerate() {
                            let mt = validate_optional_path_str(
                                &format!("local_burst_inputs.extra_burst_pairs[{idx}].master_tiff"),
                                Some(p.master_tiff.as_str()),
                            )?
                            .unwrap_or_default();
                            let mx = validate_optional_path_str(
                                &format!("local_burst_inputs.extra_burst_pairs[{idx}].master_xml"),
                                Some(p.master_xml.as_str()),
                            )?
                            .unwrap_or_default();
                            let st = validate_optional_path_str(
                                &format!(
                                    "local_burst_inputs.extra_burst_pairs[{idx}].secondary_tiff"
                                ),
                                Some(p.secondary_tiff.as_str()),
                            )?
                            .unwrap_or_default();
                            let sx = validate_optional_path_str(
                                &format!(
                                    "local_burst_inputs.extra_burst_pairs[{idx}].secondary_xml"
                                ),
                                Some(p.secondary_xml.as_str()),
                            )?
                            .unwrap_or_default();
                            if mt.is_empty() || mx.is_empty() || st.is_empty() || sx.is_empty() {
                                return Err(shell_err(
                                    "INSAR_PROJECT_INVALID_PARAM",
                                    &format!(
                                        "Adjacent burst pair #{} must have all 4 file paths specified.",
                                        idx + 2
                                    ),
                                ));
                            }
                            out.push(BurstPairInputPaths {
                                master_tiff: mt,
                                master_xml: mx,
                                secondary_tiff: st,
                                secondary_xml: sx,
                            });
                        }
                        out
                    },
                    subswath_groups: {
                        if inp.subswath_groups.len() == 1 || inp.subswath_groups.len() > 3 {
                            return Err(shell_err(
                                "INSAR_PROJECT_INVALID_PARAM",
                                &format!(
                                    "subswath_groups must be empty or contain 2 to 3 distinct subswaths (IW1/IW2/IW3), got {}.",
                                    inp.subswath_groups.len()
                                ),
                            ));
                        }
                        let mut seen_sw = BTreeSet::new();
                        let mut groups_out = Vec::with_capacity(inp.subswath_groups.len());
                        for (gidx, grp) in inp.subswath_groups.iter().enumerate() {
                            let sw_name = grp.subswath.trim().to_ascii_uppercase();
                            if !matches!(sw_name.as_str(), "IW1" | "IW2" | "IW3") {
                                return Err(shell_err(
                                    "INSAR_PROJECT_INVALID_PARAM",
                                    &format!(
                                        "subswath_groups[{gidx}].subswath must be IW1, IW2, or IW3 (got '{}').",
                                        grp.subswath
                                    ),
                                ));
                            }
                            if !seen_sw.insert(sw_name.clone()) {
                                return Err(shell_err(
                                    "INSAR_PROJECT_INVALID_PARAM",
                                    &format!("Duplicate subswath group `{sw_name}`."),
                                ));
                            }
                            if grp.pairs.is_empty() || grp.pairs.len() > 9 {
                                return Err(shell_err(
                                    "INSAR_PROJECT_INVALID_PARAM",
                                    &format!(
                                        "Subswath `{sw_name}` must contain between 1 and 9 burst pairs (got {}).",
                                        grp.pairs.len()
                                    ),
                                ));
                            }
                            let mut pairs_out = Vec::with_capacity(grp.pairs.len());
                            for (pidx, p) in grp.pairs.iter().enumerate() {
                                let mt = validate_nested_subswath_path_str(
                                    &format!("local_burst_inputs.subswath_groups[{gidx}].pairs[{pidx}].master_tiff"),
                                    p.master_tiff.as_str(),
                                )?;
                                let mx = validate_nested_subswath_path_str(
                                    &format!("local_burst_inputs.subswath_groups[{gidx}].pairs[{pidx}].master_xml"),
                                    p.master_xml.as_str(),
                                )?;
                                let st = validate_nested_subswath_path_str(
                                    &format!("local_burst_inputs.subswath_groups[{gidx}].pairs[{pidx}].secondary_tiff"),
                                    p.secondary_tiff.as_str(),
                                )?;
                                let sx = validate_nested_subswath_path_str(
                                    &format!("local_burst_inputs.subswath_groups[{gidx}].pairs[{pidx}].secondary_xml"),
                                    p.secondary_xml.as_str(),
                                )?;
                                pairs_out.push(BurstPairInputPaths {
                                    master_tiff: mt,
                                    master_xml: mx,
                                    secondary_tiff: st,
                                    secondary_xml: sx,
                                });
                            }
                            groups_out.push(SubswathBurstGroup {
                                subswath: sw_name,
                                pairs: pairs_out,
                            });
                        }
                        groups_out.sort_by(|a, b| a.subswath.cmp(&b.subswath));
                        groups_out
                    },
                    esd_enabled: inp.esd_enabled,
                }),
            };
        }
        if let Some(ref maybe_sbas) = req.local_sbas_inputs {
            manifest.local_sbas_inputs = match maybe_sbas {
                None => None,
                Some(inp) => {
                    if inp.epochs.len() > 256 {
                        return Err(shell_err(
                            "INSAR_PROJECT_INVALID_PARAM",
                            &format!(
                                "At most 256 epochs are supported in a local SBAS stack (got {}).",
                                inp.epochs.len()
                            ),
                        ));
                    }
                    let multi_ep_count = inp
                        .epochs
                        .iter()
                        .filter(|e| !e.subswaths.is_empty())
                        .count();
                    if multi_ep_count > 0 && multi_ep_count != inp.epochs.len() {
                        return Err(shell_err(
                            "INSAR_PROJECT_INVALID_PARAM",
                            "Cannot mix single-subswath and multi-subswath epochs in local_sbas_inputs.",
                        ));
                    }
                    let mut validated_epochs = Vec::with_capacity(inp.epochs.len());
                    for (idx, ep) in inp.epochs.iter().enumerate() {
                        let eof = validate_optional_strict_path_str(
                            &format!("local_sbas_inputs.epochs[{idx}].eof_path"),
                            ep.eof_path.as_deref(),
                        )?;
                        let date = ep
                            .date
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        if !ep.subswaths.is_empty() {
                            if !(2..=3).contains(&ep.subswaths.len()) {
                                return Err(shell_err(
                                    "INSAR_PROJECT_INVALID_PARAM",
                                    &format!(
                                        "Epoch #{} multi-subswath SBAS requires 2 or 3 subswaths (IW1/IW2/IW3), got {}.",
                                        idx + 1,
                                        ep.subswaths.len()
                                    ),
                                ));
                            }
                            let mut seen_sw = BTreeSet::new();
                            let mut val_sw = Vec::with_capacity(ep.subswaths.len());
                            for (sidx, sw_in) in ep.subswaths.iter().enumerate() {
                                let sw_name = sw_in.subswath.trim().to_ascii_uppercase();
                                if !matches!(sw_name.as_str(), "IW1" | "IW2" | "IW3") {
                                    return Err(shell_err(
                                        "INSAR_PROJECT_INVALID_PARAM",
                                        &format!(
                                            "Epoch #{} unsupported subswath `{sw_name}`; expected IW1, IW2, or IW3.",
                                            idx + 1
                                        ),
                                    ));
                                }
                                if !seen_sw.insert(sw_name.clone()) {
                                    return Err(shell_err(
                                        "INSAR_PROJECT_INVALID_PARAM",
                                        &format!(
                                            "Epoch #{} duplicate subswath `{sw_name}`.",
                                            idx + 1
                                        ),
                                    ));
                                }
                                if !(1..=9).contains(&sw_in.bursts.len()) {
                                    return Err(shell_err(
                                        "INSAR_PROJECT_INVALID_PARAM",
                                        &format!(
                                            "Epoch #{} subswath `{sw_name}` must contain 1..=9 bursts.",
                                            idx + 1
                                        ),
                                    ));
                                }
                                let mut val_bursts = Vec::with_capacity(sw_in.bursts.len());
                                for (bidx, b) in sw_in.bursts.iter().enumerate() {
                                    let bt = validate_nested_subswath_path_str(
                                        &format!(
                                            "local_sbas_inputs.epochs[{idx}].subswaths[{sidx}].bursts[{bidx}].tiff_path"
                                        ),
                                        &b.tiff_path,
                                    )?;
                                    let bx = validate_nested_subswath_path_str(
                                        &format!(
                                            "local_sbas_inputs.epochs[{idx}].subswaths[{sidx}].bursts[{bidx}].xml_path"
                                        ),
                                        &b.xml_path,
                                    )?;
                                    let beof = validate_optional_strict_path_str(
                                        &format!(
                                            "local_sbas_inputs.epochs[{idx}].subswaths[{sidx}].bursts[{bidx}].eof_path"
                                        ),
                                        b.eof_path.as_deref(),
                                    )?;
                                    val_bursts.push(LocalSbasSubswathBurst {
                                        tiff_path: bt,
                                        xml_path: bx,
                                        eof_path: beof,
                                    });
                                }
                                val_sw.push(LocalSbasEpochSubswath {
                                    subswath: sw_name,
                                    bursts: val_bursts,
                                });
                            }
                            val_sw.sort_by(|a, b| a.subswath.cmp(&b.subswath));
                            let tiff = validate_optional_strict_path_str(
                                &format!("local_sbas_inputs.epochs[{idx}].tiff_path"),
                                Some(&ep.tiff_path),
                            )?
                            .unwrap_or_default();
                            let xml = validate_optional_strict_path_str(
                                &format!("local_sbas_inputs.epochs[{idx}].xml_path"),
                                Some(&ep.xml_path),
                            )?
                            .unwrap_or_default();
                            validated_epochs.push(LocalSbasEpochInput {
                                date,
                                tiff_path: tiff,
                                xml_path: xml,
                                eof_path: eof,
                                subswaths: val_sw,
                            });
                        } else {
                            let tiff = validate_optional_strict_path_str(
                                &format!("local_sbas_inputs.epochs[{idx}].tiff_path"),
                                Some(&ep.tiff_path),
                            )?
                            .unwrap_or_default();
                            let xml = validate_optional_strict_path_str(
                                &format!("local_sbas_inputs.epochs[{idx}].xml_path"),
                                Some(&ep.xml_path),
                            )?
                            .unwrap_or_default();
                            if tiff.is_empty() || xml.is_empty() {
                                return Err(shell_err(
                                    "INSAR_PROJECT_INVALID_PARAM",
                                    &format!(
                                        "Epoch #{} must specify both TIFF and XML paths.",
                                        idx + 1
                                    ),
                                ));
                            }
                            validated_epochs.push(LocalSbasEpochInput {
                                date,
                                tiff_path: tiff,
                                xml_path: xml,
                                eof_path: eof,
                                subswaths: Vec::new(),
                            });
                        }
                    }
                    let dem_path = validate_optional_strict_path_str(
                        "local_sbas_inputs.dem_path",
                        inp.dem_path.as_deref(),
                    )?;
                    canonical_sbas_merge_config(
                        inp.seam_blend_mode.as_deref(),
                        inp.seam_feather_half_width_px,
                    )?;
                    Some(LocalSbasStackInputs {
                        epochs: validated_epochs,
                        dem_path,
                        esd_enabled: inp.esd_enabled,
                        seam_blend_mode: inp.seam_blend_mode.clone(),
                        seam_feather_half_width_px: inp.seam_feather_half_width_px,
                    })
                }
            };
        }
        if let Some(ref maybe_aoi) = req.aoi_summary {
            manifest.aoi_summary = maybe_aoi.clone();
        }

        manifest.active_recipe_id = next_recipe_id;
        manifest.active_l2_engine = next_engine;
        manifest.param_overrides = normalized_overrides;
        manifest.updated_at = now_rfc3339();

        save_manifest_to_root(&root, &manifest)?;
        let mut index = load_index_unlocked(data_dir)?;
        upsert_index_entry(&mut index, &manifest);
        save_index_unlocked(data_dir, &index)?;
        manifest
    };
    Ok(build_inspection(data_dir, ifg_state, manifest, true))
}

/// Counts real interferogram pairs inside `input_root` (or `input_root/clipped`
/// when present) without conflating multiple GeoTIFF layers per pair into the
/// pair count.
///
/// 1. Prefer distinct immediate subdirectories (or flat stems) containing a
///    `*_unw_phase.tif` / `*_unw_phase.tiff` file (case-insensitive).
/// 2. If none match, fall back to distinct immediate subdirectories containing
///    at least one `.tif` / `.tiff` file (never raw total GeoTIFF file count).
/// 3. Return `None` when no pairs exist.
fn count_interferogram_pairs(input_root: &Path) -> Option<usize> {
    let effective_dir = if input_root.join("clipped").is_dir() {
        input_root.join("clipped")
    } else {
        input_root.to_path_buf()
    };
    let read_dir = fs::read_dir(&effective_dir).ok()?;

    let mut unw_pairs: BTreeSet<String> = BTreeSet::new();
    let mut tif_subdirs: BTreeSet<String> = BTreeSet::new();

    for entry in read_dir.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if name.starts_with('.') || name.starts_with("._") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }

        if meta.is_dir() {
            let Ok(children) = fs::read_dir(&path) else {
                continue;
            };
            let mut has_any_tif = false;
            let mut has_unw_phase = false;
            for child in children.flatten() {
                let cname_os = child.file_name();
                let Some(cname) = cname_os.to_str() else {
                    continue;
                };
                if cname.starts_with('.') || cname.starts_with("._") {
                    continue;
                }
                let Ok(cmeta) = fs::symlink_metadata(child.path()) else {
                    continue;
                };
                if cmeta.file_type().is_symlink() || !cmeta.is_file() {
                    continue;
                }
                let lower = cname.to_ascii_lowercase();
                if lower.ends_with("_unw_phase.tif")
                    || lower.ends_with("_unw_phase.tiff")
                    || lower.ends_with("_unw_phase_clip.tif")
                    || lower.ends_with("_unw_phase_clip.tiff")
                    || lower.ends_with("_unw_phase_clipped.tif")
                    || lower.ends_with("_unw_phase_clipped.tiff")
                {
                    has_unw_phase = true;
                    has_any_tif = true;
                    break;
                }
                if lower.ends_with(".tif") || lower.ends_with(".tiff") {
                    has_any_tif = true;
                }
            }
            if has_unw_phase {
                unw_pairs.insert(name.to_owned());
            }
            if has_any_tif {
                tif_subdirs.insert(name.to_owned());
            }
        } else if meta.is_file() {
            let lower = name.to_ascii_lowercase();
            if let Some(stem) = lower
                .strip_suffix("_unw_phase_clipped.tiff")
                .or_else(|| lower.strip_suffix("_unw_phase_clipped.tif"))
                .or_else(|| lower.strip_suffix("_unw_phase_clip.tiff"))
                .or_else(|| lower.strip_suffix("_unw_phase_clip.tif"))
                .or_else(|| lower.strip_suffix("_unw_phase.tiff"))
                .or_else(|| lower.strip_suffix("_unw_phase.tif"))
            {
                if !stem.is_empty() {
                    unw_pairs.insert(stem.to_owned());
                }
            }
        }
    }

    let count = if !unw_pairs.is_empty() {
        unw_pairs.len()
    } else {
        tif_subdirs.len()
    };
    if count > 0 {
        Some(count)
    } else {
        None
    }
}

pub fn record_project_run(
    state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &InsarProjectRecordRunRequest,
) -> Result<InsarProjectManifest, ShellError> {
    let safe_run_id = sanitize_run_segment(&req.run.run_id)?;
    let _guard = state
        .io_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root =
        resolve_target_root_unlocked(data_dir, req.project_id.as_deref(), req.root_dir.as_deref())?;
    let mut manifest = load_manifest_from_root(&root)?;

    let mut run = req.run.clone();
    run.run_id = safe_run_id.clone();
    // Codex R2-4: capture exact paired PNG bytes before stripping preview_png_data_url
    // so concurrent query_result writes to shared velocity_preview.png cannot poison snapshots.
    let incoming_preview_data_url = run.preview_png_data_url.take();
    // Never persist large base64 strings directly inside project.eostage.json.
    run.preview_png_data_url = None;

    // Resolve canonical mintpy_dir via Rust Path::join when workspace_dir is present.
    if run
        .mintpy_dir
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        if let Some(ws) = run
            .workspace_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let ws_path = Path::new(ws);
            if ws_path.is_absolute()
                && !ws_path
                    .components()
                    .any(|c| matches!(c, Component::ParentDir))
            {
                run.mintpy_dir = Some(ws_path.join("mintpy").to_string_lossy().into_owned());
            }
        }
    }

    // Backfill real pair_count from the validated workspace input dir if omitted.
    if run.metrics.pair_count.is_none() {
        if let Some(ws_raw) = run
            .workspace_dir
            .as_deref()
            .or(manifest.linked_mintpy_workspace_dir.as_deref())
        {
            if let Some(canon_ws) = validate_managed_external_dir(ws_raw, cfg!(test)) {
                let input_root = locate_effective_input_root(&canon_ws, &canon_ws);
                run.metrics.pair_count = count_interferogram_pairs(&input_root);
            }
        }
    }

    // Snapshot velocity_preview.png into 04_Inversion_Runs/<run_id>/ so later runs
    // clearing derived/ never destroy historical comparison previews.
    let mut snapshotted_from_data_url = false;
    if let Some(raw_url) = incoming_preview_data_url
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with("data:image/png;base64,"))
    {
        use base64::Engine as _;
        const PNG_MAGIC: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        let b64 = &raw_url["data:image/png;base64,".len()..];
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
            if bytes.len() >= PNG_MAGIC.len()
                && bytes.len() as u64 <= MAX_SNAPSHOT_PNG_BYTES
                && bytes[..PNG_MAGIC.len()] == PNG_MAGIC
            {
                let runs_dir = root.join("04_Inversion_Runs");
                let snap_dir = runs_dir.join(&safe_run_id);
                let runs_ok = fs::symlink_metadata(&runs_dir)
                    .map(|m| !m.file_type().is_symlink() && m.is_dir())
                    .unwrap_or(true);
                let snap_ok = fs::symlink_metadata(&snap_dir)
                    .map(|m| !m.file_type().is_symlink() && m.is_dir())
                    .unwrap_or(true);
                if runs_ok && snap_ok && fs::create_dir_all(&snap_dir).is_ok() {
                    let dest_png = snap_dir.join("velocity_preview.png");
                    let dest_ok = fs::symlink_metadata(&dest_png)
                        .map(|m| !m.file_type().is_symlink() && m.is_file())
                        .unwrap_or(true);
                    if dest_ok && fs::write(&dest_png, &bytes).is_ok() {
                        run.snapshot_dir = Some(snap_dir.to_string_lossy().into_owned());
                        run.preview_png_path = Some(dest_png.to_string_lossy().into_owned());
                        snapshotted_from_data_url = true;
                    }
                }
            }
        }
    }

    let preview_candidate = if snapshotted_from_data_url {
        None
    } else {
        run.preview_png_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                run.mintpy_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|md| Path::new(md).join("derived").join("velocity_preview.png"))
            })
    };

    if let Some(src_png) = preview_candidate {
        let mut allowed_src_roots: Vec<PathBuf> = Vec::new();
        if let Ok(canon_root) = fs::canonicalize(&root) {
            allowed_src_roots.push(canon_root);
        }
        if let Some(ws_raw) = run.workspace_dir.as_deref() {
            if let Some(canon_ws) = validate_managed_external_dir(ws_raw, cfg!(test)) {
                allowed_src_roots.push(canon_ws);
            }
        }
        if let Some(md_raw) = run.mintpy_dir.as_deref() {
            if let Some(canon_md) = validate_managed_external_dir(md_raw, cfg!(test)) {
                allowed_src_roots.push(canon_md);
            }
        }
        if let Some(linked_ws) = manifest.linked_mintpy_workspace_dir.as_deref() {
            if let Some(canon_ws) = validate_managed_external_dir(linked_ws, cfg!(test)) {
                allowed_src_roots.push(canon_ws);
            }
        }
        let src_allowed =
            reject_traversal_or_relative("preview_png_path", &src_png.to_string_lossy())
                .ok()
                .and_then(|p| fs::canonicalize(p).ok())
                .is_some_and(|canon_src| {
                    allowed_src_roots.iter().any(|r| canon_src.starts_with(r))
                });

        if src_allowed {
            if let Ok(meta) = fs::symlink_metadata(&src_png) {
                if !meta.file_type().is_symlink()
                    && meta.is_file()
                    && meta.len() <= MAX_SNAPSHOT_PNG_BYTES
                {
                    let runs_dir = root.join("04_Inversion_Runs");
                    let snap_dir = runs_dir.join(&safe_run_id);
                    let runs_ok = fs::symlink_metadata(&runs_dir)
                        .map(|m| !m.file_type().is_symlink() && m.is_dir())
                        .unwrap_or(true);
                    let snap_ok = fs::symlink_metadata(&snap_dir)
                        .map(|m| !m.file_type().is_symlink() && m.is_dir())
                        .unwrap_or(true);
                    if runs_ok && snap_ok && fs::create_dir_all(&snap_dir).is_ok() {
                        let dest_png = snap_dir.join("velocity_preview.png");
                        let dest_ok = fs::symlink_metadata(&dest_png)
                            .map(|m| !m.file_type().is_symlink() && m.is_file())
                            .unwrap_or(true);
                        if dest_ok && fs::copy(&src_png, &dest_png).is_ok() {
                            run.snapshot_dir = Some(snap_dir.to_string_lossy().into_owned());
                            run.preview_png_path = Some(dest_png.to_string_lossy().into_owned());
                        }
                    }
                }
            }
        }
    }

    manifest.runs.retain(|r| r.run_id != run.run_id);
    manifest.runs.push(run);
    manifest.updated_at = now_rfc3339();
    save_manifest_to_root(&root, &manifest)?;
    let mut index = load_index_unlocked(data_dir)?;
    upsert_index_entry(&mut index, &manifest);
    save_index_unlocked(data_dir, &index)?;
    Ok(manifest)
}

/// Opens a verified directory strictly confined to the project's canonical
/// root, its 4 standard buckets, its linked MintPy workspace, or recorded run
/// directories. When `target_path` refers to a managed file, opens its parent.
pub fn open_project_dir(
    state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &InsarProjectOpenDirRequest,
) -> Result<crate::hyp3::Hyp3OpenDirResult, ShellError> {
    let manifest = {
        let _guard = state
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = resolve_target_root_unlocked(data_dir, Some(&req.project_id), None)?;
        load_manifest_from_root(&root)?
    };

    let canon_root = fs::canonicalize(&manifest.root_dir).map_err(|_| {
        shell_err(
            "INSAR_PROJECT_NOT_FOUND",
            "Project root directory does not exist.",
        )
    })?;

    let mut allowed_roots = vec![canon_root.clone()];
    // External linked workspace / run workspace_dir / mintpy_dir must pass full
    // directory safety validation (no `/`, no system dirs, no symlinks).
    for raw_extra in [manifest.linked_mintpy_workspace_dir.as_deref()]
        .into_iter()
        .chain(
            manifest
                .runs
                .iter()
                .flat_map(|r| [r.workspace_dir.as_deref(), r.mintpy_dir.as_deref()]),
        )
        .flatten()
    {
        if let Some(canon) = validate_managed_external_dir(raw_extra, cfg!(test)) {
            allowed_roots.push(canon);
        }
    }
    // Forged `run.snapshot_dir` entries outside canonical project root are NEVER allowed.
    for raw_snap in manifest
        .runs
        .iter()
        .filter_map(|r| r.snapshot_dir.as_deref())
    {
        let trimmed = raw_snap.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(checked) = reject_traversal_or_relative("snapshot_dir", trimmed) {
            if let Ok(meta) = fs::symlink_metadata(&checked) {
                if !meta.file_type().is_symlink() && meta.is_dir() {
                    if let Ok(canon) = fs::canonicalize(&checked) {
                        if canon.starts_with(&canon_root) {
                            allowed_roots.push(canon);
                        }
                    }
                }
            }
        }
    }

    let dir_to_open = if let Some(raw_target) = req
        .target_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let candidate = reject_traversal_or_relative("target_path", raw_target)?;
        let meta = fs::symlink_metadata(&candidate).map_err(|_| {
            shell_err(
                "INSAR_PROJECT_NOT_FOUND",
                "Target path does not exist on disk.",
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                "Refusing to open symlink target path.",
            ));
        }
        let canon_target = fs::canonicalize(&candidate).map_err(|e| {
            shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                &format!("Failed to canonicalize target path: {e}"),
            )
        })?;
        if !allowed_roots.iter().any(|r| canon_target.starts_with(r)) {
            return Err(shell_err(
                "INSAR_PROJECT_UNSAFE_PATH",
                "Target path is outside the registered project boundary.",
            ));
        }
        if canon_target.is_file() {
            let parent = canon_target.parent().ok_or_else(|| {
                shell_err(
                    "INSAR_PROJECT_UNSAFE_PATH",
                    "Target file has no parent dir.",
                )
            })?;
            if !allowed_roots.iter().any(|r| parent.starts_with(r)) {
                return Err(shell_err(
                    "INSAR_PROJECT_UNSAFE_PATH",
                    "Parent directory escapes the registered project boundary.",
                ));
            }
            parent.to_path_buf()
        } else {
            canon_target
        }
    } else {
        canon_root
    };

    open_dir_with_os(&dir_to_open)?;
    Ok(crate::hyp3::Hyp3OpenDirResult {
        opened_dir: dir_to_open.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ifg_manifest::IfgManifestListResponse;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "eostage_insar_project_test_{}_{}_{}",
                std::process::id(),
                nanos,
                seq
            ));
            fs::create_dir_all(&dir).expect("create test tempdir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_temp_pair() -> (TestTempDir, PathBuf, PathBuf) {
        let tmp = TestTempDir::new();
        let app_data = tmp.path().join("app_data");
        let proj_root = tmp.path().join("my_project");
        fs::create_dir_all(&app_data).expect("create app_data");
        (tmp, app_data, proj_root)
    }

    #[test]
    fn builtin_recipes_expose_four_sops_with_honest_l2_support_and_mintpy_defaults() {
        let recipes = builtin_sop_recipes();
        assert_eq!(recipes.len(), 5);

        let sop1 = recipes
            .iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop01LocalDinsar)
            .unwrap();
        assert_eq!(sop1.default_l2_engine, InsarL2EngineKind::RustLocal);
        assert_eq!(
            sop1.engine_support_state,
            InsarEngineSupportState::Executable
        );
        assert_eq!(sop1.nodes.len(), 5);
        let sop1_unwrap = sop1
            .nodes
            .iter()
            .find(|n| n.node_id == "l2_local_unwrap")
            .unwrap();
        assert_eq!(
            sop1_unwrap.default_params.get("unwrap_coherence_threshold"),
            Some(&serde_json::json!(0.25))
        );
        assert!(sop1_unwrap.locked_params.is_empty());
        let sop1_geocode = sop1
            .nodes
            .iter()
            .find(|n| n.node_id == "l3_dinsar_geocode_qc")
            .unwrap();
        assert_eq!(
            sop1_geocode.default_params.get("geocode_enabled"),
            Some(&json_bool(true))
        );
        assert!(sop1_geocode.locked_params.is_empty());
        let sop1_coreg = sop1
            .nodes
            .iter()
            .find(|n| n.node_id == "l2_local_coreg_ifg")
            .unwrap();
        assert_eq!(
            sop1_coreg.default_params.get("multilook_range"),
            Some(&serde_json::json!(10))
        );
        assert_eq!(
            sop1_coreg.default_params.get("multilook_azimuth"),
            Some(&serde_json::json!(2))
        );
        assert_eq!(
            sop1_coreg.default_params.get("write_rslc"),
            Some(&json_bool(true))
        );

        let sop2 = recipes
            .iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop02LocalSbas)
            .unwrap();
        assert_eq!(sop2.default_l2_engine, InsarL2EngineKind::RustLocal);
        assert_eq!(
            sop2.engine_support_state,
            InsarEngineSupportState::Executable
        );
        assert_eq!(sop2.nodes.len(), 10);
        assert!(sop2.nodes.iter().any(|n| n.node_id == "l2_local_ifg_stack"));
        assert!(sop2.nodes.iter().any(|n| n.node_id == "load_data"));

        let sop3 = recipes
            .iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop03Hyp3MintpySbas)
            .unwrap();
        assert_eq!(sop3.default_l2_engine, InsarL2EngineKind::Hyp3Cloud);
        assert_eq!(
            sop3.engine_support_state,
            InsarEngineSupportState::Executable
        );
        assert!(
            !sop3
                .allowed_l2_engines
                .iter()
                .any(|o| o.engine == InsarL2EngineKind::RustLocal
                    || o.support_state == InsarEngineSupportState::PlannedL2),
            "SOP-03 must not expose stale PlannedL2 RustLocal option"
        );
        assert_eq!(sop3.nodes.len(), 10);
        let defs = recipe_default_params(sop3);
        assert_eq!(defs.get("network_coherence_based"), Some(&json_bool(true)));
        assert_eq!(defs.get("network_min_coherence"), Some(&json_f64(0.45)));
        assert_eq!(
            defs.get("network_keep_min_span_tree"),
            Some(&json_bool(true))
        );
        assert_eq!(defs.get("unwrap_error_method"), Some(&json_str("no")));
        assert_eq!(defs.get("tropo_method"), Some(&json_str("no")));
        assert_eq!(defs.get("inversion_weight_func"), Some(&json_str("var")));
        assert_eq!(defs.get("reference_lalo"), Some(&json_str("")));

        let sop4 = recipes
            .iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop04ExternalTimeseries)
            .unwrap();
        assert_eq!(sop4.default_l2_engine, InsarL2EngineKind::ExternalIngest);
        assert_eq!(
            sop4.engine_support_state,
            InsarEngineSupportState::Executable
        );
        assert_eq!(sop4.nodes.len(), 9);

        let sop5 = recipes
            .iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop05Hyp3Dinsar)
            .unwrap();
        assert_eq!(sop5.default_l2_engine, InsarL2EngineKind::Hyp3Cloud);
        assert_eq!(
            sop5.engine_support_state,
            InsarEngineSupportState::Executable
        );
        let sop5_node_ids: Vec<&str> = sop5.nodes.iter().map(|n| n.node_id.as_str()).collect();
        assert_eq!(
            sop5_node_ids,
            vec!["l1_pair_select", "l2_hyp3_single_pair", "l3_dinsar_map_qc"]
        );
    }

    #[test]
    fn create_list_open_project_scaffolds_buckets_and_preserves_existing_user_files() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();

        let existing_input = proj_root.join("01_Inputs").join("user_scene.txt");
        fs::create_dir_all(existing_input.parent().unwrap()).unwrap();
        fs::write(&existing_input, b"keep-me").unwrap();

        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Test Fault".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .expect("create project");

        assert_eq!(created.schema_version, 1);
        assert_eq!(fs::read(&existing_input).unwrap(), b"keep-me");
        for &(_, dir_name, _) in BUCKET_SPECS {
            assert!(proj_root.join(dir_name).is_dir());
        }
        assert!(proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME).is_file());

        let listed = list_projects(&state, &app_data).expect("list projects");
        assert_eq!(listed.len(), 1);
        assert!(listed[0].exists_on_disk);
        assert_eq!(listed[0].project_id, created.project_id);

        let reopened = open_project(
            &state,
            &app_data,
            &InsarProjectOpenRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .expect("reopen by id");
        assert_eq!(reopened, created);
    }

    #[cfg(unix)]
    #[test]
    fn create_and_inspect_reject_symlinks_and_skip_appledouble_sidecars() {
        use std::os::unix::fs::symlink;
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let outside = _tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.tif"), b"x").unwrap();

        let link_root = _tmp.path().join("link_proj");
        symlink(&outside, &link_root).unwrap();

        let state = InsarProjectRuntimeState::new();
        let err = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Symlink".to_owned(),
                root_dir: link_root.to_string_lossy().into_owned(),
                active_recipe_id: None,
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        );
        assert!(err.is_err());
        assert!(!outside.join(INSAR_PROJECT_MANIFEST_FILENAME).exists());

        // Real project skips AppleDouble sidecars and nested symlinks.
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Clean".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: None,
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        fs::write(proj_root.join("01_Inputs").join("._sidecar.tif"), b"junk").unwrap();
        symlink(&outside, proj_root.join("01_Inputs").join("linked_dir")).unwrap();
        fs::write(proj_root.join("01_Inputs").join("real_input.txt"), b"ok").unwrap();

        let ifg = IfgManifestRuntimeState::new();
        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let b0 = insp
            .assets
            .buckets
            .iter()
            .find(|b| b.bucket_key == "01_inputs")
            .unwrap();
        assert_eq!(b0.items.len(), 1);
        assert_eq!(b0.items[0].label, "real_input.txt");

        let b1 = insp
            .assets
            .buckets
            .iter()
            .find(|b| b.bucket_key == "02_rslc_pool")
            .unwrap();
        assert!(b1.items.is_empty());
        assert_eq!(b1.empty_reason.as_deref(), Some("no_local_rslc"));
    }

    #[test]
    fn update_recipe_strips_defaults_rejects_locked_params_and_propagates_stale_qc() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let ws = _tmp.path().join("ws");
        let mintpy_dir = ws.join("mintpy");
        let stages_dir = mintpy_dir.join(EOSTAGE_META_DIR).join(STAGES_SUBDIR);
        fs::create_dir_all(&stages_dir).unwrap();

        // Seed real v2 stage markers using default parameters.
        let defaults_cfg = InsarPipelineConfigParams::default();
        let load_fp = "aaaa1111bbbb2222".to_owned();
        let mut prev_fp = load_fp.clone();
        fs::write(
            stages_dir.join("load_data.done.json"),
            serde_json::json!({
                "schema_version": 2,
                "step": "load_data",
                "fingerprint": load_fp,
                "prev_fingerprint": "root",
                "duration_ms": 100,
                "completed_at": "2026-12-23T00:00:00Z"
            })
            .to_string(),
        )
        .unwrap();
        for step in &MINTPY_STAGE_ORDER[1..] {
            let fp = compute_stage_fingerprint_with_context(
                step,
                &prev_fp,
                &[],
                &[],
                &defaults_cfg,
                None,
                None,
            );
            fs::write(
                stages_dir.join(format!("{step}.done.json")),
                serde_json::json!({
                    "schema_version": 2,
                    "step": step,
                    "fingerprint": fp,
                    "prev_fingerprint": prev_fp,
                    "duration_ms": 50,
                    "completed_at": "2026-12-23T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
            prev_fp = fp;
        }
        fs::write(
            mintpy_dir.join(EOSTAGE_META_DIR).join(MODE_QUALITY_FILENAME),
            serde_json::json!({
                "contract_version": 2,
                "status": "RISK",
                "verdict_id": "vq_123",
                "base_mode": "no",
                "corrected_mode": "deramp",
                "reasons": [{"code": "STABLE_RMS_MEDIAN_WORSE", "severity": "RISK", "message": "Residual rose"}],
                "metrics": {"stable_rms": {"no_median_mm": 2.0, "corrected_median_mm": 3.5}}
            })
            .to_string(),
        )
        .unwrap();

        // Seed real expected output files so isomorphic cache checks confirm Cached/Pass.
        fs::create_dir_all(mintpy_dir.join("inputs")).unwrap();
        fs::write(mintpy_dir.join("inputs").join("ifgramStack.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries.h5"), b"ts").unwrap();
        fs::write(
            mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join("no_timeseries_source.h5"),
            b"no",
        )
        .unwrap();
        fs::write(mintpy_dir.join("timeseries_base.h5"), b"base").unwrap();
        fs::write(mintpy_dir.join(".eostage_pipeline_tropo"), b"no").unwrap();

        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "QC Test".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: Some(InsarL2EngineKind::Hyp3Cloud),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();

        // Locked param must be rejected cleanly.
        let locked_err = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                param_overrides: Some(BTreeMap::from([(s("input_format"), json_str("isce"))])),
                ..Default::default()
            },
        );
        assert!(locked_err.is_err());

        // Setting values equal to defaults stores zero overrides, and QC matches!
        let baseline = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                param_overrides: Some(BTreeMap::from([
                    (s("network_min_coherence"), json_f64(0.45)),
                    (s("tropo_method"), json_str("no")),
                ])),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(baseline.manifest.param_overrides.is_empty());
        let qc_map: BTreeMap<_, _> = baseline
            .qc_reports
            .iter()
            .map(|r| (r.node_id.as_str(), r))
            .collect();
        assert_eq!(qc_map["load_data"].status, StageQcStatus::Cached);
        assert_eq!(qc_map["modify_network"].status, StageQcStatus::Cached);
        assert!(!qc_map["modify_network"].stale_due_to_override);
        assert_eq!(qc_map["correct_troposphere"].status, StageQcStatus::Skipped);
        // RISK maps to Warn (only FAIL maps to Block).
        assert_eq!(qc_map["post_process"].status, StageQcStatus::Warn);

        // Overriding network_min_coherence invalidates modify_network and downstream, NOT load_data.
        let overridden = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id),
                param_overrides: Some(BTreeMap::from([(
                    s("network_min_coherence"),
                    json_f64(0.6),
                )])),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(overridden.manifest.param_overrides.len(), 1);
        let qc2: BTreeMap<_, _> = overridden
            .qc_reports
            .iter()
            .map(|r| (r.node_id.as_str(), r))
            .collect();
        assert_eq!(qc2["load_data"].status, StageQcStatus::Cached);
        assert!(!qc2["load_data"].stale_due_to_override);
        for step in [
            "modify_network",
            "reference_point",
            "correct_unwrap_error",
            "invert_network",
            "correct_troposphere",
            "post_process",
        ] {
            assert!(qc2[step].stale_due_to_override, "{step} should be stale");
            assert_eq!(
                qc2[step].status,
                StageQcStatus::Pending,
                "{step} should be pending"
            );
        }
    }

    #[test]
    fn record_run_preserves_none_metrics_and_planned_engine_reports_planned_qc() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Local Planned".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let qc_map: BTreeMap<_, _> = insp
            .qc_reports
            .iter()
            .map(|r| (r.node_id.as_str(), r.status))
            .collect();
        assert_eq!(qc_map["l1_rslc_select"], StageQcStatus::Pending);
        assert_eq!(qc_map["l1_dem_orbit"], StageQcStatus::Pending);
        assert_eq!(qc_map["l2_local_coreg_ifg"], StageQcStatus::Pending);
        assert_eq!(qc_map["l2_local_unwrap"], StageQcStatus::Pending);
        assert_eq!(qc_map["l3_dinsar_geocode_qc"], StageQcStatus::Pending);

        let updated = record_project_run(
            &state,
            &app_data,
            &InsarProjectRecordRunRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                run: InsarProjectRunEntry {
                    run_id: "run_001".to_owned(),
                    recipe_id: InsarSopRecipeId::Sop03Hyp3MintpySbas,
                    l2_engine: InsarL2EngineKind::Hyp3Cloud,
                    created_at: "2026-12-23T01:00:00Z".to_owned(),
                    finished_at: None,
                    final_state: "completed".to_owned(),
                    workspace_dir: None,
                    mintpy_dir: None,
                    snapshot_dir: None,
                    param_overrides_snapshot: BTreeMap::new(),
                    metrics: InsarRunMetricsSnapshot::default(),
                    mode_quality_status: None,
                    mode_quality_verdict_id: None,
                    preview_png_path: None,
                    preview_png_data_url: None,
                    map_overlay_png_path: None,
                    map_overlay_bounds_latlon: None,
                    timeseries_base_sha256: None,
                },
            },
        )
        .unwrap();
        assert_eq!(updated.runs.len(), 1);
        assert_eq!(updated.runs[0].metrics.min_mm_yr, None);
        assert_eq!(updated.runs[0].metrics.pair_count, None);

        // Sanity: list_manifests returns empty when no manifest file exists.
        let manifests: IfgManifestListResponse = ifg.list_manifests(&app_data).unwrap();
        assert!(manifests.stacks.is_empty());
    }

    #[test]
    fn r1_security_non_overwrite_clamping_and_preview_snapshots() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();

        // [Major-1] Reject relative and parent-traversal paths cleanly.
        assert!(open_project(
            &state,
            &app_data,
            &InsarProjectOpenRequest {
                project_id: None,
                root_dir: Some("relative/path".to_owned()),
            },
        )
        .is_err());
        assert!(open_project(
            &state,
            &app_data,
            &InsarProjectOpenRequest {
                project_id: None,
                root_dir: Some("/tmp/../etc".to_owned()),
            },
        )
        .is_err());

        // [Blocker-3] create_project refuses to overwrite existing project.eostage.json.
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Original".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let dup_err = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "OverwriteAttempt".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: None,
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap_err();
        assert_eq!(dup_err.code, "INSAR_PROJECT_ALREADY_EXISTS");

        // [Major-1] Forged manifest.root_dir is clamped back to canonical root.
        let manifest_path = proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME);
        let mut forged: InsarProjectManifest =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        forged.root_dir = "/tmp/forged_root".to_owned();
        fs::write(&manifest_path, serde_json::to_string(&forged).unwrap()).unwrap();
        let loaded = open_project(
            &state,
            &app_data,
            &InsarProjectOpenRequest {
                project_id: None,
                root_dir: Some(proj_root.to_string_lossy().into_owned()),
            },
        )
        .unwrap();
        assert_eq!(
            PathBuf::from(&loaded.root_dir),
            fs::canonicalize(&proj_root).unwrap()
        );

        // [Blocker-2] record_project_run snapshots preview PNG and inspect hydrates data URL.
        let ws = _tmp.path().join("ws_snap");
        let derived = ws.join("mintpy").join("derived");
        fs::create_dir_all(&derived).unwrap();
        let fake_png = b"\x89PNG\r\n\x1a\nfake";
        fs::write(derived.join("velocity_preview.png"), fake_png).unwrap();
        let saved = record_project_run(
            &state,
            &app_data,
            &InsarProjectRecordRunRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                run: InsarProjectRunEntry {
                    run_id: "run_snap_1".to_owned(),
                    recipe_id: InsarSopRecipeId::Sop03Hyp3MintpySbas,
                    l2_engine: InsarL2EngineKind::Hyp3Cloud,
                    created_at: "2026-12-23T01:00:00Z".to_owned(),
                    finished_at: Some("2026-12-23T01:01:00Z".to_owned()),
                    final_state: "completed".to_owned(),
                    workspace_dir: Some(ws.to_string_lossy().into_owned()),
                    mintpy_dir: None,
                    snapshot_dir: None,
                    param_overrides_snapshot: BTreeMap::new(),
                    metrics: InsarRunMetricsSnapshot::default(),
                    mode_quality_status: Some("PASS".to_owned()),
                    mode_quality_verdict_id: Some("vq_1".to_owned()),
                    preview_png_path: None,
                    preview_png_data_url: None,
                    map_overlay_png_path: None,
                    map_overlay_bounds_latlon: None,
                    timeseries_base_sha256: None,
                },
            },
        )
        .unwrap();
        let recorded = &saved.runs[0];
        assert!(recorded.mintpy_dir.is_some());
        assert!(recorded.snapshot_dir.is_some());
        assert!(recorded.preview_png_data_url.is_none());
        // Remove source derived PNG to prove snapshot survives cleanup.
        fs::remove_file(derived.join("velocity_preview.png")).unwrap();
        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        assert!(insp.manifest.runs[0]
            .preview_png_data_url
            .as_deref()
            .is_some_and(|u| u.starts_with("data:image/png;base64,")));

        // [Blocker-3] open_project_dir blocks escaping paths cleanly.
        let outside = _tmp.path().join("outside_escape");
        fs::create_dir_all(&outside).unwrap();
        let escape_err = open_project_dir(
            &state,
            &app_data,
            &InsarProjectOpenDirRequest {
                project_id: created.project_id,
                target_path: Some(outside.to_string_lossy().into_owned()),
            },
        )
        .unwrap_err();
        assert_eq!(escape_err.code, "INSAR_PROJECT_UNSAFE_PATH");
    }

    #[test]
    fn r1_unwrap_normalization_missing_outputs_and_failed_stage_block() {
        let p_plus = InsarPipelineConfigParams {
            unwrap_error_method: Some("bridging+phase_closure".to_owned()),
            ..Default::default()
        };
        let p_under = InsarPipelineConfigParams {
            unwrap_error_method: Some("bridging_phase_closure".to_owned()),
            ..Default::default()
        };
        assert_eq!(
            compute_stage_fingerprint_with_context(
                "correct_unwrap_error",
                "seed",
                &[],
                &[],
                &p_plus,
                None,
                None,
            ),
            compute_stage_fingerprint_with_context(
                "correct_unwrap_error",
                "seed",
                &[],
                &[],
                &p_under,
                None,
                None,
            )
        );

        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let ws = _tmp.path().join("ws_fail");
        let mintpy_dir = ws.join("mintpy");
        let stages_dir = mintpy_dir.join(EOSTAGE_META_DIR).join(STAGES_SUBDIR);
        fs::create_dir_all(&stages_dir).unwrap();

        // Missing ifgramStack.h5 prevents false Cached even with matching marker.
        let load_fp = "1111222233334444".to_owned();
        fs::write(
            stages_dir.join("load_data.done.json"),
            serde_json::json!({
                "schema_version": 2,
                "step": "load_data",
                "fingerprint": load_fp,
                "prev_fingerprint": "root",
                "duration_ms": 120,
                "completed_at": "2026-12-23T00:00:00Z"
            })
            .to_string(),
        )
        .unwrap();
        // Failed stage in run_status.json maps to Block with real error text.
        fs::write(
            mintpy_dir.join(EOSTAGE_META_DIR).join(RUN_STATUS_FILENAME),
            serde_json::json!({
                "run_id": "run_fail_1",
                "workspace_dir": ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "failed",
                "current_step": "modify_network",
                "stages": [],
                "cfg_path": mintpy_dir.join("smallbaselineApp.cfg").to_string_lossy(),
                "updated_at": "2026-12-23T00:00:00Z",
                "error": {"code": "INSAR_NET_EMPTY", "summary": "All pairs filtered", "actionable_fix": "Lower threshold"},
                "logs_tail": []
            })
            .to_string(),
        )
        .unwrap();
        // FAIL mode quality maps to Block.
        fs::write(
            mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join(MODE_QUALITY_FILENAME),
            serde_json::json!({
                "contract_version": 2,
                "status": "FAIL",
                "verdict_id": "vq_fail",
                "base_mode": "no",
                "corrected_mode": "pyaps",
                "reasons": [{"code": "SIGNAL_LOST", "severity": "FAIL", "message": "Signal lost"}]
            })
            .to_string(),
        )
        .unwrap();

        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "FailQC".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: Some(InsarL2EngineKind::Hyp3Cloud),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();
        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let qc: BTreeMap<_, _> = insp
            .qc_reports
            .iter()
            .map(|r| (r.node_id.as_str(), r))
            .collect();
        assert_eq!(qc["load_data"].status, StageQcStatus::Pending);
        assert_eq!(qc["modify_network"].status, StageQcStatus::Block);
        assert!(qc["modify_network"]
            .blocking_error
            .as_deref()
            .is_some_and(|e| e.contains("INSAR_NET_EMPTY")));
        assert_eq!(qc["post_process"].status, StageQcStatus::Block);
    }

    #[test]
    fn r2_rejects_forged_snapshot_dir_non_png_and_root_workspace() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();

        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "BoundaryR2".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: Some(InsarL2EngineKind::Hyp3Cloud),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        // External secret directory outside canon_root with a valid PNG and a non-PNG.
        let outside_dir = _tmp.path().join("outside_secret");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_png = outside_dir.join("secret.png");
        fs::write(&outside_png, b"\x89PNG\r\n\x1a\nsecret").unwrap();
        let outside_txt = outside_dir.join("secret.txt");
        fs::write(&outside_txt, b"NOT_A_PNG_SECRET").unwrap();

        // Non-PNG file inside canon_root masquerading as velocity_preview.png.
        let inside_snap = proj_root.join("04_Inversion_Runs").join("run_bad_png");
        fs::create_dir_all(&inside_snap).unwrap();
        let bad_png = inside_snap.join("velocity_preview.png");
        fs::write(&bad_png, b"NOT_A_REAL_PNG_HEADER").unwrap();

        // Forge manifest with external snapshot_dir, non-PNG inside root, and workspace_dir: "/".
        let manifest_path = proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME);
        let mut manifest: InsarProjectManifest =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest.runs.push(InsarProjectRunEntry {
            run_id: "run_forged_ext".to_owned(),
            recipe_id: InsarSopRecipeId::Sop03Hyp3MintpySbas,
            l2_engine: InsarL2EngineKind::Hyp3Cloud,
            created_at: "2026-12-23T01:00:00Z".to_owned(),
            finished_at: Some("2026-12-23T01:01:00Z".to_owned()),
            final_state: "completed".to_owned(),
            workspace_dir: Some("/".to_owned()),
            mintpy_dir: None,
            snapshot_dir: Some(outside_dir.to_string_lossy().into_owned()),
            param_overrides_snapshot: BTreeMap::new(),
            metrics: InsarRunMetricsSnapshot::default(),
            mode_quality_status: None,
            mode_quality_verdict_id: None,
            preview_png_path: Some(outside_png.to_string_lossy().into_owned()),
            preview_png_data_url: None,
            map_overlay_png_path: None,
            map_overlay_bounds_latlon: None,
            timeseries_base_sha256: None,
        });
        manifest.runs.push(InsarProjectRunEntry {
            run_id: "run_bad_png".to_owned(),
            recipe_id: InsarSopRecipeId::Sop03Hyp3MintpySbas,
            l2_engine: InsarL2EngineKind::Hyp3Cloud,
            created_at: "2026-12-23T01:02:00Z".to_owned(),
            finished_at: Some("2026-12-23T01:03:00Z".to_owned()),
            final_state: "completed".to_owned(),
            workspace_dir: None,
            mintpy_dir: None,
            snapshot_dir: Some(inside_snap.to_string_lossy().into_owned()),
            param_overrides_snapshot: BTreeMap::new(),
            metrics: InsarRunMetricsSnapshot::default(),
            mode_quality_status: None,
            mode_quality_verdict_id: None,
            preview_png_path: Some(bad_png.to_string_lossy().into_owned()),
            preview_png_data_url: None,
            map_overlay_png_path: None,
            map_overlay_bounds_latlon: None,
            timeseries_base_sha256: None,
        });
        fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();

        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let ext_run = insp
            .manifest
            .runs
            .iter()
            .find(|r| r.run_id == "run_forged_ext")
            .unwrap();
        assert_eq!(ext_run.preview_png_data_url, None);
        let bad_run = insp
            .manifest
            .runs
            .iter()
            .find(|r| r.run_id == "run_bad_png")
            .unwrap();
        assert_eq!(bad_run.preview_png_data_url, None);

        // open_project_dir must reject "/" and forged outside snapshot_dir.
        let root_err = open_project_dir(
            &state,
            &app_data,
            &InsarProjectOpenDirRequest {
                project_id: created.project_id.clone(),
                target_path: Some("/".to_owned()),
            },
        )
        .unwrap_err();
        assert_eq!(root_err.code, "INSAR_PROJECT_UNSAFE_PATH");

        let ext_err = open_project_dir(
            &state,
            &app_data,
            &InsarProjectOpenDirRequest {
                project_id: created.project_id,
                target_path: Some(outside_dir.to_string_lossy().into_owned()),
            },
        )
        .unwrap_err();
        assert_eq!(ext_err.code, "INSAR_PROJECT_UNSAFE_PATH");
    }

    #[test]
    fn desktop_audit_sop_serde_wire_ids_engine_reset_and_run_scan_dedup() {
        // [P0] Canonical wire format matches TS/as_str() and still parses legacy aliases.
        let cases = [
            (
                InsarSopRecipeId::Sop01LocalDinsar,
                "\"sop_01_local_dinsar\"",
                "\"sop01_local_dinsar\"",
            ),
            (
                InsarSopRecipeId::Sop02LocalSbas,
                "\"sop_02_local_sbas\"",
                "\"sop02_local_ipgs\"",
            ),
            (
                InsarSopRecipeId::Sop03Hyp3MintpySbas,
                "\"sop_03_hyp3_mintpy_sbas\"",
                "\"sop03_hyp3_mintpy_sbas\"",
            ),
            (
                InsarSopRecipeId::Sop04ExternalTimeseries,
                "\"sop_04_external_timeseries\"",
                "\"sop04_external_timeseries\"",
            ),
            (
                InsarSopRecipeId::Sop05Hyp3Dinsar,
                "\"sop_05_hyp3_dinsar\"",
                "\"sop05_hyp3_dinsar\"",
            ),
        ];
        for (variant, canonical_json, legacy_json) in cases {
            assert_eq!(serde_json::to_string(&variant).unwrap(), canonical_json);
            assert_eq!(
                serde_json::from_str::<InsarSopRecipeId>(canonical_json).unwrap(),
                variant
            );
            assert_eq!(
                serde_json::from_str::<InsarSopRecipeId>(legacy_json).unwrap(),
                variant
            );
            assert_eq!(canonical_json.trim_matches('"'), variant.as_str());
        }
        // Legacy snake_case alias must also deserialize cleanly to Sop02LocalSbas.
        assert_eq!(
            serde_json::from_str::<InsarSopRecipeId>("\"sop_02_local_ipgs\"").unwrap(),
            InsarSopRecipeId::Sop02LocalSbas
        );

        // [P1 #2] SOP-03 -> SOP-01 -> SOP-03 resets active_l2_engine back to hyp3_cloud.
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "EngineResetCase".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: Some(InsarL2EngineKind::Hyp3Cloud),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let switched_sop1 = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert_eq!(
            switched_sop1.manifest.active_l2_engine,
            InsarL2EngineKind::RustLocal
        );

        let switched_back = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert_eq!(
            switched_back.manifest.active_l2_engine,
            InsarL2EngineKind::Hyp3Cloud
        );

        // [P2 #6] Raw files inside 04_Inversion_Runs/<run_id>/ are not duplicated beside manifest.runs.
        let ws = _tmp.path().join("ws_dedup");
        let derived = ws.join("mintpy").join("derived");
        fs::create_dir_all(&derived).unwrap();
        fs::write(derived.join("velocity_preview.png"), b"\x89PNG\r\n\x1a\nok").unwrap();
        record_project_run(
            &state,
            &app_data,
            &InsarProjectRecordRunRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                run: InsarProjectRunEntry {
                    run_id: "run_dedup_1".to_owned(),
                    recipe_id: InsarSopRecipeId::Sop03Hyp3MintpySbas,
                    l2_engine: InsarL2EngineKind::Hyp3Cloud,
                    created_at: "2026-12-23T01:00:00Z".to_owned(),
                    finished_at: Some("2026-12-23T01:01:00Z".to_owned()),
                    final_state: "completed".to_owned(),
                    workspace_dir: Some(ws.to_string_lossy().into_owned()),
                    mintpy_dir: Some(ws.join("mintpy").to_string_lossy().into_owned()),
                    snapshot_dir: None,
                    param_overrides_snapshot: BTreeMap::new(),
                    metrics: InsarRunMetricsSnapshot::default(),
                    mode_quality_status: Some("PASS".to_owned()),
                    mode_quality_verdict_id: None,
                    preview_png_path: Some(
                        derived
                            .join("velocity_preview.png")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    preview_png_data_url: None,
                    map_overlay_png_path: None,
                    map_overlay_bounds_latlon: None,
                    timeseries_base_sha256: None,
                },
            },
        )
        .unwrap();
        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let runs_bucket = insp
            .assets
            .buckets
            .iter()
            .find(|b| b.bucket_key == "04_inversion_runs")
            .unwrap();
        assert_eq!(runs_bucket.items.len(), 1);
        assert_eq!(runs_bucket.items[0].asset_id, "run:run_dedup_1");
    }

    #[test]
    fn count_interferogram_pairs_counts_pairs_not_geotiff_layers() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ws = _tmp.path().join("ws_pairs");
        let clipped = ws.join("clipped");
        fs::create_dir_all(&clipped).unwrap();

        let suffixes = [
            "unw_phase.tif",
            "corr.tif",
            "conncomp.tif",
            "dem.tif",
            "lv_theta.tif",
            "lv_phi.tif",
            "water_mask.tif",
        ];
        for pair in [
            "20260101_20260113",
            "20260113_20260125",
            "20260125_20260206",
        ] {
            let pdir = clipped.join(pair);
            fs::create_dir_all(&pdir).unwrap();
            for suffix in suffixes {
                fs::write(pdir.join(format!("{pair}_{suffix}")), b"tif").unwrap();
            }
        }
        // 3 pairs * 7 GeoTIFFs = 21 files, must report Some(3).
        assert_eq!(count_interferogram_pairs(&ws), Some(3));
        assert_eq!(count_interferogram_pairs(&clipped), Some(3));

        // Fallback when no *_unw_phase files exist: count pair subdirs containing .tif/.tiff.
        let generic = _tmp.path().join("ws_generic");
        fs::create_dir_all(generic.join("p1")).unwrap();
        fs::create_dir_all(generic.join("p2")).unwrap();
        fs::write(generic.join("p1").join("phase.tif"), b"tif").unwrap();
        fs::write(generic.join("p1").join("coherence.tiff"), b"tif").unwrap();
        fs::write(generic.join("p2").join("phase.tif"), b"tif").unwrap();
        assert_eq!(count_interferogram_pairs(&generic), Some(2));

        // Empty directory returns None.
        let empty = _tmp.path().join("ws_empty");
        fs::create_dir_all(&empty).unwrap();
        assert_eq!(count_interferogram_pairs(&empty), None);

        // End-to-end record_project_run backfills pair_count = Some(3), never 21.
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "PairCountCase".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: Some(InsarL2EngineKind::Hyp3Cloud),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();
        let saved = record_project_run(
            &state,
            &app_data,
            &InsarProjectRecordRunRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                run: InsarProjectRunEntry {
                    run_id: "run_pairs_3".to_owned(),
                    recipe_id: InsarSopRecipeId::Sop03Hyp3MintpySbas,
                    l2_engine: InsarL2EngineKind::Hyp3Cloud,
                    created_at: "2026-12-23T01:00:00Z".to_owned(),
                    finished_at: Some("2026-12-23T01:01:00Z".to_owned()),
                    final_state: "completed".to_owned(),
                    workspace_dir: Some(ws.to_string_lossy().into_owned()),
                    mintpy_dir: None,
                    snapshot_dir: None,
                    param_overrides_snapshot: BTreeMap::new(),
                    metrics: InsarRunMetricsSnapshot::default(),
                    mode_quality_status: None,
                    mode_quality_verdict_id: None,
                    preview_png_path: None,
                    preview_png_data_url: None,
                    map_overlay_png_path: None,
                    map_overlay_bounds_latlon: None,
                    timeseries_base_sha256: None,
                },
            },
        )
        .unwrap();
        assert_eq!(saved.runs[0].metrics.pair_count, Some(3));
    }

    #[test]
    fn sop01_aggregates_burst_ifg_qc_and_safe_png_previews_with_honest_planned_downstream() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();

        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Tibet Burst".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        // Before binding inputs or running: 3 executable nodes Pending, 2 downstream Planned.
        let insp_empty = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let map0: BTreeMap<_, _> = insp_empty
            .qc_reports
            .iter()
            .map(|r| (r.node_id.as_str(), r.status))
            .collect();
        assert_eq!(map0["l1_rslc_select"], StageQcStatus::Pending);
        assert_eq!(map0["l1_dem_orbit"], StageQcStatus::Pending);
        assert_eq!(map0["l2_local_coreg_ifg"], StageQcStatus::Pending);
        assert_eq!(map0["l2_local_unwrap"], StageQcStatus::Pending);
        assert_eq!(map0["l3_dinsar_geocode_qc"], StageQcStatus::Pending);

        // Seed a valid burst_ifg_qc.json + minimal PNG previews inside 03_Ifg_Stacks/.
        let pair_dir = proj_root
            .join("03_Ifg_Stacks")
            .join("20261019_20261031_IW1_305203_VV");
        fs::create_dir_all(&pair_dir).unwrap();
        let minimal_png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        fs::write(pair_dir.join("wrapped_phase_preview.png"), minimal_png).unwrap();
        fs::write(pair_dir.join("coherence_preview.png"), minimal_png).unwrap();
        let qc = serde_json::json!({
            "schema_version": 1,
            "master_burst_id": "M_305203",
            "secondary_burst_id": "S_305203",
            "platform": "S1D",
            "subswath": "IW1",
            "polarization": "VV",
            "pass_direction": "Ascending",
            "master_date": "20261019",
            "secondary_date": "20261031",
            "radar_wavelength_m": 0.05546576,
            "multilook": [10, 2],
            "coherence_window": [10, 2],
            "output_shape": [746, 2131],
            "footprint_wgs84_bbox": [91.1, 33.4, 92.1, 33.8],
            "temporal_baseline_days": 12.0,
            "perp_baseline_m": -31.47,
            "parallel_baseline_m": -1.72,
            "master_orbit_source": "xml_annotation",
            "secondary_orbit_source": "xml_annotation",
            "dem_source": "external_geotiff",
            "dem_coverage_ratio": 0.0672,
            "mean_range_offset_px": 0.74,
            "mean_azimuth_offset_px": 0.07,
            "coreg_lut_max_residual_px": 3.7e-7,
            "warnings": ["PARTIAL_DEM_COVERAGE"],
            "valid_pixel_ratio": 0.9182,
            "mean_coherence": 0.5301,
            "median_coherence": 0.5514,
            "p90_coherence": 0.7838,
            "elapsed_ms_by_stage": {},
            "total_elapsed_ms": 7777,
            "artifacts": []
        });
        fs::write(pair_dir.join("burst_ifg_qc.json"), qc.to_string()).unwrap();

        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let qc_map: BTreeMap<_, _> = insp
            .qc_reports
            .iter()
            .map(|r| (r.node_id.as_str(), r))
            .collect();
        assert_eq!(qc_map["l1_rslc_select"].status, StageQcStatus::Pass);
        assert_eq!(qc_map["l1_dem_orbit"].status, StageQcStatus::Warn);
        assert_eq!(qc_map["l2_local_coreg_ifg"].status, StageQcStatus::Warn);
        assert_eq!(qc_map["l2_local_unwrap"].status, StageQcStatus::Pending);
        assert_eq!(
            qc_map["l3_dinsar_geocode_qc"].status,
            StageQcStatus::Pending
        );
        assert_eq!(qc_map["l2_local_coreg_ifg"].duration_ms, Some(7777));
        let wp_url = qc_map["l2_local_coreg_ifg"]
            .metrics
            .get("wrapped_phase_preview_data_url")
            .and_then(|v| v.as_str())
            .unwrap();
        assert!(wp_url.starts_with("data:image/png;base64,"));
        let coh_url = qc_map["l2_local_coreg_ifg"]
            .metrics
            .get("coherence_preview_data_url")
            .and_then(|v| v.as_str())
            .unwrap();
        assert!(coh_url.starts_with("data:image/png;base64,"));
    }

    #[cfg(unix)]
    #[test]
    fn sop01_burst_qc_scanner_rejects_symlinked_qc_json() {
        use std::os::unix::fs::symlink;
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Symlink QC".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let outside = _tmp.path().join("outside_qc.json");
        fs::write(&outside, b"{}").unwrap();
        let pair_dir = proj_root.join("03_Ifg_Stacks").join("sym_pair");
        fs::create_dir_all(&pair_dir).unwrap();
        symlink(&outside, pair_dir.join("burst_ifg_qc.json")).unwrap();

        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let coreg = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_coreg_ifg")
            .unwrap();
        assert_eq!(coreg.status, StageQcStatus::Pending);
    }

    #[test]
    fn sop01_marks_stale_on_param_override_or_input_change_and_hides_dot_signature() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Stale SOP01".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let pair_dir = proj_root
            .join("03_Ifg_Stacks")
            .join("20261019_20261031_IW1_305203_VV");
        fs::create_dir_all(&pair_dir).unwrap();
        let qc = serde_json::json!({
            "schema_version": 1,
            "master_burst_id": "M_305203",
            "secondary_burst_id": "S_305203",
            "platform": "S1D",
            "subswath": "IW1",
            "polarization": "VV",
            "pass_direction": "Ascending",
            "master_date": "20261019",
            "secondary_date": "20261031",
            "radar_wavelength_m": 0.05546576,
            "multilook": [10, 2],
            "coherence_window": [10, 2],
            "output_shape": [746, 2131],
            "footprint_wgs84_bbox": [91.1, 33.4, 92.1, 33.8],
            "temporal_baseline_days": 12.0,
            "perp_baseline_m": -31.47,
            "parallel_baseline_m": -1.72,
            "master_orbit_source": "xml_annotation",
            "secondary_orbit_source": "xml_annotation",
            "dem_source": "xml_geogrid_fallback",
            "dem_coverage_ratio": 0.0,
            "mean_range_offset_px": 0.74,
            "mean_azimuth_offset_px": 0.07,
            "coreg_lut_max_residual_px": 3.7e-7,
            "warnings": [],
            "valid_pixel_ratio": 0.92,
            "mean_coherence": 0.53,
            "median_coherence": 0.55,
            "p90_coherence": 0.78,
            "elapsed_ms_by_stage": {},
            "total_elapsed_ms": 5000,
            "artifacts": []
        });
        fs::write(pair_dir.join("burst_ifg_qc.json"), qc.to_string()).unwrap();
        let sig = LocalBurstRunSignature {
            master_tiff: "/tmp/m/3.tiff".to_owned(),
            master_xml: "/tmp/m/3.xml".to_owned(),
            secondary_tiff: "/tmp/s/3.tiff".to_owned(),
            secondary_xml: "/tmp/s/3.xml".to_owned(),
            dem_path: None,
            master_eof: None,
            secondary_eof: None,
            multilook_range: 10,
            multilook_azimuth: 2,
            write_rslc: true,
            goldstein_enabled: true,
            goldstein_alpha_mode: "adaptive".to_owned(),
            goldstein_alpha: 0.5,
            unwrap_method: Some("mcf".to_owned()),
            unwrap_coherence_threshold: 0.25,
            unwrap_min_component_pixels: 64,
            geocode_enabled: true,
            geocode_resolution_deg: insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG,
            extra_burst_pairs: Vec::new(),
            subswath_groups: Vec::new(),
            esd_enabled: true,
        };
        fs::write(
            pair_dir.join(L2_RUN_SIGNATURE_FILENAME),
            serde_json::to_vec(&sig).unwrap(),
        )
        .unwrap();

        // Bind matching inputs and defaults -> all fresh (stale == false) and dotfile hidden.
        let matching_inputs = LocalBurstPairInputs {
            master_tiff: Some("/tmp/m/3.tiff".to_owned()),
            master_xml: Some("/tmp/m/3.xml".to_owned()),
            secondary_tiff: Some("/tmp/s/3.tiff".to_owned()),
            secondary_xml: Some("/tmp/s/3.xml".to_owned()),
            dem_path: None,
            master_eof: None,
            secondary_eof: None,
            extra_burst_pairs: Vec::new(),
            subswath_groups: Vec::new(),
            esd_enabled: true,
        };
        let fresh = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::new()),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(matching_inputs.clone())),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let ifg_bucket = fresh
            .assets
            .buckets
            .iter()
            .find(|b| b.bucket_key == "03_ifg_stacks")
            .unwrap();
        assert!(
            !ifg_bucket
                .items
                .iter()
                .any(|it| it.label.contains(L2_RUN_SIGNATURE_FILENAME)),
            "hidden signature dotfile must not appear in Asset Explorer"
        );
        let qmap = |insp: &InsarProjectInspection| -> BTreeMap<String, bool> {
            insp.qc_reports
                .iter()
                .map(|r| (r.node_id.clone(), r.stale_due_to_override))
                .collect()
        };
        let m0 = qmap(&fresh);
        assert!(!m0["l1_rslc_select"]);
        assert!(!m0["l1_dem_orbit"]);
        assert!(!m0["l2_local_coreg_ifg"]);

        // Changing multilook_range -> only l2_local_coreg_ifg flips stale.
        let ml_changed = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "multilook_range".to_owned(),
                    serde_json::json!(20),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let m1 = qmap(&ml_changed);
        assert!(!m1["l1_rslc_select"]);
        assert!(!m1["l1_dem_orbit"]);
        assert!(m1["l2_local_coreg_ifg"]);

        // Toggling write_rslc -> l2_local_coreg_ifg stays stale even with default multilook.
        let rslc_changed = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "write_rslc".to_owned(),
                    serde_json::json!(false),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(qmap(&rslc_changed)["l2_local_coreg_ifg"]);

        // Adding DEM -> l1_dem_orbit and l2_local_coreg_ifg flip stale.
        let mut with_dem = matching_inputs.clone();
        with_dem.dem_path = Some("/tmp/dem/cop30.tif".to_owned());
        let dem_changed = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::new()),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(with_dem)),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let m3 = qmap(&dem_changed);
        assert!(!m3["l1_rslc_select"]);
        assert!(m3["l1_dem_orbit"]);
        assert!(m3["l2_local_coreg_ifg"]);

        // Changing master burst TIFF -> all 5 executable nodes flip stale.
        let mut new_pair = matching_inputs.clone();
        new_pair.master_tiff = Some("/tmp/m2/3.tiff".to_owned());
        let pair_changed = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::new()),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(new_pair)),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let m4 = qmap(&pair_changed);
        assert!(m4["l1_rslc_select"]);
        assert!(m4["l1_dem_orbit"]);
        assert!(m4["l2_local_coreg_ifg"]);
        assert!(m4["l2_local_unwrap"]);
        assert!(m4["l3_dinsar_geocode_qc"]);

        // Changing unwrap_coherence_threshold ONLY -> marks l2_local_unwrap & l3_dinsar_geocode_qc stale, NOT upstream.
        let unw_changed = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "unwrap_coherence_threshold".to_owned(),
                    serde_json::json!(0.4),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(matching_inputs.clone())),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let m5 = qmap(&unw_changed);
        assert!(!m5["l1_rslc_select"]);
        assert!(!m5["l1_dem_orbit"]);
        assert!(!m5["l2_local_coreg_ifg"]);
        assert!(m5["l2_local_unwrap"]);
        assert!(m5["l3_dinsar_geocode_qc"]);

        // Changing unwrap_method ONLY -> marks l2_local_unwrap & l3_dinsar_geocode_qc stale, NOT upstream.
        let unw_method_changed = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "unwrap_method".to_owned(),
                    serde_json::json!("quality_guided"),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(matching_inputs)),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let m5b = qmap(&unw_method_changed);
        assert!(!m5b["l1_rslc_select"]);
        assert!(!m5b["l1_dem_orbit"]);
        assert!(!m5b["l2_local_coreg_ifg"]);
        assert!(m5b["l2_local_unwrap"]);
        assert!(m5b["l3_dinsar_geocode_qc"]);

        // Rounded 6-decimal UI value 0.000278 must match default 1/3600 (0.000277777...) without false stale.
        let geo_rounded = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "geocode_resolution_deg".to_owned(),
                    serde_json::json!(0.000278),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            !qmap(&geo_rounded)["l3_dinsar_geocode_qc"],
            "0.000278 must match default 1/3600 within 1e-5 epsilon"
        );

        // Changing geocode_resolution_deg materially -> marks ONLY l3_dinsar_geocode_qc stale.
        let geo_changed = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "geocode_resolution_deg".to_owned(),
                    serde_json::json!(0.0005),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let m6 = qmap(&geo_changed);
        assert!(!m6["l1_rslc_select"]);
        assert!(!m6["l1_dem_orbit"]);
        assert!(!m6["l2_local_coreg_ifg"]);
        assert!(!m6["l2_local_unwrap"]);
        assert!(m6["l3_dinsar_geocode_qc"]);
    }

    #[test]
    fn sop01_multiburst_rejects_partial_or_excess_pairs_and_avoids_false_write_rslc_stale() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();

        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "MB Test".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let extra_pair = BurstPairInputPaths {
            master_tiff: "/tmp/m2.tiff".to_owned(),
            master_xml: "/tmp/m2.xml".to_owned(),
            secondary_tiff: "/tmp/s2.tiff".to_owned(),
            secondary_xml: "/tmp/s2.xml".to_owned(),
        };

        // 1) Half-filled extra burst pair must be rejected.
        let mut partial = extra_pair.clone();
        partial.secondary_xml = "".to_owned();
        let partial_res = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    master_tiff: Some("/tmp/m1.tiff".to_owned()),
                    master_xml: Some("/tmp/m1.xml".to_owned()),
                    secondary_tiff: Some("/tmp/s1.tiff".to_owned()),
                    secondary_xml: Some("/tmp/s1.xml".to_owned()),
                    dem_path: None,
                    master_eof: None,
                    secondary_eof: None,
                    extra_burst_pairs: vec![partial],
                    subswath_groups: Vec::new(),
                    esd_enabled: true,
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        );
        assert!(partial_res.is_err());

        // 2) > 8 extra burst pairs must be rejected.
        let excess_res = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    master_tiff: Some("/tmp/m1.tiff".to_owned()),
                    master_xml: Some("/tmp/m1.xml".to_owned()),
                    secondary_tiff: Some("/tmp/s1.tiff".to_owned()),
                    secondary_xml: Some("/tmp/s1.xml".to_owned()),
                    dem_path: None,
                    master_eof: None,
                    secondary_eof: None,
                    extra_burst_pairs: vec![extra_pair.clone(); 9],
                    subswath_groups: Vec::new(),
                    esd_enabled: true,
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        );
        assert!(excess_res.is_err());

        // 3) Valid multi-burst signature with write_rslc=false must NOT false-stale against default write_rslc=true.
        let pair_dir = proj_root.join("03_Ifg_Stacks").join("pair_nb2");
        fs::create_dir_all(&pair_dir).unwrap();
        let qc = serde_json::json!({
            "schema_version": 2,
            "master_burst_id": "M (2 bursts)",
            "secondary_burst_id": "S (2 bursts)",
            "platform": "S1A",
            "subswath": "IW2",
            "polarization": "VV",
            "pass_direction": "Descending",
            "master_date": "20250105",
            "secondary_date": "20250117",
            "radar_wavelength_m": 0.05546576,
            "multilook": [10, 2],
            "coherence_window": [10, 2],
            "output_shape": [100, 100],
            "footprint_wgs84_bbox": [87.0, 28.0, 88.0, 29.0],
            "temporal_baseline_days": 12.0,
            "perp_baseline_m": -25.0,
            "parallel_baseline_m": -3.0,
            "master_orbit_source": "esa_pod_eof",
            "secondary_orbit_source": "esa_pod_eof",
            "dem_source": "external_geotiff",
            "dem_coverage_ratio": 1.0,
            "mean_range_offset_px": 0.2,
            "mean_azimuth_offset_px": 0.05,
            "coreg_lut_max_residual_px": 1e-6,
            "warnings": [],
            "valid_pixel_ratio": 0.95,
            "mean_coherence": 0.72,
            "median_coherence": 0.74,
            "p90_coherence": 0.88,
            "goldstein_enabled": true,
            "goldstein_mean_alpha": 0.3,
            "elapsed_ms_by_stage": {},
            "total_elapsed_ms": 5000,
            "artifacts": []
        });
        fs::write(pair_dir.join("burst_ifg_qc.json"), qc.to_string()).unwrap();
        let sig = LocalBurstRunSignature {
            master_tiff: "/tmp/m1.tiff".to_owned(),
            master_xml: "/tmp/m1.xml".to_owned(),
            secondary_tiff: "/tmp/s1.tiff".to_owned(),
            secondary_xml: "/tmp/s1.xml".to_owned(),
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
            geocode_resolution_deg: insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG,
            extra_burst_pairs: vec![extra_pair.clone()],
            subswath_groups: Vec::new(),
            esd_enabled: true,
        };
        fs::write(
            pair_dir.join(L2_RUN_SIGNATURE_FILENAME),
            serde_json::to_vec(&sig).unwrap(),
        )
        .unwrap();

        let insp = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::new()),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    master_tiff: Some("/tmp/m1.tiff".to_owned()),
                    master_xml: Some("/tmp/m1.xml".to_owned()),
                    secondary_tiff: Some("/tmp/s1.tiff".to_owned()),
                    secondary_xml: Some("/tmp/s1.xml".to_owned()),
                    dem_path: None,
                    master_eof: None,
                    secondary_eof: None,
                    extra_burst_pairs: vec![extra_pair],
                    subswath_groups: Vec::new(),
                    esd_enabled: true,
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let coreg_qc = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_coreg_ifg")
            .unwrap();
        assert!(
            !coreg_qc.stale_due_to_override,
            "multi-burst run with write_rslc=false must stay non-stale"
        );
    }

    #[test]
    fn r1_legacy_unwrap_method_compat_and_fail_closed_override() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();

        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Legacy Unwrap Compat".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    master_tiff: Some("/tmp/m1.tiff".to_owned()),
                    master_xml: Some("/tmp/m1.xml".to_owned()),
                    secondary_tiff: Some("/tmp/s1.tiff".to_owned()),
                    secondary_xml: Some("/tmp/s1.xml".to_owned()),
                    dem_path: None,
                    master_eof: None,
                    secondary_eof: None,
                    extra_burst_pairs: Vec::new(),
                    subswath_groups: Vec::new(),
                    esd_enabled: true,
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        // Write a legacy burst_ifg_qc.json and .eostage_l2_run_signature.json WITHOUT unwrap_method,
        // and include MCF_FALLBACK_TO_QGFF to verify upstream l2_local_coreg_ifg filters it out.
        let pair_dir = proj_root.join("03_Ifg_Stacks").join("legacy_pair");
        fs::create_dir_all(&pair_dir).unwrap();
        let legacy_qc = r#"{
            "schema_version": 2,
            "master_burst_id": "M1",
            "secondary_burst_id": "S1",
            "platform": "S1A",
            "subswath": "IW2",
            "polarization": "VV",
            "pass_direction": "Ascending",
            "master_date": "20240101",
            "secondary_date": "20240113",
            "radar_wavelength_m": 0.05546576,
            "multilook": [10, 2],
            "coherence_window": [10, 2],
            "output_shape": [100, 100],
            "footprint_wgs84_bbox": [87.0, 28.0, 88.0, 29.0],
            "temporal_baseline_days": 12.0,
            "perp_baseline_m": -40.0,
            "parallel_baseline_m": 10.0,
            "master_orbit_source": "xml_annotation",
            "secondary_orbit_source": "xml_annotation",
            "dem_source": "xml_geogrid_fallback",
            "dem_coverage_ratio": 0.0,
            "mean_range_offset_px": 0.1,
            "mean_azimuth_offset_px": 0.02,
            "coreg_lut_max_residual_px": 1e-6,
            "warnings": ["MCF_FALLBACK_TO_QGFF"],
            "valid_pixel_ratio": 0.9,
            "mean_coherence": 0.65,
            "median_coherence": 0.7,
            "p90_coherence": 0.85,
            "goldstein_enabled": true,
            "goldstein_mean_alpha": 0.4,
            "unwrap_qc": {
                "unwrapper": "rust_quality_guided_flood_fill",
                "unwrapped_valid_ratio": 0.88,
                "residue_count": 10,
                "residue_density": 0.001,
                "connected_components": 1,
                "main_component_ratio": 0.88,
                "re_wrapped_rmse_rad": 1e-16,
                "reference_pixel": [10, 10],
                "reference_latlon": [28.5, 87.5],
                "los_min_mm": -10.0,
                "los_max_mm": 10.0,
                "los_mean_mm": 0.0,
                "los_p98_abs_mm": 8.0
            },
            "geocode_qc": null,
            "esd_qc": null,
            "elapsed_ms_by_stage": { "unwrap": 100 },
            "total_elapsed_ms": 500,
            "artifacts": []
        }"#;
        fs::write(pair_dir.join("burst_ifg_qc.json"), legacy_qc).unwrap();
        let legacy_sig = serde_json::json!({
            "master_tiff": "/tmp/m1.tiff",
            "master_xml": "/tmp/m1.xml",
            "secondary_tiff": "/tmp/s1.tiff",
            "secondary_xml": "/tmp/s1.xml",
            "dem_path": null,
            "master_eof": null,
            "secondary_eof": null,
            "multilook_range": 10,
            "multilook_azimuth": 2,
            "write_rslc": true,
            "goldstein_enabled": true,
            "goldstein_alpha_mode": "adaptive",
            "goldstein_alpha": 0.5,
            "unwrap_coherence_threshold": 0.25,
            "unwrap_min_component_pixels": 64,
            "geocode_enabled": true,
            "geocode_resolution_deg": insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG,
            "extra_burst_pairs": [],
            "esd_enabled": true
        });
        fs::write(
            pair_dir.join(L2_RUN_SIGNATURE_FILENAME),
            serde_json::to_vec(&legacy_sig).unwrap(),
        )
        .unwrap();

        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let coreg_qc = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_coreg_ifg")
            .unwrap();
        let unwrap_qc = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_unwrap")
            .unwrap();
        assert!(
            !unwrap_qc.stale_due_to_override,
            "untouched legacy project without unwrap_method must stay non-stale"
        );
        assert_eq!(
            unwrap_qc.metrics.get("unwrap_method"),
            Some(&serde_json::json!("quality_guided"))
        );
        assert!(
            !coreg_qc
                .warnings
                .iter()
                .any(|w| w == insar_burst_l2::MCF_FALLBACK_WARNING),
            "upstream l2_local_coreg_ifg must exclude MCF_FALLBACK_TO_QGFF"
        );
        assert!(unwrap_qc
            .warnings
            .iter()
            .any(|w| w == insar_burst_l2::MCF_FALLBACK_WARNING));

        // Explicit override to "mcf" marks legacy QGFF run stale.
        let mcf_override = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "unwrap_method".to_owned(),
                    serde_json::json!("mcf"),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let unwrap_after_mcf = mcf_override
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_unwrap")
            .unwrap();
        assert!(
            !unwrap_after_mcf.stale_due_to_override,
            "note: mcf equals default and is stripped from param_overrides"
        );

        let qgff_override = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "unwrap_method".to_owned(),
                    serde_json::json!("quality_guided"),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            !qgff_override
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l2_local_unwrap")
                .unwrap()
                .stale_due_to_override,
            "explicit quality_guided matches legacy QGFF run"
        );

        // Fail-closed validation in normalize_param_overrides rejects invalid unwrap_method strings.
        let bad = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "unwrap_method".to_owned(),
                    serde_json::json!("bogus_method"),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        );
        assert!(bad.is_err(), "invalid unwrap_method must fail closed");
    }

    #[test]
    fn sop02_sbas_signature_stale_cascades_across_dag() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "SOP-02 SBAS Test".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let stack_dir = proj_root.join("03_Ifg_Stacks").join("local_sbas_stack");
        fs::create_dir_all(&stack_dir).unwrap();
        let e1_tiff = _tmp.path().join("e1.tiff");
        let e1_xml = _tmp.path().join("e1.xml");
        let e2_tiff = _tmp.path().join("e2.tiff");
        let e2_xml = _tmp.path().join("e2.xml");
        let dem_file = _tmp.path().join("dem.tif");
        for p in [&e1_tiff, &e1_xml, &e2_tiff, &e2_xml, &dem_file] {
            fs::write(p, b"v1").unwrap();
        }
        let epochs = vec![
            LocalSbasEpochInput {
                date: Some("20201011".to_owned()),
                tiff_path: e1_tiff.to_string_lossy().into_owned(),
                xml_path: e1_xml.to_string_lossy().into_owned(),
                eof_path: None,
                subswaths: Vec::new(),
            },
            LocalSbasEpochInput {
                date: Some("20201104".to_owned()),
                tiff_path: e2_tiff.to_string_lossy().into_owned(),
                xml_path: e2_xml.to_string_lossy().into_owned(),
                eof_path: None,
                subswaths: Vec::new(),
            },
        ];
        let dem_str = dem_file.to_string_lossy().into_owned();
        let report = serde_json::json!({
            "schema_version": 1,
            "epoch_count": 2,
            "pair_count": 1,
            "completed_pairs": 1,
            "resumed_pairs": 0,
            "target_grid": {
                "west_deg": 98.27,
                "north_deg": 31.26,
                "width": 100,
                "height": 100,
                "resolution_deg": 0.0002777777777777778
            },
            "dem_source": "dem.tif",
            "pairs": [],
            "network": {
                "epochs": [],
                "pairs": [],
                "reference_epoch_index": 0,
                "connected_components": 1,
                "target_grid": {
                    "west_deg": 98.27,
                    "north_deg": 31.26,
                    "width": 100,
                    "height": 100,
                    "resolution_deg": 0.0002777777777777778
                },
                "dem_source": "dem.tif",
                "warnings": []
            },
            "total_elapsed_ms": 1234,
            "cancelled": false,
            "warnings": []
        });
        fs::write(
            stack_dir.join(insar_burst_l2::SBAS_STACK_QC_FILENAME),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        let legacy_sig = LocalSbasStackSignature {
            schema_version: 1,
            epochs: epochs.clone(),
            dem_path: Some(dem_str.clone()),
            max_temporal_baseline_days: 60.0,
            max_perp_baseline_m: 200.0,
            k_nearest: 3,
            unwrap_method: "mcf".to_owned(),
            coherence_threshold: 0.25,
            multilook_range: 10,
            multilook_azimuth: 2,
            input_file_revisions: BTreeMap::new(),
            subswaths: Vec::new(),
            subswath_file_revisions: BTreeMap::new(),
            effective_geocode_resolution_deg: None,
            esd_enabled: false,
            merge_config_json: String::new(),
        };
        fs::write(
            stack_dir.join(L2_SBAS_SIGNATURE_FILENAME),
            serde_json::to_vec_pretty(&legacy_sig).unwrap(),
        )
        .unwrap();
        // Legacy v1 signature with empty input_file_revisions MUST be flagged stale.
        let legacy_insp = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: Some(Some(LocalSbasStackInputs {
                    epochs: epochs.clone(),
                    dem_path: Some(dem_str.clone()),
                    esd_enabled: None,
                    seam_blend_mode: None,
                    seam_feather_half_width_px: None,
                })),
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            legacy_insp
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l1_rslc_pool")
                .unwrap()
                .stale_due_to_override,
            "legacy v1 empty input_file_revisions must be stale"
        );

        let mut revs = BTreeMap::new();
        for p in [&e1_tiff, &e1_xml, &e2_tiff, &e2_xml, &dem_file] {
            revs.insert(
                p.to_string_lossy().into_owned(),
                file_revision_token(p).unwrap(),
            );
        }
        let sig = LocalSbasStackSignature {
            schema_version: L2_SBAS_SIGNATURE_SCHEMA_VERSION,
            epochs: epochs.clone(),
            dem_path: Some(dem_str.clone()),
            max_temporal_baseline_days: 60.0,
            max_perp_baseline_m: 200.0,
            k_nearest: 3,
            unwrap_method: "mcf".to_owned(),
            coherence_threshold: 0.25,
            multilook_range: 10,
            multilook_azimuth: 2,
            input_file_revisions: revs,
            subswaths: Vec::new(),
            subswath_file_revisions: BTreeMap::new(),
            effective_geocode_resolution_deg: Some(0.0002777777777777778),
            esd_enabled: false,
            merge_config_json: String::new(),
        };
        fs::write(
            stack_dir.join(L2_SBAS_SIGNATURE_FILENAME),
            serde_json::to_vec_pretty(&sig).unwrap(),
        )
        .unwrap();

        // Matching inputs, revisions & defaults -> all SOP-02 local nodes fresh.
        let fresh = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        for nid in ["l1_rslc_pool", "l1_baseline_plan", "l2_local_ifg_stack"] {
            let r = fresh.qc_reports.iter().find(|r| r.node_id == nid).unwrap();
            assert!(!r.stale_due_to_override, "expected {nid} fresh");
        }

        // Changing unwrap_method -> l2_local_ifg_stack and downstream L3 load_data become stale.
        let stale_unwrap = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "unwrap_method".to_owned(),
                    json_str("quality_guided"),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            !stale_unwrap
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l1_rslc_pool")
                .unwrap()
                .stale_due_to_override
        );
        assert!(
            !stale_unwrap
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l1_baseline_plan")
                .unwrap()
                .stale_due_to_override
        );
        assert!(
            stale_unwrap
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l2_local_ifg_stack")
                .unwrap()
                .stale_due_to_override
        );
        assert!(
            stale_unwrap
                .qc_reports
                .iter()
                .find(|r| r.node_id == "load_data")
                .unwrap()
                .stale_due_to_override
        );

        // In-place DEM replacement (same path, new size/mtime) MUST mark SOP-02 stale.
        fs::write(&dem_file, b"v2_replaced_in_place").unwrap();
        let replaced_insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        assert!(
            replaced_insp
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l1_rslc_pool")
                .unwrap()
                .stale_due_to_override,
            "in-place DEM replacement must invalidate l1_rslc_pool"
        );

        // Changing DEM path -> cascades from l1_rslc_pool through l1_baseline_plan & l2_local_ifg_stack.
        let stale_dem = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: Some(Some(LocalSbasStackInputs {
                    epochs,
                    dem_path: Some("/dem_v2.tif".to_owned()),
                    esd_enabled: None,
                    seam_blend_mode: None,
                    seam_feather_half_width_px: None,
                })),
                aoi_summary: None,
            },
        )
        .unwrap();
        for nid in [
            "l1_rslc_pool",
            "l1_baseline_plan",
            "l2_local_ifg_stack",
            "load_data",
        ] {
            assert!(
                stale_dem
                    .qc_reports
                    .iter()
                    .find(|r| r.node_id == nid)
                    .unwrap()
                    .stale_due_to_override,
                "expected {nid} stale after DEM change"
            );
        }
    }

    #[test]
    fn sop02_multi_subswath_stale_flags_exact_match() {
        let (_tmp, app_data, root_dir) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "SOP02 MS".to_owned(),
                root_dir: root_dir.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let stack_dir = root_dir.join("03_Ifg_Stacks").join("local_sbas_stack");
        fs::create_dir_all(&stack_dir).unwrap();

        let mkf = |name: &str| {
            let p = _tmp.path().join(name);
            fs::write(&p, b"v1").unwrap();
            p
        };
        let e1_iw2_t = mkf("e1_iw2.tiff");
        let e1_iw2_x = mkf("e1_iw2.xml");
        let e1_iw3_t = mkf("e1_iw3.tiff");
        let e1_iw3_x = mkf("e1_iw3.xml");
        let e2_iw2_t = mkf("e2_iw2.tiff");
        let e2_iw2_x = mkf("e2_iw2.xml");
        let e2_iw3_t = mkf("e2_iw3.tiff");
        let e2_iw3_x = mkf("e2_iw3.xml");
        let dem_file = mkf("dem.tif");

        let epochs = vec![
            LocalSbasEpochInput {
                date: Some("20201011".to_owned()),
                tiff_path: String::new(),
                xml_path: String::new(),
                eof_path: None,
                subswaths: vec![
                    LocalSbasEpochSubswath {
                        subswath: "IW2".to_owned(),
                        bursts: vec![LocalSbasSubswathBurst {
                            tiff_path: e1_iw2_t.to_string_lossy().into_owned(),
                            xml_path: e1_iw2_x.to_string_lossy().into_owned(),
                            eof_path: None,
                        }],
                    },
                    LocalSbasEpochSubswath {
                        subswath: "IW3".to_owned(),
                        bursts: vec![LocalSbasSubswathBurst {
                            tiff_path: e1_iw3_t.to_string_lossy().into_owned(),
                            xml_path: e1_iw3_x.to_string_lossy().into_owned(),
                            eof_path: None,
                        }],
                    },
                ],
            },
            LocalSbasEpochInput {
                date: Some("20201104".to_owned()),
                tiff_path: String::new(),
                xml_path: String::new(),
                eof_path: None,
                subswaths: vec![
                    LocalSbasEpochSubswath {
                        subswath: "IW2".to_owned(),
                        bursts: vec![LocalSbasSubswathBurst {
                            tiff_path: e2_iw2_t.to_string_lossy().into_owned(),
                            xml_path: e2_iw2_x.to_string_lossy().into_owned(),
                            eof_path: None,
                        }],
                    },
                    LocalSbasEpochSubswath {
                        subswath: "IW3".to_owned(),
                        bursts: vec![LocalSbasSubswathBurst {
                            tiff_path: e2_iw3_t.to_string_lossy().into_owned(),
                            xml_path: e2_iw3_x.to_string_lossy().into_owned(),
                            eof_path: None,
                        }],
                    },
                ],
            },
        ];

        let mut sw_revs = BTreeMap::new();
        for p in [
            &e1_iw2_t, &e1_iw2_x, &e1_iw3_t, &e1_iw3_x, &e2_iw2_t, &e2_iw2_x, &e2_iw3_t, &e2_iw3_x,
        ] {
            sw_revs.insert(
                p.to_string_lossy().into_owned(),
                file_revision_token(p).unwrap(),
            );
        }
        let mut input_revs = BTreeMap::new();
        input_revs.insert(
            dem_file.to_string_lossy().into_owned(),
            file_revision_token(&dem_file).unwrap(),
        );
        let merge_cfg = canonical_sbas_merge_config(None, None).unwrap();
        let merge_json = serde_json::to_string(&merge_cfg).unwrap();

        let report = serde_json::json!({
            "schema_version": 1,
            "epoch_count": 2,
            "pair_count": 1,
            "completed_pairs": 1,
            "resumed_pairs": 0,
            "target_grid": {
                "west_deg": 98.27,
                "north_deg": 31.26,
                "width": 100,
                "height": 100,
                "resolution_deg": 0.00036
            },
            "dem_source": "dem.tif",
            "subswaths": ["IW2", "IW3"],
            "max_seam_residual_rad": 0.42,
            "low_overlap_warning_pairs": 1,
            "max_post_merge_rewrap_rmse_rad": 0.41,
            "pairs": [],
            "network": {
                "epochs": [],
                "pairs": [],
                "reference_epoch_index": 0,
                "connected_components": 1,
                "target_grid": {
                    "west_deg": 98.27,
                    "north_deg": 31.26,
                    "width": 100,
                    "height": 100,
                    "resolution_deg": 0.00036
                },
                "dem_source": "dem.tif",
                "subswaths": ["IW2", "IW3"],
                "effective_geocode_resolution_deg": 0.00036,
                "warnings": []
            },
            "total_elapsed_ms": 1234,
            "cancelled": false,
            "warnings": ["SBAS_STACK_SEAM_RESIDUAL_HIGH", "SBAS_STACK_LOW_OVERLAP_PAIRS", "SBAS_STACK_POST_MERGE_RMSE_HIGH"]
        });
        fs::write(
            stack_dir.join(insar_burst_l2::SBAS_STACK_QC_FILENAME),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();

        let sig = LocalSbasStackSignature {
            schema_version: L2_SBAS_SIGNATURE_SCHEMA_VERSION,
            epochs: epochs.clone(),
            dem_path: Some(dem_file.to_string_lossy().into_owned()),
            max_temporal_baseline_days: 60.0,
            max_perp_baseline_m: 200.0,
            k_nearest: 3,
            unwrap_method: "mcf".to_owned(),
            coherence_threshold: 0.25,
            multilook_range: 10,
            multilook_azimuth: 2,
            input_file_revisions: input_revs,
            subswaths: vec!["IW2".to_owned(), "IW3".to_owned()],
            subswath_file_revisions: sw_revs,
            effective_geocode_resolution_deg: Some(0.00036),
            esd_enabled: true,
            merge_config_json: merge_json,
        };
        fs::write(
            stack_dir.join(L2_SBAS_SIGNATURE_FILENAME),
            serde_json::to_vec_pretty(&sig).unwrap(),
        )
        .unwrap();

        // Exact match with default 0.00036° -> fresh (not stale) and QC metrics surfaced.
        let fresh = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: Some(Some(LocalSbasStackInputs {
                    epochs: epochs.clone(),
                    dem_path: Some(dem_file.to_string_lossy().into_owned()),
                    esd_enabled: Some(true),
                    seam_blend_mode: None,
                    seam_feather_half_width_px: None,
                })),
                aoi_summary: None,
            },
        )
        .unwrap();
        let stack_qc = fresh
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_ifg_stack")
            .unwrap();
        assert!(
            !stack_qc.stale_due_to_override,
            "matching multi-subswath run must be fresh"
        );
        assert_eq!(stack_qc.status, StageQcStatus::Warn);
        assert_eq!(
            stack_qc.metrics["subswaths"],
            serde_json::json!(["IW2", "IW3"])
        );
        assert_eq!(
            stack_qc.metrics["low_overlap_warning_pairs"],
            serde_json::json!(1)
        );

        // Changing seam_blend_mode -> stale.
        let stale_blend = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: Some(Some(LocalSbasStackInputs {
                    epochs: epochs.clone(),
                    dem_path: Some(dem_file.to_string_lossy().into_owned()),
                    esd_enabled: Some(true),
                    seam_blend_mode: Some("midline_hard_cut".to_owned()),
                    seam_feather_half_width_px: None,
                })),
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            stale_blend
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l2_local_ifg_stack")
                .unwrap()
                .stale_due_to_override
        );

        // Mutating one nested subswath XML -> stale even with original settings.
        fs::write(&e1_iw3_x, b"v2_mutated").unwrap();
        let stale_file = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: Some(Some(LocalSbasStackInputs {
                    epochs,
                    dem_path: Some(dem_file.to_string_lossy().into_owned()),
                    esd_enabled: Some(true),
                    seam_blend_mode: None,
                    seam_feather_half_width_px: None,
                })),
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            stale_file
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l2_local_ifg_stack")
                .unwrap()
                .stale_due_to_override
        );

        // R2-8: Refresh file revision in fixture signature so ONLY geocode_resolution_deg
        // (0.00036 vs 0.0003605) triggers staleness below!
        fs::write(&e1_iw3_x, b"v1").unwrap();
        let mut refreshed_sig = sig.clone();
        refreshed_sig.subswath_file_revisions.insert(
            e1_iw3_x.to_string_lossy().into_owned(),
            file_revision_token(&e1_iw3_x).unwrap(),
        );
        fs::write(
            stack_dir.join(L2_SBAS_SIGNATURE_FILENAME),
            serde_json::to_vec_pretty(&refreshed_sig).unwrap(),
        )
        .unwrap();
        let mut fine_override = BTreeMap::new();
        fine_override.insert(
            "geocode_resolution_deg".to_owned(),
            serde_json::json!(0.0003605),
        );
        let stale_res = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(fine_override),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            stale_res
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l2_local_ifg_stack")
                .unwrap()
                .stale_due_to_override,
            "0.00036 vs 0.0003605 must be flagged stale (1e-9 epsilon)"
        );

        // Strict path validation rejects relative/traversal DEM paths and mixed single/multi epochs.
        let bad_dem = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: Some(Some(LocalSbasStackInputs {
                    epochs: Vec::new(),
                    dem_path: Some("relative/dem.tif".to_owned()),
                    esd_enabled: None,
                    seam_blend_mode: None,
                    seam_feather_half_width_px: None,
                })),
                aoi_summary: None,
            },
        );
        assert!(bad_dem.is_err());

        let mixed = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: Some(Some(LocalSbasStackInputs {
                    epochs: vec![
                        LocalSbasEpochInput {
                            date: Some("20201011".to_owned()),
                            tiff_path: e1_iw2_t.to_string_lossy().into_owned(),
                            xml_path: e1_iw2_x.to_string_lossy().into_owned(),
                            eof_path: None,
                            subswaths: Vec::new(),
                        },
                        LocalSbasEpochInput {
                            date: Some("20201104".to_owned()),
                            tiff_path: String::new(),
                            xml_path: String::new(),
                            eof_path: None,
                            subswaths: vec![
                                LocalSbasEpochSubswath {
                                    subswath: "IW2".to_owned(),
                                    bursts: vec![LocalSbasSubswathBurst {
                                        tiff_path: e2_iw2_t.to_string_lossy().into_owned(),
                                        xml_path: e2_iw2_x.to_string_lossy().into_owned(),
                                        eof_path: None,
                                    }],
                                },
                                LocalSbasEpochSubswath {
                                    subswath: "IW3".to_owned(),
                                    bursts: vec![LocalSbasSubswathBurst {
                                        tiff_path: e2_iw3_t.to_string_lossy().into_owned(),
                                        xml_path: e2_iw3_x.to_string_lossy().into_owned(),
                                        eof_path: None,
                                    }],
                                },
                            ],
                        },
                    ],
                    dem_path: None,
                    esd_enabled: None,
                    seam_blend_mode: None,
                    seam_feather_half_width_px: None,
                })),
                aoi_summary: None,
            },
        );
        assert!(mixed.is_err());

        // R2-7: Control-character-only optional EOF/DEM paths MUST be rejected (not trimmed to None).
        for bad_ctrl in ["\n", "\t", "\r\n"] {
            let ctrl_dem = update_project_recipe(
                &state,
                &ifg,
                &app_data,
                &InsarProjectUpdateRecipeRequest {
                    project_id: Some(created.project_id.clone()),
                    root_dir: None,
                    active_recipe_id: None,
                    active_l2_engine: None,
                    param_overrides: None,
                    linked_manifest_id: None,
                    linked_mintpy_workspace_dir: None,
                    local_burst_inputs: None,
                    local_sbas_inputs: Some(Some(LocalSbasStackInputs {
                        epochs: Vec::new(),
                        dem_path: Some(bad_ctrl.to_owned()),
                        esd_enabled: None,
                        seam_blend_mode: None,
                        seam_feather_half_width_px: None,
                    })),
                    aoi_summary: None,
                },
            );
            assert!(
                ctrl_dem.is_err(),
                "expected error for dem_path={bad_ctrl:?}"
            );
        }

        // inputs == None must still compare sig.esd_enabled/merge_config_json against defaults!
        // R2-8: Base on refreshed_sig so file revisions match and ONLY esd_enabled differs.
        let mut non_default_sig = refreshed_sig;
        non_default_sig.esd_enabled = false;
        fs::write(
            stack_dir.join(L2_SBAS_SIGNATURE_FILENAME),
            serde_json::to_vec_pretty(&non_default_sig).unwrap(),
        )
        .unwrap();
        let stale_none = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::new()),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: Some(None),
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            stale_none
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l2_local_ifg_stack")
                .unwrap()
                .stale_due_to_override,
            "inputs==None must compare multi-subswath signature against defaults"
        );
    }

    #[test]
    fn sop02_l3_completed_run_status_shows_pass_not_pending_and_fresh_post_process() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let ws = _tmp.path().join("sbas_ws");
        let mintpy_dir = ws.join("mintpy");
        let meta_dir = mintpy_dir.join(EOSTAGE_META_DIR);
        let stages_dir = meta_dir.join(STAGES_SUBDIR);
        fs::create_dir_all(&stages_dir).unwrap();
        fs::create_dir_all(mintpy_dir.join("inputs")).unwrap();
        fs::write(mintpy_dir.join("inputs").join("ifgramStack.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("inputs").join("geometryGeo.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("maskConnComp.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries.h5"), b"h5").unwrap();
        fs::write(meta_dir.join("no_timeseries_source.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries_base.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join(".eostage_pipeline_tropo"), b"no").unwrap();
        fs::write(mintpy_dir.join("temporalCoherence.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("velocity.h5"), b"h5").unwrap();

        let pair_dir = ws.join("interferograms").join("20201011_20201104");
        fs::create_dir_all(&pair_dir).unwrap();
        let pair_tif = pair_dir.join(
            "S1AA_20201011T000000_20201104T000000_VVP024_INT40_G_ueF_0001_unw_phase_clip.tif",
        );
        fs::write(&pair_tif, b"tif_v1").unwrap();
        let pair_sigs = collect_relative_pair_signature(&locate_effective_input_root(&ws, &ws));
        let sop02_recipe = builtin_sop_recipes()
            .into_iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop02LocalSbas)
            .unwrap();
        let base_eff = recipe_default_params(&sop02_recipe);
        let base_cfg = params_from_effective_map(&base_eff);

        let mut stages_json = Vec::new();
        let mut prev_fp = "root".to_owned();
        for step in MINTPY_STAGE_ORDER {
            let fp = if *step == "load_data" {
                compute_stage_fingerprint_with_context(
                    step,
                    "root",
                    &pair_sigs,
                    &[],
                    &base_cfg,
                    None,
                    None,
                )
            } else {
                compute_stage_fingerprint_with_context(
                    step,
                    &prev_fp,
                    &[],
                    &[],
                    &base_cfg,
                    None,
                    None,
                )
            };
            prev_fp = fp.clone();
            fs::write(
                stages_dir.join(format!("{step}.done.json")),
                serde_json::json!({
                    "schema_version": 2,
                    "step": step,
                    "fingerprint": fp,
                    "prev_fingerprint": "root",
                    "duration_ms": 12345,
                    "completed_at": "2026-12-24T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
            let status_str = if *step == "correct_unwrap_error" {
                "skipped_disabled"
            } else {
                "completed"
            };
            stages_json.push(serde_json::json!({
                "step": step,
                "status": status_str,
                "fingerprint": fp,
                "duration_ms": 12345,
                "skipped_cached": false,
                "finished_at": "2026-12-24T00:01:00Z"
            }));
        }
        fs::write(
            meta_dir.join(RUN_STATUS_FILENAME),
            serde_json::json!({
                "run_id": "run_sbas_l3",
                "workspace_dir": ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "completed",
                "current_step": null,
                "stages": stages_json,
                "cfg_path": mintpy_dir.join("smallbaselineApp.cfg").to_string_lossy(),
                "timeseries_base_path": null,
                "timeseries_base_sha256": null,
                "peak_memory_bytes": null,
                "error": null,
                "logs_tail": [],
                "updated_at": "2026-12-24T00:01:00Z"
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            meta_dir.join(MODE_QUALITY_FILENAME),
            serde_json::json!({
                "schema_version": 2,
                "contract_version": 2,
                "status": "PASS",
                "base_mode": "no",
                "corrected_mode": "no",
                "mode": "no",
                "verdict_id": "v1",
                "metrics": {},
                "reasons": []
            })
            .to_string(),
        )
        .unwrap();

        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "xiongba-sbas-12ep".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();
        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let load = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "load_data")
            .unwrap();
        assert_eq!(load.status, StageQcStatus::Pass);
        assert!(!load.stale_due_to_override);
        let inv = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "invert_network")
            .unwrap();
        assert_eq!(inv.status, StageQcStatus::Pass);
        assert!(!inv.stale_due_to_override);
        let post = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "post_process")
            .unwrap();
        assert!(!post.stale_due_to_override);
        assert!(post.warnings.is_empty());

        // [R2-2] Touching sbas_stack_qc.json without modifying pair TIFFs must NOT falsely stale L3.
        let qc_file = proj_root
            .join("03_Ifg_Stacks")
            .join("local_sbas_stack")
            .join(insar_burst_l2::SBAS_STACK_QC_FILENAME);
        fs::create_dir_all(qc_file.parent().unwrap()).unwrap();
        fs::write(&qc_file, b"{}").unwrap();
        let after_qc_touch = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        assert!(
            !after_qc_touch
                .qc_reports
                .iter()
                .find(|r| r.node_id == "load_data")
                .unwrap()
                .stale_due_to_override,
            "unchanged pair TIFFs must keep load_data fresh even if sbas_stack_qc.json is newer"
        );

        // [R2-1] Rewriting a pair TIFF MUST invalidate load_data even when run_status matches old marker.
        fs::write(&pair_tif, b"tif_v2_rewritten").unwrap();
        let after_tif_rewrite = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        assert!(
            after_tif_rewrite
                .qc_reports
                .iter()
                .find(|r| r.node_id == "load_data")
                .unwrap()
                .stale_due_to_override,
            "rewritten pair TIFF must invalidate load_data despite matching run_status marker"
        );
        // Restore original pair bytes before testing tropo override isolation.
        fs::write(&pair_tif, b"tif_v1").unwrap();
        // Rebuild marker + run_status for load_data to verify tropo override isolation cleanly.
        let orig_pair_sigs =
            collect_relative_pair_signature(&locate_effective_input_root(&ws, &ws));
        let mut prev_fp2 = "root".to_owned();
        let mut stages_json2 = Vec::new();
        for step in MINTPY_STAGE_ORDER {
            let fp = if *step == "load_data" {
                compute_stage_fingerprint_with_context(
                    step,
                    "root",
                    &orig_pair_sigs,
                    &[],
                    &base_cfg,
                    None,
                    None,
                )
            } else {
                compute_stage_fingerprint_with_context(
                    step,
                    &prev_fp2,
                    &[],
                    &[],
                    &base_cfg,
                    None,
                    None,
                )
            };
            prev_fp2 = fp.clone();
            fs::write(
                stages_dir.join(format!("{step}.done.json")),
                serde_json::json!({
                    "schema_version": 2, "step": step, "fingerprint": fp,
                    "prev_fingerprint": "root", "duration_ms": 12345,
                    "completed_at": "2026-12-24T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
            let status_str = if *step == "correct_unwrap_error" {
                "skipped_disabled"
            } else {
                "completed"
            };
            stages_json2.push(serde_json::json!({
                "step": step, "status": status_str, "fingerprint": fp,
                "duration_ms": 12345, "skipped_cached": false,
                "finished_at": "2026-12-24T00:01:00Z"
            }));
        }
        fs::write(
            meta_dir.join(RUN_STATUS_FILENAME),
            serde_json::json!({
                "run_id": "run_sbas_l3",
                "workspace_dir": ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "completed",
                "current_step": null,
                "stages": stages_json2,
                "cfg_path": mintpy_dir.join("smallbaselineApp.cfg").to_string_lossy(),
                "timeseries_base_path": null,
                "timeseries_base_sha256": null,
                "peak_memory_bytes": null,
                "error": null,
                "logs_tail": [],
                "updated_at": "2026-12-24T00:01:00Z"
            })
            .to_string(),
        )
        .unwrap();

        // Overriding tropo_method in manifest MUST still invalidate correct_troposphere & post_process.
        let stale = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(BTreeMap::from([(
                    "tropo_method".to_owned(),
                    json_str("height_correlation"),
                )])),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert!(
            stale
                .qc_reports
                .iter()
                .find(|r| r.node_id == "correct_troposphere")
                .unwrap()
                .stale_due_to_override
        );
        assert!(
            stale
                .qc_reports
                .iter()
                .find(|r| r.node_id == "post_process")
                .unwrap()
                .stale_due_to_override
        );
    }

    #[test]
    fn sop02_missing_signature_is_stale_and_completed_tropo_is_not_skipped() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "sbas-audit-m2".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        // 1. Existing SBAS QC report WITHOUT .eostage_l2_sbas_signature.json MUST report stale.
        let stack_dir = proj_root.join("03_Ifg_Stacks").join("local_sbas_stack");
        fs::create_dir_all(&stack_dir).unwrap();
        let report = serde_json::json!({
            "schema_version": 1,
            "epoch_count": 2,
            "pair_count": 1,
            "completed_pairs": 1,
            "resumed_pairs": 0,
            "target_grid": {
                "west_deg": 98.27, "north_deg": 31.26,
                "width": 100, "height": 100, "resolution_deg": 0.0002777777777777778
            },
            "dem_source": "dem.tif",
            "pairs": [],
            "network": {
                "epochs": [], "pairs": [], "reference_epoch_index": 0, "connected_components": 1,
                "target_grid": {
                    "west_deg": 98.27, "north_deg": 31.26,
                    "width": 100, "height": 100, "resolution_deg": 0.0002777777777777778
                },
                "dem_source": "dem.tif", "warnings": []
            },
            "total_elapsed_ms": 100,
            "cancelled": false,
            "warnings": []
        });
        fs::write(
            stack_dir.join(insar_burst_l2::SBAS_STACK_QC_FILENAME),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        let insp_unsigned = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        assert!(
            insp_unsigned
                .qc_reports
                .iter()
                .find(|r| r.node_id == "l2_local_ifg_stack")
                .unwrap()
                .stale_due_to_override
        );

        // 2. When correct_troposphere ACTUALLY ran (status == "completed", e.g. height_correlation),
        //    it MUST report Pass, never Skipped even if manifest has no explicit tropo override.
        let ws = _tmp.path().join("tropo_ws");
        let mintpy_dir = ws.join("mintpy");
        let meta_dir = mintpy_dir.join(EOSTAGE_META_DIR);
        let stages_dir = meta_dir.join(STAGES_SUBDIR);
        fs::create_dir_all(&stages_dir).unwrap();
        fs::create_dir_all(mintpy_dir.join("inputs")).unwrap();
        fs::write(mintpy_dir.join("inputs").join("ifgramStack.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries.h5"), b"h5").unwrap();
        fs::write(meta_dir.join("no_timeseries_source.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries_base.h5"), b"h5").unwrap();
        fs::write(
            mintpy_dir.join(".eostage_pipeline_tropo"),
            b"height_correlation",
        )
        .unwrap();
        let sop02_recipe = builtin_sop_recipes()
            .into_iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop02LocalSbas)
            .unwrap();
        let base_cfg = params_from_effective_map(&recipe_default_params(&sop02_recipe));
        let mut stages_json = Vec::new();
        let mut prev_fp = "root".to_owned();
        for step in MINTPY_STAGE_ORDER {
            let fp = compute_stage_fingerprint_with_context(
                step,
                &prev_fp,
                &[],
                &[],
                &base_cfg,
                None,
                None,
            );
            prev_fp = fp.clone();
            fs::write(
                stages_dir.join(format!("{step}.done.json")),
                serde_json::json!({
                    "schema_version": 2, "step": step, "fingerprint": fp,
                    "prev_fingerprint": "root", "duration_ms": 3100,
                    "completed_at": "2026-12-24T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
            stages_json.push(serde_json::json!({
                "step": step, "status": "completed", "fingerprint": fp,
                "duration_ms": 3100, "skipped_cached": false,
                "finished_at": "2026-12-24T00:01:00Z"
            }));
        }
        fs::write(
            meta_dir.join(RUN_STATUS_FILENAME),
            serde_json::json!({
                "run_id": "run_tropo",
                "workspace_dir": ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "completed",
                "current_step": null,
                "stages": stages_json,
                "cfg_path": mintpy_dir.join("smallbaselineApp.cfg").to_string_lossy(),
                "timeseries_base_path": null,
                "timeseries_base_sha256": null,
                "peak_memory_bytes": null,
                "error": null,
                "logs_tail": [],
                "updated_at": "2026-12-24T00:01:00Z"
            })
            .to_string(),
        )
        .unwrap();
        // Make stack signature valid and older than the L3 run so L3 is evaluated cleanly.
        let sig = LocalSbasStackSignature {
            schema_version: L2_SBAS_SIGNATURE_SCHEMA_VERSION,
            epochs: Vec::new(),
            dem_path: None,
            max_temporal_baseline_days: 60.0,
            max_perp_baseline_m: 200.0,
            k_nearest: 3,
            unwrap_method: "mcf".to_owned(),
            coherence_threshold: 0.25,
            multilook_range: 10,
            multilook_azimuth: 2,
            input_file_revisions: BTreeMap::new(),
            subswaths: Vec::new(),
            subswath_file_revisions: BTreeMap::new(),
            effective_geocode_resolution_deg: None,
            esd_enabled: false,
            merge_config_json: String::new(),
        };
        fs::write(
            stack_dir.join(L2_SBAS_SIGNATURE_FILENAME),
            serde_json::to_vec_pretty(&sig).unwrap(),
        )
        .unwrap();
        let updated = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(Some(ws.to_string_lossy().into_owned())),
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let tropo = updated
            .qc_reports
            .iter()
            .find(|r| r.node_id == "correct_troposphere")
            .unwrap();
        assert_eq!(tropo.status, StageQcStatus::Pass);
        assert!(!tropo.stale_due_to_override);

        // [R2-1] Warm-cache skipped_cached on correct_troposphere with matching marker MUST report Cached.
        let mut stages_cached = stages_json.clone();
        for item in &mut stages_cached {
            if item["step"] == "correct_troposphere" {
                item["status"] = serde_json::json!("skipped_cached");
                item["skipped_cached"] = serde_json::json!(true);
            }
        }
        fs::write(
            meta_dir.join(RUN_STATUS_FILENAME),
            serde_json::json!({
                "run_id": "run_tropo_cached",
                "workspace_dir": ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "completed",
                "current_step": null,
                "stages": stages_cached,
                "cfg_path": mintpy_dir.join("smallbaselineApp.cfg").to_string_lossy(),
                "timeseries_base_path": null,
                "timeseries_base_sha256": null,
                "peak_memory_bytes": null,
                "error": null,
                "logs_tail": [],
                "updated_at": "2026-12-24T00:02:00Z"
            })
            .to_string(),
        )
        .unwrap();
        let insp_cached = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(updated.manifest.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let tropo_cached = insp_cached
            .qc_reports
            .iter()
            .find(|r| r.node_id == "correct_troposphere")
            .unwrap();
        assert_eq!(tropo_cached.status, StageQcStatus::Cached);
        assert!(!tropo_cached.stale_due_to_override);
    }

    #[test]
    fn sop03_rejects_removed_stale_planned_rust_local_and_sop05_reports_dinsar_qc() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let err = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "sop03-rust-local".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop03Hyp3MintpySbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap_err();
        assert_eq!(err.code, "INSAR_PROJECT_ENGINE_NOT_ALLOWED");

        // First-class SOP-05 HyP3 single-pair D-InSAR recipe uses 3 lean nodes and
        // transitions from Pending -> Pass once dinsar_pair_manifest.json is present.
        let dinsar_ws = _tmp.path().join("dinsar_ws");
        fs::create_dir_all(&dinsar_ws).unwrap();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "dingri-dinsar".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop05Hyp3Dinsar),
                active_l2_engine: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(dinsar_ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();
        assert_eq!(created.active_recipe_id, InsarSopRecipeId::Sop05Hyp3Dinsar);
        assert_eq!(created.active_l2_engine, InsarL2EngineKind::Hyp3Cloud);

        let pending_insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        assert_eq!(pending_insp.qc_reports.len(), 3);
        for r in &pending_insp.qc_reports {
            assert_eq!(r.status, StageQcStatus::Pending);
        }

        fs::write(
            dinsar_ws.join(crate::insar_dinsar::DINSAR_MANIFEST_FILENAME),
            serde_json::to_vec_pretty(&serde_json::json!({
                "pair_id": "S1AA_20250101T001100_20250113T001100",
                "source_kind": "hyp3_dinsar",
                "reference_date": "2025-01-01",
                "secondary_date": "2025-01-13",
                "stats": {
                    "median_coherence": 0.78,
                    "valid_ratio": 0.72,
                    "display_vabs_mm": 420.0
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let ready_insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        for r in &ready_insp.qc_reports {
            assert_eq!(
                r.status,
                StageQcStatus::Pass,
                "SOP-05 node {} must be Pass when manifest is present",
                r.node_id
            );
        }
    }

    #[test]
    fn custom_cfg_completed_and_cached_runs_match_executor_fingerprints() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let ws = _tmp.path().join("custom_cfg_ws");
        let mintpy_dir = ws.join("mintpy");
        let meta_dir = mintpy_dir.join(EOSTAGE_META_DIR);
        let stages_dir = meta_dir.join(STAGES_SUBDIR);
        fs::create_dir_all(&stages_dir).unwrap();
        fs::create_dir_all(mintpy_dir.join("inputs")).unwrap();
        fs::write(mintpy_dir.join("inputs").join("ifgramStack.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries.h5"), b"h5").unwrap();
        fs::write(meta_dir.join("no_timeseries_source.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries_base.h5"), b"h5").unwrap();
        fs::write(
            mintpy_dir.join(".eostage_pipeline_tropo"),
            b"height_correlation",
        )
        .unwrap();
        let pair_dir = ws.join("interferograms").join("20201011_20201104");
        fs::create_dir_all(&pair_dir).unwrap();
        fs::write(
            pair_dir.join(
                "S1AA_20201011T000000_20201104T000000_VVP024_INT40_G_ueF_0001_unw_phase_clip.tif",
            ),
            b"tif_custom",
        )
        .unwrap();
        let custom_cfg_text = "mintpy.troposphericDelay.method = height_correlation\n";
        fs::write(mintpy_dir.join("smallbaselineApp.cfg"), custom_cfg_text).unwrap();
        let (cfg_hash, cfg_tropo) =
            crate::insar_mintpy::compute_custom_cfg_context(custom_cfg_text);
        let pair_sigs = collect_relative_pair_signature(&locate_effective_input_root(&ws, &ws));
        let sop02_recipe = builtin_sop_recipes()
            .into_iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop02LocalSbas)
            .unwrap();
        let base_cfg = params_from_effective_map(&recipe_default_params(&sop02_recipe));
        let mut prev_fp = "root".to_owned();
        let mut stages_json = Vec::new();
        for step in MINTPY_STAGE_ORDER {
            let sigs: &[String] = if *step == "load_data" {
                &pair_sigs
            } else {
                &[]
            };
            let fp = compute_stage_fingerprint_with_context(
                step,
                &prev_fp,
                sigs,
                &[],
                &base_cfg,
                Some(&cfg_tropo),
                Some(&cfg_hash),
            );
            prev_fp = fp.clone();
            fs::write(
                stages_dir.join(format!("{step}.done.json")),
                serde_json::json!({
                    "schema_version": 2, "step": step, "fingerprint": fp,
                    "prev_fingerprint": "root", "duration_ms": 2000,
                    "completed_at": "2026-12-24T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
            let (st, cached) = if *step == "correct_troposphere" {
                ("skipped_cached", true)
            } else {
                ("completed", false)
            };
            stages_json.push(serde_json::json!({
                "step": step, "status": st, "fingerprint": fp,
                "duration_ms": 2000, "skipped_cached": cached,
                "finished_at": "2026-12-24T00:01:00Z"
            }));
        }
        fs::write(
            meta_dir.join(RUN_STATUS_FILENAME),
            serde_json::json!({
                "run_id": "run_custom_cfg",
                "workspace_dir": ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "completed",
                "current_step": null,
                "stages": stages_json,
                "cfg_path": mintpy_dir.join("smallbaselineApp.cfg").to_string_lossy(),
                "timeseries_base_path": null,
                "timeseries_base_sha256": null,
                "peak_memory_bytes": null,
                "custom_cfg_hash": cfg_hash,
                "custom_cfg_tropo": cfg_tropo,
                "error": null,
                "logs_tail": [],
                "updated_at": "2026-12-24T00:01:00Z"
            })
            .to_string(),
        )
        .unwrap();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "custom-cfg-sbas".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();
        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let load = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "load_data")
            .unwrap();
        assert_eq!(load.status, StageQcStatus::Pass);
        assert!(!load.stale_due_to_override);
        let tropo = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "correct_troposphere")
            .unwrap();
        assert_eq!(tropo.status, StageQcStatus::Cached);
        assert!(!tropo.stale_due_to_override);
    }

    #[test]
    fn legacy_run_status_custom_cfg_marker_matches_disk_template() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let ws = _tmp.path().join("legacy_custom_cfg_ws");
        let mintpy_dir = ws.join("mintpy");
        let meta_dir = mintpy_dir.join(EOSTAGE_META_DIR);
        let stages_dir = meta_dir.join(STAGES_SUBDIR);
        fs::create_dir_all(&stages_dir).unwrap();
        fs::create_dir_all(mintpy_dir.join("inputs")).unwrap();
        fs::write(mintpy_dir.join("inputs").join("ifgramStack.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries.h5"), b"h5").unwrap();
        fs::write(meta_dir.join("no_timeseries_source.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries_base.h5"), b"h5").unwrap();
        fs::write(
            mintpy_dir.join(".eostage_pipeline_tropo"),
            b"height_correlation",
        )
        .unwrap();
        let pair_dir = ws.join("interferograms").join("20201011_20201104");
        fs::create_dir_all(&pair_dir).unwrap();
        fs::write(
            pair_dir.join(
                "S1AA_20201011T000000_20201104T000000_VVP024_INT40_G_ueF_0001_unw_phase_clip.tif",
            ),
            b"tif_legacy_custom",
        )
        .unwrap();
        let custom_cfg_text = "mintpy.troposphericDelay.method = height_correlation\n";
        fs::write(mintpy_dir.join("smallbaselineApp.cfg"), custom_cfg_text).unwrap();
        let (cfg_hash, cfg_tropo) =
            crate::insar_mintpy::compute_custom_cfg_context(custom_cfg_text);
        let pair_sigs = collect_relative_pair_signature(&locate_effective_input_root(&ws, &ws));
        let sop02_recipe = builtin_sop_recipes()
            .into_iter()
            .find(|r| r.recipe_id == InsarSopRecipeId::Sop02LocalSbas)
            .unwrap();
        let base_cfg = params_from_effective_map(&recipe_default_params(&sop02_recipe));
        let mut prev_fp = "root".to_owned();
        let mut stages_json = Vec::new();
        for step in MINTPY_STAGE_ORDER {
            let sigs: &[String] = if *step == "load_data" {
                &pair_sigs
            } else {
                &[]
            };
            let fp = compute_stage_fingerprint_with_context(
                step,
                &prev_fp,
                sigs,
                &[],
                &base_cfg,
                Some(&cfg_tropo),
                Some(&cfg_hash),
            );
            prev_fp = fp.clone();
            fs::write(
                stages_dir.join(format!("{step}.done.json")),
                serde_json::json!({
                    "schema_version": 2, "step": step, "fingerprint": fp,
                    "prev_fingerprint": "root", "duration_ms": 1500,
                    "completed_at": "2026-12-24T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
            let (st, cached) = if *step == "correct_troposphere" {
                ("skipped_cached", true)
            } else {
                ("completed", false)
            };
            stages_json.push(serde_json::json!({
                "step": step, "status": st, "fingerprint": fp,
                "duration_ms": 1500, "skipped_cached": cached,
                "finished_at": "2026-12-24T00:01:00Z"
            }));
        }
        // Pre-6a3ddd5db legacy run_status.json: omits custom_cfg_hash and custom_cfg_tropo.
        fs::write(
            meta_dir.join(RUN_STATUS_FILENAME),
            serde_json::json!({
                "run_id": "run_legacy_custom_cfg",
                "workspace_dir": ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "completed",
                "current_step": null,
                "stages": stages_json,
                "cfg_path": mintpy_dir.join("smallbaselineApp.cfg").to_string_lossy(),
                "timeseries_base_path": null,
                "timeseries_base_sha256": null,
                "peak_memory_bytes": null,
                "error": null,
                "logs_tail": [],
                "updated_at": "2026-12-24T00:01:00Z"
            })
            .to_string(),
        )
        .unwrap();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "legacy-custom-cfg-sbas".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();
        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let load = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "load_data")
            .unwrap();
        assert_eq!(load.status, StageQcStatus::Pass);
        assert!(!load.stale_due_to_override);
        let tropo = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "correct_troposphere")
            .unwrap();
        assert_eq!(tropo.status, StageQcStatus::Cached);
        assert!(!tropo.stale_due_to_override);
    }

    #[test]
    fn subswath_groups_validation_and_seam_qc_warning_surface_in_stage_reports() {
        let base = std::env::temp_dir().join(format!(
            "eostage_sw_proj_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let app_data = base.join("app");
        let proj_root = base.join("proj");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&proj_root).unwrap();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::default();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "sw-test".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let one = BurstPairInputPaths {
            master_tiff: base.join("m.tiff").to_string_lossy().into_owned(),
            master_xml: base.join("m.xml").to_string_lossy().into_owned(),
            secondary_tiff: base.join("s.tiff").to_string_lossy().into_owned(),
            secondary_xml: base.join("s.xml").to_string_lossy().into_owned(),
        };
        // Duplicate subswath rejected.
        assert!(update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    subswath_groups: vec![
                        SubswathBurstGroup {
                            subswath: "IW1".to_owned(),
                            pairs: vec![one.clone()],
                        },
                        SubswathBurstGroup {
                            subswath: "IW1".to_owned(),
                            pairs: vec![one.clone()],
                        },
                    ],
                    ..LocalBurstPairInputs::default()
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .is_err());

        // Invalid subswath name rejected.
        assert!(update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    subswath_groups: vec![SubswathBurstGroup {
                        subswath: "IW4".to_owned(),
                        pairs: vec![one.clone()],
                    }],
                    ..LocalBurstPairInputs::default()
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .is_err());

        // Valid IW1+IW2 accepted and persisted.
        let updated = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    subswath_groups: vec![
                        SubswathBurstGroup {
                            subswath: "IW1".to_owned(),
                            pairs: vec![one.clone()],
                        },
                        SubswathBurstGroup {
                            subswath: "IW2".to_owned(),
                            pairs: vec![one],
                        },
                    ],
                    ..LocalBurstPairInputs::default()
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert_eq!(
            updated
                .manifest
                .local_burst_inputs
                .as_ref()
                .unwrap()
                .subswath_groups
                .len(),
            2
        );

        // Write a burst_ifg_qc.json containing subswath_merge_qc with seam warning.
        let pair_dir = proj_root
            .join("03_Ifg_Stacks")
            .join("20250105_20250117_IW1_IW2_sw2");
        fs::create_dir_all(&pair_dir).unwrap();
        let qc = serde_json::json!({
            "schema_version": 3,
            "master_burst_id": "m",
            "secondary_burst_id": "s",
            "platform": "S1A",
            "subswath": "IW1_IW2",
            "polarization": "VV",
            "pass_direction": "DESCENDING",
            "master_date": "20250105",
            "secondary_date": "20250117",
            "radar_wavelength_m": 0.05546576,
            "multilook": [10, 2],
            "coherence_window": [10, 2],
            "output_shape": [100, 200],
            "footprint_wgs84_bbox": [87.0, 28.0, 88.0, 29.0],
            "temporal_baseline_days": 12.0,
            "perp_baseline_m": 15.0,
            "parallel_baseline_m": 5.0,
            "master_orbit_source": "eof",
            "secondary_orbit_source": "eof",
            "dem_source": "external_geotiff",
            "dem_coverage_ratio": 1.0,
            "mean_range_offset_px": 0.0,
            "mean_azimuth_offset_px": 0.0,
            "coreg_lut_max_residual_px": 0.001,
            "warnings": ["SUBSWATH_SEAM_RESIDUAL_HIGH"],
            "valid_pixel_ratio": 0.9,
            "mean_coherence": 0.72,
            "median_coherence": 0.75,
            "p90_coherence": 0.88,
            "goldstein_enabled": true,
            "goldstein_mean_alpha": 0.4,
            "geocode_qc": {
                "crs_epsg": 4326,
                "width": 200,
                "height": 100,
                "resolution_deg": 0.00036,
                "wgs84_bbox": [87.0, 28.0, 88.0, 29.0],
                "valid_pixel_ratio": 0.9,
                "dem_fallback_ratio": 0.0
            },
            "subswath_merge_qc": {
                "anchor_subswath": "IW2",
                "subswaths": ["IW1", "IW2"],
                "blend_mode": { "kind": "cosine_feather", "half_width_px": 6 },
                "allow_subcycle_bias": false,
                "seams": [{
                    "anchor_subswath": "IW2",
                    "target_subswath": "IW1",
                    "overlap_pixels_total": 500,
                    "overlap_pixels_high_coh": 320,
                    "median_diff_rad": 6.8,
                    "applied_integer_cycles": 1,
                    "applied_shift_rad": std::f64::consts::TAU,
                    "post_align_residual_rad": 0.5168,
                    "post_align_mad_rad": 0.12,
                    "used_subcycle_bias": false,
                    "aligned_ok": true,
                    "warnings": ["SUBSWATH_SEAM_RESIDUAL_HIGH"]
                }],
                "merged_valid_pixel_ratio": 0.9,
                "warnings": ["SUBSWATH_SEAM_RESIDUAL_HIGH"]
            },
            "elapsed_ms_by_stage": {},
            "total_elapsed_ms": 1200,
            "artifacts": []
        });
        fs::write(
            pair_dir.join("burst_ifg_qc.json"),
            serde_json::to_vec(&qc).unwrap(),
        )
        .unwrap();

        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let geo = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l3_dinsar_geocode_qc")
            .unwrap();
        assert_eq!(geo.status, StageQcStatus::Warn);
        assert!(geo
            .warnings
            .contains(&"SUBSWATH_SEAM_RESIDUAL_HIGH".to_owned()));
        assert!(geo.metrics.contains_key("subswath_merge_qc"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn subswath_groups_default_res_00036_no_false_stale_esd_stale_and_strict_path_guards() {
        let base = std::env::temp_dir().join(format!(
            "eostage_sw_r1_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let app_data = base.join("app");
        let proj_root = base.join("proj");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&proj_root).unwrap();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::default();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "sw-r1".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let p1 = BurstPairInputPaths {
            master_tiff: base.join("iw1_m1.tiff").to_string_lossy().into_owned(),
            master_xml: base.join("iw1_m1.xml").to_string_lossy().into_owned(),
            secondary_tiff: base.join("iw1_s1.tiff").to_string_lossy().into_owned(),
            secondary_xml: base.join("iw1_s1.xml").to_string_lossy().into_owned(),
        };
        let p2 = BurstPairInputPaths {
            master_tiff: base.join("iw1_m2.tiff").to_string_lossy().into_owned(),
            master_xml: base.join("iw1_m2.xml").to_string_lossy().into_owned(),
            secondary_tiff: base.join("iw1_s2.tiff").to_string_lossy().into_owned(),
            secondary_xml: base.join("iw1_s2.xml").to_string_lossy().into_owned(),
        };
        let p_iw2 = BurstPairInputPaths {
            master_tiff: base.join("iw2_m1.tiff").to_string_lossy().into_owned(),
            master_xml: base.join("iw2_m1.xml").to_string_lossy().into_owned(),
            secondary_tiff: base.join("iw2_s1.tiff").to_string_lossy().into_owned(),
            secondary_xml: base.join("iw2_s1.xml").to_string_lossy().into_owned(),
        };

        // len == 1 must be rejected.
        assert!(update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    subswath_groups: vec![SubswathBurstGroup {
                        subswath: "IW1".to_owned(),
                        pairs: vec![p1.clone()],
                    }],
                    ..LocalBurstPairInputs::default()
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .is_err());

        // UNC prefix and `..` traversal must be rejected.
        for bad_path in ["\\\\server\\share\\a.tiff", "/tmp/../etc/passwd"] {
            let mut bad_p = p1.clone();
            bad_p.master_tiff = bad_path.to_owned();
            assert!(update_project_recipe(
                &state,
                &ifg,
                &app_data,
                &InsarProjectUpdateRecipeRequest {
                    project_id: Some(created.project_id.clone()),
                    root_dir: None,
                    active_recipe_id: None,
                    active_l2_engine: None,
                    param_overrides: None,
                    linked_manifest_id: None,
                    linked_mintpy_workspace_dir: None,
                    local_burst_inputs: Some(Some(LocalBurstPairInputs {
                        subswath_groups: vec![
                            SubswathBurstGroup {
                                subswath: "IW1".to_owned(),
                                pairs: vec![bad_p],
                            },
                            SubswathBurstGroup {
                                subswath: "IW2".to_owned(),
                                pairs: vec![p_iw2.clone()],
                            },
                        ],
                        ..LocalBurstPairInputs::default()
                    })),
                    local_sbas_inputs: None,
                    aoi_summary: None,
                },
            )
            .is_err());
        }

        // Save in reverse order [IW2, IW1] -> canonically sorted to [IW1, IW2].
        let saved = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(LocalBurstPairInputs {
                    master_tiff: Some(p1.master_tiff.clone()),
                    master_xml: Some(p1.master_xml.clone()),
                    secondary_tiff: Some(p1.secondary_tiff.clone()),
                    secondary_xml: Some(p1.secondary_xml.clone()),
                    dem_path: None,
                    master_eof: None,
                    secondary_eof: None,
                    extra_burst_pairs: Vec::new(),
                    subswath_groups: vec![
                        SubswathBurstGroup {
                            subswath: "IW2".to_owned(),
                            pairs: vec![p_iw2.clone()],
                        },
                        SubswathBurstGroup {
                            subswath: "IW1".to_owned(),
                            pairs: vec![p1.clone(), p2.clone()],
                        },
                    ],
                    esd_enabled: true,
                })),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let saved_sw = &saved
            .manifest
            .local_burst_inputs
            .as_ref()
            .unwrap()
            .subswath_groups;
        assert_eq!(saved_sw[0].subswath, "IW1");
        assert_eq!(saved_sw[1].subswath, "IW2");

        // Write matching run signature with unified multi-subswath 0.00036 deg default -> NOT stale!
        let pair_dir = proj_root
            .join("03_Ifg_Stacks")
            .join("20250105_20250117_VV_IW1_IW2_sw2_00001111");
        fs::create_dir_all(&pair_dir).unwrap();
        let sig = LocalBurstRunSignature {
            master_tiff: p1.master_tiff.clone(),
            master_xml: p1.master_xml.clone(),
            secondary_tiff: p1.secondary_tiff.clone(),
            secondary_xml: p1.secondary_xml.clone(),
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
            geocode_resolution_deg: insar_burst_l2::DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
            extra_burst_pairs: Vec::new(),
            subswath_groups: saved_sw.clone(),
            esd_enabled: true,
        };
        fs::write(
            pair_dir.join(L2_RUN_SIGNATURE_FILENAME),
            serde_json::to_vec(&sig).unwrap(),
        )
        .unwrap();
        let qc = serde_json::json!({
            "schema_version": 3,
            "master_burst_id": "m",
            "secondary_burst_id": "s",
            "platform": "S1A",
            "subswath": "IW1_IW2",
            "polarization": "VV",
            "pass_direction": "DESCENDING",
            "master_date": "20250105",
            "secondary_date": "20250117",
            "radar_wavelength_m": 0.05546576,
            "multilook": [10, 2],
            "coherence_window": [10, 2],
            "output_shape": [100, 200],
            "footprint_wgs84_bbox": [87.0, 28.0, 88.0, 29.0],
            "temporal_baseline_days": 12.0,
            "perp_baseline_m": 15.0,
            "parallel_baseline_m": 5.0,
            "master_orbit_source": "eof",
            "secondary_orbit_source": "eof",
            "dem_source": "external_geotiff",
            "dem_coverage_ratio": 1.0,
            "mean_range_offset_px": 0.0,
            "mean_azimuth_offset_px": 0.0,
            "coreg_lut_max_residual_px": 0.001,
            "warnings": [],
            "valid_pixel_ratio": 0.9,
            "mean_coherence": 0.72,
            "median_coherence": 0.75,
            "p90_coherence": 0.88,
            "goldstein_enabled": true,
            "goldstein_mean_alpha": 0.4,
            "geocode_qc": {
                "crs_epsg": 4326,
                "width": 200,
                "height": 100,
                "resolution_deg": 0.00036,
                "wgs84_bbox": [87.0, 28.0, 88.0, 29.0],
                "valid_pixel_ratio": 0.9,
                "dem_fallback_ratio": 0.0
            },
            "elapsed_ms_by_stage": {},
            "total_elapsed_ms": 1200,
            "artifacts": []
        });
        fs::write(
            pair_dir.join("burst_ifg_qc.json"),
            serde_json::to_vec(&qc).unwrap(),
        )
        .unwrap();

        let insp_fresh = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let geo_fresh = insp_fresh
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l3_dinsar_geocode_qc")
            .unwrap();
        assert!(
            !geo_fresh.stale_due_to_override,
            "multi-subswath 0.00036 deg default must NOT trigger false STALE"
        );

        // Flipping esd_enabled when a subswath has >1 burst MUST mark coreg stale!
        let mut flipped = saved.manifest.local_burst_inputs.clone().unwrap();
        flipped.esd_enabled = false;
        let insp_esd = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(flipped)),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let coreg_esd = insp_esd
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_coreg_ifg")
            .unwrap();
        assert!(
            coreg_esd.stale_due_to_override,
            "nested multi-burst esd_enabled toggle must mark coreg STALE"
        );

        // [Codex R2-8] Relative and Windows drive-relative paths must be rejected.
        assert!(validate_nested_subswath_path_str("rel", "rel/m.tiff").is_err());
        assert!(validate_nested_subswath_path_str("drive_rel", "C:foo.tiff").is_err());

        // Agent multi-subswath run on project with
        // local_burst_inputs == None must inspect fresh (0.00036 deg, write_rslc=false),
        // and explicit 0.0005 deg + esd_enabled=false must also inspect fresh.
        let p2_root = base.join("proj_none_inputs");
        fs::create_dir_all(&p2_root).unwrap();
        let created2 = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "ms-agent-none".to_owned(),
                root_dir: p2_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let pair_dir2 = p2_root.join("03_Ifg_Stacks/20250105_20250117_VV_IW1_IW2_sw2_deadbeef");
        fs::create_dir_all(&pair_dir2).unwrap();
        fs::write(
            pair_dir2.join(".eostage_l2_run_signature.json"),
            serde_json::to_vec(&sig).unwrap(),
        )
        .unwrap();
        fs::write(
            pair_dir2.join("burst_ifg_qc.json"),
            serde_json::to_vec(&qc).unwrap(),
        )
        .unwrap();
        let insp_none = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created2.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let coreg_none = insp_none
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_coreg_ifg")
            .unwrap();
        let geo_none = insp_none
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l3_dinsar_geocode_qc")
            .unwrap();
        assert!(!coreg_none.stale_due_to_override);
        assert!(!geo_none.stale_due_to_override);

        let mut sig_ov = sig.clone();
        sig_ov.geocode_resolution_deg = 0.0005;
        sig_ov.esd_enabled = false;
        fs::write(
            pair_dir2.join(".eostage_l2_run_signature.json"),
            serde_json::to_vec(&sig_ov).unwrap(),
        )
        .unwrap();
        let mut ov_map = serde_json::Map::new();
        ov_map.insert(
            "geocode_resolution_deg".to_owned(),
            serde_json::json!(0.0005),
        );
        let mut lbi_ov = saved.manifest.local_burst_inputs.clone().unwrap();
        lbi_ov.esd_enabled = false;
        let insp_ov = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created2.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: Some(ov_map.into_iter().collect()),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: Some(Some(lbi_ov)),
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let coreg_ov = insp_ov
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_coreg_ifg")
            .unwrap();
        let geo_ov = insp_ov
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l3_dinsar_geocode_qc")
            .unwrap();
        assert!(!coreg_ov.stale_due_to_override);
        assert!(!geo_ov.stale_due_to_override);

        // [Codex R3-6] inputs == None with multi-burst sig.esd_enabled == false must inspect fresh.
        let p3_root = base.join("proj_none_esd_false");
        fs::create_dir_all(&p3_root).unwrap();
        let created3 = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "ms-none-esd-false".to_owned(),
                root_dir: p3_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        let pair_dir3 = p3_root.join("03_Ifg_Stacks/20250105_20250117_VV_IW1_IW2_sw2_cafebabe");
        fs::create_dir_all(&pair_dir3).unwrap();
        let mut sig_esd_false = sig.clone();
        sig_esd_false.esd_enabled = false;
        fs::write(
            pair_dir3.join(".eostage_l2_run_signature.json"),
            serde_json::to_vec(&sig_esd_false).unwrap(),
        )
        .unwrap();
        // Dual RMSE separation: slant-range 1e-14 rad + post_merge 0.0879 rad -> both PASS!
        let mut qc_dual = qc.clone();
        qc_dual["unwrap_qc"] = serde_json::json!({
            "unwrapper": "mcf",
            "unwrap_method": "mcf",
            "unwrapped_valid_ratio": 0.9,
            "residue_count": 4,
            "residue_density": 0.001,
            "connected_components": 1,
            "main_component_ratio": 1.0,
            "re_wrapped_rmse_rad": 1e-14,
            "reference_pixel": [10, 10],
            "reference_latlon": [28.5, 87.5],
            "los_min_mm": -10.0,
            "los_max_mm": 10.0,
            "los_mean_mm": 0.0,
            "los_p98_abs_mm": 8.0
        });
        qc_dual["subswath_merge_qc"] = serde_json::json!({
            "anchor_subswath": "IW2",
            "subswaths": ["IW1", "IW2"],
            "total_burst_count": 3,
            "blend_mode": { "kind": "cosine_feather", "half_width_px": 6 },
            "allow_subcycle_bias": false,
            "seams": [{
                "anchor_subswath": "IW2",
                "target_subswath": "IW1",
                "overlap_pixels_total": 1000,
                "overlap_pixels_high_coh": 800,
                "median_diff_rad": 0.0,
                "applied_integer_cycles": 0,
                "applied_shift_rad": 0.0,
                "post_align_residual_rad": 0.02,
                "post_align_mad_rad": 0.03,
                "used_subcycle_bias": false,
                "aligned_ok": true,
                "warnings": []
            }],
            "merged_valid_pixel_ratio": 0.9,
            "post_merge_rewrapped_rmse_rad": 0.0879,
            "warnings": []
        });
        fs::write(
            pair_dir3.join("burst_ifg_qc.json"),
            serde_json::to_vec(&qc_dual).unwrap(),
        )
        .unwrap();
        let insp3 = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created3.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let coreg3 = insp3
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_coreg_ifg")
            .unwrap();
        let unw3 = insp3
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_unwrap")
            .unwrap();
        let geo3 = insp3
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l3_dinsar_geocode_qc")
            .unwrap();
        assert!(!coreg3.stale_due_to_override);
        assert!(!geo3.stale_due_to_override);
        assert_eq!(unw3.status, StageQcStatus::Pass);
        assert_eq!(geo3.status, StageQcStatus::Pass);

        // Post-merge RMSE > 0.35 rad warns on l3_dinsar_geocode_qc without failing l2_local_unwrap.
        qc_dual["subswath_merge_qc"]["post_merge_rewrapped_rmse_rad"] = serde_json::json!(0.45);
        fs::write(
            pair_dir3.join("burst_ifg_qc.json"),
            serde_json::to_vec(&qc_dual).unwrap(),
        )
        .unwrap();
        let insp3_hi = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created3.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let unw3_hi = insp3_hi
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_unwrap")
            .unwrap();
        let geo3_hi = insp3_hi
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l3_dinsar_geocode_qc")
            .unwrap();
        assert_eq!(unw3_hi.status, StageQcStatus::Pass);
        assert_eq!(geo3_hi.status, StageQcStatus::Warn);
        assert!(geo3_hi
            .warnings
            .contains(&"SUBSWATH_POST_MERGE_RMSE_HIGH".to_owned()));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn two_tier_warning_hierarchy_for_sbas_minority_seams_and_unverified_roi_post_process() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "TwoTier Test".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let ws_dir = _tmp.path().join("sbas_ws");
        let stack_dir = proj_root.join("03_Ifg_Stacks").join("sbas_stack");
        let mintpy_dir = ws_dir.join("mintpy");
        fs::create_dir_all(mintpy_dir.join(EOSTAGE_META_DIR)).unwrap();
        fs::create_dir_all(&stack_dir).unwrap();
        let fresh_sig = LocalSbasStackSignature {
            schema_version: L2_SBAS_SIGNATURE_SCHEMA_VERSION,
            epochs: Vec::new(),
            dem_path: None,
            max_temporal_baseline_days: 60.0,
            max_perp_baseline_m: 200.0,
            k_nearest: 3,
            unwrap_method: "mcf".to_owned(),
            coherence_threshold: 0.25,
            multilook_range: 10,
            multilook_azimuth: 2,
            input_file_revisions: BTreeMap::new(),
            subswaths: Vec::new(),
            subswath_file_revisions: BTreeMap::new(),
            effective_geocode_resolution_deg: None,
            esd_enabled: true,
            merge_config_json: serde_json::to_string(
                &canonical_sbas_merge_config(None, None).unwrap(),
            )
            .unwrap(),
        };
        fs::write(
            stack_dir.join(L2_SBAS_SIGNATURE_FILENAME),
            serde_json::to_vec_pretty(&fresh_sig).unwrap(),
        )
        .unwrap();

        let make_pair = |idx: usize, flagged: bool| {
            serde_json::json!({
                "pair_slug": format!("pair_{idx}"),
                "hyp3_stem": format!("stem_{idx}"),
                "reference_date": "20230101",
                "secondary_date": "20230113",
                "temporal_baseline_days": 12.0,
                "perp_baseline_m": 15.0,
                "skipped_resumed": false,
                "mean_coherence": 0.72,
                "valid_pixel_ratio": 0.9,
                "unwrapped_valid_ratio": 0.85,
                "unwrapper": "mcf",
                "elapsed_ms": 10,
                "warnings": if flagged { vec!["SUBSWATH_LOW_OVERLAP_COHERENCE"] } else { Vec::<&str>::new() }
            })
        };

        // 2/10 = 20% < 30%, connected network -> Pass + info_notes (empty warnings).
        let pairs_20: Vec<_> = (0..10).map(|i| make_pair(i, i < 2)).collect();
        let write_qc = |pairs: Vec<serde_json::Value>, comps: usize, low_ovl: usize| {
            fs::write(
                stack_dir.join("sbas_stack_qc.json"),
                serde_json::json!({
                    "schema_version": 1,
                    "epoch_count": 5,
                    "pair_count": pairs.len(),
                    "completed_pairs": pairs.len(),
                    "resumed_pairs": 0,
                    "target_grid": { "west_deg": 98.0, "north_deg": 32.0, "width": 64, "height": 64, "resolution_deg": 0.001 },
                    "dem_source": "copdem.tif",
                    "subswaths": ["IW2", "IW3"],
                    "max_seam_residual_rad": 0.25,
                    "low_overlap_warning_pairs": low_ovl,
                    "esd_eligible": false,
                    "esd_applied_pairs": 0,
                    "pairs": pairs,
                    "network": {
                        "epochs": [],
                        "pairs": [],
                        "reference_epoch_index": 0,
                        "connected_components": comps,
                        "target_grid": { "west_deg": 98.0, "north_deg": 32.0, "width": 64, "height": 64, "resolution_deg": 0.001 },
                        "dem_source": "copdem.tif",
                        "subswaths": ["IW2", "IW3"],
                        "effective_geocode_resolution_deg": 0.001,
                        "warnings": []
                    },
                    "total_elapsed_ms": 100,
                    "cancelled": false,
                    "warnings": ["SBAS_STACK_LOW_OVERLAP_PAIRS"]
                })
                .to_string(),
            )
            .unwrap();
        };
        write_qc(pairs_20, 1, 2);

        // Bind workspace and write SIGNAL_RETENTION_UNVERIFIED-only RISK mode_quality.json.
        fs::write(
            mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join(MODE_QUALITY_FILENAME),
            serde_json::json!({
                "contract_version": 2,
                "schema_version": 2,
                "base_mode": "no",
                "corrected_mode": "height_correlation",
                "mode": "height_correlation",
                "comparison_scope": "no_vs_corrected_mintpy_products",
                "status": "RISK",
                "verdict_id": "vq_unverified",
                "reasons": [
                    {
                        "code": "SIGNAL_RETENTION_UNVERIFIED",
                        "severity": "RISK",
                        "message": "No external signal mask provided"
                    }
                ],
                "metrics": {
                    "valid_pixels": { "retention_ratio": 0.96 },
                    "stable_rms": { "median_ratio": 0.98, "p95_ratio": 1.02 }
                },
                "thresholds": {},
                "inputs": {}
            })
            .to_string(),
        )
        .unwrap();

        let _ = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(created.project_id.clone()),
                linked_mintpy_workspace_dir: Some(Some(ws_dir.to_string_lossy().into_owned())),
                ..Default::default()
            },
        )
        .unwrap();
        let insp_pass = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let l2_pass = insp_pass
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_ifg_stack")
            .unwrap();
        assert_eq!(l2_pass.status, StageQcStatus::Pass);
        assert!(l2_pass.warnings.is_empty());
        assert!(!l2_pass.info_notes.is_empty());
        assert_eq!(
            l2_pass.metrics.get("esd_eligible"),
            Some(&serde_json::json!(false))
        );

        let pp_pass = insp_pass
            .qc_reports
            .iter()
            .find(|r| r.node_id == "post_process")
            .unwrap();
        assert_eq!(pp_pass.status, StageQcStatus::Pass);
        assert!(pp_pass.warnings.is_empty());
        assert_eq!(pp_pass.info_notes.len(), 1);

        // 3/10 = 30% >= 30% -> Warn + warnings!
        let pairs_30: Vec<_> = (0..10).map(|i| make_pair(i, i < 3)).collect();
        write_qc(pairs_30, 1, 3);
        let insp_warn = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let l2_warn = insp_warn
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_ifg_stack")
            .unwrap();
        assert_eq!(l2_warn.status, StageQcStatus::Warn);
        assert!(!l2_warn.warnings.is_empty());

        // Codex M7: disconnected network with EMPTY warnings still returns Warn!
        fs::write(
            stack_dir.join("sbas_stack_qc.json"),
            serde_json::json!({
                "schema_version": 1,
                "epoch_count": 5,
                "pair_count": 2,
                "completed_pairs": 2,
                "resumed_pairs": 0,
                "target_grid": { "west_deg": 98.0, "north_deg": 32.0, "width": 64, "height": 64, "resolution_deg": 0.001 },
                "dem_source": "copdem.tif",
                "subswaths": ["IW2", "IW3"],
                "esd_eligible": false,
                "esd_enabled": true,
                "esd_metadata_present": true,
                "esd_applied_pairs": 0,
                "pairs": [],
                "network": {
                    "epochs": [],
                    "pairs": [],
                    "reference_epoch_index": 0,
                    "connected_components": 2,
                    "target_grid": { "west_deg": 98.0, "north_deg": 32.0, "width": 64, "height": 64, "resolution_deg": 0.001 },
                    "dem_source": "copdem.tif",
                    "subswaths": ["IW2", "IW3"],
                    "effective_geocode_resolution_deg": 0.001,
                    "warnings": []
                },
                "total_elapsed_ms": 100,
                "cancelled": false,
                "warnings": []
            })
            .to_string(),
        )
        .unwrap();
        // Missing stable_rms MUST fail closed (stays Warn, NOT Pass)!
        fs::write(
            mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join(MODE_QUALITY_FILENAME),
            serde_json::json!({
                "contract_version": 2,
                "schema_version": 2,
                "base_mode": "no",
                "corrected_mode": "height_correlation",
                "mode": "height_correlation",
                "comparison_scope": "no_vs_corrected_mintpy_products",
                "status": "RISK",
                "verdict_id": "vq_missing_rms",
                "reasons": [
                    {
                        "code": "SIGNAL_RETENTION_UNVERIFIED",
                        "severity": "RISK",
                        "message": "No external signal mask provided"
                    }
                ],
                "metrics": {
                    "valid_pixels": { "retention_ratio": 0.96 }
                },
                "thresholds": {},
                "inputs": {}
            })
            .to_string(),
        )
        .unwrap();
        let insp_disc = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let l2_disc = insp_disc
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_ifg_stack")
            .unwrap();
        assert_eq!(l2_disc.status, StageQcStatus::Warn);
        assert!(l2_disc
            .warnings
            .iter()
            .any(|w| w == "SBAS_NETWORK_DISCONNECTED"));
        let pp_missing_rms = insp_disc
            .qc_reports
            .iter()
            .find(|r| r.node_id == "post_process")
            .unwrap();
        assert_eq!(pp_missing_rms.status, StageQcStatus::Warn);
        assert!(pp_missing_rms.info_notes.is_empty());
    }

    #[test]
    fn record_project_run_r2_4_uses_paired_data_url_not_overwritten_shared_preview() {
        use base64::Engine as _;
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "R2-4 Snapshot".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let ws = _tmp.path().join("ws_r2_4");
        let derived = ws.join("mintpy").join("derived");
        fs::create_dir_all(&derived).unwrap();
        // Distinct valid PNG magic payloads for run A (turbo_r) vs concurrent query B (rdbu_r).
        let png_a: Vec<u8> = b"\x89PNG\r\n\x1a\nTURBO_R_RUN_A_BYTES".to_vec();
        let png_b: Vec<u8> = b"\x89PNG\r\n\x1a\nRDBU_R_QUERY_B_BYTES".to_vec();
        let shared_preview = derived.join("velocity_preview.png");
        fs::write(&shared_preview, &png_b).unwrap();
        let data_url_a = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png_a)
        );

        let insp = record_project_run(
            &state,
            &app_data,
            &InsarProjectRecordRunRequest {
                project_id: Some(created.project_id),
                root_dir: None,
                run: InsarProjectRunEntry {
                    run_id: "run_a_turbo".to_owned(),
                    recipe_id: InsarSopRecipeId::Sop02LocalSbas,
                    l2_engine: InsarL2EngineKind::RustLocal,
                    created_at: "2026-12-25T00:00:00Z".to_owned(),
                    finished_at: Some("2026-12-25T00:01:00Z".to_owned()),
                    final_state: "completed".to_owned(),
                    workspace_dir: Some(ws.to_string_lossy().into_owned()),
                    mintpy_dir: Some(ws.join("mintpy").to_string_lossy().into_owned()),
                    snapshot_dir: None,
                    param_overrides_snapshot: BTreeMap::new(),
                    metrics: InsarRunMetricsSnapshot {
                        colormap: Some("turbo_r".to_owned()),
                        ..Default::default()
                    },
                    mode_quality_status: None,
                    mode_quality_verdict_id: None,
                    preview_png_path: Some(shared_preview.to_string_lossy().into_owned()),
                    preview_png_data_url: Some(data_url_a),
                    map_overlay_png_path: None,
                    map_overlay_bounds_latlon: None,
                    timeseries_base_sha256: None,
                },
            },
        )
        .unwrap();

        let saved_run = &insp.runs[0];
        assert_eq!(saved_run.metrics.colormap.as_deref(), Some("turbo_r"));
        let snap_png = PathBuf::from(saved_run.preview_png_path.as_deref().unwrap());
        let snap_bytes = fs::read(&snap_png).unwrap();
        assert_eq!(
            snap_bytes, png_a,
            "snapshot must keep run A's paired turbo_r bytes, not overwritten shared rdbu_r file"
        );
        let raw_manifest =
            fs::read_to_string(proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME)).unwrap();
        assert!(
            !raw_manifest.contains("data:image/png;base64,"),
            "project.eostage.json must never embed base64 preview data URLs"
        );
    }

    #[test]
    fn sbas_minority_esd_skip_and_seam_notices_downgrade_fail_closed() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "Minority ESD Skip".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();

        let stack_dir = proj_root.join("03_Ifg_Stacks").join("sbas_stack");
        fs::create_dir_all(&stack_dir).unwrap();
        let fresh_sig = LocalSbasStackSignature {
            schema_version: L2_SBAS_SIGNATURE_SCHEMA_VERSION,
            epochs: Vec::new(),
            dem_path: None,
            max_temporal_baseline_days: 60.0,
            max_perp_baseline_m: 200.0,
            k_nearest: 3,
            unwrap_method: "mcf".to_owned(),
            coherence_threshold: 0.25,
            multilook_range: 10,
            multilook_azimuth: 2,
            input_file_revisions: BTreeMap::new(),
            subswaths: Vec::new(),
            subswath_file_revisions: BTreeMap::new(),
            effective_geocode_resolution_deg: None,
            esd_enabled: true,
            merge_config_json: serde_json::to_string(
                &canonical_sbas_merge_config(None, None).unwrap(),
            )
            .unwrap(),
        };
        fs::write(
            stack_dir.join(L2_SBAS_SIGNATURE_FILENAME),
            serde_json::to_vec_pretty(&fresh_sig).unwrap(),
        )
        .unwrap();

        let make_pair = |idx: usize, pair_warnings: Vec<&str>| {
            serde_json::json!({
                "pair_slug": format!("pair_{idx}"),
                "hyp3_stem": format!("stem_{idx}"),
                "reference_date": "20230101",
                "secondary_date": "20230113",
                "temporal_baseline_days": 12.0,
                "perp_baseline_m": 15.0,
                "skipped_resumed": false,
                "mean_coherence": 0.72,
                "valid_pixel_ratio": 0.9,
                "unwrapped_valid_ratio": 0.85,
                "unwrapper": "mcf",
                "elapsed_ms": 10,
                "warnings": pair_warnings
            })
        };
        let write_qc = |pair_count: usize,
                        pairs: Vec<serde_json::Value>,
                        top_warnings: Vec<&str>,
                        low_ovl: usize| {
            fs::write(
                stack_dir.join("sbas_stack_qc.json"),
                serde_json::json!({
                    "schema_version": 1,
                    "epoch_count": 6,
                    "pair_count": pair_count,
                    "completed_pairs": pair_count,
                    "resumed_pairs": 0,
                    "target_grid": { "west_deg": 98.0, "north_deg": 32.0, "width": 64, "height": 64, "resolution_deg": 0.001 },
                    "dem_source": "copdem.tif",
                    "subswaths": ["IW2", "IW3"],
                    "low_overlap_warning_pairs": low_ovl,
                    "esd_eligible": true,
                    "esd_enabled": true,
                    "esd_metadata_present": true,
                    "esd_applied_pairs": pair_count,
                    "pairs": pairs,
                    "network": {
                        "epochs": [],
                        "pairs": [],
                        "reference_epoch_index": 0,
                        "connected_components": 1,
                        "target_grid": { "west_deg": 98.0, "north_deg": 32.0, "width": 64, "height": 64, "resolution_deg": 0.001 },
                        "dem_source": "copdem.tif",
                        "subswaths": ["IW2", "IW3"],
                        "effective_geocode_resolution_deg": 0.001,
                        "warnings": []
                    },
                    "total_elapsed_ms": 100,
                    "cancelled": false,
                    "warnings": top_warnings
                })
                .to_string(),
            )
            .unwrap();
        };

        // Case 1: 15-pair connected stack with 1 ESD_LOW_CONFIDENCE_SKIPPED + 2 SUBSWATH_SEAM_RESIDUAL_HIGH
        // (3/15 = 20% < 30%) + SBAS_SUBSWATH_SEAM_RESIDUAL_HIGH -> Pass + info_notes.
        let pairs_15: Vec<_> = (0..15)
            .map(|i| {
                if i == 0 {
                    make_pair(i, vec!["ESD_LOW_CONFIDENCE_SKIPPED"])
                } else if i == 1 || i == 2 {
                    make_pair(i, vec!["SUBSWATH_SEAM_RESIDUAL_HIGH"])
                } else {
                    make_pair(i, Vec::new())
                }
            })
            .collect();
        write_qc(
            15,
            pairs_15,
            vec![
                "pair_0: ESD_LOW_CONFIDENCE_SKIPPED",
                "pair_1: SUBSWATH_SEAM_RESIDUAL_HIGH",
                "pair_2: SUBSWATH_SEAM_RESIDUAL_HIGH",
                "SBAS_SUBSWATH_SEAM_RESIDUAL_HIGH",
            ],
            2,
        );
        let insp_pass = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let l2_pass = insp_pass
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_ifg_stack")
            .unwrap();
        assert_eq!(l2_pass.status, StageQcStatus::Pass);
        assert!(l2_pass.warnings.is_empty());
        assert_eq!(l2_pass.info_notes.len(), 4);

        // Case 2: 10-pair connected stack with 3/10 (30%, not < 30%) ESD_LOW_CONFIDENCE_SKIPPED -> Warn.
        let pairs_10: Vec<_> = (0..10)
            .map(|i| {
                if i < 3 {
                    make_pair(i, vec!["ESD_LOW_CONFIDENCE_SKIPPED"])
                } else {
                    make_pair(i, Vec::new())
                }
            })
            .collect();
        write_qc(10, pairs_10, vec!["ESD_LOW_CONFIDENCE_SKIPPED"], 0);
        let insp_warn = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let l2_warn = insp_warn
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_ifg_stack")
            .unwrap();
        assert_eq!(l2_warn.status, StageQcStatus::Warn);
        assert!(!l2_warn.warnings.is_empty());
        assert!(l2_warn.info_notes.is_empty());

        // Case 3: Empty pairs list with top-level ESD_LOW_CONFIDENCE_SKIPPED -> fail closed to Warn.
        write_qc(
            15,
            Vec::new(),
            vec!["pair_0: ESD_LOW_CONFIDENCE_SKIPPED"],
            0,
        );
        let insp_empty = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let l2_empty = insp_empty
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_local_ifg_stack")
            .unwrap();
        assert_eq!(l2_empty.status, StageQcStatus::Warn);
        assert!(!l2_empty.warnings.is_empty());
        assert!(l2_empty.info_notes.is_empty());
    }

    #[test]
    fn nisar_l2_local_inspect_matches_load_data_fingerprint_and_blocks_adapt_failure() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let ws = proj_root.join("nisar_ws");
        let adapted = ws.join(crate::nisar_l2_adapter::NISAR_ADAPTED_SUBDIR);
        let pair_dir = adapted.join("pair1");
        let mintpy_dir = ws.join("mintpy");
        let stages_dir = mintpy_dir.join(".eostage").join("stages");
        fs::create_dir_all(&pair_dir).unwrap();
        fs::create_dir_all(&stages_dir).unwrap();
        fs::create_dir_all(mintpy_dir.join("inputs")).unwrap();
        fs::write(pair_dir.join("pair1_unw_phase.tif"), b"unw").unwrap();
        fs::write(pair_dir.join("pair1_corr.tif"), b"corr").unwrap();
        fs::write(
            mintpy_dir.join("inputs").join("ifgramStack.h5"),
            b"synthetic-stack",
        )
        .unwrap();
        fs::write(
            mintpy_dir.join("smallbaselineApp.cfg"),
            "# EOStage-Source: nisar_l2_gunw\nmintpy.load.processor = nisar\n",
        )
        .unwrap();

        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "NISAR Parity Test".to_owned(),
                root_dir: proj_root.to_string_lossy().into_owned(),
                active_recipe_id: Some(InsarSopRecipeId::Sop04ExternalTimeseries),
                active_l2_engine: Some(InsarL2EngineKind::NisarL2Local),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
                aoi_summary: None,
            },
        )
        .unwrap();

        let pair_sigs = collect_relative_pair_signature(&adapted);
        assert!(!pair_sigs.is_empty());
        let expected_params = InsarPipelineConfigParams {
            nisar_apply_ionosphere_correction: Some(true),
            nisar_frequency: Some("A".to_owned()),
            nisar_polarization: None,
            network_coherence_based: Some(true),
            network_min_coherence: Some(0.45),
            network_keep_min_span_tree: Some(true),
            unwrap_error_method: Some("no".to_owned()),
            tropo_method: Some("no".to_owned()),
            inversion_weight_func: Some("var".to_owned()),
            ..Default::default()
        };
        let load_fp = compute_stage_fingerprint_with_context(
            "load_data",
            "root",
            &pair_sigs,
            &[],
            &expected_params,
            None,
            None,
        );
        fs::write(
            stages_dir.join("load_data.done.json"),
            serde_json::json!({
                "schema_version": 2,
                "step": "load_data",
                "fingerprint": load_fp,
                "prev_fingerprint": "root",
                "duration_ms": 120,
                "completed_at": "2026-12-27T00:00:00Z"
            })
            .to_string(),
        )
        .unwrap();

        let insp = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id.clone()),
                root_dir: None,
            },
        )
        .unwrap();
        let load_qc = insp
            .qc_reports
            .iter()
            .find(|r| r.node_id == "load_data")
            .unwrap();
        assert!(
            matches!(load_qc.status, StageQcStatus::Pass | StageQcStatus::Cached),
            "expected Pass/Cached, got {:?} (warnings={:?})",
            load_qc.status,
            load_qc.warnings
        );
        assert!(!load_qc.stale_due_to_override);

        // Failing during `adapt_nisar_gunw` must mark `l2_stack_prepare` as Block.
        fs::write(
            mintpy_dir.join(".eostage").join("run_status.json"),
            serde_json::json!({
                "run_id": "run-fail",
                "workspace_dir": ws.to_string_lossy(),
                "mintpy_dir": mintpy_dir.to_string_lossy(),
                "state": "failed",
                "current_step": "adapt_nisar_gunw",
                "stages": [],
                "cfg_path": mintpy_dir.join("smallbaselineApp.cfg").to_string_lossy(),
                "updated_at": "2026-12-27T00:01:00Z",
                "error": {
                    "code": "NISAR_GUNW_UNSUPPORTED_CRS",
                    "summary": "unsupported polar projection",
                    "actionable_fix": "reproject to UTM",
                    "auto_recoverable": false
                },
                "logs_tail": []
            })
            .to_string(),
        )
        .unwrap();
        let insp_fail = inspect_project(
            &state,
            &ifg,
            &app_data,
            &InsarProjectInspectRequest {
                project_id: Some(created.project_id),
                root_dir: None,
            },
        )
        .unwrap();
        let prep_qc = insp_fail
            .qc_reports
            .iter()
            .find(|r| r.node_id == "l2_stack_prepare")
            .unwrap();
        assert_eq!(prep_qc.status, StageQcStatus::Block);
        assert!(prep_qc
            .blocking_error
            .as_deref()
            .is_some_and(|e| e.contains("NISAR_GUNW_UNSUPPORTED_CRS")));
    }

    #[test]
    fn remote_pullback_switches_sop01_to_sop03_and_preserves_remote_engine_on_recipe_update() {
        let tmp = std::env::temp_dir().join(format!("eostage_r2_p2_1_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let app_data = tmp.join("app_data");
        let proj_root = tmp.join("proj_sop01");
        fs::create_dir_all(&app_data).unwrap();
        fs::create_dir_all(&proj_root).unwrap();

        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        let created = create_project(
            &state,
            &app_data,
            &InsarProjectCreateRequest {
                name: "SOP01 Remote Pullback Test".to_owned(),
                root_dir: proj_root.to_string_lossy().to_string(),
                active_recipe_id: Some(InsarSopRecipeId::Sop01LocalDinsar),
                active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert_eq!(created.active_recipe_id, InsarSopRecipeId::Sop01LocalDinsar);
        assert_eq!(created.active_l2_engine, InsarL2EngineKind::RustLocal);

        let binding = RemoteComputeProjectBinding {
            profile_id: "hpc-1".to_owned(),
            engine_kind: "isce2_tops_stack".to_owned(),
            remote_work_root: "/scratch/u/run1".to_owned(),
            last_run_id: Some("run1".to_owned()),
            last_slurm_job_id: Some("9001".to_owned()),
        };
        let run_entry = InsarProjectRunEntry {
            run_id: "remote_run1".to_owned(),
            recipe_id: InsarSopRecipeId::Sop03Hyp3MintpySbas,
            l2_engine: InsarL2EngineKind::RemoteSshSlurm,
            created_at: now_rfc3339(),
            finished_at: Some(now_rfc3339()),
            final_state: "completed".to_owned(),
            workspace_dir: None,
            mintpy_dir: None,
            snapshot_dir: None,
            param_overrides_snapshot: BTreeMap::new(),
            metrics: InsarRunMetricsSnapshot::default(),
            mode_quality_status: None,
            mode_quality_verdict_id: None,
            preview_png_path: None,
            preview_png_data_url: None,
            map_overlay_png_path: None,
            map_overlay_bounds_latlon: None,
            timeseries_base_sha256: None,
        };

        // Even if Sop01LocalDinsar is passed as recipe_id, it must fall back to Sop03Hyp3MintpySbas
        // because SOP-01 does not allow RemoteSshSlurm.
        let updated = register_remote_pullback_run(
            &state,
            &app_data,
            &proj_root,
            "stack_remote_1",
            None,
            binding,
            run_entry,
            InsarSopRecipeId::Sop01LocalDinsar,
        )
        .unwrap();
        assert_eq!(
            updated.active_recipe_id,
            InsarSopRecipeId::Sop03Hyp3MintpySbas
        );
        assert_eq!(updated.active_l2_engine, InsarL2EngineKind::RemoteSshSlurm);

        // Subsequent update_project_recipe without changing recipe or engine must preserve RemoteSshSlurm.
        let insp = update_project_recipe(
            &state,
            &ifg,
            &app_data,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(updated.project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: None,
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )
        .unwrap();
        assert_eq!(
            insp.manifest.active_recipe_id,
            InsarSopRecipeId::Sop03Hyp3MintpySbas
        );
        assert_eq!(
            insp.manifest.active_l2_engine,
            InsarL2EngineKind::RemoteSshSlurm
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn nisar_gslc_qc_and_sbas_qc_are_discovered_by_project_inspection() {
        let base =
            std::env::temp_dir().join(format!("eostage_nisar_proj_qc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let pair_dir = base.join("03_Ifg_Stacks").join("nisar_gslc_pair_demo");
        let sbas_dir = base.join("03_Ifg_Stacks").join("nisar_gslc_sbas_A_HH");
        fs::create_dir_all(&pair_dir).unwrap();
        fs::create_dir_all(&sbas_dir).unwrap();
        let canon = fs::canonicalize(&base).unwrap();

        let pair_qc = serde_json::json!({
            "schema_version": 1,
            "epsg": 32645,
            "origin_m": [500000.0, 3400000.0],
            "pixel_scale_m": [20.0, 20.0],
            "output_shape": [32, 32],
            "overlap_ratio": 1.0,
            "wavelength_m": 0.2384035,
            "pass_direction": "ASCENDING",
            "frequency": "A",
            "polarization": "HH",
            "master_date": "20260112",
            "secondary_date": "20260124",
            "temporal_baseline_days": 12.0,
            "wgs84_bbox": [87.0, 28.0, 87.2, 28.2],
            "valid_pixel_ratio": 0.95,
            "mean_coherence": 0.82,
            "goldstein_mean_alpha": 0.4,
            "unwrap_qc": {
                "unwrapper": "mcf",
                "unwrap_method": "mcf",
                "unwrapped_valid_ratio": 0.94,
                "residue_count": 0,
                "residue_density": 0.0,
                "connected_components": 1,
                "main_component_ratio": 1.0,
                "re_wrapped_rmse_rad": 0.01,
                "reference_pixel": [16, 16],
                "reference_latlon": [28.1, 87.1],
                "reference_wrapped_phase_rad": 0.0,
                "los_min_mm": -10.0,
                "los_max_mm": 10.0,
                "los_mean_mm": 0.0,
                "los_p98_abs_mm": 8.0
            },
            "mintpy_pair_stem": "NISAR_20260112_20260124",
            "warnings": [],
            "total_elapsed_ms": 120,
            "artifacts": []
        });
        fs::write(
            pair_dir.join(insar_burst_l2::nisar_gslc::NISAR_GSLC_QC_FILENAME),
            pair_qc.to_string(),
        )
        .unwrap();

        let sbas_qc = serde_json::json!({
            "schema_version": 1,
            "output_dir": sbas_dir.to_string_lossy(),
            "mintpy_ready_dir": sbas_dir.join("mintpy_ready").to_string_lossy(),
            "epoch_count": 3,
            "pair_count": 2,
            "completed_pairs": 2,
            "resumed_pairs": 0,
            "pairs": [{
                "pair_stem": "NISAR_20260112_20260124_A_HH",
                "temporal_baseline_days": 12.0,
                "resumed": false,
                "mean_coherence": 0.81,
                "unwrapped_valid_ratio": 0.96,
                "pair_dir": sbas_dir.join("pairs").join("NISAR_20260112_20260124_A_HH").to_string_lossy()
            }],
            "warnings": [],
            "total_elapsed_ms": 240
        });
        fs::write(
            sbas_dir.join(insar_burst_l2::nisar_gslc::NISAR_GSLC_SBAS_QC_FILENAME),
            sbas_qc.to_string(),
        )
        .unwrap();

        let loaded_pair = find_latest_burst_ifg_qc(&canon).expect("discover gslc_ifg_qc.json");
        assert_eq!(loaded_pair.report.platform, "NISAR");
        assert!((loaded_pair.report.radar_wavelength_m - 0.2384035).abs() < 1e-6);
        assert!(loaded_pair.is_nisar_gslc);
        // Verify height=output_shape[0], width=output_shape[1] (non-square shape check).
        let gqc = loaded_pair.report.geocode_qc.as_ref().expect("geocode_qc");
        assert_eq!(gqc.height, loaded_pair.report.output_shape[0]);
        assert_eq!(gqc.width, loaded_pair.report.output_shape[1]);

        let loaded_sbas_unsigned =
            find_latest_sbas_stack_qc(&canon).expect("discover nisar_sbas_qc.json");
        assert_eq!(loaded_sbas_unsigned.report.pair_count, 2);
        assert_eq!(loaded_sbas_unsigned.report.dem_source, "NISAR_GSLC_UTM");
        assert!(loaded_sbas_unsigned.is_nisar_gslc);
        assert!(!loaded_sbas_unsigned.nisar_sbas_signature_valid);

        let manifest = InsarProjectManifest {
            schema_version: INSAR_PROJECT_SCHEMA_VERSION,
            project_id: "nisar-test".to_owned(),
            name: "NISAR Test".to_owned(),
            root_dir: canon.to_string_lossy().to_string(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            active_recipe_id: InsarSopRecipeId::Sop02LocalSbas,
            active_l2_engine: InsarL2EngineKind::NisarL2Local,
            linked_manifest_id: None,
            linked_mintpy_workspace_dir: None,
            local_burst_inputs: None,
            local_sbas_inputs: None,
            remote_compute_binding: None,
            aoi_summary: None,
            param_overrides: BTreeMap::new(),
            runs: Vec::new(),
        };
        let empty_params = BTreeMap::new();
        assert_eq!(
            compute_sop01_stale_flags(&manifest, &empty_params, &loaded_pair),
            (false, false, false, false, false)
        );
        assert_eq!(
            compute_sop02_stale_flags(&manifest, &empty_params, &loaded_sbas_unsigned),
            (true, true, true)
        );

        // Once `.eostage_sbas_signature.json` is written, NISAR GSLC SBAS must NOT be marked stale.
        fs::write(
            sbas_dir.join(NISAR_GSLC_SBAS_SIGNATURE_FILENAME),
            r#"{"schema_version":1,"signature":"sha256-nisar-valid"}"#,
        )
        .unwrap();
        let loaded_sbas_signed =
            find_latest_sbas_stack_qc(&canon).expect("discover signed nisar_sbas_qc.json");
        assert!(loaded_sbas_signed.nisar_sbas_signature_valid);
        assert_eq!(
            compute_sop02_stale_flags(&manifest, &empty_params, &loaded_sbas_signed),
            (false, false, false)
        );

        // `count_interferogram_pairs` must count `*_unw_phase_clip.tif` pairs.
        let mp_dir = sbas_dir.join("mintpy_ready");
        let p1 = mp_dir.join("NISAR_20260101_20260113");
        let p2 = mp_dir.join("NISAR_20260113_20260125");
        fs::create_dir_all(&p1).unwrap();
        fs::create_dir_all(&p2).unwrap();
        fs::write(p1.join("NISAR_20260101_20260113_unw_phase_clip.tif"), b"t").unwrap();
        fs::write(p2.join("NISAR_20260113_20260125_unw_phase_clip.tif"), b"t").unwrap();
        assert_eq!(count_interferogram_pairs(&mp_dir), Some(2));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn nisar_gslc_completed_mintpy_l3_has_zero_stale_even_under_nisar_l2_local_engine() {
        let (_tmp, _app_data, proj_root) = make_temp_pair();
        fs::create_dir_all(&proj_root).unwrap();
        let ws = _tmp.path().join("ws_gslc_l3");
        let pair_dir = ws.join("interferograms").join("NISAR_20260101_20260113");
        let mintpy_dir = ws.join("mintpy");
        let stages_dir = mintpy_dir.join(EOSTAGE_META_DIR).join(STAGES_SUBDIR);
        fs::create_dir_all(&pair_dir).unwrap();
        fs::create_dir_all(&stages_dir).unwrap();
        fs::create_dir_all(mintpy_dir.join("inputs")).unwrap();

        fs::write(
            pair_dir.join("NISAR_20260101_20260113_unw_phase.tif"),
            b"unw",
        )
        .unwrap();
        fs::write(pair_dir.join("NISAR_20260101_20260113_corr.tif"), b"cor").unwrap();
        fs::write(
            pair_dir.join("NISAR_20260101_20260113_nisar_mintpy_meta.json"),
            "{}",
        )
        .unwrap();

        let cfg = crate::nisar_l2_adapter::generate_nisar_mintpy_cfg(
            &crate::nisar_l2_adapter::NisarMintpyCfgOptions {
                rel_root: "../interferograms",
                manifest: None,
                has_conncomp_any: false,
                has_lv_phi: false,
                coh_based: true,
                min_coh: 0.45,
                keep_mst: true,
                ref_lalo: "auto",
                unwrap_method: "no",
                unwrap_conn_comp_min_area: None,
                unwrap_error_bridge_pts_radius: None,
                unwrap_error_ramp: None,
                weight_func: "var",
                mask_dataset: "coherence",
                mask_thresh: 0.4,
                tropo_method: "no",
                is_gslc: true,
                solid_earth_tides: false,
                deramp: "no",
                topographic_residual: false,
                topographic_residual_step_func_date: None,
                ..Default::default()
            },
        );
        assert!(cfg.contains("# EOStage-Source: nisar_l2_gslc"));
        fs::write(mintpy_dir.join("smallbaselineApp.cfg"), cfg).unwrap();

        // Seed stage markers using GSLC cfg_params (no GUNW ionosphere/frequency defaults).
        let recipe = find_recipe(InsarSopRecipeId::Sop04ExternalTimeseries);
        let effective_params = recipe_default_params(&recipe);
        let gslc_cfg_params = params_from_effective_map(&effective_params);
        assert_eq!(gslc_cfg_params.nisar_apply_ionosphere_correction, None);
        assert_eq!(gslc_cfg_params.nisar_frequency, None);

        let eff_root = locate_effective_input_root(&ws, &ws);
        let pair_sigs = collect_relative_pair_signature(&eff_root);
        assert!(!pair_sigs.is_empty());

        let mut prev_fp = "root".to_owned();
        for step in MINTPY_STAGE_ORDER {
            let fp = if *step == "load_data" {
                compute_stage_fingerprint_with_context(
                    step,
                    "root",
                    &pair_sigs,
                    &[],
                    &gslc_cfg_params,
                    None,
                    None,
                )
            } else {
                compute_stage_fingerprint_with_context(
                    step,
                    &prev_fp,
                    &[],
                    &[],
                    &gslc_cfg_params,
                    None,
                    None,
                )
            };
            fs::write(
                stages_dir.join(format!("{step}.done.json")),
                serde_json::json!({
                    "schema_version": 2,
                    "step": step,
                    "fingerprint": fp,
                    "prev_fingerprint": prev_fp,
                    "duration_ms": 40,
                    "completed_at": "2026-12-27T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
            prev_fp = fp;
        }
        fs::write(mintpy_dir.join("inputs").join("ifgramStack.h5"), b"h5").unwrap();
        fs::write(mintpy_dir.join("timeseries.h5"), b"ts").unwrap();
        fs::write(
            mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join("no_timeseries_source.h5"),
            b"no",
        )
        .unwrap();
        fs::write(mintpy_dir.join("timeseries_base.h5"), b"base").unwrap();
        fs::write(mintpy_dir.join(".eostage_pipeline_tropo"), b"no").unwrap();
        fs::write(
            mintpy_dir
                .join(EOSTAGE_META_DIR)
                .join(MODE_QUALITY_FILENAME),
            serde_json::json!({
                "contract_version": 2,
                "status": "PASS",
                "verdict_id": "vq_gslc_ok",
                "base_mode": "no",
                "corrected_mode": "no",
                "reasons": []
            })
            .to_string(),
        )
        .unwrap();

        let manifest = InsarProjectManifest {
            schema_version: INSAR_PROJECT_SCHEMA_VERSION,
            project_id: "nisar-gslc-l3-test".to_owned(),
            name: "NISAR GSLC L3".to_owned(),
            root_dir: proj_root.to_string_lossy().into_owned(),
            created_at: "2026-12-27T00:00:00Z".to_owned(),
            updated_at: "2026-12-27T00:00:00Z".to_owned(),
            active_recipe_id: InsarSopRecipeId::Sop04ExternalTimeseries,
            active_l2_engine: InsarL2EngineKind::NisarL2Local,
            linked_manifest_id: None,
            linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
            local_burst_inputs: None,
            local_sbas_inputs: None,
            remote_compute_binding: None,
            aoi_summary: None,
            param_overrides: BTreeMap::new(),
            runs: Vec::new(),
        };

        let reports = aggregate_stage_qc_reports(&manifest, &recipe, &effective_params, None);
        let qc: BTreeMap<_, _> = reports.iter().map(|r| (r.node_id.as_str(), r)).collect();
        for step in [
            "load_data",
            "modify_network",
            "reference_point",
            "correct_unwrap_error",
            "invert_network",
            "correct_troposphere",
            "post_process",
        ] {
            assert!(
                !qc[step].stale_due_to_override,
                "GSLC MintPy L3 stage `{step}` must not be marked stale"
            );
        }
        assert_eq!(qc["load_data"].status, StageQcStatus::Cached);
        assert_eq!(qc["invert_network"].status, StageQcStatus::Cached);
        assert_eq!(qc["correct_troposphere"].status, StageQcStatus::Skipped);
        assert_eq!(qc["post_process"].status, StageQcStatus::Pass);
    }

    #[test]
    fn custom_cfg_gacos_stage_qc_uses_resolved_gacos_dir_not_workspace_root() {
        let (_tmp, app_data, proj_root) = make_temp_pair();
        let state = InsarProjectRuntimeState::new();
        let ifg = IfgManifestRuntimeState::new();
        for (case_name, cfg_line, rel_gacos_dir) in [
            (
                "auto",
                "mintpy.troposphericDelay.gacosDir = auto\n",
                "mintpy/GACOS",
            ),
            (
                "explicit",
                "mintpy.troposphericDelay.gacosDir = ../custom_gacos\n",
                "custom_gacos",
            ),
        ] {
            let ws = _tmp.path().join(format!("gacos_cfg_{case_name}"));
            let mintpy_dir = ws.join("mintpy");
            let meta_dir = mintpy_dir.join(EOSTAGE_META_DIR);
            let stages_dir = meta_dir.join(STAGES_SUBDIR);
            fs::create_dir_all(&stages_dir).unwrap();
            fs::create_dir_all(mintpy_dir.join("inputs")).unwrap();
            fs::write(mintpy_dir.join("inputs").join("ifgramStack.h5"), b"h5").unwrap();
            fs::write(mintpy_dir.join("timeseries.h5"), b"h5").unwrap();
            fs::write(meta_dir.join("no_timeseries_source.h5"), b"h5").unwrap();
            fs::write(mintpy_dir.join("timeseries_base.h5"), b"h5").unwrap();
            fs::write(mintpy_dir.join(".eostage_pipeline_tropo"), b"gacos").unwrap();

            let pair_dir = ws.join("interferograms").join("20240101_20240113");
            fs::create_dir_all(&pair_dir).unwrap();
            fs::write(pair_dir.join("20240101_20240113_unw_phase.tif"), b"unw").unwrap();
            let pair_sigs = collect_relative_pair_signature(&locate_effective_input_root(&ws, &ws));

            // Intentionally place GACOS files ONLY in the resolved dir (NOT workspace/GACOS).
            let gacos_dir = ws.join(rel_gacos_dir);
            fs::create_dir_all(&gacos_dir).unwrap();
            fs::write(gacos_dir.join("20240101.ztd"), b"ztd").unwrap();
            fs::write(gacos_dir.join("20240101.ztd.rsc"), b"WIDTH 10\n").unwrap();
            let gacos_sigs = collect_gacos_signatures_for_dir(&gacos_dir);
            assert!(!ws.join("GACOS").exists());

            let cfg_text = format!("mintpy.troposphericDelay.method = gacos\n{cfg_line}");
            let cfg_path = mintpy_dir.join("smallbaselineApp.cfg");
            fs::write(&cfg_path, &cfg_text).unwrap();
            let (cfg_hash, cfg_tropo) = crate::insar_mintpy::compute_custom_cfg_context(&cfg_text);
            assert_eq!(cfg_tropo, "gacos");

            let sop02_recipe = builtin_sop_recipes()
                .into_iter()
                .find(|r| r.recipe_id == InsarSopRecipeId::Sop02LocalSbas)
                .unwrap();
            let cfg_params = params_from_effective_map(&recipe_default_params(&sop02_recipe));
            let mut prev_fp = "root".to_owned();
            let mut stages_json = Vec::new();
            for step in MINTPY_STAGE_ORDER {
                let ps: &[String] = if *step == "load_data" {
                    &pair_sigs
                } else {
                    &[]
                };
                let gs: &[String] = if *step == "correct_troposphere" {
                    &gacos_sigs
                } else {
                    &[]
                };
                let fp = compute_stage_fingerprint_with_context(
                    step,
                    &prev_fp,
                    ps,
                    gs,
                    &cfg_params,
                    Some(&cfg_tropo),
                    Some(&cfg_hash),
                );
                fs::write(
                    stages_dir.join(format!("{step}.done.json")),
                    serde_json::json!({
                        "schema_version": 2,
                        "step": step,
                        "fingerprint": fp,
                        "prev_fingerprint": prev_fp,
                        "duration_ms": 1000,
                        "completed_at": "2026-12-29T00:00:00Z",
                        "timeseries_base_sha256": null
                    })
                    .to_string(),
                )
                .unwrap();
                stages_json.push(serde_json::json!({
                    "step": step,
                    "status": "completed",
                    "fingerprint": fp,
                    "duration_ms": 1000,
                    "skipped_cached": false,
                    "finished_at": "2026-12-29T00:00:00Z"
                }));
                prev_fp = fp;
            }
            fs::write(
                meta_dir.join(RUN_STATUS_FILENAME),
                serde_json::json!({
                    "run_id": format!("run_gacos_{case_name}"),
                    "workspace_dir": ws.to_string_lossy(),
                    "mintpy_dir": mintpy_dir.to_string_lossy(),
                    "state": "completed",
                    "current_step": null,
                    "stages": stages_json,
                    "cfg_path": cfg_path.to_string_lossy(),
                    "timeseries_base_path": null,
                    "timeseries_base_sha256": null,
                    "peak_memory_bytes": null,
                    "custom_cfg_hash": cfg_hash,
                    "custom_cfg_tropo": cfg_tropo,
                    "error": null,
                    "logs_tail": [],
                    "updated_at": "2026-12-29T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();

            let case_proj_root = proj_root.join(case_name);
            fs::create_dir_all(&case_proj_root).unwrap();
            let created = create_project(
                &state,
                &app_data,
                &InsarProjectCreateRequest {
                    name: format!("gacos-cfg-{case_name}"),
                    root_dir: case_proj_root.to_string_lossy().into_owned(),
                    active_recipe_id: Some(InsarSopRecipeId::Sop02LocalSbas),
                    active_l2_engine: Some(InsarL2EngineKind::RustLocal),
                    linked_manifest_id: None,
                    linked_mintpy_workspace_dir: Some(ws.to_string_lossy().into_owned()),
                    aoi_summary: None,
                },
            )
            .unwrap();
            let insp = inspect_project(
                &state,
                &ifg,
                &app_data,
                &InsarProjectInspectRequest {
                    project_id: Some(created.project_id),
                    root_dir: None,
                },
            )
            .unwrap();
            let tropo = insp
                .qc_reports
                .iter()
                .find(|r| r.node_id == "correct_troposphere")
                .unwrap();
            assert!(
                !tropo.stale_due_to_override,
                "custom cfg ({case_name}) GACOS stage must not be falsely flagged stale"
            );
            assert_eq!(tropo.status, StageQcStatus::Pass);
        }
    }
}
