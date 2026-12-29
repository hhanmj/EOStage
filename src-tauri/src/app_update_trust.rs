//! Zero-fee Ed25519 dual-slot release manifest trust chain.
//!
//! Verifies `release-manifest.v1.json` + `release-manifest.v1.json.sig` using
//! `ring::signature::ED25519` over raw manifest bytes, enforces SemVer
//! anti-downgrade (`target_version > current_version`), and verifies downloaded
//! artifact size and SHA-256 digest before any installer or self-updater runs.
//!
//! Security invariants:
//! - Fail closed: missing, malformed, or invalid signatures always return
//!   `UPDATE_SIGNATURE_INVALID` and NEVER downgrade to an unsigned path.
//! - Dual-slot key rotation: two embedded public key slots (primary + standby)
//!   allow seamless key rotation without breaking existing installations.
//! - Private keys are NEVER stored in this repository. Only 32-byte Ed25519
//!   public keys are embedded here; signing happens offline or in CI via
//!   GitHub Actions Secrets (`EOSTAGE_UPDATE_ED25519_PRIVATE_KEY`).

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

pub const RELEASE_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const RELEASE_MANIFEST_FILENAME: &str = "release-manifest.v1.json";
pub const RELEASE_MANIFEST_SIG_FILENAME: &str = "release-manifest.v1.json.sig";
pub const MAX_RELEASE_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_RELEASE_SIGNATURE_BYTES: usize = 4 * 1024;
pub const ED25519_PUBLIC_KEY_LEN: usize = 32;
pub const ED25519_SIGNATURE_LEN: usize = 64;

pub const KEY_ID_PRIMARY: &str = "eostage-release-2026-primary";
pub const KEY_ID_STANDBY: &str = "eostage-release-2026-standby";

pub const PLATFORM_WINDOWS_X86_64_NSIS: &str = "windows-x86_64-nsis";
pub const PLATFORM_DARWIN_AARCH64_APP_TAR: &str = "darwin-aarch64-app-tar";
pub const PLATFORM_DARWIN_AARCH64_DMG: &str = "darwin-aarch64-dmg";

pub const INSTALL_KIND_WINDOWS_NSIS: &str = "windows_nsis";
pub const INSTALL_KIND_MACOS_APP_TAR_GZ: &str = "macos_app_tar_gz";
pub const INSTALL_KIND_MACOS_DMG: &str = "macos_dmg";

pub const ERR_UPDATE_SIGNATURE_INVALID: &str = "UPDATE_SIGNATURE_INVALID";
pub const ERR_UPDATE_DOWNGRADE_BLOCKED: &str = "UPDATE_DOWNGRADE_BLOCKED";
pub const ERR_UPDATE_ARTIFACT_HASH_MISMATCH: &str = "UPDATE_ARTIFACT_HASH_MISMATCH";
pub const ERR_UPDATE_MANIFEST_INVALID: &str = "UPDATE_MANIFEST_INVALID";

/// Embedded Ed25519 public key slot for release manifest verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedUpdateKey {
    pub key_id: &'static str,
    pub public_key_bytes: [u8; ED25519_PUBLIC_KEY_LEN],
    pub active: bool,
}

/// Dual-slot trusted Ed25519 public keys embedded in the client binary.
///
/// Maintainer onboarding (offline keygen):
/// 1. Run `python3 scripts/sign_release_manifest.py keygen --key-id eostage-release-2026-primary`
///    on an offline machine.
/// 2. Store the generated private key ONLY in GitHub Actions Secrets:
///    - `EOSTAGE_UPDATE_ED25519_PRIVATE_KEY`
///    - `EOSTAGE_UPDATE_ED25519_KEY_ID`
/// 3. Replace the placeholder `public_key_bytes` below with the generated 32-byte
///    public key array and set `active: true`.
///
/// While no slot holds an active, non-placeholder key, signature verification
/// fails closed with `UPDATE_SIGNATURE_INVALID`.
pub const TRUSTED_ED25519_KEYS: &[TrustedUpdateKey] = &[
    TrustedUpdateKey {
        key_id: KEY_ID_PRIMARY,
        public_key_bytes: [
            0x0c, 0x87, 0x66, 0x60, 0x54, 0x33, 0x9c, 0x8f, 0x24, 0x85, 0xd2, 0xed, 0xc9, 0x61,
            0xc1, 0xb0, 0xfa, 0x5a, 0xc0, 0x95, 0x31, 0x2b, 0x8f, 0xaa, 0xe9, 0x15, 0x02, 0x62,
            0xfe, 0x17, 0xce, 0xd7,
        ],
        active: true,
    },
    TrustedUpdateKey {
        key_id: KEY_ID_STANDBY,
        public_key_bytes: [0u8; ED25519_PUBLIC_KEY_LEN],
        active: false,
    },
];

