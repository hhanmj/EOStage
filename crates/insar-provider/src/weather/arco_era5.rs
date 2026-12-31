//! Tier 1A — Google Cloud Public ARCO-ERA5 (Zarr v2 container under `.zarr-v3`
//! dataset release prefix) spatial subsetting, hourly epoch bracketing,
//! chunk coordinate planning, and direct HTTPS URL builder.

use std::collections::{BTreeSet, HashSet};

use chrono::{DateTime, Duration, Timelike, Utc};
use serde::{Deserialize, Serialize};

use super::catalog::ZarrFormat;
use super::guardrails::{TransferBudget, MAX_TOTAL_TRANSFER_BYTES};
use super::{
    AoiBbox, AtmosphericSoundingRequest, AtmosphericVariable, WeatherError,
    ERA5_PRESSURE_LEVELS_HPA,
};

const HTTPS_SCHEME: &str = "https";

/// Authoritative HTTPS host for Google Cloud Public ARCO-ERA5.
pub const ARCO_ERA5_HOST: &str = "storage.googleapis.com";

/// Authoritative GCS bucket name for ARCO-ERA5.
pub const ARCO_ERA5_BUCKET: &str = "gcp-public-data-arco-era5";

/// Store prefix (37 pressure levels, 1-hourly, 0.25 deg, 1-timestep chunks).
/// Note: `.zarr-v3` denotes the ARCO-ERA5 dataset schema release v3; the underlying
/// container format is Zarr v2 (`.zmetadata` + dot-separated chunk keys).
pub const ARCO_ERA5_ZARR_V3_PREFIX: &str = "ar/full_37-1h-0p25deg-chunk-1.zarr-v3";

/// ARCO-ERA5 `level` coordinate axis order (ascending top-to-surface: `1 hPa` at index 0
/// through `1000 hPa` at index 36), opposite to `ERA5_PRESSURE_LEVELS_HPA`.
pub const ARCO_ERA5_LEVEL_AXIS_HPA: &[u16] = &[
    1, 2, 3, 5, 7, 10, 20, 30, 50, 70, 100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500,
    550, 600, 650, 700, 750, 775, 800, 825, 850, 875, 900, 925, 950, 975, 1000,
];

/// Returns the 0-based `level` axis index (`0..37`) in ARCO-ERA5 3D chunks for `level_hpa`
/// (`1 hPa -> Some(0)`, `1000 hPa -> Some(36)`).
pub fn arco_era5_level_axis_index(level_hpa: u16) -> Option<usize> {
    ARCO_ERA5_LEVEL_AXIS_HPA
        .iter()
        .position(|&lvl| lvl == level_hpa)
}

/// Spatial grid spacing (degrees).
pub const ARCO_ERA5_GRID_DEG: f64 = 0.25;

/// Latitude grid count (`90.0°N` at index 0 down to `-90.0°S` at index 720).
pub const ARCO_ERA5_LAT_COUNT: usize = 721;

/// Longitude grid count (`0.0°` at index 0 up to `359.75°E` at index 1439).
pub const ARCO_ERA5_LON_COUNT: usize = 1440;

/// Default AOI spatial padding (degrees) to guarantee at least a 3x3 grid stencil for bilinear interpolation.
pub const DEFAULT_AOI_PAD_DEG: f64 = 0.5;

/// Estimated compressed chunk size (bytes) for a single 2D surface variable timestep (`721 x 1440 x f32`).
const EST_COMPRESSED_SFC_CHUNK_BYTES: u64 = 2 * 1024 * 1024;

/// Estimated compressed chunk size (bytes) per pressure level for a single 3D variable timestep.
const EST_COMPRESSED_PL_PER_LEVEL_BYTES: u64 = 750 * 1024;

/// Returns the ARCO-ERA5 CF time-axis index-0 origin (`1900-01-01T00:00:00Z`,
/// matching CF units `"hours since 1900-01-01 00:00:00"`).
pub fn arco_era5_origin_utc() -> Result<DateTime<Utc>, WeatherError> {
    DateTime::parse_from_rfc3339("1900-01-01T00:00:00Z")
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| WeatherError::MetadataParse(format!("invalid ARCO origin timestamp: {err}")))
}

