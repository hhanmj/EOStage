use std::io::Read;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use url::{Host, Url};

use crate::network_proxy::blocking_builder_with_proxy;

use super::models::{
    escape_lucene_query, merge_bbox, NormalizedSearchRequest, OpenScienceClientConfig,
    OpenScienceDatasetHit, OpenScienceError, OpenScienceFileAsset, OpenScienceFilesRequest,
    OpenScienceFilesResponse, OpenScienceSource, MAX_RESPONSE_BODY_BYTES,
};
use super::{SourceSearchOutcome, MAX_BBOX_SCAN_PAGES};

const USER_AGENT: &str = concat!("EOStage/", env!("CARGO_PKG_VERSION"));
const MAX_REDIRECT_HOPS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedRepoTarget {
    Zenodo {
        record_id: String,
    },
    Figshare {
        article_id: String,
        version: Option<String>,
    },
}

pub fn normalize_doi(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(parsed) = Url::parse(trimmed) {
        if let Some(host) = parsed.host_str() {
            if host.eq_ignore_ascii_case("doi.org") || host.eq_ignore_ascii_case("dx.doi.org") {
                return parsed
                    .path()
                    .replace("%2F", "/")
                    .replace("%2f", "/")
                    .trim_matches('/')
                    .trim()
                    .to_ascii_lowercase();
            }
        }
    }
    let stripped = if trimmed
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("doi:"))
    {
        trimmed.get(4..).unwrap_or("")
    } else {
        trimmed
    };
    stripped
        .trim()
        .replace("%2F", "/")
        .replace("%2f", "/")
        .trim_matches('/')
        .to_ascii_lowercase()
}

pub fn route_doi_to_source(doi: &str) -> Option<OpenScienceSource> {
    let normalized = normalize_doi(doi);
    if normalized.starts_with("10.5281/zenodo.") {
        return Some(OpenScienceSource::Zenodo);
    }
    if normalized.starts_with("10.6084/m9.figshare.") {
        return Some(OpenScienceSource::Figshare);
    }
    None
}

pub fn resolve_repo_target(
    doi_or_id: &str,
    source_hint: Option<OpenScienceSource>,
) -> Result<ResolvedRepoTarget, OpenScienceError> {
    let raw = doi_or_id.trim();
    if raw.is_empty() {
        return Err(OpenScienceError::InvalidRequest(
            "doi_or_id must not be empty".to_owned(),
        ));
    }

    let normalized = normalize_doi(raw);

    if let Some(rest) = normalized.strip_prefix("10.5281/zenodo.") {
        let record_id = extract_exact_digits(rest).ok_or_else(|| {
            OpenScienceError::InvalidRequest(format!("invalid Zenodo DOI: {raw}"))
        })?;
        return Ok(ResolvedRepoTarget::Zenodo { record_id });
    }

    if let Some(rest) = normalized.strip_prefix("10.6084/m9.figshare.") {
        let (article_id, version) = extract_figshare_doi_target(rest).ok_or_else(|| {
            OpenScienceError::InvalidRequest(format!("invalid Figshare DOI: {raw}"))
        })?;
        return Ok(ResolvedRepoTarget::Figshare {
            article_id,
            version,
        });
    }

    if let Ok(parsed) = Url::parse(raw) {
        if let Some(host) = parsed.host_str() {
            let host_lc = host.to_ascii_lowercase();
            let segments: Vec<&str> = parsed
                .path_segments()
                .map(|s| s.filter(|p| !p.is_empty()).collect())
                .unwrap_or_default();
            if host_lc == "zenodo.org" || host_lc.ends_with(".zenodo.org") {
                if let Some(pos) = segments
                    .iter()
                    .position(|s| *s == "records" || *s == "record")
                {
                    if let Some(id_seg) = segments.get(pos + 1) {
                        if let Some(record_id) = extract_exact_digits(id_seg) {
                            return Ok(ResolvedRepoTarget::Zenodo { record_id });
                        }
                    }
                }
            } else if host_lc == "figshare.com" || host_lc.ends_with(".figshare.com") {
                if let Some((article_id, version)) = extract_figshare_url_target(&segments) {
                    return Ok(ResolvedRepoTarget::Figshare {
                        article_id,
                        version,
                    });
                }
            }
        }
    }

    if let Some(digits) = extract_exact_digits(raw) {
        return match source_hint {
            Some(OpenScienceSource::Zenodo) => Ok(ResolvedRepoTarget::Zenodo { record_id: digits }),
            Some(OpenScienceSource::Figshare) => Ok(ResolvedRepoTarget::Figshare {
                article_id: digits,
                version: None,
            }),
            _ => Err(OpenScienceError::UnsupportedRepository(format!(
                "numeric identifier '{raw}' requires source 'zenodo' or 'figshare'"
            ))),
        };
    }

    Err(OpenScienceError::UnsupportedRepository(format!(
        "no file manifest resolver available for '{raw}'"
    )))
}

fn extract_figshare_doi_target(rest: &str) -> Option<(String, Option<String>)> {
    let trimmed = rest.trim();
    if let Some((id_part, version_part)) = trimmed.split_once('.') {
        let article_id = extract_exact_digits(id_part)?;
        let version_digits = version_part.strip_prefix('v')?;
        let version = extract_exact_digits(version_digits)?;
        Some((article_id, Some(version)))
    } else {
        Some((extract_exact_digits(trimmed)?, None))
    }
}

