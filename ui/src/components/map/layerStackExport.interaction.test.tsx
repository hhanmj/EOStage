import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { beforeEach } from "node:test";
import React from "react";
import { act } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import {
  resetUnifiedTestStore as resetMapLayerStoreForTest,
  syncTestDerivedLayers as syncDerivedMapLayers,
} from "../../test-utils/unifiedLayerTestHelper";
type DerivedMapLayerInput = Record<string, unknown>;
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
      id: "local-vec-1",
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
      id: "ndvi-raster",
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

  expandLayerRow(view, "local-vec-1");
  assert.ok(
    view.getByTestId("gis-layer-export-trigger-local-vec-1"),
    "Local vector row must display vector Export trigger",
  );

  expandLayerRow(view, "ndvi-raster");
  assert.equal(
    view.queryByTestId("gis-layer-export-trigger-ndvi-raster"),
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
    origin: "aoi_boundary" as const,
    renderKind: "aoi_outline" as const,
    groupId: "aoi" as const,
    zSlot: "eostage-anchor-aoi-top" as const,
    title: "BBox AOI",
    pinned: true,
    removable: false,
    reorderable: false,
    swipeEligible: false,
    hydrationStatus: "ready" as const,
    bbox: [BBOX.west, BBOX.south, BBOX.east, BBOX.north] as [number, number, number, number],
    style: { visible: true, opacity: 1, blendMode: "normal" as const },
    provenance: {},
    payload: {
      renderKind: "aoi_outline" as const,
      bbox: [BBOX.west, BBOX.south, BBOX.east, BBOX.north] as [number, number, number, number],
    },
    createdAt: 0,
    updatedAt: 0,
  };
  assert.equal(isVectorLayerExportable(bboxOnlyAoi), true);
  const features = buildExportableVectorFeatures(bboxOnlyAoi);
  assert.equal(features.length, 1);
  const geom = features[0].geometry as { type: string; coordinates: number[][][] };
  assert.equal(geom.type, "Polygon");
  assert.equal(geom.coordinates[0].length, 5);
});

test("P1-2: export aria-label and error banner interpolate {title} and {error} with zero raw placeholders", async () => {
  for (const locale of ["zh-CN", "en", "ja"] as const) {
    cleanup();
    setCurrentLocale(locale);
    const onExportVectorLayer = async (): Promise<ExportWorkbenchVectorResult> => ({
      ok: false,
      error: "",
      code: "V3_EXPORT_VECTOR_FAILED",
    });
    const view = render(
      <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
    );
    expandLayerRow(view, "aoi:active");
    const trigger = view.getByTestId("gis-layer-export-trigger-aoi:active");
    const ariaLabel = trigger.getAttribute("aria-label") ?? "";
    assert.ok(ariaLabel.includes("红河州边界"), `locale ${locale} aria-label must include layer title`);
    assert.equal(ariaLabel.includes("{title}"), false, `locale ${locale} aria-label must not leak {title}`);

    fireEvent.click(trigger);
    fireEvent.click(view.getByTestId("gis-layer-export-format-aoi:active-geojson"));
    await flushAsync();

    const bannerText = view.getByTestId("gis-layer-export-feedback-aoi:active").textContent ?? "";
    assert.equal(bannerText.includes("{error}"), false, `locale ${locale} error banner must not leak {error}`);
    assert.ok(bannerText.length > 0);
  }
});

