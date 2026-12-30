import assert from "node:assert/strict";
import test from "node:test";
import { computePartialPausedBadge } from "../../components/desktop/downloadFilterLogic.ts";
import { mapStoreTaskSummaryToApplicationTask } from "./production.ts";
import { computeTaskOverviewSignature } from "./taskOverviewSource.ts";
import type { StoreTaskSummary, TaskSceneItem } from "./types.ts";

function makeSummary(overrides: Partial<StoreTaskSummary> = {}): StoreTaskSummary {
  return {
    task_id: "batch-1",
    batch_id: "b-1",
    provider_id: "asf.catalog",
    dataset_id: "SENTINEL-1",
    concurrency: 2,
    task_type: null,
    created_at: "2026-12-30T00:00:00Z",
    status: "running",
    revision: 1,
    updated_at: "2026-12-30T00:01:00Z",
    selected_count: 3,
    delivery_requested_count: null,
    delivery_rejected_count: null,
    checked_count: 3,
    active_count: 1,
    paused_count: 1,
    queued_count: 1,
    completed_count: 0,
    failed_count: 0,
    skipped_count: 0,
    cancelled_count: 0,
    terminal_bytes: 0,
    active_bytes: 100,
    other_bytes: 0,
    transferred_bytes: 100,
    total_bytes: 300,
    ...overrides,
  };
}

function makeBurstPair(
  burstId: string,
  tiffStatus: TaskSceneItem["status"],
  xmlStatus: TaskSceneItem["status"],
): TaskSceneItem[] {
  return [
    {
      item_id: `${burstId}.tiff`,
      scene_id: burstId,
      status: tiffStatus,
      done_bytes: 0,
      total_bytes: 100,
      is_burst_asset: true,
      asset_basenames: ["3.tiff"],
      destination: `/downloads/${burstId}/3.tiff`,
    },
    {
      item_id: `${burstId}.xml`,
      scene_id: burstId,
      status: xmlStatus,
      done_bytes: 0,
      total_bytes: 10,
      is_burst_asset: true,
      asset_basenames: ["3.xml"],
      destination: `/downloads/${burstId}/3.xml`,
    },
  ];
}

test("mapStoreTaskSummaryToApplicationTask projects paused, skipped, and cancelled item counts", () => {
  const mapped = mapStoreTaskSummaryToApplicationTask(
    makeSummary({ paused_count: 2, skipped_count: 1, cancelled_count: 1, selected_count: 6 }),
  );
  assert.equal(mapped.paused_items_count, 2);
  assert.equal(mapped.skipped_items_count, 1);
  assert.equal(mapped.cancelled_items_count, 1);
});

test("computeTaskOverviewSignature changes when paused_items_count changes at same bytes and revision", () => {
  const a = mapStoreTaskSummaryToApplicationTask(makeSummary({ paused_count: 0 }));
  const b = mapStoreTaskSummaryToApplicationTask(makeSummary({ paused_count: 1 }));
  assert.notEqual(computeTaskOverviewSignature([a]), computeTaskOverviewSignature([b]));
});

