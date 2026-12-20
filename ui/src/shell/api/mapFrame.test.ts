import test from "node:test";
import assert from "node:assert/strict";
import {
  formatMapFrameSceneCount,
  MAP_FRAME_VIEWS,
  normalizeMapFrameView,
  resolveMapFrameStatus,
} from "./mapFrame.ts";

test("mapFrame: view normalization accepts 2d/3d aliases and defaults to 2d", () => {
  assert.deepEqual([...MAP_FRAME_VIEWS], ["2d", "3d"]);
  assert.equal(normalizeMapFrameView("2d"), "2d");
  assert.equal(normalizeMapFrameView("3d"), "3d");
  assert.equal(normalizeMapFrameView("globe"), "3d");
  assert.equal(normalizeMapFrameView(true), "3d");
  assert.equal(normalizeMapFrameView("bogus"), "2d");
  assert.equal(normalizeMapFrameView(null), "2d");
});

test("mapFrame: status summarizes scenes, datasets, AOI and workbench sync payload", () => {
  const batches = [
    { batchId: "b-s1", resourceId: "asf_sentinel1", scenes: [{}, {}, {}], totalCount: 3 },
    { batchId: "b-nisar", resourceId: "nisar", scenes: [{}], totalCount: 20 },
    { batchId: "b-s2", resourceId: "copernicus.sentinel2", scenes: [{}], totalCount: 1 },
  ];
  const status = resolveMapFrameStatus({
    view: "3d",
    hasAoi: true,
    scenesShown: 5,
    totalCount: 24,
    batches,
    activeFilter: "b-nisar",
    activeBatchId: "b-nisar",
    activeResourceId: "nisar",
    shortNameForBatch: (b) =>
      b.resourceId === "asf_sentinel1" ? "Sentinel-1 SAR" : b.resourceId === "nisar" ? "NISAR" : "Sentinel-2",
  });
  assert.equal(status.view, "3d");
  assert.equal(status.shownScenes, 5);
  assert.equal(status.totalScenes, 24);
  assert.equal(status.hasAoi, true);
  assert.deepEqual(
    status.datasets.map((d) => [d.batchId, d.label, d.count, d.active]),
    [
      ["b-s1", "Sentinel-1 SAR", 3, false],
      ["b-nisar", "NISAR", 20, true],
      ["b-s2", "Sentinel-2", 1, false],
    ],
  );
  assert.deepEqual(status.workbenchSync, {
    resourceId: "nisar",
    batchId: "b-nisar",
    sceneCount: 5,
    datasetCount: 3,
  });
});

test("mapFrame: total falls back to sum of batches when totalCount is missing", () => {
  const status = resolveMapFrameStatus({
    view: "2d",
    hasAoi: false,
    scenesShown: 2,
    totalCount: null,
    batches: [
      { batchId: "a", resourceId: "r1", scenes: [{}], totalCount: 4 },
      { batchId: "b", resourceId: "r2", scenes: [{}, {}], totalCount: 1 },
    ],
    activeFilter: "all",
    shortNameForBatch: (b) => b.batchId,
  });
  // Per batch count = max(totalCount, loaded scenes): max(4,1) + max(1,2) = 6.
  assert.equal(status.totalScenes, 6);
  assert.equal(status.workbenchSync.batchId, null);
  assert.equal(status.workbenchSync.resourceId, null);
  assert.ok(status.datasets.every((d) => !d.active));
});

test("mapFrame: scene count label shows total only, or shown/total when truncated", () => {
  assert.equal(formatMapFrameSceneCount(250, 250), "250");
  assert.equal(formatMapFrameSceneCount(5, 250), "5/250");
  assert.equal(formatMapFrameSceneCount(0, 0), "0");
  assert.equal(formatMapFrameSceneCount(7, null), "7");
  assert.equal(formatMapFrameSceneCount(0, null), "0");
});