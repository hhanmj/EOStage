import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { afterEach, beforeEach } from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import { LAYER_GROUP_IDS, LAYER_ORIGINS } from "../../lib/mapLayers/unifiedTypes";
import { GisLayerManagerPanel } from "./GisLayerManagerPanel";
import { MapSwipeCompareHud } from "./MapSwipeCompareHud";
import {
  syncInsarOverlayToUnifiedStore,
  upsertInsarOverlayInUnifiedStore,
} from "../../lib/mapLayers/layerInputHelpers";
import { UnifiedMapLibreRenderer } from "../../lib/spatial/unifiedMapLibreRenderer";
import { WorkbenchMap } from "../WorkbenchMap";
import { createMapLibreRuntime } from "../../test-utils/mapLibreRuntime";

const BBOX: [number, number, number, number] = [110, 30, 111, 31];
const SAMPLE_PNG =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

beforeEach(() => {
  setCurrentLocale("zh-CN");
  unifiedMapLayerStore.resetForTest();
});

afterEach(() => {
  cleanup();
  unifiedMapLayerStore.resetForTest();
  setCurrentLocale("zh-CN");
});

function seedAllEightOrigins(): void {
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "aoi-main",
    origin: "aoi_boundary",
    renderKind: "aoi_outline",
    title: "Study Area AOI",
    bbox: BBOX,
    payload: { renderKind: "aoi_outline", bbox: BBOX },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "local-dem",
    origin: "local_file",
    renderKind: "cog_image",
    title: "wuhan_dem.tif",
    bbox: BBOX,
    provenance: { filePath: "/data/wuhan_dem.tif", fileFormat: "geotiff" },
    payload: { renderKind: "cog_image", imageUrl: SAMPLE_PNG, bounds: BBOX },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "local-shp",
    origin: "local_file",
    renderKind: "geojson_vector",
    title: "study.shp",
    bbox: BBOX,
    hydrationStatus: "pending_reattach",
    provenance: { filePath: "/data/study.shp", fileFormat: "shapefile" },
    payload: {
      renderKind: "geojson_vector",
      data: { type: "FeatureCollection", features: [] },
    },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "os-bridges",
    origin: "open_science",
    renderKind: "geojson_vector",
    title: "NTAD Bridges",
    bbox: BBOX,
    payload: {
      renderKind: "geojson_vector",
      data: { type: "FeatureCollection", features: [] },
    },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "gc-poly",
    origin: "geo_compute",
    renderKind: "geojson_vector",
    title: "Computed Polygons",
    bbox: BBOX,
    payload: {
      renderKind: "geojson_vector",
      data: { type: "FeatureCollection", features: [] },
    },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "gee-ndvi",
    origin: "gee_cloud",
    renderKind: "xyz_tile",
    title: "Sentinel-2 NDVI",
    bbox: BBOX,
    provenance: { artifactId: "gee-ndvi", datasetId: "COPERNICUS/S2_SR_HARMONIZED" },
    style: {
      visible: true,
      opacity: 0.9,
      stretchVmin: -0.2,
      stretchVmax: 0.8,
      legend: { min: -0.2, max: 0.8, palette: ["#d73027", "#1a9850"], unit: "NDVI" },
    },
    payload: {
      renderKind: "xyz_tile",
      tileUrlTemplate: "https://example.test/gee/{z}/{x}/{y}.png",
      bounds: BBOX,
    },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "insar-vel",
    origin: "insar_product",
    renderKind: "cog_image",
    title: "LOS Velocity",
    bbox: BBOX,
    style: {
      visible: true,
      opacity: 0.85,
      colormapId: "vik",
      stretchVmin: -30,
      stretchVmax: 30,
      referenceLatLon: [30.5, 110.5],
    },
    payload: { renderKind: "cog_image", imageUrl: SAMPLE_PNG, bounds: BBOX },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "search-fp",
    origin: "search_footprint",
    renderKind: "geojson_vector",
    title: "Scene Footprints",
    bbox: BBOX,
    payload: {
      renderKind: "geojson_vector",
      data: { type: "FeatureCollection", features: [] },
    },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "hillshade-mdow",
    origin: "xyz_basemap",
    renderKind: "hillshade_mdow",
    title: "MDOW Hillshade",
    bbox: BBOX,
    payload: { renderKind: "hillshade_mdow", imageUrl: SAMPLE_PNG, bounds: BBOX },
  });
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "base-xyz",
    origin: "xyz_basemap",
    renderKind: "xyz_tile",
    title: "Satellite Basemap",
    payload: { renderKind: "xyz_tile", tileUrlTemplate: "https://example.test/base/{z}/{x}/{y}.png" },
  });
}

