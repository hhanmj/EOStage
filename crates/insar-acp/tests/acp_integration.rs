//! Offline pure-Rust integration & unit tests for `insar-acp` (zero network,
//! zero subscription, zero Python dependency; works on macOS, Linux, Windows).

use std::ffi::OsStr;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use insar_acp::*;
use serde_json::{json, Value};

fn send_json(stdout: &mut std::io::StdoutLock<'_>, val: &Value) {
    let _ = writeln!(stdout, "{val}");
    let _ = stdout.flush();
}

fn run_mock_agent(mode: &str) {
    if mode == "sleep60" {
        std::thread::sleep(Duration::from_secs(60));
        return;
    }

    {
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(
            stderr,
            "debug Authorization: Bearer super_secret_tok_999 api_key=\"sk_quoted_999\" token='tok_single_999' {{\"OPENAI_API_KEY\": \"sk-proj-json999\"}}"
        );
        // Emit >64 KiB single stderr line followed by a marker line to verify
        // stderr_loop drains oversize lines without closing ChildStderr.
        let huge = "X".repeat(STDERR_RING_BYTES + 4096);
        let _ = writeln!(stderr, "{huge}");
        let _ = writeln!(stderr, "after_oversize_stderr_ok");
        let _ = stderr.flush();
    }

    if let Ok(pid_file) = std::env::var("INSAR_ACP_MOCK_PID_FILE") {
        if let Ok(exe) = std::env::current_exe() {
            if let Ok(child) = std::process::Command::new(exe)
                .args([
                    "--exact",
                    "mock_agent_entrypoint",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("INSAR_ACP_MOCK_MODE", "sleep60")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                let _ = std::fs::write(pid_file, child.id().to_string());
            }
        }
    }

    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout);
    let _ = stdout.flush();

    let mut line = String::new();
    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let mid = msg.get("id").cloned().unwrap_or(Value::Null);
        match method {
            "initialize" => {
                if mode == "auth_required" {
                    send_json(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": mid,
                            "error": {"code": -32000, "message": "Please sign in"}
                        }),
                    );
                } else if mode == "bad_version" {
                    send_json(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": mid,
                            "result": {"protocolVersion": 99}
                        }),
                    );
                } else {
                    let _ = writeln!(stdout, "not-valid-json-noise");
                    let _ = stdout.flush();
                    send_json(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": mid,
                            "result": {
                                "protocolVersion": 1,
                                "agentInfo": {"name": "mock", "version": "1.0"},
                                "agentCapabilities": {"mcpCapabilities": {"http": true}},
                                "authMethods": null
                            }
                        }),
                    );
                }
            }
            "session/new" => {
                let servers = msg
                    .pointer("/params/mcpServers")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let bad_stdio = servers.iter().any(|s| {
                    s.as_object()
                        .is_some_and(|obj| obj.contains_key("command") && obj.contains_key("type"))
                });
                if bad_stdio {
                    send_json(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": mid,
                            "error": {"code": -32602, "message": "Stdio MCP server must not include type"}
                        }),
                    );
                } else {
                    send_json(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": mid,
                            "result": {"sessionId": "sess-1"}
                        }),
                    );
                }
            }
            "session/prompt" => {
                let txt = msg
                    .pointer("/params/prompt/0/text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if txt == "oversize" {
                    let payload = "A".repeat(MAX_ACP_LINE_BYTES + 32);
                    let _ = writeln!(
                        stdout,
                        "{{\"jsonrpc\":\"2.0\",\"id\":{mid},\"result\":\"{payload}\"}}"
                    );
                    let _ = stdout.flush();
                    continue;
                }
                if txt == "hang_cancel" {
                    std::thread::sleep(Duration::from_secs(10));
                    continue;
                }
                if txt == "stream_flood" {
                    for i in 0..620 {
                        send_json(
                            &mut stdout,
                            &json!({
                                "jsonrpc": "2.0",
                                "method": "session/update",
                                "params": {
                                    "sessionId": "sess-1",
                                    "update": {
                                        "sessionUpdate": "agent_message_chunk",
                                        "content": {"type": "text", "text": format!("chunk-{i}")}
                                    }
                                }
                            }),
                        );
                    }
                    // Send unsupported inbound request and verify client replies -32601.
                    send_json(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": "unsup-1",
                            "method": "fs/read_text_file",
                            "params": {"path": "README.md"}
                        }),
                    );
                    let mut reply_line = String::new();
                    let _ = reader.read_line(&mut reply_line);
                    let reply: Value = serde_json::from_str(reply_line.trim()).unwrap_or_default();
                    let err_code = reply
                        .pointer("/error/code")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let stop_reason = if err_code == -32601 {
                        "flood_and_32601_ok"
                    } else {
                        "bad_32601"
                    };
                    send_json(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": mid,
                            "result": {"stopReason": stop_reason}
                        }),
                    );
                    continue;
                }

                send_json(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "sess-1",
                            "update": {
                                "sessionUpdate": "agent_thought_chunk",
                                "content": {"type": "text", "text": "thinking..."}
                            }
                        }
                    }),
                );
                send_json(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "sess-1",
                            "update": {
                                "sessionUpdate": "tool_call",
                                "toolCallId": "tc-1",
                                "title": "Search",
                                "kind": "read",
                                "locations": null,
                                "content": [
                                    {"type": "diff", "path": "a.rs", "oldText": "x", "newText": "y"}
                                ]
                            }
                        }
                    }),
                );
                send_json(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "sess-1",
                            "update": {
                                "sessionUpdate": "available_commands_update",
                                "availableCommands": [{"name": "status", "description": "Show status"}]
                            }
                        }
                    }),
                );
                send_json(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": "perm-1",
                        "method": "session/request_permission",
                        "params": {
                            "sessionId": "sess-1",
                            "toolCall": {"toolCallId": "tc-1", "title": "Run", "kind": "execute"},
                            "options": [
                                {"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
                                {"optionId": "reject_once", "name": "Reject", "kind": "reject_once"}
                            ]
                        }
                    }),
                );
                let mut perm_line = String::new();
                if reader.read_line(&mut perm_line).unwrap_or(0) == 0 {
                    break;
                }
                let perm_val: Value = serde_json::from_str(perm_line.trim()).unwrap_or_default();
                let outcome = perm_val
                    .pointer("/result/outcome/outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                send_json(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": "sess-1",
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": format!("perm={outcome}")}
                            }
                        }
                    }),
                );
                send_json(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": mid,
                        "result": {"stopReason": "end_turn"}
                    }),
                );
            }
            "session/cancel" => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {}
        }
    }
}

