use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock, RwLock};

use insar_core::control_plane_overlay::{
    NisarOverlayProductType, NisarOverlayTier, NisarProductOverlayEntry, OverlayOperation,
};
use insar_core::{
    provider_product_key, stable_asset_key, AssetAccessScheme, AssetRole, FrozenAssetAccess,
    SnapshotItem,
};
use insar_provider::asf::nisar::{
    NISAR_MAX_ASSET_GRAPH_JSON_BYTES, NISAR_MAX_DEDUPLICATED_ASSETS, NISAR_MAX_FILE_NAME_BYTES,
    NISAR_MAX_LOCATOR_BYTES, NISAR_MAX_MEDIA_TYPE_BYTES, NISAR_MAX_NATIVE_ROLES,
    NISAR_MAX_NATIVE_ROLE_BYTES, NISAR_MAX_RAW_RESOURCE_ENTRIES,
};
use insar_provider::catalog::{
    nisar_granule_crid_matches, CollectionProfileRegistry,
    NisarRslcProductSpecificationProfileRegistry, NISAR_BAND, NISAR_COLLECTION_SHORT_NAME,
    NISAR_COLLECTION_VERSION, NISAR_FILENAME_RULE_ID, NISAR_FLIGHT_DIRECTIONS,
    NISAR_FRAME_COVERAGES, NISAR_FREQUENCY_A_POLARIZATIONS, NISAR_FREQUENCY_B_POLARIZATIONS,
    NISAR_IDENTITY_RULE_ID, NISAR_LOGICAL_DATASET, NISAR_LOOK_DIRECTIONS,
    NISAR_NATIVE_COLLECTION_ID, NISAR_P05023_CRID, NISAR_P05036_CRID,
    NISAR_PRODUCTION_CONFIGURATION, NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION,
    NISAR_PROFILE_ID, NISAR_PROVIDER_ID, NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID,
    NISAR_QUALITY_STATUS, NISAR_RANGE_BANDWIDTHS, NISAR_REQUIRED_PRODUCT_TYPE,
    NISAR_RESOLVER_POLICY_ID, NISAR_RESOLVER_POLICY_ID_V1, NISAR_RESOLVER_POLICY_ID_V2,
    NISAR_SCIENCE_LEVEL, NISAR_VALIDATED_COLLECTION_SHORT_NAME, NISAR_VALIDATED_LOGICAL_DATASET,
    NISAR_VALIDATED_NATIVE_COLLECTION_ID, NISAR_VALIDATED_PROFILE_ID,
    NISAR_VALIDATED_QUALITY_STATUS, NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
};
use reqwest::Url;
use serde_json::{Map, Value};

use super::{
    invalid, metadata_text, safe_basename, AssetExecutionPolicyDefinition, AuthRefreshPolicyId,
    EligibilityReason, EligibleResolverAsset, ExecutionDeliveryModel, ExecutionPolicyError,
    ResolverCutoverEligibility,
};
use crate::execution_policy_registry::{
    exact_nisar_primary_href_for_collection, valid_nisar_remote_subset_href,
};
use crate::{
    ArtifactValidationContext, ArtifactValidatorRegistry, NisarRslcValidationContext,
    NISAR_RSLC_STRUCTURE_VALIDATOR_BINDING, NISAR_RSLC_STRUCTURE_VALIDATOR_V2_BINDING,
    NISAR_SUBSET_V2_DELIVERY_KIND,
};

pub(super) static ASF_NISAR_COMPLETE_HDF5_POLICY_V1: AssetExecutionPolicyDefinition =
    AssetExecutionPolicyDefinition {
        policy_id: NISAR_RESOLVER_POLICY_ID_V1,
        collection_profile_id: NISAR_PROFILE_ID,
        delivery_model: ExecutionDeliveryModel::NisarArchiveFirst,
        approved_product_families: &[NISAR_COLLECTION_SHORT_NAME],
        approved_processing_levels: &[NISAR_REQUIRED_PRODUCT_TYPE],
        approved_resolver_ids: &["earthdata_https"],
        approved_credential_profiles: &["earthdata-default"],
        approved_asset_roles: &[AssetRole::Primary],
        auth_refresh_policy_id: AuthRefreshPolicyId::EarthdataStandardV1,
        artifact_validator_binding: Some(NISAR_RSLC_STRUCTURE_VALIDATOR_BINDING),
    };

pub(super) static ASF_NISAR_COMPLETE_HDF5_POLICY_V2: AssetExecutionPolicyDefinition =
    AssetExecutionPolicyDefinition {
        policy_id: NISAR_RESOLVER_POLICY_ID_V2,
        collection_profile_id: NISAR_PROFILE_ID,
        delivery_model: ExecutionDeliveryModel::NisarArchiveFirst,
        approved_product_families: &[
            NISAR_COLLECTION_SHORT_NAME,
            NISAR_VALIDATED_COLLECTION_SHORT_NAME,
        ],
        approved_processing_levels: &[NISAR_REQUIRED_PRODUCT_TYPE],
        approved_resolver_ids: &["earthdata_https"],
        approved_credential_profiles: &["earthdata-default"],
        approved_asset_roles: &[AssetRole::Primary],
        auth_refresh_policy_id: AuthRefreshPolicyId::EarthdataStandardV1,
        artifact_validator_binding: Some(NISAR_RSLC_STRUCTURE_VALIDATOR_V2_BINDING),
    };

pub(super) static ASF_NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_V2: AssetExecutionPolicyDefinition =
    AssetExecutionPolicyDefinition {
        policy_id: NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID,
        collection_profile_id: NISAR_PROFILE_ID,
        delivery_model: ExecutionDeliveryModel::NisarRemoteSubset,
        approved_product_families: &[NISAR_COLLECTION_SHORT_NAME],
        approved_processing_levels: &[NISAR_REQUIRED_PRODUCT_TYPE],
        approved_resolver_ids: &["earthdata_https"],
        approved_credential_profiles: &["earthdata-default"],
        approved_asset_roles: &[AssetRole::Primary],
        auth_refresh_policy_id: AuthRefreshPolicyId::EarthdataStandardV1,
        artifact_validator_binding: None,
    };

pub(super) static ASF_NISAR_VALIDATED_REMOTE_SUBSET_POLICY_V2: AssetExecutionPolicyDefinition =
    AssetExecutionPolicyDefinition {
        policy_id: NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
        collection_profile_id: NISAR_VALIDATED_PROFILE_ID,
        delivery_model: ExecutionDeliveryModel::NisarRemoteSubset,
        approved_product_families: &[NISAR_VALIDATED_COLLECTION_SHORT_NAME],
        approved_processing_levels: &[NISAR_REQUIRED_PRODUCT_TYPE],
        approved_resolver_ids: &["earthdata_https"],
        approved_credential_profiles: &["earthdata-default"],
        approved_asset_roles: &[AssetRole::Primary],
        auth_refresh_policy_id: AuthRefreshPolicyId::EarthdataStandardV1,
        artifact_validator_binding: None,
    };

/// Overlay-registered NISAR RSLC remote subset V2 collection metadata.
/// Network route validation (`valid_nisar_route` / `valid_nisar_remote_subset_href`)
/// remains strictly hardcoded in Rust and cannot be widened by an overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NisarOverlayCollectionPolicy {
    pub collection_concept_id: String,
    pub short_name: String,
    pub quality_status: String,
    pub profile_id: String,
    pub crid: Option<String>,
    pub product_specification_version: Option<String>,
    pub dataset: String,
}

fn active_nisar_overlay_policies_slot(
) -> &'static RwLock<Arc<HashMap<String, NisarOverlayCollectionPolicy>>> {
    static ACTIVE: OnceLock<RwLock<Arc<HashMap<String, NisarOverlayCollectionPolicy>>>> =
        OnceLock::new();
    ACTIVE.get_or_init(|| RwLock::new(Arc::new(HashMap::new())))
}

