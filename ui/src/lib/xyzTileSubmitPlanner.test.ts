import assert from "node:assert/strict";
import test from "node:test";
import {
  humanXyzSourceLabel,
  planXyzTileAsyncSubmission,
  requiresNativeGisRuntime,
  resolveNativeAsyncXyzExportFormat,
  type XyzPlannerSnapshot,
} from "./xyzTileSubmitPlanner.ts";

function makeSnap(overrides: Partial<XyzPlannerSnapshot> = {}): XyzPlannerSnapshot {
  return {
    resourceId: "auxiliary.xyz-tiles.v1",
    aoi: { west: 114.1, south: 30.4, east: 114.5, north: 30.7 },
    aoiGeometry: {
      type: "MultiPolygon",
      coordinates: [
        [
          [[114.1, 30.4], [114.5, 30.4], [114.5, 30.7], [114.1, 30.7], [114.1, 30.4]],
          [[114.2, 30.5], [114.3, 30.5], [114.3, 30.6], [114.2, 30.6], [114.2, 30.5]],
        ],
      ],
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

test("resolveNativeAsyncXyzExportFormat routes ALL 10 export formats, overlays, and GCJ-02 sources onto unified async engine", () => {
  const base = {
    xyzTileSource: "arcgis_satellite",
    xyzTileStitchMosaic: true,
    xyzTileClipToAoi: true,
    xyzTileMaxQps: 16,
    xyzTileResume: true,
  };
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "gtiff" }), "gtiff");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "cog" }), "cog");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "png" }), "png");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "jpg" }), "jpg");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "envi" }), "envi");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "vrt" }), "vrt");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "zip" }), "zip");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "raw_folder" }), "raw_folder");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "pmtiles" }), "pmtiles");
  assert.equal(resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "mbtiles" }), "mbtiles");

  // Unstitched raster formats route to raw_folder
  assert.equal(
    resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "png", xyzTileStitchMosaic: false }),
    "raw_folder",
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat({ ...base, xyzTileExportFormat: "gtiff", xyzTileStitchMosaic: false }),
    "raw_folder",
  );

  // Overlay compositing & GCJ-02 sources also route to unified async engine (no legacy freeze!)
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      ...base,
      xyzTileExportFormat: "gtiff",
      xyzTileOverlaySource: "tianditu_cia",
    }),
    "gtiff",
  );
  assert.equal(
    resolveNativeAsyncXyzExportFormat({
      ...base,
      xyzTileSource: "gaode_satellite",
      xyzTileExportFormat: "gtiff",
    }),
    "gtiff",
  );
});

test("requiresNativeGisRuntime returns false for pure-Rust formats and true ONLY for COG/ENVI/non-3857/GCJ-02 rectification", () => {
  // Pure-Rust formats in EPSG:3857 require ZERO Native GIS
  for (const format of ["gtiff", "png", "jpg", "vrt", "zip", "raw_folder", "pmtiles", "mbtiles"] as const) {
    assert.equal(
      requiresNativeGisRuntime({
        format,
        outputCrs: "EPSG:3857",
        isGcj02Source: false,
        rectifyGcj02: false,
      }),
      false,
      `${format} in EPSG:3857 must not require Native GIS`,
    );
  }
  // GCJ-02 source without rectification enabled does not require Native GIS
  assert.equal(
    requiresNativeGisRuntime({
      format: "gtiff",
      outputCrs: "EPSG:3857",
      isGcj02Source: true,
      rectifyGcj02: false,
    }),
    false,
  );
  // COG / ENVI / non-3857 CRS / rectified GCJ-02 require Native GIS
  assert.equal(
    requiresNativeGisRuntime({ format: "cog", outputCrs: "EPSG:3857", isGcj02Source: false, rectifyGcj02: false }),
    true,
  );
  assert.equal(
    requiresNativeGisRuntime({ format: "envi", outputCrs: "EPSG:3857", isGcj02Source: false, rectifyGcj02: false }),
    true,
  );
  assert.equal(
    requiresNativeGisRuntime({ format: "gtiff", outputCrs: "EPSG:4326", isGcj02Source: false, rectifyGcj02: false }),
    true,
  );
  assert.equal(
    requiresNativeGisRuntime({ format: "gtiff", outputCrs: "AUTO_UTM", isGcj02Source: false, rectifyGcj02: false }),
    true,
  );
  assert.equal(
    requiresNativeGisRuntime({ format: "gtiff", outputCrs: "EPSG:3857", isGcj02Source: true, rectifyGcj02: true }),
    true,
  );
});

