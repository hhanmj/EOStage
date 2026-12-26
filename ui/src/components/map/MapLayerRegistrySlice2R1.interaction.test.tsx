import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test, { afterEach, beforeEach } from "node:test";
import React, { act } from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import {
  pushWorkspaceCloudLayer,
  reorderLayer,
  resetMapLayerStoreForTest,
  syncDerivedMapLayers,
} from "../../lib/mapLayerStore";
import { resetMapLayerRegistryForTest } from "../../lib/mapLayers/mapLayerRegistry";
import { makeReconcilerBaseLayerId } from "../../lib/spatial/mapLayerReconciler";
import { WorkbenchMap } from "../WorkbenchMap";

const SRC_ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname), "../..");

beforeEach(() => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  setCurrentLocale("zh-CN");
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();
});

afterEach(() => {
  cleanup();
  resetMapLayerStoreForTest();
  resetMapLayerRegistryForTest();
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
  assert.match(mapSrc, /onSetLayerAsAoi=\{drawDisabled \? undefined : handleSetLayerAsAoi\}/);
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
  pushWorkspaceCloudLayer(
    {
      id: "ndvi-top",
      title: "GEE::COPERNICUS/S2::NDVI Top",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndvi",
      bbox: [110, 30, 111, 31],
      visible: true,
      opacity: 0.9,
      pinned: true,
      tileUrlTemplate: "https://example.com/top/{z}/{x}/{y}.png",
      visMin: -1,
      visMax: 1,
      palette: ["#d73027", "#1a9850"],
      unit: "NDVI",
    },
    false,
    "manual",
  );
  pushWorkspaceCloudLayer(
    {
      id: "ndwi-second",
      title: "NDWI Second",
      datasetId: "COPERNICUS/S2_SR_HARMONIZED",
      operation: "ndwi",
      bbox: [110, 30, 111, 31],
      visible: true,
      opacity: 0.9,
      pinned: true,
      tileUrlTemplate: "https://example.com/second/{z}/{x}/{y}.png",
      visMin: -0.5,
      visMax: 0.5,
      palette: ["#ffffff", "#0000ff"],
      unit: "NDWI",
    },
    false,
    "manual",
  );
  syncDerivedMapLayers("manual", [
    {
      id: "gee:ndvi-top",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "GEE::COPERNICUS/S2::NDVI Top",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: -1, max: 1, palette: ["#d73027", "#1a9850"], unit: "NDVI" } },
      source: { geeLayerId: "ndvi-top", bbox: { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" } },
    },
    {
      id: "gee:ndwi-second",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "NDWI Second",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.9,
      pinned: true,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { continuous: { min: -0.5, max: 0.5, palette: ["#ffffff", "#0000ff"], unit: "NDWI" } },
      source: { geeLayerId: "ndwi-second", bbox: { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" } },
    },
  ]);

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
    reorderLayer("manual", "gee:ndwi-second", "gee:ndvi-top");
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

  // P2-1: globe-aoi-fill-outline suppressed (line-opacity: 0) and globe-aoi-top-outline in aoiLayers
  assert.match(globeSrc, /const baseOutlineOpacity = layerId === "globe-aoi-fill" \? 0 : effectiveLineOpacity;/);
  assert.match(globeSrc, /const aoiLayers = \["globe-aoi-fill", "globe-aoi-fill-outline", "globe-aoi-top-outline"\]/);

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
