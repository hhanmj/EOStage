use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat};
use geo::{LineString, MultiPolygon, Polygon};
use insar_core::{
    CatalogCollectionDescriptor, CatalogSearchQuery, CatalogSearchResponse, CatalogSearchStats,
    ContractError, ProviderNetworkPolicy, ProviderProduct, ProviderResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use url::Url;

use crate::asf::catalog_client::CatalogSearchProviderProgress;
use crate::catalog::sentinel2_filters::decode_sentinel2_spacecraft;
use crate::catalog::spatial::authoritative_catalogue_geometry;

use super::catalog_client::{CdseODataCatalogClient, MAX_PRODUCTION_TIMEOUT};
use super::query::{decode_sentinel3_spacecraft, CDSE_SENTINEL2_MAX_PAGE_SIZE};

/// Production CDSE STAC search endpoint reserved for staged rollout.
pub const CDSE_STAC_SEARCH_ENDPOINT: &str = "https://stac.dataspace.copernicus.eu/v1/search";

/// Maximum page size accepted by the CDSE STAC search contract.
pub const CDSE_STAC_MAX_PAGE_SIZE: u64 = 1000;

/// Maximum byte length accepted for a STAC pagination token.
pub const CDSE_STAC_MAX_PAGE_TOKEN_BYTES: usize = 4096;

/// Active CDSE catalogue transport backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CdseBackendKind {
    OData,
    Stac,
}

impl CdseBackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OData => "odata",
            Self::Stac => "stac",
        }
    }
}

/// Capability matrix advertised by a CDSE catalogue backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdseBackendCapabilities {
    pub backend: CdseBackendKind,
    pub supports_polygon_intersects: bool,
    pub supports_cql2_filter: bool,
    pub supports_single_band_cog_assets: bool,
    pub supports_thumbnail_assets: bool,
    pub supports_streaming_pages: bool,
    pub max_page_size: u64,
}

/// Object-safe abstraction over CDSE catalogue search backends.
///
/// Upper layers interact with this trait so CDSE can transition from the
/// default OData backend to the STAC v1 backend without refactoring callers.
pub trait CdseCatalogBackend: Send + Sync {
    fn kind(&self) -> CdseBackendKind;

    fn capabilities(&self) -> CdseBackendCapabilities;

    fn network_policy(&self) -> ProviderNetworkPolicy;

    fn search_all(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<CatalogSearchResponse>;

    fn search_streaming(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &(dyn Fn() -> bool + Sync),
        sink: &mut dyn FnMut(&[ProviderProduct]) -> ProviderResult<()>,
        progress: &(dyn Fn(CatalogSearchProviderProgress) + Sync),
    ) -> ProviderResult<(CatalogCollectionDescriptor, CatalogSearchStats)>;
}

/// Lossless adapter wrapping the production `CdseODataCatalogClient`.
pub struct ODataCdseBackend {
    client: CdseODataCatalogClient,
}

impl ODataCdseBackend {
    pub fn new(timeout: Duration) -> ProviderResult<Self> {
        Ok(Self {
            client: CdseODataCatalogClient::new(timeout)?,
        })
    }

    pub fn with_network_policy(
        timeout: Duration,
        network_policy: ProviderNetworkPolicy,
    ) -> ProviderResult<Self> {
        Ok(Self {
            client: CdseODataCatalogClient::with_network_policy(timeout, network_policy)?,
        })
    }

    pub const fn from_client(client: CdseODataCatalogClient) -> Self {
        Self { client }
    }

    pub const fn inner(&self) -> &CdseODataCatalogClient {
        &self.client
    }

    pub fn into_inner(self) -> CdseODataCatalogClient {
        self.client
    }
}

impl From<CdseODataCatalogClient> for ODataCdseBackend {
    fn from(client: CdseODataCatalogClient) -> Self {
        Self::from_client(client)
    }
}

impl CdseCatalogBackend for ODataCdseBackend {
    fn kind(&self) -> CdseBackendKind {
        CdseBackendKind::OData
    }

    fn capabilities(&self) -> CdseBackendCapabilities {
        CdseBackendCapabilities {
            backend: CdseBackendKind::OData,
            supports_polygon_intersects: true,
            supports_cql2_filter: false,
            supports_single_band_cog_assets: false,
            supports_thumbnail_assets: true,
            supports_streaming_pages: true,
            max_page_size: CDSE_SENTINEL2_MAX_PAGE_SIZE,
        }
    }

    fn network_policy(&self) -> ProviderNetworkPolicy {
        self.client.network_policy()
    }

    fn search_all(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<CatalogSearchResponse> {
        self.client.search_all(query, cancelled)
    }

    fn search_streaming(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &(dyn Fn() -> bool + Sync),
        sink: &mut dyn FnMut(&[ProviderProduct]) -> ProviderResult<()>,
        progress: &(dyn Fn(CatalogSearchProviderProgress) + Sync),
    ) -> ProviderResult<(CatalogCollectionDescriptor, CatalogSearchStats)> {
        self.client
            .search_streaming(query, cancelled, &mut |batch| sink(batch), &|update| {
                progress(update)
            })
    }
}

/// Supported STAC API Filter Extension query languages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StacFilterLang {
    #[serde(rename = "cql2-json")]
    Cql2Json,
    #[serde(rename = "cql2-text")]
    Cql2Text,
}

impl StacFilterLang {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cql2Json => "cql2-json",
            Self::Cql2Text => "cql2-text",
        }
    }
}

/// Structured CQL2 filter payload for STAC `POST /v1/search`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StacCql2Filter {
    pub lang: StacFilterLang,
    pub expression: Value,
}

impl StacCql2Filter {
    pub fn cql2_json(expression: Value) -> Self {
        Self {
            lang: StacFilterLang::Cql2Json,
            expression,
        }
    }

    /// Build a conjunctive CQL2-JSON filter from common Sentinel-2 query facets.
    pub fn from_sentinel2_facets(
        product_types: &[String],
        cloud_cover_lte: Option<f64>,
    ) -> Option<Self> {
        Self::from_query_facets(product_types, &[], cloud_cover_lte)
    }

