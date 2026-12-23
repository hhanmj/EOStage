//! Shared dual-slot Ed25519 verification contract for signed EOStage artifacts.
//!
//! Both signed release manifests and signed control-plane overlays reuse this
//! single verifier and key table so every offline-signed payload is checked
//! against the exact raw UTF-8 bytes with strict size caps and fail-closed
//! slot rules.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ring::signature::{UnparsedPublicKey, ED25519};
use thiserror::Error;

pub const KEY_ID_PRIMARY: &str = "eostage-release-2026-primary";
pub const KEY_ID_STANDBY: &str = "eostage-release-2026-standby";

pub const MAX_SIGNED_JSON_BYTES: usize = 256 * 1024;
pub const MAX_SIGNATURE_BYTES: usize = 4 * 1024;
pub const ED25519_PUBLIC_KEY_BYTES: usize = 32;
pub const ED25519_SIGNATURE_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrustedEd25519Key {
    pub key_id: &'static str,
    pub active: bool,
    pub public_key_bytes: [u8; ED25519_PUBLIC_KEY_BYTES],
}

/// Dual-slot trust anchors. Production slots remain inactive placeholder bytes
/// until the offline release signing keypair is provisioned, so unprovisioned
/// builds always fail closed.
pub const TRUSTED_ED25519_KEYS: &[TrustedEd25519Key] = &[
    TrustedEd25519Key {
        key_id: KEY_ID_PRIMARY,
        active: false,
        public_key_bytes: [0u8; ED25519_PUBLIC_KEY_BYTES],
    },
    TrustedEd25519Key {
        key_id: KEY_ID_STANDBY,
        active: false,
        public_key_bytes: [0u8; ED25519_PUBLIC_KEY_BYTES],
    },
];

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TrustVerifyError {
    #[error("SIGNED_JSON_EMPTY: signed JSON payload is empty")]
    EmptyPayload,
    #[error("SIGNED_JSON_TOO_LARGE: signed JSON payload exceeds {MAX_SIGNED_JSON_BYTES} bytes")]
    PayloadTooLarge,
    #[error("SIGNATURE_EMPTY: signature payload is empty")]
    EmptySignature,
    #[error("SIGNATURE_TOO_LARGE: signature payload exceeds {MAX_SIGNATURE_BYTES} bytes")]
    SignatureTooLarge,
    #[error("SIGNATURE_ENCODING_INVALID: signature must be single-line standard base64")]
    SignatureEncodingInvalid,
    #[error("SIGNATURE_LENGTH_INVALID: decoded Ed25519 signature must be 64 bytes")]
    SignatureLengthInvalid,
    #[error("KEY_ID_UNKNOWN: signing key_id is not trusted")]
    KeyIdUnknown,
    #[error("KEY_ID_INACTIVE: signing key_id slot is inactive")]
    KeyIdInactive,
    #[error("KEY_ID_DUPLICATE: trust anchor table contains duplicate key_id")]
    DuplicateKeyId,
    #[error("SIGNATURE_INVALID: Ed25519 signature verification failed")]
    SignatureInvalid,
}

impl TrustVerifyError {
    pub fn is_key_untrusted(&self) -> bool {
        matches!(
            self,
            Self::KeyIdUnknown | Self::KeyIdInactive | Self::DuplicateKeyId
        )
    }

    pub fn is_size_error(&self) -> bool {
        matches!(self, Self::PayloadTooLarge | Self::SignatureTooLarge)
    }
}

/// Verify `raw_json_bytes` against a Base64-encoded detached Ed25519 signature
/// using the compiled production trust anchors (or thread-local test override
/// in unit tests).
pub fn verify_signed_bytes(
    key_id: &str,
    raw_json_bytes: &[u8],
    raw_sig_bytes: &[u8],
) -> Result<(), TrustVerifyError> {
    #[cfg(test)]
    if let Some(override_keys) = TEST_KEYS_OVERRIDE.with(|cell| cell.borrow().clone()) {
        return verify_signed_bytes_with_keys(
            key_id,
            raw_json_bytes,
            raw_sig_bytes,
            &override_keys,
        );
    }
    verify_signed_bytes_with_keys(key_id, raw_json_bytes, raw_sig_bytes, TRUSTED_ED25519_KEYS)
}

