use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(feature = "s1-live-acceptance")]
use std::fs::{File, OpenOptions};
#[cfg(feature = "s1-live-acceptance")]
use std::io::Write;
#[cfg(feature = "s1-live-acceptance")]
use std::path::PathBuf;
#[cfg(feature = "s1-live-acceptance")]
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, OnceLock, Weak,
};
#[cfg(feature = "s1-live-acceptance")]
use std::time::{SystemTime, UNIX_EPOCH};

use insar_core::{ContractError, ProviderNetworkPolicy, ProviderResult, ProxyPolicy};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{Method, Url};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::search::CmrUmmPage;

type CmrFallbackBaseParams = (Vec<(String, String)>, u64, u64, bool);

const ASF_SEARCH_URL: &str = "https://api.daac.asf.alaska.edu/services/search/param";
const CMR_GRANULES_URL: &str = "https://cmr.earthdata.nasa.gov/search/granules.json";
const CMR_UMM_GRANULES_URL: &str = "https://cmr.earthdata.nasa.gov/search/granules.umm_json";
const USER_AGENT: &str = "EOStage/3 ASF metadata search";
const ASF_SEARCH_REQUEST_ATTEMPTS: u32 = 2;
const CMR_REQUEST_ROUNDS: u32 = 3;
const METADATA_RETRY_STEP: Duration = Duration::from_millis(150);
const MAX_RETRY_AFTER_SECONDS: u64 = 5;
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
const MAX_DIRECT_GET_URL_BYTES: usize = 2_048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEndpoints {
    asf_search: Url,
    cmr_granules: Url,
    cmr_umm_granules: Url,
}

impl RemoteEndpoints {
    pub fn production() -> Self {
        Self {
            asf_search: Url::parse(ASF_SEARCH_URL).expect("official ASF URL is valid"),
            cmr_granules: Url::parse(CMR_GRANULES_URL).expect("official CMR URL is valid"),
            cmr_umm_granules: Url::parse(CMR_UMM_GRANULES_URL)
                .expect("official CMR UMM URL is valid"),
        }
    }

    #[doc(hidden)]
    pub fn loopback_for_tests(asf_search: &str, cmr_granules: &str) -> Result<Self, String> {
        let asf_search = parse_loopback_url(asf_search)?;
        let cmr_granules = parse_loopback_url(cmr_granules)?;
        Ok(Self {
            asf_search,
            cmr_umm_granules: cmr_granules.clone(),
            cmr_granules,
        })
    }

    pub fn asf_search_url(&self) -> &str {
        self.asf_search.as_str()
    }

    pub fn cmr_granules_url(&self) -> &str {
        self.cmr_granules.as_str()
    }

    pub fn cmr_umm_granules_url(&self) -> &str {
        self.cmr_umm_granules.as_str()
    }
}

fn parse_loopback_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "test endpoint must be a valid URL".to_string())?;
    let is_loopback = url
        .host_str()
        .and_then(|host| host.parse::<std::net::IpAddr>().ok())
        .is_some_and(|address| address.is_loopback());
    if url.scheme() != "http"
        || !is_loopback
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("test endpoint must be an unauthenticated HTTP loopback URL".to_string());
    }
    Ok(url)
}

#[derive(Clone, Copy, Debug)]
pub struct HttpLimits {
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub max_json_bytes: usize,
    pub max_count_bytes: usize,
}

impl Default for HttpLimits {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(40),
            max_json_bytes: 64 * 1024 * 1024,
            max_count_bytes: 1024 * 1024,
        }
    }
}

#[derive(Clone)]
pub struct AsfHttpClient {
    client: Client,
    endpoints: RemoteEndpoints,
    limits: HttpLimits,
    /// Bearer token for the restricted legacy SAR missions' CMR collections.
    /// Injected by the service layer; `None` leaves those searches
    /// unauthenticated, which CMR answers with zero granules.
    legacy_cmr_token: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    /// On-failure upstream status probe seat. Production clients carry the
    /// reviewed ASF adapter; loopback test clients stay disabled unless a test
    /// injects a loopback adapter explicitly.
    upstream_status: crate::diagnostics::UpstreamStatusProbe,
    #[cfg(feature = "s1-live-acceptance")]
    live_trace: Option<Arc<LiveAcceptanceTrace>>,
}

#[cfg(feature = "s1-live-acceptance")]
const S1_LIVE_TRACE_PATH_ENV: &str = "INSAR_S1_LIVE_TRACE_PATH";

#[cfg(feature = "s1-live-acceptance")]
struct LiveAcceptanceTrace {
    file: Mutex<File>,
}

#[cfg(feature = "s1-live-acceptance")]
static NEXT_LIVE_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "s1-live-acceptance")]
static LIVE_TRACE_REGISTRY: OnceLock<Mutex<BTreeMap<PathBuf, Weak<LiveAcceptanceTrace>>>> =
    OnceLock::new();

#[cfg(feature = "s1-live-acceptance")]
impl LiveAcceptanceTrace {
    fn from_environment() -> ProviderResult<Option<Arc<Self>>> {
        let Some(raw_path) = std::env::var_os(S1_LIVE_TRACE_PATH_ENV) else {
            return Ok(None);
        };
        let path = PathBuf::from(raw_path);
        if !path.is_absolute() || path.parent().is_none() {
            return Err(http_error(
                "V3_PROVIDER_CONFIGURATION_INVALID",
                "S1 实机验收跟踪路径无效",
                "live_trace_path",
                None,
            ));
        }
        Self::open(&path).map(Some)
    }

    fn open(path: &std::path::Path) -> ProviderResult<Arc<Self>> {
        let registry = LIVE_TRACE_REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut registry = registry.lock().map_err(|_| {
            http_error(
                "V3_PROVIDER_CONFIGURATION_INVALID",
                "无法锁定 S1 实机验收跟踪文件",
                "live_trace_lock",
                None,
            )
        })?;
        if let Some(existing) = registry.get(path).and_then(Weak::upgrade) {
            return Ok(existing);
        }
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .map_err(|_| {
                http_error(
                    "V3_PROVIDER_CONFIGURATION_INVALID",
                    "无法打开 S1 实机验收跟踪文件",
                    "live_trace_create",
                    None,
                )
            })?;
        let trace = Arc::new(Self {
            file: Mutex::new(file),
        });
        registry.insert(path.to_path_buf(), Arc::downgrade(&trace));
        Ok(trace)
    }

    fn request_started(
        &self,
        operation: &str,
        round: u32,
        method: &str,
        endpoint: &str,
        params: &BTreeMap<String, String>,
    ) -> u64 {
        let request_id = NEXT_LIVE_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        let intersects_with = params.get("intersectsWith");
        let intersects_with_sha256 = intersects_with.map(|value| {
            let mut digest = Sha256::new();
            digest.update(value.as_bytes());
            format!("{:x}", digest.finalize())
        });
        let event = serde_json::json!({
            "event": "asf_request_started",
            "at_unix_ms": unix_time_millis(),
            "process_id": std::process::id(),
            "request_id": request_id,
            "operation": operation,
            "round": round,
            "method": method,
            "endpoint": endpoint,
            "parameter_names": params.keys().collect::<Vec<_>>(),
            "output": params.get("output"),
            "max_results": params.get("maxResults"),
            "processing_level": params.get("processingLevel"),
            "beam_mode": params.get("beamMode"),
            "polarization": params.get("polarization"),
            "flight_direction": params.get("flightDirection"),
            "bbox_parameter_present": params.contains_key("bbox"),
            "intersects_with_sha256": intersects_with_sha256,
            "intersects_with_bytes": intersects_with.map(|value| value.len()),
        });
        self.write_event(&event);
        request_id
    }

    fn request_finished<T>(&self, request_id: u64, result: &ProviderResult<T>) {
        let event = match result {
            Ok(_) => serde_json::json!({
                "event": "asf_request_finished",
                "at_unix_ms": unix_time_millis(),
                "process_id": std::process::id(),
                "request_id": request_id,
                "outcome": "success",
                "error_code": null,
                "http_status": null,
                "retryable": false,
            }),
            Err(error) => serde_json::json!({
                "event": "asf_request_finished",
                "at_unix_ms": unix_time_millis(),
                "process_id": std::process::id(),
                "request_id": request_id,
                "outcome": "error",
                "error_code": error.code,
                "http_status": error.debug_context.get("status"),
                "category": error.debug_context.get("category"),
                "retryable": retryable_metadata_error(error),
            }),
        };
        self.write_event(&event);
    }

    fn write_event(&self, event: &Value) {
        let Ok(mut file) = self.file.lock() else {
            return;
        };
        if let Ok(mut encoded) = serde_json::to_vec(event) {
            encoded.push(b'\n');
            let _ = file.write_all(&encoded);
            let _ = file.flush();
        }
    }
}

#[cfg(all(test, feature = "s1-live-acceptance"))]
mod live_trace_tests {
    use super::*;

    #[test]
    fn multiple_production_clients_can_share_one_live_trace_file() {
        let path = std::env::temp_dir().join(format!(
            "insar-s1-live-shared-trace-{}-{}.jsonl",
            std::process::id(),
            unix_time_millis()
        ));
        let first = LiveAcceptanceTrace::open(&path).expect("first trace handle");
        let second = LiveAcceptanceTrace::open(&path).expect("second trace handle");
        assert!(Arc::ptr_eq(&first, &second));
        let params = BTreeMap::from([("output".to_owned(), "geojson".to_owned())]);
        let first_id =
            first.request_started("metadata", 1, "POST", "https://example.test", &params);
        let second_id =
            second.request_started("metadata", 1, "POST", "https://example.test", &params);
        assert_ne!(first_id, second_id);
        drop(first);
        drop(second);

        let lines = std::fs::read_to_string(&path).expect("shared trace evidence");
        let events = lines
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("one JSON event per line"))
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 2);
        assert!(events
            .iter()
            .all(|event| event["event"] == "asf_request_started"));
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(feature = "s1-live-acceptance")]
fn unix_time_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

impl AsfHttpClient {
    pub fn production() -> ProviderResult<Self> {
        Self::production_with_network_policy(ProviderNetworkPolicy::system())
    }

    pub fn production_with_network_policy(
        network_policy: ProviderNetworkPolicy,
    ) -> ProviderResult<Self> {
        Self::build(
            RemoteEndpoints::production(),
            HttpLimits::default(),
            network_policy.route(),
            false,
        )
    }

    #[cfg(feature = "nisar-subset-live-acceptance")]
    #[doc(hidden)]
    pub fn production_for_nisar_exact_identity_canary() -> ProviderResult<Self> {
        let limits = HttpLimits {
            max_json_bytes: 2 * 1024 * 1024,
            ..HttpLimits::default()
        };
        Self::build(
            RemoteEndpoints::production(),
            limits,
            ProxyPolicy::System,
            false,
        )
    }

