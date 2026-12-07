import "../test-utils/setup-dom";
import React, { useState } from "react";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import type { PlaceLabelMode } from "../lib/mapPlaceLabels";
import type { MapLayerKey } from "./WorkbenchMap";
import { act, waitFor, within } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../test-utils/render-harness";
import L from "leaflet";
import { WorkbenchMap, type GeodataRasterOverlaySpec, type WorkbenchDrawMode } from "./WorkbenchMap";
import type { GlobeRuntime } from "./WorkbenchGlobeMap";
import { GLOBE_DRAG_PAN_OPTIONS, loadGlobeImage } from "./WorkbenchGlobeMap";
import { MAP_RESIZE_SETTLE_EVENT } from "../lib/deferredMapResize";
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
const imageInstances: Array<{ src: string; crossOrigin: string }> = [];
const fakeImageLoader = async (url: string) => {
  const image = { src: url, crossOrigin: "" };
  imageInstances.push(image);
  return image as HTMLImageElement;
};

test.beforeEach(() => { imageInstances.length = 0; });
test.afterEach(() => cleanup());

function fakeRuntime(styleLoaded = true) {
  const handlers = new Map<string, (...args: any[]) => void>();
  const sources = new Map<string, any>();
  const layers = new Map<string, any>();
  const canvasListeners = new Map<string, Set<(...args: any[]) => void>>();
  const canvas = {
    style: { cursor: "" },
    addEventListener(type: string, listener: (...args: any[]) => void) {
      const listeners = canvasListeners.get(type) ?? new Set();
      listeners.add(listener);
      canvasListeners.set(type, listeners);
    },
    removeEventListener(type: string, listener: (...args: any[]) => void) { canvasListeners.get(type)?.delete(listener); },
    dispatchEvent(event: any) {
      for (const listener of canvasListeners.get(event.type) ?? []) listener(event);
      return true;
    },
  };
  const state = { removed: 0, resizes: 0, styles: [] as any[], fits: [] as any[], options: [] as any[], maps: 0, controls: 0, center: { lng: 0, lat: 0 }, zoom: 0, dragPan: true, doubleClickZoom: true, pitch: 0, bearing: 0, terrain: undefined as any, sky: undefined as any, layouts: {} as Record<string, string>, dragPanEnableOptions: [] as any[], eases: [] as any[], jumps: [] as any[], canvasContainer: document.createElement("div"), canvas, map: null as any, container: null as HTMLElement | null, unprojectOverride: null as ((point: [number, number]) => { lng: number; lat: number } | null) | null };
  class FakeMap {
    _camera: any = null;
    constructor(options: any) {
      state.map = this;
      state.container = options.container ?? null;
      state.maps += 1;
      state.options.push(options);
      sources.clear();
      layers.clear();
      state.styles.push(options.style);
      for (const layer of options.style.layers ?? []) layers.set(layer.id, layer);
      state.center = { lng: options.center[0], lat: options.center[1] };
      state.zoom = options.zoom;
      state.pitch = options.pitch ?? 0;
      state.bearing = options.bearing ?? 0;
      queueMicrotask(() => handlers.get("style.load")?.());
    }
    addControl() { state.controls += 1; }
    on(event: string, handler: (...args: any[]) => void) { handlers.set(event, handler); return this; }
    setStyle(style: unknown) {
      state.styles.push(style);
      sources.clear();
      layers.clear();
      for (const layer of (style as any).layers ?? []) layers.set(layer.id, layer);
      queueMicrotask(() => handlers.get("style.load")?.());
    }
    getSource(id: string) { return sources.get(id); }
    addSource(id: string, source: unknown) {
      if (sources.has(id)) throw new Error(`duplicate source: ${id}`);
      const entry = source as any;
      if (entry.type === "image" && ("image" in entry || "url" in entry)) {
        throw new Error("ImageSource media must be supplied through updateImage");
      }
      sources.set(id, entry.type === "geojson" ? { ...entry, setData(this: any, data: unknown) { this.data = data; } } : { ...entry, updateImage(this: any, update: any) { this.image = update.image; }, remove() { sources.delete(id); } });
    }
    getLayer(id: string) { return layers.get(id); }
    addLayer(layer: unknown) { layers.set((layer as any).id, layer); }
    moveLayer() {}
    removeLayer(id: string) { layers.delete(id); }
    removeSource(id: string) { sources.delete(id); }
    isStyleLoaded() { return styleLoaded; }
    fitBounds(bounds: unknown, options: unknown) {
      state.fits.push({ bounds, options });
      const [[south, west], [north, east]] = bounds as [[number, number], [number, number]];
      state.center = { lng: (west + east) / 2, lat: (south + north) / 2 };
      state.zoom = 5;
      handlers.get("move")?.();
    }
    dragPan = {
      isEnabled: () => state.dragPan,
      enable: (options?: unknown) => { state.dragPan = true; state.dragPanEnableOptions.push(options); },
      disable: () => { state.dragPan = false; },
    };
    doubleClickZoom = {
      isEnabled: () => state.doubleClickZoom,
      enable: () => { state.doubleClickZoom = true; },
      disable: () => { state.doubleClickZoom = false; },
    };
    project(coordinate: [number, number]) { return { x: coordinate[0] * 10, y: coordinate[1] * 10 }; }
    getCenter() { return state.center; }
    getZoom() { return state.zoom; }
    getPitch() { return state.pitch; }
    getBearing() { return state.bearing; }
    easeTo(options: any) {
      state.eases.push(options);
      state.pitch = options.pitch ?? state.pitch;
      state.bearing = options.bearing ?? state.bearing;
      handlers.get("move")?.();
      handlers.get("rotate")?.();
      handlers.get("pitch")?.();
    }
    jumpTo(options: any) {
      state.jumps.push(options);
      state.pitch = options.pitch ?? state.pitch;
      state.bearing = options.bearing ?? state.bearing;
      handlers.get("move")?.();
      handlers.get("rotate")?.();
      handlers.get("pitch")?.();
    }
    setTerrain(terrain: unknown) { state.terrain = terrain; }
    setSky(sky: unknown) { state.sky = sky; }
    setLayoutProperty(layer: string, key: string, value: string) { state.layouts[`${layer}:${key}`] = value; }
    getCanvasContainer() { return state.canvasContainer; }
    zoomIn() { state.zoom += 1; handlers.get("zoom")?.(); handlers.get("move")?.(); }
    zoomOut() { state.zoom -= 1; handlers.get("zoom")?.(); handlers.get("move")?.(); }
    getStyle() { return { layers: [...layers.values()] }; }
    queryRenderedFeatures() { return [{ properties: { sceneId: sceneKey } }]; }
    getCanvas() { return state.canvas; }
    getContainer() { return state.container; }
    resize() { state.resizes += 1; }
    unproject(point: [number, number]) {
      if (state.unprojectOverride) return state.unprojectOverride(point);
      return { lng: point[0], lat: point[1] };
    }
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

function Harness({ globe, token = "initial key", layerKey = "cartoLight", onSelection, currentBbox = bbox, overlayEnabled = true, chrome = "default", declutter = true, imageLoader = fakeImageLoader, swipeLeftLayer = null, resizeSuspended = false, sceneList = scenes }: { globe: ReturnType<typeof fakeRuntime>; token?: string; layerKey?: "cartoLight" | "gaodeMap" | "tiandituVector" | "googleHybrid" | "osm"; onSelection?: (id: string) => void; currentBbox?: typeof bbox; overlayEnabled?: boolean; chrome?: "default" | "panel"; declutter?: boolean; imageLoader?: (url: string) => Promise<HTMLImageElement>; swipeLeftLayer?: any; resizeSuspended?: boolean; sceneList?: SceneRow[] }) {
  const [selected, setSelected] = useState<string | null>(sceneKey);
  const [drawMode, setDrawMode] = useState<WorkbenchDrawMode>("rect");
  const [drawActive, setDrawActive] = useState(false);
  const [drawnAoi, setDrawnAoi] = useState<unknown>(null);
  return <div style={{ width: 1000, height: 600 }}>
    <WorkbenchMap
      bbox={currentBbox} aoiBbox={currentBbox} aoiGeometry={aoi as any} aoiName="Test AOI"
      scenes={sceneList} selectedSceneId={selected}
      onSceneSelect={(id) => { setSelected(id); onSelection?.(id); }}
      geodataRasterOverlay={overlayEnabled ? overlay : null} pinnedPreviews={[]}
      swipeLeftLayer={swipeLeftLayer}
      chrome={chrome} declutter={declutter}
      layerKey={layerKey} tiandituToken={token} onLayerChange={() => {}}
      drawMode={drawMode} drawActive={drawActive} onDrawModeChange={setDrawMode} onDrawActiveChange={setDrawActive}
      onClearLayers={() => { setDrawnAoi(null); setDrawActive(false); }}
      onRectDraw={(next) => { setDrawnAoi({ kind: "bbox", bbox: next }); setDrawActive(false); }}
      onPolygonDraw={(ring) => { setDrawnAoi({ kind: "polygon", ring }); setDrawActive(false); }}
      onPointDraw={() => {}}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={imageLoader}
      globeToggleEnabled
      resizeSuspended={resizeSuspended}
    />
    <output data-testid="drawn-aoi" data-draw-active={drawActive}>{JSON.stringify(drawnAoi)}</output>
  </div>;
}

test("globe image loading uses anonymous CORS only for HTTP images", async () => {
  for (const url of ["https://example.test/preview.png", "data:image/png;base64,AA=="]) {
    const image = {
      crossOrigin: "",
      _src: "",
      onload: null as (() => void) | null,
      set src(value: string) { this._src = value; queueMicrotask(() => this.onload?.()); },
      get src() { return this._src; },
    };
    assert.equal(await loadGlobeImage(url, image as unknown as HTMLImageElement), image);
    assert.equal(image.crossOrigin, url.startsWith("https:") ? "anonymous" : "");
  }
});

test("main workbench 2D/3D toggle preserves AOI, footprints, selection and geodata; 2D restores Leaflet", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  assert.ok(view.container.querySelector(".leaflet-container"));
  assert.ok(view.container.querySelector('img[src*="cia_w"]'));
  const toolbar = view.getByTestId("map-toolbar");
  const toggle = view.getByTestId("btn-toggle-map-mode");
  assert.ok(toolbar.contains(toggle));
  assert.equal(toggle.nextElementSibling, view.getByTestId("map-tool-btn-layers"));
  const toolbarIds = () => [...toolbar.querySelectorAll("button")].map((button) => button.getAttribute("data-testid"));
  const toolbarIds2d = toolbarIds();
  assert.equal(toolbarIds2d.length, 7);
  assert.equal(view.queryByTestId("globe-camera-dock"), null);
  assert.equal(toggle.tagName, "BUTTON");
  assert.ok(toggle.className.includes("w-8"));
  assert.ok(toggle.className.includes("h-8"));
  assert.ok(toolbar.className.includes("left-2"));
  assert.ok(toolbar.className.includes("top-2"));
  assert.equal(view.container.querySelector("[data-map-mode=\"2d\"]")?.className.includes("[&_[data-testid=map-toolbar]]"), false);
  assert.equal(view.queryByRole("group", { name: "3D 地球" }), null);
  fireEvent.mouseEnter(toggle);
  assert.equal(view.getByTestId("map-toolbar-fluid-tooltip").getAttribute("data-tooltip-label"), "三维地球");
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-selected-fill-outline"), true));
  assert.deepEqual(toolbarIds(), toolbarIds2d);
  assert.equal(view.queryByTestId("map-tool-btn-toggle-pitch"), null);
  assert.equal(view.queryByTestId("map-tool-btn-reset-north"), null);
  assert.ok(view.getByTestId("globe-camera-dock"));
  await waitFor(() => assert.equal(imageInstances.length, 1));
  assert.ok(view.getByTestId("map-context-coords").textContent?.includes("· Z"));

  assert.equal((globe.sources.get("globe-aoi") as any).data.features.length, 1);
  assert.equal((globe.sources.get("globe-scenes") as any).data.features[0].properties.sceneId, sceneKey);
  assert.equal((globe.sources.get("globe-selected") as any).data.features.length, 1);
  assert.equal(globe.layers.get("globe-aoi-fill").paint["fill-color"], "#eab308");
  assert.equal(globe.layers.get("globe-aoi-fill-outline").paint["line-color"], "#facc15");
  const imageSource = await waitFor(() => {
    const source = [...globe.sources.entries()].find(([id]) => id.startsWith("globe-image-geodata-one-"))?.[1];
    assert.ok(source);
    return source;
  });
  assert.ok(imageSource.image);
  assert.equal(globe.state.options[0].refreshExpiredTiles, false);
  assert.deepEqual(imageSource.coordinates, [
    [110, 31], [111, 31], [111, 30], [110, 30],
  ]);
  assert.equal(view.container.querySelector(".leaflet-container"), null);

  act(() => globe.handlers.get("click")?.({ point: { x: 500, y: 300 } }));
  await waitFor(() => assert.equal(view.getByTestId("btn-toggle-map-mode").getAttribute("aria-pressed"), "true"));
  fireEvent.mouseEnter(view.getByTestId("btn-toggle-map-mode"));
  assert.equal(view.getByTestId("map-toolbar-fluid-tooltip").getAttribute("data-tooltip-label"), "二维地图");

  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  assert.equal(view.getByTestId("btn-toggle-map-mode").getAttribute("aria-pressed"), "false");
  await waitFor(() => assert.ok(view.container.querySelector(".leaflet-container")));
  assert.equal(view.queryByTestId("workbench-globe-map"), null);
  assert.equal(view.queryByTestId("globe-camera-dock"), null);
  assert.equal(globe.state.removed, 1);
  assert.equal((globe.sources.get("globe-scenes") as any).data.features[0].properties.sceneId, sceneKey);
});

test("style.load syncs AOI, scenes, and images while basemap tiles remain in flight", async () => {
  const globe = fakeRuntime(false);
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-selected-fill-outline"), true));
  assert.equal(globe.state.map.isStyleLoaded(), false);
  assert.equal((globe.sources.get("globe-aoi") as any).data.features.length, 1);
  assert.equal((globe.sources.get("globe-scenes") as any).data.features.length, 1);
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id.startsWith("globe-image-geodata-one-"))));
  view.rerender(<Harness globe={globe} layerKey="tiandituVector" token="rotated key" />);
  await waitFor(() => assert.equal(globe.state.styles.length, 2));
  await waitFor(() => assert.deepEqual(globe.state.terrain, { source: "globe-terrain", exaggeration: 1.0 }));
  await waitFor(() => assert.equal((globe.sources.get("globe-aoi") as any)?.data.features.length, 1));
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id.startsWith("globe-image-geodata-one-"))));
  assert.equal(globe.state.map.isStyleLoaded(), false);
});

