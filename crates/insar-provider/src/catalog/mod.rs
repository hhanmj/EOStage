mod collection_profile;
mod earth_search;
mod earth_search_sentinel2;
mod mpc_hls;
mod mpc_reviewed;
mod mpc_sentinel2;
mod route_policy;
pub(crate) mod sentinel2_filters;
pub(crate) mod spatial;
mod stac;
#[cfg(test)]
pub(crate) mod stac_test_server;

pub use crate::planetary_computer_asset::{
    MPC_COPDEM_GLO30_ASSET_POLICY_ID, MPC_COPDEM_GLO30_COLLECTION_ID,
    MPC_COPDEM_GLO30_FILENAME_RULE_ID, MPC_COPDEM_GLO30_LOGICAL_DATASET,
    MPC_COPDEM_GLO30_PROFILE_ID, MPC_REVIEWED_STAC_IDENTITY_RULE_ID,
    MPC_SENTINEL1_GRD_ASSET_POLICY_ID, MPC_SENTINEL1_GRD_COLLECTION_ID,
    MPC_SENTINEL1_GRD_FILENAME_RULE_ID, MPC_SENTINEL1_GRD_LOGICAL_DATASET,
    MPC_SENTINEL1_GRD_PROFILE_ID, PLANETARY_COMPUTER_REVIEWED_PROVIDER_ID,
};
pub use collection_profile::{
    alos2_expected_polarizations, CatalogDeliveryModel, CollectionProfile,
    CollectionProfileRegistry, DeferredFixtureReservation, LandsatC2L2Foundation,
    LandsatDeliveryOption, LandsatPreviewStrategy, LandsatProcessingLevel, LandsatSearchFilter,
    LandsatSessionBoundary, LandsatSpacecraft, NisarRslcProductSpecificationProfile,
    NisarRslcProductSpecificationProfileRegistry, ALOS2_COLLECTION_SHORT_NAME,
    ALOS2_COLLECTION_VERSION, ALOS2_FILENAME_RULE_ID, ALOS2_IDENTITY_RULE_ID,
    ALOS2_LOGICAL_DATASET, ALOS2_NATIVE_COLLECTION_ID, ALOS2_PROCESSING_LEVELS, ALOS2_PROFILE_ID,
    ALOS2_PROVIDER_ID, ALOS2_RESOLVER_POLICY_ID, ALOS2_SCAN_SAR_BEAM_MODES,
    BHOONIDHI_FILENAME_RULE_ID, BHOONIDHI_IDENTITY_RULE_ID, BHOONIDHI_LOGICAL_DATASET,
    BHOONIDHI_NATIVE_COLLECTION_ID, BHOONIDHI_PROFILE_ID, BHOONIDHI_PROVIDER_ID,
    BHOONIDHI_REQUIRED_PRODUCT_TYPE, BHOONIDHI_RESOLVER_POLICY_ID,
    CDSE_SENTINEL2_L1C_ARCHIVE_FILENAME_RULE_ID, CDSE_SENTINEL2_L1C_IDENTITY_RULE_ID,
    CDSE_SENTINEL2_L1C_RESOLVER_POLICY_ID, CDSE_SENTINEL2_L2A_ARCHIVE_FILENAME_RULE_ID,
    CDSE_SENTINEL2_L2A_IDENTITY_RULE_ID, CDSE_SENTINEL2_L2A_RESOLVER_POLICY_ID,
    CDSE_SENTINEL3_OLCI_ARCHIVE_FILENAME_RULE_ID, CDSE_SENTINEL3_OLCI_IDENTITY_RULE_ID,
    CDSE_SENTINEL3_OLCI_RESOLVER_POLICY_ID, CDSE_SENTINEL3_SLSTR_ARCHIVE_FILENAME_RULE_ID,
    CDSE_SENTINEL3_SLSTR_IDENTITY_RULE_ID, CDSE_SENTINEL3_SLSTR_RESOLVER_POLICY_ID,
    CDSE_SENTINEL3_SRAL_ARCHIVE_FILENAME_RULE_ID, CDSE_SENTINEL3_SRAL_IDENTITY_RULE_ID,
    CDSE_SENTINEL3_SRAL_RESOLVER_POLICY_ID, CDSE_SENTINEL3_STANDARD_ARCHIVE_FILENAME_RULE_ID,
    CDSE_SENTINEL3_STANDARD_IDENTITY_RULE_ID, CDSE_SENTINEL3_STANDARD_RESOLVER_POLICY_ID,
    EARTH_SEARCH_LANDSAT_COLLECTION_ID, EARTH_SEARCH_LANDSAT_FILENAME_RULE_ID,
    EARTH_SEARCH_LANDSAT_IDENTITY_RULE_ID, EARTH_SEARCH_LANDSAT_PROVIDER_ID,
    EARTH_SEARCH_LANDSAT_SCENE_PROFILE_ID, EARTH_SEARCH_LANDSAT_SEARCH_ONLY_POLICY_ID,
    EARTH_SEARCH_SENTINEL2_L2A_BAND_ASSET_POLICY_ID, EARTH_SEARCH_SENTINEL2_L2A_BAND_PROFILE_ID,
    EARTH_SEARCH_SENTINEL2_L2A_COLLECTION_ID, EARTH_SEARCH_SENTINEL2_L2A_FILENAME_RULE_ID,
    EARTH_SEARCH_SENTINEL2_L2A_IDENTITY_RULE_ID, EARTH_SEARCH_SENTINEL2_L2A_PROFILE_ID,
    EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID, EARTH_SEARCH_SENTINEL2_L2A_SEARCH_ONLY_POLICY_ID,
    LANDSAT_C2_L2_FOUNDATION_PROFILE_ID, LANDSAT_C2_L2_LOGICAL_DATASET,
    LANDSAT_C2_L2_NATIVE_COLLECTION_ID, LANDSAT_C2_L2_PROVIDER_ID, LANDSAT_C2_L2_SCENE_PROFILE_ID,
    MPC_LANDSAT_ASSET_POLICY_ID, MPC_LANDSAT_COLLECTION_ID, MPC_LANDSAT_FILENAME_RULE_ID,
    MPC_LANDSAT_IDENTITY_RULE_ID, MPC_LANDSAT_PROVIDER_ID, MPC_LANDSAT_SCENE_PROFILE_ID,
    MPC_SENTINEL2_L2A_COLLECTION_ID, MPC_SENTINEL2_L2A_FILENAME_RULE_ID,
    MPC_SENTINEL2_L2A_IDENTITY_RULE_ID, MPC_SENTINEL2_L2A_PROFILE_ID,
    MPC_SENTINEL2_L2A_PROVIDER_ID, MPC_SENTINEL2_L2A_SEARCH_ONLY_POLICY_ID, NISAR_BAND,
    NISAR_COLLECTION_SHORT_NAME, NISAR_COLLECTION_VERSION, NISAR_DATASET_SELECTOR,
    NISAR_FILENAME_RULE_ID, NISAR_FLIGHT_DIRECTIONS, NISAR_FRAME_COVERAGES,
    NISAR_FREQUENCY_A_POLARIZATIONS, NISAR_FREQUENCY_B_POLARIZATIONS, NISAR_IDENTITY_RULE_ID,
    NISAR_LOGICAL_DATASET, NISAR_LOOK_DIRECTIONS, NISAR_NATIVE_COLLECTION_ID, NISAR_P05023_CRID,
    NISAR_P05023_PRODUCT_SPECIFICATION_VERSION, NISAR_PRODUCTION_CONFIGURATION,
    NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION, NISAR_PROFILE_ID, NISAR_PROVIDER_ID,
    NISAR_QUALITY_STATUS, NISAR_RANGE_BANDWIDTHS, NISAR_REQUIRED_PRODUCT_TYPE,
    NISAR_RESOLVER_POLICY_ID, NISAR_RESOLVER_POLICY_ID_V1, NISAR_RESOLVER_POLICY_ID_V2,
    NISAR_SCIENCE_LEVEL, SENTINEL2_L1C_PROFILE_ID, SENTINEL2_L2A_PROFILE_ID,
    SENTINEL3_OLCI_PROFILE, SENTINEL3_OLCI_PROFILE_ID, SENTINEL3_SLSTR_PROFILE,
    SENTINEL3_SLSTR_PROFILE_ID, SENTINEL3_SRAL_PROFILE, SENTINEL3_SRAL_PROFILE_ID,
    SENTINEL3_STANDARD_PROFILE, SENTINEL3_STANDARD_PROFILE_ID,
    USGS_LANDSAT_C2_L2_BUNDLE_FILENAME_RULE_ID, USGS_LANDSAT_C2_L2_BUNDLE_RESOLVER_POLICY_ID,
    USGS_LANDSAT_C2_L2_BUNDLE_RESOLVER_POLICY_ID_V1,
    USGS_LANDSAT_C2_L2_BUNDLE_RESOLVER_POLICY_ID_V2, USGS_LANDSAT_C2_L2_IDENTITY_RULE_ID,
    USGS_LANDSAT_C2_L2_LEGACY_SCENE_FILENAME_RULE_ID, USGS_M2M_SESSION_PROFILE_ID,
};
pub use earth_search::{EarthSearchLandsatCatalogClient, EARTH_SEARCH_STAC_ENDPOINT};
pub use earth_search_sentinel2::{
    earth_search_sentinel2_stac_asset_key, is_valid_earth_search_sentinel2_cog_url,
    is_valid_earth_search_sentinel2_thumbnail_url, normalize_earth_search_sentinel2_query,
    validate_earth_search_sentinel2_scl_url, validate_earth_search_sentinel2_source_id,
    validate_earth_search_sentinel2_stable_band_url, EarthSearchSentinel2BandAsset,
    EarthSearchSentinel2BandManifest, EarthSearchSentinel2CatalogClient,
    EARTH_SEARCH_SENTINEL2_COGS_HOST, EARTH_SEARCH_SENTINEL2_COGS_PATH_PREFIX,
};
pub use mpc_hls::{
    mpc_hls_route_profile, normalize_query as normalize_mpc_hls_query,
    scene_time_matches as mpc_hls_scene_time_matches, valid_scene_id as valid_mpc_hls_scene_id,
    validate_product as validate_mpc_hls_product, MpcHlsCatalogClient, MpcHlsProduct,
    MPC_HLS_FILENAME_RULE_ID, MPC_HLS_IDENTITY_RULE_ID, MPC_HLS_L30_ASSET_POLICY_ID,
    MPC_HLS_L30_COLLECTION_ID, MPC_HLS_L30_LOGICAL_DATASET, MPC_HLS_L30_PROFILE_ID,
    MPC_HLS_L30_ROUTE_ID, MPC_HLS_PROVIDER_ID, MPC_HLS_S30_ASSET_POLICY_ID,
    MPC_HLS_S30_COLLECTION_ID, MPC_HLS_S30_LOGICAL_DATASET, MPC_HLS_S30_PROFILE_ID,
    MPC_HLS_S30_ROUTE_ID, MPC_HLS_SEARCH_ONLY_POLICY_ID, MPC_HLS_STAC_ENDPOINT,
};
pub use mpc_reviewed::{MpcReviewedCatalogClient, MPC_REVIEWED_STAC_ENDPOINT};
pub use mpc_sentinel2::{
    validate_mpc_sentinel2_source_id, MpcSentinel2BandAsset, MpcSentinel2BandManifest,
    MpcSentinel2CatalogClient, MPC_SENTINEL2_STAC_ENDPOINT,
};
pub use route_policy::{
    DatasetRoutePolicy, DatasetRoutePolicyError, DatasetRoutePolicyRegistry, RouteUse,
    ALOS2_ROUTE_ID, BHOONIDHI_ROUTE_ID, EARTH_SEARCH_LANDSAT_SCENE_ROUTE_ID,
    EARTH_SEARCH_SENTINEL2_L2A_ROUTE_ID, LANDSAT_C2_L2_SCENE_ROUTE_ID, MPC_COPDEM_GLO30_ROUTE_ID,
    MPC_LANDSAT_SCENE_ROUTE_ID, MPC_SENTINEL1_GRD_ROUTE_ID, MPC_SENTINEL2_L2A_ROUTE_ID,
    NISAR_ROUTE_ID, SENTINEL2_L1C_ROUTE_ID, SENTINEL2_L2A_ROUTE_ID, SENTINEL3_STANDARD_ROUTE_ID,
};
pub use spatial::{authoritative_catalogue_geometry, PreparedCatalogueAoi};
#[doc(hidden)]
pub use stac::StacOfflineFixtureAdmission;
pub use stac::{
    build_stac_search_request, map_stac_complete_search_response, map_stac_item,
    stac_sorts_newest_first, StacAssetRoleBinding, StacCollectionBinding, StacHttpMethod,
    StacQueryOperator, StacQueryValueKind, StacQueryableBinding, StacRouteProfile,
    StacSearchRequest,
};
#[doc(hidden)]
pub use stac::{StacLoopbackClient, StacPublicValidationClient, StacTransportLimits};

