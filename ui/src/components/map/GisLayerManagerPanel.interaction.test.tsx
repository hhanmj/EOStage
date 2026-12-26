import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { beforeEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import {
  getMapLayerStoreSnapshot,
  registerExternalMapLayer,
  resetMapLayerStoreForTest,
  selectOrderedLayers,
  setWorkspaceCloudSwipeState,
  syncDerivedMapLayers,
  type DerivedMapLayerInput,
} from "../../lib/mapLayerStore";
import { GisLayerManagerPanel } from "./GisLayerManagerPanel";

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
      title: "工作台检索足迹",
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
  assert.ok(view.getByTestId("gis-layer-group-overlay"));
  assert.ok(view.getByTestId("gis-layer-group-vector"));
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
  assert.ok(view.getByTestId("gis-layer-row-gee:ndvi"));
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
  fireEvent.click(rowButton(view.getByTestId("gis-layer-row-gee:ndvi"), "NDVI"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["gee:ndvi"]?.visible, false);
  assert.deepEqual(geeCalls, [["ndvi", false]]);

  fireEvent.click(rowButton(view.getByTestId("gis-layer-row-agent:s1"), "Synced Agent Layer"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["agent:s1"]?.visible, false);
  assert.deepEqual(agentCalls, [["s1"]]);
});

test("live opacity slider writes the unified store", () => {
  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const row = view.getByTestId("gis-layer-row-gee:ndvi");
  fireEvent.click(row.querySelector("button[aria-expanded]") as HTMLElement);
  const slider = row.querySelector('input[type="range"]') as HTMLInputElement;
  fireEvent.change(slider, { target: { value: "45" } });
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["gee:ndvi"]?.opacity, 0.45);
});

test("up/down reorder buttons change store z-order", () => {
  const view = render(<GisLayerManagerPanel workspaceId="manual" />);
  const previewRow = view.getByTestId("gis-layer-row-preview:s1");
  fireEvent.click(previewRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(previewRow, "上移"));
  const order = selectOrderedLayers(getMapLayerStoreSnapshot(), "manual").map((layer) => layer.id);
  assert.ok(order.indexOf("preview:s1") < order.indexOf("gee:ndvi2"));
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
  const geeRow = view.getByTestId("gis-layer-row-gee:ndvi");
  fireEvent.click(rowButton(geeRow, "固定"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["gee:ndvi"]?.pinned, true);

  fireEvent.click(
    view.getByTestId("gis-layer-manager").querySelector('button[aria-label*="清空"]') as HTMLElement,
  );
  // The sweep removes the unpinned gee:ndvi2 but the pinned gee:ndvi survives
  assert.deepEqual(geeClearCalls, [[]]);
  assert.ok(getMapLayerStoreSnapshot().workspaces.manual.layersById["gee:ndvi"], "pinned GEE must survive");
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["gee:ndvi2"], undefined);
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["preview:s1"], undefined);
  // Only the unpinned preview ID is removed; pinned previews would survive
  assert.deepEqual(previewRemoveCalls, [["s1"]]);

  // Unpinned GEE is removed by the next sweep and fires the GEE clear callback
  fireEvent.click(rowButton(view.getByTestId("gis-layer-row-gee:ndvi"), "取消固定"));
  fireEvent.click(
    view.getByTestId("gis-layer-manager").querySelector('button[aria-label*="清空"]') as HTMLElement,
  );
  assert.deepEqual(geeClearCalls, [[], []]);
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["gee:ndvi"], undefined);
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
  const geeRow = view.getByTestId("gis-layer-row-gee:ndvi");
  fireEvent.click(geeRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(geeRow, "卷帘 L"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.swipe.leftLayerId, "gee:ndvi");
  assert.deepEqual(swipeCalls, [[{ enabled: false, leftLayerId: "ndvi", rightLayerId: null, positionPct: 50 }]]);

  const previewRow = view.getByTestId("gis-layer-row-gee:ndvi2");
  fireEvent.click(previewRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(previewRow, "卷帘 R"));
  const ws = getMapLayerStoreSnapshot().workspaces.manual;
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "gee:ndvi");
  assert.equal(ws.swipe.rightLayerId, "gee:ndvi2");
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
  assert.equal(row.getAttribute("data-origin"), "external");
  syncDerivedMapLayers("manual", seedLayers());
  assert.ok(getMapLayerStoreSnapshot().workspaces.manual.layersById["insar:los-velocity"]);
});

