import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";

import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "./desktopShellBridge.ts";
import { createBrowserFixtureDesktopShellBridge } from "./desktopShellBridgeFixture.ts";

let bridgeImportSequence = 0;

const frozenGeometry = {
  type: "Polygon",
  coordinates: [[[110, 30], [111, 30], [111, 31], [110, 30]]],
};

function coreSnapshot(globalAoi: Record<string, unknown> | null) {
  return {
    ok: true as const,
    readiness: { contract: "application.v1", status: "ready", store_schema_version: 8 },
    core: {
      readiness: { schema_version: 8, ready: true },
      workspace_context: {
        workspace_id: "workspace-1",
        workspace_root: "C:\\InSAR",
        workspace_name: "InSAR",
        project_id: "project-1",
        project_name: "Project",
        region_id: "region-1",
        region_name: "Region",
      },
      region_aoi: globalAoi,
      region_aois: globalAoi ? [globalAoi] : [],
      dem_source_identity: null,
      tasks: [],
      legacy_task_warnings: [],
      workbench: null,
    },
  };
}

async function importBridgeForTest(
  globalAoiRef: { current: Record<string, unknown> | null },
  planCalls: Array<Record<string, unknown>>,
) {
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier === "@/data/adminBoundaries") {
        return { url: new URL("../data/adminBoundaries.ts", import.meta.url).href, shortCircuit: true };
      }
      if (specifier === "./sarSearchForm") {
        return { url: new URL("./sarSearchForm.ts", context.parentURL).href, shortCircuit: true };
      }
      return nextResolve(specifier, context);
    },
  });
  try {
    const base = createBrowserFixtureDesktopShellBridge();
    const shell: DesktopShellBridge = {
      ...base,
      kind: "tauri",
      application: {
        ...base.application,
        coreRestore: async () => coreSnapshot(globalAoiRef.current),
        gacosPlan: async (payload) => {
          planCalls.push(structuredClone(payload));
          return {
            ok: true,
            plan: {
              prepared_batch_id: "prepared-gacos",
              plan_fingerprint_sha256: "a".repeat(64),
            },
            report: { accepted: true },
            offline: true,
          };
        },
        gacosSubmitRequest: async (request) => ({
          ok: true,
          task_id: request.task_id,
          records: [],
          request_groups: [],
          task_status: "completed",
          submitted_count: 1,
          application_completed: true,
          manual_action_required: false,
          automatic_retry_allowed: false,
          message: "Request recorded",
        }),
      },
    };
    registerTestDesktopShellBridge(shell);
    bridgeImportSequence += 1;
    return await import(`./bridge.ts?gacos-plan-${bridgeImportSequence}`);
  } finally {
    hooks.deregister();
  }
}

