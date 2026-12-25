//! Live NASA ASF CMR multi-product catalog & UMM-G metadata mappers for
//! NASA ARIA S1-GUNW and NASA-ISRO NISAR L-band / S-band science products.

use std::sync::{Arc, OnceLock, RwLock};

use insar_core::control_plane_overlay::{
    LocalizedText, NisarOverlayAvailability, NisarOverlayBand, NisarOverlayProductType,
    NisarOverlayTier, NisarProductOverlayEntry, OverlayOperation,
};
use serde_json::{json, Value};

use crate::catalog::{
    NISAR_COLLECTION_VERSION, NISAR_LOGICAL_DATASET, NISAR_NATIVE_COLLECTION_ID, NISAR_PROFILE_ID,
    NISAR_PROVIDER_ID, NISAR_QUALITY_STATUS, NISAR_RESOLVER_POLICY_ID,
    NISAR_VALIDATED_COLLECTION_VERSION, NISAR_VALIDATED_LOGICAL_DATASET,
    NISAR_VALIDATED_NATIVE_COLLECTION_ID, NISAR_VALIDATED_PROFILE_ID,
    NISAR_VALIDATED_QUALITY_STATUS,
};

/// Empty-state explanation when NASA CMR returns zero ARIA S1-GUNW granules.
pub const ARIA_S1_GUNW_EMPTY_REASON_ZH: &str =
    "当前研究区与时间窗口内暂无 NASA ARIA S1-GUNW 公开干涉产品（ARIA S1-GUNW 仅覆盖特定地震与构造形变任务帧，非全球连续覆盖）。";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NisarBand {
    L,
    S,
}

impl NisarBand {
    pub const fn code(self) -> &'static str {
        match self {
            Self::L => "L",
            Self::S => "S",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NisarProductType {
    Rslc,
    Gslc,
    Gcov,
    Gunw,
    Goff,
    Rifg,
    Runw,
    Roff,
    Sme2,
}

impl NisarProductType {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Rslc => "RSLC",
            Self::Gslc => "GSLC",
            Self::Gcov => "GCOV",
            Self::Gunw => "GUNW",
            Self::Goff => "GOFF",
            Self::Rifg => "RIFG",
            Self::Runw => "RUNW",
            Self::Roff => "ROFF",
            Self::Sme2 => "SME2",
        }
    }

    pub const fn science_level(self) -> &'static str {
        match self {
            Self::Rslc | Self::Rifg | Self::Runw | Self::Roff => "L1",
            Self::Gslc | Self::Gcov | Self::Gunw | Self::Goff => "L2",
            Self::Sme2 => "L3",
        }
    }

    pub const fn description_en(self) -> &'static str {
        match self {
            Self::Rslc => "Range Doppler Single Look Complex",
            Self::Gslc => "Geocoded Single Look Complex",
            Self::Gcov => "Geocoded Polarimetric Covariance",
            Self::Gunw => "Geocoded Unwrapped Interferogram",
            Self::Goff => "Geocoded Pixel Offsets",
            Self::Rifg => "Range Doppler Wrapped Interferogram",
            Self::Runw => "Range Doppler Unwrapped Interferogram",
            Self::Roff => "Range Doppler Pixel Offsets",
            Self::Sme2 => "Soil Moisture (E2E/L3)",
        }
    }

    pub const fn supports_client_subset_v2(self) -> bool {
        matches!(self, Self::Rslc)
    }

    pub fn from_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "RSLC" => Some(Self::Rslc),
            "GSLC" => Some(Self::Gslc),
            "GCOV" => Some(Self::Gcov),
            "GUNW" => Some(Self::Gunw),
            "GOFF" => Some(Self::Goff),
            "RIFG" => Some(Self::Rifg),
            "RUNW" => Some(Self::Runw),
            "ROFF" => Some(Self::Roff),
            "SME2" => Some(Self::Sme2),
            _ => None,
        }
    }

    pub const fn primary_l_band_selectable() -> &'static [Self] {
        &[Self::Rslc, Self::Gslc, Self::Gcov, Self::Gunw]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NisarReleaseTier {
    Validated,
    Provisional,
    AgencyStandard,
}

impl NisarReleaseTier {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Validated => "Validated",
            Self::Provisional => "Provisional",
            Self::AgencyStandard => "AgencyStandard",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NisarProductAvailability {
    LiveAsfCmr,
    LiveLimitedValidatedAsfCmr,
    PendingAgencyRelease,
    ProtectedBhoonidhiPortal,
}

impl NisarProductAvailability {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LiveAsfCmr => "live_asf_cmr",
            Self::LiveLimitedValidatedAsfCmr => "live_limited_validated_asf_cmr",
            Self::PendingAgencyRelease => "pending_agency_release",
            Self::ProtectedBhoonidhiPortal => "protected_bhoonidhi_portal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NisarProductCatalogEntry {
    pub band: NisarBand,
    pub product_type: NisarProductType,
    pub science_level: &'static str,
    pub tier: NisarReleaseTier,
    pub short_name: &'static str,
    pub collection_concept_id: Option<&'static str>,
    pub availability: NisarProductAvailability,
    pub provider_endpoint: &'static str,
    pub supports_client_subset_v2: bool,
    pub notes: &'static str,
}

/// Owned runtime catalog record enabling zero-restart hot-updates from a
/// verified control-plane overlay while preserving the compiled baseline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NisarProductCatalogRecord {
    pub band: NisarBand,
    pub product_type: NisarProductType,
    pub science_level: String,
    pub tier: NisarReleaseTier,
    pub short_name: String,
    pub collection_concept_id: Option<String>,
    pub availability: NisarProductAvailability,
    pub provider_endpoint: String,
    pub supports_client_subset_v2: bool,
    pub crid: Option<String>,
    pub product_specification_version: Option<String>,
    pub profile_id: Option<String>,
    pub temporal_start: Option<String>,
    pub temporal_end: Option<String>,
    pub deprecation_notice: Option<LocalizedText>,
    pub notes: String,
}

impl From<&NisarProductCatalogEntry> for NisarProductCatalogRecord {
    fn from(entry: &NisarProductCatalogEntry) -> Self {
        Self {
            band: entry.band,
            product_type: entry.product_type,
            science_level: entry.science_level.to_owned(),
            tier: entry.tier,
            short_name: entry.short_name.to_owned(),
            collection_concept_id: entry.collection_concept_id.map(str::to_owned),
            availability: entry.availability,
            provider_endpoint: entry.provider_endpoint.to_owned(),
            supports_client_subset_v2: entry.supports_client_subset_v2,
            crid: None,
            product_specification_version: None,
            profile_id: None,
            temporal_start: None,
            temporal_end: None,
            deprecation_notice: None,
            notes: entry.notes.to_owned(),
        }
    }
}

fn embedded_catalog_records() -> Vec<NisarProductCatalogRecord> {
    NISAR_MULTI_PRODUCT_CATALOG
        .iter()
        .map(NisarProductCatalogRecord::from)
        .collect()
}

fn active_catalog_slot() -> &'static RwLock<Arc<Vec<NisarProductCatalogRecord>>> {
    static ACTIVE: OnceLock<RwLock<Arc<Vec<NisarProductCatalogRecord>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| RwLock::new(Arc::new(embedded_catalog_records())))
}

fn test_baseline_slot() -> &'static RwLock<Option<Arc<Vec<NisarProductCatalogRecord>>>> {
    static TEST_BASE: OnceLock<RwLock<Option<Arc<Vec<NisarProductCatalogRecord>>>>> =
        OnceLock::new();
    TEST_BASE.get_or_init(|| RwLock::new(None))
}

fn current_base_records() -> Vec<NisarProductCatalogRecord> {
    if let Ok(guard) = test_baseline_slot().read() {
        if let Some(base) = guard.as_ref() {
            return (**base).clone();
        }
    }
    embedded_catalog_records()
}

/// Resolved runtime route/profile descriptor for an overlay-registered NISAR
/// L-band RSLC collection so Manual Workbench (`Dispatcher` / `AsfCatalogClient`)
/// and Agent (`nisar_catalog`) share one live source of truth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveNisarOverlayRouteSpec {
    pub profile_id: String,
    pub logical_dataset: String,
    pub provider_id: String,
    pub native_collection_id: String,
    pub short_name: String,
    pub quality_status: String,
    pub collection_version: String,
    pub resolver_policy_id: String,
    pub supports_client_subset_v2: bool,
    pub crid: Option<String>,
    pub product_specification_version: Option<String>,
}

fn build_active_nisar_rslc_spec(
    record: &NisarProductCatalogRecord,
) -> Option<ActiveNisarOverlayRouteSpec> {
    if record.band != NisarBand::L
        || record.product_type != NisarProductType::Rslc
        || matches!(
            record.availability,
            NisarProductAvailability::PendingAgencyRelease
                | NisarProductAvailability::ProtectedBhoonidhiPortal
        )
    {
        return None;
    }
    let native_collection_id = record.collection_concept_id.as_deref()?;
    let (default_profile, quality_status, collection_version) = match record.tier {
        NisarReleaseTier::Validated => (
            NISAR_VALIDATED_PROFILE_ID,
            NISAR_VALIDATED_QUALITY_STATUS,
            NISAR_VALIDATED_COLLECTION_VERSION,
        ),
        NisarReleaseTier::Provisional => (
            NISAR_PROFILE_ID,
            NISAR_QUALITY_STATUS,
            NISAR_COLLECTION_VERSION,
        ),
        NisarReleaseTier::AgencyStandard => return None,
    };
    Some(ActiveNisarOverlayRouteSpec {
        profile_id: record
            .profile_id
            .clone()
            .unwrap_or_else(|| default_profile.to_owned()),
        logical_dataset: derived_nisar_rslc_logical_dataset(record),
        provider_id: NISAR_PROVIDER_ID.to_owned(),
        native_collection_id: native_collection_id.to_owned(),
        short_name: record.short_name.clone(),
        quality_status: quality_status.to_owned(),
        collection_version: collection_version.to_owned(),
        resolver_policy_id: NISAR_RESOLVER_POLICY_ID.to_owned(),
        supports_client_subset_v2: record.supports_client_subset_v2,
        crid: record.crid.clone(),
        product_specification_version: record.product_specification_version.clone(),
    })
}

/// Return `true` when any active (compiled or overlay-registered) NISAR L-band
/// RSLC catalog record resolves to `profile_id` after applying the same tier
/// defaulting rules as [`build_active_nisar_rslc_spec`].
pub fn has_active_nisar_rslc_profile(profile_id: &str) -> bool {
    let active = nisar_product_catalog_active();
    active.iter().any(|entry| {
        build_active_nisar_rslc_spec(entry).is_some_and(|spec| spec.profile_id == profile_id)
    })
}

/// Resolve an active overlay-registered NISAR L-band RSLC route for Manual
/// Workbench typed catalogue search and dispatcher registration.
pub fn resolve_active_nisar_rslc_route(
    logical_dataset: &str,
    provider_id: &str,
    native_collection_id: &str,
) -> Option<ActiveNisarOverlayRouteSpec> {
    if provider_id != NISAR_PROVIDER_ID {
        return None;
    }
    let active = nisar_product_catalog_active();
    active.iter().find_map(|entry| {
        let spec = build_active_nisar_rslc_spec(entry)?;
        (spec.native_collection_id == native_collection_id
            && spec.logical_dataset == logical_dataset)
            .then_some(spec)
    })
}

/// Resolve an active overlay-registered NISAR L-band RSLC collection by CMR
/// concept ID and collection profile ID (for V2 subset planning, geolocation,
/// and HDF5 science-root resolution).
pub fn resolve_active_nisar_rslc_by_collection_and_profile(
    native_collection_id: &str,
    profile_id: &str,
) -> Option<ActiveNisarOverlayRouteSpec> {
    let active = nisar_product_catalog_active();
    active.iter().find_map(|entry| {
        let spec = build_active_nisar_rslc_spec(entry)?;
        (spec.native_collection_id == native_collection_id && spec.profile_id == profile_id)
            .then_some(spec)
    })
}

/// Resolve an active overlay-registered NISAR L-band RSLC collection by CMR
/// concept ID and short name (for direct scene freezing).
pub fn resolve_active_nisar_rslc_by_collection_and_short_name(
    native_collection_id: &str,
    short_name: &str,
) -> Option<ActiveNisarOverlayRouteSpec> {
    let active = nisar_product_catalog_active();
    active.iter().find_map(|entry| {
        let spec = build_active_nisar_rslc_spec(entry)?;
        (spec.native_collection_id == native_collection_id && spec.short_name == short_name)
            .then_some(spec)
    })
}

