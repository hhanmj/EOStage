import assert from "node:assert/strict";
import test from "node:test";
import type { Bbox, SceneRow } from "../../lib/bridge.ts";
import {
  MAX_HANDOFF_CONTEXT_CHARS,
  MAX_HANDOFF_LISTED_SCENES,
  buildWorkbenchHandoffWireAttachment,
  clearScopedWorkbenchHandoffForSession,
  combineAttachmentsWithHandoff,
  computeManualWorkbenchHandoffAvailability,
  createWorkbenchHandoffSnapshot,
  dismissScopedWorkbenchHandoff,
  formatWorkbenchHandoffContextText,
  rebindScopedWorkbenchHandoffOnSessionCreated,
  reconcileScopedWorkbenchHandoffOnSessionChange,
  resolveAgentComposerTotalSceneCount,
  resolveAgentReverseSyncFromWorkspace,
  resolvePendingWorkbenchHandoffForSession,
  restoreScopedWorkbenchHandoffIfEmpty,
} from "./workbenchAgentHandoff.ts";

const HEFEI_BBOX: Bbox = {
  west: 117.0,
  south: 31.5,
  east: 117.6,
  north: 32.1,
  crs: "EPSG:4326",
};

function makeScene(index: number, overrides: Partial<SceneRow> = {}): SceneRow {
  const day = String((index % 28) + 1).padStart(2, "0");
  return {
    scene_id: `S1A_IW_SLC__1SDV_202610${day}T100000_${index}`,
    file_name: `S1A_IW_SLC_${index}.zip`,
    product_key: `key-${index}`,
    acquisition_datetime: `2026-10-${day}T10:00:00Z`,
    platform: "Sentinel-1A",
    product_type: "SLC",
    orbit_direction: index % 2 === 0 ? "ASCENDING" : "DESCENDING",
    absolute_orbit: 50000 + index,
    relative_orbit: 42 + (index % 3),
    path: 42 + (index % 3),
    frame: 100 + (index % 2),
    polarization: "VV VH",
    beam_mode: "IW",
    footprint_bbox: { ...HEFEI_BBOX },
    footprint_geojson: null,
    file_size_remote: 1_500_000_000,
    has_url: true,
    ...overrides,
  };
}

test("createWorkbenchHandoffSnapshot returns null for empty results and clones scenes/AOI immutably", () => {
  assert.equal(
    createWorkbenchHandoffSnapshot({
      sourceId: "science.sentinel-1.standard.v1",
      sourceLabel: "Sentinel-1",
      scenes: [],
    }),
    null
  );

  const originalScenes = [makeScene(1), makeScene(2)];
  const originalAoi: Bbox = { ...HEFEI_BBOX };
  const originalGeo = { type: "Polygon", coordinates: [[[117, 31.5], [117.6, 31.5], [117.6, 32.1], [117, 32.1], [117, 31.5]]] };

  const snap = createWorkbenchHandoffSnapshot({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1 SLC",
    scenes: originalScenes,
    totalCount: 265,
    checkedSceneIds: new Set([originalScenes[1].scene_id]),
    workingAoi: originalAoi,
    workingGeometry: originalGeo,
    aoiLabel: "合肥市",
    nowMs: 1_700_000_000_000,
  });

  assert.ok(snap !== null);
  assert.equal(snap.totalCount, 265);
  assert.equal(snap.scenes.length, 2);
  assert.deepEqual(snap.selectedSceneIds, [originalScenes[1].scene_id]);
  assert.equal(snap.aoiLabel, "合肥市");

  // Mutating originals must NOT mutate the detached snapshot
  originalScenes[0].scene_id = "MUTATED_ID";
  originalScenes[0].footprint_bbox!.west = 0;
  originalAoi.west = 0;
  originalGeo.coordinates[0][0][0] = 0;

  assert.notEqual(snap.scenes[0].scene_id, "MUTATED_ID");
  assert.equal(snap.scenes[0].footprint_bbox?.west, 117.0);
  assert.equal(snap.workingAoi?.west, 117.0);
  assert.equal((snap.workingGeometry?.coordinates as number[][][])[0][0][0], 117);
});

test("resolveAgentComposerTotalSceneCount aligns chip count to full total (265 vs 253 mismatch prevented)", () => {
  assert.equal(
    resolveAgentComposerTotalSceneCount({
      effectiveBatchTotalCount: 265,
      effectiveScenesLength: 253,
    }),
    265
  );
  assert.equal(
    resolveAgentComposerTotalSceneCount({
      effectiveBatchTotalCount: null,
      effectiveScenesLength: 30,
    }),
    30
  );
  assert.equal(
    resolveAgentComposerTotalSceneCount({
      effectiveBatchTotalCount: 0,
      effectiveScenesLength: 0,
    }),
    0
  );
});

