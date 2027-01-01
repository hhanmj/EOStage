import test from "node:test";
import assert from "node:assert/strict";
import {
  WAYBACK_TILE_ORIGIN,
  annotateWaybackReleaseChanges,
  buildWaybackSceneRows,
  formatWaybackSubfolderName,
  isValidWaybackSourceKey,
  isValidWaybackVersionId,
  joinOutputSubdir,
  resolveEffectiveXyzZooms,
  scaleWaybackEstimateForPeriods,
  syncWaybackRowsWithZoomEstimate,
  waybackTileUrlTemplate,
} from "./waybackLogic.ts";
import { estimateXyzTilesForBbox } from "./xyzTileEstimator.ts";

test("waybackClient validates release IDs and emits exact CSP-allowlisted tile template", () => {
  assert.equal(isValidWaybackVersionId("3692"), true);
  assert.equal(isValidWaybackVersionId("25951"), true);
  assert.equal(isValidWaybackVersionId(""), false);
  assert.equal(isValidWaybackVersionId("3692/../etc"), false);
  assert.equal(isValidWaybackVersionId("abc"), false);

  assert.equal(isValidWaybackSourceKey("wayback_3692"), true);
  assert.equal(isValidWaybackSourceKey("WAYBACK_10"), true);
  assert.equal(isValidWaybackSourceKey("esri_wayback"), false);
  assert.equal(isValidWaybackSourceKey("wayback_bad"), false);

  const tpl = waybackTileUrlTemplate("3692");
  assert.equal(
    tpl,
    `${WAYBACK_TILE_ORIGIN}/arcgis/rest/services/world_imagery/mapserver/tile/3692/{z}/{y}/{x}`,
  );
  assert.throws(() => waybackTileUrlTemplate("../bad"), /INVALID_WAYBACK_VERSION_ID/);
});

test("formatWaybackSubfolderName and joinOutputSubdir produce safe Windows and POSIX paths", () => {
  assert.equal(
    formatWaybackSubfolderName("3692", "2026-11-18"),
    "wayback_2026-11-18_id3692",
  );
  assert.equal(
    formatWaybackSubfolderName("10", "../2014/02/20"),
    "wayback_20140220_id10",
  );
  assert.equal(
    joinOutputSubdir("D:\\Data\\Hefei\\", "wayback_2026-11-18_id3692"),
    "D:\\Data\\Hefei\\wayback_2026-11-18_id3692",
  );
  assert.equal(
    joinOutputSubdir("/data/Hefei/", "/wayback_2026-11-18_id3692/"),
    "/data/Hefei/wayback_2026-11-18_id3692",
  );
});

test("scaleWaybackEstimateForPeriods multiplies tile and byte totals cleanly", () => {
  const est = estimateXyzTilesForBbox(
    { west: 117.25, south: 31.84, east: 117.27, north: 31.86 },
    [16],
    { source: "esri_wayback", maxZoomOverride: 19 },
  );
  assert.ok(est);
  assert.equal(est.maxZoom, 19);

  const scaled = scaleWaybackEstimateForPeriods(est, 4);
  assert.equal(scaled.periodCount, 4);
  assert.equal(scaled.totalTiles, est.totalTiles * 4);
  assert.equal(scaled.totalNetworkDownloadBytes, est.totalNetworkDownloadBytes * 4);
  assert.equal(scaled.totalEstimatedOutputBytes, est.totalEstimatedOutputBytes * 4);
});

test("annotateWaybackReleaseChanges highlights releases where local imagery capture changed", () => {
  const annotated = annotateWaybackReleaseChanges([
    {
      release_id: 300,
      release_date: "2026-06-01",
      capture_date: "2025-11-10",
      source_desc: "Maxar Vivid",
      resolution_m: 0.3,
    },
    {
      release_id: 200,
      release_date: "2025-12-01",
      capture_date: "2025-11-10",
      source_desc: "Maxar Vivid",
      resolution_m: 0.3,
    },
    {
      release_id: 100,
      release_date: "2024-03-01",
      capture_date: "2023-08-14",
      source_desc: "Airbus SPOT",
      resolution_m: 0.5,
    },
  ]);
  const byId = new Map(annotated.map((item) => [item.release_id, item]));
  assert.equal(byId.get(100)?.has_local_change, true, "earliest capture marks initial baseline change");
  assert.equal(byId.get(200)?.has_local_change, true, "new capture date 2025-11-10 marks change");
  assert.equal(byId.get(300)?.has_local_change, false, "identical capture metadata is unchanged");
});

