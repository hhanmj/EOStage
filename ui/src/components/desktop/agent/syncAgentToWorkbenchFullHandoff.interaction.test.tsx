import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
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
  clearAgentSessionWorkspaceCache,
  setAgentSessionWorkspaceState,
} from "@/shell/api/agentSessionWorkspace";
import { computeUnifiedBaseLayerId } from "@/lib/spatial/unifiedMapLibreRenderer";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "@/i18n";
import type { Bbox, SceneRow } from "@/lib/bridge";
import type { SourceDescriptor, SourceView } from "@/shell/api/types";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView } from "@/lib/generated/v3-contracts";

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
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopWorkbench.tsx") ||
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

const { DesktopWorkbench } = await import("../DesktopWorkbench");
const { WorkbenchMap } = await import("../../WorkbenchMap");
hooks.deregister();

const HONGHE_BBOX: Bbox = { west: 102.0, south: 23.0, east: 102.8, north: 23.6, crs: "EPSG:4326" };
const HONGHE_POLYGON = {
  type: "Polygon",
  coordinates: [[[102.0, 23.0], [102.8, 23.0], [102.8, 23.6], [102.0, 23.6], [102.0, 23.0]]],
};

const LINZHI_BBOX: Bbox = { west: 93.1, south: 28.5, east: 96.4, north: 30.8, crs: "EPSG:4326" };
const LINZHI_POLYGON = {
  type: "Polygon",
  coordinates: [[[93.1, 28.5], [96.4, 28.5], [96.4, 30.8], [93.1, 30.8], [93.1, 28.5]]],
};

function makeNisarScene(idx: number, direction: "ASCENDING" | "DESCENDING", day: string): SceneRow {
  const id = `NISAR_L1_PR_RSLC_00${idx}_LINZHI_${day.replace(/-/g, "")}`;
  const west = 93.2 + idx * 0.15;
  const south = 28.6 + (idx % 2) * 0.2;
  const east = west + 1.8;
  const north = south + 1.5;
  return {
    scene_id: id,
    product_key: id,
    granule_name: id,
    display_name: id,
    product_type: "RSLC",
    orbit_direction: direction,
    relative_orbit: 100 + (idx % 2),
    frame: 50 + (idx % 2),
    path: 100 + (idx % 2),
    polarization: "HH+HV",
    acquisition_datetime: `${day}T11:22:33Z`,
    provider: "asf",
    platform: "NISAR",
    beam_mode: "LSAR",
    size_bytes: 12_000_000_000,
    footprint_bbox: { west, south, east, north, crs: "EPSG:4326" },
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[west, south], [east, south], [east, north], [west, north], [west, south]]],
    },
  } as SceneRow;
}

const HONGHE_STORE_ITEMS = [1, 2].map((idx) => ({
  item_id: `S1A_HONGHE_OLD_${idx}`,
  provider_id: "asf",
  display_name: `S1A_IW_SLC__1SDV_HONGHE_OLD_${idx}`,
  acquisition_datetime: `2025-11-0${idx}T11:00:00Z`,
  footprint_geojson: HONGHE_POLYGON,
  metadata: {
    logical_dataset: "sar.sentinel-1",
    product_kind: "sar_scene",
    properties: {
      product_type: "SLC",
      orbit_direction: "ASCENDING",
      relative_orbit: 62,
      polarization: "VV+VH",
      beam_mode: "IW",
    },
    assets: [{ asset_key: "archive", size_bytes: 4_000_000_000 }],
  },
  payload: {},
  asset_access: { expected_size_bytes: 4_000_000_000 },
  execution_policy: null,
}));

const LINZHI_NISAR_SCENES: SceneRow[] = [
  makeNisarScene(1, "ASCENDING", "2026-01-12"),
  makeNisarScene(2, "ASCENDING", "2026-01-24"),
  makeNisarScene(3, "DESCENDING", "2026-02-05"),
  makeNisarScene(4, "DESCENDING", "2026-02-17"),
];

const defaultChannel: AgentChannelView = {
  id: "main",
  protocol: "chat_completions",
  base_url: "https://example.invalid/v1",
  model: "test-model",
  reasoning_mode: "default",
  models: [
    {
      id: "test-model",
      name: "Test Model",
      context_window: 128000,
      input_types: ["text"],
      reasoning_levels: [],
    },
  ],
  key_ready: true,
  is_default: true,
};

function createAgentBridgeForSync(): DesktopAgentBridge {
  const session = {
    session_id: "sess-linzhi-nisar",
    title: "检索林芝可用 NISAR 数据",
    created_at: "2026-12-20T05:00:00Z",
    updated_at: "2026-12-20T05:10:00Z",
    run_ids: ["run-1"],
  };
  const events = [
    {
      seq: 1,
      ts: "2026-12-20T05:00:01Z",
      kind: "message",
      payload: {
        run_id: "run-1",
        role: "user",
        text: "检索林芝可用的 NISAR L 波段 RSLC 数据",
        context: null,
      },
    },
    {
      seq: 2,
      ts: "2026-12-20T05:00:10Z",
      kind: "message",
      payload: {
        run_id: "run-1",
        role: "assistant",
        text: "已检索到林芝市 4 景 NISAR L-Band RSLC 数据。",
        context: null,
      },
    },
  ];
  return {
    channelsGet: async () => [defaultChannel],
    channelsModels: async () => ["test-model"],
    channelsProbeDraft: async () => ({
      result: { ok: true, code: null, status: null, model_count: 1 },
      models: ["test-model"],
    }),
    channelsSave: async () => [defaultChannel],
    channelsTest: async () => ({ ok: true, code: null, status: null, model_count: 1 }),
    channelsTestDraft: async () => ({ ok: true, code: null, status: null, model_count: 1 }),
    channelsSetDefault: async () => [defaultChannel],
    channelsDelete: async () => [defaultChannel],
    sessionsList: async () => [session],
    sessionsCreate: async () => session,
    sessionsDelete: async () => {},
    sessionsRename: async (sid: string, title: string) => ({ ...session, session_id: sid, title }),
    sessionsSetPinned: async () => session,
    sessionsSetArchived: async () => session,
    sessionsMove: async () => session,
    sessionsExport: async () => ({ format: "markdown", content: "", filename: "export.md" }),
    sessionsExportTo: async () => "/tmp/export.md",
    workspacesList: async () => [],
    workspacesCreate: async (name: string) => ({ workspace_id: "ws-1", name, folder: null }),
    workspacesUpdate: async (workspaceId: string) => ({ workspace_id: workspaceId, name: "ws", folder: null }),
    workspacesDelete: async () => {},
    sessionTruncate: async (_sid: string, beforeSeq: number) => ({
      session,
      cursor: Math.max(0, beforeSeq - 1),
      aoi_restored: false,
    }),
    send: async () => "run-1",
    runCancel: async () => true,
    stopAll: async () => ({
      requested_at: "2026-12-20T05:00:00Z",
      cancelled_runs: [],
      cancelled_tasks: [],
      errors: [],
    }),
    streamPoll: async (_sid: string, cursor: number) => ({
      events: events.filter((e) => e.seq > cursor),
      cursor: events.length,
    }),
    planApprove: async () => {},
    planReject: async () => {},
    runsList: async () => [],
    runsOpen: async () => ({
      run_id: "run-1",
      session_id: "sess-linzhi-nisar",
      status: "completed",
      started_at: "2026-12-20T05:00:00Z",
      ended_at: "2026-12-20T05:00:12Z",
      steps: [],
    }),
    sessionWork: async () => [],
    permissionModeGet: async () => ({ effective: "auto_approve" }),
    permissionModeSet: async () => ({ effective: "auto_approve" }),
    answerQuestion: async () => ({ ok: true, question_id: "q-1" }),
    skillsList: async () => [],
    pluginsList: async () => [],
    mcpList: async () => [],
  } as unknown as DesktopAgentBridge;
}