test("computePartialPausedBadge handles standard scene-unit and terminal tasks", () => {
  assert.deepEqual(
    computePartialPausedBadge({
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      failed_items_count: 0,
      paused_items_count: 1,
    }),
    { count: 1, unit: "scenes" },
  );

  assert.deepEqual(
    computePartialPausedBadge({
      status: "queued",
      items_count: 4,
      completed_items_count: 1,
      failed_items_count: 0,
      paused_items_count: 2,
    }),
    { count: 2, unit: "scenes" },
  );

  assert.equal(
    computePartialPausedBadge({
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      failed_items_count: 0,
      paused_items_count: 0,
    }),
    null,
  );

  assert.equal(
    computePartialPausedBadge({
      status: "running",
      items_count: 1,
      completed_items_count: 0,
      failed_items_count: 0,
      paused_items_count: 1,
    }),
    null,
  );

  assert.equal(
    computePartialPausedBadge({
      status: "paused",
      items_count: 2,
      completed_items_count: 0,
      failed_items_count: 0,
      paused_items_count: 2,
    }),
    null,
  );

  assert.equal(
    computePartialPausedBadge({
      status: "running",
      items_count: 4,
      completed_items_count: 1,
      failed_items_count: 1,
      skipped_items_count: 1,
      paused_items_count: 1,
    }),
    null,
  );

  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        items_count: 2,
        completed_items_count: 0,
        failed_items_count: 0,
        paused_items_count: 0,
      },
      [{ status: "paused" }, { status: "running" }],
      { isPageTruncated: false },
    ),
    { count: 1, unit: "scenes" },
  );

  assert.deepEqual(
    computePartialPausedBadge(
      { status: "running", items_count: 3 },
      [{ status: "paused" }, { status: "active" }, { status: "skipped" }],
      { isPageTruncated: false },
    ),
    { count: 1, unit: "scenes" },
  );
  assert.equal(
    computePartialPausedBadge(
      { status: "running", items_count: 2 },
      [{ status: "paused" }, { status: "skipped" }],
      { isPageTruncated: false },
    ),
    null,
  );

  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        items_count: 120,
        completed_items_count: 20,
        failed_items_count: 0,
        paused_items_count: 3,
      },
      [{ status: "paused" }],
      { isPageTruncated: true },
    ),
    { count: 3, unit: "scenes" },
  );

  for (const terminal of ["completed", "failed", "cancelled", "interrupted"] as const) {
    assert.equal(
      computePartialPausedBadge({
        status: terminal,
        items_count: 3,
        completed_items_count: 1,
        failed_items_count: 0,
        paused_items_count: 1,
      }),
      null,
    );
  }
});

