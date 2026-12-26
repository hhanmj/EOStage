// Compatibility entry point for the historical regression contract. The
// single-host assertions live in `single_host_boundary.rs`; keeping this thin
// include preserves existing governance references without restoring the old
// dual-runtime command surface.
include!("single_host_boundary.rs");

#[test]
fn vector_aoi_import_command_and_native_window_drop_are_registered() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("valid Tauri config");
    for (command, signature) in [
        ("application_aoi_import", "pub fn application_aoi_import"),
        (
            "application_aoi_normalize",
            "pub async fn application_aoi_normalize",
        ),
    ] {
        assert!(commands.contains(signature));
        assert!(shell.contains(&format!("commands::{command}")));
    }
    assert_eq!(config["app"]["windows"][0]["dragDropEnabled"], true);
    assert!(shell.contains("tauri::WindowEvent::DragDrop"));
    assert!(shell.contains("\"workbench:file-drop\""));
}

fn nearest_tauri_command_attribute<'a>(source: &'a str, command: &str) -> &'a str {
    let function = format!("pub fn {command}");
    let async_function = format!("pub async fn {command}");
    let function_start = source
        .find(&function)
        .or_else(|| source.find(&async_function))
        .expect("typed command exists");
    let prefix = &source[..function_start];
    let attribute_start = prefix
        .rfind("#[tauri::command")
        .expect("Tauri command attribute exists");
    let attribute_end = source[attribute_start..]
        .find(']')
        .map(|offset| attribute_start + offset + 1)
        .expect("Tauri command attribute closes");
    &source[attribute_start..attribute_end]
}

#[test]
fn blocking_search_commands_are_dispatched_off_the_tauri_main_thread() {
    let commands = include_str!("../src/commands.rs");
    let command = "application_catalog_search_and_freeze";
    assert_eq!(
        nearest_tauri_command_attribute(commands, command),
        "#[tauri::command]",
        "{command} must expose an explicit async wrapper"
    );
    let function_start = commands
        .find(&format!("pub async fn {command}"))
        .expect("catalogue search command is async");
    let body = &commands[function_start..];
    assert!(
        body.find("tauri::async_runtime::spawn_blocking")
            .is_some_and(|offset| offset < 1_000),
        "{command} must move reqwest::blocking work outside the Tokio worker"
    );

    for command in [
        "application_catalog_intent_search_and_freeze",
        "application_sar_search_and_freeze",
        "application_sar_background_count",
        "application_admin_boundary_search",
        "application_admin_boundary_resolve",
        "application_aoi_normalize",
    ] {
        assert_eq!(
            nearest_tauri_command_attribute(commands, command),
            "#[tauri::command]",
            "{command} must expose the async command wrapper"
        );
        let function_start = commands
            .find(&format!("pub async fn {command}"))
            .expect("async typed command exists");
        let body = &commands[function_start..];
        assert!(
            body.find("tauri::async_runtime::spawn_blocking")
                .is_some_and(|offset| offset < 1_000),
            "{command} must move blocking provider work off the Tauri main thread"
        );
    }

    for control in [
        "application_core_restore",
        "application_workbench_page",
        "application_cancel_request",
    ] {
        assert_eq!(
            nearest_tauri_command_attribute(commands, control),
            "#[tauri::command]",
            "{control} must retain its existing bounded synchronous contract"
        );
    }
}

#[test]
fn burst_safe_commands_are_typed_async_registered_and_argument_aligned() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    for command in [
        "insar_burst_safe_probe",
        "insar_burst_safe_export",
        "insar_burst_safe_validate",
        "insar_burst_safe_cancel",
    ] {
        let function_start = commands
            .find(&format!("pub async fn {command}"))
            .unwrap_or_else(|| panic!("{command} is async"));
        let body = &commands[function_start..];
        let next_command = body.find("#[tauri::command]").unwrap_or(body.len());
        let body = &body[..next_command];
        assert!(body.contains("validate_application_window(&window)?"));
        assert!(body.contains("tauri::async_runtime::spawn_blocking("));
        assert!(shell.contains(&format!("commands::{command}")));
    }
    assert!(commands.contains("extract_cdp_arg(args, \"run_key\", \"runKey\")"));
    assert!(commands.contains("serde_json::json!({ \"cancelled\": cancelled })"));
}

