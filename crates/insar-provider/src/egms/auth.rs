//! Pure-Rust CLMS API 2.0 OAuth 2.0 JWT Bearer Grant authentication.
//!
//! Signs short-lived RS256 (`RSA_PKCS1_SHA256`) assertions using `ring` and
//! exchanges them at `https://land.copernicus.eu/@@oauth2-token` without
//! sending any `Authorization` header on the token-exchange request.

use std::fmt;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use ring::digest::{self, SHA256};
use ring::rand::SystemRandom;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use crate::declarative_catalog::security::{
    self, allow_unresolved_local_dns_for_proxy, build_pinned_hop_client, is_loopback_host,
    read_bounded_bytes, SecurityConfig,
};
use crate::diagnostics::SecretScrubber;

use super::models::ClmsServiceKey;
use super::{EgmsError, CLMS_HOST};

/// OAuth 2.0 JWT bearer grant type required by CLMS API 2.0.
pub const JWT_BEARER_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";

/// Maximum lifetime accepted by CLMS for a signed JWT assertion (seconds).
pub const MAX_JWT_TTL_SECONDS: u64 = 3600;

/// Safety margin subtracted from `expires_in` before considering a cached token stale.
pub const TOKEN_EXPIRY_SAFETY_MARGIN_SECONDS: u64 = 60;

/// Required path for CLMS OAuth2 token exchange.
pub const CLMS_TOKEN_PATH: &str = "/@@oauth2-token";

const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
const PEM_PKCS8_LABEL: &str = "PRIVATE KEY";
const PEM_PKCS1_LABEL: &str = "RSA PRIVATE KEY";
const PEM_BEGIN_PREFIX: &str = "-----BEGIN ";
const PEM_END_PREFIX: &str = "-----END ";
const PEM_SUFFIX: &str = "-----";

/// ASN.1 DER `AlgorithmIdentifier` for `rsaEncryption` (1.2.840.113549.1.1.1) with NULL params.
const RSA_ENCRYPTION_ALG_ID: &[u8] = &[
    0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
];

#[derive(Serialize)]
struct JwtHeader {
    alg: &'static str,
    typ: &'static str,
}

#[derive(Serialize)]
struct JwtClaims<'a> {
    iss: &'a str,
    sub: &'a str,
    aud: &'a str,
    iat: u64,
    exp: u64,
}

#[derive(Deserialize)]
#[serde(transparent)]
struct ZeroizingTokenString(String);

impl Drop for ZeroizingTokenString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Deserialize)]
struct RawTokenResponse {
    access_token: ZeroizingTokenString,
    #[serde(default = "default_expires_in")]
    expires_in: u64,
    #[serde(default = "default_token_type")]
    token_type: String,
}

fn default_expires_in() -> u64 {
    MAX_JWT_TTL_SECONDS
}

fn default_token_type() -> String {
    "Bearer".to_owned()
}

/// Cached short-lived CLMS bearer token bound to a specific `ClmsServiceKey` fingerprint.
///
/// The raw bearer string is zeroized on drop and redacted unconditionally in
/// `Debug` and `Display`.
pub struct CachedBearerToken {
    access_token: Zeroizing<String>,
    expires_at_epoch_secs: u64,
    token_type: String,
    key_fingerprint: [u8; 32],
}

impl fmt::Debug for CachedBearerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedBearerToken")
            .field("access_token", &"[REDACTED]")
            .field("expires_at_epoch_secs", &self.expires_at_epoch_secs)
            .field("token_type", &self.token_type)
            .field("key_fingerprint", &"[REDACTED]")
            .finish()
    }
}

impl fmt::Display for CachedBearerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "CachedBearerToken(token_type={}, expires_at={}, access_token=[REDACTED])",
            self.token_type, self.expires_at_epoch_secs
        )
    }
}

impl CachedBearerToken {
    pub fn token_type(&self) -> &str {
        &self.token_type
    }

    pub fn expires_at_epoch_secs(&self) -> u64 {
        self.expires_at_epoch_secs
    }

    pub fn is_valid_at(&self, now_epoch_secs: u64) -> bool {
        now_epoch_secs < self.expires_at_epoch_secs
    }

    #[cfg(test)]
    pub(crate) fn for_redaction_test(secret: &str, expires_at_epoch_secs: u64) -> Self {
        Self {
            access_token: Zeroizing::new(secret.to_owned()),
            expires_at_epoch_secs,
            token_type: "Bearer".to_owned(),
            key_fingerprint: [0u8; 32],
        }
    }
}

