use serde::Deserialize;
use serde_json::Value;
use url::Url;

use super::models::{
    bboxes_intersect, canonicalize_resource_format, escape_lucene_query, merge_bbox,
    NormalizedSearchRequest, OpenScienceClientConfig, OpenScienceDatasetHit, OpenScienceError,
    OpenScienceSource,
};
use super::repo_files::{
    build_http_client, normalize_doi, read_bounded_json, route_doi_to_source, strip_html_tags,
    validate_api_base_url, validate_public_https_url,
};
use super::{SourceSearchOutcome, MAX_BBOX_SCAN_PAGES};

pub fn search_datacite(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<(Vec<OpenScienceDatasetHit>, Option<u64>), OpenScienceError> {
    let outcome = search_datacite_outcome(request, config)?;
    Ok((outcome.hits, outcome.total_available))
}

pub(crate) fn search_datacite_outcome(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<SourceSearchOutcome, OpenScienceError> {
    if !request.resource_formats.is_empty()
        && request.query.is_empty()
        && request.bbox.is_none()
        && request.year_from.is_none()
        && request.year_to.is_none()
        && request.license.is_none()
    {
        return Ok(SourceSearchOutcome {
            hits: Vec::new(),
            total_available: Some(0),
            warning: Some(
                "source 'datacite' skipped: DataCite requires a text query or spatial/year/license filter alongside resource_formats"
                    .to_owned(),
            ),
        });
    }

    let base = validate_api_base_url(&config.datacite_base_url, config.allow_loopback_base_urls)?;
    let base_trimmed = base.as_str().trim_end_matches('/');
    let composed_query = build_datacite_query(request);
    let client = build_http_client(config)?;
    let target_count = request.page_size as usize;
    let max_pages = if request.bbox.is_some() || !request.resource_formats.is_empty() {
        MAX_BBOX_SCAN_PAGES
    } else {
        1
    };

    let mut hits = Vec::new();
    let mut total_scanned: u64 = 0;
    let mut upstream_total: Option<u64> = None;
    let mut upstream_exhausted = false;

    for page_offset in 0..max_pages {
        let upstream_page = request.page.saturating_add(page_offset);
        let mut url = Url::parse(&format!("{base_trimmed}/dois"))
            .map_err(|err| OpenScienceError::InvalidUrl(err.to_string()))?;
        {
            let mut pairs = url.query_pairs_mut();
            if !composed_query.is_empty() {
                pairs.append_pair("query", &composed_query);
            }
            pairs.append_pair("page[number]", &upstream_page.to_string());
            pairs.append_pair("page[size]", &request.page_size.to_string());
        }

        let response = client
            .get(url)
            .header(
                reqwest::header::ACCEPT,
                "application/vnd.api+json, application/json",
            )
            .send()
            .map_err(|err| OpenScienceError::Http(format!("DataCite request failed: {err}")))?;

        let payload: DataCiteResponse = read_bounded_json(response, "DataCite")?;
        let raw_count = payload.data.len();
        total_scanned = total_scanned.saturating_add(raw_count as u64);
        if let Some(total) = payload.meta.and_then(|meta| meta.total) {
            upstream_total = Some(total);
        }

        for item in payload.data {
            let formats_match = item_matches_resource_formats(&item.attributes.formats, request);
            if !formats_match {
                continue;
            }
            let hit = map_datacite_item(item);
            if matches_request_filters(&hit, request) {
                hits.push(hit);
            }
        }

        let seen_up_to = (request.page.saturating_sub(1) as u64)
            .saturating_mul(request.page_size as u64)
            .saturating_add(total_scanned);
        if raw_count < target_count || upstream_total.is_some_and(|t| t <= seen_up_to) {
            upstream_exhausted = true;
            break;
        }
        if hits.len() >= target_count {
            break;
        }
    }

    let matched_before_truncate = hits.len() as u64;
    super::rank_hits(&mut hits, request);
    hits.truncate(target_count);
    let filtered_any = matched_before_truncate < total_scanned;

    let (total_available, warning) = if upstream_exhausted && request.page == 1 {
        if filtered_any {
            (Some(matched_before_truncate), None)
        } else {
            (upstream_total.or(Some(matched_before_truncate)), None)
        }
    } else if request.bbox.is_some() {
        let estimate = upstream_total
            .map(|t| t.max(matched_before_truncate))
            .or(Some(matched_before_truncate.max(1)));
        let warn = Some(format!(
            "source 'datacite' bbox post-filter scanned {total_scanned} upstream records across up to {max_pages} pages; total is an estimate across unscanned pages"
        ));
        (estimate, warn)
    } else {
        (upstream_total.or(Some(matched_before_truncate)), None)
    };

    Ok(SourceSearchOutcome {
        hits,
        total_available,
        warning,
    })
}

fn build_datacite_query(request: &NormalizedSearchRequest) -> String {
    let mut clauses = Vec::new();
    if !request.query.is_empty() {
        let escaped = escape_lucene_query(&request.query);
        if !escaped.is_empty() {
            clauses.push(format!("({escaped})"));
        }
    }
    match (request.year_from, request.year_to) {
        (Some(from), Some(to)) => {
            clauses.push(format!("publicationYear:[{from} TO {to}]"));
        }
        (Some(from), None) => {
            clauses.push(format!("publicationYear:[{from} TO *]"));
        }
        (None, Some(to)) => {
            clauses.push(format!("publicationYear:[* TO {to}]"));
        }
        (None, None) => {}
    }
    if request.bbox.is_some() {
        clauses.push("_exists_:geoLocations".to_owned());
    }
    if let Some(license) = &request.license {
        let escaped_lic = escape_lucene_query(license);
        if !escaped_lic.is_empty() {
            if escaped_lic.contains(' ') {
                clauses.push(format!("rightsList.rights:\"{escaped_lic}\""));
            } else {
                clauses.push(format!("rightsList.rightsIdentifier:*{escaped_lic}*"));
            }
        }
    }
    clauses.join(" AND ")
}

fn item_matches_resource_formats(
    raw_formats: &[String],
    request: &NormalizedSearchRequest,
) -> bool {
    if request.resource_formats.is_empty() {
        return true;
    }
    raw_formats.iter().any(|fmt| {
        canonicalize_resource_format(Some(fmt), Some(fmt), Some(fmt)).is_some_and(|canonical| {
            request
                .resource_formats
                .iter()
                .any(|req_f| req_f.eq_ignore_ascii_case(canonical))
        })
    })
}

fn matches_request_filters(hit: &OpenScienceDatasetHit, request: &NormalizedSearchRequest) -> bool {
    if let Some(year_from) = request.year_from {
        if hit.publication_year.is_some_and(|y| y < year_from) {
            return false;
        }
    }
    if let Some(year_to) = request.year_to {
        if hit.publication_year.is_some_and(|y| y > year_to) {
            return false;
        }
    }
    if let Some(filter_license) = &request.license {
        let filter_lc = filter_license.to_ascii_lowercase();
        let matched = hit
            .license
            .as_deref()
            .is_some_and(|l| l.to_ascii_lowercase().contains(&filter_lc));
        if !matched {
            return false;
        }
    }
    if let Some(req_bbox) = request.bbox {
        let matched = hit
            .bbox
            .is_some_and(|hit_bbox| bboxes_intersect(hit_bbox, req_bbox));
        if !matched {
            return false;
        }
    }
    true
}

pub(crate) fn map_datacite_item(item: DataCiteItem) -> OpenScienceDatasetHit {
    let attrs = item.attributes;
    let doi = attrs
        .doi
        .as_deref()
        .map(normalize_doi)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let normalized_id = normalize_doi(&item.id);
            if normalized_id.starts_with("10.") {
                Some(normalized_id)
            } else {
                None
            }
        });

    let source = doi
        .as_deref()
        .and_then(route_doi_to_source)
        .unwrap_or(OpenScienceSource::DataCite);

    let title = attrs
        .titles
        .iter()
        .filter_map(|entry| entry.title.as_deref())
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("Untitled Dataset")
        .to_owned();

    let description = extract_description(&attrs.descriptions);
    let authors = extract_authors(&attrs.creators);
    let publisher = extract_publisher(attrs.publisher.as_ref());
    let license = extract_license(&attrs.rights_list);
    let landing_url = attrs
        .url
        .as_deref()
        .and_then(|raw| validate_public_https_url(raw).ok())
        .map(|u| u.to_string())
        .or_else(|| {
            doi.as_deref()
                .map(|d| format!("{}://{}/{d}", "https", "doi.org"))
                .and_then(|u| validate_public_https_url(&u).ok())
                .map(|u| u.to_string())
        });
    let bbox = extract_bbox(&attrs.geo_locations);
    let keywords = extract_keywords(&attrs.subjects);
    let vertical_datum = detect_vertical_datum(&title, description.as_deref(), &keywords);

    OpenScienceDatasetHit {
        id: if item.id.trim().is_empty() {
            doi.clone().unwrap_or_else(|| "datacite:unknown".to_owned())
        } else {
            item.id.trim().to_owned()
        },
        doi,
        title,
        description,
        authors,
        publisher,
        publication_year: attrs.publication_year,
        license,
        source,
        landing_url,
        bbox,
        keywords,
        vertical_datum,
        file_count: None,
        total_size_bytes: None,
        files_loaded: false,
        files: Vec::new(),
        portal_id: None,
        footprint_geojson: None,
        citation_text: None,
        units: None,
        overlap_ratio: None,
    }
}