fn extract_figshare_url_target(segments: &[&str]) -> Option<(String, Option<String>)> {
    let pos = segments.iter().position(|s| *s == "articles")?;
    let tail = &segments[pos + 1..];
    if tail
        .iter()
        .any(|seg| *seg == "files" || *seg == "collections")
    {
        return None;
    }
    if pos > 0 && segments[pos - 1] == "v2" {
        return match tail {
            [id] => Some((extract_exact_digits(id)?, None)),
            [id, "versions", ver] => {
                let version = extract_exact_digits(ver)?;
                Some((extract_exact_digits(id)?, Some(version)))
            }
            _ => None,
        };
    }
    if let [id, "versions", ver] = tail {
        let version = extract_exact_digits(ver)?;
        return Some((extract_exact_digits(id)?, Some(version)));
    }
    match tail.len() {
        0 => None,
        1 => Some((extract_exact_digits(tail[0])?, None)),
        n => {
            let last = extract_exact_digits(tail[n - 1])?;
            if let Some(prev) = extract_exact_digits(tail[n - 2]) {
                Some((prev, Some(last)))
            } else {
                Some((last, None))
            }
        }
    }
}

fn extract_exact_digits(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

pub fn validate_public_https_url(raw: &str) -> Result<Url, OpenScienceError> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed)
        .map_err(|err| OpenScienceError::InvalidUrl(format!("malformed URL '{trimmed}': {err}")))?;

    if parsed.scheme() != "https" {
        return Err(OpenScienceError::InvalidUrl(format!(
            "only https URLs are permitted, got '{}'",
            parsed.scheme()
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(OpenScienceError::InvalidUrl(
            "URLs with embedded credentials are not permitted".to_owned(),
        ));
    }

    let host = parsed
        .host()
        .ok_or_else(|| OpenScienceError::InvalidUrl("URL missing host".to_owned()))?;

    match host {
        Host::Domain(domain) => {
            let domain_lc = domain.trim_end_matches('.').to_ascii_lowercase();
            if domain_lc.is_empty()
                || !domain_lc.contains('.')
                || domain_lc == "localhost"
                || domain_lc.ends_with(".localhost")
                || domain_lc.ends_with(".local")
                || domain_lc.ends_with(".internal")
            {
                return Err(OpenScienceError::InvalidUrl(format!(
                    "host '{domain}' is not a public domain"
                )));
            }
        }
        Host::Ipv4(ip) => {
            if !is_public_ipv4(ip) {
                return Err(OpenScienceError::InvalidUrl(format!(
                    "IPv4 address '{ip}' is not publicly routable"
                )));
            }
        }
        Host::Ipv6(ip) => {
            if !is_public_ipv6(ip) {
                return Err(OpenScienceError::InvalidUrl(format!(
                    "IPv6 address '{ip}' is not publicly routable"
                )));
            }
        }
    }

    Ok(parsed)
}

pub(crate) fn validate_api_base_url(
    raw: &str,
    allow_loopback: bool,
) -> Result<Url, OpenScienceError> {
    if allow_loopback {
        let parsed = Url::parse(raw.trim()).map_err(|err| {
            OpenScienceError::InvalidUrl(format!("malformed base URL '{raw}': {err}"))
        })?;
        if matches!(parsed.scheme(), "http" | "https") && is_loopback_host(parsed.host()) {
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(OpenScienceError::InvalidUrl(
                    "URLs with embedded credentials are not permitted".to_owned(),
                ));
            }
            return Ok(parsed);
        }
    }
    validate_public_https_url(raw)
}

fn is_loopback_host(host: Option<Host<&str>>) -> bool {
    match host {
        Some(Host::Domain(d)) => d.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_this_network = octets[0] == 0;
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 0b0100_0000;
    let is_benchmark = octets[0] == 198 && matches!(octets[1], 18 | 19);
    let is_reserved = octets[0] >= 240;
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_this_network
        || is_cgnat
        || is_benchmark
        || is_reserved)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let segments = ip.segments();
    // Deprecated IPv4-compatible IPv6 (::/96)
    if segments[0..6] == [0; 6] {
        let embedded = Ipv4Addr::from(((segments[6] as u32) << 16) | (segments[7] as u32));
        return is_public_ipv4(embedded);
    }
    // Local-use NAT64 (64:ff9b:1::/48, RFC 8215)
    if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001 {
        return false;
    }
    // Well-known NAT64 (64:ff9b::/96, RFC 6052)
    if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2..6] == [0; 4] {
        let embedded = Ipv4Addr::from(((segments[6] as u32) << 16) | (segments[7] as u32));
        return is_public_ipv4(embedded);
    }
    // 6to4 (2002::/16, RFC 3056)
    if segments[0] == 0x2002 {
        let embedded = Ipv4Addr::from(((segments[1] as u32) << 16) | (segments[2] as u32));
        return is_public_ipv4(embedded);
    }
    let is_unique_local = (segments[0] & 0xfe00) == 0xfc00;
    let is_unicast_link_local = (segments[0] & 0xffc0) == 0xfe80;
    let is_documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_unique_local
        || is_unicast_link_local
        || is_documentation)
}

pub(crate) fn redirect_target_allowed(
    initial: Option<&Url>,
    target: &Url,
    allow_loopback: bool,
) -> Result<(), String> {
    if allow_loopback && is_loopback_host(target.host()) {
        let initial_is_loopback = initial.is_some_and(|u| is_loopback_host(u.host()));
        if !initial_is_loopback {
            return Err("redirect from public host to loopback host is blocked".to_owned());
        }
        if !matches!(target.scheme(), "http" | "https") {
            return Err(format!("disallowed redirect scheme '{}'", target.scheme()));
        }
        if !target.username().is_empty() || target.password().is_some() {
            return Err("redirect URL with embedded credentials is blocked".to_owned());
        }
        return Ok(());
    }
    validate_public_https_url(target.as_str())
        .map(|_| ())
        .map_err(|err| err.to_string())
}