#[test]
fn mock_agent_entrypoint() {
    let Ok(mode) = std::env::var("INSAR_ACP_MOCK_MODE") else {
        return;
    };
    run_mock_agent(&mode);
    std::process::exit(0);
}

#[test]
#[ignore = "helper entrypoint invoked by probe_adapter_with_fallback tests"]
fn mock_agent_legacy_ok() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--ignored")
        && args.iter().any(|a| a == "--quiet")
        && args.iter().any(|a| a == "--exact")
        && args.iter().any(|a| a == "mock_agent_legacy_ok")
        && args.iter().any(|a| a == "--nocapture")
        && args.iter().any(|a| a == "--test-threads=1")
    {
        run_mock_agent("normal");
        std::process::exit(0);
    }
}

fn mock_spec(mode: &str, pid_file: Option<&Path>) -> AcpProcessSpec {
    let exe = std::env::current_exe().expect("current_exe");
    let mut spec = AcpProcessSpec::new(
        exe,
        vec![
            "--exact".into(),
            "mock_agent_entrypoint".into(),
            "--nocapture".into(),
            "--test-threads=1".into(),
        ],
    );
    spec.env.push(("INSAR_ACP_MOCK_MODE".into(), mode.into()));
    if let Some(p) = pid_file {
        spec.env.push((
            "INSAR_ACP_MOCK_PID_FILE".into(),
            p.to_string_lossy().into_owned(),
        ));
    }
    spec
}