function createFakeGlobeRuntime() {
  const sources = new Map<string, any>();
  const layers = new Map<string, any>();
  const paintHistory: Array<{ layerId: string; prop: string; value: unknown }> = [];
  const addedLayers: any[] = [];
  const listeners = new Map<string, Set<(...args: any[]) => void>>();

  const fakeMap: any = {
    on(event: string, ...args: any[]) {
      const fn = args[args.length - 1];
      if (typeof fn === "function") {
        let set = listeners.get(event);
        if (!set) {
          set = new Set();
          listeners.set(event, set);
        }
        set.add(fn);
        if (event === "load" || event === "style.load") {
          setTimeout(() => fn({}), 0);
        }
      }
      return fakeMap;
    },
    off() {
      return fakeMap;
    },
    remove() {},
    resize() {},
    isStyleLoaded: () => true,
    getProjection: () => ({ type: "mercator" }),
    setProjection() {},
    getTerrain: () => null,
    setTerrain() {},
    setStyle() {},
    getStyle: () => ({ layers: Array.from(layers.values()), sources: {} }),
    getSource: (id: string) => sources.get(id),
    addSource(id: string, src: any) {
      sources.set(id, {
        ...src,
        setData(next: any) {
          src.data = next;
        },
      });
    },
    removeSource: (id: string) => sources.delete(id),
    getLayer: (id: string) => layers.get(id),
    addLayer(layer: any) {
      addedLayers.push(layer);
      layers.set(layer.id, { ...layer, paint: { ...(layer.paint ?? {}) }, layout: { ...(layer.layout ?? {}) } });
    },
    removeLayer: (id: string) => layers.delete(id),
    moveLayer() {},
    setPaintProperty(layerId: string, prop: string, value: unknown) {
      paintHistory.push({ layerId, prop, value });
      const l = layers.get(layerId);
      if (l) {
        l.paint = { ...(l.paint ?? {}), [prop]: value };
      }
    },
    setLayoutProperty(layerId: string, prop: string, value: unknown) {
      const l = layers.get(layerId);
      if (l) {
        l.layout = { ...(l.layout ?? {}), [prop]: value };
      }
    },
    setFeatureState() {},
    removeFeatureState() {},
    fitBounds() {},
    jumpTo() {},
    flyTo() {},
    easeTo() {},
    getBounds: () => ({
      getWest: () => 90,
      getSouth: () => 25,
      getEast: () => 105,
      getNorth: () => 35,
    }),
    getCenter: () => ({ lng: 95, lat: 29 }),
    getZoom: () => 6,
    getPitch: () => 0,
    getBearing: () => 0,
    setPadding() {},
    getCanvas: () => ({ style: {}, width: 800, height: 600 }),
    getCanvasContainer: () => document.createElement("div"),
    queryRenderedFeatures: () => [],
    addProtocol() {},
    removeProtocol() {},
  };

  return {
    sources,
    layers,
    addedLayers,
    paintHistory,
    runtime: {
      Map: class {
        constructor() {
          return fakeMap;
        }
      },
      NavigationControl: class {},
      addProtocol() {},
      removeProtocol() {},
    } as any,
  };
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  clearAgentSessionWorkspaceCache();
  unifiedMapLayerStore.resetForTest();
  unifiedMapLayerStore.resetForTest();
  window.localStorage.clear();
  window.location.hash = "";
  setCurrentLocale("zh-CN");
});

test("Full Agent → Map Workbench handoff syncs AOI, datasource, dates, and scene list with zero duplicate purple ghost pill", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  clearAgentSessionWorkspaceCache();
  const persistedAois: Array<{ display_name: string; source_kind: string; geometry: any }> = [];

  const s1Source: SourceDescriptor = {
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1 SAR",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 300,
    accounts: ["earthdata"],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const nisarSource: SourceDescriptor = {
    ...s1Source,
    resource_id: "science.nisar.l.rslc.provisional.v1",
    group_id: "nisar",
    display_name_zh: "NISAR L 波段 SAR",
  };
  const staleHongheView: SourceView = {
    resource_id: "science.sentinel-1.standard.v1",
    batch_id: "batch-honghe-stale",
    revision: 1,
    item_count: HONGHE_STORE_ITEMS.length,
    searched_at: "2026-12-01T00:00:00Z",
    pending_request_id: null,
    last_error: null,
  };

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: createAgentBridgeForSync(),
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        state: "working",
        source_kind: "administrative_boundary",
        geometry: HONGHE_POLYGON,
        bbox: [HONGHE_BBOX.west, HONGHE_BBOX.south, HONGHE_BBOX.east, HONGHE_BBOX.north],
        crs: "EPSG:4326",
        display_name: "云南省 / 红河哈尼族彝族自治州 / 红河县",
      }),
      setWorkingAoi: async (req: any) => {
        persistedAois.push({
          display_name: req.display_name,
          source_kind: req.source_kind,
          geometry: req.geometry,
        });
        return {
          state: "working",
          source_kind: req.source_kind,
          geometry: req.geometry,
          bbox: req.bbox,
          crs: req.crs,
          display_name: req.display_name,
        };
      },
      unified: {
        ...base.application.unified,
        listSources: async () => [s1Source, nisarSource],
        sourceViews: async () => [staleHongheView],
        batchPage: async (requestedBatchId, requestedRevision, page, pageSize) => {
          if (requestedBatchId === "batch-honghe-stale") {
            return {
              batch_id: "batch-honghe-stale",
              revision: requestedRevision,
              page,
              page_size: pageSize,
              total_count: HONGHE_STORE_ITEMS.length,
              items: HONGHE_STORE_ITEMS,
              rows: [],
            };
          }
          return {
            batch_id: requestedBatchId,
            revision: requestedRevision,
            page,
            page_size: pageSize,
            total_count: LINZHI_NISAR_SCENES.length,
            items: [],
            rows: [],
          };
        },
      },
    },
  });

  // Seed Agent session with Linzhi polygon AOI + NISAR L-Band RSLC + 4 scenes
  await setAgentSessionWorkspaceState("sess-linzhi-nisar", {
    workingAoi: LINZHI_BBOX,
    workingGeometry: LINZHI_POLYGON,
    aoiLabel: "西藏自治区林芝市",
    resourceId: "science.nisar.l.rslc.provisional.v1",
    batchId: "batch-linzhi-nisar",
    scenes: LINZHI_NISAR_SCENES,
    batchTotalCount: LINZHI_NISAR_SCENES.length,
    batches: [
      {
        batchId: "batch-linzhi-nisar",
        resourceId: "science.nisar.l.rslc.provisional.v1",
        revision: 2,
        scenes: LINZHI_NISAR_SCENES,
        rowStates: new Map(),
        totalCount: LINZHI_NISAR_SCENES.length,
        updatedAtMs: Date.now(),
      },
    ],
  });

  window.location.hash = "#/agent";
  const view = render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>
  );

  // Open the seeded Linzhi NISAR session in Agent workbench
  const sessionItem = await waitFor(() =>
    view.getByText(/检索林芝可用 NISAR 数据/)
  );
  fireEvent.click(sessionItem);

  // Open result panel / map so the sync button is visible
  await waitFor(() => {
    const pill = view.queryByTestId("agent-context-batch-pill");
    if (pill) fireEvent.click(pill);
    assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
  });

  // Trigger 「同步到地图工作台」
  fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));

  // Wait for Manual Workbench to become active with Linzhi AOI + NISAR scenes
  await waitFor(() => {
    const wb = view.getByTestId("manual-workbench");
    const text = wb.textContent || "";
    assert.ok(text.includes("西藏自治区林芝市"), `AOI label should sync to Linzhi, got slice: ${text.slice(0, 400)}`);
    assert.equal(text.includes("红河县"), false, "Stale Honghe AOI must not remain in Manual Workbench");
    assert.ok(text.includes("NISAR_L1_PR_RSLC_001_LINZHI"), "Synced NISAR scene 1 must appear in results list");
    assert.ok(text.includes("NISAR_L1_PR_RSLC_004_LINZHI"), "Synced NISAR scene 4 must appear in results list");
    assert.equal(text.includes("S1A_IW_SLC__1SDV_HONGHE_OLD_1"), false, "Stale Honghe scenes must be replaced");
  });

  // Verify NO duplicate purple ghost provenance pill is rendered over adopted scenes
  assert.ok(
    view.queryByTestId("workbench-layer-provenance-bar") === null,
    "Adopted scenes must not render duplicate 来自对话 ghost provenance bar"
  );

  // Verify persisted AOI backend call received real polygon + Linzhi label
  await waitFor(() => {
    assert.ok(
      persistedAois.some((a) => a.display_name === "西藏自治区林芝市" && a.geometry?.type === "Polygon"),
      "setWorkingAoi should persist the synced Linzhi polygon AOI"
    );
  });

  // Verify dataset selector switched to NISAR L-Band SAR and date inputs synced
  const wb = view.getByTestId("manual-workbench");
  const sourceSelect = wb.querySelector(
    'select:has(option[value="science.nisar.l.rslc.provisional.v1"])'
  ) as HTMLSelectElement | null;
  assert.ok(sourceSelect !== null, "Expected dataset selector in Manual Workbench");
  assert.equal(sourceSelect.value, "science.nisar.l.rslc.provisional.v1", "Dataset selector must sync to NISAR L-Band");

  const dateInputs = Array.from(wb.querySelectorAll('input[type="date"]')) as HTMLInputElement[];
  assert.ok(
    dateInputs.some((i) => i.value === "2026-01-12"),
    `Start date input should sync to 2026-01-12, found: ${dateInputs.map((i) => i.value).join(", ")}`
  );
  assert.ok(
    dateInputs.some((i) => i.value === "2026-02-17"),
    `End date input should sync to 2026-02-17, found: ${dateInputs.map((i) => i.value).join(", ")}`
  );

  // Verify checking a synced scene works immediately
  const checkBtn = Array.from(wb.querySelectorAll("button")).find((el) => {
    const label = el.getAttribute("aria-label") || el.getAttribute("title") || "";
    return label === "勾选此项" || label === "勾选" || label === "选择";
  }) as HTMLButtonElement | undefined;
  assert.ok(checkBtn !== undefined, "Expected selectable row check button for synced NISAR scene");
  fireEvent.click(checkBtn);
  await waitFor(() => {
    const nextLabel = checkBtn.getAttribute("aria-label") || checkBtn.getAttribute("title") || "";
    assert.ok(
      nextLabel.includes("取消"),
      `Synced scene check button should flip to uncheck label, got: ${nextLabel}`
    );
  });

  // Verify grouping controls (平铺 / 同幅 / 同轨) exist and work immediately on synced scenes
  const trackBtn = view.getByTestId("grouping-mode-track");
  fireEvent.click(trackBtn);
  await waitFor(() => {
    assert.equal(trackBtn.getAttribute("aria-pressed"), "true");
    assert.ok((wb.textContent || "").includes("轨道") || (wb.textContent || "").includes("Track"));
  });

  const frameBtn = view.getByTestId("grouping-mode-frame");
  fireEvent.click(frameBtn);
  await waitFor(() => {
    assert.equal(frameBtn.getAttribute("aria-pressed"), "true");
  });

  const flatBtn = view.getByTestId("grouping-mode-flat");
  fireEvent.click(flatBtn);
  await waitFor(() => {
    assert.equal(flatBtn.getAttribute("aria-pressed"), "true");
    assert.ok((wb.textContent || "").includes("NISAR_L1_PR_RSLC_004_LINZHI"));
  });
});