test("GisLayerManagerPanel renders all 8 distinct LayerOrigin badges, 6 collapsible groups, and pending-reattach badge", () => {
  seedAllEightOrigins();
  const view = render(
    <I18nProvider>
      <GisLayerManagerPanel workspaceId="manual" swipeSupported={true} />
    </I18nProvider>,
  );

  // All 6 groups present
  for (const groupId of LAYER_GROUP_IDS) {
    assert.ok(view.queryByTestId(`gis-layer-group-${groupId}`) !== null, `missing group ${groupId}`);
  }

  // Distinct origins rendered with zero GEE mislabeling for local files
  const ws = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
  const seenOrigins = new Set(ws.orderedLayerIds.map((id) => ws.layersById[id]?.origin));
  for (const origin of LAYER_ORIGINS) {
    assert.equal(seenOrigins.has(origin), true, `missing origin ${origin}`);
  }

  const localDemBadge = view.getByTestId("gis-layer-origin-badge-local-dem");
  assert.equal(localDemBadge.getAttribute("data-origin"), "local_file");
  assert.equal(localDemBadge.textContent?.trim(), "本地文件");
  assert.equal(view.getByTestId("gis-layer-format-badge-local-dem").textContent?.trim(), "GeoTIFF");

  const localShpBadge = view.getByTestId("gis-layer-origin-badge-local-shp");
  assert.equal(localShpBadge.getAttribute("data-origin"), "local_file");
  assert.equal(view.getByTestId("gis-layer-format-badge-local-shp").textContent?.trim(), "SHP");
  assert.ok(view.queryByTestId("gis-layer-reattach-badge-local-shp") !== null);

  // Group collapse toggles store state cleanly
  const rasterHeader = view.getByTestId("gis-layer-group-rasters").querySelector("button[aria-expanded]") as HTMLButtonElement;
  fireEvent.click(rasterHeader);
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").groupCollapsed.rasters, true);
  assert.equal(view.queryByTestId("gis-layer-row-local-dem"), null);
});

test("GisLayerManagerPanel enforces legal intra-slot reorder, blend toggle, and origin-agnostic cross-origin MapSwipeCompareHud", () => {
  seedAllEightOrigins();
  const view = render(
    <I18nProvider>
      <GisLayerManagerPanel workspaceId="manual" swipeSupported={true} />
      <MapSwipeCompareHud workspaceId="manual" />
    </I18nProvider>,
  );

  // Expand local GeoTIFF & toggle multiply blend mode
  fireEvent.click(view.getByTestId("gis-layer-title-local-dem"));
  const blendBtn = view.getByTestId("gis-layer-blend-local-dem");
  fireEvent.click(blendBtn);
  assert.equal(
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["local-dem"]?.style.blendMode,
    "multiply",
  );

  // Assign cross-origin swipe: Local GeoTIFF (left) vs GEE Cloud NDVI (right)
  fireEvent.click(view.getByTestId("gis-layer-swipe-left-local-dem"));
  fireEvent.click(view.getByTestId("gis-layer-title-gee-ndvi"));
  fireEvent.click(view.getByTestId("gis-layer-swipe-right-gee-ndvi"));

  const ws = unifiedMapLayerStore.getWorkspaceSnapshot("manual");
  assert.equal(ws.swipe.active, true);
  assert.equal(ws.swipe.leftLayerId, "local-dem");
  assert.equal(ws.swipe.rightLayerId, "gee-ndvi");

  // MapSwipeCompareHud displays BOTH true origin badges cleanly (never hardcoded GEE)
  assert.equal(view.getByTestId("scene-swipe-left-origin").textContent?.trim(), "本地文件");
  assert.equal(view.getByTestId("scene-swipe-right-origin").textContent?.trim(), "GEE 云端");
  assert.ok(view.queryByTestId("map-swipe-divider") !== null);

  // Reorder local-dem within rasters slot succeeds; moving across slot into aoi fails silently
  const initialIdx = ws.orderedLayerIds.indexOf("local-dem");
  assert.equal(unifiedMapLayerStore.reorderLayer("manual", "local-dem", 0), false);
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").orderedLayerIds.indexOf("local-dem"), initialIdx);
});

