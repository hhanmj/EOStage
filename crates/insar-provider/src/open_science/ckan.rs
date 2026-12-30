use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::declarative_catalog::security::{
    read_bounded_manifest_file, validate_url_with_policy_and_addrs,
};
use crate::declarative_catalog::spatial::{compute_remote_bboxes_from_bbox, Bbox};

use super::models::{
    bboxes_intersect, canonicalize_resource_format, compute_remote_bboxes_for_aoi,
    local_aoi_intersects_item, validate_bbox, CkanPortalRegistryFile, CkanPortalSpec,
    NormalizedSearchRequest, OpenScienceClientConfig, OpenScienceDatasetHit, OpenScienceError,
    OpenScienceFileAsset, OpenScienceSource, MAX_PAGE_SIZE, MAX_RESPONSE_BODY_BYTES,
};
use super::repo_files::{strip_html_tags, validate_public_https_url};
use super::SourceSearchOutcome;

const EMBEDDED_CKAN_PORTALS_JSON: &str = include_str!("ckan_portals.json");
const EXPECTED_SCHEMA_VERSION: &str = "eostage.ckan_portals.v1";
const MAX_CKAN_FILTER_SCAN_PAGES: u32 = 5;

static EMBEDDED_PORTALS: OnceLock<Result<Vec<CkanPortalSpec>, String>> = OnceLock::new();

pub fn embedded_ckan_portals() -> Result<Vec<CkanPortalSpec>, OpenScienceError> {
    let cached = EMBEDDED_PORTALS.get_or_init(|| {
        parse_and_validate_portals_json(EMBEDDED_CKAN_PORTALS_JSON, false)
            .map_err(|err| err.to_string())
    });
    match cached {
        Ok(portals) => Ok(portals.clone()),
        Err(msg) => Err(OpenScienceError::Parse(msg.clone())),
    }
}

pub fn load_custom_ckan_portals_file(
    path: &Path,
    allow_loopback: bool,
) -> Result<Vec<CkanPortalSpec>, OpenScienceError> {
    let raw = read_bounded_manifest_file(path)
        .map_err(|err| OpenScienceError::InvalidRequest(format!("custom CKAN manifest: {err}")))?;
    parse_and_validate_portals_json(&raw, allow_loopback)
}

fn parse_and_validate_portals_json(
    raw: &str,
    allow_loopback: bool,
) -> Result<Vec<CkanPortalSpec>, OpenScienceError> {
    let registry: CkanPortalRegistryFile = serde_json::from_str(raw)
        .map_err(|err| OpenScienceError::Parse(format!("invalid CKAN portal registry: {err}")))?;
    if registry.schema_version.trim() != EXPECTED_SCHEMA_VERSION {
        return Err(OpenScienceError::Parse(format!(
            "unsupported CKAN portal registry schema_version '{}'",
            registry.schema_version
        )));
    }
    let mut seen_ids = HashSet::new();
    for portal in &registry.portals {
        validate_ckan_portal_spec(portal, allow_loopback)?;
        let id_lc = portal.id.trim().to_ascii_lowercase();
        if !seen_ids.insert(id_lc) {
            return Err(OpenScienceError::Parse(format!(
                "duplicate CKAN portal id '{}'",
                portal.id
            )));
        }
    }
    Ok(registry.portals)
}

pub fn validate_ckan_portal_spec(
    spec: &CkanPortalSpec,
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
            "invalid CKAN portal id '{}'",
            spec.id
        )));
    }
    if spec.display_name.trim().is_empty() {
        return Err(OpenScienceError::InvalidRequest(format!(
            "CKAN portal '{id}' display_name must not be empty"
        )));
    }
    if !matches!(spec.spatial_param_mode.as_str(), "ext_bbox" | "none") {
        return Err(OpenScienceError::InvalidRequest(format!(
            "CKAN portal '{id}' has unsupported spatial_param_mode '{}'",
            spec.spatial_param_mode
        )));
    }
    if !matches!(spec.ckan_major_version, 2 | 3) {
        return Err(OpenScienceError::InvalidRequest(format!(
            "CKAN portal '{id}' has unsupported ckan_major_version {}",
            spec.ckan_major_version
        )));
    }
    validate_url_with_policy_and_addrs(&spec.api_base_url, allow_loopback, &[], false, false)
        .map_err(|err| {
            OpenScienceError::InvalidUrl(format!(
                "ssrf_blocked: CKAN portal '{id}' api_base_url rejected: {err}"
            ))
        })?;
    validate_url_with_policy_and_addrs(&spec.landing_base_url, allow_loopback, &[], false, false)
        .map_err(|err| {
        OpenScienceError::InvalidUrl(format!(
            "ssrf_blocked: CKAN portal '{id}' landing_base_url rejected: {err}"
        ))
    })?;
    Ok(())
}

fn active_portals(
    config: &OpenScienceClientConfig,
) -> Result<Vec<CkanPortalSpec>, OpenScienceError> {
    if let Some(portals) = &config.ckan_portals_override {
        for portal in portals {
            validate_ckan_portal_spec(portal, config.allow_loopback_base_urls)?;
        }
        return Ok(portals.clone());
    }
    embedded_ckan_portals()
}

