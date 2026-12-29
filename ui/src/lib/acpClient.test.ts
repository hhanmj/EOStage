import test from "node:test";
import assert from "node:assert/strict";

import {
  ACP_EVENT_AOI_CHANGED,
  ACP_EVENT_MAP_LAYER_LOAD,
  ACP_EVENT_PERMISSION_REQUEST,
  ACP_EVENT_SEARCH_UPDATED,
  ACP_EVENT_SESSION_UPDATE,
  EXTERNAL_MCP_HOST_SESSION_ID,
  acpDiscoverAdapters,
  acpProbeAdapter,
  acpRespondPermission,
  acpSessionCancel,
  acpSessionClose,
  acpSessionPrompt,
  acpSessionStart,
  onAcpAoiChanged,
  onAcpMapLayerLoad,
  onAcpPermissionRequest,
  onAcpSearchUpdated,
  onAcpSessionUpdate,
  type AcpAoiChangedEvent,
  type AcpInvoker,
  type AcpMapLayerLoadEvent,
  type AcpPermissionRequestEvent,
  type AcpSearchUpdatedEvent,
  type AcpSessionUpdateEvent,
} from "./acpClient.ts";

test("acpClient maps all 7 Tauri commands with exact names and payload envelopes", async () => {
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  const fakeInvoke: AcpInvoker = async <T>(
    cmd: string,
    args?: Record<string, unknown>,
  ): Promise<T> => {
    calls.push({ cmd, args });
    if (cmd === "acp_discover_adapters") {
      return [
        {
          adapterId: "claude_code",
          displayName: "Claude Code",
          status: "ready",
          executable: "/usr/local/bin/claude",
          args: ["--acp"],
        },
      ] as T;
    }
    if (cmd === "acp_probe_adapter") {
      return {
        adapterId: "claude_code",
        status: "ready",
        latencyMs: 42,
        supportsHttpMcp: true,
        supportsSseMcp: false,
        resolvedExecutable: "/usr/local/bin/claude",
        resolvedArgs: ["--acp"],
      } as T;
    }
    if (cmd === "acp_session_start") {
      return {
        sessionId: "acp-sess-1",
        agentSessionId: "agent-1",
        adapterId: "claude_code",
        workspaceRoot: "/workspace",
        protocolVersion: 1,
        mcpInjected: true,
        mcpTransport: "http",
        mcpPort: 51234,
      } as T;
    }
    if (cmd === "acp_session_prompt") {
      return {
        sessionId: "acp-sess-1",
        stopReason: "end_turn",
      } as T;
    }
    return undefined as T;
  };

  const adapters = await acpDiscoverAdapters(fakeInvoke);
  assert.equal(adapters.length, 1);
  assert.equal(adapters[0].adapterId, "claude_code");

  const probe = await acpProbeAdapter(
    { adapterId: "claude_code", timeoutMs: 5000 },
    fakeInvoke,
  );
  assert.equal(probe.supportsHttpMcp, true);
  assert.deepEqual(probe.resolvedArgs, ["--acp"]);

  const started = await acpSessionStart(
    {
      adapterId: "claude_code",
      workspaceRoot: "/workspace",
      permissionMode: "confirm_changes",
      injectBuiltinMcp: true,
    },
    fakeInvoke,
  );
  assert.equal(started.mcpInjected, true);
  assert.equal(started.mcpTransport, "http");

  const promptRes = await acpSessionPrompt(
    { sessionId: "acp-sess-1", text: "Inspect workspace AOI" },
    fakeInvoke,
  );
  assert.equal(promptRes.stopReason, "end_turn");

  await acpRespondPermission(
    {
      sessionId: "acp-sess-1",
      requestId: "mcp-confirm-acp-sess-1-1",
      decision: "allow",
      optionId: "allow_once",
    },
    fakeInvoke,
  );
  await acpSessionCancel({ sessionId: "acp-sess-1" }, fakeInvoke);
  await acpSessionClose({ sessionId: "acp-sess-1" }, fakeInvoke);

  assert.deepEqual(
    calls.map((c) => c.cmd),
    [
      "acp_discover_adapters",
      "acp_probe_adapter",
      "acp_session_start",
      "acp_session_prompt",
      "acp_respond_permission",
      "acp_session_cancel",
      "acp_session_close",
    ],
  );
  assert.equal(
    (calls[2].args?.request as Record<string, unknown>)?.workspaceRoot,
    "/workspace",
  );
  assert.equal(
    (calls[4].args?.request as Record<string, unknown>)?.decision,
    "allow",
  );
});

