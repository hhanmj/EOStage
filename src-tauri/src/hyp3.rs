//! Native Tauri orchestrator, atomic persistence, and resumable S3 background
//! downloader for ASF HyP3 cloud on-demand processing.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
#[cfg(any(not(target_os = "linux"), test))]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use insar_application_service::{
    ApplicationServiceError, RecordExternalDownloadTaskRequest, RecordedExternalDownloadTask,
};
use insar_core::storage_guard::DiskLowPolicy;
use insar_core::ProxyPolicy;
use insar_download::disk_guard::{default_free_space_probe, disk_low_reason};
use insar_download::{
    current_earthdata_credential_fingerprint, desktop_earthdata_readiness, finalize_part,
    open_part_for_transfer, part_path, resolve_earthdata_bearer_token_with_proxy,
    EarthdataBearerTokenError, EarthdataCredentialReadiness, FilePreparation,
    ResolvedEarthdataBearerToken,
};
use insar_provider::hyp3::{
    classify_hyp3_archive_entries, compute_perpendicular_baselines_zero_doppler,
    fetch_cmr_orbit_state_vectors, sanitize_hyp3_segment, validate_and_estimate_jobs,
    validate_hyp3_download_url, Hyp3BaselineStackResult, Hyp3BatchValidation, Hyp3Client,
    Hyp3CostTable, Hyp3Deployment, Hyp3Error, Hyp3JobRecord, Hyp3JobType, Hyp3ListJobsQuery,
    Hyp3ListJobsResult, Hyp3NewJobRequest, Hyp3ProductManifest, Hyp3StatusCode,
    Hyp3SubmitReconciliation, Hyp3UserProfile, OrbitStateVectorSample, MAX_CMR_BASELINE_GRANULES,
};
use insar_provider::network_proxy::blocking_builder_with_proxy;
use reqwest::header::{
    CONTENT_ENCODING, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_RANGE, LAST_MODIFIED, LOCATION, RANGE,
    USER_AGENT,
};
use reqwest::{redirect, StatusCode};
use ring::digest;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ShellError;

