use insar_agent::{
    executor::{ErrorClass, ReadContext, ToolPort},
    host::{HostPort, UnifiedApplication},
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

struct FakeService(Arc<AtomicUsize>);
impl UnifiedApplication for FakeService {
    fn application_service_readiness(&self) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"status":"store_ready"}))
    }
    fn application_provider_capabilities(&self) -> Result<Value, ErrorClass> {
        Ok(json!({"summary":"fixture"}))
    }
    fn application_working_aoi(&self) -> Result<Value, ErrorClass> {
        Ok(json!({
            "state":"active","source_kind":"drawn","display_name":"工作区",
            "bbox":[100.0,30.0,101.0,31.0],"crs":"EPSG:4326",
            "geometry":{"type":"Polygon","coordinates":[[[100.0,30.0],[101.0,30.0],[101.0,31.0],[100.0,31.0],[100.0,30.0]]]}
        }))
    }
    fn application_workbench_page(&self, _: u64, _: u64) -> Result<Value, ErrorClass> {
        Ok(json!({"search_batch_id":"batch-1","count":1}))
    }
    fn application_download_task_page(&self, _: &str, _: u64, _: u64) -> Result<Value, ErrorClass> {
        Ok(json!({"task_id":"task-1","status":"paused"}))
    }
    fn application_download_task_event_page(&self, _: &str, _: u64) -> Result<Value, ErrorClass> {
        Ok(json!({"task_id":"task-1","event_ids":["event-1"]}))
    }
    fn application_credential_categories(&self) -> Result<Value, ErrorClass> {
        Ok(json!({"cdse":"configured","token":"not-a-real-secret"}))
    }
    fn application_list_sources(&self) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!([]))
    }
    fn application_search_start(
        &self,
        _: &str,
        _: &Value,
        _: &str,
        _: &Value,
        _: &Value,
        _: &str,
    ) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }
    fn application_search_progress(&self, _: &str) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }
    fn application_batch_page(
        &self,
        _: &str,
        _: u64,
        _: u32,
        _: u32,
        _: Option<&[String]>,
    ) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }
    fn application_create_task(
        &self,
        _: &str,
        _: u64,
        _: &[String],
        _: &Value,
    ) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }
    fn application_task_action(
        &self,
        task_id: &str,
        revision: u64,
        action: &str,
        event_id: &str,
    ) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"task_id":task_id,"revision":revision + 1,"action":action,"event":event_id}))
    }
    fn application_update_download_task(&self, _: &Value) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }
    fn application_task_event_state(
        &self,
        task_id: &str,
        event_id: &str,
    ) -> Result<Option<Value>, ErrorClass> {
        Ok(Some(json!({"task_id":task_id,"last_event_id":event_id})))
    }
    fn application_task_overview(&self) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    }
    fn application_account_session_statuses(&self) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!([
            {"provider":"cdse","state":"logged_in"},
            {"provider":"earthdata","state":"credentials_missing","username":"private-user"},
            {"provider":"Bad Provider","state":"logged_in"},
            {"provider":"usgs","state":"secret:leak"}
        ]))
    }
    fn application_admin_boundary_search(&self, input: &Value) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let query = input.get("query").and_then(Value::as_str).unwrap_or("");
        if query == "林芝市" {
            return Ok(json!({
                "ok": true,
                "provider": "datav",
                "count": 1,
                "matched_count": 1,
                "selection_required": false,
                "candidates": [{
                    "admin_code": "datav:540400",
                    "name": "林芝市",
                    "display_name": "西藏自治区 / 林芝市",
                    "level": "city",
                    "admin_level": "city",
                    "provider": "datav",
                    "provider_object_id": "540400",
                    "source": "datav_local_gazetteer",
                    "bbox": [92.161753, 27.561021, 98.753098, 30.672784],
                }],
            }));
        }
        Ok(json!({
            "query": query,
            "items": [{
                "admin_code": "datav:510000",
                "boundary_id": "datav:510000",
                "provider": "datav",
                "provider_object_id": "510000",
                "display_name": "四川省",
                "level": "province",
                "admin_level": "province",
                "parent": null,
                "parent_status": "not_provided",
                "source": "DataV areas_v3",
                "attribution": "DataV.GeoAtlas",
                "cache_status": "miss",
                "bbox": [97.35, 26.05, 108.55, 34.32]
            }]
        }))
    }
    fn application_local_raster_inspect(&self, path: &Path) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let format = if path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("tif"))
        {
            "GTiff"
        } else {
            "PNG"
        };
        Ok(json!({
            "ok": true,
            "format": format,
            "size_bytes": 1234,
            "width": 10,
            "height": 20,
            "band_count": 1,
            "band_dtypes": ["Byte"],
            "crs": {"status": "unknown", "value": null},
            "runtime": {"status": "available"},
            "limitations": ["local_read_only", "metadata_only"]
        }))
    }
    fn application_coordinate_convert(&self, input: &Value) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let same_crs = input.get("source_crs") == input.get("target_crs");
        Ok(json!({
            "ok": true,
            "method": if same_crs { "identity_same_crs" } else { "proj_crs_to_crs" },
            "basis": if same_crs {
                json!({"same_crs": true, "ballpark": false, "epoch_used": false})
            } else {
                json!({
                    "operation_name": "test non-ballpark operation",
                    "operation_accuracy_m": 0.5,
                    "ballpark": false,
                    "epoch_used": false,
                    "proj_version": "9.6.2",
                    "runtime_id": "test-runtime",
                    "runtime_manifest_sha256": "0".repeat(64),
                    "area_of_use": {
                        "west_lon_degree": -180.0,
                        "south_lat_degree": -90.0,
                        "east_lon_degree": 180.0,
                        "north_lat_degree": 90.0
                    }
                })
            },
            "input": {"longitude": 116.4, "latitude": 31.8, "axis_order": "lon_lat"},
            "output": {"longitude": 116.4, "latitude": 31.8, "axis_order": "lon_lat", "formatted": "116.40000, 31.80000"},
            "requested_precision_m": 1.0,
            "operation_accuracy_m": if same_crs { 0.0 } else { 0.5 },
            "ballpark": false,
            "epoch_used": false
        }))
    }
    fn application_preview_working_aoi_set(&self, input: &Value) -> Result<Value, ErrorClass> {
        self.application_set_working_aoi(input)
    }
    fn application_set_working_aoi(&self, input: &Value) -> Result<Value, ErrorClass> {
        self.0.fetch_add(1, Ordering::SeqCst);
        if input.get("clear") == Some(&json!(true)) {
            return Ok(json!({"state": "none"}));
        }
        Ok(json!({
            "state": "active",
            "source_kind": "china_admin",
            "display_name": "四川省",
            "bbox": [97.35, 26.05, 108.55, 34.32],
            "crs": "EPSG:4326",
            "geometry": {
                "type": "MultiPolygon",
                "coordinates": [[[[97.35, 26.05], [108.55, 26.05], [108.55, 34.32], [97.35, 34.32], [97.35, 26.05]]]]
            }
        }))
    }
}

