import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor, within } from "@testing-library/react";
import { I18nProvider, setCurrentLocale } from "../../i18n/index.ts";
import type { ApplicationTask } from "../../shell/api/types";
import { DesktopTitlebar } from "./DesktopTitlebar";
import { DesktopDownloadDrawer, TaskDetailView } from "./DesktopDownloadDrawer";
import { DownloadTaskRow } from "./DownloadTaskRow";
import { TaskSourceBatchPanel } from "@/components/TaskSourceBatchPanel";
import { NISAR_RECOVERY_STORAGE_PREFIX } from "@/lib/sourceOperationCoordination";
import { taskProgressPercent, taskStatusLabel } from "../../shell/api/agentWork";
import { emitLocalDesktopHostEvent } from "../../lib/desktopHostEvents";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "../../lib/desktopShellBridge";
import { createBrowserFixtureDesktopShellBridge } from "../../lib/desktopShellBridgeFixture";
import {
  buildTaskManifestCsvContent,
  classifyDetailTaskKind,
  extractSnapshotItemQuicklookUrl,
  formatAcquisitionTimestamp,
  hasPreviewableQuicklook,
  hasSupportedCatalogSourceBatch,
  resolveDeliveredFilePath,
} from "./taskDetailLogic";
import {
  CATALOG_CATEGORY_TO_DOMAIN,
  classifyTaskDomain,
  extractItemMetadataBadges,
} from "./taskTaxonomy";
import catalogRegistryRaw from "../../lib/dataSourceCatalogRegistry.json" with { type: "json" };
import { taskDataTypeKey } from "./downloadFilterLogic";
import { humanTaskLabel } from "../../shell/api/taskCardNaming";

test.afterEach(() => {
  cleanup();
  setCurrentLocale("zh-CN");
});

function makeParentSarTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "sar-parent-1",
    revision: 2,
    category: "scene_download",
    name: "Sentinel-1 下载",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    dataset: "SENTINEL-1",
    status: "completed",
    done_bytes: 2_048_000,
    total_bytes: 2_048_000,
    items_count: 1,
    completed_items_count: 1,
    failed_items_count: 0,
    output_dir: "E:/EOStage/sar-parent-1",
    created_at: "2026-12-01T10:00:00Z",
    updated_at: "2026-12-01T10:05:00Z",
    scene_ids: ["S1A_IW_SLC__1SDV_20261201"],
    ...overrides,
  };
}

function makeCompanionOrbitTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "orbit-comp-1",
    revision: 1,
    category: "scene_download",
    name: "精密轨道 POEORB",
    provider: "ASF",
    source_provider_id: "orbit.sentinel-1.poeorb.v1",
    dataset: "POEORB",
    auxiliary_kind: "AUX_POEORB",
    source_task_id: "sar-parent-1",
    status: "completed",
    done_bytes: 4_100_000,
    total_bytes: 4_100_000,
    items_count: 1,
    completed_items_count: 1,
    failed_items_count: 0,
    output_dir: "E:/EOStage/sar-parent-1/orbit",
    scene_items: [
      {
        item_id: "orb-1",
        scene_id: "S1A_OPER_AUX_POEORB_OPOD_20261201T000000.EOF",
        status: "completed",
        done_bytes: 4_100_000,
        total_bytes: 4_100_000,
        destination: "E:/EOStage/sar-parent-1/orbit/S1A_OPER_AUX_POEORB_OPOD_20261201T000000.EOF",
        resolved_orbit_type: "POEORB",
      },
    ],
    ...overrides,
  };
}

function makeGacosTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "gacos-request-abc123",
    revision: 1,
    category: "scene_download",
    name: "GACOS 大气延迟申请",
    provider: "GACOS",
    source_provider_id: "gacos.webform",
    dataset: "GACOS",
    status: "paused",
    done_bytes: 0,
    total_bytes: null,
    items_count: 2,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "E:/EOStage/gacos-request-abc123",
    bbox: [103.5, 30.2, 104.5, 31.2],
    scene_ids: ["2026-11-01", "2026-11-13"],
    created_at: "2026-12-01T08:00:00Z",
    updated_at: "2026-12-01T08:00:10Z",
    ...overrides,
  };
}

function makeDemTask(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "dem-task-1",
    revision: 1,
    category: "dem_convert",
    name: "COP30 DEM 下载与转换",
    provider: "OpenTopography",
    source_provider_id: "dem.cop30.v1",
    dataset: "COP30 DEM",
    status: "completed",
    done_bytes: 8_388_608,
    total_bytes: 8_388_608,
    network_bytes_received: 5_242_880,
    items_count: 1,
    completed_items_count: 1,
    failed_items_count: 0,
    output_dir: "E:/EOStage/dem-task-1",
    bbox: [103.5, 30.2, 104.5, 31.2],
    scene_ids: ["cop30_dem_clipped.tif"],
    ...overrides,
  };
}

test("Titlebar & Download Center keep companion precise orbit as an independent task card (4 total) and preserve GACOS submitted status", () => {
  const sar = makeParentSarTask();
  const orbit = makeCompanionOrbitTask();
  const gacos = makeGacosTask({ completed_items_count: 2 });
  const dem = makeDemTask();
  const rawTasks = [sar, orbit, gacos, dem]; // 4 independent top-level tasks (companion orbit is NOT folded)

  const titlebarView = render(
    <I18nProvider>
      <DesktopTitlebar
        activeDownloadCount={0}
        downloadTasks={rawTasks}
        onOpenDownloadDrawer={() => {}}
      />
    </I18nProvider>,
  );

  const trigger = titlebarView.getByTestId("titlebar-download-trigger");
  assert.ok(trigger.textContent?.includes("4"));
  fireEvent.click(trigger);

  const popover = titlebarView.getByTestId("titlebar-download-popover");
  assert.ok(popover.textContent?.includes("共 4 项"));
  assert.ok(popover.textContent?.includes("已提交申请"));
  assert.ok(popover.textContent?.includes("100%"));
  assert.ok(!popover.textContent?.includes("已暂停"));
  assert.equal(titlebarView.getAllByTestId("titlebar-download-popover-item").length, 4);
  cleanup();

  const drawerView = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={rawTasks}
      />
    </I18nProvider>,
  );

  assert.ok(drawerView.getByText("4 项"));
  assert.ok(drawerView.queryByTestId("download-subview-artifacts") === null);
});

test("DownloadTaskRow hides directory & folder button and shows details button for GACOS, and hides pin on history rows", () => {
  const gacos = makeGacosTask();
  const gacosView = render(
    <I18nProvider>
      <DownloadTaskRow
        task={gacos}
        onViewDetails={() => {}}
        onOpenFolder={() => {}}
        onTogglePriority={() => {}}
      />
    </I18nProvider>,
  );

  assert.ok(gacosView.queryByTestId("task-page-metadata") === null);
  assert.ok(gacosView.queryByRole("button", { name: "打开所在目录" }) === null);
  assert.ok(gacosView.queryByRole("button", { name: "置顶任务" }) === null);
  assert.ok(gacosView.getByRole("button", { name: "查看详情" }) !== null);
  cleanup();

  for (const status of ["completed", "failed", "cancelled", "interrupted"] as const) {
    const historyRowView = render(
      <I18nProvider>
        <DownloadTaskRow
          task={makeParentSarTask({ status })}
          onViewDetails={() => {}}
          onOpenFolder={() => {}}
          onTogglePriority={() => {}}
        />
      </I18nProvider>,
    );
    assert.ok(historyRowView.queryByRole("button", { name: "置顶任务" }) === null, status);
    if (status === "completed") {
      fireEvent.click(historyRowView.getByRole("button", { name: "展开分景进度" }));
      assert.ok(historyRowView.queryByTestId("download-catalog-bundle-bar") === null);
      assert.ok(historyRowView.queryByTestId("deliver-external-gis-btn") === null);
      assert.ok(historyRowView.queryByTestId("raster-pixel-probe") === null);
    }
    cleanup();
  }

  for (const status of ["queued", "running", "paused"] as const) {
    const queueRowView = render(
      <I18nProvider>
        <DownloadTaskRow
          task={makeParentSarTask({ status })}
          onTogglePriority={() => {}}
        />
      </I18nProvider>,
    );
    assert.ok(queueRowView.getByRole("button", { name: "置顶任务" }) !== null, status);
    cleanup();
  }
});

test("TaskDetailView renders type-specific detail views without unknownTypeSafetyRejected or demNotSupported", async () => {
  const gacos = makeGacosTask();
  const orbit = makeCompanionOrbitTask({ source_task_id: "sar-parent-1" });
  const dem = makeDemTask();
  const sar = makeParentSarTask();
  const optical = makeParentSarTask({
    task_id: "s2-task-1",
    provider: "CDSE",
    source_provider_id: "cdse.sentinel-2",
    dataset: "SENTINEL-2",
    name: "Sentinel-2 L2A",
  });

  // 1. GACOS detail
  const gacosDrawer = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[gacos]}
        focusTaskRequest={{ taskId: gacos.task_id, nonce: 1 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(gacosDrawer.getByTestId("detail-section-gacos") !== null);
  });
  assert.ok(gacosDrawer.getByTestId("gacos-email-delivery-card") !== null);
  assert.ok(gacosDrawer.queryByTestId("source-batch-details") === null);
  assert.ok(!gacosDrawer.container.textContent?.includes("任务类型未知或不可靠"));
  assert.ok(gacosDrawer.getByTestId("task-events-details") !== null);
  cleanup();

  // 2. Orbit detail
  const orbitDrawer = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[sar, orbit]}
        focusTaskRequest={{ taskId: orbit.task_id, nonce: 2 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(orbitDrawer.getByTestId("detail-section-orbit") !== null);
  });
  assert.ok(orbitDrawer.container.textContent?.includes("S1A_OPER_AUX_POEORB_OPOD_20261201T000000.EOF"));
  assert.ok(orbitDrawer.queryByTestId("source-batch-details") === null);
  assert.ok(!orbitDrawer.container.textContent?.includes("任务类型未知或不可靠"));
  cleanup();

  // 3. DEM detail
  const demDrawer = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[dem]}
        focusTaskRequest={{ taskId: dem.task_id, nonce: 3 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(demDrawer.getByTestId("detail-section-dem") !== null);
  });
  assert.ok(demDrawer.queryByTestId("source-batch-details") === null);
  assert.ok(!demDrawer.container.textContent?.includes("DEM 转换任务不支持从来源批次追加"));
  cleanup();

  // 4. Optical imagery without supported catalog source batch does NOT show source-batch-details
  const opticalDrawer = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[optical]}
        focusTaskRequest={{ taskId: optical.task_id, nonce: 4 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(opticalDrawer.getByTestId("detail-section-imagery") !== null);
  });
  assert.ok(opticalDrawer.queryByTestId("source-batch-details") === null);
  assert.ok(!opticalDrawer.container.textContent?.includes("任务类型未知或不可靠"));
  cleanup();

  // 5. Supported ASF Sentinel-1 imagery puts source batch inside collapsible <details>
  const sarDrawer = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[sar]}
        focusTaskRequest={{ taskId: sar.task_id, nonce: 5 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(sarDrawer.getByTestId("detail-section-imagery") !== null);
  });
  assert.ok(sarDrawer.getByTestId("source-batch-details") !== null);
});

test("taskDetailLogic classifies types, source-batch support, and genuine quicklook URLs", () => {
  assert.equal(classifyDetailTaskKind(makeGacosTask()), "gacos");
  assert.equal(classifyDetailTaskKind(makeCompanionOrbitTask()), "orbit");
  assert.equal(classifyDetailTaskKind(makeDemTask()), "dem");
  assert.equal(classifyDetailTaskKind(makeParentSarTask()), "imagery");

  assert.equal(hasSupportedCatalogSourceBatch(makeGacosTask()), false);
  assert.equal(hasSupportedCatalogSourceBatch(makeCompanionOrbitTask()), false);
  assert.equal(hasSupportedCatalogSourceBatch(makeDemTask()), false);
  assert.equal(hasSupportedCatalogSourceBatch(makeParentSarTask()), true);

  assert.equal(extractSnapshotItemQuicklookUrl({ metadata: {}, payload: {} }), null);
  assert.equal(
    extractSnapshotItemQuicklookUrl({
      metadata: { quicklook_url: "https://example.com/ql.png" },
      payload: {},
    }),
    "https://example.com/ql.png",
  );
});

test("Major-1: Sentinel-1 sentinel1_slc/grd tasks are supported in TaskSourceBatchPanel without false unknownTypeSafetyRejected", async () => {
  const sarSlc = makeParentSarTask({ task_type: "sentinel1_slc" });
  const sarGrd = makeParentSarTask({ task_id: "sar-grd-1", task_type: "sentinel1_grd" });
  const nisar = makeParentSarTask({ task_id: "nisar-1", dataset: "NISAR_L2", task_type: "nisar_subset" });

  assert.equal(hasSupportedCatalogSourceBatch(sarSlc), true);
  assert.equal(hasSupportedCatalogSourceBatch(sarGrd), true);
  assert.equal(hasSupportedCatalogSourceBatch(nisar), false);

  const base = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskSourceBatchPage: async () => ({
        ok: true,
        page: {
          task_id: "sar-slc-panel",
          source_batch_id: "batch-1",
          task_revision: 1,
          task_status: "completed",
          page_index: 0,
          page_size: 24,
          total_count: 1,
          items: [
            {
              ordinal: 0,
              belongs_to_task: true,
              task_status: "completed",
              checked: true,
              bytes_completed: 100,
              total_bytes: 100,
              bytes_per_second: 0,
              failure: null,
              item: {
                item_id: "s1-item-1",
                provider_id: "asf.catalog",
                display_name: "S1A_IW_SLC_1",
                acquisition_datetime: "2026-12-01T00:00:00Z",
                footprint_geojson: null,
                metadata: { dataset: "SENTINEL-1" },
                payload: {},
              },
            },
          ],
        },
      }),
    },
  });

  const view = render(
    <I18nProvider>
      <TaskSourceBatchPanel
        taskId="sar-slc-panel"
        taskTitle="Sentinel-1 SLC"
        taskStatus="completed"
        taskCategory="scene_download"
        datasetLabel="SENTINEL-1"
        sourceProviderId="asf.catalog"
        taskType="sentinel1_slc"
        newTaskPolicyReady={true}
        newTaskConcurrency={2}
        newTaskDownloadLayout="direct"
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.getByText("S1A_IW_SLC_1") !== null);
  });
  assert.ok(!view.container.textContent?.includes("任务类型未知或不可靠"));
});

test("Major-2: Completed parent SAR sits in history while queued companion POEORB stays independently in queue (4 independent rows)", () => {
  const sarCompleted = makeParentSarTask({ status: "completed", task_type: "sentinel1_slc" });
  const orbitQueued = makeCompanionOrbitTask({ status: "queued", source_task_id: "sar-parent-1" });
  const gacos = makeGacosTask();
  const dem = makeDemTask();

  const drawer = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[sarCompleted, orbitQueued, gacos, dem]}
      />
    </I18nProvider>,
  );

  // Header shows 4 independent tasks: queue has 1 (POEORB), history has 3 (SAR + GACOS + DEM)
  assert.ok(drawer.getByText("4 项") !== null);
  assert.ok(drawer.getByText("执行队列") !== null);
  assert.equal(drawer.container.querySelectorAll('[data-task-id]').length, 4);

  // Clicking "进行中" + "精密轨道" shows the independent companion orbit card
  fireEvent.click(drawer.getByTestId("download-status-filter-active"));
  fireEvent.click(drawer.getByRole("button", { name: /精密轨道/ }));
  assert.equal(drawer.container.querySelectorAll('[data-task-id]').length, 1);
  assert.ok(drawer.container.querySelector('[data-task-id="orbit-comp-1"]') !== null);
});

test("Major-3: gacos.local-result and gacos.manual-result classify as local tasks, and sentinel1.orbit classifies as orbit", async () => {
  const gacosManual = makeParentSarTask({
    task_id: "gacos-result-1",
    source_provider_id: "gacos.manual-result",
    provider: "GACOS",
    dataset: "GACOS",
    output_dir: "E:/EOStage/gacos-result-1",
    status: "paused",
  });
  const gacosLocal = makeParentSarTask({
    task_id: "gacos-import-1",
    source_provider_id: "gacos.local-result",
    provider: "GACOS",
    dataset: "GACOS",
  });
  const formalOrbit = makeParentSarTask({
    task_id: "task-123-orbit",
    source_provider_id: "sentinel1.orbit",
    dataset: "SENTINEL-1",
    auxiliary_kind: null,
  });

  assert.equal(classifyDetailTaskKind(gacosManual), "imagery");
  assert.equal(classifyDetailTaskKind(gacosLocal), "imagery");
  assert.equal(classifyDetailTaskKind(formalOrbit), "orbit");

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[gacosManual]}
        focusTaskRequest={{ taskId: gacosManual.task_id, nonce: 1 }}
        onOpenFolder={() => {}}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.getByTestId("detail-section-imagery") !== null);
  });
  assert.ok(view.queryByTestId("gacos-email-delivery-card") === null);
  assert.ok(view.container.textContent?.includes("E:/EOStage/gacos-result-1"));
});

test("Major-4: GACOS detail reads payload.output_format/dates and avoids false green badge when rejected", async () => {
  const gacos = makeGacosTask();
  const base = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async () => ({
        ok: true,
        page: {
          task_id: gacos.task_id,
          revision: gacos.revision,
          page_index: 0,
          page_size: 100,
          total_count: 1,
          source_total_bytes: null,
          network_bytes_received: null,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "paused",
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
              item: {
                item_id: "gacos-item-1",
                provider_id: "gacos.webform",
                display_name: "GACOS 请求 1",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: {},
                payload: {
                  output_format: "binary",
                  dates: ["2026-11-01", "2026-11-13"],
                  hour: 6,
                  minute: 0,
                },
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
      gacosRequestStatus: async () => ({
        ok: true,
        task_id: gacos.task_id,
        task_status: "paused",
        submitted_count: 0,
        application_completed: false,
        manual_action_required: false,
        automatic_retry_allowed: false,
        message: "申请被明确拒绝",
        request_groups: [
          {
            item_id: "gacos-item-1",
            dates: ["2026-11-01", "2026-11-13"],
            hour: 6,
            minute: 0,
            bbox: [103.5, 30.2, 104.5, 31.2],
          },
        ],
        records: [
          {
            attempt_id: "att-1",
            task_id: gacos.task_id,
            item_id: "gacos-item-1",
            attempt_number: 0,
            state: "rejected",
            reason_code: "HTTP_500",
            http_status: 500,
            automatic_retry_allowed: false,
            created_at: "2026-12-01T08:00:05Z",
            updated_at: "2026-12-01T08:00:06Z",
          },
        ],
      }),
    },
  });

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[gacos]}
        focusTaskRequest={{ taskId: gacos.task_id, nonce: 1 }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.getByText("Binary (.ztd)") !== null);
  });
  assert.ok(view.getByText("06:00 UTC") !== null);
  assert.ok(view.getByText("2026-11-01") !== null);
  assert.ok(view.queryByTestId("gacos-submitted-badge") === null);
  assert.ok(view.getByTestId("gacos-rejected-badge") !== null);
  assert.ok(view.container.textContent?.includes("申请被明确拒绝"));
});