    /// Build a conjunctive CQL2-JSON filter from canonical CDSE query facets.
    pub fn from_query_facets(
        product_types: &[String],
        spacecraft: &[String],
        cloud_cover_lte: Option<f64>,
    ) -> Option<Self> {
        let mut predicates = Vec::new();
        if product_types.len() == 1 {
            predicates.push(json!({
                "op": "=",
                "args": [
                    { "property": "product:type" },
                    product_types[0]
                ]
            }));
        } else if product_types.len() > 1 {
            predicates.push(json!({
                "op": "in",
                "args": [
                    { "property": "product:type" },
                    product_types
                ]
            }));
        }
        if spacecraft.len() == 1 {
            predicates.push(json!({
                "op": "=",
                "args": [
                    { "property": "platform" },
                    spacecraft[0]
                ]
            }));
        } else if spacecraft.len() > 1 {
            predicates.push(json!({
                "op": "in",
                "args": [
                    { "property": "platform" },
                    spacecraft
                ]
            }));
        }
        if let Some(cloud_cover) = cloud_cover_lte {
            predicates.push(json!({
                "op": "<=",
                "args": [
                    { "property": "eo:cloud_cover" },
                    cloud_cover
                ]
            }));
        }
        match predicates.len() {
            0 => None,
            1 => predicates.pop().map(Self::cql2_json),
            _ => Some(Self::cql2_json(json!({
                "op": "and",
                "args": predicates
            }))),
        }
    }
}

/// Wire contract for `POST /v1/search` against the CDSE STAC endpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StacSearchRequest {
    pub collections: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intersects: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datetime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    #[serde(rename = "filter-lang", skip_serializing_if = "Option::is_none")]
    pub filter_lang: Option<StacFilterLang>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl StacSearchRequest {
    /// Translate a canonical `CatalogSearchQuery` into a STAC v1 search payload.
    pub fn from_catalog_query(query: &CatalogSearchQuery) -> ProviderResult<Self> {
        query.validate().map_err(|_| {
            stac_contract_error(
                "CDSE_STAC_QUERY_INVALID",
                "CDSE STAC 查询参数无效",
                "query_validation",
            )
        })?;
        validate_known_filter_keys(&query.filters)?;

        let collection = map_cdse_stac_collection(&query.native_collection_id)?;
        let intersects = match query.aoi_geojson.as_ref() {
            Some(aoi) => Some(normalize_stac_intersects_geometry(aoi)?),
            None => None,
        };
        let parsed_bbox = extract_bbox_filter(&query.filters)?;
        let bbox = if intersects.is_none() {
            parsed_bbox
        } else {
            None
        };
        let datetime = extract_datetime_interval(&query.filters)?;
        let limit = query
            .result_limit
            .map(|value| value.clamp(1, CDSE_STAC_MAX_PAGE_SIZE));

        let product_types = extract_product_types(&query.filters)?;
        let spacecraft = extract_spacecraft(collection, &query.filters)?;
        let cloud_cover_lte = extract_cloud_cover_lte(&query.filters)?;
        let cql2 = StacCql2Filter::from_query_facets(&product_types, &spacecraft, cloud_cover_lte);
        let (filter_lang, filter) = match cql2 {
            Some(cql2) => (Some(cql2.lang), Some(cql2.expression)),
            None => (None, None),
        };

        Ok(Self {
            collections: vec![collection.to_owned()],
            bbox,
            intersects,
            datetime,
            limit,
            filter_lang,
            filter,
            token: query.cursor.clone(),
        })
    }
}

/// Link object in a STAC ItemCollection response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StacLink {
    pub rel: String,
    pub href: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Map<String, Value>>,
}

/// Electro-optical band metadata attached to a STAC asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StacEoBand {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub common_name: Option<String>,
}

/// Raw STAC asset entry on a STAC Feature/Item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StacAsset {
    pub href: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(rename = "eo:bands", skip_serializing_if = "Option::is_none")]
    pub eo_bands: Option<Vec<StacEoBand>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gsd: Option<f64>,
}

/// Raw STAC Item (GeoJSON Feature) returned by `/v1/search`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StacItem {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometry: Option<Value>,
    #[serde(default)]
    pub properties: Map<String, Value>,
    #[serde(default)]
    pub assets: BTreeMap<String, StacAsset>,
}

/// Wire contract for a STAC `/v1/search` ItemCollection response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StacSearchResponse {
    #[serde(default)]
    pub features: Vec<StacItem>,
    #[serde(rename = "numberMatched", skip_serializing_if = "Option::is_none")]
    pub number_matched: Option<u64>,
    #[serde(rename = "numberReturned", skip_serializing_if = "Option::is_none")]
    pub number_returned: Option<u64>,
    #[serde(default)]
    pub links: Vec<StacLink>,
}

impl StacSearchResponse {
    /// Extract and strictly validate the next-page token from a `rel="next"`
    /// link against `base_endpoint` (defaults to `CDSE_STAC_SEARCH_ENDPOINT`).
    pub fn next_page_token(&self, base_endpoint: Option<&Url>) -> ProviderResult<Option<String>> {
        let base = match base_endpoint {
            Some(url) => url.clone(),
            None => Url::parse(CDSE_STAC_SEARCH_ENDPOINT).map_err(|_| {
                stac_contract_error(
                    "CDSE_STAC_ENDPOINT_INVALID",
                    "CDSE STAC 端点配置无效",
                    "endpoint",
                )
            })?,
        };
        if base.scheme() != "https"
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err(stac_contract_error(
                "CDSE_STAC_ENDPOINT_INVALID",
                "CDSE STAC 分页基准端点无效",
                "base_endpoint",
            ));
        }

