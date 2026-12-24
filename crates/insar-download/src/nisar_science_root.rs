use insar_core::NisarSubsetSourceProductIdentityV2;
use insar_provider::catalog::{
    BHOONIDHI_NATIVE_COLLECTION_ID, BHOONIDHI_PROFILE_ID, BHOONIDHI_PROVIDER_ID,
    NISAR_NATIVE_COLLECTION_ID, NISAR_PROFILE_ID, NISAR_PROVIDER_ID,
    NISAR_VALIDATED_NATIVE_COLLECTION_ID, NISAR_VALIDATED_PROFILE_ID,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NisarScienceRoot {
    Lsar,
    Ssar,
}

impl NisarScienceRoot {
    pub(crate) fn from_source_identity(
        identity: &NisarSubsetSourceProductIdentityV2,
    ) -> Option<Self> {
        match (
            identity.provider_id.as_str(),
            identity.collection_id.as_str(),
            identity.collection_profile_id.as_str(),
        ) {
            (NISAR_PROVIDER_ID, NISAR_NATIVE_COLLECTION_ID, NISAR_PROFILE_ID) => Some(Self::Lsar),
            (
                NISAR_PROVIDER_ID,
                NISAR_VALIDATED_NATIVE_COLLECTION_ID,
                NISAR_VALIDATED_PROFILE_ID,
            ) => Some(Self::Lsar),
            (BHOONIDHI_PROVIDER_ID, BHOONIDHI_NATIVE_COLLECTION_ID, BHOONIDHI_PROFILE_ID) => {
                Some(Self::Ssar)
            }
            (NISAR_PROVIDER_ID, collection_id, profile_id)
                if insar_provider::asf::nisar_catalog::resolve_active_nisar_rslc_by_collection_and_profile(
                    collection_id,
                    profile_id,
                )
                .is_some_and(|spec| spec.supports_client_subset_v2) =>
            {
                Some(Self::Lsar)
            }
            _ => None,
        }
    }

    pub(crate) fn from_swath(swath: &str) -> Option<Self> {
        match swath {
            "LSAR_RSLC" => Some(Self::Lsar),
            "SSAR_RSLC" => Some(Self::Ssar),
            _ => None,
        }
    }

    pub(crate) fn from_dataset_path(path: &str) -> Option<Self> {
        if path.starts_with("/science/LSAR/") {
            Some(Self::Lsar)
        } else if path.starts_with("/science/SSAR/") {
            Some(Self::Ssar)
        } else {
            None
        }
    }

    pub(crate) const fn science_root(self) -> &'static str {
        match self {
            Self::Lsar => "/science/LSAR",
            Self::Ssar => "/science/SSAR",
        }
    }

    pub(crate) const fn swath(self) -> &'static str {
        match self {
            Self::Lsar => "LSAR_RSLC",
            Self::Ssar => "SSAR_RSLC",
        }
    }

    pub(crate) const fn radar_band(self) -> &'static str {
        match self {
            Self::Lsar => "L",
            Self::Ssar => "S",
        }
    }

    pub(crate) fn identification_path(self) -> String {
        format!("{}/identification", self.science_root())
    }

    pub(crate) fn swaths_path(self) -> String {
        format!("{}/RSLC/swaths", self.science_root())
    }

    pub(crate) fn geolocation_path(self) -> String {
        format!("{}/RSLC/metadata/geolocationGrid", self.science_root())
    }

    pub(crate) fn metadata_path(self) -> String {
        format!("{}/RSLC/metadata", self.science_root())
    }

    pub(crate) fn orbit_path(self) -> String {
        format!("{}/orbit", self.metadata_path())
    }

    pub(crate) fn attitude_path(self) -> String {
        format!("{}/attitude", self.metadata_path())
    }

    pub(crate) fn processing_path(self) -> String {
        format!("{}/processingInformation", self.metadata_path())
    }

    pub(crate) fn calibration_path(self) -> String {
        format!("{}/calibrationInformation", self.metadata_path())
    }

    pub(crate) fn provenance_path(self) -> String {
        format!("{}/remoteSubsetProvenance", self.metadata_path())
    }

    pub(crate) fn derived_root(self) -> String {
        format!("{}/RSLC/derivedSubsets", self.science_root())
    }

    pub(crate) fn selected_science_path(self, frequency: &str, polarization: &str) -> String {
        format!("{}/frequency{frequency}/{polarization}", self.swaths_path())
    }

    pub(crate) fn zero_doppler_time_path(self) -> String {
        format!("{}/zeroDopplerTime", self.swaths_path())
    }

    pub(crate) fn slant_range_path(self, frequency: &str) -> String {
        format!("{}/frequency{frequency}/slantRange", self.swaths_path())
    }

    pub(crate) fn mask_path(self, frequency: &str) -> String {
        format!(
            "{}/frequency{frequency}/inputDataExceptionMask",
            self.swaths_path()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::NisarScienceRoot;
    use insar_core::NisarSubsetQualityStatusV2;
    use insar_core::NisarSubsetSourceProductIdentityV2;
    use insar_provider::catalog::{
        BHOONIDHI_NATIVE_COLLECTION_ID, BHOONIDHI_PROFILE_ID, BHOONIDHI_PROVIDER_ID,
        NISAR_NATIVE_COLLECTION_ID, NISAR_PROFILE_ID, NISAR_PROVIDER_ID,
        NISAR_VALIDATED_NATIVE_COLLECTION_ID, NISAR_VALIDATED_PROFILE_ID,
    };

    fn identity(
        provider_id: &str,
        collection_id: &str,
        collection_profile_id: &str,
    ) -> NisarSubsetSourceProductIdentityV2 {
        NisarSubsetSourceProductIdentityV2 {
            provider_id: provider_id.to_owned(),
            collection_id: collection_id.to_owned(),
            collection_profile_id: collection_profile_id.to_owned(),
            provider_product_id: "fixture-product".to_owned(),
            provider_product_key: "fixture-key".to_owned(),
            product_specification_version: "fixture-version".to_owned(),
            crid: "fixture-crid".to_owned(),
            quality_status: NisarSubsetQualityStatusV2::Provisional,
        }
    }

    #[test]
    fn exact_source_identity_owns_the_science_root() {
        let lband = identity(
            NISAR_PROVIDER_ID,
            NISAR_NATIVE_COLLECTION_ID,
            NISAR_PROFILE_ID,
        );
        let sband = identity(
            BHOONIDHI_PROVIDER_ID,
            BHOONIDHI_NATIVE_COLLECTION_ID,
            BHOONIDHI_PROFILE_ID,
        );
        assert_eq!(
            NisarScienceRoot::from_source_identity(&lband),
            Some(NisarScienceRoot::Lsar)
        );
        let validated = identity(
            NISAR_PROVIDER_ID,
            NISAR_VALIDATED_NATIVE_COLLECTION_ID,
            NISAR_VALIDATED_PROFILE_ID,
        );
        assert_eq!(
            NisarScienceRoot::from_source_identity(&validated),
            Some(NisarScienceRoot::Lsar)
        );
        assert_eq!(
            NisarScienceRoot::from_source_identity(&sband),
            Some(NisarScienceRoot::Ssar)
        );
        assert_eq!(NisarScienceRoot::Lsar.science_root(), "/science/LSAR");
        assert_eq!(NisarScienceRoot::Ssar.science_root(), "/science/SSAR");
        assert_eq!(NisarScienceRoot::Lsar.swath(), "LSAR_RSLC");
        assert_eq!(NisarScienceRoot::Ssar.swath(), "SSAR_RSLC");
    }

    #[test]
    fn mixed_or_unknown_source_identity_is_rejected() {
        let mixed = identity(
            BHOONIDHI_PROVIDER_ID,
            BHOONIDHI_NATIVE_COLLECTION_ID,
            NISAR_PROFILE_ID,
        );
        let unknown = identity("unknown.provider", "unknown.collection", "unknown.profile");
        assert_eq!(NisarScienceRoot::from_source_identity(&mixed), None);
        assert_eq!(NisarScienceRoot::from_source_identity(&unknown), None);
    }

    #[test]
    fn active_overlay_nisar_l_band_rslc_resolves_to_lsar_when_subset_enabled() {
        use insar_core::control_plane_overlay::{
            AllowlistedProviderEndpointId, NisarOverlayAvailability, NisarOverlayBand,
            NisarOverlayProductType, NisarOverlayTier, NisarProductOverlayEntry, OverlayOperation,
        };
        use insar_provider::asf::nisar_catalog::{
            apply_nisar_catalog_overlay, reset_nisar_catalog_to_embedded,
        };

        let custom = identity(
            NISAR_PROVIDER_ID,
            "C3999999999-ASF",
            "asf.nisar.l.rslc.future.v1",
        );
        assert_eq!(NisarScienceRoot::from_source_identity(&custom), None);

        let entry = NisarProductOverlayEntry {
            operation: OverlayOperation::Upsert,
            band: NisarOverlayBand::L,
            product_type: NisarOverlayProductType::Rslc,
            science_level: "L1".to_owned(),
            tier: NisarOverlayTier::Validated,
            short_name: "NISAR_L1_RSLC_FUTURE_V1".to_owned(),
            collection_concept_id: Some("C3999999999-ASF".to_owned()),
            availability: NisarOverlayAvailability::Available,
            provider_endpoint_id: AllowlistedProviderEndpointId::AsfCmrUmm,
            supports_client_subset_v2: true,
            crid: Some("P05036".to_owned()),
            product_specification_version: Some("1.6.0".to_owned()),
            profile_id: Some("asf.nisar.l.rslc.future.v1".to_owned()),
            temporal_start: Some("2026-10-21T00:00:00Z".to_owned()),
            temporal_end: None,
            deprecation_notice: None,
            notes: None,
        };
        apply_nisar_catalog_overlay(std::slice::from_ref(&entry)).unwrap();
        assert_eq!(
            NisarScienceRoot::from_source_identity(&custom),
            Some(NisarScienceRoot::Lsar)
        );
        reset_nisar_catalog_to_embedded();
        assert_eq!(NisarScienceRoot::from_source_identity(&custom), None);
    }
}
