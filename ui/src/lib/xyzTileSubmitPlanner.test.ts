import assert from "node:assert/strict";
import test from "node:test";
import {
  humanXyzSourceLabel,
  planXyzTileAsyncSubmission,
  resolveNativeAsyncXyzExportFormat,
  type XyzPlannerSnapshot,
} from "./xyzTileSubmitPlanner.ts";

function makeSnap(overrides: Partial<XyzPlannerSnapshot> = {}): XyzPlannerSnapshot {
  return {
    resourceId: "auxiliary.xyz-tiles.v1",
    aoi: { west: 114.1, south: 30.4, east: 114.5, north: 30.7 },
    aoiGeometry: {
      type: "Polygon",
      coordinates: [[[114.1, 30.4], [114.5, 30.4], [114.5, 30.7], [114.1, 30.7], [114.1, 30.4]]],
    },
    zoomList: [18],
    isWayback: true,
    waybackPeriods: [{ releaseNum: 43291, releaseDate: "2026-10-29" }],
    isCustom: false,
    customUrl: "",
    toolOptions: {
      xyzTileSource: "esri_wayback",
      xyzTileExportFormat: "pmtiles",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: true,
      xyzTileMaxQps: 24,
      xyzTileResume: true,
    },
    ...overrides,
  };
}

test("resolveNativeAsyncXyzExportFormat routes pmtiles/mbtiles/raw_folder to async engine and keeps mosaic/zip/overlay legacy", () => {
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      xyzTileSource: "esri_wayback",
      xyzTileExportFormat: "pmtiles",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: true,
      xyzTileMaxQps: 24,
      xyzTileResume: true,
    }),
    "pmtiles",
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "mbtiles",
      xyzTileStitchMosaic: true,
      xyzTileClipToAoi: false,
      xyzTileMaxQps: 16,
      xyzTileResume: true,
    }),
    "mbtiles",
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      xyzTileSource: "osm",
      xyzTileExportFormat: "png",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: false,
      xyzTileMaxQps: 16,
      xyzTileResume: true,
    }),
    "raw_folder",
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "gtiff",
      xyzTileStitchMosaic: true,
      xyzTileClipToAoi: true,
      xyzTileMaxQps: 16,
      xyzTileResume: true,
    }),
    null,
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "zip",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: false,
      xyzTileMaxQps: 16,
      xyzTileResume: true,
    }),
    null,
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      xyzTileSource: "esri_wayback",
      xyzTileExportFormat: "pmtiles",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: true,
      xyzTileMaxQps: 24,
      xyzTileResume: true,
      xyzTileOverlaySource: "gaode_labels",
    }),
    null,
  );
  // Carbon R1 P1-2: GCJ-02 sources and unstitched gtiff/cog stay on legacy until Slice 3
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      xyzTileSource: "gaode_satellite",
      xyzTileExportFormat: "pmtiles",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: false,
      xyzTileMaxQps: 16,
      xyzTileResume: true,
    }),
    null,
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat(
      {
        xyzTileSource: "custom",
        xyzTileExportFormat: "pmtiles",
        xyzTileStitchMosaic: false,
        xyzTileClipToAoi: false,
        xyzTileMaxQps: 16,
        xyzTileResume: true,
        xyzTileCoordSys: "gcj02",
      },
      "https://tiles.example.com/{z}/{x}/{y}.png",
    ),
    null,
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      xyzTileSource: "arcgis_satellite",
      xyzTileExportFormat: "gtiff",
      xyzTileStitchMosaic: false,
      xyzTileClipToAoi: false,
      xyzTileMaxQps: 16,
      xyzTileResume: true,
    }),
    null,
  );
});

test("planXyzTileAsyncSubmission accepts # comments and RFC 7230 custom headers via SSOT parser (Carbon R1 P2-2)", () => {
  const plan = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        isCustom: true,
        customUrl: "https://tiles.example.org/{z}/{x}/{y}.png",
        toolOptions: {
          xyzTileSource: "custom",
          xyzTileExportFormat: "pmtiles",
          xyzTileStitchMosaic: false,
          xyzTileClipToAoi: false,
          xyzTileMaxQps: 12,
          xyzTileResume: true,
          xyzTileCoordSys: "wgs84",
          xyzTileCustomHeadersText: "# auth token\nX_Custom.Header: demo-value\n",
        },
      }),
    ],
    "/tmp/out-custom",
  );
  assert.equal(plan.mode, "async");
  assert.equal(plan.specs.length, 1);
  assert.equal(plan.specs[0].custom_headers?.["X_Custom.Header"], "demo-value");
});

