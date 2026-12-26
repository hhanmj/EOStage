/**
 * agentGeeSplitMapIsolation.interaction.test.tsx
 * Item 138 Deliverable 4 (F01):
 * 验证 Agent 对话内 GeeScriptConfirmCard 点击「推送到地图 / 开启卷帘对比」真实渲染到当前对话分屏地图
 * (`agent:${sessionId}`)，同时与手动地图工作台 (`"manual"`) 及其他 Agent 会话保持 100% 严格状态隔离，
 * 仅在用户显式触发 Copy-on-Handoff (`copyWorkspaceGeeLayersToManual`) 时才跨工作区复制。
 */

import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { resolve } from "node:path";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../../test-utils/workbenchDesktopBridge";
import {
  copyWorkspaceGeeLayersToManual,
  formatCompactGeeDateRangeTag,
  getGeeLayerStoreSnapshot,
  migrateWorkspaceGeeLayers,
  pushGeeArtifactToMap,
  resetGeeLayerStoreForTest,
  resetWorkspaceGeeLayers,
  setGeeQueryInvokerForTest,
  setGeeSwipeState,
  type GeeArtifactRecord,
} from "@/lib/geeCloudSuiteClient";
import { getMapLayerStoreSnapshot, resetMapLayerStoreForTest } from "@/lib/mapLayerStore";
import { GeeLayerStackHud } from "../GeeLayerStackAndSwipe";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView, AgentStreamEvent } from "@/lib/generated/v3-contracts";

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
const { WorkbenchMap } = await import("../../WorkbenchMap");
hooks.deregister();

const BASE_API = ["https:", "", "example.invalid", "v1"].join("/");

const defaultChannel: AgentChannelView = {
  id: "main",
  protocol: "chat_completions",
  base_url: BASE_API,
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

const SAMPLE_PNG_DATA_URL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

const mkTileTpl = (layer: string) =>
  ["https:", "", "example.invalid", "gee", layer, "{z}", "{x}", "{y}"].join("/");

const AGENT_SWIPE_ARTIFACT: GeeArtifactRecord = {
  artifact_id: "art-flood-wuhan-1",
  title: "武汉洪水前后 Sentinel-1 水体变化",
  dataset_id: "COPERNICUS/S1_GRD",
  operation: "change_detect",
  bbox: [114.1, 30.3, 114.6, 30.8],
  start_date: "2026-06-01",
  end_date: "2026-07-15",
  preview_data_url: SAMPLE_PNG_DATA_URL,
  before_preview_data_url: SAMPLE_PNG_DATA_URL,
  after_preview_data_url: SAMPLE_PNG_DATA_URL,
  tile_url_template: mkTileTpl("diff"),
  before_tile_url_template: mkTileTpl("before"),
  after_tile_url_template: mkTileTpl("after"),
  vis_min: -1,
  vis_max: 1,
  palette: ["#d73027", "#fee08b", "#1a9850"],
  unit: "dB",
  created_at: 1700000000000,
};

const MANUAL_NDVI_ARTIFACT: GeeArtifactRecord = {
  artifact_id: "art-manual-ndvi-1",
  title: "手动工作台北京 NDVI 合成",
  dataset_id: "COPERNICUS/S2_SR_HARMONIZED",
  operation: "index",
  bbox: [116.2, 39.8, 116.6, 40.1],
  preview_data_url: SAMPLE_PNG_DATA_URL,
  tile_url_template: mkTileTpl("ndvi"),
  vis_min: 0,
  vis_max: 0.9,
  palette: ["#ffffe5", "#004529"],
  unit: "NDVI",
  created_at: 1700000005000,
};

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  setGeeQueryInvokerForTest(null);
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();
});

