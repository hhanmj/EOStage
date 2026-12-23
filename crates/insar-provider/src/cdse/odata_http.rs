use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use insar_core::{
    CatalogCollectionDescriptor, CatalogSearchQuery, CatalogSearchResponse, CatalogSearchStats,
    ContractError, ProviderNetworkPolicy, ProviderProduct, ProviderResult,
};
use reqwest::Client;
use serde_json::{json, Map, Value};
use tokio::runtime::{Builder as RuntimeBuilder, Runtime};
use url::Url;

use super::odata_mapper::{
    map_odata_page, map_odata_record_value, sentinel2_collection_descriptor,
};
use super::odata_types::ODataPage;
use super::query::{
    build_odata_request_for_use, validate_continuation_for_endpoint, wrap_continuation,
    ODataRequest,
};
use crate::catalog::RouteUse;

#[path = "spatial_search.rs"]
mod spatial_search;

pub(crate) const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const MAX_RETRY_AFTER_SECONDS: u64 = 60;
const CDSE_SENTINEL2_MAX_LOADED_RECORDS: u64 = 40_000;
const CDSE_SENTINEL2_MAX_PAGES: usize = 128;
const CANCELLATION_POLL_INTERVAL: Duration = Duration::from_millis(25);

pub(crate) struct RawPage {
    start_skip: u64,
    response_bytes: u64,
    matched_count: Option<u64>,
    records: Vec<Value>,
    next_cursor: Option<String>,
    next_skip: Option<u64>,
}

pub(crate) struct ODataHttpEngine {
    endpoint: Url,
    client: Client,
    runtime: Runtime,
    network_policy: ProviderNetworkPolicy,
    route_use: RouteUse,
    timeout: Duration,
    /// On-failure upstream status probe seat. The production catalogue client
    /// carries the reviewed CDSE adapter; loopback test engines stay disabled
    /// unless a test injects a loopback adapter explicitly.
    upstream_status: crate::diagnostics::UpstreamStatusProbe,
}

/// Classifies a CDSE OData transport failure error into the shared on-failure
/// probe gate. Timeouts and transport failures qualify; cancellations and
/// bounded body/shape errors do not.
fn classify_odata_transport_failure(
    error: &ContractError,
) -> crate::diagnostics::UpstreamFailureKind {
    use crate::diagnostics::UpstreamFailureKind;
    match error.code.as_str() {
        "CDSE_ODATA_TIMEOUT" => UpstreamFailureKind::Timeout,
        "CDSE_ODATA_HTTP_FAILURE"
            if error.debug_context.get("reason").and_then(Value::as_str) == Some("transport") =>
        {
            UpstreamFailureKind::DnsFailure
        }
        "CDSE_ODATA_CANCELLED" => UpstreamFailureKind::Cancelled,
        _ => UpstreamFailureKind::Other,
    }
}

pub(crate) fn odata_error(code: &str, message: &str, reason: &str) -> ContractError {
    ContractError::new(
        code,
        message,
        Map::from_iter([("reason".to_string(), Value::String(reason.to_string()))]),
    )
    .expect("bounded OData context is safe")
}

/// Find `(last_emitted_idx, first_unemitted_match_idx)` when `records` contains
/// at least `target` unique products intersecting `exact_aoi`.
///
/// Resuming from `initial_skip + first_unemitted_match_idx` (or `records.len()`
/// when no surplus match is buffered) prevents skipping surplus matches that
/// arrived on the same upstream page that fulfilled `target`.
fn exact_page_cut_offsets(
    records: &[Value],
    facts: &super::query::Sentinel2SearchFacts,
    exact_aoi: &crate::catalog::spatial::PreparedCatalogueAoi,
    target: usize,
) -> Option<(usize, Option<usize>)> {
    if target == 0 {
        return None;
    }
    let mut seen_by_id = HashMap::<String, ProviderProduct>::new();
    let mut matched_ids = HashSet::<String>::new();
    let mut last_emitted_idx = None;
    let mut first_unemitted_match_idx = None;

    for (idx, record) in records.iter().enumerate() {
        let Ok(product) = map_odata_record_value(record, facts) else {
            continue;
        };
        if let Some(existing) = seen_by_id.get(&product.product_id) {
            if existing != &product {
                // Defer UUID conflict handling to map_odata_records_with_aoi.
                continue;
            }
            continue;
        }
        let intersects = product
            .footprint_geojson
            .as_ref()
            .is_some_and(|footprint| exact_aoi.intersects_footprint(footprint));
        let pid = product.product_id.clone();
        seen_by_id.insert(pid.clone(), product);
        if !intersects {
            continue;
        }
        if matched_ids.insert(pid) {
            if last_emitted_idx.is_none() {
                if matched_ids.len() == target {
                    last_emitted_idx = Some(idx);
                }
            } else {
                first_unemitted_match_idx = Some(idx);
                break;
            }
        }
    }

    last_emitted_idx.map(|last| (last, first_unemitted_match_idx))
}

impl ODataHttpEngine {
    pub(crate) fn new(
        endpoint: Url,
        timeout: Duration,
        network_policy: ProviderNetworkPolicy,
    ) -> ProviderResult<Self> {
        Self::new_for_route(endpoint, timeout, network_policy, RouteUse::OfflineFixture)
    }

