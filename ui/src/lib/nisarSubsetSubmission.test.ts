import assert from "node:assert/strict";
import test from "node:test";

import {
  abandonUnstartedNisarSubmission,
  reconcileConfirmedNisarSubmissionBeforeStart,
  sameNisarOutputRoot,
  verifyNisarSubsetTaskEnteredQueue,
  type UnstartedNisarSubmission,
} from "./nisarSubsetSubmission.ts";
import { createTaskOverviewSource } from "../shell/api/taskOverviewSource.ts";
import type { DesktopCoreRestoreSnapshot } from "./desktopShellBridge.ts";
import type { ApplicationTask } from "../shell/api/types.ts";

function buildSnapshot(tasks: unknown[]): DesktopCoreRestoreSnapshot {
  return {
    ok: true,
    readiness: {
      contract: "application.v1",
      status: "ready",
      store_schema_version: 11,
    },
    core: {
      readiness: { schema_version: 11, ready: true },
      workspace_context: null,
      region_aoi: null,
      region_aois: [],
      dem_source_identity: null,
      legacy_task_warnings: [],
      workbench: null,
      tasks,
    },
  } as unknown as DesktopCoreRestoreSnapshot;
}

function nisarTaskPayload(overrides: Record<string, unknown> = {}) {
  return {
    task_id: "nisar-subset-1",
    batch_id: "nisar-batch-1",
    provider_id: "asf.nasa.earthdata",
    created_at: "2026-09-05T00:00:00Z",
    status: "running",
    revision: 2,
    updated_at: "2026-09-05T00:00:01Z",
    selected_count: 2,
    delivery_requested_count: 2,
    delivery_rejected_count: 0,
    checked_count: 0,
    active_count: 1,
    paused_count: 0,
    queued_count: 1,
    completed_count: 0,
    failed_count: 0,
    skipped_count: 0,
    cancelled_count: 0,
    terminal_bytes: 0,
    active_bytes: 0,
    other_bytes: 0,
    transferred_bytes: 0,
    total_bytes: 2048,
    bytes_per_second: 0,
    transfer_active_millis: 0,
    network_bytes_received: 0,
    source_total_bytes: null,
    reusable_verified_bytes: 0,
    reused_verified_bytes: 0,
    active_item: null,
    output_root: "E:\\downloads\\nisar",
    layout: "direct",
    operation: null,
    actionable: true,
    ...overrides,
  };
}

test("sameNisarOutputRoot handles Windows drive case, separators, and trailing slashes", () => {
  assert.equal(sameNisarOutputRoot("E:\\downloads\\nisar", "e:/downloads/nisar/"), true);
  assert.equal(sameNisarOutputRoot("E:\\", "e:/"), true);
  assert.equal(sameNisarOutputRoot("/data/nisar/", "/data/nisar"), true);
  assert.equal(sameNisarOutputRoot("E:\\downloads\\a", "E:\\downloads\\b"), false);
});

