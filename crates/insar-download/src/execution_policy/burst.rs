use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, NaiveDateTime, Utc};
use insar_core::{
    stable_asset_key, AssetAccessDescriptor, AssetAccessScheme, AssetExecutionAuthority,
    AssetResolverParameters, AssetRole, FrozenAssetAccess, SnapshotItem, StableAssetReference,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    AssetExecutionPolicyDefinition, AuthRefreshPolicyId, EligibleResolverAsset,
    ExecutionDeliveryModel, ExecutionPolicyError, ResolverCutoverEligibility,
};
use insar_provider::asf::collection_profile::AsfDeliveryModel;

pub const ASF_BURST_ASSET_EXECUTION_POLICY_ID: &str = "asf.sentinel-1.burst.asset.v1";
pub const ASF_BURST_COLLECTION_PROFILE_ID: &str = "asf.sentinel-1.burst.v1";
pub const EARTHDATA_BURST_CREDENTIAL_PROFILE: &str = "earthdata-burst-session";
const ASF_BURST_PROVIDER_ID: &str = "asf.catalog";
const ASF_BURST_COLLECTION_ID: &str = "SLC-BURST";
const ASF_BURST_ASSET_HOST: &str = "sentinel1-burst.asf.alaska.edu";

fn metadata_text<'a>(item: &'a SnapshotItem, key: &'static str) -> Option<&'a str> {
    item.metadata.get(key).and_then(Value::as_str)
}

fn payload_text<'a>(item: &'a SnapshotItem, key: &'static str) -> Option<&'a str> {
    item.payload.get(key).and_then(Value::as_str)
}

fn invalid_access(reason: &'static str) -> ExecutionPolicyError {
    ExecutionPolicyError::InvalidAssetAccess(reason.to_owned())
}

fn role_from_evidence(value: &str) -> Result<AssetRole, ExecutionPolicyError> {
    match value {
        "primary" => Ok(AssetRole::Primary),
        "metadata" => Ok(AssetRole::Metadata),
        _ => Err(invalid_access("Burst asset role is invalid")),
    }
}

fn valid_cmr_granule_concept_id(value: &str) -> bool {
    value
        .strip_prefix('G')
        .and_then(|value| value.strip_suffix("-ASF"))
        .is_some_and(|digits| {
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        })
}

fn matching_required_text(left: Option<&str>, right: Option<&str>) -> bool {
    matches!((left, right), (Some(left), Some(right)) if !left.is_empty() && left == right)
}

fn matching_optional_text(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => !left.is_empty() && left == right,
        _ => false,
    }
}

fn matching_positive_i64(left: Option<i64>, right: Option<i64>) -> bool {
    matches!((left, right), (Some(left), Some(right)) if left > 0 && left == right)
}

fn matching_non_negative_i64(left: Option<i64>, right: Option<i64>) -> bool {
    matches!((left, right), (Some(left), Some(right)) if left >= 0 && left == right)
}

