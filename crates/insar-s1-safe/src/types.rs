use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;

/// Sentinel-1 mission platform identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Platform {
    S1A,
    S1B,
    S1C,
    S1D,
}

impl Platform {
    pub fn parse(raw: &str) -> Result<Self, S1SafeError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "S1A" | "SENTINEL-1A" | "SENTINEL1A" => Ok(Self::S1A),
            "S1B" | "SENTINEL-1B" | "SENTINEL1B" => Ok(Self::S1B),
            "S1C" | "SENTINEL-1C" | "SENTINEL1C" => Ok(Self::S1C),
            "S1D" | "SENTINEL-1D" | "SENTINEL1D" => Ok(Self::S1D),
            _ => Err(S1SafeError::UnsupportedPlatform {
                raw: raw.trim().to_string(),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::S1A => "S1A",
            Self::S1B => "S1B",
            Self::S1C => "S1C",
            Self::S1D => "S1D",
        }
    }

    pub fn mission_label(self) -> &'static str {
        match self {
            Self::S1A => "Sentinel-1A",
            Self::S1B => "Sentinel-1B",
            Self::S1C => "Sentinel-1C",
            Self::S1D => "Sentinel-1D",
        }
    }

    pub fn lower_str(self) -> &'static str {
        match self {
            Self::S1A => "s1a",
            Self::S1B => "s1b",
            Self::S1C => "s1c",
            Self::S1D => "s1d",
        }
    }

    pub fn platform_number(self) -> &'static str {
        match self {
            Self::S1A => "A",
            Self::S1B => "B",
            Self::S1C => "C",
            Self::S1D => "D",
        }
    }

    pub fn nssdc_id(self) -> &'static str {
        match self {
            Self::S1A => "2014-016A",
            Self::S1B => "2016-025A",
            Self::S1C => "2024-235A",
            Self::S1D => "2025-251A",
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Sentinel-1 Interferometric Wide (IW) swath identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Subswath {
    IW1,
    IW2,
    IW3,
}

impl Subswath {
    pub fn parse(raw: &str) -> Result<Self, S1SafeError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "IW1" => Ok(Self::IW1),
            "IW2" => Ok(Self::IW2),
            "IW3" => Ok(Self::IW3),
            _ => Err(S1SafeError::UnsupportedSubswath {
                raw: raw.trim().to_string(),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::IW1 => "IW1",
            Self::IW2 => "IW2",
            Self::IW3 => "IW3",
        }
    }

    pub fn lower_str(self) -> &'static str {
        match self {
            Self::IW1 => "iw1",
            Self::IW2 => "iw2",
            Self::IW3 => "iw3",
        }
    }
}

impl fmt::Display for Subswath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Sentinel-1 SLC polarization channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Polarization {
    VV,
    VH,
    HH,
    HV,
}

impl Polarization {
    pub fn parse(raw: &str) -> Result<Self, S1SafeError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "VV" => Ok(Self::VV),
            "VH" => Ok(Self::VH),
            "HH" => Ok(Self::HH),
            "HV" => Ok(Self::HV),
            _ => Err(S1SafeError::UnsupportedPolarization {
                raw: raw.trim().to_string(),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::VV => "VV",
            Self::VH => "VH",
            Self::HH => "HH",
            Self::HV => "HV",
        }
    }

    pub fn lower_str(self) -> &'static str {
        match self {
            Self::VV => "vv",
            Self::VH => "vh",
            Self::HH => "hh",
            Self::HV => "hv",
        }
    }
}

/// ESA Sentinel-1 L1 SLC polarization class code synchronized between `.SAFE` name and `manifest.safe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PolarizationClass {
    /// Dual-pol vertical (`VV` + `VH`).
    SdV,
    /// Single-pol vertical (`VV` or `VH` only).
    SsV,
    /// Dual-pol horizontal (`HH` + `HV`).
    SdH,
    /// Single-pol horizontal (`HH` or `HV` only).
    SsH,
}