/// Returns the earliest populated ERA5 reanalysis epoch (`1940-01-01T00:00:00Z`,
/// `valid_time_start` in `.zattrs`, index `350_616` in exact proleptic-Gregorian hours
/// since `1900-01-01T00:00:00Z`).
pub fn arco_era5_valid_time_start_utc() -> Result<DateTime<Utc>, WeatherError> {
    DateTime::parse_from_rfc3339("1940-01-01T00:00:00Z")
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| {
            WeatherError::MetadataParse(format!("invalid ARCO valid_time_start timestamp: {err}"))
        })
}

/// Returns the direct HTTPS base URL for the ARCO-ERA5 store.
pub fn zarr_v3_store_base_url() -> String {
    format!("{HTTPS_SCHEME}://{ARCO_ERA5_HOST}/{ARCO_ERA5_BUCKET}/{ARCO_ERA5_ZARR_V3_PREFIX}")
}

/// Returns the direct HTTPS consolidated metadata URL for the requested Zarr container format
/// (`.zmetadata` for Zarr v2, `zarr.json` for Zarr v3).
pub fn zarr_metadata_url(format: ZarrFormat) -> String {
    match format {
        ZarrFormat::V2 => format!("{}/.zmetadata", zarr_v3_store_base_url()),
        ZarrFormat::V3 => format!("{}/zarr.json", zarr_v3_store_base_url()),
    }
}

/// Returns the primary consolidated metadata URL for ARCO-ERA5 (`.../.zmetadata`, Zarr v2).
pub fn arco_era5_metadata_url() -> String {
    zarr_metadata_url(ZarrFormat::V2)
}

/// Returns the Zarr v3 consolidated metadata URL (`.../zarr.json`).
pub fn zarr_v3_metadata_url() -> String {
    zarr_metadata_url(ZarrFormat::V3)
}

/// Builds a direct HTTPS URL for a Zarr chunk key under the ARCO-ERA5 store, driven by
/// `ZarrFormat` and `.zarray` / `chunk_key_encoding` `dimension_separator`:
/// - `ZarrFormat::V2`: `<base>/<array_name>/<c0>.<c1>...` (default separator `"."`, or `"/"`)
/// - `ZarrFormat::V3`: `<base>/<array_name>/c<sep><c0><sep><c1>...` (default separator `"/"`, or `"."`)
pub fn zarr_chunk_url(
    array_name: &str,
    chunk_coords: &[u64],
    format: ZarrFormat,
    dimension_separator: &str,
) -> Result<String, WeatherError> {
    let trimmed = array_name.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(WeatherError::InvalidRequest(format!(
            "invalid Zarr array name '{array_name}'"
        )));
    }
    if chunk_coords.is_empty() {
        return Err(WeatherError::InvalidRequest(
            "chunk_coords must not be empty".to_owned(),
        ));
    }
    if !matches!(dimension_separator, "." | "/") {
        return Err(WeatherError::InvalidRequest(format!(
            "unsupported Zarr dimension_separator '{dimension_separator}' (expected '.' or '/')"
        )));
    }
    let key = chunk_coords
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(dimension_separator);
    match format {
        ZarrFormat::V2 => Ok(format!("{}/{trimmed}/{key}", zarr_v3_store_base_url())),
        ZarrFormat::V3 => Ok(format!(
            "{}/{trimmed}/c{dimension_separator}{key}",
            zarr_v3_store_base_url()
        )),
    }
}

/// Builds a direct HTTPS URL for a Zarr v3 chunk key (`<base>/<array_name>/c/<c0>/<c1>/...`).
pub fn zarr_v3_chunk_url(array_name: &str, chunk_coords: &[u64]) -> Result<String, WeatherError> {
    zarr_chunk_url(array_name, chunk_coords, ZarrFormat::V3, "/")
}