fn extract_description(descriptions: &[DataCiteDescription]) -> Option<String> {
    let preferred = descriptions.iter().find(|d| {
        d.description_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("Abstract"))
            && d.description
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
    });
    let chosen = preferred.or_else(|| {
        descriptions.iter().find(|d| {
            d.description
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
        })
    });
    chosen
        .and_then(|d| d.description.as_deref())
        .map(strip_html_tags)
        .filter(|s| !s.is_empty())
}

fn extract_authors(creators: &[DataCiteCreator]) -> Vec<String> {
    let mut authors = Vec::new();
    for creator in creators {
        if let Some(name) = creator
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            authors.push(name.to_owned());
            continue;
        }
        let given = creator.given_name.as_deref().map(str::trim).unwrap_or("");
        let family = creator.family_name.as_deref().map(str::trim).unwrap_or("");
        let combined = match (given.is_empty(), family.is_empty()) {
            (false, false) => format!("{given} {family}"),
            (false, true) => given.to_owned(),
            (true, false) => family.to_owned(),
            (true, true) => continue,
        };
        authors.push(combined);
    }
    authors
}

fn extract_publisher(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        Value::Object(map) => map
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        _ => None,
    }
}

fn extract_license(rights_list: &[DataCiteRight]) -> Option<String> {
    for right in rights_list {
        if let Some(id) = right
            .rights_identifier
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(id.to_owned());
        }
        if let Some(label) = right
            .rights
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(label.to_owned());
        }
    }
    None
}

