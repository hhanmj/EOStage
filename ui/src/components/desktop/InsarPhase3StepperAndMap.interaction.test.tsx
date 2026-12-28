import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { setCurrentLocale } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import { projectSarProductToScene, type SarProduct } from "@/lib/sarProduct";
import { InsarProcessingPage } from "./InsarProcessingPage";
import { InsarMintpyResultPanel } from "./InsarMintpyResultPanel";
import {
  DARK_BASEMAP_TILE,
  DARK_REFERENCE_TILE,
  LIGHT_BASEMAP_TILE,
  LIGHT_REFERENCE_TILE,
  extractSceneFootprintFeatures,
  syncInsarPreviewMap,
  toMapLibreImageCoordinates,
  type InsarPreviewSyncState,
} from "./InsarMapPreview";

test.afterEach(() => {
  cleanup();
  setCurrentLocale("zh-CN");
  window.localStorage.clear();
  window.sessionStorage.clear();
});

function makeRealProjectedS1Scene(
  id: string,
  date: string,
  bbox: { west: number; south: number; east: number; north: number },
  useGeoJson: boolean,
): SceneRow {
  const product: SarProduct = {
    product_key: `ASF::SLC-BURST::${id}`,
    provider: "ASF",
    dataset: "SLC-BURST",
    product_id: id,
    scene_id: id,
    product_family: "sar_slc",
    platform: "SENTINEL-1A",
    instrument: "C-SAR",
    processing_level: "BURST",
    beam_mode: "IW",
    beam_swath: "IW2",
    polarization: "VV",
    flight_direction: "DESCENDING",
    look_direction: "R",
    absolute_orbit: 50123,
    relative_orbit: 143,
    frame: 526,
    asf_frame: "526",
    path: 143,
    acquisition_start: `${date}T00:00:00Z`,
    acquisition_stop: `${date}T00:00:10Z`,
    footprint_bbox: { ...bbox, crs: "EPSG:4326" },
    footprint_geojson: useGeoJson
      ? {
          type: "Feature",
          properties: {},
          geometry: {
            type: "Polygon",
            coordinates: [
              [
                [bbox.west, bbox.south],
                [bbox.east, bbox.south],
                [bbox.east, bbox.north],
                [bbox.west, bbox.north],
                [bbox.west, bbox.south],
              ],
            ],
          },
        }
      : null,
    download_url: `https://example.invalid/${id}.zip`,
    file_name: `${id}.zip`,
    file_size_remote: 123456,
    checksum: null,
    local_path: null,
    native_metadata: { perpendicularBaseline: 0 },
    burst: null,
  };
  return projectSarProductToScene(product) as unknown as SceneRow;
}

test("Phase 3: top horizontal stepper replaces left 240px rail, uses uniform ARIA nav, and exposes direct Step 03 import CTA", async () => {
  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes: [],
    }),
  );

  await waitFor(() => {
    const stepper = view.getByTestId("insar-workflow-stepper");
    assert.ok(stepper);
    assert.equal(view.queryByTestId("insar-workflow-sidebar"), null);
    // P2-2: no mixed role="tab" inside a tablist wrapper
    assert.equal(stepper.querySelector('[role="tablist"]'), null);
    assert.equal(stepper.querySelector('[role="tab"]'), null);
    assert.equal(view.getByTestId("insar-compose-subview-plan").getAttribute("aria-current"), "step");
    assert.ok(view.getByTestId("insar-env-status-panel"));
  });

  // Direct import CTA in Step 01 empty state jumps straight to Step 03
  fireEvent.click(view.getByTestId("insar-empty-import-stack-btn"));
  await waitFor(() => {
    assert.ok(view.getByTestId("insar-module-03-view"));
    assert.equal(view.getByTestId("insar-module-03-btn").getAttribute("aria-current"), "step");
    assert.equal(view.getByTestId("insar-module-03-btn").getAttribute("data-active"), "true");
  });
});

