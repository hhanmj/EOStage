//! Dedicated Tauri IPC module for EOStage's native ECMWF / ARCO-ERA5 atmospheric
//! and weather stack.
//!
//! Security guarantees:
//! - Every command validates the application window (`validate_application_window`)
//!   and runs blocking network/file I/O via `tauri::async_runtime::spawn_blocking`.
//! - All upstream HTTP calls reuse `insar_provider::weather::guardrails`
//!   (HTTPS-only, strict host allowlist, DNS pinning, manual hop-by-hop redirect
//!   validation, bounded bodies, cumulative transfer budgets).
//! - Presence-only CDS credential status never returns secret material; all error
//!   strings are scrubbed via `SecretScrubber` / `scrub_cds_text`.
//! - Workspace reads (GACOS `.ztd`/`.ztd.rsc`, staged ERA5 JSON) and writes
//!   (`<workspace>/weather/ERA5/`) authorize strictly against registered V2
//!   workspaces, recorded materialized InSAR workspaces (`IfgManifestRuntimeState` /
//!   `Hyp3RuntimeState`), or indexed InSAR project roots/descendants
//!   (`InsarProjectRuntimeState`), reject symlink and Windows reparse-point ancestors,
//!   enforce magic bytes and metadata identity binding, and publish atomically
//!   without clobbering existing files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Timelike, Utc};
use insar_agent::session::StoreAccess;
use insar_core::ProxyPolicy;
use insar_download::{desktop_cds_status, CDS_API_KEYRING_SERVICE};
use insar_provider::weather::arco_era5::{
    arco_era5_metadata_url, plan_arco_era5_fetch, ArcoFetchPlan, DEFAULT_AOI_PAD_DEG,
};
use insar_provider::weather::catalog::{
    builtin_weather_catalog, parse_zarr_v2_consolidated_metadata, WeatherDatasetDescriptor,
    ZarrStoreMetadata, ARCO_ERA5_ATTRIBUTION, CDS_V2_ATTRIBUTION, ECMWF_OPEN_DATA_ATTRIBUTION,
};
use insar_provider::weather::cds_v2::{scrub_cds_text, CdsApiKey};
use insar_provider::weather::ecmwf_open_data::{
    build_grib_and_index_urls, is_single_byte_range_header, parse_index_jsonl,
    plan_single_range_requests, EcmwfForecastRun, EcmwfLevelSplit, EcmwfMirror, EcmwfModel,
    EcmwfProductType, EcmwfStream, SingleFieldRangeRequest,
};
use insar_provider::weather::guardrails::{
    build_weather_hop_client, read_weather_bounded_bytes, validate_weather_redirect,
    validate_weather_url, TransferBudget, WeatherSecurityConfig, DEFAULT_REQUEST_TIMEOUT_SECS,
    MAX_INDEX_BYTES, MAX_METADATA_BYTES, MAX_TOTAL_TRANSFER_BYTES,
};
use insar_provider::weather::tropo_physics::{
    assess_stratified_delay, crosscheck_gacos_vs_era5, fast_zwd_from_tcwv_mm,
    integrate_vertical_refractivity, project_ztd_diff_to_los_mm, saastamoinen_zhd_mm,
    GacosEra5CrossCheck, PressureLevelSample, StratifiedDelayAssessment,
};
use insar_provider::weather::{
    select_provider_tier_for_epoch, AcquisitionEpoch, AoiBbox, AtmosphericSoundingRequest,
    AtmosphericVariable, WeatherError, WeatherProviderTier,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{Manager, State, WebviewWindow};

use crate::agent::AgentHostState;
use crate::application::ApplicationServiceState;
use crate::commands::validate_application_window;
use crate::egms_commands::resolve_explicit_or_active_workspace_for_egms;
use crate::error::ShellError;
use crate::hyp3::Hyp3RuntimeState;
use crate::ifg_manifest::IfgManifestRuntimeState;
use crate::insar_project::{
    InsarProjectRuntimeState, INSAR_PROJECTS_INDEX_FILENAME, INSAR_PROJECT_MANIFEST_FILENAME,
};
use crate::local_file_actions::{windows_display_path, VerifiedLocalOutputDirectories};

const MAX_REDIRECT_HOPS: usize = 3;
const MAX_GACOS_RSC_BYTES: u64 = 64 * 1024;
const MAX_GACOS_ZTD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_GACOS_AGGREGATE_BYTES: u64 = 64 * 1024 * 1024;
const GACOS_STREAM_CHUNK_BYTES: usize = 64 * 1024;
const GACOS_MIN_PHYSICAL_ZTD_M: f64 = 0.5;
const GACOS_MAX_PHYSICAL_ZTD_M: f64 = 4.0;
const MAX_PHYSICAL_ZTD_MM: f64 = 5000.0;
const CALLER_SUPPLIED_ATTRIBUTION: &str =
    "Caller-supplied ZTD reference compared against GACOS zenith tropospheric delay.";
/// Aligned 16 MiB cap across BOTH `weather_stage_mintpy_era5` and
/// `weather_crosscheck_gacos_era5` so staged output is always readable back.
const MAX_STAGED_ERA5_BYTES: usize = 16 * 1024 * 1024;
const MAX_STAGED_JSON_READ_BYTES: u64 = MAX_STAGED_ERA5_BYTES as u64;
const MAX_DIR_SCAN_ENTRIES: usize = 1024;
const MAX_STAGED_ENTRIES: usize = 256;
const MAX_WARNINGS: usize = 64;
const MAX_AGGREGATE_READ_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SIDECAR_JSON_BYTES: u64 = 256 * 1024;
const MAX_MINTPY_CFG_BYTES: u64 = 1024 * 1024;
const SPATIAL_MATCH_TOLERANCE_DEG: f64 = 0.25;
const WEATHER_DIR_SEGMENTS: [&str; 2] = ["weather", "ERA5"];
const SIDECAR_SUFFIX: &str = ".meta.json";

static STAGING_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

fn weather_err(code: &'static str, detail: impl Into<String>) -> ShellError {
    let scrubbed = scrub_weather_error(&detail.into(), None);
    let mut err = ShellError::with_code(code, "weather.error");
    err.context = Some(scrubbed);
    err
}

fn scrub_weather_error(detail: &str, api_key: Option<&CdsApiKey>) -> String {
    scrub_cds_text(detail, api_key)
}

fn map_weather_error(err: WeatherError) -> ShellError {
    let code = match &err {
        WeatherError::InvalidRequest(_) => "WEATHER_INVALID_REQUEST",
        WeatherError::QuotaExceeded { .. } => "WEATHER_QUOTA_EXCEEDED",
        WeatherError::SecurityViolation(_) => "WEATHER_BLOCKED_URL",
        WeatherError::MetadataParse(_) | WeatherError::IndexParse(_) => "WEATHER_METADATA_ERROR",
        WeatherError::PhysicsError(_) => "WEATHER_PHYSICS_ERROR",
        WeatherError::CdsLicenceRequired { .. } => "WEATHER_CDS_LICENCE_REQUIRED",
        WeatherError::CdsJobFailed { .. } => "WEATHER_CDS_JOB_FAILED",
        WeatherError::HttpStatus { .. } => "WEATHER_UPSTREAM_HTTP",
        WeatherError::ResponseTooLarge { .. } => "WEATHER_RESPONSE_TOO_LARGE",
        WeatherError::Transport(_) | WeatherError::Timeout(_) => "WEATHER_TRANSPORT_ERROR",
        WeatherError::Cancelled => "WEATHER_CANCELLED",
        WeatherError::Io(_) => "WEATHER_IO_ERROR",
    };
    weather_err(code, err.to_string())
}

fn provider_attribution(provider_id: &str) -> Result<&'static str, ShellError> {
    match provider_id {
        "arco_era5" => Ok(ARCO_ERA5_ATTRIBUTION),
        "ecmwf_open_data" => Ok(ECMWF_OPEN_DATA_ATTRIBUTION),
        "cds_api_v2" => Ok(CDS_V2_ATTRIBUTION),
        other => Err(weather_err(
            "WEATHER_INVALID_REQUEST",
            format!("unsupported atmospheric provider_id '{other}'"),
        )),
    }
}

fn is_symlink_or_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

