//! Pure-Rust clean-room client for the Copernicus Land Monitoring Service (CLMS)
//! European Ground Motion Service (EGMS) official Archive API.
//!
//! Includes:
//! - CLMS API 2.0 RS256 JWT assertion signing and bearer token exchange (`auth`)
//! - AOI bbox-first subdivision for the 3-degree spatial cap and local exact
//!   polygon intersection (`spatial`)
//! - Host-pinned Archive API client with redirect credential stripping (`client`)
//! - Opt-in, zero-auth community preview mirror URL/probe helper (`parquet_mirror`)

pub mod auth;
pub mod client;
pub mod models;
pub mod parquet_mirror;
pub mod spatial;

#[cfg(test)]
mod tests;

use std::time::Duration;

use insar_core::ProxyPolicy;

use crate::declarative_catalog::security::{SecurityConfig, MAX_CATALOG_RESPONSE_BYTES};
use crate::declarative_catalog::DeclarativeCatalogError;

pub use auth::{
    sign_rs256_jwt_assertion, validate_token_uri, ClmsTokenManager, JWT_BEARER_GRANT_TYPE,
    MAX_JWT_TTL_SECONDS, TOKEN_EXPIRY_SAFETY_MARGIN_SECONDS,
};
pub use client::{
    resolve_archive_download_url, validate_safe_token, EgmsClient, EGMS_ARCHIVE_API_BASE_URL,
};
pub use models::{
    ClmsServiceKey, EgmsArchiveMetadata, EgmsDirection, EgmsLevel, EgmsOrthoComponent, EgmsRelease,
    EgmsSearchRequest, EgmsSearchResponse, EgmsSwath, EgmsTileHit,
};
pub use parquet_mirror::{
    CommunityMirrorClient, CommunityMirrorConfig, CommunityMirrorProbeResult,
    COMMUNITY_MIRROR_PROVENANCE, SOURCE_COOP_BASE_PATH, SOURCE_COOP_BASE_URL, SOURCE_COOP_HOST,
};
pub use spatial::{
    filter_hit_by_aoi, plan_egms_query_bboxes, validate_bbox, DEFAULT_MAX_QUERY_TILES,
    EGMS_MAX_SINGLE_QUERY_DEGREES, EGMS_SUBDIVISION_TILE_DEGREES,
};

pub const CLMS_HOST: &str = "land.copernicus.eu";
pub const EGMS_API_HOST: &str = "egms.land.copernicus.eu";
pub const CLMS_OAUTH_TOKEN_URL: &str = "https://land.copernicus.eu/@@oauth2-token";
pub const DEFAULT_MAX_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;
pub const EGMS_ATTRIBUTION: &str =
    "Generated using European Union's Copernicus Land Monitoring Service information: European Ground Motion Service (EGMS)";
pub const OFFICIAL_EGMS_PROVENANCE: &str =
    "Official Copernicus CLMS EGMS API (2020-2025, L2a/L2b/L3)";

#[derive(Debug, Clone)]
pub struct EgmsClientConfig {
    pub archive_base_url: String,
    /// Strictly for localhost/127.0.0.1/::1 offline tests. Must stay `false` in production.
    pub allow_loopback_http: bool,
    /// Explicit opt-in gate for the zero-auth community preview mirror. Defaults to `false`.
    pub allow_community_preview_mirror: bool,
    /// Maximum subdivided bbox tiles allowed for a single AOI search request.
    pub max_query_tiles: usize,
    /// Maximum response size for JSON metadata and search responses.
    pub max_response_bytes: usize,
    /// Maximum response size for binary ZIP downloads.
    pub max_download_bytes: usize,
    pub timeout: Duration,
    pub proxy_policy: ProxyPolicy,
    /// When `true`, resolves DNS and rejects non-public IPs.
    pub resolve_dns: bool,
    /// Allowed target hosts for official EGMS Archive API requests.
    pub allowed_hosts: Vec<String>,
}

impl Default for EgmsClientConfig {
    fn default() -> Self {
        Self {
            archive_base_url: EGMS_ARCHIVE_API_BASE_URL.to_owned(),
            allow_loopback_http: false,
            allow_community_preview_mirror: false,
            max_query_tiles: DEFAULT_MAX_QUERY_TILES,
            max_response_bytes: MAX_CATALOG_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
            timeout: Duration::from_secs(30),
            proxy_policy: ProxyPolicy::System,
            resolve_dns: true,
            allowed_hosts: vec![EGMS_API_HOST.to_owned()],
        }
    }
}

impl EgmsClientConfig {
    pub fn security_config(&self) -> SecurityConfig {
        SecurityConfig {
            allow_loopback_http: self.allow_loopback_http,
            max_response_bytes: self.max_response_bytes,
            timeout: self.timeout,
            proxy_policy: self.proxy_policy,
            resolve_dns: self.resolve_dns,
        }
    }

    pub fn community_mirror_config(&self) -> CommunityMirrorConfig {
        CommunityMirrorConfig {
            enabled: self.allow_community_preview_mirror,
            base_url: SOURCE_COOP_BASE_URL.to_owned(),
            allow_loopback_http: self.allow_loopback_http,
            timeout: self.timeout,
            proxy_policy: self.proxy_policy,
            resolve_dns: self.resolve_dns,
            ..CommunityMirrorConfig::default()
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EgmsError {
    #[error("invalid CLMS service key: {0}")]
    InvalidCredential(String),

    #[error("failed to sign CLMS JWT assertion: {0}")]
    AuthSigning(String),

    #[error("CLMS token exchange returned HTTP {status}: {message}")]
    TokenExchange { status: u16, message: String },

    #[error("invalid EGMS query: {0}")]
    InvalidQuery(String),

    #[error(
        "AOI requires {required_tiles} EGMS query tiles, exceeding the configured limit of {max_tiles}"
    )]
    TileBudgetExceeded {
        required_tiles: usize,
        max_tiles: usize,
    },

    #[error("security violation: {0}")]
    SecurityViolation(String),

    #[error("community preview mirror is disabled; opt in explicitly to access mirror endpoints")]
    MirrorDisabled,

    #[error("EGMS API returned HTTP {status}: {message}")]
    HttpStatus { status: u16, message: String },

    #[error("EGMS response exceeded limit of {limit_bytes} bytes")]
    ResponseTooLarge {
        limit_bytes: usize,
        actual_bytes: Option<usize>,
    },

    #[error("failed to decode EGMS payload: {0}")]
    DecodeError(String),

    #[error(transparent)]
    Catalog(#[from] DeclarativeCatalogError),
}

impl EgmsError {
    pub(crate) fn from_catalog_security(err: DeclarativeCatalogError) -> Self {
        match err {
            DeclarativeCatalogError::SecurityViolation(msg) => Self::SecurityViolation(msg),
            DeclarativeCatalogError::ResponseTooLarge {
                limit_bytes,
                actual_bytes,
            } => Self::ResponseTooLarge {
                limit_bytes,
                actual_bytes,
            },
            DeclarativeCatalogError::DecodeError(msg) => Self::DecodeError(msg),
            DeclarativeCatalogError::InvalidQuery(msg) => Self::InvalidQuery(msg),
            other => Self::Catalog(other),
        }
    }
}