/// Signed release manifest (`release-manifest.v1.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseManifestV1 {
    pub schema_version: u32,
    pub key_id: String,
    pub version: String,
    pub tag: String,
    pub published_at: String,
    #[serde(default)]
    pub min_supported_version: Option<String>,
    #[serde(default)]
    pub notes_summary_zh: Option<String>,
    #[serde(deserialize_with = "deserialize_unique_artifact_map")]
    pub artifacts: BTreeMap<String, ReleaseArtifactV1>,
}

fn deserialize_unique_artifact_map<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, ReleaseArtifactV1>, D::Error>
where
    D: Deserializer<'de>,
{
    struct UniqueArtifactMapVisitor;

    impl<'de> Visitor<'de> for UniqueArtifactMapVisitor {
        type Value = BTreeMap<String, ReleaseArtifactV1>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a map of platform keys to artifact entries without duplicate keys")
        }

        fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
        where
            M: MapAccess<'de>,
        {
            let mut map = BTreeMap::new();
            while let Some((key, value)) = access.next_entry::<String, ReleaseArtifactV1>()? {
                if map.contains_key(&key) {
                    return Err(de::Error::custom(format!(
                        "duplicate artifact key '{key}' in release manifest"
                    )));
                }
                map.insert(key, value);
            }
            Ok(map)
        }
    }

    deserializer.deserialize_map(UniqueArtifactMapVisitor)
}

/// Single platform artifact entry inside `ReleaseManifestV1`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseArtifactV1 {
    pub filename: String,
    pub sha256: String,
    pub size: u64,
    pub install_kind: String,
}

/// Structured trust-chain verification error with stable error code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateTrustError {
    pub code: &'static str,
    pub message: String,
}

impl UpdateTrustError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for UpdateTrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for UpdateTrustError {}

/// Returns true if a 32-byte public key is an unconfigured all-zero placeholder.
pub fn is_placeholder_public_key(bytes: &[u8; ED25519_PUBLIC_KEY_LEN]) -> bool {
    bytes.iter().all(|&b| b == 0)
}

/// Returns true if at least one active, non-placeholder public key is configured.
pub fn has_active_trusted_keys(trusted_keys: &[TrustedUpdateKey]) -> bool {
    trusted_keys
        .iter()
        .any(|k| k.active && !is_placeholder_public_key(&k.public_key_bytes))
}

/// Parses a single-line standard Base64 `.sig` payload into raw 64-byte Ed25519 signature bytes.
pub fn parse_ed25519_signature_b64(
    sig_text: &str,
) -> Result<[u8; ED25519_SIGNATURE_LEN], UpdateTrustError> {
    if sig_text.len() > MAX_RELEASE_SIGNATURE_BYTES {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_SIGNATURE_INVALID,
            format!(
                "Signature file exceeds maximum size ({} bytes > {} bytes).",
                sig_text.len(),
                MAX_RELEASE_SIGNATURE_BYTES
            ),
        ));
    }

    let trimmed = sig_text.trim();
    if trimmed.is_empty() {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_SIGNATURE_INVALID,
            "Signature payload is empty.",
        ));
    }

    let decoded = BASE64_STANDARD.decode(trimmed.as_bytes()).map_err(|err| {
        UpdateTrustError::new(
            ERR_UPDATE_SIGNATURE_INVALID,
            format!("Invalid Base64 signature encoding: {err}"),
        )
    })?;

    if decoded.len() != ED25519_SIGNATURE_LEN {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_SIGNATURE_INVALID,
            format!(
                "Invalid Ed25519 signature length: expected {} bytes, got {} bytes.",
                ED25519_SIGNATURE_LEN,
                decoded.len()
            ),
        ));
    }

    let mut sig = [0u8; ED25519_SIGNATURE_LEN];
    sig.copy_from_slice(&decoded);
    Ok(sig)
}

/// Verifies the Ed25519 signature over the exact raw bytes of `release-manifest.v1.json`
/// against the provided dual-slot key list.
///
/// Fails closed with `UPDATE_SIGNATURE_INVALID` on any unknown, inactive,
/// placeholder, or mismatched key/signature.
pub fn verify_manifest_signature_bytes(
    manifest_bytes: &[u8],
    sig_text: &str,
    trusted_keys: &[TrustedUpdateKey],
) -> Result<ReleaseManifestV1, UpdateTrustError> {
    if manifest_bytes.is_empty() {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            "Release manifest payload is empty.",
        ));
    }
    if manifest_bytes.len() > MAX_RELEASE_MANIFEST_BYTES {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            format!(
                "Release manifest exceeds maximum size ({} bytes > {} bytes).",
                manifest_bytes.len(),
                MAX_RELEASE_MANIFEST_BYTES
            ),
        ));
    }

    let manifest: ReleaseManifestV1 = serde_json::from_slice(manifest_bytes).map_err(|err| {
        UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            format!("Failed to parse release manifest JSON: {err}"),
        )
    })?;

    if manifest.schema_version != RELEASE_MANIFEST_SCHEMA_VERSION {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            format!(
                "Unsupported release manifest schema_version: expected {}, got {}.",
                RELEASE_MANIFEST_SCHEMA_VERSION, manifest.schema_version
            ),
        ));
    }

    let sig_bytes = parse_ed25519_signature_b64(sig_text)?;

    let key = trusted_keys
        .iter()
        .find(|k| {
            k.active
                && k.key_id == manifest.key_id
                && !is_placeholder_public_key(&k.public_key_bytes)
        })
        .ok_or_else(|| {
            UpdateTrustError::new(
                ERR_UPDATE_SIGNATURE_INVALID,
                format!(
                    "Untrusted or inactive release signing key_id '{}'.",
                    manifest.key_id
                ),
            )
        })?;

    let verifier = UnparsedPublicKey::new(&ED25519, &key.public_key_bytes);
    verifier.verify(manifest_bytes, &sig_bytes).map_err(|_| {
        UpdateTrustError::new(
            ERR_UPDATE_SIGNATURE_INVALID,
            "Ed25519 signature verification failed for release manifest.",
        )
    })?;

    Ok(manifest)
}