pub fn search_ckan(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<(Vec<OpenScienceDatasetHit>, Option<u64>), OpenScienceError> {
    let outcome = search_ckan_outcome(request, config)?;
    Ok((outcome.hits, outcome.total_available))
}

pub(crate) fn search_ckan_outcome(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<SourceSearchOutcome, OpenScienceError> {
    let all_portals = active_portals(config)?;
    let selected_portals: Vec<CkanPortalSpec> = if !request.portal_ids.is_empty() {
        all_portals
            .into_iter()
            .filter(|portal| {
                request
                    .portal_ids
                    .iter()
                    .any(|pid| pid.eq_ignore_ascii_case(&portal.id))
            })
            .collect()
    } else {
        all_portals
            .into_iter()
            .filter(|portal| portal.default_enabled)
            .collect()
    };

    if selected_portals.is_empty() {
        return Ok(SourceSearchOutcome {
            hits: Vec::new(),
            total_available: Some(0),
            warning: Some(
                "source 'ckan' skipped: no matching enabled CKAN portal found".to_owned(),
            ),
        });
    }

    let remote_bboxes: Vec<Option<Bbox>> = if !request.aoi_polygons.is_empty() {
        compute_remote_bboxes_for_aoi(&request.aoi_polygons)?
            .into_iter()
            .map(Some)
            .collect()
    } else if let Some(bbox) = request.bbox {
        compute_remote_bboxes_from_bbox(bbox)
            .map_err(|err| OpenScienceError::InvalidRequest(err.to_string()))?
            .into_iter()
            .map(Some)
            .collect()
    } else {
        vec![None]
    };

    let has_local_filter = !request.aoi_polygons.is_empty()
        || !request.resource_formats.is_empty()
        || request.bbox.is_some()
        || request.year_from.is_some()
        || request.year_to.is_some()
        || request.license.is_some();
    let multi_portal_or_split = selected_portals.len() > 1 || remote_bboxes.len() > 1;
    let use_prefix_scan = has_local_filter || multi_portal_or_split;

    let page_size_usize = request.page_size as usize;
    let target_offset = ((request.page.saturating_sub(1)) as usize).saturating_mul(page_size_usize);
    let needed_matches = (request.page as usize).saturating_mul(page_size_usize);

    let batch_rows = if has_local_filter {
        request.page_size.saturating_mul(2).min(MAX_PAGE_SIZE)
    } else {
        request.page_size.min(MAX_PAGE_SIZE)
    }
    .max(1);
    let direct_start = request
        .page
        .saturating_sub(1)
        .saturating_mul(request.page_size);

    let mut hits = Vec::new();
    let mut seen_keys: HashSet<(String, String)> = HashSet::new();
    let mut reported_total: u64 = 0;
    let mut warnings = Vec::new();
    let mut any_portal_ok = false;
    let mut all_exhausted = true;
    let mut scan_capped = false;
    let mut last_error: Option<OpenScienceError> = None;

    for portal in &selected_portals {
        let mut portal_ok = false;
        let mut portal_total: u64 = 0;
        let query_bboxes: Vec<Option<Bbox>> = if portal.spatial_param_mode == "ext_bbox" {
            remote_bboxes.clone()
        } else {
            vec![None]
        };
        let isolate_errors = selected_portals.len() > 1 || query_bboxes.len() > 1;

        for maybe_bbox in &query_bboxes {
            let max_scan_pages = if use_prefix_scan {
                MAX_CKAN_FILTER_SCAN_PAGES
            } else {
                1
            };
            let mut scan_start = if use_prefix_scan { 0 } else { direct_start };
            let mut bbox_total_recorded = false;
            let mut bbox_exhausted = false;

            for scan_idx in 0..max_scan_pages {
                let mut url = Url::parse(&format!(
                    "{}/package_search",
                    portal.api_base_url.trim_end_matches('/')
                ))
                .map_err(|err| {
                    OpenScienceError::InvalidUrl(format!(
                        "malformed CKAN package_search URL: {err}"
                    ))
                })?;
                {
                    let mut pairs = url.query_pairs_mut();
                    if !request.query.is_empty() {
                        pairs.append_pair("q", &request.query);
                    }
                    pairs.append_pair("rows", &batch_rows.to_string());
                    pairs.append_pair("start", &scan_start.to_string());
                    if let Some([west, south, east, north]) = maybe_bbox {
                        pairs.append_pair("ext_bbox", &format!("{west},{south},{east},{north}"));
                    }
                }

                let bytes = match super::fetch_pinned_bounded_bytes(
                    &url,
                    &[],
                    MAX_RESPONSE_BODY_BYTES,
                    "application/json",
                    &format!("CKAN({})", portal.id),
                    config,
                ) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        if !isolate_errors && !portal_ok && !any_portal_ok {
                            return Err(err);
                        }
                        warnings.push(format!("CKAN portal '{}' failed: {err}", portal.id));
                        last_error = Some(err);
                        all_exhausted = false;
                        break;
                    }
                };

                let payload: CkanActionResponse<CkanPackageSearchResult> =
                    match serde_json::from_slice(&bytes) {
                        Ok(parsed) => parsed,
                        Err(err) => {
                            let parse_err = OpenScienceError::Parse(format!(
                                "invalid CKAN({}) package_search JSON: {err}",
                                portal.id
                            ));
                            if !isolate_errors && !portal_ok && !any_portal_ok {
                                return Err(parse_err);
                            }
                            warnings
                                .push(format!("CKAN portal '{}' failed: {parse_err}", portal.id));
                            last_error = Some(parse_err);
                            all_exhausted = false;
                            break;
                        }
                    };

                if !payload.success {
                    let api_err = OpenScienceError::Http(format!(
                        "upstream_http_error: CKAN({}) reported success=false",
                        portal.id
                    ));
                    if !isolate_errors && !portal_ok && !any_portal_ok {
                        return Err(api_err);
                    }
                    warnings.push(format!("CKAN portal '{}' failed: {api_err}", portal.id));
                    last_error = Some(api_err);
                    all_exhausted = false;
                    break;
                }

                let Some(result) = payload.result else {
                    let parse_err = OpenScienceError::Parse(format!(
                        "CKAN({}) package_search returned empty result",
                        portal.id
                    ));
                    if !isolate_errors && !portal_ok && !any_portal_ok {
                        return Err(parse_err);
                    }
                    warnings.push(format!("CKAN portal '{}' failed: {parse_err}", portal.id));
                    last_error = Some(parse_err);
                    all_exhausted = false;
                    break;
                };

                portal_ok = true;
                if !bbox_total_recorded {
                    portal_total = portal_total.saturating_add(result.count.unwrap_or(0));
                    bbox_total_recorded = true;
                }

                let raw_count = result.results.len();
                for pkg in result.results {
                    let dedup_id = pkg
                        .id
                        .as_deref()
                        .or(pkg.name.as_deref())
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    if !dedup_id.is_empty() && !seen_keys.insert((portal.id.clone(), dedup_id)) {
                        continue;
                    }
                    if let Some(hit) = map_and_filter_ckan_package(portal, pkg, Some(request)) {
                        hits.push(hit);
                    }
                }

                scan_start = scan_start.saturating_add(raw_count as u32);
                let upstream_done = raw_count == 0
                    || raw_count < batch_rows as usize
                    || result
                        .count
                        .is_some_and(|total| (scan_start as u64) >= total);
                if upstream_done {
                    bbox_exhausted = true;
                    break;
                }
                if !use_prefix_scan {
                    break;
                }
                if hits.len() >= needed_matches {
                    break;
                }
                if scan_idx + 1 >= max_scan_pages {
                    scan_capped = true;
                }
            }

            if !bbox_exhausted {
                all_exhausted = false;
            }
        }

        if portal_ok {
            any_portal_ok = true;
            reported_total = reported_total.saturating_add(portal_total);
        }
    }

    if !any_portal_ok {
        return Err(last_error.unwrap_or_else(|| {
            OpenScienceError::Http("CKAN query failed across all selected portals".to_owned())
        }));
    }

    if scan_capped && hits.len() < needed_matches {
        warnings.push(format!(
            "CKAN local filter scan reached upstream cap ({MAX_CKAN_FILTER_SCAN_PAGES} pages per portal)"
        ));
    }

    let matched_count = hits.len() as u64;
    let paged_hits = if use_prefix_scan {
        if target_offset < hits.len() {
            let end = target_offset
                .saturating_add(page_size_usize)
                .min(hits.len());
            hits.drain(target_offset..end).collect()
        } else {
            Vec::new()
        }
    } else {
        hits.truncate(page_size_usize);
        hits
    };

    let total_available = if use_prefix_scan && all_exhausted {
        Some(matched_count)
    } else {
        Some(reported_total.max(matched_count))
    };

    let warning = if warnings.is_empty() {
        None
    } else {
        Some(warnings.join("; "))
    };

    Ok(SourceSearchOutcome {
        hits: paged_hits,
        total_available,
        warning,
    })
}