// ---------------------------------------------------------------------------
// Public IPC Contracts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeatherCdsCredentialStatus {
    pub configured: bool,
    /// Presence-only source: `"keychain"`, `"env"`, `"rc_file"`, `"none"`, or `"unavailable"`.
    pub source: String,
    pub keyring_service: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArcoEra5LiveStatus {
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_time_start_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_time_stop_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_time_stop_era5t_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_updated_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WeatherCatalogStatusRequest {
    #[serde(default)]
    pub probe_live: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherCatalogStatusResponse {
    pub ok: bool,
    pub datasets: Vec<WeatherDatasetDescriptor>,
    pub cds_credentials: WeatherCdsCredentialStatus,
    pub arco_era5_metadata_url: String,
    pub default_attribution: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arco_era5_live_status: Option<ArcoEra5LiveStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherPlanQueryRequest {
    #[serde(flatten)]
    pub sounding: AtmosphericSoundingRequest,
    #[serde(default)]
    pub pad_deg: Option<f64>,
    #[serde(default)]
    pub arco_era5t_stop_utc: Option<String>,
    #[serde(default)]
    pub ecmwf_model: Option<EcmwfModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcmwfPlannedFile {
    pub split: EcmwfLevelSplit,
    pub step_hours: u16,
    pub grib_url: String,
    pub index_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeatherEpochTierAssignment {
    pub epoch_utc: String,
    pub tier: WeatherProviderTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ecmwf_grib_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ecmwf_index_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ecmwf_files: Vec<EcmwfPlannedFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherPlanQueryResponse {
    pub ok: bool,
    pub bbox: [f64; 4],
    pub cds_bbox_nwse: [f64; 4],
    pub epoch_routes: Vec<WeatherEpochTierAssignment>,
    pub arco_epoch_count: usize,
    pub ecmwf_epoch_count: usize,
    pub cds_epoch_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arco_plan: Option<ArcoFetchPlan>,
    pub estimated_total_bytes: u64,
    pub cds_credential_configured: bool,
    pub warnings: Vec<String>,
    pub attribution: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurfaceAtmosphereInput {
    #[serde(default)]
    pub surface_pressure_hpa: Option<f64>,
    #[serde(default)]
    pub tcwv_kg_m2: Option<f64>,
    #[serde(default)]
    pub t2m_k: Option<f64>,
    #[serde(default)]
    pub surface_elevation_m: Option<f64>,
    #[serde(default)]
    pub high_elevation_m: Option<f64>,
    #[serde(default)]
    pub high_ztd_mm: Option<f64>,
    #[serde(default)]
    pub aoi_relief_m: Option<f64>,
    #[serde(default)]
    pub reference_ztd_mm: Option<f64>,
    #[serde(default)]
    pub pressure_levels: Option<Vec<PressureLevelSample>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherFetchSoundingRequest {
    #[serde(flatten)]
    pub sounding: AtmosphericSoundingRequest,
    #[serde(default)]
    pub pad_deg: Option<f64>,
    #[serde(default)]
    pub ecmwf_model: Option<EcmwfModel>,
    #[serde(default)]
    pub arco_era5t_stop_utc: Option<String>,
    #[serde(default)]
    pub surface_reference: Option<SurfaceAtmosphereInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherTropoMetrics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zhd_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zwd_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ztd_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub los_delay_est_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stratified: Option<StratifiedDelayAssessment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherEpochSoundingResult {
    pub epoch_utc: String,
    pub tier: WeatherProviderTier,
    pub provider_id: String,
    pub bytes_fetched: u64,
    pub estimated_chunk_bytes: u64,
    pub matched_variables: Vec<String>,
    pub missing_variables: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ecmwf_single_ranges: Vec<SingleFieldRangeRequest>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherFetchSoundingResponse {
    pub ok: bool,
    pub provider_tier: WeatherProviderTier,
    pub provider_id: String,
    /// Explicitly separates metadata probes from decoded atmospheric observations.
    pub plan_status: String,
    pub observations_decoded: bool,
    /// `"caller_surface_reference"` when tropo physics derive from caller inputs,
    /// or `"metadata_probe_only"` when only upstream store metadata was inspected.
    pub observation_source: String,
    pub bytes_fetched: u64,
    pub estimated_chunk_bytes: u64,
    pub epoch_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub epoch_results: Vec<WeatherEpochSoundingResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_time_start_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_time_stop_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_time_stop_era5t_utc: Option<String>,
    pub matched_variables: Vec<String>,
    pub missing_variables: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ecmwf_single_ranges: Vec<SingleFieldRangeRequest>,
    pub tropo: WeatherTropoMetrics,
    pub warnings: Vec<String>,
    pub attribution: String,
    pub retrieved_at_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherGacosSampleSpec {
    pub epoch_utc: String,
    /// Relative path inside the authorized workspace (no `..`, no leading `/`).
    pub gacos_ztd_rel_path: String,
    #[serde(default)]
    pub gacos_rsc_rel_path: Option<String>,
    #[serde(default)]
    pub latitude: Option<f64>,
    #[serde(default)]
    pub longitude: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherCrosscheckRequest {
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// Optional explicit workspace directory; authorized only when exact canonical
    /// match to a registered V2 workspace or materialized InSAR workspace.
    #[serde(default)]
    pub workspace_dir: Option<String>,
    pub gacos_samples: Vec<WeatherGacosSampleSpec>,
    #[serde(default)]
    pub era5_ztd_mm: Option<Vec<f64>>,
    #[serde(default)]
    pub era5_staged_rel_paths: Option<Vec<String>>,
    #[serde(default)]
    pub total_stack_epochs: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherCrosscheckEpochPair {
    pub epoch_utc: String,
    pub gacos_ztd_mm: f64,
    pub era5_ztd_mm: f64,
    pub diff_gacos_minus_era5_mm: f64,
    pub is_outlier: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherCrosscheckResponse {
    pub ok: bool,
    pub workspace_id: String,
    /// `"staged_verified"` or `"caller_supplied"`.
    pub era5_source: String,
    pub stats: GacosEra5CrossCheck,
    pub pairs: Vec<WeatherCrosscheckEpochPair>,
    pub outlier_epochs: Vec<String>,
    pub attribution: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_epochs: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_requested_epochs: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_lon: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WeatherListStagedEra5Request {
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub workspace_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StagedEra5Summary {
    pub rel_path: String,
    pub epoch_utc: String,
    pub provider: String,
    pub ztd_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zwd_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub los_delay_est_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherListStagedEra5Response {
    pub ok: bool,
    pub workspace_id: String,
    pub entries: Vec<StagedEra5Summary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gacos_rel_dir: Option<String>,
    pub gacos_dir_outside_workspace: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedPayloadFormat {
    #[default]
    Json,
    Grib2,
    Nc,
}

impl StagedPayloadFormat {
    const fn ext(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Grib2 => "grib2",
            Self::Nc => "nc",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherStageMintpyEra5Request {
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// Optional explicit workspace directory; authorized only when exact canonical
    /// match to a registered V2 workspace or materialized InSAR workspace.
    #[serde(default)]
    pub workspace_dir: Option<String>,
    /// Strict UTC token formatted as `YYYYMMDD_HH`.
    pub epoch_token_utc: String,
    #[serde(default)]
    pub payload_format: StagedPayloadFormat,
    /// Raw UTF-8 JSON payload when `payload_format == Json`.
    #[serde(default)]
    pub payload_json: Option<serde_json::Value>,
    /// Base64-encoded binary payload when `payload_format` is `Grib2` or `Nc`.
    #[serde(default)]
    pub payload_base64: Option<String>,
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub variables: Vec<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub ztd_mm: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeatherStageMintpyEra5Response {
    pub ok: bool,
    pub workspace_id: String,
    pub epoch_token_utc: String,
    pub saved_path: String,
    pub relative_path: String,
    pub sidecar_path: String,
    pub sidecar_relative_path: String,
    pub filename: String,
    pub bytes_written: u64,
    pub sha256: String,
    pub provider_id: String,
    pub attribution: String,
    pub staged_at_utc: String,
}

// ---------------------------------------------------------------------------
// Internal Helpers: Credential Status, HTTP Guardrails & ECMWF Run Planning
// ---------------------------------------------------------------------------

fn build_cds_cred_status(raw: String) -> WeatherCdsCredentialStatus {
    let source = match raw.as_str() {
        "keychain" | "env" | "rc_file" | "none" => raw,
        _ => "unavailable".to_owned(),
    };
    let configured = matches!(source.as_str(), "keychain" | "env" | "rc_file");
    WeatherCdsCredentialStatus {
        configured,
        source,
        keyring_service: CDS_API_KEYRING_SERVICE.to_owned(),
    }
}

fn production_weather_security_config(
    proxy_policy: ProxyPolicy,
    timeout_secs: u64,
) -> WeatherSecurityConfig {
    WeatherSecurityConfig {
        allow_loopback_http: false,
        timeout: Duration::from_secs(timeout_secs),
        proxy_policy,
        resolve_dns: true,
        ..WeatherSecurityConfig::default()
    }
}

fn fetch_url_with_guardrails(
    initial_url: &str,
    range_header: Option<&str>,
    max_bytes: usize,
    security_cfg: &WeatherSecurityConfig,
    budget: &mut TransferBudget,
) -> Result<(Vec<u8>, Url), WeatherError> {
    if let Some(range) = range_header {
        if !is_single_byte_range_header(range) {
            return Err(WeatherError::SecurityViolation(format!(
                "refusing non-single HTTP Range header '{range}'"
            )));
        }
    }

    let origin_url = Url::parse(initial_url.trim())
        .map_err(|err| WeatherError::SecurityViolation(format!("malformed weather URL: {err}")))?;
    let mut current_validated = validate_weather_url(origin_url.as_str(), security_cfg)?;

    for hop in 0..=MAX_REDIRECT_HOPS {
        let client = build_weather_hop_client(security_cfg, &current_validated, max_bytes)?;
        let mut req = client.get(current_validated.url.clone());
        if let Some(range) = range_header {
            req = req.header(reqwest::header::RANGE, range);
        }
        let resp = req
            .send()
            .map_err(|err| WeatherError::Transport(scrub_cds_text(&err.to_string(), None)))?;

        let status = resp.status();
        if status.is_redirection() {
            if hop >= MAX_REDIRECT_HOPS {
                return Err(WeatherError::SecurityViolation(format!(
                    "weather endpoint exceeded max redirect hops ({MAX_REDIRECT_HOPS})"
                )));
            }
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| WeatherError::HttpStatus {
                    status: status.as_u16(),
                    message: "redirect response missing Location header".to_owned(),
                })?;
            let next_url = current_validated.url.join(location).map_err(|err| {
                WeatherError::SecurityViolation(format!("malformed redirect target: {err}"))
            })?;
            current_validated = validate_weather_redirect(&origin_url, &next_url, security_cfg)?;
            continue;
        }

        if !status.is_success() {
            return Err(WeatherError::HttpStatus {
                status: status.as_u16(),
                message: format!(
                    "upstream {} returned HTTP {}",
                    current_validated.url.host_str().unwrap_or("unknown"),
                    status.as_u16()
                ),
            });
        }

        let body = read_weather_bounded_bytes(resp, max_bytes)?;
        budget.reserve(body.len() as u64)?;
        return Ok((body, current_validated.url));
    }

    Err(WeatherError::SecurityViolation(
        "exhausted redirect loop".to_owned(),
    ))
}

fn ecmwf_stream_and_product_type(model: EcmwfModel) -> (EcmwfStream, EcmwfProductType) {
    match model {
        EcmwfModel::AifsEns0p25 => (EcmwfStream::Enfo, EcmwfProductType::Cf),
        EcmwfModel::Ifs0p25 | EcmwfModel::Ifs0p1 | EcmwfModel::AifsSingle0p25 => {
            (EcmwfStream::Oper, EcmwfProductType::Fc)
        }
    }
}

fn snap_datetime_down_to_6h(dt: DateTime<Utc>) -> DateTime<Utc> {
    let snapped_hour = (dt.hour() / 6) * 6;
    dt.with_hour(snapped_hour)
        .and_then(|d| d.with_minute(0))
        .and_then(|d| d.with_second(0))
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(dt)
}

fn validate_physical_ztd_mm(ztd: f64, label: &str) -> Result<f64, ShellError> {
    if !ztd.is_finite() || ztd <= 0.0 || ztd > MAX_PHYSICAL_ZTD_MM {
        return Err(weather_err(
            "WEATHER_INVALID_REQUEST",
            format!("{label} must be finite and within (0, {MAX_PHYSICAL_ZTD_MM}] mm, got {ztd}"),
        ));
    }
    Ok(ztd)
}

fn snap_epoch_to_ecmwf_run(
    epoch: DateTime<Utc>,
    now: DateTime<Utc>,
    model: EcmwfModel,
) -> Result<EcmwfForecastRun, WeatherError> {
    let (stream, product_type) = ecmwf_stream_and_product_type(model);
    let step_cadence_h: i64 = match model {
        EcmwfModel::AifsSingle0p25 | EcmwfModel::AifsEns0p25 => 6,
        EcmwfModel::Ifs0p25 | EcmwfModel::Ifs0p1 => 3,
    };
    let cadence_secs = step_cadence_h * 3600;
    let (base_dt, step_hours) = if epoch > now {
        let base = snap_datetime_down_to_6h(now);
        let raw_secs = (epoch - base).num_seconds().max(0);
        let rounded_h = ((raw_secs + cadence_secs / 2) / cadence_secs) * step_cadence_h;
        if rounded_h > 360 {
            return Err(WeatherError::InvalidRequest(format!(
                "ECMWF forecast horizon {rounded_h}h exceeds maximum 360h lead time"
            )));
        }
        (base, rounded_h as u16)
    } else {
        let base = snap_datetime_down_to_6h(epoch);
        let diff_secs = (epoch - base).num_seconds().max(0);
        let rounded_h = ((diff_secs + cadence_secs / 2) / cadence_secs) * step_cadence_h;
        (base, rounded_h.min(360) as u16)
    };
    let run = EcmwfForecastRun {
        date_yyyymmdd: base_dt.format("%Y%m%d").to_string(),
        cycle_hour: base_dt.hour() as u8,
        step_hours,
        model,
        stream,
        product_type: Some(product_type),
    };
    run.validate()?;
    Ok(run)
}

fn required_ecmwf_splits(
    model: EcmwfModel,
    variables: &[AtmosphericVariable],
) -> Vec<EcmwfLevelSplit> {
    if !model.requires_level_split() {
        return vec![EcmwfLevelSplit::Combined];
    }
    let has_sfc = variables.iter().any(|v| !v.is_pressure_level());
    let has_pl = variables.iter().any(|v| v.is_pressure_level());
    let mut splits = Vec::new();
    if has_sfc {
        splits.push(EcmwfLevelSplit::Surface);
    }
    if has_pl {
        splits.push(EcmwfLevelSplit::PressureLevels);
    }
    if splits.is_empty() {
        splits.push(EcmwfLevelSplit::Surface);
    }
    splits
}

fn plan_ecmwf_files_for_epoch(
    epoch: DateTime<Utc>,
    now: DateTime<Utc>,
    model: EcmwfModel,
    variables: &[AtmosphericVariable],
) -> Result<Vec<EcmwfPlannedFile>, WeatherError> {
    let run = snap_epoch_to_ecmwf_run(epoch, now, model)?;
    let splits = required_ecmwf_splits(model, variables);
    let mut files = Vec::with_capacity(splits.len());
    for split in splits {
        let (grib_url, index_url) =
            build_grib_and_index_urls(&run, split, EcmwfMirror::EcmwfPortal)?;
        files.push(EcmwfPlannedFile {
            split,
            step_hours: run.step_hours,
            grib_url,
            index_url,
        });
    }
    Ok(files)
}

fn probe_arco_live_metadata(
    security_cfg: &WeatherSecurityConfig,
    metadata_url: &str,
) -> ArcoEra5LiveStatus {
    let mut budget = TransferBudget::new(MAX_METADATA_BYTES as u64);
    match fetch_url_with_guardrails(
        metadata_url,
        None,
        MAX_METADATA_BYTES,
        security_cfg,
        &mut budget,
    )
    .and_then(|(bytes, _)| parse_zarr_v2_consolidated_metadata(&bytes))
    {
        Ok(meta) => ArcoEra5LiveStatus {
            reachable: true,
            valid_time_start_utc: meta.valid_time_start.map(|dt| dt.to_rfc3339()),
            valid_time_stop_utc: meta.valid_time_stop.map(|dt| dt.to_rfc3339()),
            valid_time_stop_era5t_utc: meta.valid_time_stop_era5t.map(|dt| dt.to_rfc3339()),
            last_updated_utc: meta.last_updated.map(|dt| dt.to_rfc3339()),
            array_count: Some(meta.arrays.len()),
            error: None,
        },
        Err(err) => ArcoEra5LiveStatus {
            reachable: false,
            valid_time_start_utc: None,
            valid_time_stop_utc: None,
            valid_time_stop_era5t_utc: None,
            last_updated_utc: None,
            array_count: None,
            error: Some(scrub_weather_error(&err.to_string(), None)),
        },
    }
}

fn compute_tropo_metrics(
    latitude_deg: f64,
    incidence_angle_deg: Option<f64>,
    surface_ref: Option<&SurfaceAtmosphereInput>,
) -> Result<WeatherTropoMetrics, WeatherError> {
    let Some(sref) = surface_ref else {
        return Ok(WeatherTropoMetrics {
            zhd_mm: None,
            zwd_mm: None,
            ztd_mm: None,
            los_delay_est_mm: None,
            stratified: None,
        });
    };

    let (zhd_mm, zwd_mm, ztd_mm) = if let Some(levels) = sref.pressure_levels.as_deref() {
        let elev = sref.surface_elevation_m.unwrap_or(0.0);
        let profile = integrate_vertical_refractivity(levels, elev, latitude_deg)?;
        (
            Some(profile.zhd_mm),
            Some(profile.zwd_mm),
            Some(profile.ztd_mm),
        )
    } else {
        let elev = sref.surface_elevation_m.unwrap_or(0.0);
        let zhd = match sref.surface_pressure_hpa {
            Some(sp_hpa) => Some(saastamoinen_zhd_mm(sp_hpa, latitude_deg, elev)?),
            None => None,
        };
        let zwd = match (sref.tcwv_kg_m2, sref.t2m_k) {
            (Some(tcwv), Some(t2m)) => Some(fast_zwd_from_tcwv_mm(tcwv, t2m)?),
            _ => None,
        };
        let ztd = match (zhd, zwd) {
            (Some(h), Some(w)) => Some(h + w),
            _ => None,
        };
        (zhd, zwd, ztd)
    };

    let los_delay_est_mm = match (ztd_mm, sref.reference_ztd_mm, incidence_angle_deg) {
        (Some(z), Some(z_ref), Some(inc)) => Some(project_ztd_diff_to_los_mm(z, z_ref, inc)?),
        _ => None,
    };

    let stratified = match (
        ztd_mm,
        sref.surface_elevation_m,
        sref.high_ztd_mm,
        sref.high_elevation_m,
        sref.aoi_relief_m,
    ) {
        (Some(z_low), Some(e_low), Some(z_high), Some(e_high), Some(relief)) => Some(
            assess_stratified_delay(z_low, e_low, z_high, e_high, relief)?,
        ),
        _ => None,
    };

    Ok(WeatherTropoMetrics {
        zhd_mm,
        zwd_mm,
        ztd_mm,
        los_delay_est_mm,
        stratified,
    })
}

fn evaluate_arco_metadata_variables(
    meta: &ZarrStoreMetadata,
    variables: &[AtmosphericVariable],
) -> (Vec<String>, Vec<String>) {
    let mut matched = Vec::new();
    let mut missing = Vec::new();
    let mut seen = BTreeSet::new();
    for var in variables {
        let name = var.arco_era5_name().to_owned();
        if !seen.insert(name.clone()) {
            continue;
        }
        if meta.arrays.contains_key(&name) {
            matched.push(name);
        } else {
            missing.push(name);
        }
    }
    (matched, missing)
}

fn plan_ecmwf_ranges_for_split(
    grib_url: &str,
    records: &[insar_provider::weather::ecmwf_open_data::EcmwfIndexRecord],
    variables: &[AtmosphericVariable],
    split: EcmwfLevelSplit,
    pressure_levels_hpa: Option<&[u16]>,
) -> Result<Vec<SingleFieldRangeRequest>, WeatherError> {
    let mut ranges = Vec::new();
    if matches!(split, EcmwfLevelSplit::Combined | EcmwfLevelSplit::Surface) {
        let sfc_params: Vec<&str> = variables
            .iter()
            .filter(|v| !v.is_pressure_level())
            .map(|v| v.ecmwf_short_name())
            .collect();
        if !sfc_params.is_empty() {
            // Never pass pressure_levels_hpa when planning surface records!
            let sfc_ranges =
                plan_single_range_requests(grib_url, records, &sfc_params, Some("sfc"), None)?;
            ranges.extend(sfc_ranges);
        }
    }
    if matches!(
        split,
        EcmwfLevelSplit::Combined | EcmwfLevelSplit::PressureLevels
    ) {
        let pl_params: Vec<&str> = variables
            .iter()
            .filter(|v| v.is_pressure_level())
            .map(|v| v.ecmwf_short_name())
            .collect();
        if !pl_params.is_empty() {
            let pl_ranges = plan_single_range_requests(
                grib_url,
                records,
                &pl_params,
                Some("pl"),
                pressure_levels_hpa,
            )?;
            ranges.extend(pl_ranges);
        }
    }
    Ok(ranges)
}

fn fetch_insar_sounding_with_cds_status(
    request: &WeatherFetchSoundingRequest,
    security_cfg: &WeatherSecurityConfig,
    arco_metadata_url_override: Option<&str>,
    ecmwf_index_url_override: Option<(&str, &str)>,
    cds_status_fn: impl Fn() -> String,
) -> Result<WeatherFetchSoundingResponse, ShellError> {
    let (aoi, epochs) = request.sounding.validate().map_err(map_weather_error)?;
    let pad_deg = request.pad_deg.unwrap_or(DEFAULT_AOI_PAD_DEG);
    let now = Utc::now();
    let (center_lat, _center_lon) = aoi.centroid();
    let tropo = compute_tropo_metrics(
        center_lat,
        request.sounding.incidence_angle_deg,
        request.surface_reference.as_ref(),
    )
    .map_err(map_weather_error)?;

    let observation_source = if request.surface_reference.is_some() {
        "caller_surface_reference"
    } else {
        "metadata_probe_only"
    };

    let mut budget = TransferBudget::new(MAX_TOTAL_TRANSFER_BYTES);
    let mut warnings = Vec::new();
    let mut epoch_results = Vec::with_capacity(epochs.len());
    let mut all_ranges = Vec::new();
    let mut all_matched = BTreeSet::new();
    let mut all_missing = BTreeSet::new();
    let mut valid_time_start_utc = None;
    let mut valid_time_stop_utc = None;
    let mut valid_time_stop_era5t_utc = None;
    let mut cached_arco_meta: Option<ZarrStoreMetadata> = None;
    let mut total_estimated_chunk_bytes = 0_u64;
    let mut arco_epochs_for_plan = Vec::new();
    let retrieved_at_utc = now.to_rfc3339();
    let model = request.ecmwf_model.unwrap_or(EcmwfModel::Ifs0p25);
    let cutoff = match request.arco_era5t_stop_utc.as_deref() {
        Some(raw) => Some(AcquisitionEpoch::parse(raw).map_err(map_weather_error)?.utc),
        None => None,
    };

    // Pre-assign tiers across ALL requested epochs (never silently plan only epoch 0).
    let assignments: Vec<(AcquisitionEpoch, WeatherProviderTier)> = epochs
        .iter()
        .map(|ep| {
            let tier = select_provider_tier_for_epoch(
                ep.utc,
                now,
                cutoff,
                request.sounding.preferred_tier,
            );
            if matches!(tier, WeatherProviderTier::ArcoEra5) {
                arco_epochs_for_plan.push(ep.utc.to_rfc3339());
            }
            (*ep, tier)
        })
        .collect();

    if !arco_epochs_for_plan.is_empty() {
        let mut sub_req = request.sounding.clone();
        sub_req.acquisition_epochs_utc = arco_epochs_for_plan;
        let plan = plan_arco_era5_fetch(&sub_req, pad_deg).map_err(map_weather_error)?;
        total_estimated_chunk_bytes =
            total_estimated_chunk_bytes.saturating_add(plan.estimated_total_bytes);
        let meta_url = arco_metadata_url_override.unwrap_or(plan.metadata_url.as_str());
        let (meta_bytes, _) = fetch_url_with_guardrails(
            meta_url,
            None,
            MAX_METADATA_BYTES,
            security_cfg,
            &mut budget,
        )
        .map_err(map_weather_error)?;
        let meta = parse_zarr_v2_consolidated_metadata(&meta_bytes).map_err(map_weather_error)?;
        valid_time_start_utc = meta.valid_time_start.map(|dt| dt.to_rfc3339());
        valid_time_stop_utc = meta.valid_time_stop.map(|dt| dt.to_rfc3339());
        valid_time_stop_era5t_utc = meta.valid_time_stop_era5t.map(|dt| dt.to_rfc3339());
        cached_arco_meta = Some(meta);
    }

    let mut primary_tier = WeatherProviderTier::ArcoEra5;
    let mut primary_provider_id = "arco_era5";
    for (idx, (ep, tier)) in assignments.iter().enumerate() {
        if idx == 0 {
            primary_tier = *tier;
            primary_provider_id = match tier {
                WeatherProviderTier::ArcoEra5 => "arco_era5",
                WeatherProviderTier::EcmwfOpenData => "ecmwf_open_data",
                WeatherProviderTier::CdsApiV2 => "cds_api_v2",
            };
        }
        let mut ep_warnings = Vec::new();
        match tier {
            WeatherProviderTier::ArcoEra5 => {
                let Some(meta) = cached_arco_meta.as_ref() else {
                    return Err(weather_err(
                        "WEATHER_METADATA_ERROR",
                        "ARCO-ERA5 metadata cache missing",
                    ));
                };
                let (matched, missing) =
                    evaluate_arco_metadata_variables(meta, &request.sounding.variables);
                if !missing.is_empty() {
                    ep_warnings.push(format!(
                        "requested ARCO-ERA5 arrays missing in metadata: {}",
                        missing.join(", ")
                    ));
                }
                if let Some(stop) = meta.valid_time_stop_era5t.or(meta.valid_time_stop) {
                    if ep.utc > stop {
                        ep_warnings.push(format!(
                            "epoch {} exceeds ARCO-ERA5 metadata coverage stop {}; prefer ECMWF Open Data",
                            ep.utc.to_rfc3339(),
                            stop.to_rfc3339()
                        ));
                    }
                }
                all_matched.extend(matched.iter().cloned());
                all_missing.extend(missing.iter().cloned());
                warnings.extend(ep_warnings.iter().cloned());
                epoch_results.push(WeatherEpochSoundingResult {
                    epoch_utc: ep.utc.to_rfc3339(),
                    tier: *tier,
                    provider_id: "arco_era5".to_owned(),
                    bytes_fetched: if idx == 0 { budget.used_bytes() } else { 0 },
                    estimated_chunk_bytes: 0,
                    matched_variables: matched,
                    missing_variables: missing,
                    ecmwf_single_ranges: Vec::new(),
                    warnings: ep_warnings,
                });
            }
            WeatherProviderTier::EcmwfOpenData => {
                let planned_files = match ecmwf_index_url_override {
                    Some((g, i)) => vec![EcmwfPlannedFile {
                        split: EcmwfLevelSplit::Combined,
                        step_hours: 0,
                        grib_url: g.to_owned(),
                        index_url: i.to_owned(),
                    }],
                    None => {
                        plan_ecmwf_files_for_epoch(ep.utc, now, model, &request.sounding.variables)
                            .map_err(map_weather_error)?
                    }
                };
                let mut ep_ranges = Vec::new();
                let mut ep_bytes_before = budget.used_bytes();
                let mut ep_est_bytes = 0_u64;
                for file in &planned_files {
                    let (idx_bytes, _) = fetch_url_with_guardrails(
                        &file.index_url,
                        None,
                        MAX_INDEX_BYTES,
                        security_cfg,
                        &mut budget,
                    )
                    .map_err(map_weather_error)?;
                    let idx_text = std::str::from_utf8(&idx_bytes).map_err(|_| {
                        weather_err("WEATHER_METADATA_ERROR", "ECMWF .index is not valid UTF-8")
                    })?;
                    let records = parse_index_jsonl(idx_text).map_err(map_weather_error)?;
                    let ranges = plan_ecmwf_ranges_for_split(
                        &file.grib_url,
                        &records,
                        &request.sounding.variables,
                        file.split,
                        request.sounding.pressure_levels_hpa.as_deref(),
                    )
                    .map_err(map_weather_error)?;
                    for r in &ranges {
                        ep_est_bytes = ep_est_bytes.saturating_add(r.length);
                    }
                    ep_ranges.extend(ranges);
                }
                let ep_bytes_fetched = budget.used_bytes().saturating_sub(ep_bytes_before);
                let _ = ep_bytes_before;
                ep_bytes_before = ep_bytes_fetched;
                total_estimated_chunk_bytes =
                    total_estimated_chunk_bytes.saturating_add(ep_est_bytes);

                let matched_set: BTreeSet<String> =
                    ep_ranges.iter().map(|r| r.param.clone()).collect();
                let mut matched = Vec::new();
                let mut missing = Vec::new();
                let mut seen = BTreeSet::new();
                for v in &request.sounding.variables {
                    let s = v.ecmwf_short_name().to_owned();
                    if !seen.insert(s.clone()) {
                        continue;
                    }
                    if matched_set.contains(&s) {
                        matched.push(s);
                    } else {
                        missing.push(s);
                    }
                }
                if request
                    .sounding
                    .variables
                    .contains(&AtmosphericVariable::ZPl)
                {
                    ep_warnings.push(
                        "ECMWF Open Data geopotential height 'gh' is in gpm; convert via geopotential_from_gpm before refractivity integration"
                            .to_owned(),
                    );
                }
                all_matched.extend(matched.iter().cloned());
                all_missing.extend(missing.iter().cloned());
                all_ranges.extend(ep_ranges.iter().cloned());
                warnings.extend(ep_warnings.iter().cloned());
                epoch_results.push(WeatherEpochSoundingResult {
                    epoch_utc: ep.utc.to_rfc3339(),
                    tier: *tier,
                    provider_id: "ecmwf_open_data".to_owned(),
                    bytes_fetched: ep_bytes_before,
                    estimated_chunk_bytes: ep_est_bytes,
                    matched_variables: matched,
                    missing_variables: missing,
                    ecmwf_single_ranges: ep_ranges,
                    warnings: ep_warnings,
                });
            }
            WeatherProviderTier::CdsApiV2 => {
                let status = build_cds_cred_status(cds_status_fn());
                if !status.configured {
                    return Err(weather_err(
                        "WEATHER_CDS_CREDENTIALS_MISSING",
                        format!(
                            "Copernicus CDS API v2 credentials are not configured (source: {}). Configure a key or use Tier 1A ARCO-ERA5 / Tier 1B ECMWF Open Data. {}",
                            status.source, CDS_V2_ATTRIBUTION
                        ),
                    ));
                }
                return Err(weather_err(
                    "WEATHER_CDS_ASYNC_UNSUPPORTED",
                    "CDS API v2 async job execution is opt-in and not executed synchronously in weather_fetch_insar_sounding; use ARCO-ERA5 or ECMWF Open Data for zero-auth instant access",
                ));
            }
        }
    }

    if tropo.ztd_mm.is_none() {
        warnings.push(
            "metadata probe only: gridded Blosc/GRIB2 atmospheric fields were not decoded in-process; provide surface_reference for tropo physics or stage external decoded payloads"
                .to_owned(),
        );
    }

    let attribution = if assignments
        .iter()
        .all(|(_, t)| matches!(t, WeatherProviderTier::EcmwfOpenData))
    {
        ECMWF_OPEN_DATA_ATTRIBUTION
    } else if assignments
        .iter()
        .all(|(_, t)| matches!(t, WeatherProviderTier::CdsApiV2))
    {
        CDS_V2_ATTRIBUTION
    } else {
        ARCO_ERA5_ATTRIBUTION
    };

    Ok(WeatherFetchSoundingResponse {
        ok: true,
        provider_tier: primary_tier,
        provider_id: primary_provider_id.to_owned(),
        plan_status: "metadata_probe_ok".to_owned(),
        observations_decoded: false,
        observation_source: observation_source.to_owned(),
        bytes_fetched: budget.used_bytes(),
        estimated_chunk_bytes: total_estimated_chunk_bytes,
        epoch_count: epochs.len(),
        epoch_results,
        valid_time_start_utc,
        valid_time_stop_utc,
        valid_time_stop_era5t_utc,
        matched_variables: all_matched.into_iter().collect(),
        missing_variables: all_missing.into_iter().collect(),
        ecmwf_single_ranges: all_ranges,
        tropo,
        warnings,
        attribution: attribution.to_owned(),
        retrieved_at_utc,
    })
}

// ---------------------------------------------------------------------------
// Workspace Confinement, Symlink/Reparse Checks & Atomic No-Clobber Staging
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn is_macos_system_root_alias(prefix: &Path) -> bool {
    let expected = match prefix.to_str() {
        Some("/var") => "private/var",
        Some("/tmp") => "private/tmp",
        Some("/etc") => "private/etc",
        _ => return false,
    };
    fs::read_link(prefix)
        .ok()
        .is_some_and(|target| target == Path::new(expected))
}

fn verify_ancestors_non_symlink(path: &Path) -> Result<(), ShellError> {
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component.as_os_str());
        let Ok(meta) = fs::symlink_metadata(&prefix) else {
            continue;
        };
        if is_symlink_or_reparse_point(&meta) {
            #[cfg(target_os = "macos")]
            if is_macos_system_root_alias(&prefix) {
                continue;
            }
            return Err(weather_err(
                "WEATHER_SYMLINK_REJECTED",
                "path contains a symlink or reparse-point ancestor",
            ));
        }
    }
    Ok(())
}

fn canonicalize_confined_workspace_root(workspace_root: &Path) -> Result<PathBuf, ShellError> {
    let raw = workspace_root.to_string_lossy();
    if raw.is_empty()
        || raw.len() > 1024
        || raw.chars().any(char::is_control)
        || !workspace_root.is_absolute()
        || workspace_root
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(weather_err(
            "WEATHER_WORKSPACE_INVALID",
            "workspace root must be an absolute path without '.' or '..' segments",
        ));
    }
    if crate::local_file_actions::sensitive_reason(workspace_root) {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "workspace root targets a sensitive location",
        ));
    }
    verify_ancestors_non_symlink(workspace_root)?;
    let canon = fs::canonicalize(workspace_root).map_err(|err| {
        weather_err(
            "WEATHER_WORKSPACE_INVALID",
            format!("failed to resolve workspace root: {err}"),
        )
    })?;
    if crate::local_file_actions::sensitive_reason(&canon) {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "canonical workspace root targets a sensitive location",
        ));
    }
    Ok(canon)
}

fn ensure_default_workspace_dir_exists(workspace_root: &Path) -> Result<PathBuf, ShellError> {
    if !workspace_root.exists() {
        verify_ancestors_non_symlink(workspace_root)?;
        fs::create_dir_all(workspace_root).map_err(|err| {
            weather_err(
                "WEATHER_WORKSPACE_INVALID",
                format!("failed to initialize authorized workspace directory: {err}"),
            )
        })?;
    }
    canonicalize_confined_workspace_root(workspace_root)
}

fn resolve_confined_relative_file(
    workspace_root_canon: &Path,
    rel: &str,
) -> Result<PathBuf, ShellError> {
    let trimmed = rel.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(|c| c.is_control() || c == '\0')
    {
        return Err(weather_err(
            "WEATHER_PATH_INVALID",
            format!("path must be a safe workspace-relative path: '{rel}'"),
        ));
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        return Err(weather_err(
            "WEATHER_PATH_INVALID",
            "absolute paths are forbidden inside workspace-relative parameters",
        ));
    }
    let mut cursor = workspace_root_canon.to_path_buf();
    let mut component_count = 0usize;
    for comp in rel_path.components() {
        match comp {
            Component::Normal(seg) => {
                component_count += 1;
                cursor.push(seg);
                let meta = fs::symlink_metadata(&cursor).map_err(|err| {
                    weather_err(
                        "WEATHER_FILE_NOT_FOUND",
                        format!("workspace file segment unavailable: {err}"),
                    )
                })?;
                if is_symlink_or_reparse_point(&meta) {
                    return Err(weather_err(
                        "WEATHER_SYMLINK_REJECTED",
                        "workspace-relative path must not traverse or target a symlink",
                    ));
                }
            }
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(weather_err(
                    "WEATHER_PATH_INVALID",
                    "workspace-relative path must not contain traversal or prefix segments",
                ));
            }
        }
    }
    if component_count == 0 {
        return Err(weather_err(
            "WEATHER_PATH_INVALID",
            "workspace-relative path must not be empty",
        ));
    }
    let meta = fs::symlink_metadata(&cursor).map_err(|err| {
        weather_err(
            "WEATHER_FILE_NOT_FOUND",
            format!("workspace file unavailable: {err}"),
        )
    })?;
    if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "workspace path must resolve to a regular non-symlink file",
        ));
    }
    let canon = fs::canonicalize(&cursor).map_err(|err| {
        weather_err(
            "WEATHER_PATH_INVALID",
            format!("failed to canonicalize workspace file: {err}"),
        )
    })?;
    if !canon.starts_with(workspace_root_canon)
        || crate::local_file_actions::sensitive_reason(&canon)
    {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "resolved file escapes authorized workspace root",
        ));
    }
    Ok(canon)
}

fn ensure_confined_weather_era5_dir(
    workspace_root: &Path,
) -> Result<(PathBuf, PathBuf), ShellError> {
    let root_canon = ensure_default_workspace_dir_exists(workspace_root)?;
    let mut cursor = root_canon.clone();
    for seg in WEATHER_DIR_SEGMENTS {
        cursor.push(seg);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if is_symlink_or_reparse_point(&meta) || !meta.is_dir() {
                    return Err(weather_err(
                        "WEATHER_SYMLINK_REJECTED",
                        format!(
                            "weather staging segment '{seg}' must be a real non-symlink directory"
                        ),
                    ));
                }
            }
            Err(_) => {
                fs::create_dir(&cursor).map_err(|err| {
                    weather_err(
                        "WEATHER_IO_ERROR",
                        format!("failed to create weather staging directory '{seg}': {err}"),
                    )
                })?;
            }
        }
    }
    let dest_canon = fs::canonicalize(&cursor).map_err(|err| {
        weather_err(
            "WEATHER_IO_ERROR",
            format!("failed to canonicalize weather staging directory: {err}"),
        )
    })?;
    if !dest_canon.starts_with(&root_canon)
        || crate::local_file_actions::sensitive_reason(&dest_canon)
    {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "weather staging directory escapes workspace root",
        ));
    }
    Ok((root_canon, dest_canon))
}

/// Validates a strict `YYYYMMDD_HH` UTC filename token (11 ASCII chars).
pub(crate) fn validate_epoch_token_utc(raw: &str) -> Result<String, ShellError> {
    let token = raw.trim();
    let bytes = token.as_bytes();
    if bytes.len() != 11
        || bytes[8] != b'_'
        || !bytes[..8].iter().all(u8::is_ascii_digit)
        || !bytes[9..11].iter().all(u8::is_ascii_digit)
    {
        return Err(weather_err(
            "WEATHER_INVALID_EPOCH_TOKEN",
            format!("epoch_token_utc must match strict YYYYMMDD_HH format, got '{raw}'"),
        ));
    }
    let date_part = &token[..8];
    if NaiveDate::parse_from_str(date_part, "%Y%m%d").is_err() {
        return Err(weather_err(
            "WEATHER_INVALID_EPOCH_TOKEN",
            format!("invalid calendar date in epoch_token_utc '{raw}'"),
        ));
    }
    let hour: u8 = token[9..11].parse().map_err(|_| {
        weather_err(
            "WEATHER_INVALID_EPOCH_TOKEN",
            format!("invalid hour in epoch_token_utc '{raw}'"),
        )
    })?;
    if hour > 23 {
        return Err(weather_err(
            "WEATHER_INVALID_EPOCH_TOKEN",
            format!("hour in epoch_token_utc must be 00..=23, got '{raw}'"),
        ));
    }
    Ok(token.to_owned())
}

fn epoch_token_to_rfc3339(token: &str) -> Result<String, ShellError> {
    let naive =
        NaiveDateTime::parse_from_str(&format!("{token}0000"), "%Y%m%d_%H%M%S").map_err(|_| {
            weather_err(
                "WEATHER_INVALID_EPOCH_TOKEN",
                "failed to format epoch_token_utc as UTC timestamp",
            )
        })?;
    Ok(naive.and_utc().to_rfc3339())
}

fn open_create_new_nofollow(path: &Path) -> io::Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn open_read_nofollow(path: &Path) -> Result<fs::File, ShellError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        weather_err(
            "WEATHER_FILE_NOT_FOUND",
            format!("failed to stat file: {err}"),
        )
    })?;
    if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "refusing to read symlink or non-regular file",
        ));
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
        .map_err(|err| weather_err("WEATHER_IO_ERROR", format!("failed to open file: {err}")))
}