/// Validates manifest fields and verifies Ed25519 signature + anti-downgrade check
/// against the embedded `TRUSTED_ED25519_KEYS`.
pub fn verify_release_manifest(
    manifest_bytes: &[u8],
    sig_text: &str,
    current_version: &str,
) -> Result<ReleaseManifestV1, UpdateTrustError> {
    verify_release_manifest_with_keys(
        manifest_bytes,
        sig_text,
        current_version,
        TRUSTED_ED25519_KEYS,
    )
}

/// Validates manifest fields, verifies Ed25519 signature using `trusted_keys`,
/// and enforces strict SemVer anti-downgrade (`manifest.version > current_version`).
pub fn verify_release_manifest_with_keys(
    manifest_bytes: &[u8],
    sig_text: &str,
    current_version: &str,
    trusted_keys: &[TrustedUpdateKey],
) -> Result<ReleaseManifestV1, UpdateTrustError> {
    let manifest = verify_manifest_signature_bytes(manifest_bytes, sig_text, trusted_keys)?;

    if manifest.version.trim().is_empty() || manifest.tag.trim().is_empty() {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            "Release manifest must include non-empty version and tag.",
        ));
    }

    verify_manifest_matches_tag(&manifest, &manifest.version)?;

    if !crate::app_update::is_newer_version(current_version, &manifest.version) {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_DOWNGRADE_BLOCKED,
            format!(
                "Blocked downgrade or replay: manifest version '{}' is not newer than current version '{}'.",
                manifest.version, current_version
            ),
        ));
    }

    if manifest.artifacts.is_empty() {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            "Release manifest contains no artifacts.",
        ));
    }

    for (platform_key, artifact) in &manifest.artifacts {
        validate_artifact_metadata(platform_key, artifact)?;
    }

    Ok(manifest)
}

/// Verifies that a signed manifest's `tag` matches the expected release tag
/// after stripping an optional leading `v`/`V` prefix.
pub fn verify_manifest_matches_tag(
    manifest: &ReleaseManifestV1,
    expected_tag: &str,
) -> Result<(), UpdateTrustError> {
    let norm_manifest_tag = manifest
        .tag
        .trim()
        .trim_start_matches('v')
        .trim_start_matches('V');
    let norm_expected = expected_tag
        .trim()
        .trim_start_matches('v')
        .trim_start_matches('V');
    if norm_manifest_tag.is_empty()
        || norm_expected.is_empty()
        || norm_manifest_tag != norm_expected
    {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            format!(
                "Release manifest tag '{}' does not match expected tag '{}'.",
                manifest.tag, expected_tag
            ),
        ));
    }
    Ok(())
}

/// Returns true if an error message starts with a fail-closed trust-chain error code.
pub fn is_trust_chain_terminal_error(message: &str) -> bool {
    message.starts_with(ERR_UPDATE_SIGNATURE_INVALID)
        || message.starts_with(ERR_UPDATE_DOWNGRADE_BLOCKED)
        || message.starts_with(ERR_UPDATE_MANIFEST_INVALID)
}

fn validate_artifact_metadata(
    platform_key: &str,
    artifact: &ReleaseArtifactV1,
) -> Result<(), UpdateTrustError> {
    if artifact.filename.trim().is_empty()
        || artifact.filename.contains('/')
        || artifact.filename.contains('\\')
        || artifact.filename.contains("..")
    {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            format!("Invalid artifact filename for '{}'.", platform_key),
        ));
    }
    if artifact.size == 0 {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            format!("Artifact '{}' must have size > 0.", platform_key),
        ));
    }
    if !is_valid_sha256_hex(&artifact.sha256) {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            format!(
                "Artifact '{}' has invalid SHA-256 hex digest.",
                platform_key
            ),
        ));
    }
    if artifact.install_kind.trim().is_empty() {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_MANIFEST_INVALID,
            format!("Artifact '{}' is missing install_kind.", platform_key),
        ));
    }
    Ok(())
}