/// Normalizes a WGS84 longitude in `[-180, 180]` (or `[0, 360]`) to ARCO-ERA5's `[0, 360)` convention.
pub fn normalize_lon_360(lon: f64) -> Result<f64, WeatherError> {
    if !lon.is_finite() || !(-180.0..=360.0).contains(&lon) {
        return Err(WeatherError::InvalidRequest(format!(
            "longitude out of valid range [-180, 360]: {lon}"
        )));
    }
    let wrapped = lon.rem_euclid(360.0);
    if (wrapped - 360.0).abs() < 1e-12 || wrapped.abs() < 1e-12 {
        Ok(0.0)
    } else {
        Ok(wrapped)
    }
}

/// Contiguous latitude index slice on ARCO-ERA5's descending `90 -> -90` 0.25° grid.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatSlice {
    pub north_deg: f64,
    pub south_deg: f64,
    pub start_idx: usize,
    pub end_idx_inclusive: usize,
}

impl LatSlice {
    pub const fn len(&self) -> usize {
        self.end_idx_inclusive.saturating_sub(self.start_idx) + 1
    }

    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Contiguous longitude index slice on ARCO-ERA5's `[0, 360)` 0.25° grid.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LonSlice {
    pub start_deg: f64,
    pub end_deg: f64,
    pub start_idx: usize,
    pub end_idx_inclusive: usize,
}

impl LonSlice {
    pub const fn len(&self) -> usize {
        self.end_idx_inclusive.saturating_sub(self.start_idx) + 1
    }

    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Spatial subsetting plan on the ARCO-ERA5 `0.25°` grid.
/// When an AOI crosses the `0°/360°` longitude wrap boundary (or extends into `(359.75°, 360.0°)`),
/// `lon_slices` contains two contiguous segments: `[west_360..359.75]` and `[0.0..east_360]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArcoSpatialSubset {
    pub lat_slice: LatSlice,
    pub lon_slices: Vec<LonSlice>,
    pub crosses_lon_seam: bool,
}

fn lat_to_grid_index_floor(lat: f64) -> usize {
    let clamped = lat.clamp(-90.0, 90.0);
    let raw = ((90.0 - clamped) / ARCO_ERA5_GRID_DEG).floor() as isize;
    raw.clamp(0, (ARCO_ERA5_LAT_COUNT - 1) as isize) as usize
}

fn lat_to_grid_index_ceil(lat: f64) -> usize {
    let clamped = lat.clamp(-90.0, 90.0);
    let raw = ((90.0 - clamped) / ARCO_ERA5_GRID_DEG).ceil() as isize;
    raw.clamp(0, (ARCO_ERA5_LAT_COUNT - 1) as isize) as usize
}

fn lon360_to_grid_index_floor(lon360: f64) -> usize {
    let raw = (lon360 / ARCO_ERA5_GRID_DEG).floor() as isize;
    raw.clamp(0, (ARCO_ERA5_LON_COUNT - 1) as isize) as usize
}

fn lon360_to_grid_index_ceil(lon360: f64) -> usize {
    let raw = (lon360 / ARCO_ERA5_GRID_DEG).ceil() as isize;
    raw.clamp(0, (ARCO_ERA5_LON_COUNT - 1) as isize) as usize
}

