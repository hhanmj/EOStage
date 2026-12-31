import { createMapLibreRuntime } from "../test-utils/mapLibreRuntime";
import "../test-utils/setup-dom";
import React, { useState } from "react";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import type { PlaceLabelMode } from "../lib/mapPlaceLabels";
import type { MapLayerKey } from "./WorkbenchMap";
import {
  moveTestLayerByDelta as moveLayerByDelta,
  reorderTestLayer as reorderLayer,
  requestTestZoomToBbox as requestZoomToBbox,
  requestTestZoomToLayer as requestZoomToLayer,
  resetUnifiedTestStore as resetMapLayerStoreForTest,
  setTestGroupVisible as setGroupVisibility,
  setTestLayerOpacity as setLayerOpacity,
  setTestLayerVisibility as setLayerVisibility,
  setTestSwipeState,
  syncTestDerivedLayers as syncDerivedMapLayers,
  upsertTestLayerFromLegacy,
  getTestWorkspace,
} from "../test-utils/unifiedLayerTestHelper";
const resetMapLayerRegistryForTest = () => {};
const resetGeeLayerStoreForTest = () => resetMapLayerStoreForTest();
const registerLayer = (ws: string, raw: Record<string, unknown>, opts?: { autoZoom?: boolean }) =>
  upsertTestLayerFromLegacy(ws, raw, opts);
const registerExternalMapLayer = (ws: string, raw: Record<string, unknown>) =>
  upsertTestLayerFromLegacy(ws, raw);
const pushCloudTestLayer = (
  raw: Record<string, unknown>,
  autoZoomOrWs: boolean | string = true,
  wsArg = "manual",
) => {
  const autoZoom = typeof autoZoomOrWs === "boolean" ? autoZoomOrWs : true;
  const ws = typeof autoZoomOrWs === "string" ? autoZoomOrWs : wsArg;
  return upsertTestLayerFromLegacy(ws, raw, { autoZoom });
};
const updateCloudTestLayer = (
  id: string,
  patch: { tileUrlTemplate?: string; visible?: boolean; opacity?: number },
  ws = "manual",
) => {
  const existing = getTestWorkspace(ws).layersById[id];
  if (!existing) return;
  if (patch.visible !== undefined) setLayerVisibility(ws, id, patch.visible);
  if (patch.opacity !== undefined) setLayerOpacity(ws, id, patch.opacity);
  if (patch.tileUrlTemplate !== undefined) {
    upsertTestLayerFromLegacy(ws, {
      id,
      origin: existing.origin,
      title: existing.title,
      bbox: existing.bbox,
      tileUrlTemplate: patch.tileUrlTemplate,
      visible: existing.style.visible,
      opacity: existing.style.opacity,
    });
  }
};
const zoomTestBbox = (bboxTuple: [number, number, number, number], ws = "manual") =>
  requestZoomToBbox(ws, bboxTuple);
import { configureUiSmoke, isUiSmokeMode, uiSmokeReportForTest } from "../lib/uiSmoke";
import { SWIPE_LEFT_LAYER_ID, SWIPE_RIGHT_LAYER_ID } from "../lib/spatial/maplibreSwipeLayers";
import { makeReconcilerBaseLayerId, makeReconcilerSourceId } from "../lib/spatial/mapLayerReconciler";
import type { Bbox } from "../lib/bridge";
import { act, waitFor, within } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../test-utils/render-harness";
import { computeUnifiedBaseLayerId, computeUnifiedSourceId } from "../lib/spatial/unifiedMapLibreRenderer";
import { WorkbenchMap, resolveEffectiveFocusRequest, type GeodataRasterOverlaySpec, type WorkbenchDrawMode } from "./WorkbenchMap";
import type { InsarMapOverlayBinding } from "./desktop/InsarMapOverlay";
import type { InsarMapOverlayLayer } from "../lib/insarMapOverlay";
import { WorkbenchGlobeMap, ensureAoiOnTop, GLOBE_DRAG_PAN_OPTIONS, loadGlobeImage } from "./WorkbenchGlobeMap";
import {
  AOI_FILL_LAYER_ID,
  AOI_LINE_CASING_LAYER_ID,
  AOI_LINE_LAYER_ID,
  AOI_MIDPOINTS_LAYER_ID,
  AOI_VERTICES_LAYER_ID,
} from "../lib/spatial/aoiDrawController";
import { ANCHOR_AOI_TOP } from "../lib/spatial/mapLayerAnchors";
import { GLOBE_MAP_BEARING_SNAP_DEG, GLOBE_ZOOM_CONFIG } from "../lib/spatial/globeCamera";
import { MAP_RESIZE_SETTLE_EVENT } from "../lib/deferredMapResize";
import type { SceneRow } from "../lib/bridge";
import type { SarProduct } from "../lib/generated/v3-contracts";
import { projectSarProductToScene, sceneProductKey } from "../lib/sarProduct";
import { useWorkbenchMapPreview } from "../hooks/useWorkbenchMapPreview";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "../lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../test-utils/workbenchDesktopBridge";
import { TopCenterToastHost, clearAllTopToastsForTest } from "./ui/TopCenterToast";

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

test.beforeEach(() => { imageInstances.length = 0; resetMapLayerStoreForTest(); });
test.afterEach(() => cleanup());

const fakeRuntime = (styleLoaded = true) => createMapLibreRuntime(styleLoaded, sceneKey);

const overlay: GeodataRasterOverlaySpec = {
  id: "geodata-one", bbox, previewDataUrl: "data:image/png;base64,BB==",
};

function Harness({ globe, token = "initial key", layerKey = "cartoLight", onSelection, currentBbox = bbox, aoiGeometry = aoi, focusBoundsRequest = null, overlayEnabled = true, chrome = "default", declutter = true, imageLoader = fakeImageLoader, swipeLeftLayer = null, swipeRightLayer = null, resizeSuspended = false, sceneList = scenes, pinnedPreviews = [] as any[], placeLabelMode, isVisible = true, insarMapBinding = null }: { globe: ReturnType<typeof fakeRuntime>; token?: string; layerKey?: "cartoLight" | "gaodeMap" | "tiandituVector" | "googleHybrid" | "osm"; onSelection?: (id: string) => void; currentBbox?: typeof bbox; aoiGeometry?: Record<string, unknown>; focusBoundsRequest?: { bbox: Bbox; nonce: number } | null; overlayEnabled?: boolean; chrome?: "default" | "panel"; declutter?: boolean; imageLoader?: (url: string) => Promise<HTMLImageElement>; swipeLeftLayer?: any; swipeRightLayer?: any; resizeSuspended?: boolean; sceneList?: SceneRow[]; pinnedPreviews?: any[]; placeLabelMode?: PlaceLabelMode; isVisible?: boolean; insarMapBinding?: InsarMapOverlayBinding | null }) {
  const [selected, setSelected] = useState<string | null>(sceneKey);
  const [drawMode, setDrawMode] = useState<WorkbenchDrawMode>("rect");
  const [drawActive, setDrawActive] = useState(false);
  const [drawnAoi, setDrawnAoi] = useState<unknown>(null);
  return <div style={{ width: 1000, height: 600 }}>
    <WorkbenchMap
      isVisible={isVisible}
      bbox={currentBbox} aoiBbox={currentBbox} aoiGeometry={aoiGeometry as any} aoiName="Test AOI"
      focusBoundsRequest={focusBoundsRequest}
      scenes={sceneList} selectedSceneId={selected}
      onSceneSelect={(id) => { setSelected(id); onSelection?.(id); }}
      geodataRasterOverlay={overlayEnabled ? overlay : null} pinnedPreviews={pinnedPreviews}
      swipeLeftLayer={swipeLeftLayer} swipeRightLayer={swipeRightLayer}
      chrome={chrome} declutter={declutter}
      layerKey={layerKey} tiandituToken={token} onLayerChange={() => {}} placeLabelMode={placeLabelMode}
      drawMode={drawMode} drawActive={drawActive} onDrawModeChange={setDrawMode} onDrawActiveChange={setDrawActive}
      onClearLayers={() => { setDrawnAoi(null); setDrawActive(false); }}
      onRectDraw={(next) => { setDrawnAoi({ kind: "bbox", bbox: next }); setDrawActive(false); }}
      onPolygonDraw={(ring) => { setDrawnAoi({ kind: "polygon", ring }); setDrawActive(false); }}
      onPointDraw={() => {}}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={imageLoader}
      globeToggleEnabled
      insarMapBinding={insarMapBinding}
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

test("main workbench 2D/3D toggle preserves AOI, footprints, selection and geodata on a single MapLibre instance", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  await waitFor(() => assert.ok(globe.state.map, "2D MapLibre map must mount"));
  assert.equal(view.getByTestId("workbench-maplibre-map").getAttribute("data-map-projection"), "mercator");
  assert.ok(globe.state.styles[0].sources["place-labels"].tiles.every((u: string) => u.includes("cia_w")));
  const toolbar = view.getByTestId("map-toolbar");
  const toggle = view.getByTestId("btn-toggle-map-mode");
  assert.ok(toolbar.contains(toggle));
  assert.equal(toggle.nextElementSibling, view.getByTestId("map-tool-btn-layers"));
  const toolbarIds = () => [...toolbar.querySelectorAll("button")].map((button) => button.getAttribute("data-testid"));
  const toolbarIds2d = toolbarIds();
  assert.equal(toolbarIds2d.length, 7);
  assert.equal(toolbarIds2d.includes("map-tool-btn-edit-vertices"), false);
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
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await waitFor(() => assert.equal(globe.layers.has("globe-selected-fill-outline"), true));
  assert.equal(globe.state.maps, 1, "2D->3D must reuse the single MapLibre instance");
  assert.equal(globe.state.removed, 0);
  assert.deepEqual(toolbarIds(), toolbarIds2d);
  assert.equal(view.queryByTestId("map-tool-btn-toggle-pitch"), null);
  assert.equal(view.queryByTestId("map-tool-btn-reset-north"), null);
  assert.ok(view.getByTestId("globe-camera-dock"));
  await waitFor(() => assert.ok(imageInstances.length >= 1));
  assert.ok(view.getByTestId("map-context-coords").textContent?.includes("· Z"));

  assert.equal((globe.sources.get(computeUnifiedSourceId("aoi:active")) as any).data.features.length, 1);
  assert.equal((globe.sources.get(computeUnifiedSourceId("workbench:scene-footprints")) as any).data.features[0].properties.sceneId, sceneKey);
  assert.equal((globe.sources.get("globe-selected") as any).data.features.length, 1);
  assert.equal(globe.layers.get(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`).paint["fill-color"], "#ffffff");
  assert.equal(globe.layers.get(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-outline`).paint["line-color"], "#ffffff");
  const imageSource = await waitFor(() => {
    const source = [...globe.sources.entries()].find(([id]) => id === computeUnifiedSourceId("geodata:active"))?.[1];
    assert.ok(source);
    return source;
  });
  assert.ok(imageSource.image);
  assert.equal(globe.state.options[0].refreshExpiredTiles, false);
  assert.deepEqual(imageSource.coordinates, [
    [110, 31], [111, 31], [111, 30], [110, 30],
  ]);
  assert.equal(view.container.querySelector(".leaflet-container"), null);

  act(() => globe.emit("click", { point: { x: 500, y: 300 } }));
  await waitFor(() => assert.equal(view.getByTestId("btn-toggle-map-mode").getAttribute("aria-pressed"), "true"));
  fireEvent.mouseEnter(view.getByTestId("btn-toggle-map-mode"));
  assert.equal(view.getByTestId("map-toolbar-fluid-tooltip").getAttribute("data-tooltip-label"), "二维地图");

  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-maplibre-map").getAttribute("data-map-projection"), "mercator"));
  assert.equal(view.getByTestId("btn-toggle-map-mode").getAttribute("aria-pressed"), "false");
  assert.equal(view.queryByTestId("workbench-globe-map"), null);
  assert.equal(view.queryByTestId("globe-camera-dock"), null);
  assert.equal(globe.state.maps, 1, "3D->2D must reuse the single MapLibre instance");
  assert.equal(globe.state.removed, 0);
  assert.equal((globe.sources.get(computeUnifiedSourceId("workbench:scene-footprints")) as any).data.features[0].properties.sceneId, sceneKey);
});

test("style.load syncs AOI, scenes, and images while basemap tiles remain in flight", async () => {
  const globe = fakeRuntime(false);
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  await waitFor(() => assert.equal(globe.layers.has("globe-selected-fill-outline"), true));
  assert.equal(globe.state.map.isStyleLoaded(), false);
  assert.equal((globe.sources.get(computeUnifiedSourceId("aoi:active")) as any).data.features.length, 1);
  assert.equal((globe.sources.get(computeUnifiedSourceId("workbench:scene-footprints")) as any).data.features.length, 1);
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id === computeUnifiedSourceId("geodata:active"))));
  view.rerender(<Harness globe={globe} layerKey="tiandituVector" token="rotated key" />);
  await waitFor(() => assert.equal(globe.state.styles.length, 2));
  assert.equal(globe.state.terrain, null, "terrain stays deferred below GLOBE_TERRAIN_MIN_ZOOM");
  globe.state.zoom = 10;
  act(() => globe.emit("zoomend"));
  await waitFor(() => assert.deepEqual(globe.state.terrain, { source: "globe-terrain", exaggeration: 1.0 }));
  await waitFor(() => assert.equal((globe.sources.get(computeUnifiedSourceId("aoi:active")) as any)?.data.features.length, 1));
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id === computeUnifiedSourceId("geodata:active"))));
  assert.equal(globe.state.map.isStyleLoaded(), false);
});

test("globe hover never reports outer space and off-globe clicks cannot select scenes", async () => {
  const globe = fakeRuntime();
  let selections = 0;
  const view = render(<Harness globe={globe} onSelection={() => { selections += 1; }} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0, "initial globe fitBounds must settle"));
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

test("main globe rebuild forwards rotated credentials and loads Gaode GCJ-02 natively via gcj02://", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} layerKey="tiandituVector" token="initial key" />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  assert.ok(globe.state.styles[0].sources.basemap.tiles.every((url: string) => url.includes("tk=initial%20key")));
  act(() => view.rerender(<Harness globe={globe} token="rotated key" layerKey="tiandituVector" />));
  await waitFor(() => assert.equal(globe.state.styles.length, 2));
  await waitFor(() => assert.equal((globe.sources.get("globe-selected") as any)?.data.features.length, 1));
  const rebuilt = globe.state.styles.at(-1);
  assert.ok(rebuilt.sources.basemap.tiles.every((url: string) => url.includes("tk=rotated%20key")));
  view.rerender(<Harness globe={globe} layerKey="gaodeMap" />);
  await waitFor(() => assert.equal(globe.state.styles.length, 3));
  assert.equal(view.queryByTestId("globe-basemap-fallback-hint"), null, "PR2 supports Gaode natively via gcj02://");
  const gaodeStyle = globe.state.styles.at(-1);
  assert.ok(gaodeStyle.sources.basemap.tiles.every((url: string) => url.startsWith("gcj02://")));
});


test("strict globe runtime survives 2D/3D toggle-off/toggle-on on a single instance without duplicate sources", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id === computeUnifiedSourceId("geodata:active"))));
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-maplibre-map").getAttribute("data-map-projection"), "mercator"));
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id === computeUnifiedSourceId("geodata:active"))));
  assert.equal(globe.state.maps, 1);
  assert.equal(globe.state.removed, 0);
});

test("removing a geodata overlay removes both its globe layer and source", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  await waitFor(() => assert.ok([...globe.sources.keys()].some((id) => id === computeUnifiedSourceId("geodata:active"))));
  view.rerender(<Harness globe={globe} overlayEnabled={false} />);
  await waitFor(() => assert.equal([...globe.sources.keys()].some((id) => id === computeUnifiedSourceId("geodata:active")), false));
  assert.equal([...globe.layers.keys()].some((id) => id === computeUnifiedSourceId("geodata:active")), false);
});

test("changing AOI in 3D refits the globe camera", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  await waitFor(() => assert.ok(globe.state.fits.length > 0));
  const nextBbox = { west: 110, south: 30, east: 118, north: 32 };
  view.rerender(<Harness globe={globe} currentBbox={nextBbox} />);
  await waitFor(() => assert.deepEqual(globe.state.fits.at(-1).bounds, [[110, 30], [118, 32]]));
});

test("invalid AOI bounds do not move the globe camera", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0));
  await act(async () => {});
  const fits = globe.state.fits.length;
  view.rerender(<Harness globe={globe} currentBbox={{ west: 118, south: 32, east: 110, north: 30 }} />);
  await act(async () => {});
  assert.equal(globe.state.fits.length, fits);
});

test("3D keeps toolbar zoom working and unified bottom-right attribution without engine controls", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} chrome="panel" declutter layerKey="gaodeMap" />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0, "initial globe fitBounds must settle"));
  await act(async () => {});
  const zoomIn = view.getByTestId("map-tool-btn-zoom-in") as HTMLButtonElement;
  const zoomOut = view.getByTestId("map-tool-btn-zoom-out") as HTMLButtonElement;
  assert.equal(zoomIn.disabled, false);
  assert.equal(zoomOut.disabled, false);
  const initialZoom = globe.state.zoom;
  fireEvent.click(zoomIn);
  assert.equal(globe.state.zoom, initialZoom + GLOBE_ZOOM_CONFIG.buttonStep);
  assert.equal(globe.state.eases.at(-1)?.duration, GLOBE_ZOOM_CONFIG.buttonDurationMs);
  fireEvent.click(zoomOut);
  assert.equal(globe.state.zoom, initialZoom);
  assert.equal(globe.state.options[0].attributionControl, false);
  assert.equal(globe.state.controls, 0);
  const attribution = view.getByRole("button", { name: "地图来源" });
  assert.ok(attribution.closest(".right-3"));
  fireEvent.click(attribution);
  assert.ok(view.getByText("MapLibre"));
  assert.ok(view.getByText("MapLibre").parentElement?.textContent?.includes("高德地图"));
  assert.equal(view.queryByText("Leaflet"), null);
  assert.equal(view.queryByTestId("globe-basemap-fallback-hint"), null);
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
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  await waitFor(() => assert.equal(typeof resolveImage, "function"));
  view.rerender(<Harness globe={globe} overlayEnabled={false} imageLoader={imageLoader} />);
  await act(async () => { resolveImage({} as HTMLImageElement); });
  assert.equal([...globe.sources.keys()].some((id) => id === computeUnifiedSourceId("geodata:active")), false);
});


test("3D rectangle drawing commits a WGS84 bbox and ignores outer-space pointer events", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  assert.equal((view.getByTestId("map-tool-btn-draw-rect") as HTMLButtonElement).disabled, false);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-rect"));
  globe.state.pitch = 55;
  act(() => globe.emit("pitch"));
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
    globe.emit("mousedown", { point: { x: 200, y: 50 } });
    globe.emit("mouseup", { point: { x: 200, y: 50 } });
  });
  assert.equal(view.getByTestId("drawn-aoi").textContent, "null");
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  act(() => globe.emit("mousedown", { point: { x: 110, y: 30 }, preventDefault() {} }));
  act(() => globe.emit("mousemove", { point: { x: 118, y: 32 } }));
  assert.equal((globe.sources.get("aoi") as any).data.features[0].geometry.type, "Polygon");
  act(() => globe.state.canvasContainer.dispatchEvent(new window.MouseEvent("pointerup", { bubbles: true })));
  assert.equal(view.getByTestId("drawn-aoi").textContent, "null");
  act(() => globe.emit("mouseup", { point: { x: 118, y: 32 } }));
  assert.deepEqual(JSON.parse(view.getByTestId("drawn-aoi").textContent || "null"), {
    kind: "bbox", bbox: { west: 110, east: 118, south: 30, north: 32, crs: "EPSG:4326" },
  });
  assert.equal(globe.state.dragPan, true);
  assert.deepEqual(globe.state.dragPanEnableOptions.at(-1), GLOBE_DRAG_PAN_OPTIONS);
  assert.equal((globe.sources.get("aoi") as any).data.features.length, 0);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-rect"));
  act(() => globe.emit("mousedown", { point: { x: 110, y: 30 }, preventDefault() {} }));
  act(() => globe.emit("mousemove", { point: { x: 118, y: 32 } }));
  act(() => window.dispatchEvent(new window.MouseEvent("pointerup", { bubbles: true })));
  assert.equal((globe.sources.get("aoi") as any).data.features.length, 0);
});

test("3D polygon drawing commits a closed GeoJSON ring and ignores outer-space clicks", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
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
  act(() => globe.emit("click", { point: { x: 200, y: 50 }, originalEvent: { detail: 1 } }));
  assert.equal((globe.sources.get("aoi") as any).data.features.length, 0);
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  let doubleClickPrevented = false;
  act(() => {
    for (const point of [{ x: 110, y: 30 }, { x: 118, y: 30 }, { x: 118, y: 32 }, { x: 110, y: 32 }]) {
      globe.emit("click", { point, originalEvent: { detail: 1 } });
    }
    globe.emit("dblclick", { point: { x: 110, y: 32 }, originalEvent: { detail: 2 }, preventDefault() { doubleClickPrevented = true; } });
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
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  assert.equal((view.getByTestId("map-tool-btn-clear") as HTMLButtonElement).disabled, false);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-polygon"));
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  act(() => {
    globe.emit("click", { point: { x: 110, y: 30 }, originalEvent: { detail: 1 } });
    globe.emit("click", { point: { x: 118, y: 30 }, originalEvent: { detail: 1 } });
  });
  assert.ok((globe.sources.get("aoi") as any).data.features.length > 0);
  fireEvent.click(view.getByTestId("map-tool-btn-clear"));
  assert.equal(view.getByTestId("drawn-aoi").textContent, "null");
  assert.equal(view.getByTestId("drawn-aoi").getAttribute("data-draw-active"), "false");
  assert.equal((globe.sources.get("aoi") as any).data.features.length, 0);
  assert.equal(globe.state.dragPan, true);
});


test("3D polygon Enter finishes and Escape cancels while restoring map interaction", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0, "initial globe fitBounds must settle"));
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  fireEvent.click(view.getByTestId("map-tool-btn-draw-polygon"));
  act(() => {
    for (const point of [{ x: 110, y: 30 }, { x: 118, y: 30 }, { x: 118, y: 32 }]) {
      globe.emit("click", { point, originalEvent: { detail: 1 } });
    }
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter" }));
  });
  assert.equal(JSON.parse(view.getByTestId("drawn-aoi").textContent || "null").kind, "polygon");
  assert.equal(globe.state.dragPan, true);
  fireEvent.click(view.getByTestId("map-tool-btn-draw-polygon"));
  act(() => {
    globe.emit("click", { point: { x: 110, y: 30 }, originalEvent: { detail: 1 } });
    globe.emit("click", { point: { x: 118, y: 30 }, originalEvent: { detail: 1 } });
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
  });
  assert.equal(view.getByTestId("drawn-aoi").getAttribute("data-draw-active"), "false");
  assert.equal((globe.sources.get("aoi") as any).data.features.length, 0);
  assert.equal(globe.state.dragPan, true);
});