test("P1-3: export menu renders in document.body portal with fixed positioning, flips upward near viewport bottom, and Escape stops panel dismissal", () => {
  const onExportVectorLayer = async (): Promise<ExportWorkbenchVectorResult> =>
    makeExportOk("/tmp/out.geojson");
  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
  );
  expandLayerRow(view, "aoi:active");

  const trigger = view.getByTestId("gis-layer-export-trigger-aoi:active");
  const origGetRect = trigger.getBoundingClientRect.bind(trigger);
  trigger.getBoundingClientRect = () =>
    ({
      top: 760,
      bottom: 784,
      left: 40,
      right: 120,
      width: 80,
      height: 24,
      x: 40,
      y: 760,
      toJSON: () => ({}),
    }) as DOMRect;
  const origInnerHeight = window.innerHeight;
  Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });

  try {
    fireEvent.click(trigger);
    const menu = view.getByTestId("gis-layer-export-menu-aoi:active");
    const panel = view.getByTestId("gis-layer-manager");
    assert.equal(
      panel.contains(menu),
      false,
      "export menu must be portaled outside overflow-hidden layer manager panel",
    );
    assert.equal(menu.parentElement, document.body);
    assert.equal(menu.style.position, "fixed");
    assert.equal(menu.getAttribute("data-placement"), "up");

    // Simulate WorkbenchMap's bubble-phase Escape listener checking !e.defaultPrevented
    let outerPanelClosed = false;
    const outerEscapeListener = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented) {
        outerPanelClosed = true;
      }
    };
    window.addEventListener("keydown", outerEscapeListener);
    try {
      const escEvent = new window.KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      act(() => {
        window.dispatchEvent(escEvent);
      });
      assert.equal(escEvent.defaultPrevented, true, "Escape on open menu must call preventDefault()");
      assert.equal(outerPanelClosed, false, "Escape on open menu must NOT close outer layer panel");
      assert.equal(view.queryByTestId("gis-layer-export-menu-aoi:active"), null);
    } finally {
      window.removeEventListener("keydown", outerEscapeListener);
    }
  } finally {
    trigger.getBoundingClientRect = origGetRect;
    Object.defineProperty(window, "innerHeight", { value: origInnerHeight, configurable: true });
  }
});

test("P1-4: deriveVectorExportFilenameStem preserves non-extension dots and enforces <= 96 UTF-8 bytes without splitting surrogate pairs", () => {
  assert.equal(
    deriveVectorExportFilenameStem("01.红河哈尼族彝族自治州"),
    "01.红河哈尼族彝族自治州",
  );
  assert.equal(deriveVectorExportFilenameStem("Sentinel-1_v1.2"), "Sentinel-1_v1.2");

  const longCjk = "红河哈尼族彝族自治州行政区划边界矢量导出测试".repeat(4);
  const cjkStem = deriveVectorExportFilenameStem(longCjk);
  assert.ok(new TextEncoder().encode(cjkStem).length <= 96);
  assert.ok(cjkStem.length > 0);

  const emojiTitle = "🛰️".repeat(30);
  const emojiStem = deriveVectorExportFilenameStem(emojiTitle);
  assert.ok(new TextEncoder().encode(emojiStem).length <= 96);
  // Ensure no unpaired surrogate code units
  assert.equal(/[\uD800-\uDFFF]/.test(emojiStem.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, "")), false);
});

test("P2-1: GeometryCollection flattens to base features and unsupported/empty geometries are not exportable", () => {
  const baseLayer = {
    id: "gc-test",
    workspaceId: "manual",
    origin: "local_file" as const,
    renderKind: "geojson_vector" as const,
    groupId: "vectors_top" as const,
    zSlot: "eostage-anchor-vector-top" as const,
    title: "Mixed Collection",
    pinned: false,
    removable: true,
    reorderable: true,
    swipeEligible: false,
    hydrationStatus: "ready" as const,
    style: { visible: true, opacity: 1, blendMode: "normal" as const },
    provenance: {},
    createdAt: 0,
    updatedAt: 0,
  };

  const validGcLayer = {
    ...baseLayer,
    payload: {
      renderKind: "geojson_vector" as const,
      data: {
        type: "GeometryCollection",
        geometries: [
          { type: "Point", coordinates: [102.5, 23.2] },
          {
            type: "LineString",
            coordinates: [
              [102.1, 23.1],
              [102.6, 23.4],
            ],
          },
        ],
      },
    },
  };
  assert.equal(isVectorLayerExportable(validGcLayer), true);
  const flattened = buildExportableVectorFeatures(validGcLayer);
  assert.equal(flattened.length, 2);
  assert.equal((flattened[0].geometry as { type: string }).type, "Point");
  assert.equal((flattened[1].geometry as { type: string }).type, "LineString");

  const emptyGcLayer = {
    ...baseLayer,
    payload: {
      renderKind: "geojson_vector" as const,
      data: { type: "GeometryCollection", geometries: [] },
    },
  };
  assert.equal(isVectorLayerExportable(emptyGcLayer), false);

  const emptyCoordsLayer = {
    ...baseLayer,
    payload: {
      renderKind: "geojson_vector" as const,
      data: { type: "Polygon", coordinates: [] },
    },
  };
  assert.equal(isVectorLayerExportable(emptyCoordsLayer), false);

  const unsupportedTypeLayer = {
    ...baseLayer,
    payload: {
      renderKind: "geojson_vector" as const,
      data: { type: "Circle", coordinates: [102.5, 23.2] },
    },
  };
  assert.equal(isVectorLayerExportable(unsupportedTypeLayer), false);
});