fn extract_keywords(subjects: &[DataCiteSubject]) -> Vec<String> {
    let mut out = Vec::new();
    for item in subjects {
        if let Some(raw) = item.subject.as_deref() {
            let trimmed = raw.trim();
            if !trimmed.is_empty()
                && !out
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
            {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

fn extract_bbox(geo_locations: &[DataCiteGeoLocation]) -> Option<[f64; 4]> {
    let mut union: Option<[f64; 4]> = None;

    for loc in geo_locations {
        if let Some(box_val) = &loc.geo_location_box {
            if let (Some(west), Some(south), Some(east), Some(north)) = (
                parse_coord(box_val.west_bound_longitude.as_ref()),
                parse_coord(box_val.south_bound_latitude.as_ref()),
                parse_coord(box_val.east_bound_longitude.as_ref()),
                parse_coord(box_val.north_bound_latitude.as_ref()),
            ) {
                if valid_lon_lat(west, south) && valid_lon_lat(east, north) && south <= north {
                    union = Some(merge_bbox(union, [west, south, east, north]));
                }
            }
        }

        if let Some(point) = &loc.geo_location_point {
            if let (Some(lon), Some(lat)) = (
                parse_coord(point.point_longitude.as_ref()),
                parse_coord(point.point_latitude.as_ref()),
            ) {
                if valid_lon_lat(lon, lat) {
                    union = Some(merge_bbox(union, [lon, lat, lon, lat]));
                }
            }
        }
    }

    union
}

fn parse_coord(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(num) => num.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn valid_lon_lat(lon: f64, lat: f64) -> bool {
    (-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat)
}

fn detect_vertical_datum(
    title: &str,
    description: Option<&str>,
    keywords: &[String],
) -> Option<String> {
    const KNOWN_DATUMS: &[&str] = &[
        "EGM2008", "EGM96", "WGS84", "NAVD88", "EVRF2007", "ITRF2014", "ITRF2020",
    ];
    let mut haystack = title.to_ascii_uppercase();
    if let Some(desc) = description {
        haystack.push(' ');
        haystack.push_str(&desc.to_ascii_uppercase());
    }
    for kw in keywords {
        haystack.push(' ');
        haystack.push_str(&kw.to_ascii_uppercase());
    }
    KNOWN_DATUMS
        .iter()
        .find(|&&datum| haystack.contains(datum))
        .map(|&datum| datum.to_owned())
}

#[derive(Debug, Deserialize)]
struct DataCiteResponse {
    #[serde(default)]
    data: Vec<DataCiteItem>,
    #[serde(default)]
    meta: Option<DataCiteMeta>,
}

#[derive(Debug, Deserialize)]
struct DataCiteMeta {
    #[serde(default)]
    total: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DataCiteItem {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) attributes: DataCiteAttributes,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DataCiteAttributes {
    #[serde(default)]
    doi: Option<String>,
    #[serde(default)]
    titles: Vec<DataCiteTitle>,
    #[serde(default)]
    descriptions: Vec<DataCiteDescription>,
    #[serde(default)]
    creators: Vec<DataCiteCreator>,
    #[serde(default)]
    publisher: Option<Value>,
    #[serde(default)]
    publication_year: Option<u16>,
    #[serde(default)]
    rights_list: Vec<DataCiteRight>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    subjects: Vec<DataCiteSubject>,
    #[serde(default)]
    geo_locations: Vec<DataCiteGeoLocation>,
    #[serde(default)]
    formats: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DataCiteTitle {
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataCiteDescription {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    description_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataCiteCreator {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    given_name: Option<String>,
    #[serde(default)]
    family_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataCiteRight {
    #[serde(default)]
    rights: Option<String>,
    #[serde(default)]
    rights_identifier: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DataCiteSubject {
    #[serde(default)]
    subject: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataCiteGeoLocation {
    #[serde(default)]
    geo_location_box: Option<DataCiteGeoBox>,
    #[serde(default)]
    geo_location_point: Option<DataCiteGeoPoint>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataCiteGeoBox {
    #[serde(default)]
    west_bound_longitude: Option<Value>,
    #[serde(default)]
    south_bound_latitude: Option<Value>,
    #[serde(default)]
    east_bound_longitude: Option<Value>,
    #[serde(default)]
    north_bound_latitude: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataCiteGeoPoint {
    #[serde(default)]
    point_longitude: Option<Value>,
    #[serde(default)]
    point_latitude: Option<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_proxy::loopback::serve_once;
    use crate::open_science::models::OpenScienceSearchRequest;

    #[test]
    fn parses_datacite_v2_geo_box_point_creators_licenses_and_routes_doi() {
        let landing = format!("{}://{}/records/11223344", "https", "zenodo.org");
        let raw = format!(
            r#"{{
            "data": [
                {{
                    "id": "10.5281/zenodo.11223344",
                    "attributes": {{
                        "doi": "10.5281/zenodo.11223344",
                        "titles": [{{"title": "Central Valley InSAR Velocity (EGM2008)"}}],
                        "descriptions": [
                            {{"description": "Other note", "descriptionType": "Other"}},
                            {{"description": "<p>Sentinel-1 LOS velocity product.</p>", "descriptionType": "Abstract"}}
                        ],
                        "creators": [
                            {{"name": "Ada Lovelace"}},
                            {{"givenName": "Grace", "familyName": "Hopper"}}
                        ],
                        "publisher": {{"name": "Zenodo"}},
                        "publicationYear": 2025,
                        "rightsList": [
                            {{"rights": "Creative Commons Attribution 4.0", "rightsIdentifier": "cc-by-4.0"}}
                        ],
                        "url": "{landing}",
                        "subjects": [{{"subject": "InSAR"}}, {{"subject": "insar"}}, {{"subject": "Subsidence"}}],
                        "geoLocations": [
                            {{
                                "geoLocationBox": {{
                                    "westBoundLongitude": "-121.5",
                                    "southBoundLatitude": 35.2,
                                    "eastBoundLongitude": -118.8,
                                    "northBoundLatitude": "37.4"
                                }}
                            }}
                        ]
                    }}
                }},
                {{
                    "id": "10.6084/m9.figshare.556677",
                    "attributes": {{
                        "doi": "10.6084/m9.figshare.556677",
                        "titles": [{{"title": "Volcano Point Deformation"}}],
                        "publisher": "Figshare",
                        "publicationYear": 2024,
                        "geoLocations": [
                            {{
                                "geoLocationPoint": {{
                                    "pointLongitude": 15.0,
                                    "pointLatitude": 37.75
                                }}
                            }}
                        ]
                    }}
                }},
                {{
                    "id": "10.1594/pangaea.999999",
                    "attributes": {{
                        "titles": []
                    }}
                }}
            ],
            "meta": {{"total": 3}}
        }}"#
        );

        let parsed: DataCiteResponse = serde_json::from_str(&raw).expect("parse datacite response");
        let hits: Vec<_> = parsed.data.into_iter().map(map_datacite_item).collect();
        assert_eq!(hits.len(), 3);

        assert_eq!(hits[0].source, OpenScienceSource::Zenodo);
        assert_eq!(hits[0].title, "Central Valley InSAR Velocity (EGM2008)");
        assert_eq!(
            hits[0].description.as_deref(),
            Some("Sentinel-1 LOS velocity product.")
        );
        assert_eq!(hits[0].authors, vec!["Ada Lovelace", "Grace Hopper"]);
        assert_eq!(hits[0].publisher.as_deref(), Some("Zenodo"));
        assert_eq!(hits[0].publication_year, Some(2025));
        assert_eq!(hits[0].license.as_deref(), Some("cc-by-4.0"));
        assert_eq!(hits[0].bbox, Some([-121.5, 35.2, -118.8, 37.4]));
        assert_eq!(hits[0].keywords, vec!["InSAR", "Subsidence"]);
        assert_eq!(hits[0].vertical_datum.as_deref(), Some("EGM2008"));

        assert_eq!(hits[1].source, OpenScienceSource::Figshare);
        assert_eq!(hits[1].bbox, Some([15.0, 37.75, 15.0, 37.75]));
        assert_eq!(hits[1].publisher.as_deref(), Some("Figshare"));

        assert_eq!(hits[2].source, OpenScienceSource::DataCite);
        assert_eq!(hits[2].title, "Untitled Dataset");
        assert_eq!(hits[2].bbox, None);
    }

    #[test]
    fn datacite_loopback_search_applies_query_and_bbox_filter() {
        let body = r#"{
            "data": [
                {
                    "id": "10.5281/zenodo.424242",
                    "attributes": {
                        "doi": "10.5281/zenodo.424242",
                        "titles": [{"title": "California Subsidence"}],
                        "publicationYear": 2024,
                        "rightsList": [{"rightsIdentifier": "cc-by-4.0"}],
                        "geoLocations": [
                            {
                                "geoLocationBox": {
                                    "westBoundLongitude": -121.0,
                                    "southBoundLatitude": 35.5,
                                    "eastBoundLongitude": -119.0,
                                    "northBoundLatitude": 37.0
                                }
                            }
                        ]
                    }
                },
                {
                    "id": "10.5281/zenodo.999999",
                    "attributes": {
                        "doi": "10.5281/zenodo.999999",
                        "titles": [{"title": "Antarctica Ice Velocity"}],
                        "publicationYear": 2024,
                        "rightsList": [{"rightsIdentifier": "cc-by-4.0"}],
                        "geoLocations": [
                            {
                                "geoLocationBox": {
                                    "westBoundLongitude": -60.0,
                                    "southBoundLatitude": -75.0,
                                    "eastBoundLongitude": -50.0,
                                    "northBoundLatitude": -70.0
                                }
                            }
                        ]
                    }
                }
            ],
            "meta": {"total": 2}
        }"#;
        let response = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .into_boxed_str(),
        );
        let (addr, handle) = serve_once(response);

        let req = OpenScienceSearchRequest {
            query: "subsidence".to_owned(),
            bbox: Some([-122.0, 34.0, -118.0, 38.0]),
            year_from: Some(2023),
            year_to: Some(2025),
            license: Some("cc-by".to_owned()),
            page: Some(1),
            page_size: Some(10),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let config = OpenScienceClientConfig {
            datacite_base_url: format!("http://{addr}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let (hits, total) = search_datacite(&req, &config).expect("datacite search");
        let req_line = handle
            .join()
            .expect("server thread")
            .expect("request captured");
        assert!(req_line.starts_with("GET /dois?"));
        assert!(req_line.contains("page%5Bnumber%5D=1"));
        assert!(req_line.contains("page%5Bsize%5D=10"));
        assert_eq!(total, Some(1));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doi.as_deref(), Some("10.5281/zenodo.424242"));
    }

    #[test]
    fn datacite_query_escapes_lucene_chars_and_parenthesizes_boolean_clauses() {
        let req = OpenScienceSearchRequest {
            query: "10.5281/zenodo.11223344 OR Sentinel-1: [EGM2008]".to_owned(),
            year_from: Some(2022),
            year_to: Some(2025),
            bbox: Some([-122.0, 34.0, -118.0, 38.0]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let q = build_datacite_query(&req);
        assert!(q.starts_with(r"(10.5281\/zenodo.11223344 OR Sentinel\-1\: \[EGM2008\])"));
        assert!(q.contains("AND publicationYear:[2022 TO 2025]"));
        assert!(q.contains("AND _exists_:geoLocations"));
    }

    #[test]
    fn datacite_extracts_antimeridian_bbox_and_normalizes_fallback_doi_url() {
        let encoded_doi = format!("{}://{}/10.5281%2FZENODO.123456/", "https", "doi.org");
        let expected_landing = format!("{}://{}/10.5281/zenodo.123456", "https", "doi.org");
        let raw = format!(
            r#"{{
            "data": [
                {{
                    "id": "DOI:10.5281/ZENODO.123456/",
                    "attributes": {{
                        "doi": "{encoded_doi}",
                        "titles": [{{"title": "Fiji Antimeridian DEM"}}],
                        "geoLocations": [
                            {{
                                "geoLocationBox": {{
                                    "westBoundLongitude": 170.0,
                                    "southBoundLatitude": -48.0,
                                    "eastBoundLongitude": -175.0,
                                    "northBoundLatitude": -34.0
                                }}
                            }}
                        ]
                    }}
                }}
            ],
            "meta": {{"total": 1}}
        }}"#
        );
        let parsed: DataCiteResponse = serde_json::from_str(&raw).expect("parse");
        let hit = map_datacite_item(parsed.data.into_iter().next().expect("item"));
        assert_eq!(hit.doi.as_deref(), Some("10.5281/zenodo.123456"));
        assert_eq!(hit.landing_url.as_deref(), Some(expected_landing.as_str()));
        assert_eq!(hit.bbox, Some([170.0, -48.0, -175.0, -34.0]));
    }

    #[test]
    fn datacite_bbox_post_filter_scans_subsequent_pages_and_preserves_unscanned_total() {
        use crate::open_science::tests::{http_json_response, serve_sequence};

        let non_matching_page = r#"{
            "data": [
                {
                    "id": "10.5281/zenodo.999001",
                    "attributes": {
                        "doi": "10.5281/zenodo.999001",
                        "titles": [{"title": "Antarctica Ice Sheet"}],
                        "publicationYear": 2024,
                        "geoLocations": [
                            {
                                "geoLocationBox": {
                                    "westBoundLongitude": -60.0,
                                    "southBoundLatitude": -75.0,
                                    "eastBoundLongitude": -50.0,
                                    "northBoundLatitude": -70.0
                                }
                            }
                        ]
                    }
                }
            ],
            "meta": {"total": 5}
        }"#;
        let matching_page = r#"{
            "data": [
                {
                    "id": "10.5281/zenodo.424243",
                    "attributes": {
                        "doi": "10.5281/zenodo.424243",
                        "titles": [{"title": "California Central Valley Subsidence"}],
                        "publicationYear": 2025,
                        "geoLocations": [
                            {
                                "geoLocationBox": {
                                    "westBoundLongitude": -121.0,
                                    "southBoundLatitude": 35.5,
                                    "eastBoundLongitude": -119.0,
                                    "northBoundLatitude": 37.0
                                }
                            }
                        ]
                    }
                }
            ],
            "meta": {"total": 5}
        }"#;

        // Case 1: Page 1 does not intersect bbox, page 2 does -> page 1 query finds page 2 hit.
        let (addr1, handle1) = serve_sequence(vec![
            http_json_response(non_matching_page),
            http_json_response(matching_page),
        ]);
        let req = OpenScienceSearchRequest {
            query: "subsidence".to_owned(),
            bbox: Some([-122.0, 34.0, -118.0, 38.0]),
            page: Some(1),
            page_size: Some(1),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let config1 = OpenScienceClientConfig {
            datacite_base_url: format!("http://{addr1}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let outcome1 = search_datacite_outcome(&req, &config1).expect("scan page 2");
        let reqs1 = handle1.join().expect("server 1");
        assert_eq!(reqs1.len(), 2);
        assert!(reqs1[0].contains("page%5Bnumber%5D=1"));
        assert!(reqs1[1].contains("page%5Bnumber%5D=2"));
        assert_eq!(outcome1.hits.len(), 1);
        assert_eq!(
            outcome1.hits[0].doi.as_deref(),
            Some("10.5281/zenodo.424243")
        );
        assert_eq!(outcome1.total_available, Some(5));
        assert!(outcome1.warning.is_some());

        // Case 2: All 3 scanned pages miss bbox while unscanned pages remain -> never falsely total=0.
        let (addr2, handle2) = serve_sequence(vec![
            http_json_response(non_matching_page),
            http_json_response(non_matching_page),
            http_json_response(non_matching_page),
        ]);
        let config2 = OpenScienceClientConfig {
            datacite_base_url: format!("http://{addr2}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let outcome2 = search_datacite_outcome(&req, &config2).expect("scan 3 pages");
        let reqs2 = handle2.join().expect("server 2");
        assert_eq!(reqs2.len(), 3);
        assert!(outcome2.hits.is_empty());
        assert_eq!(outcome2.total_available, Some(5));
        assert!(outcome2.warning.is_some());
    }

    #[test]
    fn datacite_filters_by_resource_formats_and_skips_empty_query_format_only_search() {
        use super::super::tests::{http_json_response, serve_sequence};

        // 1. Format-only empty-query search skips cleanly without issuing network call
        let format_only = OpenScienceSearchRequest {
            resource_formats: Some(vec!["PARQUET".to_owned()]),
            ..Default::default()
        }
        .normalized()
        .expect("normalize format-only");
        let skipped = search_datacite_outcome(&format_only, &OpenScienceClientConfig::default())
            .expect("skip cleanly");
        assert!(skipped.hits.is_empty());
        assert_eq!(skipped.total_available, Some(0));
        assert!(skipped
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("skipped")));

        // 2. Keyword + format filters strictly against attributes.formats
        let body = r#"{
            "data": [
                {
                    "id": "10.5281/zenodo.7001",
                    "attributes": {
                        "doi": "10.5281/zenodo.7001",
                        "titles": [{"title": "PDF Preprint Only"}],
                        "formats": ["application/pdf"]
                    }
                },
                {
                    "id": "10.5281/zenodo.7002",
                    "attributes": {
                        "doi": "10.5281/zenodo.7002",
                        "titles": [{"title": "GeoParquet Deformation Table"}],
                        "formats": ["application/vnd.apache.parquet"]
                    }
                }
            ],
            "meta": {"total": 2}
        }"#;
        let (addr, handle) = serve_sequence(vec![http_json_response(body)]);
        let config = OpenScienceClientConfig {
            datacite_base_url: format!("http://{addr}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };
        let req = OpenScienceSearchRequest {
            query: "deformation".to_owned(),
            resource_formats: Some(vec!["PARQUET".to_owned()]),
            ..Default::default()
        }
        .normalized()
        .expect("normalize");
        let outcome = search_datacite_outcome(&req, &config).expect("format filtered");
        handle.join().expect("server");
        assert_eq!(outcome.hits.len(), 1);
        assert_eq!(outcome.hits[0].doi.as_deref(), Some("10.5281/zenodo.7002"));
    }
}
