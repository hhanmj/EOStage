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
import {
  clearEphemeralLayers,
  getMapLayerStoreSnapshot,
  resetMapLayerStoreForTest,
  setLayerOpacity,
  setLayerVisibility,
} from "../../lib/mapLayerStore";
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
  resetMapLayerStoreForTest();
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

    const assertAoiCasingStack = (label: string, expectedOpacity: number) => {
      const order = globe.state.layerOrder;
      const idx = (id: string) => {
        const pos = order.indexOf(id);
        assert.ok(pos >= 0, `${label}: expected layer ${id}`);
        return pos;
      };
      const fillOpacity =
        globe.state.paints.get("globe-aoi-fill:fill-opacity") ??
        globe.layers.get("globe-aoi-fill")?.paint?.["fill-opacity"];
      assert.equal(fillOpacity, 0, `${label}: AOI interior must remain strictly hollow`);

      const casingLayer = globe.layers.get("globe-aoi-fill-casing");
      const outlineLayer = globe.layers.get("globe-aoi-fill-outline");
      assert.ok(casingLayer, `${label}: globe-aoi-fill-casing must exist`);
      assert.ok(outlineLayer, `${label}: globe-aoi-fill-outline must exist`);

      assert.equal(casingLayer.paint["line-color"], "#ffffff");
      assert.equal(casingLayer.paint["line-width"], 5);
      assert.equal(casingLayer.layout["line-join"], "round");
      assert.equal(casingLayer.layout["line-cap"], "round");

      assert.equal(outlineLayer.paint["line-color"], "#facc15");
      assert.equal(outlineLayer.paint["line-width"], 2.5);
      assert.equal(outlineLayer.layout["line-join"], "round");
      assert.equal(outlineLayer.layout["line-cap"], "round");

      const casingOpacity =
        globe.state.paints.get("globe-aoi-fill-casing:line-opacity") ??
        casingLayer.paint["line-opacity"];
      const outlineOpacity =
        globe.state.paints.get("globe-aoi-fill-outline:line-opacity") ??
        outlineLayer.paint["line-opacity"];
      assert.ok(
        Math.abs(Number(casingOpacity) - 0.85 * expectedOpacity) < 1e-6,
        `${label}: casing opacity ${casingOpacity} must scale with ${expectedOpacity}`,
      );
      assert.ok(
        Math.abs(Number(outlineOpacity) - expectedOpacity) < 1e-6,
        `${label}: outline opacity ${outlineOpacity} must match ${expectedOpacity}`,
      );

      // White casing sits directly underneath yellow outline, both strictly below search footprints.
      assert.ok(idx("globe-aoi-fill") < idx("globe-aoi-fill-casing"));
      assert.ok(idx("globe-aoi-fill-casing") < idx("globe-aoi-fill-outline"));
      assert.ok(idx("globe-aoi-fill-outline") < idx("globe-hovered-halo"));
      assert.ok(idx("globe-hovered-halo") < idx("globe-scene-fill-outline"));
      assert.ok(idx("globe-scene-fill-outline") < idx("globe-selected-fill-outline"));
    };

    await waitFor(() => {
      assert.ok(globe.layers.has("globe-aoi-fill-casing"));
      assert.ok(globe.layers.has("globe-aoi-fill-outline"));
      assert.ok(globe.layers.has("globe-selected-fill-outline"));
    });
    assertAoiCasingStack(`${workspaceId} 2D`, 1);

    // Adjust AOI opacity slider -> BOTH white casing and yellow outline update together.
    await act(async () => {
      setLayerOpacity(workspaceId, "aoi:active", 0.4);
    });
    await waitFor(() => {
      const outlineOp = globe.state.paints.get("globe-aoi-fill-outline:line-opacity");
      assert.ok(Math.abs(Number(outlineOp) - 0.4) < 1e-6);
    });
    assertAoiCasingStack(`${workspaceId} 2D opacity=0.4`, 0.4);

    // Toggle AOI visibility off -> both casing and outline hide (no AOI features / visibility none).
    await act(async () => {
      setLayerVisibility(workspaceId, "aoi:active", false);
    });
    await waitFor(() => {
      assert.equal(globe.state.layouts["globe-aoi-fill-casing:visibility"], "none");
      assert.equal(globe.state.layouts["globe-aoi-fill-outline:visibility"], "none");
    });

    // Restore AOI visibility and switch 2D -> 3D globe -> identical SSOT casing + outline stack.
    await act(async () => {
      setLayerVisibility(workspaceId, "aoi:active", true);
      setLayerOpacity(workspaceId, "aoi:active", 0.8);
    });
    fireEvent.click(view.getByTestId("btn-toggle-map-mode"));
    await waitFor(() =>
      assert.equal(
        view.getByTestId("workbench-globe-map").getAttribute("data-map-projection"),
        "globe",
      ),
    );
    await waitFor(() => {
      assert.equal(globe.state.layouts["globe-aoi-fill-casing:visibility"], "visible");
      assert.equal(globe.state.layouts["globe-aoi-fill-outline:visibility"], "visible");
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
  await waitFor(() => {
    assert.ok(globe.layers.has("globe-extra-xyz-tile-coverage-extent-line"));
    assert.ok(globe.layers.has("globe-extra-xyz-tile-coverage-extent-casing"));
    assert.ok(globe.layers.has("globe-extra-xyz-tile-coverage-extent-fill"));
  });

  // System persistence & pinned: must NOT be deleted by clearEphemeralLayers or enable Clear Temporary Layers
  const layerRecord = getMapLayerStoreSnapshot().workspaces.manual?.layersById["xyz:tile-coverage-extent"];
  assert.ok(layerRecord, "xyz:tile-coverage-extent must be registered in mapLayerStore");
  assert.equal(layerRecord.persistence, "system");
  assert.equal(layerRecord.pinned, true);
  assert.equal(layerRecord.removable, false);

  // Clear Temporary Layers button must NOT be rendered/enabled solely because xyz:tile-coverage-extent exists
  assert.equal(
    view.queryByTestId("gis-layer-clear-ephemeral"),
    null,
    "xyz:tile-coverage-extent must NOT enable Clear Temporary Layers",
  );
  // Calling clearEphemeralLayers directly must NOT remove xyz:tile-coverage-extent
  await act(async () => {
    const cleared = clearEphemeralLayers("manual");
    assert.equal(cleared.includes("xyz:tile-coverage-extent"), false);
  });
  assert.ok(
    getMapLayerStoreSnapshot().workspaces.manual?.layersById["xyz:tile-coverage-extent"],
    "clearEphemeralLayers must preserve xyz:tile-coverage-extent",
  );

  // GisLayerManagerPanel must NOT render "Set as AOI" button on xyz:tile-coverage-extent
  assert.ok(view.getByTestId("gis-layer-row-xyz:tile-coverage-extent"));
  assert.equal(
    view.queryByTestId("gis-layer-set-aoi-xyz:tile-coverage-extent"),
    null,
    "derived system extent layer must NOT expose Set as AOI button",
  );

  const fillLayer = globe.layers.get("globe-extra-xyz-tile-coverage-extent-fill");
  const casingLayer = globe.layers.get("globe-extra-xyz-tile-coverage-extent-casing");
  const lineLayer = globe.layers.get("globe-extra-xyz-tile-coverage-extent-line");
  assert.equal(fillLayer.paint["fill-opacity"], 0, "tile coverage extent interior must be hollow");
  assert.equal(casingLayer.paint["line-color"], "#0f172a");
  assert.equal(casingLayer.paint["line-width"], 3.5);
  assert.equal(lineLayer.paint["line-color"], "#38bdf8");
  assert.equal(lineLayer.paint["line-width"], 2);
  assert.deepEqual(lineLayer.paint["line-dasharray"], [4, 3]);

  const order = globe.state.layerOrder;
  assert.ok(
    order.indexOf("globe-aoi-fill-outline") <
      order.indexOf("globe-extra-xyz-tile-coverage-extent-casing"),
    "tile coverage extent must render above white-cased yellow AOI",
  );
  assert.ok(
    order.indexOf("globe-extra-xyz-tile-coverage-extent-casing") <
      order.indexOf("globe-extra-xyz-tile-coverage-extent-line"),
  );

  const legendEl = view.getByTestId("legend-xyz-tile-coverage-extent");
  assert.ok(legendEl.textContent?.includes("瓦片覆盖范围"));

  // Hiding xyz:tile-coverage-extent via Eye toggle MUST hide BOTH map overlay AND legend badge
  await act(async () => {
    setLayerVisibility("manual", "xyz:tile-coverage-extent", false);
  });
  await waitFor(() => {
    assert.equal(globe.layers.has("globe-extra-xyz-tile-coverage-extent-line"), false);
    assert.equal(view.queryByTestId("legend-xyz-tile-coverage-extent"), null);
  });

  // Also verify declutter legend hides xyz-tile-coverage while layer is hidden, and restores when shown
  view.rerender(renderMap(envelope.bbox, true));
  await waitFor(() => {
    const dockGrid = view.getByTestId("map-dock-legend-grid");
    assert.equal(dockGrid.textContent?.includes("瓦片覆盖范围"), false);
  });
  await act(async () => {
    setLayerVisibility("manual", "xyz:tile-coverage-extent", true);
  });
  await waitFor(() => {
    assert.ok(globe.layers.has("globe-extra-xyz-tile-coverage-extent-line"));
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
    assert.equal(globe.layers.has("globe-extra-xyz-tile-coverage-extent-line"), false);
    assert.equal(globe.layers.has("globe-extra-xyz-tile-coverage-extent-casing"), false);
    assert.equal(globe.layers.has("globe-extra-xyz-tile-coverage-extent-fill"), false);
    assert.equal(globe.sources.has("globe-extra-xyz-tile-coverage-extent"), false);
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
