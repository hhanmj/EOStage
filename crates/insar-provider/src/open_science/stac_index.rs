use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::models::{
    NormalizedSearchRequest, OpenScienceClientConfig, OpenScienceDatasetHit, OpenScienceError,
    OpenScienceSource,
};
use super::repo_files::{
    build_http_client, read_bounded_json, validate_api_base_url, validate_public_https_url,
};

#[derive(Debug, Clone)]
struct CachedCatalogs {
    fetched_at: Instant,
    catalogs: Vec<StacIndexCatalog>,
}

static STAC_INDEX_CACHE: OnceLock<Mutex<HashMap<String, CachedCatalogs>>> = OnceLock::new();

fn cache_map() -> &'static Mutex<HashMap<String, CachedCatalogs>> {
    STAC_INDEX_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn clear_stac_index_cache() {
    if let Ok(mut guard) = cache_map().lock() {
        guard.clear();
    }
}

pub fn search_stac_index(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<(Vec<OpenScienceDatasetHit>, Option<u64>), OpenScienceError> {
    let base = validate_api_base_url(&config.stac_index_base_url, config.allow_loopback_base_urls)?;
    let cache_key = base.as_str().trim_end_matches('/').to_owned();

    let catalogs = load_catalogs_cached(&cache_key, config.stac_cache_ttl, config)?;

    let query_tokens: Vec<String> = request
        .query
        .split_whitespace()
        .map(|token| token.to_ascii_lowercase())
        .filter(|token| !token.is_empty())
        .collect();

    let mut matched_hits: Vec<OpenScienceDatasetHit> = catalogs
        .into_iter()
        .filter(|cat| !cat.is_private.unwrap_or(false))
        .filter(|cat| {
            cat.access
                .as_deref()
                .is_none_or(|a| !a.eq_ignore_ascii_case("private"))
        })
        .filter(|cat| matches_query_tokens(cat, &query_tokens))
        .map(map_stac_catalog)
        .filter(|hit| {
            if let Some(filter_license) = &request.license {
                let lc = filter_license.to_ascii_lowercase();
                hit.license
                    .as_deref()
                    .is_some_and(|l| l.to_ascii_lowercase().contains(&lc))
            } else {
                true
            }
        })
        .collect();

    let total_matched = matched_hits.len() as u64;
    let start =
        ((request.page.saturating_sub(1)) as usize).saturating_mul(request.page_size as usize);
    let end = start
        .saturating_add(request.page_size as usize)
        .min(matched_hits.len());

    let page_hits = if start < matched_hits.len() {
        matched_hits.drain(start..end).collect()
    } else {
        Vec::new()
    };

    Ok((page_hits, Some(total_matched)))
}

fn load_catalogs_cached(
    base_url: &str,
    ttl: Duration,
    config: &OpenScienceClientConfig,
) -> Result<Vec<StacIndexCatalog>, OpenScienceError> {
    if ttl > Duration::ZERO {
        if let Ok(guard) = cache_map().lock() {
            if let Some(entry) = guard.get(base_url) {
                if entry.fetched_at.elapsed() < ttl {
                    return Ok(entry.catalogs.clone());
                }
            }
        }
    }

    let url = format!("{base_url}/api/catalogs");
    let client = build_http_client(config)?;
    let response = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .map_err(|err| OpenScienceError::Http(format!("STAC Index request failed: {err}")))?;

    let payload: StacIndexPayload = read_bounded_json(response, "STAC Index")?;
    let catalogs = payload.into_catalogs();

    if ttl > Duration::ZERO {
        if let Ok(mut guard) = cache_map().lock() {
            guard.insert(
                base_url.to_owned(),
                CachedCatalogs {
                    fetched_at: Instant::now(),
                    catalogs: catalogs.clone(),
                },
            );
        }
    }

    Ok(catalogs)
}

fn matches_query_tokens(cat: &StacIndexCatalog, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let mut haystack = String::new();
    if let Some(title) = &cat.title {
        haystack.push_str(&title.to_ascii_lowercase());
        haystack.push(' ');
    }
    if let Some(summary) = &cat.summary {
        haystack.push_str(&summary.to_ascii_lowercase());
        haystack.push(' ');
    }
    if let Some(slug) = &cat.slug {
        haystack.push_str(&slug.to_ascii_lowercase());
        haystack.push(' ');
    }
    if let Some(url) = &cat.url {
        haystack.push_str(&url.to_ascii_lowercase());
        haystack.push(' ');
    }
    for category in &cat.categories {
        haystack.push_str(&category.to_ascii_lowercase());
        haystack.push(' ');
    }

    tokens.iter().all(|token| haystack.contains(token.as_str()))
}

fn map_stac_catalog(cat: StacIndexCatalog) -> OpenScienceDatasetHit {
    let landing_url = cat
        .url
        .as_deref()
        .and_then(|u| validate_public_https_url(u).ok())
        .map(|u| u.to_string());
    let slug = cat
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let id = cat
        .id
        .map(|n| format!("stac_index:{n}"))
        .or_else(|| slug.as_ref().map(|s| format!("stac_index:{s}")))
        .unwrap_or_else(|| "stac_index:catalog".to_owned());

    let mut keywords = cat.categories;
    if cat.is_api.unwrap_or(false) && !keywords.iter().any(|k| k.eq_ignore_ascii_case("STAC API")) {
        keywords.push("STAC API".to_owned());
    }

    OpenScienceDatasetHit {
        id,
        doi: None,
        title: cat
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled STAC Catalog")
            .to_owned(),
        description: cat
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        authors: Vec::new(),
        publisher: Some("STAC Index".to_owned()),
        publication_year: None,
        license: cat
            .access
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        source: OpenScienceSource::StacIndex,
        landing_url,
        bbox: None,
        keywords,
        vertical_datum: None,
        file_count: None,
        total_size_bytes: None,
        files_loaded: false,
        files: Vec::new(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum StacIndexPayload {
    List(Vec<StacIndexCatalog>),
    Wrapped { catalogs: Vec<StacIndexCatalog> },
}

impl StacIndexPayload {
    fn into_catalogs(self) -> Vec<StacIndexCatalog> {
        match self {
            Self::List(list) => list,
            Self::Wrapped { catalogs } => catalogs,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StacIndexCatalog {
    #[serde(default)]
    id: Option<serde_json::Value>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    access: Option<String>,
    #[serde(default)]
    is_api: Option<bool>,
    #[serde(default)]
    is_private: Option<bool>,
    #[serde(default)]
    categories: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_proxy::loopback::serve_once;
    use crate::open_science::models::OpenScienceSearchRequest;

    #[test]
    fn stac_index_caches_catalogs_and_filters_by_query_and_privacy() {
        let url_one = format!("{}://{}/v1", "https", "stacindex.org");
        let url_two = format!("{}://{}/private", "https", "stacindex.org");
        let url_three = format!("{}://{}/api/stac/v1", "https", "stacindex.org");
        let body = format!(
            r#"[
            {{
                "id": 1,
                "slug": "earth-search",
                "title": "Earth Search STAC API",
                "summary": "Public Sentinel-2 and Copernicus DEM STAC catalog",
                "url": "{url_one}",
                "access": "public",
                "isApi": true,
                "isPrivate": false,
                "categories": ["satellite", "copernicus"]
            }},
            {{
                "id": 2,
                "slug": "private-radar",
                "title": "Internal SAR Archive",
                "summary": "Private Sentinel-1 catalog",
                "url": "{url_two}",
                "access": "private",
                "isApi": true,
                "isPrivate": true,
                "categories": ["sar"]
            }},
            {{
                "id": 3,
                "slug": "open-earth",
                "title": "Open Earth STAC",
                "summary": "Global Landsat and Sentinel-1 collections",
                "url": "{url_three}",
                "access": "public",
                "isApi": true,
                "isPrivate": false,
                "categories": ["sentinel", "landsat"]
            }}
        ]"#
        );
        let response = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .into_boxed_str(),
        );
        let (addr, handle) = serve_once(response);

        let config = OpenScienceClientConfig {
            stac_index_base_url: format!("http://{addr}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            stac_cache_ttl: Duration::from_secs(60),
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let req1 = OpenScienceSearchRequest {
            query: "sentinel".to_owned(),
            ..Default::default()
        }
        .normalized()
        .expect("req1");
        let (hits1, total1) = search_stac_index(&req1, &config).expect("first stac search");
        assert_eq!(total1, Some(2));
        assert_eq!(hits1.len(), 2);

        let req_line = handle
            .join()
            .expect("server thread")
            .expect("request captured");
        assert!(req_line.starts_with("GET /api/catalogs "));

        let req2 = OpenScienceSearchRequest {
            query: "copernicus".to_owned(),
            ..Default::default()
        }
        .normalized()
        .expect("req2");
        let (hits2, total2) = search_stac_index(&req2, &config).expect("cached stac search");
        assert_eq!(total2, Some(1));
        assert_eq!(hits2.len(), 1);
        assert_eq!(hits2[0].title, "Earth Search STAC API");
        assert!(hits2[0].keywords.iter().any(|k| k == "STAC API"));
    }
}