    #[doc(hidden)]
    pub fn with_test_endpoints(
        endpoints: RemoteEndpoints,
        limits: HttpLimits,
    ) -> ProviderResult<Self> {
        if !endpoints
            .asf_search
            .host_str()
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .is_some_and(|address| address.is_loopback())
            || !endpoints
                .cmr_granules
                .host_str()
                .and_then(|host| host.parse::<std::net::IpAddr>().ok())
                .is_some_and(|address| address.is_loopback())
            || !endpoints
                .cmr_umm_granules
                .host_str()
                .and_then(|host| host.parse::<std::net::IpAddr>().ok())
                .is_some_and(|address| address.is_loopback())
        {
            return Err(http_error(
                "V3_PROVIDER_CONFIGURATION_INVALID",
                "测试 Provider 只允许使用本机回环地址",
                "invalid_test_endpoint",
                None,
            ));
        }
        Self::build(endpoints, limits, ProxyPolicy::Direct, true)
    }

    fn build(
        endpoints: RemoteEndpoints,
        limits: HttpLimits,
        proxy_policy: ProxyPolicy,
        test_endpoint: bool,
    ) -> ProviderResult<Self> {
        if limits.max_json_bytes == 0
            || limits.max_count_bytes == 0
            || limits.connect_timeout.is_zero()
            || limits.request_timeout.is_zero()
        {
            return Err(http_error(
                "V3_PROVIDER_CONFIGURATION_INVALID",
                "ASF Provider 网络限制无效",
                "invalid_http_limits",
                None,
            ));
        }
        let mut builder = Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(limits.connect_timeout)
            .timeout(limits.request_timeout)
            // The official ASF multipart endpoint has been observed to leave
            // negotiated HTTP/2 uploads open indefinitely on the supported
            // Windows desktop path. ASF accepts HTTP/1.1; pinning that protocol
            // keeps the existing request deadline and cancellation contract
            // effective without changing query parameters or spatial authority.
            .http1_only()
            // Provider-owned retry policy below is the sole retry authority.
            .retry(reqwest::retry::never());
        if test_endpoint {
            // Loopback test servers are plain HTTP; skipping the macOS Keychain
            // system root-certificate scan avoids multi-second test startup stalls.
            builder = builder.tls_built_in_root_certs(false);
        }
        builder = crate::network_proxy::blocking_builder_with_proxy(builder, proxy_policy);
        let client = builder.build().map_err(|_| {
            http_error(
                "V3_PROVIDER_CONFIGURATION_INVALID",
                "无法初始化 ASF Provider 网络客户端",
                "client_build",
                None,
            )
        })?;
        #[cfg(feature = "s1-live-acceptance")]
        let live_trace = if proxy_policy == ProxyPolicy::Direct {
            None
        } else {
            LiveAcceptanceTrace::from_environment()?
        };
        Ok(Self {
            client,
            endpoints,
            limits,
            legacy_cmr_token: None,
            upstream_status: if test_endpoint {
                crate::diagnostics::UpstreamStatusProbe::disabled()
            } else {
                crate::diagnostics::UpstreamStatusProbe::for_provider(
                    "asf",
                    insar_core::ProviderNetworkPolicy::from(proxy_policy),
                )
            },
            #[cfg(feature = "s1-live-acceptance")]
            live_trace,
        })
    }

    /// Injects an explicit on-failure upstream status probe adapter (loopback
    /// tests). Production clients keep the reviewed ASF adapter.
    #[doc(hidden)]
    pub fn with_upstream_status_probe(
        mut self,
        probe: crate::diagnostics::UpstreamStatusProbe,
    ) -> Self {
        self.upstream_status = probe;
        self
    }

    /// Shared ASF failure classification point: a qualifying transport or 5xx
    /// failure records the on-failure upstream status probe (300s TTL cache).
    /// The legacy CMR bearer token, when present, is registered on the scrubber.
    fn record_failure(&self, failure: crate::diagnostics::UpstreamFailureKind) {
        let token = self
            .legacy_cmr_token
            .as_ref()
            .and_then(|provider| provider());
        let secrets: Vec<&str> = token.iter().map(String::as_str).collect();
        let _ = self.upstream_status.record_with_secrets(failure, &secrets);
    }

    fn transport_error(&self, error: reqwest::Error) -> ContractError {
        let failure = crate::diagnostics::classify_transport_failure(&error);
        self.record_failure(failure);
        sanitized_transport_error(error)
    }

    /// Inject the Earthdata bearer-token provider used for the restricted
    /// legacy SAR missions' CMR searches. The service layer owns credential
    /// resolution; this crate only carries the opaque token forward.
    pub fn with_legacy_cmr_token_provider(
        mut self,
        provider: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    ) -> Self {
        self.legacy_cmr_token = Some(provider);
        self
    }

    pub fn asf_geojson(
        &self,
        params: &BTreeMap<String, String>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Value> {
        self.check_cancelled(cancelled)?;
        let is_live_sentinel1 = self
            .endpoints
            .asf_search
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("api.daac.asf.alaska.edu"))
            && params
                .get("dataset")
                .is_some_and(|dataset| dataset.eq_ignore_ascii_case("SENTINEL-1"));
        let effective_params = if is_live_sentinel1 {
            let mut cow = params.clone();
            if let Some(wkt) = cow.get("intersectsWith").filter(|wkt| wkt.len() > 1024) {
                if let Some((west, south, east, north)) = wkt_bounding_box(wkt) {
                    cow.insert(
                        "intersectsWith".to_string(),
                        format!(
                            "POLYGON(({west} {south},{east} {south},{east} {north},{west} {north},{west} {south}))"
                        ),
                    );
                }
            }
            cow
        } else {
            params.clone()
        };
        let mut last_error = None;
        for round in 0..ASF_SEARCH_REQUEST_ATTEMPTS {
            for method in asf_request_methods(&self.endpoints.asf_search, &effective_params) {
                self.check_cancelled(cancelled)?;
                let trace_id =
                    self.trace_request("asf_geojson", round + 1, &method, &effective_params);
                let mut request = if method == Method::POST {
                    self.client
                        .post(self.endpoints.asf_search.clone())
                        .form(&effective_params)
                } else {
                    self.client
                        .get(self.endpoints.asf_search.clone())
                        .query(&effective_params)
                };
                if is_live_sentinel1 {
                    request = request.timeout(Duration::from_secs(10));
                }
                let result = self.send_json(request, self.limits.max_json_bytes, cancelled);
                self.trace_result(trace_id, &result);
                match result {
                    Ok(value) if value.is_object() => return Ok(value),
                    Ok(_) => {
                        last_error = Some(http_error(
                            "ASF002",
                            "ASF 元数据检索失败：服务器返回内容不是 JSON 对象",
                            "invalid_json_shape",
                            None,
                        ));
                    }
                    Err(error) if error.code == "DL001" => return Err(error),
                    Err(error) => last_error = Some(error),
                }
            }
            if last_error
                .as_ref()
                .is_some_and(|error| !retryable_metadata_error(error))
            {
                return Err(last_error.take().expect("terminal ASF error is present"));
            }
            if is_live_sentinel1 {
                if let Ok(fallback) = self.asf_sentinel1_cmr_geojson_fallback(params, cancelled) {
                    return Ok(fallback);
                }
            }
            if round + 1 < ASF_SEARCH_REQUEST_ATTEMPTS {
                wait_metadata_retry(round + 1, last_error.as_ref(), cancelled)?;
            }
        }
        if is_live_sentinel1 {
            if let Ok(fallback) = self.asf_sentinel1_cmr_geojson_fallback(params, cancelled) {
                return Ok(fallback);
            }
        }
        Err(last_error.unwrap_or_else(|| {
            http_error(
                "ASF002",
                "ASF 元数据检索失败：网络请求未完成",
                "request_failed",
                None,
            )
        }))
    }

    fn build_cmr_fallback_base_params(
        params: &BTreeMap<String, String>,
    ) -> Option<CmrFallbackBaseParams> {
        let requested_max = params
            .get("maxResults")
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(250);
        let target_limit = requested_max.clamp(1, 260);
        let level_upper = params
            .get("processingLevel")
            .map(|level| level.trim().to_ascii_uppercase())
            .unwrap_or_default();
        let level_tokens: Vec<&str> = level_upper
            .split(',')
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .collect();
        let include_slc =
            level_tokens.is_empty() || level_tokens.iter().any(|token| token.contains("SLC"));
        let include_grd = level_tokens.iter().any(|token| token.contains("GRD"));
        let mut collections: Vec<&'static str> = Vec::new();
        if include_slc {
            if let Some(ids) = super::cmr::collection_ids("SLC") {
                collections.extend_from_slice(ids);
            }
        }
        if include_grd {
            if let Some(ids) = super::cmr::collection_ids("GRD") {
                collections.extend_from_slice(ids);
            }
        }
        if collections.is_empty() {
            return None;
        }

        let has_non_empty_param = |key: &str| {
            params
                .get(key)
                .is_some_and(|value| !value.trim().is_empty())
        };
        let has_specific_grd_level = level_tokens
            .iter()
            .any(|token| *token != "SLC" && *token != "GRD");
        let has_post_filter = has_non_empty_param("polarization")
            || has_non_empty_param("beamMode")
            || has_non_empty_param("flightDirection")
            || has_non_empty_param("relativeOrbit")
            || has_non_empty_param("frame")
            || has_non_empty_param("asfFrame")
            || has_non_empty_param("platform")
            || has_specific_grd_level;
        let page_size = if has_post_filter {
            target_limit.clamp(200, 250)
        } else {
            target_limit
        };

        let mut cmr_params = vec![
            ("page_size".to_string(), page_size.to_string()),
            ("sort_key".to_string(), "-start_date".to_string()),
        ];
        for collection_id in collections {
            cmr_params.push((
                "collection_concept_id".to_string(),
                collection_id.to_string(),
            ));
        }
        let start = params.get("start").map(String::as_str).unwrap_or("");
        let end = params.get("end").map(String::as_str).unwrap_or("");
        if !start.is_empty() || !end.is_empty() {
            cmr_params.push(("temporal".to_string(), format!("{start},{end}")));
        }
        if let Some(wkt) = params.get("intersectsWith") {
            if let Some((west, south, east, north)) = wkt_bounding_box(wkt) {
                cmr_params.push((
                    "bounding_box".to_string(),
                    format!("{west},{south},{east},{north}"),
                ));
            }
        }
        if let Some(raw_dir) = params.get("flightDirection") {
            let mut dirs: Vec<&'static str> = raw_dir
                .split(',')
                .filter_map(|token| match token.trim().to_ascii_uppercase().as_str() {
                    "A" | "ASC" | "ASCENDING" => Some("ASCENDING"),
                    "D" | "DESC" | "DESCENDING" => Some("DESCENDING"),
                    _ => None,
                })
                .collect();
            dirs.sort_unstable();
            dirs.dedup();
            if let [single_dir] = dirs.as_slice() {
                super::query::push_cmr_attribute(
                    &mut cmr_params,
                    "ASCENDING_DESCENDING",
                    single_dir,
                );
            }
        }
        if let Some(orbit) = params
            .get("relativeOrbit")
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .filter(|val| *val > 0)
        {
            super::query::push_cmr_integer_attribute(&mut cmr_params, "PATH_NUMBER", orbit);
        }
        if let Some(frame) = params
            .get("frame")
            .or_else(|| params.get("asfFrame"))
            .and_then(|raw| raw.trim().parse::<u64>().ok())
        {
            super::query::push_cmr_integer_attribute(&mut cmr_params, "FRAME_NUMBER", frame);
        }

        Some((cmr_params, target_limit, page_size, has_post_filter))
    }

