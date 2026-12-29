import assert from "node:assert/strict";
import test from "node:test";
import type { Bbox, SceneRow } from "./bridge.ts";
import {
  MAX_RESULT_BATCH_VIEW_STATES,
  MULTI_SOURCE_BATCH_COLORS,
  clearResultBatchViewStateStoreForTest,
  copyResultBatchViewState,
  getMultiSourceBatchColor,
  getResultBatchViewState,
  getResultBatchViewStateStoreSize,
  peekResultBatchViewState,
  removeResultBatchViewState,
  setResultBatchCheckedIds,
  setResultBatchCollapsedKeys,
  setResultBatchFilterText,
  setResultBatchGroupMode,
  setResultBatchScrollTop,
  setResultBatchSort,
} from "./resultBatchViewStateStore.ts";
import {
  bboxesIntersect,
  buildWorkbenchSelectionSignature,
  computeManualWorkbenchHandoffAvailability,
  computeSmartWorkbenchReferenceState,
  geometriesOrBboxesIntersect,
  resolveAllAgentReverseSyncBatches,
} from "../shell/api/workbenchAgentHandoff.ts";

function makeScene(id: string, platform: string, productType: string, day: string): SceneRow {
  return {
    scene_id: id,
    file_name: `${id}.zip`,
    platform,
    product_type: productType,
    orbit_direction: "ASCENDING",
    relative_orbit: 113,
    path: 113,
    frame: 19,
    acquisition_datetime: `${day}T10:00:00Z`,
    footprint_bbox: { west: 114.0, south: 30.2, east: 114.6, north: 30.8, crs: "EPSG:4326" },
  };
}

test.beforeEach(() => {
  clearResultBatchViewStateStoreForTest();
});

test("resultBatchViewStateStore isolates per-batch view state cleanly", () => {
  setResultBatchGroupMode("b-s1", "track");
  setResultBatchCollapsedKeys("b-s1", ["track:asc:113"]);
  setResultBatchSort("b-s1", "size", "asc");
  setResultBatchCheckedIds("b-s1", ["s1-1", "s1-2", "s1-3", "s1-4", "s1-5"]);
  setResultBatchScrollTop("b-s1", 420);
  setResultBatchFilterText("b-s1", "IW");

  setResultBatchGroupMode("b-nisar", "frame");
  setResultBatchCollapsedKeys("b-nisar", []);
  setResultBatchCheckedIds("b-nisar", ["n-1"]);

  const s1 = getResultBatchViewState("b-s1");
  assert.deepEqual(s1, {
    groupMode: "track",
    sortBy: "size",
    sortDir: "asc",
    collapsedGroupKeys: ["track:asc:113"],
    filterText: "IW",
    scrollTop: 420,
    checkedSceneIds: ["s1-1", "s1-2", "s1-3", "s1-4", "s1-5"],
    userToggledGroups: true,
  });

  const nisar = getResultBatchViewState("b-nisar");
  assert.equal(nisar?.groupMode, "frame");
  assert.deepEqual(nisar?.collapsedGroupKeys, []);
  assert.deepEqual(nisar?.checkedSceneIds, ["n-1"]);
  assert.equal(nisar?.scrollTop, undefined);
});

test("resultBatchViewStateStore copies state to new adopted batchId and enforces LRU cap", () => {
  setResultBatchGroupMode("agent-b1", "track");
  setResultBatchCollapsedKeys("agent-b1", ["track:desc:40"]);
  setResultBatchScrollTop("agent-b1", 180);
  setResultBatchCheckedIds("agent-b1", ["s-a", "s-b"]);

  copyResultBatchViewState("agent-b1", "wb-adopted-1");
  const copied = peekResultBatchViewState("wb-adopted-1");
  assert.equal(copied?.groupMode, "track");
  assert.deepEqual(copied?.collapsedGroupKeys, ["track:desc:40"]);
  assert.equal(copied?.scrollTop, 180);
  assert.deepEqual(copied?.checkedSceneIds, ["s-a", "s-b"]);

  clearResultBatchViewStateStoreForTest();
  for (let i = 0; i < MAX_RESULT_BATCH_VIEW_STATES + 10; i++) {
    setResultBatchGroupMode(`batch-${i}`, "frame");
  }
  assert.equal(getResultBatchViewStateStoreSize(), MAX_RESULT_BATCH_VIEW_STATES);
  // Oldest 10 entries evicted
  assert.equal(peekResultBatchViewState("batch-0"), null);
  assert.equal(peekResultBatchViewState("batch-9"), null);
  assert.equal(peekResultBatchViewState("batch-10")?.groupMode, "frame");

  // Promote batch-10 via get, then add one more so batch-11 gets evicted instead
  assert.equal(getResultBatchViewState("batch-10")?.groupMode, "frame");
  setResultBatchGroupMode("batch-overflow", "track");
  assert.equal(peekResultBatchViewState("batch-10")?.groupMode, "frame");
  assert.equal(peekResultBatchViewState("batch-11"), null);
});