        let next_links: Vec<&StacLink> = self
            .links
            .iter()
            .filter(|link| link.rel.eq_ignore_ascii_case("next"))
            .collect();
        if next_links.is_empty() {
            return Ok(None);
        }
        if next_links.len() > 1 {
            return Err(stac_contract_error(
                "CDSE_STAC_CURSOR_INVALID",
                "CDSE STAC 响应包含多个冲突的 next 分页链接",
                "multiple_next_links",
            ));
        }
        let next_link = next_links[0];
        let raw_href = next_link.href.trim();
        if raw_href.is_empty() || raw_href.chars().any(char::is_control) {
            return Err(stac_contract_error(
                "CDSE_STAC_CURSOR_INVALID",
                "CDSE STAC next 链接地址无效",
                "next_href_invalid",
            ));
        }
        let resolved = base.join(raw_href).map_err(|_| {
            stac_contract_error(
                "CDSE_STAC_CURSOR_INVALID",
                "CDSE STAC next 链接解析失败",
                "next_href_parse",
            )
        })?;
        if resolved.scheme() != "https"
            || !resolved.username().is_empty()
            || resolved.password().is_some()
            || resolved.origin() != base.origin()
        {
            return Err(stac_contract_error(
                "CDSE_STAC_CURSOR_INVALID",
                "CDSE STAC next 链接必须与检索端点同源且使用 HTTPS",
                "next_origin_mismatch",
            ));
        }

        let body_token = match next_link.body.as_ref().and_then(|body| body.get("token")) {
            None => None,
            Some(value) => {
                let Some(token) = value.as_str() else {
                    return Err(stac_contract_error(
                        "CDSE_STAC_CURSOR_INVALID",
                        "CDSE STAC next 分页 token 类型无效",
                        "token_type",
                    ));
                };
                Some(validate_page_token(token)?)
            }
        };

        let mut query_token: Option<String> = None;
        for (key, value) in resolved.query_pairs() {
            if key == "token" {
                let validated = validate_page_token(value.as_ref())?;
                if let Some(existing) = &query_token {
                    if existing != &validated {
                        return Err(stac_contract_error(
                            "CDSE_STAC_CURSOR_INVALID",
                            "CDSE STAC next 链接包含多个冲突的 token 参数",
                            "conflicting_query_tokens",
                        ));
                    }
                } else {
                    query_token = Some(validated);
                }
            }
        }

        match (body_token, query_token) {
            (Some(body), Some(query)) if body != query => Err(stac_contract_error(
                "CDSE_STAC_CURSOR_INVALID",
                "CDSE STAC next 链接的 body 与 query token 冲突",
                "conflicting_body_and_query_token",
            )),
            (Some(token), _) | (_, Some(token)) => Ok(Some(token)),
            (None, None) => Err(stac_contract_error(
                "CDSE_STAC_CURSOR_INVALID",
                "CDSE STAC next 链接缺少有效分页 token",
                "missing_next_token",
            )),
        }
    }
}

/// Normalized asset classification for CDSE STAC item assets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StacParsedAssetKind {
    Thumbnail,
    VisualRgbCog,
    SingleBandCog {
        band_name: String,
        common_name: Option<String>,
    },
    Archive,
    Metadata,
    Other,
}

/// Normalized asset descriptor parsed from a STAC item.
#[derive(Clone, Debug, PartialEq)]
pub struct StacParsedAsset {
    pub asset_key: String,
    pub kind: StacParsedAssetKind,
    pub href: String,
    pub media_type: Option<String>,
    pub gsd: Option<f64>,
    pub roles: Vec<String>,
}

/// Parse single-band COG, RGB visual, thumbnail, archive, and metadata assets
/// from a CDSE STAC item without making any network requests.
///
/// Assets with unsafe schemes (anything other than credential-free `https://`
/// or `s3://eodata/...`) or embedded credentials are dropped fail-closed.
pub fn parse_stac_item_assets(item: &StacItem) -> Vec<StacParsedAsset> {
    item.assets
        .iter()
        .filter_map(|(asset_key, asset)| {
            let href = asset.href.trim();
            if !is_safe_stac_asset_href(href) {
                return None;
            }
            let kind = classify_stac_asset(asset_key, asset);
            Some(StacParsedAsset {
                asset_key: asset_key.clone(),
                kind,
                href: href.to_owned(),
                media_type: asset.media_type.clone(),
                gsd: asset.gsd,
                roles: asset.roles.clone(),
            })
        })
        .collect()
}

/// Contract skeleton for the future CDSE STAC v1 catalogue backend.
///
/// Production search remains on `ODataCdseBackend` until the STAC rollout gate
/// is enabled; calling `search_all` or `search_streaming` validates the query
/// translation and returns a typed `CDSE_STAC_BACKEND_NOT_ENABLED` error.
#[derive(Clone, Debug)]
pub struct StacCdseBackend {
    endpoint: Url,
    timeout: Duration,
    network_policy: ProviderNetworkPolicy,
}

impl StacCdseBackend {
    pub fn new(timeout: Duration) -> ProviderResult<Self> {
        Self::with_network_policy(timeout, ProviderNetworkPolicy::default())
    }

    pub fn with_network_policy(
        timeout: Duration,
        network_policy: ProviderNetworkPolicy,
    ) -> ProviderResult<Self> {
        if timeout.is_zero() || timeout > MAX_PRODUCTION_TIMEOUT {
            return Err(stac_contract_error(
                "CDSE_STAC_TIMEOUT_INVALID",
                "CDSE STAC 超时配置无效",
                "timeout",
            ));
        }
        let endpoint = Url::parse(CDSE_STAC_SEARCH_ENDPOINT).map_err(|_| {
            stac_contract_error(
                "CDSE_STAC_ENDPOINT_INVALID",
                "CDSE STAC 端点配置无效",
                "endpoint",
            )
        })?;
        Ok(Self {
            endpoint,
            timeout,
            network_policy,
        })
    }

    pub fn endpoint(&self) -> &Url {
        &self.endpoint
    }

    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn build_search_request(
        &self,
        query: &CatalogSearchQuery,
    ) -> ProviderResult<StacSearchRequest> {
        StacSearchRequest::from_catalog_query(query)
    }
}

impl CdseCatalogBackend for StacCdseBackend {
    fn kind(&self) -> CdseBackendKind {
        CdseBackendKind::Stac
    }

    fn capabilities(&self) -> CdseBackendCapabilities {
        CdseBackendCapabilities {
            backend: CdseBackendKind::Stac,
            supports_polygon_intersects: true,
            supports_cql2_filter: true,
            supports_single_band_cog_assets: true,
            supports_thumbnail_assets: true,
            supports_streaming_pages: true,
            max_page_size: CDSE_STAC_MAX_PAGE_SIZE,
        }
    }

    fn network_policy(&self) -> ProviderNetworkPolicy {
        self.network_policy
    }