test("acpClient event listeners enforce sessionId isolation and wire payload parity", async () => {
  const handlers = new Map<string, (ev: { payload: unknown }) => void>();
  let unlistenCount = 0;

  const fakeListen = async <T>(
    event: string,
    handler: (ev: { payload: T }) => void,
  ) => {
    handlers.set(event, handler as (ev: { payload: unknown }) => void);
    return () => {
      unlistenCount += 1;
      handlers.delete(event);
    };
  };

  const receivedUpdates: AcpSessionUpdateEvent[] = [];
  const receivedPerms: AcpPermissionRequestEvent[] = [];
  const receivedLayers: AcpMapLayerLoadEvent[] = [];

  const unsubUpdate = await onAcpSessionUpdate(
    (ev) => receivedUpdates.push(ev),
    { sessionId: "acp-sess-A", listener: fakeListen },
  );
  const unsubPerm = await onAcpPermissionRequest(
    (ev) => receivedPerms.push(ev),
    { sessionId: "acp-sess-A", listener: fakeListen },
  );
  const unsubLayer = await onAcpMapLayerLoad(
    (ev) => receivedLayers.push(ev),
    { sessionId: "acp-sess-A", listener: fakeListen },
  );

  const emitUpdate = handlers.get(ACP_EVENT_SESSION_UPDATE)!;
  emitUpdate({
    payload: {
      sessionId: "acp-sess-B",
      agentSessionId: "agent-B",
      update: { sessionUpdate: "agent_message_chunk" },
    },
  });
  emitUpdate({
    payload: {
      sessionId: "acp-sess-A",
      agentSessionId: "agent-A",
      update: {
        sessionUpdate: "tool_call_update",
        toolCallId: "tc-1",
        content: [
          {
            type: "content",
            content: { type: "text", text: "Finished InSAR QC" },
          },
        ],
      },
    },
  });

  const emitPerm = handlers.get(ACP_EVENT_PERMISSION_REQUEST)!;
  emitPerm({
    payload: {
      sessionId: "acp-sess-B",
      requestId: "req-other",
      source: "mcp",
      title: "Other",
      riskLevel: "high",
      summary: "Other session",
      options: [],
    },
  });
  emitPerm({
    payload: {
      sessionId: "acp-sess-A",
      requestId: "req-match",
      source: "acp",
      title: "Run Script",
      riskLevel: "high",
      summary: "Run script in Zone-W",
      options: [
        { optionId: "opt-1", name: "Allow once", kind: "allow_once" },
        { optionId: "opt-2", name: "Reject once", kind: "reject_once" },
      ],
    },
  });

  const emitLayer = handlers.get(ACP_EVENT_MAP_LAYER_LOAD)!;
  emitLayer({
    payload: {
      source: "acp_mcp_bridge",
      sessionId: "acp-sess-B",
      mapScope: "agent:acp-sess-B",
      layer: {
        layerId: "layer-other",
        title: "Other Layer",
        sourcePath: "/ws/other.tif",
        layerKind: "raster",
        opacity: 0.8,
        flyTo: true,
      },
    },
  });
  emitLayer({
    payload: {
      source: "acp_mcp_bridge",
      sessionId: "acp-sess-A",
      mapScope: "agent:acp-sess-A",
      layer: {
        layerId: "layer-vel",
        title: "InSAR Velocity",
        sourcePath: "/ws/outputs/velocity.tif",
        sourceRelPath: "outputs/velocity.tif",
        layerKind: "insar_velocity",
        opacity: 0.9,
        flyTo: true,
        bbox: [10.0, 20.0, 11.0, 21.0],
      },
    },
  });

  assert.equal(receivedUpdates.length, 1);
  assert.equal(receivedUpdates[0].sessionId, "acp-sess-A");
  assert.ok(Array.isArray(receivedUpdates[0].update.content));
  assert.equal(receivedPerms.length, 1);
  assert.equal(receivedPerms[0].requestId, "req-match");
  assert.equal(receivedPerms[0].options[0].kind, "allow_once");
  assert.equal(receivedLayers.length, 1);
  assert.equal(receivedLayers[0].mapScope, "agent:acp-sess-A");
  assert.equal(receivedLayers[0].layer.layerId, "layer-vel");

  unsubUpdate();
  unsubPerm();
  unsubLayer();
  assert.equal(unlistenCount, 3);
});

