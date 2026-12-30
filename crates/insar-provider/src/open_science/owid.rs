use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use super::models::{
    NormalizedSearchRequest, OpenScienceClientConfig, OpenScienceDatasetHit, OpenScienceError,
    OpenScienceFileAsset, OpenScienceSource, OwidChartMetadata, OwidColumnSchema,
    OwidFeaturedEntry, OwidFeaturedRegistryFile, MAX_OWID_METADATA_BYTES,
};
use super::repo_files::{validate_api_base_url, validate_public_https_url};
use super::SourceSearchOutcome;

const EMBEDDED_OWID_FEATURED_JSON: &str = include_str!("owid_featured.json");
const EXPECTED_SCHEMA_VERSION: &str = "eostage.owid_featured.v1";
const MAX_OWID_SLUG_LEN: usize = 128;

static EMBEDDED_FEATURED: OnceLock<Result<Vec<OwidFeaturedEntry>, String>> = OnceLock::new();

/// Validates an OWID Grapher chart slug against `^[a-z0-9][a-z0-9-]*$` (1..=128 ASCII chars).
pub fn validate_owid_slug(slug: &str) -> Result<String, OpenScienceError> {
    if slug.is_empty() || slug.len() > MAX_OWID_SLUG_LEN {
        return Err(OpenScienceError::InvalidRequest(format!(
            "invalid_slug: OWID slug must be 1..={MAX_OWID_SLUG_LEN} characters"
        )));
    }
    let bytes = slug.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err(OpenScienceError::InvalidRequest(
            "invalid_slug: OWID slug must start with lowercase ASCII alphanumeric".to_owned(),
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err(OpenScienceError::InvalidRequest(
            "invalid_slug: OWID slug may only contain lowercase ASCII letters, digits, and hyphens"
                .to_owned(),
        ));
    }
    Ok(slug.to_owned())
}

pub fn embedded_owid_featured() -> Result<Vec<OwidFeaturedEntry>, OpenScienceError> {
    let cached = EMBEDDED_FEATURED.get_or_init(|| {
        parse_featured_json(EMBEDDED_OWID_FEATURED_JSON).map_err(|err| err.to_string())
    });
    match cached {
        Ok(entries) => Ok(entries.clone()),
        Err(msg) => Err(OpenScienceError::Parse(msg.clone())),
    }
}

fn parse_featured_json(raw: &str) -> Result<Vec<OwidFeaturedEntry>, OpenScienceError> {
    let file: OwidFeaturedRegistryFile = serde_json::from_str(raw).map_err(|err| {
        OpenScienceError::Parse(format!("invalid OWID featured registry JSON: {err}"))
    })?;
    if file.schema_version.trim() != EXPECTED_SCHEMA_VERSION {
        return Err(OpenScienceError::Parse(format!(
            "unsupported OWID featured registry schema_version '{}'",
            file.schema_version
        )));
    }
    let mut seen = HashSet::new();
    for entry in &file.charts {
        validate_owid_slug(&entry.slug)?;
        if !seen.insert(entry.slug.clone()) {
            return Err(OpenScienceError::Parse(format!(
                "duplicate OWID featured slug '{}'",
                entry.slug
            )));
        }
    }
    Ok(file.charts)
}

pub fn owid_inspect_chart(
    slug: &str,
    config: &OpenScienceClientConfig,
) -> Result<OwidChartMetadata, OpenScienceError> {
    let clean_slug = validate_owid_slug(slug)?;
    let validated_base =
        validate_api_base_url(&config.owid_base_url, config.allow_loopback_base_urls)?;
    let base = validated_base.as_str().trim_end_matches('/');
    let metadata_url_str = format!("{base}/grapher/{clean_slug}.metadata.json");
    let metadata_url = Url::parse(&metadata_url_str).map_err(|err| {
        OpenScienceError::InvalidUrl(format!("malformed OWID metadata URL: {err}"))
    })?;

    let bytes = super::fetch_pinned_bounded_bytes(
        &metadata_url,
        &[],
        MAX_OWID_METADATA_BYTES,
        "application/json",
        "OWID",
        config,
    )?;

    let payload: OwidRawMetadata = serde_json::from_slice(&bytes)
        .map_err(|err| OpenScienceError::Parse(format!("invalid OWID metadata JSON: {err}")))?;

    let csv_url =
        format!("{base}/grapher/{clean_slug}.csv?v=1&csvType=full&useColumnShortNames=true");
    let landing_url = payload
        .chart
        .original_chart_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| validate_public_https_url(s).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| format!("{base}/grapher/{clean_slug}"));

    let mut columns = Vec::with_capacity(payload.columns.len());
    let mut fallback_citations = Vec::new();
    for (key, col) in payload.columns {
        let title_short = col
            .title_short
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&key)
            .to_owned();
        if let Some(cl) = col
            .citation_long
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !fallback_citations
                .iter()
                .any(|existing: &String| existing == cl)
            {
                fallback_citations.push(cl.to_owned());
            }
        }
        columns.push(OwidColumnSchema {
            key,
            title_short,
            unit: normalize_opt_string(col.unit),
            short_unit: normalize_opt_string(col.short_unit),
            timespan: normalize_opt_string(col.timespan),
            citation_short: normalize_opt_string(col.citation_short),
        });
    }

    let citation = normalize_opt_string(payload.chart.citation).unwrap_or_else(|| {
        if !fallback_citations.is_empty() {
            fallback_citations.join("; ")
        } else {
            format!("Our World in Data ({clean_slug})")
        }
    });

    let date_downloaded =
        normalize_opt_string(payload.date_downloaded).unwrap_or_else(|| Utc::now().to_rfc3339());

    Ok(OwidChartMetadata {
        slug: clean_slug.clone(),
        title: normalize_opt_string(payload.chart.title).unwrap_or(clean_slug),
        subtitle: normalize_opt_string(payload.chart.subtitle),
        citation,
        license: normalize_opt_string(payload.chart.license),
        date_downloaded,
        columns,
        csv_url,
        metadata_url: metadata_url_str,
        landing_url,
    })
}

