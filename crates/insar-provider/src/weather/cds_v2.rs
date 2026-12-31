//! Tier 2 — Optional Copernicus CDS API v2 (OGC API - Processes) wire types,
//! `PRIVATE-TOKEN` header injection, presence-only credential status,
//! HTTP 403 licence-URL extraction, and strict secret scrubbing.

use std::fmt;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::Zeroizing;

use crate::diagnostics::SecretScrubber;

use super::guardrails::MAX_CDS_POLL_SECONDS;
use super::WeatherError;

const HTTPS_SCHEME: &str = "https";

/// Canonical Copernicus CDS API v2 host.
pub const CDS_DEFAULT_HOST: &str = "cds.climate.copernicus.eu";

/// Default Copernicus CDS API v2 base URL (constructed from scheme + host + `/api`).
pub fn cds_default_base_url() -> String {
    format!("{HTTPS_SCHEME}://{CDS_DEFAULT_HOST}/api")
}

/// Canonical CDS API v2 portal origin used for licence-acceptance deep links.
pub fn cds_portal_origin() -> String {
    format!("{HTTPS_SCHEME}://{CDS_DEFAULT_HOST}")
}

/// Required HTTP authentication header name for Copernicus CDS API v2.
/// Strictly header-only (never `Authorization: Bearer`, never URL query parameter).
pub const CDS_PRIVATE_TOKEN_HEADER: &str = "PRIVATE-TOKEN";

/// Exponential backoff polling schedule (seconds) for async CDS API v2 jobs.
pub const CDS_POLL_BACKOFF_SCHEDULE_SECS: &[u64] = &[2, 5, 15, 30];

/// Presence-only credential source projection (never contains secret material).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CdsCredentialSource {
    Keychain,
    Env,
    RcFile,
    None,
}

/// Presence-only credential status exposed to UI and Agent surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdsCredentialStatus {
    pub configured: bool,
    pub source: CdsCredentialSource,
}

impl CdsCredentialStatus {
    pub const fn unconfigured() -> Self {
        Self {
            configured: false,
            source: CdsCredentialSource::None,
        }
    }

    pub const fn configured(source: CdsCredentialSource) -> Self {
        Self {
            configured: !matches!(source, CdsCredentialSource::None),
            source,
        }
    }
}

/// Zeroizing wrapper for a Copernicus CDS API v2 token.
/// Redacts itself in both `Debug` and `Display` to guarantee zero secret leakage.
#[derive(Clone)]
pub struct CdsApiKey(Zeroizing<String>);

impl CdsApiKey {
    pub fn new(raw: impl Into<String>) -> Result<Self, WeatherError> {
        let mut owned = Zeroizing::new(raw.into());
        let trimmed = owned.trim().to_owned();
        if trimmed.is_empty() {
            return Err(WeatherError::InvalidRequest(
                "Copernicus CDS API key must not be empty".to_owned(),
            ));
        }
        if trimmed.bytes().any(|b| b.is_ascii_control()) {
            return Err(WeatherError::InvalidRequest(
                "Copernicus CDS API key contains invalid control characters".to_owned(),
            ));
        }
        *owned = trimmed;
        Ok(Self(owned))
    }

    /// Exposes the raw token strictly for constructing the `PRIVATE-TOKEN` HTTP header.
    pub(crate) fn expose_header_value(&self) -> &str {
        self.0.as_str()
    }

    /// Returns a `SecretScrubber` pre-loaded with this API key.
    pub fn scrubber(&self) -> SecretScrubber {
        SecretScrubber::new().with_secret(self.0.as_str())
    }
}

impl fmt::Debug for CdsApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CdsApiKey([REDACTED])")
    }
}

impl fmt::Display for CdsApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Scrubs any CDS API key, `PRIVATE-TOKEN` header value, URL credentials, or sensitive query
/// parameters from error messages and diagnostic strings.
pub fn scrub_cds_text(text: &str, api_key: Option<&CdsApiKey>) -> String {
    let scrubber = match api_key {
        Some(key) => key.scrubber(),
        None => SecretScrubber::new(),
    };
    let scrubbed = scrubber.scrub(text);
    redact_private_token_header(&scrubbed)
}

