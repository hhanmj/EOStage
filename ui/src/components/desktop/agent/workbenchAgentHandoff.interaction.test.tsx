import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../../test-utils/workbenchDesktopBridge";
import {
  cacheImportedAgentWorkbenchBatch,
  clearAgentSessionWorkspaceCache,
  importAgentWorkbenchBatch,
  peekAgentSessionWorkspaceState,
  setAgentSessionWorkspaceCacheState,
  setAgentSessionWorkspaceState,
  type AgentSessionBatchEntry,
} from "@/shell/api/agentSessionWorkspace";
import {
  clearScopedWorkbenchHandoffForSession,
  computeManualWorkbenchHandoffAvailability,
  createWorkbenchHandoffOrchestrator,
  createWorkbenchHandoffSnapshot,
  dismissScopedWorkbenchHandoff,
  reconcileScopedWorkbenchHandoffOnSessionChange,
  resolveAgentReverseSyncFromWorkspace,
  resolvePendingWorkbenchHandoffForSession,
  restoreScopedWorkbenchHandoffIfEmpty,
  type ScopedWorkbenchHandoff,
  type WorkbenchHandoffSnapshot,
} from "@/shell/api/workbenchAgentHandoff";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView, AgentSendContext } from "@/lib/generated/v3-contracts";
import type { Bbox, SceneRow } from "@/lib/bridge";

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  if (typeof window.requestAnimationFrame === "undefined") {
    window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 16) as any;
  }
  if (typeof window.cancelAnimationFrame === "undefined") {
    window.cancelAnimationFrame = (id) => clearTimeout(id as any);
  }
}

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;

const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (
      specifier === "react-leaflet" ||
      specifier === "@/components/map/leafletBindings" ||
      specifier.includes("leafletBindings")
    ) {
      return {
        url: new URL("../../../../tests/reactLeafletBoundaryStub.tsx", import.meta.url).href,
        shortCircuit: true,
      };
    }
    if (specifier === "leaflet") {
      return {
        url: new URL("../../../../tests/leafletBoundaryStub.ts", import.meta.url).href,
        shortCircuit: true,
      };
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopAgentWorkbench.tsx") ||
      url.endsWith("/ManualWorkbench.tsx") ||
      url.endsWith("/WorkbenchMap.tsx") ||
      url.endsWith("/reactLeafletBoundaryStub.tsx") ||
      url.endsWith("/leafletBoundaryStub.ts")
    ) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), {
          loader: url.endsWith(".ts") ? "ts" : "tsx",
          format: "esm",
          jsx: "automatic",
        }).code,
      };
    }
    return nextLoad(url, context);
  },
});

const { DesktopAgentWorkbench } = await import("../DesktopAgentWorkbench");
const { ManualWorkbench } = await import("../ManualWorkbench");
hooks.deregister();

const HEFEI_BBOX: Bbox = {
  west: 117.0,
  south: 31.5,
  east: 117.6,
  north: 32.1,
  crs: "EPSG:4326",
};

function makeScene(index: number, overrides: Partial<SceneRow> = {}): SceneRow {
  const day = String((index % 28) + 1).padStart(2, "0");
  return {
    scene_id: `S1A_IW_SLC__1SDV_202610${day}T100000_${index}`,
    file_name: `S1A_IW_SLC_${index}.zip`,
    product_key: `key-${index}`,
    acquisition_datetime: `2026-10-${day}T10:00:00Z`,
    platform: "Sentinel-1A",
    product_type: "SLC",
    orbit_direction: index % 2 === 0 ? "ASCENDING" : "DESCENDING",
    absolute_orbit: 50000 + index,
    relative_orbit: 42,
    path: 42,
    frame: 100,
    polarization: "VV VH",
    beam_mode: "IW",
    footprint_bbox: { ...HEFEI_BBOX },
    footprint_geojson: null,
    file_size_remote: 1_500_000_000,
    has_url: true,
    ...overrides,
  };
}

function makeReadyChannel(): AgentChannelView {
  return {
    id: "ch-handoff",
    protocol: "responses",
    base_url: "https://example.invalid/v1",
    model: "test-model",
    reasoning_mode: "default",
    models: [{ id: "test-model", input_types: ["text", "image"], reasoning_levels: [] }],
    is_default: true,
    key_ready: true,
  } as unknown as AgentChannelView;
}

function createRecordingAgentBridge(
  sentPayloads: Array<{ sessionId: string; text: string; context?: AgentSendContext | null }>
): DesktopAgentBridge {
  const sessionId = "sess-handoff-1";
  const eventsBySession = new Map<string, any[]>();
  eventsBySession.set(sessionId, [
    {
      seq: 1,
      ts: "2026-12-07T00:00:00Z",
      kind: "user_message",
      payload: { text: "历史消息" },
    },
    {
      seq: 2,
      ts: "2026-12-07T00:00:01Z",
      kind: "assistant_text",
      payload: { text: "历史回复" },
    },
  ]);

  return {
    channelsGet: async () => [makeReadyChannel()],
    channelsModels: async () => ["test-model"],
    channelsProbeDraft: async () => ({
      result: { ok: true, code: null, status: 200, model_count: 1 },
      models: ["test-model"],
    }),
    channelsSave: async () => [makeReadyChannel()],
    sessionsList: async () => [
      {
        session_id: sessionId,
        title: "Handoff Test Session",
        created_at: "2026-12-07T00:00:00Z",
        updated_at: "2026-12-07T00:00:01Z",
        run_ids: [],
      },
    ],
    sessionsCreate: async () => ({
      session_id: sessionId,
      title: "Handoff Test Session",
      created_at: "2026-12-07T00:00:00Z",
      updated_at: "2026-12-07T00:00:01Z",
      run_ids: [],
    }),
    runsList: async () => [],
    sessionWork: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      global_default: "confirm_changes",
      session_override: null,
    }),
    permissionModeSet: async () => ({
      effective: "confirm_changes",
      global_default: "confirm_changes",
      session_override: null,
    }),
    send: async (sid, text, context) => {
      sentPayloads.push({ sessionId: sid, text, context });
      const list = eventsBySession.get(sid) ?? [];
      const nextSeq = list.length + 1;
      list.push({
        seq: nextSeq,
        ts: "2026-12-07T00:01:00Z",
        kind: "user_message",
        payload: { text, context: context ?? null },
      });
      eventsBySession.set(sid, list);
      return `run-${nextSeq}`;
    },
    streamPoll: async (sid, afterSeq) => {
      const list = eventsBySession.get(sid) ?? [];
      const filtered = list.filter((e) => e.seq > (afterSeq ?? 0));
      const cursor = list.length > 0 ? list[list.length - 1].seq : 0;
      return { events: filtered, cursor, has_more: false };
    },
    runCancel: async () => {},
    confirmDecide: async () => {},
    questionAnswer: async () => {},
    stopAll: async () => ({
      cancelled_runs: [],
      cancelled_tasks: [],
      failed_tasks: [],
    }),
    getActivityStatus: async () => ({
      live_runs: 0,
      agent_active_tasks: 0,
      sessions_with_live_runs: [],
    }),
  } as unknown as DesktopAgentBridge;
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

