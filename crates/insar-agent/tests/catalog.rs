use insar_agent::catalog::{catalog, credential_categories, validate};
use serde_json::json;
use std::collections::HashSet;

#[test]
fn catalog_read_tools_are_safe_registered_and_tier_zero() {
    let catalog = catalog();
    assert_eq!(catalog.schema_version, 1);
    validate(&catalog).unwrap();
    let expected: HashSet<&str> = [
        "application_service_readiness",
        "application_provider_capabilities",
        "application_working_aoi",
        "application_workbench_page",
        "application_download_task_page",
        "application_download_task_event_page",
        "credential_status",
        "application_list_sources",
        "application_account_session_statuses",
        "application_task_overview",
        "application_batch_page",
        "application_search_progress",
        "application_admin_boundary_search",
        "application_gis_raster_inspect",
        "application_coordinate_convert",
        "application_scan_local_directory",
    ]
    .into_iter()
    .collect();
    let commands: HashSet<_> = catalog
        .tools
        .iter()
        .filter(|tool| tool.effect == "read")
        .map(|tool| tool.target_command.as_str())
        .collect();
    assert_eq!(
        commands, expected,
        "only registered read-only commands belong in the catalog read tier"
    );
    let tiers: Vec<_> = catalog
        .tools
        .iter()
        .filter(|tool| tool.effect != "read")
        .map(|tool| (tool.tool_id.as_str(), tool.confirmation.as_str()))
        .collect();
    assert_eq!(
        tiers,
        [
            ("update_download_task", "plan_confirm"),
            ("search_start", "disclose"),
            ("create_task", "plan_confirm"),
            ("task_action", "plan_confirm"),
            ("working_aoi_set", "disclose"),
            ("export_local_table", "plan_confirm"),
            ("write_local_document", "plan_confirm"),
            ("export_spatial_vector", "plan_confirm"),
        ]
    );
    for tool in catalog.tools.iter().filter(|tool| tool.effect == "read") {
        assert!(
            !tool.job.is_empty(),
            "each operator must serve a data preparation job"
        );
        assert_eq!(tool.effect, "read");
        assert_eq!(tool.confirmation, "none");
        assert!(!tool.evidence.is_empty());
    }
}

#[test]
fn rejects_unregistered_credential_and_write_commands() {
    for command in [
        "credential_reveal",
        "credential_save_cdse",
        "application_update_download_task",
        "ui_smoke_test",
    ] {
        let mut changed = catalog();
        changed.tools[0].target_command = command.into();
        assert!(validate(&changed).is_err(), "{command}");
    }
    let mut changed = catalog();
    changed.tools[0].effect = "commit".into();
    assert!(validate(&changed).is_err());
    let mut changed = catalog();
    changed.tools[0].confirmation = "plan_confirm".into();
    assert!(validate(&changed).is_err());
}

#[test]
fn credential_projection_drops_all_secret_and_identity_fields() {
    let projected = credential_categories(
        &json!({"cdse":"configured", "usgs":"none", "earthdata":"login:private-user", "token":"test-secret-not-real", "earthdata_input":{"password":"test-secret-not-real"}}),
    );
    assert_eq!(projected["cdse"], "ready");
    assert_eq!(projected["usgs"], "failed");
    assert_eq!(projected["earthdata"], "ready");
    let unavailable =
        credential_categories(&json!({"cdse":"unavailable","earthdata":"incomplete"}));
    assert_eq!(
        unavailable["cdse"], "failed",
        "unavailable keyring is not ready"
    );
    assert_eq!(
        unavailable["earthdata"], "failed",
        "half-configured login is not ready"
    );
    let serialized = projected.to_string();
    assert!(!serialized.contains("private-user"));
    assert!(!serialized.contains("test-secret"));
}

