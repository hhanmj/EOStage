//! Deterministic 3-tier offline-first skill pack catalog resolver,
//! Ed25519 signature + anti-rollback verifier, refresh preservation engine,
//! expired-cache offline grace mode, and host SemVer gating integration.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use insar_core::ed25519_trust::{
    verify_signed_bytes, verify_signed_bytes_with_keys, TrustVerifyError, TrustedEd25519Key,
    MAX_SIGNATURE_BYTES, MAX_SIGNED_JSON_BYTES,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::semver_gate::{evaluate_host_compatibility, HostCompatibility, SemVer};
use crate::skill_pack::{
    reject_duplicate_json_keys, reject_symlink_parent, validate_sha256_hex, validate_skill_pack_id,
    write_bytes_atomic, SkillPackError, SkillPackPermissions,
};

/// Signed artifact type identifier for EOStage skill pack catalogs.
pub const SKILL_CATALOG_ARTIFACT_TYPE: &str = "eostage.skill_pack_catalog.v1";
/// Supported skill pack catalog schema version.
pub const SKILL_CATALOG_SCHEMA_VERSION: u32 = 1;
/// Maximum number of skill pack entries allowed in a single catalog.
pub const MAX_SKILL_CATALOG_ENTRIES: usize = 256;
/// Maximum validity window (`expires_at - published_at`) accepted for signed catalogs (180 days).
pub const MAX_CATALOG_VALIDITY_SECS: i64 = 180 * 86_400;
/// Forward clock skew tolerance for `published_at` checks (5 minutes).
pub const CLOCK_SKEW_TOLERANCE_SECS: i64 = 300;
/// Maximum character count for catalog entry names and summaries.
pub const MAX_CATALOG_NAME_CHARS: usize = 128;
pub const MAX_CATALOG_SUMMARY_CHARS: usize = 512;

/// Standard filenames under `<app_data_dir>/skill-catalog/` and `<app_data_dir>/control-plane/`.
pub const OFFLINE_OVERRIDE_FILENAME: &str = "offline-override.v1.json";
pub const VERIFIED_CACHE_FILENAME: &str = "skill-catalog.v1.json";
pub const VERIFIED_CACHE_SIG_FILENAME: &str = "skill-catalog.v1.json.sig";
pub const CACHE_META_FILENAME: &str = "skill-catalog-meta.v1.json";
const CACHE_GEN_PREFIX: &str = "skill-catalog.v1.gen-";
const MAX_CACHE_FILENAME_BYTES: usize = 128;

static CACHE_GEN_NONCE: AtomicU64 = AtomicU64::new(0);

/// Compile-time embedded Tier 3 baseline catalog guaranteed available offline
/// with zero network or filesystem dependencies.
pub const BUILTIN_EMBEDDED_SKILL_CATALOG_JSON: &str = r#"{
  "artifact_type": "eostage.skill_pack_catalog.v1",
  "schema_version": 1,
  "revision": 0,
  "published_at": "2026-01-01T00:00:00Z",
  "expires_at": "2099-12-31T23:59:59Z",
  "entries": [
    {
      "id": "eostage.builtin.insar-coherence-qa",
      "name": "InSAR Coherence & Unwrapping QA",
      "version": "1.0.0",
      "api_version": "eostage.skill-pack.v1",
      "min_host_version": "0.2.0",
      "max_host_version_exclusive": "0.3.0",
      "content_digest": "0000000000000000000000000000000000000000000000000000000000000001",
      "permissions": {
        "data.read": true,
        "task.commit": false,
        "script.run": false,
        "mcp.tools": false
      },
      "summary": "Built-in read-only interferogram coherence and phase unwrapping quality-assessment guidance.",
      "deprecated": false
    }
  ]
}"#;

/// Active catalog resolution tier in strict precedence order:
/// `OfflineOverride > VerifiedLocalCache > BuiltinEmbedded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogTier {
    OfflineOverride,
    VerifiedLocalCache,
    BuiltinEmbedded,
}

/// Typed fail-closed errors for skill pack catalog parsing, verification,
/// anti-rollback, and host gating.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SkillCatalogError {
    #[error("CATALOG_TOO_LARGE: {0}")]
    TooLarge(String),
    #[error("CATALOG_DUPLICATE_KEY: {0}")]
    DuplicateKey(String),
    #[error("CATALOG_KEY_UNTRUSTED: {0}")]
    KeyUntrusted(String),
    #[error("CATALOG_SIGNATURE_INVALID: {0}")]
    SignatureInvalid(String),
    #[error("CATALOG_ARTIFACT_TYPE_MISMATCH: {0}")]
    ArtifactTypeMismatch(String),
    #[error("CATALOG_VERSION_UNSUPPORTED: {0}")]
    VersionUnsupported(String),
    #[error("CATALOG_EXPIRED: {0}")]
    Expired(String),
    #[error("CATALOG_NOT_YET_VALID: {0}")]
    NotYetValid(String),
    #[error("CATALOG_VALIDITY_WINDOW_TOO_LONG: {0}")]
    ValidityWindowTooLong(String),
    #[error("CATALOG_REVISION_ROLLBACK: {0}")]
    RevisionRollback(String),
    #[error("CATALOG_SCHEMA_INVALID: {0}")]
    SchemaInvalid(String),
    #[error("CATALOG_SYMLINK_REJECTED: {0}")]
    SymlinkRejected(String),
    #[error("CATALOG_PACK_NOT_FOUND: pack '{pack_id}' is not present in active catalog")]
    PackNotFound { pack_id: String },
    #[error("CATALOG_HOST_VERSION_INCOMPATIBLE: pack '{pack_id}' is incompatible with host")]
    HostVersionIncompatible {
        pack_id: String,
        compatibility: HostCompatibility,
    },
    #[error("CATALOG_IO_ERROR: {0}")]
    Io(String),
}

impl SkillCatalogError {
    /// Stable machine-readable error code for `CatalogRefreshOutcome::KeptCached`.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::TooLarge(_) => "CATALOG_TOO_LARGE",
            Self::DuplicateKey(_) => "CATALOG_DUPLICATE_KEY",
            Self::KeyUntrusted(_) => "CATALOG_KEY_UNTRUSTED",
            Self::SignatureInvalid(_) => "CATALOG_SIGNATURE_INVALID",
            Self::ArtifactTypeMismatch(_) => "CATALOG_ARTIFACT_TYPE_MISMATCH",
            Self::VersionUnsupported(_) => "CATALOG_VERSION_UNSUPPORTED",
            Self::Expired(_) => "CATALOG_EXPIRED",
            Self::NotYetValid(_) => "CATALOG_NOT_YET_VALID",
            Self::ValidityWindowTooLong(_) => "CATALOG_VALIDITY_WINDOW_TOO_LONG",
            Self::RevisionRollback(_) => "CATALOG_REVISION_ROLLBACK",
            Self::SchemaInvalid(_) => "CATALOG_SCHEMA_INVALID",
            Self::SymlinkRejected(_) => "CATALOG_SYMLINK_REJECTED",
            Self::PackNotFound { .. } => "CATALOG_PACK_NOT_FOUND",
            Self::HostVersionIncompatible { .. } => "CATALOG_HOST_VERSION_INCOMPATIBLE",
            Self::Io(_) => "CATALOG_IO_ERROR",
        }
    }
}

impl From<TrustVerifyError> for SkillCatalogError {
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

impl From<SkillPackError> for SkillCatalogError {
    fn from(err: SkillPackError) -> Self {
        match err {
            SkillPackError::DuplicateJsonKey(msg) => Self::DuplicateKey(msg),
            SkillPackError::SymlinkEscape { path } => Self::SymlinkRejected(path),
            SkillPackError::Io(msg) => Self::Io(msg),
            other => Self::SchemaInvalid(other.to_string()),
        }
    }
}

/// Pluggable Ed25519 signature verifier interface so production code reuses
/// `insar_core::ed25519_trust::verify_signed_bytes` (`TRUSTED_ED25519_KEYS`)
/// while tests can inject explicit trust anchors cleanly.
pub trait CatalogSignatureVerifier {
    fn verify(
        &self,
        key_id: &str,
        raw_json_bytes: &[u8],
        raw_sig_bytes: &[u8],
    ) -> Result<(), TrustVerifyError>;
}

/// Production verifier delegating directly to `insar_core::ed25519_trust::verify_signed_bytes`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProductionEd25519Verifier;

impl CatalogSignatureVerifier for ProductionEd25519Verifier {
    fn verify(
        &self,
        key_id: &str,
        raw_json_bytes: &[u8],
        raw_sig_bytes: &[u8],
    ) -> Result<(), TrustVerifyError> {
        verify_signed_bytes(key_id, raw_json_bytes, raw_sig_bytes)
    }
}

/// Explicit trust-anchor verifier delegating to `insar_core::ed25519_trust::verify_signed_bytes_with_keys`.
#[derive(Debug, Clone)]
pub struct StaticKeysEd25519Verifier {
    keys: Vec<TrustedEd25519Key>,
}

impl StaticKeysEd25519Verifier {
    pub fn new(keys: Vec<TrustedEd25519Key>) -> Self {
        Self { keys }
    }
}

impl CatalogSignatureVerifier for StaticKeysEd25519Verifier {
    fn verify(
        &self,
        key_id: &str,
        raw_json_bytes: &[u8],
        raw_sig_bytes: &[u8],
    ) -> Result<(), TrustVerifyError> {
        verify_signed_bytes_with_keys(key_id, raw_json_bytes, raw_sig_bytes, &self.keys)
    }
}

/// One skill pack entry inside a signed or embedded catalog index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillCatalogEntryV1 {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api_version: String,
    pub min_host_version: String,
    pub max_host_version_exclusive: String,
    /// Canonical content digest (runtime identity; independent of archive container).
    pub content_digest: String,
    /// Optional transfer-only archive SHA-256 used solely during download verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_sha256: Option<String>,
    pub permissions: SkillPackPermissions,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub deprecated: bool,
}

impl SkillCatalogEntryV1 {
    pub fn validate(&self) -> Result<(), SkillCatalogError> {
        validate_skill_pack_id(&self.id, "entries[].id")?;
        validate_bounded_catalog_text(&self.name, "entries[].name", MAX_CATALOG_NAME_CHARS, false)?;
        validate_bounded_catalog_text(
            &self.summary,
            "entries[].summary",
            MAX_CATALOG_SUMMARY_CHARS,
            true,
        )?;
        validate_skill_pack_id(&self.api_version, "entries[].api_version")?;

        let _pack_ver = SemVer::parse(&self.version).map_err(|e| {
            SkillCatalogError::SchemaInvalid(format!("entries['{}'].version invalid: {e}", self.id))
        })?;
        let min_host = SemVer::parse(&self.min_host_version).map_err(|e| {
            SkillCatalogError::SchemaInvalid(format!(
                "entries['{}'].min_host_version invalid: {e}",
                self.id
            ))
        })?;
        let max_host = SemVer::parse(&self.max_host_version_exclusive).map_err(|e| {
            SkillCatalogError::SchemaInvalid(format!(
                "entries['{}'].max_host_version_exclusive invalid: {e}",
                self.id
            ))
        })?;
        if min_host >= max_host {
            return Err(SkillCatalogError::SchemaInvalid(format!(
                "entries['{}'] min_host_version ({min_host}) must be < max_host_version_exclusive ({max_host})",
                self.id
            )));
        }

        validate_sha256_hex(
            &self.content_digest,
            &format!("entries['{}'].content_digest", self.id),
        )?;
        if let Some(transport) = &self.transport_sha256 {
            validate_sha256_hex(
                transport,
                &format!("entries['{}'].transport_sha256", self.id),
            )?;
        }
        Ok(())
    }