/// Plans ARCO-ERA5 latitude and `[0, 360)` longitude index slices for `bbox` padded by `pad_deg`.
/// Automatically splits into two longitude slices whenever the padded box wraps across `0°/360°`
/// or when `east_360` falls inside `(359.75°, 360.0°)` so column `0` (`0.0°`) is included to
/// bracket bilinear interpolation.
pub fn plan_spatial_subset(
    bbox: &AoiBbox,
    pad_deg: f64,
) -> Result<ArcoSpatialSubset, WeatherError> {
    if !pad_deg.is_finite() || !(0.0..=5.0).contains(&pad_deg) {
        return Err(WeatherError::InvalidRequest(format!(
            "pad_deg must be finite and within [0, 5], got {pad_deg}"
        )));
    }

    let padded_north = (bbox.north + pad_deg).min(90.0);
    let padded_south = (bbox.south - pad_deg).max(-90.0);
    let lat_start = lat_to_grid_index_floor(padded_north);
    let lat_end = lat_to_grid_index_ceil(padded_south);
    let lat_slice = LatSlice {
        north_deg: 90.0 - (lat_start as f64) * ARCO_ERA5_GRID_DEG,
        south_deg: 90.0 - (lat_end as f64) * ARCO_ERA5_GRID_DEG,
        start_idx: lat_start,
        end_idx_inclusive: lat_end,
    };

    let west_raw = normalize_lon_360(bbox.west)?;
    let east_raw = normalize_lon_360(bbox.east)?;
    let west_360 = (west_raw - pad_deg).rem_euclid(360.0);
    let east_360 = (east_raw + pad_deg).rem_euclid(360.0);
    let east_ceil_unclamped = (east_360 / ARCO_ERA5_GRID_DEG).ceil() as usize;

    let (lon_slices, crosses_lon_seam) =
        if west_360 <= east_360 && east_ceil_unclamped < ARCO_ERA5_LON_COUNT {
            let start_idx = lon360_to_grid_index_floor(west_360);
            let end_idx = east_ceil_unclamped;
            (
                vec![LonSlice {
                    start_deg: (start_idx as f64) * ARCO_ERA5_GRID_DEG,
                    end_deg: (end_idx as f64) * ARCO_ERA5_GRID_DEG,
                    start_idx,
                    end_idx_inclusive: end_idx,
                }],
                false,
            )
        } else {
            let right_start = lon360_to_grid_index_floor(west_360);
            let right_end = ARCO_ERA5_LON_COUNT - 1;
            let left_start = 0;
            let left_end = if east_ceil_unclamped >= ARCO_ERA5_LON_COUNT {
                0
            } else {
                lon360_to_grid_index_ceil(east_360)
            };
            (
                vec![
                    LonSlice {
                        start_deg: (right_start as f64) * ARCO_ERA5_GRID_DEG,
                        end_deg: (right_end as f64) * ARCO_ERA5_GRID_DEG,
                        start_idx: right_start,
                        end_idx_inclusive: right_end,
                    },
                    LonSlice {
                        start_deg: 0.0,
                        end_deg: (left_end as f64) * ARCO_ERA5_GRID_DEG,
                        start_idx: left_start,
                        end_idx_inclusive: left_end,
                    },
                ],
                true,
            )
        };

    Ok(ArcoSpatialSubset {
        lat_slice,
        lon_slices,
        crosses_lon_seam,
    })
}

/// Hourly temporal bracket for linear interpolation of an exact SAR acquisition timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EpochBracket {
    pub target_utc: DateTime<Utc>,
    pub t0_utc: DateTime<Utc>,
    pub t1_utc: DateTime<Utc>,
    pub t0_index: u64,
    pub t1_index: u64,
    /// Linear interpolation weight $w \in [0, 1)$ applied to `t1`: `val = (1 - w) * v(t0) + w * v(t1)`.
    pub weight_t1: f64,
    pub exact_hour: bool,
}

/// Brackets an acquisition UTC timestamp between two adjacent hourly timesteps
/// (`t0 = floor_hour(epoch)`, `t1 = t0 + 1h`) relative to `origin` and computes exact
/// linear interpolation weight $w$.
pub fn bracket_hourly_epoch(
    epoch: DateTime<Utc>,
    origin: DateTime<Utc>,
) -> Result<EpochBracket, WeatherError> {
    if epoch < origin {
        return Err(WeatherError::InvalidRequest(format!(
            "acquisition epoch {} precedes ARCO-ERA5 origin {}",
            epoch.to_rfc3339(),
            origin.to_rfc3339()
        )));
    }
    let t0_utc = epoch
        .with_minute(0)
        .and_then(|dt| dt.with_second(0))
        .and_then(|dt| dt.with_nanosecond(0))
        .ok_or_else(|| WeatherError::InvalidRequest("failed to floor epoch to hour".to_owned()))?;
    let hours_since_origin = (t0_utc - origin).num_hours();
    let t0_index = u64::try_from(hours_since_origin).map_err(|_| {
        WeatherError::InvalidRequest(
            "negative hourly index relative to ARCO-ERA5 origin".to_owned(),
        )
    })?;

    let offset_secs = (epoch - t0_utc).num_nanoseconds().unwrap_or(0) as f64 / 1e9;
    if offset_secs.abs() < 1e-9 {
        Ok(EpochBracket {
            target_utc: epoch,
            t0_utc,
            t1_utc: t0_utc,
            t0_index,
            t1_index: t0_index,
            weight_t1: 0.0,
            exact_hour: true,
        })
    } else {
        let t1_utc = t0_utc + Duration::hours(1);
        let t1_index = t0_index.saturating_add(1);
        let weight_t1 = (offset_secs / 3600.0).clamp(0.0, 1.0);
        Ok(EpochBracket {
            target_utc: epoch,
            t0_utc,
            t1_utc,
            t0_index,
            t1_index,
            weight_t1,
            exact_hour: false,
        })
    }
}

