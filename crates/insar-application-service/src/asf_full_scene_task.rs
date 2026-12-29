use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use insar_agent::physics_guard::{
    evaluate_preflight as evaluate_physics_preflight, PassDirection, PhysicsGuardReport,
    PhysicsPreflightContext, SarSceneMeta,
};
use insar_core::{
    AccountId, DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem,
    StoreCreateTaskRequest, StoreSearchBatchRequest, TaskRef, TypedError,
};
use insar_download::{
    evaluate_burst_stack_sync, extract_burst_timing_metadata, BurstSyncPairAssessment,
    BurstTimingMetadata, BurstTimingSource, S1_SAME_OVERPASS_GAP_S,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{ApplicationService, ApplicationServiceError};

const ASF_FULL_SCENE_PROVIDER: &str = "asf.catalog";
pub const SWOT_L2_HYDROLOGY_RESOURCE_ID: &str = "science.swot.l2-hr.hydrology.v1";
const MAX_ASF_FULL_SCENE_BYTES: u64 = 1024 * 1024 * 1024 * 1024;
const ALLOWED_ASF_FULL_SCENE_HOSTS: [&str; 3] = [
    "nisar.asf.earthdatacloud.nasa.gov",
    "cumulus.asf.earthdatacloud.nasa.gov",
    "datapool.asf.alaska.edu",
];
const ALLOWED_SWOT_FULL_SCENE_HOSTS: [&str; 4] = [
    "archive.swot.podaac.earthdata.nasa.gov",
    "archive.podaac.earthdata.nasa.gov",
    "data.podaac.earthdatacloud.nasa.gov",
    "data.lpdaac.earthdatacloud.nasa.gov",
];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AsfFullSceneTaskItem {
    pub item_id: String,
    pub download_url: String,
    pub file_name: String,
    pub file_size_bytes: u64,
    pub acquisition_datetime: Option<String>,
    pub footprint_geojson: Option<Map<String, Value>>,
    pub product_type: String,
    pub release_tier: String,
    pub short_name: String,
    pub collection_concept_id: Option<String>,
    /// PO.DAAC CMR UMM-G granule checksum carried from the search result, when
    /// the granule publishes one. The download verifies completed bytes against it.
    #[serde(default)]
    pub checksum_algorithm: Option<String>,
    #[serde(default)]
    pub checksum_value: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CreateAsfFullSceneTaskRequest {
    pub task_id: String,
    pub resource_id: String,
    pub aoi_name: String,
    pub aoi_geojson: Option<Map<String, Value>>,
    pub output_root: PathBuf,
    pub layout: DownloadLayout,
    pub concurrency: u64,
    pub created_at: String,
    pub items: Vec<AsfFullSceneTaskItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FullSceneProfile {
    NisarAsf,
    SwotL2Hydrology,
}

impl FullSceneProfile {
    fn from_resource_id(resource_id: &str) -> Self {
        if resource_id
            .trim()
            .eq_ignore_ascii_case(SWOT_L2_HYDROLOGY_RESOURCE_ID)
        {
            Self::SwotL2Hydrology
        } else {
            Self::NisarAsf
        }
    }
}

fn invalid(reason: impl Into<String>) -> TypedError {
    TypedError {
        code: "V3_APPLICATION_INVALID_REQUEST".to_owned(),
        message_zh: reason.into(),
        retryable: false,
        needs_account: None,
        needs_user_confirmation: false,
    }
}

fn bounded_text<'a>(value: &'a str, field: &str, max_len: usize) -> Result<&'a str, TypedError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > max_len
        || trimmed != value
        || trimmed.chars().any(char::is_control)
    {
        return Err(invalid(format!("{field} 无效")));
    }
    Ok(trimmed)
}

fn canonical_swot_product_badge(
    raw_product_type: &str,
    parsed: &crate::swot_filename::SwotFilenameMeta,
) -> String {
    if let Some(ref res) = parsed.resolution {
        return format!("Raster {res}");
    }
    let trimmed = raw_product_type.trim();
    let upper = trimmed.to_ascii_uppercase();
    if upper.contains("100M") {
        return "Raster 100m".to_owned();
    }
    if upper.contains("250M") {
        return "Raster 250m".to_owned();
    }
    if upper.contains("LAKESP") {
        return "LakeSP".to_owned();
    }
    if upper.contains("RIVERSP") {
        return "RiverSP".to_owned();
    }
    if upper.contains("RASTER") {
        return "Raster".to_owned();
    }
    if !parsed.subproduct.trim().is_empty() {
        return parsed.subproduct.clone();
    }
    trimmed.to_owned()
}

fn validated_url(
    item: &AsfFullSceneTaskItem,
    profile: FullSceneProfile,
) -> Result<reqwest::Url, TypedError> {
    let label = match profile {
        FullSceneProfile::NisarAsf => "NISAR",
        FullSceneProfile::SwotL2Hydrology => "SWOT",
    };
    let url = reqwest::Url::parse(&item.download_url)
        .map_err(|_| invalid(format!("{label} 下载地址无效")))?;
    let host_ok = url.host_str().is_some_and(|host| {
        let lower = host.to_ascii_lowercase();
        match profile {
            FullSceneProfile::NisarAsf => ALLOWED_ASF_FULL_SCENE_HOSTS.contains(&lower.as_str()),
            FullSceneProfile::SwotL2Hydrology => {
                ALLOWED_SWOT_FULL_SCENE_HOSTS.contains(&lower.as_str())
            }
        }
    });
    let allowed = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && host_ok;
    if !allowed {
        return Err(invalid(match profile {
            FullSceneProfile::NisarAsf => "NISAR 下载地址未通过官方 ASF 主机校验",
            FullSceneProfile::SwotL2Hydrology => {
                "SWOT 下载地址未通过官方 NASA PO.DAAC / Earthdata Cloud 主机校验"
            }
        }));
    }
    let file_name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid(format!("{label} 下载地址缺少文件名")))?;
    if file_name != item.file_name {
        return Err(invalid(format!("{label} 下载地址与冻结文件名不一致")));
    }
    if profile == FullSceneProfile::SwotL2Hydrology {
        let lower_name = file_name.to_ascii_lowercase();
        if !(lower_name.ends_with(".zip") || lower_name.ends_with(".nc"))
            || lower_name.ends_with(".nc.dmrpp")
        {
            return Err(invalid(
                "SWOT 主科学文件仅允许 .zip (Shapefile) 或 .nc (NetCDF-4)",
            ));
        }
    }
    Ok(url)
}

pub(crate) fn snapshot_item(item: &AsfFullSceneTaskItem) -> Result<SnapshotItem, TypedError> {
    snapshot_item_for_profile(item, FullSceneProfile::NisarAsf)
}