test("hidden workbench ignores polygon and rectangle keyboard/pointer completion", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };

  fireEvent.click(view.getByTestId("map-tool-btn-draw-polygon"));
  act(() => {
    for (const point of [{ x: 110, y: 30 }, { x: 118, y: 30 }, { x: 118, y: 32 }]) {
      globe.emit("click", { point, originalEvent: { detail: 1 } });
    }
  });
  assert.ok((globe.sources.get("aoi") as any).data.features.length > 0);
  view.rerender(<Harness globe={globe} isVisible={false} />);
  const hiddenPolygonPreviewCount = (globe.sources.get("aoi") as any).data.features.length;
  act(() => window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter" })));
  assert.equal(view.getByTestId("drawn-aoi").textContent, "null");
  assert.equal((globe.sources.get("aoi") as any).data.features.length, hiddenPolygonPreviewCount);

  view.rerender(<Harness globe={globe} isVisible />);
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  fireEvent.click(view.getByTestId("map-tool-btn-draw-rect"));
  act(() => globe.emit("mousedown", { point: { x: 110, y: 30 }, preventDefault() {} }));
  act(() => globe.emit("mousemove", { point: { x: 118, y: 32 } }));
  view.rerender(<Harness globe={globe} isVisible={false} />);
  act(() => window.dispatchEvent(new window.MouseEvent("pointerup", { bubbles: true })));
  act(() => window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" })));
  assert.equal(view.getByTestId("drawn-aoi").textContent, "null");
});

test("switching modes mid-draw restores interactions and stays on a single instance without a stale preview", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  fireEvent.click(view.getByTestId("map-tool-btn-draw-rect"));
  globe.state.map._camera = { projectedCamera: { projection: "globe", globeness: 0 } };
  act(() => globe.emit("mousedown", { point: { x: 110, y: 30 }, preventDefault() {} }));
  assert.equal(globe.state.dragPan, false);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-maplibre-map").getAttribute("data-map-projection"), "mercator"));
  assert.equal(globe.state.dragPan, true);
  assert.equal(view.getByTestId("drawn-aoi").getAttribute("data-draw-active"), "false");
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  assert.equal(globe.state.maps, 1);
  await waitFor(() => assert.equal((globe.sources.get("aoi") as any)?.data.features.length, 0));
});

test("3D terrain source activates by default and toggles off from the layer switcher", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  // The constructor fits first. Wait for the post-style workbench fit before simulating user zoom.
  await waitFor(() => assert.ok(globe.state.fits.some(({ options }) => options.padding?.left > 0)));
  assert.equal(globe.state.terrain, null, "terrain must respect GLOBE_TERRAIN_MIN_ZOOM = 9 at low zoom");
  globe.state.zoom = 10;
  act(() => globe.emit("zoomend"));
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
  assert.ok(view.getByTestId("gis-layer-manager").className.includes("max-h-"));
});

test("3D tilt and compass controls animate pitch, auto-hide at north-up flat view, and reset north", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await act(async () => {});
  const tilt = view.getByTestId("camera-dock-tilt");
  // Hidden at north-up flat view (bearing=0, pitch=0) for zero visual clutter
  assert.equal(view.queryByTestId("camera-dock-compass"), null);
  assert.ok(view.getByTestId("globe-camera-dock").className.includes("right-3"));
  assert.ok(view.getByTestId("globe-camera-dock").className.includes("bottom-16"));
  assert.equal(view.getByTestId("map-toolbar").contains(tilt), false);
  assert.ok(view.getByTestId("tilt-perspective-icon"));
  assert.equal(tilt.textContent, "");
  assert.equal(tilt.getAttribute("aria-label"), "倾斜视图");
  assert.equal(view.getByTestId("btn-toggle-map-mode").nextElementSibling, view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(tilt);
  assert.deepEqual(globe.state.eases.at(-1), { pitch: 55, duration: 380 });
  assert.equal(tilt.getAttribute("aria-pressed"), "true");
  assert.equal(tilt.getAttribute("aria-label"), "垂直俯视");
  // Tilting in 3D reveals the compass button
  assert.ok(view.getByTestId("camera-dock-compass"));
  fireEvent.click(tilt);
  assert.deepEqual(globe.state.eases.at(-1), { pitch: 0, duration: 380 });
  // Returning flat & north-up hides the compass again
  assert.equal(view.queryByTestId("camera-dock-compass"), null);
  // Small noise <= 0.5 deg stays hidden
  act(() => {
    globe.state.bearing = 0.4;
    globe.handlers.get("rotate")?.();
  });
  assert.equal(view.queryByTestId("camera-dock-compass"), null);
  // Rotating past 0.5 deg reveals compass with live -bearing needle rotation
  act(() => {
    globe.state.bearing = 37;
    globe.handlers.get("rotate")?.();
  });
  const compass = view.getByTestId("camera-dock-compass");
  assert.equal(view.getByTestId("map-toolbar").contains(compass), false);
  assert.equal(compass.getAttribute("aria-label"), "回正北方向");
  assert.equal(compass.getAttribute("title"), "回正北方向");
  assert.equal(compass.querySelector("svg")?.style.transform, "rotate(-37deg)");
  assert.deepEqual([...compass.querySelectorAll("path")].map((path) => path.getAttribute("fill")), ["var(--sp-compass-north)", "var(--sp-compass-south)"]);
  assert.deepEqual([...compass.querySelectorAll("path")].map((path) => (path as SVGPathElement).style.fill), ["var(--sp-compass-north)", "var(--sp-compass-south)"]);
  assert.equal(compass.querySelector("circle")?.getAttribute("fill"), "var(--sp-compass-pivot)");
  assert.equal((compass.querySelector("circle") as SVGCircleElement).style.fill, "var(--sp-compass-pivot)");
  // Verify dual-theme CSS tokens meet WCAG 1.4.11 (>= 3:1) in both Light (#ffffff) and Dark (#181818 / #232323)
  const cssPath = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../index.css");
  const cssText = fs.readFileSync(cssPath, "utf8");
  const hexLuminance = (hex: string) => {
    const rgb = [1, 3, 5].map((i) => {
      const c = Number.parseInt(hex.slice(i, i + 2), 16) / 255;
      return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * rgb[0]! + 0.7152 * rgb[1]! + 0.0722 * rgb[2]!;
  };
  const contrast = (a: string, b: string) => {
    const [hi, lo] = [hexLuminance(a), hexLuminance(b)].sort((x, y) => y - x);
    return (hi! + 0.05) / (lo! + 0.05);
  };
  assert.match(cssText, /--sp-compass-north:\s*#dc2626/);
  assert.match(cssText, /--sp-compass-south:\s*#64748b/);
  assert.match(cssText, /--sp-compass-pivot:\s*#0f172a/);
  assert.match(cssText, /--sp-compass-north:\s*#ef4444/);
  assert.match(cssText, /--sp-compass-south:\s*#94a3b8/);
  assert.match(cssText, /--sp-compass-pivot:\s*#e2e8f0/);
  for (const fg of ["#dc2626", "#64748b", "#0f172a"]) {
    assert.ok(contrast(fg, "#ffffff") >= 3, `Light contrast of ${fg} on #ffffff must be >= 3:1`);
  }
  for (const fg of ["#ef4444", "#94a3b8", "#e2e8f0"]) {
    assert.ok(contrast(fg, "#181818") >= 3, `Dark contrast of ${fg} on #181818 must be >= 3:1`);
    assert.ok(contrast(fg, "#232323") >= 3, `Dark contrast of ${fg} on #232323 must be >= 3:1`);
  }
  assert.ok(compass.className.includes("bg-sp-surface"));
  assert.ok(compass.className.includes("hover:bg-sp-surface-muted"));
  assert.ok(compass.className.includes("active:bg-sp-surface"));
  assert.ok(compass.className.includes("focus:bg-sp-surface"));
  assert.ok(compass.className.includes("focus-visible:bg-sp-surface"));
  assert.equal(compass.className.includes("hover:bg-sp-hover"), false);
  assert.equal(compass.className.includes("bg-transparent"), false);
  assert.ok(compass.parentElement?.className.includes("bg-sp-surface"));
  // Live subsequent heading updates rotate the needle directly via ref
  act(() => {
    globe.state.bearing = -22;
    globe.handlers.get("rotate")?.();
  });
  assert.equal(compass.querySelector("svg")?.style.transform, "rotate(22deg)");
  fireEvent.mouseEnter(compass);
  fireEvent.mouseDown(compass);
  compass.focus();
  fireEvent.click(compass);
  fireEvent.mouseUp(compass);
  assert.deepEqual(globe.state.eases.at(-1), { bearing: 0, pitch: 0, duration: 250 });
  assert.equal(globe.state.bearing, 0);
  assert.equal(globe.state.pitch, 0);
  // Settled back at north-up flat view -> compass auto-hides
  assert.equal(view.queryByTestId("camera-dock-compass"), null);
});


test("middle-mouse and modified-left drag orbit directly with jumpTo and no release drift", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  let middlePrevented = false;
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
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  const labels = globe.state.styles[0].layers.find((layer: any) => layer.id === "globe-place-labels");
  assert.equal(labels.layout.visibility, "none");
});


test("3D right-click opens the shared coordinate menu and ignores outer space", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0, "initial globe fitBounds must settle"));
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


test("basemap / tiles / PMTiles / token controls stay collapsed by default in the layers popover", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} token="" />);
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  const popover = within(view.getByTestId("map-layers-popover"));

  // The popover opens laser-focused on the active map-layer stack.
  assert.ok(popover.getByTestId("gis-layer-manager"));
  const toggle = popover.getByTestId("gis-basemap-tiles-toggle");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.ok(popover.getByTestId("gis-basemap-tiles-summary"));
  assert.equal(popover.queryByTestId("gis-basemap-tiles-body"), null);
  assert.equal(popover.queryByRole("radiogroup", { name: "底图" }), null);
  assert.equal(popover.queryByTestId("gis-place-labels-control"), null);
  assert.equal(popover.queryByTestId("map-open-tile-download-workbench-btn"), null);
  // Collapsed basemap section must not leak the orange token warning.
  assert.equal(popover.queryByText(/公开共享 Key/), null);

  fireEvent.click(toggle);
  assert.equal(popover.getByTestId("gis-basemap-tiles-toggle").getAttribute("aria-expanded"), "true");
  assert.ok(popover.getByRole("radiogroup", { name: "底图" }));
  assert.ok(popover.getByTestId("gis-place-labels-control"));
  assert.ok(popover.getByTestId("map-open-tile-download-workbench-btn"));
  // Owner copy fix: the long EOX label is shortened so it fits the 2-column grid.
  assert.ok(popover.getByText("EOX Sentinel-2"));
  assert.equal(popover.queryByText(/EOX Sentinel-2 无云合成/), null);
  assert.ok(popover.getByText(/公开共享 Key/));
});

test("Tianditu shared-key warning hides for a non-Tianditu basemap with place labels off", () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} token="" placeLabelMode="off" />);
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(view.getByTestId("gis-basemap-tiles-toggle"));
  const popover = within(view.getByTestId("map-layers-popover"));
  assert.ok(popover.getByTestId("gis-basemap-tiles-body"));
  assert.equal(popover.queryByText(/公开共享 Key/), null);
});

test("Tianditu 4-mode place-labels control switches off/cia/cva/cta in both 2D and 3D without rebuilding 3D style", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  // 2D mode: verify default cia_w tile layer and switching to cva_w, cta_w, off
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(view.getByTestId("gis-basemap-tiles-toggle"));
  const popover2d = within(view.getByTestId("map-layers-popover"));
  assert.equal(popover2d.queryByRole("checkbox") === null, true, "duplicate annotation checkboxes must be removed");
  const radioGroup = popover2d.getByRole("radiogroup", { name: "地名注记" });
  assert.ok(radioGroup.className.includes("!flex"));
  assert.ok(radioGroup.className.includes("w-full"));
  for (const mode of ["off", "image", "vector", "terrain"] as const) {
    const pill = popover2d.getByTestId(`gis-place-labels-option-${mode}`);
    assert.ok(pill.className.includes("flex-1"), `place-labels pill ${mode} must flex evenly across full width`);
  }
  assert.equal(popover2d.getByTestId("gis-place-labels-option-image").getAttribute("aria-checked"), "true");
  const hasLeafletTile = (needle: string) =>
    [...view.container.querySelectorAll("img.leaflet-tile")].some((img) => img.getAttribute("src")?.includes(needle));
  // Switch to vector (cva), terrain (cta), off, then back to image (cia) in 2D
  fireEvent.click(popover2d.getByTestId("gis-place-labels-option-vector"));
  assert.equal(popover2d.getByTestId("gis-place-labels-option-vector").getAttribute("aria-checked"), "true");
  assert.equal(popover2d.getByTestId("gis-place-labels-option-image").getAttribute("aria-checked"), "false");
  fireEvent.click(popover2d.getByTestId("gis-place-labels-option-terrain"));
  assert.equal(popover2d.getByTestId("gis-place-labels-option-terrain").getAttribute("aria-checked"), "true");
  fireEvent.click(popover2d.getByTestId("gis-place-labels-option-off"));
  assert.equal(popover2d.getByTestId("gis-place-labels-option-off").getAttribute("aria-checked"), "true");
  assert.equal(hasLeafletTile("cia_w"), false);
  assert.equal(hasLeafletTile("cva_w"), false);
  assert.equal(hasLeafletTile("cta_w"), false);
  fireEvent.click(popover2d.getByTestId("gis-place-labels-option-image"));
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));

  // Switch to 3D mode: verify all 3 sources exist and switching off/image/vector/terrain updates visibility without rebuilding style
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  const style0 = globe.state.styles[0];
  assert.ok(style0.sources["place-labels"].tiles.every((u: string) => u.includes("cia_w")));
  assert.ok(style0.sources["place-labels-vector"].tiles.every((u: string) => u.includes("cva_w")));
  assert.ok(style0.sources["place-labels-terrain"].tiles.every((u: string) => u.includes("cta_w")));

  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(view.getByTestId("gis-basemap-tiles-toggle"));
  const popover = within(view.getByTestId("map-layers-popover"));
  const labels = popover.getByTestId("gis-place-labels-option-image");
  const stylesBefore = globe.state.styles.length;

  fireEvent.click(popover.getByTestId("gis-place-labels-option-off"));
  assert.equal(globe.state.layouts["globe-place-labels:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-vector:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-terrain:visibility"], "none");
  assert.equal(globe.state.styles.length, stylesBefore);

  fireEvent.click(popover.getByTestId("gis-place-labels-option-vector"));
  assert.equal(globe.state.layouts["globe-place-labels:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-vector:visibility"], "visible");
  assert.equal(globe.state.layouts["globe-place-labels-terrain:visibility"], "none");
  assert.equal(globe.state.styles.length, stylesBefore);

  fireEvent.click(popover.getByTestId("gis-place-labels-option-terrain"));
  assert.equal(globe.state.layouts["globe-place-labels:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-vector:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-terrain:visibility"], "visible");
  assert.equal(globe.state.styles.length, stylesBefore);

  fireEvent.click(popover.getByTestId("gis-place-labels-option-image"));
  assert.equal(globe.state.layouts["globe-place-labels:visibility"], "visible");
  assert.equal(globe.state.layouts["globe-place-labels-vector:visibility"], "none");
  assert.equal(globe.state.layouts["globe-place-labels-terrain:visibility"], "none");
  assert.equal(globe.state.styles.length, stylesBefore);

  // World boundary (ibo_w) source is mounted and toggles visibility independently without rebuilding style
  assert.ok(style0.sources["world-boundary"].tiles.every((u: string) => u.includes("/ibo_w/wmts")));
  const boundaryToggle = popover.getByTestId("gis-world-boundary-toggle");
  assert.equal(boundaryToggle.getAttribute("aria-checked"), "false");
  assert.equal(globe.state.layouts["globe-world-boundary:visibility"], "none");

  fireEvent.click(boundaryToggle);
  assert.equal(boundaryToggle.getAttribute("aria-checked"), "true");
  assert.equal(globe.state.layouts["globe-world-boundary:visibility"], "visible");
  assert.equal(globe.state.styles.length, stylesBefore);

  fireEvent.click(boundaryToggle);
  assert.equal(boundaryToggle.getAttribute("aria-checked"), "false");
  assert.equal(globe.state.layouts["globe-world-boundary:visibility"], "none");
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
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  await waitFor(() => assert.equal(globe.layers.has("globe-selected-fill-outline"), true));
  const sceneFill = globe.layers.get(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`);
  const sceneOutline = globe.layers.get(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-line`);
  const selectedFill = globe.layers.get("globe-selected-fill");
  const selectedOutline = globe.layers.get("globe-selected-fill-outline");
  const selectedHalo = globe.layers.get("globe-selected-halo");
  assert.equal(sceneFill.paint["fill-color"], "#38bdf8");
  // All footprints (SAR, optical, and general/cyan datasets like Sentinel-5P/WorldCover) render as 0-fill pure wireframes.
  assert.equal(sceneFill.paint["fill-opacity"], 0);
  assert.ok(Array.isArray(sceneOutline.paint["line-color"]));
  const sceneFeatures = globe.sources.get(computeUnifiedSourceId("workbench:scene-footprints")).data.features as Array<{ properties: Record<string, unknown> }>;
  const byId = new Map(sceneFeatures.map((f) => [f.properties.sceneId, f.properties]));
  assert.equal(byId.get("S1A_ASC")?.color, "#2563eb");
  assert.equal(byId.get("S1B_DESC")?.color, "#f97316");
  assert.equal(byId.get("S2A_OPT")?.color, "#8b5cf6");
});

test("3D supports WebGL scissor swipe controls alongside 2D without a 2D-only fallback hint", async () => {
  const globe = fakeRuntime();
  const view = render(
    <Harness
      globe={globe}
      swipeLeftLayer={{ id: "left", title: "Before", previewDataUrl: "data:image/png;base64,AA==", bbox }}
      swipeRightLayer={{ id: "right", title: "After", previewDataUrl: "data:image/png;base64,BB==", bbox }}
    />,
  );
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  assert.equal(view.queryByTestId("globe-gee-2d-hint"), null);
  assert.ok(view.getByTestId("map-swipe-compare-hud"));
  assert.ok(view.getByTestId("map-swipe-divider"));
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
    await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
    const toggle = view.getByRole("button", { name: "地图来源" });
    fireEvent.click(toggle);
    fireEvent.click(view.getByRole("link", { name: "MapLibre" }));
    fireEvent.click(view.getByRole("link", { name: "© 高德地图" }));
    fireEvent.click(view.getByRole("link", { name: "© 天地图" }));
    fireEvent.click(view.getByRole("link", { name: "© AWS Terrain" }));
    assert.deepEqual(opened, [
      "https://maplibre.org/",
      "https://www.amap.com/",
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
  fireEvent.click(view.getByTestId("gis-basemap-tiles-toggle"));
  const labels = within(view.getByTestId("map-layers-popover")).getByTestId("gis-place-labels-option-image");
  assert.equal((labels as HTMLButtonElement).disabled, false);
  view.rerender(<Harness globe={globe} layerKey="googleHybrid" />);
  const hybridLabels = within(view.getByTestId("map-layers-popover")).getByTestId("gis-place-labels-option-image");
  assert.equal((hybridLabels as HTMLButtonElement).disabled, true);
});

test("declarative external overlays mount in the live 3D MapLibre renderer", async () => {
  resetMapLayerStoreForTest();
  registerExternalMapLayer("manual", {
    id: "insar:los-velocity",
    providerId: "insar-velocity-plugin",
    kind: "external_raster",
    title: "InSAR LOS Velocity",
    persistence: "persistent",
    opacity: 0.75,
    legend: { continuous: { min: -40, max: 40, unit: "mm/yr", palette: ["#b91c1c", "#f8fafc", "#1d4ed8"] } },
    source: { bbox: bbox, imageUrl: "data:image/png;base64,AA==", maxZoom: 16 },
  });
  registerExternalMapLayer("manual", {
    id: "insar:coherence",
    providerId: "insar-coherence-plugin",
    kind: "external_vector",
    title: "InSAR Coherence",
    persistence: "persistent",
    opacity: 0.9,
    legend: { items: [{ label: "Coherence", color: "#1d4ed8" }] },
    source: { bbox, geojson: { type: "FeatureCollection", features: [] } },
  });
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("insar:coherence")}-fill`)));
  assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("insar:coherence")}-line`));
  assert.ok(Array.from(globe.layers.keys()).some((id) => id === computeUnifiedBaseLayerId("insar:los-velocity")));
  const rasterLayer = globe.layers.get(computeUnifiedBaseLayerId("insar:los-velocity"));
  assert.equal((rasterLayer as any).paint["raster-opacity"], 0.75);
});

test("3D overlay array follows the live store reorder (preview above geodata after reorder)", async () => {
  resetMapLayerStoreForTest();
  const globe = fakeRuntime();
  const view = render(<Harness
    globe={globe}
    pinnedPreviews={[{
      sceneId: "s1",
      identity: "preview-1",
      productKey: "s1",
      url: "data:image/png;base64,AA==",
      tileLayer: null,
      bbox,
      footprintGeojson: null,
      message: "",
    }]}
  />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));  await waitFor(() => assert.ok(globe.sources.has(computeUnifiedSourceId("aoi:active"))));
  const orderBefore = [...globe.state.layerOrder];
  const geodataLayer = orderBefore.find((id) => id === computeUnifiedBaseLayerId("geodata:active"))!;
  const previewLayer = orderBefore.find((id) => id.startsWith("eostage-uni-lyr-preview_"))!;
  const initiallyBelow = orderBefore.indexOf(geodataLayer) < orderBefore.indexOf(previewLayer);
  assert.ok(orderBefore.indexOf(geodataLayer) >= 0 && orderBefore.indexOf(previewLayer) >= 0);
  await act(async () => {
    moveLayerByDelta("manual", "geodata:active", initiallyBelow ? -1 : 1);
  });
  await waitFor(() => {
    const g = globe.state.layerOrder.find((id) => id === computeUnifiedBaseLayerId("geodata:active"))!;
    const p = globe.state.layerOrder.find((id) => id.startsWith("eostage-uni-lyr-preview_"))!;
    const aoiIdx = globe.state.layerOrder.indexOf(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`);
    assert.ok(g && p, "both image overlays must exist");
    if (initiallyBelow) {
      assert.ok(globe.state.layerOrder.indexOf(p) < globe.state.layerOrder.indexOf(g),
        "order must invert after reorder");
    } else {
      assert.ok(globe.state.layerOrder.indexOf(g) < globe.state.layerOrder.indexOf(p),
        "order must invert after reorder");
    }
    assert.ok(globe.state.layerOrder.indexOf(g) < aoiIdx, "imagery must stay beneath AOI");
    assert.ok(globe.state.layerOrder.indexOf(p) < aoiIdx, "imagery must stay beneath AOI");
  });
});

test("newer panel Zoom-to-Layer request wins over an older parent request in 3D", async () => {
  resetMapLayerStoreForTest();
  const globe = fakeRuntime();
  const parentBbox = { west: 100, south: 20, east: 101, north: 21, crs: "EPSG:4326" } as Bbox;
  const view: any = render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchMap
        declutter
        chrome="panel"
        bbox={bbox}
        aoiBbox={bbox}
        aoiName="AOI"
        scenes={[]}
        layerKey="osm"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={fakeImageLoader}
        globeToggleEnabled
        pinnedPreviews={[{
          sceneId: "s1",
          identity: "preview-1",
          productKey: "s1",
          url: "data:image/png;base64,AA==",
          tileLayer: null,
          bbox: { west: 110.5, south: 30.5, east: 110.9, north: 30.9, crs: "EPSG:4326" } as Bbox,
          footprintGeojson: null,
          message: "",
        }]}
        focusBoundsRequest={{ bbox: parentBbox, nonce: 100 }}
      />
    </div>,
  );
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  // Older parent request (nonce 1) is superseded by the newer panel zoom (nonce 2)
  requestZoomToLayer("manual", "preview:preview-1");
  await waitFor(() => {
    const panelFit = globe.state.fits.find((fit) =>
      JSON.stringify(fit?.bounds) === JSON.stringify([[110.5, 30.5], [110.9, 30.9]]));
    assert.ok(panelFit, "newer panel Zoom-to-Layer request must win in 3D");
  });
});

test("resolveEffectiveFocusRequest lets the newer Zoom-to-Layer request always win", () => {
  const older = { bbox: { west: 100, south: 20, east: 101, north: 21, crs: "EPSG:4326" } as Bbox, nonce: 1 };
  const newer = { bbox: { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" } as Bbox, nonce: 5 };
  assert.equal(resolveEffectiveFocusRequest([older]), older);
  assert.equal(resolveEffectiveFocusRequest([older, newer]), newer);
  assert.equal(resolveEffectiveFocusRequest([newer, older]), newer);
  assert.equal(resolveEffectiveFocusRequest([]), null);
});

test("3D external vectors hide/remove cleanly and update opacity/GeoJSON", async () => {
  resetMapLayerStoreForTest();
  registerExternalMapLayer("manual", {
    id: "insar:coherence",
    providerId: "insar-coherence-plugin",
    kind: "external_vector",
    title: "InSAR Coherence",
    persistence: "persistent",
    opacity: 0.9,
    legend: { items: [{ label: "Coherence", color: "#1d4ed8" }] },
    source: { bbox, geojson: { type: "FeatureCollection", features: [{ type: "Feature", geometry: { type: "Polygon", coordinates: [[[110.1, 30.1], [110.9, 30.1], [110.9, 30.9], [110.1, 30.9], [110.1, 30.1]]] } }] } },
  });
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("insar:coherence")}-fill`)));
  const baseId = computeUnifiedBaseLayerId("insar:coherence");
  const sourceId = computeUnifiedSourceId("insar:coherence");
  assert.ok(globe.sources.has(sourceId));
  await act(async () => {
    setLayerOpacity("manual", "insar:coherence", 0.25);
  });
  await waitFor(() => {
    assert.equal(globe.state.paints.get(`${baseId}-fill:fill-opacity`), 0.25 * 0.28, "fill opacity must update");
    assert.equal(globe.state.paints.get(`${baseId}-line:line-opacity`), 0.25, "line opacity must update");
  });
  await act(async () => {
    setLayerVisibility("manual", "insar:coherence", false);
  });
  await waitFor(() => {
    assert.equal(globe.layers.has(`${baseId}-fill`), false, "hidden vector fill layer must be removed");
    assert.equal(globe.layers.has(`${baseId}-line`), false, "hidden vector outline must be removed");
    assert.equal(globe.sources.has(sourceId), false, "hidden vector source must be removed");
  });
});

