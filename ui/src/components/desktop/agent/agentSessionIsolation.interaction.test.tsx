import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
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
  clearAgentSessionWorkspaceCache,
  extractSessionBatchesFromEvents,
  filterBatchCollectionByAoi,
  getAgentSessionWorkspaceState,
  peekAgentSessionWorkspaceState,
  projectAgentSessionBatchCollection,
  setAgentSessionWorkspaceState,
  upsertAgentSessionBatch,
  type AgentSessionWorkspaceState,
} from "@/shell/api/agentSessionWorkspace";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView } from "@/lib/generated/v3-contracts";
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
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopAgentWorkbench.tsx") ||
      url.endsWith("/WorkbenchMap.tsx")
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
hooks.deregister();

const HEFEI_BBOX: Bbox = {
  west: 117.0,
  south: 31.5,
  east: 117.6,
  north: 32.1,
  crs: "EPSG:4326",
};

const BEIJING_BBOX: Bbox = {
  west: 116.1,
  south: 39.7,
  east: 116.7,
  north: 40.2,
  crs: "EPSG:4326",
};

function makeScene(sceneId: string, bbox: Bbox): SceneRow {
  return {
    scene_id: sceneId,
    display_name: sceneId,
    product_key: sceneId,
    acquisition_time: "2026-10-15T10:00:00Z",
    satellite: "Sentinel-1A",
    platform: "S1A",
    sensor: "SAR",
    product_type: "SLC",
    orbit_direction: "ASCENDING",
    relative_orbit: 42,
    polarization: "VV VH",
    beam_mode: "IW",
    footprint_bbox: bbox,
    footprint_geojson: null,
    file_size_bytes: 1_200_000_000,
    cloud_cover: null,
    native_metadata: {},
  } as unknown as SceneRow;
}

const HEFEI_SCENE = makeScene("S1_HEFEI_20261015", HEFEI_BBOX);
const BEIJING_SCENE = makeScene("S1_BEIJING_20261020", BEIJING_BBOX);

const DEFAULT_CHANNEL: AgentChannelView = {
  id: "main",
  protocol: "chat_completions",
  base_url: "https://example.invalid/v1",
  model: "deepseek-reasoner",
  reasoning_mode: "default",
  models: [
    {
      id: "deepseek-reasoner",
      name: "DeepSeek R1",
      context_window: 65536,
      input_types: ["text"],
      reasoning_levels: [],
    },
  ],
  key_ready: true,
  is_default: true,
};

const RESPONSES_CHANNEL: AgentChannelView = {
  id: "responses",
  protocol: "responses",
  base_url: "https://example.invalid/v1",
  model: "gpt-5.4",
  reasoning_mode: "default",
  models: [
    {
      id: "egg-beta",
      name: "egg-beta",
      context_window: 1_000_000,
      input_types: ["text"],
      reasoning_levels: [],
    },
  ],
  key_ready: true,
  is_default: false,
};

function installSessionIsolationBridge(aoiImport?: (request: any) => Promise<any>, pickOpenFiles?: () => Promise<any>) {
  const base = createWorkbenchTestDesktopShellBridge();
  const sessions = new Map<string, { session_id: string; title: string; created_at: string; updated_at: string; run_ids: string[] }>();
  const eventsBySession = new Map<string, any[]>();
  const sendCalls: Array<{ sessionId: string; text: string; context: any }> = [];

  const agent = {
    channelsGet: async () => [DEFAULT_CHANNEL, RESPONSES_CHANNEL],
    channelsModels: async () => ["deepseek-reasoner"],
    channelsProbeDraft: async () => ({
      result: { ok: true, code: null, status: null, model_count: 1 },
      models: ["deepseek-reasoner"],
    }),
    channelsSave: async () => [DEFAULT_CHANNEL],
    channelsTest: async () => ({ ok: true, code: null, status: null, model_count: 1 }),
    channelsTestDraft: async () => ({ ok: true, code: null, status: null, model_count: 1 }),
    channelsSetDefault: async () => [DEFAULT_CHANNEL],
    channelsDelete: async () => [DEFAULT_CHANNEL],
    sessionsList: async () => Array.from(sessions.values()),
    sessionsCreate: async (title?: string | null) => {
      const id = "sess-1";
      const created = {
        session_id: id,
        title: title || "合肥检索会话",
        created_at: "2026-11-14T05:00:00Z",
        updated_at: "2026-11-14T05:00:00Z",
        run_ids: ["run-1"],
      };
      sessions.set(id, created);
      eventsBySession.set(id, []);
      return created;
    },
    sessionsDelete: async () => {},
    sessionsRename: async (sessionId: string, title: string) => ({
      session_id: sessionId,
      title,
      created_at: "2026-11-14T05:00:00Z",
      updated_at: "2026-11-14T05:00:00Z",
      run_ids: [],
    }),
    sessionsSetPinned: async (sessionId: string) => sessions.get(sessionId)!,
    sessionsSetArchived: async (sessionId: string) => sessions.get(sessionId)!,
    sessionsMove: async (sessionId: string) => sessions.get(sessionId)!,
    sessionsExport: async () => ({ format: "markdown", content: "", filename: "export.md" }),
    sessionsExportTo: async () => "/tmp/export.md",
    workspacesList: async () => [],
    workspacesCreate: async (name: string) => ({ workspace_id: "ws-1", name, folder: null }),
    workspacesUpdate: async (workspaceId: string) => ({ workspace_id: workspaceId, name: "ws", folder: null }),
    workspacesDelete: async () => {},
    sessionTruncate: async (_sessionId: string, beforeSeq: number) => ({
      session: sessions.get("sess-1")!,
      cursor: Math.max(0, beforeSeq - 1),
      aoi_restored: false,
    }),
    send: async (sessionId: string, text: string, context?: any) => {
      sendCalls.push({ sessionId, text, context: context ?? null });
      const list = eventsBySession.get(sessionId) ?? [];
      list.push({
        seq: list.length + 1,
        ts: "2026-11-14T05:00:01Z",
        kind: "message",
        payload: {
          run_id: "run-1",
          role: "user",
          text,
          context: null,
        },
      });
      eventsBySession.set(sessionId, list);
      return "run-1";
    },
    runCancel: async () => true,
    stopAll: async () => ({
      requested_at: "2026-11-14T05:00:00Z",
      cancelled_runs: [],
      cancelled_tasks: [],
      errors: [],
    }),
    streamPoll: async (sessionId: string, cursor: number) => {
      const list = eventsBySession.get(sessionId) ?? [];
      const fresh = list.filter((e) => e.seq > cursor);
      return { events: fresh, cursor: list.length };
    },
    planApprove: async () => {},
    planReject: async () => {},
    runsList: async () => [],
    runsOpen: async () => ({
      run_id: "run-1",
      session_id: "sess-1",
      status: "completed",
      started_at: "2026-11-14T05:00:00Z",
      ended_at: "2026-11-14T05:00:02Z",
      steps: [],
    }),
    sessionWork: async () => [],
    permissionModeGet: async () => ({
      effective: "auto_approve",
      session_override: null,
      global_default: "auto_approve",
    }),
    permissionModeSetGlobal: async (mode: any) => ({
      effective: mode,
      session_override: null,
      global_default: mode,
    }),
    permissionModeSetSession: async (_sid: string, mode: any) => ({
      effective: mode ?? "auto_approve",
      session_override: mode,
      global_default: "auto_approve",
    }),
    activityStatus: async () => ({
      busy: false,
      active_runs: 0,
      queued_tasks: 0,
      running_tasks: 0,
      pausing_tasks: 0,
    }),
  } as unknown as DesktopAgentBridge;

  registerTestDesktopShellBridge({
    ...base,
    agent,
    application: aoiImport ? { ...base.application, aoiImport } : base.application,
    dialog: pickOpenFiles ? { ...base.dialog, pickOpenFiles } : base.dialog,
  });
  return { sendCalls };
}