    fn search_all(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<CatalogSearchResponse> {
        if cancelled() {
            return Err(stac_contract_error(
                "CDSE_STAC_CANCELLED",
                "CDSE STAC 查询已取消",
                "before_request",
            ));
        }
        let _request = self.build_search_request(query)?;
        Err(stac_contract_error(
            "CDSE_STAC_BACKEND_NOT_ENABLED",
            "CDSE STAC 检索后端尚未启用，当前默认使用 OData 生产后端",
            "rollout_gated",
        ))
    }

    fn search_streaming(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &(dyn Fn() -> bool + Sync),
        _sink: &mut dyn FnMut(&[ProviderProduct]) -> ProviderResult<()>,
        _progress: &(dyn Fn(CatalogSearchProviderProgress) + Sync),
    ) -> ProviderResult<(CatalogCollectionDescriptor, CatalogSearchStats)> {
        if cancelled() {
            return Err(stac_contract_error(
                "CDSE_STAC_CANCELLED",
                "CDSE STAC 查询已取消",
                "before_request",
            ));
        }
        let _request = self.build_search_request(query)?;
        Err(stac_contract_error(
            "CDSE_STAC_BACKEND_NOT_ENABLED",
            "CDSE STAC 检索后端尚未启用，当前默认使用 OData 生产后端",
            "rollout_gated",
        ))
    }
}

fn validate_page_token(raw: &str) -> ProviderResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > CDSE_STAC_MAX_PAGE_TOKEN_BYTES
        || raw.chars().any(char::is_control)
    {
        return Err(stac_contract_error(
            "CDSE_STAC_CURSOR_INVALID",
            "CDSE STAC next 分页 token 格式或长度无效",
            "token_invalid",
        ));
    }
    Ok(trimmed.to_owned())
}

fn is_safe_stac_asset_href(href: &str) -> bool {
    if href.is_empty() || href.chars().any(char::is_control) {
        return false;
    }
    let Ok(url) = Url::parse(href) else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => url.host_str().is_some_and(|host| !host.is_empty()),
        "s3" => {
            url.host_str()
                .is_some_and(|bucket| bucket.eq_ignore_ascii_case("eodata"))
                && !url.path().is_empty()
                && url.path() != "/"
        }
        _ => false,
    }
}

fn classify_stac_asset(asset_key: &str, asset: &StacAsset) -> StacParsedAssetKind {
    let key_lower = asset_key.to_ascii_lowercase();
    let has_role = |target: &str| {
        asset
            .roles
            .iter()
            .any(|role| role.eq_ignore_ascii_case(target))
    };
    let is_cog_or_raster = asset.media_type.as_deref().is_some_and(|media| {
        let lower = media.to_ascii_lowercase();
        lower.contains("profile=cloud-optimized")
            || lower.contains("geotiff")
            || lower.contains("image/jp2")
    });

    // Prioritize visual COG/TCI assets before `overview` so downsampled visual
    // products (e.g. `TCI_60m` with roles `["visual", "overview"]`) are never
    // downgraded to Thumbnail.
    if has_role("visual") || key_lower == "visual" || key_lower.starts_with("tci") {
        return StacParsedAssetKind::VisualRgbCog;
    }
    // Prioritize single-band COG/JP2 rasters before `overview` so downsampled
    // single-band COGs with roles `["data", "overview"]` stay SingleBandCog.
    if is_cog_or_raster {
        if let Some(single_band) = classify_single_band_asset(asset_key, asset) {
            return single_band;
        }
    }
    if has_role("thumbnail") || has_role("overview") || key_lower.contains("thumbnail") {
        return StacParsedAssetKind::Thumbnail;
    }
    if has_role("metadata") || key_lower.contains("metadata") || key_lower.ends_with(".xml") {
        return StacParsedAssetKind::Metadata;
    }
    if key_lower == "product"
        || key_lower == "archive"
        || asset
            .media_type
            .as_deref()
            .is_some_and(|media| media.eq_ignore_ascii_case("application/zip"))
    {
        return StacParsedAssetKind::Archive;
    }
    if has_role("data") {
        if let Some(single_band) = classify_single_band_asset(asset_key, asset) {
            return single_band;
        }
    }
    StacParsedAssetKind::Other
}

fn classify_single_band_asset(asset_key: &str, asset: &StacAsset) -> Option<StacParsedAssetKind> {
    if let Some(band) = asset
        .eo_bands
        .as_deref()
        .and_then(|bands| (bands.len() == 1).then(|| &bands[0]))
    {
        let band_name = band
            .name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| asset_key.to_owned());
        return Some(StacParsedAssetKind::SingleBandCog {
            band_name,
            common_name: band.common_name.clone(),
        });
    }
    if is_single_band_key(asset_key) {
        return Some(StacParsedAssetKind::SingleBandCog {
            band_name: asset_key.to_ascii_uppercase(),
            common_name: None,
        });
    }
    None
}

fn is_single_band_key(asset_key: &str) -> bool {
    let upper = asset_key.to_ascii_uppercase();
    let prefix = upper.split('_').next().unwrap_or(upper.as_str());
    matches!(
        prefix,
        "B01"
            | "B02"
            | "B03"
            | "B04"
            | "B05"
            | "B06"
            | "B07"
            | "B08"
            | "B8A"
            | "B09"
            | "B10"
            | "B11"
            | "B12"
            | "SCL"
            | "AOT"
            | "WVP"
    )
}

fn validate_known_filter_keys(filters: &Map<String, Value>) -> ProviderResult<()> {
    for key in filters.keys() {
        if !matches!(
            key.as_str(),
            "datetime" | "product_type" | "cloud_cover_lte" | "spacecraft" | "bbox"
        ) {
            return Err(stac_contract_error(
                "CDSE_STAC_QUERY_INVALID",
                "CDSE STAC 查询包含未声明的过滤条件",
                "unknown_filter",
            ));
        }
    }
    Ok(())
}

fn normalize_stac_intersects_geometry(aoi: &Map<String, Value>) -> ProviderResult<Value> {
    let geometry = authoritative_catalogue_geometry(aoi).ok_or_else(|| {
        stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC AOI 几何无效，无法归一化为权威 GeoJSON Geometry",
            "aoi_geojson",
        )
    })?;
    Ok(multipolygon_to_geojson_geometry(&geometry))
}