test("planXyzTileAsyncSubmission forwards full additive payload (compression, pyramids, CRS, overlay, GCJ-02, grid split, GIBS date, MultiPolygon+holes)", () => {
  const gtiffPlan = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        zoomList: [14],
        toolOptions: {
          xyzTileSource: "gaode_satellite",
          xyzTileExportFormat: "gtiff",
          xyzTileStitchMosaic: true,
          xyzTileClipToAoi: true,
          xyzTileMaxQps: 12,
          xyzTileResume: true,
          xyzTileCompression: "JPEG",
          xyzTileBuildPyramids: true,
          xyzTileOutputCrs: "EPSG:4326",
          xyzTileOverlaySource: "gaode_labels",
          xyzTileGridSplitMaxPx: 16384,
          xyzTileAllowMissingTiles: true,
        },
      }),
    ],
    "/tmp/out-gtiff",
  );
  assert.equal(gtiffPlan.mode, "async");
  const spec = gtiffPlan.specs[0]!;
  assert.equal(spec.export_format, "gtiff");
  assert.equal(spec.compression, "jpeg_75");
  assert.equal(spec.build_pyramids, true);
  assert.equal(spec.output_crs, "EPSG:4326");
  assert.equal(spec.overlay_source, "gaode_labels");
  assert.equal(spec.rectify_gcj02, true);
  assert.equal(spec.grid_split_max_px, 16384);
  assert.equal(spec.allow_missing_tiles, true);
  assert.deepEqual((spec.aoi_geojson as { type: string }).type, "MultiPolygon");
  assert.equal(((spec.aoi_geojson as { coordinates: unknown[][][] }).coordinates[0] ?? []).length, 2);

  // NASA MODIS/VIIRS GIBS date forwarding
  const gibsPlan = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        zoomList: [8],
        toolOptions: {
          xyzTileSource: "nasa_modis_terra_true_color",
          xyzTileExportFormat: "gtiff",
          xyzTileStitchMosaic: true,
          xyzTileClipToAoi: false,
          xyzTileMaxQps: 0,
          xyzTileResume: true,
          xyzTileCompression: "LZW",
          xyzTileBuildPyramids: false,
          xyzTileGibsDate: "2026-10-15",
        },
      }),
    ],
    "/tmp/out-gibs",
  );
  assert.equal(gibsPlan.mode, "async");
  assert.equal(gibsPlan.specs[0]!.source_key, "nasa_modis_terra_true_color");
  assert.equal(gibsPlan.specs[0]!.compression, "lzw");
  assert.equal(gibsPlan.specs[0]!.build_pyramids, false);
  assert.equal(gibsPlan.specs[0]!.date, "2026-10-15");
  assert.equal(gibsPlan.specs[0]!.display_name, "NASA MODIS Terra True Color (2026-10-15) · Z8");
});

test("planXyzTileAsyncSubmission accepts # comments and RFC 7230 custom headers via SSOT parser", () => {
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
  assert.equal(plan.specs[0].rectify_gcj02, false);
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
  assert.equal(humanXyzSourceLabel("nasa_modis_terra_true_color"), "NASA MODIS Terra True Color");
  assert.equal(humanXyzSourceLabel("nasa_viirs_snpp_true_color"), "NASA VIIRS Suomi NPP True Color");
  assert.equal(humanXyzSourceLabel("google_satellite"), "Google Satellite");
  assert.equal(humanXyzSourceLabel("osm"), "OpenStreetMap");
  assert.equal(humanXyzSourceLabel("custom_xyz"), "Custom XYZ");
});

test("planXyzTileAsyncSubmission disambiguates output_name across distinct AOIs/custom URLs and respects explicit WGS84 overrides on GCJ-02 hosts", () => {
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

  // Explicit WGS84 override on a GCJ-02 host sets coord_sys_override="wgs84" and rectify_gcj02=false
  const explicitWgs = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        isCustom: true,
        customUrl: "https://webst01.is.autonavi.com/appmaptile?x={x}&y={y}&z={z}",
        toolOptions: {
          xyzTileSource: "custom",
          xyzTileExportFormat: "gtiff",
          xyzTileStitchMosaic: true,
          xyzTileClipToAoi: false,
          xyzTileMaxQps: 16,
          xyzTileResume: true,
          xyzTileCoordSys: "wgs84",
        },
      }),
    ],
    "/tmp/out-tiles",
  );
  assert.equal(explicitWgs.mode, "async");
  assert.equal(explicitWgs.specs[0]!.rectify_gcj02, false);
  assert.equal(explicitWgs.specs[0]!.coord_sys_override, "wgs84");

  // Default "auto" omits coord_sys_override completely
  const autoCoord = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        isCustom: true,
        customUrl: "https://tiles.example.org/{z}/{x}/{y}.png",
        toolOptions: {
          xyzTileSource: "custom",
          xyzTileExportFormat: "gtiff",
          xyzTileStitchMosaic: true,
          xyzTileClipToAoi: false,
          xyzTileMaxQps: 16,
          xyzTileResume: true,
          xyzTileCoordSys: "auto",
        },
      }),
    ],
    "/tmp/out-tiles",
  );
  assert.equal(autoCoord.mode, "async");
  assert.equal("coord_sys_override" in autoCoord.specs[0]!, false);
});

