import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { render, cleanup } from "../../test-utils/render-harness";
import { AgentMarkdownRenderer } from "./agent/AgentMarkdownRenderer";
import { AgentWorkPanel } from "./AgentWorkPanel";
import { AdminRegionSearch } from "./AdminRegionSearch";
import { DownloadTaskRow } from "./DownloadTaskRow";
import { ManualWorkbench } from "./ManualWorkbench";
import { WaybackPanel } from "./WaybackPanel";
import { StorageSettingsTab } from "../../shell/components/settings/StorageSettingsTab";
import { createStartupEffect } from "../../shell/api/startupLoad";
import { mapStoreTaskSummaryToApplicationTask } from "../../shell/api/production";
import { resolveDateWindowOnResourceSwitch } from "../../lib/resourceSwitchDateWindow";
import catalogRegistry from "../../lib/dataSourceCatalogRegistry.json" with { type: "json" };
import type { AgentWorkItem } from "../../lib/generated/v3-contracts.ts";
import type { ApplicationTask } from "../../shell/api/types.ts";

test.afterEach(() => {
  cleanup();
});

test("AgentMarkdownRenderer prevents orphan character wrapping on 70+ char granule IDs", () => {
  const longGranuleId =
    "S1A_IW_SLC__1SDV_20261201T101500_20261201T101527_067432_082A1F_9C3E";
  assert.ok(longGranuleId.length > 64);
  const md = [
    "| 景号 | 说明 |",
    "| --- | --- |",
    `| \`${longGranuleId}\` | Long description with spaces for normal wrapping |`,
  ].join("\n");

  const view = render(<AgentMarkdownRenderer content={md} />);
  const scrollBox = view.getByTestId("md-table-scroll-box");
  assert.ok(scrollBox.className.includes("overflow-x-auto"));

  const cells = Array.from(scrollBox.querySelectorAll("tbody td"));
  assert.equal(cells.length, 2);
  assert.ok(cells[0].className.includes("whitespace-nowrap"));
  assert.ok(cells[0].className.includes("break-normal"));
  assert.ok(!cells[1].className.includes("whitespace-nowrap"));
  assert.ok(cells[1].className.includes("break-normal"));
});

test("AgentWorkPanel labels run filter bar clearly alongside empty download state", () => {
  const work: AgentWorkItem[] = [
    {
      run: {
        run_id: "run-1",
        session_id: "sess-1",
        status: "completed",
        started_at: "2026-12-01T10:00:00Z",
        ended_at: "2026-12-01T10:00:10Z",
        model_route: "channel/model-a",
        usage_total: null,
      },
      request: "检索海口区域 Sentinel-2 影像",
      plan_ids: [],
      created_task_ids: [],
    },
  ];

  const view = render(<AgentWorkPanel work={work} tasks={[]} />);
  assert.ok(view.getByText("对话运行"));
  assert.ok(view.getByRole("radio", { name: "全部 1" }));
  assert.ok(view.getByRole("radio", { name: "已结束 1" }));
  assert.ok(view.getByText("本次运行未发起下载任务"));
});

test("StorageSettingsTab uses MiddleTruncateText instead of break-all for long storage paths", () => {
  const longDir = "/Users/example/Library/Caches/eostage/workspaces/scratch_data_cache";
  const view = render(
    <StorageSettingsTab
      storageRootPath={longDir}
      busy={false}
      onChangeStoragePath={() => {}}
    />,
  );
  const pathText = view.getByTitle(longDir);
  assert.ok(pathText !== null);
  assert.equal(pathText.getAttribute("aria-label"), longDir);
  assert.ok(!pathText.className.includes("break-all"));
});

test("AdminRegionSearch input preserves truncation and full title tooltip", () => {
  const longAoiName = "海南省海口市美兰区演丰镇东寨港红树林自然保护区";
  const view = render(
    <AdminRegionSearch
      workingAoi={{ west: 110.5, east: 110.6, south: 19.9, north: 20.0 }}
      workingGeometry={null}
      aoiLabel={longAoiName}
      onReplaceAoi={async () => {}}
      onPreviewAdminGeometry={() => {}}
    />,
  );
  const input = view.getByLabelText("空间范围") as HTMLInputElement;
  assert.ok(input.className.includes("truncate"));
  assert.equal(input.getAttribute("title"), longAoiName);
});