test("buildWaybackSceneRows formats primary title starting with full ISO date without Wayback prefix", () => {
  const rows = buildWaybackSceneRows({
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
    workingAoi: null,
    workingGeometry: null,
  });
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.file_name, "2026-12-17 · #12718");
  assert.equal(rows[0]?.file_name?.startsWith("Wayback"), false);
});

test("resolveEffectiveXyzZooms honors draft precedence and clamps to maxZoom", () => {
  assert.deepEqual(
    resolveEffectiveXyzZooms({
      draft: { xyz_zooms: [8, 18] },
      toolZooms: [15],
      toolZoom: 15,
      maxZoom: 15,
    }),
    [8],
  );
  assert.deepEqual(
    resolveEffectiveXyzZooms({
      draft: null,
      toolZooms: [15, 10],
      toolZoom: 15,
      maxZoom: 19,
    }),
    [10, 15],
  );
  assert.deepEqual(
    resolveEffectiveXyzZooms({
      draft: { xyz_zoom: "9" },
      toolZooms: [15],
      toolZoom: 15,
      maxZoom: 19,
    }),
    [9],
  );
});

test("syncWaybackRowsWithZoomEstimate updates Wayback row size and zoom provenance reactively and bails out when unchanged", () => {
  const aoi = { west: 116.2, south: 39.8, east: 116.5, north: 40.0, crs: "EPSG:4326" as const };
  const estZ15 = estimateXyzTilesForBbox(aoi, [15], { source: "esri_wayback", maxZoomOverride: 19 });
  const estZ8 = estimateXyzTilesForBbox(aoi, [8], { source: "esri_wayback", maxZoomOverride: 19 });
  assert.ok(estZ15 && estZ8);
  assert.ok(estZ8.totalEstimatedOutputBytes < estZ15.totalEstimatedOutputBytes);

  const initialRows = buildWaybackSceneRows({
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
    estimatedPerPeriodBytes: estZ15.totalEstimatedOutputBytes,
  }).map((r) => ({
    ...r,
    native_metadata: {
      ...(r.native_metadata as Record<string, unknown>),
      xyz_row_provenance: {
        zoomList: [15],
        modeFlag: "mosaic",
        pyrFlag: "nopyramids",
      },
    },
  }));
  const nonWaybackRow = {
    ...initialRows[0],
    scene_id: "S1A_NON_WAYBACK",
    product_key: "S1A_NON_WAYBACK",
    file_size_remote: 123456,
  };
  const mixed = [...initialRows, nonWaybackRow];

  const updated = syncWaybackRowsWithZoomEstimate(
    mixed,
    estZ8.totalEstimatedOutputBytes,
    [8],
    { modeFlag: "mosaic", pyrFlag: "nopyramids" },
  );
  assert.notEqual(updated, mixed);
  assert.equal(updated[0]?.file_size_remote, Math.round(estZ8.totalEstimatedOutputBytes));
  const prov = (updated[0]?.native_metadata as Record<string, any>)?.xyz_row_provenance;
  assert.deepEqual(prov?.zoomList, [8]);
  // Non-Wayback row untouched
  assert.equal(updated[1]?.file_size_remote, 123456);

  // Bailout when values are already synced
  const noop = syncWaybackRowsWithZoomEstimate(
    updated,
    estZ8.totalEstimatedOutputBytes,
    [8],
    { modeFlag: "mosaic", pyrFlag: "nopyramids" },
  );
  assert.equal(noop, updated);
});
