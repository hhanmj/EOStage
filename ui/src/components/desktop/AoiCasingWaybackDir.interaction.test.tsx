import { createMapLibreRuntime } from "../../test-utils/mapLibreRuntime";
import "../../test-utils/setup-dom";
import React from "react";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { WorkbenchMap } from "../WorkbenchMap";
import { GisLayerManagerPanel } from "../map/GisLayerManagerPanel";
import { AOI_BOUNDARY_SSOT } from "../../lib/spatial/aoiStyle";
import {
  computeUnifiedBaseLayerId,
  computeUnifiedSourceId,
} from "../../lib/spatial/unifiedMapLibreRenderer";
import { unifiedMapLayerStore } from "../../lib/mapLayers/unifiedMapLayerStore";
import { computeXyzTileCoverageBbox } from "../../lib/xyzTileEstimator";
import {
  LAST_DOWNLOAD_DIR_STORAGE_KEY,
  readLastDownloadDir,
  rememberLastDownloadDir,
  resetLastDownloadDirCacheForTests,
} from "../../lib/lastDownloadDir";
import type { Bbox, SceneRow } from "../../lib/bridge";
import { sceneProductKey } from "../../lib/sarProduct";
import { panels as zhPanels } from "../../i18n/locales/zh-CN/panels";
import { panels as enPanels } from "../../i18n/locales/en/panels";
import { panels as jaPanels } from "../../i18n/locales/ja/panels";

const testAoiBbox: Bbox = {
  west: 116.32,
  south: 39.88,
  east: 116.44,
  north: 39.96,
  crs: "EPSG:4326",
};

const testAoiPoly = {
  type: "Polygon",
  coordinates: [
    [
      [116.32, 39.88],
      [116.44, 39.88],
      [116.44, 39.96],
      [116.32, 39.96],
      [116.32, 39.88],
    ],
  ],
};

const testScene: SceneRow = {
  scene_id: "S1A-AOI-CASING-SCENE",
  platform: "Sentinel-1A",
  product_type: "GRD",
  beam_mode: "IW",
  polarization: "VV",
  acquisition_datetime: "2026-06-01T00:00:00Z",
  absolute_orbit: null,
  relative_orbit: 1,
  path: 1,
  frame: 1,
  orbit_direction: "ascending",
  has_url: true,
  footprint_bbox: testAoiBbox,
  footprint_geojson: testAoiPoly,
};

const testSceneKey = sceneProductKey(testScene);
const fakeImageLoader = async (url: string) =>
  ({ src: url, crossOrigin: "" }) as HTMLImageElement;

test.beforeEach(() => {
  unifiedMapLayerStore.resetForTest();
  resetLastDownloadDirCacheForTests();
});

test.afterEach(() => {
  cleanup();
});