test("globe hover never reports outer space and off-globe clicks cannot select scenes", async () => {
  const globe = fakeRuntime();
  let selections = 0;
  const view = render(<Harness globe={globe} onSelection={() => { selections += 1; }} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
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
  assert.ok(view.getByTestId("map-context-coords").textContent?.startsWith("球外 · 坐标不可用"));
  act(() => globe.handlers.get("mouseout")?.());
  assert.ok(view.getByTestId("map-coordinate-overlay"));
  assert.equal(view.getByTestId("map-context-coords").textContent?.includes("球外"), false);
  act(() => globe.handlers.get("mousemove")?.({ point: { x: 50, y: 50 } }));
  assert.equal(view.getByTestId("map-context-coords").textContent, "0.0000, 0.0000 · Z5");
  act(() => globe.handlers.get("click")?.({ point: { x: 200, y: 50 } }));
  assert.equal(selections, 0);
  act(() => globe.handlers.get("click")?.({ point: { x: 50, y: 50 } }));
  assert.equal(selections, 1);
});

test("main globe rebuild forwards rotated credentials and surfaces the GCJ-02 fallback hint", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} layerKey="tiandituVector" token="initial key" />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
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


test("strict globe runtime survives toggle-off/toggle-on without duplicate sources", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id.startsWith("globe-image-geodata-one-"))));
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.state.maps, 2));
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id.startsWith("globe-image-geodata-one-"))));
  assert.equal(globe.state.removed, 1);
});