test("Phase 3 (P0-2): Step 01 extracts real footprint_geojson & footprint_bbox from projectSarProductToScene rows", async () => {
  const scenes = [
    makeRealProjectedS1Scene(
      "S1_143_IW2_20260101T000000_VV_AAAA-BURST",
      "2026-01-01",
      { west: -99.3, south: 19.2, east: -98.9, north: 19.6 },
      true,
    ),
    makeRealProjectedS1Scene(
      "S1_143_IW2_20260113T000000_VV_BBBB-BURST",
      "2026-01-13",
      { west: -99.28, south: 19.22, east: -98.88, north: 19.62 },
      false,
    ),
  ];

  const features = extractSceneFootprintFeatures(scenes);
  assert.equal(features.length, 2);
  assert.equal((features[0].properties as Record<string, unknown>).orbit, "DESCENDING");
  assert.equal((features[1].properties as Record<string, unknown>).orbit, "DESCENDING");

  const view = render(
    React.createElement(InsarProcessingPage, {
      scenes,
    }),
  );

  await waitFor(() => {
    assert.ok(view.getByTestId("insar-step01-view-network-btn"));
    assert.equal(view.getByTestId("insar-step01-view-map-btn").textContent, "影像范围地图");
  });

  fireEvent.click(view.getByTestId("insar-step01-view-map-btn"));
  await waitFor(() => {
    const preview = view.getByTestId("insar-step01-map-preview");
    assert.ok(preview);
    assert.equal(preview.getAttribute("data-fallback"), "no-webgl");
    assert.ok(preview.textContent?.includes("已定位 2 景影像范围"));
    assert.ok(preview.textContent?.includes("-99.300"));
  });

  fireEvent.click(view.getByTestId("insar-step01-view-network-btn"));
  await waitFor(() => {
    assert.equal(view.queryByTestId("insar-step01-map-preview"), null);
  });
});

