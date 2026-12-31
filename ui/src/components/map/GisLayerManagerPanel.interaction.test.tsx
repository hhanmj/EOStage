import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { beforeEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import {
  getTestWorkspace,
  resetUnifiedTestStore as resetMapLayerStoreForTest,
  setTestSwipeState as setWorkspaceCloudSwipeState,
  syncTestDerivedLayers as syncDerivedMapLayers,
  upsertTestLayerFromLegacy,
} from "../../test-utils/unifiedLayerTestHelper";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import { GisLayerManagerPanel } from "./GisLayerManagerPanel";
import { formatCleanSwipeLayerTitle } from "../../lib/mapLayers/layerInputHelpers";
type DerivedMapLayerInput = Record<string, unknown>;
const resetMapLayerRegistryForTest = () => {};
const registerExternalMapLayer = (ws: string, raw: Record<string, unknown>) =>
  upsertTestLayerFromLegacy(ws, raw);
const pushWorkspaceCloudLayer = (
  raw: Record<string, unknown>,
  autoZoom = false,
  ws = "manual",
) => upsertTestLayerFromLegacy(ws, raw, { autoZoom });
const registerLayer = (ws: string, raw: Record<string, unknown>, opts?: { autoZoom?: boolean }) =>
  upsertTestLayerFromLegacy(ws, raw, opts);
const getMapLayerStoreSnapshot = () => unifiedMapLayerStore.getSnapshot();
const getMapLayerRegistrySnapshot = () => unifiedMapLayerStore.getSnapshot();
const getWorkspaceCloudSnapshot = (ws = "manual") => getTestWorkspace(ws);
const selectWorkspaceBucket = (_snap: unknown, ws = "manual") => getTestWorkspace(ws);
const selectOrderedLayers = (_snap: unknown, ws = "manual") =>
  getTestWorkspace(ws).orderedLayerIds.map((id) => getTestWorkspace(ws).layersById[id]).filter(Boolean);
const selectRegistryOrderedLayers = selectOrderedLayers;

const BBOX = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" as const };

function seedLayers(): DerivedMapLayerInput[] {
  return [
    {
      id: "aoi:active",
      kind: "aoi",
      group: "vector",
      origin: "aoi",
      title: "Workspace AOI",
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "AOI", color: "#eab308" }] },
      source: { bbox: BBOX },
    },
    {
      id: "workbench:scene-footprints",
      kind: "scene_footprint",
      group: "vector",
      origin: "workbench",
      title: "工作台检索范围",
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "升轨", color: "#2563eb" }] },
      source: { bbox: BBOX },
    },
    {
      id: "gee:ndvi",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "NDVI",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.88,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: -0.2, max: 0.85, unit: "NDVI", palette: ["#8c510a", "#1b6b4a"] } },
      source: { bbox: BBOX, imageUrl: "data:image/png;base64,AA==", geeLayerId: "ndvi" },
    },
    {
      id: "gee:ndvi2",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "NDVI B",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.7,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: 0, max: 1, unit: "NDVI", palette: ["#8c510a", "#1b6b4a"] } },
      source: { bbox: BBOX, imageUrl: "data:image/png;base64,AA==", geeLayerId: "ndvi2" },
    },
    {
      id: "preview:s1",
      kind: "preview",
      group: "overlay",
      origin: "preview",
      title: "Sentinel-1 Quicklook",
      persistence: "ephemeral",
      visible: true,
      opacity: 1,
      pinned: false,
      removable: false,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "Quicklook", color: "#0284c7" }] },
      source: { bbox: BBOX, imageUrl: "https://example.invalid/s1.png", sceneId: "s1" },
    },
    {
      id: "agent:s1",
      kind: "agent_synced",
      group: "vector",
      origin: "agent",
      title: "Synced Agent Layer",
      persistence: "persistent",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: false },
      legend: { items: [{ label: "Agent", color: "#8b5cf6" }] },
      source: { bbox: BBOX, agentLayerId: "s1" },
    },
  ];
}

beforeEach(() => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  syncDerivedMapLayers("manual", seedLayers());
});

test.afterEach(() => {
  cleanup();
});

function rowButton(row: HTMLElement, fragment: string): HTMLElement {
  const button = Array.from(row.querySelectorAll("button"))
    .find((item) => (item.getAttribute("aria-label") ?? "").includes(fragment));
  if (!button) throw new Error(`button containing ${fragment} not found`);
  return button;
}

test("production layer manager renders grouped stack rows and hides footer-managed kinds", () => {
  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  assert.ok(view.getByTestId("gis-layer-manager"));
  for (const id of ["aoi:active", "workbench:scene-footprints", "gee:ndvi", "preview:s1", "agent:s1"]) {
    assert.ok(view.getByTestId(`gis-layer-row-${id}`), `missing row ${id}`);
  }
  // Footer-managed kinds (basemap / place labels / terrain) never render as stack rows
  assert.equal(view.queryByTestId("gis-layer-row-system:basemap"), null);
  assert.equal(view.queryByTestId("gis-layer-row-system:place-labels"), null);
  assert.equal(view.queryByTestId("gis-layer-row-system:terrain"), null);
  assert.ok(view.getByTestId("gis-layer-group-gee_cloud"));
  assert.ok(view.getByTestId("gis-layer-group-geo_catalog"));
  assert.equal(view.queryByTestId("gis-layer-group-vectors_top"), null);
});

test("basemap / tiles footer starts collapsed and expands only from its summary row", () => {
  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      footerSummary={{ basemapLabel: "ArcGIS 卫星", labelsLabel: "影像注记" }}
      footer={<div data-testid="stub-basemap-footer">basemap grid</div>}
    />,
  );
  // The popover opens laser-focused on the layer stack: the active rows render
  // while the basemap / tiles controls stay folded away.
  assert.ok(view.getByTestId("gis-layer-row-ndvi"));
  const section = view.getByTestId("gis-basemap-tiles-section");
  assert.equal(section.getAttribute("data-expanded"), "false");
  const toggle = view.getByTestId("gis-basemap-tiles-toggle");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  const summary = view.getByTestId("gis-basemap-tiles-summary");
  assert.ok(summary.textContent?.includes("ArcGIS 卫星"));
  assert.ok(summary.textContent?.includes("影像注记"));
  assert.equal(view.queryByTestId("gis-basemap-tiles-body"), null);
  assert.equal(view.queryByTestId("stub-basemap-footer"), null);

  fireEvent.click(toggle);
  assert.equal(view.getByTestId("gis-basemap-tiles-toggle").getAttribute("aria-expanded"), "true");
  assert.equal(view.getByTestId("gis-basemap-tiles-section").getAttribute("data-expanded"), "true");
  assert.ok(view.getByTestId("gis-basemap-tiles-body"));
  assert.ok(view.getByTestId("stub-basemap-footer"));

  fireEvent.click(view.getByTestId("gis-basemap-tiles-toggle"));
  assert.equal(view.getByTestId("gis-basemap-tiles-toggle").getAttribute("aria-expanded"), "false");
  assert.equal(view.queryByTestId("stub-basemap-footer"), null);
});

test("visibility toggle drives the unified store and fires GEE / Agent callbacks", () => {
  const geeCalls: any[][] = [];
  const agentCalls: any[][] = [];
  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      onToggleGeeLayer={(geeLayerId, visible) => geeCalls.push([geeLayerId, visible])}
      onToggleAgentLayer={(agentLayerId) => agentCalls.push([agentLayerId])}
    />,
  );
  fireEvent.click(rowButton(view.getByTestId("gis-layer-row-ndvi"), "NDVI"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["ndvi"]?.visible, false);
  assert.deepEqual(geeCalls, [["ndvi", false]]);

  fireEvent.click(rowButton(view.getByTestId("gis-layer-row-agent:s1"), "Synced Agent Layer"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["agent:s1"]?.visible, false);
  assert.deepEqual(agentCalls, [["s1"]]);
});

test("live opacity slider writes the unified store", () => {
  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const row = view.getByTestId("gis-layer-row-ndvi");
  fireEvent.click(row.querySelector("button[aria-expanded]") as HTMLElement);
  const slider = row.querySelector('input[type="range"]') as HTMLInputElement;
  fireEvent.change(slider, { target: { value: "45" } });
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["ndvi"]?.opacity, 0.45);
});

test("up/down reorder buttons change store z-order within the same sourceKind group", () => {
  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  // gee:ndvi and gee:ndvi2 share the cloud_raster group; moving gee:ndvi2 up places it above gee:ndvi
  const ndvi2Row = view.getByTestId("gis-layer-row-ndvi2");
  fireEvent.click(ndvi2Row.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(ndvi2Row, "上移"));
  const order = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((layer) => layer.id);
  assert.ok(order.indexOf("ndvi2") < order.indexOf("ndvi"));

  // preview:s1 is the sole item in catalog_overlay, so its move-up button is disabled
  const previewRow = view.getByTestId("gis-layer-row-preview:s1");
  fireEvent.click(previewRow.querySelector("button[aria-expanded]") as HTMLElement);
  const previewUpBtn = view.getByTestId("gis-layer-up-preview:s1") as HTMLButtonElement;
  assert.equal(previewUpBtn.disabled, true);
});

test("pin protects ephemeral layers from the clear sweep; remove fires the GEE callback", () => {
  const geeRemoveCalls: any[][] = [];
  const geeClearCalls: any[][] = [];
  const previewRemoveCalls: any[][] = [];
  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      onRemoveGeeLayer={(geeLayerId) => geeRemoveCalls.push([geeLayerId])}
      onClearUnpinnedGeeLayers={() => geeClearCalls.push([])}
      onRemovePinnedPreview={(sceneId) => previewRemoveCalls.push([sceneId])}
    />,
  );
  const geeRow = view.getByTestId("gis-layer-row-ndvi");
  fireEvent.click(rowButton(geeRow, "固定"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["ndvi"]?.pinned, true);

  fireEvent.click(
    view.getByTestId("gis-layer-manager").querySelector('button[aria-label*="清空"]') as HTMLElement,
  );
  // The sweep removes the unpinned gee:ndvi2 but the pinned gee:ndvi survives
  assert.deepEqual(geeClearCalls, [[]]);
  assert.ok(getMapLayerStoreSnapshot().workspaces.manual.layersById["ndvi"], "pinned GEE must survive");
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["ndvi2"], undefined);
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["preview:s1"], undefined);
  // Only the unpinned preview ID is removed; pinned previews would survive
  assert.deepEqual(previewRemoveCalls, [["s1"]]);

  // Unpinned GEE is removed by the next sweep and fires the GEE clear callback
  fireEvent.click(rowButton(view.getByTestId("gis-layer-row-ndvi"), "取消固定"));
  fireEvent.click(
    view.getByTestId("gis-layer-manager").querySelector('button[aria-label*="清空"]') as HTMLElement,
  );
  assert.deepEqual(geeClearCalls, [[], []]);
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["ndvi"], undefined);
});

