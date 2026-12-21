use std::collections::BTreeMap;
use std::time::Duration;

use insar_core::{
    CatalogCollectionDescriptor, CatalogSearchQuery, CatalogSearchResponse, CatalogSearchStats,
    ContractError, ProviderNetworkPolicy, ProviderProduct, ProviderResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use url::Url;

use crate::asf::catalog_client::CatalogSearchProviderProgress;

use super::catalog_client::{CdseODataCatalogClient, MAX_PRODUCTION_TIMEOUT};
use super::query::CDSE_SENTINEL2_MAX_PAGE_SIZE;

/// Production CDSE STAC search endpoint reserved for staged rollout.
pub const CDSE_STAC_SEARCH_ENDPOINT: &str = "https://stac.dataspace.copernicus.eu/v1/search";

/// Maximum page size accepted by the CDSE STAC search contract.
pub const CDSE_STAC_MAX_PAGE_SIZE: u64 = 1000;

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

        let collection = map_cdse_stac_collection(&query.native_collection_id)?;
        let intersects = query.aoi_geojson.clone().map(Value::Object);
        let bbox = if intersects.is_none() {
            extract_bbox_filter(&query.filters)?
        } else {
            None
        };
        let datetime = extract_datetime_interval(&query.filters);
        let limit = query
            .result_limit
            .map(|value| value.clamp(1, CDSE_STAC_MAX_PAGE_SIZE));

        let product_types = extract_product_types(&query.filters);
        let cloud_cover_lte = extract_cloud_cover_lte(&query.filters)?;
        let cql2 = StacCql2Filter::from_sentinel2_facets(&product_types, cloud_cover_lte);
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
    /// Extract the next-page token from a `rel="next"` POST body or query string.
    pub fn next_page_token(&self) -> Option<String> {
        let next_link = self.links.iter().find(|link| link.rel == "next")?;
        if let Some(token) = next_link
            .body
            .as_ref()
            .and_then(|body| body.get("token"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        {
            return Some(token.to_owned());
        }
        Url::parse(&next_link.href).ok().and_then(|url| {
            url.query_pairs()
                .find(|(key, value)| key == "token" && !value.trim().is_empty())
                .map(|(_, value)| value.into_owned())
        })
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
pub fn parse_stac_item_assets(item: &StacItem) -> Vec<StacParsedAsset> {
    item.assets
        .iter()
        .filter_map(|(asset_key, asset)| {
            let href = asset.href.trim();
            if href.is_empty() {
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

fn classify_stac_asset(asset_key: &str, asset: &StacAsset) -> StacParsedAssetKind {
    let key_lower = asset_key.to_ascii_lowercase();
    let has_role = |target: &str| {
        asset
            .roles
            .iter()
            .any(|role| role.eq_ignore_ascii_case(target))
    };

    if has_role("thumbnail") || has_role("overview") || key_lower.contains("thumbnail") {
        return StacParsedAssetKind::Thumbnail;
    }
    if has_role("visual") || key_lower == "visual" || key_lower.starts_with("tci") {
        return StacParsedAssetKind::VisualRgbCog;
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
    let is_cog_or_raster = asset.media_type.as_deref().is_some_and(|media| {
        let lower = media.to_ascii_lowercase();
        lower.contains("profile=cloud-optimized")
            || lower.contains("geotiff")
            || lower.contains("image/jp2")
    });
    if is_cog_or_raster || has_role("data") {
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
            return StacParsedAssetKind::SingleBandCog {
                band_name,
                common_name: band.common_name.clone(),
            };
        }
        if is_single_band_key(asset_key) {
            return StacParsedAssetKind::SingleBandCog {
                band_name: asset_key.to_ascii_uppercase(),
                common_name: None,
            };
        }
    }
    StacParsedAssetKind::Other
}

fn is_single_band_key(asset_key: &str) -> bool {
    let upper = asset_key.to_ascii_uppercase();
    matches!(
        upper.as_str(),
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

fn extract_datetime_interval(filters: &Map<String, Value>) -> Option<String> {
    let start = filters
        .get("start_time")
        .or_else(|| filters.get("start"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let end = filters
        .get("end_time")
        .or_else(|| filters.get("end"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match (start, end) {
        (Some(start), Some(end)) => Some(format!("{start}/{end}")),
        (Some(start), None) => Some(format!("{start}/..")),
        (None, Some(end)) => Some(format!("../{end}")),
        (None, None) => None,
    }
}

fn extract_product_types(filters: &Map<String, Value>) -> Vec<String> {
    if let Some(array) = filters.get("product_types").and_then(Value::as_array) {
        let values: Vec<String> = array
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if !values.is_empty() {
            return values;
        }
    }
    filters
        .get("product_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| vec![value.to_owned()])
        .unwrap_or_default()
}

fn extract_cloud_cover_lte(filters: &Map<String, Value>) -> ProviderResult<Option<f64>> {
    let Some(value) = filters
        .get("max_cloud_cover")
        .or_else(|| filters.get("cloud_cover_lte"))
    else {
        return Ok(None);
    };
    let Some(cloud) = value
        .as_f64()
        .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
    else {
        return Err(stac_contract_error(
            "CDSE_STAC_QUERY_INVALID",
            "CDSE STAC 云量阈值必须位于 0..=100",
            "cloud_cover",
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
        filters.insert("start_time".to_owned(), json!("2026-01-01T00:00:00Z"));
        filters.insert("end_time".to_owned(), json!("2026-01-31T23:59:59Z"));
        filters.insert("product_type".to_owned(), json!("S2MSI2A"));
        filters.insert("max_cloud_cover".to_owned(), json!(20.0));
        CatalogSearchQuery {
            logical_dataset: "sentinel2_l2a".to_owned(),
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
    fn stac_backend_translates_polygon_intersects_and_cql2_filter() {
        let backend = StacCdseBackend::new(Duration::from_secs(15)).expect("stac backend");
        assert_eq!(backend.endpoint().as_str(), CDSE_STAC_SEARCH_ENDPOINT);
        let dyn_backend: &dyn CdseCatalogBackend = &backend;
        assert_eq!(dyn_backend.kind(), CdseBackendKind::Stac);
        let caps = dyn_backend.capabilities();
        assert!(caps.supports_polygon_intersects);
        assert!(caps.supports_cql2_filter);
        assert!(caps.supports_single_band_cog_assets);
        assert!(caps.supports_thumbnail_assets);

        let query = sample_query_with_polygon();
        let request = backend
            .build_search_request(&query)
            .expect("stac request translation");
        assert_eq!(request.collections, vec!["sentinel-2-l2a".to_owned()]);
        assert!(request.intersects.is_some());
        assert!(request.bbox.is_none());
        assert_eq!(
            request.datetime.as_deref(),
            Some("2026-01-01T00:00:00Z/2026-01-31T23:59:59Z")
        );
        assert_eq!(request.limit, Some(50));
        assert_eq!(request.filter_lang, Some(StacFilterLang::Cql2Json));
        let filter = request.filter.expect("cql2 filter");
        assert_eq!(filter["op"], "and");

        let err = dyn_backend
            .search_all(&query, &|| false)
            .expect_err("rollout-gated skeleton should not issue live requests");
        assert_eq!(err.code, "CDSE_STAC_BACKEND_NOT_ENABLED");
    }

    #[test]
    fn stac_item_asset_parser_classifies_single_band_cogs_and_thumbnails() {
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
                "B04_10m": {
                    "href": "https://example.test/assets/B04.tif",
                    "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                    "roles": ["data"],
                    "gsd": 10.0,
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
        assert!(parsed.iter().any(|asset| {
            asset.asset_key == "B04_10m"
                && asset.kind
                    == StacParsedAssetKind::SingleBandCog {
                        band_name: "B04".to_owned(),
                        common_name: Some("red".to_owned()),
                    }
        }));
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
    }

    #[test]
    fn stac_search_response_extracts_next_token_from_post_body_or_href() {
        let post_response: StacSearchResponse = serde_json::from_value(json!({
            "features": [],
            "numberMatched": 250,
            "numberReturned": 0,
            "links": [{
                "rel": "next",
                "href": "https://example.test/v1/search",
                "method": "POST",
                "body": { "token": "next-cursor-42" }
            }]
        }))
        .expect("post response");
        assert_eq!(
            post_response.next_page_token().as_deref(),
            Some("next-cursor-42")
        );

        let get_response: StacSearchResponse = serde_json::from_value(json!({
            "features": [],
            "links": [{
                "rel": "next",
                "href": "https://example.test/v1/search?token=get-cursor-7"
            }]
        }))
        .expect("get response");
        assert_eq!(
            get_response.next_page_token().as_deref(),
            Some("get-cursor-7")
        );
    }
}