    /// Evaluate compatibility of this catalog entry against `host_version`.
    pub fn evaluate_host_compatibility(&self, host_version: &str) -> HostCompatibility {
        evaluate_host_compatibility(
            &self.api_version,
            &self.min_host_version,
            &self.max_host_version_exclusive,
            host_version,
        )
    }
}

/// Top-level skill pack catalog envelope (`skill-catalog.v1.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPackCatalogV1 {
    pub artifact_type: String,
    pub schema_version: u32,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    pub published_at: String,
    pub expires_at: String,
    #[serde(default)]
    pub entries: Vec<SkillCatalogEntryV1>,
}

/// Persisted metadata alongside `verified_local_cache` for anti-rollback floor,
/// atomic generation pointer switching, and conditional refresh state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillCatalogCacheMetaV1 {
    #[serde(default)]
    pub applied_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
    /// Active generation JSON filename inside `cache_dir`. When absent, falls back
    /// cleanly to legacy flat `skill-catalog.v1.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_json_file: Option<String>,
    /// Active generation detached signature filename inside `cache_dir`. When absent,
    /// falls back cleanly to legacy flat `skill-catalog.v1.json.sig`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_sig_file: Option<String>,
}

/// Result of a background or manual catalog refresh attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CatalogRefreshOutcome {
    Updated {
        previous_revision: u64,
        new_revision: u64,
        active_tier: CatalogTier,
    },
    NotModified {
        revision: u64,
        active_tier: CatalogTier,
    },
    KeptCached {
        revision: u64,
        active_tier: CatalogTier,
        reason_code: String,
    },
}

/// Transport-layer input handed into `SkillCatalogManager::apply_refresh`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogRefreshInput {
    /// Upstream confirmed HTTP 304 Not Modified.
    NotModified,
    /// Upstream delivered a candidate signed catalog JSON + detached signature.
    Payload {
        raw_json: Vec<u8>,
        raw_sig: Vec<u8>,
        etag: Option<String>,
    },
    /// Upstream transport/DNS/timeout/HTTP error.
    TransportFailure { reason_code: String },
}

/// Inspection record pairing a catalog pack entry with its exact host compatibility verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectedCatalogPack {
    pub entry: SkillCatalogEntryV1,
    pub compatibility: HostCompatibility,
}

/// Active resolved catalog state returned by the 3-tier offline-first resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSkillCatalog {
    pub active_tier: CatalogTier,
    pub catalog: SkillPackCatalogV1,
    /// `true` when `verified_local_cache` passed cryptographic verification but
    /// passed `expires_at` while offline. Keeps installed packs readable while
    /// blocking auto-installation of new remote packs.
    pub stale_offline: bool,
    /// Non-fatal fallback notes explaining why higher tiers were skipped or rejected.
    pub fallback_diagnostics: Vec<String>,
}

impl ResolvedSkillCatalog {
    /// Already-installed packs remain readable even when operating in offline
    /// stale-cache grace mode.
    pub fn can_read_installed_packs(&self) -> bool {
        true
    }

    /// Auto-installation of *new* remote packs is blocked whenever the active
    /// catalog is operating in expired offline grace mode (`stale_offline == true`).
    pub fn can_auto_install_new_remote_packs(&self) -> bool {
        !self.stale_offline
    }

    /// Determine whether `pack_id` may be loaded/installed under current freshness policy.
    pub fn can_use_pack_under_freshness_policy(&self, already_installed: bool) -> bool {
        already_installed || !self.stale_offline
    }

    /// Inspect every pack in the active catalog with its exact `HostCompatibility`
    /// status so incompatible packs remain visible with clear reasons in UI drawers.
    pub fn inspect_all_packs(&self, host_version: &str) -> Vec<InspectedCatalogPack> {
        self.catalog
            .entries
            .iter()
            .map(|entry| InspectedCatalogPack {
                compatibility: entry.evaluate_host_compatibility(host_version),
                entry: entry.clone(),
            })
            .collect()
    }

    /// Filter strictly to packs compatible with `host_version` for runtime exposure
    /// (`catalog`, `schema`, `execute`, `skill_read`, `mcp.tools`).
    pub fn runtime_compatible_packs(&self, host_version: &str) -> Vec<&SkillCatalogEntryV1> {
        self.catalog
            .entries
            .iter()
            .filter(|entry| {
                entry
                    .evaluate_host_compatibility(host_version)
                    .is_compatible()
            })
            .collect()
    }

    /// Return only incompatible packs paired with their exact incompatibility reasons.
    pub fn incompatible_packs(&self, host_version: &str) -> Vec<InspectedCatalogPack> {
        self.inspect_all_packs(host_version)
            .into_iter()
            .filter(|item| !item.compatibility.is_compatible())
            .collect()
    }

    /// Gate a direct runtime lookup/invocation for `pack_id` against `host_version`.
    pub fn check_pack_runtime_eligibility(
        &self,
        pack_id: &str,
        host_version: &str,
    ) -> Result<&SkillCatalogEntryV1, SkillCatalogError> {
        let entry = self
            .catalog
            .entries
            .iter()
            .find(|item| item.id == pack_id)
            .ok_or_else(|| SkillCatalogError::PackNotFound {
                pack_id: pack_id.to_owned(),
            })?;
        let compatibility = entry.evaluate_host_compatibility(host_version);
        if !compatibility.is_compatible() {
            return Err(SkillCatalogError::HostVersionIncompatible {
                pack_id: pack_id.to_owned(),
                compatibility,
            });
        }
        Ok(entry)
    }
}

/// Configuration for the deterministic 3-tier offline-first catalog engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCatalogConfig {
    /// Explicit opt-in for Tier 1 `offline_override` (default `false`).
    pub allow_offline_catalog_override: bool,
    /// Optional path to `offline-override.v1.json`.
    pub offline_override_path: Option<PathBuf>,
    /// Directory storing `skill-catalog.v1.json`, `.sig`, and `skill-catalog-meta.v1.json`.
    pub cache_dir: PathBuf,
    /// Optional custom Tier 3 builtin catalog JSON (defaults to `BUILTIN_EMBEDDED_SKILL_CATALOG_JSON`).
    pub builtin_catalog_json: Option<String>,
}

impl SkillCatalogConfig {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            allow_offline_catalog_override: false,
            offline_override_path: None,
            cache_dir,
            builtin_catalog_json: None,
        }
    }

    pub fn verified_cache_json_path(&self) -> PathBuf {
        self.cache_dir.join(VERIFIED_CACHE_FILENAME)
    }

    pub fn verified_cache_sig_path(&self) -> PathBuf {
        self.cache_dir.join(VERIFIED_CACHE_SIG_FILENAME)
    }

    pub fn cache_meta_path(&self) -> PathBuf {
        self.cache_dir.join(CACHE_META_FILENAME)
    }
}

/// Verified signed catalog payload paired with offline expiry grace status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSignedCatalog {
    pub catalog: SkillPackCatalogV1,
    pub stale_offline: bool,
}

/// Verify and strictly parse a signed `skill-catalog.v1.json` + `.sig` pair.
///
/// Enforces size caps, duplicate JSON key rejection, Ed25519 signature verification,
/// schema invariants, validity window limits, clock-skew bounds, and monotonic
/// `revision >= min_revision` anti-rollback.
///
/// When `allow_expired_grace == true` (used strictly when loading an already-cached
/// local catalog while offline), a cryptographically valid catalog past `expires_at`
/// returns `stale_offline: true` instead of blanking out installed packs.
pub fn verify_and_parse_signed_skill_catalog(
    raw_json: &[u8],
    raw_sig: &[u8],
    now_utc_secs: i64,
    min_revision: u64,
    allow_expired_grace: bool,
    verifier: &dyn CatalogSignatureVerifier,
) -> Result<VerifiedSignedCatalog, SkillCatalogError> {
    if raw_json.is_empty() {
        return Err(SkillCatalogError::SchemaInvalid(
            "empty skill catalog JSON".to_owned(),
        ));
    }
    if raw_json.len() > MAX_SIGNED_JSON_BYTES {
        return Err(SkillCatalogError::TooLarge(format!(
            "skill catalog JSON exceeds {MAX_SIGNED_JSON_BYTES} bytes"
        )));
    }
    if raw_sig.is_empty() {
        return Err(SkillCatalogError::SignatureInvalid(
            "empty skill catalog signature".to_owned(),
        ));
    }
    if raw_sig.len() > MAX_SIGNATURE_BYTES {
        return Err(SkillCatalogError::TooLarge(format!(
            "skill catalog signature exceeds {MAX_SIGNATURE_BYTES} bytes"
        )));
    }

    let json_text = std::str::from_utf8(raw_json).map_err(|_| {
        SkillCatalogError::SchemaInvalid("skill catalog JSON must be valid UTF-8".to_owned())
    })?;
    reject_duplicate_json_keys(json_text)?;

    #[derive(Deserialize)]
    struct KeyIdEnvelope {
        key_id: Option<String>,
    }
    let envelope: KeyIdEnvelope = serde_json::from_str(json_text).map_err(|e| {
        SkillCatalogError::SchemaInvalid(format!("cannot extract catalog key_id: {e}"))
    })?;
    let key_id = envelope.key_id.ok_or_else(|| {
        SkillCatalogError::KeyUntrusted("signed skill catalog is missing key_id".to_owned())
    })?;

    verifier.verify(&key_id, raw_json, raw_sig)?;

    let catalog: SkillPackCatalogV1 = serde_json::from_slice(raw_json).map_err(|e| {
        SkillCatalogError::SchemaInvalid(format!("invalid skill catalog schema: {e}"))
    })?;
    if catalog.key_id.as_deref() != Some(key_id.as_str()) {
        return Err(SkillCatalogError::KeyUntrusted(
            "key_id mismatch after catalog parse".to_owned(),
        ));
    }

    let stale_offline = validate_skill_catalog(
        &catalog,
        CatalogValidationMode::Signed {
            now_utc_secs,
            min_revision,
            allow_expired_grace,
        },
    )?;

    Ok(VerifiedSignedCatalog {
        catalog,
        stale_offline,
    })
}

#[derive(Debug, Clone, Copy)]
enum CatalogValidationMode {
    Signed {
        now_utc_secs: i64,
        min_revision: u64,
        allow_expired_grace: bool,
    },
    OfflineOverride,
    BuiltinBaseline,
}