test("conditional swipe slots assign store slots and sync GEE swipe state", () => {
  const swipeCalls: any[][] = [];
  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      swipeSupported
      onSwipeGeeChange={(patch) => swipeCalls.push([patch])}
    />,
  );
  const geeRow = view.getByTestId("gis-layer-row-ndvi");
  fireEvent.click(geeRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(geeRow, "卷帘 L"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.swipe.leftLayerId, "ndvi");
  assert.deepEqual(swipeCalls, [[{ enabled: false, leftLayerId: "ndvi", rightLayerId: null, positionPct: 50 }]]);

  const previewRow = view.getByTestId("gis-layer-row-ndvi2");
  fireEvent.click(previewRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(previewRow, "卷帘 R"));
  const ws = getMapLayerStoreSnapshot().workspaces.manual;
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "ndvi");
  assert.equal(ws.swipe.rightLayerId, "ndvi2");
});

test("zoom-to-layer fires focusBounds for bbox-backed layers", () => {
  const calls: any[][] = [];
  const view = render(<GisLayerManagerPanel workspaceId="manual" onFocusBounds={(bbox) => calls.push([bbox])} />);
  const row = view.getByTestId("gis-layer-row-preview:s1");
  fireEvent.click(row.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(row, "缩放到"));
  assert.deepEqual(calls, [[BBOX]]);
});

test("declarative external overlay rows render and survive derived re-syncs", () => {
  registerExternalMapLayer("manual", {
    id: "insar:los-velocity",
    providerId: "insar-velocity-plugin",
    kind: "external_raster",
    title: "InSAR LOS Velocity",
    subtitle: "MintPy mean velocity (mm/yr)",
    persistence: "persistent",
    opacity: 0.75,
    legend: {
      continuous: { min: -40, max: 40, unit: "mm/yr", palette: ["#b91c1c", "#f8fafc", "#1d4ed8"] },
    },
    source: { bbox: BBOX, tileUrlTemplate: "https://example.invalid/insar/{z}/{x}/{y}.png", maxZoom: 16 },
  });
  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const row = view.getByTestId("gis-layer-row-insar:los-velocity");
  assert.ok(row);
  assert.equal(row.getAttribute("data-origin"), "open_science");
  syncDerivedMapLayers("manual", seedLayers());
  assert.ok(getMapLayerStoreSnapshot().workspaces.manual.layersById["insar:los-velocity"]);
});

test("remove button drops the store record and fires the GEE callback", () => {
  const geeRemoveCalls: any[][] = [];
  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onRemoveGeeLayer={(geeLayerId) => geeRemoveCalls.push([geeLayerId])} />,
  );
  const geeRow = view.getByTestId("gis-layer-row-ndvi");
  fireEvent.click(geeRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(geeRow, "移除"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["ndvi"], undefined);
  assert.deepEqual(geeRemoveCalls, [["ndvi"]]);
});

test("mixed pinned+unpinned preview clear removes only unpinned preview IDs", () => {
  resetMapLayerStoreForTest();
  syncDerivedMapLayers("manual", [
    {
      id: "preview:s1",
      kind: "preview",
      group: "overlay",
      origin: "preview",
      title: "Quicklook A",
      persistence: "ephemeral",
      visible: true,
      opacity: 1,
      pinned: false,
      removable: false,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, imageUrl: "https://example.invalid/a.png", sceneId: "s1" },
    },
    {
      id: "preview:s2",
      kind: "preview",
      group: "overlay",
      origin: "preview",
      title: "Quicklook B",
      persistence: "ephemeral",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, imageUrl: "https://example.invalid/b.png", sceneId: "s2" },
    },
  ]);
  const removed: any[][] = [];
  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onRemovePinnedPreview={(sceneId) => removed.push([sceneId])} />,
  );
  fireEvent.click(view.getByTestId("gis-layer-manager").querySelector('button[aria-label*="清空"]') as HTMLElement);
  assert.deepEqual(removed, [["s1"]]);
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["preview:s1"], undefined);
  assert.ok(getMapLayerStoreSnapshot().workspaces.manual.layersById["preview:s2"], "pinned preview must survive");
});


test("auto-hydrated cloud dual swipe is visible in GisLayerManagerPanel L/R slots", () => {
  // The hydrated pair must exist in the registry (single source of truth)
  // before the swipe state references it.
  for (const id of ["ndvi", "ndvi2"]) {
    pushWorkspaceCloudLayer(
      {
        id,
        title: id,
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "ndvi",
        bbox: [110, 30, 111, 31],
        tileUrlTemplate: `/tiles/${id}/{z}/{x}/{y}.png`,
        visMin: -1,
        visMax: 1,
        palette: ["#d73027", "#1a9850"],
        unit: "NDVI",
      },
      false,
      "manual",
    );
  }
  // Simulate auto-hydration writing the cloud swipe with bare cloud layer ids.
  setWorkspaceCloudSwipeState(
    { enabled: true, leftLayerId: "ndvi", rightLayerId: "ndvi2", positionPct: 45 },
    "manual",
  );
  // The legacy cloud view is derived straight from the registry (single source
  // of truth): the hydrated pair must surface there with bare cloud ids.
  const cloudSwipe = getWorkspaceCloudSnapshot("manual").swipe;
  assert.equal(cloudSwipe.enabled, true);
  assert.equal(cloudSwipe.leftLayerId, "ndvi");
  assert.equal(cloudSwipe.rightLayerId, "ndvi2");
  const ws = getMapLayerStoreSnapshot().workspaces.manual;
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "ndvi");
  assert.equal(ws.swipe.rightLayerId, "ndvi2");

  const view = render(<GisLayerManagerPanel workspaceId="manual" swipeSupported />);
  // The panel expands one row at a time; verify each slot after expanding its own row.
  const leftRow = view.getByTestId("gis-layer-row-ndvi");
  fireEvent.click(leftRow.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(rowButton(leftRow, "卷帘 L").getAttribute("aria-pressed"), "true");
  const rightRow = view.getByTestId("gis-layer-row-ndvi2");
  fireEvent.click(rightRow.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(rowButton(rightRow, "卷帘 R").getAttribute("aria-pressed"), "true");
});

test("expanded layer detail localizes raw snake_case kinds across zh-CN, en, and ja with unified opacity and source badges", () => {
  const kindLayers: DerivedMapLayerInput[] = [
    {
      id: "gee:local-vec",
      kind: "local_artifact",
      group: "overlay",
      origin: "local",
      title: "study_area.geojson",
      subtitle: "local_vector",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.95,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "Vector", color: "#22c55e" }] },
      source: { bbox: BBOX, geeLayerId: "local-vec" },
    },
    {
      id: "gee:local-ras",
      kind: "local_artifact",
      group: "overlay",
      origin: "local",
      title: "dem_clip.tif",
      subtitle: "local_raster",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "local-ras" },
    },
    {
      id: "gee:compute-1",
      kind: "gee_raster",
      group: "overlay",
      origin: "geo_compute",
      title: "Buffer Zone",
      subtitle: "geo_compute",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.85,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "compute-1" },
    },
    {
      id: "gee:cloud-1",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "Sentinel-2 NDVI",
      subtitle: "gee_cloud",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.8,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "cloud-1" },
    },
    {
      id: "gee:unknown-snake",
      kind: "local_artifact",
      group: "overlay",
      origin: "local",
      title: "custom.gpkg",
      subtitle: "future_internal_kind",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "unknown-snake" },
    },
  ];

  const cases = [
    {
      locale: "zh-CN",
      expectedSubtitles: {
        "gee:local-vec": "本地矢量文件",
        "gee:local-ras": "本地栅格",
        "gee:compute-1": "空间计算",
        "gee:cloud-1": "GEE 云端",
        "gee:unknown-snake": "本地文件",
      },
      expectedBadges: {
        "gee:local-vec": { label: "本地文件", tone: "text-sp-token-aoi-ink" },
        "gee:compute-1": { label: "空间计算", tone: "text-sp-token-skill-ink" },
        "gee:cloud-1": { label: "GEE 云端", tone: "text-sp-accent" },
      },
      opacityLabel: "不透明度",
    },
    {
      locale: "en",
      expectedSubtitles: {
        "gee:local-vec": "Local vector",
        "gee:local-ras": "Local raster",
        "gee:compute-1": "Spatial compute",
        "gee:cloud-1": "GEE Cloud",
        "gee:unknown-snake": "Local file",
      },
      expectedBadges: {
        "gee:local-vec": { label: "Local File", tone: "text-sp-token-aoi-ink" },
        "gee:compute-1": { label: "GeoCompute", tone: "text-sp-token-skill-ink" },
        "gee:cloud-1": { label: "GEE Cloud", tone: "text-sp-accent" },
      },
      opacityLabel: "Opacity",
    },
    {
      locale: "ja",
      expectedSubtitles: {
        "gee:local-vec": "ローカルベクター",
        "gee:local-ras": "ローカルラスター",
        "gee:compute-1": "空間計算",
        "gee:cloud-1": "GEE クラウド",
        "gee:unknown-snake": "ローカルファイル",
      },
      expectedBadges: {
        "gee:local-vec": { label: "ローカルファイル", tone: "text-sp-token-aoi-ink" },
        "gee:compute-1": { label: "空間計算", tone: "text-sp-token-skill-ink" },
        "gee:cloud-1": { label: "GEE クラウド", tone: "text-sp-accent" },
      },
      opacityLabel: "不透明度",
    },
  ] as const;

  for (const spec of cases) {
    cleanup();
    window.localStorage.setItem(LOCALE_STORAGE_KEY, spec.locale);
    setCurrentLocale(spec.locale);
    resetMapLayerStoreForTest();
    syncDerivedMapLayers("manual", kindLayers);
    const view = render(<GisLayerManagerPanel workspaceId="manual" />);

    for (const [layerId, expectedBadge] of Object.entries(spec.expectedBadges)) {
      const badge = view.getByTestId(`gis-layer-origin-badge-${layerId}`);
      assert.equal(badge.textContent?.trim(), expectedBadge.label);
      assert.ok(badge.className.includes(expectedBadge.tone), `${spec.locale} ${layerId} missing tone ${expectedBadge.tone}`);
    }

    for (const [layerId, expectedSubtitle] of Object.entries(spec.expectedSubtitles)) {
      const row = view.getByTestId(`gis-layer-row-${layerId}`);
      fireEvent.click(row.querySelector("button[aria-expanded]") as HTMLElement);
      const subtitleEl = view.getByTestId(`gis-layer-subtitle-${layerId}`);
      assert.equal(subtitleEl.textContent?.trim(), expectedSubtitle);
      assert.equal(subtitleEl.getAttribute("title"), expectedSubtitle);
      const rowText = row.textContent ?? "";
      for (const rawEnum of ["local_vector", "local_raster", "geo_compute", "gee_cloud", "future_internal_kind"]) {
        assert.equal(rowText.includes(rawEnum), false, `raw enum ${rawEnum} leaked in ${spec.locale}`);
      }
      assert.ok(rowText.includes(spec.opacityLabel), `expected opacity label ${spec.opacityLabel} in ${spec.locale}`);
      if (spec.locale === "zh-CN") {
        assert.equal(rowText.includes("透明度") && !rowText.includes("不透明度"), false);
      }
    }

    // Verify icon buttons apply tamed focus-visible ring styling instead of harsh browser focus outlines
    const vecRow = view.getByTestId("gis-layer-row-local-vec");
    const zoomBtn = vecRow.querySelector('button[aria-label*="study_area.geojson"]') as HTMLElement;
    assert.ok(zoomBtn.className.includes("outline-none"));
    assert.ok(zoomBtn.className.includes("focus-visible:ring-1"));
    assert.ok(zoomBtn.className.includes("focus-visible:ring-sp-text-secondary"));
  }
});