fn snapshot_item_for_profile(
    item: &AsfFullSceneTaskItem,
    profile: FullSceneProfile,
) -> Result<SnapshotItem, TypedError> {
    let label = match profile {
        FullSceneProfile::NisarAsf => "NISAR",
        FullSceneProfile::SwotL2Hydrology => "SWOT",
    };
    let item_id = bounded_text(&item.item_id, &format!("{label} 产品编号"), 512)?;
    let file_name = bounded_text(&item.file_name, &format!("{label} 文件名"), 512)?;
    if file_name.contains('/') || file_name.contains('\\') || file_name == "." || file_name == ".."
    {
        return Err(invalid(format!("{label} 文件名必须是单纯文件名")));
    }
    validated_url(item, profile)?;
    let size_valid = match profile {
        FullSceneProfile::NisarAsf => {
            item.file_size_bytes > 0 && item.file_size_bytes <= MAX_ASF_FULL_SCENE_BYTES
        }
        FullSceneProfile::SwotL2Hydrology => item.file_size_bytes <= MAX_ASF_FULL_SCENE_BYTES,
    };
    if !size_valid {
        return Err(invalid(format!("{label} 文件大小超出完整场景下载范围")));
    }
    let product_type = bounded_text(&item.product_type, &format!("{label} 产品级别"), 48)?;
    let release_tier = bounded_text(&item.release_tier, &format!("{label} 发布版本"), 32)?;
    let short_name = bounded_text(&item.short_name, &format!("{label} 集合名称"), 96)?;
    let collection_concept_id = item
        .collection_concept_id
        .as_deref()
        .map(|value| bounded_text(value, &format!("{label} 集合编号"), 96))
        .transpose()?;

    let mut metadata = match profile {
        FullSceneProfile::NisarAsf => Map::from_iter([
            ("dataset".to_owned(), Value::String("NISAR".to_owned())),
            ("provider".to_owned(), Value::String("ASF".to_owned())),
            (
                "provider_product_key".to_owned(),
                Value::String(item_id.to_owned()),
            ),
            ("scene_id".to_owned(), Value::String(item_id.to_owned())),
            ("platform".to_owned(), Value::String("NISAR".to_owned())),
            (
                "product_family".to_owned(),
                Value::String(product_type.to_owned()),
            ),
            (
                "product_type".to_owned(),
                Value::String(product_type.to_owned()),
            ),
            (
                "processing_level".to_owned(),
                Value::String(product_type.to_owned()),
            ),
            (
                "release_tier".to_owned(),
                Value::String(release_tier.to_owned()),
            ),
            (
                "short_name".to_owned(),
                Value::String(short_name.to_owned()),
            ),
            ("file_name".to_owned(), Value::String(file_name.to_owned())),
        ]),
        FullSceneProfile::SwotL2Hydrology => {
            let parsed = crate::swot_filename::parse_swot_asset_metadata(
                file_name,
                short_name,
                &Value::Null,
            );
            let badge_type = canonical_swot_product_badge(product_type, &parsed);
            let mut m = Map::from_iter([
                (
                    "dataset".to_owned(),
                    Value::String(SWOT_L2_HYDROLOGY_RESOURCE_ID.to_owned()),
                ),
                (
                    "provider".to_owned(),
                    Value::String("NASA PO.DAAC".to_owned()),
                ),
                (
                    "provider_product_key".to_owned(),
                    Value::String(item_id.to_owned()),
                ),
                ("scene_id".to_owned(), Value::String(item_id.to_owned())),
                ("platform".to_owned(), Value::String("SWOT".to_owned())),
                ("instrument".to_owned(), Value::String("KaRIn".to_owned())),
                (
                    "product_family".to_owned(),
                    Value::String(badge_type.clone()),
                ),
                ("product_type".to_owned(), Value::String(badge_type)),
                (
                    "processing_level".to_owned(),
                    Value::String("L2".to_owned()),
                ),
                (
                    "release_tier".to_owned(),
                    Value::String(release_tier.to_owned()),
                ),
                (
                    "short_name".to_owned(),
                    Value::String(short_name.to_owned()),
                ),
                ("file_name".to_owned(), Value::String(file_name.to_owned())),
            ]);
            if !parsed.subproduct.trim().is_empty() {
                m.insert(
                    "swot_subproduct".to_owned(),
                    Value::String(parsed.subproduct.clone()),
                );
            }
            if let Some(subtype) = parsed.subtype {
                m.insert("swot_subtype".to_owned(), Value::String(subtype));
            }
            if let Some(res) = parsed.resolution {
                m.insert("resolution".to_owned(), Value::String(res));
            }
            if let Some(cycle) = parsed.cycle {
                m.insert("cycle".to_owned(), Value::from(cycle));
            }
            if let Some(pass) = parsed.pass {
                m.insert("pass".to_owned(), Value::from(pass));
                m.insert("relative_orbit".to_owned(), Value::from(pass));
            }
            if let Some(cc) = parsed.continent_code {
                m.insert("continent_code".to_owned(), Value::String(cc));
            }
            m
        }
    };
    if let (Some(algorithm), Some(value)) = (
        item.checksum_algorithm.as_deref(),
        item.checksum_value.as_deref(),
    ) {
        let algorithm = bounded_text(algorithm, "校验和算法", 16)?;
        let value = bounded_text(value, "校验和值", 160)?;
        if !matches!(
            algorithm.to_ascii_lowercase().as_str(),
            "md5" | "sha1" | "sha256" | "sha512"
        ) || value.len() > 128
            || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid(format!("{label} 校验和无效")));
        }
        metadata.insert(
            "checksum_algorithm".to_owned(),
            Value::String(algorithm.to_ascii_lowercase()),
        );
        metadata.insert(
            "checksum_value".to_owned(),
            Value::String(value.to_ascii_lowercase()),
        );
    }
    if let Some(collection_concept_id) = collection_concept_id {
        metadata.insert(
            "collection_concept_id".to_owned(),
            Value::String(collection_concept_id.to_owned()),
        );
    }
    let mut payload = Map::from_iter([
        (
            "download_url".to_owned(),
            Value::String(item.download_url.clone()),
        ),
        ("file_name".to_owned(), Value::String(file_name.to_owned())),
    ]);
    if item.file_size_bytes > 0 {
        payload.insert(
            "file_size_remote".to_owned(),
            Value::from(item.file_size_bytes),
        );
    }
    Ok(SnapshotItem {
        item_id: item_id.to_owned(),
        provider_id: ASF_FULL_SCENE_PROVIDER.to_owned(),
        display_name: file_name.to_owned(),
        acquisition_datetime: item.acquisition_datetime.clone(),
        footprint_geojson: item.footprint_geojson.clone(),
        metadata,
        payload,
        asset_access: None,
        execution_policy: None,
    })
}

impl ApplicationService {
    /// Freeze direct ASF / NASA Earthdata (NISAR & SWOT PO.DAAC) full-scene evidence
    /// and create one schedulable multi-scene task. The transfer itself remains owned
    /// by the normal ProductionDownloadWorker so progress and lifecycle controls are real.
    pub fn create_asf_full_scene_task(
        &self,
        request: CreateAsfFullSceneTaskRequest,
    ) -> Result<TaskRef, TypedError> {
        self.create_asf_full_scene_task_with_account_check(request, true)
    }