fn validate_skill_catalog(
    catalog: &SkillPackCatalogV1,
    mode: CatalogValidationMode,
) -> Result<bool, SkillCatalogError> {
    if catalog.artifact_type != SKILL_CATALOG_ARTIFACT_TYPE {
        return Err(SkillCatalogError::ArtifactTypeMismatch(format!(
            "expected {SKILL_CATALOG_ARTIFACT_TYPE}, got {}",
            catalog.artifact_type
        )));
    }
    if catalog.schema_version != SKILL_CATALOG_SCHEMA_VERSION {
        return Err(SkillCatalogError::VersionUnsupported(format!(
            "unsupported catalog schema_version {}",
            catalog.schema_version
        )));
    }

    let published_secs = parse_rfc3339_utc_epoch_secs(&catalog.published_at, "published_at")?;
    let expires_secs = parse_rfc3339_utc_epoch_secs(&catalog.expires_at, "expires_at")?;
    if published_secs >= expires_secs {
        return Err(SkillCatalogError::SchemaInvalid(
            "published_at must be strictly earlier than expires_at".to_owned(),
        ));
    }

    let mut stale_offline = false;
    match mode {
        CatalogValidationMode::Signed {
            now_utc_secs,
            min_revision,
            allow_expired_grace,
        } => {
            if expires_secs.saturating_sub(published_secs) > MAX_CATALOG_VALIDITY_SECS {
                return Err(SkillCatalogError::ValidityWindowTooLong(
                    "signed skill catalog validity window exceeds 180 days".to_owned(),
                ));
            }
            if published_secs > now_utc_secs.saturating_add(CLOCK_SKEW_TOLERANCE_SECS) {
                return Err(SkillCatalogError::NotYetValid(format!(
                    "catalog published_at {} is in the future",
                    catalog.published_at
                )));
            }
            if now_utc_secs > expires_secs {
                if allow_expired_grace {
                    stale_offline = true;
                } else {
                    return Err(SkillCatalogError::Expired(format!(
                        "catalog expired at {}",
                        catalog.expires_at
                    )));
                }
            }
            if catalog.revision == 0 || catalog.revision < min_revision {
                return Err(SkillCatalogError::RevisionRollback(format!(
                    "catalog revision {} is older than required minimum {min_revision}",
                    catalog.revision
                )));
            }
        }
        CatalogValidationMode::OfflineOverride | CatalogValidationMode::BuiltinBaseline => {}
    }

    if catalog.entries.len() > MAX_SKILL_CATALOG_ENTRIES {
        return Err(SkillCatalogError::SchemaInvalid(format!(
            "catalog entries count {} exceeds cap {MAX_SKILL_CATALOG_ENTRIES}",
            catalog.entries.len()
        )));
    }
    let mut seen_ids = BTreeSet::new();
    for entry in &catalog.entries {
        entry.validate()?;
        if !seen_ids.insert(entry.id.as_str()) {
            return Err(SkillCatalogError::SchemaInvalid(format!(
                "duplicate catalog entry id '{}'",
                entry.id
            )));
        }
    }

    Ok(stale_offline)
}

/// Stateful 3-tier offline-first skill pack catalog manager.
///
/// Guarantees:
/// - Zero network calls during startup resolution (`resolve_startup`).
/// - Strict tier precedence: `offline_override -> verified_local_cache -> builtin_embedded`.
/// - Refresh failures (`TransportFailure`, forged signature, duplicate keys,
///   rollback, expiry, or I/O error) NEVER blank out or mutate the last known good
///   in-memory or on-disk catalog.
#[derive(Debug, Clone)]
pub struct SkillCatalogManager {
    config: SkillCatalogConfig,
    resolved: ResolvedSkillCatalog,
    verified_cache_revision: u64,
    has_verified_local_cache: bool,
    cache_meta: SkillCatalogCacheMetaV1,
}

impl SkillCatalogManager {
    /// Synchronously resolve the active catalog across the 3 offline-first tiers.
    pub fn resolve_startup(
        config: SkillCatalogConfig,
        now_utc_secs: i64,
        verifier: &dyn CatalogSignatureVerifier,
    ) -> Result<Self, SkillCatalogError> {
        let mut diagnostics = Vec::new();
        let meta = load_cache_meta_best_effort(&config.cache_meta_path(), &mut diagnostics);

        // Always inspect Tier 2 verified_local_cache revision so anti-rollback
        // floor stays intact even if Tier 1 offline_override is active.
        let verified_cache_attempt =
            load_verified_local_cache(&config, &meta, now_utc_secs, verifier);
        let has_verified_local_cache = verified_cache_attempt.as_ref().is_ok_and(Option::is_some);
        let verified_cache_revision = match &verified_cache_attempt {
            Ok(Some(verified)) => verified.catalog.revision.max(meta.applied_revision),
            Ok(None) => meta.applied_revision,
            Err(err) => {
                diagnostics.push(format!("verified_local_cache skipped: {}", err.code()));
                meta.applied_revision
            }
        };

        // Tier 1: Opt-in offline_override.
        if config.allow_offline_catalog_override {
            if let Some(override_path) = &config.offline_override_path {
                match load_offline_override(override_path, verifier) {
                    Ok(Some(catalog)) => {
                        return Ok(Self {
                            config,
                            resolved: ResolvedSkillCatalog {
                                active_tier: CatalogTier::OfflineOverride,
                                catalog,
                                stale_offline: false,
                                fallback_diagnostics: diagnostics,
                            },
                            verified_cache_revision,
                            has_verified_local_cache,
                            cache_meta: meta,
                        });
                    }
                    Ok(None) => {}
                    Err(err) => {
                        diagnostics.push(format!(
                            "offline_override rejected ({}), falling through",
                            err.code()
                        ));
                    }
                }
            }
        }

        // Tier 2: verified_local_cache (supports expired grace mode while offline).
        if let Ok(Some(verified)) = verified_cache_attempt {
            return Ok(Self {
                config,
                resolved: ResolvedSkillCatalog {
                    active_tier: CatalogTier::VerifiedLocalCache,
                    catalog: verified.catalog,
                    stale_offline: verified.stale_offline,
                    fallback_diagnostics: diagnostics,
                },
                verified_cache_revision,
                has_verified_local_cache,
                cache_meta: meta,
            });
        }

        // Tier 3: compile-time builtin_embedded baseline (guaranteed non-empty fallback).
        let builtin_json = config
            .builtin_catalog_json
            .as_deref()
            .unwrap_or(BUILTIN_EMBEDDED_SKILL_CATALOG_JSON);
        let builtin_catalog = parse_builtin_baseline(builtin_json)?;

        Ok(Self {
            config,
            resolved: ResolvedSkillCatalog {
                active_tier: CatalogTier::BuiltinEmbedded,
                catalog: builtin_catalog,
                stale_offline: false,
                fallback_diagnostics: diagnostics,
            },
            verified_cache_revision,
            has_verified_local_cache,
            cache_meta: meta,
        })
    }

    /// Borrow the currently active resolved catalog.
    pub fn resolved(&self) -> &ResolvedSkillCatalog {
        &self.resolved
    }

    /// Current active tier.
    pub fn active_tier(&self) -> CatalogTier {
        self.resolved.active_tier
    }

    /// Current verified cache revision floor.
    pub fn verified_cache_revision(&self) -> u64 {
        self.verified_cache_revision
    }

    /// Path to the currently active verified cache JSON file (generation-scoped
    /// when committed via pointer meta, or legacy flat filename otherwise).
    pub fn active_cache_json_path(&self) -> PathBuf {
        resolve_active_cache_paths(&self.config, &self.cache_meta)
            .map(|(json_path, _)| json_path)
            .unwrap_or_else(|_| self.config.verified_cache_json_path())
    }

    /// Path to the currently active verified cache detached `.sig` file.
    pub fn active_cache_sig_path(&self) -> PathBuf {
        resolve_active_cache_paths(&self.config, &self.cache_meta)
            .map(|(_, sig_path)| sig_path)
            .unwrap_or_else(|_| self.config.verified_cache_sig_path())
    }

    /// Re-evaluate whether the active `VerifiedLocalCache` has passed `expires_at`
    /// at `now_utc_secs` and latch `stale_offline = true` when expired.
    pub fn refresh_active_expiry_state(&mut self, now_utc_secs: i64) -> bool {
        if self.resolved.active_tier == CatalogTier::VerifiedLocalCache {
            let expired =
                parse_rfc3339_utc_epoch_secs(&self.resolved.catalog.expires_at, "expires_at")
                    .map(|exp| now_utc_secs > exp)
                    .unwrap_or(true);
            if expired {
                self.resolved.stale_offline = true;
            }
        }
        self.resolved.stale_offline
    }

    /// Process a remote refresh outcome without ever blanking out or mutating
    /// the last known good catalog on failure.
    pub fn apply_refresh(
        &mut self,
        input: CatalogRefreshInput,
        now_utc_secs: i64,
        verifier: &dyn CatalogSignatureVerifier,
    ) -> CatalogRefreshOutcome {
        let current_revision = self.resolved.catalog.revision;
        let current_tier = self.resolved.active_tier;

        match input {
            CatalogRefreshInput::NotModified => {
                self.refresh_active_expiry_state(now_utc_secs);
                if self.resolved.active_tier == CatalogTier::VerifiedLocalCache
                    && self.resolved.stale_offline
                {
                    let code = "CATALOG_EXPIRED".to_owned();
                    self.cache_meta.last_error_code = Some(code.clone());
                    return CatalogRefreshOutcome::KeptCached {
                        revision: current_revision,
                        active_tier: current_tier,
                        reason_code: code,
                    };
                }
                CatalogRefreshOutcome::NotModified {
                    revision: current_revision,
                    active_tier: current_tier,
                }
            }
            CatalogRefreshInput::TransportFailure { reason_code } => {
                self.refresh_active_expiry_state(now_utc_secs);
                self.cache_meta.last_error_code = Some(reason_code.clone());
                CatalogRefreshOutcome::KeptCached {
                    revision: current_revision,
                    active_tier: current_tier,
                    reason_code,
                }
            }
            CatalogRefreshInput::Payload {
                raw_json,
                raw_sig,
                etag,
            } => {
                // Validate completely BEFORE any disk or in-memory mutation.
                let min_rev = self.verified_cache_revision.max(1);
                let verified = match verify_and_parse_signed_skill_catalog(
                    &raw_json,
                    &raw_sig,
                    now_utc_secs,
                    min_rev,
                    false, // Remote refresh MUST NOT accept already-expired catalogs.
                    verifier,
                ) {
                    Ok(v) => v,
                    Err(err) => {
                        self.refresh_active_expiry_state(now_utc_secs);
                        let code = err.code().to_owned();
                        self.cache_meta.last_error_code = Some(code.clone());
                        return CatalogRefreshOutcome::KeptCached {
                            revision: current_revision,
                            active_tier: current_tier,
                            reason_code: code,
                        };
                    }
                };

                // Reject same-revision equivocation only when a cryptographically
                // verified local cache is already present on disk. When startup fell
                // back due to a corrupted/missing cache file or signature, allow a
                // valid signed same-revision payload to heal the cache cleanly.
                if self.has_verified_local_cache
                    && self.verified_cache_revision > 0
                    && verified.catalog.revision == self.verified_cache_revision
                {
                    let active_json_path = self.active_cache_json_path();
                    if let Ok(Some(existing)) =
                        read_regular_file_bounded(&active_json_path, MAX_SIGNED_JSON_BYTES)
                    {
                        if existing == raw_json {
                            // `allow_expired_grace = false` above confirmed non-expiry at
                            // `now_utc_secs` (e.g. after NTP clock recovery).
                            self.resolved.stale_offline = false;
                            return CatalogRefreshOutcome::NotModified {
                                revision: current_revision,
                                active_tier: current_tier,
                            };
                        }
                        self.refresh_active_expiry_state(now_utc_secs);
                        let code = "CATALOG_REVISION_ROLLBACK".to_owned();
                        self.cache_meta.last_error_code = Some(code.clone());
                        return CatalogRefreshOutcome::KeptCached {
                            revision: current_revision,
                            active_tier: current_tier,
                            reason_code: code,
                        };
                    }
                }

                let new_revision = verified.catalog.revision;
                let previous_revision = self.verified_cache_revision;

                // Commit the new generation (.sig + .json under unique generation names)
                // and flip `meta` via one atomic rename ONLY after both files succeed.
                let next_meta = match self.commit_verified_cache_to_disk(
                    new_revision,
                    etag,
                    &raw_json,
                    &raw_sig,
                ) {
                    Ok(meta) => meta,
                    Err(err) => {
                        self.refresh_active_expiry_state(now_utc_secs);
                        let code = err.code().to_owned();
                        self.cache_meta.last_error_code = Some(code.clone());
                        return CatalogRefreshOutcome::KeptCached {
                            revision: current_revision,
                            active_tier: current_tier,
                            reason_code: code,
                        };
                    }
                };

                self.has_verified_local_cache = true;
                self.verified_cache_revision = new_revision;
                self.cache_meta = next_meta;

                // If Tier 1 offline_override is active, keep it active while updating
                // the underlying verified cache; otherwise promote to VerifiedLocalCache.
                if self.resolved.active_tier != CatalogTier::OfflineOverride {
                    self.resolved = ResolvedSkillCatalog {
                        active_tier: CatalogTier::VerifiedLocalCache,
                        catalog: verified.catalog,
                        stale_offline: false,
                        fallback_diagnostics: Vec::new(),
                    };
                }

                CatalogRefreshOutcome::Updated {
                    previous_revision,
                    new_revision,
                    active_tier: self.resolved.active_tier,
                }
            }
        }
    }