pub fn ckan_inspect_package(
    portal_id: &str,
    package_id: &str,
    config: &OpenScienceClientConfig,
) -> Result<OpenScienceDatasetHit, OpenScienceError> {
    let clean_pkg = package_id.trim();
    if clean_pkg.is_empty()
        || clean_pkg.len() > 256
        || clean_pkg.contains("..")
        || clean_pkg
            .bytes()
            .any(|b| b.is_ascii_control() || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'&'))
    {
        return Err(OpenScienceError::InvalidRequest(format!(
            "invalid CKAN package_id '{package_id}'"
        )));
    }

    let portals = active_portals(config)?;
    let portal = portals
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(portal_id.trim()))
        .ok_or_else(|| {
            OpenScienceError::InvalidRequest(format!("unknown CKAN portal_id '{portal_id}'"))
        })?;

    let mut url = Url::parse(&format!(
        "{}/package_show",
        portal.api_base_url.trim_end_matches('/')
    ))
    .map_err(|err| {
        OpenScienceError::InvalidUrl(format!("malformed CKAN package_show URL: {err}"))
    })?;
    url.query_pairs_mut().append_pair("id", clean_pkg);

    let bytes = super::fetch_pinned_bounded_bytes(
        &url,
        &[],
        MAX_RESPONSE_BODY_BYTES,
        "application/json",
        &format!("CKAN({})", portal.id),
        config,
    )?;
    let payload: CkanActionResponse<CkanPackage> =
        serde_json::from_slice(&bytes).map_err(|err| {
            OpenScienceError::Parse(format!(
                "invalid CKAN({}) package_show JSON: {err}",
                portal.id
            ))
        })?;
    if !payload.success {
        return Err(OpenScienceError::Http(format!(
            "upstream_http_error: CKAN({}) package_show returned success=false",
            portal.id
        )));
    }
    let pkg = payload.result.ok_or_else(|| {
        OpenScienceError::Parse(format!(
            "CKAN({}) package_show returned empty result",
            portal.id
        ))
    })?;

    let mut hit = map_and_filter_ckan_package(portal, pkg, None).ok_or_else(|| {
        OpenScienceError::Parse(format!(
            "CKAN({}) package_show returned unusable package record",
            portal.id
        ))
    })?;
    hit.files_loaded = true;
    Ok(hit)
}

fn map_and_filter_ckan_package(
    portal: &CkanPortalSpec,
    pkg: CkanPackage,
    request: Option<&NormalizedSearchRequest>,
) -> Option<OpenScienceDatasetHit> {
    let spatial = parse_ckan_spatial(&pkg.extras);

    // Fail closed if explicit spatial geometry is malformed whenever any spatial filter is active.
    let mut overlap_ratio: Option<f64> = None;
    if let Some(req) = request {
        if !req.aoi_polygons.is_empty() {
            if spatial.malformed_spatial {
                return None;
            }
            let intersection = local_aoi_intersects_item(
                &req.aoi_polygons,
                spatial.bbox,
                spatial.geometry.as_ref(),
            );
            if !intersection.intersects {
                return None;
            }
            overlap_ratio = Some(intersection.overlap_ratio);
        } else if let Some(req_bbox) = req.bbox {
            if spatial.malformed_spatial {
                return None;
            }
            let item_bbox = spatial.bbox?;
            if !bboxes_intersect(item_bbox, req_bbox) {
                return None;
            }
        }
    }

    let publication_year = extract_year(
        pkg.metadata_modified
            .as_deref()
            .or(pkg.metadata_created.as_deref()),
    );

    let license = pkg
        .license_id
        .as_deref()
        .or(pkg.license_title.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if let Some(req) = request {
        if let Some(yf) = req.year_from {
            if publication_year.is_some_and(|y| y < yf) {
                return None;
            }
        }
        if let Some(yt) = req.year_to {
            if publication_year.is_some_and(|y| y > yt) {
                return None;
            }
        }
        if let Some(lic_filter) = &req.license {
            let filter_lc = lic_filter.to_ascii_lowercase();
            let matched = license
                .as_deref()
                .is_some_and(|l| l.to_ascii_lowercase().contains(&filter_lc));
            if !matched {
                return None;
            }
        }
    }

    let format_filter: &[String] = request
        .map(|r| r.resource_formats.as_slice())
        .unwrap_or(&[]);
    let mut files = Vec::new();
    let mut total_size: u64 = 0;
    let mut has_size = false;

    for res in pkg.resources {
        let Some(raw_url) = res.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Ok(validated_url) = validate_public_https_url(raw_url) else {
            continue;
        };

        let canonical_fmt = canonicalize_resource_format(
            res.format.as_deref(),
            res.mimetype.as_deref(),
            res.name.as_deref().or(Some(raw_url)),
        );

        if !format_filter.is_empty() {
            let matched = canonical_fmt.is_some_and(|cf| {
                format_filter
                    .iter()
                    .any(|want| want.eq_ignore_ascii_case(cf))
            });
            if !matched {
                continue;
            }
        }

        let name = res
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                validated_url
                    .path_segments()
                    .and_then(|mut s| s.rfind(|seg| !seg.is_empty()))
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| "resource".to_owned())
            });

        if let Some(sz) = res.size {
            total_size = total_size.saturating_add(sz);
            has_size = true;
        }

        let media_type = canonical_fmt
            .map(ToOwned::to_owned)
            .or_else(|| {
                res.mimetype
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .or_else(|| {
                res.format
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_uppercase())
            });

        files.push(OpenScienceFileAsset {
            name,
            download_url: validated_url.to_string(),
            size_bytes: res.size,
            checksum: res
                .hash
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            media_type,
        });
    }

    if !format_filter.is_empty() && files.is_empty() {
        return None;
    }

    let slug_or_id = pkg
        .name
        .as_deref()
        .or(pkg.id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");

    let landing_url = {
        let candidate = format!(
            "{}/{}",
            portal.landing_base_url.trim_end_matches('/'),
            slug_or_id
        );
        validate_public_https_url(&candidate)
            .ok()
            .map(|u| u.to_string())
    };

    let publisher = pkg
        .organization
        .as_ref()
        .and_then(|org| org.title.as_deref().or(org.name.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| Some(portal.display_name.clone()));

    let authors = pkg
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|a| vec![a.to_owned()])
        .unwrap_or_default();

    let keywords: Vec<String> = pkg
        .tags
        .into_iter()
        .filter_map(|tag| {
            tag.display_name
                .or(tag.name)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .collect();

    let file_count = (!files.is_empty()).then_some(files.len());
    let total_size_bytes = has_size.then_some(total_size);
    let files_loaded = !files.is_empty();

    Some(OpenScienceDatasetHit {
        id: format!(
            "ckan:{}:{}",
            portal.id,
            pkg.id.as_deref().unwrap_or(slug_or_id)
        ),
        doi: None,
        title: pkg
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled CKAN Dataset")
            .to_owned(),
        description: pkg
            .notes
            .as_deref()
            .map(strip_html_tags)
            .filter(|s| !s.is_empty()),
        authors,
        publisher,
        publication_year,
        license,
        source: OpenScienceSource::Ckan,
        landing_url,
        bbox: spatial.bbox,
        keywords,
        vertical_datum: None,
        file_count,
        total_size_bytes,
        files_loaded,
        files,
        portal_id: Some(portal.id.clone()),
        footprint_geojson: spatial.geometry,
        citation_text: None,
        units: None,
        overlap_ratio,
    })
}

struct ParsedCkanSpatial {
    bbox: Option<Bbox>,
    geometry: Option<Value>,
    malformed_spatial: bool,
}

fn parse_ckan_spatial(extras: &[CkanExtra]) -> ParsedCkanSpatial {
    let mut geometry: Option<Value> = None;
    let mut malformed_spatial = false;
    let mut west: Option<f64> = None;
    let mut south: Option<f64> = None;
    let mut east: Option<f64> = None;
    let mut north: Option<f64> = None;

    for extra in extras {
        let key = extra.key.trim();
        let val_str = match &extra.value {
            Value::String(s) => Some(s.trim()),
            _ => None,
        };
        if key.eq_ignore_ascii_case("spatial") {
            match &extra.value {
                Value::String(raw) if !raw.trim().is_empty() => {
                    match serde_json::from_str::<Value>(raw.trim()) {
                        Ok(parsed) => {
                            if is_valid_geojson_geometry(&parsed) {
                                geometry = Some(parsed);
                            } else {
                                malformed_spatial = true;
                            }
                        }
                        Err(_) => {
                            malformed_spatial = true;
                        }
                    }
                }
                Value::Object(_) if is_valid_geojson_geometry(&extra.value) => {
                    geometry = Some(extra.value.clone());
                }
                Value::Null => {}
                Value::String(_) => {}
                _ => {
                    malformed_spatial = true;
                }
            }
        } else if key.eq_ignore_ascii_case("bbox-west-long") {
            west = parse_extra_f64(&extra.value, val_str);
        } else if key.eq_ignore_ascii_case("bbox-south-lat") {
            south = parse_extra_f64(&extra.value, val_str);
        } else if key.eq_ignore_ascii_case("bbox-east-long") {
            east = parse_extra_f64(&extra.value, val_str);
        } else if key.eq_ignore_ascii_case("bbox-north-lat") {
            north = parse_extra_f64(&extra.value, val_str);
        }
    }

    if malformed_spatial {
        geometry = None;
    }

    let harvest_bbox = match (west, south, east, north) {
        (Some(w), Some(s), Some(e), Some(n)) => validate_bbox([w, s, e, n]).ok(),
        _ => None,
    };

    let geom_bbox = geometry.as_ref().and_then(extract_geometry_bbox);
    let bbox = harvest_bbox.or(geom_bbox);

    ParsedCkanSpatial {
        bbox,
        geometry,
        malformed_spatial,
    }
}

fn parse_extra_f64(value: &Value, as_str: Option<&str>) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| as_str.and_then(|s| s.parse::<f64>().ok()))
        .filter(|v| v.is_finite())
}