    fn create_asf_full_scene_task_with_account_check(
        &self,
        request: CreateAsfFullSceneTaskRequest,
        check_account: bool,
    ) -> Result<TaskRef, TypedError> {
        let task_id = bounded_text(&request.task_id, "任务编号", 128)?;
        if !crate::valid_catalogue_opaque_id(task_id) {
            return Err(invalid("任务编号格式无效"));
        }
        let resource_id = bounded_text(&request.resource_id, "数据源编号", 160)?;
        let profile = FullSceneProfile::from_resource_id(resource_id);
        let aoi_name = bounded_text(&request.aoi_name, "研究区名称", 160)?;
        bounded_text(&request.created_at, "任务创建时间", 40)?;
        if request.items.is_empty()
            || request.items.len() > 250
            || request.concurrency == 0
            || request.concurrency > 10
            || request.output_root.as_os_str().is_empty()
        {
            return Err(invalid("完整场景下载任务的选择或输出设置无效"));
        }
        let mut item_ids = HashSet::with_capacity(request.items.len());
        let candidates = request
            .items
            .iter()
            .map(|item| {
                if !item_ids.insert(item.item_id.clone()) {
                    return Err(invalid("完整场景下载任务包含重复产品"));
                }
                snapshot_item_for_profile(item, profile)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let selected_item_ids = candidates
            .iter()
            .map(|item| item.item_id.clone())
            .collect::<Vec<_>>();
        let page_size = u64::try_from(candidates.len()).unwrap_or(250);
        let batch_id = format!("asf-full-scene-{task_id}");
        let dataset_token = match profile {
            FullSceneProfile::NisarAsf => "NISAR",
            FullSceneProfile::SwotL2Hydrology => SWOT_L2_HYDROLOGY_RESOURCE_ID,
        };
        let mut query = Map::from_iter([
            (
                "dataset".to_owned(),
                Value::String(dataset_token.to_owned()),
            ),
            (
                "resource_id".to_owned(),
                Value::String(resource_id.to_owned()),
            ),
            (
                "delivery_kind".to_owned(),
                Value::String("asf_full_scene".to_owned()),
            ),
        ]);
        if profile == FullSceneProfile::SwotL2Hydrology {
            query.insert(
                "provider_label".to_owned(),
                Value::String("NASA PO.DAAC".to_owned()),
            );
        }
        let batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: batch_id.clone(),
            provider_id: ASF_FULL_SCENE_PROVIDER.to_owned(),
            created_at: request.created_at.clone(),
            aoi_name: aoi_name.to_owned(),
            aoi_geojson: request.aoi_geojson.clone(),
            query,
            search_stats: None,
            candidates,
        };
        batch
            .validate()
            .map_err(|_| invalid("完整场景冻结批次无效"))?;
        let batch_request = StoreSearchBatchRequest {
            batch,
            workbench: SearchWorkbenchState {
                batch_id: batch_id.clone(),
                checked_item_ids: selected_item_ids.clone(),
                page_index: 0,
                page_size,
                revision: 0,
            },
            activate_workbench: false,
        };
        let task_request = StoreCreateTaskRequest {
            task_id: task_id.to_owned(),
            batch_id,
            selected_item_ids: selected_item_ids.clone(),
            checked_item_ids: selected_item_ids.clone(),
            page_index: 0,
            page_size,
            output_root: request.output_root.clone(),
            layout: request.layout.clone(),
            concurrency: request.concurrency,
            created_at: request.created_at.clone(),
        };

        crate::unified_tasks::probe_storage_root(&request.output_root)?;
        if check_account {
            if let Err(error) = self.ensure_earthdata_for_admission() {
                let mut typed = crate::unified_tasks::task_error(error);
                if matches!(typed.code.as_str(), code if code.contains("AUTH") || code.contains("CREDENTIAL") || code.contains("ACCOUNT") || code.contains("LOGIN"))
                {
                    typed.needs_account = Some(AccountId::Earthdata);
                }
                return Err(typed);
            }
        }

        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            if let Some(existing) = store
                .load_task(task_id)
                .map_err(ApplicationServiceError::from)?
            {
                if existing.snapshot.initial_selected_item_ids != selected_item_ids
                    || existing.snapshot.output_root != request.output_root
                    || existing.snapshot.layout != request.layout
                    || existing.runtime.concurrency != request.concurrency
                    || existing
                        .snapshot
                        .query
                        .get("resource_id")
                        .and_then(Value::as_str)
                        != Some(resource_id)
                {
                    return Err(ApplicationServiceError::InvalidRequest {
                        reason: "完整场景下载任务编号已用于不同请求".to_owned(),
                    });
                }
                return Ok(TaskRef {
                    task_id: existing.snapshot.task_id,
                    revision: existing.runtime.revision,
                    status: existing.runtime.status,
                    created: false,
                    warning: None,
                });
            }
            let task = store
                .save_search_batch_and_create_task(&batch_request, &task_request)
                .map_err(ApplicationServiceError::from)?;
            drop(store);
            runtime
                .scheduler
                .as_ref()
                .ok_or(ApplicationServiceError::BusinessRuntimeUnavailable)?
                .wake();
            Ok(TaskRef {
                task_id: task.snapshot.task_id,
                revision: task.runtime.revision,
                status: task.runtime.status,
                created: true,
                warning: None,
            })
        })
        .map_err(crate::unified_tasks::task_error)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct S1StackPreflightCandidate {
    pub scene_id: String,
    pub relative_orbit: u32,
    pub acquisition_datetime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polarization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subswath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_burst_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azimuth_anx_time_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascending_node_utc: Option<String>,
    /// Fraction of target AOI covered by this slice in `[0.0, 1.0]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aoi_coverage_ratio: Option<f64>,
    #[serde(default)]
    pub file_size_bytes: u64,
}

impl S1StackPreflightCandidate {
    /// Extracts a Sentinel-1 stack preflight candidate from a frozen `SnapshotItem`.
    pub fn from_snapshot_item(item: &SnapshotItem) -> Option<Self> {
        let timing = extract_burst_timing_metadata(item);
        let relative_orbit = timing.as_ref().and_then(|t| t.relative_orbit).or_else(|| {
            item.metadata
                .get("relative_orbit")
                .or_else(|| item.metadata.get("path"))
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
        })?;
        let acquisition_datetime = item
            .acquisition_datetime
            .clone()
            .or_else(|| timing.as_ref().and_then(|t| t.burst_start_utc.clone()))
            .or_else(|| timing.as_ref().map(|t| t.acquisition_date.clone()))?;
        let scene_id = timing
            .as_ref()
            .map(|t| t.scene_id.clone())
            .or_else(|| {
                item.metadata
                    .get("scene_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| item.item_id.clone());
        let pass_direction = item
            .metadata
            .get("flight_direction")
            .or_else(|| item.metadata.get("pass_direction"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let polarization = item
            .metadata
            .get("polarization")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let aoi_coverage_ratio = item
            .metadata
            .get("aoi_coverage_ratio")
            .or_else(|| item.metadata.get("coverage_ratio"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0));
        let file_size_bytes = item
            .payload
            .get("file_size_remote")
            .or_else(|| item.metadata.get("size_bytes"))
            .or_else(|| item.metadata.get("file_size_bytes"))
            .and_then(Value::as_u64)
            .unwrap_or(0);

        Some(Self {
            scene_id,
            relative_orbit,
            acquisition_datetime,
            pass_direction,
            polarization,
            subswath: timing.as_ref().and_then(|t| t.subswath.clone()),
            relative_burst_id: timing.as_ref().and_then(|t| t.relative_burst_id),
            azimuth_anx_time_s: timing.as_ref().and_then(|t| t.azimuth_anx_time_s),
            ascending_node_utc: timing.as_ref().and_then(|t| t.ascending_node_utc.clone()),
            aoi_coverage_ratio,
            file_size_bytes,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct S1TrackRanking {
    pub relative_orbit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_direction: Option<String>,
    pub unique_dates_count: usize,
    pub raw_granule_count: usize,
    pub deduplicated_same_day_slices: usize,
    pub aoi_coverage_ratio: f64,
    pub temporal_span_days: f64,
    pub earliest_date: String,
    pub latest_date: String,
    pub estimated_download_bytes: u64,
    pub unique_dates: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct S1StackPreflightReport {
    pub eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_track: Option<u32>,
    pub unique_dates_count: usize,
    pub track_rankings: Vec<S1TrackRanking>,
    pub burst_sync_assessments: Vec<BurstSyncPairAssessment>,
    pub burst_sync_warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_burst_start_delta_ms: Option<f64>,
    pub estimated_download_bytes: u64,
    pub physics_guard_report: PhysicsGuardReport,
    pub warnings: Vec<String>,
}

fn parse_s1_acquisition_timestamp(raw: &str) -> (Option<DateTime<Utc>>, Option<NaiveDate>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let utc = dt.with_timezone(&Utc);
        return (Some(utc), Some(utc.date_naive()));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y%m%dT%H%M%S%.fZ",
        "%Y%m%dT%H%M%SZ",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            let utc = DateTime::from_naive_utc_and_offset(ndt, Utc);
            return (Some(utc), Some(utc.date_naive()));
        }
    }
    if let Some(prefix) = trimmed.get(..10) {
        if let Ok(date) = NaiveDate::parse_from_str(prefix, "%Y-%m-%d") {
            return (None, Some(date));
        }
    }
    if let Some(prefix) = trimmed.get(..8) {
        if let Ok(date) = NaiveDate::parse_from_str(prefix, "%Y%m%d") {
            return (None, Some(date));
        }
    }
    (None, None)
}

fn duration_seconds_utc(later: DateTime<Utc>, earlier: DateTime<Utc>) -> Option<f64> {
    let delta = later.signed_duration_since(earlier);
    if let Some(nanos) = delta.num_nanoseconds() {
        return Some((nanos as f64) * 1e-9);
    }
    delta
        .num_microseconds()
        .map(|micros| (micros as f64) * 1e-6)
}

struct TrackOverpassCluster<'a> {
    anchor_date: NaiveDate,
    start_ts: Option<DateTime<Utc>>,
    covered_dates: HashSet<NaiveDate>,
    slices: Vec<&'a S1StackPreflightCandidate>,
}

type TrackCandidateEntry<'a> = (
    &'a S1StackPreflightCandidate,
    Option<DateTime<Utc>>,
    NaiveDate,
);

/// Clusters granules on the same relative orbit into unique orbital overpasses.
///
/// Granules with full UTC timestamps separated by `<= S1_SAME_OVERPASS_GAP_S` (30 min,
/// well below one 98.7 min revolution) belong to the same overpass anchored to the pass
/// start date, preventing UTC-midnight overpasses (`23:59:50Z` + `00:00:15Z`) from being
/// falsely split into two unique dates.
fn cluster_track_overpasses<'a>(
    entries: &[TrackCandidateEntry<'a>],
) -> Vec<TrackOverpassCluster<'a>> {
    let mut with_ts: Vec<(DateTime<Utc>, &'a S1StackPreflightCandidate)> = Vec::new();
    let mut date_only: BTreeMap<NaiveDate, Vec<&'a S1StackPreflightCandidate>> = BTreeMap::new();
    for &(cand, ts_opt, date) in entries {
        if let Some(ts) = ts_opt {
            with_ts.push((ts, cand));
        } else {
            date_only.entry(date).or_default().push(cand);
        }
    }
    with_ts.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.scene_id.cmp(&b.1.scene_id)));

    let mut clusters: Vec<TrackOverpassCluster<'a>> = Vec::new();
    for (ts, cand) in with_ts {
        let d = ts.date_naive();
        let belongs_to_last = clusters.last().is_some_and(|c| {
            c.start_ts.is_some_and(|start| {
                duration_seconds_utc(ts, start).is_some_and(|dt| dt <= S1_SAME_OVERPASS_GAP_S)
            })
        });
        if belongs_to_last {
            if let Some(last) = clusters.last_mut() {
                last.covered_dates.insert(d);
                last.slices.push(cand);
            }
        } else {
            let mut covered_dates = HashSet::new();
            covered_dates.insert(d);
            clusters.push(TrackOverpassCluster {
                anchor_date: d,
                start_ts: Some(ts),
                covered_dates,
                slices: vec![cand],
            });
        }
    }

    for (date, slices) in date_only {
        if let Some(existing) = clusters
            .iter_mut()
            .find(|c| c.covered_dates.contains(&date))
        {
            existing.slices.extend(slices);
        } else {
            let mut covered_dates = HashSet::new();
            covered_dates.insert(date);
            clusters.push(TrackOverpassCluster {
                anchor_date: date,
                start_ts: None,
                covered_dates,
                slices,
            });
        }
    }

    clusters.sort_by(|a, b| {
        a.anchor_date
            .cmp(&b.anchor_date)
            .then_with(|| a.start_ts.cmp(&b.start_ts))
    });
    clusters
}

fn map_pass_direction(raw: Option<&str>) -> Option<PassDirection> {
    let upper = raw?.trim().to_ascii_uppercase();
    if upper.starts_with("ASC") {
        Some(PassDirection::Ascending)
    } else if upper.starts_with("DESC") {
        Some(PassDirection::Descending)
    } else {
        None
    }
}

/// Evaluates Sentinel-1 pre-download stack eligibility by clustering same-overpass
/// multi-slice granules per `relative_orbit` (`<= 30 min` temporal gap, midnight-safe),
/// ranking candidate tracks by descending `unique_dates` (tie-breaking by AOI coverage
/// and temporal span), computing pair-level TOPS burst azimuth synchronization deltas
/// from authoritative ANX timing, and feeding `burst_start_delta_ms` into `PHY-SAR-005`.
pub fn evaluate_s1_stack_preflight(
    candidates: &[S1StackPreflightCandidate],
) -> S1StackPreflightReport {
    let mut warnings = Vec::new();
    let mut by_track: BTreeMap<u32, Vec<TrackCandidateEntry<'_>>> = BTreeMap::new();

    for cand in candidates {
        if cand.relative_orbit == 0 {
            warnings.push(format!(
                "Skipped Sentinel-1 candidate '{}' with invalid relative_orbit=0.",
                cand.scene_id
            ));
            continue;
        }
        let (ts_opt, Some(date)) = parse_s1_acquisition_timestamp(&cand.acquisition_datetime)
        else {
            warnings.push(format!(
                "Skipped Sentinel-1 candidate '{}' with unparseable acquisition_datetime '{}'.",
                cand.scene_id, cand.acquisition_datetime
            ));
            continue;
        };
        by_track
            .entry(cand.relative_orbit)
            .or_default()
            .push((cand, ts_opt, date));
    }

    let mut track_rankings: Vec<S1TrackRanking> = Vec::with_capacity(by_track.len());
    for (&relative_orbit, entries) in &by_track {
        let clusters = cluster_track_overpasses(entries);
        let mut estimated_download_bytes = 0u64;
        let mut pass_direction: Option<String> = None;

        for (cand, _, _) in entries {
            estimated_download_bytes =
                estimated_download_bytes.saturating_add(cand.file_size_bytes);
            if pass_direction.is_none() {
                pass_direction = cand
                    .pass_direction
                    .as_deref()
                    .map(|s| s.trim().to_ascii_uppercase())
                    .filter(|s| !s.is_empty());
            }
        }

        let unique_dates_count = clusters.len();
        let raw_granule_count = entries.len();
        let deduplicated_same_day_slices = raw_granule_count.saturating_sub(unique_dates_count);

        let mut daily_cov_sum = 0.0f64;
        let mut daily_cov_count = 0usize;
        for cluster in &clusters {
            let mut slice_cov_sum = 0.0f64;
            let mut has_cov = false;
            for slice in &cluster.slices {
                if let Some(cov) = slice.aoi_coverage_ratio.filter(|v| v.is_finite()) {
                    slice_cov_sum += cov.clamp(0.0, 1.0);
                    has_cov = true;
                }
            }
            if has_cov {
                daily_cov_sum += slice_cov_sum.clamp(0.0, 1.0);
                daily_cov_count += 1;
            }
        }
        let aoi_coverage_ratio = if daily_cov_count > 0 {
            (daily_cov_sum / (daily_cov_count as f64)).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let unique_dates: Vec<String> = clusters
            .iter()
            .map(|c| c.anchor_date.format("%Y-%m-%d").to_string())
            .collect();
        let earliest = clusters.first().map(|c| c.anchor_date);
        let latest = clusters.last().map(|c| c.anchor_date);
        let temporal_span_days = match (earliest, latest) {
            (Some(lo), Some(hi)) => hi.signed_duration_since(lo).num_days().max(0) as f64,
            _ => 0.0,
        };
        let earliest_date = unique_dates.first().cloned().unwrap_or_default();
        let latest_date = unique_dates.last().cloned().unwrap_or_default();

        track_rankings.push(S1TrackRanking {
            relative_orbit,
            pass_direction,
            unique_dates_count,
            raw_granule_count,
            deduplicated_same_day_slices,
            aoi_coverage_ratio,
            temporal_span_days,
            earliest_date,
            latest_date,
            estimated_download_bytes,
            unique_dates,
        });
    }

    // Rank strictly by descending unique_dates, then descending AOI coverage,
    // then descending temporal span, then ascending relative_orbit for determinism.
    track_rankings.sort_by(|a, b| {
        b.unique_dates_count
            .cmp(&a.unique_dates_count)
            .then_with(|| b.aoi_coverage_ratio.total_cmp(&a.aoi_coverage_ratio))
            .then_with(|| b.temporal_span_days.total_cmp(&a.temporal_span_days))
            .then_with(|| a.relative_orbit.cmp(&b.relative_orbit))
    });

    let Some(best_track) = track_rankings.first().cloned() else {
        warnings.push("No valid Sentinel-1 candidates available for preflight.".to_owned());
        return S1StackPreflightReport {
            eligible: false,
            selected_track: None,
            unique_dates_count: 0,
            track_rankings,
            burst_sync_assessments: Vec::new(),
            burst_sync_warnings: Vec::new(),
            max_burst_start_delta_ms: None,
            estimated_download_bytes: 0,
            physics_guard_report: PhysicsGuardReport::default(),
            warnings,
        };
    };

    if best_track.unique_dates_count < 2 {
        warnings.push(format!(
            "Selected track {} has only {} unique acquisition date(s); at least 2 unique dates are required for interferometry.",
            best_track.relative_orbit, best_track.unique_dates_count
        ));
    }

    let selected_entries = by_track
        .get(&best_track.relative_orbit)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let timing_inputs: Vec<BurstTimingMetadata> = selected_entries
        .iter()
        .map(|(cand, _, date)| BurstTimingMetadata {
            scene_id: cand.scene_id.clone(),
            acquisition_date: date.format("%Y-%m-%d").to_string(),
            relative_orbit: Some(cand.relative_orbit),
            subswath: cand.subswath.clone(),
            relative_burst_id: cand.relative_burst_id,
            azimuth_anx_time_s: cand.azimuth_anx_time_s,
            burst_start_utc: Some(cand.acquisition_datetime.clone()),
            ascending_node_utc: cand.ascending_node_utc.clone(),
        })
        .collect();

    let burst_sync_assessments = evaluate_burst_stack_sync(&timing_inputs);
    let burst_sync_warnings: Vec<String> = burst_sync_assessments
        .iter()
        .filter_map(|a| a.warning.clone())
        .collect();
    let max_burst_start_delta_ms = burst_sync_assessments
        .iter()
        .map(|a| a.abs_delta_ms)
        .reduce(f64::max);

    let pass_dir = map_pass_direction(best_track.pass_direction.as_deref());
    let common_pol = selected_entries
        .iter()
        .find_map(|(c, _, _)| c.polarization.clone());
    // Always preserve per-candidate pass_direction and polarization so PHY-SAR-001/004
    // are never masked when pair-level burst sync assessments are present.
    let mut sar_scenes: Vec<SarSceneMeta> = selected_entries
        .iter()
        .map(|(cand, _, _)| SarSceneMeta {
            scene_id: cand.scene_id.clone(),
            pass_direction: map_pass_direction(cand.pass_direction.as_deref()),
            relative_orbit: Some(cand.relative_orbit),
            polarization: cand.polarization.clone(),
            burst_start_delta_ms: None,
            perp_baseline_m: None,
            mean_coherence: None,
            phase_closure_median_rad: None,
            phase_closure_valid_pixels: None,
        })
        .collect();
    for assessment in &burst_sync_assessments {
        // Strictly require co-located burst identity AND authoritative ANX timing.
        let is_authoritative_burst_timing = assessment.relative_burst_id.is_some()
            && matches!(
                assessment.timing_source,
                BurstTimingSource::AzimuthAnxTime | BurstTimingSource::UtcMinusAscendingNode
            );
        if is_authoritative_burst_timing {
            sar_scenes.push(SarSceneMeta {
                scene_id: format!(
                    "{}..{}",
                    assessment.reference_scene_id, assessment.secondary_scene_id
                ),
                pass_direction: pass_dir,
                relative_orbit: Some(best_track.relative_orbit),
                polarization: common_pol.clone(),
                burst_start_delta_ms: Some(assessment.burst_start_delta_ms),
                perp_baseline_m: None,
                mean_coherence: None,
                phase_closure_median_rad: None,
                phase_closure_valid_pixels: None,
            });
        }
    }

    let physics_ctx = PhysicsPreflightContext {
        sar_scenes,
        sar_interferometric_or_los_stack: true,
        ..PhysicsPreflightContext::default()
    };
    let physics_guard_report = evaluate_physics_preflight(&physics_ctx);
    for w in &burst_sync_warnings {
        warnings.push(w.clone());
    }

    let eligible = best_track.unique_dates_count >= 2 && physics_guard_report.passed;

    S1StackPreflightReport {
        eligible,
        selected_track: Some(best_track.relative_orbit),
        unique_dates_count: best_track.unique_dates_count,
        track_rankings,
        burst_sync_assessments,
        burst_sync_warnings,
        max_burst_start_delta_ms,
        estimated_download_bytes: best_track.estimated_download_bytes,
        physics_guard_report,
        warnings,
    }
}

/// Convenience wrapper evaluating Sentinel-1 stack preflight directly from frozen `SnapshotItem`s.
pub fn evaluate_s1_snapshot_stack_preflight(items: &[SnapshotItem]) -> S1StackPreflightReport {
    let candidates: Vec<S1StackPreflightCandidate> = items
        .iter()
        .filter_map(S1StackPreflightCandidate::from_snapshot_item)
        .collect();
    evaluate_s1_stack_preflight(&candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApplicationServiceConfig;
    use uuid::Uuid;

    fn item(id: &str, size: u64) -> AsfFullSceneTaskItem {
        let host = ALLOWED_ASF_FULL_SCENE_HOSTS[0];
        AsfFullSceneTaskItem {
            item_id: id.to_owned(),
            download_url: format!("{}://{host}/NISAR/{id}.h5", "https"),
            file_name: format!("{id}.h5"),
            file_size_bytes: size,
            acquisition_datetime: Some("2026-12-06T22:57:43Z".to_owned()),
            footprint_geojson: None,
            product_type: "RSLC".to_owned(),
            release_tier: "validated".to_owned(),
            short_name: "NISAR_L1_RSLC_V1".to_owned(),
            collection_concept_id: Some("C3622236985-ASF".to_owned()),
            checksum_algorithm: None,
            checksum_value: None,
        }
    }

    fn swot_item(
        id: &str,
        ext: &str,
        short_name: &str,
        product_type: &str,
        size: u64,
    ) -> AsfFullSceneTaskItem {
        let host = ALLOWED_SWOT_FULL_SCENE_HOSTS[0];
        AsfFullSceneTaskItem {
            item_id: id.to_owned(),
            download_url: format!(
                "{}://{host}/podaac-swot-ops-cumulus-protected/{short_name}/{id}.{ext}",
                "https"
            ),
            file_name: format!("{id}.{ext}"),
            file_size_bytes: size,
            acquisition_datetime: Some("2026-05-12T10:15:00Z".to_owned()),
            footprint_geojson: None,
            product_type: product_type.to_owned(),
            release_tier: "D".to_owned(),
            short_name: short_name.to_owned(),
            collection_concept_id: Some("C2799438313-POCLOUD".to_owned()),
            checksum_algorithm: None,
            checksum_value: None,
        }
    }

    #[test]
    fn validated_full_scene_evidence_builds_one_multi_scene_store_batch() {
        let database =
            std::env::temp_dir().join(format!("asf-full-scene-{}.sqlite3", Uuid::new_v4()));
        let service = ApplicationService::new(ApplicationServiceConfig::business_store(&database));
        let output_root =
            std::env::temp_dir().join(format!("asf-full-scene-out-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&output_root).expect("create output root");
        let task_ref = service
            .create_asf_full_scene_task_with_account_check(
                CreateAsfFullSceneTaskRequest {
                    task_id: "task-nisar-validated-two".to_owned(),
                    resource_id: "science.nisar.l.rslc.validated.v1".to_owned(),
                    aoi_name: "NISAR AOI".to_owned(),
                    aoi_geojson: None,
                    output_root: output_root.clone(),
                    layout: DownloadLayout::Direct,
                    concurrency: 2,
                    created_at: "2026-12-06T22:58:00Z".to_owned(),
                    items: vec![
                        item(
                            "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743",
                            26_000_000_000,
                        ),
                        item(
                            "NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742",
                            26_800_000_000,
                        ),
                    ],
                },
                false,
            )
            .expect("create one NISAR task");
        assert!(task_ref.created);
        let snapshot = service.snapshot(true).expect("snapshot");
        let tasks = snapshot
            .restore
            .tasks
            .into_iter()
            .filter(|task| task.task_id == task_ref.task_id)
            .collect::<Vec<_>>();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].initial_selected_item_ids.len(), 2);
        assert_eq!(tasks[0].candidates.len(), 2);
        assert_eq!(tasks[0].provider_id, ASF_FULL_SCENE_PROVIDER);
        assert_eq!(tasks[0].output_root, output_root);
        let replay = service
            .create_asf_full_scene_task_with_account_check(
                CreateAsfFullSceneTaskRequest {
                    task_id: "task-nisar-validated-two".to_owned(),
                    resource_id: "science.nisar.l.rslc.validated.v1".to_owned(),
                    aoi_name: "NISAR AOI".to_owned(),
                    aoi_geojson: None,
                    output_root: output_root.clone(),
                    layout: DownloadLayout::Direct,
                    concurrency: 2,
                    created_at: "2026-12-06T22:58:00Z".to_owned(),
                    items: vec![
                        item(
                            "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743",
                            26_000_000_000,
                        ),
                        item(
                            "NISAR_L1_PR_RSLC_036_112_A_016_4005_DHDH_A_20261206T225742",
                            26_800_000_000,
                        ),
                    ],
                },
                false,
            )
            .expect("idempotent replay");
        assert!(!replay.created);
        assert_eq!(replay.task_id, task_ref.task_id);
        service.shutdown().expect("shutdown");
        let _ = std::fs::remove_dir_all(&output_root);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", database.display(), suffix));
        }
    }

    #[test]
    fn swot_full_scene_item_freezes_provider_checksum_for_the_download_verifier() {
        let mut item = swot_item(
            "SWOT_L2_HR_LakeSP_Obs_015_241_AS_20240512T101500_20240512T102600_PIC0_01",
            "zip",
            "SWOT_L2_HR_LakeSP_D",
            "LakeSP",
            42_500_000,
        );
        item.checksum_algorithm = Some("MD5".to_owned());
        item.checksum_value = Some("0123456789ABCDEF0123456789abcdef".to_owned());
        let snapshot = snapshot_item_for_profile(&item, FullSceneProfile::SwotL2Hydrology)
            .expect("valid checksum freezes");
        assert_eq!(
            snapshot
                .metadata
                .get("checksum_algorithm")
                .and_then(Value::as_str),
            Some("md5")
        );
        assert_eq!(
            snapshot
                .metadata
                .get("checksum_value")
                .and_then(Value::as_str),
            Some("0123456789abcdef0123456789abcdef")
        );

        // Garbage checksums must fail closed instead of reaching the downloader.
        let mut bad_value = item.clone();
        bad_value.checksum_value = Some("not-hex".to_owned());
        assert!(snapshot_item_for_profile(&bad_value, FullSceneProfile::SwotL2Hydrology).is_err());
        let mut bad_algorithm = item.clone();
        bad_algorithm.checksum_algorithm = Some("crc32".to_owned());
        assert!(
            snapshot_item_for_profile(&bad_algorithm, FullSceneProfile::SwotL2Hydrology).is_err()
        );
        // Half a checksum is ignored rather than half-applied.
        let mut half = item;
        half.checksum_value = None;
        let snapshot = snapshot_item_for_profile(&half, FullSceneProfile::SwotL2Hydrology)
            .expect("an item without a complete checksum still snapshots");
        assert!(snapshot.metadata.get("checksum_algorithm").is_none());
        assert!(snapshot.metadata.get("checksum_value").is_none());
    }

    #[test]
    fn swot_multi_scene_submission_builds_single_store_task_and_parses_metadata() {
        let database =
            std::env::temp_dir().join(format!("swot-full-scene-{}.sqlite3", Uuid::new_v4()));
        let service = ApplicationService::new(ApplicationServiceConfig::business_store(&database));
        let output_root =
            std::env::temp_dir().join(format!("swot-full-scene-out-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&output_root).expect("create output root");

        let lake = swot_item(
            "SWOT_L2_HR_LakeSP_Obs_015_241_AS_20240512T101500_20240512T102600_PIC0_01",
            "zip",
            "SWOT_L2_HR_LakeSP_D",
            "LakeSP",
            42_500_000,
        );
        let river = swot_item(
            "SWOT_L2_HR_RiverSP_Reach_015_241_AS_20240512T101500_20240512T102600_PIC0_01",
            "zip",
            "SWOT_L2_HR_RiverSP_D",
            "RiverSP",
            18_200_000,
        );
        let raster = swot_item(
            "SWOT_L2_HR_Raster_100m_UTM49R_N_x_x_x_015_241_068F_20240512T101500_20240512T101520_PIC0_01",
            "nc",
            "SWOT_L2_HR_Raster_D",
            "Raster 100m",
            128_400_000,
        );

        let task_ref = service
            .create_asf_full_scene_task_with_account_check(
                CreateAsfFullSceneTaskRequest {
                    task_id: "task-swot-hydrology-three".to_owned(),
                    resource_id: SWOT_L2_HYDROLOGY_RESOURCE_ID.to_owned(),
                    aoi_name: "Yangtze Basin".to_owned(),
                    aoi_geojson: None,
                    output_root: output_root.clone(),
                    layout: DownloadLayout::Direct,
                    concurrency: 3,
                    created_at: "2026-12-21T06:00:00Z".to_owned(),
                    items: vec![lake, river, raster],
                },
                false,
            )
            .expect("create single multi-scene SWOT task");

        assert!(task_ref.created);
        let snapshot = service.snapshot(true).expect("snapshot");
        let tasks = snapshot
            .restore
            .tasks
            .into_iter()
            .filter(|t| t.task_id == task_ref.task_id)
            .collect::<Vec<_>>();
        assert_eq!(tasks.len(), 1, "must never split N scenes into N 1/1 tasks");
        assert_eq!(tasks[0].initial_selected_item_ids.len(), 3);
        assert_eq!(tasks[0].candidates.len(), 3);
        assert_eq!(
            tasks[0].query.get("dataset").and_then(Value::as_str),
            Some(SWOT_L2_HYDROLOGY_RESOURCE_ID)
        );
        let raster_meta = &tasks[0].candidates[2].metadata;
        assert_eq!(
            raster_meta.get("product_type").and_then(Value::as_str),
            Some("Raster 100m")
        );
        assert_eq!(raster_meta.get("cycle").and_then(Value::as_u64), Some(15));
        assert_eq!(raster_meta.get("pass").and_then(Value::as_u64), Some(241));
        assert_eq!(
            raster_meta.get("resolution").and_then(Value::as_str),
            Some("100m")
        );

        let mut dmrpp = swot_item(
            "SWOT_L2_HR_Raster_100m_015_241_068F",
            "nc.dmrpp",
            "SWOT_L2_HR_Raster_D",
            "Raster 100m",
            1024,
        );
        assert!(
            snapshot_item_for_profile(&dmrpp, FullSceneProfile::SwotL2Hydrology).is_err(),
            ".dmrpp sidecars must be rejected"
        );
        dmrpp.download_url = format!(
            "{}://untrusted.invalid/SWOT_L2_HR_LakeSP_015_241_AS.zip",
            "https"
        );
        dmrpp.file_name = "SWOT_L2_HR_LakeSP_015_241_AS.zip".to_owned();
        assert!(
            snapshot_item_for_profile(&dmrpp, FullSceneProfile::SwotL2Hydrology).is_err(),
            "non-PO.DAAC hosts must be rejected"
        );

        service.shutdown().expect("shutdown");
        let _ = std::fs::remove_dir_all(&output_root);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", database.display(), suffix));
        }
    }

    #[test]
    fn full_scene_evidence_rejects_unreviewed_hosts_and_path_file_names() {
        let mut untrusted = item("scene", 26_000_000_000);
        untrusted.download_url = format!("{}://untrusted.invalid/scene.h5", "https");
        assert!(snapshot_item(&untrusted).is_err());
        let mut traversal = item("scene", 26_000_000_000);
        traversal.file_name = "../scene.h5".to_owned();
        assert!(snapshot_item(&traversal).is_err());
    }

    fn s1_candidate(
        scene_id: &str,
        relative_orbit: u32,
        datetime: &str,
        anx_s: Option<f64>,
        cov: f64,
        bytes: u64,
    ) -> S1StackPreflightCandidate {
        S1StackPreflightCandidate {
            scene_id: scene_id.to_owned(),
            relative_orbit,
            acquisition_datetime: datetime.to_owned(),
            pass_direction: Some("DESCENDING".to_owned()),
            polarization: Some("VV".to_owned()),
            subswath: Some("IW2".to_owned()),
            relative_burst_id: Some(123_456),
            azimuth_anx_time_s: anx_s,
            ascending_node_utc: None,
            aoi_coverage_ratio: Some(cov),
            file_size_bytes: bytes,
        }
    }

    #[test]
    fn s1_preflight_deduplicates_same_day_slices_and_ranks_by_unique_dates() {
        // Track 42 has 9 raw granules across only 3 unique dates (3 slices per date).
        // Track 115 has only 5 raw granules, but 5 unique dates -> MUST win ranking!
        let mut candidates = Vec::new();
        for (d_idx, day) in ["2025-01-01", "2025-01-13", "2025-01-25"]
            .iter()
            .enumerate()
        {
            for slice in 0..3 {
                candidates.push(s1_candidate(
                    &format!("S1A_T042_{d_idx}_S{slice}"),
                    42,
                    &format!("{day}T06:00:0{slice}.000Z"),
                    Some(1000.0 + (slice as f64) * 0.001),
                    0.35,
                    100_000_000,
                ));
            }
        }
        for (d_idx, day) in [
            "2025-01-02",
            "2025-01-14",
            "2025-01-26",
            "2025-02-07",
            "2025-02-19",
        ]
        .iter()
        .enumerate()
        {
            candidates.push(s1_candidate(
                &format!("S1A_T115_{d_idx}"),
                115,
                &format!("{day}T06:15:00.000Z"),
                Some(1450.250 + (d_idx as f64) * 0.0005),
                0.92,
                120_000_000,
            ));
        }

        let report = evaluate_s1_stack_preflight(&candidates);
        assert!(report.eligible);
        assert_eq!(report.selected_track, Some(115));
        assert_eq!(report.unique_dates_count, 5);
        assert_eq!(report.estimated_download_bytes, 600_000_000);
        assert!(report.burst_sync_warnings.is_empty());
        assert!(report.max_burst_start_delta_ms.is_some_and(|dt| dt < 5.0));
        assert!(report.physics_guard_report.passed);

        assert_eq!(report.track_rankings.len(), 2);
        assert_eq!(report.track_rankings[0].relative_orbit, 115);
        assert_eq!(report.track_rankings[0].unique_dates_count, 5);
        assert_eq!(report.track_rankings[0].deduplicated_same_day_slices, 0);

        assert_eq!(report.track_rankings[1].relative_orbit, 42);
        assert_eq!(report.track_rankings[1].raw_granule_count, 9);
        assert_eq!(report.track_rankings[1].unique_dates_count, 3);
        assert_eq!(report.track_rankings[1].deduplicated_same_day_slices, 6);
        assert!((report.track_rankings[1].aoi_coverage_ratio - 1.0).abs() < 1e-6);
    }

    #[test]
    fn s1_preflight_tie_breaks_by_aoi_coverage_then_temporal_span() {
        let candidates = vec![
            // Track 10: 2 dates, 0.70 cov, 24d span
            s1_candidate("T10_1", 10, "2025-01-01T06:00:00Z", Some(900.000), 0.70, 50),
            s1_candidate("T10_2", 10, "2025-01-25T06:00:00Z", Some(900.001), 0.70, 50),
            // Track 20: 2 dates, 0.95 cov, 12d span
            s1_candidate("T20_1", 20, "2025-01-01T06:00:00Z", Some(900.000), 0.95, 50),
            s1_candidate("T20_2", 20, "2025-01-13T06:00:00Z", Some(900.001), 0.95, 50),
            // Track 30: 2 dates, 0.95 cov, 36d span -> wins tie-break!
            s1_candidate("T30_1", 30, "2025-01-01T06:00:00Z", Some(900.000), 0.95, 50),
            s1_candidate("T30_2", 30, "2025-02-06T06:00:00Z", Some(900.001), 0.95, 50),
        ];
        let report = evaluate_s1_stack_preflight(&candidates);
        assert!(report.eligible);
        assert_eq!(report.selected_track, Some(30));
        let order: Vec<u32> = report
            .track_rankings
            .iter()
            .map(|r| r.relative_orbit)
            .collect();
        assert_eq!(order, vec![30, 20, 10]);
    }

    #[test]
    fn s1_preflight_blocks_via_phy_sar_005_when_burst_sync_delta_reaches_5ms() {
        let candidates = vec![
            s1_candidate(
                "S1A_SYNC_01",
                88,
                "2025-01-01T10:00:00.000Z",
                Some(1500.0000),
                0.98,
                200_000_000,
            ),
            s1_candidate(
                "S1A_SYNC_02",
                88,
                "2025-01-13T10:00:00.002Z",
                Some(1500.0020),
                0.98,
                200_000_000,
            ),
            // 6.8 ms desynchronization relative to epoch 01 -> must fail PHY-SAR-005!
            s1_candidate(
                "S1A_DESYNC_03",
                88,
                "2025-01-25T10:00:00.0068Z",
                Some(1500.0068),
                0.98,
                200_000_000,
            ),
        ];

        let report = evaluate_s1_stack_preflight(&candidates);
        assert!(!report.eligible);
        assert_eq!(report.selected_track, Some(88));
        assert!(!report.burst_sync_warnings.is_empty());
        assert!(report
            .max_burst_start_delta_ms
            .is_some_and(|dt| (dt - 6.8).abs() < 1e-6));
        assert!(!report.physics_guard_report.passed);
        assert!(report.physics_guard_report.findings.iter().any(|f| {
            f.rule_id == "PHY-SAR-005"
                && f.severity == insar_agent::physics_guard::GuardrailSeverity::Block
        }));
    }

    #[test]
    fn s1_preflight_single_date_multi_slice_track_is_not_eligible() {
        let candidates = vec![
            s1_candidate("S1A_S1", 7, "2025-01-01T06:00:00Z", Some(100.0), 0.5, 50),
            s1_candidate("S1A_S2", 7, "2025-01-01T06:00:25Z", Some(125.0), 0.5, 50),
        ];
        let report = evaluate_s1_stack_preflight(&candidates);
        assert!(!report.eligible);
        assert_eq!(report.unique_dates_count, 1);
        assert_eq!(report.track_rankings[0].deduplicated_same_day_slices, 1);

        // Non-ASCII UTF-8 date string must be skipped cleanly without panicking.
        let bad_utf8 = s1_candidate("S1A_UTF8", 7, "2025年01月01日", None, 0.5, 50);
        let utf8_report = evaluate_s1_stack_preflight(&[bad_utf8]);
        assert!(!utf8_report.eligible);
        assert!(utf8_report.selected_track.is_none());

        // Mixed polarization within a synced 2-date track must still be caught by PHY-SAR-004.
        let mut pol_b = s1_candidate("S1A_VH", 99, "2025-01-13T06:00:00Z", Some(500.001), 0.9, 50);
        pol_b.polarization = Some("VH".to_owned());
        let mixed_pol = evaluate_s1_stack_preflight(&[
            s1_candidate("S1A_VV", 99, "2025-01-01T06:00:00Z", Some(500.000), 0.9, 50),
            pol_b,
        ]);
        assert!(!mixed_pol.eligible);
        assert!(mixed_pol
            .physics_guard_report
            .findings
            .iter()
            .any(|f| f.rule_id == "PHY-SAR-004"));
    }

    #[test]
    fn s1_preflight_extracts_real_recorded_cmr_azimuth_anx_time_and_passes_sub_ms_stack() {
        let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../insar-provider/tests/fixtures/asf/burst/sentinel-1-bursts-recorded-2026-10-20.json",
        );
        let raw_json: Value = serde_json::from_str(
            &std::fs::read_to_string(&fixture_path).expect("read recorded ASF burst fixture"),
        )
        .expect("parse recorded ASF burst fixture");
        let items = raw_json
            .get("items")
            .and_then(Value::as_array)
            .expect("items array");

        // Build frozen SnapshotItems preserving /native_metadata/raw_authority/umm/AdditionalAttributes
        // for VV epochs of burst 055_116132_IW1 (real UTC drifts 340..478 ms while true |d_ANX| < 1 ms).
        let mut snapshots = Vec::new();
        for entry in items {
            let Some(umm) = entry.get("umm").and_then(Value::as_object) else {
                continue;
            };
            let Some(meta) = entry.get("meta").and_then(Value::as_object) else {
                continue;
            };
            let Some(attrs) = umm.get("AdditionalAttributes").and_then(Value::as_array) else {
                continue;
            };
            let attr_val = |name: &str| -> Option<String> {
                attrs.iter().find_map(|a| {
                    let obj = a.as_object()?;
                    if obj.get("Name").and_then(Value::as_str)? == name {
                        obj.get("Values")?
                            .as_array()?
                            .first()?
                            .as_str()
                            .map(str::to_owned)
                    } else {
                        None
                    }
                })
            };
            if attr_val("BURST_ID_FULL").as_deref() != Some("055_116132_IW1")
                || attr_val("POLARIZATION").as_deref() != Some("VV")
            {
                continue;
            }
            let native_id = meta
                .get("native-id")
                .and_then(Value::as_str)
                .expect("native-id")
                .to_owned();
            let begin_dt = umm
                .get("TemporalExtent")
                .and_then(|t| t.get("RangeDateTime"))
                .and_then(|r| r.get("BeginningDateTime"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mut metadata = Map::new();
            metadata.insert("scene_id".to_owned(), Value::String(native_id.clone()));
            metadata.insert(
                "flight_direction".to_owned(),
                Value::String(attr_val("ASCENDING_DESCENDING").unwrap_or_default()),
            );
            metadata.insert("polarization".to_owned(), Value::String("VV".to_owned()));
            metadata.insert(
                "native_metadata".to_owned(),
                serde_json::json!({
                    "raw_authority": {
                        "meta": meta,
                        "umm": umm,
                    }
                }),
            );
            snapshots.push(SnapshotItem {
                item_id: native_id.clone(),
                provider_id: "asf.catalog".to_owned(),
                display_name: native_id,
                acquisition_datetime: begin_dt,
                footprint_geojson: None,
                metadata,
                payload: Map::new(),
                asset_access: None,
                execution_policy: None,
            });
        }

        assert_eq!(snapshots.len(), 4, "expected 4 VV dates for 055_116132_IW1");
        let report = evaluate_s1_snapshot_stack_preflight(&snapshots);
        assert!(report.eligible, "real synchronized burst stack must pass");
        assert_eq!(report.selected_track, Some(55));
        assert_eq!(report.unique_dates_count, 4);
        assert!(report.burst_sync_warnings.is_empty());
        assert!(report.physics_guard_report.passed);
        assert!(!report.burst_sync_assessments.is_empty());
        let max_dt = report
            .max_burst_start_delta_ms
            .expect("measured ANX delta from CMR UMM AdditionalAttributes");
        assert!(
            max_dt < 1.0,
            "expected true |d_ANX| < 1.0 ms (not raw UTC 340+ ms), got {max_dt}"
        );
    }

    #[test]
    fn s1_preflight_clusters_utc_midnight_overpass_and_never_false_blocks_full_scene_slc() {
        // Single overpass straddling UTC midnight (23:59:50Z and 00:00:15Z -> 25 s apart):
        // must count as 1 unique acquisition pass, NOT 2!
        let single_midnight_pass = vec![
            s1_candidate(
                "S1A_MID_SLICE1",
                128,
                "2025-01-01T23:59:50Z",
                None,
                0.55,
                100_000,
            ),
            s1_candidate(
                "S1A_MID_SLICE2",
                128,
                "2025-01-02T00:00:15Z",
                None,
                0.50,
                100_000,
            ),
        ];
        let single_report = evaluate_s1_stack_preflight(&single_midnight_pass);
        assert!(!single_report.eligible);
        assert_eq!(single_report.unique_dates_count, 1);
        assert_eq!(
            single_report.track_rankings[0].deduplicated_same_day_slices,
            1
        );
        assert_eq!(
            single_report.track_rankings[0].unique_dates,
            vec!["2025-01-01".to_owned()]
        );

        // Full-scene SLC stack with beam_swath="IW", no relative_burst_id, no ANX time,
        // and realistic 1.5 s UTC slice jitter across two midnight-crossing passes 12 days apart:
        // must count as 2 unique dates (not 4) and MUST NOT false-block via PHY-SAR-005!
        let mk_full_slc = |id: &str, dt: &str| S1StackPreflightCandidate {
            scene_id: id.to_owned(),
            relative_orbit: 128,
            acquisition_datetime: dt.to_owned(),
            pass_direction: Some("DESCENDING".to_owned()),
            polarization: Some("VV".to_owned()),
            subswath: Some("IW".to_owned()),
            relative_burst_id: None,
            azimuth_anx_time_s: None,
            ascending_node_utc: None,
            aoi_coverage_ratio: Some(0.55),
            file_size_bytes: 4_000_000_000,
        };
        let full_slc_report = evaluate_s1_stack_preflight(&[
            mk_full_slc("S1A_P1_S1", "2025-01-01T23:59:50.100Z"),
            mk_full_slc("S1A_P1_S2", "2025-01-02T00:00:15.100Z"),
            mk_full_slc("S1A_P2_S1", "2025-01-13T23:59:51.600Z"),
            mk_full_slc("S1A_P2_S2", "2025-01-14T00:00:16.600Z"),
        ]);
        assert!(full_slc_report.eligible);
        assert_eq!(full_slc_report.unique_dates_count, 2);
        assert!(full_slc_report.burst_sync_assessments.is_empty());
        assert!(full_slc_report.max_burst_start_delta_ms.is_none());
        assert!(full_slc_report.burst_sync_warnings.is_empty());
        assert!(full_slc_report.physics_guard_report.passed);
    }
}