#[test]
fn catalog_targets_match_desktop_command_registration() {
    let registrations = include_str!("../../../src-tauri/src/lib.rs");
    let functions = include_str!("../../../src-tauri/src/commands.rs");
    for tool in catalog().tools {
        assert!(functions.contains(&format!("fn {}(", tool.target_command)));
        if matches!(
            tool.tool_id.as_str(),
            "export_local_table" | "write_local_document" | "export_spatial_vector"
        ) {
            assert_eq!(tool.effect, "commit");
            assert_eq!(tool.confirmation, "plan_confirm");
            assert!(
                !registrations.contains(&format!("commands::{},", tool.target_command)),
                "filesystem exports must not have a direct Tauri bypass"
            );
        } else {
            assert!(registrations.contains(&format!("commands::{},", tool.target_command)));
        }
    }
}

/// A1 §3.1 floor that no permission mode changes: the catalog has no tool
/// that runs an arbitrary command, deletes downloaded results or the Store,
/// or changes account credentials. Checked by tool id, target command and
/// description, against the catalog snapshot below.
#[test]
fn no_tool_runs_commands_deletes_results_or_the_store_or_writes_credentials() {
    let catalog = catalog();
    let ids: Vec<&str> = catalog.tools.iter().map(|t| t.tool_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "service_readiness",
            "capabilities_get",
            "working_aoi_get",
            "workbench_page",
            "task_page",
            "task_event_page",
            "credential_readiness",
            "update_download_task",
            "source_list",
            "account_readiness",
            "task_overview",
            "batch_page",
            "search_progress",
            "search_start",
            "create_task",
            "task_action",
            "admin_boundary_search",
            "local_raster_inspect",
            "coordinate_convert",
            "working_aoi_set",
            "scan_local_directory",
            "export_local_table",
            "write_local_document",
            "export_spatial_vector",
        ],
        "a new tool must be reviewed against the permission-mode floor"
    );
    let forbidden_words = [
        "shell",
        "exec",
        "command",
        "script",
        "process",
        "spawn",
        "terminal",
        "delete",
        "remove",
        "erase",
        "wipe",
        "purge",
        "drop",
        "unlink",
        "store_reset",
        "login",
        "logout",
        "password",
        "credential_save",
        "credential_clear",
        "credential_reveal",
        "secret",
        "token",
        "netrc",
    ];
    for tool in &catalog.tools {
        let id = tool.tool_id.to_ascii_lowercase();
        let target = tool.target_command.to_ascii_lowercase();
        let description = tool.description.to_ascii_lowercase();
        for word in forbidden_words {
            assert!(
                !id.contains(word) && !target.contains(word),
                "{}: {word}",
                tool.tool_id
            );
            assert!(!description.contains(word), "{}: {word}", tool.tool_id);
        }
        // Credential tools may only report categories.
        if id.contains("credential") || target.contains("credential") {
            assert_eq!(tool.effect, "read", "{}", tool.tool_id);
            assert_eq!(tool.redaction, ["credential_category"], "{}", tool.tool_id);
        }
    }
    // The task action vocabulary has no delete: archive keeps the task.
    let action = catalog
        .tools
        .iter()
        .find(|t| t.tool_id == "task_action")
        .unwrap();
    assert!(action.description.contains("archive"));
    for word in ["delete", "remove"] {
        assert!(!action.description.to_ascii_lowercase().contains(word));
    }
}

#[test]
fn rejects_invalid_redirect_to_targets_in_capability_boundaries() {
    let base = catalog();
    validate(&base).expect("embedded catalog should pass boundary validation");

    for invalid_target in ["nonexistent_tool", "", "   ", "service_readiness"] {
        let mut changed = base.clone();
        // service_readiness is index 0; redirecting to itself or an unknown id must fail.
        changed.tools[0].capability_boundaries.not_supported[0].redirect_to =
            invalid_target.to_owned();
        let err = validate(&changed).expect_err(&format!(
            "redirect_to='{invalid_target}' must fail validation"
        ));
        assert!(
            matches!(err, insar_agent::catalog::CatalogError::Invalid(_)),
            "unexpected error variant: {err}"
        );
    }

    for reserved in insar_agent::catalog::RESERVED_REDIRECT_TARGETS {
        let mut changed = base.clone();
        changed.tools[0].capability_boundaries.not_supported[0].redirect_to =
            (*reserved).to_owned();
        validate(&changed).expect("reserved redirect_to keyword must pass validation");
    }

    let mut bad_cred = base.clone();
    bad_cred.tools[0]
        .capability_boundaries
        .requires_credentials
        .push("cdse=secret".to_owned());
    assert!(
        validate(&bad_cred).is_err(),
        "credential key containing '=' must be rejected"
    );
}

