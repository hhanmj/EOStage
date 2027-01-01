import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useEffect, useRef, useState } from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, render, fireEvent } from "../../test-utils/render-harness";
import { DownloadDestinationConfirmation } from "../DownloadDestinationConfirmation";
import { createDownloadAcquisitionDraft } from "../../lib/downloadDestinationConfirmation";
import { createRouteRevisionController } from "../../lib/routeRevisionGuard";
import {
  aggregateWaybackGroupPeriods,
  buildWaybackSceneRows,
  canStartWaybackRowDownload,
  filterWaybackScenesForPeriods,
  syncWaybackRowsWithZoomEstimate,
  type WaybackVersion,
} from "../../lib/waybackLogic";
import { estimateXyzTilesForBbox } from "../../lib/xyzTileEstimator";

test.afterEach(() => {
  cleanup();
});

function make200Versions(): WaybackVersion[] {
  return Array.from({ length: 200 }, (_v, idx) => {
    const id = String(10000 + idx);
    return {
      release_num: id,
      release_date: `2025-01-${String((idx % 28) + 1).padStart(2, "0")}`,
      label: `World Imagery #${id}`,
      item_url: "",
      metadata_layer_url: "",
      layer_identifier: `WB_${id}`,
      tile_url_template: "",
    };
  });
}

test("selecting 1 release out of 200 filters scenes to count=1 and multi-group selection unions all group periods", () => {
  const aoi = { west: 116.3, south: 39.85, east: 116.45, north: 39.96, crs: "EPSG:4326" as const };
  const estZ8 = estimateXyzTilesForBbox(aoi, [8], { source: "esri_wayback", maxZoomOverride: 19 });
  assert.ok(estZ8);

  const all200Rows = buildWaybackSceneRows({
    versions: make200Versions(),
    scanResult: null,
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: estZ8.totalEstimatedOutputBytes,
  });
  assert.equal(all200Rows.length, 200);

  const selectedRows = filterWaybackScenesForPeriods(all200Rows, [
    { releaseNum: "10042", dateLabel: "2025-01-15", label: "World Imagery #10042" },
  ]);
  assert.equal(selectedRows.length, 1);
  assert.equal(selectedRows[0]?.scene_id, "wayback::10042");

  // Multi-group checked-row confirmation unions and deduplicates periods across every snapshot group
  const multiSnaps = [
    { isWayback: true, waybackPeriods: [{ releaseNum: "10042", dateLabel: "2025-01-15" }] },
    {
      isWayback: true,
      waybackPeriods: [
        { releaseNum: "10042", dateLabel: "2025-01-15" },
        { releaseNum: "10099", dateLabel: "2025-01-16" },
      ],
    },
    { isWayback: false, waybackPeriods: [{ releaseNum: "99999", dateLabel: "2025-01-20" }] },
  ];
  const aggregatedPeriods = aggregateWaybackGroupPeriods(multiSnaps);
  assert.equal(aggregatedPeriods.length, 2);
  const unionRows = filterWaybackScenesForPeriods(all200Rows, aggregatedPeriods);
  assert.deepEqual(
    unionRows.map((r) => r.scene_id).sort(),
    ["wayback::10042", "wayback::10099"],
  );

  const draft = createDownloadAcquisitionDraft({
    sourceBatchId: "geodata-direct-auxiliary.xyz-tiles.v1",
    sourceBatchRevision: 0,
    selectionScope: "exact_item",
    selectedProductIds: ["wayback-10042-z8"],
    frozenResourceId: "auxiliary.xyz-tiles.v1",
    frozenAoiBbox: aoi,
    frozenAoiGeometry: null,
    frozenSelectedScenes: selectedRows,
    acquisition: {
      kind: "generic_sar",
      frozenParameters: {
        dedicated_geodata: true,
        dedicated_action: "xyz_tiles",
        dataset_label: "Online Basemap Tiles (1 期 · Z8)",
        resource_id: "auxiliary.xyz-tiles.v1",
        tile_source_label: "Esri Wayback",
        zoom_label: "Z8",
        export_format: "GEOTIFF",
        estimated_total_bytes: estZ8.totalEstimatedOutputBytes,
      },
    },
    destinationPrefill: "D:\\EOStage_Downloads",
    layout: "direct",
    taskPolicy: "default",
    concurrency: 2,
  });

  const view = render(
    <DownloadDestinationConfirmation
      draft={draft}
      activeResourceId="auxiliary.xyz-tiles.v1"
      aoiBbox={aoi}
      selectedScenes={selectedRows}
      chooseDirectory={async () => null}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );

  const manifestToggle = view.getByTestId("toggle-scene-manifest");
  assert.ok(manifestToggle.textContent?.includes("1"), `expected 1 in manifest toggle, got: ${manifestToggle.textContent}`);
  assert.equal(manifestToggle.textContent?.includes("200"), false);
  fireEvent.click(manifestToggle);
  assert.ok(view.container.textContent?.includes("10042"));
  assert.equal(view.container.textContent?.includes("10043"), false);
});

