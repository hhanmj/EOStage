//! Issue #59 P0: administrative candidates keep provenance and require an
//! exact provider-scoped selection before they can become the working AOI.

use insar_agent::{
    executor::{ErrorClass, ToolPort},
    host::HostPort,
};
use insar_application_service::{AgentApplication, ApplicationService, ApplicationServiceConfig};
use insar_core::ProviderResult;
use insar_provider::boundary::{
    ChinaAdminOptions, ChinaBoundaryProvider, GlobalBoundaryProvider, ProviderBoundaryCandidate,
    ProviderBoundaryFeature,
};
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct TempStore(PathBuf);

impl TempStore {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "agent-boundary-tools-{}-{}.sqlite3",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}

struct AmbiguousGlobalProvider {
    searches: Arc<AtomicUsize>,
    resolves: Arc<AtomicUsize>,
}

impl AmbiguousGlobalProvider {
    fn candidate(
        name: &str,
        parent: &str,
        object_id: &str,
        country_code: &str,
        bbox: [f64; 4],
    ) -> ProviderBoundaryCandidate {
        ProviderBoundaryCandidate {
            provider_object_id: object_id.to_owned(),
            name: name.to_owned(),
            display_name: format!("{name}, {parent}"),
            country_code: Some(country_code.to_owned()),
            admin_level: Some("state".to_owned()),
            bbox,
            source: "OpenStreetMap Nominatim".to_owned(),
            attribution: Some("© OpenStreetMap contributors".to_owned()),
        }
    }

    fn feature(candidate: &ProviderBoundaryCandidate) -> ProviderBoundaryFeature {
        ProviderBoundaryFeature {
            provider_object_id: candidate.provider_object_id.clone(),
            name: candidate.name.clone(),
            display_name: candidate.display_name.clone(),
            country_code: candidate.country_code.clone(),
            admin_level: candidate.admin_level.clone(),
            geometry: json!({
                "type": "Polygon",
                "coordinates": [[
                    [candidate.bbox[0], candidate.bbox[1]],
                    [candidate.bbox[2], candidate.bbox[1]],
                    [candidate.bbox[2], candidate.bbox[3]],
                    [candidate.bbox[0], candidate.bbox[3]],
                    [candidate.bbox[0], candidate.bbox[1]]
                ]]
            }),
            geometry_kind: "polygon".to_owned(),
            bbox: candidate.bbox,
            source: candidate.source.clone(),
            attribution: candidate.attribution.clone(),
        }
    }
}

impl GlobalBoundaryProvider for AmbiguousGlobalProvider {
    fn search(&self, _query: &str, _limit: usize) -> ProviderResult<Vec<ProviderBoundaryFeature>> {
        panic!("the Agent candidate path must use discover, not full geometry search")
    }

    fn discover(
        &self,
        query: &str,
        _limit: usize,
    ) -> ProviderResult<Vec<ProviderBoundaryCandidate>> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        if query == "Windhoek" {
            // Namibia (NA) alongside a US candidate so country filtering is observable.
            return Ok(vec![
                Self::candidate(
                    "Windhoek",
                    "Khomas, Namibia",
                    "relation:na",
                    "NA",
                    [16.8, -22.6, 17.1, -22.5],
                ),
                Self::candidate(
                    "Windhoek District",
                    "United States",
                    "relation:us",
                    "US",
                    [-100.0, 37.0, -99.0, 38.0],
                ),
            ]);
        }
        if query != "Springfield" {
            return Ok(Vec::new());
        }
        Ok(vec![
            Self::candidate(
                "Springfield",
                "Illinois, United States",
                "relation:1",
                "US",
                [-89.65, 39.70, -89.60, 39.78],
            ),
            Self::candidate(
                "Springfield",
                "Missouri, United States",
                "relation:2",
                "US",
                [-93.32, 37.19, -93.28, 37.23],
            ),
        ])
    }

    fn discover_china(
        &self,
        _query: &str,
        _limit: usize,
    ) -> ProviderResult<Vec<ProviderBoundaryCandidate>> {
        panic!("the global fixture must not receive a China-restricted query")
    }

    fn resolve(&self, provider_object_id: &str) -> ProviderResult<ProviderBoundaryFeature> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        let candidate = match provider_object_id {
            "relation:1" => Self::candidate(
                "Springfield",
                "Illinois, United States",
                "relation:1",
                "US",
                [-89.65, 39.70, -89.60, 39.78],
            ),
            "relation:2" => Self::candidate(
                "Springfield",
                "Missouri, United States",
                "relation:2",
                "US",
                [-93.32, 37.19, -93.28, 37.23],
            ),
            _ => {
                return Err(insar_core::ContractError::new(
                    "BOUNDARY_PROVIDER_IDENTITY_INVALID",
                    "fixture candidate does not exist",
                    serde_json::Map::new(),
                )
                .expect("bounded fixture error"));
            }
        };
        Ok(Self::feature(&candidate))
    }
}