test("onAcpAoiChanged and onAcpSearchUpdated enforce session_id isolation and map_scope parity", async () => {
  const handlers = new Map<string, (ev: { payload: unknown }) => void>();
  let unlistenCount = 0;

  const fakeListen = async <T>(
    event: string,
    handler: (ev: { payload: T }) => void,
  ) => {
    handlers.set(event, handler as (ev: { payload: unknown }) => void);
    return () => {
      unlistenCount += 1;
      handlers.delete(event);
    };
  };

  const receivedAoi: AcpAoiChangedEvent[] = [];
  const receivedSearch: AcpSearchUpdatedEvent[] = [];

  const unsubAoi = await onAcpAoiChanged((ev) => receivedAoi.push(ev), {
    sessionId: "acp-sess-A",
    listener: fakeListen,
  });
  const unsubSearch = await onAcpSearchUpdated(
    (ev) => receivedSearch.push(ev),
    { sessionId: "acp-sess-A", listener: fakeListen },
  );

  assert.equal(ACP_EVENT_AOI_CHANGED, "acp:aoi-changed");
  assert.equal(ACP_EVENT_SEARCH_UPDATED, "acp:search-updated");

  const emitAoi = handlers.get(ACP_EVENT_AOI_CHANGED)!;
  emitAoi({
    payload: {
      source: "acp_mcp_bridge",
      session_id: "acp-sess-B",
      map_scope: "agent:acp-sess-B",
      working_aoi: {
        state: "Working",
        source_kind: "agent_mcp",
        geometry: { type: "Polygon", coordinates: [] },
        bbox: [10, 20, 11, 21],
        crs: "EPSG:4326",
        display_name: "Other AOI",
      },
    },
  });
  emitAoi({
    payload: {
      source: "acp_mcp_bridge",
      session_id: "acp-sess-A",
      map_scope: "agent:acp-sess-A",
      working_aoi: {
        state: "Working",
        source_kind: "agent_mcp",
        geometry: { type: "Polygon", coordinates: [] },
        bbox: [103.5, 30.2, 104.2, 30.9],
        crs: "EPSG:4326",
        display_name: "ACP Isolated AOI",
      },
    },
  });

  const emitSearch = handlers.get(ACP_EVENT_SEARCH_UPDATED)!;
  emitSearch({
    payload: {
      source: "acp_mcp_bridge",
      session_id: "acp-sess-B",
      map_scope: "agent:acp-sess-B",
      batch_id: "acp-batch-other",
      aoi_name: "Other AOI",
      total_items: 4,
    },
  });
  emitSearch({
    payload: {
      source: "acp_mcp_bridge",
      session_id: "acp-sess-A",
      map_scope: "agent:acp-sess-A",
      batch_id: "acp-batch-123",
      aoi_name: "ACP Isolated AOI",
      total_items: 2,
    },
  });

  assert.equal(receivedAoi.length, 1);
  assert.equal(receivedAoi[0].session_id, "acp-sess-A");
  assert.equal(receivedAoi[0].map_scope, "agent:acp-sess-A");
  assert.equal(receivedAoi[0].working_aoi.display_name, "ACP Isolated AOI");

  assert.equal(receivedSearch.length, 1);
  assert.equal(receivedSearch[0].session_id, "acp-sess-A");
  assert.equal(receivedSearch[0].map_scope, "agent:acp-sess-A");
  assert.equal(receivedSearch[0].batch_id, "acp-batch-123");
  assert.equal(receivedSearch[0].total_items, 2);

  unsubAoi();
  unsubSearch();
  assert.equal(unlistenCount, 2);
});