test("F01: Agent GeeScriptConfirmCard push-to-map & swipe renders in agent:${sessionId} split-map with zero Manual Workbench leakage", async () => {
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();

  setGeeQueryInvokerForTest(async (req) => {
    if (req.dataset === "gee_artifact_get") {
      return AGENT_SWIPE_ARTIFACT;
    }
    return { ok: true };
  });

  const geeEvents: AgentStreamEvent[] = [
    {
      seq: 1,
      ts: "2026-12-21T01:00:01Z",
      kind: "message",
      payload: {
        run_id: "run-gee-1",
        role: "user",
        text: "分析武汉汛期前后 SAR 水体变化并开启分屏卷帘",
        context: null,
      },
    },
    {
      seq: 2,
      ts: "2026-12-21T01:00:05Z",
      kind: "tool_round",
      payload: {
        run_id: "run-gee-1",
        call_id: "call-gee-1",
        tool_id: "gee_cloud_analyze",
        status: "done",
        duration_ms: 1800,
        output_summary: JSON.stringify({
          ok: true,
          artifact_id: AGENT_SWIPE_ARTIFACT.artifact_id,
          operation: "change_detect",
          title: AGENT_SWIPE_ARTIFACT.title,
        }),
      },
    },
    {
      seq: 3,
      ts: "2026-12-21T01:00:05Z",
      kind: "gee_artifact" as any,
      payload: {
        run_id: "run-gee-1",
        call_id: "call-gee-1",
        tool_id: "gee_cloud_analyze",
        tool_args: { operation: "change_detect" },
        summary: {
          ok: true,
          artifact_id: AGENT_SWIPE_ARTIFACT.artifact_id,
          operation: "change_detect",
          title: AGENT_SWIPE_ARTIFACT.title,
        },
      },
    },
    {
      seq: 4,
      ts: "2026-12-21T01:00:06Z",
      kind: "conclusion",
      payload: {
        run_id: "run-gee-1",
        text: "已完成武汉汛期前后 SAR 水体变化检测，可点击卡片推送至分屏地图或开启卷帘对比。",
        claims: [],
      },
    },
  ];

  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    ...base.agent,
    channelsGet: async () => [defaultChannel],
    channelsModels: async () => ["deepseek-reasoner"],
    sessionsList: async () => [
      {
        session_id: "sess-gee-a",
        title: "武汉洪水 GEE 分析",
        created_at: "2026-12-21T01:00:00Z",
        updated_at: "2026-12-21T01:00:06Z",
        run_ids: ["run-gee-1"],
      },
    ],
    streamPoll: async (_sid, cursor) =>
      cursor === 0 ? { events: geeEvents, cursor: 4 } : { events: [], cursor: 4 },
    runsList: async () => [
      {
        run_id: "run-gee-1",
        session_id: "sess-gee-a",
        status: "completed",
        started_at: "2026-12-21T01:00:01Z",
        ended_at: "2026-12-21T01:00:06Z",
      },
    ],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
  } as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });

  const view = render(
    <div>
      <div data-testid="host-agent-pane">
        <DesktopAgentWorkbench
          openSessionId="sess-gee-a"
          onOpenInMapWorkbench={() => {
            copyWorkspaceGeeLayersToManual("agent:sess-gee-a");
          }}
        />
      </div>
      <div data-testid="host-manual-pane">
        <WorkbenchMap
          mapWorkspaceId="manual"
          bbox={null}
          scenes={[]}
          selectedSceneId={null}
          onSceneSelect={() => {}}
          drawMode="none"
          drawActive={false}
          onDrawModeChange={() => {}}
          onDrawActiveChange={() => {}}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
          layerKey="arcgisSatellite"
          onLayerChange={() => {}}
        />
      </div>
    </div>
  );

  // 1. Wait for GeeScriptConfirmCard artifact buttons to hydrate
  const pushBtn = await waitFor(() => view.getByTestId("gee-push-to-map-btn"));
  const swipeBtn = await waitFor(() => view.getByTestId("gee-push-swipe-btn"));

  // Click "推送到地图" in Agent chat
  fireEvent.click(pushBtn);

  await waitFor(() => {
    const agentSnap = getGeeLayerStoreSnapshot("agent:sess-gee-a");
    assert.equal(agentSnap.layers.length, 1);
    assert.equal(agentSnap.layers[0]?.id, "art-flood-wuhan-1");
  });

  const agentPane = view.getByTestId("host-agent-pane");
  const manualPane = view.getByTestId("host-manual-pane");

  await waitFor(() => {
    assert.ok(
      agentPane.querySelector('[data-testid="gee-map-hud"]') !== null,
      "点击推送到地图后，Agent 右侧分屏地图必须真实渲染出 GEE 图层控制 HUD（不再掉入推图黑洞）"
    );
    assert.equal(
      agentPane.querySelector('[data-testid="gee-layer-stack-panel"]'),
      null,
      "Agent 右侧分屏地图不得再渲染重复竞争的底部 gee-layer-stack-panel，统一由 GisLayerManagerPanel 管理"
    );
    assert.ok(
      agentPane.querySelector('[data-testid="raster-colorbar-legend-card"]') !== null,
      "带色带元数据的栅格推送后，Agent 分屏地图应渲染可折叠色带图例卡"
    );
  });
  assert.ok(
    manualPane.querySelector('[data-testid="gee-map-hud"]') === null,
    "手动地图工作台绝不能出现 Agent 会话推送的 GEE 图层 HUD"
  );
  assert.equal(
    getGeeLayerStoreSnapshot("manual").layers.length,
    0,
    "manual 工作区必须保持 0 图层零污染"
  );
  assert.equal(
    getGeeLayerStoreSnapshot("agent:sess-gee-b").layers.length,
    0,
    "其他 Agent 会话工作区必须保持 0 图层零污染"
  );

  // 2. Click "开启卷帘对比" in Agent chat
  fireEvent.click(swipeBtn);
  await waitFor(() => {
    const agentSnap = getGeeLayerStoreSnapshot("agent:sess-gee-a");
    assert.equal(agentSnap.swipe.enabled, true, "Agent 分屏地图卷帘状态应已开启");
    assert.equal(agentSnap.swipe.leftLayerId, "art-flood-wuhan-1-before");
    assert.equal(agentSnap.swipe.rightLayerId, "art-flood-wuhan-1-after");
    assert.ok(
      agentPane.querySelector('[data-testid="gee-swipe-divider"]') !== null,
      "Agent 分屏地图应真实渲染出卷帘分割滑条"
    );
  });
  assert.equal(
    getGeeLayerStoreSnapshot("manual").swipe.enabled,
    false,
    "Agent 开启卷帘对比绝不能污染手动地图工作台的 swipe 状态"
  );
  assert.ok(
    manualPane.querySelector('[data-testid="gee-swipe-divider"]') === null,
    "手动地图工作台绝不能出现 Agent 开启的卷帘分割条"
  );

  // 3. Reverse isolation: pushing a GEE layer in Manual Workbench NEVER leaks into Agent split-map
  act(() => {
    pushGeeArtifactToMap(MANUAL_NDVI_ARTIFACT, "single", "manual");
  });
  await waitFor(() => {
    assert.equal(getGeeLayerStoreSnapshot("manual").layers.length, 1);
    assert.equal(getGeeLayerStoreSnapshot("manual").layers[0]?.id, "art-manual-ndvi-1");
    assert.ok(manualPane.querySelector('[data-testid="gee-map-hud"]') !== null);
  });
  assert.equal(
    getGeeLayerStoreSnapshot("agent:sess-gee-a").layers.some((l) => l.id === "art-manual-ndvi-1"),
    false,
    "手动工作台新增 GEE 图层绝不能反向污染 Agent 会话分屏地图"
  );

  // 4. Explicit Copy-on-Handoff ("同步到地图工作台") copies Agent layers & swipe to Manual Workbench on user demand
  const syncToWorkbenchBtn = await waitFor(() => view.getByTestId("btn-sync-agent-to-workbench"));
  fireEvent.click(syncToWorkbenchBtn);
  await waitFor(() => {
    const manualAfterHandoff = getGeeLayerStoreSnapshot("manual");
    assert.ok(
      manualAfterHandoff.layers.some((l) => l.id === "art-flood-wuhan-1-before"),
      "用户显式点击同步到地图工作台后，应将当前会话 GEE 图层复制到 manual 工作区"
    );
    assert.equal(manualAfterHandoff.swipe.enabled, true);
    assert.ok(
      manualPane.querySelector('[data-testid="gee-swipe-divider"]') !== null,
      "同步到地图工作台后，manual 工作区应同步获得卷帘对比图层与分割条"
    );
  });
});

