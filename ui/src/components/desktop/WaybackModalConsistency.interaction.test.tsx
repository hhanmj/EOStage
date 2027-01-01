import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import React from "react";
import { cleanup, render, fireEvent } from "../../test-utils/render-harness";
import { DownloadDestinationConfirmation } from "../DownloadDestinationConfirmation";
import { createDownloadAcquisitionDraft } from "../../lib/downloadDestinationConfirmation";
import { buildWaybackSceneRows, syncWaybackRowsWithZoomEstimate } from "../../lib/waybackLogic";
import { estimateXyzTilesForBbox } from "../../lib/xyzTileEstimator";

test.afterEach(() => {
  cleanup();
});

test("Wayback confirm modal displays selected count (1) instead of total search count (200)", () => {
  const aoi = { west: 116.3, south: 39.85, east: 116.45, north: 39.96, crs: "EPSG:4326" as const };
  const estZ8 = estimateXyzTilesForBbox(aoi, [8], { source: "esri_wayback", maxZoomOverride: 19 });
  assert.ok(estZ8);

  const selectedScene = buildWaybackSceneRows({
    versions: [
      {
        release_num: "12718",
        release_date: "2026-12-17",
        label: "World Imagery (Wayback 2026-12-17)",
        item_url: "",
        metadata_layer_url: "",
        layer_identifier: "WB_2026_R12",
        tile_url_template: "",
      },
    ],
    scanResult: null,
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: estZ8.totalEstimatedOutputBytes,
  });
  assert.equal(selectedScene.length, 1);

  const draft = createDownloadAcquisitionDraft({
    sourceBatchId: "geodata-direct-auxiliary.xyz-tiles.v1",
    sourceBatchRevision: 0,
    selectionScope: "exact_item",
    selectedProductIds: ["wayback-12718-z8"],
    frozenResourceId: "auxiliary.xyz-tiles.v1",
    frozenAoiBbox: aoi,
    frozenAoiGeometry: null,
    frozenSelectedScenes: selectedScene,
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
      selectedScenes={selectedScene}
      chooseDirectory={async () => null}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );

  const manifestToggle = view.getByTestId("toggle-scene-manifest");
  assert.ok(manifestToggle.textContent?.includes("1"), `expected count 1 in manifest toggle, got: ${manifestToggle.textContent}`);
  assert.equal(manifestToggle.textContent?.includes("200"), false);
  fireEvent.click(manifestToggle);
  assert.ok(view.container.textContent?.includes("2026-12-17"));
});

test("DesktopWorkbench enforces Wayback confirm count filtering, route-change modal dismissal, and zoom-reactive row size sync", () => {
  const thisDir = path.dirname(fileURLToPath(import.meta.url));
  const src = fs.readFileSync(path.join(thisDir, "DesktopWorkbench.tsx"), "utf8");

  // 1) Confirm draft must filter scenesRef.current to selected waybackPeriods rather than dumping all 200 rows
  const xyzConfirmStart = src.indexOf('sourceBatchId: "geodata-direct-auxiliary.xyz-tiles.v1"');
  assert.ok(xyzConfirmStart > 0);
  const xyzConfirmSlice = src.slice(xyzConfirmStart, xyzConfirmStart + 1200);
  assert.ok(
    xyzConfirmSlice.includes('waybackPeriods.map((p) => `wayback::${p.releaseNum}`)'),
    "Wayback confirm draft must filter frozenSelectedScenes to the selected waybackPeriods",
  );
  assert.equal(
    xyzConfirmSlice.includes(": [...scenesRef.current]"),
    false,
    "Wayback confirm draft must never dump all scenesRef.current rows",
  );

  // 2) Route change must dismiss downloadConfirmationDraft & landsatDownloadRequest
  assert.ok(
    src.includes("if (prevRouteForModalRef.current !== route)"),
    "DesktopWorkbench must detect route transitions to close confirm modal",
  );
  const routeCleanupIdx = src.indexOf("if (prevRouteForModalRef.current !== route)");
  const routeCleanupSlice = src.slice(routeCleanupIdx, routeCleanupIdx + 240);
  assert.ok(routeCleanupSlice.includes("setDownloadConfirmationDraft(null)"));
  assert.ok(routeCleanupSlice.includes("setLandsatDownloadRequest(null)"));

  // 3) Zoom-reactive Wayback row size sync effect must call syncWaybackRowsWithZoomEstimate on opticalDrafts/toolOptionsNonce changes
  assert.ok(
    src.includes("syncWaybackRowsWithZoomEstimate(prev, estPerPeriodBytes, zoomList, extra)"),
    "DesktopWorkbench must keep Wayback row sizes synced when zoom changes",
  );
  const syncIdx = src.indexOf("syncWaybackRowsWithZoomEstimate(prev, estPerPeriodBytes, zoomList, extra)");
  const syncAfter = src.slice(syncIdx, syncIdx + 600);
  assert.ok(
    syncAfter.includes("[activeResourceId, workingAoi, workingGeometry, opticalDrafts, toolOptionsNonce]"),
    "Wayback row sync effect must depend on opticalDrafts and toolOptionsNonce",
  );

  // Behavioral sanity check: Z15 -> Z8 decreases row size reactively
  const aoi = { west: 116.3, south: 39.85, east: 116.45, north: 39.96, crs: "EPSG:4326" as const };
  const estZ15 = estimateXyzTilesForBbox(aoi, [15], { source: "esri_wayback", maxZoomOverride: 19 });
  const estZ8 = estimateXyzTilesForBbox(aoi, [8], { source: "esri_wayback", maxZoomOverride: 19 });
  assert.ok(estZ15 && estZ8);
  const rowsZ15 = buildWaybackSceneRows({
    versions: [
      {
        release_num: "100",
        release_date: "2026-01-01",
        label: "WB 2026-01-01",
        item_url: "",
        metadata_layer_url: "",
        layer_identifier: "WB",
        tile_url_template: "",
      },
    ],
    scanResult: null,
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: estZ15.totalEstimatedOutputBytes,
  });
  const rowsZ8 = syncWaybackRowsWithZoomEstimate(rowsZ15, estZ8.totalEstimatedOutputBytes, [8]);
  assert.equal(rowsZ8[0]?.file_size_remote, Math.round(estZ8.totalEstimatedOutputBytes));
  assert.ok((rowsZ8[0]?.file_size_remote ?? 0) < (rowsZ15[0]?.file_size_remote ?? 0));
});
