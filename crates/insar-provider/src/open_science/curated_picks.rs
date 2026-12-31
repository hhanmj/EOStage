use std::collections::HashSet;
use std::sync::OnceLock;

use super::models::{
    bboxes_intersect, canonicalize_resource_format, local_aoi_intersects_item, validate_bbox,
    CuratedGeosciencePick, CuratedPicksRegistryFile, NormalizedSearchRequest,
    OpenScienceClientConfig, OpenScienceDatasetHit, OpenScienceError, OpenScienceFileAsset,
    OpenScienceSource,
};
use super::repo_files::{normalize_doi, validate_public_https_url};
use super::SourceSearchOutcome;

const EMBEDDED_CURATED_PICKS_JSON: &str = include_str!("curated_picks.json");
const EXPECTED_SCHEMA_VERSION: &str = "eostage.curated_picks.v1";

static EMBEDDED_PICKS: OnceLock<Result<Vec<CuratedGeosciencePick>, String>> = OnceLock::new();

pub fn embedded_curated_picks() -> Result<Vec<CuratedGeosciencePick>, OpenScienceError> {
    let cached = EMBEDDED_PICKS.get_or_init(|| {
        parse_and_validate_picks_json(EMBEDDED_CURATED_PICKS_JSON).map_err(|err| err.to_string())
    });
    match cached {
        Ok(picks) => Ok(picks.clone()),
        Err(msg) => Err(OpenScienceError::Parse(msg.clone())),
    }
}

fn parse_and_validate_picks_json(
    raw: &str,
) -> Result<Vec<CuratedGeosciencePick>, OpenScienceError> {
    let file: CuratedPicksRegistryFile = serde_json::from_str(raw).map_err(|err| {
        OpenScienceError::Parse(format!("invalid curated picks registry JSON: {err}"))
    })?;
    if file.schema_version.trim() != EXPECTED_SCHEMA_VERSION {
        return Err(OpenScienceError::Parse(format!(
            "unsupported curated picks registry schema_version '{}'",
            file.schema_version
        )));
    }
    let mut seen_ids = HashSet::new();
    for pick in &file.picks {
        validate_curated_pick(pick)?;
        let id_lc = pick.id.trim().to_ascii_lowercase();
        if !seen_ids.insert(id_lc) {
            return Err(OpenScienceError::Parse(format!(
                "duplicate curated pick id '{}'",
                pick.id
            )));
        }
    }
    Ok(file.picks)
}

pub fn validate_curated_pick(pick: &CuratedGeosciencePick) -> Result<(), OpenScienceError> {
    if pick.id.trim().is_empty()
        || pick.provider_id.trim().is_empty()
        || pick.title.trim().is_empty()
    {
        return Err(OpenScienceError::InvalidRequest(format!(
            "curated pick '{}' missing required id/provider_id/title",
            pick.id
        )));
    }
    validate_public_https_url(&pick.landing_url)?;
    if let Some(bbox) = pick.bbox {
        validate_bbox(bbox)?;
    }
    if !matches!(
        pick.resolve_strategy.as_str(),
        "datacite_or_pangaea_doi" | "direct_assets" | "landing_only"
    ) {
        return Err(OpenScienceError::InvalidRequest(format!(
            "curated pick '{}' has unsupported resolve_strategy '{}'",
            pick.id, pick.resolve_strategy
        )));
    }
    for asset in &pick.direct_assets {
        validate_public_https_url(&asset.download_url)?;
    }
    Ok(())
}

fn active_picks(
    config: &OpenScienceClientConfig,
) -> Result<Vec<CuratedGeosciencePick>, OpenScienceError> {
    if let Some(picks) = &config.curated_picks_override {
        for pick in picks {
            validate_curated_pick(pick)?;
        }
        return Ok(picks.clone());
    }
    embedded_curated_picks()
}