fn is_valid_geojson_geometry(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return false;
    };
    let Some(coords) = obj.get("coordinates") else {
        return false;
    };
    match kind {
        "Point" => validate_geojson_coord(coords).is_some(),
        "MultiPoint" => coords.as_array().is_some_and(|pts| {
            !pts.is_empty() && pts.iter().all(|p| validate_geojson_coord(p).is_some())
        }),
        "LineString" => validate_geojson_line(coords),
        "MultiLineString" => coords
            .as_array()
            .is_some_and(|lines| !lines.is_empty() && lines.iter().all(validate_geojson_line)),
        "Polygon" => validate_geojson_polygon(coords),
        "MultiPolygon" => coords
            .as_array()
            .is_some_and(|polys| !polys.is_empty() && polys.iter().all(validate_geojson_polygon)),
        _ => false,
    }
}

fn validate_geojson_coord(val: &Value) -> Option<[f64; 2]> {
    let arr = val.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let lon = arr[0].as_f64()?;
    let lat = arr[1].as_f64()?;
    if !lon.is_finite()
        || !lat.is_finite()
        || !(-180.0..=180.0).contains(&lon)
        || !(-90.0..=90.0).contains(&lat)
    {
        return None;
    }
    for extra in &arr[2..] {
        let z = extra.as_f64()?;
        if !z.is_finite() {
            return None;
        }
    }
    Some([lon, lat])
}

fn validate_geojson_line(val: &Value) -> bool {
    let Some(arr) = val.as_array() else {
        return false;
    };
    arr.len() >= 2 && arr.iter().all(|pt| validate_geojson_coord(pt).is_some())
}

fn validate_geojson_ring(val: &Value) -> bool {
    const EPS: f64 = 1e-12;
    let Some(arr) = val.as_array() else {
        return false;
    };
    let Some(coords) = arr
        .iter()
        .map(validate_geojson_coord)
        .collect::<Option<Vec<[f64; 2]>>>()
    else {
        return false;
    };
    let effective = if coords.len() >= 2
        && (coords[0][0] - coords[coords.len() - 1][0]).abs() <= EPS
        && (coords[0][1] - coords[coords.len() - 1][1]).abs() <= EPS
    {
        &coords[..coords.len() - 1]
    } else {
        coords.as_slice()
    };
    if effective.len() < 3 {
        return false;
    }
    let mut distinct: Vec<[f64; 2]> = Vec::new();
    for &pt in effective {
        if !distinct
            .iter()
            .any(|d| (d[0] - pt[0]).abs() <= EPS && (d[1] - pt[1]).abs() <= EPS)
        {
            distinct.push(pt);
        }
    }
    distinct.len() >= 3
}

fn validate_geojson_polygon(val: &Value) -> bool {
    let Some(rings) = val.as_array() else {
        return false;
    };
    !rings.is_empty() && rings.iter().all(validate_geojson_ring)
}