test("verifyNisarSubsetTaskEnteredQueue accepts queued/running/completed/paused/failed and rejects cancelled or mismatched tasks", async () => {
  let refreshed = 0;
  for (const status of ["queued", "running", "completed"] as const) {
    const outcome = await verifyNisarSubsetTaskEnteredQueue({
      snapshot: buildSnapshot([nisarTaskPayload({ status })]),
      taskId: "nisar-subset-1",
      expectedOutputRoot: "e:/downloads/nisar/",
      minSelectedCount: 2,
      maxSelectedCount: 2,
      readFreshOverviewTasks: async () => {
        refreshed += 1;
        return [];
      },
    });
    assert.deepEqual(outcome, {
      ready: true,
      noticeTone: "neutral",
      noticeText: "NISAR AOI 裁剪任务已创建并进入下载队列。",
    });
  }
  assert.equal(refreshed, 0);

  for (const status of ["paused", "failed"] as const) {
    const outcome = await verifyNisarSubsetTaskEnteredQueue({
      snapshot: buildSnapshot([nisarTaskPayload({ status })]),
      taskId: "nisar-subset-1",
      expectedOutputRoot: "E:\\downloads\\nisar",
      minSelectedCount: 2,
      maxSelectedCount: 2,
      readFreshOverviewTasks: async () => [],
    });
    assert.deepEqual(outcome, {
      ready: true,
      noticeTone: "neutral",
      noticeText: "NISAR AOI 裁剪任务已创建，请在下载中心查看当前状态。",
    });
  }

  for (const invalid of [
    { status: "cancelled", active_count: 0, paused_count: 0, queued_count: 0, cancelled_count: 2 },
    { output_root: "E:\\other" },
    { selected_count: 1, delivery_requested_count: 1, active_count: 0 },
    { task_id: "different-task" },
  ]) {
    const outcome = await verifyNisarSubsetTaskEnteredQueue({
      snapshot: buildSnapshot([nisarTaskPayload(invalid)]),
      taskId: "nisar-subset-1",
      expectedOutputRoot: "E:\\downloads\\nisar",
      minSelectedCount: 2,
      maxSelectedCount: 2,
      readFreshOverviewTasks: async () => {
        refreshed += 1;
        return [];
      },
    });
    assert.deepEqual(outcome, { ready: false }, JSON.stringify(invalid));
  }
  assert.equal(refreshed, 0);
});

test("verifyNisarSubsetTaskEnteredQueue falls back to fresh task overview when an unrelated CoreRestore record fails projection", async () => {
  let refreshed = 0;
  const corruptedSnapshot = buildSnapshot([
    {
      ...nisarTaskPayload({ task_id: "unrelated-corrupt-task" }),
      operation: { kind: "unknown_future_kind", label: "bad", subtitle: null },
    },
    nisarTaskPayload(),
  ]);

  const outcome = await verifyNisarSubsetTaskEnteredQueue({
    snapshot: corruptedSnapshot,
    taskId: "nisar-subset-1",
    expectedOutputRoot: "E:\\downloads\\nisar",
    minSelectedCount: 1,
    maxSelectedCount: 2,
    readFreshOverviewTasks: async () => {
      refreshed += 1;
      return [
        {
          task_id: "nisar-subset-1",
          batch_id: "nisar-batch-1",
          status: "running",
          created_at: "2026-09-05T00:00:00Z",
          output_dir: "E:\\downloads\\nisar\\",
          items_count: 2,
          bytes_total: 2048,
          bytes_downloaded: 0,
          active_items: [],
          can_pause: true,
          can_resume: false,
          can_cancel: true,
        },
      ];
    },
  });

  assert.equal(refreshed, 1);
  assert.deepEqual(outcome, {
    ready: true,
    noticeTone: "neutral",
    noticeText: "NISAR AOI 裁剪任务已创建并进入下载队列。",
  });
});

test("verifyNisarSubsetTaskEnteredQueue rejects stale cached queued row when fresh overview refresh fails", async () => {
  const staleQueuedTask: ApplicationTask = {
    task_id: "nisar-subset-1",
    batch_id: "nisar-batch-1",
    revision: 1,
    category: "scene_download",
    name: "NISAR",
    provider: "ASF",
    dataset: "NISAR",
    status: "queued",
    done_bytes: 0,
    total_bytes: 2048,
    output_dir: "E:\\downloads\\nisar",
    items_count: 2,
  };
  let shouldFail = false;
  const overviewSource = createTaskOverviewSource({
    fetchTasks: async () => {
      if (shouldFail) {
        throw new Error("backend overview unavailable");
      }
      return [staleQueuedTask];
    },
  });
  await overviewSource.refreshNow();
  assert.equal(overviewSource.getLatest()?.[0]?.status, "queued");

  shouldFail = true;
  const corruptedSnapshot = buildSnapshot([
    {
      ...nisarTaskPayload({ task_id: "unrelated-corrupt-task" }),
      operation: { kind: "unknown_future_kind", label: "bad", subtitle: null },
    },
    nisarTaskPayload(),
  ]);
  const outcome = await verifyNisarSubsetTaskEnteredQueue({
    snapshot: corruptedSnapshot,
    taskId: "nisar-subset-1",
    expectedOutputRoot: "E:\\downloads\\nisar",
    minSelectedCount: 1,
    maxSelectedCount: 2,
    readFreshOverviewTasks: () => overviewSource.refreshFresh(),
  });

  assert.deepEqual(outcome, { ready: false });
  assert.equal(overviewSource.getLatest()?.[0]?.status, "queued");
  assert.ok(overviewSource.getLastError() instanceof Error);
});

