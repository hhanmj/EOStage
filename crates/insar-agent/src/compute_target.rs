//! Control Plane execution target protocol (`ComputeTarget`).
//!
//! Defines the synchronous execution boundary between the Agent harness and
//! pluggable compute backends (`LocalHost`, `RemoteSshSlurm`, `CloudGee`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::data_uri::DataURI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    /// Default: scientific compute runs without external network access.
    #[default]
    Deny,
    /// Loopback access only (e.g., local tile or catalog proxy).
    AllowLocalhost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeTargetKind {
    LocalHost,
    RemoteSshSlurm,
    CloudGee,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountBinding {
    pub alias: String,
    pub uri: DataURI,
    pub read_only: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvFingerprint {
    pub kind: String,
    pub name: String,
    pub python_version: String,
    #[serde(default)]
    pub key_packages: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeExecutionRequest {
    pub run_id: String,
    pub workspace_id: String,
    pub script_path: DataURI,
    pub working_dir: DataURI,
    #[serde(default)]
    pub read_only_mounts: Vec<MountBinding>,
    pub scratch_outputs_dir: DataURI,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_profile: Option<String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// Non-sensitive parameters only; target implementations must reject
    /// credential or runtime-control keys.
    #[serde(default)]
    pub extra_env: BTreeMap<String, String>,
    #[serde(default)]
    pub network_policy: NetworkPolicy,
    pub timeout_ms: u64,
    pub max_scratch_bytes: u64,
    pub max_scratch_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeExecutionResult {
    pub run_id: String,
    pub target_id: String,
    pub exit_code: i32,
    pub timed_out: bool,
    pub cancelled: bool,
    pub duration_ms: u64,
    pub stdout_dehydrated: String,
    pub stderr_dehydrated: String,
    pub env_fingerprint: EnvFingerprint,
    #[serde(default)]
    pub produced_artifacts: Vec<DataURI>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeCapabilities {
    pub target_id: String,
    pub kind: ComputeTargetKind,
    pub supports_gpu: bool,
    pub supports_network_isolation: bool,
    pub supported_uri_schemes: Vec<String>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ComputeTargetError {
    #[error("URI scheme '{0}' is not supported by this compute target")]
    UnsupportedUriScheme(String),
    #[error("compute target denied access to path: {0}")]
    AccessDenied(String),
    #[error("invalid compute execution request: {0}")]
    InvalidRequest(String),
    #[error("compute target environment unavailable: {0}")]
    EnvironmentUnavailable(String),
    #[error("compute execution failed: {0}")]
    ExecutionFailed(String),
    #[error("compute target is unavailable: {0}")]
    TargetUnavailable(String),
}

/// Synchronous compute backend trait aligned with `insar-agent`'s sync engine.
/// Remote or cloud targets drive their own runtimes or blocking channels inside
/// their implementation.
pub trait ComputeTarget: Send + Sync {
    fn target_id(&self) -> &str;
    fn capabilities(&self) -> ComputeCapabilities;
    fn resolve_uri(&self, uri: &DataURI) -> Result<PathBuf, ComputeTargetError>;
    fn execute(
        &self,
        req: &ComputeExecutionRequest,
        cancel_flag: &Arc<AtomicBool>,
    ) -> Result<ComputeExecutionResult, ComputeTargetError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubTarget;

    impl ComputeTarget for StubTarget {
        fn target_id(&self) -> &str {
            "stub-local"
        }

        fn capabilities(&self) -> ComputeCapabilities {
            ComputeCapabilities {
                target_id: "stub-local".to_owned(),
                kind: ComputeTargetKind::LocalHost,
                supports_gpu: false,
                supports_network_isolation: true,
                supported_uri_schemes: vec!["file".to_owned()],
            }
        }

        fn resolve_uri(&self, uri: &DataURI) -> Result<PathBuf, ComputeTargetError> {
            match uri {
                DataURI::File { path } => Ok(path.clone()),
                other => Err(ComputeTargetError::UnsupportedUriScheme(
                    other.scheme().to_owned(),
                )),
            }
        }

        fn execute(
            &self,
            req: &ComputeExecutionRequest,
            cancel_flag: &Arc<AtomicBool>,
        ) -> Result<ComputeExecutionResult, ComputeTargetError> {
            let cancelled = cancel_flag.load(std::sync::atomic::Ordering::Acquire);
            Ok(ComputeExecutionResult {
                run_id: req.run_id.clone(),
                target_id: self.target_id().to_owned(),
                exit_code: if cancelled { 130 } else { 0 },
                timed_out: false,
                cancelled,
                duration_ms: 12,
                stdout_dehydrated: "ok".to_owned(),
                stderr_dehydrated: String::new(),
                env_fingerprint: EnvFingerprint {
                    kind: "venv".to_owned(),
                    name: "py311".to_owned(),
                    python_version: "3.11.9".to_owned(),
                    key_packages: BTreeMap::from([("numpy".to_owned(), "2.0.0".to_owned())]),
                },
                produced_artifacts: vec![req.scratch_outputs_dir.clone()],
            })
        }
    }

    #[test]
    fn compute_target_trait_is_object_safe_and_roundtrips_json() {
        let target: Arc<dyn ComputeTarget> = Arc::new(StubTarget);
        assert_eq!(target.target_id(), "stub-local");
        assert_eq!(target.capabilities().kind, ComputeTargetKind::LocalHost);

        let req = ComputeExecutionRequest {
            run_id: "run_1".to_owned(),
            workspace_id: "workspace-default".to_owned(),
            script_path: DataURI::parse("file:///ws/scripts/calc.py").unwrap(),
            working_dir: DataURI::parse("file:///ws/scratch").unwrap(),
            read_only_mounts: vec![MountBinding {
                alias: "raw_s1".to_owned(),
                uri: DataURI::parse("file:///mnt/raw_s1").unwrap(),
                read_only: true,
            }],
            scratch_outputs_dir: DataURI::parse("file:///ws/scratch/outputs").unwrap(),
            env_profile: Some("geo".to_owned()),
            extra_args: vec!["--band".to_owned(), "1".to_owned()],
            extra_env: BTreeMap::new(),
            network_policy: NetworkPolicy::Deny,
            timeout_ms: 60_000,
            max_scratch_bytes: 1024 * 1024,
            max_scratch_files: 64,
        };
        let encoded_req = serde_json::to_string(&req).unwrap();
        let decoded_req: ComputeExecutionRequest = serde_json::from_str(&encoded_req).unwrap();
        assert_eq!(req, decoded_req);

        let cancel = Arc::new(AtomicBool::new(false));
        let result = target.execute(&decoded_req, &cancel).unwrap();
        assert_eq!(result.exit_code, 0);
        assert!(!result.cancelled);

        let encoded_res = serde_json::to_string(&result).unwrap();
        let decoded_res: ComputeExecutionResult = serde_json::from_str(&encoded_res).unwrap();
        assert_eq!(result, decoded_res);

        let remote_uri = DataURI::parse("gee://COPERNICUS/S2_SR").unwrap();
        assert_eq!(
            target.resolve_uri(&remote_uri),
            Err(ComputeTargetError::UnsupportedUriScheme("gee".to_owned()))
        );
    }
}