test("clearing zooms to [] records zoomList=[] with null byte estimate and blocks row download cleanly", () => {
  const aoi = { west: 116.3, south: 39.85, east: 116.45, north: 39.96, crs: "EPSG:4326" as const };
  const estZ15 = estimateXyzTilesForBbox(aoi, [15], { source: "esri_wayback", maxZoomOverride: 19 });
  assert.ok(estZ15);

  const rowsZ15 = buildWaybackSceneRows({
    versions: make200Versions().slice(0, 1),
    scanResult: null,
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: estZ15.totalEstimatedOutputBytes,
  }).map((r) => ({
    ...r,
    native_metadata: {
      ...(r.native_metadata as Record<string, unknown>),
      xyz_row_provenance: {
        zoomList: [15],
        modeFlag: "mosaic",
        pyrFlag: "nopyramids",
        toolOptions: { xyzTileMaxQps: 4, xyzTileExportFormat: "geotiff", xyzTileAllowMissingTiles: false },
      },
    },
  }));

  assert.equal(
    canStartWaybackRowDownload((rowsZ15[0]?.native_metadata as Record<string, any>).xyz_row_provenance),
    true,
  );

  const clearedRows = syncWaybackRowsWithZoomEstimate(rowsZ15, null, [], {
    modeFlag: "mosaic",
    pyrFlag: "nopyramids",
    toolOptions: { xyzTileMaxQps: 4, xyzTileExportFormat: "geotiff", xyzTileAllowMissingTiles: false },
  });
  assert.notEqual(clearedRows, rowsZ15);
  assert.equal(clearedRows[0]?.file_size_remote, null);
  const clearedProv = (clearedRows[0]?.native_metadata as Record<string, any>).xyz_row_provenance;
  assert.deepEqual(clearedProv.zoomList, []);
  assert.equal(canStartWaybackRowDownload(clearedProv), false);
});

test("changing xyzTileMaxQps, xyzTileAllowMissingTiles, or polygon aoiGeometry inside same bbox always refreshes row provenance", () => {
  const aoi = { west: 116.3, south: 39.85, east: 116.45, north: 39.96, crs: "EPSG:4326" as const };
  const estZ8 = estimateXyzTilesForBbox(aoi, [8], { source: "esri_wayback", maxZoomOverride: 19 });
  assert.ok(estZ8);

  const polyA = {
    type: "Polygon",
    coordinates: [[[116.3, 39.85], [116.45, 39.85], [116.45, 39.96], [116.3, 39.96], [116.3, 39.85]]],
  };
  const polyB = {
    type: "Polygon",
    coordinates: [[[116.3, 39.85], [116.45, 39.85], [116.4, 39.96], [116.3, 39.9], [116.3, 39.85]]],
  };

  const initialRows = buildWaybackSceneRows({
    versions: make200Versions().slice(0, 1),
    scanResult: null,
    workingAoi: aoi,
    workingGeometry: polyA,
    estimatedPerPeriodBytes: estZ8.totalEstimatedOutputBytes,
  }).map((r) => ({
    ...r,
    native_metadata: {
      ...(r.native_metadata as Record<string, unknown>),
      xyz_row_provenance: {
        zoomList: [8],
        modeFlag: "mosaic",
        pyrFlag: "nopyramids",
        aoiGeometry: polyA,
        toolOptions: { xyzTileMaxQps: 4, xyzTileExportFormat: "geotiff", xyzTileAllowMissingTiles: false },
      },
    },
  }));

  // 1) max_qps only
  const afterQps = syncWaybackRowsWithZoomEstimate(initialRows, estZ8.totalEstimatedOutputBytes, [8], {
    modeFlag: "mosaic",
    pyrFlag: "nopyramids",
    aoiGeometry: polyA,
    toolOptions: { xyzTileMaxQps: 12, xyzTileExportFormat: "geotiff", xyzTileAllowMissingTiles: false },
  });
  assert.notEqual(afterQps, initialRows);
  assert.equal((afterQps[0]?.native_metadata as Record<string, any>).xyz_row_provenance.toolOptions.xyzTileMaxQps, 12);

  // 2) allowMissingTiles only
  const afterAllowMissing = syncWaybackRowsWithZoomEstimate(afterQps, estZ8.totalEstimatedOutputBytes, [8], {
    modeFlag: "mosaic",
    pyrFlag: "nopyramids",
    aoiGeometry: polyA,
    toolOptions: { xyzTileMaxQps: 12, xyzTileExportFormat: "geotiff", xyzTileAllowMissingTiles: true },
  });
  assert.notEqual(afterAllowMissing, afterQps);
  assert.equal(
    (afterAllowMissing[0]?.native_metadata as Record<string, any>).xyz_row_provenance.toolOptions.xyzTileAllowMissingTiles,
    true,
  );

  // 3) aoiGeometry polygon shape change inside the same bbox
  const afterPoly = syncWaybackRowsWithZoomEstimate(afterAllowMissing, estZ8.totalEstimatedOutputBytes, [8], {
    modeFlag: "mosaic",
    pyrFlag: "nopyramids",
    aoiGeometry: polyB,
    toolOptions: { xyzTileMaxQps: 12, xyzTileExportFormat: "geotiff", xyzTileAllowMissingTiles: true },
  });
  assert.notEqual(afterPoly, afterAllowMissing);
  assert.deepEqual(
    (afterPoly[0]?.native_metadata as Record<string, any>).xyz_row_provenance.aoiGeometry,
    polyB,
  );

  // 4) Bailout when everything matches (even with reordered object keys)
  const unchanged = syncWaybackRowsWithZoomEstimate(afterPoly, estZ8.totalEstimatedOutputBytes, [8], {
    modeFlag: "mosaic",
    pyrFlag: "nopyramids",
    aoiGeometry: polyB,
    toolOptions: { xyzTileAllowMissingTiles: true, xyzTileExportFormat: "geotiff", xyzTileMaxQps: 12 },
  });
  assert.equal(unchanged, afterPoly);
});