test("GisLayerManagerPanel origin badges localize cleanly in en and ja with zero Simplified Chinese leaks", () => {
  seedAllEightOrigins();
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  setCurrentLocale("en");
  const enView = render(
    <I18nProvider>
      <GisLayerManagerPanel workspaceId="manual" />
    </I18nProvider>,
  );
  assert.equal(enView.getByTestId("gis-layer-origin-badge-local-dem").textContent?.trim(), "Local File");
  assert.equal(enView.getByTestId("gis-layer-origin-badge-os-bridges").textContent?.trim(), "Open Science");
  assert.equal(enView.getByTestId("gis-layer-origin-badge-gc-poly").textContent?.trim(), "GeoCompute");
  assert.equal(enView.getByTestId("gis-layer-origin-badge-gee-ndvi").textContent?.trim(), "GEE Cloud");
  assert.equal(enView.getByTestId("gis-layer-origin-badge-insar-vel").textContent?.trim(), "InSAR Product");
  cleanup();

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  setCurrentLocale("ja");
  const jaView = render(
    <I18nProvider>
      <GisLayerManagerPanel workspaceId="manual" />
    </I18nProvider>,
  );
  assert.equal(jaView.getByTestId("gis-layer-origin-badge-local-dem").textContent?.trim(), "ローカル");
  assert.equal(jaView.getByTestId("gis-layer-origin-badge-os-bridges").textContent?.trim(), "オープン科学");
  assert.equal(jaView.getByTestId("gis-layer-origin-badge-gee-ndvi").textContent?.trim(), "GEE クラウド");
  assert.equal(jaView.getByTestId("gis-layer-origin-badge-insar-vel").textContent?.trim(), "InSAR 成果");
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

test("P1-A: InSAR product overlay carries real renderable image URL into unified renderer snapshot", async () => {
  upsertInsarOverlayInUnifiedStore(
    "manual",
    {
      id: "insar-los-test",
      title: "LOS Velocity",
      insarProjectId: "proj-1",
      productKind: "los_velocity",
      boundsWgs84: BBOX,
      previewDataUrl: SAMPLE_PNG,
      unit: "mm/yr",
      opacity: 0.85,
    },
    { autoZoom: false },
  );
  const stored = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["insar-los-test"];
  assert.ok(stored);
  assert.equal(stored.payload.renderKind, "cog_image");
  assert.equal(stored.payload.imageUrl, SAMPLE_PNG);
  assert.deepEqual(stored.payload.bounds, BBOX);

  const globe = createMapLibreRuntime(false);
  const map = new globe.runtime.Map({
    container: document.createElement("div"),
    center: [0, 0],
    zoom: 1,
    style: { version: 8, sources: {}, layers: [] },
  } as never);
  const decodedUrls: string[] = [];
  const renderer = new UnifiedMapLibreRenderer({
    loadImage: async (url) => {
      decodedUrls.push(url);
      return { src: url, crossOrigin: "" } as HTMLImageElement;
    },
  });
  renderer.reconcile(map as never, unifiedMapLayerStore.getWorkspaceSnapshot("manual"), {
    projection: "mercator",
  });
  await Promise.resolve();
  const sourceIds = renderer.getOwnedSourceIds();
  assert.equal(sourceIds.length, 1);
  const srcSpec = globe.sources.get(sourceIds[0]) as { type?: string; image?: { src?: string } } | undefined;
  assert.equal(srcSpec?.type, "image");
  assert.deepEqual(decodedUrls, [SAMPLE_PNG]);
  assert.equal(srcSpec?.image?.src, SAMPLE_PNG);

  const updatedPng = `${SAMPLE_PNG}#updated`;
  assert.equal(
    syncInsarOverlayToUnifiedStore("manual", {
      id: "insar-los-test",
      boundsWgs84: BBOX,
      previewDataUrl: updatedPng,
    }),
    true,
  );
  const updatedLayer = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["insar-los-test"];
  assert.equal(updatedLayer?.payload.renderKind, "cog_image");
  assert.equal(updatedLayer?.payload.imageUrl, updatedPng);
});

test("P2-D: MapSwipeCompareHud clear button clears a single pinned swipe layer via parent callback", () => {
  let cleared = 0;
  const view = render(
    <I18nProvider>
      <MapSwipeCompareHud
        workspaceId="manual"
        swipeLeftLayer={{
          id: "single-pin-scene",
          title: "Single Scene",
          origin: "search_footprint",
          bbox: BBOX,
          previewDataUrl: SAMPLE_PNG,
        }}
        swipeRightLayer={null}
        onClearSwipe={() => {
          cleared += 1;
        }}
      />
    </I18nProvider>,
  );
  fireEvent.click(view.getByTestId("scene-swipe-clear"));
  assert.equal(cleared, 1);
});

test("P1-B & P1-C: WorkbenchMap isolates derived layers across A -> B -> A workspace switches and syncs controlled visibility toggles", async () => {
  const globe = createMapLibreRuntime(false);
  const fakeImg = async (url: string) => ({ src: url, crossOrigin: "" }) as HTMLImageElement;
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "user-manual-layer",
    origin: "local_file",
    renderKind: "cog_image",
    title: "Manual GeoTIFF",
    bbox: BBOX,
    payload: { renderKind: "cog_image", imageUrl: SAMPLE_PNG, bounds: BBOX },
  });
  unifiedMapLayerStore.upsertLayer("agent:sess-b", {
    id: "user-agent-layer",
    origin: "gee_cloud",
    renderKind: "xyz_tile",
    title: "Agent GEE",
    bbox: BBOX,
    payload: { renderKind: "xyz_tile", tileUrlTemplate: "https://example.test/{z}/{x}/{y}.png", bounds: BBOX },
  });
  const sharedProps = {
    bbox: { west: BBOX[0], south: BBOX[1], east: BBOX[2], north: BBOX[3], crs: "EPSG:4326" as const },
    aoiBbox: { west: BBOX[0], south: BBOX[1], east: BBOX[2], north: BBOX[3], crs: "EPSG:4326" as const },
    aoiName: "AOI Test",
    scenes: [],
    selectedSceneId: null,
    onSceneSelect: () => {},
    chrome: "panel" as const,
    declutter: true,
    layerKey: "cartoLight" as const,
    tiandituToken: "",
    onLayerChange: () => {},
    drawMode: "rect" as const,
    drawActive: false,
    onDrawModeChange: () => {},
    onDrawActiveChange: () => {},
    onClearLayers: () => {},
    onRectDraw: () => {},
    onPolygonDraw: () => {},
    onPointDraw: () => {},
    globeRuntimeLoader: async () => globe.runtime,
    globeImageLoader: fakeImg,
    geodataRasterOverlay: {
      id: "test-dem-overlay",
      label: "Test DEM",
      bbox: { west: BBOX[0], south: BBOX[1], east: BBOX[2], north: BBOX[3], crs: "EPSG:4326" as const },
      previewDataUrl: SAMPLE_PNG,
    },
    localPmTiles: {
      archive_id: "pm-1",
      name: "test.pmtiles",
      path: "/tmp/test.pmtiles",
      bounds: BBOX,
      min_zoom: 0,
      max_zoom: 12,
      layer_names: ["roads"],
      file_size_bytes: 1024,
    },
  };

  const view = render(
    <I18nProvider>
      <div style={{ width: 800, height: 600 }}>
        <WorkbenchMap {...sharedProps} mapWorkspaceId="manual" />
      </div>
    </I18nProvider>,
  );

  // Controlled visibility toggles push bidirectionally through unifiedMapLayerStore.
  const geodataBtn = view.getByTestId("btn-toggle-geodata-raster-overlay");
  fireEvent.click(geodataBtn);
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["geodata:active"]?.style.visible, false);
  fireEvent.click(geodataBtn);
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["geodata:active"]?.style.visible, true);

  const pmBtn = view.getByTestId("local-pmtiles-toggle-visibility");
  fireEvent.click(pmBtn);
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["local:pmtiles"]?.style.visible, false);

  unifiedMapLayerStore.setLayerVisibility("manual", "system:terrain", false);
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["system:terrain"]?.style.visible, false);

  // Workspace switch A -> B -> A preserves user layers and sweeps derived layers from prior workspace.
  view.rerender(
    <I18nProvider>
      <div style={{ width: 800, height: 600 }}>
        <WorkbenchMap {...sharedProps} mapWorkspaceId="agent:sess-b" />
      </div>
    </I18nProvider>,
  );
  assert.ok(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["user-manual-layer"]);
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["geodata:active"], undefined);
  assert.ok(unifiedMapLayerStore.getWorkspaceSnapshot("agent:sess-b").layersById["user-agent-layer"]);
  assert.ok(unifiedMapLayerStore.getWorkspaceSnapshot("agent:sess-b").layersById["geodata:active"]);

  view.rerender(
    <I18nProvider>
      <div style={{ width: 800, height: 600 }}>
        <WorkbenchMap {...sharedProps} mapWorkspaceId="manual" />
      </div>
    </I18nProvider>,
  );
  assert.ok(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["user-manual-layer"]);
  assert.ok(unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["geodata:active"]);
  assert.equal(unifiedMapLayerStore.getWorkspaceSnapshot("agent:sess-b").layersById["geodata:active"], undefined);
  assert.ok(unifiedMapLayerStore.getWorkspaceSnapshot("agent:sess-b").layersById["user-agent-layer"]);
});