test("reclassified local_raster and geo_compute rasters retain L/R swipe controls while vectors and non-backed previews do not", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  syncDerivedMapLayers("manual", [
    {
      id: "gee:local-dem",
      kind: "gee_raster",
      group: "overlay",
      origin: "local",
      title: "local_dem.tif",
      subtitle: "local_raster",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, imageUrl: "data:image/png;base64,AA==", geeLayerId: "local-dem" },
    },
    {
      id: "gee:compute-ndwi",
      kind: "gee_raster",
      group: "overlay",
      origin: "geo_compute",
      title: "Computed NDWI",
      subtitle: "geo_compute",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.85,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, imageUrl: "data:image/png;base64,BB==", geeLayerId: "compute-ndwi" },
    },
    {
      id: "gee:local-vec",
      kind: "gee_vector",
      group: "vector",
      origin: "local",
      title: "boundary.geojson",
      subtitle: "local_vector",
      persistence: "ephemeral",
      visible: true,
      opacity: 1,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "local-vec" },
    },
    {
      id: "preview:quicklook-1",
      kind: "preview",
      group: "overlay",
      origin: "preview",
      title: "Catalog Quicklook",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: false,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, imageUrl: "https://example.invalid/ql.png", sceneId: "ql-1" },
    },
  ]);

  const swipeCalls: any[] = [];
  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      swipeSupported
      onSwipeGeeChange={(patch) => swipeCalls.push(patch)}
    />,
  );

  // Reclassified local_raster (origin="local") keeps L/R swipe controls
  const localRow = view.getByTestId("gis-layer-row-local-dem");
  assert.equal(localRow.getAttribute("data-origin"), "local");
  fireEvent.click(localRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(localRow, "卷帘 L"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.swipe.leftLayerId, "local-dem");

  // Reclassified geo_compute raster (origin="geo_compute") keeps L/R swipe controls
  const computeRow = view.getByTestId("gis-layer-row-compute-ndwi");
  assert.equal(computeRow.getAttribute("data-origin"), "geo_compute");
  fireEvent.click(computeRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(computeRow, "卷帘 R"));
  const ws = getMapLayerStoreSnapshot().workspaces.manual;
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "local-dem");
  assert.equal(ws.swipe.rightLayerId, "compute-ndwi");
  assert.deepEqual(swipeCalls.at(-1), {
    enabled: true,
    leftLayerId: "local-dem",
    rightLayerId: "compute-ndwi",
    positionPct: 50,
  });

  // local_vector (swipeEligible=false) must not render swipe controls
  const vecRow = view.getByTestId("gis-layer-row-local-vec");
  fireEvent.click(vecRow.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(vecRow.querySelector('button[aria-label*="卷帘"]'), null);

  // Non-GEE pinned preview with imageUrl + swipeEligible=true MUST expose L/R swipe controls
  const previewRow = view.getByTestId("gis-layer-row-preview:quicklook-1");
  fireEvent.click(previewRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(previewRow, "卷帘 L"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.swipe.leftLayerId, "preview:quicklook-1");
});

test("Slice 2: groups cleanly by sourceKind, preserves file extensions via middle-ellipsis, supports keyboard reorder, Set-as-AOI, and probe toggle", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  syncDerivedMapLayers("manual", [
    {
      id: "gee:local-long-vec",
      kind: "local_artifact",
      group: "vector",
      origin: "local",
      title: "yangtze_basin_watershed_boundary_2026_v2.geojson",
      subtitle: "local_vector",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "local-long-vec" },
    },
    {
      id: "gee:local-dem-tif",
      kind: "local_artifact",
      group: "overlay",
      origin: "local",
      title: "copernicus_dem_glo30_clipped_tile.tif",
      subtitle: "local_raster",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.85,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "local-dem-tif" },
    },
    {
      id: "gee:cloud-ndvi",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "Sentinel-2 NDVI",
      subtitle: "gee_cloud",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.8,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "cloud-ndvi" },
    },
    {
      id: "gee:compute-buf",
      kind: "gee_vector",
      group: "vector",
      origin: "geo_compute",
      title: "river_buffer_5km.shp",
      subtitle: "geo_compute",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.85,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "compute-buf" },
    },
    {
      id: "preview:s1-ql",
      kind: "preview",
      group: "overlay",
      origin: "preview",
      title: "Sentinel-1 Quicklook",
      persistence: "ephemeral",
      visible: true,
      opacity: 1,
      pinned: false,
      removable: false,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, imageUrl: "https://example.invalid/s1.png", sceneId: "s1" },
    },
  ]);

  const aoiCalls: string[] = [];
  let probeToggles = 0;
  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      probeModeActive={false}
      onToggleProbeMode={() => {
        probeToggles += 1;
      }}
      onSetLayerAsAoi={(layer) => aoiCalls.push(layer.id)}
    />,
  );

  // All canonical sections render with localized Chinese labels; geo-compute
  // and catalog rows fold into the merged GeoCompute & Catalog section.
  assert.ok(view.getByTestId("gis-layer-group-vectors_top").textContent?.includes("本地文件"));
  assert.ok(view.getByTestId("gis-layer-group-gee_cloud").textContent?.includes("GEE 云端"));
  assert.ok(view.getByTestId("gis-layer-group-geo_catalog").textContent?.includes("科学计算与目录叠加"));

  // Middle-ellipsis preserves .geojson / .tif extensions in non-shrinking tail span
  const vecTitle = view.getByTestId("gis-layer-title-local-long-vec");
  const vecSpans = vecTitle.querySelectorAll("span");
  assert.equal(vecSpans.length, 2);
  assert.ok(vecSpans[1].textContent?.endsWith(".geojson"));
  assert.ok(vecSpans[1].className.includes("shrink-0"));

  const tifTitle = view.getByTestId("gis-layer-title-local-dem-tif");
  assert.ok(tifTitle.querySelectorAll("span")[1]?.textContent?.endsWith(".tif"));

  // Opacity slider uses polished 14px circular-thumb .sp-range-slider class
  const vecRow = view.getByTestId("gis-layer-row-local-long-vec");
  fireEvent.click(vecRow.querySelector("button[aria-expanded]") as HTMLElement);
  const slider = view.getByTestId("gis-layer-opacity-local-long-vec");
  assert.ok(slider.className.includes("sp-range-slider"));

  // Keyboard ArrowDown/ArrowUp on drag handle reorders local_file layers in the unified store
  const beforeOrder = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((l) => l.id);
  const idxVecBefore = beforeOrder.indexOf("gee:local-long-vec");
  const idxTifBefore = beforeOrder.indexOf("gee:local-dem-tif");
  const dragBtn = view.getByTestId("gis-layer-drag-local-long-vec");
  fireEvent.keyDown(dragBtn, { key: idxVecBefore < idxTifBefore ? "ArrowDown" : "ArrowUp" });
  const afterOrder = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((l) => l.id);
  if (idxVecBefore < idxTifBefore) {
    assert.ok(afterOrder.indexOf("gee:local-long-vec") > afterOrder.indexOf("gee:local-dem-tif"));
  } else {
    assert.ok(afterOrder.indexOf("gee:local-long-vec") < afterOrder.indexOf("gee:local-dem-tif"));
  }

  // One-click Set as AOI action fires callback
  fireEvent.click(view.getByTestId("gis-layer-set-aoi-local-long-vec"));
  assert.deepEqual(aoiCalls, ["gee:local-long-vec"]);

  // Pixel probe toggle fires callback
  fireEvent.click(view.getByTestId("gis-layer-probe-toggle"));
  assert.equal(probeToggles, 1);
});