test("computeManualWorkbenchHandoffAvailability reflects empty vs populated results cleanly", () => {
  const empty = computeManualWorkbenchHandoffAvailability({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1",
    loadedCount: 0,
    totalCount: 265,
    selectedCount: 3,
  });
  assert.equal(empty.hasResults, false);
  assert.equal(empty.totalCount, 0);
  assert.equal(empty.selectedCount, 0);

  const populated = computeManualWorkbenchHandoffAvailability({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1",
    loadedCount: 253,
    totalCount: 265,
    selectedCount: 4,
  });
  assert.equal(populated.hasResults, true);
  assert.equal(populated.totalCount, 265);
  assert.equal(populated.selectedCount, 4);
});

test("formatWorkbenchHandoffContextText prioritizes selected scenes and includes optical/SAR metadata", () => {
  const scenes = [
    makeScene(1, { scene_id: "S2A_CLOUDY", product_type: "L2A", platform: "Sentinel-2A", native_metadata: { "eo:cloud_cover": 48.5 } }),
    makeScene(2, { scene_id: "S2B_CLEAR", product_type: "L2A", platform: "Sentinel-2B", native_metadata: { properties: { "eo:cloud_cover": 2.3 } } }),
    makeScene(3, { scene_id: "S2A_MEDIUM", product_type: "L2A", platform: "Sentinel-2A", native_metadata: { cloud_cover: 15.0 } }),
  ];
  const snap = createWorkbenchHandoffSnapshot({
    sourceId: "science.sentinel-2.l2a.v1",
    sourceLabel: "Sentinel-2 L2A",
    scenes,
    totalCount: 30,
    checkedSceneIds: ["S2B_CLEAR"],
    workingAoi: HEFEI_BBOX,
    aoiLabel: "合肥市",
  });
  assert.ok(snap !== null);

  const summary = formatWorkbenchHandoffContextText(snap);
  assert.ok(summary.includes("Sentinel-2 L2A"));
  assert.ok(summary.includes("total_matched=30"));
  assert.ok(summary.includes("selected=1"));
  assert.ok(summary.includes("cloud=2.3%"));
  assert.ok(summary.includes("min=2.3%"));
  assert.ok(summary.includes("117.0000"));
  // Selected scene appears before non-selected scenes
  const selPos = summary.indexOf("[SELECTED] S2B_CLEAR");
  const otherPos = summary.indexOf("S2A_CLOUDY");
  assert.ok(selPos >= 0 && otherPos > selPos, "selected scene must be prioritized first");
});

test("formatWorkbenchHandoffContextText strictly bounds large result sets within token/char limits", () => {
  const largeScenes = Array.from({ length: 400 }, (_, i) =>
    makeScene(i + 1, {
      scene_id: `S1A_IW_SLC__1SDV_20261001T100000_LONG_GRANULE_IDENTIFIER_SEQUENCE_${String(i + 1).padStart(4, "0")}`,
    })
  );
  const snap = createWorkbenchHandoffSnapshot({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1",
    scenes: largeScenes,
    totalCount: 1200,
    checkedSceneIds: [largeScenes[399].scene_id],
    workingAoi: HEFEI_BBOX,
  });
  assert.ok(snap !== null);

  const text = formatWorkbenchHandoffContextText(snap);
  assert.ok(text.length <= MAX_HANDOFF_CONTEXT_CHARS, `expected <= ${MAX_HANDOFF_CONTEXT_CHARS}, got ${text.length}`);
  assert.ok(text.includes("[SELECTED]"), "selected scene #400 should still be prioritized first");
  assert.ok(text.includes("Truncated"), "must include explicit truncation notice");

  const bulletRows = text.split("\n").filter((l) => l.startsWith("- [SELECTED]") || l.startsWith("- S1A_"));
  assert.ok(bulletRows.length <= MAX_HANDOFF_LISTED_SCENES);

  // Strict tight char cap test
  const tightText = formatWorkbenchHandoffContextText(snap, { maxChars: 1000 });
  assert.ok(tightText.length <= 1000, `tight cap violated: ${tightText.length}`);
});

test("buildWorkbenchHandoffWireAttachment strictly matches Rust SendAttachment deny_unknown_fields contract", () => {
  const snap = createWorkbenchHandoffSnapshot({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1",
    scenes: [makeScene(1)],
    totalCount: 265,
    checkedSceneIds: [makeScene(1).scene_id],
  });
  assert.ok(snap !== null);

  const wire = buildWorkbenchHandoffWireAttachment(snap, "工作台检索 · Sentinel-1 · 265 景（已选 1 景）");
  const allowedKeys = new Set(["kind", "name", "mime_type", "data_base64", "text_content", "size_bytes"]);
  for (const key of Object.keys(wire)) {
    assert.ok(allowedKeys.has(key), `unexpected SendAttachment key: ${key}`);
  }
  assert.equal(wire.kind, "text");
  assert.equal(wire.mime_type, "text/markdown");
  assert.ok(typeof wire.text_content === "string" && wire.text_content.includes("total_matched=265"));
  assert.ok(typeof wire.size_bytes === "number" && wire.size_bytes > 0);

  // Combining 5 existing attachments + handoff succeeds with all 6 preserved
  const fiveExisting = Array.from({ length: 5 }, (_, i) => ({
    kind: "text" as const,
    name: `file-${i}.txt`,
    mime_type: "text/plain",
    text_content: "hello",
  }));
  const okMerged = combineAttachmentsWithHandoff(fiveExisting, wire);
  assert.equal(okMerged.ok, true);
  if (okMerged.ok) {
    assert.equal(okMerged.attachments.length, 6);
    assert.equal(okMerged.attachments[5].name, wire.name);
  }

  // Major 2: Combining 6 existing attachments + handoff fails closed — NEVER silently drops a user file
  const sixExisting = Array.from({ length: 6 }, (_, i) => ({
    kind: "text" as const,
    name: `file-${i}.txt`,
    mime_type: "text/plain",
    text_content: "hello",
  }));
  const rejected = combineAttachmentsWithHandoff(sixExisting, wire);
  assert.equal(rejected.ok, false);
  if (!rejected.ok) {
    assert.equal(rejected.reason, "attachment_limit_exceeded");
    assert.equal(rejected.maxCount, 6);
  }
});