    fn commit_verified_cache_to_disk(
        &self,
        new_revision: u64,
        etag: Option<String>,
        raw_json: &[u8],
        raw_sig: &[u8],
    ) -> Result<SkillCatalogCacheMetaV1, SkillCatalogError> {
        let (gen_json_name, gen_sig_name) =
            allocate_generation_filenames(&self.config.cache_dir, new_revision)?;
        let gen_json_path = self.config.cache_dir.join(&gen_json_name);
        let gen_sig_path = self.config.cache_dir.join(&gen_sig_name);

        let next_meta = SkillCatalogCacheMetaV1 {
            applied_revision: new_revision,
            etag,
            last_error_code: None,
            active_json_file: Some(gen_json_name.clone()),
            active_sig_file: Some(gen_sig_name.clone()),
        };
        let meta_bytes = serde_json::to_vec_pretty(&next_meta).map_err(|e| {
            SkillCatalogError::SchemaInvalid(format!("failed to serialize catalog meta: {e}"))
        })?;

        // 1. Write new generation files under fresh filenames (never clobbering
        //    the currently active generation).
        write_bytes_atomic(&gen_sig_path, raw_sig)?;
        if let Err(err) = write_bytes_atomic(&gen_json_path, raw_json) {
            let _ = fs::remove_file(&gen_sig_path);
            return Err(err.into());
        }

        // 2. Flip the active pointer atomically via a single meta rename.
        if let Err(err) = write_bytes_atomic(&self.config.cache_meta_path(), &meta_bytes) {
            let _ = fs::remove_file(&gen_json_path);
            let _ = fs::remove_file(&gen_sig_path);
            return Err(err.into());
        }

        // 3. Only AFTER the atomic meta switch succeeds, best-effort prune
        //    superseded generation-scoped files.
        prune_superseded_generation_files(&self.config.cache_dir, &gen_json_name, &gen_sig_name);
        Ok(next_meta)
    }
}

fn allocate_generation_filenames(
    cache_dir: &Path,
    revision: u64,
) -> Result<(String, String), SkillCatalogError> {
    let pid = std::process::id();
    for _ in 0..64 {
        let nonce = CACHE_GEN_NONCE.fetch_add(1, Ordering::Relaxed);
        let json_name = format!("{CACHE_GEN_PREFIX}{revision}-{pid}-{nonce}.json");
        let sig_name = format!("{CACHE_GEN_PREFIX}{revision}-{pid}-{nonce}.sig");
        if matches!(
            fs::symlink_metadata(cache_dir.join(&json_name)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound
        ) && matches!(
            fs::symlink_metadata(cache_dir.join(&sig_name)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound
        ) {
            return Ok((json_name, sig_name));
        }
    }
    Err(SkillCatalogError::Io(
        "failed to allocate unique generation filenames for skill catalog cache".to_owned(),
    ))
}

fn validate_cache_filename(name: &str, required_suffix: &str) -> Result<(), SkillCatalogError> {
    let valid_chars = !name.is_empty()
        && name.len() <= MAX_CACHE_FILENAME_BYTES
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    let valid_prefix = name.starts_with(CACHE_GEN_PREFIX)
        || name == VERIFIED_CACHE_FILENAME
        || name == VERIFIED_CACHE_SIG_FILENAME;
    if !valid_chars || !valid_prefix || name.contains("..") || !name.ends_with(required_suffix) {
        return Err(SkillCatalogError::SchemaInvalid(format!(
            "invalid cache generation filename '{name}'"
        )));
    }
    Ok(())
}

fn resolve_active_cache_paths(
    config: &SkillCatalogConfig,
    meta: &SkillCatalogCacheMetaV1,
) -> Result<(PathBuf, PathBuf), SkillCatalogError> {
    match (&meta.active_json_file, &meta.active_sig_file) {
        (Some(json_name), Some(sig_name)) => {
            validate_cache_filename(json_name, ".json")?;
            validate_cache_filename(sig_name, ".sig")?;
            Ok((
                config.cache_dir.join(json_name),
                config.cache_dir.join(sig_name),
            ))
        }
        (None, None) => Ok((
            config.verified_cache_json_path(),
            config.verified_cache_sig_path(),
        )),
        _ => Err(SkillCatalogError::SchemaInvalid(
            "cache meta has incomplete generation pointer".to_owned(),
        )),
    }
}

fn prune_superseded_generation_files(cache_dir: &Path, active_json: &str, active_sig: &str) {
    if fs::symlink_metadata(cache_dir)
        .map(|meta| meta.file_type().is_symlink() || !meta.file_type().is_dir())
        .unwrap_or(true)
    {
        return;
    }
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !name.starts_with(CACHE_GEN_PREFIX)
            || (!name.ends_with(".json") && !name.ends_with(".sig"))
            || name == active_json
            || name == active_sig
        {
            continue;
        }
        let path = entry.path();
        if fs::symlink_metadata(&path)
            .map(|meta| !meta.file_type().is_symlink() && meta.file_type().is_file())
            .unwrap_or(false)
        {
            let _ = fs::remove_file(&path);
        }
    }
}

fn load_offline_override(
    path: &Path,
    verifier: &dyn CatalogSignatureVerifier,
) -> Result<Option<SkillPackCatalogV1>, SkillCatalogError> {
    let Some(raw_json) = read_regular_file_bounded(path, MAX_SIGNED_JSON_BYTES)? else {
        return Ok(None);
    };
    let json_text = std::str::from_utf8(&raw_json).map_err(|_| {
        SkillCatalogError::SchemaInvalid("offline override JSON must be valid UTF-8".to_owned())
    })?;
    reject_duplicate_json_keys(json_text)?;

    // If an optional companion `.sig` file exists alongside the override, verify it fail-closed.
    let mut sig_os = path.as_os_str().to_os_string();
    sig_os.push(".sig");
    let sig_path = PathBuf::from(sig_os);
    if let Some(raw_sig) = read_regular_file_bounded(&sig_path, MAX_SIGNATURE_BYTES)? {
        #[derive(Deserialize)]
        struct KeyIdEnvelope {
            key_id: Option<String>,
        }
        let env: KeyIdEnvelope = serde_json::from_str(json_text).map_err(|e| {
            SkillCatalogError::SchemaInvalid(format!("cannot extract override key_id: {e}"))
        })?;
        let key_id = env.key_id.ok_or_else(|| {
            SkillCatalogError::KeyUntrusted("signed offline override is missing key_id".to_owned())
        })?;
        verifier.verify(&key_id, &raw_json, &raw_sig)?;
    }

    let catalog: SkillPackCatalogV1 = serde_json::from_str(json_text).map_err(|e| {
        SkillCatalogError::SchemaInvalid(format!("invalid offline override schema: {e}"))
    })?;
    validate_skill_catalog(&catalog, CatalogValidationMode::OfflineOverride)?;
    Ok(Some(catalog))
}

fn load_verified_local_cache(
    config: &SkillCatalogConfig,
    meta: &SkillCatalogCacheMetaV1,
    now_utc_secs: i64,
    verifier: &dyn CatalogSignatureVerifier,
) -> Result<Option<VerifiedSignedCatalog>, SkillCatalogError> {
    let (json_path, sig_path) = resolve_active_cache_paths(config, meta)?;

    let raw_json = read_regular_file_bounded(&json_path, MAX_SIGNED_JSON_BYTES)?;
    let raw_sig = read_regular_file_bounded(&sig_path, MAX_SIGNATURE_BYTES)?;

    match (raw_json, raw_sig) {
        (None, None) => Ok(None),
        (Some(_), None) => Err(SkillCatalogError::SignatureInvalid(
            "verified local cache is missing detached .sig file".to_owned(),
        )),
        (None, Some(_)) => Err(SkillCatalogError::SchemaInvalid(
            "verified local cache is missing catalog .json file".to_owned(),
        )),
        (Some(json_bytes), Some(sig_bytes)) => {
            let verified = verify_and_parse_signed_skill_catalog(
                &json_bytes,
                &sig_bytes,
                now_utc_secs,
                meta.applied_revision.max(1),
                true, // Allow expired cache offline grace mode for installed packs.
                verifier,
            )?;
            Ok(Some(verified))
        }
    }
}

fn load_cache_meta_best_effort(
    path: &Path,
    diagnostics: &mut Vec<String>,
) -> SkillCatalogCacheMetaV1 {
    match read_regular_file_bounded(path, MAX_SIGNATURE_BYTES) {
        Ok(Some(bytes)) => match std::str::from_utf8(&bytes)
            .ok()
            .filter(|text| reject_duplicate_json_keys(text).is_ok())
            .and_then(|text| serde_json::from_str::<SkillCatalogCacheMetaV1>(text).ok())
        {
            Some(meta) => meta,
            None => {
                diagnostics.push("cache meta corrupt; ignoring meta".to_owned());
                SkillCatalogCacheMetaV1::default()
            }
        },
        Ok(None) => SkillCatalogCacheMetaV1::default(),
        Err(err) => {
            diagnostics.push(format!("cache meta unreadable: {}", err.code()));
            SkillCatalogCacheMetaV1::default()
        }
    }
}

fn parse_builtin_baseline(raw_json: &str) -> Result<SkillPackCatalogV1, SkillCatalogError> {
    if raw_json.is_empty() {
        return Err(SkillCatalogError::SchemaInvalid(
            "builtin catalog JSON is empty".to_owned(),
        ));
    }
    if raw_json.len() > MAX_SIGNED_JSON_BYTES {
        return Err(SkillCatalogError::TooLarge(
            "builtin catalog JSON exceeds size cap".to_owned(),
        ));
    }
    reject_duplicate_json_keys(raw_json)?;
    let catalog: SkillPackCatalogV1 = serde_json::from_str(raw_json).map_err(|e| {
        SkillCatalogError::SchemaInvalid(format!("invalid builtin catalog JSON: {e}"))
    })?;
    validate_skill_catalog(&catalog, CatalogValidationMode::BuiltinBaseline)?;
    Ok(catalog)
}

fn read_regular_file_bounded(
    path: &Path,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, SkillCatalogError> {
    reject_symlink_parent(path)?;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(SkillCatalogError::Io(format!(
                "failed to stat '{}': {err}",
                path.display()
            )));
        }
    };
    if meta.file_type().is_symlink() {
        return Err(SkillCatalogError::SymlinkRejected(
            path.display().to_string(),
        ));
    }
    if !meta.file_type().is_file() {
        return Err(SkillCatalogError::SchemaInvalid(format!(
            "'{}' is not a regular file",
            path.display()
        )));
    }

    let file = OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|e| SkillCatalogError::Io(format!("failed to open '{}': {e}", path.display())))?;
    let cap = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    file.take(cap)
        .read_to_end(&mut buf)
        .map_err(|e| SkillCatalogError::Io(format!("failed to read '{}': {e}", path.display())))?;
    if buf.len() > max_bytes {
        return Err(SkillCatalogError::TooLarge(format!(
            "'{}' exceeds {max_bytes} bytes",
            path.display()
        )));
    }
    Ok(Some(buf))
}

