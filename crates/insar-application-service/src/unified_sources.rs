use std::collections::{BTreeSet, HashMap};

use insar_core::{
    AccountId, CredentialRequirement, FrozenSearchBatch, ResourceDescriptor, ResourceRegistry,
    SearchFilterSchemaCatalog, SourceAvailability, SourceDescriptor, SourceFamily,
    SourceNetworkDefault, SourceSearchMode, StaticCapabilityLifecycle,
};

use insar_store::{StoreBatchRouteHeader, StoreSourceView};

use crate::{ApplicationService, ApplicationServiceError};

fn active(lifecycle: &StaticCapabilityLifecycle) -> bool {
    !matches!(
        lifecycle,
        StaticCapabilityLifecycle::Reserved | StaticCapabilityLifecycle::Retired
    )
}

/// ASF removed the legacy missions (ERS, RADARSAT-1, JERS-1) from its
/// searchable interfaces (Owner evidence 2026-10-31), so a retired
/// lifecycle for those resources must say why instead of the generic
/// not-yet-open copy.
pub(crate) const ASF_RETIRED_REASON_ZH: &str = "ASF 已从检索接口下线该数据集";

fn availability_reason_zh(
    resource_id: &str,
    lifecycle: &StaticCapabilityLifecycle,
) -> Option<String> {
    match lifecycle {
        StaticCapabilityLifecycle::Retired if asf_retired_legacy_resource(resource_id) => {
            Some(ASF_RETIRED_REASON_ZH.to_owned())
        }
        StaticCapabilityLifecycle::Reserved | StaticCapabilityLifecycle::Retired => {
            Some("该数据源尚未开放".to_owned())
        }
        _ => None,
    }
}

/// The user-facing Chinese reason a search request against an unavailable
/// (reserved or retired) resource is rejected with. Shared by the unified
/// search admission so the dropdown hint and the typed rejection agree.
pub(crate) fn availability_reason_for_resource(
    resource_id: &str,
    lifecycle: &StaticCapabilityLifecycle,
) -> Option<String> {
    availability_reason_zh(resource_id, lifecycle)
}

fn asf_retired_legacy_resource(resource_id: &str) -> bool {
    matches!(
        resource_id,
        "science.ers-1-2.sar.v1" | "science.jers-1.sar.v1" | "science.radarsat-1.sar.v1"
    )
}

fn account_for_provider(provider: &str) -> Option<AccountId> {
    match provider {
        "asf.nasa.earthdata" | "asf.catalog" => Some(AccountId::Earthdata),
        "nisar-dem.asf.earthdata"
        | "opera.lpdaac.earthdata"
        | "nasa.laads.earthdata"
        | "nasa.lpdaac.earthdata"
        | "nasa.podaac.earthdata" => Some(AccountId::Earthdata),
        "copernicus.dataspace.odata" => Some(AccountId::Cdse),
        "usgs.eros.m2m" => Some(AccountId::UsgsM2m),
        "microsoft.planetary-computer" => Some(AccountId::Mpc),
        "isro.nrsc.bhoonidhi" => Some(AccountId::Bhoonidhi),
        "opentopography" => Some(AccountId::Opentopography),
        "gacos.webform" => Some(AccountId::Gacos),
        _ => None,
    }
}

fn account_rank(account: &AccountId) -> u8 {
    match account {
        AccountId::Cdse => 0,
        AccountId::Earthdata => 1,
        AccountId::UsgsM2m => 2,
        AccountId::Bhoonidhi => 3,
        AccountId::Mpc => 4,
        AccountId::Opentopography => 5,
        AccountId::Gacos => 6,
    }
}

