import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import type { ApplicationTask } from "../../shell/api/types";
import { TaskCard, TaskDetailView } from "./DesktopDownloadDrawer";
import { DownloadTaskRow } from "./DownloadTaskRow";

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  setCurrentLocale("zh-CN");
});

function makeBatchTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "batch-pause-ux-1",
    revision: 2,
    category: "scene_download",
    name: "Sentinel-1 Batch",
    provider: "ASF",
    dataset: "SENTINEL-1",
    status: "running",
    done_bytes: 512,
    total_bytes: 2048,
    items_count: 2,
    completed_items_count: 0,
    failed_items_count: 0,
    paused_items_count: 1,
    output_dir: "fixture-output",
    scene_items: [
      { item_id: "item-a", scene_id: "SCENE_A", status: "running", done_bytes: 512, total_bytes: 1024 },
      { item_id: "item-b", scene_id: "SCENE_B", status: "paused", done_bytes: 0, total_bytes: 1024 },
    ],
    ...overrides,
  };
}

test("per-scene pause/resume buttons use explicit scene-scoped labels and dispatch item_id without pausing whole task", async () => {
  let taskPauseCalls = 0;
  let taskResumeCalls = 0;
  const itemActions: Array<{ itemId: string | undefined; action: string }> = [];

  const view = render(
    <I18nProvider>
      <DownloadTaskRow
        task={makeBatchTask()}
        onPause={async () => {
          taskPauseCalls += 1;
        }}
        onResume={async () => {
          taskResumeCalls += 1;
        }}
        onItemAction={async (_task, item, action) => {
          itemActions.push({ itemId: item.item_id, action });
        }}
      />
    </I18nProvider>,
  );

  // Card header pause button explicitly targets the entire task
  const taskPauseBtn = view.getByRole("button", { name: "暂停整个任务" });
  assert.equal(taskPauseBtn.getAttribute("title"), "暂停整个任务");

  // Expand batch scene rows
  fireEvent.click(view.getByRole("button", { name: /展开分景/ }));

  const scenePauseBtn = view.getByRole("button", { name: "暂停此分景：SCENE_A" });
  assert.equal(scenePauseBtn.getAttribute("title"), "暂停此分景（其余分景继续下载）");
  assert.equal(scenePauseBtn.getAttribute("data-action-scope"), "scene");
  assert.match(scenePauseBtn.className, /rounded-full/);
  assert.match(scenePauseBtn.className, /text-xs/);

  const sceneResumeBtn = view.getByRole("button", { name: "继续此分景：SCENE_B" });
  assert.equal(sceneResumeBtn.getAttribute("title"), "继续此分景下载");
  assert.equal(sceneResumeBtn.getAttribute("data-action-scope"), "scene");
  assert.match(sceneResumeBtn.className, /rounded-full/);

  fireEvent.click(scenePauseBtn);
  await waitFor(() => {
    assert.deepEqual(itemActions, [{ itemId: "item-a", action: "pause" }]);
  });
  await waitFor(() => {
    assert.equal((sceneResumeBtn as HTMLButtonElement).disabled, false);
  });
  fireEvent.click(sceneResumeBtn);
  await waitFor(() => {
    assert.deepEqual(itemActions, [
      { itemId: "item-a", action: "pause" },
      { itemId: "item-b", action: "resume" },
    ]);
  });

  assert.equal(taskPauseCalls, 0);
  assert.equal(taskResumeCalls, 0);
});

