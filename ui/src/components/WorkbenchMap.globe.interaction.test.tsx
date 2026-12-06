import "../test-utils/setup-dom";
import React, { useState } from "react";
import assert from "node:assert/strict";
import test from "node:test";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../test-utils/render-harness";
import { WorkbenchMap, type GeodataRasterOverlaySpec } from "./WorkbenchMap";
import type { GlobeRuntime } from "./WorkbenchGlobeMap";
import type { SceneRow } from "../lib/bridge";
import { sceneProductKey } from "../lib/sarProduct";

const aoi = { type: "Polygon", coordinates: [[[110, 30], [111, 30], [111, 31], [110, 31], [110, 30]]] };
const bbox = { west: 110, south: 30, east: 111, north: 31 };
const scenes: SceneRow[] = [{
  scene_id: "scene-one", platform: "Sentinel-1A", product_type: "GRD", beam_mode: "IW",
  polarization: "VV", acquisition_datetime: "2026-01-01T00:00:00Z", absolute_orbit: null,
  relative_orbit: 1, path: 1, frame: 1, orbit_direction: "ascending", has_url: true,
  footprint_bbox: bbox,
  footprint_geojson: aoi,
}];

const sceneKey = sceneProductKey(scenes[0]!);

function fakeRuntime() {
  const handlers = new Map<string, (...args: any[]) => void>();
  const sources = new Map<string, any>();
  const layers = new Map<string, any>();
  const state = { removed: 0, styles: [] as any[], canvas: { style: { cursor: "" } }, map: null as any };
  class FakeMap {
    _camera: any = null;
    constructor(options: any) {
      state.map = this;
      state.styles.push(options.style);
      queueMicrotask(() => handlers.get("style.load")?.());
    }
    addControl() {}
    on(event: string, handler: (...args: any[]) => void) { handlers.set(event, handler); return this; }
    setStyle(style: unknown) {
      state.styles.push(style);
      sources.clear();
      layers.clear();
      queueMicrotask(() => handlers.get("style.load")?.());
    }
    getSource(id: string) { return sources.get(id); }
    addSource(id: string, source: unknown) {
      const entry = source as any;
      sources.set(id, entry.type === "geojson" ? { ...entry, setData(this: any, data: unknown) { this.data = data; } } : { ...entry, remove() { sources.delete(id); } });
    }
    getLayer(id: string) { return layers.get(id); }
    addLayer(layer: unknown) { layers.set((layer as any).id, layer); }
    moveLayer() {}
    removeLayer(id: string) { layers.delete(id); }
    getStyle() { return { layers: [...layers.values()] }; }
    queryRenderedFeatures() { return [{ properties: { sceneId: sceneKey } }]; }
    getCanvas() { return state.canvas; }
    resize() {}
    unproject(point: { x: number; y: number }) { return { lng: point.x, lat: point.y }; }
    remove() { state.removed += 1; }
  }
  const runtime = {
    Map: FakeMap,
    NavigationControl: class {},
    AttributionControl: class {},
  } as unknown as GlobeRuntime;
  return { runtime, state, sources, layers, handlers };
}

const overlay: GeodataRasterOverlaySpec = {
  id: "geodata-one", bbox, previewDataUrl: "data:image/png;base64,AA==",
};

function Harness({ globe, token = "initial key", layerKey = "cartoLight", onSelection }: { globe: ReturnType<typeof fakeRuntime>; token?: string; layerKey?: "cartoLight" | "gaodeMap" | "tiandituVector"; onSelection?: (id: string) => void }) {
  const [selected, setSelected] = useState<string | null>(sceneKey);
  return <div style={{ width: 1000, height: 600 }}>
    <WorkbenchMap
      bbox={bbox} aoiBbox={bbox} aoiGeometry={aoi as any} aoiName="Test AOI"
      scenes={scenes} selectedSceneId={selected}
      onSceneSelect={(id) => { setSelected(id); onSelection?.(id); }}
      geodataRasterOverlay={overlay} pinnedPreviews={[]}
      layerKey={layerKey} tiandituToken={token} onLayerChange={() => {}}
      drawMode="rect" drawActive={false} onDrawModeChange={() => {}}
      onDrawActiveChange={() => {}} onClearLayers={() => {}} onRectDraw={() => {}}
      onPolygonDraw={() => {}} onPointDraw={() => {}}
      globeRuntimeLoader={async () => globe.runtime}
      globeToggleEnabled
    />
  </div>;
}

