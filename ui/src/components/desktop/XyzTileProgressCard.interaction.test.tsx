import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import type { ApplicationTask } from "../../shell/api/types.ts";
import { TaskCard, TaskDetailView } from "./DesktopDownloadDrawer.tsx";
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
  const submitArgs = invoked[0]?.args as Record<string, unknown>;
  assert.ok(submitArgs.spec && submitArgs.request, "submit IPC must pass dual spec/request keys");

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

test("TaskCard and DownloadTaskRow render extended XYZ phases, cached/repaired counters, and 1-click Repair Missing Tiles action", async () => {
  const invoked: Array<{ cmd: string; args: unknown }> = [];
  const bridge = createTauriDesktopShellBridge(
    {
      invoke: async (cmd: string, args?: unknown) => {
        invoked.push({ cmd, args });
        if (cmd === "application_wayback_inspect_point_dates") {
          return [
            {
              release_id: 43291,
              release_date: "2026-10-29",
              capture_date: "2026-08-15",
              source_desc: "Maxar Vivid",
              resolution_m: 0.3,
            },
          ];
        }
        return {
          task_id: "geodata-xyz_tiles-repair-001",
          revision: 3,
          status: "running",
          total_tiles: 500,
          output_path: "/tmp/out/test.tif",
          export_format: "gtiff",
          resume_fingerprint: "xyz",
        };
      },
    } as never,
    "tauri://localhost",
  );

  await bridge.application.xyzTilesRepairMissing!({
    task_id: "geodata-xyz_tiles-repair-001",
    allow_missing_fallback: false,
  });
  assert.equal(invoked[0]?.cmd, "application_xyz_tiles_repair_missing");
  const repairArgs = invoked[0]?.args as Record<string, unknown>;
  assert.equal(repairArgs.taskId, "geodata-xyz_tiles-repair-001");
  assert.equal(repairArgs.task_id, "geodata-xyz_tiles-repair-001");
  assert.equal(repairArgs.allowMissingFallback, false);
  assert.equal(repairArgs.allow_missing_fallback, false);

  const pointDates = await bridge.application.waybackInspectPointDates!({
    lon: 114.3,
    lat: 30.5,
    zoom: 16,
    release_ids: [43291],
  });
  assert.equal(invoked[1]?.cmd, "application_wayback_inspect_point_dates");
  const pointArgs = invoked[1]?.args as Record<string, unknown>;
  assert.deepEqual(pointArgs.releaseIds, [43291]);
  assert.deepEqual(pointArgs.release_ids, [43291]);
  assert.equal(pointDates.length, 1);
  assert.equal(pointDates[0]?.capture_date, "2026-08-15");

  const repairedIds: string[] = [];
  const task = makeXyzTask({
    task_id: "geodata-xyz_tiles-repair-001",
    status: "running",
  });
  const view = render(
    <TaskCard
      task={task}
      onRepairMissingTiles={() => {
        repairedIds.push(task.task_id);
      }}
    />,
  );

  act(() => {
    ingestXyzTileProgress({
      task_id: task.task_id,
      completed_tiles: 490,
      skipped_tiles: 0,
      total_tiles: 500,
      failed_tiles: 10,
      cached_tiles: 120,
      repaired_tiles: 4,
      stage_done: 4,
      stage_total: 10,
      bytes_downloaded: 12 * 1024 * 1024,
      speed_bps: 2 * 1024 * 1024,
      eta_seconds: 8,
      phase: "repairing_missing",
      message: null,
    });
  });

  await waitFor(() => {
    const phaseText = view.getByTestId("task-card-tile-phase").textContent || "";
    assert.ok(phaseText.includes("补全缺失瓦片中"));
    assert.ok(phaseText.includes("4/10"));
    assert.ok(view.container.textContent?.includes("已缓存 120"));
    assert.ok(view.container.textContent?.includes("已补全 4"));
  });
  // While running, repair button is hidden
  assert.equal(view.queryByTestId("task-repair-missing-tiles-btn"), null);

  // Transition to building_overviews with stage progress
  act(() => {
    ingestXyzTileProgress({
      task_id: task.task_id,
      completed_tiles: 495,
      skipped_tiles: 0,
      total_tiles: 500,
      failed_tiles: 5,
      cached_tiles: 120,
      repaired_tiles: 5,
      stage_done: 32,
      stage_total: 64,
      bytes_downloaded: 12 * 1024 * 1024,
      speed_bps: 0,
      eta_seconds: null,
      phase: "building_overviews",
      message: null,
    });
  });
  await waitFor(() => {
    const phaseText = view.getByTestId("task-card-tile-phase").textContent || "";
    assert.ok(phaseText.includes("正在构建多级金字塔"));
    assert.ok(phaseText.includes("32/64"));
  });

  // When paused/failed with failed_tiles > 0, 1-click Repair Missing Tiles button appears and fires handler
  view.rerender(
    <TaskCard
      task={makeXyzTask({ task_id: task.task_id, status: "paused" })}
      onRepairMissingTiles={() => {
        repairedIds.push(task.task_id);
      }}
    />,
  );
  await waitFor(() => {
    assert.ok(view.getByTestId("task-repair-missing-tiles-btn"));
  });
  fireEvent.click(view.getByTestId("task-repair-missing-tiles-btn"));
  assert.deepEqual(repairedIds, [task.task_id]);

  // Verify DownloadTaskRow also renders the 1-click Repair Missing Tiles button when failed with missing tiles
  const rowRepaired: string[] = [];
  let resolveRowRepair!: () => void;
  const rowRepairPromise = new Promise<void>((resolve) => {
    resolveRowRepair = resolve;
  });
  view.rerender(
    <DownloadTaskRow
      task={makeXyzTask({ task_id: task.task_id, status: "failed" })}
      onRepairMissingTiles={async () => {
        rowRepaired.push(task.task_id);
        await rowRepairPromise;
      }}
    />,
  );
  await waitFor(() => {
    assert.ok(view.queryByTestId("task-repair-missing-tiles-btn") !== null);
  });
  // Rapid double-click must fire only ONE repair call and disable the button while in-flight
  const rowBtn = view.getByTestId("task-repair-missing-tiles-btn") as HTMLButtonElement;
  fireEvent.click(rowBtn);
  fireEvent.click(rowBtn);
  assert.equal(rowRepaired.length, 1, "rapid double-click on DownloadTaskRow repair button must fire only once");
  await waitFor(() => {
    assert.equal((view.getByTestId("task-repair-missing-tiles-btn") as HTMLButtonElement).disabled, true);
  });
  resolveRowRepair();
  await waitFor(() => {
    assert.equal((view.getByTestId("task-repair-missing-tiles-btn") as HTMLButtonElement).disabled, false);
  });

  // Verify TaskDetailView renders task-repair-missing-tiles-btn and guards against double-click races
  const detailRepaired: string[] = [];
  let resolveDetailRepair!: () => void;
  const detailRepairPromise = new Promise<void>((resolve) => {
    resolveDetailRepair = resolve;
  });
  view.rerender(
    <TaskDetailView
      task={makeXyzTask({ task_id: task.task_id, status: "failed" })}
      onRepairMissingTiles={async () => {
        detailRepaired.push(task.task_id);
        await detailRepairPromise;
      }}
    />,
  );
  await waitFor(() => {
    assert.ok(view.queryByTestId("task-repair-missing-tiles-btn") !== null);
  });
  const detailBtn = view.getByTestId("task-repair-missing-tiles-btn") as HTMLButtonElement;
  fireEvent.click(detailBtn);
  fireEvent.click(detailBtn);
  assert.equal(detailRepaired.length, 1, "rapid double-click on TaskDetailView repair button must fire only once");
  resolveDetailRepair();
  await waitFor(() => {
    assert.equal((view.getByTestId("task-repair-missing-tiles-btn") as HTMLButtonElement).disabled, false);
  });
});