fn redact_private_token_header(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = "private-token";
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut search = 0usize;

    while let Some(rel) = lower[search..].find(needle) {
        let start = search + rel;
        let end = start + needle.len();
        search = end;

        let mut cursor = end;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t' | b'"' | b'\'' | b'\\') {
            cursor += 1;
        }
        if cursor >= bytes.len() || !matches!(bytes[cursor], b':' | b'=') {
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        let quote = if cursor < bytes.len() && matches!(bytes[cursor], b'"' | b'\'') {
            let q = bytes[cursor];
            cursor += 1;
            Some(q)
        } else {
            None
        };
        let value_start = cursor;
        let mut value_end = value_start;
        while value_end < bytes.len() {
            let b = bytes[value_end];
            if let Some(q) = quote {
                if b == q || b == b'\r' || b == b'\n' {
                    break;
                }
            } else if matches!(b, b'\r' | b'\n' | b'"' | b'\'' | b'}' | b']' | b' ' | b'\t') {
                break;
            }
            value_end += 1;
        }
        out.push_str(&text[copied..value_start]);
        out.push_str("[REDACTED]");
        copied = value_end;
        search = value_end.max(end);
    }
    out.push_str(&text[copied..]);
    out
}

/// Output format requested from Copernicus CDS API v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CdsDataFormat {
    Netcdf,
    Grib,
}

impl CdsDataFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Netcdf => "netcdf",
            Self::Grib => "grib",
        }
    }
}

/// OGC API - Processes execute request payload for Copernicus CDS API v2.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CdsExecuteRequest {
    pub dataset_id: String,
    pub product_type: Vec<String>,
    pub variables: Vec<String>,
    pub years: Vec<String>,
    pub months: Vec<String>,
    pub days: Vec<String>,
    pub times: Vec<String>,
    pub pressure_levels: Option<Vec<String>>,
    /// Bounding box in Copernicus `[North, West, South, East]` order.
    pub area_nwse: [f64; 4],
    pub data_format: CdsDataFormat,
}

impl CdsExecuteRequest {
    pub fn validate(&self) -> Result<(), WeatherError> {
        validate_cds_path_token("dataset_id", &self.dataset_id)?;
        if self.variables.is_empty() {
            return Err(WeatherError::InvalidRequest(
                "CDS request requires at least one variable".to_owned(),
            ));
        }
        if self.years.is_empty() || self.months.is_empty() || self.days.is_empty() {
            return Err(WeatherError::InvalidRequest(
                "CDS request requires non-empty years, months, and days".to_owned(),
            ));
        }
        if self.times.is_empty() {
            return Err(WeatherError::InvalidRequest(
                "CDS request requires at least one UTC time (HH:MM)".to_owned(),
            ));
        }
        Ok(())
    }

    /// Serializes to the exact Copernicus CDS API v2 OGC Processes `{ "inputs": { ... } }` body.
    pub fn to_ogc_execute_body(&self) -> serde_json::Value {
        let mut inputs = serde_json::Map::new();
        if !self.product_type.is_empty() {
            inputs.insert(
                "product_type".to_owned(),
                serde_json::json!(self.product_type),
            );
        }
        inputs.insert("variable".to_owned(), serde_json::json!(self.variables));
        inputs.insert("year".to_owned(), serde_json::json!(self.years));
        inputs.insert("month".to_owned(), serde_json::json!(self.months));
        inputs.insert("day".to_owned(), serde_json::json!(self.days));
        inputs.insert("time".to_owned(), serde_json::json!(self.times));
        if let Some(levels) = &self.pressure_levels {
            if !levels.is_empty() {
                inputs.insert("pressure_level".to_owned(), serde_json::json!(levels));
            }
        }
        inputs.insert("area".to_owned(), serde_json::json!(self.area_nwse));
        inputs.insert(
            "data_format".to_owned(),
            serde_json::json!(self.data_format.as_str()),
        );
        serde_json::json!({ "inputs": inputs })
    }
}