test("F01: draft workspace migration and reset preserve strict multi-session & manual isolation", () => {
  resetGeeLayerStoreForTest();
  pushGeeArtifactToMap(MANUAL_NDVI_ARTIFACT, "single", "manual");
  pushGeeArtifactToMap(AGENT_SWIPE_ARTIFACT, "swipe", "agent:draft");

  assert.equal(getGeeLayerStoreSnapshot("agent:draft").layers.length, 2);
  assert.equal(getGeeLayerStoreSnapshot("agent:draft").swipe.enabled, true);
  assert.equal(getGeeLayerStoreSnapshot("manual").layers.length, 1);

  migrateWorkspaceGeeLayers("agent:draft", "agent:sess-created-1");
  assert.equal(getGeeLayerStoreSnapshot("agent:draft").layers.length, 0);
  assert.equal(getGeeLayerStoreSnapshot("agent:sess-created-1").layers.length, 2);
  assert.equal(getGeeLayerStoreSnapshot("agent:sess-created-1").swipe.enabled, true);
  assert.equal(getGeeLayerStoreSnapshot("manual").layers.length, 1);

  pushGeeArtifactToMap(AGENT_SWIPE_ARTIFACT, "single", "agent:draft");
  resetWorkspaceGeeLayers("agent:draft");
  assert.equal(getGeeLayerStoreSnapshot("agent:draft").layers.length, 0);
  assert.equal(getGeeLayerStoreSnapshot("agent:sess-created-1").layers.length, 2);
  assert.equal(getGeeLayerStoreSnapshot("manual").layers.length, 1);
});