test("GACOS frozen AOI plans keep manual dates and online batch identity independent of global AOI", async () => {
  const globalAoiRef: { current: Record<string, unknown> | null } = { current: null };
  const planCalls: Array<Record<string, unknown>> = [];
  const bridge = await importBridgeForTest(globalAoiRef, planCalls);
  try {
    const manual = await bridge.planGacosRequest("C:\\GACOS\\manual", {
      aoi_source: "frozen_import",
      aoi_geojson: frozenGeometry,
      aoi_name: "Draft AOI",
      source_kind: "manual_dates",
      manual_dates: ["20240101", "20240229"],
      hour: 6,
      minute: 7,
      output_format: "binary",
      selected_scene_ids: ["stale-scene"],
      snapshot_scenes: [],
    });

    assert.equal(manual.ok, true);
    assert.deepEqual(planCalls[0], {
      aoi_source: "frozen_import",
      aoi_geojson: frozenGeometry,
      aoi_name: "Draft AOI",
      source_kind: "manual_dates",
      manual_dates: ["20240101", "20240229"],
      hour: 6,
      minute: 7,
      output_format: "binary",
      selected_scene_ids: ["stale-scene"],
      snapshot_scenes: [],
      request_id: planCalls[0]?.request_id,
      output_dir: "C:\\GACOS\\manual",
      region_id: null,
      region_safe_name: "Draft AOI",
      scenes: [],
    });
    assert.equal(typeof planCalls[0]?.request_id, "string");

    globalAoiRef.current = {
      region_id: "region-1",
      geometry: { type: "Polygon", coordinates: [[[1, 1], [2, 1], [2, 2], [1, 1]]] },
      bbox: [1, 1, 2, 2],
      source_kind: "global",
      display_name: "Changed global AOI",
    };
    const online = await bridge.planGacosRequest("C:\\GACOS\\online", {
      aoi_source: "frozen_import",
      aoi_geojson: frozenGeometry,
      aoi_name: "Draft AOI",
      source_kind: "online_batch",
      source_batch_id: "sentinel-batch-latest",
      output_format: "geotiff",
      selected_scene_ids: ["stale-scene"],
      snapshot_scenes: [],
    });

    assert.equal(online.ok, true);
    assert.equal(planCalls[1]?.aoi_name, "Draft AOI");
    assert.deepEqual(planCalls[1]?.aoi_geojson, frozenGeometry);
    assert.equal(planCalls[1]?.aoi_source, "frozen_import");
    assert.equal(planCalls[1]?.source_kind, "online_batch");
    assert.equal(planCalls[1]?.source_batch_id, "sentinel-batch-latest");
    assert.equal(planCalls[1]?.output_format, "geotiff");
    assert.deepEqual(planCalls[1]?.scenes, []);
    assert.equal(planCalls[1]?.region_id, null);
    assert.equal(planCalls[1]?.region_safe_name, "Draft AOI");

    const submitted = await bridge.submitGacosRequest(
      {
        prepared_batch_id: "prepared-gacos",
        plan_fingerprint_sha256: "a".repeat(64),
      },
      true,
    );
    assert.equal(submitted.ok, true);
    if (submitted.ok) {
      assert.equal(submitted.manual_action_required, false);
      assert.equal(submitted.application_completed, true);
    }
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("non-burst Sentinel-1 SLC multi-page all_matching scene_coverage merges Page 1 + Page 2 companion_union_bbox for DEM and GACOS", async () => {
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier.startsWith("@/")) {
        const rel = specifier.slice(2);
        const withExt = /\.[a-z]+$/i.test(rel) ? rel : `${rel}.ts`;
        return { url: new URL(`../${withExt}`, import.meta.url).href, shortCircuit: true };
      }
      if ((specifier.startsWith("./") || specifier.startsWith("../")) && !/\.[a-z]+(\?.*)?$/i.test(specifier)) {
        return { url: new URL(`${specifier}.ts`, context.parentURL).href, shortCircuit: true };
      }
      return nextResolve(specifier, context);
    },
  });
  let buildAllMatchUnionEnvelopeScene: typeof import("./companionDownloadLogic.ts").buildAllMatchUnionEnvelopeScene;
  let resolveAuxiliaryExtent: typeof import("./companionDownloadLogic.ts").resolveAuxiliaryExtent;
  let executeCompanionGacosRequest: typeof import("./companionGacosFlow.ts").executeCompanionGacosRequest;
  try {
    ({ buildAllMatchUnionEnvelopeScene, resolveAuxiliaryExtent } = await import(
      "./companionDownloadLogic.ts"
    ));
    ({ executeCompanionGacosRequest } = await import("./companionGacosFlow.ts"));
  } finally {
    hooks.deregister();
  }

  const page1Scenes = [
    {
      scene_id: "S1A_IW_SLC__1SDV_20250501T100000_20250501T100027_059001_075101_AAAA",
      acquisition_datetime: "2025-05-01T10:00:00Z",
      footprint_bbox: { west: 100.0, south: 20.0, east: 102.0, north: 22.0, crs: "EPSG:4326" },
    },
    {
      scene_id: "S1A_IW_SLC__1SDV_20250513T100000_20250513T100027_059176_075201_BBBB",
      acquisition_datetime: "2025-05-13T10:00:00Z",
      footprint_bbox: { west: 100.2, south: 20.1, east: 101.9, north: 21.9, crs: "EPSG:4326" },
    },
  ] as import("./bridge.ts").SceneRow[];
  const studyAreaBbox = { west: 100.5, south: 20.5, east: 101.5, north: 21.5, crs: "EPSG:4326" };
  // Page 2 covers [100.0, 22.0, 102.5, 24.5], so full-batch union bbox is [100.0, 20.0, 102.5, 24.5].
  const allMatchCompanionUnionBbox: [number, number, number, number] = [100.0, 20.0, 102.5, 24.5];

  // 1. Companion DEM: merging buildAllMatchUnionEnvelopeScene covers Page 1 + Page 2 union even when Page 1 scenes are non-empty.
  const unionEnvelopeScene = buildAllMatchUnionEnvelopeScene(allMatchCompanionUnionBbox);
  assert.ok(unionEnvelopeScene !== null);
  assert.deepEqual(unionEnvelopeScene!.footprint_bbox, {
    west: 100.0,
    south: 20.0,
    east: 102.5,
    north: 24.5,
    crs: "EPSG:4326",
  });
  const demExtent = resolveAuxiliaryExtent(
    "scene_coverage",
    studyAreaBbox,
    [...page1Scenes, unionEnvelopeScene!],
  );
  assert.deepEqual(demExtent, {
    west: 100.0,
    south: 20.0,
    east: 102.5,
    north: 24.5,
    crs: "EPSG:4326",
  });

  // 2. Companion GACOS: executeCompanionGacosRequest merges allMatchCompanionUnionBbox into aoi_geojson
  //    AND enables expand_aoi_to_scenes: true in scene_coverage mode, while enforcing anchor_source_item_id on extra_scenes.
  const planCalls: Record<string, unknown>[] = [];
  const base = createBrowserFixtureDesktopShellBridge();
  const fakeBridge: DesktopShellBridge = {
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      coreRestore: async () => coreSnapshot(null),
      gacosPlan: async (payload) => {
        planCalls.push(payload);
        return {
          ok: true,
          plan: {
            prepared_batch_id: "prepared-gacos-slc-multipage",
            plan_fingerprint_sha256: "b".repeat(64),
          },
          report: { valid: true, has_errors: false, issues: [] },
        };
      },
      gacosSubmitRequest: async (request) => ({
        ok: true,
        task_id: request.task_id,
        records: [],
        request_groups: [
          {
            item_id: "gacos-item-1",
            dates: ["2025-05-01", "2025-05-13"],
            hour: 10,
            minute: 0,
            bbox: [100.0, 20.0, 102.5, 24.5],
          },
        ],
        task_status: "completed",
        submitted_count: 1,
        application_completed: true,
        manual_action_required: false,
        automatic_retry_allowed: false,
        message: "GACOS request submitted",
      }),
    },
  };
  registerTestDesktopShellBridge(fakeBridge);
  try {
    const outcome = await executeCompanionGacosRequest({
      outputRoot: "/tmp/s1-slc-multipage",
      batchId: "batch-s1-slc-multipage",
      selectionScope: "all_matching",
      allMatchCompanionUnionBbox,
      itemIds: page1Scenes.map((s) => s.scene_id),
      scenes: page1Scenes,
      extentMode: "scene_coverage",
      studyAreaName: "MultiPage SLC AOI",
      studyAreaBbox,
      extraS1EsdBursts: [
        {
          product_id: "S1A_135523_IW1_20250502T000001_VV_E764-BURST",
          anchor_source_item_id: "ASF::SLC-BURST::ANCHOR-1",
          acquisition_datetime: "2025-05-02T00:00:01Z",
          bbox: [100.1, 20.1, 100.5, 20.5],
        },
        {
          // Unanchored entry must be dropped before hitting gacos_plan
          product_id: "S1A_999999_IW1_20250502T000001_VV_E764-BURST",
          acquisition_datetime: "2025-05-02T00:00:01Z",
        },
      ],
    });
    assert.equal(outcome.ok, true);
    assert.equal(planCalls.length, 1);
    assert.equal(planCalls[0]?.source_kind, "online_batch");
    assert.equal(planCalls[0]?.expand_aoi_to_scenes, true);
    const aoiGeojson = planCalls[0]?.aoi_geojson as {
      type: string;
      coordinates: number[][][];
    };
    assert.equal(aoiGeojson?.type, "Polygon");
    const ring = aoiGeojson.coordinates[0]!;
    const lons = ring.map((pt) => pt[0]!);
    const lats = ring.map((pt) => pt[1]!);
    assert.equal(Math.min(...lons), 100.0);
    assert.equal(Math.max(...lons), 102.5);
    assert.equal(Math.min(...lats), 20.0);
    assert.equal(Math.max(...lats), 24.5);
    const extraScenes = planCalls[0]?.extra_scenes as Array<Record<string, unknown>>;
    assert.equal(extraScenes.length, 1);
    assert.equal(extraScenes[0]?.anchor_source_item_id, "ASF::SLC-BURST::ANCHOR-1");
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("checked/selected GACOS request preserves non-empty anchor_source_item_id on every marked s1_esd_asf_neighbor snapshot", async () => {
  const { executeCompanionGacosRequest } = await import("./companionGacosFlow.ts");
  const { s1BurstEsdNeighborToSceneRow } = await import("./s1BurstSafePlanFallback.ts");
  type SceneRow = import("./bridge.ts").SceneRow;

  const anchorScene: SceneRow = {
    scene_id: "S1A_135522_IW1_20250502T000001_VV_E764-BURST",
    product_id: "S1A_135522_IW1_20250502T000001_VV_E764-BURST",
    product_key: "S1A_135522_IW1_20250502T000001_VV_E764-BURST",
    dataset: "SLC-BURST",
    provider: "asf.catalog",
    platform: "S1A",
    product_type: "BURST",
    beam_mode: "IW",
    polarization: "VV",
    acquisition_datetime: "2025-05-02T00:00:01Z",
    absolute_orbit: null,
    relative_orbit: 62,
    path: 62,
    frame: null,
    orbit_direction: "DESCENDING",
    has_url: true,
    footprint_bbox: { west: 100.0, south: 20.0, east: 100.8, north: 20.5, crs: "EPSG:4326" },
  };

  const neighborItem = {
    product_id: "S1A_135523_IW1_20250502T000003_VV_E764-BURST",
    anchor_source_item_id: "ASF::SLC-BURST::ANCHOR-62",
    platform: "S1A",
    relative_orbit: 62,
    pass_direction: "DESCENDING",
    subswath: "IW1",
    polarization: "VV",
    acquisition_date: "2025-05-02",
    acquisition_datetime: "2025-05-02T00:00:03Z",
    direction: "next" as const,
    tiff_file_name: "S1A_135523_IW1_20250502T000003_VV_E764-BURST.tiff",
    tiff_url: "https://example.invalid/neighbor.tiff",
    tiff_size_bytes: 100,
    xml_size_bytes: 10,
    footprint_geojson: {
      type: "Polygon",
      coordinates: [[[100.0, 20.4], [100.8, 20.4], [100.8, 20.9], [100.0, 20.9], [100.0, 20.4]]],
    },
  };
  const neighborSceneRow = s1BurstEsdNeighborToSceneRow(neighborItem);
  assert.equal(
    (neighborSceneRow as SceneRow & { anchor_source_item_id?: string }).anchor_source_item_id,
    "ASF::SLC-BURST::ANCHOR-62",
  );

  // Also ensure an unanchored row marked s1_esd_asf_neighbor never leaks without anchor_source_item_id.
  const staleUnanchoredNeighbor = {
    ...neighborSceneRow,
    scene_id: "S1A_135524_IW1_20250502T000005_VV_E764-BURST",
    product_id: "S1A_135524_IW1_20250502T000005_VV_E764-BURST",
    product_key: "S1A_135524_IW1_20250502T000005_VV_E764-BURST",
    file_name: "S1A_135524_IW1_20250502T000005_VV_E764-BURST.tiff",
    native_metadata: { scene_id: "S1A_135524_IW1_20250502T000005_VV_E764-BURST" },
    s1_esd_asf_neighbor: true,
    anchor_source_item_id: "",
  } as SceneRow;

  const planCalls: Record<string, unknown>[] = [];
  const base = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      coreRestore: async () => coreSnapshot(null),
      gacosPlan: async (payload) => {
        planCalls.push(payload);
        return {
          ok: true,
          plan: {
            prepared_batch_id: "prepared-gacos-selected-esd",
            plan_fingerprint_sha256: "c".repeat(64),
          },
          report: { valid: true, has_errors: false, issues: [] },
        };
      },
      gacosSubmitRequest: async (request) => ({
        ok: true,
        task_id: request.task_id,
        records: [],
        request_groups: [
          {
            item_id: "gacos-item-1",
            dates: ["2025-05-02"],
            hour: 0,
            minute: 0,
            bbox: [100.0, 20.0, 100.8, 20.9],
          },
        ],
        task_status: "completed",
        submitted_count: 1,
        application_completed: true,
        manual_action_required: false,
        automatic_retry_allowed: false,
        message: "GACOS request submitted",
      }),
    },
  });

  try {
    const outcome = await executeCompanionGacosRequest({
      outputRoot: "/tmp/s1-burst-selected-esd",
      batchId: "batch-s1-burst-selected-esd",
      selectionScope: "selected",
      itemIds: [
        anchorScene.scene_id,
        neighborItem.product_id,
        staleUnanchoredNeighbor.scene_id,
      ],
      scenes: [anchorScene, neighborSceneRow, staleUnanchoredNeighbor],
      extentMode: "scene_coverage",
      envelopeScenes: true,
      studyAreaName: "S1 Burst ESD AOI",
      studyAreaBbox: { west: 100.0, south: 20.0, east: 100.8, north: 20.5, crs: "EPSG:4326" },
      extraS1EsdBursts: [neighborItem],
    });
    assert.equal(outcome.ok, true);
    assert.equal(planCalls.length, 1);
    assert.equal(planCalls[0]?.source_kind, "online_selected");

    const snapshotScenes = planCalls[0]?.scenes as Array<Record<string, unknown>>;
    assert.ok(Array.isArray(snapshotScenes) && snapshotScenes.length === 3);

    const markedSnapshots = snapshotScenes.filter((s) => s.s1_esd_asf_neighbor === true);
    assert.equal(markedSnapshots.length, 1);
    for (const s of markedSnapshots) {
      assert.equal(s.scene_id, neighborItem.product_id);
      assert.equal(typeof s.anchor_source_item_id, "string");
      assert.ok((s.anchor_source_item_id as string).trim().length > 0);
      assert.equal(s.anchor_source_item_id, "ASF::SLC-BURST::ANCHOR-62");
    }

    const extraScenes = planCalls[0]?.extra_scenes as Array<Record<string, unknown>>;
    assert.equal(extraScenes.length, 1);
    assert.equal(extraScenes[0]?.anchor_source_item_id, "ASF::SLC-BURST::ANCHOR-62");
  } finally {
    clearTestDesktopShellBridge();
  }
});

