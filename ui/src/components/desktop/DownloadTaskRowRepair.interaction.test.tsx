import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, fireEvent, waitFor } from "@testing-library/react";
import { cleanup, render } from "../../test-utils/render-harness";
import { DesktopDownloadDrawer } from "./DesktopDownloadDrawer";
import type { ApplicationTask } from "../../shell/api/types";
import { setCurrentLocale } from "../../i18n/index.ts";
import {
  computeUnifiedNisarSceneTransferEstimate,
  recordSubsetSizeEstimate,
} from "../../lib/subsetSizeEstimateRegistry.ts";
import { STALE_SPEED_IDLE_MS } from "../../shell/api/taskCardLogic.ts";
import {
  DownloadTaskRow,
  getDownloadTaskRowSceneCacheSnapshot,
  resetDownloadTaskRowSceneCache,
} from "./DownloadTaskRow";
import { I18nProvider } from "../../i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../../lib/desktopShellBridge";
import { createBrowserFixtureDesktopShellBridge } from "../../lib/desktopShellBridgeFixture.ts";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetDownloadTaskRowSceneCache();
  setCurrentLocale("zh-CN");
});

function demTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "dem-repair-task",
    revision: 1,
    category: "dem_convert",
    name: "DEM 下载",
    provider: "未知渠道",
    dataset: "dem.cop30.v1",
    status: "running",
    done_bytes: 0,
    total_bytes: null,
    network_bytes_received: 12288,
    items_count: 2,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
    ...overrides,
  };
}

test("running DEM rows show network bytes, a stable speed placeholder and the frozen channel", () => {
  const view = render(
    <DesktopDownloadDrawer open variant="page" tasks={[demTask({ data_channel: "COPERNICUS_AWS" })]} />,
  );
  assert.ok(view.getByText(/网络已接收 12\.0 KB/));
  assert.ok(view.getByText(/速度 --/));
  assert.ok(view.getByText("Copernicus AWS 公开 COG"));
  assert.ok(view.getByTestId("task-data-channel-badge").className.includes("bg-sp-success-bg"));
  assert.equal(view.queryByText(/大小未知/), null);
});

test("running DEM speed slot stays present when a fresh sample is absent", () => {
  const initial = demTask({ data_channel: "COPERNICUS_AWS", speed_formatted: "1.0 KB/s" });
  const view = render(<DesktopDownloadDrawer open variant="page" tasks={[initial]} />);
  assert.ok(view.getByText(/速度 1\.0 KB\/s/));
  view.rerender(<DesktopDownloadDrawer open variant="page" tasks={[{ ...initial, speed_formatted: undefined }]} />);
  assert.ok(view.getByText(/速度 --/));
  assert.ok(view.getByText(/网络已接收 12\.0 KB/));
});

test("tasks without operation metadata do not show a data-channel badge", () => {
  const view = render(<DesktopDownloadDrawer open variant="page" tasks={[demTask()]} />);
  assert.equal(view.queryByTestId("task-data-channel-badge") === null, true);
});

test("download telemetry and badge copy localize in English", () => {
  setCurrentLocale("en");
  const view = render(
    <DesktopDownloadDrawer open variant="page" tasks={[demTask({ data_channel: "FUTURE_PROVIDER" })]} />,
  );
  assert.ok(view.getByText(/Network received 12\.0 KB/));
  assert.ok(view.getByText(/Speed --/));
  assert.ok(view.getByText("Unknown channel"));
  assert.equal(view.getByTestId("task-data-channel-badge").getAttribute("title"), "Data channel (not network proxy)");
});

test("unknown frozen channels never fall back to the merged DEM route", () => {
  const view = render(
    <DesktopDownloadDrawer open variant="page" tasks={[demTask({ data_channel: "FUTURE_PROVIDER" })]} />,
  );
  assert.ok(view.getByText("未知渠道"));
  assert.ok(view.getByTestId("task-data-channel-badge").className.includes("bg-sp-surface-muted"));
  assert.equal(view.getByTestId("task-data-channel-badge").className.includes("bg-sp-success-bg"), false);
  assert.equal(view.queryByText("Copernicus / OpenTopography"), null);
});

test("resumed high-byte DownloadTaskRow shows realistic multi-day ETA at 195.6 KB/s and '估算中…' at 0 B/s", async () => {
  const resumed: ApplicationTask = {
    task_id: "resumed-row-1",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 批量下载",
    provider: "ASF",
    dataset: "SENTINEL-1",
    status: "running",
    done_bytes: Math.round(342.1 * 1024 * 1024 * 1024),
    total_bytes: Math.round(550.4 * 1024 * 1024 * 1024),
    bytes_per_second: 200294,
    speed_formatted: "195.6 KB/s",
    items_count: 110,
    completed_items_count: 63,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };
  const view = render(<DesktopDownloadDrawer open variant="page" tasks={[resumed]} />);
  assert.ok(view.getByText(/速度 195\.6 KB\/s/));
  await waitFor(() => {
    assert.ok(view.getByText(/约 12 天/));
  }, { timeout: 2500 });

  view.rerender(
    <DesktopDownloadDrawer
      open
      variant="page"
      tasks={[{ ...resumed, bytes_per_second: 0, speed_formatted: undefined }]}
    />,
  );
  assert.ok(view.getByText(/速度 --/));
  assert.ok(view.getByText(/估算中…/));
  assert.equal(view.queryByText(/秒剩余/), null);
});

test("DownloadTaskRow shows '估算中…' when bytes_per_second drops to 0 after +100MB or +5GB local_reuse jump", async () => {
  const baseDone = Math.round(342.1 * 1024 * 1024 * 1024);
  const totalBytes = Math.round(550.4 * 1024 * 1024 * 1024);
  const initial: ApplicationTask = {
    task_id: "resumed-stall-row-1",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 断流测试",
    provider: "ASF",
    dataset: "SENTINEL-1",
    status: "running",
    done_bytes: baseDone,
    total_bytes: totalBytes,
    bytes_per_second: 10 * 1024 * 1024,
    speed_formatted: "10.0 MB/s",
    items_count: 110,
    completed_items_count: 63,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };
  const view = render(<DesktopDownloadDrawer open variant="page" tasks={[initial]} />);
  assert.ok(view.getByText(/速度 10\.0 MB\/s/));
  await waitFor(() => {
    assert.ok(view.getByText(/小时/));
  }, { timeout: 2500 });

  // Simulate +5 GB local_reuse jump + 100 MB transferred, then stall to 0 B/s
  view.rerender(
    <DesktopDownloadDrawer
      open
      variant="page"
      tasks={[
        {
          ...initial,
          done_bytes: baseDone + 5 * 1024 * 1024 * 1024 + 100 * 1024 * 1024,
          bytes_per_second: 0,
          speed_formatted: undefined,
        },
      ]}
    />,
  );
  assert.ok(view.getByText(/速度 --/));
  assert.ok(view.getByText(/估算中…/));
  assert.equal(view.queryByText(/秒剩余/), null);
  assert.equal(view.queryByText(/分剩余/), null);
});

function burstPairTask(
  parent: "paused" | "running",
  tiffStatus: ApplicationTask["status"],
  xmlStatus: ApplicationTask["status"],
): ApplicationTask {
  return {
    task_id: `pair-${parent}-${tiffStatus}-${xmlStatus}`,
    revision: 1,
    category: "scene_download",
    name: "Burst",
    provider: "ASF",
    dataset: "SLC-BURST",
    status: parent,
    done_bytes: 0,
    total_bytes: 100,
    items_count: 2,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
    scene_items: [
      {
        item_id: "7.tiff",
        scene_id: "S1_TEST-BURST",
        status: tiffStatus,
        asset_basenames: ["7.tiff"],
        done_bytes: 0,
        total_bytes: 90,
      },
      {
        item_id: "7.xml",
        scene_id: "S1_TEST-BURST",
        status: xmlStatus,
        asset_basenames: ["7.xml"],
        done_bytes: 0,
        total_bytes: 10,
      },
    ],
  };
}

function renderBurstPair(
  task: ApplicationTask,
  calls: string[],
) {
  const view = render(
    <I18nProvider>
      <DownloadTaskRow
        task={task}
        onResume={async () => {
          calls.push("task");
        }}
        onItemAction={async (_, item, action) => {
          calls.push(`${item.item_id}:${action}`);
        }}
      />
    </I18nProvider>,
  );
  fireEvent.click(view.getByRole("button", { name: /展开/ }));
  return view.getByRole("listitem");
}

test("a paused parent shows its Burst child as paused and resumes only its own members", async () => {
  const calls: string[] = [];
  const row = renderBurstPair(burstPairTask("paused", "queued", "queued"), calls);
  assert.match(row.textContent ?? "", /已暂停/);
  assert.equal(row.querySelectorAll('[aria-label^="暂停 "]').length, 0);
  const resume = row.querySelectorAll('[aria-label^="继续 "]');
  assert.equal(resume.length, 1);
  fireEvent.click(resume[0]!);
  await waitFor(() => assert.deepEqual(calls, ["7.tiff:resume", "7.xml:resume"]));
});

test("a paused parent keeps a failed plus queued Burst pair resumable and never pausable", async () => {
  const calls: string[] = [];
  const row = renderBurstPair(burstPairTask("paused", "failed", "queued"), calls);
  assert.equal(row.querySelectorAll('[aria-label^="暂停 "]').length, 0);
  const resume = row.querySelectorAll('[aria-label^="继续 "]');
  assert.equal(resume.length, 1);
  assert.equal(row.querySelectorAll('[aria-label^="重试 "]').length, 1);
  fireEvent.click(resume[0]!);
  await waitFor(() => assert.deepEqual(calls, ["7.xml:resume"]));
});