fn validate_burst_parent_evidence(
    item: &SnapshotItem,
    source_item_id: &str,
    provider_product_id: &str,
    native_product_id: &str,
) -> Result<u64, ExecutionPolicyError> {
    let expected_source_item_id = format!("ASF::SLC-BURST::{native_product_id}");
    let stable_asset_keys = item
        .metadata
        .get("stable_asset_keys")
        .and_then(Value::as_array)
        .ok_or(ExecutionPolicyError::MissingIdentity("stable_asset_keys"))?;
    let native = item
        .metadata
        .get("native_metadata")
        .and_then(Value::as_object)
        .ok_or(ExecutionPolicyError::MissingIdentity("native_metadata"))?;
    let collection = native
        .get("collection")
        .and_then(Value::as_object)
        .ok_or(ExecutionPolicyError::MissingIdentity("native_collection"))?;
    let native_burst = native
        .get("burst")
        .and_then(Value::as_object)
        .ok_or(ExecutionPolicyError::MissingIdentity("native_burst"))?;
    let native_scope = native
        .get("scope")
        .and_then(Value::as_object)
        .ok_or(ExecutionPolicyError::MissingIdentity("native_scope"))?;
    let burst = item
        .metadata
        .get("burst")
        .and_then(Value::as_object)
        .ok_or(ExecutionPolicyError::MissingIdentity("burst"))?;
    let primary_size_bytes = native_burst
        .get("byte_length")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .ok_or(ExecutionPolicyError::MissingIdentity("burst_byte_length"))?;

    let stable_keys_are_closed = stable_asset_keys.len() == 2
        && stable_asset_keys.iter().all(Value::is_string)
        && stable_asset_keys[0] != stable_asset_keys[1]
        && stable_asset_keys
            .iter()
            .any(|value| value.as_str() == Some(item.item_id.as_str()));
    let native_identity_matches = source_item_id == expected_source_item_id
        && metadata_text(item, "scene_id") == Some(native_product_id)
        && valid_cmr_granule_concept_id(provider_product_id)
        && native.get("cmr_native_id").and_then(Value::as_str) == Some(native_product_id)
        && native.get("cmr_granule_concept_id").and_then(Value::as_str)
            == Some(provider_product_id)
        && native.get("raw_authority").is_some_and(Value::is_object)
        && native
            .get("preview_available")
            .is_some_and(Value::is_boolean);
    let collection_matches = collection.get("concept_id").and_then(Value::as_str)
        == Some("C2709161906-ASF")
        && collection.get("short_name").and_then(Value::as_str) == Some("SENTINEL-1_BURSTS")
        && collection.get("version").and_then(Value::as_str) == Some("1")
        && collection.get("provider_id").and_then(Value::as_str) == Some("ASF");
    let burst_identity_matches = matching_required_text(
        burst.get("full_burst_id").and_then(Value::as_str),
        native_burst.get("full_id").and_then(Value::as_str),
    ) && matching_positive_i64(
        burst.get("relative_burst_id").and_then(Value::as_i64),
        native_burst.get("relative_id").and_then(Value::as_i64),
    ) && matching_positive_i64(
        burst.get("absolute_burst_id").and_then(Value::as_i64),
        native_burst.get("absolute_id").and_then(Value::as_i64),
    ) && matching_non_negative_i64(
        burst.get("burst_index").and_then(Value::as_i64),
        native_burst.get("index").and_then(Value::as_i64),
    ) && matching_required_text(
        burst.get("subswath").and_then(Value::as_str),
        native_burst.get("subswath").and_then(Value::as_str),
    );
    let scope_matches = matching_required_text(
        metadata_text(item, "beam_mode"),
        native_scope.get("beam_mode").and_then(Value::as_str),
    ) && matching_required_text(
        metadata_text(item, "beam_swath"),
        native_burst.get("subswath").and_then(Value::as_str),
    ) && matching_required_text(
        metadata_text(item, "flight_direction"),
        native_scope.get("flight_direction").and_then(Value::as_str),
    ) && matching_required_text(
        metadata_text(item, "platform"),
        native_scope.get("platform").and_then(Value::as_str),
    ) && matching_required_text(
        metadata_text(item, "instrument"),
        native_scope.get("instrument").and_then(Value::as_str),
    ) && matching_optional_text(
        // ASF's Sentinel-1D burst records carry no LookDirection: both sides
        // then record none; one side alone is still a mismatch.
        metadata_text(item, "look_direction"),
        native_scope.get("look_direction").and_then(Value::as_str),
    ) && matching_positive_i64(
        item.metadata.get("path").and_then(Value::as_i64),
        native_scope.get("path").and_then(Value::as_i64),
    ) && native_scope.get("processing_level").and_then(Value::as_str)
        == Some("L1")
        && native_scope.get("processing_type").and_then(Value::as_str) == Some("BURST")
        && matches!(
            metadata_text(item, "platform"),
            Some("SENTINEL-1A" | "SENTINEL-1B" | "SENTINEL-1C" | "SENTINEL-1D")
        )
        && metadata_text(item, "instrument") == Some("C-SAR");
    if !stable_keys_are_closed
        || !native_identity_matches
        || !collection_matches
        || !burst_identity_matches
        || !scope_matches
    {
        return Err(ExecutionPolicyError::IdentityMismatch(
            "burst_parent_authority",
        ));
    }
    Ok(primary_size_bytes)
}

