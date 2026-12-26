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

pub(crate) const MAX_FEDERATED_WINDOW: usize = models::MAX_PAGE_SIZE as usize;
pub(crate) const MAX_BBOX_SCAN_PAGES: u32 = 3;

pub(crate) struct SourceSearchOutcome {
    pub hits: Vec<OpenScienceDatasetHit>,
    pub total_available: Option<u64>,
    pub warning: Option<String>,
}

pub fn search_open_science(
    request: &OpenScienceSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<OpenScienceSearchResponse, OpenScienceError> {
    let normalized = request.normalized()?;
    let multi_source = normalized.sources.len() > 1;
    let page_size = normalized.page_size as usize;
    let offset = ((normalized.page.saturating_sub(1)) as usize).saturating_mul(page_size);
    let requested_end = (normalized.page as usize).saturating_mul(page_size);
    let federated_window = requested_end.min(MAX_FEDERATED_WINDOW);

    let source_request = if multi_source {
        let mut req = normalized.clone();
        req.page = 1;
        req.page_size = (federated_window as u32).clamp(1, models::MAX_PAGE_SIZE);
        req
    } else {
        normalized.clone()
    };

    let per_source_results: Vec<(
        OpenScienceSourceStatus,
        Vec<OpenScienceDatasetHit>,
        Option<String>,
    )> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(normalized.sources.len());
        for &source in &normalized.sources {
            let req_ref = &source_request;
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

    if multi_source && requested_end > MAX_FEDERATED_WINDOW {
        warnings.push(format!(
            "federated pagination is capped at the top {MAX_FEDERATED_WINDOW} ranked candidates per source"
        ));
    }

    let (mut deduped_hits, merged_duplicates) = deduplicate_hits(combined_hits);
    rank_hits(&mut deduped_hits, &normalized);
    let total_deduped = deduped_hits.len() as u64;

    let paged_hits = if multi_source {
        if offset < deduped_hits.len() {
            let end = offset.saturating_add(page_size).min(deduped_hits.len());
            deduped_hits.drain(offset..end).collect()
        } else {
            Vec::new()
        }
    } else {
        deduped_hits.truncate(page_size);
        deduped_hits
    };

    let adjusted_total = reported_total.saturating_sub(merged_duplicates as u64);
    let total = if adjusted_total == 0 {
        total_deduped
    } else {
        adjusted_total.max(total_deduped)
    };

    Ok(OpenScienceSearchResponse {
        hits: paged_hits,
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
    if source == OpenScienceSource::Figshare
        && (request.query.is_empty() || request.bbox.is_some() || request.license.is_some())
    {
        let reason = if request.query.is_empty() {
            "source 'figshare' skipped: text query is required for Figshare search".to_owned()
        } else {
            "source 'figshare' skipped: Figshare search does not expose bbox or license metadata"
                .to_owned()
        };
        return (
            OpenScienceSourceStatus {
                source,
                ok: true,
                hit_count: 0,
                total_available: None,
                elapsed_ms: 0,
                error: Some(reason.clone()),
            },
            Vec::new(),
            Some(reason),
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
        OpenScienceSource::DataCite => datacite::search_datacite_outcome(request, config),
        OpenScienceSource::Zenodo => repo_files::search_zenodo_records(request, config),
        OpenScienceSource::Figshare => repo_files::search_figshare_articles(request, config),
        OpenScienceSource::StacIndex => {
            search_stac_index(request, config).map(|(hits, total_available)| SourceSearchOutcome {
                hits,
                total_available,
                warning: None,
            })
        }
    };
    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;

    match outcome {
        Ok(outcome) => (
            OpenScienceSourceStatus {
                source,
                ok: true,
                hit_count: outcome.hits.len(),
                total_available: outcome.total_available,
                elapsed_ms,
                error: None,
            },
            outcome.hits,
            outcome.warning,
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

pub(crate) fn rank_hits(hits: &mut [OpenScienceDatasetHit], request: &NormalizedSearchRequest) {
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
pub(crate) mod tests {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::network_proxy::loopback::serve_once;

    pub(crate) fn serve_sequence(responses: Vec<String>) -> (SocketAddr, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback fixture");
        let address = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let handle = thread::spawn(move || {
            let mut captured = Vec::with_capacity(responses.len());
            let deadline = Instant::now() + Duration::from_secs(5);
            for response in responses {
                loop {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false).expect("blocking stream");
                            stream
                                .set_read_timeout(Some(Duration::from_secs(2)))
                                .expect("read timeout");
                            let mut input = [0u8; 4096];
                            let size = stream.read(&mut input).unwrap_or(0);
                            let _ = stream.write_all(response.as_bytes());
                            let request = String::from_utf8_lossy(&input[..size]).into_owned();
                            captured.push(request.lines().next().unwrap_or_default().to_owned());
                            break;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if Instant::now() > deadline {
                                return captured;
                            }
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => return captured,
                    }
                }
            }
            captured
        });
        (address, handle)
    }

    pub(crate) fn http_json_response(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
    }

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
        let datacite_resp = Box::leak(http_json_response(datacite_body).into_boxed_str());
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
        let zenodo_resp = Box::leak(http_json_response(&zenodo_body).into_boxed_str());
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
        let datacite_resp = Box::leak(http_json_response(datacite_body).into_boxed_str());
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
        assert_eq!(filter_resp.per_source_status[0].total_available, None);
        assert_eq!(filter_resp.warnings.len(), 1);
        assert!(filter_resp.warnings[0].contains("figshare"));
    }

    #[test]
    fn federated_pagination_with_two_sources_does_not_skip_hits() {
        let datacite_body = r#"{
            "data": [
                {
                    "id": "10.1594/pangaea.700001",
                    "attributes": {
                        "doi": "10.1594/pangaea.700001",
                        "titles": [{"title": "InSAR Subsidence"}],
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
            "meta": {"total": 1}
        }"#;
        let zenodo_body = r#"{
            "hits": {
                "total": 1,
                "hits": [
                    {
                        "id": 800002,
                        "doi": "10.5281/zenodo.800002",
                        "metadata": {
                            "title": "Regional Subsidence Model",
                            "publication_date": "2024-06-01"
                        }
                    }
                ]
            }
        }"#;

        let dc_resp = http_json_response(datacite_body);
        let zn_resp = http_json_response(zenodo_body);
        let (dc_addr, dc_handle) = serve_sequence(vec![dc_resp.clone(), dc_resp]);
        let (zn_addr, zn_handle) = serve_sequence(vec![zn_resp.clone(), zn_resp]);

        let config = OpenScienceClientConfig {
            datacite_base_url: format!("http://{dc_addr}"),
            zenodo_base_url: format!("http://{zn_addr}"),
            per_source_timeout: Duration::from_secs(5),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let page1 = search_open_science(
            &OpenScienceSearchRequest {
                query: "insar subsidence".to_owned(),
                sources: Some(vec![OpenScienceSource::DataCite, OpenScienceSource::Zenodo]),
                page: Some(1),
                page_size: Some(1),
                ..Default::default()
            },
            &config,
        )
        .expect("page 1");
        assert_eq!(page1.total, 2);
        assert_eq!(page1.hits.len(), 1);
        assert_eq!(page1.hits[0].title, "InSAR Subsidence");

        let page2 = search_open_science(
            &OpenScienceSearchRequest {
                query: "insar subsidence".to_owned(),
                sources: Some(vec![OpenScienceSource::DataCite, OpenScienceSource::Zenodo]),
                page: Some(2),
                page_size: Some(1),
                ..Default::default()
            },
            &config,
        )
        .expect("page 2");
        assert_eq!(page2.total, 2);
        assert_eq!(page2.hits.len(), 1);
        assert_eq!(page2.hits[0].title, "Regional Subsidence Model");

        let dc_reqs = dc_handle.join().expect("datacite server");
        let zn_reqs = zn_handle.join().expect("zenodo server");
        assert_eq!(dc_reqs.len(), 2);
        assert_eq!(zn_reqs.len(), 2);
        assert!(dc_reqs[1].contains("page%5Bnumber%5D=1"));
        assert!(dc_reqs[1].contains("page%5Bsize%5D=2"));
        assert!(zn_reqs[1].contains("page=1"));
        assert!(zn_reqs[1].contains("size=2"));
    }

    #[test]
    fn figshare_search_with_bbox_or_license_skips_with_explicit_warning() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind probe");
        let unused_addr = listener.local_addr().expect("probe addr");
        drop(listener);

        let config = OpenScienceClientConfig {
            figshare_base_url: format!("http://{unused_addr}"),
            per_source_timeout: Duration::from_secs(2),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let bbox_resp = search_open_science(
            &OpenScienceSearchRequest {
                query: "insar".to_owned(),
                sources: Some(vec![OpenScienceSource::Figshare]),
                bbox: Some([-122.0, 34.0, -118.0, 38.0]),
                ..Default::default()
            },
            &config,
        )
        .expect("figshare bbox skip");
        assert!(bbox_resp.hits.is_empty());
        assert_eq!(bbox_resp.per_source_status.len(), 1);
        assert!(bbox_resp.per_source_status[0].ok);
        assert_eq!(bbox_resp.per_source_status[0].total_available, None);
        assert!(bbox_resp.per_source_status[0]
            .error
            .as_deref()
            .is_some_and(|msg| msg.contains("bbox") && msg.contains("license")));
        assert_eq!(bbox_resp.warnings.len(), 1);
        assert!(bbox_resp.warnings[0].contains("figshare"));
        assert!(bbox_resp.warnings[0].contains("bbox"));

        let license_resp = search_open_science(
            &OpenScienceSearchRequest {
                query: "insar".to_owned(),
                sources: Some(vec![OpenScienceSource::Figshare]),
                license: Some("cc-by-4.0".to_owned()),
                ..Default::default()
            },
            &config,
        )
        .expect("figshare license skip");
        assert!(license_resp.hits.is_empty());
        assert_eq!(license_resp.per_source_status.len(), 1);
        assert!(license_resp.per_source_status[0].ok);
        assert_eq!(license_resp.per_source_status[0].total_available, None);
        assert!(license_resp.per_source_status[0]
            .error
            .as_deref()
            .is_some_and(|msg| msg.contains("license")));
        assert_eq!(license_resp.warnings.len(), 1);
        assert!(license_resp.warnings[0].contains("figshare"));
    }
}