test("Slice 2: RasterColorbarLegendCard renders gradient, min/mid/max/unit, collapses, and switches entries", async () => {
  const { RasterColorbarLegendCard } = await import("./RasterColorbarLegendCard");
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  const view = render(
    <RasterColorbarLegendCard
      entries={[
        {
          id: "ndvi-1",
          title: "sentinel2_summer_ndvi_composite.tif",
          palette: ["#8c510a", "#f6e8c3", "#01665e"],
          min: -0.2,
          max: 0.8,
          unit: "NDVI",
        },
        {
          id: "dem-2",
          title: "copernicus_dem_elevation.tif",
          palette: ["#1e293b", "#94a3b8", "#f8fafc"],
          min: 100,
          max: 2500,
          unit: "m",
        },
      ]}
    />,
  );
  assert.ok(view.getByTestId("raster-colorbar-legend-card"));
  assert.equal(view.getByTestId("raster-colorbar-min").textContent, "-0.20");
  assert.equal(view.getByTestId("raster-colorbar-max").textContent, "0.80 NDVI");

  // Switch to second legend entry
  fireEvent.click(view.getByTestId("raster-colorbar-legend-tab-dem-2"));
  assert.equal(view.getByTestId("raster-colorbar-min").textContent, "100.0");
  assert.equal(view.getByTestId("raster-colorbar-max").textContent, "2500 m");

  // Collapse hides gradient bar
  fireEvent.click(view.getByTestId("raster-colorbar-legend-toggle"));
  assert.equal(view.queryByTestId("raster-colorbar-gradient"), null);
});

test("Asymmetric zero-anchored Crameri legends (oleron DEM, cork NDVI) pin 0 at true zeroPct in RasterColorbarLegendCard and LayerLegendStrip", async () => {
  const { RasterColorbarLegendCard, buildContinuousLegendVisual } = await import("./RasterColorbarLegendCard");
  const { CRAMERI_BASE_STOPS, getCrameriLegendGradient } = await import("@/lib/crameriColormaps");
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");

  const expectedZeroPct = (250 / (1400 - -250)) * 100; // 15.1515...%
  const expectedGradient = getCrameriLegendGradient("oleron", expectedZeroPct);
  const visual = buildContinuousLegendVisual({
    palette: [...CRAMERI_BASE_STOPS.oleron],
    min: -250,
    max: 1400,
    colormapId: "oleron",
    zeroAnchored: true,
  });
  assert.equal(visual.isZeroAnchored, true);
  assert.ok(visual.zeroPct !== null && Math.abs(visual.zeroPct - expectedZeroPct) < 1e-6);
  assert.equal(visual.gradientCss, expectedGradient);

  const view = render(
    <RasterColorbarLegendCard
      entries={[
        {
          id: "coastal-dem",
          title: "gebco_coastal_dem.tif",
          palette: [...CRAMERI_BASE_STOPS.oleron],
          min: -250,
          max: 1400,
          unit: "m",
          colormapId: "oleron",
          zeroAnchored: true,
        },
      ]}
    />,
  );
  const bar = view.getByTestId("raster-colorbar-gradient");
  assert.equal(bar.getAttribute("data-colormap"), "oleron");
  assert.equal(bar.getAttribute("data-zero-pct"), expectedZeroPct.toFixed(2));
  assert.ok(view.getByTestId("raster-colorbar-zero-marker") !== null);
  const zeroTick = view.getByTestId("raster-colorbar-zero-tick");
  assert.equal(zeroTick.textContent, "0");
  // Must NEVER display misleading arithmetic midpoint +575.0 under sea-level shoreline
  assert.equal(view.container.textContent?.includes("575.0"), false);

  // Verify GisLayerManagerPanel LayerLegendStrip also pins 0 at zeroPct for asymmetric zero-anchored local rasters
  cleanup();
  resetMapLayerStoreForTest();
  syncDerivedMapLayers("manual", [
    ...seedLayers(),
    {
      id: "gee:local-gis:/data/ndvi_signed.tif",
      kind: "local_raster",
      group: "overlay",
      origin: "local",
      title: "ndvi_signed.tif",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {
        continuous: {
          min: -0.2,
          max: 0.88,
          palette: [...CRAMERI_BASE_STOPS.cork],
          colormapId: "cork",
          zeroAnchored: true,
        },
      },
      source: { geeLayerId: "local-gis:/data/ndvi_signed.tif", bbox: BBOX },
    },
  ]);
  const panelView = render(
    <GisLayerManagerPanel workspaceId="manual" hasColorbarLegend={false} />,
  );
  const ndviRow = panelView.getByTestId("gis-layer-row-local-gis:/data/ndvi_signed.tif");
  fireEvent.click(ndviRow.querySelector("button[aria-expanded]") as HTMLElement);
  const stripBar = panelView.getByTestId("gis-layer-legend-gradient");
  const ndviZeroPct = (0.2 / (0.88 - -0.2)) * 100; // 18.5185...%
  assert.equal(stripBar.getAttribute("data-zero-pct"), ndviZeroPct.toFixed(2));
  assert.ok(panelView.getByTestId("gis-layer-legend-zero-marker") !== null);
  assert.equal(panelView.getByTestId("gis-layer-legend-zero-tick").textContent, "0");
});

test("Slice 2: VectorFeatureInspectorPopover caps attribute rows, supports Escape dismiss, and fires Set-as-AOI on polygons", async () => {
  const { VectorFeatureInspectorPopover } = await import("./VectorFeatureInspectorPopover");
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  const props: Record<string, unknown> = {};
  for (let i = 1; i <= 25; i++) {
    props[`field_${i}`] = `val_${i}`;
  }
  let closed = 0;
  let aoiSet = 0;
  const view = render(
    <VectorFeatureInspectorPopover
      feature={{
        layerId: "local-vec-1",
        layerTitle: "study_watershed_polygons.geojson",
        geometryType: "Polygon",
        properties: props,
        lon: 114.31234,
        lat: 30.59876,
        geometry: {
          type: "Polygon",
          coordinates: [[[114, 30], [115, 30], [115, 31], [114, 31], [114, 30]]],
        },
      }}
      onClose={() => {
        closed += 1;
      }}
      onSetFeatureAsAoi={() => {
        aoiSet += 1;
      }}
    />,
  );

  assert.ok(view.getByTestId("vector-feature-inspector-popover"));
  assert.ok(view.getByTestId("vector-feature-prop-field_1"));
  assert.ok(view.getByTestId("vector-feature-prop-field_20"));
  assert.equal(view.queryByTestId("vector-feature-prop-field_21"), null);
  assert.ok(view.getByTestId("vector-feature-inspector-overflow").textContent?.includes("5"));

  // Set as AOI button works on polygon feature
  fireEvent.click(view.getByTestId("vector-feature-inspector-set-aoi"));
  assert.equal(aoiSet, 1);

  // Escape key dismisses popover
  fireEvent.keyDown(window, { key: "Escape" });
  assert.equal(closed, 1);
});

test("R1 P1-1: GisLayerManagerPanel surfaces GEE dynamic restyle for eligible raster artifact layers", async () => {
  // local test helper already imported above
  pushWorkspaceCloudLayer(
    {
      id: "ndvi-restyle",
      title: "NDVI Restyleable",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      artifactId: "art-ndvi-1",
      bbox: [110, 30, 111, 31],
      visible: true,
      opacity: 0.9,
      pinned: true,
      tileUrlTemplate: "/tiles/ndvi-restyle/{z}/{x}/{y}.png",
      visMin: -0.2,
      visMax: 0.8,
      palette: ["#d73027", "#fee08b", "#1a9850"],
      unit: "NDVI",
    },
    false,
    "manual",
  );
  syncDerivedMapLayers("manual", [
    ...seedLayers(),
    {
      id: "gee:ndvi-restyle",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "NDVI Restyleable",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: -0.2, max: 0.8, palette: ["#d73027", "#fee08b", "#1a9850"], unit: "NDVI" } },
      source: { geeLayerId: "ndvi-restyle", bbox: BBOX },
    },
  ]);

  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const row = view.getByTestId("gis-layer-row-ndvi-restyle");
  fireEvent.click(row.querySelector("button[aria-expanded]") as HTMLElement);
  const toggleBtn = view.getByTestId("layer-restyle-toggle-ndvi-restyle");
  assert.ok(toggleBtn);
  fireEvent.click(toggleBtn);
  const panel = view.getByTestId("layer-restyle-panel-ndvi-restyle");
  assert.ok(panel);
  assert.ok(view.getByTestId("layer-restyle-min-ndvi-restyle"));
  assert.ok(view.getByTestId("layer-restyle-max-ndvi-restyle"));
  assert.ok(view.getByTestId("layer-restyle-apply-ndvi-restyle"));
  // Invalid min >= max surfaces localized validation error
  fireEvent.change(view.getByTestId("layer-restyle-min-ndvi-restyle"), { target: { value: "1.5" } });
  fireEvent.change(view.getByTestId("layer-restyle-max-ndvi-restyle"), { target: { value: "0.5" } });
  fireEvent.click(view.getByTestId("layer-restyle-apply-ndvi-restyle"));
  assert.ok(panel.querySelector('[role="alert"]'));
});

test("R1 P1-3 & P2-2: cross-group drop is blocked, range slider prevents dragstart, and typography/radius tokens are compliant", () => {
  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const beforeOrder = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((l) => l.id);
  const previewRow = view.getByTestId("gis-layer-row-preview:s1");
  const geeRow = view.getByTestId("gis-layer-row-ndvi");

  // Cross-group drag-drop (catalog_overlay -> cloud_raster) must be ignored
  const dt = {
    effectAllowed: "",
    dropEffect: "",
    data: {} as Record<string, string>,
    setData(k: string, v: string) {
      this.data[k] = v;
    },
    getData(k: string) {
      return this.data[k] ?? "";
    },
  };
  fireEvent.dragStart(previewRow, { dataTransfer: dt });
  fireEvent.dragOver(geeRow, { dataTransfer: dt });
  fireEvent.drop(geeRow, { dataTransfer: dt });
  const afterCrossDrop = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((l) => l.id);
  assert.deepEqual(afterCrossDrop, beforeOrder);

  // Range slider dragstart inside expanded row must be prevented so scrubbing isn't hijacked
  fireEvent.click(geeRow.querySelector("button[aria-expanded]") as HTMLElement);
  const slider = view.getByTestId("gis-layer-opacity-ndvi");
  const dragEvent = new window.Event("dragstart", { bubbles: true, cancelable: true });
  slider.dispatchEvent(dragEvent);
  assert.equal(dragEvent.defaultPrevented, true);

  // P2-2: origin badge uses text-xs (>= 12px) and persistence badge uses rounded-sp-xs
  const originBadge = view.getByTestId("gis-layer-origin-badge-ndvi");
  assert.ok(originBadge.className.includes("text-xs"));
  assert.equal(originBadge.className.includes("text-[11px]"), false);
});

