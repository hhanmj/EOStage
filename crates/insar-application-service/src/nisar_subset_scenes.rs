use std::collections::HashSet;
use std::path::PathBuf;

use insar_core::{
    provider_product_key, stable_asset_key, AssetAccessDescriptor, AssetAccessScheme,
    AssetExecutionAuthority, AssetExecutionPolicy, AssetResolverParameters, AssetRole,
    DownloadLayout, FrozenAssetAccess, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem,
    StableAssetReference, StoreSearchBatchRequest,
};
use insar_provider::catalog::{
    NisarRslcProductSpecificationProfileRegistry, NISAR_LOGICAL_DATASET,
    NISAR_NATIVE_COLLECTION_ID, NISAR_P05023_CRID, NISAR_P05036_CRID, NISAR_PROFILE_ID,
    NISAR_PROVIDER_ID, NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID, NISAR_QUALITY_STATUS,
    NISAR_VALIDATED_COLLECTION_SHORT_NAME, NISAR_VALIDATED_LOGICAL_DATASET,
    NISAR_VALIDATED_NATIVE_COLLECTION_ID, NISAR_VALIDATED_PROFILE_ID,
    NISAR_VALIDATED_QUALITY_STATUS, NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::nisar_subset::{validate_source_projection_v2, validate_v2_draft_geometry};
use super::{
    parse_normalized_utc, valid_catalogue_opaque_id, ApplicationService, ApplicationServiceError,
    CoreServiceSnapshot,
};

/// Direct geodata NISAR RSLC evidence captured at AOI-subset submission time.
/// Rust owns canonical Store identity construction and scientific projection.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NisarSubsetSceneSourceV2 {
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
    pub crid: String,
    pub product_specification_version: Option<String>,
    pub frequency_a_polarization: String,
    pub frequency_b_polarization: Option<String>,
    pub checksum_algorithm: Option<String>,
    pub checksum_value: Option<String>,
}

/// Freeze direct NISAR RSLC scenes and run the standard Store-backed V2
/// prepare/confirm/start lifecycle as one user submission.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NisarCreateSubsetTaskFromScenesV2Request {
    pub task_id: String,
    pub resource_id: String,
    pub aoi_name: String,
    pub aoi_geojson: Option<Map<String, Value>>,
    pub output_root: PathBuf,
    pub layout: DownloadLayout,
    pub concurrency: u64,
    pub created_at: String,
    pub subset_draft_geometry: Map<String, Value>,
    pub selected_frequency: String,
    pub selected_frequencies: Vec<String>,
    pub selected_polarizations: Vec<String>,
    pub items: Vec<NisarSubsetSceneSourceV2>,
}

fn invalid(reason: impl Into<String>) -> ApplicationServiceError {
    ApplicationServiceError::InvalidRequest {
        reason: reason.into(),
    }
}

fn bounded_text<'a>(
    value: &'a str,
    field: &str,
    max_len: usize,
) -> Result<&'a str, ApplicationServiceError> {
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

