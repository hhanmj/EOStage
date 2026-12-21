import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { SceneRow } from "../../lib/bridge.ts";
import { buildWaybackSceneRows } from "../../lib/waybackLogic.ts";
import { nextSort, sortScenes } from "./resultListLogic.ts";
import {
  applyResultQuickFilter,
  isSceneStackable,
  resolveEffectiveSortState,
  resolveResultListCapabilities,
  resolveResultListDomain,
} from "./resultListContract.ts";

function makeScene(overrides: Partial<SceneRow> = {}): SceneRow {
  return {
    scene_id: "scene-1",
    file_name: "scene-1",
    platform: "Test",
    product_type: "TEST",
    beam_mode: "",
    polarization: "",
    acquisition_datetime: "2024-05-01T00:00:00Z",
    absolute_orbit: null,
    relative_orbit: null,
    path: null,
    frame: null,
    orbit_direction: "",
    has_url: true,
    ...overrides,
  };
}

test("all 76 entries in dataSourceCatalogRegistry.json map without bogus Path/Frame/Same-Frame leaks", () => {
  const registryPath = new URL("../../lib/dataSourceCatalogRegistry.json", import.meta.url);
  const registry = JSON.parse(readFileSync(registryPath, "utf8")) as Record<string, { family?: string }>;
  const resourceIds = Object.keys(registry);
  assert.equal(resourceIds.length, 76);

  for (const rid of resourceIds) {
    const family = registry[rid]?.family ?? null;
    const domain = resolveResultListDomain(rid, family);
    const caps = resolveResultListCapabilities({
      resourceId: rid,
      sourceFamily: family,
      scenes: [makeScene({ scene_id: `${rid}-row` })],
    });
    if (domain !== "sar_orbital" && domain !== "optical_tiled") {
      assert.equal(caps.supportsStackGrouping, false, `${rid} (${domain}) must not allow stack grouping`);
    }
    if (domain !== "sar_orbital") {
      assert.equal(
        caps.sortKeys.some((k) => k.key === "relativeOrbit" || k.key === "frame"),
        false,
        `${rid} (${domain}) must not expose Path/Frame sort keys`,
      );
    }
  }
});

test("resolveResultListDomain resolves canonical IDs, projected dataset strings, and legacy aliases even with fallback sar family", () => {
  assert.equal(resolveResultListDomain("science.sentinel-1.standard.v1"), "sar_orbital");
  assert.equal(resolveResultListDomain("science.nisar.l.rslc.provisional.v1"), "sar_orbital");
  assert.equal(resolveResultListDomain("science.nisar.l.rslc.validated.v1"), "sar_orbital");
  assert.equal(resolveResultListDomain("science.sentinel-2.l2a.v1"), "optical_tiled");
  assert.equal(resolveResultListDomain("science.landsat.c2-l2.v1"), "optical_tiled");
  assert.equal(resolveResultListDomain("science.hls.s30.v2"), "optical_tiled");
  assert.equal(resolveResultListDomain("science.hls.l30.v1", "sar"), "optical_tiled");
  assert.equal(resolveResultListDomain("optical.sentinel-3.standard", "optical"), "optical_swath");
  assert.equal(resolveResultListDomain("science.nasa.emit.l2a.v1"), "optical_swath");
  assert.equal(resolveResultListDomain("science.dlr.enmap.l2a.v1"), "optical_swath");
  assert.equal(resolveResultListDomain("usgs_declass", "sar"), "keyhole_archive");
  assert.equal(resolveResultListDomain("usgs_earthquake", "sar"), "earthquake");
  assert.equal(resolveResultListDomain("ngl_gnss", "sar"), "geodesy");
  assert.equal(resolveResultListDomain("gem_active_faults", "sar"), "geodesy");
  assert.equal(resolveResultListDomain("geodesy.gem.active-faults.v1", "sar"), "geodesy");
  assert.equal(resolveResultListDomain("dem.cop30.v1"), "dem");
  assert.equal(resolveResultListDomain("science.gebco.bathymetry-2026.v1"), "dem");
  assert.equal(resolveResultListDomain("orbit.sentinel-1.poeorb.v1"), "orbit");
  assert.equal(resolveResultListDomain("atmospheric.era5.reanalysis.v1"), "atmospheric");
  assert.equal(resolveResultListDomain("ionospheric.igs.gim.v1"), "atmospheric");
  assert.equal(resolveResultListDomain("science.noaa.aws-weather.v1"), "atmospheric");
  assert.equal(resolveResultListDomain("science.alos.palsar-mosaic.v1"), "static_thematic");
  assert.equal(resolveResultListDomain("science.overture.maps.v1"), "static_thematic");
  assert.equal(resolveResultListDomain("science.gee.s2-sr.v1"), "gee");
  assert.equal(resolveResultListDomain("science.sentinel-1.standard.v1", "sar", "gee"), "gee");
  assert.equal(resolveResultListDomain("science.isro.eos04.mrs-l2b.v1"), "sar_orbital");
  assert.equal(resolveResultListDomain("science.isro.resourcesat.liss4.v1"), "optical_swath");
  assert.equal(resolveResultListDomain("science.isro.irs1a.liss.v1"), "optical_swath");
  assert.equal(resolveResultListDomain("science.isro.eos04.sm.v1"), "static_thematic");
  assert.equal(resolveResultListDomain("science.opera.rtc-s1.v1"), "sar_orbital");
  assert.equal(resolveResultListDomain("opera_rtc_s1"), "sar_orbital");
  assert.equal(resolveResultListDomain("science.mpc.sentinel-1-rtc.v1"), "sar_orbital");
  assert.equal(resolveResultListDomain("mpc_s1_rtc"), "sar_orbital");
  assert.equal(resolveResultListDomain("unknown.custom.open.v1", null, null), "static_thematic");
});