test("AOI renders white outer casing directly beneath yellow outline with hollow fill and synchronized opacity/visibility across 2D, 3D, and Agent Split Map", async () => {
  const runWorkspaceCheck = async (workspaceId: "manual" | "agent") => {
    const globe = createMapLibreRuntime(true, testSceneKey);
    const view = render(
      <div style={{ width: 960, height: 600 }}>
        <WorkbenchMap
          mapWorkspaceId={workspaceId}
          bbox={testAoiBbox}
          aoiBbox={testAoiBbox}
          aoiGeometry={testAoiPoly as any}
          aoiName="Casing Test AOI"
          scenes={[testScene]}
          selectedSceneId={testSceneKey}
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
          globeImageLoader={fakeImageLoader}
          globeToggleEnabled
        />
      </div>,
    );

    const aoiBase = computeUnifiedBaseLayerId("aoi:active");
    const aoiFillId = `${aoiBase}-aoi-fill`;
    const aoiCasingId = `${aoiBase}-aoi-casing`;
    const aoiOutlineId = `${aoiBase}-aoi-outline`;
    const assertAoiCasingStack = (label: string, expectedOpacity: number) => {
      const fill = globe.layers.get(aoiFillId);
      const casing = globe.layers.get(aoiCasingId);
      const outline = globe.layers.get(aoiOutlineId);
      assert.ok(fill, `${label}: ${aoiFillId} must exist`);
      assert.ok(casing, `${label}: ${aoiCasingId} must exist`);
      assert.ok(outline, `${label}: ${aoiOutlineId} must exist`);
      assert.equal(fill.paint?.["fill-opacity"], 0, `${label}: AOI fill must stay hollow`);
      assert.equal(casing.paint?.["line-color"], AOI_BOUNDARY_SSOT.casingColor);
      assert.equal(casing.paint?.["line-width"], AOI_BOUNDARY_SSOT.casingWidth);
      const casingOp = globe.state.paints.get(`${aoiCasingId}:line-opacity`) ?? casing.paint?.["line-opacity"];
      assert.ok(Math.abs(Number(casingOp) - AOI_BOUNDARY_SSOT.casingOpacity * expectedOpacity) < 1e-6);
      assert.equal(outline.paint?.["line-color"], AOI_BOUNDARY_SSOT.outlineColor);
      assert.equal(outline.paint?.["line-width"], AOI_BOUNDARY_SSOT.outlineWidth);
      const outlineOp = globe.state.paints.get(`${aoiOutlineId}:line-opacity`) ?? outline.paint?.["line-opacity"];
      assert.ok(Math.abs(Number(outlineOp) - expectedOpacity) < 1e-6);
      const order = globe.state.layerOrder;
      const idx = (id: string) => order.indexOf(id);
      assert.ok(idx(aoiFillId) >= 0 && idx(aoiFillId) < idx(aoiCasingId));
      assert.ok(idx(aoiCasingId) < idx(aoiOutlineId));
      const sceneFpLineId = `${computeUnifiedBaseLayerId("workbench:scene-footprints")}-line`;
      if (idx(sceneFpLineId) >= 0) {
        assert.ok(
          idx(aoiOutlineId) < idx(sceneFpLineId),
          `${label}: hollow AOI outline must sit strictly below scene footprints`,
        );
      }
      const selectedOutlineId = "globe-selected-fill-outline";
      if (idx(selectedOutlineId) >= 0) {
        assert.ok(
          idx(aoiOutlineId) < idx(selectedOutlineId),
          `${label}: hollow AOI outline must sit strictly below selected scene outline`,
        );
      }
    };

    await waitFor(() => {
      assert.ok(globe.layers.has(aoiCasingId));
      assert.ok(globe.layers.has(aoiOutlineId));
    });
    assertAoiCasingStack(`${workspaceId} 2D`, 1);

    // Adjust AOI opacity slider -> BOTH white casing and yellow outline update together.
    await act(async () => {
      unifiedMapLayerStore.setLayerOpacity(workspaceId, "aoi:active", 0.4);
    });
    await waitFor(() => {
      const outlineOp = globe.state.paints.get(`${aoiOutlineId}:line-opacity`);
      assert.ok(Math.abs(Number(outlineOp) - 0.4) < 1e-6);
    });
    assertAoiCasingStack(`${workspaceId} 2D opacity=0.4`, 0.4);

    // Toggle AOI visibility off -> both casing and outline hide (no AOI features / visibility none).
    await act(async () => {
      unifiedMapLayerStore.setLayerVisibility(workspaceId, "aoi:active", false);
    });
    await waitFor(() => {
      assert.ok(!globe.layers.has(aoiCasingId) || globe.state.layouts[`${aoiCasingId}:visibility`] === "none");
      assert.ok(!globe.layers.has(aoiOutlineId) || globe.state.layouts[`${aoiOutlineId}:visibility`] === "none");
    });

    // Restore AOI visibility and switch 2D -> 3D globe -> identical SSOT casing + outline stack.
    await act(async () => {
      unifiedMapLayerStore.setLayerVisibility(workspaceId, "aoi:active", true);
      unifiedMapLayerStore.setLayerOpacity(workspaceId, "aoi:active", 0.8);
    });
    fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
    await waitFor(() =>
      assert.equal(
        view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"),
        "globe",
      ),
    );
    await waitFor(() => {
      const c = globe.layers.get(aoiCasingId);
      assert.ok(c);
      const op = globe.state.paints.get(`${aoiCasingId}:line-opacity`) ?? c.paint?.["line-opacity"];
      assert.ok(Math.abs(Number(op) - AOI_BOUNDARY_SSOT.casingOpacity * 0.8) < 1e-6);
      assert.ok(globe.layers.has(aoiOutlineId));
    });
    assertAoiCasingStack(`${workspaceId} 3D opacity=0.8`, 0.8);

    view.unmount();
  };

  await runWorkspaceCheck("manual");
  await runWorkspaceCheck("agent");
});

