import assert from "node:assert/strict";
import test from "node:test";
import {
  ETA_WARMUP_MS,
  LOADING_MIN_VISIBLE_MS,
  REFRESH_TURN_MS,
  computeFullTurnStopMs,
  computeRemainingVisibleHoldMs,
  estimateDownloadTaskEta,
  estimateRemainingEta,
  formatEtaSecondsZh,
} from "./loadingStateMachine.ts";

test("computeRemainingVisibleHoldMs enforces 500ms minimum hold", () => {
  assert.equal(computeRemainingVisibleHoldMs(1000, 1000), LOADING_MIN_VISIBLE_MS);
  assert.equal(computeRemainingVisibleHoldMs(1000, 1300), 200);
  assert.equal(computeRemainingVisibleHoldMs(1000, 1500), 0);
  assert.equal(computeRemainingVisibleHoldMs(1000, 1900), 0);
});

test("computeFullTurnStopMs completes at least one full rotation and lands on integer turn boundary", () => {
  // Instant or short wait completes the first 640ms turn cleanly.
  assert.equal(computeFullTurnStopMs(1000, 1000), REFRESH_TURN_MS);
  assert.equal(computeFullTurnStopMs(1000, 1120), REFRESH_TURN_MS - 120);
  // Already past turn 1: wait remaining time to land cleanly at 1280ms (turn 2).
  assert.equal(computeFullTurnStopMs(1000, 1700), REFRESH_TURN_MS * 2 - 700);
  // Exact boundary stops immediately with 0 remainder.
  assert.equal(computeFullTurnStopMs(1000, 1000 + REFRESH_TURN_MS), 0);
  assert.equal(computeFullTurnStopMs(1000, 1000 + REFRESH_TURN_MS * 2), 0);
});

test("estimateRemainingEta warms up with '估算中…' under 1s and switches to ETA once measurable", () => {
  assert.equal(estimateRemainingEta({ startedAtMs: 1000, nowMs: 1500, completed: 0, total: null }).kind, "hidden");
  assert.equal(estimateRemainingEta({ startedAtMs: 1000, nowMs: 2500, completed: 100, total: 100 }).kind, "hidden");

  const warmup = estimateRemainingEta({
    startedAtMs: 1000,
    nowMs: 1000 + ETA_WARMUP_MS - 100,
    completed: 10,
    total: 100,
    ratePerSecond: 10,
  });
  assert.equal(warmup.kind, "estimating");
  assert.equal(warmup.textZh, "估算中…");

  const zeroRate = estimateRemainingEta({
    startedAtMs: 1000,
    nowMs: 3000,
    completed: 0,
    total: 100,
    ratePerSecond: 0,
  });
  assert.equal(zeroRate.kind, "estimating");
  assert.equal(zeroRate.textZh, "估算中…");

  const active = estimateRemainingEta({
    startedAtMs: 1000,
    nowMs: 2500,
    completed: 50,
    total: 200,
    ratePerSecond: 10,
  });
  assert.equal(active.kind, "eta");
  assert.equal(active.secondsLeft, 15);
  assert.equal(active.textZh, "约 15 秒剩余");

  assert.equal(formatEtaSecondsZh(125), "约 2 分 5 秒剩余");
  assert.equal(formatEtaSecondsZh(3660), "约 1 小时 1 分剩余");
});

test("estimateDownloadTaskEta prefers reported bytes and falls back to multi-item count", () => {
  assert.equal(
    estimateDownloadTaskEta(
      { task_id: "t1", status: "paused", done_bytes: 100, total_bytes: 1000 },
      1000,
      3000
    ).kind,
    "hidden"
  );

  const bytesWarmup = estimateDownloadTaskEta(
    { task_id: "t2", status: "running", done_bytes: 100, total_bytes: 1000, bytes_per_second: 100 },
    1000,
    1400
  );
  assert.equal(bytesWarmup.kind, "estimating");
  assert.equal(bytesWarmup.textZh, "估算中…");

  const bytesEta = estimateDownloadTaskEta(
    { task_id: "t2", status: "running", done_bytes: 200, total_bytes: 1000, bytes_per_second: 100 },
    1000,
    2500
  );
  assert.equal(bytesEta.kind, "eta");
  assert.equal(bytesEta.secondsLeft, 8);
  assert.equal(bytesEta.textZh, "约 8 秒剩余");

  // Archived summary rows with bytes_reported=false fall back cleanly to item count when >1.
  const itemEta = estimateDownloadTaskEta(
    {
      task_id: "t3",
      status: "running",
      done_bytes: 0,
      total_bytes: 500,
      bytes_reported: false,
      items_count: 5,
      completed_items_count: 1,
    },
    1000,
    3000
  );
  assert.equal(itemEta.kind, "eta");
  assert.equal(itemEta.secondsLeft, 8);
});

