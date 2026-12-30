use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use crate::declarative_catalog::security::validate_url_with_policy_and_addrs;
use crate::declarative_catalog::spatial::{compute_remote_bboxes_from_bbox, AoiPolygon, Bbox};

use super::models::{
    bboxes_intersect, compute_remote_bboxes_for_aoi, local_aoi_intersects_item, parse_aoi_geojson,
    validate_bbox, ArcgisLayerQueryRequest, ArcgisLayerQueryResult, ArcgisLayerRegistryFile,
    ArcgisLayerSpec, NormalizedSearchRequest, OpenScienceClientConfig, OpenScienceDatasetHit,
    OpenScienceError, OpenScienceSource,
};
use super::SourceSearchOutcome;

const EMBEDDED_ARCGIS_LAYERS_JSON: &str = include_str!("arcgis_layers.json");
const EXPECTED_SCHEMA_VERSION: &str = "eostage.arcgis_layers.v1";

pub const MAX_ARCGIS_AOI_AREA_DEG2: f64 = 25.0;
pub const MAX_ARCGIS_PAGES: usize = 10;
pub const MAX_ARCGIS_FEATURES: usize = 5_000;
pub const MAX_ARCGIS_TOTAL_VERTICES: usize = 250_000;
pub const MAX_ARCGIS_PAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ARCGIS_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const MAX_SERVER_PAGE_SIZE: u32 = 1_000;
const MAX_METADATA_CACHE_ENTRIES: usize = 32;
const MAX_WHERE_CLAUSE_LEN: usize = 512;

#[derive(Debug, Clone, PartialEq)]
pub struct ArcgisLayerServiceMeta {
    pub max_record_count: Option<u32>,
    pub supports_pagination: bool,
    pub extent_bbox: Option<Bbox>,
}

#[derive(Debug, Clone)]
struct CachedLayerMeta {
    fetched_at: Instant,
    meta: ArcgisLayerServiceMeta,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ArcgisQueryLimits {
    pub max_pages: usize,
    pub max_features: usize,
    pub max_total_vertices: usize,
    pub max_page_bytes: usize,
    pub max_total_bytes: usize,
    pub max_aoi_area_deg2: f64,
}

impl Default for ArcgisQueryLimits {
    fn default() -> Self {
        Self {
            max_pages: MAX_ARCGIS_PAGES,
            max_features: MAX_ARCGIS_FEATURES,
            max_total_vertices: MAX_ARCGIS_TOTAL_VERTICES,
            max_page_bytes: MAX_ARCGIS_PAGE_BYTES,
            max_total_bytes: MAX_ARCGIS_TOTAL_BYTES,
            max_aoi_area_deg2: MAX_ARCGIS_AOI_AREA_DEG2,
        }
    }
}

static EMBEDDED_LAYERS: OnceLock<Result<Vec<ArcgisLayerSpec>, String>> = OnceLock::new();
static METADATA_CACHE: OnceLock<Mutex<HashMap<String, CachedLayerMeta>>> = OnceLock::new();

fn metadata_cache() -> &'static Mutex<HashMap<String, CachedLayerMeta>> {
    METADATA_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_arcgis_metadata_cache() {
    let mut guard = metadata_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.clear();
}

pub fn embedded_arcgis_layers() -> Result<Vec<ArcgisLayerSpec>, OpenScienceError> {
    let cached = EMBEDDED_LAYERS.get_or_init(|| {
        parse_and_validate_layers_json(EMBEDDED_ARCGIS_LAYERS_JSON, false)
            .map_err(|err| err.to_string())
    });
    match cached {
        Ok(layers) => Ok(layers.clone()),
        Err(msg) => Err(OpenScienceError::Parse(msg.clone())),
    }
}

fn parse_and_validate_layers_json(
    raw: &str,
    allow_loopback: bool,
) -> Result<Vec<ArcgisLayerSpec>, OpenScienceError> {
    let file: ArcgisLayerRegistryFile = serde_json::from_str(raw).map_err(|err| {
        OpenScienceError::Parse(format!("invalid ArcGIS layers registry JSON: {err}"))
    })?;
    if file.schema_version.trim() != EXPECTED_SCHEMA_VERSION {
        return Err(OpenScienceError::Parse(format!(
            "unsupported ArcGIS layers registry schema_version '{}'",
            file.schema_version
        )));
    }
    let mut seen_ids = HashSet::new();
    for layer in &file.layers {
        validate_arcgis_layer_spec(layer, allow_loopback)?;
        let id_lc = layer.id.trim().to_ascii_lowercase();
        if !seen_ids.insert(id_lc) {
            return Err(OpenScienceError::Parse(format!(
                "duplicate ArcGIS layer id '{}'",
                layer.id
            )));
        }
    }
    Ok(file.layers)
}

pub fn validate_arcgis_layer_spec(
    spec: &ArcgisLayerSpec,
    allow_loopback: bool,
) -> Result<(), OpenScienceError> {
    let id = spec.id.trim();
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(OpenScienceError::InvalidRequest(format!(
            "invalid ArcGIS layer id '{}'",
            spec.id
        )));
    }
    if spec.display_name.trim().is_empty() {
        return Err(OpenScienceError::InvalidRequest(format!(
            "ArcGIS layer '{id}' display_name must not be empty"
        )));
    }
    if spec.default_max_record_count == 0 {
        return Err(OpenScienceError::InvalidRequest(format!(
            "ArcGIS layer '{id}' default_max_record_count must be > 0"
        )));
    }
    for field in &spec.out_fields {
        validate_field_name(field)?;
    }
    validate_url_with_policy_and_addrs(&spec.service_url, allow_loopback, &[], false, false)
        .map_err(|err| {
            OpenScienceError::InvalidUrl(format!(
                "ssrf_blocked: ArcGIS layer '{id}' service_url rejected: {err}"
            ))
        })?;
    Ok(())
}