test("acpClient Slice A4-B wrappers strip unknown fields and map all 8 new commands + 3 events", async () => {
  const {
    ACP_EVENT_INSTALL_PROGRESS,
    ACP_EVENT_MODELS_CHANGED,
    ACP_EVENT_QUESTION,
    acpExternalMcpConfig,
    acpHistoryDelete,
    acpHistoryList,
    acpHistoryLoad,
    acpInstallAdapter,
    acpRespondQuestion,
    acpSessionResume,
    acpSessionSetModel,
    onAcpInstallProgress,
    onAcpModelsChanged,
    onAcpQuestion,
  } = await import("./acpClient.ts");

  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  const fakeInvoke: AcpInvoker = async <T>(
    cmd: string,
    args?: Record<string, unknown>,
  ): Promise<T> => {
    calls.push({ cmd, args });
    if (cmd === "acp_install_adapter") {
      return {
        adapterId: "codex_cli",
        packageName: "@agentclientprotocol/codex-acp",
        usedUserPrefix: false,
        exitCode: 0,
        elapsedMs: 1200,
        stdoutTail: "ok",
        stderrTail: "",
        adapters: [],
      } as T;
    }
    if (cmd === "acp_session_set_model") {
      return {
        sessionId: "acp-sess-1",
        currentModelId: "gemini-2.5-pro",
        availableModels: [{ modelId: "gemini-2.5-pro", name: "Gemini 2.5 Pro" }],
      } as T;
    }
    if (cmd === "acp_history_list") {
      return [] as T;
    }
    if (cmd === "acp_history_load") {
      return {
        schemaVersion: 1,
        metadata: {
          id: "acph-1",
          adapterId: "gemini_cli",
          adapterLabel: "Gemini CLI",
          title: "Test",
          supportsLoadSession: true,
          createdAtMs: 1,
          updatedAtMs: 2,
          turnCount: 1,
        },
        events: [],
      } as T;
    }
    if (cmd === "acp_session_resume") {
      return {
        mode: "read_only_transcript",
        newSessionRequired: true,
        reason: "adapter_no_load_session",
        history: {
          schemaVersion: 1,
          metadata: {
            id: "acph-1",
            adapterId: "gemini_cli",
            adapterLabel: "Gemini CLI",
            title: "Test",
            supportsLoadSession: false,
            createdAtMs: 1,
            updatedAtMs: 2,
            turnCount: 1,
          },
          events: [],
        },
      } as T;
    }
    if (cmd === "acp_external_mcp_config") {
      return {
        serverName: "eostage-rs",
        cliPath: "eostage-cli",
        cliFound: true,
        cliSource: "search_dirs",
        port: 41234,
        usesPlaceholderPort: true,
        tokenEnvName: "EOSTAGE_MCP_TOKEN",
        claudeDesktopJson: "{}",
        cursorJson: "{}",
        codexCliToml: "",
        codexCliCommand: "",
        claudeCodeCommand: "",
        geminiCliJson: "{}",
        notes: [],
      } as T;
    }
    return undefined as T;
  };

  // Inject rogue extra fields to confirm deny_unknown_fields protection.
  await acpInstallAdapter(
    { adapterId: "codex_cli", extraField: "nope" } as unknown as Parameters<
      typeof acpInstallAdapter
    >[0],
    fakeInvoke,
  );
  await acpSessionSetModel(
    { sessionId: "acp-sess-1", modelId: "gemini-2.5-pro", bogus: 123 } as unknown as Parameters<
      typeof acpSessionSetModel
    >[0],
    fakeInvoke,
  );
  await acpRespondQuestion(
    {
      sessionId: "acp-sess-1",
      requestId: "q-1",
      answers: [
        { questionId: "item-1", selectedOptionIds: ["a"], extraAns: true } as unknown as {
          questionId: string;
          selectedOptionIds: string[];
        },
      ],
      unknownRoot: true,
    } as unknown as Parameters<typeof acpRespondQuestion>[0],
    fakeInvoke,
  );
  await acpHistoryList({ workspaceId: "ws-1", limit: 25 }, fakeInvoke);
  await acpHistoryLoad("acph-1", fakeInvoke);
  await acpHistoryDelete("acph-1", fakeInvoke);
  await acpSessionResume(
    { historySessionId: "acph-1", injectBuiltinMcp: true, rogue: "x" } as unknown as Parameters<
      typeof acpSessionResume
    >[0],
    fakeInvoke,
  );
  await acpExternalMcpConfig({ port: 51234 }, fakeInvoke);

  assert.deepEqual(
    calls.map((c) => c.cmd),
    [
      "acp_install_adapter",
      "acp_session_set_model",
      "acp_respond_question",
      "acp_history_list",
      "acp_history_load",
      "acp_history_delete",
      "acp_session_resume",
      "acp_external_mcp_config",
    ],
  );
  assert.deepEqual(Object.keys((calls[0].args?.request as Record<string, unknown>) ?? {}), [
    "adapterId",
  ]);
  assert.deepEqual(Object.keys((calls[1].args?.request as Record<string, unknown>) ?? {}), [
    "sessionId",
    "modelId",
  ]);
  const qReq = calls[2].args?.request as Record<string, unknown>;
  assert.equal("unknownRoot" in qReq, false);
  const qAns = (qReq.answers as Array<Record<string, unknown>>)[0];
  assert.equal("extraAns" in qAns, false);
  assert.deepEqual(calls[3].args, { workspaceId: "ws-1", limit: 25 });
  assert.deepEqual(calls[4].args, { sessionId: "acph-1" });
  assert.deepEqual(calls[5].args, { sessionId: "acph-1" });
  assert.equal("rogue" in ((calls[6].args?.request as Record<string, unknown>) ?? {}), false);
  assert.deepEqual(calls[7].args, { port: 51234 });

  // Event listeners filter by adapterId / sessionId and clean up properly.
  const handlers = new Map<string, (ev: { payload: unknown }) => void>();
  let unlistens = 0;
  const fakeListen = async <T>(
    event: string,
    handler: (ev: { payload: T }) => void,
  ) => {
    handlers.set(event, handler as (ev: { payload: unknown }) => void);
    return () => {
      unlistens += 1;
      handlers.delete(event);
    };
  };

  const progress: string[] = [];
  const models: string[] = [];
  const questions: string[] = [];

  const u1 = await onAcpInstallProgress((e) => progress.push(e.line), {
    adapterId: "codex_cli",
    listener: fakeListen,
  });
  const u2 = await onAcpModelsChanged((e) => models.push(e.currentModelId ?? ""), {
    sessionId: "s-1",
    listener: fakeListen,
  });
  const u3 = await onAcpQuestion((e) => questions.push(e.requestId), {
    sessionId: "s-1",
    listener: fakeListen,
  });

  handlers.get(ACP_EVENT_INSTALL_PROGRESS)!({
    payload: { adapterId: "gemini_cli", packageName: "p", stage: "installing", line: "skip" },
  });
  handlers.get(ACP_EVENT_INSTALL_PROGRESS)!({
    payload: { adapterId: "codex_cli", packageName: "p", stage: "installing", line: "keep" },
  });
  handlers.get(ACP_EVENT_MODELS_CHANGED)!({
    payload: { sessionId: "s-2", agentSessionId: "a", currentModelId: "skip", availableModels: [] },
  });
  handlers.get(ACP_EVENT_MODELS_CHANGED)!({
    payload: { sessionId: "s-1", agentSessionId: "a", currentModelId: "keep-m", availableModels: [] },
  });
  handlers.get(ACP_EVENT_QUESTION)!({
    payload: {
      sessionId: "s-2",
      agentSessionId: "a",
      requestId: "skip-q",
      source: "request",
      expectsResponse: true,
      prompt: "?",
      multiSelect: false,
      allowFreeText: false,
      options: [],
      questions: [],
    },
  });
  handlers.get(ACP_EVENT_QUESTION)!({
    payload: {
      sessionId: "s-1",
      agentSessionId: "a",
      requestId: "keep-q",
      source: "request",
      expectsResponse: true,
      prompt: "?",
      multiSelect: false,
      allowFreeText: false,
      options: [],
      questions: [],
    },
  });

  assert.deepEqual(progress, ["keep"]);
  assert.deepEqual(models, ["keep-m"]);
  assert.deepEqual(questions, ["keep-q"]);

  u1();
  u2();
  u3();
  assert.equal(unlistens, 3);
});