struct StagingFileGuard {
    path: Option<PathBuf>,
    #[cfg(unix)]
    identity: Option<(u64, u64)>,
}

impl StagingFileGuard {
    fn new(path: PathBuf, file: &fs::File) -> Self {
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            file.metadata().ok().map(|m| (m.dev(), m.ino()))
        };
        #[cfg(not(unix))]
        let _ = file;
        Self {
            path: Some(path),
            #[cfg(unix)]
            identity,
        }
    }

    fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

impl Drop for StagingFileGuard {
    fn drop(&mut self) {
        let Some(ref p) = self.path else {
            return;
        };
        let Ok(meta) = fs::symlink_metadata(p) else {
            return;
        };
        if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Some((dev, ino)) = self.identity {
                if meta.dev() != dev || meta.ino() != ino {
                    return;
                }
            } else {
                return;
            }
        }
        let _ = fs::remove_file(p);
    }
}

fn write_exact_file_atomic_no_clobber(
    dest_dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<PathBuf, ShellError> {
    let target_path = dest_dir.join(filename);
    if fs::symlink_metadata(&target_path).is_ok() {
        return Err(weather_err(
            "WEATHER_FILE_EXISTS",
            format!("destination '{filename}' already exists; refusing to overwrite"),
        ));
    }
    let seq = STAGING_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let partial_path = dest_dir.join(format!(".{filename}.{}.{seq}.partial", std::process::id()));
    let mut file = open_create_new_nofollow(&partial_path).map_err(|err| {
        weather_err(
            "WEATHER_IO_ERROR",
            format!("failed to create staging file: {err}"),
        )
    })?;
    let guard = StagingFileGuard::new(partial_path, &file);
    file.write_all(bytes).map_err(|err| {
        weather_err(
            "WEATHER_IO_ERROR",
            format!("failed to write staging file: {err}"),
        )
    })?;
    file.sync_all().map_err(|err| {
        weather_err(
            "WEATHER_IO_ERROR",
            format!("failed to sync staging file: {err}"),
        )
    })?;
    drop(file);

    let Some(staging_path) = guard.path() else {
        return Err(weather_err("WEATHER_IO_ERROR", "missing staging path"));
    };

    // Atomic publish via hard_link (POSIX / NTFS) — never writes partial bytes
    // directly to the final filename and never overwrites an existing target.
    match fs::hard_link(staging_path, &target_path) {
        Ok(()) => Ok(target_path),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(weather_err(
            "WEATHER_FILE_EXISTS",
            format!("destination '{filename}' already exists; refusing to overwrite"),
        )),
        Err(err) => Err(weather_err(
            "WEATHER_IO_ERROR",
            format!("failed to atomically publish staged file '{filename}': {err}"),
        )),
    }
}

fn validate_binary_magic_bytes(
    format: StagedPayloadFormat,
    bytes: &[u8],
) -> Result<(), ShellError> {
    match format {
        StagedPayloadFormat::Json => Ok(()),
        StagedPayloadFormat::Grib2 => {
            if bytes.len() >= 8 && &bytes[..4] == b"GRIB" {
                Ok(())
            } else {
                Err(weather_err(
                    "WEATHER_INVALID_PAYLOAD",
                    "GRIB2 staged payload failed magic-byte validation (expected 'GRIB' header)",
                ))
            }
        }
        StagedPayloadFormat::Nc => {
            let is_cdf = bytes.len() >= 4
                && (&bytes[..4] == b"CDF\x01"
                    || &bytes[..4] == b"CDF\x02"
                    || &bytes[..4] == b"CDF\x05");
            let is_hdf5 = bytes.len() >= 8 && &bytes[..8] == b"\x89HDF\r\n\x1a\n";
            if is_cdf || is_hdf5 {
                Ok(())
            } else {
                Err(weather_err(
                    "WEATHER_INVALID_PAYLOAD",
                    "NetCDF staged payload failed magic-byte validation (expected CDF or HDF5 header)",
                ))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Offline GACOS .ztd / .ztd.rsc Windowed Reader
// ---------------------------------------------------------------------------

struct GacosRscMeta {
    width: usize,
    height: usize,
    x_first: f64,
    y_first: f64,
    x_step: f64,
    y_step: f64,
    z_offset: f64,
    z_scale: f64,
}

fn parse_gacos_rsc_text(text: &str) -> Result<GacosRscMeta, ShellError> {
    let header = insar_provider::gacos_artifact::parse_gacos_binary_header(text.as_bytes())
        .map_err(|err| {
            weather_err(
                "WEATHER_GACOS_PARSE",
                format!("invalid GACOS .ztd.rsc header: {err}"),
            )
        })?;

    let mut z_offset: f64 = 0.0;
    let mut z_scale: f64 = 1.0;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, val)) = trimmed
            .split_once('=')
            .map(|(k, v)| (k.trim(), v.trim()))
            .or_else(|| {
                let mut parts = trimmed.split_whitespace();
                Some((parts.next()?, parts.next()?))
            })
        else {
            continue;
        };
        match key.to_ascii_uppercase().as_str() {
            "Z_OFFSET" => {
                z_offset = val.parse::<f64>().map_err(|_| {
                    weather_err("WEATHER_GACOS_PARSE", "invalid Z_OFFSET in .ztd.rsc")
                })?;
            }
            "Z_SCALE" => {
                z_scale = val.parse::<f64>().map_err(|_| {
                    weather_err("WEATHER_GACOS_PARSE", "invalid Z_SCALE in .ztd.rsc")
                })?;
            }
            "DATA_TYPE" | "FILE_TYPE" => {
                let upper = val.to_ascii_uppercase();
                if !matches!(upper.as_str(), "FLOAT" | "FLOAT32" | "REAL*4" | "F32") {
                    return Err(weather_err(
                        "WEATHER_GACOS_PARSE",
                        format!("unsupported GACOS binary DATA_TYPE '{val}' (expected float32)"),
                    ));
                }
            }
            _ => {}
        }
    }

    if !(z_offset.is_finite() && z_scale.is_finite()) || z_scale <= 0.0 {
        return Err(weather_err(
            "WEATHER_GACOS_PARSE",
            "GACOS Z_OFFSET/Z_SCALE must be finite with positive Z_SCALE",
        ));
    }
    let width = usize::try_from(header.width).map_err(|_| {
        weather_err(
            "WEATHER_GACOS_PARSE",
            "GACOS WIDTH exceeds platform addressable size",
        )
    })?;
    let height = usize::try_from(header.file_length).map_err(|_| {
        weather_err(
            "WEATHER_GACOS_PARSE",
            "GACOS FILE_LENGTH exceeds platform addressable size",
        )
    })?;
    Ok(GacosRscMeta {
        width,
        height,
        x_first: header.x_first,
        y_first: header.y_first,
        x_step: header.x_step,
        y_step: header.y_step,
        z_offset,
        z_scale,
    })
}

fn read_bounded_file_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, ShellError> {
    let mut unused = u64::MAX;
    read_bounded_file_bytes_with_budget(path, max_bytes, &mut unused)
}

fn read_bounded_file_bytes_with_budget(
    path: &Path,
    max_bytes: u64,
    aggregate_bytes_remaining: &mut u64,
) -> Result<Vec<u8>, ShellError> {
    let file = open_read_nofollow(path)?;
    let meta = file.metadata().map_err(|err| {
        weather_err(
            "WEATHER_IO_ERROR",
            format!("failed to stat open file: {err}"),
        )
    })?;
    if !meta.is_file() {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "open file handle is not a regular file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            format!("file exceeds limit of {max_bytes} bytes"),
        ));
    }
    if meta.len() > *aggregate_bytes_remaining {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            "aggregate read byte budget exceeded",
        ));
    }
    let cap = max_bytes.min(*aggregate_bytes_remaining);
    let mut out = Vec::new();
    let read_res = file.take(cap.saturating_add(1)).read_to_end(&mut out);
    let read_len = out.len() as u64;
    *aggregate_bytes_remaining = aggregate_bytes_remaining.saturating_sub(read_len);
    read_res
        .map_err(|err| weather_err("WEATHER_IO_ERROR", format!("failed to read file: {err}")))?;
    if read_len > max_bytes {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            format!("file read exceeded limit of {max_bytes} bytes"),
        ));
    }
    if read_len > cap {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            "aggregate read byte budget exceeded",
        ));
    }
    Ok(out)
}

fn decode_gacos_ztd_mm(raw_f32: f32, meta: &GacosRscMeta) -> Option<f64> {
    let raw = f64::from(raw_f32);
    // Reject non-finite or raw negative/zero NoData sentinels BEFORE applying Z_OFFSET.
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let meters = raw * meta.z_scale + meta.z_offset;
    if !meters.is_finite()
        || meters <= GACOS_MIN_PHYSICAL_ZTD_M
        || meters >= GACOS_MAX_PHYSICAL_ZTD_M
    {
        return None;
    }
    Some(meters * 1000.0)
}

fn stream_gacos_mean_ztd_mm<R: Read>(
    reader: &mut R,
    expected_bytes: u64,
    meta: &GacosRscMeta,
) -> Result<f64, ShellError> {
    let mut buf = vec![0_u8; GACOS_STREAM_CHUNK_BYTES];
    let mut carry = 0usize;
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    let mut total_read = 0_u64;
    loop {
        let n = reader.read(&mut buf[carry..]).map_err(|err| {
            weather_err(
                "WEATHER_IO_ERROR",
                format!("failed to stream GACOS .ztd: {err}"),
            )
        })?;
        if n == 0 {
            if carry != 0 {
                return Err(weather_err(
                    "WEATHER_GACOS_PARSE",
                    "GACOS .ztd stream misaligned on float32 boundary",
                ));
            }
            break;
        }
        let valid_len = carry + n;
        total_read = total_read.saturating_add(n as u64);
        let (chunks, rem) = buf[..valid_len].as_chunks::<4>();
        for &px in chunks {
            if let Some(ztd_mm) = decode_gacos_ztd_mm(f32::from_le_bytes(px), meta) {
                sum += ztd_mm;
                count += 1;
            }
        }
        carry = rem.len();
        if carry > 0 {
            buf.copy_within(valid_len - carry..valid_len, 0);
        }
    }
    if total_read != expected_bytes {
        return Err(weather_err(
            "WEATHER_GACOS_PARSE",
            "GACOS .ztd read byte count mismatch",
        ));
    }
    if count == 0 {
        return Err(weather_err(
            "WEATHER_GACOS_NODATA",
            "GACOS .ztd grid contains no valid finite physical samples",
        ));
    }
    Ok(sum / (count as f64))
}

fn read_gacos_sample_ztd_mm(
    workspace_root_canon: &Path,
    spec: &WeatherGacosSampleSpec,
    expected_epoch_utc: DateTime<Utc>,
    aggregate_mean_bytes_remaining: &mut u64,
) -> Result<(PathBuf, f64), ShellError> {
    // Reject partial coordinates instead of silently falling back to whole-grid mean.
    match (spec.latitude, spec.longitude) {
        (Some(_), None) | (None, Some(_)) => {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                "GACOS sampling requires both latitude and longitude, or neither",
            ));
        }
        _ => {}
    }

    let ztd_path = resolve_confined_relative_file(workspace_root_canon, &spec.gacos_ztd_rel_path)?;
    let ztd_fname = ztd_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            weather_err(
                "WEATHER_INVALID_PAYLOAD",
                "GACOS .ztd filename is not valid UTF-8",
            )
        })?;
    let Some(ztd_date_tok) = ztd_fname.strip_suffix(".ztd") else {
        return Err(weather_err(
            "WEATHER_INVALID_PAYLOAD",
            "GACOS ZTD file must use canonical YYYYMMDD.ztd filename",
        ));
    };
    if ztd_date_tok.len() != 8 || !ztd_date_tok.bytes().all(|b| b.is_ascii_digit()) {
        return Err(weather_err(
            "WEATHER_INVALID_PAYLOAD",
            "GACOS ZTD filename must use canonical YYYYMMDD.ztd format",
        ));
    }
    let expected_date_tok = expected_epoch_utc.format("%Y%m%d").to_string();
    if ztd_date_tok != expected_date_tok {
        return Err(weather_err(
            "WEATHER_EPOCH_MISMATCH",
            format!(
                "GACOS file '{ztd_fname}' calendar date does not match epoch_utc date '{expected_date_tok}'"
            ),
        ));
    }

    let expected_rsc_path = ztd_path.with_file_name(format!("{ztd_fname}.rsc"));
    let rsc_rel = spec
        .gacos_rsc_rel_path
        .clone()
        .unwrap_or_else(|| format!("{}.rsc", spec.gacos_ztd_rel_path.trim()));
    let rsc_path = resolve_confined_relative_file(workspace_root_canon, &rsc_rel)?;
    if rsc_path != expected_rsc_path {
        return Err(weather_err(
            "WEATHER_INVALID_PAYLOAD",
            format!("explicit gacos_rsc_rel_path must match sibling '{ztd_fname}.rsc'"),
        ));
    }

    let rsc_bytes = read_bounded_file_bytes_with_budget(
        &rsc_path,
        MAX_GACOS_RSC_BYTES,
        aggregate_mean_bytes_remaining,
    )?;
    let rsc_text = std::str::from_utf8(&rsc_bytes)
        .map_err(|_| weather_err("WEATHER_GACOS_PARSE", "GACOS .ztd.rsc is not valid UTF-8"))?;
    let meta = parse_gacos_rsc_text(rsc_text)?;

    let expected_bytes = (meta.width as u64)
        .checked_mul(meta.height as u64)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| weather_err("WEATHER_GACOS_PARSE", "GACOS grid byte size overflow"))?;
    if expected_bytes > MAX_GACOS_ZTD_BYTES {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            format!(
                "GACOS .ztd expected size {expected_bytes} exceeds {MAX_GACOS_ZTD_BYTES} bytes"
            ),
        ));
    }

    let mut file = open_read_nofollow(&ztd_path)?;
    let file_meta = file.metadata().map_err(|err| {
        weather_err(
            "WEATHER_IO_ERROR",
            format!("failed to stat GACOS .ztd: {err}"),
        )
    })?;
    if file_meta.len() != expected_bytes {
        return Err(weather_err(
            "WEATHER_GACOS_PARSE",
            format!(
                "GACOS .ztd byte size mismatch: expected {expected_bytes}, got {}",
                file_meta.len()
            ),
        ));
    }

    let ztd_mm = if let (Some(lat), Some(lon)) = (spec.latitude, spec.longitude) {
        if !(lat.is_finite()
            && lon.is_finite()
            && (-90.0..=90.0).contains(&lat)
            && (-180.0..=180.0).contains(&lon))
        {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                "GACOS sampling coordinates must be finite valid WGS84 degrees",
            ));
        }
        // Check direct longitude and +/-360 wrapped equivalents for [0, 360) grids.
        let mut col_opt = None;
        for lon_cand in [lon, lon + 360.0, lon - 360.0] {
            let col = ((lon_cand - meta.x_first) / meta.x_step).round() as isize;
            if col >= 0 && (col as usize) < meta.width {
                col_opt = Some(col as usize);
                break;
            }
        }
        let row = ((lat - meta.y_first) / meta.y_step).round() as isize;
        let (Some(col), true) = (col_opt, row >= 0 && (row as usize) < meta.height) else {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                format!("coordinate ({lat}, {lon}) falls outside GACOS grid bounds"),
            ));
        };
        let offset = (((row as usize) * meta.width + col) as u64) * 4;
        file.seek(SeekFrom::Start(offset)).map_err(|err| {
            weather_err(
                "WEATHER_IO_ERROR",
                format!("failed to seek GACOS .ztd: {err}"),
            )
        })?;
        if 4 > *aggregate_mean_bytes_remaining {
            return Err(weather_err(
                "WEATHER_QUOTA_EXCEEDED",
                format!("aggregate GACOS read exceeds {MAX_GACOS_AGGREGATE_BYTES} byte budget"),
            ));
        }
        *aggregate_mean_bytes_remaining = aggregate_mean_bytes_remaining.saturating_sub(4);
        let mut buf = [0_u8; 4];
        file.read_exact(&mut buf).map_err(|err| {
            weather_err(
                "WEATHER_IO_ERROR",
                format!("failed to read GACOS pixel: {err}"),
            )
        })?;
        let raw_f32 = f32::from_le_bytes(buf);
        decode_gacos_ztd_mm(raw_f32, &meta).ok_or_else(|| {
            weather_err(
                "WEATHER_GACOS_NODATA",
                format!("GACOS pixel at ({lat}, {lon}) is NoData or unphysical"),
            )
        })?
    } else {
        if expected_bytes > *aggregate_mean_bytes_remaining {
            return Err(weather_err(
                "WEATHER_QUOTA_EXCEEDED",
                format!(
                    "aggregate GACOS whole-grid read exceeds {MAX_GACOS_AGGREGATE_BYTES} byte budget"
                ),
            ));
        }
        *aggregate_mean_bytes_remaining =
            aggregate_mean_bytes_remaining.saturating_sub(expected_bytes);
        stream_gacos_mean_ztd_mm(&mut file, expected_bytes, &meta)?
    };
    Ok((ztd_path, ztd_mm))
}

