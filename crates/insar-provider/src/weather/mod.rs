//! Native zero-middleman atmospheric & weather provider stack for EOStage.
//!
//! Connects directly to authoritative upstream object stores and APIs:
//! - Tier 1A: Google Cloud Public ARCO-ERA5 (Zarr v3, zero-auth HTTPS)
//! - Tier 1B: ECMWF Open Data IFS / AIFS (`.index` single-range GRIB2, zero-auth HTTPS)
//! - Tier 2:  Copernicus CDS API v2 (OGC API - Processes, optional `PRIVATE-TOKEN`)
//!
//! Includes a pure-Rust tropospheric delay physics kernel (`tropo_physics`) for
//! InSAR acquisition-time ZHD/ZWD/LOS diagnostics and GACOS cross-checking.

pub mod arco_era5;
pub mod catalog;
pub mod cds_v2;
pub mod ecmwf_open_data;
pub mod guardrails;
pub mod tropo_physics;

use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};

pub use guardrails::{
    MAX_AOI_SPAN_DEG, MAX_CHUNK_BYTES, MAX_EPOCHS, MAX_INDEX_BYTES, MAX_METADATA_BYTES,
    MAX_TOTAL_TRANSFER_BYTES,
};

/// Standard 37 ERA5 pressure levels (hPa), surface-to-stratosphere order.
pub const ERA5_PRESSURE_LEVELS_HPA: &[u16] = &[
    1000, 975, 950, 925, 900, 875, 850, 825, 800, 775, 750, 700, 650, 600, 550, 500, 450, 400, 350,
    300, 250, 225, 200, 175, 150, 125, 100, 70, 50, 30, 20, 10, 7, 5, 3, 2, 1,
];

/// Standard 14 ECMWF Open Data pressure levels (hPa).
pub const ECMWF_OPEN_DATA_PRESSURE_LEVELS_HPA: &[u16] = &[
    1000, 925, 850, 700, 600, 500, 400, 300, 250, 200, 150, 100, 50, 10,
];

/// Upstream provider tier in EOStage's progressive atmospheric stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherProviderTier {
    /// Tier 1A: Zero-auth Google Cloud Public ARCO-ERA5 (Zarr v3).
    ArcoEra5,
    /// Tier 1B: Zero-auth ECMWF Open Data IFS / AIFS (GRIB2 `.index` byte-range).
    EcmwfOpenData,
    /// Tier 2: Optional credentialed Copernicus CDS API v2 (OGC API - Processes).
    CdsApiV2,
}

/// Canonical EOStage atmospheric variable keys mapped across ARCO-ERA5, ECMWF Open Data, and CDS v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AtmosphericVariable {
    /// Total column water vapour (`kg m^-2`).
    Tcwv,
    /// Surface pressure (`Pa`).
    Sp,
    /// Mean sea level pressure (`Pa`).
    Msl,
    /// 2m temperature (`K`).
    T2m,
    /// 2m dewpoint temperature (`K`).
    D2m,
    /// Total precipitation (`m`).
    Tp,
    /// Geopotential at surface (`m^2 s^-2`).
    ZSfc,
    /// 37-level pressure-level geopotential (`m^2 s^-2`).
    ZPl,
    /// 37-level pressure-level temperature (`K`).
    TPl,
    /// 37-level pressure-level specific humidity (`kg kg^-1`).
    QPl,
}

