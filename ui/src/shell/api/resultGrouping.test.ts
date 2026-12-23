import assert from "node:assert/strict";
import test from "node:test";
import type { SceneRow } from "../../lib/bridge.ts";
import { groupScenesByStack, sceneStackGroupKey } from "./resultGrouping.ts";
import { sortKeysFor, sortScenes } from "./resultListLogic.ts";

function makeScene(overrides: Partial<SceneRow>): SceneRow {
  return {
    scene_id: "s-1",
    file_name: "file.zip",
    acquisition_datetime: "2026-11-01T00:00:00Z",
    file_size_remote: 1000,
    ...overrides,
  };
}

test("groupScenesByStack groups SAR Path-Frame and optical MGRS scenes consistently", () => {
  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20261101",
      file_name: "S1A_IW_SLC__1SDV_20261101.zip",
      orbit_direction: "ASCENDING",
      relative_orbit: 84,
      frame: 70,
    }),
    makeScene({
      scene_id: "S2A_MSIL2A_20261102T030000_N0511_R032_T50SNA_20261102",
      file_name: "S2A_MSIL2A_20261102T030000_N0511_R032_T50SNA_20261102.SAFE",
      native_metadata: { properties: { cloud_cover: 8.2 } },
    }),
    makeScene({
      scene_id: "S1D_IW_SLC__1SDV_20261020",
      file_name: "S1D_IW_SLC__1SDV_20261020.zip",
      orbit_direction: "ASCENDING",
      relative_orbit: 84,
      frame: 70,
    }),
  ];

  const bySize = groupScenesByStack(scenes, { sortByStackSize: true });
  assert.equal(bySize.length, 2);
  assert.equal(bySize[0].items.length, 2);
  assert.equal(bySize[1].items.length, 1);
  assert.equal(bySize[0].key, sceneStackGroupKey(scenes[0]));
  assert.equal(bySize[0].key, sceneStackGroupKey(scenes[2]));

  const insertionOrder = groupScenesByStack(scenes, { sortByStackSize: false });
  assert.equal(insertionOrder.length, 2);
  assert.equal(insertionOrder[0].items.length, 2);
  assert.equal(bySize[0].confirmed, true);
});

test("groupScenesByStack refuses Lxxx/BBOX pseudo-stacking and keeps unconfirmed SAR scenes separate", () => {
  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "nisar-unconfirmed-1",
      file_name: "NISAR_L1_1.h5",
      dataset: "nisar_gslc",
      orbit_direction: "ASCENDING",
      relative_orbit: 84,
      frame: null,
      footprint_bbox: { west: 117.1, south: 31.7, east: 117.3, north: 31.9, crs: "EPSG:4326" },
    }),
    makeScene({
      scene_id: "nisar-unconfirmed-2",
      file_name: "NISAR_L1_2.h5",
      dataset: "nisar_gslc",
      orbit_direction: "ASCENDING",
      relative_orbit: 84,
      frame: null,
      footprint_bbox: { west: 117.12, south: 31.71, east: 117.31, north: 31.89, crs: "EPSG:4326" },
    }),
    makeScene({
      scene_id: "s1-burst-1",
      file_name: "S1A_SLC_BURST_1.tiff",
      dataset: "sentinel1_burst",
      orbit_direction: "DESCENDING",
      relative_orbit: 11,
      native_metadata: { properties: { full_burst_id: "011_021345_IW2" } },
    }),
    makeScene({
      scene_id: "s1-burst-2",
      file_name: "S1B_SLC_BURST_2.tiff",
      dataset: "sentinel1_burst",
      orbit_direction: "DESCENDING",
      relative_orbit: 11,
      native_metadata: { properties: { fullBurstID: "011_021345_IW2" } },
    }),
  ];

  const groups = groupScenesByStack(scenes, { sortByStackSize: true });
  assert.equal(groups.length, 3);
  assert.equal(groups[0].confirmed, true);
  assert.equal(groups[0].items.length, 2);
  assert.equal(groups[1].confirmed, false);
  assert.equal(groups[1].items.length, 1);
  assert.equal(groups[1].key, "unconfirmed:nisar-unconfirmed-1");
  assert.equal(groups[2].confirmed, false);
  assert.equal(groups[2].items.length, 1);
  assert.equal(groups[2].key, "unconfirmed:nisar-unconfirmed-2");
});