test("PR328 P2-1: WorkbenchMap skips transient:catalog-preview when pinnedPreviews owns rendering", () => {
  const globe = createMapLibreRuntime(false);
  const fakeImg = async (url: string) => ({ src: url, crossOrigin: "" }) as HTMLImageElement;
  const bbox = { west: BBOX[0], south: BBOX[1], east: BBOX[2], north: BBOX[3], crs: "EPSG:4326" as const };
  render(
    <I18nProvider>
      <div style={{ width: 800, height: 600 }}>
        <WorkbenchMap
          mapWorkspaceId="manual"
          bbox={bbox}
          aoiBbox={bbox}
          aoiName="AOI"
          scenes={[]}
          selectedSceneId={null}
          onSceneSelect={() => {}}
          chrome="panel"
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
          globeImageLoader={fakeImg}
          preview={{
            status: "ready",
            url: SAMPLE_PNG,
            bbox,
            scene_id: "scene-p21",
            product_key: "key-p21",
          } as never}
          previewMapVisible={true}
          pinnedPreviews={[
            {
              identity: "key-p21",
              sceneId: "scene-p21",
              productKey: "key-p21",
              url: SAMPLE_PNG,
              bbox,
            },
          ]}
        />
      </div>
    </I18nProvider>,
  );

  const layers = unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById;
  assert.ok(layers["preview:key-p21"], "pinned preview must remain registered");
  assert.equal(
    Object.keys(layers).some((id) => id.startsWith("transient:catalog-preview")),
    false,
    "transient:catalog-preview must not duplicate a preview owned by pinnedPreviews",
  );
});