/// Computes a length-delimited SHA-256 fingerprint binding cached bearer tokens
/// to the exact `ClmsServiceKey` identity and key material.
pub(crate) fn service_key_fingerprint(key: &ClmsServiceKey) -> [u8; 32] {
    let mut ctx = digest::Context::new(&SHA256);
    for field in [
        key.client_id().as_bytes(),
        key.user_id().as_bytes(),
        key.token_uri().as_bytes(),
        key.private_key_pem().as_bytes(),
    ] {
        ctx.update(&(field.len() as u64).to_be_bytes());
        ctx.update(field);
    }
    let digest_val = ctx.finish();
    let mut out = [0u8; 32];
    let bytes = digest_val.as_ref();
    if bytes.len() == out.len() {
        out.copy_from_slice(bytes);
    }
    out
}

fn fingerprints_equal(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Validates that an RSA private key PEM (PKCS#8 or PKCS#1) decodes cleanly
/// and is accepted by `ring::signature::RsaKeyPair::from_pkcs8`.
pub(crate) fn validate_rsa_private_key_pem(pem: &str) -> Result<(), EgmsError> {
    let der = decode_rsa_pkcs8_der(pem)?;
    RsaKeyPair::from_pkcs8(&der).map_err(|_| {
        EgmsError::InvalidCredential("unsupported or invalid RSA private key".into())
    })?;
    Ok(())
}

/// Validates that a CLMS `token_uri` targets `https://land.copernicus.eu/@@oauth2-token`
/// (or a loopback HTTP `/@@oauth2-token` endpoint solely when `allow_loopback_http` is `true`).
pub fn validate_token_uri(raw: &str, allow_loopback_http: bool) -> Result<Url, EgmsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EgmsError::InvalidCredential(
            "token_uri must not be empty".into(),
        ));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|err| EgmsError::InvalidCredential(format!("malformed token_uri: {err}")))?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EgmsError::SecurityViolation(
            "token_uri must not contain embedded credentials".into(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(EgmsError::InvalidCredential(
            "token_uri must not contain query parameters or fragments".into(),
        ));
    }

    let path_ok = parsed.path() == CLMS_TOKEN_PATH;
    if !path_ok {
        return Err(EgmsError::InvalidCredential(format!(
            "token_uri path must be '{CLMS_TOKEN_PATH}'"
        )));
    }

    if allow_loopback_http && is_loopback_host(parsed.host()) {
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(EgmsError::SecurityViolation(format!(
                "disallowed token_uri scheme '{}'",
                parsed.scheme()
            )));
        }
        return Ok(parsed);
    }

    if parsed.scheme() != "https" {
        return Err(EgmsError::SecurityViolation(format!(
            "token_uri must use https, got '{}'",
            parsed.scheme()
        )));
    }

    let host = parsed
        .host_str()
        .map(|h| {
            h.trim_matches(|c| c == '[' || c == ']')
                .trim_end_matches('.')
                .to_ascii_lowercase()
        })
        .unwrap_or_default();

    if host != CLMS_HOST {
        return Err(EgmsError::SecurityViolation(format!(
            "token_uri host '{host}' is not allowed; expected '{CLMS_HOST}'"
        )));
    }

    Ok(parsed)
}

/// Decodes a PKCS#8 or PKCS#1 RSA private key PEM into PKCS#8 DER bytes.
fn decode_rsa_pkcs8_der(pem: &str) -> Result<Zeroizing<Vec<u8>>, EgmsError> {
    let trimmed = pem.trim();
    if trimmed.is_empty() {
        return Err(EgmsError::AuthSigning("private key PEM is empty".into()));
    }

    let mut active_label: Option<&'static str> = None;
    let mut b64_body = Zeroizing::new(String::new());
    let mut finished = false;

    for raw_line in trimmed.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if active_label.is_none() {
            if let Some(label) = line
                .strip_prefix(PEM_BEGIN_PREFIX)
                .and_then(|rest| rest.strip_suffix(PEM_SUFFIX))
            {
                active_label = match label {
                    PEM_PKCS8_LABEL => Some(PEM_PKCS8_LABEL),
                    PEM_PKCS1_LABEL => Some(PEM_PKCS1_LABEL),
                    other => {
                        return Err(EgmsError::AuthSigning(format!(
                            "unsupported PEM key label '{other}'"
                        )));
                    }
                };
                continue;
            }
            return Err(EgmsError::AuthSigning(
                "private key PEM is missing a valid header".into(),
            ));
        }

        if let Some(end_label) = line
            .strip_prefix(PEM_END_PREFIX)
            .and_then(|rest| rest.strip_suffix(PEM_SUFFIX))
        {
            if active_label != Some(end_label) {
                return Err(EgmsError::AuthSigning(
                    "PEM footer does not match header".into(),
                ));
            }
            finished = true;
            break;
        }

        if line.chars().any(char::is_control) {
            return Err(EgmsError::AuthSigning(
                "private key PEM contains disallowed control characters".into(),
            ));
        }
        b64_body.push_str(line);
    }

    let label = match (active_label, finished) {
        (Some(lbl), true) => lbl,
        _ => {
            return Err(EgmsError::AuthSigning(
                "private key PEM is missing a valid footer".into(),
            ));
        }
    };

    if b64_body.is_empty() {
        return Err(EgmsError::AuthSigning(
            "private key PEM body is empty".into(),
        ));
    }

    let decoded =
        Zeroizing::new(BASE64_STANDARD.decode(b64_body.as_bytes()).map_err(|_| {
            EgmsError::AuthSigning("private key PEM body is invalid base64".into())
        })?);

    if label == PEM_PKCS8_LABEL {
        Ok(decoded)
    } else {
        Ok(wrap_pkcs1_in_pkcs8_der(&decoded))
    }
}

