use std::time::Duration;

use insar_core::ProxyPolicy;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_DATACITE_BASE_URL: &str = "https://api.datacite.org";
pub const DEFAULT_ZENODO_BASE_URL: &str = "https://zenodo.org";
pub const DEFAULT_FIGSHARE_BASE_URL: &str = "https://api.figshare.com";
pub const DEFAULT_STAC_INDEX_BASE_URL: &str = "https://stacindex.org";
pub const DEFAULT_PER_SOURCE_TIMEOUT_SECS: u64 = 12;
pub const DEFAULT_STAC_CACHE_TTL_SECS: u64 = 600;
pub const DEFAULT_PAGE: u32 = 1;
pub const DEFAULT_PAGE_SIZE: u32 = 20;
pub const MAX_PAGE_SIZE: u32 = 100;
pub const MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OpenScienceSource {
    #[serde(rename = "datacite", alias = "data_cite")]
    DataCite,
    #[serde(rename = "zenodo")]
    Zenodo,
    #[serde(rename = "figshare")]
    Figshare,
    #[serde(rename = "stac_index")]
    StacIndex,
}

impl OpenScienceSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DataCite => "datacite",
            Self::Zenodo => "zenodo",
            Self::Figshare => "figshare",
            Self::StacIndex => "stac_index",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OpenScienceSearchRequest {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub sources: Option<Vec<OpenScienceSource>>,
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub year_from: Option<u16>,
    #[serde(default)]
    pub year_to: Option<u16>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub page_size: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedSearchRequest {
    pub query: String,
    pub sources: Vec<OpenScienceSource>,
    pub bbox: Option<[f64; 4]>,
    pub year_from: Option<u16>,
    pub year_to: Option<u16>,
    pub license: Option<String>,
    pub page: u32,
    pub page_size: u32,
}

impl OpenScienceSearchRequest {
    pub fn normalized(&self) -> Result<NormalizedSearchRequest, OpenScienceError> {
        let query = self.query.trim().to_owned();
        if query.is_empty()
            && self.bbox.is_none()
            && self.year_from.is_none()
            && self.year_to.is_none()
            && self.license.as_deref().is_none_or(|s| s.trim().is_empty())
        {
            return Err(OpenScienceError::InvalidRequest(
                "search query or at least one filter is required".to_owned(),
            ));
        }

        if let Some(bbox) = self.bbox {
            validate_bbox(bbox)?;
        }

        if let (Some(from), Some(to)) = (self.year_from, self.year_to) {
            if from > to {
                return Err(OpenScienceError::InvalidRequest(format!(
                    "year_from ({from}) must not exceed year_to ({to})"
                )));
            }
        }

        let license = self
            .license
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);

        let page = self.page.unwrap_or(DEFAULT_PAGE).max(1);
        let page_size = self
            .page_size
            .unwrap_or(DEFAULT_PAGE_SIZE)
            .clamp(1, MAX_PAGE_SIZE);

        let mut sources = Vec::new();
        if let Some(requested) = &self.sources {
            for &source in requested {
                if !sources.contains(&source) {
                    sources.push(source);
                }
            }
        }
        if sources.is_empty() {
            sources.push(OpenScienceSource::DataCite);
            sources.push(OpenScienceSource::StacIndex);
        }

        Ok(NormalizedSearchRequest {
            query,
            sources,
            bbox: self.bbox,
            year_from: self.year_from,
            year_to: self.year_to,
            license,
            page,
            page_size,
        })
    }
}

pub(crate) fn escape_lucene_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for token in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for ch in token.chars() {
            if matches!(
                ch,
                '\\' | '+'
                    | '-'
                    | '='
                    | '&'
                    | '|'
                    | '>'
                    | '<'
                    | '!'
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | '^'
                    | '"'
                    | '~'
                    | '*'
                    | '?'
                    | ':'
                    | '/'
            ) {
                out.push('\\');
            }
            out.push(ch);
        }
    }
    out
}