test("production createRouteRevisionController blocks late Optical Clip, DEM, optical draft, and all-match callbacks after route change", async () => {
  const controller = createRouteRevisionController<"manual" | "downloads">("manual");
  assert.equal(controller.onRouteChange("manual"), false);

  const startRev = controller.getRouteRevision();
  const opticalSeq = controller.nextOpticalDraftSeq();
  const previewSeq = controller.nextAllMatchPreviewSeq();

  assert.equal(controller.isRouteCurrent(startRev), true);
  assert.equal(controller.isOpticalDraftCurrent(startRev, opticalSeq), true);
  assert.equal(controller.isAllMatchPreviewCurrent(startRev, previewSeq), true);

  let resolveClip!: (v: string) => void;
  let resolveDem!: (v: string) => void;
  let resolveOptical!: (v: string) => void;
  let resolveAllMatch!: (v: string) => void;
  const clipP = new Promise<string>((r) => { resolveClip = r; });
  const demP = new Promise<string>((r) => { resolveDem = r; });
  const opticalP = new Promise<string>((r) => { resolveOptical = r; });
  const allMatchP = new Promise<string>((r) => { resolveAllMatch = r; });

  function Harness() {
    const [route, setRoute] = useState<"manual" | "downloads">("manual");
    const guardRef = useRef(controller);
    const [clipState, setClipState] = useState<string | null>(null);
    const [demState, setDemState] = useState<string | null>(null);
    const [opticalState, setOpticalState] = useState<string | null>(null);
    const [allMatchState, setAllMatchState] = useState<string | null>(null);

    useEffect(() => {
      if (guardRef.current.onRouteChange(route)) {
        setClipState(null);
        setDemState(null);
        setOpticalState(null);
        setAllMatchState(null);
      }
    }, [route]);

    useEffect(() => {
      void clipP.then((v) => {
        if (!guardRef.current.isRouteCurrent(startRev)) return;
        setClipState(v);
      });
      void demP.then((v) => {
        if (!guardRef.current.isRouteCurrent(startRev)) return;
        setDemState(v);
      });
      void opticalP.then((v) => {
        if (!guardRef.current.isOpticalDraftCurrent(startRev, opticalSeq)) return;
        setOpticalState(v);
      });
      void allMatchP.then((v) => {
        if (!guardRef.current.isAllMatchPreviewCurrent(startRev, previewSeq)) return;
        setAllMatchState(v);
      });
    }, []);

    return (
      <div>
        <button type="button" data-testid="go-downloads" onClick={() => setRoute("downloads")}>go</button>
        <div data-testid="route">{route}</div>
        <div data-testid="clip">{clipState ?? "closed"}</div>
        <div data-testid="dem">{demState ?? "closed"}</div>
        <div data-testid="optical">{opticalState ?? "closed"}</div>
        <div data-testid="allmatch">{allMatchState ?? "closed"}</div>
      </div>
    );
  }

  const view = render(<Harness />);
  fireEvent.click(view.getByTestId("go-downloads"));
  await waitFor(() => {
    assert.equal(view.getByTestId("route").textContent, "downloads");
  });

  await act(async () => {
    resolveClip("late-clip");
    resolveDem("late-dem");
    resolveOptical("late-optical");
    resolveAllMatch("late-allmatch");
    await Promise.resolve();
  });

  assert.equal(controller.isRouteCurrent(startRev), false);
  assert.equal(controller.isOpticalDraftCurrent(startRev, opticalSeq), false);
  assert.equal(controller.isAllMatchPreviewCurrent(startRev, previewSeq), false);
  assert.equal(view.getByTestId("clip").textContent, "closed");
  assert.equal(view.getByTestId("dem").textContent, "closed");
  assert.equal(view.getByTestId("optical").textContent, "closed");
  assert.equal(view.getByTestId("allmatch").textContent, "closed");
});