fn validate_field_name(field: &str) -> Result<String, OpenScienceError> {
    let trimmed = field.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(OpenScienceError::InvalidRequest(format!(
            "invalid ArcGIS out_fields identifier '{field}'"
        )));
    }
    Ok(trimmed.to_owned())
}

fn sanitize_where_clause(raw: Option<&str>) -> Result<String, OpenScienceError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok("1=1".to_owned());
    };
    if trimmed.len() > MAX_WHERE_CLAUSE_LEN {
        return Err(OpenScienceError::InvalidRequest(format!(
            "where_clause exceeds {MAX_WHERE_CLAUSE_LEN} characters"
        )));
    }
    if trimmed.bytes().any(|b| b.is_ascii_control())
        || trimmed.contains(';')
        || trimmed.contains("--")
        || trimmed.contains("/*")
        || trimmed.contains("*/")
    {
        return Err(OpenScienceError::InvalidRequest(
            "where_clause contains disallowed SQL comment or statement separator".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn active_layers(
    config: &OpenScienceClientConfig,
) -> Result<Vec<ArcgisLayerSpec>, OpenScienceError> {
    if let Some(layers) = &config.arcgis_layers_override {
        for layer in layers {
            validate_arcgis_layer_spec(layer, config.allow_loopback_base_urls)?;
        }
        return Ok(layers.clone());
    }
    embedded_arcgis_layers()
}

/// Optional cached metadata preflight (`GET <service_url>?f=json`, TTL 600s, max 32 entries).
pub fn fetch_arcgis_layer_metadata(
    service_url: &str,
    config: &OpenScienceClientConfig,
) -> Result<ArcgisLayerServiceMeta, OpenScienceError> {
    let key = service_url.trim().trim_end_matches('/').to_owned();
    let ttl = config.arcgis_metadata_cache_ttl;
    if ttl > Duration::ZERO {
        let guard = metadata_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get(&key) {
            if entry.fetched_at.elapsed() < ttl {
                return Ok(entry.meta.clone());
            }
        }
    }

    let mut url = Url::parse(&key).map_err(|err| {
        OpenScienceError::InvalidUrl(format!("malformed ArcGIS service_url: {err}"))
    })?;
    url.query_pairs_mut().append_pair("f", "json");

    let bytes = super::fetch_pinned_bounded_bytes(
        &url,
        &[],
        MAX_ARCGIS_PAGE_BYTES,
        "application/json",
        "ArcGIS",
        config,
    )?;
    let raw: ArcgisServiceInfoPayload = serde_json::from_slice(&bytes)
        .map_err(|err| OpenScienceError::Parse(format!("invalid ArcGIS metadata JSON: {err}")))?;
    if raw.error.is_some() {
        return Err(OpenScienceError::Http(
            "upstream_http_error: ArcGIS metadata endpoint returned an error object".to_owned(),
        ));
    }

    let extent_bbox = raw.extent.and_then(|ext| {
        let is_wgs84 = ext
            .spatial_reference
            .as_ref()
            .is_some_and(|sr| sr.wkid == Some(4326) || sr.latest_wkid == Some(4326));
        if !is_wgs84 {
            return None;
        }
        match (ext.xmin, ext.ymin, ext.xmax, ext.ymax) {
            (Some(w), Some(s), Some(e), Some(n)) => validate_bbox([w, s, e, n]).ok(),
            _ => None,
        }
    });

    let meta = ArcgisLayerServiceMeta {
        max_record_count: raw.max_record_count.filter(|&n| n > 0),
        supports_pagination: raw
            .advanced_query_capabilities
            .and_then(|caps| caps.supports_pagination)
            .unwrap_or(true),
        extent_bbox,
    };

    if ttl > Duration::ZERO {
        let mut guard = metadata_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= MAX_METADATA_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.retain(|_, entry| entry.fetched_at.elapsed() < ttl);
            if guard.len() >= MAX_METADATA_CACHE_ENTRIES {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.fetched_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                }
            }
        }
        guard.insert(
            key,
            CachedLayerMeta {
                fetched_at: Instant::now(),
                meta: meta.clone(),
            },
        );
    }

    Ok(meta)
}

/// Executes a bounded, envelope-first ArcGIS FeatureServer `/query?f=geojson` spatial query.
pub fn query_arcgis_layer(
    request: &ArcgisLayerQueryRequest,
    config: &OpenScienceClientConfig,
) -> Result<ArcgisLayerQueryResult, OpenScienceError> {
    query_arcgis_layer_with_limits(request, config, ArcgisQueryLimits::default())
}

pub(crate) fn query_arcgis_layer_with_limits(
    request: &ArcgisLayerQueryRequest,
    config: &OpenScienceClientConfig,
    limits: ArcgisQueryLimits,
) -> Result<ArcgisLayerQueryResult, OpenScienceError> {
    // 1. Validate request & lookup layer BEFORE any network call (zero side effects before rejection).
    let layers = active_layers(config)?;
    let layer = layers
        .iter()
        .find(|l| l.id.eq_ignore_ascii_case(request.layer_id.trim()))
        .ok_or_else(|| {
            OpenScienceError::InvalidRequest(format!(
                "unknown ArcGIS layer_id '{}'",
                request.layer_id
            ))
        })?;

    let where_clause = sanitize_where_clause(request.where_clause.as_deref())?;
    let explicit_narrowing = where_clause != "1=1" || request.max_features.is_some();

    let out_fields: Vec<String> = match &request.out_fields {
        Some(requested) if !requested.is_empty() => requested
            .iter()
            .map(|f| validate_field_name(f))
            .collect::<Result<Vec<_>, _>>()?,
        _ => layer.out_fields.clone(),
    };

    if let Some(bbox) = request.bbox {
        validate_bbox(bbox)?;
    }

    let aoi_polygons: Vec<AoiPolygon> = match &request.aoi_geojson {
        Some(geojson) => parse_aoi_geojson(geojson)?,
        None => Vec::new(),
    };

    let remote_bboxes: Vec<Bbox> = if !aoi_polygons.is_empty() {
        compute_remote_bboxes_for_aoi(&aoi_polygons)?
    } else if let Some(bbox) = request.bbox {
        compute_remote_bboxes_from_bbox(bbox)
            .map_err(|err| OpenScienceError::InvalidRequest(err.to_string()))?
    } else {
        return Err(OpenScienceError::InvalidRequest(
            "ArcGIS spatial query requires bbox or aoi_geojson".to_owned(),
        ));
    };

    // 2. Enforce AOI area guard (default 25 deg^2) unless user explicitly narrowed where / max_features.
    let aoi_area_deg2: f64 = remote_bboxes
        .iter()
        .map(|[w, s, e, n]| (e - w).max(0.0) * (n - s).max(0.0))
        .sum();
    if aoi_area_deg2 > limits.max_aoi_area_deg2 && !explicit_narrowing {
        return Err(OpenScienceError::InvalidRequest(format!(
            "requested AOI area ({aoi_area_deg2:.2} deg^2) exceeds maximum {:.1} deg^2; narrow the AOI or specify where_clause or max_features",
            limits.max_aoi_area_deg2
        )));
    }

    let feature_cap = request
        .max_features
        .map(|m| m.clamp(1, limits.max_features))
        .unwrap_or(limits.max_features);

    // 3. Optional cached metadata preflight to discover server maxRecordCount.
    let server_meta = if config.arcgis_metadata_cache_ttl > Duration::ZERO {
        fetch_arcgis_layer_metadata(&layer.service_url, config).ok()
    } else {
        None
    };
    let effective_page_size = server_meta
        .as_ref()
        .and_then(|m| m.max_record_count)
        .unwrap_or(layer.default_max_record_count)
        .clamp(1, MAX_SERVER_PAGE_SIZE)
        .min(feature_cap.min(u32::MAX as usize) as u32)
        .max(1);
    let supports_pagination = server_meta
        .as_ref()
        .map(|m| m.supports_pagination)
        .unwrap_or(true);

    let out_fields_param = out_fields.join(",");
    let is_point_layer = layer.geometry_type.eq_ignore_ascii_case("Point")
        || layer.geometry_type.eq_ignore_ascii_case("MultiPoint");

    let mut features: Vec<Value> = Vec::new();
    let mut seen_feature_keys: HashSet<String> = HashSet::new();
    let mut pages_fetched: usize = 0;
    let mut bytes_fetched: usize = 0;
    let mut vertex_count: usize = 0;
    let mut truncated = false;
    let mut truncation_reason: Option<String> = None;

    'bbox_loop: for bbox in &remote_bboxes {
        let [west, south, east, north] = *bbox;
        let max_allowable_offset = if is_point_layer {
            None
        } else {
            Some(adaptive_max_allowable_offset(*bbox))
        };
        let mut offset: usize = 0;

        loop {
            if pages_fetched >= limits.max_pages {
                truncated = true;
                truncation_reason = Some(format!(
                    "truncated_result: reached page limit ({} pages)",
                    limits.max_pages
                ));
                break 'bbox_loop;
            }
            if bytes_fetched >= limits.max_total_bytes {
                truncated = true;
                truncation_reason = Some(format!(
                    "truncated_result: reached total payload budget ({} bytes)",
                    limits.max_total_bytes
                ));
                break 'bbox_loop;
            }
            if features.len() >= feature_cap {
                truncated = true;
                truncation_reason = Some(format!(
                    "truncated_result: reached feature limit ({feature_cap} features)"
                ));
                break 'bbox_loop;
            }

            let mut url = Url::parse(&format!(
                "{}/query",
                layer.service_url.trim_end_matches('/')
            ))
            .map_err(|err| {
                OpenScienceError::InvalidUrl(format!("malformed ArcGIS query URL: {err}"))
            })?;
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("f", "geojson");
                pairs.append_pair("where", &where_clause);
                pairs.append_pair("geometry", &format!("{west},{south},{east},{north}"));
                pairs.append_pair("geometryType", "esriGeometryEnvelope");
                pairs.append_pair("inSR", "4326");
                pairs.append_pair("spatialRel", "esriSpatialRelIntersects");
                pairs.append_pair("outSR", "4326");
                if !out_fields_param.is_empty() {
                    pairs.append_pair("outFields", &out_fields_param);
                }
                pairs.append_pair("resultRecordCount", &effective_page_size.to_string());
                if offset > 0 {
                    pairs.append_pair("resultOffset", &offset.to_string());
                }
                if let Some(simplify_deg) = max_allowable_offset {
                    pairs.append_pair("maxAllowableOffset", &format!("{simplify_deg}"));
                }
                pairs.append_pair("geometryPrecision", "6");
            }

            let remaining_budget = limits.max_total_bytes.saturating_sub(bytes_fetched);
            let this_page_cap = limits.max_page_bytes.min(remaining_budget.max(1));

            let bytes = match super::fetch_pinned_bounded_bytes(
                &url,
                &[],
                this_page_cap,
                "application/geo+json, application/json",
                &format!("ArcGIS({})", layer.id),
                config,
            ) {
                Ok(b) => b,
                Err(OpenScienceError::Parse(msg))
                    if msg.contains("payload_too_large") && !features.is_empty() =>
                {
                    truncated = true;
                    truncation_reason = Some(format!(
                        "truncated_result: reached total payload budget ({} bytes)",
                        limits.max_total_bytes
                    ));
                    break 'bbox_loop;
                }
                Err(err) => return Err(err),
            };

            pages_fetched = pages_fetched.saturating_add(1);
            bytes_fetched = bytes_fetched.saturating_add(bytes.len());

            let payload: Value = serde_json::from_slice(&bytes).map_err(|err| {
                OpenScienceError::Parse(format!(
                    "invalid ArcGIS({}) GeoJSON payload: {err}",
                    layer.id
                ))
            })?;

            if payload.get("error").is_some() {
                return Err(OpenScienceError::Http(format!(
                    "upstream_http_error: ArcGIS({}) query returned an error object",
                    layer.id
                )));
            }

            let raw_features = payload
                .get("features")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    OpenScienceError::Parse(format!(
                        "ArcGIS({}) GeoJSON missing 'features' array",
                        layer.id
                    ))
                })?;

            let exceeded_transfer_limit = payload
                .get("exceededTransferLimit")
                .and_then(Value::as_bool)
                .or_else(|| {
                    payload
                        .get("properties")
                        .and_then(|p| p.get("exceededTransferLimit"))
                        .and_then(Value::as_bool)
                });

            let raw_count = raw_features.len();
            for feat in raw_features {
                if !aoi_polygons.is_empty() {
                    let geom = feat.get("geometry");
                    let res = local_aoi_intersects_item(&aoi_polygons, None, geom);
                    if !res.intersects {
                        continue;
                    }
                }

                let dedup_key = feature_dedup_key(feat);
                if !seen_feature_keys.insert(dedup_key) {
                    continue;
                }

                let feat_vertices = count_geometry_vertices(feat.get("geometry"));
                if vertex_count.saturating_add(feat_vertices) > limits.max_total_vertices {
                    truncated = true;
                    truncation_reason = Some(format!(
                        "truncated_result: reached vertex limit ({} vertices)",
                        limits.max_total_vertices
                    ));
                    break 'bbox_loop;
                }
                if features.len() >= feature_cap {
                    truncated = true;
                    truncation_reason = Some(format!(
                        "truncated_result: reached feature limit ({feature_cap} features)"
                    ));
                    break 'bbox_loop;
                }

                vertex_count = vertex_count.saturating_add(feat_vertices);
                features.push(feat.clone());
            }

            let has_more = match exceeded_transfer_limit {
                Some(true) => true,
                Some(false) => false,
                None => raw_count >= effective_page_size as usize,
            };
            if !has_more || raw_count == 0 {
                break;
            }
            if !supports_pagination {
                truncated = true;
                truncation_reason = Some(
                    "truncated_result: server exceeded transfer limit and does not support pagination"
                        .to_owned(),
                );
                break 'bbox_loop;
            }
            offset = offset.saturating_add(raw_count);
        }
    }

    let feature_count = features.len();
    let feature_collection = json!({
        "type": "FeatureCollection",
        "features": features,
    });

    Ok(ArcgisLayerQueryResult {
        layer_id: layer.id.clone(),
        portal_id: layer.portal_id.clone(),
        display_name: layer.display_name.clone(),
        publisher: layer.publisher.clone(),
        geometry_type: layer.geometry_type.clone(),
        feature_collection,
        feature_count,
        vertex_count,
        pages_fetched,
        bytes_fetched,
        truncated,
        truncation_reason,
        default_style: layer.default_style.clone(),
        workspace_relative_path: None,
    })
}

