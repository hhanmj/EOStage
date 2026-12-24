import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import type { Bbox, SceneRow } from "../../lib/bridge.ts";
import {
  KNOWN_WORKBENCH_RESOURCE_IDS,
  clearScopedWorkbenchHandoffForSession,
  computeBboxFromPolygonGeometry,
  computeBboxUnionForSync,
  computeManualWorkbenchHandoffAvailability,
  createWorkbenchHandoffSnapshot,
  dismissScopedWorkbenchHandoff,
  inferSearchParamsFromSyncedScenes,
  isNisarSceneRow,
  normalizeReverseSyncPolygonGeometry,
  normalizeReverseSyncResourceId,
  rebindScopedWorkbenchHandoffOnSessionCreated,
  reconcileScopedWorkbenchHandoffOnSessionChange,
  resolveAgentComposerTotalSceneCount,
  resolveAgentReverseSyncFromWorkspace,
  resolveManualWorkbenchHandoffSelectedSceneIds,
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

test("all-matching handoff selection includes every loaded scene minus exclusions", () => {
  const scenes = [makeScene(1), makeScene(2), makeScene(3)];
  assert.deepEqual(
    resolveManualWorkbenchHandoffSelectedSceneIds({
      scenes,
      checkedSceneIds: new Set<string>(),
      allMatchingSelected: true,
      excludedSceneIds: new Set([scenes[1].scene_id]),
    }),
    [scenes[0].scene_id, scenes[2].scene_id]
  );
  assert.deepEqual(
    resolveManualWorkbenchHandoffSelectedSceneIds({
      scenes,
      checkedSceneIds: new Set([scenes[2].scene_id]),
      allMatchingSelected: false,
      excludedSceneIds: new Set([scenes[2].scene_id]),
    }),
    [scenes[2].scene_id]
  );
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
  assert.equal(resolved.resolvedBatchTotalCount, 30);
  assert.equal(resolved.resolvedBatchRevision, 0);
  assert.equal(resolved.resolvedRowStates.size, 0);
});

test("reverse sync exports batch totalCount, revision, and rowStates from active session batch", () => {
  const rowStates = new Map([
    [
      "scene-1",
      {
        item_id: "scene-1",
        task_id: "task-1",
        task_status: "running" as const,
        item_status: "downloading" as const,
        actions: ["pause" as const],
      },
    ],
  ]);
  const resolved = resolveAgentReverseSyncFromWorkspace({
    sessionId: "sess-linzhi",
    sessionWorkspace: {
      workingAoi: { west: 93.1, south: 28.5, east: 96.4, north: 30.8, crs: "EPSG:4326" },
      workingGeometry: {
        type: "Polygon",
        coordinates: [[[93.1, 28.5], [96.4, 28.5], [96.4, 30.8], [93.1, 30.8], [93.1, 28.5]]],
      },
      aoiLabel: "西藏自治区林芝市",
      resourceId: "science.nisar.l.rslc.provisional.v1",
      batchId: "batch-linzhi-1",
      batches: [
        {
          batchId: "batch-linzhi-1",
          resourceId: "science.nisar.l.rslc.provisional.v1",
          revision: 4,
          scenes: [makeScene(1), makeScene(2)],
          rowStates,
          totalCount: 18,
        },
      ],
    },
    draftWorkspace: { workingAoi: null, workingGeometry: null, aoiLabel: "" },
    targetResourceId: "science.nisar.l.rslc.provisional.v1",
    targetBatchId: "batch-linzhi-1",
  });
  assert.equal(resolved.resolvedBatchId, "batch-linzhi-1");
  assert.equal(resolved.resolvedBatchRevision, 4);
  assert.equal(resolved.resolvedBatchTotalCount, 18);
  assert.equal(resolved.resolvedRowStates.get("scene-1")?.task_id, "task-1");
  assert.equal(resolved.targetLabel, "西藏自治区林芝市");
});

test("normalizeReverseSyncPolygonGeometry unwraps Feature/FeatureCollection and falls back to bbox", () => {
  const poly = {
    type: "Polygon",
    coordinates: [[[93, 28], [96, 28], [96, 30], [93, 30], [93, 28]]],
  };
  assert.deepEqual(normalizeReverseSyncPolygonGeometry(poly, null), poly);
  assert.deepEqual(
    normalizeReverseSyncPolygonGeometry({ type: "Feature", properties: {}, geometry: poly }, null),
    poly
  );
  assert.deepEqual(
    normalizeReverseSyncPolygonGeometry(
      { type: "FeatureCollection", features: [{ type: "Feature", properties: {}, geometry: poly }] },
      null
    ),
    poly
  );
  const fromBbox = normalizeReverseSyncPolygonGeometry(null, {
    west: 93,
    south: 28,
    east: 96,
    north: 30,
    crs: "EPSG:4326",
  });
  assert.equal(fromBbox?.type, "Polygon");
  assert.equal((fromBbox?.coordinates as number[][][])[0].length, 5);
  assert.equal(normalizeReverseSyncPolygonGeometry(null, null), null);
});

test("computeBboxUnionForSync combines AOI and valid scene bboxes cleanly", () => {
  const union = computeBboxUnionForSync(
    { west: 93.5, south: 28.5, east: 95.5, north: 30.0, crs: "EPSG:4326" },
    [
      { ...makeScene(1), footprint_bbox: { west: 92.8, south: 28.0, east: 94.9, north: 30.6, crs: "EPSG:4326" } },
      { ...makeScene(2), footprint_bbox: null },
    ]
  );
  assert.deepEqual(union, { west: 92.8, south: 28.0, east: 95.5, north: 30.6, crs: "EPSG:4326" });
  assert.equal(computeBboxUnionForSync(null, []), null);
});

test("inferSearchParamsFromSyncedScenes extracts NISAR level and acquisition date window", () => {
  const inferred = inferSearchParamsFromSyncedScenes("science.nisar.l.rslc.provisional.v1", [
    { ...makeScene(1), product_type: "NISAR_L1_RSLC", acquisition_datetime: "2026-03-14T11:22:33Z" },
    { ...makeScene(2), product_type: "RSLC", acquisition_datetime: "2026-01-05T08:00:00Z" },
    { ...makeScene(3), product_type: "L1_RSLC", acquisition_datetime: "2026-04-20T09:15:00Z" },
  ]);
  assert.equal(inferred.nisarProductLevel, "RSLC");
  assert.equal(inferred.productType, "RSLC");
  assert.equal(inferred.startDate, "2026-01-05");
  assert.equal(inferred.endDate, "2026-04-20");

  const mixed = inferSearchParamsFromSyncedScenes("science.nisar.l.rslc.validated.v1", [
    { ...makeScene(1), product_type: "RSLC", acquisition_datetime: "2026-01-05T00:00:00Z" },
    { ...makeScene(2), product_type: "GCOV", acquisition_datetime: "2026-01-08T00:00:00Z" },
  ]);
  assert.equal(mixed.nisarProductLevel, null);
  assert.equal(mixed.productType, null);
  assert.equal(mixed.startDate, "2026-01-05");
  assert.equal(mixed.endDate, "2026-01-08");
});

test("reverse sync from draft preserves draft sourceBatchId and computeBboxFromPolygonGeometry unwraps Feature/FeatureCollection", () => {
  const draftScenes = [makeScene(1)];
  const resolved = resolveAgentReverseSyncFromWorkspace({
    sessionId: null,
    sessionWorkspace: null,
    draftWorkspace: {
      workingAoi: null,
      workingGeometry: {
        type: "Feature",
        properties: { name: "林芝市" },
        geometry: {
          type: "Polygon",
          coordinates: [[[93.1, 28.5], [96.4, 28.5], [96.4, 30.8], [93.1, 30.8], [93.1, 28.5]]],
        },
      },
      aoiLabel: "林芝市",
      scenes: draftScenes,
      batchTotalCount: 1,
      resourceId: "science.sentinel-1.standard.v1",
      sourceBatchId: "batch-draft-s1-77",
    },
  });
  assert.equal(resolved.resolvedBatchId, "batch-draft-s1-77");
  assert.deepEqual(computeBboxFromPolygonGeometry(resolved.targetGeo), {
    west: 93.1,
    south: 28.5,
    east: 96.4,
    north: 30.8,
    crs: "EPSG:4326",
  });
  assert.equal(computeBboxFromPolygonGeometry(null), null);
});

test("normalizeReverseSyncResourceId maps NISAR L/S variants, legacy aliases, and provider tokens to canonical workbench IDs", () => {
  // L-band variants -> unified registered L-band ID
  for (const raw of [
    "science.nisar.l.rslc.provisional.v1",
    "science.nisar.l.rslc.validated.v1",
    "science.nisar.l.rslc.v1",
    "sar.nisar.l.rslc.provisional.v1",
    "sar.nisar.l.rslc.validated.v1",
    "science.nisar.l.gcov.validated.v1",
    "science.nisar.l.gslc.v1",
    "science.nisar.l.gunw.provisional.v1",
    "science.nisar.l.sme2.provisional.v1",
  ]) {
    assert.equal(
      normalizeReverseSyncResourceId(raw),
      "science.nisar.l.rslc.provisional.v1",
      `expected ${raw} to normalize to registered NISAR L-band ID`
    );
  }

  // S-band variants -> registered S-band ID
  for (const raw of [
    "science.nisar.s.ssar.rslc.v1",
    "science.nisar.s.ssar.gslc.v1",
    "science.nisar.s.rslc.provisional.v1",
    "sar.nisar.s.ssar.rslc.v1",
    "sar.nisar.s.rslc.provisional.v1",
  ]) {
    assert.equal(
      normalizeReverseSyncResourceId(raw),
      "science.nisar.s.ssar.rslc.v1",
      `expected ${raw} to normalize to registered NISAR S-band ID`
    );
  }

  // Companion DEM / orbit resources must NOT be collapsed into SAR search sources
  assert.equal(normalizeReverseSyncResourceId("dem.nisar-dem.v1"), "dem.nisar-dem.v1");
  assert.equal(normalizeReverseSyncResourceId("orbit.nisar.oe.v1"), "orbit.nisar.oe.v1");

  // Legacy aliases
  assert.equal(normalizeReverseSyncResourceId("sar.sentinel1.slc.v1"), "science.sentinel-1.standard.v1");
  assert.equal(normalizeReverseSyncResourceId("optical.copernicus.s2.sr.v1"), "science.sentinel-2.l2a.v1");
  assert.equal(normalizeReverseSyncResourceId("optical.sentinel2.l1c.v1"), "science.sentinel-2.l1c.v1");
  assert.equal(normalizeReverseSyncResourceId("optical.landsat.c2-l2.v1"), "science.landsat.c2-l2.v1");
  assert.equal(normalizeReverseSyncResourceId("science.hls.l30.v1"), "science.hls.l30.v2");
  assert.equal(normalizeReverseSyncResourceId("science.hls.s30.v1"), "science.hls.s30.v2");
  assert.equal(normalizeReverseSyncResourceId("dem.copernicus.glo30.v1"), "dem.cop30.v1");
  assert.equal(normalizeReverseSyncResourceId("dem.copernicus.glo90.v1"), "dem.cop90.v1");

  // Raw provider-only token or null falls back to scene inspection
  const nisarLScene = makeScene(1, {
    scene_id: "NISAR_L1_PR_RSLC_001_LINZHI",
    platform: "NISAR",
    native_metadata: { logical_dataset: "sar.nisar.l.rslc.provisional.v1" },
  });
  const nisarSScene = makeScene(2, {
    scene_id: "NISAR_S1_PR_RSLC_001_DELHI",
    platform: "NISAR-S",
    native_metadata: { logical_dataset: "sar.nisar.s.ssar.rslc.v1" },
  });
  const s1Scene = makeScene(3, {
    scene_id: "S1A_IW_SLC__1SDV_20260101T000000_20260101T000027_000001",
    platform: "Sentinel-1A",
  });
  assert.equal(normalizeReverseSyncResourceId("asf.catalog", [nisarLScene]), "science.nisar.l.rslc.provisional.v1");
  assert.equal(normalizeReverseSyncResourceId(null, [nisarLScene]), "science.nisar.l.rslc.provisional.v1");
  assert.equal(normalizeReverseSyncResourceId("bhoonidhi", [nisarSScene]), "science.nisar.s.ssar.rslc.v1");
  assert.equal(normalizeReverseSyncResourceId("asf.catalog", [s1Scene]), "science.sentinel-1.standard.v1");
  assert.equal(normalizeReverseSyncResourceId(null, []), null);

  assert.equal(isNisarSceneRow(nisarLScene), true);
  assert.equal(isNisarSceneRow(nisarSScene), true);
  assert.equal(isNisarSceneRow(s1Scene), false);
  assert.equal(isNisarSceneRow(null), false);
});

test("normalizeReverseSyncResourceId covers contract logical datasets, OPEN_GEODATA reverse keys, asf.nisar.*, and unknown-token scene fallback", () => {
  const catalogJson = JSON.parse(
    readFileSync(new URL("../../lib/dataSourceCatalogRegistry.json", import.meta.url), "utf8")
  ) as Record<string, unknown>;
  for (const id of Object.keys(catalogJson)) {
    assert.ok(
      KNOWN_WORKBENCH_RESOURCE_IDS.has(id),
      `KNOWN_WORKBENCH_RESOURCE_IDS must stay aligned with dataSourceCatalogRegistry.json (missing: ${id})`
    );
  }

  // Contract logical_dataset / asf.nisar.* / backend aliases
  const cases: Array<[string, string]> = [
    ["asf.nisar.l.rslc.provisional.v1", "science.nisar.l.rslc.provisional.v1"],
    ["asf.nisar.s.ssar.rslc.v1", "science.nisar.s.ssar.rslc.v1"],
    ["optical.sentinel-2.l2a", "science.sentinel-2.l2a.v1"],
    ["optical.sentinel-2.l1c", "science.sentinel-2.l1c.v1"],
    ["optical.landsat.c2.l2", "science.landsat.c2-l2.v1"],
    ["optical.hls.l30.v2", "science.hls.l30.v2"],
    ["optical.hls.s30.v2", "science.hls.s30.v2"],
    ["optical.sentinel-3.standard", "science.sentinel-3.standard.v1"],
    ["sar.opera.s1.disp.v1", "science.opera.disp-s1.v1"],
    ["sar.alos-2.palsar-2.scansar.l1.1.v1", "science.alos-2.palsar-2.scansar-l1.1.v1"],
    ["science.alos-2.scansar.v1", "science.alos-2.palsar-2.scansar-l1.1.v1"],
    ["sar.comet.licsar.interferogram.v1", "science.comet.licsar.v1"],
    ["orbit.sentinel1.poeorb.v1", "orbit.sentinel-1.poeorb.v1"],
    ["auxiliary.gacos.ztd.v1", "atmospheric.gacos.ztd.v1"],
    ["swot_l2_hydrology", "science.swot.l2-hr.hydrology.v1"],
    ["opera_rtc_s1", "science.opera.rtc-s1.v1"],
    ["mpc_s1_rtc", "science.mpc.sentinel-1-rtc.v1"],
    ["bhoonidhi_irs1a_liss", "science.isro.irs1a.liss.v1"],
  ];
  for (const [raw, expected] of cases) {
    assert.equal(normalizeReverseSyncResourceId(raw), expected, `alias ${raw} -> ${expected}`);
  }

  // Raw contract provider IDs & unknown unregistered tokens fall through to scene inference
  const swotScene = makeScene(10, {
    scene_id: "SWOT_L2_HR_RiverSP_012_345_AS_20260101T000000",
    platform: "SWOT",
  });
  const s2Scene = makeScene(11, {
    scene_id: "S2A_MSIL2A_20260101T025021_N0511_R132_T50SMA",
    platform: "Sentinel-2A",
  });
  assert.equal(
    normalizeReverseSyncResourceId("nasa.cmr.pocloud", [swotScene]),
    "science.swot.l2-hr.hydrology.v1"
  );
  assert.equal(
    normalizeReverseSyncResourceId("microsoft.planetary-computer", [s2Scene]),
    "science.sentinel-2.l2a.v1"
  );
  assert.equal(
    normalizeReverseSyncResourceId("unknown.future.alias.v9", [swotScene]),
    "science.swot.l2-hr.hydrology.v1"
  );
  assert.equal(
    normalizeReverseSyncResourceId("google.earth.engine", [s2Scene]),
    "science.sentinel-2.l2a.v1"
  );
  assert.equal(
    normalizeReverseSyncResourceId("unknown.future.alias.v9", []),
    null
  );

  // NISAR S-band scenes without logical_dataset metadata must still infer S-band (never L-band).
  const sBandIdOnly = makeScene(12, {
    scene_id: "NISAR_S1_PR_RSLC_004_099_A_011_4005_DHDH_A_20260201T000000",
    platform: "NISAR",
  });
  const sBandPlatformOnly = makeScene(13, {
    scene_id: "GRANULE_001_20260201",
    platform: "NISAR-S",
  });
  const sBandBarePrefix = makeScene(14, {
    scene_id: "NISAR_S_PR_RSLC_001_20260201",
    platform: "NISAR",
  });
  const sBandTextOnly = makeScene(15, {
    scene_id: "NISAR_001_S-BAND_RSLC_20260201",
    platform: "NISAR",
  });
  assert.equal(
    normalizeReverseSyncResourceId("bhoonidhi", [sBandIdOnly]),
    "science.nisar.s.ssar.rslc.v1"
  );
  assert.equal(
    normalizeReverseSyncResourceId("isro.nrsc.bhoonidhi", [sBandPlatformOnly]),
    "science.nisar.s.ssar.rslc.v1"
  );
  assert.equal(
    normalizeReverseSyncResourceId("bhoonidhi", [sBandBarePrefix]),
    "science.nisar.s.ssar.rslc.v1"
  );
  assert.equal(
    normalizeReverseSyncResourceId("bhoonidhi", [sBandTextOnly]),
    "science.nisar.s.ssar.rslc.v1"
  );
});