const HYP3_PREFS_FILENAME: &str = "hyp3_prefs.v1.json";
pub(crate) const HYP3_JOBS_FILENAME: &str = "hyp3_jobs.v1.json";
const HYP3_STORE_SCHEMA_VERSION: u32 = 1;
const S3_USER_AGENT: &str = concat!("EOStage/", env!("CARGO_PKG_VERSION"), " (HyP3-Download)");
const S3_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const S3_IDLE_READ_TIMEOUT: Duration = Duration::from_secs(45);
const S3_MAX_REDIRECT_HOPS: usize = 3;
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
const SPEED_EMA_WINDOW_SECS: f64 = 0.5;
const MAX_CONCURRENT_S3_DOWNLOADS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct DownloadKey {
    destination_path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DownloadIdentity {
    deployment: Hyp3Deployment,
    job_id: String,
    filename: String,
    size: Option<u64>,
    object_url: String,
    s3_bucket: Option<String>,
    s3_key: Option<String>,
}

impl DownloadIdentity {
    fn from_job_file(
        deployment: Hyp3Deployment,
        job_id: &str,
        file: &insar_provider::hyp3::Hyp3JobFile,
    ) -> Self {
        let mut object_url = reqwest::Url::parse(&file.url).ok();
        if let Some(url) = object_url.as_mut() {
            let version = url
                .query_pairs()
                .find(|(key, _)| {
                    key.eq_ignore_ascii_case("versionId") || key.eq_ignore_ascii_case("version_id")
                })
                .map(|(_, value)| value.into_owned());
            url.set_query(None);
            url.set_fragment(None);
            if let Some(version) = version {
                url.query_pairs_mut().append_pair("versionId", &version);
            }
        }
        Self {
            deployment,
            job_id: job_id.to_owned(),
            filename: file.filename.clone(),
            size: file.size,
            object_url: object_url
                .map(|url| url.to_string())
                .unwrap_or_else(|| file.url.clone()),
            s3_bucket: file.s3.as_ref().map(|value| value.bucket.clone()),
            s3_key: file.s3.as_ref().map(|value| value.key.clone()),
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3Prefs {
    #[serde(default)]
    pub deployment: Hyp3Deployment,
    #[serde(default)]
    pub default_output_dir: Option<String>,
    #[serde(default = "default_true")]
    pub anonymize_remote_job_name: bool,
    #[serde(default)]
    pub auto_download_succeeded: bool,
}

impl Default for Hyp3Prefs {
    fn default() -> Self {
        Self {
            deployment: Hyp3Deployment::default(),
            default_output_dir: None,
            anonymize_remote_job_name: true,
            auto_download_succeeded: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3LocalDownloadRecord {
    pub saved_path: String,
    pub bytes_written: u64,
    pub downloaded_at: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub exists_on_disk: bool,
    #[serde(default)]
    pub product_manifest: Option<Hyp3ProductManifest>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3TrackedJob {
    pub deployment: Hyp3Deployment,
    pub job: Hyp3JobRecord,
    pub last_synced_at: String,
    #[serde(default)]
    pub local_project_name: Option<String>,
    #[serde(default)]
    pub local_downloads: BTreeMap<String, Hyp3LocalDownloadRecord>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Hyp3PersistedStore {
    pub(crate) schema_version: u32,
    #[serde(default)]
    pub(crate) jobs: Vec<Hyp3TrackedJob>,
    #[serde(default)]
    pub(crate) materialized_workspaces: Vec<String>,
    #[serde(default)]
    pub(crate) job_name_aliases: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3DownloadProgress {
    pub deployment: Hyp3Deployment,
    pub job_id: String,
    pub filename: String,
    pub status: String, // "downloading" | "completed" | "completed_with_task_error" | "cancelled" | "failed"
    pub bytes_downloaded: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub local_path: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub destination_path: Option<String>,
    #[serde(default)]
    pub file_saved: bool,
    #[serde(default)]
    pub task_recorded: bool,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub task_record_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3StateSnapshot {
    pub earthdata_readiness: EarthdataCredentialReadiness,
    pub prefs: Hyp3Prefs,
    pub jobs: Vec<Hyp3TrackedJob>,
    pub active_downloads: Vec<Hyp3DownloadProgress>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3AccountAndCosts {
    pub user: Hyp3UserProfile,
    pub costs: Hyp3CostTable,
    #[serde(default)]
    pub costs_from_server: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3ValidateResponse {
    pub validation: Hyp3BatchValidation,
    pub server_validated_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hyp3LocalPersistenceStatus {
    NotNeeded,
    Persisted,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3SubmitResponse {
    pub submitted_jobs: Vec<Hyp3TrackedJob>,
    pub confirmed_job_ids: Vec<String>,
    pub total_credits_estimated: f64,
    pub partial_error: Option<String>,
    pub failed_from_index: Option<usize>,
    pub local_persistence_status: Hyp3LocalPersistenceStatus,
    pub local_persistence_error: Option<String>,
    pub reconciliation_required: bool,
    pub reconciliation_chunks: Vec<Hyp3SubmitReconciliation>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3SyncResponse {
    pub jobs: Vec<Hyp3TrackedJob>,
    pub truncated: bool,
    pub synced_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3DownloadStartResponse {
    pub progress: Hyp3DownloadProgress,
    pub already_downloaded: bool,
    #[serde(default)]
    pub file_saved: bool,
    #[serde(default)]
    pub task_recorded: bool,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub task_record_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3OpenDirRequest {
    pub deployment: Hyp3Deployment,
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub workspace_dir: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3OpenDirResult {
    pub opened_dir: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3LocalProductDetails {
    pub job_id: String,
    pub filename: String,
    pub saved_path: String,
    pub file_size_bytes: u64,
    pub reference_granule: Option<String>,
    pub secondary_granule: Option<String>,
    pub reference_date: Option<String>,
    pub secondary_date: Option<String>,
    pub pass_direction: Option<String>,
    pub bperp_m: Option<f64>,
    pub heading_deg: Option<f64>,
    pub looks: Option<String>,
    pub dem_source: Option<String>,
    pub unwrapping_type: Option<String>,
    pub water_mask: Option<bool>,
    pub radar_lines: Option<u32>,
    pub radar_samples: Option<u32>,
    pub quicklook_png_data_url: Option<String>,
    pub product_manifest: Option<Hyp3ProductManifest>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hyp3MintpyTropoMethod {
    #[default]
    Pyaps,
    Opera,
    Gacos,
    HeightCorrelation,
    No,
}

impl Hyp3MintpyTropoMethod {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Pyaps => "pyaps",
            Self::Opera => "opera",
            Self::Gacos => "gacos",
            Self::HeightCorrelation => "height_correlation",
            Self::No => "no",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hyp3MintpyUnwrapErrorMethod {
    #[default]
    No,
    Bridging,
    PhaseClosure,
    BridgingPhaseClosure,
}

impl Hyp3MintpyUnwrapErrorMethod {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Bridging => "bridging",
            Self::PhaseClosure => "phase_closure",
            Self::BridgingPhaseClosure => "bridging+phase_closure",
        }
    }

    pub(crate) const fn requires_conncomp(self) -> bool {
        matches!(self, Self::Bridging | Self::BridgingPhaseClosure)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3PrepareMintpyWorkspaceRequest {
    pub deployment: Hyp3Deployment,
    pub batch_name: String,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default)]
    pub use_gacos: bool,
    #[serde(default)]
    pub tropo_method: Option<Hyp3MintpyTropoMethod>,
    #[serde(default)]
    pub unwrap_error_method: Option<Hyp3MintpyUnwrapErrorMethod>,
    #[serde(default)]
    pub coherence_threshold: Option<f64>,
    #[serde(default)]
    pub reference_lalo: Option<String>,
}

impl Hyp3PrepareMintpyWorkspaceRequest {
    fn resolved_tropo_method(&self) -> Hyp3MintpyTropoMethod {
        self.tropo_method.unwrap_or(if self.use_gacos {
            Hyp3MintpyTropoMethod::Gacos
        } else {
            Hyp3MintpyTropoMethod::Pyaps
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3MintpyWorkspaceResult {
    pub workspace_dir: String,
    pub unpacked_pair_count: usize,
    pub total_pair_count: usize,
    pub valid_bperp_count: usize,
    pub cfg_path: String,
    pub prep_script_path: String,
    pub bperp_file_path: String,
    pub plot_script_path: String,
    pub run_script_sh_path: String,
    pub run_script_ps1_path: String,
    pub generated_files: Vec<String>,
    pub warnings: Vec<String>,
}

struct ActiveDownloadEntry {
    cancel_flag: Arc<AtomicBool>,
    identity: DownloadIdentity,
    progress: Hyp3DownloadProgress,
}

const MAX_ORBIT_SV_CACHE: usize = 2_000;

struct OrbitSvCache {
    map: HashMap<String, OrbitStateVectorSample>,
    order: VecDeque<String>,
}

impl OrbitSvCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn insert(&mut self, key: String, sample: OrbitStateVectorSample) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.map.entry(key.clone())
        {
            entry.insert(sample);
            return;
        }
        while self.map.len() >= MAX_ORBIT_SV_CACHE {
            let Some(evicted) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&evicted);
        }
        self.order.push_back(key.clone());
        self.map.insert(key, sample);
    }
}

pub type ExternalTaskRecorder = Arc<
    dyn Fn(
            RecordExternalDownloadTaskRequest,
        ) -> Result<RecordedExternalDownloadTask, ApplicationServiceError>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct Hyp3RuntimeState {
    io_lock: Arc<Mutex<()>>,
    token_cache: Arc<Mutex<Option<ResolvedEarthdataBearerToken>>>,
    downloads: Arc<Mutex<HashMap<DownloadKey, ActiveDownloadEntry>>>,
    orbit_sv_cache: Arc<Mutex<OrbitSvCache>>,
    manifest_state: crate::ifg_manifest::IfgManifestRuntimeState,
    #[cfg(test)]
    reuse_verification_barrier: Arc<std::sync::Barrier>,
}

impl Default for Hyp3RuntimeState {
    fn default() -> Self {
        Self::new()
    }
}

impl Hyp3RuntimeState {
    pub fn new() -> Self {
        Self::new_with_manifest(crate::ifg_manifest::IfgManifestRuntimeState::new())
    }

    pub fn new_with_manifest(manifest_state: crate::ifg_manifest::IfgManifestRuntimeState) -> Self {
        Self {
            io_lock: Arc::new(Mutex::new(())),
            token_cache: Arc::new(Mutex::new(None)),
            downloads: Arc::new(Mutex::new(HashMap::new())),
            orbit_sv_cache: Arc::new(Mutex::new(OrbitSvCache::new())),
            manifest_state,
            #[cfg(test)]
            reuse_verification_barrier: Arc::new(std::sync::Barrier::new(1)),
        }
    }

    pub fn invalidate_token_cache(&self) {
        let mut guard = self
            .token_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = None;
    }

    pub fn cancel_all_downloads(&self) {
        let guard = self
            .downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in guard.values() {
            entry.cancel_flag.store(true, Ordering::SeqCst);
        }
    }

    /// Strict zero-write authorization check against recorded materialized workspaces.
    pub(crate) fn is_authorized_materialized_workspace(
        &self,
        data_dir: &Path,
        candidate_canon: &Path,
    ) -> bool {
        let _io = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(store) = load_store_unlocked(data_dir) else {
            return false;
        };
        store
            .materialized_workspaces
            .iter()
            .any(|recorded| fs::canonicalize(recorded).is_ok_and(|c| c == candidate_canon))
    }

    pub fn get_state(&self, data_dir: &Path) -> Result<Hyp3StateSnapshot, ShellError> {
        let _io = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prefs = load_prefs_unlocked(data_dir)?;
        let mut store = load_store_unlocked(data_dir)?;
        refresh_local_existence(&mut store.jobs);
        let active_downloads = self.snapshot_downloads();
        Ok(Hyp3StateSnapshot {
            earthdata_readiness: desktop_earthdata_readiness(),
            prefs,
            jobs: store.jobs,
            active_downloads,
        })
    }

    pub fn save_prefs(
        &self,
        data_dir: &Path,
        mut prefs: Hyp3Prefs,
    ) -> Result<Hyp3Prefs, ShellError> {
        if let Some(dir) = prefs.default_output_dir.as_deref() {
            let trimmed = dir.trim();
            if trimmed.is_empty() {
                prefs.default_output_dir = None;
            } else {
                validate_output_dir(trimmed, cfg!(test))?;
                prefs.default_output_dir = Some(trimmed.to_owned());
            }
        }
        let _io = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_atomic_json(&data_dir.join(HYP3_PREFS_FILENAME), &prefs)?;
        Ok(prefs)
    }

    pub fn refresh_account_and_costs(
        &self,
        deployment: Hyp3Deployment,
        proxy_policy: ProxyPolicy,
    ) -> Result<Hyp3AccountAndCosts, ShellError> {
        let client = Hyp3Client::new(deployment, proxy_policy).map_err(hyp3_err_to_shell)?;
        let user = self.with_bearer_retry(proxy_policy, |token| client.get_user(token))?;
        let (costs, costs_from_server) = match client.get_costs() {
            Ok(c) => (c, true),
            Err(_) => (Hyp3CostTable::default_fallback(), false),
        };
        Ok(Hyp3AccountAndCosts {
            user,
            costs,
            costs_from_server,
        })
    }

    pub fn validate_jobs(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        jobs: &[Hyp3NewJobRequest],
        proxy_policy: ProxyPolicy,
    ) -> Result<Hyp3ValidateResponse, ShellError> {
        let outbound_jobs = self.validation_outbound_jobs(data_dir, deployment, jobs)?;
        let client = Hyp3Client::new(deployment, proxy_policy).map_err(hyp3_err_to_shell)?;
        let costs = client
            .get_costs()
            .unwrap_or_else(|_| Hyp3CostTable::default_fallback());
        let validation =
            validate_and_estimate_jobs(&outbound_jobs, &costs).map_err(hyp3_err_to_shell)?;
        let validated = self.with_bearer_retry(proxy_policy, |token| {
            client.validate_jobs(token, &validation.normalized_jobs)
        })?;
        Ok(Hyp3ValidateResponse {
            server_validated_count: validated.len(),
            validation,
        })
    }

    fn validation_outbound_jobs(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        jobs: &[Hyp3NewJobRequest],
    ) -> Result<Vec<Hyp3NewJobRequest>, ShellError> {
        let anonymize = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            load_prefs_unlocked(data_dir)?.anonymize_remote_job_name
        };
        Ok(if anonymize {
            anonymize_job_batch(deployment, jobs).0
        } else {
            jobs.to_vec()
        })
    }

    pub fn submit_jobs(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        jobs: &[Hyp3NewJobRequest],
        proxy_policy: ProxyPolicy,
    ) -> Result<Hyp3SubmitResponse, ShellError> {
        let prefs = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            load_prefs_unlocked(data_dir)?
        };

        let (outbound_jobs, local_name_by_idx, alias_pairs) = if prefs.anonymize_remote_job_name {
            anonymize_job_batch(deployment, jobs)
        } else {
            let local_names = jobs
                .iter()
                .map(|j| {
                    hyp3_job_request_name(j)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .collect();
            (jobs.to_vec(), local_names, Vec::new())
        };

        let client = Hyp3Client::new(deployment, proxy_policy).map_err(hyp3_err_to_shell)?;
        let costs = client
            .get_costs()
            .unwrap_or_else(|_| Hyp3CostTable::default_fallback());
        let validation =
            validate_and_estimate_jobs(&outbound_jobs, &costs).map_err(hyp3_err_to_shell)?;

        let mut token_entry = self.acquire_bearer_token(proxy_policy, false)?;
        let mut user_res = client.get_user(token_entry.expose_token());
        if matches!(user_res, Err(ref err) if err.is_unauthorized()) {
            self.invalidate_token_cache();
            if !token_entry.from_static_token {
                token_entry = self.acquire_bearer_token(proxy_policy, true)?;
                user_res = client.get_user(token_entry.expose_token());
            }
        }
        let user = user_res.map_err(hyp3_err_to_shell)?;
        enforce_credit_quota(&user, validation.total_credits)?;

        let mut outcome =
            client.submit_jobs(token_entry.expose_token(), &validation.normalized_jobs);
        if outcome.submitted_jobs.is_empty()
            && outcome
                .partial_error
                .as_ref()
                .is_some_and(Hyp3Error::is_unauthorized)
        {
            self.invalidate_token_cache();
            if !token_entry.from_static_token {
                token_entry = self.acquire_bearer_token(proxy_policy, true)?;
                outcome =
                    client.submit_jobs(token_entry.expose_token(), &validation.normalized_jobs);
            }
        }

        if outcome.submitted_jobs.is_empty() && outcome.reconciliation_chunks.is_empty() {
            if let Some(err) = outcome.partial_error {
                return Err(hyp3_err_to_shell(err));
            }
        }

        let now = now_rfc3339();
        let local_name_by_remote: HashMap<String, Option<String>> = outbound_jobs
            .iter()
            .zip(local_name_by_idx.iter())
            .filter_map(|(job, local_name)| {
                hyp3_job_request_name(job)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(|name| (name.to_owned(), local_name.clone()))
            })
            .collect();
        let mut id_aliases: Vec<(String, String)> = alias_pairs;
        let tracked_new: Vec<Hyp3TrackedJob> = outcome
            .submitted_jobs
            .into_iter()
            .enumerate()
            .map(|(idx, job)| {
                let local_project_name = job
                    .name
                    .as_ref()
                    .and_then(|remote_name| local_name_by_remote.get(remote_name))
                    .cloned()
                    .flatten()
                    .or_else(|| {
                        local_name_by_idx
                            .get(idx)
                            .cloned()
                            .flatten()
                            .or_else(|| job.name.clone())
                    });
                if let Some(ref orig_name) = local_project_name {
                    id_aliases.push((job.job_id.clone(), orig_name.clone()));
                }
                Hyp3TrackedJob {
                    deployment,
                    job,
                    last_synced_at: now.clone(),
                    local_project_name,
                    local_downloads: BTreeMap::new(),
                }
            })
            .collect();

        let reconciliation_chunks = outcome.reconciliation_chunks;
        let reconciliation_required = !reconciliation_chunks.is_empty();
        let confirmed_job_ids = outcome.confirmed_job_ids;
        let mut local_persistence_status = Hyp3LocalPersistenceStatus::NotNeeded;
        let mut local_persistence_error = None;
        if !tracked_new.is_empty() {
            let persistence_result = (|| -> Result<(), ShellError> {
                let _io = self
                    .io_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut store = load_store_unlocked(data_dir)?;
                for (key, local_name) in id_aliases {
                    store
                        .job_name_aliases
                        .insert(key.clone(), local_name.clone());
                    if key.starts_with("eo-") {
                        store
                            .job_name_aliases
                            .insert(deployment_alias_key(deployment, &key), local_name);
                    }
                }
                trim_alias_map(&mut store.job_name_aliases, 1_000);
                merge_tracked_jobs(
                    &mut store.jobs,
                    deployment,
                    &tracked_new,
                    false,
                    &store.job_name_aliases,
                );
                write_atomic_json(&data_dir.join(HYP3_JOBS_FILENAME), &store)
            })();
            match persistence_result {
                Ok(()) => local_persistence_status = Hyp3LocalPersistenceStatus::Persisted,
                Err(err) => {
                    local_persistence_status = Hyp3LocalPersistenceStatus::Failed;
                    local_persistence_error = Some(err.context.unwrap_or(err.message_key));
                }
            }
        }

        Ok(Hyp3SubmitResponse {
            submitted_jobs: tracked_new,
            confirmed_job_ids,
            total_credits_estimated: validation.total_credits,
            partial_error: outcome.partial_error.map(|e| e.to_string()),
            failed_from_index: outcome.failed_from_index,
            local_persistence_status,
            local_persistence_error,
            reconciliation_required,
            reconciliation_chunks,
        })
    }

    /// Read-only cloud listing for Agent calls: no Store reconciliation or
    /// automatic downloads are performed.
    pub fn list_jobs_for_agent(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        query: &Hyp3ListJobsQuery,
        proxy_policy: ProxyPolicy,
    ) -> Result<Hyp3ListJobsResult, ShellError> {
        let resolved_name = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let store = load_store_unlocked(data_dir)?;
            query.name.as_deref().and_then(|name| {
                resolve_remote_name_filters(name, deployment, &store.job_name_aliases, &store.jobs)
                    .into_iter()
                    .next()
            })
        };
        let query = Hyp3ListJobsQuery {
            name: resolved_name.or_else(|| query.name.clone()),
            ..query.clone()
        };
        let client = Hyp3Client::new(deployment, proxy_policy).map_err(hyp3_err_to_shell)?;
        self.with_bearer_retry(proxy_policy, |token| client.list_jobs(token, &query))
    }

    pub fn sync_jobs(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        name_filter: Option<String>,
        proxy_policy: ProxyPolicy,
        recorder: Option<ExternalTaskRecorder>,
    ) -> Result<Hyp3SyncResponse, ShellError> {
        let (
            resolved_name_filters,
            requested_name_filter,
            auto_download_enabled,
            has_output_dir,
            aliases,
        ) = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prefs = load_prefs_unlocked(data_dir)?;
            let store = load_store_unlocked(data_dir)?;
            let mapped = name_filter.as_deref().map(|requested| {
                resolve_remote_name_filters(
                    requested,
                    deployment,
                    &store.job_name_aliases,
                    &store.jobs,
                )
            });
            let out_ready = prefs
                .default_output_dir
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty());
            (
                mapped,
                name_filter.clone().filter(|value| !value.trim().is_empty()),
                prefs.auto_download_succeeded,
                out_ready,
                store.job_name_aliases,
            )
        };

        let client = Hyp3Client::new(deployment, proxy_policy).map_err(hyp3_err_to_shell)?;
        let query_names = if requested_name_filter.is_none() {
            vec![None]
        } else {
            resolved_name_filters
                .as_deref()
                .unwrap_or_default()
                .iter()
                .cloned()
                .map(Some)
                .collect::<Vec<_>>()
        };
        let mut listed_by_id = HashMap::new();
        let mut truncated = false;
        for query_name in query_names {
            let query = Hyp3ListJobsQuery {
                name: query_name,
                ..Hyp3ListJobsQuery::default()
            };
            let listed =
                self.with_bearer_retry(proxy_policy, |token| client.list_jobs(token, &query))?;
            truncated |= listed.truncated;
            for job in listed.jobs {
                listed_by_id.insert(job.job_id.clone(), job);
            }
        }
        let listed_jobs = listed_by_id.into_values().collect::<Vec<_>>();
        let now = now_rfc3339();
        let listed_ids: HashSet<String> =
            listed_jobs.iter().map(|job| job.job_id.clone()).collect();
        let incoming: Vec<Hyp3TrackedJob> = listed_jobs
            .into_iter()
            .map(|job| Hyp3TrackedJob {
                deployment,
                job,
                last_synced_at: now.clone(),
                local_project_name: None,
                local_downloads: BTreeMap::new(),
            })
            .collect();

        // Persist updated store inside a tight `io_lock` scope, then drop lock completely
        // Release the store lock before invoking `start_file_download` to avoid self-deadlock.
        let jobs_snapshot = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut store = load_store_unlocked(data_dir)?;
            merge_tracked_jobs(
                &mut store.jobs,
                deployment,
                &incoming,
                requested_name_filter.is_none() && !truncated,
                &store.job_name_aliases,
            );
            refresh_local_existence(&mut store.jobs);
            write_atomic_json(&data_dir.join(HYP3_JOBS_FILENAME), &store)?;
            store.jobs
        };

        let response_jobs = match (
            requested_name_filter.as_deref(),
            resolved_name_filters.as_deref(),
        ) {
            (Some(requested), Some(remote_names)) => jobs_snapshot
                .iter()
                .filter(|tracked| {
                    tracked.deployment == deployment
                        && listed_ids.contains(&tracked.job.job_id)
                        && tracked_job_matches_name_filter(
                            tracked,
                            requested,
                            remote_names,
                            &aliases,
                        )
                })
                .cloned()
                .collect::<Vec<_>>(),
            _ => jobs_snapshot.clone(),
        };

        if auto_download_enabled && has_output_dir {
            self.trigger_auto_downloads(
                data_dir,
                deployment,
                &response_jobs,
                proxy_policy,
                recorder,
            );
        }

        Ok(Hyp3SyncResponse {
            jobs: response_jobs,
            truncated,
            synced_at: now,
        })
    }

    fn trigger_auto_downloads(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        jobs: &[Hyp3TrackedJob],
        proxy_policy: ProxyPolicy,
        recorder: Option<ExternalTaskRecorder>,
    ) {
        let mut started_count = 0usize;
        for tracked in jobs
            .iter()
            .filter(|t| t.deployment == deployment)
            .filter(|t| t.job.status_code == Hyp3StatusCode::Succeeded)
            .filter(|t| !t.job.expiration_time.as_deref().is_some_and(is_expired_iso))
        {
            let Some(file) = tracked
                .job
                .files
                .iter()
                .find(|f| f.filename.to_ascii_lowercase().ends_with(".zip"))
                .or_else(|| tracked.job.files.first())
            else {
                continue;
            };
            if tracked
                .local_downloads
                .get(&file.filename)
                .is_some_and(|rec| rec.exists_on_disk)
            {
                continue;
            }
            match self.start_file_download(
                data_dir,
                deployment,
                &tracked.job.job_id,
                &file.filename,
                None,
                proxy_policy,
                recorder.clone(),
            ) {
                Ok(_) => {
                    started_count += 1;
                    if started_count >= MAX_CONCURRENT_S3_DOWNLOADS {
                        break;
                    }
                }
                Err(err) if err.code == "HYP3_TOO_MANY_DOWNLOADS" => break,
                Err(_) => continue,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_file_download(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        job_id: &str,
        filename: &str,
        output_dir_override: Option<String>,
        proxy_policy: ProxyPolicy,
        recorder: Option<ExternalTaskRecorder>,
    ) -> Result<Hyp3DownloadStartResponse, ShellError> {
        let tracked = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let store = load_store_unlocked(data_dir)?;
            store
                .jobs
                .into_iter()
                .find(|t| t.deployment == deployment && t.job.job_id == job_id)
                .ok_or_else(|| {
                    shell_err(
                        "HYP3_JOB_NOT_FOUND",
                        "未在本地同步记录中找到该 HyP3 任务，请先刷新同步后再下载",
                    )
                })?
        };

        if tracked.job.status_code != Hyp3StatusCode::Succeeded {
            return Err(shell_err(
                "HYP3_JOB_NOT_SUCCEEDED",
                "仅已完成（SUCCEEDED）的 HyP3 任务可下载产物",
            ));
        }

        if let Some(exp) = tracked.job.expiration_time.as_deref() {
            if is_expired_iso(exp) {
                return Err(shell_err(
                    "HYP3_JOB_EXPIRED",
                    "该 HyP3 云端产物已过保存期限并被服务端清理，无法下载",
                ));
            }
        }

        let job_file = tracked
            .job
            .files
            .iter()
            .find(|f| f.filename == filename)
            .cloned()
            .ok_or_else(|| shell_err("HYP3_FILE_NOT_FOUND", "该 HyP3 任务中不存在指定的文件"))?;

        let validated_url = validate_download_url_for_runtime(
            &job_file.url,
            job_file.s3.as_ref().map(|s| s.bucket.as_str()),
        )?;
        let safe_filename = sanitize_hyp3_segment(&job_file.filename).map_err(hyp3_err_to_shell)?;

        let chosen_output_dir = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prefs = load_prefs_unlocked(data_dir)?;
            output_dir_override
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or(prefs.default_output_dir)
                .ok_or_else(|| {
                    shell_err("HYP3_OUTPUT_DIR_REQUIRED", "请先选择 HyP3 下载保存目录")
                })?
        };
        let identity = DownloadIdentity::from_job_file(deployment, job_id, &job_file);
        let output_root = validate_output_dir(&chosen_output_dir, cfg!(test))?;
        fs::create_dir_all(&output_root)
            .map_err(|e| shell_err("HYP3_IO_ERROR", &format!("无法创建 HyP3 输出目录: {e}")))?;
        let canonical_root = fs::canonicalize(&output_root)
            .map_err(|e| shell_err("HYP3_IO_ERROR", &format!("无法解析 HyP3 输出目录: {e}")))?;

        let folder_seed = tracked
            .local_project_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                tracked
                    .job
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(|n| {
                let short_id: String = tracked.job.job_id.chars().take(8).collect();
                format!("{n}_{short_id}")
            })
            .unwrap_or_else(|| tracked.job.job_id.clone());
        let safe_job_folder = sanitize_hyp3_segment(&folder_seed)
            .or_else(|_| sanitize_hyp3_segment(&tracked.job.job_id))
            .map_err(hyp3_err_to_shell)?;
        let job_dir = canonical_root.join(&safe_job_folder);
        if fs::symlink_metadata(&job_dir)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(shell_err(
                "HYP3_UNSAFE_OUTPUT_PATH",
                "HyP3 任务目录不能是符号链接",
            ));
        }
        fs::create_dir_all(&job_dir)
            .map_err(|e| shell_err("HYP3_IO_ERROR", &format!("无法创建 HyP3 输出目录: {e}")))?;
        let canonical_job_dir = fs::canonicalize(&job_dir)
            .map_err(|e| shell_err("HYP3_IO_ERROR", &format!("无法解析 HyP3 任务目录: {e}")))?;
        if !canonical_job_dir.starts_with(&canonical_root) {
            return Err(shell_err(
                "HYP3_UNSAFE_OUTPUT_PATH",
                "HyP3 任务目录不在所选下载目录内",
            ));
        }
        let dest_path = canonical_job_dir.join(&safe_filename);
        if fs::symlink_metadata(&dest_path)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false)
            || fs::symlink_metadata(download_identity_path(&dest_path))
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false)
            || fs::symlink_metadata(part_path(&dest_path))
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false)
            || fs::symlink_metadata(part_identity_path(&dest_path))
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false)
        {
            return Err(shell_err(
                "HYP3_UNSAFE_OUTPUT_PATH",
                "HyP3 下载目标不能是符号链接",
            ));
        }

        let key = DownloadKey {
            destination_path: dest_path.clone(),
        };
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let initial_progress = Hyp3DownloadProgress {
            deployment,
            job_id: job_id.to_owned(),
            filename: safe_filename.clone(),
            status: "downloading".to_owned(),
            bytes_downloaded: 0,
            total_bytes: job_file.size,
            speed_bps: 0,
            local_path: None,
            error: None,
            destination_path: Some(dest_path.to_string_lossy().into_owned()),
            file_saved: false,
            task_recorded: false,
            task_id: None,
            task_record_error: None,
        };

        // Reserve the canonical destination and enforce the concurrency cap in one
        // atomic critical section, before any `.part` file can be opened.
        {
            let mut guard = self
                .downloads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = guard.get(&key) {
                if existing.progress.status == "downloading" {
                    if existing.identity != identity {
                        return Err(shell_err(
                            "HYP3_DOWNLOAD_DESTINATION_BUSY",
                            "同一目标路径已有不同 HyP3 产物正在下载，已拒绝并发写入",
                        ));
                    }
                    return Ok(Hyp3DownloadStartResponse {
                        progress: existing.progress.clone(),
                        already_downloaded: false,
                        file_saved: existing.progress.file_saved,
                        task_recorded: existing.progress.task_recorded,
                        task_id: existing.progress.task_id.clone(),
                        task_record_error: existing.progress.task_record_error.clone(),
                    });
                }
            }
            let active_count = guard
                .values()
                .filter(|entry| entry.progress.status == "downloading")
                .count();
            if active_count >= MAX_CONCURRENT_S3_DOWNLOADS {
                return Err(shell_err(
                    "HYP3_TOO_MANY_DOWNLOADS",
                    "当前已有 3 个 HyP3 文件正在下载，请等待部分完成后继续",
                ));
            }
            guard.insert(
                key.clone(),
                ActiveDownloadEntry {
                    cancel_flag: cancel_flag.clone(),
                    identity: identity.clone(),
                    progress: initial_progress.clone(),
                },
            );
        }

        // Local reuse is allowed only when the sidecar binds these exact bytes to
        // this deployment/job/object identity and the complete ZIP passes CRC/EOF checks.
        let reuse_result: Result<Option<Hyp3DownloadStartResponse>, ShellError> = (|| {
            match fs::symlink_metadata(&dest_path) {
                Ok(meta) if meta.is_file() => {
                    let len = meta.len();
                    let size_ok = match job_file.size {
                        Some(expected) => len == expected && expected > 0,
                        None => len > 0,
                    };
                    let identity_ok =
                        load_download_identity(&dest_path).as_ref() == Some(&identity);
                    if size_ok && identity_ok {
                        #[cfg(test)]
                        self.reuse_verification_barrier.wait();
                        if validate_hyp3_zip_archive(&dest_path).is_ok() {
                            let product_manifest =
                                inspect_hyp3_zip_manifest(&dest_path, &tracked.job.job_type)
                                    .map_err(|msg| shell_err("HYP3_ZIP_CORRUPT", &msg))?;
                            let saved_str = dest_path.to_string_lossy().into_owned();
                            let started_at = Instant::now();
                            let mut recorder_error = None;
                            let recorded = if let Some(rec) = recorder.as_ref() {
                                match rec(external_download_request(
                                    deployment,
                                    job_id,
                                    &safe_filename,
                                    &canonical_job_dir,
                                    &dest_path,
                                    len,
                                    tracked.job.request_time.clone(),
                                    started_at,
                                )) {
                                    Ok(recorded) => Some(recorded.task_id),
                                    Err(err) => {
                                        recorder_error =
                                            Some(application_service_error_message(&err));
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            let task_recorded = recorded.is_some();
                            let task_id = recorded;
                            let local_result = self.record_completed_download(
                                data_dir,
                                deployment,
                                job_id,
                                &safe_filename,
                                &saved_str,
                                len,
                                task_id.clone(),
                                product_manifest,
                            );
                            if local_result.is_ok() {
                                let batch_name = tracked
                                    .local_project_name
                                    .clone()
                                    .or_else(|| tracked.job.name.clone());
                                self.manifest_state.register_hyp3_download_best_effort(
                                    data_dir,
                                    deployment,
                                    job_id,
                                    &tracked.job.job_type,
                                    batch_name.as_deref(),
                                    &safe_filename,
                                    &dest_path,
                                    len,
                                );
                            }
                            let task_record_error = recorder_error.or_else(|| {
                                local_result
                                    .err()
                                    .map(|err| err.context.unwrap_or(err.message_key))
                            });
                            let status = if task_record_error.is_some() {
                                "completed_with_task_error"
                            } else {
                                "completed"
                            };
                            return Ok(Some(Hyp3DownloadStartResponse {
                                progress: Hyp3DownloadProgress {
                                    deployment,
                                    job_id: job_id.to_owned(),
                                    filename: safe_filename.clone(),
                                    status: status.to_owned(),
                                    bytes_downloaded: len,
                                    total_bytes: Some(len),
                                    speed_bps: 0,
                                    local_path: Some(saved_str),
                                    error: task_record_error.clone(),
                                    destination_path: Some(
                                        dest_path.to_string_lossy().into_owned(),
                                    ),
                                    file_saved: true,
                                    task_recorded,
                                    task_id: task_id.clone(),
                                    task_record_error: task_record_error.clone(),
                                },
                                already_downloaded: true,
                                file_saved: true,
                                task_recorded,
                                task_id,
                                task_record_error,
                            }));
                        }
                    }
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(shell_err(
                        "HYP3_IO_ERROR",
                        &format!("无法检查 HyP3 下载目标: {err}"),
                    ));
                }
            }
            Ok(None)
        })();
        match reuse_result {
            Ok(Some(response)) => {
                // Publish the terminal reuse outcome before returning. Duplicate
                // callers that observed the reserved entry can now finish polling.
                update_download_progress(&self.downloads, &key, |progress| {
                    *progress = response.progress.clone();
                });
                return Ok(response);
            }
            Ok(None) => {}
            Err(err) => {
                update_download_progress(&self.downloads, &key, |progress| {
                    progress.status = "failed".to_owned();
                    progress.speed_bps = 0;
                    progress.file_saved = false;
                    progress.error = Some(
                        err.context
                            .clone()
                            .unwrap_or_else(|| err.message_key.clone()),
                    );
                });
                return Err(err);
            }
        }

        let probe = default_free_space_probe();
        if let Some(reason) = disk_low_reason(
            probe.as_ref(),
            &DiskLowPolicy::default(),
            &canonical_root,
            job_file.size,
        ) {
            update_download_progress(&self.downloads, &key, |progress| {
                progress.status = "failed".to_owned();
                progress.speed_bps = 0;
                progress.file_saved = false;
                progress.error = Some(format!(
                    "目标磁盘剩余空间不足（可用 {} MB），已拒绝启动下载",
                    reason.free_bytes / (1024 * 1024)
                ));
            });
            return Err(shell_err(
                "HYP3_DISK_LOW",
                &format!(
                    "目标磁盘剩余空间不足（可用 {} MB），已拒绝启动下载",
                    reason.free_bytes / (1024 * 1024)
                ),
            ));
        }

        let downloads_ref = self.downloads.clone();
        let io_lock_ref = self.io_lock.clone();
        let runtime_for_refresh = self.clone();
        let data_dir_buf = data_dir.to_path_buf();
        let job_id_owned = job_id.to_owned();
        let job_type = tracked.job.job_type;
        let batch_name = tracked
            .local_project_name
            .clone()
            .or_else(|| tracked.job.name.clone());
        let manifest_state_ref = self.manifest_state.clone();
        let request_time = tracked.job.request_time.clone();
        let expected_size = job_file.size;
        let bucket_hint = job_file.s3.as_ref().map(|s| s.bucket.clone());

        let key_for_cleanup = key.clone();
        if let Err(e) = thread::Builder::new()
            .name("hyp3-download-worker".to_owned())
            .spawn(move || {
                run_s3_download_worker(
                    downloads_ref,
                    io_lock_ref,
                    runtime_for_refresh,
                    manifest_state_ref,
                    key,
                    cancel_flag,
                    &data_dir_buf,
                    deployment,
                    &job_id_owned,
                    &job_type,
                    batch_name.as_deref(),
                    &safe_filename,
                    &canonical_job_dir,
                    &dest_path,
                    &identity,
                    validated_url,
                    bucket_hint.as_deref(),
                    expected_size,
                    request_time,
                    proxy_policy,
                    recorder,
                );
            })
        {
            update_download_progress(&self.downloads, &key_for_cleanup, |progress| {
                progress.status = "failed".to_owned();
                progress.speed_bps = 0;
                progress.file_saved = false;
                progress.error = Some(format!("启动下载线程失败: {e}"));
            });
            return Err(shell_err(
                "HYP3_SPAWN_FAILED",
                &format!("启动下载线程失败: {e}"),
            ));
        }

        Ok(Hyp3DownloadStartResponse {
            progress: initial_progress,
            already_downloaded: false,
            file_saved: false,
            task_recorded: false,
            task_id: None,
            task_record_error: None,
        })
    }

    pub fn cancel_file_download(
        &self,
        deployment: Hyp3Deployment,
        job_id: &str,
        filename: &str,
    ) -> Result<bool, ShellError> {
        let normalized_name =
            sanitize_hyp3_segment(filename).unwrap_or_else(|_| filename.to_owned());
        let guard = self
            .downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut cancelled = false;
        for entry in guard.values() {
            if entry.progress.deployment == deployment
                && entry.progress.job_id == job_id
                && entry.progress.filename == normalized_name
            {
                entry.cancel_flag.store(true, Ordering::SeqCst);
                cancelled = true;
            }
        }
        Ok(cancelled)
    }

    pub fn open_output_dir(
        &self,
        data_dir: &Path,
        req: &Hyp3OpenDirRequest,
    ) -> Result<Hyp3OpenDirResult, ShellError> {
        let dir_to_open: PathBuf = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(ws_raw) = req
                .workspace_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let store = load_store_unlocked(data_dir)?;
                let requested = PathBuf::from(ws_raw);
                let canon_req = fs::canonicalize(&requested).map_err(|_| {
                    shell_err("HYP3_OUTPUT_DIR_MISSING", "工作区目录不存在或不可访问")
                })?;
                let allowed = store.materialized_workspaces.iter().any(|recorded| {
                    fs::canonicalize(recorded).is_ok_and(|canon_rec| canon_rec == canon_req)
                });
                if !allowed || !canon_req.is_dir() {
                    return Err(shell_err(
                        "HYP3_WORKSPACE_NOT_ALLOWED",
                        "仅允许打开已生成的受管 MintPy 工作区目录",
                    ));
                }
                canon_req
            } else if let Some(job_id) = req
                .job_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let store = load_store_unlocked(data_dir)?;
                let tracked = store
                    .jobs
                    .into_iter()
                    .find(|t| t.deployment == req.deployment && t.job.job_id == job_id)
                    .ok_or_else(|| shell_err("HYP3_JOB_NOT_FOUND", "未找到对应的 HyP3 任务记录"))?;
                let first_existing = tracked.local_downloads.values().find_map(|rec| {
                    let p = PathBuf::from(&rec.saved_path);
                    p.parent()
                        .filter(|parent| parent.is_dir())
                        .map(Path::to_path_buf)
                });
                first_existing.ok_or_else(|| {
                    shell_err("HYP3_OUTPUT_DIR_MISSING", "该任务暂无已落盘的本地文件目录")
                })?
            } else {
                let prefs = load_prefs_unlocked(data_dir)?;
                let raw = prefs.default_output_dir.ok_or_else(|| {
                    shell_err("HYP3_OUTPUT_DIR_REQUIRED", "尚未配置 HyP3 默认下载目录")
                })?;
                let p = PathBuf::from(raw);
                if !p.is_dir() {
                    return Err(shell_err(
                        "HYP3_OUTPUT_DIR_MISSING",
                        "配置的 HyP3 下载目录不存在",
                    ));
                }
                p
            }
        };

        open_dir_with_os(&dir_to_open)?;
        Ok(Hyp3OpenDirResult {
            opened_dir: dir_to_open.to_string_lossy().into_owned(),
        })
    }

    pub fn inspect_local_product(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        job_id: &str,
        filename: &str,
    ) -> Result<Hyp3LocalProductDetails, ShellError> {
        let safe_job_id = job_id.trim();
        let safe_filename = Path::new(filename.trim())
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| shell_err("HYP3_INVALID_INPUT", "产物文件名无效"))?;

        let (saved_path_str, cached_manifest, job_type) = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let store = load_store_unlocked(data_dir)?;
            let tracked = store
                .jobs
                .into_iter()
                .find(|t| t.deployment == deployment && t.job.job_id == safe_job_id)
                .ok_or_else(|| shell_err("HYP3_JOB_NOT_FOUND", "未找到对应的 HyP3 任务记录"))?;
            let job_type = tracked.job.job_type;
            let rec = tracked
                .local_downloads
                .get(safe_filename)
                .ok_or_else(|| shell_err("HYP3_LOCAL_FILE_MISSING", "该产物尚未下载到本地"))?;
            (
                rec.saved_path.clone(),
                rec.product_manifest.clone(),
                job_type,
            )
        };

        let zip_path = PathBuf::from(&saved_path_str);
        let sym_meta = fs::symlink_metadata(&zip_path)
            .map_err(|_| shell_err("HYP3_LOCAL_FILE_MISSING", "本地产物文件不存在，请重新下载"))?;
        if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
            return Err(shell_err(
                "HYP3_UNSAFE_LOCAL_FILE",
                "拒绝读取非普通文件或符号链接产物",
            ));
        }

        let file = File::open(&zip_path)
            .map_err(|e| shell_err("HYP3_ZIP_OPEN", &format!("打开本地 ZIP 产物失败: {e}")))?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("本地 ZIP 产物损坏: {e}")))?;

        let entry_count = archive.len();
        if entry_count > MAX_ZIP_ENTRIES_PER_ARCHIVE {
            return Err(shell_err(
                "HYP3_ZIP_TOO_MANY_ENTRIES",
                "压缩包条目数量超出检查安全上限",
            ));
        }

        let mut txt_entry_idx: Option<usize> = None;
        let mut png_entry_idx: Option<usize> = None;
        let mut fallback_png_idx: Option<usize> = None;
        let mut entry_names = Vec::with_capacity(entry_count);

        for idx in 0..entry_count {
            let entry = archive
                .by_index(idx)
                .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取 ZIP 条目失败: {e}")))?;
            if entry.encrypted() {
                return Err(shell_err(
                    "HYP3_ZIP_ENCRYPTED",
                    "不支持读取加密的 ZIP 压缩包",
                ));
            }
            if is_zip_entry_symlink(&entry) {
                return Err(shell_err(
                    "HYP3_SYMLINK_BLOCKED",
                    "不支持包含符号链接条目的 ZIP 归档",
                ));
            }
            let entry_name = entry
                .name()
                .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取 ZIP 条目名失败: {e}")))?;
            safe_enclosed_zip_relpath(entry_name.as_ref())?;
            if entry.is_dir() {
                continue;
            }
            let name = entry_name.into_owned();
            let lower = name.to_ascii_lowercase();
            entry_names.push(name);
            if txt_entry_idx.is_none()
                && lower.ends_with(".txt")
                && !lower.ends_with("readme.md.txt")
            {
                txt_entry_idx = Some(idx);
            }
            if lower.ends_with("_unw_phase.png") || lower.ends_with("_wrapped_phase.png") {
                png_entry_idx = Some(idx);
            } else if fallback_png_idx.is_none() && lower.ends_with(".png") {
                fallback_png_idx = Some(idx);
            }
        }

        let chosen_png_idx = png_entry_idx.or(fallback_png_idx);
        let parsed_txt = if let Some(idx) = txt_entry_idx {
            let entry = archive
                .by_index(idx)
                .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取元数据文本失败: {e}")))?;
            let bytes = read_bounded_zip_entry(entry, MAX_INSPECT_TXT_BYTES)?;
            parse_hyp3_metadata_txt(&String::from_utf8_lossy(&bytes))
        } else {
            ParsedHyp3TxtMetadata::default()
        };

        let quicklook_png_data_url = if let Some(idx) = chosen_png_idx {
            let entry = archive
                .by_index(idx)
                .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取快视图失败: {e}")))?;
            match read_bounded_zip_entry(entry, MAX_INSPECT_PNG_BYTES) {
                Ok(bytes) if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    Some(format!("data:image/png;base64,{b64}"))
                }
                _ => None,
            }
        } else {
            None
        };

        let manifest = cached_manifest
            .or_else(|| Some(classify_hyp3_archive_entries(&job_type, &entry_names)));

        Ok(Hyp3LocalProductDetails {
            job_id: safe_job_id.to_owned(),
            filename: safe_filename.to_owned(),
            saved_path: saved_path_str,
            file_size_bytes: sym_meta.len(),
            reference_granule: parsed_txt.reference_granule,
            secondary_granule: parsed_txt.secondary_granule,
            reference_date: parsed_txt.reference_date,
            secondary_date: parsed_txt.secondary_date,
            pass_direction: parsed_txt.pass_direction,
            bperp_m: parsed_txt.bperp_m,
            heading_deg: parsed_txt.heading_deg,
            looks: parsed_txt.looks,
            dem_source: parsed_txt.dem_source,
            unwrapping_type: parsed_txt.unwrapping_type,
            water_mask: parsed_txt.water_mask,
            radar_lines: parsed_txt.radar_lines,
            radar_samples: parsed_txt.radar_samples,
            quicklook_png_data_url,
            product_manifest: manifest,
        })
    }

    pub fn prepare_mintpy_workspace(
        &self,
        data_dir: &Path,
        req: &Hyp3PrepareMintpyWorkspaceRequest,
    ) -> Result<Hyp3MintpyWorkspaceResult, ShellError> {
        let batch_clean = req.batch_name.trim();
        if batch_clean.is_empty() {
            return Err(shell_err("HYP3_INVALID_INPUT", "批处理名称不能为空"));
        }
        let batch_slug = sanitize_hyp3_segment(batch_clean)
            .map_err(|e| shell_err("HYP3_INVALID_INPUT", &e.to_string()))?;

        let (matching_zips, default_out_dir) = {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prefs = load_prefs_unlocked(data_dir)?;
            let mut store = load_store_unlocked(data_dir)?;
            refresh_local_existence(&mut store.jobs);

            let mut zips: Vec<(String, PathBuf)> = Vec::new();
            for tracked in store
                .jobs
                .iter()
                .filter(|t| t.deployment == req.deployment)
                .filter(|t| {
                    t.local_project_name.as_deref().unwrap_or("").trim() == batch_clean
                        || t.job.name.as_deref().unwrap_or("").trim() == batch_clean
                })
            {
                for (fname, rec) in &tracked.local_downloads {
                    if !rec.exists_on_disk {
                        continue;
                    }
                    let p = PathBuf::from(&rec.saved_path);
                    if let Ok(meta) = fs::symlink_metadata(&p) {
                        if meta.file_type().is_symlink() {
                            return Err(shell_err(
                                "HYP3_SYMLINK_BLOCKED",
                                "拒绝读取符号链接形式的本地 ZIP 归档",
                            ));
                        }
                        if meta.is_file() {
                            let stem = fname.strip_suffix(".zip").unwrap_or(fname);
                            let safe_stem = sanitize_hyp3_segment(stem)
                                .map_err(|e| shell_err("HYP3_INVALID_INPUT", &e.to_string()))?;
                            zips.push((safe_stem, p));
                        }
                    }
                }
            }
            (zips, prefs.default_output_dir)
        };

        if matching_zips.is_empty() {
            return Err(shell_err(
                "HYP3_MINTPY_NO_LOCAL_ZIPS",
                "当前批次尚无已落盘的本地 ZIP 干涉产物，请先在「任务与产物」中下载完成",
            ));
        }

        let target_ws_raw = if let Some(raw) = req
            .workspace_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            raw.to_owned()
        } else {
            let base = default_out_dir.ok_or_else(|| {
                shell_err(
                    "HYP3_OUTPUT_DIR_REQUIRED",
                    "请先选择或配置本地 MintPy 工作区目录",
                )
            })?;
            PathBuf::from(base)
                .join(format!("mintpy_{batch_slug}"))
                .to_string_lossy()
                .into_owned()
        };

        let workspace_path = validate_output_dir(&target_ws_raw, cfg!(test))?;
        preflight_workspace_location(&workspace_path)?;
        // Validate every archive entry and every managed destination before extracting
        // the first byte. This also rejects pre-existing symlinked pair directories.
        let mut planned_archives = Vec::with_capacity(matching_zips.len());
        let mut total_entries = 0usize;
        let mut total_unpacked_bytes = 0u64;
        let mut seen_stems = HashSet::new();
        for (stem, zip_path) in matching_zips {
            if !seen_stems.insert(stem.clone()) {
                return Err(shell_err(
                    "HYP3_MINTPY_DUPLICATE_PRODUCT",
                    "同一批次包含重名产物，无法安全映射到独立干涉对目录",
                ));
            }
            let file = File::open(&zip_path)
                .map_err(|e| shell_err("HYP3_ZIP_OPEN", &format!("打开压缩包失败: {e}")))?;
            let mut archive = zip::ZipArchive::new(file)
                .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("压缩包格式无效: {e}")))?;
            planned_archives.push(plan_workspace_archive(
                &mut archive,
                stem,
                zip_path,
                &mut total_entries,
                &mut total_unpacked_bytes,
            )?);
        }

        let interferograms_dir = workspace_path.join("interferograms");
        fs::create_dir_all(&interferograms_dir).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("创建 MintPy 工作区目录失败: {e}"),
            )
        })?;
        let canon_ws = fs::canonicalize(&workspace_path).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("规范化工作区路径失败: {e}"),
            )
        })?;
        let canon_interferograms = fs::canonicalize(&interferograms_dir).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("规范化干涉对目录失败: {e}"),
            )
        })?;
        if canon_interferograms != canon_ws.join("interferograms") {
            return Err(shell_err(
                "HYP3_UNSAFE_PATH",
                "干涉对目录不在规范化工作区内",
            ));
        }
        for plan in &planned_archives {
            ensure_no_symlink_components(
                &canon_interferograms,
                &canon_interferograms.join(&plan.stem),
            )?;
        }

        // Disk free space guard (256 MiB margin minimum)
        let probe = default_free_space_probe();
        if let Some(reason) = disk_low_reason(
            probe.as_ref(),
            &DiskLowPolicy::default(),
            &canon_ws,
            Some(256 * 1024 * 1024),
        ) {
            return Err(shell_err(
                "DISK_SPACE_LOW",
                &format!("目标磁盘可用空间不足（{reason:?}），请清理空间后再生成 MintPy 工作区"),
            ));
        }

        let aligned_dir = canon_ws.join("aligned");
        fs::create_dir_all(&aligned_dir).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("创建 aligned 目录失败: {e}"),
            )
        })?;
        let canon_aligned = fs::canonicalize(&aligned_dir).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("规范化 aligned 目录失败: {e}"),
            )
        })?;
        if canon_aligned != canon_ws.join("aligned") {
            return Err(shell_err(
                "HYP3_UNSAFE_PATH",
                "aligned 目录不在规范化工作区内",
            ));
        }

        let mut unpacked_pair_count = 0usize;
        let mut parsed_pairs: Vec<ParsedHyp3TxtMetadata> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut all_pairs_have_conncomp = true;
        let mut all_pairs_have_water_mask = true;

        for plan in &planned_archives {
            let pair_dir = canon_interferograms.join(&plan.stem);
            ensure_no_symlink_components(&canon_interferograms, &pair_dir)?;
            let complete = pair_directory_complete(&pair_dir, &canon_interferograms, plan)?;
            if !complete {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|value| value.as_nanos())
                    .unwrap_or_default();
                let stage_dir = canon_interferograms.join(format!(
                    ".{}.stage-{}-{nanos}",
                    plan.stem,
                    std::process::id()
                ));
                if fs::symlink_metadata(&stage_dir).is_ok() {
                    return Err(shell_err("HYP3_UNSAFE_PATH", "MintPy 干涉对暂存目录已存在"));
                }
                fs::create_dir_all(&stage_dir).map_err(|e| {
                    shell_err(
                        "HYP3_WORKSPACE_UNPACK_FAILED",
                        &format!("创建干涉对暂存目录失败: {e}"),
                    )
                })?;
                let stage_result = (|| -> Result<(), ShellError> {
                    extract_planned_archive(plan, &stage_dir)?;
                    if !pair_directory_complete(&stage_dir, &canon_interferograms, plan)? {
                        return Err(shell_err(
                            "HYP3_WORKSPACE_UNPACK_FAILED",
                            "解包后的干涉对未通过完整性校验",
                        ));
                    }
                    install_staged_pair(&stage_dir, &pair_dir)
                })();
                if stage_result.is_err() {
                    let _ = fs::remove_dir_all(&stage_dir);
                }
                stage_result?;
            }

            stage_mintpy_metadata_sidecars(&pair_dir, &canon_aligned.join(&plan.stem), &canon_ws)?;
            let file = File::open(&plan.zip_path)
                .map_err(|e| shell_err("HYP3_ZIP_OPEN", &format!("打开压缩包失败: {e}")))?;
            let mut archive = zip::ZipArchive::new(file)
                .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("压缩包格式无效: {e}")))?;
            if let Some(meta) = extract_hyp3_metadata_from_dir_or_zip(&pair_dir, &mut archive) {
                parsed_pairs.push(meta);
            }
            all_pairs_have_conncomp &= plan.has_conncomp;
            all_pairs_have_water_mask &= plan.has_water_mask;
            unpacked_pair_count += 1;
        }
        if let Some(warning) = mintpy_water_mask_warning(all_pairs_have_water_mask) {
            warnings.push(warning.to_owned());
        }
        let requested_unwrap_error_method = req.unwrap_error_method.unwrap_or_default();
        let (unwrap_error_method, unwrap_warning) = resolve_mintpy_unwrap_error_method(
            requested_unwrap_error_method,
            all_pairs_have_conncomp,
        );
        if let Some(warning) = unwrap_warning {
            warnings.push(warning);
        }
        let tropo_method = req.resolved_tropo_method();
        if tropo_method == Hyp3MintpyTropoMethod::Gacos {
            warnings.push(
                "GACOS 模式会将工作区重投影到 WGS84（EPSG:4326），并要求在 ./GACOS 下提供与全部 SAR 观测日期配对且非空的 .ztd + .ztd.rsc（或 .ztd.tif）文件。"
                    .to_owned(),
            );
        }

        let bperp_text = build_gamma_bperp_from_hyp3_metadata(&parsed_pairs);
        let valid_bperp_count = bperp_text.lines().filter(|l| !l.trim().is_empty()).count();
        if let Some(warning) = mintpy_missing_baseline_warning(&parsed_pairs, unpacked_pair_count) {
            warnings.push(warning);
        }

        let coh_thresh = req
            .coherence_threshold
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1.0)
            .unwrap_or(0.40);
        let safe_ref_lalo = req
            .reference_lalo
            .as_deref()
            .and_then(sanitize_reference_lalo);

        let cfg_text = build_mintpy_cfg_text(
            &batch_slug,
            tropo_method,
            unwrap_error_method,
            coh_thresh,
            safe_ref_lalo.as_deref(),
            all_pairs_have_conncomp,
            all_pairs_have_water_mask,
        );
        let prep_text = build_mintpy_prep_script_text();
        let plot_text = build_workspace_plot_script_text(&batch_slug);
        let (run_sh_text, run_ps1_text) = build_mintpy_launcher_scripts(tropo_method);

        let cfg_path = canon_ws.join("smallbaselineApp.cfg");
        let prep_script_path = canon_ws.join("prepare_hyp3_for_mintpy.py");
        let bperp_file_path = canon_ws.join("bperp_file.txt");
        let plot_script_path = canon_ws.join("plot_baseline_network.py");
        let run_script_sh_path = canon_ws.join("run_mintpy.sh");
        let run_script_ps1_path = canon_ws.join("run_mintpy.ps1");

        write_text_file_checked(&cfg_path, &canon_ws, &cfg_text)?;
        write_text_file_checked(&prep_script_path, &canon_ws, &prep_text)?;
        write_text_file_checked(&bperp_file_path, &canon_ws, &bperp_text)?;
        write_text_file_checked(&plot_script_path, &canon_ws, &plot_text)?;
        write_text_file_checked(&run_script_sh_path, &canon_ws, &run_sh_text)?;
        write_text_file_checked(&run_script_ps1_path, &canon_ws, &run_ps1_text)?;

        // Persist workspace directory in allowlist so `hyp3_open_output_dir` can safely open it
        let canon_ws_str = canon_ws.to_string_lossy().into_owned();
        {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut store = load_store_unlocked(data_dir)?;
            store.materialized_workspaces.retain(|w| w != &canon_ws_str);
            store
                .materialized_workspaces
                .insert(0, canon_ws_str.clone());
            store.materialized_workspaces.truncate(64);
            write_atomic_json(&data_dir.join(HYP3_JOBS_FILENAME), &store)?;
        }

        let generated_files = vec![
            "smallbaselineApp.cfg".to_owned(),
            "prepare_hyp3_for_mintpy.py".to_owned(),
            "bperp_file.txt".to_owned(),
            "plot_baseline_network.py".to_owned(),
            "run_mintpy.sh".to_owned(),
            "run_mintpy.ps1".to_owned(),
        ];

        Ok(Hyp3MintpyWorkspaceResult {
            workspace_dir: canon_ws_str,
            unpacked_pair_count,
            total_pair_count: planned_archives.len(),
            valid_bperp_count,
            cfg_path: cfg_path.to_string_lossy().into_owned(),
            prep_script_path: prep_script_path.to_string_lossy().into_owned(),
            bperp_file_path: bperp_file_path.to_string_lossy().into_owned(),
            plot_script_path: plot_script_path.to_string_lossy().into_owned(),
            run_script_sh_path: run_script_sh_path.to_string_lossy().into_owned(),
            run_script_ps1_path: run_script_ps1_path.to_string_lossy().into_owned(),
            generated_files,
            warnings,
        })
    }

    pub fn resolve_baselines(
        &self,
        granule_ids: &[String],
        reference_granule_id: Option<&str>,
        proxy_policy: ProxyPolicy,
    ) -> Result<Hyp3BaselineStackResult, ShellError> {
        let mut unique_ids = Vec::new();
        let mut seen = HashSet::new();
        for raw in granule_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
                continue;
            }
            if unique_ids.len() >= MAX_CMR_BASELINE_GRANULES {
                return Err(shell_err(
                    "HYP3_BASELINE_TOO_MANY_GRANULES",
                    &format!(
                        "单次基线解析最多支持 {MAX_CMR_BASELINE_GRANULES} 个不同观测，请缩小选择范围"
                    ),
                ));
            }
            unique_ids.push(trimmed.to_owned());
        }

        let explicit_reference = reference_granule_id
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if unique_ids.is_empty() {
            if explicit_reference.is_some() {
                return Err(shell_err(
                    "HYP3_BASELINE_REFERENCE_NOT_FOUND",
                    "显式参考观测不在本次观测列表中",
                ));
            }
            return Ok(Hyp3BaselineStackResult {
                reference_granule_id: String::new(),
                baselines: BTreeMap::new(),
                unresolved_ids: Vec::new(),
                source: "cmr_zero_doppler_hermite".to_owned(),
            });
        }

        let mut samples = BTreeMap::new();
        let mut missing = Vec::new();
        {
            let cache = self
                .orbit_sv_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for id in &unique_ids {
                if let Some(sample) = cache.map.get(id) {
                    samples.insert(id.clone(), sample.clone());
                } else {
                    missing.push(id.clone());
                }
            }
        }

        let mut cmr_unresolved = Vec::new();
        if !missing.is_empty() {
            let builder = reqwest::blocking::Client::builder()
                .redirect(redirect::Policy::none())
                .connect_timeout(Duration::from_secs(12))
                .timeout(Duration::from_secs(30))
                .default_headers({
                    let mut h = reqwest::header::HeaderMap::new();
                    h.insert(
                        USER_AGENT,
                        reqwest::header::HeaderValue::from_static(concat!(
                            "EOStage/",
                            env!("CARGO_PKG_VERSION"),
                            " (Baseline-Resolver)"
                        )),
                    );
                    h
                });
            let client = blocking_builder_with_proxy(builder, proxy_policy)
                .build()
                .map_err(|e| {
                    shell_err(
                        "HYP3_BASELINE_HTTP_INIT",
                        &format!("初始化轨道客户端失败: {e}"),
                    )
                })?;

            let (fetched, unresolved) =
                fetch_cmr_orbit_state_vectors(&client, &missing).map_err(hyp3_err_to_shell)?;
            cmr_unresolved = unresolved;

            if !fetched.is_empty() {
                let mut cache = self
                    .orbit_sv_cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (id, sample) in fetched {
                    cache.insert(id.clone(), sample.clone());
                    samples.insert(id, sample);
                }
            }
        }

        let ref_id = if let Some(explicit) = explicit_reference {
            if !samples.contains_key(explicit) {
                return Err(shell_err(
                    "HYP3_BASELINE_REFERENCE_NOT_FOUND",
                    &format!("CMR 未返回显式参考观测 {explicit} 的轨道状态向量，已停止而非自动替换参考观测"),
                ));
            }
            explicit.to_owned()
        } else {
            samples
                .values()
                .min_by(|a, b| {
                    a.acquisition_datetime
                        .cmp(&b.acquisition_datetime)
                        .then_with(|| a.granule_id.cmp(&b.granule_id))
                })
                .map(|s| s.granule_id.clone())
                .unwrap_or_else(|| unique_ids[0].clone())
        };

        let mut result = compute_perpendicular_baselines_zero_doppler(&ref_id, &samples);
        for id in cmr_unresolved {
            if !result.unresolved_ids.contains(&id) {
                result.unresolved_ids.push(id);
            }
        }
        Ok(result)
    }

    fn snapshot_downloads(&self) -> Vec<Hyp3DownloadProgress> {
        let guard = self
            .downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.values().map(|e| e.progress.clone()).collect()
    }

    fn acquire_bearer_token(
        &self,
        proxy_policy: ProxyPolicy,
        force_refresh: bool,
    ) -> Result<ResolvedEarthdataBearerToken, ShellError> {
        let current_fp = current_earthdata_credential_fingerprint().map_err(edl_err_to_shell)?;
        if !force_refresh {
            let guard = self
                .token_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(cached) = guard.as_ref() {
                if cached.credential_fingerprint == current_fp {
                    return Ok(cached.clone());
                }
            }
        }
        let resolved =
            resolve_earthdata_bearer_token_with_proxy(proxy_policy).map_err(edl_err_to_shell)?;
        let mut guard = self
            .token_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(resolved.clone());
        Ok(resolved)
    }

    fn with_bearer_retry<T>(
        &self,
        proxy_policy: ProxyPolicy,
        op: impl Fn(&str) -> Result<T, Hyp3Error>,
    ) -> Result<T, ShellError> {
        let token = self.acquire_bearer_token(proxy_policy, false)?;
        match op(token.expose_token()) {
            Ok(val) => Ok(val),
            Err(err) if err.is_unauthorized() => {
                self.invalidate_token_cache();
                if token.from_static_token {
                    // Static bearer tokens are user-supplied: never blind-retry the identical token.
                    return Err(hyp3_err_to_shell(err));
                }
                let refreshed = self.acquire_bearer_token(proxy_policy, true)?;
                op(refreshed.expose_token()).map_err(hyp3_err_to_shell)
            }
            Err(err) => Err(hyp3_err_to_shell(err)),
        }
    }

    /// Refresh a job's presigned S3/CloudFront download URL via `GET /jobs/{id}`
    /// after an HTTP 403 expiration, and persist the refreshed job record into
    /// `hyp3_jobs.v1.json` so subsequent retries/restarts use the fresh URL.
    fn refresh_job_file_url_after_403(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        job_id: &str,
        safe_filename: &str,
        proxy_policy: ProxyPolicy,
    ) -> Result<(reqwest::Url, Option<String>), String> {
        let client = Hyp3Client::new(deployment, proxy_policy)
            .map_err(|e| format!("构建 HyP3 客户端失败: {e}"))?;
        let refreshed_job = self
            .with_bearer_retry(proxy_policy, |token| client.get_job_by_id(token, job_id))
            .map_err(|e| {
                format!(
                    "刷新 HyP3 签名链接失败: {}",
                    e.context.unwrap_or(e.message_key)
                )
            })?;
        let matched_file = refreshed_job
            .files
            .iter()
            .find(|f| {
                f.filename == safe_filename
                    || sanitize_hyp3_segment(&f.filename).ok().as_deref() == Some(safe_filename)
            })
            .ok_or_else(|| "刷新后的 HyP3 任务未包含对应输出文件".to_owned())?;
        let new_bucket = matched_file.s3.as_ref().map(|s| s.bucket.clone());
        let validated = validate_download_url_for_runtime(&matched_file.url, new_bucket.as_deref())
            .map_err(|e| {
                format!(
                    "刷新后的 HyP3 下载链接未通过安全校验: {}",
                    e.context.unwrap_or(e.message_key)
                )
            })?;
        {
            let _io = self
                .io_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Ok(mut store) = load_store_unlocked(data_dir) {
                if let Some(tracked) = store
                    .jobs
                    .iter_mut()
                    .find(|t| t.deployment == deployment && t.job.job_id == job_id)
                {
                    tracked.job = refreshed_job;
                    tracked.last_synced_at = now_rfc3339();
                    let _ = write_atomic_json(&data_dir.join(HYP3_JOBS_FILENAME), &store);
                }
            }
        }
        Ok((validated, new_bucket))
    }

    #[allow(clippy::too_many_arguments)]
    fn record_completed_download(
        &self,
        data_dir: &Path,
        deployment: Hyp3Deployment,
        job_id: &str,
        filename: &str,
        saved_path: &str,
        bytes_written: u64,
        task_id: Option<String>,
        product_manifest: Option<Hyp3ProductManifest>,
    ) -> Result<(), ShellError> {
        let _io = self
            .io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        record_completed_download_unlocked(
            data_dir,
            deployment,
            job_id,
            filename,
            saved_path,
            bytes_written,
            task_id,
            product_manifest,
        )
    }
}

