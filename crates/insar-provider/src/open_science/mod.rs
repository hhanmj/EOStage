pub mod datacite;
pub mod models;
pub mod repo_files;
pub mod stac_index;

use std::collections::HashMap;
use std::time::Instant;

pub use datacite::search_datacite;
pub use models::{
    NormalizedSearchRequest, OpenScienceClientConfig, OpenScienceDatasetHit, OpenScienceError,
    OpenScienceFileAsset, OpenScienceFilesRequest, OpenScienceFilesResponse,
    OpenScienceSearchRequest, OpenScienceSearchResponse, OpenScienceSource,
    OpenScienceSourceStatus,
};
pub use repo_files::{
    normalize_doi, resolve_repo_target, resolve_repository_files, route_doi_to_source,
    validate_public_https_url, ResolvedRepoTarget,
};
pub use stac_index::{clear_stac_index_cache, search_stac_index};

pub fn search_open_science(
    request: &OpenScienceSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<OpenScienceSearchResponse, OpenScienceError> {
    let normalized = request.normalized()?;

    let per_source_results: Vec<(
        OpenScienceSourceStatus,
        Vec<OpenScienceDatasetHit>,
        Option<String>,
    )> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(normalized.sources.len());
        for &source in &normalized.sources {
            let req_ref = &normalized;
            handles.push(scope.spawn(move || query_single_source(source, req_ref, config)));
        }

        let mut results = Vec::with_capacity(handles.len());
        for (idx, handle) in handles.into_iter().enumerate() {
            let source = normalized.sources[idx];
            match handle.join() {
                Ok(entry) => results.push(entry),
                Err(_) => {
                    let msg = format!("{} worker panicked", source.as_str());
                    results.push((
                        OpenScienceSourceStatus {
                            source,
                            ok: false,
                            hit_count: 0,
                            total_available: None,
                            elapsed_ms: 0,
                            error: Some(msg.clone()),
                        },
                        Vec::new(),
                        Some(msg),
                    ));
                }
            }
        }
        results
    });

    let mut per_source_status = Vec::with_capacity(per_source_results.len());
    let mut warnings = Vec::new();
    let mut combined_hits = Vec::new();
    let mut reported_total: u64 = 0;

    for (status, hits, warning) in per_source_results {
        if status.ok {
            reported_total =
                reported_total.saturating_add(status.total_available.unwrap_or(hits.len() as u64));
        }
        if let Some(warn) = warning {
            warnings.push(warn);
        }
        per_source_status.push(status);
        combined_hits.extend(hits);
    }

    let (mut deduped_hits, merged_duplicates) = deduplicate_hits(combined_hits);
    rank_hits(&mut deduped_hits, &normalized);
    deduped_hits.truncate(normalized.page_size as usize);

    let adjusted_total = reported_total.saturating_sub(merged_duplicates as u64);
    let total = if adjusted_total == 0 {
        deduped_hits.len() as u64
    } else {
        adjusted_total.max(deduped_hits.len() as u64)
    };

    Ok(OpenScienceSearchResponse {
        hits: deduped_hits,
        total,
        per_source_status,
        warnings,
    })
}

pub fn resolve_open_science_files(
    request: &OpenScienceFilesRequest,
    config: &OpenScienceClientConfig,
) -> Result<OpenScienceFilesResponse, OpenScienceError> {
    resolve_repository_files(request, config)
}