test("3D preview overlays render exactly once in store order", async () => {
  resetMapLayerStoreForTest();
  const globe = fakeRuntime();
  const view = render(<Harness
    globe={globe}
    pinnedPreviews={[{
      sceneId: "s1",
      identity: "preview-1",
      productKey: "s1",
      url: "data:image/png;base64,AA==",
      tileLayer: null,
      bbox,
      footprintGeojson: null,
      message: "",
    }]}
  />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)));
  const previewImageLayers = Array.from(globe.layers.keys()).filter((id) => id.startsWith("eostage-uni-lyr-preview_"));
  assert.equal(previewImageLayers.length, 1, "store preview must render exactly once (no duplicate fallback copy)");
});

test("3D footprint opacity slider restores and hides fill, outline and halos at every step", async () => {
  resetMapLayerStoreForTest();
  syncDerivedMapLayers("manual", [
    {
      id: "workbench:scene-footprints",
      kind: "scene_footprint",
      group: "vector",
      origin: "workbench",
      title: "Footprints",
      persistence: "system",
      visible: true,
      opacity: 0.5,
      pinned: true,
      removable: false,
      reorderable: true,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {},
      source: { bbox },
    },
  ]);
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} sceneList={[{
    scene_id: "S1A-FOOT-01",
    product_key: "S1A-FOOT-01",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2026-10-01T10:00:00Z",
    orbit_direction: "ascending",
    footprint_bbox: { west: 110.1, south: 30.1, east: 110.9, north: 30.9, crs: "EPSG:4326" },
  }]} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`)));

  const walk = async (opacity: number) => {
      await act(async () => {
      setLayerOpacity("manual", "workbench:scene-footprints", opacity);
    });
    await waitFor(() => {
      const scale = opacity;
      const fpFillId = `${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`;
      const fpLineId = `${computeUnifiedBaseLayerId("workbench:scene-footprints")}-line`;
      const fillOpacity = globe.state.paints.get(`${fpFillId}:fill-opacity`) ?? globe.layers.get(fpFillId)?.paint?.["fill-opacity"];
      assert.equal(fillOpacity, 0, "all search footprints stay 0-fill wireframes at every opacity step");
      const outlineOpacity = globe.state.paints.get(`${fpLineId}:line-opacity`) as any[];
      assert.ok(Array.isArray(outlineOpacity), "scene outline opacity must track the slider");
      assert.equal(outlineOpacity[outlineOpacity.length - 1], scale, "outline default branch must scale");
    });
  };

  // 100% -> 20% -> 100% must restore full opacity; 0% must hide halos too
  await walk(1);
  await walk(0.2);
  await walk(1);
  await walk(0);
});

test("3D globe disables bearingSnap north-reset and applies independent slower zoom config", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} chrome="panel" declutter />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0, "initial globe fitBounds must settle"));

  assert.equal(globe.state.options[0].bearingSnap, GLOBE_MAP_BEARING_SNAP_DEG);
  assert.equal(globe.state.options[0].bearingSnap, 0);
  assert.deepEqual(globe.state.wheelZoomRates, [GLOBE_ZOOM_CONFIG.wheelZoomRate]);
  assert.deepEqual(globe.state.trackpadZoomRates, [GLOBE_ZOOM_CONFIG.trackpadZoomRate]);
  assert.deepEqual(globe.state.touchZoomRates, [GLOBE_ZOOM_CONFIG.touchZoomRate]);
  assert.ok(GLOBE_ZOOM_CONFIG.wheelZoomRate < 1 / 450, "3D wheel zoom rate must be slower than MapLibre default");
  assert.ok(GLOBE_ZOOM_CONFIG.trackpadZoomRate < 1 / 100, "3D trackpad zoom rate must be slower than MapLibre default");

  const zoomIn = view.getByTestId("map-tool-btn-zoom-in");
  const zoomOut = view.getByTestId("map-tool-btn-zoom-out");

  // Small bearing (< 7deg old MapLibre snap zone) and large bearing must BOTH remain untouched across zoom clicks
  for (const heading of [5, -6.5, 42]) {
    act(() => {
      globe.state.map.jumpTo({ bearing: heading, pitch: 50 });
    });
    const zoomBefore = globe.state.zoom;
    fireEvent.click(zoomIn);
    assert.equal(globe.state.zoom, zoomBefore + GLOBE_ZOOM_CONFIG.buttonStep);
    assert.equal(globe.state.bearing, heading, `3D zoom-in must preserve bearing=${heading}°`);
    assert.equal(globe.state.eases.at(-1)?.bearing, undefined, "3D zoom-in easeTo must not override bearing");
    fireEvent.click(zoomOut);
    assert.equal(globe.state.zoom, zoomBefore);
    assert.equal(globe.state.bearing, heading, `3D zoom-out must preserve bearing=${heading}°`);
  }

  // Rapid repeated clicks accumulate cleanly instead of truncating in-flight steps
  const rapidStart = globe.state.zoom;
  fireEvent.click(zoomIn);
  act(() => {
    // Simulate animation partway through before second click
    globe.state.zoom = rapidStart + 0.15;
  });
  fireEvent.click(zoomIn);
  assert.equal(globe.state.zoom, rapidStart + GLOBE_ZOOM_CONFIG.buttonStep * 2);

  // Canvas wheel resets pending rapid-click target so subsequent click reads live zoom
  act(() => {
    globe.state.canvas.dispatchEvent(new window.Event("wheel"));
    globe.state.zoom = 7;
  });
  fireEvent.click(zoomIn);
  assert.equal(globe.state.zoom, 7 + GLOBE_ZOOM_CONFIG.buttonStep);
});

test("3D fitBounds preserves user bearing on AOI refit and Zoom-to-Layer", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.state.map, "globe map must mount"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0, "initial globe fitBounds must settle"));

  act(() => {
    globe.state.map.jumpTo({ bearing: 33, pitch: 45 });
  });
  view.rerender(<Harness globe={globe} currentBbox={{ west: 112, south: 31, east: 114, north: 33 }} />);
  await waitFor(() => assert.deepEqual(globe.state.fits.at(-1).bounds, [[112, 31], [114, 33]]));
  assert.equal(globe.state.fits.at(-1).options.bearing, 33);
  assert.equal(globe.state.bearing, 33, "3D fitBounds must not reset bearing back to North");

  requestZoomToLayer("manual", "workbench:aoi");
  await waitFor(() => assert.equal(globe.state.fits.at(-1)?.options?.bearing, 33));
  assert.equal(globe.state.bearing, 33, "3D Zoom-to-Layer must preserve bearing");
});

test("2D/3D toggle keeps 2D zoom step=1 while syncing 3D zoom across Map Workbench and Agent Map", async () => {
  const globeMain = fakeRuntime();
  const viewMain = render(<Harness globe={globeMain} chrome="panel" declutter />);

  // 2D mode: MapLibre mercator keeps standard 2D zoom step = 1
  await waitFor(() => assert.ok(globeMain.state.map, "2D MapLibre map must mount"));
  await waitFor(() => assert.ok(globeMain.state.fits.length > 0, "initial 2D fitBounds must settle"));
  await act(async () => {});
  assert.equal(viewMain.getByTestId("workbench-maplibre-map").getAttribute("data-map-projection"), "mercator");
  const zoomIn2d = viewMain.getByTestId("map-tool-btn-zoom-in") as HTMLButtonElement;
  const zoomOut2d = viewMain.getByTestId("map-tool-btn-zoom-out") as HTMLButtonElement;
  assert.equal(zoomIn2d.disabled, false);
  const initial2dZoom = globeMain.state.zoom;
  fireEvent.click(zoomIn2d);
  await waitFor(() => assert.equal(globeMain.state.zoom, initial2dZoom + 1));
  fireEvent.click(zoomOut2d);
  await waitFor(() => assert.equal(globeMain.state.zoom, initial2dZoom));

  // Switch to 3D mode on Map Workbench (same MapLibre instance)
  fireEvent.click(viewMain.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(viewMain.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await act(async () => {});
  assert.equal(globeMain.state.options[0].bearingSnap, 0);
  assert.deepEqual(globeMain.state.wheelZoomRates, [GLOBE_ZOOM_CONFIG.wheelZoomRate]);
  const initial3dZoom = globeMain.state.zoom;
  fireEvent.click(viewMain.getByTestId("map-tool-btn-zoom-in"));
  assert.equal(globeMain.state.zoom, initial3dZoom + GLOBE_ZOOM_CONFIG.buttonStep);

  // Switch back to 2D mode: single MapLibre instance returns to mercator with step = 1
  fireEvent.click(viewMain.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(viewMain.getByTestId("workbench-maplibre-map").getAttribute("data-map-projection"), "mercator"));
  await act(async () => {});
  assert.equal(viewMain.queryByTestId("workbench-globe-map"), null);
  const restored2dZoom = globeMain.state.zoom;
  fireEvent.click(viewMain.getByTestId("map-tool-btn-zoom-in"));
  assert.equal(globeMain.state.zoom, restored2dZoom + 1);
  viewMain.unmount();

  // Agent Map configuration (verticalTopRightControls, fitScope="aoi-and-results", isolated workspace)
  const globeAgent = fakeRuntime();
  const agentScenes: SceneRow[] = [{
    ...scenes[0]!,
    scene_id: "agent-scene-only",
  }];
  const viewAgent = render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchMap
        declutter
        chrome="panel"
        verticalTopRightControls
        fitScope="aoi-and-results"
        mapWorkspaceId="agent"
        bbox={{ west: 120, south: 24, east: 121, north: 25 }}
        aoiBbox={{ west: 120, south: 24, east: 121, north: 25 }}
        aoiName="Agent AOI"
        scenes={agentScenes}
        layerKey="osm"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globeAgent.runtime}
        globeImageLoader={fakeImageLoader}
        globeToggleEnabled
      />
    </div>,
  );
  const agentScope = within(viewAgent.container);
  fireEvent.click(agentScope.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(agentScope.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await waitFor(() => assert.ok(globeAgent.state.fits.length > 0, "initial globe fitBounds must settle"));
  await act(async () => {});
  assert.equal(globeAgent.state.options[0].bearingSnap, 0);
  assert.deepEqual(globeAgent.state.wheelZoomRates, [GLOBE_ZOOM_CONFIG.wheelZoomRate]);
  assert.deepEqual(globeAgent.state.trackpadZoomRates, [GLOBE_ZOOM_CONFIG.trackpadZoomRate]);
  act(() => {
    globeAgent.state.map.jumpTo({ bearing: 5.5, pitch: 40 });
  });
  const agentZoomBefore = globeAgent.state.zoom;
  fireEvent.click(agentScope.getByTestId("map-tool-btn-zoom-in"));
  assert.equal(globeAgent.state.zoom, agentZoomBefore + GLOBE_ZOOM_CONFIG.buttonStep);
  assert.equal(globeAgent.state.bearing, 5.5, "Agent Map 3D zoom must preserve small non-zero bearing");
  assert.equal(
    (globeAgent.sources.get(computeUnifiedSourceId("workbench:scene-footprints")) as any)?.data?.features?.[0]?.properties?.sceneId,
    sceneProductKey(agentScenes[0]!),
    "Agent Map keeps its own isolated scene collection",
  );
});

test("3D zoom buttons respect prefers-reduced-motion by setting duration to 0", async () => {
  const originalMatchMedia = window.matchMedia;
  window.matchMedia = ((query: string) => ({
    matches: query === "(prefers-reduced-motion: reduce)",
    media: query,
    onchange: null,
    addListener() {},
    removeListener() {},
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia;
  try {
    const globe = fakeRuntime();
    const view = render(<Harness globe={globe} chrome="panel" declutter />);
    fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
    await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
    await waitFor(() => assert.ok(globe.state.fits.length > 0, "initial globe fitBounds must settle"));
    await act(async () => {});
    const startZoom = globe.state.zoom;
    fireEvent.click(view.getByTestId("map-tool-btn-zoom-in"));
    assert.equal(globe.state.zoom, startZoom + GLOBE_ZOOM_CONFIG.buttonStep);
    assert.equal(globe.state.eases.at(-1)?.duration, 0);
  } finally {
    window.matchMedia = originalMatchMedia;
  }
});

test("Round-2 Finding 5: WorkbenchGlobeMap normalizes antimeridian and split dateline focusBoundsRequest", async () => {
  const { resolveGlobeFocusBbox } = await import("./WorkbenchGlobeMap.tsx");
  const wrapped = resolveGlobeFocusBbox({
    west: 179.0,
    south: -17.0,
    east: -179.0,
    north: -15.0,
    crs: "EPSG:4326",
  });
  assert.ok(wrapped !== null);
  assert.equal(wrapped.west, 179.0);
  assert.equal(wrapped.east, 181.0);

  const splitWithGeo = resolveGlobeFocusBbox(
    { west: -180.0, south: 10.0, east: 180.0, north: 15.0, crs: "EPSG:4326" },
    {
      type: "Polygon",
      coordinates: [[[179.0, 10.0], [-179.0, 10.0], [-179.0, 15.0], [179.0, 15.0], [179.0, 10.0]]],
    },
  );
  assert.ok(splitWithGeo !== null);
  assert.equal(splitWithGeo.west, 179.0);
  assert.equal(splitWithGeo.east, 181.0);

  // Degenerate zero-width box with no GeoJSON stays rejected.
  assert.equal(
    resolveGlobeFocusBbox({ west: 180.0, south: 10.0, east: 180.0, north: 15.0, crs: "EPSG:4326" }),
    null,
  );

  // Round-3 Finding 2: polygon with strictly -180 and 180 longitudes stays valid [-180, 180].
  const antimeridianOnly = resolveGlobeFocusBbox(
    { west: -180.0, south: 10.0, east: 180.0, north: 15.0, crs: "EPSG:4326" },
    {
      type: "Polygon",
      coordinates: [[[-180.0, 10.0], [180.0, 10.0], [180.0, 15.0], [-180.0, 15.0], [-180.0, 10.0]]],
    },
  );
  assert.ok(antimeridianOnly !== null);
  assert.equal(antimeridianOnly.west, -180.0);
  assert.equal(antimeridianOnly.east, 180.0);
});

test("scene footprint double-click focuses the scene bounds and notifies onSceneDoubleClick", async () => {
  const globe = fakeRuntime();
  const doubleClicked: string[] = [];
  const sceneBbox = { west: 112.2, south: 31.4, east: 113.6, north: 32.8 };
  const scenePoly = { type: "Polygon" as const, coordinates: [[[112.2, 31.4], [113.6, 31.4], [113.6, 32.8], [112.2, 32.8], [112.2, 31.4]]] };
  render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchGlobeMap
        projection="mercator"
        basemapKey="cartoLight"
        tiandituToken=""
        fitBbox={bbox}
        layers={{
          aoi: { type: "FeatureCollection", features: [] },
          scenes: {
            type: "FeatureCollection",
            features: [
              {
                type: "Feature",
                geometry: scenePoly,
                properties: {
                  sceneId: "scene-dbl-1",
                  bbox: [sceneBbox.west, sceneBbox.south, sceneBbox.east, sceneBbox.north],
                  color: "#2563eb",
                  selected: false,
                  hovered: false,
                  isGeneral: true,
                },
              },
            ],
          },
          selected: { type: "FeatureCollection", features: [] },
          hovered: { type: "FeatureCollection", features: [] },
          images: [],
          externalVectors: [],
        }}
        onSceneDoubleClick={(id) => doubleClicked.push(id)}
        loadRuntime={async () => globe.runtime}
        loadImage={fakeImageLoader}
      />
    </div>,
  );
  await waitFor(() => assert.ok(globe.layers.has("globe-scene-fill")));
  globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
    if (opts?.layers?.includes("globe-scene-fill")) {
      return [{ properties: { sceneId: "scene-dbl-1" } }];
    }
    return [];
  };
  const fitsBefore = globe.state.fits.length;
  let prevented = false;
  act(() => {
    globe.emit("dblclick", {
      point: { x: 112.8, y: 32.0 },
      preventDefault() { prevented = true; },
    });
    // Simulate MapLibre HandlerManager calling map.stop() synchronously right after dblclick dispatch.
    globe.state.map.stop();
  });
  assert.equal(prevented, true);
  assert.deepEqual(doubleClicked, ["scene-dbl-1"]);
  assert.equal(globe.state.fits.length, fitsBefore, "camera focus must be deferred past synchronous dblclick dispatch");
  await waitFor(() => {
    assert.ok(globe.state.fits.length > fitsBefore, "double-click on scene footprint must focus camera via fitBounds");
  });
  assert.equal(globe.state.lastAnimationCancelled, false, "synchronous map.stop() after dblclick must not cancel deferred camera focus");
  assert.deepEqual(globe.state.fits.at(-1).bounds, [[112.2, 31.4], [113.6, 32.8]]);
});

test("AOI vertex and midpoint drag-editing commits updated closed polygon rings via onPolygonDraw", async () => {
  const globe = fakeRuntime();
  const committedRings: Array<[number, number][]> = [];
  render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchGlobeMap
        projection="mercator"
        basemapKey="cartoLight"
        tiandituToken=""
        fitBbox={bbox}
        drawMode="edit"
        drawActive
        layers={{
          aoi: {
            type: "FeatureCollection",
            features: [{ type: "Feature", geometry: aoi as any, properties: {} }],
          },
          scenes: { type: "FeatureCollection", features: [] },
          selected: { type: "FeatureCollection", features: [] },
          hovered: { type: "FeatureCollection", features: [] },
          images: [],
          externalVectors: [],
        }}
        onPolygonDraw={(ring) => committedRings.push(ring)}
        loadRuntime={async () => globe.runtime}
        loadImage={fakeImageLoader}
      />
    </div>,
  );
  await waitFor(() => assert.ok(globe.sources.has("aoi")));
  await waitFor(() => {
    const features = (globe.sources.get("aoi") as any)?.data?.features ?? [];
    assert.ok(features.some((f: any) => f.properties?.kind === "vertex"), "vertex handles must render in edit mode");
    assert.ok(features.some((f: any) => f.properties?.kind === "midpoint"), "midpoint handles must render in edit mode");
  });

  // 1) Drag existing vertex index 1 ([111, 30]) to [112, 29]
  globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
    if (opts?.layers?.includes("aoi-vertices")) {
      return [{ properties: { kind: "vertex", index: 1 } }];
    }
    return [];
  };
  act(() => {
    globe.emit("mousedown", { point: { x: 111, y: 30 }, preventDefault() {} });
    globe.emit("mousemove", { point: { x: 112, y: 29 } });
    globe.emit("mouseup", { point: { x: 112, y: 29 } });
  });
  assert.equal(committedRings.length, 1);
  assert.deepEqual(committedRings[0]![1], [112, 29]);
  assert.deepEqual(committedRings[0]![0], committedRings[0]!.at(-1), "edited ring must remain closed");
  assert.equal(committedRings[0]!.length, 5);

  // 2) Drag midpoint after index 0 to [110.5, 29.5] -> inserts a 5th vertex (6 ring coords)
  globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
    if (opts?.layers?.includes("aoi-midpoints")) {
      return [{ properties: { kind: "midpoint", insertAfterIndex: 0 } }];
    }
    return [];
  };
  act(() => {
    globe.emit("mousedown", { point: { x: 111, y: 29.5 }, preventDefault() {} });
    globe.emit("mousemove", { point: { x: 110.5, y: 29.5 } });
    globe.emit("mouseup", { point: { x: 110.5, y: 29.5 } });
  });
  assert.equal(committedRings.length, 2);
  assert.equal(committedRings[1]!.length, 6, "midpoint drag must insert a new vertex");
  assert.deepEqual(committedRings[1]![1], [110.5, 29.5]);
  assert.deepEqual(committedRings[1]![0], committedRings[1]!.at(-1), "midpoint-edited ring must remain closed");
});

test("SharedMapLibreView emits ui_smoke map_width, map_height, and map_resized telemetry", async () => {
  const globe = fakeRuntime();
  const origRect = HTMLElement.prototype.getBoundingClientRect;
  configureUiSmoke(true);
  HTMLElement.prototype.getBoundingClientRect = function () {
    return { width: 920, height: 640, top: 0, left: 0, right: 920, bottom: 640, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
  };
  try {
    const view = render(
      <div style={{ width: 920, height: 640 }}>
        <WorkbenchMap
          bbox={null}
          aoiBbox={null}
          aoiGeometry={null}
          scenes={[]}
          chrome="default"
          declutter={false}
          layerKey="cartoLight"
          tiandituToken=""
          drawMode="rect"
          drawActive={false}
          onLayerChange={() => {}}
          onDrawModeChange={() => {}}
          onDrawActiveChange={() => {}}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
          globeRuntimeLoader={async () => globe.runtime}
          globeImageLoader={fakeImageLoader}
          globeToggleEnabled
        />
      </div>,
    );
    await waitFor(() => assert.ok(globe.state.map, "map must mount"));
    await waitFor(() => assert.ok(globe.sources.has("ui-smoke-local-tile-error"), "smoke missing-tile source must mount"));
    assert.ok(globe.layers.has("ui-smoke-local-tile-error"), "smoke missing-tile layer must mount");
    const smokeSource = globe.sources.get("ui-smoke-local-tile-error") as any;
    assert.deepEqual(smokeSource.tiles, ["./__insar_studio_ui_smoke_missing_tile__/{z}/{x}/{y}.png"]);
    const smokeLayer = globe.layers.get("ui-smoke-local-tile-error") as any;
    assert.equal(smokeLayer.paint["raster-opacity"], 0);
    await waitFor(() => assert.equal(view.container.querySelector('[data-aoi-present="true"]') !== null, true));

    act(() => {
      globe.emit("error", { sourceId: "ui-smoke-local-tile-error" });
    });
    assert.equal(
      view.container.querySelector('[data-map-status="external_tiles_failed"]'),
      null,
      "smoke local tile error must not mark baseTileRuntime failed",
    );

    await waitFor(() => assert.equal(uiSmokeReportForTest().aoi_overlay_rendered, true));
    const report = uiSmokeReportForTest();
    assert.equal(report.leaflet_initialized, true);
    assert.equal(report.map_width, 920);
    assert.equal(report.map_height, 640);
    assert.equal(report.map_resized, true);
    assert.equal(report.tile_error_handled, true);
    assert.equal(report.aoi_overlay_rendered, true);
  } finally {
    HTMLElement.prototype.getBoundingClientRect = origRect;
    configureUiSmoke(false);
  }
  assert.equal(isUiSmokeMode(), false);
});

test("Local PMTiles uses archive_id in protocol URL and local-pmtiles-fly-to triggers MapLibre fitBounds", async () => {
  const globe = fakeRuntime();
  const view = render(
    <WorkbenchMap
      bbox={bbox}
      aoiBbox={bbox}
      aoiGeometry={aoi}
      scenes={[]}
      layerKey="tiandituImg"
      tiandituToken=""
      drawMode="rect"
      drawActive={false}
      onLayerChange={() => {}}
      onDrawModeChange={() => {}}
      onDrawActiveChange={() => {}}
      onClearLayers={() => {}}
      onRectDraw={() => {}}
      onPolygonDraw={() => {}}
      onPointDraw={() => {}}
      localPmTiles={{
        archive_id: "arch-42",
        name: "demo.pmtiles",
        path: "/tmp/demo.pmtiles",
        bounds: [112, 29, 115, 32],
        min_zoom: 2,
        max_zoom: 14,
        tile_type: "mvt",
        size_bytes: 1024,
        vector_layers: [],
      } as any}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={fakeImageLoader}
    />,
  );
  await waitFor(() => assert.ok(globe.sources.has(computeUnifiedSourceId("local:pmtiles"))));
  const src = globe.sources.get(computeUnifiedSourceId("local:pmtiles")) as any;
  assert.ok(
    src.tiles.every((u: string) => u.includes("archiveId=arch-42")),
    "PMTiles source tiles must pass archiveId, not raw filesystem path",
  );
  const fitsBefore = globe.state.fits.length;
  fireEvent.click(view.getByTestId("local-pmtiles-fly-to"));
  await waitFor(() => assert.ok(globe.state.fits.length > fitsBefore, "fly-to button must focus PMTiles bounds"));
  assert.deepEqual(globe.state.fits.at(-1).bounds, [[112, 29], [115, 32]]);
});

test("Local raster previewDataUrl and workspace-scoped GEE layers render per workspace without cross-workspace leakage, and respect group-hide", async () => {
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();
  try {
    pushCloudTestLayer(
      {
        id: "local-tif-agent-1",
        title: "Agent Local Elevation TIF",
        datasetId: "local-tif",
        sourceKind: "local_raster",
        bbox: [110, 30, 111, 31],
        previewDataUrl: "data:image/png;base64,iVBORw0KGgo=",
        visible: true,
        opacity: 0.85,
        pinned: false,
      },
      "agent",
    );
    pushCloudTestLayer(
      {
        id: "agent-cloud-gee-1",
        title: "Agent Flood Diff",
        datasetId: "COPERNICUS/S1_GRD",
        sourceKind: "gee",
        bbox: [110, 30, 111, 31],
        tileUrlTemplate: "/mock-agent-gee/{z}/{x}/{y}.png",
        visible: true,
        opacity: 0.9,
        pinned: false,
      },
      "agent",
    );
    pushCloudTestLayer(
      {
        id: "local-tif-1",
        title: "Manual Local Elevation TIF",
        datasetId: "local-tif",
        sourceKind: "local_raster",
        bbox: [110, 30, 111, 31],
        previewDataUrl: "data:image/png;base64,iVBORw0KGgo=",
        visible: true,
        opacity: 0.85,
        pinned: false,
      },
      "manual",
    );
    pushCloudTestLayer(
      {
        id: "cloud-gee-1",
        title: "Cloud NDVI",
        datasetId: "COPERNICUS/S2",
        sourceKind: "gee",
        bbox: [110, 30, 111, 31],
        tileUrlTemplate: "/mock-gee/{z}/{x}/{y}.png",
        visible: true,
        opacity: 0.9,
        pinned: false,
      },
      "manual",
    );

    // 1) Agent Map: renders Agent's own local_raster & cloud GEE layers, while Manual layers must NOT leak!
    const agentGlobe = fakeRuntime();
    const agentView = render(
      <WorkbenchMap
        mapWorkspaceId="agent"
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        scenes={[]}
        layerKey="tiandituImg"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => agentGlobe.runtime}
        globeImageLoader={fakeImageLoader}
      />,
    );
    const agentLocalSrcId = computeUnifiedSourceId("local-tif-agent-1");
    const agentCloudSrcId = computeUnifiedSourceId("agent-cloud-gee-1");
    const manualLocalSrcId = computeUnifiedSourceId("local-tif-1");
    const manualCloudSrcId = computeUnifiedSourceId("cloud-gee-1");
    await waitFor(() => {
      assert.ok(
        agentGlobe.sources.has(agentLocalSrcId),
        "Agent local_raster previewDataUrl must render via MapLayerReconciler in Agent Map",
      );
      assert.ok(
        agentGlobe.sources.has(agentCloudSrcId),
        "Agent workspace-scoped cloud GEE layer must render via MapLayerReconciler in Agent Map",
      );
    });
    assert.equal(
      agentGlobe.sources.has("globe-gee-raster-agent-cloud-gee-1"),
      false,
      "Legacy globe-gee-raster must NOT double-mount alongside MapLayerReconciler",
    );
    assert.equal(
      [...agentGlobe.sources.keys()].some((id) => id.startsWith("globe-image-gee-preview-local-tif-agent-1-")),
      false,
      "Legacy globe-image-gee-preview must NOT double-mount alongside MapLayerReconciler",
    );
    assert.equal(
      agentGlobe.sources.has(manualCloudSrcId),
      false,
      "Manual cloud GEE layers must NOT leak into Agent Map",
    );
    assert.equal(
      agentGlobe.sources.has(manualLocalSrcId),
      false,
      "Manual local_raster layers must NOT leak into Agent Map",
    );
    agentView.unmount();

    // 2) Manual Workbench: hiding overlay group suppresses both GEE & local raster layers
    const manualGlobe = fakeRuntime();
    render(
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        scenes={[]}
        layerKey="tiandituImg"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => manualGlobe.runtime}
        globeImageLoader={fakeImageLoader}
      />,
    );
    await waitFor(() => assert.ok(manualGlobe.sources.has(manualCloudSrcId)));
    act(() => setGroupVisibility("manual", "overlay", false));
    await waitFor(() => {
      assert.equal(manualGlobe.sources.has(manualCloudSrcId), false, "overlay group hide must remove cloud GEE raster");
      assert.equal(
        manualGlobe.sources.has(manualLocalSrcId),
        false,
        "overlay group hide must remove local raster preview",
      );
    });
  } finally {
    resetGeeLayerStoreForTest();
    resetMapLayerStoreForTest();
  }
});

test("GEE store swipe resolves left/right layers and suppresses them from unclipped raster rendering", async () => {
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();
  try {
    pushCloudTestLayer({
      id: "swipe-left-id",
      title: "Before",
      datasetId: "S2_BEFORE",
      bbox: [110, 30, 111, 31],
      tileUrlTemplate: "/mock-before/{z}/{x}/{y}.png",
      visible: true,
      opacity: 0.9,
      pinned: false,
    });
    pushCloudTestLayer({
      id: "swipe-right-id",
      title: "After",
      datasetId: "S2_AFTER",
      bbox: [110, 30, 111, 31],
      previewDataUrl: "data:image/png;base64,iVBORw0KGgo=",
      visible: true,
      opacity: 0.9,
      pinned: false,
    });
    setTestSwipeState({ enabled: true, leftLayerId: "swipe-left-id", rightLayerId: "swipe-right-id", positionPct: 45 });

    const globe = fakeRuntime();
    render(
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        scenes={[]}
        layerKey="tiandituImg"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={fakeImageLoader}
      />,
    );
    await waitFor(() => {
      assert.ok(globe.layers.has(SWIPE_LEFT_LAYER_ID), "left swipe custom layer must mount");
      assert.ok(globe.layers.has(SWIPE_RIGHT_LAYER_ID), "right swipe custom layer must mount");
    });
    assert.equal(globe.sources.has("globe-gee-raster-swipe-left-id"), false, "swiped left layer must not double-render unclipped via legacy");
    assert.ok(!globe.sources.has(computeUnifiedSourceId("swipe-left-id")) || globe.state.layouts[`${computeUnifiedBaseLayerId("swipe-left-id")}:visibility`] === "none", "swiped left layer must not double-render unclipped via reconciler");
    assert.equal(
      [...globe.sources.keys()].some((id) => id.startsWith("globe-image-gee-preview-swipe-right-id-")),
      false,
      "swiped right preview layer must not double-render unclipped via legacy",
    );
    assert.ok(!globe.sources.has(computeUnifiedSourceId("swipe-right-id")) || globe.state.layouts[`${computeUnifiedBaseLayerId("swipe-right-id")}:visibility`] === "none", "swiped right preview layer must not double-render unclipped via reconciler");
  } finally {
    resetGeeLayerStoreForTest();
    resetMapLayerStoreForTest();
  }
});

test("MapToolbar vertex-edit toggle hides static globe-aoi layers while editing and re-syncs external AOI changes", async () => {
  const globe = fakeRuntime();
  const aoi2 = { type: "Polygon", coordinates: [[[112, 31], [113, 31], [113, 32], [112, 32], [112, 31]]] };
  const view = render(
    <WorkbenchMap
      bbox={bbox}
      aoiBbox={bbox}
      aoiGeometry={aoi}
      scenes={[]}
      layerKey="tiandituImg"
      tiandituToken=""
      drawMode="rect"
      drawActive={false}
      onLayerChange={() => {}}
      onDrawModeChange={() => {}}
      onDrawActiveChange={() => {}}
      onClearLayers={() => {}}
      onRectDraw={() => {}}
      onPolygonDraw={() => {}}
      onPointDraw={() => {}}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={fakeImageLoader}
    />,
  );
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)));
  assert.equal(view.queryByTestId("map-tool-btn-edit-vertices"), null);
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  const editBtn = await view.findByTestId("gis-layer-aoi-edit-vertices-btn");
  fireEvent.click(editBtn);
  await waitFor(() => {
    assert.ok(view.getByTestId("aoi-vertex-edit-bar"));
    assert.equal(globe.state.layouts[`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill:visibility`], "none");
    assert.equal(globe.state.layouts[`${computeUnifiedBaseLayerId("aoi:active")}-aoi-outline:visibility`], "none");
  });
  // External AOI update while in edit mode (not dragging) must re-sync vertices
  view.rerender(
    <WorkbenchMap
      bbox={{ west: 112, south: 31, east: 113, north: 32 }}
      aoiBbox={{ west: 112, south: 31, east: 113, north: 32 }}
      aoiGeometry={aoi2}
      scenes={[]}
      layerKey="tiandituImg"
      tiandituToken=""
      drawMode="rect"
      drawActive={false}
      onLayerChange={() => {}}
      onDrawModeChange={() => {}}
      onDrawActiveChange={() => {}}
      onClearLayers={() => {}}
      onRectDraw={() => {}}
      onPolygonDraw={() => {}}
      onPointDraw={() => {}}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={fakeImageLoader}
    />,
  );
  await waitFor(() => {
    const features = (globe.sources.get("aoi") as any)?.data?.features ?? [];
    const firstVertex = features.find((f: any) => f.properties?.kind === "vertex" && f.properties?.index === 0);
    assert.deepEqual(firstVertex?.geometry?.coordinates, [112, 31]);
  });
});

test("NISAR Subset Workspace overlays render footprints, preview geometry, effective geometries, and quicklook image", async () => {
  const globe = fakeRuntime();
  render(
    <WorkbenchMap
      bbox={bbox}
      aoiBbox={bbox}
      aoiGeometry={aoi}
      scenes={[]}
      layerKey="tiandituImg"
      tiandituToken=""
      drawMode="rect"
      drawActive={false}
      onLayerChange={() => {}}
      onDrawModeChange={() => {}}
      onDrawActiveChange={() => {}}
      onClearLayers={() => {}}
      onRectDraw={() => {}}
      onPolygonDraw={() => {}}
      onPointDraw={() => {}}
      subsetFootprintGeometries={[aoi]}
      subsetPreviewGeometry={aoi}
      subsetEffectiveGeometries={[aoi]}
      subsetPreviewImageUrl="data:image/png;base64,iVBORw0KGgo="
      subsetPreviewImageBbox={bbox}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={fakeImageLoader}
    />,
  );
  await waitFor(() => {
    assert.ok(globe.sources.has(computeUnifiedSourceId("transient:subset-footprints")));
    assert.ok(globe.sources.has(computeUnifiedSourceId("transient:subset-preview-footprint")));
    assert.ok(globe.sources.has(computeUnifiedSourceId("transient:subset-effective-geometries")));
    assert.ok([...globe.sources.keys()].some((id) => id === computeUnifiedSourceId("transient:subset-preview-image")));
  });
});

test("Right-click context menu clamps to container-local bounds and closes on camera move", async () => {
  const globe = fakeRuntime();
  globe.state.unprojectOverride = () => ({ lng: 110.5, lat: 30.5 });
  const view = render(<Harness globe={globe} />);
  await waitFor(() => assert.ok(globe.state.map, "map must mount"));
  if (globe.state.container) {
    Object.defineProperty(globe.state.container, "clientWidth", { value: 900, configurable: true });
    Object.defineProperty(globe.state.container, "clientHeight", { value: 600, configurable: true });
  }
  act(() => {
    globe.emit("contextmenu", {
      point: { x: 880, y: 580 },
      lngLat: { lng: 110.5, lat: 30.5 },
      originalEvent: { clientX: 1500, clientY: 980, preventDefault() {} },
      preventDefault() {},
    });
  });
  const menu = await waitFor(() => view.getByTestId("map-context-menu"));
  const leftPx = Number.parseFloat(menu.style.left);
  const topPx = Number.parseFloat(menu.style.top);
  assert.ok(leftPx <= 900 - 242 - 8, `expected container-clamped left <= 650, got ${leftPx}`);
  assert.ok(topPx <= 600 - 112 - 8, `expected container-clamped top <= 480, got ${topPx}`);
  act(() => globe.emit("movestart"));
  await waitFor(() => assert.equal(view.queryByTestId("map-context-menu"), null, "movestart must close context menu"));
});

test("BoundedSceneTooltip renders via containerRef on scene hover without Leaflet mapApi", async () => {
  const globe = fakeRuntime();
  globe.state.unprojectOverride = () => ({ lng: 110.5, lat: 30.5 });
  const origClientW = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
  const origClientH = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { value: 900, configurable: true });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { value: 600, configurable: true });
  try {
    const view = render(<Harness globe={globe} />);
    await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`), "scene layer must mount"));
    globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
      if (opts?.layers?.includes(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`)) {
        return [{ properties: { sceneId: sceneKey } }];
      }
      return [];
    };
    act(() => {
      globe.emit("mousemove", { point: { x: 200, y: 180 }, lngLat: { lng: 110.5, lat: 30.5 } });
    });
    await waitFor(() => {
      const tooltip = view.getByRole("tooltip");
      assert.ok(tooltip.textContent?.includes("scene-one"), "BoundedSceneTooltip must render scene id");
    }, { timeout: 1500 });
  } finally {
    if (origClientW) Object.defineProperty(HTMLElement.prototype, "clientWidth", origClientW);
    if (origClientH) Object.defineProperty(HTMLElement.prototype, "clientHeight", origClientH);
  }
});

test("sessionResetKey clears ephemeral context menu and allows fresh camera fit on Agent session switch", async () => {
  const globe = fakeRuntime();
  globe.state.unprojectOverride = () => ({ lng: 110.5, lat: 30.5 });
  const view = render(
    <WorkbenchMap
      mapWorkspaceId="agent"
      sessionResetKey="session-A:0"
      bbox={bbox}
      aoiBbox={bbox}
      aoiGeometry={aoi}
      scenes={[]}
      layerKey="tiandituImg"
      tiandituToken=""
      drawMode="rect"
      drawActive={false}
      onLayerChange={() => {}}
      onDrawModeChange={() => {}}
      onDrawActiveChange={() => {}}
      onClearLayers={() => {}}
      onRectDraw={() => {}}
      onPolygonDraw={() => {}}
      onPointDraw={() => {}}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={fakeImageLoader}
    />,
  );
  await waitFor(() => assert.ok(globe.state.fits.length >= 1));
  act(() => {
    globe.emit("contextmenu", {
      point: { x: 100, y: 100 },
      lngLat: { lng: 110.5, lat: 30.5 },
      originalEvent: { clientX: 100, clientY: 100, preventDefault() {} },
      preventDefault() {},
    });
  });
  await waitFor(() => assert.ok(view.getByTestId("map-context-menu")));
  const fitsBefore = globe.state.fits.length;
  view.rerender(
    <WorkbenchMap
      mapWorkspaceId="agent"
      sessionResetKey="session-B:0"
      bbox={bbox}
      aoiBbox={bbox}
      aoiGeometry={aoi}
      scenes={[]}
      layerKey="tiandituImg"
      tiandituToken=""
      drawMode="rect"
      drawActive={false}
      onLayerChange={() => {}}
      onDrawModeChange={() => {}}
      onDrawActiveChange={() => {}}
      onClearLayers={() => {}}
      onRectDraw={() => {}}
      onPolygonDraw={() => {}}
      onPointDraw={() => {}}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={fakeImageLoader}
    />,
  );
  await waitFor(() => assert.equal(view.queryByTestId("map-context-menu"), null, "session switch must clear context menu"));
  await waitFor(() => assert.ok(globe.state.fits.length > fitsBefore, "session switch must re-allow initial camera fit"));
});

test("Carto keyless fallback swaps MapLibre basemap source to Esri Gray Canvas", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} layerKey="cartoDark" />);
  await waitFor(() => assert.ok(globe.state.map, "map must mount"));
  assert.equal(view.container.querySelector("[data-carto-fallback]")?.getAttribute("data-carto-fallback"), "true");
  const tiles: string[] = globe.state.styles[0].sources.basemap.tiles;
  assert.ok(tiles.every((u) => u.includes("World_Dark_Gray_Base")), "Carto dark keyless fallback must use Esri Dark Gray Canvas");
});

test("BoundedAoiTooltip renders on AOI hover in MapLibre and clears on mouseout", async () => {
  const globe = fakeRuntime();
  globe.state.unprojectOverride = () => ({ lng: 110.5, lat: 30.5 });
  const origClientW = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
  const origClientH = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { value: 900, configurable: true });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { value: 600, configurable: true });
  try {
    const view = render(
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        aoiName="Yangtze Study Area"
        aoiKind="polygon"
        aoiAreaKm2={1234.5}
        scenes={scenes}
        layerKey="cartoLight"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={fakeImageLoader}
      />,
    );
    await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`), "aoi layer must mount"));
    globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
      if (opts?.layers?.includes(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)) {
        return [{ properties: { kind: "aoi" } }];
      }
      return [];
    };
    act(() => {
      globe.emit("mousemove", { point: { x: 240, y: 190 }, lngLat: { lng: 110.5, lat: 30.5 } });
    });
    await waitFor(() => {
      const tooltip = view.getByRole("tooltip");
      assert.ok(tooltip.textContent?.includes("Yangtze Study Area"), "BoundedAoiTooltip must render AOI name");
    }, { timeout: 1500 });
    act(() => {
      globe.emit("mouseout", {});
    });
    await waitFor(() => {
      assert.equal(view.queryByRole("tooltip"), null, "mouseout must clear BoundedAoiTooltip");
    }, { timeout: 1500 });
  } finally {
    if (origClientW) Object.defineProperty(HTMLElement.prototype, "clientWidth", origClientW);
    if (origClientH) Object.defineProperty(HTMLElement.prototype, "clientHeight", origClientH);
  }
});

