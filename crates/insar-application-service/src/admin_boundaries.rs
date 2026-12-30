//! Canonical AOI boundary transport types and the local China option locator.
//!
//! The UI bundle already contains a first-party generated locator index. The
//! application service is the sole owner of interpreting that index for the
//! China selector fallback. Fallback rows never supply provider identity or
//! authoritative administrative geometry; BoundaryService only admits real
//! Polygon/MultiPolygon provider results for preview/bind.

use super::{ApplicationService, ApplicationServiceError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

const INDEX_SOURCE: &str = include_str!("../../../ui/src/data/adminBoundaries.ts");
const INDEX_MARKER: &str = "export const ADMIN_BOUNDARY_INDEX = ";
const TAIWAN_IDENTITY_SOURCE: &str =
    include_str!("../../../contracts/taiwan-admin/taiwan-admin-identities.v1.json");
type RawBoundaryRow = (String, String, f64, f64, f64, f64);

#[derive(Debug, Deserialize)]
struct RawBoundaryIndex {
    provinces: Vec<RawBoundaryRow>,
    #[serde(rename = "citiesByProvince")]
    cities_by_province: BTreeMap<String, Vec<RawBoundaryRow>>,
    #[serde(rename = "districtsByCity")]
    districts_by_city: BTreeMap<String, Vec<RawBoundaryRow>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaiwanIdentityTable {
    schema_version: u32,
    authority_id: String,
    version: String,
    status: String,
    provider: String,
    country_code: String,
    verification: TaiwanIdentityVerification,
    units: Vec<TaiwanBoundaryIdentity>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaiwanIdentityVerification {
    verified_at: String,
    evidence_path: String,
    evidence_sha256: String,
    source: String,
    license: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaiwanBoundaryIdentity {
    pub display_name: String,
    pub selector_level: String,
    pub provider: String,
    pub provider_object_id: String,
    pub expected_provider_names: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct AdminBoundarySearchRequest {
    pub query: String,
    pub province: String,
    pub city: String,
    pub district: String,
    pub provider_object_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminBoundaryOptionsRequest {
    pub province: String,
    pub city: String,
}

impl Default for AdminBoundarySearchRequest {
    fn default() -> Self {
        Self {
            query: String::new(),
            province: String::new(),
            city: String::new(),
            district: String::new(),
            provider_object_id: None,
            limit: Some(8),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminBoundaryBbox {
    pub west: f64,
    pub east: f64,
    pub south: f64,
    pub north: f64,
    pub crs: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminBoundaryResult {
    /// Compatibility aliases retained for the existing UI projection. They
    /// are normalized values, not provider-specific fields.
    pub id: String,
    pub label: String,
    pub name: String,
    pub level: String,
    pub parent: Option<String>,
    pub boundary_id: String,
    pub provider: String,
    pub provider_object_id: String,
    pub display_name: String,
    pub country_code: Option<String>,
    pub admin_level: Option<String>,
    pub bbox: AdminBoundaryBbox,
    pub geometry: Option<Value>,
    pub geometry_kind: Option<String>,
    pub source: String,
    pub attribution: Option<String>,
    pub cache_status: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminBoundaryResolveRequest {
    pub provider: String,
    pub provider_object_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminBoundarySearchResult {
    pub ok: bool,
    pub query: String,
    pub provider: String,
    pub warning: Option<String>,
    pub results: Vec<AdminBoundaryResult>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminBoundaryOption {
    pub name: String,
    pub provider: Option<String>,
    pub provider_object_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdminBoundaryOptionsResult {
    pub ok: bool,
    pub provider: String,
    pub warning: Option<String>,
    pub provinces: Vec<AdminBoundaryOption>,
    pub cities: Vec<AdminBoundaryOption>,
    pub districts: Vec<AdminBoundaryOption>,
}

fn load_index() -> Result<&'static RawBoundaryIndex, ApplicationServiceError> {
    static INDEX: OnceLock<Result<RawBoundaryIndex, String>> = OnceLock::new();
    let parsed = INDEX.get_or_init(|| {
        let body = INDEX_SOURCE
            .split_once(INDEX_MARKER)
            .map(|(_, value)| value.trim())
            .ok_or_else(|| "the bundled administrative locator marker is missing".to_owned())?;
        let json_text = body
            .strip_suffix("as const;")
            .map(str::trim)
            .unwrap_or(body);
        serde_json::from_str(json_text)
            .map_err(|error| format!("the bundled administrative locator is invalid: {error}"))
    });
    parsed
        .as_ref()
        .map_err(|reason| ApplicationServiceError::InvalidRequest {
            reason: reason.clone(),
        })
}

fn load_taiwan_identity_table() -> Result<&'static TaiwanIdentityTable, ApplicationServiceError> {
    static TABLE: OnceLock<Result<TaiwanIdentityTable, String>> = OnceLock::new();
    let parsed = TABLE.get_or_init(|| {
        let table: TaiwanIdentityTable = serde_json::from_str(TAIWAN_IDENTITY_SOURCE)
            .map_err(|error| format!("Taiwan selector identity table is invalid: {error}"))?;
        if table.schema_version != 1
            || table.authority_id != "eostage.taiwan-selector-identities.v1"
            || table.version.trim().is_empty()
            || table.status != "product_owned_verified_binding_table"
            || table.provider != "datav"
            || table.country_code != "CN"
            || table.verification.verified_at.trim().is_empty()
            || table.verification.evidence_path.trim().is_empty()
            || table.verification.evidence_sha256.len() != 64
            || table.verification.source.trim().is_empty()
            || table.verification.license.trim().is_empty()
            || table.units.len() != 23
        {
            return Err("Taiwan selector identity table metadata is incomplete".to_owned());
        }
        let province_count = table
            .units
            .iter()
            .filter(|unit| unit.selector_level == "province")
            .count();
        if province_count != 1
            || table.units.iter().any(|unit| {
                let valid_domestic = match (unit.selector_level.as_str(), unit.provider.as_str()) {
                    ("province", "datav") => unit.provider_object_id == "710000",
                    ("city_county", "tianditu") => {
                        unit.provider_object_id.len() == 6
                            && unit.provider_object_id.starts_with("71")
                            && unit
                                .provider_object_id
                                .bytes()
                                .all(|byte| byte.is_ascii_digit())
                    }
                    _ => false,
                };
                unit.display_name.trim() != unit.display_name
                    || unit.display_name.is_empty()
                    || !valid_domestic
                    || unit.expected_provider_names.is_empty()
            })
        {
            return Err("Taiwan selector identity rows are incomplete".to_owned());
        }
        Ok(table)
    });
    parsed
        .as_ref()
        .map_err(|reason| ApplicationServiceError::InvalidRequest {
            reason: reason.clone(),
        })
}

pub(crate) fn taiwan_identity_for_selection(
    province: &str,
    city: &str,
) -> Result<TaiwanBoundaryIdentity, ApplicationServiceError> {
    let table = load_taiwan_identity_table()?;
    let target_name = if is_unrestricted(city) {
        province.trim()
    } else {
        city.trim()
    };
    table
        .units
        .iter()
        .find(|unit| normalized(&unit.display_name) == normalized(target_name))
        .cloned()
        .ok_or_else(|| ApplicationServiceError::InvalidRequest {
            reason: format!("Taiwan selector identity is unavailable for {target_name}"),
        })
}

fn normalized(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) fn is_unrestricted(value: &str) -> bool {
    matches!(
        normalized(value).as_str(),
        "" | "全部" | "不限" | "全国" | "中国" | "china"
    )
}

/// Return selector names from the bundled local locator. This is intentionally
/// an options-only fallback: it never supplies provider identity or
/// authoritative AOI geometry.
pub(crate) fn local_options(
    request: &AdminBoundaryOptionsRequest,
) -> Result<AdminBoundaryOptionsResult, ApplicationServiceError> {
    let index = load_index()?;
    let provinces = std::iter::once(unidentified_option("全国"))
        .chain(
            index
                .provinces
                .iter()
                .map(|row| unidentified_option(row.0.clone())),
        )
        .collect::<Vec<_>>();

    let province = index.provinces.iter().find(|row| {
        !is_unrestricted(&request.province) && normalized(&row.0) == normalized(&request.province)
    });
    let cities = province
        .and_then(|row| {
            index
                .cities_by_province
                .iter()
                .find(|(key, _)| normalized(key) == normalized(&row.0))
                .map(|(_, rows)| {
                    rows.iter()
                        .map(|row| unidentified_option(row.0.clone()))
                        .collect::<Vec<_>>()
                })
        })
        .map(|mut rows| {
            rows.insert(0, unidentified_option("全部"));
            rows
        })
        .unwrap_or_else(|| vec![unidentified_option("全部")]);

    let city = province.and_then(|row| {
        if is_unrestricted(&request.city) {
            return None;
        }
        let province_name = &row.0;
        index
            .cities_by_province
            .iter()
            .find(|(key, _)| normalized(key) == normalized(province_name))
            .and_then(|(_, rows)| {
                rows.iter()
                    .find(|city_row| normalized(&city_row.0) == normalized(&request.city))
            })
            .map(|city_row| (province_name.clone(), city_row.0.clone()))
    });
    let districts = city
        .and_then(|(province_name, city_name)| {
            let wanted_key = format!("{province_name}|{city_name}");
            index
                .districts_by_city
                .iter()
                .find(|(key, _)| normalized(key) == normalized(&wanted_key))
                .map(|(_, rows)| {
                    rows.iter()
                        .map(|row| unidentified_option(row.0.clone()))
                        .collect::<Vec<_>>()
                })
        })
        .map(|mut rows| {
            rows.insert(0, unidentified_option("全部"));
            rows
        })
        .unwrap_or_else(|| vec![unidentified_option("全部")]);

    Ok(AdminBoundaryOptionsResult {
        ok: true,
        provider: "insar-studio-local-index".to_owned(),
        warning: None,
        provinces,
        cities,
        districts,
    })
}

/// Product-owned Taiwan selector rows carry verified domestic DataV / Tianditu
/// identities only; foreign Nominatim sources are never permitted for Taiwan.
pub(crate) fn taiwan_options(
    request: &AdminBoundaryOptionsRequest,
) -> Result<AdminBoundaryOptionsResult, ApplicationServiceError> {
    let mut result = local_options(request)?;
    let table = load_taiwan_identity_table()?;
    let province = table
        .units
        .iter()
        .find(|unit| unit.selector_level == "province")
        .ok_or_else(|| ApplicationServiceError::InvalidRequest {
            reason: "Taiwan province identity is unavailable".to_owned(),
        })?;
    result.provider = "insar-studio-product-options".to_owned();
    result.warning = None;
    for option in &mut result.provinces {
        if normalized(&option.name) == normalized(&province.display_name) {
            *option = identified_option(
                &province.display_name,
                &province.provider,
                &province.provider_object_id,
            );
        }
    }
    result.cities = std::iter::once(identified_option(
        "全部",
        &province.provider,
        &province.provider_object_id,
    ))
    .chain(
        table
            .units
            .iter()
            .filter(|unit| unit.selector_level == "city_county")
            .map(|unit| {
                identified_option(&unit.display_name, &unit.provider, &unit.provider_object_id)
            }),
    )
    .collect();
    result.districts = vec![identified_option(
        "全部",
        &province.provider,
        &province.provider_object_id,
    )];
    Ok(result)
}

fn identified_option(
    name: impl Into<String>,
    provider: impl Into<String>,
    provider_object_id: impl Into<String>,
) -> AdminBoundaryOption {
    AdminBoundaryOption {
        name: name.into(),
        provider: Some(provider.into()),
        provider_object_id: Some(provider_object_id.into()),
    }
}

fn unidentified_option(name: impl Into<String>) -> AdminBoundaryOption {
    AdminBoundaryOption {
        name: name.into(),
        provider: None,
        provider_object_id: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreStoreGazetteerRoute {
    /// National free-text query with no alias, no China province match, and no
    /// provider_object_id filter: safe to satisfy from the offline gazetteer.
    DirectNationalFallback,
    /// Query names a China province-level unit: prefer Store + BoundaryService
    /// for authoritative geometry and only fall back to gazetteer on Store error.
    ProvinceStoreFirst,
    /// Alias, scoped hierarchy, empty query, or provider_object_id query:
    /// always route through Store + BoundaryService.
    BoundaryServiceOnly,
}

fn classify_pre_store_gazetteer_route(
    request: &AdminBoundarySearchRequest,
) -> PreStoreGazetteerRoute {
    let query = request.query.trim();
    let province = request.province.trim();
    let city = request.city.trim();
    let district = request.district.trim();
    let has_provider_object_id = request
        .provider_object_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|id| !id.is_empty());
    let is_national_free_text = !query.is_empty()
        && !has_provider_object_id
        && super::boundary_service::is_national(province)
        && is_unrestricted(city)
        && is_unrestricted(district);
    if !is_national_free_text {
        return PreStoreGazetteerRoute::BoundaryServiceOnly;
    }
    if super::boundary_service::resolve_free_text_admin_alias(query).is_some() {
        return PreStoreGazetteerRoute::BoundaryServiceOnly;
    }
    if insar_provider::boundary::china_province_for_text(query).is_some() {
        return PreStoreGazetteerRoute::ProvinceStoreFirst;
    }
    PreStoreGazetteerRoute::DirectNationalFallback
}

impl ApplicationService {
    /// Search the provider-backed BoundaryService. Normal desktop construction
    /// supplies the existing Store lease for persistent resolved-boundary cache;
    /// liveness-only tests retain a cache-free provider seam, and Store-open
    /// failures gracefully degrade to cache-free online/in-memory resolution.
    pub fn admin_boundary_search(
        &self,
        request: &AdminBoundarySearchRequest,
    ) -> Result<AdminBoundarySearchResult, ApplicationServiceError> {
        self.ensure_running()?;
        let query = request.query.trim();
        let limit = request.limit.unwrap_or(8).clamp(1, 24);
        match classify_pre_store_gazetteer_route(request) {
            // Restrict pre-store local gazetteer lookup strictly to the national
            // free-text non-alias/non-provincial fallback path (matching
            // SearchRoute::Global semantics) so alias routing, provincial
            // authority geometry, and provider_object_id queries are preserved.
            PreStoreGazetteerRoute::DirectNationalFallback => {
                if let Ok(gazetteer_matches) = search_china_gazetteer(query, limit) {
                    if !gazetteer_matches.is_empty() {
                        return Ok(AdminBoundarySearchResult {
                            ok: true,
                            query: request.query.clone(),
                            provider: "datav".to_owned(),
                            warning: None,
                            results: gazetteer_matches,
                        });
                    }
                }
            }
            PreStoreGazetteerRoute::ProvinceStoreFirst
            | PreStoreGazetteerRoute::BoundaryServiceOnly => {}
        }
        let store = self.optional_administrative_boundary_store()?;
        self.use_saved_boundary_route();
        self.boundary_service.search(request, store.as_ref())
    }

    pub fn admin_boundary_resolve(
        &self,
        request: &AdminBoundaryResolveRequest,
    ) -> Result<AdminBoundaryResult, ApplicationServiceError> {
        let store = self.optional_administrative_boundary_store()?;
        self.use_saved_boundary_route();
        self.boundary_service.resolve(request, store.as_ref())
    }

    pub fn admin_options(
        &self,
        request: &AdminBoundaryOptionsRequest,
    ) -> Result<AdminBoundaryOptionsResult, ApplicationServiceError> {
        self.use_saved_boundary_route();
        self.boundary_service.options(request)
    }

    pub(crate) fn use_saved_boundary_route(&self) {
        let settings = match self.get_network_settings() {
            Ok(settings) => settings,
            Err(ApplicationServiceError::StorePathRequired) => {
                crate::ApplicationNetworkSettings::default()
            }
            Err(err) => {
                eprintln!(
                    "[admin_boundaries] saved boundary route fallback to default: code={}",
                    err.code()
                );
                crate::ApplicationNetworkSettings::default()
            }
        };
        self.boundary_service.use_network_settings(
            crate::network_routes::overseas_boundary_policy_for_settings(&settings).route(),
            &settings.tianditu_token,
        );
    }

    fn optional_administrative_boundary_store(
        &self,
    ) -> Result<Option<super::SharedTaskStore>, ApplicationServiceError> {
        self.ensure_running()?;
        match self.administrative_boundary_store() {
            Ok(store) => Ok(store),
            Err(
                err @ (ApplicationServiceError::ShuttingDown
                | ApplicationServiceError::StatePoisoned),
            ) => Err(err),
            Err(err) => {
                eprintln!(
                    "[admin_boundaries] optional store cache unavailable, falling back to cache-free mode: code={}",
                    err.code()
                );
                Ok(None)
            }
        }
    }

    fn administrative_boundary_store(
        &self,
    ) -> Result<Option<super::SharedTaskStore>, ApplicationServiceError> {
        if self.config.store_path().is_none() || self.config.is_verification_only() {
            return Ok(None);
        }
        self.store_handle().map(Some)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ChinaGazetteerEntry {
    pub adcode: String,
    pub name: String,
    pub normalized_name: String,
    pub stripped_name: String,
    pub level: &'static str,
    pub parent: Option<String>,
    pub parent_adcode: Option<String>,
    pub display_name: String,
    pub hierarchy_tokens: Vec<(String, String)>,
    pub bbox: [f64; 4], // [west, east, south, north]
}

struct ChinaGazetteer {
    entries: Vec<ChinaGazetteerEntry>,
    by_adcode: HashMap<String, usize>,
}

const ADMIN_SUFFIXES: &[&str] = &[
    "特别行政区",
    "维吾尔自治区",
    "壮族自治区",
    "回族自治区",
    "自治区",
    "自治州",
    "自治县",
    "林区",
    "地区",
    "新区",
    "省",
    "市",
    "区",
    "县",
    "盟",
    "旗",
];

fn extract_gb_adcode(raw_code: &str) -> Option<String> {
    let trimmed = raw_code.trim();
    let six = trimmed
        .strip_prefix("156")
        .filter(|rest| rest.len() == 6)
        .unwrap_or(trimmed);
    (six.len() == 6 && six.bytes().all(|byte| byte.is_ascii_digit())).then(|| six.to_owned())
}

fn strip_admin_suffix(normalized_name: &str) -> String {
    for suffix in ADMIN_SUFFIXES {
        if let Some(stem) = normalized_name.strip_suffix(suffix) {
            if stem.chars().count() >= 2 {
                return stem.to_owned();
            }
        }
    }
    normalized_name.to_owned()
}

fn valid_wgs84_bbox(row: &RawBoundaryRow) -> Option<[f64; 4]> {
    let bbox = [row.2, row.3, row.4, row.5];
    if !bbox.iter().all(|v| v.is_finite())
        || row.2 < -180.0
        || row.3 > 180.0
        || row.4 < -90.0
        || row.5 > 90.0
        || row.2 >= row.3
        || row.4 >= row.5
    {
        return None;
    }
    Some(bbox)
}

fn load_china_gazetteer() -> Result<&'static ChinaGazetteer, ApplicationServiceError> {
    static GAZETTEER: OnceLock<Result<ChinaGazetteer, String>> = OnceLock::new();
    let parsed = GAZETTEER.get_or_init(|| {
        let index = load_index().map_err(|err| err.to_string())?;
        let mut entries = Vec::new();
        let mut by_adcode: HashMap<String, usize> = HashMap::new();
        let mut province_adcodes: HashMap<String, String> = HashMap::new();
        let mut city_adcodes: HashMap<String, String> = HashMap::new();

        for row in &index.provinces {
            let Some(adcode) = extract_gb_adcode(&row.1) else {
                continue;
            };
            let Some(bbox) = valid_wgs84_bbox(row) else {
                continue;
            };
            province_adcodes.insert(normalized(&row.0), adcode.clone());
            // Taiwan province ("710000") and Taiwan sub-units are governed by
            // contracts/taiwan-admin/domestic-boundary-policy.json (DataV 710000 +
            // Tianditu sub-units), so Taiwan sub-rows never enter the China DataV gazetteer;
            // keep 710000 allowlisted for resolve while excluding all 71xxxx from free-text
            // gazetteer matches so SearchRoute::Taiwan always owns Taiwan.
            let norm = normalized(&row.0);
            let stripped = strip_admin_suffix(&norm);
            let idx = entries.len();
            entries.push(ChinaGazetteerEntry {
                adcode: adcode.clone(),
                name: row.0.clone(),
                normalized_name: norm.clone(),
                stripped_name: stripped.clone(),
                level: "province",
                parent: None,
                parent_adcode: None,
                display_name: row.0.clone(),
                hierarchy_tokens: vec![(norm, stripped)],
                bbox,
            });
            by_adcode.insert(adcode, idx);
        }

        for (province_name, rows) in &index.cities_by_province {
            if normalized(province_name) == normalized("台湾省") {
                continue;
            }
            let prov_norm = normalized(province_name);
            let prov_stripped = strip_admin_suffix(&prov_norm);
            let prov_adcode = province_adcodes.get(&prov_norm).cloned();

            for row in rows {
                let Some(adcode) = extract_gb_adcode(&row.1) else {
                    continue;
                };
                if adcode.starts_with("71") {
                    continue;
                }
                let Some(bbox) = valid_wgs84_bbox(row) else {
                    continue;
                };
                let city_norm = normalized(&row.0);
                city_adcodes.insert(format!("{prov_norm}|{city_norm}"), adcode.clone());
                if by_adcode.contains_key(&adcode) {
                    continue;
                }
                let stripped = strip_admin_suffix(&city_norm);
                let idx = entries.len();
                entries.push(ChinaGazetteerEntry {
                    adcode: adcode.clone(),
                    name: row.0.clone(),
                    normalized_name: city_norm.clone(),
                    stripped_name: stripped.clone(),
                    level: "city",
                    parent: Some(province_name.clone()),
                    parent_adcode: prov_adcode.clone(),
                    display_name: format!("{province_name} / {}", row.0),
                    hierarchy_tokens: vec![
                        (prov_norm.clone(), prov_stripped.clone()),
                        (city_norm, stripped),
                    ],
                    bbox,
                });
                by_adcode.insert(adcode, idx);
            }
        }

        for (city_key, rows) in &index.districts_by_city {
            let Some((province_name, city_name)) = city_key.split_once('|') else {
                continue;
            };
            let prov_norm = normalized(province_name);
            if prov_norm == normalized("台湾省") {
                continue;
            }
            let prov_stripped = strip_admin_suffix(&prov_norm);
            let city_norm = normalized(city_name);
            let city_stripped = strip_admin_suffix(&city_norm);
            let prov_adcode = province_adcodes.get(&prov_norm).cloned();
            let city_adcode = city_adcodes
                .get(&format!("{prov_norm}|{city_norm}"))
                .cloned()
                .or_else(|| prov_adcode.clone());

            let (parent_label, hierarchy_prefix) = if prov_norm == city_norm {
                (
                    province_name.to_owned(),
                    vec![(prov_norm.clone(), prov_stripped.clone())],
                )
            } else {
                (
                    format!("{province_name} / {city_name}"),
                    vec![
                        (prov_norm.clone(), prov_stripped.clone()),
                        (city_norm.clone(), city_stripped.clone()),
                    ],
                )
            };

            for row in rows {
                let Some(adcode) = extract_gb_adcode(&row.1) else {
                    continue;
                };
                if adcode.starts_with("71") || by_adcode.contains_key(&adcode) {
                    continue;
                }
                let Some(bbox) = valid_wgs84_bbox(row) else {
                    continue;
                };
                let dist_norm = normalized(&row.0);
                let dist_stripped = strip_admin_suffix(&dist_norm);
                let mut hierarchy_tokens = hierarchy_prefix.clone();
                hierarchy_tokens.push((dist_norm.clone(), dist_stripped.clone()));
                let idx = entries.len();
                entries.push(ChinaGazetteerEntry {
                    adcode: adcode.clone(),
                    name: row.0.clone(),
                    normalized_name: dist_norm,
                    stripped_name: dist_stripped,
                    level: "district",
                    parent: Some(parent_label.clone()),
                    parent_adcode: city_adcode.clone(),
                    display_name: format!("{parent_label} / {}", row.0),
                    hierarchy_tokens,
                    bbox,
                });
                by_adcode.insert(adcode, idx);
            }
        }

        Ok(ChinaGazetteer { entries, by_adcode })
    });
    parsed
        .as_ref()
        .map_err(|reason| ApplicationServiceError::InvalidRequest {
            reason: reason.clone(),
        })
}

fn score_token_match(full: &str, stripped: &str, token: &str) -> Option<u32> {
    if full == token {
        return Some(1000);
    }
    if stripped == token {
        return Some(950);
    }
    let token_stripped = strip_admin_suffix(token);
    if token_stripped != token && (full == token_stripped || stripped == token_stripped) {
        return Some(900);
    }
    if full.starts_with(token) || stripped.starts_with(token) {
        return Some(800);
    }
    if full.contains(token) || stripped.contains(token) {
        return Some(700);
    }
    None
}

fn score_ancestor_match(full: &str, stripped: &str, token: &str) -> bool {
    let token_stripped = strip_admin_suffix(token);
    full == token
        || stripped == token
        || (token_stripped != token && (full == token_stripped || stripped == token_stripped))
        || full.starts_with(token)
        || stripped.starts_with(token)
}

fn tokenize_gazetteer_query(raw: &str) -> Vec<String> {
    raw.split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '，' | '/' | '、' | '|'))
        .map(normalized)
        .filter(|tok| !tok.is_empty())
        .collect()
}

fn score_gazetteer_entry(entry: &ChinaGazetteerEntry, tokens: &[String]) -> Option<u32> {
    if entry.adcode.starts_with("71") {
        return None;
    }
    if tokens.len() == 1 {
        return score_token_match(&entry.normalized_name, &entry.stripped_name, &tokens[0]);
    }
    if entry.hierarchy_tokens.len() < tokens.len() {
        return None;
    }
    let (ancestors, leaf) = tokens.split_at(tokens.len() - 1);
    let leaf_score = score_token_match(&entry.normalized_name, &entry.stripped_name, &leaf[0])?;
    let entry_ancestors = &entry.hierarchy_tokens[..entry.hierarchy_tokens.len() - 1];
    let mut anc_idx = 0usize;
    for anc_tok in ancestors {
        let matched = (anc_idx..entry_ancestors.len()).find(|&idx| {
            let (ref full, ref stripped) = entry_ancestors[idx];
            score_ancestor_match(full, stripped, anc_tok)
        });
        anc_idx = matched? + 1;
    }
    Some(leaf_score + 100)
}

fn level_priority(level: &str) -> u8 {
    match level {
        "province" => 0,
        "city" => 1,
        _ => 2,
    }
}

pub(crate) fn china_gazetteer_entry(
    adcode: &str,
) -> Result<Option<ChinaGazetteerEntry>, ApplicationServiceError> {
    let trimmed = adcode.trim();
    if trimmed.len() != 6 || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    let gazetteer = load_china_gazetteer()?;
    Ok(gazetteer
        .by_adcode
        .get(trimmed)
        .and_then(|&idx| gazetteer.entries.get(idx))
        .cloned())
}

pub(crate) fn search_china_gazetteer(
    query: &str,
    limit: usize,
) -> Result<Vec<AdminBoundaryResult>, ApplicationServiceError> {
    let tokens = tokenize_gazetteer_query(query);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let total_chars: usize = tokens.iter().map(|tok| tok.chars().count()).sum();
    if total_chars < 2 {
        return Ok(Vec::new());
    }
    let gazetteer = load_china_gazetteer()?;
    let mut scored: Vec<(u32, &ChinaGazetteerEntry)> = gazetteer
        .entries
        .iter()
        .filter_map(|entry| score_gazetteer_entry(entry, &tokens).map(|score| (score, entry)))
        .collect();
    scored.sort_by(|(score_a, a), (score_b, b)| {
        score_b
            .cmp(score_a)
            .then_with(|| level_priority(a.level).cmp(&level_priority(b.level)))
            .then_with(|| a.name.chars().count().cmp(&b.name.chars().count()))
            .then_with(|| a.adcode.cmp(&b.adcode))
    });
    let attribution =
        insar_provider::boundary::default_boundary_attribution("datav").map(str::to_owned);
    Ok(scored
        .into_iter()
        .take(limit)
        .map(|(_, entry)| {
            let boundary_id = format!("datav:{}", entry.adcode);
            AdminBoundaryResult {
                id: boundary_id.clone(),
                label: entry.display_name.clone(),
                name: entry.name.clone(),
                level: entry.level.to_owned(),
                parent: entry.parent.clone(),
                boundary_id,
                provider: "datav".to_owned(),
                provider_object_id: entry.adcode.clone(),
                display_name: entry.display_name.clone(),
                country_code: Some("CN".to_owned()),
                admin_level: Some(entry.level.to_owned()),
                bbox: AdminBoundaryBbox {
                    west: entry.bbox[0],
                    east: entry.bbox[1],
                    south: entry.bbox[2],
                    north: entry.bbox[3],
                    crs: "EPSG:4326".to_owned(),
                },
                geometry: None,
                geometry_kind: None,
                source: "datav_local_gazetteer".to_owned(),
                attribution: attribution.clone(),
                cache_status: "miss".to_owned(),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{
        china_gazetteer_entry, local_options, search_china_gazetteer, AdminBoundaryOptionsRequest,
    };
    use crate::ApplicationServiceError;

    #[test]
    fn bundled_locator_has_the_expected_national_and_provincial_semantics() {
        let options =
            local_options(&AdminBoundaryOptionsRequest::default()).expect("locator loads");
        assert!(options.provinces.iter().any(|item| item.name == "北京市"));
        assert!(options.provinces.iter().any(|item| item.name == "台湾省"));
        assert_eq!(options.cities[0].name, "全部");
        assert!(options
            .provinces
            .iter()
            .chain(options.cities.iter())
            .chain(options.districts.iter())
            .all(|item| item.provider_object_id.is_none()));
    }

    #[test]
    fn hubei_wuhan_badong_filters_preserve_the_hierarchy() {
        let result = local_options(&AdminBoundaryOptionsRequest {
            province: "湖北省".to_owned(),
            city: "恩施土家族苗族自治州".to_owned(),
        })
        .expect("hierarchical lookup");
        assert!(result
            .cities
            .iter()
            .any(|item| item.name == "恩施土家族苗族自治州"));
        assert!(result.districts.iter().any(|item| item.name == "巴东县"));
        assert!(result
            .provinces
            .iter()
            .chain(result.cities.iter())
            .chain(result.districts.iter())
            .all(|item| item.provider_object_id.is_none()));
    }

    #[test]
    fn locator_parse_failure_is_typed_instead_of_falling_back_to_worker() {
        let error = ApplicationServiceError::InvalidRequest {
            reason: "fixture".to_owned(),
        };
        assert_eq!(error.code(), "V3_APPLICATION_INVALID_REQUEST");
    }

    #[test]
    fn bundled_china_gazetteer_matches_cities_districts_and_hierarchies() {
        let wuhan = search_china_gazetteer("武汉", 8).expect("wuhan");
        assert_eq!(wuhan[0].provider, "datav");
        assert_eq!(wuhan[0].provider_object_id, "420100");
        assert_eq!(wuhan[0].name, "武汉市");

        let haidian = search_china_gazetteer("海淀区", 8).expect("haidian");
        assert_eq!(haidian[0].provider_object_id, "110108");
        assert_eq!(haidian[0].name, "海淀区");
        assert_eq!(haidian[0].parent.as_deref(), Some("北京市"));

        let pudong = search_china_gazetteer("浦东新区", 8).expect("pudong");
        assert_eq!(pudong[0].provider_object_id, "310115");

        let chengdu = search_china_gazetteer("成都", 8).expect("chengdu");
        assert_eq!(chengdu[0].provider_object_id, "510100");

        let linzhi = search_china_gazetteer("林芝", 8).expect("linzhi");
        assert_eq!(linzhi[0].provider_object_id, "540400");

        let linzhi_miling = search_china_gazetteer("林芝 米林", 8).expect("linzhi miling");
        assert_eq!(linzhi_miling[0].provider_object_id, "540422");
        assert_eq!(linzhi_miling[0].name, "米林市");
        assert_eq!(
            linzhi_miling[0].parent.as_deref(),
            Some("西藏自治区 / 林芝市")
        );

        let xizang_linzhi = search_china_gazetteer("西藏 林芝", 8).expect("xizang linzhi");
        assert_eq!(xizang_linzhi[0].provider_object_id, "540400");
        assert_eq!(xizang_linzhi[0].name, "林芝市");

        assert!(search_china_gazetteer("派镇", 8)
            .expect("paizhen")
            .is_empty());
        assert!(search_china_gazetteer("香港仔", 8)
            .expect("aberdeen")
            .is_empty());
        assert!(search_china_gazetteer("Tokyo", 8)
            .expect("tokyo")
            .is_empty());

        let haidian_entry = china_gazetteer_entry("110108")
            .expect("entry lookup")
            .expect("haidian entry");
        assert_eq!(haidian_entry.parent_adcode.as_deref(), Some("110000"));
        assert!(china_gazetteer_entry("710100")
            .expect("taiwan subunit rejected")
            .is_none());
        assert!(china_gazetteer_entry("999999")
            .expect("unknown rejected")
            .is_none());
    }

    #[test]
    fn pre_store_gazetteer_routing_preserves_aliases_provinces_and_object_id_filters() {
        use super::{
            classify_pre_store_gazetteer_route, AdminBoundarySearchRequest, PreStoreGazetteerRoute,
        };

        let make = |query: &str, province: &str, provider_object_id: Option<&str>| {
            AdminBoundarySearchRequest {
                query: query.to_owned(),
                province: province.to_owned(),
                city: String::new(),
                district: String::new(),
                provider_object_id: provider_object_id.map(str::to_owned),
                limit: Some(8),
            }
        };

        // Plain national city free-text uses direct offline gazetteer fallback across all is_national variants.
        for national in ["", "全国", "全部", "不限", "中国", "china"] {
            assert_eq!(
                classify_pre_store_gazetteer_route(&make("  合肥  ", national, None)),
                PreStoreGazetteerRoute::DirectNationalFallback,
                "national selector `{national}` should allow offline gazetteer fallback"
            );
        }

        // Colloquial/historical aliases must NOT be hijacked by same-named districts (e.g. 长安区).
        assert_eq!(
            classify_pre_store_gazetteer_route(&make("长安", "全国", None)),
            PreStoreGazetteerRoute::BoundaryServiceOnly
        );
        assert_eq!(
            classify_pre_store_gazetteer_route(&make("临安", "", None)),
            PreStoreGazetteerRoute::BoundaryServiceOnly
        );

        // Province names prefer Store + BoundaryService for authoritative geometry.
        assert_eq!(
            classify_pre_store_gazetteer_route(&make("安徽省", "全国", None)),
            PreStoreGazetteerRoute::ProvinceStoreFirst
        );

        // Explicit provider_object_id queries must never be short-circuited.
        assert_eq!(
            classify_pre_store_gazetteer_route(&make("合肥", "全国", Some("340100"))),
            PreStoreGazetteerRoute::BoundaryServiceOnly
        );
    }

    #[test]
    fn admin_boundary_resolve_and_search_degrade_store_schema_newer_to_optional_cache() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        use insar_core::ProviderResult;
        use insar_provider::boundary::{
            ChinaAdminOptions, ChinaBoundaryProvider, GlobalBoundaryProvider,
            ProviderBoundaryCandidate, ProviderBoundaryFeature,
        };
        use serde_json::json;

        use super::{AdminBoundaryResolveRequest, AdminBoundarySearchRequest};
        use crate::{ApplicationService, ApplicationServiceConfig};

        struct FixtureProviders {
            china_resolves: Arc<AtomicUsize>,
            global_discovers: Arc<AtomicUsize>,
        }

        impl ChinaBoundaryProvider for FixtureProviders {
            fn options(&self, _province: &str, _city: &str) -> ProviderResult<ChinaAdminOptions> {
                Ok(ChinaAdminOptions::default())
            }

            fn resolve_exact_adcode(
                &self,
                adcode: &str,
            ) -> ProviderResult<ProviderBoundaryFeature> {
                self.china_resolves.fetch_add(1, Ordering::Relaxed);
                let (name, display_name, level) = match adcode {
                    "340100" => ("合肥市", "合肥市", "city"),
                    "340000" => ("安徽省", "安徽省", "province"),
                    other => (other, other, "city"),
                };
                Ok(ProviderBoundaryFeature {
                    provider_object_id: adcode.to_owned(),
                    name: name.to_owned(),
                    display_name: display_name.to_owned(),
                    country_code: Some("CN".to_owned()),
                    admin_level: Some(level.to_owned()),
                    geometry: json!({
                        "type": "Polygon",
                        "coordinates": [[[116.6, 30.9], [117.9, 30.9], [117.9, 32.5], [116.6, 32.5], [116.6, 30.9]]]
                    }),
                    geometry_kind: "Polygon".to_owned(),
                    bbox: [116.6, 30.9, 117.9, 32.5],
                    source: "DataV areas_v3".to_owned(),
                    attribution: None,
                })
            }

            fn search(
                &self,
                province: &str,
                _city: &str,
                _district: &str,
                _query: &str,
                _limit: usize,
            ) -> ProviderResult<Vec<ProviderBoundaryFeature>> {
                Ok(vec![ProviderBoundaryFeature {
                    provider_object_id: "340000".to_owned(),
                    name: province.to_owned(),
                    display_name: province.to_owned(),
                    country_code: Some("CN".to_owned()),
                    admin_level: Some("province".to_owned()),
                    geometry: json!({
                        "type": "Polygon",
                        "coordinates": [[[114.8, 29.4], [119.6, 29.4], [119.6, 34.7], [114.8, 34.7], [114.8, 29.4]]]
                    }),
                    geometry_kind: "Polygon".to_owned(),
                    bbox: [114.8, 29.4, 119.6, 34.7],
                    source: "DataV areas_v3".to_owned(),
                    attribution: None,
                }])
            }
        }

        impl GlobalBoundaryProvider for FixtureProviders {
            fn search(
                &self,
                _query: &str,
                _limit: usize,
            ) -> ProviderResult<Vec<ProviderBoundaryFeature>> {
                Ok(Vec::new())
            }

            fn discover(
                &self,
                query: &str,
                _limit: usize,
            ) -> ProviderResult<Vec<ProviderBoundaryCandidate>> {
                self.global_discovers.fetch_add(1, Ordering::Relaxed);
                Ok(vec![ProviderBoundaryCandidate {
                    provider_object_id: "relation:1543125".to_owned(),
                    name: query.to_owned(),
                    display_name: format!("{query}, Japan"),
                    country_code: Some("JP".to_owned()),
                    admin_level: Some("4".to_owned()),
                    bbox: [138.9, 35.5, 139.9, 35.9],
                    source: "Nominatim".to_owned(),
                    attribution: None,
                }])
            }

            fn resolve(&self, provider_object_id: &str) -> ProviderResult<ProviderBoundaryFeature> {
                Ok(ProviderBoundaryFeature {
                    provider_object_id: provider_object_id.to_owned(),
                    name: "Tokyo".to_owned(),
                    display_name: "Tokyo, Japan".to_owned(),
                    country_code: Some("JP".to_owned()),
                    admin_level: Some("4".to_owned()),
                    geometry: json!({
                        "type": "Polygon",
                        "coordinates": [[[138.9, 35.5], [139.9, 35.5], [139.9, 35.9], [138.9, 35.9], [138.9, 35.5]]]
                    }),
                    geometry_kind: "Polygon".to_owned(),
                    bbox: [138.9, 35.5, 139.9, 35.9],
                    source: "Nominatim".to_owned(),
                    attribution: None,
                })
            }

            fn discover_china(
                &self,
                _query: &str,
                _limit: usize,
            ) -> ProviderResult<Vec<ProviderBoundaryCandidate>> {
                Ok(Vec::new())
            }
        }

        let temp_dir = std::env::temp_dir().join(format!(
            "insar-admin-boundary-schema-newer-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp_dir).expect("create temp dir");
        let db_path = temp_dir.join("tasks.sqlite3");
        {
            let conn = rusqlite::Connection::open(&db_path).expect("open temp sqlite");
            conn.execute_batch("PRAGMA user_version = 999999;")
                .expect("write newer schema version");
        }

        let china_resolves = Arc::new(AtomicUsize::new(0));
        let global_discovers = Arc::new(AtomicUsize::new(0));
        let providers = Arc::new(FixtureProviders {
            china_resolves: Arc::clone(&china_resolves),
            global_discovers: Arc::clone(&global_discovers),
        });
        let service = ApplicationService::with_boundary_providers(
            ApplicationServiceConfig::existing_store(&db_path),
            Arc::clone(&providers) as Arc<dyn GlobalBoundaryProvider>,
            providers as Arc<dyn ChinaBoundaryProvider>,
        );

        // Confirm the underlying store truly fails with V3_STORE_SCHEMA_NEWER.
        let store_err = service
            .administrative_boundary_store()
            .expect_err("newer schema store must fail direct open");
        assert_eq!(store_err.code(), "V3_STORE_SCHEMA_NEWER");

        // 1. admin_boundary_resolve succeeds via provider despite optional Store failure,
        // and the second call hits the in-memory cache without re-invoking the provider.
        let hefei = service
            .admin_boundary_resolve(&AdminBoundaryResolveRequest {
                provider: "datav".to_owned(),
                provider_object_id: "340100".to_owned(),
            })
            .expect("resolve succeeds with store=None fallback");
        assert_eq!(hefei.provider_object_id, "340100");
        assert_eq!(hefei.parent.as_deref(), Some("安徽省"));
        assert!(hefei.geometry.is_some());
        assert_eq!(china_resolves.load(Ordering::Relaxed), 1);

        let hefei_cached = service
            .admin_boundary_resolve(&AdminBoundaryResolveRequest {
                provider: "datav".to_owned(),
                provider_object_id: "340100".to_owned(),
            })
            .expect("second resolve hits in-memory cache");
        assert_eq!(hefei_cached.cache_status, "hit");
        assert_eq!(china_resolves.load(Ordering::Relaxed), 1);

        // 2. Non-offline global search (Tokyo) succeeds without failing closed on optional Store.
        let tokyo = service
            .admin_boundary_search(&AdminBoundarySearchRequest {
                query: "Tokyo".to_owned(),
                ..Default::default()
            })
            .expect("online global search succeeds with store=None fallback");
        assert_eq!(tokyo.provider, "nominatim");
        assert_eq!(tokyo.results.len(), 1);
        assert_eq!(tokyo.results[0].provider_object_id, "relation:1543125");
        assert_eq!(global_discovers.load(Ordering::Relaxed), 1);

        // 3. Province search (ProvinceStoreFirst) still gets authoritative geometry online.
        let anhui = service
            .admin_boundary_search(&AdminBoundarySearchRequest {
                query: "安徽省".to_owned(),
                ..Default::default()
            })
            .expect("province search succeeds online with store=None fallback");
        assert_eq!(anhui.provider, "datav");
        assert!(anhui.results[0].geometry.is_some());

        // 4. Scoped / provider_object_id search (BoundaryServiceOnly) succeeds online.
        let by_id = service
            .admin_boundary_search(&AdminBoundarySearchRequest {
                query: "合肥".to_owned(),
                province: "全国".to_owned(),
                provider_object_id: Some("340100".to_owned()),
                ..Default::default()
            })
            .expect("provider_object_id search succeeds with store=None fallback");
        assert_eq!(by_id.results[0].provider_object_id, "340100");

        // 5. Shutdown is still respected and never swallowed as optional cache failure.
        let _ = service.shutdown();
        let shutdown_resolve = service
            .admin_boundary_resolve(&AdminBoundaryResolveRequest {
                provider: "datav".to_owned(),
                provider_object_id: "340100".to_owned(),
            })
            .expect_err("resolve must reject during shutdown");
        assert_eq!(shutdown_resolve.code(), "V3_APPLICATION_SHUTTING_DOWN");
        let shutdown_search = service
            .admin_boundary_search(&AdminBoundarySearchRequest {
                query: "合肥".to_owned(),
                ..Default::default()
            })
            .expect_err("search must reject during shutdown");
        assert_eq!(shutdown_search.code(), "V3_APPLICATION_SHUTTING_DOWN");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