#[test]
fn task_historical_context_commands_are_typed_and_registered() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    for command in [
        "application_load_task_source_batch_page",
        "application_append_task_from_source_batch",
        "application_create_task_from_historical_source_batch",
        "application_create_burst_asset_task",
        "application_plan_s1_burst_safe",
        "application_append_burst_asset_task",
        "application_create_historical_burst_asset_task",
        "application_scan_local_directory",
        "application_read_local_file_preview",
        "application_open_local_file",
        "application_reveal_local_file",
    ] {
        assert!(
            commands.contains(&format!("pub fn {command}"))
                || commands.contains(&format!("pub async fn {command}")),
            "{command} must expose a typed Tauri boundary"
        );
        assert!(
            shell.contains(&format!("commands::{command}")),
            "{command} must be registered in the one Tauri host"
        );
    }
    let read_start = commands
        .find("application_load_task_source_batch_page")
        .expect("task source read command exists");
    let read_signature = &commands[read_start..read_start + 420];
    assert!(read_signature.contains("StoreTaskSourceBatchPageRequest"));
    assert!(!read_signature.contains("expected_revision"));
}

#[test]
fn sar_download_policy_commands_are_typed_and_registered() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    for command in [
        "application_get_sar_download_policy_settings",
        "application_save_sar_download_policy_settings",
    ] {
        assert!(commands.contains(&format!("pub fn {command}")));
        assert!(shell.contains(&format!("commands::{command}")));
    }
    assert!(commands.contains("settings: SarDownloadPolicySettings"));
}

#[test]
fn agent_local_file_tools_are_typed_and_exports_have_no_direct_registration() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    for command in [
        "application_scan_local_directory",
        "application_read_local_file_preview",
        "application_open_local_file",
        "application_reveal_local_file",
    ] {
        assert!(
            commands.contains(&format!("pub async fn {command}")),
            "{command} must expose a typed Tauri boundary"
        );
        assert!(
            shell.contains(&format!("commands::{command}")),
            "{command} must be registered in the one Tauri host"
        );
    }
    for command in [
        "application_export_local_table",
        "application_write_local_document",
        "application_export_spatial_vector",
    ] {
        assert!(
            commands.contains(&format!("pub async fn {command}")),
            "{command} must retain its typed implementation"
        );
        assert!(
            !shell.contains(&format!("commands::{command}")),
            "{command} must only execute through the Agent approved-plan/session boundary"
        );
    }
    // The sandboxed writers never touch a shell or an interpreter.
    for forbidden in [
        "std::process::Command",
        "Command::new(\"sh\")",
        "Command::new(\"python",
    ] {
        let scan = commands
            .find("pub async fn application_scan_local_directory")
            .and_then(|start| commands.get(start..start + 900));
        assert!(
            !scan.is_some_and(|body| body.contains(forbidden)),
            "scan_local_directory must stay pure std::fs: {forbidden}"
        );
    }
    assert!(commands.contains("validate_local_file_action_target"));
    // The OS open/reveal helpers live in their own module (like external_url),
    // so the typed command adapters never own a process spawn.
    assert!(commands.contains("crate::local_file_actions::open_local_file"));
    assert!(commands.contains("crate::local_file_actions::reveal_local_file"));
    assert!(commands.contains("crate::local_file_actions::read_local_file_preview"));
    assert!(shell.contains("mod local_file_actions;"));
}

#[test]
fn explicit_agent_workbench_batch_import_is_typed_and_registered() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    assert!(commands.contains("pub async fn agent_import_workbench_batch"));
    assert!(commands.contains("session_import_workbench_batch(&session_id, request)"));
    assert!(commands.contains("request: crate::agent::AgentImportWorkbenchBatchRequest"));
    assert!(shell.contains("commands::agent_import_workbench_batch"));
    assert_eq!(
        nearest_tauri_command_attribute(commands, "agent_import_workbench_batch"),
        "#[tauri::command]"
    );
}