test("formatEtaSecondsZh formats >=24h durations in days and hours without altering <24h", () => {
  assert.equal(formatEtaSecondsZh(23 * 3600 + 1800), "约 23 小时 30 分剩余");
  assert.equal(formatEtaSecondsZh(86400), "约 1 天剩余");
  assert.equal(formatEtaSecondsZh(90000), "约 1 天 1 小时剩余");
});

test("resumed tasks never divide historical pre-existing bytes or items by session elapsed time", () => {
  const doneBytes = 342.1 * 1024 * 1024 * 1024;
  const totalBytes = 550.4 * 1024 * 1024 * 1024;

  // Resumed 21s ago with 0 live speed and 0 new bytes since resume -> "估算中…" (never "约 13 秒剩余")
  const stalledAfterResume = estimateDownloadTaskEta(
    {
      task_id: "resumed-1",
      status: "running",
      done_bytes: doneBytes,
      total_bytes: totalBytes,
      bytes_per_second: 0,
      items_count: 110,
      completed_items_count: 63,
    },
    1000,
    22000,
    { doneBytes, completedItems: 63 }
  );
  assert.equal(stalledAfterResume.kind, "estimating");
  assert.equal(stalledAfterResume.textZh, "估算中…");

  // Undefined bytes_per_second with 0 new bytes also stays "估算中…"
  const missingSpeedAfterResume = estimateDownloadTaskEta(
    {
      task_id: "resumed-1",
      status: "running",
      done_bytes: doneBytes,
      total_bytes: totalBytes,
      items_count: 110,
      completed_items_count: 63,
    },
    1000,
    22000,
    { doneBytes, completedItems: 63 }
  );
  assert.equal(missingSpeedAfterResume.kind, "estimating");
  assert.equal(missingSpeedAfterResume.textZh, "估算中…");

  // Live speed 200294 B/s (~195.6 KB/s) produces realistic ~12-day ETA
  const liveSpeedEta = estimateDownloadTaskEta(
    {
      task_id: "resumed-1",
      status: "running",
      done_bytes: doneBytes,
      total_bytes: totalBytes,
      bytes_per_second: 200294,
      items_count: 110,
      completed_items_count: 63,
    },
    1000,
    22000,
    { doneBytes, completedItems: 63 }
  );
  assert.equal(liveSpeedEta.kind, "eta");
  assert.match(liveSpeedEta.textZh, /^约 12 天/);

  // Incremental fallback only counts bytes completed since session baseline when ratePerSecond is absent (null/undefined)
  const deltaBytes = 20 * 1024 * 1024; // +20 MB in 10s => 2 MB/s
  const incrementalBytesEta = estimateRemainingEta({
    startedAtMs: 1000,
    nowMs: 11000,
    completed: doneBytes + deltaBytes,
    total: totalBytes,
    ratePerSecond: undefined,
    baselineCompleted: doneBytes,
  });
  assert.equal(incrementalBytesEta.kind, "eta");
  assert.ok((incrementalBytesEta.secondsLeft ?? 0) > 100_000);

  // Authoritative bytes_per_second === 0 NEVER falls back to sessionDelta / elapsed
  // (e.g. local_reuse skipped a 5 GB file in 1.5s while the next scene stalls at 0 B/s)
  const localReuseJump = 5 * 1024 * 1024 * 1024;
  const authoritativeZeroSpeed = estimateDownloadTaskEta(
    {
      task_id: "resumed-local-reuse",
      status: "running",
      done_bytes: doneBytes + localReuseJump,
      total_bytes: totalBytes,
      bytes_per_second: 0,
      items_count: 110,
      completed_items_count: 64,
    },
    1000,
    2500,
    { doneBytes, completedItems: 63 }
  );
  assert.equal(authoritativeZeroSpeed.kind, "estimating");
  assert.equal(authoritativeZeroSpeed.textZh, "估算中…");

  // Item-count fallback with baseline=63: 0 new items -> "估算中…"; +2 items in 10s -> 0.2 items/s -> 225s
  const stalledItems = estimateDownloadTaskEta(
    {
      task_id: "resumed-items",
      status: "running",
      done_bytes: 0,
      total_bytes: null,
      items_count: 110,
      completed_items_count: 63,
    },
    1000,
    22000,
    { doneBytes: 0, completedItems: 63 }
  );
  assert.equal(stalledItems.kind, "estimating");

  const activeItems = estimateDownloadTaskEta(
    {
      task_id: "resumed-items",
      status: "running",
      done_bytes: 0,
      total_bytes: null,
      items_count: 110,
      completed_items_count: 65,
    },
    1000,
    11000,
    { doneBytes: 0, completedItems: 63 }
  );
  assert.equal(activeItems.kind, "eta");
  assert.equal(activeItems.secondsLeft, 225);
});