/// Stage the active overlay collection policy index from verified overlay
/// entries (`RSLC` with `supports_client_subset_v2 == true`) without mutating
/// the global slot. Call [`commit_nisar_overlay_policies`] after persistence.
pub fn stage_nisar_overlay_policies(
    entries: &[NisarProductOverlayEntry],
) -> (Arc<HashMap<String, NisarOverlayCollectionPolicy>>, usize) {
    let mut next = HashMap::new();
    for entry in entries {
        if entry.product_type != NisarOverlayProductType::Rslc
            || !entry.supports_client_subset_v2
            || entry.operation != OverlayOperation::Upsert
        {
            continue;
        }
        let Some(collection_id) = entry.collection_concept_id.as_deref() else {
            continue;
        };
        let (quality_status, default_profile, default_dataset) = match entry.tier {
            NisarOverlayTier::Validated => (
                NISAR_VALIDATED_QUALITY_STATUS,
                NISAR_VALIDATED_PROFILE_ID,
                NISAR_VALIDATED_LOGICAL_DATASET,
            ),
            NisarOverlayTier::Provisional => (
                NISAR_QUALITY_STATUS,
                NISAR_PROFILE_ID,
                NISAR_LOGICAL_DATASET,
            ),
            NisarOverlayTier::AgencyStandard => continue,
        };
        let profile_id = entry
            .profile_id
            .clone()
            .unwrap_or_else(|| default_profile.to_owned());
        let dataset = if collection_id == NISAR_VALIDATED_NATIVE_COLLECTION_ID
            || (entry.tier == NisarOverlayTier::Validated
                && entry.profile_id.as_deref() == Some(NISAR_VALIDATED_PROFILE_ID))
        {
            NISAR_VALIDATED_LOGICAL_DATASET.to_owned()
        } else if collection_id == NISAR_NATIVE_COLLECTION_ID
            || (entry.tier == NisarOverlayTier::Provisional
                && entry.profile_id.as_deref() == Some(NISAR_PROFILE_ID))
        {
            NISAR_LOGICAL_DATASET.to_owned()
        } else if let Some(pid) = entry.profile_id.as_deref() {
            format!("sar.{}", pid.strip_prefix("asf.").unwrap_or(pid))
        } else {
            default_dataset.to_owned()
        };
        next.insert(
            collection_id.to_owned(),
            NisarOverlayCollectionPolicy {
                collection_concept_id: collection_id.to_owned(),
                short_name: entry.short_name.clone(),
                quality_status: quality_status.to_owned(),
                profile_id,
                crid: entry.crid.clone(),
                product_specification_version: entry.product_specification_version.clone(),
                dataset,
            },
        );
    }
    let count = next.len();
    (Arc::new(next), count)
}

/// Infallibly swap a pre-staged overlay policy snapshot into the active slot.
pub fn commit_nisar_overlay_policies(snapshot: Arc<HashMap<String, NisarOverlayCollectionPolicy>>) {
    let mut guard = match active_nisar_overlay_policies_slot().write() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    *guard = snapshot;
}

/// Replace the active overlay collection policy index from verified overlay
/// entries (`RSLC` with `supports_client_subset_v2 == true`).
pub fn apply_nisar_overlay_policies(entries: &[NisarProductOverlayEntry]) -> usize {
    let (snapshot, count) = stage_nisar_overlay_policies(entries);
    commit_nisar_overlay_policies(snapshot);
    count
}

/// Clear all overlay-registered NISAR collection policies.
pub fn reset_nisar_overlay_policies() {
    let mut guard = match active_nisar_overlay_policies_slot().write() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    *guard = Arc::new(HashMap::new());
}

/// Return `true` when an overlay-registered NISAR RSLC policy matches `profile_id`.
pub(super) fn has_active_nisar_overlay_profile(profile_id: &str) -> bool {
    let guard = match active_nisar_overlay_policies_slot().read() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    guard.values().any(|p| p.profile_id == profile_id)
}

/// Look up an overlay-registered NISAR RSLC collection policy by CMR concept ID.
pub fn resolve_nisar_overlay_policy(collection_id: &str) -> Option<NisarOverlayCollectionPolicy> {
    let guard = match active_nisar_overlay_policies_slot().read() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    guard.get(collection_id).cloned()
}

/// Evaluate V2 remote-subset eligibility for a NISAR collection registered via
/// a verified control-plane overlay. Keeps the hardcoded ASF HTTPS host and S3
/// bucket boundaries immutable.
pub fn evaluate_nisar_overlay_remote_subset_eligibility(
    item: &SnapshotItem,
) -> Option<ResolverCutoverEligibility> {
    let collection_id = metadata_text(item, "native_collection_id")?;
    let overlay_policy = resolve_nisar_overlay_policy(collection_id)?;
    if item.provider_id != NISAR_PROVIDER_ID {
        return Some(ResolverCutoverEligibility::Ineligible(
            EligibilityReason::Provider,
        ));
    }
    if metadata_text(item, "delivery_kind") != Some(NISAR_SUBSET_V2_DELIVERY_KIND) {
        return Some(ResolverCutoverEligibility::Ineligible(
            EligibilityReason::DeliveryModel,
        ));
    }
    if metadata_text(item, "dataset") != Some(overlay_policy.dataset.as_str())
        || metadata_text(item, "logical_dataset") != Some(overlay_policy.dataset.as_str())
    {
        return Some(ResolverCutoverEligibility::Ineligible(
            EligibilityReason::Dataset,
        ));
    }
    if metadata_text(item, "collection_profile_id") != Some(overlay_policy.profile_id.as_str()) {
        return Some(ResolverCutoverEligibility::Ineligible(
            EligibilityReason::CollectionProfile,
        ));
    }
    let Some(resolved_release) = metadata_text(item, "crid").and_then(|crid| {
        NisarRslcProductSpecificationProfileRegistry.resolve_v2_release(
            crid,
            metadata_text(item, "product_specification_version"),
            NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION,
        )
    }) else {
        return Some(ResolverCutoverEligibility::Ineligible(
            EligibilityReason::ProductType,
        ));
    };
    if !nisar_granule_crid_matches(&item.display_name, &resolved_release.crid) {
        return Some(ResolverCutoverEligibility::Ineligible(
            EligibilityReason::ProductType,
        ));
    }
    if metadata_text(item, "product_family") != Some(overlay_policy.short_name.as_str())
        || metadata_text(item, "processing_level") != Some(NISAR_REQUIRED_PRODUCT_TYPE)
        || metadata_text(item, "quality_status") != Some(overlay_policy.quality_status.as_str())
        || !["frequency_a_polarization", "frequency_b_polarization"]
            .into_iter()
            .any(|key| metadata_text(item, key).is_some_and(|value| !value.is_empty()))
    {
        return Some(ResolverCutoverEligibility::Ineligible(
            EligibilityReason::ProductType,
        ));
    }
    let Some(access) = item.asset_access.as_ref() else {
        return Some(invalid(ExecutionPolicyError::MissingAssetAccess));
    };
    if let Err(reason) = access.validate() {
        return Some(invalid(ExecutionPolicyError::InvalidAssetAccess(reason)));
    }
    let static_policy = if overlay_policy.quality_status == NISAR_VALIDATED_QUALITY_STATUS {
        &ASF_NISAR_VALIDATED_REMOTE_SUBSET_POLICY_V2
    } else {
        &ASF_NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_V2
    };
    if !static_policy.approved_asset_roles.contains(&access.role)
        || access.descriptor.scheme != AssetAccessScheme::EarthdataHttps
        || !static_policy
            .approved_resolver_ids
            .contains(&access.descriptor.resolver_id.as_str())
        || !access.descriptor.requires_credentials
        || !access
            .descriptor
            .credential_profile
            .as_deref()
            .is_some_and(|value| static_policy.approved_credential_profiles.contains(&value))
    {
        return Some(ResolverCutoverEligibility::Ineligible(
            EligibilityReason::AssetRole,
        ));
    }
    let Some(file_name) = access.file_name.as_deref() else {
        return Some(invalid(ExecutionPolicyError::InvalidFilename));
    };
    if !safe_basename(file_name)
        || file_name != format!("{}.h5", item.display_name)
        || file_name.len() > NISAR_MAX_FILE_NAME_BYTES
        || access.expected_size_bytes.is_none_or(|size| size == 0)
    {
        return Some(invalid(ExecutionPolicyError::InvalidAssetAccess(
            "safe HDF5 file name and positive source size are required".to_owned(),
        )));
    }
    let Some(stable_href) = access.descriptor.stable_href.as_deref() else {
        return Some(invalid(ExecutionPolicyError::InvalidAssetAccess(
            "stable href is required".to_owned(),
        )));
    };
    if !valid_nisar_remote_subset_href(stable_href, file_name) {
        return Some(invalid(ExecutionPolicyError::InvalidAssetAccess(
            "stable href is not an approved ASF NISAR product route".to_owned(),
        )));
    }
    let reference = &access.reference;
    let Some(provider_product_id) = metadata_text(item, "provider_product_id")
        .filter(|value| safe_basename(value) && value.len() <= 512)
    else {
        return Some(invalid(ExecutionPolicyError::MissingIdentity(
            "provider_product_id",
        )));
    };
    let expected_product_key =
        match provider_product_key(NISAR_PROVIDER_ID, collection_id, provider_product_id) {
            Ok(value) => value,
            Err(_) => return Some(invalid(ExecutionPolicyError::InvalidStableAssetKey)),
        };
    if metadata_text(item, "provider_product_key") != Some(expected_product_key.as_str())
        || reference.provider_id != NISAR_PROVIDER_ID
        || reference.collection_id != collection_id
        || reference.provider_product_id != provider_product_id
        || reference.provider_product_key != expected_product_key
        || item.item_id != reference.provider_product_key
        || reference.canonical_product_key.is_some()
    {
        return Some(invalid(ExecutionPolicyError::IdentityMismatch(
            "stable_reference",
        )));
    }
    let expected_stable_key =
        match stable_asset_key(&reference.provider_product_key, &reference.asset_key) {
            Ok(value) => value,
            Err(_) => return Some(invalid(ExecutionPolicyError::InvalidStableAssetKey)),
        };
    if reference.stable_asset_key != expected_stable_key {
        return Some(invalid(ExecutionPolicyError::InvalidStableAssetKey));
    }
    Some(ResolverCutoverEligibility::Eligible(Box::new(
        EligibleResolverAsset {
            frozen_access: access.clone(),
            policy: static_policy,
            artifact_validation_plan: None,
        },
    )))
}