#[test]
fn direct_nisar_subset_command_is_typed_async_and_registered() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    let application = include_str!("../src/application.rs");
    let command = "application_create_nisar_subset_task_from_scenes_v2";
    assert_eq!(
        nearest_tauri_command_attribute(commands, command),
        "#[tauri::command]"
    );
    let body = commands
        .split("pub async fn application_create_nisar_subset_task_from_scenes_v2")
        .nth(1)
        .unwrap();
    assert!(body.contains("validate_application_window(&window)?"));
    assert!(body.contains("tauri::async_runtime::spawn_blocking"));
    assert!(body.contains("NisarCreateSubsetTaskFromScenesV2Request"));
    assert!(body.contains("map_err(application_error)"));
    assert!(shell.contains(&format!("commands::{command}")));
    assert!(application.contains("pub fn create_nisar_subset_task_from_scenes_v2"));
}

#[test]
fn external_urls_use_the_registered_native_os_opener() {
    let commands = include_str!("../src/commands.rs");
    let external_url = include_str!("../src/external_url.rs");
    let shell = include_str!("../src/lib.rs");
    assert!(commands.contains("pub fn application_open_external_url"));
    assert!(commands.contains("crate::external_url::open_in_default_browser(normalized)"));
    assert!(commands.contains("normalized.starts_with(\"https://\")"));
    assert!(commands.contains("normalized.starts_with(\"http://\")"));
    assert!(external_url.contains("url.dll,FileProtocolHandler"));
    assert!(external_url.contains("std::process::Command::new"));
    assert!(shell.contains("mod external_url;"));
    assert!(shell.contains("commands::application_open_external_url"));
}

#[test]
fn local_burst_to_safe_commands_are_typed_async_and_registered() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    let local_file_actions = include_str!("../src/local_file_actions.rs");
    for command in [
        "application_plan_local_s1_burst_safe",
        "application_reconstruct_local_s1_burst_safe",
    ] {
        assert_eq!(
            nearest_tauri_command_attribute(commands, command),
            "#[tauri::command]",
            "{command} must expose the async command wrapper"
        );
        let function_start = commands
            .find(&format!("pub async fn {command}"))
            .expect("typed command exists");
        let body = &commands[function_start..];
        assert!(
            body.find("validate_application_window(&window)?")
                .is_some_and(|offset| offset < 400),
            "{command} must validate the calling application window first"
        );
        assert!(
            body.find("tauri::async_runtime::spawn_blocking")
                .is_some_and(|offset| offset < 1_000),
            "{command} must move Burst scanning and .SAFE assembly off the Tauri main thread"
        );
        assert!(
            shell.contains(&format!("commands::{command}")),
            "{command} must be registered in the one Tauri host"
        );
    }
    // The reconstruction command records every directory it just verified so the
    // renderer can reveal it through the host-validated folder opener.
    let reconstruct_start = commands
        .find("pub async fn application_reconstruct_local_s1_burst_safe")
        .expect("reconstruct command exists");
    let reconstruct_body = &commands[reconstruct_start..reconstruct_start + 2_400];
    assert!(reconstruct_body.contains("VerifiedLocalOutputDirectories"));
    assert!(reconstruct_body.contains("created_safe_dirs"));
    // The workbench folder opener is a typed, registered command backed by a
    // host-side directory validator, never a raw renderer-provided path.
    assert_eq!(
        nearest_tauri_command_attribute(commands, "application_reveal_local_directory"),
        "#[tauri::command]"
    );
    assert!(commands.contains("pub async fn application_reveal_local_directory"));
    assert!(shell.contains("commands::application_reveal_local_directory"));
    for name in [
        "application_stat_local_files",
        "application_generate_file_thumbnail",
        "application_preview_file_artifact",
        "application_open_local_file_with",
        "application_save_local_file_as",
        "application_copy_local_file_path",
        "application_copy_local_files_to_clipboard",
        "application_open_local_dir_in_terminal",
    ] {
        assert_eq!(
            nearest_tauri_command_attribute(commands, name),
            "#[tauri::command]"
        );
        let sig = format!("pub async fn {name}");
        let start = commands
            .find(&sig)
            .unwrap_or_else(|| panic!("missing command {name}"));
        let body = &commands[start..(start + 1_200).min(commands.len())];
        assert!(
            body.contains("validate_application_window(&window)?"),
            "{name} must guard window origin"
        );
        assert!(
            body.contains("spawn_blocking"),
            "{name} must offload blocking I/O / OS calls"
        );
        assert!(
            shell.contains(&format!("commands::{name}")),
            "{name} must be registered in lib.rs"
        );
    }
    assert!(commands.contains("validate_local_directory_action_target"));
    assert!(local_file_actions.contains("pub fn validate_local_directory_action_target"));
    assert!(local_file_actions.contains("pub fn reveal_local_directory"));
    assert!(local_file_actions.contains("pub struct VerifiedLocalOutputDirectories"));
    assert!(shell.contains("VerifiedLocalOutputDirectories::default()"));
    // The workspace fence for the Agent tools fails closed.
    let agent = include_str!("../src/agent.rs");
    assert!(agent.contains("fn local_burst_safe_authorized_roots"));
    assert!(agent.contains("fn canonicalize_existing_ancestor"));
    assert!(agent.contains("summarize_local_burst_safe_plan_for_agent"));
    assert!(agent.contains("summarize_local_burst_safe_reconstruct_for_agent"));
}