test("Swipe prefers high-res XYZ tileUrlTemplate over low-res previewDataUrl", async () => {
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();
  const loadedUrls: string[] = [];
  const trackingImageLoader = async (url: string) => {
    loadedUrls.push(url);
    return fakeImageLoader(url);
  };
  try {
    const globe = fakeRuntime();
    render(
      <Harness
        globe={globe}
        imageLoader={trackingImageLoader}
        swipeLeftLayer={{
          id: "hi-res-left",
          title: "Before",
          tileUrlTemplate: "/mock-highres-left/{z}/{x}/{y}.png",
          previewDataUrl: "data:image/png;base64,LOWRESLEFT",
          bbox,
        }}
        swipeRightLayer={{
          id: "hi-res-right",
          title: "After",
          tileUrlTemplate: "/mock-highres-right/{z}/{x}/{y}.png",
          previewDataUrl: "data:image/png;base64,LOWRESRIGHT",
          bbox,
        }}
      />,
    );
    await waitFor(() => {
      assert.ok(globe.layers.has(SWIPE_LEFT_LAYER_ID), "left swipe layer must mount");
      assert.ok(globe.layers.has(SWIPE_RIGHT_LAYER_ID), "right swipe layer must mount");
      assert.ok(loadedUrls.some((u) => u.startsWith("/mock-highres-left/")), "left swipe must load XYZ tiles");
      assert.ok(loadedUrls.some((u) => u.startsWith("/mock-highres-right/")), "right swipe must load XYZ tiles");
    });
    assert.equal(loadedUrls.includes("data:image/png;base64,LOWRESLEFT"), false, "low-res previewDataUrl must not override left XYZ tiles");
    assert.equal(loadedUrls.includes("data:image/png;base64,LOWRESRIGHT"), false, "low-res previewDataUrl must not override right XYZ tiles");
  } finally {
    resetGeeLayerStoreForTest();
    resetMapLayerStoreForTest();
  }
});

