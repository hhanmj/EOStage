//! Signed, zero-SSRF remote control-plane overlay schema and fail-closed
//! validator (`control-plane-overlay.v1.json` + `.sig`).
//!
//! Overlays carry two read-only payloads inside one Ed25519-signed envelope:
//! 1. Data-driven satellite catalog updates referencing closed endpoint enums
//!    (never arbitrary base URLs).
//! 2. Lightweight release notice metadata pointing strictly to official GitHub
//!    (`/hhanmj/EOStage/`) or static mirror hosts (`assets.eostage.org`,
//!    `eostage.org` — never `api.eostage.org`).

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

use crate::ed25519_trust::{
    verify_signed_bytes, verify_signed_bytes_with_keys, TrustVerifyError, TrustedEd25519Key,
    MAX_SIGNATURE_BYTES, MAX_SIGNED_JSON_BYTES,
};

pub const CONTROL_PLANE_ARTIFACT_TYPE: &str = "eostage.control_plane_overlay.v1";
pub const CONTROL_PLANE_SKILL_CATALOG_ARTIFACT_TYPE: &str = "eostage.skill_pack_catalog.v1";
pub const SUPPORTED_CONTROL_PLANE_SCHEMA_VERSION: u32 = 1;
pub const EMBEDDED_OVERLAY_BASELINE_REVISION: u64 = 0;
pub const ALLOWED_SKILL_CATALOG_PATH_PREFIXES: &[&str] =
    &["/eostage/v1/control-plane/", "/control-plane/"];

pub const MIN_REFRESH_HINT_SECONDS: u64 = 21_600; // 6 hours
pub const MAX_REFRESH_HINT_SECONDS: u64 = 43_200; // 12 hours
pub const DEFAULT_REFRESH_HINT_SECONDS: u64 = 28_800; // 8 hours

pub const MAX_OVERLAY_VALIDITY_SECS: i64 = 180 * 86_400;
pub const CLOCK_SKEW_TOLERANCE_SECS: i64 = 300;

pub const MAX_NISAR_OVERLAY_ENTRIES: usize = 64;
pub const MAX_PROVIDER_BINDING_OVERLAY_ENTRIES: usize = 256;
pub const MAX_RESOURCE_REGISTRY_PATCH_ENTRIES: usize = 128;
pub const MAX_ALIAS_COUNT: usize = 16;
pub const MAX_NOTICE_TEXT_CHARS: usize = 512;

pub const OFFICIAL_GITHUB_REPO_PATH_PREFIX: &str = "/hhanmj/EOStage/";
pub const ALLOWED_MIRROR_HOSTS: &[&str] = &["assets.eostage.org", "eostage.org"];
pub const FORBIDDEN_MIRROR_HOST: &str = "api.eostage.org";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowlistedProviderEndpointId {
    AsfCmrUmm,
    AsfCmrGranulesJson,
    BhoonidhiStac,
    CdseOdata,
    CdseStac,
    UsgsM2m,
    PlanetaryComputerStac,
    EarthsearchStac,
}

