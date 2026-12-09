import assert from "node:assert/strict";
import test from "node:test";
import type { SceneRow } from "../src/lib/bridge";
import {
  executeStandaloneGacosRequest,
  extractGacosDatesAndUtcFromScenes,
  mergeGacosDatesText,
} from "../src/lib/companionGacosFlow";

function makeScene(overrides: Partial<SceneRow> & { scene_id: string }): SceneRow {
  return {
    acquisition_datetime: "2024-05-01T10:15:30Z",
    footprint_bbox: [114.0, 30.0, 115.0, 31.0],
    ...overrides,
  };
}

test("extractGacosDatesAndUtcFromScenes prefers checked scenes, deduplicates and sorts YYYYMMDD + median UTC time", () => {
  const s1Scenes: SceneRow[] = [
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20240513T101600_20240513T101630_001",
      acquisition_datetime: "2024-05-13T10:16:00Z",
    }),
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20240501T101400_20240501T101430_002",
      acquisition_datetime: "2024-05-01T10:14:00Z",
    }),
    makeScene({
      scene_id: "S1A_IW_SLC__1SDV_20240525T101500_20240525T101530_003",
      acquisition_datetime: "2024-05-25T10:15:00Z",
    }),
  ];

  // With checked scenes -> uses only checked scenes
  const checkedOnly = extractGacosDatesAndUtcFromScenes(s1Scenes, [
    "S1A_IW_SLC__1SDV_20240513T101600_20240513T101630_001",
    "S1A_IW_SLC__1SDV_20240501T101400_20240501T101430_002",
  ]);
  assert.deepEqual(checkedOnly.dates, ["20240501", "20240513"]);
  assert.equal(checkedOnly.usedCheckedOnly, true);
  assert.equal(checkedOnly.sceneCount, 2);
  assert.equal(checkedOnly.utcHour, 10);
  assert.equal(checkedOnly.utcMinute, 14);

  // Without checked scenes -> uses all loaded scenes
  const allLoaded = extractGacosDatesAndUtcFromScenes(s1Scenes, []);
  assert.deepEqual(allLoaded.dates, ["20240501", "20240513", "20240525"]);
  assert.equal(allLoaded.usedCheckedOnly, false);
  assert.equal(allLoaded.sceneCount, 3);
  assert.equal(allLoaded.utcHour, 10);
  assert.equal(allLoaded.utcMinute, 15);
});

test("extractGacosDatesAndUtcFromScenes supports Sentinel-1 Burst scenes and filename timestamp fallback", () => {
  const burstScenes: SceneRow[] = [
    makeScene({
      scene_id: "S1_123456_IW1_20240606T223512_VV_0001-BURST",
      acquisition_datetime: undefined,
    }),
    makeScene({
      scene_id: "S1_123456_IW2_20240606T223514_VV_0002-BURST",
      acquisition_datetime: "2024-06-06T22:35:14Z",
    }),
    makeScene({
      scene_id: "S1_123456_IW1_20240618T223520_VV_0003-BURST",
      acquisition_datetime: "2024-06-18T22:35:20Z",
    }),
  ];

  const extracted = extractGacosDatesAndUtcFromScenes(burstScenes);
  assert.deepEqual(extracted.dates, ["20240606", "20240618"]);
  assert.equal(extracted.utcHour, 22);
  assert.equal(extracted.utcMinute, 35);
  assert.equal(extracted.usedCheckedOnly, false);
  assert.equal(extracted.sceneCount, 3);
});

test("mergeGacosDatesText deduplicates and sorts dates cleanly", () => {
  const merged = mergeGacosDatesText("20240513\n20240501", ["20240513", "20240419", "invalid"]);
  assert.equal(merged, "20240419\n20240501\n20240513");
});

test("executeStandaloneGacosRequest rejects empty dates and never fabricates from startDate/endDate", async () => {
  const resWithEmpty = await executeStandaloneGacosRequest({
    outputRoot: ".",
    manualDatesText: "",
    startDate: "2026-09-09",
    endDate: "2026-12-09",
    utcHour: 10,
    utcMinute: 0,
    studyAreaBbox: { west: 114, south: 30, east: 115, north: 31, crs: "EPSG:4326" },
  });
  assert.equal(resWithEmpty.ok, false);

  const resWithOmitted = await executeStandaloneGacosRequest({
    outputRoot: ".",
    startDate: "2026-09-09",
    endDate: "2026-12-09",
    utcHour: 10,
    utcMinute: 0,
    studyAreaBbox: { west: 114, south: 30, east: 115, north: 31, crs: "EPSG:4326" },
  });
  assert.equal(resWithOmitted.ok, false);
});
