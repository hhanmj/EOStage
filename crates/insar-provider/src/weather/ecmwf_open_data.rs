//! Tier 1B — ECMWF Open Data (IFS 0p25 / 0p1 and AIFS 0p25) mirror URL builder,
//! JSON-lines `.index` sidecar parser, single-field HTTP `Range` planner
//! (forbidding multipart byte ranges), and GRIB2 grid-origin coordinate helper.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::guardrails::{
    TransferBudget, MAX_CHUNK_BYTES, MAX_INDEX_BYTES, MAX_TOTAL_TRANSFER_BYTES,
};
use super::WeatherError;

const HTTPS_SCHEME: &str = "https";

/// Primary ECMWF Open Data portal host.
pub const ECMWF_PORTAL_HOST: &str = "data.ecmwf.int";

/// Google Cloud Public Mirror host for ECMWF Open Data.
pub const ECMWF_GCS_HOST: &str = "storage.googleapis.com";

/// Google Cloud Public Mirror bucket for ECMWF Open Data.
pub const ECMWF_GCS_BUCKET: &str = "ecmwf-open-data";

/// Supported ECMWF Open Data forecast models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcmwfModel {
    Ifs0p25,
    Ifs0p1,
    AifsSingle0p25,
    AifsEns0p25,
}

impl EcmwfModel {
    pub const fn path_segments(self) -> (&'static str, &'static str) {
        match self {
            Self::Ifs0p25 => ("ifs", "0p25"),
            Self::Ifs0p1 => ("ifs", "0p1"),
            Self::AifsSingle0p25 => ("aifs-single", "0p25"),
            Self::AifsEns0p25 => ("aifs-ens", "0p25"),
        }
    }

    pub const fn requires_level_split(self) -> bool {
        matches!(self, Self::Ifs0p1)
    }
}

/// ECMWF Open Data forecast stream (Cycle 50r1 unified 06z/18z into `oper`/`wave`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcmwfStream {
    Oper,
    Wave,
    Enfo,
}

impl EcmwfStream {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Oper => "oper",
            Self::Wave => "wave",
            Self::Enfo => "enfo",
        }
    }
}

/// GRIB2 product type suffix used in ECMWF Open Data filenames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcmwfProductType {
    /// Deterministic forecast (`-fc`), used by `oper` and `wave` streams.
    Fc,
    /// Ensemble forecast (`-ef`), used by IFS `enfo` stream.
    Ef,
    /// Ensemble control forecast (`-cf`), used by AIFS-ENS `enfo` stream.
    Cf,
    /// Ensemble perturbed forecast (`-pf`), used by AIFS-ENS `enfo` stream.
    Pf,
}

impl EcmwfProductType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fc => "fc",
            Self::Ef => "ef",
            Self::Cf => "cf",
            Self::Pf => "pf",
        }
    }
}

/// Zero-auth authoritative mirror for ECMWF Open Data GRIB2 + `.index` files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcmwfMirror {
    /// Primary ECMWF Open Data portal (`ECMWF_PORTAL_HOST`, `/forecasts/` prefix).
    EcmwfPortal,
    /// Google Cloud Public Mirror (`ECMWF_GCS_HOST`, `ECMWF_GCS_BUCKET` bucket).
    GcsPublic,
}

/// File split variant: IFS `0p1` splits surface (`-sfc`) and pressure-level (`-pl`) files;
/// `0p25` models use combined single GRIB2 + `.index` files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EcmwfLevelSplit {
    Combined,
    Surface,
    PressureLevels,
}

impl EcmwfLevelSplit {
    pub const fn file_suffix(self) -> &'static str {
        match self {
            Self::Combined => "",
            Self::Surface => "-sfc",
            Self::PressureLevels => "-pl",
        }
    }
}