#[test]
fn llm_description_appends_do_not_use_for_clauses_deterministically() {
    let catalog = catalog();
    let search_start = catalog
        .tools
        .iter()
        .find(|t| t.tool_id == "search_start")
        .expect("search_start tool exists");

    let first = search_start.llm_description();
    let second = search_start.llm_description();
    assert_eq!(first, second, "description assembly must be deterministic");
    assert!(first.starts_with(search_start.description.trim()));

    for entry in &search_start.capability_boundaries.not_supported {
        let expected_clause = format!(
            "DO NOT USE FOR: {} -> use {}",
            entry.scenario, entry.redirect_to
        );
        assert!(
            first.contains(&expected_clause),
            "missing expected clause '{expected_clause}' in '{first}'"
        );
    }

    let mut without_boundaries = search_start.clone();
    without_boundaries
        .capability_boundaries
        .not_supported
        .clear();
    assert_eq!(
        without_boundaries.llm_description(),
        without_boundaries.description.trim()
    );
}

fn execution_mode_slug(mode: insar_agent::catalog::ExecutionMode) -> &'static str {
    // Exhaustive: a new variant fails to compile here until it is accounted
    // for, and the set equality below then forces the schema and generated
    // TypeScript bindings to match it.
    match mode {
        insar_agent::catalog::ExecutionMode::SyncRead => "sync_read",
        insar_agent::catalog::ExecutionMode::AsyncJob => "async_job",
        insar_agent::catalog::ExecutionMode::LocalInspect => "local_inspect",
        insar_agent::catalog::ExecutionMode::RemoteMcp => "remote_mcp",
    }
}

#[test]
fn generated_capability_execution_modes_match_the_rust_enum() {
    use insar_agent::catalog::ExecutionMode;
    let generated = insar_agent::catalog::CAPABILITY_EXECUTION_MODES;
    let mut rust: Vec<&str> = [
        execution_mode_slug(ExecutionMode::SyncRead),
        execution_mode_slug(ExecutionMode::AsyncJob),
        execution_mode_slug(ExecutionMode::LocalInspect),
        execution_mode_slug(ExecutionMode::RemoteMcp),
    ]
    .to_vec();
    let mut generated_sorted: Vec<&str> = generated.to_vec();
    rust.sort_unstable();
    generated_sorted.sort_unstable();
    assert_eq!(
        rust, generated_sorted,
        "ExecutionMode variants and the generated CAPABILITY_EXECUTION_MODES must be equal sets"
    );
    // Every generated mode deserializes into the enum and serializes back.
    for mode in generated {
        let parsed: ExecutionMode = serde_json::from_value(json!(mode))
            .unwrap_or_else(|err| panic!("execution mode '{mode}' must map to the enum: {err}"));
        assert_eq!(
            execution_mode_slug(parsed),
            *mode,
            "execution mode '{mode}' must round-trip through the enum"
        );
        assert_eq!(
            serde_json::to_value(parsed).expect("enum should serialize"),
            json!(mode)
        );
    }
}