fn enforce_credit_quota(user: &Hyp3UserProfile, required_credits: f64) -> Result<(), ShellError> {
    if let Some(remaining) = user.remaining_credits {
        if required_credits > remaining {
            return Err(hyp3_err_to_shell(Hyp3Error::InsufficientCredits(format!(
                "剩余积分（{remaining}）不足以提交本次任务（需要 {required_credits} 积分）"
            ))));
        }
    }
    Ok(())
}

fn inspect_hyp3_zip_manifest(
    path: &Path,
    job_type: &Hyp3JobType,
) -> Result<Option<Hyp3ProductManifest>, String> {
    let is_zip = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if !is_zip {
        return Ok(None);
    }
    let file = File::open(path).map_err(|e| format!("无法打开已下载的 ZIP 归档: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("ZIP 归档损坏或格式无效: {e}"))?;
    let mut entry_names = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("读取 ZIP 目录项失败: {e}"))?;
        entry_names.push(
            entry
                .name()
                .map_err(|e| format!("读取 ZIP 目录项名失败: {e}"))?
                .into_owned(),
        );
    }
    Ok(Some(classify_hyp3_archive_entries(job_type, &entry_names)))
}

fn validate_hyp3_zip_archive(path: &Path) -> Result<(), String> {
    let is_zip = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if !is_zip {
        return Ok(());
    }
    validate_zip_archive_contents(path)
}

fn validate_zip_archive_contents(path: &Path) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("无法打开待校验的 ZIP 归档: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("ZIP 归档损坏或格式无效: {e}"))?;
    if archive.len() > MAX_ZIP_ENTRIES_PER_ARCHIVE {
        return Err("ZIP 归档条目数量超出校验安全上限".to_owned());
    }
    let mut total_unpacked = 0u64;
    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("读取 ZIP 条目失败: {e}"))?;
        if entry.encrypted() {
            return Err("不支持校验加密的 ZIP 归档".to_owned());
        }
        if is_zip_entry_symlink(&entry) {
            return Err("ZIP 归档包含符号链接条目".to_owned());
        }
        let name = entry
            .name()
            .map_err(|e| format!("读取 ZIP 条目名失败: {e}"))?;
        safe_enclosed_zip_relpath(name.as_ref()).map_err(|err| {
            err.context
                .unwrap_or_else(|| "ZIP 归档包含非法路径".to_owned())
        })?;
        if entry.is_dir() {
            continue;
        }
        let remaining = MAX_TOTAL_UNPACKED_BYTES.saturating_sub(total_unpacked);
        let cap = remaining.min(MAX_SINGLE_UNPACKED_FILE_BYTES);
        let mut limited = (&mut entry).take(cap.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut std::io::sink())
            .map_err(|e| format!("读取 ZIP 条目内容失败: {e}"))?;
        if copied > cap {
            return Err("ZIP 解压体积超出校验安全上限".to_owned());
        }
        total_unpacked = total_unpacked
            .checked_add(copied)
            .ok_or_else(|| "ZIP 解压体积计数溢出".to_owned())?;
    }
    Ok(())
}

fn validate_and_finalize_hyp3_part(
    destination: &Path,
    expected_size: Option<u64>,
    identity: &DownloadIdentity,
) -> Result<u64, String> {
    let staged = part_path(destination);
    let is_zip = destination
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if is_zip {
        if let Err(err) = validate_zip_archive_contents(&staged) {
            // A complete-length but CRC-damaged `.part` must not poison every
            // future retry; the prior destination, if any, remains untouched.
            let _ = fs::remove_file(&staged);
            return Err(err);
        }
    }
    let finalized =
        finalize_part(destination, expected_size).map_err(|e| format!("安全落盘失败: {e}"))?;
    clear_part_validator(destination);
    // Bind only the promoted destination to the identity. If this best-effort
    // sidecar write fails, future starts simply decline local reuse.
    let _ = write_download_identity(destination, identity);
    Ok(finalized)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct PartRangeValidator {
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    last_modified: Option<String>,
}

impl PartRangeValidator {
    fn if_range_value(&self) -> Option<&str> {
        self.etag
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.last_modified.as_deref().filter(|s| !s.is_empty()))
    }
}

fn strong_etag_from_headers(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers.get(ETAG)?.to_str().ok()?.trim();
    if raw.is_empty() || raw.starts_with("W/") || raw.starts_with("w/") {
        return None;
    }
    Some(raw.to_owned())
}

fn last_modified_from_headers(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers.get(LAST_MODIFIED)?.to_str().ok()?.trim();
    if raw.is_empty() {
        None
    } else {
        Some(raw.to_owned())
    }
}

fn part_validator_path(destination: &Path) -> PathBuf {
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("hyp3-product");
    destination.with_file_name(format!(".{file_name}.hyp3-validator.json"))
}

fn load_part_validator(destination: &Path) -> Option<PartRangeValidator> {
    let raw = fs::read(part_validator_path(destination)).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn write_part_validator(destination: &Path, validator: &PartRangeValidator) {
    if validator.etag.is_none() && validator.last_modified.is_none() {
        return;
    }
    let _ = write_atomic_json(&part_validator_path(destination), validator);
}

fn clear_part_validator(destination: &Path) {
    let _ = fs::remove_file(part_validator_path(destination));
}

fn download_identity_path(destination: &Path) -> PathBuf {
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("hyp3-product");
    destination.with_file_name(format!(".{file_name}.hyp3-identity.json"))
}

fn part_identity_path(destination: &Path) -> PathBuf {
    let file_name = download_identity_path(destination)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("hyp3-product")
        .to_owned();
    destination.with_file_name(format!(".{file_name}.part"))
}

fn load_download_identity(destination: &Path) -> Option<DownloadIdentity> {
    let raw = fs::read(download_identity_path(destination)).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn load_part_identity(destination: &Path) -> Option<DownloadIdentity> {
    let raw = fs::read(part_identity_path(destination)).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn write_download_identity(destination: &Path, identity: &DownloadIdentity) -> Result<(), String> {
    write_atomic_json(&download_identity_path(destination), identity)
        .map_err(|err| err.context.unwrap_or(err.message_key))?;
    Ok(())
}

fn write_part_identity(destination: &Path, identity: &DownloadIdentity) -> Result<(), String> {
    write_atomic_json(&part_identity_path(destination), identity)
        .map_err(|err| err.context.unwrap_or(err.message_key))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn external_download_request(
    deployment: Hyp3Deployment,
    job_id: &str,
    filename: &str,
    job_dir: &Path,
    dest_path: &Path,
    bytes_written: u64,
    request_time: Option<String>,
    started_at: Instant,
) -> RecordExternalDownloadTaskRequest {
    let elapsed_millis = started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
    RecordExternalDownloadTaskRequest {
        dataset: "hyp3".to_owned(),
        provider_label: "ASF HyP3".to_owned(),
        item_id: format!(
            "{}_{}_{}",
            deployment.as_str(),
            job_id,
            sha256_hex8(filename)
        ),
        display_name: filename.to_owned(),
        acquisition_datetime: request_time,
        bbox: None,
        output_root: job_dir.to_path_buf(),
        saved_file_path: dest_path.to_path_buf(),
        bytes_written,
        elapsed_millis: elapsed_millis.max(1),
    }
}

fn application_service_error_message(error: &ApplicationServiceError) -> String {
    format!("SQLite 任务账本写入失败: {error}")
}

#[allow(clippy::too_many_arguments)]
fn record_completed_download_unlocked(
    data_dir: &Path,
    deployment: Hyp3Deployment,
    job_id: &str,
    filename: &str,
    saved_path: &str,
    bytes_written: u64,
    task_id: Option<String>,
    product_manifest: Option<Hyp3ProductManifest>,
) -> Result<(), ShellError> {
    let mut store = load_store_unlocked(data_dir)?;
    let tracked = store
        .jobs
        .iter_mut()
        .find(|t| t.deployment == deployment && t.job.job_id == job_id)
        .ok_or_else(|| shell_err("HYP3_JOB_NOT_FOUND", "下载完成时本地任务记录已丢失"))?;
    tracked.local_downloads.insert(
        filename.to_owned(),
        Hyp3LocalDownloadRecord {
            saved_path: saved_path.to_owned(),
            bytes_written,
            downloaded_at: now_rfc3339(),
            task_id,
            exists_on_disk: true,
            product_manifest,
        },
    );
    write_atomic_json(&data_dir.join(HYP3_JOBS_FILENAME), &store)?;
    Ok(())
}

fn update_download_task_id_unlocked(
    data_dir: &Path,
    deployment: Hyp3Deployment,
    job_id: &str,
    filename: &str,
    saved_path: &Path,
    task_id: &str,
) -> Result<(), ShellError> {
    let mut store = load_store_unlocked(data_dir)?;
    let record = store
        .jobs
        .iter_mut()
        .find(|t| t.deployment == deployment && t.job.job_id == job_id)
        .and_then(|tracked| tracked.local_downloads.get_mut(filename))
        .ok_or_else(|| shell_err("HYP3_JOB_NOT_FOUND", "下载完成时本地任务记录已丢失"))?;
    if Path::new(&record.saved_path) != saved_path {
        return Err(shell_err(
            "HYP3_TASK_RECORD_PATH_MISMATCH",
            "本地下载记录已指向其他目录，拒绝跨目录附加 task_id",
        ));
    }
    record.task_id = Some(task_id.to_owned());
    write_atomic_json(&data_dir.join(HYP3_JOBS_FILENAME), &store)
}

#[allow(clippy::too_many_arguments)]
fn run_s3_download_worker(
    downloads_ref: Arc<Mutex<HashMap<DownloadKey, ActiveDownloadEntry>>>,
    io_lock: Arc<Mutex<()>>,
    runtime_for_refresh: Hyp3RuntimeState,
    manifest_state: crate::ifg_manifest::IfgManifestRuntimeState,
    key: DownloadKey,
    cancel_flag: Arc<AtomicBool>,
    data_dir: &Path,
    deployment: Hyp3Deployment,
    job_id: &str,
    job_type: &Hyp3JobType,
    batch_name: Option<&str>,
    filename: &str,
    job_dir: &Path,
    dest_path: &Path,
    identity: &DownloadIdentity,
    initial_url: reqwest::Url,
    bucket_hint: Option<&str>,
    expected_size: Option<u64>,
    request_time: Option<String>,
    proxy_policy: ProxyPolicy,
    recorder: Option<ExternalTaskRecorder>,
) {
    let started_at = Instant::now();
    let refresh_fn = || {
        runtime_for_refresh.refresh_job_file_url_after_403(
            data_dir,
            deployment,
            job_id,
            filename,
            proxy_policy,
        )
    };
    let result = execute_s3_download_with_options(
        &downloads_ref,
        &key,
        &cancel_flag,
        dest_path,
        identity,
        initial_url,
        bucket_hint,
        expected_size,
        proxy_policy,
        S3_IDLE_READ_TIMEOUT,
        Some(&refresh_fn),
    );

    match result {
        Ok(bytes_written) => {
            let saved_str = dest_path.to_string_lossy().into_owned();
            let manifest = match inspect_hyp3_zip_manifest(dest_path, job_type) {
                Ok(m) => m,
                Err(msg) => {
                    update_download_progress(&downloads_ref, &key, |p| {
                        p.status = "failed".to_owned();
                        p.speed_bps = 0;
                        p.file_saved = true;
                        p.local_path = Some(saved_str);
                        p.error = Some(msg);
                    });
                    return;
                }
            };
            let mut task_id = None;
            let mut task_recorded = false;
            let mut task_record_error = None;
            let local_record_result = {
                let _io = io_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                record_completed_download_unlocked(
                    data_dir,
                    deployment,
                    job_id,
                    filename,
                    &saved_str,
                    bytes_written,
                    None,
                    manifest,
                )
            };
            if local_record_result.is_ok() {
                manifest_state.register_hyp3_download_best_effort(
                    data_dir,
                    deployment,
                    job_id,
                    job_type,
                    batch_name,
                    filename,
                    dest_path,
                    bytes_written,
                );
            }
            if let Err(err) = local_record_result {
                task_record_error = Some(err.context.unwrap_or(err.message_key));
            } else if let Some(rec) = recorder {
                let request = external_download_request(
                    deployment,
                    job_id,
                    filename,
                    job_dir,
                    dest_path,
                    bytes_written,
                    request_time,
                    started_at,
                );
                match rec(request) {
                    Ok(recorded) => {
                        task_id = Some(recorded.task_id);
                        task_recorded = true;
                        let task_update_result = {
                            let _io = io_lock
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            update_download_task_id_unlocked(
                                data_dir,
                                deployment,
                                job_id,
                                filename,
                                dest_path,
                                task_id.as_deref().unwrap_or_default(),
                            )
                        };
                        if let Err(err) = task_update_result {
                            task_record_error = Some(err.context.unwrap_or(err.message_key));
                        }
                    }
                    Err(err) => {
                        task_record_error = Some(application_service_error_message(&err));
                    }
                }
            }
            let status = if task_record_error.is_some() {
                "completed_with_task_error"
            } else {
                "completed"
            };
            update_download_progress(&downloads_ref, &key, |p| {
                p.status = status.to_owned();
                p.bytes_downloaded = bytes_written;
                p.total_bytes = Some(bytes_written);
                p.speed_bps = 0;
                p.local_path = Some(saved_str);
                p.file_saved = true;
                p.task_recorded = task_recorded;
                p.task_id = task_id;
                p.task_record_error = task_record_error.clone();
                p.error = task_record_error;
            });
        }
        Err(S3DownloadWorkerErr::Cancelled) => {
            update_download_progress(&downloads_ref, &key, |p| {
                p.status = "cancelled".to_owned();
                p.speed_bps = 0;
                p.file_saved = false;
                p.error = None;
            });
        }
        Err(S3DownloadWorkerErr::Failed(msg)) => {
            update_download_progress(&downloads_ref, &key, |p| {
                p.status = "failed".to_owned();
                p.speed_bps = 0;
                p.file_saved = false;
                p.error = Some(msg.clone());
            });
        }
    }
}

#[derive(Debug)]
enum S3DownloadWorkerErr {
    Cancelled,
    Failed(String),
}

#[allow(clippy::too_many_arguments, dead_code)]
fn execute_s3_download(
    downloads_ref: &Arc<Mutex<HashMap<DownloadKey, ActiveDownloadEntry>>>,
    key: &DownloadKey,
    cancel_flag: &Arc<AtomicBool>,
    dest_path: &Path,
    identity: &DownloadIdentity,
    initial_url: reqwest::Url,
    bucket_hint: Option<&str>,
    expected_size: Option<u64>,
    proxy_policy: ProxyPolicy,
) -> Result<u64, S3DownloadWorkerErr> {
    execute_s3_download_with_options(
        downloads_ref,
        key,
        cancel_flag,
        dest_path,
        identity,
        initial_url,
        bucket_hint,
        expected_size,
        proxy_policy,
        S3_IDLE_READ_TIMEOUT,
        None,
    )
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn execute_s3_download_with_options(
    downloads_ref: &Arc<Mutex<HashMap<DownloadKey, ActiveDownloadEntry>>>,
    key: &DownloadKey,
    cancel_flag: &Arc<AtomicBool>,
    dest_path: &Path,
    identity: &DownloadIdentity,
    initial_url: reqwest::Url,
    bucket_hint: Option<&str>,
    expected_size: Option<u64>,
    proxy_policy: ProxyPolicy,
    idle_timeout: Duration,
    refresh_url: Option<&dyn Fn() -> Result<(reqwest::Url, Option<String>), String>>,
) -> Result<u64, S3DownloadWorkerErr> {
    if cancel_flag.load(Ordering::SeqCst) {
        return Err(S3DownloadWorkerErr::Cancelled);
    }

    // Separate S3 client: NO Authorization headers, NO cookies, NO automatic redirects.
    // Explicitly set `.timeout(idle_timeout)` on `reqwest::blocking::Client::builder()`
    // (which applies to `send()` and each individual `Response::read()` call in reqwest 0.12,
    // NOT total file wall-clock duration) so multi-GB HyP3 ZIPs stream cleanly past 5 minutes
    // without being undercut by reqwest's default 30s timeout or stalling fast unit tests.
    let client = blocking_builder_with_proxy(
        reqwest::blocking::Client::builder()
            .timeout(idle_timeout)
            .connect_timeout(S3_CONNECT_TIMEOUT.min(idle_timeout.max(Duration::from_secs(1))))
            .redirect(redirect::Policy::none())
            .user_agent(S3_USER_AGENT),
        proxy_policy,
    )
    .build()
    .map_err(|e| S3DownloadWorkerErr::Failed(format!("构建下载客户端失败: {e}")))?;

    let part_file_path = part_path(dest_path);
    let identity_matches = load_part_identity(dest_path).as_ref() == Some(identity);
    let mut existing_part_len = if identity_matches {
        fs::metadata(&part_file_path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .unwrap_or(0)
    } else {
        0
    };
    if !identity_matches {
        // Reset unrelated partial bytes before publishing the new identity. A
        // timeout after this point can only leave an empty, safely restartable part.
        clear_part_validator(dest_path);
        drop(
            open_part_for_transfer(dest_path, FilePreparation::Restart)
                .map_err(|e| S3DownloadWorkerErr::Failed(format!("重置过期暂存文件失败: {e}")))?,
        );
        existing_part_len = 0;
    }
    write_part_identity(dest_path, identity).map_err(S3DownloadWorkerErr::Failed)?;

    if let Some(exp) = expected_size {
        if existing_part_len > exp {
            clear_part_validator(dest_path);
            existing_part_len = 0;
        } else if existing_part_len == exp && exp > 0 {
            return validate_and_finalize_hyp3_part(dest_path, expected_size, identity)
                .map_err(S3DownloadWorkerErr::Failed);
        }
    }

    let mut current_url = initial_url;
    let mut current_bucket_hint = bucket_hint.map(str::to_owned);
    let mut refreshed_after_403 = false;
    let mut force_restart = !identity_matches;
    for _attempt in 0..4 {
        let resume_from = if force_restart { 0 } else { existing_part_len };
        let stored_validator = if resume_from > 0 {
            load_part_validator(dest_path)
        } else {
            None
        };
        let if_range = stored_validator
            .as_ref()
            .and_then(PartRangeValidator::if_range_value);

        let resp = send_s3_get_following_allowlisted_redirects(
            &client,
            &current_url,
            current_bucket_hint.as_deref(),
            resume_from,
            if_range,
            cancel_flag,
        )?;

        let status = resp.status();
        if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED)
            && !refreshed_after_403
        {
            if let Some(refresher) = refresh_url {
                refreshed_after_403 = true;
                match refresher() {
                    Ok((new_url, new_bucket)) => {
                        current_url = new_url;
                        if new_bucket.is_some() {
                            current_bucket_hint = new_bucket;
                        }
                        continue;
                    }
                    Err(refresh_err) => {
                        return Err(S3DownloadWorkerErr::Failed(format!(
                            "云端签名链接返回 {} 且刷新失败: {refresh_err}",
                            status.as_u16()
                        )));
                    }
                }
            }
        }
        if matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
        ) {
            return Err(S3DownloadWorkerErr::Failed(
                "云端文件已过期或不可访问（401/403/404）".to_owned(),
            ));
        }
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            if let Some(exp) = expected_size {
                if resume_from == exp && exp > 0 {
                    return validate_and_finalize_hyp3_part(dest_path, expected_size, identity)
                        .map_err(S3DownloadWorkerErr::Failed);
                }
            }
            if !force_restart && resume_from > 0 {
                clear_part_validator(dest_path);
                force_restart = true;
                continue;
            }
            return Err(S3DownloadWorkerErr::Failed(
                "远端拒绝 Range 断点续传（HTTP 416）".to_owned(),
            ));
        }

        validate_download_response_headers(&resp)?;

        let response_validator = PartRangeValidator {
            etag: strong_etag_from_headers(resp.headers()),
            last_modified: last_modified_from_headers(resp.headers()),
        };

        let (append_mode, start_offset, total_bytes) = if resume_from > 0
            && status == StatusCode::PARTIAL_CONTENT
        {
            if let Some(ref prev) = stored_validator {
                let etag_mismatch = matches!(
                    (&prev.etag, &response_validator.etag),
                    (Some(a), Some(b)) if a != b
                );
                let lm_mismatch = prev.etag.is_none()
                    && matches!(
                        (&prev.last_modified, &response_validator.last_modified),
                        (Some(a), Some(b)) if a != b
                    );
                if etag_mismatch || lm_mismatch {
                    clear_part_validator(dest_path);
                    if !force_restart {
                        force_restart = true;
                        continue;
                    }
                }
            }
            let cr = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    S3DownloadWorkerErr::Failed("206 响应缺少 Content-Range 头".to_owned())
                })?;
            let (range_start, range_total) = parse_content_range_header(cr).ok_or_else(|| {
                S3DownloadWorkerErr::Failed("206 响应 Content-Range 格式无效".to_owned())
            })?;
            if range_start != resume_from {
                return Err(S3DownloadWorkerErr::Failed(format!(
                    "断点续传偏移不匹配（期望 {resume_from}，返回 {range_start}）"
                )));
            }
            (true, resume_from, expected_size.or(range_total))
        } else if status == StatusCode::OK {
            // Server returned 200 OK (fresh transfer, Range ignored, or If-Range mismatch):
            // truncate `.part` to 0 cleanly!
            clear_part_validator(dest_path);
            (false, 0u64, expected_size.or_else(|| resp.content_length()))
        } else {
            return Err(S3DownloadWorkerErr::Failed(format!(
                "S3 下载失败（HTTP {}）",
                status.as_u16()
            )));
        };

        write_part_validator(dest_path, &response_validator);

        let preparation = if append_mode {
            FilePreparation::Resume {
                offset: start_offset,
            }
        } else {
            FilePreparation::Restart
        };
        let mut file = open_part_for_transfer(dest_path, preparation)
            .map_err(|e| S3DownloadWorkerErr::Failed(format!("打开暂存文件失败: {e}")))?;

        let mut reader = resp;
        let (chunk_tx, chunk_rx) =
            std::sync::mpsc::sync_channel::<Result<Vec<u8>, std::io::Error>>(2);
        let _reader_thread = thread::spawn(move || {
            let mut local_buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
            loop {
                match reader.read(&mut local_buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if chunk_tx.send(Ok(local_buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = chunk_tx.send(Err(e));
                        break;
                    }
                }
            }
        });

        let mut written = start_offset;
        let mut window_started = Instant::now();
        let mut last_chunk_at = Instant::now();
        let mut window_bytes = 0u64;
        let poll_slice = idle_timeout.min(Duration::from_millis(50));

        update_download_progress(downloads_ref, key, |p| {
            p.bytes_downloaded = written;
            p.total_bytes = total_bytes;
        });

        loop {
            if cancel_flag.load(Ordering::SeqCst) {
                let _ = file.flush();
                drop(file);
                return Err(S3DownloadWorkerErr::Cancelled);
            }
            let chunk = match chunk_rx.recv_timeout(poll_slice) {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(e)) => {
                    return Err(S3DownloadWorkerErr::Failed(format!(
                        "读取下载数据流失败: {e}"
                    )));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if last_chunk_at.elapsed() > idle_timeout {
                        return Err(S3DownloadWorkerErr::Failed(
                            "下载数据流空闲读取超时".to_owned(),
                        ));
                    }
                    continue;
                }
            };
            let n = chunk.len();
            last_chunk_at = Instant::now();
            if let Some(limit) = expected_size.or(total_bytes) {
                let next = written.checked_add(n as u64).ok_or_else(|| {
                    S3DownloadWorkerErr::Failed("下载字节数超过允许上限".to_owned())
                })?;
                if next > limit {
                    return Err(S3DownloadWorkerErr::Failed(format!(
                        "下载字节数超过允许上限（上限 {limit}）"
                    )));
                }
            }
            file.write_all(&chunk)
                .map_err(|e| S3DownloadWorkerErr::Failed(format!("写入暂存文件失败: {e}")))?;
            written += n as u64;
            window_bytes += n as u64;

            let elapsed = window_started.elapsed().as_secs_f64();
            if elapsed >= SPEED_EMA_WINDOW_SECS {
                let speed = (window_bytes as f64 / elapsed) as u64;
                update_download_progress(downloads_ref, key, |p| {
                    p.bytes_downloaded = written;
                    p.total_bytes = total_bytes;
                    p.speed_bps = speed;
                });
                window_started = Instant::now();
                window_bytes = 0;
            } else {
                update_download_progress(downloads_ref, key, |p| {
                    p.bytes_downloaded = written;
                    p.total_bytes = total_bytes;
                });
            }
        }

        file.sync_all()
            .map_err(|e| S3DownloadWorkerErr::Failed(format!("刷盘暂存文件失败: {e}")))?;
        drop(file);

        if written == 0 {
            return Err(S3DownloadWorkerErr::Failed(
                "下载文件为空（0 字节）".to_owned(),
            ));
        }
        let final_expected = expected_size.or(total_bytes);
        if let Some(exp) = final_expected {
            if written != exp {
                return Err(S3DownloadWorkerErr::Failed(format!(
                    "下载字节数不完整（预期 {exp}，实际 {written}）"
                )));
            }
        }

        let finalized_len = validate_and_finalize_hyp3_part(dest_path, final_expected, identity)
            .map_err(S3DownloadWorkerErr::Failed)?;
        return Ok(finalized_len);
    }

    Err(S3DownloadWorkerErr::Failed("下载重试次数已耗尽".to_owned()))
}

fn send_s3_get_following_allowlisted_redirects(
    client: &reqwest::blocking::Client,
    initial_url: &reqwest::Url,
    bucket_hint: Option<&str>,
    resume_from: u64,
    if_range: Option<&str>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<reqwest::blocking::Response, S3DownloadWorkerErr> {
    let mut current = initial_url.clone();
    for hop in 0..=S3_MAX_REDIRECT_HOPS {
        if cancel_flag.load(Ordering::SeqCst) {
            return Err(S3DownloadWorkerErr::Cancelled);
        }
        let mut req = client.get(current.clone());
        if resume_from > 0 {
            req = req.header(RANGE, format!("bytes={resume_from}-"));
            if let Some(validator) = if_range.filter(|v| !v.is_empty()) {
                req = req.header(IF_RANGE, validator);
            }
        }
        let resp = req
            .send()
            .map_err(|e| S3DownloadWorkerErr::Failed(format!("下载网络请求失败: {e}")))?;
        if resp.status().is_redirection() {
            if hop == S3_MAX_REDIRECT_HOPS {
                return Err(S3DownloadWorkerErr::Failed("下载重定向次数过多".to_owned()));
            }
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| S3DownloadWorkerErr::Failed("重定向缺少 Location 头".to_owned()))?;
            let next = current
                .join(loc)
                .map_err(|_| S3DownloadWorkerErr::Failed("重定向目标 URL 无效".to_owned()))?;
            validate_download_url_for_runtime(next.as_str(), bucket_hint)
                .map_err(|e| S3DownloadWorkerErr::Failed(format!("拒绝不安全的下载重定向: {e}")))?;
            current = next;
            continue;
        }
        return Ok(resp);
    }
    Err(S3DownloadWorkerErr::Failed("下载重定向超限".to_owned()))
}

fn parse_content_range_header(raw: &str) -> Option<(u64, Option<u64>)> {
    let rest = raw.trim().strip_prefix("bytes ")?;
    let (range_part, total_part) = rest.split_once('/')?;
    let (start_str, _end_str) = range_part.split_once('-')?;
    let start = start_str.trim().parse::<u64>().ok()?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        Some(total_part.trim().parse::<u64>().ok()?)
    };
    Some((start, total))
}

fn validate_download_response_headers(
    response: &reqwest::blocking::Response,
) -> Result<(), S3DownloadWorkerErr> {
    let encodings: Vec<_> = response
        .headers()
        .get_all(CONTENT_ENCODING)
        .iter()
        .collect();
    if encodings.len() > 1 {
        return Err(S3DownloadWorkerErr::Failed(
            "下载响应包含多个 Content-Encoding 头".to_owned(),
        ));
    }
    if let Some(value) = encodings.first() {
        let encoding = value
            .to_str()
            .map_err(|_| S3DownloadWorkerErr::Failed("下载 Content-Encoding 头无效".to_owned()))?;
        if !encoding.trim().eq_ignore_ascii_case("identity") {
            return Err(S3DownloadWorkerErr::Failed(format!(
                "下载响应使用了不允许的 Content-Encoding: {encoding}"
            )));
        }
    }

    let content_types: Vec<_> = response.headers().get_all(CONTENT_TYPE).iter().collect();
    if content_types.len() > 1 {
        return Err(S3DownloadWorkerErr::Failed(
            "下载响应包含多个 Content-Type 头".to_owned(),
        ));
    }
    if let Some(value) = content_types.first() {
        let content_type = value
            .to_str()
            .map_err(|_| S3DownloadWorkerErr::Failed("下载 Content-Type 头无效".to_owned()))?;
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if ![
            "application/octet-stream",
            "application/zip",
            "application/x-zip-compressed",
            "binary/octet-stream",
        ]
        .contains(&mime.as_str())
        {
            return Err(S3DownloadWorkerErr::Failed(format!(
                "下载响应使用了不允许的 Content-Type: {content_type}"
            )));
        }
    }
    Ok(())
}

fn update_download_progress(
    downloads_ref: &Arc<Mutex<HashMap<DownloadKey, ActiveDownloadEntry>>>,
    key: &DownloadKey,
    f: impl FnOnce(&mut Hyp3DownloadProgress),
) {
    let mut guard = downloads_ref
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(entry) = guard.get_mut(key) {
        f(&mut entry.progress);
    }
}

fn validate_download_url_for_runtime(
    url_str: &str,
    bucket_hint: Option<&str>,
) -> Result<reqwest::Url, ShellError> {
    #[cfg(test)]
    if let Ok(parsed) = reqwest::Url::parse(url_str.trim()) {
        if parsed.scheme() == "http" && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost"))
        {
            return Ok(parsed);
        }
    }
    let validated = validate_hyp3_download_url(url_str, bucket_hint).map_err(hyp3_err_to_shell)?;
    reqwest::Url::parse(validated.as_str())
        .map_err(|e| shell_err("HYP3_UNSAFE_URL", &format!("URL 解析失败: {e}")))
}

pub(crate) fn validate_output_dir(
    raw: &str,
    allow_temp_for_test: bool,
) -> Result<PathBuf, ShellError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(shell_err("HYP3_INVALID_OUTPUT_DIR", "下载目录路径无效"));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(shell_err(
            "HYP3_INVALID_OUTPUT_DIR",
            "下载目录必须为绝对路径",
        ));
    }
    if !allow_temp_for_test && is_temporary_system_path(trimmed) {
        return Err(shell_err(
            "HYP3_INVALID_OUTPUT_DIR",
            "不能将系统临时目录设为 HyP3 持久化下载目录，请选择用户目录或数据盘文件夹",
        ));
    }
    Ok(path)
}

fn is_temporary_system_path(raw: &str) -> bool {
    let norm = raw.trim().replace('\\', "/").to_ascii_lowercase();
    norm == "/tmp"
        || norm.starts_with("/tmp/")
        || norm == "/private/tmp"
        || norm.starts_with("/private/tmp/")
        || norm == "/var/tmp"
        || norm.starts_with("/var/tmp/")
        || norm.starts_with("/var/folders/")
        || norm.starts_with("/private/var/folders/")
        || norm.ends_with("/appdata/local/temp")
        || norm.contains("/appdata/local/temp/")
        || norm == "c:/windows/temp"
        || norm.starts_with("c:/windows/temp/")
}