test("remove button drops the store record and fires the GEE callback", () => {
  const geeRemoveCalls: any[][] = [];
  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onRemoveGeeLayer={(geeLayerId) => geeRemoveCalls.push([geeLayerId])} />,
  );
  const geeRow = view.getByTestId("gis-layer-row-gee:ndvi");
  fireEvent.click(geeRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(geeRow, "移除"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.layersById["gee:ndvi"], undefined);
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
  // Simulate auto-hydration writing cloud.swipe with bare cloud layer ids.
  setWorkspaceCloudSwipeState(
    { enabled: true, leftLayerId: "ndvi", rightLayerId: "ndvi2", positionPct: 45 },
    "manual",
  );
  const ws = getMapLayerStoreSnapshot().workspaces.manual;
  assert.equal(ws.cloud.swipe.enabled, true);
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "gee:ndvi");
  assert.equal(ws.swipe.rightLayerId, "gee:ndvi2");

  const view = render(<GisLayerManagerPanel workspaceId="manual" swipeSupported />);
  // The panel expands one row at a time; verify each slot after expanding its own row.
  const leftRow = view.getByTestId("gis-layer-row-gee:ndvi");
  fireEvent.click(leftRow.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(rowButton(leftRow, "卷帘 L").getAttribute("aria-pressed"), "true");
  const rightRow = view.getByTestId("gis-layer-row-gee:ndvi2");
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
    const vecRow = view.getByTestId("gis-layer-row-gee:local-vec");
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
  const localRow = view.getByTestId("gis-layer-row-gee:local-dem");
  assert.equal(localRow.getAttribute("data-origin"), "local");
  fireEvent.click(localRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(localRow, "卷帘 L"));
  assert.equal(getMapLayerStoreSnapshot().workspaces.manual.swipe.leftLayerId, "gee:local-dem");

  // Reclassified geo_compute raster (origin="geo_compute") keeps L/R swipe controls
  const computeRow = view.getByTestId("gis-layer-row-gee:compute-ndwi");
  assert.equal(computeRow.getAttribute("data-origin"), "geo_compute");
  fireEvent.click(computeRow.querySelector("button[aria-expanded]") as HTMLElement);
  fireEvent.click(rowButton(computeRow, "卷帘 R"));
  const ws = getMapLayerStoreSnapshot().workspaces.manual;
  assert.equal(ws.swipe.enabled, true);
  assert.equal(ws.swipe.leftLayerId, "gee:local-dem");
  assert.equal(ws.swipe.rightLayerId, "gee:compute-ndwi");
  assert.deepEqual(swipeCalls.at(-1), {
    enabled: true,
    leftLayerId: "local-dem",
    rightLayerId: "compute-ndwi",
    positionPct: 50,
  });

  // local_vector (swipeEligible=false) and unbacked preview (no geeLayerId) must not render dead swipe controls
  const vecRow = view.getByTestId("gis-layer-row-gee:local-vec");
  fireEvent.click(vecRow.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(vecRow.querySelector('button[aria-label*="卷帘"]'), null);

  const previewRow = view.getByTestId("gis-layer-row-preview:quicklook-1");
  fireEvent.click(previewRow.querySelector("button[aria-expanded]") as HTMLElement);
  assert.equal(previewRow.querySelector('button[aria-label*="卷帘"]'), null);
});
