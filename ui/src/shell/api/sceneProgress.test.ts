import assert from "node:assert/strict";
import test from "node:test";

import type {
  DownloadItemStatus,
  StoreTaskPageItem,
} from "../../lib/generated/v3-contracts.ts";
import type { TaskLifecycleStatus } from "./types.ts";
import { formatReadableSceneId, sceneItemLifecycleStatus, taskPageToSceneItems } from "./sceneProgress.ts";
import { formatBytes } from "./rowProjection.ts";
import { isDownloadSpeedStale, STALE_SPEED_IDLE_MS, taskCardSizeLine } from "./taskCardLogic.ts";
import {
  computeUnifiedNisarSceneTransferEstimate,
  NISAR_SUBSET_METADATA_OVERHEAD_BYTES,
} from "../../lib/subsetSizeEstimateRegistry.ts";

function pageItem(
  status: DownloadItemStatus,
  overrides: Partial<StoreTaskPageItem> = {},
): StoreTaskPageItem {
  return {
    ordinal: 0,
    item: {
      item_id: "item-1",
      provider_id: "asf",
      display_name: "S1A_SCENE_001",
      acquisition_datetime: null,
      footprint_geojson: null,
      metadata: {},
      payload: {},
    },
    checked: true,
    status,
    bytes_completed: 128,
    total_bytes: 1024,
    source_total_bytes: 2048,
    bytes_per_second: 0,
    attempt: 0,
    destination: null,
    failure: null,
    finished_at: null,
    retryable: false,
    ...overrides,
  } as StoreTaskPageItem;
}

test("scene item statuses map to the lifecycle states understood by task rows", () => {
  const cases: Array<[string, TaskLifecycleStatus]> = [
    ["queued", "queued"],
    ["active", "running"],
    ["paused", "paused"],
    ["completed", "completed"],
    ["failed", "failed"],
    ["skipped", "completed"],
    ["cancelled", "cancelled"],
    ["interrupted", "interrupted"],
    ["future-status", "queued"],
  ];

  for (const [status, expected] of cases) {
    assert.equal(sceneItemLifecycleStatus(status), expected, status);
  }
});

test("task pages use display names and preserve per-scene progress", () => {
  const items = taskPageToSceneItems({
    items: [
      pageItem("active", {
        bytes_completed: 512,
        total_bytes: 1024,
        source_total_bytes: 2048,
      }),
      pageItem("skipped", {
        item: {
          ...pageItem("skipped").item,
          item_id: "item-fallback",
          display_name: "   ",
        },
        bytes_completed: 2048,
        total_bytes: null,
        source_total_bytes: 2048,
      }),
    ],
  });

  assert.deepEqual(items, [
    {
      scene_id: "S1A_SCENE_001",
      status: "running",
      done_bytes: 512,
      total_bytes: 1024,
    },
    {
      scene_id: "item-fallback",
      status: "completed",
      done_bytes: 2048,
      total_bytes: 2048,
    },
  ]);
});

test("missing item progress falls back to zero and then to the source total", () => {
  assert.deepEqual(
    taskPageToSceneItems({
      items: [
        pageItem("queued", {
          bytes_completed: undefined,
          total_bytes: null,
          source_total_bytes: null,
        }),
      ],
    }),
    [{
      scene_id: "S1A_SCENE_001",
      status: "queued",
      done_bytes: 0,
      total_bytes: null,
    }],
  );
});

test("orbit recheck stays on its own scene and preserves item identity and failure details", () => {
  const firstRecheck: StoreTaskPageItem["orbit_recheck"] = {
    orbit_type: "POEORB",
    state: "waiting",
    attempt: 2,
    next_check_at: "2026-11-22T00:00:00Z",
    deadline_at: "2026-12-25T00:00:00Z",
    expected_file_name: null,
  };
  const secondRecheck: StoreTaskPageItem["orbit_recheck"] = {
    ...firstRecheck,
    attempt: 4,
    next_check_at: "2026-11-23T00:00:00Z",
    expected_file_name: "SECOND.EOF",
  };
  const items = taskPageToSceneItems({
    items: [
      pageItem("queued", { orbit_recheck: firstRecheck }),
      pageItem("active", {
        item: {
          ...pageItem("active").item,
          item_id: "item-2",
          display_name: "S1A_SCENE_002",
        },
        orbit_recheck: secondRecheck,
        failure: { code: "ORB001", reason_zh: "第二次检查失败", retryable: true },
      }),
    ],
  });

  assert.equal(items[0].item_id, "item-1");
  assert.equal(items[0].orbit_recheck, firstRecheck);
  assert.equal(items[1].item_id, "item-2");
  assert.equal(items[1].scene_id, "S1A_SCENE_002");
  assert.equal(items[1].orbit_recheck, secondRecheck);
  assert.equal(items[1].failure?.reason_zh, "第二次检查失败");
  assert.notEqual(items[0].orbit_recheck, items[1].orbit_recheck);
});