fn ring_to_geojson_coords(ring: &LineString<f64>) -> Vec<Value> {
    ring.0
        .iter()
        .map(|coord| json!([coord.x, coord.y]))
        .collect()
}

fn polygon_to_geojson_rings(polygon: &Polygon<f64>) -> Vec<Value> {
    let mut rings = Vec::with_capacity(1 + polygon.interiors().len());
    rings.push(Value::Array(ring_to_geojson_coords(polygon.exterior())));
    for interior in polygon.interiors() {
        rings.push(Value::Array(ring_to_geojson_coords(interior)));
    }
    rings
}

fn multipolygon_to_geojson_geometry(mp: &MultiPolygon<f64>) -> Value {
    if mp.0.len() == 1 {
        json!({
            "type": "Polygon",
            "coordinates": polygon_to_geojson_rings(&mp.0[0]),
        })
    } else {
        let polygons: Vec<Value> =
            mp.0.iter()
                .map(|polygon| Value::Array(polygon_to_geojson_rings(polygon)))
                .collect();
        json!({
            "type": "MultiPolygon",
            "coordinates": polygons,
        })
    }
}

fn map_cdse_stac_collection(native_collection_id: &str) -> ProviderResult<&'static str> {
    match native_collection_id.trim().to_ascii_uppercase().as_str() {
        "SENTINEL-2" | "SENTINEL-2-L2A" => Ok("sentinel-2-l2a"),
        "SENTINEL-2-L1C" => Ok("sentinel-2-l1c"),
        "SENTINEL-1" | "SENTINEL-1-GRD" => Ok("sentinel-1-grd"),
        "SENTINEL-3" | "SENTINEL-3-OLCI" => Ok("sentinel-3-olci"),
        _ => Err(stac_contract_error(
            "CDSE_STAC_COLLECTION_UNSUPPORTED",
            "CDSE STAC 不支持该集合标识",
            "collection",
        )),
    }
}

fn extract_bbox_filter(filters: &Map<String, Value>) -> ProviderResult<Option<[f64; 4]>> {
    let Some(value) = filters.get("bbox") else {
        return Ok(None);
    };
    let Some(items) = value.as_array() else {
        return Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC bbox 过滤条件无效",
            "bbox",
        ));
    };
    if items.len() != 4 {
        return Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC bbox 必须包含 4 个有限数值",
            "bbox",
        ));
    }
    let mut coords = [0.0_f64; 4];
    for (idx, item) in items.iter().enumerate() {
        let Some(number) = item.as_f64().filter(|n| n.is_finite()) else {
            return Err(stac_contract_error(
                "CDSE_STAC_QUERY_INVALID",
                "CDSE STAC bbox 坐标必须为有限数值",
                "bbox",
            ));
        };
        coords[idx] = number;
    }
    if coords[0] >= coords[2] || coords[1] >= coords[3] {
        return Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC bbox 范围无效",
            "bbox",
        ));
    }
    Ok(Some(coords))
}

fn extract_datetime_interval(filters: &Map<String, Value>) -> ProviderResult<Option<String>> {
    let Some(value) = filters.get("datetime") else {
        return Ok(None);
    };
    let Some(object) = value.as_object() else {
        return Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 时间过滤条件必须为包含 start/end 的对象",
            "datetime",
        ));
    };
    if object.len() != 2 || object.keys().any(|key| key != "start" && key != "end") {
        return Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 时间过滤条件必须仅包含 start 和 end",
            "datetime",
        ));
    }
    let start_raw = object.get("start").and_then(Value::as_str).ok_or_else(|| {
        stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 起始时间无效",
            "datetime_start",
        )
    })?;
    let end_raw = object.get("end").and_then(Value::as_str).ok_or_else(|| {
        stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 结束时间无效",
            "datetime_end",
        )
    })?;
    let (start_norm, start_time) = parse_strict_utc_rfc3339(start_raw).map_err(|_| {
        stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 起始时间必须为合法 RFC3339 UTC 时间",
            "datetime_start",
        )
    })?;
    let (end_norm, end_time) = parse_strict_utc_rfc3339(end_raw).map_err(|_| {
        stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 结束时间必须为合法 RFC3339 UTC 时间",
            "datetime_end",
        )
    })?;
    if start_time > end_time {
        return Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 起始时间不能晚于结束时间",
            "datetime_order",
        ));
    }
    Ok(Some(format!("{start_norm}/{end_norm}")))
}

fn parse_strict_utc_rfc3339(value: &str) -> Result<(String, DateTime<chrono::FixedOffset>), ()> {
    if value.contains('/') || value.chars().any(char::is_control) {
        return Err(());
    }
    let local = value
        .strip_suffix('Z')
        .or_else(|| value.strip_suffix("+00:00"))
        .ok_or(())?;
    let (_, time) = local.split_once('T').ok_or(())?;
    if let Some((_, fraction)) = time.split_once('.') {
        if !(1..=9).contains(&fraction.len()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
    }
    let parsed = DateTime::parse_from_rfc3339(value).map_err(|_| ())?;
    if parsed.offset().local_minus_utc() != 0 {
        return Err(());
    }
    Ok((parsed.to_rfc3339_opts(SecondsFormat::AutoSi, true), parsed))
}

fn extract_product_types(filters: &Map<String, Value>) -> ProviderResult<Vec<String>> {
    let Some(value) = filters.get("product_type") else {
        return Ok(Vec::new());
    };
    match value {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(stac_contract_error(
                    "CDSE_STAC_QUERY_INVALID",
                    "CDSE STAC product_type 不能为空",
                    "product_type",
                ));
            }
            Ok(vec![trimmed.to_owned()])
        }
        Value::Array(items) => {
            if items.is_empty() {
                return Err(stac_contract_error(
                    "CDSE_STAC_QUERY_INVALID",
                    "CDSE STAC product_type 数组不能为空",
                    "product_type",
                ));
            }
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let Some(raw) = item.as_str() else {
                    return Err(stac_contract_error(
                        "CDSE_STAC_QUERY_INVALID",
                        "CDSE STAC product_type 数组元素必须为字符串",
                        "product_type",
                    ));
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(stac_contract_error(
                        "CDSE_STAC_QUERY_INVALID",
                        "CDSE STAC product_type 数组元素不能为空字符串",
                        "product_type",
                    ));
                }
                if !values.iter().any(|existing: &String| existing == trimmed) {
                    values.push(trimmed.to_owned());
                }
            }
            Ok(values)
        }
        _ => Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC product_type 必须为字符串或字符串数组",
            "product_type",
        )),
    }
}