fn source_item(source: &NisarSubsetSceneSourceV2) -> Result<SnapshotItem, ApplicationServiceError> {
    let raw_item_id = bounded_text(&source.item_id, "NISAR 产品编号", 512)?;
    let product_type = bounded_text(&source.product_type, "NISAR 产品级别", 32)?;
    if product_type != "RSLC" {
        return Err(invalid("NISAR AOI 裁剪仅支持 RSLC 产品"));
    }
    let release_tier =
        bounded_text(&source.release_tier, "NISAR 发布版本", 32)?.to_ascii_lowercase();
    let short_name = bounded_text(&source.short_name, "NISAR 集合名称", 96)?;
    let collection_concept_id = source
        .collection_concept_id
        .as_deref()
        .map(|value| bounded_text(value, "NISAR 集合编号", 96))
        .transpose()?
        .ok_or_else(|| invalid("NISAR 裁剪来源缺少集合编号"))?;
    let crid = bounded_text(&source.crid, "NISAR CRID", 16)?;
    let specification_profile = NisarRslcProductSpecificationProfileRegistry
        .for_crid(crid)
        .ok_or_else(|| invalid("NISAR 裁剪来源的 CRID 不在当前已验证范围内"))?;
    let product_specification_version = source
        .product_specification_version
        .as_deref()
        .map(|value| bounded_text(value, "NISAR 产品规格版本", 32))
        .transpose()?
        .unwrap_or(specification_profile.product_specification_version);
    if product_specification_version != specification_profile.product_specification_version {
        return Err(invalid("NISAR 裁剪来源的产品规格版本与 CRID 不一致"));
    }
    let (
        native_collection_id,
        logical_dataset,
        collection_profile_id,
        quality_status,
        expected_short_name,
    ) = match crid {
        NISAR_P05023_CRID => (
            NISAR_NATIVE_COLLECTION_ID,
            NISAR_LOGICAL_DATASET,
            NISAR_PROFILE_ID,
            NISAR_QUALITY_STATUS,
            "NISAR_L1_RSLC_PROVISIONAL_V1",
        ),
        NISAR_P05036_CRID => (
            NISAR_VALIDATED_NATIVE_COLLECTION_ID,
            NISAR_VALIDATED_LOGICAL_DATASET,
            NISAR_VALIDATED_PROFILE_ID,
            NISAR_VALIDATED_QUALITY_STATUS,
            NISAR_VALIDATED_COLLECTION_SHORT_NAME,
        ),
        _ => return Err(invalid("NISAR 裁剪来源的发布版本不受支持")),
    };
    let remote_subset_policy_id = match crid {
        NISAR_P05023_CRID => NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID,
        NISAR_P05036_CRID => NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
        _ => return Err(invalid("NISAR 裁剪来源的发布版本不受支持")),
    };
    if collection_concept_id != native_collection_id
        || short_name != expected_short_name
        || release_tier != quality_status.to_ascii_lowercase()
    {
        return Err(invalid("NISAR 裁剪来源的集合、发布版本或 CRID 不一致"));
    }
    let frequency_a = bounded_text(
        &source.frequency_a_polarization,
        "NISAR Frequency A 极化",
        32,
    )?;
    let frequency_b = source
        .frequency_b_polarization
        .as_deref()
        .map(|value| bounded_text(value, "NISAR Frequency B 极化", 32))
        .transpose()?;
    if source.file_size_bytes == 0 || source.file_size_bytes > 1024 * 1024 * 1024 * 1024 {
        return Err(invalid("NISAR 文件大小超出在线裁剪范围"));
    }
    if source.checksum_algorithm.is_some() != source.checksum_value.is_some() {
        return Err(invalid("NISAR 校验算法与校验值必须同时提供"));
    }

    let full_scene = super::asf_full_scene_task::AsfFullSceneTaskItem {
        item_id: raw_item_id.to_owned(),
        download_url: source.download_url.clone(),
        file_name: source.file_name.clone(),
        file_size_bytes: source.file_size_bytes,
        acquisition_datetime: source.acquisition_datetime.clone(),
        footprint_geojson: source.footprint_geojson.clone(),
        product_type: product_type.to_owned(),
        release_tier: source.release_tier.clone(),
        short_name: short_name.to_owned(),
        collection_concept_id: Some(collection_concept_id.to_owned()),
    };
    let mut item = super::asf_full_scene_task::snapshot_item(&full_scene)
        .map_err(|error| invalid(error.message_zh))?;
    let producer_granule_id = source
        .file_name
        .strip_suffix(".h5")
        .filter(|value| value.starts_with("NISAR_L1_PR_RSLC_"))
        .ok_or_else(|| invalid("NISAR AOI 裁剪来源不在当前已验证的 L-Band RSLC 范围"))?;
    if !producer_granule_id.split('_').any(|part| part == crid) {
        return Err(invalid("NISAR 裁剪来源文件名与 CRID 不一致"));
    }
    let provider_product_key =
        provider_product_key(NISAR_PROVIDER_ID, native_collection_id, producer_granule_id)
            .map_err(|_| invalid("NISAR 产品身份无效"))?;
    let asset_key = "science-rslc-hdf5";
    let stable_asset_key = stable_asset_key(&provider_product_key, asset_key)
        .map_err(|_| invalid("NISAR 资产身份无效"))?;

    item.item_id = provider_product_key.clone();
    item.provider_id = NISAR_PROVIDER_ID.to_owned();
    item.display_name = producer_granule_id.to_owned();
    item.metadata.insert(
        "dataset".to_owned(),
        Value::String(logical_dataset.to_owned()),
    );
    item.metadata.insert(
        "logical_dataset".to_owned(),
        Value::String(logical_dataset.to_owned()),
    );
    item.metadata.insert(
        "product_family".to_owned(),
        Value::String(expected_short_name.to_owned()),
    );
    item.metadata.insert(
        "native_collection_id".to_owned(),
        Value::String(native_collection_id.to_owned()),
    );
    item.metadata.insert(
        "provider_product_id".to_owned(),
        Value::String(producer_granule_id.to_owned()),
    );
    item.metadata.insert(
        "provider_product_key".to_owned(),
        Value::String(provider_product_key.clone()),
    );
    item.metadata
        .insert("scene_id".to_owned(), Value::String(raw_item_id.to_owned()));
    item.metadata.insert(
        "collection_profile_id".to_owned(),
        Value::String(collection_profile_id.to_owned()),
    );
    item.metadata.insert(
        "resolver_policy_id".to_owned(),
        Value::String(remote_subset_policy_id.to_owned()),
    );
    item.metadata
        .insert("band".to_owned(), Value::String("L".to_owned()));
    item.metadata
        .insert("science_level".to_owned(), Value::String("L1".to_owned()));
    item.metadata.insert(
        "production_configuration".to_owned(),
        Value::String("PR".to_owned()),
    );
    item.metadata
        .insert("crid".to_owned(), Value::String(crid.to_owned()));
    item.metadata.insert(
        "product_specification_version".to_owned(),
        Value::String(product_specification_version.to_owned()),
    );
    item.metadata.insert(
        "product_specification_profile_registry_version".to_owned(),
        Value::from(specification_profile.registry_version),
    );
    item.metadata.insert(
        "quality_status".to_owned(),
        Value::String(quality_status.to_owned()),
    );
    item.metadata.insert(
        "frequency_a_polarization".to_owned(),
        Value::String(frequency_a.to_owned()),
    );
    if let Some(frequency_b) = frequency_b {
        item.metadata.insert(
            "frequency_b_polarization".to_owned(),
            Value::String(frequency_b.to_owned()),
        );
    }
    item.asset_access = Some(FrozenAssetAccess {
        reference: StableAssetReference {
            provider_id: NISAR_PROVIDER_ID.to_owned(),
            collection_id: native_collection_id.to_owned(),
            provider_product_id: producer_granule_id.to_owned(),
            provider_product_key: provider_product_key.clone(),
            canonical_product_key: None,
            asset_key: asset_key.to_owned(),
            stable_asset_key,
        },
        descriptor: AssetAccessDescriptor {
            resolver_id: "earthdata_https".to_owned(),
            scheme: AssetAccessScheme::EarthdataHttps,
            stable_href: Some(source.download_url.clone()),
            requires_credentials: true,
            credential_profile: Some("earthdata-default".to_owned()),
            resolver_parameters: AssetResolverParameters {},
        },
        role: AssetRole::Primary,
        file_name: Some(source.file_name.clone()),
        expected_size_bytes: Some(source.file_size_bytes),
        checksum_algorithm: source.checksum_algorithm.clone(),
        checksum_value: source.checksum_value.clone(),
    });
    item.execution_policy = Some(AssetExecutionPolicy {
        authority: AssetExecutionAuthority::ResolverAuthoritative,
        policy_id: remote_subset_policy_id.to_owned(),
        collection_profile_id: Some(collection_profile_id.to_owned()),
    });
    item.validate()
        .map_err(|reason| invalid(format!("NISAR 裁剪来源快照无效：{reason}")))?;
    validate_source_projection_v2(&item)?;
    Ok(item)
}