fn extract_geometry_bbox(geom: &Value) -> Option<Bbox> {
    let coords = geom.get("coordinates")?;
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut found = false;
    collect_coord_bounds(coords, &mut bounds, &mut found);
    if !found {
        return None;
    }
    validate_bbox(bounds).ok()
}

fn collect_coord_bounds(val: &Value, bounds: &mut [f64; 4], found: &mut bool) {
    let Some(arr) = val.as_array() else {
        return;
    };
    if arr.len() >= 2 && arr[0].is_number() && arr[1].is_number() {
        if let (Some(lon), Some(lat)) = (arr[0].as_f64(), arr[1].as_f64()) {
            if lon.is_finite() && lat.is_finite() {
                bounds[0] = bounds[0].min(lon);
                bounds[1] = bounds[1].min(lat);
                bounds[2] = bounds[2].max(lon);
                bounds[3] = bounds[3].max(lat);
                *found = true;
            }
        }
        return;
    }
    for item in arr {
        collect_coord_bounds(item, bounds, found);
    }
}

fn extract_year(raw: Option<&str>) -> Option<u16> {
    let text = raw?.trim();
    let prefix = text.get(0..4)?;
    prefix.parse::<u16>().ok()
}

#[derive(Debug, Deserialize)]
struct CkanActionResponse<T> {
    #[serde(default)]
    success: bool,
    #[serde(default = "default_none")]
    result: Option<T>,
}

fn default_none<T>() -> Option<T> {
    None
}

#[derive(Debug, Default, Deserialize)]
struct CkanPackageSearchResult {
    #[serde(default)]
    count: Option<u64>,
    #[serde(default)]
    results: Vec<CkanPackage>,
}

#[derive(Debug, Default, Deserialize)]
struct CkanPackage {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    license_id: Option<String>,
    #[serde(default)]
    license_title: Option<String>,
    #[serde(default)]
    metadata_created: Option<String>,
    #[serde(default)]
    metadata_modified: Option<String>,
    #[serde(default)]
    organization: Option<CkanOrganization>,
    #[serde(default)]
    tags: Vec<CkanTag>,
    #[serde(default)]
    extras: Vec<CkanExtra>,
    #[serde(default)]
    resources: Vec<CkanResource>,
}

#[derive(Debug, Deserialize)]
struct CkanOrganization {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CkanTag {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CkanExtra {
    #[serde(default)]
    key: String,
    #[serde(default)]
    value: Value,
}

#[derive(Debug, Deserialize)]
struct CkanResource {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    mimetype: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    hash: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::network_proxy::loopback::serve_once;
    use crate::open_science::models::OpenScienceSearchRequest;
    use crate::open_science::tests::{http_json_response, serve_sequence};

    fn test_portal(addr: std::net::SocketAddr) -> CkanPortalSpec {
        CkanPortalSpec {
            id: "test_ckan".to_owned(),
            display_name: "Test CKAN".to_owned(),
            region: "US".to_owned(),
            api_base_url: format!("http://{addr}/api/3/action"),
            landing_base_url: "https://catalog.data.gov/dataset".to_owned(),
            spatial_param_mode: "ext_bbox".to_owned(),
            ckan_major_version: 2,
            trusted_download_hosts: vec!["catalog.data.gov".to_owned()],
            default_enabled: true,
        }
    }

    #[test]
    fn ckan_portal_registry_json_valid() {
        let portals = embedded_ckan_portals().expect("embedded CKAN portals must parse");
        assert!(!portals.is_empty());
        assert!(portals
            .iter()
            .any(|p| p.id == "data_gov_us" && p.default_enabled));
        for portal in &portals {
            assert!(
                portal.api_base_url.starts_with("https://"),
                "portal {} api_base_url must be HTTPS",
                portal.id
            );
            assert!(
                portal.landing_base_url.starts_with("https://"),
                "portal {} landing_base_url must be HTTPS",
                portal.id
            );
            assert!(
                !portal.api_base_url.contains('<') && !portal.landing_base_url.contains('<'),
                "portal {} must not contain placeholder tokens",
                portal.id
            );
        }
    }

    #[test]
    fn ckan_ext_bbox_antimeridian_split_and_local_exact_intersect() {
        // Antimeridian-crossing L-shaped polygon spanning [176, -20] .. [-176, -15]
        let aoi = serde_json::json!({
            "type": "Polygon",
            "coordinates": [[
                [176.0, -20.0],
                [-176.0, -20.0],
                [-176.0, -18.0],
                [178.0, -18.0],
                [178.0, -15.0],
                [176.0, -15.0],
                [176.0, -20.0]
            ]]
        });

        let east_body = serde_json::json!({
            "success": true,
            "result": {
                "count": 3,
                "results": [
                    {
                        "id": "pkg-hit",
                        "name": "fiji-dem",
                        "title": "Fiji Coastal Elevation",
                        "extras": [
                            {
                                "key": "spatial",
                                "value": "{\"type\":\"Polygon\",\"coordinates\":[[[176.5,-19.5],[177.5,-19.5],[177.5,-16.0],[176.5,-16.0],[176.5,-19.5]]]}"
                            }
                        ],
                        "resources": [
                            {
                                "name": "fiji_dem.tif",
                                "url": "https://catalog.data.gov/files/fiji_dem.tif",
                                "format": "GeoTIFF"
                            }
                        ]
                    },
                    {
                        "id": "pkg-bbox-false-positive",
                        "name": "outside-l-notch",
                        "title": "Outside Concave Notch",
                        "extras": [
                            {
                                "key": "spatial",
                                "value": "{\"type\":\"Polygon\",\"coordinates\":[[[178.5,-17.5],[179.5,-17.5],[179.5,-15.5],[178.5,-15.5],[178.5,-17.5]]]}"
                            }
                        ],
                        "resources": []
                    },
                    {
                        "id": "pkg-malformed-spatial",
                        "name": "broken-spatial",
                        "title": "Broken Spatial Extra",
                        "extras": [
                            { "key": "spatial", "value": "{not-valid-json" }
                        ],
                        "resources": []
                    }
                ]
            }
        })
        .to_string();

        let west_body = serde_json::json!({
            "success": true,
            "result": {
                "count": 1,
                "results": [
                    {
                        "id": "pkg-hit",
                        "name": "fiji-dem",
                        "title": "Fiji Coastal Elevation",
                        "extras": [
                            {
                                "key": "spatial",
                                "value": "{\"type\":\"Polygon\",\"coordinates\":[[[176.5,-19.5],[177.5,-19.5],[177.5,-16.0],[176.5,-16.0],[176.5,-19.5]]]}"
                            }
                        ],
                        "resources": []
                    }
                ]
            }
        })
        .to_string();

        let (addr, handle) = serve_sequence(vec![
            http_json_response(&east_body),
            http_json_response(&west_body),
        ]);

        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![test_portal(addr)]),
            ..Default::default()
        };