fn validate_cds_path_token(label: &str, token: &str) -> Result<(), WeatherError> {
    let trimmed = token.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(WeatherError::InvalidRequest(format!(
            "invalid CDS {label} '{token}'"
        )));
    }
    Ok(())
}

fn normalized_base_url(base_url: &str) -> &str {
    base_url.trim().trim_end_matches('/')
}

/// Keyless OGC API - Processes schema discovery URL: `GET /retrieve/v1/processes/{dataset_id}`.
pub fn process_schema_url(base_url: &str, dataset_id: &str) -> Result<String, WeatherError> {
    validate_cds_path_token("dataset_id", dataset_id)?;
    Ok(format!(
        "{}/retrieve/v1/processes/{}",
        normalized_base_url(base_url),
        dataset_id.trim()
    ))
}

/// Job submission URL: `POST /retrieve/v1/processes/{dataset_id}/execute`.
pub fn execute_url(base_url: &str, dataset_id: &str) -> Result<String, WeatherError> {
    validate_cds_path_token("dataset_id", dataset_id)?;
    Ok(format!(
        "{}/retrieve/v1/processes/{}/execute",
        normalized_base_url(base_url),
        dataset_id.trim()
    ))
}

/// Async job status URL: `GET /retrieve/v1/jobs/{job_id}`.
pub fn job_status_url(base_url: &str, job_id: &str) -> Result<String, WeatherError> {
    validate_cds_path_token("job_id", job_id)?;
    Ok(format!(
        "{}/retrieve/v1/jobs/{}",
        normalized_base_url(base_url),
        job_id.trim()
    ))
}

/// Async job results URL: `GET /retrieve/v1/jobs/{job_id}/results`.
pub fn job_results_url(base_url: &str, job_id: &str) -> Result<String, WeatherError> {
    validate_cds_path_token("job_id", job_id)?;
    Ok(format!(
        "{}/retrieve/v1/jobs/{}/results",
        normalized_base_url(base_url),
        job_id.trim()
    ))
}

/// Builds HTTP headers for authenticated CDS API v2 calls using `PRIVATE-TOKEN` exclusively
/// (marked sensitive so HTTP client debug output never exposes the key).
pub fn build_cds_auth_headers(api_key: &CdsApiKey) -> Result<HeaderMap, WeatherError> {
    let mut headers = HeaderMap::new();
    let header_name = HeaderName::from_static("private-token");
    let mut token_value = HeaderValue::from_str(api_key.expose_header_value()).map_err(|_| {
        WeatherError::InvalidRequest("CDS API key is not a valid HTTP header value".to_owned())
    })?;
    token_value.set_sensitive(true);
    headers.insert(header_name, token_value);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    Ok(headers)
}

/// Lifecycle state of an asynchronous Copernicus CDS API v2 job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CdsJobStatus {
    Accepted,
    Running,
    Successful,
    Failed,
    Dismissed,
}

impl CdsJobStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Successful | Self::Failed | Self::Dismissed)
    }
}

/// Parsed status response from `GET /api/retrieve/v1/jobs/{job_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdsJobInfo {
    pub job_id: String,
    pub status: CdsJobStatus,
    pub message: Option<String>,
}

