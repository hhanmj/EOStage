import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import type { ApplicationTask } from "../../shell/api/types.ts";
import { TaskCard } from "./DesktopDownloadDrawer.tsx";
import { DownloadTaskRow } from "./DownloadTaskRow.tsx";
import { createTauriDesktopShellBridge } from "../../lib/desktopShellBridgeTauri.ts";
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

test("DownloadTaskRow renders live 2 Hz tile telemetry without redundant single-scene-name row and Tauri bridge wires application.xyzTilesSubmitTask (Carbon R1 P0-1 & P2-3)", async () => {
  const invoked: Array<{ cmd: string; args: unknown }> = [];
  const bridge = createTauriDesktopShellBridge(
    {
      invoke: async (cmd: string, args?: unknown) => {
        invoked.push({ cmd, args });
        return {
          task_id: "geodata-xyz_tiles-bridge-1",
          revision: 1,
          status: "queued",
          total_tiles: 100,
          output_path: "/tmp/out/test.pmtiles",
          export_format: "pmtiles",
          resume_fingerprint: "abc",
        };
      },
    } as never,
    "tauri://localhost",
  );
  assert.equal(
    typeof bridge.application.xyzTilesSubmitTask,
    "function",
    "bridge.application.xyzTilesSubmitTask must be wired directly on application",
  );
  const spec = {
    source_key: "wayback_43291",
    wayback_release: "43291",
    bbox: [114.1, 30.4, 114.2, 30.5] as [number, number, number, number],
    zoom_levels: [15],
    export_format: "pmtiles" as const,
    output_dir: "/tmp/out",
  };
  await bridge.application.xyzTilesSubmitTask!(spec);
  assert.equal(invoked[0]?.cmd, "application_xyz_tiles_submit_task");

  const paused: string[] = [];
  const task = makeXyzTask({
    name: "xyz_tiles",
    dataset: "xyz_tiles",
    provider: "open_geodata.xyz_tiles",
    source_provider_id: "open_geodata.xyz_tiles",
    card_summary: { single_scene_name: "Esri Wayback 2026-10-29 · Z18" } as never,
  });
  const view = render(
    <DownloadTaskRow
      task={task}
      onPause={() => {
        paused.push(task.task_id);
      }}
    />,
  );

  act(() => {
    ingestXyzTileProgress({
      task_id: task.task_id,
      completed_tiles: 300,
      skipped_tiles: 50,
      total_tiles: 1000,
      failed_tiles: 0,
      bytes_downloaded: 8 * 1024 * 1024,
      speed_bps: 4.2 * 1024 * 1024,
      eta_seconds: 45,
      phase: "downloading",
      message: null,
    });
  });

  await waitFor(() => {
    const summary = view.getByTestId("task-summary-line").textContent || "";
    assert.ok(view.container.textContent?.includes("Esri Wayback 2026-10-29 · Z18"));
    assert.ok(summary.includes("Esri Wayback ·"), `expected inferred Esri Wayback provider in summary, got: ${summary}`);
    assert.equal(view.container.textContent?.includes("xyz_tiles"), false, "raw xyz_tiles must never leak onto DownloadTaskRow");
    assert.ok(summary.includes("350 / 1,000 瓦片 (35.0%)"), `expected tile progress in summary, got: ${summary}`);
    assert.ok(summary.includes("4.2 MB/s"));
    assert.ok(summary.includes("约 45 秒"));
  });
  assert.equal(
    view.queryByTestId("single-scene-name"),
    null,
    "XYZ tile DownloadTaskRow must suppress redundant single-scene-name line",
  );
  fireEvent.click(view.getByRole("button", { name: /暂停/ }));
  assert.deepEqual(paused, [task.task_id]);
});
