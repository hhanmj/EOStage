import "../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { within } from "@testing-library/react";

import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../lib/desktopShellBridge";
import {
  readLastDownloadDir,
  resetLastDownloadDirCacheForTests,
  writeLastDownloadDir,
} from "../lib/lastDownloadDir";
import { TaskSourceBatchPanel } from "./TaskSourceBatchPanel";

const { cleanup, fireEvent, render, screen, waitFor } = await import("@testing-library/react");

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetLastDownloadDirCacheForTests();
  window.localStorage.clear();
});

function installBatchBridge(opts: {
  seenDefaultPaths: Array<string | undefined>;
  pickedPath?: string;
  successorOk?: boolean;
  onSuccessorCall?: (req: Record<string, unknown>) => void;
}) {
  let successorCreated = false;
  let createdTaskId = "";
  let createdItemIds: string[] = [];

  registerTestDesktopShellBridge({
    kind: "tauri",
    ready: async () => true,
    application: {
      taskSourceBatchPage: async (req: { task_id: string }) => {
        if (successorCreated && req.task_id === createdTaskId) {
          return {
            ok: true,
            page: {
              task_id: createdTaskId,
              task_revision: 1,
              task_status: "queued",
              source_batch_id: "batch-hist-1",
              page_index: 0,
              page_size: 200,
              total_count: createdItemIds.length,
              items: createdItemIds.map((id, idx) => ({
                ordinal: idx,
                item: {
                  item_id: id,
                  provider_id: "asf.catalog",
                  display_name: id,
                  acquisition_datetime: "2020-01-02T00:00:00Z",
                  footprint_geojson: null,
                  metadata: { dataset: "SENTINEL-1" },
                  payload: {},
                },
                belongs_to_task: true,
                task_status: "queued",
                checked: true,
                bytes_completed: 0,
                total_bytes: null,
                bytes_per_second: 0,
                failure: null,
              })),
            },
          };
        }
        return {
          ok: true,
          page: {
            task_id: "task-completed-1",
            task_revision: 3,
            task_status: "completed",
            source_batch_id: "batch-hist-1",
            page_index: 0,
            page_size: 24,
            total_count: 2,
            items: [
              {
                ordinal: 0,
                item: {
                  item_id: "scene-1",
                  provider_id: "asf.catalog",
                  display_name: "S1A_SCENE_1",
                  acquisition_datetime: "2020-01-01T00:00:00Z",
                  footprint_geojson: null,
                  metadata: { dataset: "SENTINEL-1" },
                  payload: {},
                },
                belongs_to_task: true,
                task_status: "completed",
                checked: true,
                bytes_completed: 100,
                total_bytes: 100,
                bytes_per_second: 0,
                failure: null,
              },
              {
                ordinal: 1,
                item: {
                  item_id: "scene-2",
                  provider_id: "asf.catalog",
                  display_name: "S1A_SCENE_2",
                  acquisition_datetime: "2020-01-02T00:00:00Z",
                  footprint_geojson: null,
                  metadata: { dataset: "SENTINEL-1" },
                  payload: {},
                },
                belongs_to_task: false,
                task_status: null,
                checked: false,
                bytes_completed: 0,
                total_bytes: null,
                bytes_per_second: 0,
                failure: null,
              },
            ],
          },
        };
      },
      createTaskFromHistoricalSourceBatch: async (req: Record<string, unknown>) => {
        opts.onSuccessorCall?.(req);
        if (opts.successorOk === false) {
          return { ok: false, error: "simulated failure", code: "ERR_SIM" };
        }
        successorCreated = true;
        createdTaskId = String(req.new_task_id ?? "");
        createdItemIds = Array.isArray(req.item_ids) ? (req.item_ids as string[]) : [];
        return { ok: true, task_id: createdTaskId };
      },
    } as never,
    window: {} as never,
    dialog: {
      pickOpenFile: async () => ({ ok: true, path: "" }),
      pickOpenFiles: async () => ({ ok: true, path: "", paths: [] }),
      pickDirectory: async (_title?: string, defaultPath?: string) => {
        opts.seenDefaultPaths.push(defaultPath);
        return opts.pickedPath !== undefined
          ? { ok: true, path: opts.pickedPath }
          : { ok: true, path: "" };
      },
    },
  });
}