fn validate_bounded_catalog_text(
    value: &str,
    field: &str,
    max_chars: usize,
    allow_empty: bool,
) -> Result<(), SkillCatalogError> {
    if !allow_empty && (value.is_empty() || value.trim() != value) {
        return Err(SkillCatalogError::SchemaInvalid(format!(
            "{field} must be non-empty without leading/trailing whitespace"
        )));
    }
    if value.chars().count() > max_chars {
        return Err(SkillCatalogError::SchemaInvalid(format!(
            "{field} exceeds {max_chars} chars"
        )));
    }
    if value.chars().any(|ch| ch.is_control() && ch != '\n') {
        return Err(SkillCatalogError::SchemaInvalid(format!(
            "{field} contains control characters"
        )));
    }
    Ok(())
}

/// Pure-Rust strict RFC 3339 UTC timestamp parser (`YYYY-MM-DDTHH:MM:SS[.fff](Z|+00:00)`).
pub fn parse_rfc3339_utc_epoch_secs(raw: &str, field: &str) -> Result<i64, SkillCatalogError> {
    let invalid = || {
        SkillCatalogError::SchemaInvalid(format!(
            "{field} must be a valid RFC 3339 UTC timestamp (e.g. 2026-06-01T00:00:00Z)"
        ))
    };

    if !raw.is_ascii() || raw.len() < 20 {
        return Err(invalid());
    }
    let bytes = raw.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return Err(invalid());
    }

    let year = parse_fixed_digits(&raw[0..4]).ok_or_else(invalid)?;
    let month = parse_fixed_digits(&raw[5..7]).ok_or_else(invalid)?;
    let day = parse_fixed_digits(&raw[8..10]).ok_or_else(invalid)?;
    let hour = parse_fixed_digits(&raw[11..13]).ok_or_else(invalid)?;
    let minute = parse_fixed_digits(&raw[14..16]).ok_or_else(invalid)?;
    let second = parse_fixed_digits(&raw[17..19]).ok_or_else(invalid)?;

    let rest = &raw[19..];
    let tz_part = if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if frac_len == 0 || frac_len > 9 {
            return Err(invalid());
        }
        &after_dot[frac_len..]
    } else {
        rest
    };

    if tz_part != "Z" && tz_part != "z" && tz_part != "+00:00" {
        return Err(invalid());
    }

    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) {
        return Err(invalid());
    }
    let max_day = days_in_month(year, month);
    if day == 0 || day > max_day || hour > 23 || minute > 59 || second > 59 {
        return Err(invalid());
    }

    let days = days_from_civil(i64::from(year), month, day);
    let secs = days
        .checked_mul(86_400)
        .and_then(|d| d.checked_add((hour as i64) * 3_600))
        .and_then(|d| d.checked_add((minute as i64) * 60))
        .and_then(|d| d.checked_add(second as i64))
        .ok_or_else(invalid)?;
    Ok(secs)
}