test("isSceneStackable accepts projected SAR/Optical strings & blocks ECOSTRESS/KeyHole/Earthquake false positives", () => {
  assert.equal(isSceneStackable(makeScene({ dataset: "SENTINEL-2 L2A" }), null), true);
  assert.equal(isSceneStackable(makeScene({ dataset: "LANDSAT 8-9 C2 L2" }), null), true);
  assert.equal(isSceneStackable(makeScene({ dataset: "SENTINEL-1" }), null), true);
  assert.equal(isSceneStackable(makeScene({ dataset: "SLC-BURST" }), null), true);
  assert.equal(isSceneStackable(makeScene({ dataset: "HLS L30" }), null), true);
  assert.equal(isSceneStackable(makeScene({ scene_id: "S2A_T50SNA" }), "optical.copernicus.s2.sr.v1"), true);
  assert.equal(isSceneStackable(makeScene({ scene_id: "NISAR_L1" }), "science.nisar.l.rslc.validated.v1"), true);

  // ECOSTRESS scene containing MGRS tile pattern in filename must NOT become stackable when authoritative batch ID is given
  assert.equal(
    isSceneStackable(
      makeScene({
        scene_id: "ECOv002_L2T_LSTE_35601_003_50SNA_20240501T120000_0713_01",
        file_name: "ECOv002_L2T_LSTE_35601_003_50SNA_20240501T120000_0713_01",
      }),
      "science.nasa.ecostress.l2t.v1",
    ),
    false,
  );
  assert.equal(
    isSceneStackable(
      makeScene({ scene_id: "DZB1211", footprint_bbox: { west: 117, south: 31, east: 118, north: 32, crs: "EPSG:4326" } }),
      "science.usgs.declass.v1",
    ),
    false,
  );
  assert.equal(
    isSceneStackable(
      makeScene({ scene_id: "USGS_eq_M5.8", footprint_bbox: { west: 117, south: 31, east: 118, north: 32, crs: "EPSG:4326" } }),
      "event.usgs.earthquake.v1",
    ),
    false,
  );
});

test("resolveEffectiveSortState clears stale pruned sort keys & directions so clicking Date never dead-clicks", () => {
  const keyholeCaps = resolveResultListCapabilities({
    resourceId: "science.usgs.declass.v1",
    scenes: [makeScene({ scene_id: "DZB_1" })],
  });
  // Simulated pruned sort state carried from Earthquake ("magnitude" desc) or Optical ("cloud" desc)
  const effectiveAfterPrune = resolveEffectiveSortState(
    { key: "magnitude", dir: "desc" },
    keyholeCaps.sortKeys,
    keyholeCaps.defaultSort,
  );
  assert.deepEqual(effectiveAfterPrune, { key: "date", dir: "asc" });
  // Clicking Date now cleanly flips instead of hitting a no-op dead click
  assert.deepEqual(nextSort(effectiveAfterPrune, "date"), { key: "date", dir: "desc" });
});