pub fn owid_metadata_to_hit(meta: &OwidChartMetadata) -> OpenScienceDatasetHit {
    let mut unique_units = Vec::new();
    for col in &meta.columns {
        if let Some(unit) = col.unit.as_deref().filter(|u| !u.is_empty()) {
            if !unique_units
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(unit))
            {
                unique_units.push(unit.to_owned());
            }
        }
    }

    let files = vec![
        OpenScienceFileAsset {
            name: format!("{}.csv", meta.slug),
            download_url: meta.csv_url.clone(),
            size_bytes: None,
            checksum: None,
            media_type: Some("text/csv".to_owned()),
        },
        OpenScienceFileAsset {
            name: format!("{}.metadata.json", meta.slug),
            download_url: meta.metadata_url.clone(),
            size_bytes: None,
            checksum: None,
            media_type: Some("application/json".to_owned()),
        },
    ];

    OpenScienceDatasetHit {
        id: format!("owid:{}", meta.slug),
        doi: None,
        title: meta.title.clone(),
        description: meta.subtitle.clone(),
        authors: vec!["Our World in Data".to_owned()],
        publisher: Some("Our World in Data (OWID)".to_owned()),
        publication_year: meta
            .date_downloaded
            .get(0..4)
            .and_then(|y| y.parse::<u16>().ok()),
        license: meta
            .license
            .clone()
            .or_else(|| Some("CC-BY-4.0".to_owned())),
        source: OpenScienceSource::Owid,
        landing_url: Some(meta.landing_url.clone()),
        bbox: None,
        keywords: vec![
            "owid".to_owned(),
            "time-series".to_owned(),
            "csv".to_owned(),
        ],
        vertical_datum: None,
        file_count: Some(files.len()),
        total_size_bytes: None,
        files_loaded: true,
        files,
        portal_id: Some("owid".to_owned()),
        footprint_geojson: None,
        citation_text: Some(meta.citation.clone()),
        units: (!unique_units.is_empty()).then_some(unique_units),
        overlap_ratio: None,
    }
}