test("Major-5: hasPreviewableQuicklook supports NISAR routes[].locator, CDSE S2, and Landsat browse_available", () => {
  assert.equal(
    hasPreviewableQuicklook({
      provider_id: "asf.nisar",
      metadata: {
        assets: [
          {
            role: "browse",
            routes: [{ scheme: "https", locator: "https://datapool.asf.alaska.edu/BROWSE/NISAR/ql.png" }],
          },
        ],
      },
      payload: {},
    }),
    true,
  );
  assert.equal(
    hasPreviewableQuicklook({
      provider_id: "copernicus.dataspace.odata",
      metadata: { logical_dataset: "optical.sentinel-2.l2a" },
      payload: {},
    }),
    true,
  );
  assert.equal(
    hasPreviewableQuicklook({
      provider_id: "usgs.landsat",
      metadata: { properties: { browse_available: true } },
      payload: {},
    }),
    true,
  );
  assert.equal(
    hasPreviewableQuicklook({
      provider_id: "asf.catalog",
      metadata: {},
      payload: {},
    }),
    false,
  );
});

test("P2-1: Unsent/partial/rejected paused GACOS tasks never show green 已提交申请 or 100%", () => {
  const unsentGacos = makeGacosTask({ status: "paused", items_count: 2, completed_items_count: 0 });
  const partialGacos = makeGacosTask({
    task_id: "gacos-request-partial",
    status: "paused",
    items_count: 2,
    completed_items_count: 1,
  });
  const confirmedGacos = makeGacosTask({
    task_id: "gacos-request-ok",
    status: "paused",
    items_count: 2,
    completed_items_count: 2,
  });

  // agentWork.ts
  assert.notEqual(taskStatusLabel(unsentGacos), "已提交申请");
  assert.notEqual(taskProgressPercent(unsentGacos), 100);
  assert.notEqual(taskStatusLabel(partialGacos), "已提交申请");
  assert.notEqual(taskProgressPercent(partialGacos), 100);
  assert.equal(taskStatusLabel(confirmedGacos), "已提交申请");
  assert.equal(taskProgressPercent(confirmedGacos), 100);

  // DesktopTitlebar popover
  const titlebarView = render(
    <I18nProvider>
      <DesktopTitlebar
        activeDownloadCount={0}
        downloadTasks={[unsentGacos]}
        onOpenDownloadDrawer={() => {}}
      />
    </I18nProvider>,
  );
  fireEvent.click(titlebarView.getByTestId("titlebar-download-trigger"));
  const popover = titlebarView.getByTestId("titlebar-download-popover");
  assert.ok(!popover.textContent?.includes("已提交申请"));
  assert.ok(!popover.textContent?.includes("100%"));
  cleanup();

  // DownloadTaskRow
  const rowView = render(
    <I18nProvider>
      <DownloadTaskRow task={unsentGacos} onViewDetails={() => {}} />
    </I18nProvider>,
  );
  assert.ok(rowView.queryByTestId("gacos-submitted-badge") === null);
});

test("P2-2: Pending NISAR recovery mounts TaskSourceBatchPanel without false red safety error", async () => {
  const nisarTask = makeParentSarTask({
    task_id: "nisar-pending-recovery-1",
    dataset: "NISAR_L2",
    task_type: "nisar_subset",
  });
  const normalNisar = makeParentSarTask({
    task_id: "nisar-normal-1",
    dataset: "NISAR_L2",
    task_type: "nisar_subset",
  });

  // Normal NISAR without pending recovery does not mount source-batch-details
  const normalDrawer = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        harnessData={[normalNisar]}
        focusTaskRequest={{ taskId: normalNisar.task_id, nonce: 1 }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(normalDrawer.getByTestId("detail-section-imagery") !== null);
  });
  assert.ok(normalDrawer.queryByTestId("source-batch-details") === null);
  cleanup();

  // Pending NISAR recovery mounts source-batch-details with recovery action and zero nisarSafetyRejected
  window.localStorage.setItem(
    `${NISAR_RECOVERY_STORAGE_PREFIX}${nisarTask.task_id}`,
    JSON.stringify({ new_task_id: "nisar-successor-9" }),
  );
  try {
    const recoveryDrawer = render(
      <I18nProvider>
        <DesktopDownloadDrawer
          open={true}
          variant="page"
          harnessData={[nisarTask]}
          focusTaskRequest={{ taskId: nisarTask.task_id, nonce: 2 }}
        />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(recoveryDrawer.getByTestId("source-batch-details") !== null);
    });
    assert.ok(recoveryDrawer.container.textContent?.includes("核对 NISAR 恢复请求"));
    assert.ok(!recoveryDrawer.container.textContent?.includes("为保证数据安全已拒绝写操作"));
  } finally {
    window.localStorage.removeItem(`${NISAR_RECOVERY_STORAGE_PREFIX}${nisarTask.task_id}`);
  }
});

test("Task taxonomy, naming, and empty-channel suppression eliminate SAR-on-DEM, em-dash, and 未知渠道", async () => {
  // 1. Internal classification taxonomy covers 4 canonical domains
  assert.equal(classifyTaskDomain({ source_provider_id: "asf.catalog", task_type: "sentinel1_slc" }).domain, "sar_imagery");
  assert.equal(classifyTaskDomain({ dataset: "optical.sentinel-2.l2a" }).domain, "optical_imagery");
  assert.equal(classifyTaskDomain({ source_provider_id: "dem.cop30.v1" }).domain, "auxiliary_data");
  assert.equal(classifyTaskDomain({ source_provider_id: "sentinel1.orbit" }).domain, "auxiliary_data");
  assert.equal(classifyTaskDomain({ source_provider_id: "gacos.webform" }).domain, "atmospheric_correction");

  // 2. DEM with null dataset_id is named Copernicus DEM 30m, never "SAR 影像"
  const demLabel = humanTaskLabel({ provider_id: "dem.cop30.v1", dataset_id: null, selected_count: 1 });
  assert.equal(demLabel.title, "Copernicus DEM 30m (GLO-30)");
  assert.equal(demLabel.title.includes("SAR"), false);

  // 3. taskDataTypeKey never returns "—" and unifies Sentinel-1 family
  assert.equal(
    taskDataTypeKey({ source_provider_id: "asf.catalog", task_type: "sentinel1_slc", dataset: "—" }),
    "Sentinel-1",
  );
  assert.equal(
    taskDataTypeKey({ source_provider_id: "dem.cop30.v1", dataset: "—" }),
    "builtin:dem_convert",
  );

  // 4. Empty data_channel does not render 未知渠道 badge, and internal domain badge is absent on card face (shown only inside "i" detail view)
  const gacos = makeGacosTask({ data_channel: "" });
  const rowView = render(
    <I18nProvider>
      <DesktopDownloadDrawer open variant="page" tasks={[gacos]} />
    </I18nProvider>,
  );
  assert.ok(rowView.queryByText("未知渠道") === null);
  assert.equal(rowView.queryByTestId("task-domain-badge"), null);
  assert.equal(rowView.queryByText("大气校正数据"), null);
  fireEvent.click(rowView.getByRole("button", { name: /详情|Details/i }));
  await waitFor(() => {
    assert.ok(rowView.getByText("大气校正数据"));
  });

  // 5. Delivered imagery list metadata badges and practical search/copy/export controls
  assert.deepEqual(
    extractItemMetadataBadges({
      metadata: { path_number: 55, frame_number: 96, flight_direction: "ASCENDING" },
      payload: {},
    }),
    ["Path 55 / Frame 96", "ASCENDING"],
  );
});

test("Normative contract: every entry in dataSourceCatalogRegistry.json maps to an explicit scientific domain", () => {
  const registry = catalogRegistryRaw as Record<string, { category?: string }>;
  const entries = Object.entries(registry);
  assert.ok(entries.length > 0);
  for (const [resourceId, entry] of entries) {
    assert.ok(
      entry.category && CATALOG_CATEGORY_TO_DOMAIN[entry.category],
      `Catalog category '${entry.category}' for '${resourceId}' must be mapped in CATALOG_CATEGORY_TO_DOMAIN`,
    );
    const classified = classifyTaskDomain({ source_provider_id: resourceId, dataset: resourceId });
    assert.notEqual(
      classified.domain,
      "other",
      `Catalog resource '${resourceId}' must not fall back to 'other'`,
    );
    assert.equal(classified.catalogResourceId, resourceId);
  }
});

test("Bug 2 regression: ASF full-scene NISAR task renders NISAR title & badge, while Sentinel-1 keeps Sentinel-1", () => {
  const { title: nisarTitle, subtitle: nisarProvider } = humanTaskLabel({
    provider_id: "asf.catalog",
    dataset_id: "NISAR",
    selected_count: 2,
    task_type: "nisar_complete",
  });
  assert.ok(nisarTitle.includes("NISAR"), `Expected NISAR title, got ${nisarTitle}`);
  assert.ok(!nisarTitle.includes("Sentinel-1"));

  const nisarFullTask = makeParentSarTask({
    task_id: "nisar-full-2",
    name: nisarTitle,
    provider: nisarProvider,
    source_provider_id: "asf.catalog",
    dataset: "NISAR",
    task_type: "nisar_complete",
    status: "running",
    items_count: 2,
    completed_items_count: 0,
    scene_ids: [
      "NISAR_L1_PR_RSLC_038_038_A_166_2005_DHDH_A_20261213T211139_20261213T211213_P05036_N_F_J_001.h5",
      "NISAR_L1_PR_RSLC_038_038_A_165_2005_DHDH_A_20261213T211105_20261213T211140_P05036_N_F_J_001.h5",
    ],
  });
  const sentinel1Task = makeParentSarTask({
    task_id: "s1-full-2",
    name: "Sentinel-1 (2个产品)",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    dataset: "SENTINEL-1",
    status: "running",
    items_count: 2,
    completed_items_count: 0,
  });

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer open variant="page" tasks={[nisarFullTask, sentinel1Task]} />
    </I18nProvider>,
  );

  assert.equal(view.container.querySelectorAll('[data-testid="task-domain-badge"]').length, 0);

  const nisarRow = view.container.querySelector('[data-task-id="nisar-full-2"]') as HTMLElement;
  assert.ok(nisarRow);
  const nisarCardText = nisarRow.textContent || "";
  assert.ok(nisarCardText.includes("NISAR"), nisarCardText);
  assert.ok(!nisarCardText.includes("Sentinel-1"), nisarCardText);
  assert.equal(nisarCardText.includes("雷达影像"), false, nisarCardText);

  const sentinelRow = view.container.querySelector('[data-task-id="s1-full-2"]') as HTMLElement;
  assert.ok(sentinelRow);
  const sentinelCardText = sentinelRow.textContent || "";
  assert.ok(sentinelCardText.includes("Sentinel-1"), sentinelCardText);
  assert.equal(sentinelCardText.includes("雷达影像"), false, sentinelCardText);
});

test("Bug 3 regression: active/running NISAR subset task exposes clickable i detail button and displays freq/pol summary without dead detail copy", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  const canonicalIntentJson = JSON.stringify({
    selected_frequency: "A",
    selected_frequencies: ["A", "B"],
    selected_polarizations: ["HH", "HV"],
  });
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => ({
        ok: true,
        page: {
          task_id: request.task_id,
          revision: request.expected_revision,
          page_index: 0,
          page_size: request.page_size,
          total_count: 2,
          source_total_bytes: null,
          network_bytes_received: null,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "active",
              bytes_completed: 1_024_000,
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
              item: {
                item_id: "nisar-item-1",
                provider_id: "asf.nasa.earthdata",
                display_name: "NISAR_L1_PR_RSLC_038_038_A_166_2005_DHDH_A_20261213T211139_20261213T211213_P05036_N_F_J_001",
                acquisition_datetime: "2026-12-13T21:11:39Z",
                footprint_geojson: null,
                metadata: {
                  nisar_subset_prepared_intent_v2_envelope: {
                    envelope_contract: "NisarSubsetPreparedIntentEnvelopeV2",
                    schema_version: 2,
                    canonical_intent_json: canonicalIntentJson,
                  },
                },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    },
  });

  const runningSubsetTask = makeParentSarTask({
    task_id: "nisar-subset-running-1",
    revision: 1,
    name: "NISAR L-Band RSLC · 字节区间裁剪 (2个产品)",
    provider: "ASF",
    source_provider_id: "asf.nasa.earthdata",
    dataset: "sar.nisar.l.rslc.validated.v1",
    task_type: "nisar_subset",
    status: "running",
    items_count: 2,
    completed_items_count: 0,
  });

  let openedDetailTaskId: string | null = null;
  const view = render(
    <I18nProvider>
      <DownloadTaskRow
        task={runningSubsetTask}
        compact={false}
        onPause={() => {}}
        onCancel={() => {}}
        onOpenFolder={() => {}}
        onViewDetails={() => {
          openedDetailTaskId = runningSubsetTask.task_id;
        }}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    const planEl = view.getByTestId("nisar-subset-plan-summary");
    assert.ok(
      planEl.textContent?.includes("频段 A+B") && planEl.textContent?.includes("极化 HH+HV"),
      `Expected inline frequency/polarization summary, got: ${planEl.textContent}`,
    );
  });
  assert.ok(
    !view.container.textContent?.includes("频段/极化见任务详情"),
    "Must never render dead detail pointer copy",
  );

  const detailsBtn = view.getByRole("button", { name: /详情|Details/i });
  assert.ok(detailsBtn !== null, "Active/running task row must expose clickable i detail button");
  fireEvent.click(detailsBtn);
  assert.equal(openedDetailTaskId, "nisar-subset-running-1");
});

test("Pinning is active-queue priority only: legacy/completed tasks never render pin badge/button or pin-sort in history", async () => {
  window.localStorage.setItem("eostage.downloadPriorityTaskIds.v1", JSON.stringify(["done-old", "queue-1"]));
  registerTestDesktopShellBridge({
    application: {
      unified: {
        listPinnedTasks: async () => ["done-old", "queue-1"],
        taskRetryFallbackEligibility: async () => ({}),
      },
    },
  } as unknown as Parameters<typeof registerTestDesktopShellBridge>[0]);

  try {
    const activeQueued = makeParentSarTask({
      task_id: "queue-1",
      name: "Queue Task",
      status: "queued",
      created_at: "2026-12-01T00:00:00Z",
    });
    const olderCompleted = makeParentSarTask({
      task_id: "done-old",
      name: "Older Completed Task",
      status: "completed",
      created_at: "2026-12-01T00:01:00Z",
      updated_at: "2026-12-01T00:05:00Z",
    });
    const newerCompleted = makeParentSarTask({
      task_id: "done-new",
      name: "Newer Completed Task",
      status: "completed",
      created_at: "2026-12-02T00:00:00Z",
      updated_at: "2026-12-02T00:05:00Z",
    });

    const view = render(
      <I18nProvider>
        <DesktopDownloadDrawer
          open
          variant="page"
          tasks={[activeQueued, olderCompleted, newerCompleted]}
        />
      </I18nProvider>,
    );

    // Active queued task retains pin badge; completed tasks do NOT even if listed in legacy storage/bridge.
    await waitFor(() => {
      const stored = JSON.parse(window.localStorage.getItem("eostage.downloadPriorityTaskIds.v1") || "[]");
      assert.deepEqual(stored, ["queue-1"]);
    });

    assert.equal(view.getAllByTestId("task-priority-badge").length, 1);
    const doneOldRow = view.container.querySelector('[data-task-id="done-old"]') as HTMLElement;
    assert.ok(doneOldRow !== null);
    assert.ok(doneOldRow.querySelector('[data-testid="task-priority-badge"]') === null);
    assert.ok(doneOldRow.querySelector('button[aria-label="置顶任务"]') === null);
    assert.ok(doneOldRow.querySelector('button[aria-label="取消置顶"]') === null);

    // History order stays reverse-chronological (done-new before done-old), never pin-sorted.
    const renderedIds = Array.from(
      view.container.querySelectorAll("[data-task-id]"),
    ).map((el) => el.getAttribute("data-task-id"));
    assert.deepEqual(renderedIds, ["queue-1", "done-new", "done-old"]);
    cleanup();

    // Direct DownloadTaskRow guard: even if caller passes priority="high" to a completed task, never render pin badge.
    const directDoneView = render(
      <I18nProvider>
        <DownloadTaskRow task={olderCompleted} priority="high" onTogglePriority={() => {}} />
      </I18nProvider>,
    );
    assert.ok(directDoneView.queryByTestId("task-priority-badge") === null);
    assert.ok(directDoneView.queryByRole("button", { name: "取消置顶" }) === null);
    assert.ok(directDoneView.queryByRole("button", { name: "置顶任务" }) === null);
  } finally {
    clearTestDesktopShellBridge();
    window.localStorage.removeItem("eostage.downloadPriorityTaskIds.v1");
  }
});

