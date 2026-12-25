//! Deterministic Agent boundary; the model cannot call application commands directly.

pub mod aoi;
pub mod catalog;
pub mod citation;
pub mod compute_target;
pub mod context_sanitize;
pub mod data_uri;
pub mod eval_harness;
pub mod executor;
pub mod fact_verifier;
pub mod geo_compute;
pub mod goal_manifest;
pub mod guardrails;
pub mod history;
pub mod host;
pub mod insar_knowledge;
pub mod ledger;
pub mod local_files;
pub mod message_dir;
pub mod outbound;
pub mod permission;
pub mod plan;
pub mod run;
pub mod session;
pub mod turn_guard;
pub mod web;

pub use insar_store::{AgentApprovalRow, AgentPlanRow};
