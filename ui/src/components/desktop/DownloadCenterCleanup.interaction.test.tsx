import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { I18nProvider, setCurrentLocale } from "../../i18n/index.ts";
import type { ApplicationTask } from "../../shell/api/types";
import { DesktopTitlebar } from "./DesktopTitlebar";
import { DesktopDownloadDrawer } from "./DesktopDownloadDrawer";
import { DownloadTaskRow } from "./DownloadTaskRow";
import {
  classifyDetailTaskKind,
  extractSnapshotItemQuicklookUrl,
  hasSupportedCatalogSourceBatch,
} from "./taskDetailLogic";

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

test("Titlebar & Download Center unify grouped task count (3 instead of 4) and GACOS submitted status", () => {
  const sar = makeParentSarTask();
  const orbit = makeCompanionOrbitTask();
  const gacos = makeGacosTask();
  const dem = makeDemTask();
  const rawTasks = [sar, orbit, gacos, dem]; // 4 raw rows -> 3 grouped tasks (orbit grouped under sar)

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
  assert.ok(trigger.textContent?.includes("3"));
  fireEvent.click(trigger);

  const popover = titlebarView.getByTestId("titlebar-download-popover");
  assert.ok(popover.textContent?.includes("共 3 项"));
  assert.ok(popover.textContent?.includes("已提交申请"));
  assert.ok(popover.textContent?.includes("100%"));
  assert.ok(!popover.textContent?.includes("已暂停"));
  assert.equal(titlebarView.getAllByTestId("titlebar-download-popover-item").length, 3);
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

  assert.ok(drawerView.getByText("3 项"));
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

  const completedSar = makeParentSarTask();
  const historyRowView = render(
    <I18nProvider>
      <DownloadTaskRow
        task={completedSar}
        onViewDetails={() => {}}
        onOpenFolder={() => {}}
        onTogglePriority={() => {}}
      />
    </I18nProvider>,
  );
  assert.ok(historyRowView.queryByRole("button", { name: "置顶任务" }) === null);
  fireEvent.click(historyRowView.getByRole("button", { name: "展开分景进度" }));
  assert.ok(historyRowView.queryByTestId("download-catalog-bundle-bar") === null);
  assert.ok(historyRowView.queryByTestId("deliver-external-gis-btn") === null);
  assert.ok(historyRowView.queryByTestId("raster-pixel-probe") === null);
  cleanup();

  const activeSar = makeParentSarTask({ status: "running" });
  const queueRowView = render(
    <I18nProvider>
      <DownloadTaskRow
        task={activeSar}
        onTogglePriority={() => {}}
      />
    </I18nProvider>,
  );
  assert.ok(queueRowView.getByRole("button", { name: "置顶任务" }) !== null);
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