fn is_valid_sha256_hex(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Selects an artifact entry from a verified manifest by platform key
/// (e.g. `"darwin-aarch64-app-tar"`, `"darwin-aarch64-dmg"`, `"windows-x86_64-nsis"`).
pub fn select_manifest_artifact<'a>(
    manifest: &'a ReleaseManifestV1,
    platform_key: &str,
) -> Option<&'a ReleaseArtifactV1> {
    manifest.artifacts.get(platform_key)
}

/// Verifies a downloaded file's exact byte size and SHA-256 digest against a
/// verified `ReleaseArtifactV1` entry.
pub fn verify_downloaded_artifact(
    file_path: &Path,
    expected: &ReleaseArtifactV1,
) -> Result<String, UpdateTrustError> {
    let metadata = std::fs::metadata(file_path).map_err(|err| {
        UpdateTrustError::new(
            ERR_UPDATE_ARTIFACT_HASH_MISMATCH,
            format!("Failed to stat downloaded artifact: {err}"),
        )
    })?;

    if metadata.len() != expected.size {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_ARTIFACT_HASH_MISMATCH,
            format!(
                "Artifact size mismatch for '{}': expected {} bytes, got {} bytes.",
                expected.filename,
                expected.size,
                metadata.len()
            ),
        ));
    }

    let file = File::open(file_path).map_err(|err| {
        UpdateTrustError::new(
            ERR_UPDATE_ARTIFACT_HASH_MISMATCH,
            format!("Failed to open downloaded artifact: {err}"),
        )
    })?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];

    loop {
        let n = reader.read(&mut buf).map_err(|err| {
            UpdateTrustError::new(
                ERR_UPDATE_ARTIFACT_HASH_MISMATCH,
                format!("Failed to read downloaded artifact: {err}"),
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }

    let computed = format!("{:x}", hasher.finalize());
    let expected_lower = expected.sha256.trim().to_ascii_lowercase();
    if computed != expected_lower {
        return Err(UpdateTrustError::new(
            ERR_UPDATE_ARTIFACT_HASH_MISMATCH,
            format!(
                "Artifact SHA-256 mismatch for '{}': expected {}, got {}.",
                expected.filename, expected_lower, computed
            ),
        ));
    }

    Ok(computed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Test-only deterministic Ed25519 keypair (NEVER used in production).
    fn test_keypair(seed_byte: u8) -> (Ed25519KeyPair, [u8; 32]) {
        let seed = [seed_byte; 32];
        let kp = Ed25519KeyPair::from_seed_unchecked(&seed).expect("valid test ed25519 seed");
        let mut pub_bytes = [0u8; 32];
        pub_bytes.copy_from_slice(kp.public_key().as_ref());
        (kp, pub_bytes)
    }

    fn sign_bytes(kp: &Ed25519KeyPair, payload: &[u8]) -> String {
        let sig = kp.sign(payload);
        BASE64_STANDARD.encode(sig.as_ref())
    }

    fn sample_manifest_bytes(key_id: &str, version: &str) -> Vec<u8> {
        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "darwin-aarch64-app-tar".to_string(),
            ReleaseArtifactV1 {
                filename: format!("EOStage_{version}_aarch64.app.tar.gz"),
                sha256: "a".repeat(64),
                size: 42_000_000,
                install_kind: "macos_app_tar_gz".to_string(),
            },
        );
        artifacts.insert(
            "darwin-aarch64-dmg".to_string(),
            ReleaseArtifactV1 {
                filename: format!("EOStage_{version}_aarch64.dmg"),
                sha256: "b".repeat(64),
                size: 44_000_000,
                install_kind: "macos_dmg".to_string(),
            },
        );

        let manifest = ReleaseManifestV1 {
            schema_version: RELEASE_MANIFEST_SCHEMA_VERSION,
            key_id: key_id.to_string(),
            version: version.to_string(),
            tag: format!("v{version}"),
            published_at: "2026-04-20T00:00:00Z".to_string(),
            min_supported_version: Some("0.1.2".to_string()),
            notes_summary_zh: Some("Release test notes".to_string()),
            artifacts,
        };
        serde_json::to_vec_pretty(&manifest).expect("serialize sample manifest")
    }

    #[test]
    fn valid_ed25519_signature_and_newer_version_passes() {
        let (kp_primary, pub_primary) = test_keypair(0x11);
        let (_kp_standby, pub_standby) = test_keypair(0x22);
        let keys = [
            TrustedUpdateKey {
                key_id: "eostage-test-primary",
                public_key_bytes: pub_primary,
                active: true,
            },
            TrustedUpdateKey {
                key_id: "eostage-test-standby",
                public_key_bytes: pub_standby,
                active: true,
            },
        ];

        let payload = sample_manifest_bytes("eostage-test-primary", "0.1.4");
        let sig = sign_bytes(&kp_primary, &payload);

        let verified = verify_release_manifest_with_keys(&payload, &sig, "0.1.3", &keys)
            .expect("valid manifest signature should pass");
        assert_eq!(verified.version, "0.1.4");
        assert_eq!(verified.key_id, "eostage-test-primary");
        assert!(select_manifest_artifact(&verified, "darwin-aarch64-app-tar").is_some());
    }

    #[test]
    fn dual_slot_standby_key_rotation_verifies_cleanly() {
        let (_kp_primary, pub_primary) = test_keypair(0x11);
        let (kp_standby, pub_standby) = test_keypair(0x22);
        let keys = [
            TrustedUpdateKey {
                key_id: "eostage-test-primary",
                public_key_bytes: pub_primary,
                active: true,
            },
            TrustedUpdateKey {
                key_id: "eostage-test-standby",
                public_key_bytes: pub_standby,
                active: true,
            },
        ];

        let payload = sample_manifest_bytes("eostage-test-standby", "0.1.5");
        let sig = sign_bytes(&kp_standby, &payload);

        let verified = verify_release_manifest_with_keys(&payload, &sig, "0.1.4", &keys)
            .expect("standby key should verify cleanly");
        assert_eq!(verified.version, "0.1.5");
    }

    #[test]
    fn single_byte_tampered_manifest_fails_closed() {
        let (kp, pub_bytes) = test_keypair(0x33);
        let keys = [TrustedUpdateKey {
            key_id: "eostage-test-primary",
            public_key_bytes: pub_bytes,
            active: true,
        }];

        let mut payload = sample_manifest_bytes("eostage-test-primary", "0.1.4");
        let sig = sign_bytes(&kp, &payload);

        // Flip 1 byte in the notes string so JSON remains valid but bytes differ.
        let idx = payload
            .windows(4)
            .position(|w| w == b"test")
            .expect("find test substring");
        payload[idx] = b'T';

        let err = verify_release_manifest_with_keys(&payload, &sig, "0.1.3", &keys)
            .expect_err("tampered manifest must fail closed");
        assert_eq!(err.code, ERR_UPDATE_SIGNATURE_INVALID);
    }

    #[test]
    fn tampered_signature_fails_closed() {
        let (kp, pub_bytes) = test_keypair(0x44);
        let keys = [TrustedUpdateKey {
            key_id: "eostage-test-primary",
            public_key_bytes: pub_bytes,
            active: true,
        }];

        let payload = sample_manifest_bytes("eostage-test-primary", "0.1.4");
        let mut raw_sig = kp.sign(&payload).as_ref().to_vec();
        raw_sig[0] ^= 0x01;
        let bad_sig = BASE64_STANDARD.encode(&raw_sig);

        let err = verify_release_manifest_with_keys(&payload, &bad_sig, "0.1.3", &keys)
            .expect_err("tampered signature must fail closed");
        assert_eq!(err.code, ERR_UPDATE_SIGNATURE_INVALID);

        let err_short = verify_release_manifest_with_keys(
            &payload,
            &BASE64_STANDARD.encode([1u8; 32]),
            "0.1.3",
            &keys,
        )
        .expect_err("truncated signature must fail closed");
        assert_eq!(err_short.code, ERR_UPDATE_SIGNATURE_INVALID);
    }

    #[test]
    fn unknown_key_id_and_placeholder_keys_fail_closed() {
        let (kp, pub_bytes) = test_keypair(0x55);
        let keys = [TrustedUpdateKey {
            key_id: "eostage-test-primary",
            public_key_bytes: pub_bytes,
            active: true,
        }];

        let payload = sample_manifest_bytes("eostage-unknown-key", "0.1.4");
        let sig = sign_bytes(&kp, &payload);

        let err = verify_release_manifest_with_keys(&payload, &sig, "0.1.3", &keys)
            .expect_err("unknown key_id must fail closed");
        assert_eq!(err.code, ERR_UPDATE_SIGNATURE_INVALID);

        // Explicit inactive all-zero placeholder keys must fail closed.
        let placeholder_keys = [
            TrustedUpdateKey {
                key_id: KEY_ID_PRIMARY,
                public_key_bytes: [0u8; ED25519_PUBLIC_KEY_LEN],
                active: false,
            },
            TrustedUpdateKey {
                key_id: KEY_ID_STANDBY,
                public_key_bytes: [0u8; ED25519_PUBLIC_KEY_LEN],
                active: false,
            },
        ];
        let placeholder_payload = sample_manifest_bytes("eostage-release-2026-primary", "0.1.4");
        let placeholder_sig = sign_bytes(&kp, &placeholder_payload);
        let err_placeholder = verify_release_manifest_with_keys(
            &placeholder_payload,
            &placeholder_sig,
            "0.1.3",
            &placeholder_keys,
        )
        .expect_err("placeholder keys must fail closed");
        assert_eq!(err_placeholder.code, ERR_UPDATE_SIGNATURE_INVALID);

        // Embedded TRUSTED_ED25519_KEYS must also reject forged signatures.
        let err_default = verify_release_manifest(&placeholder_payload, &placeholder_sig, "0.1.3")
            .expect_err("forged signature against embedded primary key must fail closed");
        assert_eq!(err_default.code, ERR_UPDATE_SIGNATURE_INVALID);
    }

    #[test]
    fn embedded_primary_key_is_active_and_standby_is_placeholder() {
        assert!(has_active_trusted_keys(TRUSTED_ED25519_KEYS));

        let primary = TRUSTED_ED25519_KEYS
            .iter()
            .find(|k| k.key_id == KEY_ID_PRIMARY)
            .expect("primary slot must exist");
        assert!(primary.active, "primary slot must be active");
        assert!(
            !is_placeholder_public_key(&primary.public_key_bytes),
            "primary slot must be non-zero"
        );
        let primary_hex: String = primary
            .public_key_bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            primary_hex,
            "0c87666054339c8f2485d2edc961c1b0fa5ac095312b8faae9150262fe17ced7"
        );

        let standby = TRUSTED_ED25519_KEYS
            .iter()
            .find(|k| k.key_id == KEY_ID_STANDBY)
            .expect("standby slot must exist");
        assert!(!standby.active, "standby slot must remain inactive");
        assert!(
            is_placeholder_public_key(&standby.public_key_bytes),
            "standby slot must remain all-zero placeholder"
        );

        // Forged primary signature and inactive standby signature both fail closed.
        let (forged_kp, _) = test_keypair(0x99);
        let forged_primary_payload = sample_manifest_bytes(KEY_ID_PRIMARY, "0.1.6");
        let forged_primary_sig = sign_bytes(&forged_kp, &forged_primary_payload);
        assert_eq!(
            verify_release_manifest(&forged_primary_payload, &forged_primary_sig, "0.1.5")
                .expect_err("forged primary signature must fail closed")
                .code,
            ERR_UPDATE_SIGNATURE_INVALID
        );

        let standby_payload = sample_manifest_bytes(KEY_ID_STANDBY, "0.1.6");
        let standby_sig = sign_bytes(&forged_kp, &standby_payload);
        assert_eq!(
            verify_release_manifest(&standby_payload, &standby_sig, "0.1.5")
                .expect_err("inactive standby slot must fail closed")
                .code,
            ERR_UPDATE_SIGNATURE_INVALID
        );
    }

    #[test]
    fn downgrade_and_same_version_replay_attack_blocked() {
        let (kp, pub_bytes) = test_keypair(0x66);
        let keys = [TrustedUpdateKey {
            key_id: "eostage-test-primary",
            public_key_bytes: pub_bytes,
            active: true,
        }];

        // Valid signature for older version 0.1.2 when running 0.1.4
        let older_payload = sample_manifest_bytes("eostage-test-primary", "0.1.2");
        let older_sig = sign_bytes(&kp, &older_payload);
        let err_older =
            verify_release_manifest_with_keys(&older_payload, &older_sig, "0.1.4", &keys)
                .expect_err("older signed manifest must be rejected");
        assert_eq!(err_older.code, ERR_UPDATE_DOWNGRADE_BLOCKED);

        // Valid signature for equal version 0.1.4 when running 0.1.4
        let same_payload = sample_manifest_bytes("eostage-test-primary", "0.1.4");
        let same_sig = sign_bytes(&kp, &same_payload);
        let err_same = verify_release_manifest_with_keys(&same_payload, &same_sig, "0.1.4", &keys)
            .expect_err("same-version replay must be rejected");
        assert_eq!(err_same.code, ERR_UPDATE_DOWNGRADE_BLOCKED);
    }

    #[test]
    fn downloaded_artifact_size_and_sha256_verification() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp_file = std::env::temp_dir().join(format!("eostage-trust-artifact-{nanos}.bin"));
        let content = b"eostage-signed-artifact-payload";
        {
            let mut f = File::create(&tmp_file).expect("create temp artifact");
            f.write_all(content).expect("write temp artifact");
        }

        let mut hasher = Sha256::new();
        hasher.update(content);
        let good_hash = format!("{:x}", hasher.finalize());

        let expected = ReleaseArtifactV1 {
            filename: "EOStage_0.1.4_aarch64.app.tar.gz".to_string(),
            sha256: good_hash.clone(),
            size: content.len() as u64,
            install_kind: "macos_app_tar_gz".to_string(),
        };

        let verified_hash =
            verify_downloaded_artifact(&tmp_file, &expected).expect("matching artifact passes");
        assert_eq!(verified_hash, good_hash);

        let bad_size = ReleaseArtifactV1 {
            size: expected.size + 1,
            ..expected.clone()
        };
        assert_eq!(
            verify_downloaded_artifact(&tmp_file, &bad_size)
                .expect_err("wrong size must fail")
                .code,
            ERR_UPDATE_ARTIFACT_HASH_MISMATCH
        );

        let bad_hash = ReleaseArtifactV1 {
            sha256: "0".repeat(64),
            ..expected
        };
        assert_eq!(
            verify_downloaded_artifact(&tmp_file, &bad_hash)
                .expect_err("wrong sha256 must fail")
                .code,
            ERR_UPDATE_ARTIFACT_HASH_MISMATCH
        );

        let _ = std::fs::remove_file(&tmp_file);
    }

    #[test]
    fn duplicate_artifact_keys_in_manifest_rejected() {
        let (kp, pub_bytes) = test_keypair(0x88);
        let keys = [TrustedUpdateKey {
            key_id: KEY_ID_PRIMARY,
            public_key_bytes: pub_bytes,
            active: true,
        }];
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        let dup_json = format!(
            r#"{{
  "schema_version": 1,
  "key_id": "{KEY_ID_PRIMARY}",
  "version": "0.1.4",
  "tag": "v0.1.4",
  "published_at": "2026-12-25T10:00:00Z",
  "artifacts": {{
    "darwin-aarch64-app-tar": {{
      "filename": "EOStage_0.1.4_aarch64.app.tar.gz",
      "sha256": "{sha_a}",
      "size": 1000,
      "install_kind": "macos_app_tar_gz"
    }},
    "darwin-aarch64-app-tar": {{
      "filename": "EOStage_0.1.4_aarch64.app.tar.gz",
      "sha256": "{sha_b}",
      "size": 2000,
      "install_kind": "macos_app_tar_gz"
    }}
  }}
}}"#
        );
        let sig = sign_bytes(&kp, dup_json.as_bytes());
        let err = verify_release_manifest_with_keys(dup_json.as_bytes(), &sig, "0.1.3", &keys)
            .expect_err("duplicate artifact keys must be rejected");
        assert_eq!(err.code, ERR_UPDATE_MANIFEST_INVALID);
    }

    #[test]
    fn cross_language_python_signed_manifest_verifies_in_rust() {
        struct TempDirGuard(std::path::PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("src-tauri parent is repo root");
        let script_path = repo_root.join("scripts").join("sign_release_manifest.py");
        assert!(
            script_path.is_file(),
            "missing signing script at {}",
            script_path.display()
        );

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp_dir = std::env::temp_dir().join(format!(
            "eostage-cross-lang-ed25519-{}-{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
        let _guard = TempDirGuard(tmp_dir.clone());

        let win_exe = tmp_dir.join("EOStage_0.1.4_x64-setup.exe");
        let mac_tar = tmp_dir.join("EOStage_0.1.4_aarch64.app.tar.gz");
        let mac_dmg = tmp_dir.join("EOStage_0.1.4_aarch64.dmg");
        std::fs::write(&win_exe, b"MZ-cross-lang-win-fixture").expect("write win exe fixture");
        std::fs::write(&mac_tar, b"\x1f\x8b-cross-lang-tar-fixture").expect("write tar fixture");
        std::fs::write(&mac_dmg, b"cross-lang-dmg-fixture-koly").expect("write dmg fixture");

        let (kp_primary, pub_primary) = test_keypair(0x42);
        let (kp_standby, pub_standby) = test_keypair(0x77);
        let _ = (&kp_primary, &kp_standby);
        let keys = [
            TrustedUpdateKey {
                key_id: KEY_ID_PRIMARY,
                public_key_bytes: pub_primary,
                active: true,
            },
            TrustedUpdateKey {
                key_id: KEY_ID_STANDBY,
                public_key_bytes: pub_standby,
                active: true,
            },
        ];

        let run_build_and_sign = |prefix: &str, key_id: &str, seed_byte: u8| {
            let manifest_path = tmp_dir.join(format!("{prefix}-manifest.v1.json"));
            let sig_path = tmp_dir.join(format!("{prefix}-manifest.v1.json.sig"));
            let seed_b64 = BASE64_STANDARD.encode([seed_byte; 32]);

            let build_status = std::process::Command::new("python3")
                .arg(&script_path)
                .args([
                    "build",
                    "--version",
                    "0.1.4",
                    "--tag",
                    "v0.1.4",
                    "--published-at",
                    "2026-12-25T10:00:00Z",
                    "--min-supported-version",
                    "0.1.0",
                    "--notes-summary-zh",
                    "Cross-language verification fixture",
                    "--key-id",
                    key_id,
                    "--win-exe",
                ])
                .arg(&win_exe)
                .arg("--macos-app-tar-gz")
                .arg(&mac_tar)
                .arg("--macos-dmg")
                .arg(&mac_dmg)
                .arg("--output")
                .arg(&manifest_path)
                .output()
                .expect("run sign_release_manifest.py build");
            assert!(
                build_status.status.success(),
                "python build failed: {}",
                String::from_utf8_lossy(&build_status.stderr)
            );

            let sign_status = std::process::Command::new("python3")
                .arg(&script_path)
                .args(["sign", "--manifest"])
                .arg(&manifest_path)
                .arg("--output")
                .arg(&sig_path)
                .args(["--private-key-env", "EOSTAGE_TEST_ED25519_SEED"])
                .env("EOSTAGE_TEST_ED25519_SEED", seed_b64)
                .output()
                .expect("run sign_release_manifest.py sign");
            assert!(
                sign_status.status.success(),
                "python sign failed: {}",
                String::from_utf8_lossy(&sign_status.stderr)
            );

            let manifest_bytes = std::fs::read(&manifest_path).expect("read manifest bytes");
            let sig_text = std::fs::read_to_string(&sig_path).expect("read signature text");
            (manifest_bytes, sig_text)
        };

        // 1. Primary slot signed by Python verifies in Rust + artifacts match SHA-256 & size.
        let (primary_bytes, primary_sig) = run_build_and_sign("primary", KEY_ID_PRIMARY, 0x42);
        let verified =
            verify_release_manifest_with_keys(&primary_bytes, &primary_sig, "0.1.3", &keys)
                .expect("python primary-signed manifest must verify in rust");
        assert_eq!(verified.key_id, KEY_ID_PRIMARY);
        assert_eq!(verified.version, "0.1.4");
        assert_eq!(verified.tag, "v0.1.4");
        verify_manifest_matches_tag(&verified, "v0.1.4").expect("matching tag must pass");

        let win_art = select_manifest_artifact(&verified, PLATFORM_WINDOWS_X86_64_NSIS)
            .expect("windows artifact present");
        assert_eq!(win_art.install_kind, INSTALL_KIND_WINDOWS_NSIS);
        verify_downloaded_artifact(&win_exe, win_art).expect("win exe digest must match");

        let tar_art = select_manifest_artifact(&verified, PLATFORM_DARWIN_AARCH64_APP_TAR)
            .expect("macos app tar artifact present");
        assert_eq!(tar_art.install_kind, INSTALL_KIND_MACOS_APP_TAR_GZ);
        verify_downloaded_artifact(&mac_tar, tar_art).expect("mac tar digest must match");

        let dmg_art = select_manifest_artifact(&verified, PLATFORM_DARWIN_AARCH64_DMG)
            .expect("macos dmg artifact present");
        assert_eq!(dmg_art.install_kind, INSTALL_KIND_MACOS_DMG);
        verify_downloaded_artifact(&mac_dmg, dmg_art).expect("mac dmg digest must match");

        // 2. Standby slot signed by Python verifies in Rust.
        let (standby_bytes, standby_sig) = run_build_and_sign("standby", KEY_ID_STANDBY, 0x77);
        let verified_standby =
            verify_release_manifest_with_keys(&standby_bytes, &standby_sig, "0.1.3", &keys)
                .expect("python standby-signed manifest must verify in rust");
        assert_eq!(verified_standby.key_id, KEY_ID_STANDBY);

        // 3. Single-byte tampered manifest bytes fail closed.
        let mut tampered = primary_bytes.clone();
        let idx = tampered
            .windows(7)
            .position(|w| w == b"fixture")
            .expect("find fixture substring");
        tampered[idx] = b'F';
        assert_eq!(
            verify_release_manifest_with_keys(&tampered, &primary_sig, "0.1.3", &keys)
                .expect_err("tampered python manifest must fail closed")
                .code,
            ERR_UPDATE_SIGNATURE_INVALID
        );

        // 4. Wrong key_id fails closed.
        let (wrong_id_bytes, wrong_id_sig) =
            run_build_and_sign("wrong-id", "eostage-release-unknown", 0x42);
        assert_eq!(
            verify_release_manifest_with_keys(&wrong_id_bytes, &wrong_id_sig, "0.1.3", &keys)
                .expect_err("unknown key_id must fail closed")
                .code,
            ERR_UPDATE_SIGNATURE_INVALID
        );

        // 5. Downgrade blocked & tag mismatch rejected.
        assert_eq!(
            verify_release_manifest_with_keys(&primary_bytes, &primary_sig, "0.1.5", &keys)
                .expect_err("downgrade must be blocked")
                .code,
            ERR_UPDATE_DOWNGRADE_BLOCKED
        );
        assert_eq!(
            verify_manifest_matches_tag(&verified, "v9.9.9")
                .expect_err("tag mismatch must fail closed")
                .code,
            ERR_UPDATE_MANIFEST_INVALID
        );

        // Signed manifest whose internal tag disagrees with version must fail closed.
        let mut mismatched_manifest: ReleaseManifestV1 =
            serde_json::from_slice(&primary_bytes).expect("parse primary manifest");
        mismatched_manifest.tag = "v9.9.9".to_string();
        let mismatched_bytes =
            serde_json::to_vec(&mismatched_manifest).expect("serialize mismatched manifest");
        let mismatched_sig = sign_bytes(&kp_primary, &mismatched_bytes);
        assert_eq!(
            verify_release_manifest_with_keys(&mismatched_bytes, &mismatched_sig, "0.1.3", &keys)
                .expect_err("mismatched internal tag vs version must fail closed")
                .code,
            ERR_UPDATE_MANIFEST_INVALID
        );
    }
}