test("P2-2: per-layer busy state is independent, stale workspace completions are dropped, and AOI updates clear stale feedback", async () => {
  const resolvers: Record<string, (res: ExportWorkbenchVectorResult) => void> = {};
  const onExportVectorLayer = (
    layer: { id: string },
  ): Promise<ExportWorkbenchVectorResult> =>
    new Promise((resolve) => {
      resolvers[layer.id] = resolve;
    });

  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
  );

  // Start export on AOI layer first (accordion shows one expanded row at a time)
  expandLayerRow(view, "aoi:active");
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  fireEvent.click(view.getByTestId("gis-layer-export-format-aoi:active-geojson"));
  assert.equal(
    (view.getByTestId("gis-layer-export-trigger-aoi:active") as HTMLButtonElement).disabled,
    true,
  );

  // Switch expanded row to local vector layer and start a concurrent export; it must NOT be blocked by AOI
  expandLayerRow(view, "local-vec-1");
  assert.equal(
    (view.getByTestId("gis-layer-export-trigger-local-vec-1") as HTMLButtonElement).disabled,
    false,
  );
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-local-vec-1"));
  fireEvent.click(view.getByTestId("gis-layer-export-format-local-vec-1-kml"));
  assert.equal(
    (view.getByTestId("gis-layer-export-trigger-local-vec-1") as HTMLButtonElement).disabled,
    true,
  );

  // Finish only AOI export; local vector layer must remain busy while AOI clears busy and shows feedback
  resolvers["aoi:active"](makeExportOk("/tmp/aoi.geojson", "geojson"));
  await flushAsync();
  assert.equal(
    (view.getByTestId("gis-layer-export-trigger-local-vec-1") as HTMLButtonElement).disabled,
    true,
  );
  expandLayerRow(view, "aoi:active");
  assert.equal(
    (view.getByTestId("gis-layer-export-trigger-aoi:active") as HTMLButtonElement).disabled,
    false,
  );
  assert.ok(view.getByTestId("gis-layer-export-feedback-aoi:active"));

  // Updating AOI geometry/title clears stale AOI feedback
  const updatedLayers = seedExportTestLayers();
  updatedLayers[0] = {
    ...updatedLayers[0],
    title: "玉溪市边界",
  };
  act(() => {
    syncDerivedMapLayers("manual", updatedLayers);
  });
  assert.equal(view.queryByTestId("gis-layer-export-feedback-aoi:active"), null);

  // Switch workspace while local-vec-1 export is still in flight; resolving it must NOT leak feedback
  act(() => {
    syncDerivedMapLayers("session:ws-2", seedExportTestLayers());
  });
  view.rerender(
    <GisLayerManagerPanel workspaceId="session:ws-2" onExportVectorLayer={onExportVectorLayer} />,
  );
  resolvers["local-vec-1"](makeExportOk("/tmp/stale.kml", "kml"));
  await flushAsync();
  expandLayerRow(view, "local-vec-1");
  assert.equal(view.queryByTestId("gis-layer-export-feedback-local-vec-1"), null);
});