test("Hidden GEE swipe layer is not rendered in MapLibreSwipeController", async () => {
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();
  try {
    pushCloudTestLayer({
      id: "swipe-hidden-left",
      title: "Hidden Left",
      datasetId: "S2_HIDDEN",
      bbox: [110, 30, 111, 31],
      tileUrlTemplate: "/mock-hidden-left/{z}/{x}/{y}.png",
      visible: false,
      opacity: 0.9,
      pinned: false,
    });
    pushCloudTestLayer({
      id: "swipe-visible-right",
      title: "Visible Right",
      datasetId: "S2_VISIBLE",
      bbox: [110, 30, 111, 31],
      tileUrlTemplate: "/mock-visible-right/{z}/{x}/{y}.png",
      visible: true,
      opacity: 0.9,
      pinned: false,
    });
    setTestSwipeState({ enabled: true, leftLayerId: "swipe-hidden-left", rightLayerId: "swipe-visible-right", positionPct: 45 });

    const globe = fakeRuntime();
    render(
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        scenes={[]}
        layerKey="tiandituImg"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={fakeImageLoader}
      />,
    );
    await waitFor(() => {
      assert.ok(globe.layers.has(computeUnifiedBaseLayerId("swipe-visible-right")), "visible right swipe layer must mount");
    });
    assert.equal(globe.layers.has(SWIPE_LEFT_LAYER_ID), false, "hidden left swipe layer must not render");
    assert.equal(globe.layers.has(computeUnifiedBaseLayerId("swipe-hidden-left")), false, "hidden left layer must not render");
  } finally {
    resetGeeLayerStoreForTest();
    resetMapLayerStoreForTest();
  }
});

test("Single-side controlled swipe prop does not override store swipe or desync positionPct", async () => {
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();
  const loadedUrls: string[] = [];
  const trackingImageLoader = async (url: string) => {
    loadedUrls.push(url);
    return fakeImageLoader(url);
  };
  try {
    pushCloudTestLayer({
      id: "store-left-id",
      title: "Store Left",
      datasetId: "S2_LEFT",
      bbox: [110, 30, 111, 31],
      tileUrlTemplate: "/mock-store-left/{z}/{x}/{y}.png",
      visible: true,
      opacity: 0.9,
      pinned: false,
    });
    pushCloudTestLayer({
      id: "store-right-id",
      title: "Store Right",
      datasetId: "S2_RIGHT",
      bbox: [110, 30, 111, 31],
      tileUrlTemplate: "/mock-store-right/{z}/{x}/{y}.png",
      visible: true,
      opacity: 0.9,
      pinned: false,
    });
    setTestSwipeState({ enabled: true, leftLayerId: "store-left-id", rightLayerId: "store-right-id", positionPct: 33 });

    const globe = fakeRuntime();
    const view = render(
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        scenes={[]}
        layerKey="tiandituImg"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        swipeLeftLayer={{
          id: "orphan-controlled-left",
          title: "Orphan Controlled",
          tileUrlTemplate: "/mock-orphan-left/{z}/{x}/{y}.png",
          bbox,
        }}
        swipePosition={82}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={trackingImageLoader}
      />,
    );
    await waitFor(() => {
      assert.ok(globe.layers.has(SWIPE_LEFT_LAYER_ID), "store left swipe layer must mount");
      assert.ok(globe.layers.has(SWIPE_RIGHT_LAYER_ID), "store right swipe layer must mount");
      assert.ok(loadedUrls.some((u) => u.startsWith("/mock-store-left/")), "store left layer must win over unpaired controlled prop");
    });
    assert.equal(loadedUrls.some((u) => u.startsWith("/mock-orphan-left/")), false, "unpaired controlled swipeLeftLayer must not override store swipe");
    const divider = view.getByTestId("map-swipe-divider");
    assert.equal(divider.getAttribute("aria-valuenow"), "33", "unpaired controlled prop must not desync positionPct from store");
  } finally {
    resetGeeLayerStoreForTest();
    resetMapLayerStoreForTest();
  }
});

test("MultiPolygon AOI disables vertex-edit toggle and stays visibly rendered", async () => {
  const globe = fakeRuntime();
  const multiAoi = {
    type: "MultiPolygon",
    coordinates: [
      [[[110, 30], [110.5, 30], [110.5, 30.5], [110, 30.5], [110, 30]]],
      [[[110.6, 30.6], [111, 30.6], [111, 31], [110.6, 31], [110.6, 30.6]]],
    ],
  };
  const view = render(
    <WorkbenchMap
      mapWorkspaceId="manual"
      bbox={bbox}
      aoiBbox={bbox}
      aoiGeometry={multiAoi}
      scenes={[]}
      layerKey="tiandituImg"
      tiandituToken=""
      drawMode="rect"
      drawActive={false}
      onLayerChange={() => {}}
      onDrawModeChange={() => {}}
      onDrawActiveChange={() => {}}
      onClearLayers={() => {}}
      onRectDraw={() => {}}
      onPolygonDraw={() => {}}
      onPointDraw={() => {}}
      globeRuntimeLoader={async () => globe.runtime}
      globeImageLoader={fakeImageLoader}
    />,
  );
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`), "MultiPolygon AOI layer must mount"));
  assert.equal(view.queryByTestId("map-tool-btn-edit-vertices"), null, "MultiPolygon AOI must not show edit-vertices in toolbar");
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  await waitFor(() => assert.ok(view.getByTestId("map-layers-popover")));
  assert.equal(view.queryByTestId("gis-layer-aoi-edit-vertices-btn"), null, "MultiPolygon AOI must disable vertex-edit toggle in Layer Panel");
  assert.equal(globe.layers.get(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)?.layout?.visibility, "visible", "MultiPolygon AOI fill must stay visible");
  assert.equal(globe.layers.get(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-outline`)?.layout?.visibility, "visible", "MultiPolygon AOI outline must stay visible");
});

test("vertex drag in edit mode updates AOI geometry without yanking camera, while external fitBbox still focuses", async () => {
  const globe = fakeRuntime();
  const initialRing: [number, number][] = [[110, 30], [111, 30], [111, 31], [110, 31], [110, 30]];
  function EditHarness() {
    const [currentBbox, setCurrentBbox] = useState<Bbox>(bbox);
    const [currentGeom, setCurrentGeom] = useState<any>({ type: "Polygon", coordinates: [initialRing] });
    const [drawMode, setDrawMode] = useState<WorkbenchDrawMode>("rect");
    const [drawActive, setDrawActive] = useState(false);
    return (
      <div style={{ width: 900, height: 600 }}>
        <WorkbenchMap
          mapWorkspaceId="manual"
          bbox={currentBbox}
          aoiBbox={currentBbox}
          aoiGeometry={currentGeom}
          scenes={[]}
          layerKey="cartoLight"
          tiandituToken=""
          drawMode={drawMode}
          drawActive={drawActive}
          onLayerChange={() => {}}
          onDrawModeChange={setDrawMode}
          onDrawActiveChange={setDrawActive}
          onClearLayers={() => {}}
          onRectDraw={(next) => setCurrentBbox(next)}
          onPolygonDraw={(ring) => {
            const lons = ring.map(([lon]) => lon);
            const lats = ring.map(([, lat]) => lat);
            setCurrentGeom({ type: "Polygon", coordinates: [ring] });
            setCurrentBbox({
              west: Math.min(...lons),
              south: Math.min(...lats),
              east: Math.max(...lons),
              north: Math.max(...lats),
              crs: "EPSG:4326",
            });
          }}
          onPointDraw={() => {}}
          globeRuntimeLoader={async () => globe.runtime}
          globeImageLoader={fakeImageLoader}
        />
        <button
          type="button"
          data-testid="btn-external-aoi-change"
          onClick={() => {
            const extBbox = { west: 115, south: 33, east: 117, north: 35, crs: "EPSG:4326" };
            setCurrentBbox(extBbox);
            setCurrentGeom({
              type: "Polygon",
              coordinates: [[[115, 33], [117, 33], [117, 35], [115, 35], [115, 33]]],
            });
          }}
        >
          External AOI
        </button>
        <output data-testid="current-aoi-bbox">{JSON.stringify(currentBbox)}</output>
      </div>
    );
  }

  const view = render(<EditHarness />);
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`), "AOI layer must mount"));
  await waitFor(() => assert.ok(globe.state.fits.length >= 1, "initial fitBounds must settle"));

  // Enter vertex-edit mode via Layer Panel AOI row
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(await view.findByTestId("gis-layer-aoi-edit-vertices-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("aoi-vertex-edit-bar"));
    const features = (globe.sources.get("aoi") as any)?.data?.features ?? [];
    assert.ok(features.some((f: any) => f.properties?.kind === "vertex"), "vertex handles must render");
  });

  const fitsBeforeDrag = globe.state.fits.length;
  const fliesBeforeDrag = globe.state.flies.length;

  globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
    if (opts?.layers?.includes("aoi-vertices")) {
      return [{ properties: { kind: "vertex", index: 1 } }];
    }
    return [];
  };

  act(() => {
    globe.emit("mousedown", { point: { x: 111, y: 30 }, preventDefault() {} });
    globe.emit("mousemove", { point: { x: 113, y: 29 } });
    globe.emit("mouseup", { point: { x: 113, y: 29 } });
  });

  await waitFor(() => {
    const parsed = JSON.parse(view.getByTestId("current-aoi-bbox").textContent || "{}");
    assert.equal(parsed.east, 113);
    assert.equal(parsed.south, 29);
  });

  // Releasing vertex drag must NOT yank camera via fitBounds or flyTo
  assert.equal(globe.state.fits.length, fitsBeforeDrag, "vertex drag must not call fitBounds");
  assert.equal(globe.state.flies.length, fliesBeforeDrag, "vertex drag must not call flyTo");

  // Exit edit mode via the floating Finish button and trigger an external fitBbox update
  fireEvent.click(view.getByTestId("aoi-vertex-edit-done-btn"));
  assert.equal(view.queryByTestId("aoi-vertex-edit-bar"), null);
  fireEvent.click(view.getByTestId("btn-external-aoi-change"));

  await waitFor(() => assert.ok(globe.state.fits.length > fitsBeforeDrag, "external fitBbox must focus camera"));
  const lastFit = globe.state.fits.at(-1);
  assert.deepEqual(lastFit.bounds, [[115, 33], [117, 35]]);
  assert.ok(
    typeof lastFit.options?.padding === "object" && lastFit.options.padding.left >= 76,
    "focus fitBounds must include left padding clearing the floating toolbar",
  );
});

test("cancelling vertex edit via Escape or Cancel without dragging preserves AOI metadata and skips onPolygonDraw", async () => {
  const globe = fakeRuntime();
  let polygonDrawCalls = 0;
  const adminPoly = {
    type: "Polygon",
    coordinates: [[[101.82, 23.09], [102.62, 23.09], [102.62, 23.43], [101.82, 23.43], [101.82, 23.09]]],
  };
  const adminBbox = { west: 101.82, south: 23.09, east: 102.62, north: 23.43, crs: "EPSG:4326" };

  const view = render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={adminBbox}
        aoiBbox={adminBbox}
        aoiGeometry={adminPoly}
        scenes={[]}
        layerKey="cartoLight"
        tiandituToken=""
        drawMode="polygon"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {
          polygonDrawCalls += 1;
        }}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={fakeImageLoader}
      />
    </div>,
  );
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`), "AOI layer must mount"));

  // Enter edit mode and press Escape untouched
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(await view.findByTestId("gis-layer-aoi-edit-vertices-btn"));
  await waitFor(() => assert.ok(view.getByTestId("aoi-vertex-edit-bar")));
  fireEvent.keyDown(window, { key: "Escape" });
  await waitFor(() => assert.equal(view.queryByTestId("aoi-vertex-edit-bar"), null));
  assert.equal(polygonDrawCalls, 0, "untouched Escape must not invoke onPolygonDraw");

  // Re-enter edit mode and click Cancel untouched
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  fireEvent.click(await view.findByTestId("gis-layer-aoi-edit-vertices-btn"));
  await waitFor(() => assert.ok(view.getByTestId("aoi-vertex-edit-bar")));
  fireEvent.click(view.getByTestId("aoi-vertex-edit-cancel-btn"));
  await waitFor(() => assert.equal(view.queryByTestId("aoi-vertex-edit-bar"), null));
  assert.equal(polygonDrawCalls, 0, "untouched Cancel must not invoke onPolygonDraw");
});

test("cancelling a dirty vertex edit on Feature or FeatureCollection restores the original non-rectangular ring", async () => {
  const originalRing: [number, number][] = [
    [110.0, 30.0],
    [112.0, 30.2],
    [111.5, 31.6],
    [110.3, 31.1],
    [110.0, 30.0],
  ];
  const polyBbox: Bbox = { west: 110.0, south: 30.0, east: 112.0, north: 31.6, crs: "EPSG:4326" };
  const cases: Array<{ name: string; cancelVia: "escape" | "button"; wrap: (ring: [number, number][]) => Json }> = [
    {
      name: "Feature",
      cancelVia: "escape",
      wrap: (ring) => ({
        type: "Feature",
        properties: {},
        geometry: { type: "Polygon", coordinates: [ring] },
      }),
    },
    {
      name: "FeatureCollection",
      cancelVia: "button",
      wrap: (ring) => ({
        type: "FeatureCollection",
        features: [
          {
            type: "Feature",
            properties: {},
            geometry: { type: "Polygon", coordinates: [ring] },
          },
        ],
      }),
    },
  ];

  for (const tc of cases) {
    const globe = fakeRuntime();
    const polygonDraws: [number, number][][] = [];
    function WrappedEditHarness() {
      const [currentGeom, setCurrentGeom] = useState<Json>(tc.wrap(originalRing));
      return (
        <div style={{ width: 900, height: 600 }}>
          <WorkbenchMap
            mapWorkspaceId="manual"
            bbox={polyBbox}
            aoiBbox={polyBbox}
            aoiGeometry={currentGeom}
            scenes={[]}
            layerKey="cartoLight"
            tiandituToken=""
            drawMode="polygon"
            drawActive={false}
            onLayerChange={() => {}}
            onDrawModeChange={() => {}}
            onDrawActiveChange={() => {}}
            onClearLayers={() => {}}
            onRectDraw={() => {}}
            onPolygonDraw={(ring) => {
              polygonDraws.push(ring);
              setCurrentGeom(tc.wrap(ring));
            }}
            onPointDraw={() => {}}
            globeRuntimeLoader={async () => globe.runtime}
            globeImageLoader={fakeImageLoader}
          />
        </div>
      );
    }

    const view = render(<WrappedEditHarness />);
    await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`), `${tc.name}: AOI layer must mount`));

    fireEvent.click(view.getByTestId("map-tool-btn-layers"));
    fireEvent.click(await view.findByTestId("gis-layer-aoi-edit-vertices-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("aoi-vertex-edit-bar"), `${tc.name}: edit bar must open`);
      const features = (globe.sources.get("aoi") as any)?.data?.features ?? [];
      assert.ok(features.some((f: any) => f.properties?.kind === "vertex"), `${tc.name}: vertex handles must render`);
    });

    globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
      if (opts?.layers?.includes("aoi-vertices")) {
        return [{ properties: { kind: "vertex", index: 1 } }];
      }
      return [];
    };

    act(() => {
      globe.emit("mousedown", { point: { x: 112.0, y: 30.2 }, preventDefault() {} });
      globe.emit("mousemove", { point: { x: 113.0, y: 29.5 } });
      globe.emit("mouseup", { point: { x: 113.0, y: 29.5 } });
    });

    await waitFor(() => assert.equal(polygonDraws.length, 1, `${tc.name}: drag must emit modified ring`));

    if (tc.cancelVia === "escape") {
      fireEvent.keyDown(window, { key: "Escape" });
    } else {
      fireEvent.click(view.getByTestId("aoi-vertex-edit-cancel-btn"));
    }

    await waitFor(() => {
      assert.equal(view.queryByTestId("aoi-vertex-edit-bar"), null, `${tc.name}: edit bar must close`);
      assert.equal(polygonDraws.length, 2, `${tc.name}: cancel must restore original ring`);
    });
    assert.deepEqual(
      polygonDraws[1],
      originalRing,
      `${tc.name}: cancel must restore original non-rectangular ring, not its bounding box`,
    );
    view.unmount();
  }
});

test("double-clicking a stacked scene footprint focuses camera and closes activeStackScenes popover", async () => {
  const globe = fakeRuntime();
  const stackedBbox = { west: 112.0, south: 31.0, east: 114.5, north: 33.2, crs: "EPSG:4326" };
  const stackedPoly = {
    type: "Polygon",
    coordinates: [[[112.0, 31.0], [114.5, 31.0], [114.5, 33.2], [112.0, 33.2], [112.0, 31.0]]],
  };
  const stackedScenes: SceneRow[] = [
    {
      ...scenes[0]!,
      scene_id: "S1A_STACK_1",
      product_key: "S1A_STACK_1",
      acquisition_datetime: "2026-01-01T10:00:00Z",
      footprint_bbox: stackedBbox,
      footprint_geojson: stackedPoly,
    },
    {
      ...scenes[0]!,
      scene_id: "S1A_STACK_2",
      product_key: "S1A_STACK_2",
      acquisition_datetime: "2026-01-13T10:00:00Z",
      footprint_bbox: stackedBbox,
      footprint_geojson: stackedPoly,
    },
  ];
  const selectedIds: string[] = [];
  const view = render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchMap
        mapWorkspaceId="manual"
        declutter
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        scenes={stackedScenes}
        selectedSceneId={null}
        stackScenesFor={() => stackedScenes}
        onSceneSelect={(id) => selectedIds.push(id)}
        layerKey="cartoLight"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={fakeImageLoader}
      />
    </div>,
  );
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`), "scene layer must mount"));
  await waitFor(() => assert.ok(globe.state.fits.length >= 1, "initial fitBounds must settle"));

  globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
    if (opts?.layers?.includes(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`) || opts?.layers?.includes("globe-selected-fill")) {
      return [{ properties: { sceneId: "S1A_STACK_1" } }];
    }
    return [];
  };

  const plus = view.getByTestId("map-tool-btn-zoom-in");
  fireEvent.click(plus);
  // Click #1 opens the stacked-scene picker popover
  act(() => {
    globe.emit("click", { point: { x: 113, y: 32 }, originalEvent: { detail: 1 } });
  });
  await waitFor(() => assert.ok(view.getByRole("dialog"), "click #1 on stacked footprint opens stack popover"));

  // Click #2 (detail: 2) followed by dblclick must focus the scene and dismiss the stack popover
  const fitsBeforeDbl = globe.state.fits.length;
  let prevented = false;
  let origPrevented = false;
  act(() => {
    globe.emit("click", { point: { x: 113, y: 32 }, originalEvent: { detail: 2 } });
    globe.emit("dblclick", {
      point: { x: 113, y: 32 },
      preventDefault() { prevented = true; },
      originalEvent: { detail: 2, preventDefault() { origPrevented = true; } },
    });
  });

  assert.equal(prevented, true, "dblclick must preventDefault on MapLibre event");
  assert.equal(origPrevented, true, "dblclick must preventDefault on originalEvent");
  await waitFor(() => assert.equal(view.queryByRole("dialog"), null, "dblclick must close activeStackScenes popover"));
  await waitFor(() => assert.ok(globe.state.fits.length > fitsBeforeDbl, "dblclick on stacked footprint must focus camera via fitBounds"));
  assert.deepEqual(globe.state.fits.at(-1).bounds, [[112.0, 31.0], [114.5, 33.2]]);
  assert.equal(selectedIds.at(-1), "S1A_STACK_1", "dblclick must select the focused scene");
  const focusedZoom = globe.state.zoom;
  fireEvent.click(plus);
  assert.equal(globe.state.zoom, focusedZoom + 1, "zoom from the focused scene, not the old button target");
});

test("manual GEE zoom requests refocus on repeated bounds and expire button zoom", async () => {
  resetGeeLayerStoreForTest();
  try {
    const globe = fakeRuntime();
    const view = render(<Harness globe={globe} />);
    await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)));
    const plus = view.getByTestId("map-tool-btn-zoom-in");
    act(() => {
      pushCloudTestLayer({
        id: "local-focus", title: "Local raster", datasetId: "local_raster", operation: "raster",
        sourceKind: "local_raster", bbox: [20, 21, 22, 23], visMin: 0, visMax: 1, palette: [], unit: "",
      });
    });
    await waitFor(() => assert.deepEqual(globe.state.fits.at(-1).bounds, [[20, 21], [22, 23]]));
    act(() => {
      zoomTestBbox([11, 20, 15, 22]);
      requestZoomToBbox("manual", bbox);
    });
    assert.deepEqual(globe.state.fits.at(-1).bounds, [[110, 30], [111, 31]]);
    fireEvent.click(plus);
    for (let i = 0; i < 2; i++) {
      const before = globe.state.fits.length;
      act(() => zoomTestBbox([12, 30, 14, 32]));
      await waitFor(() => assert.ok(globe.state.fits.length > before));
      assert.deepEqual(globe.state.fits.at(-1).bounds, [[12, 30], [14, 32]]);
      fireEvent.click(plus);
      assert.equal(globe.state.zoom, 6);
    }
  } finally {
    cleanup();
    resetGeeLayerStoreForTest();
  }
});

test("completed button zoom and touch gestures release the in-flight zoom target", async () => {
  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} />);
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)));
  const plus = view.getByTestId("map-tool-btn-zoom-in");
  for (const event of ["zoomend", "moveend", "touchstart"]) {
    fireEvent.click(plus);
    act(() => {
      if (event === "touchstart") globe.state.canvas.dispatchEvent(new window.Event(event));
      else globe.emit(event);
      globe.state.zoom = 10;
    });
    fireEvent.click(plus);
    assert.equal(globe.state.zoom, 11, event);
  }
});

test("reverse image completion preserves the full store order below AOI", async () => {
  const globe = fakeRuntime();
  const pending = new Map<string, () => void>();
  const url = "https://example.invalid/top.png";
  render(<Harness globe={globe} pinnedPreviews={[{
    identity: "top", sceneId: "top", productKey: "top", url, bbox, tileLayer: null,
  }]} imageLoader={(src) => new Promise((resolve) => {
    pending.set(src, () => resolve(document.createElement("img")));
  })} />);
  await waitFor(() => assert.ok(pending.has(url) && pending.has(overlay.previewDataUrl!)));
  await act(async () => pending.get(url)!());
  await act(async () => pending.get(overlay.previewDataUrl!)!());
  const order = globe.state.layerOrder;
  const bottom = order.findIndex(id => id === computeUnifiedBaseLayerId("geodata:active"));
  const top = order.findIndex(id => id.startsWith("eostage-uni-lyr-preview_"));
  const aoiIdx = order.indexOf(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`);
  assert.ok(bottom >= 0 && top >= 0 && bottom < aoiIdx && top < aoiIdx);
});

