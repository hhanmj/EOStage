import test from "node:test";
import assert from "node:assert/strict";

import {
  ACP_EVENT_AOI_CHANGED,
  ACP_EVENT_MAP_LAYER_LOAD,
  ACP_EVENT_PERMISSION_REQUEST,
  ACP_EVENT_SEARCH_UPDATED,
  ACP_EVENT_SESSION_UPDATE,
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