test("getMultiSourceBatchColor is deterministic, wraps cleanly, and never collides with Asc blue / Desc orange / Optical purple", () => {
  assert.equal(getMultiSourceBatchColor(0), MULTI_SOURCE_BATCH_COLORS[0]);
  assert.equal(getMultiSourceBatchColor(1), MULTI_SOURCE_BATCH_COLORS[1]);
  assert.equal(
    getMultiSourceBatchColor(MULTI_SOURCE_BATCH_COLORS.length),
    MULTI_SOURCE_BATCH_COLORS[0],
  );
  assert.equal(getMultiSourceBatchColor(-1), MULTI_SOURCE_BATCH_COLORS[MULTI_SOURCE_BATCH_COLORS.length - 1]);

  const forbiddenSemanticColors = new Set([
    "#2563eb", // Ascending blue-600
    "#3b82f6", // Ascending blue-500
    "#ea580c", // Descending orange-600
    "#f97316", // Descending orange-500
    "#8b5cf6", // Optical violet-500
    "#7c3aed", // Optical violet-600
  ]);
  for (const hex of MULTI_SOURCE_BATCH_COLORS) {
    assert.equal(
      forbiddenSemanticColors.has(hex.toLowerCase()),
      false,
      `Overlay color ${hex} must never collide with native Asc/Desc/Optical semantic colors`,
    );
  }
});

test("resolveAllAgentReverseSyncBatches keeps all non-empty heterogeneous batches and drops 0-scene placeholder", () => {
  const s1Scene = makeScene("S1A_IW_SLC__1SDV_001", "Sentinel-1A", "SLC", "2026-01-10");
  const nisarScene = makeScene("NISAR_L1_PR_RSLC_001", "NISAR", "RSLC", "2026-02-01");

  const resolved = resolveAllAgentReverseSyncBatches({
    sessionId: "sess-1",
    batches: [
      {
        batchId: "b-empty",
        resourceId: "science.landsat.c2-l2.v1",
        revision: 0,
        scenes: [],
        totalCount: 0,
        updatedAtMs: 1,
      },
      {
        batchId: "b-s1",
        resourceId: "sar.sentinel1.slc.v1",
        revision: 2,
        scenes: [s1Scene],
        totalCount: 120,
        updatedAtMs: 2,
      },
      {
        batchId: "b-nisar",
        resourceId: "science.nisar.l.rslc.provisional.v1",
        revision: 1,
        scenes: [nisarScene],
        totalCount: 30,
        updatedAtMs: 3,
      },
    ],
    targetBatchId: "b-s1",
  });

  assert.equal(resolved.batches.length, 2);
  assert.equal(resolved.activeBatchId, "b-s1");
  assert.equal(resolved.batches[0].batchId, "b-s1");
  assert.equal(resolved.batches[0].resourceId, "science.sentinel-1.standard.v1");
  assert.equal(resolved.batches[0].color, MULTI_SOURCE_BATCH_COLORS[0]);
  assert.equal(resolved.batches[0].totalCount, 120);
  assert.equal(resolved.batches[0].visible, true);

  assert.equal(resolved.batches[1].batchId, "b-nisar");
  assert.equal(resolved.batches[1].resourceId, "science.nisar.l.rslc.provisional.v1");
  assert.equal(resolved.batches[1].color, MULTI_SOURCE_BATCH_COLORS[1]);
  assert.equal(resolved.batches[1].totalCount, 30);
  assert.equal(resolved.batches[1].searchParams.nisarProductLevel, "RSLC");
});

const WUHAN_AOI: Bbox = { west: 113.7, south: 29.9, east: 115.1, north: 31.3, crs: "EPSG:4326" };
const HEFEI_AOI: Bbox = { west: 116.7, south: 31.1, east: 117.9, north: 32.5, crs: "EPSG:4326" };
const WUHAN_SUB_AOI: Bbox = { west: 114.1, south: 30.3, east: 114.7, north: 30.9, crs: "EPSG:4326" };