fn extract_spacecraft(
    collection: &str,
    filters: &Map<String, Value>,
) -> ProviderResult<Vec<String>> {
    let Some(value) = filters.get("spacecraft") else {
        return Ok(Vec::new());
    };
    let platforms = match collection {
        "sentinel-2-l2a" | "sentinel-2-l1c" => decode_sentinel2_spacecraft(Some(value)),
        "sentinel-3-olci" => decode_sentinel3_spacecraft(Some(value)),
        _ => Err("spacecraft_unsupported_for_collection"),
    }
    .map_err(|reason| {
        stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC spacecraft 过滤条件无效",
            reason,
        )
    })?;
    Ok(platforms
        .into_iter()
        .map(|platform| platform.stac_name.to_ascii_lowercase())
        .collect())
}

fn extract_cloud_cover_lte(filters: &Map<String, Value>) -> ProviderResult<Option<f64>> {
    let Some(value) = filters.get("cloud_cover_lte") else {
        return Ok(None);
    };
    let Some(cloud) = value
        .as_f64()
        .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
    else {
        return Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 云量阈值必须位于 0..=100",
            "cloud_cover_lte",
        ));
    };
    Ok(Some(cloud))
}

fn stac_contract_error(code: &str, message: &str, reason: &str) -> ContractError {
    ContractError::new(
        code,
        message,
        Map::from_iter([("reason".to_owned(), Value::String(reason.to_owned()))]),
    )
    .expect("bounded CDSE STAC error context is safe")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_query_with_polygon() -> CatalogSearchQuery {
        let mut aoi = Map::new();
        aoi.insert("type".to_owned(), json!("Polygon"));
        aoi.insert(
            "coordinates".to_owned(),
            json!([[
                [116.2, 39.8],
                [116.6, 39.8],
                [116.6, 40.1],
                [116.2, 40.1],
                [116.2, 39.8]
            ]]),
        );
        let mut filters = Map::new();
        filters.insert(
            "datetime".to_owned(),
            json!({
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-01-31T23:59:59Z"
            }),
        );
        filters.insert("product_type".to_owned(), json!(["S2MSI2A", "S2MSI1C"]));
        filters.insert(
            "spacecraft".to_owned(),
            json!(["sentinel_2a", "sentinel_2b"]),
        );
        filters.insert("cloud_cover_lte".to_owned(), json!(20.0));
        CatalogSearchQuery {
            logical_dataset: "optical.sentinel-2.l2a".to_owned(),
            provider_id: "copernicus.dataspace.odata".to_owned(),
            native_collection_id: "SENTINEL-2".to_owned(),
            aoi_geojson: Some(aoi),
            cursor: None,
            result_limit: Some(50),
            filters,
        }
    }

    #[test]
    fn odata_backend_wraps_client_and_declares_capabilities() {
        let backend = ODataCdseBackend::new(Duration::from_secs(10)).expect("odata backend");
        let dyn_backend: &dyn CdseCatalogBackend = &backend;
        assert_eq!(dyn_backend.kind(), CdseBackendKind::OData);
        let caps = dyn_backend.capabilities();
        assert!(caps.supports_polygon_intersects);
        assert!(!caps.supports_cql2_filter);
        assert!(!caps.supports_single_band_cog_assets);
        assert!(caps.supports_thumbnail_assets);
        assert!(caps.supports_streaming_pages);
        assert_eq!(caps.max_page_size, CDSE_SENTINEL2_MAX_PAGE_SIZE);
    }

    #[test]
    fn stac_backend_translates_canonical_query_including_spacecraft_and_feature_aoi() {
        let backend = StacCdseBackend::new(Duration::from_secs(15)).expect("stac backend");
        assert_eq!(backend.endpoint().as_str(), CDSE_STAC_SEARCH_ENDPOINT);
        let dyn_backend: &dyn CdseCatalogBackend = &backend;
        assert_eq!(dyn_backend.kind(), CdseBackendKind::Stac);
        let caps = dyn_backend.capabilities();
        assert!(caps.supports_polygon_intersects);
        assert!(caps.supports_cql2_filter);
        assert!(caps.supports_single_band_cog_assets);
        assert!(caps.supports_thumbnail_assets);

        let mut query = sample_query_with_polygon();
        query.aoi_geojson = Some(
            json!({
                "type": "Feature",
                "properties": { "name": "beijing" },
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[
                        [116.2, 39.8],
                        [116.6, 39.8],
                        [116.6, 40.1],
                        [116.2, 40.1],
                        [116.2, 39.8]
                    ]]
                }
            })
            .as_object()
            .expect("feature object")
            .clone(),
        );
        let request = backend
            .build_search_request(&query)
            .expect("stac request translation");
        assert_eq!(request.collections, vec!["sentinel-2-l2a".to_owned()]);
        let intersects = request.intersects.expect("normalized intersects geometry");
        assert_eq!(intersects["type"], "Polygon");
        assert!(intersects.get("properties").is_none());
        assert!(request.bbox.is_none());
        assert_eq!(
            request.datetime.as_deref(),
            Some("2026-01-01T00:00:00Z/2026-01-31T23:59:59Z")
        );
        assert_eq!(request.limit, Some(50));
        assert_eq!(request.filter_lang, Some(StacFilterLang::Cql2Json));
        let filter = request.filter.expect("cql2 filter");
        assert_eq!(filter["op"], "and");
        let args = filter["args"].as_array().expect("and args");
        assert_eq!(args.len(), 3);
        assert_eq!(args[0]["op"], "in");
        assert_eq!(args[0]["args"][0]["property"], "product:type");
        assert_eq!(args[0]["args"][1], json!(["S2MSI2A", "S2MSI1C"]));
        assert_eq!(args[1]["op"], "in");
        assert_eq!(args[1]["args"][0]["property"], "platform");
        assert_eq!(args[1]["args"][1], json!(["sentinel-2a", "sentinel-2b"]));
        assert_eq!(args[2]["op"], "<=");
        assert_eq!(args[2]["args"][0]["property"], "eo:cloud_cover");
        assert_eq!(args[2]["args"][1], json!(20.0));

        let err = dyn_backend
            .search_all(&query, &|| false)
            .expect_err("rollout-gated skeleton should not issue live requests");
        assert_eq!(err.code, "CDSE_STAC_BACKEND_NOT_ENABLED");
    }

    #[test]
    fn stac_search_request_normalizes_feature_collection_aoi_to_multipolygon() {
        let mut query = sample_query_with_polygon();
        query.aoi_geojson = Some(
            json!({
                "type": "FeatureCollection",
                "features": [
                    {
                        "type": "Feature",
                        "properties": {},
                        "geometry": {
                            "type": "Polygon",
                            "coordinates": [[[116.0, 39.5], [116.2, 39.5], [116.2, 39.7], [116.0, 39.7], [116.0, 39.5]]]
                        }
                    },
                    {
                        "type": "Feature",
                        "properties": {},
                        "geometry": {
                            "type": "Polygon",
                            "coordinates": [[[116.5, 40.0], [116.7, 40.0], [116.7, 40.2], [116.5, 40.2], [116.5, 40.0]]]
                        }
                    }
                ]
            })
            .as_object()
            .expect("feature collection")
            .clone(),
        );
        let request = StacSearchRequest::from_catalog_query(&query).expect("normalized request");
        let intersects = request.intersects.expect("normalized multipolygon");
        assert_eq!(intersects["type"], "MultiPolygon");
    }

    #[test]
    fn stac_search_request_fails_closed_on_invalid_filters_and_malformed_datetime() {
        // Unknown / legacy flat filter keys must fail closed.
        let mut unknown_filter = sample_query_with_polygon();
        unknown_filter
            .filters
            .insert("start_time".to_owned(), json!("2026-01-01T00:00:00Z"));
        assert_eq!(
            StacSearchRequest::from_catalog_query(&unknown_filter)
                .expect_err("unknown filter must fail closed")
                .code,
            "CDSE_STAC_QUERY_INVALID"
        );

        // Inverted datetime range (start > end) must fail closed.
        let mut inverted_datetime = sample_query_with_polygon();
        inverted_datetime.filters.insert(
            "datetime".to_owned(),
            json!({
                "start": "2026-02-01T00:00:00Z",
                "end": "2026-01-01T00:00:00Z"
            }),
        );
        assert_eq!(
            StacSearchRequest::from_catalog_query(&inverted_datetime)
                .expect_err("start > end must fail closed")
                .code,
            "CDSE_STAC_QUERY_INVALID"
        );

        // Slash injection or non-UTC offset in datetime must fail closed.
        for bad_start in [
            "2026-01-01T00:00:00Z/2026-01-02T00:00:00Z",
            "2026-01-01T00:00:00+08:00",
            "not-a-timestamp",
        ] {
            let mut bad_dt = sample_query_with_polygon();
            bad_dt.filters.insert(
                "datetime".to_owned(),
                json!({
                    "start": bad_start,
                    "end": "2026-01-31T23:59:59Z"
                }),
            );
            assert_eq!(
                StacSearchRequest::from_catalog_query(&bad_dt)
                    .expect_err("malformed datetime must fail closed")
                    .code,
                "CDSE_STAC_QUERY_INVALID"
            );
        }

        // Dirty product_type values must fail closed instead of silently dropping.
        for bad_product_type in [json!(123), json!([]), json!(["S2MSI2A", 42]), json!([""])] {
            let mut bad_pt = sample_query_with_polygon();
            bad_pt
                .filters
                .insert("product_type".to_owned(), bad_product_type);
            assert_eq!(
                StacSearchRequest::from_catalog_query(&bad_pt)
                    .expect_err("dirty product_type must fail closed")
                    .code,
                "CDSE_STAC_QUERY_INVALID"
            );
        }

        // Unknown spacecraft must fail closed.
        let mut bad_sc = sample_query_with_polygon();
        bad_sc
            .filters
            .insert("spacecraft".to_owned(), json!(["sentinel_9z"]));
        assert_eq!(
            StacSearchRequest::from_catalog_query(&bad_sc)
                .expect_err("unknown spacecraft must fail closed")
                .code,
            "CDSE_STAC_QUERY_INVALID"
        );
    }

    #[test]
    fn stac_item_asset_parser_classifies_assets_and_enforces_href_security() {
        let unsafe_http = format!("{}://example.test/assets/B02.tif", "http");
        let unsafe_file = format!("{}:///tmp/fixture.txt", "file");
        let unsafe_script = format!("{}:void(0)", "javascript");
        let unsafe_creds = format!("https://{}:{}@example.test/assets/B03.tif", "u", "p");
        let unsafe_bucket = format!("{}://other-bucket/Sentinel-2/B04.tif", "s3");
        let item: StacItem = serde_json::from_value(json!({
            "id": "S2A_MSIL2A_20260110T030001_N0511_R032_T50TMK_20260110T060000",
            "collection": "sentinel-2-l2a",
            "properties": {
                "datetime": "2026-01-10T03:00:01Z",
                "eo:cloud_cover": 4.2
            },
            "assets": {
                "thumbnail": {
                    "href": "https://example.test/quicklook/1.jpg",
                    "type": "image/jpeg",
                    "roles": ["thumbnail"]
                },
                "TCI_10m": {
                    "href": "https://example.test/assets/TCI.tif",
                    "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                    "roles": ["visual"],
                    "gsd": 10.0
                },
                "TCI_60m": {
                    "href": "s3://eodata/Sentinel-2/MSI/L2A/TCI_60m.jp2",
                    "type": "image/jp2",
                    "roles": ["visual", "overview"],
                    "gsd": 60.0
                },
                "B04_60m": {
                    "href": "https://example.test/assets/B04_60m.tif",
                    "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                    "roles": ["data", "overview"],
                    "gsd": 60.0,
                    "eo:bands": [{ "name": "B04", "common_name": "red" }]
                },
                "B08": {
                    "href": "https://example.test/assets/B08.jp2",
                    "type": "image/jp2",
                    "roles": ["data"],
                    "gsd": 10.0
                },
                "product": {
                    "href": "https://example.test/archive/product.zip",
                    "type": "application/zip",
                    "roles": ["data"]
                },
                "unsafe_http": {
                    "href": unsafe_http,
                    "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                    "roles": ["data"]
                },
                "unsafe_file": {
                    "href": unsafe_file,
                    "type": "text/plain",
                    "roles": ["metadata"]
                },
                "unsafe_js": {
                    "href": unsafe_script,
                    "roles": ["thumbnail"]
                },
                "unsafe_creds": {
                    "href": unsafe_creds,
                    "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                    "roles": ["data"]
                },
                "unsafe_s3_bucket": {
                    "href": unsafe_bucket,
                    "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                    "roles": ["data"]
                }
            }
        }))
        .expect("parse stac item");

        let parsed = parse_stac_item_assets(&item);
        assert!(parsed.iter().any(|asset| {
            asset.asset_key == "thumbnail" && asset.kind == StacParsedAssetKind::Thumbnail
        }));
        assert!(parsed.iter().any(|asset| {
            asset.asset_key == "TCI_10m" && asset.kind == StacParsedAssetKind::VisualRgbCog
        }));
        assert!(
            parsed.iter().any(|asset| {
                asset.asset_key == "TCI_60m" && asset.kind == StacParsedAssetKind::VisualRgbCog
            }),
            "downsampled visual COG with overview role must remain VisualRgbCog"
        );
        assert!(
            parsed.iter().any(|asset| {
                asset.asset_key == "B04_60m"
                    && asset.kind
                        == StacParsedAssetKind::SingleBandCog {
                            band_name: "B04".to_owned(),
                            common_name: Some("red".to_owned()),
                        }
            }),
            "downsampled single-band COG with overview role must remain SingleBandCog"
        );
        assert!(parsed.iter().any(|asset| {
            asset.asset_key == "B08"
                && asset.kind
                    == StacParsedAssetKind::SingleBandCog {
                        band_name: "B08".to_owned(),
                        common_name: None,
                    }
        }));
        assert!(parsed.iter().any(|asset| {
            asset.asset_key == "product" && asset.kind == StacParsedAssetKind::Archive
        }));
        for rejected in [
            "unsafe_http",
            "unsafe_file",
            "unsafe_js",
            "unsafe_creds",
            "unsafe_s3_bucket",
        ] {
            assert!(
                !parsed.iter().any(|asset| asset.asset_key == rejected),
                "unsafe asset {rejected} must be rejected"
            );
        }
    }

    #[test]
    fn stac_search_response_validates_next_token_origin_relative_href_and_bounds() {
        // Default base endpoint accepts same-origin POST body token.
        let post_response: StacSearchResponse = serde_json::from_value(json!({
            "features": [],
            "numberMatched": 250,
            "numberReturned": 0,
            "links": [{
                "rel": "next",
                "href": CDSE_STAC_SEARCH_ENDPOINT,
                "method": "POST",
                "body": { "token": "next-cursor-42" }
            }]
        }))
        .expect("post response");
        assert_eq!(
            post_response
                .next_page_token(None)
                .expect("valid post token")
                .as_deref(),
            Some("next-cursor-42")
        );

        // Relative href resolves against base endpoint and extracts query token.
        let relative_get: StacSearchResponse = serde_json::from_value(json!({
            "features": [],
            "links": [{
                "rel": "next",
                "href": "/v1/search?token=get-cursor-7"
            }]
        }))
        .expect("relative get response");
        assert_eq!(
            relative_get
                .next_page_token(None)
                .expect("valid relative get token")
                .as_deref(),
            Some("get-cursor-7")
        );

        // Cross-origin, non-HTTPS, or credentialed href must fail closed.
        let cross_origin = format!("https://{}/v1/search?token=stolen", "other.test");
        let downgrade_http = format!(
            "{}://stac.dataspace.copernicus.eu/v1/search?token=downgrade",
            "http"
        );
        let embedded_creds = format!(
            "https://{}:{}@stac.dataspace.copernicus.eu/v1/search?token=creds",
            "u", "p"
        );
        for bad_href in [cross_origin, downgrade_http, embedded_creds] {
            let bad_origin: StacSearchResponse = serde_json::from_value(json!({
                "features": [],
                "links": [{ "rel": "next", "href": bad_href }]
            }))
            .expect("bad origin response");
            assert_eq!(
                bad_origin
                    .next_page_token(None)
                    .expect_err("unsafe next href must fail closed")
                    .code,
                "CDSE_STAC_CURSOR_INVALID"
            );
        }

        // Multiple conflicting rel="next" links must fail closed.
        let duplicate_next: StacSearchResponse = serde_json::from_value(json!({
            "features": [],
            "links": [
                { "rel": "next", "href": "/v1/search?token=a" },
                { "rel": "next", "href": "/v1/search?token=b" }
            ]
        }))
        .expect("duplicate next");
        assert_eq!(
            duplicate_next
                .next_page_token(None)
                .expect_err("multiple next links must fail closed")
                .code,
            "CDSE_STAC_CURSOR_INVALID"
        );

        // Oversized token (> 4096 bytes) and control characters must fail closed.
        let oversized: StacSearchResponse = serde_json::from_value(json!({
            "features": [],
            "links": [{
                "rel": "next",
                "href": CDSE_STAC_SEARCH_ENDPOINT,
                "method": "POST",
                "body": { "token": "a".repeat(CDSE_STAC_MAX_PAGE_TOKEN_BYTES + 1) }
            }]
        }))
        .expect("oversized token");
        assert_eq!(
            oversized
                .next_page_token(None)
                .expect_err("oversized token must fail closed")
                .code,
            "CDSE_STAC_CURSOR_INVALID"
        );

        let control_char: StacSearchResponse = serde_json::from_value(json!({
            "features": [],
            "links": [{
                "rel": "next",
                "href": CDSE_STAC_SEARCH_ENDPOINT,
                "method": "POST",
                "body": { "token": "bad\r\ntoken" }
            }]
        }))
        .expect("control char token");
        assert_eq!(
            control_char
                .next_page_token(None)
                .expect_err("control char token must fail closed")
                .code,
            "CDSE_STAC_CURSOR_INVALID"
        );
    }
}
