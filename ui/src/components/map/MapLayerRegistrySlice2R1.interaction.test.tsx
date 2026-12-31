import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test, { afterEach, beforeEach } from "node:test";
import React, { act } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { createMapLibreRuntime } from "../../test-utils/mapLibreRuntime";
import { LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import {
  computeUnifiedBaseLayerId,
  computeUnifiedSourceId,
} from "../../lib/spatial/unifiedMapLibreRenderer";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import { makeReconcilerBaseLayerId } from "../../lib/spatial/mapLayerReconciler";
import { VECTOR_FEATURE_INDEX_PROP } from "../../lib/spatial/vectorHitResolver";
import { WorkbenchGlobeMap } from "../WorkbenchGlobeMap";
import { WorkbenchMap } from "../WorkbenchMap";

const SRC_ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname), "../..");

beforeEach(() => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  unifiedMapLayerStore.resetForTest();
});

afterEach(() => {
  cleanup();
  unifiedMapLayerStore.resetForTest();
});

test("R1 P0-1: DesktopAgentWorkbench wires workspace-scoped onVectorAoiImported and WorkbenchMap fails closed on non-manual workspaces", () => {
  const agentWorkbenchSrc = fs.readFileSync(
    path.join(SRC_ROOT, "components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8",
  );
  // DesktopAgentWorkbench must pass onVectorAoiImported forwarding to onUpdateWorkbenchAoi
  assert.match(
    agentWorkbenchSrc,
    /onVectorAoiImported=\{[\s\S]*?onUpdateWorkbenchAoi\(/,
  );

  const mapSrc = fs.readFileSync(path.join(SRC_ROOT, "components/WorkbenchMap.tsx"), "utf8");
  // persistWorkingAoi must be strictly gated to manual workspace
  assert.match(mapSrc, /persistWorkingAoi:\s*mapWorkspaceId\s*===\s*"manual"/);
  // handleSetLayerAsAoi must fail closed (never calling setWorkingAoi when mapWorkspaceId !== "manual")
  assert.match(mapSrc, /if\s*\(mapWorkspaceId\s*!==\s*"manual"\)\s*\{[\s\S]*?return;\s*\}/);
  // handleSetVectorFeatureAsAoi must prefer extractEditableSingleRingAoi -> onPolygonDraw over onRectDraw
  assert.match(
    mapSrc,
    /const\s+singleRing\s*=\s*extractEditableSingleRingAoi\(geom as Json\);\s*if\s*\(singleRing\)\s*\{\s*onPolygonDraw\(singleRing\);/,
  );
  // drawDisabled must gate onSetLayerAsAoi and onSetFeatureAsAoi
  assert.match(mapSrc, /onSetLayerAsAoi=\{drawDisabled \? undefined : handleSetGisLayerAsAoi\}/);
  assert.match(mapSrc, /onSetFeatureAsAoi=\{drawDisabled \? undefined : handleSetVectorFeatureAsAoi\}/);
});

test("R1 P1-2: WorkbenchGlobeMap imports makeReconcilerBaseLayerId, matches exact suffixes, and never exposes raw IDs or hardcoded Vector Layer", () => {
  const globeSrc = fs.readFileSync(path.join(SRC_ROOT, "components/WorkbenchGlobeMap.tsx"), "utf8");
  assert.match(globeSrc, /import\s*\{[\s\S]*?makeReconcilerBaseLayerId[\s\S]*?\}\s*from\s*"@\/lib\/spatial\/mapLayerReconciler"/);
  assert.equal(globeSrc.includes('"Vector Layer"'), false);
  // Exact suffix matching for reconciler base IDs
  const baseId = makeReconcilerBaseLayerId("vec-layer-1");
  assert.ok(baseId.startsWith("eostage-reg-lyr-"));
  assert.match(globeSrc, /`\$\{base\}-fill`/);
  assert.match(globeSrc, /`\$\{base\}-line`/);
  assert.match(globeSrc, /`\$\{base\}-point`/);
});

test("R1 P1-3 & P2-2: WorkbenchMap rasterLegendEntries follow top-to-bottom store order, clean titles, and offset above panel bottom-left dock", () => {
  unifiedMapLayerStore.upsertLayer(
    "manual",
    {
      id: "ndwi-second",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "NDWI Second",
      bbox: [110, 30, 111, 31],
      pinned: true,
      style: {
        visible: true,
        opacity: 0.9,
        legend: { min: -0.5, max: 0.5, palette: ["#ffffff", "#0000ff"], unit: "NDWI" },
      },
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://example.com/second/{z}/{x}/{y}.png",
        bounds: [110, 30, 111, 31],
      },
    },
    { autoZoom: false, placeOnTop: false },
  );
  unifiedMapLayerStore.upsertLayer(
    "manual",
    {
      id: "ndvi-top",
      origin: "gee_cloud",
      renderKind: "xyz_tile",
      title: "GEE::COPERNICUS/S2::NDVI Top",
      bbox: [110, 30, 111, 31],
      pinned: true,
      style: {
        visible: true,
        opacity: 0.9,
        legend: { min: -1, max: 1, palette: ["#d73027", "#1a9850"], unit: "NDVI" },
      },
      payload: {
        renderKind: "xyz_tile",
        tileUrlTemplate: "https://example.com/top/{z}/{x}/{y}.png",
        bounds: [110, 30, 111, 31],
      },
    },
    { autoZoom: false, placeOnTop: true },
  );
  // Both layers are already in unifiedMapLayerStore in top-to-bottom order.

  const view = render(
    <WorkbenchMap
      mapWorkspaceId="manual"
      chrome="panel"
      declutter={false}
      aoiBbox={{ west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" }}
      scenes={[]}
      selectedSceneId={null}
      onSelectScene={() => {}}
      drawActive={false}
      drawMode="rect"
      onDrawActiveChange={() => {}}
      onRectDraw={() => {}}
      onPolygonDraw={() => {}}
      layerKey="arcgis_satellite"
      onLayerChange={() => {}}
      annotations={false}
      onAnnotationsChange={() => {}}
      tiandituToken=""
    />,
  );

  const card = view.getByTestId("raster-colorbar-legend-card") as HTMLElement;
  // Top-most layer in store order ("gee:ndvi-top") is active first (not reversed!)
  assert.ok(card.textContent?.includes("NDVI Top"));
  // P2-2: offset above map-bottom-left-dock when chrome === "panel" && !declutter
  const bottomPx = Number.parseInt(card.style.bottom || "0", 10);
  assert.ok(bottomPx >= 132, `Expected colorbar bottom offset >= 132px, got ${bottomPx}`);

  // Reorder gee:ndwi-second above gee:ndvi-top and verify colorbar follows live top-most layer
  act(() => {
    unifiedMapLayerStore.moveLayerByDelta("manual", "ndwi-second", -1);
  });
  assert.ok(view.getByTestId("raster-colorbar-legend-card").textContent?.includes("NDWI Second"));
});

test("R1 P1-4, P1-5 & P2-1: WorkbenchGlobeMap draw/probe precedence, vector-over-scene priority, single AOI outline, and styleReadyRef reset", () => {
  const globeSrc = fs.readFileSync(path.join(SRC_ROOT, "components/WorkbenchGlobeMap.tsx"), "utf8");

  // P1-4: drawActiveRef checked BEFORE probeModeActiveRef
  const drawGuardIdx = globeSrc.indexOf("if (drawActiveRef.current) return;");
  const probeBranchIdx = globeSrc.indexOf("if (probeModeActiveRef.current && onMapProbeClickRef.current)");
  assert.ok(drawGuardIdx > 0 && probeBranchIdx > drawGuardIdx);

  // P1-4: probe queryRenderedFeatures restricted to collectVectorInspectorLayerIds()
  assert.match(globeSrc, /const vectorLayerIds = collectVectorInspectorLayerIds\(\);/);

  // P1-4: user vector hits take precedence over globe-scene-fill without dual-firing
  assert.match(globeSrc, /if \(onVectorFeatureClickRef\.current && typeof map\.queryRenderedFeatures === "function"\) \{[\s\S]*?return;\s*\}/);
  // Bare scene click clears vector inspector
  assert.match(globeSrc, /onVectorFeatureClickRef\.current\(null\);/);

  // AOI renders white outer casing beneath yellow outline (both below search footprints)
  assert.match(globeSrc, /const casingId = `\$\{layerId\}-casing`;/);
  assert.match(globeSrc, /const aoiLayers = \["globe-aoi-fill", "globe-aoi-fill-casing", "globe-aoi-fill-outline"\]/);

  // P2-1: handleBeforeStyleReload sets styleReadyRef.current = false
  assert.match(globeSrc, /const handleBeforeStyleReload = useCallback\(\(\) => \{\s*styleReadyRef\.current = false;/);
});

test("Visual QC R1 P2-4: pixel probe deduplicates repeated metric/unit labels and omits leading middot before QA mask line", async () => {
  const { formatPixelProbeMetricValue } = await import("../WorkbenchMap");
  assert.equal(formatPixelProbeMetricValue("NDVI", 0.2553, "NDVI"), "0.2553");
  assert.equal(formatPixelProbeMetricValue("NDVI", 0.2553, "ndvi"), "0.2553");
  assert.equal(formatPixelProbeMetricValue("Elevation", 1234.5, "m"), "1234.5000 m");
  assert.equal(formatPixelProbeMetricValue("B4", 0.1234, ""), "0.1234");

  const mapSrc = fs.readFileSync(path.join(SRC_ROOT, "components/WorkbenchMap.tsx"), "utf8");
  const maskIdx = mapSrc.indexOf('data-testid="gee-pixel-probe-mask"');
  assert.ok(maskIdx > 0, "expected gee-pixel-probe-mask element in WorkbenchMap.tsx");
  const maskSnippet = mapSrc.slice(maskIdx, maskIdx + 360);
  assert.equal(maskSnippet.includes("· "), false, "mask line must not have a stray leading middot");
  assert.match(maskSnippet, /t\("mapWorkbench\.gee\.probeMaskLabel"\)\}: \{geeProbeState\.result\.qa_mask_method\}/);
});

test("Codex P1: Set as AOI preserves full unclipped source polygon even when queryRenderedFeatures returns a tile-clipped fragment", async () => {
  const fullPolygon = {
    type: "Polygon",
    coordinates: [
      [
        [100, 20],
        [120, 20],
        [120, 40],
        [100, 40],
        [100, 20],
      ],
    ],
  };
  const clippedFragment = {
    type: "Polygon",
    coordinates: [
      [
        [110, 30],
        [111, 30],
        [111, 31],
        [110, 31],
        [110, 30],
      ],
    ],
  };

  unifiedMapLayerStore.upsertLayer("manual", {
    id: "study:wide-basin",
    origin: "local_file",
    renderKind: "geojson_vector",
    title: "Wide Study Basin",
    bbox: [100, 20, 120, 40],
    style: { visible: true, opacity: 0.9 },
    payload: {
      renderKind: "geojson_vector",
      data: {
        type: "FeatureCollection",
        features: [
          {
            id: "basin-full-01",
            type: "Feature",
            properties: { basin_name: "Yangtze Wide" },
            geometry: fullPolygon,
          },
        ],
      },
    },
  });

  const globe = createMapLibreRuntime();
  const importedCalls: Array<{ geometry: Record<string, unknown>; bbox: any; label: string }> = [];
  const view = render(
    <div style={{ width: 900, height: 640 }}>
      <WorkbenchMap
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={async () => document.createElement("img")}
        mapWorkspaceId="manual"
        chrome="panel"
        declutter={false}
        aoiBbox={{ west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" }}
        scenes={[]}
        selectedSceneId={null}
        onSelectScene={() => {}}
        drawActive={false}
        drawMode="rect"
        onDrawActiveChange={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onVectorAoiImported={(geometry, bbox, label) => {
          importedCalls.push({ geometry, bbox, label });
        }}
        layerKey="osm"
        onLayerChange={() => {}}
        annotations={false}
        onAnnotationsChange={() => {}}
        tiandituToken=""
      />
    </div>,
  );

  const wideBasinBase = computeUnifiedBaseLayerId("study:wide-basin");
  const wideBasinSrc = computeUnifiedSourceId("study:wide-basin");
  await waitFor(() => assert.ok(globe.layers.has(`${wideBasinBase}-fill`)));
  // Confirm the mounted GeoJSON source stamped __eostage_feature_idx on feature 0
  const mountedSource = globe.sources.get(wideBasinSrc);
  assert.equal(mountedSource?.data?.features?.[0]?.properties?.[VECTOR_FEATURE_INDEX_PROP], 0);

  // Simulate MapLibre queryRenderedFeatures returning a tile-clipped fragment
  globe.state.unprojectOverride = () => ({ lng: 110.5, lat: 30.5 });
  globe.state.queryRenderedFeaturesOverride = () => [
    {
      layer: { id: `${wideBasinBase}-fill` },
      properties: { [VECTOR_FEATURE_INDEX_PROP]: 0, basin_name: "Yangtze Wide" },
      geometry: clippedFragment,
    },
  ];

  act(() => {
    globe.emit("click", { point: { x: 120, y: 120 }, originalEvent: { detail: 1 } });
  });

  await waitFor(() => assert.ok(view.getByTestId("vector-feature-inspector-popover")));
  // Internal index prop must never leak into the inspector table
  assert.equal(view.queryByTestId(`vector-feature-prop-${VECTOR_FEATURE_INDEX_PROP}`), null);
  assert.ok(view.getByTestId("vector-feature-prop-basin_name"));

  fireEvent.click(view.getByTestId("vector-feature-inspector-set-aoi"));
  assert.equal(importedCalls.length, 1);
  assert.deepEqual(importedCalls[0]!.geometry, fullPolygon);
  assert.deepEqual(importedCalls[0]!.bbox, {
    west: 100,
    south: 20,
    east: 120,
    north: 40,
    crs: "EPSG:4326",
  });
  assert.equal(importedCalls[0]!.label, "Wide Study Basin");
});

test("Codex P2: clicking -outline layer hits on external and GEE vectors resolves to the real layer ID and keeps the inspector open", async () => {
  unifiedMapLayerStore.upsertLayer("manual", {
    id: "insar:coherence",
    origin: "insar_product",
    renderKind: "geojson_vector",
    title: "InSAR Coherence Boundary",
    bbox: [110, 30, 111, 31],
    style: { visible: true, opacity: 0.9 },
    payload: {
      renderKind: "geojson_vector",
      data: {
        type: "FeatureCollection",
        features: [
          {
            type: "Feature",
            properties: { track: "T142" },
            geometry: {
              type: "LineString",
              coordinates: [
                [110.1, 30.2],
                [110.9, 30.8],
              ],
            },
          },
        ],
      },
    },
  });

  unifiedMapLayerStore.upsertLayer("manual", {
    id: "gee-boundary",
    origin: "gee_cloud",
    renderKind: "geojson_vector",
    title: "GEE Watershed Outline",
    bbox: [110, 30, 111, 31],
    style: { visible: true, opacity: 0.85 },
    payload: {
      renderKind: "geojson_vector",
      data: {
        type: "FeatureCollection",
        features: [
          {
            type: "Feature",
            properties: { watershed_id: "WS-09" },
            geometry: {
              type: "LineString",
              coordinates: [
                [110.2, 30.3],
                [110.8, 30.7],
              ],
            },
          },
        ],
      },
    },
  });

  const globe = createMapLibreRuntime();
  const view = render(
    <div style={{ width: 900, height: 640 }}>
      <WorkbenchMap
        globeRuntimeLoader={async () => globe.runtime}
        globeImageLoader={async () => document.createElement("img")}
        mapWorkspaceId="manual"
        chrome="panel"
        declutter={false}
        aoiBbox={{ west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" }}
        scenes={[]}
        selectedSceneId={null}
        onSelectScene={() => {}}
        drawActive={false}
        drawMode="rect"
        onDrawActiveChange={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        layerKey="osm"
        onLayerChange={() => {}}
        annotations={false}
        onAnnotationsChange={() => {}}
        tiandituToken=""
      />
    </div>,
  );

  const geeRegLineId = `${computeUnifiedBaseLayerId("gee-boundary")}-line`;
  const cohLineId = `${computeUnifiedBaseLayerId("insar:coherence")}-line`;
  await waitFor(() => assert.ok(globe.layers.has(cohLineId)));
  await waitFor(() => assert.ok(globe.layers.has(geeRegLineId)));

  // 1) External vector -line hit keeps inspector open with resolved title
  globe.state.unprojectOverride = () => ({ lng: 110.5, lat: 30.5 });
  globe.state.queryRenderedFeaturesOverride = () => [
    {
      layer: { id: cohLineId },
      properties: { [VECTOR_FEATURE_INDEX_PROP]: 0, track: "T142" },
      geometry: {
        type: "LineString",
        coordinates: [
          [110.1, 30.2],
          [110.5, 30.5],
        ],
      },
    },
  ];
  act(() => {
    globe.emit("click", { point: { x: 140, y: 140 }, originalEvent: { detail: 1 } });
  });

  await waitFor(() => {
    const title = view.getByTestId("vector-feature-inspector-title");
    assert.ok(title.textContent?.includes("InSAR Coherence Boundary"));
  });
  assert.ok(view.getByTestId("vector-feature-prop-track"));

  // 2) Registry-managed GEE vector -line hit also resolves cleanly and keeps inspector open
  globe.state.queryRenderedFeaturesOverride = () => [
    {
      layer: { id: geeRegLineId },
      properties: { [VECTOR_FEATURE_INDEX_PROP]: 0, watershed_id: "WS-09" },
      geometry: {
        type: "LineString",
        coordinates: [
          [110.2, 30.3],
          [110.5, 30.5],
        ],
      },
    },
  ];
  act(() => {
    globe.emit("click", { point: { x: 150, y: 150 }, originalEvent: { detail: 1 } });
  });

  await waitFor(() => {
    const title = view.getByTestId("vector-feature-inspector-title");
    assert.ok(title.textContent?.includes("GEE Watershed Outline"));
  });
  assert.ok(view.getByTestId("vector-feature-prop-watershed_id"));

  // 3) Direct legacy GEE vector -outline hit in WorkbenchGlobeMap resolves layerId + full unclipped geometry
  const legacyGlobe = createMapLibreRuntime();
  const fullGeePoly = {
    type: "Polygon",
    coordinates: [
      [
        [105, 25],
        [115, 25],
        [115, 35],
        [105, 35],
        [105, 25],
      ],
    ],
  };
  const clickedHits: any[] = [];
  render(
    <div style={{ width: 900, height: 640 }}>
      <WorkbenchGlobeMap
        projection="mercator"
        basemapKey="osm"
        loadRuntime={async () => legacyGlobe.runtime}
        loadImage={async () => document.createElement("img")}
        layers={{
          aoi: { type: "FeatureCollection", features: [] },
          scenes: { type: "FeatureCollection", features: [] },
          selectedScenes: { type: "FeatureCollection", features: [] },
          images: [],
          geeVectorLayers: [
            {
              id: "gee-legacy-poly",
              title: "Legacy GEE Poly",
              opacity: 0.9,
              geojson: {
                type: "FeatureCollection",
                features: [
                  {
                    type: "Feature",
                    properties: { zone: "Z-1" },
                    geometry: fullGeePoly,
                  },
                ],
              },
            },
          ],
        }}
        onVectorFeatureClick={(hit) => clickedHits.push(hit)}
      />
    </div>,
  );

  await waitFor(() => assert.ok(legacyGlobe.layers.has("globe-gee-vec-gee-legacy-poly-outline")));
  legacyGlobe.state.unprojectOverride = () => ({ lng: 110, lat: 30 });
  legacyGlobe.state.queryRenderedFeaturesOverride = () => [
    {
      layer: { id: "globe-gee-vec-gee-legacy-poly-outline" },
      properties: { [VECTOR_FEATURE_INDEX_PROP]: 0, zone: "Z-1" },
      geometry: {
        type: "Polygon",
        coordinates: [
          [
            [110, 30],
            [111, 30],
            [111, 31],
            [110, 31],
            [110, 30],
          ],
        ],
      },
    },
  ];
  act(() => {
    legacyGlobe.emit("click", { point: { x: 160, y: 160 }, originalEvent: { detail: 1 } });
  });
  await waitFor(() => assert.equal(clickedHits.length, 1));
  assert.equal(clickedHits[0].layerId, "gee-legacy-poly");
  assert.equal(clickedHits[0].layerTitle, "Legacy GEE Poly");
  assert.deepEqual(clickedHits[0].geometry, fullGeePoly);
});