function confirmedSubmission(taskId = "nisar-subset-paused-1"): UnstartedNisarSubmission {
  return {
    sessionKey: "k1",
    taskId,
    createdAt: "2026-09-05T00:00:00Z",
    confirmedRequest: {
      source_batch_id: "batch-1",
      expected_workbench_revision: 1,
      items: [],
      task_id: taskId,
      output_root: "/data/nisar",
      layout: "direct",
      concurrency: 1,
      created_at: "2026-09-05T00:00:00Z",
    },
  };
}

test("abandonUnstartedNisarSubmission skips unconfirmed submissions and cancels only fresh paused tasks", async () => {
  let freshCalls = 0;
  let cancelCalls: Array<{ taskId: string; revision: number }> = [];
  let refreshCalls = 0;

  const none = await abandonUnstartedNisarSubmission({
    submission: { ...confirmedSubmission(), confirmedRequest: null },
    readFreshOverviewTasks: async () => {
      freshCalls += 1;
      return [];
    },
    cancelTask: async (taskId, revision) => {
      cancelCalls.push({ taskId, revision });
    },
    refreshOverview: async () => {
      refreshCalls += 1;
    },
  });
  assert.deepEqual(none, { outcome: "none" });
  assert.equal(freshCalls, 0);
  assert.equal(cancelCalls.length, 0);

  const cancelled = await abandonUnstartedNisarSubmission({
    submission: confirmedSubmission("task-paused"),
    readFreshOverviewTasks: async () => [
      {
        task_id: "task-paused",
        revision: 3,
        category: "scene_download",
        name: "NISAR",
        provider: "ASF",
        dataset: "NISAR",
        status: "paused",
        done_bytes: 0,
        total_bytes: 100,
      },
    ],
    cancelTask: async (taskId, revision) => {
      cancelCalls.push({ taskId, revision });
    },
    refreshOverview: async () => {
      refreshCalls += 1;
    },
  });
  assert.equal(cancelled.outcome, "cancelled");
  assert.deepEqual(cancelCalls, [{ taskId: "task-paused", revision: 3 }]);
  assert.equal(refreshCalls, 1);

  cancelCalls = [];
  const active = await abandonUnstartedNisarSubmission({
    submission: confirmedSubmission("task-running"),
    readFreshOverviewTasks: async () => [
      {
        task_id: "task-running",
        revision: 4,
        category: "scene_download",
        name: "NISAR",
        provider: "ASF",
        dataset: "NISAR",
        status: "running",
        done_bytes: 10,
        total_bytes: 100,
      },
    ],
    cancelTask: async (taskId, revision) => {
      cancelCalls.push({ taskId, revision });
    },
    refreshOverview: async () => {},
  });
  assert.equal(active.outcome, "already_active");
  assert.equal(cancelCalls.length, 0);

  const lookupFailed = await abandonUnstartedNisarSubmission({
    submission: confirmedSubmission("task-unknown"),
    readFreshOverviewTasks: async () => {
      throw new Error("overview down");
    },
    cancelTask: async () => {
      throw new Error("must not be called");
    },
    refreshOverview: async () => {},
    onError: (err) => (err instanceof Error ? err.message : String(err)),
  });
  assert.equal(lookupFailed.outcome, "cancel_failed");
  assert.ok(lookupFailed.outcome === "cancel_failed" && lookupFailed.errorText.includes("overview down"));

  const cancelFailed = await abandonUnstartedNisarSubmission({
    submission: confirmedSubmission("task-stuck"),
    readFreshOverviewTasks: async () => [
      {
        task_id: "task-stuck",
        revision: 2,
        category: "scene_download",
        name: "NISAR",
        provider: "ASF",
        dataset: "NISAR",
        status: "paused",
        done_bytes: 0,
        total_bytes: 100,
      },
    ],
    cancelTask: async () => {
      throw new Error("revision locked");
    },
    refreshOverview: async () => {},
    onError: (err) => (err instanceof Error ? err.message : String(err)),
  });
  assert.equal(cancelFailed.outcome, "cancel_failed");
  assert.ok(cancelFailed.outcome === "cancel_failed" && cancelFailed.errorText.includes("revision locked"));
});