function IsolationHarness() {
  const [manualAoi, setManualAoi] = useState<Bbox | null>(HEFEI_BBOX);
  const [manualAoiLabel, setManualAoiLabel] = useState<string>("安徽省合肥市");
  const [manualScenes, setManualScenes] = useState<SceneRow[]>([HEFEI_SCENE]);
  const [manualBatchId, setManualBatchId] = useState<string | null>("batch-hefei");

  const [openSessionId, setOpenSessionId] = useState<string | null>(null);
  const [newChatNonce, setNewChatNonce] = useState(0);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [sessionWorkspace, setSessionWorkspace] = useState<AgentSessionWorkspaceState | null>(null);
  const [syncedLayers, setSyncedLayers] = useState<Array<{ id: string; sessionId: string; sceneCount: number }>>([]);

  // Strictly isolated: neither draft nor existing sessions fall back to Manual Workbench
  const effectiveAoi = activeSessionId ? (sessionWorkspace?.workingAoi ?? null) : null;
  const effectiveLabel = activeSessionId ? (sessionWorkspace?.aoiLabel ?? "") : "";
  const effectiveScenes = activeSessionId ? (sessionWorkspace?.scenes ?? []) : [];
  const effectiveBatchId = activeSessionId ? (sessionWorkspace?.batchId ?? null) : null;

  return (
    <div>
      <button
        type="button"
        data-testid="harness-change-manual-beijing"
        onClick={() => {
          setManualAoi(BEIJING_BBOX);
          setManualAoiLabel("北京市");
          setManualScenes([BEIJING_SCENE]);
          setManualBatchId("batch-beijing");
        }}
      >
        Switch Manual Workbench to Beijing
      </button>
      <button
        type="button"
        data-testid="harness-new-chat"
        onClick={() => {
          setOpenSessionId(null);
          setActiveSessionId(null);
          setSessionWorkspace(null);
          setNewChatNonce((n) => n + 1);
        }}
      >
        + 新对话
      </button>
      <button
        type="button"
        data-testid="harness-open-sess-1"
        onClick={() => {
          setOpenSessionId("sess-1");
          setActiveSessionId("sess-1");
          setSessionWorkspace(peekAgentSessionWorkspaceState("sess-1"));
        }}
      >
        打开 Session 1
      </button>
      <button
        type="button"
        data-testid="harness-seed-sess-1-hefei"
        onClick={async () => {
          const saved = await setAgentSessionWorkspaceState("sess-1", {
            workingAoi: HEFEI_BBOX,
            workingGeometry: null,
            aoiLabel: "安徽省合肥市",
            batchId: "batch-hefei-agent",
            resourceId: "science.sentinel-1.standard.v1",
            scenes: [HEFEI_SCENE],
            batchTotalCount: 1,
          });
          setActiveSessionId("sess-1");
          setOpenSessionId("sess-1");
          setSessionWorkspace(saved);
        }}
      >
        为 Session 1 绑定合肥结果
      </button>
      <div data-testid="harness-manual-state">
        {`${manualAoiLabel}::${manualBatchId}::${manualScenes.length}::${Boolean(manualAoi)}`}
      </div>
      <div data-testid="harness-synced-layers">{JSON.stringify(syncedLayers)}</div>

      <div data-testid="harness-agent-region">
        <DesktopAgentWorkbench
          workbenchAoi={effectiveAoi}
          aoiLabel={effectiveLabel}
          scenes={effectiveScenes}
          batchId={effectiveBatchId}
          timeRange={null}
          sourceId={activeSessionId ? (sessionWorkspace?.resourceId ?? null) : null}
          sourceNames={{ "science.sentinel-1.standard.v1": "Sentinel-1 SAR" }}
          openSessionId={openSessionId}
          newChatNonce={newChatNonce}
          onActiveSessionChange={(sid) => {
            setActiveSessionId(sid);
            setSessionWorkspace(sid ? peekAgentSessionWorkspaceState(sid) : null);
          }}
          onSessionCreatedSnapshot={async (newSid) => {
            const saved = await setAgentSessionWorkspaceState(newSid, {
              workingAoi: null,
              workingGeometry: null,
              aoiLabel: "",
              batchId: null,
              resourceId: null,
              scenes: [],
              batchTotalCount: 0,
            });
            setActiveSessionId(newSid);
            setOpenSessionId(newSid);
            setSessionWorkspace(saved);
          }}
          onOpenInMapWorkbench={(resId, bId) => {
            setSyncedLayers((prev) => [
              ...prev.filter((l) => l.sessionId !== (activeSessionId || "draft")),
              {
                id: `${activeSessionId || "draft"}::${bId || resId || "aoi"}`,
                sessionId: activeSessionId || "draft",
                sceneCount: effectiveScenes.length,
              },
            ]);
          }}
          onClearLayers={async () => {
            if (activeSessionId) {
              const cleared = await setAgentSessionWorkspaceState(activeSessionId, {
                workingAoi: null,
                workingGeometry: null,
                aoiLabel: "",
                batchId: null,
                resourceId: null,
                scenes: [],
                batchTotalCount: 0,
              });
              setSessionWorkspace(cleared);
            }
          }}
        />
      </div>
    </div>
  );
}