test("Fallback extraFootprintLayers renders strictly hollow outlines (fill-opacity: 0) with zero solid purple fill", async () => {
  const fake = createFakeGlobeRuntime();
  render(
    <I18nProvider>
      <div style={{ width: 900, height: 600 }}>
        <WorkbenchMap
          isVisible={true}
          bbox={LINZHI_BBOX}
          aoiBbox={LINZHI_BBOX}
          aoiGeometry={LINZHI_POLYGON}
          aoiName="西藏自治区林芝市"
          scenes={[]}
          globeRuntimeLoader={async () => fake.runtime}
          extraFootprintLayers={[
            {
              id: "sess-fallback::batch-1",
              sessionId: "sess-fallback",
              sessionTitle: "林芝检索",
              batchId: "batch-1",
              resourceId: "science.nisar.l.rslc.provisional.v1",
              sourceLabel: "NISAR L 波段 SAR",
              aoiBbox: LINZHI_BBOX,
              aoiGeometry: LINZHI_POLYGON,
              aoiLabel: "西藏自治区林芝市",
              scenes: LINZHI_NISAR_SCENES,
              visible: true,
              syncedAtMs: Date.now(),
            },
          ]}
        />
      </div>
    </I18nProvider>
  );

  const agentBase = computeUnifiedBaseLayerId("agent:sess-fallback::batch-1");
  await waitFor(() => {
    const fillLayer = fake.layers.get(`${agentBase}-fill`);
    const lineLayer = fake.layers.get(`${agentBase}-line`);
    assert.ok(fillLayer, "Expected fallback extra fill layer to be synced");
    assert.ok(lineLayer, "Expected fallback extra line layer to be synced");
    assert.equal(
      fillLayer.paint["fill-opacity"],
      0,
      "Fallback synced-agent layer MUST have fill-opacity 0 (no solid purple fill stacking)"
    );
    const lineOp = lineLayer.paint["line-opacity"];
    const baseLineOp = Array.isArray(lineOp) ? Number(lineOp[lineOp.length - 1]) : Number(lineOp);
    assert.ok(baseLineOp > 0, "Fallback synced-agent outline must remain visible");
  });
});

function makeS1LinzhiScene(idx: number, day: string): SceneRow {
  const id = `S1A_IW_SLC__1SDV_LINZHI_${idx}_${day.replace(/-/g, "")}`;
  const west = 93.3 + idx * 0.1;
  const south = 28.7;
  const east = west + 1.2;
  const north = south + 1.1;
  return {
    scene_id: id,
    product_key: id,
    granule_name: id,
    display_name: id,
    product_type: "SLC",
    orbit_direction: "ASCENDING",
    relative_orbit: 41,
    frame: 172,
    path: 41,
    polarization: "VV+VH",
    acquisition_datetime: `${day}T11:22:33Z`,
    provider: "asf",
    platform: "Sentinel-1A",
    beam_mode: "IW",
    size_bytes: 4_500_000_000,
    footprint_bbox: { west, south, east, north, crs: "EPSG:4326" },
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[west, south], [east, south], [east, north], [west, north], [west, south]]],
    },
  } as SceneRow;
}

test("P1-1: adopted Agent batch survives resource switch + route round-trip without resurrecting stale Honghe batch", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  clearAgentSessionWorkspaceCache();

  const linzhiS1Scenes = [
    makeS1LinzhiScene(1, "2026-03-01"),
    makeS1LinzhiScene(2, "2026-03-13"),
  ];
  const linzhiS1Items = linzhiS1Scenes.map((sc) => ({
    item_id: sc.scene_id,
    provider_id: "asf",
    display_name: sc.display_name,
    acquisition_datetime: sc.acquisition_datetime,
    footprint_geojson: sc.footprint_geojson ?? null,
    metadata: {
      logical_dataset: "sar.sentinel-1",
      product_kind: "sar_scene",
      properties: {
        product_type: "SLC",
        orbit_direction: "ASCENDING",
        relative_orbit: 41,
        frame: 172,
        path: 41,
        polarization: "VV+VH",
        beam_mode: "IW",
      },
      assets: [{ asset_key: "archive", size_bytes: 4_500_000_000 }],
    },
    payload: {},
    asset_access: { expected_size_bytes: 4_500_000_000 },
    execution_policy: null,
  }));

  const s1Source: SourceDescriptor = {
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1 SAR",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 300,
    accounts: ["earthdata"],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const s2Source: SourceDescriptor = {
    ...s1Source,
    resource_id: "science.sentinel-2.l2a.v1",
    group_id: "sentinel-2",
    display_name_zh: "Sentinel-2 L2A",
    family: "optical",
    search_mode: "catalogue_intent",
    filter_schema_id: "search.optical.sentinel-2.l2a.v1",
    filter_schema_revision: 1,
    accounts: ["cdse"],
  };

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: createAgentBridgeForSync(),
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        state: "working",
        source_kind: "administrative_boundary",
        geometry: HONGHE_POLYGON,
        bbox: [HONGHE_BBOX.west, HONGHE_BBOX.south, HONGHE_BBOX.east, HONGHE_BBOX.north],
        crs: "EPSG:4326",
        display_name: "云南省 / 红河县",
      }),
      setWorkingAoi: async (req: any) => ({
        state: "working",
        source_kind: req.source_kind,
        geometry: req.geometry,
        bbox: req.bbox,
        crs: req.crs,
        display_name: req.display_name,
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [s1Source, s2Source],
        sourceViews: async () => [
          {
            resource_id: "science.sentinel-1.standard.v1",
            batch_id: "batch-honghe-stale",
            revision: 1,
            item_count: HONGHE_STORE_ITEMS.length,
            searched_at: "2026-12-01T00:00:00Z",
            pending_request_id: null,
            last_error: null,
          },
        ],
        batchPage: async (requestedBatchId, requestedRevision, page, pageSize) => {
          if (requestedBatchId === "batch-linzhi-s1") {
            return {
              batch_id: "batch-linzhi-s1",
              revision: requestedRevision,
              page,
              page_size: pageSize,
              total_count: linzhiS1Items.length,
              items: linzhiS1Items,
              rows: [],
            };
          }
          return {
            batch_id: "batch-honghe-stale",
            revision: requestedRevision,
            page,
            page_size: pageSize,
            total_count: HONGHE_STORE_ITEMS.length,
            items: HONGHE_STORE_ITEMS,
            rows: [],
          };
        },
      },
    },
  });

  await setAgentSessionWorkspaceState("sess-linzhi-nisar", {
    workingAoi: LINZHI_BBOX,
    workingGeometry: LINZHI_POLYGON,
    aoiLabel: "西藏自治区林芝市",
    resourceId: "science.sentinel-1.standard.v1",
    batchId: "batch-linzhi-s1",
    scenes: linzhiS1Scenes,
    batchTotalCount: linzhiS1Scenes.length,
    batches: [
      {
        batchId: "batch-linzhi-s1",
        resourceId: "science.sentinel-1.standard.v1",
        revision: 3,
        scenes: linzhiS1Scenes,
        rowStates: new Map(),
        totalCount: linzhiS1Scenes.length,
        updatedAtMs: Date.now(),
      },
    ],
  });

  window.location.hash = "#/agent";
  const view = render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>
  );

  fireEvent.click(await waitFor(() => view.getByText(/检索林芝可用 NISAR 数据/)));
  await waitFor(() => {
    const pill = view.queryByTestId("agent-context-batch-pill");
    if (pill) fireEvent.click(pill);
    assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
  });
  fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));

  await waitFor(() => {
    const text = view.getByTestId("manual-workbench").textContent || "";
    assert.ok(text.includes("S1A_IW_SLC__1SDV_LINZHI_1"));
    assert.equal(text.includes("S1A_IW_SLC__1SDV_HONGHE_OLD_1"), false);
  });

  // Switch to S2 -> route to Downloads -> return to Workbench -> switch back to S1
  const wb = view.getByTestId("manual-workbench");
  const selectEl = wb.querySelector(
    'select:has(option[value="science.sentinel-2.l2a.v1"])'
  ) as HTMLSelectElement;
  fireEvent.change(selectEl, { target: { value: "science.sentinel-2.l2a.v1" } });
  await waitFor(() => assert.equal(selectEl.value, "science.sentinel-2.l2a.v1"));

  window.location.hash = "#/downloads";
  window.dispatchEvent(new Event("hashchange"));
  await new Promise((r) => setTimeout(r, 30));
  window.location.hash = "#/workbench";
  window.dispatchEvent(new Event("hashchange"));

  await waitFor(() => assert.ok(view.getByTestId("manual-workbench")));
  const selectAfterReturn = view
    .getByTestId("manual-workbench")
    .querySelector('select:has(option[value="science.sentinel-1.standard.v1"])') as HTMLSelectElement;
  fireEvent.change(selectAfterReturn, { target: { value: "science.sentinel-1.standard.v1" } });

  await waitFor(() => {
    const text = view.getByTestId("manual-workbench").textContent || "";
    assert.ok(text.includes("S1A_IW_SLC__1SDV_LINZHI_1"), "Linzhi S1 must survive resource + route round-trip");
    assert.equal(text.includes("S1A_IW_SLC__1SDV_HONGHE_OLD_1"), false, "Stale Honghe batch must NEVER resurrect");
  });
});