#[test]
fn windows_nsis_bundle_config_preserves_release_artifact_and_upgrade_continuity() {
    let raw_conf = include_str!("../tauri.conf.json");
    let config: serde_json::Value =
        serde_json::from_str(raw_conf).expect("tauri.conf.json must remain strict RFC 8259 JSON");
    assert_eq!(config["productName"], "EOStage");
    assert_eq!(config["identifier"], "org.eostage.desktop");
    // Keep bundle.publisher unset so NSIS MANUFACTURER stays stable across v0.1.2+ upgrades
    // (`Software\eostage\EOStage`) and avoids empty `_?=` uninstall directory arguments.
    assert!(
        config["bundle"].get("publisher").is_none(),
        "bundle.publisher must stay aligned with identifier-derived manufacturer for upgrade continuity"
    );
    let nsis = &config["bundle"]["windows"]["nsis"];
    assert_eq!(nsis["installMode"], "currentUser");
    assert_eq!(nsis["displayLanguageSelector"], false);
    assert_eq!(nsis["compression"], "lzma");
    assert_eq!(nsis["installerHooks"], "windows/nsis-hooks.nsh");
    let langs = nsis["languages"].as_array().expect("nsis.languages array");
    assert!(langs.iter().any(|v| v.as_str() == Some("SimpChinese")));
    assert!(langs.iter().any(|v| v.as_str() == Some("English")));

    let hooks = include_str!("../windows/nsis-hooks.nsh");
    assert!(hooks.contains("!macro NSIS_HOOK_PREINSTALL"));
    assert!(hooks.contains("!macroend"));
}

#[test]
fn local_burst_l2_commands_are_typed_async_registered_and_spawn_blocking() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    for command in [
        "insar_preflight_local_burst_ifg",
        "insar_run_local_burst_ifg",
        "insar_preflight_local_sbas_stack",
        "insar_run_local_sbas_stack",
        "insar_cancel_local_sbas_stack",
    ] {
        let function_start = commands
            .find(&format!("pub async fn {command}"))
            .unwrap_or_else(|| panic!("{command} is async"));
        let body = &commands[function_start..];
        let next_command = body.find("#[tauri::command]").unwrap_or(body.len());
        let body = &body[..next_command];
        assert!(body.contains("validate_application_window(&window)?"));
        assert!(body.contains("tauri::async_runtime::spawn_blocking("));
        assert!(shell.contains(&format!("commands::{command}")));
    }
}

#[test]
fn agent_session_artifact_hydration_command_and_contract_boundary() {
    let shell = include_str!("../src/lib.rs");
    let commands = include_str!("../src/commands.rs");
    let schema = include_str!("../../contracts/v3/provider-contract.schema.json");
    let session = include_str!("../../crates/insar-agent/src/session.rs");

    assert!(shell.contains("commands::agent_read_session_artifact"));
    assert!(commands.contains("pub async fn agent_read_session_artifact("));
    assert!(commands.contains("crate::gee_cloud_suite::load_session_gee_artifact("));
    assert!(commands.contains("\"agent_read_session_artifact\" =>"));
    assert!(schema.contains("\"artifact_registered\""));
    assert!(schema.contains("\"artifact_id\""));
    assert!(schema.contains("\"artifact_kind\""));
    assert!(schema.contains("\"auto_focus\""));
    assert!(schema.contains("\"default_panel_tab\""));
    assert!(session.contains("\"action\": \"artifact_registered\""));
    assert!(session.contains("delete_session_artifacts_dir"));
    assert!(session.contains("remove_unreferenced_artifacts"));
}

