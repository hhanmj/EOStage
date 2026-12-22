use std::collections::HashSet;
use std::path::PathBuf;

use insar_core::{
    AccountId, DownloadLayout, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem,
    StoreCreateTaskRequest, StoreSearchBatchRequest, TaskRef, TypedError,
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
}