#[derive(Debug, Clone)]
struct StagedEra5Entry {
    epoch_utc: DateTime<Utc>,
    ztd_mm: f64,
    zwd_mm: Option<f64>,
    los_delay_est_mm: Option<f64>,
    lat: Option<f64>,
    lon: Option<f64>,
    bbox: Option<[f64; 4]>,
    provider_id: String,
    sha256: String,
}

fn bbox_approx_eq(a: [f64; 4], b: [f64; 4]) -> bool {
    (a[0] - b[0]).abs() <= 1e-6
        && (a[1] - b[1]).abs() <= 1e-6
        && (a[2] - b[2]).abs() <= 1e-6
        && (a[3] - b[3]).abs() <= 1e-6
}

fn point_in_bbox(lat: f64, lon: f64, [west, south, east, north]: [f64; 4]) -> bool {
    let in_lat = lat >= south && lat <= north;
    let in_lon = if east >= west {
        lon >= west && lon <= east
    } else {
        lon >= west || lon <= east
    };
    in_lat && in_lon
}

fn parse_strict_bbox_value(val: &serde_json::Value, label: &str) -> Result<[f64; 4], ShellError> {
    let arr = val.as_array().ok_or_else(|| {
        weather_err(
            "WEATHER_INVALID_PAYLOAD",
            format!("{label} bbox must be a 4-element numeric array"),
        )
    })?;
    if arr.len() != 4 {
        return Err(weather_err(
            "WEATHER_INVALID_PAYLOAD",
            format!("{label} bbox must contain exactly 4 elements"),
        ));
    }
    let mut nums = [0.0_f64; 4];
    for (i, item) in arr.iter().enumerate() {
        let Some(v) = item.as_f64() else {
            return Err(weather_err(
                "WEATHER_INVALID_PAYLOAD",
                format!("{label} bbox element {i} must be a finite number"),
            ));
        };
        if !v.is_finite() {
            return Err(weather_err(
                "WEATHER_INVALID_PAYLOAD",
                format!("{label} bbox element {i} must be finite"),
            ));
        }
        nums[i] = v;
    }
    AoiBbox::from_array(nums).map_err(|err| {
        weather_err(
            "WEATHER_INVALID_PAYLOAD",
            format!("{label} bbox invalid: {err}"),
        )
    })?;
    Ok(nums)
}

fn parse_strict_coord_alias(
    obj: &serde_json::Map<String, serde_json::Value>,
    primary: &str,
    alias: &str,
    min: f64,
    max: f64,
    label: &str,
) -> Result<Option<f64>, ShellError> {
    let mut found: Option<f64> = None;
    for key in [primary, alias] {
        if let Some(val) = obj.get(key) {
            if val.is_null() {
                continue;
            }
            let Some(v) = val.as_f64() else {
                return Err(weather_err(
                    "WEATHER_INVALID_PAYLOAD",
                    format!("{label} field '{key}' must be a finite number"),
                ));
            };
            if !v.is_finite() || !(min..=max).contains(&v) {
                return Err(weather_err(
                    "WEATHER_INVALID_PAYLOAD",
                    format!("{label} field '{key}' is out of range [{min}, {max}]"),
                ));
            }
            if let Some(prev) = found {
                if (prev - v).abs() > 1e-6 {
                    return Err(weather_err(
                        "WEATHER_INVALID_PAYLOAD",
                        format!("{label} fields '{primary}' and '{alias}' disagree"),
                    ));
                }
            } else {
                found = Some(v);
            }
        }
    }
    Ok(found)
}

fn parse_strict_optional_lat_lon(
    obj: &serde_json::Map<String, serde_json::Value>,
    label: &str,
) -> Result<Option<(f64, f64)>, ShellError> {
    let lat = parse_strict_coord_alias(obj, "latitude", "lat", -90.0, 90.0, label)?;
    let lon = parse_strict_coord_alias(obj, "longitude", "lon", -180.0, 180.0, label)?;
    match (lat, lon) {
        (Some(la), Some(lo)) => Ok(Some((la, lo))),
        (None, None) => Ok(None),
        _ => Err(weather_err(
            "WEATHER_INVALID_PAYLOAD",
            format!("{label} must provide both latitude and longitude, or neither"),
        )),
    }
}

fn sha256_hex_lower(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn push_bounded_warning(warnings: &mut Vec<String>, msg: String) {
    if warnings.len() < MAX_WARNINGS {
        warnings.push(msg);
    }
}

fn canonical_era5_filename_token(rel_path: &str) -> Result<String, ShellError> {
    let norm = rel_path.trim().replace('\\', "/");
    let Some(fname) = norm.strip_prefix("weather/ERA5/") else {
        return Err(weather_err(
            "WEATHER_PATH_INVALID",
            "staged ERA5 file must reside directly under weather/ERA5/",
        ));
    };
    if fname.contains('/') || fname.ends_with(SIDECAR_SUFFIX) {
        return Err(weather_err(
            "WEATHER_PATH_INVALID",
            "staged ERA5 file must be a canonical ERA5_YYYYMMDD_HH.json payload",
        ));
    }
    let Some(rest) = fname.strip_prefix("ERA5_") else {
        return Err(weather_err(
            "WEATHER_PATH_INVALID",
            "staged ERA5 filename must start with ERA5_",
        ));
    };
    let Some(token) = rest.strip_suffix(".json") else {
        return Err(weather_err(
            "WEATHER_PATH_INVALID",
            "staged ERA5 filename must end with .json",
        ));
    };
    validate_epoch_token_utc(token)
}

#[derive(Debug)]
struct PayloadIdentityForSidecar<'a> {
    filename: &'a str,
    sha256: &'a str,
    epoch_utc: DateTime<Utc>,
    provider_id: &'a str,
    bbox: Option<[f64; 4]>,
    lat_lon: Option<(f64, f64)>,
}

fn verify_sibling_sidecar(
    resolved_payload: &Path,
    expected: &PayloadIdentityForSidecar<'_>,
    aggregate_bytes_remaining: &mut u64,
) -> Result<(), ShellError> {
    let sidecar_path =
        resolved_payload.with_file_name(format!("{}{SIDECAR_SUFFIX}", expected.filename));
    let meta = match fs::symlink_metadata(&sidecar_path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(weather_err(
                "WEATHER_INTEGRITY_MISMATCH",
                "staged ERA5 file is missing required sibling .meta.json sidecar",
            ));
        }
        Err(err) => {
            return Err(weather_err(
                "WEATHER_IO_ERROR",
                format!("failed to inspect staged sidecar metadata: {err}"),
            ));
        }
    };
    if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "staged ERA5 sidecar must be a regular non-symlink file",
        ));
    }
    let sidecar_bytes = read_bounded_file_bytes_with_budget(
        &sidecar_path,
        MAX_SIDECAR_JSON_BYTES,
        aggregate_bytes_remaining,
    )?;
    let sidecar_val: serde_json::Value = serde_json::from_slice(&sidecar_bytes).map_err(|err| {
        weather_err(
            "WEATHER_METADATA_ERROR",
            format!("invalid staged ERA5 sidecar JSON: {err}"),
        )
    })?;
    let sidecar_obj = sidecar_val.as_object().ok_or_else(|| {
        weather_err(
            "WEATHER_METADATA_ERROR",
            "staged ERA5 sidecar JSON must be an object",
        )
    })?;

    // 1. Verify sha256 digest matches payload bytes
    let sidecar_sha = sidecar_obj
        .get("sha256")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .ok_or_else(|| {
            weather_err(
                "WEATHER_METADATA_ERROR",
                "staged ERA5 sidecar JSON is missing sha256 digest",
            )
        })?;
    if !sidecar_sha.eq_ignore_ascii_case(expected.sha256) {
        return Err(weather_err(
            "WEATHER_INTEGRITY_MISMATCH",
            "staged ERA5 payload sha256 does not match sibling .meta.json sidecar",
        ));
    }

    // 2. Verify canonical filename matches
    let sidecar_fname = sidecar_obj
        .get("filename")
        .or_else(|| sidecar_obj.get("file_name"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .ok_or_else(|| {
            weather_err(
                "WEATHER_METADATA_ERROR",
                "staged ERA5 sidecar JSON is missing filename",
            )
        })?;
    if sidecar_fname != expected.filename {
        return Err(weather_err(
            "WEATHER_INTEGRITY_MISMATCH",
            "staged ERA5 sidecar filename does not match payload filename",
        ));
    }

    // 3. Verify epoch_utc matches
    let sidecar_epoch_raw = sidecar_obj
        .get("epoch_utc")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            weather_err(
                "WEATHER_METADATA_ERROR",
                "staged ERA5 sidecar JSON is missing epoch_utc",
            )
        })?;
    let sidecar_epoch = AcquisitionEpoch::parse(sidecar_epoch_raw)
        .map_err(map_weather_error)?
        .utc;
    if sidecar_epoch != expected.epoch_utc {
        return Err(weather_err(
            "WEATHER_INTEGRITY_MISMATCH",
            "staged ERA5 sidecar epoch_utc does not match payload epoch_utc",
        ));
    }

    // 4. Verify provider matches when recorded in sidecar
    if let Some(sidecar_prov) = sidecar_obj
        .get("provider_id")
        .or_else(|| sidecar_obj.get("provider"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if sidecar_prov != expected.provider_id {
            return Err(weather_err(
                "WEATHER_INTEGRITY_MISMATCH",
                "staged ERA5 sidecar provider_id does not match payload provider_id",
            ));
        }
    }

    // 5. Verify spatial metadata matches between payload and sidecar
    let sidecar_bbox = match sidecar_obj.get("bbox") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => Some(parse_strict_bbox_value(v, "sidecar")?),
    };
    if sidecar_bbox != expected.bbox {
        match (sidecar_bbox, expected.bbox) {
            (Some(sb), Some(pb)) if bbox_approx_eq(sb, pb) => {}
            _ => {
                return Err(weather_err(
                    "WEATHER_INTEGRITY_MISMATCH",
                    "staged ERA5 sidecar bbox does not match payload bbox",
                ));
            }
        }
    }
    let sidecar_ll = parse_strict_optional_lat_lon(sidecar_obj, "sidecar")?;
    match (sidecar_ll, expected.lat_lon) {
        (Some((slat, slon)), Some((plat, plon))) => {
            if (slat - plat).abs() > 1e-6 || (slon - plon).abs() > 1e-6 {
                return Err(weather_err(
                    "WEATHER_INTEGRITY_MISMATCH",
                    "staged ERA5 sidecar lat/lon does not match payload lat/lon",
                ));
            }
        }
        (None, None) => {}
        (Some(_), None) | (None, Some(_)) => {
            return Err(weather_err(
                "WEATHER_INTEGRITY_MISMATCH",
                "staged ERA5 sidecar lat/lon presence does not match payload lat/lon",
            ));
        }
    }

    Ok(())
}

fn read_staged_era5_entry_strict(
    workspace_root_canon: &Path,
    rel_path: &str,
    aggregate_bytes_remaining: &mut u64,
) -> Result<StagedEra5Entry, ShellError> {
    let fname_token = canonical_era5_filename_token(rel_path)?;
    let fname_epoch_rfc = epoch_token_to_rfc3339(&fname_token)?;
    let fname_epoch = AcquisitionEpoch::parse(&fname_epoch_rfc)
        .map_err(map_weather_error)?
        .utc;
    let canonical_fname = format!("ERA5_{fname_token}.json");

    let resolved = resolve_confined_relative_file(workspace_root_canon, rel_path)?;
    let bytes = read_bounded_file_bytes_with_budget(
        &resolved,
        MAX_STAGED_JSON_READ_BYTES,
        aggregate_bytes_remaining,
    )?;
    let sha256 = sha256_hex_lower(&bytes);

    let val: serde_json::Value = serde_json::from_slice(&bytes).map_err(|err| {
        weather_err(
            "WEATHER_METADATA_ERROR",
            format!("invalid staged ERA5 JSON: {err}"),
        )
    })?;
    let obj = val.as_object().ok_or_else(|| {
        weather_err(
            "WEATHER_INVALID_PAYLOAD",
            "staged ERA5 JSON payload must be an object",
        )
    })?;
    let epoch_utc = if let Some(raw_ep) = obj.get("epoch_utc").and_then(serde_json::Value::as_str) {
        AcquisitionEpoch::parse(raw_ep)
            .map_err(map_weather_error)?
            .utc
    } else if let Some(raw_tok) = obj
        .get("epoch_token_utc")
        .and_then(serde_json::Value::as_str)
    {
        let valid = validate_epoch_token_utc(raw_tok)?;
        let rfc = epoch_token_to_rfc3339(&valid)?;
        AcquisitionEpoch::parse(&rfc)
            .map_err(map_weather_error)?
            .utc
    } else {
        return Err(weather_err(
            "WEATHER_METADATA_ERROR",
            "staged ERA5 JSON is missing epoch_utc/epoch_token_utc for verified pairing",
        ));
    };
    if epoch_utc != fname_epoch {
        return Err(weather_err(
            "WEATHER_EPOCH_MISMATCH",
            format!(
                "staged ERA5 filename token '{fname_token}' does not match JSON epoch_utc '{}'",
                epoch_utc.to_rfc3339()
            ),
        ));
    }

    let raw_ztd = obj
        .get("ztd_mm")
        .or_else(|| val.pointer("/tropo/ztd_mm"))
        .and_then(serde_json::Value::as_f64)
        .ok_or_else(|| {
            weather_err(
                "WEATHER_METADATA_ERROR",
                "staged ERA5 file does not contain numeric ztd_mm",
            )
        })?;
    let ztd_mm = validate_physical_ztd_mm(raw_ztd, "staged ztd_mm")?;
    let zwd_mm = obj
        .get("zwd_mm")
        .or_else(|| val.pointer("/tropo/zwd_mm"))
        .and_then(serde_json::Value::as_f64)
        .filter(|v| v.is_finite());
    let los_delay_est_mm = obj
        .get("los_delay_est_mm")
        .or_else(|| val.pointer("/tropo/los_delay_est_mm"))
        .and_then(serde_json::Value::as_f64)
        .filter(|v| v.is_finite());
    let lat_lon = parse_strict_optional_lat_lon(obj, "staged ERA5 payload")?;
    let bbox = match obj.get("bbox") {
        None => None,
        Some(v) => Some(parse_strict_bbox_value(v, "staged ERA5 payload")?),
    };
    if let (Some((la, lo)), Some(b)) = (lat_lon, bbox) {
        if !point_in_bbox(la, lo, b) {
            return Err(weather_err(
                "WEATHER_INVALID_PAYLOAD",
                "staged ERA5 payload lat/lon lies outside its declared bbox",
            ));
        }
    }

    let provider_id = obj
        .get("provider_id")
        .or_else(|| obj.get("provider"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            weather_err(
                "WEATHER_METADATA_ERROR",
                "staged ERA5 JSON is missing explicit provider_id/provider",
            )
        })?
        .to_owned();
    let _ = provider_attribution(&provider_id)?;

    verify_sibling_sidecar(
        &resolved,
        &PayloadIdentityForSidecar {
            filename: &canonical_fname,
            sha256: &sha256,
            epoch_utc,
            provider_id: &provider_id,
            bbox,
            lat_lon,
        },
        aggregate_bytes_remaining,
    )?;

    Ok(StagedEra5Entry {
        epoch_utc,
        ztd_mm,
        zwd_mm,
        los_delay_est_mm,
        lat: lat_lon.map(|p| p.0),
        lon: lat_lon.map(|p| p.1),
        bbox,
        provider_id,
        sha256,
    })
}

