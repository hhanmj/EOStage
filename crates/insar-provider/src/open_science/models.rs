use std::time::Duration;

use insar_core::ProxyPolicy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::declarative_catalog::spatial::{
    compute_remote_bboxes, local_polygon_intersects_item, AoiPolygon, Bbox, IntersectionResult,
};

pub const DEFAULT_DATACITE_BASE_URL: &str = "https://api.datacite.org";
pub const DEFAULT_ZENODO_BASE_URL: &str = "https://zenodo.org";
pub const DEFAULT_FIGSHARE_BASE_URL: &str = "https://api.figshare.com";
pub const DEFAULT_STAC_INDEX_BASE_URL: &str = "https://stacindex.org";
pub const DEFAULT_OWID_BASE_URL: &str = "https://ourworldindata.org";
pub const DEFAULT_OWID_SEARCH_BASE_URL: &str = "https://ourworldindata.org/api/search";
pub const DEFAULT_PER_SOURCE_TIMEOUT_SECS: u64 = 12;
pub const DEFAULT_STAC_CACHE_TTL_SECS: u64 = 600;
pub const DEFAULT_ARCGIS_METADATA_CACHE_TTL_SECS: u64 = 600;
pub const DEFAULT_PAGE: u32 = 1;
pub const DEFAULT_PAGE_SIZE: u32 = 20;
pub const MAX_PAGE_SIZE: u32 = 100;
pub const MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_OWID_METADATA_BYTES: usize = 4 * 1024 * 1024;
const MAX_AOI_VERTICES: usize = 50_000;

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
    #[serde(rename = "ckan")]
    Ckan,
    #[serde(rename = "owid")]
    Owid,
    #[serde(rename = "arcgis_feature")]
    ArcgisFeature,
    #[serde(rename = "curated_picks")]
    CuratedPicks,
}

impl OpenScienceSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DataCite => "datacite",
            Self::Zenodo => "zenodo",
            Self::Figshare => "figshare",
            Self::StacIndex => "stac_index",
            Self::Ckan => "ckan",
            Self::Owid => "owid",
            Self::ArcgisFeature => "arcgis_feature",
            Self::CuratedPicks => "curated_picks",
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
    pub aoi_geojson: Option<Value>,
    #[serde(default)]
    pub portal_ids: Option<Vec<String>>,
    #[serde(default)]
    pub resource_formats: Option<Vec<String>>,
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
    pub aoi_geojson: Option<Value>,
    pub aoi_polygons: Vec<AoiPolygon>,
    pub portal_ids: Vec<String>,
    pub resource_formats: Vec<String>,
    pub year_from: Option<u16>,
    pub year_to: Option<u16>,
    pub license: Option<String>,
    pub page: u32,
    pub page_size: u32,
}

impl OpenScienceSearchRequest {
    pub fn normalized(&self) -> Result<NormalizedSearchRequest, OpenScienceError> {
        let query = self.query.trim().to_owned();
        let portal_ids = normalize_string_list(self.portal_ids.as_deref(), false);
        let resource_formats = normalize_format_list(self.resource_formats.as_deref());

        if query.is_empty()
            && self.bbox.is_none()
            && self.aoi_geojson.is_none()
            && self.year_from.is_none()
            && self.year_to.is_none()
            && self.license.as_deref().is_none_or(|s| s.trim().is_empty())
            && portal_ids.is_empty()
            && resource_formats.is_empty()
        {
            return Err(OpenScienceError::InvalidRequest(
                "search query or at least one filter is required".to_owned(),
            ));
        }

        if let Some(bbox) = self.bbox {
            validate_bbox(bbox)?;
        }

        let aoi_polygons = match &self.aoi_geojson {
            Some(geojson) => parse_aoi_geojson(geojson)?,
            None => Vec::new(),
        };

        let effective_bbox = match self.bbox {
            Some(bbox) => Some(bbox),
            None if !aoi_polygons.is_empty() => {
                let remote = compute_remote_bboxes_for_aoi(&aoi_polygons)?;
                let mut merged: Option<[f64; 4]> = None;
                for box_item in remote {
                    merged = Some(merge_bbox(merged, box_item));
                }
                merged
            }
            None => None,
        };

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
            sources.push(OpenScienceSource::CuratedPicks);
        }

        Ok(NormalizedSearchRequest {
            query,
            sources,
            bbox: effective_bbox,
            aoi_geojson: self.aoi_geojson.clone(),
            aoi_polygons,
            portal_ids,
            resource_formats,
            year_from: self.year_from,
            year_to: self.year_to,
            license,
            page,
            page_size,
        })
    }
}