pub fn search_curated_picks(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<(Vec<OpenScienceDatasetHit>, Option<u64>), OpenScienceError> {
    let outcome = search_curated_picks_outcome(request, config)?;
    Ok((outcome.hits, outcome.total_available))
}

pub(crate) fn search_curated_picks_outcome(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<SourceSearchOutcome, OpenScienceError> {
    let picks = active_picks(config)?;
    let tokens: Vec<String> = request
        .query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let mut hits = Vec::new();
    for pick in picks {
        if !request.portal_ids.is_empty()
            && !request.portal_ids.iter().any(|pid| {
                pid.eq_ignore_ascii_case(&pick.provider_id) || pid.eq_ignore_ascii_case(&pick.id)
            })
        {
            continue;
        }
        if let Some(yf) = request.year_from {
            if pick.publication_year.is_some_and(|y| y < yf) {
                continue;
            }
        }
        if let Some(yt) = request.year_to {
            if pick.publication_year.is_some_and(|y| y > yt) {
                continue;
            }
        }
        if let Some(lic_filter) = &request.license {
            let filter_lc = lic_filter.to_ascii_lowercase();
            let matched = pick
                .license
                .as_deref()
                .is_some_and(|l| l.to_ascii_lowercase().contains(&filter_lc));
            if !matched {
                continue;
            }
        }

        let mut overlap_ratio: Option<f64> = None;
        if !request.aoi_polygons.is_empty() {
            let res = local_aoi_intersects_item(&request.aoi_polygons, pick.bbox, None);
            if !res.intersects {
                continue;
            }
            overlap_ratio = Some(res.overlap_ratio);
        } else if let Some(req_bbox) = request.bbox {
            let Some(pick_bbox) = pick.bbox else {
                continue;
            };
            if !bboxes_intersect(pick_bbox, req_bbox) {
                continue;
            }
        }

        if !tokens.is_empty() && !pick_matches_tokens(&pick, &tokens) {
            continue;
        }

        let valid_assets: Vec<OpenScienceFileAsset> = pick
            .direct_assets
            .into_iter()
            .filter(|asset| validate_public_https_url(&asset.download_url).is_ok())
            .filter(|asset| {
                if request.resource_formats.is_empty() {
                    return true;
                }
                let canonical = canonicalize_resource_format(
                    None,
                    asset.media_type.as_deref(),
                    Some(&asset.name),
                );
                canonical.is_some_and(|cf| {
                    request
                        .resource_formats
                        .iter()
                        .any(|want| want.eq_ignore_ascii_case(cf))
                })
            })
            .collect();

        if !request.resource_formats.is_empty() && valid_assets.is_empty() {
            continue;
        }

        let doi = pick
            .doi
            .as_deref()
            .map(normalize_doi)
            .filter(|s| !s.is_empty());
        let files_loaded = !valid_assets.is_empty();
        let file_count = files_loaded.then_some(valid_assets.len());
        let total_size_bytes = {
            let mut sum = 0u64;
            let mut any = false;
            for asset in &valid_assets {
                if let Some(sz) = asset.size_bytes {
                    sum = sum.saturating_add(sz);
                    any = true;
                }
            }
            any.then_some(sum)
        };

        hits.push(OpenScienceDatasetHit {
            id: format!("curated:{}", pick.id),
            doi,
            title: pick.title,
            description: (!pick.description.trim().is_empty()).then_some(pick.description),
            authors: Vec::new(),
            publisher: Some(pick.publisher),
            publication_year: pick.publication_year,
            license: pick.license,
            source: OpenScienceSource::CuratedPicks,
            landing_url: Some(pick.landing_url),
            bbox: pick.bbox,
            keywords: pick.keywords,
            vertical_datum: pick.vertical_datum,
            file_count,
            total_size_bytes,
            files_loaded,
            files: valid_assets,
            portal_id: Some(pick.provider_id),
            footprint_geojson: None,
            citation_text: pick.citation_text,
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

fn pick_matches_tokens(pick: &CuratedGeosciencePick, tokens: &[String]) -> bool {
    let mut haystack = String::new();
    haystack.push_str(&pick.id.to_ascii_lowercase());
    haystack.push(' ');
    haystack.push_str(&pick.provider_id.to_ascii_lowercase());
    haystack.push(' ');
    haystack.push_str(&pick.publisher.to_ascii_lowercase());
    haystack.push(' ');
    haystack.push_str(&pick.title.to_ascii_lowercase());
    haystack.push(' ');
    haystack.push_str(&pick.description.to_ascii_lowercase());
    if let Some(doi) = &pick.doi {
        haystack.push(' ');
        haystack.push_str(&doi.to_ascii_lowercase());
    }
    for kw in &pick.keywords {
        haystack.push(' ');
        haystack.push_str(&kw.to_ascii_lowercase());
    }
    tokens.iter().all(|tok| haystack.contains(tok.as_str()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::network_proxy::loopback::serve_once;
    use crate::open_science::models::OpenScienceSearchRequest;
    use crate::open_science::search_open_science;
    use crate::open_science::tests::http_json_response;

    #[test]
    fn curated_picks_registry_loads_and_filters_by_query_and_bbox() {
        let picks = embedded_curated_picks().expect("embedded curated picks must parse");
        assert!(picks.len() >= 3);
        for provider in ["pangaea", "bodc", "fao"] {
            assert!(
                picks.iter().any(|p| p.provider_id == provider),
                "missing curated provider {provider}"
            );
        }
        for pick in &picks {
            assert!(pick.landing_url.starts_with("https://"));
            assert!(!pick.landing_url.contains('<'));
        }

        let config = OpenScienceClientConfig::default();

        // Query + bbox match for BODC/GEBCO in Arctic latitude (80N is outside [-60, 75] PANGAEA/FAO bounds!)
        let arctic_req = OpenScienceSearchRequest {
            query: "bathymetry".to_owned(),
            sources: Some(vec![OpenScienceSource::CuratedPicks]),
            bbox: Some([-10.0, 78.0, 10.0, 85.0]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");

        let (hits, total) = search_curated_picks(&arctic_req, &config).expect("curated search");
        assert_eq!(total, Some(1));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].portal_id.as_deref(), Some("bodc"));
        assert_eq!(hits[0].source, OpenScienceSource::CuratedPicks);

        // High-Arctic bbox excludes FAO AQUASTAT (max lat 75N)
        let fao_outside = OpenScienceSearchRequest {
            query: "aquastat".to_owned(),
            sources: Some(vec![OpenScienceSource::CuratedPicks]),
            bbox: Some([0.0, 78.0, 10.0, 85.0]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (none_hits, _) = search_curated_picks(&fao_outside, &config).expect("fao outside");
        assert!(none_hits.is_empty());

        // Mid-latitude bbox matches FAO AQUASTAT
        let fao_inside = OpenScienceSearchRequest {
            query: "groundwater aquastat".to_owned(),
            sources: Some(vec![OpenScienceSource::CuratedPicks]),
            bbox: Some([-122.0, 35.0, -118.0, 38.0]),
            ..Default::default()
        }
        .normalized()
        .expect("normalized");
        let (fao_hits, _) = search_curated_picks(&fao_inside, &config).expect("fao inside");
        assert_eq!(fao_hits.len(), 1);
        assert_eq!(fao_hits[0].portal_id.as_deref(), Some("fao"));
    }

    #[test]
    fn curated_picks_doi_deduplicates_against_datacite_hits() {
        let datacite_body = serde_json::json!({
            "data": [
                {
                    "id": "10.1594/pangaea.999001",
                    "attributes": {
                        "doi": "10.1594/PANGAEA.999001",
                        "titles": [{"title": "Coastal Subsidence Benchmark"}],
                        "publicationYear": 2024
                    }
                }
            ],
            "meta": {"total": 1}
        })
        .to_string();
        let resp = Box::leak(http_json_response(&datacite_body).into_boxed_str());
        let (dc_addr, dc_handle) = serve_once(resp);

        let override_pick = CuratedGeosciencePick {
            id: "pangaea_coastal_999001".to_owned(),
            provider_id: "pangaea".to_owned(),
            publisher: "PANGAEA".to_owned(),
            doi: Some("10.1594/pangaea.999001".to_owned()),
            title: "Coastal Subsidence Benchmark".to_owned(),
            description: "Curated coastal subsidence time series".to_owned(),
            license: Some("CC-BY-4.0".to_owned()),
            publication_year: Some(2024),
            landing_url: "https://www.pangaea.de/".to_owned(),
            bbox: Some([-122.5, 37.0, -121.5, 38.0]),
            keywords: vec!["subsidence".to_owned(), "coastal".to_owned()],
            vertical_datum: Some("EGM2008".to_owned()),
            citation_text: Some("PANGAEA Curated Citation (2024)".to_owned()),
            resolve_strategy: "datacite_or_pangaea_doi".to_owned(),
            direct_assets: Vec::new(),
        };

        let config = OpenScienceClientConfig {
            datacite_base_url: format!("http://{dc_addr}"),
            allow_loopback_base_urls: true,
            proxy_policy: insar_core::ProxyPolicy::Direct,
            per_source_timeout: Duration::from_secs(5),
            curated_picks_override: Some(vec![override_pick]),
            ..Default::default()
        };

        let response = search_open_science(
            &OpenScienceSearchRequest {
                query: "subsidence".to_owned(),
                sources: Some(vec![
                    OpenScienceSource::DataCite,
                    OpenScienceSource::CuratedPicks,
                ]),
                ..Default::default()
            },
            &config,
        )
        .expect("federated dedup search");

        dc_handle.join().expect("datacite server");

        assert_eq!(response.hits.len(), 1);
        assert_eq!(response.total, 1);
        let merged = &response.hits[0];
        assert_eq!(merged.doi.as_deref(), Some("10.1594/pangaea.999001"));
        assert_eq!(merged.bbox, Some([-122.5, 37.0, -121.5, 38.0]));
        assert_eq!(merged.vertical_datum.as_deref(), Some("EGM2008"));
        assert_eq!(
            merged.citation_text.as_deref(),
            Some("PANGAEA Curated Citation (2024)")
        );
    }
}