#[test]
fn runtime_tool_boundaries_are_declared_and_consistent() {
    use insar_agent::catalog::catalog;
    let catalog = catalog();
    let runtime_ids: HashSet<&str> = catalog
        .runtime_tools
        .iter()
        .map(|tool| tool.tool_id.as_str())
        .collect();
    let catalog_ids: HashSet<&str> = catalog
        .tools
        .iter()
        .map(|tool| tool.tool_id.as_str())
        .collect();
    for expected in [
        "propose_plan",
        "ask_user_question",
        "map_workspace_action",
        "goal_manifest",
        "gee_catalog_search",
        "gee_dataset_advisor",
        "gee_export_preflight",
        "gee_check_availability",
        "gee_cloud_analyze",
        "gee_chunked_download",
        "gee_script_inspect",
        "gee_quota_status",
        "toolset_activate",
        "gis_toolchains_status",
        "gis_local_process",
        "gis_external_execute",
        "geo_vector_prepare",
        "geo_vector_inspect_tile",
        "geo_vector_vectorize",
        "skill_read",
        "nisar_subset_preflight",
        "nisar_create_subset_task",
        "global_disaster_search",
        "aoi_validate_boundary",
        "open_geodata_query",
        "web_search",
        "web_fetch",
        "insar_project_inspect_qc",
        "insar_preflight_local_dinsar",
        "insar_preflight_local_sbas",
        "insar_project_create_or_configure",
        "insar_run_local_dinsar",
        "insar_run_local_sbas_and_mintpy",
        "insar_push_result_to_map",
        "geo_compute",
        "remote_compute_list_profiles",
        "remote_compute_preflight",
        "remote_compute_poll_slurm",
        "remote_compute_submit_slurm",
        "remote_compute_cancel_slurm",
        "remote_compute_pullback_results",
        "open_science_discover",
        "open_science_query_vector",
        "open_science_materialize",
        "egms_discover",
        "egms_materialize",
    ] {
        assert!(
            runtime_ids.contains(expected),
            "{expected} must declare boundaries"
        );
    }
    assert_eq!(runtime_ids.len(), 46);
    for id in [
        "remote_compute_list_profiles",
        "remote_compute_preflight",
        "remote_compute_poll_slurm",
        "remote_compute_submit_slurm",
        "remote_compute_cancel_slurm",
        "remote_compute_pullback_results",
        "open_science_discover",
        "open_science_query_vector",
        "open_science_materialize",
    ] {
        let desc = insar_agent::catalog::runtime_llm_description(id, "fallback");
        assert_ne!(desc, "fallback", "missing runtime_llm_description for {id}");
        assert!(
            desc.contains("DO NOT USE FOR: "),
            "runtime tool {id} description missing DO NOT USE FOR: {desc}"
        );
    }
    for tool in &catalog.runtime_tools {
        assert!(
            !tool.capability_boundaries.not_supported.is_empty(),
            "{} must declare at least one negative boundary",
            tool.tool_id
        );
        for entry in &tool.capability_boundaries.not_supported {
            assert_ne!(
                entry.redirect_to, tool.tool_id,
                "{} redirects to itself",
                tool.tool_id
            );
            assert!(
                catalog_ids.contains(entry.redirect_to.as_str())
                    || runtime_ids.contains(entry.redirect_to.as_str())
                    || insar_agent::catalog::RESERVED_REDIRECT_TARGETS
                        .contains(&entry.redirect_to.as_str()),
                "{}: unknown redirect {}",
                tool.tool_id,
                entry.redirect_to
            );
        }
    }
    // The generated runtime id list mirrors the catalog contract exactly.
    let mut generated = insar_agent::catalog::RUNTIME_TOOL_IDS.to_vec();
    let mut declared: Vec<&str> = runtime_ids.iter().copied().collect();
    generated.sort_unstable();
    declared.sort_unstable();
    assert_eq!(generated, declared);
    // Dynamic connectors inherit the declared default remote MCP policy.
    assert_eq!(
        insar_agent::catalog::capability_boundaries("mcp__anything__at_all"),
        Some(catalog.remote_mcp_default_boundaries.clone())
    );
}

