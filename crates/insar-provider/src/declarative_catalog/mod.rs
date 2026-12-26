//! Declarative STAC API v1 and HTTP JSON Catalog Plugin Engine (`eostage.catalog-plugin.v1`).
//!
//! Enables community-extensible Earth Observation and geophysical data catalogs
//! to be registered via validated JSON manifests with strict SSRF hardening,
//! mandatory bbox-first remote queries, and exact local polygon intersection.

pub mod builtin_plugins;
pub mod engine;
pub mod manifest;
pub mod security;
pub mod spatial;

pub use builtin_plugins::builtin_catalog_manifests;
pub use engine::{
    CatalogPluginRegistry, DeclarativeCatalogAsset, DeclarativeCatalogEngine,
    DeclarativeCatalogItem, DeclarativeCatalogQuery, DeclarativeCatalogSearchResult,
};
pub use manifest::{
    extract_json_value, AuthSpec, CatalogProtocol, DeclarativeCatalogManifest, EndpointSpec,
    HttpMethod, PaginationSpec, PaginationStyle, QueryPolicy, ResultMapping,
    ALLOWED_TEMPLATE_PLACEHOLDERS, DECLARATIVE_CATALOG_SCHEMA_VERSION,
};
pub use security::{
    SecurityConfig, MAX_CATALOG_RESPONSE_BYTES, MAX_MANIFEST_BYTES, MAX_REDIRECT_HOPS,
};
pub use spatial::{
    compute_remote_bboxes, compute_remote_bboxes_from_bbox, local_polygon_intersects_item,
    AoiPolygon, Bbox, IntersectionResult,
};

#[derive(Debug, thiserror::Error)]
pub enum DeclarativeCatalogError {
    #[error("invalid catalog plugin manifest: {0}")]
    InvalidManifest(String),

    #[error("security violation: {0}")]
    SecurityViolation(String),

    #[error("symlink rejected: {0}")]
    SymlinkRejected(String),

    #[error("duplicate catalog plugin id: {0}")]
    DuplicatePluginId(String),

    #[error("remote catalog returned HTTP {status}: {message}")]
    HttpStatus { status: u16, message: String },

    #[error("remote catalog response exceeded limit of {limit_bytes} bytes")]
    ResponseTooLarge {
        limit_bytes: usize,
        actual_bytes: Option<usize>,
    },

    #[error("failed to decode catalog payload: {0}")]
    DecodeError(String),

    #[error("invalid catalog query: {0}")]
    InvalidQuery(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
