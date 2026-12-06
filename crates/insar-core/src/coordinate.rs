use serde::{Deserialize, Serialize};
use std::fmt;

pub const MIN_COORDINATE_PRECISION_M: f64 = 0.01;
pub const MAX_COORDINATE_PRECISION_M: f64 = 1_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinateFormat {
    Dd,
    Dms,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinateAxisOrder {
    LonLat,
    LatLon,
}

impl CoordinateAxisOrder {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LonLat => "lon_lat",
            Self::LatLon => "lat_lon",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoordinateCrs {
    Wgs84,
    Cgcs2000,
}

impl CoordinateCrs {
    pub fn parse(raw: &str) -> Result<Self, CoordinateInputError> {
        match raw {
            "EPSG:4326" => Ok(Self::Wgs84),
            "EPSG:4490" => Ok(Self::Cgcs2000),
            _ => Err(CoordinateInputError::UnsupportedCrs),
        }
    }

    pub const fn as_epsg(self) -> &'static str {
        match self {
            Self::Wgs84 => "EPSG:4326",
            Self::Cgcs2000 => "EPSG:4490",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCoordinateConvertInput {
    pub coordinate: [String; 2],
    pub format: CoordinateFormat,
    pub source_crs: String,
    pub source_axis_order: CoordinateAxisOrder,
    pub target_crs: String,
    pub target_axis_order: CoordinateAxisOrder,
    pub requested_precision_m: f64,
}

#[derive(Clone, Debug)]
pub struct ValidatedCoordinateInput {
    pub input: AgentCoordinateConvertInput,
    pub source_crs: CoordinateCrs,
    pub target_crs: CoordinateCrs,
    pub longitude: f64,
    pub latitude: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoordinateInputError {
    InvalidCoordinate,
    UnsupportedCrs,
    InvalidPrecision,
}

impl CoordinateInputError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidCoordinate => "COORDINATE_INPUT_INVALID",
            Self::UnsupportedCrs => "COORDINATE_CRS_UNSUPPORTED",
            Self::InvalidPrecision => "COORDINATE_PRECISION_INVALID",
        }
    }
}

impl fmt::Display for CoordinateInputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for CoordinateInputError {}

impl AgentCoordinateConvertInput {
    pub fn validate(&self) -> Result<ValidatedCoordinateInput, CoordinateInputError> {
        if !self.requested_precision_m.is_finite()
            || !(MIN_COORDINATE_PRECISION_M..=MAX_COORDINATE_PRECISION_M)
                .contains(&self.requested_precision_m)
        {
            return Err(CoordinateInputError::InvalidPrecision);
        }
        let source_crs = CoordinateCrs::parse(&self.source_crs)?;
        let target_crs = CoordinateCrs::parse(&self.target_crs)?;
        let first = match self.format {
            CoordinateFormat::Dd => parse_decimal_degrees(
                &self.coordinate[0],
                match self.source_axis_order {
                    CoordinateAxisOrder::LonLat => 180.0,
                    CoordinateAxisOrder::LatLon => 90.0,
                },
            ),
            CoordinateFormat::Dms => parse_dms(
                &self.coordinate[0],
                hemisphere_axis(self.source_axis_order, true),
            ),
        }
        .ok_or(CoordinateInputError::InvalidCoordinate)?;
        let second = match self.format {
            CoordinateFormat::Dd => parse_decimal_degrees(
                &self.coordinate[1],
                match self.source_axis_order {
                    CoordinateAxisOrder::LonLat => 90.0,
                    CoordinateAxisOrder::LatLon => 180.0,
                },
            ),
            CoordinateFormat::Dms => parse_dms(
                &self.coordinate[1],
                hemisphere_axis(self.source_axis_order, false),
            ),
        }
        .ok_or(CoordinateInputError::InvalidCoordinate)?;
        let (longitude, latitude) = match self.source_axis_order {
            CoordinateAxisOrder::LonLat => (first, second),
            CoordinateAxisOrder::LatLon => (second, first),
        };
        if !longitude.is_finite()
            || !latitude.is_finite()
            || !(-180.0..=180.0).contains(&longitude)
            || !(-90.0..=90.0).contains(&latitude)
        {
            return Err(CoordinateInputError::InvalidCoordinate);
        }
        Ok(ValidatedCoordinateInput {
            input: self.clone(),
            source_crs,
            target_crs,
            longitude,
            latitude,
        })
    }
}

const fn hemisphere_axis(order: CoordinateAxisOrder, first: bool) -> HemisphereAxis {
    match (order, first) {
        (CoordinateAxisOrder::LonLat, true) | (CoordinateAxisOrder::LatLon, false) => {
            HemisphereAxis::Longitude
        }
        (CoordinateAxisOrder::LonLat, false) | (CoordinateAxisOrder::LatLon, true) => {
            HemisphereAxis::Latitude
        }
    }
}

#[derive(Clone, Copy)]
enum HemisphereAxis {
    Longitude,
    Latitude,
}

fn parse_decimal_degrees(raw: &str, max_abs: f64) -> Option<f64> {
    let text = raw.trim();
    if text.is_empty() || text.len() > 64 || !text.is_ascii() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        index += 1;
    }
    let mut digits = 0;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
        digits += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let fraction_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == fraction_start {
            return None;
        }
    }
    if digits == 0 || index != bytes.len() || decimal_magnitude_exceeds(text, max_abs) {
        return None;
    }
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn decimal_magnitude_exceeds(text: &str, max_abs: f64) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let whole = whole.trim_start_matches('0');
    let limit_text = (max_abs as u64).to_string();
    if whole.len() > limit_text.len() {
        return true;
    }
    if whole.len() == limit_text.len() && whole > limit_text.as_str() {
        return true;
    }
    whole == limit_text.as_str() && fraction.bytes().any(|byte| byte != b'0')
}