test("WaybackPanel keeps whitespace-nowrap on preview toggle and scan buttons", () => {
  const view = render(
    <WaybackPanel
      workingAoi={{ west: 110.3, east: 110.4, south: 20.0, north: 20.1 }}
      selectedZooms={[14, 15]}
      activeVersionId=""
      selectedPeriods={[]}
      probedMaxZoom={null}
      onChangeActiveVersionId={() => {}}
      onChangeSelectedPeriods={() => {}}
      onChangeProbedMaxZoom={() => {}}
    />,
  );
  const toggleBtn = view.getByTestId("wayback-toggle-preview");
  const scanBtn = view.getByTestId("wayback-start-scan");
  assert.ok(toggleBtn.className.includes("whitespace-nowrap"));
  assert.ok(scanBtn.className.includes("whitespace-nowrap"));
});

test("ALOS PALSAR 25m Mosaic catalog entry does not mislabel satellite tag as ALOS-2", () => {
  const entry = (catalogRegistry as Record<string, { satellites?: string }>)[
    "science.alos.palsar-mosaic.v1"
  ];
  assert.ok(entry);
  assert.equal(entry.satellites, "ALOS PALSAR");
  assert.ok(!String(entry.satellites).includes("ALOS-2"));
});

test("ManualWorkbench renders error EmptyState without ghost count or Load More when stale batch is reset", () => {
  const view = render(
    <ManualWorkbench
      scientificMode="sar"
      onScientificModeChange={() => {}}
      availableSources={[]}
      activeResourceId="science.sentinel-1.standard.v1"
      onSelectSource={() => {}}
      workingAoi={{ west: 110.2, east: 110.5, south: 19.9, north: 20.1 }}
      workingGeometry={null}
      aoiLabel="海口市"
      onReplaceAoi={async () => {}}
      onPreviewAdminGeometry={() => {}}
      onImportVectorSuccess={() => {}}
      onClearAoi={() => {}}
      startDate="2026-09-01"
      endDate="2026-12-01"
      onStartDateChange={() => {}}
      onEndDateChange={() => {}}
      platforms={[]}
      onPlatformsChange={() => {}}
      productType="SLC"
      onProductTypeChange={() => {}}
      polarizations={[]}
      onPolarizationsChange={() => {}}
      orbitDirection="all"
      onOrbitDirectionChange={() => {}}
      relativeOrbit="999"
      onRelativeOrbitChange={() => {}}
      path=""
      onPathChange={() => {}}
      frame=""
      onFrameChange={() => {}}
      isSearching={false}
      onTriggerSearch={() => {}}
      onCancelSearch={() => {}}
      scenes={[]}
      resultTotalCount={0}
      batchDelivery={null}
      searchError="Path 需在 1–175 之间"
      selectedSceneId={null}
      onSelectScene={() => {}}
      checkedSceneIds={new Set()}
      onToggleCheckScene={() => {}}
      onSelectAllScenes={() => {}}
      onClearSelection={() => {}}
      onCreateDownloadSelected={() => {}}
      rowStates={new Map()}
      onRowAction={() => {}}
    />,
  );
  assert.ok(view.getByText("影像检索未能完成"));
  assert.ok(view.getAllByText("Path 需在 1–175 之间").length >= 1);
  assert.ok(view.queryByRole("button", { name: /加载更多/ }) === null);
});