impl PolarizationClass {
    /// Derives the ESA polarization class from the set of emitted polarizations.
    pub fn from_polarizations<'a>(
        pols: impl IntoIterator<Item = &'a Polarization>,
    ) -> Result<Self, S1SafeError> {
        let mut has_vv = false;
        let mut has_vh = false;
        let mut has_hh = false;
        let mut has_hv = false;
        for pol in pols {
            match pol {
                Polarization::VV => has_vv = true,
                Polarization::VH => has_vh = true,
                Polarization::HH => has_hh = true,
                Polarization::HV => has_hv = true,
            }
        }
        let has_v = has_vv || has_vh;
        let has_h = has_hh || has_hv;
        match (has_v, has_h) {
            (false, false) => Err(S1SafeError::EmptyInput),
            (true, true) => Err(S1SafeError::IncompatibleBurstGroup {
                field: "polarization_class".to_string(),
                expected: "homogeneous V-pol (VV/VH) or H-pol (HH/HV)".to_string(),
                actual: "mixed V and H polarizations".to_string(),
            }),
            (true, false) => Ok(if has_vv && has_vh {
                Self::SdV
            } else {
                Self::SsV
            }),
            (false, true) => Ok(if has_hh && has_hv {
                Self::SdH
            } else {
                Self::SsH
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SdV => "1SDV",
            Self::SsV => "1SSV",
            Self::SdH => "1SDH",
            Self::SsH => "1SSH",
        }
    }
}

impl fmt::Display for PolarizationClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for Polarization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Orbit pass direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PassDirection {
    Ascending,
    Descending,
}

impl PassDirection {
    pub fn parse(raw: &str) -> Result<Self, S1SafeError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ASCENDING" | "ASC" => Ok(Self::Ascending),
            "DESCENDING" | "DESC" => Ok(Self::Descending),
            _ => Err(S1SafeError::UnsupportedPassDirection {
                raw: raw.trim().to_string(),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ascending => "Ascending",
            Self::Descending => "Descending",
        }
    }
}

impl fmt::Display for PassDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Geographic coordinate in WGS84 degrees (longitude, latitude).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeoPoint {
    pub lon: f64,
    pub lat: f64,
}

impl GeoPoint {
    pub fn haversine_km(self, other: Self) -> f64 {
        const EARTH_RADIUS_KM: f64 = 6_371.008_8;
        let lat1 = self.lat.to_radians();
        let lat2 = other.lat.to_radians();
        let dlat = (other.lat - self.lat).to_radians();
        let dlon = (other.lon - self.lon).to_radians();
        let sin_dlat = (dlat * 0.5).sin();
        let sin_dlon = (dlon * 0.5).sin();
        let a = sin_dlat * sin_dlat + lat1.cos() * lat2.cos() * sin_dlon * sin_dlon;
        let c = 2.0 * a.clamp(0.0, 1.0).sqrt().asin();
        EARTH_RADIUS_KM * c
    }
}

/// UTC timestamp stored as integer microseconds since the Unix epoch (1970-01-01T00:00:00Z).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UtcTimestamp {
    epoch_micros: i64,
}

impl UtcTimestamp {
    pub const fn from_epoch_micros(epoch_micros: i64) -> Self {
        Self { epoch_micros }
    }

    pub const fn epoch_micros(self) -> i64 {
        self.epoch_micros
    }

    /// Parses either extended ISO-8601 (`YYYY-MM-DDTHH:MM:SS(.frac)?Z?`)
    /// or compact ASF timestamp (`YYYYMMDDTHHMMSS`).
    pub fn parse(raw: &str) -> Result<Self, S1SafeError> {
        let s = raw.trim();
        if s.len() == 15 && s.as_bytes().get(8) == Some(&b'T') {
            return Self::parse_compact(s);
        }
        Self::parse_iso8601(s)
    }

    fn parse_compact(s: &str) -> Result<Self, S1SafeError> {
        let year = parse_u32_field(s, 0..4, "year")? as i32;
        let month = parse_u32_field(s, 4..6, "month")?;
        let day = parse_u32_field(s, 6..8, "day")?;
        let hour = parse_u32_field(s, 9..11, "hour")?;
        let minute = parse_u32_field(s, 11..13, "minute")?;
        let second = parse_u32_field(s, 13..15, "second")?;
        Self::from_ymdhms_micros(s, year, month, day, hour, minute, second, 0)
    }