test("Bhoonidhi S-Band numeric Scene_Identifier falls back to readable NISAR product name", () => {
  const productId = "NISAR_S1_PR_RSLC_029_077_D_086_2500_CRNA_A_20260830T132132_20260830T132141_P00500_N_P_I_001";
  const compositeItemId = `PROVIDER::bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::${productId}`;
  assert.equal(
    formatReadableSceneId("2026345132156_5_74", { provider_product_id: productId }, compositeItemId),
    productId,
  );
  assert.equal(formatReadableSceneId(compositeItemId), productId);

  const items = taskPageToSceneItems({
    items: [
      pageItem("queued", {
        item: {
          ...pageItem("queued").item,
          item_id: compositeItemId,
          provider_id: "bhoonidhi",
          display_name: "2026345132156_5_74",
          metadata: { provider_product_id: productId },
        },
      }),
    ],
  });
  assert.equal(items[0].scene_id, productId);
});

test("NISAR subset items never fall back to full-scene source_total_bytes while active and reconcile completed total_bytes to written bytes", () => {
  const prePlanActive = pageItem("active", {
    item: {
      ...pageItem("active").item,
      item_id: "nisar-sband-preplan",
      display_name: "NISAR_S1_PR_RSLC_TEST",
      metadata: { delivery_kind: "remote_derived_subset_v2" },
    },
    bytes_completed: 190_864_981,
    total_bytes: null,
    source_total_bytes: 37_961_198_973,
  });
  const completedStaleTotal = pageItem("completed", {
    item: {
      ...pageItem("completed").item,
      item_id: "nisar-lband-done",
      display_name: "NISAR_L1_PR_RSLC_TEST",
      metadata: { delivery_kind: "remote_derived_subset_v2" },
    },
    bytes_completed: 365_848_166,
    total_bytes: 705_481_932,
    source_total_bytes: 14_252_244_992,
  });

  const items = taskPageToSceneItems({
    items: [prePlanActive, completedStaleTotal],
  });

  assert.deepEqual(items[0], {
    scene_id: "NISAR_S1_PR_RSLC_TEST",
    status: "running",
    done_bytes: 190_864_981,
    total_bytes: null,
  });
  assert.deepEqual(items[1], {
    scene_id: "NISAR_L1_PR_RSLC_TEST",
    status: "completed",
    done_bytes: 365_848_166,
    total_bytes: 365_848_166,
  });
});

test("pre-plan NISAR subset never renders done_bytes / estimatedTotal ratio and detects stale speed after 10s without progress", () => {
  const unified = computeUnifiedNisarSceneTransferEstimate({
    scienceBytes: 21_286_000,
    sceneFullBytes: 37_961_198_973,
  });
  assert.equal(unified.metadataOverheadBytes, NISAR_SUBSET_METADATA_OVERHEAD_BYTES);
  assert.equal(unified.totalTransferBytes, 21_286_000 + NISAR_SUBSET_METADATA_OVERHEAD_BYTES);

  const line = taskCardSizeLine(
    {
      task_id: "nisar-sband-est",
      task_type: "nisar_subset",
      dataset: "NISAR_HDF5_SUBSET",
      status: "running",
      done_bytes: 189_792_256,
      total_bytes: null,
      source_total_bytes: 37_961_198_973,
    },
    formatBytes,
    unified.totalTransferBytes,
  );
  assert.match(line, /规划裁剪中 · 预计总传输 ~206\.3 MB/);
  assert.equal(line.includes("181.0 MB / 预计"), false);

  assert.equal(
    isDownloadSpeedStale({
      isRunning: true,
      hasPositiveSpeed: true,
      lastByteAdvanceAtMs: 1_000,
      nowMs: 1_000 + STALE_SPEED_IDLE_MS - 1,
    }),
    false,
  );
  assert.equal(
    isDownloadSpeedStale({
      isRunning: true,
      hasPositiveSpeed: true,
      lastByteAdvanceAtMs: 1_000,
      nowMs: 1_000 + STALE_SPEED_IDLE_MS,
    }),
    true,
  );
  assert.equal(
    isDownloadSpeedStale({
      isRunning: false,
      hasPositiveSpeed: true,
      lastByteAdvanceAtMs: 1_000,
      nowMs: 100_000,
    }),
    false,
  );
  assert.equal(
    isDownloadSpeedStale({
      isRunning: true,
      hasPositiveSpeed: false,
      lastByteAdvanceAtMs: 1_000,
      nowMs: 100_000,
    }),
    false,
  );
});
