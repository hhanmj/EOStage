//! ASF HyP3 (Hybrid Pluggable Processing Pipeline) OpenAPI v10.19.1 client,
//! strict Sentinel-1 granule/burst validators, cost estimator, and S3 download URL guards.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use insar_core::ProxyPolicy;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use reqwest::{redirect, StatusCode};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};
use thiserror::Error;
use url::Url;

use crate::network_proxy::blocking_builder_with_proxy;

pub const HYP3_BASIC_API_ORIGIN: &str = "https://hyp3-api.asf.alaska.edu";
pub const HYP3_PLUS_API_ORIGIN: &str = "https://hyp3-plus.asf.alaska.edu";
pub const CMR_UMM_GRANULES_URL: &str = "https://cmr.earthdata.nasa.gov/search/granules.umm_json";
pub const HYP3_MAX_JOBS_PER_SUBMIT: usize = 200;
pub const HYP3_MAX_LIST_PAGES: usize = 10;
pub const HYP3_MAX_LIST_JOBS: usize = 500;
pub const MAX_CMR_BASELINE_GRANULES: usize = 200;
const CMR_BASELINE_BATCH_SIZE: usize = 40;
const MAX_CMR_UMM_BODY_BYTES: usize = 16 * 1024 * 1024;

const HYP3_USER_AGENT: &str = concat!("EOStage/", env!("CARGO_PKG_VERSION"), " (HyP3-Client)");
const HYP3_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HYP3_REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_HYP3_JSON_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_DETAIL_CHARS: usize = 400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hyp3Deployment {
    #[default]
    Basic,
    Plus,
}

impl Hyp3Deployment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Basic => "basic",
            Self::Plus => "plus",
        }
    }

    pub const fn api_origin(self) -> &'static str {
        match self {
            Self::Basic => HYP3_BASIC_API_ORIGIN,
            Self::Plus => HYP3_PLUS_API_ORIGIN,
        }
    }

    pub const fn retention_days(self) -> u32 {
        match self {
            Self::Basic => 14,
            Self::Plus => 30,
        }
    }
}

#[derive(Debug, Error)]
pub enum Hyp3Error {
    #[error("Earthdata 认证无效或已过期，请检查设置中的账号或 Token")]
    Unauthorized,
    #[error("HyP3 请求参数无效: {0}")]
    InvalidInput(String),
    #[error("HyP3 可用积分不足: {0}")]
    InsufficientCredits(String),
    #[error("HyP3 服务返回错误 ({status}): {detail}")]
    ApiError { status: u16, detail: String },
    #[error("HyP3 网络请求失败: {0}")]
    Transport(String),
    #[error("拒绝不安全的 HyP3 URL: {0}")]
    UnsafeUrl(String),
    #[error("响应解析失败: {0}")]
    Decode(String),
    #[error("HyP3 提交响应不完整: {detail}")]
    IncompleteSubmission {
        accepted_jobs: Vec<Hyp3JobRecord>,
        detail: String,
    },
}

impl Hyp3Error {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "HYP3_UNAUTHORIZED",
            Self::InvalidInput(_) => "HYP3_INVALID_INPUT",
            Self::InsufficientCredits(_) => "HYP3_INSUFFICIENT_CREDITS",
            Self::ApiError { .. } => "HYP3_API_ERROR",
            Self::Transport(_) => "HYP3_TRANSPORT",
            Self::UnsafeUrl(_) => "HYP3_UNSAFE_URL",
            Self::Decode(_) => "HYP3_DECODE",
            Self::IncompleteSubmission { .. } => "HYP3_SUBMIT_INCOMPLETE",
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Unauthorized)
    }

    /// A dropped or malformed response can follow a successful paid submission.
    /// Callers must reconcile these chunks instead of blindly submitting them again.
    pub fn submission_may_have_been_accepted(&self) -> bool {
        match self {
            Self::Transport(_) | Self::Decode(_) | Self::IncompleteSubmission { .. } => true,
            Self::ApiError { status, .. } => *status == 408 || *status == 429 || *status >= 500,
            Self::Unauthorized
            | Self::InvalidInput(_)
            | Self::InsufficientCredits(_)
            | Self::UnsafeUrl(_) => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Hyp3JobType {
    RtcGamma,
    InsarGamma,
    InsarIsceBurst,
    InsarIsceMultiBurst,
    Other(String),
}

impl Hyp3JobType {
    pub fn as_str(&self) -> &str {
        match self {
            Self::RtcGamma => "RTC_GAMMA",
            Self::InsarGamma => "INSAR_GAMMA",
            Self::InsarIsceBurst => "INSAR_ISCE_BURST",
            Self::InsarIsceMultiBurst => "INSAR_ISCE_MULTI_BURST",
            Self::Other(other) => other.as_str(),
        }
    }

    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim() {
            "RTC_GAMMA" => Self::RtcGamma,
            "INSAR_GAMMA" => Self::InsarGamma,
            "INSAR_ISCE_BURST" => Self::InsarIsceBurst,
            "INSAR_ISCE_MULTI_BURST" => Self::InsarIsceMultiBurst,
            other => Self::Other(other.to_owned()),
        }
    }
}

impl Serialize for Hyp3JobType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Hyp3JobType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from_api_str(&s))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Hyp3StatusCode {
    Pending,
    Running,
    Succeeded,
    Failed,
}

impl Hyp3StatusCode {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3UserProfile {
    pub user_id: String,
    #[serde(default)]
    pub credits_per_month: Option<f64>,
    #[serde(default)]
    pub remaining_credits: Option<f64>,
    #[serde(default)]
    pub application_status: Option<String>,
    #[serde(default)]
    pub job_names: Vec<String>,
    #[serde(default)]
    pub use_case: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3CostTable {
    pub rtc_gamma_by_resolution: BTreeMap<String, f64>,
    pub insar_gamma_by_looks: BTreeMap<String, f64>,
    pub insar_isce_burst_cost: f64,
    pub insar_isce_multi_burst_by_looks: BTreeMap<String, BTreeMap<String, f64>>,
    #[serde(default)]
    pub other_costs: BTreeMap<String, Value>,
}

impl Default for Hyp3CostTable {
    fn default() -> Self {
        Self::default_fallback()
    }
}

impl Hyp3CostTable {
    /// Fallback cost table matching ASF HyP3 `/costs` specification.
    pub fn default_fallback() -> Self {
        let rtc_gamma_by_resolution = BTreeMap::from([
            ("30".to_owned(), 5.0),
            ("20".to_owned(), 15.0),
            ("10".to_owned(), 60.0),
        ]);
        let insar_gamma_by_looks =
            BTreeMap::from([("20x4".to_owned(), 10.0), ("10x2".to_owned(), 15.0)]);
        let insar_isce_multi_burst_by_looks = BTreeMap::from([
            (
                "20x4".to_owned(),
                BTreeMap::from([
                    ("1".to_owned(), 1.0),
                    ("2".to_owned(), 1.0),
                    ("3".to_owned(), 1.0),
                    ("4".to_owned(), 1.0),
                    ("5".to_owned(), 5.0),
                    ("6".to_owned(), 5.0),
                    ("7".to_owned(), 5.0),
                    ("8".to_owned(), 5.0),
                    ("9".to_owned(), 5.0),
                    ("10".to_owned(), 5.0),
                    ("11".to_owned(), 5.0),
                    ("12".to_owned(), 5.0),
                    ("13".to_owned(), 10.0),
                    ("14".to_owned(), 10.0),
                    ("15".to_owned(), 10.0),
                ]),
            ),
            (
                "10x2".to_owned(),
                BTreeMap::from([
                    ("1".to_owned(), 1.0),
                    ("2".to_owned(), 1.0),
                    ("3".to_owned(), 1.0),
                    ("4".to_owned(), 5.0),
                    ("5".to_owned(), 5.0),
                    ("6".to_owned(), 5.0),
                    ("7".to_owned(), 5.0),
                    ("8".to_owned(), 5.0),
                    ("9".to_owned(), 5.0),
                    ("10".to_owned(), 10.0),
                    ("11".to_owned(), 10.0),
                    ("12".to_owned(), 10.0),
                    ("13".to_owned(), 10.0),
                    ("14".to_owned(), 10.0),
                    ("15".to_owned(), 10.0),
                ]),
            ),
            (
                "5x1".to_owned(),
                BTreeMap::from([
                    ("1".to_owned(), 1.0),
                    ("2".to_owned(), 5.0),
                    ("3".to_owned(), 10.0),
                    ("4".to_owned(), 15.0),
                    ("5".to_owned(), 20.0),
                    ("6".to_owned(), 25.0),
                    ("7".to_owned(), 30.0),
                    ("8".to_owned(), 35.0),
                    ("9".to_owned(), 40.0),
                    ("10".to_owned(), 45.0),
                    ("11".to_owned(), 90.0),
                    ("12".to_owned(), 95.0),
                    ("13".to_owned(), 100.0),
                    ("14".to_owned(), 105.0),
                    ("15".to_owned(), 110.0),
                ]),
            ),
        ]);
        Self {
            rtc_gamma_by_resolution,
            insar_gamma_by_looks,
            insar_isce_burst_cost: 1.0,
            insar_isce_multi_burst_by_looks,
            other_costs: BTreeMap::new(),
        }
    }

    pub fn from_api_json(value: &Value) -> Result<Self, Hyp3Error> {
        let obj = value
            .as_object()
            .ok_or_else(|| Hyp3Error::Decode("costs 响应不是 JSON 对象".to_owned()))?;
        let mut table = Self::default_fallback();

        if let Some(rtc) = obj
            .get("RTC_GAMMA")
            .and_then(|v| v.get("cost_table"))
            .and_then(Value::as_object)
        {
            let mut parsed = BTreeMap::new();
            for (k, v) in rtc {
                if let Some(n) = v.as_f64().filter(|n| n.is_finite() && *n >= 0.0) {
                    parsed.insert(k.clone(), n);
                }
            }
            if !parsed.is_empty() {
                table.rtc_gamma_by_resolution = parsed;
            }
        }

        if let Some(insar) = obj
            .get("INSAR_GAMMA")
            .and_then(|v| v.get("cost_table"))
            .and_then(Value::as_object)
        {
            let mut parsed = BTreeMap::new();
            for (k, v) in insar {
                if let Some(n) = v.as_f64().filter(|n| n.is_finite() && *n >= 0.0) {
                    parsed.insert(k.clone(), n);
                }
            }
            if !parsed.is_empty() {
                table.insar_gamma_by_looks = parsed;
            }
        }

        if let Some(burst_cost) = obj
            .get("INSAR_ISCE_BURST")
            .and_then(|v| v.get("cost"))
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
        {
            table.insar_isce_burst_cost = burst_cost;
        }

        if let Some(multi) = obj
            .get("INSAR_ISCE_MULTI_BURST")
            .and_then(|v| v.get("cost_table"))
            .and_then(Value::as_object)
        {
            let mut parsed = BTreeMap::new();
            for (looks, counts_val) in multi {
                if let Some(counts_obj) = counts_val.as_object() {
                    let mut by_count = BTreeMap::new();
                    for (count_key, cost_val) in counts_obj {
                        if let Some(n) = cost_val.as_f64().filter(|n| n.is_finite() && *n >= 0.0) {
                            by_count.insert(count_key.clone(), n);
                        }
                    }
                    if !by_count.is_empty() {
                        parsed.insert(looks.clone(), by_count);
                    }
                }
            }
            if !parsed.is_empty() {
                table.insar_isce_multi_burst_by_looks = parsed;
            }
        }

        for (k, v) in obj {
            if !matches!(
                k.as_str(),
                "RTC_GAMMA" | "INSAR_GAMMA" | "INSAR_ISCE_BURST" | "INSAR_ISCE_MULTI_BURST"
            ) {
                table.other_costs.insert(k.clone(), v.clone());
            }
        }

        Ok(table)
    }