test("P1-2 & P1-3 & P2-1: batchId=null freezes SourceView batch, Feature<Polygon> with null bbox persists as manual_polygon, stale AOI read is ignored, and same-source track/frame filters reset", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  clearAgentSessionWorkspaceCache();

  const recordedBatches: any[] = [];
  const persistedAois: Array<{ display_name: string; source_kind: string; geometry: any }> = [];
  const clearAoiCalls: number[] = [];
  const linzhiS1Scenes = [makeS1LinzhiScene(1, "2026-04-02")];
  const linzhiS1Items = linzhiS1Scenes.map((sc) => ({
    item_id: sc.scene_id,
    provider_id: "asf",
    display_name: sc.display_name,
    acquisition_datetime: sc.acquisition_datetime,
    footprint_geojson: sc.footprint_geojson ?? null,
    metadata: {
      logical_dataset: "sar.sentinel-1",
      product_kind: "sar_scene",
      properties: {
        product_type: "SLC",
        orbit_direction: "ASCENDING",
        relative_orbit: 41,
        frame: 172,
        path: 41,
        polarization: "VV+VH",
        beam_mode: "IW",
      },
      assets: [{ asset_key: "archive", size_bytes: 4_500_000_000 }],
    },
    payload: {},
    asset_access: { expected_size_bytes: 4_500_000_000 },
    execution_policy: null,
  }));

  const s1Source: SourceDescriptor = {
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1 SAR",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 300,
    accounts: ["earthdata"],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };

  let aoiReadDelayResolve: ((val: any) => void) | null = null;
  let aoiReadCount = 0;

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: createAgentBridgeForSync(),
    application: {
      ...base.application,
      getWorkingAoi: async () => {
        aoiReadCount += 1;
        if (aoiReadCount === 2) {
          return new Promise((resolve) => {
            aoiReadDelayResolve = resolve;
          });
        }
        return {
          state: "working",
          source_kind: "administrative_boundary",
          geometry: HONGHE_POLYGON,
          bbox: [HONGHE_BBOX.west, HONGHE_BBOX.south, HONGHE_BBOX.east, HONGHE_BBOX.north],
          crs: "EPSG:4326",
          display_name: "云南省 / 红河县",
        };
      },
      setWorkingAoi: async (req: any) => {
        persistedAois.push({
          display_name: req.display_name,
          source_kind: req.source_kind,
          geometry: req.geometry,
        });
        return {
          state: "working",
          source_kind: req.source_kind,
          geometry: req.geometry,
          bbox: req.bbox,
          crs: req.crs,
          display_name: req.display_name,
        };
      },
      clearWorkingAoi: async () => {
        clearAoiCalls.push(Date.now());
        return { state: "no_aoi" };
      },
      unified: {
        ...base.application.unified,
        listSources: async () => [s1Source],
        sourceViews: async () => [],
        recordSourceViewBatch: async (req: any) => {
          recordedBatches.push(req);
          return {
            persisted: true,
            view: {
              resource_id: req.resource_id,
              batch_id: "batch-frozen-reverse-1",
              revision: 1,
              item_count: req.candidates.length,
              searched_at: "2026-12-23T00:00:00Z",
              pending_request_id: null,
              last_error: null,
            },
          };
        },
        batchPage: async (requestedBatchId, requestedRevision, page, pageSize) => ({
          batch_id: requestedBatchId,
          revision: requestedRevision,
          page,
          page_size: pageSize,
          total_count: linzhiS1Items.length,
          items: linzhiS1Items,
          rows: [],
        }),
      },
    },
  });

  // Start on Workbench to set stale track/frame filters on same Sentinel-1 source
  window.location.hash = "#/workbench";
  const view = render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>
  );
  await waitFor(() => assert.ok(view.getByTestId("manual-workbench")));
  const wbInitial = view.getByTestId("manual-workbench");
  const findConditionInput = (root: HTMLElement, labelText: string): HTMLInputElement | null => {
    const spans = Array.from(root.querySelectorAll("span"));
    const labelSpan = spans.find((s) => (s.textContent || "").trim() === labelText);
    const wrapper = labelSpan?.closest("div.flex.flex-col") ?? null;
    return (wrapper?.querySelector("input[type=\"text\"]") as HTMLInputElement | null) ?? null;
  };
  const pathInputInitial = findConditionInput(wbInitial, "Path");
  const frameInputInitial = findConditionInput(wbInitial, "Frame");
  if (pathInputInitial && frameInputInitial) {
    fireEvent.change(pathInputInitial, { target: { value: "62" } });
    fireEvent.change(frameInputInitial, { target: { value: "75" } });
    assert.equal(pathInputInitial.value, "62");
    assert.equal(frameInputInitial.value, "75");
  }

  // Seed Agent session with batchId: null, workingAoi: null, and Feature<Polygon> geometry
  await setAgentSessionWorkspaceState("sess-linzhi-nisar", {
    workingAoi: null,
    workingGeometry: {
      type: "Feature",
      properties: { name: "西藏自治区林芝市" },
      geometry: LINZHI_POLYGON,
    },
    aoiLabel: "西藏自治区林芝市",
    resourceId: "science.sentinel-1.standard.v1",
    batchId: null,
    scenes: linzhiS1Scenes,
    batchTotalCount: 1,
  });

  // Navigate to Agent and trigger sync
  window.location.hash = "#/agent";
  window.dispatchEvent(new Event("hashchange"));
  fireEvent.click(await waitFor(() => view.getByText(/检索林芝可用 NISAR 数据/)));
  await waitFor(() => {
    const pill = view.queryByTestId("agent-context-batch-pill");
    if (pill) fireEvent.click(pill);
    assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
  });
  fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));

  await waitFor(() => {
    const wb = view.getByTestId("manual-workbench");
    assert.ok((wb.textContent || "").includes("西藏自治区林芝市"));
    assert.ok((wb.textContent || "").includes("S1A_IW_SLC__1SDV_LINZHI_1"));
  });

  // P1-2: batchId=null froze a real SourceView batch via recordSourceViewBatch & row check works
  assert.equal(recordedBatches.length, 1, "Expected recordSourceViewBatch to freeze batchId=null catalog scenes");
  assert.equal(recordedBatches[0].resource_id, "science.sentinel-1.standard.v1");
  const wbAfter = view.getByTestId("manual-workbench");
  const frozenCheckBtn = Array.from(wbAfter.querySelectorAll("button")).find((el) => {
    const label = el.getAttribute("aria-label") || el.getAttribute("title") || "";
    return label === "勾选";
  }) as HTMLButtonElement | undefined;
  assert.ok(frozenCheckBtn !== undefined, "Frozen reverse-synced batch row must be selectable");
  fireEvent.click(frozenCheckBtn);
  await waitFor(() => {
    assert.ok(
      (frozenCheckBtn.getAttribute("aria-label") || "").includes("取消"),
      "Frozen batch row check button must flip to uncheck"
    );
  });

  // P1-3: Feature<Polygon> with workingAoi=null persisted as manual_polygon and NEVER cleared AOI
  assert.equal(clearAoiCalls.length, 0, "Feature<Polygon> with null bbox must never call clearWorkingAoi");
  await waitFor(() => {
    assert.ok(
      persistedAois.some((a) => a.display_name === "西藏自治区林芝市" && a.source_kind === "manual_polygon"),
      `Expected manual_polygon persistence, got: ${JSON.stringify(persistedAois)}`
    );
  });

  // P2-1: stale Path / Frame filters cleared on same-datasource sync
  if (pathInputInitial && frameInputInitial) {
    const pathAfter = findConditionInput(wbAfter, "Path");
    const frameAfter = findConditionInput(wbAfter, "Frame");
    assert.equal(pathAfter?.value ?? "", "", "Same-datasource sync must reset stale Path filter");
    assert.equal(frameAfter?.value ?? "", "", "Same-datasource sync must reset stale Frame filter");
  }

  // P1-3 race guard: resolve any delayed stale getWorkingAoi() with old Honghe AOI -> Linzhi must remain!
  if (aoiReadDelayResolve) {
    aoiReadDelayResolve({
      state: "working",
      source_kind: "administrative_boundary",
      geometry: HONGHE_POLYGON,
      bbox: [HONGHE_BBOX.west, HONGHE_BBOX.south, HONGHE_BBOX.east, HONGHE_BBOX.north],
      crs: "EPSG:4326",
      display_name: "云南省 / 红河县",
    });
    await new Promise((r) => setTimeout(r, 40));
    const afterStaleRead = view.getByTestId("manual-workbench").textContent || "";
    assert.ok(afterStaleRead.includes("西藏自治区林芝市"), "Stale getWorkingAoi response must not roll back synced AOI");
    assert.equal(afterStaleRead.includes("红河县"), false, "Stale Honghe AOI must not reappear");
  }
});