test("computePartialPausedBadge handles Sentinel-1 SLC-BURST tasks without false badges or 2x inflation", () => {
  const burst1 = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B001-BURST";
  const burst2 = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B002-BURST";
  const burst3 = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B003-BURST";

  // (a) 1-Burst (2 raw items) in split-companion state -> ALWAYS null
  const singleBurstItems = makeBurstPair(burst1, "queued", "paused");
  assert.equal(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 2,
        paused_items_count: 1,
        card_summary: { is_burst_task: true, burst_logical_count: 1, burst_completed_count: 0 } as never,
      },
      singleBurstItems,
      { isPageTruncated: false, isBurstTask: true },
    ),
    null,
  );
  // Even without card_summary, full loaded grouped items length === 1 -> null
  assert.equal(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 2,
        paused_items_count: 1,
      },
      singleBurstItems,
      { isPageTruncated: false, isBurstTask: true },
    ),
    null,
  );
  // Unloaded 1-Burst with card_summary.burst_logical_count === 1 -> null
  assert.equal(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 2,
        paused_items_count: 1,
        card_summary: { is_burst_task: true, burst_logical_count: 1, burst_completed_count: 0 } as never,
      },
      null,
      { isBurstTask: true },
    ),
    null,
  );

  // (b) 2-Burst (4 raw items) with 1 Burst paused (2 raw paused):
  // unloaded uses honest file-unit fallback, loaded groups to 1 logical scene
  const twoBurstItems = [
    ...makeBurstPair(burst1, "running", "running"),
    ...makeBurstPair(burst2, "paused", "paused"),
  ];
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 4,
        paused_items_count: 2,
        completed_items_count: 0,
        card_summary: { is_burst_task: true, burst_logical_count: 2, burst_completed_count: 0 } as never,
      },
      null,
      { isBurstTask: true },
    ),
    { count: 2, unit: "files" },
  );
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 4,
        paused_items_count: 2,
        completed_items_count: 0,
        card_summary: { is_burst_task: true, burst_logical_count: 2, burst_completed_count: 0 } as never,
      },
      twoBurstItems,
      { isPageTruncated: false, isBurstTask: true },
    ),
    { count: 1, unit: "scenes" },
  );

  // (c) 3-Burst (6 raw items) with 2 Bursts paused (4 raw paused):
  // unloaded uses honest file-unit fallback, loaded groups to 2 logical scenes
  const threeBurstItems = [
    ...makeBurstPair(burst1, "running", "running"),
    ...makeBurstPair(burst2, "paused", "paused"),
    ...makeBurstPair(burst3, "paused", "paused"),
  ];
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 6,
        paused_items_count: 4,
        completed_items_count: 0,
        card_summary: { is_burst_task: true, burst_logical_count: 3, burst_completed_count: 0 } as never,
      },
      null,
      { isBurstTask: true },
    ),
    { count: 4, unit: "files" },
  );
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 6,
        paused_items_count: 4,
        completed_items_count: 0,
        card_summary: { is_burst_task: true, burst_logical_count: 3, burst_completed_count: 0 } as never,
      },
      threeBurstItems,
      { isPageTruncated: false, isBurstTask: true },
    ),
    { count: 2, unit: "scenes" },
  );

  // (d) Unloaded 3-Burst with 2 split-paused Bursts (1 completed TIFF + 1 paused XML each):
  // never guesses "1 scene paused" from even rawPaused === 2
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 6,
        completed_items_count: 2,
        paused_items_count: 2,
        card_summary: { is_burst_task: true, burst_logical_count: 3, burst_completed_count: 0 } as never,
      },
      null,
      { isBurstTask: true },
    ),
    { count: 2, unit: "files" },
  );

  // (e) 3-Burst with 1 skipped pair + 1 paused pair + 1 running pair:
  // burst_completed_count includes skipped, raw completed_items_count does NOT -> never double-subtract skipped
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 6,
        completed_items_count: 0,
        skipped_items_count: 2,
        paused_items_count: 2,
        card_summary: { is_burst_task: true, burst_logical_count: 3, burst_completed_count: 1 } as never,
      },
      null,
      { isBurstTask: true },
    ),
    { count: 2, unit: "files" },
  );
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 6,
        completed_items_count: 0,
        skipped_items_count: 2,
        paused_items_count: 2,
        card_summary: { is_burst_task: true, burst_logical_count: 3, burst_completed_count: 1 } as never,
      },
      [
        ...makeBurstPair(burst1, "completed", "completed"),
        ...makeBurstPair(burst2, "paused", "paused"),
        ...makeBurstPair(burst3, "running", "running"),
      ],
      { isPageTruncated: false, isBurstTask: true },
    ),
    { count: 1, unit: "scenes" },
  );

  // Truncated multi-page Burst falls back to "files" (never 2x "scenes")
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 120,
        paused_items_count: 4,
        completed_items_count: 10,
      },
      makeBurstPair(burst1, "paused", "paused"),
      { isPageTruncated: true, isBurstTask: true },
    ),
    { count: 4, unit: "files" },
  );

  // Unloaded paired Burst with odd/split raw paused count falls back to "files"
  assert.deepEqual(
    computePartialPausedBadge(
      {
        status: "running",
        dataset: "SLC-BURST",
        items_count: 4,
        paused_items_count: 1,
        completed_items_count: 0,
        card_summary: { is_burst_task: true, burst_logical_count: 2, burst_completed_count: 0 } as never,
      },
      null,
      { isBurstTask: true },
    ),
    { count: 1, unit: "files" },
  );
});

test("computePartialPausedBadge returns file unit for items_unit === 'files' tasks", () => {
  assert.deepEqual(
    computePartialPausedBadge({
      status: "running",
      items_count: 4,
      items_unit: "files",
      completed_items_count: 0,
      paused_items_count: 1,
    }),
    { count: 1, unit: "files" },
  );
  assert.deepEqual(
    computePartialPausedBadge({
      status: "running",
      items_count: 8,
      items_unit: "files",
      completed_items_count: 0,
      paused_items_count: 5,
    }),
    { count: 5, unit: "files" },
  );
});