/// Validates provider-specific typed catalogue filter values without performing
/// any network I/O, so cache hits never admit queries the live provider would reject.
pub fn validate_catalog_search_query(
    query: &insar_core::CatalogSearchQuery,
    route_use: RouteUse,
    usgs_live_acceptance_candidate: bool,
) -> insar_core::ProviderResult<()> {
    let clamped = insar_core::clamp_catalogue_search_query(query);
    match (
        clamped.provider_id.as_str(),
        clamped.logical_dataset.as_str(),
    ) {
        (ALOS2_PROVIDER_ID, ALOS2_LOGICAL_DATASET) => {
            let profile = CollectionProfileRegistry
                .get(ALOS2_PROFILE_ID)
                .ok_or_else(|| {
                    insar_core::ContractError::new(
                        "CATALOGUE_PROFILE_UNAVAILABLE",
                        "ALOS-2 集合档案缺失",
                        serde_json::Map::new(),
                    )
                    .expect("empty profile context is safe")
                })?;
            crate::asf::query::build_alos2_cmr_query(&clamped, profile)?;
            Ok(())
        }
        (NISAR_PROVIDER_ID, NISAR_LOGICAL_DATASET) => {
            let profile = CollectionProfileRegistry
                .get(NISAR_PROFILE_ID)
                .ok_or_else(|| {
                    insar_core::ContractError::new(
                        "CATALOGUE_PROFILE_UNAVAILABLE",
                        "NISAR 集合档案缺失",
                        serde_json::Map::new(),
                    )
                    .expect("empty profile context is safe")
                })?;
            crate::asf::nisar::build_nisar_rslc_query(&clamped, profile)?;
            Ok(())
        }
        (
            "copernicus.dataspace.odata",
            "optical.sentinel-2.l2a" | "optical.sentinel-2.l1c" | "optical.sentinel-3.standard",
        ) => {
            crate::cdse::query::decode_sentinel2_search_facts_for_use(&clamped, route_use)?;
            Ok(())
        }
        (MPC_SENTINEL2_L2A_PROVIDER_ID, "optical.sentinel-2.l2a") => {
            mpc_sentinel2::normalize_query(&clamped)?;
            Ok(())
        }
        (EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID, "optical.sentinel-2.l2a") => {
            earth_search_sentinel2::normalize_earth_search_sentinel2_query(&clamped)?;
            Ok(())
        }
        (MPC_HLS_PROVIDER_ID, MPC_HLS_L30_LOGICAL_DATASET | MPC_HLS_S30_LOGICAL_DATASET) => {
            mpc_hls::normalize_query(&clamped)?;
            Ok(())
        }
        (MPC_LANDSAT_PROVIDER_ID, LANDSAT_C2_L2_LOGICAL_DATASET) => {
            crate::planetary_computer::validate_mpc_landsat_query(&clamped)
        }
        (EARTH_SEARCH_LANDSAT_PROVIDER_ID, LANDSAT_C2_L2_LOGICAL_DATASET) => {
            crate::planetary_computer::normalize_earth_search_landsat_query_with_exact_aoi(
                &clamped,
            )?;
            Ok(())
        }
        (LANDSAT_C2_L2_PROVIDER_ID, LANDSAT_C2_L2_LOGICAL_DATASET) => {
            crate::usgs_m2m::validate_landsat_scene_query(
                &clamped,
                route_use,
                usgs_live_acceptance_candidate,
            )
        }
        (
            PLANETARY_COMPUTER_REVIEWED_PROVIDER_ID,
            MPC_SENTINEL1_GRD_LOGICAL_DATASET | MPC_COPDEM_GLO30_LOGICAL_DATASET,
        ) => {
            mpc_reviewed::normalize_query(&clamped)?;
            Ok(())
        }
        (BHOONIDHI_PROVIDER_ID, BHOONIDHI_LOGICAL_DATASET) => {
            crate::bhoonidhi::build_search_request(&clamped)?;
            Ok(())
        }
        _ => Ok(()),
    }
}