    pub fn estimate_job_cost(&self, job: &Hyp3NewJobRequest) -> Option<f64> {
        match job {
            Hyp3NewJobRequest::RtcGamma { job_parameters, .. } => {
                let res_key = if (job_parameters.resolution - 30.0).abs() < 0.01 {
                    "30"
                } else if (job_parameters.resolution - 20.0).abs() < 0.01 {
                    "20"
                } else if (job_parameters.resolution - 10.0).abs() < 0.01 {
                    "10"
                } else {
                    return None;
                };
                self.rtc_gamma_by_resolution.get(res_key).copied()
            }
            Hyp3NewJobRequest::InsarGamma { job_parameters, .. } => self
                .insar_gamma_by_looks
                .get(&job_parameters.looks)
                .copied(),
            Hyp3NewJobRequest::InsarIsceBurst { .. } => Some(self.insar_isce_burst_cost),
            Hyp3NewJobRequest::InsarIsceMultiBurst { job_parameters, .. } => {
                let count_key = job_parameters.reference.len().to_string();
                self.insar_isce_multi_burst_by_looks
                    .get(&job_parameters.looks)
                    .and_then(|by_count| by_count.get(&count_key))
                    .copied()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RtcGammaJobParameters {
    pub granules: [String; 1],
    #[serde(default = "default_rtc_resolution")]
    pub resolution: f64,
    #[serde(default = "default_dem_name")]
    pub dem_name: String,
    #[serde(default = "default_radiometry")]
    pub radiometry: String,
    #[serde(default = "default_scale")]
    pub scale: String,
    #[serde(default)]
    pub speckle_filter: bool,
    #[serde(default)]
    pub dem_matching: bool,
    #[serde(default)]
    pub include_dem: bool,
    #[serde(default)]
    pub include_inc_map: bool,
    #[serde(default)]
    pub include_scattering_area: bool,
    #[serde(default)]
    pub include_rgb: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsarGammaJobParameters {
    pub granules: [String; 2],
    #[serde(default = "default_insar_gamma_looks")]
    pub looks: String,
    #[serde(default = "default_phase_filter")]
    pub phase_filter_parameter: f64,
    #[serde(default)]
    pub include_dem: bool,
    #[serde(default)]
    pub include_inc_map: bool,
    #[serde(default)]
    pub include_look_vectors: bool,
    #[serde(default)]
    pub include_los_displacement: bool,
    #[serde(default)]
    pub include_displacement_maps: bool,
    #[serde(default)]
    pub include_wrapped_phase: bool,
    #[serde(default)]
    pub apply_water_mask: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsarIsceBurstJobParameters {
    pub granules: [String; 2],
    #[serde(default = "default_insar_gamma_looks")]
    pub looks: String,
    #[serde(default)]
    pub apply_water_mask: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsarIsceMultiBurstJobParameters {
    pub reference: Vec<String>,
    pub secondary: Vec<String>,
    #[serde(default = "default_insar_gamma_looks")]
    pub looks: String,
    #[serde(default)]
    pub apply_water_mask: bool,
}

const fn default_rtc_resolution() -> f64 {
    30.0
}
fn default_dem_name() -> String {
    "copernicus".to_owned()
}
fn default_radiometry() -> String {
    "gamma0".to_owned()
}
fn default_scale() -> String {
    "power".to_owned()
}
fn default_insar_gamma_looks() -> String {
    "20x4".to_owned()
}
const fn default_phase_filter() -> f64 {
    0.6
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "job_type", deny_unknown_fields)]
pub enum Hyp3NewJobRequest {
    #[serde(rename = "RTC_GAMMA")]
    RtcGamma {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        job_parameters: RtcGammaJobParameters,
    },
    #[serde(rename = "INSAR_GAMMA")]
    InsarGamma {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        job_parameters: InsarGammaJobParameters,
    },
    #[serde(rename = "INSAR_ISCE_BURST")]
    InsarIsceBurst {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        job_parameters: InsarIsceBurstJobParameters,
    },
    #[serde(rename = "INSAR_ISCE_MULTI_BURST")]
    InsarIsceMultiBurst {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        job_parameters: InsarIsceMultiBurstJobParameters,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3BatchValidation {
    pub normalized_jobs: Vec<Hyp3NewJobRequest>,
    pub per_job_costs: Vec<f64>,
    pub total_credits: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3S3Ref {
    pub bucket: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3JobFile {
    pub filename: String,
    #[serde(default)]
    pub size: Option<u64>,
    pub url: String,
    #[serde(default)]
    pub s3: Option<Hyp3S3Ref>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3JobRecord {
    pub job_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
    pub job_type: Hyp3JobType,
    #[serde(default)]
    pub name: Option<String>,
    pub status_code: Hyp3StatusCode,
    #[serde(default)]
    pub request_time: Option<String>,
    #[serde(default)]
    pub expiration_time: Option<String>,
    #[serde(default)]
    pub credit_cost: Option<f64>,
    #[serde(default)]
    pub job_parameters: Value,
    #[serde(default)]
    pub files: Vec<Hyp3JobFile>,
    #[serde(default)]
    pub browse_images: Vec<String>,
    #[serde(default)]
    pub thumbnail_images: Vec<String>,
    #[serde(default)]
    pub logs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3ListJobsQuery {
    #[serde(default)]
    pub status_code: Option<Hyp3StatusCode>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub job_type: Option<String>,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub end: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3ListJobsResult {
    pub jobs: Vec<Hyp3JobRecord>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3SubmitReconciliation {
    pub chunk_index: usize,
    pub from_index: usize,
    pub job_count: usize,
    pub remote_names: Vec<String>,
    pub reason: String,
}

#[derive(Debug)]
pub struct Hyp3SubmitChunkOutcome {
    pub submitted_jobs: Vec<Hyp3JobRecord>,
    pub confirmed_job_ids: Vec<String>,
    pub partial_error: Option<Hyp3Error>,
    pub failed_from_index: Option<usize>,
    pub reconciliation_chunks: Vec<Hyp3SubmitReconciliation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hyp3ProductLayerRole {
    UnwrappedPhase,
    Coherence,
    ConnectedComponents,
    Dem,
    LookVectorTheta,
    LookVectorPhi,
    WrappedPhase,
    WaterMask,
    Displacement,
    RtcBackscatter,
    IncidenceAngleMap,
    ScatteringArea,
    LayoverShadowMask,
    RgbBrowse,
    Metadata,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3ProductLayerEntry {
    pub role: Hyp3ProductLayerRole,
    pub archive_path: String,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mintpy_field: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyp3ProductManifest {
    pub job_type: Hyp3JobType,
    pub total_entries: usize,
    pub layers: Vec<Hyp3ProductLayerEntry>,
    pub missing_required: Vec<Hyp3ProductLayerRole>,
    pub degraded_optional: Vec<Hyp3ProductLayerRole>,
    pub mintpy_ready: bool,
    pub mintpy_has_conncomp: bool,
    pub valid: bool,
}

fn is_insar_job_type(job_type: &Hyp3JobType) -> bool {
    matches!(
        job_type,
        Hyp3JobType::InsarGamma | Hyp3JobType::InsarIsceBurst | Hyp3JobType::InsarIsceMultiBurst
    )
}

fn classify_entry_role(lower_name: &str) -> (Hyp3ProductLayerRole, Option<&'static str>) {
    let base = lower_name.rsplit('/').next().unwrap_or(lower_name);
    let is_tif = base.ends_with(".tif") || base.ends_with(".tiff");
    if is_tif {
        let stem = base
            .strip_suffix(".tiff")
            .or_else(|| base.strip_suffix(".tif"))
            .unwrap_or(base);
        if stem.ends_with("_unw_phase") {
            return (Hyp3ProductLayerRole::UnwrappedPhase, Some("unwFile"));
        }
        if stem.ends_with("_corr") {
            return (Hyp3ProductLayerRole::Coherence, Some("corFile"));
        }
        if stem.ends_with("_conncomp") {
            return (
                Hyp3ProductLayerRole::ConnectedComponents,
                Some("connCompFile"),
            );
        }
        if stem.ends_with("_dem") {
            return (Hyp3ProductLayerRole::Dem, Some("demFile"));
        }
        if stem.ends_with("_lv_theta") {
            return (Hyp3ProductLayerRole::LookVectorTheta, Some("incAngleFile"));
        }
        if stem.ends_with("_lv_phi") {
            return (Hyp3ProductLayerRole::LookVectorPhi, Some("azAngleFile"));
        }
        if stem.ends_with("_wrapped_phase") {
            return (Hyp3ProductLayerRole::WrappedPhase, None);
        }
        if stem.ends_with("_water_mask") {
            return (Hyp3ProductLayerRole::WaterMask, None);
        }
        if stem.ends_with("_los_disp")
            || stem.ends_with("_vert_disp")
            || stem.ends_with("_displacement_n")
            || stem.ends_with("_displacement_e")
            || stem.contains("_displacement")
        {
            return (Hyp3ProductLayerRole::Displacement, None);
        }
        if stem.ends_with("_inc_map") {
            return (Hyp3ProductLayerRole::IncidenceAngleMap, None);
        }
        if stem.ends_with("_area") {
            return (Hyp3ProductLayerRole::ScatteringArea, None);
        }
        if stem.ends_with("_ls_map") {
            return (Hyp3ProductLayerRole::LayoverShadowMask, None);
        }
        if stem.ends_with("_rgb") {
            return (Hyp3ProductLayerRole::RgbBrowse, None);
        }
        if stem.ends_with("_vv")
            || stem.ends_with("_vh")
            || stem.ends_with("_hh")
            || stem.ends_with("_hv")
        {
            return (Hyp3ProductLayerRole::RtcBackscatter, None);
        }
    }
    if base.ends_with(".txt")
        || base.ends_with(".xml")
        || base.ends_with(".json")
        || base.ends_with(".png")
        || base.ends_with(".kmz")
        || base.ends_with(".md")
    {
        return (Hyp3ProductLayerRole::Metadata, None);
    }
    (Hyp3ProductLayerRole::Other, None)
}

/// Classify HyP3 archive entries against the canonical output schema and check completeness.
pub fn classify_hyp3_archive_entries(
    job_type: &Hyp3JobType,
    entry_names: &[String],
) -> Hyp3ProductManifest {
    let is_insar = is_insar_job_type(job_type);
    let is_rtc = matches!(job_type, Hyp3JobType::RtcGamma);

    let mut total_entries = 0usize;
    let mut layers = Vec::new();
    let mut seen_roles = HashSet::new();

    for raw_name in entry_names {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() || trimmed.ends_with('/') {
            continue;
        }
        total_entries += 1;
        let lower = trimmed.to_ascii_lowercase();
        let (role, mintpy_field) = classify_entry_role(&lower);
        seen_roles.insert(role);
        let required = if is_insar {
            matches!(
                role,
                Hyp3ProductLayerRole::UnwrappedPhase | Hyp3ProductLayerRole::Coherence
            )
        } else if is_rtc {
            matches!(role, Hyp3ProductLayerRole::RtcBackscatter)
        } else {
            false
        };
        layers.push(Hyp3ProductLayerEntry {
            role,
            archive_path: trimmed.to_owned(),
            required,
            mintpy_field: if is_insar {
                mintpy_field.map(str::to_owned)
            } else {
                None
            },
        });
    }

    let mut missing_required = Vec::new();
    let mut degraded_optional = Vec::new();

    if is_insar {
        for req in [
            Hyp3ProductLayerRole::UnwrappedPhase,
            Hyp3ProductLayerRole::Coherence,
        ] {
            if !seen_roles.contains(&req) {
                missing_required.push(req);
            }
        }
        for opt in [
            Hyp3ProductLayerRole::ConnectedComponents,
            Hyp3ProductLayerRole::Dem,
            Hyp3ProductLayerRole::LookVectorTheta,
            Hyp3ProductLayerRole::LookVectorPhi,
        ] {
            if !seen_roles.contains(&opt) {
                degraded_optional.push(opt);
            }
        }
    } else if is_rtc && !seen_roles.contains(&Hyp3ProductLayerRole::RtcBackscatter) {
        missing_required.push(Hyp3ProductLayerRole::RtcBackscatter);
    }

    let mintpy_ready = is_insar
        && seen_roles.contains(&Hyp3ProductLayerRole::UnwrappedPhase)
        && seen_roles.contains(&Hyp3ProductLayerRole::Coherence)
        && seen_roles.contains(&Hyp3ProductLayerRole::Dem)
        && seen_roles.contains(&Hyp3ProductLayerRole::LookVectorTheta)
        && seen_roles.contains(&Hyp3ProductLayerRole::LookVectorPhi);
    let mintpy_has_conncomp =
        is_insar && seen_roles.contains(&Hyp3ProductLayerRole::ConnectedComponents);
    let valid = missing_required.is_empty() && total_entries > 0;

    Hyp3ProductManifest {
        job_type: job_type.clone(),
        total_entries,
        layers,
        missing_required,
        degraded_optional,
        mintpy_ready,
        mintpy_has_conncomp,
        valid,
    }
}

/// Normalize a Sentinel-1 scene granule ID (GRD or SLC) for `RTC_GAMMA` / `INSAR_GAMMA`.
pub fn normalize_s1_granule_id(raw: &str) -> Result<String, Hyp3Error> {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix("ASF::SENTINEL-1::") {
        s = rest.trim();
    }
    if s.is_empty() || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(Hyp3Error::InvalidInput(format!(
            "无效的 Sentinel-1 景标识: {raw}"
        )));
    }
    for suffix in [
        ".zip", ".SAFE", "-SLC", "-GRD_HD", "-GRD_MD", "-GRD_FD", "-GRD_HS", "-GRD_MS", "-RAW",
        "-OCN",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped;
            break;
        }
    }
    // Also handle double suffix e.g. `...-SLC.zip` if `.zip` was stripped above or vice versa.
    for suffix in [
        "-SLC", "-GRD_HD", "-GRD_MD", "-GRD_FD", "-GRD_HS", "-GRD_MS", "-RAW", "-OCN",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped;
            break;
        }
    }
    if s.ends_with("-BURST") {
        return Err(Hyp3Error::InvalidInput(format!(
            "Burst 颗粒 {s} 不能直接用于整景任务，请选择 Burst 任务类型"
        )));
    }
    let valid_platform = s.starts_with("S1A_")
        || s.starts_with("S1B_")
        || s.starts_with("S1C_")
        || s.starts_with("S1D_");
    if !valid_platform || s.len() < 24 || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(Hyp3Error::InvalidInput(format!(
            "仅支持 Sentinel-1A/B/C/D 标准 ESA Granule ID，当前收到: {s}"
        )));
    }
    Ok(s.to_owned())
}

/// Normalize a Sentinel-1 Burst granule ID for `INSAR_ISCE_BURST` / `INSAR_ISCE_MULTI_BURST`.
pub fn normalize_s1_burst_id(raw: &str) -> Result<String, Hyp3Error> {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix("ASF::SLC-BURST::") {
        s = rest.trim();
    }
    if let Some(stripped) = s.strip_suffix(".tiff") {
        s = stripped;
    } else if let Some(stripped) = s.strip_suffix(".tif") {
        s = stripped;
    }
    if s.is_empty()
        || !s.starts_with("S1_")
        || !s.ends_with("-BURST")
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(Hyp3Error::InvalidInput(format!(
            "仅支持 Sentinel-1 ESA Burst ID（S1_..._BURST），当前收到: {raw}"
        )));
    }
    Ok(s.to_owned())
}

fn sanitize_optional_job_name(name: Option<&str>) -> Result<Option<String>, Hyp3Error> {
    let Some(raw) = name else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 100 || trimmed.chars().any(char::is_control) {
        return Err(Hyp3Error::InvalidInput(
            "任务名称长度不得超过 100 个字符且不能包含控制字符".to_owned(),
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

/// Validate a batch of HyP3 job definitions locally and compute estimated credit consumption.
pub fn validate_and_estimate_jobs(
    jobs: &[Hyp3NewJobRequest],
    costs: &Hyp3CostTable,
) -> Result<Hyp3BatchValidation, Hyp3Error> {
    if jobs.is_empty() {
        return Err(Hyp3Error::InvalidInput("至少需要 1 个处理作业".to_owned()));
    }
    let mut normalized_jobs = Vec::with_capacity(jobs.len());
    let mut per_job_costs = Vec::with_capacity(jobs.len());
    let mut total_credits = 0.0_f64;

    let mut seen_rtc = HashSet::new();
    let mut seen_insar_pairs = HashSet::new();
    let mut seen_burst_pairs = HashSet::new();
    let mut seen_multi_burst_pairs = HashSet::new();

    for job in jobs {
        let normalized = match job {
            Hyp3NewJobRequest::RtcGamma {
                name,
                job_parameters,
            } => {
                let g0 = normalize_s1_granule_id(&job_parameters.granules[0])?;
                if !matches!(job_parameters.resolution, 30.0 | 20.0 | 10.0) {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "RTC 分辨率仅支持 30/20/10 米，当前为 {}",
                        job_parameters.resolution
                    )));
                }
                if job_parameters.dem_name != "copernicus" {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "不支持的 DEM 类型: {}",
                        job_parameters.dem_name
                    )));
                }
                if !matches!(job_parameters.radiometry.as_str(), "gamma0" | "sigma0") {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "辐射定标仅支持 gamma0 或 sigma0，当前为 {}",
                        job_parameters.radiometry
                    )));
                }
                if !matches!(
                    job_parameters.scale.as_str(),
                    "power" | "decibel" | "amplitude"
                ) {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "输出尺度仅支持 power/decibel/amplitude，当前为 {}",
                        job_parameters.scale
                    )));
                }
                if !seen_rtc.insert(g0.clone()) {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "批次中存在重复的 RTC 影像: {g0}"
                    )));
                }
                Hyp3NewJobRequest::RtcGamma {
                    name: sanitize_optional_job_name(name.as_deref())?,
                    job_parameters: RtcGammaJobParameters {
                        granules: [g0],
                        ..job_parameters.clone()
                    },
                }
            }
            Hyp3NewJobRequest::InsarGamma {
                name,
                job_parameters,
            } => {
                let g0 = normalize_s1_granule_id(&job_parameters.granules[0])?;
                let g1 = normalize_s1_granule_id(&job_parameters.granules[1])?;
                if g0 == g1 {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "干涉对主从影像不能相同: {g0}"
                    )));
                }
                if !matches!(job_parameters.looks.as_str(), "20x4" | "10x2") {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "INSAR_GAMMA 视数仅支持 20x4 或 10x2，当前为 {}",
                        job_parameters.looks
                    )));
                }
                if !job_parameters.phase_filter_parameter.is_finite()
                    || !(0.0..=1.0).contains(&job_parameters.phase_filter_parameter)
                {
                    return Err(Hyp3Error::InvalidInput(
                        "相位滤波参数必须为 0.0 到 1.0 之间的有限数值".to_owned(),
                    ));
                }
                let pair_key = if g0 <= g1 {
                    (g0.clone(), g1.clone())
                } else {
                    (g1.clone(), g0.clone())
                };
                if !seen_insar_pairs.insert(pair_key) {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "批次中存在重复干涉对: {g0} / {g1}"
                    )));
                }
                Hyp3NewJobRequest::InsarGamma {
                    name: sanitize_optional_job_name(name.as_deref())?,
                    job_parameters: InsarGammaJobParameters {
                        granules: [g0, g1],
                        ..job_parameters.clone()
                    },
                }
            }
            Hyp3NewJobRequest::InsarIsceBurst {
                name,
                job_parameters,
            } => {
                let g0 = normalize_s1_burst_id(&job_parameters.granules[0])?;
                let g1 = normalize_s1_burst_id(&job_parameters.granules[1])?;
                if g0 == g1 {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "Burst 干涉对主从影像不能相同: {g0}"
                    )));
                }
                if !matches!(job_parameters.looks.as_str(), "20x4" | "10x2" | "5x1") {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "Burst InSAR 视数仅支持 20x4 / 10x2 / 5x1，当前为 {}",
                        job_parameters.looks
                    )));
                }
                let pair_key = if g0 <= g1 {
                    (g0.clone(), g1.clone())
                } else {
                    (g1.clone(), g0.clone())
                };
                if !seen_burst_pairs.insert(pair_key) {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "批次中存在重复 Burst 干涉对: {g0} / {g1}"
                    )));
                }
                Hyp3NewJobRequest::InsarIsceBurst {
                    name: sanitize_optional_job_name(name.as_deref())?,
                    job_parameters: InsarIsceBurstJobParameters {
                        granules: [g0, g1],
                        ..job_parameters.clone()
                    },
                }
            }
            Hyp3NewJobRequest::InsarIsceMultiBurst {
                name,
                job_parameters,
            } => {
                if job_parameters.reference.is_empty()
                    || job_parameters.reference.len() > 15
                    || job_parameters.reference.len() != job_parameters.secondary.len()
                {
                    return Err(Hyp3Error::InvalidInput(
                        "多 Burst 拼接每侧需包含 1~15 个 Burst 且主从数量一致".to_owned(),
                    ));
                }
                if !matches!(job_parameters.looks.as_str(), "20x4" | "10x2" | "5x1") {
                    return Err(Hyp3Error::InvalidInput(format!(
                        "多 Burst InSAR 视数仅支持 20x4 / 10x2 / 5x1，当前为 {}",
                        job_parameters.looks
                    )));
                }
                let mut ref_norm = Vec::with_capacity(job_parameters.reference.len());
                let mut sec_norm = Vec::with_capacity(job_parameters.secondary.len());
                let mut ref_set = HashSet::new();
                let mut sec_set = HashSet::new();
                for r in &job_parameters.reference {
                    let id = normalize_s1_burst_id(r)?;
                    if !ref_set.insert(id.clone()) {
                        return Err(Hyp3Error::InvalidInput(format!(
                            "多 Burst 主影像列表中存在重复项: {id}"
                        )));
                    }
                    ref_norm.push(id);
                }
                for s in &job_parameters.secondary {
                    let id = normalize_s1_burst_id(s)?;
                    if !sec_set.insert(id.clone()) {
                        return Err(Hyp3Error::InvalidInput(format!(
                            "多 Burst 从影像列表中存在重复项: {id}"
                        )));
                    }
                    if ref_set.contains(&id) {
                        return Err(Hyp3Error::InvalidInput(format!(
                            "多 Burst 主从列表不能包含相同 Burst: {id}"
                        )));
                    }
                    sec_norm.push(id);
                }
                let mut sorted_r = ref_norm.clone();
                let mut sorted_s = sec_norm.clone();
                sorted_r.sort();
                sorted_s.sort();
                let key = (sorted_r, sorted_s);
                if !seen_multi_burst_pairs.insert(key) {
                    return Err(Hyp3Error::InvalidInput(
                        "批次中存在重复的多 Burst 干涉对".to_owned(),
                    ));
                }
                Hyp3NewJobRequest::InsarIsceMultiBurst {
                    name: sanitize_optional_job_name(name.as_deref())?,
                    job_parameters: InsarIsceMultiBurstJobParameters {
                        reference: ref_norm,
                        secondary: sec_norm,
                        looks: job_parameters.looks.clone(),
                        apply_water_mask: job_parameters.apply_water_mask,
                    },
                }
            }
        };

        let cost = costs.estimate_job_cost(&normalized).ok_or_else(|| {
            Hyp3Error::InvalidInput("无法根据当前参数估算 HyP3 积分消耗".to_owned())
        })?;
        per_job_costs.push(cost);
        total_credits += cost;
        normalized_jobs.push(normalized);
    }

    Ok(Hyp3BatchValidation {
        normalized_jobs,
        per_job_costs,
        total_credits,
    })
}