fn normalize_string_list(raw: Option<&[String]>, uppercase: bool) -> Vec<String> {
    let mut out = Vec::new();
    let Some(items) = raw else {
        return out;
    };
    for item in items {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = if uppercase {
            trimmed.to_ascii_uppercase()
        } else {
            trimmed.to_ascii_lowercase()
        };
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    out
}

fn normalize_format_list(raw: Option<&[String]>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(items) = raw else {
        return out;
    };
    for item in items {
        let canonical = canonicalize_format_token(item);
        if !canonical.is_empty() && !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    out
}

pub fn canonicalize_format_token(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(known) = canonicalize_resource_format(Some(trimmed), Some(trimmed), None) {
        return known.to_owned();
    }
    trimmed.to_ascii_uppercase()
}

pub fn canonicalize_resource_format(
    format: Option<&str>,
    media_type: Option<&str>,
    url_or_name: Option<&str>,
) -> Option<&'static str> {
    let fmt = format.map(str::trim).unwrap_or("").to_ascii_lowercase();
    let mime = media_type
        .map(str::trim)
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let path_hint = url_or_name
        .map(str::trim)
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    if matches!(
        fmt.as_str(),
        "geojson" | "geo+json" | "application/geo+json" | "application/vnd.geo+json"
    ) || matches!(
        mime.as_str(),
        "application/geo+json" | "application/vnd.geo+json"
    ) || path_hint.ends_with(".geojson")
    {
        return Some("GEOJSON");
    }

    if matches!(fmt.as_str(), "csv" | "text/csv")
        || mime == "text/csv"
        || path_hint.ends_with(".csv")
    {
        return Some("CSV");
    }

    if matches!(
        fmt.as_str(),
        "geotiff"
            | "geotif"
            | "tif"
            | "tiff"
            | "cog"
            | "cloud optimized geotiff"
            | "image/tiff"
            | "image/geotiff"
    ) || matches!(
        mime.as_str(),
        "image/tiff" | "image/geotiff" | "application/geotiff"
    ) || path_hint.ends_with(".tif")
        || path_hint.ends_with(".tiff")
    {
        return Some("GEOTIFF");
    }

    if matches!(
        fmt.as_str(),
        "shp" | "shapefile" | "esri shapefile" | "application/x-shapefile"
    ) || matches!(
        mime.as_str(),
        "application/x-shapefile" | "application/vnd.shp"
    ) || path_hint.ends_with(".shp")
        || ((fmt == "zip" || mime == "application/zip" || path_hint.ends_with(".zip"))
            && (path_hint.contains("shp")
                || path_hint.contains("shapefile")
                || fmt.contains("shp")))
    {
        return Some("SHAPEFILE");
    }

    if matches!(
        fmt.as_str(),
        "parquet" | "geoparquet" | "application/vnd.apache.parquet" | "application/x-parquet"
    ) || matches!(
        mime.as_str(),
        "application/vnd.apache.parquet" | "application/x-parquet"
    ) || path_hint.ends_with(".parquet")
        || path_hint.ends_with(".geoparquet")
    {
        return Some("PARQUET");
    }

    if matches!(
        fmt.as_str(),
        "netcdf" | "nc" | "nc4" | "netcdf4" | "application/x-netcdf" | "application/netcdf"
    ) || matches!(mime.as_str(), "application/x-netcdf" | "application/netcdf")
        || path_hint.ends_with(".nc")
        || path_hint.ends_with(".nc4")
    {
        return Some("NETCDF");
    }

    None
}

/// Strictly parses a GeoJSON `Polygon`, `MultiPolygon`, `Feature`, or `FeatureCollection`
/// into validated `AoiPolygon` instances. Fails closed on malformed or unsupported inputs.
pub fn parse_aoi_geojson(value: &Value) -> Result<Vec<AoiPolygon>, OpenScienceError> {
    let mut polygons = Vec::new();
    let mut total_vertices = 0usize;
    collect_aoi_polygons(value, &mut polygons, &mut total_vertices)?;
    if polygons.is_empty() {
        return Err(OpenScienceError::InvalidRequest(
            "aoi_geojson must contain at least one Polygon or MultiPolygon".to_owned(),
        ));
    }
    Ok(polygons)
}

fn collect_aoi_polygons(
    value: &Value,
    out: &mut Vec<AoiPolygon>,
    total_vertices: &mut usize,
) -> Result<(), OpenScienceError> {
    let Some(obj) = value.as_object() else {
        return Err(OpenScienceError::InvalidRequest(
            "aoi_geojson must be a GeoJSON object".to_owned(),
        ));
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return Err(OpenScienceError::InvalidRequest(
            "aoi_geojson is missing string 'type'".to_owned(),
        ));
    };
    match kind {
        "Polygon" => {
            let coords = obj.get("coordinates").ok_or_else(|| {
                OpenScienceError::InvalidRequest("Polygon is missing 'coordinates'".to_owned())
            })?;
            out.push(parse_single_polygon_coords(coords, total_vertices)?);
            Ok(())
        }
        "MultiPolygon" => {
            let coords = obj
                .get("coordinates")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    OpenScienceError::InvalidRequest(
                        "MultiPolygon 'coordinates' must be an array".to_owned(),
                    )
                })?;
            if coords.is_empty() {
                return Err(OpenScienceError::InvalidRequest(
                    "MultiPolygon must contain at least one polygon".to_owned(),
                ));
            }
            for poly_coords in coords {
                out.push(parse_single_polygon_coords(poly_coords, total_vertices)?);
            }
            Ok(())
        }
        "Feature" => {
            let geom = obj.get("geometry").ok_or_else(|| {
                OpenScienceError::InvalidRequest("Feature is missing 'geometry'".to_owned())
            })?;
            collect_aoi_polygons(geom, out, total_vertices)
        }
        "FeatureCollection" => {
            let features = obj
                .get("features")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    OpenScienceError::InvalidRequest(
                        "FeatureCollection 'features' must be an array".to_owned(),
                    )
                })?;
            if features.is_empty() {
                return Err(OpenScienceError::InvalidRequest(
                    "FeatureCollection must contain at least one feature".to_owned(),
                ));
            }
            for feat in features {
                collect_aoi_polygons(feat, out, total_vertices)?;
            }
            Ok(())
        }
        other => Err(OpenScienceError::InvalidRequest(format!(
            "unsupported aoi_geojson type '{other}'; expected Polygon, MultiPolygon, Feature, or FeatureCollection"
        ))),
    }
}