    pub(crate) fn new_for_route(
        endpoint: Url,
        timeout: Duration,
        network_policy: ProviderNetworkPolicy,
        route_use: RouteUse,
    ) -> ProviderResult<Self> {
        let mut client = Client::builder()
            .timeout(timeout)
            .tcp_nodelay(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false);
        if endpoint.scheme() == "http"
            && endpoint
                .host_str()
                .and_then(|host| host.parse::<std::net::IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback())
        {
            client = client.tls_built_in_root_certs(false);
        }
        let client = crate::network_proxy::async_builder_with_proxy(client, network_policy.route())
            .build()
            .map_err(|_| {
                odata_error(
                    "CDSE_ODATA_ENDPOINT_INVALID",
                    "OData 客户端初始化失败",
                    "client",
                )
            })?;
        let runtime = RuntimeBuilder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| {
                odata_error(
                    "CDSE_ODATA_ENDPOINT_INVALID",
                    "OData 客户端初始化失败",
                    "runtime",
                )
            })?;
        Ok(Self {
            endpoint,
            client,
            runtime,
            network_policy,
            route_use,
            timeout,
            upstream_status: crate::diagnostics::UpstreamStatusProbe::disabled(),
        })
    }

    /// Injects an explicit on-failure upstream status probe seat (production
    /// wiring or loopback tests).
    #[doc(hidden)]
    pub(crate) fn with_upstream_status_probe(
        mut self,
        probe: crate::diagnostics::UpstreamStatusProbe,
    ) -> Self {
        self.upstream_status = probe;
        self
    }

    pub(crate) const fn network_policy(&self) -> ProviderNetworkPolicy {
        self.network_policy
    }

    pub(crate) fn search_page(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &dyn Fn() -> bool,
    ) -> ProviderResult<CatalogSearchResponse> {
        let query = &insar_core::clamp_catalogue_search_query(query);
        let mut current = query.clone();
        let mut request = build_odata_request_for_use(&current, self.route_use)?;
        let exact_aoi = current
            .aoi_geojson
            .as_ref()
            .filter(|aoi| {
                !crate::catalog::spatial::is_single_convex_le5_non_antimeridian_geojson(aoi)
            })
            .and_then(crate::catalog::spatial::PreparedCatalogueAoi::from_geojson);
        let Some(exact_aoi) = exact_aoi else {
            let page = self.fetch_raw_page(&current, &request, cancelled)?;
            if current.cursor.is_none() && page.matched_count.is_none() {
                return Err(odata_error(
                    "CDSE_ODATA_PAGE_INVALID",
                    "Sentinel-2 OData 首页缺少匹配总数",
                    "matched_count",
                ));
            }
            if page.next_skip.is_some_and(|skip| {
                page.start_skip.checked_add(page.records.len() as u64) != Some(skip)
            }) {
                return Err(odata_error(
                    "CDSE_ODATA_CURSOR_UNTRUSTED",
                    "Sentinel-2 续页偏移未连续推进",
                    "skip_progress",
                ));
            }
            let next_cursor = page.next_cursor;
            let page = ODataPage {
                matched_count: page.matched_count,
                next_link: None,
                value: page.records,
            };
            return map_odata_page(page, request.facts(), next_cursor);
        };

        let facts = request.facts().clone();
        let initial_skip = request.current_skip();
        let mut records = Vec::new();
        let mut expected_matched_count = None;
        let mut pages_loaded = 0_usize;
        let mut seen_cursors = current.cursor.clone().into_iter().collect::<HashSet<_>>();

        loop {
            if pages_loaded >= CDSE_SENTINEL2_MAX_PAGES {
                return Err(odata_error(
                    "CDSE_ODATA_PAGE_BUDGET_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全分页上限",
                    "page_budget",
                ));
            }
            if records.len() as u64 >= CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                return Err(odata_error(
                    "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全记录上限",
                    "record_budget",
                ));
            }
            let page = self.fetch_raw_page(&current, &request, cancelled)?;
            let page_count = page.matched_count;
            let expected = match expected_matched_count {
                None => {
                    if current.cursor.is_none() && page_count.is_none() {
                        return Err(odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 首页缺少匹配总数",
                            "matched_count",
                        ));
                    }
                    page_count
                }
                Some(expected) => {
                    if page_count.is_some_and(|actual| actual != expected) {
                        return Err(odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 页面匹配总数不一致",
                            "matched_count",
                        ));
                    }
                    Some(expected)
                }
            };
            expected_matched_count = expected;
            if page.next_skip.is_some_and(|skip| {
                page.start_skip.checked_add(page.records.len() as u64) != Some(skip)
            }) {
                return Err(odata_error(
                    "CDSE_ODATA_CURSOR_UNTRUSTED",
                    "Sentinel-2 续页偏移未连续推进",
                    "skip_progress",
                ));
            }
            let loaded_after_page = initial_skip
                .checked_add(records.len() as u64)
                .and_then(|value| value.checked_add(page.records.len() as u64))
                .ok_or_else(|| {
                    odata_error(
                        "CDSE_ODATA_PAGE_INVALID",
                        "Sentinel-2 OData 页面偏移无效",
                        "loaded_skip_overflow",
                    )
                })?;
            if page.records.is_empty() && page.next_cursor.is_some() {
                return Err(odata_error(
                    "CDSE_ODATA_CURSOR_UNTRUSTED",
                    "Sentinel-2 OData 空页不能继续分页",
                    "empty_page",
                ));
            }
            records.extend(page.records);
            pages_loaded += 1;
            if records.len() as u64 > CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                return Err(odata_error(
                    "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全记录上限",
                    "record_budget",
                ));
            }
            match page.next_cursor {
                None => {
                    if let Some(target) = facts.result_limit {
                        if let Some((last_emitted_idx, Some(next_unemitted_idx))) =
                            exact_page_cut_offsets(&records, &facts, &exact_aoi, target as usize)
                        {
                            let resume_offset = initial_skip
                                .checked_add(next_unemitted_idx as u64)
                                .ok_or_else(|| {
                                    odata_error(
                                        "CDSE_ODATA_PAGE_INVALID",
                                        "Sentinel-2 OData 页面偏移无效",
                                        "resume_skip_overflow",
                                    )
                                })?;
                            let resume_url =
                                request.url_for_skip(&self.endpoint, resume_offset, true)?;
                            let resume_cursor =
                                wrap_continuation(request.fingerprint(), &resume_url)?;
                            return super::odata_mapper::map_odata_records_with_aoi(
                                &records[..=last_emitted_idx],
                                &facts,
                                expected_matched_count,
                                Some(resume_cursor),
                                pages_loaded as u64,
                                false,
                                Some(&exact_aoi),
                            );
                        }
                    }
                    let remote_exhausted = expected
                        .map(|total| loaded_after_page == total)
                        .unwrap_or(true);
                    return super::odata_mapper::map_odata_records_with_aoi(
                        &records,
                        &facts,
                        expected_matched_count,
                        None,
                        pages_loaded as u64,
                        remote_exhausted,
                        Some(&exact_aoi),
                    );
                }
                Some(cursor) => {
                    if let Some(target) = facts.result_limit {
                        if let Some((last_emitted_idx, next_unemitted_opt)) =
                            exact_page_cut_offsets(&records, &facts, &exact_aoi, target as usize)
                        {
                            let resume_idx = next_unemitted_opt.unwrap_or(records.len());
                            let resume_offset =
                                initial_skip.checked_add(resume_idx as u64).ok_or_else(|| {
                                    odata_error(
                                        "CDSE_ODATA_PAGE_INVALID",
                                        "Sentinel-2 OData 页面偏移无效",
                                        "resume_skip_overflow",
                                    )
                                })?;
                            let resume_url =
                                request.url_for_skip(&self.endpoint, resume_offset, true)?;
                            let resume_cursor =
                                wrap_continuation(request.fingerprint(), &resume_url)?;
                            match super::odata_mapper::map_odata_records_with_aoi(
                                &records[..=last_emitted_idx],
                                &facts,
                                expected_matched_count,
                                Some(resume_cursor),
                                pages_loaded as u64,
                                false,
                                Some(&exact_aoi),
                            ) {
                                Ok(resp) if resp.products.len() as u64 >= target => {
                                    return Ok(resp);
                                }
                                Ok(_) => {}
                                Err(err) if err.code == "CDSE_ODATA_WORKING_SET_INCOMPLETE" => {}
                                Err(err) => return Err(err),
                            }
                        }
                    }
                    if !seen_cursors.insert(cursor.clone()) {
                        return Err(odata_error(
                            "CDSE_ODATA_CURSOR_UNTRUSTED",
                            "Sentinel-2 OData 续页地址重复",
                            "cursor_cycle",
                        ));
                    }
                    if expected.is_some_and(|total| loaded_after_page >= total)
                        || page.next_skip != Some(loaded_after_page)
                    {
                        return Err(odata_error(
                            "CDSE_ODATA_CURSOR_UNTRUSTED",
                            "Sentinel-2 OData 续页超出匹配总数",
                            "matched_count_closure",
                        ));
                    }
                    current.cursor = Some(cursor);
                    request = build_odata_request_for_use(&current, self.route_use)?;
                    if cancelled() {
                        return Err(odata_error(
                            "CDSE_ODATA_CANCELLED",
                            "Sentinel-2 OData 查询已取消",
                            "between_pages",
                        ));
                    }
                }
            }
        }
    }

    pub(crate) fn search_all(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &dyn Fn() -> bool,
    ) -> ProviderResult<CatalogSearchResponse> {
        let query = &insar_core::clamp_catalogue_search_query(query);
        let mut current = query.clone();
        let started = std::time::Instant::now();
        if crate::cdse::query::requires_compact_aoi_transport(&current, self.route_use) {
            return self.search_spatial_all(query, cancelled, started);
        }
        let mut request = match build_odata_request_for_use(&current, self.route_use) {
            Ok(request) => request,
            Err(error) if spatial_search::can_replan(query, &error) => {
                return self.search_spatial_all(query, cancelled, started);
            }
            Err(error) => return Err(error),
        };
        let exact_aoi = current
            .aoi_geojson
            .as_ref()
            .filter(|aoi| {
                !crate::catalog::spatial::is_single_convex_le5_non_antimeridian_geojson(aoi)
            })
            .and_then(crate::catalog::spatial::PreparedCatalogueAoi::from_geojson);
        let facts = request.facts().clone();
        if self.route_use == RouteUse::Production && current.cursor.is_none() {
            if let Some(target) = facts
                .result_limit
                .filter(|t| *t > crate::cdse::query::CDSE_SENTINEL2_MAX_PAGE_SIZE)
            {
                return self.search_all_production_concurrent(
                    &request,
                    &facts,
                    target,
                    exact_aoi.as_ref(),
                    cancelled,
                );
            }
        }
        let initial_skip = request.current_skip();
        let mut records = Vec::new();
        let mut expected_matched_count = None;
        let mut pages_loaded = 0_usize;
        let mut seen_cursors = current.cursor.clone().into_iter().collect::<HashSet<_>>();

        loop {
            if pages_loaded >= CDSE_SENTINEL2_MAX_PAGES {
                return Err(odata_error(
                    "CDSE_ODATA_PAGE_BUDGET_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全分页上限",
                    "page_budget",
                ));
            }
            if records.len() as u64 >= CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                return Err(odata_error(
                    "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全记录上限",
                    "record_budget",
                ));
            }
            let page = self.fetch_raw_page(&current, &request, cancelled)?;
            let page_count = page.matched_count;
            let expected = match expected_matched_count {
                None => page_count.ok_or_else(|| {
                    odata_error(
                        "CDSE_ODATA_PAGE_INVALID",
                        "Sentinel-2 OData 首页缺少匹配总数",
                        "matched_count",
                    )
                })?,
                Some(expected) => {
                    if page_count.is_some_and(|actual| actual != expected) {
                        return Err(odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 页面匹配总数不一致",
                            "matched_count",
                        ));
                    }
                    expected
                }
            };
            expected_matched_count = Some(expected);
            let loaded_after_page = initial_skip
                .checked_add(records.len() as u64)
                .and_then(|value| value.checked_add(page.records.len() as u64))
                .ok_or_else(|| {
                    odata_error(
                        "CDSE_ODATA_PAGE_INVALID",
                        "Sentinel-2 OData 页面偏移无效",
                        "loaded_skip_overflow",
                    )
                })?;
            if page.start_skip != request.current_skip() {
                return Err(odata_error(
                    "CDSE_ODATA_PAGE_INVALID",
                    "Sentinel-2 OData 页面匹配总数无效",
                    "matched_count_progress",
                ));
            }
            if page.records.is_empty() && page.next_cursor.is_some() {
                return Err(odata_error(
                    "CDSE_ODATA_CURSOR_UNTRUSTED",
                    "Sentinel-2 OData 空页不能继续分页",
                    "empty_page",
                ));
            }
            records.extend(page.records);
            pages_loaded += 1;
            if records.len() as u64 > CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                return Err(odata_error(
                    "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全记录上限",
                    "record_budget",
                ));
            }
            match page.next_cursor {
                None => {
                    let limit_reached = facts.result_limit.is_some_and(|target| {
                        let enough = if exact_aoi.is_some() {
                            super::odata_mapper::map_odata_records_with_aoi(
                                &records,
                                &facts,
                                expected_matched_count,
                                None,
                                pages_loaded as u64,
                                false,
                                exact_aoi.as_ref(),
                            )
                            .is_ok_and(|resp| resp.products.len() as u64 >= target)
                        } else {
                            records.len() as u64 >= target
                        };
                        enough && loaded_after_page < expected
                    });
                    if loaded_after_page != expected && !limit_reached {
                        return Err(odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 缺少必要续页",
                            "matched_count_closure",
                        ));
                    }
                    return super::odata_mapper::map_odata_records_with_aoi(
                        &records,
                        &facts,
                        expected_matched_count,
                        None,
                        pages_loaded as u64,
                        loaded_after_page == expected,
                        exact_aoi.as_ref(),
                    );
                }
                Some(cursor) => {
                    if let Some(target) = facts.result_limit {
                        if let Ok(resp) = super::odata_mapper::map_odata_records_with_aoi(
                            &records,
                            &facts,
                            expected_matched_count,
                            None,
                            pages_loaded as u64,
                            false,
                            exact_aoi.as_ref(),
                        ) {
                            if resp.products.len() as u64 >= target {
                                return Ok(resp);
                            }
                        }
                    }
                    if !seen_cursors.insert(cursor.clone()) {
                        return Err(odata_error(
                            "CDSE_ODATA_CURSOR_UNTRUSTED",
                            "Sentinel-2 OData 续页地址重复",
                            "cursor_cycle",
                        ));
                    }
                    if page.next_skip != Some(loaded_after_page) || loaded_after_page >= expected {
                        return Err(odata_error(
                            "CDSE_ODATA_CURSOR_UNTRUSTED",
                            "Sentinel-2 OData 续页超出匹配总数",
                            "matched_count_closure",
                        ));
                    }
                    current.cursor = Some(cursor);
                    request = build_odata_request_for_use(&current, self.route_use)?;
                    if cancelled() {
                        return Err(odata_error(
                            "CDSE_ODATA_CANCELLED",
                            "Sentinel-2 OData 查询已取消",
                            "between_pages",
                        ));
                    }
                }
            }
        }
    }

    fn search_all_production_concurrent(
        &self,
        request: &ODataRequest,
        facts: &super::query::Sentinel2SearchFacts,
        target: u64,
        exact_aoi: Option<&crate::catalog::spatial::PreparedCatalogueAoi>,
        cancelled: &dyn Fn() -> bool,
    ) -> ProviderResult<CatalogSearchResponse> {
        let page_size = crate::cdse::query::CDSE_SENTINEL2_MAX_PAGE_SIZE;
        let mut records = Vec::new();
        let mut expected_matched_count = None;
        let mut pages_loaded = 0_usize;
        let mut base_skip = 0_u64;

        loop {
            if pages_loaded >= CDSE_SENTINEL2_MAX_PAGES {
                return Err(odata_error(
                    "CDSE_ODATA_PAGE_BUDGET_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全分页上限",
                    "page_budget",
                ));
            }
            if records.len() as u64 >= CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                return Err(odata_error(
                    "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全记录上限",
                    "record_budget",
                ));
            }
            let wave_goal = match expected_matched_count {
                None => target,
                Some(expected) => target.min(expected).saturating_sub(records.len() as u64),
            };
            let wave = wave_goal.div_ceil(100).clamp(1, 3) as usize;
            let wave_len = wave.min(CDSE_SENTINEL2_MAX_PAGES - pages_loaded);
            let skips: Vec<(u64, bool)> = (0..wave_len)
                .map(|k| {
                    let skip = base_skip + (k as u64) * page_size;
                    let include_count = base_skip == 0 && k == 0;
                    (skip, include_count)
                })
                .collect();
            let wave_pages = self.fetch_concurrent_skip_wave(
                request,
                &skips,
                cancelled,
                self.timeout,
                MAX_RESPONSE_BYTES,
            )?;

            for ((skip, _), (page, _)) in skips.into_iter().zip(wave_pages) {
                let expected = match expected_matched_count {
                    None => page.matched_count.ok_or_else(|| {
                        odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 首页缺少匹配总数",
                            "matched_count",
                        )
                    })?,
                    Some(expected) => {
                        if page.matched_count.is_some_and(|actual| actual != expected) {
                            return Err(odata_error(
                                "CDSE_ODATA_PAGE_INVALID",
                                "Sentinel-2 OData 页面匹配总数不一致",
                                "matched_count",
                            ));
                        }
                        expected
                    }
                };
                expected_matched_count = Some(expected);

                let loaded_after_page =
                    skip.checked_add(page.value.len() as u64).ok_or_else(|| {
                        odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 页面偏移无效",
                            "loaded_skip_overflow",
                        )
                    })?;
                if loaded_after_page > expected {
                    return Err(odata_error(
                        "CDSE_ODATA_PAGE_INVALID",
                        "Sentinel-2 OData 页面匹配总数无效",
                        "matched_count_progress",
                    ));
                }
                if page.value.is_empty() && page.next_link.is_some() {
                    return Err(odata_error(
                        "CDSE_ODATA_CURSOR_UNTRUSTED",
                        "Sentinel-2 OData 空页不能继续分页",
                        "empty_page",
                    ));
                }
                let next_skip = match page.next_link.as_deref() {
                    None => None,
                    Some(raw_link) => Some(
                        request.validate_next_link_skip_for_endpoint(&self.endpoint, raw_link)?,
                    ),
                };
                records.extend(page.value);
                pages_loaded += 1;
                if records.len() as u64 > CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                    return Err(odata_error(
                        "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                        "Sentinel-2 OData 查询超过安全记录上限",
                        "record_budget",
                    ));
                }
                match next_skip {
                    None => {
                        let limit_reached = if exact_aoi.is_some() {
                            super::odata_mapper::map_odata_records_with_aoi(
                                &records,
                                facts,
                                expected_matched_count,
                                None,
                                pages_loaded as u64,
                                false,
                                exact_aoi,
                            )
                            .is_ok_and(|resp| resp.products.len() as u64 >= target)
                                && loaded_after_page < expected
                        } else {
                            records.len() as u64 >= target && loaded_after_page < expected
                        };
                        if loaded_after_page != expected && !limit_reached {
                            return Err(odata_error(
                                "CDSE_ODATA_PAGE_INVALID",
                                "Sentinel-2 OData 缺少必要续页",
                                "matched_count_closure",
                            ));
                        }
                        return super::odata_mapper::map_odata_records_with_aoi(
                            &records,
                            facts,
                            expected_matched_count,
                            None,
                            pages_loaded as u64,
                            loaded_after_page == expected,
                            exact_aoi,
                        );
                    }
                    Some(next_skip) => {
                        if let Ok(resp) = super::odata_mapper::map_odata_records_with_aoi(
                            &records,
                            facts,
                            expected_matched_count,
                            None,
                            pages_loaded as u64,
                            false,
                            exact_aoi,
                        ) {
                            if resp.products.len() as u64 >= target {
                                return Ok(resp);
                            }
                        }
                        if next_skip != loaded_after_page || loaded_after_page >= expected {
                            return Err(odata_error(
                                "CDSE_ODATA_CURSOR_UNTRUSTED",
                                "Sentinel-2 OData 续页超出匹配总数",
                                "matched_count_closure",
                            ));
                        }
                    }
                }
            }

            if cancelled() {
                return Err(odata_error(
                    "CDSE_ODATA_CANCELLED",
                    "Sentinel-2 OData 查询已取消",
                    "between_pages",
                ));
            }
            base_skip += (wave_len as u64) * page_size;
        }
    }

    pub(crate) fn search_streaming<S, P>(
        &self,
        query: &CatalogSearchQuery,
        cancelled: &dyn Fn() -> bool,
        sink: &mut S,
        progress: &P,
    ) -> ProviderResult<(CatalogCollectionDescriptor, CatalogSearchStats)>
    where
        S: FnMut(&[ProviderProduct]) -> ProviderResult<()>,
        P: Fn(crate::asf::catalog_client::CatalogSearchProviderProgress),
    {
        let query = &insar_core::clamp_catalogue_search_query(query);
        let mut current = query.clone();
        let started = Instant::now();
        if crate::cdse::query::requires_compact_aoi_transport(&current, self.route_use) {
            return Err(ContractError::new(
                "STAC_RESPONSE_INVALID",
                "Sentinel-2 OData 分块空间检索需要完整结果归并排序",
                Map::from_iter([(
                    "reason".to_owned(),
                    Value::String("streaming_cap_order".to_owned()),
                )]),
            )
            .expect("streaming_cap_order context is safe"));
        }
        let mut request = match build_odata_request_for_use(&current, self.route_use) {
            Ok(request) => request,
            Err(error) if spatial_search::can_replan(query, &error) => {
                return Err(ContractError::new(
                    "STAC_RESPONSE_INVALID",
                    "Sentinel-2 OData 分块空间检索需要完整结果归并排序",
                    Map::from_iter([(
                        "reason".to_owned(),
                        Value::String("streaming_cap_order".to_owned()),
                    )]),
                )
                .expect("streaming_cap_order context is safe"));
            }
            Err(error) => return Err(error),
        };
        let exact_aoi = current
            .aoi_geojson
            .as_ref()
            .filter(|aoi| {
                !crate::catalog::spatial::is_single_convex_le5_non_antimeridian_geojson(aoi)
            })
            .and_then(crate::catalog::spatial::PreparedCatalogueAoi::from_geojson);
        let facts = request.facts().clone();
        let page_size = crate::cdse::query::CDSE_SENTINEL2_MAX_PAGE_SIZE;

        if self.route_use == RouteUse::Production && current.cursor.is_none() {
            if let Some(target) = facts.result_limit.filter(|t| *t > page_size) {
                return self.search_streaming_production_concurrent(
                    &request,
                    &facts,
                    target,
                    exact_aoi.as_ref(),
                    cancelled,
                    started,
                    sink,
                    progress,
                );
            }
        }

        let initial_skip = request.current_skip();
        let mut fetched_record_count = 0_u64;
        let mut mapped_record_count = 0_u64;
        let mut exact_duplicate_record_count = 0_u64;
        let mut expected_matched_count = None;
        let mut pages_loaded = 0_usize;
        let mut seen_cursors = current.cursor.clone().into_iter().collect::<HashSet<_>>();
        let mut admitted_by_id = HashMap::<String, ProviderProduct>::new();
        let mut exact_matched_ids = HashSet::<String>::new();
        let mut item_errors = Vec::new();
        let mut returned_count = 0_u64;

        loop {
            if pages_loaded >= CDSE_SENTINEL2_MAX_PAGES {
                return Err(odata_error(
                    "CDSE_ODATA_PAGE_BUDGET_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全分页上限",
                    "page_budget",
                ));
            }
            if fetched_record_count >= CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                return Err(odata_error(
                    "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全记录上限",
                    "record_budget",
                ));
            }
            let page = self.fetch_raw_page(&current, &request, cancelled)?;
            let page_count = page.matched_count;
            let expected = match expected_matched_count {
                None => page_count.ok_or_else(|| {
                    odata_error(
                        "CDSE_ODATA_PAGE_INVALID",
                        "Sentinel-2 OData 首页缺少匹配总数",
                        "matched_count",
                    )
                })?,
                Some(expected) => {
                    if page_count.is_some_and(|actual| actual != expected) {
                        return Err(odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 页面匹配总数不一致",
                            "matched_count",
                        ));
                    }
                    expected
                }
            };
            expected_matched_count = Some(expected);
            let loaded_after_page = initial_skip
                .checked_add(fetched_record_count)
                .and_then(|value| value.checked_add(page.records.len() as u64))
                .ok_or_else(|| {
                    odata_error(
                        "CDSE_ODATA_PAGE_INVALID",
                        "Sentinel-2 OData 页面偏移无效",
                        "loaded_skip_overflow",
                    )
                })?;
            if page.start_skip != request.current_skip() {
                return Err(odata_error(
                    "CDSE_ODATA_PAGE_INVALID",
                    "Sentinel-2 OData 页面匹配总数无效",
                    "matched_count_progress",
                ));
            }
            if page.records.is_empty() && page.next_cursor.is_some() {
                return Err(odata_error(
                    "CDSE_ODATA_CURSOR_UNTRUSTED",
                    "Sentinel-2 OData 空页不能继续分页",
                    "empty_page",
                ));
            }
            fetched_record_count = fetched_record_count.saturating_add(page.records.len() as u64);
            pages_loaded += 1;
            if fetched_record_count > CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                return Err(odata_error(
                    "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全记录上限",
                    "record_budget",
                ));
            }

            let mut page_admitted = Vec::with_capacity(page.records.len());
            for record in &page.records {
                match map_odata_record_value(record, &facts) {
                    Ok(product) => {
                        if let Some(existing) = admitted_by_id.get(&product.product_id) {
                            if existing == &product {
                                mapped_record_count += 1;
                                exact_duplicate_record_count += 1;
                            } else {
                                item_errors.push(odata_error(
                                    "CDSE_ODATA_UUID_CONFLICT",
                                    "Sentinel-2 OData UUID 存在冲突记录",
                                    "conflicting_authoritative_fields",
                                ));
                            }
                        } else {
                            mapped_record_count += 1;
                            let intersects = exact_aoi.as_ref().is_none_or(|aoi| {
                                product
                                    .footprint_geojson
                                    .as_ref()
                                    .is_some_and(|footprint| aoi.intersects_footprint(footprint))
                            });
                            admitted_by_id.insert(product.product_id.clone(), product.clone());
                            if intersects {
                                exact_matched_ids.insert(product.product_id.clone());
                                if facts
                                    .result_limit
                                    .is_none_or(|limit| returned_count < limit)
                                {
                                    returned_count += 1;
                                    page_admitted.push(product);
                                }
                            }
                        }
                    }
                    Err(err) => item_errors.push(err),
                }
            }
            if !item_errors.is_empty() {
                return Err(item_errors.remove(0));
            }

            let remote_exhausted = match page.next_cursor.as_deref() {
                None => {
                    let limit_reached = facts.result_limit.is_some_and(|target| {
                        exact_matched_ids.len() as u64 >= target && loaded_after_page < expected
                    });
                    if loaded_after_page != expected && !limit_reached {
                        return Err(odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 缺少必要续页",
                            "matched_count_closure",
                        ));
                    }
                    Some(loaded_after_page == expected)
                }
                Some(_)
                    if facts
                        .result_limit
                        .is_some_and(|target| exact_matched_ids.len() as u64 >= target) =>
                {
                    Some(false)
                }
                Some(_) => None,
            };

            if !page_admitted.is_empty() {
                sink(&page_admitted)?;
            }
            progress(crate::asf::catalog_client::CatalogSearchProviderProgress {
                provider_request_count: pages_loaded as u64,
                transport_part_count: 1,
                raw_fetched_count: fetched_record_count,
                mapped_count: mapped_record_count,
                exact_matched_count: exact_matched_ids.len() as u64,
                unique_admitted_count: returned_count,
                requested_limit: facts.result_limit,
                remote_total: expected_matched_count,
                elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            });

            if let Some(exhausted) = remote_exhausted {
                let unique_count = admitted_by_id.len() as u64;
                let exact_matched_count = exact_matched_ids.len() as u64;
                let working_set_satisfied = facts
                    .result_limit
                    .map(|target| exact_matched_count >= target || exhausted)
                    .unwrap_or(exhausted);
                if !working_set_satisfied {
                    return Err(odata_error(
                        "CDSE_ODATA_WORKING_SET_INCOMPLETE",
                        "Sentinel-2 OData 未完成请求结果集",
                        "working_set",
                    ));
                }
                let stats = CatalogSearchStats {
                    requested_limit: facts.result_limit,
                    matched_count: expected_matched_count,
                    request_count: pages_loaded as u64,
                    transport_part_count: 1,
                    fetched_record_count,
                    mapped_record_count,
                    profile_filtered_record_count: 0,
                    exact_duplicate_record_count,
                    unique_provider_product_count: unique_count,
                    exact_matched_count,
                    returned_count,
                    remote_exhausted: exhausted,
                    working_set_satisfied,
                    elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    truncated: false,
                };
                return Ok((sentinel2_collection_descriptor(&facts), stats));
            }

            let cursor = page.next_cursor.expect("non-terminal page has cursor");
            if !seen_cursors.insert(cursor.clone()) {
                return Err(odata_error(
                    "CDSE_ODATA_CURSOR_UNTRUSTED",
                    "Sentinel-2 OData 续页地址重复",
                    "cursor_cycle",
                ));
            }
            if page.next_skip != Some(loaded_after_page) || loaded_after_page >= expected {
                return Err(odata_error(
                    "CDSE_ODATA_CURSOR_UNTRUSTED",
                    "Sentinel-2 OData 续页超出匹配总数",
                    "matched_count_closure",
                ));
            }
            current.cursor = Some(cursor);
            request = build_odata_request_for_use(&current, self.route_use)?;
            if cancelled() {
                return Err(odata_error(
                    "CDSE_ODATA_CANCELLED",
                    "Sentinel-2 OData 查询已取消",
                    "between_pages",
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn search_streaming_production_concurrent<S, P>(
        &self,
        request: &ODataRequest,
        facts: &super::query::Sentinel2SearchFacts,
        target: u64,
        exact_aoi: Option<&crate::catalog::spatial::PreparedCatalogueAoi>,
        cancelled: &dyn Fn() -> bool,
        started: Instant,
        sink: &mut S,
        progress: &P,
    ) -> ProviderResult<(CatalogCollectionDescriptor, CatalogSearchStats)>
    where
        S: FnMut(&[ProviderProduct]) -> ProviderResult<()>,
        P: Fn(crate::asf::catalog_client::CatalogSearchProviderProgress),
    {
        let page_size = crate::cdse::query::CDSE_SENTINEL2_MAX_PAGE_SIZE;
        let mut fetched_record_count = 0_u64;
        let mut mapped_record_count = 0_u64;
        let mut exact_duplicate_record_count = 0_u64;
        let mut expected_matched_count = None;
        let mut pages_loaded = 0_usize;
        let mut base_skip = 0_u64;
        let mut admitted_by_id = HashMap::<String, ProviderProduct>::new();
        let mut exact_matched_ids = HashSet::<String>::new();
        let mut returned_count = 0_u64;
        let mut item_errors = Vec::new();

        loop {
            if pages_loaded >= CDSE_SENTINEL2_MAX_PAGES {
                return Err(odata_error(
                    "CDSE_ODATA_PAGE_BUDGET_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全分页上限",
                    "page_budget",
                ));
            }
            if fetched_record_count >= CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                return Err(odata_error(
                    "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                    "Sentinel-2 OData 查询超过安全记录上限",
                    "record_budget",
                ));
            }
            let wave_goal = match expected_matched_count {
                None => target,
                Some(expected) => target
                    .min(expected)
                    .saturating_sub(exact_matched_ids.len() as u64),
            };
            let wave = wave_goal.div_ceil(100).clamp(1, 3) as usize;
            let wave_len = wave.min(CDSE_SENTINEL2_MAX_PAGES - pages_loaded);
            let skips: Vec<(u64, bool)> = (0..wave_len)
                .map(|k| {
                    let skip = base_skip + (k as u64) * page_size;
                    let include_count = base_skip == 0 && k == 0;
                    (skip, include_count)
                })
                .collect();
            let wave_pages = self.fetch_concurrent_skip_wave(
                request,
                &skips,
                cancelled,
                self.timeout,
                MAX_RESPONSE_BYTES,
            )?;

            for ((skip, _), (page, _)) in skips.into_iter().zip(wave_pages) {
                let expected = match expected_matched_count {
                    None => page.matched_count.ok_or_else(|| {
                        odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 首页缺少匹配总数",
                            "matched_count",
                        )
                    })?,
                    Some(expected) => {
                        if page.matched_count.is_some_and(|actual| actual != expected) {
                            return Err(odata_error(
                                "CDSE_ODATA_PAGE_INVALID",
                                "Sentinel-2 OData 页面匹配总数不一致",
                                "matched_count",
                            ));
                        }
                        expected
                    }
                };
                expected_matched_count = Some(expected);

                let loaded_after_page =
                    skip.checked_add(page.value.len() as u64).ok_or_else(|| {
                        odata_error(
                            "CDSE_ODATA_PAGE_INVALID",
                            "Sentinel-2 OData 页面偏移无效",
                            "loaded_skip_overflow",
                        )
                    })?;
                if loaded_after_page > expected {
                    return Err(odata_error(
                        "CDSE_ODATA_PAGE_INVALID",
                        "Sentinel-2 OData 页面匹配总数无效",
                        "matched_count_progress",
                    ));
                }
                if page.value.is_empty() && page.next_link.is_some() {
                    return Err(odata_error(
                        "CDSE_ODATA_CURSOR_UNTRUSTED",
                        "Sentinel-2 OData 空页不能继续分页",
                        "empty_page",
                    ));
                }
                let next_skip = match page.next_link.as_deref() {
                    None => None,
                    Some(raw_link) => Some(
                        request.validate_next_link_skip_for_endpoint(&self.endpoint, raw_link)?,
                    ),
                };
                fetched_record_count = fetched_record_count.saturating_add(page.value.len() as u64);
                pages_loaded += 1;
                if fetched_record_count > CDSE_SENTINEL2_MAX_LOADED_RECORDS {
                    return Err(odata_error(
                        "CDSE_ODATA_RESULT_LIMIT_EXCEEDED",
                        "Sentinel-2 OData 查询超过安全记录上限",
                        "record_budget",
                    ));
                }

                let mut page_admitted = Vec::with_capacity(page.value.len());
                for record in &page.value {
                    match map_odata_record_value(record, facts) {
                        Ok(product) => {
                            if let Some(existing) = admitted_by_id.get(&product.product_id) {
                                if existing == &product {
                                    mapped_record_count += 1;
                                    exact_duplicate_record_count += 1;
                                } else {
                                    item_errors.push(odata_error(
                                        "CDSE_ODATA_UUID_CONFLICT",
                                        "Sentinel-2 OData UUID 存在冲突记录",
                                        "conflicting_authoritative_fields",
                                    ));
                                }
                            } else {
                                mapped_record_count += 1;
                                let intersects = exact_aoi.is_none_or(|aoi| {
                                    product.footprint_geojson.as_ref().is_some_and(|footprint| {
                                        aoi.intersects_footprint(footprint)
                                    })
                                });
                                admitted_by_id.insert(product.product_id.clone(), product.clone());
                                if intersects {
                                    exact_matched_ids.insert(product.product_id.clone());
                                    if returned_count < target {
                                        returned_count += 1;
                                        page_admitted.push(product);
                                    }
                                }
                            }
                        }
                        Err(err) => item_errors.push(err),
                    }
                }
                if !item_errors.is_empty() {
                    return Err(item_errors.remove(0));
                }

                let done_exhausted = match next_skip {
                    None => {
                        let limit_reached = exact_matched_ids.len() as u64 >= target
                            && loaded_after_page < expected;
                        if loaded_after_page != expected && !limit_reached {
                            return Err(odata_error(
                                "CDSE_ODATA_PAGE_INVALID",
                                "Sentinel-2 OData 缺少必要续页",
                                "matched_count_closure",
                            ));
                        }
                        Some(loaded_after_page == expected)
                    }
                    Some(ns) => {
                        if exact_matched_ids.len() as u64 >= target {
                            Some(false)
                        } else if ns != loaded_after_page || loaded_after_page >= expected {
                            return Err(odata_error(
                                "CDSE_ODATA_CURSOR_UNTRUSTED",
                                "Sentinel-2 OData 续页超出匹配总数",
                                "matched_count_closure",
                            ));
                        } else {
                            None
                        }
                    }
                };

                if !page_admitted.is_empty() {
                    sink(&page_admitted)?;
                }
                progress(crate::asf::catalog_client::CatalogSearchProviderProgress {
                    provider_request_count: pages_loaded as u64,
                    transport_part_count: 1,
                    raw_fetched_count: fetched_record_count,
                    mapped_count: mapped_record_count,
                    exact_matched_count: exact_matched_ids.len() as u64,
                    unique_admitted_count: returned_count,
                    requested_limit: facts.result_limit,
                    remote_total: expected_matched_count,
                    elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                });

                if let Some(exhausted) = done_exhausted {
                    let unique_count = admitted_by_id.len() as u64;
                    let exact_matched_count = exact_matched_ids.len() as u64;
                    let working_set_satisfied = exact_matched_count >= target || exhausted;
                    if !working_set_satisfied {
                        return Err(odata_error(
                            "CDSE_ODATA_WORKING_SET_INCOMPLETE",
                            "Sentinel-2 OData 未完成请求结果集",
                            "working_set",
                        ));
                    }
                    let stats = CatalogSearchStats {
                        requested_limit: facts.result_limit,
                        matched_count: expected_matched_count,
                        request_count: pages_loaded as u64,
                        transport_part_count: 1,
                        fetched_record_count,
                        mapped_record_count,
                        profile_filtered_record_count: 0,
                        exact_duplicate_record_count,
                        unique_provider_product_count: unique_count,
                        exact_matched_count,
                        returned_count,
                        remote_exhausted: exhausted,
                        working_set_satisfied,
                        elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                        truncated: false,
                    };
                    return Ok((sentinel2_collection_descriptor(facts), stats));
                }
            }

            if cancelled() {
                return Err(odata_error(
                    "CDSE_ODATA_CANCELLED",
                    "Sentinel-2 OData 查询已取消",
                    "between_pages",
                ));
            }
            base_skip += (wave_len as u64) * page_size;
        }
    }

    pub(super) fn fetch_concurrent_skip_wave(
        &self,
        request: &ODataRequest,
        skips: &[(u64, bool)],
        cancelled: &dyn Fn() -> bool,
        timeout: Duration,
        max_response_bytes: u64,
    ) -> ProviderResult<Vec<(ODataPage, usize)>> {
        type SkipPageFuture<'a> = std::pin::Pin<
            Box<dyn std::future::Future<Output = ProviderResult<(ODataPage, usize)>> + 'a>,
        >;
        // Records the first qualifying wave failure. The blocking on-failure
        // probe must run after `block_on` returns: building or dropping a
        // `reqwest::blocking::Client` runtime inside an active Tokio context
        // panics ("Cannot drop a runtime in a context where blocking is not
        // allowed") and would stall the sibling futures in this wave.
        let failure = std::cell::Cell::new(None);
        let result = self.runtime.block_on(async {
            let mut futures: Vec<SkipPageFuture<'_>> = skips
                .iter()
                .map(|(skip, include_count)| {
                    Box::pin(self.fetch_skip_page_async(
                        request,
                        *skip,
                        *include_count,
                        cancelled,
                        timeout,
                        max_response_bytes,
                        &failure,
                    )) as _
                })
                .collect();
            let mut outputs: Vec<Option<(ODataPage, usize)>> =
                (0..futures.len()).map(|_| None).collect();
            std::future::poll_fn(|cx| {
                let mut all_ready = true;
                for (idx, fut) in futures.iter_mut().enumerate() {
                    if outputs[idx].is_none() {
                        match fut.as_mut().poll(cx) {
                            std::task::Poll::Ready(Ok(val)) => {
                                outputs[idx] = Some(val);
                            }
                            std::task::Poll::Ready(Err(err)) => {
                                return std::task::Poll::Ready(Err(err));
                            }
                            std::task::Poll::Pending => {
                                all_ready = false;
                            }
                        }
                    }
                }
                if all_ready {
                    let collected = outputs
                        .iter_mut()
                        .map(|slot| slot.take().expect("all futures ready"))
                        .collect();
                    std::task::Poll::Ready(Ok(collected))
                } else {
                    std::task::Poll::Pending
                }
            })
            .await
        });
        if let Some(kind) = failure.take() {
            // CDSE OData catalogue search is keyless; the scrubber still
            // redacts headers, userinfo and signed/secret query parameters.
            let _ = self.upstream_status.record_with_secrets(kind, &[]);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_skip_page_async(
        &self,
        request: &ODataRequest,
        skip: u64,
        include_count: bool,
        cancelled: &dyn Fn() -> bool,
        timeout: Duration,
        max_response_bytes: u64,
        failure: &std::cell::Cell<Option<crate::diagnostics::UpstreamFailureKind>>,
    ) -> ProviderResult<(ODataPage, usize)> {
        if cancelled() {
            return Err(odata_error(
                "CDSE_ODATA_CANCELLED",
                "Sentinel-2 OData 查询已取消",
                "before_request",
            ));
        }
        let url = request.url_for_skip(&self.endpoint, skip, include_count)?;
        let response = match self
            .fetch_response_async(url, cancelled, timeout, max_response_bytes)
            .await
        {
            Ok(response) => response,
            Err(error) => {
                let kind = classify_odata_transport_failure(&error);
                if kind.should_probe_upstream_status() {
                    failure.set(Some(kind));
                }
                return Err(error);
            }
        };
        if !(200..=299).contains(&response.status_code) {
            if (500..=599).contains(&response.status_code) {
                failure.set(Some(crate::diagnostics::classify_status_failure(
                    response.status_code,
                )));
            }
            return Err(
                self.status_error_contract(response.status_code, response.retry_after_seconds)
            );
        }
        let page: ODataPage = serde_json::from_slice(&response.body).map_err(|_| {
            odata_error(
                "CDSE_ODATA_JSON_INVALID",
                "Sentinel-2 OData 响应格式无效",
                "json",
            )
        })?;
        if page.value.len() as u64 > request.page_size() {
            return Err(odata_error(
                "CDSE_ODATA_PAGE_INVALID",
                "Sentinel-2 OData 页面超过请求上限",
                "page_size",
            ));
        }
        Ok((page, response.body.len()))
    }

    fn fetch_raw_page(
        &self,
        query: &CatalogSearchQuery,
        request: &ODataRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> ProviderResult<RawPage> {
        self.fetch_raw_page_with_limits(query, request, cancelled, self.timeout, MAX_RESPONSE_BYTES)
    }

    fn fetch_raw_page_with_limits(
        &self,
        query: &CatalogSearchQuery,
        request: &ODataRequest,
        cancelled: &dyn Fn() -> bool,
        timeout: Duration,
        max_response_bytes: u64,
    ) -> ProviderResult<RawPage> {
        if cancelled() {
            return Err(odata_error(
                "CDSE_ODATA_CANCELLED",
                "Sentinel-2 OData 查询已取消",
                "before_request",
            ));
        }
        let url = match request.continuation() {
            Some(_) => validate_continuation_for_endpoint(request, &self.endpoint)?.url,
            None => request.initial_url(&self.endpoint)?,
        };
        let response = self.fetch_response(url, cancelled, timeout, max_response_bytes)?;
        if !(200..=299).contains(&response.status_code) {
            return self.status_error(response.status_code, response.retry_after_seconds);
        }
        let page: ODataPage = serde_json::from_slice(&response.body).map_err(|_| {
            odata_error(
                "CDSE_ODATA_JSON_INVALID",
                "Sentinel-2 OData 响应格式无效",
                "json",
            )
        })?;
        if page.value.len() as u64 > request.page_size() {
            return Err(odata_error(
                "CDSE_ODATA_PAGE_INVALID",
                "Sentinel-2 OData 页面超过请求上限",
                "page_size",
            ));
        }
        let (next_cursor, next_skip) = match page.next_link.as_deref() {
            None => (None, None),
            Some(next_link) => {
                let next_link = Url::parse(next_link).map_err(|_| {
                    odata_error(
                        "CDSE_ODATA_CURSOR_UNTRUSTED",
                        "Sentinel-2 续页地址无效",
                        "parse",
                    )
                })?;
                let cursor = wrap_continuation(request.fingerprint(), &next_link)?;
                let continuation_query = CatalogSearchQuery {
                    cursor: Some(cursor.clone()),
                    ..query.clone()
                };
                let continuation_request =
                    build_odata_request_for_use(&continuation_query, self.route_use)?;
                let validated =
                    validate_continuation_for_endpoint(&continuation_request, &self.endpoint)?;
                (Some(cursor), Some(validated.skip))
            }
        };
        Ok(RawPage {
            start_skip: request.current_skip(),
            response_bytes: response.body.len() as u64,
            matched_count: page.matched_count,
            records: page.value,
            next_cursor,
            next_skip,
        })
    }

    fn fetch_response(
        &self,
        url: Url,
        cancelled: &dyn Fn() -> bool,
        timeout: Duration,
        max_response_bytes: u64,
    ) -> ProviderResult<RawHttpResponse> {
        let result = self.runtime.block_on(self.fetch_response_async(
            url,
            cancelled,
            timeout,
            max_response_bytes,
        ));
        if let Err(error) = &result {
            // Shared CDSE transport classification point for on-failure
            // upstream status probing. The probe runs here, outside the async
            // runtime context, because it uses the blocking HTTP client.
            let _ = self
                .upstream_status
                .record_with_secrets(classify_odata_transport_failure(error), &[]);
        }
        result
    }

    async fn fetch_response_async(
        &self,
        url: Url,
        cancelled: &dyn Fn() -> bool,
        timeout: Duration,
        max_response_bytes: u64,
    ) -> ProviderResult<RawHttpResponse> {
        let mut request = Box::pin(self.client.get(url).timeout(timeout).send());
        let mut response = loop {
            match tokio::time::timeout(CANCELLATION_POLL_INTERVAL, request.as_mut()).await {
                Ok(result) => {
                    break result.map_err(|request_error| {
                        if request_error.is_timeout() {
                            odata_error(
                                "CDSE_ODATA_TIMEOUT",
                                "Sentinel-2 OData 请求超时",
                                "timeout",
                            )
                        } else {
                            odata_error(
                                "CDSE_ODATA_HTTP_FAILURE",
                                "Sentinel-2 OData 请求失败",
                                "transport",
                            )
                        }
                    })?;
                }
                Err(_) if cancelled() => {
                    return Err(odata_error(
                        "CDSE_ODATA_CANCELLED",
                        "Sentinel-2 OData 查询已取消",
                        "awaiting_response_headers",
                    ));
                }
                Err(_) => continue,
            }
        };
        let status_code = response.status().as_u16();
        let retry_after_seconds = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value <= MAX_RETRY_AFTER_SECONDS);
        if !(200..=299).contains(&status_code) {
            return Ok(RawHttpResponse {
                status_code,
                retry_after_seconds,
                body: Vec::new(),
            });
        }

        let mut body = Vec::new();
        loop {
            if cancelled() {
                return Err(odata_error(
                    "CDSE_ODATA_CANCELLED",
                    "Sentinel-2 OData 查询已取消",
                    "after_response",
                ));
            }
            let mut next_chunk = Box::pin(response.chunk());
            let chunk = loop {
                match tokio::time::timeout(CANCELLATION_POLL_INTERVAL, next_chunk.as_mut()).await {
                    Ok(result) => {
                        break result.map_err(|_| {
                            odata_error(
                                "CDSE_ODATA_HTTP_FAILURE",
                                "Sentinel-2 OData 响应读取失败",
                                "body",
                            )
                        })?;
                    }
                    Err(_) if cancelled() => {
                        return Err(odata_error(
                            "CDSE_ODATA_CANCELLED",
                            "Sentinel-2 OData 查询已取消",
                            "after_response",
                        ));
                    }
                    Err(_) => continue,
                }
            };
            let Some(chunk) = chunk else {
                break;
            };
            if body.len().saturating_add(chunk.len()) as u64 > max_response_bytes {
                return Err(odata_error(
                    "CDSE_ODATA_RESPONSE_TOO_LARGE",
                    "Sentinel-2 OData 响应过大",
                    "response_size",
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(RawHttpResponse {
            status_code,
            retry_after_seconds,
            body,
        })
    }

    fn status_error(&self, status_code: u16, retry_after: Option<u64>) -> ProviderResult<RawPage> {
        if (500..=599).contains(&status_code) {
            // Shared CDSE HTTP 5xx classification point for on-failure probing
            // on the synchronous single-page path.
            let _ = self.upstream_status.record_with_secrets(
                crate::diagnostics::classify_status_failure(status_code),
                &[],
            );
        }
        Err(self.status_error_contract(status_code, retry_after))
    }

    fn status_error_contract(&self, status_code: u16, retry_after: Option<u64>) -> ContractError {
        let code = match status_code {
            300..=399 => "CDSE_ODATA_HTTP_REDIRECT",
            401 => "CDSE_ODATA_HTTP_UNAUTHORIZED",
            403 => "CDSE_ODATA_HTTP_FORBIDDEN",
            404 => "CDSE_ODATA_HTTP_NOT_FOUND",
            407 => "CDSE_ODATA_HTTP_PROXY_AUTH_REQUIRED",
            429 => "CDSE_ODATA_HTTP_RATE_LIMITED",
            500..=599 => "CDSE_ODATA_HTTP_SERVER",
            _ => "CDSE_ODATA_HTTP_STATUS",
        };
        let mut context = Map::from_iter([
            ("reason".to_string(), Value::String("status".to_string())),
            ("status_code".to_string(), json!(status_code)),
        ]);
        if let Some(retry_after) = retry_after {
            context.insert("retry_after_seconds".to_string(), json!(retry_after));
        }
        ContractError::new(code, "Sentinel-2 OData 服务返回错误", context)
            .expect("bounded status context is safe")
    }
}

struct RawHttpResponse {
    status_code: u16,
    retry_after_seconds: Option<u64>,
    body: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::Mutex;
    use std::thread;
    use std::time::Instant;

    use serde_json::json;

    use super::*;

    static SYSTEM_PROXY_ENVIRONMENT_LOCK: Mutex<()> = Mutex::new(());
    const PROXY_ENVIRONMENT_VARIABLES: [&str; 8] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ];

    struct RestoredProxyEnvironment {
        values: Vec<(&'static str, Option<OsString>)>,
    }

    impl RestoredProxyEnvironment {
        fn use_http_proxy(proxy: &str) -> Self {
            let values = PROXY_ENVIRONMENT_VARIABLES
                .into_iter()
                .map(|name| (name, std::env::var_os(name)))
                .collect::<Vec<_>>();
            for (name, _) in &values {
                // This test has the process-local environment lock until Drop restores it.
                unsafe { std::env::remove_var(name) };
            }
            unsafe {
                std::env::set_var("HTTP_PROXY", proxy);
                std::env::set_var("http_proxy", proxy);
            }
            Self { values }
        }
    }

    impl Drop for RestoredProxyEnvironment {
        fn drop(&mut self) {
            for (name, value) in &self.values {
                unsafe {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }
    }

    fn query() -> CatalogSearchQuery {
        serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": {
                "type": "Polygon",
                "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 30.0]]]
            },
            "cursor": null,
            "result_limit": 2,
            "filters": {
                "product_type": "S2MSI2A",
                "datetime": {
                    "start": "2026-01-01T00:00:00Z",
                    "end": "2026-01-02T00:00:00Z"
                }
            }
        }))
        .expect("valid OData test query")
    }

    #[test]
    fn chunked_body_read_observes_cancellation_before_the_full_response_arrives() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let address = listener.local_addr().expect("listener address");
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepted request");
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request);
            let body = br#"{"@odata.count":0,"value":[]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .expect("response header");
            stream.write_all(&body[..8]).expect("first body chunk");
            stream.flush().expect("flush first body chunk");
            thread::sleep(Duration::from_millis(700));
            let _ = stream.write_all(&body[8..]);
        });
        let endpoint =
            Url::parse(&format!("http://{address}/odata/v1/")).expect("loopback endpoint");
        let engine = ODataHttpEngine::new(
            endpoint,
            Duration::from_secs(2),
            ProviderNetworkPolicy::direct(),
        )
        .expect("engine");
        let checks = AtomicUsize::new(0);
        let started = Instant::now();
        let error = engine
            .search_all(&query(), &|| checks.fetch_add(1, Ordering::SeqCst) >= 2)
            .expect_err("cancellation must interrupt a chunked response");

        assert_eq!(error.code, "CDSE_ODATA_CANCELLED");
        assert!(
            started.elapsed() < Duration::from_millis(350),
            "client waited for the delayed body instead of checking cancellation between chunks"
        );
        worker.join().expect("server worker");
    }

    #[test]
    fn system_route_uses_the_configured_proxy_without_adding_secret_or_cookie_headers() {
        let _environment_lock = SYSTEM_PROXY_ENVIRONMENT_LOCK
            .lock()
            .expect("proxy environment lock");
        let direct_listener =
            TcpListener::bind("127.0.0.1:0").expect("unused direct target listener");
        let direct_target_port = direct_listener
            .local_addr()
            .expect("direct target address")
            .port();
        drop(direct_listener);
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback proxy listener");
        let address = listener.local_addr().expect("proxy listener address");
        let (request_tx, request_rx) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("proxy accepted request");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("proxy read timeout");
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            loop {
                let read = stream.read(&mut chunk).expect("proxy request bytes");
                assert!(read > 0, "proxy request ended before its headers");
                request.extend_from_slice(&chunk[..read]);
                assert!(
                    request.len() <= 8192,
                    "proxy request headers exceed the bound"
                );
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            request_tx.send(request).expect("captured proxy request");
            let body = br#"{"@odata.count":0,"value":[]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .expect("proxy response header");
            stream.write_all(body).expect("proxy response body");
        });

        let _environment = RestoredProxyEnvironment::use_http_proxy(&format!("http://{address}"));
        let endpoint = Url::parse(&format!("http://127.0.0.1:{direct_target_port}/odata/v1/"))
            .expect("proxy-only OData endpoint");
        let engine = ODataHttpEngine::new(
            endpoint,
            Duration::from_secs(2),
            ProviderNetworkPolicy::system(),
        )
        .expect("system-route engine");
        let response = engine
            .search_page(&query(), &|| false)
            .expect("system route reaches only the local proxy");
        assert_eq!(response.stats.matched_count, Some(0));

        let request = request_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("system route reached proxy");
        let request = String::from_utf8(request).expect("ASCII proxy request");
        let normalized = request.to_ascii_lowercase();
        assert!(request.starts_with(&format!(
            "GET http://127.0.0.1:{direct_target_port}/odata/v1/Products?"
        )));
        assert!(!normalized.contains("\r\nauthorization:"));
        assert!(!normalized.contains("\r\nproxy-authorization:"));
        assert!(!normalized.contains("\r\ncookie:"));
        assert!(!normalized.contains("\r\nreferer:"));
        worker.join().expect("proxy worker");
    }

    #[test]
    fn search_page_filters_exact_aoi_and_refills_across_paged_responses() {
        // Concave L-shaped polygon over [116.0, 39.5]..[117.0, 40.5] with NE notch [116.5, 40.0]..[117.0, 40.5].
        let concave_aoi = json!({
            "type": "Polygon",
            "coordinates": [[
                [116.0, 39.5], [117.0, 39.5], [117.0, 40.0],
                [116.5, 40.0], [116.5, 40.5], [116.0, 40.5], [116.0, 39.5]
            ]]
        });
        let make_record = |id: &str, name: &str, w: f64, s: f64, e: f64, n: f64| {
            json!({
                "Id": id,
                "Name": name,
                "Collection": {"Name": "SENTINEL-2"},
                "Online": true,
                "ContentLength": 521297168_i64,
                "ContentDate": {
                    "Start": "2024-06-02T02:55:29.024000Z",
                    "End": "2024-06-02T02:55:29.024000Z"
                },
                "GeoFootprint": {
                    "type": "Polygon",
                    "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]
                },
                "Checksum": [
                    {"Algorithm": "MD5", "Value": "75f1cc48edef845e87c4dc86d415c396"}
                ],
                "Attributes": [
                    {"Name": "productType", "Value": "S2MSI2A"},
                    {"Name": "cloudCover", "Value": 5.0}
                ]
            })
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let address = listener.local_addr().expect("listener address");
        let origin = format!("http://{address}");
        let rec1 = make_record(
            "11111111-1111-4111-8111-111111111111",
            "S2A_MSIL2A_20240602T025529_N0510_R032_T50TMK_20240602T044701.SAFE",
            116.6,
            40.1,
            116.9,
            40.4,
        );
        let rec2 = make_record(
            "22222222-2222-4222-8222-222222222222",
            "S2A_MSIL2A_20240602T025529_N0510_R032_T50TMK_20240602T044702.SAFE",
            116.65,
            40.15,
            116.95,
            40.45,
        );
        let rec3 = make_record(
            "33333333-3333-4333-8333-333333333333",
            "S2A_MSIL2A_20240602T025529_N0510_R032_T50TMK_20240602T044703.SAFE",
            116.1,
            39.6,
            116.4,
            39.9,
        );

        let requests_served = std::sync::Arc::new(AtomicUsize::new(0));
        let served_clone = std::sync::Arc::clone(&requests_served);
        let worker_origin = origin.clone();
        let worker = thread::spawn(move || {
            for (idx, rec) in [rec1, rec2, rec3].into_iter().enumerate() {
                let (mut stream, _) = listener.accept().expect("accepted request");
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut req = [0_u8; 8192];
                let n = stream.read(&mut req).expect("read request");
                let req_str = String::from_utf8_lossy(&req[..n]);
                let first_line = req_str.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("");
                served_clone.fetch_add(1, Ordering::SeqCst);
                let body = if idx < 2 {
                    let parsed = Url::parse(&format!("{worker_origin}{target}")).expect("req url");
                    let next_skip = (idx + 1).to_string();
                    let mut next_url = parsed.clone();
                    next_url.query_pairs_mut().clear().extend_pairs(
                        parsed
                            .query_pairs()
                            .filter(|(k, _)| k != "$skip")
                            .map(|(k, v)| (k.into_owned(), v.into_owned()))
                            .chain(std::iter::once(("$skip".to_owned(), next_skip))),
                    );
                    serde_json::to_string(&json!({
                        "@odata.count": 3,
                        "value": [rec],
                        "@odata.nextLink": next_url.as_str()
                    }))
                    .unwrap()
                } else {
                    serde_json::to_string(&json!({
                        "@odata.count": 3,
                        "value": [rec]
                    }))
                    .unwrap()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .expect("write response");
            }
        });

        let endpoint = Url::parse(&format!("{origin}/odata/v1/")).expect("loopback endpoint");
        let engine = ODataHttpEngine::new(
            endpoint,
            Duration::from_secs(2),
            ProviderNetworkPolicy::direct(),
        )
        .expect("engine");
        let paged_query: CatalogSearchQuery = serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": concave_aoi,
            "result_limit": 1,
            "cursor": null,
            "filters": {
                "product_type": "S2MSI2A",
                "datetime": {
                    "start": "2024-06-01T00:00:00Z",
                    "end": "2024-06-05T00:00:00Z"
                }
            }
        }))
        .expect("valid paged OData query");

        let resp = engine
            .search_page(&paged_query, &|| false)
            .expect("search_page should filter corner false hits and refill across pages");
        worker.join().expect("server worker");
        assert_eq!(requests_served.load(Ordering::SeqCst), 3);
        assert!(
            resp.item_errors.is_empty(),
            "unexpected item errors: {:?}",
            resp.item_errors
        );
        assert_eq!(resp.products.len(), 1);
        assert_eq!(
            resp.products[0].product_id,
            "33333333-3333-4333-8333-333333333333"
        );
        assert_eq!(resp.stats.exact_matched_count, 1);
        assert_eq!(resp.stats.returned_count, 1);
        assert!(resp.stats.remote_exhausted);
    }

    #[test]
    fn search_page_refill_resumes_at_surplus_match_without_skipping() {
        // Concave L-shaped polygon over [116.0, 39.5]..[117.0, 40.5] with NE notch [116.5, 40.0]..[117.0, 40.5].
        let concave_aoi = json!({
            "type": "Polygon",
            "coordinates": [[
                [116.0, 39.5], [117.0, 39.5], [117.0, 40.0],
                [116.5, 40.0], [116.5, 40.5], [116.0, 40.5], [116.0, 39.5]
            ]]
        });
        let make_record = |id: &str, name: &str, w: f64, s: f64, e: f64, n: f64| {
            json!({
                "Id": id,
                "Name": name,
                "Collection": {"Name": "SENTINEL-2"},
                "Online": true,
                "ContentLength": 521297168_i64,
                "ContentDate": {
                    "Start": "2024-06-02T02:55:29.024000Z",
                    "End": "2024-06-02T02:55:29.024000Z"
                },
                "GeoFootprint": {
                    "type": "Polygon",
                    "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]
                },
                "Checksum": [
                    {"Algorithm": "MD5", "Value": "75f1cc48edef845e87c4dc86d415c396"}
                ],
                "Attributes": [
                    {"Name": "productType", "Value": "S2MSI2A"},
                    {"Name": "cloudCover", "Value": 5.0}
                ]
            })
        };

        let all_records = [
            make_record(
                "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1",
                "S2A_MSIL2A_20240602T025529_N0510_R032_T50TMK_20240602T044701.SAFE",
                116.1,
                39.6,
                116.4,
                39.9, // match1
            ),
            make_record(
                "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1",
                "S2A_MSIL2A_20240602T025529_N0510_R032_T50TMK_20240602T044702.SAFE",
                116.6,
                40.1,
                116.9,
                40.4, // miss1 (notch)
            ),
            make_record(
                "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2",
                "S2A_MSIL2A_20240602T025529_N0510_R032_T50TMK_20240602T044703.SAFE",
                116.1,
                39.6,
                116.4,
                39.9, // match2
            ),
            make_record(
                "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3",
                "S2A_MSIL2A_20240602T025529_N0510_R032_T50TMK_20240602T044704.SAFE",
                116.1,
                39.6,
                116.4,
                39.9, // match3 (surplus on page 2!)
            ),
        ];

        // Case 1: Page 2 has nextLink ($skip=4) pointing to miss2 (total 5).
        // Case 2: Page 2 is terminal (no nextLink, total 4).
        for has_third_page in [true, false] {
            let mut dataset = all_records.to_vec();
            if has_third_page {
                dataset.push(make_record(
                    "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2",
                    "S2A_MSIL2A_20240602T025529_N0510_R032_T50TMK_20240602T044705.SAFE",
                    116.65,
                    40.15,
                    116.95,
                    40.45, // miss2 (notch)
                ));
            }
            let total = dataset.len();
            let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
            let address = listener.local_addr().expect("listener address");
            let origin = format!("http://{address}");
            let requested_skips = std::sync::Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
            let skips_clone = std::sync::Arc::clone(&requested_skips);
            let worker_origin = origin.clone();
            let worker = thread::spawn(move || {
                // First call fetches skip=0 (2 recs) and skip=2 (2 recs); resume call fetches skip=3.
                for _ in 0..3 {
                    let (mut stream, _) = listener.accept().expect("accepted request");
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut req = [0_u8; 8192];
                    let n = stream.read(&mut req).expect("read request");
                    let req_str = String::from_utf8_lossy(&req[..n]);
                    let first_line = req_str.lines().next().unwrap_or("");
                    let target = first_line.split_whitespace().nth(1).unwrap_or("");
                    let parsed = Url::parse(&format!("{worker_origin}{target}")).expect("req url");
                    let skip: usize = parsed
                        .query_pairs()
                        .find(|(k, _)| k == "$skip")
                        .and_then(|(_, v)| v.parse().ok())
                        .unwrap_or(0);
                    let top: usize = parsed
                        .query_pairs()
                        .find(|(k, _)| k == "$top")
                        .and_then(|(_, v)| v.parse().ok())
                        .unwrap_or(2);
                    skips_clone.lock().unwrap().push(skip);
                    let end = (skip + top).min(total);
                    let slice = dataset[skip..end].to_vec();
                    let body = if end < total {
                        let mut next_url = parsed.clone();
                        next_url.query_pairs_mut().clear().extend_pairs(
                            parsed
                                .query_pairs()
                                .filter(|(k, _)| k != "$skip")
                                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                                .chain(std::iter::once(("$skip".to_owned(), end.to_string()))),
                        );
                        serde_json::to_string(&json!({
                            "@odata.count": total,
                            "value": slice,
                            "@odata.nextLink": next_url.as_str()
                        }))
                        .unwrap()
                    } else {
                        serde_json::to_string(&json!({
                            "@odata.count": total,
                            "value": slice
                        }))
                        .unwrap()
                    };
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .expect("write response");
                }
            });

            let endpoint = Url::parse(&format!("{origin}/odata/v1/")).expect("loopback endpoint");
            let engine = ODataHttpEngine::new(
                endpoint,
                Duration::from_secs(2),
                ProviderNetworkPolicy::direct(),
            )
            .expect("engine");
            let page1_query: CatalogSearchQuery = serde_json::from_value(json!({
                "logical_dataset": "optical.sentinel-2.l2a",
                "provider_id": "copernicus.dataspace.odata",
                "native_collection_id": "SENTINEL-2",
                "aoi_geojson": concave_aoi,
                "result_limit": 2,
                "cursor": null,
                "filters": {
                    "product_type": "S2MSI2A",
                    "datetime": {
                        "start": "2024-06-01T00:00:00Z",
                        "end": "2024-06-05T00:00:00Z"
                    }
                }
            }))
            .expect("valid query");

            let resp1 = engine
                .search_page(&page1_query, &|| false)
                .expect("first paged call should refill and emit [match1, match2]");
            let ids1: Vec<&str> = resp1
                .products
                .iter()
                .map(|p| p.product_id.as_str())
                .collect();
            assert_eq!(
                ids1,
                vec![
                    "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1",
                    "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2",
                ]
            );
            let next_cursor = resp1
                .next_cursor
                .expect("surplus match3 must yield a continuation cursor instead of dropping it");

            let mut page2_query = page1_query;
            page2_query.cursor = Some(next_cursor);
            let resp2 = engine
                .search_page(&page2_query, &|| false)
                .expect("resumed call must emit match3 without skipping");
            worker.join().expect("server worker");

            let ids2: Vec<&str> = resp2
                .products
                .iter()
                .map(|p| p.product_id.as_str())
                .collect();
            assert_eq!(ids2, vec!["aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3"]);
            assert!(resp2.next_cursor.is_none());
            assert!(resp2.stats.remote_exhausted);
            assert_eq!(
                *requested_skips.lock().unwrap(),
                vec![0, 2, 3],
                "resume must start at consumed offset 3 (match3), never 4 (has_third_page={has_third_page})"
            );
        }
    }
}