pub(super) fn evaluate_nisar_remote_subset_resolver_eligibility(
    item: &SnapshotItem,
    policy: &'static AssetExecutionPolicyDefinition,
) -> ResolverCutoverEligibility {
    let (
        expected_policy_id,
        expected_profile_id,
        expected_dataset,
        expected_collection_id,
        expected_product_family,
        expected_quality_status,
        disallowed_known_crid,
    ) = match policy.policy_id {
        NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID => (
            NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID,
            NISAR_PROFILE_ID,
            NISAR_LOGICAL_DATASET,
            NISAR_NATIVE_COLLECTION_ID,
            NISAR_COLLECTION_SHORT_NAME,
            NISAR_QUALITY_STATUS,
            NISAR_P05036_CRID,
        ),
        NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID => (
            NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
            NISAR_VALIDATED_PROFILE_ID,
            NISAR_VALIDATED_LOGICAL_DATASET,
            NISAR_VALIDATED_NATIVE_COLLECTION_ID,
            NISAR_VALIDATED_COLLECTION_SHORT_NAME,
            NISAR_VALIDATED_QUALITY_STATUS,
            NISAR_P05023_CRID,
        ),
        _ => return invalid(ExecutionPolicyError::ResolverProfileMismatch),
    };
    if policy.policy_id != expected_policy_id
        || policy.collection_profile_id != expected_profile_id
        || policy.delivery_model != ExecutionDeliveryModel::NisarRemoteSubset
        || policy.auth_refresh_policy_id != AuthRefreshPolicyId::EarthdataStandardV1
    {
        return invalid(ExecutionPolicyError::ResolverProfileMismatch);
    }
    if item.provider_id != NISAR_PROVIDER_ID {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::Provider);
    }
    if metadata_text(item, "delivery_kind") != Some(NISAR_SUBSET_V2_DELIVERY_KIND) {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::DeliveryModel);
    }
    if metadata_text(item, "dataset") != Some(expected_dataset)
        || metadata_text(item, "logical_dataset") != Some(expected_dataset)
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::Dataset);
    }
    if metadata_text(item, "native_collection_id") != Some(expected_collection_id)
        || metadata_text(item, "collection_profile_id") != Some(expected_profile_id)
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::CollectionProfile);
    }
    let Some(resolved_release) = metadata_text(item, "crid").and_then(|crid| {
        NisarRslcProductSpecificationProfileRegistry.resolve_v2_release(
            crid,
            metadata_text(item, "product_specification_version"),
            NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION,
        )
    }) else {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::ProductType);
    };
    if resolved_release.crid == disallowed_known_crid
        || !nisar_granule_crid_matches(&item.display_name, &resolved_release.crid)
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::ProductType);
    }
    if metadata_text(item, "product_family") != Some(expected_product_family)
        || metadata_text(item, "processing_level") != Some(NISAR_REQUIRED_PRODUCT_TYPE)
        || metadata_text(item, "quality_status") != Some(expected_quality_status)
        || !["frequency_a_polarization", "frequency_b_polarization"]
            .into_iter()
            .any(|key| metadata_text(item, key).is_some_and(|value| !value.is_empty()))
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::ProductType);
    }
    let Some(access) = item.asset_access.as_ref() else {
        return invalid(ExecutionPolicyError::MissingAssetAccess);
    };
    if let Err(reason) = access.validate() {
        return invalid(ExecutionPolicyError::InvalidAssetAccess(reason));
    }
    if !policy.approved_asset_roles.contains(&access.role)
        || access.descriptor.scheme != AssetAccessScheme::EarthdataHttps
        || !policy
            .approved_resolver_ids
            .contains(&access.descriptor.resolver_id.as_str())
        || !access.descriptor.requires_credentials
        || !access
            .descriptor
            .credential_profile
            .as_deref()
            .is_some_and(|value| policy.approved_credential_profiles.contains(&value))
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::AssetRole);
    }
    let Some(file_name) = access.file_name.as_deref() else {
        return invalid(ExecutionPolicyError::InvalidFilename);
    };
    if !safe_basename(file_name)
        || file_name != format!("{}.h5", item.display_name)
        || file_name.len() > NISAR_MAX_FILE_NAME_BYTES
        || access.expected_size_bytes.is_none_or(|size| size == 0)
    {
        return invalid(ExecutionPolicyError::InvalidAssetAccess(
            "safe HDF5 file name and positive source size are required".to_owned(),
        ));
    }
    match (
        access.checksum_algorithm.as_deref(),
        access.checksum_value.as_deref(),
    ) {
        (None, None) => {}
        (Some(algorithm), Some(value))
            if valid_nisar_checksum(Some(algorithm), Some(value), false) => {}
        _ => {
            return invalid(ExecutionPolicyError::InvalidAssetAccess(
                "optional checksum must be a canonical algorithm/value pair".to_owned(),
            ))
        }
    }
    let Some(stable_href) = access.descriptor.stable_href.as_deref() else {
        return invalid(ExecutionPolicyError::InvalidAssetAccess(
            "stable href is required".to_owned(),
        ));
    };
    if !valid_nisar_remote_subset_href(stable_href, file_name) {
        return invalid(ExecutionPolicyError::InvalidAssetAccess(
            "stable href is not an approved ASF NISAR product route".to_owned(),
        ));
    }
    let reference = &access.reference;
    let Some(provider_product_id) = metadata_text(item, "provider_product_id")
        .filter(|value| safe_basename(value) && value.len() <= 512)
    else {
        return invalid(ExecutionPolicyError::MissingIdentity("provider_product_id"));
    };
    let expected_product_key = match provider_product_key(
        NISAR_PROVIDER_ID,
        expected_collection_id,
        provider_product_id,
    ) {
        Ok(value) => value,
        Err(_) => return invalid(ExecutionPolicyError::InvalidStableAssetKey),
    };
    if metadata_text(item, "provider_product_key") != Some(expected_product_key.as_str())
        || reference.provider_id != NISAR_PROVIDER_ID
        || reference.collection_id != expected_collection_id
        || reference.provider_product_id != provider_product_id
        || reference.provider_product_key != expected_product_key
        || item.item_id != reference.provider_product_key
        || reference.canonical_product_key.is_some()
    {
        return invalid(ExecutionPolicyError::IdentityMismatch("stable_reference"));
    }
    let expected_stable_key =
        match stable_asset_key(&reference.provider_product_key, &reference.asset_key) {
            Ok(value) => value,
            Err(_) => return invalid(ExecutionPolicyError::InvalidStableAssetKey),
        };
    if reference.stable_asset_key != expected_stable_key {
        return invalid(ExecutionPolicyError::InvalidStableAssetKey);
    }
    ResolverCutoverEligibility::Eligible(Box::new(EligibleResolverAsset {
        frozen_access: access.clone(),
        policy,
        artifact_validation_plan: None,
    }))
}