test("removing a geodata overlay removes both its globe layer and source", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id.startsWith("globe-image-geodata-one-"))));
  view.rerender(<Harness globe={globe} overlayEnabled={false} />);
  await waitFor(() => assert.equal([...globe.sources.keys()].some((id) => id.startsWith("globe-image-geodata-one-")), false));
  assert.equal([...globe.layers.keys()].some((id) => id.startsWith("globe-image-geodata-one-")), false);
});

test("changing AOI in 3D refits the globe camera", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0));
  const nextBbox = { west: 110, south: 30, east: 118, north: 32 };
  view.rerender(<Harness globe={globe} currentBbox={nextBbox} />);
  await waitFor(() => assert.deepEqual(globe.state.fits.at(-1).bounds, [[110, 30], [118, 32]]));
});

test("invalid AOI bounds do not move the globe camera", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0));
  const fits = globe.state.fits.length;
  view.rerender(<Harness globe={globe} currentBbox={{ west: 118, south: 32, east: 110, north: 30 }} />);
  await act(async () => {});
  assert.equal(globe.state.fits.length, fits);
});

test("3D keeps toolbar zoom working and unified bottom-right attribution without engine controls", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} chrome="panel" declutter layerKey="gaodeMap" />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  const zoomIn = view.getByTestId("map-tool-btn-zoom-in") as HTMLButtonElement;
  const zoomOut = view.getByTestId("map-tool-btn-zoom-out") as HTMLButtonElement;
  assert.equal(zoomIn.disabled, false);
  assert.equal(zoomOut.disabled, false);
  const initialZoom = globe.state.zoom;
  fireEvent.click(zoomIn);
  assert.equal(globe.state.zoom, initialZoom + 1);
  fireEvent.click(zoomOut);
  assert.equal(globe.state.zoom, initialZoom);
  assert.equal(globe.state.options[0].attributionControl, false);
  assert.equal(globe.state.controls, 0);
  const attribution = view.getByRole("button", { name: "地图来源" });
  assert.ok(attribution.closest(".right-3"));
  fireEvent.click(attribution);
  assert.ok(view.getByText("MapLibre"));
  assert.ok(view.getByText("MapLibre").parentElement?.textContent?.includes("Esri"));
  assert.equal(view.queryByText("Leaflet"), null);
  assert.ok(view.getByTestId("globe-basemap-fallback-hint").parentElement?.className.includes("bottom-11"));
  assert.ok(view.getByTestId("map-bottom-left-dock").className.includes("left-3"));
  assert.equal(view.getByTestId("map-bottom-left-dock").className.includes("right-3"), false);
  const scale = view.getByTestId("map-scale-bar");
  const attributionButton = view.getByRole("button", { name: "地图来源" });
  assert.ok(scale.compareDocumentPosition(attributionButton) & Node.DOCUMENT_POSITION_FOLLOWING);
  assert.equal(scale.textContent?.includes("km") || scale.textContent?.includes("m"), true);
});


test("a pending image load cannot restore an overlay that was removed", async () => {
  const globe = fakeRuntime();
  let resolveImage!: (image: HTMLImageElement) => void;
  const imageLoader = () => new Promise<HTMLImageElement>((resolve) => { resolveImage = resolve; });
  const view = render(<Harness globe={globe} imageLoader={imageLoader} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(typeof resolveImage, "function"));
  view.rerender(<Harness globe={globe} overlayEnabled={false} imageLoader={imageLoader} />);
  await act(async () => { resolveImage({} as HTMLImageElement); });
  assert.equal([...globe.sources.keys()].some((id) => id.startsWith("globe-image-geodata-one-")), false);
});


test("3D rectangle drawing commits a WGS84 bbox and ignores outer-space pointer events", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  assert.equal((view.getByTestId("map-tool-btn-draw-rect") as HTMLButtonElement).disabled, false);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-rect"));
  globe.state.pitch = 55;
  act(() => globe.handlers.get("pitch")?.());
  assert.equal(globe.state.dragPan, false);
  globe.state.map._camera = { projectedCamera: {
    projection: "globe", globeness: 1,
    verticalPerspective: {
      projection: "vertical-perspective", cameraPosition: [0, 0, 2],
      inverseModelViewProjectionMatrix: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
      width: 100, height: 100,
    },
  } };
  act(() => {
    globe.handlers.get("mousedown")?.({ point: { x: 200, y: 50 } });
    globe.handlers.get("mouseup")?.({ point: { x: 200, y: 50 } });
  });
  assert.equal(view.getByTestId("drawn-aoi").textContent, "null");
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  view.getByTestId("workbench-globe-map").firstElementChild!.appendChild(globe.state.canvasContainer);
  act(() => globe.handlers.get("mousedown")?.({ point: { x: 110, y: 30 }, preventDefault() {} }));
  act(() => globe.handlers.get("mousemove")?.({ point: { x: 118, y: 32 } }));
  assert.equal((globe.sources.get("globe-draw-preview") as any).data.features[0].geometry.type, "Polygon");
  act(() => globe.state.canvasContainer.dispatchEvent(new window.MouseEvent("pointerup", { bubbles: true })));
  assert.equal(view.getByTestId("drawn-aoi").textContent, "null");
  act(() => globe.handlers.get("mouseup")?.({ point: { x: 118, y: 32 } }));
  assert.deepEqual(JSON.parse(view.getByTestId("drawn-aoi").textContent || "null"), {
    kind: "bbox", bbox: { west: 110, east: 118, south: 30, north: 32, crs: "EPSG:4326" },
  });
  assert.equal(globe.state.dragPan, true);
  assert.deepEqual(globe.state.dragPanEnableOptions.at(-1), GLOBE_DRAG_PAN_OPTIONS);
  assert.equal((globe.sources.get("globe-draw-preview") as any).data.features.length, 0);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-rect"));
  act(() => globe.handlers.get("mousedown")?.({ point: { x: 110, y: 30 }, preventDefault() {} }));
  act(() => globe.handlers.get("mousemove")?.({ point: { x: 118, y: 32 } }));
  act(() => window.dispatchEvent(new window.MouseEvent("pointerup", { bubbles: true })));
  assert.equal((globe.sources.get("globe-draw-preview") as any).data.features.length, 0);
});

test("3D polygon drawing commits a closed GeoJSON ring and ignores outer-space clicks", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  assert.equal((view.getByTestId("map-tool-btn-draw-polygon") as HTMLButtonElement).disabled, false);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-polygon"));
  assert.equal(globe.state.dragPan, false);
  assert.equal(globe.state.doubleClickZoom, false);
  globe.state.map._camera = { projectedCamera: {
    projection: "globe", globeness: 1,
    verticalPerspective: {
      projection: "vertical-perspective", cameraPosition: [0, 0, 2],
      inverseModelViewProjectionMatrix: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
      width: 100, height: 100,
    },
  } };
  act(() => globe.handlers.get("click")?.({ point: { x: 200, y: 50 }, originalEvent: { detail: 1 } }));
  assert.equal((globe.sources.get("globe-draw-preview") as any).data.features.length, 0);
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  let doubleClickPrevented = false;
  act(() => {
    for (const point of [{ x: 110, y: 30 }, { x: 118, y: 30 }, { x: 118, y: 32 }, { x: 110, y: 32 }]) {
      globe.handlers.get("click")?.({ point, originalEvent: { detail: 1 } });
    }
    globe.handlers.get("dblclick")?.({ point: { x: 110, y: 32 }, originalEvent: { detail: 2 }, preventDefault() { doubleClickPrevented = true; } });
  });
  assert.equal(doubleClickPrevented, true);
  const result = JSON.parse(view.getByTestId("drawn-aoi").textContent || "null");
  assert.equal(result.kind, "polygon");
  assert.deepEqual(result.ring[0], result.ring.at(-1));
  assert.equal(result.ring.length, 5);
  assert.equal(globe.state.dragPan, true);
  assert.equal(globe.state.doubleClickZoom, true);
});