test("WorkbenchMap intersects stackScenesFor with rendered scenes so hidden members never trigger stack picker", async () => {
  const globe = fakeRuntime();
  const stackedBbox: Bbox = { west: 112.2, south: 31.2, east: 113.8, north: 32.8, crs: "EPSG:4326" };
  const stackedPoly = {
    type: "Polygon",
    coordinates: [[[112.2, 31.2], [113.8, 31.2], [113.8, 32.8], [112.2, 32.8], [112.2, 31.2]]],
  };
  const sceneA: SceneRow = {
    scene_id: "OPERA_STACK_HIDDEN_A",
    file_name: "OPERA_STACK_HIDDEN_A.nc",
    platform: "OPERA-S1",
    product_type: "DISP-S1",
    beam_mode: "IW",
    polarization: "VV",
    orbit_direction: "ASCENDING",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: 11116,
    has_url: true,
    acquisition_datetime: "2026-01-01T10:00:00Z",
    footprint_bbox: stackedBbox,
    footprint_geojson: stackedPoly,
  };
  const sceneB: SceneRow = {
    scene_id: "OPERA_STACK_VISIBLE_B",
    file_name: "OPERA_STACK_VISIBLE_B.nc",
    platform: "OPERA-S1",
    product_type: "DISP-S1",
    beam_mode: "IW",
    polarization: "VV",
    orbit_direction: "ASCENDING",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: 11116,
    has_url: true,
    acquisition_datetime: "2026-01-13T10:00:00Z",
    footprint_bbox: stackedBbox,
    footprint_geojson: stackedPoly,
  };
  const selectedIds: string[] = [];
  const view = render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchMap
        mapWorkspaceId="manual"
        declutter
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        scenes={[sceneB]}
        selectedSceneId={null}
        stackScenesFor={() => [sceneA, sceneB]}
        onSceneSelect={(id) => selectedIds.push(id)}
        layerKey="cartoLight"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={fakeImageLoader}
      />
    </div>,
  );
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`), "scene layer must mount"));
  globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
    if (opts?.layers?.includes(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`) || opts?.layers?.includes("globe-selected-fill")) {
      return [{ properties: { sceneId: sceneB.scene_id } }];
    }
    return [];
  };
  act(() => {
    globe.emit("click", { point: { x: 113, y: 32 }, originalEvent: { detail: 1 } });
  });
  assert.equal(view.queryByRole("dialog"), null, "hidden scene A must not cause stack picker to open");
  assert.deepEqual(selectedIds, [sceneB.scene_id], "visible scene B must be selected directly");
});

test("3D globe static image preview survives concurrent hover/selection syncs and mounts cleanly", async () => {
  resetMapLayerStoreForTest();
  const globe = fakeRuntime();
  let resolveImg!: (img: HTMLImageElement) => void;
  const deferredImageLoader = () => new Promise<HTMLImageElement>((resolve) => {
    resolveImg = resolve;
  });
  const previewBbox = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" };
  const view = render(
    <Harness
      globe={globe}
      overlayEnabled={false}
      imageLoader={deferredImageLoader}
      pinnedPreviews={[{
        identity: "worldcover-2021",
        sceneId: "ESA_WorldCover_2021",
        url: "data:image/png;base64,iVBORw0KGgo=",
        bbox: previewBbox,
        tileLayer: null,
      }]}
      sceneList={[{
        scene_id: "ESA_WorldCover_2021",
        product_key: "ESA_WorldCover_2021",
        dataset: "landcover.esa_worldcover",
        platform: "ESA WorldCover",
        product_type: "MAP",
        beam_mode: "",
        polarization: "",
        acquisition_datetime: "2021-01-01T00:00:00Z",
        orbit_direction: "",
        footprint_bbox: previewBbox,
      }]}
    />,
  );
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)));
  await waitFor(() => assert.equal(typeof resolveImg, "function", "image loader must be invoked"));

  // Trigger a concurrent store/layer sync (updating opacity while the preview image
  // is still in-flight). The in-flight load must survive and mount with the latest opacity.
  await act(async () => {
    setLayerOpacity("manual", "preview:worldcover-2021", 0.85);
  });

  // Resolve the in-flight image load; it must NOT be silently dropped by an unrelated sync.
  await act(async () => {
    resolveImg({ width: 64, height: 64 } as HTMLImageElement);
  });
  await waitFor(() => {
    const previewLayerId = globe.layers.has(computeUnifiedBaseLayerId("preview:worldcover-2021")) ? computeUnifiedBaseLayerId("preview:worldcover-2021") : undefined;
    assert.ok(previewLayerId, "3D globe image preview layer must mount after in-flight sync");
    const mountedOpacity = globe.state.paints.get(`${previewLayerId}:raster-opacity`)
      ?? globe.layers.get(previewLayerId)?.paint?.["raster-opacity"];
    assert.equal(mountedOpacity, 0.85);
  });
});

test("3D globe raster tile preview clamps polar bounds into valid Web Mercator range", async () => {
  resetMapLayerStoreForTest();
  const globe = fakeRuntime();
  const view = render(
    <Harness
      globe={globe}
      pinnedPreviews={[{
        identity: "worldcover-tile",
        sceneId: "ESA_WorldCover_Tile",
        url: null,
        bbox: { west: -180, south: -90, east: 180, north: 90, crs: "EPSG:4326" },
        tileLayer: {
          identity: "worldcover-tile",
          urlTemplate: "https://tiles.example.test/{z}/{x}/{y}.png",
          attribution: "ESA",
        },
      }]}
    />,
  );
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => {
    const tileSourceId = globe.sources.has(computeUnifiedSourceId("preview:worldcover-tile")) ? computeUnifiedSourceId("preview:worldcover-tile") : undefined;
    assert.ok(tileSourceId, "3D globe raster tile preview source must mount");
    const spec = globe.sources.get(tileSourceId)!;
    assert.equal(spec.bounds?.[0], -180);
    assert.ok(Math.abs((spec.bounds?.[1] ?? 0) - (-85.051129)) < 0.001);
    assert.equal(spec.bounds?.[2], 180);
    assert.ok(Math.abs((spec.bounds?.[3] ?? 0) - 85.051129) < 0.001);
  });
});

test("3D globe rapid preview add -> remove -> re-add invalidates superseded in-flight loads without reviving stale callbacks", async () => {
  resetMapLayerStoreForTest();
  const globe = fakeRuntime();
  const pendingResolvers: Array<{ url: string; resolve: (img: HTMLImageElement) => void }> = [];
  const deferredImageLoader = (url: string) => new Promise<HTMLImageElement>((resolve) => {
    pendingResolvers.push({ url, resolve });
  });

  const previewBbox = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" };
  const preview = {
    identity: "rapid-quicklook",
    sceneId: "RAPID_SCENE_1",
    url: "data:image/png;base64,RAPID_PAYLOAD_A",
    bbox: previewBbox,
    tileLayer: null,
  };

  const view = render(
    <Harness
      globe={globe}
      overlayEnabled={false}
      imageLoader={deferredImageLoader}
      pinnedPreviews={[preview]}
    />,
  );
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)));
  await waitFor(() => assert.equal(pendingResolvers.length, 1, "initial preview load must start"));

  // Rapidly remove the preview while load #1 is still in flight.
  view.rerender(
    <Harness
      globe={globe}
      overlayEnabled={false}
      imageLoader={deferredImageLoader}
      pinnedPreviews={[]}
    />,
  );

  // Immediately re-add the same preview (same sourceId), triggering load #2 with a fresh token.
  view.rerender(
    <Harness
      globe={globe}
      overlayEnabled={false}
      imageLoader={deferredImageLoader}
      pinnedPreviews={[preview]}
    />,
  );
  await waitFor(() => assert.equal(pendingResolvers.length, 2, "re-added preview must issue a fresh image load"));

  // Resolve stale load #1 first: it must be ignored and must not mount stale image data.
  const staleImg = { width: 1, height: 1, alt: "stale" } as unknown as HTMLImageElement;
  await act(async () => {
    pendingResolvers[0]!.resolve(staleImg);
  });
  assert.notEqual(
    (globe.sources.get(computeUnifiedSourceId("preview:rapid-quicklook")) as any)?.image,
    staleImg,
    "superseded in-flight callback must not mount stale image",
  );

  // Resolve fresh load #2: it must mount cleanly with the new image.
  const freshImg = { width: 256, height: 256, alt: "fresh" } as unknown as HTMLImageElement;
  await act(async () => {
    pendingResolvers[1]!.resolve(freshImg);
  });
  const mountedSourceId = await waitFor(() => {
    const id = computeUnifiedSourceId("preview:rapid-quicklook");
    assert.ok(globe.sources.has(id), "fresh re-added preview load must mount");
    return id;
  });
  assert.equal((globe.sources.get(mountedSourceId) as any).image, freshImg);

  // Remove the mounted preview and verify cleanup, then add + remove a third preview in-flight.
  const transientPreview = {
    identity: "transient-quicklook",
    sceneId: "TRANSIENT_SCENE_2",
    url: "data:image/png;base64,TRANSIENT_PAYLOAD_B",
    bbox: previewBbox,
    tileLayer: null,
  };
  view.rerender(
    <Harness
      globe={globe}
      overlayEnabled={false}
      imageLoader={deferredImageLoader}
      pinnedPreviews={[transientPreview]}
    />,
  );
  await waitFor(() => assert.equal(globe.sources.has(mountedSourceId), false, "removed preview source must be pruned"));
  await waitFor(() => assert.equal(pendingResolvers.length, 3, "transient preview load must start"));

  view.rerender(
    <Harness
      globe={globe}
      overlayEnabled={false}
      imageLoader={deferredImageLoader}
      pinnedPreviews={[]}
    />,
  );
  await act(async () => {
    pendingResolvers[2]!.resolve({ width: 128, height: 128 } as HTMLImageElement);
  });
  assert.equal(
    Array.from(globe.sources.keys()).some((id) => id.startsWith("globe-image-preview:transient-quicklook")),
    false,
    "removed in-flight preview callback must not revive source after pruning",
  );
});

test("onImageOverlayError notifies only for current rejecting overlays and WorkbenchMap forwards pinned preview errors", async () => {
  resetMapLayerStoreForTest();
  const globe = fakeRuntime();
  const pendingRejects: Array<{ url: string; reject: (err: Error) => void }> = [];
  const failingLoader = (url: string) => new Promise<HTMLImageElement>((_resolve, reject) => {
    pendingRejects.push({ url, reject });
  });

  const directErrors: string[] = [];
  const previewBbox: Bbox = { west: 102, south: 21, east: 103, north: 22, crs: "EPSG:4326" };
  const baseLayers = {
    aoi: { type: "FeatureCollection" as const, features: [] },
    scenes: { type: "FeatureCollection" as const, features: [] },
    selectedScenes: { type: "FeatureCollection" as const, features: [] },
    images: [{ id: "preview:N21E099", bbox: previewBbox, url: "https://worldcover.example.test/N21E099.png" }],
    externalVectors: [],
  };

  // 1) Direct WorkbenchGlobeMap: current rejection calls onImageOverlayError(img.id)
  const directView = render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchGlobeMap
        projection="mercator"
        basemapKey="cartoLight"
        tiandituToken=""
        fitBbox={previewBbox}
        layers={baseLayers}
        onImageOverlayError={(id) => directErrors.push(id)}
        loadRuntime={async () => globe.runtime}
        loadImage={failingLoader}
      />
    </div>,
  );
  await waitFor(() => assert.equal(pendingRejects.length, 1, "first overlay load must start"));
  await act(async () => {
    pendingRejects[0]!.reject(new Error("CORS blocked"));
  });
  await waitFor(() => assert.deepEqual(directErrors, ["preview:N21E099"]));

  // 2) Superseded / removed overlay rejection must NOT invoke onImageOverlayError
  directView.rerender(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchGlobeMap
        projection="mercator"
        basemapKey="cartoLight"
        tiandituToken=""
        fitBbox={previewBbox}
        layers={{
          ...baseLayers,
          images: [{ id: "preview:N21E099", bbox: previewBbox, url: "https://worldcover.example.test/N21E099-v2.png" }],
        }}
        onImageOverlayError={(id) => directErrors.push(id)}
        loadRuntime={async () => globe.runtime}
        loadImage={failingLoader}
      />
    </div>,
  );
  await waitFor(() => assert.equal(pendingRejects.length, 2, "second overlay load must start"));

  // Remove the overlay before load #2 settles
  directView.rerender(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchGlobeMap
        projection="mercator"
        basemapKey="cartoLight"
        tiandituToken=""
        fitBbox={previewBbox}
        layers={{ ...baseLayers, images: [] }}
        onImageOverlayError={(id) => directErrors.push(id)}
        loadRuntime={async () => globe.runtime}
        loadImage={failingLoader}
      />
    </div>,
  );
  await act(async () => {
    pendingRejects[1]!.reject(new Error("stale rejection"));
  });
  assert.deepEqual(directErrors, ["preview:N21E099"], "removed overlay rejection must not invoke onImageOverlayError");
  directView.unmount();

  // 3) End-to-end WorkbenchMap forwarding: pinned preview error triggers onPinnedPreviewError(entry.sceneId)
  const mapGlobe = fakeRuntime();
  const pinnedErrors: string[] = [];
  const mapRejects: Array<(err: Error) => void> = [];
  render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchMap
        bbox={previewBbox}
        aoiBbox={previewBbox}
        aoiGeometry={aoi as any}
        scenes={[]}
        pinnedPreviews={[{
          identity: "ESA_WorldCover_N21E099",
          sceneId: "N21E099",
          productKey: "ESA_WorldCover_N21E099",
          url: "https://nocors.example.test/N21E099.png",
          bbox: previewBbox,
          tileLayer: null,
        }]}
        onPinnedPreviewError={(sceneId) => pinnedErrors.push(sceneId)}
        layerKey="cartoLight"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => mapGlobe.runtime}
        globeImageLoader={() => new Promise<HTMLImageElement>((_resolve, reject) => {
          mapRejects.push(reject);
        })}
      />
    </div>,
  );
  await waitFor(() => assert.equal(mapRejects.length, 1, "WorkbenchMap pinned preview load must start"));
  await act(async () => {
    mapRejects[0]!(new Error("non-CORS host"));
  });
  await waitFor(() => assert.deepEqual(pinnedErrors, ["N21E099"]));
});

test("consecutive image overlay rejections across hover resync while getPreviewAsset fallback is pending keep preview pinned and render fallback data URL", async () => {
  resetMapLayerStoreForTest();
  clearAllTopToastsForTest();
  const remoteThumbUrl = "https://bhoonidhi.nrsc.gov.in/stac/PRODUCTJPGS/NISAR/SSAR/test.jpg";
  const fallbackDataUrl = "data:image/jpeg;base64,FALLBACK_OK";
  const previewBbox: Bbox = { west: 80, south: 31, east: 83, north: 34, crs: "EPSG:4326" };
  const raceScene = projectSarProductToScene({
    product_key: "PROVIDER::isro.nrsc.bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::NISAR_RACE_TEST",
    provider_product_key: "PROVIDER::isro.nrsc.bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::NISAR_RACE_TEST",
    provider_product_id: "NISAR_RACE_TEST",
    product_id: "NISAR_RACE_TEST",
    scene_id: "NISAR_RACE_SCENE_1",
    provider: "isro.nrsc.bhoonidhi",
    dataset: "sar.nisar.s.ssar.rslc.v1",
    footprint_bbox: previewBbox,
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[80, 31], [83, 31], [83, 34], [80, 34], [80, 31]]],
    },
    assets: [{
      role: "thumbnail",
      url: remoteThumbUrl,
      file_name: "test.jpg",
      media_type: "image/jpeg",
      size_bytes: null,
    }],
    native_metadata: { logical_dataset: "sar.nisar.s.ssar.rslc.v1" },
  } as SarProduct);

  let previewAssetCalls = 0;
  let resolvePreviewAsset!: (value: unknown) => void;
  const baseBridge = createWorkbenchTestDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...baseBridge,
    application: {
      ...baseBridge.application,
      previewAsset: async () => {
        previewAssetCalls += 1;
        return new Promise((resolve) => {
          resolvePreviewAsset = resolve;
        }) as any;
      },
    },
  });

  const globe = fakeRuntime();
  globe.state.unprojectOverride = () => ({ lng: 81.5, lat: 32.5 });
  const remoteRejects: Array<(err: Error) => void> = [];
  const loadedFallbackUrls: string[] = [];
  const fallbackImg = { width: 128, height: 128, src: fallbackDataUrl } as unknown as HTMLImageElement;

  const raceImageLoader = (url: string) => {
    if (url === remoteThumbUrl) {
      return new Promise<HTMLImageElement>((_resolve, reject) => {
        remoteRejects.push(reject);
      });
    }
    loadedFallbackUrls.push(url);
    return Promise.resolve(fallbackImg);
  };

  function FallbackRaceHarness() {
    const preview = useWorkbenchMapPreview({
      scenes: [raceScene],
      batchId: "batch-fallback-race-1",
      explicitToggleMode: true,
    });
    return (
      <div style={{ width: 900, height: 600 }}>
        <TopCenterToastHost />
        <button
          type="button"
          data-testid="pin-race-scene"
          onClick={() => preview.togglePinPreviewScene(raceScene)}
        >
          pin
        </button>
        <output data-testid="race-pinned-size">{preview.pinnedPreviewIds.size}</output>
        <output data-testid="race-pinned-url">{preview.pinnedPreviews[0]?.url ?? ""}</output>
        <WorkbenchMap
          bbox={previewBbox}
          aoiBbox={previewBbox}
          aoiGeometry={raceScene.footprint_geojson as any}
          scenes={[raceScene]}
          hoveredSceneId={preview.mappedHoveredSceneId}
          onSceneHover={(id) => preview.setHoveredSceneId(id)}
          pinnedPreviews={preview.pinnedPreviews}
          onPinnedPreviewError={preview.handlePinnedPreviewError}
          layerKey="cartoLight"
          tiandituToken=""
          drawMode="rect"
          drawActive={false}
          onLayerChange={() => {}}
          onDrawModeChange={() => {}}
          onDrawActiveChange={() => {}}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
          globeRuntimeLoader={async () => globe.runtime}
          globeImageLoader={raceImageLoader}
        />
      </div>
    );
  }

  try {
    const view = render(<FallbackRaceHarness />);
    await waitFor(() => assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`), "scene layer must mount"));

    // Pin the scene so WorkbenchGlobeMap starts loading the direct HTTPS URL.
    fireEvent.click(view.getByTestId("pin-race-scene"));
    assert.equal(view.getByTestId("race-pinned-size").textContent, "1");
    assert.equal(view.getByTestId("race-pinned-url").textContent, remoteThumbUrl);
    await waitFor(() => assert.equal(remoteRejects.length, 1, "initial overlay load must start"));

    // 1) First rejection clears failed overlay request in WorkbenchGlobeMap and kicks off deferred getPreviewAsset.
    await act(async () => {
      remoteRejects[0]!(new Error("CORS blocked attempt 1"));
    });
    await waitFor(() => assert.equal(previewAssetCalls, 1, "first rejection must start getPreviewAsset fallback"));
    assert.equal(view.getByTestId("race-pinned-size").textContent, "1");
    assert.equal(view.queryByTestId("top-center-toast"), null);

    // 2) Hovering the scene triggers a resync while getPreviewAsset is still pending:
    //    unified renderer avoids hammering the failed remote URL, keeps scene pinned, and shows no toast.
    globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
      if (opts?.layers?.includes(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`)) {
        return [{ properties: { sceneId: sceneProductKey(raceScene) } }];
      }
      return [];
    };
    act(() => {
      globe.emit("mousemove", { point: { x: 200, y: 180 }, lngLat: { lng: 81.5, lat: 32.5 } });
    });
    assert.equal(previewAssetCalls, 1, "duplicate hover while fallback is in flight must not start a second fallback");
    assert.equal(view.getByTestId("race-pinned-size").textContent, "1", "scene must stay pinned while fallback is pending");
    assert.equal(view.queryByTestId("top-center-toast"), null, "no failure toast while fallback is pending");

    // 4) Once deferred getPreviewAsset resolves with a data: URL, the preview stays pinned and renders with it.
    await act(async () => {
      resolvePreviewAsset({
        ok: true,
        preview: {
          product_key: raceScene.product_key,
          descriptor: {
            render_profile_id: "test",
            credential_requirement: "none",
            resolution_tier: "browse",
          },
          source_asset_role: "thumbnail",
          source_asset_key: "thumbnail",
          media_type: "image/jpeg",
          data_url: fallbackDataUrl,
          byte_length: 11,
        },
      });
    });
    await waitFor(() => assert.equal(view.getByTestId("race-pinned-url").textContent, fallbackDataUrl));
    assert.equal(view.getByTestId("race-pinned-size").textContent, "1");
    assert.equal(view.queryByTestId("top-center-toast"), null);
    await waitFor(() => {
      assert.ok(loadedFallbackUrls.includes(fallbackDataUrl), "WorkbenchGlobeMap must load the fallback data: URL");
      const mountedSource = [...globe.sources.entries()].find(([id]) => id.startsWith("eostage-uni-src-preview_"))?.[1];
      assert.ok(mountedSource, "fallback preview image source must mount");
      assert.equal((mountedSource as any).image, fallbackImg);
    });
  } finally {
    cleanup();
    clearAllTopToastsForTest();
    clearTestDesktopShellBridge();
  }
});

test("InSAR reference star and queried pixel render with distinct point styles and a persistent Ref ★ label", async () => {
  const insarLayer = {
    id: "insar-vel:hefei",
    stackId: "hyp3:basic:eostage-sbas-hefei",
    title: "eostage-sbas-hefei",
    workspaceDir: "/tmp/mintpy_hefei",
    condaEnvPath: null,
    pngDataUrl: "data:image/png;base64,AAAA",
    boundsWgs84: bbox,
    nativeCrsEpsg: null,
    overlayCrs: "EPSG:3857",
    alignmentMode: "gdal_warp_epsg3857",
    alignmentError: null,
    visible: true,
    opacity: 0.85,
    unit: "mm/yr",
    p98AbsMmYr: 45,
    minMmYr: -42,
    maxMmYr: 39,
    meanMmYr: 0,
    validPixelCount: 5000,
    referenceLat: 30.4,
    referenceLon: 110.4,
    referenceDate: "20260913",
    dates: ["20260913", "20260925"],
    provenance: {
      stackName: "eostage-sbas-hefei",
      sourceKind: "hyp3",
      engine: "MintPy",
      engineVersion: "1.6.1",
      gdalVersion: "3.9.2",
      algorithm: "SBAS",
      deramp: "linear",
      troposphere: "no",
      topographicResidual: "true",
      activeVelocityFile: "velocity_corrected.h5",
      timeseriesBaseSha8: "3d4a1f74",
      createdAt: "2026-11-28T00:00:00Z",
    },
  } as unknown as InsarMapOverlayLayer;
  const binding: InsarMapOverlayBinding = {
    layer: insarLayer,
    inspectMode: "query",
    pixelData: {
      status: "ok",
      lat: 30.7,
      lon: 110.7,
      compare_reference_applied: false,
      velocity_mm_yr: 12.5,
    },
    queryingPixel: false,
    inspectError: null,
    compareReferenceLalo: null,
    fitModel: "linear",
    applyingFullRef: false,
  };
  const globe = fakeRuntime();
  render(<Harness globe={globe} insarMapBinding={binding} />);

  const sourceId = computeUnifiedSourceId("transient:insar-markers");
  await waitFor(() => assert.ok(globe.sources.has(sourceId), "insar marker source must mount"));
  const source = globe.sources.get(sourceId) as any;
  const features = source.data.features as Array<Record<string, any>>;
  assert.deepEqual(
    features.map((feature) => feature.properties.kind),
    ["insar_reference", "insar_pixel"],
  );
  assert.equal(features[0]!.properties.label, "Ref ★");
  const markerLayerId = `${computeUnifiedBaseLayerId("transient:insar-markers")}-point`;
  assert.equal(globe.layers.get(markerLayerId)?.type, "circle");
});