    fn parse_iso8601(s: &str) -> Result<Self, S1SafeError> {
        let trimmed = s
            .strip_suffix('Z')
            .or_else(|| s.strip_suffix('z'))
            .unwrap_or(s);
        if trimmed.len() < 19 {
            return Err(S1SafeError::InvalidTimestamp {
                raw: s.to_string(),
                reason: "expected YYYY-MM-DDTHH:MM:SS format".to_string(),
            });
        }
        let bytes = trimmed.as_bytes();
        if bytes[4] != b'-'
            || bytes[7] != b'-'
            || (bytes[10] != b'T' && bytes[10] != b' ')
            || bytes[13] != b':'
            || bytes[16] != b':'
        {
            return Err(S1SafeError::InvalidTimestamp {
                raw: s.to_string(),
                reason: "invalid ISO-8601 delimiter positions".to_string(),
            });
        }
        let year = parse_u32_field(trimmed, 0..4, "year")? as i32;
        let month = parse_u32_field(trimmed, 5..7, "month")?;
        let day = parse_u32_field(trimmed, 8..10, "day")?;
        let hour = parse_u32_field(trimmed, 11..13, "hour")?;
        let minute = parse_u32_field(trimmed, 14..16, "minute")?;
        let second = parse_u32_field(trimmed, 17..19, "second")?;

        let micros = if trimmed.len() > 19 {
            if bytes[19] != b'.' {
                return Err(S1SafeError::InvalidTimestamp {
                    raw: s.to_string(),
                    reason: "unexpected trailing characters after seconds".to_string(),
                });
            }
            let frac = &trimmed[20..];
            if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return Err(S1SafeError::InvalidTimestamp {
                    raw: s.to_string(),
                    reason: "fractional seconds must be ASCII digits".to_string(),
                });
            }
            let mut val: u32 = 0;
            let mut digits_taken = 0usize;
            for b in frac.bytes().take(6) {
                val = val * 10 + u32::from(b - b'0');
                digits_taken += 1;
            }
            for _ in digits_taken..6 {
                val *= 10;
            }
            val
        } else {
            0
        };

