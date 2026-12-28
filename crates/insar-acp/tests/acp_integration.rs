//! Offline integration & unit tests for `insar-acp` (zero network/subscription).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use insar_acp::*;

const MOCK_AGENT_PY: &str = r#"
import json, subprocess, sys, time
sys.stderr.write("debug Authorization: Bearer super_secret_tok_999 api_key=sk-test12345\n")
sys.stderr.flush()
mode = sys.argv[1] if len(sys.argv) > 1 else "normal"
pid_file = sys.argv[2] if len(sys.argv) > 2 else ""
if pid_file:
    p = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    open(pid_file, "w").write(str(p.pid))
send = lambda o: (sys.stdout.write(json.dumps(o) + "\n"), sys.stdout.flush())
for raw in sys.stdin:
    msg = json.loads(raw); m = msg.get("method"); mid = msg.get("id")
    if m == "initialize":
        if mode == "auth_required":
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32001, "message": "AUTH_REQUIRED"}})
        else:
            sys.stdout.write("not-valid-json-noise\n"); sys.stdout.flush()
            send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentInfo": {"name": "mock", "version": "1.0"}, "agentCapabilities": {"mcpCapabilities": {"http": True}}}})
    elif m == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "sess-1"}})
    elif m == "session/prompt":
        txt = msg["params"]["prompt"][0]["text"]
        if txt == "oversize":
            sys.stdout.write("{\"jsonrpc\":\"2.0\",\"id\":" + json.dumps(mid) + ",\"result\":\"" + ("A" * (4 * 1024 * 1024 + 32)) + "\"}\n")
            sys.stdout.flush(); continue
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "thinking..."}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-1", "title": "Search", "kind": "read"}}})
        send({"jsonrpc": "2.0", "id": "perm-1", "method": "session/request_permission", "params": {"sessionId": "sess-1", "toolCall": {"toolCallId": "tc-1", "title": "Run", "kind": "execute"}, "options": [{"optionId": "allow_once", "name": "Allow", "kind": "allow_once"}, {"optionId": "reject_once", "name": "Reject", "kind": "reject_once"}]}})
        outcome = json.loads(sys.stdin.readline())["result"]["outcome"]["outcome"]
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "perm=" + outcome}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    elif m == "session/cancel":
        time.sleep(0.05)
"#;

fn mock_spec(script: &Path, mode: &str, pid_file: Option<&Path>) -> AcpProcessSpec {
    let py = if Path::new("/usr/bin/python3").exists() {
        "/usr/bin/python3"
    } else {
        "python3"
    };
    let mut args = vec![script.to_string_lossy().into_owned(), mode.to_owned()];
    if let Some(p) = pid_file {
        args.push(p.to_string_lossy().into_owned());
    }
    AcpProcessSpec::new(py, args)
}

