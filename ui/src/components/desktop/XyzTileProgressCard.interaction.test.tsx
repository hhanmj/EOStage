import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import type { ApplicationTask } from "../../shell/api/types.ts";
import { TaskCard } from "./DesktopDownloadDrawer.tsx";
import {
  ingestXyzTileProgress,
  resetXyzTileProgressStore,
} from "../../lib/xyzTileProgressStore.ts";

function makeXyzTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "geodata-xyz_tiles-wuhan-001",
    revision: 2,
    name: "Esri Wayback 2026-10-29 · Z18",
    category: "scene_download",
    status: "running",
    provider: "XYZ Tiles (wayback_43291)",
    dataset: "xyz_tiles",
    done_bytes: 0,
    total_bytes: 0,
    speed_formatted: null,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "/tmp/eostage-tiles-out",
    created_at: "2026-12-27T10:00:00Z",
    updated_at: "2026-12-27T10:01:00Z",
    ...overrides,
  } as ApplicationTask;
}

test.afterEach(() => {
  cleanup();
  resetXyzTileProgressStore();
});

test("TaskCard renders live 2 Hz XYZ tile counter, human provider label, speed, ETA, packaging phase, and pause/cancel controls", async () => {
  const paused: string[] = [];
  const cancelled: string[] = [];
  const task = makeXyzTask();
  const view = render(
    <TaskCard
      task={task}
      onPause={() => {
        paused.push(task.task_id);
      }}
      onCancel={() => {
        cancelled.push(task.task_id);
      }}
    />,
  );

  // Provider label normalizes raw `XYZ Tiles (wayback_43291)` to `Esri Wayback`
  assert.ok(view.container.textContent?.includes("Esri Wayback"), "provider header must show human-readable Esri Wayback");
  assert.ok(!view.container.textContent?.includes("wayback_43291"), "raw snake_case source key must not leak into card header");

  // Stream live downloading telemetry
  act(() => {
    ingestXyzTileProgress({
      task_id: task.task_id,
      completed_tiles: 12000,
      skipped_tiles: 450,
      total_tiles: 500585,
      failed_tiles: 2,
      bytes_downloaded: 298 * 1024 * 1024,
      speed_bps: 12.8 * 1024 * 1024,
      eta_seconds: 840,
      phase: "downloading",
      message: null,
    });
  });

  await waitFor(() => {
    const progressEl = view.getByTestId("task-card-tile-progress");
    assert.ok(progressEl.textContent?.includes("12,450"));
    assert.ok(progressEl.textContent?.includes("500,585"));
    assert.ok(progressEl.textContent?.includes("2.5%"));
  });
  assert.ok(view.container.textContent?.includes("12.8 MB/s"));
  assert.ok(view.getByTestId("task-card-eta").textContent?.includes("14"));
  assert.ok(view.container.textContent?.includes("失败 2"));

  // Pause and Cancel controls stay wired and clickable
  fireEvent.click(view.getByRole("button", { name: /暂停/ }));
  fireEvent.click(view.getByRole("button", { name: /取消/ }));
  assert.deepEqual(paused, [task.task_id]);
  assert.deepEqual(cancelled, [task.task_id]);

  // Packaging phase switches to packaging message and indeterminate bar
  act(() => {
    ingestXyzTileProgress({
      task_id: task.task_id,
      completed_tiles: 500585,
      skipped_tiles: 0,
      total_tiles: 500585,
      failed_tiles: 0,
      bytes_downloaded: 14 * 1024 * 1024 * 1024,
      speed_bps: 0,
      eta_seconds: null,
      phase: "packaging",
      message: null,
    });
  });
  await waitFor(() => {
    assert.ok(view.container.textContent?.includes("正在打包封装"));
    assert.ok(view.container.querySelector(".progress-indeterminate-bar"));
  });

  // Authoritative SQLite paused status forces 0 B/s and hides ETA
  view.rerender(<TaskCard task={makeXyzTask({ status: "paused" })} />);
  await waitFor(() => {
    assert.ok(view.container.textContent?.includes("0 B/s"));
    assert.equal(view.queryByTestId("task-card-eta"), null);
  });
});