        Self::from_ymdhms_micros(s, year, month, day, hour, minute, second, micros)
    }

    #[allow(clippy::too_many_arguments)]
    fn from_ymdhms_micros(
        raw: &str,
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
        micros: u32,
    ) -> Result<Self, S1SafeError> {
        if !(1..=12).contains(&month) {
            return Err(S1SafeError::InvalidTimestamp {
                raw: raw.to_string(),
                reason: format!("month out of range: {month}"),
            });
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return Err(S1SafeError::InvalidTimestamp {
                raw: raw.to_string(),
                reason: format!("day out of range for {year:04}-{month:02}: {day}"),
            });
        }
        if hour > 23 || minute > 59 || second > 59 || micros >= 1_000_000 {
            return Err(S1SafeError::InvalidTimestamp {
                raw: raw.to_string(),
                reason: "time-of-day field out of range".to_string(),
            });
        }
        let days = days_from_civil(year, month, day);
        let total_secs = days
            .checked_mul(86_400)
            .and_then(|d| d.checked_add(i64::from(hour) * 3_600))
            .and_then(|d| d.checked_add(i64::from(minute) * 60))
            .and_then(|d| d.checked_add(i64::from(second)))
            .ok_or_else(|| S1SafeError::InvalidTimestamp {
                raw: raw.to_string(),
                reason: "timestamp seconds overflow".to_string(),
            })?;
        let epoch_micros = total_secs
            .checked_mul(1_000_000)
            .and_then(|s| s.checked_add(i64::from(micros)))
            .ok_or_else(|| S1SafeError::InvalidTimestamp {
                raw: raw.to_string(),
                reason: "timestamp microseconds overflow".to_string(),
            })?;
        Ok(Self { epoch_micros })
    }

    /// Returns `(self - earlier)` in seconds as `f64`.
    pub fn seconds_since(self, earlier: Self) -> f64 {
        let diff_micros = i128::from(self.epoch_micros) - i128::from(earlier.epoch_micros);
        (diff_micros as f64) / 1_000_000.0
    }

    /// Adds a finite offset in seconds (rounded to nearest microsecond).
    pub fn add_seconds(self, secs: f64) -> Result<Self, S1SafeError> {
        if !secs.is_finite() {
            return Err(S1SafeError::InvalidTimestamp {
                raw: secs.to_string(),
                reason: "timestamp offset seconds must be finite".to_string(),
            });
        }
        let delta_f64 = (secs * 1_000_000.0).round();
        if !delta_f64.is_finite() || delta_f64 < (i64::MIN as f64) || delta_f64 > (i64::MAX as f64)
        {
            return Err(S1SafeError::overflow("UtcTimestamp::add_seconds"));
        }
        let delta_micros = delta_f64 as i64;
        let epoch_micros = self
            .epoch_micros
            .checked_add(delta_micros)
            .ok_or_else(|| S1SafeError::overflow("UtcTimestamp::add_seconds"))?;
        Ok(Self { epoch_micros })
    }

    /// Formats as `YYYY-MM-DDTHH:MM:SS.ffffff`.
    pub fn format_iso_micros(self) -> String {
        let (y, m, d, hh, mm, ss, us) = self.to_ymdhms_micros();
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{us:06}")
    }

    /// Formats as compact uppercase UTC (`YYYYMMDDTHHMMSS`).
    pub fn format_compact_utc(self) -> String {
        let (y, m, d, hh, mm, ss, _) = self.to_ymdhms_micros();
        format!("{y:04}{m:02}{d:02}T{hh:02}{mm:02}{ss:02}")
    }

    /// Formats as TIFF `DateTime` (`YYYY:MM:DD HH:MM:SS`).
    pub fn format_tiff_datetime(self) -> String {
        let (y, m, d, hh, mm, ss, _) = self.to_ymdhms_micros();
        format!("{y:04}:{m:02}:{d:02} {hh:02}:{mm:02}:{ss:02}")
    }

    fn to_ymdhms_micros(self) -> (i32, u32, u32, u32, u32, u32, u32) {
        let total_secs = self.epoch_micros.div_euclid(1_000_000);
        let micros = self.epoch_micros.rem_euclid(1_000_000) as u32;
        let days = total_secs.div_euclid(86_400);
        let secs_of_day = total_secs.rem_euclid(86_400) as u32;
        let hh = secs_of_day / 3_600;
        let mm = (secs_of_day % 3_600) / 60;
        let ss = secs_of_day % 60;
        let (y, m, d) = civil_from_days(days);
        (y, m, d, hh, mm, ss, micros)
    }
}

impl fmt::Display for UtcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_iso_micros())
    }
}

fn parse_u32_field(
    s: &str,
    range: std::ops::Range<usize>,
    field: &str,
) -> Result<u32, S1SafeError> {
    let slice = s.get(range).ok_or_else(|| S1SafeError::InvalidTimestamp {
        raw: s.to_string(),
        reason: format!("missing {field}"),
    })?;
    slice
        .parse::<u32>()
        .map_err(|_| S1SafeError::InvalidTimestamp {
            raw: s.to_string(),
            reason: format!("invalid numeric {field} '{slice}'"),
        })
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days conversion relative to 1970-01-01.
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's days-to-civil conversion relative to 1970-01-01.
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u32, d as u32)
}

/// Canonical parsed components of an ASF Sentinel-1 SLC-BURST identifier.
///
/// Supports both generic `S1_<relBurstId>_<IWn>_<YYYYMMDDTHHMMSS>_<POL>_<HASH>-BURST`
/// and mission-specific `S1A`/`S1B`/`S1C`/`S1D` prefixes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedBurstId {
    pub canonical_id: String,
    pub platform_hint: Option<Platform>,
    pub relative_burst_id: u32,
    pub subswath: Subswath,
    pub acquisition_timestamp_raw: String,
    pub acquisition_timestamp: UtcTimestamp,
    pub polarization: Polarization,
    pub burst_hash: String,
}