fn check_existing_prefix_no_symlinks(root_canon: &Path, rel: &Path) -> Result<(), ShellError> {
    let mut cursor = root_canon.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(seg) = comp {
            cursor.push(seg);
            match fs::symlink_metadata(&cursor) {
                Ok(meta) => {
                    if is_symlink_or_reparse_point(&meta) {
                        return Err(weather_err(
                            "WEATHER_SYMLINK_REJECTED",
                            "GACOS directory path must not traverse or target a symlink",
                        ));
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                Err(err) => {
                    return Err(weather_err(
                        "WEATHER_IO_ERROR",
                        format!("failed to inspect GACOS path: {err}"),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Resolves the active GACOS relative directory using the exact same rules as
/// `insar_mintpy::resolve_gacos_dir_for_cfg`, refusing symlinks, `~`, and any
/// path escaping the authorized workspace root.
fn resolve_gacos_rel_dir_in_workspace(root_canon: &Path) -> (Option<String>, bool, Vec<String>) {
    let mut warnings = Vec::new();
    let cfg_rel = Path::new("mintpy").join("smallbaselineApp.cfg");
    if let Err(err) = check_existing_prefix_no_symlinks(root_canon, &cfg_rel) {
        warnings.push(format!("GACOS config rejected: {err}"));
        return (None, true, warnings);
    }
    let cfg_path = root_canon.join(&cfg_rel);
    if !cfg_path.exists() {
        let default_rel = Path::new("GACOS");
        if let Err(err) = check_existing_prefix_no_symlinks(root_canon, default_rel) {
            warnings.push(format!("Default GACOS directory rejected: {err}"));
            return (None, true, warnings);
        }
        return (Some("GACOS".to_owned()), false, warnings);
    }

    let cfg_bytes = match read_bounded_file_bytes(&cfg_path, MAX_MINTPY_CFG_BYTES) {
        Ok(b) => b,
        Err(err) => {
            warnings.push(format!("Failed to read mintpy/smallbaselineApp.cfg: {err}"));
            return (None, false, warnings);
        }
    };
    let cfg_text = match std::str::from_utf8(&cfg_bytes) {
        Ok(s) => s,
        Err(_) => {
            warnings.push("mintpy/smallbaselineApp.cfg is not valid UTF-8".to_owned());
            return (None, false, warnings);
        }
    };

    let mut raw_opt: Option<String> = None;
    for raw_line in cfg_text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            if key.trim() == "mintpy.troposphericDelay.gacosDir" {
                let cleaned = val.trim();
                if !cleaned.is_empty() && !cleaned.eq_ignore_ascii_case("auto") {
                    raw_opt = Some(cleaned.to_owned());
                } else {
                    raw_opt = None;
                }
                break;
            }
        }
    }

    let raw = match raw_opt {
        Some(s) => s.trim().to_owned(),
        None => {
            let rel = PathBuf::from("mintpy").join("GACOS");
            if let Err(err) = check_existing_prefix_no_symlinks(root_canon, &rel) {
                push_bounded_warning(
                    &mut warnings,
                    format!("MintPy default GACOS directory rejected: {err}"),
                );
                return (None, true, warnings);
            }
            return (Some("mintpy/GACOS".to_owned()), false, warnings);
        }
    };
    if raw.is_empty() || raw.eq_ignore_ascii_case("auto") {
        let rel = PathBuf::from("mintpy").join("GACOS");
        if let Err(err) = check_existing_prefix_no_symlinks(root_canon, &rel) {
            push_bounded_warning(
                &mut warnings,
                format!("MintPy default GACOS directory rejected: {err}"),
            );
            return (None, true, warnings);
        }
        return (Some("mintpy/GACOS".to_owned()), false, warnings);
    }

    if raw == "~" || raw.starts_with("~/") || (cfg!(windows) && raw.starts_with("~\\")) {
        push_bounded_warning(
            &mut warnings,
            "Configured gacosDir uses home prefix outside workspace".to_owned(),
        );
        return (None, true, warnings);
    }

    let candidate = Path::new(&raw);
    // Walk platform-native components checking symlinks BEFORE collapsing `..`!
    let resolved_rel: PathBuf = if candidate.is_absolute() {
        let Ok(stripped) = candidate.strip_prefix(root_canon) else {
            push_bounded_warning(
                &mut warnings,
                "Configured absolute gacosDir is outside workspace".to_owned(),
            );
            return (None, true, warnings);
        };
        let mut stack: Vec<std::ffi::OsString> = Vec::new();
        for comp in stripped.components() {
            match comp {
                Component::Normal(seg) => {
                    let next_rel: PathBuf = stack
                        .iter()
                        .chain(std::iter::once(&seg.to_os_string()))
                        .collect();
                    if let Err(err) = check_existing_prefix_no_symlinks(root_canon, &next_rel) {
                        push_bounded_warning(
                            &mut warnings,
                            format!("Configured gacosDir rejected: {err}"),
                        );
                        return (None, true, warnings);
                    }
                    stack.push(seg.to_os_string());
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    if stack.pop().is_none() {
                        push_bounded_warning(
                            &mut warnings,
                            "Configured absolute gacosDir escapes workspace".to_owned(),
                        );
                        return (None, true, warnings);
                    }
                }
                Component::RootDir | Component::Prefix(_) => {
                    return (None, true, warnings);
                }
            }
        }
        if stack.is_empty() {
            return (None, true, warnings);
        }
        stack.iter().collect()
    } else {
        let mut stack: Vec<std::ffi::OsString> = vec![std::ffi::OsString::from("mintpy")];
        for comp in candidate.components() {
            match comp {
                Component::Normal(seg) => {
                    let next_rel: PathBuf = stack
                        .iter()
                        .chain(std::iter::once(&seg.to_os_string()))
                        .collect();
                    if let Err(err) = check_existing_prefix_no_symlinks(root_canon, &next_rel) {
                        push_bounded_warning(
                            &mut warnings,
                            format!("Configured gacosDir rejected: {err}"),
                        );
                        return (None, true, warnings);
                    }
                    stack.push(seg.to_os_string());
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    if stack.pop().is_none() {
                        push_bounded_warning(
                            &mut warnings,
                            "Configured relative gacosDir escapes workspace".to_owned(),
                        );
                        return (None, true, warnings);
                    }
                }
                Component::RootDir | Component::Prefix(_) => {
                    push_bounded_warning(
                        &mut warnings,
                        "Configured relative gacosDir uses absolute prefix".to_owned(),
                    );
                    return (None, true, warnings);
                }
            }
        }
        if stack.is_empty() {
            push_bounded_warning(
                &mut warnings,
                "Configured relative gacosDir resolves to workspace root".to_owned(),
            );
            return (None, true, warnings);
        }
        stack.iter().collect()
    };

    if let Err(err) = check_existing_prefix_no_symlinks(root_canon, &resolved_rel) {
        push_bounded_warning(
            &mut warnings,
            format!("Configured gacosDir rejected: {err}"),
        );
        return (None, true, warnings);
    }
    let mut segs = Vec::new();
    for c in resolved_rel.components() {
        if let Component::Normal(s) = c {
            let Some(seg) = s.to_str() else {
                push_bounded_warning(
                    &mut warnings,
                    "Configured gacosDir contains non-UTF-8 path segment".to_owned(),
                );
                return (None, true, warnings);
            };
            if seg.contains('\\') {
                push_bounded_warning(
                    &mut warnings,
                    "Configured gacosDir contains backslash character not safe for cross-platform relative paths".to_owned(),
                );
                return (None, true, warnings);
            }
            segs.push(seg);
        }
    }
    let rel_str = segs.join("/");
    if rel_str.is_empty() {
        return (None, true, warnings);
    }
    (Some(rel_str), false, warnings)
}

fn list_staged_era5_core(
    workspace_id: &str,
    workspace_root: &Path,
) -> Result<WeatherListStagedEra5Response, ShellError> {
    let root_canon = canonicalize_confined_workspace_root(workspace_root)?;
    let (gacos_rel_dir, gacos_dir_outside_workspace, mut warnings) =
        resolve_gacos_rel_dir_in_workspace(&root_canon);

    let mut era5_dir = root_canon.clone();
    let mut dir_ok = true;
    for seg in WEATHER_DIR_SEGMENTS {
        era5_dir.push(seg);
        match fs::symlink_metadata(&era5_dir) {
            Ok(meta) => {
                if is_symlink_or_reparse_point(&meta) {
                    warnings.push("Refusing to traverse symlink inside weather/ERA5".to_owned());
                    dir_ok = false;
                    break;
                }
                if !meta.is_dir() {
                    warnings.push("weather/ERA5 exists but is not a directory".to_owned());
                    dir_ok = false;
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                dir_ok = false;
                break;
            }
            Err(err) => {
                warnings.push(format!("Failed to inspect weather/ERA5 directory: {err}"));
                dir_ok = false;
                break;
            }
        }
    }

    let mut entries = Vec::new();
    let mut aggregate_bytes_remaining = MAX_AGGREGATE_READ_BYTES;
    if dir_ok {
        let mut names = Vec::new();
        let mut dir_scan_truncated = false;
        match fs::read_dir(&era5_dir) {
            Ok(rd) => {
                for (scanned, item) in rd.enumerate() {
                    if scanned >= MAX_DIR_SCAN_ENTRIES {
                        dir_scan_truncated = true;
                        push_bounded_warning(
                            &mut warnings,
                            format!(
                                "Staged ERA5 directory exceeds {MAX_DIR_SCAN_ENTRIES} scanned entries; scan stopped"
                            ),
                        );
                        break;
                    }
                    let Ok(dir_entry) = item else {
                        push_bounded_warning(
                            &mut warnings,
                            "Skipped unreadable entry in weather/ERA5".to_owned(),
                        );
                        continue;
                    };
                    let Ok(fname) = dir_entry.file_name().into_string() else {
                        continue;
                    };
                    if !fname.starts_with("ERA5_")
                        || !fname.ends_with(".json")
                        || fname.ends_with(SIDECAR_SUFFIX)
                    {
                        continue;
                    }
                    let Ok(meta) = fs::symlink_metadata(dir_entry.path()) else {
                        continue;
                    };
                    if is_symlink_or_reparse_point(&meta) || !meta.is_file() {
                        push_bounded_warning(
                            &mut warnings,
                            format!("Skipped symlink/non-file '{fname}'"),
                        );
                        continue;
                    }
                    names.push(fname);
                }
            }
            Err(err) => {
                push_bounded_warning(
                    &mut warnings,
                    format!("Failed to list weather/ERA5 directory: {err}"),
                );
            }
        }
        names.sort();
        let total_candidates = names.len();
        for (idx, fname) in names.into_iter().enumerate() {
            if entries.len() >= MAX_STAGED_ENTRIES {
                if !dir_scan_truncated {
                    push_bounded_warning(
                        &mut warnings,
                        format!(
                            "Reached limit of {MAX_STAGED_ENTRIES} valid staged ERA5 entries; {} remaining candidate(s) were not loaded",
                            total_candidates.saturating_sub(idx)
                        ),
                    );
                }
                break;
            }
            if aggregate_bytes_remaining == 0 {
                push_bounded_warning(
                    &mut warnings,
                    "Aggregate staged ERA5 read budget exhausted; scan stopped".to_owned(),
                );
                break;
            }
            let rel_path = format!("weather/ERA5/{fname}");
            match read_staged_era5_entry_strict(
                &root_canon,
                &rel_path,
                &mut aggregate_bytes_remaining,
            ) {
                Ok(parsed) => {
                    entries.push(StagedEra5Summary {
                        rel_path,
                        epoch_utc: parsed.epoch_utc.to_rfc3339(),
                        provider: parsed.provider_id,
                        ztd_mm: parsed.ztd_mm,
                        zwd_mm: parsed.zwd_mm,
                        los_delay_est_mm: parsed.los_delay_est_mm,
                        lat: parsed.lat,
                        lon: parsed.lon,
                        bbox: parsed.bbox,
                        sha256: parsed.sha256,
                    });
                }
                Err(err) => {
                    push_bounded_warning(
                        &mut warnings,
                        format!(
                            "Skipped invalid staged file '{fname}': {}",
                            err.context.unwrap_or_else(|| err.code.clone())
                        ),
                    );
                }
            }
        }
    }
    entries.sort_by(|a, b| {
        a.epoch_utc
            .cmp(&b.epoch_utc)
            .then(a.rel_path.cmp(&b.rel_path))
    });

    Ok(WeatherListStagedEra5Response {
        ok: true,
        workspace_id: workspace_id.to_owned(),
        entries,
        gacos_rel_dir,
        gacos_dir_outside_workspace,
        warnings,
    })
}

fn validate_spatial_comparability(
    spec: &WeatherGacosSampleSpec,
    entry: &StagedEra5Entry,
) -> Result<(), ShellError> {
    let (Some(lat), Some(lon)) = (spec.latitude, spec.longitude) else {
        return Err(weather_err(
            "WEATHER_SPATIAL_MISMATCH",
            "GACOS sampling requires explicit finite latitude and longitude for spatial comparability",
        ));
    };
    if entry.bbox.is_none() && (entry.lat.is_none() || entry.lon.is_none()) {
        return Err(weather_err(
            "WEATHER_SPATIAL_MISMATCH",
            "staged ERA5 payload lacks bbox/lat/lon spatial metadata for verified comparison",
        ));
    }
    if let Some(bbox) = entry.bbox {
        if !point_in_bbox(lat, lon, bbox) {
            let [west, south, east, north] = bbox;
            return Err(weather_err(
                "WEATHER_SPATIAL_MISMATCH",
                format!(
                    "GACOS sample ({lat:.4}, {lon:.4}) lies outside staged ERA5 bbox [{west:.4}, {south:.4}, {east:.4}, {north:.4}]"
                ),
            ));
        }
    }
    if let (Some(elat), Some(elon)) = (entry.lat, entry.lon) {
        let d_lat = (lat - elat).abs();
        let raw_dlon = (lon - elon).abs();
        let d_lon = raw_dlon.min(360.0 - raw_dlon);
        if d_lat > SPATIAL_MATCH_TOLERANCE_DEG || d_lon > SPATIAL_MATCH_TOLERANCE_DEG {
            return Err(weather_err(
                "WEATHER_SPATIAL_MISMATCH",
                format!(
                    "GACOS sample ({lat:.4}, {lon:.4}) exceeds {SPATIAL_MATCH_TOLERANCE_DEG}° tolerance from staged ERA5 ({elat:.4}, {elon:.4})"
                ),
            ));
        }
    }
    Ok(())
}

fn resolve_staged_era5_for_epoch<'a>(
    target: DateTime<Utc>,
    spec: &WeatherGacosSampleSpec,
    staged_by_epoch: &'a BTreeMap<DateTime<Utc>, StagedEra5Entry>,
) -> Result<(f64, Vec<&'a StagedEra5Entry>), ShellError> {
    if let Some(exact) = staged_by_epoch.get(&target) {
        validate_spatial_comparability(spec, exact)?;
        return Ok((exact.ztd_mm, vec![exact]));
    }
    // Strictly require exact floor_hour(target) and floor_hour(target) + 3600s endpoints.
    let target_secs = target.timestamp();
    let floor_secs = target_secs.div_euclid(3600) * 3600;
    let ceil_secs = floor_secs + 3600;
    let Some(t0) = DateTime::from_timestamp(floor_secs, 0) else {
        return Err(weather_err(
            "WEATHER_EPOCH_MISMATCH",
            "invalid floor hour timestamp for bracketing",
        ));
    };
    let Some(t1) = DateTime::from_timestamp(ceil_secs, 0) else {
        return Err(weather_err(
            "WEATHER_EPOCH_MISMATCH",
            "invalid ceiling hour timestamp for bracketing",
        ));
    };
    let Some(e0) = staged_by_epoch.get(&t0) else {
        return Err(weather_err(
            "WEATHER_EPOCH_MISMATCH",
            format!(
                "missing exact lower hourly bracket '{}' for GACOS epoch '{}'",
                t0.to_rfc3339(),
                target.to_rfc3339()
            ),
        ));
    };
    let Some(e1) = staged_by_epoch.get(&t1) else {
        return Err(weather_err(
            "WEATHER_EPOCH_MISMATCH",
            format!(
                "missing exact upper hourly bracket '{}' for GACOS epoch '{}'",
                t1.to_rfc3339(),
                target.to_rfc3339()
            ),
        ));
    };
    if e0.provider_id != e1.provider_id {
        return Err(weather_err(
            "WEATHER_PROVIDER_MISMATCH",
            format!(
                "bracketing staged ERA5 endpoints use different providers ('{}' vs '{}')",
                e0.provider_id, e1.provider_id
            ),
        ));
    }
    validate_spatial_comparability(spec, e0)?;
    validate_spatial_comparability(spec, e1)?;
    let weight = ((target - t0).num_milliseconds() as f64) / 3_600_000.0;
    let interp_ztd = e0.ztd_mm * (1.0 - weight) + e1.ztd_mm * weight;
    Ok((interp_ztd, vec![e0, e1]))
}

fn resolve_crosscheck_attribution(provider_ids: &BTreeSet<String>) -> String {
    if provider_ids.is_empty() {
        return CALLER_SUPPLIED_ATTRIBUTION.to_owned();
    }
    let mut parts = Vec::new();
    let mut seen = BTreeSet::new();
    for id in provider_ids {
        if let Ok(attr) = provider_attribution(id) {
            if seen.insert(attr) {
                parts.push(attr);
            }
        }
    }
    if parts.is_empty() {
        CALLER_SUPPLIED_ATTRIBUTION.to_owned()
    } else {
        parts.join(" | ")
    }
}

fn crosscheck_gacos_era5_core(
    workspace_id: &str,
    workspace_root: &Path,
    request: &WeatherCrosscheckRequest,
) -> Result<WeatherCrosscheckResponse, ShellError> {
    if request.gacos_samples.is_empty() {
        return Err(weather_err(
            "WEATHER_INVALID_REQUEST",
            "at least one GACOS sample is required for cross-checking",
        ));
    }
    if request.gacos_samples.len() > MAX_STAGED_ENTRIES {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            format!("gacos_samples exceeds maximum limit of {MAX_STAGED_ENTRIES}"),
        ));
    }
    if let Some(staged_paths) = &request.era5_staged_rel_paths {
        if staged_paths.len() > MAX_STAGED_ENTRIES {
            return Err(weather_err(
                "WEATHER_QUOTA_EXCEEDED",
                format!("era5_staged_rel_paths exceeds maximum limit of {MAX_STAGED_ENTRIES}"),
            ));
        }
    }
    let root_canon = canonicalize_confined_workspace_root(workspace_root)?;

    let mut aggregate_budget = MAX_GACOS_AGGREGATE_BYTES;
    let mut gacos_by_epoch: BTreeMap<DateTime<Utc>, f64> = BTreeMap::new();
    let mut seen_gacos_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut spec_by_epoch: BTreeMap<DateTime<Utc>, &WeatherGacosSampleSpec> = BTreeMap::new();
    let mut ordered_epochs = Vec::with_capacity(request.gacos_samples.len());
    let total_requested_epochs = request
        .total_stack_epochs
        .unwrap_or(request.gacos_samples.len())
        .max(request.gacos_samples.len());
    let sampling_lat = request.gacos_samples.first().and_then(|s| s.latitude);
    let sampling_lon = request.gacos_samples.first().and_then(|s| s.longitude);
    for spec in &request.gacos_samples {
        let ep = AcquisitionEpoch::parse(&spec.epoch_utc)
            .map_err(map_weather_error)?
            .utc;
        if gacos_by_epoch.contains_key(&ep) {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                format!("duplicate GACOS epoch_utc '{}'", ep.to_rfc3339()),
            ));
        }
        let (resolved_ztd_path, ztd) =
            read_gacos_sample_ztd_mm(&root_canon, spec, ep, &mut aggregate_budget)?;
        if !seen_gacos_paths.insert(resolved_ztd_path) {
            return Err(weather_err(
                "WEATHER_AMBIGUOUS_GACOS_EPOCH",
                format!(
                    "multiple distinct epochs reference the same daily GACOS file '{}'",
                    spec.gacos_ztd_rel_path
                ),
            ));
        }
        gacos_by_epoch.insert(ep, ztd);
        spec_by_epoch.insert(ep, spec);
        ordered_epochs.push(ep);
    }

    let mut provider_ids = BTreeSet::new();
    let mut staged_read_budget = MAX_AGGREGATE_READ_BYTES;
    let (era5_source, gacos_ztd_mm, era5_ztd_mm, epoch_labels) = if let Some(staged_paths) =
        &request.era5_staged_rel_paths
    {
        let mut staged_by_epoch: BTreeMap<DateTime<Utc>, StagedEra5Entry> = BTreeMap::new();
        for rel in staged_paths {
            let entry = read_staged_era5_entry_strict(&root_canon, rel, &mut staged_read_budget)?;
            if staged_by_epoch.contains_key(&entry.epoch_utc) {
                return Err(weather_err(
                    "WEATHER_INVALID_REQUEST",
                    format!(
                        "duplicate staged ERA5 epoch_utc '{}'",
                        entry.epoch_utc.to_rfc3339()
                    ),
                ));
            }
            staged_by_epoch.insert(entry.epoch_utc, entry);
        }
        let mut g_vals = Vec::with_capacity(ordered_epochs.len());
        let mut e_vals = Vec::with_capacity(ordered_epochs.len());
        let mut labels = Vec::with_capacity(ordered_epochs.len());
        for ep in ordered_epochs {
            let spec = spec_by_epoch.get(&ep).copied().ok_or_else(|| {
                weather_err("WEATHER_EPOCH_MISMATCH", "missing GACOS sample spec")
            })?;
            let (interp_ztd, used_entries) =
                resolve_staged_era5_for_epoch(ep, spec, &staged_by_epoch)?;
            let g_ztd = gacos_by_epoch.get(&ep).copied().ok_or_else(|| {
                weather_err("WEATHER_EPOCH_MISMATCH", "missing GACOS epoch entry")
            })?;
            for e in used_entries {
                provider_ids.insert(e.provider_id.clone());
            }
            g_vals.push(g_ztd);
            e_vals.push(interp_ztd);
            labels.push(ep.to_rfc3339());
        }
        ("staged_verified", g_vals, e_vals, labels)
    } else if let Some(explicit) = &request.era5_ztd_mm {
        if explicit.len() != ordered_epochs.len() {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                "era5_ztd_mm length must match gacos_samples length",
            ));
        }
        let mut e_vals = Vec::with_capacity(explicit.len());
        for &v in explicit {
            e_vals.push(validate_physical_ztd_mm(v, "caller era5_ztd_mm")?);
        }
        let g_vals: Vec<f64> = ordered_epochs
            .iter()
            .filter_map(|ep| gacos_by_epoch.get(ep).copied())
            .collect();
        let labels: Vec<String> = ordered_epochs.iter().map(DateTime::to_rfc3339).collect();
        ("caller_supplied", g_vals, e_vals, labels)
    } else {
        return Err(weather_err(
            "WEATHER_INVALID_REQUEST",
            "either era5_ztd_mm or era5_staged_rel_paths must be provided",
        ));
    };

    let attribution = resolve_crosscheck_attribution(&provider_ids);
    let stats = crosscheck_gacos_vs_era5(&gacos_ztd_mm, &era5_ztd_mm).map_err(map_weather_error)?;
    let outlier_set: BTreeSet<usize> = stats.outlier_epoch_indices.iter().copied().collect();
    let mut pairs = Vec::with_capacity(epoch_labels.len());
    let mut outlier_epochs = Vec::new();
    for (idx, ((epoch_utc, &g), &e)) in epoch_labels
        .into_iter()
        .zip(gacos_ztd_mm.iter())
        .zip(era5_ztd_mm.iter())
        .enumerate()
    {
        let is_outlier = outlier_set.contains(&idx);
        if is_outlier {
            outlier_epochs.push(epoch_utc.clone());
        }
        pairs.push(WeatherCrosscheckEpochPair {
            epoch_utc,
            gacos_ztd_mm: g,
            era5_ztd_mm: e,
            diff_gacos_minus_era5_mm: g - e,
            is_outlier,
        });
    }

    let provider = match provider_ids.len() {
        0 => None,
        1 => provider_ids.iter().next().cloned(),
        _ => Some("mixed".to_owned()),
    };
    let matched_epochs = pairs.len();

    Ok(WeatherCrosscheckResponse {
        ok: true,
        workspace_id: workspace_id.to_owned(),
        era5_source: era5_source.to_owned(),
        stats,
        pairs,
        outlier_epochs,
        attribution,
        provider,
        matched_epochs: Some(matched_epochs),
        total_requested_epochs: Some(total_requested_epochs),
        sampling_lat,
        sampling_lon,
    })
}

fn validate_or_insert_json_identity_field(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    expected: &str,
) -> Result<(), ShellError> {
    if let Some(existing) = obj.get(key) {
        let Some(existing_str) = existing.as_str() else {
            return Err(weather_err(
                "WEATHER_INVALID_PAYLOAD",
                format!("staged JSON field '{key}' must be a string"),
            ));
        };
        if existing_str != expected {
            return Err(weather_err(
                "WEATHER_INVALID_PAYLOAD",
                format!(
                    "staged JSON field '{key}' value '{existing_str}' conflicts with '{expected}'"
                ),
            ));
        }
    } else {
        obj.insert(key.to_owned(), serde_json::json!(expected));
    }
    Ok(())
}