test("KeyHole results drop Path/Frame/Cloud/Same-Frame and toggle size + Digital/Film filters", () => {
  const unsized = [
    makeScene({ scene_id: "DZB_1", acquisition_datetime: "1968-05-01T00:00:00Z", native_metadata: { downloadable: true } }),
    makeScene({ scene_id: "DZB_2", acquisition_datetime: "1972-04-30T00:00:00Z", native_metadata: { downloadable: true } }),
  ];
  const capsUnsized = resolveResultListCapabilities({
    resourceId: "science.usgs.declass.v1",
    sourceFamily: "optical",
    scenes: unsized,
  });
  assert.equal(capsUnsized.supportsStackGrouping, false);
  assert.deepEqual(capsUnsized.defaultSort, { key: "date", dir: "asc" });
  assert.deepEqual(capsUnsized.sortKeys.map((k) => k.key), ["date"]);
  assert.equal(capsUnsized.quickFilters.length, 0);

  const mixed = [
    makeScene({
      scene_id: "DZB_free",
      acquisition_datetime: "1968-05-01T00:00:00Z",
      file_size_remote: 1024 * 1024 * 120,
      native_metadata: { downloadable: true },
    }),
    makeScene({
      scene_id: "DS_paid",
      acquisition_datetime: "1975-12-21T00:00:00Z",
      file_size_remote: null,
      native_metadata: { downloadable: false },
    }),
  ];
  const capsMixed = resolveResultListCapabilities({
    resourceId: "science.usgs.declass.v1",
    sourceFamily: "optical",
    scenes: mixed,
  });
  assert.equal(capsMixed.supportsStackGrouping, false);
  assert.deepEqual(capsMixed.sortKeys.map((k) => k.key), ["date", "size"]);
  assert.deepEqual(capsMixed.quickFilters, [
    { id: "declass:free", label: "Free", count: 1 },
    { id: "declass:paid", label: "Paid", count: 1 },
  ]);

  const onlyFree = applyResultQuickFilter(mixed, "declass:free");
  assert.deepEqual(onlyFree.map((s) => s.scene_id), ["DZB_free"]);
  const onlyPaid = applyResultQuickFilter(mixed, "declass:paid");
  assert.deepEqual(onlyPaid.map((s) => s.scene_id), ["DS_paid"]);
  assert.equal(mixed.length, 2);
});

test("Earthquake exposes date + magnitude sorting and mag threshold quick filters", () => {
  const quakes = [
    makeScene({
      scene_id: "USGS_eq1_M4.6",
      product_type: "M4.6 · Hefei",
      acquisition_datetime: "2024-02-01T00:00:00Z",
      native_metadata: { magnitude: 4.6 },
    }),
    makeScene({
      scene_id: "USGS_eq2_M5.4",
      product_type: "M5.4 · Nanjing",
      acquisition_datetime: "2024-03-01T00:00:00Z",
      native_metadata: { magnitude: 5.4 },
    }),
    makeScene({
      scene_id: "USGS_eq3_M6.3",
      product_type: "M6.3 · Anhui",
      acquisition_datetime: "2024-01-01T00:00:00Z",
      native_metadata: { magnitude: 6.3 },
    }),
    makeScene({
      scene_id: "USGS_eq_missing",
      product_type: "Unknown",
      acquisition_datetime: "2024-04-01T00:00:00Z",
      native_metadata: {},
    }),
  ];

  const caps = resolveResultListCapabilities({
    resourceId: "event.usgs.earthquake.v1",
    scenes: quakes,
  });
  assert.equal(caps.supportsStackGrouping, false);
  assert.deepEqual(caps.defaultSort, { key: "date", dir: "desc" });
  assert.deepEqual(caps.sortKeys.map((k) => k.key), ["date", "magnitude"]);
  assert.deepEqual(caps.quickFilters.map((f) => [f.id, f.count]), [
    ["mag:gte5", 2],
    ["mag:gte6", 1],
  ]);

  const desc = sortScenes(quakes, "magnitude", "desc");
  assert.deepEqual(desc.map((s) => s.scene_id), [
    "USGS_eq3_M6.3",
    "USGS_eq2_M5.4",
    "USGS_eq1_M4.6",
    "USGS_eq_missing",
  ]);
  const asc = sortScenes(quakes, "magnitude", "asc");
  assert.deepEqual(asc.map((s) => s.scene_id), [
    "USGS_eq1_M4.6",
    "USGS_eq2_M5.4",
    "USGS_eq3_M6.3",
    "USGS_eq_missing",
  ]);
  assert.deepEqual(
    applyResultQuickFilter(quakes, "mag:gte5").map((s) => s.scene_id),
    ["USGS_eq2_M5.4", "USGS_eq3_M6.3"],
  );
  assert.deepEqual(
    applyResultQuickFilter(quakes, "mag:gte6").map((s) => s.scene_id),
    ["USGS_eq3_M6.3"],
  );
});