impl ParsedBurstId {
    pub fn parse(raw: &str) -> Result<Self, S1SafeError> {
        let trimmed = raw.trim();
        let without_suffix = trimmed
            .strip_suffix("-BURST")
            .or_else(|| trimmed.strip_suffix("-burst"))
            .ok_or_else(|| S1SafeError::InvalidBurstId {
                raw: trimmed.to_string(),
                reason: "expected '-BURST' suffix".to_string(),
            })?;

        let parts: Vec<&str> = without_suffix.split('_').collect();
        if parts.len() != 6 {
            return Err(S1SafeError::InvalidBurstId {
                raw: trimmed.to_string(),
                reason: format!(
                    "expected 6 '_' separated tokens before '-BURST', got {}",
                    parts.len()
                ),
            });
        }

        let prefix_upper = parts[0].to_ascii_uppercase();
        let platform_hint = match prefix_upper.as_str() {
            "S1" => None,
            "S1A" => Some(Platform::S1A),
            "S1B" => Some(Platform::S1B),
            "S1C" => Some(Platform::S1C),
            "S1D" => Some(Platform::S1D),
            _ => {
                return Err(S1SafeError::InvalidBurstId {
                    raw: trimmed.to_string(),
                    reason: format!("unsupported mission prefix '{}'", parts[0]),
                });
            }
        };

        let relative_burst_id =
            parts[1]
                .parse::<u32>()
                .map_err(|_| S1SafeError::InvalidBurstId {
                    raw: trimmed.to_string(),
                    reason: format!("invalid relative burst ID '{}'", parts[1]),
                })?;
        let subswath = Subswath::parse(parts[2])?;
        let acquisition_timestamp_raw = parts[3].to_ascii_uppercase();
        let acquisition_timestamp = UtcTimestamp::parse(&acquisition_timestamp_raw)?;
        let polarization = Polarization::parse(parts[4])?;
        let burst_hash = parts[5].to_ascii_uppercase();
        if burst_hash.is_empty() || !burst_hash.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(S1SafeError::InvalidBurstId {
                raw: trimmed.to_string(),
                reason: format!("invalid burst hash token '{}'", parts[5]),
            });
        }

        let canonical_prefix = platform_hint.map_or("S1", Platform::as_str);
        let canonical_id = format!(
            "{canonical_prefix}_{relative_burst_id:06}_{}_{acquisition_timestamp_raw}_{}_{burst_hash}-BURST",
            subswath.as_str(),
            polarization.as_str()
        );

        Ok(Self {
            canonical_id,
            platform_hint,
            relative_burst_id,
            subswath,
            acquisition_timestamp_raw,
            acquisition_timestamp,
            polarization,
            burst_hash,
        })
    }
}

/// Canonical grouping key for stitching bursts into a single ESA measurement swath file.
///
/// For cross-equator Ascending datatakes, `absolute_orbit` is anchored to the earliest burst's
/// orbit number (`O`) while contiguous post-ANX bursts at `O + 1` share the same group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BurstGroupKey {
    pub platform: Platform,
    pub absolute_orbit: u32,
    pub mission_data_take_id: u32,
    pub subswath: Subswath,
    pub polarization: Polarization,
}

impl BurstGroupKey {
    /// Returns the datatake/swath/polarization identity shared across a cross-equator ANX rollover.
    pub const fn datatake_key(&self) -> (Platform, u32, Subswath, Polarization) {
        (
            self.platform,
            self.mission_data_take_id,
            self.subswath,
            self.polarization,
        )
    }
}

impl fmt::Display for BurstGroupKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}/orb{}/dt{}/{}/{}",
            self.platform,
            self.absolute_orbit,
            self.mission_data_take_id,
            self.subswath,
            self.polarization
        )
    }
}