test("acpDiscoverAdaptersWithRuntime handles object envelope and legacy array, and formatAcpShellError localizes ACP_NODE_RUNTIME_MISSING", async () => {
  const {
    acpDiscoverAdaptersWithRuntime,
    formatAcpShellError,
  } = await import("./acpClient.ts");

  const objectInvoke: AcpInvoker = async <T>(cmd: string): Promise<T> => {
    assert.equal(cmd, "acp_discover_adapters");
    return {
      adapters: [
        {
          adapterId: "gemini_cli",
          displayName: "Gemini CLI",
          status: "not_installed",
          args: [],
          installable: true,
        },
      ],
      npmAvailable: false,
      nodeAvailable: false,
    } as T;
  };

  const withRuntime = await acpDiscoverAdaptersWithRuntime(objectInvoke);
  assert.equal(withRuntime.npmAvailable, false);
  assert.equal(withRuntime.nodeAvailable, false);
  assert.equal(withRuntime.adapters.length, 1);

  const adaptersOnly = await acpDiscoverAdapters(objectInvoke);
  assert.equal(adaptersOnly.length, 1);
  assert.equal(adaptersOnly[0].adapterId, "gemini_cli");

  const localized = formatAcpShellError(
    {
      code: "ACP_NODE_RUNTIME_MISSING",
      message_key: "acp.node_runtime_missing",
      context: JSON.stringify({ detail: "ACP_NODE_RUNTIME_MISSING: npm was not found" }),
    },
    "fallback",
  );
  assert.ok(localized.includes("nodejs.org"));
  assert.ok(localized.includes("conda install -c conda-forge nodejs"));
  assert.equal(localized.includes("ACP_NODE_RUNTIME_MISSING:"), false);
});