test("resultListLogic supports mixed multi-source sorting with missing values anchored last", () => {
  const scenes: SceneRow[] = [
    makeScene({ scene_id: "c", file_size_remote: undefined }),
    makeScene({
      scene_id: "a",
      file_size_remote: 500,
      platform: "Sentinel-2",
      native_metadata: { properties: { cloud_cover: 15 } },
    }),
    makeScene({
      scene_id: "b",
      file_size_remote: 200,
      platform: "Landsat",
      native_metadata: { properties: { cloud_cover: 3 } },
    }),
  ];

  const mixedKeys = sortKeysFor("mixed", true, {
    hasOpticalKeys: true,
    hasSarKeys: true,
    hasSourceKey: true,
  });
  assert.deepEqual(
    mixedKeys.map((k) => k.key),
    ["date", "cloud", "relativeOrbit", "frame", "source", "size"]
  );

  const ascSize = sortScenes(scenes, "size", "asc");
  assert.deepEqual(ascSize.map((s) => s.scene_id), ["b", "a", "c"]);

  const descSize = sortScenes(scenes, "size", "desc");
  assert.deepEqual(descSize.map((s) => s.scene_id), ["a", "b", "c"]);

  const ascCloud = sortScenes(scenes, "cloud", "asc");
  assert.deepEqual(ascCloud.map((s) => s.scene_id), ["b", "a", "c"]);

  const ascSource = sortScenes(scenes, "source", "asc");
  assert.deepEqual(ascSource.map((s) => s.scene_id), ["b", "a", "c"]);
});

test("groupScenesByTrack merges adjacent frames along the same orbital track and isolates direction/mission", async () => {
  const { setCurrentLocale } = await import("../../i18n/index.ts");
  const {
    groupScenesByMode,
    groupScenesByTrack,
    sceneTrackGroupKey,
  } = await import("./resultGrouping.ts");

  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20261101_F019",
      file_name: "S1A_IW_SLC__1SDV_20261101.zip",
      dataset: "science.sentinel-1.standard.v1",
      orbit_direction: "ASCENDING",
      relative_orbit: 113,
      frame: 19,
    }),
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20261101_F020",
      file_name: "S1A_IW_SLC__1SDV_20261101_2.zip",
      dataset: "science.sentinel-1.standard.v1",
      orbit_direction: "ASCENDING",
      relative_orbit: 113,
      frame: 20,
    }),
    makeScene({
      scene_id: "S1B_IW_SLC__1SDV_20261020_F019",
      file_name: "S1B_IW_SLC__1SDV_20261020.zip",
      dataset: "science.sentinel-1.standard.v1",
      orbit_direction: "ASCENDING",
      relative_orbit: 113,
      frame: 19,
    }),
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20261102_DESC",
      file_name: "S1A_IW_SLC__1SDV_20261102.zip",
      dataset: "science.sentinel-1.standard.v1",
      orbit_direction: "DESCENDING",
      relative_orbit: 113,
      frame: 405,
    }),
    makeScene({
      scene_id: "NISAR_L1_PR_RSLC_20261101_T113",
      file_name: "NISAR_L1_PR_RSLC_20261101.h5",
      dataset: "science.nisar.l.rslc.provisional.v1",
      orbit_direction: "ASCENDING",
      relative_orbit: 113,
      frame: 19,
    }),
    makeScene({
      scene_id: "S1_NO_TRACK",
      file_name: "S1_NO_TRACK.zip",
      dataset: "science.sentinel-1.standard.v1",
      orbit_direction: "ASCENDING",
      relative_orbit: null,
      frame: null,
    }),
  ];

  assert.equal(groupScenesByMode(scenes, "flat"), null);

  const frameGroups = groupScenesByMode(scenes, "frame", { sortByStackSize: true })!;
  assert.equal(frameGroups.length, 5);

  setCurrentLocale("zh-CN");
  const trackGroupsZh = groupScenesByTrack(scenes, { sortByStackSize: true });
  assert.equal(trackGroupsZh.length, 4);
  assert.equal(trackGroupsZh[0].items.length, 3);
  assert.equal(trackGroupsZh[0].confirmed, true);
  assert.equal(trackGroupsZh[0].key, sceneTrackGroupKey(scenes[0]));
  assert.equal(trackGroupsZh[0].key, sceneTrackGroupKey(scenes[1]));
  assert.equal(trackGroupsZh[0].label, "Track 113 · 升轨 · F19/F20");
  const unconfirmedTrack = trackGroupsZh.find((g) => !g.confirmed);
  assert.ok(unconfirmedTrack);
  assert.equal(unconfirmedTrack.key, "unconfirmed-track:S1_NO_TRACK");

  setCurrentLocale("en");
  const trackGroupsEn = groupScenesByMode(scenes, "track", { sortByStackSize: true })!;
  assert.equal(trackGroupsEn[0].label, "Track 113 · Ascending · F19/F20");
  assert.equal(/[\u4e00-\u9fff]/.test(trackGroupsEn[0].label), false);

  setCurrentLocale("ja");
  const trackGroupsJa = groupScenesByMode(scenes, "track", { sortByStackSize: true })!;
  assert.equal(trackGroupsJa[0].label, "Track 113 · 上昇軌道 · F19/F20");

  setCurrentLocale("zh-CN");
});