/// Wraps a raw PKCS#1 `RSAPrivateKey` DER blob in an ASN.1 PKCS#8 `PrivateKeyInfo` envelope.
fn wrap_pkcs1_in_pkcs8_der(pkcs1_der: &[u8]) -> Zeroizing<Vec<u8>> {
    // Version INTEGER 0
    let version = [0x02u8, 0x01, 0x00];
    let mut octet_string = Zeroizing::new(Vec::with_capacity(pkcs1_der.len() + 5));
    push_der_tlv(&mut octet_string, 0x04, pkcs1_der);

    let inner_len = version.len() + RSA_ENCRYPTION_ALG_ID.len() + octet_string.len();
    let mut seq = Zeroizing::new(Vec::with_capacity(inner_len + 5));
    seq.push(0x30);
    push_der_length(&mut seq, inner_len);
    seq.extend_from_slice(&version);
    seq.extend_from_slice(RSA_ENCRYPTION_ALG_ID);
    seq.extend_from_slice(&octet_string);
    seq
}

fn push_der_tlv(out: &mut Vec<u8>, tag: u8, payload: &[u8]) {
    out.push(tag);
    push_der_length(out, payload.len());
    out.extend_from_slice(payload);
}

fn push_der_length(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        let bytes = (len as u64).to_be_bytes();
        let first_nz = bytes.iter().position(|&b| b != 0).unwrap_or(7);
        let slice = &bytes[first_nz..];
        out.push(0x80 | (slice.len() as u8));
        out.extend_from_slice(slice);
    }
}

/// Signs an RS256 (`RSA_PKCS1_SHA256`) JWT assertion for the CLMS OAuth 2.0
/// token endpoint.
pub fn sign_rs256_jwt_assertion(
    key: &ClmsServiceKey,
    now_epoch_secs: u64,
    ttl_secs: u64,
) -> Result<Zeroizing<String>, EgmsError> {
    if ttl_secs == 0 || ttl_secs > MAX_JWT_TTL_SECONDS {
        return Err(EgmsError::AuthSigning(format!(
            "JWT TTL must be in 1..={MAX_JWT_TTL_SECONDS} seconds, got {ttl_secs}"
        )));
    }

    let der = decode_rsa_pkcs8_der(key.private_key_pem())?;
    let rsa_key = RsaKeyPair::from_pkcs8(&der)
        .map_err(|_| EgmsError::AuthSigning("unsupported or invalid RSA PKCS#8 key".into()))?;

    let header_json = serde_json::to_vec(&JwtHeader {
        alg: "RS256",
        typ: "JWT",
    })
    .map_err(|_| EgmsError::AuthSigning("failed to serialize JWT header".into()))?;

    let claims_json = serde_json::to_vec(&JwtClaims {
        iss: key.client_id(),
        sub: key.user_id(),
        aud: key.token_uri(),
        iat: now_epoch_secs,
        exp: now_epoch_secs.saturating_add(ttl_secs),
    })
    .map_err(|_| EgmsError::AuthSigning("failed to serialize JWT claims".into()))?;

    let header_b64 = URL_SAFE_NO_PAD.encode(&header_json);
    let claims_b64 = URL_SAFE_NO_PAD.encode(&claims_json);

    let mut signing_input = Zeroizing::new(String::with_capacity(
        header_b64.len() + 1 + claims_b64.len(),
    ));
    signing_input.push_str(&header_b64);
    signing_input.push('.');
    signing_input.push_str(&claims_b64);

    let mut sig = Zeroizing::new(vec![0u8; rsa_key.public().modulus_len()]);
    let rng = SystemRandom::new();
    rsa_key
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|_| EgmsError::AuthSigning("RSA signing operation failed".into()))?;

    let sig_b64 = URL_SAFE_NO_PAD.encode(&*sig);

    let mut jwt = Zeroizing::new(String::with_capacity(
        signing_input.len() + 1 + sig_b64.len(),
    ));
    jwt.push_str(&signing_input);
    jwt.push('.');
    jwt.push_str(&sig_b64);
    Ok(jwt)
}