fn find_dms_marker(text: &str, markers: &[char]) -> Option<(usize, usize)> {
    text.char_indices()
        .find(|(_, character)| markers.contains(character))
        .map(|(index, character)| (index, character.len_utf8()))
}

fn parse_dms(raw: &str, axis: HemisphereAxis) -> Option<f64> {
    let text = raw.trim();
    if text.is_empty() || text.len() > 128 {
        return None;
    }
    let mut body = text;
    let hemisphere = body.chars().last()?;
    if !matches!(hemisphere, 'N' | 'S' | 'E' | 'W' | 'n' | 's' | 'e' | 'w') {
        return None;
    }
    body = body[..body.len() - 1].trim();
    if body.is_empty() {
        return None;
    }
    let hemisphere = hemisphere.to_ascii_uppercase();
    let valid_hemisphere = match axis {
        HemisphereAxis::Longitude => matches!(hemisphere, 'E' | 'W'),
        HemisphereAxis::Latitude => matches!(hemisphere, 'N' | 'S'),
    };
    if !valid_hemisphere {
        return None;
    }

    let degree_count = body
        .chars()
        .filter(|character| matches!(character, '°' | 'º' | '˚'))
        .count();
    let minute_count = body
        .chars()
        .filter(|character| matches!(character, '′' | '’' | '\''))
        .count();
    let second_count = body
        .chars()
        .filter(|character| matches!(character, '″' | '”' | '"'))
        .count();
    let colon_count = body.bytes().filter(|byte| *byte == b':').count();
    let symbolic = degree_count + minute_count + second_count > 0;
    if (symbolic && (colon_count != 0 || (degree_count, minute_count, second_count) != (1, 1, 1)))
        || (!symbolic && colon_count != 2)
    {
        return None;
    }

    let (degrees_text, minutes_text, seconds_text) = if symbolic {
        let (degree_start, degree_len) = find_dms_marker(body, &['°', 'º', '˚'])?;
        let degree_end = degree_start + degree_len;
        let (minute_relative, minute_len) =
            find_dms_marker(&body[degree_end..], &['′', '’', '\''])?;
        let minute_start = degree_end + minute_relative;
        let minute_end = minute_start + minute_len;
        let (second_relative, second_len) = find_dms_marker(&body[minute_end..], &['″', '”', '"'])?;
        let second_start = minute_end + second_relative;
        let second_end = second_start + second_len;
        if !body[second_end..].trim().is_empty() {
            return None;
        }
        (
            body[..degree_start].trim(),
            body[degree_end..minute_start].trim(),
            body[minute_end..second_start].trim(),
        )
    } else {
        let mut parts = body.split(':');
        let degrees = parts.next()?;
        let minutes = parts.next()?;
        let seconds = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        (degrees.trim(), minutes.trim(), seconds.trim())
    };
    if degrees_text.is_empty() || !degrees_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let degrees = degrees_text.parse::<f64>().ok()?;
    let minutes = parse_unsigned_decimal(minutes_text)?;
    let seconds = parse_unsigned_decimal(seconds_text)?;
    if minutes >= 60.0 || seconds >= 60.0 {
        return None;
    }
    let max_degrees = match axis {
        HemisphereAxis::Longitude => 180.0,
        HemisphereAxis::Latitude => 90.0,
    };
    if degrees > max_degrees || (degrees == max_degrees && (minutes != 0.0 || seconds != 0.0)) {
        return None;
    }
    let mut value = degrees + minutes / 60.0 + seconds / 3_600.0;
    if matches!(hemisphere, 'S' | 'W') {
        value = -value;
    }
    value.is_finite().then_some(value)
}