pub(crate) fn project_sources() -> Result<Vec<SourceDescriptor>, String> {
    let registry = ResourceRegistry::embedded_ref()?;
    let schemas = SearchFilterSchemaCatalog::embedded_ref()?;
    let mut sources = Vec::with_capacity(registry.resources.len());
    for resource in &registry.resources {
        let common = resource.common();
        let (family, search_mode, schema) = match resource {
            ResourceDescriptor::ScienceDataset { science, .. } => {
                let is_sar = science.sar_search.is_some() || science.mission == "ENVISAT";
                let schema = science
                    .search_schema_id
                    .as_deref()
                    .and_then(|id| schemas.schema(id));
                // Optical schemas are reviewed here; SAR schemas are described by
                // the Registry's separate SAR selector/filter projection.
                if !is_sar && science.search_schema_id.is_some() && schema.is_none() {
                    return Err(format!(
                        "unknown source filter schema for {}",
                        common.resource_id
                    ));
                }
                (
                    if is_sar {
                        SourceFamily::Sar
                    } else {
                        SourceFamily::Optical
                    },
                    if is_sar {
                        SourceSearchMode::Sar
                    } else {
                        SourceSearchMode::CatalogueIntent
                    },
                    schema,
                )
            }
            ResourceDescriptor::Orbit { .. } => {
                (SourceFamily::Orbit, SourceSearchMode::Auxiliary, None)
            }
            ResourceDescriptor::Dem { .. } => {
                (SourceFamily::Dem, SourceSearchMode::Auxiliary, None)
            }
            ResourceDescriptor::Atmospheric { .. } => {
                (SourceFamily::Atmospheric, SourceSearchMode::Auxiliary, None)
            }
        };
        let mut accounts = Vec::new();
        let mut seen_routes = BTreeSet::new();
        let mut bhoonidhi = false;
        for capability in common.capabilities.iter().filter(|c| active(&c.lifecycle)) {
            for route_id in &capability.provider_route_ids {
                if !seen_routes.insert(route_id.as_str()) {
                    continue;
                }
                let route = common
                    .provider_routes
                    .iter()
                    .find(|route| &route.route_id == route_id)
                    .ok_or_else(|| format!("unknown source route {}", route_id))?;
                if !active(&route.lifecycle) {
                    continue;
                }
                if route.provider_id == "isro.nrsc.bhoonidhi" {
                    bhoonidhi = true;
                }
                if route.credential_requirement == CredentialRequirement::Required {
                    let account = account_for_provider(&route.provider_id).ok_or_else(|| {
                        format!("unmapped credential provider {}", route.provider_id)
                    })?;
                    if !accounts.contains(&account) {
                        accounts.push(account);
                    }
                }
            }
        }
        accounts.sort_by_key(account_rank);
        let unavailable = !active(&common.lifecycle);
        let availability_reason_zh = availability_reason_zh(&common.resource_id, &common.lifecycle);
        sources.push(SourceDescriptor {
            resource_id: common.resource_id.clone(),
            group_id: if common.resource_id.starts_with("science.nisar.") {
                "nisar".to_owned()
            } else {
                common.resource_id.clone()
            },
            display_name_zh: common.display_name.clone(),
            family,
            search_mode,
            filter_schema_id: schema.map(|s| s.schema_id.clone()),
            filter_schema_revision: schema.map(|s| u64::from(s.schema_revision)),
            // #22 B slice 3(c): the same default target search_start uses.
            result_cap: crate::unified_search::unified_default_target(registry, resource),
            accounts,
            network_default: if bhoonidhi {
                SourceNetworkDefault::SystemProxy
            } else {
                SourceNetworkDefault::Direct
            },
            availability: if unavailable {
                SourceAvailability::Unavailable
            } else {
                SourceAvailability::Available
            },
            availability_reason_zh,
        });
    }
    sources.sort_by(|a, b| a.resource_id.cmp(&b.resource_id));
    Ok(sources)
}