test("a running parent keeps resume and retry for a failed plus paused Burst pair", async () => {
  const calls: string[] = [];
  const row = renderBurstPair(burstPairTask("running", "failed", "paused"), calls);
  assert.equal(row.querySelectorAll('[aria-label^="暂停 "]').length, 0);
  const resume = row.querySelectorAll('[aria-label^="继续 "]');
  assert.equal(resume.length, 1);
  assert.equal(row.querySelectorAll('[aria-label^="重试 "]').length, 1);
  fireEvent.click(resume[0]!);
  await waitFor(() => assert.deepEqual(calls, ["7.xml:resume"]));
});

test("a running parent with a queued member offers pause and hides resume", async () => {
  const calls: string[] = [];
  const row = renderBurstPair(burstPairTask("running", "queued", "paused"), calls);
  assert.equal(row.querySelectorAll('[aria-label^="暂停 "]').length, 1);
  assert.equal(row.querySelectorAll('[aria-label^="继续 "]').length, 0);
});

test("100%-transferred running item and task show verifying state instead of stuck downloading", async () => {
  const finalizingTask: ApplicationTask = {
    task_id: "nisar-finalizing-task",
    revision: 5,
    category: "scene_download",
    name: "NISAR RSLC 校验测试",
    provider: "NASA Earthdata",
    dataset: "NISAR",
    status: "running",
    done_bytes: 14_629_732_352,
    total_bytes: 14_629_732_352,
    bytes_per_second: 0,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
    scene_items: [
      {
        item_id: "item-166",
        scene_id: "NISAR_L1_PR_RSLC_166",
        status: "running",
        done_bytes: 14_629_732_352,
        total_bytes: 14_629_732_352,
      },
    ],
  };
  const view = render(<DesktopDownloadDrawer open variant="page" tasks={[finalizingTask]} />);
  assert.ok(view.getByText("校验中"));
  assert.equal(view.queryByText("估算中…"), null);
});

test("pre-plan NISAR subset omits full-scene denominator, ETA, and synthetic phase, while completed subset reconciles to output bytes", () => {
  const prePlanSubset: ApplicationTask = {
    task_id: "nisar-sband-preplan-ui",
    revision: 2,
    category: "scene_download",
    task_type: "nisar_subset",
    name: "Bhoonidhi S-Band 裁剪",
    provider: "Bhoonidhi",
    dataset: "NISAR_HDF5_SUBSET",
    status: "running",
    done_bytes: 190_864_981,
    total_bytes: null,
    source_total_bytes: 37_961_198_973,
    network_bytes_received: 190_864_981,
    bytes_per_second: 0,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };
  const prePlanView = render(<DesktopDownloadDrawer open variant="page" tasks={[prePlanSubset]} />);
  assert.ok(prePlanView.getByText(/规划裁剪中/));
  assert.ok(prePlanView.getByText(/网络已接收 182\.0 MB/));
  assert.equal(prePlanView.queryByText(/已传输 182\.0 MB/), null);
  assert.equal(prePlanView.queryByText(/35\.4 GB/), null);
  assert.equal(prePlanView.queryByText(/剩余/), null);
  assert.equal(prePlanView.queryByText(/正在准备裁剪任务/), null);
  prePlanView.unmount();

  const estimatedTaskId = "nisar-sband-preplan-estimated-ui";
  const unifiedEst = computeUnifiedNisarSceneTransferEstimate({
    scienceBytes: 21_286_000,
    sceneFullBytes: 37_961_198_973,
  });
  recordSubsetSizeEstimate({
    taskId: estimatedTaskId,
    totalEstimatedBytes: unifiedEst.totalTransferBytes,
    sceneEstimates: { NISAR_S1_PR_RSLC_TEST: unifiedEst.totalTransferBytes },
  });
  const prePlanWithEstimate: ApplicationTask = {
    task_id: estimatedTaskId,
    revision: 3,
    category: "scene_download",
    task_type: "nisar_subset",
    name: "Bhoonidhi S-Band 裁剪估算",
    provider: "ISRO Bhoonidhi",
    dataset: "NISAR_HDF5_SUBSET",
    status: "running",
    done_bytes: 150_994_944,
    total_bytes: null,
    source_total_bytes: 37_961_198_973,
    network_bytes_received: 150_994_944,
    bytes_per_second: 0,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
    scene_items: [
      {
        scene_id: "NISAR_S1_PR_RSLC_TEST",
        status: "running",
        done_bytes: 150_994_944,
        total_bytes: null,
      },
    ],
  };
  const estimatedView = render(
    <DesktopDownloadDrawer open variant="page" tasks={[prePlanWithEstimate]} />,
  );
  assert.ok(estimatedView.getByText(/规划裁剪中 · 预计总传输 ~206\.3 MB/));
  assert.ok(estimatedView.getByText(/网络已接收 144\.0 MB/));
  assert.equal(estimatedView.queryByText(/144\.0 MB \/ 预计/), null);
  fireEvent.click(estimatedView.getByRole("button", { name: /展开分景进度/ }));
  assert.ok(estimatedView.getByTestId("scene-indeterminate-bar"));
  assert.ok(estimatedView.getByText(/规划元数据 144\.0 MB/));
  assert.ok(estimatedView.getByText("规划中"));
  assert.equal(estimatedView.queryByText(/144\.0 MB \/ 预计/), null);
  estimatedView.unmount();

  const completedSubset: ApplicationTask = {
    task_id: "nisar-lband-done-ui",
    revision: 8,
    category: "scene_download",
    task_type: "nisar_subset",
    name: "NISAR L-Band 裁剪完成",
    provider: "ASF",
    dataset: "NISAR_HDF5_SUBSET",
    status: "completed",
    done_bytes: 365_848_166,
    total_bytes: 705_481_932,
    source_total_bytes: 14_252_244_992,
    network_bytes_received: 247_988_224,
    items_count: 1,
    completed_items_count: 1,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };
  const completedView = render(<DesktopDownloadDrawer open variant="page" tasks={[completedSubset]} />);
  assert.ok(completedView.getByText(/348\.9 MB \/ 348\.9 MB/));
  assert.ok(completedView.getByText(/网络已接收 236\.5 MB/));
  assert.equal(completedView.queryByText(/672\.8 MB/), null);
  completedView.unmount();

  const failedPreScienceSubset: ApplicationTask = {
    task_id: "nisar-sband-failed-preplan-ui",
    revision: 4,
    category: "scene_download",
    task_type: "nisar_subset",
    name: "Bhoonidhi S-Band 失败裁剪",
    provider: "ISRO Bhoonidhi",
    dataset: "NISAR_HDF5_SUBSET",
    status: "failed",
    done_bytes: 0,
    total_bytes: null,
    source_total_bytes: 37_961_198_973,
    network_bytes_received: 195_035_136,
    bytes_per_second: 0,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 1,
    output_dir: "fixture-output",
  };
  const failedView = render(
    <DesktopDownloadDrawer open variant="history" tasks={[failedPreScienceSubset]} />,
  );
  assert.ok(failedView.getByText(/大小未知/));
  assert.ok(failedView.getByText(/网络已接收 186\.0 MB/));
  assert.equal(failedView.queryByText(/冻结总量/), null);
  assert.equal(failedView.queryByText(/35\.4 GB/), null);
  failedView.unmount();
});

test("running subset clears stale frozen speed to -- after 10s without byte advancement", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  try {
    const stalledTask: ApplicationTask = {
      task_id: "nisar-sband-stalled-speed-ui",
      revision: 1,
      category: "scene_download",
      task_type: "nisar_subset",
      name: "Bhoonidhi S-Band 速率停滞",
      provider: "ISRO Bhoonidhi",
      dataset: "NISAR_HDF5_SUBSET",
      status: "running",
      done_bytes: 189_792_256,
      total_bytes: null,
      source_total_bytes: 37_961_198_973,
      network_bytes_received: 195_035_136,
      bytes_per_second: 2_831_155,
      speed_formatted: "2.7 MB/s",
      items_count: 1,
      completed_items_count: 0,
      failed_items_count: 0,
      output_dir: "fixture-output",
    };
    const view = render(<DesktopDownloadDrawer open variant="page" tasks={[stalledTask]} />);
    assert.ok(view.getByText(/速度 2\.7 MB\/s/));

    act(() => {
      t.mock.timers.tick(STALE_SPEED_IDLE_MS + 100);
    });
    assert.ok(view.getByText(/速度 --/));
    assert.equal(view.queryByText(/2\.7 MB\/s/), null);
  } finally {
    t.mock.timers.reset();
  }
});

