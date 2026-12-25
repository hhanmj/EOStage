use std::collections::HashSet;
use std::path::PathBuf;

use chrono::SecondsFormat;
use insar_core::{
    provider_product_key, stable_asset_key, AssetAccessDescriptor, AssetAccessScheme,
    AssetExecutionAuthority, AssetExecutionPolicy, AssetResolverParameters, AssetRole,
    DownloadLayout, FrozenAssetAccess, FrozenSearchBatch, SearchWorkbenchState, SnapshotItem,
    StableAssetReference, StoreSearchBatchRequest,
};
use insar_provider::catalog::{
    is_valid_nisar_crid, is_valid_nisar_product_specification_version, nisar_granule_crid_matches,
    NisarRslcProductSpecificationProfileRegistry, BHOONIDHI_LOGICAL_DATASET,
    BHOONIDHI_NATIVE_COLLECTION_ID, BHOONIDHI_PROFILE_ID, BHOONIDHI_PROVIDER_ID,
    BHOONIDHI_REQUIRED_PRODUCT_TYPE, BHOONIDHI_RESOLVER_POLICY_ID, NISAR_COLLECTION_SHORT_NAME,
    NISAR_LOGICAL_DATASET, NISAR_NATIVE_COLLECTION_ID, NISAR_P05023_CRID, NISAR_P05036_CRID,
    NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION, NISAR_PROFILE_ID, NISAR_PROVIDER_ID,
    NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID, NISAR_QUALITY_STATUS,
    NISAR_VALIDATED_COLLECTION_SHORT_NAME, NISAR_VALIDATED_LOGICAL_DATASET,
    NISAR_VALIDATED_NATIVE_COLLECTION_ID, NISAR_VALIDATED_PROFILE_ID,
    NISAR_VALIDATED_QUALITY_STATUS, NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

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
    /// When true, trigger post-download same-pass L1 RSLC along-track concatenation
    /// once all constituent frame subsets succeed.
    #[serde(default)]
    pub concat_adjacent_rslc_frames: bool,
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

fn is_sband_scene(source: &NisarSubsetSceneSourceV2) -> bool {
    if source.file_name.starts_with("NISAR_S1_")
        || source.short_name.trim() == BHOONIDHI_NATIVE_COLLECTION_ID
        || source.collection_concept_id.as_deref().map(str::trim)
            == Some(BHOONIDHI_NATIVE_COLLECTION_ID)
    {
        return true;
    }
    url::Url::parse(source.download_url.trim())
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|host| host == "bhoonidhi-api.nrsc.gov.in" || host == "bhoonidhi.nrsc.gov.in")
}

fn sband_provider_polarization(pole: &str) -> Option<&'static str> {
    match pole {
        "SHNA" => Some("SH"),
        "SVNA" => Some("SV"),
        "DHNA" => Some("DH"),
        "DVNA" => Some("DV"),
        "CLNA" | "CRNA" => Some("CP"),
        _ => None,
    }
}

fn validate_sband_download_url(download_url: &str) -> Result<String, ApplicationServiceError> {
    let trimmed = bounded_text(download_url, "NISAR S-Band 下载地址", 2048)?;
    let parsed = url::Url::parse(trimmed).map_err(|_| invalid("NISAR S-Band 下载地址无效"))?;
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| invalid("NISAR S-Band 下载地址缺少主机名"))?;
    if parsed.scheme() != "https"
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || (host != "bhoonidhi-api.nrsc.gov.in" && host != "bhoonidhi.nrsc.gov.in")
    {
        return Err(invalid(
            "NISAR S-Band 下载地址不在已验证的 Bhoonidhi 主机范围内",
        ));
    }
    Ok(trimmed.to_owned())
}