test("planXyzTileAsyncSubmission expands multi-period Wayback into distinct async specs with clean titles", () => {
  const plan = planXyzTileAsyncSubmission(
    [
      makeSnap({
        waybackPeriods: [
          { releaseNum: 43291, releaseDate: "2026-10-29" },
          { releaseNum: 3692, releaseDate: "2026-11-18" },
        ],
      }),
    ],
    "/tmp/out-tiles",
  );
  assert.equal(plan.mode, "async");
  assert.equal(plan.specs.length, 2);
  assert.equal(plan.specs[0].source_key, "wayback_43291");
  assert.equal(plan.specs[0].wayback_release, "43291");
  assert.equal(plan.specs[0].display_name, "Esri Wayback 2026-10-29 · Z18");
  assert.equal(plan.specs[0].export_format, "pmtiles");
  assert.ok(plan.specs[0].aoi_geojson, "clipToAoi=true must forward aoi_geojson");
  assert.equal(plan.specs[1].source_key, "wayback_3692");
  assert.equal(plan.specs[1].display_name, "Esri Wayback 2026-11-18 · Z18");
  assert.notEqual(plan.specs[0].output_name, plan.specs[1].output_name);
});

test("humanXyzSourceLabel strips raw snake_case and XYZ Tiles (...) wrapper cleanly", () => {
  assert.equal(humanXyzSourceLabel("XYZ Tiles (wayback_43291)"), "Esri Wayback");
  assert.equal(humanXyzSourceLabel("wayback_12718"), "Esri Wayback");
  assert.equal(humanXyzSourceLabel("arcgis_satellite"), "Esri World Imagery");
  assert.equal(humanXyzSourceLabel("google_satellite"), "Google Satellite");
  assert.equal(humanXyzSourceLabel("osm"), "OpenStreetMap");
  assert.equal(humanXyzSourceLabel("custom_xyz"), "Custom XYZ");
});

test("planXyzTileAsyncSubmission disambiguates output_name across distinct AOIs/custom URLs and preserves explicit WGS84 overrides on GCJ-02 hosts (Codex P1 & P2)", () => {
  // Different AOIs with same source/zoom produce distinct deterministic output names
  const planA = planXyzTileAsyncSubmission(
    [makeSnap({ aoi: { west: 114.1, south: 30.4, east: 114.2, north: 30.5 } })],
    "/tmp/out-tiles",
  );
  const planB = planXyzTileAsyncSubmission(
    [makeSnap({ aoi: { west: 116.3, south: 39.8, east: 116.5, north: 40.0 } })],
    "/tmp/out-tiles",
  );
  assert.equal(planA.mode, "async");
  assert.equal(planB.mode, "async");
  assert.notEqual(
    planA.specs[0].output_name,
    planB.specs[0].output_name,
    "different AOIs must not collide on output_name",
  );

  // Different custom URLs produce distinct output names
  const customA = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        isCustom: true,
        customUrl: "https://a.example.org/{z}/{x}/{y}.png",
        toolOptions: {
          xyzTileSource: "custom",
          xyzTileExportFormat: "mbtiles",
          xyzTileStitchMosaic: false,
          xyzTileClipToAoi: false,
          xyzTileMaxQps: 16,
          xyzTileResume: true,
        },
      }),
    ],
    "/tmp/out-tiles",
  );
  const customB = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        isCustom: true,
        customUrl: "https://b.example.org/{z}/{x}/{y}.png",
        toolOptions: {
          xyzTileSource: "custom",
          xyzTileExportFormat: "mbtiles",
          xyzTileStitchMosaic: false,
          xyzTileClipToAoi: false,
          xyzTileMaxQps: 16,
          xyzTileResume: true,
        },
      }),
    ],
    "/tmp/out-tiles",
  );
  assert.equal(customA.mode, "async");
  assert.equal(customB.mode, "async");
  assert.notEqual(
    customA.specs[0].output_name,
    customB.specs[0].output_name,
    "distinct custom URLs must not collide on output_name",
  );

  // Custom GCJ-02 host with explicit WGS84 override stays on legacy path so backend GCJ-02 auto-detect never overrides custom|wgs84
  assert.equal(
    resolveNativeAsyncXyzExportFormat(
      {
        xyzTileSource: "custom",
        xyzTileExportFormat: "pmtiles",
        xyzTileStitchMosaic: false,
        xyzTileClipToAoi: false,
        xyzTileMaxQps: 16,
        xyzTileResume: true,
        xyzTileCoordSys: "wgs84",
      },
      "https://webst01.is.autonavi.com/appmaptile?x={x}&y={y}&z={z}",
    ),
    null,
  );
});
