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
    alos2_expected_polarizations, extract_nisar_granule_crid, is_valid_nisar_crid,
    is_valid_nisar_product_specification_version, nisar_granule_crid_matches, parse_nisar_semver,
    CatalogDeliveryModel, CollectionProfile, CollectionProfileRegistry, DeferredFixtureReservation,
    LandsatC2L2Foundation, LandsatDeliveryOption, LandsatPreviewStrategy, LandsatProcessingLevel,
    LandsatSearchFilter, LandsatSessionBoundary, LandsatSpacecraft,
    NisarRslcProductSpecificationProfile, NisarRslcProductSpecificationProfileRegistry,
    NisarRslcResolvedSpecificationProfile, ALOS2_COLLECTION_SHORT_NAME, ALOS2_COLLECTION_VERSION,
    ALOS2_FILENAME_RULE_ID, ALOS2_IDENTITY_RULE_ID, ALOS2_LOGICAL_DATASET,
    ALOS2_NATIVE_COLLECTION_ID, ALOS2_PROCESSING_LEVELS, ALOS2_PROFILE_ID, ALOS2_PROVIDER_ID,
    ALOS2_RESOLVER_POLICY_ID, ALOS2_SCAN_SAR_BEAM_MODES, BHOONIDHI_FILENAME_RULE_ID,
    BHOONIDHI_IDENTITY_RULE_ID, BHOONIDHI_LOGICAL_DATASET, BHOONIDHI_NATIVE_COLLECTION_ID,
    BHOONIDHI_PROFILE_ID, BHOONIDHI_PROVIDER_ID, BHOONIDHI_REQUIRED_PRODUCT_TYPE,
    BHOONIDHI_RESOLVER_POLICY_ID, CDSE_SENTINEL2_L1C_ARCHIVE_FILENAME_RULE_ID,
    CDSE_SENTINEL2_L1C_IDENTITY_RULE_ID, CDSE_SENTINEL2_L1C_RESOLVER_POLICY_ID,
    CDSE_SENTINEL2_L2A_ARCHIVE_FILENAME_RULE_ID, CDSE_SENTINEL2_L2A_IDENTITY_RULE_ID,
    CDSE_SENTINEL2_L2A_RESOLVER_POLICY_ID, CDSE_SENTINEL3_OLCI_ARCHIVE_FILENAME_RULE_ID,
    CDSE_SENTINEL3_OLCI_IDENTITY_RULE_ID, CDSE_SENTINEL3_OLCI_RESOLVER_POLICY_ID,
    CDSE_SENTINEL3_SLSTR_ARCHIVE_FILENAME_RULE_ID, CDSE_SENTINEL3_SLSTR_IDENTITY_RULE_ID,
    CDSE_SENTINEL3_SLSTR_RESOLVER_POLICY_ID, CDSE_SENTINEL3_SRAL_ARCHIVE_FILENAME_RULE_ID,
    CDSE_SENTINEL3_SRAL_IDENTITY_RULE_ID, CDSE_SENTINEL3_SRAL_RESOLVER_POLICY_ID,
    CDSE_SENTINEL3_STANDARD_ARCHIVE_FILENAME_RULE_ID, CDSE_SENTINEL3_STANDARD_IDENTITY_RULE_ID,
    CDSE_SENTINEL3_STANDARD_RESOLVER_POLICY_ID, EARTH_SEARCH_LANDSAT_COLLECTION_ID,
    EARTH_SEARCH_LANDSAT_FILENAME_RULE_ID, EARTH_SEARCH_LANDSAT_IDENTITY_RULE_ID,
    EARTH_SEARCH_LANDSAT_PROVIDER_ID, EARTH_SEARCH_LANDSAT_SCENE_PROFILE_ID,
    EARTH_SEARCH_LANDSAT_SEARCH_ONLY_POLICY_ID, EARTH_SEARCH_SENTINEL2_L2A_BAND_ASSET_POLICY_ID,
    EARTH_SEARCH_SENTINEL2_L2A_BAND_PROFILE_ID, EARTH_SEARCH_SENTINEL2_L2A_COLLECTION_ID,
    EARTH_SEARCH_SENTINEL2_L2A_FILENAME_RULE_ID, EARTH_SEARCH_SENTINEL2_L2A_IDENTITY_RULE_ID,
    EARTH_SEARCH_SENTINEL2_L2A_PROFILE_ID, EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID,
    EARTH_SEARCH_SENTINEL2_L2A_SEARCH_ONLY_POLICY_ID, EGMS_FILENAME_RULE_ID, EGMS_IDENTITY_RULE_ID,
    EGMS_LOGICAL_DATASET, EGMS_NATIVE_COLLECTION_ID, EGMS_PROFILE_ID, EGMS_PROVIDER_ID,
    EGMS_REQUIRED_PRODUCT_TYPE, EGMS_RESOLVER_POLICY_ID, LANDSAT_C2_L2_FOUNDATION_PROFILE_ID,
    LANDSAT_C2_L2_LOGICAL_DATASET, LANDSAT_C2_L2_NATIVE_COLLECTION_ID, LANDSAT_C2_L2_PROVIDER_ID,
    LANDSAT_C2_L2_SCENE_PROFILE_ID, MPC_LANDSAT_ASSET_POLICY_ID, MPC_LANDSAT_COLLECTION_ID,
    MPC_LANDSAT_FILENAME_RULE_ID, MPC_LANDSAT_IDENTITY_RULE_ID, MPC_LANDSAT_PROVIDER_ID,
    MPC_LANDSAT_SCENE_PROFILE_ID, MPC_SENTINEL2_L2A_COLLECTION_ID,
    MPC_SENTINEL2_L2A_FILENAME_RULE_ID, MPC_SENTINEL2_L2A_IDENTITY_RULE_ID,
    MPC_SENTINEL2_L2A_PROFILE_ID, MPC_SENTINEL2_L2A_PROVIDER_ID,
    MPC_SENTINEL2_L2A_SEARCH_ONLY_POLICY_ID, NISAR_BAND, NISAR_COLLECTION_SHORT_NAME,
    NISAR_COLLECTION_VERSION, NISAR_DATASET_SELECTOR, NISAR_FILENAME_RULE_ID,
    NISAR_FLIGHT_DIRECTIONS, NISAR_FRAME_COVERAGES, NISAR_FREQUENCY_A_POLARIZATIONS,
    NISAR_FREQUENCY_B_POLARIZATIONS, NISAR_IDENTITY_RULE_ID, NISAR_LOGICAL_DATASET,
    NISAR_LOOK_DIRECTIONS, NISAR_NATIVE_COLLECTION_ID, NISAR_P05023_CRID,
    NISAR_P05023_PRODUCT_SPECIFICATION_VERSION, NISAR_P05036_CRID,
    NISAR_P05036_PRODUCT_SPECIFICATION_VERSION, NISAR_PRODUCTION_CONFIGURATION,
    NISAR_PRODUCT_SPECIFICATION_PROFILE_REGISTRY_VERSION, NISAR_PROFILE_ID, NISAR_PROVIDER_ID,
    NISAR_PROVISIONAL_REMOTE_SUBSET_POLICY_ID, NISAR_QUALITY_STATUS, NISAR_RANGE_BANDWIDTHS,
    NISAR_REQUIRED_PRODUCT_TYPE, NISAR_RESOLVER_POLICY_ID, NISAR_RESOLVER_POLICY_ID_V1,
    NISAR_RESOLVER_POLICY_ID_V2, NISAR_SCIENCE_LEVEL, NISAR_VALIDATED_COLLECTION_SHORT_NAME,
    NISAR_VALIDATED_COLLECTION_VERSION, NISAR_VALIDATED_LOGICAL_DATASET,
    NISAR_VALIDATED_NATIVE_COLLECTION_ID, NISAR_VALIDATED_PROFILE_ID,
    NISAR_VALIDATED_QUALITY_STATUS, NISAR_VALIDATED_REMOTE_SUBSET_POLICY_ID,
    SENTINEL2_L1C_PROFILE_ID, SENTINEL2_L2A_PROFILE_ID, SENTINEL3_OLCI_PROFILE,
    SENTINEL3_OLCI_PROFILE_ID, SENTINEL3_SLSTR_PROFILE, SENTINEL3_SLSTR_PROFILE_ID,
    SENTINEL3_SRAL_PROFILE, SENTINEL3_SRAL_PROFILE_ID, SENTINEL3_STANDARD_PROFILE,
    SENTINEL3_STANDARD_PROFILE_ID, USGS_LANDSAT_C2_L2_BUNDLE_FILENAME_RULE_ID,
    USGS_LANDSAT_C2_L2_BUNDLE_RESOLVER_POLICY_ID, USGS_LANDSAT_C2_L2_BUNDLE_RESOLVER_POLICY_ID_V1,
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
    EARTH_SEARCH_SENTINEL2_L2A_ROUTE_ID, EGMS_ROUTE_ID, LANDSAT_C2_L2_SCENE_ROUTE_ID,
    MPC_COPDEM_GLO30_ROUTE_ID, MPC_LANDSAT_SCENE_ROUTE_ID, MPC_SENTINEL1_GRD_ROUTE_ID,
    MPC_SENTINEL2_L2A_ROUTE_ID, NISAR_ROUTE_ID, SENTINEL2_L1C_ROUTE_ID, SENTINEL2_L2A_ROUTE_ID,
    SENTINEL3_STANDARD_ROUTE_ID,
};
pub use spatial::{authoritative_catalogue_geometry, PreparedCatalogueAoi};
#[doc(hidden)]
pub use stac::StacOfflineFixtureAdmission;
pub use stac::{
    build_stac_search_request, compact_complex_request_aoi, map_stac_complete_search_response,
    map_stac_item, stac_sorts_newest_first, StacAssetRoleBinding, StacCollectionBinding,
    StacHttpMethod, StacQueryOperator, StacQueryValueKind, StacQueryableBinding, StacRouteProfile,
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
    clamped.validate().map_err(|reason| {
        insar_core::ContractError::new(
            "CATALOGUE_QUERY_INVALID",
            "目录检索条件无效",
            serde_json::Map::from_iter([("reason".to_owned(), serde_json::Value::String(reason))]),
        )
        .expect("fixed catalogue validation context is safe")
    })?;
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
        (NISAR_PROVIDER_ID, logical_dataset)
            if crate::asf::nisar_catalog::is_active_nisar_rslc_logical_dataset(logical_dataset) =>
        {
            let active_spec = crate::asf::nisar_catalog::resolve_active_nisar_rslc_route(
                logical_dataset,
                NISAR_PROVIDER_ID,
                &clamped.native_collection_id,
            )
            .ok_or_else(|| {
                insar_core::ContractError::new(
                    "CATALOGUE_ROUTE_UNAVAILABLE",
                    "NISAR 目录路由不可用",
                    serde_json::Map::new(),
                )
                .expect("empty route context is safe")
            })?;
            crate::asf::nisar::build_nisar_rslc_query_for_active(&clamped, &active_spec)?;
            Ok(())
        }
        (
            "copernicus.dataspace.odata",
            "optical.sentinel-2.l2a" | "optical.sentinel-2.l1c" | "optical.sentinel-3.standard",
        ) => {
            crate::cdse::query::decode_sentinel2_search_facts_for_use(&clamped, route_use)?;
            if clamped
                .aoi_geojson
                .as_ref()
                .and_then(authoritative_catalogue_geometry)
                .is_none()
            {
                return Err(insar_core::ContractError::new(
                    "CDSE_ODATA_AOI_INVALID",
                    "Sentinel-2 路由需要明确 AOI",
                    serde_json::Map::from_iter([(
                        "reason".to_owned(),
                        serde_json::Value::String("missing".to_owned()),
                    )]),
                )
                .expect("fixed CDSE AOI context is safe"));
            }
            Ok(())
        }
        (MPC_SENTINEL2_L2A_PROVIDER_ID, "optical.sentinel-2.l2a") => {
            let normalized = mpc_sentinel2::normalize_query(&clamped)?;
            stac::validate_optional_datetime(&normalized)?;
            stac::compact_complex_request_aoi(&normalized)?;
            Ok(())
        }
        (EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID, "optical.sentinel-2.l2a") => {
            let normalized =
                earth_search_sentinel2::normalize_earth_search_sentinel2_query(&clamped)?;
            stac::validate_optional_datetime(&normalized)?;
            stac::compact_complex_request_aoi(&normalized)?;
            Ok(())
        }
        (MPC_HLS_PROVIDER_ID, MPC_HLS_L30_LOGICAL_DATASET | MPC_HLS_S30_LOGICAL_DATASET) => {
            let (_, normalized) = mpc_hls::normalize_query(&clamped)?;
            stac::validate_optional_datetime(&normalized)?;
            Ok(())
        }
        (MPC_LANDSAT_PROVIDER_ID, LANDSAT_C2_L2_LOGICAL_DATASET) => {
            crate::planetary_computer::validate_mpc_landsat_query(&clamped)
        }
        (EARTH_SEARCH_LANDSAT_PROVIDER_ID, LANDSAT_C2_L2_LOGICAL_DATASET) => {
            let (compact, _) = stac::compact_complex_request_aoi(&clamped)?;
            crate::planetary_computer::normalize_earth_search_landsat_query_with_exact_aoi(
                &compact,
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
            let normalized = mpc_reviewed::normalize_query(&clamped)?;
            stac::validate_optional_datetime(&normalized)?;
            stac::compact_complex_request_aoi(&normalized)?;
            Ok(())
        }
        (BHOONIDHI_PROVIDER_ID, BHOONIDHI_LOGICAL_DATASET) => {
            crate::bhoonidhi::build_search_request(&clamped)?;
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod preflight_validation_tests {
    use super::*;
    use serde_json::json;

    fn rect_aoi() -> serde_json::Map<String, serde_json::Value> {
        json!({
            "type": "Polygon",
            "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 31.0], [110.0, 30.0]]]
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn validate_catalog_search_query_enforces_stac_datetime_and_cdse_mpc_aoi_parity() {
        for datetime in [
            json!("2026-01-01T00:00:00Z/2026-02-01T00:00:00Z"),
            json!({"start": "2026-01-01T00:00:00+08:00", "end": "2026-02-01T00:00:00Z"}),
        ] {
            let mpc_s2: insar_core::CatalogSearchQuery = serde_json::from_value(json!({
                "logical_dataset": "optical.sentinel-2.l2a",
                "provider_id": MPC_SENTINEL2_L2A_PROVIDER_ID,
                "native_collection_id": MPC_SENTINEL2_L2A_COLLECTION_ID,
                "aoi_geojson": rect_aoi(),
                "result_limit": 25,
                "filters": {
                    "product_type": "S2MSI2A",
                    "datetime": &datetime
                }
            }))
            .unwrap();
            assert!(validate_catalog_search_query(&mpc_s2, RouteUse::Production, false).is_err());

            let es_s2: insar_core::CatalogSearchQuery = serde_json::from_value(json!({
                "logical_dataset": "optical.sentinel-2.l2a",
                "provider_id": EARTH_SEARCH_SENTINEL2_L2A_PROVIDER_ID,
                "native_collection_id": EARTH_SEARCH_SENTINEL2_L2A_COLLECTION_ID,
                "aoi_geojson": rect_aoi(),
                "result_limit": 25,
                "filters": {
                    "product_type": "S2MSI2A",
                    "datetime": &datetime
                }
            }))
            .unwrap();
            assert!(validate_catalog_search_query(&es_s2, RouteUse::Production, false).is_err());

            let mpc_hls: insar_core::CatalogSearchQuery = serde_json::from_value(json!({
                "logical_dataset": MPC_HLS_L30_LOGICAL_DATASET,
                "provider_id": MPC_HLS_PROVIDER_ID,
                "native_collection_id": MPC_HLS_L30_COLLECTION_ID,
                "aoi_geojson": rect_aoi(),
                "result_limit": 25,
                "filters": {
                    "datetime": &datetime
                }
            }))
            .unwrap();
            assert!(validate_catalog_search_query(&mpc_hls, RouteUse::Production, false).is_err());

            let mpc_dem: insar_core::CatalogSearchQuery = serde_json::from_value(json!({
                "logical_dataset": MPC_COPDEM_GLO30_LOGICAL_DATASET,
                "provider_id": PLANETARY_COMPUTER_REVIEWED_PROVIDER_ID,
                "native_collection_id": MPC_COPDEM_GLO30_COLLECTION_ID,
                "aoi_geojson": rect_aoi(),
                "result_limit": 25,
                "filters": {
                    "datetime": &datetime
                }
            }))
            .unwrap();
            assert!(validate_catalog_search_query(&mpc_dem, RouteUse::Production, false).is_err());
        }

        let cdse_no_aoi: insar_core::CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": null,
            "result_limit": 25,
            "filters": {
                "product_type": "S2MSI2A",
                "datetime": {"start": "2026-01-01T00:00:00Z", "end": "2026-02-01T00:00:00Z"}
            }
        }))
        .unwrap();
        assert!(validate_catalog_search_query(&cdse_no_aoi, RouteUse::Production, false).is_err());

        let mpc_landsat_no_aoi: insar_core::CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": LANDSAT_C2_L2_LOGICAL_DATASET,
            "provider_id": MPC_LANDSAT_PROVIDER_ID,
            "native_collection_id": MPC_LANDSAT_COLLECTION_ID,
            "aoi_geojson": null,
            "result_limit": 25,
            "filters": {
                "datetime": {"start": "2026-01-01T00:00:00Z", "end": "2026-02-01T00:00:00Z"}
            }
        }))
        .unwrap();
        assert!(
            validate_catalog_search_query(&mpc_landsat_no_aoi, RouteUse::Production, false)
                .is_err()
        );
    }

    #[test]
    fn egms_collection_profile_and_route_policy_resolve_and_validate() {
        let profile = CollectionProfileRegistry
            .get(EGMS_PROFILE_ID)
            .expect("EGMS profile registered");
        assert_eq!(profile.logical_dataset, "sar.clms.egms.deformation.v1");
        assert_eq!(profile.provider_id, EGMS_PROVIDER_ID);
        assert_eq!(profile.native_collection_id, EGMS_NATIVE_COLLECTION_ID);
        assert!(profile.production_enabled);

        assert_eq!(
            CollectionProfileRegistry.for_source(
                EGMS_LOGICAL_DATASET,
                EGMS_PROVIDER_ID,
                EGMS_NATIVE_COLLECTION_ID,
            ),
            Some(profile)
        );
        assert_eq!(
            CollectionProfileRegistry.for_logical_dataset(EGMS_LOGICAL_DATASET),
            Some(profile)
        );

        let all_routes = DatasetRoutePolicyRegistry.all_routes();
        DatasetRoutePolicyRegistry::validate_definitions(all_routes)
            .expect("route definitions remain unique");

        let route = DatasetRoutePolicyRegistry
            .resolve(
                EGMS_LOGICAL_DATASET,
                EGMS_PROVIDER_ID,
                EGMS_NATIVE_COLLECTION_ID,
                RouteUse::Production,
            )
            .expect("EGMS route resolves for production");
        assert_eq!(route.route_id, "route.clms.egms.archive.v1");
        assert_eq!(route.route_id, EGMS_ROUTE_ID);
        assert_eq!(route.collection_profile_id, EGMS_PROFILE_ID);
        assert_eq!(route.catalogue_aoi_crs, "EPSG:4326");
        assert_eq!(
            DatasetRoutePolicyRegistry.for_logical_dataset(EGMS_LOGICAL_DATASET),
            Some(route)
        );

        DatasetRoutePolicyRegistry
            .validate_filter_keys(
                EGMS_LOGICAL_DATASET,
                &[
                    "levels",
                    "releases",
                    "directions",
                    "swaths",
                    "ortho_components",
                    "relative_orbits",
                    "burst_cycles",
                ],
            )
            .expect("EGMS filter keys accepted");
        assert!(DatasetRoutePolicyRegistry
            .validate_filter_keys(EGMS_LOGICAL_DATASET, &["unsupported_filter"])
            .is_err());
        assert!(DatasetRoutePolicyRegistry
            .resolve(
                EGMS_LOGICAL_DATASET,
                "other.provider",
                EGMS_NATIVE_COLLECTION_ID,
                RouteUse::Production,
            )
            .is_err());
    }
}
