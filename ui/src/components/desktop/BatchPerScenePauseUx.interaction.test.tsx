import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import type { ApplicationTask, TaskSceneItem } from "../../shell/api/types";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../../lib/desktopShellBridge";
import { createBrowserFixtureDesktopShellBridge } from "../../lib/desktopShellBridgeFixture.ts";
import { TaskCard, TaskDetailView } from "./DesktopDownloadDrawer";
import { DownloadTaskRow, resetDownloadTaskRowSceneCache } from "./DownloadTaskRow";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetDownloadTaskRowSceneCache();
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

function makeBurstPage(
  taskId: string,
  revision: number,
  bursts: Array<{ id: string; tiff: "queued" | "active" | "paused" | "completed"; xml: "queued" | "active" | "paused" | "completed" }>,
) {
  return {
    task_id: taskId,
    revision,
    page_index: 0,
    page_size: 100,
    total_count: bursts.length * 2,
    source_total_bytes: bursts.length * 110,
    network_bytes_received: 0,
    items: bursts.flatMap((b, idx) => [
      {
        ordinal: idx * 2,
        checked: true,
        status: b.tiff,
        bytes_completed: 0,
        total_bytes: 100,
        source_total_bytes: 100,
        bytes_per_second: 0,
        attempt: 1,
        destination: `/downloads/${b.id}/3.tiff`,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
        item: {
          item_id: `${b.id}.tiff`,
          provider_id: "asf.catalog",
          display_name: "3.tiff",
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: {
            dataset: "SLC-BURST",
            product_family: "BURST",
            product_id: b.id,
            asset_basename: "3.tiff",
            burst_asset_policy: "all",
          },
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
      },
      {
        ordinal: idx * 2 + 1,
        checked: true,
        status: b.xml,
        bytes_completed: 0,
        total_bytes: 10,
        source_total_bytes: 10,
        bytes_per_second: 0,
        attempt: 1,
        destination: `/downloads/${b.id}/3.xml`,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
        item: {
          item_id: `${b.id}.xml`,
          provider_id: "asf.catalog",
          display_name: "3.xml",
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: {
            dataset: "SLC-BURST",
            product_family: "BURST",
            product_id: b.id,
            asset_basename: "3.xml",
            burst_asset_policy: "all",
          },
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
      },
    ]),
  };
}

function makeBurstTaskSummary(
  taskId: string,
  logicalTotal: number,
  rawPaused: number,
  overrides: Partial<ApplicationTask> = {},
): ApplicationTask {
  return {
    task_id: taskId,
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 Burst",
    provider: "ASF",
    dataset: "SLC-BURST",
    status: "running",
    done_bytes: 0,
    total_bytes: logicalTotal * 110,
    items_count: logicalTotal * 2,
    completed_items_count: 0,
    failed_items_count: 0,
    paused_items_count: rawPaused,
    output_dir: "fixture-output",
    card_summary: {
      is_burst_task: true,
      burst_logical_count: logicalTotal,
      burst_completed_count: 0,
    } as ApplicationTask["card_summary"],
    ...overrides,
  };
}

function registerTaskPageBridge(page: ReturnType<typeof makeBurstPage>) {
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async () => ({ ok: true, page }),
    } as never,
  });
}