/// Builds the normalized EOStage attribution sidecar JSON written alongside `<slug>.csv`.
pub fn owid_sidecar_json(
    meta: &OwidChartMetadata,
    csv_sha256: &str,
    retrieved_at_utc: &str,
) -> Value {
    let mut units = Vec::new();
    for col in &meta.columns {
        if let Some(u) = col.unit.as_deref().filter(|s| !s.is_empty()) {
            if !units
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(u))
            {
                units.push(u.to_owned());
            }
        }
    }
    json!({
        "schema_version": "eostage.owid_sidecar.v1",
        "slug": meta.slug,
        "title": meta.title,
        "subtitle": meta.subtitle,
        "source_url": meta.csv_url,
        "metadata_url": meta.metadata_url,
        "landing_url": meta.landing_url,
        "sha256": csv_sha256,
        "citation": meta.citation,
        "license": meta.license,
        "units": units,
        "columns": meta.columns,
        "retrieved_at_utc": retrieved_at_utc,
    })
}

pub fn search_owid(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<(Vec<OpenScienceDatasetHit>, Option<u64>), OpenScienceError> {
    let outcome = search_owid_outcome(request, config)?;
    Ok((outcome.hits, outcome.total_available))
}

pub(crate) fn search_owid_outcome(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<SourceSearchOutcome, OpenScienceError> {
    let validated_base =
        validate_api_base_url(&config.owid_base_url, config.allow_loopback_base_urls)?;

    if request.bbox.is_some()
        || !request.aoi_polygons.is_empty()
        || request.year_from.is_some()
        || request.year_to.is_some()
    {
        return Ok(SourceSearchOutcome {
            hits: Vec::new(),
            total_available: Some(0),
            warning: Some(
                "source 'owid' skipped: OWID Grapher search does not support spatial bbox/AOI or publication year filters"
                    .to_owned(),
            ),
        });
    }

    if let Some(license_filter) = &request.license {
        let filter_lc = license_filter.to_ascii_lowercase();
        if !"cc-by-4.0".contains(&filter_lc) {
            return Ok(SourceSearchOutcome {
                hits: Vec::new(),
                total_available: Some(0),
                warning: Some(
                    "source 'owid' skipped: license filter does not match OWID CC-BY-4.0"
                        .to_owned(),
                ),
            });
        }
    }

    if !request.resource_formats.is_empty()
        && !request
            .resource_formats
            .iter()
            .any(|fmt| fmt.eq_ignore_ascii_case("CSV"))
    {
        return Ok(SourceSearchOutcome {
            hits: Vec::new(),
            total_available: Some(0),
            warning: None,
        });
    }

    if request.query.is_empty() {
        return fallback_featured_outcome(
            request,
            config,
            Some("source 'owid' returned curated featured indicators for empty query".to_owned()),
        );
    }

    let mut search_url = validate_api_base_url(
        &config.owid_search_base_url,
        config.allow_loopback_base_urls,
    )?;
    {
        let mut pairs = search_url.query_pairs_mut();
        pairs.append_pair("q", &request.query);
        pairs.append_pair("type", "charts");
        pairs.append_pair("hitsPerPage", &request.page_size.to_string());
        pairs.append_pair("page", &request.page.saturating_sub(1).to_string());
    }

    match super::fetch_pinned_bounded_bytes(
        &search_url,
        &[],
        MAX_OWID_METADATA_BYTES,
        "application/json",
        "OWID",
        config,
    ) {
        Ok(bytes) => {
            let payload: OwidSearchPayload = match serde_json::from_slice(&bytes) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return fallback_featured_outcome(
                        request,
                        config,
                        Some(format!(
                            "source 'owid' live search payload unreadable ({err}); using curated featured index"
                        )),
                    );
                }
            };
            let base = validated_base.as_str().trim_end_matches('/');
            let raw_result_count = payload.results.len();
            let mut seen_slugs: HashSet<String> = HashSet::new();
            let mut hits = Vec::new();
            for item in payload.results {
                let is_plain_chart = item
                    .kind
                    .as_deref()
                    .is_none_or(|k| k.eq_ignore_ascii_case("chart"));
                let has_no_query_params = item
                    .query_params
                    .as_deref()
                    .is_none_or(|qp| qp.trim().is_empty());
                let is_not_explorer_url = item
                    .url
                    .as_deref()
                    .is_none_or(|u| !u.contains("/explorers/"));
                if !(is_plain_chart && has_no_query_params && is_not_explorer_url) {
                    continue;
                }

                let Some(raw_slug) = item.slug.as_deref() else {
                    continue;
                };
                let Ok(slug) = validate_owid_slug(raw_slug) else {
                    continue;
                };
                if !seen_slugs.insert(slug.clone()) {
                    continue;
                }
                let csv_url = format!(
                    "{base}/grapher/{slug}.csv?v=1&csvType=full&useColumnShortNames=true"
                );
                let metadata_url = format!("{base}/grapher/{slug}.metadata.json");
                let landing_url = format!("{base}/grapher/{slug}");
                let files = vec![
                    OpenScienceFileAsset {
                        name: format!("{slug}.csv"),
                        download_url: csv_url,
                        size_bytes: None,
                        checksum: None,
                        media_type: Some("text/csv".to_owned()),
                    },
                    OpenScienceFileAsset {
                        name: format!("{slug}.metadata.json"),
                        download_url: metadata_url,
                        size_bytes: None,
                        checksum: None,
                        media_type: Some("application/json".to_owned()),
                    },
                ];
                let mut keywords = vec!["owid".to_owned(), "csv".to_owned()];
                if let Some(kind) = item
                    .kind
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    keywords.push(kind.to_owned());
                }
                hits.push(OpenScienceDatasetHit {
                    id: format!("owid:{slug}"),
                    doi: None,
                    title: item
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&slug)
                        .to_owned(),
                    description: normalize_opt_string(item.subtitle),
                    authors: vec!["Our World in Data".to_owned()],
                    publisher: Some("Our World in Data (OWID)".to_owned()),
                    publication_year: None,
                    license: Some("CC-BY-4.0".to_owned()),
                    source: OpenScienceSource::Owid,
                    landing_url: Some(landing_url),
                    bbox: None,
                    keywords,
                    vertical_datum: None,
                    file_count: Some(files.len()),
                    total_size_bytes: None,
                    files_loaded: true,
                    files,
                    portal_id: Some("owid".to_owned()),
                    footprint_geojson: None,
                    citation_text: normalize_opt_string(item.source),
                    units: None,
                    overlap_ratio: None,
                });
            }
            if raw_result_count > 0 && hits.is_empty() {
                return fallback_featured_outcome(
                    request,
                    config,
                    Some(
                        "source 'owid' live search returned only explorer or parameterized views; serving curated featured index fallback"
                            .to_owned(),
                    ),
                );
            }
            let filtered_any = hits.len() < raw_result_count;
            let total = if filtered_any {
                hits.len() as u64
            } else {
                payload.nb_hits.unwrap_or(hits.len() as u64)
            };
            super::rank_hits(&mut hits, request);
            hits.truncate(request.page_size as usize);
            Ok(SourceSearchOutcome {
                hits,
                total_available: Some(total),
                warning: None,
            })
        }
        Err(OpenScienceError::InvalidUrl(msg)) => Err(OpenScienceError::InvalidUrl(msg)),
        Err(err) => fallback_featured_outcome(
            request,
            config,
            Some(format!(
                "source 'owid' live search unavailable ({err}); serving curated featured index fallback"
            )),
        ),
    }
}