test("clear AOI in 3D removes the active drawing preview and exits draw mode", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  assert.equal((view.getByTestId("map-tool-btn-clear") as HTMLButtonElement).disabled, false);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-polygon"));
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  act(() => {
    globe.handlers.get("click")?.({ point: { x: 110, y: 30 }, originalEvent: { detail: 1 } });
    globe.handlers.get("click")?.({ point: { x: 118, y: 30 }, originalEvent: { detail: 1 } });
  });
  assert.ok((globe.sources.get("globe-draw-preview") as any).data.features.length > 0);
  fireEvent.click(view.getByTestId("map-tool-btn-clear"));
  assert.equal(view.getByTestId("drawn-aoi").textContent, "null");
  assert.equal(view.getByTestId("drawn-aoi").getAttribute("data-draw-active"), "false");
  assert.equal((globe.sources.get("globe-draw-preview") as any).data.features.length, 0);
  assert.equal(globe.state.dragPan, true);
});


test("3D polygon Enter finishes and Escape cancels while restoring map interaction", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  fireEvent.click(view.getByTestId("map-tool-btn-draw-polygon"));
  act(() => {
    for (const point of [{ x: 110, y: 30 }, { x: 118, y: 30 }, { x: 118, y: 32 }]) {
      globe.handlers.get("click")?.({ point, originalEvent: { detail: 1 } });
    }
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter" }));
  });
  assert.equal(JSON.parse(view.getByTestId("drawn-aoi").textContent || "null").kind, "polygon");
  assert.equal(globe.state.dragPan, true);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-polygon"));
  act(() => {
    globe.handlers.get("click")?.({ point: { x: 110, y: 30 }, originalEvent: { detail: 1 } });
    globe.handlers.get("click")?.({ point: { x: 118, y: 30 }, originalEvent: { detail: 1 } });
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
  });
  assert.equal(view.getByTestId("drawn-aoi").getAttribute("data-draw-active"), "false");
  assert.equal((globe.sources.get("globe-draw-preview") as any).data.features.length, 0);
  assert.equal(globe.state.dragPan, true);
});

test("switching modes mid-draw restores interactions and starts 3D without a stale preview", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  fireEvent.click(view.getByTestId("map-tool-btn-draw-rect"));
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  act(() => globe.handlers.get("mousedown")?.({ point: { x: 110, y: 30 }, preventDefault() {} }));
  assert.equal(globe.state.dragPan, false);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  assert.equal(globe.state.dragPan, true);
  assert.equal(view.getByTestId("drawn-aoi").getAttribute("data-draw-active"), "false");
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.state.maps, 2));
  await waitFor(() => assert.equal((globe.sources.get("globe-draw-preview") as any)?.data.features.length, 0));
});

test("3D terrain source activates by default and toggles off from the layer switcher", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.deepEqual(globe.state.terrain, { source: "globe-terrain", exaggeration: 1.0 }));
  const terrain = globe.sources.get("globe-terrain");
  assert.equal(terrain.type, "raster-dem");
  assert.equal(terrain.encoding, "terrarium");
  assert.equal(terrain.tileSize, 256);
  assert.equal(terrain.maxzoom, 12);
  assert.equal(globe.state.layouts["globe-hillshade:visibility"], "visible");
  assert.ok(globe.state.sky);
  const basemapLayer = globe.state.styles[0].layers.find((layer: any) => layer.id === "globe-basemap");
  assert.equal(basemapLayer.paint["raster-resampling"], "linear");
  const labelsLayer = globe.state.styles[0].layers.find((layer: any) => layer.id === "globe-place-labels");
  assert.equal(labelsLayer.layout.visibility, "visible");
  assert.ok(globe.state.styles[0].sources["place-labels"].tiles.every((url: string) => url.includes("cia_w") && url.includes("tk=initial%20key")));
  assert.deepEqual(terrain.tiles, ["https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png"]);
  assert.equal(globe.state.options[0].dragRotate, false);
  assert.deepEqual(globe.state.options[0].dragPan, { linearity: 0.35, maxSpeed: 900, deceleration: 3600 });
  assert.equal(globe.state.options[0].pitchWithRotate, true);
  assert.equal(globe.state.options[0].touchPitch, true);
  assert.equal(globe.state.options[0].maxPitch, 75);
  fireEvent.click(view.getByRole("button", { name: "地图来源" }));
  assert.ok(view.getByText("MapLibre").parentElement?.textContent?.includes("© AWS Terrain"));
  fireEvent.click(view.getByRole("button", { name: "地图来源" }));
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  assert.equal(view.queryByTestId("toggle-3d-terrain") === null, true, "redundant 3D terrain toggle must not render inside Map Layers panel");
  assert.equal(view.getByTestId("camera-dock-terrain").getAttribute("aria-pressed"), "true");
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(view.getByTestId("camera-dock-terrain"));
  await waitFor(() => assert.equal(globe.state.terrain, null));
  assert.equal(globe.state.layouts["globe-hillshade:visibility"], "none");
  assert.equal(view.getByTestId("camera-dock-terrain").getAttribute("aria-pressed"), "false");
  fireEvent.click(view.getByTestId("camera-dock-terrain"));
  await waitFor(() => assert.deepEqual(globe.state.terrain, { source: "globe-terrain", exaggeration: 1.0 }));
  assert.equal(globe.state.layouts["globe-hillshade:visibility"], "visible");
  assert.equal(view.getByTestId("camera-dock-terrain").getAttribute("aria-pressed"), "true");
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  assert.ok(view.getByTestId("map-layers-popover").className.includes("max-h-"));
});

test("3D tilt and compass controls animate pitch and reset bearing", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  const tilt = view.getByTestId("camera-dock-tilt");
  const compass = view.getByTestId("camera-dock-compass");
  assert.ok(view.getByTestId("globe-camera-dock").className.includes("right-3"));
  assert.ok(view.getByTestId("globe-camera-dock").className.includes("bottom-16"));
  assert.equal(view.getByTestId("map-toolbar").contains(tilt), false);
  assert.equal(view.getByTestId("map-toolbar").contains(compass), false);
  assert.ok(view.getByTestId("tilt-perspective-icon"));
  assert.equal(tilt.textContent, "");
  assert.equal(tilt.getAttribute("aria-label"), "倾斜视图");
  assert.equal(view.getByTestId("btn-toggle-map-mode").nextElementSibling, view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(tilt);
  assert.deepEqual(globe.state.eases.at(-1), { pitch: 55, duration: 380 });
  assert.equal(tilt.getAttribute("aria-pressed"), "true");
  assert.equal(tilt.getAttribute("aria-label"), "垂直俯视");
  fireEvent.click(tilt);
  assert.deepEqual(globe.state.eases.at(-1), { pitch: 0, duration: 380 });
  act(() => {
    globe.state.bearing = 37;
    globe.handlers.get("rotate")?.();
  });
  assert.equal(compass.querySelector("svg")?.style.transform, "rotate(-37deg)");
  assert.deepEqual([...compass.querySelectorAll("path")].map((path) => path.getAttribute("fill")), ["#ef4444", "#94a3b8"]);
  assert.deepEqual([...compass.querySelectorAll("path")].map((path) => (path as SVGPathElement).style.fill), ["rgb(239, 68, 68)", "rgb(148, 163, 184)"]);
  assert.equal(compass.querySelector("circle")?.getAttribute("fill"), "#0f172a");
  assert.equal((compass.querySelector("circle") as SVGCircleElement).style.fill, "rgb(15, 23, 42)");
  assert.ok(compass.className.includes("bg-sp-surface"));
  assert.ok(compass.className.includes("hover:bg-sp-surface-muted"));
  assert.ok(compass.className.includes("active:bg-sp-surface"));
  assert.ok(compass.className.includes("focus:bg-sp-surface"));
  assert.ok(compass.className.includes("focus-visible:bg-sp-surface"));
  assert.equal(compass.className.includes("hover:bg-sp-hover"), false);
  assert.equal(compass.className.includes("bg-transparent"), false);
  assert.ok(compass.parentElement?.className.includes("bg-sp-surface"));
  fireEvent.mouseEnter(compass);
  fireEvent.mouseDown(compass);
  compass.focus();
  fireEvent.click(compass);
  fireEvent.mouseUp(compass);
  assert.ok(compass.className.includes("bg-sp-surface"));
  assert.equal(compass.className.includes("bg-transparent"), false);
  assert.deepEqual(globe.state.eases.at(-1), { bearing: 0, pitch: 0, duration: 380 });
});