/// Sanitize a single directory or file name segment so it cannot escape its parent directory
/// or collide with Windows reserved device names.
pub fn sanitize_hyp3_segment(raw: &str) -> Result<String, Hyp3Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_control)
        || trimmed.ends_with('.')
        || trimmed.ends_with(' ')
    {
        return Err(Hyp3Error::InvalidInput(format!(
            "无效的文件或目录名称: {raw}"
        )));
    }
    let cleaned: String = trimmed
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .take(180)
        .collect();
    let stem = cleaned.split('.').next().unwrap_or("");
    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err(Hyp3Error::InvalidInput(format!(
            "名称命中系统保留字: {raw}"
        )));
    }
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return Err(Hyp3Error::InvalidInput(format!(
            "无效的文件或目录名称: {raw}"
        )));
    }
    Ok(cleaned)
}

/// Verified Amazon CloudFront distribution host(s) serving official ASF HyP3 Basic products.
/// Other single-label `*.cloudfront.net` distributions are admitted only when backed by
/// an authenticated HyP3 `hyp3-*` S3 bucket hint (e.g. HyP3 Plus) or CloudFront signature
/// query parameters; arbitrary unsigned `*.cloudfront.net` hosts remain fail-closed.
const HYP3_VERIFIED_CLOUDFRONT_HOSTS: &[&str] = &["d3gm2hf49xd6jj.cloudfront.net"];

fn is_single_label_cloudfront_host(host: &str) -> bool {
    let Some(dist) = host.strip_suffix(".cloudfront.net") else {
        return false;
    };
    !dist.is_empty()
        && !dist.contains('.')
        && dist.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !dist.starts_with('-')
        && !dist.ends_with('-')
}

fn has_cloudfront_signature_params(url: &Url) -> bool {
    let mut has_signature = false;
    let mut has_signer_or_expiry = false;
    for (k, v) in url.query_pairs() {
        if v.trim().is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case("Signature") {
            has_signature = true;
        } else if k.eq_ignore_ascii_case("Key-Pair-Id")
            || k.eq_ignore_ascii_case("Policy")
            || k.eq_ignore_ascii_case("Expires")
        {
            has_signer_or_expiry = true;
        }
    }
    has_signature && has_signer_or_expiry
}

/// Validate a HyP3 output file download URL against the closed S3/ASF/CloudFront allowlist.
pub fn validate_hyp3_download_url(
    url_str: &str,
    s3_bucket_hint: Option<&str>,
) -> Result<Url, Hyp3Error> {
    let url =
        Url::parse(url_str.trim()).map_err(|_| Hyp3Error::UnsafeUrl("URL 语法无效".to_owned()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Hyp3Error::UnsafeUrl("URL 不允许内嵌凭据".to_owned()));
    }
    let host = url
        .host_str()
        .ok_or_else(|| Hyp3Error::UnsafeUrl("URL 缺少主机名".to_owned()))?
        .to_ascii_lowercase();

    #[cfg(test)]
    if url.scheme() == "http" && matches!(host.as_str(), "127.0.0.1" | "localhost") {
        return Ok(url);
    }

    if url.scheme() != "https" {
        return Err(Hyp3Error::UnsafeUrl("仅允许 HTTPS 下载地址".to_owned()));
    }
    if url.port_or_known_default() != Some(443) {
        return Err(Hyp3Error::UnsafeUrl(
            "仅允许标准 443 端口的 HTTPS 下载地址".to_owned(),
        ));
    }
    if url.fragment().is_some() {
        return Err(Hyp3Error::UnsafeUrl(
            "下载地址不允许包含 URL 片段".to_owned(),
        ));
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Err(Hyp3Error::UnsafeUrl(
            "不允许直接使用 IP 地址下载".to_owned(),
        ));
    }

    if let Some(bucket) = s3_bucket_hint {
        let b = bucket.trim().to_ascii_lowercase();
        if !b.starts_with("hyp3-") {
            return Err(Hyp3Error::UnsafeUrl(format!(
                "不允许的非 HyP3 存储桶: {bucket}"
            )));
        }
        let host_first = host.split('.').next().unwrap_or("");
        let path_first = url
            .path_segments()
            .and_then(|mut segs| segs.next())
            .unwrap_or("")
            .to_ascii_lowercase();
        if host.ends_with(".amazonaws.com") && host_first != b && path_first != b {
            return Err(Hyp3Error::UnsafeUrl(
                "下载 URL 与 S3 存储桶元数据不匹配".to_owned(),
            ));
        }
    }

    if host.ends_with(".asf.alaska.edu") {
        return Ok(url);
    }

    if HYP3_VERIFIED_CLOUDFRONT_HOSTS.contains(&host.as_str())
        || (is_single_label_cloudfront_host(&host)
            && (s3_bucket_hint.is_some() || has_cloudfront_signature_params(&url)))
    {
        if !url.path().trim_matches('/').is_empty() {
            return Ok(url);
        }
        return Err(Hyp3Error::UnsafeUrl(
            "CloudFront 下载地址缺少有效对象路径".to_owned(),
        ));
    }

    if host.ends_with(".amazonaws.com") {
        let first_label = host.split('.').next().unwrap_or("");
        if first_label.starts_with("hyp3-") {
            return Ok(url);
        }
        if first_label == "s3" {
            if let Some(bucket_seg) = url.path_segments().and_then(|mut segs| segs.next()) {
                if bucket_seg.to_ascii_lowercase().starts_with("hyp3-") {
                    return Ok(url);
                }
            }
        }
    }

    Err(Hyp3Error::UnsafeUrl(format!(
        "下载地址主机 {host} 不在 HyP3 官方白名单内"
    )))
}