/// Manages CLMS OAuth 2.0 JWT exchange and in-process bearer token caching.
pub struct ClmsTokenManager {
    security: SecurityConfig,
    max_response_bytes: usize,
    cached: Mutex<Option<CachedBearerToken>>,
}

impl fmt::Debug for ClmsTokenManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClmsTokenManager")
            .field("security", &self.security)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("has_cached_token", &"[REDACTED]")
            .finish()
    }
}

impl ClmsTokenManager {
    pub fn new(security: SecurityConfig) -> Self {
        let max_response_bytes = security.max_response_bytes.min(MAX_TOKEN_RESPONSE_BYTES);
        Self {
            security,
            max_response_bytes,
            cached: Mutex::new(None),
        }
    }

    /// Returns a valid bearer token, using the cache when outside the 60-second
    /// expiry safety margin or performing a fresh RS256 token exchange otherwise.
    pub fn bearer_token(&self, key: &ClmsServiceKey) -> Result<Zeroizing<String>, EgmsError> {
        self.bearer_token_at(key, current_epoch_secs()?)
    }

    /// Deterministic clock entry point for testing expiry and refresh behavior.
    pub fn bearer_token_at(
        &self,
        key: &ClmsServiceKey,
        now_epoch_secs: u64,
    ) -> Result<Zeroizing<String>, EgmsError> {
        let key_fp = service_key_fingerprint(key);
        {
            let guard = self
                .cached
                .lock()
                .map_err(|_| EgmsError::AuthSigning("token cache lock poisoned".into()))?;
            if let Some(entry) = guard.as_ref() {
                if entry.is_valid_at(now_epoch_secs)
                    && fingerprints_equal(&entry.key_fingerprint, &key_fp)
                {
                    return Ok(Zeroizing::new((*entry.access_token).clone()));
                }
            }
        }

        let fresh = self.exchange_jwt_for_token(key, key_fp, now_epoch_secs)?;
        let token_copy = Zeroizing::new((*fresh.access_token).clone());

        let mut guard = self
            .cached
            .lock()
            .map_err(|_| EgmsError::AuthSigning("token cache lock poisoned".into()))?;
        *guard = Some(fresh);
        Ok(token_copy)
    }

    /// Clears any cached bearer token from memory.
    pub fn clear_cache(&self) -> Result<(), EgmsError> {
        let mut guard = self
            .cached
            .lock()
            .map_err(|_| EgmsError::AuthSigning("token cache lock poisoned".into()))?;
        *guard = None;
        Ok(())
    }

    /// Registers the currently cached bearer token (if any) into `scrubber`.
    pub(crate) fn register_cached_secret(&self, scrubber: &mut SecretScrubber) {
        if let Ok(guard) = self.cached.lock() {
            if let Some(entry) = guard.as_ref() {
                scrubber.add_secret(entry.access_token.as_str());
            }
        }
    }