fn query_single_source(
    source: OpenScienceSource,
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> (
    OpenScienceSourceStatus,
    Vec<OpenScienceDatasetHit>,
    Option<String>,
) {
    if source == OpenScienceSource::Figshare && request.query.is_empty() {
        return (
            OpenScienceSourceStatus {
                source,
                ok: true,
                hit_count: 0,
                total_available: Some(0),
                elapsed_ms: 0,
                error: None,
            },
            Vec::new(),
            Some(
                "source 'figshare' skipped: text query is required for Figshare search".to_owned(),
            ),
        );
    }
    if source == OpenScienceSource::StacIndex
        && (request.query.is_empty()
            || request.bbox.is_some()
            || request.year_from.is_some()
            || request.year_to.is_some()
            || request.license.is_some())
    {
        return (
            OpenScienceSourceStatus {
                source,
                ok: true,
                hit_count: 0,
                total_available: Some(0),
                elapsed_ms: 0,
                error: None,
            },
            Vec::new(),
            Some(
                "source 'stac_index' skipped: STAC Index does not support bbox, year, or license filters"
                    .to_owned(),
            ),
        );
    }

    let started = Instant::now();
    let outcome = match source {
        OpenScienceSource::DataCite => search_datacite(request, config),
        OpenScienceSource::Zenodo => repo_files::search_zenodo_records(request, config),
        OpenScienceSource::Figshare => repo_files::search_figshare_articles(request, config),
        OpenScienceSource::StacIndex => search_stac_index(request, config),
    };
    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;

    match outcome {
        Ok((hits, total_available)) => (
            OpenScienceSourceStatus {
                source,
                ok: true,
                hit_count: hits.len(),
                total_available,
                elapsed_ms,
                error: None,
            },
            hits,
            None,
        ),
        Err(err) => {
            let err_text = err.to_string();
            let warning = format!("source '{}' unavailable: {err_text}", source.as_str());
            (
                OpenScienceSourceStatus {
                    source,
                    ok: false,
                    hit_count: 0,
                    total_available: None,
                    elapsed_ms,
                    error: Some(err_text),
                },
                Vec::new(),
                Some(warning),
            )
        }
    }
}

fn deduplicate_hits(hits: Vec<OpenScienceDatasetHit>) -> (Vec<OpenScienceDatasetHit>, usize) {
    let mut out: Vec<OpenScienceDatasetHit> = Vec::with_capacity(hits.len());
    let mut doi_index: HashMap<String, usize> = HashMap::new();
    let mut merged_duplicates = 0usize;

    for hit in hits {
        if let Some(raw_doi) = hit.doi.as_deref() {
            let key = normalize_doi(raw_doi);
            if !key.is_empty() {
                if let Some(&existing_idx) = doi_index.get(&key) {
                    merge_hit(&mut out[existing_idx], hit);
                    merged_duplicates += 1;
                    continue;
                }
                doi_index.insert(key, out.len());
            }
        }
        out.push(hit);
    }

    (out, merged_duplicates)
}

fn rank_hits(hits: &mut [OpenScienceDatasetHit], request: &NormalizedSearchRequest) {
    let query_lc = request.query.to_ascii_lowercase();
    let tokens: Vec<String> = query_lc
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    hits.sort_by(|a, b| {
        let score_a = hit_rank_score(a, &query_lc, &tokens);
        let score_b = hit_rank_score(b, &query_lc, &tokens);
        score_b
            .cmp(&score_a)
            .then_with(|| {
                b.publication_year
                    .unwrap_or(0)
                    .cmp(&a.publication_year.unwrap_or(0))
            })
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn hit_rank_score(hit: &OpenScienceDatasetHit, query_lc: &str, tokens: &[String]) -> u32 {
    let mut score: u32 = 0;
    if !query_lc.is_empty() {
        let title_lc = hit.title.to_ascii_lowercase();
        if title_lc == query_lc {
            score += 40;
        } else if title_lc.contains(query_lc) {
            score += 25;
        }
        let desc_lc = hit
            .description
            .as_deref()
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let keywords_lc: Vec<String> = hit
            .keywords
            .iter()
            .map(|k| k.to_ascii_lowercase())
            .collect();
        for token in tokens {
            if title_lc.contains(token.as_str()) {
                score += 8;
            }
            if keywords_lc.iter().any(|k| k.contains(token.as_str())) {
                score += 5;
            }
            if desc_lc.contains(token.as_str()) {
                score += 2;
            }
        }
    }
    if hit.files_loaded {
        score += 10;
    }
    if hit.bbox.is_some() {
        score += 8;
    }
    if hit.doi.is_some() {
        score += 5;
    }
    if hit.license.is_some() {
        score += 3;
    }
    if hit.description.is_some() {
        score += 2;
    }
    score
}

fn merge_hit(target: &mut OpenScienceDatasetHit, incoming: OpenScienceDatasetHit) {
    if target.description.is_none() && incoming.description.is_some() {
        target.description = incoming.description;
    }
    if target.authors.is_empty() && !incoming.authors.is_empty() {
        target.authors = incoming.authors;
    }
    if target.publisher.is_none() && incoming.publisher.is_some() {
        target.publisher = incoming.publisher;
    }
    if target.publication_year.is_none() && incoming.publication_year.is_some() {
        target.publication_year = incoming.publication_year;
    }
    if target.license.is_none() && incoming.license.is_some() {
        target.license = incoming.license;
    }
    if target.landing_url.is_none() && incoming.landing_url.is_some() {
        target.landing_url = incoming.landing_url;
    }
    if target.bbox.is_none() && incoming.bbox.is_some() {
        target.bbox = incoming.bbox;
    }
    if target.vertical_datum.is_none() && incoming.vertical_datum.is_some() {
        target.vertical_datum = incoming.vertical_datum;
    }
    for kw in incoming.keywords {
        if !target
            .keywords
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&kw))
        {
            target.keywords.push(kw);
        }
    }
    if !target.files_loaded && incoming.files_loaded {
        target.files_loaded = true;
        target.files = incoming.files;
        target.file_count = incoming.file_count;
        target.total_size_bytes = incoming.total_size_bytes;
    } else {
        if target.file_count.is_none() && incoming.file_count.is_some() {
            target.file_count = incoming.file_count;
        }
        if target.total_size_bytes.is_none() && incoming.total_size_bytes.is_some() {
            target.total_size_bytes = incoming.total_size_bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::network_proxy::loopback::serve_once;

    #[test]
    fn federated_search_handles_partial_failure_and_deduplicates_dois() {
        let datacite_body = r#"{
            "data": [
                {
                    "id": "10.5281/zenodo.555555",
                    "attributes": {
                        "doi": "10.5281/zenodo.555555",
                        "titles": [{"title": "Global Fault Slip Catalog"}],
                        "publicationYear": 2025,
                        "geoLocations": [
                            {
                                "geoLocationBox": {
                                    "westBoundLongitude": -120.0,
                                    "southBoundLatitude": 34.0,
                                    "eastBoundLongitude": -117.0,
                                    "northBoundLatitude": 36.5
                                }
                            }
                        ]
                    }
                }
            ],
            "meta": {"total": 1}
        }"#;
        let datacite_resp = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                datacite_body.len(),
                datacite_body
            )
            .into_boxed_str(),
        );
        let (dc_addr, dc_handle) = serve_once(datacite_resp);

        let good_file_url = format!(
            "{}://{}/api/records/555555/files/faults.geojson/content",
            "https", "zenodo.org"
        );
        let zenodo_body = format!(
            r#"{{
            "hits": {{
                "total": 1,
                "hits": [
                    {{
                        "id": 555555,
                        "doi": "10.5281/ZENODO.555555",
                        "metadata": {{
                            "title": "Global Fault Slip Catalog",
                            "description": "High-resolution slip dataset",
                            "publication_date": "2025-03-01",
                            "keywords": ["InSAR", "Faults"]
                        }},
                        "files": [
                            {{
                                "key": "faults.geojson",
                                "size": 4096,
                                "checksum": "md5:1234",
                                "links": {{"content": "{good_file_url}"}}
                            }}
                        ]
                    }}
                ]
            }}
        }}"#
        );
        let zenodo_resp = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                zenodo_body.len(),
                zenodo_body
            )
            .into_boxed_str(),
        );
        let (zn_addr, zn_handle) = serve_once(zenodo_resp);

        let stac_err_resp: &'static str =
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (stac_addr, stac_handle) = serve_once(stac_err_resp);

        let config = OpenScienceClientConfig {
            datacite_base_url: format!("http://{dc_addr}"),
            zenodo_base_url: format!("http://{zn_addr}"),
            stac_index_base_url: format!("http://{stac_addr}"),
            per_source_timeout: Duration::from_secs(5),
            stac_cache_ttl: Duration::ZERO,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let request = OpenScienceSearchRequest {
            query: "fault slip".to_owned(),
            sources: Some(vec![
                OpenScienceSource::DataCite,
                OpenScienceSource::Zenodo,
                OpenScienceSource::StacIndex,
            ]),
            ..Default::default()
        };

        let response = search_open_science(&request, &config).expect("federated search");

        dc_handle.join().expect("datacite server");
        zn_handle.join().expect("zenodo server");
        stac_handle.join().expect("stac server");

        assert_eq!(response.per_source_status.len(), 3);
        assert!(response.per_source_status[0].ok);
        assert!(response.per_source_status[1].ok);
        assert!(!response.per_source_status[2].ok);
        assert_eq!(response.warnings.len(), 1);
        assert!(response.warnings[0].contains("stac_index"));

        // Overlapping Zenodo DOI should merge DataCite bbox + Zenodo files/description into 1 hit.
        assert_eq!(response.hits.len(), 1);
        assert_eq!(response.total, 1);
        let merged = &response.hits[0];
        assert_eq!(merged.bbox, Some([-120.0, 34.0, -117.0, 36.5]));
        assert!(merged.files_loaded);
        assert_eq!(merged.files.len(), 1);
        assert_eq!(merged.files[0].name, "faults.geojson");
        assert_eq!(
            merged.description.as_deref(),
            Some("High-resolution slip dataset")
        );
    }

    #[test]
    fn federated_search_ranks_hits_caps_page_size_and_skips_empty_query_figshare() {
        let datacite_body = r#"{
            "data": [
                {
                    "id": "10.1594/pangaea.100001",
                    "attributes": {
                        "doi": "10.1594/pangaea.100001",
                        "titles": [{"title": "Unrelated Background Dataset"}],
                        "publicationYear": 2020
                    }
                },
                {
                    "id": "10.1594/pangaea.100002",
                    "attributes": {
                        "doi": "10.1594/pangaea.100002",
                        "titles": [{"title": "InSAR Velocity Map"}],
                        "publicationYear": 2025,
                        "geoLocations": [
                            {
                                "geoLocationPoint": {
                                    "pointLongitude": -120.0,
                                    "pointLatitude": 36.0
                                }
                            }
                        ]
                    }
                }
            ],
            "meta": {"total": 2}
        }"#;
        let datacite_resp = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                datacite_body.len(),
                datacite_body
            )
            .into_boxed_str(),
        );
        let (dc_addr, dc_handle) = serve_once(datacite_resp);

        let config = OpenScienceClientConfig {
            datacite_base_url: format!("http://{dc_addr}"),
            per_source_timeout: Duration::from_secs(5),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let request = OpenScienceSearchRequest {
            query: "insar velocity".to_owned(),
            sources: Some(vec![OpenScienceSource::DataCite]),
            page_size: Some(1),
            ..Default::default()
        };

        let response = search_open_science(&request, &config).expect("ranked search");
        dc_handle.join().expect("datacite server");
        assert_eq!(response.hits.len(), 1);
        assert_eq!(response.hits[0].title, "InSAR Velocity Map");

        // Empty-query filter-only search skips Figshare cleanly with a warning.
        let filter_req = OpenScienceSearchRequest {
            query: String::new(),
            sources: Some(vec![OpenScienceSource::Figshare]),
            year_from: Some(2024),
            ..Default::default()
        };
        let filter_resp = search_open_science(&filter_req, &config).expect("figshare skip");
        assert!(filter_resp.hits.is_empty());
        assert_eq!(filter_resp.total, 0);
        assert_eq!(filter_resp.per_source_status.len(), 1);
        assert!(filter_resp.per_source_status[0].ok);
        assert_eq!(filter_resp.warnings.len(), 1);
        assert!(filter_resp.warnings[0].contains("figshare"));
    }
}