#[test]
fn agent_cloud_audit_session_scope_cleanup_and_script_gate_boundary() {
    let geodata = include_str!("../src/geodata_tools.rs");
    let commands = include_str!("../src/commands.rs");
    let agent = include_str!("../src/agent.rs");
    let gee_mod = include_str!("../src/gee_cloud_suite/mod.rs");
    let session = include_str!("../../crates/insar-agent/src/session.rs");

    // P1-1 / card-driven executions bind session scope + originating seq.
    assert!(geodata.contains("GEE_SCRIPT_SUBMISSION_FORBIDDEN"));
    assert!(geodata.contains("pub session_id: Option<String>"));
    assert!(geodata.contains("pub origin_event_seq: Option<u64>"));
    assert!(geodata.contains("dispatch_gee_geodata_query_scoped("));
    assert!(commands.contains(".register_session_artifact_event("));
    assert!(commands.contains("origin_event_seq"));
    assert!(
        commands.contains("let creates_session_artifact = matches!("),
        "open_geodata_query must gate artifact_registered & rollback-delete to artifact-creating datasets"
    );
    let gate_start = commands
        .find("let creates_session_artifact = matches!(")
        .expect("creates_session_artifact exists");
    let gate_end = commands[gate_start..]
        .find("if creates_session_artifact {")
        .expect("if creates_session_artifact follows");
    let gate_block = &commands[gate_start..gate_start + gate_end];
    for creating in [
        "\"gee_cloud_analyze\"",
        "\"gee_map_tiles\"",
        "\"gee_chunked_download\"",
        "\"gee_download\"",
        "\"gee_script_execute\"",
    ] {
        assert!(gate_block.contains(creating), "missing {creating}");
    }
    for non_creating in [
        "\"gee_restyle_layer\"",
        "\"gee_probe_pixel\"",
        "\"gee_artifact_get\"",
    ] {
        assert!(
            !gate_block.contains(non_creating),
            "non-creating query {non_creating} must not register/delete session artifacts"
        );
    }
    assert!(session.contains("pub fn register_session_artifact_event("));
    assert!(session.contains("\"action\": \"artifact_registered\""));

    // P0-2 session artifact isolation + delete/truncate cache cleanup.
    assert!(geodata.contains("crate::gee_cloud_suite::is_safe_artifact_segment(sid)"));
    assert!(gee_mod.contains("dispatch_gee_geodata_query_scoped("));
    assert!(gee_mod.contains("fn store_artifact_for_scope("));
    assert!(gee_mod.contains("pub fn clear_session_artifact_cache("));
    assert!(commands.contains("crate::gee_cloud_suite::clear_session_artifact_cache(&session_id);"));
    assert!(agent.contains("dispatch_gee_geodata_query_scoped("));
    assert!(agent.contains("host_session_id.as_deref(),"));
    let loader_start = gee_mod
        .find("pub fn load_session_gee_artifact(")
        .expect("session loader exists");
    let loader_end = gee_mod[loader_start..]
        .find("pub fn clear_session_artifact_cache(")
        .expect("cache clear follows session loader");
    let loader = &gee_mod[loader_start..loader_start + loader_end];
    assert!(
        !loader.contains("gee_artifacts"),
        "session artifact loader must never fall back to the global gee_artifacts store"
    );
    assert!(
        !loader.contains("ARTIFACT_CACHE"),
        "session artifact loader must not resolve deleted/truncated artifacts from the cache"
    );

    // Round-2: geo_vector_prepare resolves downloaded GEE artifacts via the session store.
    let geo_vector = include_str!("../src/geo_vector_agent.rs");
    assert!(geo_vector.contains("load_session_gee_artifact(app_data_dir, sid, art_id)"));
    assert!(geo_vector.contains("GEE_ARTIFACT_INVALID_SESSION_ID"));
    assert!(agent.contains("host_session_scope_from_input(input)"));
    assert!(agent.contains("handle_geo_vector_prepare("));

    // Round-2: cross-turn card artifact event survives truncation via created_at_event_seq.
    assert!(session.contains("fn event_survives_truncate("));
    assert!(session.contains("event_survives_truncate(&event, before_seq)"));
    assert!(session.contains("fn attach_session_identity("));
    let executor = include_str!("../../crates/insar-agent/src/executor.rs");
    assert!(executor.contains("obj.remove(\"_eostage_session_id\");"));
    assert!(executor.contains("obj.remove(\"_eostage_run_id\");"));

    // Round-3 P2: card artifact registration rejects truncated origins and cleans up.
    assert!(session.contains("pub fn session_truncate_epoch("));
    assert!(session.contains("append_artifact_registration_event("));
    assert!(session.contains("return Err(HostError::Expired);"));
    assert!(commands.contains("host.session_truncate_epoch(host_sid)"));
    assert!(commands.contains("crate::gee_cloud_suite::remove_session_gee_artifact("));
    assert!(gee_mod.contains("pub fn remove_session_gee_artifact("));
}

