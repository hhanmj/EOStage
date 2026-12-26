use super::manifest::DeclarativeCatalogManifest;
use super::DeclarativeCatalogError;

const EARTH_SEARCH_S2_L2A_JSON: &str = r#"{
  "schema_version": "eostage.catalog-plugin.v1",
  "id": "earth-search-s2-l2a",
  "name": "Element84 Earth Search Sentinel-2 L2A",
  "provider": "Element84",
  "domain": "optical",
  "vertical_datum": null,
  "license": "ESA-Sentinel-Open",
  "description": "Public AWS Element84 Earth Search STAC API v1 catalog for Sentinel-2 Level-2A Cloud-Optimized GeoTIFFs.",
  "protocol": "stac_api_v1",
  "endpoint": {
    "base_url": "https://earth-search.aws.element84.com/v1",
    "search_path": "/search",
    "method": "POST",
    "allowed_hosts": ["earth-search.aws.element84.com"]
  },
  "auth": {
    "type": "none"
  },
  "query_policy": {
    "bbox_first": true,
    "max_limit": 100,
    "supports_datetime": true,
    "supports_collections": true
  },
  "result_mapping": {
    "items_path": "features",
    "id": "id",
    "collection": "collection",
    "datetime": "properties.datetime",
    "bbox": "bbox",
    "geometry": "geometry",
    "assets_path": "assets",
    "download_asset_keys": ["visual", "red", "nir", "scl"],
    "cloud_cover": "properties.eo:cloud_cover",
    "next_cursor_path": "context.next"
  },
  "pagination": {
    "style": "stac_token",
    "cursor_param": "next"
  },
  "collections": ["sentinel-2-l2a"]
}"#;

const MPC_COP_DEM_GLO_30_JSON: &str = r#"{
  "schema_version": "eostage.catalog-plugin.v1",
  "id": "mpc-cop-dem-glo-30",
  "name": "Microsoft Planetary Computer Copernicus DEM GLO-30",
  "provider": "Microsoft Planetary Computer",
  "domain": "elevation",
  "vertical_datum": "EGM2008",
  "license": "CC-BY-4.0",
  "description": "Global 30m Copernicus Digital Elevation Model hosted on Microsoft Planetary Computer STAC API v1 (EGM2008 orthometric heights).",
  "protocol": "stac_api_v1",
  "endpoint": {
    "base_url": "https://planetarycomputer.microsoft.com/api/stac/v1",
    "search_path": "/search",
    "method": "POST",
    "allowed_hosts": ["planetarycomputer.microsoft.com"]
  },
  "auth": {
    "type": "none"
  },
  "query_policy": {
    "bbox_first": true,
    "max_limit": 100,
    "supports_datetime": false,
    "supports_collections": true
  },
  "result_mapping": {
    "items_path": "features",
    "id": "id",
    "collection": "collection",
    "datetime": "properties.datetime",
    "bbox": "bbox",
    "geometry": "geometry",
    "assets_path": "assets",
    "download_asset_keys": ["data"],
    "cloud_cover": null,
    "next_cursor_path": null
  },
  "pagination": {
    "style": "stac_token",
    "cursor_param": "token"
  },
  "collections": ["cop-dem-glo-30"]
}"#;

const MPC_LANDSAT_C2_L2_JSON: &str = r#"{
  "schema_version": "eostage.catalog-plugin.v1",
  "id": "mpc-landsat-c2-l2",
  "name": "Microsoft Planetary Computer Landsat Collection 2 L2",
  "provider": "Microsoft Planetary Computer",
  "domain": "optical",
  "vertical_datum": null,
  "license": "USGS-Public-Domain",
  "description": "Landsat Collection 2 Level-2 surface reflectance and surface temperature catalog via Microsoft Planetary Computer STAC API v1.",
  "protocol": "stac_api_v1",
  "endpoint": {
    "base_url": "https://planetarycomputer.microsoft.com/api/stac/v1",
    "search_path": "/search",
    "method": "POST",
    "allowed_hosts": ["planetarycomputer.microsoft.com"]
  },
  "auth": {
    "type": "none"
  },
  "query_policy": {
    "bbox_first": true,
    "max_limit": 100,
    "supports_datetime": true,
    "supports_collections": true
  },
  "result_mapping": {
    "items_path": "features",
    "id": "id",
    "collection": "collection",
    "datetime": "properties.datetime",
    "bbox": "bbox",
    "geometry": "geometry",
    "assets_path": "assets",
    "download_asset_keys": ["red", "nir08", "lwir11", "qa_pixel"],
    "cloud_cover": "properties.eo:cloud_cover",
    "next_cursor_path": null
  },
  "pagination": {
    "style": "stac_token",
    "cursor_param": "token"
  },
  "collections": ["landsat-c2-l2"]
}"#;