pub fn build_burst_frozen_asset_access(
    item: &SnapshotItem,
) -> Result<FrozenAssetAccess, ExecutionPolicyError> {
    item.validate().map_err(ExecutionPolicyError::Structural)?;
    let policy = item
        .execution_policy
        .as_ref()
        .ok_or(ExecutionPolicyError::MissingIdentity("execution_policy"))?;
    if policy.authority != AssetExecutionAuthority::ResolverAuthoritative
        || policy.policy_id != ASF_BURST_ASSET_EXECUTION_POLICY_ID
        || policy.collection_profile_id.as_deref() != Some(ASF_BURST_COLLECTION_PROFILE_ID)
    {
        return Err(ExecutionPolicyError::ResolverProfileMismatch);
    }
    if item.provider_id != ASF_BURST_PROVIDER_ID
        || metadata_text(item, "provider") != Some(ASF_BURST_PROVIDER_ID)
        || metadata_text(item, "dataset") != Some(ASF_BURST_COLLECTION_ID)
        || metadata_text(item, "product_family") != Some("BURST")
        || metadata_text(item, "processing_level") != Some("L1")
        || metadata_text(item, "identity_rule_id") != Some(ASF_BURST_COLLECTION_PROFILE_ID)
        || item.asset_access.is_some()
        || item.payload.get("burst_asset").and_then(Value::as_bool) != Some(true)
    {
        return Err(ExecutionPolicyError::IdentityMismatch("burst_item"));
    }

    let source_item_id = metadata_text(item, "source_item_id")
        .ok_or(ExecutionPolicyError::MissingIdentity("source_item_id"))?;
    let product_key = metadata_text(item, "product_key")
        .ok_or(ExecutionPolicyError::MissingIdentity("product_key"))?;
    let provider_product_key = metadata_text(item, "provider_product_key").ok_or(
        ExecutionPolicyError::MissingIdentity("provider_product_key"),
    )?;
    if source_item_id != product_key
        || source_item_id != provider_product_key
        || payload_text(item, "source_item_id") != Some(source_item_id)
    {
        return Err(ExecutionPolicyError::IdentityMismatch("source_item_id"));
    }
    let provider_product_id = metadata_text(item, "provider_product_id")
        .filter(|value| !value.trim().is_empty())
        .ok_or(ExecutionPolicyError::MissingIdentity("provider_product_id"))?;
    let native_product_id = metadata_text(item, "product_id")
        .filter(|value| !value.trim().is_empty())
        .ok_or(ExecutionPolicyError::MissingIdentity("product_id"))?;
    let parent_primary_size_bytes = validate_burst_parent_evidence(
        item,
        source_item_id,
        provider_product_id,
        native_product_id,
    )?;
    let role_name = metadata_text(item, "asset_role")
        .ok_or(ExecutionPolicyError::MissingIdentity("asset_role"))?;
    let role = role_from_evidence(role_name)?;
    let file_name = metadata_text(item, "asset_basename")
        .filter(|value| super::safe_basename(value) && !value.contains('%'))
        .ok_or(ExecutionPolicyError::InvalidFilename)?;
    let media_type = metadata_text(item, "media_type")
        .ok_or(ExecutionPolicyError::MissingIdentity("media_type"))?;
    let asset_policy = metadata_text(item, "burst_asset_policy")
        .ok_or(ExecutionPolicyError::MissingIdentity("burst_asset_policy"))?;
    if payload_text(item, "asset_role") != Some(role_name)
        || payload_text(item, "file_name") != Some(file_name)
        || payload_text(item, "media_type") != Some(media_type)
        || payload_text(item, "burst_asset_policy") != Some(asset_policy)
        || item.display_name != file_name
        || !matches!(
            (role.clone(), asset_policy),
            (AssetRole::Primary, "all" | "primary") | (AssetRole::Metadata, "all" | "metadata")
        )
    {
        return Err(ExecutionPolicyError::IdentityMismatch("asset_evidence"));
    }

    let expected_size_bytes = item.metadata.get("size_bytes").and_then(Value::as_u64);
    match role {
        AssetRole::Primary
            if media_type == "image/tiff"
                && file_name.ends_with(".tiff")
                && expected_size_bytes.is_some_and(|size| size > 0)
                && expected_size_bytes == Some(parent_primary_size_bytes)
                && item.payload.get("file_size_remote").and_then(Value::as_u64)
                    == expected_size_bytes => {}
        AssetRole::Metadata
            if media_type == "application/xml"
                && file_name.ends_with(".xml")
                && expected_size_bytes.is_none()
                && !item.payload.contains_key("file_size_remote") => {}
        _ => {
            return Err(invalid_access(
                "Burst role media or size evidence is invalid",
            ))
        }
    }

    let official_href = metadata_text(item, "official_href")
        .ok_or(ExecutionPolicyError::MissingIdentity("official_href"))?;
    if payload_text(item, "download_url") != Some(official_href) {
        return Err(ExecutionPolicyError::IdentityMismatch("official_href"));
    }
    let parsed = Url::parse(official_href).map_err(|_| invalid_access("Burst href is invalid"))?;
    let href_name = parsed
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .ok_or_else(|| invalid_access("Burst href filename is missing"))?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some(ASF_BURST_ASSET_HOST)
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path().contains('%')
        || href_name != file_name
    {
        return Err(invalid_access(
            "Burst href is not an approved durable asset locator",
        ));
    }

    let asset_key = format!("{native_product_id}:{file_name}");
    let expected_stable_key = stable_asset_key(source_item_id, &asset_key)
        .map_err(|_| ExecutionPolicyError::InvalidStableAssetKey)?;
    if item.item_id != expected_stable_key
        || metadata_text(item, "stable_asset_key") != Some(expected_stable_key.as_str())
    {
        return Err(ExecutionPolicyError::InvalidStableAssetKey);
    }

    let access = FrozenAssetAccess {
        reference: StableAssetReference {
            provider_id: ASF_BURST_PROVIDER_ID.to_owned(),
            collection_id: ASF_BURST_COLLECTION_ID.to_owned(),
            provider_product_id: provider_product_id.to_owned(),
            provider_product_key: source_item_id.to_owned(),
            canonical_product_key: metadata_text(item, "canonical_product_key").map(str::to_owned),
            asset_key,
            stable_asset_key: expected_stable_key,
        },
        descriptor: AssetAccessDescriptor {
            resolver_id: "earthdata_https".to_owned(),
            scheme: AssetAccessScheme::EarthdataHttps,
            stable_href: Some(official_href.to_owned()),
            requires_credentials: true,
            credential_profile: Some(EARTHDATA_BURST_CREDENTIAL_PROFILE.to_owned()),
            resolver_parameters: AssetResolverParameters {},
        },
        role,
        file_name: Some(file_name.to_owned()),
        expected_size_bytes,
        checksum_algorithm: None,
        checksum_value: None,
    };
    access
        .validate()
        .map_err(ExecutionPolicyError::InvalidAssetAccess)?;
    Ok(access)
}

pub(super) fn evaluate_burst_resolver_cutover_eligibility(
    item: &SnapshotItem,
    policy: &'static AssetExecutionPolicyDefinition,
) -> ResolverCutoverEligibility {
    if policy.policy_id != ASF_BURST_ASSET_EXECUTION_POLICY_ID
        || policy.collection_profile_id != ASF_BURST_COLLECTION_PROFILE_ID
        || policy.delivery_model != ExecutionDeliveryModel::Asf(AsfDeliveryModel::MultiAssetProduct)
        || policy.approved_product_families != ["BURST"]
        || policy.approved_processing_levels != ["L1"]
        || policy.approved_resolver_ids != ["earthdata_https"]
        || policy.approved_credential_profiles != [EARTHDATA_BURST_CREDENTIAL_PROFILE]
        || policy.approved_asset_roles != [AssetRole::Primary, AssetRole::Metadata]
        || policy.auth_refresh_policy_id != AuthRefreshPolicyId::EarthdataBurstSessionV1
    {
        return ResolverCutoverEligibility::Invalid(ExecutionPolicyError::ResolverProfileMismatch);
    }
    match build_burst_frozen_asset_access(item) {
        Ok(frozen_access) => {
            ResolverCutoverEligibility::Eligible(Box::new(EligibleResolverAsset {
                frozen_access,
                policy,
                artifact_validation_plan: None,
            }))
        }
        Err(error) => ResolverCutoverEligibility::Invalid(error),
    }
}