test("DownloadTaskRow avoids duplicate POEORB badge/unknown-size and shows accurate GACOS submission state", () => {
  const standaloneOrbitTask: ApplicationTask = {
    task_id: "orbit-standalone-1",
    revision: 1,
    category: "scene_download",
    name: "精密轨道 POEORB",
    provider: "ASF",
    source_provider_id: "orbit.sentinel-1.poeorb.v1",
    dataset: "POEORB",
    auxiliary_kind: "AUX_POEORB",
    source_task_id: null,
    status: "paused",
    done_bytes: 0,
    total_bytes: null,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "E:/EOStage/orbit",
    scene_ids: [],
  };

  const orbitView = render(
    <DownloadTaskRow
      task={standaloneOrbitTask}
      onPause={() => {}}
      onResume={() => {}}
      onCancel={() => {}}
      onRetry={() => {}}
      onOpenDir={() => {}}
    />,
  );
  assert.equal(orbitView.getAllByText(/Sentinel-1 精密轨道/).length, 1);
  assert.equal(orbitView.getAllByText(/^POEORB$/).length, 1);
  assert.ok(orbitView.getByText(/0\/1 文件/));
  assert.ok(orbitView.queryByText(/大小未知/) === null);
  cleanup();

  const mappedOrbit = mapStoreTaskSummaryToApplicationTask({
    task_id: "sar-1-orbit",
    provider_id: "sentinel1.orbit",
    dataset_id: "POEORB",
    task_type: "orbit",
    status: "queued",
    total_bytes: 0,
    downloaded_bytes: 0,
    selected_count: 2,
    completed_count: 0,
    failed_count: 0,
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T00:00:00Z",
    auxiliary_kind: "AUX_POEORB",
  });
  assert.equal(mappedOrbit.items_unit, "files");

  const queuedGacosTask: ApplicationTask = {
    task_id: "gacos-request-queued",
    revision: 1,
    category: "scene_download",
    name: "GACOS 大气延迟申请",
    provider: "GACOS",
    source_provider_id: "gacos.webform",
    dataset: "GACOS",
    status: "queued",
    done_bytes: 0,
    total_bytes: null,
    items_count: 1,
    completed_items_count: 0,
    failed_items_count: 0,
    output_dir: "E:/EOStage/gacos",
    scene_ids: ["2026-11-01"],
  };
  const queuedGacosView = render(
    <DownloadTaskRow
      task={queuedGacosTask}
      onPause={() => {}}
      onResume={() => {}}
      onCancel={() => {}}
      onRetry={() => {}}
      onOpenDir={() => {}}
    />,
  );
  assert.ok(queuedGacosView.getByText(/待提交申请 · 邮件异步交付/));
  assert.ok(queuedGacosView.queryByText("已提交申请 · 邮件异步交付") === null);
  cleanup();

  const failedGacosView = render(
    <DownloadTaskRow
      task={{ ...queuedGacosTask, task_id: "gacos-request-failed", status: "failed" }}
      onPause={() => {}}
      onResume={() => {}}
      onCancel={() => {}}
      onRetry={() => {}}
      onOpenDir={() => {}}
    />,
  );
  assert.ok(failedGacosView.getByText(/申请未完成/));
  assert.ok(failedGacosView.queryByText("已提交申请 · 邮件异步交付") === null);
});

test("createStartupEffect restores non-Sentinel-1 active resource and loads its batch", async () => {
  let restoredId: string | null = null;
  const loadedBatches: string[] = [];
  const run = createStartupEffect({
    listSources: async () => [
      { resource_id: "science.sentinel-1.standard.v1", display_name_zh: "Sentinel-1", family: "sar" } as any,
      { resource_id: "science.landsat.c2-l2.v1", display_name_zh: "Landsat C2 L2", family: "optical" } as any,
    ],
    getSourceViews: async () => [
      { resource_id: "science.landsat.c2-l2.v1", batch_id: "batch-landsat-1", revision: 2, item_count: 1 } as any,
    ],
    getPreferredActiveResourceId: async () => "science.landsat.c2-l2.v1",
    onRestoreActiveResourceId: (id) => {
      restoredId = id;
    },
    getBatchPage: async (batchId) => {
      loadedBatches.push(batchId);
      return { batch_id: batchId, total_count: 1, scenes: [{ scene_id: "LC09_TEST" }], rows: [] };
    },
    getWorkingAoi: async () => null,
    getCredentialStatus: async () => null,
    getSarDownloadPolicySettings: async () => ({ ok: false }),
    getDemTaskSettings: async () => ({ ok: false }),
    isDesktopHost: () => false,
    setAvailableSources: () => {},
    setSourceViews: () => {},
    setScenes: () => {},
    setRowStates: () => {},
    setWorkingGeometry: () => {},
    setWorkingAoiState: () => {},
    setAoiLabel: () => {},
    setCreds: () => {},
    setStorageRootPath: () => {},
    setSarDownloadPolicy: () => {},
    setDemConcurrency: () => {},
  });

  const cleanupStartup = run();
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(restoredId, "science.landsat.c2-l2.v1");
  assert.deepEqual(loadedBatches, ["batch-landsat-1"]);
  cleanupStartup();
});