fn derived_nisar_rslc_logical_dataset(entry: &NisarProductCatalogRecord) -> String {
    if entry.collection_concept_id.as_deref() == Some(NISAR_VALIDATED_NATIVE_COLLECTION_ID)
        || (entry.tier == NisarReleaseTier::Validated
            && entry.profile_id.as_deref() == Some(NISAR_VALIDATED_PROFILE_ID))
    {
        return NISAR_VALIDATED_LOGICAL_DATASET.to_owned();
    }
    if entry.collection_concept_id.as_deref() == Some(NISAR_NATIVE_COLLECTION_ID)
        || (entry.tier == NisarReleaseTier::Provisional
            && entry.profile_id.as_deref() == Some(NISAR_PROFILE_ID))
    {
        return NISAR_LOGICAL_DATASET.to_owned();
    }
    if let Some(profile) = entry.profile_id.as_deref() {
        let bare = profile.strip_prefix("asf.").unwrap_or(profile);
        return format!("sar.{bare}");
    }
    match entry.tier {
        NisarReleaseTier::Validated => NISAR_VALIDATED_LOGICAL_DATASET.to_owned(),
        NisarReleaseTier::Provisional => NISAR_LOGICAL_DATASET.to_owned(),
        NisarReleaseTier::AgencyStandard => "sar.nisar.s.ssar.rslc.v1".to_owned(),
    }
}

/// Return the live (non-deprecated) NISAR L-band RSLC Validated and Provisional
/// route specs in active catalog order so the combined Manual Workbench route
/// honors control-plane deprecations and collection replacements.
pub fn active_nisar_rslc_tier_specs_for_combined() -> (
    Vec<ActiveNisarOverlayRouteSpec>,
    Vec<ActiveNisarOverlayRouteSpec>,
) {
    let active = nisar_product_catalog_active();
    let mut validated = Vec::new();
    let mut provisional = Vec::new();
    for entry in active.iter() {
        let Some(spec) = build_active_nisar_rslc_spec(entry) else {
            continue;
        };
        match entry.tier {
            NisarReleaseTier::Validated => validated.push(spec),
            NisarReleaseTier::Provisional => provisional.push(spec),
            NisarReleaseTier::AgencyStandard => {}
        }
    }
    (validated, provisional)
}

/// Look up an active NISAR L-band RSLC catalog record by `logical_dataset`,
/// returning `true` when `logical_dataset` is registered in the live active catalog.
pub fn is_active_nisar_rslc_logical_dataset(logical_dataset: &str) -> bool {
    let active = nisar_product_catalog_active();
    active.iter().any(|entry| {
        entry.band == NisarBand::L
            && entry.product_type == NisarProductType::Rslc
            && !matches!(
                entry.availability,
                NisarProductAvailability::PendingAgencyRelease
                    | NisarProductAvailability::ProtectedBhoonidhiPortal
            )
            && derived_nisar_rslc_logical_dataset(entry) == logical_dataset
    })
}

/// Return the live active NISAR catalog snapshot (`O(1)` `Arc` clone).
pub fn nisar_product_catalog_active() -> Arc<Vec<NisarProductCatalogRecord>> {
    match active_catalog_slot().read() {
        Ok(guard) => Arc::clone(&guard),
        Err(poisoned) => Arc::clone(&poisoned.into_inner()),
    }
}

/// Reset the active NISAR catalog back to the compiled baseline (or the active
/// test baseline override if installed).
pub fn reset_nisar_catalog_to_embedded() {
    let base = Arc::new(current_base_records());
    let mut guard = match active_catalog_slot().write() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    *guard = base;
}

/// Test-harness helper simulating an older client build compiled with
/// `PROVISIONAL`-only L-band collections (`P05023`) and zero `VALIDATED` entries.
#[doc(hidden)]
pub fn install_test_baseline_provisional_only() {
    let prov_only: Vec<NisarProductCatalogRecord> = embedded_catalog_records()
        .into_iter()
        .filter(|entry| !(entry.band == NisarBand::L && entry.tier == NisarReleaseTier::Validated))
        .collect();
    let arc = Arc::new(prov_only);
    {
        let mut base = match test_baseline_slot().write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *base = Some(Arc::clone(&arc));
    }
    let mut active = match active_catalog_slot().write() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    *active = arc;
}

/// Clear the test baseline override and restore the compiled embedded catalog.
#[doc(hidden)]
pub fn clear_test_baseline_override() {
    {
        let mut base = match test_baseline_slot().write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *base = None;
    }
    reset_nisar_catalog_to_embedded();
}

/// Apply verified control-plane overlay entries on top of the immutable
/// baseline and atomically swap the live active catalog snapshot.
/// Stage a verified overlay catalog snapshot without mutating the active global slot.
pub fn stage_nisar_catalog_overlay(
    entries: &[NisarProductOverlayEntry],
) -> (Arc<Vec<NisarProductCatalogRecord>>, usize) {
    let mut merged = current_base_records();
    let mut applied = 0usize;

    for overlay in entries {
        let band = match overlay.band {
            NisarOverlayBand::L => NisarBand::L,
            NisarOverlayBand::S => NisarBand::S,
        };
        let product_type = match overlay.product_type {
            NisarOverlayProductType::Rslc => NisarProductType::Rslc,
            NisarOverlayProductType::Gslc => NisarProductType::Gslc,
            NisarOverlayProductType::Gcov => NisarProductType::Gcov,
            NisarOverlayProductType::Gunw => NisarProductType::Gunw,
            NisarOverlayProductType::Goff => NisarProductType::Goff,
            NisarOverlayProductType::Rifg => NisarProductType::Rifg,
            NisarOverlayProductType::Runw => NisarProductType::Runw,
            NisarOverlayProductType::Roff => NisarProductType::Roff,
            NisarOverlayProductType::Sme2 => NisarProductType::Sme2,
        };
        let tier = match overlay.tier {
            NisarOverlayTier::Validated => NisarReleaseTier::Validated,
            NisarOverlayTier::Provisional => NisarReleaseTier::Provisional,
            NisarOverlayTier::AgencyStandard => NisarReleaseTier::AgencyStandard,
        };
        let availability = match overlay.availability {
            NisarOverlayAvailability::Available | NisarOverlayAvailability::LiveAsfCmr => {
                NisarProductAvailability::LiveAsfCmr
            }
            NisarOverlayAvailability::LiveLimitedValidatedAsfCmr => {
                NisarProductAvailability::LiveLimitedValidatedAsfCmr
            }
            NisarOverlayAvailability::PendingAgencyRelease
            | NisarOverlayAvailability::Deprecated => {
                NisarProductAvailability::PendingAgencyRelease
            }
            NisarOverlayAvailability::ProtectedBhoonidhiPortal => {
                NisarProductAvailability::ProtectedBhoonidhiPortal
            }
        };
        let endpoint = overlay.provider_endpoint_id.endpoint_url().to_owned();

        let existing_idx = merged.iter().position(|r| {
            r.band == band
                && r.product_type == product_type
                && r.tier == tier
                && r.short_name.eq_ignore_ascii_case(&overlay.short_name)
        });

        match overlay.operation {
            OverlayOperation::Deprecate => {
                if let Some(idx) = existing_idx {
                    merged[idx].availability = NisarProductAvailability::PendingAgencyRelease;
                    merged[idx].deprecation_notice = overlay.deprecation_notice.clone();
                    if let Some(end) = &overlay.temporal_end {
                        merged[idx].temporal_end = Some(end.clone());
                    }
                    applied += 1;
                }
            }
            OverlayOperation::Upsert => {
                let record = NisarProductCatalogRecord {
                    band,
                    product_type,
                    science_level: overlay.science_level.clone(),
                    tier,
                    short_name: overlay.short_name.clone(),
                    collection_concept_id: overlay.collection_concept_id.clone(),
                    availability,
                    provider_endpoint: endpoint,
                    supports_client_subset_v2: overlay.supports_client_subset_v2,
                    crid: overlay.crid.clone(),
                    product_specification_version: overlay.product_specification_version.clone(),
                    profile_id: overlay.profile_id.clone(),
                    temporal_start: overlay.temporal_start.clone(),
                    temporal_end: overlay.temporal_end.clone(),
                    deprecation_notice: overlay.deprecation_notice.clone(),
                    notes: overlay.notes.clone().unwrap_or_default(),
                };
                if let Some(idx) = existing_idx {
                    merged[idx] = record;
                } else {
                    // Place newly registered Validated entries ahead of Provisional
                    // entries of the same product type so primary order stays deterministic.
                    let insert_at = if tier == NisarReleaseTier::Validated {
                        merged
                            .iter()
                            .position(|r| r.band == band && r.product_type == product_type)
                            .unwrap_or(merged.len())
                    } else {
                        merged.len()
                    };
                    merged.insert(insert_at, record);
                }
                applied += 1;
            }
        }
    }

    (Arc::new(merged), applied)
}

/// Infallibly commit a pre-staged overlay catalog snapshot into the active slot.
pub fn commit_nisar_catalog(snapshot: Arc<Vec<NisarProductCatalogRecord>>) {
    let mut guard = match active_catalog_slot().write() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    *guard = snapshot;
}

pub fn apply_nisar_catalog_overlay(entries: &[NisarProductOverlayEntry]) -> Result<usize, String> {
    let (snapshot, applied) = stage_nisar_catalog_overlay(entries);
    commit_nisar_catalog(snapshot);
    Ok(applied)
}

const ASF_CMR_UMM_URL: &str = "https://cmr.earthdata.nasa.gov/search/granules.umm_json";
const BHOONIDHI_SEARCH_ENDPOINT: &str = "https://bhoonidhi-api.nrsc.gov.in/data/search";

