import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { beforeEach } from "node:test";
import React from "react";
import { act } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import {
  resetMapLayerStoreForTest,
  syncDerivedMapLayers,
  type DerivedMapLayerInput,
} from "../../lib/mapLayerStore";
import type {
  ExportWorkbenchVectorResult,
  SpatialVectorExportFormat,
} from "../../lib/bridge";
import {
  buildExportableVectorFeatures,
  deriveVectorExportFilenameStem,
  GisLayerManagerPanel,
  isVectorLayerExportable,
} from "./GisLayerManagerPanel";

const BBOX = { west: 102.0, south: 22.5, east: 103.5, north: 24.0, crs: "EPSG:4326" as const };

function makeDensePolygon(vertexCount = 2400): Record<string, unknown> {
  const ring: [number, number][] = [];
  for (let i = 0; i < vertexCount; i += 1) {
    const theta = (2 * Math.PI * i) / vertexCount;
    const radius = 0.25 + 0.03 * Math.sin(7 * theta);
    ring.push([
      Number((102.75 + radius * Math.cos(theta)).toFixed(6)),
      Number((23.25 + radius * Math.sin(theta)).toFixed(6)),
    ]);
  }
  ring.push([ring[0][0], ring[0][1]]);
  return {
    type: "Polygon",
    coordinates: [ring],
  };
}

function seedExportTestLayers(): DerivedMapLayerInput[] {
  const densePolygon = makeDensePolygon(2400);
  const localVectorFc = {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        properties: { name: "红河断层线", fault_id: "HH-01" },
        geometry: {
          type: "LineString",
          coordinates: [
            [102.1, 23.1],
            [102.5, 23.3],
            [103.0, 23.4],
          ],
        },
      },
    ],
  };

  return [
    {
      id: "aoi:active",
      kind: "aoi",
      group: "vector",
      origin: "aoi",
      title: "红河州边界",
      subtitle: "admin",
      persistence: "system",
      visible: true,
      opacity: 1,
      pinned: true,
      removable: false,
      reorderable: false,
      swipeEligible: false,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "AOI", color: "#facc15" }] },
      source: { bbox: BBOX, geojson: densePolygon },
    },
    {
      id: "gee:local-vec-1",
      kind: "gee_vector",
      group: "vector",
      origin: "local",
      title: "honghe_faults.geojson",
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
      legend: { items: [{ label: "Vector", color: "#38bdf8" }] },
      source: { bbox: BBOX, geojson: localVectorFc, geeLayerId: "local-vec-1" },
    },
    {
      id: "gee:ndvi-raster",
      kind: "gee_raster",
      group: "overlay",
      origin: "gee",
      title: "Sentinel-2 NDVI",
      subtitle: "COPERNICUS/S2_SR_HARMONIZED",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.85,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: {
        continuous: { min: -0.2, max: 0.9, unit: "NDVI", palette: ["#a50026", "#006837"] },
      },
      source: { bbox: BBOX, tileUrlTemplate: "https://example.test/{z}/{x}/{y}", geeLayerId: "ndvi-raster" },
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
  ];
}