impl AtmosphericVariable {
    pub const fn canonical_key(self) -> &'static str {
        match self {
            Self::Tcwv => "tcwv",
            Self::Sp => "sp",
            Self::Msl => "msl",
            Self::T2m => "t2m",
            Self::D2m => "d2m",
            Self::Tp => "tp",
            Self::ZSfc => "z_sfc",
            Self::ZPl => "z_pl",
            Self::TPl => "t_pl",
            Self::QPl => "q_pl",
        }
    }

    pub const fn arco_era5_name(self) -> &'static str {
        match self {
            Self::Tcwv => "total_column_water_vapour",
            Self::Sp => "surface_pressure",
            Self::Msl => "mean_sea_level_pressure",
            Self::T2m => "2m_temperature",
            Self::D2m => "2m_dewpoint_temperature",
            Self::Tp => "total_precipitation",
            Self::ZSfc => "geopotential_at_surface",
            Self::ZPl => "geopotential",
            Self::TPl => "temperature",
            Self::QPl => "specific_humidity",
        }
    }

    pub const fn ecmwf_short_name(self) -> &'static str {
        match self {
            Self::Tcwv => "tcwv",
            Self::Sp => "sp",
            Self::Msl => "msl",
            Self::T2m => "2t",
            Self::D2m => "2d",
            Self::Tp => "tp",
            Self::ZSfc => "z",
            Self::ZPl => "gh",
            Self::TPl => "t",
            Self::QPl => "q",
        }
    }

    pub const fn cds_variable_name(self) -> &'static str {
        match self {
            Self::Tcwv => "total_column_water_vapour",
            Self::Sp => "surface_pressure",
            Self::Msl => "mean_sea_level_pressure",
            Self::T2m => "2m_temperature",
            Self::D2m => "2m_dewpoint_temperature",
            Self::Tp => "total_precipitation",
            Self::ZSfc => "geopotential",
            Self::ZPl => "geopotential",
            Self::TPl => "temperature",
            Self::QPl => "specific_humidity",
        }
    }

    pub const fn is_pressure_level(self) -> bool {
        matches!(self, Self::ZPl | Self::TPl | Self::QPl)
    }

    pub const fn units(self) -> &'static str {
        match self {
            Self::Tcwv => "kg m^-2",
            Self::Sp | Self::Msl => "Pa",
            Self::T2m | Self::D2m | Self::TPl => "K",
            Self::Tp => "m",
            Self::ZSfc | Self::ZPl => "m^2 s^-2",
            Self::QPl => "kg kg^-1",
        }
    }

    /// Units published by Tier 1B ECMWF Open Data GRIB2 feeds.
    ///
    /// Note that ECMWF Open Data pressure-level geopotential height (`"gh"`, GRIB2 paramId 156)
    /// is published in geopotential meters (`"gpm"`), already divided by `G0_M_S2`, whereas
    /// ARCO-ERA5 and CDS v2 publish raw geopotential (`"m^2 s^-2"`). Call
    /// [`tropo_physics::geopotential_from_gpm`] before constructing [`tropo_physics::PressureLevelSample`].
    pub const fn ecmwf_units(self) -> &'static str {
        match self {
            Self::ZPl => "gpm",
            _ => self.units(),
        }
    }
}

/// Validated WGS84 Area of Interest bounding box (`[west, south, east, north]`).
/// Supports antimeridian-crossing boxes where `west > east`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AoiBbox {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl AoiBbox {
    pub fn new(west: f64, south: f64, east: f64, north: f64) -> Result<Self, WeatherError> {
        let _ = guardrails::validate_aoi_span(west, south, east, north)?;
        Ok(Self {
            west,
            south,
            east,
            north,
        })
    }

    pub fn from_array(bbox: [f64; 4]) -> Result<Self, WeatherError> {
        Self::new(bbox[0], bbox[1], bbox[2], bbox[3])
    }

    pub const fn to_array(self) -> [f64; 4] {
        [self.west, self.south, self.east, self.north]
    }

    /// Returns `[north, west, south, east]` order used by Copernicus CDS API v2 `area`.
    /// When the AOI crosses the antimeridian (`west > east`), unwraps `east` to `east + 360.0`
    /// so MARS / CDS receives a monotonically increasing `[west, east]` span.
    pub fn to_cds_nwse(self) -> [f64; 4] {
        let east = if self.west > self.east {
            self.east + 360.0
        } else {
            self.east
        };
        [self.north, self.west, self.south, east]
    }

    /// Returns `(center_lat, center_lon)` in WGS84 degrees, wrapping longitude cleanly
    /// across the antimeridian when `west > east`.
    pub fn centroid(self) -> (f64, f64) {
        let lat = 0.5 * (self.south + self.north);
        let lon = if self.east >= self.west {
            0.5 * (self.west + self.east)
        } else {
            let span = (180.0 - self.west) + (self.east + 180.0);
            let shifted = self.west + 0.5 * span;
            if shifted > 180.0 {
                shifted - 360.0
            } else {
                shifted
            }
        };
        (lat, lon)
    }
}

/// Validated SAR acquisition timestamp in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AcquisitionEpoch {
    pub utc: DateTime<Utc>,
}