test("Codex P1: cross-resource batchless sync adopts frozen batch and navigates to Workbench instead of returning early", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  clearAgentSessionWorkspaceCache();

  const recordedBatches: any[] = [];
  const linzhiS1Scenes = [makeS1LinzhiScene(1, "2026-05-01"), makeS1LinzhiScene(2, "2026-05-13")];
  const linzhiS1Items = linzhiS1Scenes.map((sc) => ({
    item_id: sc.scene_id,
    provider_id: "asf",
    display_name: sc.display_name,
    acquisition_datetime: sc.acquisition_datetime,
    footprint_geojson: sc.footprint_geojson ?? null,
    metadata: {
      logical_dataset: "sar.sentinel-1",
      product_kind: "sar_scene",
      properties: {
        product_type: "SLC",
        orbit_direction: "ASCENDING",
        relative_orbit: 41,
        frame: 172,
        path: 41,
        polarization: "VV+VH",
        beam_mode: "IW",
      },
      assets: [{ asset_key: "archive", size_bytes: 4_500_000_000 }],
    },
    payload: {},
    asset_access: { expected_size_bytes: 4_500_000_000 },
    execution_policy: null,
  }));

  const s2Source: SourceDescriptor = {
    resource_id: "science.sentinel-2.l2a.v1",
    group_id: "sentinel-2",
    display_name_zh: "Sentinel-2 L2A",
    family: "optical",
    search_mode: "catalogue_intent",
    filter_schema_id: "search.optical.sentinel-2.l2a.v1",
    filter_schema_revision: 1,
    result_cap: 300,
    accounts: ["cdse"],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const s1Source: SourceDescriptor = {
    ...s2Source,
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1 SAR",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    accounts: ["earthdata"],
  };

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: createAgentBridgeForSync(),
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        state: "working",
        source_kind: "administrative_boundary",
        geometry: HONGHE_POLYGON,
        bbox: [HONGHE_BBOX.west, HONGHE_BBOX.south, HONGHE_BBOX.east, HONGHE_BBOX.north],
        crs: "EPSG:4326",
        display_name: "云南省 / 红河县",
      }),
      setWorkingAoi: async (req: any) => ({
        state: "working",
        source_kind: req.source_kind,
        geometry: req.geometry,
        bbox: req.bbox,
        crs: req.crs,
        display_name: req.display_name,
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [s2Source, s1Source],
        sourceViews: async () => [],
        recordSourceViewBatch: async (req: any) => {
          recordedBatches.push(req);
          return {
            persisted: true,
            view: {
              resource_id: req.resource_id,
              batch_id: "batch-cross-resource-frozen",
              revision: 1,
              item_count: req.candidates.length,
              searched_at: "2026-12-23T00:00:00Z",
              pending_request_id: null,
              last_error: null,
            },
          };
        },
        batchPage: async (requestedBatchId, requestedRevision, page, pageSize) => ({
          batch_id: requestedBatchId,
          revision: requestedRevision,
          page,
          page_size: pageSize,
          total_count: linzhiS1Items.length,
          items: linzhiS1Items,
          rows: [],
        }),
      },
    },
  });

  // Start on Workbench with Sentinel-2 selected (DIFFERENT resource than Agent's Sentinel-1).
  window.location.hash = "#/workbench";
  const view = render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>
  );
  await waitFor(() => assert.ok(view.getByTestId("manual-workbench")));
  const s2Select = view
    .getByTestId("manual-workbench")
    .querySelector('select:has(option[value="science.sentinel-2.l2a.v1"])') as HTMLSelectElement;
  fireEvent.change(s2Select, { target: { value: "science.sentinel-2.l2a.v1" } });
  await waitFor(() => assert.equal(s2Select.value, "science.sentinel-2.l2a.v1"));

  // Seed Agent session with Sentinel-1 scenes and batchId: null (cross-resource batchless sync).
  await setAgentSessionWorkspaceState("sess-linzhi-nisar", {
    workingAoi: LINZHI_BBOX,
    workingGeometry: LINZHI_POLYGON,
    aoiLabel: "西藏自治区林芝市",
    resourceId: "science.sentinel-1.standard.v1",
    batchId: null,
    scenes: linzhiS1Scenes,
    batchTotalCount: linzhiS1Scenes.length,
  });

  window.location.hash = "#/agent";
  window.dispatchEvent(new Event("hashchange"));
  fireEvent.click(await waitFor(() => view.getByText(/检索林芝可用 NISAR 数据/)));
  await waitFor(() => {
    const pill = view.queryByTestId("agent-context-batch-pill");
    if (pill) fireEvent.click(pill);
    assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
  });
  fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));

  // MUST navigate to Workbench AND adopt the frozen batch (not abort after applyResourceSwitchFilters!).
  await waitFor(() => {
    const wb = view.getByTestId("manual-workbench");
    const text = wb.textContent || "";
    assert.ok(
      text.includes("西藏自治区林芝市"),
      `Expected navigation to Workbench with Linzhi AOI (hash=${window.location.hash}, recorded=${recordedBatches.length}, textSlice=${text.slice(0, 300)})`
    );
    assert.ok(text.includes("S1A_IW_SLC__1SDV_LINZHI_1"), "Expected frozen cross-resource batch scene 1");
    assert.ok(text.includes("S1A_IW_SLC__1SDV_LINZHI_2"), "Expected frozen cross-resource batch scene 2");
  });
  assert.equal(recordedBatches.length, 1);
  assert.equal(recordedBatches[0].resource_id, "science.sentinel-1.standard.v1");
  assert.equal(window.location.hash, "#/workbench");
});

