import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, setCurrentLocale } from "../../i18n";
import { zhCN } from "../../i18n/locales/zh-CN";
import { en } from "../../i18n/locales/en";
import { ja } from "../../i18n/locales/ja";
import type { ApplicationTask } from "../../shell/api/types";
import { DesktopDownloadDrawer } from "./DesktopDownloadDrawer";
import { DownloadCenterPage } from "./DownloadCenterPage";
import { DownloadFilterBar } from "./DownloadFilterBar";

function makeTask(overrides: Partial<ApplicationTask> & { task_id: string }): ApplicationTask {
  return {
    revision: 1,
    category: "scene_download",
    name: overrides.name ?? overrides.task_id,
    dataset: overrides.dataset ?? "Sentinel-1 SLC",
    provider: overrides.provider ?? "ASF",
    status: overrides.status ?? "running",
    done_bytes: overrides.done_bytes ?? 512,
    total_bytes: overrides.total_bytes ?? 1024,
    ...overrides,
  };
}

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
  setCurrentLocale("zh-CN");
});

test("total === 0: hides filter bars & empty queue/history shells, renders unified centered empty state with working Workbench CTA", () => {
  let navigatedCount = 0;

  const view = render(
    <I18nProvider>
      <DownloadCenterPage
        tasks={[]}
        onNavigateToWorkbench={() => {
          navigatedCount += 1;
        }}
      />
    </I18nProvider>
  );

  // Header uses unified title and neutral monochrome Download icon (no colored accent icon)
  const heading = view.getByRole("heading", { name: "下载中心" });
  assert.ok(heading);
  const headerIcon = heading.parentElement?.querySelector("svg");
  assert.ok(headerIcon, "header Download icon should render");
  assert.equal(headerIcon?.getAttribute("class")?.includes("text-sp-accent"), false);
  assert.equal(headerIcon?.getAttribute("class")?.includes("text-sp-text-secondary"), true);

  // Ghost filter bars must NOT render when total === 0
  assert.equal(view.queryByTestId("download-status-filter-bar"), null);
  assert.equal(view.queryByTestId("download-dataset-filter-bar"), null);

  // Split empty queue/history shells must NOT render when total === 0
  assert.equal(view.queryByText("执行队列"), null);
  assert.equal(view.queryByText("历史记录"), null);
  assert.equal(view.queryByText("暂无排队任务"), null);
  assert.equal(view.queryByText("暂无历史记录"), null);

  // Unified centered empty state with Secondary-styled CTA button
  const emptyState = view.getByTestId("download-center-empty-state");
  assert.ok(emptyState);
  assert.ok(view.getByText("暂无下载任务"));

  const ctaBtn = view.getByTestId("download-center-empty-cta");
  assert.ok(ctaBtn.className.includes("eo-settings-btn-secondary"));
  assert.match(ctaBtn.textContent ?? "", /前往地图工作台/);

  fireEvent.click(ctaBtn);
  assert.equal(navigatedCount, 1);
});

test("total === 0 in English locale renders unified Download Center title and Go to Map Workbench CTA", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  let navigated = false;

  const view = render(
    <I18nProvider>
      <DesktopDownloadDrawer
        open={true}
        variant="page"
        tasks={[]}
        onNavigateToWorkbench={() => {
          navigated = true;
        }}
      />
    </I18nProvider>
  );

  assert.ok(view.getByRole("heading", { name: "Download Center" }));
  assert.equal(view.queryByTestId("download-status-filter-bar"), null);
  assert.equal(view.queryByTestId("download-dataset-filter-bar"), null);
  assert.ok(view.getByText("No download tasks yet"));

  const ctaBtn = view.getByTestId("download-center-empty-cta");
  assert.match(ctaBtn.textContent ?? "", /Go to Map Workbench/);
  fireEvent.click(ctaBtn);
  assert.equal(navigated, true);
});

test("total > 0 with 1 distinct source: status filter bar renders w-fit with dark hairline border, source filter bar hidden", () => {
  const singleSourceTasks: ApplicationTask[] = [
    makeTask({ task_id: "s1-a", dataset: "Sentinel-1 SLC", status: "running" }),
    makeTask({ task_id: "s1-b", dataset: "Sentinel-1 SLC", status: "completed" }),
  ];

  const view = render(
    <I18nProvider>
      <DownloadFilterBar
        tasks={singleSourceTasks}
        selectedType="all"
        onSelectType={() => {}}
        selectedStatus="all"
        onSelectStatus={() => {}}
      />
    </I18nProvider>
  );

  const statusBar = view.getByTestId("download-status-filter-bar");
  assert.ok(statusBar.className.includes("w-fit"), "status filter bar must size cleanly to content (w-fit)");
  assert.equal(view.queryByTestId("download-dataset-filter-bar"), null, "source filter bar must stay hidden for 1 source");

  const activePill = view.getByTestId("download-status-filter-all");
  assert.ok(activePill.className.includes("eo-segmented-pill-active"));
  assert.ok(activePill.className.includes("dark:border-white/10"));
});