/// Verify `raw_json_bytes` against a Base64-encoded detached Ed25519 signature
/// using an explicit trust anchor slice. Enforces strict byte caps, unique
/// key IDs, active non-zero key bytes, single-line standard Base64 decoding,
/// exact 64-byte signature length, and raw-byte Ed25519 verification.
pub fn verify_signed_bytes_with_keys(
    key_id: &str,
    raw_json_bytes: &[u8],
    raw_sig_bytes: &[u8],
    keys: &[TrustedEd25519Key],
) -> Result<(), TrustVerifyError> {
    if raw_json_bytes.is_empty() {
        return Err(TrustVerifyError::EmptyPayload);
    }
    if raw_json_bytes.len() > MAX_SIGNED_JSON_BYTES {
        return Err(TrustVerifyError::PayloadTooLarge);
    }
    if raw_sig_bytes.is_empty() {
        return Err(TrustVerifyError::EmptySignature);
    }
    if raw_sig_bytes.len() > MAX_SIGNATURE_BYTES {
        return Err(TrustVerifyError::SignatureTooLarge);
    }

    let trimmed_key_id = key_id.trim();
    if trimmed_key_id.is_empty() || trimmed_key_id != key_id {
        return Err(TrustVerifyError::KeyIdUnknown);
    }

    let mut matched: Option<&TrustedEd25519Key> = None;
    for candidate in keys {
        if candidate.key_id == trimmed_key_id {
            if matched.is_some() {
                return Err(TrustVerifyError::DuplicateKeyId);
            }
            matched = Some(candidate);
        }
    }
    let key = matched.ok_or(TrustVerifyError::KeyIdUnknown)?;
    if !key.active || key.public_key_bytes.iter().all(|b| *b == 0) {
        return Err(TrustVerifyError::KeyIdInactive);
    }

    let sig_bytes = decode_single_line_signature_base64(raw_sig_bytes)?;
    let verifier = UnparsedPublicKey::new(&ED25519, key.public_key_bytes);
    verifier
        .verify(raw_json_bytes, &sig_bytes)
        .map_err(|_| TrustVerifyError::SignatureInvalid)
}

fn decode_single_line_signature_base64(
    raw_sig_bytes: &[u8],
) -> Result<[u8; ED25519_SIGNATURE_BYTES], TrustVerifyError> {
    let raw_str = std::str::from_utf8(raw_sig_bytes)
        .map_err(|_| TrustVerifyError::SignatureEncodingInvalid)?;
    let trimmed = raw_str.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(TrustVerifyError::SignatureEncodingInvalid);
    }
    let decoded = STANDARD
        .decode(trimmed.as_bytes())
        .map_err(|_| TrustVerifyError::SignatureEncodingInvalid)?;
    if decoded.len() != ED25519_SIGNATURE_BYTES {
        return Err(TrustVerifyError::SignatureLengthInvalid);
    }
    let mut out = [0u8; ED25519_SIGNATURE_BYTES];
    out.copy_from_slice(&decoded);
    Ok(out)
}

#[cfg(test)]
std::thread_local! {
    static TEST_KEYS_OVERRIDE: std::cell::RefCell<Option<Vec<TrustedEd25519Key>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) struct TestTrustKeysGuard {
    previous: Option<Vec<TrustedEd25519Key>>,
}

#[cfg(test)]
impl Drop for TestTrustKeysGuard {
    fn drop(&mut self) {
        let prev = self.previous.take();
        TEST_KEYS_OVERRIDE.with(|cell| {
            *cell.borrow_mut() = prev;
        });
    }
}

