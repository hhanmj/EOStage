import "../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY } from "../i18n";
import { localizeAgentSkillForDisplay } from "../lib/pluginsLocale";
import { DesktopTitlebar } from "../components/desktop/DesktopTitlebar";
import { SettingsModal } from "../components/SettingsModal";
import { PluginsAndSkillsPage } from "../components/desktop/PluginsAndSkillsPage";
import { AboutEOStageModal } from "../components/desktop/AboutEOStageModal";
import { SidebarSessionTree } from "../components/desktop/SidebarSessionTree";
import { AdminBoundaryModal } from "../components/desktop/AdminBoundaryModal";
import { DesktopDownloadDrawer } from "../components/desktop/DesktopDownloadDrawer";
import { DesktopGuidedTour } from "../components/desktop/DesktopGuidedTour";
import { TaskArtifactsVerificationPanel } from "../components/desktop/TaskArtifactsVerificationPanel";
import { DownloadTaskRow } from "../components/desktop/DownloadTaskRow";
import { DownloadFilterBar } from "../components/desktop/DownloadFilterBar";
import { registerTestDesktopShellBridge } from "../lib/desktopShellBridge";
import { createBrowserFixtureDesktopShellBridge } from "../lib/desktopShellBridgeFixture";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";

const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/DesktopAgentWorkbench.tsx")) {
      const source = `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
      return { format: "module", shortCircuit: true, source: transformSync(source, { loader: "tsx", format: "esm" }).code };
    }
    return nextLoad(url, context);
  },
});
const { DesktopActivityRail } = await import("../components/desktop/DesktopActivityRail");
hooks.deregister();

function renderShell() {
  return render(
    <I18nProvider>
      <DesktopTitlebar />
      <DesktopActivityRail activeRoute="workbench" onNavigate={() => {}} expanded />
      <SettingsModal open onClose={() => {}} initialCategory="appearance" />
    </I18nProvider>,
  );
}

test.afterEach(() => {
  cleanup();
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

test("English switches representative titlebar, rail, and settings labels immediately", async () => {
  const view = renderShell();
  assert.ok(view.getByTestId("titlebar-command-search-bar").textContent?.includes("搜索工作区"));
  assert.ok(view.getByRole("button", { name: "地图工作台" }));
  assert.ok(view.getByRole("dialog", { name: "偏好设置" }));

  fireEvent.click(view.getByRole("button", { name: "English" }));
  assert.ok(view.getByTestId("titlebar-command-search-bar").textContent?.includes("Search workspaces"));
  assert.ok(view.getByRole("button", { name: "Map workbench" }));
  assert.ok(view.getByRole("dialog", { name: "Preferences" }));
  assert.ok(view.getByRole("button", { name: "Preferences" }));
  assert.ok(view.getByRole("button", { name: "Provider accounts" }));
  assert.ok(view.getByText("Appearance & display"));
  assert.ok(view.getByText("Diagnostics & crash reporting"));
  const appearanceTextWithoutAutonyms = (view.getByTestId("appearance-merged-settings").textContent || "").replace(/简体中文|日本語/g, "");
  assert.equal(/[\u4e00-\u9fff]/.test(appearanceTextWithoutAutonyms), false, "Appearance settings in English mode must not contain hardcoded Chinese");
  assert.ok(view.getByTestId("titlebar-workspace-switcher").textContent?.includes("Smart Search"));
  fireEvent.click(view.getByTestId("settings-nav-usage_stats"));
  assert.ok(view.getByRole("button", { name: "Refresh statistics" }));
  await waitFor(() => {
    assert.ok(view.getByText("Total sessions"));
  });
  assert.equal(/[\u4e00-\u9fff]/.test(view.getByTestId("usage-stats-settings-tab").textContent || ""), false, "Usage stats settings in English mode must not contain hardcoded Chinese");
  assert.equal(document.documentElement.lang, "en");
});

test("English settings route displays Preferences cleanly without Settings or clipped slot width", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const view = render(
    <I18nProvider>
      <DesktopTitlebar activeRoute="settings" title="Preferences" />
    </I18nProvider>,
  );
  const slot = view.getByTestId("titlebar-workspace-slot") as HTMLElement;
  assert.equal(slot.textContent?.trim(), "Preferences");
  assert.equal(slot.style.width, "");
  assert.equal(slot.className.includes("overflow-hidden"), false);
  assert.equal(view.queryByText("Settings"), null);
});

test("Japanese switches representative titlebar, rail, and settings labels immediately", () => {
  const view = renderShell();
  fireEvent.click(view.getByRole("button", { name: "日本語" }));
  assert.ok(view.getByTestId("titlebar-command-search-bar").textContent?.includes("ワークスペース"));
  assert.ok(view.getByRole("button", { name: "マップワークベンチ" }));
  assert.ok(view.getByRole("dialog", { name: "環境設定" }));
  assert.ok(view.getByRole("button", { name: "データサービスアカウント" }));
  assert.ok(view.getByText("異常診断とログ送信"));
  assert.ok(view.getByTestId("titlebar-workspace-switcher").textContent?.includes("スマート検索"));
  assert.equal(document.documentElement.lang, "ja");
});

test("PluginsAndSkillsPage renders Japanese & English without leaked CJK in English mode", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  const jaView = render(
    <I18nProvider>
      <PluginsAndSkillsPage />
    </I18nProvider>,
  );
  assert.ok(jaView.getByTestId("plugins-and-skills-page").textContent?.includes("スキル"));
  cleanup();

  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const enView = render(
    <I18nProvider>
      <PluginsAndSkillsPage />
    </I18nProvider>,
  );
  const enRoot = enView.getByTestId("plugins-and-skills-page");
  assert.ok(enRoot.textContent?.includes("Skills"));
  assert.equal(/[\u4e00-\u9fff]/.test(enRoot.textContent || ""), false, "PluginsAndSkillsPage in English must not leak CJK");
});

test("Japanese mode localizes About modal, Sidebar tree, Admin boundary modal, Download drawer tabs, and Guided tour without Simplified Chinese leaks", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  const forbiddenJaLeaks = /生成报告|新建对话|检索区域|帮助与关于|快捷键清单|请先在设置|生アーカイブ|关闭弹窗|清空输入|检查更新|仅查看当前|等待准备|文件进度/;

  const mainView = render(
    <I18nProvider>
      <div className="sp-modern">
        <SidebarSessionTree
          activeRoute="agent"
          onOpenSession={() => {}}
          onNavigate={() => {}}
          fixtureSessions={() => []}
        />
        <DesktopDownloadDrawer open variant="page" harnessData={[]} />
        <DesktopGuidedTour open onFinish={() => {}} />
      </div>
    </I18nProvider>,
  );

  // Verify Download drawer header & filter bar in Japanese (duplicate artifacts tab removed)
  assert.ok(mainView.getByRole("heading", { name: "ダウンロード・タスクセンター" }));
  assert.ok(mainView.queryByRole("tab", { name: "成果・検証" }) === null);

  // Verify Guided tour skip button never wraps and Step 4 uses 公式原アーカイブ
  const skipBtn = mainView.getByTestId("guided-tour-skip-btn");
  assert.ok(skipBtn.className.includes("whitespace-nowrap"), "Skip button must stay single-line");
  assert.ok(skipBtn.className.includes("shrink-0"), "Skip button must not shrink");

  const nextBtn = () => mainView.getByTestId("guided-tour-next-btn");
  for (let step = 1; step <= 7; step += 1) {
    const bodyText = document.body.textContent || "";
    assert.equal(
      forbiddenJaLeaks.test(bodyText),
      false,
      `Japanese shell/tour step ${step} leaked Simplified Chinese`,
    );
    if (step === 4) {
      assert.ok(bodyText.includes("公式原アーカイブ"), "Tour step 4 must use 公式原アーカイブ");
    }
    if (step < 7) {
      fireEvent.click(nextBtn());
    }
  }
  cleanup();

  // Verify AboutEOStageModal & AdminBoundaryModal in Japanese separately so ModalOverlay aria-hidden never collides
  render(
    <I18nProvider>
      <AboutEOStageModal open onClose={() => {}} />
    </I18nProvider>,
  );
  assert.equal(
    forbiddenJaLeaks.test(document.body.textContent || ""),
    false,
    "AboutEOStageModal in ja leaked Simplified Chinese",
  );
  cleanup();

  render(
    <I18nProvider>
      <AdminBoundaryModal open onClose={() => {}} onSelectBoundary={async () => {}} />
    </I18nProvider>,
  );
  assert.equal(
    forbiddenJaLeaks.test(document.body.textContent || ""),
    false,
    "AdminBoundaryModal in ja leaked Simplified Chinese",
  );
  cleanup();
});

test("TaskArtifactsVerificationPanel renders zero CJK in English and zero Simplified Chinese in Japanese across empty and populated states", () => {
  const sampleTasks = [
    {
      task_id: "task-art-1",
      provider: "CDSE",
      dataset: "SENTINEL-1",
      title: "S1A_IW_SLC",
      status: "completed",
      done_bytes: 2048,
      total_bytes: 2048,
      items_count: 1,
      completed_items_count: 1,
      items_unit: "scenes",
      output_dir: "/tmp/eostage-outputs",
    },
    {
      task_id: "task-art-comp-1",
      auxiliary_kind: "AUX_POEORB",
      source_task_id: "task-art-1",
      provider: "CDSE",
      dataset: "SENTINEL-1",
      status: "completed",
      done_bytes: 512,
      total_bytes: 512,
    },
  ] as any[];

  for (const locale of ["en", "ja"] as const) {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
    const emptyView = render(
      <I18nProvider>
        <TaskArtifactsVerificationPanel tasks={[]} />
      </I18nProvider>,
    );
    const emptyText = emptyView.getByTestId("artifacts-verification-panel").textContent || "";
    if (locale === "en") {
      assert.ok(emptyText.includes("No delivered outputs yet"));
      assert.equal(/[\u4e00-\u9fff]/.test(emptyText), false, `English empty artifacts leaked CJK: ${emptyText}`);
    } else {
      assert.ok(emptyText.includes("成果物はまだありません"));
      assert.equal(/暂无交付成果/.test(emptyText), false, `Japanese empty artifacts leaked zh-CN: ${emptyText}`);
    }
    cleanup();

    const populatedView = render(
      <I18nProvider>
        <TaskArtifactsVerificationPanel tasks={sampleTasks} onOpenFolder={() => {}} onOpenTask={() => {}} />
      </I18nProvider>,
    );
    const popText = populatedView.getByTestId("artifacts-verification-panel").textContent || "";
    if (locale === "en") {
      assert.ok(popText.includes("Local files verified"));
      assert.ok(popText.includes("Open folder"));
      assert.equal(/[\u4e00-\u9fff]/.test(popText), false, `English artifacts card leaked CJK: ${popText}`);
    } else {
      assert.ok(popText.includes("ローカルファイル検証済み"));
      assert.ok(popText.includes("フォルダーを開く"));
      assert.equal(/暂无交付成果|本地文件已核验|伴随精轨|已完成|打开目录|查看任务|已落盘/.test(popText), false, `Japanese artifacts card leaked zh-CN: ${popText}`);
    }
    cleanup();
  }
});

test("PluginsAndSkillsPage renders Japanese UI without Simplified-Chinese leakage", async () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "ja");
  const view = render(
    <I18nProvider>
      <PluginsAndSkillsPage />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(view.getByText("プラグインとスキル"));
  });
  const text = view.container.textContent || "";
  assert.ok(text.includes("モジュールとスキル"));
  assert.ok(text.includes("MCP・外部ツール"));
  assert.equal(/作者：|内置脱水|远程导入|插件与技能|分析技能|扩展与工具连接/.test(text), false, `PluginsAndSkillsPage in ja leaked zh-CN: ${text.slice(0, 300)}`);

  const localizedBundled = localizeAgentSkillForDisplay(
    {
      id: "gee-assistant",
      name: "Google Earth Engine (GEE) 遥感科学检索与云端计算规程",
      description: "按 EOStage 原生 GEE 工具链执行",
      prompt: "...",
      isBuiltin: true,
      category: "core",
      badge: "官方",
      sourceLabel: "内置工作流",
      sharedComponentNote: "本地导入 SKILL.md 技能包",
    },
    "ja",
  );
  assert.equal(localizedBundled.name, "Google Earth Engine (GEE) カタログ検索・クラウド計算ガイド");
  assert.equal(localizedBundled.sharedComponentNote, "ローカル導入 SKILL.md スキルパッケージ");
});

test("SLC-BURST and independent companion AUX_POEORB cards render logical counts, orbit rows, and zero zh-CN leakage in EN and JA", async () => {
  const bIds = [
    "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B001-BURST",
    "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B002-BURST",
    "S1A_IW_SLC__1SDV_20261201T000000_IW1_VV_B003-BURST",
  ];
  const eofName = "S1A_OPER_AUX_POEORB_OPOD_20261221T080000_V20261130T225942_20261202T005942.EOF";
  const burstPageItems = bIds.flatMap((burstId, idx) => [
    {
      ordinal: idx * 2,
      item: {
        item_id: `burst-${idx}-tiff`,
        provider_id: "asf.catalog",
        display_name: `${idx + 1}.tiff`,
        acquisition_datetime: "2026-12-01T00:00:00Z",
        footprint_geojson: null,
        metadata: {
          dataset: "SLC-BURST",
          product_family: "BURST",
          source_item_id: `ASF::SLC-BURST::${burstId}`,
          asset_role: "primary",
          asset_basename: `${idx + 1}.tiff`,
          burst_asset_policy: "all",
        },
        payload: {},
        asset_access: null,
        execution_policy: null,
      },
      checked: true,
      status: "completed" as const,
      bytes_completed: 1_000,
      total_bytes: 1_000,
      source_total_bytes: 1_000,
      bytes_per_second: 0,
      attempt: 1,
      destination: `/downloads/${burstId}/${idx + 1}.tiff`,
      failure: null,
      finished_at: "2026-12-01T01:00:00Z",
      retryable: false,
      local_reuse: null,
      orbit_recheck: null,
    },
    {
      ordinal: idx * 2 + 1,
      item: {
        item_id: `burst-${idx}-xml`,
        provider_id: "asf.catalog",
        display_name: `${idx + 1}.xml`,
        acquisition_datetime: "2026-12-01T00:00:00Z",
        footprint_geojson: null,
        metadata: {
          dataset: "SLC-BURST",
          product_family: "BURST",
          source_item_id: `ASF::SLC-BURST::${burstId}`,
          asset_role: "metadata",
          asset_basename: `${idx + 1}.xml`,
          burst_asset_policy: "all",
        },
        payload: {},
        asset_access: null,
        execution_policy: null,
      },
      checked: true,
      status: "completed" as const,
      bytes_completed: 200,
      total_bytes: 200,
      source_total_bytes: 200,
      bytes_per_second: 0,
      attempt: 1,
      destination: `/downloads/${burstId}/${idx + 1}.xml`,
      failure: null,
      finished_at: "2026-12-01T01:00:00Z",
      retryable: false,
      local_reuse: null,
      orbit_recheck: null,
    },
  ]);

  const fixtureBridge = createBrowserFixtureDesktopShellBridge();
  registerTestDesktopShellBridge({
    ...fixtureBridge,
    kind: "tauri",
    application: {
      ...fixtureBridge.application,
      taskPage: async (req) => {
        if (req.task_id === "burst-task-1") {
          return {
            ok: true,
            page: {
              task_id: "burst-task-1",
              revision: req.expected_revision ?? 1,
              page_index: 0,
              page_size: 100,
              total_count: 6,
              source_total_bytes: 3_600,
              network_bytes_received: 3_600,
              items: burstPageItems,
            },
          };
        }
        return {
          ok: true,
          page: {
            task_id: "orbit-comp-1",
            revision: req.expected_revision ?? 1,
            page_index: 0,
            page_size: 100,
            total_count: 1,
            source_total_bytes: 4_096,
            network_bytes_received: 4_096,
            items: [
              {
                ordinal: 0,
                item: {
                  item_id: "orbit-item-1",
                  provider_id: "sentinel1.orbit",
                  display_name: eofName,
                  acquisition_datetime: "2026-12-01T00:00:00Z",
                  footprint_geojson: null,
                  metadata: { orbit_type: "POEORB" },
                  payload: {},
                  asset_access: null,
                  execution_policy: null,
                },
                checked: true,
                status: "completed" as const,
                bytes_completed: 4_096,
                total_bytes: 4_096,
                source_total_bytes: 4_096,
                bytes_per_second: 0,
                attempt: 1,
                destination: `/downloads/Sentinel_Orbit/AUX_POEORB/${eofName}`,
                failure: null,
                finished_at: "2026-12-01T01:05:00Z",
                retryable: false,
                local_reuse: null,
                orbit_recheck: null,
              },
            ],
          },
        };
      },
    } as never,
  });

  const burstTask: any = {
    task_id: "burst-task-1",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1",
    provider: "ASF",
    source_provider_id: "asf.catalog",
    dataset: "SLC-BURST",
    task_type: "sentinel1_slc_burst",
    status: "completed",
    done_bytes: 3_600,
    total_bytes: 3_600,
    items_count: 6,
    completed_items_count: 6,
    failed_items_count: 0,
    items_unit: "files",
    output_dir: "/downloads/burst",
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T01:00:00Z",
    card_summary: {
      schema_version: 1,
      is_burst_task: true,
      burst_logical_count: 3,
      burst_completed_count: 3,
      sar_modes: { values: ["IW"], total_unique_count: 1 },
      sar_subswaths: { values: ["IW1"], total_unique_count: 1 },
      sar_polarizations: { values: ["VV"], total_unique_count: 1 },
    },
  };
  const orbitTask: any = {
    task_id: "orbit-comp-1",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 精密轨道",
    provider: "CDSE",
    source_provider_id: "orbit.sentinel-1.poeorb.v1",
    dataset: "POEORB",
    auxiliary_kind: "AUX_POEORB",
    source_task_id: "burst-task-1",
    status: "completed",
    done_bytes: 4_096,
    total_bytes: 4_096,
    items_count: 1,
    completed_items_count: 1,
    failed_items_count: 0,
    items_unit: "files",
    output_dir: "/downloads/Sentinel_Orbit/AUX_POEORB",
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T01:05:00Z",
  };

  const rawOrbitScene = "IW1_111436-BURST::ASSET::IW1_111436-BURST:0.tiff";
  for (const [locale, title, prefix, count] of [
    ["zh-CN", "Sentinel-1 精密轨道", "轨道", "1/1 文件"],
    ["en", "Sentinel-1 Precise Orbit", "Orbit", "1/1 files"],
    ["ja", "Sentinel-1 精密軌道", "軌道", "1/1 ファイル"],
  ] as const) {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
    for (const legacy of [true, false]) {
      const task = {
        ...orbitTask, dataset: "SLC-BURST", name: "Sentinel-1", provider: "sentinel1.orbit",
        scene_ids: [rawOrbitScene],
        card_summary: {
          schema_version: 1, is_burst_task: legacy, burst_logical_count: legacy ? 1 : null,
          single_scene_name: legacy ? rawOrbitScene : eofName,
        },
      };
      const view = render(<I18nProvider><DownloadTaskRow task={task} compact={false} /></I18nProvider>);
      const text = view.container.textContent ?? "";
      assert.ok(text.includes(title), text);
      assert.equal(view.getAllByText(/^POEORB$/).length, 1);
      assert.ok(text.includes(count), text);
      assert.ok(text.includes(prefix + ": " + (legacy ? "IW1_111436-BURST" : eofName)), text);
      assert.doesNotMatch(text, /SLC-BURST|::ASSET::|0\.tiff|影像:|Scene:|シーン:/);
      cleanup();
    }
  }

  for (const locale of ["en", "ja"] as const) {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);

    // 1. Filter bar counts Sentinel-1 and companion precise orbit independently
    const barView = render(
      <I18nProvider>
        <DownloadFilterBar
          tasks={[burstTask, orbitTask]}
          selectedType="all"
          onSelectType={() => {}}
          selectedStatus="all"
          onSelectStatus={() => {}}
        />
      </I18nProvider>,
    );
    const barText = barView.container.textContent || "";
    if (locale === "en") {
      assert.ok(barText.includes("Precise Orbit"), `EN filter bar missing Precise Orbit: ${barText}`);
      assert.match(barView.getByTestId("download-status-filter-all").textContent ?? "", /All.*2/);
      assert.equal(/[\u4e00-\u9fff]/.test(barText), false, `EN filter bar leaked CJK: ${barText}`);
    } else {
      assert.ok(barText.includes("精密軌道"), `JA filter bar missing 精密軌道: ${barText}`);
      assert.equal(/精密轨道|全部|已完成|失败/.test(barText), false, `JA filter bar leaked zh-CN: ${barText}`);
    }
    cleanup();

    const running = render(
      <I18nProvider>
        <DownloadTaskRow compact={false} companions={[]} task={{
          ...burstTask, status: "running", total_bytes: 3600, done_bytes: 600, items_count: 6,
          completed_items_count: 1, bytes_per_second: 100, speed_formatted: "100 B/s",
        }} />
      </I18nProvider>,
    );
    const runningText = running.container.textContent ?? "";
    assert.match(runningText, locale === "en" ? /Estimating…/ : /計算中…/);
    assert.doesNotMatch(runningText, locale === "en" ? /[\u4e00-\u9fff]/ : /估算中|剩余|创建时间|目录|精密轨道/);
    cleanup();

    // 2. SLC-BURST card collapsed & expanded: logical 3/3 count + zero CJK/zh-CN leakage
    const burstView = render(
      <I18nProvider>
        <DownloadTaskRow task={burstTask} compact={false} companions={[]} />
      </I18nProvider>,
    );
    assert.equal(burstView.queryByTestId("task-companion-summary-pill"), null);
    const burstCollapsed = burstView.container.textContent || "";
    if (locale === "en") {
      assert.ok(burstCollapsed.includes("3/3 scenes"), `Expected 3/3 scenes collapsed in EN, got: ${burstCollapsed}`);
      assert.ok(burstCollapsed.includes("Created "), `Expected Created timestamp in EN, got: ${burstCollapsed}`);
      assert.ok(burstCollapsed.includes("Finished "), `Expected Finished timestamp in EN, got: ${burstCollapsed}`);
      assert.ok(burstCollapsed.includes("Directory "), `Expected Directory label in EN, got: ${burstCollapsed}`);
      assert.equal(/[\u4e00-\u9fff]/.test(burstCollapsed), false, `EN burst card leaked CJK: ${burstCollapsed}`);
    } else {
      assert.ok(burstCollapsed.includes("3/3 シーン"), `Expected 3/3 シーン collapsed in JA, got: ${burstCollapsed}`);
      assert.ok(burstCollapsed.includes("作成日時 "), `Expected 作成日時 in JA, got: ${burstCollapsed}`);
      assert.ok(burstCollapsed.includes("完了日時 "), `Expected 完了日時 in JA, got: ${burstCollapsed}`);
      assert.ok(burstCollapsed.includes("フォルダ "), `Expected フォルダ in JA, got: ${burstCollapsed}`);
      assert.equal(/创建时间|结束时间|目录|伴随精轨|精密轨道|删除此记录|置顶/.test(burstCollapsed), false, `JA burst card leaked zh-CN: ${burstCollapsed}`);
    }
    fireEvent.click(burstView.getByRole("button", { name: locale === "en" ? /Expand/i : /展開/ }));
    await waitFor(() => {
      assert.ok(burstView.getAllByTestId("burst-pair-badge").length === 3);
    });
    const burstExpanded = burstView.container.textContent || "";
    if (locale === "en") {
      assert.ok(burstExpanded.includes("3/3 scenes"), `Expected 3/3 scenes expanded in EN, got: ${burstExpanded}`);
      assert.equal(/[\u4e00-\u9fff]/.test(burstExpanded), false, `EN expanded burst card leaked CJK: ${burstExpanded}`);
    } else {
      assert.ok(burstExpanded.includes("3/3 シーン"), `Expected 3/3 シーン expanded in JA, got: ${burstExpanded}`);
      assert.equal(/创建时间|结束时间|目录|伴随精轨|精密轨道|取消此景|暂停此景|重试此景/.test(burstExpanded), false, `JA expanded burst card leaked zh-CN: ${burstExpanded}`);
    }
    cleanup();

    // 3. Independent companion AUX_POEORB card collapsed & expanded: clean title/badge, OrbitChildRow visible, zero leakage
    const orbitView = render(
      <I18nProvider>
        <DownloadTaskRow task={orbitTask} compact={false} independentOrbit />
      </I18nProvider>,
    );
    const orbitCollapsed = orbitView.container.textContent || "";
    if (locale === "en") {
      assert.ok(orbitCollapsed.includes("Sentinel-1 Precise Orbit"), `EN orbit title missing: ${orbitCollapsed}`);
      assert.equal(orbitView.getAllByText(/^POEORB$/).length, 1);
      assert.equal(/[\u4e00-\u9fff]/.test(orbitCollapsed), false, `EN orbit card leaked CJK: ${orbitCollapsed}`);
    } else {
      assert.ok(orbitCollapsed.includes("Sentinel-1 精密軌道"), `JA orbit title missing: ${orbitCollapsed}`);
      assert.equal(orbitView.getAllByText(/^POEORB$/).length, 1);
      assert.equal(/创建时间|结束时间|目录|伴随精轨|精密轨道|已下载/.test(orbitCollapsed), false, `JA orbit card leaked zh-CN: ${orbitCollapsed}`);
    }
    fireEvent.click(orbitView.getByRole("button", { name: locale === "en" ? /Expand/i : /展開/ }));
    await waitFor(() => {
      assert.ok(orbitView.queryByText("AUX_POEORB") !== null);
    });
    const orbitExpanded = orbitView.container.textContent || "";
    assert.ok(orbitExpanded.includes(eofName), `Expanded independent orbit card must show EOF filename inline: ${orbitExpanded}`);
    if (locale === "en") {
      assert.ok(orbitExpanded.includes("Downloaded"), `EN orbit row status missing: ${orbitExpanded}`);
      assert.equal(/[\u4e00-\u9fff]/.test(orbitExpanded), false, `EN expanded orbit card leaked CJK: ${orbitExpanded}`);
    } else {
      assert.ok(orbitExpanded.includes("ダウンロード済み"), `JA orbit row status missing: ${orbitExpanded}`);
      assert.equal(/创建时间|结束时间|目录|伴随精轨|精密轨道|已下载|待补|检查/.test(orbitExpanded), false, `JA expanded orbit card leaked zh-CN: ${orbitExpanded}`);
    }
    cleanup();
  }
});