test("group map visibility filter supports Eye toggle, Solo isolate/restore, and flat mode passthrough", async () => {
  const {
    EMPTY_GROUP_MAP_VISIBILITY,
    countHiddenGroupsOnMap,
    filterVisibleScenesForMap,
    groupScenesByMode,
    isGroupHiddenOnMap,
    toggleGroupMapSolo,
    toggleGroupMapVisibility,
  } = await import("./resultGrouping.ts");

  const scenes: SceneRow[] = [
    makeScene({
      scene_id: "s-t113-f19",
      dataset: "science.sentinel-1.standard.v1",
      orbit_direction: "ASCENDING",
      relative_orbit: 113,
      frame: 19,
    }),
    makeScene({
      scene_id: "s-t113-f20",
      dataset: "science.sentinel-1.standard.v1",
      orbit_direction: "ASCENDING",
      relative_orbit: 113,
      frame: 20,
    }),
    makeScene({
      scene_id: "s-t40-f405",
      dataset: "science.sentinel-1.standard.v1",
      orbit_direction: "DESCENDING",
      relative_orbit: 40,
      frame: 405,
    }),
  ];

  const trackGroups = groupScenesByMode(scenes, "track", { sortByStackSize: true })!;
  const allKeys = trackGroups.map((g) => g.key);
  assert.equal(allKeys.length, 2);
  const [t113Key, t40Key] = allKeys;

  assert.equal(countHiddenGroupsOnMap(EMPTY_GROUP_MAP_VISIBILITY, allKeys), 0);
  assert.equal(filterVisibleScenesForMap(scenes, "track", EMPTY_GROUP_MAP_VISIBILITY).length, 3);

  const afterHideT113 = toggleGroupMapVisibility(EMPTY_GROUP_MAP_VISIBILITY, t113Key, allKeys);
  assert.equal(isGroupHiddenOnMap(afterHideT113, t113Key), true);
  assert.equal(isGroupHiddenOnMap(afterHideT113, t40Key), false);
  assert.equal(countHiddenGroupsOnMap(afterHideT113, allKeys), 1);
  assert.deepEqual(
    filterVisibleScenesForMap(scenes, "track", afterHideT113).map((s) => s.scene_id),
    ["s-t40-f405"],
  );

  assert.equal(filterVisibleScenesForMap(scenes, "flat", afterHideT113).length, 3);

  const afterShowT113 = toggleGroupMapVisibility(afterHideT113, t113Key, allKeys);
  assert.equal(countHiddenGroupsOnMap(afterShowT113, allKeys), 0);
  assert.equal(filterVisibleScenesForMap(scenes, "track", afterShowT113).length, 3);

  const afterSoloT113 = toggleGroupMapSolo(EMPTY_GROUP_MAP_VISIBILITY, t113Key);
  assert.equal(afterSoloT113.soloGroupKey, t113Key);
  assert.equal(isGroupHiddenOnMap(afterSoloT113, t113Key), false);
  assert.equal(isGroupHiddenOnMap(afterSoloT113, t40Key), true);
  assert.equal(countHiddenGroupsOnMap(afterSoloT113, allKeys), 1);
  assert.deepEqual(
    filterVisibleScenesForMap(scenes, "track", afterSoloT113).map((s) => s.scene_id),
    ["s-t113-f19", "s-t113-f20"],
  );

  const afterEyeDuringSolo = toggleGroupMapVisibility(afterSoloT113, t40Key, allKeys);
  assert.equal(afterEyeDuringSolo.soloGroupKey, null);
  assert.equal(countHiddenGroupsOnMap(afterEyeDuringSolo, allKeys), 0);

  const afterExitSolo = toggleGroupMapSolo(afterSoloT113, t113Key);
  assert.equal(afterExitSolo.soloGroupKey, null);
  assert.equal(countHiddenGroupsOnMap(afterExitSolo, allKeys), 0);
});

