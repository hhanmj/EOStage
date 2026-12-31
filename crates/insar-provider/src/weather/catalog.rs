//! Static dataset catalog and Zarr v3 / v2 consolidated metadata parser
//! for ARCO-ERA5, ECMWF Open Data (IFS / AIFS), and Copernicus CDS API v2.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};

use super::arco_era5::zarr_v3_store_base_url;
use super::cds_v2::cds_default_base_url;
use super::ecmwf_open_data::{ECMWF_GCS_BUCKET, ECMWF_GCS_HOST, ECMWF_PORTAL_HOST};
use super::{WeatherError, WeatherProviderTier};

const HTTPS_SCHEME: &str = "https";

/// Attribution notice for ARCO-ERA5 (CC-BY-4.0).
pub const ARCO_ERA5_ATTRIBUTION: &str =
    "Contains modified Copernicus Climate Change Service information (ERA5 via ARCO-ERA5 / Google Cloud Public Datasets, CC-BY-4.0).";

/// Attribution notice for ECMWF Open Data (CC-BY-4.0).
pub const ECMWF_OPEN_DATA_ATTRIBUTION: &str =
    "Copyright (c) European Centre for Medium-Range Weather Forecasts (ECMWF), CC-BY-4.0.";

/// Attribution notice for Copernicus CDS API v2 datasets.
pub const CDS_V2_ATTRIBUTION: &str =
    "Contains modified Copernicus Climate Change Service information (Copernicus Products Licence).";

/// Static descriptor for a supported weather or atmospheric reanalysis dataset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherDatasetDescriptor {
    pub id: String,
    pub display_name: String,
    pub tier: WeatherProviderTier,
    pub requires_credentials: bool,
    pub resolution_deg: f64,
    pub temporal_cadence_hours: u16,
    pub pressure_level_count: usize,
    pub primary_endpoint: String,
    pub mirror_endpoint: Option<String>,
    pub attribution: String,
}