fn source_for_route(
    provider_id: &str,
    logical_dataset: Option<&str>,
    native_collection_id: Option<&str>,
    dataset: Option<&str>,
) -> Option<String> {
    let registry = ResourceRegistry::embedded_ref().ok()?;
    if let Some(logical_dataset) = logical_dataset {
        return registry
            .catalogue_search_resource_for_source(
                logical_dataset,
                provider_id,
                native_collection_id?,
            )
            .ok()
            .flatten()
            .map(|resource| resource.common().resource_id.clone())
            .or_else(|| {
                let native = native_collection_id?;
                registry.resources.iter().find_map(|resource| {
                    let ResourceDescriptor::ScienceDataset { common, science } = resource else {
                        return None;
                    };
                    let sar = science.sar_search.as_ref()?;
                    if sar.logical_dataset.as_deref() != Some(logical_dataset) {
                        return None;
                    }
                    let route = common
                        .provider_routes
                        .iter()
                        .find(|route| route.route_id == sar.provider_route_id)?;
                    (route.provider_id == provider_id
                        && route.native_collection_id.as_deref() == Some(native)
                        && active(&route.lifecycle))
                    .then(|| common.resource_id.clone())
                })
            });
    }
    registry
        .resource_for_provider_selector(provider_id, dataset?)
        .map(|resource| resource.common().resource_id.clone())
}

pub(crate) fn source_for_batch(batch: &FrozenSearchBatch) -> Option<String> {
    let text = |key: &str| batch.query.get(key).and_then(serde_json::Value::as_str);
    source_for_route(
        &batch.provider_id,
        text("logical_dataset"),
        text("native_collection_id"),
        text("dataset"),
    )
}

fn source_for_header(header: &StoreBatchRouteHeader) -> Option<String> {
    source_for_route(
        &header.provider_id,
        header.logical_dataset.as_deref(),
        header.native_collection_id.as_deref(),
        header.dataset.as_deref(),
    )
}

fn timestamp_is_newer(
    candidate_at: &str,
    candidate_batch: &str,
    existing_at: &str,
    existing_batch: &str,
) -> bool {
    match (
        chrono::DateTime::parse_from_rfc3339(candidate_at),
        chrono::DateTime::parse_from_rfc3339(existing_at),
    ) {
        (Ok(cand_dt), Ok(exist_dt)) => {
            (
                cand_dt.timestamp(),
                cand_dt.timestamp_subsec_nanos(),
                candidate_batch,
            ) > (
                exist_dt.timestamp(),
                exist_dt.timestamp_subsec_nanos(),
                existing_batch,
            )
        }
        _ => (candidate_at, candidate_batch) > (existing_at, existing_batch),
    }
}

fn newer(header: &StoreBatchRouteHeader, view: Option<&StoreSourceView>) -> bool {
    match view.and_then(|view| Some((view.searched_at.as_deref()?, view.batch_id.as_deref()?))) {
        None => true,
        Some((searched_at, batch_id)) => timestamp_is_newer(
            header.created_at.as_str(),
            header.batch_id.as_str(),
            searched_at,
            batch_id,
        ),
    }
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

const MAX_RECORD_SOURCE_VIEW_BATCH_CANDIDATES: usize = 2000;
const MAX_SOURCE_VIEW_AOI_JSON_BYTES: usize = 1024 * 1024;
const MAX_SOURCE_VIEW_AOI_NAME_CHARS: usize = 256;

/// Request to persist a dedicated non-unified search result batch (for example
/// NISAR L-Band `nisar_products` or S-Band `bhoonidhi_sband_products`) as a
/// view-eligible `search_batches` entry and update `source_views`.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RecordSourceViewBatchRequest {
    pub resource_id: String,
    #[serde(default)]
    pub aoi_name: Option<String>,
    #[serde(default)]
    pub aoi_geojson: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(default)]
    pub query: serde_json::Map<String, serde_json::Value>,
    pub candidates: Vec<insar_core::SnapshotItem>,
    #[serde(default)]
    pub remote_total: Option<u64>,
    #[serde(default)]
    pub expected_batch_id: Option<String>,
    #[serde(default)]
    pub cutoff_at: Option<String>,
}