pub(crate) fn load_prefs_unlocked(data_dir: &Path) -> Result<Hyp3Prefs, ShellError> {
    let path = data_dir.join(HYP3_PREFS_FILENAME);
    if !path.exists() {
        return Ok(Hyp3Prefs::default());
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| shell_err("HYP3_STORAGE_READ", &format!("读取 HyP3 偏好设置失败: {e}")))?;
    serde_json::from_str(&text).map_err(|e| {
        shell_err(
            "HYP3_STORAGE_DECODE",
            &format!("解析 HyP3 偏好设置失败: {e}"),
        )
    })
}

pub(crate) fn load_store_unlocked(data_dir: &Path) -> Result<Hyp3PersistedStore, ShellError> {
    let path = data_dir.join(HYP3_JOBS_FILENAME);
    if !path.exists() {
        return Ok(Hyp3PersistedStore {
            schema_version: HYP3_STORE_SCHEMA_VERSION,
            jobs: Vec::new(),
            materialized_workspaces: Vec::new(),
            job_name_aliases: BTreeMap::new(),
        });
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| shell_err("HYP3_STORAGE_READ", &format!("读取 HyP3 任务缓存失败: {e}")))?;
    serde_json::from_str(&text).map_err(|e| {
        shell_err(
            "HYP3_STORAGE_DECODE",
            &format!("解析 HyP3 任务缓存失败: {e}"),
        )
    })
}

pub(crate) fn write_atomic_json<T: Serialize>(target: &Path, value: &T) -> Result<(), ShellError> {
    let parent = target
        .parent()
        .ok_or_else(|| shell_err("HYP3_STORAGE_WRITE", "持久化路径缺少父目录"))?;
    fs::create_dir_all(parent)
        .map_err(|e| shell_err("HYP3_STORAGE_WRITE", &format!("创建配置目录失败: {e}")))?;
    let payload = serde_json::to_vec_pretty(value)
        .map_err(|e| shell_err("HYP3_STORAGE_WRITE", &format!("序列化配置失败: {e}")))?;

    let fname = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("hyp3.json");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".{fname}.{}.{nanos}.tmp", std::process::id()));

    {
        let mut file = File::create(&tmp_path)
            .map_err(|e| shell_err("HYP3_STORAGE_WRITE", &format!("创建临时文件失败: {e}")))?;
        if let Err(e) = file.write_all(&payload).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err(shell_err(
                "HYP3_STORAGE_WRITE",
                &format!("写入临时文件失败: {e}"),
            ));
        }
        // Handle dropped cleanly at scope exit BEFORE rename (Windows-safe).
    }

    let mut last_err = None;
    for attempt in 0..4 {
        match fs::rename(&tmp_path, target) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt < 3 {
                    thread::sleep(Duration::from_millis(25 * (attempt + 1)));
                }
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err(shell_err(
        "HYP3_STORAGE_WRITE",
        &format!(
            "替换配置文件失败: {}",
            last_err.map(|e| e.to_string()).unwrap_or_default()
        ),
    ))
}

fn merge_tracked_jobs(
    existing: &mut Vec<Hyp3TrackedJob>,
    deployment: Hyp3Deployment,
    incoming: &[Hyp3TrackedJob],
    prune_absent_for_deployment: bool,
    job_name_aliases: &BTreeMap<String, String>,
) {
    let mut prev_downloads: HashMap<
        (Hyp3Deployment, String),
        BTreeMap<String, Hyp3LocalDownloadRecord>,
    > = HashMap::new();
    let mut prev_local_names: HashMap<(Hyp3Deployment, String), Option<String>> = HashMap::new();
    for item in existing.iter() {
        let key = (item.deployment, item.job.job_id.clone());
        prev_downloads.insert(key.clone(), item.local_downloads.clone());
        prev_local_names.insert(key, item.local_project_name.clone());
    }

    let incoming_ids: std::collections::HashSet<&str> =
        incoming.iter().map(|i| i.job.job_id.as_str()).collect();

    if prune_absent_for_deployment {
        existing.retain(|t| {
            t.deployment != deployment
                || incoming_ids.contains(t.job.job_id.as_str())
                || !t.local_downloads.is_empty()
        });
    }

    for inc in incoming {
        let key = (deployment, inc.job.job_id.clone());
        let saved_downloads = prev_downloads.remove(&key).unwrap_or_default();
        let saved_local_name = prev_local_names.remove(&key).flatten();
        let mut merged = inc.clone();
        if !saved_downloads.is_empty() {
            merged.local_downloads = saved_downloads;
        }
        if merged.local_project_name.is_none() {
            merged.local_project_name = saved_local_name
                .or_else(|| job_name_aliases.get(&merged.job.job_id).cloned())
                .or_else(|| {
                    merged
                        .job
                        .name
                        .as_deref()
                        .and_then(|rn| job_name_aliases.get(rn).cloned())
                });
        }
        if let Some(slot) = existing
            .iter_mut()
            .find(|t| t.deployment == deployment && t.job.job_id == inc.job.job_id)
        {
            *slot = merged;
        } else {
            existing.push(merged);
        }
    }

    existing.sort_by(|a, b| b.job.request_time.cmp(&a.job.request_time));
}

fn hyp3_job_request_name(req: &Hyp3NewJobRequest) -> Option<&str> {
    match req {
        Hyp3NewJobRequest::RtcGamma { name, .. }
        | Hyp3NewJobRequest::InsarGamma { name, .. }
        | Hyp3NewJobRequest::InsarIsceBurst { name, .. }
        | Hyp3NewJobRequest::InsarIsceMultiBurst { name, .. } => name.as_deref(),
    }
}

fn set_hyp3_job_request_name(req: &mut Hyp3NewJobRequest, new_name: Option<String>) {
    match req {
        Hyp3NewJobRequest::RtcGamma { name, .. }
        | Hyp3NewJobRequest::InsarGamma { name, .. }
        | Hyp3NewJobRequest::InsarIsceBurst { name, .. }
        | Hyp3NewJobRequest::InsarIsceMultiBurst { name, .. } => *name = new_name,
    }
}

fn make_opaque_remote_alias(deployment: Hyp3Deployment, seed_idx: usize, salt: u128) -> String {
    let raw = format!(
        "{}:{}:{seed_idx}:{salt}",
        deployment.as_str(),
        std::process::id()
    );
    let hash = digest::digest(&digest::SHA256, raw.as_bytes());
    let mut short_hex = String::with_capacity(8);
    for b in hash.as_ref().iter().take(4) {
        short_hex.push_str(&format!("{b:02x}"));
    }
    format!("eo-{short_hex}")
}

type AnonymizedHyp3Jobs = (
    Vec<Hyp3NewJobRequest>,
    Vec<Option<String>>,
    Vec<(String, String)>,
);

fn anonymize_job_batch(
    deployment: Hyp3Deployment,
    jobs: &[Hyp3NewJobRequest],
) -> AnonymizedHyp3Jobs {
    let base_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut alias_by_orig: HashMap<String, String> = HashMap::new();
    let mut alias_pairs: Vec<(String, String)> = Vec::new();
    let mut local_names: Vec<Option<String>> = Vec::with_capacity(jobs.len());
    let mut rewritten: Vec<Hyp3NewJobRequest> = Vec::with_capacity(jobs.len());

    for (idx, job) in jobs.iter().enumerate() {
        let mut copy = job.clone();
        if let Some(orig) = hyp3_job_request_name(job)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let alias = if let Some(existing) = alias_by_orig.get(orig) {
                existing.clone()
            } else {
                let candidate = make_opaque_remote_alias(deployment, idx, base_nanos);
                alias_by_orig.insert(orig.to_owned(), candidate.clone());
                alias_pairs.push((candidate.clone(), orig.to_owned()));
                candidate
            };
            set_hyp3_job_request_name(&mut copy, Some(alias));
            local_names.push(Some(orig.to_owned()));
        } else {
            let alias = make_opaque_remote_alias(deployment, idx, base_nanos);
            set_hyp3_job_request_name(&mut copy, Some(alias));
            local_names.push(None);
        }
        rewritten.push(copy);
    }

    (rewritten, local_names, alias_pairs)
}

fn deployment_alias_key(deployment: Hyp3Deployment, remote_alias: &str) -> String {
    format!("{}:{}", deployment.as_str(), remote_alias)
}

fn resolve_remote_name_filters(
    requested: &str,
    deployment: Hyp3Deployment,
    aliases: &BTreeMap<String, String>,
    jobs: &[Hyp3TrackedJob],
) -> Vec<String> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let prefix = format!("{}:", deployment.as_str());
    let mut matches = HashSet::new();
    for (key, local_name) in aliases {
        if key.starts_with(&prefix) && local_name.as_str() == trimmed {
            matches.insert(key[prefix.len()..].to_owned());
        }
    }
    for tracked in jobs
        .iter()
        .filter(|tracked| tracked.deployment == deployment)
    {
        let local_matches = tracked
            .local_project_name
            .as_deref()
            .is_some_and(|name| name.trim() == trimmed)
            || aliases
                .get(&tracked.job.job_id)
                .is_some_and(|name| name.trim() == trimmed);
        if local_matches {
            if let Some(remote_name) = tracked
                .job
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                matches.insert(remote_name.to_owned());
            }
        }
    }
    if matches.is_empty() {
        matches.insert(trimmed.to_owned());
    }
    let mut matches = matches.into_iter().collect::<Vec<_>>();
    matches.sort();
    matches
}

fn tracked_job_matches_name_filter(
    tracked: &Hyp3TrackedJob,
    requested: &str,
    remote_names: &[String],
    aliases: &BTreeMap<String, String>,
) -> bool {
    let requested = requested.trim();
    tracked
        .local_project_name
        .as_deref()
        .is_some_and(|name| name.trim() == requested)
        || tracked
            .job
            .name
            .as_deref()
            .is_some_and(|name| remote_names.iter().any(|remote| name.trim() == remote))
        || aliases
            .get(&tracked.job.job_id)
            .is_some_and(|name| name.trim() == requested)
}

fn trim_alias_map(map: &mut BTreeMap<String, String>, max_entries: usize) {
    while map.len() > max_entries {
        if let Some(first_key) = map.keys().next().cloned() {
            map.remove(&first_key);
        } else {
            break;
        }
    }
}

fn refresh_local_existence(jobs: &mut [Hyp3TrackedJob]) {
    for tracked in jobs {
        for rec in tracked.local_downloads.values_mut() {
            rec.exists_on_disk = Path::new(&rec.saved_path).is_file();
        }
    }
}

pub(crate) fn is_expired_iso(raw: &str) -> bool {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc) <= Utc::now())
        .unwrap_or(false)
}

const MAX_INSPECT_TXT_BYTES: u64 = 256 * 1024;
const MAX_INSPECT_PNG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ZIP_ENTRIES_PER_ARCHIVE: usize = 256;
const MAX_TOTAL_WORKSPACE_ENTRIES: usize = 10_000;
const MAX_SINGLE_UNPACKED_FILE_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB
const MAX_TOTAL_UNPACKED_BYTES: u64 = 8 * 1024 * 1024 * 1024; // 8 GiB

#[derive(Clone, Debug, Default)]
pub(crate) struct ParsedHyp3TxtMetadata {
    pub(crate) reference_granule: Option<String>,
    pub(crate) secondary_granule: Option<String>,
    pub(crate) reference_date: Option<String>,
    pub(crate) secondary_date: Option<String>,
    pub(crate) pass_direction: Option<String>,
    pub(crate) bperp_m: Option<f64>,
    pub(crate) heading_deg: Option<f64>,
    pub(crate) looks: Option<String>,
    pub(crate) dem_source: Option<String>,
    pub(crate) unwrapping_type: Option<String>,
    pub(crate) water_mask: Option<bool>,
    pub(crate) radar_lines: Option<u32>,
    pub(crate) radar_samples: Option<u32>,
}

pub(crate) fn read_bounded_zip_entry<R: Read>(
    reader: R,
    limit: u64,
) -> Result<Vec<u8>, ShellError> {
    let mut buf = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| shell_err("HYP3_ZIP_READ", &format!("读取 ZIP 条目内容失败: {e}")))?;
    if buf.len() as u64 > limit {
        return Err(shell_err(
            "HYP3_ZIP_ENTRY_TOO_LARGE",
            "压缩包单条目体积超出读取安全上限",
        ));
    }
    Ok(buf)
}

fn extract_s1_date8_from_id(id: &str) -> Option<String> {
    for seg in id.split('_') {
        if seg.len() >= 15 && seg.as_bytes().get(8) == Some(&b'T') {
            let prefix = &seg[..8];
            if prefix.bytes().all(|b| b.is_ascii_digit()) {
                return Some(prefix.to_owned());
            }
        }
    }
    None
}

pub(crate) fn parse_hyp3_metadata_txt(text: &str) -> ParsedHyp3TxtMetadata {
    let mut out = ParsedHyp3TxtMetadata::default();
    let mut range_looks: Option<u32> = None;
    let mut az_looks: Option<u32> = None;

    for raw in text.lines() {
        let Some((k, v)) = raw.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "Reference Granule" => {
                out.reference_date = extract_s1_date8_from_id(val);
                out.reference_granule = Some(val.to_owned());
            }
            "Secondary Granule" => {
                out.secondary_date = extract_s1_date8_from_id(val);
                out.secondary_granule = Some(val.to_owned());
            }
            "Reference Pass Direction" => {
                out.pass_direction = Some(val.to_owned());
            }
            "Baseline" => {
                if let Ok(bp) = val.parse::<f64>() {
                    if bp.is_finite() {
                        out.bperp_m = Some(bp);
                    }
                }
            }
            "Heading" => {
                if let Ok(hd) = val.parse::<f64>() {
                    if hd.is_finite() {
                        out.heading_deg = Some(hd);
                    }
                }
            }
            "Range looks" => {
                range_looks = val.parse::<u32>().ok();
            }
            "Azimuth looks" => {
                az_looks = val.parse::<u32>().ok();
            }
            "DEM source" => {
                out.dem_source = Some(val.to_owned());
            }
            "Unwrapping type" => {
                out.unwrapping_type = Some(val.to_owned());
            }
            "Water mask" => {
                out.water_mask = Some(matches!(
                    val.to_ascii_lowercase().as_str(),
                    "yes" | "true" | "1"
                ));
            }
            "Radar n lines" => {
                out.radar_lines = val.parse::<u32>().ok();
            }
            "Radar n samples" => {
                out.radar_samples = val.parse::<u32>().ok();
            }
            _ => {}
        }
    }
    if let (Some(r), Some(a)) = (range_looks, az_looks) {
        out.looks = Some(format!("{r}x{a}"));
    }
    out
}

pub(crate) fn is_zip_entry_symlink<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> bool {
    if entry.is_symlink() {
        return true;
    }
    if let Some(mode) = entry.unix_mode() {
        return (mode & 0o170_000) == 0o120_000;
    }
    false
}

pub(crate) fn safe_enclosed_zip_relpath(raw_name: &str) -> Result<PathBuf, ShellError> {
    let normalized = raw_name.replace('\\', "/");
    let without_trailing = normalized.trim_end_matches('/');
    if without_trailing.is_empty()
        || without_trailing.contains('\0')
        || without_trailing.starts_with('/')
        || without_trailing.chars().nth(1).is_some_and(|ch| ch == ':')
    {
        return Err(shell_err(
            "HYP3_ZIP_SLIP_BLOCKED",
            "检测到压缩包绝对或非法路径，已拒绝解包",
        ));
    }
    let rel = PathBuf::from(without_trailing);
    if rel.is_absolute() {
        return Err(shell_err(
            "HYP3_ZIP_SLIP_BLOCKED",
            "检测到压缩包绝对路径，已拒绝解包",
        ));
    }
    for comp in rel.components() {
        match comp {
            std::path::Component::Normal(_) => {}
            _ => {
                return Err(shell_err(
                    "HYP3_ZIP_SLIP_BLOCKED",
                    "检测到压缩包相对路径穿越，已拒绝解包",
                ));
            }
        }
    }
    Ok(rel)
}

pub(crate) fn strip_single_root_component(rel: &Path) -> PathBuf {
    let mut comps: Vec<_> = rel.components().collect();
    if comps.len() >= 2 {
        comps.remove(0);
    }
    comps.into_iter().collect()
}

struct PlannedWorkspaceEntry {
    index: usize,
    relative_path: PathBuf,
    size: u64,
    crc32: u32,
}

struct PlannedWorkspaceArchive {
    stem: String,
    zip_path: PathBuf,
    entries: Vec<PlannedWorkspaceEntry>,
    has_conncomp: bool,
    has_water_mask: bool,
}

fn ensure_no_symlink_components(root: &Path, path: &Path) -> Result<(), ShellError> {
    if !path.starts_with(root) {
        return Err(shell_err("HYP3_UNSAFE_PATH", "目标路径超出受管目录边界"));
    }
    let mut current = root.to_path_buf();
    for component in path
        .strip_prefix(root)
        .unwrap_or(Path::new(""))
        .components()
    {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(shell_err(
                    "HYP3_SYMLINK_BLOCKED",
                    "受管目录路径包含符号链接，已阻止写入",
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(shell_err(
                    "HYP3_UNSAFE_PATH",
                    &format!("无法检查受管目录路径: {err}"),
                ));
            }
        }
    }
    Ok(())
}

fn preflight_workspace_location(workspace: &Path) -> Result<(), ShellError> {
    match fs::symlink_metadata(workspace) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(shell_err(
                "HYP3_SYMLINK_BLOCKED",
                "MintPy 工作区根目录不能是符号链接",
            ));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                "MintPy 工作区路径已存在且不是目录",
            ));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(shell_err(
                "HYP3_WORKSPACE_CREATE_FAILED",
                &format!("无法检查 MintPy 工作区路径: {err}"),
            ));
        }
    }
    ensure_no_symlink_components(workspace, &workspace.join("interferograms"))?;
    ensure_no_symlink_components(workspace, &workspace.join("aligned"))?;
    for name in [
        "smallbaselineApp.cfg",
        "prepare_hyp3_for_mintpy.py",
        "bperp_file.txt",
        "plot_baseline_network.py",
        "run_mintpy.sh",
        "run_mintpy.ps1",
    ] {
        ensure_no_symlink_components(workspace, &workspace.join(name))?;
    }
    Ok(())
}

fn plan_workspace_archive(
    archive: &mut zip::ZipArchive<File>,
    stem: String,
    zip_path: PathBuf,
    total_entries: &mut usize,
    total_unpacked_bytes: &mut u64,
) -> Result<PlannedWorkspaceArchive, ShellError> {
    if archive.len() > MAX_ZIP_ENTRIES_PER_ARCHIVE {
        return Err(shell_err(
            "HYP3_ZIP_TOO_MANY_ENTRIES",
            "单个压缩包内文件数量超出安全上限",
        ));
    }
    let mut entries = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut has_conncomp = false;
    let mut has_water_mask = false;
    let mut has_metadata = false;
    let mut has_unwrapped = false;
    let mut has_coherence = false;
    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取 ZIP 条目失败: {e}")))?;
        if entry.encrypted() {
            return Err(shell_err(
                "HYP3_ZIP_ENCRYPTED",
                "拒绝解包受密码保护的 ZIP 文件",
            ));
        }
        let entry_name = entry
            .name()
            .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取 ZIP 条目名失败: {e}")))?;
        let rel = safe_enclosed_zip_relpath(entry_name.as_ref())?;
        if is_zip_entry_symlink(&entry) {
            return Err(shell_err(
                "HYP3_SYMLINK_BLOCKED",
                "检测到压缩包包含符号链接条目，已拒绝解包",
            ));
        }
        if entry.is_dir() {
            continue;
        }
        let stripped = strip_single_root_component(&rel);
        let hidden_entry = stripped.components().any(|component| {
            component
                .as_os_str()
                .to_str()
                .is_some_and(|name| name.starts_with('.'))
        });
        if hidden_entry {
            // Never unpack hidden files or macOS AppleDouble `._*` sidecars into
            // interferograms/ (they match MintPy's `*_unw_phase.tif` globs).
            continue;
        }
        *total_entries = total_entries
            .checked_add(1)
            .ok_or_else(|| shell_err("HYP3_ZIP_TOO_MANY_ENTRIES", "工作区文件计数溢出"))?;
        if *total_entries > MAX_TOTAL_WORKSPACE_ENTRIES {
            return Err(shell_err(
                "HYP3_ZIP_TOO_MANY_ENTRIES",
                "工作区总解包文件数超出安全上限",
            ));
        }
        if stripped.as_os_str().is_empty() || !seen_paths.insert(stripped.clone()) {
            return Err(shell_err(
                "HYP3_ZIP_SLIP_BLOCKED",
                "压缩包包含重复或非法的解包目标路径",
            ));
        }
        let remaining = MAX_TOTAL_UNPACKED_BYTES.saturating_sub(*total_unpacked_bytes);
        if entry.size() > remaining.min(MAX_SINGLE_UNPACKED_FILE_BYTES) {
            return Err(shell_err(
                "HYP3_ZIP_BOMB_BLOCKED",
                "解压体积超出安全预算限制，已终止解包",
            ));
        }
        *total_unpacked_bytes = total_unpacked_bytes
            .checked_add(entry.size())
            .ok_or_else(|| shell_err("HYP3_ZIP_BOMB_BLOCKED", "解压体积计数溢出"))?;
        let lower = stripped.to_string_lossy().to_ascii_lowercase();
        has_conncomp |= lower.ends_with("_conncomp.tif");
        has_water_mask |= lower.ends_with("_water_mask.tif");
        has_unwrapped |= lower.ends_with("_unw_phase.tif");
        has_coherence |= lower.ends_with("_corr.tif");
        has_metadata |= lower.ends_with(".txt") && !lower.ends_with("readme.md.txt");
        entries.push(PlannedWorkspaceEntry {
            index: idx,
            relative_path: stripped,
            size: entry.size(),
            crc32: entry.crc32(),
        });
    }
    if !has_unwrapped || !has_coherence || !has_metadata {
        return Err(shell_err(
            "HYP3_MINTPY_PRODUCT_INCOMPLETE",
            "HyP3 产物缺少 MintPy 所需的解缠相位、相干性或 colocated 元数据 txt 文件",
        ));
    }
    Ok(PlannedWorkspaceArchive {
        stem,
        zip_path,
        entries,
        has_conncomp,
        has_water_mask,
    })
}

fn pair_directory_complete(
    pair_dir: &Path,
    interferograms_dir: &Path,
    plan: &PlannedWorkspaceArchive,
) -> Result<bool, ShellError> {
    match fs::symlink_metadata(pair_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(shell_err(
                "HYP3_SYMLINK_BLOCKED",
                "干涉对目录不能是符号链接",
            ));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                "干涉对目标已存在且不是目录",
            ));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("无法检查干涉对目录: {err}"),
            ));
        }
    }
    if !dir_contains_tif_files(pair_dir) {
        return Ok(false);
    }
    for entry in &plan.entries {
        let path = pair_dir.join(&entry.relative_path);
        ensure_no_symlink_components(interferograms_dir, &path)?;
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return Ok(false);
        };
        if !meta.is_file() || meta.len() != entry.size {
            return Ok(false);
        }
        let file = File::open(&path).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("读取已有解包文件失败: {e}"),
            )
        })?;
        let mut hasher = crc32fast::Hasher::new();
        let mut limited = file.take(entry.size.saturating_add(1));
        let mut buffer = vec![0u8; DOWNLOAD_CHUNK_BYTES];
        loop {
            let read = limited.read(&mut buffer).map_err(|e| {
                shell_err(
                    "HYP3_WORKSPACE_UNPACK_FAILED",
                    &format!("校验已有解包文件失败: {e}"),
                )
            })?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        if hasher.finalize() != entry.crc32 {
            return Ok(false);
        }
    }
    Ok(true)
}

fn extract_planned_archive(
    plan: &PlannedWorkspaceArchive,
    stage_dir: &Path,
) -> Result<(), ShellError> {
    let file = File::open(&plan.zip_path)
        .map_err(|e| shell_err("HYP3_ZIP_OPEN", &format!("打开压缩包失败: {e}")))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("压缩包格式无效: {e}")))?;
    for planned in &plan.entries {
        let mut entry = archive
            .by_index(planned.index)
            .map_err(|e| shell_err("HYP3_ZIP_CORRUPT", &format!("读取 ZIP 条目失败: {e}")))?;
        let out_path = stage_dir.join(&planned.relative_path);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                shell_err(
                    "HYP3_WORKSPACE_UNPACK_FAILED",
                    &format!("创建解包父目录失败: {e}"),
                )
            })?;
        }
        let mut out_file = File::create(&out_path).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("写入解包文件失败: {e}"),
            )
        })?;
        let mut limited = (&mut entry).take(planned.size.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut out_file).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("解包数据写入失败: {e}"),
            )
        })?;
        if copied != planned.size {
            return Err(shell_err(
                "HYP3_ZIP_BOMB_BLOCKED",
                "解压数据与 ZIP 条目声明大小不一致",
            ));
        }
        out_file.sync_all().map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("刷盘解包文件失败: {e}"),
            )
        })?;
    }
    Ok(())
}

fn install_staged_pair(stage_dir: &Path, pair_dir: &Path) -> Result<(), ShellError> {
    let backup_dir = pair_dir.with_file_name(format!(
        ".{}.backup-{}-{}",
        pair_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("pair"),
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default()
    ));
    let had_previous = pair_dir.exists();
    if had_previous {
        fs::rename(pair_dir, &backup_dir).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("暂存旧干涉对失败: {e}"),
            )
        })?;
    }
    if let Err(err) = fs::rename(stage_dir, pair_dir) {
        if had_previous {
            let _ = fs::rename(&backup_dir, pair_dir);
        }
        return Err(shell_err(
            "HYP3_WORKSPACE_UNPACK_FAILED",
            &format!("安装完整干涉对失败: {err}"),
        ));
    }
    if had_previous {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    Ok(())
}

fn collect_mintpy_metadata_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), ShellError> {
    for entry in fs::read_dir(dir).map_err(|e| {
        shell_err(
            "HYP3_WORKSPACE_UNPACK_FAILED",
            &format!("读取干涉对元数据目录失败: {e}"),
        )
    })? {
        let entry = entry.map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("读取干涉对元数据条目失败: {e}"),
            )
        })?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| {
            shell_err(
                "HYP3_SYMLINK_BLOCKED",
                &format!("无法检查元数据 sidecar: {e}"),
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(shell_err("HYP3_SYMLINK_BLOCKED", "元数据目录包含符号链接"));
        }
        let hidden = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with('.'));
        if hidden {
            continue;
        }
        if meta.is_dir() {
            collect_mintpy_metadata_files(&path, files)?;
        } else if meta.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

fn stage_mintpy_metadata_sidecars(
    pair_dir: &Path,
    aligned_pair_dir: &Path,
    workspace_root: &Path,
) -> Result<(), ShellError> {
    ensure_no_symlink_components(workspace_root, aligned_pair_dir)?;
    fs::create_dir_all(aligned_pair_dir).map_err(|e| {
        shell_err(
            "HYP3_WORKSPACE_UNPACK_FAILED",
            &format!("创建 aligned 元数据目录失败: {e}"),
        )
    })?;
    let mut files = Vec::new();
    collect_mintpy_metadata_files(pair_dir, &mut files)?;
    let mut copied = 0usize;
    let mut copied_names = HashSet::new();
    for path in files {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".txt") || lower.ends_with("readme.md.txt") {
            continue;
        }
        if !copied_names.insert(name.to_owned()) {
            return Err(shell_err(
                "HYP3_MINTPY_DUPLICATE_METADATA",
                "干涉对包含重名元数据 txt sidecar，无法安全 colocate",
            ));
        }
        let bytes = fs::read(&path).map_err(|e| {
            shell_err(
                "HYP3_WORKSPACE_UNPACK_FAILED",
                &format!("读取元数据 sidecar 失败: {e}"),
            )
        })?;
        if bytes.len() as u64 > MAX_INSPECT_TXT_BYTES {
            return Err(shell_err(
                "HYP3_ZIP_ENTRY_TOO_LARGE",
                "元数据 sidecar 超出读取安全上限",
            ));
        }
        write_text_file_checked(
            &aligned_pair_dir.join(name),
            workspace_root,
            &String::from_utf8_lossy(&bytes),
        )?;
        copied += 1;
    }
    if copied == 0 {
        return Err(shell_err(
            "HYP3_MINTPY_PRODUCT_INCOMPLETE",
            "干涉对缺少可 colocate 的元数据 txt sidecar",
        ));
    }
    Ok(())
}

pub(crate) fn dir_contains_tif_files(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        if !name.starts_with('.')
            && p.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("tif"))
        {
            return true;
        }
    }
    false
}

pub(crate) fn extract_hyp3_metadata_from_dir_or_zip(
    pair_dir: &Path,
    archive: &mut zip::ZipArchive<File>,
) -> Option<ParsedHyp3TxtMetadata> {
    if let Ok(rd) = fs::read_dir(pair_dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if name.starts_with('.') {
                    continue;
                }
                let lower = name.to_ascii_lowercase();
                if p.is_file() && lower.ends_with(".txt") && !lower.ends_with("readme.md.txt") {
                    if let Ok(txt) = fs::read_to_string(&p) {
                        let parsed = parse_hyp3_metadata_txt(&txt);
                        if parsed.reference_date.is_some() && parsed.secondary_date.is_some() {
                            return Some(parsed);
                        }
                    }
                }
            }
        }
    }
    for idx in 0..archive.len().min(MAX_ZIP_ENTRIES_PER_ARCHIVE) {
        if let Ok(entry) = archive.by_index(idx) {
            let Ok(entry_name) = entry.name() else {
                continue;
            };
            if entry_name.split('/').any(|part| part.starts_with('.')) {
                continue;
            }
            let lower = entry_name.to_ascii_lowercase();
            if lower.ends_with(".txt") && !lower.ends_with("readme.md.txt") {
                if let Ok(bytes) = read_bounded_zip_entry(entry, MAX_INSPECT_TXT_BYTES) {
                    let parsed = parse_hyp3_metadata_txt(&String::from_utf8_lossy(&bytes));
                    if parsed.reference_date.is_some() && parsed.secondary_date.is_some() {
                        return Some(parsed);
                    }
                }
            }
        }
    }
    None
}

fn parse_ymd8_naive(ymd: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(ymd, "%Y%m%d").ok()
}

pub(crate) fn build_gamma_bperp_from_hyp3_metadata(pairs: &[ParsedHyp3TxtMetadata]) -> String {
    let mut adj: BTreeMap<String, Vec<(String, f64)>> = BTreeMap::new();
    let mut valid_edges: Vec<(String, String, f64)> = Vec::new();
    let mut seen_pair: HashSet<(String, String)> = HashSet::new();

    for meta in pairs {
        let (Some(d1), Some(d2)) = (meta.reference_date.as_ref(), meta.secondary_date.as_ref())
        else {
            continue;
        };
        if d1 == d2 {
            continue;
        }
        let Some(bp) = meta.bperp_m.filter(|value| value.is_finite()) else {
            continue;
        };
        let key = if d1 <= d2 {
            (d1.clone(), d2.clone())
        } else {
            (d2.clone(), d1.clone())
        };
        if seen_pair.insert(key) {
            valid_edges.push((d1.clone(), d2.clone(), bp));
            adj.entry(d1.clone()).or_default().push((d2.clone(), bp));
            adj.entry(d2.clone()).or_default().push((d1.clone(), -bp));
        }
    }

    if valid_edges.is_empty() {
        return String::new();
    }

    // Solve cumulative Bperp relative to earliest date across each connected component
    let mut abs_bperp: BTreeMap<String, f64> = BTreeMap::new();
    let sorted_dates: Vec<String> = adj.keys().cloned().collect();
    for root in &sorted_dates {
        if abs_bperp.contains_key(root) {
            continue;
        }
        abs_bperp.insert(root.clone(), 0.0);
        let mut queue = VecDeque::new();
        queue.push_back(root.clone());
        while let Some(cur) = queue.pop_front() {
            let cur_val = abs_bperp[&cur];
            if let Some(nbrs) = adj.get(&cur) {
                for (nxt, delta) in nbrs {
                    if !abs_bperp.contains_key(nxt) {
                        abs_bperp.insert(nxt.clone(), cur_val + delta);
                        queue.push_back(nxt.clone());
                    }
                }
            }
        }
    }

    let first_date = sorted_dates
        .first()
        .and_then(|s| parse_ymd8_naive(s))
        .unwrap_or_else(|| chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap());

    valid_edges.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut lines = Vec::with_capacity(valid_edges.len());
    for (idx, (d1, d2, raw_bp)) in valid_edges.iter().enumerate() {
        let bp1 = abs_bperp.get(d1).copied().unwrap_or(0.0);
        let bp2 = abs_bperp.get(d2).copied().unwrap_or(*raw_bp);
        let nd1 = parse_ymd8_naive(d1).unwrap_or(first_date);
        let nd2 = parse_ymd8_naive(d2).unwrap_or(first_date);
        let dt = (nd2 - nd1).num_days().abs() as f64;
        let t1 = (nd1 - first_date).num_days() as f64;
        let t2 = (nd2 - first_date).num_days() as f64;
        lines.push(format!(
            "{:>4}  {} {}  {:>10.5}  {:>9.4}  {:>10.5}  {:>10.5}  {:>9.4}  {:>9.4}",
            idx + 1,
            d1,
            d2,
            raw_bp,
            dt,
            t1,
            t2,
            bp1,
            bp2
        ));
    }
    lines.join("\n") + "\n"
}