async function flushAsync(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

function expandLayerRow(view: ReturnType<typeof render>, layerId: string): void {
  const row = view.getByTestId(`gis-layer-row-${layerId}`);
  const expandButton = row.querySelector("button[aria-expanded]");
  assert.ok(expandButton, `layer row ${layerId} must have an expand toggle button`);
  fireEvent.click(expandButton);
}

beforeEach(() => {
  cleanup();
  resetMapLayerStoreForTest();
  if (typeof window !== "undefined") {
    window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  }
  setCurrentLocale("zh-CN");
  syncDerivedMapLayers("manual", seedExportTestLayers());
});

function makeExportOk(
  path: string,
  format: SpatialVectorExportFormat = "geojson",
  featureCount = 1,
): ExportWorkbenchVectorResult {
  const filename = path.split("/").pop() ?? `out.${format}`;
  return {
    ok: true,
    path,
    filename,
    format,
    feature_count: featureCount,
    size_bytes: 1024,
    renamed_from_existing: false,
    companion_files: [],
  };
}

test("AOI and local vector rows render Export dropdown; raster and scene footprint rows do not", () => {
  const onExportVectorLayer = async (): Promise<ExportWorkbenchVectorResult> =>
    makeExportOk("/tmp/out.geojson");
  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
  );

  expandLayerRow(view, "aoi:active");
  assert.ok(
    view.getByTestId("gis-layer-export-trigger-aoi:active"),
    "AOI row must display vector Export trigger",
  );

  expandLayerRow(view, "gee:local-vec-1");
  assert.ok(
    view.getByTestId("gis-layer-export-trigger-gee:local-vec-1"),
    "Local vector row must display vector Export trigger",
  );

  expandLayerRow(view, "gee:ndvi-raster");
  assert.equal(
    view.queryByTestId("gis-layer-export-trigger-gee:ndvi-raster"),
    null,
    "GEE NDVI raster row must NOT display vector Export trigger",
  );

  expandLayerRow(view, "workbench:scene-footprints");
  assert.equal(
    view.queryByTestId("gis-layer-export-trigger-workbench:scene-footprints"),
    null,
    "Scene footprint row must NOT display vector Export trigger",
  );
});

test("clicking GeoJSON / KML / KMZ / SHP invokes export callback with full 2400-vertex geometry and exact format", async () => {
  const calls: Array<{
    layerId: string;
    format: SpatialVectorExportFormat;
    features: Record<string, unknown>[];
  }> = [];

  const onExportVectorLayer = async (
    layer: { id: string },
    format: SpatialVectorExportFormat,
    features: Record<string, unknown>[],
  ): Promise<ExportWorkbenchVectorResult> => {
    calls.push({ layerId: layer.id, format, features });
    return makeExportOk(`/tmp/honghe.${format}`, format, features.length);
  };

  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
  );
  expandLayerRow(view, "aoi:active");

  const formats: SpatialVectorExportFormat[] = ["geojson", "kml", "kmz", "shp"];
  for (const format of formats) {
    fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
    assert.ok(
      view.getByTestId("gis-layer-export-menu-aoi:active"),
      `export menu should open for ${format}`,
    );
    fireEvent.click(view.getByTestId(`gis-layer-export-format-aoi:active-${format}`));
    await flushAsync();
  }

  assert.deepEqual(
    calls.map((c) => c.format),
    ["geojson", "kml", "kmz", "shp"],
  );
  for (const call of calls) {
    assert.equal(call.layerId, "aoi:active");
    assert.equal(call.features.length, 1);
    const geom = call.features[0].geometry as { type: string; coordinates: number[][][] };
    assert.equal(geom.type, "Polygon");
    assert.equal(
      geom.coordinates[0].length,
      2401,
      "full 2400-vertex closed polygon ring must be preserved unclipped",
    );
  }
});

test("Escape key and outside-click cleanly dismiss the export dropdown menu", () => {
  const onExportVectorLayer = async (): Promise<ExportWorkbenchVectorResult> =>
    makeExportOk("/tmp/out.geojson");
  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
  );
  expandLayerRow(view, "aoi:active");

  // Dismiss with Escape
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  assert.ok(view.getByTestId("gis-layer-export-menu-aoi:active"));
  fireEvent.keyDown(window, { key: "Escape" });
  assert.equal(view.queryByTestId("gis-layer-export-menu-aoi:active"), null);

  // Dismiss with outside pointerdown
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  assert.ok(view.getByTestId("gis-layer-export-menu-aoi:active"));
  fireEvent.pointerDown(document.body);
  assert.equal(view.queryByTestId("gis-layer-export-menu-aoi:active"), null);
});