#[tokio::test]
async fn end_to_end_lifecycle_streaming_permission_cancel_and_cleanup() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (pid_file, ws) = (tmp.path().join("g.pid"), tmp.path().join("ws"));
    std::fs::create_dir_all(&ws).expect("ws");

    let (mut client, mut updates, mut inbound) =
        AcpClient::spawn(&mock_spec("normal", Some(&pid_file))).expect("spawn");
    let init = client.initialize("0.2.0").await.expect("init");
    assert_eq!(init.protocol_version, 1);
    assert!(init.agent_capabilities.mcp_capabilities.http);
    #[cfg(unix)]
    assert!(matches!(
        validate_session_cwd(Path::new("/")),
        Err(AcpError::InvalidCwd(_))
    ));

    let url = format!("{}://{}:{}/mcp", "http", "127.0.0.1", 9999);
    let sess = client
        .session_new(
            &ws,
            vec![
                McpServerConfig::Stdio {
                    name: "rs".into(),
                    command: "/usr/bin/true".into(),
                    args: vec![],
                    env: vec![NameValue {
                        name: "K".into(),
                        value: "V".into(),
                    }],
                },
                McpServerConfig::Http {
                    name: "h".into(),
                    url,
                    headers: vec![NameValue {
                        name: "X".into(),
                        value: "1".into(),
                    }],
                },
            ],
        )
        .await
        .expect("session/new must accept untagged Stdio MCP");
    assert_eq!(sess.session_id, "sess-1");

    let (p1, mut inbound) = tokio::join!(client.prompt("sess-1", "hi"), async {
        let req = inbound.recv().await.expect("perm req");
        assert_eq!(req.id, JsonRpcId::String("perm-1".into()));
        let parsed: RequestPermissionParams =
            serde_json::from_value(req.params.clone()).expect("perm params");
        validate_selected_option(&parsed, "allow_once").expect("valid option");
        assert!(validate_selected_option(&parsed, "nonexistent").is_err());
        client
            .respond_permission(req.id, &RequestPermissionResponse::selected("allow_once"))
            .await
            .expect("ok");
        inbound
    });
    assert_eq!(p1.expect("p1").stop_reason, "end_turn");

    let (mut thought, mut tool_diff, mut cmds, mut msg) = (false, false, false, false);
    while let Ok(ev) = updates.try_recv() {
        match ev.update {
            SessionUpdate::AgentThoughtChunk {
                content: ContentBlock::Text { text },
            } => thought |= text.contains("thinking"),
            SessionUpdate::ToolCall(tc) => {
                tool_diff |= tc.tool_call_id == "tc-1"
                    && tc
                        .content
                        .iter()
                        .any(|c| matches!(c, ToolCallContent::Diff { path, .. } if path == "a.rs"));
            }
            SessionUpdate::AvailableCommandsUpdate { available_commands } => {
                cmds |= available_commands.iter().any(|c| c.name == "status");
            }
            SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text { text },
            } => msg |= text == "perm=selected",
            _ => {}
        }
    }
    assert!(thought && tool_diff && cmds && msg);

    // P0-3: Stream >600 session/update chunks WITHOUT polling update_rx while
    // awaiting prompt(), plus verify immediate -32601 for unsupported inbound RPC.
    let flood = client
        .prompt("sess-1", "stream_flood")
        .await
        .expect("stream_flood must not deadlock");
    assert_eq!(flood.stop_reason, "flood_and_32601_ok");
    assert!(client.dropped_updates() > 0);
    while updates.try_recv().is_ok() {}

    let (guard, rx) = PendingPermissionGuard::new();
    drop(guard);
    assert_eq!(
        rx.await.expect("cancel").outcome,
        PermissionOutcome::Cancelled
    );

    let (p2, _) = tokio::join!(client.prompt("sess-1", "p2"), async {
        if let Some(req) = inbound.recv().await {
            let _ = client
                .respond_permission(req.id, &RequestPermissionResponse::cancelled())
                .await;
        }
    });
    assert_eq!(p2.expect("p2").stop_reason, "end_turn");

    tokio::time::sleep(Duration::from_millis(50)).await;
    let stderr = client.stderr_snapshot();
    assert!(
        !stderr.contains("super_secret_tok_999")
            && !stderr.contains("sk_quoted_999")
            && !stderr.contains("tok_single_999")
            && !stderr.contains("sk-proj-json999")
            && stderr.contains("after_oversize_stderr_ok"),
        "stderr redaction or oversize drain failed: {stderr}"
    );

    client.cancel("sess-1").await.expect("cancel");
    client.shutdown().await.expect("shutdown");
    #[cfg(unix)]
    if let Ok(gpid) = std::fs::read_to_string(&pid_file)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .ok_or(())
    {
        let mut alive = true;
        for _ in 0..30 {
            if unsafe { libc::kill(gpid as libc::pid_t, 0) } != 0 {
                alive = false;
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(!alive, "grandchild {gpid} survived shutdown");
    }
}

#[tokio::test]
async fn oversize_frame_bad_version_auth_probe_cancel_escalation_and_legacy_fallback() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).expect("ws");

    // 1. Oversize frame rejected.
    let (mut client, _u, _i) = AcpClient::spawn(&mock_spec("normal", None)).expect("spawn");
    client.initialize("0.2.0").await.expect("init");
    client.session_new(&ws, vec![]).await.expect("sess");
    let err = client
        .prompt("sess-1", "oversize")
        .await
        .expect_err("oversize");
    assert!(matches!(err, AcpError::FrameTooLarge { limit, .. } if limit == MAX_ACP_LINE_BYTES));
    let _ = client.shutdown().await;

    // 2. Bad protocolVersion rejected.
    let (mut bad_ver, _u2, _i2) =
        AcpClient::spawn(&mock_spec("bad_version", None)).expect("spawn bad_version");
    let ver_err = bad_ver
        .initialize("0.2.0")
        .await
        .expect_err("unsupported protocol version must fail");
    assert!(matches!(ver_err, AcpError::Protocol(_)));
    let _ = bad_ver.shutdown().await;

    // 3. ACP -32000 classified as AuthRequired without magic substring.
    let (status, resp, _, _) =
        probe_acp_health(&mock_spec("auth_required", None), Duration::from_secs(5)).await;
    assert_eq!(status, AcpHealthStatus::AuthRequired);
    assert!(resp.is_none());

    // 4. P1-1 / P1-3: probe_adapter_with_fallback retries legacy_args when primary fails.
    let fallback_spec = AcpAdapterSpec {
        id: AcpAdapterId::GeminiCli,
        display_name: "Gemini CLI",
        binary_names: &["gemini"],
        fallback_cli_names: &[],
        default_args: &["--acp"],
        legacy_args: &[
            "--ignored",
            "--quiet",
            "--exact",
            "mock_agent_legacy_ok",
            "--nocapture",
            "--test-threads=1",
        ],
        npm_package: Some("@google/gemini-cli"),
        install_hint: "",
    };
    let exe = std::env::current_exe().expect("current_exe");
    let fb = probe_adapter_with_fallback(&fallback_spec, &exe, &[], Duration::from_secs(5)).await;
    assert_eq!(fb.status, AcpHealthStatus::Ready);
    assert!(fb.initialize_response.is_some());
    let (fb_prog, used_args) = fb.launch.expect("fallback launch");
    assert_eq!(fb_prog, exe);
    assert!(used_args.iter().any(|a| a == "mock_agent_legacy_ok"));

    // 4b. P1-1: Windows .cmd shim probing & legacy_args fallback preserve both
    // node.exe program and entry_js across probe_adapter_with_fallback and
    // probe_discovered_adapter without leaking `\\?\` prefixes.
    let shim_dir = tmp.path().join("cmd_probe_fallback");
    let shim_js_dir = shim_dir.join("node_modules/@google/gemini cli/dist");
    std::fs::create_dir_all(&shim_js_dir).expect("shim_js_dir");
    let shim_entry = shim_js_dir.join("index.js");
    std::fs::write(&shim_entry, "console.log('mock');").expect("shim_entry");
    let shim_node = shim_dir.join("node.exe");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&exe, &shim_node).expect("symlink node.exe");
    #[cfg(not(unix))]
    std::fs::copy(&exe, &shim_node).expect("copy node.exe");
    let shim_file = shim_dir.join("gemini.cmd");
    std::fs::write(
        &shim_file,
        "\"%dp0%\\node.exe\" \"%dp0%\\node_modules\\@google\\gemini cli\\dist\\index.js\" %*",
    )
    .expect("write gemini.cmd");

    let shim_probe =
        probe_adapter_with_fallback(&fallback_spec, &shim_file, &[], Duration::from_secs(5)).await;
    assert_eq!(shim_probe.status, AcpHealthStatus::Ready);
    assert!(shim_probe.initialize_response.is_some());
    let (shim_prog, shim_args) = shim_probe.launch.expect("shim fallback launch");
    assert!(!shim_prog.to_string_lossy().starts_with(r"\\?\"));
    assert!(!shim_args[0].starts_with(r"\\?\"));
    assert!(shim_args[0].ends_with("index.js"));
    assert!(shim_args.iter().any(|a| a == "mock_agent_legacy_ok"));

    let discovered_with_shim = DiscoveredAdapter {
        adapter_id: AcpAdapterId::GeminiCli,
        status: AcpHealthStatus::Ready,
        executable: Some(shim_prog.clone()),
        args: vec![shim_args[0].clone(), "--acp".into()],
        shim_path: Some(shim_file.clone()),
        detail: None,
    };
    assert_eq!(
        discovered_with_shim.probe_target(),
        Some(shim_file.as_path())
    );
    let disc_probe = probe_discovered_adapter(
        &fallback_spec,
        &discovered_with_shim,
        &[],
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(disc_probe.status, AcpHealthStatus::Ready);
    assert_eq!(
        disc_probe.launch,
        Some((shim_prog.clone(), shim_args.clone()))
    );

    // Even without shim_path, probe_discovered_adapter preserves pre-resolved entry_js.
    let discovered_no_shim = DiscoveredAdapter {
        shim_path: None,
        ..discovered_with_shim
    };
    let disc_probe_no_shim = probe_discovered_adapter(
        &fallback_spec,
        &discovered_no_shim,
        &[],
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(disc_probe_no_shim.status, AcpHealthStatus::Ready);
    assert_eq!(disc_probe_no_shim.launch, Some((shim_prog, shim_args)));

    // 5. P1-4: cancel_with_timeout escalates when prompt hangs past deadline.
    let (mut hang_client, _u3, _i3) =
        AcpClient::spawn(&mock_spec("normal", None)).expect("spawn hang");
    hang_client.initialize("0.2.0").await.expect("init");
    hang_client.session_new(&ws, vec![]).await.expect("sess");
    let (p_res, c_res) = tokio::join!(hang_client.prompt("sess-1", "hang_cancel"), async {
        tokio::time::sleep(Duration::from_millis(80)).await;
        hang_client
            .cancel_with_timeout("sess-1", Duration::from_millis(250))
            .await
    });
    assert!(matches!(c_res, Err(AcpError::Cancelled)));
    assert!(p_res.is_err());

    // 6. P2-2: read_bounded_line drains through '\n' on FrameTooLarge.
    let data = b"0123456789ABCDEF\nnext_line\n";
    let mut cursor = tokio::io::BufReader::new(&data[..]);
    let big = read_bounded_line(&mut cursor, 8).await;
    assert!(matches!(big, Err(AcpError::FrameTooLarge { limit: 8, .. })));
    let next = read_bounded_line(&mut cursor, 32)
        .await
        .expect("next line must stay aligned");
    assert_eq!(next.as_deref(), Some("next_line"));
}

#[test]
fn permission_matrix_confinement_raw_input_redaction_and_windows_shim() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (ws, zone_r, outside) = (
        tmp.path().join("ws"),
        tmp.path().join("ws/zone_r"),
        tmp.path().join("outside"),
    );
    std::fs::create_dir_all(&zone_r).expect("zone_r");
    std::fs::create_dir_all(&outside).expect("outside");
    let (ok_f, zr_f) = (ws.join("a.json"), zone_r.join("raw.safe"));
    std::fs::write(&ok_f, "{}").expect("ok_f");
    std::fs::write(&zr_f, "r").expect("zr_f");

    let mk = |kind: &str, p: &Path, raw_input: Value| RequestPermissionParams {
        session_id: "s1".into(),
        tool_call: ToolCallInfo {
            tool_call_id: "tc1".into(),
            title: Some("Op".into()),
            kind: Some(kind.into()),
            status: None,
            raw_input: Some(raw_input),
            raw_output: None,
            content: Vec::new(),
            locations: vec![ToolCallLocation {
                path: p.to_string_lossy().into_owned(),
                line: None,
            }],
            meta: None,
        },
        options: vec![
            PermissionOption {
                option_id: "a1".into(),
                name: "Allow".into(),
                kind: PermissionOptionKind::AllowOnce,
            },
            PermissionOption {
                option_id: "r1".into(),
                name: "Reject".into(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ],
    };
    let ctx = |b| PermissionEvaluationContext {
        workspace_root: ws.clone(),
        zone_r_roots: vec![zone_r.clone()],
        estimated_bytes: b,
    };
    let read_ok = mk("read", &ok_f, json!({"k": 1}));
    assert_eq!(compute_permission_input_sha256(&read_ok).len(), 64);
    assert!(matches!(
        evaluate_permission(PermissionMode::ConfirmChanges, &read_ok, &ctx(None)),
        PermissionDecision::RequireConfirmCard { .. }
    ));
    assert!(matches!(
        evaluate_permission(PermissionMode::AutoApprove, &read_ok, &ctx(Some(1024))),
        PermissionDecision::AutoAllow { .. }
    ));
    assert!(matches!(
        evaluate_permission(
            PermissionMode::AutoApprove,
            &mk("write", &ok_f, json!({})),
            &ctx(Some(1024))
        ),
        PermissionDecision::RequireConfirmCard { .. }
    ));
    assert!(matches!(
        evaluate_permission(
            PermissionMode::AutoApprove,
            &mk("read", &zr_f, json!({})),
            &ctx(Some(1024))
        ),
        PermissionDecision::RequireConfirmCard { .. }
    ));
    assert!(matches!(
        evaluate_permission(
            PermissionMode::AutoApprove,
            &read_ok,
            &ctx(Some(AUTO_APPROVE_MAX_BYTES))
        ),
        PermissionDecision::RequireConfirmCard { .. }
    ));

    // P0-4: Uncanonicalizable zone_r_roots must fail closed.
    let bad_zr_ctx = PermissionEvaluationContext {
        workspace_root: ws.clone(),
        zone_r_roots: vec![tmp.path().join("nonexistent_zone_r")],
        estimated_bytes: Some(64),
    };
    assert!(matches!(
        evaluate_permission(PermissionMode::AutoApprove, &read_ok, &bad_zr_ctx),
        PermissionDecision::RequireConfirmCard { .. }
    ));

    // P0-4: Symlink escape on non-existent leaf must be rejected.
    #[cfg(unix)]
    {
        let escape_link = ws.join("escape_link");
        std::os::unix::fs::symlink(&outside, &escape_link).expect("symlink");
        let target = escape_link.join("nonexistent_leaf.txt");
        assert!(matches!(
            evaluate_permission(
                PermissionMode::AutoApprove,
                &mk("read", &target, json!({})),
                &ctx(Some(64))
            ),
            PermissionDecision::RequireConfirmCard { .. }
        ));
    }

    // P1-6: Unverified path in raw_input downgrades AutoApprove to RequireConfirmCard.
    let raw_path_req = mk("read", &ok_f, json!({"file_path": "/etc/passwd"}));
    match evaluate_permission(PermissionMode::AutoApprove, &raw_path_req, &ctx(Some(64))) {
        PermissionDecision::RequireConfirmCard { card } => {
            assert!(card
                .downgrade_reasons
                .iter()
                .any(|r| r == "unverified_raw_input_path"));
        }
        other => panic!("expected downgrade on raw_input path, got {other:?}"),
    }

    // P0-5: Quoted, JSON, tab-delimited, PEM, provider env vars, and token prefixes.
    let sensitive = concat!(
        "Authorization: Bearer\ttab_secret_1 ",
        "api_key=\"quoted_sec_2\" token='single_sec_3' ",
        "{\"api_key\": \"json_sec_4\", \"EOSTAGE_MCP_TOKEN\": \"mcp_sec_5\"} ",
        "OPENAI_API_KEY=openai_sec_6 ANTHROPIC_API_KEY=anth_sec_7 ",
        "GEMINI_API_KEY=gem_sec_8 GOOGLE_API_KEY=goog_sec_9 ",
        "sk-tok10 AIzaSyTest11 ghp_tok12 gho_tok13 github_pat_tok14 xoxb-tok15 ya29.tok16\n",
        "-----BEGIN RSA PRIVATE KEY-----\nMIIE_SECRET_BODY\n-----END RSA PRIVATE KEY-----"
    );
    let redacted = redact_sensitive_text(sensitive);
    for needle in [
        "tab_secret_1",
        "quoted_sec_2",
        "single_sec_3",
        "json_sec_4",
        "mcp_sec_5",
        "openai_sec_6",
        "anth_sec_7",
        "gem_sec_8",
        "goog_sec_9",
        "sk-tok10",
        "AIzaSyTest11",
        "ghp_tok12",
        "gho_tok13",
        "github_pat_tok14",
        "xoxb-tok15",
        "ya29.tok16",
        "MIIE_SECRET_BODY",
    ] {
        assert!(
            !redacted.contains(needle),
            "secret '{needle}' leaked in: {redacted}"
        );
    }

    assert_eq!(builtin_adapters().len(), 4);
    let (safe_bin, nm_bin, ww_bin) = (
        tmp.path().join("bin"),
        tmp.path().join("node_modules/.bin"),
        tmp.path().join("ww"),
    );
    for d in [&safe_bin, &nm_bin, &ww_bin] {
        std::fs::create_dir_all(d).expect("mkdir");
    }
    let claude_mock = safe_bin.join("claude");
    std::fs::write(&claude_mock, "#!/bin/sh\n").expect("claude");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&claude_mock, std::fs::Permissions::from_mode(0o755))
            .expect("chmod claude");
        std::fs::set_permissions(&ww_bin, std::fs::Permissions::from_mode(0o777)).expect("chmod");
        let ok_exe = safe_bin.join("my-agent");
        std::fs::write(&ok_exe, "#!/bin/sh\n").expect("my-agent");
        std::fs::set_permissions(&ok_exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        // P1-5: Reject inline eval flags even on a valid custom executable.
        assert!(validate_custom_executable(&ok_exe, &["-c".into(), "id".into()]).is_err());
        assert!(validate_custom_executable(&ok_exe, &["--eval".into()]).is_err());
        // Reject executable inside world-writable parent dir.
        let ww_exe = ww_bin.join("my-agent");
        std::fs::write(&ww_exe, "#!/bin/sh\n").expect("ww-agent");
        std::fs::set_permissions(&ww_exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(validate_custom_executable(&ww_exe, &[]).is_err());
    }
    let raw_path = std::env::join_paths([
        PathBuf::from("."),
        nm_bin.clone(),
        ww_bin.clone(),
        safe_bin.clone(),
    ])
    .expect("path");
    let dirs = build_deterministic_search_dirs(Some(OsStr::new(&raw_path)), Some(tmp.path()));
    assert!(
        dirs.contains(&safe_bin) && !dirs.contains(&PathBuf::from(".")) && !dirs.contains(&nm_bin)
    );
    #[cfg(unix)]
    assert!(
        !dirs.contains(&ww_bin) && validate_custom_executable(Path::new("/bin/sh"), &[]).is_err()
    );

    let disc = discover_builtin_adapters(&[safe_bin]);
    assert_eq!(
        disc.iter()
            .find(|d| d.adapter_id == AcpAdapterId::ClaudeCode)
            .expect("c")
            .status,
        AcpHealthStatus::MissingAdapter
    );

    // P1-2: Spaces inside quoted "%dp0%\node_modules\..." preserved & colocated node.exe preferred.
    let shim = Path::new("C:/ProgramData/npm/gemini.cmd");
    let spaced_cmd =
        "\"%dp0%\\node.exe\" \"%dp0%\\node_modules\\@google\\gemini cli\\dist\\index.js\" %*";
    assert!(parse_windows_npm_cmd_shim(shim, spaced_cmd)
        .expect("valid spaced shim")
        .to_string_lossy()
        .ends_with("index.js"));
    assert!(
        parse_windows_npm_cmd_shim(shim, "\"%dp0%\\node_modules\\..\\..\\evil.js\" %*").is_err()
    );

    let npm_dir = tmp.path().join("npm_shim_test");
    let js_dir = npm_dir.join("node_modules/@google/gemini cli/dist");
    std::fs::create_dir_all(&js_dir).expect("js_dir");
    let entry_js = js_dir.join("index.js");
    std::fs::write(&entry_js, "console.log('ok');").expect("index.js");
    let colocated_node = npm_dir.join("node.exe");
    std::fs::write(&colocated_node, b"MZ").expect("node.exe");
    let real_shim = npm_dir.join("gemini.cmd");
    std::fs::write(&real_shim, spaced_cmd).expect("gemini.cmd");
    let (node_path, argv) =
        resolve_windows_cmd_launch(&real_shim, &["--acp".into()], &[]).expect("resolve cmd");
    assert!(!node_path.to_string_lossy().starts_with(r"\\?\"));
    assert!(!argv[0].starts_with(r"\\?\"));
    assert_eq!(
        std::fs::canonicalize(&node_path).expect("canon resolved node"),
        std::fs::canonicalize(&colocated_node).expect("canon node")
    );
    assert_eq!(argv.len(), 2);
    assert_eq!(argv[1], "--acp");
    let validated_cwd = validate_session_cwd(&ws).expect("validate_session_cwd");
    assert!(!validated_cwd.starts_with(r"\\?\"));
}