test("Download Center unifies L/S/full/subset/legacy NISAR tasks into one filter pill and symmetric L/S hierarchy", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  const v2Intent = (freqs: string[], pols: string[]) =>
    JSON.stringify({
      selected_frequency: freqs[0] || "A",
      selected_frequencies: freqs,
      selected_polarizations: pols,
    });

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => {
        if (request.task_id === "nisar-l-gslc-multi") {
          return {
            ok: true,
            page: {
              task_id: request.task_id,
              revision: request.expected_revision,
              page_index: 0,
              page_size: request.page_size,
              total_count: 1,
              source_total_bytes: null,
              network_bytes_received: null,
              items: [
                {
                  ordinal: 0,
                  checked: true,
                  status: "completed",
                  bytes_completed: 2_000_000,
                  total_bytes: 2_000_000,
                  source_total_bytes: null,
                  bytes_per_second: 0,
                  attempt: 1,
                  destination: null,
                  failure: null,
                  finished_at: null,
                  retryable: false,
                  local_reuse: null,
                  orbit_recheck: null,
                  item: {
                    item_id: "item-l-gslc-1",
                    provider_id: "nisar_hdf5_subset",
                    display_name: "NISAR_L2_PR_GSLC_038_038_A_166_2005_DHDH_A_20261213T211139_20261213T211213_P05036_N_F_J_001.h5",
                    acquisition_datetime: "2026-12-13T21:11:39Z",
                    footprint_geojson: null,
                    metadata: {
                      band: "L",
                      processing_level: "GSLC",
                      subset_frequencies: ["frequencyA"],
                      subset_datasets: ["HH"],
                    },
                    payload: {},
                    asset_access: null,
                    execution_policy: null,
                  },
                },
              ],
            },
          };
        }
        if (request.task_id === "nisar-l-gunw-multi") {
          return {
            ok: true,
            page: {
              task_id: request.task_id,
              revision: request.expected_revision,
              page_index: 0,
              page_size: request.page_size,
              total_count: 1,
              source_total_bytes: null,
              network_bytes_received: null,
              items: [
                {
                  ordinal: 0,
                  checked: true,
                  status: "completed",
                  bytes_completed: 1_500_000,
                  total_bytes: 1_500_000,
                  source_total_bytes: null,
                  bytes_per_second: 0,
                  attempt: 1,
                  destination: null,
                  failure: null,
                  finished_at: null,
                  retryable: false,
                  local_reuse: null,
                  orbit_recheck: null,
                  item: {
                    item_id: "item-l-gunw-1",
                    provider_id: "nisar_hdf5_subset",
                    display_name: "NISAR_L2_PR_GUNW_038_038_A_166_165_20261213T211139_20261225T211139_P05036_N_F_J_001.h5",
                    acquisition_datetime: "2026-12-13T21:11:39Z",
                    footprint_geojson: null,
                    metadata: {
                      band: "L",
                      processing_level: "GUNW",
                    },
                    payload: {},
                    asset_access: null,
                    execution_policy: null,
                  },
                },
              ],
            },
          };
        }
        const isSBand = request.task_id === "nisar-s-rslc-legacy";
        return {
          ok: true,
          page: {
            task_id: request.task_id,
            revision: request.expected_revision,
            page_index: 0,
            page_size: request.page_size,
            total_count: 1,
            source_total_bytes: null,
            network_bytes_received: null,
            items: [
              {
                ordinal: 0,
                checked: true,
                status: "completed",
                bytes_completed: 1_500_000,
                total_bytes: 1_500_000,
                source_total_bytes: null,
                bytes_per_second: 0,
                attempt: 1,
                destination: null,
                failure: null,
                finished_at: null,
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: `${request.task_id}-item-1`,
                  provider_id: isSBand ? "bhoonidhi" : "asf.nasa.earthdata",
                  display_name: isSBand
                    ? "NISAR_S1_PR_RSLC_004_092_D_085_2005_DHDH_A_20260602T143252_20260602T143326_P05036_N_F_J_001.h5"
                    : "NISAR_L1_PR_RSLC_038_038_A_166_2005_DHDH_A_20261213T211139_20261213T211213_P05036_N_F_J_001.h5",
                  acquisition_datetime: "2026-06-02T14:32:52Z",
                  footprint_geojson: null,
                  metadata: {
                    nisar_subset_prepared_intent_v2_envelope: {
                      envelope_contract: "NisarSubsetPreparedIntentEnvelopeV2",
                      schema_version: 2,
                      canonical_intent_json: v2Intent(["A"], ["HH"]),
                    },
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
    },
  });

  try {
    const tasks: ApplicationTask[] = [
      makeParentSarTask({
        task_id: "nisar-l-rslc-v2",
        name: "NISAR L-Band RSLC · 字节区间裁剪",
        provider: "ASF",
        source_provider_id: "asf.nasa.earthdata",
        dataset: "sar.nisar.l.rslc.validated.v1",
        task_type: "nisar_subset",
        status: "running",
        items_count: 1,
      }),
      makeParentSarTask({
        task_id: "nisar-l-gslc-multi",
        name: "NISAR · 字节区间裁剪",
        provider: "ASF",
        source_provider_id: "nisar_hdf5_subset",
        dataset: "nisar_hdf5_subset",
        task_type: "remote_derived_subset_v2",
        status: "completed",
        items_count: 1,
        completed_items_count: 1,
      }),
      makeParentSarTask({
        task_id: "nisar-l-gunw-multi",
        name: "NISAR L-Band GUNW",
        provider: "ASF",
        source_provider_id: "nisar_hdf5_subset",
        dataset: "sar.nisar.l.gunw.v1",
        task_type: "nisar_subset",
        status: "completed",
        items_count: 1,
        completed_items_count: 1,
        scene_ids: [
          "NISAR_L2_PR_GUNW_038_038_A_166_165_20261213T211139_20261225T211139_P05036_N_F_J_001.h5",
        ],
      }),
      makeParentSarTask({
        task_id: "nisar-s-rslc-legacy",
        name: "NISAR S-Band RSLC · 字节区间裁剪",
        provider: "ISRO Bhoonidhi",
        source_provider_id: "open_geodata.bhoonidhi_sband_products",
        dataset: "sar.nisar.s.ssar.rslc.v1",
        task_type: "nisar_subset",
        status: "failed",
        items_count: 2,
        failed_items_count: 2,
      }),
      makeParentSarTask({
        task_id: "nisar-l-full",
        name: "NISAR L-Band SAR · 整景下载 (2个产品)",
        provider: "ASF",
        source_provider_id: "asf.catalog",
        dataset: "NISAR",
        task_type: "nisar_complete",
        status: "completed",
        items_count: 2,
        completed_items_count: 2,
        scene_ids: [
          "NISAR_L1_PR_RSLC_038_038_A_166_2005_DHDH_A_20261213T211139_20261213T211213_P05036_N_F_J_001.h5",
          "NISAR_L1_PR_RSLC_038_038_A_165_2005_DHDH_A_20261213T211105_20261213T211140_P05036_N_F_J_001.h5",
        ],
      }),
      makeParentSarTask({
        task_id: "sentinel-1-ctrl",
        name: "Sentinel-1",
        provider: "ASF",
        source_provider_id: "asf.catalog",
        dataset: "SENTINEL-1",
        task_type: "sentinel1_slc",
        status: "completed",
        items_count: 1,
        completed_items_count: 1,
      }),
    ];

    const view = render(
      <I18nProvider>
        <DesktopDownloadDrawer open variant="page" tasks={tasks} />
      </I18nProvider>,
    );

    // Top filter pill bar MUST unify all 5 NISAR tasks into one "NISAR 5" pill, never NISAR L / NISAR S.
    const filterButtons = Array.from(view.container.querySelectorAll("button")).map((btn) =>
      (btn.textContent || "").replace(/\s+/g, " ").trim(),
    );
    assert.ok(filterButtons.some((txt) => txt === "NISAR5" || txt === "NISAR 5"), `Expected single 'NISAR5' pill in ${JSON.stringify(filterButtons)}`);
    assert.equal(
      filterButtons.some((txt) => txt.includes("NISAR L") || txt.includes("NISAR S")),
      false,
      `Found split NISAR L/S filter pills: ${JSON.stringify(filterButtons)}`,
    );

    // Wait for page metadata to hydrate GSLC & S-Band RSLC rows
    await waitFor(() => {
      const gslcRow = view.container.querySelector('[data-task-id="nisar-l-gslc-multi"]');
      assert.ok(gslcRow?.textContent?.includes("L-Band · GSLC"));
    });

    assert.equal(view.container.querySelectorAll('[data-testid="task-domain-badge"]').length, 0);

    // Check L-Band GSLC card hierarchy: icon-only scissors without visible text or bordered pill, and zero internal category badge
    const gslcRow = view.container.querySelector('[data-task-id="nisar-l-gslc-multi"]') as HTMLElement;
    const gslcTitleEl = gslcRow.querySelector("span.text-sm.font-semibold");
    assert.equal(gslcTitleEl?.textContent, "NISAR");
    assert.equal(gslcRow.querySelector('[data-testid="nisar-attribute-badge"]')?.textContent, "L-Band · GSLC");
    const gslcScissors = gslcRow.querySelector('[data-testid="subset-scissors-badge"]') as HTMLElement;
    assert.ok(gslcScissors !== null);
    assert.equal(gslcScissors.textContent, "");
    assert.equal(gslcScissors.getAttribute("aria-label"), "字节区间裁剪");
    assert.equal(gslcScissors.getAttribute("title"), "字节区间裁剪");
    assert.ok(gslcScissors.className.includes("border-0") && gslcScissors.className.includes("bg-transparent"));
    assert.ok(gslcScissors.querySelector("svg") !== null);
    assert.equal(gslcRow.textContent?.includes("字节区间裁剪"), false);
    assert.equal(gslcRow.textContent?.includes("雷达影像"), false);
    assert.equal(gslcRow.querySelector('[data-testid="nisar-subset-plan-summary"]')?.textContent, "频段 A · 极化 HH");

    // Check legacy S-Band RSLC card hierarchy: normalized title "NISAR", S-Band · RSLC badge, icon-only scissor indicator without "NISAR S ·", and no repeated "字节区间裁剪 (HTTP Range Subset)" line
    const sbandRow = view.container.querySelector('[data-task-id="nisar-s-rslc-legacy"]') as HTMLElement;
    const sbandTitleEl = sbandRow.querySelector("span.text-sm.font-semibold");
    assert.equal(sbandTitleEl?.textContent, "NISAR");
    assert.equal(sbandRow.querySelector('[data-testid="nisar-attribute-badge"]')?.textContent, "S-Band · RSLC");
    const sbandScissors = sbandRow.querySelector('[data-testid="subset-scissors-badge"]') as HTMLElement;
    assert.ok(sbandScissors !== null);
    assert.equal(sbandScissors.textContent, "");
    assert.equal(sbandScissors.getAttribute("aria-label"), "字节区间裁剪");
    assert.ok(sbandScissors.className.includes("border-0") && sbandScissors.className.includes("bg-transparent"));
    assert.equal(sbandRow.querySelector('[data-testid="nisar-subset-plan-summary"]')?.textContent, "频段 A · 极化 HH");
    assert.equal(sbandRow.textContent?.includes("字节区间裁剪"), false);
    assert.equal(sbandRow.textContent?.includes("字节区间裁剪 (HTTP Range Subset)"), false);
    assert.equal(sbandRow.textContent?.includes("NISAR S ·"), false);
    assert.equal(sbandRow.textContent?.includes("雷达影像"), false);

    // Check L-Band GUNW subset without explicit envelope params omits line 2 cleanly
    const gunwRow = view.container.querySelector('[data-task-id="nisar-l-gunw-multi"]') as HTMLElement;
    assert.equal(gunwRow.querySelector('[data-testid="nisar-attribute-badge"]')?.textContent, "L-Band · GUNW");
    const gunwScissors = gunwRow.querySelector('[data-testid="subset-scissors-badge"]') as HTMLElement;
    assert.ok(gunwScissors !== null && gunwScissors.textContent === "");
    assert.equal(gunwRow.querySelector('[data-testid="nisar-subset-plan-summary"]'), null);

    // Check full-scene NISAR card has NO scissor badge and keeps clean L-Band · RSLC badge
    const fullRow = view.container.querySelector('[data-task-id="nisar-l-full"]') as HTMLElement;
    const fullTitleEl = fullRow.querySelector("span.text-sm.font-semibold");
    assert.equal(fullTitleEl?.textContent, "NISAR");
    assert.equal(fullRow.querySelector('[data-testid="nisar-attribute-badge"]')?.textContent, "L-Band · RSLC");
    assert.equal(fullRow.querySelector('[data-testid="subset-scissors-badge"]'), null);
    assert.equal(fullRow.textContent?.includes("雷达影像"), false);

    // Opening "i" detail view for S-Band RSLC subset MUST preserve internal category ("雷达影像"), full subset badge ("字节区间裁剪"), and parameters
    fireEvent.click(within(sbandRow).getByRole("button", { name: /详情|Details/i }));
    await waitFor(() => {
      assert.equal(view.getByTestId("detail-nisar-attribute-badge").textContent, "S-Band · RSLC");
      assert.equal(view.getByTestId("detail-subset-scissors-badge").textContent, "字节区间裁剪");
      assert.equal(view.getByTestId("detail-nisar-subset-summary").textContent, "频段 A · 极化 HH");
      assert.ok(view.getByText("雷达影像"));
    });
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Mixed-level NISAR tasks show combined levels across row and detail view, legacy nisar_sband + title-only subset preserves scissor badge, and S1A stays Sentinel-1", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => ({
        ok: true,
        page: {
          task_id: request.task_id,
          revision: request.expected_revision,
          page_index: 0,
          page_size: request.page_size,
          total_count: 2,
          source_total_bytes: null,
          network_bytes_received: null,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "completed",
              bytes_completed: 1_000_000,
              total_bytes: 1_000_000,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: null,
              failure: null,
              finished_at: null,
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "mixed-item-1",
                provider_id: "asf.nasa.earthdata",
                display_name: "NISAR_L1_PR_RSLC_038_038_A_166_2005_DHDH_A_20261213T211139.h5",
                acquisition_datetime: "2026-12-13T21:11:39Z",
                footprint_geojson: null,
                metadata: { band: "L", processing_level: "RSLC" },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
            {
              ordinal: 1,
              checked: true,
              status: "completed",
              bytes_completed: 1_200_000,
              total_bytes: 1_200_000,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: null,
              failure: null,
              finished_at: null,
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "mixed-item-2",
                provider_id: "asf.nasa.earthdata",
                display_name: "NISAR_L2_PR_GSLC_038_038_A_166_2005_DHDH_A_20261213T211139.h5",
                acquisition_datetime: "2026-12-13T21:11:39Z",
                footprint_geojson: null,
                metadata: { band: "L", processing_level: "GSLC" },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    },
  });

  try {
    const mixedNisar = makeParentSarTask({
      task_id: "nisar-mixed-levels",
      name: "NISAR",
      provider: "ASF",
      source_provider_id: "asf.nasa.earthdata",
      dataset: "NISAR",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: undefined,
    });
    const legacyTitleOnlySBand = makeParentSarTask({
      task_id: "nisar-sband-title-only-legacy",
      name: "NISAR S-Band RSLC · 字节区间裁剪",
      provider: "nisar_sband",
      source_provider_id: "nisar_sband",
      dataset: "nisar_sband",
      task_type: null,
      status: "completed",
      items_count: 0,
      completed_items_count: 0,
      scene_ids: undefined,
    });
    const s1Control = makeParentSarTask({
      task_id: "s1a-control",
      name: "S1A_IW_SLC__1SDV_20260101T000000",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_slc",
      status: "completed",
      items_count: 1,
      completed_items_count: 1,
    });

    const view = render(
      <I18nProvider>
        <DesktopDownloadDrawer open variant="page" tasks={[mixedNisar, legacyTitleOnlySBand, s1Control]} />
      </I18nProvider>,
    );

    const filterButtons = Array.from(view.container.querySelectorAll("button")).map((btn) =>
      (btn.textContent || "").replace(/\s+/g, " ").trim(),
    );
    assert.ok(filterButtons.some((txt) => txt === "NISAR2" || txt === "NISAR 2"), `Expected NISAR2 pill in ${JSON.stringify(filterButtons)}`);
    assert.ok(filterButtons.some((txt) => txt === "Sentinel-11" || txt === "Sentinel-1 1"), `Expected unified Sentinel-1 pill in ${JSON.stringify(filterButtons)}`);

    await waitFor(() => {
      const mixedRow = view.container.querySelector('[data-task-id="nisar-mixed-levels"]');
      assert.equal(mixedRow?.querySelector('[data-testid="nisar-attribute-badge"]')?.textContent, "L-Band · RSLC / GSLC");
    });

    const legacyRow = view.container.querySelector('[data-task-id="nisar-sband-title-only-legacy"]') as HTMLElement;
    assert.equal(legacyRow.querySelector("span.text-sm.font-semibold")?.textContent, "NISAR");
    assert.equal(legacyRow.querySelector('[data-testid="nisar-attribute-badge"]')?.textContent, "S-Band · RSLC");
    const legacyScissors = legacyRow.querySelector('[data-testid="subset-scissors-badge"]') as HTMLElement;
    assert.ok(legacyScissors !== null);
    assert.equal(legacyScissors.textContent, "");
    assert.equal(legacyScissors.getAttribute("aria-label"), "字节区间裁剪");
    assert.equal(legacyRow.textContent?.includes("字节区间裁剪"), false);

    const s1Row = view.container.querySelector('[data-task-id="s1a-control"]') as HTMLElement;
    assert.equal(s1Row.querySelector('[data-testid="nisar-attribute-badge"]'), null);

    // Inspect TaskDetailView for mixedNisar: must also show "L-Band · RSLC / GSLC"
    const detailBtn = within(
      view.container.querySelector('[data-task-id="nisar-mixed-levels"]') as HTMLElement,
    ).getByRole("button", { name: /详情|Details/i });
    fireEvent.click(detailBtn);
    await waitFor(() => {
      assert.equal(view.getByTestId("detail-nisar-attribute-badge").textContent, "L-Band · RSLC / GSLC");
    });
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Partial-page (>100 scenes) NISAR task never guesses single product level from page 0 across row and detail view", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  const page0Items = Array.from({ length: 100 }, (_, i) => ({
    ordinal: i,
    checked: true,
    status: "completed",
    bytes_completed: 1_000_000,
    total_bytes: 1_000_000,
    source_total_bytes: null,
    bytes_per_second: 0,
    attempt: 1,
    destination: null,
    failure: null,
    finished_at: null,
    retryable: false,
    local_reuse: null,
    orbit_recheck: null,
    item: {
      item_id: `large-item-${i}`,
      provider_id: "asf.nasa.earthdata",
      display_name: `NISAR_L1_PR_RSLC_038_038_A_${String(i).padStart(3, "0")}_2005_DHDH_A_20261213T211139.h5`,
      acquisition_datetime: "2026-12-13T21:11:39Z",
      footprint_geojson: null,
      metadata: { band: "L", processing_level: "RSLC" },
      payload: {},
      asset_access: null,
      execution_policy: null,
    },
  }));
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => ({
        ok: true,
        page: {
          task_id: request.task_id,
          revision: 1,
          page_index: 0,
          page_size: request.page_size,
          total_count: 120,
          source_total_bytes: null,
          network_bytes_received: null,
          items: page0Items,
        },
      }),
    },
  });

  try {
    const largeTask = makeParentSarTask({
      task_id: "nisar-large-120",
      name: "NISAR",
      provider: "ASF",
      source_provider_id: "asf.nasa.earthdata",
      dataset: "NISAR",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 120,
      completed_items_count: 120,
    });

    const view = render(
      <I18nProvider>
        <DesktopDownloadDrawer open variant="page" tasks={[largeTask]} />
      </I18nProvider>,
    );

    await waitFor(() => {
      const row = view.container.querySelector('[data-task-id="nisar-large-120"]') as HTMLElement;
      assert.equal(row.querySelector('[data-testid="nisar-attribute-badge"]')?.textContent, "L-Band");
    });
    const row = view.container.querySelector('[data-task-id="nisar-large-120"]') as HTMLElement;
    const largeScissors = row.querySelector('[data-testid="subset-scissors-badge"]') as HTMLElement;
    assert.ok(largeScissors !== null);
    assert.equal(largeScissors.textContent, "");
    assert.equal(largeScissors.getAttribute("aria-label"), "字节区间裁剪");
    assert.equal(row.textContent?.includes("字节区间裁剪"), false);

    const detailBtn = within(row).getByRole("button", { name: /详情|Details/i });
    fireEvent.click(detailBtn);
    await waitFor(() => {
      assert.equal(view.getByTestId("detail-nisar-attribute-badge").textContent, "L-Band");
      assert.equal(view.getByTestId("detail-subset-scissors-badge").textContent, "字节区间裁剪");
    });
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Single-scene SQLite-hydrated NISAR task preserves item.metadata (scissor badge and line-2 freq/pol) over stripped sceneItems", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => ({
        ok: true,
        page: {
          task_id: request.task_id,
          revision: request.expected_revision,
          page_index: 0,
          page_size: request.page_size,
          total_count: 1,
          source_total_bytes: null,
          network_bytes_received: null,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "completed",
              bytes_completed: 256_000,
              total_bytes: 256_000,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: null,
              failure: null,
              finished_at: null,
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "sqlite-single-item-1",
                provider_id: "open_geodata.bhoonidhi_sband_products",
                display_name: "NISAR_S1_PR_RSLC_038_038_A_001.h5",
                acquisition_datetime: "2026-12-13T21:11:39Z",
                footprint_geojson: null,
                // No nisar_subset_prepared_intent_v2_envelope; relies solely on item.metadata!
                metadata: {
                  band: "S",
                  processing_level: "RSLC",
                  subset_execution_mode: "http_range",
                  subset_frequencies: ["frequencyA"],
                  subset_datasets: ["HH"],
                },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    },
  });

  try {
    const legacySingleSubset = makeParentSarTask({
      task_id: "nisar-sqlite-single-subset",
      name: "NISAR",
      provider: "ISRO Bhoonidhi",
      source_provider_id: "open_geodata.bhoonidhi_sband_products",
      dataset: "NISAR",
      task_type: null,
      status: "completed",
      items_count: 1,
      completed_items_count: 1,
      scene_items: undefined,
      scene_ids: undefined,
    });

    const view = render(
      <I18nProvider>
        <DesktopDownloadDrawer open variant="page" tasks={[legacySingleSubset]} />
      </I18nProvider>,
    );

    await waitFor(() => {
      const row = view.container.querySelector('[data-task-id="nisar-sqlite-single-subset"]') as HTMLElement;
      const singleScissors = row.querySelector('[data-testid="subset-scissors-badge"]') as HTMLElement;
      assert.ok(singleScissors !== null);
      assert.equal(singleScissors.textContent, "");
      assert.equal(singleScissors.getAttribute("aria-label"), "字节区间裁剪");
    });

    const row = view.container.querySelector('[data-task-id="nisar-sqlite-single-subset"]') as HTMLElement;
    assert.equal(row.querySelector('[data-testid="nisar-attribute-badge"]')?.textContent, "S-Band · RSLC");
    assert.equal(row.textContent?.includes("字节区间裁剪"), false);
    assert.ok(
      row.textContent?.includes("频段 A · 极化 HH"),
      `Expected line-2 subset parameters in row text: ${row.textContent}`,
    );
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Card faces across Optical, DEM, GACOS, and Sentinel-1 omit internal category badges while the i detail panel preserves them", async () => {
  const s1SlcTask = makeParentSarTask({
    task_id: "card-s1-slc",
    name: "Sentinel-1 SLC",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    dataset: "SAR.SENTINEL-1.SLC",
    task_type: "sentinel1_slc",
    status: "completed",
    items_count: 1,
    completed_items_count: 1,
  });
  const opticalTask = makeParentSarTask({
    task_id: "card-optical-s2",
    name: "Sentinel-2 L2A",
    provider: "Microsoft Planetary Computer",
    source_provider_id: "optical.sentinel-2.l2a",
    dataset: "optical.sentinel-2.l2a",
    task_type: "sentinel2_band_subset",
    status: "completed",
    items_count: 1,
    completed_items_count: 1,
  });
  const demTask: ApplicationTask = {
    task_id: "card-dem-cop30",
    revision: 1,
    category: "dem_convert",
    task_type: "dem_convert",
    name: "Copernicus DEM 30m (GLO-30)",
    provider: "Copernicus AWS",
    source_provider_id: "dem.cop30.v1",
    dataset: "COP30",
    status: "completed",
    done_bytes: 1024,
    total_bytes: 1024,
    items_count: 1,
    completed_items_count: 1,
  };
  const gacosTask = makeGacosTask({ task_id: "card-gacos-1" });

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open
        variant="page"
        tasks={[s1SlcTask, opticalTask, demTask, gacosTask]}
      />
    </I18nProvider>,
  );

  assert.equal(view.container.querySelectorAll('[data-testid="task-domain-badge"]').length, 0);
  for (const forbidden of ["雷达影像", "光学影像", "辅助数据", "大气校正数据"]) {
    assert.equal(
      view.container.textContent?.includes(forbidden),
      false,
      `Card face must not render internal category label '${forbidden}'`,
    );
  }
  const s1Row = view.container.querySelector('[data-task-id="card-s1-slc"]') as HTMLElement;
  assert.ok(s1Row.textContent?.includes("Sentinel-1"));
  assert.ok(s1Row.textContent?.includes("SLC"));
  assert.equal(s1Row.textContent?.includes("Sentinel-1 SLC"), false);
  assert.equal(s1Row.querySelector('[data-testid="subset-scissors-badge"]'), null);

  // Opening "i" on Optical task displays "光学影像"
  const opticalRow = view.container.querySelector('[data-task-id="card-optical-s2"]') as HTMLElement;
  fireEvent.click(within(opticalRow).getByRole("button", { name: /详情|Details/i }));
  await waitFor(() => {
    assert.ok(view.getByText("光学影像"));
  });
});