struct NoChinaProvider;

impl ChinaBoundaryProvider for NoChinaProvider {
    fn options(&self, _province: &str, _city: &str) -> ProviderResult<ChinaAdminOptions> {
        Ok(ChinaAdminOptions::default())
    }

    fn search(
        &self,
        _province: &str,
        _city: &str,
        _district: &str,
        _query: &str,
        _limit: usize,
    ) -> ProviderResult<Vec<ProviderBoundaryFeature>> {
        panic!("the global fixture must not call the China provider")
    }
}

fn fixture() -> (
    ApplicationService,
    TempStore,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    let store = TempStore::new();
    let searches = Arc::new(AtomicUsize::new(0));
    let resolves = Arc::new(AtomicUsize::new(0));
    let service = ApplicationService::with_boundary_providers(
        ApplicationServiceConfig::store(&store.0),
        Arc::new(AmbiguousGlobalProvider {
            searches: Arc::clone(&searches),
            resolves: Arc::clone(&resolves),
        }),
        Arc::new(NoChinaProvider),
    );
    (service, store, searches, resolves)
}

fn read(port: &mut HostPort<AgentApplication>, command: &str, input: Value) -> Value {
    port.read(command, &input)
        .unwrap_or_else(|error| panic!("{command}: {error:?}"))
        .summary
}