test("running multi-scene batch displays localized partial-paused badge across zh-CN, en, and ja and hides it when pausedCount is 0 or task is paused", () => {
  // zh-CN: 1 paused + 1 running
  const rowView = render(
    <I18nProvider>
      <DownloadTaskRow task={makeBatchTask()} />
    </I18nProvider>,
  );
  const badge = rowView.getByTestId("partial-paused-badge");
  assert.equal(badge.textContent?.trim(), "1 景已暂停");
  assert.match(badge.className, /text-xs/);

  // Hide when paused_items_count === 0 and all scenes running
  rowView.rerender(
    <I18nProvider>
      <DownloadTaskRow
        task={makeBatchTask({
          paused_items_count: 0,
          scene_items: [
            { item_id: "item-a", scene_id: "SCENE_A", status: "running", done_bytes: 512, total_bytes: 1024 },
            { item_id: "item-b", scene_id: "SCENE_B", status: "running", done_bytes: 256, total_bytes: 1024 },
          ],
        })}
      />
    </I18nProvider>,
  );
  assert.equal(rowView.queryByTestId("partial-paused-badge") === null, true);

  // Hide when whole task status is paused (all remaining items paused)
  rowView.rerender(
    <I18nProvider>
      <DownloadTaskRow
        task={makeBatchTask({
          status: "paused",
          paused_items_count: 2,
          scene_items: [
            { item_id: "item-a", scene_id: "SCENE_A", status: "paused", done_bytes: 512, total_bytes: 1024 },
            { item_id: "item-b", scene_id: "SCENE_B", status: "paused", done_bytes: 0, total_bytes: 1024 },
          ],
        })}
      />
    </I18nProvider>,
  );
  assert.equal(rowView.queryByTestId("partial-paused-badge") === null, true);
  cleanup();

  // English singular + plural + TaskCard + TaskDetailView
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  setCurrentLocale("en");
  const cardView = render(
    <I18nProvider>
      <TaskCard task={makeBatchTask()} onPause={() => {}} />
    </I18nProvider>,
  );
  assert.equal(cardView.getByTestId("partial-paused-badge").textContent?.trim(), "1 scene paused");
  assert.equal(cardView.getByRole("button", { name: "Pause entire task" }).getAttribute("title"), "Pause entire task");

  cardView.rerender(
    <I18nProvider>
      <TaskCard
        task={makeBatchTask({
          items_count: 3,
          paused_items_count: 2,
          scene_items: [
            { item_id: "item-a", scene_id: "SCENE_A", status: "running", done_bytes: 512, total_bytes: 1024 },
            { item_id: "item-b", scene_id: "SCENE_B", status: "paused", done_bytes: 0, total_bytes: 1024 },
            { item_id: "item-c", scene_id: "SCENE_C", status: "paused", done_bytes: 0, total_bytes: 1024 },
          ],
        })}
        onPause={() => {}}
      />
    </I18nProvider>,
  );
  assert.equal(cardView.getByTestId("partial-paused-badge").textContent?.trim(), "2 scenes paused");
  cleanup();

  // Japanese in TaskDetailView + DownloadTaskRow scene button labels
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  setCurrentLocale("ja");
  const detailView = render(
    <I18nProvider>
      <TaskDetailView task={makeBatchTask()} />
    </I18nProvider>,
  );
  assert.equal(detailView.getByTestId("partial-paused-badge").textContent?.trim(), "1件一時停止");
  cleanup();

  const jaRowView = render(
    <I18nProvider>
      <DownloadTaskRow task={makeBatchTask()} onPause={() => {}} onItemAction={async () => {}} />
    </I18nProvider>,
  );
  assert.equal(jaRowView.getByTestId("partial-paused-badge").textContent?.trim(), "1件一時停止");
  assert.ok(jaRowView.getByRole("button", { name: "タスク全体を一時停止" }));
  fireEvent.click(jaRowView.getByRole("button", { name: /展開/ }));
  assert.ok(jaRowView.getByRole("button", { name: "このシーンを一時停止: SCENE_A" }));
  assert.ok(jaRowView.getByRole("button", { name: "このシーンを再開: SCENE_B" }));
});

test("modified DownloadTaskRow and DesktopDownloadDrawer obey the >= 12px typography floor", () => {
  for (const file of ["DownloadTaskRow.tsx", "DesktopDownloadDrawer.tsx"]) {
    const content = fs.readFileSync(path.resolve(import.meta.dirname, file), "utf-8");
    assert.equal(/text-\[(?:9|9\.5|10|11)px\]/.test(content), false, `${file} must not contain sub-12px font classes`);
  }
});