fn parse_unsigned_decimal(raw: &str) -> Option<f64> {
    if raw.is_empty() || raw.len() > 32 || !raw.is_ascii() {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut index = 0;
    let mut digits = 0;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
        digits += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let fraction_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == fraction_start {
            return None;
        }
    }
    if digits == 0 || index != bytes.len() {
        return None;
    }
    raw.parse::<f64>().ok().filter(|value| value.is_finite())
}

pub fn coordinate_decimal_places(
    requested_precision_m: f64,
    operation_accuracy_m: f64,
    latitude: f64,
) -> usize {
    let effective_precision_m = if operation_accuracy_m > 0.0 {
        requested_precision_m.max(operation_accuracy_m)
    } else {
        requested_precision_m
    };
    let meters_per_degree = 111_320.0 * latitude.to_radians().cos().abs().max(1e-6);
    let degrees = effective_precision_m / meters_per_degree;
    let places = (-degrees.log10()).floor() as i32;
    places.clamp(0, 8) as usize
}

pub fn round_coordinate(value: f64, decimal_places: usize) -> f64 {
    let factor = 10_f64.powi(decimal_places as i32);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 && value.is_sign_negative() {
        -0.0
    } else {
        rounded
    }
}

pub fn format_coordinate_pair(
    longitude: f64,
    latitude: f64,
    axis_order: CoordinateAxisOrder,
    decimal_places: usize,
) -> String {
    match axis_order {
        CoordinateAxisOrder::LonLat => {
            format!("{longitude:.decimal_places$}, {latitude:.decimal_places$}")
        }
        CoordinateAxisOrder::LatLon => {
            format!("{latitude:.decimal_places$}, {longitude:.decimal_places$}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(
        format: CoordinateFormat,
        coordinate: [&str; 2],
        order: CoordinateAxisOrder,
    ) -> AgentCoordinateConvertInput {
        AgentCoordinateConvertInput {
            coordinate: coordinate.map(str::to_owned),
            format,
            source_crs: "EPSG:4326".into(),
            source_axis_order: order,
            target_crs: "EPSG:4490".into(),
            target_axis_order: order,
            requested_precision_m: 1.0,
        }
    }

    #[test]
    fn decimal_degrees_support_signs_negative_zero_and_explicit_axis_order() {
        let lon_lat = input(
            CoordinateFormat::Dd,
            ["-0", "90"],
            CoordinateAxisOrder::LonLat,
        )
        .validate()
        .unwrap();
        assert!(lon_lat.longitude.is_sign_negative());
        assert_eq!(lon_lat.latitude, 90.0);
        let lat_lon = input(
            CoordinateFormat::Dd,
            ["90", "-0"],
            CoordinateAxisOrder::LatLon,
        )
        .validate()
        .unwrap();
        assert!(lat_lon.longitude.is_sign_negative());
        assert_eq!(lat_lon.latitude, 90.0);
    }

    #[test]
    fn dms_parses_symbols_colons_and_hemispheres() {
        let parsed = input(
            CoordinateFormat::Dms,
            ["116°23′48″E", "31:49:12N"],
            CoordinateAxisOrder::LonLat,
        )
        .validate()
        .unwrap();
        assert!((parsed.longitude - 116.396_666_7).abs() < 1e-7);
        assert!((parsed.latitude - 31.82).abs() < 1e-7);
    }

    #[test]
    fn dms_rejects_bad_bounds_hemispheres_and_sign_conflicts() {
        for coordinate in [
            ["116°60'0\"E", "31°0'0\"N"],
            ["116°0'60″E", "31°0'0″N"],
            ["116°0'0″N", "31°0'0″N"],
            ["-116°0'0″E", "31°0'0″N"],
            ["116°0'0″E", "91°0'0″N"],
            ["116″23°48′E", "31°0'0″N"],
            ["116°23″48′E", "31°0'0″N"],
            ["116°23 48′″E", "31:49:12N"],
            [":116:23 48E", "31:49:12N"],
            ["116.5°0'0″E", "31°0'0″N"],
            ["116 23 48 E", "31 49 12 N"],
            ["116°0'0.000000000001″E", "90°0'0.000000000001″N"],
        ] {
            assert!(
                input(
                    CoordinateFormat::Dms,
                    coordinate,
                    CoordinateAxisOrder::LonLat
                )
                .validate()
                .is_err(),
                "{coordinate:?}"
            );
        }
    }

    #[test]
    fn invalid_decimal_crs_and_precision_fail_closed() {
        for coordinate in [
            ["NaN", "31"],
            ["1e2", "31"],
            ["181", "31"],
            ["116", "91"],
            ["116.", "31"],
            ["116", "90.0000000000000001"],
            ["180.0000000000000001", "31"],
        ] {
            assert!(input(
                CoordinateFormat::Dd,
                coordinate,
                CoordinateAxisOrder::LonLat
            )
            .validate()
            .is_err());
        }
        let mut request = input(
            CoordinateFormat::Dd,
            ["116", "31"],
            CoordinateAxisOrder::LonLat,
        );
        request.source_crs = "EPSG:32650".into();
        assert_eq!(
            request.validate().unwrap_err(),
            CoordinateInputError::UnsupportedCrs
        );
        request.source_crs = " epsg:4326 ".into();
        assert_eq!(
            request.validate().unwrap_err(),
            CoordinateInputError::UnsupportedCrs
        );
        request.source_crs = "EPSG:4326".into();
        request.requested_precision_m = 0.0;
        assert_eq!(
            request.validate().unwrap_err(),
            CoordinateInputError::InvalidPrecision
        );
    }

    #[test]
    fn formatting_never_claims_more_precision_than_the_operation() {
        assert_eq!(coordinate_decimal_places(0.01, 0.0, 0.0), 7);
        assert_eq!(coordinate_decimal_places(0.01, 5.0, 0.0), 4);
        assert_eq!(coordinate_decimal_places(10.0, 10.0, 45.0), 3);
        assert_eq!(coordinate_decimal_places(1_000.0, 0.0, 45.0), 1);
        assert_eq!(coordinate_decimal_places(1_000.0, 0.0, 89.0), 0);
        assert_eq!(
            format_coordinate_pair(116.4, 31.8, CoordinateAxisOrder::LatLon, 4),
            "31.8000, 116.4000"
        );
    }
}