fn stage_mintpy_era5_core(
    workspace_id: &str,
    workspace_root: &Path,
    request: &WeatherStageMintpyEra5Request,
) -> Result<WeatherStageMintpyEra5Response, ShellError> {
    let token = validate_epoch_token_utc(&request.epoch_token_utc)?;
    let epoch_utc = epoch_token_to_rfc3339(&token)?;
    let provider_id = request
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("arco_era5");
    let attribution = provider_attribution(provider_id)?;

    if let Some(bbox) = request.bbox {
        let _ = AoiBbox::from_array(bbox).map_err(map_weather_error)?;
    }
    if let Some(ztd) = request.ztd_mm {
        validate_physical_ztd_mm(ztd, "ztd_mm")?;
    }

    let mut effective_bbox: Option<[f64; 4]> = request.bbox;
    let mut effective_lat_lon: Option<(f64, f64)> = None;

    let payload_bytes: Vec<u8> = match request.payload_format {
        StagedPayloadFormat::Json => {
            let mut obj = match &request.payload_json {
                Some(serde_json::Value::Object(map)) => map.clone(),
                Some(other) => {
                    let mut map = serde_json::Map::new();
                    map.insert("data".to_owned(), other.clone());
                    map
                }
                None => {
                    return Err(weather_err(
                        "WEATHER_INVALID_REQUEST",
                        "payload_json is required when payload_format is json",
                    ));
                }
            };
            validate_or_insert_json_identity_field(&mut obj, "epoch_token_utc", &token)?;
            validate_or_insert_json_identity_field(&mut obj, "epoch_utc", &epoch_utc)?;
            validate_or_insert_json_identity_field(&mut obj, "provider_id", provider_id)?;
            validate_or_insert_json_identity_field(&mut obj, "attribution", attribution)?;
            if let Some(existing_bbox_val) = obj.get("bbox") {
                let payload_bbox = parse_strict_bbox_value(existing_bbox_val, "payload")?;
                if let Some(req_bbox) = request.bbox {
                    if !bbox_approx_eq(payload_bbox, req_bbox) {
                        return Err(weather_err(
                            "WEATHER_INVALID_PAYLOAD",
                            "staged JSON field 'bbox' conflicts with request bbox",
                        ));
                    }
                }
                effective_bbox = Some(payload_bbox);
            } else if let Some(req_bbox) = request.bbox {
                obj.insert("bbox".to_owned(), serde_json::json!(req_bbox));
                effective_bbox = Some(req_bbox);
            }
            let payload_ll = parse_strict_optional_lat_lon(&obj, "payload")?;
            if let (Some((la, lo)), Some(b)) = (payload_ll, effective_bbox) {
                if !point_in_bbox(la, lo, b) {
                    return Err(weather_err(
                        "WEATHER_INVALID_PAYLOAD",
                        "staged JSON lat/lon lies outside bbox",
                    ));
                }
            }
            effective_lat_lon = payload_ll;
            if let Some(existing_ztd) = obj.get("ztd_mm") {
                let Some(val) = existing_ztd.as_f64() else {
                    return Err(weather_err(
                        "WEATHER_INVALID_PAYLOAD",
                        "staged JSON field 'ztd_mm' must be numeric",
                    ));
                };
                validate_physical_ztd_mm(val, "staged JSON field 'ztd_mm'")?;
                if let Some(ztd) = request.ztd_mm {
                    if (val - ztd).abs() > 1e-6 {
                        return Err(weather_err(
                            "WEATHER_INVALID_PAYLOAD",
                            "staged JSON field 'ztd_mm' conflicts with request ztd_mm",
                        ));
                    }
                }
            } else if let Some(ztd) = request.ztd_mm {
                obj.insert("ztd_mm".to_owned(), serde_json::json!(ztd));
            }
            serde_json::to_vec_pretty(&serde_json::Value::Object(obj)).map_err(|err| {
                weather_err(
                    "WEATHER_IO_ERROR",
                    format!("failed to serialize staged ERA5 JSON: {err}"),
                )
            })?
        }
        StagedPayloadFormat::Grib2 | StagedPayloadFormat::Nc => {
            let b64 = request.payload_base64.as_deref().ok_or_else(|| {
                weather_err(
                    "WEATHER_INVALID_REQUEST",
                    "payload_base64 is required for binary staged ERA5 payloads",
                )
            })?;
            let trimmed = b64.trim();
            // Enforce size cap BEFORE base64 decoding / allocation.
            let max_b64_len = (MAX_STAGED_ERA5_BYTES.div_ceil(3)).saturating_mul(4);
            if trimmed.len() > max_b64_len {
                return Err(weather_err(
                    "WEATHER_QUOTA_EXCEEDED",
                    format!(
                        "base64 payload exceeds limit for {MAX_STAGED_ERA5_BYTES} decoded bytes"
                    ),
                ));
            }
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(trimmed)
                .map_err(|_| {
                    weather_err(
                        "WEATHER_INVALID_REQUEST",
                        "payload_base64 is not valid base64",
                    )
                })?;
            validate_binary_magic_bytes(request.payload_format, &decoded)?;
            decoded
        }
    };

    if payload_bytes.is_empty() {
        return Err(weather_err(
            "WEATHER_INVALID_REQUEST",
            "staged ERA5 payload must not be empty",
        ));
    }
    if payload_bytes.len() > MAX_STAGED_ERA5_BYTES {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            format!("staged ERA5 payload exceeds limit of {MAX_STAGED_ERA5_BYTES} bytes"),
        ));
    }

    let (root_canon, dest_dir) = ensure_confined_weather_era5_dir(workspace_root)?;
    let filename = format!("ERA5_{token}.{}", request.payload_format.ext());
    let sidecar_filename = format!("{filename}{SIDECAR_SUFFIX}");

    let mut hasher = Sha256::new();
    hasher.update(&payload_bytes);
    let sha256 = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    let staged_at_utc = Utc::now().to_rfc3339();
    let saved_path = write_exact_file_atomic_no_clobber(&dest_dir, &filename, &payload_bytes)?;
    let sidecar_json = serde_json::json!({
        "schema_version": 1,
        "provider_id": provider_id,
        "epoch_token_utc": token,
        "epoch_utc": epoch_utc,
        "filename": filename,
        "bytes_written": payload_bytes.len(),
        "sha256": sha256,
        "bbox": effective_bbox,
        "latitude": effective_lat_lon.map(|p| p.0),
        "longitude": effective_lat_lon.map(|p| p.1),
        "variables": request.variables,
        "ztd_mm": request.ztd_mm,
        "attribution": attribution,
        "staged_at_utc": staged_at_utc,
    });
    let sidecar_bytes = serde_json::to_vec_pretty(&sidecar_json).map_err(|err| {
        weather_err(
            "WEATHER_IO_ERROR",
            format!("failed to serialize sidecar JSON: {err}"),
        )
    })?;
    let sidecar_path =
        match write_exact_file_atomic_no_clobber(&dest_dir, &sidecar_filename, &sidecar_bytes) {
            Ok(path) => path,
            Err(err) => {
                let _ = fs::remove_file(&saved_path);
                return Err(err);
            }
        };

    let relative_path = saved_path
        .strip_prefix(&root_canon)
        .unwrap_or(&saved_path)
        .to_string_lossy()
        .replace('\\', "/");
    let sidecar_relative_path = sidecar_path
        .strip_prefix(&root_canon)
        .unwrap_or(&sidecar_path)
        .to_string_lossy()
        .replace('\\', "/");

    Ok(WeatherStageMintpyEra5Response {
        ok: true,
        workspace_id: workspace_id.to_owned(),
        epoch_token_utc: token,
        saved_path: windows_display_path(&saved_path)
            .to_string_lossy()
            .into_owned(),
        relative_path,
        sidecar_path: windows_display_path(&sidecar_path)
            .to_string_lossy()
            .into_owned(),
        sidecar_relative_path,
        filename,
        bytes_written: payload_bytes.len() as u64,
        sha256,
        provider_id: provider_id.to_owned(),
        attribution: attribution.to_owned(),
        staged_at_utc,
    })
}

fn plan_atmospheric_query_with_cds_status(
    request: &WeatherPlanQueryRequest,
    cds_status_fn: impl Fn() -> String,
) -> Result<WeatherPlanQueryResponse, ShellError> {
    let (aoi, epochs) = request.sounding.validate().map_err(map_weather_error)?;
    let pad_deg = request.pad_deg.unwrap_or(DEFAULT_AOI_PAD_DEG);
    let now = Utc::now();
    let cutoff = match request.arco_era5t_stop_utc.as_deref() {
        Some(raw) => Some(AcquisitionEpoch::parse(raw).map_err(map_weather_error)?.utc),
        None => None,
    };
    let ecmwf_model = request.ecmwf_model.unwrap_or(EcmwfModel::Ifs0p25);

    let mut epoch_routes = Vec::with_capacity(epochs.len());
    let mut arco_epochs = Vec::new();
    let mut ecmwf_epoch_count = 0usize;
    let mut cds_epoch_count = 0usize;
    for ep in &epochs {
        let tier =
            select_provider_tier_for_epoch(ep.utc, now, cutoff, request.sounding.preferred_tier);
        let (ecmwf_grib_url, ecmwf_index_url, ecmwf_files) = match tier {
            WeatherProviderTier::ArcoEra5 => {
                arco_epochs.push(ep.utc.to_rfc3339());
                (None, None, Vec::new())
            }
            WeatherProviderTier::EcmwfOpenData => {
                ecmwf_epoch_count += 1;
                let files = plan_ecmwf_files_for_epoch(
                    ep.utc,
                    now,
                    ecmwf_model,
                    &request.sounding.variables,
                )
                .map_err(map_weather_error)?;
                let first_grib = files.first().map(|f| f.grib_url.clone());
                let first_idx = files.first().map(|f| f.index_url.clone());
                (first_grib, first_idx, files)
            }
            WeatherProviderTier::CdsApiV2 => {
                cds_epoch_count += 1;
                (None, None, Vec::new())
            }
        };
        epoch_routes.push(WeatherEpochTierAssignment {
            epoch_utc: ep.utc.to_rfc3339(),
            tier,
            ecmwf_grib_url,
            ecmwf_index_url,
            ecmwf_files,
        });
    }

    let mut warnings = Vec::new();
    let arco_plan = if !arco_epochs.is_empty() {
        let mut sub_req = request.sounding.clone();
        sub_req.acquisition_epochs_utc = arco_epochs;
        let plan = plan_arco_era5_fetch(&sub_req, pad_deg).map_err(map_weather_error)?;
        if plan.spatial.crosses_lon_seam {
            warnings.push(
                "AOI crosses 0/360 longitude seam; ARCO-ERA5 spatial plan split into two slices"
                    .to_owned(),
            );
        }
        if request
            .sounding
            .variables
            .iter()
            .any(|v| v.is_pressure_level())
        {
            warnings.push(
                "3D ARCO-ERA5 pressure-level chunks include all 37 levels per timestep; full chunk bytes are budgeted"
                    .to_owned(),
            );
        }
        Some(plan)
    } else {
        None
    };

    if aoi.west > aoi.east {
        warnings.push(
            "AOI crosses antimeridian; CDS area_nwse unwraps east longitude by +360 deg".to_owned(),
        );
    }

    let cds_status = build_cds_cred_status(cds_status_fn());
    if cds_epoch_count > 0 && !cds_status.configured {
        warnings.push(
            "CDS API v2 epochs requested but no CDS API key is configured; configure a key or switch to zero-auth ARCO-ERA5 / ECMWF Open Data"
                .to_owned(),
        );
    }

    let estimated_total_bytes = arco_plan
        .as_ref()
        .map_or(0_u64, |plan| plan.estimated_total_bytes);

    let attribution =
        if !request.sounding.acquisition_epochs_utc.is_empty() && cds_epoch_count == epochs.len() {
            CDS_V2_ATTRIBUTION
        } else if ecmwf_epoch_count == epochs.len() {
            ECMWF_OPEN_DATA_ATTRIBUTION
        } else {
            ARCO_ERA5_ATTRIBUTION
        };

    Ok(WeatherPlanQueryResponse {
        ok: true,
        bbox: aoi.to_array(),
        cds_bbox_nwse: aoi.to_cds_nwse(),
        epoch_routes,
        arco_epoch_count: epochs.len() - ecmwf_epoch_count - cds_epoch_count,
        ecmwf_epoch_count,
        cds_epoch_count,
        arco_plan,
        estimated_total_bytes,
        cds_credential_configured: cds_status.configured,
        warnings,
        attribution: attribution.to_owned(),
    })
}

#[derive(Debug, Default, Deserialize)]
struct WeatherProjectIndexAuthView {
    #[serde(default)]
    entries: Vec<WeatherProjectIndexEntryAuthView>,
}

#[derive(Debug, Default, Deserialize)]
struct WeatherProjectIndexEntryAuthView {
    #[serde(default)]
    root_dir: String,
}

#[derive(Debug, Default, Deserialize)]
struct WeatherProjectManifestAuthView {
    #[serde(default)]
    linked_mintpy_workspace_dir: Option<String>,
    #[serde(default)]
    runs: Vec<WeatherProjectRunAuthView>,
}

#[derive(Debug, Default, Deserialize)]
struct WeatherProjectRunAuthView {
    #[serde(default)]
    workspace_dir: Option<String>,
}

fn read_non_symlink_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_symlink_or_reparse_point(&meta) || !meta.is_file() || meta.len() > MAX_SIDECAR_JSON_BYTES
    {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn canonicalize_project_auth_entry(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return None;
    }
    if crate::local_file_actions::sensitive_reason(path) {
        return None;
    }
    verify_ancestors_non_symlink(path).ok()?;
    let canon = fs::canonicalize(path).ok()?;
    if !canon.is_dir() || crate::local_file_actions::sensitive_reason(&canon) {
        return None;
    }
    Some(crate::acp_host::strip_windows_verbatim_prefix(&canon))
}

