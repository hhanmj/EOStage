//! Deterministic Agent boundary; the model cannot call application commands directly.

pub mod adapters;
pub mod aoi;
pub mod artifact_spill;
pub mod bench_pilot;
pub mod catalog;
pub mod checkpoint;
pub mod citation;
pub mod compaction;
pub mod compute_target;
pub mod context_sanitize;
pub mod control_plane_protocol;
pub mod data_uri;
pub mod error_prescriptions;
pub mod eval_harness;
pub mod executor;
pub mod fact_verifier;
pub mod geo_compute;
pub mod goal_manifest;
pub mod guardrails;
pub mod headless_cli;
pub mod history;
pub mod host;
pub mod insar_engine_adapter;
pub mod insar_knowledge;
pub mod ledger;
pub mod lineage_export;
pub mod lineage_fingerprint;
pub mod local_files;
pub mod message_dir;
pub mod outbound;
pub mod permission;
pub mod physics_guard;
pub mod plan;
pub mod pullback_validator;
pub mod remote_job_ledger;
pub mod remote_transport;
pub mod run;
pub mod script_artifact;
pub mod semver_gate;
pub mod session;
pub mod skill_catalog;
pub mod skill_pack;
pub mod slurm_controller;
pub mod steer;
pub mod subagent_verify;
pub mod turn_guard;
pub mod web;
pub mod wsl2_target;
pub mod wsl2_transport;

pub use insar_store::{
    read_workspace_manifest, sha256_hex_of_str, write_workspace_manifest_atomic, AgentApprovalRow,
    AgentPlanRow, CreateWorkspaceRequest, DataMountAccessMode, StoreError, TaskStore,
    UpdateWorkspaceRequest, UpsertDataMountRequest, WorkspaceDataMount, WorkspaceManifest,
    WorkspaceRecord, WorkspaceSpatialContext, DEFAULT_BASEMAP_ID, DEFAULT_SCRATCH_MOUNT_ALIAS,
    DEFAULT_WORKSPACE_ID, DEFAULT_WORKSPACE_TARGET_ID, WORKSPACE_MANIFEST_REL_PATH,
};