test("SAR and Optical keep stack grouping, prune missing keys, and show genuine split quick filters", () => {
  const sarMixedOrbit = [
    makeScene({
      scene_id: "s1-asc",
      orbit_direction: "ascending",
      relative_orbit: 69,
      frame: 450,
      file_size_remote: 1000,
    }),
    makeScene({
      scene_id: "s1-desc",
      orbit_direction: "DESCENDING",
      relative_orbit: 142,
      frame: 120,
      file_size_remote: 2000,
    }),
  ];
  const sarCaps = resolveResultListCapabilities({
    resourceId: "science.sentinel-1.standard.v1",
    sourceFamily: "sar",
    scenes: sarMixedOrbit,
  });
  assert.equal(sarCaps.supportsStackGrouping, true);
  assert.deepEqual(sarCaps.defaultSort, { key: "date", dir: "desc" });
  assert.deepEqual(sarCaps.sortKeys.map((k) => k.key), ["date", "relativeOrbit", "frame", "size"]);

  // Real ASF projected rows often populate `path` while `relative_orbit` is null
  const sarPathOnly = [
    makeScene({ scene_id: "s1-p40", relative_orbit: null, path: 40, frame: 102, file_size_remote: 1000 }),
    makeScene({ scene_id: "s1-p142", relative_orbit: null, path: 142, frame: 96, file_size_remote: 2000 }),
  ];
  const sarPathOnlyCaps = resolveResultListCapabilities({
    resourceId: "science.sentinel-1.standard.v1",
    sourceFamily: "sar",
    scenes: sarPathOnly,
  });
  assert.deepEqual(sarPathOnlyCaps.sortKeys.map((k) => k.key), ["date", "relativeOrbit", "frame", "size"]);
  assert.deepEqual(sarCaps.quickFilters.map((f) => [f.id, f.count]), [
    ["orbit:asc", 1],
    ["orbit:desc", 1],
  ]);

  const optScenes = [
    makeScene({ scene_id: "s2-clear", native_metadata: { properties: { cloud_cover: 4.2 } }, file_size_remote: 500 }),
    makeScene({ scene_id: "s2-mid", native_metadata: { properties: { cloud_cover: 22.0 } }, file_size_remote: 600 }),
    makeScene({ scene_id: "s2-cloudy", native_metadata: { properties: { cloud_cover: 65.0 } }, file_size_remote: 700 }),
  ];
  const optCaps = resolveResultListCapabilities({
    resourceId: "science.sentinel-2.l2a.v1",
    sourceFamily: "optical",
    scenes: optScenes,
  });
  assert.equal(optCaps.supportsStackGrouping, true);
  assert.deepEqual(optCaps.sortKeys.map((k) => k.key), ["date", "cloud", "size"]);
  assert.deepEqual(optCaps.quickFilters.map((f) => [f.id, f.count]), [
    ["cloud:lte10", 1],
    ["cloud:lte30", 2],
  ]);
  assert.deepEqual(
    applyResultQuickFilter(optScenes, "cloud:lte10").map((s) => s.scene_id),
    ["s2-clear"],
  );
  assert.deepEqual(
    applyResultQuickFilter(optScenes, "cloud:lte30").map((s) => s.scene_id),
    ["s2-clear", "s2-mid"],
  );
});

test("DEM, Orbit, Atmospheric, GNSS, and Static Thematic disable stack grouping and Path/Frame", () => {
  for (const [rid, family, mode] of [
    ["dem.cop30.v1", "dem", "dem"],
    ["orbit.sentinel-1.poeorb.v1", "sar", "sar"],
    ["atmospheric.era5.reanalysis.v1", "sar", "sar"],
    ["geodesy.ngl.gnss.v1", "sar", "sar"],
    ["science.overture.maps.v1", "sar", "sar"],
  ] as const) {
    const caps = resolveResultListCapabilities({
      resourceId: rid,
      sourceFamily: family,
      scientificMode: mode,
      scenes: [makeScene({ scene_id: `${rid}-1`, file_size_remote: 4096 })],
    });
    assert.equal(caps.supportsStackGrouping, false, `${rid} must not support stack grouping`);
    assert.equal(caps.sortKeys.some((k) => k.key === "relativeOrbit" || k.key === "frame"), false);
  }
});