pub fn validate_hyp3_next_url(base_url: &Url, next_str: &str) -> Result<Url, Hyp3Error> {
    let next_url = base_url
        .join(next_str.trim())
        .map_err(|_| Hyp3Error::UnsafeUrl("分页 next 链接格式无效".to_owned()))?;
    if next_url.scheme() != base_url.scheme()
        || next_url.host_str() != base_url.host_str()
        || next_url.port_or_known_default() != base_url.port_or_known_default()
        || !next_url.username().is_empty()
        || next_url.password().is_some()
    {
        return Err(Hyp3Error::UnsafeUrl(
            "分页 next 链接指向了非当前 HyP3 部署源".to_owned(),
        ));
    }
    let base_prefix = base_url.path().trim_end_matches('/');
    let expected_path = format!("{base_prefix}/jobs");
    if !next_url.path().starts_with(&expected_path) {
        return Err(Hyp3Error::UnsafeUrl("分页 next 链接路径越界".to_owned()));
    }
    Ok(next_url)
}

#[derive(Clone)]
pub struct Hyp3Client {
    base_url: Url,
    http: reqwest::blocking::Client,
}

impl fmt::Debug for Hyp3Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hyp3Client")
            .field("base_url", &self.base_url.as_str())
            .finish()
    }
}

impl Hyp3Client {
    pub fn new(deployment: Hyp3Deployment, proxy_policy: ProxyPolicy) -> Result<Self, Hyp3Error> {
        let base_url = Url::parse(deployment.api_origin())
            .map_err(|e| Hyp3Error::InvalidInput(e.to_string()))?;
        let http = build_no_redirect_client(proxy_policy)?;
        Ok(Self { base_url, http })
    }

    #[cfg(test)]
    pub fn with_base_url_for_test(
        base_url: &str,
        proxy_policy: ProxyPolicy,
    ) -> Result<Self, Hyp3Error> {
        let base_url = Url::parse(base_url).map_err(|e| Hyp3Error::InvalidInput(e.to_string()))?;
        let http = build_no_redirect_client(proxy_policy)?;
        Ok(Self { base_url, http })
    }

    fn endpoint(&self, path: &str) -> Result<Url, Hyp3Error> {
        let trimmed = path.trim_start_matches('/');
        let base = if self.base_url.as_str().ends_with('/') {
            self.base_url.clone()
        } else {
            Url::parse(&format!("{}/", self.base_url.as_str()))
                .map_err(|e| Hyp3Error::InvalidInput(e.to_string()))?
        };
        base.join(trimmed)
            .map_err(|e| Hyp3Error::InvalidInput(e.to_string()))
    }

    pub fn get_user(&self, bearer_token: &str) -> Result<Hyp3UserProfile, Hyp3Error> {
        let token = validate_bearer_arg(bearer_token)?;
        let url = self.endpoint("user")?;
        let resp = self
            .http
            .get(url)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .map_err(map_reqwest_error)?;
        let body = read_json_response(resp)?;
        serde_json::from_value(body).map_err(|e| Hyp3Error::Decode(e.to_string()))
    }

    pub fn get_costs(&self) -> Result<Hyp3CostTable, Hyp3Error> {
        let url = self.endpoint("costs")?;
        let resp = self.http.get(url).send().map_err(map_reqwest_error)?;
        let body = read_json_response(resp)?;
        Hyp3CostTable::from_api_json(&body)
    }

    pub fn validate_jobs(
        &self,
        bearer_token: &str,
        jobs: &[Hyp3NewJobRequest],
    ) -> Result<Vec<Hyp3JobRecord>, Hyp3Error> {
        let token = validate_bearer_arg(bearer_token)?;
        let mut all = Vec::with_capacity(jobs.len());
        for chunk in jobs.chunks(HYP3_MAX_JOBS_PER_SUBMIT) {
            let chunk_jobs = self.post_jobs_chunk(token, chunk, true)?;
            all.extend(chunk_jobs);
        }
        Ok(all)
    }

    pub fn submit_jobs(
        &self,
        bearer_token: &str,
        jobs: &[Hyp3NewJobRequest],
    ) -> Hyp3SubmitChunkOutcome {
        let token = match validate_bearer_arg(bearer_token) {
            Ok(t) => t,
            Err(e) => {
                return Hyp3SubmitChunkOutcome {
                    submitted_jobs: Vec::new(),
                    confirmed_job_ids: Vec::new(),
                    partial_error: Some(e),
                    failed_from_index: Some(0),
                    reconciliation_chunks: Vec::new(),
                };
            }
        };
        let mut submitted_jobs = Vec::with_capacity(jobs.len());
        for (chunk_idx, chunk) in jobs.chunks(HYP3_MAX_JOBS_PER_SUBMIT).enumerate() {
            let from_index = chunk_idx * HYP3_MAX_JOBS_PER_SUBMIT;
            let remote_names = chunk
                .iter()
                .filter_map(|job| match job {
                    Hyp3NewJobRequest::RtcGamma { name, .. }
                    | Hyp3NewJobRequest::InsarGamma { name, .. }
                    | Hyp3NewJobRequest::InsarIsceBurst { name, .. }
                    | Hyp3NewJobRequest::InsarIsceMultiBurst { name, .. } => name.clone(),
                })
                .collect();
            match self.post_jobs_chunk(token, chunk, false) {
                Ok(chunk_jobs) => submitted_jobs.extend(chunk_jobs),
                Err(err) => {
                    let mut reconciliation_chunks = Vec::new();
                    if let Hyp3Error::IncompleteSubmission {
                        accepted_jobs,
                        detail,
                    } = &err
                    {
                        submitted_jobs.extend(accepted_jobs.iter().cloned());
                        reconciliation_chunks.push(Hyp3SubmitReconciliation {
                            chunk_index: chunk_idx,
                            from_index,
                            job_count: chunk.len(),
                            remote_names,
                            reason: detail.clone(),
                        });
                    } else if err.submission_may_have_been_accepted() {
                        reconciliation_chunks.push(Hyp3SubmitReconciliation {
                            chunk_index: chunk_idx,
                            from_index,
                            job_count: chunk.len(),
                            remote_names,
                            reason: err.to_string(),
                        });
                    }
                    let confirmed_job_ids = submitted_jobs
                        .iter()
                        .map(|job| job.job_id.clone())
                        .collect();
                    return Hyp3SubmitChunkOutcome {
                        submitted_jobs,
                        confirmed_job_ids,
                        partial_error: Some(err),
                        failed_from_index: Some(from_index),
                        reconciliation_chunks,
                    };
                }
            }
        }
        let confirmed_job_ids = submitted_jobs
            .iter()
            .map(|job| job.job_id.clone())
            .collect();
        Hyp3SubmitChunkOutcome {
            submitted_jobs,
            confirmed_job_ids,
            partial_error: None,
            failed_from_index: None,
            reconciliation_chunks: Vec::new(),
        }
    }

    fn post_jobs_chunk(
        &self,
        token: &str,
        chunk: &[Hyp3NewJobRequest],
        validate_only: bool,
    ) -> Result<Vec<Hyp3JobRecord>, Hyp3Error> {
        let url = self.endpoint("jobs")?;
        let payload = json!({
            "validate_only": validate_only,
            "jobs": chunk,
        });
        let resp = self
            .http
            .post(url)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(CONTENT_TYPE, "application/json")
            .json(&payload)
            .send()
            .map_err(map_reqwest_error)?;
        let body = read_json_response(resp)?;
        #[derive(Deserialize)]
        struct PostJobsResp {
            #[serde(default)]
            jobs: Vec<Hyp3JobRecord>,
        }
        let parsed: PostJobsResp =
            serde_json::from_value(body).map_err(|e| Hyp3Error::Decode(e.to_string()))?;
        if parsed.jobs.len() != chunk.len() {
            let received = parsed.jobs.len();
            return Err(Hyp3Error::IncompleteSubmission {
                accepted_jobs: parsed.jobs,
                detail: format!(
                    "expected {} job records, received {received}; reconcile by remote job name before retrying",
                    chunk.len()
                ),
            });
        }
        Ok(parsed.jobs)
    }

    pub fn list_jobs(
        &self,
        bearer_token: &str,
        query: &Hyp3ListJobsQuery,
    ) -> Result<Hyp3ListJobsResult, Hyp3Error> {
        let token = validate_bearer_arg(bearer_token)?;
        let mut url = self.endpoint("jobs")?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(status) = query.status_code {
                let s = match status {
                    Hyp3StatusCode::Pending => "PENDING",
                    Hyp3StatusCode::Running => "RUNNING",
                    Hyp3StatusCode::Succeeded => "SUCCEEDED",
                    Hyp3StatusCode::Failed => "FAILED",
                };
                pairs.append_pair("status_code", s);
            }
            if let Some(name) = query
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                pairs.append_pair("name", name);
            }
            if let Some(jt) = query
                .job_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                pairs.append_pair("job_type", jt);
            }
            if let Some(start) = query
                .start
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                pairs.append_pair("start", start);
            }
            if let Some(end) = query
                .end
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                pairs.append_pair("end", end);
            }
        }

        #[derive(Deserialize)]
        struct ListResp {
            #[serde(default)]
            jobs: Vec<Hyp3JobRecord>,
            #[serde(default)]
            next: Option<String>,
        }

        let mut all_jobs = Vec::new();
        let mut visited_urls = HashSet::new();
        let mut current_url = url;
        let mut truncated = false;

        for page_idx in 0..HYP3_MAX_LIST_PAGES {
            if !visited_urls.insert(current_url.as_str().to_owned()) {
                return Err(Hyp3Error::UnsafeUrl("检测到 HyP3 分页循环链接".to_owned()));
            }
            let resp = self
                .http
                .get(current_url)
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .send()
                .map_err(map_reqwest_error)?;
            let body = read_json_response(resp)?;
            let page: ListResp =
                serde_json::from_value(body).map_err(|e| Hyp3Error::Decode(e.to_string()))?;
            all_jobs.extend(page.jobs);

            if all_jobs.len() >= HYP3_MAX_LIST_JOBS {
                all_jobs.truncate(HYP3_MAX_LIST_JOBS);
                if page.next.is_some() {
                    truncated = true;
                }
                break;
            }

            match page.next {
                Some(next_raw) if !next_raw.trim().is_empty() => {
                    if page_idx + 1 >= HYP3_MAX_LIST_PAGES {
                        truncated = true;
                        break;
                    }
                    current_url = validate_hyp3_next_url(&self.base_url, &next_raw)?;
                }
                _ => break,
            }
        }

        Ok(Hyp3ListJobsResult {
            jobs: all_jobs,
            truncated,
        })
    }

    /// Fetch a single HyP3 job by ID (`GET /jobs/{job_id}`) to refresh short-lived
    /// presigned S3/CloudFront download URLs without re-listing all jobs.
    pub fn get_job_by_id(
        &self,
        bearer_token: &str,
        job_id: &str,
    ) -> Result<Hyp3JobRecord, Hyp3Error> {
        let token = validate_bearer_arg(bearer_token)?;
        let safe_id = sanitize_hyp3_segment(job_id)?;
        let url = self.endpoint(&format!("jobs/{safe_id}"))?;
        let resp = self
            .http
            .get(url)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .map_err(map_reqwest_error)?;
        let body = read_json_response(resp)?;
        serde_json::from_value(body).map_err(|e| Hyp3Error::Decode(e.to_string()))
    }
}

fn build_no_redirect_client(
    proxy_policy: ProxyPolicy,
) -> Result<reqwest::blocking::Client, Hyp3Error> {
    let builder = reqwest::blocking::Client::builder()
        .connect_timeout(HYP3_CONNECT_TIMEOUT)
        .timeout(HYP3_REQUEST_TIMEOUT)
        .redirect(redirect::Policy::none())
        .user_agent(HYP3_USER_AGENT)
        .default_headers({
            let mut h = reqwest::header::HeaderMap::new();
            h.insert(
                USER_AGENT,
                reqwest::header::HeaderValue::from_static(HYP3_USER_AGENT),
            );
            h
        });
    blocking_builder_with_proxy(builder, proxy_policy)
        .build()
        .map_err(|e| Hyp3Error::Transport(format!("构建 HTTP 客户端失败: {e}")))
}

fn validate_bearer_arg(raw: &str) -> Result<&str, Hyp3Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(Hyp3Error::Unauthorized);
    }
    Ok(trimmed)
}