test("middle-mouse and modified-left drag orbit directly with jumpTo and no release drift", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  let middlePrevented = false;
  let middlePropagationStopped = false;
  act(() => globe.state.canvas.dispatchEvent({
    type: "mousedown", button: 1, clientX: 100, clientY: 100,
    preventDefault() { middlePrevented = true; },
    stopImmediatePropagation() { middlePropagationStopped = true; },
  }));
  assert.equal(middlePrevented, true);
  assert.equal(middlePropagationStopped, true);
  assert.equal(globe.state.dragPan, false);
  act(() => window.dispatchEvent(new window.MouseEvent("mousemove", { clientX: 140, clientY: 80 })));
  assert.deepEqual(globe.state.jumps.at(-1), { bearing: 10.4, pitch: 4.4 });
  act(() => window.dispatchEvent(new window.MouseEvent("mouseup", { button: 1 })));
  assert.equal(globe.state.dragPan, true);
  assert.deepEqual(globe.state.dragPanEnableOptions.at(-1), GLOBE_DRAG_PAN_OPTIONS);
  const jumpsAfterRelease = globe.state.jumps.length;
  act(() => window.dispatchEvent(new window.MouseEvent("mousemove", { clientX: 180, clientY: 40 })));
  assert.equal(globe.state.jumps.length, jumpsAfterRelease);

  act(() => globe.state.canvas.dispatchEvent({
    type: "mousedown", button: 0, shiftKey: true, clientX: 100, clientY: 100,
    preventDefault() {}, stopImmediatePropagation() {},
  }));
  act(() => window.dispatchEvent(new window.MouseEvent("mousemove", { clientX: 90, clientY: 130 })));
  assert.deepEqual(globe.state.jumps.at(-1), { bearing: 7.800000000000001, pitch: 0 });
  act(() => window.dispatchEvent(new window.MouseEvent("pointerup", { button: 0 })));
  assert.equal(globe.state.pitch, 0);

  let auxPrevented = false;
  act(() => globe.state.canvas.dispatchEvent({
    type: "auxclick", button: 1,
    preventDefault() { auxPrevented = true; }, stopImmediatePropagation() {},
  }));
  assert.equal(auxPrevented, true);
  const jumpsBeforeUnmount = globe.state.jumps.length;
  view.unmount();
  window.dispatchEvent(new window.MouseEvent("mousemove", { clientX: 200, clientY: 200 }));
  assert.equal(globe.state.jumps.length, jumpsBeforeUnmount);
});


test("place-name labels render in 2D and 3D but are suppressed for Google Hybrid", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} layerKey="googleHybrid" />);
  assert.equal(view.container.querySelector('img[src*="cia_w"]'), null);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  const labels = globe.state.styles[0].layers.find((layer: any) => layer.id === "globe-place-labels");
  assert.equal(labels.layout.visibility, "none");
});


test("3D right-click opens the shared coordinate menu and ignores outer space", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  let prevented = false;
  act(() => globe.handlers.get("contextmenu")?.({
    point: { x: 116.7589, y: 31.5062 },
    preventDefault() { prevented = true; },
  }));
  assert.equal(prevented, true);
  assert.equal(within(view.getByTestId("map-context-menu")).getByTestId("map-context-coords").textContent, "116.7589, 31.5062");
  let copied = "";
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (text: string) => { copied = text; } } });
  fireEvent.click(view.getByTestId("map-context-copy-coords"));
  assert.equal(copied, "116.7589, 31.5062");
  assert.equal(view.queryByTestId("map-context-menu"), null);

  act(() => globe.handlers.get("contextmenu")?.({
    point: { x: 116.7589, y: 31.5062 },
    preventDefault() {},
  }));
  fireEvent.click(view.getByTestId("map-context-center-here"));
  assert.deepEqual(globe.state.eases.at(-1), { center: [116.7589, 31.5062], duration: 380 });

  globe.state.map._camera = { projectedCamera: {
    projection: "globe", globeness: 1,
    verticalPerspective: {
      projection: "vertical-perspective", cameraPosition: [0, 0, 2],
      inverseModelViewProjectionMatrix: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
      width: 100, height: 100,
    },
  } };
  act(() => globe.handlers.get("contextmenu")?.({ point: { x: 200, y: 50 }, preventDefault() {} }));
  assert.equal(view.queryByTestId("map-context-menu"), null);
});


test("Tianditu 4-mode place-labels control switches off/cia/cva/cta in both 2D and 3D without rebuilding 3D style", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  // 2D mode: verify default cia_w tile layer and switching to cva_w, cta_w, off
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  const popover2d = within(view.getByTestId("map-layers-popover"));
  assert.equal(popover2d.queryByRole("checkbox") === null, true, "duplicate annotation checkboxes must be removed");
  const radioGroup = popover2d.getByRole("radiogroup", { name: "地名注记" });
  assert.ok(radioGroup.className.includes("!flex"));
  assert.ok(radioGroup.className.includes("w-full"));
  for (const mode of ["off", "image", "vector", "terrain"] as const) {
    const pill = popover2d.getByTestId(`place-labels-option-${mode}`);
    assert.ok(pill.className.includes("flex-1"), `place-labels pill ${mode} must flex evenly across full width`);
  }
  assert.equal(popover2d.getByTestId("place-labels-option-image").getAttribute("aria-checked"), "true");
  const hasLeafletTile = (needle: string) =>
    [...view.container.querySelectorAll("img.leaflet-tile")].some((img) => img.getAttribute("src")?.includes(needle));
  // Switch to vector (cva), terrain (cta), off, then back to image (cia) in 2D
  fireEvent.click(popover2d.getByTestId("place-labels-option-vector"));
  assert.equal(popover2d.getByTestId("place-labels-option-vector").getAttribute("aria-checked"), "true");
  assert.equal(popover2d.getByTestId("place-labels-option-image").getAttribute("aria-checked"), "false");
  fireEvent.click(popover2d.getByTestId("place-labels-option-terrain"));
  assert.equal(popover2d.getByTestId("place-labels-option-terrain").getAttribute("aria-checked"), "true");
  fireEvent.click(popover2d.getByTestId("place-labels-option-off"));
  assert.equal(popover2d.getByTestId("place-labels-option-off").getAttribute("aria-checked"), "true");
  assert.equal(hasLeafletTile("cia_w"), false);
  assert.equal(hasLeafletTile("cva_w"), false);
  assert.equal(hasLeafletTile("cta_w"), false);
  fireEvent.click(popover2d.getByTestId("place-labels-option-image"));
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));

  // Switch to 3D mode: verify all 3 sources exist and switching off/image/vector/terrain updates visibility without rebuilding style
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  const style0 = globe.state.styles[0];
  assert.ok(style0.sources["place-labels"].tiles.every((u: string) => u.includes("cia_w")));
  assert.ok(style0.sources["place-labels-vector"].tiles.every((u: string) => u.includes("cva_w")));
  assert.ok(style0.sources["place-labels-terrain"].tiles.every((u: string) => u.includes("cta_w")));

  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  const popover = within(view.getByTestId("map-layers-popover"));
  assert.equal(popover.queryByTestId("toggle-3d-terrain") === null, true);
  const stylesBefore = globe.state.styles.length;

  fireEvent.click(popover.getByTestId("place-labels-option-off"));
  assert.equal(globe.state.layouts["globe-place-labels:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-vector:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-terrain:visibility"], "none");
  assert.equal(globe.state.styles.length, stylesBefore);

  fireEvent.click(popover.getByTestId("place-labels-option-vector"));
  assert.equal(globe.state.layouts["globe-place-labels:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-vector:visibility"], "visible");
  assert.equal(globe.state.layouts["globe-place-labels-terrain:visibility"], "none");
  assert.equal(globe.state.styles.length, stylesBefore);

  fireEvent.click(popover.getByTestId("place-labels-option-terrain"));
  assert.equal(globe.state.layouts["globe-place-labels:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-vector:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-terrain:visibility"], "visible");
  assert.equal(globe.state.styles.length, stylesBefore);

  fireEvent.click(popover.getByTestId("place-labels-option-image"));
  assert.equal(globe.state.layouts["globe-place-labels:visibility"], "visible");
  assert.equal(globe.state.layouts["globe-place-labels-vector:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-terrain:visibility"], "none");
  assert.equal(globe.state.styles.length, stylesBefore);
});