#[test]
fn registered_readiness_uses_only_bounded_read_service_and_not_arbitrary_commands() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut port = HostPort::new(FakeService(Arc::clone(&calls)));
    let observed = port
        .read("application_service_readiness", &json!({}))
        .unwrap();
    assert_eq!(observed.summary, json!({"category":"ready"}));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(port.read("shell_exec", &json!({})).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn credential_host_projection_never_leaks_identity_or_non_category_fields() {
    let mut port = HostPort::new(FakeService(Arc::new(AtomicUsize::new(0))));
    let summary = port.read("credential_status", &json!({})).unwrap().summary;
    assert_eq!(summary["cdse"], "ready");
    assert!(summary.get("token").is_none());
    assert!(!summary.to_string().contains("not-a-real-secret"));
}

#[test]
fn host_read_does_not_export_unbounded_provider_payload_as_agent_summary() {
    let mut port = HostPort::new(FakeService(Arc::new(AtomicUsize::new(0))));
    let value = port
        .read("application_provider_capabilities", &json!({}))
        .unwrap();
    assert_eq!(value.summary, json!({"summary":"fixture"}));
    assert!(
        !value.observed_at.is_empty(),
        "observation timestamp must not be unknown"
    );
}

#[test]
fn spatial_vector_input_accepts_exactly_one_of_batch_or_features() {
    let batch = json!({"batch_id": "batch-1", "filename": "scenes", "format": "kml"});
    assert_eq!(
        insar_agent::host::input_problem("export_spatial_vector", &batch),
        None
    );

    let features = json!({
        "filename": "scenes", "format": "kml",
        "features": [{"type": "Feature", "geometry": {"type": "Point", "coordinates": [100.0, 30.0]}, "properties": {}}]
    });
    assert_eq!(
        insar_agent::host::input_problem("export_spatial_vector", &features),
        None
    );

    let mut both = features.clone();
    both["batch_id"] = json!("batch-1");
    assert_eq!(
        insar_agent::host::input_problem("export_spatial_vector", &both).as_deref(),
        Some(
            "batch_id and features cannot be given together; use batch_id alone or features alone"
        )
    );

    let neither = json!({"filename": "scenes", "format": "kml"});
    assert!(insar_agent::host::input_problem("export_spatial_vector", &neither).is_some());
}

#[test]
fn host_refuses_read_arguments_that_executor_would_have_rejected() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut port = HostPort::new(FakeService(Arc::clone(&calls)));
    assert!(port
        .read("application_service_readiness", &json!({"unreviewed":1}))
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn c1_methods_are_reachable_only_through_catalog_tier_and_bounded_input() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut port = HostPort::new(FakeService(Arc::clone(&calls)));
    // Plan-tier and disclosed commands never run on the read path, and
    // unbounded arguments or unknown commands never reach the service.
    for command in [
        "application_search_start",
        "application_create_task",
        "application_task_action",
        "shell_exec",
    ] {
        assert!(port.read(command, &json!({})).is_err(), "{command}");
        assert!(port.submit(command, &json!({})).is_err(), "{command}");
    }
    assert!(port.submit("application_list_sources", &json!({})).is_err());
    assert!(port
        .read(
            "application_batch_page",
            &json!({"batch_id":"b","revision":0,"page":0,"page_size":500})
        )
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    for (command, input) in [
        ("application_list_sources", json!({})),
        ("application_task_overview", json!({})),
        (
            "application_batch_page",
            json!({"batch_id":"b","revision":0,"page":0,"page_size":20}),
        ),
        ("application_search_progress", json!({"request_id":"r-1"})),
    ] {
        port.read(command, &input)
            .unwrap_or_else(|_| panic!("{command}"));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    let action = port
        .submit(
            "application_task_action",
            &json!({"task_id":"task-1","revision":3,"action":"pause","event_id":"ev-1"}),
        )
        .unwrap();
    assert_eq!(action.summary["revision"], 4);
    assert_eq!(action.summary["event"], "ev-1");
    let created = port
        .submit(
            "application_create_task",
            &json!({"batch_id":"b","revision":0,"item_ids":["i-1"],"options":{"concurrency":1},"event_id":"ev-2"}),
        )
        .unwrap();
    assert!(created.summary.is_object());
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    assert_eq!(
        port.task_state("task-1", "ev-1").unwrap().unwrap()["last_event_id"],
        "ev-1"
    );
}

#[test]
fn account_readiness_exports_fixed_categories_only() {
    let mut port = HostPort::new(FakeService(Arc::new(AtomicUsize::new(0))));
    let summary = port
        .read("application_account_session_statuses", &json!({}))
        .unwrap()
        .summary;
    assert_eq!(
        summary,
        json!({"cdse":"logged_in","earthdata":"credentials_missing","usgs":"service_unavailable"})
    );
    assert!(!summary.to_string().contains("private-user"));
}

#[test]
fn local_paths_in_service_pages_are_masked_instead_of_failing_the_read() {
    let mut port = HostPort::new(FakeService(Arc::new(AtomicUsize::new(0))));
    let page = port
        .read(
            "application_download_task_page",
            &json!({"task_id":"task-1","page_index":0,"page_size":10}),
        )
        .unwrap();
    assert_eq!(page.summary["task_id"], "task-1");
    let masked = insar_agent::host::sanitize(
        &json!({"destination":"C:\\Users\\me\\out.zip","url":"https://h/x?sig=1","api_key":"k","n":2}),
    );
    assert_eq!(
        masked,
        json!({"destination":"[local]","url":"https://h/x","n":2})
    );
}

#[test]
fn working_aoi_read_returns_bbox_and_reference_not_the_geometry() {
    let mut port = HostPort::new(FakeService(Arc::new(AtomicUsize::new(0))));
    let summary = port
        .read("application_working_aoi", &json!({}))
        .unwrap()
        .summary;
    assert!(!summary.to_string().contains("coordinates"), "{summary}");
    assert_eq!(summary["local_ref"], "working_aoi");
    assert_eq!(summary["state"], "active");
    assert_eq!(summary["display_name"], "工作区");
    assert_eq!(summary["bbox"], json!([100.0, 30.0, 101.0, 31.0]));
    assert!(summary["area_km2"].as_f64().unwrap() > 9000.0);
}

/// The provider contract's `$defs`, the source of the plan input types.
fn contract_defs() -> Value {
    let contract: Value = serde_json::from_str(include_str!(
        "../../../contracts/v3/provider-contract.schema.json"
    ))
    .unwrap();
    contract["$defs"].clone()
}
fn keys(value: &Value) -> std::collections::BTreeSet<String> {
    value
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}
/// What the host freezes for each plan tool: the schema's required fields,
/// the host-minted ones and the host defaults (aoi_name from the area
/// reference, filters `{}`).
fn frozen_sample(tool_id: &str) -> Value {
    match tool_id {
        "search_start" => json!({
            "resource_id": "science.sentinel-1.standard.v1",
            "aoi": {"type": "Polygon", "coordinates": [[[100.0, 30.0], [101.0, 30.0], [101.0, 31.0], [100.0, 30.0]]]},
            "aoi_name": "区域", "filters": {}, "request_id": "plan-1-0"}),
        "create_task" => json!({"batch_id": "batch-a", "revision": 0, "item_ids": ["A"],
            "options": {"layout": "direct", "concurrency": 1}, "event_id": "plan-1-0"}),
        "task_action" => json!({"task_id": "task-a", "revision": 0, "action": "pause",
            "event_id": "plan-1-0"}),
        "update_download_task" => json!({"task_id": "task-a", "expected_revision": 0,
            "command": {"kind": "pause_task", "item_ids": []}, "event_id": "plan-1-0",
            "occurred_at": "2026-10-27T00:00:00Z"}),
        "working_aoi_set" => json!({"admin_code": "510000"}),
        "export_local_table" => json!({"filename": "scenes", "format": "csv", "columns": ["scene"],
            "rows": [["S1A"]], "event_id": "plan-1-0"}),
        "write_local_document" => {
            json!({"filename": "report", "format": "md", "content": "# Report",
            "event_id": "plan-1-0"})
        }
        "export_spatial_vector" => json!({"filename": "footprints", "format": "geojson",
            "features": {"type": "FeatureCollection", "features": []}, "event_id": "plan-1-0"}),
        other => panic!("no sample for {other}"),
    }
}
fn plan_tools() -> Vec<insar_agent::catalog::Tool> {
    insar_agent::catalog::catalog()
        .tools
        .into_iter()
        .filter(|tool| tool.confirmation != "none")
        .collect()
}

/// The hand-written schema the model sees is bound to the contract: its
/// fields plus the host-minted ones are exactly the input type's fields,
/// and its enums are the contract's.
#[test]
fn each_plan_input_schema_matches_its_contract_input_type() {
    let defs = contract_defs();
    let mut without_def = Vec::new();
    for tool in plan_tools() {
        let schema = insar_agent::host::plan_input_schema(&tool.tool_id)
            .unwrap_or_else(|| panic!("{} has no plan schema", tool.tool_id));
        let mut offered = keys(&schema["properties"]);
        offered.extend(
            insar_agent::host::host_filled(&tool.tool_id)
                .iter()
                .map(|field| (*field).to_owned()),
        );
        let Some(def) = defs.get(&tool.input_ref) else {
            without_def.push(tool.input_ref.clone());
            continue;
        };
        let contract_keys = keys(&def["properties"]);
        offered.retain(|field| contract_keys.contains(field));
        for field in insar_agent::host::host_filled(&tool.tool_id) {
            if contract_keys.contains(*field) {
                offered.insert((*field).to_owned());
            }
        }
        assert_eq!(offered, contract_keys, "{}", tool.tool_id);
    }
    // These input types are Rust-only (host.rs / local_files.rs); when the
    // contract gains them this list shrinks and the loop above compares them.
    without_def.sort();
    assert_eq!(
        without_def,
        [
            "AgentCreateTaskInput",
            "AgentExportTableInput",
            "AgentExportVectorInput",
            "AgentTaskActionInput",
            "AgentWriteDocumentInput",
        ]
    );
    let update = insar_agent::host::plan_input_schema("update_download_task").unwrap();
    let command = &update["properties"]["command"];
    assert_eq!(
        command["properties"]["kind"]["enum"],
        defs["TaskStateCommandKind"]["enum"]
    );
    assert_eq!(
        keys(&command["properties"]),
        keys(&defs["StoreTaskCommand"]["properties"])
    );
    assert_eq!(command["properties"]["item_ids"]["items"]["minLength"], 1);
    let create = insar_agent::host::plan_input_schema("create_task").unwrap();
    assert_eq!(
        create["properties"]["options"]["properties"]["layout"]["enum"],
        defs["DownloadLayout"]["enum"]
    );
    let search = insar_agent::host::plan_input_schema("search_start").unwrap();
    assert_eq!(
        keys(&search["properties"]["time_range"]["properties"]),
        keys(&defs["TimeRange"]["properties"])
    );
}

/// An input built from the schema's required fields (plus what the host
/// fills) passes the host's own gate; without any one required field it
/// does not.
#[test]
fn a_plan_input_needs_exactly_its_required_fields() {
    for tool in plan_tools() {
        let tool_id = tool.tool_id.as_str();
        let schema = insar_agent::host::plan_input_schema(tool_id).unwrap();
        let sample = frozen_sample(tool_id);
        let allowed = {
            let mut allowed = keys(&schema["properties"]);
            allowed.extend(
                insar_agent::host::host_filled(tool_id)
                    .iter()
                    .map(|f| (*f).to_owned()),
            );
            allowed
        };
        assert!(keys(&sample).is_subset(&allowed), "{tool_id}: {sample}");
        assert_eq!(
            insar_agent::host::input_problem(tool_id, &sample),
            None,
            "{tool_id}"
        );
        let required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field.as_str().unwrap())
            .collect();
        if tool_id == "working_aoi_set" {
            assert!(required.is_empty(), "{tool_id}");
            assert!(
                insar_agent::host::input_problem(tool_id, &json!({})).is_some(),
                "{tool_id} accepted an empty input"
            );
            continue;
        }
        assert!(!required.is_empty(), "{tool_id}");
        for field in required {
            let mut without = sample.clone();
            assert!(
                without.as_object_mut().unwrap().remove(field).is_some(),
                "{tool_id}: sample lacks {field}"
            );
            assert!(
                insar_agent::host::input_problem(tool_id, &without).is_some(),
                "{tool_id} accepted an input without {field}"
            );
        }
    }
}

/// W3g: a create_task names the message's directory only as a reference
/// (or a literal string, which stays model_suggested). The description is
/// plain text: it is also returned inside a refusal result, where a quoted
/// fragment would be escaped and read as a local path.
#[test]
fn create_task_output_root_offers_the_message_dir_reference_in_plain_text() {
    let create = insar_agent::host::plan_input_schema("create_task").unwrap();
    let root = &create["properties"]["options"]["properties"]["output_root"];
    assert_eq!(root["anyOf"][0], json!({"type": "string"}));
    assert_eq!(
        root["anyOf"][1]["properties"]["ref"]["enum"],
        json!([insar_agent::message_dir::REF])
    );
    assert_eq!(root["anyOf"][1]["required"], json!(["ref"]));
    let description = root["description"].as_str().unwrap();
    assert!(description.contains("message_dir"), "{description}");
    assert!(!description.contains('"'), "{description}");
}

#[test]
fn admin_boundary_search_and_working_aoi_set_respect_tier_and_geometry_redaction() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut port = HostPort::new(FakeService(Arc::clone(&calls)));
    assert!(port
        .submit(
            "application_admin_boundary_search",
            &json!({"query": "四川省"})
        )
        .is_err());
    assert!(port
        .read(
            "application_set_working_aoi",
            &json!({"admin_code": "510000"})
        )
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let candidates = port
        .read(
            "application_admin_boundary_search",
            &json!({"query": "四川省", "limit": 5}),
        )
        .unwrap();
    assert_eq!(candidates.summary["items"][0]["admin_code"], "datav:510000");
    assert_eq!(candidates.summary["items"][0]["provider"], "datav");
    assert_eq!(candidates.summary["items"][0]["source"], "DataV areas_v3");
    assert_eq!(
        candidates.summary["items"][0]["parent_status"],
        "not_provided"
    );

    let bound = port
        .submit(
            "application_set_working_aoi",
            &json!({"admin_code": "datav:510000"}),
        )
        .unwrap()
        .summary;
    assert!(!bound.to_string().contains("coordinates"), "{bound}");
    assert_eq!(bound["local_ref"], "working_aoi");
    assert_eq!(bound["state"], "active");
    assert_eq!(bound["display_name"], "四川省");
    assert_eq!(bound["bbox"], json!([97.35, 26.05, 108.55, 34.32]));
    assert!(bound["area_km2"].as_f64().unwrap() > 100_000.0);
    assert_eq!(bound["aoi_guard"]["status"], "oversized_warning");
    assert!(bound["aoi_guard"]["warning_zh"]
        .as_str()
        .is_some_and(|w| w.contains("km²")));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn city_bbox_candidate_without_geometry_does_not_falsely_trip_oversized_warning() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut port = HostPort::new(FakeService(calls));
    let res = port
        .read(
            "application_admin_boundary_search",
            &json!({"query": "林芝市", "limit": 5}),
        )
        .unwrap();
    let cand = &res.summary["candidates"][0];
    assert_eq!(cand["area_source"], "bbox_upper_bound");
    assert!(cand["area_km2"].as_f64().unwrap() > 200_000.0);
    assert!(
        cand.get("aoi_guard").is_none(),
        "city candidate without polygon must not falsely emit oversized_warning: {cand}"
    );
}

#[test]
fn local_raster_inspect_uses_typed_host_path_and_never_accepts_model_paths() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut port = HostPort::new(FakeService(Arc::clone(&calls)));
    let context = ReadContext {
        message_file: Some(PathBuf::from("fixture.tif")),
    };
    let result = port
        .read_with_context("application_gis_raster_inspect", &json!({}), &context)
        .unwrap();
    assert_eq!(result.summary["format"], "GTiff");
    assert_eq!(result.summary["crs"]["status"], "unknown");
    assert!(!result.summary.to_string().contains("fixture.tif"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    assert!(port
        .read_with_context(
            "application_gis_raster_inspect",
            &json!({}),
            &ReadContext::default()
        )
        .is_err());
    assert!(port
        .read_with_context(
            "application_gis_raster_inspect",
            &json!({"source": "fixture.tif"}),
            &context
        )
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn coordinate_convert_uses_bounded_input_and_explicit_crs_contract() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut port = HostPort::new(FakeService(Arc::clone(&calls)));
    let input = json!({
        "coordinate": ["116.4", "31.8"],
        "format": "dd",
        "source_crs": "EPSG:4326",
        "source_axis_order": "lon_lat",
        "target_crs": "EPSG:4326",
        "target_axis_order": "lon_lat",
        "requested_precision_m": 1.0
    });
    let result = port.read("application_coordinate_convert", &input).unwrap();
    assert_eq!(result.summary["method"], "identity_same_crs");
    assert_eq!(result.summary["ballpark"], false);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let mut invalid = input.clone();
    invalid["requested_precision_m"] = json!(0.0);
    assert!(port
        .read("application_coordinate_convert", &invalid)
        .is_err());
    let mut unknown = input;
    unknown["pipeline"] = json!("+proj=noop");
    assert!(port
        .read("application_coordinate_convert", &unknown)
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn working_aoi_schema_requires_an_exact_search_candidate() {
    let schema = insar_agent::host::plan_input_schema("working_aoi_set").unwrap();
    let description = schema["properties"]["admin_code"]["description"]
        .as_str()
        .unwrap();
    assert!(description.contains("精确 admin_code"), "{description}");
    assert!(description.contains("不要猜测编码"), "{description}");
}

#[test]
fn search_start_plan_schema_documents_sentinel1_land_polarizations_in_plain_text() {
    let search = insar_agent::host::plan_input_schema("search_start").unwrap();
    let description = search["properties"]["filters"]["description"]
        .as_str()
        .unwrap();
    assert!(description.contains("VV"), "{description}");
    assert!(description.contains("VV+VH"), "{description}");
    assert!(description.contains("HH"), "{description}");
    assert!(description.contains("单极化"), "{description}");
    assert!(!description.contains('"'), "{description}");
}

struct EnrichedReadinessService;
impl UnifiedApplication for EnrichedReadinessService {
    fn application_service_readiness(&self) -> Result<Value, ErrorClass> {
        Ok(json!({
            "contract": "application_service_readonly_v1",
            "status": "store_ready",
            "store_schema_version": 6,
            "credential_presence": [
                {
                    "provider_id": "asf_earthdata",
                    "auth_mode": "bearer_token",
                    "configured": true,
                    "source": "keyring",
                    "missing_fields": []
                }
            ],
            "upstream_status": [
                {
                    "provider_id": "asf_earthdata",
                    "status": "degraded",
                    "banner_summary": "Scheduled maintenance",
                    "status_page_url": "https://search.asf.alaska.edu/",
                    "checked_at_utc": "2026-12-22T00:00:00Z"
                }
            ]
        }))
    }
    fn application_provider_capabilities(&self) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_working_aoi(&self) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_workbench_page(&self, _: u64, _: u64) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_download_task_page(&self, _: &str, _: u64, _: u64) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_download_task_event_page(&self, _: &str, _: u64) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_credential_categories(&self) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_list_sources(&self) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_search_start(
        &self,
        _: &str,
        _: &Value,
        _: &str,
        _: &Value,
        _: &Value,
        _: &str,
    ) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_search_progress(&self, _: &str) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_batch_page(
        &self,
        _: &str,
        _: u64,
        _: u32,
        _: u32,
        _: Option<&[String]>,
    ) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_create_task(
        &self,
        _: &str,
        _: u64,
        _: &[String],
        _: &Value,
    ) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_task_action(
        &self,
        _: &str,
        _: u64,
        _: &str,
        _: &str,
    ) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_update_download_task(&self, _: &Value) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_task_overview(&self) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_account_session_statuses(&self) -> Result<Value, ErrorClass> {
        Err(ErrorClass::Unsupported)
    }
    fn application_task_event_state(&self, _: &str, _: &str) -> Result<Option<Value>, ErrorClass> {
        Ok(None)
    }
}

#[test]
fn service_readiness_keeps_the_closed_agent_category_projection() {
    let mut port = HostPort::new(EnrichedReadinessService);
    let observed = port
        .read("application_service_readiness", &json!({}))
        .unwrap();
    // The application readiness payload carries sanitized credential presence
    // and upstream status, but the agent-facing `AgentReadinessOutput` contract
    // is closed to `category`, so those diagnostics never enter an agent trace.
    assert_eq!(observed.summary, json!({"category": "ready"}));
    assert!(observed.summary.get("credential_presence").is_none());
    assert!(observed.summary.get("upstream_status").is_none());
}

#[test]
fn spatial_vector_input_handles_use_working_aoi_and_mutual_exclusion() {
    let working = json!({"use_working_aoi": true, "filename": "honghe_aoi", "format": "geojson"});
    assert_eq!(
        insar_agent::host::input_problem("export_spatial_vector", &working),
        None
    );

    let with_features = json!({
        "use_working_aoi": true,
        "filename": "honghe_aoi",
        "format": "geojson",
        "features": [{"type": "Feature", "geometry": {"type": "Point", "coordinates": [103.0, 23.0]}, "properties": {}}]
    });
    assert!(
        insar_agent::host::input_problem("export_spatial_vector", &with_features)
            .as_deref()
            .is_some_and(|msg| msg.contains("use_working_aoi") && msg.contains("features"))
    );

    let with_batch = json!({
        "use_working_aoi": true,
        "filename": "honghe_aoi",
        "format": "geojson",
        "batch_id": "batch-1"
    });
    assert!(
        insar_agent::host::input_problem("export_spatial_vector", &with_batch)
            .as_deref()
            .is_some_and(|msg| msg.contains("use_working_aoi") && msg.contains("batch_id"))
    );

    let dir = std::env::temp_dir().join(format!(
        "eostage-host-working-aoi-export-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let dir_str = dir.to_string_lossy().to_string();

    let calls = Arc::new(AtomicUsize::new(0));
    let mut port = HostPort::new(FakeService(Arc::clone(&calls)));
    let input = json!({
        "use_working_aoi": true,
        "filename": "honghe_host",
        "format": "geojson",
        "output_dir": dir_str,
        "event_id": "evt-1"
    });

    // Missing working_aoi in SubmitContext -> rejected cleanly
    assert_eq!(
        port.submit_with_context(
            "application_export_spatial_vector",
            &input,
            &insar_agent::executor::SubmitContext::default(),
        )
        .err(),
        Some(ErrorClass::InvalidParameters)
    );

    // Bound working_aoi in SubmitContext -> exported cleanly
    let aoi = json!({
        "state": "active",
        "display_name": "红河州",
        "geojson": {
            "type": "Polygon",
            "coordinates": [[[102.0, 22.5], [104.0, 22.5], [104.0, 24.5], [102.0, 24.5], [102.0, 22.5]]]
        }
    });
    let outcome = port
        .submit_with_context(
            "application_export_spatial_vector",
            &input,
            &insar_agent::executor::SubmitContext {
                batch_items: None,
                working_aoi: Some(&aoi),
            },
        )
        .unwrap();
    assert_eq!(outcome.summary["ok"], json!(true));
    assert_eq!(outcome.summary["export"]["feature_count"], json!(1));
    assert_eq!(outcome.summary["export"]["format"], json!("geojson"));

    let _ = std::fs::remove_dir_all(&dir);
}