test("R2-P1-2: portal export menu mounts at zIndex 1600 with measured coordinates (never 8px,8px fallback)", () => {
  const onExportVectorLayer = async (): Promise<ExportWorkbenchVectorResult> =>
    makeExportOk("/tmp/out.geojson");
  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
  );
  expandLayerRow(view, "aoi:active");

  const trigger = view.getByTestId("gis-layer-export-trigger-aoi:active");
  const origGetRect = trigger.getBoundingClientRect.bind(trigger);
  trigger.getBoundingClientRect = () =>
    ({
      top: 200,
      bottom: 224,
      left: 120,
      right: 200,
      width: 80,
      height: 24,
      x: 120,
      y: 200,
      toJSON: () => ({}),
    }) as DOMRect;

  const observedPositions: Array<{ left: string; top: string; zIndex: string }> = [];
  const observer = new MutationObserver((mutations) => {
    for (const mutation of mutations) {
      for (const node of Array.from(mutation.addedNodes)) {
        if (
          node instanceof HTMLElement &&
          node.getAttribute("data-testid") === "gis-layer-export-menu-aoi:active"
        ) {
          observedPositions.push({
            left: node.style.left,
            top: node.style.top,
            zIndex: node.style.zIndex,
          });
        }
      }
    }
  });
  observer.observe(document.body, { childList: true });

  try {
    fireEvent.click(trigger);
    const menu = view.getByTestId("gis-layer-export-menu-aoi:active");
    assert.equal(menu.style.zIndex, "1600");
    assert.equal(menu.style.left, "120px");
    assert.equal(menu.style.top, "228px");
    assert.equal(menu.getAttribute("data-placement"), "down");
    for (const snap of observedPositions) {
      assert.notEqual(
        `${snap.left},${snap.top}`,
        "8px,8px",
        "portal menu must never mount at hardcoded (8px, 8px) fallback before measurement",
      );
      assert.equal(snap.zIndex, "1600");
    }
  } finally {
    observer.disconnect();
    trigger.getBoundingClientRect = origGetRect;
  }
});

test("R2-P1-2: collapsing row, collapsing group, or removing layer clears exportMenuLayerId so Escape is not swallowed", () => {
  const onExportVectorLayer = async (): Promise<ExportWorkbenchVectorResult> =>
    makeExportOk("/tmp/out.geojson");
  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
  );

  const dispatchEscape = (): KeyboardEvent => {
    const escEvent = new window.KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    act(() => {
      window.dispatchEvent(escEvent);
    });
    return escEvent;
  };

  // Case 1: Collapse the expanded layer row without pointerdown (simulating keyboard toggle)
  expandLayerRow(view, "aoi:active");
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  assert.ok(view.getByTestId("gis-layer-export-menu-aoi:active"));
  const aoiRow = view.getByTestId("gis-layer-row-aoi:active");
  const aoiExpandBtn = aoiRow.querySelector("button[aria-expanded]");
  assert.ok(aoiExpandBtn);
  fireEvent.click(aoiExpandBtn);
  assert.equal(view.queryByTestId("gis-layer-export-menu-aoi:active"), null);
  assert.equal(
    dispatchEscape().defaultPrevented,
    false,
    "Escape must NOT be swallowed after collapsing the expanded layer row",
  );
  // Re-expanding the row must NOT mysteriously reopen the stale export menu
  fireEvent.click(aoiExpandBtn);
  assert.equal(view.queryByTestId("gis-layer-export-menu-aoi:active"), null);

  // Case 2: Collapse the target layer's group without pointerdown
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  assert.ok(view.getByTestId("gis-layer-export-menu-aoi:active"));
  const aoiGroup = view.getByTestId("gis-layer-group-aoi");
  const groupToggleBtn = aoiGroup.querySelector("button[aria-expanded]");
  assert.ok(groupToggleBtn);
  fireEvent.click(groupToggleBtn);
  assert.equal(view.queryByTestId("gis-layer-export-menu-aoi:active"), null);
  assert.equal(
    dispatchEscape().defaultPrevented,
    false,
    "Escape must NOT be swallowed after collapsing the layer group",
  );
  // Re-expanding the group must keep the menu closed
  fireEvent.click(groupToggleBtn);
  assert.equal(view.queryByTestId("gis-layer-export-menu-aoi:active"), null);

  // Case 3: External store update removes the target layer while its export menu is open
  expandLayerRow(view, "local-vec-1");
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-local-vec-1"));
  assert.ok(view.getByTestId("gis-layer-export-menu-local-vec-1"));
  act(() => {
    unifiedMapLayerStore.removeLayer("manual", "local-vec-1");
  });
  assert.equal(view.queryByTestId("gis-layer-export-menu-local-vec-1"), null);
  assert.equal(
    dispatchEscape().defaultPrevented,
    false,
    "Escape must NOT be swallowed after the target layer is removed from the store",
  );
});

