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
const MAX_ASF_FULL_SCENE_BYTES: u64 = 1024 * 1024 * 1024 * 1024;
const ALLOWED_ASF_FULL_SCENE_HOSTS: [&str; 3] = [
    "nisar.asf.earthdatacloud.nasa.gov",
    "cumulus.asf.earthdatacloud.nasa.gov",
    "datapool.asf.alaska.edu",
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

fn validated_url(item: &AsfFullSceneTaskItem) -> Result<reqwest::Url, TypedError> {
    let url = reqwest::Url::parse(&item.download_url).map_err(|_| invalid("NISAR 下载地址无效"))?;
    let allowed = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| {
            ALLOWED_ASF_FULL_SCENE_HOSTS.contains(&host.to_ascii_lowercase().as_str())
        });
    if !allowed {
        return Err(invalid("NISAR 下载地址未通过官方 ASF 主机校验"));
    }
    let file_name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid("NISAR 下载地址缺少文件名"))?;
    if file_name != item.file_name {
        return Err(invalid("NISAR 下载地址与冻结文件名不一致"));
    }
    Ok(url)
}

pub(crate) fn snapshot_item(item: &AsfFullSceneTaskItem) -> Result<SnapshotItem, TypedError> {
    let item_id = bounded_text(&item.item_id, "NISAR 产品编号", 512)?;
    let file_name = bounded_text(&item.file_name, "NISAR 文件名", 512)?;
    if file_name.contains('/') || file_name.contains('\\') || file_name == "." || file_name == ".."
    {
        return Err(invalid("NISAR 文件名必须是单纯文件名"));
    }
    validated_url(item)?;
    if item.file_size_bytes == 0 || item.file_size_bytes > MAX_ASF_FULL_SCENE_BYTES {
        return Err(invalid("NISAR 文件大小超出完整场景下载范围"));
    }
    let product_type = bounded_text(&item.product_type, "NISAR 产品级别", 32)?;
    let release_tier = bounded_text(&item.release_tier, "NISAR 发布版本", 32)?;
    let short_name = bounded_text(&item.short_name, "NISAR 集合名称", 96)?;
    let collection_concept_id = item
        .collection_concept_id
        .as_deref()
        .map(|value| bounded_text(value, "NISAR 集合编号", 96))
        .transpose()?;

    let mut metadata = Map::from_iter([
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
    ]);
    if let Some(collection_concept_id) = collection_concept_id {
        metadata.insert(
            "collection_concept_id".to_owned(),
            Value::String(collection_concept_id.to_owned()),
        );
    }
    let payload = Map::from_iter([
        (
            "download_url".to_owned(),
            Value::String(item.download_url.clone()),
        ),
        ("file_name".to_owned(), Value::String(file_name.to_owned())),
        (
            "file_size_remote".to_owned(),
            Value::from(item.file_size_bytes),
        ),
    ]);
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
    /// Freeze direct ASF full-scene evidence and create one schedulable
    /// multi-scene task. The transfer itself remains owned by the normal
    /// ProductionDownloadWorker so progress and lifecycle controls are real.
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
        let resource_id = bounded_text(&request.resource_id, "NISAR 数据源编号", 160)?;
        let aoi_name = bounded_text(&request.aoi_name, "NISAR 研究区名称", 160)?;
        bounded_text(&request.created_at, "任务创建时间", 40)?;
        if request.items.is_empty()
            || request.items.len() > 250
            || request.concurrency == 0
            || request.concurrency > 10
            || request.output_root.as_os_str().is_empty()
        {
            return Err(invalid("NISAR 完整场景任务的选择或输出设置无效"));
        }
        let mut item_ids = HashSet::with_capacity(request.items.len());
        let candidates = request
            .items
            .iter()
            .map(|item| {
                if !item_ids.insert(item.item_id.clone()) {
                    return Err(invalid("NISAR 完整场景任务包含重复产品"));
                }
                snapshot_item(item)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let selected_item_ids = candidates
            .iter()
            .map(|item| item.item_id.clone())
            .collect::<Vec<_>>();
        let page_size = u64::try_from(candidates.len()).unwrap_or(250);
        let batch_id = format!("asf-full-scene-{task_id}");
        let query = Map::from_iter([
            ("dataset".to_owned(), Value::String("NISAR".to_owned())),
            (
                "resource_id".to_owned(),
                Value::String(resource_id.to_owned()),
            ),
            (
                "delivery_kind".to_owned(),
                Value::String("asf_full_scene".to_owned()),
            ),
        ]);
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
            .map_err(|_| invalid("NISAR 完整场景冻结批次无效"))?;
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
                        reason: "NISAR 完整场景任务编号已用于不同请求".to_owned(),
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
        AsfFullSceneTaskItem {
            item_id: id.to_owned(),
            download_url: format!("https://nisar.asf.earthdatacloud.nasa.gov/NISAR/{id}.h5"),
            file_name: format!("{id}.h5"),
            file_size_bytes: size,
            acquisition_datetime: Some("2026-12-06T22:57:43Z".to_owned()),
            footprint_geojson: None,
            product_type: "RSLC".to_owned(),
            release_tier: "validated".to_owned(),
            short_name: "NISAR_L1_RSLC_V1".to_owned(),
            collection_concept_id: Some("C3622236985-ASF".to_owned()),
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
    fn full_scene_evidence_rejects_unreviewed_hosts_and_path_file_names() {
        let mut untrusted = item("scene", 26_000_000_000);
        untrusted.download_url = "https://evil.example.com/scene.h5".to_owned();
        assert!(snapshot_item(&untrusted).is_err());
        let mut traversal = item("scene", 26_000_000_000);
        traversal.file_name = "../scene.h5".to_owned();
        assert!(snapshot_item(&traversal).is_err());
    }
}