test("groupScenesByMode track mode merges Landsat WRS-2 Path and Sentinel-2 Relative Orbit with Eye/Solo filtering", async () => {
  const {
    EMPTY_GROUP_MAP_VISIBILITY,
    filterVisibleScenesForMap,
    groupScenesByMode,
    toggleGroupMapSolo,
    toggleGroupMapVisibility,
  } = await import("./resultGrouping.ts");

  const landsatScenes = [
    makeScene({
      scene_id: "LC09_L2SP_123034_20260501_02_T1",
      file_name: "LC09_L2SP_123034_20260501_02_T1",
      dataset: "science.landsat.c2l2.v1",
      platform: "Landsat-9",
      native_metadata: { wrs_path: 123, wrs_row: 34 },
    }),
    makeScene({
      scene_id: "LC09_L2SP_123035_20260501_02_T1",
      file_name: "LC09_L2SP_123035_20260501_02_T1",
      dataset: "science.landsat.c2l2.v1",
      platform: "Landsat-9",
      native_metadata: { wrs_path: 123, wrs_row: 35 },
    }),
    makeScene({
      scene_id: "LC08_L2SP_124034_20260502_02_T1",
      file_name: "LC08_L2SP_124034_20260502_02_T1",
      dataset: "science.landsat.c2l2.v1",
      platform: "Landsat-8",
      native_metadata: { wrs_path: 124, wrs_row: 34 },
    }),
  ];

  const landsatGroups = groupScenesByMode(landsatScenes, "track", { sortByStackSize: true })!;
  assert.equal(landsatGroups.length, 2);
  assert.equal(landsatGroups[0]!.key, "WRS-PATH:123");
  assert.equal(landsatGroups[0]!.items.length, 2);
  assert.equal(landsatGroups[0]!.label, "WRS-2 Path 123 · R034/R035");
  assert.equal(landsatGroups[1]!.key, "WRS-PATH:124");
  assert.equal(landsatGroups[1]!.items.length, 1);

  const landsatKeys = landsatGroups.map((g) => g.key);
  const landsatHidden = toggleGroupMapVisibility(EMPTY_GROUP_MAP_VISIBILITY, "WRS-PATH:123", landsatKeys);
  assert.deepEqual(
    filterVisibleScenesForMap(landsatScenes, "track", landsatHidden).map((s) => s.scene_id),
    ["LC08_L2SP_124034_20260502_02_T1"],
  );
  const landsatSolo = toggleGroupMapSolo(EMPTY_GROUP_MAP_VISIBILITY, "WRS-PATH:123");
  assert.deepEqual(
    filterVisibleScenesForMap(landsatScenes, "track", landsatSolo).map((s) => s.scene_id),
    ["LC09_L2SP_123034_20260501_02_T1", "LC09_L2SP_123035_20260501_02_T1"],
  );

  const s2Scenes = [
    makeScene({
      scene_id: "S2A_MSIL2A_20260501T032541_N0511_R104_T47SQV_20260501",
      file_name: "S2A_MSIL2A_20260501T032541_N0511_R104_T47SQV_20260501.SAFE",
      dataset: "science.sentinel-2.l2a.v1",
      platform: "Sentinel-2A",
    }),
    makeScene({
      scene_id: "S2B_MSIL2A_20260506T032539_N0511_R104_T47SQU_20260506",
      file_name: "S2B_MSIL2A_20260506T032539_N0511_R104_T47SQU_20260506.SAFE",
      dataset: "science.sentinel-2.l2a.v1",
      platform: "Sentinel-2B",
    }),
    makeScene({
      scene_id: "S2A_MSIL2A_20260504T033541_N0511_R061_T47SQV_20260504",
      file_name: "S2A_MSIL2A_20260504T033541_N0511_R061_T47SQV_20260504.SAFE",
      dataset: "science.sentinel-2.l2a.v1",
      platform: "Sentinel-2A",
    }),
  ];

  const s2Groups = groupScenesByMode(s2Scenes, "track", { sortByStackSize: true })!;
  assert.equal(s2Groups.length, 2);
  assert.equal(s2Groups[0]!.key, "S2-TRACK:104");
  assert.equal(s2Groups[0]!.items.length, 2);
  assert.equal(s2Groups[0]!.label, "Track 104 · T47SQU/T47SQV");
  assert.equal(s2Groups[1]!.key, "S2-TRACK:61");
  assert.equal(s2Groups[1]!.items.length, 1);

  const s2Keys = s2Groups.map((g) => g.key);
  const s2Hidden = toggleGroupMapVisibility(EMPTY_GROUP_MAP_VISIBILITY, "S2-TRACK:104", s2Keys);
  assert.deepEqual(
    filterVisibleScenesForMap(s2Scenes, "track", s2Hidden).map((s) => s.scene_id),
    ["S2A_MSIL2A_20260504T033541_N0511_R061_T47SQV_20260504"],
  );
  const s2Solo = toggleGroupMapSolo(EMPTY_GROUP_MAP_VISIBILITY, "S2-TRACK:104");
  assert.deepEqual(
    filterVisibleScenesForMap(s2Scenes, "track", s2Solo).map((s) => s.scene_id),
    [
      "S2A_MSIL2A_20260501T032541_N0511_R104_T47SQV_20260501",
      "S2B_MSIL2A_20260506T032539_N0511_R104_T47SQU_20260506",
    ],
  );
});