test("Phase 3 (P0-1 & P1-1 & P2-3 & P2-4): ImageSource uses strict 2D 4-corner tuple, syncs dynamic overlay/opacity/removal/beforeId/markers/theme/fitBounds", () => {
  const corners = toMapLibreImageCoordinates({ west: -99.3, south: 19.2, east: -98.9, north: 19.6 });
  assert.equal(corners.length, 4);
  for (const pt of corners) {
    assert.equal(pt.length, 2);
    assert.equal(typeof pt[0], "number");
    assert.equal(typeof pt[1], "number");
  }
  assert.deepEqual(corners, [
    [-99.3, 19.6],
    [-98.9, 19.6],
    [-98.9, 19.2],
    [-99.3, 19.2],
  ]);

  const sources = new Map<string, Record<string, unknown>>();
  const layers: Array<{ id: string; beforeId?: string; paint?: Record<string, unknown> }> = [];
  const fitCalls: unknown[] = [];
  const setTilesCalls: string[][] = [];
  const labelSetTilesCalls: string[][] = [];
  let updateImageCalls = 0;
  let repaintCalls = 0;

  assert.ok(LIGHT_BASEMAP_TILE.includes("server.arcgisonline.com"));
  assert.ok(DARK_BASEMAP_TILE.includes("server.arcgisonline.com"));
  assert.ok(!LIGHT_BASEMAP_TILE.includes("cartocdn.com"));
  assert.ok(!DARK_BASEMAP_TILE.includes("cartocdn.com"));
  assert.ok(LIGHT_REFERENCE_TILE.includes("World_Light_Gray_Reference"));
  assert.ok(DARK_REFERENCE_TILE.includes("World_Dark_Gray_Reference"));

  sources.set("basemap", {
    setTiles: (tiles: string[]) => setTilesCalls.push(tiles),
  });
  sources.set("basemap-labels", {
    setTiles: (tiles: string[]) => labelSetTilesCalls.push(tiles),
  });

  const mockMap = {
    getSource: (id: string) => sources.get(id) as never,
    addSource: (id: string, spec: Record<string, unknown>) => {
      const src: Record<string, unknown> = {
        ...spec,
        setData: (d: unknown) => {
          src.data = d;
        },
        updateImage: (u: Record<string, unknown>) => {
          updateImageCalls += 1;
          src.lastUpdate = u;
        },
      };
      sources.set(id, src);
      return mockMap;
    },
    removeSource: (id: string) => {
      sources.delete(id);
      return mockMap;
    },
    getLayer: (id: string) => layers.find((l) => l.id === id) as never,
    addLayer: (spec: { id: string; paint?: Record<string, unknown> }, beforeId?: string) => {
      layers.push({ id: spec.id, beforeId, paint: spec.paint });
      return mockMap;
    },
    removeLayer: (id: string) => {
      const idx = layers.findIndex((l) => l.id === id);
      if (idx >= 0) layers.splice(idx, 1);
      return mockMap;
    },
    setPaintProperty: (id: string, prop: string, val: unknown) => {
      const layer = layers.find((l) => l.id === id);
      if (layer) layer.paint = { ...(layer.paint ?? {}), [prop]: val };
      return mockMap;
    },
    fitBounds: (bounds: unknown) => {
      fitCalls.push(bounds);
      return mockMap;
    },
    triggerRepaint: () => {
      repaintCalls += 1;
    },
  };

  const state: InsarPreviewSyncState = {
    lastFittedBoundsKey: null,
    lastBasemapDark: null,
    lastOverlayImage: null,
    lastOverlayCoordsKey: null,
  };

  const imgA = { tag: "imgA" } as unknown as HTMLImageElement;
  const imgB = { tag: "imgB" } as unknown as HTMLImageElement;

  // 1. Initial sync without overlay (simulates map loading before overlay arrives)
  syncInsarPreviewMap(
    mockMap as never,
    {
      footprintFeatures: [],
      overlayDataUrl: null,
      overlayImage: null,
      validOverlayBbox: null,
      overlayOpacity: 0.85,
      referenceLat: 19.4,
      referenceLon: -99.1,
      activePixelLat: null,
      activePixelLon: null,
      pinnedPoints: [{ id: "p1", label: "P1", color: "#e11d48", lat: 19.35, lon: -99.12 }],
      targetBounds: null,
      isDark: false,
    },
    state,
  );
  assert.equal(sources.has("insar-preview-overlay"), false);
  assert.equal(fitCalls.length, 0);
  const markerData = sources.get("insar-preview-markers")?.data as {
    features: Array<{ properties: Record<string, unknown> }>;
  };
  assert.ok(markerData.features.some((f) => f.properties.kind === "insar_pinned" && f.properties.color === "#e11d48"));

  // 1b. Raw overlayDataUrl before HTMLImageElement finishes decoding must NOT mount raw data URL source
  syncInsarPreviewMap(
    mockMap as never,
    {
      footprintFeatures: [],
      overlayDataUrl: "data:image/png;base64,AAAA",
      overlayImage: null,
      validOverlayBbox: { west: -99.3, south: 19.2, east: -98.9, north: 19.6 },
      overlayOpacity: 0.6,
      referenceLat: 19.4,
      referenceLon: -99.1,
      activePixelLat: 19.38,
      activePixelLon: -99.09,
      pinnedPoints: [],
      targetBounds: [-99.3, 19.2, -98.9, 19.6],
      isDark: true,
    },
    state,
  );
  assert.equal(sources.has("insar-preview-overlay"), false);
  assert.equal(setTilesCalls.length, 1);
  assert.equal(setTilesCalls[0][0], DARK_BASEMAP_TILE);
  assert.equal(labelSetTilesCalls.length, 1);
  assert.equal(labelSetTilesCalls[0][0], DARK_REFERENCE_TILE);

  // 2. Decoded overlay image arrives -> added BELOW marker layer with exact 4-corner tuple & NO raw url
  syncInsarPreviewMap(
    mockMap as never,
    {
      footprintFeatures: [],
      overlayDataUrl: "data:image/png;base64,AAAA",
      overlayImage: imgA,
      validOverlayBbox: { west: -99.3, south: 19.2, east: -98.9, north: 19.6 },
      overlayOpacity: 0.6,
      referenceLat: 19.4,
      referenceLon: -99.1,
      activePixelLat: 19.38,
      activePixelLon: -99.09,
      pinnedPoints: [],
      targetBounds: [-99.3, 19.2, -98.9, 19.6],
      isDark: true,
    },
    state,
  );
  const overlaySrc = sources.get("insar-preview-overlay");
  assert.ok(overlaySrc);
  assert.equal(overlaySrc.url, undefined);
  assert.deepEqual(overlaySrc.coordinates, corners);
  assert.equal((overlaySrc.lastUpdate as Record<string, unknown>).image, imgA);
  assert.equal(updateImageCalls, 1);
  assert.equal(repaintCalls, 1);
  const overlayLayer = layers.find((l) => l.id === "insar-preview-overlay-layer");
  assert.equal(overlayLayer?.beforeId, "insar-preview-markers-ref");
  assert.equal(overlayLayer?.paint?.["raster-opacity"], 0.6);
  assert.equal(overlayLayer?.paint?.["raster-fade-duration"], 0);
  assert.equal(fitCalls.length, 1);

  // 2b. Unrelated marker/opacity sync with identical (image, coords) MUST NOT re-call updateImage
  syncInsarPreviewMap(
    mockMap as never,
    {
      footprintFeatures: [],
      overlayDataUrl: "data:image/png;base64,AAAA",
      overlayImage: imgA,
      validOverlayBbox: { west: -99.3, south: 19.2, east: -98.9, north: 19.6 },
      overlayOpacity: 0.5,
      referenceLat: 19.4,
      referenceLon: -99.1,
      activePixelLat: 19.36,
      activePixelLon: -99.05,
      pinnedPoints: [{ id: "p1", label: "P1", color: "#2563eb", lat: 19.35, lon: -99.12 }],
      targetBounds: [-99.3, 19.2, -98.9, 19.6],
      isDark: true,
    },
    state,
  );
  assert.equal(updateImageCalls, 1);
  assert.equal(overlayLayer?.paint?.["raster-opacity"], 0.5);

  // 3. New decoded image triggers updateImage with exact 4-corner tuple
  syncInsarPreviewMap(
    mockMap as never,
    {
      footprintFeatures: [],
      overlayDataUrl: "data:image/png;base64,BBBB",
      overlayImage: imgB,
      validOverlayBbox: { west: -99.3, south: 19.2, east: -98.9, north: 19.6 },
      overlayOpacity: 0.35,
      referenceLat: 19.4,
      referenceLon: -99.1,
      activePixelLat: 19.38,
      activePixelLon: -99.09,
      pinnedPoints: [],
      targetBounds: [-99.3, 19.2, -98.9, 19.6],
      isDark: true,
    },
    state,
  );
  assert.equal(updateImageCalls, 2);
  assert.equal((overlaySrc.lastUpdate as Record<string, unknown>).image, imgB);
  assert.deepEqual((overlaySrc.lastUpdate as Record<string, unknown>).coordinates, corners);
  assert.equal(overlayLayer?.paint?.["raster-opacity"], 0.35);

  // 4. Clearing overlay removes layer and source cleanly
  syncInsarPreviewMap(
    mockMap as never,
    {
      footprintFeatures: [],
      overlayDataUrl: null,
      overlayImage: null,
      validOverlayBbox: null,
      overlayOpacity: 0.35,
      referenceLat: null,
      referenceLon: null,
      activePixelLat: null,
      activePixelLon: null,
      pinnedPoints: [],
      targetBounds: null,
      isDark: true,
    },
    state,
  );
  assert.equal(sources.has("insar-preview-overlay"), false);
  assert.equal(layers.find((l) => l.id === "insar-preview-overlay-layer"), undefined);
});