test("Wayback/XYZ tile coverage computes coarsest-zoom union Web Mercator envelope, respects maxZoomOverride/clipToAoi, enforces system lifecycle & legend sync, and excludes Set-as-AOI", async () => {
  // 1) Unit verification of computeXyzTileCoverageBbox (coarsest zoom union)
  const multiEnvelope = computeXyzTileCoverageBbox(testAoiBbox, [10, 12, 16]);
  const z10Envelope = computeXyzTileCoverageBbox(testAoiBbox, [10]);
  const z16Envelope = computeXyzTileCoverageBbox(testAoiBbox, [16]);
  assert.ok(multiEnvelope, "valid AOI + zooms must yield tile coverage envelope");
  assert.ok(z10Envelope);
  assert.ok(z16Envelope);
  assert.equal(multiEnvelope.zoom, 10, "must record coarsest zoom (zooms[0]) as outermost zoom");
  assert.deepEqual(
    multiEnvelope.bbox,
    z10Envelope.bbox,
    "Web Mercator union envelope across [10, 12, 16] must match coarsest zoom Z10 envelope",
  );
  // Envelope(z_min) >= Envelope(z_max) >= AOI
  assert.ok(multiEnvelope.bbox.west <= z16Envelope.bbox.west);
  assert.ok(multiEnvelope.bbox.east >= z16Envelope.bbox.east);
  assert.ok(multiEnvelope.bbox.south <= z16Envelope.bbox.south);
  assert.ok(multiEnvelope.bbox.north >= z16Envelope.bbox.north);
  assert.ok(
    multiEnvelope.bbox.west < z16Envelope.bbox.west ||
      multiEnvelope.bbox.east > z16Envelope.bbox.east ||
      multiEnvelope.bbox.south < z16Envelope.bbox.south ||
      multiEnvelope.bbox.north > z16Envelope.bbox.north,
    "coarsest zoom Z10 envelope must strictly expand beyond finer Z16 tile bounds",
  );
  assert.ok(multiEnvelope.bbox.west <= testAoiBbox.west);
  assert.ok(multiEnvelope.bbox.east >= testAoiBbox.east);
  assert.ok(multiEnvelope.bbox.south <= testAoiBbox.south);
  assert.ok(multiEnvelope.bbox.north >= testAoiBbox.north);

  // Wayback probed maxZoomOverride clipping
  assert.equal(
    computeXyzTileCoverageBbox(testAoiBbox, [18], {
      source: "esri_wayback",
      maxZoomOverride: 15,
    }),
    null,
    "zooms above Wayback probed maxZoomOverride must be filtered out",
  );
  const waybackClipped = computeXyzTileCoverageBbox(testAoiBbox, [14, 18], {
    source: "esri_wayback",
    maxZoomOverride: 15,
  });
  assert.ok(waybackClipped);
  assert.equal(waybackClipped.zoom, 14);

  const envelope = multiEnvelope;
  assert.equal(computeXyzTileCoverageBbox(testAoiBbox, []), null);
  assert.equal(
    computeXyzTileCoverageBbox({ west: 120, south: 30, east: 110, north: 31 }, [12]),
    null,
  );
  const polarEnvelope = computeXyzTileCoverageBbox(
    { west: -190, south: -89.9, east: 190, north: 89.9 },
    [2],
  );
  assert.ok(polarEnvelope);
  assert.ok(polarEnvelope.bbox.west >= -180 && polarEnvelope.bbox.east <= 180);
  assert.ok(polarEnvelope.bbox.south >= -85.051129 && polarEnvelope.bbox.north <= 85.051129);

  // 2) Locale labels across zh-CN / en / ja with zero banned terminology
  assert.equal(zhPanels.map.legendXyzTileCoverageExtent, "瓦片覆盖范围");
  assert.equal(enPanels.map.legendXyzTileCoverageExtent, "Tile coverage extent");
  assert.equal(jaPanels.map.legendXyzTileCoverageExtent, "タイル対象範囲");
  for (const label of [
    zhPanels.map.legendXyzTileCoverageExtent,
    enPanels.map.legendXyzTileCoverageExtent,
    jaPanels.map.legendXyzTileCoverageExtent,
  ]) {
    assert.equal(label.includes("脚印"), false);
    assert.equal(label.includes("足迹"), false);
  }

  // 3) Map rendering + system persistence + legend visibility sync + GisLayerManagerPanel guards
  const globe = createMapLibreRuntime(true, testSceneKey);
  const renderMap = (coverageBbox: Bbox | null, declutter = false) => (
    <div style={{ width: 960, height: 600 }}>
      <WorkbenchMap
        mapWorkspaceId="manual"
        bbox={testAoiBbox}
        aoiBbox={testAoiBbox}
        aoiGeometry={testAoiPoly as any}
        aoiName="Wayback AOI"
        xyzTileCoverageBbox={coverageBbox}
        scenes={[]}
        chrome={declutter ? "panel" : "default"}
        declutter={declutter}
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
      <GisLayerManagerPanel
        workspaceId="manual"
        onSetLayerAsAoi={() => {}}
      />
    </div>
  );

  const view = render(renderMap(envelope.bbox));
  const covBase = computeUnifiedBaseLayerId("xyz:tile-coverage-extent");
  await waitFor(() => {
    assert.ok(globe.layers.has(`${covBase}-line`));
    assert.ok(globe.layers.has(`${covBase}-fill`));
  });

  // System persistence & pinned: must NOT be deleted by clearUnpinnedLayers or enable Clear Temporary Layers
  const layerRecord =
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["xyz:tile-coverage-extent"];
  assert.ok(layerRecord, "xyz:tile-coverage-extent must be registered in unifiedMapLayerStore");
  assert.equal(layerRecord.pinned, true);
  assert.equal(layerRecord.removable, false);

  // Clear Temporary Layers button must NOT be rendered/enabled solely because xyz:tile-coverage-extent exists
  assert.equal(
    view.queryByTestId("gis-layer-clear-ephemeral"),
    null,
    "xyz:tile-coverage-extent must NOT enable Clear Temporary Layers",
  );
  // Calling clearUnpinnedLayers directly must NOT remove xyz:tile-coverage-extent
  await act(async () => {
    const cleared = unifiedMapLayerStore.clearUnpinnedLayers("manual");
    assert.equal(cleared.includes("xyz:tile-coverage-extent"), false);
  });
  assert.ok(
    unifiedMapLayerStore.getWorkspaceSnapshot("manual").layersById["xyz:tile-coverage-extent"],
    "clearUnpinnedLayers must preserve xyz:tile-coverage-extent",
  );

  // GisLayerManagerPanel must NOT render "Set as AOI" button on xyz:tile-coverage-extent
  assert.ok(view.getByTestId("gis-layer-row-xyz:tile-coverage-extent"));
  assert.equal(
    view.queryByTestId("gis-layer-set-aoi-xyz:tile-coverage-extent"),
    null,
    "derived system extent layer must NOT expose Set as AOI button",
  );

  const fillLayer = globe.layers.get(`${covBase}-fill`)!;
  const lineLayer = globe.layers.get(`${covBase}-line`)!;
  assert.equal(fillLayer.paint["fill-opacity"], 0, "tile coverage extent interior must be hollow");
  const covLc = lineLayer.paint["line-color"];
  const covBaseColor = Array.isArray(covLc)
    ? (Array.isArray(covLc[covLc.length - 1])
        ? covLc[covLc.length - 1][covLc[covLc.length - 1].length - 1]
        : covLc[covLc.length - 1])
    : covLc;
  assert.equal(covBaseColor, "#22d3ee");
  const covLw = lineLayer.paint["line-width"];
  const covBaseWidth = Array.isArray(covLw) ? Number(covLw[covLw.length - 1]) : Number(covLw);
  assert.equal(covBaseWidth, 2);
  assert.equal(lineLayer.paint["line-dasharray"], undefined);

  const order = globe.state.layerOrder;
  assert.ok(
    order.indexOf(`${computeUnifiedBaseLayerId("aoi:active")}-aoi-outline`) >= 0 &&
      order.indexOf(`${covBase}-line`) >= 0,
    "tile coverage extent must render above white-cased yellow AOI",
  );

  const legendEl = view.getByTestId("legend-xyz-tile-coverage-extent");
  assert.ok(legendEl.textContent?.includes("瓦片覆盖范围"));

  // Hiding xyz:tile-coverage-extent via Eye toggle MUST hide BOTH map overlay AND legend badge
  await act(async () => {
    unifiedMapLayerStore.setLayerVisibility("manual", "xyz:tile-coverage-extent", false);
  });
  await waitFor(() => {
    assert.equal(globe.layers.has(`${covBase}-line`), false);
    assert.equal(view.queryByTestId("legend-xyz-tile-coverage-extent"), null);
  });

  // Also verify declutter legend hides xyz-tile-coverage while layer is hidden, and restores when shown
  view.rerender(renderMap(envelope.bbox, true));
  await waitFor(() => {
    const dockGrid = view.getByTestId("map-dock-legend-grid");
    assert.equal(dockGrid.textContent?.includes("瓦片覆盖范围"), false);
  });
  await act(async () => {
    unifiedMapLayerStore.setLayerVisibility("manual", "xyz:tile-coverage-extent", true);
  });
  await waitFor(() => {
    assert.ok(globe.layers.has(`${covBase}-line`));
    const dockGrid = view.getByTestId("map-dock-legend-grid");
    assert.equal(dockGrid.textContent?.includes("瓦片覆盖范围"), true);
  });

  // Restore default chrome and verify legend reappears
  view.rerender(renderMap(envelope.bbox, false));
  await waitFor(() => {
    assert.ok(view.getByTestId("legend-xyz-tile-coverage-extent"));
  });

  // Switching away from auxiliary.xyz-tiles.v1 or clearing AOI clears the overlay & legend cleanly
  view.rerender(renderMap(null, false));
  await waitFor(() => {
    assert.equal(globe.layers.has(`${covBase}-line`), false);
    assert.equal(globe.layers.has(`${covBase}-casing`), false);
    assert.equal(globe.layers.has(`${covBase}-fill`), false);
    assert.equal(globe.sources.has(computeUnifiedSourceId("xyz:tile-coverage-extent")), false);
  });
  assert.equal(view.queryByTestId("legend-xyz-tile-coverage-extent"), null);
});