impl AcquisitionEpoch {
    /// Parses RFC 3339 (`2025-07-14T13:21:42Z`) or compact SAR manifest timestamps
    /// (`20250714T132142Z` / `20250714T132142`).
    pub fn parse(raw: &str) -> Result<Self, WeatherError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(WeatherError::InvalidRequest(
                "acquisition epoch timestamp must not be empty".to_owned(),
            ));
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
            return Ok(Self {
                utc: dt.with_timezone(&Utc),
            });
        }
        let compact = trimmed.strip_suffix('Z').unwrap_or(trimmed);
        for fmt in ["%Y%m%dT%H%M%S", "%Y-%m-%dT%H:%M:%S"] {
            if let Ok(naive) = NaiveDateTime::parse_from_str(compact, fmt) {
                return Ok(Self {
                    utc: naive.and_utc(),
                });
            }
        }
        Err(WeatherError::InvalidRequest(format!(
            "unrecognized acquisition UTC timestamp '{trimmed}' (expected RFC3339 or YYYYMMDDTHHMMSSZ)"
        )))
    }
}

/// Canonical request contract for acquisition-time atmospheric soundings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AtmosphericSoundingRequest {
    /// `[west, south, east, north]` in WGS84 degrees.
    pub bbox: [f64; 4],
    /// Acquisition timestamps in RFC 3339 or `YYYYMMDDTHHMMSSZ`.
    pub acquisition_epochs_utc: Vec<String>,
    /// Requested canonical atmospheric variables.
    pub variables: Vec<AtmosphericVariable>,
    /// Optional subset of pressure levels (hPa) when pressure-level variables are requested.
    pub pressure_levels_hpa: Option<Vec<u16>>,
    /// Optional radar incidence angle (degrees) for LOS tropospheric projection.
    pub incidence_angle_deg: Option<f64>,
    /// Optional explicit provider tier override.
    pub preferred_tier: Option<WeatherProviderTier>,
}

impl AtmosphericSoundingRequest {
    /// Validates AOI bounds, quotas, timestamps, variables, pressure levels, and incidence angle.
    pub fn validate(&self) -> Result<(AoiBbox, Vec<AcquisitionEpoch>), WeatherError> {
        let aoi = AoiBbox::from_array(self.bbox)?;
        guardrails::validate_epoch_count(self.acquisition_epochs_utc.len())?;

        let mut epochs = Vec::with_capacity(self.acquisition_epochs_utc.len());
        for raw in &self.acquisition_epochs_utc {
            epochs.push(AcquisitionEpoch::parse(raw)?);
        }

        if self.variables.is_empty() {
            return Err(WeatherError::InvalidRequest(
                "at least one atmospheric variable is required".to_owned(),
            ));
        }

        if let Some(levels) = &self.pressure_levels_hpa {
            if levels.is_empty() {
                return Err(WeatherError::InvalidRequest(
                    "pressure_levels_hpa must not be empty when specified".to_owned(),
                ));
            }
            for &level in levels {
                if !ERA5_PRESSURE_LEVELS_HPA.contains(&level) {
                    return Err(WeatherError::InvalidRequest(format!(
                        "unsupported ERA5 pressure level: {level} hPa"
                    )));
                }
            }
        }

        if let Some(angle) = self.incidence_angle_deg {
            if !angle.is_finite() || !(0.0..85.0).contains(&angle) {
                return Err(WeatherError::InvalidRequest(format!(
                    "incidence_angle_deg must lie in [0, 85), got {angle}"
                )));
            }
        }

        Ok((aoi, epochs))
    }
}

/// Routes a single acquisition epoch to the appropriate zero-auth Tier 1 provider
/// (unless an explicit `preferred_tier` override is specified).
///
/// Epochs at or before `arco_era5t_stop` (default `now - 6 days`) route to `ArcoEra5`;
/// near-real-time and upcoming forecast epochs route to `EcmwfOpenData`.
pub fn select_provider_tier_for_epoch(
    epoch: DateTime<Utc>,
    now: DateTime<Utc>,
    arco_era5t_stop: Option<DateTime<Utc>>,
    preferred: Option<WeatherProviderTier>,
) -> WeatherProviderTier {
    if let Some(tier) = preferred {
        return tier;
    }
    let cutoff = arco_era5t_stop.unwrap_or_else(|| now - Duration::days(6));
    if epoch <= cutoff {
        WeatherProviderTier::ArcoEra5
    } else {
        WeatherProviderTier::EcmwfOpenData
    }
}

/// Error type for all native weather provider operations.
#[derive(Debug, thiserror::Error)]
pub enum WeatherError {
    #[error("invalid weather request: {0}")]
    InvalidRequest(String),