/// Discovers matching embedded/configured ArcGIS FeatureServer layers in-memory
/// for unified federated discovery (`OpenScienceSource::ArcgisFeature`).
pub fn search_arcgis_layers(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<(Vec<OpenScienceDatasetHit>, Option<u64>), OpenScienceError> {
    let outcome = search_arcgis_layers_outcome(request, config)?;
    Ok((outcome.hits, outcome.total_available))
}

pub(crate) fn search_arcgis_layers_outcome(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<SourceSearchOutcome, OpenScienceError> {
    if !request.resource_formats.is_empty()
        && !request
            .resource_formats
            .iter()
            .any(|fmt| fmt.eq_ignore_ascii_case("GEOJSON"))
    {
        return Ok(SourceSearchOutcome {
            hits: Vec::new(),
            total_available: Some(0),
            warning: None,
        });
    }

    const NTAD_COVERAGE_BBOX: Bbox = [-180.0, 18.0, -64.0, 72.0];
    const NTAD_LICENSE: &str = "US Public Domain (DOT/BTS)";

    if let Some(lic_filter) = &request.license {
        let filter_lc = lic_filter.to_ascii_lowercase();
        if !NTAD_LICENSE.to_ascii_lowercase().contains(&filter_lc) {
            return Ok(SourceSearchOutcome {
                hits: Vec::new(),
                total_available: Some(0),
                warning: None,
            });
        }
    }

    let mut overlap_ratio: Option<f64> = None;
    if !request.aoi_polygons.is_empty() {
        let res = local_aoi_intersects_item(&request.aoi_polygons, Some(NTAD_COVERAGE_BBOX), None);
        if !res.intersects {
            return Ok(SourceSearchOutcome {
                hits: Vec::new(),
                total_available: Some(0),
                warning: None,
            });
        }
        overlap_ratio = Some(res.overlap_ratio);
    } else if let Some(req_bbox) = request.bbox {
        if !bboxes_intersect(NTAD_COVERAGE_BBOX, req_bbox) {
            return Ok(SourceSearchOutcome {
                hits: Vec::new(),
                total_available: Some(0),
                warning: None,
            });
        }
    }

    let layers = active_layers(config)?;
    let tokens: Vec<String> = request
        .query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let mut hits = Vec::new();
    for layer in layers {
        if !request.portal_ids.is_empty()
            && !request.portal_ids.iter().any(|pid| {
                pid.eq_ignore_ascii_case(&layer.id) || pid.eq_ignore_ascii_case(&layer.portal_id)
            })
        {
            continue;
        }
        if !tokens.is_empty() {
            let haystack = format!(
                "{} {} {} {} {} {} {}",
                layer.id,
                layer.portal_id,
                layer.display_name,
                layer.publisher,
                layer.category,
                layer.geometry_type,
                layer.out_fields.join(" ")
            )
            .to_ascii_lowercase();
            if !tokens.iter().all(|tok| haystack.contains(tok.as_str())) {
                continue;
            }
        }
        hits.push(OpenScienceDatasetHit {
            id: format!("arcgis:{}", layer.id),
            doi: None,
            title: layer.display_name,
            description: Some(format!(
                "{} vector layer ({}) from {}. Supports bounded AOI GeoJSON spatial overlay.",
                layer.category, layer.geometry_type, layer.publisher
            )),
            authors: Vec::new(),
            publisher: Some(layer.publisher),
            publication_year: None,
            license: Some(NTAD_LICENSE.to_owned()),
            source: OpenScienceSource::ArcgisFeature,
            landing_url: Some(layer.service_url),
            bbox: Some(NTAD_COVERAGE_BBOX),
            keywords: vec![
                "arcgis".to_owned(),
                "ntad".to_owned(),
                layer.category,
                layer.geometry_type.to_ascii_lowercase(),
                "geojson".to_owned(),
            ],
            vertical_datum: None,
            file_count: None,
            total_size_bytes: None,
            files_loaded: false,
            files: Vec::new(),
            portal_id: Some(layer.id),
            footprint_geojson: None,
            citation_text: None,
            units: None,
            overlap_ratio,
        });
    }

    super::rank_hits(&mut hits, request);
    let total = hits.len() as u64;
    let start =
        ((request.page.saturating_sub(1)) as usize).saturating_mul(request.page_size as usize);
    let paged = if start < hits.len() {
        let end = start
            .saturating_add(request.page_size as usize)
            .min(hits.len());
        hits.drain(start..end).collect()
    } else {
        Vec::new()
    };

    Ok(SourceSearchOutcome {
        hits: paged,
        total_available: Some(total),
        warning: None,
    })
}

fn adaptive_max_allowable_offset(bbox: Bbox) -> f64 {
    let span = (bbox[2] - bbox[0]).abs().max((bbox[3] - bbox[1]).abs());
    if span < 0.5 {
        0.0001
    } else if span <= 2.0 {
        0.0005
    } else {
        0.002
    }
}

fn feature_dedup_key(feat: &Value) -> String {
    if let Some(id_val) = feat.get("id") {
        if !id_val.is_null() {
            return format!("id:{id_val}");
        }
    }
    if let Some(props) = feat.get("properties").and_then(Value::as_object) {
        for key in [
            "OBJECTID",
            "objectid",
            "OBJECTID_1",
            "FID",
            "fid",
            "GlobalID",
            "globalid",
        ] {
            if let Some(val) = props.get(key) {
                if !val.is_null() {
                    return format!("{key}:{val}");
                }
            }
        }
    }
    format!(
        "anon:{}",
        serde_json::to_string(feat).unwrap_or_else(|_| "unknown".to_owned())
    )
}

fn count_geometry_vertices(geom: Option<&Value>) -> usize {
    let Some(obj) = geom.and_then(Value::as_object) else {
        return 0;
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return 0;
    };
    if kind == "GeometryCollection" {
        return obj
            .get("geometries")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter().fold(0usize, |acc, g| {
                    acc.saturating_add(count_geometry_vertices(Some(g)))
                })
            })
            .unwrap_or(0);
    }
    let Some(coords) = obj.get("coordinates") else {
        return 0;
    };
    count_coord_positions(coords)
}