test("XYZ task domain resolves to basemap_tiles and TaskDetailView hides raw open_geodata.xyz_tiles ID and keeps item counts non-breaking", async () => {
  const { classifyTaskDomain } = await import("./taskTaxonomy.ts");
  const { resolveTaskDetailProviderLabel } = await import("./taskDetailLogic.ts");

  assert.equal(
    classifyTaskDomain({ source_provider_id: "open_geodata.xyz_tiles", dataset: "xyz_tiles" }).domain,
    "basemap_tiles",
  );
  assert.equal(
    classifyTaskDomain({ source_provider_id: "auxiliary.xyz-tiles.v1", dataset: "auxiliary.xyz-tiles.v1" }).domain,
    "basemap_tiles",
  );
  const providerLabel = resolveTaskDetailProviderLabel(
    {
      provider: "open_geodata.xyz_tiles",
      source_provider_id: "open_geodata.xyz_tiles",
      data_channel: null,
      dataset: "xyz_tiles",
      category: "download",
      name: "Esri World Imagery · Z12",
    },
    "imagery",
    "未知",
    "未知渠道",
  );
  assert.equal(providerLabel, "Esri World Imagery");
  assert.equal(providerLabel.includes("open_geodata"), false);

  const view = render(
    <TaskDetailView
      task={makeXyzTask({
        task_id: "geodata-xyz_tiles-detail-001",
        status: "completed",
        name: "Esri World Imagery · Z12",
        provider: "open_geodata.xyz_tiles",
        source_provider_id: "open_geodata.xyz_tiles",
        dataset: "xyz_tiles",
        done_bytes: 23_834_948,
        network_bytes_received: 2_726_297,
      })}
    />,
  );
  const detailText = view.container.textContent || "";
  assert.ok(detailText.includes("瓦片底图"), `expected 瓦片底图 domain label, got: ${detailText}`);
  assert.equal(detailText.includes("其他数据"), false, "XYZ task must not show 其他数据");
  assert.equal(detailText.includes("open_geodata.xyz_tiles"), false, "raw provider ID must never appear in TaskDetailView");
  const countsEl = view.getByTestId("detail-item-counts");
  const statSpans = Array.from(countsEl.querySelectorAll("span")).filter((el) => el.getAttribute("aria-hidden") !== "true");
  assert.ok(statSpans.length >= 4, `expected 4 non-wrapping stat tokens, got ${statSpans.length}`);
  for (const span of statSpans) {
    assert.ok(span.className.includes("whitespace-nowrap"), `stat token must have whitespace-nowrap: ${span.textContent}`);
  }
});