test("expanded active DownloadTaskRow refreshes child-row MB live when download telemetry advances at the same task revision", async () => {
  let bytesCompleted = 12 * 1024 * 1024;
  let calls = 0;
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { expected_revision: number }) => {
        calls += 1;
        return {
          ok: true,
          page: {
            task_id: "nisar-live-child-1",
            revision: req.expected_revision,
            page_index: 0,
            page_size: 100,
            total_count: 1,
            source_total_bytes: 37_961_198_973,
            network_bytes_received: bytesCompleted,
            items: [
              {
                ordinal: 0,
                checked: true,
                status: "active" as const,
                bytes_completed: bytesCompleted,
                total_bytes: null,
                source_total_bytes: 37_961_198_973,
                bytes_per_second: 2_621_440,
                attempt: 1,
                destination: null,
                failure: null,
                finished_at: null,
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: "nisar-item-live-1",
                  provider_id: "isro.bhoonidhi",
                  display_name: "NISAR_S1_PR_RSLC_038_038_A_016_2005_DHDH_A_20261213T211139_20261213T211213_P05036_N_F_J_001.h5",
                  acquisition_datetime: null,
                  footprint_geojson: null,
                  metadata: {
                    delivery_kind: "remote_derived_subset_v2",
                    dataset: "NISAR_HDF5_SUBSET",
                  },
                  payload: {},
                  asset_access: null,
                  execution_policy: null,
                },
              },
            ],
          },
        };
      },
    } as never,
  });

  const baseTask: ApplicationTask = {
    task_id: "nisar-live-child-1",
    revision: 1,
    category: "scene_download",
    task_type: "nisar_subset",
    name: "NISAR",
    provider: "ISRO Bhoonidhi",
    dataset: "NISAR_HDF5_SUBSET",
    status: "running",
    done_bytes: 12 * 1024 * 1024,
    total_bytes: null,
    source_total_bytes: 37_961_198_973,
    network_bytes_received: 12 * 1024 * 1024,
    bytes_per_second: 2_621_440,
    speed_formatted: "2.5 MB/s",
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };

  const view = render(
    <I18nProvider>
      <DownloadTaskRow task={baseTask} />
    </I18nProvider>,
  );

  // Expand task once
  fireEvent.click(view.getByRole("button", { name: /展开分景|展开/ }));
  await waitFor(() => {
    assert.ok(view.getByText(/规划元数据 12\.0 MB/) !== null);
  });

  // Advance telemetry bytes WITHOUT changing revision and WITHOUT toggling collapse/expand
  bytesCompleted = 24 * 1024 * 1024;
  view.rerender(
    <I18nProvider>
      <DownloadTaskRow
        task={{
          ...baseTask,
          done_bytes: 24 * 1024 * 1024,
          network_bytes_received: 24 * 1024 * 1024,
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.getByText(/规划元数据 24\.0 MB/) !== null);
  }, { timeout: 2500 });
  assert.ok(calls >= 2, `expected live refresh call, got ${calls}`);
});

test("expanded active DownloadTaskRow does not starve slow 300ms taskPage reads under 100ms telemetry ticks", async () => {
  let latestBytes = 10 * 1024 * 1024;
  let startedCalls = 0;
  let completedCalls = 0;
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { expected_revision: number }) => {
        startedCalls += 1;
        const snapshotBytes = latestBytes;
        const isFirstCall = startedCalls === 1;
        if (!isFirstCall) {
          await new Promise((resolve) => setTimeout(resolve, 300));
        }
        completedCalls += 1;
        return {
          ok: true,
          page: {
            task_id: "nisar-starvation-guard-1",
            revision: req.expected_revision,
            page_index: 0,
            page_size: 100,
            total_count: 1,
            source_total_bytes: 37_961_198_973,
            network_bytes_received: snapshotBytes,
            items: [
              {
                ordinal: 0,
                checked: true,
                status: "active" as const,
                bytes_completed: snapshotBytes,
                total_bytes: null,
                source_total_bytes: 37_961_198_973,
                bytes_per_second: 2_621_440,
                attempt: 1,
                destination: null,
                failure: null,
                finished_at: null,
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: "nisar-item-starve-1",
                  provider_id: "isro.bhoonidhi",
                  display_name: "NISAR_S1_PR_RSLC_038_038_A_016_2005_DHDH_A_20261213T211139_20261213T211213_P05036_N_F_J_001.h5",
                  acquisition_datetime: null,
                  footprint_geojson: null,
                  metadata: {
                    delivery_kind: "remote_derived_subset_v2",
                    dataset: "NISAR_HDF5_SUBSET",
                  },
                  payload: {},
                  asset_access: null,
                  execution_policy: null,
                },
              },
            ],
          },
        };
      },
    } as never,
  });

  const baseTask: ApplicationTask = {
    task_id: "nisar-starvation-guard-1",
    revision: 1,
    category: "scene_download",
    task_type: "nisar_subset",
    name: "NISAR",
    provider: "ISRO Bhoonidhi",
    dataset: "NISAR_HDF5_SUBSET",
    status: "running",
    done_bytes: latestBytes,
    total_bytes: null,
    source_total_bytes: 37_961_198_973,
    network_bytes_received: latestBytes,
    bytes_per_second: 2_621_440,
    speed_formatted: "2.5 MB/s",
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };

  const view = render(
    <I18nProvider>
      <DownloadTaskRow task={baseTask} />
    </I18nProvider>,
  );

  fireEvent.click(view.getByRole("button", { name: /展开分景|展开/ }));
  await waitFor(() => {
    assert.ok(view.getByText(/规划元数据 10\.0 MB/) !== null);
  });

  // Fire rapid telemetry ticks every 100ms while the live refresh takes 300ms.
  for (let tick = 1; tick <= 6; tick += 1) {
    latestBytes = (10 + tick * 2) * 1024 * 1024;
    view.rerender(
      <I18nProvider>
        <DownloadTaskRow
          task={{
            ...baseTask,
            done_bytes: latestBytes,
            network_bytes_received: latestBytes,
          }}
        />
      </I18nProvider>,
    );
    await new Promise((resolve) => setTimeout(resolve, 100));
  }

  await waitFor(() => {
    assert.ok(completedCalls >= 2, `expected non-starved completion, got completed=${completedCalls}`);
    assert.ok(view.getByText(/规划元数据 22\.0 MB/) !== null);
  }, { timeout: 2500 });
});