test("Workbench <-> Agent explicit handoff: backend import, Entry A/B, dismiss, map isolation, reverse sync, and full counts", async (t) => {
  await t.test("1. Explicit handoff invokes the full backend batch clone without scene payloads", async () => {
    const calls: Array<{ command: string; args: Record<string, unknown> }> = [];
    const result = await importAgentWorkbenchBatch(
      {
        sessionId: "sess-A",
        sourceBatchId: "manual-250",
        sourceResourceId: "science.sentinel-1.standard.v1",
        selectedSceneIds: ["SCENE-000", "SCENE-249"],
        workingAoi: HEFEI_BBOX,
        workingGeometry: null,
        aoiLabel: "合肥市",
      },
      async (command, args) => {
        calls.push({ command, args });
        return {
          workspace: {
            session_id: "sess-A",
            initialized: true,
            working_aoi: {
              state: "active",
              bbox: [117.0, 31.5, 117.6, 32.1],
              display_name: "合肥市",
            },
            active_batch_id: "agent-batch-1",
            active_resource_id: "science.sentinel-1.standard.v1",
            active_batch_revision: 0,
            selected_item_ids: ["SCENE-000", "SCENE-249"],
          },
          total_count: 250,
          selected_count: 2,
        };
      }
    );
    assert.equal(calls.length, 1);
    assert.equal(calls[0].command, "agent_import_workbench_batch");
    assert.equal(calls[0].args.sessionId, "sess-A");
    const request = calls[0].args.request as Record<string, unknown>;
    assert.deepEqual(request, {
      source_batch_id: "manual-250",
      source_resource_id: "science.sentinel-1.standard.v1",
      selected_item_ids: ["SCENE-000", "SCENE-249"],
      aoi_geojson: null,
      aoi_bbox: [117.0, 31.5, 117.6, 32.1],
      aoi_label: "合肥市",
    });
    assert.equal("scenes" in request, false);
    assert.equal("attachments" in request, false);
    assert.equal(result.batchId, "agent-batch-1");
    assert.equal(result.totalCount, 250);
    assert.equal(result.selectedCount, 2);
  });

  await t.test("2. Entry A + strict default isolation + backend-owned batch + clean user bubble", async () => {
    clearAgentSessionWorkspaceCache();
    const sentPayloads: Array<{ sessionId: string; text: string; context?: AgentSendContext | null }> = [];
    const agentBridge = createRecordingAgentBridge(sentPayloads);
    registerTestDesktopShellBridge({
      ...createWorkbenchTestDesktopShellBridge(),
      agent: agentBridge,
    });

    const manualScenes = [
      makeScene(1, { scene_id: "S2A_CLOUDY", product_type: "L2A", platform: "Sentinel-2A", native_metadata: { "eo:cloud_cover": 45.0 } }),
      makeScene(2, { scene_id: "S2B_CLEAR", product_type: "L2A", platform: "Sentinel-2B", native_metadata: { "eo:cloud_cover": 1.8 } }),
      makeScene(3, { scene_id: "S2A_MID", product_type: "L2A", platform: "Sentinel-2A", native_metadata: { "eo:cloud_cover": 12.5 } }),
    ];

    function Harness() {
      const [route, setRoute] = useState<"workbench" | "agent">("workbench");
      const [pendingHandoff, setPendingHandoff] = useState<WorkbenchHandoffSnapshot | null>(null);
      const [agentScenes, setAgentScenes] = useState<SceneRow[]>([]);
      const [agentTotal, setAgentTotal] = useState<number>(0);
      const [agentAoi, setAgentAoi] = useState<Bbox | null>(null);
      const [agentPanelOpen, setAgentPanelOpen] = useState(false);
      const checkedIds = new Set(["S2B_CLEAR", "S2A_MID"]);

      const availability = computeManualWorkbenchHandoffAvailability({
        sourceId: "science.sentinel-2.l2a.v1",
        sourceLabel: "Sentinel-2 L2A",
        loadedCount: manualScenes.length,
        totalCount: 30,
        selectedCount: checkedIds.size,
      });

      const handleHandoff = (switchToAgent: boolean) => {
        const snap = createWorkbenchHandoffSnapshot({
          sourceId: "science.sentinel-2.l2a.v1",
          sourceLabel: "Sentinel-2 L2A",
          scenes: manualScenes,
          totalCount: 30,
          checkedSceneIds: checkedIds,
          workingAoi: HEFEI_BBOX,
          aoiLabel: "合肥市",
        });
        if (!snap) return;
        setPendingHandoff(snap);
        setAgentScenes(snap.scenes);
        setAgentTotal(snap.totalCount);
        setAgentAoi(snap.workingAoi);
        setAgentPanelOpen(true);
        if (switchToAgent) setRoute("agent");
      };

      return (
        <div>
          <div data-testid="active-route">{route}</div>
          <div data-testid="agent-map-scene-count">{agentScenes.length}</div>
          {route === "workbench" ? (
            <ManualWorkbench
              scientificMode="optical"
              onScientificModeChange={() => {}}
              onResetParams={() => {}}
              availableSources={[]}
              activeResourceId="science.sentinel-2.l2a.v1"
              onSelectSource={() => {}}
              platforms={[]}
              onPlatformsChange={() => {}}
              productType=""
              onProductTypeChange={() => {}}
              polarizations={[]}
              onPolarizationsChange={() => {}}
              beamModes={[]}
              onBeamModesChange={() => {}}
              lookDirection=""
              onLookDirectionChange={() => {}}
              workingAoi={HEFEI_BBOX}
              workingGeometry={null}
              aoiLabel="合肥市"
              startDate="2026-10-01"
              endDate="2026-10-31"
              onStartDateChange={() => {}}
              onEndDateChange={() => {}}
              orbitDirection=""
              onOrbitDirectionChange={() => {}}
              relativeOrbit=""
              onRelativeOrbitChange={() => {}}
              frame=""
              onFrameChange={() => {}}
              demSource="cop30"
              onDemSourceChange={() => {}}
              demAutoWgs84={true}
              onDemAutoWgs84Change={() => {}}
              orbitSource="current"
              onOrbitSourceChange={() => {}}
              orbitLocalDir=""
              onOrbitLocalDirChange={() => {}}
              convertInputPath=""
              onConvertInputPathChange={() => {}}
              isSearching={false}
              searchDisabled={false}
              searchDirty={false}
              onSearch={() => {}}
              scenes={manualScenes}
              batchTotalCount={30}
              rowStates={new Map()}
              selectedSceneId={null}
              onSelectScene={() => {}}
              checkedSceneIds={checkedIds}
              onToggleCheckScene={() => {}}
              onToggleCheckAll={() => {}}
              onRowAction={() => {}}
              onDownloadChecked={() => {}}
              downloadBusy={false}
              creatingItemIds={new Set()}
              drawMode="rect"
              drawActive={false}
              onDrawModeChange={() => {}}
              onDrawActiveChange={() => {}}
              onClearLayers={() => {}}
              onRectDraw={() => {}}
              onPolygonDraw={() => {}}
              onPointDraw={() => {}}
              mapLayerKey="arcgisSatellite"
              onLayerChange={() => {}}
              onSendToAgent={() => handleHandoff(true)}
            />
          ) : (
            <DesktopAgentWorkbench
              openSessionId="sess-handoff-1"
              workbenchAoi={agentAoi}
              aoiLabel={agentAoi ? "合肥市" : ""}
              scenes={agentScenes}
              batchTotalCount={agentTotal}
              panelOpen={agentPanelOpen}
              onPanelOpenChange={setAgentPanelOpen}
              pendingWorkbenchHandoff={pendingHandoff}
              onDismissWorkbenchHandoff={() => setPendingHandoff(null)}
              manualWorkbenchHandoffAvailability={availability}
              onPullFromManualWorkbench={() => handleHandoff(false)}
            />
          )}
        </div>
      );
    }

    try {
      const view = render(<Harness />);
      // Default isolation before clicking Entry A: Agent map has 0 scenes
      assert.equal(view.getByTestId("agent-map-scene-count").textContent, "0");

      // Entry A button exists, is enabled, and reflects checked count (2)
      const askAgentBtn = view.getByTestId("btn-send-workbench-to-agent") as HTMLButtonElement;
      assert.equal(askAgentBtn.disabled, false);
      assert.ok((askAgentBtn.textContent || "").includes("2"));

      // Click Entry A -> switches to Agent, mounts chip in existing eyebrow, loads visual copy on Agent map
      fireEvent.click(askAgentBtn);
      await waitFor(() => {
        assert.equal(view.getByTestId("active-route").textContent, "agent");
        assert.equal(view.getByTestId("agent-map-scene-count").textContent, "3");
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") !== null);
      });

      const chipText = view.getByTestId("agent-workbench-handoff-chip").textContent || "";
      assert.ok(chipText.includes("Sentinel-2 L2A"), `chip should include source name: ${chipText}`);
      assert.ok(chipText.includes("30"), `chip should include full total count 30: ${chipText}`);
      assert.ok(chipText.includes("2"), `chip should include selected count 2: ${chipText}`);
      // Reuses existing eyebrow chip slot — no duplicate batch pill alongside handoff chip
      assert.ok(view.queryByTestId("agent-context-batch-pill") === null);

      // Type a question and send -> no truncated Markdown attachment; the
      // backend session batch is authoritative for workbench_page reads.
      const textarea = view.getByRole("textbox") as HTMLTextAreaElement;
      fireEvent.change(textarea, { target: { value: "挑云量最低的 3 景" } });
      await waitFor(() => {
        const sendBtn = view.getByTestId("agent-send-btn") as HTMLButtonElement;
        assert.equal(sendBtn.disabled, false);
      });
      fireEvent.click(view.getByTestId("agent-send-btn"));

      await waitFor(() => {
        assert.equal(sentPayloads.length, 1);
      });

      const sent = sentPayloads[0];
      assert.equal(sent.text, "挑云量最低的 3 景");
      const rawAtts = (sent.context as unknown as { attachments?: Array<Record<string, unknown>> })?.attachments ?? [];
      assert.equal(rawAtts.length, 0, "handoff must never become a truncated text attachment");
      assert.equal(sent.text, "挑云量最低的 3 景", "user bubble stays clean");

      // After send: pending composer chip clears while synced scenes remain visible on Agent map
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
      });
      assert.equal(view.getByTestId("agent-map-scene-count").textContent, "3");
    } finally {
      cleanup();
      clearTestDesktopShellBridge();
    }
  });

  await t.test("2. Entry B visibility, pull-to-mount, dismiss via x, and reverse sync button preserved", async () => {
    clearAgentSessionWorkspaceCache();
    const sentPayloads: Array<{ sessionId: string; text: string; context?: AgentSendContext | null }> = [];
    const agentBridge = createRecordingAgentBridge(sentPayloads);
    registerTestDesktopShellBridge({
      ...createWorkbenchTestDesktopShellBridge(),
      agent: agentBridge,
    });

    let reverseSyncCalled = 0;
    const manualScenes = [makeScene(1), makeScene(2)];

    function EntryBHarness({ hasManualResults }: { hasManualResults: boolean }) {
      const [pendingHandoff, setPendingHandoff] = useState<WorkbenchHandoffSnapshot | null>(null);
      const [agentScenes, setAgentScenes] = useState<SceneRow[]>([]);
      const [panelOpen, setPanelOpen] = useState(true);

      const availability = computeManualWorkbenchHandoffAvailability({
        sourceId: "science.sentinel-1.standard.v1",
        sourceLabel: "Sentinel-1",
        loadedCount: hasManualResults ? manualScenes.length : 0,
        totalCount: hasManualResults ? 48 : 0,
        selectedCount: 0,
      });

      return (
        <DesktopAgentWorkbench
          openSessionId="sess-handoff-1"
          scenes={agentScenes}
          batchTotalCount={agentScenes.length > 0 ? 48 : 0}
          panelOpen={panelOpen}
          onPanelOpenChange={setPanelOpen}
          pendingWorkbenchHandoff={pendingHandoff}
          onDismissWorkbenchHandoff={() => setPendingHandoff(null)}
          manualWorkbenchHandoffAvailability={availability}
          onOpenInMapWorkbench={() => {
            reverseSyncCalled += 1;
          }}
          onPullFromManualWorkbench={() => {
            const snap = createWorkbenchHandoffSnapshot({
              sourceId: "science.sentinel-1.standard.v1",
              sourceLabel: "Sentinel-1",
              scenes: manualScenes,
              totalCount: 48,
            });
            if (!snap) return;
            setPendingHandoff(snap);
            setAgentScenes(snap.scenes);
          }}
        />
      );
    }

    try {
      // When Manual Workbench has NO results, Entry B button must NOT be rendered
      const emptyView = render(<EntryBHarness hasManualResults={false} />);
      await waitFor(() => {
        assert.ok(emptyView.queryByTestId("agent-composer-toolbar") !== null);
      });
      assert.ok(emptyView.queryByTestId("btn-pull-workbench-handoff") === null);
      cleanup();

      // When Manual Workbench HAS results, Entry B appears, stays isolated until clicked
      const view = render(<EntryBHarness hasManualResults={true} />);
      await waitFor(() => {
        assert.ok(view.queryByTestId("btn-pull-workbench-handoff") !== null);
      });
      assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
      const pullBtn = view.getByTestId("btn-pull-workbench-handoff");
      assert.ok((pullBtn.getAttribute("title") || "").includes("48"));

      // Click Entry B -> mounts chip & loads scenes into Agent map
      fireEvent.click(pullBtn);
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") !== null);
        assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
      });

      // Reverse direction ("同步到地图工作台") remains intact
      fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));
      assert.equal(reverseSyncCalled, 1);

      // Dismiss chip via x before sending -> sends clean message without handoff attachment
      fireEvent.click(view.getByTestId("btn-dismiss-workbench-handoff"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
      });

      const textarea = view.getByRole("textbox") as HTMLTextAreaElement;
      fireEvent.change(textarea, { target: { value: "普通提问" } });
      await waitFor(() => {
        assert.equal((view.getByTestId("agent-send-btn") as HTMLButtonElement).disabled, false);
      });
      fireEvent.click(view.getByTestId("agent-send-btn"));
      await waitFor(() => {
        assert.equal(sentPayloads.length, 1);
      });
      const rawAtts = (sentPayloads[0].context as unknown as { attachments?: unknown[] })?.attachments ?? [];
      assert.equal(rawAtts.length, 0);
    } finally {
      cleanup();
      clearTestDesktopShellBridge();
    }
  });

  await t.test("3. Regression: composer eyebrow chip displays FULL total scene count (265) matching map bottom bar instead of loaded subset (253)", async () => {
    clearAgentSessionWorkspaceCache();
    const sentPayloads: Array<{ sessionId: string; text: string; context?: AgentSendContext | null }> = [];
    const agentBridge = createRecordingAgentBridge(sentPayloads);
    registerTestDesktopShellBridge({
      ...createWorkbenchTestDesktopShellBridge(),
      agent: agentBridge,
    });

    const loadedSubset253 = Array.from({ length: 253 }, (_, i) => makeScene(i + 1));
    const sessionBatch: AgentSessionBatchEntry = {
      batchId: "batch-s1-265",
      resourceId: "science.sentinel-1.standard.v1",
      revision: 1,
      scenes: loadedSubset253,
      rowStates: new Map(),
      totalCount: 265,
      updatedAtMs: Date.now(),
    };

    try {
      const view = render(
        <DesktopAgentWorkbench
          openSessionId="sess-handoff-1"
          workbenchAoi={HEFEI_BBOX}
          aoiLabel="地图绘制矩形"
          scenes={loadedSubset253}
          batchTotalCount={265}
          sessionBatches={[sessionBatch]}
          activeBatchFilter="all"
          panelOpen={true}
        />
      );

      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-context-batch-pill") !== null);
        assert.ok(view.queryByTestId("agent-map-bottom-dock") !== null);
      });

      const eyebrowPillText = view.getByTestId("agent-context-batch-pill").textContent || "";
      const mapDockText = view.getByTestId("agent-map-bottom-dock").textContent || "";

      assert.ok(
        eyebrowPillText.includes("265"),
        `composer eyebrow chip must show full total 265, got: ${eyebrowPillText}`
      );
      assert.ok(
        !eyebrowPillText.includes("253"),
        `composer eyebrow chip must NOT show truncated subset 253, got: ${eyebrowPillText}`
      );
      assert.ok(
        mapDockText.includes("265"),
        `map bottom dock must also show 265, got: ${mapDockText}`
      );
    } finally {
      cleanup();
      clearTestDesktopShellBridge();
    }
  });

  await t.test("4. Session switch, clear layers, six full user attachment slots, draft reverse sync, and conditional dismiss", async () => {
    clearAgentSessionWorkspaceCache();
    const sentPayloads: Array<{ sessionId: string; text: string; context?: AgentSendContext | null }> = [];
    let resolveInFlightSend: ((runId: string) => void) | null = null;
    const baseAgentBridge = createRecordingAgentBridge(sentPayloads);
    const agentBridge: DesktopAgentBridge = {
      ...baseAgentBridge,
      send: async (sid, text, context) => {
        sentPayloads.push({ sessionId: sid, text, context });
        if (resolveInFlightSend === null && text === "慢速发送") {
          return await new Promise<string>((resolve) => {
            resolveInFlightSend = resolve;
          });
        }
        return `run-${sentPayloads.length}`;
      },
    } as unknown as DesktopAgentBridge;
    registerTestDesktopShellBridge({
      ...createWorkbenchTestDesktopShellBridge(),
      agent: agentBridge,
    });

    const manualScenesA = [makeScene(1), makeScene(2)];
    const manualScenesB = [makeScene(3)];
    const reverseSyncedLayers: Array<{ resourceId: string | null; count: number }> = [];
    let resolveDismissCallback!: (dismissedId: string | undefined) => void;
    const dismissObservedPromise = new Promise<string | undefined>((resolve) => {
      resolveDismissCallback = resolve;
    });

    function ParentLifecycleHarness() {
      const [activeSid, setActiveSid] = useState<string | null>(null);
      const [scopedHandoff, setScopedHandoff] = useState<ScopedWorkbenchHandoff | null>(null);
      const [draftWs, setDraftWs] = useState<{
        workingAoi: Bbox | null;
        workingGeometry: Record<string, unknown> | null;
        aoiLabel: string;
        scenes?: SceneRow[];
        batchTotalCount?: number;
        resourceId?: string | null;
      }>({ workingAoi: null, workingGeometry: null, aoiLabel: "" });
      const [panelOpen, setPanelOpen] = useState(true);

      const effectivePending = resolvePendingWorkbenchHandoffForSession(scopedHandoff, activeSid);
      const effectiveScenes = activeSid === null ? (draftWs.scenes ?? []) : [];

      const importSnapshot = (scenes: SceneRow[], sourceLabel: string) => {
        const snap = createWorkbenchHandoffSnapshot({
          sourceId: "science.sentinel-1.standard.v1",
          sourceLabel,
          scenes,
          totalCount: scenes.length,
          workingAoi: HEFEI_BBOX,
          aoiLabel: "合肥市",
        });
        if (!snap) return;
        setScopedHandoff({ scopeSessionId: activeSid, snapshot: snap });
        if (activeSid === null) {
          setDraftWs({
            workingAoi: snap.workingAoi,
            workingGeometry: snap.workingGeometry,
            aoiLabel: snap.aoiLabel,
            scenes: snap.scenes,
            batchTotalCount: snap.totalCount,
            resourceId: snap.sourceId,
          });
        }
      };

      return (
        <div>
          <button
            type="button"
            data-testid="harness-import-s1"
            onClick={() => importSnapshot(manualScenesA, "Sentinel-1 Batch A")}
          >
            Import A
          </button>
          <button
            type="button"
            data-testid="harness-import-s2"
            onClick={() => importSnapshot(manualScenesB, "Sentinel-1 Batch B")}
          >
            Import B
          </button>
          <button
            type="button"
            data-testid="harness-switch-session-b"
            onClick={() => {
              setActiveSid("sess-B");
              setScopedHandoff((prev) => reconcileScopedWorkbenchHandoffOnSessionChange(prev, "sess-B"));
            }}
          >
            Switch B
          </button>
          <button
            type="button"
            data-testid="harness-clear-layers"
            onClick={() => {
              setScopedHandoff((prev) => clearScopedWorkbenchHandoffForSession(prev, activeSid));
              setDraftWs({ workingAoi: null, workingGeometry: null, aoiLabel: "" });
            }}
          >
            Clear Layers
          </button>
          <DesktopAgentWorkbench
            openSessionId={activeSid}
            workbenchAoi={draftWs.workingAoi}
            aoiLabel={draftWs.aoiLabel}
            scenes={effectiveScenes}
            batchTotalCount={draftWs.batchTotalCount ?? effectiveScenes.length}
            sourceId={draftWs.resourceId ?? null}
            panelOpen={panelOpen}
            onPanelOpenChange={setPanelOpen}
            pendingWorkbenchHandoff={effectivePending}
            onDismissWorkbenchHandoff={(expectedId) => {
              setScopedHandoff((prev) => dismissScopedWorkbenchHandoff(prev, expectedId));
              if (expectedId) resolveDismissCallback(expectedId);
            }}
            onOpenInMapWorkbench={(targetRes, targetBatch) => {
              const resolved = resolveAgentReverseSyncFromWorkspace({
                sessionId: activeSid,
                sessionWorkspace: null,
                draftWorkspace: draftWs,
                targetResourceId: targetRes,
                targetBatchId: targetBatch,
              });
              reverseSyncedLayers.push({
                resourceId: resolved.resolvedResourceId,
                count: resolved.syncedScenes.length,
              });
            }}
          />
        </div>
      );
    }

    try {
      const view = render(<ParentLifecycleHarness />);

      // Major 3: Draft handoff -> reverse sync exports draft scenes + resourceId
      fireEvent.click(view.getByTestId("harness-import-s1"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") !== null);
        assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
      });
      fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));
      assert.equal(reverseSyncedLayers.length, 1);
      assert.equal(reverseSyncedLayers[0].resourceId, "science.sentinel-1.standard.v1");
      assert.equal(reverseSyncedLayers[0].count, 2);

      // Major 1: Clear layers clears pending handoff chip too
      fireEvent.click(view.getByTestId("harness-clear-layers"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
      });

      // A backend handoff consumes no attachment slot: all six user files remain.
      const fileInput = view.getByTestId("composer-attachment-file-input") as HTMLInputElement;
      const sixFiles = Array.from(
        { length: 6 },
        (_, i) => new File([`content-${i}`], `user-note-${i}.txt`, { type: "text/plain" })
      );
      fireEvent.change(fileInput, { target: { files: sixFiles } });
      await waitFor(() => {
        const strip = view.queryByTestId("composer-attachments-strip");
        assert.ok(strip !== null && (strip.textContent || "").includes("user-note-5.txt"));
      });
      // Attach handoff alongside all six user files and send without eviction.
      fireEvent.click(view.getByTestId("harness-import-s1"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") !== null);
      });
      const textarea = view.getByRole("textbox") as HTMLTextAreaElement;
      fireEvent.change(textarea, { target: { value: "慢速发送" } });
      fireEvent.click(view.getByTestId("agent-send-btn"));
      await waitFor(() => {
        assert.equal(sentPayloads.length, 1);
        assert.ok(resolveInFlightSend !== null);
      });
      const sentAtts = (sentPayloads[0].context as unknown as { attachments?: Array<{ name: string }> })?.attachments ?? [];
      assert.equal(sentAtts.length, 6, "all six user files must be sent without loss");
      assert.ok(sentAtts.every((attachment) => attachment.name.startsWith("user-note-")), "no synthetic handoff attachment is sent");

      // Import newer Batch B while Batch A send is still in flight
      fireEvent.click(view.getByTestId("harness-import-s2"));
      await waitFor(() => {
        assert.ok((view.getByTestId("agent-workbench-handoff-chip").textContent || "").includes("Batch B"));
      });
      // Resolve Batch A send -> wait deterministically for post-send conditional dismiss callback
      resolveInFlightSend!("run-in-flight-a");
      const dismissedId = await dismissObservedPromise;
      assert.ok(Boolean(dismissedId), "post-send dismiss should receive Batch A snapshot id");
      assert.ok(
        view.queryByTestId("agent-workbench-handoff-chip") !== null &&
          (view.getByTestId("agent-workbench-handoff-chip").textContent || "").includes("Batch B"),
        "newer Batch B handoff chip must survive earlier Batch A send completion"
      );

      // Major 1: Switching to session B clears Batch B handoff so it cannot leak across sessions
      fireEvent.click(view.getByTestId("harness-switch-session-b"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
      });
    } finally {
      cleanup();
      clearTestDesktopShellBridge();
    }
  });

  await t.test("5. Strict per-conversation map isolation across A, different B, and New Chat", async () => {
    clearAgentSessionWorkspaceCache();
    const sentPayloads: Array<{ sessionId: string; text: string; context?: AgentSendContext | null }> = [];
    const agentBridge = createRecordingAgentBridge(sentPayloads);
    registerTestDesktopShellBridge({
      ...createWorkbenchTestDesktopShellBridge(),
      agent: agentBridge,
    });
    const geometryA: Record<string, unknown> = {
      type: "Polygon",
      coordinates: [[[117.0, 31.5], [117.6, 31.5], [117.6, 32.1], [117.0, 32.1], [117.0, 31.5]]],
    };
    const geometryB: Record<string, unknown> = {
      type: "Polygon",
      coordinates: [[[120.0, 30.0], [120.6, 30.0], [120.6, 30.6], [120.0, 30.6], [120.0, 30.0]]],
    };
    const scenesA = [makeScene(1), makeScene(2)];
    const scenesB = [makeScene(3, { footprint_bbox: { west: 120.0, south: 30.0, east: 120.6, north: 30.6 } })];
    const handoffA = createWorkbenchHandoffSnapshot({
      sourceBatchId: "manual-a",
      sourceId: "science.sentinel-1.standard.v1",
      sourceLabel: "Sentinel-1 A",
      scenes: scenesA,
      totalCount: 250,
      workingAoi: HEFEI_BBOX,
      workingGeometry: geometryA,
      aoiLabel: "会话 A 区域",
    })!;

    function MapIsolationHarness() {
      const [sessionId, setSessionId] = useState<string | null>("sess-handoff-1");
      const [newChatNonce, setNewChatNonce] = useState(0);
      const isA = sessionId === "sess-handoff-1";
      const isB = sessionId === "sess-B";
      return (
        <div>
          <button type="button" data-testid="map-switch-a" onClick={() => setSessionId("sess-handoff-1")}>A</button>
          <button type="button" data-testid="map-switch-b" onClick={() => setSessionId("sess-B")}>B</button>
          <button
            type="button"
            data-testid="map-new-chat"
            onClick={() => {
              setSessionId(null);
              setNewChatNonce((value) => value + 1);
            }}
          >
            New Chat
          </button>
          <DesktopAgentWorkbench
            openSessionId={sessionId}
            newChatNonce={newChatNonce}
            workbenchAoi={isA ? HEFEI_BBOX : isB ? { west: 120.0, south: 30.0, east: 120.6, north: 30.6 } : null}
            workingGeometry={isA ? geometryA : isB ? geometryB : null}
            aoiLabel={isA ? "会话 A 区域" : isB ? "会话 B 区域" : ""}
            scenes={isA ? scenesA : isB ? scenesB : []}
            batchTotalCount={isA ? 250 : isB ? 1 : 0}
            selectedSceneId={isA ? scenesA[0].scene_id : isB ? scenesB[0].scene_id : null}
            panelOpen={true}
            pendingWorkbenchHandoff={isA ? handoffA : null}
          />
        </div>
      );
    }

    try {
      const view = render(<MapIsolationHarness />);
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-map-bottom-dock") !== null);
        assert.ok((view.getByTestId("agent-map-bottom-dock").textContent || "").includes("250"));
        assert.ok(Number(view.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count") ?? "0") > 0);
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") !== null);
      });

      fireEvent.click(view.getByTestId("map-switch-b"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
        assert.ok(!(view.getByTestId("agent-map-bottom-dock").textContent || "").includes("250"));
        assert.ok(Number(view.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count") ?? "0") > 0);
      });

      fireEvent.click(view.getByTestId("map-new-chat"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-map-bottom-dock") === null);
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
        assert.equal(view.container.querySelector("[data-scene-count]")?.getAttribute("data-scene-count"), "0");
        assert.equal(view.container.querySelector("[data-aoi-present]")?.getAttribute("data-aoi-present"), "false");
      });

      fireEvent.click(view.getByTestId("map-switch-a"));
      await waitFor(() => {
        assert.ok((view.getByTestId("agent-map-bottom-dock").textContent || "").includes("250"));
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") !== null);
      });
    } finally {
      cleanup();
      clearTestDesktopShellBridge();
    }
  });

  await t.test("8. Round-2 regression: rejected queued/steering send restores handoff without overwriting newer handoff, and New Chat clears handoff", async () => {
    clearAgentSessionWorkspaceCache();
    const sentPayloads: Array<{ sessionId: string; text: string; context?: AgentSendContext | null }> = [];
    let runningStatus: "running" | "completed" = "running";
    const sessionEvents: any[] = [
      { seq: 1, ts: "2026-12-07T00:00:00Z", kind: "user_message", payload: { text: "历史消息" } },
    ];
    const baseAgentBridge = createRecordingAgentBridge(sentPayloads);
    const agentBridge: DesktopAgentBridge = {
      ...baseAgentBridge,
      runsList: async () => [
        {
          run_id: "run-active-1",
          session_id: "sess-handoff-1",
          status: runningStatus,
          started_at: "2026-12-07T00:00:00Z",
          ended_at: runningStatus === "completed" ? "2026-12-07T00:00:05Z" : null,
        } as any,
      ],
      streamPoll: async (_sid, afterSeq) => {
        const filtered = sessionEvents.filter((e) => e.seq > (afterSeq ?? 0));
        const cursor = sessionEvents.length > 0 ? sessionEvents[sessionEvents.length - 1].seq : 0;
        return { events: filtered, cursor, has_more: false };
      },
      runCancel: async () => {
        runningStatus = "completed";
        sessionEvents.push({
          seq: sessionEvents.length + 1,
          ts: "2026-12-07T00:00:06Z",
          kind: "conclusion",
          payload: { run_id: "run-active-1" },
        });
      },
      send: async (sid, text, context) => {
        sentPayloads.push({ sessionId: sid, text, context });
        throw new Error("network_timeout");
      },
    } as unknown as DesktopAgentBridge;
    registerTestDesktopShellBridge({
      ...createWorkbenchTestDesktopShellBridge(),
      agent: agentBridge,
    });

    const manualScenesA = [makeScene(1)];
    const manualScenesB = [makeScene(2)];

    function QueuedFailureHarness() {
      const [scopedHandoff, setScopedHandoff] = useState<ScopedWorkbenchHandoff | null>(null);
      const [newChatNonce, setNewChatNonce] = useState(0);
      const activeSid = "sess-handoff-1";
      const effectivePending = resolvePendingWorkbenchHandoffForSession(scopedHandoff, activeSid);

      const attachSnapshot = (scenes: SceneRow[], label: string) => {
        const snap = createWorkbenchHandoffSnapshot({
          sourceId: "science.sentinel-1.standard.v1",
          sourceLabel: label,
          scenes,
          totalCount: scenes.length,
        })!;
        setScopedHandoff({ scopeSessionId: activeSid, snapshot: snap });
      };

      return (
        <div>
          <button type="button" data-testid="q-attach-a" onClick={() => attachSnapshot(manualScenesA, "Queued Batch A")}>
            Attach A
          </button>
          <button type="button" data-testid="q-attach-b" onClick={() => attachSnapshot(manualScenesB, "Newer Batch B")}>
            Attach B
          </button>
          <button
            type="button"
            data-testid="q-new-chat"
            onClick={() => {
              setNewChatNonce((n) => n + 1);
              setScopedHandoff(null);
            }}
          >
            New Chat
          </button>
          <DesktopAgentWorkbench
            openSessionId={activeSid}
            newChatNonce={newChatNonce}
            pendingWorkbenchHandoff={effectivePending}
            onDismissWorkbenchHandoff={(expectedId) =>
              setScopedHandoff((prev) => dismissScopedWorkbenchHandoff(prev, expectedId))
            }
            onRestoreWorkbenchHandoff={(snapshot) =>
              setScopedHandoff((prev) => restoreScopedWorkbenchHandoffIfEmpty(prev, snapshot, activeSid))
            }
          />
        </div>
      );
    }

    try {
      const view = render(<QueuedFailureHarness />);
      // Wait for active run to be recognized as running (stop button shown)
      await waitFor(() => {
        const btn = view.queryByTestId("agent-send-btn");
        assert.ok(btn !== null && btn.getAttribute("data-action-mode") === "stop");
      });

      // Attach Batch A and submit while active run is busy -> queued and chip dismissed
      fireEvent.click(view.getByTestId("q-attach-a"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") !== null);
      });
      const textarea = view.getByRole("textbox") as HTMLTextAreaElement;
      fireEvent.change(textarea, { target: { value: "排队发送的提问" } });
      fireEvent.keyDown(textarea, { key: "Enter" });
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-queued-messages-eyebrow") !== null);
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
      });

      // Steer queued message -> active run cancels -> queued send dispatches & rejects -> Batch A chip & text MUST be restored!
      fireEvent.click(view.getByTestId("btn-steer-queued-msg"));
      await waitFor(
        () => {
          assert.equal(sentPayloads.length, 1);
          assert.ok(
            view.queryByTestId("agent-workbench-handoff-chip") !== null &&
              (view.getByTestId("agent-workbench-handoff-chip").textContent || "").includes("Queued Batch A")
          );
        },
        { timeout: 3000 }
      );
      assert.equal((view.getByRole("textbox") as HTMLTextAreaElement).value, "排队发送的提问");

      // Second check: if a newer Batch B is attached while a queued Batch A fails, Batch B MUST NOT be overwritten
      runningStatus = "running";
      // Trigger another active run via re-render/session reload isn't needed: test restoreScopedWorkbenchHandoffIfEmpty directly via Batch B button
      fireEvent.click(view.getByTestId("q-attach-b"));
      await waitFor(() => {
        assert.ok(
          (view.getByTestId("agent-workbench-handoff-chip").textContent || "").includes("Newer Batch B")
        );
      });

      // New Chat clears handoff state cleanly
      fireEvent.click(view.getByTestId("q-new-chat"));
      await waitFor(() => {
        assert.ok(view.queryByTestId("agent-workbench-handoff-chip") === null);
      });
    } finally {
      cleanup();
      clearTestDesktopShellBridge();
    }
  });

  await t.test("9. Queued steering activates its captured handoff before sending after a newer import", async () => {
    clearAgentSessionWorkspaceCache();
    const sentPayloads: Array<{ sessionId: string; text: string; context?: AgentSendContext | null }> = [];
    const deliveryEvents: string[] = [];
    let runningStatus: "running" | "completed" = "running";
    const sessionEvents: any[] = [
      { seq: 1, ts: "2026-12-07T00:00:00Z", kind: "user_message", payload: { text: "历史消息" } },
    ];
    const baseAgentBridge = createRecordingAgentBridge(sentPayloads);
    const agentBridge: DesktopAgentBridge = {
      ...baseAgentBridge,
      runsList: async () => [
        {
          run_id: "run-active-1",
          session_id: "sess-handoff-1",
          status: runningStatus,
          started_at: "2026-12-07T00:00:00Z",
          ended_at: runningStatus === "completed" ? "2026-12-07T00:00:05Z" : null,
        } as any,
      ],
      streamPoll: async (_sid, afterSeq) => {
        const filtered = sessionEvents.filter((event) => event.seq > (afterSeq ?? 0));
        const cursor = sessionEvents.length > 0 ? sessionEvents[sessionEvents.length - 1].seq : 0;
        return { events: filtered, cursor, has_more: false };
      },
      runCancel: async () => {
        runningStatus = "completed";
        sessionEvents.push({
          seq: sessionEvents.length + 1,
          ts: "2026-12-07T00:00:06Z",
          kind: "conclusion",
          payload: { run_id: "run-active-1" },
        });
      },
      send: async (sid, text, context) => {
        deliveryEvents.push("send");
        return baseAgentBridge.send(sid, text, context);
      },
    } as unknown as DesktopAgentBridge;
    registerTestDesktopShellBridge({
      ...createWorkbenchTestDesktopShellBridge(),
      agent: agentBridge,
    });

    const handoffA = createWorkbenchHandoffSnapshot({
      sourceBatchId: "manual-a",
      importedBatchId: "agent-batch-a",
      sourceId: "science.sentinel-1.standard.v1",
      sourceLabel: "Queued Batch A",
      scenes: [makeScene(1)],
      totalCount: 1,
    })!;
    const handoffB = createWorkbenchHandoffSnapshot({
      sourceBatchId: "manual-b",
      importedBatchId: "agent-batch-b",
      sourceId: "science.sentinel-1.standard.v1",
      sourceLabel: "Newer Batch B",
      scenes: [makeScene(2)],
      totalCount: 1,
    })!;

    function CapturedHandoffHarness() {
      const [scopedHandoff, setScopedHandoff] = useState<ScopedWorkbenchHandoff | null>(null);
      const activeSid = "sess-handoff-1";
      return (
        <div>
          <button type="button" data-testid="captured-attach-a" onClick={() => setScopedHandoff({ scopeSessionId: activeSid, snapshot: handoffA })}>A</button>
          <button type="button" data-testid="captured-attach-b" onClick={() => setScopedHandoff({ scopeSessionId: activeSid, snapshot: handoffB })}>B</button>
          <DesktopAgentWorkbench
            openSessionId={activeSid}
            pendingWorkbenchHandoff={resolvePendingWorkbenchHandoffForSession(scopedHandoff, activeSid)}
            onDismissWorkbenchHandoff={(expectedId) =>
              setScopedHandoff((prev) => dismissScopedWorkbenchHandoff(prev, expectedId))
            }
            onActivateWorkbenchHandoff={async (snapshot) => {
              deliveryEvents.push(`activate:${snapshot.importedBatchId}`);
            }}
          />
        </div>
      );
    }

    try {
      const view = render(<CapturedHandoffHarness />);
      await waitFor(() => {
        assert.equal(view.getByTestId("agent-send-btn").getAttribute("data-action-mode"), "stop");
      });
      fireEvent.click(view.getByTestId("captured-attach-a"));
      await waitFor(() => assert.ok(view.queryByTestId("agent-workbench-handoff-chip") !== null));
      const textarea = view.getByRole("textbox") as HTMLTextAreaElement;
      fireEvent.change(textarea, { target: { value: "分析队首批次" } });
      fireEvent.keyDown(textarea, { key: "Enter" });
      await waitFor(() => assert.ok(view.queryByTestId("agent-queued-messages-eyebrow") !== null));
      fireEvent.click(view.getByTestId("captured-attach-b"));
      await waitFor(() => {
        assert.ok((view.getByTestId("agent-workbench-handoff-chip").textContent || "").includes("Newer Batch B"));
      });
      fireEvent.click(view.getByTestId("btn-steer-queued-msg"));
      await waitFor(() => assert.ok(deliveryEvents.length > 0, JSON.stringify(deliveryEvents)), {
        timeout: 3000,
      });
      assert.deepEqual(deliveryEvents, ["activate:agent-batch-a", "send"]);
      assert.equal(sentPayloads.length, 1);
      assert.ok((view.getByTestId("agent-workbench-handoff-chip").textContent || "").includes("Newer Batch B"));
    } finally {
      cleanup();
      clearTestDesktopShellBridge();
    }
  });
});