test("Wayback releases project into wayback_archive results with date sort and local-change quick filter", () => {
  const rows = buildWaybackSceneRows({
    versions: [
      {
        release_num: "10842",
        release_date: "2026-05-28",
        label: "2026-05-28",
        item_url: "",
        metadata_layer_url: "",
        layer_identifier: "",
        tile_url_template: "",
      },
      {
        release_num: "5001",
        release_date: "2021-04-14",
        label: "2021-04-14",
        item_url: "",
        metadata_layer_url: "",
        layer_identifier: "",
        tile_url_template: "",
      },
    ],
    scanResult: {
      scan_mode: "fast",
      zoom: 16,
      bbox: [117, 31, 118, 32],
      effective_layer: 16,
      used_fallback_layer: false,
      total_releases_scanned: 2,
      changed_releases_count: 1,
      unique_captures_count: 1,
      captures: [],
      release_summaries: [
        {
          release_num: "10842",
          release_date: "2026-05-28",
          label: "2026-05-28",
          tile_url_template: "",
          has_local_change: true,
          coverage_ratio: 1,
          capture_count: 1,
          capture_dates: ["2025-11-12"],
          primary_source: "Maxar",
          min_resolution_m: 0.3,
          from_dead_service: false,
        },
        {
          release_num: "5001",
          release_date: "2021-04-14",
          label: "2021-04-14",
          tile_url_template: "",
          has_local_change: false,
          coverage_ratio: 1,
          capture_count: 0,
          capture_dates: [],
          primary_source: "",
          min_resolution_m: null,
          from_dead_service: false,
        },
      ],
    },
    workingAoi: { west: 117, south: 31, east: 118, north: 32, crs: "EPSG:4326" },
    workingGeometry: null,
    estimatedPerPeriodBytes: 1024 * 512,
  });

  assert.equal(rows.length, 2);
  assert.equal(rows[0]?.scene_id, "wayback::10842");
  const caps = resolveResultListCapabilities({
    resourceId: "auxiliary.xyz-tiles.v1",
    scenes: rows,
  });
  assert.equal(caps.domain, "wayback_archive");
  assert.equal(caps.supportsStackGrouping, false);
  assert.deepEqual(caps.sortKeys.map((k) => k.key), ["date"]);
  assert.deepEqual(caps.quickFilters.map((f) => [f.id, f.count]), [["wayback:changed", 1]]);
  assert.deepEqual(
    applyResultQuickFilter(rows, "wayback:changed").map((r) => r.scene_id),
    ["wayback::10842"],
  );
});

test("resolveResultListCapabilities optical_tiled supportsTrackGrouping handles Landsat, Sentinel-2, HLS, and empty states", () => {
  const emptyS2 = resolveResultListCapabilities({
    resourceId: "science.sentinel-2.l2a.v1",
    sourceFamily: "optical",
    scenes: [],
  });
  assert.equal(emptyS2.domain, "optical_tiled");
  assert.equal(emptyS2.supportsStackGrouping, true);
  assert.equal(emptyS2.supportsTrackGrouping, true);

  const emptyLandsat = resolveResultListCapabilities({
    resourceId: "science.landsat.c2l2.v1",
    sourceFamily: "optical",
    scenes: [],
  });
  assert.equal(emptyLandsat.domain, "optical_tiled");
  assert.equal(emptyLandsat.supportsStackGrouping, true);
  assert.equal(emptyLandsat.supportsTrackGrouping, true);

  const emptyHls = resolveResultListCapabilities({
    resourceId: "science.hls.v1",
    sourceFamily: "optical",
    scenes: [],
  });
  assert.equal(emptyHls.domain, "optical_tiled");
  assert.equal(emptyHls.supportsStackGrouping, true);
  assert.equal(emptyHls.supportsTrackGrouping, false);

  const swath = resolveResultListCapabilities({
    resourceId: "science.modis.ndvi.v1",
    sourceFamily: "optical",
    scenes: [],
  });
  assert.equal(swath.domain, "optical_swath");
  assert.equal(swath.supportsStackGrouping, false);
  assert.equal(swath.supportsTrackGrouping, false);
});