test("success feedback renders exported path + Reveal in Finder action, and error feedback renders alert", async () => {
  const revealedPaths: string[] = [];
  let shouldFail = false;
  const onExportVectorLayer = async (
    _layer: { id: string },
    format: SpatialVectorExportFormat,
  ): Promise<ExportWorkbenchVectorResult> => {
    if (shouldFail) {
      return { ok: false, error: "Disk full", code: "V3_EXPORT_VECTOR_FAILED" };
    }
    return makeExportOk(`/Users/demo/Exports/honghe.${format}`, format);
  };

  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      onExportVectorLayer={onExportVectorLayer}
      onRevealExportedFile={(path) => {
        revealedPaths.push(path);
      }}
    />,
  );
  expandLayerRow(view, "aoi:active");

  // Success path
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  fireEvent.click(view.getByTestId("gis-layer-export-format-aoi:active-kmz"));
  await flushAsync();

  const successBanner = view.getByTestId("gis-layer-export-feedback-aoi:active");
  assert.equal(successBanner.getAttribute("role"), "status");
  assert.match(successBanner.textContent ?? "", /\/Users\/demo\/Exports\/honghe\.kmz/);

  const revealBtn = view.getByTestId("gis-layer-export-reveal-aoi:active");
  fireEvent.click(revealBtn);
  assert.deepEqual(revealedPaths, ["/Users/demo/Exports/honghe.kmz"]);

  // Error path
  shouldFail = true;
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  fireEvent.click(view.getByTestId("gis-layer-export-format-aoi:active-shp"));
  await flushAsync();

  const errorBanner = view.getByTestId("gis-layer-export-feedback-aoi:active");
  assert.equal(errorBanner.getAttribute("role"), "alert");
  assert.match(errorBanner.textContent ?? "", /Disk full/);
  assert.equal(view.queryByTestId("gis-layer-export-reveal-aoi:active"), null);
});

test("3-language i18n (zh-CN, en, ja) renders localized export labels with zero banned copy", () => {
  const expectedByLocale: Record<"zh-CN" | "en" | "ja", string> = {
    "zh-CN": "导出",
    en: "Export",
    ja: "エクスポート",
  };
  const onExportVectorLayer = async (): Promise<ExportWorkbenchVectorResult> =>
    makeExportOk("/tmp/out.geojson");

  for (const locale of ["zh-CN", "en", "ja"] as const) {
    cleanup();
    setCurrentLocale(locale);
    const view = render(
      <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
    );
    expandLayerRow(view, "aoi:active");
    const trigger = view.getByTestId("gis-layer-export-trigger-aoi:active");
    assert.ok(
      (trigger.textContent ?? "").includes(expectedByLocale[locale]),
      `locale ${locale} trigger should contain ${expectedByLocale[locale]}`,
    );
    fireEvent.click(trigger);
    const menuText = view.getByTestId("gis-layer-export-menu-aoi:active").textContent ?? "";
    assert.ok(menuText.includes(".geojson"));
    assert.ok(menuText.includes(".kml"));
    assert.ok(menuText.includes(".kmz"));
    assert.ok(menuText.includes(".shp"));
    assert.equal(menuText.includes("脚印"), false);
    assert.equal(menuText.includes("足迹"), false);
  }
});

test("vector export helpers sanitize filenames and fall back to AOI bbox polygon when needed", () => {
  assert.equal(deriveVectorExportFilenameStem("honghe_faults.geojson"), "honghe_faults");
  assert.equal(deriveVectorExportFilenameStem("  /bad:name*?.kml  "), "bad_name");
  assert.equal(deriveVectorExportFilenameStem("   "), "layer_export");

  const bboxOnlyAoi = {
    id: "aoi:active",
    workspaceId: "manual",
    kind: "aoi" as const,
    group: "vector" as const,
    origin: "aoi" as const,
    title: "BBox AOI",
    persistence: "system" as const,
    visible: true,
    opacity: 1,
    zIndex: 0,
    pinned: true,
    removable: false,
    reorderable: false,
    swipeEligible: false,
    status: "ready" as const,
    capabilities: { flat: true, globe: true },
    legend: {},
    source: { bbox: BBOX },
  };
  assert.equal(isVectorLayerExportable(bboxOnlyAoi), true);
  const features = buildExportableVectorFeatures(bboxOnlyAoi);
  assert.equal(features.length, 1);
  const geom = features[0].geometry as { type: string; coordinates: number[][][] };
  assert.equal(geom.type, "Polygon");
  assert.equal(geom.coordinates[0].length, 5);
});