test("Major 1 & 4: session-scoped handoff isolation, clear layers, and snapshot-ID conditional dismiss", () => {
  const snap1 = createWorkbenchHandoffSnapshot({
    sourceId: "science.sentinel-1.standard.v1",
    sourceLabel: "Sentinel-1",
    scenes: [makeScene(1)],
    totalCount: 10,
  })!;
  const snap2 = createWorkbenchHandoffSnapshot({
    sourceId: "science.sentinel-2.l2a.v1",
    sourceLabel: "Sentinel-2 L2A",
    scenes: [makeScene(2)],
    totalCount: 20,
  })!;

  const scopedA = { scopeSessionId: "sess-A", snapshot: snap1 };
  assert.equal(resolvePendingWorkbenchHandoffForSession(scopedA, "sess-A")?.id, snap1.id);
  assert.equal(resolvePendingWorkbenchHandoffForSession(scopedA, "sess-B"), null);
  assert.equal(resolvePendingWorkbenchHandoffForSession(scopedA, null), null);

  // Switching session A -> B clears session A's handoff; staying on A preserves it
  assert.equal(reconcileScopedWorkbenchHandoffOnSessionChange(scopedA, "sess-A")?.snapshot.id, snap1.id);
  assert.equal(reconcileScopedWorkbenchHandoffOnSessionChange(scopedA, "sess-B"), null);
  assert.equal(reconcileScopedWorkbenchHandoffOnSessionChange(scopedA, null), null);

  // Clear Agent layers clears pending handoff for that session only
  assert.equal(clearScopedWorkbenchHandoffForSession(scopedA, "sess-A"), null);
  assert.equal(clearScopedWorkbenchHandoffForSession(scopedA, "sess-B")?.snapshot.id, snap1.id);

  // Draft -> newly created session rebinds scope cleanly
  const draftScoped = { scopeSessionId: null, snapshot: snap1 };
  const rebound = rebindScopedWorkbenchHandoffOnSessionCreated(draftScoped, "sess-new");
  assert.equal(rebound?.scopeSessionId, "sess-new");
  assert.equal(rebound?.snapshot.id, snap1.id);

  // Major 4: conditional dismiss by snapshot ID preserves newer snapshot imported during in-flight send
  const scopedNewer = { scopeSessionId: "sess-A", snapshot: snap2 };
  assert.equal(dismissScopedWorkbenchHandoff(scopedNewer, snap1.id)?.snapshot.id, snap2.id);
  assert.equal(dismissScopedWorkbenchHandoff(scopedNewer, snap2.id), null);

  // Failed queued/steering restore: restores when empty, never overwrites newer handoff in same session
  const restored = restoreScopedWorkbenchHandoffIfEmpty(null, snap1, "sess-A");
  assert.equal(restored.scopeSessionId, "sess-A");
  assert.equal(restored.snapshot.id, snap1.id);
  const preservedNewer = restoreScopedWorkbenchHandoffIfEmpty(scopedNewer, snap1, "sess-A");
  assert.equal(preservedNewer.snapshot.id, snap2.id);
});

test("Major 3: reverse sync from draft handoff exports draft scenes and resourceId", () => {
  const draftScenes = [makeScene(1), makeScene(2)];
  const resolved = resolveAgentReverseSyncFromWorkspace({
    sessionId: null,
    sessionWorkspace: null,
    draftWorkspace: {
      workingAoi: HEFEI_BBOX,
      workingGeometry: null,
      aoiLabel: "合肥市",
      scenes: draftScenes,
      batchTotalCount: 30,
      resourceId: "science.sentinel-1.standard.v1",
    },
  });
  assert.equal(resolved.resolvedResourceId, "science.sentinel-1.standard.v1");
  assert.equal(resolved.syncedScenes.length, 2);
  assert.deepEqual(resolved.targetAoi, HEFEI_BBOX);
  assert.equal(resolved.targetLabel, "合肥市");
});