test("Multi-scene & single-scene tasks across NISAR full-scene, Sentinel-1, Optical (no cloud cover), and DEM auto-load page 0 for Line 1.5 without redundant IPC calls on progress ticks", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  const taskPageCalls: Record<string, number> = {};

  const makePageItem = (
    ordinal: number,
    itemId: string,
    providerId: string,
    displayName: string,
    metadata: Record<string, unknown>,
  ) => ({
    ordinal,
    checked: true,
    status: "completed" as const,
    bytes_completed: 1_000_000,
    total_bytes: 1_000_000,
    source_total_bytes: null,
    bytes_per_second: 0,
    attempt: 1,
    destination: null,
    failure: null,
    finished_at: null,
    retryable: false,
    local_reuse: null,
    orbit_recheck: null,
    item: {
      item_id: itemId,
      provider_id: providerId,
      display_name: displayName,
      acquisition_datetime: "2026-12-01T00:00:00Z",
      footprint_geojson: null,
      metadata,
      payload: {},
      asset_access: null,
      execution_policy: null,
    },
  });

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => {
        taskPageCalls[request.task_id] = (taskPageCalls[request.task_id] ?? 0) + 1;
        if (request.task_id === "auto-nisar-full-2") {
          return {
            ok: true,
            page: {
              task_id: request.task_id,
              revision: 1,
              page_index: 0,
              page_size: request.page_size,
              total_count: 2,
              source_total_bytes: null,
              network_bytes_received: null,
              items: [
                makePageItem(
                  0,
                  "nf-1",
                  "asf.catalog",
                  "NISAR_L1_PR_RSLC_034_112_A_018_2005_DHDH_A_20261201T000000.h5",
                  { band: "L", processing_level: "RSLC", flight_direction: "ASCENDING", relative_orbit: 112 },
                ),
                makePageItem(
                  1,
                  "nf-2",
                  "asf.catalog",
                  "NISAR_L1_PR_RSLC_034_112_A_019_2005_DHDH_A_20261201T000030.h5",
                  { band: "L", processing_level: "RSLC", flight_direction: "ASCENDING", relative_orbit: 112 },
                ),
              ],
            },
          };
        }
        if (request.task_id === "auto-s1-multi-2") {
          return {
            ok: true,
            page: {
              task_id: request.task_id,
              revision: 1,
              page_index: 0,
              page_size: request.page_size,
              total_count: 2,
              source_total_bytes: null,
              network_bytes_received: null,
              items: [
                makePageItem(0, "s1-1", "asf.catalog", "S1A_IW_SLC__1SDV_20261201T000000", {
                  flight_direction: "ASCENDING",
                  relative_orbit: 128,
                }),
                makePageItem(1, "s1-2", "asf.catalog", "S1B_IW_SLC__1SDV_20261207T000000", {
                  flight_direction: "ASCENDING",
                  relative_orbit: 128,
                }),
              ],
            },
          };
        }
        if (request.task_id === "auto-landsat-multi-2") {
          return {
            ok: true,
            page: {
              task_id: request.task_id,
              revision: 1,
              page_index: 0,
              page_size: request.page_size,
              total_count: 2,
              source_total_bytes: null,
              network_bytes_received: null,
              items: [
                makePageItem(0, "ls-1", "usgs.eros.m2m", "LC08_L2SP_123039_20261101_20261108_02_T1", {
                  spacecraft: "landsat_8",
                  cloud_cover: 15.2,
                  "eo:cloud_cover": 15.2,
                }),
                makePageItem(1, "ls-2", "usgs.eros.m2m", "LC09_L2SP_123039_20261109_20261116_02_T1", {
                  spacecraft: "landsat_9",
                  cloud_cover: 3.8,
                  "eo:cloud_cover": 3.8,
                }),
              ],
            },
          };
        }
        if (request.task_id === "auto-dem-cop30") {
          return {
            ok: true,
            page: {
              task_id: request.task_id,
              revision: 1,
              page_index: 0,
              page_size: request.page_size,
              total_count: 1,
              source_total_bytes: null,
              network_bytes_received: null,
              items: [
                makePageItem(0, "dem-1", "compat.dem", "COP30", {
                  convert_to_wgs84_ellipsoid: true,
                  export_sarscape: false,
                  dem_deliverables: [
                    { role: "raw_dem", path: "/tmp/cop30.tif", size_bytes: 1024 },
                    { role: "ellipsoid_dem", path: "/tmp/cop30_ell.tif", size_bytes: 1024 },
                  ],
                }),
              ],
            },
          };
        }
        return { ok: false, error: "not mocked", code: "NOT_FOUND" };
      },
    },
  });

  try {
    const nisarFullTask = makeParentSarTask({
      task_id: "auto-nisar-full-2",
      revision: 1,
      name: "NISAR",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "NISAR",
      task_type: "nisar_complete",
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      done_bytes: 100_000,
      total_bytes: 2_000_000,
      scene_ids: undefined,
      scene_items: undefined,
    });
    const s1MultiTask = makeParentSarTask({
      task_id: "auto-s1-multi-2",
      revision: 1,
      name: "Sentinel-1 SLC",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_slc",
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: undefined,
      scene_items: undefined,
    });
    const landsatMultiTask = makeParentSarTask({
      task_id: "auto-landsat-multi-2",
      revision: 1,
      name: "Landsat C2 L2",
      provider: "USGS M2M",
      source_provider_id: "optical.landsat.c2.l2",
      dataset: "optical.landsat.c2.l2",
      task_type: null,
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: undefined,
      scene_items: undefined,
    });
    const demTask: ApplicationTask = {
      task_id: "auto-dem-cop30",
      revision: 1,
      category: "dem_convert",
      task_type: "dem_convert",
      name: "Copernicus DEM 30m (GLO-30)",
      provider: "Copernicus AWS",
      source_provider_id: "dem.cop30.v1",
      dataset: "COP30",
      status: "completed",
      done_bytes: 2048,
      total_bytes: 2048,
      items_count: 1,
      completed_items_count: 1,
    };

    const view = render(
      <I18nProvider>
        <DesktopDownloadDrawer
          open
          variant="page"
          tasks={[nisarFullTask, s1MultiTask, landsatMultiTask, demTask]}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      const nisarRow = view.container.querySelector('[data-task-id="auto-nisar-full-2"]');
      const s1Row = view.container.querySelector('[data-task-id="auto-s1-multi-2"]');
      const lsRow = view.container.querySelector('[data-task-id="auto-landsat-multi-2"]');
      const demRow = view.container.querySelector('[data-task-id="auto-dem-cop30"]');

      assert.equal(
        nisarRow?.querySelector('[data-testid="nisar-subset-plan-summary"]')?.textContent,
        "频段 A+B · 极化 HH+HV · 升轨 · Track 112",
      );
      assert.equal(
        s1Row?.querySelector('[data-testid="nisar-subset-plan-summary"]')?.textContent,
        "模式 IW · 极化 VV+VH · 升轨 · Track 128",
      );
      assert.equal(
        lsRow?.querySelector('[data-testid="nisar-subset-plan-summary"]')?.textContent,
        "平台 L8/L9 · 全波段",
      );
      assert.equal(
        demRow?.querySelector('[data-testid="nisar-subset-plan-summary"]')?.textContent,
        "30m · 椭球高 (WGS84) · GeoTIFF",
      );
    });

    // Strictly verify NO cloud cover leaked onto Optical card & NO internal category pills
    const lsRow = view.container.querySelector('[data-task-id="auto-landsat-multi-2"]') as HTMLElement;
    assert.equal(lsRow.textContent?.includes("云量"), false);
    assert.equal(lsRow.textContent?.toLowerCase().includes("cloud"), false);
    assert.equal(lsRow.textContent?.includes("15.2"), false);
    assert.equal(lsRow.textContent?.includes("3.8"), false);
    for (const forbidden of ["雷达影像", "光学影像", "辅助数据", "大气校正数据"]) {
      assert.equal(view.container.textContent?.includes(forbidden), false);
    }

    // Progress tick (done_bytes advances while revision/status unchanged) must NOT fire duplicate taskPage IPC calls
    const callsBeforeTick = taskPageCalls["auto-nisar-full-2"] ?? 0;
    assert.equal(callsBeforeTick, 1);
    view.rerender(
      <I18nProvider>
        <DesktopDownloadDrawer
          open
          variant="page"
          tasks={[
            { ...nisarFullTask, done_bytes: 500_000 },
            s1MultiTask,
            landsatMultiTask,
            demTask,
          ]}
        />
      </I18nProvider>,
    );
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(taskPageCalls["auto-nisar-full-2"], 1);
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Complete scene_ids without inline metadata still trigger page-0 auto-load, and collapsed revision mismatches are discarded", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  let resolveRev1: ((value: unknown) => void) | null = null;
  let calls = 0;

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => {
        calls += 1;
        if (request.task_id === "s1-complete-sceneids" && request.expected_revision === 1) {
          return new Promise((resolve) => {
            resolveRev1 = resolve;
          }) as ReturnType<typeof base.application.taskPage>;
        }
        return {
          ok: true,
          page: {
            task_id: request.task_id,
            revision: 2,
            page_index: 0,
            page_size: request.page_size,
            total_count: 2,
            source_total_bytes: null,
            network_bytes_received: null,
            items: [
              {
                ordinal: 0,
                checked: true,
                status: "completed",
                bytes_completed: 1024,
                total_bytes: 1024,
                source_total_bytes: null,
                bytes_per_second: 0,
                attempt: 1,
                destination: null,
                failure: null,
                finished_at: null,
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: "s1-item-1",
                  provider_id: "asf.catalog",
                  display_name: "S1A_IW_SLC__1SDV_20261201",
                  acquisition_datetime: "2026-12-01T00:00:00Z",
                  footprint_geojson: null,
                  metadata: { flight_direction: "ASCENDING", relative_orbit: 128 },
                  payload: {},
                  asset_access: null,
                  execution_policy: null,
                },
              },
              {
                ordinal: 1,
                checked: true,
                status: "completed",
                bytes_completed: 1024,
                total_bytes: 1024,
                source_total_bytes: null,
                bytes_per_second: 0,
                attempt: 1,
                destination: null,
                failure: null,
                finished_at: null,
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: "s1-item-2",
                  provider_id: "asf.catalog",
                  display_name: "S1B_IW_SLC__1SDV_20261207",
                  acquisition_datetime: "2026-12-07T00:00:00Z",
                  footprint_geojson: null,
                  metadata: { flight_direction: "ASCENDING", relative_orbit: 128 },
                  payload: {},
                  asset_access: null,
                  execution_policy: null,
                },
              },
            ],
          },
        };
      },
    },
  });

  try {
    const rev1Task = makeParentSarTask({
      task_id: "s1-complete-sceneids",
      revision: 1,
      name: "Sentinel-1 SLC",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_slc",
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      // Complete scene_ids covering all 2 items, but NO inline item metadata:
      scene_ids: ["S1A_IW_SLC__1SDV_20261201", "S1B_IW_SLC__1SDV_20261207"],
      scene_items: undefined,
    });

    const view = render(
      <I18nProvider>
        <DownloadTaskRow task={rev1Task} />
      </I18nProvider>,
    );

    // Even with complete scene_ids, collapsed row still fires page-0 load for item metadata
    await waitFor(() => {
      assert.equal(calls, 1);
    });
    assert.equal(
      view.getByTestId("nisar-subset-plan-summary").textContent,
      "模式 IW · 极化 VV+VH",
    );

    // Advance task to revision 2 before rev1 settles, then resolve stale rev1 with DESCENDING/Track 99
    view.rerender(
      <I18nProvider>
        <DownloadTaskRow task={{ ...rev1Task, revision: 2, status: "completed", completed_items_count: 2 }} />
      </I18nProvider>,
    );

    if (resolveRev1) {
      (resolveRev1 as (val: unknown) => void)({
        ok: true,
        page: {
          task_id: "s1-complete-sceneids",
          revision: 1,
          page_index: 0,
          page_size: 100,
          total_count: 2,
          source_total_bytes: null,
          network_bytes_received: null,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "completed",
              bytes_completed: 1024,
              total_bytes: 1024,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: null,
              failure: null,
              finished_at: null,
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "stale-item",
                provider_id: "asf.catalog",
                display_name: "S1A_IW_SLC__1SDV_20261201",
                acquisition_datetime: "2026-12-01T00:00:00Z",
                footprint_geojson: null,
                metadata: { flight_direction: "DESCENDING", relative_orbit: 99 },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      });
    }

    await waitFor(() => {
      assert.equal(
        view.getByTestId("nisar-subset-plan-summary").textContent,
        "模式 IW · 极化 VV+VH · 升轨 · Track 128",
      );
    });
    assert.equal(view.container.textContent?.includes("降轨"), false);
    assert.equal(view.container.textContent?.includes("Track 99"), false);
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Complete multi-scene NISAR RSLC scene_ids without inline metadata triggers page-0 load and enriches summary", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  let calls = 0;

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => {
        calls += 1;
        return {
          ok: true,
          page: {
            task_id: request.task_id,
            revision: request.expected_revision,
            page_index: 0,
            page_size: request.page_size,
            total_count: 2,
            source_total_bytes: null,
            network_bytes_received: null,
            items: [
              {
                ordinal: 0,
                checked: true,
                status: "active",
                bytes_completed: 1024,
                total_bytes: 2048,
                source_total_bytes: null,
                bytes_per_second: 0,
                attempt: 1,
                destination: null,
                failure: null,
                finished_at: null,
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: "nisar-rslc-item-1",
                  provider_id: "asf.catalog",
                  display_name:
                    "NISAR_L1_PR_RSLC_034_112_A_018_2005_DHDH_A_20261201T000000_20261201T000030_P05036_N_F_J_001.h5",
                  acquisition_datetime: "2026-12-01T00:00:00Z",
                  footprint_geojson: null,
                  metadata: {
                    band: "L",
                    processing_level: "RSLC",
                    frequencies: ["frequencyA", "frequencyB"],
                    polarizations: ["HH", "HV"],
                    flight_direction: "ASCENDING",
                    relative_orbit: 112,
                  },
                  payload: {},
                  asset_access: null,
                  execution_policy: null,
                },
              },
              {
                ordinal: 1,
                checked: true,
                status: "queued",
                bytes_completed: 0,
                total_bytes: 2048,
                source_total_bytes: null,
                bytes_per_second: 0,
                attempt: 0,
                destination: null,
                failure: null,
                finished_at: null,
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: "nisar-rslc-item-2",
                  provider_id: "asf.catalog",
                  display_name:
                    "NISAR_L1_PR_RSLC_035_112_A_018_2005_DHDH_A_20261213T000000_20261213T000030_P05036_N_F_J_001.h5",
                  acquisition_datetime: "2026-12-13T00:00:00Z",
                  footprint_geojson: null,
                  metadata: {
                    band: "L",
                    processing_level: "RSLC",
                    frequencies: ["frequencyA", "frequencyB"],
                    polarizations: ["HH", "HV"],
                    flight_direction: "ASCENDING",
                    relative_orbit: 112,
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
    },
  });

  try {
    const task = makeParentSarTask({
      task_id: "nisar-rslc-complete-sceneids",
      revision: 1,
      name: "NISAR L-Band · RSLC",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "NISAR_L_RSLC",
      task_type: "nisar_rslc",
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      scene_ids: [
        "NISAR_L1_PR_RSLC_034_DHDH_001.h5",
        "NISAR_L1_PR_RSLC_035_DHDH_002.h5",
      ],
      scene_items: undefined,
    });

    const view = render(
      <I18nProvider>
        <DownloadTaskRow task={task} />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(calls, 1);
      assert.equal(
        view.getByTestId("nisar-subset-plan-summary").textContent,
        "频段 A+B · 极化 HH+HV · 升轨 · Track 112",
      );
    });
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Returned page with strictly older result.page.revision is discarded while monotonic forward revision is accepted", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  let calls = 0;
  let returnedRevision = 1;

  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      taskPage: async (request) => {
        calls += 1;
        return {
          ok: true,
          page: {
            task_id: request.task_id,
            revision: returnedRevision,
            page_index: 0,
            page_size: request.page_size,
            total_count: 2,
            source_total_bytes: null,
            network_bytes_received: null,
            items: [
              {
                ordinal: 0,
                checked: true,
                status: "completed",
                bytes_completed: 2048,
                total_bytes: 2048,
                source_total_bytes: null,
                bytes_per_second: 0,
                attempt: 1,
                destination: null,
                failure: null,
                finished_at: null,
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: "mismatched-rev-item",
                  provider_id: "asf.catalog",
                  display_name: "S1A_IW_SLC__1SDV_20261201",
                  acquisition_datetime: "2026-12-01T00:00:00Z",
                  footprint_geojson: null,
                  metadata: {
                    flight_direction: "DESCENDING",
                    relative_orbit: 99,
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
    },
  });

  try {
    // 1. Strictly older page.revision (1 < 2) must be discarded silently.
    returnedRevision = 1;
    const staleTask = makeParentSarTask({
      task_id: "s1-stale-page-rev",
      revision: 2,
      name: "Sentinel-1 SLC",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_slc",
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      scene_ids: ["S1A_IW_SLC__1SDV_20261201", "S1B_IW_SLC__1SDV_20261207"],
      scene_items: undefined,
    });

    const staleView = render(
      <I18nProvider>
        <DownloadTaskRow task={staleTask} />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(calls, 1);
    });
    await new Promise((resolve) => setTimeout(resolve, 25));

    assert.equal(
      staleView.getByTestId("nisar-subset-plan-summary").textContent,
      "模式 IW · 极化 VV+VH",
    );
    assert.equal(staleView.container.textContent?.includes("降轨"), false);
    assert.equal(staleView.container.textContent?.includes("Track 99"), false);
    assert.equal(staleView.queryByTestId("scene-page-refresh-error"), null);
    staleView.unmount();

    // 2. Monotonic forward page.revision (99 >= 1) is accepted cleanly without error banner.
    returnedRevision = 99;
    const forwardTask = makeParentSarTask({
      task_id: "s1-forward-page-rev",
      revision: 1,
      name: "Sentinel-1 SLC",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "SENTINEL-1",
      task_type: "sentinel1_slc",
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      scene_ids: ["S1A_IW_SLC__1SDV_20261201", "S1B_IW_SLC__1SDV_20261207"],
      scene_items: undefined,
    });

    const forwardView = render(
      <I18nProvider>
        <DownloadTaskRow task={forwardTask} />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(calls, 2);
      assert.ok(forwardView.container.textContent?.includes("Track 99"));
    });
    assert.equal(forwardView.queryByTestId("scene-page-refresh-error"), null);
    forwardView.unmount();
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Item 89 helpers: resolveDeliveredFilePath, formatAcquisitionTimestamp, and 10-column manifest CSV", () => {
  assert.equal(
    resolveDeliveredFilePath(
      { destination: "/mnt/EXT_DRIVE", status: "failed" },
      "/mnt/EXT_DRIVE",
    ),
    null,
  );
  assert.equal(
    resolveDeliveredFilePath(
      { destination: "/mnt/EXT_DRIVE/", status: "completed" },
      "/mnt/EXT_DRIVE",
    ),
    null,
  );
  assert.equal(
    resolveDeliveredFilePath(
      { destination: "/mnt/EXT_DRIVE/NISAR_L2_SUBSET.h5.part", status: "failed" },
      "/mnt/EXT_DRIVE",
    ),
    null,
  );
  assert.equal(
    resolveDeliveredFilePath(
      { destination: "/mnt/EXT_DRIVE/NISAR_L2_SUBSET.h5", status: "failed" },
      "/mnt/EXT_DRIVE",
    ),
    null,
  );
  assert.equal(
    resolveDeliveredFilePath(
      { destination: "/mnt/EXT_DRIVE/NISAR_L2_SUBSET.h5", status: "completed" },
      "/mnt/EXT_DRIVE",
    ),
    "/mnt/EXT_DRIVE/NISAR_L2_SUBSET.h5",
  );
  assert.equal(
    resolveDeliveredFilePath(
      { destination: "/mnt/EXT_DRIVE/S1A_REUSED.zip", status: "skipped" },
      "/mnt/EXT_DRIVE",
    ),
    "/mnt/EXT_DRIVE/S1A_REUSED.zip",
  );

  assert.equal(
    formatAcquisitionTimestamp("2026-12-13T21:11:05.000000Z"),
    "2026-12-13 21:11:05 UTC",
  );
  assert.equal(
    formatAcquisitionTimestamp("2026-12-13T21:11:05Z"),
    "2026-12-13 21:11:05 UTC",
  );
  assert.equal(
    formatAcquisitionTimestamp("2026-12-13T21:11:05.120000Z"),
    "2026-12-13 21:11:05.12 UTC",
  );
  assert.equal(formatAcquisitionTimestamp(null), "");

  const csv = buildTaskManifestCsvContent(
    [
      {
        status: "failed",
        bytes_completed: 0,
        total_bytes: null,
        destination: "/mnt/EXT_DRIVE",
        started_at: "2026-12-18T01:00:00Z",
        finished_at: "2026-12-18T01:01:00Z",
        failure: { reason_zh: "连接超时" },
        item: {
          item_id: "scene-fail-1",
          display_name: "NISAR_L2_PR_GSLC_FAIL_SCENE.h5",
          acquisition_datetime: "2026-12-13T21:11:05.000000Z",
          metadata: {},
        },
      },
    ],
    "/mnt/EXT_DRIVE",
  );
  const lines = csv.split("\n");
  assert.equal(
    lines[0],
    "filename,scene_id,status,bytes_completed,total_bytes,acquisition_time,started_at,finished_at,file_path,error_message",
  );
  assert.ok(lines[1]?.includes('"NISAR_L2_PR_GSLC_FAIL_SCENE.h5"'));
  assert.ok(!lines[1]?.includes("EXT_DRIVE"), "must never emit directory basename or parent dir as file_path");
  assert.ok(lines[1]?.includes('"2026-12-13 21:11:05 UTC"'));
  assert.ok(lines[1]?.includes('"连接超时"'));
});

test("Item 89 UI: failed directory-only destination shows scene name, disables copy path, and Tauri CSV export writes to destination with confirmation + open folder", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  const clipboardWrites: string[] = [];
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        clipboardWrites.push(text);
      },
    },
  });

  const exportCalls: Array<{ task_id: string; csv_content: string; suggested_file_name?: string | null }> = [];
  let exportShouldFail = false;

  const pageItemsMixed = [
    {
      ordinal: 0,
      checked: true,
      status: "completed" as const,
      bytes_completed: 2_048_000,
      total_bytes: 2_048_000,
      source_total_bytes: null,
      bytes_per_second: 0,
      attempt: 1,
      destination: "/mnt/EXT_DRIVE/NISAR_L2_PR_GSLC_OK_SUBSET.h5",
      failure: null,
      started_at: "2026-12-18T01:00:00Z",
      finished_at: "2026-12-18T01:02:30Z",
      retryable: false,
      local_reuse: null,
      orbit_recheck: null,
      item: {
        item_id: "item-ok",
        provider_id: "nisar_hdf5_subset",
        display_name: "NISAR_L2_PR_GSLC_OK.h5",
        acquisition_datetime: "2026-12-13T21:11:05.000000Z",
        footprint_geojson: null,
        metadata: {},
        payload: {},
        asset_access: null,
        execution_policy: null,
      },
    },
    {
      ordinal: 1,
      checked: true,
      status: "failed" as const,
      bytes_completed: 0,
      total_bytes: null,
      source_total_bytes: null,
      bytes_per_second: 0,
      attempt: 1,
      destination: "/mnt/EXT_DRIVE",
      failure: {
        code: "DL001",
        reason_zh: "连接超时",
        retryable: true,
      },
      started_at: "2026-12-18T01:03:00Z",
      finished_at: "2026-12-18T01:03:45Z",
      retryable: true,
      local_reuse: null,
      orbit_recheck: null,
      item: {
        item_id: "item-fail",
        provider_id: "nisar_hdf5_subset",
        display_name: "NISAR_L2_PR_GSLC_FAIL_SCENE.h5",
        acquisition_datetime: "2026-12-14T10:20:30.000000Z",
        footprint_geojson: null,
        metadata: {},
        payload: {},
        asset_access: null,
        execution_policy: null,
      },
    },
  ];

  let activeTaskId = "task-all-failed";

  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      taskPage: async (request) => ({
        ok: true,
        page: {
          task_id: request.task_id,
          revision: request.expected_revision,
          page_index: 0,
          page_size: request.page_size,
          total_count: request.task_id === "task-all-failed" ? 1 : 2,
          source_total_bytes: null,
          network_bytes_received: null,
          items:
            request.task_id === "task-all-failed"
              ? [pageItemsMixed[1]!]
              : pageItemsMixed,
        },
      }),
      exportDownloadTaskManifestCsv: async (request) => {
        exportCalls.push(request);
        if (exportShouldFail) {
          return {
            ok: false,
            error: "任务请求参数无效",
            code: "V3_APPLICATION_INVALID_REQUEST",
            context: "manifest csv directory is not writable (PermissionDenied)",
          };
        }
        return {
          ok: true,
          output_path: `/mnt/EXT_DRIVE/${request.suggested_file_name}`,
          directory: "/mnt/EXT_DRIVE",
        };
      },
    },
  });

  try {
    // 1. All-failed task: never displays EXT_DRIVE as filename, hides single copy-path, disables copy path
    const allFailedTask = makeParentSarTask({
      task_id: activeTaskId,
      revision: 3,
      name: "NISAR Failed Task",
      provider: "ASF",
      source_provider_id: "asf.nasa.earthdata",
      dataset: "NISAR",
      status: "failed",
      output_dir: "/mnt/EXT_DRIVE",
      items_count: 1,
      completed_items_count: 0,
      failed_items_count: 1,
    });

    const failedView = render(
      <I18nProvider>
        <TaskDetailView task={allFailedTask} onBack={() => {}} onOpenFolder={() => {}} />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(failedView.queryByText("NISAR_L2_PR_GSLC_FAIL_SCENE.h5") !== null);
    });
    const imagerySection = failedView.getByTestId("detail-section-imagery");
    assert.equal(imagerySection.textContent?.includes("EXT_DRIVE"), false);
    assert.ok(failedView.queryByTestId("imagery-copy-path-btn-item-fail") === null);
    assert.ok(imagerySection.textContent?.includes("2026-12-14 10:20:30 UTC"));
    assert.equal(imagerySection.textContent?.includes(".000000Z"), false);
    assert.ok(failedView.queryByTestId("imagery-item-timestamps-item-fail") !== null);

    assert.equal(failedView.queryByTestId("imagery-copy-all-paths-btn"), null);
    assert.ok(failedView.queryByTestId("imagery-export-csv-btn") !== null);
    cleanup();

    // 2. Mixed task: single copy-path works for completed item only, the list button copies only delivered file path, CSV export writes via desktop bridge
    activeTaskId = "task-mixed-89";
    let openedFolderCount = 0;
    const mixedTask = makeParentSarTask({
      task_id: activeTaskId,
      revision: 5,
      name: "NISAR Mixed Task",
      provider: "ASF",
      source_provider_id: "asf.nasa.earthdata",
      dataset: "NISAR",
      status: "completed",
      output_dir: "/mnt/EXT_DRIVE",
      items_count: 2,
      completed_items_count: 1,
      failed_items_count: 1,
    });

    const mixedView = render(
      <I18nProvider>
        <TaskDetailView
          task={mixedTask}
          onBack={() => {}}
          onOpenFolder={() => {
            openedFolderCount += 1;
          }}
        />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(mixedView.queryByTestId("imagery-copy-path-btn-item-ok") !== null);
    });
    assert.ok(mixedView.queryByTestId("imagery-copy-path-btn-item-fail") === null);
    assert.ok(mixedView.queryByText("NISAR_L2_PR_GSLC_OK_SUBSET.h5") !== null);
    assert.ok(mixedView.queryByText("NISAR_L2_PR_GSLC_FAIL_SCENE.h5") !== null);
    assert.ok(mixedView.getByTestId("detail-section-imagery").textContent?.includes("2026-12-13 21:11:05 UTC"));

    assert.equal(mixedView.queryByTestId("imagery-copy-all-paths-btn"), null);
    assert.ok(mixedView.queryByTestId("imagery-export-csv-btn") !== null);
    assert.equal(mixedView.getByTestId("detail-section-imagery").textContent?.includes("复制文件名"), false);

    const rowCopyBtn = mixedView.getByTestId("imagery-copy-path-btn-item-ok");
    assert.equal((rowCopyBtn.textContent ?? "").trim(), "");
    assert.equal(rowCopyBtn.getAttribute("aria-label"), "复制文件路径");
    assert.equal(rowCopyBtn.getAttribute("title"), "复制文件路径");
    fireEvent.click(rowCopyBtn);
    await waitFor(() => {
      assert.equal(clipboardWrites.length, 1);
    });
    assert.equal(clipboardWrites[0], "/mnt/EXT_DRIVE/NISAR_L2_PR_GSLC_OK_SUBSET.h5");
    await waitFor(() => {
      assert.equal(rowCopyBtn.getAttribute("aria-label"), "已复制");
    });

    fireEvent.click(mixedView.getByTestId("imagery-export-csv-btn"));
    await waitFor(() => {
      assert.ok(mixedView.queryByTestId("imagery-csv-export-success") !== null);
    });
    assert.equal(exportCalls.length, 1);
    assert.equal(exportCalls[0]?.task_id, "task-mixed-89");
    assert.equal(exportCalls[0]?.suggested_file_name, "task-mixed-89-manifest.csv");
    const csvLines = exportCalls[0]!.csv_content.split("\n");
    assert.equal(
      csvLines[0],
      "filename,scene_id,status,bytes_completed,total_bytes,acquisition_time,started_at,finished_at,file_path,error_message",
    );
    assert.ok(csvLines[1]?.includes('"/mnt/EXT_DRIVE/NISAR_L2_PR_GSLC_OK_SUBSET.h5"'));
    assert.ok(csvLines[2]?.includes('"NISAR_L2_PR_GSLC_FAIL_SCENE.h5"'));
    assert.ok(csvLines[2]?.includes('""'), "failed item must have empty file_path");
    assert.ok(csvLines[2]?.includes('"连接超时"'));

    const banner = mixedView.getByTestId("imagery-csv-export-success");
    assert.ok(
      banner.textContent?.includes("清单已导出至 /mnt/EXT_DRIVE/task-mixed-89-manifest.csv"),
    );
    fireEvent.click(mixedView.getByTestId("imagery-csv-export-open-folder-btn"));
    assert.equal(openedFolderCount, 1);

    // 3. Error feedback when desktop CSV export fails
    exportShouldFail = true;
    fireEvent.click(mixedView.getByTestId("imagery-export-csv-btn"));
    await waitFor(() => {
      assert.ok(mixedView.queryByTestId("imagery-csv-export-error") !== null);
    });
    assert.ok(
      mixedView.getByTestId("imagery-csv-export-error").textContent?.includes("PermissionDenied"),
    );
  } finally {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: originalClipboard,
    });
    clearTestDesktopShellBridge();
  }
});