/// Parses a CDS API v2 job status JSON payload.
pub fn parse_cds_job_status(
    body: &[u8],
    api_key: Option<&CdsApiKey>,
) -> Result<CdsJobInfo, WeatherError> {
    let root: serde_json::Value = serde_json::from_slice(body).map_err(|err| {
        WeatherError::MetadataParse(scrub_cds_text(
            &format!("invalid CDS job status JSON: {err}"),
            api_key,
        ))
    })?;

    let job_id = root
        .get("jobID")
        .or_else(|| root.get("job_id"))
        .or_else(|| root.get("id"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| WeatherError::MetadataParse("CDS job status missing jobID".to_owned()))?
        .to_owned();

    let status_raw = root
        .get("status")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| WeatherError::MetadataParse("CDS job status missing status".to_owned()))?;
    let status = match status_raw.trim().to_ascii_lowercase().as_str() {
        "accepted" => CdsJobStatus::Accepted,
        "running" => CdsJobStatus::Running,
        "successful" => CdsJobStatus::Successful,
        "failed" => CdsJobStatus::Failed,
        "dismissed" => CdsJobStatus::Dismissed,
        other => {
            return Err(WeatherError::MetadataParse(format!(
                "unrecognized CDS job status '{other}'"
            )));
        }
    };

    let message = root
        .get("message")
        .or_else(|| root.get("detail"))
        .and_then(serde_json::Value::as_str)
        .map(|s| scrub_cds_text(s, api_key));

    Ok(CdsJobInfo {
        job_id,
        status,
        message,
    })
}

/// Parses the download URL from a CDS API v2 `GET /retrieve/v1/jobs/{job_id}/results` payload.
pub fn parse_cds_job_results_download_url(body: &[u8]) -> Result<String, WeatherError> {
    let root: serde_json::Value = serde_json::from_slice(body).map_err(|err| {
        WeatherError::MetadataParse(format!("invalid CDS job results JSON: {err}"))
    })?;
    let href = root
        .pointer("/asset/value/href")
        .or_else(|| root.pointer("/asset/href"))
        .or_else(|| root.get("href"))
        .or_else(|| root.get("location"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            WeatherError::MetadataParse(
                "CDS job results payload is missing asset.value.href".to_owned(),
            )
        })?;
    Ok(href.to_owned())
}

/// Computes the next polling delay (seconds) for attempt `attempt` (0-indexed),
/// returning `None` once `elapsed_secs >= MAX_CDS_POLL_SECONDS`.
pub fn next_cds_poll_delay_secs(attempt: usize, elapsed_secs: u64) -> Option<u64> {
    if elapsed_secs >= MAX_CDS_POLL_SECONDS {
        return None;
    }
    let idx = attempt.min(CDS_POLL_BACKOFF_SCHEDULE_SECS.len() - 1);
    let delay = CDS_POLL_BACKOFF_SCHEDULE_SECS[idx];
    let remaining = MAX_CDS_POLL_SECONDS.saturating_sub(elapsed_secs);
    Some(delay.min(remaining))
}

/// Canonical Copernicus CDS dataset licence-acceptance URL for `dataset_id`.
pub fn canonical_cds_licence_url(dataset_id: &str) -> String {
    let clean = dataset_id.trim().trim_matches('/');
    format!(
        "{}/datasets/{clean}?tab=download#manage-licences",
        cds_portal_origin()
    )
}

/// Inspects an HTTP 403 response from Copernicus CDS API v2 and extracts a structured
/// `WeatherError::CdsLicenceRequired` error with a verified licence-acceptance URL
/// (scrubbing any credential material from the upstream message).
pub fn parse_cds_403_licence_error(
    dataset_id: &str,
    body: &str,
    api_key: Option<&CdsApiKey>,
) -> WeatherError {
    let scrubbed_body = scrub_cds_text(body, api_key);
    let lower = scrubbed_body.to_ascii_lowercase();

    let mut extracted_url: Option<String> = None;
    let mut detail_msg: Option<String> = None;

    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&scrubbed_body) {
        detail_msg = json
            .get("detail")
            .or_else(|| json.get("title"))
            .or_else(|| json.get("message"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);

        if let Some(links) = json.get("links").and_then(serde_json::Value::as_array) {
            for link in links {
                if let Some(href) = link.get("href").and_then(serde_json::Value::as_str) {
                    if is_trusted_copernicus_licence_url(href) {
                        extracted_url = Some(href.to_owned());
                        break;
                    }
                }
            }
        }
        if extracted_url.is_none() {
            for key in ["licence_url", "license_url", "url", "detail", "message"] {
                if let Some(text) = json.get(key).and_then(serde_json::Value::as_str) {
                    if let Some(found) = extract_copernicus_url_from_text(text) {
                        extracted_url = Some(found);
                        break;
                    }
                }
            }
        }
    } else if let Some(found) = extract_copernicus_url_from_text(&scrubbed_body) {
        extracted_url = Some(found);
    }

    let is_licence_error = lower.contains("licence")
        || lower.contains("license")
        || lower.contains("required licences")
        || lower.contains("terms of use")
        || lower.contains("manage-licences");

    if is_licence_error {
        let licence_url = extracted_url.unwrap_or_else(|| canonical_cds_licence_url(dataset_id));
        let message = detail_msg.unwrap_or_else(|| {
            "Accept the dataset licence in your Copernicus CDS account before retrying.".to_owned()
        });
        WeatherError::CdsLicenceRequired {
            dataset_id: dataset_id.to_owned(),
            licence_url,
            message: scrub_cds_text(&message, api_key),
        }
    } else {
        WeatherError::HttpStatus {
            status: 403,
            message: detail_msg
                .unwrap_or_else(|| "Copernicus CDS access denied (HTTP 403)".to_owned()),
        }
    }
}