/// Sentinel-1 TOPS burst azimuth timing synchronization threshold in milliseconds.
/// Pairs with `|delta_t_burst| >= 5.0 ms` exhibit burst desynchronization and must
/// be flagged before interferometric processing (`PHY-SAR-005`).
pub const S1_TOPS_BURST_SYNC_THRESHOLD_MS: f64 = 5.0;
/// Sentinel-1 nodal orbital period (12 solar days / 175 revolutions ~= 5924.5714 s).
pub const S1_NODAL_ORBIT_PERIOD_S: f64 = (12.0 * 86_400.0) / 175.0;
/// Maximum temporal gap (in seconds) within one continuous Sentinel-1 orbital overpass
/// on the same relative orbit (well below one ~98.7 min revolution).
pub const S1_SAME_OVERPASS_GAP_S: f64 = 1_800.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BurstTimingSource {
    AzimuthAnxTime,
    UtcMinusAscendingNode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BurstTimingMetadata {
    pub scene_id: String,
    pub acquisition_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_orbit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subswath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_burst_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azimuth_anx_time_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_start_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascending_node_utc: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BurstSyncPairAssessment {
    pub reference_scene_id: String,
    pub secondary_scene_id: String,
    pub reference_date: String,
    pub secondary_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_orbit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subswath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_burst_id: Option<i64>,
    pub burst_start_delta_ms: f64,
    pub abs_delta_ms: f64,
    pub threshold_ms: f64,
    pub synchronized: bool,
    pub timing_source: BurstTimingSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

fn parse_utc_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y%m%dT%H%M%S%.fZ",
        "%Y%m%dT%H%M%SZ",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(DateTime::from_naive_utc_and_offset(naive, Utc));
        }
    }
    None
}

fn normalize_acquisition_date_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(dt) = parse_utc_timestamp(trimmed) {
        return Some(dt.format("%Y-%m-%d").to_string());
    }
    if let Some(prefix) = trimmed.get(..10) {
        if chrono::NaiveDate::parse_from_str(prefix, "%Y-%m-%d").is_ok() {
            return Some(prefix.to_owned());
        }
    }
    if let Some(prefix) = trimmed.get(..8) {
        if let Ok(date) = chrono::NaiveDate::parse_from_str(prefix, "%Y%m%d") {
            return Some(date.format("%Y-%m-%d").to_string());
        }
    }
    None
}