test("total > 0 with >= 2 distinct sources: both status and source filter bars render cleanly with w-fit", () => {
  const multiSourceTasks: ApplicationTask[] = [
    makeTask({ task_id: "s1-1", dataset: "Sentinel-1 SLC", status: "running" }),
    makeTask({ task_id: "nisar-1", dataset: "NISAR L", status: "completed" }),
  ];

  const selectedTypes: string[] = [];
  const view = render(
    <I18nProvider>
      <DownloadFilterBar
        tasks={multiSourceTasks}
        selectedType="all"
        onSelectType={(tp) => selectedTypes.push(tp)}
        selectedStatus="all"
        onSelectStatus={() => {}}
      />
    </I18nProvider>
  );

  const statusBar = view.getByTestId("download-status-filter-bar");
  const datasetBar = view.getByTestId("download-dataset-filter-bar");
  assert.ok(statusBar.className.includes("w-fit"));
  assert.ok(datasetBar.className.includes("w-fit"));

  fireEvent.click(view.getByRole("button", { name: /NISAR/ }));
  assert.deepEqual(selectedTypes, ["NISAR"]);
});

test("Cross-app naming unification: zero drift across zh-CN, en, and ja i18n strings and refined dark-zinc segmented pill CSS", () => {
  // zh-CN unified strictly to 下载中心
  assert.equal(zhCN.downloads.drawer.title, "下载中心");
  assert.equal(zhCN.shell.nav.downloads, "下载中心");
  assert.equal(zhCN.shell.titlebar.routes.downloads, "下载中心");
  assert.equal(zhCN.shell.titlebar.downloadPopoverTitle, "下载中心");
  assert.equal(zhCN.shell.titlebar.downloadTriggerAria, "下载中心");
  assert.equal(zhCN.shell.commandPalette.items.downloadsTitle, "下载中心");
  assert.equal(zhCN.shared.shellRoutes.downloads, "下载中心");

  const zhCombined = JSON.stringify({
    drawerTitle: zhCN.downloads.drawer.title,
    titlebar: zhCN.shell.titlebar,
    nav: zhCN.shell.nav,
    commandPalette: zhCN.shell.commandPalette.items.downloadsTitle,
  });
  assert.equal(zhCombined.includes("下载与任务中心"), false);
  assert.equal(zhCombined.includes("下载与任务"), false);

  // en unified strictly to Download Center
  assert.equal(en.downloads.drawer.title, "Download Center");
  assert.equal(en.shell.nav.downloads, "Download Center");
  assert.equal(en.shell.titlebar.routes.downloads, "Download Center");
  assert.equal(en.shell.titlebar.downloadPopoverTitle, "Download Center");
  assert.equal(en.shell.titlebar.downloadTriggerAria, "Download Center");
  assert.equal(en.shell.commandPalette.items.downloadsTitle, "Download Center");
  assert.equal(en.shared.shellRoutes.downloads, "Download Center");

  const enCombined = JSON.stringify({
    drawerTitle: en.downloads.drawer.title,
    titlebar: en.shell.titlebar,
    nav: en.shell.nav,
    commandPalette: en.shell.commandPalette.items.downloadsTitle,
  });
  assert.equal(/Downloads\s*&\s*Tasks?/i.test(enCombined), false);
  assert.equal(/Downloads\s*&\s*Task Center/i.test(enCombined), false);

  // ja unified strictly to ダウンロードセンター
  assert.equal(ja.downloads.drawer.title, "ダウンロードセンター");
  assert.equal(ja.shell.nav.downloads, "ダウンロードセンター");
  assert.equal(ja.shell.titlebar.routes.downloads, "ダウンロードセンター");
  assert.equal(ja.shell.titlebar.downloadPopoverTitle, "ダウンロードセンター");
  assert.equal(ja.shell.commandPalette.items.downloadsTitle, "ダウンロードセンター");
  assert.equal(ja.shared.shellRoutes.downloads, "ダウンロードセンター");

  // Dark-zinc segmented pill track & active hairline border in index.css
  const css = fs.readFileSync(path.resolve(import.meta.dirname, "../../index.css"), "utf-8");
  assert.match(css, /\.dark \.eo-segmented-track[\s\S]*?background:\s*#181818;/);
  assert.match(css, /\.dark \.eo-segmented-pill-active[\s\S]*?background:\s*#2c2c2c;[\s\S]*?border-color:\s*rgba\(255,\s*255,\s*255,\s*0\.12\);/);

  // Guided Tour Step 5 naming parity across zh-CN / en / ja (P2-2)
  assert.equal(zhCN.shell.guidedTour.steps.downloadCenter.badge, "下载中心");
  assert.equal(en.shell.guidedTour.steps.downloadCenter.badge, "Download Center");
  assert.equal(en.shell.guidedTour.promptSubtitle.includes("Download Center"), true);
  assert.equal(en.shell.guidedTour.promptSubtitle.includes(", Downloads,"), false);
  assert.equal(ja.shell.guidedTour.steps.downloadCenter.badge, "ダウンロードセンター");
  assert.equal(ja.shell.guidedTour.promptSubtitle.includes("ダウンロードセンター"), true);

  // Hover CSS rule excludes active pill class so hovering active pill preserves active surface (P2-1)
  assert.match(
    css,
    /\.eo-segmented-pill:hover:not\(\.eo-segmented-pill-active\):not\(\[data-active="true"\]\):not\(:disabled\)/
  );
  assert.match(
    css,
    /\.dark \.eo-segmented-pill:hover:not\(\.eo-segmented-pill-active\):not\(\[data-active="true"\]\):not\(:disabled\)/
  );
});

test("P1-1: collapsing from >=2 sources to 1 source auto-resets typeFilter, eliminates ghost 全部 0 counts, and keeps clear-filters reachable", () => {
  const s1Active = makeTask({
    task_id: "s1-active",
    name: "Sentinel-1 Active Batch",
    dataset: "Sentinel-1 SLC",
    status: "running",
  });
  const demCompleted = makeTask({
    task_id: "dem-done",
    name: "Copernicus DEM Completed",
    category: "dem_convert",
    dataset: "Copernicus DEM",
    provider: "OpenTopography",
    status: "completed",
  });

  const view = render(
    <I18nProvider>
      <DownloadCenterPage tasks={[s1Active, demCompleted]} />
    </I18nProvider>
  );

  // Select dataset filter "DEM" and status filter "已完成"
  const datasetBar = view.getByTestId("download-dataset-filter-bar");
  assert.ok(datasetBar);
  fireEvent.click(view.getByRole("button", { name: /^DEM/ }));
  fireEvent.click(view.getByTestId("download-status-filter-completed"));
  assert.ok(view.getByText("Copernicus DEM Completed"));

  // Simulate clearing history -> only 1 source (Sentinel-1 running) remains
  view.rerender(
    <I18nProvider>
      <DownloadCenterPage tasks={[s1Active]} />
    </I18nProvider>
  );

  // Dataset bar hides, typeFilter auto-resets to "all", status counts reflect remaining task (全部 1, 进行中 1)
  assert.equal(view.queryByTestId("download-dataset-filter-bar"), null);
  const allStatusPill = view.getByTestId("download-status-filter-all");
  const activeStatusPill = view.getByTestId("download-status-filter-active");
  assert.match(allStatusPill.textContent ?? "", /全部\s*1/);
  assert.match(activeStatusPill.textContent ?? "", /进行中\s*1/);

  // Because statusFilter is still "completed" while only a running task exists, filtered-empty MUST expose 清除筛选
  const clearBtn = view.getByRole("button", { name: "清除筛选" });
  assert.ok(clearBtn);
  fireEvent.click(clearBtn);

  // After resetting filters, remaining Sentinel-1 task is visible
  assert.ok(view.getByText("Sentinel-1 Active Batch"));
  assert.equal(view.getByTestId("download-status-filter-all").getAttribute("data-active"), "true");
});

test("P1-1: collapsing to 1 source while statusFilter is all immediately shows remaining task without ghost 全部 0", () => {
  const s1Active = makeTask({
    task_id: "s1-active-2",
    name: "Sentinel-1 Remaining Task",
    dataset: "Sentinel-1 SLC",
    status: "running",
  });
  const nisarCompleted = makeTask({
    task_id: "nisar-done-2",
    name: "NISAR History Task",
    dataset: "NISAR L",
    status: "completed",
  });

  const view = render(
    <I18nProvider>
      <DownloadCenterPage tasks={[s1Active, nisarCompleted]} />
    </I18nProvider>
  );

  fireEvent.click(view.getByRole("button", { name: /^NISAR/ }));
  assert.equal(view.queryByText("Sentinel-1 Remaining Task"), null);
  assert.ok(document.getElementById("task-card-nisar-done-2"));

  // History cleared -> only Sentinel-1 remains
  view.rerender(
    <I18nProvider>
      <DownloadCenterPage tasks={[s1Active]} />
    </I18nProvider>
  );

  assert.equal(view.queryByTestId("download-dataset-filter-bar"), null);
  assert.match(view.getByTestId("download-status-filter-all").textContent ?? "", /全部\s*1/);
  assert.ok(view.getByText("Sentinel-1 Remaining Task"));
});

test("P1-1: transitioning through total === 0 resets stale statusFilter and typeFilter before new tasks arrive", () => {
  const s1Active = makeTask({
    task_id: "s1-1",
    name: "Sentinel-1 Task 1",
    dataset: "Sentinel-1 SLC",
    status: "running",
  });
  const nisarDone = makeTask({
    task_id: "nisar-1",
    name: "NISAR Completed Task",
    dataset: "NISAR L",
    status: "completed",
  });

  const view = render(
    <I18nProvider>
      <DownloadCenterPage tasks={[s1Active, nisarDone]} />
    </I18nProvider>
  );

  fireEvent.click(view.getByRole("button", { name: /^NISAR/ }));
  fireEvent.click(view.getByTestId("download-status-filter-completed"));
  assert.equal(view.getByTestId("download-status-filter-completed").getAttribute("data-active"), "true");

  // Drop to total === 0 -> unified empty state renders and filters reset
  view.rerender(
    <I18nProvider>
      <DownloadCenterPage tasks={[]} />
    </I18nProvider>
  );
  assert.ok(view.getByTestId("download-center-empty-state"));

  // New running task arrives -> must be immediately visible with statusFilter === "all"
  const freshTask = makeTask({
    task_id: "s1-fresh",
    name: "Fresh Sentinel-1 Task",
    dataset: "Sentinel-1 SLC",
    status: "running",
  });
  view.rerender(
    <I18nProvider>
      <DownloadCenterPage tasks={[freshTask]} />
    </I18nProvider>
  );

  assert.equal(view.getByTestId("download-status-filter-all").getAttribute("data-active"), "true");
  assert.ok(view.getByText("Fresh Sentinel-1 Task"));
});

test("P2-1: segmented filter pills expose data-active and aria-pressed on status and dataset buttons", () => {
  const multiSourceTasks: ApplicationTask[] = [
    makeTask({ task_id: "s1-1", dataset: "Sentinel-1 SLC", status: "running" }),
    makeTask({ task_id: "nisar-1", dataset: "NISAR L", status: "completed" }),
  ];

  const view = render(
    <I18nProvider>
      <DownloadFilterBar
        tasks={multiSourceTasks}
        selectedType="NISAR"
        onSelectType={() => {}}
        selectedStatus="active"
        onSelectStatus={() => {}}
      />
    </I18nProvider>
  );

  const activeStatus = view.getByTestId("download-status-filter-active");
  const allStatus = view.getByTestId("download-status-filter-all");
  assert.equal(activeStatus.getAttribute("data-active"), "true");
  assert.equal(activeStatus.getAttribute("aria-pressed"), "true");
  assert.equal(allStatus.getAttribute("data-active"), "false");
  assert.equal(allStatus.getAttribute("aria-pressed"), "false");

  const datasetBar = view.getByTestId("download-dataset-filter-bar");
  const datasetButtons = Array.from(datasetBar.querySelectorAll("button"));
  const allTypeBtn = datasetButtons.find((btn) => (btn.textContent ?? "").includes("全部"));
  const nisarBtn = datasetButtons.find((btn) => (btn.textContent ?? "").includes("NISAR"));
  assert.ok(allTypeBtn);
  assert.ok(nisarBtn);
  assert.equal(allTypeBtn.getAttribute("data-active"), "false");
  assert.equal(allTypeBtn.getAttribute("aria-pressed"), "false");
  assert.equal(nisarBtn.getAttribute("data-active"), "true");
  assert.equal(nisarBtn.getAttribute("aria-pressed"), "true");
});
