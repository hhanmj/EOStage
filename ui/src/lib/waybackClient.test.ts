import test from "node:test";
import assert from "node:assert/strict";
import {
  WAYBACK_TILE_ORIGIN,
  annotateWaybackReleaseChanges,
  buildWaybackSceneRows,
  filterWaybackFrozenScenes,
  formatWaybackSubfolderName,
  isValidWaybackSourceKey,
  isValidWaybackVersionId,
  joinOutputSubdir,
  mergeWaybackPeriodsUnion,
  resolveExplicitXyzZoomList,
  scaleWaybackEstimateForPeriods,
  summarizeWaybackMultiGroupConfirmation,
  syncWaybackSceneRowsOptions,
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

test("resolveExplicitXyzZoomList preserves explicit empty array while falling back when unset", () => {
  assert.deepEqual(resolveExplicitXyzZoomList([], 15, 19), []);
  assert.deepEqual(resolveExplicitXyzZoomList([18, 12, 12, 22, 0], 15, 19), [12, 18]);
  assert.deepEqual(resolveExplicitXyzZoomList(undefined, 14, 19), [14]);
  assert.deepEqual(resolveExplicitXyzZoomList(null, 20, 18), [18]);
  assert.deepEqual(resolveExplicitXyzZoomList(undefined, null, 19), []);
});

test("filterWaybackFrozenScenes narrows 200 catalog releases to selected Wayback period(s)", () => {
  const catalog = buildWaybackSceneRows({
    versions: Array.from({ length: 200 }, (_, i) => ({
      release_num: String(1000 + i),
      release_date: "2026-01-01",
      label: `Wayback #${1000 + i}`,
      item_url: "",
      metadata_layer_url: "",
      layer_identifier: `WB_${i}`,
      tile_url_template: "",
    })),
    scanResult: null,
    workingAoi: null,
    workingGeometry: null,
  });
  assert.equal(catalog.length, 200);

  const single = filterWaybackFrozenScenes(
    catalog,
    [{ releaseNum: "1042", dateLabel: "2026-01-01" }],
    false,
  );
  assert.equal(single.length, 1);
  assert.equal(single[0]?.scene_id, "wayback::1042");

  const multi = filterWaybackFrozenScenes(
    catalog,
    [
      { releaseNum: "1001", dateLabel: "2026-01-01" },
      { releaseNum: "1199", dateLabel: "2026-01-01" },
    ],
    false,
  );
  assert.deepEqual(
    multi.map((s) => s.scene_id),
    ["wayback::1001", "wayback::1199"],
  );

  // Explicit empty match when caller didn't supply frozenSelectedScenes returns [] (never all 200)
  const none = filterWaybackFrozenScenes(
    catalog,
    [{ releaseNum: "999999", dateLabel: "2026-01-01" }],
    false,
  );
  assert.equal(none.length, 0);
});

test("syncWaybackSceneRowsOptions updates size, max_qps, and preserves empty zoomList", () => {
  const aoi = { west: 117.25, south: 31.84, east: 117.27, north: 31.86, crs: "EPSG:4326" };
  const baseRows = buildWaybackSceneRows({
    versions: [
      {
        release_num: "12718",
        release_date: "2026-12-17",
        label: "Wayback 2026-12-17",
        item_url: "",
        metadata_layer_url: "",
        layer_identifier: "WB_12718",
        tile_url_template: "",
      },
    ],
    scanResult: null,
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: 1024,
  });

  const baseToolOpts = {
    xyzTileSource: "esri_wayback",
    xyzTileCustomUrl: "",
    xyzTileCoordSys: "auto",
    xyzTileZoom: 15,
    xyzTileZooms: [15],
    xyzTileStitchMosaic: true,
    xyzTileExportFormat: "gtiff",
    xyzTileCompression: "DEFLATE",
    xyzTileBuildPyramids: true,
    xyzTileClipToAoi: false,
    xyzTileMaxQps: 0,
    xyzTileResume: true,
    xyzTileOutputCrs: "EPSG:3857",
    xyzTileOverlaySource: "none",
    xyzTileGridSplitMaxPx: null,
    xyzWaybackProbedMaxZoom: 19,
  };

  const extractPeriod = (sc: (typeof baseRows)[number]) => ({
    releaseNum: sc.scene_id.slice("wayback::".length),
    dateLabel: "2026-12-17",
  });

  const first = syncWaybackSceneRowsOptions(baseRows, {
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: 4096,
    zoomList: [15],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: baseToolOpts,
    extractPeriod,
  });
  assert.equal(first.changed, true);
  assert.equal(first.rows[0]?.file_size_remote, 4096);

  // Calling again with identical inputs reports changed=false (no React render loop)
  const noop = syncWaybackSceneRowsOptions(first.rows, {
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: 4096,
    zoomList: [15],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: { ...baseToolOpts },
    extractPeriod,
  });
  assert.equal(noop.changed, false);

  // Updating max_qps updates xyz_row_provenance.toolOptions
  const qpsChanged = syncWaybackSceneRowsOptions(first.rows, {
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: 4096,
    zoomList: [15],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: { ...baseToolOpts, xyzTileMaxQps: 10 },
    extractPeriod,
  });
  assert.equal(qpsChanged.changed, true);
  const qpsProv = (qpsChanged.rows[0]?.native_metadata as Record<string, any>).xyz_row_provenance;
  assert.equal(qpsProv.toolOptions.xyzTileMaxQps, 10);

  // Explicitly empty zoomList clears file_size_remote to null and preserves zoomList: []
  const emptied = syncWaybackSceneRowsOptions(qpsChanged.rows, {
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: 4096,
    zoomList: [],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: { ...baseToolOpts, xyzTileMaxQps: 10, xyzTileZooms: [] },
    extractPeriod,
  });
  assert.equal(emptied.changed, true);
  assert.equal(emptied.rows[0]?.file_size_remote, null);
  const emptyProv = (emptied.rows[0]?.native_metadata as Record<string, any>).xyz_row_provenance;
  assert.deepEqual(emptyProv.zoomList, []);

  // Toggling xyzTileAllowMissingTiles must trigger sync even with identical bbox & size
  const allowMissingChanged = syncWaybackSceneRowsOptions(first.rows, {
    workingAoi: aoi,
    workingGeometry: null,
    estimatedPerPeriodBytes: 4096,
    zoomList: [15],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: { ...baseToolOpts, xyzTileAllowMissingTiles: true },
    extractPeriod,
  });
  assert.equal(allowMissingChanged.changed, true);
  const allowMissingProv = (allowMissingChanged.rows[0]?.native_metadata as Record<string, any>).xyz_row_provenance;
  assert.equal(allowMissingProv.toolOptions.xyzTileAllowMissingTiles, true);

  // Changing aoiGeometry polygon shape within the EXACT same bbox must trigger sync
  const triangleA = {
    type: "Polygon",
    coordinates: [[[117.25, 31.84], [117.27, 31.84], [117.25, 31.86], [117.25, 31.84]]],
  };
  const triangleB = {
    type: "Polygon",
    coordinates: [[[117.25, 31.84], [117.27, 31.84], [117.27, 31.86], [117.25, 31.84]]],
  };
  const withGeomA = syncWaybackSceneRowsOptions(allowMissingChanged.rows, {
    workingAoi: aoi,
    workingGeometry: triangleA,
    estimatedPerPeriodBytes: 4096,
    zoomList: [15],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: { ...baseToolOpts, xyzTileAllowMissingTiles: true },
    extractPeriod,
  });
  assert.equal(withGeomA.changed, true);
  const withGeomSame = syncWaybackSceneRowsOptions(withGeomA.rows, {
    workingAoi: aoi,
    workingGeometry: triangleA,
    estimatedPerPeriodBytes: 4096,
    zoomList: [15],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: { ...baseToolOpts, xyzTileAllowMissingTiles: true },
    extractPeriod,
  });
  assert.equal(withGeomSame.changed, false);
  const withGeomB = syncWaybackSceneRowsOptions(withGeomA.rows, {
    workingAoi: aoi,
    workingGeometry: triangleB,
    estimatedPerPeriodBytes: 4096,
    zoomList: [15],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: { ...baseToolOpts, xyzTileAllowMissingTiles: true },
    extractPeriod,
  });
  assert.equal(withGeomB.changed, true);
  const geomBProv = (withGeomB.rows[0]?.native_metadata as Record<string, any>).xyz_row_provenance;
  assert.deepEqual(geomBProv.aoiGeometry, triangleB);

  // Additional planner fields (rectifyGcj02, customHeadersText, gibsDate) must also invalidate signature
  const extraFieldChanged = syncWaybackSceneRowsOptions(withGeomB.rows, {
    workingAoi: aoi,
    workingGeometry: triangleB,
    estimatedPerPeriodBytes: 4096,
    zoomList: [15],
    modeFlag: "mosaic",
    pyrFlag: "pyramids",
    toolOptions: {
      ...baseToolOpts,
      xyzTileAllowMissingTiles: true,
      xyzTileRectifyGcj02: true,
      xyzTileCustomHeadersText: "X-Test: 1",
      xyzTileGibsDate: "2026-10-15",
    },
    extractPeriod,
  });
  assert.equal(extraFieldChanged.changed, true);
});

test("mergeWaybackPeriodsUnion and filterWaybackFrozenScenes preserve all groups in multi-group selection", () => {
  const rows = buildWaybackSceneRows({
    versions: [
      { release_num: "1001", release_date: "2025-01-01", label: "WB 1001", item_url: "", metadata_layer_url: "", layer_identifier: "WB_1001", tile_url_template: "" },
      { release_num: "2002", release_date: "2026-01-01", label: "WB 2002", item_url: "", metadata_layer_url: "", layer_identifier: "WB_2002", tile_url_template: "" },
      { release_num: "3003", release_date: "2026-06-01", label: "WB 3003", item_url: "", metadata_layer_url: "", layer_identifier: "WB_3003", tile_url_template: "" },
    ],
    scanResult: null,
    workingAoi: null,
    workingGeometry: null,
  });
  const group1 = [{ releaseNum: "1001", dateLabel: "2025-01-01" }];
  const group2 = [
    { releaseNum: "2002", dateLabel: "2026-01-01" },
    { releaseNum: "1001", dateLabel: "2025-01-01" },
  ];
  const unionPeriods = mergeWaybackPeriodsUnion([group1, group2]);
  assert.deepEqual(
    unionPeriods.map((p) => p.releaseNum),
    ["1001", "2002"],
  );
  const frozen = filterWaybackFrozenScenes(rows, unionPeriods, true);
  assert.deepEqual(
    frozen.map((s) => s.scene_id),
    ["wayback::1001", "wayback::2002"],
  );
});

test("summarizeWaybackMultiGroupConfirmation aggregates bytes and flags mixed settings", () => {
  const empty = summarizeWaybackMultiGroupConfirmation([], () => 100);
  assert.deepEqual(empty, {
    estimatedTotalBytes: null,
    hasUnknownSize: false,
    sharedExportFormat: null,
    exportFormatMixed: false,
    sharedClipToAoi: null,
    clipToAoiMixed: false,
    sharedMaxQps: null,
    maxQpsMixed: false,
  });

  const snapA = {
    isWayback: true,
    waybackPeriods: [{ releaseNum: "1001", dateLabel: "2025-01-01" }],
    zoomList: [12],
    toolOptions: { xyzTileExportFormat: "gtiff", xyzTileClipToAoi: true, xyzTileMaxQps: 10 },
  };
  const snapB = {
    isWayback: true,
    waybackPeriods: [{ releaseNum: "2002", dateLabel: "2026-01-01" }],
    zoomList: [14],
    toolOptions: { xyzTileExportFormat: "GTIFF", xyzTileClipToAoi: true, xyzTileMaxQps: 10 },
  };
  const snapC = {
    isWayback: true,
    waybackPeriods: [{ releaseNum: "3003", dateLabel: "2026-06-01" }],
    zoomList: [16],
    toolOptions: { xyzTileExportFormat: "pmtiles", xyzTileClipToAoi: false, xyzTileMaxQps: 0 },
  };

  const homo = summarizeWaybackMultiGroupConfirmation([snapA, snapB], (s) =>
    s === snapA ? 1024 : 2048.4,
  );
  assert.deepEqual(homo, {
    estimatedTotalBytes: 3072,
    hasUnknownSize: false,
    sharedExportFormat: "GTIFF",
    exportFormatMixed: false,
    sharedClipToAoi: true,
    clipToAoiMixed: false,
    sharedMaxQps: 10,
    maxQpsMixed: false,
  });

  const hetero = summarizeWaybackMultiGroupConfirmation([snapA, snapC], (s) =>
    s === snapA ? 1024 : 4096,
  );
  assert.deepEqual(hetero, {
    estimatedTotalBytes: 5120,
    hasUnknownSize: false,
    sharedExportFormat: null,
    exportFormatMixed: true,
    sharedClipToAoi: null,
    clipToAoiMixed: true,
    sharedMaxQps: null,
    maxQpsMixed: true,
  });

  const withUnknown = summarizeWaybackMultiGroupConfirmation([snapA, snapC], (s) =>
    s === snapA ? 1024 : null,
  );
  assert.equal(withUnknown.estimatedTotalBytes, null);
  assert.equal(withUnknown.hasUnknownSize, true);
  assert.equal(withUnknown.exportFormatMixed, true);
});