test("Phase 3 (P1-3): Step 05 rejects degenerate overlay bounds and keeps push-to-map CTA intact", async () => {
  let pushCalls = 0;
  const view = render(
    React.createElement(InsarMintpyResultPanel, {
      workspaceDir: "/tmp/mexico/mintpy",
      overview: {
        preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        map_overlay_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        map_overlay_bounds_latlon: [0, 0, 0, 0],
        reference_lat: 19.4,
        reference_lon: -99.1,
        shape: [100, 100],
        dates: ["20260101", "20260113"],
      },
      pixelData: null,
      correctionsReport: null,
      weatherReport: null,
      queryingPixel: false,
      applyingCorrections: false,
      checkingWeather: false,
      exportingFormat: null,
      deramp: "no",
      troposphere: "pyaps",
      topographicResidual: false,
      tempCohThreshold: "0.7",
      referenceLalo: "auto",
      referenceDate: "",
      fitModel: "linear",
      onChangeDeramp: () => {},
      onChangeTroposphere: () => {},
      onChangeTopographicResidual: () => {},
      onChangeTempCohThreshold: () => {},
      onChangeReferenceLalo: () => {},
      onChangeReferenceDate: () => {},
      onChangeFitModel: () => {},
      onPickPixel: () => {},
      onApplyCorrections: () => {},
      onCheckWeather: () => {},
      onExportFormat: () => {},
      onPushToMap: () => {
        pushCalls += 1;
      },
    }),
  );

  // Degenerate bounds [0,0,0,0] must NOT offer Map Overlay mode
  assert.equal(view.queryByTestId("insar-step05-view-map-btn"), null);
  assert.ok(view.getByTestId("insar-velocity-preview-img"));
  assert.ok(view.getByTestId("insar-push-to-map-btn"));
  fireEvent.click(view.getByTestId("insar-push-to-map-btn"));
  assert.equal(pushCalls, 1);

  // Valid bounds enable Map Overlay toggle
  view.rerender(
    React.createElement(InsarMintpyResultPanel, {
      workspaceDir: "/tmp/mexico/mintpy",
      overview: {
        preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        map_overlay_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
        map_overlay_bounds_latlon: [19.2, -99.3, 19.6, -98.9],
        reference_lat: 19.4,
        reference_lon: -99.1,
        shape: [100, 100],
        dates: ["20260101", "20260113"],
      },
      pixelData: null,
      correctionsReport: null,
      weatherReport: null,
      queryingPixel: false,
      applyingCorrections: false,
      checkingWeather: false,
      exportingFormat: null,
      deramp: "no",
      troposphere: "pyaps",
      topographicResidual: false,
      tempCohThreshold: "0.7",
      referenceLalo: "auto",
      referenceDate: "",
      fitModel: "linear",
      onChangeDeramp: () => {},
      onChangeTroposphere: () => {},
      onChangeTopographicResidual: () => {},
      onChangeTempCohThreshold: () => {},
      onChangeReferenceLalo: () => {},
      onChangeReferenceDate: () => {},
      onChangeFitModel: () => {},
      onPickPixel: () => {},
      onApplyCorrections: () => {},
      onCheckWeather: () => {},
      onExportFormat: () => {},
      onPushToMap: () => {
        pushCalls += 1;
      },
    }),
  );

  await waitFor(() => assert.ok(view.queryByTestId("insar-step05-view-map-btn")));
  // Static mode keeps 1x/2x/4x zoom segmented control
  assert.ok(view.queryByTestId("insar-velocity-zoom-1x"));
  fireEvent.click(view.getByTestId("insar-step05-view-map-btn"));
  await waitFor(() => {
    const preview = view.getByTestId("insar-step05-map-preview");
    assert.ok(preview);
    assert.ok(preview.textContent?.includes("19.4000"));
    // MapLibre mode hides static 1x/2x/4x zoom control completely from the DOM
    assert.equal(view.queryByTestId("insar-velocity-zoom-1x"), null);
  });
});