/// Returns the built-in catalog of native Tier 1 (zero-auth) and Tier 2 (optional CDS)
/// weather and atmospheric datasets.
pub fn builtin_weather_catalog() -> Vec<WeatherDatasetDescriptor> {
    let cds_base = cds_default_base_url();
    let ecmwf_primary = format!("{HTTPS_SCHEME}://{ECMWF_PORTAL_HOST}/forecasts/");
    let ecmwf_gcs = format!("{HTTPS_SCHEME}://{ECMWF_GCS_HOST}/{ECMWF_GCS_BUCKET}/");
    vec![
        WeatherDatasetDescriptor {
            id: "arco-era5-37-1h-0p25deg".to_owned(),
            display_name: "ARCO-ERA5 Full 37-Level Hourly Reanalysis (0.25°)".to_owned(),
            tier: WeatherProviderTier::ArcoEra5,
            requires_credentials: false,
            resolution_deg: 0.25,
            temporal_cadence_hours: 1,
            pressure_level_count: 37,
            primary_endpoint: zarr_v3_store_base_url(),
            mirror_endpoint: None,
            attribution: ARCO_ERA5_ATTRIBUTION.to_owned(),
        },
        WeatherDatasetDescriptor {
            id: "ecmwf-ifs-0p25".to_owned(),
            display_name: "ECMWF Open Data IFS Real-Time Forecast (0.25°)".to_owned(),
            tier: WeatherProviderTier::EcmwfOpenData,
            requires_credentials: false,
            resolution_deg: 0.25,
            temporal_cadence_hours: 3,
            pressure_level_count: 14,
            primary_endpoint: ecmwf_primary.clone(),
            mirror_endpoint: Some(ecmwf_gcs.clone()),
            attribution: ECMWF_OPEN_DATA_ATTRIBUTION.to_owned(),
        },
        WeatherDatasetDescriptor {
            id: "ecmwf-ifs-0p1".to_owned(),
            display_name: "ECMWF Open Data IFS High-Res Forecast (0.1°, -sfc/-pl)".to_owned(),
            tier: WeatherProviderTier::EcmwfOpenData,
            requires_credentials: false,
            resolution_deg: 0.1,
            temporal_cadence_hours: 3,
            pressure_level_count: 14,
            primary_endpoint: ecmwf_primary.clone(),
            mirror_endpoint: Some(ecmwf_gcs.clone()),
            attribution: ECMWF_OPEN_DATA_ATTRIBUTION.to_owned(),
        },
        WeatherDatasetDescriptor {
            id: "ecmwf-aifs-0p25".to_owned(),
            display_name: "ECMWF Open Data AIFS Forecast (0.25°)".to_owned(),
            tier: WeatherProviderTier::EcmwfOpenData,
            requires_credentials: false,
            resolution_deg: 0.25,
            temporal_cadence_hours: 6,
            pressure_level_count: 14,
            primary_endpoint: ecmwf_primary,
            mirror_endpoint: Some(ecmwf_gcs),
            attribution: ECMWF_OPEN_DATA_ATTRIBUTION.to_owned(),
        },
        WeatherDatasetDescriptor {
            id: "reanalysis-era5-single-levels".to_owned(),
            display_name: "Copernicus CDS v2 ERA5 Hourly Single Levels".to_owned(),
            tier: WeatherProviderTier::CdsApiV2,
            requires_credentials: true,
            resolution_deg: 0.25,
            temporal_cadence_hours: 1,
            pressure_level_count: 0,
            primary_endpoint: format!(
                "{cds_base}/retrieve/v1/processes/reanalysis-era5-single-levels"
            ),
            mirror_endpoint: None,
            attribution: CDS_V2_ATTRIBUTION.to_owned(),
        },
        WeatherDatasetDescriptor {
            id: "reanalysis-era5-pressure-levels".to_owned(),
            display_name: "Copernicus CDS v2 ERA5 Hourly Pressure Levels".to_owned(),
            tier: WeatherProviderTier::CdsApiV2,
            requires_credentials: true,
            resolution_deg: 0.25,
            temporal_cadence_hours: 1,
            pressure_level_count: 37,
            primary_endpoint: format!(
                "{cds_base}/retrieve/v1/processes/reanalysis-era5-pressure-levels"
            ),
            mirror_endpoint: None,
            attribution: CDS_V2_ATTRIBUTION.to_owned(),
        },
        WeatherDatasetDescriptor {
            id: "reanalysis-era5-land".to_owned(),
            display_name: "Copernicus CDS v2 ERA5-Land Hourly (0.1°)".to_owned(),
            tier: WeatherProviderTier::CdsApiV2,
            requires_credentials: true,
            resolution_deg: 0.1,
            temporal_cadence_hours: 1,
            pressure_level_count: 0,
            primary_endpoint: format!("{cds_base}/retrieve/v1/processes/reanalysis-era5-land"),
            mirror_endpoint: None,
            attribution: CDS_V2_ATTRIBUTION.to_owned(),
        },
    ]
}

/// Zarr consolidated metadata specification version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZarrFormat {
    V3,
    V2,
}

/// Parsed metadata for a single Zarr array inside a consolidated store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZarrArrayMetadata {
    pub name: String,
    pub shape: Vec<u64>,
    pub chunk_shape: Vec<u64>,
    pub data_type: String,
    pub codecs: Vec<String>,
    pub dimension_names: Vec<String>,
    pub dimension_separator: String,
}

/// Parsed consolidated Zarr store metadata (supports both Zarr v3 `zarr.json` and v2 `.zmetadata`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZarrStoreMetadata {
    pub format: ZarrFormat,
    pub valid_time_start: Option<DateTime<Utc>>,
    pub valid_time_stop: Option<DateTime<Utc>>,
    pub valid_time_stop_era5t: Option<DateTime<Utc>>,
    pub last_updated: Option<DateTime<Utc>>,
    pub arrays: BTreeMap<String, ZarrArrayMetadata>,
}