/// Explicit result of `record_source_view_batch`. `persisted` is `true` only
/// when this call actually wrote the new batch and updated `source_views`.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RecordSourceViewBatchOutcome {
    pub view: insar_core::SourceView,
    pub persisted: bool,
}

struct CanonicalRouteKeys {
    provider_id: String,
    logical_dataset: Option<String>,
    native_collection_id: Option<String>,
    dataset: Option<String>,
}

fn canonical_route_for_resource(resource_id: &str) -> Option<CanonicalRouteKeys> {
    let registry = ResourceRegistry::embedded_ref().ok()?;
    let resource = registry.resource(resource_id)?;
    let common = resource.common();
    if let ResourceDescriptor::ScienceDataset { science, .. } = resource {
        if let Some(sar) = science.sar_search.as_ref() {
            if let Some(logical_dataset) = sar.logical_dataset.as_deref() {
                if let Some(route) = common
                    .provider_routes
                    .iter()
                    .find(|route| {
                        route.route_id == sar.provider_route_id && active(&route.lifecycle)
                    })
                    .or_else(|| {
                        common
                            .provider_routes
                            .iter()
                            .find(|route| active(&route.lifecycle))
                    })
                {
                    let native = route.native_collection_id.as_deref();
                    if source_for_route(&route.provider_id, Some(logical_dataset), native, None)
                        .as_deref()
                        == Some(resource_id)
                    {
                        return Some(CanonicalRouteKeys {
                            provider_id: route.provider_id.clone(),
                            logical_dataset: Some(logical_dataset.to_owned()),
                            native_collection_id: native.map(ToOwned::to_owned),
                            dataset: None,
                        });
                    }
                }
            }
        }
    }
    common
        .provider_routes
        .iter()
        .find(|route| active(&route.lifecycle))
        .map(|route| CanonicalRouteKeys {
            provider_id: route.provider_id.clone(),
            logical_dataset: None,
            native_collection_id: route.native_collection_id.clone(),
            dataset: Some(resource_id.to_owned()),
        })
}

fn is_sensitive_url_query_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "token"
            | "access_token"
            | "id_token"
            | "refresh_token"
            | "auth_token"
            | "security_token"
            | "session_token"
            | "secret"
            | "client_secret"
            | "password"
            | "passwd"
            | "authorization"
            | "auth"
            | "cookie"
            | "api_key"
            | "apikey"
            | "access_key"
            | "access_key_id"
            | "private_key"
            | "bearer"
            | "credential"
            | "credentials"
            | "signature"
            | "sig"
            | "x-amz-signature"
            | "x-amz-credential"
            | "x-amz-security-token"
            | "x-goog-signature"
            | "x-goog-credential"
            | "jwt"
            | "key"
            | "session"
            | "sessionid"
            | "session_id"
            | "sas"
    ) || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("signature")
        || lower.contains("credential")
        || lower.contains("authorization")
        || lower.contains("cookie")
        || lower.contains("api_key")
        || lower.contains("access_key")
        || lower.contains("private_key")
}

fn sanitize_persisted_url_value(key: &str, value: &serde_json::Value) -> serde_json::Value {
    let lower_key = key.to_ascii_lowercase();
    if !lower_key.ends_with("url") {
        return sanitize_persisted_json_value(value);
    }
    let Some(raw) = value.as_str() else {
        return sanitize_persisted_json_value(value);
    };
    let trimmed = raw.trim();
    let Ok(mut parsed) = url::Url::parse(trimmed) else {
        return value.clone();
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return value.clone();
    }
    let mut modified = false;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        modified = true;
    }
    if parsed.query().is_some() {
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| !is_sensitive_url_query_key(k))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let orig_count = parsed.query_pairs().count();
        if kept.len() != orig_count {
            if kept.is_empty() {
                parsed.set_query(None);
            } else {
                let mut serializer = url::form_urlencoded::Serializer::new(String::new());
                for (k, v) in kept {
                    serializer.append_pair(&k, &v);
                }
                parsed.set_query(Some(&serializer.finish()));
            }
            modified = true;
        }
    }
    if modified {
        serde_json::Value::String(parsed.to_string())
    } else {
        serde_json::Value::String(trimmed.to_owned())
    }
}