pub fn validate_bbox(bbox: [f64; 4]) -> Result<[f64; 4], OpenScienceError> {
    let [min_lon, min_lat, max_lon, max_lat] = bbox;
    if !bbox.iter().all(|v| v.is_finite()) {
        return Err(OpenScienceError::InvalidRequest(
            "bbox coordinates must be finite numbers".to_owned(),
        ));
    }
    if !(-180.0..=180.0).contains(&min_lon)
        || !(-180.0..=180.0).contains(&max_lon)
        || !(-90.0..=90.0).contains(&min_lat)
        || !(-90.0..=90.0).contains(&max_lat)
    {
        return Err(OpenScienceError::InvalidRequest(
            "bbox coordinates out of WGS84 bounds".to_owned(),
        ));
    }
    if min_lat > max_lat {
        return Err(OpenScienceError::InvalidRequest(
            "bbox min latitude must not exceed max latitude".to_owned(),
        ));
    }
    Ok(bbox)
}

fn lon_intervals(west: f64, east: f64) -> [(f64, f64); 2] {
    if west <= east {
        [(west, east), (west, east)]
    } else {
        [(west, 180.0), (-180.0, east)]
    }
}

pub fn bboxes_intersect(a: [f64; 4], b: [f64; 4]) -> bool {
    if a[1] > b[3] || a[3] < b[1] {
        return false;
    }
    let a_lons = lon_intervals(a[0], a[2]);
    let b_lons = lon_intervals(b[0], b[2]);
    for (aw, ae) in a_lons {
        for (bw, be) in b_lons {
            if aw <= be && ae >= bw {
                return true;
            }
        }
    }
    false
}

pub(crate) fn merge_bbox(existing: Option<[f64; 4]>, next: [f64; 4]) -> [f64; 4] {
    let Some([w, s, e, n]) = existing else {
        return next;
    };
    let merged_s = s.min(next[1]);
    let merged_n = n.max(next[3]);
    let (nw, ne) = (next[0], next[2]);

    let a_wraps = w > e;
    let b_wraps = nw > ne;

    let (merged_w, merged_e) = match (a_wraps, b_wraps) {
        (false, false) => (w.min(nw), e.max(ne)),
        (true, true) => {
            let mw = w.min(nw);
            let me = e.max(ne);
            if mw <= me {
                (-180.0, 180.0)
            } else {
                (mw, me)
            }
        }
        (true, false) => merge_wrapping_and_simple(w, e, nw, ne),
        (false, true) => merge_wrapping_and_simple(nw, ne, w, e),
    };

    [merged_w, merged_s, merged_e, merged_n]
}