/// Identifies a specific ECMWF Open Data forecast run and lead step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcmwfForecastRun {
    /// Forecast base date in valid calendar `YYYYMMDD` format.
    pub date_yyyymmdd: String,
    /// Forecast cycle hour (`0`, `6`, `12`, or `18` UTC).
    pub cycle_hour: u8,
    /// Forecast lead step in hours (`0`, `3`, `6`, ...).
    pub step_hours: u16,
    pub model: EcmwfModel,
    pub stream: EcmwfStream,
    /// Optional explicit GRIB2 product type (`fc`, `ef`, `cf`, `pf`).
    /// When `None`, defaults to the authoritative type for `(model, stream)`.
    #[serde(default)]
    pub product_type: Option<EcmwfProductType>,
}

impl EcmwfForecastRun {
    /// Resolves and validates the GRIB2 product type for `(self.model, self.stream)`.
    pub fn resolved_product_type(&self) -> Result<EcmwfProductType, WeatherError> {
        let default_type = match (self.model, self.stream) {
            (EcmwfModel::Ifs0p25 | EcmwfModel::Ifs0p1, EcmwfStream::Oper | EcmwfStream::Wave) => {
                EcmwfProductType::Fc
            }
            (EcmwfModel::Ifs0p25 | EcmwfModel::Ifs0p1, EcmwfStream::Enfo) => EcmwfProductType::Ef,
            (EcmwfModel::AifsSingle0p25, EcmwfStream::Oper) => EcmwfProductType::Fc,
            (EcmwfModel::AifsEns0p25, EcmwfStream::Enfo) => EcmwfProductType::Cf,
            (model, stream) => {
                return Err(WeatherError::InvalidRequest(format!(
                    "unsupported ECMWF model/stream combination: {:?} with stream '{}'",
                    model,
                    stream.as_str()
                )));
            }
        };

        let chosen = self.product_type.unwrap_or(default_type);
        let valid = match (self.model, self.stream) {
            (EcmwfModel::Ifs0p25 | EcmwfModel::Ifs0p1, EcmwfStream::Oper | EcmwfStream::Wave)
            | (EcmwfModel::AifsSingle0p25, EcmwfStream::Oper) => chosen == EcmwfProductType::Fc,
            (EcmwfModel::Ifs0p25 | EcmwfModel::Ifs0p1, EcmwfStream::Enfo) => {
                chosen == EcmwfProductType::Ef
            }
            (EcmwfModel::AifsEns0p25, EcmwfStream::Enfo) => {
                matches!(chosen, EcmwfProductType::Cf | EcmwfProductType::Pf)
            }
            _ => false,
        };
        if !valid {
            return Err(WeatherError::InvalidRequest(format!(
                "unsupported ECMWF product_type '{}' for {:?} / '{}'",
                chosen.as_str(),
                self.model,
                self.stream.as_str()
            )));
        }
        Ok(chosen)
    }

    pub fn validate(&self) -> Result<(), WeatherError> {
        if self.date_yyyymmdd.len() != 8
            || !self.date_yyyymmdd.bytes().all(|b| b.is_ascii_digit())
            || NaiveDate::parse_from_str(&self.date_yyyymmdd, "%Y%m%d").is_err()
        {
            return Err(WeatherError::InvalidRequest(format!(
                "ECMWF forecast date must be a valid calendar YYYYMMDD, got '{}'",
                self.date_yyyymmdd
            )));
        }
        if !matches!(self.cycle_hour, 0 | 6 | 12 | 18) {
            return Err(WeatherError::InvalidRequest(format!(
                "ECMWF cycle_hour must be 0, 6, 12, or 18, got {}",
                self.cycle_hour
            )));
        }
        if self.step_hours > 360 {
            return Err(WeatherError::InvalidRequest(format!(
                "ECMWF step_hours out of range [0, 360], got {}",
                self.step_hours
            )));
        }
        let _ = self.resolved_product_type()?;
        Ok(())
    }
}