    fn asf_sentinel1_cmr_geojson_fallback(
        &self,
        params: &BTreeMap<String, String>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Value> {
        const MAX_CMR_FALLBACK_PAGES: u64 = 4;

        self.check_cancelled(cancelled)?;
        let Some((base_params, target_limit, page_size, has_post_filter)) =
            Self::build_cmr_fallback_base_params(params)
        else {
            return Ok(serde_json::json!({
                "type": "FeatureCollection",
                "features": [],
            }));
        };

        let mut cmr_urls = vec![self.endpoints.cmr_umm_granules.clone()];
        if self.endpoints.cmr_granules != self.endpoints.cmr_umm_granules {
            cmr_urls.push(self.endpoints.cmr_granules.clone());
        }
        let max_pages = if has_post_filter {
            MAX_CMR_FALLBACK_PAGES
        } else {
            1
        };
        let mut active_url: Option<Url> = None;
        let mut matched_features: Vec<insar_core::AsfRawFeature> = Vec::new();
        let mut seen_keys = std::collections::BTreeSet::new();

        for page_num in 1..=max_pages {
            self.check_cancelled(cancelled)?;
            let mut page_params = base_params.clone();
            page_params.push(("page_num".to_string(), page_num.to_string()));

            let mut page_value = None;
            let mut last_error = None;
            let urls_to_try: Vec<Url> = match &active_url {
                Some(url) => vec![url.clone()],
                None => cmr_urls.clone(),
            };
            for url in urls_to_try {
                let request = self
                    .client
                    .get(url.clone())
                    .query(&page_params)
                    .timeout(Duration::from_secs(35));
                match self.send_json(request, self.limits.max_json_bytes, cancelled) {
                    Ok(parsed) => {
                        active_url = Some(url);
                        page_value = Some(parsed);
                        break;
                    }
                    Err(error) if error.code == "DL001" => return Err(error),
                    Err(error) => last_error = Some(error),
                }
            }

            let value = match page_value {
                Some(v) => v,
                None => {
                    if page_num == 1 {
                        return Err(last_error.unwrap_or_else(|| {
                            http_error(
                                "ASF002",
                                "CMR 降级元数据检索失败",
                                "cmr_fallback_failed",
                                None,
                            )
                        }));
                    }
                    break;
                }
            };

            let (raw_count, page_features): (usize, Vec<insar_core::AsfRawFeature>) =
                if let Some(items) = value.get("items").and_then(Value::as_array) {
                    (
                        items.len(),
                        items
                            .iter()
                            .filter_map(Value::as_object)
                            .filter_map(cmr_umm_item_to_asf_geojson_feature)
                            .collect(),
                    )
                } else {
                    let entries = value
                        .get("feed")
                        .and_then(|feed| feed.get("entry"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    (
                        entries.len(),
                        entries
                            .iter()
                            .filter_map(Value::as_object)
                            .filter_map(cmr_entry_to_asf_geojson_feature)
                            .collect(),
                    )
                };

            for feature in page_features {
                if !cmr_feature_matches_asf_params(&feature, params) {
                    continue;
                }
                let dedup_key = feature
                    .properties
                    .get("fileID")
                    .or_else(|| feature.properties.get("sceneName"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("idx:{}", matched_features.len()));
                if seen_keys.insert(dedup_key) {
                    matched_features.push(feature);
                    if matched_features.len() >= target_limit as usize {
                        break;
                    }
                }
            }

            if matched_features.len() >= target_limit as usize
                || raw_count == 0
                || (raw_count as u64) < page_size
            {
                break;
            }
        }

        matched_features.truncate(target_limit as usize);
        Ok(serde_json::json!({
            "type": "FeatureCollection",
            "features": matched_features,
        }))
    }

    pub fn asf_count(
        &self,
        params: &BTreeMap<String, String>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Option<u64>> {
        let mut params = params.clone();
        params.insert("output".to_string(), "count".to_string());
        params.remove("maxResults");
        let mut last_error = None;
        for round in 0..ASF_SEARCH_REQUEST_ATTEMPTS {
            for method in asf_request_methods(&self.endpoints.asf_search, &params) {
                self.check_cancelled(cancelled)?;
                let trace_id = self.trace_request("asf_count", round + 1, &method, &params);
                let request = if method == Method::POST {
                    self.client
                        .post(self.endpoints.asf_search.clone())
                        .form(&params)
                } else {
                    self.client
                        .get(self.endpoints.asf_search.clone())
                        .query(&params)
                };
                let result = self.send_bytes(request, self.limits.max_count_bytes, cancelled);
                self.trace_result(trace_id, &result);
                match result {
                    Ok(bytes) => {
                        if let Some(count) = parse_count(&bytes) {
                            return Ok(Some(count));
                        }
                    }
                    Err(error) if error.code == "DL001" => return Err(error),
                    Err(error) => last_error = Some(error),
                }
            }
            if last_error
                .as_ref()
                .is_some_and(|error| !retryable_metadata_error(error))
            {
                return Ok(None);
            }
            if round + 1 < ASF_SEARCH_REQUEST_ATTEMPTS {
                wait_metadata_retry(round + 1, last_error.as_ref(), cancelled)?;
            }
        }
        Ok(None)
    }

    #[cfg(feature = "s1-live-acceptance")]
    fn trace_request(
        &self,
        operation: &str,
        round: u32,
        method: &Method,
        params: &BTreeMap<String, String>,
    ) -> Option<u64> {
        self.live_trace.as_ref().map(|trace| {
            trace.request_started(
                operation,
                round,
                method.as_str(),
                self.endpoints.asf_search.as_str(),
                params,
            )
        })
    }

    #[cfg(not(feature = "s1-live-acceptance"))]
    fn trace_request(
        &self,
        _operation: &str,
        _round: u32,
        _method: &Method,
        _params: &BTreeMap<String, String>,
    ) -> Option<u64> {
        None
    }

    #[cfg(feature = "s1-live-acceptance")]
    fn trace_result<T>(&self, trace_id: Option<u64>, result: &ProviderResult<T>) {
        if let (Some(trace), Some(trace_id)) = (&self.live_trace, trace_id) {
            trace.request_finished(trace_id, result);
        }
    }

    #[cfg(not(feature = "s1-live-acceptance"))]
    fn trace_result<T>(&self, _trace_id: Option<u64>, _result: &ProviderResult<T>) {}

    pub fn cmr_json(
        &self,
        params: &[(String, String)],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Value> {
        let mut last_error = None;
        for round in 0..CMR_REQUEST_ROUNDS {
            self.check_cancelled(cancelled)?;
            let request = self
                .client
                .get(self.endpoints.cmr_granules.clone())
                .query(params);
            match self.send_json(request, self.limits.max_json_bytes, cancelled) {
                Ok(value) if value.is_object() => return Ok(value),
                Ok(_) => {
                    last_error = Some(http_error(
                        "ASF002",
                        "CMR 备用检索失败：服务器返回内容不是 JSON 对象",
                        "invalid_json_shape",
                        None,
                    ));
                }
                Err(error) if error.code == "DL001" => return Err(error),
                Err(error) => last_error = Some(error),
            }
            if round + 1 < CMR_REQUEST_ROUNDS {
                wait_metadata_retry(round + 1, last_error.as_ref(), cancelled)?;
            }
        }
        Err(last_error.unwrap_or_else(|| {
            http_error(
                "ASF002",
                "CMR 备用检索失败：网络请求未完成",
                "request_failed",
                None,
            )
        }))
    }

    /// One bounded CMR UMM request. Catalogue pagination owns retry and request
    /// budgets, so this seam deliberately performs exactly one HTTP request.
    pub(crate) fn cmr_catalog_json(
        &self,
        params: &[(String, String)],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Value> {
        self.check_cancelled(cancelled)?;
        let request = self
            .client
            .get(self.endpoints.cmr_umm_granules.clone())
            .query(params);
        self.send_json(request, self.limits.max_json_bytes, cancelled)
    }

    /// One authenticated CMR granule JSON page for the restricted legacy SAR
    /// missions (ERS-1/2, RADARSAT-1, JERS-1). Their collections hide all
    /// granules from anonymous queries, so the request fails closed when no
    /// Earthdata token can be resolved instead of silently returning zero.
    pub(crate) fn cmr_legacy_json(
        &self,
        params: &[(String, String)],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Value> {
        self.check_cancelled(cancelled)?;
        let Some(token_provider) = self.legacy_cmr_token.as_ref() else {
            write_legacy_cmr_diagnostic(&self.endpoints.cmr_granules, params, false, None);
            return Err(http_error(
                "ASF_LEGACY_LOGIN_REQUIRED",
                "该历史卫星数据集为受限馆藏，检索需要 Earthdata 登录凭据",
                "legacy_cmr_token_missing",
                None,
            ));
        };
        let Some(token) = token_provider().filter(|token| !token.trim().is_empty()) else {
            write_legacy_cmr_diagnostic(&self.endpoints.cmr_granules, params, false, None);
            return Err(http_error(
                "ASF_LEGACY_LOGIN_REQUIRED",
                "该历史卫星数据集为受限馆藏，检索需要 Earthdata 登录凭据",
                "legacy_cmr_token_unavailable",
                None,
            ));
        };
        let mut last_error = None;
        for round in 0..CMR_REQUEST_ROUNDS {
            self.check_cancelled(cancelled)?;
            let request = self
                .client
                .get(self.endpoints.cmr_granules.clone())
                .query(params)
                .bearer_auth(token.trim());
            match self.send_json(request, self.limits.max_json_bytes, cancelled) {
                Ok(value) if value.is_object() => {
                    write_legacy_cmr_diagnostic(&self.endpoints.cmr_granules, params, true, None);
                    return Ok(value);
                }
                Ok(_) => {
                    last_error = Some(http_error(
                        "ASF002",
                        "CMR 受限数据集检索失败：服务器返回内容不是 JSON 对象",
                        "invalid_json_shape",
                        None,
                    ));
                }
                Err(error) if error.code == "DL001" => return Err(error),
                Err(error) => last_error = Some(error),
            }
            if round + 1 < CMR_REQUEST_ROUNDS {
                wait_metadata_retry(round + 1, last_error.as_ref(), cancelled)?;
            }
        }
        Err(last_error.unwrap_or_else(|| {
            http_error(
                "ASF002",
                "CMR 受限数据集检索失败：网络请求未完成",
                "request_failed",
                None,
            )
        }))
    }

    /// Authenticated CMR granule count for the restricted legacy SAR
    /// missions, read from the `CMR-Hits` response header of a one-record
    /// page (the same signal CMR exposes for open collections).
    pub(crate) fn cmr_legacy_count(
        &self,
        params: &[(String, String)],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Option<u64>> {
        self.check_cancelled(cancelled)?;
        let Some(token_provider) = self.legacy_cmr_token.as_ref() else {
            write_legacy_cmr_diagnostic(&self.endpoints.cmr_granules, params, false, None);
            return Err(http_error(
                "ASF_LEGACY_LOGIN_REQUIRED",
                "该历史卫星数据集为受限馆藏，检索需要 Earthdata 登录凭据",
                "legacy_cmr_token_missing",
                None,
            ));
        };
        let Some(token) = token_provider().filter(|token| !token.trim().is_empty()) else {
            write_legacy_cmr_diagnostic(&self.endpoints.cmr_granules, params, false, None);
            return Err(http_error(
                "ASF_LEGACY_LOGIN_REQUIRED",
                "该历史卫星数据集为受限馆藏，检索需要 Earthdata 登录凭据",
                "legacy_cmr_token_unavailable",
                None,
            ));
        };
        self.check_cancelled(cancelled)?;
        let request = self
            .client
            .get(self.endpoints.cmr_granules.clone())
            .query(params)
            .bearer_auth(token.trim());
        let started = Instant::now();
        let request_summary = safe_request_summary(&request);
        let response = match request.send() {
            Ok(response) => response,
            Err(error) => {
                let error = self.transport_error(error);
                write_http_diagnostic(request_summary.as_ref(), started, None, None, Some(&error));
                return Err(error);
            }
        };
        self.check_cancelled(cancelled)?;
        let status = response.status().as_u16();
        let hits = response
            .headers()
            .get("CMR-Hits")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        let bytes =
            match read_bounded_response(self, response, self.limits.max_count_bytes, cancelled) {
                Ok(bytes) => bytes,
                Err(error) => {
                    write_http_diagnostic(
                        request_summary.as_ref(),
                        started,
                        Some(status),
                        None,
                        Some(&error),
                    );
                    return Err(error);
                }
            };
        write_http_diagnostic(
            request_summary.as_ref(),
            started,
            Some(status),
            returned_record_count(&bytes),
            None,
        );
        if !(200..300).contains(&status) {
            return Err(http_error(
                "ASF002",
                "CMR 受限数据集计数失败",
                "http_status",
                Some(status),
            ));
        }
        write_legacy_cmr_diagnostic(&self.endpoints.cmr_granules, params, true, hits);
        Ok(hits)
    }

    /// One bounded CMR UMM request using the server's stateless Search After
    /// contract. `page_num` is deliberately removed because CMR forbids mixing
    /// it with the `CMR-Search-After` request header.
    pub(crate) fn cmr_catalog_page(
        &self,
        params: &[(String, String)],
        search_after: Option<&str>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<CmrUmmPage> {
        match self.cmr_catalog_page_once(params, search_after, cancelled) {
            Err(error)
                if matches!(
                    error.code.as_str(),
                    "ASF_TIMEOUT"
                        | "ASF_SERVER_ERROR"
                        | "ASF_TRANSPORT_FAILED"
                        | "ASF_RATE_LIMITED"
                ) =>
            {
                wait_metadata_retry(1, Some(&error), cancelled)?;
                self.cmr_catalog_page_once(params, search_after, cancelled)
            }
            result => result,
        }
    }

    fn cmr_catalog_page_once(
        &self,
        params: &[(String, String)],
        search_after: Option<&str>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<CmrUmmPage> {
        self.check_cancelled(cancelled)?;
        let search_params = params
            .iter()
            .filter(|(name, _)| name != "page_num")
            .collect::<Vec<_>>();
        let mut request = self
            .client
            .get(self.endpoints.cmr_umm_granules.clone())
            .query(&search_params);
        if let Some(value) = search_after {
            request = request.header("CMR-Search-After", value);
        }
        let started = Instant::now();
        let request_summary = safe_request_summary(&request);
        let response = match request.send() {
            Ok(response) => response,
            Err(error) => {
                let error = self.transport_error(error);
                write_http_diagnostic(request_summary.as_ref(), started, None, None, Some(&error));
                return Err(error);
            }
        };
        self.check_cancelled(cancelled)?;
        let status = response.status().as_u16();
        let search_after = response
            .headers()
            .get("CMR-Search-After")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let timed_out = ["CMR-Time-Out", "CMR-Timed-Out"]
            .iter()
            .filter_map(|name| response.headers().get(*name))
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.eq_ignore_ascii_case("true"));
        let bytes =
            match read_bounded_response(self, response, self.limits.max_json_bytes, cancelled) {
                Ok(bytes) => bytes,
                Err(error) => {
                    write_http_diagnostic(
                        request_summary.as_ref(),
                        started,
                        Some(status),
                        None,
                        Some(&error),
                    );
                    return Err(error);
                }
            };
        write_http_diagnostic(
            request_summary.as_ref(),
            started,
            Some(status),
            returned_record_count(&bytes),
            None,
        );
        let value = serde_json::from_slice(&bytes).map_err(|_| {
            http_error(
                "ASF002",
                "元数据服务返回的 JSON 内容无效",
                "invalid_json",
                None,
            )
        })?;
        Ok(CmrUmmPage {
            value,
            search_after,
            timed_out,
            search_after_capable: true,
        })
    }

    #[cfg(feature = "nisar-subset-live-acceptance")]
    pub(crate) fn cmr_catalog_json_with_status(
        &self,
        params: &[(String, String)],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<(u16, usize, Value)> {
        self.check_cancelled(cancelled)?;
        let request = self
            .client
            .get(self.endpoints.cmr_umm_granules.clone())
            .query(params);
        let response = request
            .send()
            .map_err(|error| self.transport_error(error))?;
        self.check_cancelled(cancelled)?;
        let status = response.status().as_u16();
        let bytes = read_bounded_response(self, response, self.limits.max_json_bytes, cancelled)?;
        let body_bytes = bytes.len();
        let value = serde_json::from_slice(&bytes).map_err(|_| {
            http_error(
                "ASF002",
                "元数据服务返回的 JSON 内容无效",
                "invalid_json",
                None,
            )
        })?;
        Ok((status, body_bytes, value))
    }

    fn send_json(
        &self,
        request: RequestBuilder,
        limit: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Value> {
        let bytes = self.send_bytes(request, limit, cancelled)?;
        serde_json::from_slice(&bytes).map_err(|_| {
            http_error(
                "ASF002",
                "元数据服务返回的 JSON 内容无效",
                "invalid_json",
                None,
            )
        })
    }

    fn send_bytes(
        &self,
        request: RequestBuilder,
        limit: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> ProviderResult<Vec<u8>> {
        self.check_cancelled(cancelled)?;
        let started = Instant::now();
        let request_summary = safe_request_summary(&request);
        let response = match request.send() {
            Ok(response) => response,
            Err(error) => {
                let error = self.transport_error(error);
                write_http_diagnostic(request_summary.as_ref(), started, None, None, Some(&error));
                return Err(error);
            }
        };
        self.check_cancelled(cancelled)?;
        let status = response.status().as_u16();
        let result = read_bounded_response(self, response, limit, cancelled);
        match &result {
            Ok(bytes) => write_http_diagnostic(
                request_summary.as_ref(),
                started,
                Some(status),
                returned_record_count(bytes),
                None,
            ),
            Err(error) => write_http_diagnostic(
                request_summary.as_ref(),
                started,
                Some(status),
                None,
                Some(error),
            ),
        }
        result
    }

    fn check_cancelled(&self, cancelled: &(dyn Fn() -> bool + Sync)) -> ProviderResult<()> {
        if cancelled() {
            Err(cancelled_error())
        } else {
            Ok(())
        }
    }
}

#[derive(Debug)]
struct SafeRequestSummary {
    method: String,
    endpoint: String,
}

fn safe_request_summary(builder: &RequestBuilder) -> Option<SafeRequestSummary> {
    let request = builder.try_clone()?.build().ok()?;
    Some(SafeRequestSummary {
        method: request.method().as_str().to_owned(),
        endpoint: safe_endpoint(request.url()),
    })
}

fn safe_endpoint(url: &Url) -> String {
    let host = url.host_str().unwrap_or("unknown-host");
    let port = url
        .port()
        .map(|value| format!(":{value}"))
        .unwrap_or_default();
    format!("{}://{}{}{}", url.scheme(), host, port, url.path())
}

fn diagnostic_enabled() -> bool {
    std::env::var("INSAR_DIAGNOSTIC_ASF_SEARCH")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

/// `INSAR_DIAGNOSTIC_CATALOGUE` gate, shared with the service layer's
/// catalogue diagnostics. Emits one structured line per legacy-CMR request:
/// endpoint path, requested collection short names, the response's CMR-Hits
/// header, and whether a bearer token was attached. The token value itself
/// is never included.
fn legacy_cmr_diagnostic_enabled() -> bool {
    std::env::var_os("INSAR_DIAGNOSTIC_CATALOGUE").is_some()
        || std::env::var_os("INSAR_DIAGNOSTIC_ASF_SEARCH").is_some()
}

fn write_legacy_cmr_diagnostic(
    endpoint: &Url,
    params: &[(String, String)],
    token_attached: bool,
    hits: Option<u64>,
) {
    if !legacy_cmr_diagnostic_enabled() {
        return;
    }
    let short_names = params
        .iter()
        .filter(|(name, _)| name == "shortName")
        .map(|(_, value)| value.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let hits = hits
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unreported".to_owned());
    eprintln!(
        "INSAR_CATALOGUE_DIAGNOSTIC route=legacy_cmr endpoint={} collections={} token_attached={} hits={}",
        safe_endpoint(endpoint),
        short_names,
        token_attached,
        hits
    );
}

fn returned_record_count(bytes: &[u8]) -> Option<u64> {
    let value = serde_json::from_slice::<Value>(bytes).ok()?;
    value
        .get("features")
        .and_then(Value::as_array)
        .or_else(|| value.get("items").and_then(Value::as_array))
        .or_else(|| {
            value
                .get("feed")
                .and_then(|feed| feed.get("entry"))
                .and_then(Value::as_array)
        })
        .and_then(|items| u64::try_from(items.len()).ok())
}

fn write_http_diagnostic(
    request: Option<&SafeRequestSummary>,
    started: Instant,
    status: Option<u16>,
    returned_records: Option<u64>,
    error: Option<&ContractError>,
) {
    if !diagnostic_enabled() {
        return;
    }
    let event = serde_json::json!({
        "event": "asf_http_request_finished",
        "method": request.map(|value| value.method.as_str()),
        "endpoint": request.map(|value| value.endpoint.as_str()),
        "elapsed_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "http_status": status,
        "returned_records": returned_records,
        "error_code": error.map(|value| value.code.as_str()),
    });
    eprintln!("INSAR_ASF_HTTP_DIAGNOSTIC {event}");
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;

    #[test]
    fn safe_endpoint_drops_credentials_query_and_fragment() {
        let url = Url::parse("https://owner:secret@example.test/search/path?token=secret#private")
            .expect("test URL");

        let endpoint = safe_endpoint(&url);

        assert_eq!(endpoint, "https://example.test/search/path");
        assert!(!endpoint.contains("owner"));
        assert!(!endpoint.contains("secret"));
        assert!(!endpoint.contains("token"));
    }

    #[test]
    fn returned_record_count_accepts_asf_and_cmr_shapes() {
        assert_eq!(returned_record_count(br#"{"features":[{},{}]}"#), Some(2));
        assert_eq!(returned_record_count(br#"{"items":[{}]}"#), Some(1));
        assert_eq!(
            returned_record_count(br#"{"feed":{"entry":[{},{},{}]}}"#),
            Some(3)
        );
        assert_eq!(returned_record_count(b"640"), None);
    }
}

fn asf_request_methods(endpoint: &Url, params: &BTreeMap<String, String>) -> Vec<Method> {
    if params.contains_key("intersectsWith") {
        return vec![Method::POST];
    }
    let mut encoded = endpoint.clone();
    {
        let mut query = encoded.query_pairs_mut();
        for (name, value) in params {
            query.append_pair(name, value);
        }
    }
    if encoded.as_str().len() > MAX_DIRECT_GET_URL_BYTES {
        vec![Method::POST]
    } else {
        vec![Method::GET, Method::POST]
    }
}

fn wait_metadata_retry(
    round: u32,
    error: Option<&ContractError>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> ProviderResult<()> {
    let provider_delay = error
        .and_then(|error| error.debug_context.get("retry_after_seconds"))
        .and_then(Value::as_u64)
        .map(|seconds| Duration::from_secs(seconds.min(MAX_RETRY_AFTER_SECONDS)));
    let delay = provider_delay.unwrap_or_else(|| METADATA_RETRY_STEP.saturating_mul(round));
    let step = Duration::from_millis(50);
    let steps = delay.as_millis().div_ceil(step.as_millis()).max(1);
    for _ in 0..steps {
        if cancelled() {
            return Err(cancelled_error());
        }
        thread::sleep(step.min(delay));
    }
    if cancelled() {
        return Err(cancelled_error());
    }
    Ok(())
}

fn read_bounded_response(
    upstream: &AsfHttpClient,
    mut response: Response,
    limit: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> ProviderResult<Vec<u8>> {
    let status = response.status();
    if !status.is_success() {
        let status_code = status.as_u16();
        if (500..=599).contains(&status_code) {
            // Shared ASF HTTP 5xx classification point for on-failure probing.
            upstream.record_failure(crate::diagnostics::classify_status_failure(status_code));
        }
        let retry_after_seconds = parse_retry_after_seconds(&response);
        let mut diagnostic = read_redacted_error_body(&mut response, cancelled)?;
        diagnostic.retry_after_seconds = retry_after_seconds;
        let (code, message) = match status_code {
            408 => (
                "ASF_TIMEOUT",
                "元数据服务请求超时，请缩小检索范围或稍后重试",
            ),
            429 => (
                "ASF_RATE_LIMITED",
                "元数据服务当前请求过多，请按服务端建议稍后重试",
            ),
            500..=599 => ("ASF_SERVER_ERROR", "元数据服务暂时不可用，请稍后重试"),
            _ => ("ASF002", "元数据服务暂时未能完成请求"),
        };
        return Err(http_error_with_diagnostic(
            code,
            message,
            "http_status",
            Some(status.as_u16()),
            diagnostic,
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(http_error(
            "ASF_RESPONSE_TOO_LARGE",
            "元数据服务返回内容超过安全上限",
            "response_too_large",
            None,
        ));
    }
    let mut bytes =
        Vec::with_capacity(response.content_length().unwrap_or(0).min(limit as u64) as usize);
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        if cancelled() {
            return Err(cancelled_error());
        }
        let count = response.read(&mut buffer).map_err(|error| {
            // reqwest wraps body-read timeouts in an `io::Error` whose inner
            // error is a timeout `reqwest::Error`; disconnects are transport
            // failures. Both qualify for the on-failure probe.
            let timeout = crate::diagnostics::io_error_is_timeout(&error);
            let (category, code, failure) = if timeout {
                (
                    "timeout",
                    "ASF_TIMEOUT",
                    crate::diagnostics::UpstreamFailureKind::Timeout,
                )
            } else {
                (
                    "response_read",
                    "ASF_TRANSPORT_FAILED",
                    crate::diagnostics::UpstreamFailureKind::TransportFailure,
                )
            };
            upstream.record_failure(failure);
            http_error(code, "元数据服务响应读取失败", category, None)
        })?;
        if count == 0 {
            break;
        }
        if bytes.len().saturating_add(count) > limit {
            return Err(http_error(
                "ASF_RESPONSE_TOO_LARGE",
                "元数据服务返回内容超过安全上限",
                "response_too_large",
                None,
            ));
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    if cancelled() {
        return Err(cancelled_error());
    }
    Ok(bytes)
}

#[derive(Debug)]
struct RedactedErrorBody {
    service_error_class: &'static str,
    safe_reason_code: Option<String>,
    field: Option<String>,
    body_sha256: String,
    body_bytes: usize,
    retry_after_seconds: Option<u64>,
}

fn read_redacted_error_body(
    response: &mut Response,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> ProviderResult<RedactedErrorBody> {
    let declared_too_large = response
        .content_length()
        .is_some_and(|length| length > MAX_ERROR_BODY_BYTES as u64);
    let mut bytes = Vec::with_capacity(MAX_ERROR_BODY_BYTES.min(4096));
    let mut buffer = [0_u8; 4096];
    while bytes.len() < MAX_ERROR_BODY_BYTES {
        if cancelled() {
            return Err(cancelled_error());
        }
        let read_size = (MAX_ERROR_BODY_BYTES - bytes.len()).min(buffer.len());
        let count = response.read(&mut buffer[..read_size]).map_err(|error| {
            let category = if error.kind() == std::io::ErrorKind::TimedOut {
                "response_read_timeout"
            } else {
                "response_read"
            };
            let code = if category == "response_read_timeout" {
                "ASF_TIMEOUT"
            } else {
                "ASF_TRANSPORT_FAILED"
            };
            http_error(code, "元数据服务响应读取失败", category, None)
        })?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    if cancelled() {
        return Err(cancelled_error());
    }

    let mut digest = Sha256::new();
    digest.update(&bytes);
    let body_sha256 = format!("{:x}", digest.finalize());
    let (service_error_class, safe_reason_code, field) = if declared_too_large {
        (
            "oversized_error_body",
            Some("body_too_large".to_owned()),
            None,
        )
    } else {
        classify_redacted_error_body(&bytes)
    };

    Ok(RedactedErrorBody {
        service_error_class,
        safe_reason_code,
        field,
        body_sha256,
        body_bytes: bytes.len(),
        retry_after_seconds: None,
    })
}

fn parse_retry_after_seconds(response: &Response) -> Option<u64> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

fn classify_redacted_error_body(bytes: &[u8]) -> (&'static str, Option<String>, Option<String>) {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return ("unparsed_error_body", None, None);
    };
    let Some(object) = value.as_object() else {
        return ("unparsed_error_body", None, None);
    };
    let source = object
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find_map(Value::as_object))
        .unwrap_or(object);
    let safe_reason_code = ["error_code", "code", "reason", "error_type", "type"]
        .iter()
        .find_map(|key| source.get(*key).and_then(Value::as_str))
        .and_then(safe_reason_code);
    let field = ["field", "parameter", "parameter_name"]
        .iter()
        .find_map(|key| source.get(*key).and_then(Value::as_str))
        .and_then(allowlisted_error_field);
    ("json_error_body", safe_reason_code, field)
}

fn safe_reason_code(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 64 {
        return None;
    }
    if value.bytes().all(|byte| {
        byte.is_ascii_uppercase()
            || byte.is_ascii_digit()
            || matches!(byte, b'_' | b'-' | b'.' | b':')
    }) {
        Some(value.to_owned())
    } else {
        None
    }
}

fn allowlisted_error_field(value: &str) -> Option<String> {
    match value {
        "collection_concept_id"
        | "temporal"
        | "polygon"
        | "attribute[]"
        | "options[attribute][exclude_collection]"
        | "page_size"
        | "page_num"
        | "sort_key[]"
        | "granule_ur" => Some(value.to_owned()),
        _ => None,
    }
}

fn parse_count(bytes: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if let Ok(count) = text.parse::<u64>() {
        return Some(count);
    }
    let value: Value = serde_json::from_str(text).ok()?;
    if let Some(count) = value.as_u64() {
        return Some(count);
    }
    let object = value.as_object()?;
    ["count", "total", "totalResults", "hits"]
        .iter()
        .find_map(|key| {
            object.get(*key).and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
            })
        })
}

fn sanitized_transport_error(error: reqwest::Error) -> ContractError {
    let (code, message, category) = if error.is_timeout() {
        (
            "ASF_TIMEOUT",
            "元数据服务请求超时，请缩小检索范围或检查网络代理",
            "timeout",
        )
    } else if error.is_connect() {
        (
            "ASF_TRANSPORT_FAILED",
            "无法连接元数据服务，请检查网络、DNS 或代理设置",
            "connect",
        )
    } else if error.is_builder() {
        ("ASF002", "元数据服务请求参数无效", "request_build")
    } else {
        (
            "ASF_TRANSPORT_FAILED",
            "元数据服务网络请求未完成",
            "transport",
        )
    };
    http_error(code, message, category, None)
}

fn retryable_metadata_error(error: &ContractError) -> bool {
    if error.code == "ASF_RESPONSE_TOO_LARGE" {
        return false;
    }
    match error.debug_context.get("status").and_then(Value::as_u64) {
        Some(408 | 425 | 429) => true,
        Some(400..=499) => false,
        _ => true,
    }
}

fn cancelled_error() -> ContractError {
    http_error("DL001", "ASF 检索已停止", "cancelled", None)
}

fn http_error(code: &str, message: &str, category: &str, status: Option<u16>) -> ContractError {
    let mut context =
        Map::from_iter([("category".to_string(), Value::String(category.to_string()))]);
    if let Some(status) = status {
        context.insert("status".to_string(), Value::from(status));
    }
    ContractError::new(code, message, context).expect("bounded HTTP context is safe")
}

fn http_error_with_diagnostic(
    code: &str,
    message: &str,
    category: &str,
    status: Option<u16>,
    diagnostic: RedactedErrorBody,
) -> ContractError {
    let mut context =
        Map::from_iter([("category".to_string(), Value::String(category.to_string()))]);
    if let Some(status) = status {
        context.insert("status".to_string(), Value::from(status));
    }
    context.insert(
        "service_error_class".to_owned(),
        Value::String(diagnostic.service_error_class.to_owned()),
    );
    if let Some(reason) = diagnostic.safe_reason_code {
        context.insert("safe_reason_code".to_owned(), Value::String(reason));
    }
    if let Some(field) = diagnostic.field {
        context.insert("field".to_owned(), Value::String(field));
    }
    context.insert(
        "body_sha256".to_owned(),
        Value::String(diagnostic.body_sha256),
    );
    context.insert("body_bytes".to_owned(), Value::from(diagnostic.body_bytes));
    if let Some(seconds) = diagnostic.retry_after_seconds {
        context.insert("retry_after_seconds".to_owned(), Value::from(seconds));
    }
    ContractError::new(code, message, context).expect("bounded HTTP diagnostic is safe")
}

fn wkt_bounding_box(wkt: &str) -> Option<(f64, f64, f64, f64)> {
    let mut west = f64::INFINITY;
    let mut south = f64::INFINITY;
    let mut east = f64::NEG_INFINITY;
    let mut north = f64::NEG_INFINITY;
    let mut any = false;
    for part in wkt.split(',') {
        let cleaned = part.trim_matches(|ch: char| {
            ch.is_ascii_alphabetic() || ch.is_ascii_whitespace() || ch == '(' || ch == ')'
        });
        let mut iter = cleaned.split_ascii_whitespace();
        let (Some(lon_raw), Some(lat_raw)) = (iter.next(), iter.next()) else {
            continue;
        };
        let (Ok(lon), Ok(lat)) = (lon_raw.parse::<f64>(), lat_raw.parse::<f64>()) else {
            continue;
        };
        if !lon.is_finite() || !lat.is_finite() {
            continue;
        }
        west = west.min(lon);
        east = east.max(lon);
        south = south.min(lat);
        north = north.max(lat);
        any = true;
    }
    (any && west < east && south < north).then_some((west, south, east, north))
}

fn enrich_sentinel1_cmr_feature(
    mut feature: insar_core::AsfRawFeature,
    title: Option<&str>,
    start: Option<&str>,
    stop: Option<&str>,
) -> Option<insar_core::AsfRawFeature> {
    let scene_name = feature
        .properties
        .get("sceneName")
        .and_then(Value::as_str)?
        .to_string();
    let parsed = insar_core::parse_sentinel1_identifier(&scene_name).ok()?;
    let title = title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(scene_name.as_str());
    let file_id = if title.ends_with("-SLC") || title.contains("-GRD") {
        title.to_string()
    } else {
        format!("{scene_name}-{}", parsed.product_type)
    };
    feature
        .properties
        .insert("fileID".to_string(), Value::String(file_id.clone()));
    feature
        .properties
        .insert("productID".to_string(), Value::String(file_id));
    feature
        .properties
        .insert("granuleName".to_string(), Value::String(scene_name.clone()));
    feature
        .properties
        .entry("fileName".to_string())
        .or_insert_with(|| Value::String(format!("{scene_name}.zip")));
    let platform = match parsed.platform.as_str() {
        "S1A" => "Sentinel-1A",
        "S1B" => "Sentinel-1B",
        "S1C" => "Sentinel-1C",
        "S1D" => "Sentinel-1D",
        other => other,
    };
    feature
        .properties
        .insert("platform".to_string(), Value::String(platform.to_string()));
    feature
        .properties
        .insert("instrument".to_string(), Value::String("C-SAR".to_string()));
    let processing_level = if parsed.product_type == "GRD" {
        match (parsed.resolution.as_str(), parsed.polarization.as_str()) {
            ("H", "DV" | "DH") => "GRD_HD",
            ("H", _) => "GRD_HS",
            ("M", "DV" | "DH") => "GRD_MD",
            ("M", _) => "GRD_MS",
            ("F", _) => "GRD_FD",
            _ => "GRD_HD",
        }
    } else {
        parsed.product_type.as_str()
    };
    feature.properties.insert(
        "processingLevel".to_string(),
        Value::String(processing_level.to_string()),
    );
    feature.properties.insert(
        "beamMode".to_string(),
        Value::String(parsed.beam_mode.clone()),
    );
    feature.properties.insert(
        "beamModeType".to_string(),
        Value::String(parsed.beam_mode.clone()),
    );
    let polarization = match parsed.polarization.as_str() {
        "DV" => "VV+VH",
        "DH" => "HH+HV",
        "SV" => "VV",
        "SH" => "HH",
        other => other,
    };
    feature.properties.insert(
        "polarization".to_string(),
        Value::String(polarization.to_string()),
    );
    if let Some(path) = feature.properties.get("pathNumber").cloned() {
        feature.properties.insert("relativeOrbit".to_string(), path);
    }
    if let Some(start) = start.map(str::trim).filter(|value| !value.is_empty()) {
        feature
            .properties
            .entry("startTime".to_string())
            .or_insert_with(|| Value::String(start.to_string()));
    }
    if let Some(stop) = stop.map(str::trim).filter(|value| !value.is_empty()) {
        feature
            .properties
            .entry("stopTime".to_string())
            .or_insert_with(|| Value::String(stop.to_string()));
    }
    Some(feature)
}

fn cmr_entry_to_asf_geojson_feature(
    entry: &Map<String, Value>,
) -> Option<insar_core::AsfRawFeature> {
    let feature = super::cmr::cmr_entry_to_feature(entry)?;
    enrich_sentinel1_cmr_feature(
        feature,
        entry.get("title").and_then(Value::as_str),
        entry.get("time_start").and_then(Value::as_str),
        entry.get("time_end").and_then(Value::as_str),
    )
}

fn cmr_umm_item_to_asf_geojson_feature(
    item: &Map<String, Value>,
) -> Option<insar_core::AsfRawFeature> {
    let feature = super::cmr::cmr_umm_item_to_feature(item)?;
    let umm = item.get("umm").and_then(Value::as_object).unwrap_or(item);
    let title = umm
        .get("GranuleUR")
        .or_else(|| item.get("title"))
        .and_then(Value::as_str);
    enrich_sentinel1_cmr_feature(feature, title, None, None)
}

fn feature_u64_property(properties: &Map<String, Value>, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| {
        properties.get(*key).and_then(|value| match value {
            Value::Number(num) => num.as_u64(),
            Value::String(text) => text.trim().parse::<u64>().ok(),
            _ => None,
        })
    })
}

fn matches_numeric_spec(spec: &str, actual: u64) -> Option<bool> {
    let tokens: Vec<&str> = spec
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let hit = tokens.into_iter().any(|token| {
        if let Some((start, end)) = token.split_once('-') {
            match (start.trim().parse::<u64>(), end.trim().parse::<u64>()) {
                (Ok(lo), Ok(hi)) if lo <= hi => (lo..=hi).contains(&actual),
                _ => false,
            }
        } else {
            token.parse::<u64>().is_ok_and(|single| single == actual)
        }
    });
    Some(hit)
}

fn normalize_platform_token(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "SA" | "S1A" | "SENTINEL-1A" | "SENTINEL1A" => "SENTINEL-1A".to_string(),
        "SB" | "S1B" | "SENTINEL-1B" | "SENTINEL1B" => "SENTINEL-1B".to_string(),
        "SC" | "S1C" | "SENTINEL-1C" | "SENTINEL1C" => "SENTINEL-1C".to_string(),
        "SD" | "S1D" | "SENTINEL-1D" | "SENTINEL1D" => "SENTINEL-1D".to_string(),
        "S1" | "SENTINEL-1" | "SENTINEL1" => "SENTINEL-1".to_string(),
        other => other.to_string(),
    }
}

fn cmr_feature_matches_asf_params(
    feature: &insar_core::AsfRawFeature,
    params: &BTreeMap<String, String>,
) -> bool {
    let split_tokens = |raw: &str| -> Vec<String> {
        raw.split(',')
            .map(|item| item.trim().to_ascii_uppercase().replace(' ', "+"))
            .filter(|item| !item.is_empty())
            .collect()
    };

    if let Some(raw_pol) = params.get("polarization") {
        let wanted = split_tokens(raw_pol);
        if !wanted.is_empty() {
            let actual = feature
                .properties
                .get("polarization")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase().replace(' ', "+"))
                .unwrap_or_default();
            if !wanted.iter().any(|w| w == &actual) {
                return false;
            }
        }
    }

    if let Some(raw_beam) = params.get("beamMode") {
        let wanted = split_tokens(raw_beam);
        if !wanted.is_empty() {
            let actual = feature
                .properties
                .get("beamMode")
                .or_else(|| feature.properties.get("beamModeType"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if !wanted.iter().any(|w| w == &actual) {
                return false;
            }
        }
    }

    if let Some(raw_level) = params.get("processingLevel") {
        let wanted = split_tokens(raw_level);
        if !wanted.is_empty() {
            let actual = feature
                .properties
                .get("processingLevel")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let matched = wanted
                .iter()
                .any(|w| w == &actual || (w == "GRD" && actual.starts_with("GRD")));
            if !matched {
                return false;
            }
        }
    }

    if let Some(raw_dir) = params.get("flightDirection") {
        let normalize_dir = |s: &str| match s.trim().to_ascii_uppercase().as_str() {
            "A" | "ASC" | "ASCENDING" => Some("ASCENDING"),
            "D" | "DESC" | "DESCENDING" => Some("DESCENDING"),
            _ => None,
        };
        let wanted: Vec<&'static str> = raw_dir.split(',').filter_map(normalize_dir).collect();
        if !wanted.is_empty() {
            let actual = feature
                .properties
                .get("flightDirection")
                .and_then(Value::as_str)
                .and_then(normalize_dir);
            if !actual.is_some_and(|a| wanted.contains(&a)) {
                return false;
            }
        }
    }

    if let Some(raw_orbit) = params.get("relativeOrbit") {
        let has_tokens = raw_orbit.split(',').any(|t| !t.trim().is_empty());
        if has_tokens {
            let actual =
                feature_u64_property(&feature.properties, &["relativeOrbit", "pathNumber"]);
            if !actual
                .and_then(|v| matches_numeric_spec(raw_orbit, v))
                .unwrap_or(false)
            {
                return false;
            }
        }
    }

    if let Some(raw_frame) = params.get("frame").or_else(|| params.get("asfFrame")) {
        let has_tokens = raw_frame.split(',').any(|t| !t.trim().is_empty());
        if has_tokens {
            let actual =
                feature_u64_property(&feature.properties, &["frameNumber", "frame", "asfFrame"]);
            if !actual
                .and_then(|v| matches_numeric_spec(raw_frame, v))
                .unwrap_or(false)
            {
                return false;
            }
        }
    }

    if let Some(raw_platform) = params.get("platform") {
        let wanted: Vec<String> = raw_platform
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_platform_token)
            .collect();
        if !wanted.is_empty() {
            let actual = feature
                .properties
                .get("platform")
                .and_then(Value::as_str)
                .map(normalize_platform_token)
                .unwrap_or_default();
            if actual.is_empty() {
                return false;
            }
            let matched = wanted
                .iter()
                .any(|w| w == &actual || (w == "SENTINEL-1" && actual.starts_with("SENTINEL-1")));
            if !matched {
                return false;
            }
        }
    }

    true
}

#[cfg(test)]
mod cmr_fallback_tests {
    use super::*;

    /// Retry once with the same cursor for the four transient CMR failures.
    #[test]
    fn asf_burst_retries_transient_failures_with_same_cursor() {
        use std::io::{BufRead, BufReader, Write};
        let limits = HttpLimits::default();
        assert_eq!(limits.request_timeout, Duration::from_secs(40));
        assert_eq!(limits.connect_timeout, Duration::from_secs(10));
        for first_attempt in ["503 Unavailable", "429 Too Many Requests", "drop", "200 OK"] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let expected = if first_attempt == "200 OK" { 1 } else { 2 };
                for attempt in 0..expected {
                    let (mut stream, _) = listener.accept().unwrap();
                    let headers = BufReader::new(&stream)
                        .lines()
                        .map(Result::unwrap)
                        .take_while(|line| !line.is_empty())
                        .collect::<Vec<_>>();
                    assert!(headers
                        .iter()
                        .any(|line| line.eq_ignore_ascii_case("cmr-search-after: cursor")));
                    if attempt == 0 && first_attempt == "drop" {
                        drop(stream);
                        continue;
                    }
                    let status = if attempt == 0 {
                        first_attempt
                    } else {
                        "200 OK"
                    };
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                    )
                    .unwrap();
                }
            });
            let endpoints = RemoteEndpoints::loopback_for_tests(&base, &base).unwrap();
            let client = AsfHttpClient::with_test_endpoints(endpoints, limits).unwrap();
            client
                .cmr_catalog_page(&[], Some("cursor"), &|| false)
                .unwrap_or_else(|error| panic!("{first_attempt} did not retry: {error:?}"));
            server.join().unwrap();
        }
    }

    #[test]
    fn cmr_fallback_post_filter_enforces_polarization_beam_level_and_direction() {
        let entry = serde_json::json!({
            "title": "S1C_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_12AB-SLC",
            "time_start": "2026-10-28T11:05:12Z",
            "time_end": "2026-10-28T11:05:39Z",
            "polygons": [["30.0 103.0 30.0 104.0 31.0 104.0 31.0 103.0 30.0 103.0"]],
            "additional_attributes": [
                {"name": "ASCENDING_DESCENDING", "values": ["ASCENDING"]}
            ]
        });
        let feature = cmr_entry_to_asf_geojson_feature(entry.as_object().unwrap())
            .expect("S1C SLC entry parses");
        assert_eq!(
            feature.properties.get("platform").and_then(Value::as_str),
            Some("Sentinel-1C")
        );
        assert_eq!(
            feature
                .properties
                .get("polarization")
                .and_then(Value::as_str),
            Some("VV+VH")
        );

        let matching = BTreeMap::from([
            ("polarization".to_string(), "VV,VV+VH".to_string()),
            ("beamMode".to_string(), "IW".to_string()),
            ("processingLevel".to_string(), "SLC".to_string()),
            ("flightDirection".to_string(), "ASCENDING".to_string()),
        ]);
        assert!(cmr_feature_matches_asf_params(&feature, &matching));

        let hh_only = BTreeMap::from([("polarization".to_string(), "HH".to_string())]);
        assert!(
            !cmr_feature_matches_asf_params(&feature, &hh_only),
            "HH-only query must never leak VV+VH scenes via CMR fallback"
        );

        let desc_only = BTreeMap::from([("flightDirection".to_string(), "DESCENDING".to_string())]);
        assert!(!cmr_feature_matches_asf_params(&feature, &desc_only));
    }

    #[test]
    fn cmr_umm_fallback_extracts_flight_direction_and_passes_direction_filter() {
        let umm_item = serde_json::json!({
            "meta": {"native-id": "S1A_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_12AB-SLC"},
            "umm": {
                "GranuleUR": "S1A_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_12AB-SLC",
                "AdditionalAttributes": [
                    {"Name": "ASCENDING_DESCENDING", "Values": ["ASCENDING"]},
                    {"Name": "PATH_NUMBER", "Values": ["128"]},
                    {"Name": "FRAME_NUMBER", "Values": ["74"]}
                ],
                "TemporalExtent": {
                    "RangeDateTime": {
                        "BeginningDateTime": "2026-10-28T11:05:12Z",
                        "EndingDateTime": "2026-10-28T11:05:39Z"
                    }
                },
                "DataGranule": {
                    "ArchiveAndDistributionInformation": [
                        {"Name": "S1A_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_12AB.zip", "SizeInBytes": 4096000_u64}
                    ]
                },
                "RelatedUrls": [
                    {"Type": "GET DATA", "URL": "https://datapool.asf.alaska.edu/SLC/SA/S1A_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_12AB.zip"}
                ]
            }
        });
        let feature = cmr_umm_item_to_asf_geojson_feature(umm_item.as_object().unwrap())
            .expect("UMM-JSON item parses cleanly");
        assert_eq!(
            feature
                .properties
                .get("flightDirection")
                .and_then(Value::as_str),
            Some("ASCENDING")
        );
        assert_eq!(
            feature.properties.get("pathNumber").and_then(Value::as_u64),
            Some(128)
        );
        assert_eq!(
            feature
                .properties
                .get("relativeOrbit")
                .and_then(Value::as_u64),
            Some(128)
        );
        let asc_filter = BTreeMap::from([("flightDirection".to_string(), "ASCENDING".to_string())]);
        assert!(cmr_feature_matches_asf_params(&feature, &asc_filter));
    }

    #[test]
    fn cmr_fallback_post_filter_enforces_orbit_frame_and_platform() {
        let umm_item = serde_json::json!({
            "meta": {"native-id": "S1A_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_12AC-SLC"},
            "umm": {
                "GranuleUR": "S1A_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_12AC-SLC",
                "AdditionalAttributes": [
                    {"Name": "ASCENDING_DESCENDING", "Values": ["ASCENDING"]},
                    {"Name": "PATH_NUMBER", "Values": ["128"]},
                    {"Name": "FRAME_NUMBER", "Values": ["74"]}
                ],
                "RelatedUrls": [
                    {"Type": "GET DATA", "URL": "https://datapool.asf.alaska.edu/SLC/SA/S1A_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_12AC.zip"}
                ]
            }
        });
        let feature = cmr_umm_item_to_asf_geojson_feature(umm_item.as_object().unwrap())
            .expect("UMM-JSON item parses cleanly");

        assert!(cmr_feature_matches_asf_params(
            &feature,
            &BTreeMap::from([
                ("relativeOrbit".to_string(), "128".to_string()),
                ("frame".to_string(), "70-80".to_string()),
                ("platform".to_string(), "SA,S1B".to_string()),
            ])
        ));
        assert!(cmr_feature_matches_asf_params(
            &feature,
            &BTreeMap::from([("platform".to_string(), "SENTINEL-1".to_string())])
        ));
        assert!(!cmr_feature_matches_asf_params(
            &feature,
            &BTreeMap::from([("relativeOrbit".to_string(), "129".to_string())])
        ));
        assert!(!cmr_feature_matches_asf_params(
            &feature,
            &BTreeMap::from([("asfFrame".to_string(), "75".to_string())])
        ));
        assert!(!cmr_feature_matches_asf_params(
            &feature,
            &BTreeMap::from([("platform".to_string(), "S1C".to_string())])
        ));
    }

    #[test]
    fn cmr_fallback_base_params_push_down_single_values_and_reject_unsupported_levels() {
        let single_params = BTreeMap::from([
            ("processingLevel".to_string(), "SLC".to_string()),
            ("flightDirection".to_string(), "desc".to_string()),
            ("relativeOrbit".to_string(), "128".to_string()),
            ("frame".to_string(), "74".to_string()),
            ("maxResults".to_string(), "10".to_string()),
        ]);
        let (built, target_limit, page_size, has_post) =
            AsfHttpClient::build_cmr_fallback_base_params(&single_params)
                .expect("SLC params supported");
        assert_eq!(target_limit, 10);
        assert_eq!(page_size, 200);
        assert!(has_post);
        assert!(built.contains(&(
            "attribute[]".to_string(),
            "string,ASCENDING_DESCENDING,DESCENDING".to_string()
        )));
        assert!(built.contains(&("attribute[]".to_string(), "int,PATH_NUMBER,128".to_string())));
        assert!(built.contains(&("attribute[]".to_string(), "int,FRAME_NUMBER,74".to_string())));

        let range_params = BTreeMap::from([
            ("processingLevel".to_string(), "SLC".to_string()),
            (
                "flightDirection".to_string(),
                "ASCENDING,DESCENDING".to_string(),
            ),
            ("relativeOrbit".to_string(), "120-130".to_string()),
        ]);
        let (range_built, _, _, _) =
            AsfHttpClient::build_cmr_fallback_base_params(&range_params).unwrap();
        assert!(!range_built.iter().any(|(k, _)| k == "attribute[]"));

        let unsupported = BTreeMap::from([("processingLevel".to_string(), "RAW".to_string())]);
        assert!(AsfHttpClient::build_cmr_fallback_base_params(&unsupported).is_none());
    }

    #[test]
    fn cmr_fallback_paginates_across_pages_when_first_page_is_filtered_out() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let make_item = |suffix: usize, platform: &str, dir: &str, orbit: u64| {
            let scene = format!(
                "{platform}_IW_SLC__1SDV_20261028T110512_20261028T110539_004512_008A1F_{suffix:04}"
            );
            serde_json::json!({
                "meta": {"native-id": format!("{scene}-SLC")},
                "umm": {
                    "GranuleUR": format!("{scene}-SLC"),
                    "AdditionalAttributes": [
                        {"Name": "ASCENDING_DESCENDING", "Values": [dir]},
                        {"Name": "PATH_NUMBER", "Values": [orbit.to_string()]},
                        {"Name": "FRAME_NUMBER", "Values": ["74"]}
                    ],
                    "RelatedUrls": [
                        {"Type": "GET DATA", "URL": format!("https://datapool.asf.alaska.edu/SLC/SA/{scene}.zip")}
                    ]
                }
            })
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let seen_pages = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_pages_srv = Arc::clone(&seen_pages);

        let page1_items: Vec<Value> = (0..200)
            .map(|i| make_item(i, "S1B", "ASCENDING", 99))
            .collect();
        let page2_items: Vec<Value> = vec![
            make_item(901, "S1A", "ASCENDING", 99),
            make_item(902, "S1A", "DESCENDING", 128),
        ];

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let mut total = 0usize;
                loop {
                    let n = stream.read(&mut buf[total..]).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    total += n;
                    if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") || total == buf.len() {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf[..total]);
                let first_line = req.lines().next().unwrap_or("").to_string();
                let body = if first_line.contains("page_num=2") {
                    seen_pages_srv
                        .lock()
                        .unwrap()
                        .push("page_num=2".to_string());
                    serde_json::json!({ "items": page2_items }).to_string()
                } else {
                    seen_pages_srv
                        .lock()
                        .unwrap()
                        .push("page_num=1".to_string());
                    serde_json::json!({ "items": page1_items }).to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let base = format!("http://{addr}");
        let endpoints = RemoteEndpoints::loopback_for_tests(&base, &base).unwrap();
        let client = AsfHttpClient::with_test_endpoints(endpoints, HttpLimits::default()).unwrap();
        let params = BTreeMap::from([
            ("processingLevel".to_string(), "SLC".to_string()),
            (
                "flightDirection".to_string(),
                "ASCENDING,DESCENDING".to_string(),
            ),
            ("relativeOrbit".to_string(), "120-130".to_string()),
            ("platform".to_string(), "S1A".to_string()),
            ("maxResults".to_string(), "5".to_string()),
        ]);

        let result = client
            .asf_sentinel1_cmr_geojson_fallback(&params, &|| false)
            .expect("paginated fallback succeeds");
        server.join().unwrap();

        let features = result["features"].as_array().unwrap();
        assert_eq!(features.len(), 1);
        assert_eq!(
            features[0]["properties"]["relativeOrbit"].as_u64(),
            Some(128)
        );
        assert_eq!(
            seen_pages.lock().unwrap().as_slice(),
            &["page_num=1", "page_num=2"]
        );
    }
}

#[cfg(test)]
mod upstream_status_tests {
    use super::*;
    use crate::diagnostics::test_support::{
        lock_upstream_status_cache_for_test, LoopbackHttpServer,
    };
    use crate::diagnostics::{
        cached_upstream_outage_reports, provider_error_diagnostic, SecretScrubber, ServiceHealth,
        UpstreamAdapterConfig, UpstreamStatusProbe, MAX_BANNER_SUMMARY_CHARS,
    };

    fn adapter(probe: &LoopbackHttpServer) -> UpstreamAdapterConfig {
        UpstreamAdapterConfig {
            provider_id: "asf_earthdata".to_owned(),
            probe_url: probe.url("/status"),
            status_page_url: "https://search.asf.alaska.edu/".to_owned(),
            timeout: Duration::from_secs(5),
            accepted_status: vec![200],
            network_policy: insar_core::ProviderNetworkPolicy::direct(),
        }
    }

    fn client_for(
        primary: &LoopbackHttpServer,
        probe: &UpstreamStatusProbe,
        limits: HttpLimits,
    ) -> AsfHttpClient {
        let origin = primary.origin();
        let endpoints = RemoteEndpoints::loopback_for_tests(origin, origin).unwrap();
        AsfHttpClient::with_test_endpoints(endpoints, limits)
            .unwrap()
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
        let healthy = LoopbackHttpServer::spawn(200, "application/json", r#"{"features":[]}"#);
        let client = client_for(
            &healthy,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            HttpLimits::default(),
        );
        let ok = client
            .asf_geojson(&BTreeMap::new(), &|| false)
            .expect("2xx succeeds");
        assert!(ok.is_object());
        assert_eq!(probe.hits(), 0);

        let rejected = LoopbackHttpServer::spawn(400, "application/json", r#"{"errors":[]}"#);
        let rejecting = client_for(
            &rejected,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            HttpLimits::default(),
        );
        let bad = rejecting
            .asf_geojson(&BTreeMap::new(), &|| false)
            .expect_err("4xx fails closed");
        assert_eq!(bad.code, "ASF002");
        // Both the GET and POST retry path were rejected with 400; neither
        // expected 4xx answer ever triggers the upstream status probe.
        assert_eq!(probe.hits(), 0);
        assert!(cached_upstream_outage_reports().is_empty());
    }

    #[test]
    fn http_503_failure_probes_once_caches_and_attaches_the_scrubbed_report() {
        let _guard = lock_upstream_status_cache_for_test();
        let leaked = "AsfProbeSecret#42";
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            serde_json::json!({
                "status": {
                    "indicator": "major",
                    "description": format!(
                        "Catalog maintenance - Authorization: Bearer {leaked}"
                    )
                }
            })
            .to_string(),
        );
        let primary = LoopbackHttpServer::spawn(503, "application/json", r#"{"message":"busy"}"#);
        let client = client_for(
            &primary,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            HttpLimits::default(),
        );

        let error = client
            .asf_geojson(&BTreeMap::new(), &|| false)
            .expect_err("5xx fails closed");
        assert_eq!(error.code, "ASF_SERVER_ERROR");
        assert_eq!(probe.hits(), 1);

        // A second failure inside the 300s TTL reuses the cached report and
        // performs no further probe request.
        let second = client
            .asf_geojson(&BTreeMap::new(), &|| false)
            .expect_err("still failing");
        assert_eq!(second.code, "ASF_SERVER_ERROR");
        assert_eq!(probe.hits(), 1);

        let cached = cached_upstream_outage_reports();
        let report = cached
            .iter()
            .find(|report| report.provider_id == "asf_earthdata")
            .expect("asf outage report cached");
        assert_eq!(report.status, ServiceHealth::Outage);
        // The keyless probe request carries no credential material.
        let probe_requests = probe.requests();
        assert_eq!(probe_requests.len(), 1);
        assert!(probe_requests[0].starts_with("GET /status HTTP/1.1"));
        let lower_probe = probe_requests[0].to_ascii_lowercase();
        for header in [
            "authorization:",
            "cookie:",
            "x-auth-token:",
            "proxy-authorization:",
        ] {
            assert!(
                !lower_probe.contains(header),
                "probe request leaked {header}"
            );
        }
        let banner = report.banner_summary.as_deref().expect("banner summary");
        assert!(!banner.contains(leaked), "{banner}");
        assert!(banner.contains("[REDACTED]"), "{banner}");
        assert!(banner.chars().count() <= MAX_BANNER_SUMMARY_CHARS);

        let diagnostic = provider_error_diagnostic(error.clone(), "asf");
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
    fn timeout_failure_probes_once_and_reuses_the_cached_report() {
        let _guard = lock_upstream_status_cache_for_test();
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"minor","description":"slow upstream"}}"#,
        );
        let primary = LoopbackHttpServer::spawn_delayed(
            Duration::from_millis(600),
            200,
            "application/json",
            r#"{"features":[]}"#,
        );
        let limits = HttpLimits {
            connect_timeout: Duration::from_millis(200),
            request_timeout: Duration::from_millis(120),
            ..HttpLimits::default()
        };
        let client = client_for(
            &primary,
            &UpstreamStatusProbe::with_adapter(adapter(&probe)),
            limits,
        );

        let error = client
            .asf_geojson(&BTreeMap::new(), &|| false)
            .expect_err("timeout fails closed");
        assert_eq!(error.code, "ASF_TIMEOUT");
        assert_eq!(probe.hits(), 1);

        let cached = cached_upstream_outage_reports();
        let report = cached
            .iter()
            .find(|report| report.provider_id == "asf_earthdata")
            .expect("asf outage report cached");
        assert_eq!(report.status, ServiceHealth::Degraded);
        assert_eq!(report.banner_summary.as_deref(), Some("slow upstream"));
        // No secret was registered for this keyless search path.
        assert!(SecretScrubber::new().scrub("plain text") == "plain text");
    }
    #[test]
    fn body_read_timeout_and_disconnect_record_the_asf_probe() {
        let _guard = lock_upstream_status_cache_for_test();
        let probe = LoopbackHttpServer::spawn(
            200,
            "application/json",
            r#"{"status":{"indicator":"major","description":"ASF outage"}}"#,
        );
        let seat = UpstreamStatusProbe::with_adapter(adapter(&probe));

        // Server announces a JSON body, writes a prefix and stalls: the body
        // read hits the request timeout rather than a clean EOF.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let worker = std::thread::spawn(move || {
            use std::io::Write;
            // ASF retries the metadata request; every attempt sees the same
            // stalled body so the final error stays ASF_TIMEOUT.
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                std::thread::spawn(move || {
                    let mut buf = [0_u8; 2048];
                    let _ = std::io::Read::read(&mut stream, &mut buf);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n{\"features\":[",
                    );
                    let _ = stream.flush();
                    std::thread::sleep(Duration::from_millis(600));
                });
            }
        });
        let origin = format!("http://{addr}");
        let endpoints = RemoteEndpoints::loopback_for_tests(&origin, &origin).expect("endpoints");
        let limits = HttpLimits {
            connect_timeout: Duration::from_millis(200),
            request_timeout: Duration::from_millis(120),
            ..HttpLimits::default()
        };
        let client = AsfHttpClient::with_test_endpoints(endpoints, limits)
            .expect("client")
            .with_upstream_status_probe(seat);
        let error = client
            .asf_geojson(&BTreeMap::new(), &|| false)
            .expect_err("stalled body fails closed");
        worker.join().expect("server thread");
        assert_eq!(error.code, "ASF_TIMEOUT");
        assert_eq!(probe.hits(), 1, "body timeout must record the ASF probe");
        let cached = cached_upstream_outage_reports();
        assert!(cached
            .iter()
            .any(|report| report.provider_id == "asf_earthdata"
                && report.status == ServiceHealth::Outage));
    }
}