test("Item 89 multi-page: copy path and CSV export load all pages unfiltered and abort cleanly on page-1 failure", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  const clipboardWrites: string[] = [];
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        clipboardWrites.push(text);
      },
    },
  });

  const makeItem = (ordinal: number, completed: boolean, label: string) => ({
    ordinal,
    checked: true,
    status: (completed ? "completed" : "failed") as "completed" | "failed",
    bytes_completed: completed ? 1024 : 0,
    total_bytes: completed ? 1024 : null,
    source_total_bytes: null,
    bytes_per_second: 0,
    attempt: 1,
    destination: completed ? `/mnt/EXT_DRIVE/${label}` : "/mnt/EXT_DRIVE",
    failure: completed ? null : { code: "DL001", reason_zh: "连接超时", retryable: true },
    started_at: "2026-12-18T01:00:00Z",
    finished_at: "2026-12-18T01:01:00Z",
    retryable: !completed,
    local_reuse: null,
    orbit_recheck: null,
    item: {
      item_id: `item-${ordinal}`,
      provider_id: "nisar_hdf5_subset",
      display_name: label,
      acquisition_datetime: "2026-12-13T21:11:05.000000Z",
      footprint_geojson: null,
      metadata: {},
      payload: {},
      asset_access: null,
      execution_policy: null,
    },
  });

  const page0Items = Array.from({ length: 100 }, (_, i) =>
    makeItem(i, i === 99, i === 99 ? "NISAR_PAGE0_ITEM99.h5" : `NISAR_PAGE0_FAIL_${i}.h5`),
  );
  const page1Items = [
    makeItem(100, true, "NISAR_PAGE1_ITEM100.h5"),
    makeItem(101, false, "NISAR_PAGE1_FAIL_101.h5"),
  ];

  const fetchedPageIndices: number[] = [];
  const exportCalls: Array<{ task_id: string; csv_content: string; suggested_file_name?: string | null }> = [];
  let failPage1 = false;
  let slowPage1Gate: Promise<void> | null = null;
  let page1ResponseOverride:
    | { revision?: number; total_count?: number; items?: typeof page1Items }
    | null = null;

  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      taskPage: async (request) => {
        fetchedPageIndices.push(request.page_index);
        if (request.page_index === 1) {
          if (slowPage1Gate) {
            await slowPage1Gate;
          }
          if (failPage1) {
            return {
              ok: false,
              error: "分页读取失败",
              code: "V3_STORE_IO",
              context: "page 1 read failed",
            };
          }
          return {
            ok: true,
            page: {
              task_id: request.task_id,
              revision: page1ResponseOverride?.revision ?? request.expected_revision,
              page_index: 1,
              page_size: request.page_size,
              total_count: page1ResponseOverride?.total_count ?? 102,
              source_total_bytes: null,
              network_bytes_received: null,
              items: page1ResponseOverride?.items ?? page1Items,
            },
          };
        }
        return {
          ok: true,
          page: {
            task_id: request.task_id,
            revision: request.expected_revision,
            page_index: 0,
            page_size: request.page_size,
            total_count: 102,
            source_total_bytes: null,
            network_bytes_received: null,
            items: page0Items,
          },
        };
      },
      exportDownloadTaskManifestCsv: async (request) => {
        exportCalls.push(request);
        return {
          ok: true,
          output_path: `/mnt/EXT_DRIVE/${request.suggested_file_name}`,
          directory: "/mnt/EXT_DRIVE",
        };
      },
    },
  });

  try {
    const multiPageTask = makeParentSarTask({
      task_id: "task-multipage-1",
      revision: 9,
      name: "Multi-page Task",
      provider: "ASF",
      source_provider_id: "asf.nasa.earthdata",
      dataset: "NISAR",
      status: "completed",
      output_dir: "/mnt/EXT_DRIVE",
      items_count: 102,
      completed_items_count: 2,
      failed_items_count: 100,
    });

    const view = render(
      <I18nProvider>
        <TaskDetailView task={multiPageTask} onBack={() => {}} onOpenFolder={() => {}} />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(view.queryByTestId("imagery-export-csv-btn") !== null);
    });
    assert.equal(view.queryByTestId("imagery-copy-all-paths-btn"), null);
    assert.deepEqual(fetchedPageIndices, [0]);

    // Filter down to only failed items in the list UI — task-wide CSV Export must ignore UI filter & page truncation.
    const filterInput = view.getByTestId("imagery-list-search-input") as HTMLInputElement;
    fireEvent.change(filterInput, { target: { value: "NO_SUCH_FILTER_MATCH" } });

    const exportCsvBtn = view.getByTestId("imagery-export-csv-btn") as HTMLButtonElement;
    assert.equal(exportCsvBtn.disabled, false);

    // 1. CSV Export disables button while loading page 1, fetches page 1, and exports all 102 rows (header + 102 items)
    let gateResolve!: () => void;
    slowPage1Gate = new Promise<void>((resolve) => {
      gateResolve = resolve;
    });

    fireEvent.click(exportCsvBtn);
    await waitFor(() => {
      assert.equal(exportCsvBtn.disabled, true);
    });
    slowPage1Gate = null;
    gateResolve();

    await waitFor(() => {
      assert.ok(view.queryByTestId("imagery-csv-export-success") !== null);
    });
    assert.equal(exportCalls.length, 1);
    const exportedLines = exportCalls[0]!.csv_content.split("\n");
    assert.equal(exportedLines.length, 103); // 1 header + 102 rows
    assert.ok(exportCalls[0]!.csv_content.includes("/mnt/EXT_DRIVE/NISAR_PAGE0_ITEM99.h5"));
    assert.ok(exportCalls[0]!.csv_content.includes("/mnt/EXT_DRIVE/NISAR_PAGE1_ITEM100.h5"));
    assert.ok(exportCalls[0]!.csv_content.includes("NISAR_PAGE1_FAIL_101.h5"));

    // 3. Page 1 failure aborts cleanly without invoking exportDownloadTaskManifestCsv
    failPage1 = true;
    const callsBeforeError = exportCalls.length;
    fireEvent.click(exportCsvBtn);
    await waitFor(() => {
      assert.ok(view.queryByTestId("imagery-csv-export-error") !== null);
    });
    assert.equal(exportCalls.length, callsBeforeError);
    assert.ok(view.getByTestId("imagery-csv-export-error").textContent?.includes("page 1 read failed"));

    // 4. Fail-closed checks: mismatched revision, shifted total_count, or empty/truncated page 1
    failPage1 = false;
    for (const badOverride of [
      { revision: 999 },
      { total_count: 105 },
      { items: [] },
    ]) {
      page1ResponseOverride = badOverride;
      const prevExports = exportCalls.length;
      fireEvent.click(exportCsvBtn);
      await waitFor(() => {
        assert.ok(view.queryByTestId("imagery-csv-export-error") !== null);
      });
      assert.equal(exportCalls.length, prevExports);
    }
    page1ResponseOverride = null;

    // 5. Revision change mid-export & mid-copy resets busy flags cleanly and discards stale resolution
    let midExportResolve!: () => void;
    slowPage1Gate = new Promise<void>((resolve) => {
      midExportResolve = resolve;
    });
    const exportsBeforeBump = exportCalls.length;
    fireEvent.click(exportCsvBtn);
    await waitFor(() => {
      assert.equal(exportCsvBtn.disabled, true);
    });
    view.rerender(
      <I18nProvider>
        <TaskDetailView
          task={{ ...multiPageTask, revision: 10 }}
          onBack={() => {}}
          onOpenFolder={() => {}}
        />
      </I18nProvider>,
    );
    await waitFor(() => {
      const btn = view.getByTestId("imagery-export-csv-btn") as HTMLButtonElement;
      assert.equal(btn.disabled, false);
    });
    slowPage1Gate = null;
    midExportResolve();
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(exportCalls.length, exportsBeforeBump);
  } finally {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: originalClipboard,
    });
    clearTestDesktopShellBridge();
  }
});