fn parse_single_polygon_coords(
    coords: &Value,
    total_vertices: &mut usize,
) -> Result<AoiPolygon, OpenScienceError> {
    let rings = coords.as_array().ok_or_else(|| {
        OpenScienceError::InvalidRequest(
            "Polygon 'coordinates' must be an array of rings".to_owned(),
        )
    })?;
    let first = rings.first().ok_or_else(|| {
        OpenScienceError::InvalidRequest("Polygon must have an exterior ring".to_owned())
    })?;
    let exterior = parse_geojson_ring(first, total_vertices)?;
    let mut holes = Vec::with_capacity(rings.len().saturating_sub(1));
    for ring_val in rings.iter().skip(1) {
        holes.push(parse_geojson_ring(ring_val, total_vertices)?);
    }
    AoiPolygon::new(exterior, holes)
        .map_err(|err| OpenScienceError::InvalidRequest(format!("invalid AOI polygon: {err}")))
}

fn parse_geojson_ring(
    ring_val: &Value,
    total_vertices: &mut usize,
) -> Result<Vec<[f64; 2]>, OpenScienceError> {
    let points = ring_val.as_array().ok_or_else(|| {
        OpenScienceError::InvalidRequest("GeoJSON ring must be an array of positions".to_owned())
    })?;
    *total_vertices = total_vertices.saturating_add(points.len());
    if *total_vertices > MAX_AOI_VERTICES {
        return Err(OpenScienceError::InvalidRequest(format!(
            "aoi_geojson exceeds maximum allowed vertex count ({MAX_AOI_VERTICES})"
        )));
    }
    let mut ring = Vec::with_capacity(points.len());
    for pt in points {
        let arr = pt.as_array().ok_or_else(|| {
            OpenScienceError::InvalidRequest("GeoJSON coordinate must be an array".to_owned())
        })?;
        if arr.len() < 2 {
            return Err(OpenScienceError::InvalidRequest(
                "GeoJSON coordinate must contain [lon, lat]".to_owned(),
            ));
        }
        let lon = arr[0].as_f64().ok_or_else(|| {
            OpenScienceError::InvalidRequest("GeoJSON longitude must be a finite number".to_owned())
        })?;
        let lat = arr[1].as_f64().ok_or_else(|| {
            OpenScienceError::InvalidRequest("GeoJSON latitude must be a finite number".to_owned())
        })?;
        for extra in &arr[2..] {
            let z = extra.as_f64().ok_or_else(|| {
                OpenScienceError::InvalidRequest(
                    "GeoJSON extra coordinate element must be a finite number".to_owned(),
                )
            })?;
            if !z.is_finite() {
                return Err(OpenScienceError::InvalidRequest(
                    "GeoJSON extra coordinate element must be finite".to_owned(),
                ));
            }
        }
        ring.push([lon, lat]);
    }
    Ok(ring)
}