test("R1 P1-5: formatPropertyValue, VectorFeatureInspectorPopover, and RasterColorbarLegendCard harden edge cases and Escape guards", async () => {
  const { formatPropertyValue, VectorFeatureInspectorPopover } = await import(
    "./VectorFeatureInspectorPopover"
  );
  const { RasterColorbarLegendCard } = await import("./RasterColorbarLegendCard");

  // Object.create(null), circular object, nested object/array never throw
  const nullProto = Object.assign(Object.create(null), { k: 1 });
  assert.equal(formatPropertyValue(nullProto), '{"k":1}');
  const circular: Record<string, unknown> = { name: "loop" };
  circular.self = circular;
  assert.equal(formatPropertyValue(circular), "[object Object]");
  assert.equal(formatPropertyValue([1, 2, 3]), "[1,2,3]");

  // VectorFeatureInspectorPopover: raw reconciler ID title falls back to localized label, Escape respects escapeDisabled & aria-modal
  let closed = 0;
  const props = Object.assign(Object.create(null), { nested: circular, ok: "yes" });
  const inspectorView = render(
    <VectorFeatureInspectorPopover
      feature={{
        layerId: "eostage-reg-lyr-vec-1",
        layerTitle: "eostage-reg-lyr-vec-1",
        geometryType: "Point",
        properties: props,
        lon: Number.NaN,
        lat: Number.NaN,
      }}
      escapeDisabled={true}
      onClose={() => {
        closed += 1;
      }}
    />,
  );
  assert.equal(
    inspectorView.getByTestId("vector-feature-inspector-popover").textContent?.includes("eostage-reg-lyr-"),
    false,
  );
  assert.equal(inspectorView.getByTestId("vector-feature-prop-nested").textContent?.includes("[object Object]"), true);
  fireEvent.keyDown(window, { key: "Escape" });
  assert.equal(closed, 0);
  inspectorView.unmount();

  // RasterColorbarLegendCard: overflow-safe midpoint and non-string palette validation
  const huge = Number.MAX_VALUE / 1.5;
  const cardView = render(
    <RasterColorbarLegendCard
      entries={[
        {
          id: "bad-palette",
          title: "Bad",
          palette: ["#000", null as unknown as string],
          min: 0,
          max: 1,
        },
        {
          id: "huge-range",
          title: "Huge Range",
          palette: ["#000000", "#ffffff"],
          min: huge,
          max: huge,
          unit: "m",
        },
      ]}
    />,
  );
  const card = cardView.getByTestId("raster-colorbar-legend-card");
  assert.equal(card.textContent?.includes("Infinity"), false);
  assert.equal(card.textContent?.includes("Bad"), false);
  assert.ok(card.textContent?.includes("Huge Range"));
});

test("F-1 & F-2: non-truncated header, 2-row readable titles, and bounded max-height above colorbar legend", () => {
  const ws = "manual";
  resetMapLayerStoreForTest();

  syncDerivedMapLayers(ws, [
    {
      id: "gee:ndvi-2026",
      title: "Sentinel-2 NDVI 均值合成 (2026-09~12)",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      reorderable: true,
      removable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: -0.2, max: 0.85, unit: "NDVI", palette: ["#8c510a", "#1b6b4a"] } },
      source: {
        geeLayerId: "ndvi-2026",
        bbox: BBOX,
      },
    },
    {
      id: "gee:dem-median",
      title: "Copernicus DEM GLO-30 (median)",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.85,
      pinned: false,
      reorderable: true,
      removable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: 0, max: 4000, unit: "m", palette: ["#1e293b", "#f8fafc"] } },
      source: {
        geeLayerId: "dem-median",
        bbox: BBOX,
      },
    },
  ]);

  const view = render(
    <GisLayerManagerPanel
      workspaceId={ws}
      hasColorbarLegend={true}
      probeModeActive={false}
      onToggleProbeMode={() => {}}
      onSetLayerAsAoi={() => {}}
      footerSummary={{ basemapLabel: "ArcGIS 卫星", labelsLabel: "影像注记" }}
      footer={<div>Basemap controls</div>}
    />,
  );

  // F-1 Header: title and count pill never truncate; probe & clear buttons stay compact nowrap
  const headerTitle = view.getByTestId("gis-layer-manager-title");
  assert.ok(headerTitle.className.includes("shrink-0"));
  assert.ok(headerTitle.className.includes("whitespace-nowrap"));
  assert.equal(headerTitle.className.includes("truncate"), false);

  const headerCount = view.getByTestId("gis-layer-manager-count");
  assert.ok(headerCount.className.includes("shrink-0"));
  assert.ok(headerCount.className.includes("whitespace-nowrap"));
  assert.equal(headerCount.textContent?.trim(), "2/2");

  const probeBtn = view.getByTestId("gis-layer-probe-toggle");
  assert.ok(probeBtn.className.includes("shrink-0"));
  assert.ok(probeBtn.className.includes("whitespace-nowrap"));

  // F-1 Layer rows: 2-row layout keeps line 1 unobstructed for full readable title,
  // while origin badge + compact action buttons sit on the secondary meta sub-row.
  const primaryRow = view.getByTestId("gis-layer-row-primary-ndvi-2026");
  const metaRow = view.getByTestId("gis-layer-row-meta-ndvi-2026");
  const titleEl = view.getByTestId("gis-layer-title-ndvi-2026");
  const badgeEl = view.getByTestId("gis-layer-origin-badge-ndvi-2026");
  const zoomBtn = view.getByTestId("gis-layer-zoom-ndvi-2026");
  const setAoiBtn = view.getByTestId("gis-layer-set-aoi-ndvi-2026");

  assert.ok(primaryRow.contains(titleEl));
  assert.equal(primaryRow.contains(badgeEl), false, "origin badge must not crush line-1 title");
  assert.equal(primaryRow.contains(zoomBtn), false, "action icons must not crush line-1 title");
  assert.ok(metaRow.contains(badgeEl));
  assert.ok(metaRow.contains(zoomBtn));
  assert.ok(metaRow.contains(setAoiBtn));

  // Non-extension GEE layer titles render as a single clean span without middle-split tail clipping,
  // and static DEM layers strip temporal reducer suffixes like (median).
  assert.equal(titleEl.querySelectorAll("span").length, 1);
  assert.equal(titleEl.textContent, "Sentinel-2 NDVI 均值合成 (2026-09~12)");
  const demTitleEl = view.getByTestId("gis-layer-title-dem-median");
  assert.equal(demTitleEl.querySelectorAll("span").length, 1);
  assert.equal(demTitleEl.textContent, "Copernicus DEM GLO-30");

  // F-2 Bounded max-height on outer positioned dock when colorbar legend is mounted, scrollable body, shrink-0 footer
  const dock = view.getByTestId("gis-layer-manager-dock");
  const root = view.getByTestId("gis-layer-manager");
  assert.ok(dock.className.includes("max-h-[min(56vh,calc(100%-13.5rem))]"));
  assert.ok(root.className.includes("min-h-0") && root.className.includes("flex-1"));
  const listBody = view.getByRole("list");
  assert.ok(listBody.className.includes("overflow-y-auto"));
  assert.ok(listBody.className.includes("overflow-x-hidden"));
  const footer = view.getByTestId("gis-basemap-tiles-section");
  assert.ok(footer.className.includes("shrink-0"));

  // Default (no colorbar legend) still enforces bounded vertical cap
  view.rerender(
    <GisLayerManagerPanel
      workspaceId={ws}
      hasColorbarLegend={false}
      footerSummary={{ basemapLabel: "ArcGIS 卫星", labelsLabel: "影像注记" }}
      footer={<div>Basemap controls</div>}
    />,
  );
  assert.ok(view.getByTestId("gis-layer-manager-dock").className.includes("max-h-[min(58vh,calc(100%-12.5rem))]"));
});

test("Visual QC R1 P1-1: colorbar tabs use crisp semantic short labels with zero ND... slicing and zero (median) on static DEM", async () => {
  const {
    RasterColorbarLegendCard,
    formatColorbarTabLabel,
    stripStaticDemReducerSuffix,
  } = await import("./RasterColorbarLegendCard");
  const { resolveGeeArtifactDisplayTitle } = await import("../../lib/geeCloudSuiteClient");
  // formatCleanSwipeLayerTitle already imported above

  // Semantic tab label derivation
  assert.equal(formatColorbarTabLabel("NDVI (2026-09~12)"), "NDVI");
  assert.equal(formatColorbarTabLabel("Sentinel-2 NDVI 均值合成 (2026-09~12)"), "NDVI");
  assert.equal(formatColorbarTabLabel("哥白尼 30m DEM (median)"), "COP30 DEM");
  assert.equal(formatColorbarTabLabel("Copernicus DEM GLO-30 (median)"), "COP30 DEM");
  assert.equal(formatColorbarTabLabel("NASADEM 30m (mean)"), "NASADEM");
  assert.equal(formatColorbarTabLabel("SRTM 30m (mosaic)"), "SRTM DEM");

  // Static DEM reducer suffix stripped across colorbar, GEE artifact title, and swipe title helpers
  assert.equal(stripStaticDemReducerSuffix("Copernicus DEM GLO-30 (median)"), "Copernicus DEM GLO-30");
  assert.equal(stripStaticDemReducerSuffix("哥白尼 30m DEM (median)"), "哥白尼 30m DEM");
  assert.equal(
    formatCleanSwipeLayerTitle("Copernicus DEM GLO-30 (median)"),
    "Copernicus DEM GLO-30",
  );
  assert.equal(
    resolveGeeArtifactDisplayTitle({
      artifact_id: "dem-1",
      title: "Copernicus DEM GLO-30 (median)",
      dataset_id: "COPERNICUS/DEM/GLO30",
      operation: "median",
      bbox: [110, 30, 111, 31],
      start_date: "2026-01-01",
      end_date: "2026-12-31",
      vis_min: 0,
      vis_max: 4000,
      palette: [],
      unit: "m",
      created_at: 0,
    }),
    "Copernicus DEM GLO-30",
  );

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  const view = render(
    <RasterColorbarLegendCard
      entries={[
        {
          id: "ndvi-a",
          title: "NDVI (2026-09~12)",
          palette: ["d73027", "fee08b", "1a9850"],
          min: -0.2,
          max: 0.85,
          unit: "NDVI",
        },
        {
          id: "dem-b",
          title: "哥白尼 30m DEM (median)",
          palette: ["006837", "ffffcc", "8c510a"],
          min: 0,
          max: 4500,
          unit: "m",
        },
      ]}
    />,
  );

  const tab1 = view.getByTestId("raster-colorbar-legend-tab-ndvi-a");
  const tab2 = view.getByTestId("raster-colorbar-legend-tab-dem-b");
  assert.equal(tab1.textContent?.trim(), "NDVI");
  assert.equal(tab1.getAttribute("title"), "NDVI (2026-09~12)");
  assert.equal(tab2.textContent?.trim(), "COP30 DEM");
  assert.equal(tab2.getAttribute("title"), "哥白尼 30m DEM");
  assert.equal(view.getByTestId("raster-colorbar-legend-card").textContent?.includes("(median)"), false);
  assert.equal(view.getByTestId("raster-colorbar-legend-card").textContent?.includes("ND..."), false);

  // Duplicate metric labels disambiguate cleanly using trailing qualifier
  view.rerender(
    <RasterColorbarLegendCard
      entries={[
        {
          id: "ndvi-2025",
          title: "NDVI (2025-06~08)",
          palette: ["#d73027", "#1a9850"],
          min: -0.2,
          max: 0.8,
          unit: "NDVI",
        },
        {
          id: "ndvi-2026",
          title: "NDVI (2026-09~12)",
          palette: ["#d73027", "#1a9850"],
          min: -0.2,
          max: 0.8,
          unit: "NDVI",
        },
      ]}
    />,
  );
  assert.equal(view.getByTestId("raster-colorbar-legend-tab-ndvi-2025").textContent?.trim(), "NDVI 2025-06~08");
  assert.equal(view.getByTestId("raster-colorbar-legend-tab-ndvi-2026").textContent?.trim(), "NDVI 2026-09~12");
});