fn parse_flexible_utc(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(naive.and_utc());
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc());
    }
    None
}

fn extract_u64_vec(value: Option<&serde_json::Value>) -> Vec<u64> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|arr| arr.iter().filter_map(serde_json::Value::as_u64).collect())
        .unwrap_or_default()
}

fn extract_string_vec(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_time_attr(
    attrs: Option<&serde_json::Map<String, serde_json::Value>>,
    key: &str,
) -> Option<DateTime<Utc>> {
    attrs
        .and_then(|map| map.get(key))
        .and_then(serde_json::Value::as_str)
        .and_then(parse_flexible_utc)
}

/// Parses a Zarr v3 consolidated `zarr.json` document.
pub fn parse_zarr_v3_consolidated_metadata(
    json_bytes: &[u8],
) -> Result<ZarrStoreMetadata, WeatherError> {
    let root: serde_json::Value = serde_json::from_slice(json_bytes)
        .map_err(|err| WeatherError::MetadataParse(format!("invalid Zarr v3 JSON: {err}")))?;

    if root.get("zarr_format").and_then(serde_json::Value::as_u64) != Some(3) {
        return Err(WeatherError::MetadataParse(
            "expected zarr_format == 3 for Zarr v3 metadata".to_owned(),
        ));
    }

    let attrs = root
        .get("attributes")
        .and_then(serde_json::Value::as_object);
    let valid_time_start = extract_time_attr(attrs, "valid_time_start");
    let valid_time_stop = extract_time_attr(attrs, "valid_time_stop");
    let valid_time_stop_era5t = extract_time_attr(attrs, "valid_time_stop_era5t");
    let last_updated = extract_time_attr(attrs, "last_updated");

    let mut arrays = BTreeMap::new();
    if let Some(meta_map) = root
        .pointer("/consolidated_metadata/metadata")
        .and_then(serde_json::Value::as_object)
    {
        for (name, entry) in meta_map {
            if entry.get("node_type").and_then(serde_json::Value::as_str) != Some("array") {
                continue;
            }
            let shape = extract_u64_vec(entry.get("shape"));
            let chunk_shape =
                extract_u64_vec(entry.pointer("/chunk_grid/configuration/chunk_shape"));
            let data_type = entry
                .get("data_type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let codecs = entry
                .get("codecs")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| c.get("name").and_then(serde_json::Value::as_str))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let dimension_names = extract_string_vec(entry.get("dimension_names"));
            let dimension_separator = entry
                .pointer("/chunk_key_encoding/configuration/separator")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("/")
                .to_owned();
            arrays.insert(
                name.clone(),
                ZarrArrayMetadata {
                    name: name.clone(),
                    shape,
                    chunk_shape,
                    data_type,
                    codecs,
                    dimension_names,
                    dimension_separator,
                },
            );
        }
    }

    Ok(ZarrStoreMetadata {
        format: ZarrFormat::V3,
        valid_time_start,
        valid_time_stop,
        valid_time_stop_era5t,
        last_updated,
        arrays,
    })
}

/// Parses a Zarr v2 consolidated `.zmetadata` document.
pub fn parse_zarr_v2_consolidated_metadata(
    json_bytes: &[u8],
) -> Result<ZarrStoreMetadata, WeatherError> {
    let root: serde_json::Value = serde_json::from_slice(json_bytes)
        .map_err(|err| WeatherError::MetadataParse(format!("invalid Zarr v2 JSON: {err}")))?;

    if root
        .get("zarr_consolidated_format")
        .and_then(serde_json::Value::as_u64)
        != Some(1)
    {
        return Err(WeatherError::MetadataParse(
            "expected zarr_consolidated_format == 1 for Zarr v2 .zmetadata".to_owned(),
        ));
    }

    let meta_map = root
        .get("metadata")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            WeatherError::MetadataParse(
                "Zarr v2 .zmetadata is missing 'metadata' object".to_owned(),
            )
        })?;

    let root_attrs = meta_map
        .get(".zattrs")
        .and_then(serde_json::Value::as_object);
    let valid_time_start = extract_time_attr(root_attrs, "valid_time_start");
    let valid_time_stop = extract_time_attr(root_attrs, "valid_time_stop");
    let valid_time_stop_era5t = extract_time_attr(root_attrs, "valid_time_stop_era5t");
    let last_updated = extract_time_attr(root_attrs, "last_updated");

    let mut arrays = BTreeMap::new();
    for (key, entry) in meta_map {
        let Some(array_name) = key.strip_suffix("/.zarray") else {
            continue;
        };
        let shape = extract_u64_vec(entry.get("shape"));
        let chunk_shape = extract_u64_vec(entry.get("chunks"));
        let data_type = entry
            .get("dtype")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let mut codecs = Vec::new();
        if let Some(filters) = entry.get("filters").and_then(serde_json::Value::as_array) {
            for f in filters {
                if let Some(id) = f.get("id").and_then(serde_json::Value::as_str) {
                    codecs.push(id.to_owned());
                }
            }
        }
        if let Some(comp_id) = entry
            .pointer("/compressor/id")
            .and_then(serde_json::Value::as_str)
        {
            codecs.push(comp_id.to_owned());
        }
        let attrs_key = format!("{array_name}/.zattrs");
        let dimension_names = meta_map
            .get(&attrs_key)
            .and_then(|a| a.get("_ARRAY_DIMENSIONS"))
            .map(|v| extract_string_vec(Some(v)))
            .unwrap_or_default();
        let dimension_separator = entry
            .get("dimension_separator")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(".")
            .to_owned();

        arrays.insert(
            array_name.to_owned(),
            ZarrArrayMetadata {
                name: array_name.to_owned(),
                shape,
                chunk_shape,
                data_type,
                codecs,
                dimension_names,
                dimension_separator,
            },
        );
    }

    Ok(ZarrStoreMetadata {
        format: ZarrFormat::V2,
        valid_time_start,
        valid_time_stop,
        valid_time_stop_era5t,
        last_updated,
        arrays,
    })
}