/// Live-verified (2026-12-23) catalog of NASA ASF L-band and ISRO Bhoonidhi S-band
/// NISAR collections across Level-1, Level-2, and Level-3 products.
pub const NISAR_MULTI_PRODUCT_CATALOG: &[NisarProductCatalogEntry] = &[
    // L-band Validated collections on ASF CMR
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Rslc,
        science_level: "L1",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L1_RSLC_V1",
        collection_concept_id: Some("C3622236985-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: true,
        notes: "Validated L-SAR L1 RSLC on NASA ASF CMR (~86.3k granules, 2025-09..2026-12 verified 2026-12-23, CRID P05036).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Gslc,
        science_level: "L2",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L2_GSLC_V1",
        collection_concept_id: Some("C3622244601-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Validated L-SAR L2 GSLC on NASA ASF CMR (~87.2k granules, 2025-09..2026-12 verified 2026-12-23, CRID P05036).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Gcov,
        science_level: "L2",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L2_GCOV_V1",
        collection_concept_id: Some("C3622241360-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Validated L-SAR L2 GCOV on NASA ASF CMR (~88.1k granules, 2025-09..2026-12 verified 2026-12-23, CRID P05036).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Gunw,
        science_level: "L2",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L2_GUNW_V1",
        collection_concept_id: Some("C3622247503-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Validated L-SAR L2 GUNW on NASA ASF CMR (~50.4k granules, 2025-09..2026-12 verified 2026-12-23, CRID P05036).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Goff,
        science_level: "L2",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L2_GOFF_V1",
        collection_concept_id: Some("C3622250865-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Validated L-SAR L2 GOFF on NASA ASF CMR (~13.6k granules, 2025-10..2026-12 verified 2026-12-23, CRID P05036).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Rifg,
        science_level: "L1",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L1_RIFG_V1",
        collection_concept_id: Some("C3622229381-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Validated L-SAR L1 RIFG on NASA ASF CMR (~13.4k granules, 2025-10..2026-12 verified 2026-12-23, CRID P05036).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Runw,
        science_level: "L1",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L1_RUNW_V1",
        collection_concept_id: Some("C3622237369-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Validated L-SAR L1 RUNW on NASA ASF CMR (~13.4k granules, 2025-10..2026-12 verified 2026-12-23, CRID P05036).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Roff,
        science_level: "L1",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L1_ROFF_V1",
        collection_concept_id: Some("C3622241997-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Validated L-SAR L1 ROFF on NASA ASF CMR (~13.6k granules, 2025-10..2026-12 verified 2026-12-23, CRID P05036).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Sme2,
        science_level: "L3",
        tier: NisarReleaseTier::Validated,
        short_name: "NISAR_L3_SME2_V1",
        collection_concept_id: None,
        availability: NisarProductAvailability::PendingAgencyRelease,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Validated NISAR_L3_SME2_V1 not yet published on CMR (0 hits 2026-12-23); use Provisional (active with P05036).",
    },
    // L-band Provisional collections on ASF CMR
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Rslc,
        science_level: "L1",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L1_RSLC_PROVISIONAL_V1",
        collection_concept_id: Some("C2853145197-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: true,
        notes: "Provisional L-SAR L1 RSLC on NASA ASF CMR (~164.9k granules, 2025-10..2026-10-21, CRID P05023; superseded by Validated).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Gslc,
        science_level: "L2",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L2_GSLC_PROVISIONAL_V1",
        collection_concept_id: Some("C2854332392-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Provisional L-SAR L2 GSLC on NASA ASF CMR (~162.9k granules, 2025-10..2026-10-21, CRID P05023; superseded by Validated).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Gcov,
        science_level: "L2",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L2_GCOV_PROVISIONAL_V1",
        collection_concept_id: Some("C2854338529-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Provisional L-SAR L2 GCOV on NASA ASF CMR (~163.7k granules, 2025-10..2026-10-21, CRID P05023; superseded by Validated).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Gunw,
        science_level: "L2",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L2_GUNW_PROVISIONAL_V1",
        collection_concept_id: Some("C2854335566-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Provisional L-SAR L2 GUNW on NASA ASF CMR (~94.2k granules, 2025-10..2026-10-09, CRID P05023; superseded by Validated).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Goff,
        science_level: "L2",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L2_GOFF_PROVISIONAL_V1",
        collection_concept_id: Some("C2854341702-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Provisional L-SAR L2 GOFF on NASA ASF CMR (~27.7k granules, 2025-10..2026-10-09, CRID P05023; superseded by Validated).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Rifg,
        science_level: "L1",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L1_RIFG_PROVISIONAL_V1",
        collection_concept_id: Some("C2853147928-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Provisional L-SAR L1 RIFG on NASA ASF CMR (~27.2k granules, 2025-10..2026-10-09, CRID P05023; superseded by Validated).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Runw,
        science_level: "L1",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L1_RUNW_PROVISIONAL_V1",
        collection_concept_id: Some("C2853153429-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Provisional L-SAR L1 RUNW on NASA ASF CMR (~27.2k granules, 2025-10..2026-10-09, CRID P05023; superseded by Validated).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Roff,
        science_level: "L1",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L1_ROFF_PROVISIONAL_V1",
        collection_concept_id: Some("C2853156054-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Provisional L-SAR L1 ROFF on NASA ASF CMR (~27.7k granules, 2025-10..2026-10-09, CRID P05023; superseded by Validated).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::L,
        product_type: NisarProductType::Sme2,
        science_level: "L3",
        tier: NisarReleaseTier::Provisional,
        short_name: "NISAR_L3_SME2_PROVISIONAL_V1",
        collection_concept_id: Some("C2854344945-ASF"),
        availability: NisarProductAvailability::LiveAsfCmr,
        provider_endpoint: ASF_CMR_UMM_URL,
        supports_client_subset_v2: false,
        notes: "Provisional L-SAR L3 Soil Moisture on NASA ASF CMR (~293.7k granules, 2025-10..2026-12-19 verified 2026-12-23, CRID P05036).",
    },
    // S-band collections via ISRO NRSC Bhoonidhi STAC
    NisarProductCatalogEntry {
        band: NisarBand::S,
        product_type: NisarProductType::Rslc,
        science_level: "L1",
        tier: NisarReleaseTier::AgencyStandard,
        short_name: "NISAR_SSAR_RSLC",
        collection_concept_id: None,
        availability: NisarProductAvailability::ProtectedBhoonidhiPortal,
        provider_endpoint: BHOONIDHI_SEARCH_ENDPOINT,
        supports_client_subset_v2: true,
        notes: "ISRO Bhoonidhi S-SAR L1 RSLC STAC route; requires Bhoonidhi user session (HTTP 401 anonymous).",
    },
    NisarProductCatalogEntry {
        band: NisarBand::S,
        product_type: NisarProductType::Gslc,
        science_level: "L2",
        tier: NisarReleaseTier::AgencyStandard,
        short_name: "NISAR_SSAR_GSLC",
        collection_concept_id: None,
        availability: NisarProductAvailability::PendingAgencyRelease,
        provider_endpoint: BHOONIDHI_SEARCH_ENDPOINT,
        supports_client_subset_v2: false,
        notes: "ISRO S-SAR L2 GSLC not publicly mirrored on NASA ASF CMR; pending ISRO Bhoonidhi public release.",
    },
    NisarProductCatalogEntry {
        band: NisarBand::S,
        product_type: NisarProductType::Gcov,
        science_level: "L2",
        tier: NisarReleaseTier::AgencyStandard,
        short_name: "NISAR_SSAR_GCOV",
        collection_concept_id: None,
        availability: NisarProductAvailability::PendingAgencyRelease,
        provider_endpoint: BHOONIDHI_SEARCH_ENDPOINT,
        supports_client_subset_v2: false,
        notes: "ISRO S-SAR L2 GCOV not publicly mirrored on NASA ASF CMR; pending ISRO Bhoonidhi public release.",
    },
    NisarProductCatalogEntry {
        band: NisarBand::S,
        product_type: NisarProductType::Gunw,
        science_level: "L2",
        tier: NisarReleaseTier::AgencyStandard,
        short_name: "NISAR_SSAR_GUNW",
        collection_concept_id: None,
        availability: NisarProductAvailability::PendingAgencyRelease,
        provider_endpoint: BHOONIDHI_SEARCH_ENDPOINT,
        supports_client_subset_v2: false,
        notes: "ISRO S-SAR L2 GUNW not publicly mirrored on NASA ASF CMR; pending ISRO Bhoonidhi public release.",
    },
];

pub fn nisar_product_catalog() -> &'static [NisarProductCatalogEntry] {
    NISAR_MULTI_PRODUCT_CATALOG
}

pub fn lookup_nisar_l_band_entries_active(
    product_type: NisarProductType,
) -> Vec<NisarProductCatalogRecord> {
    nisar_product_catalog_active()
        .iter()
        .filter(|entry| {
            entry.band == NisarBand::L
                && entry.product_type == product_type
                && !matches!(
                    entry.availability,
                    NisarProductAvailability::PendingAgencyRelease
                )
        })
        .cloned()
        .collect()
}

pub fn lookup_nisar_l_band_entries(
    product_type: NisarProductType,
) -> Vec<NisarProductCatalogRecord> {
    lookup_nisar_l_band_entries_active(product_type)
}

/// Resolve a user/API token (e.g. `GCOV`, `NISAR_GSLC`, `NISAR_L2_GUNW_V1`, `SME2`)
/// into the matching ASF CMR collection short name(s) from the live active catalog.
pub fn resolve_nisar_l_band_cmr_short_names(raw: &str) -> Option<(NisarProductType, Vec<String>)> {
    resolve_nisar_l_band_cmr_short_names_for_tiers(raw, true, true)
}

/// Resolve a user/API token into matching L-band ASF CMR collection short name(s)
/// from the live active catalog, optionally filtered by release tier (Validated V1
/// and/or Provisional). If both flags are `false`, falls back to including both tiers.
pub fn resolve_nisar_l_band_cmr_short_names_for_tiers(
    raw: &str,
    include_validated: bool,
    include_provisional: bool,
) -> Option<(NisarProductType, Vec<String>)> {
    let (allow_val, allow_prov) = if !include_validated && !include_provisional {
        (true, true)
    } else {
        (include_validated, include_provisional)
    };
    let normalized = raw.trim().to_ascii_uppercase();
    let active = nisar_product_catalog_active();
    if let Some(exact) = active.iter().find(|entry| {
        entry.band == NisarBand::L
            && !matches!(
                entry.availability,
                NisarProductAvailability::PendingAgencyRelease
            )
            && entry.short_name.eq_ignore_ascii_case(&normalized)
    }) {
        return Some((exact.product_type, vec![exact.short_name.clone()]));
    }

    let candidate_code = normalized
        .strip_prefix("NISAR_L1_")
        .or_else(|| normalized.strip_prefix("NISAR_L2_"))
        .or_else(|| normalized.strip_prefix("NISAR_L3_"))
        .or_else(|| normalized.strip_prefix("NISAR_L_"))
        .or_else(|| normalized.strip_prefix("NISAR_"))
        .unwrap_or(normalized.as_str());
    let candidate_code = candidate_code
        .strip_suffix("_PROVISIONAL_V1")
        .or_else(|| candidate_code.strip_suffix("_V1"))
        .unwrap_or(candidate_code);

    let product_type = NisarProductType::from_code(candidate_code)?;
    let filtered: Vec<String> = active
        .iter()
        .filter(|entry| {
            entry.band == NisarBand::L
                && entry.product_type == product_type
                && !matches!(
                    entry.availability,
                    NisarProductAvailability::PendingAgencyRelease
                )
        })
        .filter(|entry| match entry.tier {
            NisarReleaseTier::Validated => allow_val,
            NisarReleaseTier::Provisional => allow_prov,
            NisarReleaseTier::AgencyStandard => true,
        })
        .map(|entry| entry.short_name.clone())
        .collect();
    // Never silently fall back to Provisional when the caller explicitly requested
    // Validated-only (e.g. SME2 has no published Validated collection on CMR yet).
    Some((product_type, filtered))
}

/// Strictly filter parsed NISAR items against the requested release tiers.
/// When both flags are `false`, falls back to allowing both tiers.
pub fn filter_nisar_items_by_release_tier(
    items: Vec<Value>,
    include_validated: bool,
    include_provisional: bool,
) -> Vec<Value> {
    let (allow_val, allow_prov) = if !include_validated && !include_provisional {
        (true, true)
    } else {
        (include_validated, include_provisional)
    };
    items
        .into_iter()
        .filter(
            |item| match item.get("release_tier").and_then(Value::as_str) {
                Some("validated") => allow_val,
                Some("provisional") => allow_prov,
                _ => true,
            },
        )
        .collect()
}

pub fn build_cmr_umm_search_url(
    short_names: &[&str],
    bbox: [f64; 4],
    temporal: Option<(&str, &str)>,
    page_size: usize,
) -> String {
    build_cmr_umm_search_url_with_orbit(short_names, bbox, temporal, None, page_size)
}

/// Build a NASA CMR UMM-G search URL across one or more collection short names,
/// optionally pushing `ASCENDING_DESCENDING` orbit direction filtering server-side.
pub fn build_cmr_umm_search_url_with_orbit(
    short_names: &[&str],
    bbox: [f64; 4],
    temporal: Option<(&str, &str)>,
    flight_direction: Option<&str>,
    page_size: usize,
) -> String {
    let mut url = String::from(ASF_CMR_UMM_URL);
    url.push('?');
    let mut first = true;
    for short_name in short_names {
        if !first {
            url.push('&');
        }
        first = false;
        if short_names.len() == 1 {
            url.push_str("short_name=");
        } else {
            url.push_str("short_name[]=");
        }
        url.push_str(short_name);
    }
    url.push_str(&format!(
        "&bounding_box={},{},{},{}&page_size={}&sort_key=-start_date",
        bbox[0],
        bbox[1],
        bbox[2],
        bbox[3],
        page_size.clamp(1, 100)
    ));
    if let Some((start_raw, end_raw)) = temporal {
        let s = start_raw.trim();
        let e = end_raw.trim();
        if !s.is_empty() && !e.is_empty() {
            let s_temporal = if s.contains('T') {
                s.to_owned()
            } else {
                format!("{s}T00:00:00Z")
            };
            let e_temporal = if e.contains('T') {
                e.to_owned()
            } else {
                format!("{e}T23:59:59Z")
            };
            url.push_str(&format!("&temporal={s_temporal},{e_temporal}"));
        }
    }
    if let Some(dir) = flight_direction.map(|v| v.trim().to_ascii_uppercase()) {
        if dir == "ASCENDING" || dir == "DESCENDING" {
            url.push_str(&format!("&attribute[]=string,ASCENDING_DESCENDING,{dir}"));
        }
    }
    url
}

pub(crate) fn canonical_nisar_acquisition_key(granule_id: &str) -> Option<String> {
    let stem = granule_id.strip_suffix(".h5").unwrap_or(granule_id);
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.first().copied() != Some("NISAR") || parts.len() <= 5 {
        return None;
    }
    let crid_idx = parts
        .iter()
        .enumerate()
        .skip(4)
        .rev()
        .find(|(_, part)| crate::catalog::is_valid_nisar_crid(part))
        .map(|(idx, _)| idx)?;
    Some(parts[..crid_idx].join("_"))
}

fn nisar_tier_priority(item: &Value) -> u8 {
    match item.get("release_tier").and_then(Value::as_str) {
        Some("validated") => 3,
        Some("agency_standard") => 2,
        Some("provisional") => 1,
        _ => 0,
    }
}

/// Deduplicate NISAR granules across multi-page and multi-tier (Validated + Provisional)
/// queries while preserving relative order and preferring Validated over Provisional
/// when the same logical acquisition appears in both collections.
///
/// Distinct bandwidth/mode/coverage granules sharing a start time (for example
/// `4005_DHDH_A` partial vs `2005_DHDH_M` full frames) remain separate items because
/// their pre-CRID granule stems differ.
pub fn deduplicate_nisar_items(items: Vec<Value>) -> Vec<Value> {
    use std::collections::HashMap;

    let mut out: Vec<Value> = Vec::with_capacity(items.len());
    let mut by_concept: HashMap<String, usize> = HashMap::new();
    let mut by_acq: HashMap<String, usize> = HashMap::new();

    for item in items {
        let concept_key = item
            .get("concept_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let acq_key = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(canonical_nisar_acquisition_key);

        let existing_idx = concept_key
            .as_deref()
            .and_then(|k| by_concept.get(k).copied())
            .or_else(|| acq_key.as_deref().and_then(|k| by_acq.get(k).copied()));

        if let Some(idx) = existing_idx {
            if nisar_tier_priority(&item) > nisar_tier_priority(&out[idx]) {
                out[idx] = item;
                if let Some(k) = concept_key {
                    by_concept.insert(k, idx);
                }
                if let Some(k) = acq_key {
                    by_acq.insert(k, idx);
                }
            }
            continue;
        }

        let idx = out.len();
        out.push(item);
        if let Some(k) = concept_key {
            by_concept.insert(k, idx);
        }
        if let Some(k) = acq_key {
            by_acq.insert(k, idx);
        }
    }

    out
}

pub fn umm_granule_identifier<'a>(umm: &'a Value, id_type: &str) -> Option<&'a str> {
    umm.pointer("/DataGranule/Identifiers")?
        .as_array()?
        .iter()
        .find(|entry| entry.get("IdentifierType").and_then(Value::as_str) == Some(id_type))
        .and_then(|entry| entry.get("Identifier").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn umm_additional_attr<'a>(umm: &'a Value, attr_name: &str) -> Option<&'a str> {
    umm.get("AdditionalAttributes")?
        .as_array()?
        .iter()
        .find(|attr| attr.get("Name").and_then(Value::as_str) == Some(attr_name))
        .and_then(|attr| attr.get("Values"))
        .and_then(Value::as_array)
        .and_then(|vals| vals.first())
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Closes a ring of UMM-G `Points` and returns its `[lon, lat]` coordinates.
fn umm_ring(points: &Value) -> Vec<Value> {
    let mut ring: Vec<Value> = Vec::new();
    let Some(points) = points.as_array() else {
        return ring;
    };
    for pt in points {
        if let (Some(lon), Some(lat)) = (
            pt.get("Longitude").and_then(Value::as_f64),
            pt.get("Latitude").and_then(Value::as_f64),
        ) {
            ring.push(json!([lon, lat]));
        }
    }
    if ring.len() >= 3 && ring.first() != ring.last() {
        if let Some(first) = ring.first().cloned() {
            ring.push(first);
        }
    }
    if ring.len() >= 4 {
        ring
    } else {
        Vec::new()
    }
}

/// Wraps a longitude into `[-180.0, 180.0]`, preserving `-180.0` / `180.0` endpoints.
fn wrap_lon_180(lon: f64) -> f64 {
    let mut v = (lon + 180.0).rem_euclid(360.0) - 180.0;
    if v == -180.0 && lon > 0.0 {
        v = 180.0;
    }
    v
}

/// Unwraps consecutive ring vertices so no edge jumps more than 180° in longitude.
fn unwrap_lon_ring(ring: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut out = Vec::with_capacity(ring.len());
    let Some(first) = ring.first().copied() else {
        return out;
    };
    out.push(first);
    for pt in ring.iter().skip(1) {
        let prev_lon = out.last().map(|p| p[0]).unwrap_or(first[0]);
        let mut lon = pt[0];
        while lon - prev_lon > 180.0 {
            lon -= 360.0;
        }
        while lon - prev_lon < -180.0 {
            lon += 360.0;
        }
        out.push([lon, pt[1]]);
    }
    out
}

/// Clips a closed ring in unwrapped coordinates against `x <= cut` (or `x >= cut`).
fn clip_ring_lon_half_plane(ring: &[[f64; 2]], cut: f64, keep_le: bool) -> Vec<[f64; 2]> {
    if ring.len() < 4 {
        return Vec::new();
    }
    let open = &ring[..ring.len() - 1];
    let inside = |x: f64| if keep_le { x <= cut } else { x >= cut };
    let intersect = |a: [f64; 2], b: [f64; 2]| -> [f64; 2] {
        let dx = b[0] - a[0];
        if dx.abs() <= f64::EPSILON {
            return [cut, a[1]];
        }
        let t = ((cut - a[0]) / dx).clamp(0.0, 1.0);
        [cut, a[1] + (b[1] - a[1]) * t]
    };
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(open.len() + 2);
    for i in 0..open.len() {
        let curr = open[i];
        let prev = open[(i + open.len() - 1) % open.len()];
        let curr_in = inside(curr[0]);
        let prev_in = inside(prev[0]);
        if curr_in {
            if !prev_in {
                let hit = intersect(prev, curr);
                if out.last().copied() != Some(hit) {
                    out.push(hit);
                }
            }
            if out.last().copied() != Some(curr) {
                out.push(curr);
            }
        } else if prev_in {
            let hit = intersect(prev, curr);
            if out.last().copied() != Some(hit) {
                out.push(hit);
            }
        }
    }
    if out.len() >= 3 && out.first() != out.last() {
        if let Some(first) = out.first().copied() {
            out.push(first);
        }
    }
    if out.len() < 4 {
        return Vec::new();
    }
    let min_x = out.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let max_x = out.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
    let min_y = out.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let max_y = out.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
    if max_x - min_x <= 1e-12 || max_y - min_y <= 1e-12 {
        return Vec::new();
    }
    out
}

fn ring_pts_to_json(ring: &[[f64; 2]]) -> Vec<Value> {
    ring.iter().map(|p| json!([p[0], p[1]])).collect()
}

fn json_ring_to_pts(ring: &[Value]) -> Vec<[f64; 2]> {
    ring.iter()
        .filter_map(|pt| {
            let lon = pt.get(0).and_then(Value::as_f64)?;
            let lat = pt.get(1).and_then(Value::as_f64)?;
            (lon.is_finite() && lat.is_finite()).then_some([lon, lat])
        })
        .collect()
}

/// Splits a polygon (outer + holes) at ±180° when it crosses the antimeridian
/// so every emitted GeoJSON polygon stays strictly within `[-180, 180]`.
fn split_polygon_at_antimeridian(outer: &[[f64; 2]], holes: &[Vec<[f64; 2]>]) -> Vec<Vec<Value>> {
    let mut unwrapped_outer = unwrap_lon_ring(outer);
    if unwrapped_outer.len() < 4 {
        return Vec::new();
    }
    let mut min_lon = unwrapped_outer
        .iter()
        .map(|p| p[0])
        .fold(f64::INFINITY, f64::min);
    let mut max_lon = unwrapped_outer
        .iter()
        .map(|p| p[0])
        .fold(f64::NEG_INFINITY, f64::max);

    // Normalize pure single-hemisphere shifted intervals (e.g. UTM60 [174, 180]
    // encoded with -180.0 as vertex 0, giving [-186, -180], or UTM01 giving [180, 186])
    // back into canonical [-180.0, 180.0].
    if max_lon <= -180.0 {
        for p in &mut unwrapped_outer {
            p[0] += 360.0;
        }
        min_lon += 360.0;
        max_lon += 360.0;
    } else if min_lon >= 180.0 {
        for p in &mut unwrapped_outer {
            p[0] -= 360.0;
        }
        min_lon -= 360.0;
        max_lon -= 360.0;
    }

    let mid = (min_lon + max_lon) * 0.5;
    let unwrapped_holes: Vec<Vec<[f64; 2]>> = holes
        .iter()
        .filter(|h| h.len() >= 4)
        .map(|h| {
            let mut uh = unwrap_lon_ring(h);
            // Align hole into the same unwrapped longitude frame as the outer ring.
            if let Some(first_x) = uh.first().map(|p| p[0]) {
                let k = ((mid - first_x) / 360.0).round() * 360.0;
                if k != 0.0 {
                    for p in &mut uh {
                        p[0] += k;
                    }
                }
            }
            uh
        })
        .collect();

    let cut = if min_lon < 180.0 && max_lon > 180.0 {
        Some((180.0, 0.0, -360.0))
    } else if min_lon < -180.0 && max_lon > -180.0 {
        Some((-180.0, 360.0, 0.0))
    } else {
        None
    };

    let Some((cut_lon, left_shift, right_shift)) = cut else {
        // Emit `unwrapped_outer` (clamped into [-180, 180]) rather than raw `outer`
        // so boundary-touching mixed-sign rings like [174, -180] stay [174, 180] (6° wide)
        // instead of wrapping into [-180, 174] (354° wide across Asia).
        let clamped_outer: Vec<[f64; 2]> = unwrapped_outer
            .iter()
            .map(|p| [p[0].clamp(-180.0, 180.0), p[1]])
            .collect();
        let mut rings = vec![Value::Array(ring_pts_to_json(&clamped_outer))];
        for uh in &unwrapped_holes {
            let clamped_hole: Vec<[f64; 2]> = uh
                .iter()
                .map(|p| [p[0].clamp(-180.0, 180.0), p[1]])
                .collect();
            if clamped_hole.len() >= 4 {
                rings.push(Value::Array(ring_pts_to_json(&clamped_hole)));
            }
        }
        return vec![rings];
    };

    let mut out = Vec::with_capacity(2);
    for (keep_le, shift) in [(true, left_shift), (false, right_shift)] {
        let mut clipped_outer = clip_ring_lon_half_plane(&unwrapped_outer, cut_lon, keep_le);
        if clipped_outer.is_empty() {
            continue;
        }
        for p in &mut clipped_outer {
            p[0] = (p[0] + shift).clamp(-180.0, 180.0);
        }
        let mut rings = vec![Value::Array(ring_pts_to_json(&clipped_outer))];
        // Inset clipped holes slightly off the seam so they never share a collinear
        // boundary segment with the clipped exterior ring (keeps simple-feature topology valid).
        let hole_cut = if keep_le {
            cut_lon - 1e-9
        } else {
            cut_lon + 1e-9
        };
        for uh in &unwrapped_holes {
            let mut ch = clip_ring_lon_half_plane(uh, hole_cut, keep_le);
            if !ch.is_empty() {
                for p in &mut ch {
                    p[0] = (p[0] + shift).clamp(-180.0, 180.0);
                }
                rings.push(Value::Array(ring_pts_to_json(&ch)));
            }
        }
        out.push(rings);
    }
    out
}

/// Computes the tightest circular longitude span covering all `[west, east]`
/// intervals (`west`, `east` in unwrapped degrees). When the minimal arc
/// crosses the antimeridian, returns `(west, east)` with `west > east`.
fn minimal_longitude_arc(intervals: &[(f64, f64)]) -> Option<(f64, f64)> {
    if intervals.is_empty() {
        return None;
    }
    let mut normalized: Vec<(f64, f64)> = Vec::with_capacity(intervals.len() * 2);
    for &(w, e) in intervals {
        if !w.is_finite() || !e.is_finite() {
            continue;
        }
        let span = e - w;
        if span >= 360.0 {
            return Some((-180.0, 180.0));
        }
        let wn = w.rem_euclid(360.0);
        let en = wn + span.max(0.0);
        if en <= 360.0 {
            normalized.push((wn, en));
        } else {
            normalized.push((wn, 360.0));
            normalized.push((0.0, en - 360.0));
        }
    }
    if normalized.is_empty() {
        return None;
    }
    normalized.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(normalized.len());
    for (s, e) in normalized {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 + 1e-12 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    if merged.len() == 1 {
        let (s, e) = merged[0];
        let mut west = wrap_lon_180(s);
        let mut east = wrap_lon_180(e);
        if (s - 0.0).abs() <= 1e-12 && (e - 360.0).abs() <= 1e-12 {
            west = -180.0;
            east = 180.0;
        } else if west == 180.0 && e > s {
            west = -180.0;
        }
        return Some((west, east));
    }
    // Find the largest empty gap between consecutive merged intervals (including wrap).
    let mut best_gap = -1.0_f64;
    let mut best_start = merged[0].0;
    let mut best_end = merged.last().map(|x| x.1).unwrap_or(merged[0].1);
    for i in 0..merged.len() {
        let curr_end = merged[i].1;
        let next_start = if i + 1 < merged.len() {
            merged[i + 1].0
        } else {
            merged[0].0 + 360.0
        };
        let gap = next_start - curr_end;
        if gap > best_gap {
            best_gap = gap;
            best_start = next_start;
            best_end = curr_end + 360.0;
        }
    }
    let west_raw = best_start.rem_euclid(360.0);
    let east_raw = best_end.rem_euclid(360.0);
    let mut west = wrap_lon_180(west_raw);
    let mut east = wrap_lon_180(east_raw);
    if west == 180.0 && (best_end - best_start) > 0.0 {
        west = -180.0;
    }
    if east == -180.0 && (best_end - best_start) > 0.0 {
        east = 180.0;
    }
    Some((west, east))
}

/// Every polygon of a UMM-G `HorizontalSpatialDomain/Geometry`: each GPolygon
/// keeps its boundary ring plus any `ExclusiveZone.Boundaries` holes. SWOT
/// KaRIn granules publish one polygon per swath, so shape intersections must
/// consider all of them rather than the first one only.
///
/// Antimeridian-crossing `GPolygons` and `BoundingRectangles` (`west > east`)
/// are split cleanly at `±180°` and retain wrapped continuous bounds
/// (`bbox[0] > bbox[2]`) so downstream spatial checks and map overlays never
/// expand them into a globe-spanning planar `[-17x, +17x]` rectangle.
pub fn umm_spatial_polygon_and_bbox(umm: &Value, fallback_bbox: [f64; 4]) -> ([f64; 4], Value) {
    let mut polygons: Vec<Vec<Value>> = Vec::new();
    let mut lon_intervals: Vec<(f64, f64)> = Vec::new();
    let mut min_lat = f64::INFINITY;
    let mut max_lat = f64::NEG_INFINITY;

    if let Some(gpolygons) = umm
        .pointer("/SpatialExtent/HorizontalSpatialDomain/Geometry/GPolygons")
        .and_then(Value::as_array)
    {
        for polygon in gpolygons {
            let outer_json = polygon
                .pointer("/Boundary/Points")
                .map(umm_ring)
                .unwrap_or_default();
            if outer_json.is_empty() {
                continue;
            }
            let outer_pts = json_ring_to_pts(&outer_json);
            if outer_pts.len() < 4 {
                continue;
            }
            let unwrapped = unwrap_lon_ring(&outer_pts);
            let mut poly_min_lon = f64::INFINITY;
            let mut poly_max_lon = f64::NEG_INFINITY;
            for pt in &unwrapped {
                poly_min_lon = poly_min_lon.min(pt[0]);
                poly_max_lon = poly_max_lon.max(pt[0]);
                min_lat = min_lat.min(pt[1]);
                max_lat = max_lat.max(pt[1]);
            }
            if poly_min_lon.is_finite() && poly_max_lon.is_finite() {
                lon_intervals.push((poly_min_lon, poly_max_lon));
            }
            let mut holes_pts: Vec<Vec<[f64; 2]>> = Vec::new();
            if let Some(boundaries) = polygon
                .pointer("/ExclusiveZone/Boundaries")
                .and_then(Value::as_array)
            {
                for boundary in boundaries {
                    let hole_json = boundary.get("Points").map(umm_ring).unwrap_or_default();
                    if !hole_json.is_empty() {
                        holes_pts.push(json_ring_to_pts(&hole_json));
                    }
                }
            }
            polygons.extend(split_polygon_at_antimeridian(&outer_pts, &holes_pts));
        }
    }

    if !polygons.is_empty() && min_lat.is_finite() && max_lat.is_finite() {
        if let Some((west, east)) = minimal_longitude_arc(&lon_intervals) {
            let bbox = [west, min_lat, east, max_lat];
            let geometry = if polygons.len() == 1 {
                json!({ "type": "Polygon", "coordinates": polygons.remove(0) })
            } else {
                json!({ "type": "MultiPolygon", "coordinates": polygons })
            };
            return (bbox, geometry);
        }
    }

    if let Some(rect) =
        umm.pointer("/SpatialExtent/HorizontalSpatialDomain/Geometry/BoundingRectangles/0")
    {
        if let (Some(w), Some(s), Some(e), Some(n)) = (
            rect.get("WestBoundingCoordinate").and_then(Value::as_f64),
            rect.get("SouthBoundingCoordinate").and_then(Value::as_f64),
            rect.get("EastBoundingCoordinate").and_then(Value::as_f64),
            rect.get("NorthBoundingCoordinate").and_then(Value::as_f64),
        ) {
            if w > e && (w - e) < 360.0 {
                // Normalize degenerate boundary-touching rectangles (w == 180 or e == -180)
                // into canonical single-hemisphere bboxes instead of leaving west > east.
                if (180.0 - w).abs() <= 1e-12 && e > -180.0 {
                    return (
                        [-180.0, s, e, n],
                        json!({
                            "type": "Polygon",
                            "coordinates": [[[-180.0, s], [e, s], [e, n], [-180.0, n], [-180.0, s]]]
                        }),
                    );
                }
                if (e - (-180.0)).abs() <= 1e-12 && w < 180.0 {
                    return (
                        [w, s, 180.0, n],
                        json!({
                            "type": "Polygon",
                            "coordinates": [[[w, s], [180.0, s], [180.0, n], [w, n], [w, s]]]
                        }),
                    );
                }
                let mut parts: Vec<Value> = Vec::with_capacity(2);
                if 180.0 - w > 1e-12 {
                    parts.push(json!([[[w, s], [180.0, s], [180.0, n], [w, n], [w, s]]]));
                }
                if e - (-180.0) > 1e-12 {
                    parts.push(json!([[
                        [-180.0, s],
                        [e, s],
                        [e, n],
                        [-180.0, n],
                        [-180.0, s]
                    ]]));
                }
                let geometry = if parts.len() == 1 {
                    json!({ "type": "Polygon", "coordinates": parts.remove(0) })
                } else {
                    json!({ "type": "MultiPolygon", "coordinates": parts })
                };
                return ([w, s, e, n], geometry);
            }
            return (
                [w, s, e, n],
                json!({
                    "type": "Polygon",
                    "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]
                }),
            );
        }
    }

    (
        fallback_bbox,
        json!({
            "type": "Polygon",
            "coordinates": [[
                [fallback_bbox[0], fallback_bbox[1]],
                [fallback_bbox[2], fallback_bbox[1]],
                [fallback_bbox[2], fallback_bbox[3]],
                [fallback_bbox[0], fallback_bbox[3]],
                [fallback_bbox[0], fallback_bbox[1]],
            ]]
        }),
    )
}

pub fn umm_archive_size_bytes(umm: &Value, expected_ext: &str) -> Option<u64> {
    let entries = umm
        .pointer("/DataGranule/ArchiveAndDistributionInformation")
        .and_then(Value::as_array)?;
    let suffix = format!(".{expected_ext}").to_ascii_lowercase();
    for entry in entries {
        let name = entry
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.ends_with(&suffix) && !name.contains("_qa_stats.") {
            if let Some(bytes) = entry.get("SizeInBytes").and_then(Value::as_u64) {
                return Some(bytes);
            }
        }
    }
    None
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AriaS1GunwTitleParts {
    pub flight_direction: Option<String>,
    pub path: Option<u64>,
    pub reference_date: Option<String>,
    pub secondary_date: Option<String>,
    pub version: Option<String>,
}

fn format_yyyymmdd(raw: &str) -> Option<String> {
    if raw.len() == 8 && raw.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("{}-{}-{}", &raw[0..4], &raw[4..6], &raw[6..8]))
    } else {
        None
    }
}

/// Parse ARIA S1-GUNW granule naming convention, e.g.
/// `S1-GUNW-A-R-043-tops-20261024_20261012-163835-00028E_00026S-PP-9cdc-v3_0_1`.
pub fn parse_aria_s1_gunw_title(title: &str) -> AriaS1GunwTitleParts {
    let parts: Vec<&str> = title.trim().split('-').collect();
    let mut out = AriaS1GunwTitleParts::default();
    if parts.len() < 7 || !parts[0].eq_ignore_ascii_case("S1") {
        return out;
    }
    out.flight_direction = match parts.get(2).copied() {
        Some("A") => Some("ASCENDING".to_owned()),
        Some("D") => Some("DESCENDING".to_owned()),
        _ => None,
    };
    out.path = parts.get(4).and_then(|s| s.parse::<u64>().ok());
    if let Some(pair) = parts.iter().find(|tok| {
        tok.len() == 17
            && tok.as_bytes()[8] == b'_'
            && tok[..8].bytes().all(|b| b.is_ascii_digit())
            && tok[9..].bytes().all(|b| b.is_ascii_digit())
    }) {
        out.reference_date = format_yyyymmdd(&pair[..8]);
        out.secondary_date = format_yyyymmdd(&pair[9..]);
    }
    if let Some(ver) = parts.last().and_then(|s| s.strip_prefix('v')) {
        if !ver.is_empty() {
            out.version = Some(ver.replace('_', "."));
        }
    }
    out
}

pub fn parse_aria_s1_gunw_umm_items(cmr_resp: &Value, fallback_bbox: [f64; 4]) -> Vec<Value> {
    let Some(entries) = cmr_resp.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let meta = &entry["meta"];
        let umm = &entry["umm"];
        let id = umm["GranuleUR"]
            .as_str()
            .or_else(|| meta["native-id"].as_str())
            .unwrap_or("granule")
            .to_owned();
        let concept_id = meta["concept-id"].as_str().map(str::to_owned);
        let dt = umm
            .pointer("/TemporalExtent/RangeDateTime/BeginningDateTime")
            .and_then(Value::as_str)
            .unwrap_or("2024-01-01T00:00:00Z")
            .to_owned();
        let end_dt = umm
            .pointer("/TemporalExtent/RangeDateTime/EndingDateTime")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let mut data_url = String::new();
        let mut browse_url = String::new();
        if let Some(links) = umm.get("RelatedUrls").and_then(Value::as_array) {
            for lnk in links {
                let url = lnk.get("URL").and_then(Value::as_str).unwrap_or("");
                if !url.starts_with("https://") {
                    continue;
                }
                let kind = lnk.get("Type").and_then(Value::as_str).unwrap_or("");
                let clean = url.split('?').next().unwrap_or("").to_ascii_lowercase();
                if clean.ends_with(".nc") && kind == "GET DATA" && data_url.is_empty() {
                    data_url = url.to_owned();
                } else if clean.ends_with(".png")
                    && (kind == "GET RELATED VISUALIZATION" || browse_url.is_empty())
                    && browse_url.is_empty()
                {
                    browse_url = url.to_owned();
                }
            }
        }

        let title_parts = parse_aria_s1_gunw_title(&id);
        let platform_vehicle = umm
            .pointer("/Platforms/0/ShortName")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let product_type = umm_additional_attr(umm, "PRODUCT_TYPE").unwrap_or("GUNW");
        let product_type_desc = umm_additional_attr(umm, "PRODUCT_TYPE_DESC")
            .unwrap_or("Geocoded Unwrapped Interferogram");
        let beam_mode = umm_additional_attr(umm, "BEAM_MODE").unwrap_or("IW");
        let polarization = umm_additional_attr(umm, "POLARIZATION").unwrap_or("VV");
        let path = umm_additional_attr(umm, "PATH_NUMBER")
            .and_then(|s| s.parse::<u64>().ok())
            .or(title_parts.path);
        let frame = umm_additional_attr(umm, "FRAME_NUMBER").and_then(|s| s.parse::<u64>().ok());
        let flight_direction = umm_additional_attr(umm, "ASCENDING_DESCENDING")
            .map(str::to_owned)
            .or(title_parts.flight_direction);
        let perpendicular_baseline =
            umm_additional_attr(umm, "PERPENDICULAR_BASELINE").and_then(|s| s.parse::<f64>().ok());
        let temporal_baseline_days =
            umm_additional_attr(umm, "TEMPORAL_BASELINE_DAYS").and_then(|s| s.parse::<i64>().ok());
        let version = umm_additional_attr(umm, "VERSION")
            .map(str::to_owned)
            .or(title_parts.version);
        let reference_date = title_parts
            .reference_date
            .or_else(|| dt.get(..10).map(str::to_owned));
        let secondary_date = title_parts.secondary_date;
        let file_size_bytes = umm_archive_size_bytes(umm, "nc");
        let (item_bbox, geometry) = umm_spatial_polygon_and_bbox(umm, fallback_bbox);
        let preview_opt = if browse_url.is_empty() {
            None
        } else {
            Some(browse_url.clone())
        };

        items.push(json!({
            "id": id,
            "title": id,
            "concept_id": concept_id,
            "short_name": "ARIA_S1_GUNW",
            "platform": "Sentinel-1",
            "platform_vehicle": platform_vehicle,
            "product_type": product_type,
            "product_type_desc": product_type_desc,
            "beam_mode": beam_mode,
            "polarization": polarization,
            "path": path,
            "relative_orbit": path,
            "frame": frame,
            "flight_direction": flight_direction,
            "reference_date": reference_date,
            "secondary_date": secondary_date,
            "perpendicular_baseline": perpendicular_baseline,
            "temporal_baseline_days": temporal_baseline_days,
            "version": version,
            "datetime": dt,
            "end_date": end_dt,
            "href": data_url,
            "data_url": data_url,
            "download_url": data_url,
            "browse_url": browse_url,
            "thumbnail_url": preview_opt,
            "preview_url": preview_opt,
            "file_size_bytes": file_size_bytes,
            "size_bytes": file_size_bytes,
            "bbox": item_bbox,
            "geometry": geometry,
        }));
    }
    items
}

pub fn parse_nisar_l_band_umm_items(
    cmr_resp: &Value,
    default_short_name: &str,
    fallback_bbox: [f64; 4],
) -> Vec<Value> {
    let Some(entries) = cmr_resp.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let meta = &entry["meta"];
        let umm = &entry["umm"];
        let id = umm["GranuleUR"]
            .as_str()
            .or_else(|| meta["native-id"].as_str())
            .unwrap_or("granule")
            .to_owned();
        let concept_id = meta["concept-id"].as_str().map(str::to_owned);
        let collection_concept_id = meta["collection-concept-id"].as_str().map(str::to_owned);
        let dt = umm
            .pointer("/TemporalExtent/RangeDateTime/BeginningDateTime")
            .and_then(Value::as_str)
            .unwrap_or("2026-01-01T00:00:00Z")
            .to_owned();
        let end_dt = umm
            .pointer("/TemporalExtent/RangeDateTime/EndingDateTime")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let mut data_url = String::new();
        let mut browse_thumb = String::new();
        let mut browse_full = String::new();
        if let Some(links) = umm.get("RelatedUrls").and_then(Value::as_array) {
            for lnk in links {
                let url = lnk.get("URL").and_then(Value::as_str).unwrap_or("");
                if !url.starts_with("https://") {
                    continue;
                }
                let kind = lnk.get("Type").and_then(Value::as_str).unwrap_or("");
                let clean = url.split('?').next().unwrap_or("").to_ascii_lowercase();
                if clean.ends_with(".h5")
                    && kind == "GET DATA"
                    && !clean.contains("_qa_stats.h5")
                    && data_url.is_empty()
                {
                    data_url = url.to_owned();
                } else if clean.ends_with(".png") && kind == "GET RELATED VISUALIZATION" {
                    if clean.ends_with("_latlon_thumbnail.png") && browse_thumb.is_empty() {
                        browse_thumb = url.to_owned();
                    } else if clean.ends_with("_latlon.png") || browse_full.is_empty() {
                        browse_full = url.to_owned();
                    }
                }
            }
        }
        let browse_url = if !browse_thumb.is_empty() {
            browse_thumb
        } else {
            browse_full
        };

        let product_type_str = umm_additional_attr(umm, "PRODUCT_TYPE")
            .unwrap_or("RSLC")
            .to_ascii_uppercase();
        let parsed_product = NisarProductType::from_code(&product_type_str);
        let science_level = umm_additional_attr(umm, "PROCESSING_LEVEL")
            .map(str::to_owned)
            .or_else(|| parsed_product.map(|p| p.science_level().to_owned()))
            .unwrap_or_else(|| "L1".to_owned());
        let product_type_desc = umm_additional_attr(umm, "PRODUCT_TYPE_DESC")
            .map(str::to_owned)
            .or_else(|| parsed_product.map(|p| p.description_en().to_owned()));
        let freq_a_pol = umm_additional_attr(umm, "FREQUENCY_A_POLARIZATION_CONCAT");
        let freq_b_pol = umm_additional_attr(umm, "FREQUENCY_B_POLARIZATION_CONCAT");
        let polarization = match (freq_a_pol, freq_b_pol) {
            (Some(a), Some(b)) if a != b => format!("A:{a} B:{b}"),
            (Some(a), _) => a.to_owned(),
            (None, Some(b)) => b.to_owned(),
            (None, None) => "-".to_owned(),
        };
        let track = umm_additional_attr(umm, "TRACK_NUMBER").and_then(|s| s.parse::<u64>().ok());
        let frame = umm_additional_attr(umm, "FRAME_NUMBER").and_then(|s| s.parse::<u64>().ok());
        let flight_direction = umm_additional_attr(umm, "ASCENDING_DESCENDING").map(str::to_owned);
        let range_bandwidth = umm_additional_attr(umm, "RANGE_BANDWIDTH_CONCAT").map(str::to_owned);
        let look_direction = umm
            .pointer("/Platforms/0/Instruments/0/Characteristics")
            .and_then(Value::as_array)
            .and_then(|chars| {
                chars
                    .iter()
                    .find(|c| c.get("Name").and_then(Value::as_str) == Some("LookDirection"))
                    .and_then(|c| c.get("Value").and_then(Value::as_str))
            })
            .map(str::to_owned);
        let file_size_bytes = umm_archive_size_bytes(umm, "h5");
        let crid = umm_granule_identifier(umm, "CRID")
            .or_else(|| umm_additional_attr(umm, "CRID"))
            .or_else(|| umm_additional_attr(umm, "COMPOSITE_RELEASE_ID"))
            .or_else(|| crate::catalog::extract_nisar_granule_crid(&id));
        let product_version = umm_additional_attr(umm, "PRODUCT_VERSION");
        let product_specification_version =
            umm_additional_attr(umm, "PRODUCT_SPECIFICATION_VERSION")
                .or_else(|| umm_additional_attr(umm, "PRODUCT_SPECIFICATION_VERSION_CONCAT"));
        let (item_bbox, geometry) = umm_spatial_polygon_and_bbox(umm, fallback_bbox);
        let preview_opt = if browse_url.is_empty() {
            None
        } else {
            Some(browse_url.clone())
        };
        let umm_collection_short_name = umm
            .pointer("/CollectionReference/ShortName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let active_catalog = nisar_product_catalog_active();
        let catalog_entry = collection_concept_id
            .as_deref()
            .and_then(|cid| {
                active_catalog
                    .iter()
                    .find(|e| e.collection_concept_id.as_deref() == Some(cid))
            })
            .or_else(|| {
                if let Some(sn) = umm_collection_short_name {
                    active_catalog
                        .iter()
                        .find(|e| e.short_name.eq_ignore_ascii_case(sn))
                } else {
                    active_catalog
                        .iter()
                        .find(|e| e.short_name.eq_ignore_ascii_case(default_short_name))
                }
            });
        // IMPORTANT (JPL D-102268): NASA NISAR uses `_L1_PR_` / `_L2_PR_` ("PR" = science
        // Product) in BOTH Validated (`NISAR_L1_RSLC_V1`) and Provisional
        // (`NISAR_L1_RSLC_PROVISIONAL_V1`) granule filenames. Never infer release_tier from
        // `_PR_` in the granule ID; always derive it from CMR collection identity.
        let supports_subset_v2 = catalog_entry.map_or_else(
            || parsed_product.is_some_and(NisarProductType::supports_client_subset_v2),
            |entry| entry.supports_client_subset_v2,
        );
        let (release_tier, tier_label, resolved_short_name) = if let Some(entry) = catalog_entry {
            let rt = match entry.tier {
                NisarReleaseTier::Validated => "validated",
                NisarReleaseTier::Provisional => "provisional",
                NisarReleaseTier::AgencyStandard => "agency_standard",
            };
            (rt, entry.tier.label(), entry.short_name.as_str())
        } else {
            let effective_short_name = umm_collection_short_name.unwrap_or(default_short_name);
            let upper_short = effective_short_name.to_ascii_uppercase();
            if upper_short.contains("PROVISIONAL") || upper_short.contains("BETA") {
                ("provisional", "Provisional", effective_short_name)
            } else {
                ("validated", "Validated", effective_short_name)
            }
        };

        items.push(json!({
            "id": id,
            "title": id,
            "concept_id": concept_id,
            "collection_concept_id": collection_concept_id,
            "crid": crid,
            "product_version": product_version,
            "product_specification_version": product_specification_version,
            "short_name": resolved_short_name,
            "collection_short_name": resolved_short_name,
            "release_tier": release_tier,
            "tier": tier_label,
            "platform": "NISAR",
            "band": "L",
            "instrument": "L-SAR",
            "product_type": product_type_str,
            "product_type_desc": product_type_desc,
            "science_level": science_level,
            "beam_mode": science_level,
            "polarization": polarization,
            "frequency_a_polarization": freq_a_pol,
            "frequency_b_polarization": freq_b_pol,
            "range_bandwidth": range_bandwidth,
            "path": track,
            "track": track,
            "relative_orbit": track,
            "frame": frame,
            "flight_direction": flight_direction,
            "look_direction": look_direction,
            "supports_subset_v2": supports_subset_v2,
            "datetime": dt,
            "end_date": end_dt,
            "href": data_url,
            "data_url": data_url,
            "download_url": data_url,
            "browse_url": browse_url,
            "thumbnail_url": preview_opt,
            "preview_url": preview_opt,
            "file_size_bytes": file_size_bytes,
            "size_bytes": file_size_bytes,
            "bbox": item_bbox,
            "geometry": geometry,
        }));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aria_s1_gunw_umm_parser_extracts_interferogram_metadata_and_empty_stays_empty() {
        let payload = json!({
            "hits": 1,
            "items": [{
                "meta": {
                    "concept-id": "G4397855195-ASF",
                    "native-id": "S1-GUNW-A-R-043-tops-20261024_20261012-163835-00028E_00026S-PP-9cdc-v3_0_1"
                },
                "umm": {
                    "GranuleUR": "S1-GUNW-A-R-043-tops-20261024_20261012-163835-00028E_00026S-PP-9cdc-v3_0_1",
                    "TemporalExtent": {
                        "RangeDateTime": {
                            "BeginningDateTime": "2026-10-24T16:38:09Z",
                            "EndingDateTime": "2026-10-24T16:39:01Z"
                        }
                    },
                    "Platforms": [{"ShortName": "Sentinel-1D"}],
                    "AdditionalAttributes": [
                        {"Name": "ASCENDING_DESCENDING", "Values": ["ASCENDING"]},
                        {"Name": "BEAM_MODE", "Values": ["IW"]},
                        {"Name": "FRAME_NUMBER", "Values": ["6632"]},
                        {"Name": "PATH_NUMBER", "Values": ["43"]},
                        {"Name": "PERPENDICULAR_BASELINE", "Values": ["-50.3544"]},
                        {"Name": "POLARIZATION", "Values": ["VV"]},
                        {"Name": "PRODUCT_TYPE", "Values": ["GUNW"]},
                        {"Name": "PRODUCT_TYPE_DESC", "Values": ["Geocoded Unwrapped Interferogram"]},
                        {"Name": "TEMPORAL_BASELINE_DAYS", "Values": ["12"]},
                        {"Name": "VERSION", "Values": ["3.0.1"]}
                    ],
                    "DataGranule": {
                        "ArchiveAndDistributionInformation": [
                            {"Name": "S1-GUNW-A-R-043-tops-20261024_20261012-163835-00028E_00026S-PP-9cdc-v3_0_1.nc", "SizeInBytes": 118956194}
                        ]
                    },
                    "SpatialExtent": {
                        "HorizontalSpatialDomain": {
                            "Geometry": {
                                "GPolygons": [{
                                    "Boundary": {
                                        "Points": [
                                            {"Latitude": -26.14, "Longitude": 29.10},
                                            {"Latitude": -24.61, "Longitude": 30.39},
                                            {"Latitude": -24.81, "Longitude": 27.87},
                                            {"Latitude": -26.14, "Longitude": 29.10}
                                        ]
                                    }
                                }]
                            }
                        }
                    },
                    "RelatedUrls": [
                        {
                            "Type": "GET DATA",
                            "URL": "https://cumulus.asf.earthdatacloud.nasa.gov/ARIA/ARIA_S1_GUNW/example/file.nc"
                        },
                        {
                            "Type": "GET RELATED VISUALIZATION",
                            "URL": "https://cumulus.asf.earthdatacloud.nasa.gov/BROWSE/ARIA/ARIA_S1_GUNW/example/file.png"
                        }
                    ]
                }
            }]
        });

        let items = parse_aria_s1_gunw_umm_items(&payload, [27.0, -27.0, 31.0, -24.0]);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!(item["platform"], "Sentinel-1");
        assert_eq!(item["platform_vehicle"], "Sentinel-1D");
        assert_eq!(item["product_type"], "GUNW");
        assert_eq!(item["beam_mode"], "IW");
        assert_eq!(item["reference_date"], "2026-10-24");
        assert_eq!(item["secondary_date"], "2026-10-12");
        assert_eq!(item["path"], 43);
        assert_eq!(item["frame"], 6632);
        assert_eq!(item["flight_direction"], "ASCENDING");
        assert_eq!(item["temporal_baseline_days"], 12);
        assert_eq!(item["file_size_bytes"], 118956194);
        assert_eq!(
            item["href"],
            "https://cumulus.asf.earthdatacloud.nasa.gov/ARIA/ARIA_S1_GUNW/example/file.nc"
        );
        assert_eq!(item["geometry"]["type"], "Polygon");

        let empty_items = parse_aria_s1_gunw_umm_items(
            &json!({"hits": 0, "items": []}),
            [103.5, 30.2, 104.5, 31.1],
        );
        assert!(empty_items.is_empty());
    }

    #[test]
    fn nisar_multi_product_catalog_resolves_l_band_and_documents_s_band() {
        for product in NisarProductType::primary_l_band_selectable() {
            let entries = lookup_nisar_l_band_entries(*product);
            assert!(
                entries.len() == 2,
                "{:?} should expose both Validated and Provisional ASF CMR entries",
                product
            );
            assert!(entries.iter().all(|e| e.collection_concept_id.is_some()));
        }

        let (gcov, short_names) = resolve_nisar_l_band_cmr_short_names("GCOV").expect("GCOV");
        assert_eq!(gcov, NisarProductType::Gcov);
        assert_eq!(
            short_names,
            vec!["NISAR_L2_GCOV_V1", "NISAR_L2_GCOV_PROVISIONAL_V1"]
        );

        let short_name_refs: Vec<&str> = short_names.iter().map(String::as_str).collect();
        let url = build_cmr_umm_search_url(
            &short_name_refs,
            [-120.0, 34.0, -118.0, 36.0],
            Some(("2026-10-01", "2026-11-01")),
            15,
        );
        assert!(url.contains("short_name[]=NISAR_L2_GCOV_V1"));
        assert!(url.contains("short_name[]=NISAR_L2_GCOV_PROVISIONAL_V1"));
        assert!(url.contains("temporal=2026-10-01T00:00:00Z,2026-11-01T23:59:59Z"));

        let sband_entries: Vec<_> = nisar_product_catalog()
            .iter()
            .filter(|e| e.band == NisarBand::S)
            .collect();
        assert!(sband_entries
            .iter()
            .any(|e| e.product_type == NisarProductType::Rslc
                && e.availability == NisarProductAvailability::ProtectedBhoonidhiPortal));
        assert!(sband_entries
            .iter()
            .any(|e| e.product_type == NisarProductType::Gunw
                && e.availability == NisarProductAvailability::PendingAgencyRelease));

        let umm_gcov = json!({
            "hits": 1,
            "items": [{
                "meta": {"concept-id": "G123-ASF", "collection-concept-id": "C3622241360-ASF"},
                "umm": {
                    "GranuleUR": "NISAR_L2_PR_GCOV_035_127_A_009_2005_DVDV_A_20261113T235215_20261113T235237_P05036_N_P_J_001",
                    "TemporalExtent": {"RangeDateTime": {"BeginningDateTime": "2026-11-13T23:52:15Z", "EndingDateTime": "2026-11-13T23:52:37Z"}},
                    "Platforms": [{"ShortName": "NISAR", "Instruments": [{"ShortName": "L-SAR", "Characteristics": [{"Name": "LookDirection", "Value": "LEFT"}]}]}],
                    "AdditionalAttributes": [
                        {"Name": "PROCESSING_LEVEL", "Values": ["L2"]},
                        {"Name": "PRODUCT_TYPE", "Values": ["GCOV"]},
                        {"Name": "TRACK_NUMBER", "Values": ["127"]},
                        {"Name": "FRAME_NUMBER", "Values": ["9"]},
                        {"Name": "ASCENDING_DESCENDING", "Values": ["ASCENDING"]},
                        {"Name": "FREQUENCY_A_POLARIZATION_CONCAT", "Values": ["VV+VH"]}
                    ],
                    "DataGranule": {
                        "ArchiveAndDistributionInformation": [
                            {"Name": "NISAR_L2_PR_GCOV_example.h5", "SizeInBytes": 5368709120_u64}
                        ]
                    },
                    "RelatedUrls": [
                        {"Type": "GET DATA", "URL": "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L2_GCOV_V1/example.h5"},
                        {"Type": "GET DATA", "URL": "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L2_GCOV_V1/example_QA_STATS.h5"},
                        {"Type": "GET RELATED VISUALIZATION", "URL": "https://nisar.asf.earthdatacloud.nasa.gov/BROWSE/NISAR_L2_GCOV_V1/example_LATLON_thumbnail.png"}
                    ]
                }
            }]
        });
        let gcov_items = parse_nisar_l_band_umm_items(
            &umm_gcov,
            "NISAR_L2_GCOV_V1",
            [-120.0, 34.0, -118.0, 36.0],
        );
        assert_eq!(gcov_items.len(), 1);
        assert_eq!(gcov_items[0]["product_type"], "GCOV");
        assert_eq!(gcov_items[0]["science_level"], "L2");
        assert_eq!(gcov_items[0]["release_tier"], "validated");
        assert_eq!(gcov_items[0]["collection_short_name"], "NISAR_L2_GCOV_V1");
        assert_eq!(gcov_items[0]["supports_subset_v2"], false);
        assert_eq!(gcov_items[0]["look_direction"], "LEFT");
        assert_eq!(
            gcov_items[0]["href"],
            "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L2_GCOV_V1/example.h5"
        );

        let (_rslc, val_only) =
            resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", true, false).unwrap();
        assert_eq!(val_only, vec!["NISAR_L1_RSLC_V1"]);
        let (_rslc, prov_only) =
            resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", false, true).unwrap();
        assert_eq!(prov_only, vec!["NISAR_L1_RSLC_PROVISIONAL_V1"]);
        let (_rslc, both_tiers) =
            resolve_nisar_l_band_cmr_short_names_for_tiers("RSLC", true, true).unwrap();
        assert_eq!(
            both_tiers,
            vec!["NISAR_L1_RSLC_V1", "NISAR_L1_RSLC_PROVISIONAL_V1"]
        );

        // SME2 has no published Validated CMR collection yet: requesting Validated-only
        // must return an empty list rather than silently leaking Provisional granules.
        let (sme2, sme2_val_only) =
            resolve_nisar_l_band_cmr_short_names_for_tiers("SME2", true, false).unwrap();
        assert_eq!(sme2, NisarProductType::Sme2);
        assert!(
            sme2_val_only.is_empty(),
            "Validated-only SME2 must never silently fall back to Provisional"
        );
        let (_sme2, sme2_prov_only) =
            resolve_nisar_l_band_cmr_short_names_for_tiers("SME2", false, true).unwrap();
        assert_eq!(sme2_prov_only, vec!["NISAR_L3_SME2_PROVISIONAL_V1"]);
    }

    #[test]
    fn nisar_pr_product_marker_never_mislabels_validated_granules_as_provisional() {
        // Real NASA ASF CMR UMM-G structure (verified live 2026-11-19):
        // Validated granules carry `_L1_PR_RSLC_` ("PR" = science Product, NOT Provisional).
        let mixed_cmr = json!({
            "hits": 3,
            "items": [
                {
                    "meta": {
                        "concept-id": "G4417671784-ASF",
                        "collection-concept-id": "C3622236985-ASF"
                    },
                    "umm": {
                        "GranuleUR": "NISAR_L1_PR_RSLC_036_011_D_077_2005_DHDH_A_20261117T232437_20261117T232445_P05036_N_P_J_001",
                        "CollectionReference": {
                            "ShortName": "NISAR_L1_RSLC_V1",
                            "Version": "1"
                        },
                        "TemporalExtent": {"RangeDateTime": {"BeginningDateTime": "2026-11-17T23:24:37Z"}},
                        "AdditionalAttributes": [
                            {"Name": "PROCESSING_LEVEL", "Values": ["L1"]},
                            {"Name": "PRODUCT_TYPE", "Values": ["RSLC"]},
                            {"Name": "PRODUCT_SPECIFICATION_VERSION", "Values": ["1.6.0"]}
                        ]
                    }
                },
                {
                    // Even without meta.collection-concept-id, CollectionReference.ShortName
                    // on a future/unlisted validated collection must stay "validated" despite `_L1_PR_`.
                    "meta": {
                        "concept-id": "G9999999999-ASF"
                    },
                    "umm": {
                        "GranuleUR": "NISAR_L1_PR_RSLC_099_011_D_077_2005_DHDH_A_20261201T000000_20261201T000010_P05036_N_P_J_001",
                        "CollectionReference": {
                            "ShortName": "NISAR_L1_RSLC_V2",
                            "Version": "2"
                        },
                        "TemporalExtent": {"RangeDateTime": {"BeginningDateTime": "2026-12-01T00:00:00Z"}},
                        "AdditionalAttributes": [
                            {"Name": "PROCESSING_LEVEL", "Values": ["L1"]},
                            {"Name": "PRODUCT_TYPE", "Values": ["RSLC"]}
                        ]
                    }
                },
                {
                    "meta": {
                        "concept-id": "G4385152356-ASF",
                        "collection-concept-id": "C2853145197-ASF"
                    },
                    "umm": {
                        "GranuleUR": "NISAR_L1_PR_RSLC_033_139_D_091_4005_DHDH_A_20261021T203740_20261021T203744_P05023_N_P_J_001",
                        "CollectionReference": {
                            "ShortName": "NISAR_L1_RSLC_PROVISIONAL_V1",
                            "Version": "1"
                        },
                        "TemporalExtent": {"RangeDateTime": {"BeginningDateTime": "2026-10-21T20:37:40Z"}},
                        "AdditionalAttributes": [
                            {"Name": "PROCESSING_LEVEL", "Values": ["L1"]},
                            {"Name": "PRODUCT_TYPE", "Values": ["RSLC"]}
                        ]
                    }
                }
            ]
        });

        let parsed = parse_nisar_l_band_umm_items(
            &mixed_cmr,
            "NISAR_L1_RSLC_V1",
            [-120.0, 34.0, -118.0, 36.0],
        );
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0]["release_tier"], "validated");
        assert_eq!(parsed[0]["tier"], "Validated");
        assert_eq!(parsed[0]["collection_short_name"], "NISAR_L1_RSLC_V1");
        assert_eq!(parsed[0]["crid"], "P05036");
        assert_eq!(parsed[0]["product_specification_version"], "1.6.0");

        assert_eq!(parsed[1]["release_tier"], "validated");
        assert_eq!(parsed[1]["tier"], "Validated");
        assert_eq!(parsed[1]["collection_short_name"], "NISAR_L1_RSLC_V2");

        assert_eq!(parsed[2]["release_tier"], "provisional");
        assert_eq!(parsed[2]["tier"], "Provisional");
        assert_eq!(
            parsed[2]["collection_short_name"],
            "NISAR_L1_RSLC_PROVISIONAL_V1"
        );

        let val_only = filter_nisar_items_by_release_tier(parsed.clone(), true, false);
        assert_eq!(val_only.len(), 2);
        assert!(val_only.iter().all(|i| i["release_tier"] == "validated"));

        let prov_only = filter_nisar_items_by_release_tier(parsed.clone(), false, true);
        assert_eq!(prov_only.len(), 1);
        assert_eq!(prov_only[0]["release_tier"], "provisional");

        let both = filter_nisar_items_by_release_tier(parsed, true, true);
        assert_eq!(both.len(), 3);
    }

    #[test]
    fn all_eight_validated_l_band_collections_are_live_and_sme2_stays_pending() {
        for product in [
            NisarProductType::Rslc,
            NisarProductType::Gslc,
            NisarProductType::Gcov,
            NisarProductType::Gunw,
            NisarProductType::Goff,
            NisarProductType::Rifg,
            NisarProductType::Runw,
            NisarProductType::Roff,
        ] {
            let entries = lookup_nisar_l_band_entries(product);
            assert_eq!(
                entries.len(),
                2,
                "{product:?} should have both Validated and Provisional"
            );
            let validated = entries
                .iter()
                .find(|e| e.tier == NisarReleaseTier::Validated)
                .expect("validated entry exists");
            assert_eq!(validated.availability, NisarProductAvailability::LiveAsfCmr);
            assert!(validated.collection_concept_id.is_some());
            assert!(validated.short_name.ends_with("_V1"));
            assert!(!validated.short_name.contains("PROVISIONAL"));
        }

        let sme2_validated = nisar_product_catalog()
            .iter()
            .find(|e| {
                e.band == NisarBand::L
                    && e.product_type == NisarProductType::Sme2
                    && e.tier == NisarReleaseTier::Validated
            })
            .expect("SME2 validated catalog placeholder exists");
        assert_eq!(
            sme2_validated.availability,
            NisarProductAvailability::PendingAgencyRelease
        );
        let sme2_provisional = nisar_product_catalog()
            .iter()
            .find(|e| {
                e.band == NisarBand::L
                    && e.product_type == NisarProductType::Sme2
                    && e.tier == NisarReleaseTier::Provisional
            })
            .expect("SME2 provisional entry exists");
        assert_eq!(
            sme2_provisional.availability,
            NisarProductAvailability::LiveAsfCmr
        );
    }

    #[test]
    fn nagqu_validated_rslc_umm_extracts_crid_from_identifiers_and_product_version() {
        let payload = json!({
            "hits": 1,
            "items": [{
                "meta": {
                    "concept-id": "G4448747907-ASF",
                    "collection-concept-id": "C3622236985-ASF",
                    "native-id": "NISAR_L1_PR_RSLC_037_141_A_017_4005_DHDH_A_20261208T231455_20261208T231530_P05036_N_F_J_001"
                },
                "umm": {
                    "GranuleUR": "NISAR_L1_PR_RSLC_037_141_A_017_4005_DHDH_A_20261208T231455_20261208T231530_P05036_N_F_J_001",
                    "CollectionReference": {
                        "ShortName": "NISAR_L1_RSLC_V1",
                        "Version": "1"
                    },
                    "TemporalExtent": {
                        "RangeDateTime": {
                            "BeginningDateTime": "2026-12-08T23:14:55.000000Z",
                            "EndingDateTime": "2026-12-08T23:15:30.999342Z"
                        }
                    },
                    "Platforms": [{
                        "ShortName": "NISAR",
                        "Instruments": [{
                            "ShortName": "L-SAR",
                            "Characteristics": [{"Name": "LookDirection", "Value": "LEFT"}]
                        }]
                    }],
                    "AdditionalAttributes": [
                        {"Name": "ASCENDING_DESCENDING", "Values": ["ASCENDING"]},
                        {"Name": "FRAME_NUMBER", "Values": ["17"]},
                        {"Name": "FREQUENCY_A_POLARIZATION_CONCAT", "Values": ["HH+HV"]},
                        {"Name": "FREQUENCY_B_POLARIZATION_CONCAT", "Values": ["HH+HV"]},
                        {"Name": "PROCESSING_LEVEL", "Values": ["L1"]},
                        {"Name": "PRODUCTION_PIPELINE", "Values": ["PR"]},
                        {"Name": "PRODUCT_TYPE", "Values": ["RSLC"]},
                        {"Name": "PRODUCT_TYPE_DESC", "Values": ["Range Doppler Single Look Complex"]},
                        {"Name": "PRODUCT_VERSION", "Values": ["1.0.20"]},
                        {"Name": "RANGE_BANDWIDTH_CONCAT", "Values": ["40+5"]},
                        {"Name": "TRACK_NUMBER", "Values": ["141"]}
                    ],
                    "DataGranule": {
                        "Identifiers": [
                            {"IdentifierType": "ProducerGranuleId", "Identifier": "NISAR_L1_PR_RSLC_037_141_A_017_4005_DHDH_A_20261208T231455_20261208T231530_P05036_N_F_J_001"},
                            {"IdentifierType": "CRID", "Identifier": "P05036"}
                        ],
                        "ArchiveAndDistributionInformation": [
                            {
                                "Name": "NISAR_L1_PR_RSLC_037_141_A_017_4005_DHDH_A_20261208T231455_20261208T231530_P05036_N_F_J_001.h5",
                                "SizeInBytes": 26843545600_u64
                            },
                            {
                                "Name": "NISAR_L1_PR_RSLC_037_141_A_017_4005_DHDH_A_20261208T231455_20261208T231530_P05036_N_F_J_001_QA_STATS.h5",
                                "SizeInBytes": 123456
                            }
                        ]
                    },
                    "RelatedUrls": [
                        {
                            "Type": "GET DATA",
                            "URL": "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_RSLC_V1/example/NISAR_L1_PR_RSLC_037_141_A_017_4005_DHDH_A_20261208T231455_20261208T231530_P05036_N_F_J_001.h5"
                        },
                        {
                            "Type": "VIEW RELATED INFORMATION",
                            "URL": "https://nisar.asf.earthdatacloud.nasa.gov/NISAR/NISAR_L1_RSLC_V1/example/NISAR_L1_PR_RSLC_037_141_A_017_4005_DHDH_A_20261208T231455_20261208T231530_P05036_N_F_J_001_QA_STATS.h5"
                        }
                    ]
                }
            }]
        });

        let items =
            parse_nisar_l_band_umm_items(&payload, "NISAR_L1_RSLC_V1", [91.2, 30.5, 93.0, 32.1]);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!(item["collection_concept_id"], "C3622236985-ASF");
        assert_eq!(item["collection_short_name"], "NISAR_L1_RSLC_V1");
        assert_eq!(item["release_tier"], "validated");
        assert_eq!(item["tier"], "Validated");
        assert_eq!(item["crid"], "P05036");
        assert_eq!(item["product_version"], "1.0.20");
        assert!(item["product_specification_version"].is_null());
        assert_eq!(item["flight_direction"], "ASCENDING");
        assert_eq!(item["track"], 141);
        assert_eq!(item["frame"], 17);
        assert_eq!(item["file_size_bytes"], 26_843_545_600_u64);
        assert_eq!(item["supports_subset_v2"], true);
        assert!(!item["href"].as_str().unwrap().contains("_QA_STATS.h5"));
    }

    #[test]
    fn deduplicate_nisar_items_prefers_validated_and_keeps_distinct_bandwidth_frames() {
        let prov_scene = json!({
            "id": "NISAR_L1_PR_RSLC_033_141_A_017_4005_DHDH_A_20261021T231453_20261021T231528_P05023_N_F_J_001",
            "concept_id": "G100-ASF",
            "release_tier": "provisional",
            "collection_short_name": "NISAR_L1_RSLC_PROVISIONAL_V1"
        });
        let val_scene = json!({
            "id": "NISAR_L1_PR_RSLC_033_141_A_017_4005_DHDH_A_20261021T231453_20261021T231528_P05036_N_F_J_001",
            "concept_id": "G200-ASF",
            "release_tier": "validated",
            "collection_short_name": "NISAR_L1_RSLC_V1"
        });
        let distinct_bw_scene = json!({
            "id": "NISAR_L1_PR_RSLC_033_141_A_017_2005_DHDH_M_20261021T231453_20261021T231601_P05036_N_F_J_001",
            "concept_id": "G201-ASF",
            "release_tier": "validated",
            "collection_short_name": "NISAR_L1_RSLC_V1"
        });

        // Provisional appears first -> Validated replaces it in place; distinct 2005 M frame stays.
        let deduped = deduplicate_nisar_items(vec![
            prov_scene.clone(),
            val_scene.clone(),
            val_scene.clone(),
            distinct_bw_scene.clone(),
        ]);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0]["concept_id"], "G200-ASF");
        assert_eq!(deduped[0]["release_tier"], "validated");
        assert_eq!(deduped[1]["concept_id"], "G201-ASF");

        // Validated appears first -> Provisional duplicate is dropped.
        let deduped_rev = deduplicate_nisar_items(vec![val_scene, prov_scene, distinct_bw_scene]);
        assert_eq!(deduped_rev.len(), 2);
        assert_eq!(deduped_rev[0]["concept_id"], "G200-ASF");
        assert_eq!(deduped_rev[1]["concept_id"], "G201-ASF");
    }

    #[test]
    fn build_cmr_umm_search_url_with_orbit_encodes_server_side_filter() {
        let short_names = ["NISAR_L1_RSLC_V1", "NISAR_L1_RSLC_PROVISIONAL_V1"];
        let asc_url = build_cmr_umm_search_url_with_orbit(
            &short_names,
            [91.2, 30.5, 93.0, 32.1],
            Some(("2026-12-08", "2026-12-23")),
            Some("ascending"),
            100,
        );
        assert!(asc_url.contains("short_name[]=NISAR_L1_RSLC_V1"));
        assert!(asc_url.contains("short_name[]=NISAR_L1_RSLC_PROVISIONAL_V1"));
        assert!(asc_url.contains("temporal=2026-12-08T00:00:00Z,2026-12-23T23:59:59Z"));
        assert!(asc_url.contains("attribute[]=string,ASCENDING_DESCENDING,ASCENDING"));
        assert!(asc_url.contains("page_size=100"));

        let no_orbit_url = build_cmr_umm_search_url_with_orbit(
            &short_names,
            [91.2, 30.5, 93.0, 32.1],
            Some(("2026-06-01", "2026-12-23")),
            None,
            50,
        );
        assert!(!no_orbit_url.contains("ASCENDING_DESCENDING"));
        assert!(no_orbit_url.contains("page_size=50"));
    }

    #[test]
    fn umm_spatial_polygon_and_bbox_splits_antimeridian_crossing_gpolygon_and_rect() {
        // Pacific UTM60W-style GPolygon crossing the 180° meridian.
        let gpoly_umm = json!({
            "SpatialExtent": {
                "HorizontalSpatialDomain": {
                    "Geometry": {
                        "GPolygons": [{
                            "Boundary": { "Points": [
                                { "Longitude": 176.0, "Latitude": 64.0 },
                                { "Longitude": -176.0, "Latitude": 64.0 },
                                { "Longitude": -176.0, "Latitude": 72.0 },
                                { "Longitude": 176.0, "Latitude": 72.0 }
                            ]}
                        }]
                    }
                }
            }
        });
        let (bbox, geom) = umm_spatial_polygon_and_bbox(&gpoly_umm, [101.8, 23.0, 102.7, 23.5]);
        assert!(
            bbox[0] > bbox[2],
            "antimeridian-crossing GPolygon must preserve west > east instead of planar [-176, 176]: {bbox:?}"
        );
        assert_eq!(bbox, [176.0, 64.0, -176.0, 72.0]);
        assert_eq!(geom["type"], json!("MultiPolygon"));
        assert_eq!(
            geom["coordinates"].as_array().expect("split halves").len(),
            2
        );

        // Two separate swath polygons straddling ±180° (neither crosses individually).
        let dual_swath_umm = json!({
            "SpatialExtent": {
                "HorizontalSpatialDomain": {
                    "Geometry": {
                        "GPolygons": [
                            {
                                "Boundary": { "Points": [
                                    { "Longitude": 174.0, "Latitude": 65.0 },
                                    { "Longitude": 179.0, "Latitude": 65.0 },
                                    { "Longitude": 179.0, "Latitude": 70.0 },
                                    { "Longitude": 174.0, "Latitude": 70.0 }
                                ]}
                            },
                            {
                                "Boundary": { "Points": [
                                    { "Longitude": -179.0, "Latitude": 65.0 },
                                    { "Longitude": -174.0, "Latitude": 65.0 },
                                    { "Longitude": -174.0, "Latitude": 70.0 },
                                    { "Longitude": -179.0, "Latitude": 70.0 }
                                ]}
                            }
                        ]
                    }
                }
            }
        });
        let (dual_bbox, dual_geom) =
            umm_spatial_polygon_and_bbox(&dual_swath_umm, [101.8, 23.0, 102.7, 23.5]);
        assert_eq!(dual_bbox, [174.0, 65.0, -174.0, 70.0]);
        assert_eq!(dual_geom["type"], json!("MultiPolygon"));
        assert_eq!(
            dual_geom["coordinates"].as_array().expect("2 swaths").len(),
            2
        );

        // BoundingRectangle crossing ±180° must split into two valid halves.
        let rect_umm = json!({
            "SpatialExtent": {
                "HorizontalSpatialDomain": {
                    "Geometry": {
                        "BoundingRectangles": [{
                            "WestBoundingCoordinate": 175.0,
                            "SouthBoundingCoordinate": 64.0,
                            "EastBoundingCoordinate": -175.0,
                            "NorthBoundingCoordinate": 72.0
                        }]
                    }
                }
            }
        });
        let (rect_bbox, rect_geom) =
            umm_spatial_polygon_and_bbox(&rect_umm, [101.8, 23.0, 102.7, 23.5]);
        assert_eq!(rect_bbox, [175.0, 64.0, -175.0, 72.0]);
        assert_eq!(rect_geom["type"], json!("MultiPolygon"));
        assert_eq!(
            rect_geom["coordinates"]
                .as_array()
                .expect("split rect")
                .len(),
            2
        );

        // Single-hemisphere UTM60 polygon touching 180° encoded as -180.0 must stay
        // [174.0, 180.0] (6° wide), NEVER [-180.0, 174.0] (354° wide across Asia/Yunnan).
        for pts in [
            json!([
                { "Longitude": 174.0, "Latitude": 64.0 },
                { "Longitude": -180.0, "Latitude": 64.0 },
                { "Longitude": -180.0, "Latitude": 72.0 },
                { "Longitude": 174.0, "Latitude": 72.0 }
            ]),
            json!([
                { "Longitude": -180.0, "Latitude": 64.0 },
                { "Longitude": -180.0, "Latitude": 72.0 },
                { "Longitude": 174.0, "Latitude": 72.0 },
                { "Longitude": 174.0, "Latitude": 64.0 }
            ]),
        ] {
            let utm60_touch = json!({
                "SpatialExtent": {
                    "HorizontalSpatialDomain": {
                        "Geometry": { "GPolygons": [{ "Boundary": { "Points": pts } }] }
                    }
                }
            });
            let (b, g) = umm_spatial_polygon_and_bbox(&utm60_touch, [101.8, 23.0, 102.7, 23.5]);
            assert_eq!(b, [174.0, 64.0, 180.0, 72.0]);
            assert_eq!(g["type"], json!("Polygon"));
            let ring = g["coordinates"][0].as_array().expect("ring");
            for coord in ring {
                let lon = coord[0].as_f64().expect("lon");
                assert!(
                    (174.0..=180.0).contains(&lon),
                    "expected lon in [174, 180], got {lon} in {g}"
                );
            }
        }

        // Single-hemisphere UTM01 polygon touching -180° encoded as +180.0 stays [-180.0, -174.0].
        let utm01_touch = json!({
            "SpatialExtent": {
                "HorizontalSpatialDomain": {
                    "Geometry": {
                        "GPolygons": [{
                            "Boundary": { "Points": [
                                { "Longitude": 180.0, "Latitude": 64.0 },
                                { "Longitude": -174.0, "Latitude": 64.0 },
                                { "Longitude": -174.0, "Latitude": 72.0 },
                                { "Longitude": 180.0, "Latitude": 72.0 }
                            ]}
                        }]
                    }
                }
            }
        });
        let (b01, g01) = umm_spatial_polygon_and_bbox(&utm01_touch, [101.8, 23.0, 102.7, 23.5]);
        assert_eq!(b01, [-180.0, 64.0, -174.0, 72.0]);
        for coord in g01["coordinates"][0].as_array().expect("ring") {
            let lon = coord[0].as_f64().expect("lon");
            assert!(
                (-180.0..=-174.0).contains(&lon),
                "expected lon in [-180, -174], got {lon}"
            );
        }

        // Boundary-touching BoundingRectangle with w == 180.0 normalizes to [-180.0, e].
        let rect_w180 = json!({
            "SpatialExtent": {
                "HorizontalSpatialDomain": {
                    "Geometry": {
                        "BoundingRectangles": [{
                            "WestBoundingCoordinate": 180.0,
                            "SouthBoundingCoordinate": 64.0,
                            "EastBoundingCoordinate": -174.0,
                            "NorthBoundingCoordinate": 72.0
                        }]
                    }
                }
            }
        });
        let (rw_bbox, rw_geom) =
            umm_spatial_polygon_and_bbox(&rect_w180, [101.8, 23.0, 102.7, 23.5]);
        assert_eq!(rw_bbox, [-180.0, 64.0, -174.0, 72.0]);
        assert_eq!(rw_geom["type"], json!("Polygon"));
    }
}