fn sanitize_persisted_json_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(obj) => {
            serde_json::Value::Object(sanitize_persisted_json_map(obj))
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(sanitize_persisted_json_value).collect())
        }
        other => other.clone(),
    }
}

fn sanitize_persisted_json_map(
    map: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::with_capacity(map.len());
    for (key, value) in map {
        let lower = key.to_ascii_lowercase();
        if lower.contains("token")
            || lower.contains("secret")
            || lower.contains("password")
            || lower.contains("authorization")
            || lower.contains("cookie")
            || lower.contains("api_key")
            || lower == "access_key"
            || lower == "private_key"
            || lower == "bearer"
            || lower == "credential"
            || lower == "credentials"
        {
            continue;
        }
        out.insert(key.clone(), sanitize_persisted_url_value(key, value));
    }
    out
}

impl ApplicationService {
    /// Read-only Registry + schema projection. No Store, network or credentials are opened.
    pub fn list_sources(&self) -> Result<Vec<SourceDescriptor>, ApplicationServiceError> {
        project_sources().map_err(|reason| ApplicationServiceError::InvalidRequest { reason })
    }

    /// Persisted per-source views (schema 33). A newer frozen batch for a
    /// source, from the legacy search entry or a crash between publication and
    /// the view update, advances the pointer; it never moves backward. Pending
    /// requests that are not alive in this process (restart) are cleared.
    pub fn source_views(&self) -> Result<Vec<insar_core::SourceView>, ApplicationServiceError> {
        use insar_core::SourceView;
        let sources = self.list_sources()?;
        let store = self.store_handle()?;
        let now = now_rfc3339();
        let (headers, mut rows) = {
            let store = store
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            (
                store.latest_frozen_batch_headers_per_route()?,
                store
                    .load_source_views()?
                    .into_iter()
                    .map(|view| (view.resource_id.clone(), view))
                    .collect::<HashMap<_, _>>(),
            )
        };
        let mut latest = HashMap::<String, &StoreBatchRouteHeader>::new();
        for header in &headers {
            let Some(resource_id) = source_for_header(header) else {
                continue;
            };
            let entry = latest.entry(resource_id).or_insert(header);
            if timestamp_is_newer(
                header.created_at.as_str(),
                header.batch_id.as_str(),
                entry.created_at.as_str(),
                entry.batch_id.as_str(),
            ) {
                *entry = header;
            }
        }
        let live = {
            let mut progress = self
                .unified_searches
                .progress
                .lock()
                .map_err(|_| ApplicationServiceError::StatePoisoned)?;
            progress.prune(std::time::Instant::now());
            progress
                .values()
                .filter(|item| !item.terminal)
                .map(|item| (item.request_id.clone(), item.resource_id.clone()))
                .collect::<Vec<_>>()
        };
        let mut repairs = Vec::new();
        for (resource_id, header) in &latest {
            if newer(header, rows.get(resource_id)) {
                let row = rows
                    .entry(resource_id.clone())
                    .or_insert_with(|| StoreSourceView {
                        resource_id: resource_id.clone(),
                        batch_id: None,
                        item_count: 0,
                        searched_at: None,
                        pending_request_id: None,
                        last_error: None,
                        updated_at: now.clone(),
                    });
                row.batch_id = Some(header.batch_id.clone());
                row.searched_at = Some(header.created_at.clone());
                row.item_count = header.item_count;
                repairs.push((resource_id.clone(), Some(header.batch_id.clone()), None));
            }
        }
        for row in rows.values_mut() {
            if let Some(request_id) = row.pending_request_id.clone() {
                if !live.iter().any(|(id, _)| id == &request_id)
                    && !self.unified_searches.has_active_continuation(&request_id)
                {
                    row.pending_request_id = None;
                    repairs.push((row.resource_id.clone(), None, Some(request_id)));
                }
            }
        }
        if !repairs.is_empty() {
            // Best effort: the projection above is already correct for this read.
            match store.lock() {
                Ok(mut store) => {
                    for (resource_id, batch_id, request_id) in repairs {
                        let repair_result = match (batch_id, request_id) {
                            (Some(batch_id), _) => store.record_source_view_success(
                                &resource_id,
                                &batch_id,
                                None,
                                &now,
                            ),
                            (None, Some(request_id)) => {
                                store.clear_source_view_pending(&resource_id, &request_id, &now)
                            }
                            (None, None) => Ok(()),
                        };
                        if let Err(err) = repair_result {
                            eprintln!(
                                "[unified_sources] best-effort source view repair failed: code={}",
                                err.code()
                            );
                        }
                    }
                }
                Err(_) => {
                    eprintln!("[unified_sources] best-effort source view repair skipped: store lock poisoned");
                }
            }
        }
        Ok(sources
            .into_iter()
            .map(|source| {
                let row = rows.get(&source.resource_id);
                let running = row
                    .and_then(|row| row.pending_request_id.clone())
                    .or_else(|| {
                        live.iter()
                            .find(|(_, resource_id)| resource_id == &source.resource_id)
                            .map(|(request_id, _)| request_id.clone())
                    });
                SourceView {
                    batch_id: row.and_then(|row| row.batch_id.clone()),
                    revision: row.and_then(|row| row.batch_id.as_ref()).map(|_| 0),
                    item_count: row.map_or(0, |row| row.item_count),
                    searched_at: row.and_then(|row| row.searched_at.clone()),
                    pending_request_id: running,
                    last_error: row.and_then(|row| row.last_error.clone()),
                    resource_id: source.resource_id,
                }
            })
            .collect())
    }