#[cfg(test)]
mod upstream_status_tests {
    use super::*;
    use crate::diagnostics::test_support::{
        lock_upstream_status_cache_for_test, LoopbackHttpServer,
    };
    use crate::diagnostics::{
        cached_upstream_outage_reports, provider_error_diagnostic, ServiceHealth,
        UpstreamAdapterConfig, UpstreamStatusProbe, MAX_BANNER_SUMMARY_CHARS,
    };

    fn query() -> CatalogSearchQuery {
        serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": {
                "type": "Polygon",
                "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 30.0]]]
            },
            "cursor": null,
            "result_limit": 2,
            "filters": {
                "product_type": "S2MSI2A",
                "datetime": {
                    "start": "2026-01-01T00:00:00Z",
                    "end": "2026-01-02T00:00:00Z"
                }
            }
        }))
        .expect("valid OData test query")
    }

    fn adapter(probe: &LoopbackHttpServer) -> UpstreamAdapterConfig {
        UpstreamAdapterConfig {
            provider_id: "cdse".to_owned(),
            probe_url: probe.url("/odata/v1/"),
            status_page_url: "https://dataspace.copernicus.eu/".to_owned(),
            timeout: Duration::from_secs(5),
            accepted_status: vec![200],
            network_policy: insar_core::ProviderNetworkPolicy::direct(),
        }
    }

    fn engine(
        primary: &LoopbackHttpServer,
        probe: &UpstreamStatusProbe,
        timeout: Duration,
    ) -> ODataHttpEngine {
        let endpoint =
            Url::parse(&format!("{}/odata/v1/", primary.origin())).expect("loopback endpoint");
        ODataHttpEngine::new(endpoint, timeout, ProviderNetworkPolicy::direct())
            .expect("engine")
            .with_upstream_status_probe(probe.clone())
    }

    #[test]
    fn happy_path_and_expected_4xx_never_probe_upstream_status() {
        let _guard = lock_upstream_status_cache_for_test();
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"none","description":"ok"}}"#,
        );
        let healthy =
            LoopbackHttpServer::spawn(200, "application/json", r#"{"@odata.count":0,"value":[]}"#);
        let client = engine(
            &healthy,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            Duration::from_secs(5),
        );
        let page = client
            .search_page(&query(), &|| false)
            .expect("2xx succeeds");
        assert!(page.products.is_empty());
        assert_eq!(probe.hits(), 0);

        let missing = LoopbackHttpServer::spawn(404, "application/json", r#"{"error":"nope"}"#);
        let rejecting = engine(
            &missing,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            Duration::from_secs(5),
        );
        let error = rejecting
            .search_page(&query(), &|| false)
            .expect_err("404 fails closed");
        assert_eq!(error.code, "CDSE_ODATA_HTTP_NOT_FOUND");
        assert_eq!(probe.hits(), 0);
        assert!(cached_upstream_outage_reports().is_empty());
    }

    #[test]
    fn http_503_failure_probes_once_caches_and_attaches_the_scrubbed_report() {
        let _guard = lock_upstream_status_cache_for_test();
        let leaked = "CdseProbeSecret#77";
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            json!({
                "status": {
                    "indicator": "major",
                    "description": format!("OData outage - Authorization: Bearer {leaked}")
                }
            })
            .to_string(),
        );
        let primary = LoopbackHttpServer::spawn(503, "application/json", r#"{"error":"busy"}"#);
        let client = engine(
            &primary,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            Duration::from_secs(5),
        );

        let error = client
            .search_page(&query(), &|| false)
            .expect_err("5xx fails closed");
        assert_eq!(error.code, "CDSE_ODATA_HTTP_SERVER");
        assert_eq!(probe.hits(), 1);

        let second = client
            .search_page(&query(), &|| false)
            .expect_err("still failing");
        assert_eq!(second.code, "CDSE_ODATA_HTTP_SERVER");
        assert_eq!(probe.hits(), 1);

        let cached = cached_upstream_outage_reports();
        let report = cached
            .iter()
            .find(|report| report.provider_id == "cdse")
            .expect("cdse outage report cached");
        assert_eq!(report.status, ServiceHealth::Outage);
        let banner = report.banner_summary.as_deref().expect("banner summary");
        assert!(!banner.contains(leaked), "{banner}");
        assert!(banner.contains("[REDACTED]"), "{banner}");
        assert!(banner.chars().count() <= MAX_BANNER_SUMMARY_CHARS);

        let diagnostic = provider_error_diagnostic(error.clone(), "cdse");
        assert_eq!(
            diagnostic
                .diagnostic
                .as_ref()
                .and_then(|context| context.upstream_outage.as_ref()),
            Some(report)
        );
        let base_json = serde_json::to_string(&error).unwrap();
        let envelope_json = serde_json::to_string(&diagnostic).unwrap();
        assert_eq!(
            serde_json::to_value(&diagnostic.error).unwrap(),
            serde_json::to_value(&error).unwrap()
        );
        assert!(
            envelope_json.starts_with(&format!(
                "{},\"diagnostic\":{{",
                base_json.strip_suffix('}').unwrap()
            )),
            "unexpected additive envelope: {envelope_json}"
        );
    }

    #[test]
    fn timeout_failure_probes_once_and_records_timeout_kind() {
        let _guard = lock_upstream_status_cache_for_test();
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"minor","description":"slow OData"}}"#,
        );
        let primary = LoopbackHttpServer::spawn_delayed(
            Duration::from_millis(600),
            200,
            "application/json",
            r#"{"@odata.count":0,"value":[]}"#,
        );
        let client = engine(
            &primary,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            Duration::from_millis(120),
        );

        let error = client
            .search_page(&query(), &|| false)
            .expect_err("timeout fails closed");
        assert_eq!(error.code, "CDSE_ODATA_TIMEOUT");
        assert_eq!(probe.hits(), 1);

        let cached = cached_upstream_outage_reports();
        let report = cached
            .iter()
            .find(|report| report.provider_id == "cdse")
            .expect("cdse outage report cached");
        assert_eq!(report.status, ServiceHealth::Degraded);
        assert_eq!(report.banner_summary.as_deref(), Some("slow OData"));
    }
    fn production_query(result_limit: u64, multipolygon: bool) -> CatalogSearchQuery {
        let aoi = if multipolygon {
            json!({
                "type": "MultiPolygon",
                "coordinates": [
                    [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 31.0], [110.0, 30.0]]],
                    [[[112.0, 31.0], [113.0, 31.0], [113.0, 32.0], [112.0, 32.0], [112.0, 31.0]]]
                ]
            })
        } else {
            json!({
                "type": "Polygon",
                "coordinates": [[[110.0, 30.0], [111.0, 30.0], [111.0, 31.0], [110.0, 30.0]]]
            })
        };
        serde_json::from_value(json!({
            "logical_dataset": "optical.sentinel-2.l2a",
            "provider_id": "copernicus.dataspace.odata",
            "native_collection_id": "SENTINEL-2",
            "aoi_geojson": aoi,
            "cursor": null,
            "result_limit": result_limit,
            "filters": {
                "product_type": "S2MSI2A",
                "datetime": {
                    "start": "2026-01-01T00:00:00Z",
                    "end": "2026-01-02T00:00:00Z"
                }
            }
        }))
        .expect("valid production OData query")
    }

    fn production_engine(
        primary: &LoopbackHttpServer,
        probe: &UpstreamStatusProbe,
        timeout: Duration,
    ) -> ODataHttpEngine {
        let endpoint =
            Url::parse(&format!("{}/odata/v1/", primary.origin())).expect("loopback endpoint");
        ODataHttpEngine::new_for_route(
            endpoint,
            timeout,
            ProviderNetworkPolicy::direct(),
            RouteUse::Production,
        )
        .expect("production engine")
        .with_upstream_status_probe(probe.clone())
    }

    #[test]
    fn production_concurrent_wave_503_probes_once_outside_the_runtime_without_panicking() {
        let _guard = lock_upstream_status_cache_for_test();
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"major","description":"OData outage"}}"#,
        );
        let primary = LoopbackHttpServer::spawn(503, "application/json", r#"{"error":"busy"}"#);
        let engine = production_engine(
            &primary,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            Duration::from_secs(5),
        );

        // Result limit above one page forces the concurrent skip-wave path
        // (fetch_concurrent_skip_wave -> block_on -> fetch_skip_page_async).
        let error = engine
            .search_all(&production_query(250, false), &|| false)
            .expect_err("5xx wave fails closed without panicking");
        assert_eq!(error.code, "CDSE_ODATA_HTTP_SERVER");
        assert_eq!(probe.hits(), 1, "one probe per wave, outside block_on");

        let second = engine
            .search_all(&production_query(250, false), &|| false)
            .expect_err("still failing");
        assert_eq!(second.code, "CDSE_ODATA_HTTP_SERVER");
        assert_eq!(probe.hits(), 1, "second wave reuses the 300s TTL cache");

        let cached = cached_upstream_outage_reports();
        let report = cached
            .iter()
            .find(|report| report.provider_id == "cdse")
            .expect("cdse outage report cached");
        assert_eq!(report.status, ServiceHealth::Outage);
        assert_eq!(report.banner_summary.as_deref(), Some("OData outage"));
    }

    #[test]
    fn production_concurrent_wave_timeout_records_the_timeout_failure_without_panicking() {
        let _guard = lock_upstream_status_cache_for_test();
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"minor","description":"slow OData"}}"#,
        );
        let primary = LoopbackHttpServer::spawn_delayed(
            Duration::from_millis(600),
            200,
            "application/json",
            r#"{"@odata.count":0,"value":[]}"#,
        );
        let engine = production_engine(
            &primary,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            Duration::from_millis(120),
        );

        let error = engine
            .search_all(&production_query(250, false), &|| false)
            .expect_err("timeout wave fails closed without panicking");
        assert_eq!(error.code, "CDSE_ODATA_TIMEOUT");
        assert_eq!(probe.hits(), 1, "timeout must be recorded for the wave");

        let cached = cached_upstream_outage_reports();
        let report = cached
            .iter()
            .find(|report| report.provider_id == "cdse")
            .expect("cdse report cached");
        assert_eq!(report.status, ServiceHealth::Degraded);
        assert_eq!(report.banner_summary.as_deref(), Some("slow OData"));
    }

    #[test]
    fn production_spatial_concurrent_wave_503_probes_once_without_panicking() {
        let _guard = lock_upstream_status_cache_for_test();
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"major","description":"Spatial OData outage"}}"#,
        );
        let primary = LoopbackHttpServer::spawn(503, "application/json", r#"{"error":"busy"}"#);
        let engine = production_engine(
            &primary,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            Duration::from_secs(5),
        );

        // A MultiPolygon AOI takes the spatial planner, which also drives
        // fetch_concurrent_skip_wave from inside its block_on wave.
        let error = engine
            .search_all(&production_query(250, true), &|| false)
            .expect_err("spatial 5xx wave fails closed without panicking");
        assert_eq!(error.code, "CDSE_ODATA_HTTP_SERVER");
        assert_eq!(probe.hits(), 1);
    }
}