/// Builds the pair `(grib2_url, index_url)` for an ECMWF Open Data forecast run on the selected mirror.
pub fn build_grib_and_index_urls(
    run: &EcmwfForecastRun,
    split: EcmwfLevelSplit,
    mirror: EcmwfMirror,
) -> Result<(String, String), WeatherError> {
    run.validate()?;
    let product_type = run.resolved_product_type()?;

    if run.model.requires_level_split() && split == EcmwfLevelSplit::Combined {
        return Err(WeatherError::InvalidRequest(
            "IFS 0p1 requires EcmwfLevelSplit::Surface (-sfc) or EcmwfLevelSplit::PressureLevels (-pl)"
                .to_owned(),
        ));
    }
    if !run.model.requires_level_split() && split != EcmwfLevelSplit::Combined {
        return Err(WeatherError::InvalidRequest(
            "0p25 models use EcmwfLevelSplit::Combined (single GRIB2 + .index file)".to_owned(),
        ));
    }

    let (model_dir, res_dir) = run.model.path_segments();
    let stream = run.stream.as_str();
    let cycle_str = format!("{:02}z", run.cycle_hour);
    let stamp = format!("{}{:02}0000", run.date_yyyymmdd, run.cycle_hour);
    let suffix = split.file_suffix();
    let stem = format!(
        "{stamp}-{}h-{stream}-{}{suffix}",
        run.step_hours,
        product_type.as_str()
    );

    let prefix = match mirror {
        EcmwfMirror::EcmwfPortal => format!("{HTTPS_SCHEME}://{ECMWF_PORTAL_HOST}/forecasts"),
        EcmwfMirror::GcsPublic => format!("{HTTPS_SCHEME}://{ECMWF_GCS_HOST}/{ECMWF_GCS_BUCKET}"),
    };
    let rel_dir = format!(
        "{}/{cycle_str}/{model_dir}/{res_dir}/{stream}",
        run.date_yyyymmdd
    );
    let grib_url = format!("{prefix}/{rel_dir}/{stem}.grib2");
    let index_url = format!("{prefix}/{rel_dir}/{stem}.index");
    Ok((grib_url, index_url))
}

/// Single GRIB2 message entry parsed from an ECMWF Open Data JSON-lines `.index` sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcmwfIndexRecord {
    pub param: String,
    pub levtype: String,
    pub levelist: Option<String>,
    pub step: Option<String>,
    pub stream: Option<String>,
    pub offset: u64,
    pub length: u64,
}

#[derive(Deserialize)]
struct RawIndexLine {
    param: String,
    levtype: String,
    #[serde(default)]
    levelist: Option<serde_json::Value>,
    #[serde(default)]
    step: Option<serde_json::Value>,
    #[serde(default)]
    stream: Option<String>,
    #[serde(rename = "_offset")]
    offset: u64,
    #[serde(rename = "_length")]
    length: u64,
}

