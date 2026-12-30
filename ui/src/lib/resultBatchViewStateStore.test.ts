import assert from "node:assert/strict";
import test from "node:test";
import type { Bbox, SceneRow } from "./bridge.ts";
import {
  MAX_RESULT_BATCH_VIEW_STATES,
  MULTI_SOURCE_BATCH_COLORS,
  agentBatchViewKey,
  agentMergedBatchViewKey,
  clearResultBatchViewStateStoreForTest,
  copyResultBatchViewState,
  getMultiSourceBatchColor,
  getResultBatchViewState,
  getResultBatchViewStateStoreSize,
  peekResultBatchViewState,
  pickNextMultiSourceBatchColor,
  pruneResultBatchCheckedIds,
  removeResultBatchViewState,
  removeResultBatchViewStatesByPrefix,
  setResultBatchCheckedIds,
  setResultBatchCollapsedKeys,
  setResultBatchFilterText,
  setResultBatchGroupMapVisibility,
  setResultBatchGroupMode,
  setResultBatchScrollTop,
  setResultBatchSort,
  workbenchBatchViewKey,
} from "./resultBatchViewStateStore.ts";
import {
  bboxesIntersect,
  buildWorkbenchSelectionSignature,
  computeManualWorkbenchHandoffAvailability,
  computeSmartWorkbenchReferenceState,
  geometriesOrBboxesIntersect,
  resolveAllAgentReverseSyncBatches,
  resolveReverseSyncViewStateKeys,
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

function hexToRgb(hex: string): [number, number, number] {
  const clean = hex.replace("#", "");
  return [
    parseInt(clean.slice(0, 2), 16),
    parseInt(clean.slice(2, 4), 16),
    parseInt(clean.slice(4, 6), 16),
  ];
}

function srgbChannelToLinear(c: number): number {
  const v = c / 255;
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
}

function relativeLuminance(hex: string): number {
  const [r, g, b] = hexToRgb(hex).map(srgbChannelToLinear);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function wcagContrastRatio(fgHex: string, bgHex: string): number {
  const l1 = relativeLuminance(fgHex);
  const l2 = relativeLuminance(bgHex);
  const hi = Math.max(l1, l2);
  const lo = Math.min(l1, l2);
  return (hi + 0.05) / (lo + 0.05);
}

function rgbToLab(hex: string): [number, number, number] {
  const [r, g, b] = hexToRgb(hex).map(srgbChannelToLinear);
  const x = (r * 0.4124564 + g * 0.3575761 + b * 0.1804375) / 0.95047;
  const y = (r * 0.2126729 + g * 0.7151522 + b * 0.072175) / 1.0;
  const z = (r * 0.0193339 + g * 0.119192 + b * 0.9503041) / 1.08883;
  const f = (t: number) => (t > 0.008856 ? Math.cbrt(t) : 7.787 * t + 16 / 116);
  const fx = f(x);
  const fy = f(y);
  const fz = f(z);
  return [116 * fy - 16, 500 * (fx - fy), 200 * (fy - fz)];
}

function cie76DeltaE(hexA: string, hexB: string): number {
  const [l1, a1, b1] = rgbToLab(hexA);
  const [l2, a2, b2] = rgbToLab(hexB);
  return Math.hypot(l1 - l2, a1 - a2, b1 - b2);
}

test("MULTI_SOURCE_BATCH_COLORS meets WCAG >= 3.0:1 on light & dark/satellite maps, high CIE76 deltaE separation, and unused-color dedupe", () => {
  assert.equal(getMultiSourceBatchColor(0), MULTI_SOURCE_BATCH_COLORS[0]);
  assert.equal(getMultiSourceBatchColor(1), MULTI_SOURCE_BATCH_COLORS[1]);
  assert.equal(
    getMultiSourceBatchColor(MULTI_SOURCE_BATCH_COLORS.length),
    MULTI_SOURCE_BATCH_COLORS[0],
  );
  assert.equal(getMultiSourceBatchColor(-1), MULTI_SOURCE_BATCH_COLORS[MULTI_SOURCE_BATCH_COLORS.length - 1]);

  const reservedSemanticColors: Record<string, string> = {
    ascBlue: "#2563eb",
    descOrange: "#f97316",
    opticalPurple: "#8b5cf6",
    generalCyan: "#22d3ee",
  };
  const darkBasemaps = ["#1e1e1e", "#2b2b2b", "#1c3124", "#0b1d26"];
  const lightBasemaps = ["#f8fafc", "#eaeaea", "#ffffff"];

  for (const hex of MULTI_SOURCE_BATCH_COLORS) {
    for (const [name, reservedHex] of Object.entries(reservedSemanticColors)) {
      const dE = cie76DeltaE(hex, reservedHex);
      assert.ok(
        dE >= 35,
        `Overlay color ${hex} is too close to ${name} (${reservedHex}): CIE76 deltaE=${dE.toFixed(1)} < 35`,
      );
    }
    for (const bg of darkBasemaps) {
      const cr = wcagContrastRatio(hex, bg);
      assert.ok(
        cr >= 3.0,
        `Overlay color ${hex} fails 3.0:1 WCAG contrast on dark/satellite bg ${bg}: ${cr.toFixed(2)}:1`,
      );
    }
    for (const bg of lightBasemaps) {
      const cr = wcagContrastRatio(hex, bg);
      assert.ok(
        cr >= 3.0,
        `Overlay color ${hex} fails 3.0:1 WCAG contrast on light bg ${bg}: ${cr.toFixed(2)}:1`,
      );
    }
  }

  // Pairwise CIE76 perceptual distinctness across all palette slots (no duplicate teal/gray)
  for (let i = 0; i < MULTI_SOURCE_BATCH_COLORS.length; i++) {
    for (let j = i + 1; j < MULTI_SOURCE_BATCH_COLORS.length; j++) {
      const a = MULTI_SOURCE_BATCH_COLORS[i];
      const b = MULTI_SOURCE_BATCH_COLORS[j];
      const dE = cie76DeltaE(a, b);
      assert.ok(
        dE >= 25,
        `Palette slots [${i}] ${a} and [${j}] ${b} lack perceptual separation: CIE76 deltaE=${dE.toFixed(1)} < 25`,
      );
    }
  }

  // Unused-color dedupe when deleting an earlier capsule and adding a new batch
  const afterDeletingSlot0 = [MULTI_SOURCE_BATCH_COLORS[1], MULTI_SOURCE_BATCH_COLORS[2]];
  assert.equal(
    pickNextMultiSourceBatchColor(afterDeletingSlot0),
    MULTI_SOURCE_BATCH_COLORS[0],
    "Deleting slot 0 and adding a batch must reuse freed slot 0 instead of colliding with slot 2",
  );
  assert.equal(
    pickNextMultiSourceBatchColor([MULTI_SOURCE_BATCH_COLORS[0], MULTI_SOURCE_BATCH_COLORS[2]]),
    MULTI_SOURCE_BATCH_COLORS[1],
  );
  assert.equal(
    pickNextMultiSourceBatchColor(MULTI_SOURCE_BATCH_COLORS),
    MULTI_SOURCE_BATCH_COLORS[0],
    "Wraps deterministically only once all palette slots are occupied",
  );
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

test("P1-11: surface namespacing isolates workbench vs agent session keys, prunes checked IDs cleanly, and persists Eye/Solo map filters", () => {
  const wbKeyA = workbenchBatchViewKey("batch-shared");
  const wbKeyB = workbenchBatchViewKey("batch-other");
  const agentKeyA = agentBatchViewKey("sess-1", "batch-shared");
  const agentMergedKey = agentMergedBatchViewKey("sess-1");
  const agentOtherSessionKey = agentBatchViewKey("sess-2", "batch-shared");

  assert.equal(wbKeyA, "workbench:batch-shared");
  assert.equal(agentKeyA, "agent:sess-1:batch-shared");
  assert.equal(agentMergedKey, "agent-all:sess-1");
  assert.deepEqual(resolveReverseSyncViewStateKeys("sess-1", "batch-shared"), {
    agentKey: "agent:sess-1:batch-shared",
    workbenchKey: "workbench:batch-shared",
  });

  // Independent mutations never cross-contaminate across surfaces sharing raw batchId
  setResultBatchGroupMode(wbKeyA, "track");
  setResultBatchCollapsedKeys(wbKeyA, ["track:asc:113"]);
  setResultBatchCheckedIds(wbKeyA, ["s1", "s2", "s3"]);
  setResultBatchGroupMapVisibility(wbKeyA, {
    hiddenGroupKeys: ["track:desc:40"],
    soloGroupKey: "track:asc:113",
  });
  setResultBatchCheckedIds(wbKeyB, ["other-1", "other-2"]);

  setResultBatchGroupMode(agentKeyA, "frame");
  setResultBatchCheckedIds(agentKeyA, ["s1"]);
  setResultBatchGroupMode(agentMergedKey, "flat");
  setResultBatchGroupMode(agentOtherSessionKey, "track");

  // Deleting sess-1 keys wipes agent:sess-1:* and agent-all:sess-1 without touching workbench:* or sess-2
  const removedCount = removeResultBatchViewStatesByPrefix("agent:sess-1:");
  assert.equal(removedCount, 1);
  assert.equal(removeResultBatchViewState(agentMergedKey), true);
  assert.equal(peekResultBatchViewState(agentKeyA), null);
  assert.equal(peekResultBatchViewState(agentMergedKey), null);
  assert.equal(peekResultBatchViewState(agentOtherSessionKey)?.groupMode, "track");

  const wbA = peekResultBatchViewState(wbKeyA);
  assert.equal(wbA?.groupMode, "track");
  assert.deepEqual(wbA?.collapsedGroupKeys, ["track:asc:113"]);
  assert.deepEqual(wbA?.hiddenGroupKeys, ["track:desc:40"]);
  assert.equal(wbA?.soloGroupKey, "track:asc:113");
  assert.deepEqual(wbA?.checkedSceneIds, ["s1", "s2", "s3"]);

  // Direct store pruning removes downloaded scenes from batchA without affecting batchB
  assert.equal(pruneResultBatchCheckedIds(wbKeyA, ["s1", "s3"]), true);
  assert.deepEqual(peekResultBatchViewState(wbKeyA)?.checkedSceneIds, ["s2"]);
  assert.deepEqual(peekResultBatchViewState(wbKeyB)?.checkedSceneIds, ["other-1", "other-2"]);
  assert.equal(pruneResultBatchCheckedIds(wbKeyA, ["missing-id"]), false);

  // Copy preserves hiddenGroupKeys & soloGroupKey and clears them when reset to empty
  copyResultBatchViewState(wbKeyA, workbenchBatchViewKey("batch-copied"));
  const copied = peekResultBatchViewState(workbenchBatchViewKey("batch-copied"));
  assert.deepEqual(copied?.hiddenGroupKeys, ["track:desc:40"]);
  assert.equal(copied?.soloGroupKey, "track:asc:113");

  setResultBatchGroupMapVisibility(wbKeyA, { hiddenGroupKeys: [], soloGroupKey: null });
  const clearedVis = peekResultBatchViewState(wbKeyA);
  assert.equal(clearedVis?.hiddenGroupKeys, undefined);
  assert.equal(clearedVis?.soloGroupKey, undefined);
});