#[cfg(test)]
pub(crate) fn install_test_trusted_keys(keys: Vec<TrustedEd25519Key>) -> TestTrustKeysGuard {
    let previous = TEST_KEYS_OVERRIDE.with(|cell| cell.borrow_mut().replace(keys));
    TestTrustKeysGuard { previous }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn ephemeral_keypair() -> (Ed25519KeyPair, [u8; 32]) {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("pkcs8");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("keypair");
        let mut pub_bytes = [0u8; 32];
        pub_bytes.copy_from_slice(pair.public_key().as_ref());
        (pair, pub_bytes)
    }

    #[test]
    fn production_default_keys_are_inactive_and_fail_closed() {
        let (pair, _) = ephemeral_keypair();
        let payload = b"{\"hello\":\"world\"}";
        let sig = STANDARD.encode(pair.sign(payload).as_ref());
        assert_eq!(
            verify_signed_bytes(KEY_ID_PRIMARY, payload, sig.as_bytes()),
            Err(TrustVerifyError::KeyIdInactive)
        );
        assert_eq!(
            verify_signed_bytes(KEY_ID_STANDBY, payload, sig.as_bytes()),
            Err(TrustVerifyError::KeyIdInactive)
        );
        assert_eq!(
            verify_signed_bytes("unknown-key", payload, sig.as_bytes()),
            Err(TrustVerifyError::KeyIdUnknown)
        );
    }

    #[test]
    fn valid_signature_passes_and_single_bit_tamper_fails() {
        let (pair, pub_bytes) = ephemeral_keypair();
        let _guard = install_test_trusted_keys(vec![TrustedEd25519Key {
            key_id: KEY_ID_PRIMARY,
            active: true,
            public_key_bytes: pub_bytes,
        }]);
        let payload = b"{\"revision\":1}";
        let sig = format!("{}\n", STANDARD.encode(pair.sign(payload).as_ref()));
        assert!(verify_signed_bytes(KEY_ID_PRIMARY, payload, sig.as_bytes()).is_ok());

        let mut tampered = payload.to_vec();
        tampered[12] ^= 0x01;
        assert_eq!(
            verify_signed_bytes(KEY_ID_PRIMARY, &tampered, sig.as_bytes()),
            Err(TrustVerifyError::SignatureInvalid)
        );
    }

    #[test]
    fn duplicate_key_slots_and_caps_fail_closed() {
        let (pair, pub_bytes) = ephemeral_keypair();
        let payload = b"{}";
        let sig = STANDARD.encode(pair.sign(payload).as_ref());
        let dup_keys = vec![
            TrustedEd25519Key {
                key_id: KEY_ID_PRIMARY,
                active: true,
                public_key_bytes: pub_bytes,
            },
            TrustedEd25519Key {
                key_id: KEY_ID_PRIMARY,
                active: true,
                public_key_bytes: pub_bytes,
            },
        ];
        assert_eq!(
            verify_signed_bytes_with_keys(KEY_ID_PRIMARY, payload, sig.as_bytes(), &dup_keys),
            Err(TrustVerifyError::DuplicateKeyId)
        );

        let oversized = vec![b'a'; MAX_SIGNED_JSON_BYTES + 1];
        assert_eq!(
            verify_signed_bytes_with_keys(KEY_ID_PRIMARY, &oversized, sig.as_bytes(), &dup_keys),
            Err(TrustVerifyError::PayloadTooLarge)
        );
        let oversized_sig = vec![b'A'; MAX_SIGNATURE_BYTES + 1];
        assert_eq!(
            verify_signed_bytes_with_keys(KEY_ID_PRIMARY, payload, &oversized_sig, &dup_keys),
            Err(TrustVerifyError::SignatureTooLarge)
        );
        let multiline_sig = format!("{}\n{}", &sig[..10], &sig[10..]);
        assert_eq!(
            verify_signed_bytes_with_keys(
                KEY_ID_PRIMARY,
                payload,
                multiline_sig.as_bytes(),
                &dup_keys[..1]
            ),
            Err(TrustVerifyError::SignatureEncodingInvalid)
        );
        let short_sig = STANDARD.encode([1u8; 63]);
        assert_eq!(
            verify_signed_bytes_with_keys(
                KEY_ID_PRIMARY,
                payload,
                short_sig.as_bytes(),
                &dup_keys[..1]
            ),
            Err(TrustVerifyError::SignatureLengthInvalid)
        );
        let zero_key = [TrustedEd25519Key {
            key_id: KEY_ID_PRIMARY,
            active: true,
            public_key_bytes: [0u8; 32],
        }];
        assert_eq!(
            verify_signed_bytes_with_keys(KEY_ID_PRIMARY, payload, sig.as_bytes(), &zero_key),
            Err(TrustVerifyError::KeyIdInactive)
        );
    }
}