pub(crate) fn build_http_client(
    config: &OpenScienceClientConfig,
) -> Result<reqwest::blocking::Client, OpenScienceError> {
    let allow_loopback = config.allow_loopback_base_urls;
    let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECT_HOPS {
            return attempt.error("HTTP redirect limit exceeded");
        }
        match redirect_target_allowed(attempt.previous().first(), attempt.url(), allow_loopback) {
            Ok(()) => attempt.follow(),
            Err(reason) => attempt.error(reason),
        }
    });
    let connect_timeout = config.per_source_timeout.min(Duration::from_secs(10));
    let builder = reqwest::blocking::Client::builder()
        .timeout(config.per_source_timeout)
        .connect_timeout(connect_timeout)
        .referer(false)
        .redirect(redirect_policy)
        .user_agent(USER_AGENT);
    blocking_builder_with_proxy(builder, config.proxy_policy)
        .build()
        .map_err(|err| OpenScienceError::Http(format!("failed to build HTTP client: {err}")))
}

pub(crate) fn read_bounded_json<T: serde::de::DeserializeOwned>(
    response: reqwest::blocking::Response,
    source_label: &str,
) -> Result<T, OpenScienceError> {
    let status = response.status();
    if !status.is_success() {
        return Err(OpenScienceError::Http(format!(
            "{source_label} returned HTTP {}",
            status.as_u16()
        )));
    }
    let mut buffer = Vec::new();
    response
        .take((MAX_RESPONSE_BODY_BYTES + 1) as u64)
        .read_to_end(&mut buffer)
        .map_err(|err| {
            OpenScienceError::Http(format!("failed to read {source_label} response: {err}"))
        })?;
    if buffer.len() > MAX_RESPONSE_BODY_BYTES {
        return Err(OpenScienceError::Parse(format!(
            "{source_label} response exceeded {MAX_RESPONSE_BODY_BYTES} bytes"
        )));
    }
    serde_json::from_slice(&buffer).map_err(|err| {
        OpenScienceError::Parse(format!("invalid {source_label} JSON payload: {err}"))
    })
}

pub fn resolve_repository_files(
    request: &OpenScienceFilesRequest,
    config: &OpenScienceClientConfig,
) -> Result<OpenScienceFilesResponse, OpenScienceError> {
    let target = resolve_repo_target(&request.doi_or_id, request.source)?;
    let client = build_http_client(config)?;

    match target {
        ResolvedRepoTarget::Zenodo { record_id } => {
            let base =
                validate_api_base_url(&config.zenodo_base_url, config.allow_loopback_base_urls)?;
            let url = format!(
                "{}/api/records/{record_id}",
                base.as_str().trim_end_matches('/')
            );
            let response = client
                .get(&url)
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .map_err(|err| OpenScienceError::Http(format!("Zenodo request failed: {err}")))?;
            let payload: ZenodoRecordPayload = read_bounded_json(response, "Zenodo")?;
            let files = parse_zenodo_files(&payload.files);
            Ok(OpenScienceFilesResponse {
                doi_or_id: request.doi_or_id.trim().to_owned(),
                source: OpenScienceSource::Zenodo,
                resolved_repo: format!("zenodo:{record_id}"),
                files,
            })
        }
        ResolvedRepoTarget::Figshare {
            article_id,
            version,
        } => {
            let base =
                validate_api_base_url(&config.figshare_base_url, config.allow_loopback_base_urls)?;
            let url = match &version {
                Some(ver) => format!(
                    "{}/v2/articles/{article_id}/versions/{ver}",
                    base.as_str().trim_end_matches('/')
                ),
                None => format!(
                    "{}/v2/articles/{article_id}",
                    base.as_str().trim_end_matches('/')
                ),
            };
            let response = client
                .get(&url)
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .map_err(|err| OpenScienceError::Http(format!("Figshare request failed: {err}")))?;
            let payload: FigshareArticlePayload = read_bounded_json(response, "Figshare")?;
            let files = parse_figshare_files(&payload.files);
            Ok(OpenScienceFilesResponse {
                doi_or_id: request.doi_or_id.trim().to_owned(),
                source: OpenScienceSource::Figshare,
                resolved_repo: format!("figshare:{article_id}"),
                files,
            })
        }
    }
}

fn build_zenodo_query(request: &NormalizedSearchRequest) -> String {
    let mut clauses = Vec::new();
    if !request.query.is_empty() {
        let escaped = escape_lucene_query(&request.query);
        if !escaped.is_empty() {
            clauses.push(format!("({escaped})"));
        }
    }
    match (request.year_from, request.year_to) {
        (Some(from), Some(to)) => {
            clauses.push(format!(
                "metadata.publication_date:[{from}-01-01 TO {to}-12-31]"
            ));
        }
        (Some(from), None) => {
            clauses.push(format!("metadata.publication_date:[{from}-01-01 TO *]"));
        }
        (None, Some(to)) => {
            clauses.push(format!("metadata.publication_date:[* TO {to}-12-31]"));
        }
        (None, None) => {}
    }
    clauses.join(" AND ")
}