fn fallback_featured_outcome(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
    warning: Option<String>,
) -> Result<SourceSearchOutcome, OpenScienceError> {
    let validated_base =
        validate_api_base_url(&config.owid_base_url, config.allow_loopback_base_urls)?;
    let entries = embedded_owid_featured()?;
    let tokens: Vec<String> = request
        .query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let base = validated_base.as_str().trim_end_matches('/');

    let mut scored: Vec<(u32, OpenScienceDatasetHit)> = Vec::new();
    for entry in entries {
        let score = if tokens.is_empty() {
            1
        } else {
            let title_lc = entry.title.to_ascii_lowercase();
            let slug_lc = entry.slug.to_ascii_lowercase();
            let sub_lc = entry
                .subtitle
                .as_deref()
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            let cat_lc = entry
                .category
                .as_deref()
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            let kw_lc: Vec<String> = entry
                .keywords
                .iter()
                .map(|k| k.to_ascii_lowercase())
                .collect();

            let mut s: u32 = 0;
            for tok in &tokens {
                if slug_lc.contains(tok.as_str()) {
                    s += 10;
                }
                if title_lc.contains(tok.as_str()) {
                    s += 8;
                }
                if kw_lc.iter().any(|k| k.contains(tok.as_str())) {
                    s += 6;
                }
                if cat_lc.contains(tok.as_str()) || sub_lc.contains(tok.as_str()) {
                    s += 3;
                }
            }
            s
        };
        if score == 0 {
            continue;
        }
        let slug = &entry.slug;
        let csv_url =
            format!("{base}/grapher/{slug}.csv?v=1&csvType=full&useColumnShortNames=true");
        let metadata_url = format!("{base}/grapher/{slug}.metadata.json");
        let landing_url = format!("{base}/grapher/{slug}");
        let files = vec![
            OpenScienceFileAsset {
                name: format!("{slug}.csv"),
                download_url: csv_url,
                size_bytes: None,
                checksum: None,
                media_type: Some("text/csv".to_owned()),
            },
            OpenScienceFileAsset {
                name: format!("{slug}.metadata.json"),
                download_url: metadata_url,
                size_bytes: None,
                checksum: None,
                media_type: Some("application/json".to_owned()),
            },
        ];
        scored.push((
            score,
            OpenScienceDatasetHit {
                id: format!("owid:{slug}"),
                doi: None,
                title: entry.title,
                description: entry.subtitle,
                authors: vec!["Our World in Data".to_owned()],
                publisher: Some("Our World in Data (OWID)".to_owned()),
                publication_year: None,
                license: Some("CC-BY-4.0".to_owned()),
                source: OpenScienceSource::Owid,
                landing_url: Some(landing_url),
                bbox: None,
                keywords: entry.keywords,
                vertical_datum: None,
                file_count: Some(files.len()),
                total_size_bytes: None,
                files_loaded: true,
                files,
                portal_id: Some("owid".to_owned()),
                footprint_geojson: None,
                citation_text: Some(format!("Our World in Data ({slug})")),
                units: (!entry.units.is_empty()).then_some(entry.units),
                overlap_ratio: None,
            },
        ));
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    let total = scored.len() as u64;
    let start =
        ((request.page.saturating_sub(1)) as usize).saturating_mul(request.page_size as usize);
    let hits: Vec<OpenScienceDatasetHit> = scored
        .into_iter()
        .skip(start)
        .take(request.page_size as usize)
        .map(|(_, hit)| hit)
        .collect();

    Ok(SourceSearchOutcome {
        hits,
        total_available: Some(total),
        warning,
    })
}

fn normalize_opt_string(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwidRawMetadata {
    #[serde(default)]
    chart: OwidRawChart,
    #[serde(default)]
    columns: BTreeMap<String, OwidRawColumn>,
    #[serde(default)]
    date_downloaded: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwidRawChart {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    subtitle: Option<String>,
    #[serde(default)]
    citation: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    original_chart_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwidRawColumn {
    #[serde(default)]
    title_short: Option<String>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    short_unit: Option<String>,
    #[serde(default)]
    timespan: Option<String>,
    #[serde(default)]
    citation_short: Option<String>,
    #[serde(default)]
    citation_long: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwidSearchPayload {
    #[serde(default)]
    results: Vec<OwidSearchItem>,
    #[serde(default)]
    nb_hits: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct OwidSearchItem {
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    subtitle: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default, rename = "queryParams")]
    query_params: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::network_proxy::loopback::serve_once;
    use crate::open_science::models::OpenScienceSearchRequest;
    use crate::open_science::tests::http_json_response;

    #[test]
    fn owid_slug_validation_rejects_traversal_and_query_injection() {
        assert_eq!(
            validate_owid_slug("sea-level-rise").expect("valid slug"),
            "sea-level-rise"
        );
        assert_eq!(
            validate_owid_slug("annual-co2-emissions-per-country").expect("valid slug"),
            "annual-co2-emissions-per-country"
        );

        let too_long = "a".repeat(129);
        for bad in [
            "",
            "../etc/passwd",
            "foo/bar",
            "foo?bar=1",
            "foo#frag",
            "foo%20bar",
            "Sea-Level",
            "-leading-dash",
            "has space",
            "has_underscore",
            too_long.as_str(),
        ] {
            let err = validate_owid_slug(bad).expect_err(&format!("must reject '{bad}'"));
            assert!(err.to_string().contains("invalid_slug"));
        }
    }

    #[test]
    fn owid_featured_registry_json_valid() {
        let entries = embedded_owid_featured().expect("featured OWID registry must parse");
        assert!(entries.len() >= 5);
        assert!(entries.iter().any(|e| e.slug == "population"));
        assert!(entries.iter().any(|e| e.slug == "sea-level-rise"));
        for entry in &entries {
            assert!(validate_owid_slug(&entry.slug).is_ok());
            assert!(!entry.title.trim().is_empty());
        }
    }

    #[test]
    fn owid_metadata_extracts_units_citation_and_columns() {
        let body = serde_json::json!({
            "chart": {
                "title": "Sea level rise",
                "subtitle": "Global mean sea level change in millimeters.",
                "citation": "NOAA Climate.gov (2022) - processed by Our World in Data",
                "originalChartUrl": "https://ourworldindata.org/grapher/sea-level-rise"
            },
            "columns": {
                "church_white_gmsl": {
                    "titleShort": "Global sea level (Church & White)",
                    "unit": "millimeters",
                    "shortUnit": "mm",
                    "timespan": "1880-2013",
                    "citationShort": "NOAA Climate.gov (2022)",
                    "citationLong": "NOAA Climate.gov (2022) long citation"
                },
                "uhslc_gmsl": {
                    "titleShort": "Global sea level (UHSLC)",
                    "unit": "millimeters",
                    "shortUnit": "mm",
                    "timespan": "1993-2023",
                    "citationShort": "UHSLC (2023)"
                }
            },
            "dateDownloaded": "2026-12-30"
        })
        .to_string();

        let resp = Box::leak(http_json_response(&body).into_boxed_str());
        let (addr, handle) = serve_once(resp);
        let config = OpenScienceClientConfig {
            owid_base_url: format!("http://{addr}"),
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ..Default::default()
        };

        let meta = owid_inspect_chart("sea-level-rise", &config).expect("owid inspect");
        handle.join().expect("server");

        assert_eq!(meta.slug, "sea-level-rise");
        assert_eq!(meta.title, "Sea level rise");
        assert_eq!(meta.columns.len(), 2);
        assert!(meta.citation.contains("NOAA Climate.gov"));
        assert!(meta.csv_url.contains("/grapher/sea-level-rise.csv"));

        let hit = owid_metadata_to_hit(&meta);
        assert_eq!(hit.source, OpenScienceSource::Owid);
        assert_eq!(hit.units, Some(vec!["millimeters".to_owned()]));
        assert_eq!(hit.files.len(), 2);
        assert_eq!(hit.files[0].name, "sea-level-rise.csv");
        assert_eq!(hit.files[1].name, "sea-level-rise.metadata.json");

        let sidecar = owid_sidecar_json(&meta, "deadbeef", "2026-12-30T00:00:00Z");
        assert_eq!(sidecar["slug"], "sea-level-rise");
        assert_eq!(sidecar["sha256"], "deadbeef");
        assert_eq!(sidecar["units"][0], "millimeters");
    }

    #[test]
    fn owid_search_fallback_to_featured_index_on_upstream_503() {
        let err_resp: &'static str =
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 18\r\nConnection: close\r\n\r\n<html>error</html>";
        let (addr, handle) = serve_once(err_resp);
        let config = OpenScienceClientConfig {
            owid_search_base_url: format!("http://{addr}/api/search"),
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ..Default::default()
        };

        let req = OpenScienceSearchRequest {
            query: "freshwater groundwater".to_owned(),
            sources: Some(vec![OpenScienceSource::Owid]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let outcome = search_owid_outcome(&req, &config).expect("fallback must succeed");
        handle.join().expect("server");

        assert!(
            outcome
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("fallback")),
            "expected fallback warning, got {:?}",
            outcome.warning
        );
        assert!(
            !outcome.hits.is_empty(),
            "featured index should match freshwater/groundwater indicators"
        );
        assert!(outcome
            .hits
            .iter()
            .any(|h| h.id.contains("freshwater-withdrawals")));
        // Must never leak raw HTML body from 503 response
        assert!(!outcome.warning.unwrap_or_default().contains("<html>"));
    }

    #[test]
    fn owid_metadata_rejects_over_4mib_payload() {
        let oversize = MAX_OWID_METADATA_BYTES + 512;
        let resp = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {oversize}\r\nConnection: close\r\n\r\n{{}}"
            )
            .into_boxed_str(),
        );
        let (addr, handle) = serve_once(resp);
        let config = OpenScienceClientConfig {
            owid_base_url: format!("http://{addr}"),
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ..Default::default()
        };

        let err = owid_inspect_chart("population", &config).expect_err("must reject >4 MiB");
        handle.join().expect("server");
        assert!(matches!(err, OpenScienceError::Parse(_)));
        assert!(err.to_string().contains("payload_too_large"));
    }

    #[test]
    fn owid_live_search_filters_explorer_multidim_and_deduplicates_slugs() {
        let mixed_body = serde_json::json!({
            "nbHits": 5,
            "results": [
                {
                    "slug": "annual-freshwater-withdrawals",
                    "title": "Annual freshwater withdrawals",
                    "type": "chart",
                    "url": "https://ourworldindata.org/grapher/annual-freshwater-withdrawals"
                },
                {
                    "slug": "annual-freshwater-withdrawals",
                    "title": "Annual freshwater withdrawals (duplicate)",
                    "type": "chart",
                    "url": "https://ourworldindata.org/grapher/annual-freshwater-withdrawals"
                },
                {
                    "slug": "water-explorer",
                    "title": "Water Explorer View",
                    "type": "explorerView",
                    "queryParams": "?Metric=Withdrawals",
                    "url": "https://ourworldindata.org/explorers/water-explorer?Metric=Withdrawals"
                },
                {
                    "slug": "freshwater-multidim",
                    "title": "Freshwater Multi-Dim Filtered",
                    "type": "multiDimView",
                    "queryParams": "?sector=agriculture",
                    "url": "https://ourworldindata.org/grapher/freshwater-multidim?sector=agriculture"
                },
                {
                    "slug": "parameterized-chart",
                    "title": "Chart with queryParams",
                    "type": "chart",
                    "queryParams": "?tab=map",
                    "url": "https://ourworldindata.org/grapher/parameterized-chart?tab=map"
                }
            ]
        })
        .to_string();

        let resp = Box::leak(http_json_response(&mixed_body).into_boxed_str());
        let (addr, handle) = serve_once(resp);
        let config = OpenScienceClientConfig {
            owid_search_base_url: format!("http://{addr}/api/search"),
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            ..Default::default()
        };
        let req = OpenScienceSearchRequest {
            query: "freshwater".to_owned(),
            sources: Some(vec![OpenScienceSource::Owid]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let outcome = search_owid_outcome(&req, &config).expect("mixed search ok");
        handle.join().expect("server");
        assert_eq!(outcome.hits.len(), 1);
        assert_eq!(outcome.hits[0].id, "owid:annual-freshwater-withdrawals");
        assert_eq!(outcome.total_available, Some(1));
        assert!(outcome.warning.is_none());

        // Non-empty upstream response containing ONLY explorer/multi-dim views falls back cleanly
        let explorer_only_body = serde_json::json!({
            "nbHits": 2,
            "results": [
                {
                    "slug": "water-explorer",
                    "title": "Water Explorer",
                    "type": "explorerView",
                    "url": "https://ourworldindata.org/explorers/water-explorer"
                },
                {
                    "slug": "freshwater-multidim",
                    "title": "Freshwater Multi-Dim",
                    "type": "multiDimView",
                    "queryParams": "?sector=agriculture",
                    "url": "https://ourworldindata.org/grapher/freshwater-multidim?sector=agriculture"
                }
            ]
        })
        .to_string();
        let resp2 = Box::leak(http_json_response(&explorer_only_body).into_boxed_str());
        let (addr2, handle2) = serve_once(resp2);
        let config2 = OpenScienceClientConfig {
            owid_search_base_url: format!("http://{addr2}/api/search"),
            ..config
        };

        let fallback_outcome =
            search_owid_outcome(&req, &config2).expect("explorer-only should fallback");
        handle2.join().expect("server2");
        assert!(fallback_outcome
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("explorer or parameterized views")));
        assert!(!fallback_outcome.hits.is_empty());
        assert!(fallback_outcome
            .hits
            .iter()
            .any(|h| h.id.contains("freshwater")));
    }

    #[test]
    fn owid_search_skips_spatial_year_and_non_matching_license_filters() {
        let config = OpenScienceClientConfig::default();

        // Spatial bbox skips cleanly with warning and zero network calls
        let bbox_req = OpenScienceSearchRequest {
            query: "population".to_owned(),
            sources: Some(vec![OpenScienceSource::Owid]),
            bbox: Some([-122.5, 37.5, -122.0, 38.0]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let bbox_out = search_owid_outcome(&bbox_req, &config).expect("bbox skip");
        assert!(bbox_out.hits.is_empty());
        assert_eq!(bbox_out.total_available, Some(0));
        assert!(bbox_out
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("skipped")));

        // Year filter skips cleanly with warning
        let year_req = OpenScienceSearchRequest {
            year_from: Some(2024),
            sources: Some(vec![OpenScienceSource::Owid]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let year_out = search_owid_outcome(&year_req, &config).expect("year skip");
        assert!(year_out.hits.is_empty());
        assert_eq!(year_out.total_available, Some(0));
        assert!(year_out
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("skipped")));

        // Non-CC-BY license filter skips cleanly with warning
        let lic_req = OpenScienceSearchRequest {
            query: "population".to_owned(),
            license: Some("MIT".to_owned()),
            sources: Some(vec![OpenScienceSource::Owid]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let lic_out = search_owid_outcome(&lic_req, &config).expect("license skip");
        assert!(lic_out.hits.is_empty());
        assert_eq!(lic_out.total_available, Some(0));
        assert!(lic_out
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("license")));
    }

    #[test]
    fn owid_inspect_and_search_validate_original_chart_url_and_base_url() {
        for bad_original in [
            "https://127.0.0.1/secret",
            "https://169.254.169.254/latest/meta-data",
            "https://user:token@ourworldindata.org/grapher/population",
            "http://ourworldindata.org/grapher/population",
        ] {
            let body = serde_json::json!({
                "chart": {
                    "title": "Population",
                    "citation": "OWID",
                    "originalChartUrl": bad_original
                },
                "columns": {},
                "dateDownloaded": "2026-12-30"
            })
            .to_string();
            let resp = Box::leak(http_json_response(&body).into_boxed_str());
            let (addr, handle) = serve_once(resp);
            let config = OpenScienceClientConfig {
                owid_base_url: format!("http://{addr}"),
                allow_loopback_base_urls: true,
                proxy_policy: insar_core::ProxyPolicy::Direct,
                per_source_timeout: Duration::from_secs(5),
                ..Default::default()
            };
            let meta = owid_inspect_chart("population", &config).expect("inspect ok");
            handle.join().expect("server");
            assert_eq!(
                meta.landing_url,
                format!("http://{addr}/grapher/population"),
                "unsafe originalChartUrl '{bad_original}' must be discarded"
            );
        }

        // Invalid owid_base_url fails closed in inspect, search, and empty-query fallback
        let bad_base_cfg = OpenScienceClientConfig {
            owid_base_url: "https://10.0.0.5".to_owned(),
            allow_loopback_base_urls: false,
            ..Default::default()
        };
        assert!(matches!(
            owid_inspect_chart("population", &bad_base_cfg),
            Err(OpenScienceError::InvalidUrl(_))
        ));
        let empty_req = OpenScienceSearchRequest {
            portal_ids: Some(vec!["owid".to_owned()]),
            sources: Some(vec![OpenScienceSource::Owid]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        assert!(matches!(
            search_owid_outcome(&empty_req, &bad_base_cfg),
            Err(OpenScienceError::InvalidUrl(_))
        ));
    }
}