fn metadata_f64(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(num) => num.as_f64().filter(|v| v.is_finite()),
        Value::String(text) => text.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn metadata_u32(value: Option<&Value>) -> Option<u32> {
    match value? {
        Value::Number(num) => num.as_u64().and_then(|v| u32::try_from(v).ok()),
        Value::String(text) => text.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn metadata_i64(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(num) => num.as_i64(),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn extract_umm_additional_attribute<'a>(
    item: &'a SnapshotItem,
    attr_name: &str,
) -> Option<&'a str> {
    let attrs = item
        .metadata
        .get("native_metadata")
        .and_then(Value::as_object)
        .and_then(|native| native.get("raw_authority"))
        .and_then(Value::as_object)
        .and_then(|raw| raw.get("umm"))
        .and_then(Value::as_object)
        .and_then(|umm| umm.get("AdditionalAttributes"))
        .and_then(Value::as_array)
        .or_else(|| {
            item.metadata
                .get("umm")
                .and_then(Value::as_object)
                .and_then(|umm| umm.get("AdditionalAttributes"))
                .and_then(Value::as_array)
        })?;
    for entry in attrs {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(name) = obj.get("Name").and_then(Value::as_str) else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case(attr_name) {
            continue;
        }
        if let Some(val) = obj
            .get("Values")
            .and_then(Value::as_array)
            .and_then(|vals| vals.first())
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
    }
    None
}

/// Extracts TOPS burst timing metadata from a frozen ASF Burst / SAFE `SnapshotItem`.
///
/// Inspects explicit burst fields and CMR/UMM `AdditionalAttributes`
/// (`/native_metadata/raw_authority/umm/AdditionalAttributes`: `AZIMUTH_ANX_TIME`,
/// `AZIMUTH_TIME`, `ASC_NODE_TIME`, `BURST_ID_RELATIVE`, `SUBSWATH_NAME`, `PATH_NUMBER`).
pub fn extract_burst_timing_metadata(item: &SnapshotItem) -> Option<BurstTimingMetadata> {
    let burst_obj = item.metadata.get("burst").and_then(Value::as_object);
    let native_burst = item
        .metadata
        .get("native_metadata")
        .and_then(Value::as_object)
        .and_then(|native| native.get("burst"))
        .and_then(Value::as_object);
    let native_scope = item
        .metadata
        .get("native_metadata")
        .and_then(Value::as_object)
        .and_then(|native| native.get("scope"))
        .and_then(Value::as_object);

    let burst_start_utc = extract_umm_additional_attribute(item, "AZIMUTH_TIME")
        .or_else(|| metadata_text(item, "azimuth_time"))
        .or_else(|| {
            burst_obj
                .and_then(|b| b.get("azimuth_time").or_else(|| b.get("burst_start_utc")))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            native_burst
                .and_then(|b| b.get("azimuth_time").or_else(|| b.get("burst_start_utc")))
                .and_then(Value::as_str)
        })
        .or_else(|| metadata_text(item, "burst_start_utc"))
        .or_else(|| metadata_text(item, "sensing_start"))
        .or(item.acquisition_datetime.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let acquisition_date = burst_start_utc
        .as_deref()
        .and_then(normalize_acquisition_date_str)
        .or_else(|| {
            item.acquisition_datetime
                .as_deref()
                .and_then(normalize_acquisition_date_str)
        })
        .or_else(|| {
            metadata_text(item, "acquisition_date").and_then(normalize_acquisition_date_str)
        })?;

    let azimuth_anx_time_s = metadata_f64(item.metadata.get("azimuth_anx_time_s"))
        .or_else(|| metadata_f64(item.metadata.get("anx_time_s")))
        .or_else(|| metadata_f64(item.metadata.get("burst_anx_time_s")))
        .or_else(|| {
            burst_obj.and_then(|b| {
                metadata_f64(
                    b.get("azimuth_anx_time_s")
                        .or_else(|| b.get("anx_time_s"))
                        .or_else(|| b.get("burst_anx_time_s")),
                )
            })
        })
        .or_else(|| {
            native_burst.and_then(|b| {
                metadata_f64(
                    b.get("azimuth_anx_time_s")
                        .or_else(|| b.get("anx_time_s"))
                        .or_else(|| b.get("burst_anx_time_s")),
                )
            })
        })
        .or_else(|| {
            extract_umm_additional_attribute(item, "AZIMUTH_ANX_TIME")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| v.is_finite())
        });

    let ascending_node_utc = metadata_text(item, "ascending_node_utc")
        .or_else(|| metadata_text(item, "ascending_node_time"))
        .or_else(|| {
            burst_obj
                .and_then(|b| {
                    b.get("ascending_node_utc")
                        .or_else(|| b.get("ascending_node_time"))
                })
                .and_then(Value::as_str)
        })
        .or_else(|| {
            native_burst
                .and_then(|b| {
                    b.get("ascending_node_utc")
                        .or_else(|| b.get("ascending_node_time"))
                })
                .and_then(Value::as_str)
        })
        .or_else(|| extract_umm_additional_attribute(item, "ASC_NODE_TIME"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let relative_orbit = metadata_u32(item.metadata.get("relative_orbit"))
        .or_else(|| metadata_u32(item.metadata.get("path")))
        .or_else(|| native_scope.and_then(|s| metadata_u32(s.get("path"))))
        .or_else(|| {
            extract_umm_additional_attribute(item, "PATH_NUMBER")
                .and_then(|s| s.parse::<u32>().ok())
        });

    let subswath = burst_obj
        .and_then(|b| b.get("subswath"))
        .and_then(Value::as_str)
        .or_else(|| {
            native_burst
                .and_then(|b| b.get("subswath"))
                .and_then(Value::as_str)
        })
        .or_else(|| extract_umm_additional_attribute(item, "SUBSWATH_NAME"))
        .or_else(|| metadata_text(item, "beam_swath"))
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty());

    let relative_burst_id = burst_obj
        .and_then(|b| metadata_i64(b.get("relative_burst_id")))
        .or_else(|| native_burst.and_then(|b| metadata_i64(b.get("relative_id"))))
        .or_else(|| {
            extract_umm_additional_attribute(item, "BURST_ID_RELATIVE")
                .and_then(|s| s.parse::<i64>().ok())
        });

    let scene_id = metadata_text(item, "scene_id")
        .or_else(|| metadata_text(item, "product_id"))
        .unwrap_or(item.item_id.as_str())
        .trim()
        .to_owned();

    Some(BurstTimingMetadata {
        scene_id,
        acquisition_date,
        relative_orbit,
        subswath,
        relative_burst_id,
        azimuth_anx_time_s,
        burst_start_utc,
        ascending_node_utc,
    })
}

fn duration_seconds_exact(later: DateTime<Utc>, earlier: DateTime<Utc>) -> Option<f64> {
    let delta = later.signed_duration_since(earlier);
    if let Some(nanos) = delta.num_nanoseconds() {
        return Some((nanos as f64) * 1e-9);
    }
    delta
        .num_microseconds()
        .map(|micros| (micros as f64) * 1e-6)
}

fn derived_anx_seconds(meta: &BurstTimingMetadata) -> Option<(f64, BurstTimingSource)> {
    if let Some(anx) = meta.azimuth_anx_time_s {
        if anx.is_finite() {
            return Some((anx, BurstTimingSource::AzimuthAnxTime));
        }
        return None;
    }
    let start_utc = meta
        .burst_start_utc
        .as_deref()
        .and_then(parse_utc_timestamp)?;
    let anx_utc = meta
        .ascending_node_utc
        .as_deref()
        .and_then(parse_utc_timestamp)?;
    let anx_s = duration_seconds_exact(start_utc, anx_utc)?;
    if anx_s.is_finite() {
        Some((anx_s, BurstTimingSource::UtcMinusAscendingNode))
    } else {
        None
    }
}

/// Computes pair-level TOPS burst azimuth timing synchronization delta `delta_t_burst` (ms).
///
/// Evaluates only co-located bursts (`relative_burst_id` present and matching) with
/// authoritative ANX timing (`azimuth_anx_time_s`, or `azimuth_time - ascending_node_utc`
/// fallback), wrapping ANX differences around the Sentinel-1 nodal orbital period
/// (`~5924.57 s`) so equatorial bursts straddling ANX do not falsely explode. Returns
/// `None` when burst identity or authoritative ANX timing is unavailable.
pub fn compute_tops_burst_sync_delta(
    reference: &BurstTimingMetadata,
    secondary: &BurstTimingMetadata,
) -> Option<BurstSyncPairAssessment> {
    // Only co-located bursts with an explicit relative_burst_id are eligible for 5.0 ms TOPS sync.
    let (Some(ref_bid), Some(sec_bid)) = (reference.relative_burst_id, secondary.relative_burst_id)
    else {
        return None;
    };
    if ref_bid != sec_bid {
        return None;
    }
    // Fail closed if explicit ANX time was provided as NaN/Inf.
    if reference.azimuth_anx_time_s.is_some_and(|v| !v.is_finite())
        || secondary.azimuth_anx_time_s.is_some_and(|v| !v.is_finite())
    {
        return None;
    }
    let (Some((ref_anx, ref_src)), Some((sec_anx, sec_src))) = (
        derived_anx_seconds(reference),
        derived_anx_seconds(secondary),
    ) else {
        return None;
    };
    let timing_source = if ref_src == BurstTimingSource::AzimuthAnxTime
        && sec_src == BurstTimingSource::AzimuthAnxTime
    {
        BurstTimingSource::AzimuthAnxTime
    } else {
        BurstTimingSource::UtcMinusAscendingNode
    };

    // Wrap ANX difference around half a Sentinel-1 nodal orbital period (~5924.57 s)
    // so equatorial bursts straddling the Ascending Node Crossing evaluate accurately.
    let half_orbit = 0.5 * S1_NODAL_ORBIT_PERIOD_S;
    let raw_delta_s = sec_anx - ref_anx;
    let wrapped_delta_s =
        (raw_delta_s + half_orbit).rem_euclid(S1_NODAL_ORBIT_PERIOD_S) - half_orbit;
    let delta_ms = wrapped_delta_s * 1_000.0;

    if !delta_ms.is_finite() {
        return None;
    }
    let abs_delta_ms = delta_ms.abs();
    let threshold_ms = S1_TOPS_BURST_SYNC_THRESHOLD_MS;
    let synchronized = abs_delta_ms < threshold_ms;
    let warning = if synchronized {
        None
    } else {
        Some(format!(
            "TOPS burst synchronization warning for pair '{}..{}' ({} -> {}): |delta_t_burst| = {:.2} ms >= {:.1} ms",
            reference.scene_id,
            secondary.scene_id,
            reference.acquisition_date,
            secondary.acquisition_date,
            abs_delta_ms,
            threshold_ms
        ))
    };

    Some(BurstSyncPairAssessment {
        reference_scene_id: reference.scene_id.clone(),
        secondary_scene_id: secondary.scene_id.clone(),
        reference_date: reference.acquisition_date.clone(),
        secondary_date: secondary.acquisition_date.clone(),
        relative_orbit: reference.relative_orbit.or(secondary.relative_orbit),
        subswath: reference
            .subswath
            .clone()
            .or_else(|| secondary.subswath.clone()),
        relative_burst_id: Some(ref_bid),
        burst_start_delta_ms: delta_ms,
        abs_delta_ms,
        threshold_ms,
        synchronized,
        timing_source,
        warning,
    })
}

fn burst_entry_precedes(candidate: &BurstTimingMetadata, existing: &BurstTimingMetadata) -> bool {
    match (
        derived_anx_seconds(candidate).map(|(s, _)| s),
        derived_anx_seconds(existing).map(|(s, _)| s),
    ) {
        (Some(a), Some(b)) if (a - b).abs() > 1e-12 => return a < b,
        _ => {}
    }
    match (
        candidate
            .burst_start_utc
            .as_deref()
            .and_then(parse_utc_timestamp),
        existing
            .burst_start_utc
            .as_deref()
            .and_then(parse_utc_timestamp),
    ) {
        (Some(a), Some(b)) if a != b => return a < b,
        _ => {}
    }
    candidate.scene_id < existing.scene_id
}

/// Evaluates pair-level TOPS burst azimuth timing synchronization across a Sentinel-1 stack.
///
/// Groups co-located bursts by `(relative_orbit, subswath, relative_burst_id)`, clusters
/// acquisitions within `<= 1800 s` into one overpass (preventing UTC-midnight splitting),
/// and evaluates consecutive pairs plus reference-anchor pairs in bounded `O(N)` time so
/// both step shifts and cumulative timing drift are surfaced before download.
pub fn evaluate_burst_stack_sync(items: &[BurstTimingMetadata]) -> Vec<BurstSyncPairAssessment> {
    type GroupKey = (Option<u32>, Option<String>, i64);
    let mut grouped: BTreeMap<GroupKey, Vec<&BurstTimingMetadata>> = BTreeMap::new();

    for item in items {
        let Some(rel_burst_id) = item.relative_burst_id else {
            continue;
        };
        if normalize_acquisition_date_str(&item.acquisition_date).is_none() {
            continue;
        }
        let norm_sw = item
            .subswath
            .as_ref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let key: GroupKey = (item.relative_orbit, norm_sw, rel_burst_id);
        grouped.entry(key).or_default().push(item);
    }

    let mut assessments = Vec::new();
    for (_key, group_items) in grouped {
        // Cluster acquisitions by <= S1_SAME_OVERPASS_GAP_S when full UTC timestamps exist,
        // falling back to calendar date for date-only metadata.
        let mut with_ts: Vec<(DateTime<Utc>, &BurstTimingMetadata)> = Vec::new();
        let mut date_only: BTreeMap<String, &BurstTimingMetadata> = BTreeMap::new();
        for item in group_items {
            if let Some(ts) = item
                .burst_start_utc
                .as_deref()
                .and_then(parse_utc_timestamp)
            {
                with_ts.push((ts, item));
            } else if let Some(d) = normalize_acquisition_date_str(&item.acquisition_date) {
                date_only
                    .entry(d)
                    .and_modify(|existing| {
                        if burst_entry_precedes(item, existing) {
                            *existing = item;
                        }
                    })
                    .or_insert(item);
            }
        }
        with_ts.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.scene_id.cmp(&b.1.scene_id)));

        let mut pass_reps: Vec<(String, &BurstTimingMetadata)> = Vec::new();
        let mut pass_covered_dates: BTreeSet<String> = BTreeSet::new();
        let mut cur_pass_start: Option<DateTime<Utc>> = None;
        for (ts, item) in with_ts {
            let d_str = ts.format("%Y-%m-%d").to_string();
            let same_pass = cur_pass_start.is_some_and(|start| {
                duration_seconds_exact(ts, start).is_some_and(|dt| dt <= S1_SAME_OVERPASS_GAP_S)
            });
            if same_pass {
                pass_covered_dates.insert(d_str);
                if let Some((_, rep)) = pass_reps.last_mut() {
                    if burst_entry_precedes(item, rep) {
                        *rep = item;
                    }
                }
            } else {
                cur_pass_start = Some(ts);
                pass_covered_dates.insert(d_str.clone());
                pass_reps.push((d_str, item));
            }
        }
        for (d_str, item) in date_only {
            if !pass_covered_dates.contains(&d_str) {
                pass_reps.push((d_str, item));
            }
        }
        pass_reps.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.scene_id.cmp(&b.1.scene_id)));

        let ordered: Vec<&BurstTimingMetadata> =
            pass_reps.into_iter().map(|(_, item)| item).collect();
        if ordered.len() < 2 {
            continue;
        }
        let mut seen_pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
        for idx in 0..(ordered.len() - 1) {
            seen_pairs.insert((idx, idx + 1));
        }
        for idx in 2..ordered.len() {
            seen_pairs.insert((0, idx));
        }
        for (i, j) in seen_pairs {
            if let Some(assessment) = compute_tops_burst_sync_delta(ordered[i], ordered[j]) {
                assessments.push(assessment);
            }
        }
    }
    assessments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing_anx(scene_id: &str, date: &str, anx_s: f64) -> BurstTimingMetadata {
        BurstTimingMetadata {
            scene_id: scene_id.to_owned(),
            acquisition_date: date.to_owned(),
            relative_orbit: Some(115),
            subswath: Some("IW2".to_owned()),
            relative_burst_id: Some(245_102),
            azimuth_anx_time_s: Some(anx_s),
            burst_start_utc: None,
            ascending_node_utc: None,
        }
    }

    #[test]
    fn tops_burst_sync_delta_passes_below_5ms_and_warns_at_or_above_5ms() {
        let ref_meta = timing_anx("S1A_IW2_20250101", "2025-01-01", 1204.5000);
        let synced = timing_anx("S1A_IW2_20250113", "2025-01-13", 1204.5024);
        let pass_res = compute_tops_burst_sync_delta(&ref_meta, &synced).expect("sync assessment");
        assert!(pass_res.synchronized);
        assert!(pass_res.warning.is_none());
        assert!((pass_res.burst_start_delta_ms - 2.4).abs() < 1e-6);
        assert_eq!(pass_res.timing_source, BurstTimingSource::AzimuthAnxTime);

        let boundary = timing_anx("S1A_IW2_20250125", "2025-01-25", 1204.5050);
        let boundary_res =
            compute_tops_burst_sync_delta(&ref_meta, &boundary).expect("boundary assessment");
        assert!(!boundary_res.synchronized);
        assert!(boundary_res.warning.is_some());
        assert!((boundary_res.abs_delta_ms - 5.0).abs() < 1e-6);

        let desynced = timing_anx("S1A_IW2_20250206", "2025-02-06", 1204.4925);
        let fail_res =
            compute_tops_burst_sync_delta(&ref_meta, &desynced).expect("desync assessment");
        assert!(!fail_res.synchronized);
        assert!((fail_res.burst_start_delta_ms - (-7.5)).abs() < 1e-6);
        assert!(fail_res
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("7.50 ms >= 5.0 ms")));
    }

    #[test]
    fn tops_burst_sync_derives_from_utc_minus_anx_wraps_equator_and_omits_raw_utc() {
        let a = BurstTimingMetadata {
            scene_id: "S1A_20250101".to_owned(),
            acquisition_date: "2025-01-01".to_owned(),
            relative_orbit: Some(42),
            subswath: Some("IW1".to_owned()),
            relative_burst_id: Some(1001),
            azimuth_anx_time_s: None,
            burst_start_utc: Some("2025-01-01T06:12:45.100Z".to_owned()),
            ascending_node_utc: Some("2025-01-01T05:52:10.000Z".to_owned()),
        };
        let b = BurstTimingMetadata {
            scene_id: "S1A_20250113".to_owned(),
            acquisition_date: "2025-01-13".to_owned(),
            relative_orbit: Some(42),
            subswath: Some("IW1".to_owned()),
            relative_burst_id: Some(1001),
            azimuth_anx_time_s: None,
            burst_start_utc: Some("2025-01-13T06:12:45.1065Z".to_owned()),
            ascending_node_utc: Some("2025-01-13T05:52:10.000Z".to_owned()),
        };
        let res = compute_tops_burst_sync_delta(&a, &b).expect("utc minus anx");
        assert_eq!(res.timing_source, BurstTimingSource::UtcMinusAscendingNode);
        assert!(!res.synchronized);
        assert!((res.abs_delta_ms - 6.5).abs() < 1e-3);

        // Without authoritative ANX or ascending_node_utc, raw UTC modulo MUST NOT emit a fake delta.
        let mut a_utc = a.clone();
        let mut b_utc = b.clone();
        a_utc.ascending_node_utc = None;
        b_utc.ascending_node_utc = None;
        b_utc.burst_start_utc = Some("2025-01-13T06:12:45.550Z".to_owned());
        assert!(compute_tops_burst_sync_delta(&a_utc, &b_utc).is_none());

        // Full-scene SLC lacking relative_burst_id MUST NOT be evaluated with the 5 ms burst rule.
        let mut full_a = timing_anx("S1A_SLC_1", "2025-01-01", 395.3167);
        let mut full_b = timing_anx("S1A_SLC_2", "2025-01-13", 395.3250);
        full_a.relative_burst_id = None;
        full_b.relative_burst_id = None;
        assert!(compute_tops_burst_sync_delta(&full_a, &full_b).is_none());

        // Equatorial ANX wrap-around: 5924.570 s vs 0.001 s wraps to ~+2.43 ms (< 5 ms), not 5,924,569 ms.
        let eq_a = timing_anx("S1A_EQ_1", "2025-01-01", S1_NODAL_ORBIT_PERIOD_S - 0.0014);
        let eq_b = timing_anx("S1A_EQ_2", "2025-01-13", 0.0010);
        let eq_res = compute_tops_burst_sync_delta(&eq_a, &eq_b).expect("equatorial wrap");
        assert!(eq_res.synchronized);
        assert!((eq_res.burst_start_delta_ms - 2.4).abs() < 1e-3);

        // Midnight-straddling overpass (23:59:50Z and 00:00:15Z) clusters into 1 overpass -> 0 pairs.
        let mut m1 = timing_anx("S1A_MID_1", "2025-01-01", 1200.000);
        m1.burst_start_utc = Some("2025-01-01T23:59:50Z".to_owned());
        let mut m2 = timing_anx("S1A_MID_2", "2025-01-02", 1200.009);
        m2.burst_start_utc = Some("2025-01-02T00:00:15Z".to_owned());
        assert!(evaluate_burst_stack_sync(&[m1, m2]).is_empty());
    }

    #[test]
    fn evaluate_burst_stack_sync_catches_cumulative_drift_and_rejects_non_finite() {
        let mut bad_nan = timing_anx("S1A_NAN", "2025-01-01", f64::NAN);
        bad_nan.burst_start_utc = Some("2025-01-01T06:00:00Z".to_owned());
        let mut ok = timing_anx("S1A_OK", "2025-01-13", 1200.0);
        ok.burst_start_utc = Some("2025-01-13T06:00:00Z".to_owned());
        // Non-finite explicit ANX must fail closed even when burst_start_utc is populated.
        assert!(compute_tops_burst_sync_delta(&bad_nan, &ok).is_none());

        // Multi-byte UTF-8 date strings must never panic on byte-index slicing.
        assert!(normalize_acquisition_date_str("2025年01月01日").is_none());

        // Consecutive shifts are 3.0 ms each (< 5 ms), but anchor-to-epoch-2 drift is 6.0 ms (>= 5 ms).
        let stack = vec![
            timing_anx("S1A_D1", "2025-01-01", 1200.000),
            timing_anx("S1A_D2", "2025-01-13", 1200.003),
            timing_anx("S1A_D3", "2025-01-25", 1200.006),
        ];
        let assessments = evaluate_burst_stack_sync(&stack);
        assert_eq!(assessments.len(), 3);
        let warned: Vec<_> = assessments.iter().filter(|a| !a.synchronized).collect();
        assert_eq!(warned.len(), 1);
        assert_eq!(warned[0].reference_scene_id, "S1A_D1");
        assert_eq!(warned[0].secondary_scene_id, "S1A_D3");
        assert!((warned[0].abs_delta_ms - 6.0).abs() < 1e-6);
    }
}