test("Phase 3 (P1-2): InsarInversionTab ignores stale concurrent pixel queries and does not cache out_of_bounds coords", async () => {
  const { setInsarMintpyTestAdapterForTests } = await import("@/shell/api/insarMintpy");
  const { setIfgManifestTestAdapterForTests } = await import("@/shell/api/ifgManifest");
  const { InsarInversionTab } = await import("./InsarInversionTab");

  const queryCalls: Array<{ row?: number; col?: number; fit_model?: string }> = [];
  const deferred: Array<{ resolve: (v: unknown) => void }> = [];

  setIfgManifestTestAdapterForTests({
    listManifests: async () => ({
      stacks: [
        {
          stack_id: "stack-p12",
          name: "p12_stack",
          source_kind: "hyp3",
          source_deployment: "basic",
          root_dir: "/tmp/p12",
          workspace_dir: "/tmp/p12/ws",
          product_count: 2,
          ready_product_count: 2,
          missing_path_count: 0,
          incomplete_layer_count: 0,
          corrupt_count: 0,
          total_bytes: 1000,
          has_conncomp_all: true,
          has_lv_phi_any: false,
          epoch_dates: ["20260101", "20260113"],
          duplicate_pair_warnings: [],
          job_types: ["INSAR_ISCE_BURST"],
          geometry_status: "aligned",
          geometry_detail: null,
          crs_epsg: 32614,
          common_bounds: null,
          needs_clip_align: false,
          mintpy_ready: true,
          warnings: [],
          products: [],
          created_at: "",
          updated_at: "",
        },
      ],
    }),
    importLocalDir: async () => {
      throw new Error("unused");
    },
    verifyStack: async () => {
      throw new Error("unused");
    },
    removeStack: async () => {
      throw new Error("unused");
    },
    prepareWorkspace: async () => ({
      stack_id: "stack-p12",
      effective_input_dir: "/tmp/p12",
      workspace_dir: "/tmp/p12/ws",
      unpacked_pair_count: 2,
      total_pair_count: 2,
      valid_bperp_count: 2,
      generated_files: [],
      warnings: [],
    }),
    openDir: async () => {},
  } as never);

  setInsarMintpyTestAdapterForTests({
    probe: async () => ({
      ready: true,
      conda_environments: [{ id: "c1", name: "mintpy", env_prefix: "/opt/conda", geo_packages: ["mintpy"] }],
    }),
    runPipeline: async () => ({
      state: "completed",
      workspace_dir: "/tmp/p12/ws",
      stages: [],
      logs_tail: [],
    }),
    queryResult: async () => ({
      ok: true,
      preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      shape: [100, 100],
      dates: ["20260101", "20260113"],
      reference_y: 50,
      reference_x: 50,
      reference_lat: 19.4,
      reference_lon: -99.1,
    }),
    queryPixel: async (req: { row?: number; col?: number; lat?: number; lon?: number; fit_model?: string }) => {
      queryCalls.push({ row: req.row, col: req.col, fit_model: req.fit_model });
      if (queryCalls.length === 1) {
        return {
          ok: true,
          status: "out_of_bounds",
          row: -5,
          col: -9,
          dates: ["20260101", "20260113"],
        };
      }
      return await new Promise((resolve) => {
        deferred.push({ resolve });
      });
    },
    applyCorrections: async () => ({ ok: true, rms_before_mean_mm: 1, rms_after_mean_mm: 1, valid_pixel_count: 100 }),
    checkTransitWeather: async () => ({ ok: true, records: [] }),
    exportResult: async () => ({ ok: true, output_path: "/tmp/p12/ws/exports/out.csv", size_bytes: 10 }),
    cancelRun: async () => true,
  } as never);

  try {
    const view = render(
      React.createElement(InsarInversionTab, {
        active: true,
        pageActive: true,
        jobs: [],
        selectedBatchName: "stack-p12",
        onSelectBatchName: () => {},
        activeSubStep: "04",
        inspectExternalGisOverride: async () => ({
          ready: true,
          conda_environments: [{ id: "c1", name: "mintpy", env_prefix: "/opt/conda", geo_packages: ["mintpy"] }],
        }) as never,
      }),
    );

    await waitFor(() => assert.ok(view.queryByTestId("insar-run-mintpy-pipeline-btn")));
    fireEvent.click(view.getByTestId("insar-run-mintpy-pipeline-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("insar-step04-next-btn")));

    // First query returned out_of_bounds (-5, -9) -> must NOT cache lastPickedCoords
    view.rerender(
      React.createElement(InsarInversionTab, {
        active: true,
        pageActive: true,
        jobs: [],
        selectedBatchName: "stack-p12",
        onSelectBatchName: () => {},
        activeSubStep: "05",
        inspectExternalGisOverride: async () => ({
          ready: true,
          conda_environments: [{ id: "c1", name: "mintpy", env_prefix: "/opt/conda", geo_packages: ["mintpy"] }],
        }) as never,
      }),
    );

    await waitFor(() => assert.ok(view.queryByTestId("insar-pixel-oob-alert")));
    const callsAfterOob = queryCalls.length;
    // Switching fit model after out_of_bounds click must NOT re-query (-5, -9)
    fireEvent.click(view.getByTestId("insar-fit-seasonal-btn"));
    assert.equal(queryCalls.length, callsAfterOob);

    // Concurrent lat/lon queries: newer reply (deferred[1]) wins over stale reply (deferred[0])
    const coordInput = view.getByTestId("insar-coord-jump-input") as HTMLInputElement;
    const coordBtn = view.getByTestId("insar-coord-jump-btn");
    fireEvent.change(coordInput, { target: { value: "19.30, -99.10" } });
    fireEvent.click(coordBtn);
    await waitFor(() => assert.equal(deferred.length, 1));
    fireEvent.change(coordInput, { target: { value: "19.50, -99.05" } });
    fireEvent.click(coordBtn);
    await waitFor(() => assert.equal(deferred.length, 2));

    deferred[1].resolve({
      ok: true,
      status: "ok",
      row: 40,
      col: 42,
      lat: 19.5,
      lon: -99.05,
      dates: ["20260101", "20260113"],
      raw_mm: [0, -10],
      corrected_mm: [0, -12],
      fitted_mm: [0, -11.5],
      velocity_mm_yr: -36.5,
      temporal_coherence: 0.91,
      fit_rms_mm: 0.5,
    });
    await waitFor(() => {
      assert.ok(
        view.getByTestId("insar-ts-drawer-coord").textContent?.includes("19.5000, -99.0500"),
      );
      assert.equal(view.queryByTestId("insar-pixel-timeseries-card"), null);
    });

    // Resolve stale first request -> must be ignored
    deferred[0].resolve({
      ok: true,
      status: "ok",
      row: 10,
      col: 12,
      lat: 19.3,
      lon: -99.1,
      dates: ["20260101", "20260113"],
      raw_mm: [0, 5],
      corrected_mm: [0, 6],
      fitted_mm: [0, 5.5],
      velocity_mm_yr: 18.2,
      temporal_coherence: 0.85,
      fit_rms_mm: 0.4,
    });
    await new Promise((r) => setTimeout(r, 30));
    const drawerCoordText = view.getByTestId("insar-ts-drawer-coord").textContent ?? "";
    assert.ok(drawerCoordText.includes("19.5000, -99.0500"));
    assert.ok(!drawerCoordText.includes("19.3000, -99.1000"));
    assert.equal(view.queryByTestId("insar-pixel-timeseries-card"), null);
  } finally {
    setInsarMintpyTestAdapterForTests(null);
    setIfgManifestTestAdapterForTests(null);
  }
});