test("rememberLastDownloadDir persists synchronously BEFORE async triggers settle and preserves temp-dir rejection & rollback", async () => {
  // 1) Synchronous persistence while desktop backend write is still pending
  let resolveWrite!: (value: string | null) => void;
  const pendingWrite = new Promise<string | null>((resolve) => {
    resolveWrite = resolve;
  });

  const saved = rememberLastDownloadDir("/Users/demo/eo-downloads/wayback", () => pendingWrite);
  assert.equal(saved, "/Users/demo/eo-downloads/wayback");
  assert.equal(
    readLastDownloadDir(),
    "/Users/demo/eo-downloads/wayback",
    "directory must be readable immediately before async promise settles",
  );
  assert.equal(
    window.localStorage.getItem(LAST_DOWNLOAD_DIR_STORAGE_KEY),
    "/Users/demo/eo-downloads/wayback",
  );

  // Temporary directory is ignored and never overwrites the valid saved directory
  const ignoredTmp = rememberLastDownloadDir("/tmp/eostage-scratch");
  assert.equal(ignoredTmp, "");
  assert.equal(readLastDownloadDir(), "/Users/demo/eo-downloads/wayback");

  // Confirm first write succeeds, then verify a subsequent rejecting write rolls back cleanly
  resolveWrite("/Users/demo/eo-downloads/wayback");
  await Promise.resolve();
  await Promise.resolve();

  rememberLastDownloadDir("/Users/demo/eo-downloads/unwritable", () =>
    Promise.reject(new Error("permission denied")),
  );
  assert.equal(readLastDownloadDir(), "/Users/demo/eo-downloads/unwritable");
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(
    readLastDownloadDir(),
    "/Users/demo/eo-downloads/wayback",
    "rejected backend save must roll back to last validated directory",
  );

  // 2) Source-level regression invariants: every download confirmation entry point calls
  //    rememberLastDownloadDir(...) synchronously BEFORE its async trigger / await!
  const thisDir = path.dirname(fileURLToPath(import.meta.url));
  const desktopWorkbenchSrc = fs.readFileSync(
    path.join(thisDir, "DesktopWorkbench.tsx"),
    "utf8",
  );
  const taskSourceBatchSrc = fs.readFileSync(
    path.join(thisDir, "../TaskSourceBatchPanel.tsx"),
    "utf8",
  );
  const desktopAgentSrc = fs.readFileSync(
    path.join(thisDir, "DesktopAgentWorkbench.tsx"),
    "utf8",
  );

  // DesktopWorkbench xyzTileCoverageBbox must sync opticalDrafts & Wayback probed maxZoomOverride
  const covMemoIdx = desktopWorkbenchSrc.indexOf("const xyzTileCoverageBbox = useMemo(");
  assert.ok(covMemoIdx > 0);
  const covMemoEnd = desktopWorkbenchSrc.indexOf("useEffect(() => {", covMemoIdx);
  const covMemoSrc = desktopWorkbenchSrc.slice(covMemoIdx, covMemoEnd);
  assert.ok(
    covMemoSrc.includes('opticalDrafts["auxiliary.xyz-tiles.v1"]'),
    "xyzTileCoverageBbox must read opticalDrafts['auxiliary.xyz-tiles.v1']",
  );
  assert.ok(
    covMemoSrc.includes("maxZoomOverride: isWayback ? opts.xyzWaybackProbedMaxZoom : undefined"),
    "xyzTileCoverageBbox must forward Wayback probed maxZoomOverride",
  );
  assert.ok(
    covMemoSrc.includes("opticalDrafts, toolOptionsNonce"),
    "xyzTileCoverageBbox useMemo must depend on opticalDrafts",
  );

  // DownloadDestinationConfirmation dedicated/ASF branch (XYZ tiles, DEM, Orbit, ASF, open-geodata)
  const dedicatedIdx = desktopWorkbenchSrc.indexOf(
    'if (dedicatedAction === "xyz_tiles") {',
  );
  assert.ok(dedicatedIdx > 0);
  const beforeDedicated = desktopWorkbenchSrc.slice(
    Math.max(0, dedicatedIdx - 520),
    dedicatedIdx,
  );
  assert.ok(
    beforeDedicated.includes("beginOptimisticLastDownloadDir(cleanOut)"),
    "DesktopWorkbench dedicated/ASF confirm must call beginOptimisticLastDownloadDir(cleanOut) BEFORE xyz_tiles/dem/orbit/batch awaits",
  );

  // DownloadDestinationConfirmation deferred standard/optical/SAR branch
  const deferredIdx = desktopWorkbenchSrc.indexOf("void runDeferredConfirm();");
  assert.ok(deferredIdx > 0);
  const beforeDeferred = desktopWorkbenchSrc.slice(
    Math.max(0, deferredIdx - 1200),
    deferredIdx,
  );
  assert.ok(
    beforeDeferred.includes("beginOptimisticLastDownloadDir(confirmed.outputRoot.trim())"),
    "DesktopWorkbench deferred confirm must call beginOptimisticLastDownloadDir BEFORE runDeferredConfirm()",
  );

  // LandsatDownloadConfirmation: anchor strictly BEFORE `const runLandsatPreparation = async () =>`
  const landsatDeferIdx = desktopWorkbenchSrc.indexOf("onDeferToDownloadCenter={(confirmed, execute");
  assert.ok(landsatDeferIdx > 0);
  const landsatRunDeclIdx = desktopWorkbenchSrc.indexOf(
    "const runLandsatPreparation = async () => {",
    landsatDeferIdx,
  );
  assert.ok(landsatRunDeclIdx > landsatDeferIdx);
  const beforeLandsatRunDecl = desktopWorkbenchSrc.slice(landsatDeferIdx, landsatRunDeclIdx);
  assert.ok(
    beforeLandsatRunDecl.includes("beginOptimisticLastDownloadDir(confirmed.outputRoot.trim())"),
    "LandsatDownloadConfirmation must call beginOptimisticLastDownloadDir(confirmed.outputRoot.trim()) strictly BEFORE runLandsatPreparation declaration",
  );
  const landsatEndIdx = desktopWorkbenchSrc.indexOf("void runLandsatPreparation();", landsatRunDeclIdx);
  const landsatBody = desktopWorkbenchSrc.slice(landsatRunDeclIdx, landsatEndIdx);
  assert.ok(
    landsatBody.includes("rollbackLastDownloadDirIfEpoch("),
    "LandsatDownloadConfirmation must roll back optimistic dir on preparation failure",
  );

  // OpticalAoiClipModal
  const opticalClipIdx = desktopWorkbenchSrc.indexOf(
    "res = await startOpticalDerivedClipOrMosaicTask(request);",
  );
  assert.ok(opticalClipIdx > 0);
  const beforeOpticalClip = desktopWorkbenchSrc.slice(
    Math.max(0, opticalClipIdx - 350),
    opticalClipIdx,
  );
  assert.ok(
    beforeOpticalClip.includes("beginOptimisticLastDownloadDir(request.output_root.trim())"),
    "OpticalAoiClipModal must call beginOptimisticLastDownloadDir BEFORE startOpticalDerivedClipOrMosaicTask",
  );
  const afterOpticalClip = desktopWorkbenchSrc.slice(opticalClipIdx, opticalClipIdx + 1200);
  assert.ok(
    afterOpticalClip.includes("rollbackLastDownloadDirIfEpoch("),
    "OpticalAoiClipModal must roll back optimistic dir on failure/missing runtime component",
  );

  // NISAR subset batch confirm
  const nisarConfirmIdx = desktopWorkbenchSrc.indexOf(
    "const confirmed = await confirmNisarSubsetBatchTaskV2(request);",
  );
  assert.ok(nisarConfirmIdx > 0);
  const beforeNisarConfirm = desktopWorkbenchSrc.slice(
    Math.max(0, nisarConfirmIdx - 650),
    nisarConfirmIdx,
  );
  assert.ok(
    beforeNisarConfirm.includes("beginOptimisticLastDownloadDir(request.output_root.trim())"),
    "handleConfirmNisarSubsetBatch must call beginOptimisticLastDownloadDir BEFORE confirmNisarSubsetBatchTaskV2",
  );
  const afterNisarConfirm = desktopWorkbenchSrc.slice(nisarConfirmIdx, nisarConfirmIdx + 2000);
  assert.ok(
    afterNisarConfirm.includes("rollbackLastDownloadDirIfEpoch("),
    "handleConfirmNisarSubsetBatch must roll back optimistic dir on failure",
  );

  // TaskSourceBatchPanel historical successor confirm (including late task-switch failure branch)
  const successorFnIdx = taskSourceBatchSrc.indexOf(
    "async function onConfirmHistoricalSuccessor(",
  );
  assert.ok(successorFnIdx > 0);
  const batchExecIdx = taskSourceBatchSrc.indexOf(
    "await executeFrozenMutation(",
    successorFnIdx,
  );
  assert.ok(batchExecIdx > successorFnIdx);
  const beforeBatchExec = taskSourceBatchSrc.slice(successorFnIdx, batchExecIdx);
  assert.ok(
    beforeBatchExec.includes("beginOptimisticLastDownloadDir(confirmed.outputRoot.trim())"),
    "TaskSourceBatchPanel must call beginOptimisticLastDownloadDir BEFORE executeFrozenMutation",
  );
  const afterBatchExec = taskSourceBatchSrc.slice(batchExecIdx, batchExecIdx + 2400);
  assert.ok(
    afterBatchExec.includes("if (!isDirectOk && optimisticDirToken)"),
    "TaskSourceBatchPanel late task-switch early return must roll back optimistic dir on !isDirectOk",
  );

  // DesktopAgentWorkbench plan approval
  const planApproveIdx = desktopAgentSrc.indexOf(
    "await bridge.agent.planApprove(planId, rawSnapshot, outputDir);",
  );
  assert.ok(planApproveIdx > 0);
  const beforePlanApprove = desktopAgentSrc.slice(
    Math.max(0, planApproveIdx - 600),
    planApproveIdx,
  );
  assert.ok(
    beforePlanApprove.includes("beginOptimisticLastDownloadDir(outputDir.trim())"),
    "DesktopAgentWorkbench handleApprovePlan must call beginOptimisticLastDownloadDir BEFORE bridge.agent.planApprove",
  );
  const afterPlanApprove = desktopAgentSrc.slice(planApproveIdx, planApproveIdx + 1800);
  assert.ok(
    afterPlanApprove.includes("rollbackLastDownloadDirIfEpoch("),
    "DesktopAgentWorkbench handleApprovePlan must roll back optimistic dir when planApprove fails",
  );
});