test("Sentinel-1 Burst batch keeps completed pair in slot 0 with stable DOM identity across revision bumps and out-of-order completion", async () => {
  const burstIds = [
    "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B001-BURST",
    "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B002-BURST",
    "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_B003-BURST",
  ];
  let currentRevision = 1;
  let statuses: Array<["queued" | "active" | "completed" | "failed", "queued" | "active" | "completed" | "failed"]> = [
    ["active", "active"],
    ["active", "queued"],
    ["queued", "queued"],
  ];
  let releasePendingRev2: (() => void) | null = null;
  let holdRev2 = false;

  const buildPage = (rev: number) => ({
    task_id: "s1-burst-stable-order",
    revision: rev,
    page_index: 0,
    page_size: 100,
    total_count: burstIds.length * 2,
    source_total_bytes: burstIds.length * 121_000_000,
    network_bytes_received: 0,
    items: burstIds.flatMap((burstId, idx) => [
      {
        ordinal: idx * 2,
        item: {
          item_id: `b-${idx}-tiff`,
          provider_id: "asf.catalog",
          display_name: "3.tiff",
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: {
            dataset: "SLC-BURST",
            product_family: "BURST",
            product_id: burstId,
            asset_basename: "3.tiff",
            burst_asset_policy: "all",
          },
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: statuses[idx]![0],
        bytes_completed: statuses[idx]![0] === "completed" ? 120_000_000 : 1_000_000,
        total_bytes: 120_000_000,
        source_total_bytes: 120_000_000,
        bytes_per_second: statuses[idx]![0] === "active" ? 5_000_000 : 0,
        attempt: 1,
        destination: statuses[idx]![0] === "completed" ? `/out/${burstId}/3.tiff` : null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
      {
        ordinal: idx * 2 + 1,
        item: {
          item_id: `b-${idx}-xml`,
          provider_id: "asf.catalog",
          display_name: "3.xml",
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: {
            dataset: "SLC-BURST",
            product_family: "BURST",
            product_id: burstId,
            asset_basename: "3.xml",
            burst_asset_policy: "all",
          },
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: statuses[idx]![1],
        bytes_completed: statuses[idx]![1] === "completed" ? 1_000_000 : 0,
        total_bytes: 1_000_000,
        source_total_bytes: 1_000_000,
        bytes_per_second: 0,
        attempt: 1,
        destination: statuses[idx]![1] === "completed" ? `/out/${burstId}/3.xml` : null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
    ]),
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (request) => {
        if (request.expected_revision === 2 && holdRev2) {
          await new Promise<void>((resolve) => {
            releasePendingRev2 = resolve;
          });
        }
        return {
          ok: true,
          page: buildPage(currentRevision),
        };
      },
    } as never,
  });

  const listRowOrder = (container: HTMLElement) =>
    Array.from(container.querySelectorAll('[role="listitem"]')).map((el) =>
      burstIds.find((id) => (el.textContent ?? "").includes(id)) ?? "",
    );

  const baseTask: ApplicationTask = {
    task_id: "s1-burst-stable-order",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 Burst 批量",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    dataset: "SLC-BURST",
    status: "running",
    done_bytes: 2_000_000,
    total_bytes: burstIds.length * 121_000_000,
    items_count: burstIds.length * 2,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };

  const view = render(
    <I18nProvider>
      <DownloadTaskRow task={baseTask} />
    </I18nProvider>,
  );

  fireEvent.click(view.getByRole("button", { name: /展开分景|展开/ }));
  await waitFor(() => {
    assert.deepEqual(listRowOrder(view.container), burstIds);
  });

  const firstRowNodeBefore = view.container.querySelectorAll('[role="listitem"]')[0]!;
  assert.ok(firstRowNodeBefore !== undefined);

  // Transition burst #0 to completed (.xml finished before .tiff), burst #1 running, burst #2 queued,
  // while holding the rev 2 IPC read in flight to verify no collapse/unmount occurs on revision bump.
  holdRev2 = true;
  currentRevision = 2;
  statuses = [
    ["completed", "completed"],
    ["active", "queued"],
    ["queued", "queued"],
  ];
  view.rerender(
    <I18nProvider>
      <DownloadTaskRow
        task={{ ...baseTask, revision: 2, completed_items_count: 2 }}
      />
    </I18nProvider>,
  );

  // While rev 2 page is still loading, previous rows stay mounted in exact slot order (zero jump/collapse).
  assert.deepEqual(listRowOrder(view.container), burstIds);
  assert.ok(view.container.querySelectorAll('[role="listitem"]')[0] === firstRowNodeBefore);

  await act(async () => {
    holdRev2 = false;
    releasePendingRev2?.();
  });

  await waitFor(() => {
    const firstText = view.container.querySelectorAll('[role="listitem"]')[0]?.textContent ?? "";
    assert.ok(firstText.includes("已完成"), `expected burst #0 to show completed, got: ${firstText}`);
  });
  assert.deepEqual(listRowOrder(view.container), burstIds);
  assert.ok(view.container.querySelectorAll('[role="listitem"]')[0] === firstRowNodeBefore);

  // Burst #1 fails while burst #2 runs: order remains strictly [B001, B002, B003].
  currentRevision = 3;
  statuses = [
    ["completed", "completed"],
    ["failed", "completed"],
    ["active", "active"],
  ];
  view.rerender(
    <I18nProvider>
      <DownloadTaskRow
        task={{ ...baseTask, revision: 3, completed_items_count: 3, failed_items_count: 1 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    const secondText = view.container.querySelectorAll('[role="listitem"]')[1]?.textContent ?? "";
    assert.ok(secondText.includes("失败"), `expected burst #1 to show failed, got: ${secondText}`);
  });
  assert.deepEqual(listRowOrder(view.container), burstIds);
  assert.ok(view.container.querySelectorAll('[role="listitem"]')[0] === firstRowNodeBefore);
});

test("All other multi-scene data types keep completed scene #0 in slot #0 without reordering", () => {
  const datasets: Array<{ label: string; dataset: string; provider: string; ids: string[] }> = [
    {
      label: "NISAR L-Band",
      dataset: "NISAR_L1_RSLC",
      provider: "NASA Earthdata",
      ids: ["NISAR_L1_001", "NISAR_L1_002", "NISAR_L1_003", "NISAR_L1_004"],
    },
    {
      label: "Sentinel-1 SLC",
      dataset: "SLC",
      provider: "ASF",
      ids: ["S1A_SLC_001", "S1A_SLC_002", "S1A_SLC_003", "S1A_SLC_004"],
    },
    {
      label: "Landsat",
      dataset: "LANDSAT_8_C2_L2",
      provider: "USGS",
      ids: ["LC08_001_MTL.txt", "LC08_001_B4.TIF", "LC08_002_MTL.txt", "LC08_002_B4.TIF"],
    },
    {
      label: "Precise Orbit",
      dataset: "POEORB",
      provider: "CDSE",
      ids: ["S1A_POEORB_001.EOF", "S1A_POEORB_002.EOF", "S1A_POEORB_003.EOF", "S1A_POEORB_004.EOF"],
    },
  ];

  for (const spec of datasets) {
    const task: ApplicationTask = {
      task_id: `stable-${spec.dataset.toLowerCase()}`,
      revision: 1,
      category: "scene_download",
      name: `${spec.label} 批量下载`,
      provider: spec.provider,
      dataset: spec.dataset,
      status: "running",
      done_bytes: 200,
      total_bytes: 400,
      items_count: spec.ids.length,
      completed_items_count: 1,
      failed_items_count: 1,
      output_dir: "fixture-output",
      scene_items: [
        { item_id: spec.ids[0], scene_id: spec.ids[0]!, status: "completed", done_bytes: 100, total_bytes: 100 },
        { item_id: spec.ids[1], scene_id: spec.ids[1]!, status: "failed", done_bytes: 20, total_bytes: 100 },
        { item_id: spec.ids[2], scene_id: spec.ids[2]!, status: "running", done_bytes: 50, total_bytes: 100 },
        { item_id: spec.ids[3], scene_id: spec.ids[3]!, status: "queued", done_bytes: 0, total_bytes: 100 },
      ],
    };
    const view = render(
      <I18nProvider>
        <DownloadTaskRow task={task} />
      </I18nProvider>,
    );
    fireEvent.click(view.getByRole("button", { name: /展开分景|展开/ }));
    const renderedOrder = Array.from(view.container.querySelectorAll('[role="listitem"]')).map((el) =>
      spec.ids.find((id) => (el.textContent ?? "").includes(id)) ?? "",
    );
    assert.deepEqual(renderedOrder, spec.ids, `${spec.label} reordered rows on completion`);
    cleanup();
  }
});

test("TaskDetailView preserves loaded items across same-task revision bumps and clears on task switch", async () => {
  let releaseRev2: (() => void) | null = null;
  let holdRev2 = false;
  let releaseTaskB: (() => void) | null = null;
  let holdTaskB = false;

  const makePage = (taskId: string, revision: number, status0: string) => ({
    task_id: taskId,
    revision,
    page_index: 0,
    page_size: 100,
    total_count: 2,
    source_total_bytes: 200,
    network_bytes_received: 100,
    items: [
      {
        ordinal: 0,
        item: {
          item_id: `${taskId}-item-0`,
          provider_id: "asf.catalog",
          display_name: `${taskId}_SCENE_0`,
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: {},
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: status0,
        bytes_completed: 100,
        total_bytes: 100,
        source_total_bytes: 100,
        bytes_per_second: 0,
        attempt: 1,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
      {
        ordinal: 1,
        item: {
          item_id: `${taskId}-item-1`,
          provider_id: "asf.catalog",
          display_name: `${taskId}_SCENE_1`,
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: {},
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: "active",
        bytes_completed: 50,
        total_bytes: 100,
        source_total_bytes: 100,
        bytes_per_second: 10,
        attempt: 1,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
    ],
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (request) => {
        if (request.task_id === "task-a" && request.expected_revision === 2 && holdRev2) {
          await new Promise<void>((resolve) => { releaseRev2 = resolve; });
        }
        if (request.task_id === "task-b" && holdTaskB) {
          await new Promise<void>((resolve) => { releaseTaskB = resolve; });
        }
        return {
          ok: true,
          page: makePage(
            request.task_id,
            request.expected_revision ?? 1,
            request.expected_revision === 2 ? "completed" : "active",
          ),
        };
      },
    } as never,
  });

  const taskA: ApplicationTask = {
    task_id: "task-a",
    revision: 1,
    category: "scene_download",
    name: "任务 A",
    provider: "ASF",
    dataset: "SLC",
    status: "running",
    done_bytes: 100,
    total_bytes: 200,
    items_count: 2,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };
  const taskB: ApplicationTask = {
    ...taskA,
    task_id: "task-b",
    name: "任务 B",
  };

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer open variant="page" tasks={[taskA, taskB]} />
    </I18nProvider>,
  );

  fireEvent.click(view.getAllByRole("button", { name: /详情/ })[0]!);
  await waitFor(() => {
    assert.ok(view.queryByText("task-a_SCENE_0") !== null);
  });

  // Same-task revision bump keeps task-a_SCENE_0 mounted while rev 2 is loading.
  holdRev2 = true;
  view.rerender(
    <I18nProvider>
      <DesktopDownloadDrawer open variant="page" tasks={[{ ...taskA, revision: 2, completed_items_count: 1 }, taskB]} />
    </I18nProvider>,
  );
  assert.ok(view.queryByText("task-a_SCENE_0") !== null);
  assert.ok(view.queryByText("加载明细中") === null);

  await act(async () => {
    holdRev2 = false;
    releaseRev2?.();
  });
  await waitFor(() => {
    assert.ok(view.queryByText("task-a_SCENE_0") !== null);
  });

  // Switching to task-b immediately clears task-a items before task-b loads.
  holdTaskB = true;
  fireEvent.click(view.getByRole("button", { name: /返回/ }));
  fireEvent.click(view.getAllByRole("button", { name: /详情/ })[1]!);
  assert.ok(view.queryByText("task-a_SCENE_0") === null);
  await act(async () => {
    holdTaskB = false;
    releaseTaskB?.();
  });
  await waitFor(() => {
    assert.ok(view.queryByText("task-b_SCENE_0") !== null);
  });
});

test("Orbit companion ok=false refresh failure clears stale rows, surfaces error + retry, and recovers on retry", async () => {
  let orbitRev = 1;
  let mode: "ok" | "fail" | "stale_rev" = "ok";
  let releaseRev2: (() => void) | null = null;
  let holdRev2 = false;
  let orbitCalls = 0;

  const makePage = (taskId: string, revision: number, displayName: string, extraMeta: Record<string, unknown> = {}) => ({
    task_id: taskId,
    revision,
    page_index: 0,
    page_size: 100,
    total_count: 1,
    source_total_bytes: 1_000,
    network_bytes_received: 1_000,
    items: [
      {
        ordinal: 0,
        item: {
          item_id: `${taskId}-item-0`,
          provider_id: "asf.catalog",
          display_name: displayName,
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: extraMeta,
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: "active" as const,
        bytes_completed: 500,
        total_bytes: 1_000,
        source_total_bytes: 1_000,
        bytes_per_second: 10,
        attempt: 1,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
    ],
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (request) => {
        if (request.task_id === "parent-sar-1") {
          return { ok: true, page: makePage("parent-sar-1", request.expected_revision ?? 1, "S1A_SCENE_1") };
        }
        orbitCalls += 1;
        if (request.expected_revision === 2 && holdRev2) {
          await new Promise<void>((resolve) => {
            releaseRev2 = resolve;
          });
        }
        if (mode === "fail") {
          return {
            ok: false,
            code: "IO_ERR",
            error: "轨道明细读取失败",
          };
        }
        if (mode === "stale_rev") {
          return {
            ok: true,
            page: makePage("orbit-comp-1", 1, "S1A_SCENE_1", { orbit_type: "POEORB" }),
          };
        }
        return {
          ok: true,
          page: makePage("orbit-comp-1", orbitRev, "S1A_SCENE_1", { orbit_type: "POEORB" }),
        };
      },
    } as never,
  });

  const parentTask: ApplicationTask = {
    task_id: "parent-sar-1",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 主任务",
    provider: "ASF",
    dataset: "SLC",
    status: "running",
    done_bytes: 500,
    total_bytes: 1_000,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };
  const orbitCompanion: ApplicationTask = {
    task_id: "orbit-comp-1",
    revision: 1,
    category: "scene_download",
    name: "伴随精轨",
    provider: "CDSE",
    dataset: "POEORB",
    source_task_id: "parent-sar-1",
    status: "running",
    done_bytes: 500,
    total_bytes: 1_000,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };

  const view = render(
    <I18nProvider>
      <DownloadTaskRow task={orbitCompanion} independentOrbit />
    </I18nProvider>,
  );
  fireEvent.click(view.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.ok(view.queryByText("AUX_POEORB") !== null);
  });

  // In-flight revision bump keeps previous orbit row mounted (disabled by revisionChanged).
  holdRev2 = true;
  mode = "fail";
  orbitRev = 2;
  view.rerender(
    <I18nProvider>
      <DownloadTaskRow task={{ ...orbitCompanion, revision: 2 }} independentOrbit />
    </I18nProvider>,
  );
  assert.ok(view.queryByText("AUX_POEORB") !== null);

  // Once ok=false settles, stale orbit row is cleared and error + Retry control appear.
  await act(async () => {
    holdRev2 = false;
    releaseRev2?.();
  });
  await waitFor(() => {
    assert.ok(view.queryByText("AUX_POEORB") === null);
    assert.ok(view.queryByRole("button", { name: /重试/ }) !== null);
  });

  // Clicking Retry succeeds and restores the current revision orbit row.
  const callsBeforeRetry = orbitCalls;
  mode = "ok";
  fireEvent.click(view.getByRole("button", { name: /重试/ }));
  await waitFor(() => {
    assert.ok(orbitCalls > callsBeforeRetry);
    assert.ok(view.queryByText("AUX_POEORB") !== null);
  });

  // Mismatched stale revision also surfaces error + retry instead of silently rendering stale data.
  mode = "stale_rev";
  orbitRev = 3;
  view.rerender(
    <I18nProvider>
      <DownloadTaskRow task={{ ...orbitCompanion, revision: 3 }} independentOrbit />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(view.queryByText("AUX_POEORB") === null);
    assert.ok(view.queryByRole("button", { name: /重试/ }) !== null);
  });
});

test("DownloadTaskRow scene refresh failure and mismatched revision surface error + retry instead of stale rows", async () => {
  let mode: "ok" | "fail" | "wrong_rev" = "ok";
  let servedRev = 1;

  const makePage = (rev: number, sceneName: string) => ({
    task_id: "scene-err-task",
    revision: rev,
    page_index: 0,
    page_size: 100,
    total_count: 1,
    source_total_bytes: 1_000,
    network_bytes_received: 500,
    items: [
      {
        ordinal: 0,
        item: {
          item_id: "scene-err-item-0",
          provider_id: "asf.catalog",
          display_name: sceneName,
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: {},
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: rev >= 2 ? ("completed" as const) : ("active" as const),
        bytes_completed: rev >= 2 ? 1_000 : 500,
        total_bytes: 1_000,
        source_total_bytes: 1_000,
        bytes_per_second: rev >= 2 ? 0 : 10,
        attempt: 1,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
    ],
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async () => {
        if (mode === "fail") {
          return {
            ok: false,
            code: "IO_ERR",
            error: "分景刷新接口失败",
          };
        }
        if (mode === "wrong_rev") {
          return { ok: true, page: makePage(1, "STALE_REV_SCENE") };
        }
        return { ok: true, page: makePage(servedRev, servedRev >= 2 ? "FRESH_REV2_SCENE" : "INITIAL_REV1_SCENE") };
      },
    } as never,
  });

  const baseTask: ApplicationTask = {
    task_id: "scene-err-task",
    revision: 1,
    category: "scene_download",
    name: "分景刷新失败测试",
    provider: "ASF",
    dataset: "SLC",
    status: "running",
    done_bytes: 500,
    total_bytes: 1_000,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };

  const view = render(
    <I18nProvider>
      <DownloadTaskRow task={baseTask} />
    </I18nProvider>,
  );
  fireEvent.click(view.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.ok(view.queryByText("INITIAL_REV1_SCENE") !== null);
  });

  // Refresh fails with ok=false on rev 2: stale rev 1 row is NOT kept as authoritative; error + retry appear.
  mode = "fail";
  servedRev = 2;
  view.rerender(
    <I18nProvider>
      <DownloadTaskRow task={{ ...baseTask, revision: 2, status: "completed", done_bytes: 1_000, completed_items_count: 1 }} />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(view.queryByTestId("scene-page-refresh-error") !== null);
    assert.ok((view.getByTestId("scene-page-refresh-error").textContent ?? "").includes("分景刷新接口失败"));
    assert.ok(view.queryByText("INITIAL_REV1_SCENE") === null);
  });

  // Retry succeeds with matching revision 2.
  mode = "ok";
  fireEvent.click(view.getByTestId("scene-page-retry-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("scene-page-refresh-error") === null);
    assert.ok(view.queryByText("FRESH_REV2_SCENE") !== null);
  });

  // Strictly older revision 1 returned when expecting revision 3 is silently ignored without flashing an error banner or rendering stale data.
  mode = "wrong_rev";
  view.rerender(
    <I18nProvider>
      <DownloadTaskRow task={{ ...baseTask, revision: 3, status: "completed", done_bytes: 1_000, completed_items_count: 1 }} />
    </I18nProvider>,
  );
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 25));
  });
  assert.equal(view.queryByTestId("scene-page-refresh-error"), null);
  assert.equal(view.queryByText("STALE_REV_SCENE"), null);
  assert.ok(view.queryByText("FRESH_REV2_SCENE") !== null);
});