test("Item 89 multi-page: 1000-page safety cap fails closed without copying or exporting partial data", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  const clipboardWrites: string[] = [];
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        clipboardWrites.push(text);
      },
    },
  });

  const exportCalls: Array<{ task_id: string }> = [];
  let maxPageRequested = 0;

  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      taskPage: async (request) => {
        maxPageRequested = Math.max(maxPageRequested, request.page_index);
        return {
          ok: true,
          page: {
            task_id: request.task_id,
            revision: request.expected_revision,
            page_index: request.page_index,
            page_size: request.page_size,
            total_count: 1001,
            source_total_bytes: null,
            network_bytes_received: null,
            items: [
              {
                ordinal: request.page_index,
                checked: true,
                status: "completed" as const,
                bytes_completed: 1024,
                total_bytes: 1024,
                source_total_bytes: null,
                bytes_per_second: 0,
                attempt: 1,
                destination: `/mnt/EXT_DRIVE/ITEM_${request.page_index}.h5`,
                failure: null,
                started_at: "2026-12-18T01:00:00Z",
                finished_at: "2026-12-18T01:01:00Z",
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
                item: {
                  item_id: `item-${request.page_index}`,
                  provider_id: "nisar_hdf5_subset",
                  display_name: `ITEM_${request.page_index}.h5`,
                  acquisition_datetime: "2026-12-13T21:11:05Z",
                  footprint_geojson: null,
                  metadata: {},
                  payload: {},
                  asset_access: null,
                  execution_policy: null,
                },
              },
            ],
          },
        };
      },
      exportDownloadTaskManifestCsv: async (request) => {
        exportCalls.push({ task_id: request.task_id });
        return {
          ok: true,
          output_path: `/mnt/EXT_DRIVE/${request.suggested_file_name}`,
          directory: "/mnt/EXT_DRIVE",
        };
      },
    },
  });

  try {
    const capTask = makeParentSarTask({
      task_id: "task-cap-1000",
      revision: 1,
      name: "Capped 1001-item Task",
      provider: "ASF",
      source_provider_id: "asf.nasa.earthdata",
      dataset: "NISAR",
      status: "completed",
      output_dir: "/mnt/EXT_DRIVE",
      items_count: 1001,
      completed_items_count: 1001,
      failed_items_count: 0,
    });

    const view = render(
      <I18nProvider>
        <TaskDetailView task={capTask} onBack={() => {}} onOpenFolder={() => {}} />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.ok(view.queryByTestId("imagery-export-csv-btn") !== null);
    });

    // Exporting hits the 1000-page guard with only 1000 of 1001 items collected -> fails closed cleanly
    fireEvent.click(view.getByTestId("imagery-export-csv-btn"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("imagery-csv-export-error") !== null);
    });
    assert.equal(maxPageRequested, 999);
    assert.equal(exportCalls.length, 0);

    assert.equal(view.queryByTestId("imagery-copy-all-paths-btn"), null);
    assert.equal(clipboardWrites.length, 0);
  } finally {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: originalClipboard,
    });
    clearTestDesktopShellBridge();
  }
});

test("TaskDetailView displays synthesis mode and constituent frame span for L2 mosaic and L1 RSLC concat tasks", async () => {
  const base = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...base,
    kind: "tauri",
    application: {
      ...base.application,
      taskPage: async (req) => ({
        ok: true as const,
        page: {
          task_id: req.task_id,
          revision: req.expected_revision ?? 1,
          page_index: 0,
          page_size: req.page_size,
          total_count: 1,
          source_total_bytes: null,
          network_bytes_received: null,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "completed" as const,
              bytes_completed: 2048,
              total_bytes: 2048,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination:
                req.task_id === "task-detail-rslc-concat"
                  ? "/tmp/NISAR_L1_PR_RSLC_037_112_A_F016-017_4005_DHDH_A_20261206T225743_P05036_N_P_J_001_CONCAT_SUBSET.h5"
                  : "/tmp/NISAR_L2_PR_GSLC_037_163_D_F073-074_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001_MOSAIC_SUBSET.h5",
              failure: null,
              started_at: "2026-12-18T01:00:00Z",
              finished_at: "2026-12-18T01:01:00Z",
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "stitch-item-1",
                provider_id: "nisar_hdf5_subset",
                display_name: "stitched.h5",
                acquisition_datetime: "2026-12-06T22:57:43Z",
                footprint_geojson: null,
                metadata:
                  req.task_id === "task-detail-rslc-concat"
                    ? { concat_adjacent_rslc_frames: true }
                    : { mosaic_adjacent_frames: true, eostage_mosaic_frames: ["073", "074"] },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    },
  });

  try {
    const l2Task = makeParentSarTask({
      task_id: "task-detail-l2-mosaic",
      revision: 1,
      name: "NISAR",
      dataset: "NISAR",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 1,
      completed_items_count: 1,
      scene_ids: [],
    });
    const l2View = render(
      <I18nProvider>
        <TaskDetailView task={l2Task} onBack={() => {}} onOpenFolder={() => {}} />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.equal(l2View.getByTestId("detail-stitch-badge").textContent, "L2 跨帧无缝镶嵌");
      const modeField = l2View.getByTestId("detail-stitch-mode-field").textContent ?? "";
      assert.ok(modeField.includes("L2 跨帧无缝镶嵌"));
      assert.ok(modeField.includes("F073-074"));
      assert.ok(modeField.includes("073, 074"));
    });
    l2View.unmount();

    const rslcTask = makeParentSarTask({
      task_id: "task-detail-rslc-concat",
      revision: 1,
      name: "NISAR",
      dataset: "NISAR",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 1,
      completed_items_count: 1,
      scene_ids: [],
    });
    const rslcView = render(
      <I18nProvider>
        <TaskDetailView task={rslcTask} onBack={() => {}} onOpenFolder={() => {}} />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.equal(rslcView.getByTestId("detail-stitch-badge").textContent, "L1 RSLC 沿轨无缝拼接");
      const modeField = rslcView.getByTestId("detail-stitch-mode-field").textContent ?? "";
      assert.ok(modeField.includes("L1 RSLC 沿轨无缝拼接"));
      assert.ok(modeField.includes("F016-017"));
    });
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Sentinel-1 Burst DownloadTaskRow displays clean Sentinel-1 title, SLC-BURST badge, paired canonical row, and pauses both companion items", async () => {
  const canonicalId = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_ABCD-BURST";
  const invokedActions: Array<{ itemId: string; action: string }> = [];
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { expected_revision: number }) => ({
        ok: true,
        page: {
          task_id: "s1-burst-pair-1",
          revision: req.expected_revision,
          page_index: 0,
          page_size: 100,
          total_count: 2,
          source_total_bytes: null,
          network_bytes_received: 5_900_000,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "active" as const,
              bytes_completed: 5_900_000,
              total_bytes: 121_300_000,
              source_total_bytes: null,
              bytes_per_second: 1_500_000,
              attempt: 1,
              destination: `/downloads/${canonicalId}/3.tiff`,
              failure: null,
              finished_at: null,
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "burst-tiff-id",
                provider_id: "asf.catalog",
                display_name: "3.tiff",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: {
                  dataset: "SLC-BURST",
                  product_family: "BURST",
                  product_id: canonicalId,
                  asset_basename: "3.tiff",
                  burst_asset_policy: "all",
                },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
            {
              ordinal: 1,
              checked: true,
              status: "queued" as const,
              bytes_completed: 0,
              total_bytes: null,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: `/downloads/${canonicalId}/3.xml`,
              failure: null,
              finished_at: null,
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "burst-xml-id",
                provider_id: "asf.catalog",
                display_name: "3.xml",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: {
                  dataset: "SLC-BURST",
                  product_family: "BURST",
                  product_id: canonicalId,
                  asset_basename: "3.xml",
                  burst_asset_policy: "all",
                },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    } as never,
  });

  try {
    const burstTask = makeParentSarTask({
      task_id: "s1-burst-pair-1",
      name: "Sentinel-1 (2个产品)",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "SLC-BURST",
      status: "running",
      items_count: 2,
      completed_items_count: 0,
      done_bytes: 5_900_000,
      total_bytes: 121_300_000,
    });

    const view = render(
      <I18nProvider>
        <DownloadTaskRow
          task={burstTask}
          onItemAction={async (_task, item, action) => {
            if (item.item_id) invokedActions.push({ itemId: item.item_id, action });
          }}
        />
      </I18nProvider>,
    );

    assert.ok(view.getByText("Sentinel-1") !== null);
    assert.equal(view.queryByText(/2个产品/), null);
    assert.ok(view.getByText("SLC-BURST") !== null);

    fireEvent.click(view.getByRole("button", { name: /展开分景|展开/ }));
    await waitFor(() => {
      assert.ok(view.getByTestId("burst-pair-badge") !== null);
    });
    assert.equal(view.getByTestId("burst-pair-badge").textContent, ".tiff + .xml");
    assert.equal(view.container.querySelectorAll('[role="listitem"]').length, 1);
    assert.equal(view.queryByText("3.tiff"), null);
    assert.equal(view.queryByText("3.xml"), null);
    assert.ok((view.getByTestId("task-summary-line").textContent || "").includes("0/1 景"));

    fireEvent.click(view.getByRole("button", { name: `暂停 ${canonicalId}` }));
    await waitFor(() => {
      assert.equal(invokedActions.length, 2);
    });
    assert.deepEqual(invokedActions, [
      { itemId: "burst-tiff-id", action: "pause" },
      { itemId: "burst-xml-id", action: "pause" },
    ]);
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Sentinel-1 Burst grouped row Retry targets ONLY failed companion member, and TaskDetailView shows canonical ID while copying full disk path", async () => {
  const canonicalId = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_MIXED-BURST";
  const tiffPath = `/downloads/${canonicalId}/3.tiff`;
  const xmlPath = `/downloads/${canonicalId}/3.xml`;
  const invokedActions: Array<{ itemId: string; action: string }> = [];
  const clipboardWrites: string[] = [];
  const originalClipboard = navigator.clipboard;
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        clipboardWrites.push(text);
      },
    },
  });

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { expected_revision: number }) => ({
        ok: true,
        page: {
          task_id: "s1-burst-mixed-1",
          revision: req.expected_revision,
          page_index: 0,
          page_size: 100,
          total_count: 2,
          source_total_bytes: null,
          network_bytes_received: 121_300_000,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "completed" as const,
              bytes_completed: 121_300_000,
              total_bytes: 121_300_000,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: tiffPath,
              failure: null,
              finished_at: "2026-12-18T10:00:00Z",
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "burst-mixed-tiff",
                provider_id: "asf.catalog",
                display_name: "3.tiff",
                acquisition_datetime: null,
                footprint_geojson: null,
                // Deliberately empty metadata to simulate legacy persisted Store row
                metadata: {},
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
            {
              ordinal: 1,
              checked: true,
              status: "failed" as const,
              bytes_completed: 0,
              total_bytes: null,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: xmlPath,
              failure: {
                code: "DL_TIMEOUT",
                reason_zh: "连接超时",
                retryable: true,
              },
              finished_at: null,
              retryable: true,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "burst-mixed-xml",
                provider_id: "asf.catalog",
                display_name: "3.xml",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: {},
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    } as never,
  });

  try {
    const burstTask = makeParentSarTask({
      task_id: "s1-burst-mixed-1",
      name: "Sentinel-1 (2个产品)",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "SLC-BURST",
      status: "failed",
      items_count: 2,
      completed_items_count: 1,
      failed_items_count: 1,
      done_bytes: 121_300_000,
      total_bytes: 121_300_000,
    });

    const rowView = render(
      <I18nProvider>
        <DownloadTaskRow
          task={burstTask}
          onItemAction={async (_task, item, action) => {
            if (item.item_id) invokedActions.push({ itemId: item.item_id, action });
          }}
        />
      </I18nProvider>,
    );

    fireEvent.click(rowView.getByRole("button", { name: /展开分景|展开/ }));
    await waitFor(() => {
      assert.ok(rowView.getByTestId("burst-pair-badge") !== null);
    });
    fireEvent.click(rowView.getByRole("button", { name: `重试 ${canonicalId}` }));
    await waitFor(() => {
      assert.equal(invokedActions.length, 1);
    });
    assert.deepEqual(invokedActions, [{ itemId: "burst-mixed-xml", action: "retry" }]);
    rowView.unmount();

    const detailView = render(
      <I18nProvider>
        <TaskDetailView task={burstTask} onBack={() => {}} onOpenFolder={() => {}} />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(detailView.getByTestId("burst-detail-basename-burst-mixed-tiff") !== null);
    });
    assert.equal(detailView.getAllByText(canonicalId).length, 2);
    assert.equal(detailView.getByTestId("burst-detail-basename-burst-mixed-tiff").textContent, "3.tiff");
    assert.equal(detailView.getByTestId("burst-detail-basename-burst-mixed-xml").textContent, "3.xml");

    fireEvent.click(detailView.getByTestId("imagery-copy-path-btn-burst-mixed-tiff"));
    await waitFor(() => {
      assert.deepEqual(clipboardWrites, [tiffPath]);
    });
  } finally {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: originalClipboard,
    });
    clearTestDesktopShellBridge();
  }
});