impl AllowlistedProviderEndpointId {
    /// Resolve this closed enum variant to its compiled HTTPS endpoint constant.
    /// Overlays can never supply arbitrary URLs.
    pub const fn endpoint_url(self) -> &'static str {
        match self {
            Self::AsfCmrUmm => "https://cmr.earthdata.nasa.gov/search/granules.umm_json",
            Self::AsfCmrGranulesJson => "https://cmr.earthdata.nasa.gov/search/granules.json",
            Self::BhoonidhiStac => "https://bhoonidhi-api.nrsc.gov.in/data/search",
            Self::CdseOdata => "https://catalogue.dataspace.copernicus.eu/odata/v1/Products",
            Self::CdseStac => "https://catalogue.dataspace.copernicus.eu/stac",
            Self::UsgsM2m => "https://m2m.cr.usgs.gov/api/api/json/stable",
            Self::PlanetaryComputerStac => "https://planetarycomputer.microsoft.com/api/stac/v1",
            Self::EarthsearchStac => "https://earth-search.aws.element84.com/v1",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayOperation {
    Upsert,
    Deprecate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NisarOverlayBand {
    #[serde(alias = "L")]
    L,
    #[serde(alias = "S")]
    S,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum NisarOverlayProductType {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NisarOverlayTier {
    Validated,
    Provisional,
    AgencyStandard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NisarOverlayAvailability {
    Available,
    LiveAsfCmr,
    LiveLimitedValidatedAsfCmr,
    PendingAgencyRelease,
    ProtectedBhoonidhiPortal,
    Deprecated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalizedText {
    #[serde(default)]
    pub en: Option<String>,
    #[serde(default, rename = "zh-CN")]
    pub zh_cn: Option<String>,
    #[serde(default)]
    pub ja: Option<String>,
}

impl LocalizedText {
    fn validate(&self, field: &str) -> Result<(), OverlayError> {
        for (lang, text) in [
            ("en", self.en.as_deref()),
            ("zh-CN", self.zh_cn.as_deref()),
            ("ja", self.ja.as_deref()),
        ] {
            if let Some(value) = text {
                validate_bounded_text(value, &format!("{field}.{lang}"))?;
            }
        }
        Ok(())
    }

    pub fn text_for_locale(&self, locale: &str) -> Option<&str> {
        let preferred = match locale {
            "zh-CN" | "zh" => self.zh_cn.as_deref(),
            "ja" => self.ja.as_deref(),
            _ => self.en.as_deref(),
        };
        preferred
            .or(self.en.as_deref())
            .or(self.zh_cn.as_deref())
            .or(self.ja.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NisarProductOverlayEntry {
    pub operation: OverlayOperation,
    pub band: NisarOverlayBand,
    pub product_type: NisarOverlayProductType,
    pub science_level: String,
    pub tier: NisarOverlayTier,
    pub short_name: String,
    #[serde(default)]
    pub collection_concept_id: Option<String>,
    pub availability: NisarOverlayAvailability,
    pub provider_endpoint_id: AllowlistedProviderEndpointId,
    #[serde(default)]
    pub supports_client_subset_v2: bool,
    #[serde(default)]
    pub crid: Option<String>,
    #[serde(default)]
    pub product_specification_version: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub temporal_start: Option<String>,
    #[serde(default)]
    pub temporal_end: Option<String>,
    #[serde(default)]
    pub deprecation_notice: Option<LocalizedText>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderCollectionBindingOverlay {
    pub operation: OverlayOperation,
    pub binding_id: String,
    pub provider_endpoint_id: AllowlistedProviderEndpointId,
    pub mission: String,
    pub product_family: String,
    pub short_name: String,
    pub collection_id: String,
    pub release_tier: String,
    #[serde(default)]
    pub temporal_start: Option<String>,
    #[serde(default)]
    pub temporal_end: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub deprecation_notice: Option<LocalizedText>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRegistryPatch {
    pub operation: OverlayOperation,
    pub resource_id: String,
    pub base_resource_id: String,
    pub display_name: String,
    pub provider_endpoint_id: AllowlistedProviderEndpointId,
    pub native_collection_id: String,
    pub collection_short_name: String,
    #[serde(default)]
    pub quality_status: Option<String>,
    #[serde(default)]
    pub crid: Option<String>,
    #[serde(default)]
    pub product_specification_version: Option<String>,
    #[serde(default)]
    pub temporal_start: Option<String>,
    #[serde(default)]
    pub temporal_end: Option<String>,
    #[serde(default)]
    pub deprecation_notice: Option<LocalizedText>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogOverlaysV1 {
    #[serde(default)]
    pub nisar_l_band_collections: Vec<NisarProductOverlayEntry>,
    #[serde(default)]
    pub provider_collection_bindings: Vec<ProviderCollectionBindingOverlay>,
    #[serde(default)]
    pub resource_registry_patches: Vec<ResourceRegistryPatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseDownloadPages {
    #[serde(default)]
    pub github_releases_path: Option<String>,
    #[serde(default)]
    pub cn_mirror_host: Option<String>,
    #[serde(default)]
    pub cn_mirror_path: Option<String>,
    #[serde(default)]
    pub release_manifest_path: Option<String>,
}

impl ReleaseDownloadPages {
    pub fn github_releases_url(&self) -> Option<String> {
        self.github_releases_path
            .as_deref()
            .map(|p| format!("https://github.com{p}"))
    }

    pub fn cn_mirror_url(&self) -> Option<String> {
        match (
            self.cn_mirror_host.as_deref(),
            self.cn_mirror_path.as_deref(),
        ) {
            (Some(host), Some(path)) => Some(format!("https://{host}{path}")),
            _ => None,
        }
    }

    pub fn release_manifest_url(&self) -> Option<String> {
        match (
            self.cn_mirror_host.as_deref(),
            self.release_manifest_path.as_deref(),
        ) {
            (Some(host), Some(path)) => Some(format!("https://{host}{path}")),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseNoticeV1 {
    pub channel: String,
    pub latest_version: String,
    pub recommended_version: String,
    pub min_supported_version: String,
    pub published_at: String,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub summary: Option<LocalizedText>,
    #[serde(default)]
    pub download_pages: Option<ReleaseDownloadPages>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackCatalogPointerV1 {
    pub artifact_type: String,
    pub revision: u64,
    pub json_path: String,
    pub sig_path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPlaneOverlayV1 {
    pub artifact_type: String,
    pub schema_version: u32,
    pub min_client_schema_version: u32,
    pub revision: u64,
    pub key_id: String,
    pub published_at: String,
    pub expires_at: String,
    #[serde(default = "default_refresh_hint_seconds")]
    pub refresh_hint_seconds: u64,
    #[serde(default)]
    pub catalog_overlays: CatalogOverlaysV1,
    #[serde(default)]
    pub release_notice: Option<ReleaseNoticeV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_pack_catalog: Option<SkillPackCatalogPointerV1>,
}

fn default_refresh_hint_seconds() -> u64 {
    DEFAULT_REFRESH_HINT_SECONDS
}

impl ControlPlaneOverlayV1 {
    pub fn clamped_refresh_hint_seconds(&self) -> u64 {
        self.refresh_hint_seconds
            .clamp(MIN_REFRESH_HINT_SECONDS, MAX_REFRESH_HINT_SECONDS)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum OverlayError {
    #[error("OVERLAY_TOO_LARGE: {0}")]
    TooLarge(String),
    #[error("OVERLAY_DUPLICATE_KEY: {0}")]
    DuplicateKey(String),
    #[error("OVERLAY_KEY_UNTRUSTED: {0}")]
    KeyUntrusted(String),
    #[error("OVERLAY_SIGNATURE_INVALID: {0}")]
    SignatureInvalid(String),
    #[error("OVERLAY_ARTIFACT_TYPE_MISMATCH: {0}")]
    ArtifactTypeMismatch(String),
    #[error("OVERLAY_VERSION_UNSUPPORTED: {0}")]
    VersionUnsupported(String),
    #[error("OVERLAY_EXPIRED: {0}")]
    Expired(String),
    #[error("OVERLAY_NOT_YET_VALID: {0}")]
    NotYetValid(String),
    #[error("OVERLAY_VALIDITY_WINDOW_TOO_LONG: {0}")]
    ValidityWindowTooLong(String),
    #[error("OVERLAY_REVISION_ROLLBACK: {0}")]
    RevisionRollback(String),
    #[error("OVERLAY_URL_DISALLOWED: {0}")]
    UrlDisallowed(String),
    #[error("OVERLAY_SCHEMA_INVALID: {0}")]
    SchemaInvalid(String),
}

impl OverlayError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooLarge(_) => "OVERLAY_TOO_LARGE",
            Self::DuplicateKey(_) => "OVERLAY_DUPLICATE_KEY",
            Self::KeyUntrusted(_) => "OVERLAY_KEY_UNTRUSTED",
            Self::SignatureInvalid(_) => "OVERLAY_SIGNATURE_INVALID",
            Self::ArtifactTypeMismatch(_) => "OVERLAY_ARTIFACT_TYPE_MISMATCH",
            Self::VersionUnsupported(_) => "OVERLAY_VERSION_UNSUPPORTED",
            Self::Expired(_) => "OVERLAY_EXPIRED",
            Self::NotYetValid(_) => "OVERLAY_NOT_YET_VALID",
            Self::ValidityWindowTooLong(_) => "OVERLAY_VALIDITY_WINDOW_TOO_LONG",
            Self::RevisionRollback(_) => "OVERLAY_REVISION_ROLLBACK",
            Self::UrlDisallowed(_) => "OVERLAY_URL_DISALLOWED",
            Self::SchemaInvalid(_) => "OVERLAY_SCHEMA_INVALID",
        }
    }

    /// True when the error indicates a cryptographic, integrity, rollback,
    /// expiry, or policy failure that must NEVER trigger a fallback mirror.
    pub fn is_security_or_policy_failure(&self) -> bool {
        true
    }
}

impl From<TrustVerifyError> for OverlayError {
    fn from(err: TrustVerifyError) -> Self {
        if err.is_size_error() {
            Self::TooLarge(err.to_string())
        } else if err.is_key_untrusted() {
            Self::KeyUntrusted(err.to_string())
        } else {
            Self::SignatureInvalid(err.to_string())
        }
    }
}

/// Verify and strictly validate a raw `control-plane-overlay.v1.json` + `.sig`
/// pair using the compiled dual-slot Ed25519 trust anchors.
pub fn verify_and_parse_control_plane_overlay(
    raw_json: &[u8],
    raw_sig: &[u8],
    now_utc: DateTime<Utc>,
    min_revision: u64,
) -> Result<ControlPlaneOverlayV1, OverlayError> {
    let key_id = preflight_signed_overlay_bytes(raw_json, raw_sig)?;
    verify_signed_bytes(&key_id, raw_json, raw_sig)?;
    parse_and_validate_verified_overlay(raw_json, &key_id, now_utc, min_revision)
}

/// Verify and strictly validate a raw overlay pair using explicit Ed25519
/// trust anchors (used by deterministic loopback/unit tests).
pub fn verify_and_parse_control_plane_overlay_with_keys(
    raw_json: &[u8],
    raw_sig: &[u8],
    now_utc: DateTime<Utc>,
    min_revision: u64,
    keys: &[TrustedEd25519Key],
) -> Result<ControlPlaneOverlayV1, OverlayError> {
    let key_id = preflight_signed_overlay_bytes(raw_json, raw_sig)?;
    verify_signed_bytes_with_keys(&key_id, raw_json, raw_sig, keys)?;
    parse_and_validate_verified_overlay(raw_json, &key_id, now_utc, min_revision)
}

fn preflight_signed_overlay_bytes(raw_json: &[u8], raw_sig: &[u8]) -> Result<String, OverlayError> {
    if raw_json.is_empty() {
        return Err(OverlayError::SchemaInvalid("empty overlay JSON".to_owned()));
    }
    if raw_json.len() > MAX_SIGNED_JSON_BYTES {
        return Err(OverlayError::TooLarge(format!(
            "overlay JSON exceeds {MAX_SIGNED_JSON_BYTES} bytes"
        )));
    }
    if raw_sig.is_empty() {
        return Err(OverlayError::SignatureInvalid(
            "empty overlay signature".to_owned(),
        ));
    }
    if raw_sig.len() > MAX_SIGNATURE_BYTES {
        return Err(OverlayError::TooLarge(format!(
            "overlay signature exceeds {MAX_SIGNATURE_BYTES} bytes"
        )));
    }
    let json_text = std::str::from_utf8(raw_json)
        .map_err(|_| OverlayError::SchemaInvalid("overlay JSON must be valid UTF-8".to_owned()))?;
    reject_duplicate_json_keys(json_text)?;

    #[derive(Deserialize)]
    struct KeyIdEnvelope {
        key_id: String,
    }
    let envelope: KeyIdEnvelope = serde_json::from_str(json_text)
        .map_err(|e| OverlayError::SchemaInvalid(format!("cannot extract key_id: {e}")))?;
    Ok(envelope.key_id)
}

fn parse_and_validate_verified_overlay(
    raw_json: &[u8],
    verified_key_id: &str,
    now_utc: DateTime<Utc>,
    min_revision: u64,
) -> Result<ControlPlaneOverlayV1, OverlayError> {
    let overlay: ControlPlaneOverlayV1 = serde_json::from_slice(raw_json)
        .map_err(|e| OverlayError::SchemaInvalid(format!("invalid overlay schema: {e}")))?;
    if overlay.key_id != verified_key_id {
        return Err(OverlayError::KeyUntrusted(
            "key_id mismatch after parse".to_owned(),
        ));
    }
    validate_control_plane_overlay(&overlay, now_utc, min_revision)?;
    Ok(overlay)
}

/// Validate all schema, freshness, anti-rollback, identifier, count-cap, and
/// URL/host allowlist invariants on an already-parsed overlay.
pub fn validate_control_plane_overlay(
    overlay: &ControlPlaneOverlayV1,
    now_utc: DateTime<Utc>,
    min_revision: u64,
) -> Result<(), OverlayError> {
    if overlay.artifact_type != CONTROL_PLANE_ARTIFACT_TYPE {
        return Err(OverlayError::ArtifactTypeMismatch(format!(
            "expected {CONTROL_PLANE_ARTIFACT_TYPE}, got {}",
            overlay.artifact_type
        )));
    }
    if overlay.schema_version != SUPPORTED_CONTROL_PLANE_SCHEMA_VERSION {
        return Err(OverlayError::VersionUnsupported(format!(
            "unsupported schema_version {}",
            overlay.schema_version
        )));
    }
    if overlay.min_client_schema_version == 0
        || overlay.min_client_schema_version > SUPPORTED_CONTROL_PLANE_SCHEMA_VERSION
    {
        return Err(OverlayError::VersionUnsupported(format!(
            "client schema version {SUPPORTED_CONTROL_PLANE_SCHEMA_VERSION} does not satisfy min_client_schema_version {}",
            overlay.min_client_schema_version
        )));
    }

    let published_at = parse_rfc3339_utc(&overlay.published_at, "published_at")?;
    let expires_at = parse_rfc3339_utc(&overlay.expires_at, "expires_at")?;
    if published_at >= expires_at {
        return Err(OverlayError::SchemaInvalid(
            "published_at must be strictly earlier than expires_at".to_owned(),
        ));
    }
    if (expires_at - published_at).num_seconds() > MAX_OVERLAY_VALIDITY_SECS {
        return Err(OverlayError::ValidityWindowTooLong(
            "overlay validity window exceeds 180 days".to_owned(),
        ));
    }
    if published_at.timestamp()
        > now_utc
            .timestamp()
            .saturating_add(CLOCK_SKEW_TOLERANCE_SECS)
    {
        return Err(OverlayError::NotYetValid(format!(
            "overlay published_at {} is in the future",
            overlay.published_at
        )));
    }
    if now_utc > expires_at {
        return Err(OverlayError::Expired(format!(
            "overlay expired at {}",
            overlay.expires_at
        )));
    }

    if overlay.revision == 0 || overlay.revision < min_revision {
        return Err(OverlayError::RevisionRollback(format!(
            "overlay revision {} is older than required minimum {}",
            overlay.revision, min_revision
        )));
    }

    validate_catalog_overlays(&overlay.catalog_overlays)?;
    if let Some(notice) = &overlay.release_notice {
        validate_release_notice(notice)?;
    }
    if let Some(pointer) = &overlay.skill_pack_catalog {
        validate_skill_pack_catalog_pointer(pointer)?;
    }
    Ok(())
}

fn validate_skill_pack_catalog_pointer(
    pointer: &SkillPackCatalogPointerV1,
) -> Result<(), OverlayError> {
    if pointer.artifact_type != CONTROL_PLANE_SKILL_CATALOG_ARTIFACT_TYPE {
        return Err(OverlayError::ArtifactTypeMismatch(format!(
            "expected {CONTROL_PLANE_SKILL_CATALOG_ARTIFACT_TYPE}, got {}",
            pointer.artifact_type
        )));
    }
    if pointer.revision == 0 {
        return Err(OverlayError::SchemaInvalid(
            "skill_pack_catalog.revision must be >= 1".to_owned(),
        ));
    }
    validate_safe_absolute_path(&pointer.json_path, "skill_pack_catalog.json_path")?;
    validate_safe_absolute_path(&pointer.sig_path, "skill_pack_catalog.sig_path")?;
    let json_allowed = ALLOWED_SKILL_CATALOG_PATH_PREFIXES
        .iter()
        .any(|prefix| pointer.json_path.starts_with(prefix));
    let sig_allowed = ALLOWED_SKILL_CATALOG_PATH_PREFIXES
        .iter()
        .any(|prefix| pointer.sig_path.starts_with(prefix));
    if !json_allowed || !sig_allowed {
        return Err(OverlayError::UrlDisallowed(
            "skill_pack_catalog paths must reside under allowlisted control-plane prefixes"
                .to_owned(),
        ));
    }
    if pointer.sig_path != format!("{}.sig", pointer.json_path) {
        return Err(OverlayError::SchemaInvalid(
            "skill_pack_catalog.sig_path must equal json_path + '.sig'".to_owned(),
        ));
    }
    let valid_sha = pointer.sha256.len() == 64
        && pointer
            .sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid_sha {
        return Err(OverlayError::SchemaInvalid(
            "skill_pack_catalog.sha256 must be 64 lowercase hex characters".to_owned(),
        ));
    }
    Ok(())
}

fn validate_catalog_overlays(catalog: &CatalogOverlaysV1) -> Result<(), OverlayError> {
    if catalog.nisar_l_band_collections.len() > MAX_NISAR_OVERLAY_ENTRIES {
        return Err(OverlayError::SchemaInvalid(format!(
            "nisar_l_band_collections exceeds cap {MAX_NISAR_OVERLAY_ENTRIES}"
        )));
    }
    if !catalog.provider_collection_bindings.is_empty() {
        return Err(OverlayError::SchemaInvalid(
            "provider_collection_bindings is not yet supported by runtime consumers".to_owned(),
        ));
    }
    if catalog.resource_registry_patches.len() > MAX_RESOURCE_REGISTRY_PATCH_ENTRIES {
        return Err(OverlayError::SchemaInvalid(format!(
            "resource_registry_patches exceeds cap {MAX_RESOURCE_REGISTRY_PATCH_ENTRIES}"
        )));
    }

    for (idx, entry) in catalog.nisar_l_band_collections.iter().enumerate() {
        let prefix = format!("catalog_overlays.nisar_l_band_collections[{idx}]");
        if !matches!(entry.science_level.as_str(), "L1" | "L2" | "L3") {
            return Err(OverlayError::SchemaInvalid(format!(
                "{prefix}.science_level must be L1, L2, or L3"
            )));
        }
        validate_short_name(&entry.short_name, &format!("{prefix}.short_name"))?;
        if let Some(cid) = entry.collection_concept_id.as_deref() {
            validate_collection_id(cid, &format!("{prefix}.collection_concept_id"))?;
            if entry.provider_endpoint_id == AllowlistedProviderEndpointId::AsfCmrUmm
                && !is_valid_asf_concept_id(cid)
            {
                return Err(OverlayError::SchemaInvalid(format!(
                    "{prefix}.collection_concept_id must match ^C[0-9]{{6,15}}-[A-Z0-9_]{{2,16}}$"
                )));
            }
        }
        if let Some(crid) = entry.crid.as_deref() {
            validate_crid(crid, &format!("{prefix}.crid"))?;
        }
        if let Some(spec) = entry.product_specification_version.as_deref() {
            validate_spec_version(spec, &format!("{prefix}.product_specification_version"))?;
        }
        if let Some(profile_id) = entry.profile_id.as_deref() {
            validate_stable_id(profile_id, &format!("{prefix}.profile_id"))?;
        }
        validate_temporal_window(
            entry.temporal_start.as_deref(),
            entry.temporal_end.as_deref(),
            &prefix,
        )?;
        if let Some(notice) = &entry.deprecation_notice {
            notice.validate(&format!("{prefix}.deprecation_notice"))?;
        }
        if let Some(notes) = entry.notes.as_deref() {
            validate_bounded_text(notes, &format!("{prefix}.notes"))?;
        }
    }

    for (idx, binding) in catalog.provider_collection_bindings.iter().enumerate() {
        let prefix = format!("catalog_overlays.provider_collection_bindings[{idx}]");
        validate_stable_id(&binding.binding_id, &format!("{prefix}.binding_id"))?;
        validate_short_name(&binding.mission, &format!("{prefix}.mission"))?;
        validate_short_name(&binding.product_family, &format!("{prefix}.product_family"))?;
        validate_short_name(&binding.short_name, &format!("{prefix}.short_name"))?;
        validate_collection_id(&binding.collection_id, &format!("{prefix}.collection_id"))?;
        validate_short_name(&binding.release_tier, &format!("{prefix}.release_tier"))?;
        if binding.aliases.len() > MAX_ALIAS_COUNT {
            return Err(OverlayError::SchemaInvalid(format!(
                "{prefix}.aliases exceeds cap {MAX_ALIAS_COUNT}"
            )));
        }
        for alias in &binding.aliases {
            validate_short_name(alias, &format!("{prefix}.aliases"))?;
        }
        validate_temporal_window(
            binding.temporal_start.as_deref(),
            binding.temporal_end.as_deref(),
            &prefix,
        )?;
        if let Some(notice) = &binding.deprecation_notice {
            notice.validate(&format!("{prefix}.deprecation_notice"))?;
        }
    }

    for (idx, patch) in catalog.resource_registry_patches.iter().enumerate() {
        let prefix = format!("catalog_overlays.resource_registry_patches[{idx}]");
        validate_stable_id(&patch.resource_id, &format!("{prefix}.resource_id"))?;
        validate_stable_id(
            &patch.base_resource_id,
            &format!("{prefix}.base_resource_id"),
        )?;
        validate_bounded_text(&patch.display_name, &format!("{prefix}.display_name"))?;
        validate_collection_id(
            &patch.native_collection_id,
            &format!("{prefix}.native_collection_id"),
        )?;
        if patch.provider_endpoint_id == AllowlistedProviderEndpointId::AsfCmrUmm
            && !is_valid_asf_concept_id(&patch.native_collection_id)
        {
            return Err(OverlayError::SchemaInvalid(format!(
                "{prefix}.native_collection_id must be a valid ASF concept id"
            )));
        }
        validate_short_name(
            &patch.collection_short_name,
            &format!("{prefix}.collection_short_name"),
        )?;
        if let Some(qs) = patch.quality_status.as_deref() {
            validate_short_name(qs, &format!("{prefix}.quality_status"))?;
        }
        if let Some(crid) = patch.crid.as_deref() {
            validate_crid(crid, &format!("{prefix}.crid"))?;
        }
        if let Some(spec) = patch.product_specification_version.as_deref() {
            validate_spec_version(spec, &format!("{prefix}.product_specification_version"))?;
        }
        validate_temporal_window(
            patch.temporal_start.as_deref(),
            patch.temporal_end.as_deref(),
            &prefix,
        )?;
        if let Some(notice) = &patch.deprecation_notice {
            notice.validate(&format!("{prefix}.deprecation_notice"))?;
        }
    }
    Ok(())
}

fn validate_release_notice(notice: &ReleaseNoticeV1) -> Result<(), OverlayError> {
    if !matches!(notice.channel.as_str(), "stable" | "beta") {
        return Err(OverlayError::SchemaInvalid(format!(
            "release_notice.channel '{}' is unsupported",
            notice.channel
        )));
    }
    validate_semver(&notice.latest_version, "release_notice.latest_version")?;
    validate_semver(
        &notice.recommended_version,
        "release_notice.recommended_version",
    )?;
    validate_semver(
        &notice.min_supported_version,
        "release_notice.min_supported_version",
    )?;
    parse_rfc3339_utc(&notice.published_at, "release_notice.published_at")?;
    if let Some(severity) = notice.severity.as_deref() {
        if !matches!(severity, "info" | "recommended" | "critical") {
            return Err(OverlayError::SchemaInvalid(format!(
                "release_notice.severity '{severity}' is unsupported"
            )));
        }
    }
    if let Some(summary) = &notice.summary {
        summary.validate("release_notice.summary")?;
    }
    if let Some(pages) = &notice.download_pages {
        validate_download_pages(pages)?;
    }
    Ok(())
}

fn validate_download_pages(pages: &ReleaseDownloadPages) -> Result<(), OverlayError> {
    if let Some(path) = pages.github_releases_path.as_deref() {
        validate_safe_absolute_path(path, "download_pages.github_releases_path")?;
        if !path.starts_with(OFFICIAL_GITHUB_REPO_PATH_PREFIX) {
            return Err(OverlayError::UrlDisallowed(format!(
                "github_releases_path must start with {OFFICIAL_GITHUB_REPO_PATH_PREFIX}"
            )));
        }
        validate_download_page_url(&format!("https://github.com{path}"))?;
    }

    if let Some(host) = pages.cn_mirror_host.as_deref() {
        let lower = host.to_ascii_lowercase();
        if lower != host || host.ends_with('.') {
            return Err(OverlayError::UrlDisallowed(format!(
                "cn_mirror_host '{host}' must be lowercase without trailing dot"
            )));
        }
        if lower == FORBIDDEN_MIRROR_HOST {
            return Err(OverlayError::UrlDisallowed(
                "api.eostage.org is forbidden in download_pages".to_owned(),
            ));
        }
        if !ALLOWED_MIRROR_HOSTS.contains(&lower.as_str()) {
            return Err(OverlayError::UrlDisallowed(format!(
                "cn_mirror_host '{host}' is not in the official mirror allowlist"
            )));
        }
    }

    if let Some(path) = pages.cn_mirror_path.as_deref() {
        validate_safe_absolute_path(path, "download_pages.cn_mirror_path")?;
        let host = pages.cn_mirror_host.as_deref().ok_or_else(|| {
            OverlayError::UrlDisallowed("cn_mirror_path requires cn_mirror_host".to_owned())
        })?;
        validate_download_page_url(&format!("https://{host}{path}"))?;
    }

    if let Some(path) = pages.release_manifest_path.as_deref() {
        validate_safe_absolute_path(path, "download_pages.release_manifest_path")?;
        let host = pages.cn_mirror_host.as_deref().ok_or_else(|| {
            OverlayError::UrlDisallowed("release_manifest_path requires cn_mirror_host".to_owned())
        })?;
        validate_download_page_url(&format!("https://{host}{path}"))?;
    }
    Ok(())
}

/// Strictly validate an HTTPS download-page or release-manifest URL against
/// the official host/path allowlist (`github.com/hhanmj/EOStage/`,
/// `assets.eostage.org`, `eostage.org` — explicitly forbidding
/// `api.eostage.org`).
pub fn validate_download_page_url(raw: &str) -> Result<Url, OverlayError> {
    if raw.is_empty()
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(OverlayError::UrlDisallowed(
            "download URL is empty or contains invalid characters".to_owned(),
        ));
    }
    reject_traversal(raw)?;
    let parsed = Url::parse(raw)
        .map_err(|e| OverlayError::UrlDisallowed(format!("invalid download URL: {e}")))?;
    if parsed.scheme() != "https" {
        return Err(OverlayError::UrlDisallowed(
            "download URL must use HTTPS".to_owned(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(OverlayError::UrlDisallowed(
            "download URL must not contain credentials".to_owned(),
        ));
    }
    if parsed.port_or_known_default() != Some(443) {
        return Err(OverlayError::UrlDisallowed(
            "download URL must use port 443".to_owned(),
        ));
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| OverlayError::UrlDisallowed("download URL missing host".to_owned()))?;
    if host.ends_with('.') || host.parse::<std::net::IpAddr>().is_ok() {
        return Err(OverlayError::UrlDisallowed(format!(
            "download URL host '{host}' is disallowed"
        )));
    }
    let lower_host = host.to_ascii_lowercase();
    if lower_host == FORBIDDEN_MIRROR_HOST {
        return Err(OverlayError::UrlDisallowed(
            "api.eostage.org is forbidden for download pages".to_owned(),
        ));
    }
    let path = parsed.path();
    let allowed = match lower_host.as_str() {
        "github.com" => path.starts_with(OFFICIAL_GITHUB_REPO_PATH_PREFIX),
        h if ALLOWED_MIRROR_HOSTS.contains(&h) => path.starts_with('/'),
        _ => false,
    };
    if !allowed {
        return Err(OverlayError::UrlDisallowed(format!(
            "download URL host/path is not allowlisted: {lower_host}{path}"
        )));
    }
    Ok(parsed)
}

fn validate_safe_absolute_path(path: &str, field: &str) -> Result<(), OverlayError> {
    if !path.starts_with('/') || path.starts_with("//") || path.len() > 256 {
        return Err(OverlayError::UrlDisallowed(format!(
            "{field} must be a single-leading-slash relative path <= 256 chars"
        )));
    }
    if path.contains('?')
        || path.contains('#')
        || path.contains('\\')
        || path
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(OverlayError::UrlDisallowed(format!(
            "{field} contains disallowed characters"
        )));
    }
    reject_traversal(path)?;
    Ok(())
}

fn reject_traversal(input: &str) -> Result<(), OverlayError> {
    let lower = input.to_ascii_lowercase();
    if input.contains("..")
        || lower.contains("%2e%2e")
        || lower.contains("%2e.")
        || lower.contains(".%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
    {
        return Err(OverlayError::UrlDisallowed(
            "path traversal sequences are disallowed".to_owned(),
        ));
    }
    Ok(())
}

fn parse_rfc3339_utc(raw: &str, field: &str) -> Result<DateTime<Utc>, OverlayError> {
    let parsed = DateTime::parse_from_rfc3339(raw)
        .map_err(|e| OverlayError::SchemaInvalid(format!("{field} invalid RFC3339: {e}")))?;
    if parsed.offset().local_minus_utc() != 0 {
        return Err(OverlayError::SchemaInvalid(format!(
            "{field} must be UTC (Z)"
        )));
    }
    Ok(parsed.with_timezone(&Utc))
}

fn validate_temporal_window(
    start: Option<&str>,
    end: Option<&str>,
    prefix: &str,
) -> Result<(), OverlayError> {
    let parsed_start = start
        .map(|s| parse_rfc3339_utc(s, &format!("{prefix}.temporal_start")))
        .transpose()?;
    let parsed_end = end
        .map(|e| parse_rfc3339_utc(e, &format!("{prefix}.temporal_end")))
        .transpose()?;
    if let (Some(s), Some(e)) = (parsed_start, parsed_end) {
        if s > e {
            return Err(OverlayError::SchemaInvalid(format!(
                "{prefix}.temporal_start must not be after temporal_end"
            )));
        }
    }
    Ok(())
}

fn validate_short_name(value: &str, field: &str) -> Result<(), OverlayError> {
    let ok = (3..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if !ok {
        return Err(OverlayError::SchemaInvalid(format!(
            "{field} must match ^[A-Za-z0-9_.-]{{3,64}}$"
        )));
    }
    Ok(())
}

fn validate_collection_id(value: &str, field: &str) -> Result<(), OverlayError> {
    validate_short_name(value, field)
}

fn is_valid_asf_concept_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('C') else {
        return false;
    };
    let Some((digits, provider)) = rest.split_once('-') else {
        return false;
    };
    (6..=15).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (2..=16).contains(&provider.len())
        && provider
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn validate_crid(value: &str, field: &str) -> Result<(), OverlayError> {
    let ok = value.strip_prefix('P').is_some_and(|digits| {
        (4..=8).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    });
    if !ok {
        return Err(OverlayError::SchemaInvalid(format!(
            "{field} must match ^P[0-9]{{4,8}}$"
        )));
    }
    Ok(())
}

fn validate_spec_version(value: &str, field: &str) -> Result<(), OverlayError> {
    let parts: Vec<&str> = value.split('.').collect();
    let ok = parts.len() == 3
        && parts
            .iter()
            .all(|p| (1..=2).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()));
    if !ok {
        return Err(OverlayError::SchemaInvalid(format!(
            "{field} must match ^[0-9]{{1,2}}\\.[0-9]{{1,2}}\\.[0-9]{{1,2}}$"
        )));
    }
    Ok(())
}

fn validate_stable_id(value: &str, field: &str) -> Result<(), OverlayError> {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return Err(OverlayError::SchemaInvalid(format!("{field} is empty")));
    };
    let ok = (3..=96).contains(&value.len())
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if !ok {
        return Err(OverlayError::SchemaInvalid(format!(
            "{field} must match ^[a-z0-9][a-z0-9._-]{{2,95}}$"
        )));
    }
    Ok(())
}

fn validate_semver(value: &str, field: &str) -> Result<(), OverlayError> {
    let (core, pre) = match value.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (value, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    let core_ok = parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit()));
    let pre_ok = pre.is_none_or(|p| {
        !p.is_empty()
            && p.len() <= 32
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    });
    if !core_ok || !pre_ok {
        return Err(OverlayError::SchemaInvalid(format!(
            "{field} must be valid SemVer"
        )));
    }
    Ok(())
}

fn validate_bounded_text(value: &str, field: &str) -> Result<(), OverlayError> {
    if value.chars().count() > MAX_NOTICE_TEXT_CHARS {
        return Err(OverlayError::SchemaInvalid(format!(
            "{field} exceeds {MAX_NOTICE_TEXT_CHARS} chars"
        )));
    }
    if value.chars().any(|ch| (ch as u32) < 0x20 && ch != '\n') {
        return Err(OverlayError::SchemaInvalid(format!(
            "{field} contains control characters"
        )));
    }
    Ok(())
}

/// Fail-closed JSON object duplicate-key detector using a bounded recursive
/// parser that handles full RFC 8259 string escapes.
fn reject_duplicate_json_keys(input: &str) -> Result<(), OverlayError> {
    struct Scanner<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl<'a> Scanner<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len()
                && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
            {
                self.pos += 1;
            }
        }

        fn scan_value(&mut self, depth: usize) -> Result<(), OverlayError> {
            if depth > 32 {
                return Err(OverlayError::SchemaInvalid(
                    "JSON nesting depth exceeds limit".to_owned(),
                ));
            }
            self.skip_ws();
            let Some(&b) = self.bytes.get(self.pos) else {
                return Err(OverlayError::SchemaInvalid(
                    "unexpected end of JSON".to_owned(),
                ));
            };
            match b {
                b'{' => self.scan_object(depth + 1),
                b'[' => self.scan_array(depth + 1),
                b'"' => {
                    let _ = self.scan_string()?;
                    Ok(())
                }
                _ => {
                    while self.pos < self.bytes.len()
                        && !matches!(
                            self.bytes[self.pos],
                            b',' | b']' | b'}' | b' ' | b'\t' | b'\r' | b'\n'
                        )
                    {
                        self.pos += 1;
                    }
                    Ok(())
                }
            }
        }

        fn scan_object(&mut self, depth: usize) -> Result<(), OverlayError> {
            self.pos += 1; // '{'
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b'}') {
                self.pos += 1;
                return Ok(());
            }
            let mut seen = HashSet::new();
            loop {
                self.skip_ws();
                if self.bytes.get(self.pos) != Some(&b'"') {
                    return Err(OverlayError::SchemaInvalid(
                        "expected JSON object key".to_owned(),
                    ));
                }
                let key = self.scan_string()?;
                if !seen.insert(key.clone()) {
                    return Err(OverlayError::DuplicateKey(format!(
                        "duplicate JSON key '{key}'"
                    )));
                }
                self.skip_ws();
                if self.bytes.get(self.pos) != Some(&b':') {
                    return Err(OverlayError::SchemaInvalid(
                        "expected ':' in JSON object".to_owned(),
                    ));
                }
                self.pos += 1;
                self.scan_value(depth)?;
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(b',') => self.pos += 1,
                    Some(b'}') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    _ => {
                        return Err(OverlayError::SchemaInvalid(
                            "expected ',' or '}' in JSON object".to_owned(),
                        ));
                    }
                }
            }
        }

        fn scan_array(&mut self, depth: usize) -> Result<(), OverlayError> {
            self.pos += 1; // '['
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b']') {
                self.pos += 1;
                return Ok(());
            }
            loop {
                self.scan_value(depth)?;
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(b',') => self.pos += 1,
                    Some(b']') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    _ => {
                        return Err(OverlayError::SchemaInvalid(
                            "expected ',' or ']' in JSON array".to_owned(),
                        ));
                    }
                }
            }
        }

        fn scan_string(&mut self) -> Result<String, OverlayError> {
            let start = self.pos;
            self.pos += 1; // '"'
            while self.pos < self.bytes.len() {
                match self.bytes[self.pos] {
                    b'\\' => self.pos += 2,
                    b'"' => {
                        self.pos += 1;
                        let slice =
                            std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
                                OverlayError::SchemaInvalid("invalid UTF-8 string".to_owned())
                            })?;
                        return serde_json::from_str::<String>(slice).map_err(|e| {
                            OverlayError::SchemaInvalid(format!("invalid JSON string escape: {e}"))
                        });
                    }
                    _ => self.pos += 1,
                }
            }
            Err(OverlayError::SchemaInvalid(
                "unterminated JSON string".to_owned(),
            ))
        }
    }

    let mut scanner = Scanner {
        bytes: input.as_bytes(),
        pos: 0,
    };
    scanner.scan_value(0)?;
    scanner.skip_ws();
    if scanner.pos != scanner.bytes.len() {
        return Err(OverlayError::SchemaInvalid(
            "trailing bytes after JSON value".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ed25519_trust::{install_test_trusted_keys, KEY_ID_PRIMARY};
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use chrono::TimeZone;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    fn make_keypair() -> (Ed25519KeyPair, TrustedEd25519Key) {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("pkcs8");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("keypair");
        let mut pub_bytes = [0u8; 32];
        pub_bytes.copy_from_slice(pair.public_key().as_ref());
        (
            pair,
            TrustedEd25519Key {
                key_id: KEY_ID_PRIMARY,
                active: true,
                public_key_bytes: pub_bytes,
            },
        )
    }

    fn sample_overlay_json() -> serde_json::Value {
        json!({
            "artifact_type": CONTROL_PLANE_ARTIFACT_TYPE,
            "schema_version": 1,
            "min_client_schema_version": 1,
            "revision": 2026122301_u64,
            "key_id": KEY_ID_PRIMARY,
            "published_at": "2026-12-23T00:00:00Z",
            "expires_at": "2027-06-21T00:00:00Z",
            "refresh_hint_seconds": 28800,
            "catalog_overlays": {
                "nisar_l_band_collections": [
                    {
                        "operation": "upsert",
                        "band": "L",
                        "product_type": "RSLC",
                        "science_level": "L1",
                        "tier": "validated",
                        "short_name": "NISAR_L1_RSLC_V1",
                        "collection_concept_id": "C3622236985-ASF",
                        "availability": "available",
                        "provider_endpoint_id": "asf_cmr_umm",
                        "supports_client_subset_v2": true,
                        "crid": "P05036",
                        "product_specification_version": "1.6.0",
                        "profile_id": "asf.nisar.l.rslc.validated.v1",
                        "temporal_start": "2026-10-21T00:00:00Z",
                        "temporal_end": null,
                        "deprecation_notice": null,
                        "notes": "NISAR L-band Level-1 RSLC Validated collection."
                    }
                ],
                "provider_collection_bindings": [],
                "resource_registry_patches": [
                    {
                        "operation": "upsert",
                        "resource_id": "science.nisar.l.rslc.validated.v1",
                        "base_resource_id": "science.nisar.l.rslc.provisional.v1",
                        "display_name": "NISAR L-Band RSLC (Validated)",
                        "provider_endpoint_id": "asf_cmr_umm",
                        "native_collection_id": "C3622236985-ASF",
                        "collection_short_name": "NISAR_L1_RSLC_V1",
                        "quality_status": "Validated",
                        "crid": "P05036",
                        "product_specification_version": "1.6.0",
                        "temporal_start": "2026-10-21T00:00:00Z",
                        "temporal_end": null,
                        "deprecation_notice": null
                    }
                ]
            },
            "release_notice": {
                "channel": "stable",
                "latest_version": "0.1.4",
                "recommended_version": "0.1.4",
                "min_supported_version": "0.1.2",
                "published_at": "2026-12-23T00:00:00Z",
                "severity": "info",
                "summary": {
                    "en": "EOStage 0.1.4 adds NISAR Validated support.",
                    "zh-CN": "EOStage 0.1.4 新增 NISAR 正式版支持。",
                    "ja": "EOStage 0.1.4 は NISAR Validated に対応しました。"
                },
                "download_pages": {
                    "github_releases_path": "/hhanmj/EOStage/releases/latest",
                    "cn_mirror_host": "assets.eostage.org",
                    "cn_mirror_path": "/releases/stable/download.html",
                    "release_manifest_path": "/releases/stable/release-manifest.v1.json"
                }
            }
        })
    }

    fn sign_bytes(pair: &Ed25519KeyPair, raw: &[u8]) -> Vec<u8> {
        STANDARD.encode(pair.sign(raw).as_ref()).into_bytes()
    }

    fn fixed_now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 23, 1, 0, 0).unwrap()
    }

    #[test]
    fn valid_signed_overlay_passes_and_clamps_refresh_hint() {
        let (pair, trusted) = make_keypair();
        let _guard = install_test_trusted_keys(vec![trusted]);
        let mut doc = sample_overlay_json();
        doc["refresh_hint_seconds"] = json!(10);
        let raw = serde_json::to_vec(&doc).unwrap();
        let sig = sign_bytes(&pair, &raw);
        let overlay = verify_and_parse_control_plane_overlay(&raw, &sig, fixed_now(), 0).unwrap();
        assert_eq!(overlay.revision, 2026122301);
        assert_eq!(
            overlay.clamped_refresh_hint_seconds(),
            MIN_REFRESH_HINT_SECONDS
        );
    }

    #[test]
    fn rejects_duplicate_json_keys_and_wrong_artifact_type() {
        let (pair, trusted) = make_keypair();
        let _guard = install_test_trusted_keys(vec![trusted]);
        let dup_raw = br#"{"key_id":"eostage-release-2026-primary","key_id":"other"}"#;
        let dup_sig = sign_bytes(&pair, dup_raw);
        assert_eq!(
            verify_and_parse_control_plane_overlay(dup_raw, &dup_sig, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_DUPLICATE_KEY"
        );

        let mut doc = sample_overlay_json();
        doc["artifact_type"] = json!("eostage.release_manifest.v1");
        let raw = serde_json::to_vec(&doc).unwrap();
        let sig = sign_bytes(&pair, &raw);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw, &sig, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_ARTIFACT_TYPE_MISMATCH"
        );
    }

    #[test]
    fn rejects_disallowed_github_path_and_api_eostage_org_mirror() {
        let (pair, trusted) = make_keypair();
        let _guard = install_test_trusted_keys(vec![trusted]);

        let mut wrong_repo = sample_overlay_json();
        wrong_repo["release_notice"]["download_pages"]["github_releases_path"] =
            json!("/EOStage/EOStage/releases/latest");
        let raw = serde_json::to_vec(&wrong_repo).unwrap();
        let sig = sign_bytes(&pair, &raw);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw, &sig, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_URL_DISALLOWED"
        );

        let mut api_host = sample_overlay_json();
        api_host["release_notice"]["download_pages"]["cn_mirror_host"] = json!("api.eostage.org");
        let raw = serde_json::to_vec(&api_host).unwrap();
        let sig = sign_bytes(&pair, &raw);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw, &sig, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_URL_DISALLOWED"
        );

        let mut unknown_endpoint = sample_overlay_json();
        unknown_endpoint["catalog_overlays"]["nisar_l_band_collections"][0]
            ["provider_endpoint_id"] = json!("https://evil.example/cmr");
        let raw = serde_json::to_vec(&unknown_endpoint).unwrap();
        let sig = sign_bytes(&pair, &raw);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw, &sig, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_SCHEMA_INVALID"
        );
    }

    #[test]
    fn rejects_expired_future_long_lived_and_rollback_overlays() {
        let (pair, trusted) = make_keypair();
        let _guard = install_test_trusted_keys(vec![trusted]);
        let raw = serde_json::to_vec(&sample_overlay_json()).unwrap();
        let sig = sign_bytes(&pair, &raw);

        let after_expiry = Utc.with_ymd_and_hms(2027, 7, 1, 0, 0, 0).unwrap();
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw, &sig, after_expiry, 0)
                .unwrap_err()
                .code(),
            "OVERLAY_EXPIRED"
        );
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw, &sig, fixed_now(), 2026122302)
                .unwrap_err()
                .code(),
            "OVERLAY_REVISION_ROLLBACK"
        );
        let before_publish = Utc.with_ymd_and_hms(2026, 12, 22, 0, 0, 0).unwrap();
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw, &sig, before_publish, 0)
                .unwrap_err()
                .code(),
            "OVERLAY_NOT_YET_VALID"
        );

        let mut too_long = sample_overlay_json();
        too_long["expires_at"] = json!("2027-12-31T00:00:00Z");
        let raw_long = serde_json::to_vec(&too_long).unwrap();
        let sig_long = sign_bytes(&pair, &raw_long);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw_long, &sig_long, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_VALIDITY_WINDOW_TOO_LONG"
        );
    }

    #[test]
    fn validates_optional_skill_pack_catalog_pointer_and_rejects_bad_paths() {
        let (pair, trusted) = make_keypair();
        let _guard = install_test_trusted_keys(vec![trusted]);

        // Valid pointer succeeds.
        let mut with_ptr = sample_overlay_json();
        with_ptr["skill_pack_catalog"] = json!({
            "artifact_type": CONTROL_PLANE_SKILL_CATALOG_ARTIFACT_TYPE,
            "revision": 7,
            "json_path": "/eostage/v1/control-plane/skill-catalog.v1.json",
            "sig_path": "/eostage/v1/control-plane/skill-catalog.v1.json.sig",
            "sha256": "a".repeat(64)
        });
        let raw = serde_json::to_vec(&with_ptr).unwrap();
        let sig = sign_bytes(&pair, &raw);
        let parsed = verify_and_parse_control_plane_overlay(&raw, &sig, fixed_now(), 0).unwrap();
        assert_eq!(parsed.skill_pack_catalog.as_ref().unwrap().revision, 7);

        // Wrong artifact_type rejected.
        let mut bad_type = with_ptr.clone();
        bad_type["skill_pack_catalog"]["artifact_type"] = json!("wrong.type");
        let raw_bad = serde_json::to_vec(&bad_type).unwrap();
        let sig_bad = sign_bytes(&pair, &raw_bad);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw_bad, &sig_bad, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_ARTIFACT_TYPE_MISMATCH"
        );

        // Disallowed prefix / traversal rejected.
        let mut bad_prefix = with_ptr.clone();
        bad_prefix["skill_pack_catalog"]["json_path"] = json!("/evil/skill-catalog.v1.json");
        bad_prefix["skill_pack_catalog"]["sig_path"] = json!("/evil/skill-catalog.v1.json.sig");
        let raw_prefix = serde_json::to_vec(&bad_prefix).unwrap();
        let sig_prefix = sign_bytes(&pair, &raw_prefix);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw_prefix, &sig_prefix, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_URL_DISALLOWED"
        );

        // Mismatched sig_path rejected.
        let mut bad_sig_path = with_ptr.clone();
        bad_sig_path["skill_pack_catalog"]["sig_path"] =
            json!("/eostage/v1/control-plane/other.sig");
        let raw_sp = serde_json::to_vec(&bad_sig_path).unwrap();
        let sig_sp = sign_bytes(&pair, &raw_sp);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw_sp, &sig_sp, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_SCHEMA_INVALID"
        );

        // Bad sha256 rejected.
        let mut bad_sha = with_ptr;
        bad_sha["skill_pack_catalog"]["sha256"] = json!("NOT-HEX");
        let raw_sha = serde_json::to_vec(&bad_sha).unwrap();
        let sig_sha = sign_bytes(&pair, &raw_sha);
        assert_eq!(
            verify_and_parse_control_plane_overlay(&raw_sha, &sig_sha, fixed_now(), 0)
                .unwrap_err()
                .code(),
            "OVERLAY_SCHEMA_INVALID"
        );
    }
}