fn merge_wrapping_and_simple(aw: f64, ae: f64, bw: f64, be: f64) -> (f64, f64) {
    if bw >= aw || be <= ae {
        return (aw, ae);
    }
    if be >= aw && bw <= ae {
        return (-180.0, 180.0);
    }
    if be >= aw {
        let mw = bw.min(aw);
        return if mw <= ae { (-180.0, 180.0) } else { (mw, ae) };
    }
    if bw <= ae {
        let me = be.max(ae);
        return if aw <= me { (-180.0, 180.0) } else { (aw, me) };
    }
    if (aw - bw) <= (be - ae) {
        (bw, ae)
    } else {
        (aw, be)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenScienceFileAsset {
    pub name: String,
    pub download_url: String,
    pub size_bytes: Option<u64>,
    pub checksum: Option<String>,
    pub media_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpenScienceDatasetHit {
    pub id: String,
    pub doi: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub authors: Vec<String>,
    pub publisher: Option<String>,
    pub publication_year: Option<u16>,
    pub license: Option<String>,
    pub source: OpenScienceSource,
    pub landing_url: Option<String>,
    pub bbox: Option<[f64; 4]>,
    pub keywords: Vec<String>,
    pub vertical_datum: Option<String>,
    pub file_count: Option<usize>,
    pub total_size_bytes: Option<u64>,
    pub files_loaded: bool,
    pub files: Vec<OpenScienceFileAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenScienceSourceStatus {
    pub source: OpenScienceSource,
    pub ok: bool,
    pub hit_count: usize,
    pub total_available: Option<u64>,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpenScienceSearchResponse {
    pub hits: Vec<OpenScienceDatasetHit>,
    pub total: u64,
    pub per_source_status: Vec<OpenScienceSourceStatus>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenScienceFilesRequest {
    pub doi_or_id: String,
    #[serde(default)]
    pub source: Option<OpenScienceSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenScienceFilesResponse {
    pub doi_or_id: String,
    pub source: OpenScienceSource,
    pub resolved_repo: String,
    pub files: Vec<OpenScienceFileAsset>,
}

#[derive(Debug, Clone)]
pub struct OpenScienceClientConfig {
    pub datacite_base_url: String,
    pub zenodo_base_url: String,
    pub figshare_base_url: String,
    pub stac_index_base_url: String,
    pub per_source_timeout: Duration,
    pub stac_cache_ttl: Duration,
    pub proxy_policy: ProxyPolicy,
    pub allow_loopback_base_urls: bool,
}

impl Default for OpenScienceClientConfig {
    fn default() -> Self {
        Self {
            datacite_base_url: DEFAULT_DATACITE_BASE_URL.to_owned(),
            zenodo_base_url: DEFAULT_ZENODO_BASE_URL.to_owned(),
            figshare_base_url: DEFAULT_FIGSHARE_BASE_URL.to_owned(),
            stac_index_base_url: DEFAULT_STAC_INDEX_BASE_URL.to_owned(),
            per_source_timeout: Duration::from_secs(DEFAULT_PER_SOURCE_TIMEOUT_SECS),
            stac_cache_ttl: Duration::from_secs(DEFAULT_STAC_CACHE_TTL_SECS),
            proxy_policy: ProxyPolicy::System,
            allow_loopback_base_urls: false,
        }
    }
}

impl OpenScienceClientConfig {
    pub fn with_proxy_policy(mut self, proxy_policy: ProxyPolicy) -> Self {
        self.proxy_policy = proxy_policy;
        self
    }
}

#[derive(Debug, Error)]
pub enum OpenScienceError {
    #[error("invalid open science request: {0}")]
    InvalidRequest(String),
    #[error("unsupported repository for file resolution: {0}")]
    UnsupportedRepository(String),
    #[error("blocked or invalid URL: {0}")]
    InvalidUrl(String),
    #[error("HTTP request failed: {0}")]
    Http(String),
    #[error("failed to parse upstream payload: {0}")]
    Parse(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_accepts_year_only_filter_queries() {
        let req = OpenScienceSearchRequest {
            year_from: Some(2024),
            ..Default::default()
        };
        let norm = req.normalized().expect("year_from only should be valid");
        assert_eq!(norm.query, "");
        assert_eq!(norm.year_from, Some(2024));

        let req_to = OpenScienceSearchRequest {
            year_to: Some(2025),
            ..Default::default()
        };
        assert!(req_to.normalized().is_ok());
    }

    #[test]
    fn escape_lucene_query_escapes_special_syntax_and_dangling_operators() {
        assert_eq!(
            escape_lucene_query("10.5281/zenodo.11223344"),
            r"10.5281\/zenodo.11223344"
        );
        assert_eq!(
            escape_lucene_query("Sentinel-1: mm/yr [EGM2008] + - ! (a) {b} ~ ^ ? *"),
            r"Sentinel\-1\: mm\/yr \[EGM2008\] \+ \- \! \(a\) \{b\} \~ \^ \? \*"
        );
    }

    #[test]
    fn antimeridian_bbox_validation_intersection_and_merge() {
        let nz_fiji = [170.0, -48.0, -175.0, -34.0];
        assert!(validate_bbox(nz_fiji).is_ok());
        assert!(validate_bbox([181.0, -10.0, 170.0, 10.0]).is_err());
        assert!(validate_bbox([170.0, 10.0, -175.0, -10.0]).is_err());

        // Overlaps eastern side [170, 180]
        assert!(bboxes_intersect(nz_fiji, [175.0, -40.0, 179.0, -35.0]));
        // Overlaps western side [-180, -175]
        assert!(bboxes_intersect(nz_fiji, [-179.0, -40.0, -176.0, -35.0]));
        // Both crossing +-180 degrees
        assert!(bboxes_intersect(nz_fiji, [175.0, -40.0, -178.0, -35.0]));
        // Disjoint longitude
        assert!(!bboxes_intersect(nz_fiji, [100.0, -40.0, 120.0, -35.0]));
        assert!(!bboxes_intersect(nz_fiji, [-170.0, -40.0, -150.0, -35.0]));
        // Disjoint latitude
        assert!(!bboxes_intersect(nz_fiji, [175.0, 10.0, -178.0, 20.0]));

        // Merging two antimeridian boxes preserves wrapping
        let merged = merge_bbox(Some(nz_fiji), [168.0, -50.0, -170.0, -30.0]);
        assert_eq!(merged, [168.0, -50.0, -170.0, -30.0]);
    }
}