test("resolveResultListCapabilities enables track grouping for SAR, Landsat, Sentinel-2, and track-bearing HLS", async () => {
  const { resolveResultListCapabilities } = await import("./resultListContract.ts");

  const sarCaps = resolveResultListCapabilities({
    resourceId: "science.sentinel-1.standard.v1",
    sourceFamily: "sar",
    scenes: [
      makeScene({
        scene_id: "s1",
        orbit_direction: "ASCENDING",
        relative_orbit: 113,
        frame: 19,
      }),
    ],
  });
  assert.equal(sarCaps.supportsStackGrouping, true);
  assert.equal(sarCaps.supportsTrackGrouping, true);

  const s2Caps = resolveResultListCapabilities({
    resourceId: "science.sentinel-2.l2a.v1",
    sourceFamily: "optical",
    scenes: [
      makeScene({
        scene_id: "S2A_MSIL2A_20261102T030000_N0511_R032_T50SNA_20261102",
        file_name: "S2A_MSIL2A_20261102T030000_N0511_R032_T50SNA_20261102.SAFE",
      }),
    ],
  });
  assert.equal(s2Caps.supportsStackGrouping, true);
  assert.equal(s2Caps.supportsTrackGrouping, true);

  const landsatCaps = resolveResultListCapabilities({
    resourceId: "science.landsat.c2l2.v1",
    sourceFamily: "optical",
    scenes: [
      makeScene({
        scene_id: "LC09_L2SP_123034_20261102_02_T1",
        file_name: "LC09_L2SP_123034_20261102_02_T1",
        native_metadata: { wrs_path: 123, wrs_row: 34 },
      }),
    ],
  });
  assert.equal(landsatCaps.supportsStackGrouping, true);
  assert.equal(landsatCaps.supportsTrackGrouping, true);

  const hlsNoTrackCaps = resolveResultListCapabilities({
    resourceId: "science.hls.v1",
    sourceFamily: "optical",
    scenes: [
      makeScene({
        scene_id: "HLS.S30.T50SNA.2026306T030000.v2.0",
        file_name: "HLS.S30.T50SNA.2026306T030000.v2.0",
      }),
    ],
  });
  assert.equal(hlsNoTrackCaps.supportsStackGrouping, true);
  assert.equal(hlsNoTrackCaps.supportsTrackGrouping, false);

  const hlsWithTrackCaps = resolveResultListCapabilities({
    resourceId: "science.hls.v1",
    sourceFamily: "optical",
    scenes: [
      makeScene({
        scene_id: "HLS.L30.T50SNA.2026306T030000.v2.0",
        file_name: "HLS.L30.T50SNA.2026306T030000.v2.0",
        native_metadata: { wrs_path: 123, wrs_row: 34 },
      }),
    ],
  });
  assert.equal(hlsWithTrackCaps.supportsStackGrouping, true);
  assert.equal(hlsWithTrackCaps.supportsTrackGrouping, true);

  const demCaps = resolveResultListCapabilities({
    resourceId: "dem.copernicus.glo30.v1",
    sourceFamily: "dem",
    scenes: [],
  });
  assert.equal(demCaps.supportsStackGrouping, false);
  assert.equal(demCaps.supportsTrackGrouping, false);

  const swathCaps = resolveResultListCapabilities({
    resourceId: "science.modis.ndvi.v1",
    sourceFamily: "optical",
    scenes: [],
  });
  assert.equal(swathCaps.supportsStackGrouping, false);
  assert.equal(swathCaps.supportsTrackGrouping, false);
});