pub(crate) fn search_zenodo_records(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<SourceSearchOutcome, OpenScienceError> {
    let base = validate_api_base_url(&config.zenodo_base_url, config.allow_loopback_base_urls)?;
    let base_trimmed = base.as_str().trim_end_matches('/');
    let composed_query = build_zenodo_query(request);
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
        let mut url = Url::parse(&format!("{base_trimmed}/api/records"))
            .map_err(|err| OpenScienceError::InvalidUrl(err.to_string()))?;
        {
            let mut pairs = url.query_pairs_mut();
            if !composed_query.is_empty() {
                pairs.append_pair("q", &composed_query);
            }
            pairs.append_pair("page", &upstream_page.to_string());
            pairs.append_pair("size", &request.page_size.to_string());
        }

        let response = client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .map_err(|err| OpenScienceError::Http(format!("Zenodo search failed: {err}")))?;
        let payload: ZenodoSearchResponse = read_bounded_json(response, "Zenodo")?;
        let raw_count = payload.hits.hits.len();
        total_scanned = total_scanned.saturating_add(raw_count as u64);
        if let Some(total) = payload.hits.total {
            upstream_total = Some(total);
        }

        for item in payload.hits.hits {
            let hit = map_zenodo_record(item);
            if matches_filters(&hit, request) {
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
            "source 'zenodo' bbox post-filter scanned {total_scanned} upstream records across up to {max_pages} pages; total is an estimate across unscanned pages"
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

pub(crate) fn search_figshare_articles(
    request: &NormalizedSearchRequest,
    config: &OpenScienceClientConfig,
) -> Result<SourceSearchOutcome, OpenScienceError> {
    if request.query.is_empty() {
        return Ok(SourceSearchOutcome {
            hits: Vec::new(),
            total_available: None,
            warning: Some(
                "source 'figshare' skipped: text query is required for Figshare search".to_owned(),
            ),
        });
    }
    if request.bbox.is_some() || request.license.is_some() || !request.resource_formats.is_empty() {
        let msg = if !request.resource_formats.is_empty() {
            "source 'figshare' skipped: Figshare summary search does not expose file formats"
        } else {
            "source 'figshare' skipped: Figshare search does not expose bbox or license metadata"
        };
        return Ok(SourceSearchOutcome {
            hits: Vec::new(),
            total_available: None,
            warning: Some(msg.to_owned()),
        });
    }
    let base = validate_api_base_url(&config.figshare_base_url, config.allow_loopback_base_urls)?;
    let url = format!("{}/v2/articles/search", base.as_str().trim_end_matches('/'));
    let body = serde_json::json!({
        "search_for": request.query,
        "page": request.page,
        "page_size": request.page_size,
    });

    let client = build_http_client(config)?;
    let response = client
        .post(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&body)
        .send()
        .map_err(|err| OpenScienceError::Http(format!("Figshare search failed: {err}")))?;
    let items: Vec<FigshareSearchItem> = read_bounded_json(response, "Figshare")?;

    let mut hits = Vec::new();
    for item in items {
        let hit = map_figshare_search_item(item);
        if matches_filters(&hit, request) {
            hits.push(hit);
        }
    }
    let count = hits.len() as u64;
    Ok(SourceSearchOutcome {
        hits,
        total_available: Some(count),
        warning: None,
    })
}

fn matches_filters(hit: &OpenScienceDatasetHit, request: &NormalizedSearchRequest) -> bool {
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
            .is_some_and(|hit_bbox| super::models::bboxes_intersect(hit_bbox, req_bbox));
        if !matched {
            return false;
        }
    }
    if !request.resource_formats.is_empty() {
        let matched = hit.files.iter().any(|asset| {
            super::models::canonicalize_resource_format(
                None,
                asset.media_type.as_deref(),
                Some(&asset.name),
            )
            .is_some_and(|canonical| {
                request
                    .resource_formats
                    .iter()
                    .any(|req_f| req_f.eq_ignore_ascii_case(canonical))
            })
        });
        if !matched {
            return false;
        }
    }
    true
}

fn parse_zenodo_files(raw_files: &[ZenodoFileEntry]) -> Vec<OpenScienceFileAsset> {
    let mut assets = Vec::new();
    for entry in raw_files {
        let Some(raw_url) = entry
            .links
            .as_ref()
            .and_then(|links| {
                links
                    .content
                    .as_deref()
                    .or(links.download.as_deref())
                    .or(links.self_link.as_deref())
            })
            .filter(|u| !u.trim().is_empty())
        else {
            continue;
        };
        let Ok(valid_url) = validate_public_https_url(raw_url) else {
            continue;
        };
        let name = entry
            .key
            .as_deref()
            .or(entry.filename.as_deref())
            .unwrap_or("unnamed")
            .trim()
            .to_owned();
        if name.is_empty() {
            continue;
        }
        assets.push(OpenScienceFileAsset {
            name,
            download_url: valid_url.to_string(),
            size_bytes: entry.size,
            checksum: entry
                .checksum
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(ToOwned::to_owned),
            media_type: entry
                .mimetype
                .as_deref()
                .or(entry.file_type.as_deref())
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(ToOwned::to_owned),
        });
    }
    assets
}

fn parse_figshare_files(raw_files: &[FigshareFileEntry]) -> Vec<OpenScienceFileAsset> {
    let mut assets = Vec::new();
    for entry in raw_files {
        let Some(raw_url) = entry
            .download_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
        else {
            continue;
        };
        let Ok(valid_url) = validate_public_https_url(raw_url) else {
            continue;
        };
        let name = entry.name.trim().to_owned();
        if name.is_empty() {
            continue;
        }
        let checksum = entry
            .computed_md5
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|md5| {
                if md5.contains(':') {
                    md5.to_owned()
                } else {
                    format!("md5:{md5}")
                }
            });
        assets.push(OpenScienceFileAsset {
            name,
            download_url: valid_url.to_string(),
            size_bytes: entry.size,
            checksum,
            media_type: entry
                .mimetype
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(ToOwned::to_owned),
        });
    }
    assets
}

fn map_zenodo_record(record: ZenodoRecordPayload) -> OpenScienceDatasetHit {
    let files = parse_zenodo_files(&record.files);
    let file_count = if files.is_empty() {
        None
    } else {
        Some(files.len())
    };
    let total_size_bytes = if files.is_empty() {
        None
    } else {
        Some(files.iter().filter_map(|f| f.size_bytes).sum())
    };
    let meta = record.metadata.unwrap_or_default();
    let publication_year = meta
        .publication_date
        .as_deref()
        .and_then(|d| d.get(0..4))
        .and_then(|y| y.parse::<u16>().ok());
    let authors = meta
        .creators
        .into_iter()
        .filter_map(|c| c.name)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let landing_url = record
        .links
        .and_then(|l| l.self_html.or(l.html))
        .and_then(|u| validate_public_https_url(&u).ok())
        .map(|u| u.to_string());
    let doi = record
        .doi
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let id = record
        .id
        .map(|v| format!("zenodo:{v}"))
        .or_else(|| doi.clone())
        .unwrap_or_else(|| "zenodo:unknown".to_owned());

    OpenScienceDatasetHit {
        id,
        doi,
        title: meta
            .title
            .unwrap_or_else(|| "Untitled Zenodo Record".to_owned()),
        description: meta
            .description
            .as_deref()
            .map(strip_html_tags)
            .filter(|s| !s.is_empty()),
        authors,
        publisher: Some("Zenodo".to_owned()),
        publication_year,
        license: meta.license.and_then(|l| l.id),
        source: OpenScienceSource::Zenodo,
        landing_url,
        bbox: extract_zenodo_bbox(&meta.locations),
        keywords: meta.keywords,
        vertical_datum: None,
        file_count,
        total_size_bytes,
        files_loaded: !files.is_empty(),
        files,
        portal_id: None,
        footprint_geojson: None,
        citation_text: None,
        units: None,
        overlap_ratio: None,
    }
}

fn map_figshare_search_item(item: FigshareSearchItem) -> OpenScienceDatasetHit {
    let doi = item
        .doi
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let landing_url = item
        .url_public_html
        .as_deref()
        .and_then(|u| validate_public_https_url(u).ok())
        .map(|u| u.to_string());
    let publication_year = item
        .published_date
        .as_deref()
        .and_then(|d| d.get(0..4))
        .and_then(|y| y.parse::<u16>().ok());

    OpenScienceDatasetHit {
        id: format!("figshare:{}", item.id),
        doi,
        title: item
            .title
            .unwrap_or_else(|| "Untitled Figshare Article".to_owned()),
        description: None,
        authors: Vec::new(),
        publisher: Some("Figshare".to_owned()),
        publication_year,
        license: None,
        source: OpenScienceSource::Figshare,
        landing_url,
        bbox: None,
        keywords: Vec::new(),
        vertical_datum: None,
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

pub(crate) fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Deserialize)]
struct ZenodoSearchResponse {
    hits: ZenodoHitsWrapper,
}

#[derive(Debug, Deserialize)]
struct ZenodoHitsWrapper {
    #[serde(default)]
    hits: Vec<ZenodoRecordPayload>,
    #[serde(default)]
    total: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ZenodoRecordPayload {
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    doi: Option<String>,
    #[serde(default)]
    metadata: Option<ZenodoMetadata>,
    #[serde(default)]
    links: Option<ZenodoRecordLinks>,
    #[serde(default)]
    files: Vec<ZenodoFileEntry>,
}

fn extract_zenodo_bbox(locations: &[ZenodoLocation]) -> Option<[f64; 4]> {
    let mut union: Option<[f64; 4]> = None;
    for loc in locations {
        if let Some(bbox) = loc.bbox {
            if super::models::validate_bbox(bbox).is_ok() {
                union = Some(merge_bbox(union, bbox));
            }
        }
        let lat = parse_json_coord(loc.lat.as_ref().or(loc.latitude.as_ref()));
        let lon = parse_json_coord(loc.lon.as_ref().or(loc.longitude.as_ref()));
        if let (Some(lat), Some(lon)) = (lat, lon) {
            if (-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat) {
                union = Some(merge_bbox(union, [lon, lat, lon, lat]));
            }
        }
    }
    union
}

fn parse_json_coord(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(num) => num.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

#[derive(Debug, Default, Deserialize)]
struct ZenodoMetadata {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    publication_date: Option<String>,
    #[serde(default)]
    creators: Vec<ZenodoCreator>,
    #[serde(default)]
    license: Option<ZenodoLicense>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    locations: Vec<ZenodoLocation>,
}

#[derive(Debug, Deserialize)]
struct ZenodoLocation {
    #[serde(default)]
    lat: Option<Value>,
    #[serde(default)]
    lon: Option<Value>,
    #[serde(default)]
    latitude: Option<Value>,
    #[serde(default)]
    longitude: Option<Value>,
    #[serde(default)]
    bbox: Option<[f64; 4]>,
}

#[derive(Debug, Deserialize)]
struct ZenodoCreator {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ZenodoLicense {
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ZenodoRecordLinks {
    #[serde(default)]
    self_html: Option<String>,
    #[serde(default)]
    html: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ZenodoFileEntry {
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    checksum: Option<String>,
    #[serde(default)]
    mimetype: Option<String>,
    #[serde(rename = "type", default)]
    file_type: Option<String>,
    #[serde(default)]
    links: Option<ZenodoFileLinks>,
}

#[derive(Debug, Deserialize)]
struct ZenodoFileLinks {
    #[serde(rename = "self", default)]
    self_link: Option<String>,
    #[serde(default)]
    download: Option<String>,
    #[serde(default)]
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FigshareArticlePayload {
    #[serde(default)]
    files: Vec<FigshareFileEntry>,
}

#[derive(Debug, Deserialize)]
struct FigshareFileEntry {
    name: String,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    computed_md5: Option<String>,
    #[serde(default)]
    mimetype: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FigshareSearchItem {
    id: u64,
    #[serde(default)]
    doi: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url_public_html: Option<String>,
    #[serde(default)]
    published_date: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_proxy::loopback::serve_once;

    fn mk_url(scheme: &str, host: &str, path: &str) -> String {
        format!("{scheme}://{host}{path}")
    }

    #[test]
    fn doi_prefix_routing_recognizes_zenodo_figshare_and_unknown() {
        assert_eq!(
            route_doi_to_source("10.5281/zenodo.1234567"),
            Some(OpenScienceSource::Zenodo)
        );
        let doi_url = mk_url("https", "doi.org", "/10.5281/ZENODO.98765");
        assert_eq!(
            route_doi_to_source(&doi_url),
            Some(OpenScienceSource::Zenodo)
        );
        assert_eq!(
            route_doi_to_source("10.6084/m9.figshare.24681357.v2"),
            Some(OpenScienceSource::Figshare)
        );
        assert_eq!(route_doi_to_source("10.1594/PANGAEA.900001"), None);
    }

    #[test]
    fn resolve_repo_target_handles_dois_urls_and_hints() {
        assert_eq!(
            resolve_repo_target("10.5281/zenodo.7654321", None).expect("zenodo doi"),
            ResolvedRepoTarget::Zenodo {
                record_id: "7654321".to_owned()
            }
        );
        let fig_url = mk_url("https", "doi.org", "/10.6084/m9.figshare.112233.v3");
        assert_eq!(
            resolve_repo_target(&fig_url, None).expect("figshare doi"),
            ResolvedRepoTarget::Figshare {
                article_id: "112233".to_owned(),
                version: Some("3".to_owned()),
            }
        );
        assert_eq!(
            resolve_repo_target("10.6084/m9.figshare.112233", None).expect("unversioned figshare"),
            ResolvedRepoTarget::Figshare {
                article_id: "112233".to_owned(),
                version: None,
            }
        );
        assert_eq!(
            resolve_repo_target("445566", Some(OpenScienceSource::Zenodo)).expect("zenodo id"),
            ResolvedRepoTarget::Zenodo {
                record_id: "445566".to_owned()
            }
        );
        assert!(resolve_repo_target("10.1594/PANGAEA.12345", None).is_err());
        assert!(resolve_repo_target("10.5281/zenodo.123/../etc", None).is_err());
    }

    #[test]
    fn url_validator_blocks_non_https_and_private_or_loopback_hosts() {
        assert!(validate_public_https_url(&mk_url(
            "https",
            "zenodo.org",
            "/api/records/1/files/a.tif/content"
        ))
        .is_ok());
        assert!(validate_public_https_url(&mk_url("file", "", "/sample/local.tif")).is_err());
        assert!(validate_public_https_url(&mk_url("http", "zenodo.org", "/records/1")).is_err());
        assert!(validate_public_https_url(&mk_url("https", "127.0.0.1", "/blocked")).is_err());
        assert!(validate_public_https_url(&mk_url("https", "localhost", "/blocked")).is_err());
        assert!(validate_public_https_url(&mk_url("https", "169.254.10.20", "/check")).is_err());
        assert!(validate_public_https_url(&mk_url("https", "10.0.0.1", "/internal")).is_err());
        assert!(validate_public_https_url(&mk_url("https", "192.168.1.5", "/internal")).is_err());
        assert!(validate_public_https_url(&mk_url("https", "[::1]", "/blocked")).is_err());
        assert!(validate_public_https_url(&mk_url("https", "user:pass@zenodo.org", "/f")).is_err());
        assert!(!is_public_ipv4(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(is_public_ipv4(Ipv4Addr::new(1, 1, 1, 1)));
    }

    #[test]
    fn zenodo_file_resolver_fetches_manifest_and_filters_unsafe_urls() {
        let good_url = mk_url(
            "https",
            "zenodo.org",
            "/api/records/991122/files/velocity_los.tif/content",
        );
        let bad_local = mk_url("file", "", "/sample/blocked.tif");
        let bad_loopback = mk_url("http", "127.0.0.1:8080", "/internal");
        let body = format!(
            r#"{{
            "id": 991122,
            "doi": "10.5281/zenodo.991122",
            "files": [
                {{
                    "key": "velocity_los.tif",
                    "size": 1048576,
                    "checksum": "md5:abcdef1234567890",
                    "mimetype": "image/tiff",
                    "links": {{
                        "content": "{good_url}"
                    }}
                }},
                {{
                    "key": "blocked_local.tif",
                    "size": 123,
                    "links": {{
                        "content": "{bad_local}"
                    }}
                }},
                {{
                    "key": "blocked_loopback.tif",
                    "size": 456,
                    "links": {{
                        "self": "{bad_loopback}"
                    }}
                }}
            ]
        }}"#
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
            zenodo_base_url: format!("http://{addr}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let result = resolve_repository_files(
            &OpenScienceFilesRequest {
                doi_or_id: "10.5281/zenodo.991122".to_owned(),
                source: None,
            },
            &config,
        )
        .expect("resolve zenodo files");

        let req_line = handle
            .join()
            .expect("server thread")
            .expect("request captured");
        assert!(req_line.starts_with("GET /api/records/991122 "));
        assert_eq!(result.source, OpenScienceSource::Zenodo);
        assert_eq!(result.resolved_repo, "zenodo:991122");
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].name, "velocity_los.tif");
        assert_eq!(result.files[0].size_bytes, Some(1_048_576));
        assert_eq!(
            result.files[0].checksum.as_deref(),
            Some("md5:abcdef1234567890")
        );
    }

    #[test]
    fn figshare_file_resolver_fetches_manifest_and_formats_md5() {
        let good_url = mk_url("https", "ndownloader.figshare.com", "/files/555111");
        let bad_url = mk_url("http", "127.0.0.1", "/blocked");
        let body = format!(
            r#"{{
            "id": 778899,
            "files": [
                {{
                    "name": "insar_stack.nc",
                    "download_url": "{good_url}",
                    "size": 2097152,
                    "computed_md5": "0123456789abcdef",
                    "mimetype": "application/x-netcdf"
                }},
                {{
                    "name": "blocked.bin",
                    "download_url": "{bad_url}",
                    "size": 99
                }}
            ]
        }}"#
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
            figshare_base_url: format!("http://{addr}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let result = resolve_repository_files(
            &OpenScienceFilesRequest {
                doi_or_id: "10.6084/m9.figshare.778899.v1".to_owned(),
                source: None,
            },
            &config,
        )
        .expect("resolve figshare files");

        let req_line = handle
            .join()
            .expect("server thread")
            .expect("request captured");
        assert!(req_line.starts_with("GET /v2/articles/778899/versions/1 "));
        assert_eq!(result.source, OpenScienceSource::Figshare);
        assert_eq!(result.resolved_repo, "figshare:778899");
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].name, "insar_stack.nc");
        assert_eq!(
            result.files[0].checksum.as_deref(),
            Some("md5:0123456789abcdef")
        );
        assert_eq!(result.files[0].size_bytes, Some(2_097_152));
    }

    #[test]
    fn url_and_ip_hardening_rejects_intranet_zero_net_loopback_creds_and_ipv6_transitions() {
        // Single-label intranet hostnames
        assert!(validate_public_https_url(&mk_url("https", "intranet", "/api")).is_err());
        assert!(validate_public_https_url(&mk_url("https", "metadata", "/latest")).is_err());

        // 0.0.0.0/8 ("This network")
        assert!(!is_public_ipv4(Ipv4Addr::new(0, 0, 0, 1)));
        assert!(!is_public_ipv4(Ipv4Addr::new(0, 255, 255, 255)));
        assert!(validate_public_https_url(&mk_url("https", "0.0.0.1", "/x")).is_err());

        // Embedded credentials on loopback base URL
        assert!(
            validate_api_base_url(&mk_url("http", "user:pass@127.0.0.1:8080", ""), true).is_err()
        );
        assert!(validate_api_base_url(&mk_url("http", "127.0.0.1:8080", ""), true).is_ok());

        // IPv4-compatible IPv6 (::a.b.c.d)
        assert!(!is_public_ipv6("::127.0.0.1".parse().expect("v6")));
        assert!(!is_public_ipv6("::10.0.0.1".parse().expect("v6")));

        // NAT64 well-known (64:ff9b::/96) and local-use (64:ff9b:1::/48)
        assert!(!is_public_ipv6("64:ff9b::127.0.0.1".parse().expect("v6")));
        assert!(!is_public_ipv6(
            "64:ff9b::169.254.169.254".parse().expect("v6")
        ));
        assert!(is_public_ipv6("64:ff9b::1.1.1.1".parse().expect("v6")));
        assert!(!is_public_ipv6("64:ff9b:1::1.1.1.1".parse().expect("v6")));

        // 6to4 (2002::/16)
        assert!(!is_public_ipv6("2002:7f00:0001::1".parse().expect("v6")));
        assert!(!is_public_ipv6("2002:0a00:0001::1".parse().expect("v6")));
        assert!(is_public_ipv6("2002:0101:0101::1".parse().expect("v6")));
    }

    #[test]
    fn redirect_policy_blocks_scheme_downgrade_private_hosts_and_public_to_loopback() {
        let public_initial =
            Url::parse(&mk_url("https", "zenodo.org", "/api/records/1")).expect("url");
        let loopback_target =
            Url::parse(&mk_url("http", "127.0.0.1:8080", "/secret")).expect("url");
        let private_target = Url::parse(&mk_url("https", "169.254.169.254", "/meta")).expect("url");
        let downgrade_target =
            Url::parse(&mk_url("http", "zenodo.org", "/api/records/1")).expect("url");
        let https_public_target =
            Url::parse(&mk_url("https", "api.datacite.org", "/dois")).expect("url");

        assert!(redirect_target_allowed(Some(&public_initial), &loopback_target, false).is_err());
        assert!(redirect_target_allowed(Some(&public_initial), &loopback_target, true).is_err());
        assert!(redirect_target_allowed(Some(&public_initial), &private_target, true).is_err());
        assert!(redirect_target_allowed(Some(&public_initial), &downgrade_target, true).is_err());
        assert!(
            redirect_target_allowed(Some(&public_initial), &https_public_target, false).is_ok()
        );

        // End-to-end HTTP redirect hop to a plaintext non-loopback host is rejected by client.
        let location = mk_url("http", "zenodo.org", "/downgrade");
        let redirect_resp = Box::leak(
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .into_boxed_str(),
        );
        let (addr, handle) = serve_once(redirect_resp);
        let config = OpenScienceClientConfig {
            zenodo_base_url: format!("http://{addr}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };
        let err = resolve_repository_files(
            &OpenScienceFilesRequest {
                doi_or_id: "10.5281/zenodo.12345".to_owned(),
                source: None,
            },
            &config,
        )
        .expect_err("disallowed redirect must fail");
        handle.join().expect("server thread");
        assert!(matches!(err, OpenScienceError::Http(_)));
    }

    #[test]
    fn figshare_url_variants_and_doi_edge_cases_resolve_cleanly() {
        // Versioned Figshare landing URL preserves both article_id and version
        let versioned = mk_url(
            "https",
            "figshare.com",
            "/articles/dataset/insar_los/24681357/2",
        );
        assert_eq!(
            resolve_repo_target(&versioned, None).expect("versioned figshare"),
            ResolvedRepoTarget::Figshare {
                article_id: "24681357".to_owned(),
                version: Some("2".to_owned()),
            }
        );
        let unversioned = mk_url(
            "https",
            "figshare.com",
            "/articles/dataset/insar_los/24681357",
        );
        assert_eq!(
            resolve_repo_target(&unversioned, None).expect("unversioned figshare"),
            ResolvedRepoTarget::Figshare {
                article_id: "24681357".to_owned(),
                version: None,
            }
        );
        let api_url = mk_url("https", "api.figshare.com", "/v2/articles/24681357");
        assert_eq!(
            resolve_repo_target(&api_url, None).expect("figshare api"),
            ResolvedRepoTarget::Figshare {
                article_id: "24681357".to_owned(),
                version: None,
            }
        );
        let api_versioned = mk_url(
            "https",
            "api.figshare.com",
            "/v2/articles/24681357/versions/2",
        );
        assert_eq!(
            resolve_repo_target(&api_versioned, None).expect("figshare api versioned"),
            ResolvedRepoTarget::Figshare {
                article_id: "24681357".to_owned(),
                version: Some("2".to_owned()),
            }
        );
        let api_invalid_version = mk_url(
            "https",
            "api.figshare.com",
            "/v2/articles/24681357/versions/latest",
        );
        assert!(resolve_repo_target(&api_invalid_version, None).is_err());

        // Non-article paths (/collections/, /files/) are rejected
        let collection = mk_url("https", "figshare.com", "/collections/my_collection/987654");
        assert!(resolve_repo_target(&collection, None).is_err());
        let file_dl = mk_url("https", "ndownloader.figshare.com", "/files/555111");
        assert!(resolve_repo_target(&file_dl, None).is_err());

        // Multi-byte UTF-8 / CJK inputs never panic on char boundaries and return clean errors
        for non_ascii in ["开放科学", "哨兵1号", "aäö", "开放科学数据集"] {
            assert_eq!(normalize_doi(non_ascii), non_ascii.to_ascii_lowercase());
            assert!(matches!(
                resolve_repo_target(non_ascii, None),
                Err(OpenScienceError::UnsupportedRepository(_))
            ));
        }

        // DOI normalization edge cases
        assert_eq!(
            normalize_doi("Doi:10.5281/ZENODO.123"),
            "10.5281/zenodo.123"
        );
        let trailing = mk_url("https", "doi.org", "/10.5281/zenodo.123456/");
        assert_eq!(normalize_doi(&trailing), "10.5281/zenodo.123456");
        let encoded = mk_url("https", "dx.doi.org", "/10.5281%2Fzenodo.123456/");
        assert_eq!(normalize_doi(&encoded), "10.5281/zenodo.123456");
        assert_eq!(
            resolve_repo_target("Doi:10.5281/zenodo.123456", None).expect("mixed case doi"),
            ResolvedRepoTarget::Zenodo {
                record_id: "123456".to_owned()
            }
        );

        // Strict DOI suffix validation
        assert!(resolve_repo_target("10.5281/zenodo.123456.extra", None).is_err());
        assert!(resolve_repo_target("10.6084/m9.figshare.24681357.extra", None).is_err());
        assert!(resolve_repo_target("10.6084/m9.figshare.24681357.v", None).is_err());
    }

    #[test]
    fn zenodo_metadata_locations_extract_bbox_and_match_spatial_filter() {
        let payload: ZenodoRecordPayload = serde_json::from_str(
            r#"{
                "id": 334455,
                "doi": "10.5281/zenodo.334455",
                "metadata": {
                    "title": "Etna InSAR",
                    "publication_date": "2025-01-10",
                    "locations": [
                        {"lat": 37.7, "lon": 14.9},
                        {"lat": "37.8", "lon": "15.1"}
                    ]
                }
            }"#,
        )
        .expect("parse zenodo record");
        let hit = map_zenodo_record(payload);
        assert_eq!(hit.bbox, Some([14.9, 37.7, 15.1, 37.8]));
    }

    #[test]
    fn figshare_file_resolver_preserves_requested_version_and_handles_unversioned() {
        use crate::open_science::tests::{http_json_response, serve_sequence};

        let good_url = mk_url("https", "ndownloader.figshare.com", "/files/246800");
        let body = format!(
            r#"{{"id": 24681357, "files": [{{"name": "dem_v2.tif", "download_url": "{good_url}", "size": 1024}}]}}"#
        );
        let resp = http_json_response(&body);
        let (addr, handle) = serve_sequence(vec![resp.clone(), resp]);
        let config = OpenScienceClientConfig {
            figshare_base_url: format!("http://{addr}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let versioned = resolve_repository_files(
            &OpenScienceFilesRequest {
                doi_or_id: "10.6084/m9.figshare.24681357.v2".to_owned(),
                source: None,
            },
            &config,
        )
        .expect("versioned figshare files");
        assert_eq!(versioned.files.len(), 1);

        let unversioned = resolve_repository_files(
            &OpenScienceFilesRequest {
                doi_or_id: "10.6084/m9.figshare.24681357".to_owned(),
                source: None,
            },
            &config,
        )
        .expect("unversioned figshare files");
        assert_eq!(unversioned.files.len(), 1);

        let reqs = handle.join().expect("figshare server");
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].starts_with("GET /v2/articles/24681357/versions/2 "));
        assert!(reqs[1].starts_with("GET /v2/articles/24681357 "));
    }

    #[test]
    fn zenodo_bbox_post_filter_scans_subsequent_pages_and_preserves_unscanned_total() {
        use crate::open_science::models::OpenScienceSearchRequest;
        use crate::open_science::tests::{http_json_response, serve_sequence};

        let non_matching_page = r#"{
            "hits": {
                "total": 5,
                "hits": [
                    {
                        "id": 900001,
                        "doi": "10.5281/zenodo.900001",
                        "metadata": {
                            "title": "Antarctica Ice Velocity",
                            "publication_date": "2024-01-10",
                            "locations": [{"lat": -72.0, "lon": -55.0}]
                        }
                    }
                ]
            }
        }"#;
        let matching_page = r#"{
            "hits": {
                "total": 5,
                "hits": [
                    {
                        "id": 900002,
                        "doi": "10.5281/zenodo.900002",
                        "metadata": {
                            "title": "California Subsidence",
                            "publication_date": "2025-02-15",
                            "locations": [{"lat": 36.2, "lon": -120.1}]
                        }
                    }
                ]
            }
        }"#;

        let (addr, handle) = serve_sequence(vec![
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
        let config = OpenScienceClientConfig {
            zenodo_base_url: format!("http://{addr}"),
            proxy_policy: insar_core::ProxyPolicy::Direct,
            allow_loopback_base_urls: true,
            ..Default::default()
        };

        let outcome = search_zenodo_records(&req, &config).expect("zenodo bbox scan");
        let reqs = handle.join().expect("zenodo server");
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].contains("page=1"));
        assert!(reqs[1].contains("page=2"));
        assert_eq!(outcome.hits.len(), 1);
        assert_eq!(
            outcome.hits[0].doi.as_deref(),
            Some("10.5281/zenodo.900002")
        );
        assert_eq!(outcome.total_available, Some(5));
        assert!(outcome.warning.is_some());
    }
}