test("Burst partial-paused badge is consistent across collapsed row, expanded row, TaskCard, and TaskDetailView", async () => {
  const b1 = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B001-BURST";
  const b2 = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B002-BURST";
  const b3 = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B003-BURST";

  // (a) 1-Burst (2 raw items) split-companion state -> NO badge anywhere
  const oneBurstTask = makeBurstTaskSummary("burst-1-split", 1, 1);
  registerTaskPageBridge(makeBurstPage("burst-1-split", 1, [{ id: b1, tiff: "queued", xml: "paused" }]));

  const row1 = render(<I18nProvider><DownloadTaskRow task={oneBurstTask} /></I18nProvider>);
  assert.equal(row1.queryByTestId("partial-paused-badge") === null, true);
  fireEvent.click(row1.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.ok(row1.getByTestId("burst-pair-badge") !== null);
  });
  assert.equal(row1.queryByTestId("partial-paused-badge") === null, true);
  cleanup();

  const card1 = render(<I18nProvider><TaskCard task={oneBurstTask} /></I18nProvider>);
  assert.equal(card1.queryByTestId("partial-paused-badge") === null, true);
  cleanup();

  const detail1 = render(<I18nProvider><TaskDetailView task={oneBurstTask} /></I18nProvider>);
  await waitFor(() => {
    assert.equal(detail1.queryByTestId("partial-paused-badge") === null, true);
  });
  cleanup();

  // (b) 2-Burst (4 raw items) with 1 Burst paused (2 raw paused):
  // unloaded row & TaskCard show honest file-unit count; expanded row & TaskDetailView group to "1 景已暂停"
  resetDownloadTaskRowSceneCache();
  const twoBurstTask = makeBurstTaskSummary("burst-2-one-paused", 2, 2);
  registerTaskPageBridge(
    makeBurstPage("burst-2-one-paused", 1, [
      { id: b1, tiff: "active", xml: "active" },
      { id: b2, tiff: "paused", xml: "paused" },
    ]),
  );

  const row2 = render(<I18nProvider><DownloadTaskRow task={twoBurstTask} /></I18nProvider>);
  assert.equal(row2.getByTestId("partial-paused-badge").textContent?.trim(), "2 个文件已暂停");
  assert.equal(row2.getByTestId("partial-paused-badge").getAttribute("data-unit"), "files");
  fireEvent.click(row2.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.equal(row2.getAllByTestId("burst-pair-badge").length, 2);
  });
  assert.equal(row2.getByTestId("partial-paused-badge").textContent?.trim(), "1 景已暂停");
  assert.equal(row2.getByTestId("partial-paused-badge").getAttribute("data-unit"), "scenes");
  cleanup();

  const card2 = render(<I18nProvider><TaskCard task={twoBurstTask} /></I18nProvider>);
  assert.equal(card2.getByTestId("partial-paused-badge").textContent?.trim(), "2 个文件已暂停");
  assert.equal(card2.getByTestId("partial-paused-badge").getAttribute("data-unit"), "files");
  cleanup();

  const detail2 = render(<I18nProvider><TaskDetailView task={twoBurstTask} /></I18nProvider>);
  await waitFor(() => {
    assert.equal(detail2.getByTestId("partial-paused-badge").textContent?.trim(), "1 景已暂停");
  });
  cleanup();

  // (c) 3-Burst (6 raw items) with 2 Bursts paused (4 raw paused):
  // unloaded row shows honest file-unit count; expanded row & TaskDetailView group to "2 景已暂停"
  resetDownloadTaskRowSceneCache();
  const threeBurstTask = makeBurstTaskSummary("burst-3-two-paused", 3, 4);
  registerTaskPageBridge(
    makeBurstPage("burst-3-two-paused", 1, [
      { id: b1, tiff: "active", xml: "active" },
      { id: b2, tiff: "paused", xml: "paused" },
      { id: b3, tiff: "paused", xml: "paused" },
    ]),
  );

  const row3 = render(<I18nProvider><DownloadTaskRow task={threeBurstTask} /></I18nProvider>);
  assert.equal(row3.getByTestId("partial-paused-badge").textContent?.trim(), "4 个文件已暂停");
  assert.equal(row3.getByTestId("partial-paused-badge").getAttribute("data-unit"), "files");
  fireEvent.click(row3.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.equal(row3.getAllByTestId("burst-pair-badge").length, 3);
  });
  assert.equal(row3.getByTestId("partial-paused-badge").textContent?.trim(), "2 景已暂停");
  assert.equal(row3.getByTestId("partial-paused-badge").getAttribute("data-unit"), "scenes");
  cleanup();

  const detail3 = render(<I18nProvider><TaskDetailView task={threeBurstTask} /></I18nProvider>);
  await waitFor(() => {
    assert.equal(detail3.getByTestId("partial-paused-badge").textContent?.trim(), "2 景已暂停");
  });
  cleanup();

  // (d) Unloaded 3-Burst with 2 split-paused Bursts (1 completed TIFF + 1 paused XML each):
  // shows honest "2 个文件已暂停" instead of guessing "1 景已暂停"
  resetDownloadTaskRowSceneCache();
  const splitThreeBurst = makeBurstTaskSummary("burst-3-split", 3, 2, {
    completed_items_count: 2,
  });
  const cardSplit = render(<I18nProvider><TaskCard task={splitThreeBurst} /></I18nProvider>);
  assert.equal(cardSplit.getByTestId("partial-paused-badge").textContent?.trim(), "2 个文件已暂停");
  assert.equal(cardSplit.getByTestId("partial-paused-badge").getAttribute("data-unit"), "files");
  cleanup();

  // (e) Unloaded 3-Burst with 1 skipped pair + 1 paused pair + 1 running pair:
  // does not double-subtract skipped items when burst_completed_count includes skipped
  resetDownloadTaskRowSceneCache();
  const skippedThreeBurst = makeBurstTaskSummary("burst-3-skipped", 3, 2, {
    completed_items_count: 0,
    skipped_items_count: 2,
    card_summary: {
      is_burst_task: true,
      burst_logical_count: 3,
      burst_completed_count: 1,
    } as ApplicationTask["card_summary"],
  });
  const cardSkipped = render(<I18nProvider><TaskCard task={skippedThreeBurst} /></I18nProvider>);
  assert.equal(cardSkipped.getByTestId("partial-paused-badge").textContent?.trim(), "2 个文件已暂停");
  assert.equal(cardSkipped.getByTestId("partial-paused-badge").getAttribute("data-unit"), "files");
  cleanup();
});