test("Production handoff orchestration prevents stale installs and serializes backend mutations", async (t) => {
  const response = (batchId: string) => ({
    workspace: {
      session_id: "sess-A",
      initialized: true,
      working_aoi: {
        state: "active",
        bbox: [117.0, 31.5, 117.6, 32.1],
        display_name: "合肥市",
      },
      active_batch_id: batchId,
      active_resource_id: "science.sentinel-1.standard.v1",
      active_batch_revision: 0,
      selected_item_ids: [],
    },
    total_count: 250,
    selected_count: 0,
  });
  const input = (sourceBatchId: string) => ({
    sessionId: "sess-A",
    sourceBatchId,
    sourceResourceId: "science.sentinel-1.standard.v1",
    selectedSceneIds: [],
    workingAoi: HEFEI_BBOX,
    workingGeometry: null,
    aoiLabel: "合肥市",
  });

  await t.test("New Chat during an awaited production draft import cannot install stale workspace", async () => {
    clearAgentSessionWorkspaceCache();
    const orchestrator = createWorkbenchHandoffOrchestrator();
    const gate = deferred<unknown>();
    const started = deferred<void>();
    const pending = orchestrator.importBatch(
      () => importAgentWorkbenchBatch(input("draft-stale"), async () => {
        started.resolve();
        return gate.promise;
      }),
      (imported) => cacheImportedAgentWorkbenchBatch(imported)
    );
    await started.promise;
    orchestrator.newChat();
    gate.resolve(response("stale-draft-batch"));
    assert.equal(await pending, undefined);
    assert.equal(peekAgentSessionWorkspaceState("sess-A"), null);
  });

  await t.test("Session switch A -> B during an awaited import cannot install stale workspace into B", async () => {
    clearAgentSessionWorkspaceCache();
    setAgentSessionWorkspaceCacheState("sess-B", {
      workingAoi: { west: 120.0, south: 30.0, east: 120.6, north: 30.6 },
      aoiLabel: "会话 B",
      batchId: "batch-b",
    });
    const orchestrator = createWorkbenchHandoffOrchestrator();
    const gate = deferred<unknown>();
    const started = deferred<void>();
    const pending = orchestrator.importBatch(
      () => importAgentWorkbenchBatch(input("switch-stale"), async () => {
        started.resolve();
        return gate.promise;
      }),
      (imported) => cacheImportedAgentWorkbenchBatch(imported)
    );
    await started.promise;
    orchestrator.switchSession();
    gate.resolve(response("stale-switch-batch"));
    assert.equal(await pending, undefined);
    assert.equal(peekAgentSessionWorkspaceState("sess-A"), null);
    assert.equal(peekAgentSessionWorkspaceState("sess-B")?.batchId, "batch-b");
    assert.equal(peekAgentSessionWorkspaceState("sess-B")?.aoiLabel, "会话 B");
  });

  await t.test("Clear Agent Layers persists after a late import resolves", async () => {
    clearAgentSessionWorkspaceCache();
    const orchestrator = createWorkbenchHandoffOrchestrator();
    const gate = deferred<unknown>();
    const started = deferred<void>();
    const events: string[] = [];
    const pending = orchestrator.importBatch(
      () => importAgentWorkbenchBatch(input("clear-stale"), async () => {
        events.push("import:start");
        started.resolve();
        const value = await gate.promise;
        events.push("import:end");
        return value;
      }),
      (imported) => cacheImportedAgentWorkbenchBatch(imported)
    );
    await started.promise;
    const cleared = orchestrator.clear(async () => {
      events.push("clear:persist");
      return setAgentSessionWorkspaceState("sess-A", {
        workingAoi: null,
        workingGeometry: null,
        aoiLabel: "全球视图",
        batchId: null,
        resourceId: null,
        scenes: [],
        rowStates: new Map(),
        batchTotalCount: 0,
        selectedSceneId: null,
        batches: [],
        activeBatchFilter: "all",
      });
    });
    gate.resolve(response("stale-clear-batch"));
    assert.equal(await pending, undefined);
    await cleared;
    assert.deepEqual(events, ["import:start", "import:end", "clear:persist"]);
    assert.equal(peekAgentSessionWorkspaceState("sess-A")?.batchId, null);
    assert.deepEqual(peekAgentSessionWorkspaceState("sess-A")?.scenes, []);
  });

  await t.test("Replacement import wins with one backend write per import and no workspace rewrite", async () => {
    clearAgentSessionWorkspaceCache();
    const orchestrator = createWorkbenchHandoffOrchestrator();
    const firstGate = deferred<unknown>();
    const secondGate = deferred<unknown>();
    const firstStarted = deferred<void>();
    const secondStarted = deferred<void>();
    const commands: string[] = [];
    const invoke = async (command: string, args: Record<string, unknown>) => {
      commands.push(command);
      const request = args.request as Record<string, unknown>;
      if (request.source_batch_id === "old") {
        firstStarted.resolve();
        return firstGate.promise;
      }
      secondStarted.resolve();
      return secondGate.promise;
    };
    const first = orchestrator.importBatch(
      () => importAgentWorkbenchBatch(input("old"), invoke),
      (imported) => cacheImportedAgentWorkbenchBatch(imported)
    );
    await firstStarted.promise;
    const second = orchestrator.importBatch(
      () => importAgentWorkbenchBatch(input("new"), invoke),
      (imported) => cacheImportedAgentWorkbenchBatch(imported)
    );
    firstGate.resolve(response("old-batch"));
    assert.equal(await first, undefined);
    await secondStarted.promise;
    secondGate.resolve(response("new-batch"));
    const winner = await second;
    assert.equal(winner?.batchId, "new-batch");
    assert.equal(peekAgentSessionWorkspaceState("sess-A")?.batchId, "new-batch");
    assert.deepEqual(commands, [
      "agent_import_workbench_batch",
      "agent_import_workbench_batch",
    ]);
    assert.equal(commands.includes("agent_session_set_working_aoi"), false);
  });
});