test("reconcileConfirmedNisarSubmissionBeforeStart finishes accepted active/terminal tasks and defers paused/cancelled/mismatched/error", async () => {
  for (const status of ["queued", "running", "completed"] as const) {
    const result = await reconcileConfirmedNisarSubmissionBeforeStart({
      taskId: "nisar-subset-retry-1",
      expectedOutputRoot: "e:/downloads/nisar/",
      minSelectedCount: 1,
      maxSelectedCount: 1,
      readFreshOverviewTasks: async () => [
        {
          task_id: "nisar-subset-retry-1",
          revision: 3,
          category: "scene_download",
          name: "NISAR",
          provider: "ASF",
          dataset: "NISAR",
          status,
          done_bytes: 100,
          total_bytes: 100,
          output_dir: "E:\\downloads\\nisar",
          items_count: 1,
        },
      ],
    });
    assert.deepEqual(result, {
      ready: true,
      noticeTone: "neutral",
      noticeText: "NISAR AOI 裁剪任务已创建并进入下载队列。",
    });
  }

  const failed = await reconcileConfirmedNisarSubmissionBeforeStart({
    taskId: "nisar-subset-retry-1",
    expectedOutputRoot: "/data/nisar",
    minSelectedCount: 1,
    maxSelectedCount: 1,
    readFreshOverviewTasks: async () => [
      {
        task_id: "nisar-subset-retry-1",
        revision: 3,
        category: "scene_download",
        name: "NISAR",
        provider: "ASF",
        dataset: "NISAR",
        status: "failed",
        done_bytes: 10,
        total_bytes: 100,
        output_dir: "/data/nisar/",
        items_count: 1,
      },
    ],
  });
  assert.deepEqual(failed, {
    ready: true,
    noticeTone: "neutral",
    noticeText: "NISAR AOI 裁剪任务已创建，请在下载中心查看当前状态。",
  });

  for (const status of ["paused", "cancelled"] as const) {
    const result = await reconcileConfirmedNisarSubmissionBeforeStart({
      taskId: "nisar-subset-retry-1",
      expectedOutputRoot: "/data/nisar",
      minSelectedCount: 1,
      maxSelectedCount: 1,
      readFreshOverviewTasks: async () => [
        {
          task_id: "nisar-subset-retry-1",
          revision: 2,
          category: "scene_download",
          name: "NISAR",
          provider: "ASF",
          dataset: "NISAR",
          status,
          done_bytes: 0,
          total_bytes: 100,
          output_dir: "/data/nisar",
          items_count: 1,
        },
      ],
    });
    assert.equal(result, null, `expected null for status=${status}`);
  }

  const mismatched = await reconcileConfirmedNisarSubmissionBeforeStart({
    taskId: "nisar-subset-retry-1",
    expectedOutputRoot: "/data/nisar",
    minSelectedCount: 1,
    maxSelectedCount: 1,
    readFreshOverviewTasks: async () => [
      {
        task_id: "nisar-subset-retry-1",
        revision: 3,
        category: "scene_download",
        name: "NISAR",
        provider: "ASF",
        dataset: "NISAR",
        status: "completed",
        done_bytes: 100,
        total_bytes: 100,
        output_dir: "/other/dir",
        items_count: 1,
      },
    ],
  });
  assert.equal(mismatched, null);

  const overviewError = await reconcileConfirmedNisarSubmissionBeforeStart({
    taskId: "nisar-subset-retry-1",
    expectedOutputRoot: "/data/nisar",
    minSelectedCount: 1,
    maxSelectedCount: 1,
    readFreshOverviewTasks: async () => {
      throw new Error("overview down");
    },
  });
  assert.equal(overviewError, null);
});