test("DownloadTaskRow accepts monotonic forward page.revision === revision + 1 without flashing refresh error", async () => {
  const baseTask: ApplicationTask = {
    task_id: "task-forward-rev",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1",
    provider: "ASF",
    dataset: "SLC-BURST",
    output_dir: "/tmp/s1-forward-rev",
    status: "running",
    items_count: 2,
    completed_items_count: 0,
    done_bytes: 100,
    total_bytes: 1_000,
    scene_items: [],
  };

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async () => ({
        ok: true,
        page: {
          task_id: "task-forward-rev",
          revision: 2,
          page_index: 0,
          page_size: 100,
          total_count: 1,
          source_total_bytes: 1_000,
          network_bytes_received: 500,
          items: [
            {
              ordinal: 0,
              item: {
                item_id: "burst-forward-1",
                provider_id: "asf.catalog",
                display_name: "BURST_FORWARD_REV2",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: {},
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
              checked: true,
              status: "completed" as const,
              bytes_completed: 500,
              total_bytes: 500,
              source_total_bytes: 500,
              bytes_per_second: 0,
              attempt: 1,
              destination: "/tmp/s1-forward-rev/BURST_FORWARD_REV2.tiff",
              failure: null,
              finished_at: null,
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
            },
          ],
        },
      }),
    } as never,
  });

  const view = render(
    <I18nProvider>
      <DownloadTaskRow task={baseTask} />
    </I18nProvider>,
  );
  fireEvent.click(view.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.ok(view.queryByText("BURST_FORWARD_REV2") !== null);
  });
  assert.equal(view.queryByTestId("scene-page-refresh-error"), null);
});

test("TaskDetailView keyed switch avoids cross-task flash and terminal refresh failure surfaces error + retry", async () => {
  let mode: "ok" | "fail" | "stale_rev" = "ok";
  let releaseTaskB: (() => void) | null = null;
  let holdTaskB = false;

  const makePage = (taskId: string, revision: number, sceneName: string) => ({
    task_id: taskId,
    revision,
    page_index: 0,
    page_size: 100,
    total_count: 1,
    source_total_bytes: 1_000,
    network_bytes_received: 1_000,
    items: [
      {
        ordinal: 0,
        item: {
          item_id: `${taskId}-item-0`,
          provider_id: "asf.catalog",
          display_name: sceneName,
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: {},
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: revision >= 2 ? ("completed" as const) : ("active" as const),
        bytes_completed: revision >= 2 ? 1_000 : 500,
        total_bytes: 1_000,
        source_total_bytes: 1_000,
        bytes_per_second: 0,
        attempt: 1,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
    ],
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (request) => {
        if (request.task_id === "detail-b" && holdTaskB) {
          await new Promise<void>((resolve) => {
            releaseTaskB = resolve;
          });
        }
        if (mode === "fail") {
          return {
            ok: false,
            code: "IO_ERR",
            error: "详情明细刷新失败",
          };
        }
        if (mode === "stale_rev") {
          return { ok: true, page: makePage(request.task_id, 1, "STALE_DETAIL_SCENE") };
        }
        return {
          ok: true,
          page: makePage(
            request.task_id,
            request.expected_revision ?? 1,
            `${request.task_id}_REV${request.expected_revision ?? 1}_SCENE`,
          ),
        };
      },
    } as never,
  });

  const taskA: ApplicationTask = {
    task_id: "detail-a",
    revision: 1,
    category: "scene_download",
    name: "详情 A",
    provider: "ASF",
    dataset: "SLC",
    status: "running",
    done_bytes: 500,
    total_bytes: 1_000,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };
  const taskB: ApplicationTask = { ...taskA, task_id: "detail-b", name: "详情 B" };

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[taskA, taskB]}
        focusTaskRequest={{ taskId: "detail-a", nonce: 1 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(view.queryByText("detail-a_REV1_SCENE") !== null);
  });

  // Switching focus directly to detail-b (without going back) remounts TaskDetailView via key: zero flash of detail-a.
  holdTaskB = true;
  view.rerender(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[taskA, taskB]}
        focusTaskRequest={{ taskId: "detail-b", nonce: 2 }}
      />
    </I18nProvider>,
  );
  assert.ok(view.queryByText("detail-a_REV1_SCENE") === null);

  await act(async () => {
    holdTaskB = false;
    releaseTaskB?.();
  });
  await waitFor(() => {
    assert.ok(view.queryByText("detail-b_REV1_SCENE") !== null);
  });

  // Terminal refresh failure surfaces error + retry and clears stale rev 1 rows.
  mode = "fail";
  view.rerender(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[taskA, { ...taskB, revision: 2, status: "completed", done_bytes: 1_000, completed_items_count: 1 }]}
        focusTaskRequest={{ taskId: "detail-b", nonce: 2 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(view.queryByTestId("detail-page-refresh-error") !== null);
    assert.ok((view.getByTestId("detail-page-refresh-error").textContent ?? "").includes("详情明细刷新失败"));
    assert.ok(view.queryByText("detail-b_REV1_SCENE") === null);
  });

  // Retry succeeds and loads revision 2.
  mode = "ok";
  fireEvent.click(view.getByTestId("detail-page-retry-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("detail-page-refresh-error") === null);
    assert.ok(view.queryByText("detail-b_REV2_SCENE") !== null);
  });

  // Stale revision returned for revision 3 is rejected with error + retry.
  mode = "stale_rev";
  view.rerender(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[taskA, { ...taskB, revision: 3, status: "completed", done_bytes: 1_000, completed_items_count: 1 }]}
        focusTaskRequest={{ taskId: "detail-b", nonce: 2 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(view.queryByTestId("detail-page-refresh-error") !== null);
    assert.ok(view.queryByText("STALE_DETAIL_SCENE") === null);
    assert.ok(view.queryByText("detail-b_REV2_SCENE") === null);
  });
});