test("non-TIFF formats omit compression key completely (never null) and custom GCJ-02 coordSys triggers Native GIS gate", () => {
  for (const fmt of ["png", "jpg", "envi", "vrt", "zip", "raw_folder", "pmtiles", "mbtiles"] as const) {
    const plan = planXyzTileAsyncSubmission(
      [
        makeSnap({
          isWayback: false,
          waybackPeriods: [],
          zoomList: [14],
          toolOptions: {
            xyzTileSource: "arcgis_satellite",
            xyzTileExportFormat: fmt,
            xyzTileStitchMosaic: fmt !== "raw_folder",
            xyzTileClipToAoi: false,
            xyzTileMaxQps: 0,
            xyzTileResume: true,
            xyzTileCompression: "DEFLATE",
          },
        }),
      ],
      "/tmp/out-non-tiff",
    );
    assert.equal(plan.mode, "async");
    const spec = plan.specs[0]!;
    assert.equal(
      "compression" in spec,
      false,
      `${fmt} payload must omit compression key completely so Rust #[serde(default)] never sees null`,
    );
    assert.equal(JSON.stringify(spec).includes('"compression":null'), false);
    if (fmt === "pmtiles" || fmt === "mbtiles" || fmt === "zip" || fmt === "raw_folder" || fmt === "vrt") {
      assert.equal(
        "output_crs" in spec,
        false,
        `${fmt} archive payload must omit output_crs key when unset`,
      );
    }
  }

  // Custom non-AutoNavi tile host with explicit coordSys="gcj02" sets rectify_gcj02=true and requires Native GIS
  const customGcjPlan = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        isCustom: true,
        customUrl: "https://custom-tiles.example.org/{z}/{x}/{y}.png",
        toolOptions: {
          xyzTileSource: "custom",
          xyzTileExportFormat: "gtiff",
          xyzTileStitchMosaic: true,
          xyzTileClipToAoi: false,
          xyzTileMaxQps: 12,
          xyzTileResume: true,
          xyzTileCoordSys: "gcj02",
        },
      }),
    ],
    "/tmp/out-custom-gcj02",
  );
  assert.equal(customGcjPlan.mode, "async");
  const gcjSpec = customGcjPlan.specs[0]!;
  assert.equal(gcjSpec.rectify_gcj02, true);
  assert.equal(
    requiresNativeGisRuntime({
      format: gcjSpec.export_format,
      outputCrs: gcjSpec.output_crs,
      isGcj02Source: Boolean(gcjSpec.rectify_gcj02),
      rectifyGcj02: Boolean(gcjSpec.rectify_gcj02),
    }),
    true,
  );
});