#[test]
fn admin_boundary_candidates_preserve_provenance_and_require_explicit_selection() {
    let (service, _store, searches, resolves) = fixture();
    let mut port = HostPort::new(AgentApplication(Arc::new(service)));

    let result = read(
        &mut port,
        "application_admin_boundary_search",
        json!({"query": "Springfield", "limit": 20}),
    );

    assert_eq!(searches.load(Ordering::SeqCst), 1);
    assert_eq!(resolves.load(Ordering::SeqCst), 0);
    assert_eq!(result["count"], 2);
    assert_eq!(result["selection_required"], true);
    let candidates = result["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0]["admin_code"], "nominatim:relation:1");
    assert_eq!(candidates[0]["provider"], "nominatim");
    assert_eq!(candidates[0]["provider_object_id"], "relation:1");
    assert_eq!(candidates[0]["source"], "OpenStreetMap Nominatim");
    assert_eq!(candidates[0]["attribution"], "© OpenStreetMap contributors");
    assert_eq!(candidates[0]["admin_level"], "state");
    assert_eq!(candidates[0]["parent"], Value::Null);
    assert_eq!(candidates[0]["parent_status"], "not_provided");
    assert_eq!(candidates[0]["cache_status"], "miss");
    assert_eq!(candidates[0]["bbox"], json!([-89.65, 39.70, -89.60, 39.78]));
    assert!(candidates[0].get("geometry").is_none());
}

#[test]
fn boundary_limit_one_still_reports_ambiguity_and_exact_filter_is_enforced() {
    let (service, _store, _searches, _resolves) = fixture();
    let mut port = HostPort::new(AgentApplication(Arc::new(service)));

    let limited = read(
        &mut port,
        "application_admin_boundary_search",
        json!({"query": "Springfield", "limit": 1}),
    );
    assert_eq!(limited["count"], 1);
    assert_eq!(limited["matched_count"], 2);
    assert_eq!(limited["selection_required"], true);

    let exact = read(
        &mut port,
        "application_admin_boundary_search",
        json!({"query": "Springfield", "provider_object_id": "relation:2", "limit": 20}),
    );
    assert_eq!(exact["count"], 1);
    assert_eq!(exact["matched_count"], 1);
    assert_eq!(exact["selection_required"], false);
    assert_eq!(exact["candidates"][0]["admin_code"], "nominatim:relation:2");
}

#[test]
fn placeholder_identity_and_region_values_are_normalized_to_not_provided() {
    // Strict tool-schema filling can push obvious "unknown" placeholders
    // (? / unknown / none / null / all / 全部) into optional identity and
    // region fields; they must be treated as not provided, not forwarded
    // to provider code validation as if they were real codes.
    let (service, _store, searches, _resolves) = fixture();
    let mut port = HostPort::new(AgentApplication(Arc::new(service)));

    let placeholders = json!({
        "query": "Springfield",
        "city": "全部",
        "district": "全部",
        "provider_object_id": "?"
    });
    let result = read(&mut port, "application_admin_boundary_search", placeholders);
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    assert_eq!(result["count"], 2);
    assert_eq!(result["matched_count"], 2);
    assert_eq!(result["selection_required"], true);

    // Case-insensitive ASCII placeholders behave the same, and optional
    // region / filter placeholders (province, country_code, level) are
    // normalized too.
    let upper = read(
        &mut port,
        "application_admin_boundary_search",
        json!({
            "query": "Springfield",
            "city": "ALL",
            "province": "全部",
            "country_code": "all",
            "level": "不限",
            "provider_object_id": "Unknown"
        }),
    );
    assert_eq!(upper["count"], 2);
    assert_eq!(upper["matched_count"], 2);

    // A genuine code is still enforced as an exact filter (not dropped).
    let exact = read(
        &mut port,
        "application_admin_boundary_search",
        json!({"query": "Springfield", "provider_object_id": "relation:1"}),
    );
    assert_eq!(exact["count"], 1);
    assert_eq!(exact["selection_required"], false);
}

#[test]
fn namibia_country_code_is_preserved_while_other_placeholders_are_stripped() {
    // "NA" is Namibia's ISO alpha-2 code, not an unknown placeholder: the
    // country filter must keep working for Namibia while n/a / unknown are
    // still normalized away.
    let (service, _store, _searches, _resolves) = fixture();
    let mut port = HostPort::new(AgentApplication(Arc::new(service)));

    let namibia = read(
        &mut port,
        "application_admin_boundary_search",
        json!({"query": "Windhoek", "country_code": "NA"}),
    );
    assert_eq!(namibia["count"], 1, "{namibia}");
    assert_eq!(namibia["matched_count"], 1, "{namibia}");
    assert_eq!(namibia["candidates"][0]["country_code"], "NA");

    for stripped in ["n/a", "unknown", "all", "?"] {
        let upper = read(
            &mut port,
            "application_admin_boundary_search",
            json!({"query": "Windhoek", "country_code": stripped}),
        );
        assert_eq!(
            upper["count"], 2,
            "{stripped} must be normalized away, not applied as a filter: {upper}"
        );
        assert_eq!(upper["matched_count"], 2, "{upper}");
    }
}

#[test]
fn genuine_invalid_codes_and_all_placeholder_inputs_are_rejected() {
    // Non-placeholder invalid codes keep the strict provider validation;
    // all-placeholder inputs must not silently resolve to a default search.
    let (service, _store, searches, _resolves) = fixture();
    let mut port = HostPort::new(AgentApplication(Arc::new(service)));

    for bad in ["4200", "abc123", "4200001"] {
        let input = json!({"province": "湖北", "provider_object_id": bad});
        let error = port
            .read("application_admin_boundary_search", &input)
            .err()
            .unwrap_or_else(|| panic!("{bad} must be rejected"));
        assert_eq!(error, ErrorClass::InvalidParameters, "{bad}");
    }
    assert_eq!(
        searches.load(Ordering::SeqCst),
        0,
        "invalid codes must be rejected before any service call"
    );

    let all_placeholder = json!({"provider_object_id": "?"});
    let error = port
        .read("application_admin_boundary_search", &all_placeholder)
        .err()
        .expect("all-placeholder input must be rejected");
    assert_eq!(error, ErrorClass::InvalidParameters);
    assert_eq!(
        searches.load(Ordering::SeqCst),
        0,
        "rejected input must not reach the service"
    );
}

#[test]
fn ambiguous_free_text_cannot_bind_but_an_exact_candidate_can() {
    let (service, _store, searches, resolves) = fixture();
    let mut port = HostPort::new(AgentApplication(Arc::new(service)));

    let error = port
        .submit(
            "application_set_working_aoi",
            &json!({"admin_code": "Springfield"}),
        )
        .err()
        .expect("ambiguous free text must not silently select the first candidate");
    assert_eq!(error, ErrorClass::InvalidParameters);
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    assert_eq!(resolves.load(Ordering::SeqCst), 0);
    assert_eq!(
        read(&mut port, "application_working_aoi", json!({}))["state"],
        "none"
    );

    let bound = port
        .submit(
            "application_set_working_aoi",
            &json!({"admin_code": "nominatim:relation:2"}),
        )
        .unwrap()
        .summary;
    assert_eq!(bound["state"], "working");
    assert_eq!(
        bound["display_name"],
        "Springfield, Missouri, United States"
    );
    assert_eq!(resolves.load(Ordering::SeqCst), 1);
}