test("Visual QC R1 P1-1: suppresses duplicate continuous colorbar inside layer manager when RasterColorbarLegendCard is active while keeping restyle editor", async () => {
  // local test helper already imported above
  pushWorkspaceCloudLayer(
    {
      id: "ndvi-dedup",
      title: "NDVI (2026-09~12)",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      artifactId: "art-ndvi-dedup",
      bbox: [110, 30, 111, 31],
      visible: true,
      opacity: 0.9,
      pinned: true,
      tileUrlTemplate: "/tiles/ndvi-dedup/{z}/{x}/{y}.png",
      visMin: -0.2,
      visMax: 0.8,
      palette: ["d73027", "fee08b", "1a9850"],
      unit: "NDVI",
    },
    false,
    "manual",
  );
  syncDerivedMapLayers("manual", [
    ...seedLayers(),
    {
      id: "gee:ndvi-dedup",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "NDVI (2026-09~12)",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: -0.2, max: 0.8, palette: ["d73027", "fee08b", "1a9850"], unit: "NDVI" } },
      source: { geeLayerId: "ndvi-dedup", bbox: BBOX },
    },
  ]);

  const view = render(<GisLayerManagerPanel workspaceId="manual" hasColorbarLegend={true} />);
  const row = view.getByTestId("gis-layer-row-ndvi-dedup");
  // Swatch color is normalized with leading # and uses semantic border token across themes
  const swatch = view.getByTestId("gis-layer-swatch-ndvi-dedup");
  assert.equal(swatch.getAttribute("data-swatch-color"), "#1a9850");
  assert.ok(swatch.className.includes("border-sp-line/70"));

  // Expand row: NO duplicate static continuous colorbar when bottom-left legend card is active
  fireEvent.click(row.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(row.querySelector('[data-testid="gis-layer-legend"]'), null);

  // Interactive restyle editor still opens on demand
  fireEvent.click(view.getByTestId("layer-restyle-toggle-ndvi-dedup"));
  assert.ok(view.getByTestId("layer-restyle-panel-ndvi-dedup"));

  // When bottom-left colorbar card is NOT active, continuous legend still renders inside expanded row
  view.rerender(<GisLayerManagerPanel workspaceId="manual" hasColorbarLegend={false} />);
  assert.ok(view.getByTestId("gis-layer-row-ndvi-dedup").querySelector('[data-testid="gis-layer-legend"]'));
});

test("Visual QC R1 P1-3: separates AOI into Study Area & Vectors group across zh-CN/en/ja and prevents right-edge zoom icon clipping", () => {
  const localeChecks = [
    { locale: "zh-CN", groupLabel: "研究区与矢量", catalogLabel: "科学计算与目录叠加" },
    { locale: "en", groupLabel: "Study Area & Vectors", catalogLabel: "GeoCompute & Catalog" },
    { locale: "ja", groupLabel: "研究範囲・ベクタ", catalogLabel: "地理計算・カタログ" },
  ] as const;

  for (const check of localeChecks) {
    cleanup();
    window.localStorage.setItem(LOCALE_STORAGE_KEY, check.locale);
    setCurrentLocale(check.locale);
    resetMapLayerStoreForTest();
    syncDerivedMapLayers("manual", seedLayers());

    const view = render(<GisLayerManagerPanel workspaceId="manual" />);
    const studyAreaGroup = view.getByTestId("gis-layer-group-aoi");
    const catalogGroup = view.getByTestId("gis-layer-group-geo_catalog");
    const aoiRow = view.getByTestId("gis-layer-row-aoi:active");
    const footprintRow = view.getByTestId("gis-layer-row-workbench:scene-footprints");

    assert.ok(studyAreaGroup.textContent?.includes(check.groupLabel));
    assert.ok(catalogGroup.textContent?.includes(check.catalogLabel));
    assert.ok(studyAreaGroup.contains(aoiRow), "AOI must sit in study_area_vector group");
    assert.equal(catalogGroup.contains(aoiRow), false, "AOI must NOT sit in catalog_overlay group");
    assert.ok(catalogGroup.contains(footprintRow), "search footprints remain in catalog_overlay group");

    // Right-edge clipping guard: meta row has pr-1.5, zoom button is shrink-0, list has overflow-x-hidden
    const aoiMeta = view.getByTestId("gis-layer-row-meta-aoi:active");
    assert.ok(aoiMeta.className.includes("pr-1.5"));
    const aoiZoom = view.getByTestId("gis-layer-zoom-aoi:active");
    assert.ok(aoiZoom.className.includes("shrink-0"));
    assert.ok(view.getByRole("list").className.includes("overflow-x-hidden"));
  }
});

test("Slice I2-A: registry raster rows expose a restrained Multiply blend toggle and vectors do not", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();

  // Registry-native local raster (bare id, no gee: shell) grouped under local_file
  registerLayer("manual", {
    id: "velocity-ramp",
    title: "los_velocity_ramp.tif",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/los_velocity_ramp.tif",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: {
      renderKind: "raster_image",
      imageUrl: "/mock-images/velocity.png",
      bounds: [116.8, 31.5, 117.6, 32.1],
    },
  });
  registerLayer("manual", {
    id: "boundary-vec",
    title: "boundary.geojson",
    sourceKind: "local_file",
    renderKind: "vector_geojson",
    localSubkind: "local_vector",
    localPath: "/data/boundary.geojson",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: {
      renderKind: "vector_geojson",
      data: { type: "FeatureCollection", features: [] },
    },
  });

  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const localGroup = view.getByTestId("gis-layer-group-vectors_top");
  assert.ok(localGroup.textContent?.includes("本地文件"));
  const rasterRow = view.getByTestId("gis-layer-row-velocity-ramp");
  assert.equal(rasterRow.getAttribute("data-source-kind"), "local_file");

  // Expand the raster row: Multiply toggle appears with text-xs (>= 12px) sizing
  fireEvent.click(rasterRow.querySelector("button[aria-expanded]") as HTMLElement);
  const blendBtn = view.getByTestId("gis-layer-blend-velocity-ramp") as HTMLButtonElement;
  assert.ok(blendBtn.textContent?.includes("正片叠底"));
  assert.ok(blendBtn.className.includes("text-xs"));
  assert.equal(blendBtn.getAttribute("aria-pressed"), "false");

  // Toggling writes the registry single source of truth and updates pressed state
  fireEvent.click(blendBtn);
  const bucket = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual");
  assert.equal(bucket.layersById["velocity-ramp"]?.style.blendMode, "multiply");
  assert.equal(view.getByTestId("gis-layer-blend-velocity-ramp").getAttribute("aria-pressed"), "true");

  // Toggling again returns to normal blending
  fireEvent.click(view.getByTestId("gis-layer-blend-velocity-ramp"));
  assert.equal(
    selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["velocity-ramp"]?.style.blendMode,
    "normal",
  );

  // Vector rows never get a raster blend toggle (checked in a fresh render so
  // expanding the vector row does not collapse the raster details section)
  cleanup();
  const vectorView = render(<GisLayerManagerPanel workspaceId="manual" />);
  const vectorRow = vectorView.getByTestId("gis-layer-row-boundary-vec");
  fireEvent.click(vectorRow.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(vectorView.queryByTestId("gis-layer-blend-boundary-vec"), null);
});