test("PR148-E2E: ManualWorkbench stays pinned to manual workspace, union zoomTarget syncs on handoff, and HUD prevents wrap/collision", () => {
  // 1. Guard against DesktopWorkbench.tsx:14686 workspace leak regression
  const dwSource = readFileSync(
    resolve(process.cwd(), "src/components/desktop/DesktopWorkbench.tsx"),
    "utf8"
  );
  const mwIdx = dwSource.indexOf("<ManualWorkbench");
  assert.ok(mwIdx > 0, "DesktopWorkbench.tsx must mount <ManualWorkbench>");
  const mwEnd = dwSource.indexOf("onSuccessInlineLogin=", mwIdx);
  assert.ok(mwEnd > mwIdx, "Could not locate end of <ManualWorkbench> props");
  const mwBlock = dwSource.slice(mwIdx, mwEnd);
  assert.ok(
    mwBlock.includes('mapWorkspaceId="manual"'),
    'ManualWorkbench must always receive mapWorkspaceId="manual"'
  );
  assert.ok(
    !mwBlock.includes("mapWorkspaceId={agentIsIsolated"),
    "ManualWorkbench must never bind to agent:<sessionId> while an Agent session is active"
  );

  // 2. Seasonal date tags disambiguate identical NDVI (median) titles
  resetGeeLayerStoreForTest();
  assert.equal(formatCompactGeeDateRangeTag("2025-06-01", "2025-08-31"), "2025-06~08");
  assert.equal(formatCompactGeeDateRangeTag("2025-09-01", "2025-11-30"), "2025-09~11");
  assert.equal(formatCompactGeeDateRangeTag("2025-11-01", "2026-02-28"), "2025-11~2026-02");

  const summerNdvi: GeeArtifactRecord = {
    artifact_id: "art-hefei-summer",
    title: "NDVI (median)",
    dataset_id: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "index_composite",
    bbox: [117.15, 31.78, 117.35, 31.93],
    start_date: "2025-06-01",
    end_date: "2025-08-31",
    tile_url_template: "https://earthengine.googleapis.com/summer/{z}/{x}/{y}",
    vis_min: -0.2,
    vis_max: 0.85,
    palette: ["#d73027", "#fee08b", "#1a9850"],
    unit: "NDVI",
    created_at: 1798008800,
  };
  const autumnNdvi: GeeArtifactRecord = {
    artifact_id: "art-hefei-autumn",
    title: "NDVI (median)",
    dataset_id: "COPERNICUS/S2_SR_HARMONIZED",
    operation: "index_composite",
    bbox: [117.2, 31.8, 117.45, 31.98],
    tile_url_template: "https://earthengine.googleapis.com/autumn/{z}/{x}/{y}",
    vis_min: -0.2,
    vis_max: 0.85,
    palette: ["#d73027", "#fee08b", "#1a9850"],
    unit: "NDVI",
    data_layer_record: {
      dataset_source: "official",
      dataset_id: "COPERNICUS/S2_SR_HARMONIZED",
      time_range: { start_date: "2025-09-01", end_date: "2025-11-30" },
    },
    created_at: 1798008900,
  };

  pushGeeArtifactToMap(summerNdvi, "single", "agent:sess-hefei");
  pushGeeArtifactToMap(autumnNdvi, "single", "agent:sess-hefei");
  setGeeSwipeState(
    {
      enabled: true,
      leftLayerId: "art-hefei-summer",
      rightLayerId: "art-hefei-autumn",
      positionPct: 35,
    },
    "agent:sess-hefei"
  );

  const agentSnap = getGeeLayerStoreSnapshot("agent:sess-hefei");
  assert.equal(agentSnap.layers.find((l) => l.id === "art-hefei-summer")?.title, "NDVI (median · 2025-06~08)");
  assert.equal(agentSnap.layers.find((l) => l.id === "art-hefei-autumn")?.title, "NDVI (median · 2025-09~11)");

  // Manual workspace remains completely empty before explicit sync
  assert.equal(getGeeLayerStoreSnapshot("manual").layers.length, 0);
  assert.equal(getGeeLayerStoreSnapshot("manual").swipe.enabled, false);

  // Explicit sync copies layers, swipe, AND union zoomTarget + viewportCommand to manual
  const copied = copyWorkspaceGeeLayersToManual("agent:sess-hefei");
  assert.equal(copied, 2);
  const manualCloud = getGeeLayerStoreSnapshot("manual");
  assert.equal(manualCloud.layers.length, 2);
  assert.equal(manualCloud.swipe.enabled, true);
  assert.equal(manualCloud.swipe.positionPct, 35);
  assert.deepEqual(manualCloud.zoomTarget?.bbox, [117.15, 31.78, 117.45, 31.98]);
  const manualWs = getMapLayerStoreSnapshot().workspaces.manual;
  assert.deepEqual(manualWs?.viewportCommand?.bbox, {
    west: 117.15,
    south: 31.78,
    east: 117.45,
    north: 31.98,
    crs: "EPSG:4326",
  });

  // 3. GeeLayerStackHud respects bottomOffsetPx and prevents 卷帘对比 wrap
  const hudView = render(
    <GeeLayerStackHud workspaceId="agent:sess-hefei" bottomOffsetPx={160} />
  );
  const container = hudView.getByTestId("gee-layer-stack-container") as HTMLElement;
  assert.equal(container.style.bottom, "160px");
  const swipeToggle = hudView.getByTestId("gee-toggle-swipe-btn") as HTMLElement;
  assert.ok(swipeToggle.className.includes("whitespace-nowrap"));
  assert.ok(swipeToggle.className.includes("shrink-0"));
  assert.ok(hudView.getByTestId("gee-swipe-left-badge").textContent?.includes("2025-06~08"));
  assert.ok(hudView.getByTestId("gee-swipe-right-badge").textContent?.includes("2025-09~11"));
});