test("startup restoration does not overwrite subsequent user source/mode selection and resolves historical date windows", async () => {
  // 1. User switches source/mode while listSources is still pending
  let activeResource = "science.sentinel-1.standard.v1";
  let sourceSwitchGeneration = 0;
  let resolveSources!: (v: any[]) => void;
  const listSourcesPromise = new Promise<any[]>((resolve) => {
    resolveSources = resolve;
  });

  const run = createStartupEffect({
    listSources: () => listSourcesPromise,
    getSourceViews: async () => [
      { resource_id: "science.landsat.c2-l2.v1", batch_id: "batch-landsat-stale", revision: 1, item_count: 1 } as any,
    ],
    getPreferredActiveResourceId: async () => "science.landsat.c2-l2.v1",
    onRestoreActiveResourceId: (id) => {
      if (sourceSwitchGeneration !== 0) return;
      activeResource = id;
    },
    getBatchPage: async () => {
      if (sourceSwitchGeneration !== 0) {
        throw new Error("Startup batch view changed");
      }
      return { batch_id: "batch-landsat-stale", total_count: 1, scenes: [], rows: [] };
    },
    getWorkingAoi: async () => null,
    getCredentialStatus: async () => null,
    getSarDownloadPolicySettings: async () => ({ ok: false }),
    getDemTaskSettings: async () => ({ ok: false }),
    isDesktopHost: () => false,
    setAvailableSources: () => {},
    setSourceViews: () => {},
    setScenes: () => {},
    setRowStates: () => {},
    setWorkingGeometry: () => {},
    setWorkingAoiState: () => {},
    setAoiLabel: () => {},
    setCreds: () => {},
    setStorageRootPath: () => {},
    setSarDownloadPolicy: () => {},
    setDemConcurrency: () => {},
  });

  const cleanupStartup = run();
  // Simulate user switching to COP30 DEM before startup listSources resolves
  sourceSwitchGeneration += 1;
  activeResource = "dem.cop30.v1";
  resolveSources([
    { resource_id: "science.sentinel-1.standard.v1", display_name_zh: "Sentinel-1", family: "sar" },
    { resource_id: "science.landsat.c2-l2.v1", display_name_zh: "Landsat C2 L2", family: "optical" },
  ]);
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(activeResource, "dem.cop30.v1");
  cleanupStartup();

  // 2. Restoring a historical dataset resolves its archive date window and preserves modern fallback
  const modernWindow = { start: "2026-09-12", end: "2026-12-12" };
  const declassRestore = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.sentinel-1.standard.v1",
    nextResourceId: "science.usgs.declass.v1",
    current: modernWindow,
    savedPreHistorical: null,
    fallbackModern: modernWindow,
  });
  assert.equal(declassRestore.changed, true);
  assert.ok(declassRestore.next.end <= "1984-12-31");
  assert.deepEqual(declassRestore.nextSavedPreHistorical, modernWindow);

  const irsRestore = resolveDateWindowOnResourceSwitch({
    prevResourceId: "science.sentinel-1.standard.v1",
    nextResourceId: "science.isro.irs1a.liss.v1",
    current: modernWindow,
    savedPreHistorical: null,
    fallbackModern: modernWindow,
  });
  assert.equal(irsRestore.changed, true);
  assert.ok(irsRestore.next.start >= "1988-01-01" && irsRestore.next.end <= "1996-12-31");
  assert.deepEqual(irsRestore.nextSavedPreHistorical, modernWindow);
});