/// Brackets an ARCO-ERA5 acquisition epoch using the authoritative `1900-01-01T00:00:00Z`
/// time-axis origin while enforcing `epoch >= 1940-01-01T00:00:00Z` (`valid_time_start`).
pub fn bracket_arco_era5_epoch(epoch: DateTime<Utc>) -> Result<EpochBracket, WeatherError> {
    let valid_start = arco_era5_valid_time_start_utc()?;
    if epoch < valid_start {
        return Err(WeatherError::InvalidRequest(format!(
            "acquisition epoch {} precedes ARCO-ERA5 valid_time_start {}",
            epoch.to_rfc3339(),
            valid_start.to_rfc3339()
        )));
    }
    let origin = arco_era5_origin_utc()?;
    bracket_hourly_epoch(epoch, origin)
}

/// Planned single Zarr chunk fetch for an ARCO-ERA5 variable and hourly timestep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArcoChunkRequest {
    pub variable: AtmosphericVariable,
    pub array_name: String,
    pub time_index: u64,
    pub chunk_coords: Vec<u64>,
    pub url: String,
    pub estimated_bytes: u64,
}

/// Complete offline fetch plan for an ARCO-ERA5 sounding request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArcoFetchPlan {
    pub zarr_format: ZarrFormat,
    pub metadata_url: String,
    pub spatial: ArcoSpatialSubset,
    pub brackets: Vec<EpochBracket>,
    pub chunks: Vec<ArcoChunkRequest>,
    pub estimated_total_bytes: u64,
}

/// Builds a deterministic, quota-checked ARCO-ERA5 chunk fetch plan using the store's
/// authoritative Zarr v2 format (`.zmetadata` + dot-separated chunk keys) without network I/O.
pub fn plan_arco_era5_fetch(
    request: &AtmosphericSoundingRequest,
    pad_deg: f64,
) -> Result<ArcoFetchPlan, WeatherError> {
    plan_arco_era5_fetch_with_format(request, pad_deg, ZarrFormat::V2, ".")
}