test("TaskDetailView GACOS failed terminal refresh clears stale ledger counts and shows error + retry banner", async () => {
  let gacosMode: "ok_initial" | "fail" | "ok_retry" = "ok_initial";
  const makeGacosPage = (rev: number) => ({
    task_id: "gacos-detail-1",
    revision: rev,
    page_index: 0,
    page_size: 100,
    total_count: 1,
    source_total_bytes: 0,
    network_bytes_received: 0,
    items: [
      {
        ordinal: 0,
        item: {
          item_id: "gacos-item-0",
          provider_id: "gacos.webform",
          display_name: "GACOS 请求 1",
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: { format: "geotiff" },
          payload: { hour: 12, minute: 0, output_format: "geotiff", dates: ["2026-12-01"] },
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: rev >= 2 ? ("failed" as const) : ("active" as const),
        bytes_completed: 0,
        total_bytes: null,
        source_total_bytes: null,
        bytes_per_second: 0,
        attempt: 1,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
    ],
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (request) => ({
        ok: true,
        page: makeGacosPage(request.expected_revision ?? 1),
      }),
      gacosRequestStatus: async () => {
        if (gacosMode === "fail") {
          return { ok: false, error: "GACOS 账本刷新失败" };
        }
        return {
          ok: true,
          task_id: "gacos-detail-1",
          task_status: gacosMode === "ok_retry" ? "failed" : "completed",
          application_completed: gacosMode !== "ok_retry",
          submitted_count: gacosMode === "ok_retry" ? 0 : 1,
          message: "",
          request_groups: [
            {
              item_id: "gacos-item-0",
              hour: 12,
              minute: 0,
              bbox: [110, 30, 111, 31],
              dates: ["2026-12-01"],
            },
          ],
          records: [
            {
              attempt_id: gacosMode === "ok_retry" ? "att-2" : "att-1",
              attempt_number: gacosMode === "ok_retry" ? 1 : 0,
              state: gacosMode === "ok_retry" ? "rejected" : "submitted",
              http_status: gacosMode === "ok_retry" ? 429 : 200,
              reason_code: gacosMode === "ok_retry" ? "RATE_LIMITED" : null,
              updated_at: "2026-12-01T12:00:00Z",
            },
          ],
        };
      },
    } as never,
  });

  const gacosTask: ApplicationTask = {
    task_id: "gacos-detail-1",
    revision: 1,
    category: "scene_download",
    name: "GACOS 大气延迟",
    provider: "GACOS",
    source_provider_id: "gacos.webform",
    dataset: "GACOS",
    status: "running",
    done_bytes: 0,
    total_bytes: null,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[gacosTask]}
        focusTaskRequest={{ taskId: "gacos-detail-1", nonce: 1 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(view.queryByText(/#1 ·/) !== null);
  });

  // Terminal refresh fails on rev 2: stale submitted ledger counts/records are cleared, error + retry banner appears.
  gacosMode = "fail";
  view.rerender(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[{ ...gacosTask, revision: 2, status: "failed", failed_items_count: 1 }]}
        focusTaskRequest={{ taskId: "gacos-detail-1", nonce: 1 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    const errBanner = view.queryByTestId("detail-page-refresh-error");
    assert.ok(errBanner !== null);
    assert.ok((errBanner.textContent ?? "").includes("GACOS 账本刷新失败"));
    assert.ok(view.queryByText(/#1 ·/) === null);
    assert.ok(view.queryByTestId("detail-page-retry-btn") !== null);
  });

  // Retry succeeds and renders fresh rejected ledger record (#2).
  gacosMode = "ok_retry";
  fireEvent.click(view.getByTestId("detail-page-retry-btn"));
  await waitFor(() => {
    assert.ok(view.queryByTestId("detail-page-refresh-error") === null);
    assert.ok(view.queryByText(/#2 ·/) !== null);
  });
});

test("TaskDetailView uses effectiveTaskPage so rejected old page never overrides newer network bytes or totals", async () => {
  let mode: "ok" | "fail" = "ok";
  const makeNisarPage = (rev: number, totalCount: number, networkBytes: number) => ({
    task_id: "nisar-eff-page-1",
    revision: rev,
    page_index: 0,
    page_size: 100,
    total_count: totalCount,
    source_total_bytes: 5_000_000,
    network_bytes_received: networkBytes,
    items: [
      {
        ordinal: 0,
        item: {
          item_id: "nisar-eff-item-0",
          provider_id: "asf.nasa.earthdata",
          display_name: "NISAR_L1_PR_RSLC_001.h5",
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: { delivery_kind: "remote_derived_subset_v2", dataset: "NISAR_HDF5_SUBSET" },
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: "active" as const,
        bytes_completed: networkBytes,
        total_bytes: null,
        source_total_bytes: 5_000_000,
        bytes_per_second: 0,
        attempt: 1,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
    ],
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async () => {
        if (mode === "fail") {
          return { ok: false, code: "IO_ERR", error: "明细刷新失败" };
        }
        return { ok: true, page: makeNisarPage(1, 1, 1_024 * 1024) };
      },
    } as never,
  });

  const baseTask: ApplicationTask = {
    task_id: "nisar-eff-page-1",
    revision: 1,
    category: "scene_download",
    task_type: "nisar_subset",
    name: "NISAR 裁剪网络字节保护",
    provider: "NASA Earthdata",
    dataset: "NISAR_HDF5_SUBSET",
    status: "running",
    done_bytes: 1_024 * 1024,
    total_bytes: null,
    network_bytes_received: 1_024 * 1024,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
  };

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[baseTask]}
        focusTaskRequest={{ taskId: "nisar-eff-page-1", nonce: 1 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(view.queryByText("NISAR_L1_PR_RSLC_001.h5") !== null);
    assert.ok((view.container.textContent ?? "").includes("1.0 MB"));
  });

  // Refresh fails on rev 2 where the task summary has newer network_bytes_received (4.0 MB) and items_count (3).
  // Rejected old rev 1 page (1.0 MB / total_count 1) must NOT override the newer summary values.
  mode = "fail";
  view.rerender(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[
          {
            ...baseTask,
            revision: 2,
            status: "completed",
            items_count: 3,
            completed_items_count: 3,
            done_bytes: 4 * 1024 * 1024,
            network_bytes_received: 4 * 1024 * 1024,
          },
        ]}
        focusTaskRequest={{ taskId: "nisar-eff-page-1", nonce: 1 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(view.queryByTestId("detail-page-refresh-error") !== null);
    const body = view.container.textContent ?? "";
    assert.ok(body.includes("网络实收4.0 MB") || body.includes("4.0 MB"), `expected newer 4.0 MB network bytes, got: ${body}`);
    assert.ok(body.includes("共 3") && body.includes("(3)"), `expected newer total count 3, got: ${body}`);
  });
});

test("DownloadTaskRow anti-flash scene cache: uncached initial expand shows lightweight loading (zero 暂无分景明细 flash), and collapse/re-expand + page switch render cached rows on frame 0 with silent background refresh", async () => {
  let holdFetch = true;
  let releaseFetch: (() => void) | null = null;
  let scene0Bytes = 10 * 1024 * 1024;
  let currentRev = 1;
  let taskPageCalls = 0;

  const makeScenePage = (rev: number, bytes0: number) => ({
    task_id: "anti-flash-cache-task",
    revision: rev,
    page_index: 0,
    page_size: 100,
    total_count: 2,
    source_total_bytes: 200 * 1024 * 1024,
    network_bytes_received: bytes0,
    items: [
      {
        ordinal: 0,
        item: {
          item_id: "af-item-0",
          provider_id: "asf.catalog",
          display_name: "S1A_IW_SLC_CACHE_SCENE_001",
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: { dataset: "SLC" },
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: bytes0 >= 100 * 1024 * 1024 ? ("completed" as const) : ("active" as const),
        bytes_completed: bytes0,
        total_bytes: 100 * 1024 * 1024,
        source_total_bytes: 100 * 1024 * 1024,
        bytes_per_second: 5 * 1024 * 1024,
        attempt: 1,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
      {
        ordinal: 1,
        item: {
          item_id: "af-item-1",
          provider_id: "asf.catalog",
          display_name: "S1A_IW_SLC_CACHE_SCENE_002",
          acquisition_datetime: null,
          footprint_geojson: null,
          metadata: { dataset: "SLC" },
          payload: {},
          asset_access: null,
          execution_policy: null,
        },
        checked: true,
        status: "queued" as const,
        bytes_completed: 0,
        total_bytes: 100 * 1024 * 1024,
        source_total_bytes: 100 * 1024 * 1024,
        bytes_per_second: 0,
        attempt: 0,
        destination: null,
        failure: null,
        finished_at: null,
        retryable: false,
        local_reuse: null,
        orbit_recheck: null,
      },
    ],
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  const sharedBridge = {
    ...fixtureBridge,
    kind: "tauri" as const,
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { expected_revision?: number }) => {
        taskPageCalls += 1;
        if (holdFetch) {
          await new Promise<void>((resolve) => {
            releaseFetch = resolve;
          });
        }
        return {
          ok: true,
          page: makeScenePage(req.expected_revision ?? currentRev, scene0Bytes),
        };
      },
    } as never,
  };
  registerTestDesktopShellBridge(sharedBridge);

  const baseTask: ApplicationTask = {
    task_id: "anti-flash-cache-task",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 防闪烁缓存验证",
    provider: "ASF",
    dataset: "SLC",
    status: "running",
    done_bytes: scene0Bytes,
    total_bytes: 200 * 1024 * 1024,
    items_count: 2,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "fixture-output",
    card_summary: {
      schema_version: 1,
      single_scene_name: null,
      is_nisar_subset: false,
      nisar_bands: { values: [], total_unique_count: 0 },
      nisar_bands_complete: false,
      nisar_product_types: { values: [], total_unique_count: 0 },
      nisar_product_types_complete: false,
      is_burst_task: false,
      nisar_frequencies: { values: [], total_unique_count: 0 },
      nisar_polarizations: { values: [], total_unique_count: 0 },
      orbit_directions: { values: [], total_unique_count: 0 },
      relative_orbits: { values: [], total_unique_count: 0 },
      nisar_subset: null,
      sar_modes: { values: ["IW"], total_unique_count: 1 },
      sar_subswaths: { values: [], total_unique_count: 0 },
      sar_polarizations: { values: ["VV"], total_unique_count: 1 },
      optical_platforms: { values: [], total_unique_count: 0 },
      optical_bands: { values: [], total_unique_count: 0 },
      optical_has_full_product: false,
      optical_is_band_delivery: false,
      dem_resolutions: { values: [], total_unique_count: 0 },
      dem_vertical_datum: null,
      dem_formats: { values: [], total_unique_count: 0 },
      dem_deliverables: null,
      atmo_variables: { values: [], total_unique_count: 0 },
      atmo_utc_times: { values: [], total_unique_count: 0 },
      atmo_formats: { values: [], total_unique_count: 0 },
      atmo_date_count: 0,
      stitch_outcome: null,
    },
  };

  // 1. Cold mount + first expand while uncached: renders lightweight loading state, NEVER "暂无分景明细"
  const view1 = render(
    <I18nProvider>
      <DownloadTaskRow task={baseTask} />
    </I18nProvider>,
  );
  assert.equal(taskPageCalls, 0);
  fireEvent.click(view1.getByRole("button", { name: /展开分景|展开/ }));
  assert.ok(view1.queryByTestId("scene-page-initial-loading") !== null);
  assert.equal(view1.queryByText("暂无分景明细"), null);
  await waitFor(() => {
    assert.equal(taskPageCalls, 1);
  });

  await act(async () => {
    holdFetch = false;
    releaseFetch?.();
  });
  await waitFor(() => {
    const text = view1.container.textContent ?? "";
    assert.ok(text.includes("S1A_IW_SLC_CACHE_SCENE_001"));
    assert.ok(text.includes("S1A_IW_SLC_CACHE_SCENE_002"));
    assert.ok(text.includes("10.0 MB / 100.0 MB"));
  });
  assert.equal(getDownloadTaskRowSceneCacheSnapshot("anti-flash-cache-task")?.items.length, 2);

  // 2. Collapse -> advance telemetry at same revision -> hold refresh -> re-expand:
  //    frame 0 synchronously renders cached 10.0 MB rows (0 flash, 0 "暂无分景明细"), then silently updates to 55.0 MB.
  fireEvent.click(view1.getByRole("button", { name: /收起分景|收起/ }));
  assert.equal((view1.container.textContent ?? "").includes("S1A_IW_SLC_CACHE_SCENE_001"), false);

  holdFetch = true;
  releaseFetch = null;
  scene0Bytes = 55 * 1024 * 1024;
  fireEvent.click(view1.getByRole("button", { name: /展开分景|展开/ }));

  // Synchronous frame-0 assertion before pending taskPage resolves:
  assert.ok((view1.container.textContent ?? "").includes("S1A_IW_SLC_CACHE_SCENE_001"));
  assert.ok((view1.container.textContent ?? "").includes("S1A_IW_SLC_CACHE_SCENE_002"));
  assert.ok((view1.container.textContent ?? "").includes("10.0 MB / 100.0 MB"));
  assert.equal(view1.queryByText("暂无分景明细"), null);
  assert.equal(view1.queryByTestId("scene-page-initial-loading"), null);

  await waitFor(() => {
    assert.ok(releaseFetch !== null);
  });
  await act(async () => {
    holdFetch = false;
    releaseFetch?.();
  });
  await waitFor(() => {
    assert.ok((view1.container.textContent ?? "").includes("55.0 MB / 100.0 MB"));
  });

  // 3. Simulate switching pages (unmount Download Center -> revision advances to 2 & 100.0 MB -> remount -> expand):
  //    frame 0 renders cached 55.0 MB rows synchronously, then silently refreshes to 100.0 MB completed!
  view1.unmount();
  holdFetch = true;
  releaseFetch = null;
  currentRev = 2;
  scene0Bytes = 100 * 1024 * 1024;

  const view2 = render(
    <I18nProvider>
      <DownloadTaskRow task={{ ...baseTask, revision: 2, done_bytes: scene0Bytes, completed_items_count: 1 }} />
    </I18nProvider>,
  );
  fireEvent.click(view2.getByRole("button", { name: /展开分景|展开/ }));

  // Synchronous frame-0 assertion on remounted card:
  assert.ok((view2.container.textContent ?? "").includes("S1A_IW_SLC_CACHE_SCENE_001"));
  assert.ok((view2.container.textContent ?? "").includes("55.0 MB / 100.0 MB"));
  assert.equal(view2.queryByText("暂无分景明细"), null);
  assert.equal(view2.queryByTestId("scene-page-initial-loading"), null);

  await waitFor(() => {
    assert.ok(releaseFetch !== null);
  });
  await act(async () => {
    holdFetch = false;
    releaseFetch?.();
  });
  await waitFor(() => {
    assert.ok((view2.container.textContent ?? "").includes("100.0 MB"));
    assert.ok((view2.container.textContent ?? "").includes("已完成"));
  });
  view2.unmount();

  // 4. Bridge/profile isolation: registering a distinct bridge scope must NOT leak cached scene items,
  //    and once an uncached empty page genuinely settles with 0 items, it renders "暂无分景明细".
  let releaseEmptyFetch: (() => void) | null = null;
  const isolatedBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...isolatedBridge,
    kind: "tauri",
    application: {
      ...isolatedBridge.application,
      taskPage: async (req: { expected_revision?: number }) => {
        await new Promise<void>((resolve) => {
          releaseEmptyFetch = resolve;
        });
        return {
          ok: true,
          page: {
            task_id: "anti-flash-cache-task",
            revision: req.expected_revision ?? 1,
            page_index: 0,
            page_size: 100,
            total_count: 0,
            source_total_bytes: 0,
            network_bytes_received: 0,
            items: [],
          },
        };
      },
    } as never,
  });
  assert.equal(getDownloadTaskRowSceneCacheSnapshot("anti-flash-cache-task"), null);
  const isolatedView = render(
    <I18nProvider>
      <DownloadTaskRow task={baseTask} />
    </I18nProvider>,
  );
  fireEvent.click(isolatedView.getByRole("button", { name: /展开分景|展开/ }));
  assert.equal((isolatedView.container.textContent ?? "").includes("S1A_IW_SLC_CACHE_SCENE_001"), false);
  assert.ok(isolatedView.queryByTestId("scene-page-initial-loading") !== null);
  assert.equal(isolatedView.queryByText("暂无分景明细"), null);

  await waitFor(() => {
    assert.ok(releaseEmptyFetch !== null);
  });
  await act(async () => {
    releaseEmptyFetch?.();
  });
  await waitFor(() => {
    assert.equal(isolatedView.queryByTestId("scene-page-initial-loading"), null);
    assert.ok(isolatedView.queryByText("暂无分景明细") !== null);
  });
});

test("DownloadTaskRow renders real total size instead of 总量未知 for running multi-scene ASF SLC-BURST tasks with unmeasured XML sidecars, while NISAR pre-plan subset keeps planning copy", () => {
  const burstTask: ApplicationTask = {
    task_id: "burst-612-live-card",
    revision: 2,
    category: "scene_download",
    name: "Sentinel-1 · Burst L1 · 612 景",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    dataset: "SLC-BURST",
    status: "running",
    done_bytes: 949_591_244, // 905.6 MB
    total_bytes: null,
    source_total_bytes: 87_617_332_838, // 81.6 GB
    bytes_per_second: 52_428_800,
    speed_formatted: "50.0 MB/s",
    items_count: 1224,
    items_unit: "files",
    completed_items_count: 12,
    scene_items: [
      {
        item_id: "ASF::SLC-BURST::S1_001::ASSET::tiff",
        scene_id: "S1_001_IW2_VV.tiff",
        status: "completed",
        done_bytes: 158_230_118,
        total_bytes: 158_230_118,
        source_total_bytes: 158_230_118,
        is_burst_asset: true,
      },
      {
        item_id: "ASF::SLC-BURST::S1_001::ASSET::xml",
        scene_id: "S1_001_IW2_VV.xml",
        status: "queued",
        done_bytes: 0,
        total_bytes: null,
        source_total_bytes: null,
        is_burst_asset: true,
      },
      {
        item_id: "ASF::SLC-BURST::S1_002::ASSET::tiff",
        scene_id: "S1_002_IW2_VV.tiff",
        status: "running",
        done_bytes: 75_000_000,
        total_bytes: 158_230_118,
        source_total_bytes: 158_230_118,
        is_burst_asset: true,
      },
      {
        item_id: "ASF::SLC-BURST::S1_002::ASSET::xml",
        scene_id: "S1_002_IW2_VV.xml",
        status: "queued",
        done_bytes: 0,
        total_bytes: null,
        source_total_bytes: null,
        is_burst_asset: true,
      },
    ],
    card_summary: {
      schema_version: 1,
      is_burst_task: true,
      burst_logical_count: 612,
      burst_completed_count: 6,
      single_scene_name: null,
      nisar_band: null,
      nisar_product_types: { values: [], total_unique_count: 0 },
      nisar_polarizations: { values: [], total_unique_count: 0 },
      nisar_frequencies: { values: [], total_unique_count: 0 },
      nisar_orbit_pass: null,
      nisar_track_frame: null,
      nisar_is_subset: false,
      subset_mode: null,
      subset_bbox: null,
      stitch_mode: null,
      stitch_outcome: null,
      dem_output_datum: null,
      dem_output_format: null,
    },
  };

  const burstView = render(
    <I18nProvider>
      <DownloadTaskRow task={burstTask} />
    </I18nProvider>,
  );
  const burstCardText = burstView.container.textContent ?? "";
  assert.equal(
    burstCardText.includes("总量未知"),
    false,
    `Running Burst card must not render 总量未知: ${burstCardText}`,
  );
  assert.ok(
    burstCardText.includes("905.6 MB / 81.6 GB"),
    `Expected running Burst card to render 905.6 MB / 81.6 GB, got: ${burstCardText}`,
  );
  burstView.unmount();

  const nisarPrePlanTask: ApplicationTask = {
    task_id: "nisar-subset-preplan-card",
    revision: 1,
    category: "scene_download",
    name: "NISAR L-SAR GCOV 在线裁剪",
    provider: "ASF",
    source_provider_id: "asf.nisar",
    task_type: "nisar_subset",
    dataset: "nisar_hdf5_subset",
    status: "running",
    done_bytes: 0,
    total_bytes: null,
    source_total_bytes: 37_961_198_973,
    items_count: 1,
    completed_items_count: 0,
    scene_ids: ["NISAR_L2_PR_GCOV_001_077_A_012_2005_DHDH_A_20261020T010203.h5"],
  };
  const nisarView = render(
    <I18nProvider>
      <DownloadTaskRow task={nisarPrePlanTask} />
    </I18nProvider>,
  );
  const nisarText = nisarView.container.textContent ?? "";
  assert.equal(
    nisarText.includes("35.4 GB"),
    false,
    `NISAR pre-plan subset card must never leak full-scene source_total_bytes: ${nisarText}`,
  );
  nisarView.unmount();
});

test("DownloadTaskRow hides Load-to-Map button on S1 Burst/SLC complex TIFFs while keeping it for DEM and vectors", async () => {
  const burstTask: ApplicationTask = {
    task_id: "burst-no-map-btn",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    dataset: "SLC-BURST",
    status: "completed",
    done_bytes: 150_000_000,
    total_bytes: 150_000_000,
    items_count: 1,
    completed_items_count: 1,
  };
  const nonBurstSlcTask: ApplicationTask = {
    task_id: "slc-no-map-btn",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    dataset: "SENTINEL-1",
    status: "completed",
    done_bytes: 200_000_000,
    total_bytes: 200_000_000,
    items_count: 2,
    completed_items_count: 2,
  };
  const demTask: ApplicationTask = {
    task_id: "dem-with-map-btn",
    revision: 1,
    category: "dem_convert",
    name: "Copernicus DEM 30m (GLO-30)",
    provider: "OpenTopography",
    dataset: "COP30",
    status: "completed",
    done_bytes: 12_000_000,
    total_bytes: 12_000_000,
    items_count: 2,
    completed_items_count: 2,
  };

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { task_id: string }) => {
        const itemsByTask: Record<string, Array<{ id: string; name: string; dest: string }>> = {
          "burst-no-map-btn": [
            {
              id: "burst-tiff-0",
              name: "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_ABCD-BURST",
              dest: "/downloads/T062_DESC/0.tiff",
            },
          ],
          "slc-no-map-btn": [
            {
              id: "slc-burst-name",
              name: "S1_083951_IW3_20261201T120000_VV_ABCD_BURST",
              dest: "/downloads/S1_083951_IW3_20261201T120000_VV_ABCD_BURST.tiff",
            },
            {
              id: "slc-dash-burst",
              name: "SOME_SCENE_SLC_ITEM",
              dest: "/downloads/S1A_20261201_SLC_VV.tiff",
            },
            {
              id: "slc-safe-hyphen",
              name: "S1A_SAFE_MEASUREMENT_SLC",
              dest: "/downloads/S1A.SAFE/measurement/s1a-iw1-slc-vv-20261201t120000-001.tiff",
            },
          ],
          "dem-with-map-btn": [
            {
              id: "dem-tif-1",
              name: "COP30_N31_E117",
              dest: "/downloads/COP30_N31_E117.tif",
            },
            {
              id: "vec-geojson-1",
              name: "study_area",
              dest: "/downloads/study_area.geojson",
            },
          ],
        };
        const rows = itemsByTask[req.task_id] ?? [];
        return {
          ok: true,
          page: {
            task_id: req.task_id,
            revision: 1,
            page_index: 0,
            page_size: 100,
            total_count: rows.length,
            source_total_bytes: rows.length * 10_000_000,
            network_bytes_received: rows.length * 10_000_000,
            items: rows.map((row, ordinal) => ({
              ordinal,
              item: {
                item_id: row.id,
                provider_id: "asf.catalog",
                display_name: row.name,
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: {},
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
              checked: true,
              status: "completed" as const,
              bytes_completed: 10_000_000,
              total_bytes: 10_000_000,
              source_total_bytes: 10_000_000,
              bytes_per_second: 0,
              attempt: 1,
              destination: row.dest,
              failure: null,
              finished_at: null,
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
            })),
          },
        };
      },
    } as never,
  });

  const burstView = render(
    <I18nProvider>
      <DownloadTaskRow task={burstTask} />
    </I18nProvider>,
  );
  fireEvent.click(burstView.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.ok(burstView.queryAllByLabelText("S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_ABCD-BURST").length > 0);
  });
  assert.equal(burstView.queryByTestId("scene-load-to-map-btn"), null);
  burstView.unmount();

  const slcView = render(
    <I18nProvider>
      <DownloadTaskRow task={nonBurstSlcTask} />
    </I18nProvider>,
  );
  fireEvent.click(slcView.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.ok(slcView.queryAllByLabelText("SOME_SCENE_SLC_ITEM").length > 0);
  });
  assert.equal(slcView.queryAllByTestId("scene-load-to-map-btn").length, 0);
  slcView.unmount();

  const demView = render(
    <I18nProvider>
      <DownloadTaskRow task={demTask} />
    </I18nProvider>,
  );
  fireEvent.click(demView.getByRole("button", { name: /展开/ }));
  await waitFor(() => {
    assert.equal(
      demView.queryAllByTestId("scene-load-to-map-btn").length,
      2,
      `Expected 2 Load-to-Map buttons for DEM .tif + GeoJSON, got text: ${demView.container.textContent}`,
    );
  });
  demView.unmount();
});

test("DownloadTaskRow eliminates Sentinel-1 triple repetition and suppresses redundant lonely DEM 30m subtitle", () => {
  const s1SlcTask: ApplicationTask = {
    task_id: "s1-slc-dedup",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    task_type: "sentinel1_slc",
    dataset: "SENTINEL-1",
    status: "running",
    done_bytes: 200_000_000,
    total_bytes: 2_800_000_000,
    items_count: 28,
    completed_items_count: 2,
  };
  const s1View = render(
    <I18nProvider>
      <DownloadTaskRow task={s1SlcTask} />
    </I18nProvider>,
  );
  const summaryText = s1View.getByTestId("task-summary-line").textContent ?? "";
  assert.ok(!/SENTINEL-1/i.test(summaryText), `meta line 2 must hide redundant SENTINEL-1 token: ${summaryText}`);
  assert.ok(summaryText.includes("ASF"), `expected ASF in summary line: ${summaryText}`);
  assert.ok(summaryText.includes("2/28"), `expected 2/28 count in summary line: ${summaryText}`);
  const fullText = s1View.container.textContent ?? "";
  const sentinelMatches = fullText.match(/Sentinel-1/gi) ?? [];
  assert.equal(sentinelMatches.length, 1, `Sentinel-1 must appear once on card header, got: ${fullText}`);
  assert.ok(s1View.queryByText("SLC") !== null, "product pill must render concise SLC");
  assert.equal(s1View.queryByText("Sentinel-1 SLC"), null, "product pill must not repeat Sentinel-1 SLC");
  s1View.unmount();

  const demTask: ApplicationTask = {
    task_id: "dem-30m-dedup",
    revision: 1,
    category: "dem_convert",
    name: "Copernicus DEM 30m (GLO-30)",
    provider: "OpenTopography",
    dataset: "COP30",
    status: "completed",
    done_bytes: 12_000_000,
    total_bytes: 12_000_000,
    items_count: 1,
    completed_items_count: 1,
  };
  const demView = render(
    <I18nProvider>
      <DownloadTaskRow task={demTask} />
    </I18nProvider>,
  );
  assert.equal(
    demView.queryByTestId("nisar-subset-plan-summary"),
    null,
    "lonely 30m subtitle must be suppressed when title already contains 30m",
  );
  demView.unmount();
});