test("P1-1: syncGeeRasterLayers reloads MapLibre raster source when tileUrlTemplate changes on the same layer id", async () => {
  const globe = fakeRuntime(true);
  resetGeeLayerStoreForTest();
  try {
    pushCloudTestLayer(
      {
        id: "restyle-map-1",
        artifactId: "restyle-map-1",
        title: "Hefei NDVI",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "index",
        bbox: [110, 30, 111, 31],
        tileUrlTemplate: "https://earthengine.googleapis.com/v1/projects/p/maps/old/tiles/{z}/{x}/{y}",
        visMin: -0.2,
        visMax: 0.8,
        palette: ["#d73027", "#1a9850"],
        unit: "NDVI",
      },
      false,
      "manual",
    );
    render(<Harness globe={globe} />);
    const restyleSrcId = computeUnifiedSourceId("restyle-map-1");
    await waitFor(() => {
      const src = globe.sources.get(restyleSrcId);
      assert.ok(src, "initial GEE raster source must mount via MapLayerReconciler");
      assert.deepEqual(src.tiles, [
        "https://earthengine.googleapis.com/v1/projects/p/maps/old/tiles/{z}/{x}/{y}",
      ]);
      assert.equal(globe.sources.has("globe-gee-raster-restyle-map-1"), false, "legacy raster must not double-mount");
    });

    await act(async () => {
      updateCloudTestLayer(
        "restyle-map-1",
        {
          tileUrlTemplate:
            "https://earthengine.googleapis.com/v1/projects/p/maps/new-viridis/tiles/{z}/{x}/{y}",
        },
        "manual",
      );
    });
    await waitFor(() => {
      const src = globe.sources.get(restyleSrcId);
      assert.ok(src, "restyled GEE raster source must stay mounted via MapLayerReconciler");
      assert.deepEqual(src.tiles, [
        "https://earthengine.googleapis.com/v1/projects/p/maps/new-viridis/tiles/{z}/{x}/{y}",
      ]);
    });
  } finally {
    resetGeeLayerStoreForTest();
    cleanup();
  }
});

test("Real-E2E: duplicate static gee-composite geodataRasterOverlay is suppressed when live GEE XYZ tiles exist, and HUD clears legend dock", async () => {
  const globe = fakeRuntime(true);
  resetGeeLayerStoreForTest();
  try {
    pushCloudTestLayer(
      {
        id: "live-s2-ndvi",
        artifactId: "live-s2-ndvi",
        title: "NDVI (median)",
        datasetId: "COPERNICUS/S2_SR_HARMONIZED",
        operation: "index",
        bbox: [110, 30, 111, 31],
        tileUrlTemplate: "https://earthengine.googleapis.com/v1/projects/p/maps/live/tiles/{z}/{x}/{y}",
        previewDataUrl: "data:image/png;base64,AAA",
        visMin: -0.2,
        visMax: 0.85,
        palette: ["#d73027", "#1a9850"],
        unit: "NDVI",
      },
      false,
      "manual",
    );
    const view = render(
      <div style={{ width: 1000, height: 600 }}>
        <WorkbenchMap
          isVisible
          bbox={bbox}
          aoiBbox={bbox}
          aoiGeometry={aoi as any}
          aoiName="Test AOI"
          scenes={scenes}
          selectedSceneId={null}
          onSceneSelect={() => {}}
          geodataRasterOverlay={{
            id: "gee-composite::COPERNICUS/S2_SR_HARMONIZED",
            label: "S2 composite",
            bbox,
            previewDataUrl: "data:image/png;base64,AAA",
          }}
          chrome="default"
          declutter
          layerKey="cartoLight"
          tiandituToken=""
          onLayerChange={() => {}}
          drawMode="rect"
          drawActive={false}
          onDrawModeChange={() => {}}
          onDrawActiveChange={() => {}}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
          globeRuntimeLoader={async () => globe.runtime}
          globeImageLoader={fakeImageLoader}
        />
      </div>,
    );
    await waitFor(() => {
      assert.equal(
        view.queryByTestId("btn-toggle-geodata-raster-overlay"),
        null,
        "duplicate gee-composite geodata overlay chip must be suppressed when live XYZ tiles exist",
      );
      assert.equal(
        globe.sources.has("globe-image-geodata-active"),
        false,
        "static geodata image source must not mount over live GEE XYZ tiles",
      );
      assert.equal(
        view.queryByTestId("gee-layer-stack-panel"),
        null,
        "WorkbenchMap must NOT render a competing floating gee-layer-stack-panel",
      );
    });
  } finally {
    resetGeeLayerStoreForTest();
    cleanup();
  }
});

test("AOI fill is strictly hollow (0) and scene footprints render strictly above AOI outline in both 2D and 3D with edit handles on top", async () => {
  const globe = fakeRuntime();
  const view = render(
    <Harness
      globe={globe}
      selectedId={sceneKey}
      drawMode="edit"
      drawActive={true}
    />,
  );
  const assertLayerStack = (label: string) => {
    const order = globe.state.layerOrder;
    const idx = (id: string) => {
      const pos = order.indexOf(id);
      assert.ok(pos >= 0, `${label}: expected layer ${id} in order ${JSON.stringify(order)}`);
      return pos;
    };
    const latestAoiFillOpacity = globe.state.paints.get("eostage-uni-lyr-aoi_active-e6e084b5c0d3c218-aoi-fill:fill-opacity")
      ?? globe.layers.get(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`)?.paint?.["fill-opacity"];
    assert.equal(latestAoiFillOpacity, 0, `${label}: globe-aoi-fill must be hollow (fill-opacity 0)`);
    assert.equal(globe.layers.get(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-outline`)?.paint?.["line-color"], "#ffffff");
    assert.equal(
      globe.layers.get("aoi-fill")?.paint?.["fill-opacity"],
      0,
      `${label}: active edit aoi-fill layer must be hollow (fill-opacity 0)`,
    );
    assert.ok(idx(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill`) < idx(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`), `${label}: transparent scene-fill < aoi-fill`);
    assert.ok(idx(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`) < idx(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-casing`), `${label}: aoi-fill < aoi-casing`);
    assert.ok(idx(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-casing`) < idx(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-outline`), `${label}: aoi-casing < aoi-outline`);
    assert.equal(globe.layers.has("globe-aoi-top-outline"), false, `${label}: globe-aoi-top-outline must not render above search footprints`);
    assert.ok(idx("aoi-fill") < idx("aoi-line"), `${label}: edit aoi-fill < aoi-line`);
    assert.ok(idx("aoi-line") < idx("aoi-midpoints"), `${label}: edit aoi-line < aoi-midpoints`);
    assert.ok(idx("aoi-midpoints") < idx("aoi-vertices"), `${label}: edit aoi-midpoints < aoi-vertices`);
  };

  await waitFor(() => {
    assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-fill`));
    assert.ok(globe.layers.has("globe-selected-fill-outline"));
    assert.ok(globe.layers.has("aoi-vertices"));
  });
  assertLayerStack("2D mercator");

  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await waitFor(() => assert.ok(globe.layers.has("aoi-vertices")));
  assertLayerStack("3D globe");
});

test("3D->2D toggle auto-resets bearing/pitch to 0, honors reduced-motion, locks 2D rotation, and shares SSOT on Agent Split Map", async () => {
  const originalMatchMedia = window.matchMedia;
  const runScenario = async (label: string, isAgent: boolean, reducedMotion: boolean) => {
    window.matchMedia = ((query: string) => ({
      matches: reducedMotion && query === "(prefers-reduced-motion: reduce)",
      media: query,
      onchange: null,
      addListener() {},
      removeListener() {},
      addEventListener() {},
      removeEventListener() {},
      dispatchEvent() { return false; },
    })) as typeof window.matchMedia;

    const globe = fakeRuntime();
    const view = render(
      isAgent ? (
        <div style={{ width: 900, height: 600 }}>
          <WorkbenchMap
            declutter
            chrome="panel"
            verticalTopRightControls
            fitScope="aoi-and-results"
            mapWorkspaceId="agent"
            bbox={bbox}
            aoiBbox={bbox}
            aoiName="Agent AOI"
            scenes={scenes}
            layerKey="osm"
            tiandituToken=""
            drawMode="rect"
            drawActive={false}
            onLayerChange={() => {}}
            onDrawModeChange={() => {}}
            onDrawActiveChange={() => {}}
            onClearLayers={() => {}}
            onRectDraw={() => {}}
            onPolygonDraw={() => {}}
            onPointDraw={() => {}}
            globeRuntimeLoader={async () => globe.runtime}
            globeImageLoader={fakeImageLoader}
            globeToggleEnabled
          />
        </div>
      ) : (
        <Harness globe={globe} chrome="panel" declutter />
      ),
    );

    const scope = within(view.container);
    await waitFor(() => assert.ok(globe.state.map, `${label}: map must mount`));
    await waitFor(() => assert.ok(globe.state.fits.length > 0, `${label}: initial fitBounds must run`));
    await act(async () => {});

    // 2D mode starts strictly north-up with rotation/pitch gestures disabled
    assert.equal(globe.state.dragRotate, false, `${label}: 2D dragRotate must stay disabled`);
    assert.equal(globe.state.touchPitch, false, `${label}: 2D touchPitch must be disabled`);
    assert.equal(globe.state.touchRotationEnabled, false, `${label}: 2D touch rotation must be disabled`);
    assert.equal(globe.state.keyboardRotationEnabled, false, `${label}: 2D keyboard rotation must be disabled`);
    assert.equal(scope.queryByTestId("camera-dock-compass"), null, `${label}: compass hidden in 2D`);

    // Switch 2D -> 3D: rotation/pitch enabled, compass still hidden at bearing=0, pitch=0
    fireEvent.click(scope.getByTestId("btn-toggle-map-mode"));
    await waitFor(() => assert.equal(scope.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
    await act(async () => {});
    assert.equal(globe.state.touchPitch, true, `${label}: 3D touchPitch must be enabled`);
    assert.equal(globe.state.touchRotationEnabled, true, `${label}: 3D touch rotation must be enabled`);
    assert.equal(globe.state.keyboardRotationEnabled, true, `${label}: 3D keyboard rotation must be enabled`);
    assert.equal(scope.queryByTestId("camera-dock-compass"), null, `${label}: compass hidden at 3D north-up flat`);

    // Rotate and tilt in 3D: compass appears and needle matches -bearing
    act(() => {
      globe.state.isRotating = true;
      globe.state.map.jumpTo({ bearing: 48, pitch: 52 });
    });
    const centerBefore = { ...globe.state.center };
    const zoomBefore = globe.state.zoom;
    const compass = scope.getByTestId("camera-dock-compass");
    assert.equal(compass.querySelector("svg")?.style.transform, "rotate(-48deg)");

    // Zooming in 3D MUST preserve bearing (never auto-reset north on zoom)
    fireEvent.click(scope.getByTestId("map-tool-btn-zoom-in"));
    assert.equal(globe.state.bearing, 48, `${label}: 3D zoom must preserve bearing`);
    const zoomAfterZoomIn = globe.state.zoom;
    assert.ok(zoomAfterZoomIn > zoomBefore);

    // Switch 3D -> 2D while still rotating/tilted: cancels inertia, resets bearing+pitch to 0, keeps center & zoom
    const stopsBefore = globe.state.stops;
    fireEvent.click(scope.getByTestId("btn-toggle-map-mode"));
    await waitFor(() => assert.equal(scope.getByTestId("workbench-maplibre-map").getAttribute("data-map-projection"), "mercator"));
    await act(async () => {});
    assert.ok(globe.state.stops > stopsBefore, `${label}: 3D->2D must cancel settling rotation inertia`);
    assert.deepEqual(globe.state.eases.at(-1), {
      bearing: 0,
      pitch: 0,
      duration: reducedMotion ? 0 : 250,
    });
    assert.equal(globe.state.bearing, 0, `${label}: 2D bearing must reset to 0`);
    assert.equal(globe.state.pitch, 0, `${label}: 2D pitch must reset to 0`);
    assert.equal(globe.state.zoom, zoomAfterZoomIn, `${label}: 3D->2D must preserve zoom`);
    assert.deepEqual(globe.state.center, centerBefore, `${label}: 3D->2D must preserve center`);
    assert.equal(globe.state.dragRotate, false, `${label}: 2D dragRotate remains disabled after switch`);
    assert.equal(globe.state.touchPitch, false, `${label}: 2D touchPitch disabled after switch`);
    assert.equal(globe.state.touchRotationEnabled, false, `${label}: 2D touch rotation disabled after switch`);
    assert.equal(scope.queryByTestId("camera-dock-compass"), null, `${label}: compass hidden in 2D`);
    view.unmount();
  };

  try {
    await runScenario("MapWorkbench (animated)", false, false);
    await runScenario("MapWorkbench (reduced-motion)", false, true);
    await runScenario("AgentSplitMap (animated)", true, false);
    await runScenario("AgentSplitMap (reduced-motion)", true, true);
  } finally {
    window.matchMedia = originalMatchMedia;
  }
});

test("[P1-1] 250ms async 3D->2D reset survives camera focus, zoom, drag-pan interruption, and immediate 2D drawActive", async () => {
  const globe = fakeRuntime();
  globe.state.asyncEase = true;
  const view = render(<Harness globe={globe} chrome="panel" declutter />);
  await waitFor(() => assert.ok(globe.state.map, "map must mount"));
  await waitFor(() => assert.ok(globe.state.fits.length > 0, "initial fit must run"));
  await act(async () => {});

  // Enter 3D globe and rotate/tilt
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await act(async () => {});
  act(() => {
    globe.state.map.jumpTo({ bearing: 48, pitch: 52 });
  });

  // Switch 3D -> 2D: asyncEase keeps transient bearing=48, pitch=52 while 250ms ease is in flight
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-maplibre-map").getAttribute("data-map-projection"), "mercator"));
  await act(async () => {});
  assert.equal(globe.state.bearing, 48, "precondition: async 250ms ease is still in flight");
  assert.equal(globe.state.pitch, 52, "precondition: async 250ms ease is still in flight");
  assert.deepEqual(globe.state.eases.at(-1), { bearing: 0, pitch: 0, duration: 250 });

  // Race A: camera focus during the 250ms window must force bearing=0, pitch=0
  view.rerender(<Harness globe={globe} chrome="panel" declutter currentBbox={{ west: 112, south: 31, east: 114, north: 33 }} />);
  await waitFor(() => assert.deepEqual(globe.state.fits.at(-1)?.bounds, [[112, 31], [114, 33]]));
  assert.equal(globe.state.fits.at(-1)?.options?.bearing, 0, "2D fitBounds during reset must lock bearing=0");
  assert.equal(globe.state.fits.at(-1)?.options?.pitch, 0, "2D fitBounds during reset must lock pitch=0");
  assert.equal(globe.state.bearing, 0);
  assert.equal(globe.state.pitch, 0);

  // Race B: toolbar zoom during in-flight 3D->2D reset carries bearing=0, pitch=0
  act(() => {
    globe.state.bearing = 29;
    globe.state.pitch = 31;
  });
  fireEvent.click(view.getByTestId("map-tool-btn-zoom-in"));
  assert.equal(globe.state.eases.at(-1)?.bearing, 0, "2D stepZoom must include bearing=0 when skewed");
  assert.equal(globe.state.eases.at(-1)?.pitch, 0, "2D stepZoom must include pitch=0 when skewed");
  act(() => globe.settleEase());
  assert.equal(globe.state.bearing, 0);
  assert.equal(globe.state.pitch, 0);

  // Race C: canvas drag-pan interrupts reset mid-way -> moveend fallback finishes reset to bearing=0, pitch=0
  act(() => {
    globe.state.map.stop();
    globe.state.bearing = 21;
    globe.state.pitch = 23;
    globe.emit("moveend");
  });
  assert.deepEqual(globe.state.eases.at(-1), { bearing: 0, pitch: 0, duration: 250 });
  act(() => globe.settleEase());
  assert.equal(globe.state.bearing, 0);
  assert.equal(globe.state.pitch, 0);

  // Race D: starting 2D AOI draw while residual skew remains snaps synchronously via jumpTo({ bearing: 0, pitch: 0 })
  act(() => {
    globe.state.bearing = 19;
    globe.state.pitch = 17;
  });
  const jumpsBefore = globe.state.jumps.length;
  fireEvent.click(view.getByTestId("map-tool-btn-draw-rect"));
  await waitFor(() => assert.ok(globe.state.jumps.length > jumpsBefore));
  assert.deepEqual(globe.state.jumps.at(-1), { bearing: 0, pitch: 0 });
  assert.equal(globe.state.bearing, 0);
  assert.equal(globe.state.pitch, 0);
});

test("[P1-2] continuous 3D rotation updates compass needle via ref with zero extra WorkbenchMap React renders", async () => {
  const globe = fakeRuntime();
  let renderCount = 0;
  function ProfiledHarness() {
    const [selected, setSelected] = useState<string | null>(sceneKey);
    const [drawMode, setDrawMode] = useState<WorkbenchDrawMode>("rect");
    const [drawActive, setDrawActive] = useState(false);
    return (
      <div style={{ width: 1000, height: 600 }}>
        <React.Profiler id="workbench-map" onRender={() => { renderCount += 1; }}>
          <WorkbenchMap
            bbox={bbox}
            aoiBbox={bbox}
            aoiGeometry={aoi as any}
            aoiName="Test AOI"
            scenes={scenes}
            selectedSceneId={selected}
            onSceneSelect={setSelected}
            chrome="panel"
            declutter
            layerKey="cartoLight"
            tiandituToken=""
            onLayerChange={() => {}}
            drawMode={drawMode}
            drawActive={drawActive}
            onDrawModeChange={setDrawMode}
            onDrawActiveChange={setDrawActive}
            onClearLayers={() => {}}
            onRectDraw={() => {}}
            onPolygonDraw={() => {}}
            onPointDraw={() => {}}
            globeRuntimeLoader={async () => globe.runtime}
            globeImageLoader={fakeImageLoader}
            globeToggleEnabled
          />
        </React.Profiler>
      </div>
    );
  }

  const view = render(<ProfiledHarness />);
  await waitFor(() => assert.ok(globe.state.map, "map must mount"));
  fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
  await waitFor(() => assert.equal(view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"), "globe"));
  await act(async () => {});

  // First rotation past 0.5 deg reveals compass (1 expected mount render).
  act(() => {
    globe.state.bearing = 37;
    globe.emit("rotate");
  });
  const compass = view.getByTestId("camera-dock-compass");
  assert.equal(compass.querySelector("svg")?.style.transform, "rotate(-37deg)");
  await act(async () => {});
  const settledRenders = renderCount;

  // Subsequent pure bearing rotations must trigger ZERO extra React renders while needle updates every frame.
  for (const heading of [15, -22, -85, 134.5, 42]) {
    act(() => {
      globe.state.bearing = heading;
      globe.emit("move");
      globe.emit("rotate");
    });
    assert.equal(compass.querySelector("svg")?.style.transform, `rotate(${-heading}deg)`);
  }
  assert.equal(renderCount, settledRenders, "continuous 3D rotation must cause 0 extra WorkbenchMap renders");
});

test("hidden-to-visible sync transition resizes real-canvas map BEFORE fitBounds via focusBoundsRequest and defers while 0x0 so Linzhi focus is never dropped", async () => {
  const globe = fakeRuntime();
  const callOrder: string[] = [];
  const origCanvas = globe.state.canvas;
  let canvasWidth = 0;
  let canvasHeight = 0;
  Object.defineProperty(origCanvas, "width", { get: () => canvasWidth, configurable: true });
  Object.defineProperty(origCanvas, "height", { get: () => canvasHeight, configurable: true });
  Object.defineProperty(origCanvas, "clientWidth", { get: () => canvasWidth, configurable: true });
  Object.defineProperty(origCanvas, "clientHeight", { get: () => canvasHeight, configurable: true });

  const linzhiBbox: Bbox = { west: 92.15, south: 26.86, east: 98.89, north: 30.67, crs: "EPSG:4326" };
  const ring: number[][] = [];
  for (let i = 0; i < 2195; i += 1) {
    const theta = (2 * Math.PI * i) / 2195;
    ring.push([
      95.52 + 3.37 * Math.cos(theta),
      28.765 + 1.905 * Math.sin(theta),
    ]);
  }
  ring.push([ring[0][0], ring[0][1]]);
  const linzhiPoly = { type: "Polygon", coordinates: [ring] };

  let containerW = 0;
  let containerH = 0;
  const origClientW = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
  const origClientH = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  Object.defineProperty(HTMLElement.prototype, "clientWidth", {
    get() { return containerW; },
    configurable: true,
  });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", {
    get() { return containerH; },
    configurable: true,
  });

  try {
    const view = render(
      <Harness
        globe={globe}
        chrome="panel"
        declutter
        isVisible={false}
        currentBbox={linzhiBbox}
        aoiGeometry={linzhiPoly}
      />
    );
    await waitFor(() => assert.ok(globe.state.map, "hidden map must mount"));
    await act(async () => {});

    // Verify 2196-vertex Linzhi polygon was actually wired through Harness into globe-aoi!
    const aoiSourceData = (globe.sources.get(computeUnifiedSourceId("aoi:active")) as any)?.data;
    assert.equal(
      aoiSourceData?.features?.[0]?.geometry?.coordinates?.[0]?.length,
      2196,
      "Harness must genuinely wire 2196-vertex linzhiPoly through to WorkbenchGlobeMap"
    );

    // Instrument resize & fitBounds order on the real-canvas fake map.
    const rawResize = globe.state.map.resize.bind(globe.state.map);
    globe.state.map.resize = () => {
      callOrder.push(`resize:${containerW}x${containerH}`);
      canvasWidth = containerW;
      canvasHeight = containerH;
      rawResize();
      globe.emit("resize");
    };
    const rawFitBounds = globe.state.map.fitBounds.bind(globe.state.map);
    globe.state.map.fitBounds = (bounds: any, opts: any) => {
      callOrder.push(`fit:${canvasWidth}x${canvasHeight}`);
      return rawFitBounds(bounds, opts);
    };

    // Case 1: Become visible while layout is STILL 0x0 with focusBoundsRequest nonce=42 -> MUST defer!
    const fitsBeforeVisible = globe.state.fits.length;
    view.rerender(
      <Harness
        globe={globe}
        chrome="panel"
        declutter
        isVisible={true}
        currentBbox={linzhiBbox}
        aoiGeometry={linzhiPoly}
        focusBoundsRequest={{ bbox: linzhiBbox, nonce: 42 }}
      />
    );
    await act(async () => {});
    assert.equal(globe.state.fits.length, fitsBeforeVisible, "must NOT fire fitBounds while real canvas is still 0x0");

    // Case 2: Layout settles to 1200x800 and map emits resize -> deferred focusBoundsRequest executes!
    act(() => {
      containerW = 1200;
      containerH = 800;
      globe.state.map.resize();
    });
    await waitFor(() => {
      assert.ok(globe.state.fits.length > fitsBeforeVisible, "deferred Linzhi fitBounds must fire after resize to 1200x800");
    });
    assert.deepEqual(
      globe.state.fits.at(-1)?.bounds,
      [[linzhiBbox.west, linzhiBbox.south], [linzhiBbox.east, linzhiBbox.north]]
    );
    assert.equal(globe.state.fits.at(-1)?.options?.bearing, 0, "2D fit must stay north-up");
    assert.equal(globe.state.fits.at(-1)?.options?.pitch, 0, "2D fit must keep pitch=0");
    assert.ok(
      callOrder[0]?.startsWith("resize:1200x800"),
      `resize must run before fitBounds, got: ${callOrder.join(" -> ")}`
    );
    assert.ok(
      callOrder.some((entry) => entry === "fit:1200x800"),
      `fitBounds must compute against 1200x800 canvas, got: ${callOrder.join(" -> ")}`
    );

    // Case 3: Keep currentBbox UNCHANGED (strictly testing focusBoundsRequest + child-before-parent effect order!)
    // Transition hidden (stale 400x300) -> visible (1200x800) with a new focusBoundsRequest (nonce=99).
    callOrder.length = 0;
    view.rerender(
      <Harness
        globe={globe}
        chrome="panel"
        declutter
        isVisible={false}
        currentBbox={linzhiBbox}
        aoiGeometry={linzhiPoly}
      />
    );
    await act(async () => {});
    canvasWidth = 400;
    canvasHeight = 300;
    containerW = 1200;
    containerH = 800;
    const unionFocusBbox: Bbox = { west: 91.8, south: 26.5, east: 99.1, north: 31.0, crs: "EPSG:4326" };
    view.rerender(
      <Harness
        globe={globe}
        chrome="panel"
        declutter
        isVisible={true}
        currentBbox={linzhiBbox}
        aoiGeometry={linzhiPoly}
        focusBoundsRequest={{ bbox: unionFocusBbox, nonce: 99 }}
      />
    );
    await waitFor(() => {
      assert.deepEqual(
        globe.state.fits.at(-1)?.bounds,
        [[unionFocusBbox.west, unionFocusBbox.south], [unionFocusBbox.east, unionFocusBbox.north]]
      );
    });
    assert.equal(callOrder[0], "resize:1200x800", `expected synchronous resize before fitBounds, got: ${callOrder.join(" -> ")}`);
    assert.equal(callOrder[1], "fit:1200x800", `expected fitBounds on resized 1200x800 canvas, got: ${callOrder.join(" -> ")}`);

    // Case 4: After manual pan/zoom/resize, camera must NEVER drag back to the synced AOI.
    const fitsAfterSync = globe.state.fits.length;
    act(() => {
      globe.state.center = { lng: 105.0, lat: 35.0 };
      globe.state.zoom = 5;
      globe.emit("moveend");
      globe.emit("resize");
    });
    await act(async () => {});
    assert.equal(globe.state.fits.length, fitsAfterSync, "manual pan/zoom/resize must NOT trigger drag-back fitBounds");
  } finally {
    if (origClientW) Object.defineProperty(HTMLElement.prototype, "clientWidth", origClientW);
    if (origClientH) Object.defineProperty(HTMLElement.prototype, "clientHeight", origClientH);
  }
});

test("WorkbenchMap forwards onChangeDisplayOptions for MintPy overlays and hides controls for local_burst_dinsar", async () => {
  const patches: Array<Record<string, unknown>> = [];
  const makeLayer = (sourceKind: "hyp3" | "local_burst_dinsar") =>
    ({
      id: `insar-vel:${sourceKind}`,
      title: `Test ${sourceKind}`,
      visible: true,
      opacity: 0.85,
      colormap: "roma",
      unit: sourceKind === "local_burst_dinsar" ? "mm" : "mm/yr",
      boundsWgs84: [110, 30, 111, 31],
      pngDataUrl: "data:image/png;base64,AA==",
      workspaceDir: "/tmp/ws",
      condaEnvPath: null,
      stackId: "s1",
      p98AbsMmYr: 20,
      referenceLat: 30.4,
      referenceLon: 110.4,
      referenceDate: "20260913",
      dates: ["20260913", "20260925"],
      provenance: {
        stackName: "test-stack",
        sourceKind,
        engine: "MintPy",
        engineVersion: "1.6.1",
        gdalVersion: "3.9.2",
        algorithm: "SBAS",
        deramp: "linear",
        troposphere: "no",
        topographicResidual: "true",
        activeVelocityFile: "velocity_corrected.h5",
        timeseriesBaseSha8: "3d4a1f74",
        createdAt: "2026-11-28T00:00:00Z",
      },
    }) as unknown as InsarMapOverlayLayer;

  const makeBinding = (sourceKind: "hyp3" | "local_burst_dinsar"): InsarMapOverlayBinding => ({
    layer: makeLayer(sourceKind),
    inspectMode: "query",
    pixelData: null,
    queryingPixel: false,
    inspectError: null,
    compareReferenceLalo: null,
    fitModel: "linear",
    applyingFullRef: false,
    onChangeDisplayOptions: (patch) => patches.push(patch as Record<string, unknown>),
  });

  const globe = fakeRuntime();
  const view = render(<Harness globe={globe} insarMapBinding={makeBinding("hyp3")} />);
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-map-display-controls"));
  });
  fireEvent.click(view.getByTestId("insar-map-cmap-trigger"));
  fireEvent.click(view.getByTestId("insar-map-cmap-option-vik_r"));
  assert.deepEqual(patches, [{ colormap: "vik_r" }]);

  // local_burst_dinsar must hide display controls even when onChangeDisplayOptions is wired.
  view.rerender(<Harness globe={globe} insarMapBinding={makeBinding("local_burst_dinsar")} />);
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-map-display-controls"), null);
  });
});

test("SWOT geodataRasterOverlay fallback is blocked and continental-pass dblclick keeps active AOI camera", async () => {
  const globe = fakeRuntime();
  const aoiBbox: Bbox = { west: 101.82, south: 23.09, east: 102.62, north: 23.43, crs: "EPSG:4326" };
  const lakeSpScene: SceneRow = {
    scene_id: "SWOT_L2_HR_LakeSP_Obs_060_396_AS_20261217T085000_20261217T090200_PID2_01",
    file_name: "SWOT_L2_HR_LakeSP_Obs_060_396_AS_20261217T085000_20261217T090200_PID2_01.zip",
    platform: "SWOT",
    dataset: "science.swot.l2-hr.hydrology.v1",
    product_type: "LakeSP (Obs)",
    footprint_bbox: { west: 98.0, south: 1.0, east: 112.0, north: 48.0, crs: "EPSG:4326" },
    native_metadata: { subproduct: "LakeSP", is_continental_pass: true, geometry_source: "bounding_rectangle" },
  } as SceneRow;
  let dblClickedId: string | null = null;

  render(
    <div style={{ width: 900, height: 600 }}>
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={aoiBbox}
        aoiBbox={aoiBbox}
        scenes={[lakeSpScene]}
        selectedSceneId={lakeSpScene.scene_id}
        geodataRasterOverlay={{
          id: "SWOT_L2_HR_Raster_100m_UTM48Q_N_x_x_x_060_396_057F_20261217T085343_20261217T085404_PID2_01",
          label: "SWOT Raster chart",
          previewDataUrl: "https://archive.swot.podaac.earthdata.nasa.gov/browse.png",
          bbox: { west: 102.38, south: 22.77, east: 103.83, north: 24.1, crs: "EPSG:4326" },
          tileUrlTemplate: null,
        }}
        layerKey="cartoLight"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        onSceneSelect={(id) => {
          dblClickedId = id;
        }}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={fakeImageLoader}
      />
    </div>,
  );

  await waitFor(() => {
    assert.ok(globe.layers.has(`${computeUnifiedBaseLayerId("workbench:scene-footprints")}-line`), "scene footprint outline layer must mount");
  });

  // SWOT Matplotlib chart must NEVER be mounted as a MapLibre globe image overlay.
  const imageSourceIds = [...globe.sources.keys()].filter((k) => k.startsWith("globe-image-"));
  assert.deepEqual(imageSourceIds, []);

  // Dashed outline layers must be stacked above globe-aoi-fill-outline.
  const order = globe.state.layerOrder ?? [...globe.layers.keys()];
  const aoiIdx = order.indexOf(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-outline`);
  const dashedIdx = order.indexOf("globe-scene-fill-outline-dashed");
  const selDashedIdx = order.indexOf("globe-selected-fill-outline-dashed");
  if (aoiIdx >= 0 && dashedIdx >= 0) {
    assert.ok(dashedIdx > aoiIdx, "dashed outline must sit above AOI outline");
  }

  const fitsBefore = globe.state.fits.length;
  const fliesBefore = globe.state.flies.length;
  globe.state.queryRenderedFeaturesOverride = (_point, opts) => {
    if (opts?.layers?.some((id) => id === `${computeUnifiedBaseLayerId("workbench:scene-footprints")}-fill` || id === "globe-selected-fill")) {
      return [{ properties: { sceneId: lakeSpScene.scene_id, isContinentalPass: true } }];
    }
    return [];
  };
  act(() => {
    globe.emit("dblclick", { point: { x: 102.2, y: 23.2 }, preventDefault() {} });
  });
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(dblClickedId, lakeSpScene.scene_id, "dblclick must still invoke onSceneSelect");
  assert.equal(globe.state.fits.length, fitsBefore, "continental-pass dblclick must not fitBounds over active AOI");
  assert.equal(globe.state.flies.length, fliesBefore, "continental-pass dblclick must not flyTo over active AOI");
});

