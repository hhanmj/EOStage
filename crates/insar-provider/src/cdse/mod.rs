pub mod archive_filename;
pub mod backend;
pub mod catalog_client;
pub mod loopback_client;
pub(crate) mod odata_http;
pub mod odata_mapper;
pub mod odata_types;
pub mod query;

pub use backend::{
    parse_stac_item_assets, CdseBackendCapabilities, CdseBackendKind, CdseCatalogBackend,
    ODataCdseBackend, StacAsset, StacCdseBackend, StacCql2Filter, StacEoBand, StacFilterLang,
    StacItem, StacLink, StacParsedAsset, StacParsedAssetKind, StacSearchRequest,
    StacSearchResponse, CDSE_STAC_MAX_PAGE_SIZE, CDSE_STAC_SEARCH_ENDPOINT,
};