pub(super) fn evaluate_nisar_resolver_cutover_eligibility(
    item: &SnapshotItem,
    policy: &'static AssetExecutionPolicyDefinition,
    artifact_validators: &ArtifactValidatorRegistry,
) -> ResolverCutoverEligibility {
    let Some(profile) = CollectionProfileRegistry.get(NISAR_PROFILE_ID) else {
        return invalid(ExecutionPolicyError::ResolverProfileMismatch);
    };
    let is_v1 = policy.policy_id == NISAR_RESOLVER_POLICY_ID_V1;
    let is_v2 = policy.policy_id == NISAR_RESOLVER_POLICY_ID_V2;
    if (!is_v1 && !is_v2)
        || policy.collection_profile_id != NISAR_PROFILE_ID
        || policy.delivery_model != ExecutionDeliveryModel::NisarArchiveFirst
        || policy.auth_refresh_policy_id != AuthRefreshPolicyId::EarthdataStandardV1
        || profile.provider_id != NISAR_PROVIDER_ID
        || profile.native_collection_id != NISAR_NATIVE_COLLECTION_ID
        || profile.resolver_policy_id != NISAR_RESOLVER_POLICY_ID
    {
        return invalid(ExecutionPolicyError::ResolverProfileMismatch);
    }
    if item.provider_id != NISAR_PROVIDER_ID {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::Provider);
    }
    if metadata_text(item, "delivery_model") != Some("archive_first") {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::DeliveryModel);
    }
    let item_dataset = metadata_text(item, "logical_dataset");
    let item_collection = metadata_text(item, "native_collection_id");
    let item_profile = metadata_text(item, "collection_profile_id");
    let is_validated = is_v2
        && metadata_text(item, "dataset") == Some(NISAR_VALIDATED_LOGICAL_DATASET)
        && item_dataset == Some(NISAR_VALIDATED_LOGICAL_DATASET)
        && item_collection == Some(NISAR_VALIDATED_NATIVE_COLLECTION_ID)
        && item_profile == Some(NISAR_VALIDATED_PROFILE_ID)
        && metadata_text(item, "product_family") == Some(NISAR_VALIDATED_COLLECTION_SHORT_NAME)
        && metadata_text(item, "quality_status") == Some(NISAR_VALIDATED_QUALITY_STATUS);
    let active_overlay_spec = if is_validated {
        None
    } else {
        match (item_dataset, item_collection) {
            (Some(ds), Some(cid))
                if ds != NISAR_LOGICAL_DATASET || cid != NISAR_NATIVE_COLLECTION_ID =>
            {
                insar_provider::asf::nisar_catalog::resolve_active_nisar_rslc_route(
                    ds,
                    NISAR_PROVIDER_ID,
                    cid,
                )
            }
            _ => None,
        }
    };
    let (
        expected_dataset,
        expected_collection_id,
        expected_profile_id,
        expected_short_name,
        expected_version,
        expected_quality_status,
    ) = if let Some(ref spec) = active_overlay_spec {
        if item_profile != Some(spec.profile_id.as_str()) {
            return ResolverCutoverEligibility::Ineligible(EligibilityReason::CollectionProfile);
        }
        (
            spec.logical_dataset.as_str(),
            spec.native_collection_id.as_str(),
            spec.profile_id.as_str(),
            spec.short_name.as_str(),
            spec.collection_version.as_str(),
            spec.quality_status.as_str(),
        )
    } else if is_validated {
        (
            NISAR_VALIDATED_LOGICAL_DATASET,
            NISAR_VALIDATED_NATIVE_COLLECTION_ID,
            NISAR_VALIDATED_PROFILE_ID,
            NISAR_VALIDATED_COLLECTION_SHORT_NAME,
            NISAR_COLLECTION_VERSION,
            NISAR_VALIDATED_QUALITY_STATUS,
        )
    } else {
        (
            NISAR_LOGICAL_DATASET,
            NISAR_NATIVE_COLLECTION_ID,
            NISAR_PROFILE_ID,
            NISAR_COLLECTION_SHORT_NAME,
            NISAR_COLLECTION_VERSION,
            NISAR_QUALITY_STATUS,
        )
    };
    if metadata_text(item, "dataset") != Some(expected_dataset)
        || metadata_text(item, "logical_dataset") != Some(expected_dataset)
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::Dataset);
    }
    if metadata_text(item, "native_collection_id") != Some(expected_collection_id) {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::NativeCollection);
    }
    if metadata_text(item, "collection_profile_id") != Some(expected_profile_id) {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::CollectionProfile);
    }
    if metadata_text(item, "identity_rule_id") != Some(NISAR_IDENTITY_RULE_ID)
        || metadata_text(item, "filename_rule_id") != Some(NISAR_FILENAME_RULE_ID)
        || metadata_text(item, "resolver_policy_id") != Some(policy.policy_id)
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::IdentityRule);
    }
    if metadata_text(item, "product_family") != Some(expected_short_name) {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::ProductFamily);
    }
    if metadata_text(item, "processing_level") != Some(NISAR_REQUIRED_PRODUCT_TYPE) {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::ProcessingLevel);
    }
    if metadata_text(item, "quality_status") != Some(expected_quality_status) {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::ProductType);
    }

    let properties = match item.metadata.get("properties").and_then(Value::as_object) {
        Some(properties) => properties,
        None => {
            return invalid(ExecutionPolicyError::Structural(
                "NISAR properties missing".to_owned(),
            ))
        }
    };
    let expected_identity = ExpectedNisarArchiveIdentity {
        logical_dataset: expected_dataset,
        collection_concept_id: expected_collection_id,
        collection_short_name: expected_short_name,
        collection_version: expected_version,
        collection_profile_id: expected_profile_id,
        quality_status: expected_quality_status,
    };
    if !valid_nisar_scope(item, properties, policy.policy_id, expected_identity) {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::ProductType);
    }

    let Some(access) = item.asset_access.as_ref() else {
        return invalid(ExecutionPolicyError::MissingAssetAccess);
    };
    if let Err(reason) = access.validate() {
        return invalid(ExecutionPolicyError::InvalidAssetAccess(reason));
    }
    if !policy.approved_asset_roles.contains(&access.role) {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::AssetRole);
    }
    if access.descriptor.scheme != AssetAccessScheme::EarthdataHttps
        || !policy
            .approved_resolver_ids
            .contains(&access.descriptor.resolver_id.as_str())
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::ResolverId);
    }
    if !access.descriptor.requires_credentials
        || !access
            .descriptor
            .credential_profile
            .as_deref()
            .is_some_and(|value| policy.approved_credential_profiles.contains(&value))
    {
        return ResolverCutoverEligibility::Ineligible(EligibilityReason::CredentialProfile);
    }
    let Some(file_name) = access.file_name.as_deref() else {
        return invalid(ExecutionPolicyError::InvalidFilename);
    };
    if !safe_basename(file_name)
        || file_name != format!("{}.h5", item.display_name)
        || file_name.len() > NISAR_MAX_FILE_NAME_BYTES
    {
        return invalid(ExecutionPolicyError::InvalidFilename);
    }
    if access.expected_size_bytes.is_none_or(|size| size == 0)
        || !valid_nisar_checksum(
            access.checksum_algorithm.as_deref(),
            access.checksum_value.as_deref(),
            false,
        )
    {
        return invalid(ExecutionPolicyError::InvalidAssetAccess(
            "positive size and canonical checksum are required".to_owned(),
        ));
    }
    let Some(stable_href) = access.descriptor.stable_href.as_deref() else {
        return invalid(ExecutionPolicyError::InvalidAssetAccess(
            "stable href is required".to_owned(),
        ));
    };
    if !exact_nisar_primary_href_for_collection(stable_href, expected_short_name, Some(file_name)) {
        return invalid(ExecutionPolicyError::InvalidAssetAccess(
            "stable href is not an official NISAR product route".to_owned(),
        ));
    }

    let reference = &access.reference;
    let Some(provider_product_id) =
        metadata_text(item, "provider_product_id").filter(|value| valid_nisar_concept_id(value))
    else {
        return invalid(ExecutionPolicyError::MissingIdentity("provider_product_id"));
    };
    let expected_product_key = match provider_product_key(
        NISAR_PROVIDER_ID,
        expected_collection_id,
        provider_product_id,
    ) {
        Ok(value) => value,
        Err(_) => return invalid(ExecutionPolicyError::InvalidStableAssetKey),
    };
    if metadata_text(item, "provider_product_key") != Some(expected_product_key.as_str())
        || reference.provider_id != NISAR_PROVIDER_ID
        || reference.collection_id != expected_collection_id
        || reference.provider_product_id != provider_product_id
        || reference.provider_product_key != expected_product_key
        || item.item_id != reference.provider_product_key
        || reference.canonical_product_key.is_some()
    {
        return invalid(ExecutionPolicyError::IdentityMismatch("stable_reference"));
    }
    let expected_stable_key =
        match stable_asset_key(&reference.provider_product_key, &reference.asset_key) {
            Ok(value) => value,
            Err(_) => return invalid(ExecutionPolicyError::InvalidStableAssetKey),
        };
    if reference.stable_asset_key != expected_stable_key {
        return invalid(ExecutionPolicyError::InvalidStableAssetKey);
    }
    if !nisar_frozen_graph_matches(
        item,
        properties,
        access,
        provider_product_id,
        &expected_product_key,
        file_name,
    ) {
        return invalid(ExecutionPolicyError::IdentityMismatch("metadata_graph"));
    }

    let Some(binding) = policy.artifact_validator_binding() else {
        return invalid(ExecutionPolicyError::ArtifactValidationUnavailable);
    };
    let frequency_a = properties
        .get("frequency_a_polarization")
        .and_then(Value::as_str);
    let frequency_b = properties
        .get("frequency_b_polarization")
        .and_then(Value::as_str);
    let context = match if is_v2 {
        NisarRslcValidationContext::from_frozen_product_profile(
            item.display_name.clone(),
            frequency_a,
            frequency_b,
            properties.get("crid").and_then(Value::as_str).unwrap_or(""),
            properties
                .get("product_specification_version")
                .and_then(Value::as_str)
                .unwrap_or(""),
            properties
                .get("product_specification_profile_registry_version")
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(0),
        )
    } else {
        NisarRslcValidationContext::from_frozen_metadata(
            item.display_name.clone(),
            frequency_a,
            frequency_b,
        )
    } {
        Ok(context) => ArtifactValidationContext::from(context),
        Err(_) => return invalid(ExecutionPolicyError::ArtifactValidationUnavailable),
    };
    let artifact_validation_plan = match artifact_validators.resolve(binding, context) {
        Ok(plan) => plan,
        Err(_) => return invalid(ExecutionPolicyError::ArtifactValidationUnavailable),
    };

    ResolverCutoverEligibility::Eligible(Box::new(EligibleResolverAsset {
        frozen_access: access.clone(),
        policy,
        artifact_validation_plan: Some(artifact_validation_plan),
    }))
}