pub(crate) fn sanitize_reference_lalo(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 2 {
        return None;
    }
    let lat: f64 = parts[0].parse().ok()?;
    let lon: f64 = parts[1].parse().ok()?;
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return None;
    }
    Some(format!("{lat:.6}, {lon:.6}"))
}

fn mintpy_missing_baseline_warning(
    pairs: &[ParsedHyp3TxtMetadata],
    unpacked_pair_count: usize,
) -> Option<String> {
    let missing_count = unpacked_pair_count.saturating_sub(pairs.len())
        + pairs
            .iter()
            .filter(|meta| !meta.bperp_m.is_some_and(|value| value.is_finite()))
            .count();
    if missing_count == 0 {
        None
    } else {
        Some(format!(
            "{missing_count} 个产物缺少有效可解析的 HyP3 元数据 Baseline 值，已跳过对应基线边，未将其记为 0。"
        ))
    }
}

fn mintpy_water_mask_warning(all_pairs_have_water_mask: bool) -> Option<&'static str> {
    if all_pairs_have_water_mask {
        None
    } else {
        Some(
            "部分产物缺少水体掩膜，smallbaselineApp.cfg 已注释 mintpy.load.waterMaskFile；MintPy 将不应用水体掩膜。",
        )
    }
}

fn resolve_mintpy_unwrap_error_method(
    requested: Hyp3MintpyUnwrapErrorMethod,
    all_pairs_have_conncomp: bool,
) -> (Hyp3MintpyUnwrapErrorMethod, Option<String>) {
    if requested.requires_conncomp() && !all_pairs_have_conncomp {
        (
            Hyp3MintpyUnwrapErrorMethod::No,
            Some(
                "请求的 bridging 解缠误差校正缺少完整的 connected-components 栅格，已自动降级为 no，避免掩盖低相干山体滑坡信号。"
                    .to_owned(),
            ),
        )
    } else {
        (requested, None)
    }
}

fn build_mintpy_cfg_text(
    batch_slug: &str,
    tropo_method: Hyp3MintpyTropoMethod,
    unwrap_error_method: Hyp3MintpyUnwrapErrorMethod,
    coh_thresh: f64,
    ref_lalo: Option<&str>,
    has_conncomp: bool,
    has_water_mask: bool,
) -> String {
    let conncomp_line = if has_conncomp {
        "mintpy.load.connCompFile      = ./aligned/[!.]*/[!.]*_conncomp_clip.tif"
    } else {
        "# mintpy.load.connCompFile omitted: no connected-components layers were supplied"
    };
    let water_mask_line = if has_water_mask {
        "mintpy.load.waterMaskFile     = ./aligned/[!.]*/[!.]*_water_mask_clip.tif"
    } else {
        "# mintpy.load.waterMaskFile omitted: no water-mask layers were supplied"
    };
    let unwrap_method = unwrap_error_method.as_str();
    let unwrap_parameters = if unwrap_error_method.requires_conncomp() {
        "mintpy.unwrapError.connCompMinArea = 100\nmintpy.unwrapError.bridgePtsRadius = 5"
    } else {
        ""
    };
    let tropo_options = match tropo_method {
        Hyp3MintpyTropoMethod::Pyaps => {
            "mintpy.troposphericDelay.method = pyaps\nmintpy.troposphericDelay.weatherModel = ERA5"
        }
        Hyp3MintpyTropoMethod::Opera => {
            "# OPERA correction reuses the configured NASA Earthdata credentials.\nmintpy.troposphericDelay.method = opera"
        }
        Hyp3MintpyTropoMethod::Gacos => {
            "mintpy.troposphericDelay.method = gacos\nmintpy.troposphericDelay.gacosDir = ./GACOS"
        }
        Hyp3MintpyTropoMethod::HeightCorrelation => {
            "# Height correlation can trade high-relief topography errors against deformation.\nmintpy.troposphericDelay.method = height_correlation"
        }
        Hyp3MintpyTropoMethod::No => "mintpy.troposphericDelay.method = no",
    };
    let ref_line = match ref_lalo {
        Some(lalo) => format!("mintpy.reference.lalo             = {lalo}"),
        None => "mintpy.reference.lalo             = auto".to_owned(),
    };
    format!(
        r#"# EOStage / HyP3-to-MintPy Configuration (workspace batch: {batch_slug})
mintpy.load.processor         = hyp3
mintpy.load.updateMode        = no
##-------- Geotiff inputs (generated by prepare_hyp3_for_mintpy.py)
mintpy.load.unwFile           = ./aligned/[!.]*/[!.]*_unw_phase_clip.tif
mintpy.load.corFile           = ./aligned/[!.]*/[!.]*_corr_clip.tif
mintpy.load.demFile           = ./aligned/[!.]*/[!.]*_dem_clip.tif
mintpy.load.incAngleFile      = ./aligned/[!.]*/[!.]*_lv_theta_clip.tif
mintpy.load.azAngleFile       = ./aligned/[!.]*/[!.]*_lv_phi_clip.tif
{water_mask_line}
{conncomp_line}
##-------- Network & Phase Unwrapping Quality
mintpy.network.coherenceBased = yes
mintpy.network.minCoherence   = {coh_thresh:.2}
mintpy.network.keepMinSpanTree = yes
mintpy.networkInversion.weightFunc = var
mintpy.unwrapError.method     = {unwrap_method}
{unwrap_parameters}
##-------- Reference & Tropospheric Delay
mintpy.solidEarthTides        = no
{ref_line}
{tropo_options}
mintpy.deramp                 = linear
mintpy.topographicResidual    = yes
"#
    )
}

fn build_mintpy_launcher_scripts(tropo_method: Hyp3MintpyTropoMethod) -> (String, String) {
    let target_srs_arg = if tropo_method == Hyp3MintpyTropoMethod::Gacos {
        " --target-srs EPSG:4326"
    } else {
        ""
    };
    let tropo_method = tropo_method.as_str();
    let run_sh_text = format!(
        "#!/usr/bin/env bash\nset -euo pipefail\ncd \"$(dirname \"$0\")\"\npython3 prepare_hyp3_for_mintpy.py --tropo-method {tropo_method}{target_srs_arg}\nsmallbaselineApp.py smallbaselineApp.cfg\npython3 plot_baseline_network.py --input ./bperp_file.txt --color-by coherence --coh-file ./coherenceSpatialAvg.txt -o ./out_baseline_network\n"
    );
    let run_ps1_text = format!(
        "$ErrorActionPreference = 'Stop'\nSet-Location -LiteralPath $PSScriptRoot\npython prepare_hyp3_for_mintpy.py --tropo-method {tropo_method}{target_srs_arg}\nif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\nsmallbaselineApp.py smallbaselineApp.cfg\nif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\npython plot_baseline_network.py --input .\\bperp_file.txt --color-by coherence --coh-file .\\coherenceSpatialAvg.txt -o .\\out_baseline_network\nif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n"
    );
    (run_sh_text, run_ps1_text)
}

pub(crate) fn build_mintpy_prep_script_text() -> String {
    r####"#!/usr/bin/env python3
"""
Align unpacked EOStage HyP3 GeoTIFF interferograms onto a common bounding grid for MintPy
and export 3-column mean spatial coherence table (`coherenceSpatialAvg.txt`).
Usage:
  python3 prepare_hyp3_for_mintpy.py --tropo-method pyaps
  python3 prepare_hyp3_for_mintpy.py --tropo-method gacos --target-srs EPSG:4326
"""

from __future__ import annotations

import argparse
import hashlib
from importlib import metadata
import json
import math
import os
import re
import shutil
from pathlib import Path

import numpy as np
from osgeo import gdal, osr

gdal.UseExceptions()

LAYER_SUFFIXES = (
    "_unw_phase.tif",
    "_unw_phase_clip.tif",
    "_corr.tif",
    "_corr_clip.tif",
    "_conncomp.tif",
    "_conncomp_clip.tif",
    "_dem.tif",
    "_dem_clip.tif",
    "_lv_theta.tif",
    "_lv_theta_clip.tif",
    "_lv_phi.tif",
    "_lv_phi_clip.tif",
    "_water_mask.tif",
    "_water_mask_clip.tif",
)


def is_ignored_name(path: Path) -> bool:
    """Ignore hidden files and macOS AppleDouble `._*` sidecars on ExFAT."""
    return path.name.startswith(".")


def remove_appledouble_sidecars(root: Path) -> int:
    if root.is_symlink() or not root.is_dir():
        return 0
    removed = 0
    for dirpath, _dirnames, filenames in os.walk(root, followlinks=False):
        if Path(dirpath).is_symlink():
            continue
        for fname in filenames:
            if not fname.startswith("._"):
                continue
            path = Path(dirpath) / fname
            try:
                if path.is_symlink() or path.is_file():
                    path.unlink()
                    removed += 1
            except OSError:
                pass
    return removed


def parse_version(value: str) -> tuple[int, int, int, int] | None:
    match = re.match(r"^\s*(\d+)(?:\.(\d+))?(?:\.(\d+))?(.*)$", value)
    if not match:
        return None
    major, minor, patch, suffix = match.groups()
    suffix = suffix.lower()
    recognized_suffix = re.match(
        r"^[._-]?(?:a|b|c|rc|alpha|beta|pre|preview|dev|post)\d*", suffix
    )
    if suffix and not recognized_suffix and not suffix.startswith("+"):
        return None
    is_prerelease = bool(
        re.match(r"^[._-]?(?:a|b|c|rc|alpha|beta|pre|preview|dev)\d*", suffix)
    )
    return int(major), int(minor or 0), int(patch or 0), 0 if is_prerelease else 1


def version_satisfies(installed: tuple[int, int, int, int], minimum: tuple[int, int, int]) -> bool:
    release = installed[:3]
    return release > minimum or (release == minimum and installed[3] >= 1)


def require_distribution_version(distribution: str, minimum: tuple[int, int, int]) -> None:
    try:
        installed = metadata.version(distribution)
    except metadata.PackageNotFoundError:
        raise SystemExit(
            f"{distribution} is not installed. Install {distribution} >= {'.'.join(map(str, minimum))}."
        )
    parsed = parse_version(installed)
    if parsed is None:
        raise SystemExit(
            f"Cannot parse the installed {distribution} version. Reinstall {distribution} >= {'.'.join(map(str, minimum))}."
        )
    if not version_satisfies(parsed, minimum):
        raise SystemExit(
            f"{distribution} {installed} is too old. Install {distribution} >= {'.'.join(map(str, minimum))}."
        )


def validate_cdsapirc() -> None:
    config = Path.home() / ".cdsapirc"
    try:
        text = config.read_text(encoding="utf-8")
    except (OSError, UnicodeError):
        raise SystemExit(
            "CDS credentials are missing or unreadable. Create ~/.cdsapirc with a current key and URL, then retry."
        )
    if "api/v2" in text.lower() or re.search(r"(?im)^\s*UID\s*:", text):
        raise SystemExit(
            "~/.cdsapirc uses a legacy CDS configuration. Replace the api/v2 URL and colon-prefixed UID key with the current CDS API format; no credential values are shown."
        )
    entries: dict[str, str] = {}
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#") or ":" not in line:
            continue
        name, value = line.split(":", 1)
        entries[name.strip().lower()] = value.strip().strip("\"'")
    cds_key = entries.get("key", "")
    if not entries.get("url") or not cds_key:
        raise SystemExit(
            "~/.cdsapirc must contain non-empty url and key entries. Update the file with the current CDS API format; no credential values are shown."
        )
    if ":" in cds_key:
        raise SystemExit(
            "~/.cdsapirc key uses a legacy colon-prefixed format. Replace it with the current CDS API key; no credential values are shown."
        )


def extract_pair_dates(name: str) -> tuple[str, str] | None:
    match = re.search(r"_(\d{8})(?:T\d{6})?_(\d{8})(?:T\d{6})?_", name)
    if not match:
        return None
    return match.group(1), match.group(2)


def remove_stale_gacos_h5() -> None:
    cache = Path("./inputs/GACOS.h5")
    if not cache.is_file():
        return
    try:
        if cache.stat().st_size == 0:
            cache.unlink()
            print("Removed empty stale ./inputs/GACOS.h5.")
            return
        import h5py
    except OSError:
        raise SystemExit("Cannot inspect ./inputs/GACOS.h5. Remove it manually if it is corrupted, then retry.")
    except ImportError:
        return
    try:
        with h5py.File(cache, "r"):
            pass
    except (OSError, ValueError):
        try:
            cache.unlink()
        except OSError:
            raise SystemExit("Cannot remove unreadable ./inputs/GACOS.h5. Remove it manually, then retry.")
        print("Removed unreadable stale ./inputs/GACOS.h5.")


def preflight_gacos(input_dir: Path) -> None:
    gacos_dir = Path("./GACOS")
    if not gacos_dir.is_dir():
        raise SystemExit("GACOS mode requires a ./GACOS directory containing dated ZTD files.")
    remove_stale_gacos_h5()
    dates: set[str] = set()
    for path in input_dir.rglob("*"):
        pair_dates = extract_pair_dates(path.name)
        if pair_dates:
            dates.update(pair_dates)
    if not dates:
        raise SystemExit("Cannot determine SAR observation dates from interferogram pair names.")
    missing: list[str] = []
    for date in sorted(dates):
        ztd = gacos_dir / f"{date}.ztd"
        ztd_rsc = gacos_dir / f"{date}.ztd.rsc"
        ztd_tif = gacos_dir / f"{date}.ztd.tif"
        raw_pair_ready = (
            ztd.is_file()
            and ztd.stat().st_size > 0
            and ztd_rsc.is_file()
            and ztd_rsc.stat().st_size > 0
        )
        tif_ready = ztd_tif.is_file() and ztd_tif.stat().st_size > 0
        if not raw_pair_ready and not tif_ready:
            missing.append(date)
    if missing:
        raise SystemExit(
            "GACOS files are missing or empty for SAR observation dates: "
            + ", ".join(missing)
            + ". Provide non-empty YYYYMMDD.ztd + YYYYMMDD.ztd.rsc (or YYYYMMDD.ztd.tif) for every date."
        )


def preflight_check(tropo_method: str, input_dir: Path) -> None:
    require_distribution_version("mintpy", (1, 6, 4))
    if tropo_method == "pyaps":
        require_distribution_version("pyaps3", (0, 3, 7))
        require_distribution_version("cdsapi", (0, 7, 2))
        validate_cdsapirc()
    elif tropo_method == "gacos":
        preflight_gacos(input_dir)


def set_traditional_gis_axis_order(srs):
    if hasattr(srs, "SetAxisMappingStrategy"):
        srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    return srs


def compute_common_bounds(tifs: list[Path], target_srs: str | None = None):
    records = []
    projection_refs = []
    for tif in tifs:
        ds = gdal.Open(str(tif), gdal.GA_ReadOnly)
        if ds is None:
            continue
        projection = ds.GetProjection()
        source_srs = osr.SpatialReference()
        if source_srs.ImportFromWkt(projection) != 0:
            raise RuntimeError(f"Missing or invalid SRS for {tif}")
        set_traditional_gis_axis_order(source_srs)
        if not any(source_srs.IsSame(existing) for existing in projection_refs):
            projection_refs.append(source_srs)
        gt = ds.GetGeoTransform()
        records.append((source_srs, gt, ds.RasterXSize, ds.RasterYSize))
    if not records:
        raise RuntimeError("No readable GeoTIFF rasters found for common-grid calculation.")

    if target_srs:
        destination_srs = osr.SpatialReference()
        if destination_srs.SetFromUserInput(target_srs) != 0:
            raise RuntimeError(f"Invalid target SRS: {target_srs}")
        set_traditional_gis_axis_order(destination_srs)
    elif len(projection_refs) > 1:
        print("Mixed SRS/UTM zones detected; using WGS84 (EPSG:4326) for the common grid.")
        destination_srs = osr.SpatialReference()
        destination_srs.ImportFromEPSG(4326)
        set_traditional_gis_axis_order(destination_srs)
    else:
        destination_srs = None

    lefts, bottoms, rights, tops = [], [], [], []
    first_bounds = None
    first_size = None
    for source_srs, gt, width, height in records:
        if width <= 0 or height <= 0 or not all(math.isfinite(value) for value in gt):
            raise RuntimeError("GeoTIFF rasters must have a finite geotransform and positive dimensions.")
        corners = [
            (gt[0] + col * gt[1] + row * gt[2], gt[3] + col * gt[4] + row * gt[5])
            for col, row in ((0, 0), (width, 0), (0, height), (width, height))
        ]
        source_bounds = (
            min(point[0] for point in corners),
            min(point[1] for point in corners),
            max(point[0] for point in corners),
            max(point[1] for point in corners),
        )
        if not all(math.isfinite(value) for value in source_bounds):
            raise RuntimeError("GeoTIFF raster footprint is non-finite.")
        if destination_srs is not None:
            transform = osr.CoordinateTransformation(source_srs, destination_srs)
            xmin, ymin, xmax, ymax = transform.TransformBounds(*source_bounds, 21)
            if not all(math.isfinite(value) for value in (xmin, ymin, xmax, ymax)):
                raise RuntimeError("Transformed GeoTIFF raster footprint is non-finite.")
        else:
            xmin, ymin, xmax, ymax = source_bounds
        lefts.append(xmin)
        rights.append(xmax)
        bottoms.append(ymin)
        tops.append(ymax)
        if first_bounds is None:
            first_bounds = (xmin, ymin, xmax, ymax)
            first_size = (width, height)

    bounds = (max(lefts), max(bottoms), min(rights), min(tops))
    if bounds[0] >= bounds[2] or bounds[1] >= bounds[3]:
        raise RuntimeError(f"Empty spatial intersection across HyP3 files: {bounds}")
    if destination_srs is None:
        srs_wkt = records[0][0].ExportToWkt()
        x_res = abs(records[0][1][1])
        y_res = abs(records[0][1][5])
    else:
        srs_wkt = destination_srs.ExportToWkt()
        width, height = first_size
        x_res = (first_bounds[2] - first_bounds[0]) / width
        y_res = (first_bounds[3] - first_bounds[1]) / height
    if x_res <= 0.0 or y_res <= 0.0:
        raise RuntimeError("GeoTIFF rasters must have positive pixel dimensions.")
    return bounds, srs_wkt, x_res, y_res


def file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def aligned_tif_matches(
    path: Path, target_srs: str, bounds: tuple[float, float, float, float], x_res: float, y_res: float
) -> bool:
    try:
        ds = gdal.Open(str(path), gdal.GA_ReadOnly)
    except (OSError, RuntimeError):
        return False
    if ds is None:
        return False
    output_srs = osr.SpatialReference()
    expected_srs = osr.SpatialReference()
    if output_srs.ImportFromWkt(ds.GetProjection()) != 0 or expected_srs.ImportFromWkt(target_srs) != 0:
        return False
    set_traditional_gis_axis_order(output_srs)
    set_traditional_gis_axis_order(expected_srs)
    if not output_srs.IsSame(expected_srs):
        return False
    gt = ds.GetGeoTransform()
    width, height = ds.RasterXSize, ds.RasterYSize
    corners = [
        (gt[0] + col * gt[1] + row * gt[2], gt[3] + col * gt[4] + row * gt[5])
        for col, row in ((0, 0), (width, 0), (0, height), (width, height))
    ]
    extent = (
        min(point[0] for point in corners),
        min(point[1] for point in corners),
        max(point[0] for point in corners),
        max(point[1] for point in corners),
    )
    tolerances = (
        max(abs(x_res) * 0.51, 1e-8),
        max(abs(y_res) * 0.51, 1e-8),
        max(abs(x_res) * 0.51, 1e-8),
        max(abs(y_res) * 0.51, 1e-8),
    )
    if not all(
        math.isclose(actual, expected, rel_tol=1e-9, abs_tol=tolerance)
        for actual, expected, tolerance in zip(extent, bounds, tolerances)
    ):
        return False
    return math.isclose(abs(gt[1]), x_res, rel_tol=1e-9, abs_tol=1e-12) and math.isclose(
        abs(gt[5]), y_res, rel_tol=1e-9, abs_tol=1e-12
    )


def load_alignment_signature(path: Path) -> dict | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, ValueError):
        return None


def write_alignment_signature(path: Path, signature: dict) -> None:
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(signature, sort_keys=True), encoding="utf-8")
    temporary.replace(path)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--input-dir", type=Path, default=Path("./interferograms"))
    parser.add_argument("--aligned-dir", type=Path, default=Path("./aligned"))
    parser.add_argument("--coh-out", type=Path, default=Path("./coherenceSpatialAvg.txt"))
    parser.add_argument(
        "--target-srs",
        default=None,
        help="Explicit output SRS, for example EPSG:4326; mixed source SRS/UTM zones default to WGS84.",
    )
    parser.add_argument(
        "--tropo-method",
        choices=("pyaps", "opera", "gacos", "height_correlation", "no"),
        default="pyaps",
    )
    args = parser.parse_args()

    remove_appledouble_sidecars(args.aligned_dir)
    preflight_check(args.tropo_method, args.input_dir)
    pair_dirs = sorted(
        d for d in args.input_dir.iterdir() if d.is_dir() and not is_ignored_name(d)
    )
    corrs = [
        next(
            (
                p
                for pat in ("*_corr.tif", "*_corr_clip.tif")
                for p in d.rglob(pat)
                if not is_ignored_name(p)
            ),
            None,
        )
        for d in pair_dirs
    ]
    corrs = [p for p in corrs if p is not None]
    if not corrs:
        raise SystemExit("No *_corr.tif or *_corr_clip.tif found under ./interferograms.")

    source_fingerprints = {
        tif.relative_to(args.input_dir).as_posix(): file_sha256(tif)
        for d in pair_dirs
        for tif in sorted(d.rglob("*.tif"))
        if not is_ignored_name(tif)
        and any(tif.name.endswith(suffix) for suffix in LAYER_SUFFIXES)
    }
    common_bounds, srs_wkt, xres, yres = compute_common_bounds(corrs, args.target_srs)
    xmin, ymin, xmax, ymax = common_bounds
    print(f"Common grid bounds: {xmin:.2f}, {ymin:.2f}, {xmax:.2f}, {ymax:.2f} (res={xres})")
    signature_path = args.aligned_dir / ".alignment_signature.json"
    alignment_signature = {
        "target_srs": srs_wkt,
        "common_bounds": list(common_bounds),
        "x_res": xres,
        "y_res": yres,
        "source_sha256": source_fingerprints,
    }
    signature_matches = load_alignment_signature(signature_path) == alignment_signature

    coh_rows: list[str] = ["# date1    date2     mean_coherence"]
    for d in pair_dirs:
        out_dir = args.aligned_dir / d.name
        out_dir.mkdir(parents=True, exist_ok=True)
        for txt in sorted(d.rglob("*.txt")):
            if is_ignored_name(txt) or txt.name.lower().endswith("readme.md.txt"):
                continue
            out_txt = out_dir / txt.name
            tmp_txt = out_txt.with_name(out_txt.name + ".tmp")
            shutil.copyfile(txt, tmp_txt)
            tmp_txt.replace(out_txt)
        # Preserve colocated NISAR/ROI_PAC metadata sidecars (*.rsc, *_nisar_mintpy_meta.json).
        for pattern in ("*.rsc", "*_nisar_mintpy_meta.json"):
            for sidecar in sorted(d.rglob(pattern)):
                if is_ignored_name(sidecar):
                    continue
                out_sidecar = out_dir / sidecar.name
                tmp_sidecar = out_sidecar.with_name(out_sidecar.name + ".tmp")
                shutil.copyfile(sidecar, tmp_sidecar)
                tmp_sidecar.replace(out_sidecar)
        for tif in sorted(d.rglob("*.tif")):
            if is_ignored_name(tif) or not any(tif.name.endswith(sfx) for sfx in LAYER_SUFFIXES):
                continue
            out_name = tif.name if tif.name.endswith("_clip.tif") else tif.name.replace(".tif", "_clip.tif")
            out_tif = out_dir / out_name
            can_reuse = signature_matches and aligned_tif_matches(
                out_tif, srs_wkt, common_bounds, xres, yres
            )
            if not can_reuse:
                if out_tif.exists():
                    out_tif.unlink()
                resample = "near" if ("conncomp" in tif.name or "water_mask" in tif.name) else "bilinear"
                gdal.Warp(
                    str(out_tif),
                    str(tif),
                    outputBounds=[xmin, ymin, xmax, ymax],
                    xRes=xres,
                    yRes=yres,
                    dstSRS=srs_wkt,
                    resampleAlg=resample,
                    creationOptions=["COMPRESS=DEFLATE", "TILED=YES"],
                )
            if out_tif.name.endswith("_corr_clip.tif"):
                ds = gdal.Open(str(out_tif), gdal.GA_ReadOnly)
                if ds is not None:
                    arr = ds.GetRasterBand(1).ReadAsArray().astype(float)
                    valid = arr[np.isfinite(arr) & (arr > 0.0) & (arr <= 1.0)]
                    dates = extract_pair_dates(out_tif.name) or extract_pair_dates(d.name)
                    if dates and valid.size > 0:
                        coh_rows.append(f"{dates[0]}  {dates[1]}  {float(np.mean(valid)):.4f}")

    remove_appledouble_sidecars(args.aligned_dir)
    write_alignment_signature(signature_path, alignment_signature)
    args.coh_out.write_text("\n".join(coh_rows) + "\n", encoding="utf-8")
    print(f"Aligned products ready under {args.aligned_dir}; coherence table saved to {args.coh_out}")


if __name__ == "__main__":
    main()
"####
        .to_owned()
}