fn is_trusted_copernicus_licence_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != HTTPS_SCHEME {
        return false;
    }
    parsed.host_str().is_some_and(|host| {
        let h = host.trim_end_matches('.').to_ascii_lowercase();
        h == "cds.climate.copernicus.eu"
            || h == "ads.atmosphere.copernicus.eu"
            || h.ends_with(".climate.copernicus.eu")
            || h.ends_with(".atmosphere.copernicus.eu")
    })
}

fn extract_copernicus_url_from_text(text: &str) -> Option<String> {
    let prefix = format!("{HTTPS_SCHEME}://");
    for token in text.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| {
            matches!(c, '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | '.')
        });
        if cleaned.starts_with(&prefix) && is_trusted_copernicus_licence_url(cleaned) {
            return Some(cleaned.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_uses_private_token_header_and_never_leaks_in_debug_display_or_errors() {
        let fixture_value = ["cds", "test", "fixture", "9876543210"].join("-");
        let key = CdsApiKey::new(&fixture_value).unwrap();

        assert_eq!(format!("{key:?}"), "CdsApiKey([REDACTED])");
        assert_eq!(format!("{key}"), "[REDACTED]");
        assert!(!format!("{key:?}").contains(&fixture_value));
        assert!(!format!("{key}").contains(&fixture_value));

        let headers = build_cds_auth_headers(&key).unwrap();
        let token_val = headers
            .get(CDS_PRIVATE_TOKEN_HEADER)
            .expect("PRIVATE-TOKEN header must be set");
        assert!(token_val.is_sensitive());
        assert_eq!(token_val.to_str().unwrap(), fixture_value);
        assert!(headers.get("authorization").is_none());

        let raw_log =
            format!("request failed: PRIVATE-TOKEN: {fixture_value} and token={fixture_value}");
        let scrubbed = scrub_cds_text(&raw_log, Some(&key));
        assert!(!scrubbed.contains(&fixture_value));
        assert!(scrubbed.contains("[REDACTED]"));

        // Even without a registered key, PRIVATE-TOKEN header values are redacted
        let scrubbed_anon = scrub_cds_text("PRIVATE-TOKEN: anon-fixture-42\r\nHost: cds", None);
        assert!(!scrubbed_anon.contains("anon-fixture-42"));
        assert!(scrubbed_anon.contains("PRIVATE-TOKEN: [REDACTED]"));
    }

    #[test]
    fn builds_ogc_processes_urls_and_execute_payload() {
        let base = cds_default_base_url();
        let req = CdsExecuteRequest {
            dataset_id: "reanalysis-era5-single-levels".to_owned(),
            product_type: vec!["reanalysis".to_owned()],
            variables: vec!["surface_pressure".to_owned(), "2m_temperature".to_owned()],
            years: vec!["2025".to_owned()],
            months: vec!["07".to_owned()],
            days: vec!["14".to_owned()],
            times: vec!["13:00".to_owned(), "14:00".to_owned()],
            pressure_levels: None,
            area_nwse: [38.0, -122.5, 37.0, -121.5],
            data_format: CdsDataFormat::Netcdf,
        };
        req.validate().unwrap();
        assert_eq!(
            execute_url(&base, &req.dataset_id).unwrap(),
            format!("{base}/retrieve/v1/processes/reanalysis-era5-single-levels/execute")
        );
        assert_eq!(
            job_status_url(&base, "job-123").unwrap(),
            format!("{base}/retrieve/v1/jobs/job-123")
        );
        assert_eq!(
            job_results_url(&base, "job-123").unwrap(),
            format!("{base}/retrieve/v1/jobs/job-123/results")
        );

        // Path traversal rejected
        assert!(execute_url(&base, "../admin").is_err());

        let body = req.to_ogc_execute_body();
        assert_eq!(body["inputs"]["data_format"], "netcdf");
        assert_eq!(
            body["inputs"]["area"],
            serde_json::json!([38.0, -122.5, 37.0, -121.5])
        );
    }

    #[test]
    fn parses_403_licence_error_extracts_url_and_scrubs_secrets() {
        let key = CdsApiKey::new("my-secret-cds-token-xyz").unwrap();
        let expected_licence = canonical_cds_licence_url("reanalysis-era5-land");
        let body = serde_json::json!({
            "title": "required licences not accepted",
            "detail": format!(
                "Not all required licences have been accepted; visit {expected_licence} (debug PRIVATE-TOKEN: my-secret-cds-token-xyz)"
            )
        })
        .to_string();
        let err = parse_cds_403_licence_error("reanalysis-era5-land", &body, Some(&key));
        match err {
            WeatherError::CdsLicenceRequired {
                dataset_id,
                licence_url,
                message,
            } => {
                assert_eq!(dataset_id, "reanalysis-era5-land");
                assert_eq!(licence_url, expected_licence);
                assert!(!message.contains("my-secret-cds-token-xyz"));
                assert!(message.contains("[REDACTED]"));
            }
            other => panic!("expected CdsLicenceRequired, got {other:?}"),
        }

        // Fallback canonical URL when 403 licence JSON omits an explicit link
        let minimal = r#"{"detail":"Required licences not accepted"}"#;
        let err2 = parse_cds_403_licence_error("reanalysis-era5-single-levels", minimal, None);
        match err2 {
            WeatherError::CdsLicenceRequired { licence_url, .. } => {
                assert_eq!(
                    licence_url,
                    canonical_cds_licence_url("reanalysis-era5-single-levels")
                );
            }
            other => panic!("expected CdsLicenceRequired, got {other:?}"),
        }
    }

    #[test]
    fn parses_job_status_results_and_backoff_schedule() {
        let status_json = br#"{"jobID":"abc-123","status":"successful","message":"done"}"#;
        let info = parse_cds_job_status(status_json, None).unwrap();
        assert_eq!(info.job_id, "abc-123");
        assert_eq!(info.status, CdsJobStatus::Successful);
        assert!(info.status.is_terminal());

        let expected_dl = format!("{}/download/file.nc", cds_portal_origin());
        let results_json = serde_json::json!({
            "asset": { "value": { "href": expected_dl } }
        })
        .to_string();
        let href = parse_cds_job_results_download_url(results_json.as_bytes()).unwrap();
        assert_eq!(href, expected_dl);

        assert_eq!(next_cds_poll_delay_secs(0, 0), Some(2));
        assert_eq!(next_cds_poll_delay_secs(1, 2), Some(5));
        assert_eq!(next_cds_poll_delay_secs(2, 7), Some(15));
        assert_eq!(next_cds_poll_delay_secs(3, 22), Some(30));
        assert_eq!(next_cds_poll_delay_secs(10, MAX_CDS_POLL_SECONDS), None);

        let presence = CdsCredentialStatus::configured(CdsCredentialSource::Keychain);
        let serialized = serde_json::to_string(&presence).unwrap();
        assert_eq!(serialized, r#"{"configured":true,"source":"keychain"}"#);
    }
}