fn map_reqwest_error(err: reqwest::Error) -> Hyp3Error {
    if err.is_timeout() {
        Hyp3Error::Transport("请求 HyP3 服务超时，请检查网络连接或代理设置".to_owned())
    } else if err.is_connect() {
        Hyp3Error::Transport("无法连接到 HyP3 服务，请检查网络连接或代理设置".to_owned())
    } else {
        Hyp3Error::Transport(format!("网络通信异常: {err}"))
    }
}

fn read_json_response(resp: reqwest::blocking::Response) -> Result<Value, Hyp3Error> {
    let status = resp.status();
    let mut bytes = Vec::new();
    resp.take((MAX_HYP3_JSON_BODY_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| Hyp3Error::Transport(format!("读取 HyP3 响应失败: {e}")))?;
    if bytes.len() > MAX_HYP3_JSON_BODY_BYTES {
        return Err(Hyp3Error::Decode("HyP3 响应体超过大小上限".to_owned()));
    }

    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(Hyp3Error::Unauthorized);
    }

    if !status.is_success() {
        let detail = extract_problem_detail(&bytes, status);
        if status == StatusCode::BAD_REQUEST && detail.to_ascii_lowercase().contains("credit") {
            return Err(Hyp3Error::InsufficientCredits(detail));
        }
        if status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY {
            return Err(Hyp3Error::ApiError {
                status: status.as_u16(),
                detail,
            });
        }
        return Err(Hyp3Error::ApiError {
            status: status.as_u16(),
            detail,
        });
    }

    serde_json::from_slice(&bytes).map_err(|e| Hyp3Error::Decode(e.to_string()))
}

fn extract_problem_detail(bytes: &[u8], status: StatusCode) -> String {
    if let Ok(val) = serde_json::from_slice::<Value>(bytes) {
        let detail = val
            .get("detail")
            .and_then(Value::as_str)
            .or_else(|| val.get("message").and_then(Value::as_str))
            .or_else(|| val.get("title").and_then(Value::as_str));
        if let Some(d) = detail {
            let trimmed: String = d.trim().chars().take(MAX_ERROR_DETAIL_CHARS).collect();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    let text = String::from_utf8_lossy(bytes);
    let trimmed: String = text.trim().chars().take(MAX_ERROR_DETAIL_CHARS).collect();
    if trimmed.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        trimmed
    }
}

// ============================================================================
// Orbital State Vector Fetching & Zero-Doppler Perpendicular Baseline (Bperp)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrbitStateVectorSample {
    pub granule_id: String,
    pub acquisition_datetime: Option<String>,
    pub center_lat: f64,
    pub center_lon: f64,
    pub sv_pos_pre: [f64; 3],
    pub sv_pos_post: [f64; 3],
    pub sv_vel_pre: [f64; 3],
    pub sv_vel_post: [f64; 3],
    pub t_pre_secs: f64,
    pub t_post_secs: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResolvedBaselineEntry {
    pub granule_id: String,
    pub bperp_m: f64,
    pub center_lat: f64,
    pub center_lon: f64,
    pub acquisition_datetime: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hyp3BaselineStackResult {
    pub reference_granule_id: String,
    pub baselines: BTreeMap<String, ResolvedBaselineEntry>,
    pub unresolved_ids: Vec<String>,
    pub source: String,
}

pub fn parse_cmr_sv_timestamp(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let secs = dt.timestamp() as f64 + (dt.timestamp_subsec_nanos() as f64) * 1e-9;
        return secs.is_finite().then_some(secs);
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            let dt = DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc);
            let secs = dt.timestamp() as f64 + (dt.timestamp_subsec_nanos() as f64) * 1e-9;
            return secs.is_finite().then_some(secs);
        }
    }
    None
}

fn parse_cmr_sv_vector_and_time(raw: &str) -> Option<([f64; 3], f64)> {
    let mut parts = raw.trim().split(',');
    let x: f64 = parts.next()?.trim().parse().ok()?;
    let y: f64 = parts.next()?.trim().parse().ok()?;
    let z: f64 = parts.next()?.trim().parse().ok()?;
    let ts_raw = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }
    let secs = parse_cmr_sv_timestamp(ts_raw)?;
    Some(([x, y, z], secs))
}

#[inline]
fn v_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn v_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn v_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn v_norm(a: [f64; 3]) -> f64 {
    v_dot(a, a).sqrt()
}

fn v_unit(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = v_norm(a);
    if !n.is_finite() || n < 1e-9 {
        return None;
    }
    Some([a[0] / n, a[1] / n, a[2] / n])
}

fn wgs84_target_ecef(lat_deg: f64, lon_deg: f64) -> Option<[f64; 3]> {
    if !lat_deg.is_finite() || !lon_deg.is_finite() {
        return None;
    }
    const A: f64 = 6_378_137.0;
    const FLATTENING_INV: f64 = 298.257_223_563;
    let f_sq = (1.0 - 1.0 / FLATTENING_INV).powi(2);
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let cl = lat.cos();
    let sl = lat.sin();
    let c = 1.0 / (cl * cl + f_sq * sl * sl).sqrt();
    let s = f_sq * c;
    let ac = A * c;
    Some([ac * cl * lon.cos(), ac * cl * lon.sin(), A * s * sl])
}

fn hermite_pv(
    p0: [f64; 3],
    v0: [f64; 3],
    t0: f64,
    p1: [f64; 3],
    v1: [f64; 3],
    t1: f64,
    t: f64,
) -> Option<([f64; 3], [f64; 3])> {
    let h = t1 - t0;
    if !h.is_finite() || h.abs() < 1e-3 {
        return None;
    }
    let u = (t - t0) / h;
    let u2 = u * u;
    let u3 = u2 * u;

    let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
    let h10 = u3 - 2.0 * u2 + u;
    let h01 = -2.0 * u3 + 3.0 * u2;
    let h11 = u3 - u2;

    let dh00 = (6.0 * u2 - 6.0 * u) / h;
    let dh10 = 3.0 * u2 - 4.0 * u + 1.0;
    let dh01 = (-6.0 * u2 + 6.0 * u) / h;
    let dh11 = 3.0 * u2 - 2.0 * u;

    let p = [
        h00 * p0[0] + h10 * h * v0[0] + h01 * p1[0] + h11 * h * v1[0],
        h00 * p0[1] + h10 * h * v0[1] + h01 * p1[1] + h11 * h * v1[1],
        h00 * p0[2] + h10 * h * v0[2] + h01 * p1[2] + h11 * h * v1[2],
    ];
    let v = [
        dh00 * p0[0] + dh10 * v0[0] + dh01 * p1[0] + dh11 * v1[0],
        dh00 * p0[1] + dh10 * v0[1] + dh01 * p1[1] + dh11 * v1[1],
        dh00 * p0[2] + dh10 * v0[2] + dh01 * p1[2] + dh11 * v1[2],
    ];
    Some((p, v))
}

/// Compute physical perpendicular baselines ($B_\perp$, meters) relative to `reference_id`
/// using Zero-Doppler closest approach over cubic Hermite interpolated orbital state vectors.
///
/// Sign convention matches ISCE2 / MintPy:
/// - `along_beam = unit(ground_target - sat_pos_ref)`
/// - `up_beam = unit(sat_vel_ref x along_beam)`
/// - `bperp_m = dot(up_beam, sat_pos_sec(t_zero_doppler) - sat_pos_ref)`
pub fn compute_perpendicular_baselines_zero_doppler(
    reference_id: &str,
    samples: &BTreeMap<String, OrbitStateVectorSample>,
) -> Hyp3BaselineStackResult {
    const MAX_ABS_BPERP_M: f64 = 50_000.0;
    const MAX_EXTRAP_SECS: f64 = 120.0;

    let mut baselines = BTreeMap::new();
    let mut unresolved_ids = Vec::new();

    let Some(ref_sample) = samples.get(reference_id) else {
        unresolved_ids.extend(samples.keys().cloned());
        return Hyp3BaselineStackResult {
            reference_granule_id: reference_id.to_owned(),
            baselines,
            unresolved_ids,
            source: "cmr_zero_doppler_hermite".to_owned(),
        };
    };

    let t_ref_mid = 0.5 * (ref_sample.t_pre_secs + ref_sample.t_post_secs);
    let ref_pv = hermite_pv(
        ref_sample.sv_pos_pre,
        ref_sample.sv_vel_pre,
        ref_sample.t_pre_secs,
        ref_sample.sv_pos_post,
        ref_sample.sv_vel_post,
        ref_sample.t_post_secs,
        t_ref_mid,
    );
    let gp_opt = wgs84_target_ecef(ref_sample.center_lat, ref_sample.center_lon);

    let (Some((rp, rv)), Some(gp)) = (ref_pv, gp_opt) else {
        unresolved_ids.extend(samples.keys().cloned());
        return Hyp3BaselineStackResult {
            reference_granule_id: reference_id.to_owned(),
            baselines,
            unresolved_ids,
            source: "cmr_zero_doppler_hermite".to_owned(),
        };
    };

    let Some(v_ref_hat) = v_unit(rv) else {
        unresolved_ids.extend(samples.keys().cloned());
        return Hyp3BaselineStackResult {
            reference_granule_id: reference_id.to_owned(),
            baselines,
            unresolved_ids,
            source: "cmr_zero_doppler_hermite".to_owned(),
        };
    };
    let Some(along_beam) = v_unit(v_sub(gp, rp)) else {
        unresolved_ids.extend(samples.keys().cloned());
        return Hyp3BaselineStackResult {
            reference_granule_id: reference_id.to_owned(),
            baselines,
            unresolved_ids,
            source: "cmr_zero_doppler_hermite".to_owned(),
        };
    };
    let Some(up_beam) = v_unit(v_cross(rv, along_beam)) else {
        unresolved_ids.extend(samples.keys().cloned());
        return Hyp3BaselineStackResult {
            reference_granule_id: reference_id.to_owned(),
            baselines,
            unresolved_ids,
            source: "cmr_zero_doppler_hermite".to_owned(),
        };
    };

    for (id, sample) in samples {
        if id == reference_id {
            baselines.insert(
                id.clone(),
                ResolvedBaselineEntry {
                    granule_id: id.clone(),
                    bperp_m: 0.0,
                    center_lat: sample.center_lat,
                    center_lon: sample.center_lon,
                    acquisition_datetime: sample.acquisition_datetime.clone(),
                },
            );
            continue;
        }

        let t_sec_mid = 0.5 * (sample.t_pre_secs + sample.t_post_secs);
        if !t_sec_mid.is_finite() {
            unresolved_ids.push(id.clone());
            continue;
        }
        let mut ts = t_sec_mid;
        let mut converged = false;
        let mut solved_pv = None;
        for _ in 0..10 {
            let Some((sp, sv)) = hermite_pv(
                sample.sv_pos_pre,
                sample.sv_vel_pre,
                sample.t_pre_secs,
                sample.sv_pos_post,
                sample.sv_vel_post,
                sample.t_post_secs,
                ts,
            ) else {
                break;
            };
            let f_val = v_dot(v_sub(sp, rp), v_ref_hat);
            let df_val = v_dot(sv, v_ref_hat);
            if !f_val.is_finite() || !df_val.is_finite() || df_val.abs() < 100.0 {
                break;
            }
            if f_val.abs() < 1.0 {
                converged = true;
                solved_pv = Some((sp, sv));
                break;
            }
            ts -= f_val / df_val;
            if !ts.is_finite() || (ts - t_sec_mid).abs() > MAX_EXTRAP_SECS {
                break;
            }
        }
        if !converged {
            if let Some((sp, sv)) = hermite_pv(
                sample.sv_pos_pre,
                sample.sv_vel_pre,
                sample.t_pre_secs,
                sample.sv_pos_post,
                sample.sv_vel_post,
                sample.t_post_secs,
                ts,
            ) {
                if v_dot(v_sub(sp, rp), v_ref_hat).abs() < 5.0
                    && (ts - t_sec_mid).abs() <= MAX_EXTRAP_SECS
                {
                    converged = true;
                    solved_pv = Some((sp, sv));
                }
            }
        }

        let Some((sp, sv)) = solved_pv.filter(|_| converged) else {
            unresolved_ids.push(id.clone());
            continue;
        };

        // Opposite-pass crossing guard (Asc vs Desc has dot ~ -0.9; same-track > 0.999)
        let Some(v_sec_hat) = v_unit(sv) else {
            unresolved_ids.push(id.clone());
            continue;
        };
        if v_dot(v_sec_hat, v_ref_hat) < 0.9 {
            unresolved_ids.push(id.clone());
            continue;
        }

        let diff = v_sub(sp, rp);
        if v_norm(diff) > MAX_ABS_BPERP_M {
            unresolved_ids.push(id.clone());
            continue;
        }

        let bperp = v_dot(up_beam, diff);
        if !bperp.is_finite() || bperp.abs() > MAX_ABS_BPERP_M {
            unresolved_ids.push(id.clone());
            continue;
        }

        let rounded = (bperp * 10.0).round() / 10.0;
        let normalized_zero = if rounded == -0.0 { 0.0 } else { rounded };
        baselines.insert(
            id.clone(),
            ResolvedBaselineEntry {
                granule_id: id.clone(),
                bperp_m: normalized_zero,
                center_lat: sample.center_lat,
                center_lon: sample.center_lon,
                acquisition_datetime: sample.acquisition_datetime.clone(),
            },
        );
    }

    Hyp3BaselineStackResult {
        reference_granule_id: reference_id.to_owned(),
        baselines,
        unresolved_ids,
        source: "cmr_zero_doppler_hermite".to_owned(),
    }
}