test("Slice I2-A R1 P0-2: registry-only workspace gets full CRUD, merged counts, export menu and safe PMTiles guard", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();

  // Workspace contains ONLY native MapLayerRegistry rows: an InSAR deck layer
  // and two local files (raster + vector) — no unified-store counterparts.
  registerLayer("manual", {
    id: "insar-los",
    title: "los_velocity.h5",
    subtitle: "MintPy LOS (mm/yr)",
    sourceKind: "insar_deck",
    renderKind: "deck_layer",
    insarProjectId: "p1",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: {
      renderKind: "deck_layer",
      deckLayerId: "d1",
      deckLayerType: "BitmapLayer",
      deckProps: {},
    },
  });
  registerLayer("manual", {
    id: "boundary-vec",
    title: "boundary.geojson",
    sourceKind: "local_file",
    renderKind: "vector_geojson",
    localSubkind: "local_vector",
    localPath: "/data/boundary.geojson",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: {
      renderKind: "vector_geojson",
      data: {
        type: "FeatureCollection",
        features: [
          {
            type: "Feature",
            properties: { name: "boundary" },
            geometry: {
              type: "LineString",
              coordinates: [
                [116.9, 31.6],
                [117.5, 32.0],
              ],
            },
          },
        ],
      },
    },
  });
  registerLayer("manual", {
    id: "dem-raster",
    title: "hefei_dem.tif",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/hefei_dem.tif",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: { renderKind: "raster_image", imageUrl: "/dem.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });

  const pmTilesCalls: string[] = [];
  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      onClearLocalPmTiles={() => pmTilesCalls.push("cleared")}
      onExportVectorLayer={async () => ({ ok: true, path: "/tmp/x.geojson" })}
    />,
  );

  // Count covers the merged full stack (native registry rows included)
  assert.equal(view.getByTestId("gis-layer-manager-count").textContent?.trim(), "3/3");

  const insarRow = view.getByTestId("gis-layer-row-insar-los");
  assert.equal(insarRow.getAttribute("data-source-kind"), "insar_deck");

  // Visibility toggle mutates the registry
  fireEvent.click(rowButton(insarRow, "los_velocity.h5"));
  assert.equal(
    selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["insar-los"]?.visible,
    false,
  );

  // Opacity slider mutates the registry
  fireEvent.click(insarRow.querySelector("button[aria-expanded]") as HTMLElement);
  const slider = view.getByTestId("gis-layer-opacity-insar-los") as HTMLInputElement;
  fireEvent.change(slider, { target: { value: "40" } });
  assert.equal(
    selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["insar-los"]?.opacity,
    0.4,
  );

  // Pin mutates the registry
  fireEvent.click(rowButton(insarRow, "固定"));
  assert.equal(
    selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["insar-los"]?.pinned,
    true,
  );

  // Keyboard reorder within the local_file section mutates registry z-order
  const beforeOrder = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((l) => l.id);
  const vecIdx = beforeOrder.indexOf("boundary-vec");
  const demIdx = beforeOrder.indexOf("dem-raster");
  const demHandle = view.getByTestId("gis-layer-drag-dem-raster");
  fireEvent.keyDown(demHandle, { key: vecIdx < demIdx ? "ArrowUp" : "ArrowDown" });
  const afterOrder = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((l) => l.id);
  if (vecIdx < demIdx) {
    assert.ok(afterOrder.indexOf("dem-raster") < afterOrder.indexOf("boundary-vec"));
  } else {
    assert.ok(afterOrder.indexOf("dem-raster") > afterOrder.indexOf("boundary-vec"));
  }

  // Removing the InSAR deck layer removes it from the registry and NEVER
  // triggers the local PMTiles teardown
  fireEvent.click(rowButton(insarRow, "移除"));
  assert.equal(
    selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").layersById["insar-los"],
    undefined,
  );
  assert.deepEqual(pmTilesCalls, []);

  // Vector export menu opens for the native local vector row
  const vecRow = view.getByTestId("gis-layer-row-boundary-vec");
  fireEvent.click(vecRow.querySelector("button[aria-expanded]") as HTMLElement);
  const exportTrigger = view.getByTestId("gis-layer-export-trigger-boundary-vec");
  fireEvent.click(exportTrigger);
  assert.ok(view.getByTestId("gis-layer-export-menu-boundary-vec"));
});

test("Slice I2-A R1 P1-2: native local_file keeps honest identity labels; bare insar_deck keeps canonical group", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();

  registerLayer("manual", {
    id: "local-dem",
    title: "hefei_dem.tif",
    subtitle: "dem_elevation",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/hefei_dem.tif",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: { renderKind: "raster_image", imageUrl: "/dem.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });
  registerLayer("manual", {
    id: "los-1",
    title: "velocity.h5",
    subtitle: "MintPy LOS (mm/yr)",
    sourceKind: "insar_deck",
    renderKind: "raster_image",
    insarProjectId: "p1",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: { renderKind: "raster_image", imageUrl: "/los.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });

  const view = render(<GisLayerManagerPanel workspaceId="manual" />);

  // Local raster with an unknown snake_case subtitle falls back to the honest
  // local kind label — never "GEE 栅格"
  const localRow = view.getByTestId("gis-layer-row-local-dem");
  fireEvent.click(localRow.querySelector("button[aria-expanded]") as HTMLElement);
  const subtitleEl = view.getByTestId("gis-layer-subtitle-local-dem");
  assert.equal(subtitleEl.textContent?.trim(), "本地栅格");
  assert.equal(subtitleEl.textContent?.includes("GEE"), false);

  // Bare-id InSAR deck row keeps its canonical group + InSAR origin badge
  const insarRow = view.getByTestId("gis-layer-row-los-1");
  assert.equal(insarRow.getAttribute("data-source-kind"), "insar_deck");
  assert.ok(view.getByTestId("gis-layer-group-rasters").contains(insarRow));
  const badge = view.getByTestId("gis-layer-origin-badge-los-1");
  assert.equal(badge.textContent?.trim(), "InSAR 成果");
});

test("Slice I2-A R2 P1-1: native-row HTML5 drag-and-drop and mixed Store/Registry reordering work cleanly while incompatible boundaries stay disabled", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();

  // Register two native Registry rows in local_file
  registerLayer("manual", {
    id: "native-a",
    title: "alpha.tif",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/alpha.tif",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: { renderKind: "raster_image", imageUrl: "/alpha.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });
  registerLayer("manual", {
    id: "native-b",
    title: "beta.tif",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/beta.tif",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: { renderKind: "raster_image", imageUrl: "/beta.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });

  // 1. Pure native HTML5 drag-and-drop (dragStart -> dragOver -> drop)
  const makeDt = () => ({
    effectAllowed: "",
    dropEffect: "",
    data: {} as Record<string, string>,
    setData(k: string, v: string) {
      this.data[k] = v;
    },
    getData(k: string) {
      return this.data[k] ?? "";
    },
  });

  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const initialOrder = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id);
  assert.deepEqual(initialOrder, ["native-b", "native-a"]);

  const rowA = view.getByTestId("gis-layer-row-native-a");
  const rowB = view.getByTestId("gis-layer-row-native-b");
  const dt = makeDt();
  fireEvent.dragStart(rowA, { dataTransfer: dt });
  fireEvent.dragOver(rowB, { dataTransfer: dt });
  fireEvent.drop(rowB, { dataTransfer: dt });

  const afterDragOrder = selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id);
  assert.deepEqual(afterDragOrder, ["native-a", "native-b"]);

  // 2. Mixed Registry-backed gee: row + native Registry row in local_file reorder cleanly via up/down buttons
  cleanup();
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();
  pushWorkspaceCloudLayer(
    {
      id: "cloud-local-1",
      title: "cloud_local.tif",
      datasetId: "local_raster",
      operation: "local_raster",
      sourceKind: "local_raster",
      bbox: [116.8, 31.5, 117.6, 32.1],
      tileUrlTemplate: "/tiles/cl1/{z}/{x}/{y}.png",
      visMin: 0,
      visMax: 1,
      palette: ["#000000", "#ffffff"],
      unit: "",
    },
    false,
    "manual",
  );
  registerLayer("manual", {
    id: "native-local-2",
    title: "native_local.tif",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/nl2.tif",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: { renderKind: "raster_image", imageUrl: "/nl2.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });
  syncDerivedMapLayers("manual", [
    {
      id: "gee:cloud-local-1",
      kind: "local_artifact",
      group: "overlay",
      origin: "local",
      title: "cloud_local.tif",
      subtitle: "local_raster",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "cloud-local-1" },
    },
    // Store-only local PMTiles row (incompatible with Registry storage boundary)
    {
      id: "local:pmtiles",
      kind: "local_artifact",
      group: "vector",
      origin: "local",
      title: "local_tiles.pmtiles",
      subtitle: "local_vector",
      persistence: "ephemeral",
      visible: true,
      opacity: 1,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX },
    },
  ]);

  const mixedView = render(<GisLayerManagerPanel workspaceId="manual" />);
  // Registry order starts ["native-local-2", "cloud-local-1"] -> gee:cloud-local-1 is below native-local-2
  const mixedRow = mixedView.getByTestId("gis-layer-row-cloud-local-1");
  fireEvent.click(mixedRow.querySelector("button[aria-expanded]") as HTMLElement);
  const upBtn = mixedView.getByTestId("gis-layer-up-cloud-local-1") as HTMLButtonElement;
  assert.equal(upBtn.disabled, false, "Registry-backed gee: row can move up across native Registry sibling");
  fireEvent.click(upBtn);
  assert.deepEqual(
    selectRegistryOrderedLayers(getMapLayerRegistrySnapshot(), "manual").map((r) => r.id),
    ["cloud-local-1", "native-local-2"],
  );

  // Store-only local:pmtiles cannot cross into Registry-backed rows: its move-up button is disabled
  const pmtilesRow = mixedView.getByTestId("gis-layer-row-local:pmtiles");
  fireEvent.click(pmtilesRow.querySelector("button[aria-expanded]") as HTMLElement);
  const pmtilesUp = mixedView.getByTestId("gis-layer-up-local:pmtiles") as HTMLButtonElement;
  assert.equal(pmtilesUp.disabled, true, "store-only row cannot move across incompatible Registry boundary");
});

test("Slice I2-A R2 P1-2: gee:-mirrored insar_deck raster is enriched from authoritative Registry record and stays in insar_deck", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();

  registerLayer("manual", {
    id: "los-mirrored",
    title: "MintPy LOS Velocity",
    subtitle: "Ascending Track 40 (mm/yr)",
    sourceKind: "insar_deck",
    renderKind: "raster_image",
    insarProjectId: "p1",
    bbox: [116.8, 31.5, 117.6, 32.1],
    renderSpec: { renderKind: "raster_image", imageUrl: "/los.png", bounds: [116.8, 31.5, 117.6, 32.1] },
  });
  // Even if derived store input carries stale gee defaults, panel enriches from Registry
  syncDerivedMapLayers("manual", [
    {
      id: "gee:los-mirrored",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "MintPy LOS Velocity",
      subtitle: "gee_cloud",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, geeLayerId: "los-mirrored" },
    },
  ]);

  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const insarGroup = view.getByTestId("gis-layer-group-rasters");
  const row = view.getByTestId("gis-layer-row-los-mirrored");
  assert.ok(insarGroup.contains(row), "mirrored insar_deck raster must stay in insar_deck group");
  assert.equal(view.queryByTestId("gis-layer-group-gee_cloud"), null, "must not leak into gee_cloud");
  assert.equal(view.getByTestId("gis-layer-origin-badge-los-mirrored").textContent?.trim(), "InSAR 成果");
  fireEvent.click(row.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(
    view.getByTestId("gis-layer-subtitle-los-mirrored").textContent?.trim(),
    "Ascending Track 40 (mm/yr)",
  );
});