test.afterEach(() => cleanup());

test("main workbench 2D/3D toggle preserves AOI, footprints, selection and geodata; 2D restores Leaflet", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  assert.ok(view.container.querySelector(".leaflet-container"));
  fireEvent.click(view.getByTestId("btn-map-mode-3d"));
  await waitFor(() => assert.equal(globe.layers.has("globe-selected-fill-outline"), true));

  assert.equal((globe.sources.get("globe-aoi") as any).data.features.length, 1);
  assert.equal((globe.sources.get("globe-scenes") as any).data.features[0].properties.sceneId, sceneKey);
  assert.equal((globe.sources.get("globe-selected") as any).data.features.length, 1);
  const imageSource = [...globe.sources.entries()].find(([id]) => id.startsWith("globe-image-geodata-one-"))?.[1];
  assert.ok(imageSource);
  assert.deepEqual(imageSource.coordinates, [
    [110, 30], [111, 30], [111, 31], [110, 31],
  ]);
  assert.equal(view.container.querySelector(".leaflet-container"), null);

  act(() => globe.handlers.get("click")?.({ point: { x: 500, y: 300 } }));
  await waitFor(() => assert.equal(view.getByTestId("btn-map-mode-3d").getAttribute("aria-pressed"), "true"));

  fireEvent.click(view.getByTestId("btn-map-mode-2d"));
  await waitFor(() => assert.ok(view.container.querySelector(".leaflet-container")));
  assert.equal(view.queryByTestId("workbench-globe-map"), null);
  assert.equal(globe.state.removed, 1);
  assert.equal((globe.sources.get("globe-scenes") as any).data.features[0].properties.sceneId, sceneKey);
});

test("globe hover never reports outer space and off-globe clicks cannot select scenes", async () => {
  const globe = fakeRuntime();
  let selections = 0;
  const view = render(<Harness globe={globe} onSelection={() => { selections += 1; }} />);
  fireEvent.click(view.getByTestId("btn-map-mode-3d"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  globe.state.map._camera = { projectedCamera: {
    projection: "globe", globeness: 1,
    verticalPerspective: {
      projection: "vertical-perspective", cameraPosition: [0, 0, 2],
      inverseModelViewProjectionMatrix: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
      width: 100, height: 100,
    },
  } };
  act(() => globe.handlers.get("mousemove")?.({ point: { x: 200, y: 50 } }));
  assert.equal(view.getByTestId("map-coordinate-overlay").getAttribute("data-on-globe"), "false");
  assert.equal(view.getByTestId("map-context-coords").textContent, "球外 · 坐标不可用");
  act(() => globe.handlers.get("click")?.({ point: { x: 200, y: 50 } }));
  assert.equal(selections, 0);
  act(() => globe.handlers.get("click")?.({ point: { x: 50, y: 50 } }));
  assert.equal(selections, 1);
});

test("main globe rebuild forwards rotated credentials and surfaces the GCJ-02 fallback hint", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} layerKey="tiandituVector" token="initial key" />);
  fireEvent.click(view.getByTestId("btn-map-mode-3d"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  assert.ok(globe.state.styles[0].sources.basemap.tiles.every((url: string) => url.includes("tk=initial%20key")));
  act(() => view.rerender(<Harness globe={globe} token="rotated key" layerKey="tiandituVector" />));
  await waitFor(() => assert.equal(globe.state.styles.length, 2));
  await waitFor(() => assert.equal((globe.sources.get("globe-selected") as any)?.data.features.length, 1));
  const rebuilt = globe.state.styles.at(-1);
  assert.ok(rebuilt.sources.basemap.tiles.every((url: string) => url.includes("tk=rotated%20key")));
  view.rerender(<Harness globe={globe} layerKey="gaodeMap" />);
  assert.ok(view.getByTestId("globe-basemap-fallback-hint"));
  const fallback = globe.state.styles.at(-1);
  assert.ok(fallback.sources.basemap.tiles.every((url: string) => url.includes("arcgisonline.com")));
  await waitFor(() => assert.equal(globe.state.styles.length, 3));
});