test("3D globe footprints use data-driven colors matching 2D ascending, descending, optical, and selected styles", async () => {
  const globe = fakeRuntime();
  const multiScenes: SceneRow[] = [
    {
      ...scenes[0]!,
      scene_id: "S1A_ASC",
      product_key: "S1A_ASC",
      orbit_direction: "ASCENDING",
    },
    {
      ...scenes[0]!,
      scene_id: "S1B_DESC",
      product_key: "S1B_DESC",
      orbit_direction: "DESCENDING",
    },
    {
      ...scenes[0]!,
      scene_id: "S2A_OPT",
      product_key: "S2A_OPT",
      dataset: "optical.sentinel2.l2a",
      platform: "Sentinel-2A",
      orbit_direction: "DESCENDING",
    },
  ];
  const view = render(<Harness globe={globe} sceneList={multiScenes} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-selected-fill-outline"), true));
  const sceneFill = globe.layers.get("globe-scene-fill");
  const sceneOutline = globe.layers.get("globe-scene-fill-outline");
  const selectedFill = globe.layers.get("globe-selected-fill");
  const selectedOutline = globe.layers.get("globe-selected-fill-outline");
  const selectedHalo = globe.layers.get("globe-selected-halo");
  assert.deepEqual(sceneFill.paint["fill-color"], ["coalesce", ["get", "color"], "#22d3ee"]);
  const baseFillOpacityExpr = [
    "case",
    ["boolean", ["get", "selected"], false],
    0,
    ["boolean", ["get", "isGeneral"], false],
    ["case", ["boolean", ["get", "hovered"], false], 0.14, 0.08],
    0,
  ];
  assert.deepEqual(sceneFill.paint["fill-opacity"], baseFillOpacityExpr);
  const evalExpr = (expr: unknown, props: Record<string, unknown>): unknown => {
    if (!Array.isArray(expr)) return expr;
    const [op, ...args] = expr;
    if (op === "get") return props[String(args[0])];
    if (op === "boolean") return typeof evalExpr(args[0], props) === "boolean" ? evalExpr(args[0], props) : evalExpr(args[1], props);
    if (op === "case") {
      for (let i = 0; i < args.length - 1; i += 2) {
        if (evalExpr(args[i], props)) return evalExpr(args[i + 1], props);
      }
      return evalExpr(args[args.length - 1], props);
    }
    return expr;
  };
  assert.equal(evalExpr(sceneFill.paint["fill-opacity"], { isGeneral: true, selected: true, hovered: false }), 0);
  assert.equal(evalExpr(sceneFill.paint["fill-opacity"], { isGeneral: true, selected: true, hovered: true }), 0);
  assert.equal(evalExpr(sceneFill.paint["fill-opacity"], { isGeneral: true, selected: false, hovered: false }), 0.08);
  assert.equal(evalExpr(sceneFill.paint["fill-opacity"], { isGeneral: true, selected: false, hovered: true }), 0.14);
  assert.equal(evalExpr(sceneFill.paint["fill-opacity"], { isGeneral: false, selected: false, hovered: false }), 0);
  assert.equal(evalExpr(selectedFill.paint["fill-opacity"], { isGeneral: true, selected: true }), 0.14);
  assert.equal(evalExpr(selectedFill.paint["fill-opacity"], { isGeneral: false, selected: true }), 0);
  assert.deepEqual(selectedFill.paint["fill-opacity"], [
    "case",
    ["boolean", ["get", "isGeneral"], false],
    0.14,
    0,
  ]);
  assert.deepEqual(sceneOutline.paint["line-color"], ["coalesce", ["get", "color"], "#22d3ee"]);
  assert.deepEqual(selectedOutline.paint["line-color"], ["coalesce", ["get", "color"], "#22d3ee"]);
  assert.equal(selectedOutline.paint["line-width"], 4.8);
  assert.equal(selectedHalo.paint["line-color"], "#ffffff");
  assert.equal(selectedHalo.paint["line-width"], 9);
  const sceneFeatures = globe.sources.get("globe-scenes").data.features as Array<{ properties: Record<string, unknown> }>;
  const byId = new Map(sceneFeatures.map((f) => [f.properties.sceneId, f.properties]));
  assert.equal(byId.get("S1A_ASC")?.color, "#2563eb");
  assert.equal(byId.get("S1B_DESC")?.color, "#f97316");
  assert.equal(byId.get("S2A_OPT")?.color, "#8b5cf6");
});

test("3D shows a subtle 2D-only hint instead of swipe controls when comparison is active", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} swipeLeftLayer={{ id: "left", label: "Before", url: "data:image/png;base64,AA==", bbox }} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  assert.ok(view.getByTestId("globe-gee-2d-hint"));
  assert.equal(view.queryByTestId("gee-layer-stack-hud"), null);
});

test("expanded attribution opens official engine and provider URLs through the safe external opener", async () => {
  const globe = fakeRuntime();
  const opened: string[] = [];
  const originalOpen = window.open;
  window.open = ((url?: string | URL) => {
    opened.push(String(url));
    return null;
  }) as typeof window.open;
  try {
    const view = render(<Harness globe={globe} layerKey="gaodeMap" />);
    fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
    await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
    const toggle = view.getByRole("button", { name: "地图来源" });
    fireEvent.click(toggle);
    fireEvent.click(view.getByRole("link", { name: "MapLibre" }));
    fireEvent.click(view.getByRole("link", { name: "© Esri" }));
    fireEvent.click(view.getByRole("link", { name: "© 天地图" }));
    fireEvent.click(view.getByRole("link", { name: "© AWS Terrain" }));
    assert.deepEqual(opened, [
      "https://maplibre.org/",
      "https://www.esri.com/",
      "https://lbs.tianditu.gov.cn/",
      "https://registry.opendata.aws/terrain-tiles/",
    ]);
    assert.equal(toggle.getAttribute("aria-expanded"), "true");
  } finally {
    window.open = originalOpen;
  }
});

test("annotation controls are enabled on OSM and locked only for Google Hybrid", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} layerKey="osm" />);
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  const osmPopover = within(view.getByTestId("map-layers-popover"));
  for (const mode of ["off", "image", "vector", "terrain"] as const) {
    assert.equal((osmPopover.getByTestId(`place-labels-option-${mode}`) as HTMLButtonElement).disabled, false);
  }
  view.rerender(<Harness globe={globe} layerKey="googleHybrid" />);
  const hybridPopover = within(view.getByTestId("map-layers-popover"));
  for (const mode of ["off", "image", "vector", "terrain"] as const) {
    assert.equal((hybridPopover.getByTestId(`place-labels-option-${mode}`) as HTMLButtonElement).disabled, true);
  }
});