test("Round-1 fixes: SpSelect portals to body, completed XYZ cards show delivered + labeled network bytes, and taskDataTypeKey returns canonical builtin:basemap_tiles", async () => {
  const { SpSelect } = await import("../ui/SpSelect.tsx");
  const { taskDataTypeKey, taskDataTypeLabel } = await import("./downloadFilterLogic.ts");
  const { setCurrentLocale } = await import("../../i18n/index.ts");

  // P2-C: canonical key across locales and empty dataset with open_geodata.xyz_tiles provider
  assert.equal(
    taskDataTypeKey({ dataset: "xyz_tiles", source_provider_id: "open_geodata.xyz_tiles" }),
    "builtin:basemap_tiles",
  );
  assert.equal(
    taskDataTypeKey({ dataset: "", source_provider_id: "open_geodata.xyz_tiles" }),
    "builtin:basemap_tiles",
  );
  setCurrentLocale("zh-CN");
  assert.equal(taskDataTypeLabel("builtin:basemap_tiles"), "瓦片底图");
  setCurrentLocale("en");
  assert.equal(taskDataTypeLabel("builtin:basemap_tiles"), "Basemap Tiles");
  setCurrentLocale("ja");
  assert.equal(taskDataTypeLabel("builtin:basemap_tiles"), "ベースマップタイル");
  setCurrentLocale("zh-CN");

  // P1-A: SpSelect listbox portals into document.body with position: fixed
  let picked = "";
  const selectView = render(
    <div style={{ overflow: "hidden", width: 200 }}>
      <SpSelect
        value="a"
        onChange={(v) => {
          picked = v;
        }}
        options={[
          { value: "a", label: "NASA MODIS Terra", description: "全球每日真彩色 (250m · Z9)" },
          { value: "b", label: "NASA VIIRS Suomi NPP", description: "全球每日真彩色 (375m · Z9)" },
        ]}
        aria-label="图源选择"
      />
    </div>,
  );
  fireEvent.click(selectView.getByRole("combobox", { name: "图源选择" }));
  const listbox = document.body.querySelector('[role="listbox"]') as HTMLElement | null;
  assert.ok(listbox !== null, "SpSelect listbox must render via portal in document.body");
  assert.equal(
    selectView.container.contains(listbox),
    false,
    "SpSelect listbox must NOT be trapped inside overflow-hidden sidebar container",
  );
  assert.equal(listbox.style.position, "fixed");
  const optB = Array.from(listbox.querySelectorAll('[role="option"]')).find((el) =>
    el.textContent?.includes("NASA VIIRS"),
  );
  assert.ok(optB !== undefined);
  fireEvent.click(optB);
  assert.equal(picked, "b");
  assert.equal(document.body.querySelector('[role="listbox"]'), null);

  // P2-A: Same-session completed XYZ DownloadTaskRow & TaskCard show delivered size + labeled network bytes
  const completedTask = makeXyzTask({
    task_id: "geodata-xyz_tiles-done-r1",
    status: "completed",
    name: "Esri World Imagery · Z12",
    done_bytes: 23_834_948,
    total_bytes: 23_834_948,
    network_bytes_received: 2_726_297,
  });
  act(() => {
    ingestXyzTileProgress({
      task_id: completedTask.task_id,
      item_id: "item-done-r1",
      total_tiles: 164,
      completed_tiles: 164,
      failed_tiles: 0,
      skipped_tiles: 0,
      bytes_downloaded: 2_726_297,
      speed_bps: 0,
      phase: "completed",
    });
  });
  const cardView = render(<TaskCard task={completedTask} />);
  const cardText = cardView.container.textContent || "";
  assert.ok(cardText.includes("22.7 MB"), `TaskCard must show delivered size 22.7 MB, got: ${cardText}`);
  assert.ok(
    cardText.includes("网络已接收") && cardText.includes("2.6 MB"),
    `TaskCard must label network bytes 2.6 MB, got: ${cardText}`,
  );
  const rowView = render(<DownloadTaskRow task={completedTask} compact={true} />);
  const rowSummary = rowView.getByTestId("task-summary-line").textContent || "";
  assert.ok(rowSummary.includes("22.7 MB"), `DownloadTaskRow must show delivered size 22.7 MB, got: ${rowSummary}`);
  assert.equal(
    rowSummary.includes("网络已接收") && rowSummary.includes("2.6 MB"),
    true,
    `DownloadTaskRow must label network bytes 2.6 MB, got: ${rowSummary}`,
  );
});