test("filterStackScenesByVisibleMap and resolveMixedGroupingCapabilities preserve SSOT invariants", async () => {
  const { filterStackScenesByVisibleMap } = await import("./resultGrouping.ts");
  const { mapIdentityOf } = await import("./mapLinkLogic.ts");
  const { resolveMixedGroupingCapabilities } = await import("./resultListContract.ts");

  const s1a = makeScene({
    scene_id: "s1-a",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "ASCENDING",
    absolute_orbit: 1,
    relative_orbit: 113,
    path: 113,
    frame: 19,
  });
  const s1b = makeScene({
    scene_id: "s1-b",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "ASCENDING",
    absolute_orbit: 2,
    relative_orbit: 113,
    path: 113,
    frame: 19,
  });
  const s1c = makeScene({
    scene_id: "s1-c",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "ASCENDING",
    absolute_orbit: 3,
    relative_orbit: 113,
    path: 113,
    frame: 20,
  });
  assert.deepEqual(filterStackScenesByVisibleMap([s1a], new Set([mapIdentityOf(s1a)])), []);
  assert.deepEqual(filterStackScenesByVisibleMap([s1a, s1b, s1c], new Set([mapIdentityOf(s1a)])), []);
  assert.deepEqual(
    filterStackScenesByVisibleMap(
      [s1a, s1b, s1c],
      new Set([mapIdentityOf(s1a), mapIdentityOf(s1c)])
    ).map((s) => s.scene_id),
    ["s1-a", "s1-c"]
  );

  // Mixed empty -> enabled
  assert.deepEqual(resolveMixedGroupingCapabilities([]), {
    supportsStackGrouping: true,
    supportsTrackGrouping: true,
  });

  // Mixed S1 GRD (no spatial stack key) -> disabled
  const grd = makeScene({
    scene_id: "S1A_IW_GRDH_1SDV_20261201T100000",
    relative_orbit: null,
    path: null,
    frame: null,
  });
  assert.deepEqual(
    resolveMixedGroupingCapabilities([grd], () => "science.aws.sentinel-1-grd.v1"),
    { supportsStackGrouping: false, supportsTrackGrouping: false }
  );

  // Mixed HLS without track metadata -> flat | frame only
  const hls = makeScene({
    scene_id: "HLS.L30.T50SNA.2026306T030000.v2.0",
    file_name: "HLS.L30.T50SNA.2026306T030000.v2.0",
    relative_orbit: null,
    path: null,
    frame: null,
  });
  assert.deepEqual(
    resolveMixedGroupingCapabilities([hls], () => "science.hls.v1"),
    { supportsStackGrouping: true, supportsTrackGrouping: false }
  );

  // Mixed SAR + ECOSTRESS -> both enabled
  const eco = makeScene({
    scene_id: "ECOv002_L2T_LSTE_35601_003_50SNA",
    relative_orbit: null,
    path: null,
    frame: null,
  });
  assert.deepEqual(
    resolveMixedGroupingCapabilities([eco, s1a], (sc) =>
      sc.scene_id.startsWith("ECO") ? "science.nasa.ecostress.l2t.v1" : "sar.sentinel1.slc.v1"
    ),
    { supportsStackGrouping: true, supportsTrackGrouping: true }
  );

  // Partial SceneRow without legacy string fields must not throw and must match canonical mapIdentityOf
  const partialRow = {
    scene_id: "S1A_PARTIAL_001",
    acquisition_datetime: "2026-12-01T00:00:00Z",
    relative_orbit: 113,
    path: 113,
    frame: 19,
  } as SceneRow;
  assert.equal(mapIdentityOf(partialRow), "ASF::SENTINEL-1::S1A_PARTIAL_001");
  assert.deepEqual(
    filterStackScenesByVisibleMap([partialRow, s1a], new Set([mapIdentityOf(partialRow), mapIdentityOf(s1a)])).map(
      (s) => s.scene_id
    ),
    ["S1A_PARTIAL_001", "s1-a"]
  );
});