async function openSuccessorModal() {
  await waitFor(() => assert.ok(screen.getByText("S1A_SCENE_2")));
  const checkbox = screen.getByRole("checkbox", { name: /S1A_SCENE_2/ }) as HTMLInputElement;
  fireEvent.click(checkbox);
  const submitBtn = await waitFor(() => {
    const btns = screen.getAllByRole("button");
    const found = btns.find((b) =>
      /创建新下载任务|创建新任务|新建下载任务|Create new task|新タスク/i.test(b.textContent || ""),
    );
    assert.ok(found !== undefined, "expected successor submit button");
    return found;
  });
  fireEvent.click(submitBtn);
  return await screen.findByRole("dialog", { name: "确认下载任务" });
}

test("TaskSourceBatchPanel falls back to last/default dir when task outputDir is empty, respects user edits, resets to default, and persists only on successor success", async () => {
  const seenDefaultPaths: Array<string | undefined> = [];
  const calls: Array<Record<string, unknown>> = [];
  installBatchBridge({
    seenDefaultPaths,
    pickedPath: "/data/picked-successor",
    successorOk: true,
    onSuccessorCall: (req) => calls.push(req),
  });

  // Remember a valid last-used directory before opening the panel.
  writeLastDownloadDir("/data/last-used-dir");

  render(
    <TaskSourceBatchPanel
      taskId="task-completed-1"
      taskStatus="completed"
      taskCategory="scene_download"
      taskType="sentinel1_slc"
      datasetLabel="SENTINEL-1"
      sourceProviderId="asf.catalog"
      outputDir=""
      defaultOutputRoot="/data/settings-default"
      newTaskPolicyReady={true}
      newTaskConcurrency={2}
      newTaskDownloadLayout="direct"
    />,
  );

  // 1. Historical task outputDir is empty -> falls back to last_output_dir.
  const dialog = await openSuccessorModal();
  const input = within(dialog).getByLabelText("目的目录") as HTMLInputElement;
  assert.equal(input.value, "/data/last-used-dir");

  // 2. User types an edit -> browse forwards the edited path, not empty/default.
  fireEvent.change(input, { target: { value: "/data/manual-edit" } });
  const browseBtn = within(dialog).getByRole("button", { name: "选择目录" }) as HTMLButtonElement;
  fireEvent.click(browseBtn);
  await waitFor(() => {
    assert.deepEqual(seenDefaultPaths, ["/data/manual-edit"]);
    assert.equal(input.value, "/data/picked-successor");
  });
  // Browsing must NOT persist last_output_dir yet.
  assert.equal(readLastDownloadDir(), "/data/last-used-dir");

  // 3. Reset to default snaps back to defaultOutputRoot without mutating last_output_dir.
  const resetBtn = within(dialog).getByTestId("reset-default-download-dir");
  fireEvent.click(resetBtn);
  assert.equal(input.value, "/data/settings-default");
  assert.equal(readLastDownloadDir(), "/data/last-used-dir");
  assert.ok(within(dialog).queryByTestId("reset-default-download-dir") === null);

  // 4. User enters a confirmed path and creates the successor task -> persists last_output_dir.
  fireEvent.change(input, { target: { value: "/data/confirmed-successor" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));
  await waitFor(() => {
    assert.equal(calls.length, 1);
    assert.equal(calls[0]?.output_root, "/data/confirmed-successor");
    assert.equal(readLastDownloadDir(), "/data/confirmed-successor");
  });
});

test("TaskSourceBatchPanel does not persist last_output_dir when successor creation fails", async () => {
  const seenDefaultPaths: Array<string | undefined> = [];
  installBatchBridge({
    seenDefaultPaths,
    successorOk: false,
  });

  writeLastDownloadDir("/data/previous-good");

  render(
    <TaskSourceBatchPanel
      taskId="task-completed-1"
      taskStatus="completed"
      taskCategory="scene_download"
      taskType="sentinel1_slc"
      datasetLabel="SENTINEL-1"
      sourceProviderId="asf.catalog"
      outputDir=""
      defaultOutputRoot="/data/settings-default"
      newTaskPolicyReady={true}
      newTaskConcurrency={2}
      newTaskDownloadLayout="direct"
    />,
  );

  const dialog = await openSuccessorModal();
  const input = within(dialog).getByLabelText("目的目录") as HTMLInputElement;
  fireEvent.change(input, { target: { value: "/data/failed-successor" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "创建下载任务" }));

  await waitFor(() => {
    assert.ok(screen.getAllByRole("alert").length > 0);
  });
  assert.equal(readLastDownloadDir(), "/data/previous-good");
});

test("TaskSourceBatchPanel resets task-scoped edited successor directory when switching taskId", async () => {
  const seenDefaultPaths: Array<string | undefined> = [];
  registerTestDesktopShellBridge({
    kind: "tauri",
    ready: async () => true,
    application: {
      taskSourceBatchPage: async (req: { task_id: string }) => ({
        ok: true,
        page: {
          task_id: req.task_id,
          task_revision: 3,
          task_status: "completed",
          source_batch_id: `batch-${req.task_id}`,
          page_index: 0,
          page_size: 24,
          total_count: 2,
          items: [
            {
              ordinal: 0,
              item: {
                item_id: `${req.task_id}-scene-1`,
                provider_id: "asf.catalog",
                display_name: "S1A_SCENE_1",
                acquisition_datetime: "2020-01-01T00:00:00Z",
                footprint_geojson: null,
                metadata: { dataset: "SENTINEL-1" },
                payload: {},
              },
              belongs_to_task: true,
              task_status: "completed",
              checked: true,
              bytes_completed: 100,
              total_bytes: 100,
              bytes_per_second: 0,
              failure: null,
            },
            {
              ordinal: 1,
              item: {
                item_id: `${req.task_id}-scene-2`,
                provider_id: "asf.catalog",
                display_name: "S1A_SCENE_2",
                acquisition_datetime: "2020-01-02T00:00:00Z",
                footprint_geojson: null,
                metadata: { dataset: "SENTINEL-1" },
                payload: {},
              },
              belongs_to_task: false,
              task_status: null,
              checked: false,
              bytes_completed: 0,
              total_bytes: null,
              bytes_per_second: 0,
              failure: null,
            },
          ],
        },
      }),
    } as never,
    window: {} as never,
    dialog: {
      pickOpenFile: async () => ({ ok: true, path: "" }),
      pickOpenFiles: async () => ({ ok: true, path: "", paths: [] }),
      pickDirectory: async (_title?: string, defaultPath?: string) => {
        seenDefaultPaths.push(defaultPath);
        return { ok: true, path: "" };
      },
    },
  });

  const { rerender } = render(
    <TaskSourceBatchPanel
      taskId="task-A"
      taskStatus="completed"
      taskCategory="scene_download"
      taskType="sentinel1_slc"
      datasetLabel="SENTINEL-1"
      sourceProviderId="asf.catalog"
      outputDir="/data/task-A-dir"
      defaultOutputRoot="/data/settings-default"
      newTaskPolicyReady={true}
      newTaskConcurrency={2}
      newTaskDownloadLayout="direct"
    />,
  );

  // Edit directory inside Task A's successor confirmation dialog.
  const dialogA = await openSuccessorModal();
  const inputA = within(dialogA).getByLabelText("目的目录") as HTMLInputElement;
  assert.equal(inputA.value, "/data/task-A-dir");
  fireEvent.change(inputA, { target: { value: "/data/task-A-edited" } });
  assert.equal(inputA.value, "/data/task-A-edited");

  // Switch panel to Task B while Task A's edited value is active.
  rerender(
    <TaskSourceBatchPanel
      taskId="task-B"
      taskStatus="completed"
      taskCategory="scene_download"
      taskType="sentinel1_slc"
      datasetLabel="SENTINEL-1"
      sourceProviderId="asf.catalog"
      outputDir="/data/task-B-dir"
      defaultOutputRoot="/data/settings-default"
      newTaskPolicyReady={true}
      newTaskConcurrency={2}
      newTaskDownloadLayout="direct"
    />,
  );

  await waitFor(() => assert.ok(screen.getByText("batch-task-B", { exact: false })));
  const dialogB = await openSuccessorModal();
  const inputB = within(dialogB).getByLabelText("目的目录") as HTMLInputElement;
  assert.equal(inputB.value, "/data/task-B-dir");
  fireEvent.click(within(dialogB).getByRole("button", { name: "选择目录" }));
  await waitFor(() => assert.deepEqual(seenDefaultPaths, ["/data/task-B-dir"]));
});
