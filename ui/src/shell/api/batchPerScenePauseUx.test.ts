import assert from "node:assert/strict";
import test from "node:test";
import { computePartialPausedSceneCount } from "../../components/desktop/downloadFilterLogic.ts";
import { mapStoreTaskSummaryToApplicationTask } from "./production.ts";
import { computeTaskOverviewSignature } from "./taskOverviewSource.ts";
import type { StoreTaskSummary } from "./types.ts";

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

test("computePartialPausedSceneCount shows partial count only while task stays running or queued with unpaused remaining items", () => {
  // Running batch with 1 paused + 1 running -> 1
  assert.equal(
    computePartialPausedSceneCount({
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      failed_items_count: 0,
      paused_items_count: 1,
    }),
    1,
  );

  // Queued batch with 2 paused + 1 completed + 1 queued -> 2
  assert.equal(
    computePartialPausedSceneCount({
      status: "queued",
      items_count: 4,
      completed_items_count: 1,
      failed_items_count: 0,
      paused_items_count: 2,
    }),
    2,
  );

  // Zero paused -> 0
  assert.equal(
    computePartialPausedSceneCount({
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      failed_items_count: 0,
      paused_items_count: 0,
    }),
    0,
  );

  // Single-scene task -> 0
  assert.equal(
    computePartialPausedSceneCount({
      status: "running",
      items_count: 1,
      completed_items_count: 0,
      failed_items_count: 0,
      paused_items_count: 1,
    }),
    0,
  );

  // Whole task paused (all remaining items paused) -> 0
  assert.equal(
    computePartialPausedSceneCount({
      status: "paused",
      items_count: 2,
      completed_items_count: 0,
      failed_items_count: 0,
      paused_items_count: 2,
    }),
    0,
  );

  // Stale running snapshot where all remaining non-terminal items are paused -> 0
  assert.equal(
    computePartialPausedSceneCount({
      status: "running",
      items_count: 4,
      completed_items_count: 1,
      failed_items_count: 1,
      skipped_items_count: 1,
      paused_items_count: 1,
    }),
    0,
  );

  // Loaded full page overrides stale summary count
  assert.equal(
    computePartialPausedSceneCount(
      {
        status: "running",
        items_count: 2,
        completed_items_count: 0,
        failed_items_count: 0,
        paused_items_count: 0,
      },
      [
        { status: "paused" },
        { status: "running" },
      ],
      { isPageTruncated: false },
    ),
    1,
  );

  // TaskPageItemProjection statuses ("active" and "skipped") work identically
  assert.equal(
    computePartialPausedSceneCount(
      {
        status: "running",
        items_count: 3,
      },
      [
        { status: "paused" },
        { status: "active" },
        { status: "skipped" },
      ],
      { isPageTruncated: false },
    ),
    1,
  );
  assert.equal(
    computePartialPausedSceneCount(
      {
        status: "running",
        items_count: 2,
      },
      [
        { status: "paused" },
        { status: "skipped" },
      ],
      { isPageTruncated: false },
    ),
    0,
  );

  // Truncated page falls back to task-level counts rather than partial page rows
  assert.equal(
    computePartialPausedSceneCount(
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
    3,
  );

  // Terminal states never show badge
  for (const terminal of ["completed", "failed", "cancelled", "interrupted"] as const) {
    assert.equal(
      computePartialPausedSceneCount({
        status: terminal,
        items_count: 3,
        completed_items_count: 1,
        failed_items_count: 0,
        paused_items_count: 1,
      }),
      0,
    );
  }
});
