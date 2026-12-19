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
import { DownloadTaskRow } from "./DownloadTaskRow";
import { I18nProvider } from "../../i18n";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../../lib/desktopShellBridge";
import { createBrowserFixtureDesktopShellBridge } from "../../lib/desktopShellBridgeFixture.ts";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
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
