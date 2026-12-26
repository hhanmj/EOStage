import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "../../i18n";
import type { ApplicationTask } from "../../shell/api/types";
import {
  buildLocal2SafeCommandForTask,
  type BurstCommandShell,
} from "../../lib/burstLocal2SafeCommand";
import { BurstLocal2SafeActionBar } from "./BurstLocal2SafeActionBar";
import { DownloadTaskRow } from "./DownloadTaskRow";
import { TaskDetailView } from "./DesktopDownloadDrawer";
import { TaskArtifactsVerificationPanel } from "./TaskArtifactsVerificationPanel";

const ACTION_BAR_TEST_ID = "burst-local2safe-action-bar";
const PREVIEW_TEST_ID = "burst-local2safe-command-preview";
const originalClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
const originalPlatform = Object.getOwnPropertyDescriptor(navigator, "platform");
const originalUserAgent = Object.getOwnPropertyDescriptor(navigator, "userAgent");

function burstTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "burst-task-1",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 SLC Burst",
    provider: "ASF",
    task_type: "DOWNLOAD_BURST",
    dataset: "SLC-BURST",
    status: "completed",
    done_bytes: 100,
    total_bytes: 100,
    output_dir: "/downloads/bursts",
    scene_ids: ["S1_301495_IW3_20141003T054235_VV_D5C8-BURST"],
    items_count: 1,
    completed_items_count: 1,
    items_unit: "scenes",
    ...overrides,
  };
}

function fullFrameTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return burstTask({
    task_id: "full-frame-task",
    name: "Sentinel-1 SLC",
    task_type: "DOWNLOAD_SLC",
    dataset: "SLC",
    scene_ids: ["S1A_IW_SLC__1SDV_20240408T015045_20240408T015113_053336_06778C_CB5D.SAFE"],
    ...overrides,
  });
}

function renderBar(task: ApplicationTask) {
  return render(
    <I18nProvider>
      <BurstLocal2SafeActionBar task={task} />
    </I18nProvider>,
  );
}

function commandFor(task: ApplicationTask, shell: BurstCommandShell): string {
  const result = buildLocal2SafeCommandForTask(task, shell);
  assert.equal(result.ok, true);
  if (!result.ok) throw new Error(result.reason);
  return result.command;
}

function embeddedPython(command: string): string {
  const payloads = command.match(/[A-Za-z0-9+/=]{20,}/g) ?? [];
  assert.equal(payloads.length, 2);
  return Buffer.from(payloads[1], "base64").toString("utf8");
}

function setClipboard(writeText: (text: string) => Promise<void>): void {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

function restoreProperty(target: object, key: string, descriptor: PropertyDescriptor | undefined): void {
  if (descriptor) {
    Object.defineProperty(target, key, descriptor);
  } else {
    Reflect.deleteProperty(target, key);
  }
}

test.beforeEach(() => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
});

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  restoreProperty(navigator, "clipboard", originalClipboard);
  restoreProperty(navigator, "platform", originalPlatform);
  restoreProperty(navigator, "userAgent", originalUserAgent);
});

test("completed ASF SLC-BURST renders the command surface and exact preview", () => {
  const task = burstTask();
  const view = renderBar(task);

  assert.ok(view.getByTestId(ACTION_BAR_TEST_ID));
  assert.ok(view.getByRole("button", { name: "复制 local2safe 命令" }));
  assert.ok(view.queryByTestId(PREVIEW_TEST_ID) === null);

  fireEvent.click(view.getByRole("button", { name: "显示命令" }));
  assert.equal(view.getByTestId(PREVIEW_TEST_ID).textContent, commandFor(task, "posix"));
  assert.ok(embeddedPython(commandFor(task, "posix")).includes("keep_files=True"));
});

test("non-burst, incomplete, orbit-companion, DEM, and optical tasks render null", () => {
  const view = renderBar(burstTask());
  const hiddenTasks = [
    fullFrameTask(),
    burstTask({ task_id: "running-burst", status: "running" }),
    burstTask({ task_id: "orbit-burst", auxiliary_kind: "AUX_POEORB" }),
    burstTask({ task_id: "dem-burst", category: "dem_convert", task_type: "DEM_CONVERT", dataset: "DEM.COP30" }),
    burstTask({ task_id: "optical-burst", provider: "Copernicus", dataset: "S2_L2A", task_type: "DOWNLOAD_OPTICAL" }),
  ];

  for (const task of hiddenTasks) {
    view.rerender(
      <I18nProvider>
        <BurstLocal2SafeActionBar task={task} />
      </I18nProvider>,
    );
    assert.ok(view.queryByTestId(ACTION_BAR_TEST_ID) === null, task.task_id);
  }
});

test("Windows defaults to PowerShell and the segmented toggle switches exact shell commands", () => {
  Object.defineProperty(navigator, "platform", { configurable: true, value: "Win32" });
  Object.defineProperty(navigator, "userAgent", { configurable: true, value: "Windows NT 10.0" });
  const task = burstTask();
  const view = renderBar(task);

  const powershellButton = view.getByRole("button", { name: "Windows PowerShell" });
  const posixButton = view.getByRole("button", { name: "macOS / Linux" });
  assert.equal(powershellButton.getAttribute("aria-pressed"), "true");
  assert.equal(posixButton.getAttribute("aria-pressed"), "false");

  fireEvent.click(view.getByRole("button", { name: "显示命令" }));
  const powershellCommand = commandFor(task, "powershell");
  assert.equal(view.getByTestId(PREVIEW_TEST_ID).textContent, powershellCommand);
  assert.ok(powershellCommand.startsWith("python -c "));
  assert.ok(!powershellCommand.includes("\\"));
  assert.ok(!powershellCommand.includes('"'));
  assert.ok(embeddedPython(powershellCommand).includes("keep_files=True"));

  fireEvent.click(posixButton);
  const posixCommand = commandFor(task, "posix");
  assert.equal(view.getByTestId(PREVIEW_TEST_ID).textContent, posixCommand);
  assert.ok(posixCommand.startsWith("python3 -c "));
  assert.equal(posixButton.getAttribute("aria-pressed"), "true");
  assert.equal(powershellButton.getAttribute("aria-pressed"), "false");
});