impl ApplicationService {
    pub fn create_nisar_subset_task_from_scenes_v2(
        &self,
        request: &NisarCreateSubsetTaskFromScenesV2Request,
    ) -> Result<CoreServiceSnapshot, ApplicationServiceError> {
        self.ensure_running()?;
        if !valid_catalogue_opaque_id(&request.task_id)
            || request.task_id.len() > 96
            || request.items.is_empty()
            || request.items.len() > 250
            || request.output_root.as_os_str().is_empty()
            || !request.output_root.is_absolute()
            || !(1..=8).contains(&request.concurrency)
            || parse_normalized_utc(&request.created_at).is_none()
            || request.selected_polarizations.is_empty()
            || request.selected_polarizations.len() > 4
        {
            return Err(invalid("NISAR AOI 裁剪任务请求无效"));
        }
        bounded_text(&request.resource_id, "NISAR 数据源编号", 160)?;
        bounded_text(&request.aoi_name, "NISAR 研究区名称", 160)?;
        validate_v2_draft_geometry(&request.subset_draft_geometry)?;
        self.ensure_earthdata_for_admission()?;

        let mut seen = HashSet::with_capacity(request.items.len());
        let candidates = request
            .items
            .iter()
            .map(|source| {
                if !seen.insert(source.item_id.clone()) {
                    return Err(invalid("NISAR AOI 裁剪任务包含重复产品"));
                }
                source_item(source)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let item_ids = candidates
            .iter()
            .map(|item| item.item_id.clone())
            .collect::<Vec<_>>();
        let batch_id = format!("nisar-direct-subset-{}", request.task_id);
        let dataset = candidates
            .first()
            .and_then(|item| item.metadata.get("logical_dataset"))
            .and_then(Value::as_str)
            .unwrap_or(request.resource_id.as_str())
            .to_owned();
        let page_size = u64::try_from(candidates.len()).unwrap_or(250);
        let batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id: batch_id.clone(),
            provider_id: NISAR_PROVIDER_ID.to_owned(),
            created_at: request.created_at.clone(),
            aoi_name: request.aoi_name.clone(),
            aoi_geojson: request.aoi_geojson.clone(),
            query: Map::from_iter([
                ("dataset".to_owned(), Value::String(dataset)),
                (
                    "resource_id".to_owned(),
                    Value::String(request.resource_id.clone()),
                ),
                (
                    "delivery_kind".to_owned(),
                    Value::String("nisar_direct_rslc_subset_v2".to_owned()),
                ),
            ]),
            search_stats: None,
            candidates: candidates.clone(),
        };
        batch
            .validate()
            .map_err(|_| invalid("NISAR 裁剪冻结批次无效"))?;
        let batch_request = StoreSearchBatchRequest {
            batch,
            workbench: SearchWorkbenchState {
                batch_id: batch_id.clone(),
                checked_item_ids: item_ids.clone(),
                page_index: 0,
                page_size,
                revision: 0,
            },
            activate_workbench: false,
        };
        self.with_business_runtime(|runtime| {
            let mut store = runtime
                .store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            if let Some(existing) = store
                .load_search_batch(&batch_id)
                .map_err(ApplicationServiceError::from)?
            {
                if existing.candidates != candidates {
                    return Err(invalid("NISAR 裁剪任务编号已用于不同来源"));
                }
            } else {
                store
                    .save_search_batch(&batch_request)
                    .map_err(ApplicationServiceError::from)?;
            }
            Ok(())
        })?;

        let prepared =
            self.prepare_nisar_subset_batch_v2(&super::NisarPrepareSubsetBatchV2Request {
                source_batch_id: batch_id.clone(),
                source_item_ids: item_ids.clone(),
                expected_workbench_revision: 0,
                subset_draft_geometry: request.subset_draft_geometry.clone(),
                selected_frequency: request.selected_frequency.clone(),
                selected_frequencies: request.selected_frequencies.clone(),
                selected_polarizations: request.selected_polarizations.clone(),
            })?;
        self.confirm_nisar_subset_batch_task_v2(&super::NisarConfirmSubsetBatchTaskV2Request {
            source_batch_id: batch_id,
            expected_workbench_revision: prepared.workbench_revision,
            items: prepared
                .intents
                .into_iter()
                .map(|intent| super::NisarConfirmSubsetBatchItemV2 {
                    source_item_id: intent.source_item_id,
                    prepared_intent: intent.intent,
                })
                .collect(),
            task_id: request.task_id.clone(),
            output_root: request.output_root.clone(),
            layout: request.layout.clone(),
            concurrency: request.concurrency,
            created_at: request.created_at.clone(),
        })?;
        self.start_newly_confirmed_task(&request.task_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(crid: &str) -> NisarSubsetSceneSourceV2 {
        NisarSubsetSceneSourceV2 {
            item_id: "NISAR_L1_PR_RSLC_036_011_D_077_2005_DHDH_A_20261117T232437_20261117T232445_P05036_N_P_J_001".to_owned(),
            download_url: "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_PR_RSLC_036_011_D_077_2005_DHDH_A_20261117T232437_20261117T232445_P05036_N_P_J_001.h5".to_owned(),
            file_name: "NISAR_L1_PR_RSLC_036_011_D_077_2005_DHDH_A_20261117T232437_20261117T232445_P05036_N_P_J_001.h5".to_owned(),
            file_size_bytes: 26_000_000_000,
            acquisition_datetime: Some("2026-11-17T23:24:37Z".to_owned()),
            footprint_geojson: Some(Map::from_iter([
                ("type".to_owned(), Value::String("Polygon".to_owned())),
                ("coordinates".to_owned(), serde_json::json!([[[116.0, 31.0], [119.0, 31.0], [119.0, 34.0], [116.0, 34.0], [116.0, 31.0]]])),
            ])),
            product_type: "RSLC".to_owned(),
            release_tier: "validated".to_owned(),
            short_name: "NISAR_L1_RSLC_V1".to_owned(),
            collection_concept_id: Some("C3622236985-ASF".to_owned()),
            crid: crid.to_owned(),
            product_specification_version: Some("1.0.20".to_owned()),
            frequency_a_polarization: "HH+HV".to_owned(),
            frequency_b_polarization: None,
            checksum_algorithm: None,
            checksum_value: None,
        }
    }

    #[test]
    fn unsupported_release_identity_fails_closed_without_relabeling() {
        let error = source_item(&source("P99999")).expect_err("unknown CRID must be rejected");
        assert!(format!("{error:?}").contains("CRID"));
    }

    #[test]
    fn mismatched_validated_identity_fails_closed() {
        let mut mismatched = source("P05036");
        mismatched.collection_concept_id = Some("C2853145197-ASF".to_owned());
        let error =
            source_item(&mismatched).expect_err("Validated CRID cannot use Provisional collection");
        assert!(format!("{error:?}").contains("集合"));
    }
}