test("engine auto-resize is disabled for both 2D Leaflet and 3D MapLibre and only fires via deferred controller after settle", async () => {
  const originalResizeObserver = globalThis.ResizeObserver;
  const observers: Array<{ callback: ResizeObserverCallback; targets: Set<Element> }> = [];
  class MockResizeObserver {
    private entry: { callback: ResizeObserverCallback; targets: Set<Element> };
    constructor(callback: ResizeObserverCallback) {
      this.entry = { callback, targets: new Set() };
      observers.push(this.entry);
    }
    observe(target: Element) { this.entry.targets.add(target); }
    unobserve(target: Element) { this.entry.targets.delete(target); }
    disconnect() { this.entry.targets.clear(); }
  }
  globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;

  const originalInvalidateSize = L.Map.prototype.invalidateSize;
  const capturedMaps: L.Map[] = [];
  let leafletInvalidates = 0;
  L.Map.prototype.invalidateSize = function (this: L.Map, ...args: any[]) {
    if (!capturedMaps.includes(this)) capturedMaps.push(this);
    leafletInvalidates += 1;
    return originalInvalidateSize.apply(this, args as any);
  };

  try {
    // 1. 2D Leaflet: trackResize=false, no resize while suspended, flushes once on resume
    const globe = fakeRuntime();
    const view = render(<Harness globe={globe} resizeSuspended />);
    const leafletContainer = view.container.querySelector(".leaflet-container");
    assert.ok(leafletContainer);

    // Trigger resize events while suspended
    leafletInvalidates = 0;
    act(() => {
      for (const observer of observers) {
        if (observer.targets.has(leafletContainer)) {
          observer.callback([], {} as ResizeObserver);
        }
      }
      window.dispatchEvent(new Event("resize"));
      window.dispatchEvent(new Event(MAP_RESIZE_SETTLE_EVENT));
    });
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 180)); });
    assert.equal(leafletInvalidates, 0, "Leaflet must not resize via engine listener or deferred controller while suspended");

    // Unsuspend -> single deferred invalidateSize flush
    view.rerender(<Harness globe={globe} resizeSuspended={false} />);
    await waitFor(() => assert.equal(leafletInvalidates, 1));
    assert.ok(capturedMaps.length > 0);
    assert.equal(capturedMaps[0]!.options.trackResize, false, "Leaflet map must disable engine trackResize");

    // 2. 3D MapLibre: trackResize=false, no resize while suspended, flushes once on resume
    view.rerender(<Harness globe={globe} resizeSuspended />);
    fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
    await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
    assert.equal(globe.state.options[0].trackResize, false, "MapLibre map must disable engine trackResize");

    globe.state.resizes = 0;
    act(() => {
      for (const observer of observers) {
        if (globe.state.container && observer.targets.has(globe.state.container)) {
          observer.callback([], {} as ResizeObserver);
        }
      }
      window.dispatchEvent(new Event("resize"));
      window.dispatchEvent(new Event(MAP_RESIZE_SETTLE_EVENT));
    });
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 180)); });
    assert.equal(globe.state.resizes, 0, "MapLibre must not resize while suspended");

    view.rerender(<Harness globe={globe} resizeSuspended={false} />);
    await waitFor(() => assert.equal(globe.state.resizes, 1));
  } finally {
    globalThis.ResizeObserver = originalResizeObserver;
    L.Map.prototype.invalidateSize = originalInvalidateSize;
  }
});

test("3D scale bar samples ground meters-per-pixel via MapLibre unproject and updates on pitch", async () => {
  const globe = fakeRuntime();
  const worldPxZ5 = 512 * 2 ** 5;
  const degPerPxZ5 = 360 / worldPxZ5;
  let pitchFactor = 1;
  globe.state.unprojectOverride = ([x]) => ({
    lng: (x - 500) * degPerPxZ5 * pitchFactor,
    lat: 0,
  });

  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  assert.ok(globe.state.container);
  Object.defineProperty(globe.state.container!, "clientWidth", { configurable: true, value: 1000 });
  Object.defineProperty(globe.state.container!, "clientHeight", { configurable: true, value: 600 });
  globe.state.center = { lng: 0, lat: 0 };
  globe.state.zoom = 5;

  // Unpitched MapLibre z5 at equator: ~2443.24 m/px -> 200 km (width ~82 px), NOT Leaflet's 256px ~4892 m/px
  act(() => globe.handlers.get("move")?.());
  assert.equal(view.getByTestId("map-scale-bar").textContent, "200 km");
  assert.equal(
    (view.getByTestId("map-scale-bar").querySelector("span:last-child") as HTMLElement).style.width,
    "82px",
  );

  // Pitched camera spreading 2.5x ground meters per screen pixel (~6108 m/px, 88px = 537.5 km) -> 500 km
  pitchFactor = 2.5;
  globe.state.pitch = 60;
  act(() => globe.handlers.get("pitch")?.());
  assert.equal(view.getByTestId("map-scale-bar").textContent, "500 km");
  assert.equal(
    (view.getByTestId("map-scale-bar").querySelector("span:last-child") as HTMLElement).style.width,
    "82px",
  );
});

test("expanded attribution links retain active annotation and terrain providers even when declutter is false", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} declutter={false} layerKey="gaodeMap" />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  fireEvent.click(view.getByRole("button", { name: "地图来源" }));
  assert.ok(view.getByRole("link", { name: "MapLibre" }));
  assert.ok(view.getByRole("link", { name: "© Esri" }));
  assert.ok(view.getByRole("link", { name: "© 天地图" }));
  assert.ok(view.getByRole("link", { name: "© AWS Terrain" }));
});

test("single-item bottom-left legend expands to full label width without truncation and uses max-content tracks", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} sceneList={[]} />);
  const dock = view.getByTestId("map-dock-legend");
  const grid = view.getByTestId("map-dock-legend-grid");
  const items = dock.querySelectorAll(".sp-dock-item");
  assert.equal(items.length, 1);
  assert.equal(items[0]?.textContent?.trim(), "AOI 真实边界");

  // Single-item legend must use max-content track (never grid-cols-1 shrinking to closedW) and never truncate
  assert.ok(grid.className.includes("grid-cols-[max-content]"));
  assert.equal(grid.className.includes("grid-cols-1"), false);
  assert.equal(grid.className.includes("max-w-[min(20rem,100%)]"), false);
  const labelSpan = items[0]!.querySelector("span.whitespace-nowrap");
  assert.ok(labelSpan, "legend label renders with whitespace-nowrap so full label measures untruncated");
  assert.equal(labelSpan!.className.includes("truncate"), false);

  // Simulate realistic DOM measurement (closed trigger ~58px -> closedW=96px, full label grid ~136px -> openW=140px)
  const triggerLeft = view.getByTestId("map-dock-legend-toggle").firstElementChild as HTMLElement;
  Object.defineProperty(triggerLeft, "scrollWidth", { configurable: true, value: 58 });
  Object.defineProperty(grid, "scrollWidth", { configurable: true, value: 136 });
  Object.defineProperty(grid, "scrollHeight", { configurable: true, value: 30 });
  grid.getBoundingClientRect = () => ({ width: 136, height: 30, top: 0, left: 0, bottom: 30, right: 136, x: 0, y: 0, toJSON() {} } as DOMRect);

  fireEvent.click(view.getByTestId("map-dock-legend-toggle"));
  await waitFor(() => {
    assert.equal(dock.getAttribute("data-legend-state"), "open");
    assert.equal(dock.style.getPropertyValue("--sp-dock-closed-w"), "96px");
    assert.equal(dock.style.getPropertyValue("--sp-dock-open-w"), "140px");
  });
});

test("MetricScaleBar renders inside a high-contrast frosted pill matching sibling map chrome in both 2D and 3D", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  const scale2d = view.getByTestId("map-scale-bar");
  for (const token of ["h-7", "rounded-sp-sm", "border", "border-sp-line", "bg-sp-surface/95", "shadow-overlay", "backdrop-blur-md", "text-sp-text", "shrink-0"]) {
    assert.ok(scale2d.className.includes(token), `2D MetricScaleBar missing token ${token}`);
  }
  const attributionBtn = view.getByRole("button", { name: "地图来源" });
  assert.ok(scale2d.compareDocumentPosition(attributionBtn) & Node.DOCUMENT_POSITION_FOLLOWING);

  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globe.layers.has("globe-aoi-fill"), true));
  const scale3d = view.getByTestId("map-scale-bar");
  for (const token of ["h-7", "rounded-sp-sm", "border", "border-sp-line", "bg-sp-surface/95", "shadow-overlay", "backdrop-blur-md", "text-sp-text", "shrink-0"]) {
    assert.ok(scale3d.className.includes(token), `3D MetricScaleBar missing token ${token}`);
  }
});