fn json_scalar_to_string(val: Option<serde_json::Value>) -> Option<String> {
    match val? {
        serde_json::Value::String(s) => Some(s),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Parses an ECMWF Open Data JSON-lines `.index` sidecar into validated `EcmwfIndexRecord`s.
pub fn parse_index_jsonl(raw: &str) -> Result<Vec<EcmwfIndexRecord>, WeatherError> {
    if raw.len() > MAX_INDEX_BYTES {
        return Err(WeatherError::ResponseTooLarge {
            limit_bytes: MAX_INDEX_BYTES,
            actual_bytes: Some(raw.len()),
        });
    }

    let mut records = Vec::new();
    for (line_idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: RawIndexLine = serde_json::from_str(trimmed).map_err(|err| {
            WeatherError::IndexParse(format!(
                "invalid JSON on .index line {}: {err}",
                line_idx + 1
            ))
        })?;
        if parsed.length == 0 {
            return Err(WeatherError::IndexParse(format!(
                "zero-length GRIB2 record for param '{}' on line {}",
                parsed.param,
                line_idx + 1
            )));
        }
        if parsed.offset.checked_add(parsed.length).is_none() {
            return Err(WeatherError::IndexParse(format!(
                "byte range overflow for param '{}' on line {}",
                parsed.param,
                line_idx + 1
            )));
        }
        records.push(EcmwfIndexRecord {
            param: parsed.param,
            levtype: parsed.levtype,
            levelist: json_scalar_to_string(parsed.levelist),
            step: json_scalar_to_string(parsed.step),
            stream: parsed.stream,
            offset: parsed.offset,
            length: parsed.length,
        });
    }
    Ok(records)
}

/// Planned single-field HTTP `Range` request for one GRIB2 message.
/// Strictly one byte range per HTTP request (multipart ranges are forbidden).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SingleFieldRangeRequest {
    pub url: String,
    pub param: String,
    pub levtype: String,
    pub levelist: Option<String>,
    pub range_header: String,
    pub byte_start: u64,
    pub byte_end_inclusive: u64,
    pub length: u64,
}

/// Validates that an HTTP `Range` header value is strictly a single byte range
/// (`bytes=<start>-<end>` with `start <= end` and no comma-separated multipart ranges).
pub fn is_single_byte_range_header(header: &str) -> bool {
    let trimmed = header.trim();
    if trimmed.contains(',') {
        return false;
    }
    let Some(spec) = trimmed.strip_prefix("bytes=") else {
        return false;
    };
    let Some((start_s, end_s)) = spec.split_once('-') else {
        return false;
    };
    if start_s.is_empty() || end_s.is_empty() {
        return false;
    }
    match (start_s.parse::<u64>(), end_s.parse::<u64>()) {
        (Ok(start), Ok(end)) => start <= end,
        _ => false,
    }
}

/// Filters `.index` records by parameter, level type, and optional pressure levels,
/// producing one strictly single-range HTTP `Range` request per GRIB2 message.
pub fn plan_single_range_requests(
    grib_url: &str,
    records: &[EcmwfIndexRecord],
    params: &[&str],
    levtype: Option<&str>,
    levels_hpa: Option<&[u16]>,
) -> Result<Vec<SingleFieldRangeRequest>, WeatherError> {
    if params.is_empty() {
        return Err(WeatherError::InvalidRequest(
            "at least one ECMWF param must be requested".to_owned(),
        ));
    }
    let mut budget = TransferBudget::new(MAX_TOTAL_TRANSFER_BYTES);
    let mut planned = Vec::new();

    for rec in records {
        let param_matches = params.iter().any(|p| p.eq_ignore_ascii_case(&rec.param));
        if !param_matches {
            continue;
        }
        if let Some(lt) = levtype {
            if !rec.levtype.eq_ignore_ascii_case(lt) {
                continue;
            }
        }
        if let Some(req_levels) = levels_hpa {
            let level_ok = rec
                .levelist
                .as_deref()
                .and_then(|s| s.parse::<u16>().ok())
                .is_some_and(|lvl| req_levels.contains(&lvl));
            if !level_ok {
                continue;
            }
        }
        if rec.length == 0 {
            return Err(WeatherError::IndexParse(format!(
                "zero-length GRIB2 record for param '{}'",
                rec.param
            )));
        }
        if rec.length > MAX_CHUNK_BYTES as u64 {
            return Err(WeatherError::QuotaExceeded {
                metric: "single_grib_field_bytes",
                limit: MAX_CHUNK_BYTES.to_string(),
                actual: rec.length.to_string(),
            });
        }
        budget.reserve(rec.length)?;

        let byte_start = rec.offset;
        let byte_end_inclusive = rec
            .offset
            .checked_add(rec.length - 1)
            .ok_or_else(|| WeatherError::IndexParse("GRIB2 byte range overflow".to_owned()))?;
        let range_header = format!("bytes={byte_start}-{byte_end_inclusive}");
        if !is_single_byte_range_header(&range_header) {
            return Err(WeatherError::IndexParse(format!(
                "invalid single byte range header '{range_header}'"
            )));
        }
        planned.push(SingleFieldRangeRequest {
            url: grib_url.to_owned(),
            param: rec.param.clone(),
            levtype: rec.levtype.clone(),
            levelist: rec.levelist.clone(),
            range_header,
            byte_start,
            byte_end_inclusive,
            length: rec.length,
        });
    }

    Ok(planned)
}

/// GRIB2 regular lat-lon grid origin metadata.
///
/// Raw ECMWF Open Data GRIB2 files start at `90°N, 180°` (dateline-first, W->E, N->S),
/// whereas normalized `cfgrib`/`ecCodes` outputs often start at `-180°` or `0°`.
/// Always compute longitude column indices relative to `longitude_first_deg` rather than
/// assuming Greenwich-first.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Grib2GridOrigin {
    pub latitude_first_deg: f64,
    pub longitude_first_deg: f64,
    pub dx_deg: f64,
    pub dy_deg: f64,
    pub ni: usize,
    pub nj: usize,
}