test("EXTERNAL_MCP_HOST_SESSION_ID isolates external MCP map-layer loads from active ACP sessions", async () => {
  assert.equal(EXTERNAL_MCP_HOST_SESSION_ID, "eostage-external-mcp-host");

  const listeners: Array<(ev: { payload: unknown }) => void> = [];
  let unlistenCount = 0;
  const fakeListen = async <T>(
    event: string,
    handler: (ev: { payload: T }) => void,
  ) => {
    assert.equal(event, ACP_EVENT_MAP_LAYER_LOAD);
    const wrapped = handler as (ev: { payload: unknown }) => void;
    listeners.push(wrapped);
    return () => {
      unlistenCount += 1;
      const idx = listeners.indexOf(wrapped);
      if (idx >= 0) listeners.splice(idx, 1);
    };
  };

  const externalReceived: AcpMapLayerLoadEvent[] = [];
  const acpSessionReceived: AcpMapLayerLoadEvent[] = [];

  const unsubExternal = await onAcpMapLayerLoad(
    (ev) => externalReceived.push(ev),
    { sessionId: EXTERNAL_MCP_HOST_SESSION_ID, listener: fakeListen },
  );
  const unsubAcp = await onAcpMapLayerLoad(
    (ev) => acpSessionReceived.push(ev),
    { sessionId: "acp-sess-live-1", listener: fakeListen },
  );

  const emit = (payload: AcpMapLayerLoadEvent) => {
    for (const fn of [...listeners]) {
      fn({ payload });
    }
  };

  emit({
    source: "acp_mcp_bridge",
    sessionId: EXTERNAL_MCP_HOST_SESSION_ID,
    mapScope: `agent:${EXTERNAL_MCP_HOST_SESSION_ID}`,
    layer: {
      layerId: "ext-layer-1",
      title: "External Velocity",
      sourcePath: "/ws/ext_vel.tif",
      layerKind: "insar_velocity",
      opacity: 0.85,
      flyTo: true,
      bbox: [101.0, 29.0, 102.0, 30.0],
    },
  });
  emit({
    source: "acp_mcp_bridge",
    sessionId: "acp-sess-live-1",
    mapScope: "agent:acp-sess-live-1",
    layer: {
      layerId: "acp-layer-1",
      title: "ACP Velocity",
      sourcePath: "/ws/acp_vel.tif",
      layerKind: "insar_velocity",
      opacity: 0.9,
      flyTo: true,
    },
  });
  emit({
    source: "acp_mcp_bridge",
    sessionId: "acp-sess-other",
    mapScope: "agent:acp-sess-other",
    layer: {
      layerId: "other-layer-1",
      title: "Other Session Layer",
      sourcePath: "/ws/other.tif",
      layerKind: "raster",
      opacity: 1,
      flyTo: false,
    },
  });

  assert.equal(externalReceived.length, 1);
  assert.equal(externalReceived[0].layer.layerId, "ext-layer-1");
  assert.equal(acpSessionReceived.length, 1);
  assert.equal(acpSessionReceived[0].layer.layerId, "acp-layer-1");

  unsubExternal();
  unsubAcp();
  assert.equal(unlistenCount, 2);
});