#[tokio::test]
async fn end_to_end_lifecycle_streaming_permission_cancel_and_cleanup() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (script, pid_file, ws) = (
        tmp.path().join("m.py"),
        tmp.path().join("g.pid"),
        tmp.path().join("ws"),
    );
    std::fs::create_dir_all(&ws).expect("ws");
    std::fs::write(&script, MOCK_AGENT_PY).expect("script");

    let (mut client, mut updates, mut inbound) =
        AcpClient::spawn(&mock_spec(&script, "normal", Some(&pid_file))).expect("spawn");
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
        .expect("session/new");
    assert_eq!(sess.session_id, "sess-1");

    let (p1, mut inbound) = tokio::join!(client.prompt("sess-1", "hi"), async {
        let req = inbound.recv().await.expect("perm req");
        assert_eq!(req.id, JsonRpcId::String("perm-1".into()));
        client
            .respond_permission(req.id, &RequestPermissionResponse::selected("allow_once"))
            .await
            .expect("ok");
        inbound
    });
    assert_eq!(p1.expect("p1").stop_reason, "end_turn");

    let (mut thought, mut tool, mut msg) = (false, false, false);
    while let Ok(ev) = updates.try_recv() {
        match ev.update {
            SessionUpdate::AgentThoughtChunk {
                content: ContentBlock::Text { text },
            } => thought |= text.contains("thinking"),
            SessionUpdate::ToolCall(tc) => tool |= tc.tool_call_id == "tc-1",
            SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text { text },
            } => msg |= text == "perm=selected",
            _ => {}
        }
    }
    assert!(thought && tool && msg);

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
            && !stderr.contains("sk-test12345")
            && stderr.contains("<redacted>")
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
async fn oversize_frame_rejected_and_auth_probe_classified() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (script, ws) = (tmp.path().join("m.py"), tmp.path().join("ws"));
    std::fs::create_dir_all(&ws).expect("ws");
    std::fs::write(&script, MOCK_AGENT_PY).expect("script");

    let (mut client, _u, _i) =
        AcpClient::spawn(&mock_spec(&script, "normal", None)).expect("spawn");
    client.initialize("0.2.0").await.expect("init");
    client.session_new(&ws, vec![]).await.expect("sess");
    let err = client
        .prompt("sess-1", "oversize")
        .await
        .expect_err("oversize");
    assert!(matches!(err, AcpError::FrameTooLarge { limit, .. } if limit == MAX_ACP_LINE_BYTES));
    let _ = client.shutdown().await;

    let (status, resp, _, _) = probe_acp_health(
        &mock_spec(&script, "auth_required", None),
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(status, AcpHealthStatus::AuthRequired);
    assert!(resp.is_none());
}

#[test]
fn permission_matrix_redaction_path_security_and_windows_shim() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (ws, zone_r) = (tmp.path().join("ws"), tmp.path().join("ws/zone_r"));
    std::fs::create_dir_all(&zone_r).expect("zone_r");
    let (ok_f, zr_f) = (ws.join("a.json"), zone_r.join("raw.safe"));
    std::fs::write(&ok_f, "{}").expect("ok_f");
    std::fs::write(&zr_f, "r").expect("zr_f");

    let mk = |kind: &str, p: &Path| RequestPermissionParams {
        session_id: "s1".into(),
        tool_call: ToolCallInfo {
            tool_call_id: "tc1".into(),
            title: Some("Op".into()),
            kind: Some(kind.into()),
            status: None,
            raw_input: Some(serde_json::json!({"k": 1})),
            raw_output: None,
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
    let read_ok = mk("read", &ok_f);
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
            &mk("write", &ok_f),
            &ctx(Some(1024))
        ),
        PermissionDecision::RequireConfirmCard { .. }
    ));
    assert!(matches!(
        evaluate_permission(
            PermissionMode::AutoApprove,
            &mk("read", &zr_f),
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
    assert!(!redact_sensitive_text("Bearer tok_abc EOSTAGE_MCP_TOKEN=sec99").contains("sec99"));

    assert_eq!(builtin_adapters().len(), 4);
    let (safe_bin, nm_bin, ww_bin) = (
        tmp.path().join("bin"),
        tmp.path().join("node_modules/.bin"),
        tmp.path().join("ww"),
    );
    for d in [&safe_bin, &nm_bin, &ww_bin] {
        std::fs::create_dir_all(d).expect("mkdir");
    }
    std::fs::write(safe_bin.join("claude"), "#!/bin/sh\n").expect("claude");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ww_bin, std::fs::Permissions::from_mode(0o777)).expect("chmod");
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

    let shim = Path::new("C:/Users/dev/AppData/Roaming/npm/gemini.cmd");
    let ok_cmd =
        "\"%dp0%\\node.exe\" \"%dp0%\\node_modules\\@google\\gemini-cli\\dist\\index.js\" %*";
    assert!(parse_windows_npm_cmd_shim(shim, ok_cmd)
        .expect("valid")
        .to_string_lossy()
        .ends_with("index.js"));
    assert!(
        parse_windows_npm_cmd_shim(shim, "\"%dp0%\\node_modules\\..\\..\\evil.js\" %*").is_err()
    );
}