impl Grib2GridOrigin {
    /// Standard raw ECMWF Open Data IFS `0p25` grid (`90°N, 180°` dateline-first, `1440 x 721`).
    pub const fn raw_ifs_0p25() -> Self {
        Self {
            latitude_first_deg: 90.0,
            longitude_first_deg: 180.0,
            dx_deg: 0.25,
            dy_deg: 0.25,
            ni: 1440,
            nj: 721,
        }
    }

    /// Standard raw ECMWF Open Data IFS `0p1` grid (`90°N, 180°` dateline-first, `3600 x 1801`).
    pub const fn raw_ifs_0p1() -> Self {
        Self {
            latitude_first_deg: 90.0,
            longitude_first_deg: 180.0,
            dx_deg: 0.1,
            dy_deg: 0.1,
            ni: 3600,
            nj: 1801,
        }
    }

    /// Returns the nearest column index `0..ni` for `lon_deg` (accepting `[-180, 180]` or `[0, 360)`),
    /// anchored to `self.longitude_first_deg`.
    pub fn lon_index_for_deg(&self, lon_deg: f64) -> Result<usize, WeatherError> {
        if !lon_deg.is_finite()
            || !self.dx_deg.is_finite()
            || !self.longitude_first_deg.is_finite()
            || self.dx_deg <= 0.0
            || self.ni == 0
        {
            return Err(WeatherError::InvalidRequest(
                "invalid longitude or GRIB2 grid definition".to_owned(),
            ));
        }
        let delta = (lon_deg - self.longitude_first_deg).rem_euclid(360.0);
        let idx = (delta / self.dx_deg).round() as usize % self.ni;
        Ok(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_ifs_0p25_0p1_and_aifs_urls_across_ecmwf_and_gcs_mirrors() {
        let run_0p25 = EcmwfForecastRun {
            date_yyyymmdd: "20261231".to_owned(),
            cycle_hour: 6,
            step_hours: 12,
            model: EcmwfModel::Ifs0p25,
            stream: EcmwfStream::Oper,
            product_type: None,
        };
        let (grib, idx) = build_grib_and_index_urls(
            &run_0p25,
            EcmwfLevelSplit::Combined,
            EcmwfMirror::EcmwfPortal,
        )
        .unwrap();
        assert_eq!(
            grib,
            format!(
                "{HTTPS_SCHEME}://{ECMWF_PORTAL_HOST}/forecasts/20261231/06z/ifs/0p25/oper/20261231060000-12h-oper-fc.grib2"
            )
        );
        assert_eq!(
            idx,
            format!(
                "{HTTPS_SCHEME}://{ECMWF_PORTAL_HOST}/forecasts/20261231/06z/ifs/0p25/oper/20261231060000-12h-oper-fc.index"
            )
        );

        let run_0p1 = EcmwfForecastRun {
            date_yyyymmdd: "20261231".to_owned(),
            cycle_hour: 0,
            step_hours: 0,
            model: EcmwfModel::Ifs0p1,
            stream: EcmwfStream::Oper,
            product_type: None,
        };
        // IFS 0p1 rejects Combined, requires -sfc or -pl
        assert!(build_grib_and_index_urls(
            &run_0p1,
            EcmwfLevelSplit::Combined,
            EcmwfMirror::GcsPublic
        )
        .is_err());
        let (grib_pl, idx_pl) = build_grib_and_index_urls(
            &run_0p1,
            EcmwfLevelSplit::PressureLevels,
            EcmwfMirror::GcsPublic,
        )
        .unwrap();
        assert_eq!(
            grib_pl,
            format!(
                "{HTTPS_SCHEME}://{ECMWF_GCS_HOST}/{ECMWF_GCS_BUCKET}/20261231/00z/ifs/0p1/oper/20261231000000-0h-oper-fc-pl.grib2"
            )
        );
        assert!(idx_pl.ends_with("-0h-oper-fc-pl.index"));

        // Regression test (P2-1): ensemble streams emit -ef / -cf / -pf and reject invalid model/stream pairs
        let ifs_enfo = EcmwfForecastRun {
            date_yyyymmdd: "20261231".to_owned(),
            cycle_hour: 0,
            step_hours: 6,
            model: EcmwfModel::Ifs0p25,
            stream: EcmwfStream::Enfo,
            product_type: None,
        };
        let (enfo_grib, _) = build_grib_and_index_urls(
            &ifs_enfo,
            EcmwfLevelSplit::Combined,
            EcmwfMirror::EcmwfPortal,
        )
        .unwrap();
        assert!(enfo_grib.ends_with("-6h-enfo-ef.grib2"));

        let aifs_ens_pf = EcmwfForecastRun {
            date_yyyymmdd: "20261231".to_owned(),
            cycle_hour: 0,
            step_hours: 6,
            model: EcmwfModel::AifsEns0p25,
            stream: EcmwfStream::Enfo,
            product_type: Some(EcmwfProductType::Pf),
        };
        let (pf_grib, _) = build_grib_and_index_urls(
            &aifs_ens_pf,
            EcmwfLevelSplit::Combined,
            EcmwfMirror::EcmwfPortal,
        )
        .unwrap();
        assert!(pf_grib.ends_with("-6h-enfo-pf.grib2"));

        // AifsEns0p25 has no oper stream
        let bad_pair = EcmwfForecastRun {
            date_yyyymmdd: "20261231".to_owned(),
            cycle_hour: 0,
            step_hours: 6,
            model: EcmwfModel::AifsEns0p25,
            stream: EcmwfStream::Oper,
            product_type: None,
        };
        assert!(bad_pair.validate().is_err());

        // Invalid calendar dates like 20260231 and 99999999 are rejected
        for bad_date in ["20260231", "99999999", "20261301"] {
            let bad_run = EcmwfForecastRun {
                date_yyyymmdd: bad_date.to_owned(),
                cycle_hour: 0,
                step_hours: 0,
                model: EcmwfModel::Ifs0p25,
                stream: EcmwfStream::Oper,
                product_type: None,
            };
            assert!(
                bad_run.validate().is_err(),
                "expected invalid calendar date '{bad_date}' to be rejected"
            );
        }
    }

    #[test]
    fn parses_index_jsonl_and_plans_strictly_single_byte_ranges() {
        let sample_index = r#"
{"domain":"g","date":"20261231","time":"0000","expver":"0001","class":"od","type":"fc","stream":"oper","step":"0","levtype":"sfc","param":"sp","_offset":0,"_length":654321}
{"domain":"g","date":"20261231","time":"0000","expver":"0001","class":"od","type":"fc","stream":"oper","step":"0","levtype":"sfc","param":"tcwv","_offset":654321,"_length":512000}
{"domain":"g","date":"20261231","time":"0000","expver":"0001","class":"od","type":"fc","stream":"oper","step":"0","levtype":"pl","levelist":"850","param":"t","_offset":1166321,"_length":480000}
{"domain":"g","date":"20261231","time":"0000","expver":"0001","class":"od","type":"fc","stream":"oper","step":"0","levtype":"pl","levelist":"500","param":"t","_offset":1646321,"_length":470000}
"#;
        let records = parse_index_jsonl(sample_index).unwrap();
        assert_eq!(records.len(), 4);

        let grib_url = format!(
            "{HTTPS_SCHEME}://{ECMWF_PORTAL_HOST}/forecasts/20261231/00z/ifs/0p25/oper/20261231000000-0h-oper-fc.grib2"
        );
        let sfc_reqs =
            plan_single_range_requests(&grib_url, &records, &["sp", "tcwv"], Some("sfc"), None)
                .unwrap();
        assert_eq!(sfc_reqs.len(), 2);
        assert_eq!(sfc_reqs[0].range_header, "bytes=0-654320");
        assert_eq!(sfc_reqs[1].range_header, "bytes=654321-1166320");
        for req in &sfc_reqs {
            assert!(is_single_byte_range_header(&req.range_header));
            assert!(!req.range_header.contains(','));
        }

        // Verify multipart byte ranges are explicitly forbidden
        assert!(!is_single_byte_range_header("bytes=0-100,200-300"));
        assert!(!is_single_byte_range_header("bytes=500-100"));
        assert!(is_single_byte_range_header("bytes=0-654320"));

        // Pressure-level filtering
        let pl_reqs =
            plan_single_range_requests(&grib_url, &records, &["t"], Some("pl"), Some(&[850]))
                .unwrap();
        assert_eq!(pl_reqs.len(), 1);
        assert_eq!(pl_reqs[0].levelist.as_deref(), Some("850"));
        assert_eq!(pl_reqs[0].range_header, "bytes=1166321-1646320");

        // Regression test (P2-1): zero-length EcmwfIndexRecord passed directly to planner is rejected
        let zero_rec = [EcmwfIndexRecord {
            param: "sp".to_owned(),
            levtype: "sfc".to_owned(),
            levelist: None,
            step: Some("0".to_owned()),
            stream: Some("oper".to_owned()),
            offset: 100,
            length: 0,
        }];
        assert!(
            plan_single_range_requests(&grib_url, &zero_rec, &["sp"], Some("sfc"), None).is_err()
        );
    }

    #[test]
    fn grib2_grid_origin_respects_dateline_first_longitude_and_rejects_nan() {
        let raw_0p25 = Grib2GridOrigin::raw_ifs_0p25();
        // Raw ECMWF GRIB2 starts at 180 deg => index 0 is 180/-180, index 720 is 0 deg (Greenwich)
        assert_eq!(raw_0p25.lon_index_for_deg(180.0).unwrap(), 0);
        assert_eq!(raw_0p25.lon_index_for_deg(-180.0).unwrap(), 0);
        assert_eq!(raw_0p25.lon_index_for_deg(0.0).unwrap(), 720);
        assert_eq!(raw_0p25.lon_index_for_deg(-90.0).unwrap(), 360);
        assert_eq!(raw_0p25.lon_index_for_deg(90.0).unwrap(), 1080);

        // Regression test (P2-1): NaN/Inf dx_deg or longitude_first_deg must be rejected
        let nan_dx = Grib2GridOrigin {
            dx_deg: f64::NAN,
            ..raw_0p25
        };
        assert!(nan_dx.lon_index_for_deg(0.0).is_err());

        let nan_origin = Grib2GridOrigin {
            longitude_first_deg: f64::NAN,
            ..raw_0p25
        };
        assert!(nan_origin.lon_index_for_deg(0.0).is_err());
    }
}