fn collect_project_authorized_workspaces(data_dir: &Path) -> Vec<PathBuf> {
    let index_path = data_dir.join(INSAR_PROJECTS_INDEX_FILENAME);
    let Some(index) = read_non_symlink_json_file::<WeatherProjectIndexAuthView>(&index_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in index.entries {
        let root_trimmed = entry.root_dir.trim();
        if root_trimmed.is_empty() || root_trimmed.contains('\0') {
            continue;
        }
        let Some(indexed_root_canon) = canonicalize_project_auth_entry(Path::new(root_trimmed))
        else {
            continue;
        };
        out.push(indexed_root_canon.clone());
        let manifest_path = indexed_root_canon.join(INSAR_PROJECT_MANIFEST_FILENAME);
        let Some(manifest) =
            read_non_symlink_json_file::<WeatherProjectManifestAuthView>(&manifest_path)
        else {
            continue;
        };
        // Never trust sidecar `root_dir` or paths escaping the indexed canonical project root.
        let mut push_if_descendant = |raw: Option<String>| {
            let Some(val) = raw else { return };
            let trimmed = val.trim();
            if trimmed.is_empty() || trimmed.contains('\0') {
                return;
            }
            if let Some(cand_canon) = canonicalize_project_auth_entry(Path::new(trimmed)) {
                if cand_canon != indexed_root_canon && cand_canon.starts_with(&indexed_root_canon) {
                    out.push(cand_canon);
                }
            }
        };
        push_if_descendant(manifest.linked_mintpy_workspace_dir);
        for run in manifest.runs {
            push_if_descendant(run.workspace_dir);
        }
    }
    out
}

fn is_authorized_project_workspace(data_dir: &Path, candidate_canon: &Path) -> bool {
    let normalized_candidate = crate::acp_host::strip_windows_verbatim_prefix(candidate_canon);
    collect_project_authorized_workspaces(data_dir)
        .into_iter()
        .any(|allowed| allowed == normalized_candidate)
}

fn resolve_authorized_workspace(
    app: &tauri::AppHandle,
    default_export_root: Option<&str>,
    explicit_ws_id: Option<&str>,
    explicit_ws_dir: Option<&str>,
) -> Result<(String, PathBuf), ShellError> {
    let agent_state = app.state::<AgentHostState>();

    // When an explicit workspace_dir is supplied, authorize ONLY exact canonical
    // matches against registered non-archived V2 workspaces, recorded
    // materialized InSAR workspaces (IfgManifestRuntimeState / Hyp3RuntimeState),
    // or indexed InSAR project roots / strict descendants (InsarProjectRuntimeState).
    // Never trust InsarMintpyRuntimeState.latest_status.workspace_dir cache.
    if let Some(raw_dir) = explicit_ws_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate_canon = canonicalize_confined_workspace_root(Path::new(raw_dir))?;
        let app_data_dir =
            crate::application::resolve_app_data_dir(&app.state::<ApplicationServiceState>());

        let registered_match = agent_state
            .application()
            .with_store(|store| {
                store
                    .list_workspaces(false)
                    .ok()
                    .and_then(|workspaces| {
                        workspaces.into_iter().find(|ws| {
                            !ws.archived
                                && ws.root_dir.as_deref().is_some_and(|r| {
                                    fs::canonicalize(r).is_ok_and(|c| c == candidate_canon)
                                })
                        })
                    })
                    .map(|ws| ws.workspace_id)
            })
            .ok()
            .flatten();
        if let Some(ws_id) = registered_match {
            return Ok((ws_id, candidate_canon));
        }

        let ifg_ok = app.try_state::<IfgManifestRuntimeState>().is_some_and(|s| {
            s.is_authorized_materialized_workspace(&app_data_dir, &candidate_canon)
        });
        if ifg_ok {
            return Ok(("insar_ifg_materialized".to_owned(), candidate_canon));
        }

        let hyp3_ok = app.try_state::<Hyp3RuntimeState>().is_some_and(|s| {
            s.is_authorized_materialized_workspace(&app_data_dir, &candidate_canon)
        });
        if hyp3_ok {
            return Ok(("insar_hyp3_materialized".to_owned(), candidate_canon));
        }

        let project_ok = app.try_state::<InsarProjectRuntimeState>().is_some()
            && is_authorized_project_workspace(&app_data_dir, &candidate_canon);
        if project_ok {
            return Ok(("insar_project_materialized".to_owned(), candidate_canon));
        }

        return Err(weather_err(
            "WEATHER_WORKSPACE_DENIED",
            "workspace_dir is not a registered V2 workspace or materialized InSAR workspace",
        ));
    }

    let data_root = agent_state.application().data_root();
    let clean_explicit = explicit_ws_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let active_fallback_ws_id = if clean_explicit.is_none() {
        agent_state
            .host()
            .ok()
            .and_then(|h| h.active_workspace_id())
    } else {
        None
    };
    agent_state
        .application()
        .with_store(|store| {
            resolve_explicit_or_active_workspace_for_egms(
                store,
                data_root.as_deref(),
                clean_explicit.as_deref(),
                active_fallback_ws_id.as_deref(),
                default_export_root,
            )
        })
        .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

// ---------------------------------------------------------------------------
// 5 Dedicated Tauri IPC Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn weather_catalog_status(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: Option<WeatherCatalogStatusRequest>,
) -> Result<WeatherCatalogStatusResponse, ShellError> {
    validate_application_window(&window)?;
    let probe_live = request.is_some_and(|r| r.probe_live);
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || {
        let meta_url = arco_era5_metadata_url();
        let cds_credentials = build_cds_cred_status(desktop_cds_status());
        let arco_era5_live_status = if probe_live {
            let cfg = production_weather_security_config(proxy_policy, 10);
            Some(probe_arco_live_metadata(&cfg, &meta_url))
        } else {
            None
        };
        Ok(WeatherCatalogStatusResponse {
            ok: true,
            datasets: builtin_weather_catalog(),
            cds_credentials,
            arco_era5_metadata_url: meta_url,
            default_attribution: ARCO_ERA5_ATTRIBUTION.to_owned(),
            arco_era5_live_status,
        })
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn weather_plan_atmospheric_query(
    window: WebviewWindow,
    _state: State<'_, ApplicationServiceState>,
    request: WeatherPlanQueryRequest,
) -> Result<WeatherPlanQueryResponse, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        plan_atmospheric_query_with_cds_status(&request, desktop_cds_status)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn weather_fetch_insar_sounding(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: WeatherFetchSoundingRequest,
) -> Result<WeatherFetchSoundingResponse, ShellError> {
    validate_application_window(&window)?;
    let proxy_policy = state.ordinary_proxy_policy();
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = production_weather_security_config(proxy_policy, DEFAULT_REQUEST_TIMEOUT_SECS);
        fetch_insar_sounding_with_cds_status(&request, &cfg, None, None, desktop_cds_status)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn weather_crosscheck_gacos_era5(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: WeatherCrosscheckRequest,
) -> Result<WeatherCrosscheckResponse, ShellError> {
    validate_application_window(&window)?;
    let default_export_root = crate::agent::default_agent_export_root(&state);
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (workspace_id, workspace_root) = resolve_authorized_workspace(
            &app,
            default_export_root.as_deref(),
            request.workspace_id.as_deref(),
            request.workspace_dir.as_deref(),
        )?;
        crosscheck_gacos_era5_core(&workspace_id, &workspace_root, &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn weather_stage_mintpy_era5(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: WeatherStageMintpyEra5Request,
) -> Result<WeatherStageMintpyEra5Response, ShellError> {
    validate_application_window(&window)?;
    let default_export_root = crate::agent::default_agent_export_root(&state);
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (workspace_id, workspace_root) = resolve_authorized_workspace(
            &app,
            default_export_root.as_deref(),
            request.workspace_id.as_deref(),
            request.workspace_dir.as_deref(),
        )?;
        let res = stage_mintpy_era5_core(&workspace_id, &workspace_root, &request)?;
        let agent_state = app.state::<AgentHostState>();
        let saved_path = PathBuf::from(&res.saved_path);
        let sidecar_path = PathBuf::from(&res.sidecar_path);
        agent_state.record_exported_file(saved_path.clone());
        agent_state.record_exported_file(sidecar_path);
        if let (Some(parent), Some(verified_dirs)) = (
            saved_path.parent(),
            app.try_state::<VerifiedLocalOutputDirectories>(),
        ) {
            verified_dirs.record(parent);
        }
        Ok(res)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn weather_list_staged_era5(
    window: WebviewWindow,
    state: State<'_, ApplicationServiceState>,
    request: WeatherListStagedEra5Request,
) -> Result<WeatherListStagedEra5Response, ShellError> {
    validate_application_window(&window)?;
    let default_export_root = crate::agent::default_agent_export_root(&state);
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (workspace_id, workspace_root) = resolve_authorized_workspace(
            &app,
            default_export_root.as_deref(),
            request.workspace_id.as_deref(),
            request.workspace_dir.as_deref(),
        )?;
        list_staged_era5_core(&workspace_id, &workspace_root)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

// ---------------------------------------------------------------------------
// Offline Unit Tests (isolated fake CDS status, loopback HTTP, temp workspaces)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread;

    fn temp_workspace(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-weather-ipc-{label}-{}-{}",
            std::process::id(),
            STAGING_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp workspace");
        dir
    }

    fn spawn_single_response_server(status: &str, body: &str) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        let addr = listener.local_addr().expect("local addr");
        let status = status.to_owned();
        let body = body.to_owned();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line) {
                    if n == 0 || line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), handle)
    }

    fn loopback_security_cfg() -> WeatherSecurityConfig {
        WeatherSecurityConfig {
            allow_loopback_http: true,
            timeout: Duration::from_secs(5),
            proxy_policy: ProxyPolicy::Direct,
            resolve_dns: false,
            allowed_hosts: vec!["127.0.0.1".to_owned(), "localhost".to_owned()],
        }
    }

    #[test]
    fn plan_query_handles_multi_epoch_ifs0p1_splits_and_aifs_ens() {
        let fake_cds_none = || "none".to_owned();

        // 1. Mixed ARCO + ECMWF with antimeridian & 3D pressure level warning
        let req = WeatherPlanQueryRequest {
            sounding: AtmosphericSoundingRequest {
                bbox: [178.5, -18.0, -179.0, -16.5],
                acquisition_epochs_utc: vec![
                    "2025-07-14T13:21:42Z".to_owned(),
                    "2027-01-02T00:00:00Z".to_owned(),
                ],
                variables: vec![AtmosphericVariable::Sp, AtmosphericVariable::ZPl],
                pressure_levels_hpa: Some(vec![850]),
                incidence_angle_deg: Some(38.0),
                preferred_tier: None,
            },
            pad_deg: None,
            arco_era5t_stop_utc: Some("2026-12-20T00:00:00Z".to_owned()),
            ecmwf_model: Some(EcmwfModel::Ifs0p1),
        };
        let plan = plan_atmospheric_query_with_cds_status(&req, fake_cds_none).expect("plan ok");
        assert_eq!(plan.arco_epoch_count, 1);
        assert_eq!(plan.ecmwf_epoch_count, 1);
        assert_eq!(plan.cds_bbox_nwse, [-16.5, 178.5, -18.0, 181.0]);
        assert!(plan.warnings.iter().any(|w| w.contains("antimeridian")));
        assert!(plan.warnings.iter().any(|w| w.contains("37 levels")));

        // Ifs0p1 with BOTH surface + pressure-level vars emits BOTH -sfc and -pl files
        let ecmwf_files = &plan.epoch_routes[1].ecmwf_files;
        assert_eq!(ecmwf_files.len(), 2);
        assert!(ecmwf_files
            .iter()
            .any(|f| f.grib_url.contains("-sfc.grib2")));
        assert!(ecmwf_files.iter().any(|f| f.grib_url.contains("-pl.grib2")));

        // 2. AifsEns0p25 uses enfo stream and cf product type cleanly
        let ens_req = WeatherPlanQueryRequest {
            sounding: AtmosphericSoundingRequest {
                bbox: [-122.5, 37.2, -121.8, 37.9],
                acquisition_epochs_utc: vec!["2026-12-31T18:00:00Z".to_owned()],
                variables: vec![AtmosphericVariable::Sp],
                pressure_levels_hpa: None,
                incidence_angle_deg: None,
                preferred_tier: Some(WeatherProviderTier::EcmwfOpenData),
            },
            pad_deg: None,
            arco_era5t_stop_utc: None,
            ecmwf_model: Some(EcmwfModel::AifsEns0p25),
        };
        let ens_plan =
            plan_atmospheric_query_with_cds_status(&ens_req, fake_cds_none).expect("ens plan ok");
        let ens_url = ens_plan.epoch_routes[0]
            .ecmwf_grib_url
            .as_deref()
            .expect("ens url");
        assert!(ens_url.contains("/enfo/"));
        assert!(ens_url.contains("-enfo-cf.grib2"));

        // 3. Future forecast epoch computes non-zero step_hours and rounds minutes/seconds cleanly
        let now = AcquisitionEpoch::parse("2026-12-31T00:00:00Z")
            .expect("now")
            .utc;
        let future = AcquisitionEpoch::parse("2027-01-01T12:00:00Z")
            .expect("future")
            .utc;
        let run = snap_epoch_to_ecmwf_run(future, now, EcmwfModel::Ifs0p25).expect("run");
        assert_eq!(run.step_hours, 36);

        let near_3h = AcquisitionEpoch::parse("2026-12-31T01:59:00Z")
            .expect("near 3h")
            .utc;
        let run_3h = snap_epoch_to_ecmwf_run(near_3h, now, EcmwfModel::Ifs0p25).expect("run 3h");
        assert_eq!(run_3h.step_hours, 3);
    }

    #[test]
    fn fetch_sounding_arco_and_ecmwf_keep_sfc_and_pl_ranges_and_honest_contract() {
        let fake_cds_none = || "none".to_owned();
        let zmetadata = serde_json::json!({
            "zarr_consolidated_format": 1,
            "metadata": {
                ".zattrs": {
                    "valid_time_start": "1940-01-01T00:00:00Z",
                    "valid_time_stop": "2026-10-01T00:00:00Z",
                    "valid_time_stop_era5t": "2026-12-20T00:00:00Z"
                },
                "surface_pressure/.zarray": {
                    "shape": [1000, 721, 1440],
                    "chunks": [1, 721, 1440],
                    "dtype": "<f4",
                    "dimension_separator": "."
                },
                "total_column_water_vapour/.zarray": {
                    "shape": [1000, 721, 1440],
                    "chunks": [1, 721, 1440],
                    "dtype": "<f4",
                    "dimension_separator": "."
                }
            }
        })
        .to_string();

        let (base, handle) = spawn_single_response_server("200 OK", &zmetadata);
        let cfg = loopback_security_cfg();
        let req = WeatherFetchSoundingRequest {
            sounding: AtmosphericSoundingRequest {
                bbox: [-122.5, 37.2, -121.8, 37.9],
                acquisition_epochs_utc: vec![
                    "2025-07-14T13:21:42Z".to_owned(),
                    "2025-07-26T13:21:42Z".to_owned(),
                ],
                variables: vec![AtmosphericVariable::Sp, AtmosphericVariable::Tcwv],
                pressure_levels_hpa: None,
                incidence_angle_deg: Some(38.0),
                preferred_tier: Some(WeatherProviderTier::ArcoEra5),
            },
            pad_deg: None,
            ecmwf_model: None,
            arco_era5t_stop_utc: Some("2026-12-20T00:00:00Z".to_owned()),
            surface_reference: Some(SurfaceAtmosphereInput {
                surface_pressure_hpa: Some(1013.25),
                tcwv_kg_m2: Some(25.0),
                t2m_k: Some(293.15),
                surface_elevation_m: Some(100.0),
                high_elevation_m: Some(1600.0),
                high_ztd_mm: Some(2050.0),
                aoi_relief_m: Some(1500.0),
                reference_ztd_mm: Some(2450.0),
                pressure_levels: None,
            }),
        };
        let meta_url = format!("{base}/.zmetadata");
        let resp =
            fetch_insar_sounding_with_cds_status(&req, &cfg, Some(&meta_url), None, fake_cds_none)
                .expect("ARCO metadata fetch succeeds");
        handle.join().expect("server thread finishes");

        assert_eq!(resp.provider_id, "arco_era5");
        assert_eq!(resp.plan_status, "metadata_probe_ok");
        assert!(!resp.observations_decoded);
        assert_eq!(resp.observation_source, "caller_surface_reference");
        assert_eq!(resp.epoch_results.len(), 2);
        assert!(resp
            .tropo
            .zhd_mm
            .is_some_and(|v| (2200.0..2400.0).contains(&v)));
        assert!(resp.tropo.ztd_mm.is_some());

        // ECMWF Open Data keeps BOTH sfc records and filtered pl records when pressure_levels_hpa is set!
        let index_jsonl = concat!(
            r#"{"param":"sp","levtype":"sfc","_offset":0,"_length":4096}"#,
            "\n",
            r#"{"param":"gh","levtype":"pl","levelist":"850","_offset":4096,"_length":2048}"#,
            "\n",
            r#"{"param":"gh","levtype":"pl","levelist":"500","_offset":6144,"_length":2048}"#,
            "\n"
        );
        let (ec_base, ec_handle) = spawn_single_response_server("200 OK", index_jsonl);
        let ec_req = WeatherFetchSoundingRequest {
            sounding: AtmosphericSoundingRequest {
                bbox: [-122.5, 37.2, -121.8, 37.9],
                acquisition_epochs_utc: vec!["2026-12-30T06:00:00Z".to_owned()],
                variables: vec![AtmosphericVariable::Sp, AtmosphericVariable::ZPl],
                pressure_levels_hpa: Some(vec![850]),
                incidence_angle_deg: None,
                preferred_tier: Some(WeatherProviderTier::EcmwfOpenData),
            },
            pad_deg: None,
            ecmwf_model: Some(EcmwfModel::Ifs0p25),
            arco_era5t_stop_utc: None,
            surface_reference: None,
        };
        let grib_url = format!("{ec_base}/run.grib2");
        let idx_url = format!("{ec_base}/run.index");
        let ec_resp = fetch_insar_sounding_with_cds_status(
            &ec_req,
            &cfg,
            None,
            Some((&grib_url, &idx_url)),
            fake_cds_none,
        )
        .expect("ECMWF index fetch succeeds");
        ec_handle.join().expect("ecmwf server thread finishes");

        assert_eq!(ec_resp.observation_source, "metadata_probe_only");
        assert!(!ec_resp.observations_decoded);
        assert_eq!(ec_resp.ecmwf_single_ranges.len(), 2);
        assert!(ec_resp.ecmwf_single_ranges.iter().any(|r| r.param == "sp"));
        assert!(ec_resp
            .ecmwf_single_ranges
            .iter()
            .any(|r| r.param == "gh" && r.levelist.as_deref() == Some("850")));
        assert_eq!(ec_resp.attribution, ECMWF_OPEN_DATA_ATTRIBUTION);
    }

    #[test]
    fn stage_mintpy_era5_enforces_identity_magic_bytes_no_clobber_and_symlinks() {
        let ws = temp_workspace("stage");

        // Conflicting embedded epoch_utc / attribution rejected
        let bad_conflict = WeatherStageMintpyEra5Request {
            workspace_id: Some("ws-test".to_owned()),
            workspace_dir: None,
            epoch_token_utc: "20250714_13".to_owned(),
            payload_format: StagedPayloadFormat::Json,
            payload_json: Some(serde_json::json!({
                "epoch_token_utc": "20990101_00",
                "ztd_mm": 2400.0
            })),
            payload_base64: None,
            bbox: None,
            variables: vec!["ztd".to_owned()],
            provider_id: Some("arco_era5".to_owned()),
            ztd_mm: Some(2400.0),
        };
        assert_eq!(
            stage_mintpy_era5_core("ws-test", &ws, &bad_conflict)
                .expect_err("must reject conflicting epoch_token_utc")
                .code,
            "WEATHER_INVALID_PAYLOAD"
        );

        // Invalid GRIB2 magic bytes rejected
        let bad_grib = WeatherStageMintpyEra5Request {
            workspace_id: Some("ws-test".to_owned()),
            workspace_dir: None,
            epoch_token_utc: "20250714_13".to_owned(),
            payload_format: StagedPayloadFormat::Grib2,
            payload_json: None,
            payload_base64: Some(base64::engine::general_purpose::STANDARD.encode(b"not-a-grib")),
            bbox: None,
            variables: vec!["sp".to_owned()],
            provider_id: Some("ecmwf_open_data".to_owned()),
            ztd_mm: None,
        };
        assert_eq!(
            stage_mintpy_era5_core("ws-test", &ws, &bad_grib)
                .expect_err("must reject invalid GRIB2 magic")
                .code,
            "WEATHER_INVALID_PAYLOAD"
        );

        // Valid ECMWF JSON gets ECMWF attribution (NOT ARCO attribution)
        let ok_ec = WeatherStageMintpyEra5Request {
            workspace_id: Some("ws-test".to_owned()),
            workspace_dir: None,
            epoch_token_utc: "20250714_13".to_owned(),
            payload_format: StagedPayloadFormat::Json,
            payload_json: Some(serde_json::json!({ "ztd_mm": 2415.0 })),
            payload_base64: None,
            bbox: Some([-122.5, 37.2, -121.8, 37.9]),
            variables: vec!["ztd".to_owned()],
            provider_id: Some("ecmwf_open_data".to_owned()),
            ztd_mm: Some(2415.0),
        };
        let staged = stage_mintpy_era5_core("ws-test", &ws, &ok_ec).expect("stage succeeds");
        assert_eq!(staged.provider_id, "ecmwf_open_data");
        assert_eq!(staged.attribution, ECMWF_OPEN_DATA_ATTRIBUTION);

        // Atomic non-overwrite rejects second write for same epoch
        assert_eq!(
            stage_mintpy_era5_core("ws-test", &ws, &ok_ec)
                .expect_err("must refuse overwriting existing staged file")
                .code,
            "WEATHER_FILE_EXISTS"
        );

        // Symlink inside weather/ERA5/ is rejected
        #[cfg(unix)]
        {
            let ws_sym = temp_workspace("stage-sym");
            let outside = temp_workspace("outside");
            fs::create_dir_all(ws_sym.join("weather")).expect("create weather dir");
            std::os::unix::fs::symlink(&outside, ws_sym.join("weather/ERA5")).expect("symlink");
            assert_eq!(
                stage_mintpy_era5_core("ws-sym", &ws_sym, &ok_ec)
                    .expect_err("must reject symlink staging directory")
                    .code,
                "WEATHER_SYMLINK_REJECTED"
            );
            let _ = fs::remove_dir_all(&ws_sym);
            let _ = fs::remove_dir_all(&outside);
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn crosscheck_gacos_era5_pairs_by_epoch_rejects_partial_coords_and_nodata() {
        let ws = temp_workspace("crosscheck");
        let gacos_dir = ws.join("gacos");
        fs::create_dir_all(&gacos_dir).expect("create gacos dir");

        let rsc = "WIDTH 2\nFILE_LENGTH 2\nX_FIRST -122.0\nY_FIRST 38.0\nX_STEP 0.5\nY_STEP -0.5\n";
        let values_m = [2.400_f32, 0.0_f32, 2.420_f32, 2.430_f32];
        let mut ztd_bytes = Vec::new();
        for v in values_m {
            ztd_bytes.extend_from_slice(&v.to_le_bytes());
        }
        fs::write(gacos_dir.join("20250714.ztd.rsc"), rsc).expect("write rsc 1");
        fs::write(gacos_dir.join("20250714.ztd"), &ztd_bytes).expect("write ztd 1");

        let values_m2 = [2.460_f32, 2.460_f32, 2.460_f32, 2.460_f32];
        let mut ztd_bytes2 = Vec::new();
        for v in values_m2 {
            ztd_bytes2.extend_from_slice(&v.to_le_bytes());
        }
        fs::write(gacos_dir.join("20250726.ztd.rsc"), rsc).expect("write rsc 2");
        fs::write(gacos_dir.join("20250726.ztd"), &ztd_bytes2).expect("write ztd 2");

        for (tok, ztd_mm) in [("20250714_13", 2405.0), ("20250726_13", 2420.0)] {
            stage_mintpy_era5_core(
                "ws-cc",
                &ws,
                &WeatherStageMintpyEra5Request {
                    workspace_id: Some("ws-cc".to_owned()),
                    workspace_dir: None,
                    epoch_token_utc: tok.to_owned(),
                    payload_format: StagedPayloadFormat::Json,
                    payload_json: Some(serde_json::json!({ "ztd_mm": ztd_mm })),
                    payload_base64: None,
                    bbox: Some([-123.0, 37.0, -121.0, 39.0]),
                    variables: vec!["ztd".to_owned()],
                    provider_id: Some("arco_era5".to_owned()),
                    ztd_mm: Some(ztd_mm),
                },
            )
            .expect("stage era5 json");
        }

        // Reversed staged file order still pairs strictly by epoch_utc!
        let cc = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
                workspace_dir: None,
                gacos_samples: vec![
                    WeatherGacosSampleSpec {
                        epoch_utc: "2025-07-14T13:00:00Z".to_owned(),
                        gacos_ztd_rel_path: "gacos/20250714.ztd".to_owned(),
                        gacos_rsc_rel_path: None,
                        latitude: Some(38.0),
                        longitude: Some(-122.0),
                    },
                    WeatherGacosSampleSpec {
                        epoch_utc: "2025-07-26T13:00:00Z".to_owned(),
                        gacos_ztd_rel_path: "gacos/20250726.ztd".to_owned(),
                        gacos_rsc_rel_path: None,
                        latitude: Some(38.0),
                        longitude: Some(-122.0),
                    },
                ],
                era5_ztd_mm: None,
                era5_staged_rel_paths: Some(vec![
                    "weather/ERA5/ERA5_20250726_13.json".to_owned(),
                    "weather/ERA5/ERA5_20250714_13.json".to_owned(),
                ]),
                total_stack_epochs: Some(4),
            },
        )
        .expect("epoch-verified crosscheck succeeds");
        assert_eq!(cc.era5_source, "staged_verified");
        assert_eq!(cc.matched_epochs, Some(2));
        assert_eq!(cc.total_requested_epochs, Some(4));
        assert_eq!(cc.pairs[0].era5_ztd_mm, 2405.0);
        assert_eq!(cc.pairs[1].era5_ztd_mm, 2420.0);
        assert_eq!(cc.stats.outlier_epoch_indices, vec![1]);

        // Zero-valued GACOS pixel is rejected as NoData
        let nodata_err = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
                workspace_dir: None,
                gacos_samples: vec![WeatherGacosSampleSpec {
                    epoch_utc: "2025-07-14T13:00:00Z".to_owned(),
                    gacos_ztd_rel_path: "gacos/20250714.ztd".to_owned(),
                    gacos_rsc_rel_path: None,
                    latitude: Some(38.0),
                    longitude: Some(-121.5),
                }],
                era5_ztd_mm: Some(vec![2400.0]),
                era5_staged_rel_paths: None,
                total_stack_epochs: None,
            },
        )
        .expect_err("must reject 0.0 NoData pixel");
        assert_eq!(nodata_err.code, "WEATHER_GACOS_NODATA");

        // Partial coordinate (lat without lon) is rejected
        let partial_err = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
                workspace_dir: None,
                gacos_samples: vec![WeatherGacosSampleSpec {
                    epoch_utc: "2025-07-14T13:00:00Z".to_owned(),
                    gacos_ztd_rel_path: "gacos/20250714.ztd".to_owned(),
                    gacos_rsc_rel_path: None,
                    latitude: Some(38.0),
                    longitude: None,
                }],
                era5_ztd_mm: Some(vec![2400.0]),
                era5_staged_rel_paths: None,
                total_stack_epochs: None,
            },
        )
        .expect_err("must reject partial coordinates");
        assert_eq!(partial_err.code, "WEATHER_INVALID_REQUEST");

        // Same-day multi-epoch reuse of one daily GACOS .ztd file is rejected
        let reuse_err = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
                workspace_dir: None,
                gacos_samples: vec![
                    WeatherGacosSampleSpec {
                        epoch_utc: "2025-07-14T06:00:00Z".to_owned(),
                        gacos_ztd_rel_path: "gacos/20250714.ztd".to_owned(),
                        gacos_rsc_rel_path: None,
                        latitude: Some(38.0),
                        longitude: Some(-122.0),
                    },
                    WeatherGacosSampleSpec {
                        epoch_utc: "2025-07-14T18:00:00Z".to_owned(),
                        gacos_ztd_rel_path: "gacos/20250714.ztd".to_owned(),
                        gacos_rsc_rel_path: None,
                        latitude: Some(38.0),
                        longitude: Some(-122.0),
                    },
                ],
                era5_ztd_mm: Some(vec![2400.0, 2405.0]),
                era5_staged_rel_paths: None,
                total_stack_epochs: None,
            },
        )
        .expect_err("must reject reusing one daily GACOS file for two epochs");
        assert_eq!(reuse_err.code, "WEATHER_AMBIGUOUS_GACOS_EPOCH");

        // Orphan ERA5 JSON without sibling .meta.json sidecar is rejected by crosscheck
        fs::write(
            ws.join("weather/ERA5/ERA5_20250714_15.json"),
            serde_json::json!({
                "epoch_utc": "2025-07-14T15:00:00Z",
                "provider_id": "arco_era5",
                "ztd_mm": 2405.0,
                "bbox": [-123.0, 37.0, -121.0, 39.0]
            })
            .to_string(),
        )
        .expect("write orphan json");
        let orphan_err = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
                workspace_dir: None,
                gacos_samples: vec![WeatherGacosSampleSpec {
                    epoch_utc: "2025-07-14T15:00:00Z".to_owned(),
                    gacos_ztd_rel_path: "gacos/20250714.ztd".to_owned(),
                    gacos_rsc_rel_path: None,
                    latitude: Some(38.0),
                    longitude: Some(-122.0),
                }],
                era5_ztd_mm: None,
                era5_staged_rel_paths: Some(vec!["weather/ERA5/ERA5_20250714_15.json".to_owned()]),
                total_stack_epochs: None,
            },
        )
        .expect_err("must reject orphan ERA5 JSON without .meta.json sidecar");
        assert_eq!(orphan_err.code, "WEATHER_INTEGRITY_MISMATCH");

        // Wrong-date GACOS .ztd filename is rejected fail-closed
        let wrong_date_err = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
                workspace_dir: None,
                gacos_samples: vec![WeatherGacosSampleSpec {
                    epoch_utc: "2025-07-14T13:00:00Z".to_owned(),
                    gacos_ztd_rel_path: "gacos/20250726.ztd".to_owned(),
                    gacos_rsc_rel_path: None,
                    latitude: Some(38.0),
                    longitude: Some(-122.0),
                }],
                era5_ztd_mm: Some(vec![2400.0]),
                era5_staged_rel_paths: None,
                total_stack_epochs: None,
            },
        )
        .expect_err("must reject mismatched GACOS .ztd calendar date");
        assert_eq!(wrong_date_err.code, "WEATHER_EPOCH_MISMATCH");

        // Mismatched explicit .rsc path is rejected fail-closed
        let wrong_rsc_err = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
                workspace_dir: None,
                gacos_samples: vec![WeatherGacosSampleSpec {
                    epoch_utc: "2025-07-14T13:00:00Z".to_owned(),
                    gacos_ztd_rel_path: "gacos/20250714.ztd".to_owned(),
                    gacos_rsc_rel_path: Some("gacos/20250726.ztd.rsc".to_owned()),
                    latitude: Some(38.0),
                    longitude: Some(-122.0),
                }],
                era5_ztd_mm: Some(vec![2400.0]),
                era5_staged_rel_paths: None,
                total_stack_epochs: None,
            },
        )
        .expect_err("must reject mismatched explicit .rsc path");
        assert_eq!(wrong_rsc_err.code, "WEATHER_INVALID_PAYLOAD");

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn secret_scrubber_redacts_cds_tokens_in_errors() {
        let fake_key = ["cds", "secret", "ipc", "001122"].join("-");
        let key = CdsApiKey::new(&fake_key).expect("valid fake key");
        let raw = format!("HTTP 403 PRIVATE-TOKEN: {fake_key} token={fake_key}");
        let scrubbed = scrub_weather_error(&raw, Some(&key));
        assert!(!scrubbed.contains(&fake_key));
        assert!(scrubbed.contains("[REDACTED]"));
    }

    #[test]
    fn gacos_short_reads_raw_negative_offset_ztd_range_and_provider_attribution() {
        // 1. Short-read reader returning 3, 5, 1, 3 bytes carries remainder cleanly across iterations.
        struct ChunkedReader<'a> {
            data: &'a [u8],
            pos: usize,
            steps: &'a [usize],
            step_idx: usize,
        }
        impl Read for ChunkedReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.pos >= self.data.len() {
                    return Ok(0);
                }
                let want = self.steps[self.step_idx % self.steps.len()];
                self.step_idx += 1;
                let n = want.min(buf.len()).min(self.data.len() - self.pos);
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        let mut raw = Vec::new();
        for v in [2.40_f32, -1.0_f32, 2.50_f32] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        // Raw negative sentinel (-1.0) MUST be rejected even with z_offset = 3.0!
        let meta_offset = GacosRscMeta {
            width: 3,
            height: 1,
            x_first: 0.0,
            y_first: 0.0,
            x_step: 1.0,
            y_step: -1.0,
            z_offset: 3.0,
            z_scale: 1.0,
        };
        assert!(decode_gacos_ztd_mm(-1.0_f32, &meta_offset).is_none());

        let meta_unit = GacosRscMeta {
            z_offset: 0.0,
            ..meta_offset
        };
        let mut reader = ChunkedReader {
            data: &raw,
            pos: 0,
            steps: &[3, 5, 1, 3],
            step_idx: 0,
        };
        let mean_mm = stream_gacos_mean_ztd_mm(&mut reader, raw.len() as u64, &meta_unit)
            .expect("short-read mean succeeds");
        assert!((mean_mm - 2450.0).abs() < 1e-3);

        // 2. ZTD physical range (0.0, 5000.0] enforced consistently on stage & crosscheck.
        assert!(validate_physical_ztd_mm(0.0, "ztd").is_err());
        assert!(validate_physical_ztd_mm(-10.0, "ztd").is_err());
        assert!(validate_physical_ztd_mm(5000.1, "ztd").is_err());
        assert!(validate_physical_ztd_mm(2400.0, "ztd").is_ok());

        // 3. Staged ECMWF attribution propagates into crosscheck response.
        let mut providers = BTreeSet::new();
        providers.insert("ecmwf_open_data".to_owned());
        assert_eq!(
            resolve_crosscheck_attribution(&providers),
            ECMWF_OPEN_DATA_ATTRIBUTION
        );
        assert_eq!(
            resolve_crosscheck_attribution(&BTreeSet::new()),
            CALLER_SUPPLIED_ATTRIBUTION
        );
    }

    #[test]
    fn parse_gacos_rsc_accepts_length_alias_and_key_equals_value_syntax() {
        let rsc = "WIDTH=4\nLENGTH=3\nX_FIRST=-122.0\nY_FIRST=38.0\nX_STEP=0.25\nY_STEP=-0.25\nZ_OFFSET=0.0\nZ_SCALE=1.0\nDATA_TYPE=FLOAT32\n";
        let meta = parse_gacos_rsc_text(rsc).expect("LENGTH alias and KEY=value parse");
        assert_eq!(meta.width, 4);
        assert_eq!(meta.height, 3);
        assert!((meta.x_first - (-122.0)).abs() < 1e-9);
        assert!((meta.y_first - 38.0).abs() < 1e-9);
        assert!((meta.x_step - 0.25).abs() < 1e-9);
        assert!((meta.y_step - (-0.25)).abs() < 1e-9);
        assert!((meta.z_scale - 1.0).abs() < 1e-9);
    }

    #[test]
    fn list_staged_era5_handles_gacos_cfg_rules_and_skips_invalid_entries() {
        let ws = temp_workspace("list-staged-era5");
        // Without smallbaselineApp.cfg -> default "GACOS"
        let res_no_cfg = list_staged_era5_core("ws-1", &ws).expect("list without cfg");
        assert_eq!(res_no_cfg.gacos_rel_dir.as_deref(), Some("GACOS"));
        assert!(!res_no_cfg.gacos_dir_outside_workspace);
        assert!(res_no_cfg.entries.is_empty());

        // With mintpy/smallbaselineApp.cfg omitting gacosDir -> "mintpy/GACOS"
        let mintpy_dir = ws.join("mintpy");
        fs::create_dir_all(&mintpy_dir).unwrap();
        let cfg_path = mintpy_dir.join("smallbaselineApp.cfg");
        fs::write(&cfg_path, "mintpy.troposphericDelay.method = gacos\n").unwrap();
        let res_auto_cfg = list_staged_era5_core("ws-1", &ws).expect("list auto cfg");
        assert_eq!(res_auto_cfg.gacos_rel_dir.as_deref(), Some("mintpy/GACOS"));
        assert!(!res_auto_cfg.gacos_dir_outside_workspace);

        // With gacosDir = ~/outside -> outside_workspace=true, gacos_rel_dir=None
        fs::write(
            &cfg_path,
            "mintpy.troposphericDelay.gacosDir = ~/outside_gacos\n",
        )
        .unwrap();
        let res_tilde = list_staged_era5_core("ws-1", &ws).expect("list tilde cfg");
        assert_eq!(res_tilde.gacos_rel_dir, None);
        assert!(res_tilde.gacos_dir_outside_workspace);

        // Populate valid (with sidecar via stage_mintpy_era5_core) + orphan + missing-provider + malformed ERA5 files
        fs::write(&cfg_path, "mintpy.troposphericDelay.gacosDir = ../GACOS\n").unwrap();
        stage_mintpy_era5_core(
            "ws-1",
            &ws,
            &WeatherStageMintpyEra5Request {
                workspace_id: Some("ws-1".to_owned()),
                workspace_dir: None,
                epoch_token_utc: "20250714_13".to_owned(),
                payload_format: StagedPayloadFormat::Json,
                payload_json: Some(serde_json::json!({
                    "ztd_mm": 2400.0,
                    "zwd_mm": 120.0,
                    "bbox": [-100.0, 19.0, -98.0, 20.0]
                })),
                payload_base64: None,
                bbox: Some([-100.0, 19.0, -98.0, 20.0]),
                variables: vec!["ztd".to_owned()],
                provider_id: Some("arco_era5".to_owned()),
                ztd_mm: Some(2400.0),
            },
        )
        .expect("stage valid entry with sidecar");
        let era5_dir = ws.join("weather").join("ERA5");
        fs::write(
            era5_dir.join("ERA5_20250714_14.json"),
            serde_json::json!({
                "epoch_utc": "2025-07-14T14:00:00Z",
                "ztd_mm": 2436.0
            })
            .to_string(),
        )
        .unwrap();
        fs::write(era5_dir.join("ERA5_20250714_15.json"), "{bad json").unwrap();
        // Orphan JSON with valid schema + provider but NO sibling .meta.json sidecar MUST be rejected
        fs::write(
            era5_dir.join("ERA5_20250714_16.json"),
            serde_json::json!({
                "epoch_utc": "2025-07-14T16:00:00Z",
                "provider_id": "arco_era5",
                "ztd_mm": 2410.0,
                "bbox": [-100.0, 19.0, -98.0, 20.0]
            })
            .to_string(),
        )
        .unwrap();

        let res_list = list_staged_era5_core("ws-1", &ws).expect("list staged files");
        assert_eq!(res_list.gacos_rel_dir.as_deref(), Some("GACOS"));
        assert_eq!(res_list.entries.len(), 1);
        assert_eq!(res_list.entries[0].provider, "arco_era5");
        assert_eq!(res_list.entries[0].zwd_mm, Some(120.0));
        assert!(res_list.warnings.len() >= 3);
        assert!(res_list
            .warnings
            .iter()
            .any(|w| w.contains("ERA5_20250714_16.json") && w.contains("sidecar")));

        // Literal quotes in gacosDir are NOT stripped (matches MintPy runtime chain verbatim)
        fs::write(
            &cfg_path,
            "mintpy.troposphericDelay.gacosDir = \"../GACOS\"\n",
        )
        .unwrap();
        let res_quoted = list_staged_era5_core("ws-1", &ws).expect("list quoted cfg");
        assert_eq!(
            res_quoted.gacos_rel_dir.as_deref(),
            Some("mintpy/\"../GACOS\"")
        );
        assert!(!res_quoted.gacos_dir_outside_workspace);

        // On POSIX, backslash inside a path component is rejected fail-closed
        #[cfg(unix)]
        {
            fs::write(&cfg_path, "mintpy.troposphericDelay.gacosDir = a\\b\n").unwrap();
            let res_bs = list_staged_era5_core("ws-1", &ws).expect("backslash cfg");
            assert_eq!(res_bs.gacos_rel_dir, None);
            assert!(res_bs.gacos_dir_outside_workspace);
        }

        // Symlink inside subdir/link/../GACOS MUST be rejected BEFORE resolving `..`
        #[cfg(unix)]
        {
            let ext_dir = temp_workspace("ext-gacos-link");
            let sub = mintpy_dir.join("subdir");
            fs::create_dir_all(&sub).unwrap();
            let _ = std::os::unix::fs::symlink(&ext_dir, sub.join("link"));
            fs::write(
                &cfg_path,
                "mintpy.troposphericDelay.gacosDir = subdir/link/../GACOS\n",
            )
            .unwrap();
            let res_sym = list_staged_era5_core("ws-1", &ws).expect("symlink cfg");
            assert_eq!(res_sym.gacos_rel_dir, None);
            assert!(res_sym.gacos_dir_outside_workspace);
            let _ = fs::remove_dir_all(&ext_dir);
        }

        // Tampered sidecar sha256 rejects file cleanly
        fs::write(&cfg_path, "mintpy.troposphericDelay.gacosDir = ../GACOS\n").unwrap();
        fs::write(
            era5_dir.join("ERA5_20250714_13.json.meta.json"),
            serde_json::json!({
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "filename": "ERA5_20250714_13.json",
                "epoch_utc": "2025-07-14T13:00:00Z",
                "bbox": [-100.0, 19.0, -98.0, 20.0]
            })
            .to_string(),
        )
        .unwrap();
        let res_tampered = list_staged_era5_core("ws-1", &ws).expect("tampered sidecar");
        assert!(res_tampered.entries.is_empty());
        assert!(res_tampered
            .warnings
            .iter()
            .any(|w| w.contains("sha256") || w.contains("sidecar")));

        // Stage rejects mismatched request-vs-payload bbox and malformed/partial lat/lon
        assert_eq!(
            stage_mintpy_era5_core(
                "ws-1",
                &ws,
                &WeatherStageMintpyEra5Request {
                    workspace_id: Some("ws-1".to_owned()),
                    workspace_dir: None,
                    epoch_token_utc: "20250714_18".to_owned(),
                    payload_format: StagedPayloadFormat::Json,
                    payload_json: Some(serde_json::json!({
                        "ztd_mm": 2400.0,
                        "bbox": [-120.0, 35.0, -119.0, 36.0]
                    })),
                    payload_base64: None,
                    bbox: Some([-100.0, 19.0, -98.0, 20.0]),
                    variables: vec!["ztd".to_owned()],
                    provider_id: Some("arco_era5".to_owned()),
                    ztd_mm: Some(2400.0),
                },
            )
            .expect_err("must reject mismatched request vs payload bbox")
            .code,
            "WEATHER_INVALID_PAYLOAD"
        );
        assert_eq!(
            stage_mintpy_era5_core(
                "ws-1",
                &ws,
                &WeatherStageMintpyEra5Request {
                    workspace_id: Some("ws-1".to_owned()),
                    workspace_dir: None,
                    epoch_token_utc: "20250714_19".to_owned(),
                    payload_format: StagedPayloadFormat::Json,
                    payload_json: Some(serde_json::json!({
                        "ztd_mm": 2400.0,
                        "lat": 19.5
                    })),
                    payload_base64: None,
                    bbox: Some([-100.0, 19.0, -98.0, 20.0]),
                    variables: vec!["ztd".to_owned()],
                    provider_id: Some("arco_era5".to_owned()),
                    ztd_mm: Some(2400.0),
                },
            )
            .expect_err("must reject partial lat without lon")
            .code,
            "WEATHER_INVALID_PAYLOAD"
        );
        assert_eq!(
            stage_mintpy_era5_core(
                "ws-1",
                &ws,
                &WeatherStageMintpyEra5Request {
                    workspace_id: Some("ws-1".to_owned()),
                    workspace_dir: None,
                    epoch_token_utc: "20250714_20".to_owned(),
                    payload_format: StagedPayloadFormat::Json,
                    payload_json: Some(serde_json::json!({
                        "ztd_mm": 2400.0,
                        "lat": "bad",
                        "lon": -99.0
                    })),
                    payload_base64: None,
                    bbox: Some([-100.0, 19.0, -98.0, 20.0]),
                    variables: vec!["ztd".to_owned()],
                    provider_id: Some("arco_era5".to_owned()),
                    ztd_mm: Some(2400.0),
                },
            )
            .expect_err("must reject malformed lat")
            .code,
            "WEATHER_INVALID_PAYLOAD"
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn crosscheck_sub_hour_bracketing_and_spatial_comparability() {
        let mut staged = BTreeMap::new();
        let t13 = DateTime::parse_from_rfc3339("2025-07-14T13:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let t14 = DateTime::parse_from_rfc3339("2025-07-14T14:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        staged.insert(
            t13,
            StagedEra5Entry {
                epoch_utc: t13,
                ztd_mm: 2400.0,
                zwd_mm: Some(120.0),
                los_delay_est_mm: None,
                lat: None,
                lon: None,
                bbox: Some([-100.0, 19.0, -98.0, 20.0]),
                provider_id: "arco_era5".to_owned(),
                sha256: "a".to_owned(),
            },
        );
        staged.insert(
            t14,
            StagedEra5Entry {
                epoch_utc: t14,
                ztd_mm: 2436.0,
                zwd_mm: Some(140.0),
                los_delay_est_mm: None,
                lat: None,
                lon: None,
                bbox: Some([-100.0, 19.0, -98.0, 20.0]),
                provider_id: "arco_era5".to_owned(),
                sha256: "b".to_owned(),
            },
        );

        let target = DateTime::parse_from_rfc3339("2025-07-14T13:21:42Z")
            .unwrap()
            .with_timezone(&Utc);
        let good_spec = WeatherGacosSampleSpec {
            epoch_utc: target.to_rfc3339(),
            gacos_ztd_rel_path: "GACOS/20250714.ztd".to_owned(),
            gacos_rsc_rel_path: None,
            latitude: Some(19.43),
            longitude: Some(-99.13),
        };
        let (interp, used) =
            resolve_staged_era5_for_epoch(target, &good_spec, &staged).expect("bracketed");
        let w = (21.0 * 60.0 + 42.0) / 3600.0;
        let expected = 2400.0 * (1.0 - w) + 2436.0 * w;
        assert!((interp - expected).abs() < 1e-6);
        assert_eq!(used.len(), 2);

        // Outside bbox -> WEATHER_SPATIAL_MISMATCH
        let bad_spec = WeatherGacosSampleSpec {
            latitude: Some(35.0),
            longitude: Some(139.0),
            ..good_spec.clone()
        };
        let err = resolve_staged_era5_for_epoch(target, &bad_spec, &staged).unwrap_err();
        assert_eq!(err.code, "WEATHER_SPATIAL_MISMATCH");

        // Missing upper bracket -> fail closed
        staged.remove(&t14);
        let err_missing = resolve_staged_era5_for_epoch(target, &good_spec, &staged).unwrap_err();
        assert_eq!(err_missing.code, "WEATHER_EPOCH_MISMATCH");

        // Mismatched provider across brackets -> fail closed
        staged.insert(
            t14,
            StagedEra5Entry {
                epoch_utc: t14,
                ztd_mm: 2436.0,
                zwd_mm: Some(140.0),
                los_delay_est_mm: None,
                lat: None,
                lon: None,
                bbox: Some([-100.0, 19.0, -98.0, 20.0]),
                provider_id: "ecmwf_open_data".to_owned(),
                sha256: "c".to_owned(),
            },
        );
        let err_prov = resolve_staged_era5_for_epoch(target, &good_spec, &staged).unwrap_err();
        assert_eq!(err_prov.code, "WEATHER_PROVIDER_MISMATCH");

        // Staged entry with NO spatial metadata -> fail closed
        staged.insert(
            t13,
            StagedEra5Entry {
                epoch_utc: t13,
                ztd_mm: 2400.0,
                zwd_mm: Some(120.0),
                los_delay_est_mm: None,
                lat: None,
                lon: None,
                bbox: None,
                provider_id: "arco_era5".to_owned(),
                sha256: "d".to_owned(),
            },
        );
        let err_nosp = resolve_staged_era5_for_epoch(t13, &good_spec, &staged).unwrap_err();
        assert_eq!(err_nosp.code, "WEATHER_SPATIAL_MISMATCH");
    }

    #[test]
    fn project_index_authorizes_adopted_root_and_descendants_and_rejects_forged_paths() {
        let data_dir = temp_workspace("proj_auth_data");
        let proj_root = data_dir.join("adopted_proj");
        let linked_inside = proj_root.join("linked_mintpy");
        let run_inside = proj_root.join("04_Inversion_Runs").join("run_01");
        let forged_root = data_dir.join("forged_root");
        let forged_linked = data_dir.join("forged_linked_outside");
        let forged_run = data_dir.join("forged_run_outside");
        let unregistered = data_dir.join("unregistered_dir");
        for dir in [
            &proj_root,
            &linked_inside,
            &run_inside,
            &forged_root,
            &forged_linked,
            &forged_run,
            &unregistered,
        ] {
            fs::create_dir_all(dir).expect("create test dir");
        }

        let index = serde_json::json!({
            "schema_version": 1,
            "entries": [
                {
                    "project_id": "adopted-1",
                    "name": "Adopted MintPy",
                    "root_dir": proj_root,
                    "updated_at": "2026-12-31T00:00:00Z"
                }
            ]
        });
        fs::write(
            data_dir.join(INSAR_PROJECTS_INDEX_FILENAME),
            serde_json::to_string(&index).expect("serialize index"),
        )
        .expect("write index");

        let manifest = serde_json::json!({
            "schema_version": 1,
            "project_id": "adopted-1",
            "name": "Adopted MintPy",
            "root_dir": forged_root,
            "linked_mintpy_workspace_dir": linked_inside,
            "runs": [
                { "workspace_dir": run_inside },
                { "workspace_dir": forged_run },
                { "workspace_dir": null }
            ]
        });
        fs::write(
            proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME),
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        // Adopted root and strict descendants pass authorization and weather_list_staged_era5 core.
        for allowed in [&proj_root, &linked_inside, &run_inside] {
            let canon = canonicalize_confined_workspace_root(allowed).expect("canon allowed");
            assert!(
                is_authorized_project_workspace(&data_dir, &canon),
                "expected allowed path to pass: {}",
                allowed.display()
            );
            let listed = list_staged_era5_core("insar_project_materialized", &canon)
                .expect("list staged era5 should succeed for authorized project root");
            assert!(listed.ok);
        }

        // Forged sidecar root_dir, outside linked/run dirs, and unregistered paths must fail closed.
        for denied in [&forged_root, &forged_linked, &forged_run, &unregistered] {
            let canon = canonicalize_confined_workspace_root(denied).expect("canon denied");
            assert!(
                !is_authorized_project_workspace(&data_dir, &canon),
                "expected denied path to be rejected: {}",
                denied.display()
            );
        }

        // Symlinked project root or symlinked manifest must be rejected fail-closed.
        #[cfg(unix)]
        {
            let link_root = data_dir.join("symlink_proj");
            std::os::unix::fs::symlink(&forged_root, &link_root).expect("create symlink root");
            let sym_index = serde_json::json!({
                "schema_version": 1,
                "entries": [{ "project_id": "sym-1", "root_dir": link_root }]
            });
            fs::write(
                data_dir.join(INSAR_PROJECTS_INDEX_FILENAME),
                serde_json::to_string(&sym_index).expect("serialize sym index"),
            )
            .expect("write sym index");
            let forged_canon = canonicalize_confined_workspace_root(&forged_root).expect("canon");
            assert!(!is_authorized_project_workspace(&data_dir, &forged_canon));

            // Symlinked manifest inside a real indexed root is ignored (no outside descendants).
            let real_index = serde_json::json!({
                "schema_version": 1,
                "entries": [{ "project_id": "real-1", "root_dir": proj_root }]
            });
            fs::write(
                data_dir.join(INSAR_PROJECTS_INDEX_FILENAME),
                serde_json::to_string(&real_index).expect("serialize real index"),
            )
            .expect("write real index");
            let _ = fs::remove_file(proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME));
            let ext_manifest = data_dir.join("ext_manifest.json");
            fs::write(
                &ext_manifest,
                serde_json::to_string(&serde_json::json!({
                    "linked_mintpy_workspace_dir": linked_inside
                }))
                .expect("serialize ext manifest"),
            )
            .expect("write ext manifest");
            std::os::unix::fs::symlink(
                &ext_manifest,
                proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME),
            )
            .expect("create symlink manifest");
            let linked_canon = canonicalize_confined_workspace_root(&linked_inside).expect("canon");
            assert!(!is_authorized_project_workspace(&data_dir, &linked_canon));
            assert!(is_authorized_project_workspace(
                &data_dir,
                &canonicalize_confined_workspace_root(&proj_root).expect("canon")
            ));
        }

        // Forged manifest with outside linked_mintpy_workspace_dir never leaks outside authorization.
        let _ = fs::remove_file(proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME));
        let manifest_outside_linked = serde_json::json!({
            "schema_version": 1,
            "linked_mintpy_workspace_dir": forged_linked,
            "runs": []
        });
        fs::write(
            proj_root.join(INSAR_PROJECT_MANIFEST_FILENAME),
            serde_json::to_string(&manifest_outside_linked).expect("serialize forged linked"),
        )
        .expect("write forged linked");
        let forged_linked_canon =
            canonicalize_confined_workspace_root(&forged_linked).expect("canon");
        assert!(!is_authorized_project_workspace(
            &data_dir,
            &forged_linked_canon
        ));

        let _ = fs::remove_dir_all(&data_dir);
    }
}