    /// Conditionally retire a stale unified `source_views` pointer (and mark
    /// matching pre-cutoff `view_eligible` route headers ineligible) when a
    /// fresh non-batch search supersedes it, without wiping active pending
    /// requests or newer batches.
    pub fn retire_source_view(
        &self,
        resource_id: &str,
        expected_batch_id: Option<&str>,
        cutoff_at: Option<&str>,
    ) -> Result<bool, ApplicationServiceError> {
        if resource_id.trim().is_empty()
            || resource_id.len() > 128
            || resource_id.chars().any(char::is_control)
        {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "invalid source view resource ID".to_owned(),
            });
        }
        if expected_batch_id.is_some_and(|id| {
            id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
        }) {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "invalid expected source view batch ID".to_owned(),
            });
        }
        if let Some(cutoff) = cutoff_at {
            if chrono::DateTime::parse_from_rfc3339(cutoff).is_err() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "invalid source view retire cutoff timestamp".to_owned(),
                });
            }
        }
        let store = self.store_handle()?;
        let now = now_rfc3339();
        let effective_cutoff = cutoff_at.unwrap_or(&now);
        let mut store = store
            .lock()
            .map_err(|_| ApplicationServiceError::StatePoisoned)?;
        let matching_keys = store
            .list_view_eligible_route_keys()?
            .into_iter()
            .filter(|key| {
                source_for_route(
                    &key.provider_id,
                    key.logical_dataset.as_deref(),
                    key.native_collection_id.as_deref(),
                    key.dataset.as_deref(),
                )
                .as_deref()
                    == Some(resource_id)
            })
            .collect::<Vec<_>>();
        Ok(store.retire_source_view(
            resource_id,
            expected_batch_id,
            &matching_keys,
            effective_cutoff,
            &now,
        )?)
    }

    /// Persist a dedicated non-unified search result batch into `search_batches`
    /// and advance `source_views` for `resource_id` so switching sources or
    /// restarting restores the latest results immediately. When `candidates` is
    /// empty, retires any matching stale batch instead of storing an empty row.
    pub fn record_source_view_batch(
        &self,
        request: RecordSourceViewBatchRequest,
    ) -> Result<RecordSourceViewBatchOutcome, ApplicationServiceError> {
        let resource_id = request.resource_id.trim().to_owned();
        if resource_id.is_empty()
            || resource_id.len() > 128
            || resource_id.chars().any(char::is_control)
        {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "invalid source view resource ID".to_owned(),
            });
        }
        if request.candidates.len() > MAX_RECORD_SOURCE_VIEW_BATCH_CANDIDATES {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: format!(
                    "source view batch exceeds maximum candidate count ({MAX_RECORD_SOURCE_VIEW_BATCH_CANDIDATES})"
                ),
            });
        }
        if request.expected_batch_id.as_deref().is_some_and(|id| {
            id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
        }) {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "invalid expected source view batch ID".to_owned(),
            });
        }
        if let Some(ref cutoff) = request.cutoff_at {
            if chrono::DateTime::parse_from_rfc3339(cutoff).is_err() {
                return Err(ApplicationServiceError::InvalidRequest {
                    reason: "invalid source view batch cutoff timestamp".to_owned(),
                });
            }
        }
        let sanitized_aoi_geojson = match request.aoi_geojson.as_ref() {
            Some(raw_aoi) => {
                let raw_bytes = serde_json::to_vec(raw_aoi).map_err(|err| {
                    ApplicationServiceError::InvalidRequest {
                        reason: format!("invalid source view AOI GeoJSON: {err}"),
                    }
                })?;
                if raw_bytes.len() > MAX_SOURCE_VIEW_AOI_JSON_BYTES {
                    return Err(ApplicationServiceError::InvalidRequest {
                        reason: format!(
                            "source view AOI GeoJSON exceeds maximum size ({MAX_SOURCE_VIEW_AOI_JSON_BYTES} bytes)"
                        ),
                    });
                }
                let cleaned = sanitize_persisted_json_map(raw_aoi);
                (!cleaned.is_empty()).then_some(cleaned)
            }
            None => None,
        };
        let Some(CanonicalRouteKeys {
            provider_id,
            logical_dataset,
            native_collection_id,
            dataset,
        }) = canonical_route_for_resource(&resource_id)
        else {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: format!("unknown or inactive source resource ID: {resource_id}"),
            });
        };
        if request.candidates.is_empty() {
            let _ = self.retire_source_view(
                &resource_id,
                request.expected_batch_id.as_deref(),
                request.cutoff_at.as_deref(),
            )?;
            let view = self
                .source_views()?
                .into_iter()
                .find(|v| v.resource_id == resource_id)
                .unwrap_or(insar_core::SourceView {
                    resource_id,
                    batch_id: None,
                    revision: None,
                    item_count: 0,
                    searched_at: None,
                    pending_request_id: None,
                    last_error: None,
                });
            return Ok(RecordSourceViewBatchOutcome {
                view,
                persisted: false,
            });
        }

        let mut seen = BTreeSet::new();
        let mut deduped = Vec::with_capacity(request.candidates.len());
        for mut item in request.candidates {
            let trimmed_id = item.item_id.trim().to_owned();
            if trimmed_id.is_empty() || !seen.insert(trimmed_id.clone()) {
                continue;
            }
            item.item_id = trimmed_id;
            let raw_provider = item.provider_id.trim();
            if !raw_provider.is_empty() && raw_provider != provider_id {
                item.metadata
                    .entry("source_provider_label".to_owned())
                    .or_insert_with(|| serde_json::Value::String(raw_provider.to_owned()));
            }
            item.provider_id = provider_id.clone();
            item.metadata = sanitize_persisted_json_map(&item.metadata);
            item.payload = sanitize_persisted_json_map(&item.payload);
            item.asset_access = None;
            item.execution_policy = None;
            deduped.push(item);
        }
        if deduped.is_empty() {
            return Err(ApplicationServiceError::InvalidRequest {
                reason: "source view batch contained no valid candidate IDs".to_owned(),
            });
        }

        let mut query = sanitize_persisted_json_map(&request.query);
        query.remove("derived_from_batch_id");
        query.insert(
            "resource_id".to_owned(),
            serde_json::Value::String(resource_id.clone()),
        );
        if let Some(logical) = logical_dataset {
            query.insert(
                "logical_dataset".to_owned(),
                serde_json::Value::String(logical),
            );
        }
        if let Some(native) = native_collection_id {
            query.insert(
                "native_collection_id".to_owned(),
                serde_json::Value::String(native),
            );
        }
        if let Some(ds) = dataset {
            query.insert("dataset".to_owned(), serde_json::Value::String(ds));
        }

        let now = now_rfc3339();
        let aoi_name: String = request
            .aoi_name
            .as_deref()
            .map(|s| s.chars().filter(|c| !c.is_control()).collect::<String>())
            .map(|s| {
                s.trim()
                    .chars()
                    .take(MAX_SOURCE_VIEW_AOI_NAME_CHARS)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "AOI".to_owned());
        let batch_id = format!("batch-view-{}", uuid::Uuid::new_v4());
        let stats_source =
            if query.get("source_kind").and_then(|v| v.as_str()) == Some("nisar_products") {
                "ASF_CMR".to_owned()
            } else {
                "TYPED_CATALOG".to_owned()
            };
        let batch = FrozenSearchBatch {
            schema_version: 1,
            batch_id,
            provider_id,
            created_at: now.clone(),
            aoi_name,
            aoi_geojson: sanitized_aoi_geojson,
            query,
            search_stats: request.remote_total.map(|remote_total| {
                let count = deduped.len() as u64;
                insar_core::FrozenSearchStats {
                    matched_count: Some(remote_total.max(count)),
                    fetched_record_count: Some(count),
                    mapped_record_count: Some(count),
                    provider_returned_count: count,
                    frozen_candidate_count: count,
                    truncated: remote_total > count,
                    source: stats_source,
                    source_attempts: Vec::new(),
                }
            }),
            candidates: deduped,
        };
        batch
            .validate()
            .map_err(|reason| ApplicationServiceError::InvalidRequest { reason })?;
        let store = self.store_handle()?;
        let mut store = store
            .lock()
            .map_err(|_| ApplicationServiceError::StatePoisoned)?;
        let saved = store.save_source_view_batch(
            &resource_id,
            &batch,
            &now,
            request.expected_batch_id.as_deref(),
            request.cutoff_at.as_deref(),
        )?;
        Ok(RecordSourceViewBatchOutcome {
            view: insar_core::SourceView {
                resource_id: saved.view.resource_id,
                batch_id: saved.view.batch_id.clone(),
                revision: saved.view.batch_id.as_ref().map(|_| 0),
                item_count: saved.view.item_count,
                searched_at: saved.view.searched_at,
                pending_request_id: saved.view.pending_request_id,
                last_error: saved.view.last_error,
            },
            persisted: saved.persisted,
        })
    }

    /// Persist a source-view transition from the search worker. Failure to
    /// record the view never fails the search itself.
    pub(crate) fn update_source_view(
        &self,
        update: impl FnOnce(&mut insar_store::TaskStore, &str) -> Result<(), insar_store::StoreError>,
    ) {
        match self.store_handle() {
            Ok(store) => match store.lock() {
                Ok(mut store) => {
                    if let Err(err) = update(&mut store, &now_rfc3339()) {
                        eprintln!(
                            "[unified_sources] best-effort update_source_view failed: code={}",
                            err.code()
                        );
                    }
                }
                Err(_) => {
                    eprintln!("[unified_sources] best-effort update_source_view skipped: store lock poisoned");
                }
            },
            Err(err) => {
                eprintln!(
                    "[unified_sources] best-effort update_source_view skipped: code={}",
                    err.code()
                );
            }
        }
    }
}