test("opening top-left GisLayerManagerPanel collapses bottom-left GeeLayerStackHud (zero dual panels), localizes local_vector, and tames Set-as-AOI focus ring", async () => {
  const globe = fakeRuntime();
  resetGeeLayerStoreForTest();
  pushCloudTestLayer(
    {
      id: "local-vec-mutual-excl",
      title: "study_boundary.geojson",
      datasetId: "local_vector",
      sourceKind: "local_vector",
      operation: "local_vector",
      tileUrlTemplate: "",
      bbox: [110.2, 30.2, 110.8, 30.8],
      visMin: 0,
      visMax: 1,
      palette: [],
      unit: "",
      visible: true,
      opacity: 0.95,
      pinned: false,
      createdAt: Date.now(),
    },
    "manual",
  );

  try {
    const view = render(
      <div style={{ width: 960, height: 640 }}>
        <WorkbenchMap
          aoi={null}
          scenes={[]}
          selectedId={null}
          onSceneSelect={() => {}}
          drawMode="none"
          drawActive={false}
          onDrawActiveChange={() => {}}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
          globeRuntimeLoader={async () => globe.runtime}
          globeImageLoader={fakeImageLoader}
        />
      </div>,
    );

    await waitFor(() => {
      assert.equal(
        view.queryByTestId("gee-layer-stack-panel"),
        null,
        "WorkbenchMap must never mount a competing bottom-left gee-layer-stack-panel",
      );
      assert.equal(
        view.queryByTestId("gee-layer-stack-pill"),
        null,
        "WorkbenchMap must never mount a competing bottom-left gee-layer-stack-pill",
      );
    });

    // Open top-left GisLayerManagerPanel -> single unified grouped layer manager
    fireEvent.click(view.getByTestId("map-tool-btn-layers"));
    await waitFor(() => {
      assert.ok(view.getByTestId("map-layers-popover"), "top-left GisLayerManagerPanel popover must open");
      assert.equal(view.queryByTestId("gee-layer-stack-panel"), null);
    });

    // Tamed focus ring on Set as AOI button inside unified GisLayerManagerPanel
    const setAoiBtn = view.getByTestId("gis-layer-set-aoi-local-vec-mutual-excl");
    assert.ok(setAoiBtn.className.includes("outline-none"));
    assert.ok(setAoiBtn.className.includes("focus-visible:ring-1"));
    assert.ok(setAoiBtn.className.includes("focus-visible:ring-sp-text-secondary"));

    // Expand the local_vector layer row in GisLayerManagerPanel: zero raw `local_vector` and unified `不透明度`
    const row = view.getByTestId("gis-layer-row-local-vec-mutual-excl");
    fireEvent.click(row.querySelector("button[aria-expanded]") as HTMLElement);
    const subtitle = view.getByTestId("gis-layer-subtitle-local-vec-mutual-excl");
    assert.equal(subtitle.textContent?.trim(), "本地矢量文件");
    assert.equal((row.textContent ?? "").includes("local_vector"), false);
    assert.ok((row.textContent ?? "").includes("不透明度"));
    assert.equal(
      view.getByTestId("gis-layer-origin-badge-local-vec-mutual-excl").textContent?.trim(),
      "本地文件",
    );
  } finally {
    resetGeeLayerStoreForTest();
    cleanup();
  }
});

test("local GeoTIFF registry raster renders above legacy catalog quicklook and honors layer manager reorder", async () => {
  const globe = fakeRuntime();
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();
  pushCloudTestLayer(
    {
      id: "local-gis:/data/sample_dem.tif",
      title: "sample_dem.tif",
      datasetId: "local_raster",
      sourceKind: "local_raster",
      operation: "local_raster",
      tileUrlTemplate: null,
      previewDataUrl: "data:image/png;base64,CC==",
      bbox: [110, 30, 111, 31],
      visMin: 0,
      visMax: 1000,
      palette: [],
      unit: "m",
      visible: true,
      opacity: 0.92,
      pinned: false,
      localPath: "/data/sample_dem.tif",
    },
    "manual",
  );

  try {
    render(
      <Harness
        globe={globe}
        overlayEnabled={false}
        pinnedPreviews={[
          {
            sceneId: "scene-one",
            identity: "quicklook-1",
            productKey: "S1A-QL",
            url: "data:image/png;base64,AA==",
            tileLayer: null,
            bbox,
            footprintGeojson: null,
            message: "",
          },
        ]}
      />,
    );

    const localLayerId = computeUnifiedBaseLayerId("local-gis:/data/sample_dem.tif");
    const previewLayerId = computeUnifiedBaseLayerId("preview:quicklook-1");

    await waitFor(() => {
      assert.ok(globe.layers.has(localLayerId), "local GeoTIFF registry layer must mount");
      assert.ok(globe.layers.has(previewLayerId), "legacy catalog quicklook layer must mount");
    });

    // Both rasters render strictly under ANCHOR_RASTER_TOP and swap cleanly on reorder.
    const orderBefore = [...globe.state.layerOrder];
    const localInitiallyAbove = orderBefore.indexOf(previewLayerId) < orderBefore.indexOf(localLayerId);
    assert.ok(orderBefore.indexOf(localLayerId) >= 0 && orderBefore.indexOf(previewLayerId) >= 0);
    assert.ok(orderBefore.indexOf(localLayerId) < orderBefore.indexOf("eostage-anchor-raster-top"));
    assert.ok(orderBefore.indexOf(previewLayerId) < orderBefore.indexOf("eostage-anchor-raster-top"));

    await act(async () => {
      moveLayerByDelta("manual", "preview:quicklook-1", localInitiallyAbove ? -1 : 1);
    });
    await waitFor(() => {
      const orderAfter = globe.state.layerOrder;
      if (localInitiallyAbove) {
        assert.ok(orderAfter.indexOf(localLayerId) < orderAfter.indexOf(previewLayerId));
      } else {
        assert.ok(orderAfter.indexOf(previewLayerId) < orderAfter.indexOf(localLayerId));
      }
      assert.ok(orderAfter.indexOf(previewLayerId) < orderAfter.indexOf("eostage-anchor-raster-top"));
    });
  } finally {
    resetGeeLayerStoreForTest();
    cleanup();
  }
});

test("GisLayerManagerPanel collapsed capsule unmounts map-layers-backdrop so map clicks stay interactive", async () => {
  const globe = fakeRuntime();
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();

  try {
    const view = render(<Harness globe={globe} overlayEnabled={false} />);

    // Open layer manager -> expanded state mounts outside-click backdrop
    fireEvent.click(view.getByTestId("map-tool-btn-layers"));
    await waitFor(() => {
      assert.ok(view.getByTestId("map-layers-popover"), "layer manager popover must open");
      assert.ok(view.getByTestId("map-layers-backdrop"), "backdrop must mount while layer manager is expanded");
    });

    // Collapse layer stack into compact capsule -> backdrop MUST unmount so map stays interactive
    fireEvent.click(view.getByTestId("gis-layer-manager-collapse-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("gis-layer-manager-dock").getAttribute("data-floating-collapsed"), "true");
      assert.equal(
        view.queryByTestId("map-layers-backdrop"),
        null,
        "collapsed capsule must unmount full-canvas layerBackdropRef",
      );
    });

    // Expand back -> backdrop returns and outside-click closes popover cleanly
    fireEvent.click(view.getByTestId("gis-layer-manager-collapse-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("gis-layer-manager-dock").getAttribute("data-floating-collapsed"), "false");
      assert.ok(view.getByTestId("map-layers-backdrop"), "expanding layer manager restores backdrop");
    });

    fireEvent.click(view.getByTestId("map-layers-backdrop"));
    await waitFor(() => {
      assert.equal(view.queryByTestId("map-layers-popover"), null, "clicking expanded backdrop closes layer manager");
    });
  } finally {
    resetGeeLayerStoreForTest();
    cleanup();
  }
});

test("ensureAoiOnTop orders AOI_LINE_CASING_LAYER_ID strictly below AOI_LINE_LAYER_ID and handles", () => {
  const stack = [
    ANCHOR_AOI_TOP,
    AOI_FILL_LAYER_ID,
    AOI_LINE_CASING_LAYER_ID,
    AOI_LINE_LAYER_ID,
    AOI_MIDPOINTS_LAYER_ID,
    AOI_VERTICES_LAYER_ID,
  ];
  const fakeMap = {
    getLayer: (id: string) => (stack.includes(id) ? { id } : undefined),
    moveLayer: (id: string, beforeId?: string) => {
      const idx = stack.indexOf(id);
      if (idx === -1) return;
      stack.splice(idx, 1);
      if (beforeId) {
        const beforeIdx = stack.indexOf(beforeId);
        stack.splice(beforeIdx === -1 ? stack.length : beforeIdx, 0, id);
      } else {
        stack.push(id);
      }
    },
  };
  ensureAoiOnTop(fakeMap as never);
  const idx = (id: string) => stack.indexOf(id);
  assert.ok(idx(AOI_FILL_LAYER_ID) < idx(AOI_LINE_CASING_LAYER_ID));
  assert.ok(idx(AOI_LINE_CASING_LAYER_ID) < idx(AOI_LINE_LAYER_ID));
  assert.ok(idx(AOI_LINE_LAYER_ID) < idx(AOI_MIDPOINTS_LAYER_ID));
  assert.ok(idx(AOI_MIDPOINTS_LAYER_ID) < idx(AOI_VERTICES_LAYER_ID));
  assert.ok(idx(AOI_VERTICES_LAYER_ID) < idx(ANCHOR_AOI_TOP));
});

test("non-GEE Swipe assigns [L]/[R] on pinned preview + geo_compute raster, mounts swipe canvas, excludes base duplicates, and clears cleanly", async () => {
  resetGeeLayerStoreForTest();
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();
  try {
    const loadedUrls: string[] = [];
    const trackingImageLoader = async (url: string) => {
      loadedUrls.push(url);
      return { width: 256, height: 256 } as HTMLImageElement;
    };

    registerLayer("manual", {
      id: "geo-compute-slope-1",
      sourceKind: "geo_compute",
      title: "Slope Raster (30m)",
      operation: "slope",
      renderKind: "raster_tiles",
      renderSpec: {
        renderKind: "raster_tiles",
        tileUrlTemplate: "/mock-slope/{z}/{x}/{y}.png",
        bounds: [110, 30, 111, 31],
      },
      bbox: [110, 30, 111, 31],
      visible: true,
      opacity: 0.9,
      pinned: false,
      legend: { kind: "categorical", items: [{ label: "Slope", color: "#0ea5e9" }] },
    });

    const globe = fakeRuntime();
    const view = render(
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={bbox}
        aoiBbox={bbox}
        aoiGeometry={aoi}
        scenes={[]}
        layerKey="tiandituImg"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        pinnedPreviews={[
          {
            identity: "s1-preview-alpha",
            sceneId: "S1A_ALPHA",
            title: "Sentinel-1 Alpha",
            url: "data:image/png;base64,AA==",
            bbox,
            tileLayer: {
              identity: "s1-preview-alpha",
              urlTemplate: "/mock-pinned-preview/{z}/{x}/{y}.png",
              attribution: "Test Preview",
            },
          },
        ]}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={trackingImageLoader}
      />,
    );

    const slopeBaseLayerId = computeUnifiedBaseLayerId("geo-compute-slope-1");
    await waitFor(() => {
      assert.ok(globe.layers.has(slopeBaseLayerId), "geo_compute raster should render as base layer before swipe");
    });

    // Open Layer Manager popover, expand both non-GEE rows, and click [L] on pinned preview + [R] on geo_compute slope
    fireEvent.click(view.getByTestId("map-tool-btn-layers"));
    const popover = await view.findByTestId("map-layers-popover");

    const previewRow = within(popover).getByTestId("gis-layer-row-preview:s1-preview-alpha");
    fireEvent.click(previewRow.querySelector("button[aria-expanded]") as HTMLElement);
    const leftBtn = within(previewRow).getByRole("button", { name: /S1A_ALPHA.*左|S1A_ALPHA.*Left|S1A_ALPHA.*L/i });
    fireEvent.click(leftBtn);

    const slopeRow = (
      within(popover).queryByTestId("gis-layer-row-geo-compute-slope-1") ??
      within(popover).getByTestId("gis-layer-row-geo-compute-slope-1")
    ) as HTMLElement;
    fireEvent.click(slopeRow.querySelector("button[aria-expanded]") as HTMLElement);
    const rightBtn = within(slopeRow).getByRole("button", { name: /Slope Raster \(30m\).*右|Slope Raster \(30m\).*Right|Slope Raster \(30m\).*R/i });
    fireEvent.click(rightBtn);

    // Swipe divider, single deduplicated top-center swipe status bar, and MapLibre WebGL swipe layers MUST all mount,
    // while redundant map-edge L/R pills stay hidden so nothing is occluded behind the open Layer Stack drawer.
    await waitFor(() => {
      assert.ok(globe.layers.has(SWIPE_LEFT_LAYER_ID), "non-GEE left swipe layer must mount on canvas");
      assert.ok(globe.layers.has(SWIPE_RIGHT_LAYER_ID), "non-GEE right swipe layer must mount on canvas");
      assert.ok(view.queryByTestId("map-swipe-divider") !== null, "interactive swipe divider must render for non-GEE pair");
      const swipeStatusBar = view.queryByTestId("scene-swipe-status-bar");
      assert.ok(swipeStatusBar !== null, "top-center swipe status bar must render");
      assert.equal(swipeStatusBar.textContent?.includes("S1A_ALPHA"), true);
      assert.equal(swipeStatusBar.textContent?.includes("Slope Raster (30m)"), true);
      assert.equal(view.queryByTestId("gee-swipe-left-badge") === null, true, "redundant floating left pill must stay hidden when status bar is active");
      assert.equal(view.queryByTestId("gee-swipe-right-badge") === null, true, "redundant floating right pill must stay hidden when status bar is active");
      assert.ok(!globe.layers.has(slopeBaseLayerId) || globe.state.layouts[`${slopeBaseLayerId}:visibility`] === "none", "swiped geo_compute raster must be excluded from duplicate base layers");
    });

    // Adjusting the swipe divider via keyboard updates position cleanly
    const divider = view.getByTestId("map-swipe-divider");
    assert.equal(divider.getAttribute("aria-valuenow"), "50");
    fireEvent.keyDown(divider, { key: "ArrowRight" });
    await waitFor(() => {
      assert.notEqual(view.getByTestId("map-swipe-divider").getAttribute("aria-valuenow"), "50");
    });

    // Clearing swipe removes the divider and restores base rendering
    fireEvent.click(view.getByTestId("scene-swipe-clear"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("map-swipe-divider") === null, "clearing swipe removes divider");
      assert.ok(globe.layers.has(slopeBaseLayerId), "clearing swipe restores base geo_compute raster");
    });
  } finally {
    resetMapLayerRegistryForTest();
    resetGeeLayerStoreForTest();
    resetMapLayerStoreForTest();
    cleanup();
  }
});
