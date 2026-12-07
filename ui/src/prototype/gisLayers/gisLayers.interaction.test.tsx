import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { afterEach, beforeEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { GisLayerPrototypePanel } from "./GisLayerPrototypePanel";
import {
  buildPrototypeLayers,
  initialPrototypeLayerState,
  normalizePrototypeVariant,
  prototypeLayerReducer,
  prototypeSwipePatch,
} from "./model";
import {
  getGeeLayerStoreSnapshot,
  pushGeeMapLayer,
  resetGeeLayerStoreForTest,
} from "../../lib/geeCloudSuiteClient";
import type { SceneRow } from "../../lib/bridge";
import type { MapLayerKey, SyncedAgentMapLayer } from "../../components/WorkbenchMap";

const bbox = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" as const };
const scene: SceneRow = {
  scene_id: "s1",
  platform: "Sentinel-1A",
  product_type: "SLC",
  beam_mode: "IW",
  polarization: "VV",
  acquisition_datetime: "2024-04-08T10:01:32Z",
  absolute_orbit: null,
  relative_orbit: 69,
  path: 69,
  frame: 450,
  orbit_direction: "ascending",
  has_url: false,
  footprint_bbox: bbox,
};
const agent: SyncedAgentMapLayer = {
  id: "a1",
  sessionId: "a1",
  sessionTitle: "Agent fixture",
  batchId: null,
  resourceId: null,
  sourceLabel: "fixture",
  aoiBbox: bbox,
  aoiGeometry: null,
  aoiLabel: "AOI",
  scenes: [scene],
  visible: true,
  syncedAtMs: 0,
};

beforeEach(() => resetGeeLayerStoreForTest());
afterEach(() => cleanup());

test("builds grouped provenance layers with persistence and continuous legends", () => {
  pushGeeMapLayer(
    {
      id: "g1",
      title: "GEE NDVI",
      datasetId: "COPERNICUS/S2_SR",
      operation: "ndvi",
      bbox: [110, 30, 111, 31],
      previewDataUrl: "data:image/png;base64,AA==",
      visMin: -0.2,
      visMax: 0.8,
      palette: ["#000", "#fff"],
      unit: "NDVI",
    },
    false,
  );
  const layers = buildPrototypeLayers({
    scenes: [scene],
    aoiBbox: bbox,
    aoiLabel: "Wuhan",
    agentLayers: [agent],
    geeLayers: getGeeLayerStoreSnapshot().layers,
  });
  assert.deepEqual(
    layers.map((layer) => layer.origin),
    ["aoi", "gee", "agent", "workbench"],
  );
  assert.equal(layers[0].persistence, "system");
  assert.equal(layers[0].removable, false);
  assert.equal(layers[1].group, "overlay");
  assert.equal(layers[1].persistence, "ephemeral");
  assert.equal(layers[1].swipeEligible, true);
  assert.equal(layers[1].continuousLegend?.unit, "NDVI");
  assert.equal(layers[2].persistence, "persistent");
  assert.equal(normalizePrototypeVariant("drawer"), "dock");
  assert.equal(normalizePrototypeVariant("compact"), "popover");
});

test("reducer handles pin clear-protection, drag reorder, clear-ephemeral and system guards", () => {
  pushGeeMapLayer(
    {
      id: "g1",
      title: "GEE A",
      datasetId: "COPERNICUS/S2_SR",
      operation: "ndvi",
      bbox: [110, 30, 111, 31],
      previewDataUrl: "data:image/png;base64,AA==",
      visMin: 0,
      visMax: 1,
      palette: ["#000", "#fff"],
    },
    false,
  );
  let state = prototypeLayerReducer(initialPrototypeLayerState, {
    type: "hydrate",
    layers: buildPrototypeLayers({
      scenes: [scene],
      aoiBbox: bbox,
      aoiLabel: "Wuhan",
      agentLayers: [agent],
      geeLayers: getGeeLayerStoreSnapshot().layers,
    }),
  });
  // Add mock ephemeral layers
  state = prototypeLayerReducer(state, { type: "add-mock" });
  const beforePinOrder = state.layers.map((l) => l.id);

  // Pinning mock:ndvi must NOT reorder the list
  state = prototypeLayerReducer(state, { type: "pin", id: "mock:ndvi", pinned: true });
  assert.deepEqual(
    state.layers.map((l) => l.id),
    beforePinOrder,
  );
  assert.equal(state.layers.find((l) => l.id === "mock:ndvi")?.pinned, true);

  // Drag reorder between reorderable layers
  state = prototypeLayerReducer(state, {
    type: "reorder",
    fromId: "mock:swipe-before",
    toId: "mock:ndvi",
  });
  const ndviIdx = state.layers.findIndex((l) => l.id === "mock:ndvi");
  const beforeIdx = state.layers.findIndex((l) => l.id === "mock:swipe-before");
  assert.ok(beforeIdx < ndviIdx);

  // Clear ephemeral removes unpinned ephemeral layers, preserves system/persistent/pinned
  state = prototypeLayerReducer(state, { type: "clear-ephemeral" });
  const remainingIds = state.layers.map((l) => l.id);
  assert.ok(remainingIds.includes("aoi"));
  assert.ok(remainingIds.includes("workbench-footprints"));
  assert.ok(remainingIds.includes("agent:a1"));
  assert.ok(remainingIds.includes("mock:ndvi"));
  assert.ok(!remainingIds.includes("mock:swipe-before"));
  assert.ok(!remainingIds.includes("gee:g1"));

  // System layers cannot be removed
  state = prototypeLayerReducer(state, { type: "remove", id: "aoi" });
  assert.ok(state.layers.some((l) => l.id === "aoi"));
});

test("swipe enforces distinct L/R slots, clamps position, and clears cleanly", () => {
  let state = prototypeLayerReducer(initialPrototypeLayerState, { type: "add-mock" });
  state = prototypeLayerReducer(state, { type: "swipe-left", id: "mock:ndvi" });
  state = prototypeLayerReducer(state, { type: "swipe-right", id: "mock:swipe-before" });
  state = prototypeLayerReducer(state, { type: "swipe-position", position: 150 });
  assert.equal(state.swipeEnabled, true);
  assert.equal(state.swipePosition, 98);
  // Assigning right to the same layer as left clears left and disables swipe
  state = prototypeLayerReducer(state, { type: "swipe-right", id: "mock:ndvi" });
  assert.equal(state.swipeEnabled, false);
  assert.equal(prototypeSwipePatch(state), null);
});

test("Variant A (popover) syncs real GEE store, basemap, labels/terrain, and collapses via button", () => {
  pushGeeMapLayer(
    {
      id: "real-gee",
      title: "Real GEE fixture",
      datasetId: "COPERNICUS/S2_SR",
      operation: "mosaic",
      bbox: [110, 30, 111, 31],
      previewDataUrl: "data:image/png;base64,AA==",
      visMin: 0,
      visMax: 1,
      palette: ["#111", "#eee"],
      unit: "index",
    },
    false,
  );
  let lastBasemap: MapLayerKey = "arcgisSatellite";
  let switchedTo = "";
  const view = render(
    <GisLayerPrototypePanel
      variant="popover"
      scenes={[scene]}
      aoiBbox={bbox}
      aoiLabel="Wuhan"
      agentLayers={[agent]}
      basemapKey={lastBasemap}
      onBasemapChange={(key) => {
        lastBasemap = key;
      }}
      onFocusBounds={() => {}}
      onVariantChange={(next) => {
        switchedTo = next;
      }}
    />,
  );
  assert.equal(view.getByTestId("gis-layer-prototype").getAttribute("data-variant"), "popover");
  assert.ok(view.getByTestId("layer-group-overlay") !== null);
  assert.ok(view.getByTestId("layer-group-vector") !== null);

  // Expand inline accordion & mutate real GEE store visibility + opacity + pin
  fireEvent.click(view.getByRole("button", { name: "展开 Real GEE fixture" }));
  fireEvent.click(view.getByRole("button", { name: "隐藏 Real GEE fixture" }));
  assert.equal(getGeeLayerStoreSnapshot().layers[0].visible, false);

  const opacity = view.getByLabelText("透明度") as HTMLInputElement;
  fireEvent.change(opacity, { target: { value: "40" } });
  assert.equal(getGeeLayerStoreSnapshot().layers[0].opacity, 0.4);
  assert.match(view.getByTestId("prototype-legend").textContent ?? "", /40%/);

  fireEvent.click(view.getByRole("button", { name: "固定 Real GEE fixture" }));
  assert.equal(getGeeLayerStoreSnapshot().layers[0].pinned, true);

  // Basemap switch
  fireEvent.click(view.getByRole("radio", { name: "暗色" }));
  assert.equal(lastBasemap, "cartoDark");

  // Switch to Variant B
  fireEvent.click(view.getByRole("button", { name: "切换至变体 B" }));
  assert.equal(switchedTo, "dock");

  // Collapse & reopen
  fireEvent.click(view.getByRole("button", { name: "收起图层面板" }));
  assert.ok(view.getByRole("button", { name: "打开图层面板" }) !== null);
});

test("Variant B (dock) uses filter tabs, fixed bottom inspector, basemap grid, and error retry", () => {
  pushGeeMapLayer(
    {
      id: "gee-dock",
      title: "Dock GEE Layer",
      datasetId: "COPERNICUS/S2_SR",
      operation: "ndvi",
      bbox: [110, 30, 111, 31],
      previewDataUrl: "data:image/png;base64,AA==",
      visMin: 0,
      visMax: 1,
      palette: ["#000", "#0f0"],
      unit: "NDVI",
    },
    false,
  );
  let lastBasemap: MapLayerKey = "arcgisSatellite";
  const view = render(
    <GisLayerPrototypePanel
      variant="dock"
      scenes={[scene]}
      aoiBbox={bbox}
      aoiLabel="Wuhan"
      agentLayers={[agent]}
      basemapKey={lastBasemap}
      onBasemapChange={(key) => {
        lastBasemap = key;
      }}
      onFocusBounds={() => {}}
      onVariantChange={() => {}}
    />,
  );
  assert.equal(view.getByTestId("gis-layer-prototype").getAttribute("data-variant"), "dock");
  assert.ok(view.getByTestId("dock-layer-inspector") !== null);

  // Select GEE layer into bottom inspector & adjust opacity
  fireEvent.click(view.getByRole("button", { name: "选中 Dock GEE Layer" }));
  const opacity = view.getByLabelText("透明度") as HTMLInputElement;
  fireEvent.change(opacity, { target: { value: "55" } });
  assert.equal(getGeeLayerStoreSnapshot().layers[0].opacity, 0.55);

  // Add mock layers (includes error layer) and retry error layer from inspector
  fireEvent.click(view.getByRole("button", { name: "添加示例叠加图层" }));
  fireEvent.click(view.getByRole("button", { name: "选中 失败瓦片层（错误态示例）" }));
  assert.equal(view.getByTestId("prototype-layer-mock:tile-error").getAttribute("data-status"), "error");
  fireEvent.click(view.getByRole("button", { name: "重试" }));
  assert.equal(view.getByTestId("prototype-layer-mock:tile-error").getAttribute("data-status"), "ready");

  // Switch to Basemap tab and change basemap
  fireEvent.click(view.getByRole("tab", { name: "底图" }));
  assert.ok(view.getByTestId("dock-basemap-panel") !== null);
  fireEvent.click(view.getByRole("radio", { name: "OpenStreetMap 街道" }));
  assert.equal(lastBasemap, "osm");
});