test("file-unit tasks render localized partialPausedFiles across zh-CN, en, and ja in all card views", () => {
  const fileTask = (pausedCount: number, totalFiles = 4): ApplicationTask => ({
    task_id: `file-unit-${pausedCount}-${totalFiles}`,
    revision: 1,
    category: "scene_download",
    name: "Sentinel-2 Bands",
    provider: "MPC",
    dataset: "SENTINEL-2",
    status: "running",
    done_bytes: 0,
    total_bytes: totalFiles * 100,
    items_count: totalFiles,
    items_unit: "files",
    completed_items_count: 0,
    failed_items_count: 0,
    paused_items_count: pausedCount,
    output_dir: "fixture-output",
  });

  // zh-CN
  const zhRow = render(<I18nProvider><DownloadTaskRow task={fileTask(5, 8)} /></I18nProvider>);
  assert.equal(zhRow.getByTestId("partial-paused-badge").textContent?.trim(), "5 个文件已暂停");
  assert.equal(zhRow.getByTestId("partial-paused-badge").getAttribute("data-unit"), "files");
  cleanup();

  // en singular + plural
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  setCurrentLocale("en");
  const enCard = render(<I18nProvider><TaskCard task={fileTask(1, 4)} /></I18nProvider>);
  assert.equal(enCard.getByTestId("partial-paused-badge").textContent?.trim(), "1 file paused");
  enCard.rerender(<I18nProvider><TaskCard task={fileTask(3, 8)} /></I18nProvider>);
  assert.equal(enCard.getByTestId("partial-paused-badge").textContent?.trim(), "3 files paused");
  cleanup();

  // ja
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  setCurrentLocale("ja");
  const jaDetail = render(<I18nProvider><TaskDetailView task={fileTask(2, 4)} /></I18nProvider>);
  assert.equal(jaDetail.getByTestId("partial-paused-badge").textContent?.trim(), "2ファイル一時停止");
  assert.equal(jaDetail.getByTestId("partial-paused-badge").getAttribute("data-unit"), "files");
  cleanup();
});