test("shared map display preferences stay synced across Manual and Agent views while keeping scenes and AOI strictly isolated", async () => {
  const globeManual = fakeRuntime();
  const globeAgent = fakeRuntime();
  const agentAoi = { type: "Polygon", coordinates: [[[120, 22], [121, 22], [121, 23], [120, 23], [120, 22]]] };
  const agentBbox = { west: 120, south: 22, east: 121, north: 23 };
  const agentScenes: SceneRow[] = [{
    ...scenes[0]!,
    scene_id: "agent-only-scene",
    product_key: "agent-only-scene",
    orbit_direction: "DESCENDING",
    footprint_bbox: agentBbox,
    footprint_geojson: agentAoi,
  }];

  function DualViewHost() {
    const [activeView, setActiveView] = useState<"manual" | "agent">("manual");
    const [layerKey, setLayerKey] = useState<MapLayerKey>("arcgisSatellite");
    const [globeMode, setGlobeMode] = useState(false);
    const [terrainEnabled, setTerrainEnabled] = useState(true);
    const [placeLabelMode, setPlaceLabelMode] = useState<PlaceLabelMode>("image");
    const [drawMode, setDrawMode] = useState<WorkbenchDrawMode>("rect");
    const [drawActive, setDrawActive] = useState(false);
    return (
      <div style={{ width: 1000, height: 600 }}>
        <button type="button" data-testid="switch-view" onClick={() => setActiveView((v) => (v === "manual" ? "agent" : "manual"))}>
          switch
        </button>
        {activeView === "manual" ? (
          <WorkbenchMap
            key="manual-map"
            declutter
            chrome="panel"
            bbox={bbox}
            aoiBbox={bbox}
            aoiGeometry={aoi}
            scenes={scenes}
            layerKey={layerKey}
            onLayerChange={setLayerKey}
            globeToggleEnabled
            globeMode={globeMode}
            onGlobeModeChange={setGlobeMode}
            terrainEnabled={terrainEnabled}
            onTerrainEnabledChange={setTerrainEnabled}
            placeLabelMode={placeLabelMode}
            onPlaceLabelModeChange={setPlaceLabelMode}
            tiandituToken="shared-key"
            drawMode={drawMode}
            drawActive={drawActive}
            onDrawModeChange={setDrawMode}
            onDrawActiveChange={setDrawActive}
            onClearLayers={() => {}}
            onRectDraw={() => {}}
            onPolygonDraw={() => {}}
            onPointDraw={() => {}}
            globeRuntimeLoader={async () => globeManual.runtime}
            globeImageLoader={fakeImageLoader}
          />
        ) : (
          <WorkbenchMap
            key="agent-map"
            declutter
            chrome="panel"
            bbox={agentBbox}
            aoiBbox={agentBbox}
            aoiGeometry={agentAoi}
            scenes={agentScenes}
            layerKey={layerKey}
            onLayerChange={setLayerKey}
            globeToggleEnabled
            globeMode={globeMode}
            onGlobeModeChange={setGlobeMode}
            terrainEnabled={terrainEnabled}
            onTerrainEnabledChange={setTerrainEnabled}
            placeLabelMode={placeLabelMode}
            onPlaceLabelModeChange={setPlaceLabelMode}
            tiandituToken="shared-key"
            drawMode={drawMode}
            drawActive={drawActive}
            onDrawModeChange={setDrawMode}
            onDrawActiveChange={setDrawActive}
            onClearLayers={() => {}}
            onRectDraw={() => {}}
            onPolygonDraw={() => {}}
            onPointDraw={() => {}}
            globeRuntimeLoader={async () => globeAgent.runtime}
            globeImageLoader={fakeImageLoader}
          />
        )}
      </div>
    );
  }

  const view = render(<DualViewHost />);
  // In Manual view: switch to 3D, disable terrain, switch place labels to vector (cva)
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(globeManual.layers.has("globe-aoi-fill"), true));
  fireEvent.click(view.getByTestId("camera-dock-terrain"));
  await waitFor(() => assert.equal(globeManual.state.terrain, null));
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(within(view.getByTestId("map-layers-popover")).getByTestId("place-labels-option-vector"));
  assert.equal(globeManual.state.layouts["globe-place-labels-vector:visibility"], "visible");

  // Switch to Agent view: 3D mode, terrain=off, and placeLabelMode=vector are preserved, while Agent keeps its own isolated scenes
  fireEvent.click(view.getByTestId("switch-view"));
  await waitFor(() => assert.equal(globeAgent.layers.has("globe-aoi-fill"), true));
  assert.equal(view.getByTestId("camera-dock-terrain").getAttribute("aria-pressed"), "false");
  assert.equal(globeAgent.state.terrain, null);
  assert.equal(globeAgent.state.layouts["globe-place-labels-vector:visibility"], "visible");
  assert.equal(globeAgent.state.layouts["globe-place-labels:visibility"], "none");
  const agentFeatures = globeAgent.sources.get("globe-scenes").data.features as Array<{ properties: Record<string, unknown> }>;
  assert.deepEqual(agentFeatures.map((f) => f.properties.sceneId), ["agent-only-scene"]);
  assert.equal(agentFeatures[0]?.properties.color, "#f97316");

  // In Agent view: switch place labels to terrain (cta) and re-enable 3D terrain, then return to Manual view
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(within(view.getByTestId("map-layers-popover")).getByTestId("place-labels-option-terrain"));
  assert.equal(globeAgent.state.layouts["globe-place-labels-terrain:visibility"], "visible");
  fireEvent.click(view.getByTestId("camera-dock-terrain"));
  await waitFor(() => assert.deepEqual(globeAgent.state.terrain, { source: "globe-terrain", exaggeration: 1.0 }));

  fireEvent.click(view.getByTestId("switch-view"));
  await waitFor(() => assert.equal(view.getByTestId("camera-dock-terrain").getAttribute("aria-pressed"), "true"));
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  assert.equal(within(view.getByTestId("map-layers-popover")).getByTestId("place-labels-option-terrain").getAttribute("aria-checked"), "true");
  const manualFeatures = globeManual.sources.get("globe-scenes").data.features as Array<{ properties: Record<string, unknown> }>;
  assert.deepEqual(manualFeatures.map((f) => f.properties.sceneId), [sceneKey]);
});

test("DesktopWorkbench and DesktopAgentWorkbench wire shared map display preferences and deferred resize without bridging result data", () => {
  const here = path.dirname(fileURLToPath(import.meta.url));
  const agentSrc = fs.readFileSync(path.join(here, "desktop/DesktopAgentWorkbench.tsx"), "utf8");
  const manualSrc = fs.readFileSync(path.join(here, "desktop/ManualWorkbench.tsx"), "utf8");
  const desktopSrc = fs.readFileSync(path.join(here, "desktop/DesktopWorkbench.tsx"), "utf8");

  const agentMapStart = agentSrc.indexOf("<WorkbenchMap");
  assert.ok(agentMapStart >= 0, "DesktopAgentWorkbench must render WorkbenchMap");
  const agentMapBlock = agentSrc.slice(agentMapStart, agentMapStart + 5000);
  assert.ok(/\bglobeToggleEnabled\b/.test(agentMapBlock), "Agent WorkbenchMap must enable 3D globe toggle");
  assert.ok(/stackPopoverTopClass="top-14"/.test(agentMapBlock), "Agent WorkbenchMap must offset stack popover below top toggle bar");
  assert.ok(/resizeSuspended=\{resizeSuspended \|\| isDraggingSeparator \|\| isDraggingDockSeparator\}/.test(agentMapBlock), "Agent WorkbenchMap must suspend resize while splitters drag");
  assert.ok(/globeMode=\{mapGlobeMode\}/.test(agentMapBlock));
  assert.ok(/terrainEnabled=\{mapTerrainEnabled\}/.test(agentMapBlock));
  assert.ok(/placeLabelMode=\{mapPlaceLabelMode\}/.test(agentMapBlock));

  const manualMapStart = manualSrc.indexOf("<WorkbenchMap");
  assert.ok(manualMapStart >= 0, "ManualWorkbench must render WorkbenchMap");
  const manualMapBlock = manualSrc.slice(manualMapStart, manualMapStart + 2600);
  assert.ok(/\bglobeToggleEnabled\b/.test(manualMapBlock));
  assert.ok(/globeMode=\{mapGlobeMode\}/.test(manualMapBlock));
  assert.ok(/terrainEnabled=\{mapTerrainEnabled\}/.test(manualMapBlock));
  assert.ok(/placeLabelMode=\{mapPlaceLabelMode\}/.test(manualMapBlock));

  // DesktopWorkbench passes shared display preferences to both views while keeping Agent/Manual result datasets isolated
  for (const prop of ["mapGlobeMode={mapGlobeMode}", "mapTerrainEnabled={mapTerrainEnabled}", "mapPlaceLabelMode={mapPlaceLabelMode}"]) {
    const matches = desktopSrc.split(prop).length - 1;
    assert.equal(matches, 2, `DesktopWorkbench must pass ${prop} to both Agent and Manual workbenches`);
  }
});