#[test]
fn boundary_scenarios_are_unique_by_code_and_never_self_redirect() {
    use insar_agent::catalog::catalog;
    let catalog = catalog();
    for tool in &catalog.tools {
        let mut codes = HashSet::new();
        for entry in &tool.capability_boundaries.not_supported {
            assert_ne!(
                entry.redirect_to, tool.tool_id,
                "{} must never redirect to itself",
                tool.tool_id
            );
            if let Some(code) = &entry.code {
                assert!(
                    codes.insert(code.clone()),
                    "{}: duplicate code {code}",
                    tool.tool_id
                );
            }
        }
    }
    // The three runtime guardrails read their text and redirect target from
    // the catalog declaration instead of hard-coding a copy.
    let async_search =
        insar_agent::catalog::boundary_scenario("search_start", "SYNC_SEARCH_ASYNC_PRODUCT")
            .expect("search_start declares the async-product scenario");
    // Both search_start and propose_plan name the manual desktop workflow:
    // create_task needs a frozen batch and propose_plan cannot order plan-only
    // products, so neither is a valid redirect target.
    assert_eq!(async_search.redirect_to, "manual_workflow");
    assert_ne!(async_search.redirect_to, "create_task");
    assert_ne!(async_search.redirect_to, "propose_plan");
    let propose_plan_async =
        insar_agent::catalog::boundary_scenario("propose_plan", "SYNC_SEARCH_ASYNC_PRODUCT");
    let propose_plan_manual = insar_agent::catalog::capability_boundaries("propose_plan")
        .expect("propose_plan declares boundaries")
        .not_supported
        .into_iter()
        .find(|entry| entry.redirect_to == "manual_workflow")
        .expect("propose_plan redirects async orders to the manual workflow");
    assert!(propose_plan_async.is_none());
    assert!(propose_plan_manual.scenario.contains("async-delivery"));
    assert!(insar_agent::catalog::boundary_scenario(
        "search_start",
        "NON_SENTINEL1_BURST_OPERATION"
    )
    .is_some());
    for tool_id in [
        "local_raster_inspect",
        "scan_local_directory",
        "gis_local_process",
        "gis_external_execute",
        "mcp__any__connector",
    ] {
        assert!(
            insar_agent::catalog::boundary_scenario(tool_id, "LOCAL_INSPECT_REMOTE_URL").is_some(),
            "{tool_id} must declare the remote-URL boundary"
        );
    }
    // Credential tokens are lower snake_case only (no `cdse=secret`-style
    // smuggling) and a malformed token fails validation.
    for token in ["cdse", "earthdata", "opentopography"] {
        assert!(token.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
    }
    let mut bad = catalog.clone();
    bad.tools[0]
        .capability_boundaries
        .requires_credentials
        .push("CDSE".to_owned());
    assert!(
        validate(&bad).is_err(),
        "uppercase credential token must fail"
    );
    let mut bad_space = catalog.clone();
    bad_space.tools[0]
        .capability_boundaries
        .requires_credentials
        .push("cdse secret".to_owned());
    assert!(
        validate(&bad_space).is_err(),
        "whitespace credential token must fail"
    );
    let mut self_redirect = catalog.clone();
    let own_id = self_redirect.runtime_tools[0].tool_id.clone();
    self_redirect.runtime_tools[0]
        .capability_boundaries
        .not_supported
        .push(insar_agent::catalog::NotSupportedScenario {
            scenario: "looping back to itself".to_owned(),
            redirect_to: own_id,
            reason: None,
            code: None,
        });
    assert!(
        validate(&self_redirect).is_err(),
        "a tool redirecting to itself must fail validation"
    );
}

/// The boundary clauses the model reads must stay sendable: a description is
/// part of the request body, so it has to pass the run-record/outbound fence.
#[test]
fn every_model_facing_boundary_description_passes_safe_value() {
    use insar_agent::catalog::catalog;
    let sampled = catalog();
    for tool in &sampled.tools {
        let description = tool.llm_description();
        assert_eq!(
            insar_agent::run::safe_value(&json!(description))
                .unwrap_or_else(|err| panic!("{}: {err}", tool.tool_id)),
            json!(description),
            "{}",
            tool.tool_id
        );
    }
    for tool in &sampled.runtime_tools {
        let description = insar_agent::catalog::runtime_llm_description(
            &tool.tool_id,
            "base runtime tool description",
        );
        assert!(
            description.contains("DO NOT USE FOR: "),
            "{} must advertise its boundaries",
            tool.tool_id
        );
        assert_eq!(
            insar_agent::run::safe_value(&json!(description))
                .unwrap_or_else(|err| panic!("{}: {err}", tool.tool_id)),
            json!(description),
            "{}",
            tool.tool_id
        );
    }
    let mcp = insar_agent::catalog::runtime_llm_description(
        "mcp__demo__connector",
        "base connector description",
    );
    assert_eq!(
        insar_agent::run::safe_value(&json!(mcp)).expect("mcp default boundaries stay safe"),
        json!(mcp)
    );
}