test("Sentinel-1 Burst pair with completed .tiff and cancelled .xml never reports completed and exposes Retry for .xml only", async () => {
  const canonicalId = "S1A_IW_SLC__1SDV_20261201T120000_IW3_VV_CANC-BURST";
  const invokedActions: Array<{ itemId: string; action: string }> = [];
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: { expected_revision: number }) => ({
        ok: true,
        page: {
          task_id: "s1-burst-cancel-pair-1",
          revision: req.expected_revision,
          page_index: 0,
          page_size: 100,
          total_count: 2,
          source_total_bytes: null,
          network_bytes_received: 121_300_000,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "completed" as const,
              bytes_completed: 121_300_000,
              total_bytes: 121_300_000,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: `/downloads/${canonicalId}/3.tiff`,
              failure: null,
              finished_at: "2026-12-18T10:00:00Z",
              retryable: false,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "burst-cancel-tiff",
                provider_id: "asf.catalog",
                display_name: "3.tiff",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: {
                  dataset: "SLC-BURST",
                  product_family: "BURST",
                  product_id: canonicalId,
                  asset_basename: "3.tiff",
                  burst_asset_policy: "all",
                },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
            {
              ordinal: 1,
              checked: true,
              status: "cancelled" as const,
              bytes_completed: 0,
              total_bytes: null,
              source_total_bytes: null,
              bytes_per_second: 0,
              attempt: 1,
              destination: `/downloads/${canonicalId}/3.xml`,
              failure: null,
              finished_at: null,
              retryable: true,
              local_reuse: null,
              orbit_recheck: null,
              item: {
                item_id: "burst-cancel-xml",
                provider_id: "asf.catalog",
                display_name: "3.xml",
                acquisition_datetime: null,
                footprint_geojson: null,
                metadata: {
                  dataset: "SLC-BURST",
                  product_family: "BURST",
                  product_id: canonicalId,
                  asset_basename: "3.xml",
                  burst_asset_policy: "all",
                },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    } as never,
  });

  try {
    const burstTask = makeParentSarTask({
      task_id: "s1-burst-cancel-pair-1",
      name: "Sentinel-1 (2个产品)",
      provider: "ASF",
      source_provider_id: "asf.catalog",
      dataset: "SLC-BURST",
      status: "cancelled",
      items_count: 2,
      completed_items_count: 1,
      failed_items_count: 0,
      done_bytes: 121_300_000,
      total_bytes: 121_300_000,
    });

    const view = render(
      <I18nProvider>
        <DownloadTaskRow
          task={burstTask}
          onItemAction={async (_task, item, action) => {
            if (item.item_id) invokedActions.push({ itemId: item.item_id, action });
          }}
        />
      </I18nProvider>,
    );

    fireEvent.click(view.getByRole("button", { name: /展开分景|展开/ }));
    await waitFor(() => {
      assert.ok(view.getByTestId("burst-pair-badge") !== null);
    });
    const listItem = view.container.querySelector('[role="listitem"]') as HTMLElement;
    assert.ok(listItem);
    assert.equal((listItem.textContent || "").includes("已完成"), false);
    assert.ok((listItem.textContent || "").includes("已取消"));

    fireEvent.click(view.getByRole("button", { name: `重试 ${canonicalId}` }));
    await waitFor(() => {
      assert.equal(invokedActions.length, 1);
    });
    assert.deepEqual(invokedActions, [{ itemId: "burst-cancel-xml", action: "retry" }]);
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Item 108: Task Detail surfaces fallback_separate honestly with static localized reason, hides stitch icon on card & detail, and reacts live to nisar:subset-mosaic-done", async () => {
  const f13 =
    "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001_SUBSET.h5";
  const f14 =
    "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001_SUBSET.h5";
  const fallbackTask = makeParentSarTask({
    task_id: "nisar-rslc-fallback-1",
    name: "NISAR L-Band RSLC 子集",
    provider: "ASF",
    source_provider_id: "nisar_hdf5_subset",
    dataset: "NISAR_L1_RSLC",
    task_type: "nisar_subset",
    status: "completed",
    items_count: 2,
    completed_items_count: 2,
    scene_ids: [f13, f14],
    frozen_search_params: {
      concat_adjacent_rslc_frames: true,
      multiframe_status: "fallback_separate",
      multiframe_diagnostic:
        "NISAR_RSLC_CONCAT_IO: H5Dread failed on /data/my user/data/out.h5 Bearer eyJsecret",
    },
  });

  // 1. Card surface: strictly minimalist — NO stitch icon and NO fallback pill on the card row.
  const rowView = render(
    <I18nProvider>
      <DownloadTaskRow task={fallbackTask} />
    </I18nProvider>,
  );
  assert.ok(rowView.queryByTestId("stitch-badge") === null);
  assert.ok(rowView.queryByTestId("detail-stitch-fallback-note") === null);
  assert.equal((rowView.container.textContent ?? "").includes("已自动回退为分景输出"), false);
  rowView.unmount();

  // 2. Task Detail (i): shows restrained fallback status note with localized static reason, NO raw text leaked.
  const detailView = render(
    <I18nProvider>
      <TaskDetailView task={fallbackTask} onBack={() => {}} />
    </I18nProvider>,
  );
  const note = detailView.getByTestId("detail-stitch-fallback-note");
  assert.ok(note !== null);
  assert.match(note.textContent ?? "", /已自动回退为分景输出/);
  assert.match(note.textContent ?? "", /HDF5|读写/);
  assert.equal((note.textContent ?? "").includes("my user"), false);
  assert.equal((note.textContent ?? "").includes("eyJsecret"), false);
  assert.ok(detailView.queryByTestId("detail-stitch-badge") === null);
  assert.ok(detailView.queryByTestId("detail-stitch-mode-field") === null);
  detailView.unmount();

  // 3. Live nisar:subset-mosaic-done event updates both DownloadTaskRow & TaskDetailView immediately.
  const liveTask = makeParentSarTask({
    task_id: "nisar-rslc-live-fallback-2",
    name: "NISAR L-Band RSLC 子集",
    provider: "ASF",
    source_provider_id: "nisar_hdf5_subset",
    dataset: "NISAR_L1_RSLC",
    task_type: "nisar_subset",
    status: "completed",
    items_count: 2,
    completed_items_count: 2,
    scene_ids: [f13, f14],
    frozen_search_params: {
      concat_adjacent_rslc_frames: true,
    },
  });
  const liveRow = render(
    <I18nProvider>
      <DownloadTaskRow task={liveTask} />
    </I18nProvider>,
  );
  const liveDetail = render(
    <I18nProvider>
      <TaskDetailView task={liveTask} onBack={() => {}} />
    </I18nProvider>,
  );
  // Completed task without canonical _CONCAT/_MOSAIC output MUST NOT falsely show stitch-badge
  // while the persisted task_events lookup is still pending or after a failed lookup.
  assert.ok(liveRow.queryByTestId("stitch-badge") === null);
  assert.ok(liveDetail.queryByTestId("detail-stitch-fallback-note") === null);

  emitLocalDesktopHostEvent("nisar:subset-mosaic-done", {
    ok: false,
    mode: "rslc_along_track_concat",
    fallback_separate: true,
    group_id: "g1",
    code: "NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE",
    task_id: "nisar-rslc-live-fallback-2",
    error: "Bearer leaked-token /data/private user/file.h5",
  });

  await waitFor(() => {
    assert.ok(liveRow.queryByTestId("stitch-badge") === null);
    assert.ok(liveDetail.queryByTestId("detail-stitch-fallback-note") !== null);
  });
  const liveNote = liveDetail.getByTestId("detail-stitch-fallback-note");
  assert.match(liveNote.textContent ?? "", /相干性/);
  assert.equal((liveNote.textContent ?? "").includes("leaked-token"), false);
  assert.equal((liveNote.textContent ?? "").includes("private user"), false);

  // Retry succeeding for g1 clears the stale fallback and reveals stitch-badge.
  emitLocalDesktopHostEvent("nisar:subset-mosaic-done", {
    ok: true,
    mode: "rslc_along_track_concat",
    fallback_separate: false,
    group_id: "g1",
    task_id: "nisar-rslc-live-fallback-2",
  });

  await waitFor(() => {
    assert.ok(liveRow.getByTestId("stitch-badge") !== null);
    assert.ok(liveDetail.queryByTestId("detail-stitch-fallback-note") === null);
  });

  // Mixed groups: g2 falls back while g1 stays succeeded -> BOTH stitch badge and fallback note show.
  emitLocalDesktopHostEvent("nisar:subset-mosaic-done", {
    ok: false,
    mode: "rslc_along_track_concat",
    fallback_separate: true,
    group_id: "g2",
    code: "NISAR_RSLC_CONCAT_INCOMPLETE_GROUP",
    task_id: "nisar-rslc-live-fallback-2",
  });

  await waitFor(() => {
    assert.ok(liveRow.getByTestId("stitch-badge") !== null);
    assert.ok(liveDetail.queryByTestId("detail-stitch-fallback-note") !== null);
    assert.ok(liveDetail.queryByTestId("detail-stitch-badge") !== null);
  });
});

test("Round 4: DownloadTaskRow paginates past 20 newer events to detect fallback_separate on page 2", async () => {
  cleanup();
  const f13 = "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001";
  const f14 = "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001";
  const requestedCursors: Array<number | null> = [];
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskEventPage: async (req: {
        task_id: string;
        expected_revision: number;
        before_sequence: number | null;
        page_size: number;
      }) => {
        requestedCursors.push(req.before_sequence);
        if (req.before_sequence === null) {
          const page1Items = Array.from({ length: 20 }, (_, i) => ({
            sequence: 25 - i,
            occurred_at: "2026-12-19T00:00:00Z",
            level: "info",
            event_kind: "progress",
            item_label: null,
            code: null,
            message_zh: "正在传输数据",
          }));
          return {
            ok: true,
            page: {
              task_id: req.task_id,
              revision: req.expected_revision,
              page_size: req.page_size,
              has_more: true,
              next_before_sequence: 6,
              items: page1Items,
            },
          };
        }
        return {
          ok: true,
          page: {
            task_id: req.task_id,
            revision: req.expected_revision,
            page_size: req.page_size,
            has_more: false,
            next_before_sequence: null,
            items: [
              {
                sequence: 5,
                occurred_at: "2026-12-19T00:00:00Z",
                level: "warning",
                event_kind: "updated",
                item_label: "g1",
                code: "NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE",
                message_zh: "跨帧合成已自动回退为分景输出 (fallback_separate)",
              },
            ],
          },
        };
      },
    } as never,
  });

  try {
    const task = makeParentSarTask({
      task_id: "nisar-rslc-page2-fallback",
      revision: 25,
      name: "NISAR RSLC page 2 fallback",
      provider: "ASF",
      source_provider_id: "nisar_hdf5_subset",
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: [f13, f14],
      frozen_search_params: {
        concat_adjacent_rslc_frames: true,
      },
    });
    const row = render(
      <I18nProvider>
        <DownloadTaskRow task={task} />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.deepEqual(requestedCursors, [null, 6]);
    });
    assert.ok(row.queryByTestId("stitch-badge") === null);
  } finally {
    registerTestDesktopShellBridge(fixtureBridge);
  }
});

test("PR #104 P2: TaskDetailView paginates past 55 newer events to recover fallback_separate on page 2", async () => {
  cleanup();
  const f13 = "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001";
  const f14 = "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001";
  const requestedCursors: Array<number | null> = [];
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskEventPage: async (req: {
        task_id: string;
        expected_revision: number;
        before_sequence: number | null;
        page_size: number;
      }) => {
        requestedCursors.push(req.before_sequence);
        if (req.before_sequence === null) {
          // 50 newer events on page 1 (newest is a completed synthesis event for group g2).
          const page1Items = Array.from({ length: 50 }, (_, i) => ({
            sequence: 60 - i,
            occurred_at: "2026-12-19T00:00:00Z",
            level: i === 0 ? "success" : "info",
            event_kind: i === 0 ? "updated" : "progress",
            item_label: i === 0 ? "g2" : null,
            code: null,
            message_zh: i === 0 ? "跨帧合成已完成" : "正在传输数据",
          }));
          return {
            ok: true,
            page: {
              task_id: req.task_id,
              revision: req.expected_revision,
              page_size: req.page_size,
              has_more: true,
              next_before_sequence: 11,
              items: page1Items,
            },
          };
        }
        // Page 2 holds an earlier fallback_separate event for group g1 behind 50+ newer events.
        return {
          ok: true,
          page: {
            task_id: req.task_id,
            revision: req.expected_revision,
            page_size: req.page_size,
            has_more: false,
            next_before_sequence: null,
            items: [
              {
                sequence: 5,
                occurred_at: "2026-12-19T00:00:00Z",
                level: "warning",
                event_kind: "updated",
                item_label: "g1",
                code: "NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE",
                message_zh: "跨帧合成已自动回退为分景输出 (fallback_separate)",
              },
            ],
          },
        };
      },
    } as never,
  });

  try {
    const task = makeParentSarTask({
      task_id: "nisar-rslc-detail-page2-fallback",
      revision: 60,
      name: "NISAR RSLC detail page 2 fallback",
      provider: "ASF",
      source_provider_id: "nisar_hdf5_subset",
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: [f13, f14],
      frozen_search_params: {
        concat_adjacent_rslc_frames: true,
      },
    });
    const detail = render(
      <I18nProvider>
        <TaskDetailView task={task} onBack={() => {}} />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.deepEqual(requestedCursors, [null, 11]);
      assert.ok(detail.queryByTestId("detail-stitch-fallback-note") !== null);
    });
    // Mixed task (g2 completed + g1 fallback): BOTH stitch badge AND fallback note appear.
    assert.ok(detail.queryByTestId("detail-stitch-badge") !== null);
    assert.match(detail.getByTestId("detail-stitch-fallback-note").textContent ?? "", /相干性/);
  } finally {
    registerTestDesktopShellBridge(fixtureBridge);
  }
});

test("Fix 4: active ISRO Bhoonidhi task renders localized rate-limit cooldown hint and clears when reset", async () => {
  cleanup();
  const sbandTask = makeParentSarTask({
    task_id: "nisar-sband-cooldown-ui",
    revision: 3,
    name: "NISAR S-Band RSLC",
    provider: "ISRO Bhoonidhi",
    source_provider_id: "isro.nrsc.bhoonidhi",
    dataset: "NISAR_S1_RSLC",
    task_type: "nisar_subset",
    status: "running",
    items_count: 2,
    completed_items_count: 0,
    scene_ids: [
      "NISAR_S1_PR_RSLC_001_031_A_010_20261209",
      "NISAR_S1_PR_RSLC_001_032_A_010_20261209",
    ],
  });
  const row = render(
    <I18nProvider>
      <DownloadTaskRow task={sbandTask} />
    </I18nProvider>,
  );
  assert.ok(row.queryByTestId("rate-limit-cooldown-hint") === null);

  emitLocalDesktopHostEvent("download:rate-limit-cooldown", {
    provider_id: "isro.nrsc.bhoonidhi",
    remaining_seconds: 55,
    cooldown_until_ms: Date.now() + 55_000,
  });

  await waitFor(() => {
    const hint = row.getByTestId("rate-limit-cooldown-hint");
    assert.match(hint.textContent ?? "", /ISRO 限流冷却中（约 \d+ 秒后自动续传）/);
  });

  emitLocalDesktopHostEvent("download:rate-limit-cooldown", {
    provider_id: "isro.nrsc.bhoonidhi",
    remaining_seconds: 0,
    cooldown_until_ms: 0,
  });

  await waitFor(() => {
    assert.ok(row.queryByTestId("rate-limit-cooldown-hint") === null);
  });
});

