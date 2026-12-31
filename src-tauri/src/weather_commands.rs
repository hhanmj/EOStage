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
//!   (`<workspace>/weather/ERA5/`) reject symlink ancestors, path traversal, and
//!   overwrite/clobber attempts, with RAII cleanup of partial staging files.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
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
    EcmwfStream, SingleFieldRangeRequest,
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

const MAX_REDIRECT_HOPS: usize = 3;
const MAX_GACOS_RSC_BYTES: u64 = 64 * 1024;
const MAX_GACOS_ZTD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_STAGED_JSON_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_STAGED_ERA5_BYTES: usize = 32 * 1024 * 1024;
const MAX_EPOCH_COUNT_STAGE: usize = 1;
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
pub struct WeatherEpochTierAssignment {
    pub epoch_utc: String,
    pub tier: WeatherProviderTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ecmwf_grib_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ecmwf_index_url: Option<String>,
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
pub struct WeatherFetchSoundingResponse {
    pub ok: bool,
    pub provider_tier: WeatherProviderTier,
    pub provider_id: String,
    pub bytes_fetched: u64,
    pub estimated_chunk_bytes: u64,
    pub epoch_count: usize,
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
    pub gacos_samples: Vec<WeatherGacosSampleSpec>,
    #[serde(default)]
    pub era5_ztd_mm: Option<Vec<f64>>,
    #[serde(default)]
    pub era5_staged_rel_paths: Option<Vec<String>>,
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
    pub stats: GacosEra5CrossCheck,
    pub pairs: Vec<WeatherCrosscheckEpochPair>,
    pub outlier_epochs: Vec<String>,
    pub attribution: String,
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
    pub attribution: String,
    pub staged_at_utc: String,
}

// ---------------------------------------------------------------------------
// Internal Helpers: Credential Status, HTTP Redirects, Confinement & Atomic I/O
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

fn snap_epoch_to_ecmwf_run(epoch: DateTime<Utc>, model: EcmwfModel) -> EcmwfForecastRun {
    let cycle_hour = (epoch.hour() / 6) * 6;
    let date_yyyymmdd = epoch.format("%Y%m%d").to_string();
    EcmwfForecastRun {
        date_yyyymmdd,
        cycle_hour: cycle_hour as u8,
        step_hours: 0,
        model,
        stream: EcmwfStream::Oper,
        product_type: None,
    }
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

fn fetch_insar_sounding_core(
    request: &WeatherFetchSoundingRequest,
    security_cfg: &WeatherSecurityConfig,
    arco_metadata_url_override: Option<&str>,
    ecmwf_index_url_override: Option<(&str, &str)>,
) -> Result<WeatherFetchSoundingResponse, ShellError> {
    let (aoi, epochs) = request.sounding.validate().map_err(map_weather_error)?;
    let pad_deg = request.pad_deg.unwrap_or(DEFAULT_AOI_PAD_DEG);
    let now = Utc::now();
    let primary_epoch = epochs
        .first()
        .map(|e| e.utc)
        .ok_or_else(|| weather_err("WEATHER_INVALID_REQUEST", "at least one epoch required"))?;
    let selected_tier =
        select_provider_tier_for_epoch(primary_epoch, now, None, request.sounding.preferred_tier);
    let (center_lat, _center_lon) = aoi.centroid();
    let tropo = compute_tropo_metrics(
        center_lat,
        request.sounding.incidence_angle_deg,
        request.surface_reference.as_ref(),
    )
    .map_err(map_weather_error)?;

    let mut budget = TransferBudget::new(MAX_TOTAL_TRANSFER_BYTES);
    let mut warnings = Vec::new();
    let retrieved_at_utc = now.to_rfc3339();

    match selected_tier {
        WeatherProviderTier::ArcoEra5 => {
            let plan =
                plan_arco_era5_fetch(&request.sounding, pad_deg).map_err(map_weather_error)?;
            let meta_url = arco_metadata_url_override.unwrap_or(plan.metadata_url.as_str());
            let (meta_bytes, _) = fetch_url_with_guardrails(
                meta_url,
                None,
                MAX_METADATA_BYTES,
                security_cfg,
                &mut budget,
            )
            .map_err(map_weather_error)?;
            let meta =
                parse_zarr_v2_consolidated_metadata(&meta_bytes).map_err(map_weather_error)?;
            let (matched_variables, missing_variables) =
                evaluate_arco_metadata_variables(&meta, &request.sounding.variables);
            if !missing_variables.is_empty() {
                warnings.push(format!(
                    "requested ARCO-ERA5 arrays missing in metadata: {}",
                    missing_variables.join(", ")
                ));
            }
            if let Some(stop) = meta.valid_time_stop_era5t.or(meta.valid_time_stop) {
                for ep in &epochs {
                    if ep.utc > stop {
                        warnings.push(format!(
                            "epoch {} exceeds ARCO-ERA5 metadata coverage stop {}; prefer ECMWF Open Data",
                            ep.utc.to_rfc3339(),
                            stop.to_rfc3339()
                        ));
                    }
                }
            }
            if tropo.ztd_mm.is_none() {
                warnings.push(
                    "numeric ZHD/ZWD/ZTD require surface_reference inputs or an external Zarr Blosc decoder"
                        .to_owned(),
                );
            }
            Ok(WeatherFetchSoundingResponse {
                ok: true,
                provider_tier: WeatherProviderTier::ArcoEra5,
                provider_id: "arco_era5".to_owned(),
                bytes_fetched: budget.used_bytes(),
                estimated_chunk_bytes: plan.estimated_total_bytes,
                epoch_count: epochs.len(),
                valid_time_start_utc: meta.valid_time_start.map(|dt| dt.to_rfc3339()),
                valid_time_stop_utc: meta.valid_time_stop.map(|dt| dt.to_rfc3339()),
                valid_time_stop_era5t_utc: meta.valid_time_stop_era5t.map(|dt| dt.to_rfc3339()),
                matched_variables,
                missing_variables,
                ecmwf_single_ranges: Vec::new(),
                tropo,
                warnings,
                attribution: ARCO_ERA5_ATTRIBUTION.to_owned(),
                retrieved_at_utc,
            })
        }
        WeatherProviderTier::EcmwfOpenData => {
            let model = request.ecmwf_model.unwrap_or(EcmwfModel::Ifs0p25);
            let split = if model.requires_level_split() {
                EcmwfLevelSplit::Surface
            } else {
                EcmwfLevelSplit::Combined
            };
            let run = snap_epoch_to_ecmwf_run(primary_epoch, model);
            let (default_grib, default_idx) =
                build_grib_and_index_urls(&run, split, EcmwfMirror::EcmwfPortal)
                    .map_err(map_weather_error)?;
            let (grib_url, idx_url) = match ecmwf_index_url_override {
                Some((g, i)) => (g, i),
                None => (default_grib.as_str(), default_idx.as_str()),
            };
            let (idx_bytes, _) = fetch_url_with_guardrails(
                idx_url,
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
            let short_names: Vec<&str> = request
                .sounding
                .variables
                .iter()
                .map(|v| v.ecmwf_short_name())
                .collect();
            let ranges = plan_single_range_requests(
                grib_url,
                &records,
                &short_names,
                None,
                request.sounding.pressure_levels_hpa.as_deref(),
            )
            .map_err(map_weather_error)?;
            let estimated_chunk_bytes: u64 = ranges
                .iter()
                .fold(0_u64, |acc, r| acc.saturating_add(r.length));
            let matched_set: BTreeSet<String> = ranges.iter().map(|r| r.param.clone()).collect();
            let mut matched_variables = Vec::new();
            let mut missing_variables = Vec::new();
            let mut seen = BTreeSet::new();
            for v in &request.sounding.variables {
                let s = v.ecmwf_short_name().to_owned();
                if !seen.insert(s.clone()) {
                    continue;
                }
                if matched_set.contains(&s) {
                    matched_variables.push(s);
                } else {
                    missing_variables.push(s);
                }
            }
            if request
                .sounding
                .variables
                .contains(&AtmosphericVariable::ZPl)
            {
                warnings.push(
                    "ECMWF Open Data geopotential height 'gh' is in gpm; convert via geopotential_from_gpm before refractivity integration"
                        .to_owned(),
                );
            }
            Ok(WeatherFetchSoundingResponse {
                ok: true,
                provider_tier: WeatherProviderTier::EcmwfOpenData,
                provider_id: "ecmwf_open_data".to_owned(),
                bytes_fetched: budget.used_bytes(),
                estimated_chunk_bytes,
                epoch_count: epochs.len(),
                valid_time_start_utc: None,
                valid_time_stop_utc: None,
                valid_time_stop_era5t_utc: None,
                matched_variables,
                missing_variables,
                ecmwf_single_ranges: ranges,
                tropo,
                warnings,
                attribution: ECMWF_OPEN_DATA_ATTRIBUTION.to_owned(),
                retrieved_at_utc,
            })
        }
        WeatherProviderTier::CdsApiV2 => {
            let status = build_cds_cred_status(desktop_cds_status());
            if !status.configured {
                return Err(weather_err(
                    "WEATHER_CDS_CREDENTIALS_MISSING",
                    format!(
                        "Copernicus CDS API v2 credentials are not configured (source: {}). Configure a key or use Tier 1A ARCO-ERA5 / Tier 1B ECMWF Open Data. {}",
                        status.source, CDS_V2_ATTRIBUTION
                    ),
                ));
            }
            Err(weather_err(
                "WEATHER_CDS_ASYNC_UNSUPPORTED",
                "CDS API v2 async job execution is opt-in and not executed synchronously in weather_fetch_insar_sounding; use ARCO-ERA5 or ECMWF Open Data for zero-auth instant access",
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Workspace Confinement, Symlink Checks & Atomic No-Clobber Staging Helpers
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
        if meta.file_type().is_symlink() {
            #[cfg(target_os = "macos")]
            if is_macos_system_root_alias(&prefix) {
                continue;
            }
            return Err(weather_err(
                "WEATHER_SYMLINK_REJECTED",
                "path contains a symlink ancestor",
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
                if meta.file_type().is_symlink() {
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
    if meta.file_type().is_symlink() || !meta.is_file() {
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
    let root_canon = canonicalize_confined_workspace_root(workspace_root)?;
    let mut cursor = root_canon.clone();
    for seg in WEATHER_DIR_SEGMENTS {
        cursor.push(seg);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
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
        if meta.file_type().is_symlink() || !meta.is_file() {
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

    match fs::hard_link(staging_path, &target_path) {
        Ok(()) => Ok(target_path),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(weather_err(
            "WEATHER_FILE_EXISTS",
            format!("destination '{filename}' already exists; refusing to overwrite"),
        )),
        Err(_) => {
            let mut src = fs::File::open(staging_path).map_err(|err| {
                weather_err(
                    "WEATHER_IO_ERROR",
                    format!("failed to open staging file for publish: {err}"),
                )
            })?;
            let mut dst = open_create_new_nofollow(&target_path).map_err(|err| {
                if err.kind() == io::ErrorKind::AlreadyExists {
                    weather_err(
                        "WEATHER_FILE_EXISTS",
                        format!("destination '{filename}' already exists; refusing to overwrite"),
                    )
                } else {
                    weather_err(
                        "WEATHER_IO_ERROR",
                        format!("failed to create destination file: {err}"),
                    )
                }
            })?;
            let copy_res = (|| -> io::Result<()> {
                io::copy(&mut src, &mut dst)?;
                dst.sync_all()
            })();
            if let Err(err) = copy_res {
                drop(dst);
                let _ = fs::remove_file(&target_path);
                return Err(weather_err(
                    "WEATHER_IO_ERROR",
                    format!("failed to publish staged ERA5 file: {err}"),
                ));
            }
            Ok(target_path)
        }
    }
}

// ---------------------------------------------------------------------------
// Offline GACOS .ztd / .ztd.rsc Reader
// ---------------------------------------------------------------------------

struct GacosRscMeta {
    width: usize,
    height: usize,
    x_first: f64,
    y_first: f64,
    x_step: f64,
    y_step: f64,
}

fn parse_gacos_rsc_text(text: &str) -> Result<GacosRscMeta, ShellError> {
    let mut width: Option<usize> = None;
    let mut height: Option<usize> = None;
    let mut x_first: Option<f64> = None;
    let mut y_first: Option<f64> = None;
    let mut x_step: Option<f64> = None;
    let mut y_step: Option<f64> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(key), Some(val)) = (parts.next(), parts.next()) else {
            continue;
        };
        match key.to_ascii_uppercase().as_str() {
            "WIDTH" => width = val.parse::<usize>().ok(),
            "FILE_LENGTH" => height = val.parse::<usize>().ok(),
            "X_FIRST" => x_first = val.parse::<f64>().ok(),
            "Y_FIRST" => y_first = val.parse::<f64>().ok(),
            "X_STEP" => x_step = val.parse::<f64>().ok(),
            "Y_STEP" => y_step = val.parse::<f64>().ok(),
            _ => {}
        }
    }

    let width =
        width.ok_or_else(|| weather_err("WEATHER_GACOS_PARSE", "missing WIDTH in .ztd.rsc"))?;
    let height = height
        .ok_or_else(|| weather_err("WEATHER_GACOS_PARSE", "missing FILE_LENGTH in .ztd.rsc"))?;
    let x_first =
        x_first.ok_or_else(|| weather_err("WEATHER_GACOS_PARSE", "missing X_FIRST in .ztd.rsc"))?;
    let y_first =
        y_first.ok_or_else(|| weather_err("WEATHER_GACOS_PARSE", "missing Y_FIRST in .ztd.rsc"))?;
    let x_step =
        x_step.ok_or_else(|| weather_err("WEATHER_GACOS_PARSE", "missing X_STEP in .ztd.rsc"))?;
    let y_step =
        y_step.ok_or_else(|| weather_err("WEATHER_GACOS_PARSE", "missing Y_STEP in .ztd.rsc"))?;

    if width == 0 || height == 0 {
        return Err(weather_err(
            "WEATHER_GACOS_PARSE",
            "GACOS raster dimensions must be positive",
        ));
    }
    if !(x_first.is_finite() && y_first.is_finite() && x_step.is_finite() && y_step.is_finite())
        || x_step == 0.0
        || y_step == 0.0
    {
        return Err(weather_err(
            "WEATHER_GACOS_PARSE",
            "GACOS georeferencing values must be finite and steps non-zero",
        ));
    }
    Ok(GacosRscMeta {
        width,
        height,
        x_first,
        y_first,
        x_step,
        y_step,
    })
}

fn read_bounded_file_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, ShellError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        weather_err(
            "WEATHER_FILE_NOT_FOUND",
            format!("failed to stat file: {err}"),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(weather_err(
            "WEATHER_SYMLINK_REJECTED",
            "refusing to read symlink or non-regular file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            format!("file exceeds limit of {max_bytes} bytes"),
        ));
    }
    let file = fs::File::open(path)
        .map_err(|err| weather_err("WEATHER_IO_ERROR", format!("failed to open file: {err}")))?;
    let mut out = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|err| weather_err("WEATHER_IO_ERROR", format!("failed to read file: {err}")))?;
    if (out.len() as u64) > max_bytes {
        return Err(weather_err(
            "WEATHER_QUOTA_EXCEEDED",
            format!("file read exceeded limit of {max_bytes} bytes"),
        ));
    }
    Ok(out)
}

fn read_gacos_sample_ztd_mm(
    workspace_root_canon: &Path,
    spec: &WeatherGacosSampleSpec,
) -> Result<f64, ShellError> {
    let ztd_path = resolve_confined_relative_file(workspace_root_canon, &spec.gacos_ztd_rel_path)?;
    let rsc_rel = spec
        .gacos_rsc_rel_path
        .clone()
        .unwrap_or_else(|| format!("{}.rsc", spec.gacos_ztd_rel_path.trim()));
    let rsc_path = resolve_confined_relative_file(workspace_root_canon, &rsc_rel)?;

    let rsc_bytes = read_bounded_file_bytes(&rsc_path, MAX_GACOS_RSC_BYTES)?;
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
    let ztd_bytes = read_bounded_file_bytes(&ztd_path, expected_bytes)?;
    if (ztd_bytes.len() as u64) != expected_bytes {
        return Err(weather_err(
            "WEATHER_GACOS_PARSE",
            format!(
                "GACOS .ztd byte size mismatch: expected {expected_bytes}, got {}",
                ztd_bytes.len()
            ),
        ));
    }

    if let (Some(lat), Some(lon)) = (spec.latitude, spec.longitude) {
        if !(lat.is_finite() && lon.is_finite()) {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                "GACOS sampling coordinates must be finite",
            ));
        }
        let col = ((lon - meta.x_first) / meta.x_step).round() as isize;
        let row = ((lat - meta.y_first) / meta.y_step).round() as isize;
        if col < 0 || row < 0 || (col as usize) >= meta.width || (row as usize) >= meta.height {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                format!("coordinate ({lat}, {lon}) falls outside GACOS grid bounds"),
            ));
        }
        let offset = ((row as usize) * meta.width + (col as usize)) * 4;
        let sample_m = f32::from_le_bytes([
            ztd_bytes[offset],
            ztd_bytes[offset + 1],
            ztd_bytes[offset + 2],
            ztd_bytes[offset + 3],
        ]) as f64;
        if !sample_m.is_finite() {
            return Err(weather_err(
                "WEATHER_GACOS_PARSE",
                "non-finite GACOS ZTD sample value",
            ));
        }
        Ok(sample_m * 1000.0)
    } else {
        let mut sum = 0.0_f64;
        let mut count = 0usize;
        for &chunk in ztd_bytes.as_chunks::<4>().0 {
            let val_m = f32::from_le_bytes(chunk) as f64;
            if val_m.is_finite() && val_m > 0.0 {
                sum += val_m * 1000.0;
                count += 1;
            }
        }
        if count == 0 {
            return Err(weather_err(
                "WEATHER_GACOS_PARSE",
                "GACOS .ztd grid contains no finite positive samples",
            ));
        }
        Ok(sum / (count as f64))
    }
}

fn read_staged_era5_ztd_mm(workspace_root_canon: &Path, rel_path: &str) -> Result<f64, ShellError> {
    let resolved = resolve_confined_relative_file(workspace_root_canon, rel_path)?;
    let bytes = read_bounded_file_bytes(&resolved, MAX_STAGED_JSON_READ_BYTES)?;
    let val: serde_json::Value = serde_json::from_slice(&bytes).map_err(|err| {
        weather_err(
            "WEATHER_METADATA_ERROR",
            format!("invalid staged ERA5 JSON: {err}"),
        )
    })?;
    let ztd = val
        .get("ztd_mm")
        .or_else(|| val.pointer("/tropo/ztd_mm"))
        .and_then(serde_json::Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| {
            weather_err(
                "WEATHER_METADATA_ERROR",
                "staged ERA5 file does not contain finite ztd_mm",
            )
        })?;
    Ok(ztd)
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
    let root_canon = canonicalize_confined_workspace_root(workspace_root)?;

    let mut gacos_ztd_mm = Vec::with_capacity(request.gacos_samples.len());
    let mut epochs = Vec::with_capacity(request.gacos_samples.len());
    for spec in &request.gacos_samples {
        let ep = AcquisitionEpoch::parse(&spec.epoch_utc).map_err(map_weather_error)?;
        epochs.push(ep.utc.to_rfc3339());
        gacos_ztd_mm.push(read_gacos_sample_ztd_mm(&root_canon, spec)?);
    }

    let era5_ztd_mm: Vec<f64> = if let Some(explicit) = &request.era5_ztd_mm {
        explicit.clone()
    } else if let Some(staged_paths) = &request.era5_staged_rel_paths {
        if staged_paths.len() != request.gacos_samples.len() {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                "era5_staged_rel_paths length must match gacos_samples length",
            ));
        }
        let mut vals = Vec::with_capacity(staged_paths.len());
        for rel in staged_paths {
            vals.push(read_staged_era5_ztd_mm(&root_canon, rel)?);
        }
        vals
    } else {
        return Err(weather_err(
            "WEATHER_INVALID_REQUEST",
            "either era5_ztd_mm or era5_staged_rel_paths must be provided",
        ));
    };

    let stats = crosscheck_gacos_vs_era5(&gacos_ztd_mm, &era5_ztd_mm).map_err(map_weather_error)?;
    let outlier_set: BTreeSet<usize> = stats.outlier_epoch_indices.iter().copied().collect();
    let mut pairs = Vec::with_capacity(epochs.len());
    let mut outlier_epochs = Vec::new();
    for (idx, ((epoch_utc, &g), &e)) in epochs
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

    Ok(WeatherCrosscheckResponse {
        ok: true,
        workspace_id: workspace_id.to_owned(),
        stats,
        pairs,
        outlier_epochs,
        attribution: ARCO_ERA5_ATTRIBUTION.to_owned(),
    })
}

fn stage_mintpy_era5_core(
    workspace_id: &str,
    workspace_root: &Path,
    request: &WeatherStageMintpyEra5Request,
) -> Result<WeatherStageMintpyEra5Response, ShellError> {
    let token = validate_epoch_token_utc(&request.epoch_token_utc)?;
    if let Some(bbox) = request.bbox {
        let _ = AoiBbox::from_array(bbox).map_err(map_weather_error)?;
    }
    if let Some(ztd) = request.ztd_mm {
        if !ztd.is_finite() || ztd < 0.0 {
            return Err(weather_err(
                "WEATHER_INVALID_REQUEST",
                "ztd_mm must be finite and non-negative",
            ));
        }
    }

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
            if let Some(ztd) = request.ztd_mm {
                obj.entry("ztd_mm".to_owned())
                    .or_insert_with(|| serde_json::json!(ztd));
            }
            obj.entry("epoch_token_utc".to_owned())
                .or_insert_with(|| serde_json::json!(token));
            obj.entry("attribution".to_owned())
                .or_insert_with(|| serde_json::json!(ARCO_ERA5_ATTRIBUTION));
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
            base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|_| {
                    weather_err(
                        "WEATHER_INVALID_REQUEST",
                        "payload_base64 is not valid base64",
                    )
                })?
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
    let _ = MAX_EPOCH_COUNT_STAGE;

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
    let epoch_naive = NaiveDateTime::parse_from_str(&format!("{token}0000"), "%Y%m%d_%H%M%S")
        .map_err(|_| {
            weather_err(
                "WEATHER_INVALID_EPOCH_TOKEN",
                "failed to format epoch_token_utc as UTC timestamp",
            )
        })?;
    let epoch_utc = epoch_naive.and_utc().to_rfc3339();

    let saved_path = write_exact_file_atomic_no_clobber(&dest_dir, &filename, &payload_bytes)?;
    let sidecar_json = serde_json::json!({
        "schema_version": 1,
        "provider_id": request.provider_id.as_deref().unwrap_or("arco_era5"),
        "epoch_token_utc": token,
        "epoch_utc": epoch_utc,
        "filename": filename,
        "bytes_written": payload_bytes.len(),
        "sha256": sha256,
        "bbox": request.bbox,
        "variables": request.variables,
        "ztd_mm": request.ztd_mm,
        "attribution": ARCO_ERA5_ATTRIBUTION,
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
        saved_path: saved_path.to_string_lossy().into_owned(),
        relative_path,
        sidecar_path: sidecar_path.to_string_lossy().into_owned(),
        sidecar_relative_path,
        filename,
        bytes_written: payload_bytes.len() as u64,
        sha256,
        attribution: ARCO_ERA5_ATTRIBUTION.to_owned(),
        staged_at_utc,
    })
}

fn plan_atmospheric_query_core(
    request: &WeatherPlanQueryRequest,
) -> Result<WeatherPlanQueryResponse, ShellError> {
    let (aoi, epochs) = request.sounding.validate().map_err(map_weather_error)?;
    let pad_deg = request.pad_deg.unwrap_or(DEFAULT_AOI_PAD_DEG);
    let now = Utc::now();
    let cutoff = match request.arco_era5t_stop_utc.as_deref() {
        Some(raw) => Some(AcquisitionEpoch::parse(raw).map_err(map_weather_error)?.utc),
        None => None,
    };
    let ecmwf_model = request.ecmwf_model.unwrap_or(EcmwfModel::Ifs0p25);
    let ecmwf_split = if ecmwf_model.requires_level_split() {
        EcmwfLevelSplit::Surface
    } else {
        EcmwfLevelSplit::Combined
    };

    let mut epoch_routes = Vec::with_capacity(epochs.len());
    let mut arco_epochs = Vec::new();
    let mut ecmwf_epoch_count = 0usize;
    let mut cds_epoch_count = 0usize;
    for ep in &epochs {
        let tier =
            select_provider_tier_for_epoch(ep.utc, now, cutoff, request.sounding.preferred_tier);
        let (ecmwf_grib_url, ecmwf_index_url) = match tier {
            WeatherProviderTier::ArcoEra5 => {
                arco_epochs.push(ep.utc.to_rfc3339());
                (None, None)
            }
            WeatherProviderTier::EcmwfOpenData => {
                ecmwf_epoch_count += 1;
                let run = snap_epoch_to_ecmwf_run(ep.utc, ecmwf_model);
                let (grib, idx) =
                    build_grib_and_index_urls(&run, ecmwf_split, EcmwfMirror::EcmwfPortal)
                        .map_err(map_weather_error)?;
                (Some(grib), Some(idx))
            }
            WeatherProviderTier::CdsApiV2 => {
                cds_epoch_count += 1;
                (None, None)
            }
        };
        epoch_routes.push(WeatherEpochTierAssignment {
            epoch_utc: ep.utc.to_rfc3339(),
            tier,
            ecmwf_grib_url,
            ecmwf_index_url,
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

    let cds_status = build_cds_cred_status(desktop_cds_status());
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

fn resolve_authorized_workspace(
    app: &tauri::AppHandle,
    default_export_root: Option<&str>,
    explicit_ws_id: Option<&str>,
) -> Result<(String, PathBuf), ShellError> {
    let agent_state = app.state::<AgentHostState>();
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
    tauri::async_runtime::spawn_blocking(move || plan_atmospheric_query_core(&request))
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
        fetch_insar_sounding_core(&request, &cfg, None, None)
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
        )?;
        let res = stage_mintpy_era5_core(&workspace_id, &workspace_root, &request)?;
        let agent_state = app.state::<AgentHostState>();
        agent_state.record_exported_file(PathBuf::from(&res.saved_path));
        agent_state.record_exported_file(PathBuf::from(&res.sidecar_path));
        Ok(res)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

// ---------------------------------------------------------------------------
// Offline Unit Tests (loopback HTTP, temp workspaces, symlink escapes)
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
    fn plan_query_validates_routing_and_warns_for_pl_and_antimeridian() {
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
            ecmwf_model: Some(EcmwfModel::Ifs0p25),
        };
        let plan = plan_atmospheric_query_core(&req).expect("plan succeeds");
        assert!(plan.ok);
        assert_eq!(plan.arco_epoch_count, 1);
        assert_eq!(plan.ecmwf_epoch_count, 1);
        assert_eq!(plan.cds_epoch_count, 0);
        assert_eq!(plan.cds_bbox_nwse, [-16.5, 178.5, -18.0, 181.0]);
        assert!(plan.arco_plan.is_some());
        assert!(plan.epoch_routes[1].ecmwf_index_url.is_some());
        assert!(plan.warnings.iter().any(|w| w.contains("antimeridian")));
        assert!(plan.warnings.iter().any(|w| w.contains("37 levels")));
    }

    #[test]
    fn fetch_sounding_arco_and_ecmwf_via_loopback_and_computes_tropo_physics() {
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
                acquisition_epochs_utc: vec!["2025-07-14T13:21:42Z".to_owned()],
                variables: vec![AtmosphericVariable::Sp, AtmosphericVariable::Tcwv],
                pressure_levels_hpa: None,
                incidence_angle_deg: Some(38.0),
                preferred_tier: Some(WeatherProviderTier::ArcoEra5),
            },
            pad_deg: None,
            ecmwf_model: None,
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
        let resp = fetch_insar_sounding_core(&req, &cfg, Some(&meta_url), None)
            .expect("ARCO metadata fetch succeeds");
        handle.join().expect("server thread finishes");

        assert_eq!(resp.provider_id, "arco_era5");
        assert_eq!(resp.matched_variables.len(), 2);
        assert!(resp.missing_variables.is_empty());
        assert!(resp
            .tropo
            .zhd_mm
            .is_some_and(|v| (2200.0..2400.0).contains(&v)));
        assert!(resp
            .tropo
            .zwd_mm
            .is_some_and(|v| (100.0..250.0).contains(&v)));
        assert!(resp.tropo.ztd_mm.is_some());
        assert!(resp.tropo.los_delay_est_mm.is_some());
        assert!(resp.tropo.stratified.is_some());
        assert_eq!(resp.attribution, ARCO_ERA5_ATTRIBUTION);

        // Tier 1B ECMWF Open Data .index single-range planning
        let index_jsonl = concat!(
            r#"{"param":"sp","levtype":"sfc","_offset":0,"_length":4096}"#,
            "\n",
            r#"{"param":"tcwv","levtype":"sfc","_offset":4096,"_length":2048}"#,
            "\n"
        );
        let (ec_base, ec_handle) = spawn_single_response_server("200 OK", index_jsonl);
        let ec_req = WeatherFetchSoundingRequest {
            sounding: AtmosphericSoundingRequest {
                bbox: [-122.5, 37.2, -121.8, 37.9],
                acquisition_epochs_utc: vec!["2026-12-30T06:00:00Z".to_owned()],
                variables: vec![AtmosphericVariable::Sp, AtmosphericVariable::Tcwv],
                pressure_levels_hpa: None,
                incidence_angle_deg: None,
                preferred_tier: Some(WeatherProviderTier::EcmwfOpenData),
            },
            pad_deg: None,
            ecmwf_model: Some(EcmwfModel::Ifs0p25),
            surface_reference: None,
        };
        let grib_url = format!("{ec_base}/run.grib2");
        let idx_url = format!("{ec_base}/run.index");
        let ec_resp = fetch_insar_sounding_core(&ec_req, &cfg, None, Some((&grib_url, &idx_url)))
            .expect("ECMWF index fetch succeeds");
        ec_handle.join().expect("ecmwf server thread finishes");

        assert_eq!(ec_resp.provider_id, "ecmwf_open_data");
        assert_eq!(ec_resp.ecmwf_single_ranges.len(), 2);
        assert_eq!(ec_resp.estimated_chunk_bytes, 6144);
        assert_eq!(ec_resp.attribution, ECMWF_OPEN_DATA_ATTRIBUTION);
    }

    #[test]
    fn stage_mintpy_era5_enforces_epoch_token_atomic_no_clobber_and_symlink_rejection() {
        let ws = temp_workspace("stage");

        for bad in [
            "../escape",
            "20250714",
            "20250714_25",
            "20250230_12",
            "20250714_12;rm",
        ] {
            assert!(validate_epoch_token_utc(bad).is_err(), "must reject {bad}");
        }

        let req = WeatherStageMintpyEra5Request {
            workspace_id: Some("ws-test".to_owned()),
            epoch_token_utc: "20250714_13".to_owned(),
            payload_format: StagedPayloadFormat::Json,
            payload_json: Some(serde_json::json!({ "sp_hpa": 1012.5 })),
            payload_base64: None,
            bbox: Some([-122.5, 37.2, -121.8, 37.9]),
            variables: vec!["sp".to_owned(), "tcwv".to_owned()],
            provider_id: Some("arco_era5".to_owned()),
            ztd_mm: Some(2415.0),
        };
        let staged = stage_mintpy_era5_core("ws-test", &ws, &req).expect("stage succeeds");
        assert_eq!(staged.filename, "ERA5_20250714_13.json");
        assert_eq!(staged.relative_path, "weather/ERA5/ERA5_20250714_13.json");
        assert!(Path::new(&staged.saved_path).is_file());
        assert!(Path::new(&staged.sidecar_path).is_file());

        // Atomic non-overwrite rejects second write for same epoch
        let err = stage_mintpy_era5_core("ws-test", &ws, &req)
            .expect_err("must refuse overwriting existing staged file");
        assert_eq!(err.code, "WEATHER_FILE_EXISTS");

        // Symlink inside weather/ERA5/ is rejected
        #[cfg(unix)]
        {
            let ws_sym = temp_workspace("stage-sym");
            let outside = temp_workspace("outside");
            fs::create_dir_all(ws_sym.join("weather")).expect("create weather dir");
            std::os::unix::fs::symlink(&outside, ws_sym.join("weather/ERA5")).expect("symlink");
            let sym_err = stage_mintpy_era5_core("ws-sym", &ws_sym, &req)
                .expect_err("must reject symlink staging directory");
            assert_eq!(sym_err.code, "WEATHER_SYMLINK_REJECTED");
            let _ = fs::remove_dir_all(&ws_sym);
            let _ = fs::remove_dir_all(&outside);
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn crosscheck_gacos_era5_reads_confined_ztd_and_flags_outliers() {
        let ws = temp_workspace("crosscheck");
        let gacos_dir = ws.join("gacos");
        fs::create_dir_all(&gacos_dir).expect("create gacos dir");

        let rsc = "WIDTH 2\nFILE_LENGTH 2\nX_FIRST -122.0\nY_FIRST 38.0\nX_STEP 0.5\nY_STEP -0.5\n";
        let values_m = [2.400_f32, 2.410_f32, 2.420_f32, 2.430_f32];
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

        // Stage matching ERA5 JSONs for epoch 1 (2405 mm -> diff -5 mm) and epoch 2 (2420 mm -> diff +40 mm outlier!)
        for (tok, ztd_mm) in [("20250714_13", 2405.0), ("20250726_13", 2420.0)] {
            stage_mintpy_era5_core(
                "ws-cc",
                &ws,
                &WeatherStageMintpyEra5Request {
                    workspace_id: Some("ws-cc".to_owned()),
                    epoch_token_utc: tok.to_owned(),
                    payload_format: StagedPayloadFormat::Json,
                    payload_json: Some(serde_json::json!({ "ztd_mm": ztd_mm })),
                    payload_base64: None,
                    bbox: None,
                    variables: vec!["ztd".to_owned()],
                    provider_id: Some("arco_era5".to_owned()),
                    ztd_mm: Some(ztd_mm),
                },
            )
            .expect("stage era5 json");
        }

        let cc = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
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
                    "weather/ERA5/ERA5_20250714_13.json".to_owned(),
                    "weather/ERA5/ERA5_20250726_13.json".to_owned(),
                ]),
            },
        )
        .expect("crosscheck succeeds");

        assert_eq!(cc.stats.sample_count, 2);
        assert_eq!(cc.stats.outlier_epoch_indices, vec![1]);
        assert_eq!(cc.outlier_epochs.len(), 1);
        assert!(cc.stats.rmse_mm > 20.0);

        // Traversal attempt is blocked
        let traversal = crosscheck_gacos_era5_core(
            "ws-cc",
            &ws,
            &WeatherCrosscheckRequest {
                workspace_id: Some("ws-cc".to_owned()),
                gacos_samples: vec![WeatherGacosSampleSpec {
                    epoch_utc: "2025-07-14T13:00:00Z".to_owned(),
                    gacos_ztd_rel_path: "../etc/passwd".to_owned(),
                    gacos_rsc_rel_path: None,
                    latitude: None,
                    longitude: None,
                }],
                era5_ztd_mm: Some(vec![2400.0]),
                era5_staged_rel_paths: None,
            },
        )
        .expect_err("must block parent traversal");
        assert_eq!(traversal.code, "WEATHER_PATH_INVALID");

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
}