/// Builds a deterministic, quota-checked ARCO-ERA5 chunk fetch plan for an explicit
/// `ZarrFormat` and `dimension_separator`.
pub fn plan_arco_era5_fetch_with_format(
    request: &AtmosphericSoundingRequest,
    pad_deg: f64,
    format: ZarrFormat,
    dimension_separator: &str,
) -> Result<ArcoFetchPlan, WeatherError> {
    let (aoi, epochs) = request.validate()?;
    let spatial = plan_spatial_subset(&aoi, pad_deg)?;

    let mut brackets = Vec::with_capacity(epochs.len());
    let mut unique_time_indices = BTreeSet::new();
    for epoch in &epochs {
        let bracket = bracket_arco_era5_epoch(epoch.utc)?;
        unique_time_indices.insert(bracket.t0_index);
        if !bracket.exact_hour {
            unique_time_indices.insert(bracket.t1_index);
        }
        brackets.push(bracket);
    }

    // 3D pressure-level arrays in ARCO-ERA5 store all 37 levels in one monolithic chunk
    // (`[1, 37, 721, 1440]`), so TransferBudget must always charge the full 37-level payload.
    let full_pl_chunk_bytes =
        EST_COMPRESSED_PL_PER_LEVEL_BYTES.saturating_mul(ERA5_PRESSURE_LEVELS_HPA.len() as u64);

    // Deduplicate requested variables while preserving deterministic order.
    let mut seen_vars = HashSet::new();
    let mut unique_vars = Vec::with_capacity(request.variables.len());
    for &var in &request.variables {
        if seen_vars.insert(var) {
            unique_vars.push(var);
        }
    }

    let mut budget = TransferBudget::new(MAX_TOTAL_TRANSFER_BYTES);
    let mut chunks = Vec::new();
    for var in unique_vars {
        let array_name = var.arco_era5_name();
        let est_bytes = if var.is_pressure_level() {
            full_pl_chunk_bytes
        } else {
            EST_COMPRESSED_SFC_CHUNK_BYTES
        };
        for &time_idx in &unique_time_indices {
            let chunk_coords = if var.is_pressure_level() {
                vec![time_idx, 0, 0, 0]
            } else {
                vec![time_idx, 0, 0]
            };
            let url = zarr_chunk_url(array_name, &chunk_coords, format, dimension_separator)?;
            budget.reserve(est_bytes)?;
            chunks.push(ArcoChunkRequest {
                variable: var,
                array_name: array_name.to_owned(),
                time_index: time_idx,
                chunk_coords,
                url,
                estimated_bytes: est_bytes,
            });
        }
    }

    Ok(ArcoFetchPlan {
        zarr_format: format,
        metadata_url: zarr_metadata_url(format),
        spatial,
        brackets,
        chunks,
        estimated_total_bytes: budget.used_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weather::AcquisitionEpoch;

    #[test]
    fn normalizes_western_longitudes_to_0_360_and_splits_prime_and_antimeridian_boxes() {
        assert!((normalize_lon_360(-122.5).unwrap() - 237.5).abs() < 1e-9);
        assert!((normalize_lon_360(-180.0).unwrap() - 180.0).abs() < 1e-9);
        assert!((normalize_lon_360(0.0).unwrap() - 0.0).abs() < 1e-9);
        assert!((normalize_lon_360(179.75).unwrap() - 179.75).abs() < 1e-9);

        // Western hemisphere box (San Francisco): no 0/360 wrap -> 1 slice
        let sf = AoiBbox::new(-122.5, 37.25, -121.75, 38.0).unwrap();
        let sf_sub = plan_spatial_subset(&sf, 0.5).unwrap();
        assert!(!sf_sub.crosses_lon_seam);
        assert_eq!(sf_sub.lon_slices.len(), 1);
        assert!((sf_sub.lon_slices[0].start_deg - 237.0).abs() < 1e-9);
        assert!((sf_sub.lon_slices[0].end_deg - 238.75).abs() < 1e-9);
        assert!(sf_sub.lat_slice.len() >= 3);

        // Prime meridian crossing box (-1.0 to +1.0): wraps 358.5..359.75 and 0..1.5 -> 2 slices
        let london = AoiBbox::new(-1.0, 51.0, 1.0, 52.0).unwrap();
        let london_sub = plan_spatial_subset(&london, 0.5).unwrap();
        assert!(london_sub.crosses_lon_seam);
        assert_eq!(london_sub.lon_slices.len(), 2);
        assert!((london_sub.lon_slices[0].start_deg - 358.5).abs() < 1e-9);
        assert_eq!(london_sub.lon_slices[0].end_idx_inclusive, 1439);
        assert_eq!(london_sub.lon_slices[1].start_idx, 0);
        assert!((london_sub.lon_slices[1].end_deg - 1.5).abs() < 1e-9);

        // Antimeridian crossing box (Fiji: 178.5E to -179.0W): in [0, 360) this is 178.5..181.0 -> contiguous single slice
        let fiji = AoiBbox::new(178.5, -18.0, -179.0, -16.5).unwrap();
        let fiji_sub = plan_spatial_subset(&fiji, 0.5).unwrap();
        assert!(!fiji_sub.crosses_lon_seam);
        assert_eq!(fiji_sub.lon_slices.len(), 1);
        assert!((fiji_sub.lon_slices[0].start_deg - 178.0).abs() < 1e-9);
        assert!((fiji_sub.lon_slices[0].end_deg - 181.5).abs() < 1e-9);
    }

    #[test]
    fn splits_seam_when_east_falls_inside_359_75_to_360_interval() {
        // Regression test (P1-3): box strictly inside (-0.25, 0.0) with pad_deg = 0.0
        // maps to [359.8, 359.95] -> must include both index 1439 (359.75) and index 0 (0.0).
        let seam_box = AoiBbox::new(-0.2, 51.0, -0.05, 52.0).unwrap();
        let sub = plan_spatial_subset(&seam_box, 0.0).unwrap();
        assert!(sub.crosses_lon_seam);
        assert_eq!(sub.lon_slices.len(), 2);
        assert_eq!(sub.lon_slices[0].start_idx, 1439);
        assert_eq!(sub.lon_slices[0].end_idx_inclusive, 1439);
        assert_eq!(sub.lon_slices[1].start_idx, 0);
        assert_eq!(sub.lon_slices[1].end_idx_inclusive, 0);

        // Box [-1.0, 51.0, -0.6, 52.0] with default pad_deg = 0.5 -> east_360 = 359.9 > 359.75
        let padded_box = AoiBbox::new(-1.0, 51.0, -0.6, 52.0).unwrap();
        let padded_sub = plan_spatial_subset(&padded_box, DEFAULT_AOI_PAD_DEG).unwrap();
        assert!(padded_sub.crosses_lon_seam);
        assert_eq!(padded_sub.lon_slices.len(), 2);
        assert_eq!(padded_sub.lon_slices[0].end_idx_inclusive, 1439);
        assert_eq!(padded_sub.lon_slices[1].start_idx, 0);
        assert_eq!(padded_sub.lon_slices[1].end_idx_inclusive, 0);
    }

    #[test]
    fn brackets_hourly_epochs_from_1900_origin_and_enforces_1940_valid_start() {
        // Regression test (P0-1): time index 0 is 1900-01-01T00:00:00Z while valid_time_start is 1940-01-01T00:00:00Z.
        let valid_start = AcquisitionEpoch::parse("1940-01-01T00:00:00Z").unwrap().utc;
        let b_start = bracket_arco_era5_epoch(valid_start).unwrap();
        assert_eq!(b_start.t0_index, 350_616);

        // 2023-07-01T00:00:00Z == exact CF index 1,082,544 hours since 1900-01-01
        let ref_2023 = AcquisitionEpoch::parse("2023-07-01T00:00:00Z").unwrap().utc;
        let b_2023 = bracket_arco_era5_epoch(ref_2023).unwrap();
        assert_eq!(b_2023.t0_index, 1_082_544);
        assert!(b_2023.exact_hour);

        // Pre-1940 epochs are rejected even though they are after 1900-01-01
        let pre_1940 = AcquisitionEpoch::parse("1939-12-31T23:00:00Z").unwrap().utc;
        assert!(bracket_arco_era5_epoch(pre_1940).is_err());

        // 2025-07-14T13:21:42Z -> 21*60 + 42 = 1302s / 3600s = 0.3616666...
        let acq = AcquisitionEpoch::parse("2025-07-14T13:21:42Z").unwrap().utc;
        let bracket = bracket_arco_era5_epoch(acq).unwrap();
        assert!(!bracket.exact_hour);
        assert_eq!(bracket.t1_index, bracket.t0_index + 1);
        assert!((bracket.weight_t1 - (1302.0 / 3600.0)).abs() < 1e-9);
    }

    #[test]
    fn emits_zarr_v2_metadata_and_chunk_keys_by_default_and_maps_ascending_levels() {
        // Regression test (P0-1): primary ARCO-ERA5 store is Zarr v2 (.zmetadata + dot-separated chunk keys)
        assert!(arco_era5_metadata_url().ends_with("/.zmetadata"));
        assert!(zarr_v3_metadata_url().ends_with("/zarr.json"));

        let v2_url =
            zarr_chunk_url("temperature", &[1_082_544, 0, 0, 0], ZarrFormat::V2, ".").unwrap();
        assert!(v2_url.ends_with("/temperature/1082544.0.0.0"));

        let v2_slash =
            zarr_chunk_url("temperature", &[1_082_544, 0, 0, 0], ZarrFormat::V2, "/").unwrap();
        assert!(v2_slash.ends_with("/temperature/1082544/0/0/0"));

        let v3_url =
            zarr_chunk_url("temperature", &[1_082_544, 0, 0, 0], ZarrFormat::V3, "/").unwrap();
        assert!(v3_url.ends_with("/temperature/c/1082544/0/0/0"));

        let v3_dot =
            zarr_chunk_url("temperature", &[1_082_544, 0, 0, 0], ZarrFormat::V3, ".").unwrap();
        assert!(v3_dot.ends_with("/temperature/c.1082544.0.0.0"));

        // Ascending level axis order: 1 hPa -> 0, 1000 hPa -> 36
        assert_eq!(ARCO_ERA5_LEVEL_AXIS_HPA.len(), 37);
        assert_eq!(arco_era5_level_axis_index(1), Some(0));
        assert_eq!(arco_era5_level_axis_index(1000), Some(36));
        assert_eq!(arco_era5_level_axis_index(999), None);
    }

    #[test]
    fn plans_deduplicated_chunks_and_charges_full_37_level_budget_for_pl_vars() {
        let req = AtmosphericSoundingRequest {
            bbox: [-122.5, 37.2, -121.8, 37.9],
            acquisition_epochs_utc: vec![
                "2025-07-14T13:15:00Z".to_owned(),
                "2025-07-14T13:45:00Z".to_owned(),
            ],
            // Duplicate Sp should be deduplicated
            variables: vec![
                AtmosphericVariable::Sp,
                AtmosphericVariable::Sp,
                AtmosphericVariable::Tcwv,
            ],
            pressure_levels_hpa: None,
            incidence_angle_deg: Some(37.0),
            preferred_tier: None,
        };
        let plan = plan_arco_era5_fetch(&req, DEFAULT_AOI_PAD_DEG).unwrap();
        assert_eq!(plan.zarr_format, ZarrFormat::V2);
        assert!(plan.metadata_url.ends_with("/.zmetadata"));
        // Both epochs bracket [13:00, 14:00] -> 2 unique hours * 2 unique vars = 4 chunks
        assert_eq!(plan.chunks.len(), 4);
        assert!(plan.chunks[0].url.starts_with(&zarr_v3_store_base_url()));
        assert!(!plan.chunks[0].url.contains("/c/"));
        assert!(plan.estimated_total_bytes <= MAX_TOTAL_TRANSFER_BYTES);

        // Regression test (P1-1): requesting only 1 pressure level still downloads the full 37-level chunk,
        // so 10 distinct non-aligned epochs * 3 PL vars = 60 chunks * ~27.1 MiB > 512 MiB must fail QuotaExceeded.
        let mut epochs = Vec::new();
        for day in 1..=10 {
            epochs.push(format!("2025-07-{day:02}T13:30:00Z"));
        }
        let pl_req = AtmosphericSoundingRequest {
            bbox: [-122.5, 37.2, -121.8, 37.9],
            acquisition_epochs_utc: epochs,
            variables: vec![
                AtmosphericVariable::ZPl,
                AtmosphericVariable::TPl,
                AtmosphericVariable::QPl,
            ],
            pressure_levels_hpa: Some(vec![850]),
            incidence_angle_deg: None,
            preferred_tier: None,
        };
        let err = plan_arco_era5_fetch(&pl_req, DEFAULT_AOI_PAD_DEG).unwrap_err();
        assert!(
            matches!(
                err,
                WeatherError::QuotaExceeded {
                    metric: "total_transfer_bytes",
                    ..
                }
            ),
            "expected TransferBudget QuotaExceeded for monolithic 37-level chunks, got {err:?}"
        );
    }
}