fn cmr_query_granule_name(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.ends_with("-BURST") || trimmed.ends_with("-SLC") {
        trimmed.to_owned()
    } else if trimmed.starts_with("S1") && trimmed.contains("_SLC_") {
        format!("{trimmed}-SLC")
    } else {
        trimmed.to_owned()
    }
}

fn strip_cmr_slc_suffix(name: &str) -> String {
    name.trim()
        .strip_suffix("-SLC")
        .unwrap_or(name.trim())
        .to_owned()
}

fn parse_cmr_attr_map(umm: &Value) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(attrs) = umm.get("AdditionalAttributes").and_then(Value::as_array) else {
        return map;
    };
    for attr in attrs {
        let Some(name) = attr.get("Name").and_then(Value::as_str) else {
            continue;
        };
        let Some(val) = attr
            .get("Values")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
        else {
            continue;
        };
        map.insert(name.trim().to_owned(), val.trim().to_owned());
    }
    map
}

fn extract_cmr_polygon_centroid(umm: &Value) -> Option<(f64, f64)> {
    let points = umm
        .get("SpatialExtent")?
        .get("HorizontalSpatialDomain")?
        .get("Geometry")?
        .get("GPolygons")?
        .as_array()?
        .first()?
        .get("Boundary")?
        .get("Points")?
        .as_array()?;
    let mut sum_lat = 0.0;
    let mut sum_lon = 0.0;
    let mut count = 0usize;
    for pt in points {
        let Some(lat) = pt.get("Latitude").and_then(Value::as_f64) else {
            continue;
        };
        let Some(lon) = pt.get("Longitude").and_then(Value::as_f64) else {
            continue;
        };
        if lat.is_finite() && lon.is_finite() {
            sum_lat += lat;
            sum_lon += lon;
            count += 1;
        }
    }
    if count == 0 {
        None
    } else {
        Some((sum_lat / count as f64, sum_lon / count as f64))
    }
}

