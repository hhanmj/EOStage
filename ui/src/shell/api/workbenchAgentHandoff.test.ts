import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import type { Bbox, SceneRow } from "../../lib/bridge.ts";
import {
  clearScopedWorkbenchHandoffForSession,
  computeManualWorkbenchHandoffAvailability,
  createWorkbenchHandoffSnapshot,
  dismissScopedWorkbenchHandoff,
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

test("production handoff wires the backend import for existing and newly created sessions", () => {
  const source = readFileSync(
    new URL("../../components/desktop/DesktopWorkbench.tsx", import.meta.url),
    "utf8"
  );
  const agentSource = readFileSync(
    new URL("../../components/desktop/DesktopAgentWorkbench.tsx", import.meta.url),
    "utf8"
  );
  assert.equal((source.match(/importAgentWorkbenchBatch\(/g) ?? []).length, 2);
  assert.ok(source.includes("handoffImportController.run(generation"));
  assert.ok(source.includes("handoffImportController.invalidate()"));
  assert.ok(source.includes("setAgentSessionWorkspaceCacheState"));
  assert.ok(source.includes("if (activeAgentSessionIdRef.current !== sid) return;"));
  assert.ok(!agentSource.includes("buildWorkbenchHandoffWireAttachment"));
  assert.ok(!agentSource.includes("combineAttachmentsWithHandoff"));
});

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
    sourceBatchId: "manual-265",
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
  assert.equal(snap.sourceBatchId, "manual-265");
  assert.equal(snap.totalCount, 265);
  assert.equal(snap.scenes.length, 2);
  assert.deepEqual(snap.selectedSceneIds, [originalScenes[1].scene_id]);
  assert.equal(snap.aoiLabel, "合肥市");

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

test("session-scoped handoff isolation, clear layers, draft rebind, and conditional dismiss", () => {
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

  assert.equal(reconcileScopedWorkbenchHandoffOnSessionChange(scopedA, "sess-A")?.snapshot.id, snap1.id);
  assert.equal(reconcileScopedWorkbenchHandoffOnSessionChange(scopedA, "sess-B"), null);
  assert.equal(reconcileScopedWorkbenchHandoffOnSessionChange(scopedA, null), null);

  assert.equal(clearScopedWorkbenchHandoffForSession(scopedA, "sess-A"), null);
  assert.equal(clearScopedWorkbenchHandoffForSession(scopedA, "sess-B")?.snapshot.id, snap1.id);

  const draftScoped = { scopeSessionId: null, snapshot: snap1 };
  const rebound = rebindScopedWorkbenchHandoffOnSessionCreated(draftScoped, "sess-new");
  assert.equal(rebound?.scopeSessionId, "sess-new");
  assert.equal(rebound?.snapshot.id, snap1.id);

  const scopedNewer = { scopeSessionId: "sess-A", snapshot: snap2 };
  assert.equal(dismissScopedWorkbenchHandoff(scopedNewer, snap1.id)?.snapshot.id, snap2.id);
  assert.equal(dismissScopedWorkbenchHandoff(scopedNewer, snap2.id), null);

  const restored = restoreScopedWorkbenchHandoffIfEmpty(null, snap1, "sess-A");
  assert.equal(restored.scopeSessionId, "sess-A");
  assert.equal(restored.snapshot.id, snap1.id);
  const preservedNewer = restoreScopedWorkbenchHandoffIfEmpty(scopedNewer, snap1, "sess-A");
  assert.equal(preservedNewer.snapshot.id, snap2.id);
});

test("reverse sync from draft handoff exports draft scenes and resourceId", () => {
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