#[test]
fn mcp_apps_commands_are_typed_registered_and_permission_gated() {
    let commands = include_str!("../src/commands.rs");
    let shell = include_str!("../src/lib.rs");
    let mcp_apps = include_str!("../src/mcp_apps.rs");
    let tauri_conf = include_str!("../tauri.conf.json");

    for command in [
        "application_mcp_list_resources",
        "application_mcp_read_ui_resource",
        "application_mcp_app_call_tool",
        "application_mcp_app_approve_tool",
        "application_mcp_app_unmount",
    ] {
        assert!(
            commands.contains(&format!("pub async fn {command}")),
            "{command} must expose a typed Tauri boundary"
        );
        assert!(
            shell.contains(&format!("commands::{command}")),
            "{command} must be registered in the one Tauri host"
        );
    }

    assert!(
        shell.contains(".manage(mcp_apps::McpAppHostState::default())"),
        "McpAppHostState must be managed by the Tauri host"
    );
    assert!(
        commands.contains("permission_mode_get("),
        "ui/call-tool command must read the session PermissionMode"
    );
    assert!(
        mcp_apps.contains("decide_with_cap_and_taint("),
        "MCP Apps host must route ui/call-tool through EOStage PermissionMode"
    );
    assert!(
        mcp_apps.contains("MCP_APP_CROSS_CONNECTOR_DENIED"),
        "MCP Apps host must enforce same-connector isolation"
    );
    let tauri_dev_conf = include_str!("../tauri.dev.conf.json");
    assert!(
        tauri_conf.contains("\"script-src\": [\"'self'\"]")
            && tauri_dev_conf.contains("\"script-src\": [\"'self'\"]"),
        "parent document script-src must remain strictly 'self'"
    );
    assert!(
        tauri_conf.contains("\"frame-src\": [\"'self'\", \"http://127.0.0.1:*\"]")
            && tauri_conf.contains("\"child-src\": [\"'self'\", \"http://127.0.0.1:*\"]")
            && tauri_dev_conf.contains("\"frame-src\": [\"'self'\", \"http://127.0.0.1:*\"]")
            && tauri_dev_conf.contains("\"child-src\": [\"'self'\", \"http://127.0.0.1:*\"]"),
        "tauri configs must allow isolated loopback MCP App sandbox frames"
    );
    assert!(
        mcp_apps.contains("/mcp-app-frame/")
            && mcp_apps.contains("Cache-Control: no-store")
            && mcp_apps.contains("X-Content-Type-Options: nosniff")
            && mcp_apps.contains("Referrer-Policy: no-referrer"),
        "MCP Apps host must serve sandbox HTML with independent loopback HTTP security headers"
    );
    assert!(
        tauri_conf.contains("\"object-src\": [\"'none'\"]")
            && tauri_conf.contains("\"form-action\": [\"'none'\"]")
            && tauri_conf.contains("\"frame-ancestors\": [\"'none'\"]"),
        "tauri.conf.json must preserve strict CSP restrictions"
    );
}
