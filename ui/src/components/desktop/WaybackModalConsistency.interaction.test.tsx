import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useEffect, useRef, useState } from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, render, fireEvent } from "../../test-utils/render-harness";
import { DownloadDestinationConfirmation } from "../DownloadDestinationConfirmation";
import { createDownloadAcquisitionDraft } from "../../lib/downloadDestinationConfirmation";
import {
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

test("selecting 1 release out of 200 filters scenes to count=1 and renders only that release in the confirm modal", () => {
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
        toolOptions: { xyzTileMaxQps: 4, xyzTileExportFormat: "geotiff" },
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
    toolOptions: { xyzTileMaxQps: 4, xyzTileExportFormat: "geotiff" },
  });
  assert.notEqual(clearedRows, rowsZ15);
  assert.equal(clearedRows[0]?.file_size_remote, null);
  const clearedProv = (clearedRows[0]?.native_metadata as Record<string, any>).xyz_row_provenance;
  assert.deepEqual(clearedProv.zoomList, []);
  assert.equal(canStartWaybackRowDownload(clearedProv), false);
});

test("changing only xyzTileMaxQps updates frozen row toolOptions even when byte estimate and zoom stay identical", () => {
  const aoi = { west: 116.3, south: 39.85, east: 116.45, north: 39.96, crs: "EPSG:4326" as const };
  const estZ8 = estimateXyzTilesForBbox(aoi, [8], { source: "esri_wayback", maxZoomOverride: 19 });
  assert.ok(estZ8);

  const initialRows = buildWaybackSceneRows({
    versions: make200Versions().slice(0, 1),
    scanResult: null,
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: estZ8.totalEstimatedOutputBytes,
  }).map((r) => ({
    ...r,
    native_metadata: {
      ...(r.native_metadata as Record<string, unknown>),
      xyz_row_provenance: {
        zoomList: [8],
        modeFlag: "mosaic",
        pyrFlag: "nopyramids",
        toolOptions: { xyzTileMaxQps: 4, xyzTileExportFormat: "geotiff" },
      },
    },
  }));

  const updated = syncWaybackRowsWithZoomEstimate(
    initialRows,
    estZ8.totalEstimatedOutputBytes,
    [8],
    {
      modeFlag: "mosaic",
      pyrFlag: "nopyramids",
      toolOptions: { xyzTileMaxQps: 12, xyzTileExportFormat: "geotiff" },
    },
  );
  assert.notEqual(updated, initialRows);
  assert.equal(updated[0]?.file_size_remote, Math.round(estZ8.totalEstimatedOutputBytes));
  const updatedOpts = (updated[0]?.native_metadata as Record<string, any>).xyz_row_provenance.toolOptions;
  assert.equal(updatedOpts.xyzTileMaxQps, 12);

  // Bailout when toolOptions signature is identical
  const unchanged = syncWaybackRowsWithZoomEstimate(
    updated,
    estZ8.totalEstimatedOutputBytes,
    [8],
    {
      modeFlag: "mosaic",
      pyrFlag: "nopyramids",
      toolOptions: { xyzTileExportFormat: "geotiff", xyzTileMaxQps: 12 },
    },
  );
  assert.equal(unchanged, updated);
});

test("route transition invalidates in-flight async download drafts and clears clip sessions so modal never reopens after navigation", async () => {
  let resolvePendingDraft!: (value: string) => void;
  const pendingDraftPromise = new Promise<string>((resolve) => {
    resolvePendingDraft = resolve;
  });

  function Harness() {
    const [route, setRoute] = useState<"manual" | "downloads">("manual");
    const [draftOpen, setDraftOpen] = useState<string | null>(null);
    const [clipOpen, setClipOpen] = useState(true);
    const routeRevRef = useRef(0);
    const draftSeqRef = useRef(0);
    const prevRouteRef = useRef(route);

    useEffect(() => {
      if (prevRouteRef.current !== route) {
        prevRouteRef.current = route;
        routeRevRef.current += 1;
        draftSeqRef.current += 1;
        setDraftOpen(null);
        setClipOpen(false);
      }
    }, [route]);

    const startAsyncDraft = () => {
      const reqRev = routeRevRef.current;
      const reqSeq = ++draftSeqRef.current;
      void pendingDraftPromise.then((label) => {
        if (routeRevRef.current !== reqRev || draftSeqRef.current !== reqSeq) return;
        setDraftOpen(label);
      });
    };

    return (
      <div>
        <button type="button" data-testid="start-draft" onClick={startAsyncDraft}>start</button>
        <button type="button" data-testid="go-downloads" onClick={() => setRoute("downloads")}>go</button>
        <div data-testid="route">{route}</div>
        <div data-testid="draft-state">{draftOpen ?? "closed"}</div>
        <div data-testid="clip-state">{clipOpen ? "open" : "closed"}</div>
      </div>
    );
  }

  const view = render(<Harness />);
  assert.equal(view.getByTestId("clip-state").textContent, "open");
  fireEvent.click(view.getByTestId("start-draft"));
  fireEvent.click(view.getByTestId("go-downloads"));

  await waitFor(() => {
    assert.equal(view.getByTestId("route").textContent, "downloads");
    assert.equal(view.getByTestId("clip-state").textContent, "closed");
  });

  await act(async () => {
    resolvePendingDraft("stale-draft");
    await Promise.resolve();
  });

  assert.equal(view.getByTestId("draft-state").textContent, "closed");
});
