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
});