test("Fix 5: collapsed completed rslc_concat_completed history card renders 14px Combine stitch icon beside scissors while fallback_separate stays suppressed", async () => {
  cleanup();
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskEventPage: async (req: { task_id: string; expected_revision: number; page_size: number }) => ({
        ok: true,
        page: {
          task_id: req.task_id,
          revision: req.expected_revision,
          page_size: req.page_size,
          has_more: false,
          next_before_sequence: null,
          items: [],
        },
      }),
    } as never,
  });
  try {
    const f13 = "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001";
    const f14 = "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001";
    const completedTask = makeParentSarTask({
      task_id: "nisar-lband-concat-collapsed-history",
      revision: 12,
      name: "NISAR L-Band RSLC",
      provider: "ASF",
      source_provider_id: "nisar_hdf5_subset",
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: [f13, f14],
      frozen_search_params: {
        concat_adjacent_rslc_frames: true,
      },
      scene_items: [
        {
          scene_id: f13,
          status: "completed",
          metadata: {
            band: "L",
            product_type: "RSLC",
            delivery_kind: "remote_derived_subset_v2",
            multiframe_status: "rslc_concat_completed",
            output_filename: "NISAR_L1_PR_RSLC_037_155_A_F013-014_CONCAT_SUBSET.h5",
          },
        },
        {
          scene_id: f14,
          status: "completed",
          metadata: {
            band: "L",
            product_type: "RSLC",
            delivery_kind: "remote_derived_subset_v2",
            multiframe_status: "rslc_concat_completed",
            output_filename: "NISAR_L1_PR_RSLC_037_155_A_F013-014_CONCAT_SUBSET.h5",
          },
        },
      ] as never,
    });

    const view = render(
      <I18nProvider>
        <DownloadTaskRow task={completedTask} />
      </I18nProvider>,
    );

    const scissors = view.getByTestId("subset-scissors-badge");
    assert.ok(scissors !== null);
    const stitch = await waitFor(() => view.getByTestId("stitch-badge"));
    assert.ok(stitch !== null);
    assert.equal(stitch.getAttribute("data-stitch-mode"), "rslc_concat");
    const svg = stitch.querySelector("svg");
    assert.ok(svg !== null);
    assert.match(svg.getAttribute("class") ?? "", /h-3\.5/);
    assert.match(svg.getAttribute("class") ?? "", /w-3\.5/);
    assert.equal(stitch.textContent ?? "", "");

    // Also verify code === "rslc_concat_completed" confirms completion without message_zh.
    cleanup();
    const codeOnlyTask = makeParentSarTask({
      ...completedTask,
      task_id: "nisar-lband-concat-code-only",
      scene_items: [
        {
          scene_id: f13,
          status: "completed",
          metadata: {
            band: "L",
            product_type: "RSLC",
            delivery_kind: "remote_derived_subset_v2",
            code: "rslc_concat_completed",
          },
        },
      ] as never,
    });
    const codeView = render(
      <I18nProvider>
        <DownloadTaskRow task={codeOnlyTask} />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(codeView.getByTestId("stitch-badge") !== null);
    });

    // fallback_separate MUST still suppress stitch-badge.
    cleanup();
    const fallbackTask = makeParentSarTask({
      ...completedTask,
      task_id: "nisar-lband-concat-fallback-suppressed",
      scene_items: [
        {
          scene_id: f13,
          status: "completed",
          metadata: {
            band: "L",
            product_type: "RSLC",
            delivery_kind: "remote_derived_subset_v2",
            multiframe_status: "fallback_separate",
          },
        },
      ] as never,
    });
    const fbView = render(
      <I18nProvider>
        <DownloadTaskRow task={fallbackTask} />
      </I18nProvider>,
    );
    assert.ok(fbView.queryByTestId("stitch-badge") === null);
  } finally {
    registerTestDesktopShellBridge(fixtureBridge);
  }
});

test("Round-1 Finding 5: cooldown hint clears on progress advance/status change and canonical stitched card still checks fallback events", async () => {
  cleanup();
  const sbandTask = makeParentSarTask({
    task_id: "nisar-sband-cooldown-reset",
    revision: 4,
    name: "NISAR S-Band RSLC",
    provider: "ISRO Bhoonidhi",
    source_provider_id: "isro.nrsc.bhoonidhi",
    dataset: "NISAR_S1_RSLC",
    task_type: "nisar_subset",
    status: "running",
    done_bytes: 1000,
    bytes_per_second: 0,
    items_count: 1,
    completed_items_count: 0,
    scene_ids: ["NISAR_S1_PR_RSLC_001_031_A_010_20261209"],
  });
  const row = render(
    <I18nProvider>
      <DownloadTaskRow task={sbandTask} />
    </I18nProvider>,
  );
  emitLocalDesktopHostEvent("download:rate-limit-cooldown", {
    provider_id: "isro.nrsc.bhoonidhi",
    remaining_seconds: 50,
    cooldown_until_ms: Date.now() + 50_000,
  });
  await waitFor(() => {
    assert.ok(row.getByTestId("rate-limit-cooldown-hint") !== null);
  });

  // Progress advancing clears the stale cooldown hint immediately.
  row.rerender(
    <I18nProvider>
      <DownloadTaskRow task={{ ...sbandTask, revision: 5, done_bytes: 2_000_000, bytes_per_second: 512_000 }} />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(row.queryByTestId("rate-limit-cooldown-hint") === null);
  });

  // Completed task WITH canonical *_CONCAT_SUBSET.h5 output STILL queries taskEventPage.
  cleanup();
  let eventPageCalls = 0;
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskEventPage: async (req: { task_id: string; expected_revision: number; page_size: number }) => {
        eventPageCalls += 1;
        return {
          ok: true,
          page: {
            task_id: req.task_id,
            revision: req.expected_revision,
            page_size: req.page_size,
            has_more: false,
            next_before_sequence: null,
            items: [],
          },
        };
      },
    } as never,
  });
  try {
    const f13 = "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001";
    const stitched = makeParentSarTask({
      task_id: "nisar-mixed-group-check",
      revision: 9,
      name: "NISAR L-Band Concat",
      provider: "ASF",
      source_provider_id: "nisar_hdf5_subset",
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: [f13],
      frozen_search_params: { concat_adjacent_rslc_frames: true },
      scene_items: [
        {
          scene_id: f13,
          status: "completed",
          destination: "output/NISAR_L1_PR_RSLC_037_155_A_F013-014_CONCAT_SUBSET.h5",
          metadata: { band: "L", product_type: "RSLC", delivery_kind: "remote_derived_subset_v2" },
        },
      ] as never,
    });
    const stitchedView = render(
      <I18nProvider>
        <DownloadTaskRow task={stitched} />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(eventPageCalls >= 1, "completed canonical concat card must still check persisted fallback events");
      assert.ok(stitchedView.getByTestId("stitch-badge") !== null);
    });
  } finally {
    registerTestDesktopShellBridge(fixtureBridge);
  }
});

test("Round-2 Finding 4: event-only NISAR multi-scene task triggers lookup and canonical stitched card fails closed while pending/failed/fallback", async () => {
  const f13 = "NISAR_L1_PR_RSLC_037_155_A_013_2005_DHDH_A_20261209T223104_20261209T223138_P05036_N_F_J_001";
  const f14 = "NISAR_L1_PR_RSLC_037_155_A_014_2005_DHDH_A_20261209T223137_20261209T223212_P05036_N_F_J_001";
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();

  // (a) Event-only completed NISAR multi-scene task (no frozen flag, no canonical filename).
  cleanup();
  let eventOnlyCalls = 0;
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskEventPage: async (req: { task_id: string; expected_revision: number; page_size: number }) => {
        eventOnlyCalls += 1;
        return {
          ok: true,
          page: {
            task_id: req.task_id,
            revision: req.expected_revision,
            page_size: req.page_size,
            has_more: false,
            next_before_sequence: null,
            items: [
              {
                sequence: 42,
                occurred_at: "2026-12-19T00:00:00Z",
                level: "info",
                event_kind: "updated",
                item_label: null,
                code: "rslc_concat_completed",
                message_zh: "",
              },
            ],
          },
        };
      },
    } as never,
  });
  try {
    const eventOnlyTask = makeParentSarTask({
      task_id: "nisar-event-only-concat",
      revision: 3,
      name: "NISAR L-Band RSLC",
      provider: "ASF",
      source_provider_id: "nisar_hdf5_subset",
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: [f13, f14],
      frozen_search_params: {},
      scene_items: [],
    });
    const evView = render(
      <I18nProvider>
        <DownloadTaskRow task={eventOnlyTask} />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(eventOnlyCalls >= 1, "completed multi-scene NISAR task without stitchMeta must query taskEventPage");
      const badge = evView.getByTestId("stitch-badge");
      assert.equal(badge.getAttribute("data-stitch-mode"), "rslc_concat");
    });

    // (b1) Canonical stitched filename stays HIDDEN while fallback verification is PENDING.
    cleanup();
    let resolvePending!: (val: unknown) => void;
    registerTestDesktopShellBridge({
      ...fixtureBridge,
      kind: "tauri",
      application: {
        ...fixtureBridge.application,
        taskEventPage: () =>
          new Promise((resolve) => {
            resolvePending = resolve;
          }),
      } as never,
    });
    const canonicalTask = makeParentSarTask({
      task_id: "nisar-canonical-fail-closed",
      revision: 7,
      name: "NISAR L-Band Concat",
      provider: "ASF",
      source_provider_id: "nisar_hdf5_subset",
      dataset: "NISAR_L1_RSLC",
      task_type: "nisar_subset",
      status: "completed",
      items_count: 2,
      completed_items_count: 2,
      scene_ids: [f13, f14],
      frozen_search_params: { concat_adjacent_rslc_frames: true },
      scene_items: [
        {
          scene_id: f13,
          status: "completed",
          destination: "output/NISAR_L1_PR_RSLC_037_155_A_F013-014_CONCAT_SUBSET.h5",
          metadata: { band: "L", product_type: "RSLC", delivery_kind: "remote_derived_subset_v2" },
        },
      ] as never,
    });
    const pendingView = render(
      <I18nProvider>
        <DownloadTaskRow task={canonicalTask} />
      </I18nProvider>,
    );
    assert.equal(
      pendingView.queryByTestId("stitch-badge"),
      null,
      "canonical filename must NOT bypass pending fallback verification",
    );
    resolvePending({
      ok: true,
      page: {
        task_id: canonicalTask.task_id,
        revision: canonicalTask.revision,
        page_size: 50,
        has_more: false,
        next_before_sequence: null,
        items: [],
      },
    });
    await waitFor(() => {
      assert.ok(pendingView.getByTestId("stitch-badge") !== null);
    });

    // (b2) Canonical stitched filename stays HIDDEN when fallback verification FAILS.
    cleanup();
    registerTestDesktopShellBridge({
      ...fixtureBridge,
      kind: "tauri",
      application: {
        ...fixtureBridge.application,
        taskEventPage: async () => ({ ok: false, error: "ipc failed" }),
      } as never,
    });
    const failedView = render(
      <I18nProvider>
        <DownloadTaskRow task={{ ...canonicalTask, task_id: "nisar-canonical-lookup-failed" }} />
      </I18nProvider>,
    );
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(
      failedView.queryByTestId("stitch-badge"),
      null,
      "canonical filename must fail closed when fallback lookup fails",
    );

    // (b3) Canonical stitched filename stays HIDDEN when fallback_separate is present.
    cleanup();
    registerTestDesktopShellBridge({
      ...fixtureBridge,
      kind: "tauri",
      application: {
        ...fixtureBridge.application,
        taskEventPage: async (req: { task_id: string; expected_revision: number; page_size: number }) => ({
          ok: true,
          page: {
            task_id: req.task_id,
            revision: req.expected_revision,
            page_size: req.page_size,
            has_more: false,
            next_before_sequence: null,
            items: [
              {
                sequence: 9,
                occurred_at: "2026-12-19T00:00:00Z",
                level: "warning",
                event_kind: "updated",
                item_label: null,
                code: "fallback_separate",
                message_zh: "fallback_separate",
              },
            ],
          },
        }),
      } as never,
    });
    const fbMixedView = render(
      <I18nProvider>
        <DownloadTaskRow task={{ ...canonicalTask, task_id: "nisar-canonical-with-fallback" }} />
      </I18nProvider>,
    );
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(
      fbMixedView.queryByTestId("stitch-badge"),
      null,
      "canonical filename must NOT show stitch icon when fallback_separate is present",
    );
  } finally {
    registerTestDesktopShellBridge(fixtureBridge);
  }
});

test("TaskDetailView renders ONLY ONE [复制路径] + [打开] directory block for single and multi .SAFE tasks", async () => {
  const safePath1 =
    "/data/s1-burst-out/S1A_IW_SLC__1SSV_20261128T100928_20261128T100934_000001_000001_E764.SAFE";
  const safePath2 =
    "/data/s1-burst-out/S1A_IW_SLC__1SSV_20261210T100928_20261210T100934_000002_000002_A111.SAFE";
  const fixtureBridge = createBrowserFixtureDesktopShellBridge();

  const makeSafeBridge = (deliverables: Array<{
    path: string;
    subswaths: string[];
    polarizations: string[];
    burst_count: number;
    group_key: string;
  }>) => ({
    ...fixtureBridge,
    kind: "tauri" as const,
    application: {
      ...fixtureBridge.application,
      taskPage: async (req: {
        task_id: string;
        expected_revision: number;
        page_index: number;
        page_size: number;
      }) => ({
        ok: true,
        page: {
          task_id: req.task_id,
          revision: req.expected_revision,
          page_index: req.page_index,
          page_size: req.page_size,
          total_count: 1,
          items: [
            {
              ordinal: 0,
              checked: true,
              status: "completed" as const,
              bytes_completed: 2048,
              total_bytes: 2048,
              bytes_per_second: 0,
              attempt: 1,
              destination: "/data/s1-burst-out/burst-1/0.tiff",
              failure: null,
              started_at: "2026-12-20T00:00:01Z",
              finished_at: "2026-12-20T00:00:05Z",
              retryable: false,
              item: {
                item_id: "burst-safe-item-1",
                provider_id: "asf.catalog",
                display_name: "S1A_135522_IW1_20261128T100928_VV_E764-BURST.tiff",
                acquisition_datetime: "2026-11-28T10:09:28Z",
                footprint_geojson: null,
                metadata: {
                  dataset: "SLC-BURST",
                  s1_reconstruct_safe: true,
                  s1_safe_deliverables: deliverables,
                },
                payload: {},
                asset_access: null,
                execution_policy: null,
              },
            },
          ],
        },
      }),
    } as never,
  });

  try {
    // 1. Single .SAFE deliverable: Save Directory directly displays the .SAFE full path with ONE [复制路径] + [打开] pair.
    registerTestDesktopShellBridge(
      makeSafeBridge([
        {
          path: safePath1,
          subswaths: ["IW1", "IW2"],
          polarizations: ["VV"],
          burst_count: 3,
          group_key: "S1A_IW_20261128",
        },
      ]),
    );
    const singleView = render(
      <I18nProvider>
        <TaskDetailView
          task={makeParentSarTask({
            task_id: "task-single-safe-dir",
            dataset: "SLC-BURST",
            output_dir: "/data/s1-burst-out",
            frozen_search_params: { dataset: "SLC-BURST", s1_reconstruct_safe: true },
          })}
          onOpenFolder={() => {}}
        />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(singleView.getByTestId("detail-s1-safe-subtitle") !== null);
    });
    assert.equal(singleView.getAllByTestId("detail-output-dir-section").length, 1);
    assert.equal(singleView.queryByTestId("detail-s1-safe-deliverables"), null);
    assert.equal(singleView.getByTestId("detail-output-dir-path").textContent?.trim(), safePath1);
    assert.equal(singleView.getAllByRole("button", { name: "复制路径" }).length, 1);
    assert.equal(singleView.getAllByRole("button", { name: "打开" }).length, 1);
    cleanup();

    // 2. Multiple .SAFE deliverables: ONE Save Directory row + compact list inside same block (no second [复制路径] [打开] button row).
    registerTestDesktopShellBridge(
      makeSafeBridge([
        {
          path: safePath1,
          subswaths: ["IW1"],
          polarizations: ["VV"],
          burst_count: 2,
          group_key: "S1A_IW_20261128",
        },
        {
          path: safePath2,
          subswaths: ["IW1"],
          polarizations: ["VV"],
          burst_count: 2,
          group_key: "S1A_IW_20261210",
        },
      ]),
    );
    const multiView = render(
      <I18nProvider>
        <TaskDetailView
          task={makeParentSarTask({
            task_id: "task-multi-safe-dir",
            dataset: "SLC-BURST",
            output_dir: "/data/s1-burst-out",
            frozen_search_params: { dataset: "SLC-BURST", s1_reconstruct_safe: true },
          })}
          onOpenFolder={() => {}}
        />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.ok(multiView.getByTestId("detail-s1-safe-multi-list") !== null);
    });
    assert.equal(multiView.getAllByTestId("detail-output-dir-section").length, 1);
    assert.equal(multiView.getByTestId("detail-output-dir-path").textContent?.trim(), "/data/s1-burst-out");
    assert.equal(multiView.getAllByTestId("detail-s1-safe-deliverable-row").length, 2);
    // Only ONE text button for 复制路径 and ONE for 打开 in the entire view (multi rows use quiet borderless icon-only buttons).
    const copyTextButtons = multiView
      .getAllByRole("button")
      .filter((btn) => (btn.textContent ?? "").trim() === "复制路径");
    const openTextButtons = multiView
      .getAllByRole("button")
      .filter((btn) => (btn.textContent ?? "").trim() === "打开");
    assert.equal(copyTextButtons.length, 1);
    assert.equal(openTextButtons.length, 1);
    for (const iconBtn of [
      ...multiView.getAllByTestId("detail-s1-safe-copy-path"),
      ...multiView.getAllByTestId("detail-s1-safe-reveal-folder"),
    ]) {
      assert.equal((iconBtn.textContent ?? "").trim(), "");
      assert.equal(iconBtn.className.includes("border"), false);
    }
  } finally {
    registerTestDesktopShellBridge(fixtureBridge);
  }
});