fn count_coord_positions(val: &Value) -> usize {
    let Some(arr) = val.as_array() else {
        return 0;
    };
    if arr.len() >= 2 && arr[0].is_number() && arr[1].is_number() {
        return 1;
    }
    arr.iter().fold(0usize, |acc, item| {
        acc.saturating_add(count_coord_positions(item))
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArcgisServiceInfoPayload {
    #[serde(default)]
    max_record_count: Option<u32>,
    #[serde(default)]
    advanced_query_capabilities: Option<ArcgisAdvancedQueryCapabilities>,
    #[serde(default)]
    extent: Option<ArcgisExtent>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArcgisAdvancedQueryCapabilities {
    #[serde(default)]
    supports_pagination: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArcgisExtent {
    #[serde(default)]
    xmin: Option<f64>,
    #[serde(default)]
    ymin: Option<f64>,
    #[serde(default)]
    xmax: Option<f64>,
    #[serde(default)]
    ymax: Option<f64>,
    #[serde(default)]
    spatial_reference: Option<ArcgisSpatialReference>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArcgisSpatialReference {
    #[serde(default)]
    wkid: Option<u32>,
    #[serde(default)]
    latest_wkid: Option<u32>,
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;
    use crate::open_science::models::ArcgisLayerStyle;
    use crate::open_science::tests::{http_json_response, serve_sequence};

    fn test_layer(addr: std::net::SocketAddr, geom_type: &str) -> ArcgisLayerSpec {
        ArcgisLayerSpec {
            id: "test_ntad".to_owned(),
            portal_id: "bts_ntad".to_owned(),
            display_name: "Test NTAD Layer".to_owned(),
            publisher: "BTS".to_owned(),
            category: "linear_infrastructure".to_owned(),
            geometry_type: geom_type.to_owned(),
            service_url: format!("http://{addr}/FeatureServer/0"),
            out_fields: vec!["OBJECTID".to_owned(), "NAME".to_owned()],
            default_max_record_count: 2,
            default_style: ArcgisLayerStyle {
                color: "#ef4444".to_owned(),
                radius: None,
                width: Some(2.0),
            },
        }
    }

    #[test]
    fn arcgis_layers_registry_json_valid() {
        let layers = embedded_arcgis_layers().expect("embedded ArcGIS layers must parse");
        assert_eq!(layers.len(), 4);
        for expected_id in [
            "ntad_bridges",
            "ntad_railways",
            "ntad_pipelines_ng",
            "ntad_roads_nhs",
        ] {
            assert!(
                layers.iter().any(|l| l.id == expected_id),
                "missing expected NTAD layer {expected_id}"
            );
        }
        for layer in &layers {
            assert!(
                layer.service_url.starts_with("https://"),
                "layer {} service_url must be HTTPS",
                layer.id
            );
            assert!(
                !layer.service_url.contains('<'),
                "layer {} service_url must not contain placeholders",
                layer.id
            );
            assert!(!layer.out_fields.is_empty());
        }
    }

    #[test]
    fn arcgis_pagination_and_dedup_across_antimeridian() {
        // Antimeridian-crossing bbox [179.0, -18.0, -179.0, -17.0] splits into 2 bboxes:
        //   East: [179.0, -18.0, 180.0, -17.0] -> 2 pages (exceededTransferLimit=true then false)
        //   West: [-180.0, -18.0, -179.0, -17.0] -> 1 page containing duplicate OBJECTID=2 + new OBJECTID=4
        let east_p1 = json!({
            "type": "FeatureCollection",
            "properties": { "exceededTransferLimit": true },
            "features": [
                {
                    "type": "Feature",
                    "id": 1,
                    "properties": { "OBJECTID": 1, "NAME": "Line A" },
                    "geometry": { "type": "LineString", "coordinates": [[179.1, -17.5], [179.6, -17.5]] }
                },
                {
                    "type": "Feature",
                    "id": 2,
                    "properties": { "OBJECTID": 2, "NAME": "Crossing Line" },
                    "geometry": { "type": "LineString", "coordinates": [[179.8, -17.4], [180.0, -17.4]] }
                }
            ]
        })
        .to_string();

        let east_p2 = json!({
            "type": "FeatureCollection",
            "properties": { "exceededTransferLimit": false },
            "features": [
                {
                    "type": "Feature",
                    "id": 3,
                    "properties": { "OBJECTID": 3, "NAME": "Line C" },
                    "geometry": { "type": "LineString", "coordinates": [[179.2, -17.2], [179.5, -17.2]] }
                }
            ]
        })
        .to_string();

        let west_p1 = json!({
            "type": "FeatureCollection",
            "properties": { "exceededTransferLimit": false },
            "features": [
                {
                    "type": "Feature",
                    "id": 2,
                    "properties": { "OBJECTID": 2, "NAME": "Crossing Line" },
                    "geometry": { "type": "LineString", "coordinates": [[-180.0, -17.4], [-179.5, -17.4]] }
                },
                {
                    "type": "Feature",
                    "id": 4,
                    "properties": { "OBJECTID": 4, "NAME": "Line D" },
                    "geometry": { "type": "LineString", "coordinates": [[-179.8, -17.6], [-179.2, -17.6]] }
                }
            ]
        })
        .to_string();

        let (addr, handle) = serve_sequence(vec![
            http_json_response(&east_p1),
            http_json_response(&east_p2),
            http_json_response(&west_p1),
        ]);

        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            arcgis_metadata_cache_ttl: Duration::ZERO,
            arcgis_layers_override: Some(vec![test_layer(addr, "LineString")]),
            ..Default::default()
        };

        let req = ArcgisLayerQueryRequest {
            layer_id: "test_ntad".to_owned(),
            bbox: Some([179.0, -18.0, -179.0, -17.0]),
            ..Default::default()
        };

        let res = query_arcgis_layer(&req, &config).expect("arcgis query ok");
        let captured = handle.join().expect("server");

        assert_eq!(captured.len(), 3);
        assert!(captured[0].contains("geometry=179%2C-18%2C180%2C-17"));
        assert!(captured[0].contains("geometryPrecision=6"));
        assert!(captured[1].contains("resultOffset=2"));
        assert!(captured[2].contains("geometry=-180%2C-18%2C-179%2C-17"));

        assert_eq!(res.pages_fetched, 3);
        assert!(!res.truncated);
        // 4 unique features (id=2 deduplicated across antimeridian halves)
        assert_eq!(res.feature_count, 4);
        assert_eq!(res.vertex_count, 8);
    }

    #[test]
    fn arcgis_oom_caps_return_clean_truncated_result() {
        // Test 1: Vertex cap triggers clean truncation without error
        let many_vertices_page = json!({
            "type": "FeatureCollection",
            "exceededTransferLimit": true,
            "features": [
                {
                    "type": "Feature",
                    "id": 10,
                    "properties": { "OBJECTID": 10 },
                    "geometry": {
                        "type": "LineString",
                        "coordinates": [[-122.4, 37.7], [-122.39, 37.71], [-122.38, 37.72], [-122.37, 37.73]]
                    }
                },
                {
                    "type": "Feature",
                    "id": 11,
                    "properties": { "OBJECTID": 11 },
                    "geometry": {
                        "type": "LineString",
                        "coordinates": [[-122.4, 37.75], [-122.39, 37.76], [-122.38, 37.77], [-122.37, 37.78]]
                    }
                }
            ]
        })
        .to_string();

        let (addr, handle) = serve_sequence(vec![http_json_response(&many_vertices_page)]);
        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            arcgis_metadata_cache_ttl: Duration::ZERO,
            arcgis_layers_override: Some(vec![test_layer(addr, "LineString")]),
            ..Default::default()
        };
        let req = ArcgisLayerQueryRequest {
            layer_id: "test_ntad".to_owned(),
            bbox: Some([-122.5, 37.6, -122.3, 37.8]),
            ..Default::default()
        };
        let tight_vertex_limits = ArcgisQueryLimits {
            max_total_vertices: 5,
            ..Default::default()
        };

        let res = query_arcgis_layer_with_limits(&req, &config, tight_vertex_limits)
            .expect("vertex cap should return clean truncated result");
        handle.join().expect("server");
        assert!(res.truncated);
        assert_eq!(res.feature_count, 1);
        assert_eq!(res.vertex_count, 4);
        assert!(res
            .truncation_reason
            .as_deref()
            .is_some_and(|r| r.contains("vertex limit")));

        // Test 2: Feature cap triggers clean truncation
        let (addr2, handle2) = serve_sequence(vec![http_json_response(&many_vertices_page)]);
        let config2 = OpenScienceClientConfig {
            arcgis_layers_override: Some(vec![test_layer(addr2, "LineString")]),
            ..config
        };
        let tight_feature_limits = ArcgisQueryLimits {
            max_features: 1,
            ..Default::default()
        };
        let res2 = query_arcgis_layer_with_limits(&req, &config2, tight_feature_limits)
            .expect("feature cap should return clean truncated result");
        handle2.join().expect("server2");
        assert!(res2.truncated);
        assert_eq!(res2.feature_count, 1);
        assert!(res2
            .truncation_reason
            .as_deref()
            .is_some_and(|r| r.contains("feature limit")));
    }

    #[test]
    fn arcgis_local_polygon_filter_drops_outside_features() {
        // Concave L-shaped polygon in SF Bay: notch is [-122.25, 37.75]..[-122.0, 38.0]
        let l_aoi = json!({
            "type": "Polygon",
            "coordinates": [[
                [-122.5, 37.5],
                [-122.0, 37.5],
                [-122.0, 37.75],
                [-122.25, 37.75],
                [-122.25, 38.0],
                [-122.5, 38.0],
                [-122.5, 37.5]
            ]]
        });

        let payload = json!({
            "type": "FeatureCollection",
            "exceededTransferLimit": false,
            "features": [
                {
                    "type": "Feature",
                    "id": 101,
                    "properties": { "OBJECTID": 101, "NAME": "Inside Point" },
                    "geometry": { "type": "Point", "coordinates": [-122.4, 37.85] }
                },
                {
                    "type": "Feature",
                    "id": 102,
                    "properties": { "OBJECTID": 102, "NAME": "Outside Notch Point" },
                    "geometry": { "type": "Point", "coordinates": [-122.1, 37.9] }
                },
                {
                    "type": "Feature",
                    "id": 103,
                    "properties": { "OBJECTID": 103, "NAME": "Inside Line" },
                    "geometry": { "type": "LineString", "coordinates": [[-122.45, 37.6], [-122.1, 37.6]] }
                },
                {
                    "type": "Feature",
                    "id": 104,
                    "properties": { "OBJECTID": 104, "NAME": "Outside Notch Line" },
                    "geometry": { "type": "LineString", "coordinates": [[-122.2, 37.8], [-122.05, 37.95]] }
                }
            ]
        })
        .to_string();

        let (addr, handle) = serve_sequence(vec![http_json_response(&payload)]);
        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            arcgis_metadata_cache_ttl: Duration::ZERO,
            arcgis_layers_override: Some(vec![test_layer(addr, "LineString")]),
            ..Default::default()
        };

        let req = ArcgisLayerQueryRequest {
            layer_id: "test_ntad".to_owned(),
            aoi_geojson: Some(l_aoi),
            ..Default::default()
        };

        let res = query_arcgis_layer(&req, &config).expect("polygon filtered query");
        let captured = handle.join().expect("server");
        // Envelope only over the wire
        assert!(captured[0].contains("geometryType=esriGeometryEnvelope"));
        assert!(!captured[0].contains("Polygon"));

        // Keeps only features 101 and 103
        assert_eq!(res.feature_count, 2);
        let kept_ids: Vec<i64> = res.feature_collection["features"]
            .as_array()
            .expect("features array")
            .iter()
            .filter_map(|f| f["id"].as_i64())
            .collect();
        assert_eq!(kept_ids, vec![101, 103]);
    }

    #[test]
    fn arcgis_aoi_area_guard_and_where_sanitization_reject_before_network() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("probe bind");
        let unused_addr = listener.local_addr().expect("probe addr");
        drop(listener);

        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            arcgis_metadata_cache_ttl: Duration::ZERO,
            arcgis_layers_override: Some(vec![test_layer(unused_addr, "Point")]),
            ..Default::default()
        };

        // 10 deg x 10 deg = 100 deg^2 > 25 deg^2 must fail closed before network
        let huge_req = ArcgisLayerQueryRequest {
            layer_id: "test_ntad".to_owned(),
            bbox: Some([-125.0, 30.0, -115.0, 40.0]),
            ..Default::default()
        };
        let err = query_arcgis_layer(&huge_req, &config).expect_err("huge AOI must fail");
        assert!(err.to_string().contains("exceeds maximum"));

        // Malicious SQL separator in where_clause must fail closed before network
        let bad_where = ArcgisLayerQueryRequest {
            layer_id: "test_ntad".to_owned(),
            bbox: Some([-122.5, 37.5, -122.0, 38.0]),
            where_clause: Some("1=1; DROP TABLE bridges--".to_owned()),
            ..Default::default()
        };
        assert!(query_arcgis_layer(&bad_where, &config).is_err());
    }

    #[test]
    fn arcgis_federated_search_filters_by_aoi_bbox_and_license() {
        let config = OpenScienceClientConfig::default();

        // Asia AOI (Tokyo) must exclude all US NTAD layers
        let tokyo_aoi = json!({
            "type": "Polygon",
            "coordinates": [[
                [139.5, 35.5],
                [140.0, 35.5],
                [140.0, 35.9],
                [139.5, 35.9],
                [139.5, 35.5]
            ]]
        });
        let asia_req = crate::open_science::models::OpenScienceSearchRequest {
            sources: Some(vec![OpenScienceSource::ArcgisFeature]),
            aoi_geojson: Some(tokyo_aoi),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (asia_hits, asia_total) =
            search_arcgis_layers(&asia_req, &config).expect("asia search");
        assert!(asia_hits.is_empty());
        assert_eq!(asia_total, Some(0));

        // Europe bbox (Paris) must exclude all US NTAD layers
        let europe_req = crate::open_science::models::OpenScienceSearchRequest {
            sources: Some(vec![OpenScienceSource::ArcgisFeature]),
            bbox: Some([2.0, 48.5, 2.6, 49.0]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (europe_hits, _) = search_arcgis_layers(&europe_req, &config).expect("europe search");
        assert!(europe_hits.is_empty());

        // California AOI matches US NTAD layers and records overlap_ratio
        let ca_aoi = json!({
            "type": "Polygon",
            "coordinates": [[
                [-122.5, 37.5],
                [-122.0, 37.5],
                [-122.0, 38.0],
                [-122.5, 38.0],
                [-122.5, 37.5]
            ]]
        });
        let ca_req = crate::open_science::models::OpenScienceSearchRequest {
            query: "bridges".to_owned(),
            sources: Some(vec![OpenScienceSource::ArcgisFeature]),
            aoi_geojson: Some(ca_aoi),
            license: Some("public domain".to_owned()),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (ca_hits, _) = search_arcgis_layers(&ca_req, &config).expect("ca search");
        assert_eq!(ca_hits.len(), 1);
        assert_eq!(ca_hits[0].portal_id.as_deref(), Some("ntad_bridges"));
        assert!(ca_hits[0].overlap_ratio.is_some_and(|r| r > 0.0));

        // Non-matching license excludes US NTAD layers
        let bad_lic_req = crate::open_science::models::OpenScienceSearchRequest {
            query: "bridges".to_owned(),
            sources: Some(vec![OpenScienceSource::ArcgisFeature]),
            license: Some("GPL-3.0".to_owned()),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (bad_lic_hits, _) =
            search_arcgis_layers(&bad_lic_req, &config).expect("license filter");
        assert!(bad_lic_hits.is_empty());
    }
}
