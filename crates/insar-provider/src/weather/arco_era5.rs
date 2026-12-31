//! Tier 1A — Google Cloud Public ARCO-ERA5 (Zarr v3) spatial subsetting,
//! hourly epoch bracketing, chunk coordinate planning, and direct HTTPS URL builder.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Timelike, Utc};
use serde::{Deserialize, Serialize};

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

/// Zarr v3 store prefix (37 pressure levels, 1-hourly, 0.25 deg, 1-timestep chunks).
pub const ARCO_ERA5_ZARR_V3_PREFIX: &str = "ar/full_37-1h-0p25deg-chunk-1.zarr-v3";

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

/// Returns the ARCO-ERA5 time-axis origin (`1940-01-01T00:00:00Z`).
pub fn arco_era5_origin_utc() -> Result<DateTime<Utc>, WeatherError> {
    DateTime::parse_from_rfc3339("1940-01-01T00:00:00Z")
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| WeatherError::MetadataParse(format!("invalid ARCO origin timestamp: {err}")))
}

/// Returns the direct HTTPS base URL for the ARCO-ERA5 Zarr v3 store.
pub fn zarr_v3_store_base_url() -> String {
    format!("{HTTPS_SCHEME}://{ARCO_ERA5_HOST}/{ARCO_ERA5_BUCKET}/{ARCO_ERA5_ZARR_V3_PREFIX}")
}

/// Returns the direct HTTPS URL for ARCO-ERA5 Zarr v3 consolidated metadata (`zarr.json`).
pub fn zarr_v3_metadata_url() -> String {
    format!("{}/zarr.json", zarr_v3_store_base_url())
}

/// Builds a direct HTTPS URL for a Zarr v3 chunk key under the ARCO-ERA5 store
/// (`<base>/<array_name>/c/<c0>/<c1>/...`).
pub fn zarr_v3_chunk_url(array_name: &str, chunk_coords: &[u64]) -> Result<String, WeatherError> {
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
    let key = chunk_coords
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join("/");
    Ok(format!("{}/{trimmed}/c/{key}", zarr_v3_store_base_url()))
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
/// When an AOI crosses the `0°/360°` longitude wrap boundary after normalization,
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
/// Automatically splits into two longitude slices whenever the padded box wraps across `0°/360°`.
pub fn plan_spatial_subset(bbox: &AoiBbox, pad_deg: f64) -> Result<ArcoSpatialSubset, WeatherError> {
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

    let (lon_slices, crosses_lon_seam) = if west_360 <= east_360 {
        let start_idx = lon360_to_grid_index_floor(west_360);
        let end_idx = lon360_to_grid_index_ceil(east_360);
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
        let left_end = lon360_to_grid_index_ceil(east_360);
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

/// Brackets an acquisition UTC timestamp between two adjacent hourly ARCO-ERA5 timesteps
/// (`t0 = floor_hour(epoch)`, `t1 = t0 + 1h`) and computes exact linear interpolation weight $w$.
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
        WeatherError::InvalidRequest("negative hourly index relative to ARCO-ERA5 origin".to_owned())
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

/// Planned single Zarr v3 chunk fetch for an ARCO-ERA5 variable and hourly timestep.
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
    pub metadata_url: String,
    pub spatial: ArcoSpatialSubset,
    pub brackets: Vec<EpochBracket>,
    pub chunks: Vec<ArcoChunkRequest>,
    pub estimated_total_bytes: u64,
}

/// Builds a deterministic, quota-checked ARCO-ERA5 Zarr v3 chunk fetch plan
/// without performing any network I/O.
pub fn plan_arco_era5_fetch(
    request: &AtmosphericSoundingRequest,
    pad_deg: f64,
) -> Result<ArcoFetchPlan, WeatherError> {
    let (aoi, epochs) = request.validate()?;
    let spatial = plan_spatial_subset(&aoi, pad_deg)?;
    let origin = arco_era5_origin_utc()?;

    let mut brackets = Vec::with_capacity(epochs.len());
    let mut unique_time_indices = BTreeSet::new();
    for epoch in &epochs {
        let bracket = bracket_hourly_epoch(epoch.utc, origin)?;
        unique_time_indices.insert(bracket.t0_index);
        if !bracket.exact_hour {
            unique_time_indices.insert(bracket.t1_index);
        }
        brackets.push(bracket);
    }

    let level_count = request
        .pressure_levels_hpa
        .as_ref()
        .map_or(ERA5_PRESSURE_LEVELS_HPA.len(), Vec::len) as u64;

    let mut budget = TransferBudget::new(MAX_TOTAL_TRANSFER_BYTES);
    let mut chunks = Vec::new();
    for &var in &request.variables {
        let array_name = var.arco_era5_name();
        let est_bytes = if var.is_pressure_level() {
            EST_COMPRESSED_PL_PER_LEVEL_BYTES.saturating_mul(level_count)
        } else {
            EST_COMPRESSED_SFC_CHUNK_BYTES
        };
        for &time_idx in &unique_time_indices {
            let chunk_coords = if var.is_pressure_level() {
                vec![time_idx, 0, 0, 0]
            } else {
                vec![time_idx, 0, 0]
            };
            let url = zarr_v3_chunk_url(array_name, &chunk_coords)?;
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
        metadata_url: zarr_v3_metadata_url(),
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
    fn brackets_hourly_epochs_with_exact_linear_interpolation_weights() {
        let origin = arco_era5_origin_utc().unwrap();

        // 2025-07-14T13:21:42Z -> 21*60 + 42 = 1302s / 3600s = 0.3616666...
        let acq = AcquisitionEpoch::parse("2025-07-14T13:21:42Z").unwrap().utc;
        let bracket = bracket_hourly_epoch(acq, origin).unwrap();
        assert!(!bracket.exact_hour);
        assert_eq!(bracket.t1_index, bracket.t0_index + 1);
        assert!((bracket.weight_t1 - (1302.0 / 3600.0)).abs() < 1e-9);

        // Exact hour -> weight 0.0, t1_index == t0_index
        let exact = AcquisitionEpoch::parse("2025-07-14T13:00:00Z").unwrap().utc;
        let exact_b = bracket_hourly_epoch(exact, origin).unwrap();
        assert!(exact_b.exact_hour);
        assert_eq!(exact_b.t0_index, exact_b.t1_index);
        assert!((exact_b.weight_t1 - 0.0).abs() < 1e-12);
    }

    #[test]
    fn plans_deduplicated_zarr_v3_chunks_within_transfer_budget() {
        let req = AtmosphericSoundingRequest {
            bbox: [-122.5, 37.2, -121.8, 37.9],
            acquisition_epochs_utc: vec![
                "2025-07-14T13:15:00Z".to_owned(),
                "2025-07-14T13:45:00Z".to_owned(),
            ],
            variables: vec![AtmosphericVariable::Sp, AtmosphericVariable::Tcwv],
            pressure_levels_hpa: None,
            incidence_angle_deg: Some(37.0),
            preferred_tier: None,
        };
        let plan = plan_arco_era5_fetch(&req, DEFAULT_AOI_PAD_DEG).unwrap();
        // Both epochs bracket the same [13:00, 14:00] hours -> 2 unique hours * 2 vars = 4 chunks
        assert_eq!(plan.chunks.len(), 4);
        assert!(plan.chunks[0].url.starts_with(&zarr_v3_store_base_url()));
        assert!(plan.estimated_total_bytes <= MAX_TOTAL_TRANSFER_BYTES);
    }
}