test("invalid output paths show a truthful warning and disable copying", () => {
  const view = renderBar(burstTask({ output_dir: "/downloads/bad\npath" }));

  assert.ok(view.getByTestId("burst-local2safe-warning"));
  assert.ok(view.getByText("无法生成 SAFE 转换命令"));
  const copyButton = view.getByRole("button", { name: "无法生成命令" }) as HTMLButtonElement;
  assert.equal(copyButton.disabled, true);
});

test("clipboard success shows copied and writes the exact generated command", async () => {
  const writes: string[] = [];
  setClipboard(async (text) => {
    writes.push(text);
  });
  const task = burstTask();
  const view = renderBar(task);

  fireEvent.click(view.getByRole("button", { name: "复制 local2safe 命令" }));
  await waitFor(() => assert.ok(view.getByRole("button", { name: "已复制" })));
  assert.deepEqual(writes, [commandFor(task, "posix")]);
});

test("clipboard rejection shows failed instead of silent success", async () => {
  setClipboard(async () => {
    throw new Error("clipboard denied");
  });
  const view = renderBar(burstTask());

  fireEvent.click(view.getByRole("button", { name: "复制 local2safe 命令" }));
  await waitFor(() => assert.ok(view.getByRole("button", { name: "复制失败" })));
  assert.ok(view.queryByRole("button", { name: "已复制" }) === null);
});

test("copy feedback resets immediately when task id, shell, or output directory changes", async () => {
  setClipboard(async () => {});
  const task = burstTask();
  const view = renderBar(task);

  fireEvent.click(view.getByRole("button", { name: "复制 local2safe 命令" }));
  await waitFor(() => assert.ok(view.getByRole("button", { name: "已复制" })));

  view.rerender(
    <I18nProvider>
      <BurstLocal2SafeActionBar task={{ ...task, task_id: "burst-task-2" }} />
    </I18nProvider>,
  );
  assert.ok(view.getByRole("button", { name: "复制 local2safe 命令" }));

  fireEvent.click(view.getByRole("button", { name: "复制 local2safe 命令" }));
  await waitFor(() => assert.ok(view.getByRole("button", { name: "已复制" })));
  fireEvent.click(view.getByRole("button", { name: "Windows PowerShell" }));
  assert.ok(view.getByRole("button", { name: "复制 local2safe 命令" }));

  fireEvent.click(view.getByRole("button", { name: "复制 local2safe 命令" }));
  await waitFor(() => assert.ok(view.getByRole("button", { name: "已复制" })));
  view.rerender(
    <I18nProvider>
      <BurstLocal2SafeActionBar task={{ ...task, task_id: "burst-task-2", output_dir: "/downloads/other-bursts" }} />
    </I18nProvider>,
  );
  assert.ok(view.getByRole("button", { name: "复制 local2safe 命令" }));
});

test("artifact verification panel mounts the action bar only for completed burst tasks", () => {
  const task = burstTask();
  const other = fullFrameTask();
  const view = render(
    <I18nProvider>
      <TaskArtifactsVerificationPanel tasks={[task, other]} />
    </I18nProvider>,
  );

  assert.equal(view.getAllByTestId(ACTION_BAR_TEST_ID).length, 1);
  assert.ok(view.getByTestId(`artifact-verification-card-${task.task_id}`));
  assert.ok(view.getByTestId(`artifact-verification-card-${other.task_id}`));

  view.rerender(
    <I18nProvider>
      <TaskArtifactsVerificationPanel tasks={[other]} />
    </I18nProvider>,
  );
  assert.ok(view.queryByTestId(ACTION_BAR_TEST_ID) === null);
});

test("task detail view mounts the action bar for completed burst tasks", () => {
  const view = render(
    <I18nProvider>
      <TaskDetailView task={burstTask()} />
    </I18nProvider>,
  );

  assert.ok(view.getByTestId(ACTION_BAR_TEST_ID));
});

test("expanded download row mounts the action bar for bursts and preserves non-burst rows", async () => {
  const view = render(
    <I18nProvider>
      <DownloadTaskRow task={burstTask()} />
    </I18nProvider>,
  );
  assert.ok(view.queryByTestId(ACTION_BAR_TEST_ID) === null);
  await act(async () => {
    fireEvent.click(view.getByRole("button", { name: "展开分景进度" }));
  });
  const compactBar = view.getByTestId(ACTION_BAR_TEST_ID);
  assert.ok(compactBar, "expanded burst row mounts the local2safe action bar");
  assert.ok(
    compactBar.className.includes("p-2"),
    "expanded row uses the compact action bar density",
  );
  assert.ok(view.getByTestId("burst-local2safe-copy"), "compact bar keeps the copy command action");
  cleanup();

  const otherView = render(
    <I18nProvider>
      <DownloadTaskRow task={fullFrameTask()} />
    </I18nProvider>,
  );
  await act(async () => {
    fireEvent.click(otherView.getByRole("button", { name: "展开分景进度" }));
  });
  assert.ok(otherView.queryByTestId(ACTION_BAR_TEST_ID) === null);
  assert.ok(
    otherView.getByRole("list", { name: "分景进度" }),
    "non-burst expanded row keeps its scene list panel",
  );
});