test("Codex P2: AOI-only sync suppresses stale SourceView auto-rehydration across effect flush and route round-trip", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  clearAgentSessionWorkspaceCache();

  const s1Source: SourceDescriptor = {
    resource_id: "science.sentinel-1.standard.v1",
    group_id: "sentinel-1",
    display_name_zh: "Sentinel-1 SAR",
    family: "sar",
    search_mode: "sar",
    filter_schema_id: null,
    filter_schema_revision: null,
    result_cap: 300,
    accounts: ["earthdata"],
    network_default: "direct",
    availability: "available",
    availability_reason_zh: null,
  };
  const staleHongheView: SourceView = {
    resource_id: "science.sentinel-1.standard.v1",
    batch_id: "batch-honghe-stale",
    revision: 1,
    item_count: HONGHE_STORE_ITEMS.length,
    searched_at: "2026-12-01T00:00:00Z",
    pending_request_id: null,
    last_error: null,
  };

  const base = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    agent: createAgentBridgeForSync(),
    application: {
      ...base.application,
      getWorkingAoi: async () => ({
        state: "working",
        source_kind: "administrative_boundary",
        geometry: HONGHE_POLYGON,
        bbox: [HONGHE_BBOX.west, HONGHE_BBOX.south, HONGHE_BBOX.east, HONGHE_BBOX.north],
        crs: "EPSG:4326",
        display_name: "云南省 / 红河县",
      }),
      setWorkingAoi: async (req: any) => ({
        state: "working",
        source_kind: req.source_kind,
        geometry: req.geometry,
        bbox: req.bbox,
        crs: req.crs,
        display_name: req.display_name,
      }),
      unified: {
        ...base.application.unified,
        listSources: async () => [s1Source],
        sourceViews: async () => [staleHongheView],
        batchPage: async (requestedBatchId, requestedRevision, page, pageSize) => ({
          batch_id: requestedBatchId,
          revision: requestedRevision,
          page,
          page_size: pageSize,
          total_count: HONGHE_STORE_ITEMS.length,
          items: HONGHE_STORE_ITEMS,
          rows: [],
        }),
      },
    },
  });

  // Start on Workbench where stale Honghe batch is loaded.
  window.location.hash = "#/workbench";
  const view = render(
    <I18nProvider>
      <DesktopWorkbench dark={false} onToggleDark={() => {}} />
    </I18nProvider>
  );
  await waitFor(() => {
    const text = view.getByTestId("manual-workbench").textContent || "";
    assert.ok(text.includes("S1A_IW_SLC__1SDV_HONGHE_OLD_1"), "Precondition: stale Honghe scene loaded");
  });

  // Seed Agent session with Linzhi AOI ONLY (0 scenes, no batchId).
  await setAgentSessionWorkspaceState("sess-linzhi-nisar", {
    workingAoi: LINZHI_BBOX,
    workingGeometry: LINZHI_POLYGON,
    aoiLabel: "西藏自治区林芝市",
    resourceId: "science.sentinel-1.standard.v1",
    batchId: null,
    scenes: [],
    batchTotalCount: 0,
  });

  window.location.hash = "#/agent";
  window.dispatchEvent(new Event("hashchange"));
  fireEvent.click(await waitFor(() => view.getByText(/检索林芝可用 NISAR 数据/)));
  await waitFor(() => {
    const toggleBtn = Array.from(view.container.querySelectorAll("button")).find((el) => {
      const lbl = el.getAttribute("aria-label") || el.textContent || "";
      return lbl.includes("展开地图面板");
    });
    if (toggleBtn && view.queryByTestId("btn-sync-agent-to-workbench") === null) {
      fireEvent.click(toggleBtn);
    }
    assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
  });
  fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));

  // Allow auto-load & route-entry effects to flush completely.
  await waitFor(() => {
    const text = view.getByTestId("manual-workbench").textContent || "";
    assert.ok(text.includes("西藏自治区林芝市"), "Expected Linzhi AOI synced");
    assert.equal(text.includes("S1A_IW_SLC__1SDV_HONGHE_OLD_1"), false, "Stale Honghe scene must be cleared");
  });
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(
    (view.getByTestId("manual-workbench").textContent || "").includes("S1A_IW_SLC__1SDV_HONGHE_OLD_1"),
    false,
    "Stale Honghe batch must NOT auto-rehydrate after effect flush"
  );

  // Route round-trip Downloads -> Workbench must STILL keep stale Honghe suppressed!
  window.location.hash = "#/downloads";
  window.dispatchEvent(new Event("hashchange"));
  await new Promise((r) => setTimeout(r, 30));
  window.location.hash = "#/workbench";
  window.dispatchEvent(new Event("hashchange"));
  await waitFor(() => assert.ok(view.getByTestId("manual-workbench")));
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(
    (view.getByTestId("manual-workbench").textContent || "").includes("S1A_IW_SLC__1SDV_HONGHE_OLD_1"),
    false,
    "Stale Honghe batch must NOT rehydrate after Downloads -> Workbench round-trip"
  );
});

function buildLargePolygon(bbox: Bbox, vertices: number): Record<string, unknown> {
  const cx = (bbox.west + bbox.east) / 2;
  const cy = (bbox.south + bbox.north) / 2;
  const rx = (bbox.east - bbox.west) / 2;
  const ry = (bbox.north - bbox.south) / 2;
  const ring: number[][] = [];
  for (let i = 0; i < vertices - 1; i += 1) {
    const theta = (2 * Math.PI * i) / (vertices - 1);
    ring.push([
      Number((cx + rx * Math.cos(theta)).toFixed(6)),
      Number((cy + ry * Math.sin(theta)).toFixed(6)),
    ]);
  }
  ring.push([ring[0][0], ring[0][1]]);
  return { type: "Polygon", coordinates: [ring] };
}