    #[error("weather quota exceeded for {metric}: actual {actual} exceeds limit {limit}")]
    QuotaExceeded {
        metric: &'static str,
        limit: String,
        actual: String,
    },

    #[error("weather security violation: {0}")]
    SecurityViolation(String),

    #[error("failed to parse weather store metadata: {0}")]
    MetadataParse(String),

    #[error("failed to parse ECMWF index: {0}")]
    IndexParse(String),

    #[error("tropospheric physics error: {0}")]
    PhysicsError(String),

    #[error(
        "Copernicus CDS licence acceptance required for '{dataset_id}' ({licence_url}): {message}"
    )]
    CdsLicenceRequired {
        dataset_id: String,
        licence_url: String,
        message: String,
    },

    #[error("Copernicus CDS job '{job_id}' ended with status '{status}': {message}")]
    CdsJobFailed {
        job_id: String,
        status: String,
        message: String,
    },

    #[error("upstream weather service returned HTTP {status}: {message}")]
    HttpStatus { status: u16, message: String },

    #[error("weather response exceeded limit of {limit_bytes} bytes")]
    ResponseTooLarge {
        limit_bytes: usize,
        actual_bytes: Option<usize>,
    },

    #[error("weather transport error: {0}")]
    Transport(String),

    #[error("weather request timed out: {0}")]
    Timeout(String),

    #[error("weather request was cancelled")]
    Cancelled,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc3339_and_compact_sar_epochs() {
        let a = AcquisitionEpoch::parse("2025-07-14T13:21:42Z").unwrap();
        let b = AcquisitionEpoch::parse("20250714T132142Z").unwrap();
        let c = AcquisitionEpoch::parse("20250714T132142").unwrap();
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert!(AcquisitionEpoch::parse("not-a-date").is_err());
    }

    #[test]
    fn routes_historical_epochs_to_arco_and_recent_to_ecmwf_open_data() {
        let now = AcquisitionEpoch::parse("2026-12-31T12:00:00Z").unwrap().utc;
        let historical = AcquisitionEpoch::parse("2026-12-20T06:00:00Z").unwrap().utc;
        let near_realtime = AcquisitionEpoch::parse("2026-12-30T06:00:00Z").unwrap().utc;
        let forecast = AcquisitionEpoch::parse("2027-01-03T00:00:00Z").unwrap().utc;

        assert_eq!(
            select_provider_tier_for_epoch(historical, now, None, None),
            WeatherProviderTier::ArcoEra5
        );
        assert_eq!(
            select_provider_tier_for_epoch(near_realtime, now, None, None),
            WeatherProviderTier::EcmwfOpenData
        );
        assert_eq!(
            select_provider_tier_for_epoch(forecast, now, None, None),
            WeatherProviderTier::EcmwfOpenData
        );
        assert_eq!(
            select_provider_tier_for_epoch(
                historical,
                now,
                None,
                Some(WeatherProviderTier::CdsApiV2)
            ),
            WeatherProviderTier::CdsApiV2
        );
    }

    #[test]
    fn validates_sounding_request_contract_and_antimeridian_cds_area() {
        let req = AtmosphericSoundingRequest {
            bbox: [-122.5, 37.2, -121.8, 37.9],
            acquisition_epochs_utc: vec!["2025-07-14T13:21:42Z".to_owned()],
            variables: vec![AtmosphericVariable::Sp, AtmosphericVariable::Tcwv],
            pressure_levels_hpa: Some(vec![1000, 850, 500]),
            incidence_angle_deg: Some(38.5),
            preferred_tier: None,
        };
        let (aoi, epochs) = req.validate().unwrap();
        assert_eq!(aoi.to_cds_nwse(), [37.9, -122.5, 37.2, -121.8]);
        assert_eq!(epochs.len(), 1);

        // Antimeridian AOI (Fiji) unwraps east to east + 360.0 for CDS/MARS
        let fiji = AoiBbox::new(178.5, -18.0, -179.0, -16.5).unwrap();
        assert_eq!(fiji.to_cds_nwse(), [-16.5, 178.5, -18.0, 181.0]);

        // ECMWF Open Data ZPl uses gpm while ERA5/CDS ZPl uses m^2 s^-2
        assert_eq!(AtmosphericVariable::ZPl.units(), "m^2 s^-2");
        assert_eq!(AtmosphericVariable::ZPl.ecmwf_units(), "gpm");
        assert_eq!(AtmosphericVariable::TPl.ecmwf_units(), "K");
    }
}