fn sband_source_item(
    source: &NisarSubsetSceneSourceV2,
    raw_item_id: &str,
    release_tier: &str,
    short_name: &str,
    crid: &str,
    frequency_a: &str,
    frequency_b: Option<&str>,
) -> Result<SnapshotItem, ApplicationServiceError> {
    if short_name != BHOONIDHI_NATIVE_COLLECTION_ID
        || source
            .collection_concept_id
            .as_deref()
            .is_some_and(|value| value.trim() != BHOONIDHI_NATIVE_COLLECTION_ID)
    {
        return Err(invalid("NISAR S-Band 裁剪来源的集合标识不一致"));
    }
    if !matches!(
        release_tier,
        "provisional" | "agencystandard" | "standard" | "validated"
    ) {
        return Err(invalid("NISAR S-Band 裁剪来源的发布版本不受支持"));
    }
    if !is_valid_nisar_crid(crid) {
        return Err(invalid("NISAR S-Band 裁剪来源的 CRID 无效"));
    }
    if let Some(spec) = source.product_specification_version.as_deref() {
        let spec = bounded_text(spec, "NISAR 产品规格版本", 32)?;
        if !is_valid_nisar_product_specification_version(spec) {
            return Err(invalid("NISAR S-Band 产品规格版本格式无效"));
        }
    }
    let file_name = bounded_text(&source.file_name, "NISAR 文件名", 512)?;
    let producer_granule_id = file_name
        .strip_suffix(".h5")
        .ok_or_else(|| invalid("NISAR S-Band 文件名必须以 .h5 结尾"))?;
    let parts = producer_granule_id.split('_').collect::<Vec<_>>();
    if parts.len() != 18
        || parts[0] != "NISAR"
        || parts[1] != "S1"
        || parts[3] != "RSLC"
        || parts.iter().any(|part| part.is_empty())
        || !matches!(parts[15], "F" | "P")
    {
        return Err(invalid("NISAR S-Band 裁剪来源文件名不符合 SSAR RSLC 规范"));
    }
    if parts[13] != crid {
        return Err(invalid("NISAR S-Band 裁剪来源文件名与 CRID 不一致"));
    }
    let provider_polarization = sband_provider_polarization(parts[9])
        .ok_or_else(|| invalid("NISAR S-Band 裁剪来源极化模式不受支持"))?;
    let coverage = parts[15];
    let stable_href = validate_sband_download_url(&source.download_url)?;
    let footprint = source
        .footprint_geojson
        .clone()
        .ok_or_else(|| invalid("NISAR S-Band 裁剪来源缺少空间覆盖范围"))?;
    let acquisition_datetime = source
        .acquisition_datetime
        .as_deref()
        .map(|value| {
            let trimmed = bounded_text(value, "NISAR 采集时间", 64)?;
            parse_normalized_utc(trimmed)
                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Secs, true))
                .ok_or_else(|| invalid("NISAR 采集时间格式无效"))
        })
        .transpose()?;
    let provider_product_key = provider_product_key(
        BHOONIDHI_PROVIDER_ID,
        BHOONIDHI_NATIVE_COLLECTION_ID,
        producer_granule_id,
    )
    .map_err(|_| invalid("NISAR S-Band 产品身份无效"))?;
    let asset_key = "data";
    let stable_asset_key = stable_asset_key(&provider_product_key, asset_key)
        .map_err(|_| invalid("NISAR S-Band 资产身份无效"))?;

    let mut metadata = Map::from_iter([
        (
            "logical_dataset".to_owned(),
            Value::String(BHOONIDHI_LOGICAL_DATASET.to_owned()),
        ),
        (
            "native_collection_id".to_owned(),
            Value::String(BHOONIDHI_NATIVE_COLLECTION_ID.to_owned()),
        ),
        (
            "collection_profile_id".to_owned(),
            Value::String(BHOONIDHI_PROFILE_ID.to_owned()),
        ),
        (
            "processing_level".to_owned(),
            Value::String(BHOONIDHI_REQUIRED_PRODUCT_TYPE.to_owned()),
        ),
        ("band".to_owned(), Value::String("S".to_owned())),
        (
            "primary_asset_key".to_owned(),
            Value::String(asset_key.to_owned()),
        ),
        (
            "provider_product_id".to_owned(),
            Value::String(producer_granule_id.to_owned()),
        ),
        (
            "provider_product_key".to_owned(),
            Value::String(provider_product_key.clone()),
        ),
        (
            "primary_file_name".to_owned(),
            Value::String(file_name.to_owned()),
        ),
        ("scene_id".to_owned(), Value::String(raw_item_id.to_owned())),
        (
            "resolver_policy_id".to_owned(),
            Value::String(BHOONIDHI_RESOLVER_POLICY_ID.to_owned()),
        ),
        ("crid".to_owned(), Value::String(crid.to_owned())),
        (
            "frequency_a_polarization".to_owned(),
            Value::String(frequency_a.to_owned()),
        ),
        (
            "properties".to_owned(),
            json!({
                "ID": producer_granule_id,
                "Online": "Y",
                "Coverage": coverage,
                "SoftwareVersion": "1.4.00",
                "Mode": "W",
                "Polarization": provider_polarization,
            }),
        ),
    ]);
    if let Some(spec) = source.product_specification_version.as_deref() {
        metadata.insert(
            "product_specification_version".to_owned(),
            Value::String(spec.trim().to_owned()),
        );
    }
    if let Some(frequency_b) = frequency_b {
        metadata.insert(
            "frequency_b_polarization".to_owned(),
            Value::String(frequency_b.to_owned()),
        );
    }

    let item = SnapshotItem {
        item_id: provider_product_key.clone(),
        provider_id: BHOONIDHI_PROVIDER_ID.to_owned(),
        display_name: producer_granule_id.to_owned(),
        acquisition_datetime,
        footprint_geojson: Some(footprint),
        metadata,
        payload: Map::new(),
        asset_access: Some(FrozenAssetAccess {
            reference: StableAssetReference {
                provider_id: BHOONIDHI_PROVIDER_ID.to_owned(),
                collection_id: BHOONIDHI_NATIVE_COLLECTION_ID.to_owned(),
                provider_product_id: producer_granule_id.to_owned(),
                provider_product_key: provider_product_key.clone(),
                canonical_product_key: None,
                asset_key: asset_key.to_owned(),
                stable_asset_key,
            },
            descriptor: AssetAccessDescriptor {
                resolver_id: BHOONIDHI_RESOLVER_POLICY_ID.to_owned(),
                scheme: AssetAccessScheme::OauthBearerHttps,
                stable_href: Some(stable_href),
                requires_credentials: true,
                credential_profile: Some("bhoonidhi-default".to_owned()),
                resolver_parameters: AssetResolverParameters {},
            },
            role: AssetRole::Primary,
            file_name: Some(file_name.to_owned()),
            expected_size_bytes: Some(source.file_size_bytes),
            checksum_algorithm: source.checksum_algorithm.clone(),
            checksum_value: source.checksum_value.clone(),
        }),
        execution_policy: Some(AssetExecutionPolicy {
            authority: AssetExecutionAuthority::ResolverAuthoritative,
            policy_id: BHOONIDHI_RESOLVER_POLICY_ID.to_owned(),
            collection_profile_id: Some(BHOONIDHI_PROFILE_ID.to_owned()),
        }),
    };
    item.validate()
        .map_err(|reason| invalid(format!("NISAR S-Band 裁剪来源快照无效：{reason}")))?;
    validate_source_projection_v2(&item)?;
    Ok(item)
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
    let crid = bounded_text(&source.crid, "NISAR CRID", 16)?;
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
    if is_sband_scene(source) {
        return sband_source_item(
            source,
            raw_item_id,
            &release_tier,
            short_name,
            crid,
            frequency_a,
            frequency_b,
        );
    }

    let collection_concept_id = source
        .collection_concept_id
        .as_deref()
        .map(|value| bounded_text(value, "NISAR 集合编号", 96))
        .transpose()?
        .ok_or_else(|| invalid("NISAR 裁剪来源缺少集合编号"))?;
    let explicit_spec = source
        .product_specification_version
        .as_deref()
        .map(|value| bounded_text(value, "NISAR 产品规格版本", 32))
        .transpose()?;
    let resolved_release = NisarRslcProductSpecificationProfileRegistry
        .resolve_v2_release(
            crid,
            explicit_spec,
            NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION,
        )
        .ok_or_else(|| invalid("NISAR 裁剪来源的 CRID 或规格版本不受支持"))?;
    let product_specification_version = resolved_release.product_specification_version;
    let is_validated = if crid == NISAR_P05023_CRID {
        false
    } else if crid == NISAR_P05036_CRID {
        true
    } else {
        match release_tier.as_str() {
            "provisional" => false,
            "validated" => true,
            _ => return Err(invalid("NISAR 裁剪来源的发布版本不受支持")),
        }
    };
    let active_overlay_spec = if (collection_concept_id == NISAR_VALIDATED_NATIVE_COLLECTION_ID
        && short_name == NISAR_VALIDATED_COLLECTION_SHORT_NAME)
        || (collection_concept_id == NISAR_NATIVE_COLLECTION_ID
            && short_name == NISAR_COLLECTION_SHORT_NAME)
    {
        None
    } else {
        insar_provider::asf::nisar_catalog::resolve_active_nisar_rslc_by_collection_and_short_name(
            collection_concept_id,
            short_name,
        )
        .filter(|spec| spec.supports_client_subset_v2)
    };
    let (
        native_collection_id,
        logical_dataset,
        collection_profile_id,
        quality_status,
        expected_short_name,
        remote_subset_policy_id,
    ) = if let Some(ref spec) = active_overlay_spec {
        let policy_id = if spec.quality_status == NISAR_VALIDATED_QUALITY_STATUS {
            NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID
        } else {
            NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID
        };
        (
            spec.native_collection_id.as_str(),
            spec.logical_dataset.as_str(),
            spec.profile_id.as_str(),
            spec.quality_status.as_str(),
            spec.short_name.as_str(),
            policy_id,
        )
    } else if is_validated {
        (
            NISAR_VALIDATED_NATIVE_COLLECTION_ID,
            NISAR_VALIDATED_LOGICAL_DATASET,
            NISAR_VALIDATED_PROFILE_ID,
            NISAR_VALIDATED_QUALITY_STATUS,
            NISAR_VALIDATED_COLLECTION_SHORT_NAME,
            NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
        )
    } else {
        (
            NISAR_NATIVE_COLLECTION_ID,
            NISAR_LOGICAL_DATASET,
            NISAR_PROFILE_ID,
            NISAR_QUALITY_STATUS,
            NISAR_COLLECTION_SHORT_NAME,
            NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID,
        )
    };
    if collection_concept_id != native_collection_id
        || short_name != expected_short_name
        || release_tier != quality_status.to_ascii_lowercase()
    {
        return Err(invalid("NISAR 裁剪来源的集合、发布版本或 CRID 不一致"));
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
        checksum_algorithm: source.checksum_algorithm.clone(),
        checksum_value: source.checksum_value.clone(),
    };
    let mut item = super::asf_full_scene_task::snapshot_item(&full_scene)
        .map_err(|error| invalid(error.message_zh))?;
    let producer_granule_id = source
        .file_name
        .strip_suffix(".h5")
        .filter(|value| value.starts_with("NISAR_L1_PR_RSLC_"))
        .ok_or_else(|| invalid("NISAR AOI 裁剪来源不在当前已验证的 L-Band RSLC 范围"))?;
    if !nisar_granule_crid_matches(producer_granule_id, crid)
        || !producer_granule_id.split('_').any(|part| part == crid)
    {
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
        Value::String(product_specification_version),
    );
    item.metadata.insert(
        "product_specification_profile_registry_version".to_owned(),
        Value::from(resolved_release.registry_version),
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
        self.ensure_accounts_for_items(&candidates)?;
        let item_ids = candidates
            .iter()
            .map(|item| item.item_id.clone())
            .collect::<Vec<_>>();
        let batch_id = format!("nisar-direct-subset-{}", request.task_id);
        let batch_provider_id = candidates
            .first()
            .map(|item| item.provider_id.as_str())
            .unwrap_or(NISAR_PROVIDER_ID)
            .to_owned();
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
            provider_id: batch_provider_id,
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
                (
                    "concat_adjacent_rslc_frames".to_owned(),
                    Value::Bool(request.concat_adjacent_rslc_frames),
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
                if existing.candidates != candidates
                    || existing
                        .query
                        .get("concat_adjacent_rslc_frames")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        != request.concat_adjacent_rslc_frames
                {
                    return Err(invalid("NISAR 裁剪任务编号已用于不同来源或拼接模式"));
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
                concat_adjacent_rslc_frames: request.concat_adjacent_rslc_frames,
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
            concat_adjacent_rslc_frames: request.concat_adjacent_rslc_frames,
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
            product_specification_version: Some("1.6.0".to_owned()),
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

    #[test]
    fn schema_driven_future_lband_crid_and_bhoonidhi_sband_sources_succeed() {
        let mut future_lband = source("P05099");
        future_lband.item_id = future_lband.item_id.replace("_P05036_", "_P05099_");
        future_lband.file_name = future_lband.file_name.replace("_P05036_", "_P05099_");
        future_lband.download_url = future_lband.download_url.replace("_P05036_", "_P05099_");
        future_lband.product_specification_version = Some("1.7.0".to_owned());
        let lband_item =
            source_item(&future_lband).expect("future L-band CRID resolves dynamically");
        assert_eq!(lband_item.provider_id, NISAR_PROVIDER_ID);
        assert_eq!(
            lband_item.metadata.get("crid").and_then(Value::as_str),
            Some("P05099")
        );
        assert_eq!(
            lband_item
                .metadata
                .get("product_specification_version")
                .and_then(Value::as_str),
            Some("1.7.0")
        );

        let sband = NisarSubsetSceneSourceV2 {
            item_id: "NISAR_S1_PR_RSLC_029_053_A_140_2500_CRNA_A_20260831T053450_20260831T053520_P00612_N_P_I_001".to_owned(),
            download_url: "https://bhoonidhi-api.nrsc.gov.in/download".to_owned(),
            file_name: "NISAR_S1_PR_RSLC_029_053_A_140_2500_CRNA_A_20260831T053450_20260831T053520_P00612_N_P_I_001.h5".to_owned(),
            file_size_bytes: 21_700_000_000,
            acquisition_datetime: Some("2026-08-31T05:34:50Z".to_owned()),
            footprint_geojson: Some(Map::from_iter([
                ("type".to_owned(), Value::String("Polygon".to_owned())),
                (
                    "coordinates".to_owned(),
                    serde_json::json!([[[77.0, 28.0], [78.0, 28.0], [78.0, 29.0], [77.0, 29.0], [77.0, 28.0]]]),
                ),
            ])),
            product_type: "RSLC".to_owned(),
            release_tier: "agencystandard".to_owned(),
            short_name: "NISAR_SSAR_RSLC".to_owned(),
            collection_concept_id: None,
            crid: "P00612".to_owned(),
            product_specification_version: Some("1.3.0".to_owned()),
            frequency_a_polarization: "RH+RV".to_owned(),
            frequency_b_polarization: None,
            checksum_algorithm: None,
            checksum_value: None,
        };
        let sband_item = source_item(&sband).expect("ISRO Bhoonidhi S-band scene is projected");
        assert_eq!(sband_item.provider_id, BHOONIDHI_PROVIDER_ID);
        assert_eq!(
            sband_item.metadata.get("band").and_then(Value::as_str),
            Some("S")
        );
        assert_eq!(
            sband_item
                .metadata
                .get("native_collection_id")
                .and_then(Value::as_str),
            Some(BHOONIDHI_NATIVE_COLLECTION_ID)
        );
        assert_eq!(
            sband_item.metadata.get("crid").and_then(Value::as_str),
            Some("P00612")
        );
    }
}