for (const variant of [
  {
    name: "NISAR L-band variant science.nisar.l.rslc.v1 (2196-vertex Linzhi polygon)",
    agentResourceId: "science.nisar.l.rslc.v1",
    expectedResourceId: "science.nisar.l.rslc.provisional.v1",
    expectedLabelFragment: "NISAR L",
    sceneDataset: "sar.nisar.l.rslc.provisional.v1",
    sceneIdPrefix: "NISAR_L1_PR_RSLC_LINZHI",
    platform: "NISAR",
  },
  {
    name: "NISAR L-band backend ID sar.nisar.l.rslc.provisional.v1 (2196-vertex Linzhi polygon)",
    agentResourceId: "sar.nisar.l.rslc.provisional.v1",
    expectedResourceId: "science.nisar.l.rslc.provisional.v1",
    expectedLabelFragment: "NISAR L",
    sceneDataset: "sar.nisar.l.rslc.provisional.v1",
    sceneIdPrefix: "NISAR_L1_PR_RSLC_VAL",
    platform: "NISAR",
  },
  {
    name: "NISAR S-band backend ID sar.nisar.s.ssar.rslc.v1",
    agentResourceId: "sar.nisar.s.ssar.rslc.v1",
    expectedResourceId: "science.nisar.s.ssar.rslc.v1",
    expectedLabelFragment: "NISAR S",
    sceneDataset: "sar.nisar.s.ssar.rslc.v1",
    sceneIdPrefix: "NISAR_S1_PR_RSLC_DELHI",
    platform: "NISAR-S",
  },
]) {
  test(`Reverse sync with ${variant.name} stays on NISAR with zero Sentinel-1 or POEORB contamination`, async () => {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
    setCurrentLocale("zh-CN");
    clearAgentSessionWorkspaceCache();
    const persistedAois: Array<{ display_name: string; source_kind: string; geometry: any }> = [];
    const linzhi2196 = buildLargePolygon(LINZHI_BBOX, 2196);
    const variantScenes: SceneRow[] = [0, 1].map((idx) => ({
      scene_id: `${variant.sceneIdPrefix}_${idx}`,
      product_key: `${variant.sceneIdPrefix}_${idx}.h5`,
      provider: "asf",
      platform: variant.platform,
      product_type: "RSLC",
      acquisition_datetime: `2026-02-0${idx + 1}T11:30:00Z`,
      relative_orbit: 42,
      frame: 10 + idx,
      orbit_direction: "ASCENDING",
      file_name: `${variant.sceneIdPrefix}_${idx}.h5`,
      file_size_remote: 18_000_000_000,
      download_url: `https://datapool.asf.alaska.edu/NISAR/${variant.sceneIdPrefix}_${idx}.h5`,
      footprint_bbox: { west: 93.3 + idx * 0.2, south: 28.7, east: 95.3 + idx * 0.2, north: 30.2, crs: "EPSG:4326" },
      footprint_geojson: {
        type: "Polygon",
        coordinates: [[[93.3 + idx * 0.2, 28.7], [95.3 + idx * 0.2, 28.7], [95.3 + idx * 0.2, 30.2], [93.3 + idx * 0.2, 30.2], [93.3 + idx * 0.2, 28.7]]],
      },
      native_metadata: { logical_dataset: variant.sceneDataset },
    }));

    const s1Source: SourceDescriptor = {
      resource_id: "science.sentinel-1.standard.v1",
      group_id: "sentinel-1",
      display_name_zh: "Sentinel-1 SAR",
      family: "sar",
      search_mode: "sar",
      filter_schema_id: null,
      filter_schema_revision: null,
      result_cap: 300,
      accounts: ["earthdata"],
      network_default: "direct",
      availability: "available",
      availability_reason_zh: null,
    };
    const nisarLSource: SourceDescriptor = {
      ...s1Source,
      resource_id: "science.nisar.l.rslc.provisional.v1",
      group_id: "nisar",
      display_name_zh: "NISAR L 波段 SAR",
    };
    const nisarSSource: SourceDescriptor = {
      ...s1Source,
      resource_id: "science.nisar.s.ssar.rslc.v1",
      group_id: "nisar",
      display_name_zh: "NISAR S 波段 SAR",
      accounts: ["bhoonidhi"],
    };

    const base = createWorkbenchTestDesktopShellBridge();
    registerTestDesktopShellBridge({
      ...base,
      agent: createAgentBridgeForSync(),
      application: {
        ...base.application,
        getWorkingAoi: async () => ({
          state: "working",
          source_kind: "administrative_boundary",
          geometry: HONGHE_POLYGON,
          bbox: [HONGHE_BBOX.west, HONGHE_BBOX.south, HONGHE_BBOX.east, HONGHE_BBOX.north],
          crs: "EPSG:4326",
          display_name: "云南省 / 红河哈尼族彝族自治州 / 红河县",
        }),
        setWorkingAoi: async (req: any) => {
          persistedAois.push({
            display_name: req.display_name,
            source_kind: req.source_kind,
            geometry: req.geometry,
          });
          return {
            state: "working",
            source_kind: req.source_kind,
            geometry: req.geometry,
            bbox: req.bbox,
            crs: req.crs,
            display_name: req.display_name,
          };
        },
        unified: {
          ...base.application.unified,
          listSources: async () => [s1Source, nisarLSource, nisarSSource],
          sourceViews: async () => [],
          batchPage: async (requestedBatchId, requestedRevision, page, pageSize) => ({
            batch_id: requestedBatchId,
            revision: requestedRevision,
            page,
            page_size: pageSize,
            total_count: variantScenes.length,
            items: [],
            rows: [],
          }),
        },
      },
    });

    await setAgentSessionWorkspaceState("sess-linzhi-nisar", {
      workingAoi: LINZHI_BBOX,
      workingGeometry: linzhi2196,
      aoiLabel: "西藏自治区林芝市",
      resourceId: variant.agentResourceId,
      batchId: `batch-${variant.expectedResourceId}`,
      scenes: variantScenes,
      batchTotalCount: variantScenes.length,
      batches: [
        {
          batchId: `batch-${variant.expectedResourceId}`,
          resourceId: variant.agentResourceId,
          revision: 1,
          scenes: variantScenes,
          rowStates: new Map(),
          totalCount: variantScenes.length,
          updatedAtMs: Date.now(),
        },
      ],
    });

    window.location.hash = "#/agent";
    const view = render(
      <I18nProvider>
        <DesktopWorkbench dark={false} onToggleDark={() => {}} />
      </I18nProvider>
    );

    fireEvent.click(await waitFor(() => view.getByText(/检索林芝可用 NISAR 数据/)));
    await waitFor(() => {
      const pill = view.queryByTestId("agent-context-batch-pill");
      if (pill) fireEvent.click(pill);
      assert.ok(view.queryByTestId("btn-sync-agent-to-workbench") !== null);
    });
    fireEvent.click(view.getByTestId("btn-sync-agent-to-workbench"));

    // Wait for Workbench to mount, settle availableSources validation effect, and render synced scenes.
    await waitFor(() => {
      const wb = view.getByTestId("manual-workbench");
      assert.ok((wb.textContent || "").includes(`${variant.sceneIdPrefix}_0`));
    });
    await new Promise((r) => setTimeout(r, 80));

    const wb = view.getByTestId("manual-workbench");
    const wbText = wb.textContent || "";
    const sourceSelect = wb.querySelector(
      `select:has(option[value="${variant.expectedResourceId}"])`
    ) as HTMLSelectElement | null;
    assert.ok(sourceSelect !== null, `Expected dataset selector with ${variant.expectedResourceId}`);
    assert.equal(
      sourceSelect.value,
      variant.expectedResourceId,
      `activeResourceId must normalize ${variant.agentResourceId} -> ${variant.expectedResourceId} and NEVER fall back to Sentinel-1`
    );

    // Breadcrumb / topbar must show NISAR, never Sentinel-1
    const breadcrumb = view.queryByTestId("desktop-titlebar-context")?.textContent || "";
    assert.equal(
      breadcrumb.includes("Sentinel-1"),
      false,
      `Titlebar breadcrumb must NOT show Sentinel-1, got: ${breadcrumb}`
    );
    assert.ok(
      breadcrumb.includes(variant.expectedLabelFragment) || wbText.includes(variant.expectedLabelFragment),
      `Expected ${variant.expectedLabelFragment} in breadcrumb or workbench`
    );

    // Zero POEORB orbit badges on scene cards and zero POEORB footer button
    assert.equal(
      wbText.includes("POEORB"),
      false,
      `Synced NISAR workbench must contain ZERO POEORB references, got snippet: ${wbText.slice(0, 600)}`
    );
    assert.equal(
      wbText.includes("尚未发布"),
      false,
      "Synced NISAR scene cards must NOT show Sentinel-1 orbit pending badge"
    );
    assert.equal(
      wbText.includes("精密轨道"),
      false,
      "Synced NISAR footer must NOT show 配套：精密轨道"
    );
    assert.ok(
      persistedAois.some((a) => a.geometry?.type === "Polygon" && a.display_name === "西藏自治区林芝市"),
      "2196-vertex Linzhi polygon AOI must persist on reverse sync"
    );
  });
}

test("ManualWorkbench suppresses Sentinel-1 POEORB badges/footer when NISAR scenes render even under transient Sentinel-1 resourceId", async () => {
  const { ManualWorkbench } = await import("../ManualWorkbench");
  const view = render(
    <I18nProvider>
      <ManualWorkbench
        isVisible={true}
        scientificMode="sar"
        onScientificModeChange={() => {}}
        onResetParams={() => {}}
        availableSources={[
          {
            resource_id: "science.sentinel-1.standard.v1",
            display_name_zh: "Sentinel-1",
            display_name_en: "Sentinel-1",
            family: "sar",
            search_capable: true,
            download_capable: true,
            default_provider: "asf",
            providers: ["asf"],
          } as unknown as SourceDescriptor,
        ]}
        activeResourceId="science.sentinel-1.standard.v1"
        onSelectSource={() => {}}
        productType="SLC"
        onProductTypeChange={() => {}}
        workingAoi={LINZHI_BBOX}
        workingGeometry={LINZHI_POLYGON}
        aoiLabel="西藏自治区林芝市"
        onReplaceAoi={async () => {}}
        onImportVectorSuccess={() => {}}
        startDate="2026-01-01"
        endDate="2026-02-20"
        onStartDateChange={() => {}}
        onEndDateChange={() => {}}
        orbitDirection="all"
        onOrbitDirectionChange={() => {}}
        relativeOrbit=""
        onRelativeOrbitChange={() => {}}
        frame=""
        onFrameChange={() => {}}
        searching={false}
        onTriggerSearch={() => {}}
        scenes={LINZHI_NISAR_SCENES}
        selectedSceneId={null}
        onSelectScene={() => {}}
        checkedSceneIds={new Set([LINZHI_NISAR_SCENES[0].scene_id])}
        onToggleCheckScene={() => {}}
        onToggleCheckAll={() => {}}
        onDownloadChecked={() => {}}
        downloadBusy={false}
        drawMode="rect"
        drawActive={false}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        mapLayerKey="cartoLight"
        onLayerChange={() => {}}
      />
    </I18nProvider>
  );

  await waitFor(() => {
    assert.ok((view.getByTestId("manual-workbench").textContent || "").includes("NISAR_L1_PR_RSLC_001_LINZHI"));
  });
  const text = view.getByTestId("manual-workbench").textContent || "";
  assert.equal(text.includes("POEORB"), false, "NISAR scenes must NEVER render POEORB badges even under transient S1 resourceId");
  assert.equal(text.includes("尚未发布"), false, "NISAR scenes must NEVER render orbit pending status");
  assert.equal(text.includes("精密轨道"), false, "NISAR scenes footer must NEVER show 配套：精密轨道");
});