/// Computes antimeridian-safe remote bounding box envelopes for one or more AOI polygons.
/// Never returns raw multi-vertex polygon coordinates.
pub fn compute_remote_bboxes_for_aoi(
    polygons: &[AoiPolygon],
) -> Result<Vec<Bbox>, OpenScienceError> {
    if polygons.is_empty() {
        return Err(OpenScienceError::InvalidRequest(
            "at least one AOI polygon is required".to_owned(),
        ));
    }
    let mut bboxes = Vec::new();
    for poly in polygons {
        let split = compute_remote_bboxes(poly).map_err(|err| {
            OpenScienceError::InvalidRequest(format!("failed to project AOI bbox: {err}"))
        })?;
        for b in split {
            if !bboxes.contains(&b) {
                bboxes.push(b);
            }
        }
    }
    Ok(bboxes)
}

/// Evaluates exact local intersection between a multi-polygon AOI and a catalog item.
/// Fails closed if `item_geometry` is present and malformed.
pub fn local_aoi_intersects_item(
    polygons: &[AoiPolygon],
    item_bbox: Option<Bbox>,
    item_geometry: Option<&Value>,
) -> IntersectionResult {
    let mut intersects = false;
    let mut max_ratio = 0.0_f64;
    for poly in polygons {
        let res = local_polygon_intersects_item(poly, item_bbox, item_geometry);
        if res.intersects {
            intersects = true;
            max_ratio = max_ratio.max(res.overlap_ratio);
        }
    }
    IntersectionResult {
        intersects,
        overlap_ratio: if intersects { max_ratio } else { 0.0 },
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footprint_geojson: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap_ratio: Option<f64>,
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

// --- Phase 2 Declarative Registries & Adapter Models ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CkanPortalSpec {
    pub id: String,
    pub display_name: String,
    pub region: String,
    pub api_base_url: String,
    pub landing_base_url: String,
    pub spatial_param_mode: String,
    pub ckan_major_version: u8,
    #[serde(default)]
    pub trusted_download_hosts: Vec<String>,
    #[serde(default)]
    pub default_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CkanPortalRegistryFile {
    pub schema_version: String,
    pub portals: Vec<CkanPortalSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwidColumnSchema {
    pub key: String,
    pub title_short: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timespan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_short: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwidChartMetadata {
    pub slug: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    pub citation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    pub date_downloaded: String,
    pub columns: Vec<OwidColumnSchema>,
    pub csv_url: String,
    pub metadata_url: String,
    pub landing_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwidFeaturedEntry {
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub units: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwidFeaturedRegistryFile {
    pub schema_version: String,
    pub charts: Vec<OwidFeaturedEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArcgisLayerStyle {
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArcgisLayerSpec {
    pub id: String,
    pub portal_id: String,
    pub display_name: String,
    pub publisher: String,
    pub category: String,
    pub geometry_type: String,
    pub service_url: String,
    #[serde(default)]
    pub out_fields: Vec<String>,
    pub default_max_record_count: u32,
    pub default_style: ArcgisLayerStyle,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArcgisLayerRegistryFile {
    pub schema_version: String,
    pub layers: Vec<ArcgisLayerSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ArcgisLayerQueryRequest {
    pub layer_id: String,
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub aoi_geojson: Option<Value>,
    #[serde(default)]
    pub where_clause: Option<String>,
    #[serde(default)]
    pub max_features: Option<usize>,
    #[serde(default)]
    pub out_fields: Option<Vec<String>>,
    #[serde(default)]
    pub save_to_workspace: bool,
    #[serde(default)]
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArcgisLayerQueryResult {
    pub layer_id: String,
    pub portal_id: String,
    pub display_name: String,
    pub publisher: String,
    pub geometry_type: String,
    pub feature_collection: Value,
    pub feature_count: usize,
    pub vertex_count: usize,
    pub pages_fetched: usize,
    pub bytes_fetched: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<String>,
    pub default_style: ArcgisLayerStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_relative_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CuratedGeosciencePick {
    pub id: String,
    pub provider_id: String,
    pub publisher: String,
    #[serde(default)]
    pub doi: Option<String>,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub publication_year: Option<u16>,
    pub landing_url: String,
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub vertical_datum: Option<String>,
    #[serde(default)]
    pub citation_text: Option<String>,
    pub resolve_strategy: String,
    #[serde(default)]
    pub direct_assets: Vec<OpenScienceFileAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CuratedPicksRegistryFile {
    pub schema_version: String,
    pub picks: Vec<CuratedGeosciencePick>,
}

#[derive(Debug, Clone)]
pub struct OpenScienceClientConfig {
    pub datacite_base_url: String,
    pub zenodo_base_url: String,
    pub figshare_base_url: String,
    pub stac_index_base_url: String,
    pub owid_base_url: String,
    pub owid_search_base_url: String,
    pub per_source_timeout: Duration,
    pub stac_cache_ttl: Duration,
    pub arcgis_metadata_cache_ttl: Duration,
    pub proxy_policy: ProxyPolicy,
    pub allow_loopback_base_urls: bool,
    pub ckan_portals_override: Option<Vec<CkanPortalSpec>>,
    pub arcgis_layers_override: Option<Vec<ArcgisLayerSpec>>,
    pub curated_picks_override: Option<Vec<CuratedGeosciencePick>>,
}

impl Default for OpenScienceClientConfig {
    fn default() -> Self {
        Self {
            datacite_base_url: DEFAULT_DATACITE_BASE_URL.to_owned(),
            zenodo_base_url: DEFAULT_ZENODO_BASE_URL.to_owned(),
            figshare_base_url: DEFAULT_FIGSHARE_BASE_URL.to_owned(),
            stac_index_base_url: DEFAULT_STAC_INDEX_BASE_URL.to_owned(),
            owid_base_url: DEFAULT_OWID_BASE_URL.to_owned(),
            owid_search_base_url: DEFAULT_OWID_SEARCH_BASE_URL.to_owned(),
            per_source_timeout: Duration::from_secs(DEFAULT_PER_SOURCE_TIMEOUT_SECS),
            stac_cache_ttl: Duration::from_secs(DEFAULT_STAC_CACHE_TTL_SECS),
            arcgis_metadata_cache_ttl: Duration::from_secs(DEFAULT_ARCGIS_METADATA_CACHE_TTL_SECS),
            proxy_policy: ProxyPolicy::System,
            allow_loopback_base_urls: false,
            ckan_portals_override: None,
            arcgis_layers_override: None,
            curated_picks_override: None,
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
        assert_eq!(
            norm.sources,
            vec![
                OpenScienceSource::DataCite,
                OpenScienceSource::StacIndex,
                OpenScienceSource::CuratedPicks,
            ]
        );

        let req_to = OpenScienceSearchRequest {
            year_to: Some(2025),
            ..Default::default()
        };
        assert!(req_to.normalized().is_ok());
    }

    #[test]
    fn normalized_validates_aoi_geojson_and_canonicalizes_formats() {
        let req = OpenScienceSearchRequest {
            aoi_geojson: Some(serde_json::json!({
                "type": "Polygon",
                "coordinates": [[
                    [-122.5, 37.5],
                    [-122.0, 37.5],
                    [-122.0, 38.0],
                    [-122.5, 38.0],
                    [-122.5, 37.5]
                ]]
            })),
            resource_formats: Some(vec![
                "geojson".to_owned(),
                "tif".to_owned(),
                "shp".to_owned(),
                "nc4".to_owned(),
            ]),
            ..Default::default()
        };
        let norm = req.normalized().expect("valid polygon aoi");
        assert_eq!(norm.aoi_polygons.len(), 1);
        assert_eq!(norm.bbox, Some([-122.5, 37.5, -122.0, 38.0]));
        assert_eq!(
            norm.resource_formats,
            vec!["GEOJSON", "GEOTIFF", "SHAPEFILE", "NETCDF"]
        );

        // Malformed AOI fails closed
        let bad = OpenScienceSearchRequest {
            aoi_geojson: Some(serde_json::json!({
                "type": "Polygon",
                "coordinates": [[[10.0, 10.0], [11.0, 11.0]]]
            })),
            ..Default::default()
        };
        assert!(bad.normalized().is_err());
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

    #[test]
    fn phase2_source_enum_serde_roundtrip() {
        for (source, expected) in [
            (OpenScienceSource::Ckan, "\"ckan\""),
            (OpenScienceSource::Owid, "\"owid\""),
            (OpenScienceSource::ArcgisFeature, "\"arcgis_feature\""),
            (OpenScienceSource::CuratedPicks, "\"curated_picks\""),
        ] {
            let encoded = serde_json::to_string(&source).expect("serialize");
            assert_eq!(encoded, expected);
            let decoded: OpenScienceSource = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, source);
        }
    }
}