test("bboxesIntersect and smart workbench reference visibility rules", () => {
  assert.equal(bboxesIntersect(WUHAN_AOI, WUHAN_SUB_AOI), true);
  assert.equal(bboxesIntersect(WUHAN_AOI, HEFEI_AOI), false);
  assert.equal(buildWorkbenchSelectionSignature(["b", "a", "b"]), "a\0b");

  const emptyAvail = computeManualWorkbenchHandoffAvailability({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1",
    loadedCount: 0,
    totalCount: 0,
    selectedCount: 0,
  });
  const avail = computeManualWorkbenchHandoffAvailability({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1",
    loadedCount: 12,
    totalCount: 12,
    selectedCount: 3,
  });

  // 1. Empty workbench -> hidden
  assert.deepEqual(
    computeSmartWorkbenchReferenceState({
      availability: emptyAvail,
      workbenchBatchIds: [],
      workbenchSelectionSignature: "",
      workbenchAoi: WUHAN_AOI,
      isNewEmptyConversation: true,
      conversationAoi: null,
      conversationKnownBatchIds: new Set(),
      conversationKnownReferenceKeys: new Set(),
      hasActiveHandoffChip: false,
    }).visible,
    false,
  );

  // 2. New empty conversation with workbench results -> shown ("recent")
  const newChat = computeSmartWorkbenchReferenceState({
    availability: avail,
    workbenchBatchIds: ["wb-1"],
    workbenchSelectionSignature: "",
    workbenchAoi: WUHAN_AOI,
    isNewEmptyConversation: true,
    conversationAoi: null,
    conversationKnownBatchIds: new Set(),
    conversationKnownReferenceKeys: new Set(),
    hasActiveHandoffChip: false,
  });
  assert.equal(newChat.visible, true);
  assert.equal(newChat.mode, "recent");

  // 3. Once attached -> hidden automatically
  const attached = computeSmartWorkbenchReferenceState({
    availability: avail,
    workbenchBatchIds: ["wb-1"],
    workbenchSelectionSignature: "",
    workbenchAoi: WUHAN_AOI,
    isNewEmptyConversation: true,
    conversationAoi: null,
    conversationKnownBatchIds: new Set(),
    conversationKnownReferenceKeys: new Set(),
    hasActiveHandoffChip: true,
  });
  assert.equal(attached.visible, false);

  // 4. Disjoint AOI (Wuhan chat vs Hefei workbench) -> hidden
  const disjoint = computeSmartWorkbenchReferenceState({
    availability: avail,
    workbenchBatchIds: ["wb-hefei"],
    workbenchSelectionSignature: "s1\0s2",
    workbenchAoi: HEFEI_AOI,
    isNewEmptyConversation: false,
    conversationAoi: WUHAN_AOI,
    conversationKnownBatchIds: new Set(),
    conversationKnownReferenceKeys: new Set(),
    hasActiveHandoffChip: false,
  });
  assert.equal(disjoint.visible, false);

  // 5. Same batch already originated/synced from current conversation, no new selection -> hidden
  const alreadyKnown = computeSmartWorkbenchReferenceState({
    availability: avail,
    workbenchBatchIds: ["b-s1"],
    workbenchSelectionSignature: "",
    workbenchAoi: WUHAN_SUB_AOI,
    isNewEmptyConversation: false,
    conversationAoi: WUHAN_AOI,
    conversationKnownBatchIds: new Set(["b-s1"]),
    conversationKnownReferenceKeys: new Set(),
    hasActiveHandoffChip: false,
  });
  assert.equal(alreadyKnown.visible, false);

  // 6. Mid-conversation, same/overlapping AOI, new search batch -> shown ("new_batch")
  const newBatchMidChat = computeSmartWorkbenchReferenceState({
    availability: avail,
    workbenchBatchIds: ["wb-new-nisar"],
    workbenchSelectionSignature: "",
    workbenchAoi: WUHAN_SUB_AOI,
    isNewEmptyConversation: false,
    conversationAoi: WUHAN_AOI,
    conversationKnownBatchIds: new Set(["b-s1"]),
    conversationKnownReferenceKeys: new Set(),
    hasActiveHandoffChip: false,
  });
  assert.equal(newBatchMidChat.visible, true);
  assert.equal(newBatchMidChat.mode, "new_batch");

  // 7. Mid-conversation, same batch, brand-new checked selection -> shown ("new_selection")
  const newSelectionMidChat = computeSmartWorkbenchReferenceState({
    availability: avail,
    workbenchBatchIds: ["b-s1"],
    workbenchSelectionSignature: "s1\0s2\0s3",
    workbenchAoi: WUHAN_SUB_AOI,
    isNewEmptyConversation: false,
    conversationAoi: WUHAN_AOI,
    conversationKnownBatchIds: new Set(["b-s1"]),
    conversationKnownReferenceKeys: new Set(["b-s1::"]),
    hasActiveHandoffChip: false,
  });
  assert.equal(newSelectionMidChat.visible, true);
  assert.equal(newSelectionMidChat.mode, "new_selection");

  // 8. After attaching that exact selection -> hidden again
  const afterAttachSelection = computeSmartWorkbenchReferenceState({
    availability: avail,
    workbenchBatchIds: ["b-s1"],
    workbenchSelectionSignature: "s1\0s2\0s3",
    workbenchAoi: WUHAN_SUB_AOI,
    isNewEmptyConversation: false,
    conversationAoi: WUHAN_AOI,
    conversationKnownBatchIds: new Set(["b-s1"]),
    conversationKnownReferenceKeys: new Set([newSelectionMidChat.referenceKey]),
    hasActiveHandoffChip: false,
  });
  assert.equal(afterAttachSelection.visible, false);
});

