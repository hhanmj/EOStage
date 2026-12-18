import assert from "node:assert/strict";
import test from "node:test";

import {
  sameNisarOutputRoot,
  verifyNisarSubsetTaskEnteredQueue,
} from "./nisarSubsetSubmission.ts";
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
      refreshOverview: async () => {
        refreshed += 1;
      },
      getLatestOverviewTasks: () => null,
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
      refreshOverview: async () => {},
      getLatestOverviewTasks: () => null,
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
      refreshOverview: async () => {
        refreshed += 1;
      },
      getLatestOverviewTasks: () => null,
    });
    assert.deepEqual(outcome, { ready: false }, JSON.stringify(invalid));
  }
  assert.equal(refreshed, 0);
});

test("verifyNisarSubsetTaskEnteredQueue falls back to task overview when an unrelated CoreRestore record fails projection", async () => {
  let overviewTasks: ApplicationTask[] | null = null;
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
    refreshOverview: async () => {
      refreshed += 1;
      overviewTasks = [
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
    getLatestOverviewTasks: () => overviewTasks,
  });

  assert.equal(refreshed, 1);
  assert.deepEqual(outcome, {
    ready: true,
    noticeTone: "neutral",
    noticeText: "NISAR AOI 裁剪任务已创建并进入下载队列。",
  });
});
