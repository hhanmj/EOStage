import assert from "node:assert/strict";
import test from "node:test";
import type { SceneRow } from "../src/lib/bridge";
import {
  executeStandaloneGacosRequest,
  extractGacosDatesAndUtcFromScenes,
  mergeGacosDatesText,
  resolveFullSentinel1BatchForGacos,
  resolveSelectedSentinel1ScenesForGacos,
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

test("extractGacosDatesAndUtcFromScenes converts non-Z ISO offsets to UTC and handles compact YYYYMMDD / YYYYMMDDTHHMMSS", () => {
  const scenes: SceneRow[] = [
    // 2024-05-02 01:30+08:00 -> 2024-05-01 17:30 UTC (crosses midnight!)
    makeScene({
      scene_id: "scene-plus8",
      acquisition_datetime: "2024-05-02T01:30:00+08:00",
    }),
    // Space separator + -05:00 -> 2024-05-10 23:00-05:00 -> 2024-05-11 04:00 UTC
    makeScene({
      scene_id: "scene-minus5",
      acquisition_datetime: "2024-05-10 23:00:00-05:00",
    }),
    // Compact YYYYMMDDTHHMMSS+0800 -> 20240520T021500+0800 -> 20240519 18:15 UTC
    makeScene({
      scene_id: "scene-compact-iso",
      acquisition_datetime: "20240520T021500+0800",
    }),
    // Pure compact YYYYMMDD
    makeScene({
      scene_id: "scene-compact-date-only",
      acquisition_datetime: "20240525",
    }),
  ];

  const extracted = extractGacosDatesAndUtcFromScenes(scenes);
  assert.deepEqual(extracted.dates, ["20240501", "20240511", "20240519", "20240525"]);
  // Sorted minutes: 04:00 (240), 17:30 (1050), 18:15 (1095) -> median is 17:30 UTC
  assert.equal(extracted.utcHour, 17);
  assert.equal(extracted.utcMinute, 30);
});

test("resolveSelectedSentinel1ScenesForGacos includes off-page checked scenes and respects allMatchingSelected/excludedSceneIds", () => {
  const page1: SceneRow[] = [
    makeScene({ scene_id: "s1-p1-a", acquisition_datetime: "2024-05-01T10:00:00Z" }),
    makeScene({ scene_id: "s1-p1-b", acquisition_datetime: "2024-05-13T10:00:00Z" }),
  ];
  const offPageChecked = new Map<string, SceneRow>([
    ["s1-p2-c", makeScene({ scene_id: "s1-p2-c", acquisition_datetime: "2024-05-25T10:00:00Z" })],
  ]);

  // Checked across pages (p1-a + off-page p2-c)
  const resolvedChecked = resolveSelectedSentinel1ScenesForGacos({
    scenes: page1,
    checkedScenesMap: offPageChecked,
    checkedSceneIds: new Set(["s1-p1-a", "s1-p2-c"]),
    allMatchingSelected: false,
    excludedSceneIds: new Set(),
  });
  const extractedChecked = extractGacosDatesAndUtcFromScenes(
    resolvedChecked.scenes,
    resolvedChecked.checkedIds
  );
  assert.deepEqual(extractedChecked.dates, ["20240501", "20240525"]);
  assert.equal(extractedChecked.usedCheckedOnly, true);

  // allMatchingSelected with s1-p1-b excluded
  const resolvedAll = resolveSelectedSentinel1ScenesForGacos({
    scenes: page1,
    checkedScenesMap: offPageChecked,
    checkedSceneIds: new Set(),
    allMatchingSelected: true,
    excludedSceneIds: new Set(["s1-p1-b"]),
  });
  const extractedAll = extractGacosDatesAndUtcFromScenes(
    resolvedAll.scenes,
    resolvedAll.checkedIds
  );
  assert.deepEqual(extractedAll.dates, ["20240501", "20240525"]);
});

test("resolveFullSentinel1BatchForGacos pages all unloaded pages for allMatchingSelected, applies excludedSceneIds, and aborts when stale", async () => {
  const page0: SceneRow[] = [
    makeScene({ scene_id: "s1-p0-1", acquisition_datetime: "2024-05-01T10:14:00Z" }),
    makeScene({ scene_id: "s1-p0-2-excl", acquisition_datetime: "2024-05-07T10:14:00Z" }),
  ];
  const page1: SceneRow[] = [
    makeScene({ scene_id: "s1-p1-1", acquisition_datetime: "2024-05-13T10:15:00Z" }),
    makeScene({ scene_id: "s1-p1-2", acquisition_datetime: "2024-05-19T10:15:00Z" }),
  ];
  const page2: SceneRow[] = [
    makeScene({
      scene_id: "S1_999999_IW1_20240525T101600_VV_0001-BURST",
      acquisition_datetime: undefined,
      product_key: "burst-key-excl",
    }),
    makeScene({
      scene_id: "S1_999999_IW2_20240606T101600_VV_0002-BURST",
      acquisition_datetime: "2024-06-06T10:16:00Z",
    }),
  ];

  const fetchedPages: number[] = [];
  const resolved = await resolveFullSentinel1BatchForGacos({
    scenes: page0,
    checkedScenesMap: new Map(),
    checkedSceneIds: new Set(),
    allMatchingSelected: true,
    excludedSceneIds: new Set(["s1-p0-2-excl", "burst-key-excl"]),
    batchId: "batch-s1-multipage",
    batchRevision: 3,
    totalCount: 6,
    loadedCount: 2,
    pageSize: 2,
    fetchBatchPage: async (batchId, revision, page) => {
      assert.equal(batchId, "batch-s1-multipage");
      assert.equal(revision, 3);
      fetchedPages.push(page);
      if (page === 1) return { total_count: 6, scenes: page1 };
      if (page === 2) return { total_count: 6, scenes: page2 };
      throw new Error(`Unexpected page ${page}`);
    },
  });

  assert.equal(resolved.aborted, false);
  assert.deepEqual(fetchedPages, [1, 2]);
  assert.equal(resolved.checkedIds, null);
  assert.deepEqual(
    resolved.scenes.map((s) => s.scene_id),
    ["s1-p0-1", "s1-p1-1", "s1-p1-2", "S1_999999_IW2_20240606T101600_VV_0002-BURST"]
  );

  const extracted = extractGacosDatesAndUtcFromScenes(resolved.scenes, resolved.checkedIds);
  assert.deepEqual(extracted.dates, ["20240501", "20240513", "20240519", "20240606"]);
  assert.equal(extracted.utcHour, 10);
  assert.equal(extracted.utcMinute, 15);

  // Stale/aborted invocation stops before fetching page 2
  let current = true;
  const abortedPages: number[] = [];
  const abortedRes = await resolveFullSentinel1BatchForGacos({
    scenes: page0,
    allMatchingSelected: true,
    excludedSceneIds: new Set(),
    batchId: "batch-s1-multipage",
    batchRevision: 3,
    totalCount: 6,
    loadedCount: 2,
    pageSize: 2,
    isCurrent: () => current,
    fetchBatchPage: async (_batchId, _revision, page) => {
      abortedPages.push(page);
      current = false;
      return { total_count: 6, scenes: page1 };
    },
  });
  assert.equal(abortedRes.aborted, true);
  assert.deepEqual(abortedPages, [1]);
  assert.deepEqual(abortedRes.scenes, []);
});