test("GisLayerManagerPanel anchors at top-left via FloatingMapCard, supports dragging, and collapses to compact pill", () => {
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();
  syncDerivedMapLayers("manual", [
    {
      id: "aoi:active",
      kind: "aoi",
      group: "vector",
      origin: "aoi",
      title: "Active AOI",
      persistence: "persistent",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX },
    },
  ]);

  const view = render(
    <GisLayerManagerPanel workspaceId="manual" floatingClassName="sp-popover-blur-in" />,
  );
  const dock = view.getByTestId("gis-layer-manager-dock");
  const surface = view.getByTestId("gis-layer-manager");
  assert.equal(dock.getAttribute("data-floating-anchor"), "top-left");
  assert.ok(dock.querySelector("[data-floating-drag-handle='true']"), "must expose drag handle");
  // Entrance animation lives on inner surfaceRef, never on outer transform wrapperRef
  assert.ok(!dock.className.includes("sp-popover-blur-in"), "wrapperRef must not carry sp-popover-blur-in");
  assert.ok(surface.className.includes("sp-popover-blur-in"), "surfaceRef must receive sp-popover-blur-in");
  assert.ok(!dock.className.includes("transition-transform"), "wrapperRef must not carry transition-transform");
  assert.ok(dock.className.includes("sp-floating-card-dock"), "wrapperRef must carry sp-floating-card-dock");
  // Container-relative width (no 100vw)
  assert.ok(dock.className.includes("w-[min(348px,calc(100%-4.5rem))]"));
  assert.ok(!surface.className.includes("100vw"));

  // Collapse to compact capsule showing title + count + expand button
  fireEvent.click(view.getByTestId("gis-layer-manager-collapse-btn"));
  assert.equal(dock.getAttribute("data-floating-collapsed"), "true");
  assert.ok(view.getByTestId("gis-layer-manager").className.includes("rounded-full"));
  assert.equal(view.getByTestId("gis-layer-manager-count").textContent?.trim(), "1/1");
  assert.equal(view.queryByTestId("gis-layer-group-aoi"), null);

  // Expand back to full grouped list
  fireEvent.click(view.getByTestId("gis-layer-manager-collapse-btn"));
  assert.equal(dock.getAttribute("data-floating-collapsed"), "false");
  assert.ok(view.queryByTestId("gis-layer-group-aoi") !== null);
});

test("non-GEE DEM overlay and registry-native geo_compute raster expose working L/R Swipe controls without geeLayerId", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();

  syncDerivedMapLayers("manual", [
    {
      id: "geodata:active",
      kind: "dem_geodata",
      group: "overlay",
      origin: "geodata",
      title: "COP30 DEM Overlay",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.88,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX, imageUrl: "data:image/png;base64,DEM==" },
    },
    {
      id: "preview:no-media",
      kind: "preview",
      group: "overlay",
      origin: "preview",
      title: "Media-less Preview",
      persistence: "ephemeral",
      visible: true,
      opacity: 1,
      pinned: false,
      removable: false,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox: BBOX },
    },
  ]);

  registerLayer("manual", {
    id: "geo-compute:slope",
    title: "Slope Raster",
    sourceKind: "geo_compute",
    renderKind: "raster_image",
    bbox: [110, 30, 111, 31],
    renderSpec: {
      renderKind: "raster_image",
      imageUrl: "data:image/png;base64,SLOPE==",
      bounds: [110, 30, 111, 31],
    },
  });

  const view = render(<GisLayerManagerPanel workspaceId="manual" swipeSupported />);

  // DEM overlay exposes L/R swipe controls
  const demRow = view.getByTestId("gis-layer-row-geodata:active");
  fireEvent.click(demRow.querySelector("button[aria-expanded]") as HTMLElement);
  const demLeftBtn = demRow.querySelector('button[aria-label*="卷帘 L"]') as HTMLButtonElement | null;
  assert.ok(demLeftBtn !== null, "DEM overlay must expose Swipe L control");
  fireEvent.click(demLeftBtn);
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.swipe.leftLayerId, "geodata:active");

  // Media-less preview without imageUrl/tileUrlTemplate/geeLayerId must NOT show swipe controls
  const emptyPreviewRow = view.getByTestId("gis-layer-row-preview:no-media");
  fireEvent.click(emptyPreviewRow.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(emptyPreviewRow.querySelector('button[aria-label*="卷帘"]'), null);

  // Registry-native geo_compute raster exposes L/R swipe controls and writes to Registry swipe state
  const slopeRow = view.getByTestId("gis-layer-row-geo-compute:slope");
  fireEvent.click(slopeRow.querySelector("button[aria-expanded]") as HTMLElement);
  const slopeRightBtn = slopeRow.querySelector('button[aria-label*="卷帘 R"]') as HTMLButtonElement | null;
  assert.ok(slopeRightBtn !== null, "registry-native geo_compute raster must expose Swipe R control");
  fireEvent.click(slopeRightBtn);
  assert.equal(
    selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").swipe.rightLayerId,
    "geo-compute:slope",
  );
});

test("two registry-native swipe slots retain selection badges, summary, and swipe bar with clear control after moving the swipe slider", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();

  registerLayer("manual", {
    id: "geo-compute:slope",
    title: "Slope Raster",
    sourceKind: "geo_compute",
    renderKind: "raster_image",
    bbox: [110, 30, 111, 31],
    renderSpec: {
      renderKind: "raster_image",
      imageUrl: "data:image/png;base64,SLOPE==",
      bounds: [110, 30, 111, 31],
    },
  });
  registerLayer("manual", {
    id: "local-raster:aspect",
    title: "Aspect Raster",
    sourceKind: "local_file",
    renderKind: "raster_image",
    localSubkind: "local_raster",
    localPath: "/data/aspect.tif",
    bbox: [110, 30, 111, 31],
    renderSpec: {
      renderKind: "raster_image",
      imageUrl: "data:image/png;base64,ASPECT==",
      bounds: [110, 30, 111, 31],
    },
  });

  const view = render(<GisLayerManagerPanel workspaceId="manual" swipeSupported />);

  // Assign L to slope and R to aspect (both registry-native, zero store rows)
  const slopeRow = view.getByTestId("gis-layer-row-geo-compute:slope");
  fireEvent.click(slopeRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(slopeRow, "卷帘 L"));

  const aspectRow = view.getByTestId("gis-layer-row-local-raster:aspect");
  fireEvent.click(aspectRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(aspectRow, "卷帘 R"));

  const swipeBarBefore = view.getByTestId("gis-layer-swipe-bar");
  assert.ok(swipeBarBefore.textContent?.includes("Slope Raster"));
  assert.ok(swipeBarBefore.textContent?.includes("Aspect Raster"));

  // Move the swipe slider (invokes setSwipePosition -> resolveSwipeMergeBaseline)
  const swipeSlider = swipeBarBefore.querySelector('input[type="range"]') as HTMLInputElement;
  assert.ok(swipeSlider !== null, "swipe bar must render position slider");
  fireEvent.change(swipeSlider, { target: { value: "68" } });

  // Canonical bare IDs are preserved in both unified store and registry
  const wsAfter = getMapLayerStoreSnapshot().workspaces.manual;
  assert.equal(wsAfter.swipe.leftLayerId, "geo-compute:slope");
  assert.equal(wsAfter.swipe.rightLayerId, "local-raster:aspect");
  assert.equal(Math.round(wsAfter.swipe.splitRatio * 100), 68);
  const regSwipeAfter = selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").swipe;
  assert.equal(regSwipeAfter.leftLayerId, "geo-compute:slope");
  assert.equal(regSwipeAfter.rightLayerId, "local-raster:aspect");
  assert.equal(Math.round(regSwipeAfter.splitRatio * 100), 68);

  // Swipe bar, summary, updated percentage, and clear button remain intact
  const swipeBarAfter = view.getByTestId("gis-layer-swipe-bar");
  assert.ok(swipeBarAfter.textContent?.includes("Slope Raster"));
  assert.ok(swipeBarAfter.textContent?.includes("Aspect Raster"));
  assert.ok(swipeBarAfter.textContent?.includes("68%"));
  const clearBtn = swipeBarAfter.querySelector("button") as HTMLButtonElement | null;
  assert.ok(clearBtn !== null, "swipe clear button must remain visible");

  // Selection badges stay active on both registry-native rows
  assert.equal(rowButton(view.getByTestId("gis-layer-row-local-raster:aspect"), "卷帘 R").getAttribute("aria-pressed"), "true");
  fireEvent.click(view.getByTestId("gis-layer-row-geo-compute:slope").querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(rowButton(view.getByTestId("gis-layer-row-geo-compute:slope"), "卷帘 L").getAttribute("aria-pressed"), "true");

  // Even if workspace.swipe carries prefixed gee:<registry-id> slots (e.g. from setWorkspaceCloudSwipeState),
  // panel normalization still resolves the registry-native rows and keeps the swipe bar + badges intact.
  React.act(() => {
    setWorkspaceCloudSwipeState(
      { enabled: true, leftLayerId: "geo-compute:slope", rightLayerId: "local-raster:aspect", positionPct: 34 },
      "manual",
    );
  });
  const swipeBarPrefixed = view.getByTestId("gis-layer-swipe-bar");
  assert.ok(swipeBarPrefixed.textContent?.includes("Slope Raster"));
  assert.ok(swipeBarPrefixed.textContent?.includes("Aspect Raster"));
  assert.ok(swipeBarPrefixed.textContent?.includes("34%"));
  assert.equal(rowButton(view.getByTestId("gis-layer-row-geo-compute:slope"), "卷帘 L").getAttribute("aria-pressed"), "true");

  // Clear control cleanly resets swipe state
  fireEvent.click(swipeBarPrefixed.querySelector("button") as HTMLButtonElement);
  assert.equal(view.queryByTestId("gis-layer-swipe-bar"), null);
  assert.equal(selectWorkspaceBucket(getMapLayerRegistrySnapshot(), "manual").swipe.enabled, false);
});