test("Round 1 regression: removeResultBatchViewState, NISAR multi-level preservation, antimeridian & diagonal polygon overlap, and non-batch guard", () => {
  // P2-2: delete removes batch entry cleanly
  setResultBatchGroupMode("del-batch", "track");
  assert.equal(peekResultBatchViewState("del-batch")?.groupMode, "track");
  assert.equal(removeResultBatchViewState("del-batch"), true);
  assert.equal(peekResultBatchViewState("del-batch"), null);
  assert.equal(removeResultBatchViewState("del-batch"), false);

  // P1-1: distinct NISAR product levels sharing the same coarse workbench resourceId stay separate
  const rslc = makeScene("NISAR_L1_PR_RSLC_001", "NISAR", "RSLC", "2026-02-01");
  const gunw = makeScene("NISAR_L2_PR_GUNW_001", "NISAR", "GUNW", "2026-02-02");
  const multiNisar = resolveAllAgentReverseSyncBatches({
    sessionId: "sess-nisar",
    batches: [
      {
        batchId: "b-nisar-rslc",
        resourceId: "science.nisar.l.rslc.provisional.v1",
        revision: 1,
        scenes: [rslc],
        totalCount: 1,
        updatedAtMs: 1,
      },
      {
        batchId: "b-nisar-gunw",
        resourceId: "science.nisar.l.gunw.provisional.v1",
        revision: 1,
        scenes: [gunw],
        totalCount: 1,
        updatedAtMs: 2,
      },
    ],
  });
  assert.equal(multiNisar.batches.length, 2);
  assert.deepEqual(
    multiNisar.batches.map((b) => b.batchId),
    ["b-nisar-rslc", "b-nisar-gunw"],
  );

  // P1-4: antimeridian-crossing Fiji bbox matches itself and does NOT overlap Wuhan
  const fijiA: Bbox = { west: 179.0, south: -18.0, east: -179.0, north: -16.0, crs: "EPSG:4326" };
  const fijiB: Bbox = { west: 179.5, south: -17.5, east: -179.5, north: -16.5, crs: "EPSG:4326" };
  assert.equal(bboxesIntersect(fijiA, fijiB), true);
  assert.equal(bboxesIntersect(fijiA, WUHAN_AOI), false);

  const fijiPoly = {
    type: "Polygon",
    coordinates: [[[179.2, -17.5], [-179.2, -17.5], [-179.2, -16.5], [179.2, -16.5], [179.2, -17.5]]],
  };
  assert.equal(geometriesOrBboxesIntersect(null, fijiPoly, WUHAN_AOI, null), false);

  // P1-4: diagonal non-overlapping triangles whose bounding boxes overlap return false
  const triA = {
    type: "Polygon",
    coordinates: [[[114.0, 30.0], [114.4, 30.0], [114.0, 30.4], [114.0, 30.0]]],
  };
  const triB = {
    type: "Polygon",
    coordinates: [[[114.6, 30.6], [115.0, 30.6], [115.0, 31.0], [114.6, 30.6]]],
  };
  assert.equal(geometriesOrBboxesIntersect(WUHAN_AOI, triA, WUHAN_AOI, triB), false);

  // P1-4: hasImportableBatch === false hides dead reference button
  const avail = computeManualWorkbenchHandoffAvailability({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1",
    loadedCount: 5,
    totalCount: 5,
    selectedCount: 0,
  });
  assert.equal(
    computeSmartWorkbenchReferenceState({
      availability: avail,
      workbenchBatchIds: [],
      workbenchSelectionSignature: "",
      workbenchAoi: WUHAN_AOI,
      isNewEmptyConversation: true,
      conversationAoi: null,
      hasImportableBatch: false,
      conversationKnownBatchIds: new Set(),
      conversationKnownReferenceKeys: new Set(),
      hasActiveHandoffChip: false,
    }).visible,
    false,
  );
});