struct ExpectedNisarArchiveIdentity<'a> {
    logical_dataset: &'a str,
    collection_concept_id: &'a str,
    collection_short_name: &'a str,
    collection_version: &'a str,
    collection_profile_id: &'a str,
    quality_status: &'a str,
}

fn valid_nisar_scope(
    item: &SnapshotItem,
    properties: &Map<String, Value>,
    policy_id: &str,
    expected: ExpectedNisarArchiveIdentity<'_>,
) -> bool {
    let property_text = |key| properties.get(key).and_then(Value::as_str);
    let disallowed_known_crid = if expected.collection_concept_id == NISAR_NATIVE_COLLECTION_ID {
        Some(NISAR_P05036_CRID)
    } else if expected.collection_concept_id == NISAR_VALIDATED_NATIVE_COLLECTION_ID {
        Some(NISAR_P05023_CRID)
    } else {
        None
    };
    let identity_matches = property_text("provider_product_key") == Some(item.item_id.as_str())
        && property_text("provider_product_id") == metadata_text(item, "provider_product_id")
        && property_text("cmr_granule_concept_id") == metadata_text(item, "provider_product_id")
        && property_text("producer_granule_id") == Some(item.display_name.as_str())
        && property_text("logical_dataset") == Some(expected.logical_dataset)
        && property_text("collection_concept_id") == Some(expected.collection_concept_id)
        && property_text("collection_short_name") == Some(expected.collection_short_name)
        && property_text("collection_version") == Some(expected.collection_version)
        && property_text("collection_profile_id") == Some(expected.collection_profile_id)
        && property_text("identity_rule_id") == Some(NISAR_IDENTITY_RULE_ID)
        && property_text("filename_rule_id") == Some(NISAR_FILENAME_RULE_ID)
        && property_text("resolver_policy_id") == Some(policy_id);
    let scope_matches = property_text("processing_level") == Some(NISAR_REQUIRED_PRODUCT_TYPE)
        && property_text("science_level") == Some(NISAR_SCIENCE_LEVEL)
        && property_text("quality_status") == Some(expected.quality_status)
        && property_text("production_configuration") == Some(NISAR_PRODUCTION_CONFIGURATION)
        && property_text("band") == Some(NISAR_BAND)
        && property_text("frame_coverage")
            .is_some_and(|value| NISAR_FRAME_COVERAGES.contains(&value))
        && property_text("flight_direction")
            .is_some_and(|value| NISAR_FLIGHT_DIRECTIONS.contains(&value))
        && property_text("look_direction")
            .is_some_and(|value| NISAR_LOOK_DIRECTIONS.contains(&value))
        && property_text("range_bandwidth")
            .is_some_and(|value| NISAR_RANGE_BANDWIDTHS.contains(&value))
        && properties
            .get("joint_observation")
            .is_some_and(Value::is_boolean)
        && properties.get("full_product").and_then(Value::as_bool) == Some(true);
    let frame = properties.get("frame").and_then(Value::as_u64);
    let track = properties.get("track").and_then(Value::as_u64);
    let relative_orbit = properties.get("relative_orbit").and_then(Value::as_u64);
    let orbit_matches = frame.is_some_and(|value| value > 0)
        && track.is_some_and(|value| value > 0)
        && relative_orbit == track;
    let frequency_a = property_text("frequency_a_polarization");
    let frequency_b = property_text("frequency_b_polarization");
    let frequencies_match = (frequency_a.is_some() || frequency_b.is_some())
        && (!properties.contains_key("frequency_a_polarization") || frequency_a.is_some())
        && (!properties.contains_key("frequency_b_polarization") || frequency_b.is_some())
        && frequency_a.is_none_or(|value| NISAR_FREQUENCY_A_POLARIZATIONS.contains(&value))
        && frequency_b.is_none_or(|value| NISAR_FREQUENCY_B_POLARIZATIONS.contains(&value));
    let product_specification_profile_matches = policy_id == NISAR_RESOLVER_POLICY_ID_V1
        || (policy_id == NISAR_RESOLVER_POLICY_ID_V2
            && property_text("crid")
                .zip(
                    properties
                        .get("product_specification_profile_registry_version")
                        .and_then(Value::as_u64)
                        .and_then(|value| u32::try_from(value).ok()),
                )
                .and_then(|(crid, registry_version)| {
                    NisarRslcProductSpecificationProfileRegistry.resolve_v2_release(
                        crid,
                        property_text("product_specification_version"),
                        registry_version,
                    )
                })
                .is_some_and(|profile| {
                    disallowed_known_crid != Some(profile.crid.as_str())
                        && property_text("product_specification_version")
                            == Some(profile.product_specification_version.as_str())
                        && profile.resolver_policy_id == policy_id
                        && nisar_granule_crid_matches(&item.display_name, &profile.crid)
                }));
    identity_matches
        && scope_matches
        && orbit_matches
        && frequencies_match
        && product_specification_profile_matches
}