/// Auto-detects and parses either Zarr v3 (`zarr.json`) or Zarr v2 (`.zmetadata`) JSON.
pub fn parse_zarr_metadata_auto(json_bytes: &[u8]) -> Result<ZarrStoreMetadata, WeatherError> {
    let root: serde_json::Value = serde_json::from_slice(json_bytes)
        .map_err(|err| WeatherError::MetadataParse(format!("invalid Zarr JSON: {err}")))?;
    if root.get("zarr_format").and_then(serde_json::Value::as_u64) == Some(3) {
        return parse_zarr_v3_consolidated_metadata(json_bytes);
    }
    if root
        .get("zarr_consolidated_format")
        .and_then(serde_json::Value::as_u64)
        == Some(1)
    {
        return parse_zarr_v2_consolidated_metadata(json_bytes);
    }
    Err(WeatherError::MetadataParse(
        "unrecognized Zarr metadata format (expected zarr_format=3 or zarr_consolidated_format=1)"
            .to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_lists_tier1_and_tier2_datasets() {
        let items = builtin_weather_catalog();
        assert!(items.len() >= 7);
        assert!(items
            .iter()
            .any(|d| d.id == "arco-era5-37-1h-0p25deg" && !d.requires_credentials));
        assert!(items
            .iter()
            .any(|d| d.id == "ecmwf-ifs-0p1" && !d.requires_credentials));
        assert!(items
            .iter()
            .any(|d| d.id == "reanalysis-era5-land" && d.requires_credentials));
    }

    #[test]
    fn parses_zarr_v3_consolidated_metadata() {
        let raw = r#"{
            "zarr_format": 3,
            "node_type": "group",
            "attributes": {
                "valid_time_start": "1940-01-01",
                "valid_time_stop": "2026-09-30",
                "valid_time_stop_era5t": "2026-12-25T23:00:00Z",
                "last_updated": "2026-12-30T12:00:00Z"
            },
            "consolidated_metadata": {
                "kind": "inline",
                "must_understand": false,
                "metadata": {
                    "surface_pressure": {
                        "zarr_format": 3,
                        "node_type": "array",
                        "shape": [762500, 721, 1440],
                        "data_type": "float32",
                        "chunk_grid": {
                            "name": "regular",
                            "configuration": { "chunk_shape": [1, 721, 1440] }
                        },
                        "codecs": [
                            { "name": "bytes", "configuration": { "endian": "little" } },
                            { "name": "zstd", "configuration": { "level": 3 } }
                        ],
                        "dimension_names": ["time", "latitude", "longitude"]
                    },
                    "temperature": {
                        "zarr_format": 3,
                        "node_type": "array",
                        "shape": [762500, 37, 721, 1440],
                        "data_type": "float32",
                        "chunk_grid": {
                            "name": "regular",
                            "configuration": { "chunk_shape": [1, 37, 721, 1440] }
                        },
                        "codecs": [
                            { "name": "bytes" },
                            { "name": "blosc" }
                        ],
                        "dimension_names": ["time", "level", "latitude", "longitude"]
                    }
                }
            }
        }"#;

        let parsed = parse_zarr_metadata_auto(raw.as_bytes()).unwrap();
        assert_eq!(parsed.format, ZarrFormat::V3);
        assert_eq!(
            parsed.valid_time_start.unwrap().to_rfc3339(),
            "1940-01-01T00:00:00+00:00"
        );
        assert_eq!(
            parsed.valid_time_stop_era5t.unwrap().to_rfc3339(),
            "2026-12-25T23:00:00+00:00"
        );
        let sp = parsed.arrays.get("surface_pressure").unwrap();
        assert_eq!(sp.shape, vec![762500, 721, 1440]);
        assert_eq!(sp.chunk_shape, vec![1, 721, 1440]);
        assert_eq!(sp.codecs, vec!["bytes", "zstd"]);
        assert_eq!(sp.dimension_names, vec!["time", "latitude", "longitude"]);

        let t = parsed.arrays.get("temperature").unwrap();
        assert_eq!(t.chunk_shape, vec![1, 37, 721, 1440]);
    }

    #[test]
    fn parses_zarr_v2_consolidated_metadata() {
        let raw = r#"{
            "zarr_consolidated_format": 1,
            "metadata": {
                ".zattrs": {
                    "valid_time_start": "1940-01-01T00:00:00",
                    "valid_time_stop": "2026-09-30T23:00:00",
                    "valid_time_stop_era5t": "2026-12-25T23:00:00",
                    "last_updated": "2026-12-30T12:00:00Z"
                },
                "total_column_water_vapour/.zarray": {
                    "chunks": [1, 721, 1440],
                    "compressor": { "id": "blosc", "cname": "lz4", "clevel": 5 },
                    "dtype": "<f4",
                    "filters": null,
                    "shape": [762500, 721, 1440],
                    "zarr_format": 2
                },
                "total_column_water_vapour/.zattrs": {
                    "_ARRAY_DIMENSIONS": ["time", "latitude", "longitude"]
                }
            }
        }"#;

        let parsed = parse_zarr_metadata_auto(raw.as_bytes()).unwrap();
        assert_eq!(parsed.format, ZarrFormat::V2);
        assert!(parsed.valid_time_start.is_some());
        assert!(parsed.valid_time_stop_era5t.is_some());
        let tcwv = parsed.arrays.get("total_column_water_vapour").unwrap();
        assert_eq!(tcwv.chunk_shape, vec![1, 721, 1440]);
        assert_eq!(tcwv.data_type, "<f4");
        assert_eq!(tcwv.codecs, vec!["blosc"]);
        assert_eq!(tcwv.dimension_names, vec!["time", "latitude", "longitude"]);
    }
}