    fn exchange_jwt_for_token(
        &self,
        key: &ClmsServiceKey,
        key_fingerprint: [u8; 32],
        now_epoch_secs: u64,
    ) -> Result<CachedBearerToken, EgmsError> {
        let token_url = validate_token_uri(key.token_uri(), self.security.allow_loopback_http)?;
        let allow_unresolved_for_proxy = allow_unresolved_local_dns_for_proxy(&self.security);
        let allowed_hosts =
            if self.security.allow_loopback_http && is_loopback_host(token_url.host()) {
                vec![token_url
                    .host_str()
                    .map(|h| {
                        h.trim_matches(|c| c == '[' || c == ']')
                            .trim_end_matches('.')
                            .to_ascii_lowercase()
                    })
                    .unwrap_or_default()]
            } else {
                vec![CLMS_HOST.to_owned()]
            };

        let mut scrubber = SecretScrubber::new();
        scrubber.add_secret(key.private_key_pem());

        let validated = security::validate_url_with_policy_and_addrs(
            token_url.as_str(),
            self.security.allow_loopback_http,
            &allowed_hosts,
            self.security.resolve_dns,
            allow_unresolved_for_proxy,
        )
        .map_err(|err| scrub_egms_error(EgmsError::from_catalog_security(err), &scrubber))?;

        let assertion = sign_rs256_jwt_assertion(key, now_epoch_secs, MAX_JWT_TTL_SECONDS)?;
        scrubber.add_secret(assertion.as_str());

        let mut form_body = Zeroizing::new(
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("grant_type", JWT_BEARER_GRANT_TYPE)
                .append_pair("assertion", assertion.as_str())
                .finish(),
        );
        scrubber.add_secret(form_body.as_str());

        let client = build_pinned_hop_client(&self.security, &validated)
            .map_err(|err| scrub_egms_error(EgmsError::from_catalog_security(err), &scrubber))?;

        // Move the serialized form payload once without creating an un-zeroized clone.
        let body_once = std::mem::take(&mut *form_body);

        // Explicitly omit any Authorization header on CLMS token exchange requests.
        let response = client
            .post(validated.url.clone())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .body(body_once)
            .send()
            .map_err(|err| EgmsError::TokenExchange {
                status: 0,
                message: scrubber.scrub(&err.to_string()),
            })?;

        let status = response.status();
        let status_code = status.as_u16();

        // Refuse all redirects on /@@oauth2-token so signed JWT assertions are never
        // forwarded to alternate paths or origins.
        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            return Err(EgmsError::SecurityViolation(format!(
                "redirect (HTTP {status_code}) refused during CLMS token exchange"
            )));
        }

        let bytes = Zeroizing::new(
            read_bounded_bytes(response, self.max_response_bytes).map_err(|err| {
                scrub_egms_error(EgmsError::from_catalog_security(err), &scrubber)
            })?,
        );

        if !status.is_success() {
            let reason = status.canonical_reason().unwrap_or("token exchange failed");
            return Err(EgmsError::TokenExchange {
                status: status_code,
                message: scrubber.scrub(reason),
            });
        }

        let mut parsed: RawTokenResponse = serde_json::from_slice(&bytes).map_err(|_| {
            EgmsError::DecodeError("invalid CLMS token exchange JSON response".into())
        })?;
        let token_type = parsed.token_type.trim().to_owned();
        if !token_type.eq_ignore_ascii_case("Bearer") {
            return Err(EgmsError::DecodeError(
                "unexpected CLMS token_type; expected Bearer".into(),
            ));
        }
        let access_token = Zeroizing::new(std::mem::take(&mut parsed.access_token.0));
        if access_token.trim().is_empty() {
            return Err(EgmsError::DecodeError(
                "CLMS token exchange response contained an empty access_token".into(),
            ));
        }
        scrubber.add_secret(access_token.as_str());

        let effective_ttl = parsed
            .expires_in
            .saturating_sub(TOKEN_EXPIRY_SAFETY_MARGIN_SECONDS);
        let expires_at_epoch_secs = if parsed.expires_in > TOKEN_EXPIRY_SAFETY_MARGIN_SECONDS {
            now_epoch_secs.saturating_add(effective_ttl)
        } else {
            // Do not reuse tokens whose lifetime is inside the safety margin.
            now_epoch_secs
        };

        Ok(CachedBearerToken {
            access_token,
            expires_at_epoch_secs,
            token_type,
            key_fingerprint,
        })
    }
}

fn current_epoch_secs() -> Result<u64, EgmsError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| EgmsError::AuthSigning("system clock precedes Unix epoch".into()))
}

pub(crate) fn scrub_egms_error(err: EgmsError, scrubber: &SecretScrubber) -> EgmsError {
    match err {
        EgmsError::InvalidCredential(msg) => EgmsError::InvalidCredential(scrubber.scrub(&msg)),
        EgmsError::AuthSigning(msg) => EgmsError::AuthSigning(scrubber.scrub(&msg)),
        EgmsError::TokenExchange { status, message } => EgmsError::TokenExchange {
            status,
            message: scrubber.scrub(&message),
        },
        EgmsError::InvalidQuery(msg) => EgmsError::InvalidQuery(scrubber.scrub(&msg)),
        EgmsError::SecurityViolation(msg) => EgmsError::SecurityViolation(scrubber.scrub(&msg)),
        EgmsError::HttpStatus { status, message } => EgmsError::HttpStatus {
            status,
            message: scrubber.scrub(&message),
        },
        EgmsError::DecodeError(msg) => EgmsError::DecodeError(scrubber.scrub(&msg)),
        other => other,
    }
}