pub(crate) fn build_workspace_plot_script_text(batch_slug: &str) -> String {
    format!(
        r####"#!/usr/bin/env python3
"""
Top-journal InSAR Spatiotemporal Baseline Network Script (EOStage Workspace: {batch_slug})
- Defaults to ./bperp_file.txt inside this materialized workspace
- Supports whitespace-delimited 9-column baseline and time-position text
- Exports 300 dpi PNG + editable vector PDF (FontType 42)
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from datetime import datetime, timedelta
from pathlib import Path

import matplotlib.dates as mdates
import matplotlib.pyplot as plt
from matplotlib.colors import LinearSegmentedColormap, Normalize
from matplotlib.ticker import AutoMinorLocator, MaxNLocator
import numpy as np

_HERE = Path(__file__).resolve().parent
DEFAULT_INPUT1 = _HERE / "bperp_file.txt"
DEFAULT_LABEL1 = "Sentinel-1 ({batch_slug})"
DEFAULT_OUTPUT = _HERE / "out_baseline_network"

MM = 1.0 / 25.4
INK = "#202b33"
MUTED = "#536575"
TEAL = "#007872"
BLUE = "#296f88"
RUST = "#ae4d2b"
LINE = "#d4dce0"
DROPPED = "#b8c2c8"
CMAP_COHERENCE = LinearSegmentedColormap.from_list("pfs_coherence", ["#d89b72", "#e8d29c", "#8bc4b5", "#24847e", "#10475c"])

PLOT_STYLE = {{
    "font.family": "sans-serif",
    "font.sans-serif": ["DejaVu Sans", "Arial", "Helvetica"],
    "mathtext.fontset": "dejavusans",
    "font.size": 8.0,
    "axes.labelsize": 8.5,
    "axes.titlesize": 9.5,
    "axes.edgecolor": MUTED,
    "axes.labelcolor": INK,
    "text.color": INK,
    "axes.linewidth": 0.65,
    "xtick.color": MUTED,
    "ytick.color": MUTED,
    "xtick.labelsize": 7.5,
    "ytick.labelsize": 7.5,
    "axes.spines.top": False,
    "axes.spines.right": False,
    "axes.unicode_minus": False,
    "legend.frameon": False,
    "pdf.fonttype": 42,
    "ps.fonttype": 42,
    "svg.fonttype": "none",
}}


@dataclass
class BaselineNetwork:
    name: str
    dates: list[datetime]
    bperp: np.ndarray
    ref_idx: int
    edges: list[tuple[int, int]]
    edge_bp: np.ndarray
    edge_dt: np.ndarray
    edge_coh: np.ndarray | None = None


def load_coherence_table(coh_path: Path) -> dict[tuple[str, str], float]:
    table: dict[tuple[str, str], float] = {{}}
    for raw in coh_path.read_text(encoding="utf-8", errors="ignore").splitlines():
        ln = raw.strip()
        if not ln or ln.startswith("#"):
            continue
        parts = ln.split()
        if len(parts) >= 3:
            d1, d2 = sorted((parts[0].replace("-", "")[:8], parts[1].replace("-", "")[:8]))
            table[(d1, d2)] = float(parts[2])
    return table


def load_baseline_network(filepath: Path, name: str | None = None, coh_file: Path | None = None) -> BaselineNetwork:
    text = filepath.read_text(encoding="utf-8", errors="ignore")
    lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
    if not lines:
        raise ValueError(f"Empty baseline file: {{filepath}}")
    label = name or filepath.stem
    scene_map: dict[str, tuple[datetime, float]] = {{}}
    pair_keys: set[tuple[str, str]] = set()
    for ln in lines:
        if ln.startswith("#"):
            continue
        parts = ln.split()
        if len(parts) < 9:
            continue
        try:
            int(parts[0])
            d1, d2 = parts[1].replace("-", "")[:8], parts[2].replace("-", "")[:8]
            dt1, dt2 = datetime.strptime(d1, "%Y%m%d"), datetime.strptime(d2, "%Y%m%d")
            bp1, bp2 = float(parts[7]), float(parts[8])
        except ValueError:
            continue
        scene_map.setdefault(d1, (dt1, bp1))
        scene_map.setdefault(d2, (dt2, bp2))
        if d1 != d2:
            pair_keys.add(tuple(sorted((d1, d2))))
    if not pair_keys:
        raise ValueError(f"No valid pairs parsed from {{filepath}}")
    sorted_keys = sorted(scene_map.keys())
    key_to_idx = {{k: i for i, k in enumerate(sorted_keys)}}
    dates = [scene_map[k][0] for k in sorted_keys]
    bperp = np.array([scene_map[k][1] for k in sorted_keys], dtype=float)
    ref_idx = int(np.argmin(np.abs(bperp)))
    edges = sorted((key_to_idx[a], key_to_idx[b]) for a, b in pair_keys)
    edge_bp = np.array([abs(bperp[v] - bperp[u]) for u, v in edges], dtype=float)
    edge_dt = np.array([abs((dates[v] - dates[u]).days) for u, v in edges], dtype=float)
    net = BaselineNetwork(label, dates, bperp, ref_idx, edges, edge_bp, edge_dt)
    if coh_file is not None and coh_file.exists():
        table = load_coherence_table(coh_file)
        net.edge_coh = np.array(
            [table.get(tuple(sorted((dates[u].strftime("%Y%m%d"), dates[v].strftime("%Y%m%d")))), np.nan) for u, v in edges],
            dtype=float,
        )
    return net


def _draw_single_axis(ax: plt.Axes, net: BaselineNetwork, color_by: str, norm_coh: Normalize | None = None, coh_thresh: float | None = None, line_color: str = TEAL, show_indices: bool = False) -> None:
    ax.axhline(0.0, color=LINE, linestyle="--", linewidth=0.85, zorder=1)
    ax.grid(True, which="major", linestyle=":", linewidth=0.55, color=LINE, zorder=0)
    if color_by == "coherence" and net.edge_coh is not None and norm_coh is not None:
        order = np.argsort(np.nan_to_num(net.edge_coh, nan=-1.0))
        for idx in order:
            u, v = net.edges[idx]
            g = net.edge_coh[idx]
            if np.isnan(g) or (coh_thresh is not None and g < coh_thresh):
                ax.plot([net.dates[u], net.dates[v]], [net.bperp[u], net.bperp[v]], color=DROPPED, linewidth=0.75, linestyle="--", alpha=0.78, zorder=2)
            else:
                ax.plot([net.dates[u], net.dates[v]], [net.bperp[u], net.bperp[v]], color=CMAP_COHERENCE(norm_coh(g)), linewidth=1.05, alpha=0.88, solid_capstyle="round", zorder=3)
    else:
        for u, v in net.edges:
            ax.plot([net.dates[u], net.dates[v]], [net.bperp[u], net.bperp[v]], color=line_color, linewidth=0.90, alpha=0.68, solid_capstyle="round", zorder=2)
    mask = np.ones(len(net.dates), dtype=bool)
    mask[net.ref_idx] = False
    ax.scatter([net.dates[i] for i in range(len(net.dates)) if mask[i]], net.bperp[mask], s=22, facecolor=INK, edgecolor="white", linewidth=0.65, zorder=5)
    ax.scatter([net.dates[net.ref_idx]], [net.bperp[net.ref_idx]], s=115, marker="*", facecolor=RUST, edgecolor="white", linewidth=0.6, zorder=7)
    d_span = max((net.dates[-1] - net.dates[0]).days, 30)
    ax.set_xlim(net.dates[0] - timedelta(days=0.06 * d_span), net.dates[-1] + timedelta(days=0.06 * d_span))
    bp_lo, bp_hi = float(net.bperp.min()), float(net.bperp.max())
    dy = max(bp_hi - bp_lo, 40.0)
    ax.set_ylim(bp_lo - 0.14 * dy, bp_hi + 0.15 * dy)
    ax.xaxis.set_major_locator(mdates.AutoDateLocator(minticks=4, maxticks=7))
    ax.xaxis.set_major_formatter(mdates.DateFormatter("%Y-%m"))
    ax.yaxis.set_major_locator(MaxNLocator(5))
    ax.yaxis.set_minor_locator(AutoMinorLocator(2))
    for lbl in ax.get_xticklabels():
        lbl.set_rotation(25)
        lbl.set_ha("right")
    ax.set_xlabel("Acquisition date")
    ax.set_ylabel(r"Perpendicular baseline $B_\perp$ (m)")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--input", type=Path, default=DEFAULT_INPUT1)
    parser.add_argument("--label1", type=str, default=DEFAULT_LABEL1)
    parser.add_argument("--color-by", choices=["none", "coherence"], default="none")
    parser.add_argument("--coh-file", type=Path, default=None)
    parser.add_argument("--coh-thresh", type=float, default=None)
    parser.add_argument("--show-indices", action="store_true")
    parser.add_argument("-o", "--output", type=Path, default=DEFAULT_OUTPUT)
    parser.add_argument("--dpi", type=int, default=300)
    args = parser.parse_args()
    net = load_baseline_network(args.input, name=args.label1, coh_file=args.coh_file)
    use_coh = args.color_by == "coherence" and net.edge_coh is not None
    norm_coh = Normalize(vmin=0.2, vmax=0.95) if use_coh else None
    with plt.rc_context(PLOT_STYLE):
        fig = plt.figure(figsize=(145 * MM, 94 * MM), facecolor="white")
        right_edge = 0.845 if use_coh else 0.955
        ax = fig.add_axes([0.115, 0.20, right_edge - 0.115, 0.56])
        _draw_single_axis(ax, net, "coherence" if use_coh else "none", norm_coh=norm_coh, coh_thresh=args.coh_thresh, line_color=TEAL, show_indices=args.show_indices)
        fig.text(0.04, 0.935, f"Spatiotemporal baseline network ({{net.name}})", fontsize=10.4, weight="bold", color=INK)
        if use_coh and norm_coh is not None:
            cax = fig.add_axes([0.870, 0.20, 0.018, 0.56])
            sm = plt.cm.ScalarMappable(cmap=CMAP_COHERENCE, norm=norm_coh)
            sm.set_array([])
            fig.colorbar(sm, cax=cax).set_label(r"Mean spatial coherence $\bar{{\gamma}}$", fontsize=7.5)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        fig.savefig(args.output.with_suffix(".pdf"), facecolor="white")
        fig.savefig(args.output.with_suffix(".png"), dpi=args.dpi, facecolor="white")
        plt.close(fig)


if __name__ == "__main__":
    main()
"####
    )
}

pub(crate) fn write_text_file_checked(
    path: &Path,
    workspace_root: &Path,
    content: &str,
) -> Result<(), ShellError> {
    ensure_no_symlink_components(workspace_root, path)?;
    let mut file = open_part_for_transfer(path, FilePreparation::Restart).map_err(|e| {
        shell_err(
            "HYP3_WORKSPACE_WRITE_FAILED",
            &format!("打开工作区暂存文件失败: {e}"),
        )
    })?;
    if let Err(e) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(part_path(path));
        return Err(shell_err(
            "HYP3_WORKSPACE_WRITE_FAILED",
            &format!("写入工作区暂存文件失败: {e}"),
        ));
    }
    drop(file);
    finalize_part(path, Some(content.len() as u64)).map_err(|e| {
        shell_err(
            "HYP3_WORKSPACE_WRITE_FAILED",
            &format!("原子替换工作区文件失败: {e}"),
        )
    })?;
    Ok(())
}

pub(crate) fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub(crate) fn sha256_hex8(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    format!("{:x}", digest).chars().take(8).collect()
}

pub(crate) fn open_dir_with_os(dir: &Path) -> Result<(), ShellError> {
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .map_err(|e| shell_err("HYP3_OPEN_DIR_FAILED", &format!("无法打开输出目录: {e}")))?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(dir)
            .spawn()
            .map_err(|e| shell_err("HYP3_OPEN_DIR_FAILED", &format!("无法打开输出目录: {e}")))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        crate::local_file_actions::spawn_linux_xdg_open(dir)
            .map_err(|e| shell_err("HYP3_OPEN_DIR_FAILED", &format!("无法打开输出目录: {e}")))?;
    }
    Ok(())
}

pub(crate) fn shell_err(code: &'static str, msg: &str) -> ShellError {
    ShellError {
        code: code.to_owned(),
        message_key: "hyp3.error".to_owned(),
        context: Some(msg.to_owned()),
        diagnostic: None,
        diagnostic_context: None,
        update_error: None,
    }
}

fn hyp3_err_to_shell(err: Hyp3Error) -> ShellError {
    let code = err.code();
    shell_err(code, &err.to_string())
}

fn edl_err_to_shell(err: EarthdataBearerTokenError) -> ShellError {
    let code = match &err {
        EarthdataBearerTokenError::Missing => "HYP3_EDL_MISSING",
        EarthdataBearerTokenError::InvalidOrUnauthorized => "HYP3_UNAUTHORIZED",
        EarthdataBearerTokenError::AsfAuthorizationRequired => "HYP3_ASF_AUTH_REQUIRED",
        EarthdataBearerTokenError::TransportOrProxy(_) => "HYP3_EDL_TRANSPORT",
    };
    shell_err(code, &err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_provider::hyp3::Hyp3JobFile;
    use std::io::{BufRead, BufReader, Cursor, ErrorKind, Write};
    use std::net::TcpListener;

    #[cfg(test)]
    fn python_test_command() -> Command {
        let candidates: &[&str] = if cfg!(windows) {
            &["python", "python3"]
        } else {
            &["python3", "python"]
        };
        for candidate in candidates {
            let probe = Command::new(candidate).arg("--version").output();
            if probe.is_ok_and(|output| output.status.success()) {
                return Command::new(candidate);
            }
        }
        panic!("Python is required for generated MintPy script tests but was not found on PATH")
    }

    fn build_synthetic_hyp3_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, data) in entries {
                writer.start_file(*name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn spawn_download_server(
        payload: Vec<u8>,
        connections: usize,
        delay: Duration,
    ) -> (String, thread::JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            for _ in 0..connections {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
                let headers = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                stream.write_all(headers.as_bytes()).unwrap();
                stream.write_all(&payload).unwrap();
                stream.flush().unwrap();
            }
            connections
        });
        (format!("http://{addr}/product.zip"), handle)
    }

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "eostage-hyp3-test-{label}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn seed_job(
        state: &Hyp3RuntimeState,
        data_dir: &Path,
        job_id: &str,
        url: &str,
        size: Option<u64>,
        expiration_time: Option<&str>,
    ) {
        let store = Hyp3PersistedStore {
            schema_version: HYP3_STORE_SCHEMA_VERSION,
            materialized_workspaces: Vec::new(),
            job_name_aliases: BTreeMap::new(),
            jobs: vec![Hyp3TrackedJob {
                deployment: Hyp3Deployment::Basic,
                job: Hyp3JobRecord {
                    job_id: job_id.to_owned(),
                    user_id: Some("tester".to_owned()),
                    job_type: insar_provider::hyp3::Hyp3JobType::InsarIsceBurst,
                    name: Some("test-job".to_owned()),
                    status_code: Hyp3StatusCode::Succeeded,
                    request_time: Some("2026-11-22T00:00:00+00:00".to_owned()),
                    expiration_time: expiration_time.map(str::to_owned),
                    credit_cost: Some(1.0),
                    job_parameters: serde_json::json!({}),
                    files: vec![Hyp3JobFile {
                        filename: "product.zip".to_owned(),
                        size,
                        url: url.to_owned(),
                        s3: None,
                    }],
                    browse_images: Vec::new(),
                    thumbnail_images: Vec::new(),
                    logs: Vec::new(),
                },
                last_synced_at: "2026-11-22T00:00:00+00:00".to_owned(),
                local_project_name: None,
                local_downloads: BTreeMap::new(),
            }],
        };
        let _io = state.io_lock.lock().unwrap();
        write_atomic_json(&data_dir.join(HYP3_JOBS_FILENAME), &store).unwrap();
    }

    #[test]
    fn prefs_and_jobs_persist_across_state_restart_and_detect_deleted_local_files() {
        let dir = TempDirGuard::new("persist");
        let out_dir = dir.0.join("out");
        fs::create_dir_all(&out_dir).unwrap();

        let state1 = Hyp3RuntimeState::new();
        let saved_prefs = state1
            .save_prefs(
                &dir.0,
                Hyp3Prefs {
                    deployment: Hyp3Deployment::Plus,
                    default_output_dir: Some(out_dir.to_string_lossy().into_owned()),
                    ..Hyp3Prefs::default()
                },
            )
            .unwrap();
        assert_eq!(saved_prefs.deployment, Hyp3Deployment::Plus);

        seed_job(
            &state1,
            &dir.0,
            "job-persist",
            "https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/job-persist/product.zip",
            Some(5),
            Some("2099-01-01T00:00:00+00:00"),
        );

        let local_file = out_dir.join("product.zip");
        fs::write(&local_file, b"hello").unwrap();
        let zip_bytes = build_synthetic_hyp3_zip(&[
            ("pair/S1_unw_phase.tif", b"unw"),
            ("pair/S1_corr.tif", b"cor"),
            ("pair/S1_conncomp.tif", b"cc"),
            ("pair/S1_dem.tif", b"dem"),
            ("pair/S1_lv_theta.tif", b"theta"),
            ("pair/S1_lv_phi.tif", b"phi"),
        ]);
        let local_file = out_dir.join("product.zip");
        fs::write(&local_file, &zip_bytes).unwrap();
        let manifest = classify_hyp3_archive_entries(
            &Hyp3JobType::InsarIsceBurst,
            &[
                "pair/S1_unw_phase.tif".to_owned(),
                "pair/S1_corr.tif".to_owned(),
                "pair/S1_conncomp.tif".to_owned(),
                "pair/S1_dem.tif".to_owned(),
                "pair/S1_lv_theta.tif".to_owned(),
                "pair/S1_lv_phi.tif".to_owned(),
            ],
        );
        state1
            .record_completed_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-persist",
                "product.zip",
                &local_file.to_string_lossy(),
                zip_bytes.len() as u64,
                None,
                Some(manifest),
            )
            .unwrap();

        // Persisted JSON must never contain credentials, tokens, or passwords.
        let prefs_raw = fs::read_to_string(dir.0.join(HYP3_PREFS_FILENAME)).unwrap();
        let jobs_raw = fs::read_to_string(dir.0.join(HYP3_JOBS_FILENAME)).unwrap();
        for raw in [&prefs_raw, &jobs_raw] {
            let lower = raw.to_ascii_lowercase();
            assert!(!lower.contains("password"));
            assert!(!lower.contains("token"));
            assert!(!lower.contains("bearer"));
            assert!(!lower.contains("secret"));
        }

        // Simulate restart with fresh Hyp3RuntimeState
        let state2 = Hyp3RuntimeState::new();
        let snap1 = state2.get_state(&dir.0).unwrap();
        assert_eq!(snap1.prefs.deployment, Hyp3Deployment::Plus);
        assert!(snap1.jobs[0].local_downloads["product.zip"].exists_on_disk);
        assert!(snap1.jobs[0].local_downloads["product.zip"]
            .product_manifest
            .as_ref()
            .is_some_and(|m| m.mintpy_ready));

        // Delete file on disk -> exists_on_disk flips to false honestly
        fs::remove_file(&local_file).unwrap();
        let snap2 = state2.get_state(&dir.0).unwrap();
        assert!(!snap2.jobs[0].local_downloads["product.zip"].exists_on_disk);
    }

    #[test]
    fn s3_download_sends_zero_auth_headers_supports_206_resume_and_records_external_task() {
        let dir = TempDirGuard::new("s3-resume");
        let out_dir = dir.0.join("downloads");
        fs::create_dir_all(&out_dir).unwrap();

        let payload = build_synthetic_hyp3_zip(&[
            ("pair/S1_unw_phase.tif", b"UNW_DATA_1234"),
            ("pair/S1_corr.tif", b"COR_DATA_5678"),
            ("pair/S1_conncomp.tif", b"CC_DATA"),
            ("pair/S1_dem.tif", b"DEM_DATA"),
            ("pair/S1_lv_theta.tif", b"THETA_DATA"),
            ("pair/S1_lv_phi.tif", b"PHI_DATA"),
        ]);
        let split_at = 32usize;
        let payload_len = payload.len() as u64;
        let server_payload = payload.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                headers.push(line.trim().to_owned());
            }
            let tail = &server_payload[split_at..];
            let reply_hdr = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                split_at,
                server_payload.len() - 1,
                server_payload.len(),
                tail.len()
            );
            stream.write_all(reply_hdr.as_bytes()).unwrap();
            stream.write_all(tail).unwrap();
            stream.flush().unwrap();
            headers
        });

        let state = Hyp3RuntimeState::new();
        state
            .save_prefs(
                &dir.0,
                Hyp3Prefs {
                    deployment: Hyp3Deployment::Basic,
                    default_output_dir: Some(out_dir.to_string_lossy().into_owned()),
                    ..Hyp3Prefs::default()
                },
            )
            .unwrap();
        let url = format!("http://{addr}/product.zip");
        seed_job(
            &state,
            &dir.0,
            "job-resume",
            &url,
            Some(payload_len),
            Some("2099-01-01T00:00:00+00:00"),
        );

        let job_dir = out_dir.join("test-job_job-resu");
        fs::create_dir_all(&job_dir).unwrap();
        let dest = job_dir.join("product.zip");
        fs::write(part_path(&dest), &payload[..split_at]).unwrap();
        let identity = DownloadIdentity::from_job_file(
            Hyp3Deployment::Basic,
            "job-resume",
            &Hyp3JobFile {
                filename: "product.zip".to_owned(),
                size: Some(payload_len),
                url: url.clone(),
                s3: None,
            },
        );
        write_part_identity(&dest, &identity).unwrap();

        let recorded_tasks = Arc::new(Mutex::new(Vec::<RecordExternalDownloadTaskRequest>::new()));
        let rec_clone = recorded_tasks.clone();
        let recorder: ExternalTaskRecorder = Arc::new(move |req| {
            let output_root = req.output_root.clone();
            rec_clone.lock().unwrap().push(req);
            Ok(RecordedExternalDownloadTask {
                task_id: "task-hyp3-test".to_owned(),
                revision: 1,
                output_root,
                already_recorded: false,
            })
        });
        let recorder_for_reuse = recorder.clone();

        let start = state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-resume",
                "product.zip",
                None,
                ProxyPolicy::Direct,
                Some(recorder),
            )
            .unwrap();
        assert!(!start.already_downloaded);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if let Some(p) = snap.active_downloads.first() {
                if p.status == "completed" {
                    break;
                }
                if p.status == "failed" {
                    panic!("unexpected failure: {:?}", p.error);
                }
            }
            assert!(Instant::now() < deadline, "download timed out");
            thread::sleep(Duration::from_millis(20));
        }

        assert_eq!(fs::read(&dest).unwrap(), payload);
        let headers = server.join().unwrap();
        assert!(headers
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&format!("range: bytes={split_at}-"))));
        assert!(headers
            .iter()
            .all(|h| !h.to_ascii_lowercase().starts_with("authorization:")));
        assert!(headers
            .iter()
            .all(|h| !h.to_ascii_lowercase().starts_with("cookie:")));

        let recs = recorded_tasks.lock().unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].dataset, "hyp3");
        assert_eq!(recs[0].bytes_written, payload_len);
        drop(recs);

        let snap_done = state.get_state(&dir.0).unwrap();
        let manifest = snap_done.jobs[0].local_downloads["product.zip"]
            .product_manifest
            .as_ref()
            .expect("product manifest persisted");
        assert!(manifest.valid);
        assert!(manifest.mintpy_ready);
        assert!(manifest.mintpy_has_conncomp);

        // Second start skips locally without hitting network
        let second = state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-resume",
                "product.zip",
                None,
                ProxyPolicy::Direct,
                Some(recorder_for_reuse),
            )
            .unwrap();
        assert!(second.already_downloaded);
        assert!(second.file_saved);
        assert!(second.task_recorded);
        assert_eq!(second.task_id.as_deref(), Some("task-hyp3-test"));
        assert_eq!(second.progress.bytes_downloaded, payload_len);
        assert_eq!(recorded_tasks.lock().unwrap().len(), 2);
    }

    #[test]
    fn s3_download_truncates_on_200_and_rejects_expired_or_unknown_open_dir() {
        let dir = TempDirGuard::new("200-truncate");
        let out_dir = dir.0.join("downloads");
        fs::create_dir_all(&out_dir).unwrap();

        let body = build_synthetic_hyp3_zip(&[
            ("pair/S1_unw_phase.tif", b"UNW"),
            ("pair/S1_corr.tif", b"COR"),
            ("pair/S1_dem.tif", b"DEM"),
            ("pair/S1_lv_theta.tif", b"THETA"),
            ("pair/S1_lv_phi.tif", b"PHI"),
        ]);
        let body_len = body.len() as u64;
        let server_body = body.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                headers.push(line.trim().to_owned());
            }
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                server_body.len()
            );
            stream.write_all(hdr.as_bytes()).unwrap();
            stream.write_all(&server_body).unwrap();
            stream.flush().unwrap();
            headers
        });

        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-200",
            &format!("http://{addr}/product.zip"),
            Some(body_len),
            Some("2099-01-01T00:00:00+00:00"),
        );
        let job_dir = out_dir.join("test-job_job-200");
        fs::create_dir_all(&job_dir).unwrap();
        let dest = job_dir.join("product.zip");
        fs::write(part_path(&dest), b"STALE").unwrap();

        state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-200",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if snap
                .active_downloads
                .iter()
                .any(|p| p.job_id == "job-200" && p.status == "completed")
            {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read(&dest).unwrap(), body);
        let headers = server.join().unwrap();
        assert!(headers
            .iter()
            .all(|header| !header.to_ascii_lowercase().starts_with("range:")));

        let snap_done = state.get_state(&dir.0).unwrap();
        let manifest = snap_done.jobs[0].local_downloads["product.zip"]
            .product_manifest
            .as_ref()
            .unwrap();
        assert!(manifest.valid);
        assert!(manifest.mintpy_ready);
        assert!(!manifest.mintpy_has_conncomp);
        assert_eq!(
            manifest.degraded_optional,
            vec![insar_provider::hyp3::Hyp3ProductLayerRole::ConnectedComponents]
        );

        // Expired job rejected before network
        seed_job(
            &state,
            &dir.0,
            "job-exp",
            "https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/job-exp/product.zip",
            Some(8),
            Some("2020-01-01T00:00:00+00:00"),
        );
        let exp_err = state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-exp",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap_err();
        assert_eq!(exp_err.code, "HYP3_JOB_EXPIRED");

        // Unknown job ID in open_output_dir rejected
        let dir_err = state
            .open_output_dir(
                &dir.0,
                &Hyp3OpenDirRequest {
                    deployment: Hyp3Deployment::Basic,
                    job_id: Some("missing-job".to_owned()),
                    workspace_dir: None,
                },
            )
            .unwrap_err();
        assert_eq!(dir_err.code, "HYP3_JOB_NOT_FOUND");

        // Temporary system directory rejected when allow_temp_for_test=false
        assert!(validate_output_dir("/tmp/hyp3-bad", false).is_err());
        assert!(is_temporary_system_path(
            "C:\\Users\\demo\\AppData\\Local\\Temp"
        ));
    }

    #[test]
    fn corrupt_zip_fails_verification_and_quota_and_sync_retention_work() {
        let dir = TempDirGuard::new("corrupt-zip");
        let out_dir = dir.0.join("downloads");
        fs::create_dir_all(&out_dir).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let body = b"NOT_A_VALID_ZIP_ARCHIVE";
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(hdr.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        });

        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-corrupt",
            &format!("http://{addr}/product.zip"),
            Some(23),
            Some("2099-01-01T00:00:00+00:00"),
        );
        state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-corrupt",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let failed = loop {
            let snap = state.get_state(&dir.0).unwrap();
            if let Some(p) = snap
                .active_downloads
                .iter()
                .find(|p| p.job_id == "job-corrupt")
            {
                if p.status == "failed" {
                    break p.clone();
                }
                assert_ne!(p.status, "completed");
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        };
        server.join().unwrap();
        assert!(failed.error.clone().unwrap_or_default().contains("ZIP"));
        let unexpected_dest = out_dir.join("test-job_job-corr").join("product.zip");
        assert!(
            !unexpected_dest.exists(),
            "corrupt download was promoted: progress={failed:?}, dest={unexpected_dest:?}"
        );
        assert!(state.get_state(&dir.0).unwrap().jobs[0]
            .local_downloads
            .is_empty());

        // Quota guard check
        let low_user = Hyp3UserProfile {
            user_id: "u".to_owned(),
            credits_per_month: Some(8000.0),
            remaining_credits: Some(5.0),
            application_status: Some("APPROVED".to_owned()),
            job_names: Vec::new(),
            use_case: None,
        };
        let q_err = enforce_credit_quota(&low_user, 10.0).unwrap_err();
        assert_eq!(q_err.code, "HYP3_INSUFFICIENT_CREDITS");
        assert!(enforce_credit_quota(&low_user, 5.0).is_ok());

        // Retention of locally downloaded jobs even when pruned
        let mut tracked_list = vec![Hyp3TrackedJob {
            deployment: Hyp3Deployment::Basic,
            job: Hyp3JobRecord {
                job_id: "local-keep".to_owned(),
                user_id: None,
                job_type: Hyp3JobType::InsarIsceBurst,
                name: None,
                status_code: Hyp3StatusCode::Succeeded,
                request_time: Some("2026-11-22T00:00:00Z".to_owned()),
                expiration_time: None,
                credit_cost: Some(1.0),
                job_parameters: serde_json::json!({}),
                files: Vec::new(),
                browse_images: Vec::new(),
                thumbnail_images: Vec::new(),
                logs: Vec::new(),
            },
            last_synced_at: "2026-11-22T00:00:00Z".to_owned(),
            local_project_name: None,
            local_downloads: BTreeMap::from([(
                "a.zip".to_owned(),
                Hyp3LocalDownloadRecord {
                    saved_path: "/tmp/a.zip".to_owned(),
                    bytes_written: 10,
                    downloaded_at: "2026-11-22T00:00:00Z".to_owned(),
                    task_id: None,
                    exists_on_disk: true,
                    product_manifest: None,
                },
            )]),
        }];
        merge_tracked_jobs(
            &mut tracked_list,
            Hyp3Deployment::Basic,
            &[],
            true,
            &BTreeMap::new(),
        );
        assert_eq!(tracked_list.len(), 1);
        assert_eq!(tracked_list[0].job.job_id, "local-keep");
    }

    #[test]
    fn crc_damaged_zip_preserves_previous_valid_destination() {
        let dir = TempDirGuard::new("crc-preserve");
        let out_dir = dir.0.join("downloads");
        let valid = build_synthetic_hyp3_zip(&[
            ("pair/pair_unw_phase.tif", b"UNW_DATA"),
            ("pair/pair_corr.tif", b"COR_DATA"),
        ]);
        let mut damaged = valid.clone();
        let payload_offset = damaged
            .windows(b"UNW_DATA".len())
            .position(|window| window == b"UNW_DATA")
            .unwrap();
        damaged[payload_offset] ^= 0x01;
        let (url, server) = spawn_download_server(damaged.clone(), 1, Duration::ZERO);
        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-crc",
            &url,
            Some(damaged.len() as u64),
            Some("2099-01-01T00:00:00+00:00"),
        );
        let job_dir = out_dir.join("test-job_job-crc");
        fs::create_dir_all(&job_dir).unwrap();
        let dest = job_dir.join("product.zip");
        fs::write(&dest, &valid).unwrap();

        state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-crc",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if snap
                .active_downloads
                .iter()
                .any(|progress| progress.job_id == "job-crc" && progress.status == "failed")
            {
                break;
            }
            assert!(Instant::now() < deadline, "CRC validation timed out");
            thread::sleep(Duration::from_millis(20));
        }
        server.join().unwrap();
        assert_eq!(fs::read(&dest).unwrap(), valid);
        assert!(
            !part_path(&dest).exists(),
            "corrupt staged bytes must not poison retries"
        );
        assert!(
            !download_identity_path(&dest).exists(),
            "failed replacement must not bind the prior destination to the new identity"
        );
        assert!(state.get_state(&dir.0).unwrap().jobs[0]
            .local_downloads
            .is_empty());
    }

    #[test]
    fn sqlite_recorder_failure_is_explicit_after_file_is_saved() {
        let dir = TempDirGuard::new("ledger-failure");
        let out_dir = dir.0.join("downloads");
        let payload = build_synthetic_hyp3_zip(&[
            ("pair/pair_unw_phase.tif", b"UNW"),
            ("pair/pair_corr.tif", b"COR"),
        ]);
        let (url, server) = spawn_download_server(payload.clone(), 1, Duration::ZERO);
        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-ledger",
            &url,
            Some(payload.len() as u64),
            Some("2099-01-01T00:00:00+00:00"),
        );
        let recorder: ExternalTaskRecorder =
            Arc::new(|_| Err(ApplicationServiceError::StoreNotReady));
        state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-ledger",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                Some(recorder),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let progress = loop {
            let snap = state.get_state(&dir.0).unwrap();
            if let Some(progress) = snap
                .active_downloads
                .iter()
                .find(|progress| progress.job_id == "job-ledger")
                .filter(|progress| progress.status != "downloading")
            {
                break progress.clone();
            }
            assert!(Instant::now() < deadline, "ledger failure timed out");
            thread::sleep(Duration::from_millis(20));
        };
        server.join().unwrap();
        assert_eq!(progress.status, "completed_with_task_error");
        assert!(progress.file_saved);
        assert!(!progress.task_recorded);
        assert!(progress.task_id.is_none());
        assert!(progress
            .task_record_error
            .as_deref()
            .is_some_and(|error| error.contains("SQLite")));
        assert!(out_dir
            .join("test-job_job-ledg")
            .join("product.zip")
            .is_file());

        // Local reuse must still backfill the JSON record when SQLite backfill
        // fails, while reporting the ledger failure explicitly and never borrowing
        // another directory's prior task_id.
        let mut store = load_store_unlocked(&dir.0).unwrap();
        let mut prior = store.jobs[0].local_downloads["product.zip"].clone();
        prior.saved_path = dir
            .0
            .join("other-directory/product.zip")
            .to_string_lossy()
            .into_owned();
        prior.task_id = Some("task-other-directory".to_owned());
        store.jobs[0]
            .local_downloads
            .insert("product.zip".to_owned(), prior);
        write_atomic_json(&dir.0.join(HYP3_JOBS_FILENAME), &store).unwrap();
        let failing_recorder: ExternalTaskRecorder =
            Arc::new(|_| Err(ApplicationServiceError::StoreNotReady));
        let reused = state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-ledger",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                Some(failing_recorder),
            )
            .unwrap();
        assert!(reused.already_downloaded);
        assert!(reused.file_saved);
        assert!(!reused.task_recorded);
        assert!(reused.task_id.is_none());
        assert!(reused.task_record_error.is_some());
        state
            .save_prefs(
                &dir.0,
                Hyp3Prefs {
                    default_output_dir: Some(out_dir.to_string_lossy().into_owned()),
                    ..Hyp3Prefs::default()
                },
            )
            .unwrap();
        let failing: ExternalTaskRecorder =
            Arc::new(|_| Err(ApplicationServiceError::StoreNotReady));
        let agent_result = crate::hyp3_agent::execute(
            "hyp3_download_job",
            &serde_json::json!({"job_id":"job-ledger","filename":"product.zip","deployment":"basic"}),
            &dir.0,
            &state,
            ProxyPolicy::Direct,
            Some(failing),
        );
        assert_eq!(
            agent_result["status"], "completed_with_task_error",
            "{agent_result}"
        );
        assert_eq!(agent_result["file_saved"], true);
        assert_eq!(agent_result["task_recorded"], false);
        assert!(agent_result["task_id"].is_null());
        assert!(!agent_result
            .to_string()
            .contains(out_dir.to_string_lossy().as_ref()));

        let store = load_store_unlocked(&dir.0).unwrap();
        let record = &store.jobs[0].local_downloads["product.zip"];
        assert_eq!(
            Path::new(&record.saved_path),
            fs::canonicalize(out_dir.join("test-job_job-ledg").join("product.zip")).unwrap()
        );
        assert!(record.task_id.is_none());
    }

    #[test]
    fn pruned_in_flight_job_reports_file_saved_without_silent_success() {
        let dir = TempDirGuard::new("pruned-job");
        let out_dir = dir.0.join("downloads");
        let payload = build_synthetic_hyp3_zip(&[
            ("pair/pair_unw_phase.tif", b"UNW"),
            ("pair/pair_corr.tif", b"COR"),
        ]);
        let payload_len = payload.len() as u64;
        let (url, server) = spawn_download_server(payload, 1, Duration::from_millis(200));
        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-pruned",
            &url,
            Some(payload_len),
            Some("2099-01-01T00:00:00+00:00"),
        );
        state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-pruned",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();
        let mut store = load_store_unlocked(&dir.0).unwrap();
        store.jobs.clear();
        write_atomic_json(&dir.0.join(HYP3_JOBS_FILENAME), &store).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let progress = loop {
            let snap = state.get_state(&dir.0).unwrap();
            if let Some(progress) = snap
                .active_downloads
                .iter()
                .find(|progress| progress.job_id == "job-pruned")
                .filter(|progress| progress.status != "downloading")
            {
                break progress.clone();
            }
            assert!(Instant::now() < deadline, "pruned-job download timed out");
            thread::sleep(Duration::from_millis(20));
        };
        server.join().unwrap();
        assert_eq!(progress.status, "completed_with_task_error");
        assert!(progress.file_saved);
        assert!(!progress.task_recorded);
        assert!(progress
            .error
            .as_deref()
            .is_some_and(|error| error.contains("记录已丢失")));
    }

    #[test]
    fn duplicate_start_observes_terminal_status_after_reuse_verification() {
        let dir = TempDirGuard::new("reuse-terminal");
        let out_dir = dir.0.join("downloads");
        let payload = build_synthetic_hyp3_zip(&[
            ("pair/pair_unw_phase.tif", b"UNW"),
            ("pair/pair_corr.tif", b"COR"),
        ]);
        let mut state = Hyp3RuntimeState::new();
        state.reuse_verification_barrier = Arc::new(std::sync::Barrier::new(2));
        let url =
            "https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/job-reuse/product.zip";
        seed_job(
            &state,
            &dir.0,
            "job-reuse",
            url,
            Some(payload.len() as u64),
            Some("2099-01-01T00:00:00+00:00"),
        );
        let job_dir = out_dir.join("test-job_job-reus");
        fs::create_dir_all(&job_dir).unwrap();
        let dest = fs::canonicalize(&job_dir).unwrap().join("product.zip");
        fs::write(&dest, &payload).unwrap();
        let identity = DownloadIdentity::from_job_file(
            Hyp3Deployment::Basic,
            "job-reuse",
            &Hyp3JobFile {
                filename: "product.zip".to_owned(),
                size: Some(payload.len() as u64),
                url: url.to_owned(),
                s3: None,
            },
        );
        write_download_identity(&dest, &identity).unwrap();

        let first_state = state.clone();
        let first_data_dir = dir.0.clone();
        let first_out_dir = out_dir.clone();
        let first = thread::spawn(move || {
            first_state
                .start_file_download(
                    &first_data_dir,
                    Hyp3Deployment::Basic,
                    "job-reuse",
                    "product.zip",
                    Some(first_out_dir.to_string_lossy().into_owned()),
                    ProxyPolicy::Direct,
                    None,
                )
                .unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if snap.active_downloads.iter().any(|progress| {
                progress.destination_path.as_deref() == Some(dest.to_string_lossy().as_ref())
                    && progress.status == "downloading"
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "reuse verification never became active: {:?}",
                snap.active_downloads
            );
            thread::sleep(Duration::from_millis(5));
        }
        let duplicate = state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-reuse",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();
        assert_eq!(duplicate.progress.status, "downloading");
        state.reuse_verification_barrier.wait();
        let completed = first.join().unwrap();
        assert!(completed.already_downloaded);
        assert_eq!(completed.progress.status, "completed");
        let snap = state.get_state(&dir.0).unwrap();
        assert!(snap.active_downloads.iter().any(|progress| {
            progress.destination_path.as_deref() == Some(dest.to_string_lossy().as_ref())
                && progress.status == "completed"
        }));
    }

    #[test]
    fn mismatched_part_is_reset_before_new_identity_on_dropped_response() {
        let dir = TempDirGuard::new("part-reset");
        let dest = dir.0.join("product.zip");
        let stale = b"OLD_OBJECT_BYTES";
        fs::write(part_path(&dest), stale).unwrap();
        let old_identity = DownloadIdentity {
            deployment: Hyp3Deployment::Basic,
            job_id: "old-job".to_owned(),
            filename: "product.zip".to_owned(),
            size: Some(stale.len() as u64),
            object_url:
                "https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/old/product.zip"
                    .to_owned(),
            s3_bucket: None,
            s3_key: None,
        };
        write_part_identity(&dest, &old_identity).unwrap();
        let new_identity = DownloadIdentity {
            job_id: "new-job".to_owned(),
            object_url:
                "https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/new/product.zip"
                    .to_owned(),
            ..old_identity.clone()
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                headers.push(line.trim().to_owned());
            }
            headers
        });
        let downloads = Arc::new(Mutex::new(
            HashMap::<DownloadKey, ActiveDownloadEntry>::new(),
        ));
        let key = DownloadKey {
            destination_path: dest.clone(),
        };
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let result = execute_s3_download(
            &downloads,
            &key,
            &cancel_flag,
            &dest,
            &new_identity,
            reqwest::Url::parse(&format!("http://{addr}/product.zip")).unwrap(),
            None,
            Some(stale.len() as u64),
            ProxyPolicy::Direct,
        );
        assert!(result.is_err());
        let headers = server.join().unwrap();
        assert!(headers
            .iter()
            .all(|header| !header.to_ascii_lowercase().starts_with("range:")));
        assert_eq!(fs::metadata(part_path(&dest)).unwrap().len(), 0);
        assert_eq!(load_part_identity(&dest), Some(new_identity));
    }

    #[test]
    fn concurrent_task_ids_never_cross_attach_between_destination_directories() {
        let dir = TempDirGuard::new("task-path-scope");
        let out_one = dir.0.join("one");
        let out_two = dir.0.join("two");
        fs::create_dir_all(&out_one).unwrap();
        fs::create_dir_all(&out_two).unwrap();
        let out_one = fs::canonicalize(out_one).unwrap();
        let out_two = fs::canonicalize(out_two).unwrap();
        let payload = build_synthetic_hyp3_zip(&[
            ("pair/pair_unw_phase.tif", b"UNW"),
            ("pair/pair_corr.tif", b"COR"),
        ]);
        let payload_len = payload.len() as u64;
        let (url, server) = spawn_download_server(payload, 2, Duration::from_millis(20));
        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-taskpath",
            &url,
            Some(payload_len),
            Some("2099-01-01T00:00:00+00:00"),
        );
        let a_in_recorder = Arc::new(std::sync::Barrier::new(2));
        let release_a = Arc::new(std::sync::Barrier::new(2));
        let a_in_recorder_for_recorder = a_in_recorder.clone();
        let release_a_for_recorder = release_a.clone();
        let out_one_for_recorder = out_one.clone();
        let recorder: ExternalTaskRecorder = Arc::new(move |request| {
            if request.saved_file_path.starts_with(&out_one_for_recorder) {
                a_in_recorder_for_recorder.wait();
                release_a_for_recorder.wait();
                Ok(RecordedExternalDownloadTask {
                    task_id: "task-a".to_owned(),
                    revision: 1,
                    output_root: request.output_root,
                    already_recorded: false,
                })
            } else {
                Ok(RecordedExternalDownloadTask {
                    task_id: "task-b".to_owned(),
                    revision: 1,
                    output_root: request.output_root,
                    already_recorded: false,
                })
            }
        });
        state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-taskpath",
                "product.zip",
                Some(out_one.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                Some(recorder.clone()),
            )
            .unwrap();
        a_in_recorder.wait();
        state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-taskpath",
                "product.zip",
                Some(out_two.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                Some(recorder),
            )
            .unwrap();
        let dest_two = out_two.join("test-job_job-task").join("product.zip");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if snap.active_downloads.iter().any(|progress| {
                progress.destination_path.as_deref() == Some(dest_two.to_string_lossy().as_ref())
                    && progress.status == "completed"
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "second directory download timed out"
            );
            thread::sleep(Duration::from_millis(10));
        }
        release_a.wait();
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if snap.active_downloads.iter().any(|progress| {
                progress.destination_path.as_deref()
                    == Some(
                        out_one
                            .join("test-job_job-task")
                            .join("product.zip")
                            .to_string_lossy()
                            .as_ref(),
                    )
                    && progress.status != "downloading"
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "first directory recorder timed out"
            );
            thread::sleep(Duration::from_millis(10));
        }
        server.join().unwrap();
        let store = load_store_unlocked(&dir.0).unwrap();
        let record = &store.jobs[0].local_downloads["product.zip"];
        assert_eq!(Path::new(&record.saved_path), dest_two);
        assert_eq!(record.task_id.as_deref(), Some("task-b"));
        let snap = state.get_state(&dir.0).unwrap();
        assert!(snap.active_downloads.iter().any(|progress| {
            progress.task_id.as_deref() == Some("task-a")
                && progress
                    .task_record_error
                    .as_deref()
                    .is_some_and(|error| error.contains("跨目录"))
        }));
    }

    #[test]
    fn parallel_download_leases_are_scoped_to_canonical_destination() {
        let dir = TempDirGuard::new("parallel-lease");
        let out_one = dir.0.join("one");
        let out_two = dir.0.join("two");
        let payload = build_synthetic_hyp3_zip(&[
            ("pair/pair_unw_phase.tif", b"UNW"),
            ("pair/pair_corr.tif", b"COR"),
        ]);
        let (url, server) = spawn_download_server(payload.clone(), 2, Duration::from_millis(250));
        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-parallel",
            &url,
            Some(payload.len() as u64),
            Some("2099-01-01T00:00:00+00:00"),
        );
        let first = state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-parallel",
                "product.zip",
                Some(out_one.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();
        let duplicate = state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-parallel",
                "product.zip",
                Some(out_one.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();
        assert_eq!(
            first.progress.destination_path,
            duplicate.progress.destination_path
        );
        assert_eq!(duplicate.progress.status, "downloading");
        let other_dir = state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-parallel",
                "product.zip",
                Some(out_two.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();
        assert_ne!(
            first.progress.destination_path,
            other_dir.progress.destination_path
        );
        let snapshot = state.get_state(&dir.0).unwrap();
        assert_eq!(snapshot.active_downloads.len(), 2);
        assert_eq!(
            snapshot
                .active_downloads
                .iter()
                .filter_map(|progress| progress.destination_path.as_deref())
                .collect::<HashSet<_>>()
                .len(),
            2
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if snap
                .active_downloads
                .iter()
                .filter(|progress| progress.job_id == "job-parallel")
                .all(|progress| progress.status == "completed")
            {
                break;
            }
            assert!(Instant::now() < deadline, "parallel downloads timed out");
            thread::sleep(Duration::from_millis(20));
        }
        server.join().unwrap();
        let final_snapshot = state.get_state(&dir.0).unwrap();
        assert!(
            out_one
                .join("test-job_job-para")
                .join("product.zip")
                .is_file(),
            "first destination missing: {:?}",
            final_snapshot.active_downloads
        );
        assert!(
            out_two
                .join("test-job_job-para")
                .join("product.zip")
                .is_file(),
            "second destination missing: {:?}",
            final_snapshot.active_downloads
        );
    }

    #[test]
    fn validate_only_uses_default_anonymization_and_unknown_options_have_no_side_effects() {
        let dir = TempDirGuard::new("validate-privacy");
        let state = Hyp3RuntimeState::new();
        let private_name = "private-project-name";
        let jobs = vec![Hyp3NewJobRequest::InsarIsceBurst {
            name: Some(private_name.to_owned()),
            job_parameters: insar_provider::hyp3::InsarIsceBurstJobParameters {
                granules: [
                    "S1_136231_IW2_20200604T022312_VV_7C85-BURST".to_owned(),
                    "S1_136231_IW2_20200616T022313_VV_5D11-BURST".to_owned(),
                ],
                looks: "20x4".to_owned(),
                apply_water_mask: false,
            },
        }];
        let outbound = state
            .validation_outbound_jobs(&dir.0, Hyp3Deployment::Basic, &jobs)
            .unwrap();
        let remote_name = hyp3_job_request_name(&outbound[0]).unwrap();
        assert!(remote_name.starts_with("eo-"));
        assert!(!remote_name.contains(private_name));
        assert!(!fs::read_dir(&dir.0).unwrap().any(|entry| entry.is_ok()));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let rejected = serde_json::from_value::<Vec<Hyp3NewJobRequest>>(serde_json::json!([{
            "job_type": "INSAR_ISCE_BURST",
            "job_parameters": {
                "granules": [
                    "S1_136231_IW2_20200604T022312_VV_7C85-BURST",
                    "S1_136231_IW2_20200616T022313_VV_5D11-BURST"
                ],
                "crop": [1, 2, 3, 4]
            }
        }]));
        assert!(rejected.is_err());
        assert!(matches!(
            listener.accept(),
            Err(err) if err.kind() == ErrorKind::WouldBlock
        ));
        assert!(!fs::read_dir(&dir.0).unwrap().any(|entry| entry.is_ok()));
    }

    #[test]
    fn batch_name_filter_scopes_all_aliases_by_deployment() {
        let dir = TempDirGuard::new("batch-filter");
        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-basic-1",
            "https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/job-basic-1/product.zip",
            Some(100),
            Some("2099-01-01T00:00:00+00:00"),
        );
        let mut store = load_store_unlocked(&dir.0).unwrap();
        store.jobs[0].job.name = Some("eo-basic-1".to_owned());
        store.jobs[0].local_project_name = Some("private-batch".to_owned());
        let mut repeated = store.jobs[0].clone();
        repeated.job.job_id = "job-basic-2".to_owned();
        repeated.job.name = Some("eo-basic-2".to_owned());
        let mut plus = store.jobs[0].clone();
        plus.deployment = Hyp3Deployment::Plus;
        plus.job.job_id = "job-plus".to_owned();
        plus.job.name = Some("eo-plus".to_owned());
        store.jobs.push(repeated);
        store.jobs.push(plus);
        for (job_id, remote_alias) in [
            ("job-basic-1", "eo-basic-1"),
            ("job-basic-2", "eo-basic-2"),
            ("job-plus", "eo-plus"),
        ] {
            store
                .job_name_aliases
                .insert(job_id.to_owned(), "private-batch".to_owned());
            store
                .job_name_aliases
                .insert(remote_alias.to_owned(), "private-batch".to_owned());
        }
        for (deployment, remote_alias) in [
            (Hyp3Deployment::Basic, "eo-basic-1"),
            (Hyp3Deployment::Basic, "eo-basic-2"),
            (Hyp3Deployment::Plus, "eo-plus"),
        ] {
            store.job_name_aliases.insert(
                deployment_alias_key(deployment, remote_alias),
                "private-batch".to_owned(),
            );
        }
        write_atomic_json(&dir.0.join(HYP3_JOBS_FILENAME), &store).unwrap();
        let basic = resolve_remote_name_filters(
            "private-batch",
            Hyp3Deployment::Basic,
            &store.job_name_aliases,
            &store.jobs,
        );
        assert_eq!(
            basic,
            vec!["eo-basic-1".to_owned(), "eo-basic-2".to_owned()]
        );
        let plus = resolve_remote_name_filters(
            "private-batch",
            Hyp3Deployment::Plus,
            &store.job_name_aliases,
            &store.jobs,
        );
        assert_eq!(plus, vec!["eo-plus".to_owned()]);
        assert!(tracked_job_matches_name_filter(
            &store.jobs[0],
            "private-batch",
            &basic,
            &store.job_name_aliases,
        ));
        assert!(tracked_job_matches_name_filter(
            &store.jobs[1],
            "private-batch",
            &basic,
            &store.job_name_aliases,
        ));
        let mut other = store.jobs[0].clone();
        other.job.job_id = "other-job".to_owned();
        other.job.name = Some("eo-other".to_owned());
        other.local_project_name = Some("other-batch".to_owned());
        assert!(!tracked_job_matches_name_filter(
            &other,
            "private-batch",
            &basic,
            &store.job_name_aliases,
        ));
        assert!(tracked_job_matches_name_filter(
            &store.jobs[2],
            "private-batch",
            &plus,
            &store.job_name_aliases,
        ));
    }

    #[test]
    fn mintpy_cfg_selects_unwrap_mode_from_conncomp_and_plot_text_is_generic() {
        assert_eq!(
            Hyp3MintpyTropoMethod::default(),
            Hyp3MintpyTropoMethod::Pyaps
        );
        assert_eq!(
            Hyp3MintpyUnwrapErrorMethod::default(),
            Hyp3MintpyUnwrapErrorMethod::No
        );
        let default_cfg = build_mintpy_cfg_text(
            "batch",
            Hyp3MintpyTropoMethod::Pyaps,
            Hyp3MintpyUnwrapErrorMethod::No,
            0.4,
            None,
            true,
            true,
        );
        assert!(default_cfg.contains("mintpy.unwrapError.method     = no"));
        assert!(default_cfg.contains("mintpy.load.updateMode        = no"));
        assert!(default_cfg.contains("mintpy.solidEarthTides        = no"));
        assert!(default_cfg.contains("mintpy.troposphericDelay.weatherModel = ERA5"));
        assert!(!default_cfg.contains("mintpy.unwrapError.connCompMinArea"));

        let with_conncomp = build_mintpy_cfg_text(
            "batch",
            Hyp3MintpyTropoMethod::Pyaps,
            Hyp3MintpyUnwrapErrorMethod::BridgingPhaseClosure,
            0.4,
            None,
            true,
            true,
        );
        assert!(with_conncomp.contains("mintpy.unwrapError.method     = bridging+phase_closure"));
        assert!(with_conncomp.contains("mintpy.unwrapError.connCompMinArea = 100"));
        assert!(with_conncomp.contains("mintpy.unwrapError.bridgePtsRadius = 5"));
        assert!(with_conncomp
            .lines()
            .any(|line| { line.trim_start().starts_with("mintpy.load.connCompFile") }));
        let without_conncomp = build_mintpy_cfg_text(
            "batch",
            Hyp3MintpyTropoMethod::Pyaps,
            Hyp3MintpyUnwrapErrorMethod::No,
            0.4,
            None,
            false,
            true,
        );
        assert!(without_conncomp.contains("mintpy.unwrapError.method     = no"));
        assert!(!without_conncomp
            .lines()
            .any(|line| { line.trim_start().starts_with("mintpy.load.connCompFile") }));
        let plot = build_workspace_plot_script_text("batch");
        assert!(plot.contains("whitespace-delimited 9-column baseline"));
        assert!(plot.contains("PLOT_STYLE"));
    }

    #[test]
    fn mintpy_cfg_omits_water_mask_when_absent_and_warns() {
        let cfg = build_mintpy_cfg_text(
            "batch",
            Hyp3MintpyTropoMethod::Pyaps,
            Hyp3MintpyUnwrapErrorMethod::No,
            0.4,
            None,
            false,
            false,
        );
        assert!(cfg.contains("# mintpy.load.waterMaskFile omitted"));
        assert!(!cfg
            .lines()
            .any(|line| { line.trim_start().starts_with("mintpy.load.waterMaskFile") }));
        let warning = mintpy_water_mask_warning(false).unwrap();
        assert!(warning.contains("mintpy.load.waterMaskFile"));
        assert!(mintpy_water_mask_warning(true).is_none());
    }

    #[test]
    fn mintpy_request_maps_legacy_use_gacos_and_adds_wgs84_warp_flag() {
        let legacy: Hyp3PrepareMintpyWorkspaceRequest =
            serde_json::from_str(r#"{"deployment":"basic","batch_name":"batch","use_gacos":true}"#)
                .unwrap();
        assert_eq!(legacy.resolved_tropo_method(), Hyp3MintpyTropoMethod::Gacos);
        let default_request: Hyp3PrepareMintpyWorkspaceRequest =
            serde_json::from_str(r#"{"deployment":"basic","batch_name":"batch"}"#).unwrap();
        assert_eq!(
            default_request.resolved_tropo_method(),
            Hyp3MintpyTropoMethod::Pyaps
        );
        assert_eq!(
            legacy.unwrap_error_method.unwrap_or_default(),
            Hyp3MintpyUnwrapErrorMethod::No
        );
        let (run_sh, run_ps1) = build_mintpy_launcher_scripts(legacy.resolved_tropo_method());
        assert!(run_sh.contains("--tropo-method gacos --target-srs EPSG:4326"));
        assert!(run_ps1.contains("--tropo-method gacos --target-srs EPSG:4326"));
        assert!(run_ps1.contains("Set-Location -LiteralPath $PSScriptRoot"));
        assert_eq!(
            run_ps1
                .matches("if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }")
                .count(),
            3
        );

        let explicit: Hyp3PrepareMintpyWorkspaceRequest = serde_json::from_str(
            r#"{"deployment":"basic","batch_name":"batch","use_gacos":true,"tropo_method":"opera"}"#,
        )
        .unwrap();
        assert_eq!(
            explicit.resolved_tropo_method(),
            Hyp3MintpyTropoMethod::Opera
        );
        let (run_sh, run_ps1) = build_mintpy_launcher_scripts(explicit.resolved_tropo_method());
        assert!(run_sh.contains("--tropo-method opera"));
        assert!(!run_sh.contains("--target-srs"));
        assert!(!run_ps1.contains("--target-srs"));
    }

    #[test]
    fn mintpy_cfg_supports_opera_tropo_method() {
        let cfg = build_mintpy_cfg_text(
            "batch",
            Hyp3MintpyTropoMethod::Opera,
            Hyp3MintpyUnwrapErrorMethod::No,
            0.4,
            None,
            false,
            true,
        );
        assert!(cfg.contains("mintpy.troposphericDelay.method = opera"));
        assert!(cfg.contains("NASA Earthdata credentials"));
        assert!(!cfg.contains("mintpy.troposphericDelay.weatherModel"));
    }

    #[test]
    fn mintpy_unwrap_downgrades_to_no_with_warning_when_conncomp_missing() {
        let (resolved, warning) =
            resolve_mintpy_unwrap_error_method(Hyp3MintpyUnwrapErrorMethod::Bridging, false);
        assert_eq!(resolved, Hyp3MintpyUnwrapErrorMethod::No);
        assert!(warning.unwrap().contains("自动降级为 no"));
        let (resolved, warning) = resolve_mintpy_unwrap_error_method(
            Hyp3MintpyUnwrapErrorMethod::BridgingPhaseClosure,
            true,
        );
        assert_eq!(resolved, Hyp3MintpyUnwrapErrorMethod::BridgingPhaseClosure);
        assert!(warning.is_none());
    }

    #[test]
    fn mintpy_generated_prep_script_has_axis_and_alignment_invalidation() {
        let prep = build_mintpy_prep_script_text();
        assert!(prep.contains("srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)"));
        assert!(prep.contains("set_traditional_gis_axis_order(source_srs)"));
        assert!(prep.contains("set_traditional_gis_axis_order(destination_srs)"));
        assert!(prep.contains(".alignment_signature.json"));
        assert!(prep.contains("\"source_sha256\": source_fingerprints"));
        assert!(prep.contains(
            "signature_matches = load_alignment_signature(signature_path) == alignment_signature"
        ));
        assert!(prep.contains("can_reuse = signature_matches and aligned_tif_matches"));
        assert!(prep.contains("output_srs.IsSame(expected_srs)"));
    }

    #[test]
    fn mintpy_generated_prep_script_runtime_guards() {
        let dir = TempDirGuard::new("mintpy-prep-runtime-guards");
        let script_path = dir.0.join("prepare_hyp3_for_mintpy.py");
        let runner_path = dir.0.join("runtime_guards.py");
        fs::write(&script_path, build_mintpy_prep_script_text()).unwrap();
        fs::write(
            &runner_path,
            r#"import importlib.util
import os
import sys
import tempfile
import types
from pathlib import Path

numpy = types.ModuleType("numpy")
sys.modules["numpy"] = numpy
osgeo = types.ModuleType("osgeo")
gdal = types.ModuleType("osgeo.gdal")
gdal.GA_ReadOnly = 0
gdal.UseExceptions = lambda: None
osr = types.ModuleType("osgeo.osr")
osr.OAMS_TRADITIONAL_GIS_ORDER = 2
osgeo.gdal = gdal
osgeo.osr = osr
sys.modules["osgeo"] = osgeo
sys.modules["osgeo.gdal"] = gdal
sys.modules["osgeo.osr"] = osr

spec = importlib.util.spec_from_file_location("mintpy_prep", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

assert module.parse_version("1.6.4rc1") < module.parse_version("1.6.4")
assert module.parse_version("1.6.4a1") < module.parse_version("1.6.4")
assert module.parse_version("1.6.4b1") < module.parse_version("1.6.4")
assert module.parse_version("1.6.4.dev0") < module.parse_version("1.6.4")
assert module.parse_version("1.6.4.post1") >= module.parse_version("1.6.4")
assert module.parse_version("1.6.5rc1") >= module.parse_version("1.6.4")
assert not module.version_satisfies(module.parse_version("1.6.4rc1"), (1, 6, 4))
assert module.version_satisfies(module.parse_version("1.6.4.post1"), (1, 6, 4))
assert module.version_satisfies(module.parse_version("1.6.5rc1"), (1, 6, 4))

class FakeSrs:
    def __init__(self):
        self.wkt = ""
        self.axis_strategy = None

    def ImportFromWkt(self, wkt):
        self.wkt = wkt
        return 0

    def IsSame(self, other):
        return self.wkt == other.wkt

    def SetAxisMappingStrategy(self, strategy):
        self.axis_strategy = strategy

module.osr.SpatialReference = FakeSrs
axis_srs = FakeSrs()
module.set_traditional_gis_axis_order(axis_srs)
assert axis_srs.axis_strategy == module.osr.OAMS_TRADITIONAL_GIS_ORDER
module.set_traditional_gis_axis_order(object())

class FakeDataset:
    def __init__(self, projection="EPSG:4326"):
        self.projection = projection
        self.RasterXSize = 10
        self.RasterYSize = 10

    def GetProjection(self):
        return self.projection

    def GetGeoTransform(self):
        return (0.0, 1.0, 0.0, 10.0, 0.0, -1.0)

fake_dataset = FakeDataset()
module.gdal.Open = lambda path, mode: fake_dataset
assert module.aligned_tif_matches(Path("aligned.tif"), "EPSG:4326", (0, 0, 10, 10), 1, 1)
assert not module.aligned_tif_matches(Path("aligned.tif"), "EPSG:3857", (0, 0, 10, 10), 1, 1)
assert not module.aligned_tif_matches(Path("aligned.tif"), "EPSG:4326", (0, 0, 11, 10), 1, 1)

with tempfile.TemporaryDirectory() as home:
    home_path = Path(home)
    os.environ["HOME"] = home
    os.environ["USERPROFILE"] = home
    os.environ["HOMEDRIVE"] = home_path.drive
    os.environ["HOMEPATH"] = str(home_path)[len(home_path.drive):]
    config = home_path / ".cdsapirc"
    sentinel = "".join(("never", "print", "this", "secret"))
    config.write_text(f"url: https://example.invalid/api\nkey: {sentinel}\n", encoding="utf-8")
    module.validate_cdsapirc()

    def reject(text):
        config.write_text(text, encoding="utf-8")
        try:
            module.validate_cdsapirc()
        except SystemExit as error:
            assert sentinel not in str(error)
        else:
            raise AssertionError("invalid .cdsapirc was accepted")

    reject(f"url: https://example.invalid/api\nkey: {sentinel}\nuid: legacy-user\n")
    legacy_key = "12345:" + "PLACEHOLDER_SECRET"
    config.write_text(
        f"url: https://example.invalid/api\nkey: {legacy_key}\n", encoding="utf-8"
    )
    try:
        module.validate_cdsapirc()
    except SystemExit as error:
        assert legacy_key not in str(error)
        assert "PLACEHOLDER_SECRET" not in str(error)
    else:
        raise AssertionError("legacy colon-prefixed .cdsapirc key was accepted")
    reject("url: https://example.invalid/api\nkey: \"\"\n")
    reject(f"key: {sentinel}\n")
    reject("url: https://example.invalid/api\n")

with tempfile.TemporaryDirectory() as temp_dir:
    source_path = Path(temp_dir) / "source.tif"
    source_path.write_bytes(b"first raster")
    first_hash = module.file_sha256(source_path)
    source_path.write_bytes(b"second raster")
    second_hash = module.file_sha256(source_path)
    assert first_hash != second_hash
    signature_path = Path(temp_dir) / ".alignment_signature.json"
    signature = {
        "target_srs": "EPSG:4326",
        "common_bounds": [0, 0, 10, 10],
        "source_sha256": {"pair/source.tif": first_hash},
    }
    module.write_alignment_signature(signature_path, signature)
    assert module.load_alignment_signature(signature_path) == signature
    assert module.load_alignment_signature(signature_path) != {
        **signature,
        "source_sha256": {"pair/source.tif": second_hash},
    }
"#,
        )
        .unwrap();
        let output = python_test_command()
            .arg(&runner_path)
            .arg(&script_path)
            .output()
            .expect("Python must be available to validate generated MintPy runtime guards");
        assert!(
            output.status.success(),
            "generated Python runtime guards failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn mintpy_generated_prep_script_transforms_all_footprints_before_intersection() {
        let dir = TempDirGuard::new("mintpy-prep-common-bounds");
        let script_path = dir.0.join("prepare_hyp3_for_mintpy.py");
        let runner_path = dir.0.join("common_bounds.py");
        fs::write(&script_path, build_mintpy_prep_script_text()).unwrap();
        fs::write(
            &runner_path,
            r#"import importlib.util
import sys
import types
from pathlib import Path

sys.modules["numpy"] = types.ModuleType("numpy")
osgeo = types.ModuleType("osgeo")
gdal = types.ModuleType("osgeo.gdal")
gdal.GA_ReadOnly = 0
gdal.UseExceptions = lambda: None
osr = types.ModuleType("osgeo.osr")
osr.OAMS_TRADITIONAL_GIS_ORDER = 2
osgeo.gdal = gdal
osgeo.osr = osr
sys.modules["osgeo"] = osgeo
sys.modules["osgeo.gdal"] = gdal
sys.modules["osgeo.osr"] = osr
spec = importlib.util.spec_from_file_location("mintpy_prep", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

class FakeSrs:
    def __init__(self, code=""):
        self.code = code
        self.axis_strategy = None

    def ImportFromWkt(self, wkt):
        self.code = wkt
        return 0

    def SetFromUserInput(self, value):
        self.code = value
        return 0

    def ImportFromEPSG(self, code):
        self.code = f"EPSG:{code}"
        return 0

    def ExportToWkt(self):
        return self.code

    def IsSame(self, other):
        return self.code == other.code

    def SetAxisMappingStrategy(self, strategy):
        self.axis_strategy = strategy

class FakeDataset:
    def __init__(self, srs, gt):
        self.srs = srs
        self.gt = gt
        self.RasterXSize = 10
        self.RasterYSize = 10

    def GetProjection(self):
        return self.srs

    def GetGeoTransform(self):
        return self.gt

datasets = {
    "utm31.tif": FakeDataset("EPSG:32631", (0.0, 1.0, 0.0, 10.0, 0.0, -1.0)),
    "utm32.tif": FakeDataset("EPSG:32632", (0.5, 1.0, 0.0, 10.0, 0.0, -1.0)),
    "rotated.tif": FakeDataset("EPSG:32631", (0.0, 1.0, 0.5, 10.0, 0.5, -1.0)),
}
gdal.Open = lambda path, mode: datasets[Path(path).name]
module.osr.SpatialReference = FakeSrs
transform_calls = []

class FakeTransform:
    def __init__(self, source, destination):
        assert source.axis_strategy == module.osr.OAMS_TRADITIONAL_GIS_ORDER
        assert destination.axis_strategy == module.osr.OAMS_TRADITIONAL_GIS_ORDER
        self.source = source.code
        self.destination = destination.code

    def TransformBounds(self, xmin, ymin, xmax, ymax, densify):
        transform_calls.append((self.source, self.destination, (xmin, ymin, xmax, ymax), densify))
        return (xmin, ymin, xmax, ymax)

module.osr.CoordinateTransformation = FakeTransform
bounds, wkt, xres, yres = module.compute_common_bounds(
    [Path("utm31.tif"), Path("utm32.tif")]
)
assert bounds == (0.5, 0.0, 10.0, 10.0), bounds
assert wkt == "EPSG:4326"
assert xres == 1.0 and yres == 1.0
assert transform_calls == [
    ("EPSG:32631", "EPSG:4326", (0.0, 0.0, 10.0, 10.0), 21),
    ("EPSG:32632", "EPSG:4326", (0.5, 0.0, 10.5, 10.0), 21),
], transform_calls

transform_calls.clear()
module.compute_common_bounds([Path("rotated.tif")], "EPSG:3857")
assert transform_calls == [
    ("EPSG:32631", "EPSG:3857", (0.0, 0.0, 15.0, 15.0), 21)
], transform_calls

class DisjointTransform(FakeTransform):
    def TransformBounds(self, xmin, ymin, xmax, ymax, densify):
        offset = 0.0 if self.source == "EPSG:32631" else 20.0
        return (xmin + offset, ymin, xmax + offset, ymax)

module.osr.CoordinateTransformation = DisjointTransform
try:
    module.compute_common_bounds([Path("utm31.tif"), Path("utm32.tif")])
except RuntimeError as error:
    assert "Empty spatial intersection" in str(error)
else:
    raise AssertionError("disjoint transformed footprints were accepted")

class NonFiniteTransform(FakeTransform):
    def TransformBounds(self, xmin, ymin, xmax, ymax, densify):
        return (float("nan"), ymin, xmax, ymax)

module.osr.CoordinateTransformation = NonFiniteTransform
try:
    module.compute_common_bounds([Path("utm31.tif")], "EPSG:3857")
except RuntimeError as error:
    assert "non-finite" in str(error)
else:
    raise AssertionError("non-finite transformed footprint was accepted")
"#,
        )
        .unwrap();
        let output = python_test_command()
            .arg(&runner_path)
            .arg(&script_path)
            .output()
            .expect("Python must be available to validate common-grid transforms");
        assert!(
            output.status.success(),
            "generated Python common-grid guards failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn mintpy_generated_prep_script_cleans_and_ignores_appledouble_sidecars() {
        let prep = build_mintpy_prep_script_text();
        assert!(prep.contains("def is_ignored_name(path: Path) -> bool:"));
        assert!(prep.contains("def remove_appledouble_sidecars(root: Path) -> int:"));
        assert!(prep
            .contains("if is_ignored_name(txt) or txt.name.lower().endswith(\"readme.md.txt\"):"));
        assert!(prep.contains(
            "if is_ignored_name(tif) or not any(tif.name.endswith(sfx) for sfx in LAYER_SUFFIXES):"
        ));
        assert!(
            prep.contains("if not is_ignored_name(p)"),
            "corr lookup must ignore AppleDouble sidecars"
        );
        assert!(prep.contains("import os"));
        assert!(prep.contains("if root.is_symlink() or not root.is_dir():"));
        assert!(prep.contains("os.walk(root, followlinks=False)"));
        assert!(prep.contains("if Path(dirpath).is_symlink():"));
        assert!(
            !prep.contains("remove_appledouble_sidecars(args.input_dir)"),
            "prep script must never delete files inside external user --input-dir"
        );
        assert!(prep.contains("remove_appledouble_sidecars(args.aligned_dir)"));

        let dir = TempDirGuard::new("mintpy-prep-appledouble");
        let script_path = dir.0.join("prepare_hyp3_for_mintpy.py");
        let runner_path = dir.0.join("appledouble_runner.py");
        fs::write(&script_path, prep).unwrap();
        fs::write(
            &runner_path,
            r#"import importlib.util
import sys
import tempfile
import types
from pathlib import Path

sys.modules["numpy"] = types.ModuleType("numpy")
osgeo = types.ModuleType("osgeo")
gdal = types.ModuleType("osgeo.gdal")
gdal.GA_ReadOnly = 0
gdal.UseExceptions = lambda: None
osr = types.ModuleType("osgeo.osr")
osr.OAMS_TRADITIONAL_GIS_ORDER = 2
osgeo.gdal = gdal
osgeo.osr = osr
sys.modules["osgeo"] = osgeo
sys.modules["osgeo.gdal"] = gdal
sys.modules["osgeo.osr"] = osr

spec = importlib.util.spec_from_file_location("mintpy_prep", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

assert module.is_ignored_name(Path("._S1AA_unw_phase.tif"))
assert module.is_ignored_name(Path(".hidden.txt"))
assert not module.is_ignored_name(Path("S1AA_unw_phase.tif"))

with tempfile.TemporaryDirectory() as temp_dir:
    root = Path(temp_dir)
    external_dir = root / "external_target"
    external_dir.mkdir(parents=True)
    external_sidecar = external_dir / "._user_doc.pdf"
    external_sidecar.write_text("keep")
    link_dir = root / "symlink_dir"
    link_dir.symlink_to(external_dir)
    assert module.remove_appledouble_sidecars(link_dir) == 0
    assert external_sidecar.is_file(), "top-level symlink target must remain untouched"

    aligned_dir = root / "aligned" / "pairA"
    aligned_dir.mkdir(parents=True)
    (aligned_dir / "S1AA_unw_phase_clip.tif").write_text("real")
    (aligned_dir / "._S1AA_unw_phase_clip.tif").write_text("appledouble")
    (aligned_dir / "ext_link").symlink_to(external_dir)
    (root / "aligned" / ".alignment_signature.json").write_text("{}")
    removed = module.remove_appledouble_sidecars(root / "aligned")
    assert removed == 1, removed
    assert (aligned_dir / "S1AA_unw_phase_clip.tif").is_file()
    assert (root / "aligned" / ".alignment_signature.json").is_file()
    assert external_sidecar.is_file(), "nested symlink target must remain untouched"
    assert not [p for p in (root / "aligned").rglob("*") if p.name.startswith("._")]

    # Verify main() never mutates an external --input-dir while cleaning --aligned-dir.
    ext_input = root / "user_input"
    pair_in = ext_input / "pairA"
    pair_in.mkdir(parents=True)
    input_sidecar = pair_in / "._S1AA_corr.tif"
    input_sidecar.write_text("keep")
    (pair_in / "S1AA_corr.tif").write_text("real")
    (aligned_dir / "._stale_clip.tif").write_text("stale")
    module.preflight_check = lambda _method, _input_dir: None
    module.compute_common_bounds = lambda _corrs, _srs: ((0.0, 0.0, 1.0, 1.0), "EPSG:4326", 1.0, 1.0)
    module.file_sha256 = lambda _p: "deadbeef"
    module.aligned_tif_matches = lambda *_args: True
    module.gdal.Open = lambda *_args, **_kwargs: None
    module.gdal.Warp = lambda *_args, **_kwargs: None
    old_argv = sys.argv
    try:
        sys.argv = [
            "prepare_hyp3_for_mintpy.py",
            "--input-dir", str(ext_input),
            "--aligned-dir", str(root / "aligned"),
            "--coh-out", str(root / "coh.txt"),
            "--tropo-method", "no",
        ]
        module.main()
    finally:
        sys.argv = old_argv
    assert input_sidecar.is_file(), "external --input-dir sidecar must remain untouched"
    assert not (aligned_dir / "._stale_clip.tif").exists()
"#,
        )
        .unwrap();
        let output = python_test_command()
            .arg(&runner_path)
            .arg(&script_path)
            .output()
            .expect("Python must be available to validate AppleDouble prep cleanup");
        assert!(
            output.status.success(),
            "generated Python AppleDouble guards failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn mintpy_generated_prep_script_compiles() {
        let dir = TempDirGuard::new("mintpy-prep-compile");
        let script_path = dir.0.join("prepare_hyp3_for_mintpy.py");
        fs::write(&script_path, build_mintpy_prep_script_text()).unwrap();
        let output = python_test_command()
            .arg("-m")
            .arg("py_compile")
            .arg(&script_path)
            .output()
            .expect("Python must be available to validate the generated MintPy prep script");
        assert!(
            output.status.success(),
            "generated Python script failed syntax validation: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn remote_job_anonymization_and_auto_download_defaults_work_safely() {
        let def = Hyp3Prefs::default();
        let from_empty: Hyp3Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(def, from_empty);
        assert!(def.anonymize_remote_job_name);
        assert!(!def.auto_download_succeeded);

        let jobs = vec![Hyp3NewJobRequest::InsarIsceBurst {
            name: Some("hefei-secret-fault-study".to_owned()),
            job_parameters: insar_provider::hyp3::InsarIsceBurstJobParameters {
                granules: [
                    "S1_303048_IW2_20261031T101121_VV_F4C1-BURST".to_owned(),
                    "S1_303048_IW2_20261112T101121_VV_CEF1-BURST".to_owned(),
                ],
                looks: "20x4".to_owned(),
                apply_water_mask: false,
            },
        }];
        let (rewritten, local_names, pairs) = anonymize_job_batch(Hyp3Deployment::Basic, &jobs);
        let remote_name = hyp3_job_request_name(&rewritten[0]).unwrap();
        assert!(remote_name.starts_with("eo-"));
        assert!(!remote_name.contains("hefei"));
        assert_eq!(local_names[0].as_deref(), Some("hefei-secret-fault-study"));
        let mut alias_map = BTreeMap::new();
        for (key, value) in pairs {
            alias_map.insert(deployment_alias_key(Hyp3Deployment::Basic, &key), value);
        }
        assert_eq!(
            resolve_remote_name_filters(
                "hefei-secret-fault-study",
                Hyp3Deployment::Basic,
                &alias_map,
                &[],
            ),
            vec![remote_name.to_owned()]
        );
    }

    #[test]
    fn s3_download_supports_mid_stream_cancellation() {
        let dir = TempDirGuard::new("cancel");
        let out_dir = dir.0.join("downloads");
        fs::create_dir_all(&out_dir).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_server.clone();
        let server = thread::spawn(move || {
            let mut stream = loop {
                if stop_clone.load(Ordering::SeqCst) {
                    return;
                }
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\nPARTIAL_BYTES_",
            );
            let _ = stream.flush();
            while !stop_clone.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(20));
                if stream.write_all(&[b'x'; 4096]).is_err() {
                    break;
                }
            }
        });

        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-cancel",
            &format!("http://{addr}/product.zip"),
            Some(1_000_000),
            Some("2099-01-01T00:00:00+00:00"),
        );

        state
            .start_file_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-cancel",
                "product.zip",
                Some(out_dir.to_string_lossy().into_owned()),
                ProxyPolicy::Direct,
                None,
            )
            .unwrap();

        // Wait until real bytes arrive before cancelling mid-stream
        let bytes_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if snap
                .active_downloads
                .iter()
                .any(|p| p.job_id == "job-cancel" && p.bytes_downloaded > 0)
            {
                break;
            }
            assert!(
                Instant::now() < bytes_deadline,
                "never received initial stream bytes"
            );
            thread::sleep(Duration::from_millis(15));
        }

        assert!(state
            .cancel_file_download(Hyp3Deployment::Basic, "job-cancel", "product.zip")
            .unwrap());

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = state.get_state(&dir.0).unwrap();
            if snap
                .active_downloads
                .iter()
                .any(|p| p.job_id == "job-cancel" && p.status == "cancelled")
            {
                break;
            }
            assert!(Instant::now() < deadline, "cancel timed out");
            thread::sleep(Duration::from_millis(25));
        }
        stop_server.store(true, Ordering::SeqCst);
        let _ = server.join();

        let part_file = part_path(&out_dir.join("test-job_job-canc").join("product.zip"));
        assert!(part_file.is_file());
        assert!(fs::metadata(&part_file).unwrap().len() > 0);
    }

    #[test]
    fn resolve_baselines_handles_empty_input_and_reuses_bounded_sv_cache_without_network() {
        let state = Hyp3RuntimeState::new();
        let empty = state
            .resolve_baselines(&[], None, ProxyPolicy::Direct)
            .unwrap();
        assert!(empty.baselines.is_empty());
        assert!(empty.unresolved_ids.is_empty());

        let too_many = (0..=MAX_CMR_BASELINE_GRANULES)
            .map(|idx| format!("G_{idx}"))
            .collect::<Vec<_>>();
        let cap_err = state
            .resolve_baselines(&too_many, None, ProxyPolicy::Direct)
            .unwrap_err();
        assert_eq!(cap_err.code, "HYP3_BASELINE_TOO_MANY_GRANULES");

        let sample_a = OrbitStateVectorSample {
            granule_id: "G_A".to_owned(),
            acquisition_datetime: Some("2026-10-31T10:11:21Z".to_owned()),
            center_lat: 32.66293440473409,
            center_lon: 117.36869566076709,
            sv_pos_pre: [-2278062.896214, 5579842.193635, 3699244.452388],
            sv_pos_post: [-2247608.649304, 5549967.033559, 3762082.155973],
            sv_vel_pre: [3034.881523, -2954.071605, 6304.781100],
            sv_vel_post: [3055.894614, -3020.909497, 6262.641444],
            t_pre_secs: 1793441482.0,
            t_post_secs: 1793441492.0,
        };
        let sample_b = OrbitStateVectorSample {
            granule_id: "G_B".to_owned(),
            acquisition_datetime: Some("2026-11-12T10:11:21Z".to_owned()),
            center_lat: 32.66293440473409,
            center_lon: 117.36869566076709,
            sv_pos_pre: [-2275586.412057, 5577328.328434, 3704533.813299],
            sv_pos_post: [-2245116.055137, 5547396.660272, 3767336.509080],
            sv_vel_pre: [3036.510571, -2959.735429, 6301.310102],
            sv_vel_post: [3057.487555, -3026.547151, 6259.110921],
            t_pre_secs: 1794478282.0,
            t_post_secs: 1794478292.0,
        };

        {
            let mut cache = state.orbit_sv_cache.lock().unwrap();
            cache.insert("G_A".to_owned(), sample_a);
            cache.insert("G_B".to_owned(), sample_b);
        }

        let res = state
            .resolve_baselines(
                &["G_A".to_owned(), "G_B".to_owned()],
                Some("G_A"),
                ProxyPolicy::Direct,
            )
            .unwrap();
        assert_eq!(res.reference_granule_id, "G_A");
        assert_eq!(res.baselines["G_A"].bperp_m, 0.0);
        assert!((res.baselines["G_B"].bperp_m - (-61.24)).abs() <= 1.5);

        let ref_err = state
            .resolve_baselines(
                &["G_A".to_owned(), "G_B".to_owned()],
                Some("G_MISSING"),
                ProxyPolicy::Direct,
            )
            .unwrap_err();
        assert_eq!(ref_err.code, "HYP3_BASELINE_REFERENCE_NOT_FOUND");
    }

    #[test]
    fn inspect_local_product_parses_hyp3_metadata_and_quicklook_png_safely() {
        let dir = TempDirGuard::new("inspect-local");
        let out_dir = dir.0.join("downloads");
        fs::create_dir_all(&out_dir).unwrap();
        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-inspect",
            "https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/job-inspect/product.zip",
            Some(100),
            Some("2099-01-01T00:00:00+00:00"),
        );

        let png_stub: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        let txt_body = b"Reference Granule: S1_303048_IW2_20261031T101121_VV_F4C1-BURST\n\
Secondary Granule: S1_303048_IW2_20261112T101121_VV_CEF1-BURST\n\
Reference Pass Direction: ASCENDING\n\
Baseline: -61.23794270959402\n\
Heading: -12.81\n\
Range looks: 20\n\
Azimuth looks: 4\n\
DEM source: GLO_30\n\
Unwrapping type: snaphu_mcf\n\
Water mask: no\n\
Radar n lines: 376\n\
Radar n samples: 1263\n";
        let zip_bytes = build_synthetic_hyp3_zip(&[
            ("pair/pair.txt", txt_body),
            ("pair/pair_unw_phase.png", png_stub),
            ("pair/pair_unw_phase.tif", b"TIF"),
            ("pair/pair_corr.tif", b"COR"),
        ]);
        let local_file = out_dir.join("product.zip");
        fs::write(&local_file, &zip_bytes).unwrap();
        state
            .record_completed_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-inspect",
                "product.zip",
                &local_file.to_string_lossy(),
                zip_bytes.len() as u64,
                None,
                None,
            )
            .unwrap();

        let details = state
            .inspect_local_product(&dir.0, Hyp3Deployment::Basic, "job-inspect", "product.zip")
            .unwrap();
        assert_eq!(details.reference_date.as_deref(), Some("20261031"));
        assert_eq!(details.secondary_date.as_deref(), Some("20261112"));
        assert!((details.bperp_m.unwrap() - (-61.23794)).abs() < 1e-4);
        assert_eq!(details.looks.as_deref(), Some("20x4"));
        assert_eq!(details.dem_source.as_deref(), Some("GLO_30"));
        assert_eq!(details.unwrapping_type.as_deref(), Some("snaphu_mcf"));
        assert_eq!(details.water_mask, Some(false));
        assert!(details
            .quicklook_png_data_url
            .as_deref()
            .is_some_and(|u| u.starts_with("data:image/png;base64,")));

        // Unknown job fails cleanly without touching arbitrary files
        let missing = state
            .inspect_local_product(&dir.0, Hyp3Deployment::Basic, "nope", "product.zip")
            .unwrap_err();
        assert_eq!(missing.code, "HYP3_JOB_NOT_FOUND");
    }

    #[test]
    fn gamma_bperp_skips_missing_or_invalid_baselines_without_shifting_measured_edges() {
        let missing = parse_hyp3_metadata_txt(
            "Reference Granule: S1_303048_IW2_20261031T101121_VV_F4C1-BURST\n\
             Secondary Granule: S1_303048_IW2_20261112T101121_VV_CEF1-BURST\n",
        );
        let unparseable = parse_hyp3_metadata_txt(
            "Reference Granule: S1_303048_IW2_20261112T101121_VV_F4C1-BURST\n\
             Secondary Granule: S1_303048_IW2_20261124T101121_VV_CEF1-BURST\n\
             Baseline: not-a-number\n",
        );
        let measured = parse_hyp3_metadata_txt(
            "Reference Granule: S1_303048_IW2_20261124T101121_VV_F4C1-BURST\n\
             Secondary Granule: S1_303048_IW2_20261206T101121_VV_CEF1-BURST\n\
             Baseline: -61.24\n",
        );
        let nan = ParsedHyp3TxtMetadata {
            bperp_m: Some(f64::NAN),
            ..missing.clone()
        };
        let infinite = ParsedHyp3TxtMetadata {
            bperp_m: Some(f64::INFINITY),
            ..missing.clone()
        };

        let text =
            build_gamma_bperp_from_hyp3_metadata(&[missing, unparseable, nan, infinite, measured]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1, "only the measured edge may be emitted");
        assert!(lines[0].contains("20261124 20261206"));
        assert!(lines[0].contains("-61.24000"));
        let columns: Vec<&str> = lines[0].split_whitespace().collect();
        assert_eq!(columns[columns.len() - 2].parse::<f64>().unwrap(), 0.0);
        assert_eq!(columns[columns.len() - 1].parse::<f64>().unwrap(), -61.24);
        assert!(!text.contains("20261031"));
        assert!(!text.contains("20261112"));
    }

    #[test]
    fn mintpy_missing_baseline_warning_counts_unparsed_sidecars() {
        let parsed = parse_hyp3_metadata_txt(
            "Reference Granule: S1_303048_IW2_20261031T101121_VV_F4C1-BURST\n\
             Secondary Granule: S1_303048_IW2_20261112T101121_VV_CEF1-BURST\n",
        );
        assert_eq!(
            mintpy_missing_baseline_warning(&[parsed], 2).as_deref(),
            Some("2 个产物缺少有效可解析的 HyP3 元数据 Baseline 值，已跳过对应基线边，未将其记为 0。")
        );
    }

    #[test]
    fn gamma_bperp_preserves_an_explicit_measured_zero_baseline() {
        let zero = parse_hyp3_metadata_txt(
            "Reference Granule: S1_303048_IW2_20261031T101121_VV_F4C1-BURST\n\
             Secondary Granule: S1_303048_IW2_20261112T101121_VV_CEF1-BURST\n\
             Baseline: 0.0\n",
        );
        assert_eq!(zero.bperp_m, Some(0.0));
        let text = build_gamma_bperp_from_hyp3_metadata(&[zero]);
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("0.00000"));
        let columns: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(columns[columns.len() - 2].parse::<f64>().unwrap(), 0.0);
        assert_eq!(columns[columns.len() - 1].parse::<f64>().unwrap(), 0.0);
    }

    fn seed_downloaded_hyp3_pair(
        state: &Hyp3RuntimeState,
        data_dir: &Path,
        out_dir: &Path,
        job_id: &str,
        filename: &str,
        dates: (&str, &str),
        baseline: Option<&str>,
    ) {
        let baseline_line = baseline
            .map(|value| format!("Baseline: {value}\n"))
            .unwrap_or_default();
        let (reference_granule, secondary_granule) = dates;
        let txt = format!(
            "Reference Granule: {reference_granule}\nSecondary Granule: {secondary_granule}\n{baseline_line}"
        );
        let zip_bytes = build_synthetic_hyp3_zip(&[
            ("pair/pair.txt", txt.as_bytes()),
            ("pair/pair_unw_phase.tif", b"UNW"),
            ("pair/pair_corr.tif", b"COR"),
        ]);
        let local_file = out_dir.join(filename);
        fs::write(&local_file, &zip_bytes).unwrap();
        state
            .record_completed_download(
                data_dir,
                Hyp3Deployment::Basic,
                job_id,
                filename,
                &local_file.to_string_lossy(),
                zip_bytes.len() as u64,
                None,
                None,
            )
            .unwrap();
    }

    #[test]
    fn prepare_mintpy_workspace_reports_missing_baselines_for_subsets_and_all_pairs() {
        for all_missing in [false, true] {
            let dir = TempDirGuard::new(if all_missing {
                "mintpy-all-baselines-missing"
            } else {
                "mintpy-some-baselines-missing"
            });
            let out_dir = dir.0.join("downloads");
            fs::create_dir_all(&out_dir).unwrap();
            let state = Hyp3RuntimeState::new();
            seed_job(
                &state,
                &dir.0,
                "job-missing-baseline",
                "https://example.invalid/product.zip",
                Some(100),
                None,
            );
            seed_downloaded_hyp3_pair(
                &state,
                &dir.0,
                &out_dir,
                "job-missing-baseline",
                "missing.zip",
                (
                    "S1_303048_IW2_20261031T101121_VV_F4C1-BURST",
                    "S1_303048_IW2_20261112T101121_VV_CEF1-BURST",
                ),
                None,
            );
            seed_downloaded_hyp3_pair(
                &state,
                &dir.0,
                &out_dir,
                "job-missing-baseline",
                "second.zip",
                (
                    "S1_303048_IW2_20261124T101121_VV_F4C1-BURST",
                    "S1_303048_IW2_20261206T101121_VV_CEF1-BURST",
                ),
                if all_missing { None } else { Some("-61.24") },
            );
            let ws_dir = dir.0.join("ws_output");
            let result = state
                .prepare_mintpy_workspace(
                    &dir.0,
                    &Hyp3PrepareMintpyWorkspaceRequest {
                        deployment: Hyp3Deployment::Basic,
                        batch_name: "test-job".to_owned(),
                        workspace_dir: Some(ws_dir.to_string_lossy().into_owned()),
                        use_gacos: false,
                        tropo_method: None,
                        unwrap_error_method: None,
                        coherence_threshold: None,
                        reference_lalo: None,
                    },
                )
                .unwrap();
            assert_eq!(result.unpacked_pair_count, 2);
            assert_eq!(result.valid_bperp_count, usize::from(!all_missing));
            assert!(result
                .warnings
                .iter()
                .any(|warning| warning.contains("Baseline")));
            let bperp = fs::read_to_string(&result.bperp_file_path).unwrap();
            assert!(!bperp.contains("20261031 20261112"));
            if all_missing {
                assert!(bperp.is_empty());
            } else {
                assert_eq!(bperp.lines().count(), 1);
                assert!(bperp.contains("20261124 20261206"));
                let columns: Vec<&str> = bperp.split_whitespace().collect();
                assert_eq!(columns[columns.len() - 2].parse::<f64>().unwrap(), 0.0);
                assert_eq!(columns[columns.len() - 1].parse::<f64>().unwrap(), -61.24);
            }
        }
    }

    #[test]
    fn prepare_mintpy_workspace_unpacks_safely_rejects_zip_slip_and_writes_bundle() {
        let dir = TempDirGuard::new("mintpy-ws");
        let out_dir = dir.0.join("downloads");
        fs::create_dir_all(&out_dir).unwrap();
        let state = Hyp3RuntimeState::new();
        seed_job(
            &state,
            &dir.0,
            "job-ws-1",
            "https://hyp3-contentbucket-demo.s3.us-west-2.amazonaws.com/job-ws-1/product.zip",
            Some(100),
            Some("2099-01-01T00:00:00+00:00"),
        );

        let txt_body = b"Reference Granule: S1_303048_IW2_20261031T101121_VV_F4C1-BURST\n\
Secondary Granule: S1_303048_IW2_20261112T101121_VV_CEF1-BURST\n\
Baseline: -61.24\n";
        let zip_bytes = build_synthetic_hyp3_zip(&[
            ("pair/pair.txt", txt_body),
            ("pair/pair_unw_phase.tif", b"UNW"),
            ("pair/pair_corr.tif", b"COR"),
        ]);
        let local_file = out_dir.join("product.zip");
        fs::write(&local_file, &zip_bytes).unwrap();
        state
            .record_completed_download(
                &dir.0,
                Hyp3Deployment::Basic,
                "job-ws-1",
                "product.zip",
                &local_file.to_string_lossy(),
                zip_bytes.len() as u64,
                None,
                None,
            )
            .unwrap();

        let ws_dir = dir.0.join("ws_output");
        let result = state
            .prepare_mintpy_workspace(
                &dir.0,
                &Hyp3PrepareMintpyWorkspaceRequest {
                    deployment: Hyp3Deployment::Basic,
                    batch_name: "test-job".to_owned(),
                    workspace_dir: Some(ws_dir.to_string_lossy().into_owned()),
                    use_gacos: true,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: Some(0.42),
                    reference_lalo: Some("31.86, 117.28".to_owned()),
                },
            )
            .unwrap();
        assert_eq!(result.unpacked_pair_count, 1);
        assert_eq!(result.valid_bperp_count, 1);
        assert!(result
            .warnings
            .iter()
            .any(|warning| warning.contains("mintpy.load.waterMaskFile")));
        assert!(result
            .warnings
            .iter()
            .any(|warning| warning.contains("EPSG:4326")));
        assert!(Path::new(&result.cfg_path).is_file());
        assert!(Path::new(&result.bperp_file_path).is_file());
        assert!(Path::new(&result.plot_script_path).is_file());
        assert!(Path::new(&result.prep_script_path).is_file());
        let cfg_raw = fs::read_to_string(&result.cfg_path).unwrap();
        assert!(cfg_raw.contains("mintpy.troposphericDelay.method = gacos"));
        assert!(cfg_raw.contains("31.860000, 117.280000"));
        assert!(cfg_raw.contains("mintpy.unwrapError.method     = no"));
        assert!(!cfg_raw
            .lines()
            .any(|line| { line.trim_start().starts_with("mintpy.load.connCompFile") }));
        let aligned_txt = ws_dir.join("aligned/product/pair.txt");
        assert!(
            aligned_txt.is_file(),
            "metadata sidecar must be colocated with aligned TIFFs"
        );
        assert_eq!(
            fs::read_to_string(&aligned_txt).unwrap(),
            String::from_utf8_lossy(txt_body)
        );
        let prep_raw = fs::read_to_string(&result.prep_script_path).unwrap();
        assert!(prep_raw.contains("shutil.copyfile(txt, tmp_txt)"));
        assert!(prep_raw.contains("tmp_txt.replace(out_txt)"));
        let bperp_raw = fs::read_to_string(&result.bperp_file_path).unwrap();
        assert!(bperp_raw.contains("20261031 20261112"));

        // A retry must repair an incomplete pair rather than skipping it merely
        // because the first TIFF survived a prior interrupted extraction.
        let pair_dir = ws_dir.join("interferograms/product");
        fs::remove_file(pair_dir.join("pair_corr.tif")).unwrap();
        fs::write(pair_dir.join("pair_unw_phase.tif"), b"PARTIAL").unwrap();
        let retry = state
            .prepare_mintpy_workspace(
                &dir.0,
                &Hyp3PrepareMintpyWorkspaceRequest {
                    deployment: Hyp3Deployment::Basic,
                    batch_name: "test-job".to_owned(),
                    workspace_dir: Some(ws_dir.to_string_lossy().into_owned()),
                    use_gacos: true,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: Some(0.42),
                    reference_lalo: Some("31.86, 117.28".to_owned()),
                },
            )
            .unwrap();
        assert_eq!(retry.unpacked_pair_count, 1);
        assert_eq!(
            fs::read(pair_dir.join("pair_unw_phase.tif")).unwrap(),
            b"UNW"
        );
        assert_eq!(fs::read(pair_dir.join("pair_corr.tif")).unwrap(), b"COR");

        // Arbitrary un-recorded workspace_dir is rejected by open_output_dir allowlist
        let unrecorded = dir.0.join("not_recorded");
        fs::create_dir_all(&unrecorded).unwrap();
        let err = state
            .open_output_dir(
                &dir.0,
                &Hyp3OpenDirRequest {
                    deployment: Hyp3Deployment::Basic,
                    job_id: None,
                    workspace_dir: Some(unrecorded.to_string_lossy().into_owned()),
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "HYP3_WORKSPACE_NOT_ALLOWED");

        // Zip-slip path rejection check
        let slip_zip = build_synthetic_hyp3_zip(&[("../evil.txt", b"pwned")]);
        fs::write(&local_file, &slip_zip).unwrap();
        let ws_slip = dir.0.join("ws_slip");
        let slip_err = state
            .prepare_mintpy_workspace(
                &dir.0,
                &Hyp3PrepareMintpyWorkspaceRequest {
                    deployment: Hyp3Deployment::Basic,
                    batch_name: "test-job".to_owned(),
                    workspace_dir: Some(ws_slip.to_string_lossy().into_owned()),
                    use_gacos: false,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: None,
                    reference_lalo: None,
                },
            )
            .unwrap_err();
        assert_eq!(slip_err.code, "HYP3_ZIP_SLIP_BLOCKED");
        assert!(!dir.0.join("evil.txt").exists());
        assert!(
            !ws_slip.exists(),
            "archive preflight must precede workspace writes"
        );

        // Absolute ZIP entry path rejection check
        let abs_zip = build_synthetic_hyp3_zip(&[("/abs/evil.txt", b"pwned")]);
        fs::write(&local_file, &abs_zip).unwrap();
        let abs_err = state
            .prepare_mintpy_workspace(
                &dir.0,
                &Hyp3PrepareMintpyWorkspaceRequest {
                    deployment: Hyp3Deployment::Basic,
                    batch_name: "test-job".to_owned(),
                    workspace_dir: Some(ws_slip.to_string_lossy().into_owned()),
                    use_gacos: false,
                    tropo_method: None,
                    unwrap_error_method: None,
                    coherence_threshold: None,
                    reference_lalo: None,
                },
            )
            .unwrap_err();
        assert_eq!(abs_err.code, "HYP3_ZIP_SLIP_BLOCKED");

        #[cfg(unix)]
        {
            let outside = dir.0.join("outside-workspace");
            fs::create_dir_all(&outside).unwrap();
            let symlink_ws = dir.0.join("symlink-workspace");
            fs::create_dir_all(&symlink_ws).unwrap();
            std::os::unix::fs::symlink(&outside, symlink_ws.join("interferograms")).unwrap();
            let symlink_err = state
                .prepare_mintpy_workspace(
                    &dir.0,
                    &Hyp3PrepareMintpyWorkspaceRequest {
                        deployment: Hyp3Deployment::Basic,
                        batch_name: "test-job".to_owned(),
                        workspace_dir: Some(symlink_ws.to_string_lossy().into_owned()),
                        use_gacos: false,
                        tropo_method: None,
                        unwrap_error_method: None,
                        coherence_threshold: None,
                        reference_lalo: None,
                    },
                )
                .unwrap_err();
            assert_eq!(symlink_err.code, "HYP3_SYMLINK_BLOCKED");
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        }

        let inspect_abs_err = state
            .inspect_local_product(&dir.0, Hyp3Deployment::Basic, "job-ws-1", "product.zip")
            .unwrap_err();
        assert_eq!(inspect_abs_err.code, "HYP3_ZIP_SLIP_BLOCKED");
    }

    #[test]
    fn s3_download_uses_idle_read_timeout_refreshes_on_403_and_validates_if_range() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let dir = TempDirGuard::new("s3-idle-403-if-range");
        let downloads_ref = Arc::new(Mutex::new(HashMap::new()));
        let cancel_flag = Arc::new(AtomicBool::new(false));

        // 1. Active slow-but-steady chunked transfer exceeding `idle_timeout` total wall-clock MUST SUCCEED.
        let payload = b"0123456789ABCDEF0123456789ABCDEF".to_vec();
        let slow_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_addr = slow_listener.local_addr().unwrap();
        let slow_payload = payload.clone();
        let slow_server = thread::spawn(move || {
            if let Ok((mut s, _)) = slow_listener.accept() {
                let mut req = [0u8; 512];
                let _ = s.read(&mut req);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nETag: \"v1-strong\"\r\nConnection: close\r\n\r\n",
                    slow_payload.len()
                );
                let _ = s.write_all(header.as_bytes());
                let _ = s.flush();
                // 4 chunks * 80ms = 320ms > 200ms idle_timeout, but each chunk arrives < 200ms!
                for chunk in slow_payload.chunks(8) {
                    thread::sleep(Duration::from_millis(80));
                    let _ = s.write_all(chunk);
                    let _ = s.flush();
                }
            }
        });

        let dest1 = dir.0.join("slow_ok.bin");
        let key1 = DownloadKey {
            destination_path: dest1.clone(),
        };
        let id1 = DownloadIdentity {
            deployment: Hyp3Deployment::Basic,
            job_id: "job-idle".to_owned(),
            filename: "slow_ok.bin".to_owned(),
            size: Some(payload.len() as u64),
            object_url: format!("http://{slow_addr}/slow_ok.bin"),
            s3_bucket: None,
            s3_key: None,
        };
        let written = execute_s3_download_with_options(
            &downloads_ref,
            &key1,
            &cancel_flag,
            &dest1,
            &id1,
            reqwest::Url::parse(&format!("http://{slow_addr}/slow_ok.bin")).unwrap(),
            None,
            Some(payload.len() as u64),
            ProxyPolicy::Direct,
            Duration::from_millis(200),
            None,
        )
        .expect("active chunked transfer exceeding idle_timeout total time must succeed");
        assert_eq!(written, payload.len() as u64);
        assert_eq!(fs::read(&dest1).unwrap(), payload);
        let _ = slow_server.join();

        // 2. HTTP 403 triggers presigned URL refresh and completes cleanly.
        let refresh_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let refresh_addr = refresh_listener.local_addr().unwrap();
        let refresh_payload = b"REFRESHED_HYP3_BYTES".to_vec();
        let refresh_body = refresh_payload.clone();
        let refresh_server = thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut s, _)) = refresh_listener.accept() {
                    let mut req = [0u8; 1024];
                    let n = s.read(&mut req).unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&req[..n]);
                    if req_str.starts_with("GET /expired.bin") {
                        let _ = s.write_all(
                            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            refresh_body.len()
                        );
                        let _ = s.write_all(resp.as_bytes());
                        let _ = s.write_all(&refresh_body);
                    }
                    let _ = s.flush();
                }
            }
        });
        let dest2 = dir.0.join("refreshed.bin");
        let key2 = DownloadKey {
            destination_path: dest2.clone(),
        };
        let id2 = DownloadIdentity {
            deployment: Hyp3Deployment::Basic,
            job_id: "job-403".to_owned(),
            filename: "refreshed.bin".to_owned(),
            size: Some(refresh_payload.len() as u64),
            object_url: format!("http://{refresh_addr}/expired.bin"),
            s3_bucket: None,
            s3_key: None,
        };
        let fresh_url = reqwest::Url::parse(&format!("http://{refresh_addr}/fresh.bin")).unwrap();
        let refresher = || Ok((fresh_url.clone(), None));
        let written2 = execute_s3_download_with_options(
            &downloads_ref,
            &key2,
            &cancel_flag,
            &dest2,
            &id2,
            reqwest::Url::parse(&format!("http://{refresh_addr}/expired.bin")).unwrap(),
            None,
            Some(refresh_payload.len() as u64),
            ProxyPolicy::Direct,
            Duration::from_secs(5),
            Some(&refresher),
        )
        .expect("HTTP 403 must refresh URL and succeed");
        assert_eq!(written2, refresh_payload.len() as u64);
        assert_eq!(fs::read(&dest2).unwrap(), refresh_payload);
        let _ = refresh_server.join();

        // 3. Resume sends `If-Range` and restarts cleanly when server returns 200 OK on mismatch.
        let range_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let range_addr = range_listener.local_addr().unwrap();
        let saw_if_range = Arc::new(AtomicBool::new(false));
        let saw_if_range_bg = Arc::clone(&saw_if_range);
        let range_server = thread::spawn(move || {
            if let Ok((mut s, _)) = range_listener.accept() {
                let mut req = [0u8; 2048];
                let n = s.read(&mut req).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req[..n]).to_ascii_lowercase();
                if req_str.contains("range: bytes=4-") && req_str.contains("if-range: \"etag-old\"")
                {
                    saw_if_range_bg.store(true, Ordering::SeqCst);
                }
                let full_body = b"NEW_VERSION_FULL";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nETag: \"etag-new\"\r\nConnection: close\r\n\r\n",
                    full_body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.write_all(full_body);
                let _ = s.flush();
            }
        });
        let dest3 = dir.0.join("if_range.bin");
        let key3 = DownloadKey {
            destination_path: dest3.clone(),
        };
        let id3 = DownloadIdentity {
            deployment: Hyp3Deployment::Basic,
            job_id: "job-range".to_owned(),
            filename: "if_range.bin".to_owned(),
            size: Some(16),
            object_url: format!("http://{range_addr}/if_range.bin"),
            s3_bucket: None,
            s3_key: None,
        };
        write_part_identity(&dest3, &id3).unwrap();
        fs::write(part_path(&dest3), b"OLD_").unwrap();
        write_part_validator(
            &dest3,
            &PartRangeValidator {
                etag: Some("\"etag-old\"".to_owned()),
                last_modified: None,
            },
        );
        let written3 = execute_s3_download_with_options(
            &downloads_ref,
            &key3,
            &cancel_flag,
            &dest3,
            &id3,
            reqwest::Url::parse(&format!("http://{range_addr}/if_range.bin")).unwrap(),
            None,
            Some(16),
            ProxyPolicy::Direct,
            Duration::from_secs(5),
            None,
        )
        .expect("If-Range mismatch 200 OK restart must succeed");
        assert!(
            saw_if_range.load(Ordering::SeqCst),
            "resume request must include both Range and If-Range headers"
        );
        assert_eq!(written3, 16);
        assert_eq!(fs::read(&dest3).unwrap(), b"NEW_VERSION_FULL");
        let _ = range_server.join();

        // 4. HTTP 401 Unauthorized also triggers presigned URL refresh and succeeds.
        let unauth_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let unauth_addr = unauth_listener.local_addr().unwrap();
        let unauth_payload = b"REFRESHED_AFTER_401".to_vec();
        let unauth_body = unauth_payload.clone();
        let unauth_server = thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut s, _)) = unauth_listener.accept() {
                    let mut req = [0u8; 1024];
                    let n = s.read(&mut req).unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&req[..n]);
                    if req_str.starts_with("GET /stale_401.bin") {
                        let _ = s.write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            unauth_body.len()
                        );
                        let _ = s.write_all(resp.as_bytes());
                        let _ = s.write_all(&unauth_body);
                    }
                    let _ = s.flush();
                }
            }
        });
        let dest4 = dir.0.join("refreshed_401.bin");
        let key4 = DownloadKey {
            destination_path: dest4.clone(),
        };
        let id4 = DownloadIdentity {
            deployment: Hyp3Deployment::Basic,
            job_id: "job-401".to_owned(),
            filename: "refreshed_401.bin".to_owned(),
            size: Some(unauth_payload.len() as u64),
            object_url: format!("http://{unauth_addr}/stale_401.bin"),
            s3_bucket: None,
            s3_key: None,
        };
        let fresh_401_url =
            reqwest::Url::parse(&format!("http://{unauth_addr}/fresh_401.bin")).unwrap();
        let refresher_401 = || Ok((fresh_401_url.clone(), None));
        let written4 = execute_s3_download_with_options(
            &downloads_ref,
            &key4,
            &cancel_flag,
            &dest4,
            &id4,
            reqwest::Url::parse(&format!("http://{unauth_addr}/stale_401.bin")).unwrap(),
            None,
            Some(unauth_payload.len() as u64),
            ProxyPolicy::Direct,
            Duration::from_secs(5),
            Some(&refresher_401),
        )
        .expect("HTTP 401 must refresh URL and succeed");
        assert_eq!(written4, unauth_payload.len() as u64);
        assert_eq!(fs::read(&dest4).unwrap(), unauth_payload);
        let _ = unauth_server.join();
    }
}