test("planXyzTileAsyncSubmission splits multi-zoom raster exports into one spec per zoom while keeping single-zoom rasters and multi-zoom containers intact", () => {
  // (a) Multi-zoom [14, 15] raster formats (gtiff, cog, png, jpg, envi, vrt) emit 2 distinct specs with *_z14 and *_z15
  for (const fmt of ["gtiff", "cog", "png", "jpg", "envi", "vrt"] as const) {
    const plan = planXyzTileAsyncSubmission(
      [
        makeSnap({
          isWayback: false,
          waybackPeriods: [],
          zoomList: [15, 14],
          toolOptions: {
            xyzTileSource: "arcgis_satellite",
            xyzTileExportFormat: fmt,
            xyzTileStitchMosaic: true,
            xyzTileClipToAoi: false,
            xyzTileMaxQps: 16,
            xyzTileResume: true,
          },
        }),
      ],
      "/tmp/out-multi-zoom-raster",
    );
    assert.equal(plan.mode, "async");
    assert.equal(plan.specs.length, 2, `${fmt} multi-zoom [14, 15] must split into 2 specs`);
    assert.deepEqual(plan.specs[0]!.zoom_levels, [14]);
    assert.deepEqual(plan.specs[1]!.zoom_levels, [15]);
    assert.ok(
      plan.specs[0]!.output_name?.endsWith("_z14"),
      `${fmt} first spec output_name must end with _z14, got ${plan.specs[0]!.output_name}`,
    );
    assert.ok(
      plan.specs[1]!.output_name?.endsWith("_z15"),
      `${fmt} second spec output_name must end with _z15, got ${plan.specs[1]!.output_name}`,
    );
    assert.notEqual(plan.specs[0]!.output_name, plan.specs[1]!.output_name);
    assert.equal(plan.specs[0]!.display_name, "Esri World Imagery · Z14");
    assert.equal(plan.specs[1]!.display_name, "Esri World Imagery · Z15");
  }

  // (a2) Wayback multi-release x multi-zoom raster emits periods * zooms distinct specs
  const waybackRaster = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: true,
        zoomList: [14, 15],
        waybackPeriods: [
          { releaseNum: 43291, releaseDate: "2026-10-29" },
          { releaseNum: 3692, releaseDate: "2026-11-18" },
        ],
        toolOptions: {
          xyzTileSource: "esri_wayback",
          xyzTileExportFormat: "gtiff",
          xyzTileStitchMosaic: true,
          xyzTileClipToAoi: true,
          xyzTileMaxQps: 12,
          xyzTileResume: true,
        },
      }),
    ],
    "/tmp/out-wayback-raster",
  );
  assert.equal(waybackRaster.mode, "async");
  assert.equal(waybackRaster.specs.length, 4);
  assert.deepEqual(
    waybackRaster.specs.map((s) => ({
      source: s.source_key,
      zooms: s.zoom_levels,
      suffix: s.output_name?.slice(-4),
    })),
    [
      { source: "wayback_43291", zooms: [14], suffix: "_z14" },
      { source: "wayback_43291", zooms: [15], suffix: "_z15" },
      { source: "wayback_3692", zooms: [14], suffix: "_z14" },
      { source: "wayback_3692", zooms: [15], suffix: "_z15" },
    ],
  );
  assert.equal(new Set(waybackRaster.specs.map((s) => s.output_name)).size, 4);

  // (b) Single-zoom [15] gtiff emits 1 spec without duplicating _z15 suffix
  const singleZoomGtiff = planXyzTileAsyncSubmission(
    [
      makeSnap({
        isWayback: false,
        waybackPeriods: [],
        zoomList: [15],
        toolOptions: {
          xyzTileSource: "arcgis_satellite",
          xyzTileExportFormat: "gtiff",
          xyzTileStitchMosaic: true,
          xyzTileClipToAoi: false,
          xyzTileMaxQps: 16,
          xyzTileResume: true,
        },
      }),
    ],
    "/tmp/out-single-zoom",
  );
  assert.equal(singleZoomGtiff.mode, "async");
  assert.equal(singleZoomGtiff.specs.length, 1);
  assert.deepEqual(singleZoomGtiff.specs[0]!.zoom_levels, [15]);
  assert.equal(singleZoomGtiff.specs[0]!.output_name?.endsWith("_z15"), false);

  // (c) Multi-zoom [14, 15] container formats stay a single multi-zoom spec
  for (const fmt of ["pmtiles", "mbtiles", "zip", "raw_folder"] as const) {
    const plan = planXyzTileAsyncSubmission(
      [
        makeSnap({
          isWayback: false,
          waybackPeriods: [],
          zoomList: [14, 15],
          toolOptions: {
            xyzTileSource: "arcgis_satellite",
            xyzTileExportFormat: fmt,
            xyzTileStitchMosaic: fmt !== "raw_folder",
            xyzTileClipToAoi: false,
            xyzTileMaxQps: 16,
            xyzTileResume: true,
          },
        }),
      ],
      "/tmp/out-multi-zoom-container",
    );
    assert.equal(plan.mode, "async");
    assert.equal(plan.specs.length, 1, `${fmt} must remain a single multi-zoom spec`);
    assert.deepEqual(plan.specs[0]!.zoom_levels, [14, 15]);
  }
});

test("SSOT built-in XYZ source count matches catalog translations across locales", async () => {
  const { XYZ_BUILTIN_SOURCE_COUNT, XYZ_BUILTIN_SOURCE_IDS, XYZ_LIVE_SOURCE_COUNT } = await import(
    "./xyzTileSubmitPlanner.ts"
  );
  const { CATALOG_ITEM_TRANSLATIONS } = await import("./dataSourceCatalogTranslations.ts");
  assert.equal(XYZ_BUILTIN_SOURCE_COUNT, XYZ_BUILTIN_SOURCE_IDS.length);
  assert.equal(XYZ_BUILTIN_SOURCE_COUNT, 29);
  assert.equal(XYZ_LIVE_SOURCE_COUNT, 28);
  const en = CATALOG_ITEM_TRANSLATIONS["auxiliary.xyz-tiles.v1"]?.en;
  const ja = CATALOG_ITEM_TRANSLATIONS["auxiliary.xyz-tiles.v1"]?.ja;
  assert.ok(en?.subtitle.includes(`${XYZ_BUILTIN_SOURCE_COUNT} Built-in`));
  assert.ok(en?.description.includes(`${XYZ_LIVE_SOURCE_COUNT} live`));
  assert.ok(ja?.subtitle.includes(`${XYZ_BUILTIN_SOURCE_COUNT} ソース`));
  assert.ok(ja?.description.includes(`${XYZ_LIVE_SOURCE_COUNT} 種`));
});