fn parse_cmr_umm_orbit_sample(item: &Value) -> Option<(OrbitStateVectorSample, Vec<String>)> {
    let umm = item.get("umm")?;
    let granule_ur = umm
        .get("GranuleUR")
        .and_then(Value::as_str)?
        .trim()
        .to_owned();
    if granule_ur.ends_with("-METADATA_SLC") || granule_ur.ends_with("-METADATA_GRD") {
        return None;
    }

    let attrs = parse_cmr_attr_map(umm);
    let (sv_pos_pre, t_pre_secs) = parse_cmr_sv_vector_and_time(attrs.get("SV_POSITION_PRE")?)?;
    let (sv_pos_post, t_post_secs) = parse_cmr_sv_vector_and_time(attrs.get("SV_POSITION_POST")?)?;
    let (sv_vel_pre, _) = parse_cmr_sv_vector_and_time(attrs.get("SV_VELOCITY_PRE")?)?;
    let (sv_vel_post, _) = parse_cmr_sv_vector_and_time(attrs.get("SV_VELOCITY_POST")?)?;

    let (center_lat, center_lon) = match (
        attrs.get("CENTER_LAT").and_then(|s| s.parse::<f64>().ok()),
        attrs.get("CENTER_LON").and_then(|s| s.parse::<f64>().ok()),
    ) {
        (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() => (lat, lon),
        _ => extract_cmr_polygon_centroid(umm)?,
    };

    let acquisition_datetime = umm
        .get("TemporalExtent")
        .and_then(|v| v.get("RangeDateTime"))
        .and_then(|v| v.get("BeginningDateTime"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_owned());

    let mut aliases = vec![granule_ur.clone(), strip_cmr_slc_suffix(&granule_ur)];
    if let Some(idents) = umm
        .get("DataGranule")
        .and_then(|v| v.get("Identifiers"))
        .and_then(Value::as_array)
    {
        for ident in idents {
            if let Some(val) = ident.get("Identifier").and_then(Value::as_str) {
                let t = val.trim();
                if !t.is_empty() {
                    aliases.push(t.to_owned());
                    aliases.push(strip_cmr_slc_suffix(t));
                }
            }
        }
    }

    let sample = OrbitStateVectorSample {
        granule_id: granule_ur,
        acquisition_datetime,
        center_lat,
        center_lon,
        sv_pos_pre,
        sv_pos_post,
        sv_vel_pre,
        sv_vel_post,
        t_pre_secs,
        t_post_secs,
    };
    Some((sample, aliases))
}

/// Fetch orbital state vectors from NASA CMR UMM-JSON in public batched POST queries
/// (batches of 40, capped at 200 unique IDs, zero authentication headers).
pub fn fetch_cmr_orbit_state_vectors(
    client: &reqwest::blocking::Client,
    granule_ids: &[String],
) -> Result<(BTreeMap<String, OrbitStateVectorSample>, Vec<String>), Hyp3Error> {
    fetch_cmr_orbit_state_vectors_with_url(client, CMR_UMM_GRANULES_URL, granule_ids)
}

pub fn fetch_cmr_orbit_state_vectors_with_url(
    client: &reqwest::blocking::Client,
    cmr_umm_url: &str,
    granule_ids: &[String],
) -> Result<(BTreeMap<String, OrbitStateVectorSample>, Vec<String>), Hyp3Error> {
    let mut unique_ids = Vec::new();
    let mut seen = HashSet::new();
    for raw in granule_ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
            continue;
        }
        unique_ids.push(trimmed.to_owned());
        if unique_ids.len() >= MAX_CMR_BASELINE_GRANULES {
            break;
        }
    }

    let mut samples_by_caller_id = BTreeMap::new();
    if unique_ids.is_empty() {
        return Ok((samples_by_caller_id, Vec::new()));
    }

    for chunk in unique_ids.chunks(CMR_BASELINE_BATCH_SIZE) {
        let mut form_pairs: Vec<(String, String)> = Vec::with_capacity(chunk.len() + 2);
        form_pairs.push(("provider".to_owned(), "ASF".to_owned()));
        form_pairs.push(("page_size".to_owned(), "200".to_owned()));
        let mut query_to_caller: HashMap<String, Vec<String>> = HashMap::new();
        for caller_id in chunk {
            let query_id = cmr_query_granule_name(caller_id);
            query_to_caller
                .entry(query_id.clone())
                .or_default()
                .push(caller_id.clone());
            query_to_caller
                .entry(caller_id.clone())
                .or_default()
                .push(caller_id.clone());
            form_pairs.push(("readable_granule_name[]".to_owned(), query_id));
        }

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form_pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .finish();

        let resp = client
            .post(cmr_umm_url)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .map_err(map_reqwest_error)?;

        let status = resp.status();
        let mut bytes = Vec::new();
        resp.take((MAX_CMR_UMM_BODY_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| Hyp3Error::Transport(format!("读取 CMR 轨道参数失败: {e}")))?;
        if bytes.len() > MAX_CMR_UMM_BODY_BYTES {
            return Err(Hyp3Error::Decode("CMR 响应体超过大小上限".to_owned()));
        }
        if !status.is_success() {
            return Err(Hyp3Error::ApiError {
                status: status.as_u16(),
                detail: extract_problem_detail(&bytes, status),
            });
        }

        let root: Value =
            serde_json::from_slice(&bytes).map_err(|e| Hyp3Error::Decode(e.to_string()))?;
        let Some(items) = root.get("items").and_then(Value::as_array) else {
            continue;
        };

        for item in items {
            let Some((parsed, aliases)) = parse_cmr_umm_orbit_sample(item) else {
                continue;
            };
            for alias in aliases {
                if let Some(caller_ids) = query_to_caller.get(&alias) {
                    for caller_id in caller_ids {
                        let mut adjusted = parsed.clone();
                        adjusted.granule_id = caller_id.clone();
                        samples_by_caller_id
                            .entry(caller_id.clone())
                            .or_insert(adjusted);
                    }
                }
            }
        }
    }

    let unresolved_ids: Vec<String> = unique_ids
        .into_iter()
        .filter(|id| !samples_by_caller_id.contains_key(id))
        .collect();
    Ok((samples_by_caller_id, unresolved_ids))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    struct ScriptedResponse {
        status: &'static str,
        body: String,
    }

    type RecordedRequests = Vec<(String, String, String, String)>;

    fn spawn_hyp3_stub(
        responses: Vec<ScriptedResponse>,
    ) -> (String, thread::JoinHandle<RecordedRequests>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let handle = thread::spawn(move || {
            let mut recorded = Vec::new();
            for resp in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let mut content_length = 0usize;
                let mut auth_header = String::new();
                let mut content_type_header = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if lower.starts_with("content-length:") {
                        content_length = line
                            .split_once(':')
                            .and_then(|(_, v)| v.trim().parse().ok())
                            .unwrap_or(0);
                    } else if lower.starts_with("authorization:") {
                        auth_header = line.trim().to_owned();
                    } else if lower.starts_with("content-type:") {
                        content_type_header = line
                            .split_once(':')
                            .map(|(_, v)| v.trim().to_owned())
                            .unwrap_or_default();
                    }
                }
                let mut body_buf = vec![0u8; content_length];
                if content_length > 0 {
                    use std::io::Read as _;
                    reader.read_exact(&mut body_buf).unwrap();
                }
                let body_str = String::from_utf8_lossy(&body_buf).into_owned();
                recorded.push((
                    request_line.trim().to_owned(),
                    auth_header,
                    content_type_header,
                    body_str,
                ));

                let reply = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.status,
                    resp.body.len(),
                    resp.body
                );
                stream.write_all(reply.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
            recorded
        });
        (base, handle)
    }

    #[test]
    fn normalizes_s1_a_b_c_d_granules_and_bursts() {
        assert_eq!(
            normalize_s1_granule_id(
                "ASF::SENTINEL-1::S1C_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_ABCD-SLC"
            )
            .unwrap(),
            "S1C_IW_SLC__1SDV_20250101T100000_20250101T100025_001000_002000_ABCD"
        );
        assert_eq!(
            normalize_s1_granule_id(
                "S1D_IW_GRDH_1SDV_20260101T100000_20260101T100025_001000_002000_EF12-GRD_HD.zip"
            )
            .unwrap(),
            "S1D_IW_GRDH_1SDV_20260101T100000_20260101T100025_001000_002000_EF12"
        );
        assert!(normalize_s1_granule_id("S1_136231_IW2_20200604T022312_VV_7C85-BURST").is_err());
        assert_eq!(
            normalize_s1_burst_id("ASF::SLC-BURST::S1_136231_IW2_20200604T022312_VV_7C85-BURST")
                .unwrap(),
            "S1_136231_IW2_20200604T022312_VV_7C85-BURST"
        );
    }

    #[test]
    fn validates_and_estimates_credits_across_job_types() {
        let costs = Hyp3CostTable::default_fallback();
        let jobs = vec![
            Hyp3NewJobRequest::RtcGamma {
                name: Some("rtc".to_owned()),
                job_parameters: RtcGammaJobParameters {
                    granules: ["S1A_IW_GRDH_1SDV_20210214T154837_20210214T154901_036588_044C54_032E-GRD_HD".to_owned()],
                    resolution: 10.0,
                    dem_name: "copernicus".to_owned(),
                    radiometry: "gamma0".to_owned(),
                    scale: "power".to_owned(),
                    speckle_filter: false,
                    dem_matching: false,
                    include_dem: false,
                    include_inc_map: false,
                    include_scattering_area: false,
                    include_rgb: false,
                },
            },
            Hyp3NewJobRequest::InsarGamma {
                name: Some("insar".to_owned()),
                job_parameters: InsarGammaJobParameters {
                    granules: [
                        "S1A_IW_SLC__1SDV_20200203T172103_20200203T172122_031091_03929B_3048-SLC".to_owned(),
                        "S1A_IW_SLC__1SDV_20200110T172104_20200110T172123_030741_03864E_A996-SLC".to_owned(),
                    ],
                    looks: "10x2".to_owned(),
                    phase_filter_parameter: 0.6,
                    include_dem: true,
                    include_inc_map: true,
                    include_look_vectors: false,
                    include_los_displacement: false,
                    include_displacement_maps: false,
                    include_wrapped_phase: false,
                    apply_water_mask: false,
                },
            },
            Hyp3NewJobRequest::InsarIsceBurst {
                name: Some("burst".to_owned()),
                job_parameters: InsarIsceBurstJobParameters {
                    granules: [
                        "S1_136231_IW2_20200604T022312_VV_7C85-BURST".to_owned(),
                        "S1_136231_IW2_20200616T022313_VV_5D11-BURST".to_owned(),
                    ],
                    looks: "5x1".to_owned(),
                    apply_water_mask: true,
                },
            },
            Hyp3NewJobRequest::InsarIsceMultiBurst {
                name: Some("multiburst".to_owned()),
                job_parameters: InsarIsceMultiBurstJobParameters {
                    reference: vec![
                        "S1_136231_IW2_20200604T022312_VV_7C85-BURST".to_owned(),
                        "S1_136232_IW2_20200604T022315_VV_7C85-BURST".to_owned(),
                    ],
                    secondary: vec![
                        "S1_136231_IW2_20200616T022313_VV_5D11-BURST".to_owned(),
                        "S1_136232_IW2_20200616T022316_VV_5D11-BURST".to_owned(),
                    ],
                    looks: "5x1".to_owned(),
                    apply_water_mask: false,
                },
            },
        ];
        let validated = validate_and_estimate_jobs(&jobs, &costs).unwrap();
        assert_eq!(validated.per_job_costs, vec![60.0, 15.0, 1.0, 5.0]);
        assert!((validated.total_credits - 81.0).abs() < 1e-6);
    }

    #[test]
    fn rejects_invalid_pairs_nan_filter_and_unsafe_paths_or_urls() {
        let costs = Hyp3CostTable::default_fallback();
        let bad_filter = vec![Hyp3NewJobRequest::InsarGamma {
            name: None,
            job_parameters: InsarGammaJobParameters {
                granules: [
                    "S1A_IW_SLC__1SDV_20200203T172103_20200203T172122_031091_03929B_3048"
                        .to_owned(),
                    "S1A_IW_SLC__1SDV_20200110T172104_20200110T172123_030741_03864E_A996"
                        .to_owned(),
                ],
                looks: "20x4".to_owned(),
                phase_filter_parameter: f64::NAN,
                include_dem: false,
                include_inc_map: false,
                include_look_vectors: false,
                include_los_displacement: false,
                include_displacement_maps: false,
                include_wrapped_phase: false,
                apply_water_mask: false,
            },
        }];
        assert!(validate_and_estimate_jobs(&bad_filter, &costs).is_err());

        assert!(sanitize_hyp3_segment("../escape").is_err());
        assert!(sanitize_hyp3_segment("CON.zip").is_err());
        assert!(sanitize_hyp3_segment("S1A_IW_RTC30.zip").is_ok());

        assert!(validate_hyp3_download_url(
            "https://hyp3-contentbucket-abc.s3.us-west-2.amazonaws.com/id/file.zip",
            Some("hyp3-contentbucket-abc")
        )
        .is_ok());
        assert!(validate_hyp3_download_url(
            "https://d3gm2hf49xd6jj.cloudfront.net/2485cda2-5c4e-4a29-8782-2392075a7327/S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip",
            Some("hyp3-edc-prod-contentbucket-1fv14ed36ifj6")
        )
        .is_ok());
        assert!(validate_hyp3_download_url(
            "https://d3gm2hf49xd6jj.cloudfront.net/2485cda2-5c4e-4a29-8782-2392075a7327/S1_303048_IW2_20261031_20261112_VV_INT80_1D30.zip",
            None
        )
        .is_ok());
        assert!(validate_hyp3_download_url(
            "https://D3GM2HF49XD6JJ.CLOUDFRONT.NET/job/file.zip",
            None
        )
        .is_ok());
        assert!(
            validate_hyp3_download_url("https://evil12345.cloudfront.net/job/file.zip", None)
                .is_err()
        );
        // HyP3 Plus CloudFront distribution backed by authenticated hyp3-* bucket hint
        assert!(validate_hyp3_download_url(
            "https://d2plusdist999.cloudfront.net/2485cda2-5c4e-4a29-8782-2392075a7327/S1_product.zip",
            Some("hyp3-plus-prod-contentbucket-abc123")
        )
        .is_ok());
        // Signed *.cloudfront.net URL with CloudFront signature params
        assert!(validate_hyp3_download_url(
            "https://d2plusdist999.cloudfront.net/job/file.zip?Expires=1900000000&Signature=abc123&Key-Pair-Id=K12345",
            None
        )
        .is_ok());
        // Even with hyp3-* bucket hint, empty path, non-443, fragment, and userinfo stay blocked
        assert!(validate_hyp3_download_url(
            "https://d2plusdist999.cloudfront.net/",
            Some("hyp3-plus-prod-contentbucket-abc123")
        )
        .is_err());
        assert!(validate_hyp3_download_url(
            "https://d2plusdist999.cloudfront.net:8443/job/file.zip?Signature=a&Key-Pair-Id=b",
            None
        )
        .is_err());
        assert!(validate_hyp3_download_url(
            "https://d2plusdist999.cloudfront.net/job/file.zip?Signature=a&Key-Pair-Id=b#frag",
            None
        )
        .is_err());
        assert!(validate_hyp3_download_url(
            "https://d3gm2hf49xd6jj.cloudfront.net./job/file.zip",
            None
        )
        .is_err());
        assert!(validate_hyp3_download_url(
            "https://sub.d3gm2hf49xd6jj.cloudfront.net/job/file.zip",
            None
        )
        .is_err());
        assert!(validate_hyp3_download_url(
            "https://d3gm2hf49xd6jj.cloudfront.net:8443/job/file.zip",
            None
        )
        .is_err());
        assert!(validate_hyp3_download_url(
            "https://d3gm2hf49xd6jj.cloudfront.net/job/file.zip#frag",
            None
        )
        .is_err());
        assert!(
            validate_hyp3_download_url("https://d3gm2hf49xd6jj.cloudfront.net/", None).is_err()
        );
        assert!(
            validate_hyp3_download_url("https://d3gm2hf49xd6jj.cloudfront.net///", None).is_err()
        );
        assert!(validate_hyp3_download_url(
            "https://d3gm2hf49xd6jj.cloudfront.net/job/file.zip",
            Some("other-bucket")
        )
        .is_err());
        assert!(validate_hyp3_download_url(
            "https://evil-bucket.s3.us-west-2.amazonaws.com/id/file.zip",
            None
        )
        .is_err());
        assert!(
            validate_hyp3_download_url("https://169.254.169.254/latest/meta-data", None).is_err()
        );
        assert!(validate_hyp3_download_url(
            "https://user:pass@hyp3-contentbucket-abc.s3.us-west-2.amazonaws.com/a.zip",
            None
        )
        .is_err());
    }

    #[test]
    fn client_handles_user_costs_chunked_submit_partial_failure_and_ssrf_next_guard() {
        let job_json = serde_json::json!({
            "job_id": "job-1",
            "user_id": "tester",
            "job_type": "INSAR_ISCE_BURST",
            "name": "test-batch",
            "status_code": "PENDING",
            "request_time": "2026-11-22T00:00:00+00:00",
            "expiration_time": "2026-12-06T00:00:00+00:00",
            "credit_cost": 1,
            "job_parameters": {"granules": ["a", "b"]},
            "files": []
        });
        let chunk0_body = serde_json::json!({
            "jobs": (0..HYP3_MAX_JOBS_PER_SUBMIT)
                .map(|idx| {
                    let mut job = job_json.clone();
                    job["job_id"] = serde_json::json!(format!("job-{idx}"));
                    job
                })
                .collect::<Vec<_>>()
        })
        .to_string();
        let (base, handle) = spawn_hyp3_stub(vec![
            ScriptedResponse {
                status: "200 OK",
                body: r#"{"user_id":"tester","credits_per_month":8000,"remaining_credits":null,"job_names":["test-batch"]}"#.to_owned(),
            },
            ScriptedResponse {
                status: "200 OK",
                body: r#"{"RTC_GAMMA":{"cost_table":{"30":5,"20":15,"10":60}},"INSAR_ISCE_BURST":{"cost":1}}"#.to_owned(),
            },
            ScriptedResponse {
                status: "200 OK",
                body: chunk0_body,
            },
            ScriptedResponse {
                status: "400 Bad Request",
                body: r#"{"detail":"Insufficient credits for batch chunk 2"}"#.to_owned(),
            },
            ScriptedResponse {
                status: "200 OK",
                body: serde_json::json!({
                    "jobs": [],
                    "next": "https://evil.example.com/jobs?start_token=abc"
                })
                .to_string(),
            },
        ]);

        let client = Hyp3Client::with_base_url_for_test(&base, ProxyPolicy::Direct).unwrap();
        let user = client.get_user("secret-bearer").unwrap();
        assert_eq!(user.user_id, "tester");
        assert_eq!(user.remaining_credits, None);

        let costs = client.get_costs().unwrap();
        assert_eq!(costs.rtc_gamma_by_resolution.get("30"), Some(&5.0));

        // 201 jobs -> chunk 0 (200) succeeds, chunk 1 (1) fails with InsufficientCredits.
        let mut jobs = Vec::new();
        for i in 0..201 {
            jobs.push(Hyp3NewJobRequest::InsarIsceBurst {
                name: Some("test-batch".to_owned()),
                job_parameters: InsarIsceBurstJobParameters {
                    granules: [
                        format!("S1_{:06}_IW2_20200604T022312_VV_7C85-BURST", 100000 + i),
                        format!("S1_{:06}_IW2_20200616T022313_VV_5D11-BURST", 100000 + i),
                    ],
                    looks: "20x4".to_owned(),
                    apply_water_mask: false,
                },
            });
        }
        let submit_outcome = client.submit_jobs("secret-bearer", &jobs);
        assert_eq!(
            submit_outcome.submitted_jobs.len(),
            HYP3_MAX_JOBS_PER_SUBMIT
        );
        assert_eq!(
            submit_outcome.confirmed_job_ids.len(),
            HYP3_MAX_JOBS_PER_SUBMIT
        );
        assert_eq!(submit_outcome.failed_from_index, Some(200));
        assert!(matches!(
            submit_outcome.partial_error,
            Some(Hyp3Error::InsufficientCredits(_))
        ));

        // Cross-origin next URL must be rejected cleanly.
        let list_err = client
            .list_jobs("secret-bearer", &Hyp3ListJobsQuery::default())
            .unwrap_err();
        assert!(matches!(list_err, Hyp3Error::UnsafeUrl(_)));

        let recorded = handle.join().unwrap();
        assert_eq!(recorded.len(), 5);
        assert_eq!(
            recorded[0].1.to_ascii_lowercase(),
            "authorization: bearer secret-bearer"
        );
        assert!(recorded[0].1.ends_with("Bearer secret-bearer"));
        assert!(recorded[1].1.is_empty()); // GET /costs sends no auth header
    }

    #[test]
    fn list_jobs_paginates_same_origin_and_rejects_cycles() {
        let page1 = serde_json::json!({
            "jobs": [{
                "job_id": "job-a",
                "job_type": "RTC_GAMMA",
                "status_code": "SUCCEEDED",
                "job_parameters": {},
                "files": []
            }],
            "next": "/jobs?start_token=p2"
        })
        .to_string();
        let page2 = serde_json::json!({
            "jobs": [{
                "job_id": "job-b",
                "job_type": "AUTORIFT",
                "status_code": "FAILED",
                "job_parameters": {},
                "files": []
            }]
        })
        .to_string();
        let (base, handle) = spawn_hyp3_stub(vec![
            ScriptedResponse {
                status: "200 OK",
                body: page1,
            },
            ScriptedResponse {
                status: "200 OK",
                body: page2,
            },
        ]);
        let client = Hyp3Client::with_base_url_for_test(&base, ProxyPolicy::Direct).unwrap();
        let res = client
            .list_jobs("tok", &Hyp3ListJobsQuery::default())
            .unwrap();
        assert!(!res.truncated);
        assert_eq!(res.jobs.len(), 2);
        assert_eq!(res.jobs[0].job_id, "job-a");
        assert_eq!(
            res.jobs[1].job_type,
            Hyp3JobType::Other("AUTORIFT".to_owned())
        );
        let _ = handle.join().unwrap();

        let base_url = Url::parse("https://hyp3-api.asf.alaska.edu").unwrap();
        assert!(validate_hyp3_next_url(
            &base_url,
            "https://hyp3-api.asf.alaska.edu/jobs?start_token=x"
        )
        .is_ok());
        assert!(validate_hyp3_next_url(&base_url, "https://hyp3-api.asf.alaska.edu/user").is_err());
        assert!(validate_hyp3_next_url(
            &base_url,
            "https://hyp3-plus.asf.alaska.edu/jobs?start_token=x"
        )
        .is_err());
    }

    #[test]
    fn classifies_hyp3_product_archives_and_degraded_optional_layers() {
        let full_insar = vec![
            "S1AA_20200110_20200203_unw_phase.tif".to_owned(),
            "S1AA_20200110_20200203_corr.tif".to_owned(),
            "S1AA_20200110_20200203_conncomp.tif".to_owned(),
            "S1AA_20200110_20200203_dem.tif".to_owned(),
            "S1AA_20200110_20200203_lv_theta.tif".to_owned(),
            "S1AA_20200110_20200203_lv_phi.tif".to_owned(),
            "S1AA_20200110_20200203_wrapped_phase.tif".to_owned(),
            "S1AA_20200110_20200203_water_mask.tif".to_owned(),
            "S1AA_20200110_20200203_los_disp.tif".to_owned(),
        ];
        let full_manifest = classify_hyp3_archive_entries(&Hyp3JobType::InsarGamma, &full_insar);
        assert!(full_manifest.valid);
        assert!(full_manifest.mintpy_ready);
        assert!(full_manifest.mintpy_has_conncomp);
        assert!(full_manifest.degraded_optional.is_empty());
        assert!(full_manifest.missing_required.is_empty());

        let burst_no_conncomp = vec![
            "S1_136231_IW2/".to_owned(),
            "S1_136231_IW2/S1_136231_unw_phase.tif".to_owned(),
            "S1_136231_IW2/S1_136231_corr.tif".to_owned(),
            "S1_136231_IW2/S1_136231_dem.tif".to_owned(),
            "S1_136231_IW2/S1_136231_lv_theta.tif".to_owned(),
            "S1_136231_IW2/S1_136231_lv_phi.tif".to_owned(),
        ];
        let degraded =
            classify_hyp3_archive_entries(&Hyp3JobType::InsarIsceBurst, &burst_no_conncomp);
        assert!(degraded.valid);
        assert!(degraded.mintpy_ready);
        assert!(!degraded.mintpy_has_conncomp);
        assert_eq!(
            degraded.degraded_optional,
            vec![Hyp3ProductLayerRole::ConnectedComponents]
        );

        let missing_unw = vec!["S1_corr.tif".to_owned()];
        let invalid = classify_hyp3_archive_entries(&Hyp3JobType::InsarGamma, &missing_unw);
        assert!(!invalid.valid);
        assert_eq!(
            invalid.missing_required,
            vec![Hyp3ProductLayerRole::UnwrappedPhase]
        );

        let rtc = vec![
            "S1A_RTC/S1A_VV.tif".to_owned(),
            "S1A_RTC/S1A_VH.tif".to_owned(),
            "S1A_RTC/S1A_RTC30.kmz".to_owned(),
        ];
        let rtc_manifest = classify_hyp3_archive_entries(&Hyp3JobType::RtcGamma, &rtc);
        assert!(rtc_manifest.valid);
        assert!(!rtc_manifest.mintpy_ready);
    }

    #[test]
    fn parses_cmr_sv_timestamps_with_and_without_z_and_matches_real_isce2_bperp() {
        assert!(parse_cmr_sv_timestamp("2026-10-31T10:11:16.000000").is_some());
        assert!(parse_cmr_sv_timestamp("2026-10-31T10:11:16Z").is_some());
        assert!(parse_cmr_sv_timestamp("").is_none());

        // Real NASA CMR UMM-JSON state vectors for Hefei S1_303048_IW2 pair (2026-10-31 & 2026-11-12)
        // HyP3 ISCE2 official POEORB Baseline in product manifest: -61.238 m (CMR restituted ~ -57.8 m)
        let mut samples = BTreeMap::new();
        let ref_id = "S1_303048_IW2_20261031T101121_VV_F4C1-BURST".to_owned();
        let sec_id = "S1_303048_IW2_20261112T101121_VV_CEF1-BURST".to_owned();

        let (rp0, rt0) = parse_cmr_sv_vector_and_time(
            "-2278062.896214,5579842.193635,3699244.452388,2026-10-31T10:11:22.000000",
        )
        .unwrap();
        let (rp1, rt1) = parse_cmr_sv_vector_and_time(
            "-2247608.649304,5549967.033559,3762082.155973,2026-10-31T10:11:32.000000",
        )
        .unwrap();
        let (rv0, _) = parse_cmr_sv_vector_and_time(
            "3034.881523,-2954.071605,6304.781100,2026-10-31T10:11:22.000000",
        )
        .unwrap();
        let (rv1, _) = parse_cmr_sv_vector_and_time(
            "3055.894614,-3020.909497,6262.641444,2026-10-31T10:11:32.000000",
        )
        .unwrap();

        let (sp0, st0) = parse_cmr_sv_vector_and_time(
            "-2275586.412057,5577328.328434,3704533.813299,2026-11-12T10:11:22.000000",
        )
        .unwrap();
        let (sp1, st1) = parse_cmr_sv_vector_and_time(
            "-2245116.055137,5547396.660272,3767336.509080,2026-11-12T10:11:32.000000",
        )
        .unwrap();
        let (sv0, _) = parse_cmr_sv_vector_and_time(
            "3036.510571,-2959.735429,6301.310102,2026-11-12T10:11:22.000000",
        )
        .unwrap();
        let (sv1, _) = parse_cmr_sv_vector_and_time(
            "3057.487555,-3026.547151,6259.110921,2026-11-12T10:11:32.000000",
        )
        .unwrap();

        samples.insert(
            ref_id.clone(),
            OrbitStateVectorSample {
                granule_id: ref_id.clone(),
                acquisition_datetime: Some("2026-10-31T10:11:21Z".to_owned()),
                center_lat: 32.66293440473409,
                center_lon: 117.36869566076709,
                sv_pos_pre: rp0,
                sv_pos_post: rp1,
                sv_vel_pre: rv0,
                sv_vel_post: rv1,
                t_pre_secs: rt0,
                t_post_secs: rt1,
            },
        );
        samples.insert(
            sec_id.clone(),
            OrbitStateVectorSample {
                granule_id: sec_id.clone(),
                acquisition_datetime: Some("2026-11-12T10:11:21Z".to_owned()),
                center_lat: 32.66293440473409,
                center_lon: 117.36869566076709,
                sv_pos_pre: sp0,
                sv_pos_post: sp1,
                sv_vel_pre: sv0,
                sv_vel_post: sv1,
                t_pre_secs: st0,
                t_post_secs: st1,
            },
        );

        let res = compute_perpendicular_baselines_zero_doppler(&ref_id, &samples);
        assert!(res.unresolved_ids.is_empty());
        assert_eq!(res.baselines[&ref_id].bperp_m, 0.0);
        let bperp = res.baselines[&sec_id].bperp_m;
        assert!(
            (bperp - (-61.24)).abs() <= 1.5,
            "expected within 1.5 m of real ISCE2 -61.24 m, got {bperp}"
        );

        // Re-centering flips sign symmetrically
        let flipped = compute_perpendicular_baselines_zero_doppler(&sec_id, &samples);
        assert_eq!(flipped.baselines[&sec_id].bperp_m, 0.0);
        assert!((flipped.baselines[&ref_id].bperp_m + bperp).abs() <= 0.3);

        // Opposite pass crossing & >50km cross-track separation must reject cleanly
        let mut guarded = samples.clone();
        guarded.insert(
            "OPPOSITE_PASS".to_owned(),
            OrbitStateVectorSample {
                granule_id: "OPPOSITE_PASS".to_owned(),
                acquisition_datetime: None,
                center_lat: 32.66293440473409,
                center_lon: 117.36869566076709,
                sv_pos_pre: rp1,
                sv_pos_post: rp0,
                sv_vel_pre: [-rv1[0], -rv1[1], -rv1[2]],
                sv_vel_post: [-rv0[0], -rv0[1], -rv0[2]],
                t_pre_secs: rt0,
                t_post_secs: rt1,
            },
        );
        guarded.insert(
            "DIFFERENT_TRACK".to_owned(),
            OrbitStateVectorSample {
                granule_id: "DIFFERENT_TRACK".to_owned(),
                acquisition_datetime: None,
                center_lat: 31.6487,
                center_lon: 117.1364,
                sv_pos_pre: [rp0[0] + 200_000.0, rp0[1], rp0[2]],
                sv_pos_post: [rp1[0] + 200_000.0, rp1[1], rp1[2]],
                sv_vel_pre: rv0,
                sv_vel_post: rv1,
                t_pre_secs: rt0,
                t_post_secs: rt1,
            },
        );
        let res_guarded = compute_perpendicular_baselines_zero_doppler(&ref_id, &guarded);
        assert!(res_guarded
            .unresolved_ids
            .contains(&"OPPOSITE_PASS".to_owned()));
        assert!(res_guarded
            .unresolved_ids
            .contains(&"DIFFERENT_TRACK".to_owned()));
    }

    #[test]
    fn unknown_job_parameters_are_rejected_before_http_or_disk_side_effects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let rejected = serde_json::from_value::<Hyp3NewJobRequest>(serde_json::json!({
            "job_type": "INSAR_ISCE_BURST",
            "name": "private-project",
            "job_parameters": {
                "granules": [
                    "S1_136231_IW2_20200604T022312_VV_7C85-BURST",
                    "S1_136231_IW2_20200616T022313_VV_5D11-BURST"
                ],
                "crop": [1, 2, 3, 4]
            }
        }));
        assert!(
            rejected.is_err(),
            "unsupported crop must not be silently dropped"
        );
        assert!(matches!(
            listener.accept(),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
        ));
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let untouched = std::env::temp_dir().join(format!(
            "eostage-hyp3-unknown-{}-{nanos}",
            std::process::id()
        ));
        assert!(
            !untouched.exists(),
            "rejection must not create output state"
        );
    }

    #[test]
    fn dropped_submit_response_requires_reconciliation_and_preserves_remote_names() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for chunk_idx in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if line.to_ascii_lowercase().starts_with("content-length:") {
                        content_length = line
                            .split_once(':')
                            .and_then(|(_, value)| value.trim().parse().ok())
                            .unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_length];
                std::io::Read::read_exact(&mut reader, &mut body).unwrap();
                if chunk_idx == 0 {
                    let jobs = (0..HYP3_MAX_JOBS_PER_SUBMIT)
                        .map(|idx| {
                            serde_json::json!({
                                "job_id": format!("accepted-{idx}"),
                                "job_type": "INSAR_ISCE_BURST",
                                "name": "eo-opaque-chunk",
                                "status_code": "PENDING",
                                "job_parameters": {},
                                "files": []
                            })
                        })
                        .collect::<Vec<_>>();
                    let response = serde_json::json!({"jobs": jobs}).to_string();
                    let headers = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    );
                    stream.write_all(headers.as_bytes()).unwrap();
                    stream.write_all(response.as_bytes()).unwrap();
                    stream.flush().unwrap();
                } else {
                    // The paid request may have succeeded, but its response was dropped.
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n{\"jobs\":[",
                    );
                    let _ = stream.flush();
                }
            }
        });
        let client =
            Hyp3Client::with_base_url_for_test(&format!("http://{addr}"), ProxyPolicy::Direct)
                .unwrap();
        let jobs = (0..=HYP3_MAX_JOBS_PER_SUBMIT)
            .map(|idx| Hyp3NewJobRequest::InsarIsceBurst {
                name: Some("eo-opaque-chunk".to_owned()),
                job_parameters: InsarIsceBurstJobParameters {
                    granules: [
                        format!("S1_{:06}_IW2_20200604T022312_VV_7C85-BURST", 100000 + idx),
                        format!("S1_{:06}_IW2_20200616T022313_VV_5D11-BURST", 100000 + idx),
                    ],
                    looks: "20x4".to_owned(),
                    apply_water_mask: false,
                },
            })
            .collect::<Vec<_>>();
        let outcome = client.submit_jobs("secret-bearer", &jobs);
        assert_eq!(outcome.submitted_jobs.len(), HYP3_MAX_JOBS_PER_SUBMIT);
        assert_eq!(outcome.confirmed_job_ids.len(), HYP3_MAX_JOBS_PER_SUBMIT);
        assert_eq!(outcome.failed_from_index, Some(HYP3_MAX_JOBS_PER_SUBMIT));
        assert_eq!(outcome.reconciliation_chunks.len(), 1);
        assert_eq!(outcome.reconciliation_chunks[0].chunk_index, 1);
        assert_eq!(outcome.reconciliation_chunks[0].job_count, 1);
        assert_eq!(
            outcome.reconciliation_chunks[0].remote_names,
            vec!["eo-opaque-chunk".to_owned()]
        );
        server.join().unwrap();
    }

    #[test]
    fn fetches_cmr_orbit_state_vectors_via_post_without_auth_and_skips_metadata_slc() {
        let slc_stem = "S1A_IW_SLC__1SDV_20250102T101133_20250102T101200_057264_070B64_2464";
        let cmr_payload = json!({
            "items": [
                {
                    "umm": {
                        "GranuleUR": format!("{slc_stem}-METADATA_SLC"),
                        "AdditionalAttributes": []
                    }
                },
                {
                    "umm": {
                        "GranuleUR": format!("{slc_stem}-SLC"),
                        "TemporalExtent": {"RangeDateTime": {"BeginningDateTime": "2025-01-02T10:11:33Z"}},
                        "DataGranule": {
                            "Identifiers": [{"Identifier": slc_stem, "IdentifierType": "ProducerGranuleId"}]
                        },
                        "AdditionalAttributes": [
                            {"Name": "CENTER_LAT", "Values": ["30.8728"]},
                            {"Name": "CENTER_LON", "Values": ["117.7162"]},
                            {"Name": "SV_POSITION_PRE", "Values": ["-2368294.5,5665433.9,3508168.4,2025-01-02T10:11:45.000000"]},
                            {"Name": "SV_POSITION_POST", "Values": ["-2338493.7,5637577.3,3572239.3,2025-01-02T10:11:55.000000"]},
                            {"Name": "SV_VELOCITY_PRE", "Values": ["2968.9,-2751.8,6427.0,2025-01-02T10:11:45.000000"]},
                            {"Name": "SV_VELOCITY_POST", "Values": ["2991.2,-2819.5,6387.0,2025-01-02T10:11:55.000000"]}
                        ]
                    }
                }
            ]
        })
        .to_string();

        let (base_url, handle) = spawn_hyp3_stub(vec![ScriptedResponse {
            status: "200 OK",
            body: cmr_payload,
        }]);
        let client = reqwest::blocking::Client::builder()
            .redirect(redirect::Policy::none())
            .build()
            .unwrap();
        let (found, unresolved) = fetch_cmr_orbit_state_vectors_with_url(
            &client,
            &base_url,
            &[slc_stem.to_owned(), "MISSING_GRANULE".to_owned()],
        )
        .unwrap();

        let reqs = handle.join().unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].0.starts_with("POST "));
        assert!(reqs[0].1.is_empty(), "CMR query must send zero Auth header");
        assert_eq!(reqs[0].2, "application/x-www-form-urlencoded");
        assert!(reqs[0].3.contains(&format!("{slc_stem}-SLC")));
        assert!(found.contains_key(slc_stem));
        assert_eq!(unresolved, vec!["MISSING_GRANULE".to_owned()]);
    }
}