        let req = OpenScienceSearchRequest {
            query: "elevation".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            aoi_geojson: Some(aoi),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let (hits, _) = search_ckan(&req, &config).expect("ckan search");
        let captured = handle.join().expect("mock server");

        // Must emit 2 antimeridian-split ext_bbox queries and NEVER send raw polygon coordinates
        assert_eq!(captured.len(), 2);
        assert!(captured[0].contains("ext_bbox=176%2C-20%2C180%2C-15"));
        assert!(captured[1].contains("ext_bbox=-180%2C-20%2C-176%2C-15"));
        assert!(!captured[0].contains("Polygon"));

        // Drops concave-notch false positive and malformed spatial extra; deduplicates pkg-hit
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "ckan:test_ckan:pkg-hit");
        assert!(hits[0].overlap_ratio.is_some_and(|r| r > 0.0));
        assert_eq!(hits[0].portal_id.as_deref(), Some("test_ckan"));
    }

    #[test]
    fn ckan_resource_format_normalization_and_filtering() {
        assert_eq!(
            canonicalize_resource_format(Some("application/geo+json"), None, None),
            Some("GEOJSON")
        );
        assert_eq!(
            canonicalize_resource_format(Some("text/csv"), None, None),
            Some("CSV")
        );
        assert_eq!(
            canonicalize_resource_format(Some("Cloud Optimized GeoTIFF"), None, None),
            Some("GEOTIFF")
        );
        assert_eq!(
            canonicalize_resource_format(Some("ESRI Shapefile"), None, None),
            Some("SHAPEFILE")
        );
        assert_eq!(
            canonicalize_resource_format(Some("zip"), None, Some("roads_shp.zip")),
            Some("SHAPEFILE")
        );
        assert_eq!(
            canonicalize_resource_format(Some("GeoParquet"), None, None),
            Some("PARQUET")
        );
        assert_eq!(
            canonicalize_resource_format(Some("nc4"), None, None),
            Some("NETCDF")
        );

        let body = serde_json::json!({
            "success": true,
            "result": {
                "count": 2,
                "results": [
                    {
                        "id": "pkg-has-parquet",
                        "name": "parcels",
                        "title": "Parcel Footprints",
                        "resources": [
                            {
                                "name": "parcels.parquet",
                                "url": "https://catalog.data.gov/files/parcels.parquet",
                                "format": "GeoParquet",
                                "size": 2048
                            },
                            {
                                "name": "readme.csv",
                                "url": "https://catalog.data.gov/files/readme.csv",
                                "format": "CSV"
                            }
                        ]
                    },
                    {
                        "id": "pkg-only-csv",
                        "name": "table",
                        "title": "CSV Only Table",
                        "resources": [
                            {
                                "name": "data.csv",
                                "url": "https://catalog.data.gov/files/data.csv",
                                "format": "CSV"
                            }
                        ]
                    }
                ]
            }
        })
        .to_string();

        let resp = Box::leak(http_json_response(&body).into_boxed_str());
        let (addr, handle) = serve_once(resp);
        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![test_portal(addr)]),
            ..Default::default()
        };

        let req = OpenScienceSearchRequest {
            query: "parcels".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            resource_formats: Some(vec!["parquet".to_owned()]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let (hits, _) = search_ckan(&req, &config).expect("ckan format search");
        handle.join().expect("server");

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "ckan:test_ckan:pkg-has-parquet");
        assert_eq!(hits[0].files.len(), 1);
        assert_eq!(hits[0].files[0].name, "parcels.parquet");
        assert_eq!(hits[0].files[0].media_type.as_deref(), Some("PARQUET"));
    }

    #[test]
    fn ckan_ssrf_and_8mib_cap_rejection() {
        // 1. Private IP portal rejected when allow_loopback is false
        let private_portal = CkanPortalSpec {
            id: "private_ssrf".to_owned(),
            display_name: "Private".to_owned(),
            region: "US".to_owned(),
            api_base_url: "https://10.0.0.5/api/3/action".to_owned(),
            landing_base_url: "https://catalog.data.gov/dataset".to_owned(),
            spatial_param_mode: "ext_bbox".to_owned(),
            ckan_major_version: 2,
            trusted_download_hosts: vec![],
            default_enabled: true,
        };
        assert!(validate_ckan_portal_spec(&private_portal, false).is_err());

        // 2. Redirect to private/metadata IP is blocked
        let redirect_resp: &'static str = "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (redir_addr, redir_handle) = serve_once(redirect_resp);
        let redir_cfg = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![test_portal(redir_addr)]),
            ..Default::default()
        };
        let req = OpenScienceSearchRequest {
            query: "test".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let err = search_ckan(&req, &redir_cfg).expect_err("redirect to metadata IP must fail");
        redir_handle.join().expect("redir server");
        assert!(matches!(err, OpenScienceError::InvalidUrl(_)));

        // 3. Payload > 8 MiB rejected via Content-Length or streaming cap
        let oversize_len = MAX_RESPONSE_BODY_BYTES + 1024;
        let oversize_resp = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {oversize_len}\r\nConnection: close\r\n\r\n{{}}"
            )
            .into_boxed_str(),
        );
        let (big_addr, big_handle) = serve_once(oversize_resp);
        let big_cfg = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![test_portal(big_addr)]),
            ..Default::default()
        };
        let err_big = search_ckan(&req, &big_cfg).expect_err("oversize payload must fail");
        big_handle.join().expect("big server");
        assert!(matches!(err_big, OpenScienceError::Parse(_)));
        assert!(err_big.to_string().contains("payload_too_large"));
    }

    #[test]
    fn ckan_inspect_package_resolves_resources_and_rejects_invalid_id() {
        let body = serde_json::json!({
            "success": true,
            "result": {
                "id": "ca-dem-001",
                "name": "california-dem",
                "title": "California Coastal DEM",
                "notes": "<p>High-resolution coastal elevation.</p>",
                "license_id": "cc-by-4.0",
                "resources": [
                    {
                        "name": "ca_coastal.tif",
                        "url": "https://catalog.data.gov/files/ca_coastal.tif",
                        "format": "GeoTIFF",
                        "size": 102400
                    }
                ]
            }
        })
        .to_string();
        let resp = Box::leak(http_json_response(&body).into_boxed_str());
        let (addr, handle) = serve_once(resp);
        let config = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![test_portal(addr)]),
            ..Default::default()
        };

        assert!(ckan_inspect_package("test_ckan", "../etc/passwd", &config).is_err());

        let hit = ckan_inspect_package("test_ckan", "ca-dem-001", &config).expect("inspect ok");
        handle.join().expect("server");
        assert!(hit.files_loaded);
        assert_eq!(hit.files.len(), 1);
        assert_eq!(
            hit.description.as_deref(),
            Some("High-resolution coastal elevation.")
        );
        assert_eq!(hit.license.as_deref(), Some("cc-by-4.0"));
    }

    #[test]
    fn ckan_malformed_spatial_coordinates_fail_closed_for_bbox_and_aoi() {
        let body = serde_json::json!({
            "success": true,
            "result": {
                "count": 5,
                "results": [
                    {
                        "id": "pkg-valid",
                        "name": "valid-geom",
                        "title": "Valid Spatial Polygon",
                        "extras": [
                            {
                                "key": "spatial",
                                "value": "{\"type\":\"Polygon\",\"coordinates\":[[[-122.4,37.6],[-122.1,37.6],[-122.1,37.9],[-122.4,37.9],[-122.4,37.6]]]}"
                            }
                        ]
                    },
                    {
                        "id": "pkg-null-coords",
                        "name": "null-coords",
                        "title": "Null Coordinates",
                        "extras": [
                            { "key": "spatial", "value": "{\"type\":\"Polygon\",\"coordinates\":null}" }
                        ]
                    },
                    {
                        "id": "pkg-string-coords",
                        "name": "string-coords",
                        "title": "String Coordinates With Harvest Bbox",
                        "extras": [
                            { "key": "spatial", "value": "{\"type\":\"Polygon\",\"coordinates\":\"bad\"}" },
                            { "key": "bbox-west-long", "value": "-122.4" },
                            { "key": "bbox-south-lat", "value": "37.6" },
                            { "key": "bbox-east-long", "value": "-122.1" },
                            { "key": "bbox-north-lat", "value": "37.9" }
                        ]
                    },
                    {
                        "id": "pkg-2vertex-poly",
                        "name": "two-vertex-poly",
                        "title": "Two Vertex Polygon",
                        "extras": [
                            { "key": "spatial", "value": "{\"type\":\"Polygon\",\"coordinates\":[[[-122.4,37.6],[-122.1,37.9]]]}" }
                        ]
                    },
                    {
                        "id": "pkg-oob-coords",
                        "name": "oob-coords",
                        "title": "Out Of Bounds Coordinates",
                        "extras": [
                            { "key": "spatial", "value": "{\"type\":\"Point\",\"coordinates\":[999.0,999.0]}" }
                        ]
                    }
                ]
            }
        })
        .to_string();

        // 1. Under bbox query: ALL 4 malformed spatial records must fail closed; only pkg-valid survives
        let (addr1, h1) = serve_sequence(vec![http_json_response(&body)]);
        let cfg1 = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![test_portal(addr1)]),
            ..Default::default()
        };
        let bbox_req = OpenScienceSearchRequest {
            query: "elevation".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            bbox: Some([-122.5, 37.5, -122.0, 38.0]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (bbox_hits, _) = search_ckan(&bbox_req, &cfg1).expect("bbox search");
        h1.join().expect("server1");
        assert_eq!(bbox_hits.len(), 1);
        assert_eq!(bbox_hits[0].id, "ckan:test_ckan:pkg-valid");
        assert!(bbox_hits[0].footprint_geojson.is_some());

        // 2. Under aoi_geojson query: ALL 4 malformed spatial records must also fail closed
        let (addr2, h2) = serve_sequence(vec![http_json_response(&body)]);
        let cfg2 = OpenScienceClientConfig {
            ckan_portals_override: Some(vec![test_portal(addr2)]),
            ..cfg1.clone()
        };
        let aoi_req = OpenScienceSearchRequest {
            query: "elevation".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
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
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (aoi_hits, _) = search_ckan(&aoi_req, &cfg2).expect("aoi search");
        h2.join().expect("server2");
        assert_eq!(aoi_hits.len(), 1);
        assert_eq!(aoi_hits[0].id, "ckan:test_ckan:pkg-valid");

        // 3. Under non-spatial query: malformed spatial records must NEVER emit broken footprint_geojson
        let (addr3, h3) = serve_sequence(vec![http_json_response(&body)]);
        let cfg3 = OpenScienceClientConfig {
            ckan_portals_override: Some(vec![test_portal(addr3)]),
            ..cfg1
        };
        let text_req = OpenScienceSearchRequest {
            query: "elevation".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (text_hits, _) = search_ckan(&text_req, &cfg3).expect("text search");
        h3.join().expect("server3");
        for hit in &text_hits {
            if hit.id != "ckan:test_ckan:pkg-valid" {
                assert!(
                    hit.footprint_geojson.is_none(),
                    "malformed hit {} must not emit footprint_geojson",
                    hit.id
                );
            }
        }
    }

    #[test]
    fn ckan_filtered_pagination_has_zero_overlap_across_pages() {
        let make_pkg = |id: &str, title: &str, fmt: &str| {
            serde_json::json!({
                "id": id,
                "name": id,
                "title": title,
                "resources": [
                    {
                        "name": format!("{id}.dat"),
                        "url": format!("https://catalog.data.gov/files/{id}.dat"),
                        "format": fmt
                    }
                ]
            })
        };

        // Case A: raw records 1-2 fail format filter, raw records 3-6 pass across 2 upstream batches
        let batch0 = serde_json::json!({
            "success": true,
            "result": {
                "count": 6,
                "results": [
                    make_pkg("pkg-fail-1", "Background Table 1", "CSV"),
                    make_pkg("pkg-fail-2", "Background Table 2", "CSV"),
                    make_pkg("pkg-pass-1", "Elevation Tiles A", "GeoParquet"),
                    make_pkg("pkg-pass-2", "Elevation Tiles B", "GeoParquet")
                ]
            }
        })
        .to_string();
        let batch1 = serde_json::json!({
            "success": true,
            "result": {
                "count": 6,
                "results": [
                    make_pkg("pkg-pass-3", "Elevation Tiles C", "GeoParquet"),
                    make_pkg("pkg-pass-4", "Elevation Tiles D", "GeoParquet")
                ]
            }
        })
        .to_string();

        // Page 1 fetches batch0 (yields 2 matches, stops); Page 2 fetches batch0 + batch1 (yields 4 matches, slices 2..4)
        let (addr, handle) = serve_sequence(vec![
            http_json_response(&batch0),
            http_json_response(&batch0),
            http_json_response(&batch1),
        ]);
        let cfg = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![test_portal(addr)]),
            ..Default::default()
        };

        let p1_req = OpenScienceSearchRequest {
            query: "elevation".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            resource_formats: Some(vec!["parquet".to_owned()]),
            page: Some(1),
            page_size: Some(2),
            ..Default::default()
        }
        .normalized()
        .expect("p1 normalized");
        let (p1_hits, _) = search_ckan(&p1_req, &cfg).expect("page 1");

        let p2_req = OpenScienceSearchRequest {
            query: "elevation".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            resource_formats: Some(vec!["parquet".to_owned()]),
            page: Some(2),
            page_size: Some(2),
            ..Default::default()
        }
        .normalized()
        .expect("p2 normalized");
        let (p2_hits, _) = search_ckan(&p2_req, &cfg).expect("page 2");
        let captured = handle.join().expect("server");
        assert_eq!(captured.len(), 3);
        assert!(captured[0].contains("start=0"));
        assert!(captured[1].contains("start=0"));
        assert!(captured[2].contains("start=4"));

        let p1_ids: Vec<&str> = p1_hits.iter().map(|h| h.id.as_str()).collect();
        let p2_ids: Vec<&str> = p2_hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(
            p1_ids,
            vec!["ckan:test_ckan:pkg-pass-1", "ckan:test_ckan:pkg-pass-2"]
        );
        assert_eq!(
            p2_ids,
            vec!["ckan:test_ckan:pkg-pass-3", "ckan:test_ckan:pkg-pass-4"]
        );
        assert!(p1_ids.iter().all(|id| !p2_ids.contains(id)));

        // Case B: all 4 records pass, and record 4 has exact title match to query; pages 1 & 2 must still never overlap
        let all_pass = serde_json::json!({
            "success": true,
            "result": {
                "count": 4,
                "results": [
                    make_pkg("pkg-all-1", "Regional Layer 1", "GeoParquet"),
                    make_pkg("pkg-all-2", "Regional Layer 2", "GeoParquet"),
                    make_pkg("pkg-all-3", "Regional Layer 3", "GeoParquet"),
                    make_pkg("pkg-all-4", "elevation", "GeoParquet")
                ]
            }
        })
        .to_string();
        let (addr_b, handle_b) = serve_sequence(vec![
            http_json_response(&all_pass),
            http_json_response(&all_pass),
        ]);
        let cfg_b = OpenScienceClientConfig {
            ckan_portals_override: Some(vec![test_portal(addr_b)]),
            ..cfg
        };
        let (b1_hits, _) = search_ckan(&p1_req, &cfg_b).expect("all-pass page 1");
        let (b2_hits, _) = search_ckan(&p2_req, &cfg_b).expect("all-pass page 2");
        handle_b.join().expect("server b");

        let b1_ids: Vec<&str> = b1_hits.iter().map(|h| h.id.as_str()).collect();
        let b2_ids: Vec<&str> = b2_hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(b1_ids.len(), 2);
        assert_eq!(b2_ids.len(), 2);
        assert!(b1_ids.iter().all(|id| !b2_ids.contains(id)));
    }

    #[test]
    fn ckan_local_bbox_filter_rejects_unlocated_records_when_spatial_mode_none() {
        let body = serde_json::json!({
            "success": true,
            "result": {
                "count": 2,
                "results": [
                    {
                        "id": "pkg-unlocated",
                        "name": "unlocated-dataset",
                        "title": "Dataset Without Spatial Metadata",
                        "extras": []
                    },
                    {
                        "id": "pkg-located",
                        "name": "located-dataset",
                        "title": "Dataset With Valid Spatial Polygon",
                        "extras": [
                            {
                                "key": "spatial",
                                "value": "{\"type\":\"Polygon\",\"coordinates\":[[[-122.4,37.6],[-122.1,37.6],[-122.1,37.9],[-122.4,37.9],[-122.4,37.6]]]}"
                            }
                        ]
                    }
                ]
            }
        })
        .to_string();

        let (addr, handle) = serve_sequence(vec![http_json_response(&body)]);
        let mut portal = test_portal(addr);
        portal.spatial_param_mode = "none".to_owned();

        let cfg = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![portal]),
            ..Default::default()
        };

        let req = OpenScienceSearchRequest {
            query: "elevation".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            bbox: Some([-122.5, 37.5, -122.0, 38.0]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let (hits, total) = search_ckan(&req, &cfg).expect("local bbox search");
        let captured = handle.join().expect("server");
        assert_eq!(captured.len(), 1);
        assert!(
            !captured[0].contains("ext_bbox"),
            "spatial_param_mode=none must not send ext_bbox"
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(total, Some(1));
        assert_eq!(hits[0].id, "ckan:test_ckan:pkg-located");
    }

    #[test]
    fn ckan_multi_portal_isolates_malformed_json_parse_failure() {
        let malformed_http = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{not-valid-json!".to_owned();
        let valid_body = serde_json::json!({
            "success": true,
            "result": {
                "count": 1,
                "results": [
                    {
                        "id": "pkg-healthy",
                        "name": "healthy-dataset",
                        "title": "Healthy Portal Dataset",
                        "resources": []
                    }
                ]
            }
        })
        .to_string();

        // Subtest A: portal_alpha returns malformed JSON, portal_beta succeeds -> returns portal_beta hit + warning
        let (addr_a, h_a) = serve_sequence(vec![malformed_http.clone()]);
        let (addr_b, h_b) = serve_sequence(vec![http_json_response(&valid_body)]);

        let mut portal_a = test_portal(addr_a);
        portal_a.id = "portal_alpha".to_owned();
        let mut portal_b = test_portal(addr_b);
        portal_b.id = "portal_beta".to_owned();

        let cfg = OpenScienceClientConfig {
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ckan_portals_override: Some(vec![portal_a, portal_b]),
            ..Default::default()
        };

        let req = OpenScienceSearchRequest {
            query: "healthy".to_owned(),
            sources: Some(vec![OpenScienceSource::Ckan]),
            portal_ids: Some(vec!["portal_alpha".to_owned(), "portal_beta".to_owned()]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let outcome = search_ckan_outcome(&req, &cfg).expect("healthy portal should succeed");
        h_a.join().expect("server a");
        h_b.join().expect("server b");

        assert_eq!(outcome.hits.len(), 1);
        assert_eq!(outcome.hits[0].id, "ckan:portal_beta:pkg-healthy");
        assert!(
            outcome
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("portal_alpha")),
            "expected warning naming failed portal_alpha, got {:?}",
            outcome.warning
        );

        // Subtest B: ALL selected portals return malformed JSON -> must return Err(OpenScienceError::Parse)
        let (addr_a2, h_a2) = serve_sequence(vec![malformed_http.clone()]);
        let (addr_b2, h_b2) = serve_sequence(vec![malformed_http]);

        let mut portal_a2 = test_portal(addr_a2);
        portal_a2.id = "portal_alpha".to_owned();
        let mut portal_b2 = test_portal(addr_b2);
        portal_b2.id = "portal_beta".to_owned();

        let cfg_all_bad = OpenScienceClientConfig {
            ckan_portals_override: Some(vec![portal_a2, portal_b2]),
            ..cfg
        };
        let res = search_ckan_outcome(&req, &cfg_all_bad);
        h_a2.join().expect("server a2");
        h_b2.join().expect("server b2");
        assert!(matches!(res, Err(OpenScienceError::Parse(_))));
    }
}