test("SpSelect portal preserves sp-modern scope, uses z-[3000] above modals, and stops Escape propagation", async () => {
  const { SpSelect } = await import("../ui/SpSelect.tsx");
  let outerEscapeCount = 0;
  const onWindowKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") outerEscapeCount += 1;
  };
  window.addEventListener("keydown", onWindowKeyDown);
  try {
    const view = render(
      <div className="sp-modern z-[2500]">
        <SpSelect
          value="a"
          onChange={() => {}}
          options={[
            { value: "a", label: "Option A" },
            { value: "b", label: "Option B" },
          ]}
          aria-label="模态内下拉"
        />
      </div>,
    );
    const trigger = view.getByRole("combobox", { name: "模态内下拉" });
    fireEvent.click(trigger);
    const listbox = document.body.querySelector('[role="listbox"]') as HTMLElement | null;
    assert.ok(listbox !== null, "listbox must portal to document.body");
    assert.ok(listbox.className.includes("z-[3000]"), `expected z-[3000], got: ${listbox.className}`);
    assert.ok(listbox.className.includes("sp-modern"), `expected sp-modern scope on portal, got: ${listbox.className}`);

    // Pressing Escape closes the open SpSelect and MUST NOT bubble to modal/window listeners.
    fireEvent.keyDown(trigger, { key: "Escape" });
    assert.equal(document.body.querySelector('[role="listbox"]'), null);
    assert.equal(outerEscapeCount, 0, "Escape inside open SpSelect must stopPropagation");
  } finally {
    window.removeEventListener("keydown", onWindowKeyDown);
  }
});