test("Requirement #8 & #6: 彻底隔离工作台与对话、按需单向上图、清除图层同步清检索结果", async (suite) => {
  suite.afterEach(() => {
    cleanup();
    clearTestDesktopShellBridge();
    clearAgentSessionWorkspaceCache();
    window.localStorage.removeItem("eostage.agent.modelSelection");
  });

  await suite.test("agentSessionWorkspace 按 sessionId 独立缓存且互不串改", async () => {
    clearAgentSessionWorkspaceCache();
    await setAgentSessionWorkspaceState("sess-1", {
      workingAoi: HEFEI_BBOX,
      workingGeometry: null,
      aoiLabel: "安徽省合肥市",
      batchId: "batch-hefei",
      resourceId: "science.sentinel-1.standard.v1",
      scenes: [HEFEI_SCENE],
    });
    await setAgentSessionWorkspaceState("sess-2", {
      workingAoi: BEIJING_BBOX,
      workingGeometry: null,
      aoiLabel: "北京市",
      batchId: "batch-beijing",
      resourceId: "science.landsat.c2-l2.v1",
      scenes: [BEIJING_SCENE],
    });

    const s1 = await getAgentSessionWorkspaceState("sess-1");
    const s2 = await getAgentSessionWorkspaceState("sess-2");
    assert.equal(s1?.aoiLabel, "安徽省合肥市");
    assert.equal(s1?.batchId, "batch-hefei");
    assert.equal(s1?.scenes?.[0]?.scene_id, "S1_HEFEI_20261015");
    assert.equal(s2?.aoiLabel, "北京市");
    assert.equal(s2?.batchId, "batch-beijing");
    assert.equal(s2?.scenes?.[0]?.scene_id, "S1_BEIJING_20261020");
  });

  await suite.test(
    "工作台已有合肥 Sentinel-1 结果 -> 新建草稿/普通问答绝不继承且不传 sourceId/timeRange；单向上图不回流至新会话",
    async () => {
      clearAgentSessionWorkspaceCache();
      const { sendCalls } = installSessionIsolationBridge();
      const view = render(<IsolationHarness />);

      // 1. 初始未发送草稿干净，不继承工作台的合肥 AOI 或结果
      await waitFor(() =>
        assert.equal(view.getByTestId("harness-agent-region").textContent?.includes("安徽省合肥市"), false)
      );
      await waitFor(() =>
        assert.equal(view.getByRole("button", { name: "模型" }).textContent, "deepseek-reasoner")
      );

      // 2. 发送普通问答：不带入工作台 AOI、source_id、time_range，新会话保持干净
      const input = view.getByRole("textbox", { name: "科学需求输入框" });
      fireEvent.change(input, { target: { value: "这个 Agent 做得怎么样？" } });
      await waitFor(() =>
        assert.equal((view.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled, false)
      );
      fireEvent.click(view.getByRole("button", { name: "发送" }));

      await waitFor(() => assert.equal(sendCalls.length, 1));
      assert.equal(sendCalls[0].context?.aoi ?? null, null);
      assert.equal(sendCalls[0].context?.source_id ?? null, null);
      assert.equal(sendCalls[0].context?.time_range ?? null, null);
      const snap = peekAgentSessionWorkspaceState("sess-1");
      assert.equal(snap?.scenes?.length ?? 0, 0);

      // 3. 给 Session 1 绑定检索结果 -> 地图底中胶囊统一展示「当前对话 · 1 景」（左下不再重复渲染 provenance 角标） -> 点击单向同步到地图工作台
      fireEvent.click(view.getByTestId("harness-seed-sess-1-hefei"));
      await waitFor(() => {
        const bar = view.getByTestId("agent-live-context-bar");
        assert.ok(bar.textContent?.includes("研究区：安徽省合肥市"));
        assert.ok(view.getByTestId("agent-context-batch-pill").textContent?.includes("1 景"));
      });
      fireEvent.click(view.getByTestId("agent-context-batch-pill"));
      await waitFor(() => assert.ok(view.getByTestId("btn-sync-agent-to-workbench")));
      assert.ok(
        view.queryByTestId("agent-map-provenance-badge") === null,
        "当前对话已有检索景数时左下角不应再重复渲染「来自当前对话 · N 景」胶囊"
      );
      const bottomDock = view.queryByTestId("agent-map-bottom-dock");
      if (bottomDock !== null) {
        assert.ok(bottomDock.textContent?.includes("当前对话 · 1 景"));
        assert.ok(
          !/bg-\[#8b5cf6\]|bg-violet-|bg-purple-|#7c3aed|#a78bfa/i.test(bottomDock.innerHTML),
          "Agent 地图底中胶囊不应包含无解释的紫色圆点"
        );
        assert.ok(bottomDock.querySelector("svg") !== null, "Agent 地图底中胶囊应显示中性图标");
      } else {
        // 若点击结果胶囊直接展开了同屏清单，则结果清单页签承载数量，同样不得出现重复胶囊
        assert.ok(view.getByRole("tab", { name: /结果清单\s*1/ }));
      }
      fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));
      await waitFor(() => {
        assert.ok(view.getByTestId("harness-synced-layers").textContent?.includes("sess-1::batch-hefei-agent"));
      });

      // 4. 在工作台改北京并点击 + 新对话：新会话不继承工作台也不继承 sess-1 已上图的图层
      fireEvent.click(view.getByTestId("harness-change-manual-beijing"));
      fireEvent.click(view.getByTestId("harness-new-chat"));
      await waitFor(() => {
        const agentText = view.getByTestId("harness-agent-region").textContent || "";
        assert.equal(agentText.includes("北京市"), false);
        assert.equal(agentText.includes("安徽省合肥市"), false);
      });

      // 5. 切回 Session 1 并点击删除所有图层：同时清空会话 AOI 与检索结果（#6）
      fireEvent.click(view.getByTestId("harness-open-sess-1"));
      await waitFor(() => {
        assert.ok(view.getByTestId("agent-live-context-bar").textContent?.includes("研究区：安徽省合肥市"));
      });
      if (!view.queryByRole("button", { name: /删除所有图层|清除所有图层|clearLayers/i })) {
        fireEvent.click(view.getByTestId("agent-context-batch-pill"));
      }
      fireEvent.click(view.getByRole("button", { name: /删除所有图层|清除所有图层|clearLayers/i }));
      await waitFor(() => {
        const afterClear = peekAgentSessionWorkspaceState("sess-1");
        assert.equal(afterClear?.workingAoi ?? null, null);
        assert.equal(afterClear?.scenes?.length ?? 0, 0);
        assert.equal(afterClear?.batchId ?? null, null);
      });
    }
  );

  await suite.test(
    "remount / + 新对话时持久化 modelSelection (eostage.agent.sessionModelSelections.v1) 同步到 sendContext.model_selection",
    async () => {
      clearAgentSessionWorkspaceCache();
      window.localStorage.setItem(
        "eostage.agent.sessionModelSelections.v1",
        JSON.stringify({
          __global__: { channel_id: "responses", model_id: "egg-beta", reasoning_level: null },
        })
      );
      const { sendCalls } = installSessionIsolationBridge();
      const view = render(<IsolationHarness />);

      await waitFor(() =>
        assert.equal(view.getByRole("button", { name: "模型" }).textContent, "egg-beta")
      );

      const input = view.getByRole("textbox", { name: "科学需求输入框" });
      fireEvent.change(input, { target: { value: "用 egg-beta 搜索吉隆 NISAR" } });
      await waitFor(() =>
        assert.equal((view.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled, false)
      );
      fireEvent.click(view.getByRole("button", { name: "发送" }));

      await waitFor(() => assert.equal(sendCalls.length, 1));
      assert.deepEqual(sendCalls[0].context?.model, {
        channel_id: "responses",
        model_id: "egg-beta",
      });
    }
  );

  await suite.test(
    "Issue #50: 继承工作台 Sentinel-1 批次后 Agent 检索 Sentinel-2，顶栏映射数量与分屏底栏一致显示新批次数",
    async () => {
      clearAgentSessionWorkspaceCache();
      const s1Scenes = Array.from({ length: 25 }, (_, i) =>
        makeScene(`S1_HEFEI_${String(i + 1).padStart(2, "0")}`, HEFEI_BBOX)
      );
      const s2Scenes = Array.from({ length: 11 }, (_, i) =>
        makeScene(`S2_HEFEI_${String(i + 1).padStart(2, "0")}`, HEFEI_BBOX)
      );

      // Step 1: New session inherits workbench S1 batch with activeBatchFilter: "all" (fixed)
      await setAgentSessionWorkspaceState("sess-50", {
        workingAoi: HEFEI_BBOX,
        workingGeometry: null,
        aoiLabel: "合肥市",
        batchId: "batch-s1-250",
        resourceId: "science.sentinel-1.standard.v1",
        scenes: s1Scenes,
        rowStates: new Map(),
        batchTotalCount: 250,
        selectedSceneId: null,
        batches: [
          {
            batchId: "batch-s1-250",
            resourceId: "science.sentinel-1.standard.v1",
            revision: 1,
            scenes: s1Scenes,
            rowStates: new Map(),
            totalCount: 250,
            updatedAtMs: 1000,
          },
        ],
        activeBatchFilter: "all",
      });

      // Step 2: Agent completes a Sentinel-2 search with selectThisBatch: true
      const updated = await upsertAgentSessionBatch("sess-50", {
        batchId: "batch-s2-11",
        resourceId: "science.sentinel-2.l2a.v1",
        revision: 1,
        scenes: s2Scenes,
        rowStates: new Map(),
        totalCount: 11,
        updatedAtMs: 2000,
        selectThisBatch: true,
      });

      assert.equal(updated.activeBatchFilter, "batch-s2-11");
      assert.equal(updated.scenes.length, 11);
      assert.equal(updated.batchTotalCount, 11);

      const projected = filterBatchCollectionByAoi(
        projectAgentSessionBatchCollection(updated.batches ?? [], updated.activeBatchFilter),
        updated.workingAoi
      );
      assert.equal(projected.scenes.length, 11);
      assert.equal(projected.activeBatchId, "batch-s2-11");

      // Step 3: When activeBatchFilter was pinned to the inherited S1 batch (matching
      // handleAgentSessionCreatedSnapshot), a new Agent search with selectThisBatch: true
      // must switch away from the pinned S1 batch to the newly searched batch.
      await setAgentSessionWorkspaceState("sess-50", {
        activeBatchFilter: "batch-s1-250",
      });
      const switchedFromPinned = await upsertAgentSessionBatch("sess-50", {
        batchId: "batch-s2-11",
        resourceId: "science.sentinel-2.l2a.v1",
        revision: 2,
        scenes: s2Scenes,
        rowStates: new Map(),
        totalCount: 11,
        updatedAtMs: 2500,
        selectThisBatch: true,
      });
      assert.equal(switchedFromPinned.activeBatchFilter, "batch-s2-11");
      assert.equal(switchedFromPinned.batchTotalCount, 11);

      // Step 4: Even if Agent searches in a new AOI (Beijing), out-of-AOI batches drop to 0
      const beijingS2 = Array.from({ length: 7 }, (_, i) =>
        makeScene(`S2_BEIJING_${String(i + 1).padStart(2, "0")}`, BEIJING_BBOX)
      );
      await setAgentSessionWorkspaceState("sess-50", {
        workingAoi: BEIJING_BBOX,
        aoiLabel: "北京市",
      });
      const projectedBeforeBeijingSearch = filterBatchCollectionByAoi(
        projectAgentSessionBatchCollection(
          switchedFromPinned.batches ?? [],
          switchedFromPinned.activeBatchFilter
        ),
        BEIJING_BBOX
      );
      assert.equal(projectedBeforeBeijingSearch.batches.length, 0);
      assert.equal(projectedBeforeBeijingSearch.totalCount, 0);

      const updatedNewAoi = await upsertAgentSessionBatch("sess-50", {
        batchId: "batch-s2-beijing-7",
        resourceId: "science.sentinel-2.l2a.v1",
        revision: 2,
        scenes: beijingS2,
        rowStates: new Map(),
        totalCount: 7,
        updatedAtMs: 3000,
        selectThisBatch: true,
      });
      const projectedNewAoi = filterBatchCollectionByAoi(
        projectAgentSessionBatchCollection(
          updatedNewAoi.batches ?? [],
          updatedNewAoi.activeBatchFilter
        ),
        updatedNewAoi.workingAoi
      );
      assert.equal(projectedNewAoi.scenes.length, 7);
      assert.equal(projectedNewAoi.totalCount, 7);
    }
  );

  await test(
    "clearing Agent layers sends empty string batch/resource markers (not null), syncs cleared_event_seq, and masks earlier event batches",
    async () => {
      clearAgentSessionWorkspaceCache();
      const recordedInvokes: Array<{ cmd: string; args: Record<string, unknown> }> = [];
      const prevInternals = (window as any).__TAURI_INTERNALS__;
      (window as any).__TAURI_INTERNALS__ = {
        invoke: async (cmd: string, args: Record<string, unknown>) => {
          recordedInvokes.push({ cmd, args });
          return {
            session_id: "sess-clear-test",
            initialized: true,
            working_aoi: { state: "none" },
            active_batch_id: null,
            active_resource_id: null,
            cleared_event_seq: 4,
          };
        },
      };
      try {
        const res = await setAgentSessionWorkspaceState("sess-clear-test", {
          workingAoi: null,
          workingGeometry: null,
          aoiLabel: "全球视图",
          batchId: null,
          resourceId: null,
          scenes: [],
          batches: [],
          activeBatchFilter: "all",
        });
        assert.equal(recordedInvokes.length, 1);
        assert.equal(recordedInvokes[0].cmd, "agent_session_set_working_aoi");
        assert.equal(recordedInvokes[0].args.activeBatchId, "");
        assert.equal(recordedInvokes[0].args.activeResourceId, "");
        assert.equal(recordedInvokes[0].args.clear, true);
        assert.equal(res.clearedEventSeq, 4);

        await setAgentSessionWorkspaceState("sess-partial-test", {
          workingAoi: HEFEI_BBOX,
        });
        assert.equal(recordedInvokes[1].args.activeBatchId, null);
        assert.equal(recordedInvokes[1].args.activeResourceId, null);
      } finally {
        if (prevInternals === undefined) {
          delete (window as any).__TAURI_INTERNALS__;
        } else {
          (window as any).__TAURI_INTERNALS__ = prevInternals;
        }
      }

      const events = [
        {
          seq: 2,
          ts: "2026-12-03T10:00:00Z",
          kind: "workspace_sync",
          payload: {
            action: "search_updated",
            batch_id: "batch-old",
            resource_id: "science.sentinel-1.standard.v1",
            total_count: 10,
          },
        },
        {
          seq: 4,
          ts: "2026-12-03T10:01:00Z",
          kind: "tool_round",
          payload: {
            tool_id: "search_start",
            batch_id: "batch-old-tool",
            resource_id: "science.sentinel-1.standard.v1",
            result_count: 10,
          },
        },
        {
          seq: 7,
          ts: "2026-12-03T10:05:00Z",
          kind: "workspace_sync",
          payload: {
            action: "search_updated",
            batch_id: "batch-after-clear",
            resource_id: "science.landsat-c2-l2.v1",
            total_count: 5,
          },
        },
      ] as any;
      assert.deepEqual(
        extractSessionBatchesFromEvents(events, 4).map((b) => b.batchId),
        ["batch-after-clear"]
      );
    }
  );

  await test(
    "Manual Workbench clearManualAoiSearchState clears all cached sourceViewsRef entries across sources",
    () => {
      const desktopWorkbenchSrc = readFileSync(
        fileURLToPath(new URL("../DesktopWorkbench.tsx", import.meta.url)),
        "utf8"
      );
      const start = desktopWorkbenchSrc.indexOf("const clearManualAoiSearchState = useCallback");
      const end = desktopWorkbenchSrc.indexOf("setScenes([]);", start);
      assert.ok(start >= 0 && end > start, "clearManualAoiSearchState block exists");
      const body = desktopWorkbenchSrc.slice(start, end);
      assert.ok(
        body.includes("for (const view of sourceViewsRef.current)") &&
          body.includes("sourceViewsRef.current = []") &&
          body.includes("setSourceViews([])"),
        "must clear all cached source views across sources instead of only curResourceId"
      );
    }
  );

  await test(
    "Agent search settlement keeps Manual Workbench source views and clear markers untouched",
    () => {
      const desktopWorkbenchSrc = readFileSync(
        fileURLToPath(new URL("../DesktopWorkbench.tsx", import.meta.url)),
        "utf8"
      );
      assert.ok(
        desktopWorkbenchSrc.includes("const agentKnownSourceViewsRef = useRef<SourceView[]>([])"),
        "Agent search diffing must own a separate source-view snapshot"
      );
      const searchStart = desktopWorkbenchSrc.indexOf("const handleAgentSearchSettled = useCallback");
      const searchEnd = desktopWorkbenchSrc.indexOf("const handleAgentSessionBatchSettled = useCallback", searchStart);
      const batchStart = searchEnd;
      const batchEnd = desktopWorkbenchSrc.indexOf("const syncWorkingAoiFromStore = useCallback", batchStart);
      assert.ok(searchStart >= 0 && searchEnd > searchStart && batchEnd > batchStart);
      const searchBody = desktopWorkbenchSrc.slice(searchStart, searchEnd);
      const batchBody = desktopWorkbenchSrc.slice(batchStart, batchEnd);
      for (const body of [searchBody, batchBody]) {
        assert.ok(body.includes("agentKnownSourceViewsRef.current"), "Agent handlers update only their own snapshot");
        assert.equal(body.includes("setSourceViews("), false, "Agent settlement must not publish Manual Workbench views");
        assert.equal(body.includes("sourceViewsRef.current ="), false, "Agent settlement must not mutate Manual Workbench refs");
        assert.equal(body.includes("clearedSourceBatchesRef.current.delete"), false, "Agent settlement must not clear Manual Workbench markers");
      }
    }
  );

  await test(
    "Agent turn truncate prunes checked scenes and their cached scene rows",
    () => {
      const desktopWorkbenchSrc = readFileSync(
        fileURLToPath(new URL("../DesktopWorkbench.tsx", import.meta.url)),
        "utf8"
      );
      const start = desktopWorkbenchSrc.indexOf("const handleAgentSessionTruncated = useCallback");
      const end = desktopWorkbenchSrc.indexOf("const handleAgentSessionCreatedSnapshot = useCallback", start);
      assert.ok(start >= 0 && end > start, "handleAgentSessionTruncated block exists");
      const body = desktopWorkbenchSrc.slice(start, end);
      assert.ok(body.includes("retainedSceneIds"), "truncate computes the retained scene set");
      assert.ok(body.includes("setAgentCheckedSceneIds((previous)"), "truncate prunes checked ids");
      assert.ok(body.includes("agentCheckedScenesRef.current = new Map"), "truncate prunes cached checked rows");
      assert.ok(body.includes("reconciled?.scenes"), "truncate reconciles against restored workspace scenes");
    }
  );

  await test(
    "DesktopWorkbench isolates agentCheckedSceneIds, prioritizes Agent row/checked download isolation before manual routes, and drops !targetSid search-updated events",
    () => {
      const desktopWorkbenchSrc = readFileSync(
        fileURLToPath(new URL("../DesktopWorkbench.tsx", import.meta.url)),
        "utf8"
      );
      assert.ok(
        desktopWorkbenchSrc.includes("const [agentCheckedSceneIds, setAgentCheckedSceneIds] = useState") &&
          desktopWorkbenchSrc.includes("checkedSceneIds={agentIsIsolated ? agentCheckedSceneIds : new Set()}"),
        "Agent checked state must stay strictly separated from Manual Workbench checkedSceneIds"
      );

      const rowStart = desktopWorkbenchSrc.indexOf("const handleRowAction = useCallback(");
      const rowGeeAt = desktopWorkbenchSrc.indexOf('itemId.startsWith("gee-composite::")', rowStart);
      const rowIsolateAt = desktopWorkbenchSrc.indexOf("const isAgentRoute = effectivePageRouteRef.current === \"agent\"", rowStart);
      assert.ok(rowStart >= 0 && rowIsolateAt > rowStart && rowIsolateAt < rowGeeAt, "handleRowAction must enforce Agent isolation before gee-/dedicatedDataset routes");

      const dlStart = desktopWorkbenchSrc.indexOf("const handleDownloadChecked = useCallback(");
      const dlAgentAt = desktopWorkbenchSrc.indexOf('if (effectivePageRouteRef.current === "agent")', dlStart);
      const dlGeeAt = desktopWorkbenchSrc.indexOf('selectedIds.some((id) => id.startsWith("gee-composite::")', dlStart);
      assert.ok(dlStart >= 0 && dlAgentAt > dlStart && dlAgentAt < dlGeeAt, "handleDownloadChecked must enforce Agent isolation before manual checked routes");

      const wsSearchStart = desktopWorkbenchSrc.indexOf('"workbench:search-updated"');
      const wsSearchNext = desktopWorkbenchSrc.indexOf("handleAgentSearchSettledRef.current", wsSearchStart);
      const wsGuardSnippet = desktopWorkbenchSrc.slice(wsSearchStart, wsSearchNext);
      assert.ok(wsGuardSnippet.includes("if (!targetSid)") && wsGuardSnippet.includes("return;"), "workbench:search-updated must unconditionally drop !targetSid events");
    }
  );

  await suite.test("Agent vector import preserves normalized polygon holes and ignores Session A completion after switching to Session B", async () => {
    const geometry = {
      type: "Polygon",
      coordinates: [
        [[110,30],[112,30],[112,31],[111,31],[111,32],[110,32],[110,30]],
        [[110.2,30.2],[110.4,30.2],[110.4,30.4],[110.2,30.4],[110.2,30.2]],
      ],
    };
    const preview = {
      ok: true,
      path: "aoi.geojson",
      file_name: "aoi.geojson",
      source_kind: "content",
      geojson: { type: "FeatureCollection", features: [{ type: "Feature", id: "f0", properties: { name: "AOI A" }, geometry }] },
      total_features: 1,
      fields: ["name"],
      display_field: "name",
      features: [{ id: "f0", index: 1, name: "AOI A", properties: { name: "AOI A" }, bbox: HEFEI_BBOX }],
    };
    class TestFileReader {
      result: string | null = null;
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      readAsDataURL(file: File) {
        void file.text().then((text) => {
          this.result = `data:application/octet-stream;base64,${Buffer.from(text).toString("base64")}`;
          this.onload?.();
        });
      }
    }
    const previousReader = Object.getOwnPropertyDescriptor(globalThis, "FileReader");
    Object.defineProperty(globalThis, "FileReader", { configurable: true, value: TestFileReader });
    try {
      let releasePreview: ((value: unknown) => void) | null = null;
      installSessionIsolationBridge(() => new Promise((resolve) => { releasePreview = resolve; }));
      const updates: unknown[][] = [];
      const view = render(<DesktopAgentWorkbench openSessionId="sess-a" onUpdateWorkbenchAoi={(...args) => updates.push(args)} />);
      const input = await view.findByLabelText("上传矢量文件");
      fireEvent.change(input, { target: { files: [new File(["{}"], "aoi.geojson")] } });
      await waitFor(() => assert.ok(releasePreview));
      view.rerender(<DesktopAgentWorkbench openSessionId="sess-b" onUpdateWorkbenchAoi={(...args) => updates.push(args)} />);
      await act(async () => { releasePreview?.(preview); });
      assert.deepEqual(updates, [], "Session A completion must not write into Session B");
      cleanup();

      let releaseNewChatPreview: ((value: unknown) => void) | null = null;
      installSessionIsolationBridge(() => new Promise((resolve) => { releaseNewChatPreview = resolve; }));
      const newChatUpdates: unknown[][] = [];
      const newChatView = render(<DesktopAgentWorkbench openSessionId="sess-a" newChatNonce={0} onUpdateWorkbenchAoi={(...args) => newChatUpdates.push(args)} />);
      fireEvent.change(await newChatView.findByLabelText("上传矢量文件"), { target: { files: [new File(["{}"], "aoi.geojson")] } });
      await waitFor(() => assert.ok(releaseNewChatPreview));
      newChatView.rerender(<DesktopAgentWorkbench openSessionId={null} newChatNonce={1} onUpdateWorkbenchAoi={(...args) => newChatUpdates.push(args)} />);
      await act(async () => { releaseNewChatPreview?.(preview); });
      assert.deepEqual(newChatUpdates, [], "New Chat invalidates the preceding import");
      cleanup();

      installSessionIsolationBridge(async () => preview);
      const registered = (await import("@/lib/desktopShellBridge")).getDesktopShellBridge();
      registered.application.aoiNormalize = async () => ({ ok: true, geometry, bbox: [110,30,112,32] });
      const successUpdates: unknown[][] = [];
      const successView = render(<DesktopAgentWorkbench openSessionId="sess-a" onUpdateWorkbenchAoi={(...args) => successUpdates.push(args)} />);
      fireEvent.change(await successView.findByLabelText("上传矢量文件"), { target: { files: [new File(["{}"], "aoi.geojson")] } });
      await waitFor(() => assert.equal(successUpdates.length, 1));
      assert.deepEqual(successUpdates[0][2], geometry, "real normalized geometry reaches the session AOI owner");
      assert.equal(successUpdates[0][3], "sess-a", "originating session identity is explicit");
      cleanup();

      const pickerUpdates: unknown[][] = [];
      installSessionIsolationBridge(async () => ({ ...preview, total_features: 2, features: [preview.features[0], { ...preview.features[0], id: "f1", name: "AOI A2" }] }));
      const pickerView = render(<DesktopAgentWorkbench openSessionId="sess-a" onUpdateWorkbenchAoi={(...args) => pickerUpdates.push(args)} />);
      fireEvent.change(await pickerView.findByLabelText("上传矢量文件"), { target: { files: [new File(["{}"], "multi.geojson")] } });
      await waitFor(() => assert.ok(pickerView.getByTestId("vector-feature-picker-modal")));
      pickerView.rerender(<DesktopAgentWorkbench openSessionId="sess-b" onUpdateWorkbenchAoi={(...args) => pickerUpdates.push(args)} />);
      await waitFor(() => assert.equal(pickerView.queryByTestId("vector-feature-picker-modal"), null));
      assert.deepEqual(pickerUpdates, []);
      cleanup();

      const merged = {
        type: "MultiPolygon",
        coordinates: [
          [[[110,30],[111,30],[111,31],[110,31],[110,30]]],
          [[[112,30],[113,30],[113,31],[112,31],[112,30]]],
        ],
      };
      installSessionIsolationBridge(async () => ({
        ...preview,
        total_features: 2,
        features: [preview.features[0], { ...preview.features[0], id: "f1", name: "AOI A2" }],
      }));
      const agentBridge = (await import("@/lib/desktopShellBridge")).getDesktopShellBridge();
      agentBridge.application.aoiNormalize = async () => ({ ok: true, geometry: merged, bbox: [110,30,113,31] });
      const agentPickerUpdates: unknown[][] = [];
      const agentPickerView = render(<DesktopAgentWorkbench openSessionId="sess-a" onUpdateWorkbenchAoi={(...args) => agentPickerUpdates.push(args)} />);
      fireEvent.change(await agentPickerView.findByLabelText("上传矢量文件"), { target: { files: [new File(["{}"], "multi.geojson")] } });
      await waitFor(() => assert.ok(agentPickerView.getByTestId("vector-feature-picker-modal")));
      fireEvent.click(agentPickerView.getByTestId("vector-picker-confirm"));
      await waitFor(() => assert.equal(agentPickerUpdates.length, 1));
      assert.deepEqual(agentPickerUpdates[0][2], merged, "Agent picker confirms the real MultiPolygon");
      assert.equal(agentPickerView.queryByTestId("vector-feature-picker-modal"), null);
      cleanup();

      const dialogCalls: unknown[] = [];
      installSessionIsolationBridge(async () => preview, async () => {
        dialogCalls.push(true);
        return { ok: true, path: "/tmp/aoi.geojson", paths: ["/tmp/aoi.geojson"] };
      });
      const nativeAgentBridge = (await import("@/lib/desktopShellBridge")).getDesktopShellBridge();
      nativeAgentBridge.application.aoiNormalize = async () => ({ ok: true, geometry, bbox: [110,30,112,32] });
      const nativeAgentUpdates: unknown[][] = [];
      const nativeAgentView = render(<DesktopAgentWorkbench openSessionId="sess-a" onUpdateWorkbenchAoi={(...args) => nativeAgentUpdates.push(args)} />);
      fireEvent.click(await nativeAgentView.findByRole("button", { name: "附加范围或文件" }));
      fireEvent.click(nativeAgentView.getByTestId("attach-menu-item-vector-upload"));
      await waitFor(() => assert.equal(nativeAgentUpdates.length, 1));
      assert.equal(dialogCalls.length, 1, "Agent uses the native Tauri Open dialog");
      assert.deepEqual(nativeAgentUpdates[0][2], geometry);
    } finally {
      if (previousReader) Object.defineProperty(globalThis, "FileReader", previousReader);
      else Reflect.deleteProperty(globalThis, "FileReader");
    }
  });


  await test(
    "DesktopWorkbench decouples inactive-session hydration persistence from active-session UI state",
    () => {
      const desktopWorkbenchSrc = readFileSync(
        fileURLToPath(new URL("../DesktopWorkbench.tsx", import.meta.url)),
        "utf8"
      );
      const start = desktopWorkbenchSrc.indexOf("const hydrateAgentSessionBatch = useCallback(");
      const end = desktopWorkbenchSrc.indexOf("const handleSelectAgentBatchFilter = useCallback(", start);
      assert.ok(start >= 0 && end > start, "hydrateAgentSessionBatch block exists");
      const body = desktopWorkbenchSrc.slice(start, end);
      assert.ok(
        body.includes("agentSessionClearGenerationsRef.current.current(sessionId)"),
        "hydrateAgentSessionBatch must gate persistence on per-session clear generation"
      );
      assert.ok(
        body.includes("isActiveSession: () => activeAgentSessionIdRef.current === sessionId"),
        "hydrateAgentSessionBatch must gate only active-session UI state updates on activeAgentSessionIdRef"
      );
      assert.ok(
        body.includes("onActiveSessionHydrated: (saved) =>") && body.includes("setAgentSessionWorkspace(saved)"),
        "hydrateAgentSessionBatch must apply setAgentSessionWorkspace only through onActiveSessionHydrated"
      );
    }
  );
});