fn parse_fixed_digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-from-days algorithm returning days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semver_gate::IncompatibilityReason;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use insar_core::ed25519_trust::KEY_ID_PRIMARY;
    use sha2::{Digest, Sha256};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    // Public-only Ed25519 test vector (zero private key material):
    // Verified directly through `insar_core::ed25519_trust::verify_signed_bytes_with_keys`
    // (`ring::signature::ED25519`).
    const REAL_ED25519_TEST_PUBKEY: [u8; 32] = [
        212, 75, 33, 11, 138, 39, 128, 226, 195, 123, 220, 85, 63, 100, 217, 175, 205, 219, 68,
        122, 132, 39, 178, 141, 229, 33, 222, 150, 26, 18, 94, 40,
    ];
    const REAL_ED25519_TEST_JSON: &[u8] = br#"{"artifact_type":"eostage.skill_pack_catalog.v1","schema_version":1,"revision":5,"key_id":"eostage-release-2026-primary","published_at":"2026-06-01T00:00:00Z","expires_at":"2026-09-01T00:00:00Z","entries":[{"id":"eostage.sar.coherence-qa","name":"SAR Coherence QA","version":"1.0.0","api_version":"eostage.skill-pack.v1","min_host_version":"0.2.0","max_host_version_exclusive":"0.3.0","content_digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","transport_sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","permissions":{"data.read":true,"task.commit":false,"script.run":false,"mcp.tools":false},"summary":"Coherence QA guidance for interferograms.","deprecated":false}]}"#;
    const REAL_ED25519_TEST_SIG_B64: &str =
        "mNHV304t3N4MmG2jWX6r5gYGT09C7ntoWxWtmRBfLexRoPN1E06uWuzCDkcdI7R5IeRfyWzrWM9W72KIIRWdAQ==";

    fn make_temp_dir(label: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage_skill_catalog_test_{label}_{}_{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    /// Deterministic test-only verifier for dynamic multi-revision fixtures.
    struct MockKeyedVerifier {
        expected_key_id: String,
        tag: Vec<u8>,
    }

    impl MockKeyedVerifier {
        fn new(key_id: &str) -> Self {
            Self {
                expected_key_id: key_id.to_owned(),
                tag: b"eostage-test-verifier-v1".to_vec(),
            }
        }

        fn sign(&self, payload: &[u8]) -> Vec<u8> {
            let mut h1 = Sha256::new();
            h1.update(&self.tag);
            h1.update(b":p1:");
            h1.update(payload);
            let d1: [u8; 32] = h1.finalize().into();

            let mut h2 = Sha256::new();
            h2.update(&self.tag);
            h2.update(b":p2:");
            h2.update(payload);
            let d2: [u8; 32] = h2.finalize().into();

            let mut sig = [0u8; 64];
            sig[..32].copy_from_slice(&d1);
            sig[32..].copy_from_slice(&d2);
            STANDARD.encode(sig).into_bytes()
        }
    }

    impl CatalogSignatureVerifier for MockKeyedVerifier {
        fn verify(
            &self,
            key_id: &str,
            raw_json_bytes: &[u8],
            raw_sig_bytes: &[u8],
        ) -> Result<(), TrustVerifyError> {
            if key_id != self.expected_key_id {
                return Err(TrustVerifyError::KeyIdUnknown);
            }
            let expected = self.sign(raw_json_bytes);
            if raw_sig_bytes.trim_ascii() == expected.as_slice() {
                Ok(())
            } else {
                Err(TrustVerifyError::SignatureInvalid)
            }
        }
    }

    fn make_catalog(
        revision: u64,
        published_at: &str,
        expires_at: &str,
        entries: Vec<SkillCatalogEntryV1>,
    ) -> SkillPackCatalogV1 {
        SkillPackCatalogV1 {
            artifact_type: SKILL_CATALOG_ARTIFACT_TYPE.to_owned(),
            schema_version: SKILL_CATALOG_SCHEMA_VERSION,
            revision,
            key_id: Some(KEY_ID_PRIMARY.to_owned()),
            published_at: published_at.to_owned(),
            expires_at: expires_at.to_owned(),
            entries,
        }
    }

    fn make_entry(
        id: &str,
        api_version: &str,
        min_host: &str,
        max_host: &str,
    ) -> SkillCatalogEntryV1 {
        SkillCatalogEntryV1 {
            id: id.to_owned(),
            name: format!("Pack {id}"),
            version: "1.0.0".to_owned(),
            api_version: api_version.to_owned(),
            min_host_version: min_host.to_owned(),
            max_host_version_exclusive: max_host.to_owned(),
            content_digest: "c".repeat(64),
            transport_sha256: Some("d".repeat(64)),
            permissions: SkillPackPermissions::read_only(),
            summary: "Test skill pack".to_owned(),
            deprecated: false,
        }
    }

    // Threat T10: Real Ed25519 signature verification, forged sig, duplicate JSON keys, and rollback.
    #[test]
    fn rejects_forged_sig_duplicate_keys_and_rollback() {
        let now_valid =
            parse_rfc3339_utc_epoch_secs("2026-07-01T00:00:00Z", "now").expect("valid now");

        // 1. Production default keys are unprovisioned/inactive and must fail closed.
        let prod = ProductionEd25519Verifier;
        assert!(matches!(
            verify_and_parse_signed_skill_catalog(
                REAL_ED25519_TEST_JSON,
                REAL_ED25519_TEST_SIG_B64.as_bytes(),
                now_valid,
                1,
                false,
                &prod,
            ),
            Err(SkillCatalogError::KeyUntrusted(_))
        ));

        // 2. Real ring::signature::ED25519 verification accepts valid fixture.
        let real_verifier = StaticKeysEd25519Verifier::new(vec![TrustedEd25519Key {
            key_id: KEY_ID_PRIMARY,
            active: true,
            public_key_bytes: REAL_ED25519_TEST_PUBKEY,
        }]);
        let verified = verify_and_parse_signed_skill_catalog(
            REAL_ED25519_TEST_JSON,
            REAL_ED25519_TEST_SIG_B64.as_bytes(),
            now_valid,
            1,
            false,
            &real_verifier,
        )
        .expect("real Ed25519 fixture must verify");
        assert_eq!(verified.catalog.revision, 5);
        assert!(!verified.stale_offline);

        // 3. Single-byte tamper fails real Ed25519 signature verification.
        let mut tampered = REAL_ED25519_TEST_JSON.to_vec();
        tampered[60] ^= 0x01;
        assert!(matches!(
            verify_and_parse_signed_skill_catalog(
                &tampered,
                REAL_ED25519_TEST_SIG_B64.as_bytes(),
                now_valid,
                1,
                false,
                &real_verifier,
            ),
            Err(SkillCatalogError::SignatureInvalid(_))
        ));

        // 4. Forged signature bytes fail real Ed25519 verification.
        let forged_sig = STANDARD.encode([0x42u8; 64]);
        assert!(matches!(
            verify_and_parse_signed_skill_catalog(
                REAL_ED25519_TEST_JSON,
                forged_sig.as_bytes(),
                now_valid,
                1,
                false,
                &real_verifier,
            ),
            Err(SkillCatalogError::SignatureInvalid(_))
        ));

        // 5. Duplicate JSON keys (plain and \uXXXX escaped) fail closed before signature check.
        let mock = MockKeyedVerifier::new(KEY_ID_PRIMARY);
        let dup_json = br#"{"artifact_type":"eostage.skill_pack_catalog.v1","schema_version":1,"revision":6,"revision":7,"key_id":"eostage-release-2026-primary","published_at":"2026-06-01T00:00:00Z","expires_at":"2026-09-01T00:00:00Z","entries":[]}"#;
        let dup_sig = mock.sign(dup_json);
        assert!(matches!(
            verify_and_parse_signed_skill_catalog(dup_json, &dup_sig, now_valid, 1, false, &mock),
            Err(SkillCatalogError::DuplicateKey(_))
        ));

        let unicode_dup_json = br#"{"artifact_type":"eostage.skill_pack_catalog.v1","schema_version":1,"revision":6,"revisio\u006e":7,"key_id":"eostage-release-2026-primary","published_at":"2026-06-01T00:00:00Z","expires_at":"2026-09-01T00:00:00Z","entries":[]}"#;
        let unicode_dup_sig = mock.sign(unicode_dup_json);
        assert!(matches!(
            verify_and_parse_signed_skill_catalog(
                unicode_dup_json,
                &unicode_dup_sig,
                now_valid,
                1,
                false,
                &mock,
            ),
            Err(SkillCatalogError::DuplicateKey(_))
        ));

        // 6. Monotonic revision rollback rejected.
        assert!(matches!(
            verify_and_parse_signed_skill_catalog(
                REAL_ED25519_TEST_JSON,
                REAL_ED25519_TEST_SIG_B64.as_bytes(),
                now_valid,
                6, // requires >= 6, payload has revision 5
                false,
                &real_verifier,
            ),
            Err(SkillCatalogError::RevisionRollback(_))
        ));
    }

    // Threat T11: Refresh failures NEVER blank out or mutate last known good catalog;
    // 3-tier fallback and expired cache offline grace mode work deterministically.
    #[test]
    fn refresh_failure_preserves_last_known_good_catalog() {
        let tmp = make_temp_dir("t11_refresh_preserve");
        let cache_dir = tmp.join("control-plane");
        let mock = MockKeyedVerifier::new(KEY_ID_PRIMARY);
        let now_jun = parse_rfc3339_utc_epoch_secs("2026-06-15T00:00:00Z", "now").expect("now_jun");

        // Startup with empty cache falls back to Tier 3 builtin_embedded (never empty).
        let config = SkillCatalogConfig::new(cache_dir.clone());
        let mut mgr = SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock)
            .expect("startup builtin");
        assert_eq!(mgr.active_tier(), CatalogTier::BuiltinEmbedded);
        assert!(!mgr.resolved().catalog.entries.is_empty());

        // Apply valid signed rev 5 -> promotes to VerifiedLocalCache and persists atomically.
        let cat_rev5 = make_catalog(
            5,
            "2026-06-01T00:00:00Z",
            "2026-09-01T00:00:00Z",
            vec![make_entry(
                "eostage.sar.coherence-qa",
                "eostage.skill-pack.v1",
                "0.2.0",
                "0.3.0",
            )],
        );
        let raw_rev5 = serde_json::to_vec(&cat_rev5).expect("ser rev5");
        let sig_rev5 = mock.sign(&raw_rev5);
        let update_res = mgr.apply_refresh(
            CatalogRefreshInput::Payload {
                raw_json: raw_rev5.clone(),
                raw_sig: sig_rev5.clone(),
                etag: Some("\"rev-5\"".to_owned()),
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            update_res,
            CatalogRefreshOutcome::Updated {
                previous_revision: 0,
                new_revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
            }
        );
        assert_eq!(mgr.active_tier(), CatalogTier::VerifiedLocalCache);
        assert_eq!(mgr.resolved().catalog.revision, 5);

        // Snapshot on-disk bytes after rev 5 commit.
        let active_json_before = mgr.active_cache_json_path();
        let active_sig_before = mgr.active_cache_sig_path();
        let cached_json_before = fs::read(&active_json_before).expect("read cached json");
        let cached_sig_before = fs::read(&active_sig_before).expect("read cached sig");

        // Failure 1: Transport / DNS / HTTP 503 failure -> KeptCached, rev 5 untouched.
        let res_503 = mgr.apply_refresh(
            CatalogRefreshInput::TransportFailure {
                reason_code: "HTTP_503".to_owned(),
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            res_503,
            CatalogRefreshOutcome::KeptCached {
                revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
                reason_code: "HTTP_503".to_owned(),
            }
        );

        // Failure 2: Forged signature -> KeptCached, rev 5 untouched.
        let cat_rev6 = make_catalog(
            6,
            "2026-06-01T00:00:00Z",
            "2026-09-01T00:00:00Z",
            vec![make_entry(
                "eostage.sar.forged",
                "eostage.skill-pack.v1",
                "0.2.0",
                "0.3.0",
            )],
        );
        let raw_rev6 = serde_json::to_vec(&cat_rev6).expect("ser rev6");
        let res_forged = mgr.apply_refresh(
            CatalogRefreshInput::Payload {
                raw_json: raw_rev6,
                raw_sig: STANDARD.encode([0x11u8; 64]).into_bytes(),
                etag: None,
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            res_forged,
            CatalogRefreshOutcome::KeptCached {
                revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
                reason_code: "CATALOG_SIGNATURE_INVALID".to_owned(),
            }
        );

        // Failure 3: Rollback to rev 4 -> KeptCached, rev 5 untouched.
        let cat_rev4 = make_catalog(4, "2026-06-01T00:00:00Z", "2026-09-01T00:00:00Z", vec![]);
        let raw_rev4 = serde_json::to_vec(&cat_rev4).expect("ser rev4");
        let sig_rev4 = mock.sign(&raw_rev4);
        let res_rollback = mgr.apply_refresh(
            CatalogRefreshInput::Payload {
                raw_json: raw_rev4,
                raw_sig: sig_rev4,
                etag: None,
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            res_rollback,
            CatalogRefreshOutcome::KeptCached {
                revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
                reason_code: "CATALOG_REVISION_ROLLBACK".to_owned(),
            }
        );

        // Failure 4: Same-revision equivocation (rev 5 with altered content) -> rejected!
        let mut equiv_rev5 = cat_rev5.clone();
        equiv_rev5.entries[0].summary = "Mutated at same revision".to_owned();
        let raw_equiv5 = serde_json::to_vec(&equiv_rev5).expect("ser equiv5");
        let sig_equiv5 = mock.sign(&raw_equiv5);
        let res_equiv = mgr.apply_refresh(
            CatalogRefreshInput::Payload {
                raw_json: raw_equiv5,
                raw_sig: sig_equiv5,
                etag: None,
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            res_equiv,
            CatalogRefreshOutcome::KeptCached {
                revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
                reason_code: "CATALOG_REVISION_ROLLBACK".to_owned(),
            }
        );

        // Byte-identical rev 5 or explicit 304 -> NotModified.
        assert_eq!(
            mgr.apply_refresh(
                CatalogRefreshInput::Payload {
                    raw_json: raw_rev5,
                    raw_sig: sig_rev5,
                    etag: None,
                },
                now_jun,
                &mock,
            ),
            CatalogRefreshOutcome::NotModified {
                revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
            }
        );
        assert_eq!(
            mgr.apply_refresh(CatalogRefreshInput::NotModified, now_jun, &mock),
            CatalogRefreshOutcome::NotModified {
                revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
            }
        );

        // Verify on-disk cache and in-memory catalog were NEVER corrupted or blanked out.
        assert_eq!(
            fs::read(&active_json_before).expect("read json after"),
            cached_json_before
        );
        assert_eq!(
            fs::read(&active_sig_before).expect("read sig after"),
            cached_sig_before
        );
        assert_eq!(mgr.resolved().catalog.revision, 5);
        assert_eq!(mgr.resolved().catalog.entries.len(), 1);

        // Expired cache offline grace mode: after 2026-09-01, startup keeps verified_local_cache
        // with stale_offline = true (installed packs readable, new remote auto-install blocked).
        let now_oct = parse_rfc3339_utc_epoch_secs("2026-10-01T00:00:00Z", "now").expect("now_oct");
        let stale_mgr = SkillCatalogManager::resolve_startup(config.clone(), now_oct, &mock)
            .expect("startup stale offline");
        assert_eq!(stale_mgr.active_tier(), CatalogTier::VerifiedLocalCache);
        assert!(stale_mgr.resolved().stale_offline);
        assert!(stale_mgr.resolved().can_read_installed_packs());
        assert!(!stale_mgr.resolved().can_auto_install_new_remote_packs());
        assert!(stale_mgr
            .resolved()
            .can_use_pack_under_freshness_policy(true));
        assert!(!stale_mgr
            .resolved()
            .can_use_pack_under_freshness_policy(false));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolves_three_tier_precedence_and_filters_incompatible_host_versions() {
        let tmp = make_temp_dir("three_tier_and_host_gate");
        let cache_dir = tmp.join("control-plane");
        let override_path = tmp.join(OFFLINE_OVERRIDE_FILENAME);
        let mock = MockKeyedVerifier::new(KEY_ID_PRIMARY);
        let now_jun = parse_rfc3339_utc_epoch_secs("2026-06-15T00:00:00Z", "now").expect("now_jun");

        // Seed Tier 2 verified_local_cache with 3 entries covering Compatible, HostTooOld, ApiVersionMismatch.
        let cat_tier2 = make_catalog(
            2,
            "2026-06-01T00:00:00Z",
            "2026-09-01T00:00:00Z",
            vec![
                make_entry(
                    "eostage.pack.compat",
                    "eostage.skill-pack.v1",
                    "0.2.0",
                    "0.3.0",
                ),
                make_entry(
                    "eostage.pack.future-host",
                    "eostage.skill-pack.v1",
                    "0.3.0",
                    "0.4.0",
                ),
                make_entry(
                    "eostage.pack.v2-api",
                    "eostage.skill-pack.v2",
                    "0.2.0",
                    "0.3.0",
                ),
            ],
        );
        let raw_t2 = serde_json::to_vec(&cat_tier2).expect("ser t2");
        let sig_t2 = mock.sign(&raw_t2);
        let mut config = SkillCatalogConfig::new(cache_dir);
        let mut init_mgr =
            SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock).expect("init");
        assert!(matches!(
            init_mgr.apply_refresh(
                CatalogRefreshInput::Payload {
                    raw_json: raw_t2,
                    raw_sig: sig_t2,
                    etag: None,
                },
                now_jun,
                &mock,
            ),
            CatalogRefreshOutcome::Updated { .. }
        ));

        // Verify host version gating on 0.2.0: runtime exposes only compatible pack,
        // while inspection surfaces all 3 with exact reasons.
        let runtime = init_mgr.resolved().runtime_compatible_packs("0.2.0");
        assert_eq!(runtime.len(), 1);
        assert_eq!(runtime[0].id, "eostage.pack.compat");

        let inspected = init_mgr.resolved().inspect_all_packs("0.2.0");
        assert_eq!(inspected.len(), 3);
        let incompat = init_mgr.resolved().incompatible_packs("0.2.0");
        assert_eq!(incompat.len(), 2);
        assert_eq!(
            incompat[0].compatibility.incompatibility_reason(),
            Some(IncompatibilityReason::HostTooOld)
        );
        assert_eq!(
            incompat[1].compatibility.incompatibility_reason(),
            Some(IncompatibilityReason::ApiVersionMismatch)
        );
        assert!(matches!(
            init_mgr
                .resolved()
                .check_pack_runtime_eligibility("eostage.pack.future-host", "0.2.0"),
            Err(SkillCatalogError::HostVersionIncompatible { .. })
        ));
        assert!(init_mgr
            .resolved()
            .check_pack_runtime_eligibility("eostage.pack.compat", "0.2.0")
            .is_ok());

        // Write Tier 1 offline_override: ignored when allow_offline_catalog_override == false.
        let override_cat = make_catalog(
            0,
            "2026-01-01T00:00:00Z",
            "2099-01-01T00:00:00Z",
            vec![make_entry(
                "eostage.lab.offline-pack",
                "eostage.skill-pack.v1",
                "0.2.0",
                "0.3.0",
            )],
        );
        fs::write(
            &override_path,
            serde_json::to_vec(&override_cat).expect("ser override"),
        )
        .expect("write override");
        config.offline_override_path = Some(override_path.clone());
        config.allow_offline_catalog_override = false;

        let mgr_disabled_override =
            SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock)
                .expect("override disabled");
        assert_eq!(
            mgr_disabled_override.active_tier(),
            CatalogTier::VerifiedLocalCache
        );

        // Opt-in Tier 1 offline_override wins over VerifiedLocalCache.
        config.allow_offline_catalog_override = true;
        let mgr_enabled_override =
            SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock)
                .expect("override enabled");
        assert_eq!(
            mgr_enabled_override.active_tier(),
            CatalogTier::OfflineOverride
        );
        assert_eq!(
            mgr_enabled_override.resolved().catalog.entries[0].id,
            "eostage.lab.offline-pack"
        );

        // Malformed Tier 1 offline_override falls through gracefully to Tier 2 (never bricks startup).
        fs::write(&override_path, b"{not valid json").expect("corrupt override");
        let mgr_corrupt_override =
            SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock)
                .expect("corrupt override falls through");
        assert_eq!(
            mgr_corrupt_override.active_tier(),
            CatalogTier::VerifiedLocalCache
        );
        assert!(!mgr_corrupt_override
            .resolved()
            .fallback_diagnostics
            .is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rfc3339_utc_parser_validates_leap_years_and_rejects_non_utc() {
        assert_eq!(
            parse_rfc3339_utc_epoch_secs("1970-01-01T00:00:00Z", "t").expect("epoch"),
            0
        );
        assert_eq!(
            parse_rfc3339_utc_epoch_secs("2024-02-29T12:30:45.123Z", "t").expect("leap"),
            1_709_209_845
        );
        assert!(parse_rfc3339_utc_epoch_secs("2025-02-29T00:00:00Z", "t").is_err());
        assert!(parse_rfc3339_utc_epoch_secs("2026-06-01T00:00:00+08:00", "t").is_err());
        assert!(parse_rfc3339_utc_epoch_secs("2026-06-01T25:00:00Z", "t").is_err());
    }

    // Regression P1-1: Multi-byte UTF-8 at byte index 17..19 never panics and falls through cleanly.
    #[test]
    fn non_ascii_timestamp_never_panics_and_offline_override_falls_through() {
        // Multi-byte UTF-8 codepoint straddling byte index 19 (17='0', 18..20='\u{00E9}', 20='Z').
        let bad_ts = "2026-06-01T00:00:0\u{00E9}Z";
        assert!(matches!(
            parse_rfc3339_utc_epoch_secs(bad_ts, "published_at"),
            Err(SkillCatalogError::SchemaInvalid(_))
        ));

        let tmp = make_temp_dir("p1_1_non_ascii_ts");
        let cache_dir = tmp.join("control-plane");
        let override_path = tmp.join(OFFLINE_OVERRIDE_FILENAME);
        let mock = MockKeyedVerifier::new(KEY_ID_PRIMARY);
        let now_jun = parse_rfc3339_utc_epoch_secs("2026-06-15T00:00:00Z", "now").expect("now_jun");

        let malformed_override = make_catalog(0, bad_ts, "2099-01-01T00:00:00Z", vec![]);
        fs::write(
            &override_path,
            serde_json::to_vec(&malformed_override).expect("ser malformed override"),
        )
        .expect("write malformed override");

        let mut config = SkillCatalogConfig::new(cache_dir);
        config.allow_offline_catalog_override = true;
        config.offline_override_path = Some(override_path);

        let mgr = SkillCatalogManager::resolve_startup(config, now_jun, &mock)
            .expect("must not panic and must fall back cleanly");
        assert_eq!(mgr.active_tier(), CatalogTier::BuiltinEmbedded);
        assert!(mgr
            .resolved()
            .fallback_diagnostics
            .iter()
            .any(|d| d.contains("offline_override rejected")));

        let _ = fs::remove_dir_all(&tmp);
    }

    // Regression P1-2: Same-revision cache healing (corrupt .json / missing .sig) & NTP recovery.
    #[test]
    fn heals_corrupt_or_incomplete_cache_at_same_revision_and_recovers_after_clock_skew() {
        let tmp = make_temp_dir("p1_2_same_rev_heal");
        let cache_dir = tmp.join("control-plane");
        let mock = MockKeyedVerifier::new(KEY_ID_PRIMARY);
        let now_jun = parse_rfc3339_utc_epoch_secs("2026-06-15T00:00:00Z", "now").expect("now_jun");
        let now_oct = parse_rfc3339_utc_epoch_secs("2026-10-01T00:00:00Z", "now").expect("now_oct");

        let cat_rev5 = make_catalog(
            5,
            "2026-06-01T00:00:00Z",
            "2026-09-01T00:00:00Z",
            vec![make_entry(
                "eostage.sar.coherence-qa",
                "eostage.skill-pack.v1",
                "0.2.0",
                "0.3.0",
            )],
        );
        let raw_rev5 = serde_json::to_vec(&cat_rev5).expect("ser rev5");
        let sig_rev5 = mock.sign(&raw_rev5);
        let config = SkillCatalogConfig::new(cache_dir);

        // Seed valid rev 5 cache first.
        let mut init_mgr =
            SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock).expect("init");
        assert!(matches!(
            init_mgr.apply_refresh(
                CatalogRefreshInput::Payload {
                    raw_json: raw_rev5.clone(),
                    raw_sig: sig_rev5.clone(),
                    etag: Some("\"rev-5\"".to_owned()),
                },
                now_jun,
                &mock,
            ),
            CatalogRefreshOutcome::Updated {
                new_revision: 5,
                ..
            }
        ));

        // Case (a): Corrupted active generation .json on disk with intact meta (applied_revision == 5).
        let active_json_a = init_mgr.active_cache_json_path();
        fs::write(&active_json_a, b"{corrupt-json").expect("corrupt json");
        let mut mgr_a = SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock)
            .expect("startup corrupt json");
        assert_eq!(mgr_a.active_tier(), CatalogTier::BuiltinEmbedded);
        assert_eq!(mgr_a.verified_cache_revision(), 5);
        let heal_a = mgr_a.apply_refresh(
            CatalogRefreshInput::Payload {
                raw_json: raw_rev5.clone(),
                raw_sig: sig_rev5.clone(),
                etag: Some("\"rev-5\"".to_owned()),
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            heal_a,
            CatalogRefreshOutcome::Updated {
                previous_revision: 5,
                new_revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
            }
        );
        assert_eq!(mgr_a.active_tier(), CatalogTier::VerifiedLocalCache);
        assert_eq!(
            fs::read(mgr_a.active_cache_json_path()).expect("healed json"),
            raw_rev5
        );

        // Case (b): Intact active generation .json + missing .sig with meta (applied_revision == 5).
        let active_sig_b = mgr_a.active_cache_sig_path();
        fs::remove_file(&active_sig_b).expect("remove sig");
        let mut mgr_b = SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock)
            .expect("startup missing sig");
        assert_eq!(mgr_b.active_tier(), CatalogTier::BuiltinEmbedded);
        assert_eq!(mgr_b.verified_cache_revision(), 5);
        let heal_b = mgr_b.apply_refresh(
            CatalogRefreshInput::Payload {
                raw_json: raw_rev5.clone(),
                raw_sig: sig_rev5.clone(),
                etag: Some("\"rev-5\"".to_owned()),
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            heal_b,
            CatalogRefreshOutcome::Updated {
                previous_revision: 5,
                new_revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
            }
        );
        assert_eq!(mgr_b.active_tier(), CatalogTier::VerifiedLocalCache);
        assert_eq!(
            fs::read(mgr_b.active_cache_sig_path()).expect("healed sig"),
            sig_rev5
        );

        // Case (c): Startup under forward clock skew sets stale_offline = true; once NTP
        // corrects the clock back inside validity window, same-revision signed refresh clears it.
        let mut mgr_c = SkillCatalogManager::resolve_startup(config.clone(), now_oct, &mock)
            .expect("startup skewed clock");
        assert_eq!(mgr_c.active_tier(), CatalogTier::VerifiedLocalCache);
        assert!(mgr_c.resolved().stale_offline);
        assert!(!mgr_c.resolved().can_auto_install_new_remote_packs());
        let recovered = mgr_c.apply_refresh(
            CatalogRefreshInput::Payload {
                raw_json: raw_rev5,
                raw_sig: sig_rev5,
                etag: Some("\"rev-5\"".to_owned()),
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            recovered,
            CatalogRefreshOutcome::NotModified {
                revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
            }
        );
        assert!(!mgr_c.resolved().stale_offline);
        assert!(mgr_c.resolved().can_auto_install_new_remote_packs());

        let _ = fs::remove_dir_all(&tmp);
    }

    // Regression P1-3: Advancing now_utc_secs past expires_at dynamically latches stale_offline.
    #[test]
    fn advancing_clock_past_expiry_latches_stale_offline_on_refresh() {
        let tmp = make_temp_dir("p1_3_dynamic_expiry");
        let cache_dir = tmp.join("control-plane");
        let mock = MockKeyedVerifier::new(KEY_ID_PRIMARY);
        let now_jun = parse_rfc3339_utc_epoch_secs("2026-06-15T00:00:00Z", "now").expect("now_jun");
        let now_oct = parse_rfc3339_utc_epoch_secs("2026-10-01T00:00:00Z", "now").expect("now_oct");

        let cat_rev5 = make_catalog(
            5,
            "2026-06-01T00:00:00Z",
            "2026-09-01T00:00:00Z",
            vec![make_entry(
                "eostage.sar.coherence-qa",
                "eostage.skill-pack.v1",
                "0.2.0",
                "0.3.0",
            )],
        );
        let raw_rev5 = serde_json::to_vec(&cat_rev5).expect("ser rev5");
        let sig_rev5 = mock.sign(&raw_rev5);
        let config = SkillCatalogConfig::new(cache_dir);

        let mut mgr = SkillCatalogManager::resolve_startup(config, now_jun, &mock).expect("start");
        assert!(matches!(
            mgr.apply_refresh(
                CatalogRefreshInput::Payload {
                    raw_json: raw_rev5,
                    raw_sig: sig_rev5,
                    etag: None,
                },
                now_jun,
                &mock,
            ),
            CatalogRefreshOutcome::Updated { .. }
        ));
        assert!(!mgr.resolved().stale_offline);
        assert!(mgr.resolved().can_auto_install_new_remote_packs());

        // Advance time past expires_at (2026-09-01) and receive HTTP 304 NotModified.
        let outcome = mgr.apply_refresh(CatalogRefreshInput::NotModified, now_oct, &mock);
        assert_eq!(
            outcome,
            CatalogRefreshOutcome::KeptCached {
                revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
                reason_code: "CATALOG_EXPIRED".to_owned(),
            }
        );
        assert!(mgr.resolved().stale_offline);
        assert!(mgr.resolved().can_read_installed_packs());
        assert!(!mgr.resolved().can_auto_install_new_remote_packs());
        assert!(!mgr.resolved().can_use_pack_under_freshness_policy(false));

        let _ = fs::remove_dir_all(&tmp);
    }

    // Regression P2-1: Symlinked cache parent directory rejected on catalog reads/writes.
    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_cache_parent_directory() {
        use std::os::unix::fs::symlink;

        let tmp = make_temp_dir("p2_1_symlink_cache_dir");
        let real_cache = tmp.join("real_cache");
        let link_cache = tmp.join("link_cache");
        fs::create_dir_all(&real_cache).expect("create real_cache");
        symlink(&real_cache, &link_cache).expect("create cache symlink");

        let mock = MockKeyedVerifier::new(KEY_ID_PRIMARY);
        let now_jun = parse_rfc3339_utc_epoch_secs("2026-06-15T00:00:00Z", "now").expect("now_jun");
        let config = SkillCatalogConfig::new(link_cache);

        // Startup must fall back cleanly to BuiltinEmbedded (rejecting symlinked cache parent).
        let mut mgr = SkillCatalogManager::resolve_startup(config, now_jun, &mock).expect("start");
        assert_eq!(mgr.active_tier(), CatalogTier::BuiltinEmbedded);

        // Writing a new signed catalog into a symlinked cache_dir must fail closed with KeptCached.
        let cat_rev1 = make_catalog(1, "2026-06-01T00:00:00Z", "2026-09-01T00:00:00Z", vec![]);
        let raw_rev1 = serde_json::to_vec(&cat_rev1).expect("ser rev1");
        let sig_rev1 = mock.sign(&raw_rev1);
        let res = mgr.apply_refresh(
            CatalogRefreshInput::Payload {
                raw_json: raw_rev1,
                raw_sig: sig_rev1,
                etag: None,
            },
            now_jun,
            &mock,
        );
        assert_eq!(
            res,
            CatalogRefreshOutcome::KeptCached {
                revision: 0,
                active_tier: CatalogTier::BuiltinEmbedded,
                reason_code: "CATALOG_SYMLINK_REJECTED".to_owned(),
            }
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    // Regression: Partial generation crash / orphaned .sig never invalidates the previous
    // committed generation, legacy flat caches stay readable, and unsafe meta pointers fail closed.
    #[test]
    fn partial_generation_crash_preserves_last_committed_cache_and_supports_legacy_flat() {
        let tmp = make_temp_dir("gen_pointer_crash_recovery");
        let cache_dir = tmp.join("control-plane");
        fs::create_dir_all(&cache_dir).expect("create cache_dir");
        let mock = MockKeyedVerifier::new(KEY_ID_PRIMARY);
        let now_jun = parse_rfc3339_utc_epoch_secs("2026-06-15T00:00:00Z", "now").expect("now_jun");
        let config = SkillCatalogConfig::new(cache_dir.clone());

        // 1. Legacy flat cache (no generation pointers in meta) loads cleanly at startup.
        let cat_rev4 = make_catalog(
            4,
            "2026-06-01T00:00:00Z",
            "2026-09-01T00:00:00Z",
            vec![make_entry(
                "eostage.sar.legacy-flat",
                "eostage.skill-pack.v1",
                "0.2.0",
                "0.3.0",
            )],
        );
        let raw_rev4 = serde_json::to_vec(&cat_rev4).expect("ser rev4");
        let sig_rev4 = mock.sign(&raw_rev4);
        fs::write(config.verified_cache_json_path(), &raw_rev4).expect("write legacy json");
        fs::write(config.verified_cache_sig_path(), &sig_rev4).expect("write legacy sig");
        fs::write(
            config.cache_meta_path(),
            br#"{"applied_revision":4,"etag":"\"legacy-4\""}"#,
        )
        .expect("write legacy meta");

        let mut mgr = SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock)
            .expect("startup legacy flat");
        assert_eq!(mgr.active_tier(), CatalogTier::VerifiedLocalCache);
        assert_eq!(mgr.resolved().catalog.revision, 4);
        assert_eq!(
            mgr.resolved().catalog.entries[0].id,
            "eostage.sar.legacy-flat"
        );

        // 2. Commit rev 5 atomically via generation-scoped files + meta pointer switch.
        let cat_rev5 = make_catalog(
            5,
            "2026-06-01T00:00:00Z",
            "2026-09-01T00:00:00Z",
            vec![make_entry(
                "eostage.sar.coherence-qa",
                "eostage.skill-pack.v1",
                "0.2.0",
                "0.3.0",
            )],
        );
        let raw_rev5 = serde_json::to_vec(&cat_rev5).expect("ser rev5");
        let sig_rev5 = mock.sign(&raw_rev5);
        assert_eq!(
            mgr.apply_refresh(
                CatalogRefreshInput::Payload {
                    raw_json: raw_rev5,
                    raw_sig: sig_rev5,
                    etag: Some("\"rev-5\"".to_owned()),
                },
                now_jun,
                &mock,
            ),
            CatalogRefreshOutcome::Updated {
                previous_revision: 4,
                new_revision: 5,
                active_tier: CatalogTier::VerifiedLocalCache,
            }
        );
        let rev5_json_path = mgr.active_cache_json_path();
        let rev5_sig_path = mgr.active_cache_sig_path();
        assert!(rev5_json_path.is_file());
        assert!(rev5_sig_path.is_file());
        assert_ne!(rev5_json_path, config.verified_cache_json_path());

        // 3. Simulate crash mid-commit for rev 6: orphaned new .sig and truncated .json written
        //    before meta pointer switch. Restart MUST still load complete rev 5 VerifiedLocalCache!
        let orphan_sig = cache_dir.join("skill-catalog.v1.gen-6-99999-0.sig");
        let orphan_json = cache_dir.join("skill-catalog.v1.gen-6-99999-0.json");
        let cat_rev6 = make_catalog(
            6,
            "2026-06-01T00:00:00Z",
            "2026-09-01T00:00:00Z",
            vec![make_entry(
                "eostage.sar.rev6",
                "eostage.skill-pack.v1",
                "0.2.0",
                "0.3.0",
            )],
        );
        let raw_rev6 = serde_json::to_vec(&cat_rev6).expect("ser rev6");
        let sig_rev6 = mock.sign(&raw_rev6);
        fs::write(&orphan_sig, &sig_rev6).expect("write orphan sig");
        fs::write(&orphan_json, b"{truncated-mid-crash").expect("write truncated orphan json");

        let mut recovered = SkillCatalogManager::resolve_startup(config.clone(), now_jun, &mock)
            .expect("restart after partial generation crash");
        assert_eq!(recovered.active_tier(), CatalogTier::VerifiedLocalCache);
        assert_eq!(recovered.resolved().catalog.revision, 5);
        assert_eq!(
            recovered.resolved().catalog.entries[0].id,
            "eostage.sar.coherence-qa"
        );

        // 4. Subsequent clean rev 6 refresh switches pointer atomically and prunes both
        //    superseded rev 5 and orphaned rev 6 generation files.
        assert_eq!(
            recovered.apply_refresh(
                CatalogRefreshInput::Payload {
                    raw_json: raw_rev6,
                    raw_sig: sig_rev6,
                    etag: Some("\"rev-6\"".to_owned()),
                },
                now_jun,
                &mock,
            ),
            CatalogRefreshOutcome::Updated {
                previous_revision: 5,
                new_revision: 6,
                active_tier: CatalogTier::VerifiedLocalCache,
            }
        );
        assert!(!rev5_json_path.exists());
        assert!(!rev5_sig_path.exists());
        assert!(!orphan_sig.exists());
        assert!(!orphan_json.exists());
        assert!(recovered.active_cache_json_path().is_file());
        assert!(recovered.active_cache_sig_path().is_file());

        // 5. Malicious traversal / invalid generation pointers in meta fail closed.
        for bad_name in [
            "../outside.json",
            "/etc/passwd.json",
            "skill-catalog.v1.gen-6..evil.json",
            "other-file.json",
            "skill-catalog.v1.gen-6-1-0.txt",
        ] {
            assert!(
                validate_cache_filename(bad_name, ".json").is_err(),
                "expected '{bad_name}' to be rejected"
            );
        }
        let partial_meta = SkillCatalogCacheMetaV1 {
            applied_revision: 6,
            etag: None,
            last_error_code: None,
            active_json_file: Some("skill-catalog.v1.gen-6-1-0.json".to_owned()),
            active_sig_file: None,
        };
        assert!(resolve_active_cache_paths(&config, &partial_meta).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }
}