fn nisar_frozen_graph_matches(
    item: &SnapshotItem,
    properties: &Map<String, Value>,
    access: &FrozenAssetAccess,
    provider_product_id: &str,
    expected_product_key: &str,
    expected_file_name: &str,
) -> bool {
    if properties.get("primary_asset_key").and_then(Value::as_str)
        != Some(access.reference.asset_key.as_str())
        || properties
            .get("provider_product_key")
            .and_then(Value::as_str)
            != Some(expected_product_key)
        || properties
            .get("provider_product_id")
            .and_then(Value::as_str)
            != Some(provider_product_id)
    {
        return false;
    }
    let Some(assets) = item.metadata.get("assets").and_then(Value::as_array) else {
        return false;
    };
    if assets.is_empty()
        || assets.len() > NISAR_MAX_DEDUPLICATED_ASSETS
        || serde_json::to_vec(assets)
            .map_or(true, |value| value.len() > NISAR_MAX_ASSET_GRAPH_JSON_BYTES)
    {
        return false;
    }

    let mut asset_keys = BTreeSet::new();
    let mut stable_keys = BTreeSet::new();
    let mut previous_sort_key: Option<(u8, String, String, String)> = None;
    let mut represented_resources = 0usize;
    let mut primary_count = 0usize;
    let mut preview_count = 0usize;
    let mut browse_count = 0usize;
    let mut thumbnail_count = 0usize;
    let mut primary_matches = false;
    for value in assets {
        let Some(asset) = value.as_object().filter(|asset| {
            exact_keys(
                asset,
                &[
                    "asset_key",
                    "stable_asset_key",
                    "role",
                    "native_roles",
                    "file_name",
                    "media_type",
                    "size_bytes",
                    "checksum",
                    "routes",
                    "native_evidence",
                ],
            )
        }) else {
            return false;
        };
        let (Some(asset_key), Some(stable_key), Some(role), Some(file_name), Some(media_type)) = (
            bounded_text(asset.get("asset_key"), NISAR_MAX_FILE_NAME_BYTES),
            bounded_text(asset.get("stable_asset_key"), 2_048),
            asset.get("role").and_then(Value::as_str),
            bounded_text(asset.get("file_name"), NISAR_MAX_FILE_NAME_BYTES),
            bounded_text(asset.get("media_type"), NISAR_MAX_MEDIA_TYPE_BYTES),
        ) else {
            return false;
        };
        let Some(role_rank) = role_rank(role) else {
            return false;
        };
        if !safe_basename(file_name)
            || !valid_media_type(media_type)
            || forbidden_scope_text(asset_key)
            || forbidden_scope_text(file_name)
            || forbidden_scope_text(media_type)
            || !asset_keys.insert(asset_key.to_owned())
            || !stable_keys.insert(stable_key.to_owned())
            || stable_asset_key(expected_product_key, asset_key)
                .ok()
                .as_deref()
                != Some(stable_key)
        {
            return false;
        }
        let sort_key = (
            role_rank,
            file_name.to_owned(),
            media_type.to_owned(),
            stable_key.to_owned(),
        );
        if previous_sort_key
            .as_ref()
            .is_some_and(|previous| previous > &sort_key)
        {
            return false;
        }
        previous_sort_key = Some(sort_key);

        let Some(native_roles) = string_array(asset.get("native_roles")) else {
            return false;
        };
        let Some(evidence) = asset.get("native_evidence").and_then(Value::as_object) else {
            return false;
        };
        let Some(parsed_evidence) = parse_native_evidence(evidence, file_name, &native_roles)
        else {
            return false;
        };
        represented_resources += usize::from(parsed_evidence.archive_name.is_some());

        let size = match asset.get("size_bytes") {
            Some(Value::Null) => None,
            Some(value) => value.as_u64().filter(|value| *value > 0),
            None => return false,
        };
        if !asset.get("size_bytes").is_some_and(Value::is_null) && size.is_none() {
            return false;
        }
        let checksum = match asset.get("checksum") {
            Some(Value::Null) => None,
            Some(value) => match parse_checksum(value) {
                Some(value) => Some(value),
                None => return false,
            },
            None => return false,
        };
        if size.is_some() != checksum.is_some() {
            return false;
        }
        let Some(routes) = asset.get("routes").and_then(Value::as_array) else {
            return false;
        };
        represented_resources += routes.len();
        let mut seen_routes = BTreeSet::new();
        let mut https_routes = Vec::new();
        for route in routes {
            let Some(route) = route
                .as_object()
                .filter(|value| exact_keys(value, &["scheme", "locator"]))
            else {
                return false;
            };
            let (Some(scheme), Some(locator)) = (
                route.get("scheme").and_then(Value::as_str),
                bounded_text(route.get("locator"), NISAR_MAX_LOCATOR_BYTES),
            ) else {
                return false;
            };
            if !valid_nisar_route(scheme, locator, file_name)
                || !seen_routes.insert((scheme, locator))
            {
                return false;
            }
            if scheme == "https" {
                https_routes.push(locator);
            }
        }

        match role {
            "primary" => {
                primary_count += 1;
                if !valid_primary_evidence(&parsed_evidence, file_name)
                    || media_type != "application/x-hdf5"
                    || file_name != expected_file_name
                    || size != access.expected_size_bytes
                    || checksum.is_none_or(|(algorithm, value)| {
                        canonical_checksum_algorithm(algorithm)
                            != access.checksum_algorithm.as_deref()
                            || Some(value) != access.checksum_value.as_deref()
                    })
                    || https_routes.as_slice()
                        != [access.descriptor.stable_href.as_deref().unwrap_or_default()]
                {
                    return false;
                }
                primary_matches = asset_key == access.reference.asset_key
                    && stable_key == access.reference.stable_asset_key;
            }
            "preview" | "browse" => {
                if role == "preview" {
                    preview_count += 1;
                } else {
                    browse_count += 1;
                }
                if !valid_image_evidence(&parsed_evidence, file_name, false)
                    || !media_type.starts_with("image/")
                    || https_routes.len() != 1
                {
                    return false;
                }
            }
            "thumbnail" => {
                thumbnail_count += 1;
                if !valid_image_evidence(&parsed_evidence, file_name, true)
                    || !media_type.starts_with("image/")
                    || https_routes.len() != 1
                {
                    return false;
                }
            }
            "metadata" | "auxiliary" => {
                if parsed_evidence.product_match
                    || parsed_evidence
                        .url_types
                        .iter()
                        .any(|value| *value == "GET DATA" || *value == "GET DATA VIA DIRECT ACCESS")
                    || (file_name.to_ascii_lowercase().ends_with(".h5") && role != "auxiliary")
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
    primary_count == 1
        && primary_matches
        && thumbnail_count <= 1
        && represented_resources <= NISAR_MAX_RAW_RESOURCE_ENTRIES
        && properties.get("preview_available").and_then(Value::as_bool)
            == Some(preview_count > 0 || browse_count > 0)
}

struct ParsedEvidence<'a> {
    archive_name: Option<&'a str>,
    product_match: bool,
    url_types: Vec<&'a str>,
    url_subtypes: Vec<&'a str>,
    formats: Vec<&'a str>,
}

fn parse_native_evidence<'a>(
    evidence: &'a Map<String, Value>,
    file_name: &str,
    native_roles: &[&'a str],
) -> Option<ParsedEvidence<'a>> {
    if !exact_keys(
        evidence,
        &[
            "archive_name",
            "product_match",
            "url_types",
            "url_subtypes",
            "formats",
        ],
    ) {
        return None;
    }
    let archive_name = match evidence.get("archive_name")? {
        Value::Null => None,
        value => Some(bounded_text(Some(value), NISAR_MAX_FILE_NAME_BYTES)?),
    };
    if archive_name.is_some_and(|value| value != file_name) {
        return None;
    }
    let product_match = evidence.get("product_match")?.as_bool()?;
    let url_types = string_array(evidence.get("url_types"))?;
    let url_subtypes = string_array(evidence.get("url_subtypes"))?;
    let formats = string_array(evidence.get("formats"))?;
    let mut allowed_roles = BTreeSet::new();
    allowed_roles.extend(url_types.iter().copied());
    allowed_roles.extend(url_subtypes.iter().copied());
    let archive_roles = formats
        .iter()
        .map(|format| format!("ARCHIVE:{format}"))
        .collect::<Vec<_>>();
    if archive_name.is_some() {
        allowed_roles.extend(archive_roles.iter().map(String::as_str));
    }
    if native_roles.is_empty()
        || native_roles
            .iter()
            .any(|role| !allowed_roles.contains(role))
        || (archive_name.is_some()
            && archive_roles
                .iter()
                .any(|role| !native_roles.contains(&role.as_str())))
        || (archive_name.is_none() && native_roles.iter().any(|role| role.starts_with("ARCHIVE:")))
    {
        return None;
    }
    let evidence_text = native_roles
        .iter()
        .chain(url_types.iter())
        .chain(url_subtypes.iter())
        .copied()
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_uppercase();
    if ["S-BAND", "S_BAND", "BHOONIDHI", "PRIVATE"]
        .iter()
        .any(|value| evidence_text.contains(value))
    {
        return None;
    }
    Some(ParsedEvidence {
        archive_name,
        product_match,
        url_types,
        url_subtypes,
        formats,
    })
}

fn valid_primary_evidence(evidence: &ParsedEvidence<'_>, file_name: &str) -> bool {
    let data_roles = ["GET DATA", "GET DATA VIA DIRECT ACCESS"];
    evidence.archive_name == Some(file_name)
        && evidence.product_match
        && evidence.formats.as_slice() == ["HDF5"]
        && evidence.url_subtypes.is_empty()
        && !evidence.url_types.is_empty()
        && evidence
            .url_types
            .iter()
            .all(|value| data_roles.contains(value))
}

fn valid_image_evidence(evidence: &ParsedEvidence<'_>, file_name: &str, thumbnail: bool) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let image_format = (lower.ends_with(".png") && evidence.formats.as_slice() == ["PNG"])
        || ((lower.ends_with(".jpg") || lower.ends_with(".jpeg"))
            && matches!(evidence.formats.as_slice(), ["JPEG"] | ["JPG"]));
    !evidence.product_match
        && evidence.url_types.as_slice() == ["GET RELATED VISUALIZATION"]
        && evidence.url_subtypes.is_empty()
        && image_format
        && lower.contains("thumbnail") == thumbnail
}

fn parse_checksum(value: &Value) -> Option<(&str, &str)> {
    let checksum = value.as_object()?;
    if !exact_keys(checksum, &["algorithm", "value"]) {
        return None;
    }
    let algorithm = checksum.get("algorithm")?.as_str()?;
    let value = checksum.get("value")?.as_str()?;
    valid_nisar_checksum(Some(algorithm), Some(value), true).then_some((algorithm, value))
}

fn valid_nisar_checksum(
    algorithm: Option<&str>,
    value: Option<&str>,
    allow_source_sha_spelling: bool,
) -> bool {
    let (Some(algorithm), Some(value)) = (algorithm, value) else {
        return false;
    };
    let expected = match algorithm {
        "MD5" => 32,
        "SHA256" => 64,
        "SHA-256" if allow_source_sha_spelling => 64,
        _ => return false,
    };
    value.len() == expected
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn canonical_checksum_algorithm(value: &str) -> Option<&str> {
    match value {
        "MD5" => Some("MD5"),
        "SHA256" | "SHA-256" => Some("SHA256"),
        _ => None,
    }
}

fn valid_nisar_concept_id(value: &str) -> bool {
    value
        .strip_prefix('G')
        .and_then(|value| value.strip_suffix("-ASF"))
        .is_some_and(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
}

fn valid_nisar_route(scheme: &str, locator: &str, file_name: &str) -> bool {
    let Ok(parsed) = Url::parse(locator) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let common_safe = locator.len() <= NISAR_MAX_LOCATOR_BYTES
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && !parsed.path().to_ascii_lowercase().contains("/private/")
        && parsed
            .path_segments()
            .and_then(Iterator::last)
            .is_some_and(|value| value == file_name);
    common_safe
        && match scheme {
            "https" => {
                parsed.scheme() == "https"
                    && host == "nisar.asf.earthdatacloud.nasa.gov"
                    && parsed.port_or_known_default() == Some(443)
            }
            "s3" => {
                parsed.scheme() == "s3"
                    && matches!(
                        host,
                        "sds-n-cumulus-prod-nisar-products" | "sds-n-cumulus-prod-nisar-browse"
                    )
                    && parsed.port().is_none()
            }
            _ => false,
        }
}

fn bounded_text(value: Option<&Value>, maximum: usize) -> Option<&str> {
    value.and_then(Value::as_str).filter(|value| {
        !value.is_empty()
            && *value == value.trim()
            && value.len() <= maximum
            && !value.chars().any(char::is_control)
    })
}

fn string_array(value: Option<&Value>) -> Option<Vec<&str>> {
    let values = value?.as_array()?;
    if values.len() > NISAR_MAX_NATIVE_ROLES {
        return None;
    }
    let parsed = values
        .iter()
        .map(|value| bounded_text(Some(value), NISAR_MAX_NATIVE_ROLE_BYTES))
        .collect::<Option<Vec<_>>>()?;
    (parsed.iter().collect::<BTreeSet<_>>().len() == parsed.len()).then_some(parsed)
}

fn valid_media_type(value: &str) -> bool {
    value.split_once('/').is_some_and(|(kind, subtype)| {
        !kind.is_empty()
            && !subtype.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b';')
    })
}

fn role_rank(role: &str) -> Option<u8> {
    match role {
        "primary" => Some(0),
        "preview" => Some(1),
        "browse" => Some(2),
        "thumbnail" => Some(3),
        "metadata" => Some(4),
        "auxiliary" => Some(5),
        _ => None,
    }
}

fn forbidden_scope_text(value: &str) -> bool {
    let value = value.to_ascii_uppercase();
    ["S-BAND", "S_BAND", "BHOONIDHI", "PRIVATE"]
        .iter()
        .any(|forbidden| value.contains(forbidden))
}

fn exact_keys(map: &Map<String, Value>, expected: &[&str]) -> bool {
    map.len() == expected.len() && expected.iter().all(|key| map.contains_key(*key))
}

#[cfg(test)]
mod tests {
    use insar_core::{
        provider_product_key, stable_asset_key, AssetAccessDescriptor, AssetAccessScheme,
        AssetExecutionAuthority, AssetExecutionPolicy, AssetResolverParameters, AssetRole,
        FrozenAssetAccess, SnapshotItem, StableAssetReference,
    };
    use insar_provider::catalog::{
        NISAR_COLLECTION_VERSION, NISAR_FILENAME_RULE_ID, NISAR_IDENTITY_RULE_ID,
        NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION, NISAR_PROVIDER_ID,
        NISAR_QUALITY_STATUS, NISAR_RESOLVER_POLICY_ID_V2, NISAR_VALIDATED_COLLECTION_SHORT_NAME,
        NISAR_VALIDATED_LOGICAL_DATASET, NISAR_VALIDATED_NATIVE_COLLECTION_ID,
        NISAR_VALIDATED_PROFILE_ID, NISAR_VALIDATED_QUALITY_STATUS,
        NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
    };
    use serde_json::{Map, Value};

    use crate::execution_policy::{
        evaluate_resolver_cutover_eligibility, AsfCollectionProfileRegistry,
        AssetExecutionPolicyRegistry, ResolverCutoverEligibility,
    };
    use crate::NISAR_SUBSET_V2_DELIVERY_KIND;

    #[test]
    fn remote_subset_v2_eligibility_accepts_future_crid_and_spec_without_whitelist() {
        let granule = "NISAR_L1_PR_RSLC_001_001_A_001_4005_QPDH_A_20260101T000000_20260101T000010_P05099_F_N_J_001";
        let file_name = format!("{granule}.h5");
        let href = format!("https://nisar.asf.earthdatacloud.nasa.gov/NISAR/{file_name}");
        let product_key = provider_product_key(
            NISAR_PROVIDER_ID,
            NISAR_VALIDATED_NATIVE_COLLECTION_ID,
            granule,
        )
        .unwrap();
        let stable_key = stable_asset_key(&product_key, "data").unwrap();
        let item = SnapshotItem {
            provider_id: NISAR_PROVIDER_ID.to_owned(),
            item_id: product_key.clone(),
            display_name: granule.to_owned(),
            acquisition_datetime: None,
            footprint_geojson: None,
            payload: Map::new(),
            execution_policy: Some(AssetExecutionPolicy {
                authority: AssetExecutionAuthority::ResolverAuthoritative,
                policy_id: NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID.to_owned(),
                collection_profile_id: Some(NISAR_VALIDATED_PROFILE_ID.to_owned()),
            }),
            asset_access: Some(FrozenAssetAccess {
                reference: StableAssetReference {
                    provider_id: NISAR_PROVIDER_ID.to_owned(),
                    collection_id: NISAR_VALIDATED_NATIVE_COLLECTION_ID.to_owned(),
                    provider_product_id: granule.to_owned(),
                    provider_product_key: product_key.clone(),
                    canonical_product_key: None,
                    asset_key: "data".to_owned(),
                    stable_asset_key: stable_key,
                },
                descriptor: AssetAccessDescriptor {
                    resolver_id: "earthdata_https".to_owned(),
                    scheme: AssetAccessScheme::EarthdataHttps,
                    stable_href: Some(href),
                    requires_credentials: true,
                    credential_profile: Some("earthdata-default".to_owned()),
                    resolver_parameters: AssetResolverParameters {},
                },
                role: AssetRole::Primary,
                file_name: Some(file_name),
                expected_size_bytes: Some(26_000_000_000),
                checksum_algorithm: None,
                checksum_value: None,
            }),
            metadata: Map::from_iter([
                (
                    "delivery_kind".to_owned(),
                    Value::String(NISAR_SUBSET_V2_DELIVERY_KIND.to_owned()),
                ),
                (
                    "dataset".to_owned(),
                    Value::String(NISAR_VALIDATED_LOGICAL_DATASET.to_owned()),
                ),
                (
                    "logical_dataset".to_owned(),
                    Value::String(NISAR_VALIDATED_LOGICAL_DATASET.to_owned()),
                ),
                (
                    "native_collection_id".to_owned(),
                    Value::String(NISAR_VALIDATED_NATIVE_COLLECTION_ID.to_owned()),
                ),
                (
                    "collection_profile_id".to_owned(),
                    Value::String(NISAR_VALIDATED_PROFILE_ID.to_owned()),
                ),
                (
                    "product_family".to_owned(),
                    Value::String(NISAR_VALIDATED_COLLECTION_SHORT_NAME.to_owned()),
                ),
                (
                    "processing_level".to_owned(),
                    Value::String("RSLC".to_owned()),
                ),
                (
                    "quality_status".to_owned(),
                    Value::String(NISAR_VALIDATED_QUALITY_STATUS.to_owned()),
                ),
                ("crid".to_owned(), Value::String("P05099".to_owned())),
                (
                    "product_specification_version".to_owned(),
                    Value::String("1.7.0".to_owned()),
                ),
                (
                    "frequency_a_polarization".to_owned(),
                    Value::String("HH+HV".to_owned()),
                ),
                (
                    "provider_product_id".to_owned(),
                    Value::String(granule.to_owned()),
                ),
                (
                    "provider_product_key".to_owned(),
                    Value::String(product_key),
                ),
            ]),
        };

        let result = evaluate_resolver_cutover_eligibility(
            &item,
            &AsfCollectionProfileRegistry,
            &AssetExecutionPolicyRegistry,
        );
        assert!(
            matches!(result, ResolverCutoverEligibility::Eligible(_)),
            "expected P05099 / 1.7.0 remote subset eligibility, got {result:?}"
        );
    }

    #[test]
    fn complete_hdf5_v2_eligibility_accepts_validated_p05036_and_rejects_cross_tier() {
        let granule = "NISAR_L1_PR_RSLC_037_141_A_017_4005_DHDH_A_20261208T231455_20261208T231530_P05036_N_F_J_001";
        let file_name = format!("{granule}.h5");
        let href = format!(
            "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/{NISAR_VALIDATED_COLLECTION_SHORT_NAME}/{granule}/{file_name}"
        );
        let product_id = "G4448747907-ASF";
        let product_key = provider_product_key(
            NISAR_PROVIDER_ID,
            NISAR_VALIDATED_NATIVE_COLLECTION_ID,
            product_id,
        )
        .unwrap();
        let asset_key = "science-rslc-hdf5";
        let stable_key = stable_asset_key(&product_key, asset_key).unwrap();
        let checksum_value = "3576a7e6fad19f69d1c14e2132660d7c";

        let make_item = |crid: &str, spec: &str, quality: &str| {
            let props = Map::from_iter([
                (
                    "provider_product_key".to_owned(),
                    Value::String(product_key.clone()),
                ),
                (
                    "provider_product_id".to_owned(),
                    Value::String(product_id.to_owned()),
                ),
                (
                    "cmr_granule_concept_id".to_owned(),
                    Value::String(product_id.to_owned()),
                ),
                (
                    "producer_granule_id".to_owned(),
                    Value::String(granule.to_owned()),
                ),
                (
                    "logical_dataset".to_owned(),
                    Value::String(NISAR_VALIDATED_LOGICAL_DATASET.to_owned()),
                ),
                (
                    "collection_concept_id".to_owned(),
                    Value::String(NISAR_VALIDATED_NATIVE_COLLECTION_ID.to_owned()),
                ),
                (
                    "collection_short_name".to_owned(),
                    Value::String(NISAR_VALIDATED_COLLECTION_SHORT_NAME.to_owned()),
                ),
                (
                    "collection_version".to_owned(),
                    Value::String(NISAR_COLLECTION_VERSION.to_owned()),
                ),
                (
                    "collection_profile_id".to_owned(),
                    Value::String(NISAR_VALIDATED_PROFILE_ID.to_owned()),
                ),
                (
                    "identity_rule_id".to_owned(),
                    Value::String(NISAR_IDENTITY_RULE_ID.to_owned()),
                ),
                (
                    "filename_rule_id".to_owned(),
                    Value::String(NISAR_FILENAME_RULE_ID.to_owned()),
                ),
                (
                    "resolver_policy_id".to_owned(),
                    Value::String(NISAR_RESOLVER_POLICY_ID_V2.to_owned()),
                ),
                (
                    "processing_level".to_owned(),
                    Value::String("RSLC".to_owned()),
                ),
                ("science_level".to_owned(), Value::String("L1".to_owned())),
                (
                    "quality_status".to_owned(),
                    Value::String(quality.to_owned()),
                ),
                (
                    "production_configuration".to_owned(),
                    Value::String("PR".to_owned()),
                ),
                ("band".to_owned(), Value::String("L".to_owned())),
                (
                    "frame_coverage".to_owned(),
                    Value::String("FULL".to_owned()),
                ),
                ("frame".to_owned(), Value::from(17_u64)),
                ("track".to_owned(), Value::from(141_u64)),
                ("relative_orbit".to_owned(), Value::from(141_u64)),
                (
                    "flight_direction".to_owned(),
                    Value::String("ASCENDING".to_owned()),
                ),
                (
                    "look_direction".to_owned(),
                    Value::String("LEFT".to_owned()),
                ),
                (
                    "range_bandwidth".to_owned(),
                    Value::String("40+5".to_owned()),
                ),
                ("joint_observation".to_owned(), Value::Bool(true)),
                (
                    "acquisition_end_utc".to_owned(),
                    Value::String("2026-12-08T23:15:30Z".to_owned()),
                ),
                (
                    "primary_asset_key".to_owned(),
                    Value::String(asset_key.to_owned()),
                ),
                ("preview_available".to_owned(), Value::Bool(false)),
                ("full_product".to_owned(), Value::Bool(true)),
                ("crid".to_owned(), Value::String(crid.to_owned())),
                (
                    "product_specification_version".to_owned(),
                    Value::String(spec.to_owned()),
                ),
                (
                    "product_specification_profile_registry_version".to_owned(),
                    Value::from(NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION),
                ),
                (
                    "frequency_a_polarization".to_owned(),
                    Value::String("HH+HV".to_owned()),
                ),
            ]);
            let assets = Value::Array(vec![serde_json::json!({
                "asset_key": asset_key,
                "stable_asset_key": stable_key,
                "role": "primary",
                "native_roles": ["GET DATA", "ARCHIVE:HDF5"],
                "file_name": file_name,
                "media_type": "application/x-hdf5",
                "size_bytes": 26_843_545_600_u64,
                "checksum": {"algorithm": "MD5", "value": checksum_value},
                "routes": [{"scheme": "https", "locator": href}],
                "native_evidence": {
                    "archive_name": file_name,
                    "product_match": true,
                    "url_types": ["GET DATA"],
                    "url_subtypes": [],
                    "formats": ["HDF5"]
                }
            })]);
            SnapshotItem {
                provider_id: NISAR_PROVIDER_ID.to_owned(),
                item_id: product_key.clone(),
                display_name: granule.to_owned(),
                acquisition_datetime: Some("2026-12-08T23:14:55Z".to_owned()),
                footprint_geojson: None,
                payload: Map::new(),
                execution_policy: Some(AssetExecutionPolicy {
                    authority: AssetExecutionAuthority::ResolverAuthoritative,
                    policy_id: NISAR_RESOLVER_POLICY_ID_V2.to_owned(),
                    collection_profile_id: Some(NISAR_VALIDATED_PROFILE_ID.to_owned()),
                }),
                asset_access: Some(FrozenAssetAccess {
                    reference: StableAssetReference {
                        provider_id: NISAR_PROVIDER_ID.to_owned(),
                        collection_id: NISAR_VALIDATED_NATIVE_COLLECTION_ID.to_owned(),
                        provider_product_id: product_id.to_owned(),
                        provider_product_key: product_key.clone(),
                        canonical_product_key: None,
                        asset_key: asset_key.to_owned(),
                        stable_asset_key: stable_key.clone(),
                    },
                    descriptor: AssetAccessDescriptor {
                        resolver_id: "earthdata_https".to_owned(),
                        scheme: AssetAccessScheme::EarthdataHttps,
                        stable_href: Some(href.clone()),
                        requires_credentials: true,
                        credential_profile: Some("earthdata-default".to_owned()),
                        resolver_parameters: AssetResolverParameters {},
                    },
                    role: AssetRole::Primary,
                    file_name: Some(file_name.clone()),
                    expected_size_bytes: Some(26_843_545_600_u64),
                    checksum_algorithm: Some("MD5".to_owned()),
                    checksum_value: Some(checksum_value.to_owned()),
                }),
                metadata: Map::from_iter([
                    (
                        "dataset".to_owned(),
                        Value::String(NISAR_VALIDATED_LOGICAL_DATASET.to_owned()),
                    ),
                    (
                        "logical_dataset".to_owned(),
                        Value::String(NISAR_VALIDATED_LOGICAL_DATASET.to_owned()),
                    ),
                    (
                        "native_collection_id".to_owned(),
                        Value::String(NISAR_VALIDATED_NATIVE_COLLECTION_ID.to_owned()),
                    ),
                    (
                        "collection_profile_id".to_owned(),
                        Value::String(NISAR_VALIDATED_PROFILE_ID.to_owned()),
                    ),
                    (
                        "identity_rule_id".to_owned(),
                        Value::String(NISAR_IDENTITY_RULE_ID.to_owned()),
                    ),
                    (
                        "filename_rule_id".to_owned(),
                        Value::String(NISAR_FILENAME_RULE_ID.to_owned()),
                    ),
                    (
                        "delivery_model".to_owned(),
                        Value::String("archive_first".to_owned()),
                    ),
                    (
                        "resolver_policy_id".to_owned(),
                        Value::String(NISAR_RESOLVER_POLICY_ID_V2.to_owned()),
                    ),
                    (
                        "provider_product_id".to_owned(),
                        Value::String(product_id.to_owned()),
                    ),
                    (
                        "provider_product_key".to_owned(),
                        Value::String(product_key.clone()),
                    ),
                    (
                        "product_family".to_owned(),
                        Value::String(NISAR_VALIDATED_COLLECTION_SHORT_NAME.to_owned()),
                    ),
                    (
                        "processing_level".to_owned(),
                        Value::String("RSLC".to_owned()),
                    ),
                    (
                        "quality_status".to_owned(),
                        Value::String(quality.to_owned()),
                    ),
                    ("source_kind".to_owned(), Value::String("sar".to_owned())),
                    (
                        "product_kind".to_owned(),
                        Value::String("sar_product".to_owned()),
                    ),
                    ("properties".to_owned(), Value::Object(props)),
                    ("assets".to_owned(), assets),
                ]),
            }
        };

        let ok_item = make_item("P05036", "1.6.0", NISAR_VALIDATED_QUALITY_STATUS);
        let ok_res = evaluate_resolver_cutover_eligibility(
            &ok_item,
            &AsfCollectionProfileRegistry,
            &AssetExecutionPolicyRegistry,
        );
        assert!(
            matches!(ok_res, ResolverCutoverEligibility::Eligible(_)),
            "expected Validated P05036 complete HDF5 V2 eligibility, got {ok_res:?}"
        );

        let wrong_crid = make_item("P05023", "1.5.0", NISAR_VALIDATED_QUALITY_STATUS);
        assert!(!matches!(
            evaluate_resolver_cutover_eligibility(
                &wrong_crid,
                &AsfCollectionProfileRegistry,
                &AssetExecutionPolicyRegistry,
            ),
            ResolverCutoverEligibility::Eligible(_)
        ));

        let wrong_quality = make_item("P05036", "1.6.0", NISAR_QUALITY_STATUS);
        assert!(!matches!(
            evaluate_resolver_cutover_eligibility(
                &wrong_quality,
                &AsfCollectionProfileRegistry,
                &AssetExecutionPolicyRegistry,
            ),
            ResolverCutoverEligibility::Eligible(_)
        ));
    }
}