test("ManualWorkbench and CompanionDownloadPopover suppress ESA POEORB across IRS-1A, GEE S1-GRD, orbit resource, SWOT, ALOS-2, OPERA, and Sentinel-2", async () => {
  const { ManualWorkbench } = await import("../ManualWorkbench");
  const { CompanionDownloadPopover } = await import("../CompanionDownloadPopover");

  const nonOrbitCases: Array<{ resourceId: string; scene: SceneRow }> = [
    {
      resourceId: "science.isro.irs1a.liss.v1",
      scene: {
        scene_id: "IRS1A_LISS1_19900412_001",
        product_key: "IRS1A_LISS1_19900412_001",
        provider: "bhoonidhi",
        platform: "IRS-1A",
        product_type: "LISS",
        acquisition_datetime: "1990-04-12T05:00:00Z",
        footprint_bbox: LINZHI_BBOX,
      },
    },
    {
      resourceId: "science.gee.s1-grd.v1",
      scene: {
        scene_id: "gee-s1-grd-001",
        product_key: "gee-s1-grd-001",
        provider: "gee",
        platform: "Sentinel-1",
        product_type: "GRD",
        acquisition_datetime: "2026-02-01T00:00:00Z",
        footprint_bbox: LINZHI_BBOX,
      },
    },
    {
      resourceId: "orbit.sentinel-1.poeorb.v1",
      scene: {
        scene_id: "S1A_OPER_AUX_POEORB_OPOD_20260201T000000",
        product_key: "S1A_OPER_AUX_POEORB_OPOD_20260201T000000",
        provider: "asf",
        platform: "Sentinel-1A",
        product_type: "AUX_POEORB",
        acquisition_datetime: "2026-02-01T00:00:00Z",
        footprint_bbox: LINZHI_BBOX,
      },
    },
    {
      resourceId: "science.sentinel-1.standard.v1",
      scene: {
        scene_id: "SWOT_L2_HR_RiverSP_012_345_AS_20260201",
        product_key: "SWOT_L2_HR_RiverSP_012_345_AS_20260201",
        provider: "podaac",
        platform: "SWOT",
        product_type: "RiverSP",
        acquisition_datetime: "2026-02-01T00:00:00Z",
        footprint_bbox: LINZHI_BBOX,
      },
    },
    {
      resourceId: "science.sentinel-1.standard.v1",
      scene: {
        scene_id: "ALOS2123456789-260201",
        product_key: "ALOS2123456789-260201",
        provider: "asf",
        platform: "ALOS-2",
        product_type: "L1.1",
        acquisition_datetime: "2026-02-01T00:00:00Z",
        footprint_bbox: LINZHI_BBOX,
      },
    },
    {
      resourceId: "science.sentinel-1.standard.v1",
      scene: {
        scene_id: "OPERA_L2_RTC-S1_T123_20260201",
        product_key: "OPERA_L2_RTC-S1_T123_20260201",
        provider: "asf",
        platform: "Sentinel-1A",
        product_type: "RTC-S1",
        acquisition_datetime: "2026-02-01T00:00:00Z",
        footprint_bbox: LINZHI_BBOX,
        native_metadata: { logical_dataset: "science.opera.rtc-s1.v1" },
      },
    },
    {
      resourceId: "science.sentinel-1.standard.v1",
      scene: {
        scene_id: "S2A_MSIL2A_20260201T025021_N0511_R132_T50SMA",
        product_key: "S2A_MSIL2A_20260201T025021_N0511_R132_T50SMA",
        provider: "mpc",
        platform: "Sentinel-2A",
        product_type: "S2MSI2A",
        acquisition_datetime: "2026-02-01T00:00:00Z",
        footprint_bbox: LINZHI_BBOX,
      },
    },
  ];

  for (const tc of nonOrbitCases) {
    cleanup();
    const wbView = render(
      <I18nProvider>
        <ManualWorkbench
          isVisible={true}
          scientificMode="sar"
          onScientificModeChange={() => {}}
          onResetParams={() => {}}
          availableSources={[
            {
              resource_id: "science.sentinel-1.standard.v1",
              display_name_zh: "Sentinel-1",
              display_name_en: "Sentinel-1",
              family: "sar",
              search_capable: true,
              download_capable: true,
              default_provider: "asf",
              providers: ["asf"],
            } as unknown as SourceDescriptor,
          ]}
          activeResourceId={tc.resourceId}
          onSelectSource={() => {}}
          productType="SLC"
          onProductTypeChange={() => {}}
          workingAoi={LINZHI_BBOX}
          workingGeometry={LINZHI_POLYGON}
          aoiLabel="西藏自治区林芝市"
          onReplaceAoi={async () => {}}
          onImportVectorSuccess={() => {}}
          startDate="2026-01-01"
          endDate="2026-02-20"
          onStartDateChange={() => {}}
          onEndDateChange={() => {}}
          orbitDirection="all"
          onOrbitDirectionChange={() => {}}
          relativeOrbit=""
          onRelativeOrbitChange={() => {}}
          frame=""
          onFrameChange={() => {}}
          searching={false}
          onTriggerSearch={() => {}}
          scenes={[tc.scene]}
          selectedSceneId={null}
          onSelectScene={() => {}}
          checkedSceneIds={new Set([tc.scene.scene_id])}
          onToggleCheckScene={() => {}}
          onToggleCheckAll={() => {}}
          onDownloadChecked={() => {}}
          downloadBusy={false}
          drawMode="rect"
          drawActive={false}
          onDrawModeChange={() => {}}
          onDrawActiveChange={() => {}}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
          mapLayerKey="cartoLight"
          onLayerChange={() => {}}
        />
      </I18nProvider>
    );
    await waitFor(() => {
      assert.ok((wbView.getByTestId("manual-workbench").textContent || "").includes(tc.scene.scene_id));
    });
    const text = wbView.getByTestId("manual-workbench").textContent || "";
    const isOrbitResource = tc.resourceId === "orbit.sentinel-1.poeorb.v1";
    if (!isOrbitResource) {
      assert.equal(
        text.includes("POEORB"),
        false,
        `${tc.resourceId} / ${tc.scene.scene_id} must NOT render POEORB in ManualWorkbench`
      );
      assert.equal(
        text.includes("精密轨道"),
        false,
        `${tc.resourceId} / ${tc.scene.scene_id} must NOT render 精密轨道 footer`
      );
    }
    assert.equal(
      text.includes("尚未发布"),
      false,
      `${tc.resourceId} / ${tc.scene.scene_id} must NOT render orbit pending badge`
    );
    const companionBtnText = wbView.queryByTestId("btn-companion-download")?.textContent || "";
    assert.equal(
      companionBtnText.includes("POEORB") || companionBtnText.includes("精密轨道"),
      false,
      `${tc.resourceId} / ${tc.scene.scene_id} companion button must NOT show POEORB`
    );

    cleanup();
    const popView = render(
      <I18nProvider>
        <CompanionDownloadPopover
          isOpen={true}
          onClose={() => {}}
          activeResourceId={tc.resourceId}
          selectedScenes={[tc.scene]}
          batchScenes={[tc.scene]}
          companionState={{ preciseOrbit: true, dem: false, gacos: false, extentMode: "study_area" }}
          onCompanionStateChange={() => {}}
        />
      </I18nProvider>
    );
    assert.equal(
      popView.queryByTestId("companion-item-precise-orbit"),
      null,
      `${tc.resourceId} / ${tc.scene.scene_id} must NOT show POEORB option inside CompanionDownloadPopover`
    );
  }

  // Verify CompanionDownloadPopover also hides POEORB for transient S1 resourceId + NISAR scene!
  cleanup();
  const nisarPop = render(
    <I18nProvider>
      <CompanionDownloadPopover
        isOpen={true}
        onClose={() => {}}
        activeResourceId="science.sentinel-1.standard.v1"
        selectedScenes={LINZHI_NISAR_SCENES}
        batchScenes={LINZHI_NISAR_SCENES}
        companionState={{ preciseOrbit: true, dem: false, gacos: false, extentMode: "study_area" }}
        onCompanionStateChange={() => {}}
      />
    </I18nProvider>
  );
  assert.equal(
    nisarPop.queryByTestId("companion-item-precise-orbit"),
    null,
    "CompanionDownloadPopover must NOT show POEORB option when selectedScenes are NISAR even under transient S1 resourceId"
  );
});