const CDSE_STAC_S1_GRD_JSON: &str = r#"{
  "schema_version": "eostage.catalog-plugin.v1",
  "id": "cdse-stac-s1-grd",
  "name": "Copernicus Data Space Ecosystem Sentinel-1 GRD",
  "provider": "Copernicus Data Space Ecosystem",
  "domain": "sar",
  "vertical_datum": null,
  "license": "ESA-Sentinel-Open",
  "description": "Copernicus Data Space Ecosystem STAC API v1 catalog for Sentinel-1 Ground Range Detected (GRD) SAR scenes.",
  "protocol": "stac_api_v1",
  "endpoint": {
    "base_url": "https://stac.dataspace.copernicus.eu/v1",
    "search_path": "/search",
    "method": "POST",
    "allowed_hosts": ["stac.dataspace.copernicus.eu"]
  },
  "auth": {
    "type": "none"
  },
  "query_policy": {
    "bbox_first": true,
    "max_limit": 100,
    "supports_datetime": true,
    "supports_collections": true
  },
  "result_mapping": {
    "items_path": "features",
    "id": "id",
    "collection": "collection",
    "datetime": "properties.datetime",
    "bbox": "bbox",
    "geometry": "geometry",
    "assets_path": "assets",
    "download_asset_keys": ["PRODUCT", "vv", "vh"],
    "cloud_cover": null,
    "next_cursor_path": null
  },
  "pagination": {
    "style": "stac_token",
    "cursor_param": "token"
  },
  "collections": ["sentinel-1-grd"]
}"#;

const USGS_STAC_3DEP_JSON: &str = r#"{
  "schema_version": "eostage.catalog-plugin.v1",
  "id": "usgs-stac-3dep",
  "name": "USGS 3DEP Seamless Elevation (STAC)",
  "provider": "USGS / Microsoft Planetary Computer",
  "domain": "elevation",
  "vertical_datum": "NAVD88",
  "license": "USGS-Public-Domain",
  "description": "USGS 3D Elevation Program (3DEP) seamless DEM collection served via STAC API v1 referenced to NAVD88.",
  "protocol": "stac_api_v1",
  "endpoint": {
    "base_url": "https://planetarycomputer.microsoft.com/api/stac/v1",
    "search_path": "/search",
    "method": "POST",
    "allowed_hosts": ["planetarycomputer.microsoft.com"]
  },
  "auth": {
    "type": "none"
  },
  "query_policy": {
    "bbox_first": true,
    "max_limit": 100,
    "supports_datetime": true,
    "supports_collections": true
  },
  "result_mapping": {
    "items_path": "features",
    "id": "id",
    "collection": "collection",
    "datetime": "properties.datetime",
    "bbox": "bbox",
    "geometry": "geometry",
    "assets_path": "assets",
    "download_asset_keys": ["data"],
    "cloud_cover": null,
    "next_cursor_path": null
  },
  "pagination": {
    "style": "stac_token",
    "cursor_param": "token"
  },
  "collections": ["3dep-seamless"]
}"#;

const BUILTIN_MANIFEST_JSONS: &[&str] = &[
    EARTH_SEARCH_S2_L2A_JSON,
    MPC_COP_DEM_GLO_30_JSON,
    MPC_LANDSAT_C2_L2_JSON,
    CDSE_STAC_S1_GRD_JSON,
    USGS_STAC_3DEP_JSON,
];

/// Parses and validates all embedded built-in declarative catalog manifests.
pub fn builtin_catalog_manifests(
) -> Result<Vec<DeclarativeCatalogManifest>, DeclarativeCatalogError> {
    let mut manifests = Vec::with_capacity(BUILTIN_MANIFEST_JSONS.len());
    for raw in BUILTIN_MANIFEST_JSONS {
        let manifest: DeclarativeCatalogManifest = serde_json::from_str(raw).map_err(|err| {
            DeclarativeCatalogError::DecodeError(format!(
                "failed to parse built-in declarative catalog manifest: {err}"
            ))
        })?;
        manifest.validate()?;
        manifests.push(manifest);
    }
    Ok(manifests)
}