test("Codex P1: editing AOI geometry without changing title, kind, or bbox updates exported geometry and clears stale feedback", async () => {
  const sharedBbox = { west: 102.0, south: 22.0, east: 104.0, north: 24.0 };
  const lowerRightTriangle = {
    type: "Polygon",
    coordinates: [
      [
        [102.0, 22.0],
        [104.0, 22.0],
        [104.0, 24.0],
        [102.0, 22.0],
      ],
    ],
  };
  const upperLeftTriangle = {
    type: "Polygon",
    coordinates: [
      [
        [102.0, 22.0],
        [104.0, 24.0],
        [102.0, 24.0],
        [102.0, 22.0],
      ],
    ],
  };

  const makeLayersWithAoiGeometry = (geojson: Record<string, unknown>) => {
    const layers = seedExportTestLayers();
    layers[0] = {
      ...layers[0],
      title: "同包络研究区",
      source: { bbox: sharedBbox, geojson },
    };
    return layers;
  };

  act(() => {
    syncDerivedMapLayers("manual", makeLayersWithAoiGeometry(lowerRightTriangle));
  });

  const exportedGeometries: unknown[] = [];
  const onExportVectorLayer = async (
    _layer: unknown,
    format: SpatialVectorExportFormat,
    features: Record<string, unknown>[],
  ): Promise<ExportWorkbenchVectorResult> => {
    exportedGeometries.push(features[0]?.geometry);
    return makeExportOk(`/tmp/same_bbox_${exportedGeometries.length}.${format}`, format);
  };

  const view = render(
    <GisLayerManagerPanel workspaceId="manual" onExportVectorLayer={onExportVectorLayer} />,
  );

  // First export writes lowerRightTriangle
  expandLayerRow(view, "aoi:active");
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  fireEvent.click(view.getByTestId("gis-layer-export-format-aoi:active-geojson"));
  await flushAsync();
  assert.deepEqual(exportedGeometries[0], lowerRightTriangle);
  assert.ok(view.getByTestId("gis-layer-export-feedback-aoi:active"));

  // Update ONLY AOI geometry (same title, kind, bbox, and JSON length)
  act(() => {
    syncDerivedMapLayers("manual", makeLayersWithAoiGeometry(upperLeftTriangle));
  });
  assert.equal(view.queryByTestId("gis-layer-export-feedback-aoi:active"), null);

  // Second export MUST write upperLeftTriangle, not the stale lowerRightTriangle
  fireEvent.click(view.getByTestId("gis-layer-export-trigger-aoi:active"));
  fireEvent.click(view.getByTestId("gis-layer-export-format-aoi:active-geojson"));
  await flushAsync();
  assert.equal(exportedGeometries.length, 2);
  assert.deepEqual(exportedGeometries[1], upperLeftTriangle);
});
