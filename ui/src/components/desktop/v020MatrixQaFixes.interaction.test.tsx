/**
 * v020MatrixQaFixes.interaction.test.tsx
 * Focused regression suite for EOStage v0.2.0 macOS 6-Dimension Matrix QA P1/P2
 * and Visual QA Round 1 fixes.
 */

import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { setCurrentLocale } from "../../i18n";
import { zhCN } from "../../i18n/locales/zh-CN";
import { en } from "../../i18n/locales/en";
import { ja } from "../../i18n/locales/ja";
import { WORKBENCH_LOCALE_TEXT } from "../../lib/manualWorkbenchLocale";
import {
  normalizeTaskDisplayName,
  normalizeTaskProviderLabel,
  taskDataChannelLabel,
} from "./downloadFilterLogic";
import {
  formatCleanSwipeLayerTitle,
  GeeLayerStackHud,
} from "./GeeLayerStackAndSwipe";
import { AgentComposerEyebrow } from "./agent/AgentComposerEyebrow";
import { DataSourceCatalogModal } from "./DataSourceCatalogModal";
import { AdminBoundaryModal } from "./AdminBoundaryModal";
import { GisLayerManagerPanel } from "../map/GisLayerManagerPanel";
import {
  resetMapLayerStoreForTest,
  syncDerivedMapLayers,
  type DerivedMapLayerInput,
} from "../../lib/mapLayerStore";
import { resetMapLayerRegistryForTest } from "../../lib/mapLayers/mapLayerRegistry";
import { CatalogResultRow } from "./CatalogResultRow";
import { InsarProcessingPage } from "./InsarProcessingPage";
import { setHyp3TestAdapter } from "../../shell/api/hyp3";
import type { CatalogScene, SourceDescriptor } from "../../shell/api/types";
import type { SteerItem } from "../../shell/api/workspaceComputeTypes";

test.afterEach(() => {
  cleanup();
  setCurrentLocale("zh-CN");
  setHyp3TestAdapter(null);
  resetMapLayerStoreForTest("manual");
  resetMapLayerRegistryForTest("manual");
});

const SAMPLE_BBOX = { west: 102, south: 29, east: 103, north: 30, crs: "EPSG:4326" as const };

test("P1-2: GisLayerManagerPanel labels non-DEM geodata overlays as Raster instead of stale DEM", () => {
  setCurrentLocale("zh-CN");
  const layers: DerivedMapLayerInput[] = [
    {
      id: "geodata:active",
      kind: "dem_geodata",
      group: "overlay",
      origin: "geodata",
      title: "COMET-LiCSAR 全球干涉图与相干图",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.88,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "COMET-LiCSAR", color: "#d97706" }] },
      source: { bbox: SAMPLE_BBOX, imageUrl: "data:image/png;base64,AA==" },
    },
    {
      id: "geodata:cop30",
      kind: "dem_geodata",
      group: "overlay",
      origin: "geodata",
      title: "Copernicus DEM GLO-30",
      persistence: "ephemeral",
      visible: true,
      opacity: 0.88,
      pinned: false,
      removable: true,
      reorderable: true,
      swipeEligible: true,
      status: "ready",
      capabilities: { flat: true, globe: true },
      legend: { items: [{ label: "Copernicus DEM GLO-30", color: "#d97706" }] },
      source: { bbox: SAMPLE_BBOX, imageUrl: "data:image/png;base64,AA==" },
    },
  ];
  syncDerivedMapLayers("manual", layers);

  const view = render(
    <GisLayerManagerPanel
      workspaceId="manual"
      open={true}
      onClose={() => {}}
      mapLayerKey="arcgisHillshade"
      onSelectBasemap={() => {}}
      labelLayerMode="img"
      onSelectLabelLayerMode={() => {}}
    />,
  );

  const licsarBadge = view.getByTestId("gis-layer-origin-badge-geodata:active");
  const demBadge = view.getByTestId("gis-layer-origin-badge-geodata:cop30");
  assert.equal(licsarBadge.textContent?.trim(), "栅格");
  assert.equal(demBadge.textContent?.trim(), "DEM");
});

test("P1-3: InsarProcessingPage does not claim unlimited credits when Earthdata is unconfigured", async () => {
  setCurrentLocale("zh-CN");
  setHyp3TestAdapter({
    getState: async () => ({
      earthdata_readiness: "missing",
      prefs: { deployment: "basic", default_output_dir: null },
      jobs: [],
      active_downloads: [],
    }),
  });

  const view = render(
    <InsarProcessingPage
      scenes={[
        {
          scene_id: "S1_040123_IW1_20250101T100000_VV_1234-BURST",
          file_name: "S1_040123_IW1_20250101T100000_VV_1234-BURST",
          dataset: "SENTINEL-1-BURST",
          provider: "ASF_CMR",
          acquisition_time: "2025-01-01T10:00:00Z",
          footprint_bbox: SAMPLE_BBOX,
          native_metadata: { path_number: 40, polarization: "VV" },
        } as unknown as CatalogScene,
      ]}
      onOpenAccountSettings={() => {}}
    />,
  );

  await waitFor(() => {
    const badge = view.getByTestId("hyp3-credits-badge");
    assert.equal(badge.textContent?.includes("不限额度"), false);
    assert.equal(badge.textContent?.includes("需配置账号"), true);
  });
});

test("P1-4: DataSourceCatalogModal renders sibling select/pin/compare buttons with zero nested buttons", () => {
  setCurrentLocale("zh-CN");
  const sources: SourceDescriptor[] = [
    {
      resource_id: "dem.cop30.v1",
      group_id: "dem",
      display_name_zh: "Copernicus DEM GLO-30",
      family: "dem",
      search_mode: "dem",
      filter_schema_id: null,
      filter_schema_revision: null,
      result_cap: 100,
      accounts: [],
      network_default: "direct",
      status: "available",
      availability: { ready: true, missing_accounts: [], disabled_reason: null },
      capabilities: [],
      filters: [],
    },
    {
      resource_id: "dem.nisar-dem.v1",
      group_id: "dem",
      display_name_zh: "NISAR 科学参考 DEM（椭球高 · 30米）",
      family: "dem",
      search_mode: "dem",
      filter_schema_id: null,
      filter_schema_revision: null,
      result_cap: 100,
      accounts: ["asf.earthdata"],
      network_default: "direct",
      status: "available",
      availability: { ready: false, missing_accounts: ["asf.earthdata"], disabled_reason: null },
      capabilities: [],
      filters: [],
    },
  ];

  const view = render(
    <DataSourceCatalogModal
      isOpen={true}
      onClose={() => {}}
      sources={sources}
      activeResourceId="dem.cop30.v1"
      onSelectSource={() => {}}
      onOpenAccountSettings={() => {}}
    />,
  );

  // Switch to DEM category
  fireEvent.click(view.getByText(/高程 DEM/));

  const nisarRow = view.container.querySelector('[data-resource-id="dem.nisar-dem.v1"]');
  assert.ok(nisarRow !== null);
  assert.equal(nisarRow.getAttribute("role"), null, "Outer card wrapper must not have role=button when containing sibling buttons");

  const selectBtn = view.getByTestId("catalog-select-btn-dem.nisar-dem.v1");
  const pinBtn = view.getByTestId("catalog-pin-btn-dem.nisar-dem.v1");
  assert.equal(selectBtn.contains(pinBtn), false, "Pin button must be a sibling, never nested inside the select button");

  // Clicking selectBtn selects NISAR DEM in the detail pane without toggling pin state
  assert.equal(pinBtn.getAttribute("aria-pressed"), "false");
  fireEvent.click(selectBtn);
  assert.equal(pinBtn.getAttribute("aria-pressed"), "false");
  assert.ok(view.container.querySelector("h3")?.textContent?.includes("NISAR"));
});

test("P2-5: COMET-LiCSAR provider label maps cleanly and strips internal hex hash from task display name", () => {
  assert.equal(normalizeTaskProviderLabel("comet_licsar"), "COMET-LiCSAR");
  assert.equal(taskDataChannelLabel("comet_licsar"), "COMET-LiCSAR");
  assert.equal(taskDataChannelLabel("COMET_LICSAR"), "COMET-LiCSAR");

  const cleaned = normalizeTaskDisplayName({
    name: "影像: LiCSAR_062D_05831_131313_bb31a0fdcaf1566eb22df28e8f_20240606_20240712.geo.cc.tif",
    dataset: "comet_licsar",
    provider: "comet_licsar",
  });
  assert.equal(cleaned.includes("bb31a0fdcaf1566eb22df28e8f"), false);
  assert.equal(cleaned.includes("062D_05831_131313"), true);
  assert.equal(cleaned.includes("20240606_20240712"), true);
});

test("P2-6 & Visual QA R2 Shot 07: deduplicated top-center swipe bar avoids Layer Stack occlusion and keeps full LiCSAR pair dates", () => {
  const leftClean = formatCleanSwipeLayerTitle("LiCSAR_062D_05831_131313_20240606_20240712_cc");
  const rightClean = formatCleanSwipeLayerTitle("LiCSAR_062D_05831_131313_20240618_20240712_cc");
  assert.notEqual(leftClean, rightClean);
  assert.equal(leftClean.includes("2024-06-06"), true);
  assert.equal(rightClean.includes("2024-06-18"), true);

  const leftLayer = {
    id: "preview:left",
    title: "LiCSAR_062D_05831_131313_20240606_20240712_cc",
    previewDataUrl: "data:image/png;base64,AA==",
    bbox: SAMPLE_BBOX,
  };
  const rightLayer = {
    id: "preview:right",
    title: "LiCSAR_062D_05831_131313_20240618_20240712_cc",
    previewDataUrl: "data:image/png;base64,AA==",
    bbox: SAMPLE_BBOX,
  };

  const view = render(
    <GeeLayerStackHud
      workspaceId="manual"
      swipeLeftLayer={leftLayer}
      swipeRightLayer={rightLayer}
      swipePosition={50}
      onClearSwipe={() => {}}
      suppressExpandedStack={true}
      hideFloatingStack={true}
    />,
  );

  // Redundant floating map-edge L/R pills are suppressed whenever the top-center swipe bar is active
  // so nothing can ever sit occluded behind an open Layer Stack drawer.
  assert.equal(view.queryByTestId("gee-swipe-left-badge") === null, true);
  assert.equal(view.queryByTestId("gee-swipe-right-badge") === null, true);
  assert.ok(view.queryByTestId("gee-swipe-divider") !== null);

  const statusBar = view.getByTestId("scene-swipe-status-bar");
  const statusCorridor = statusBar.parentElement as HTMLElement;
  assert.equal(statusCorridor.className.includes("top-3"), true);
  assert.equal(statusCorridor.className.includes("left-16"), true);
  assert.equal(statusBar.textContent?.includes("062D_05831 2024-06-06→07-12 (cc)"), true);
  assert.equal(statusBar.textContent?.includes("062D_05831 2024-06-18→07-12 (cc)"), true);
  const labelSpans = Array.from(statusBar.querySelectorAll("span[title]"));
  assert.equal(labelSpans.length, 2);
  for (const span of labelSpans) {
    assert.equal(span.className.includes("max-w-[340px]"), true);
  }

  // When an external top-right toolbar shifts the swipe bar down into the Layer Stack vertical zone,
  // its left bound must clear the 60px + 348px = 408px open Layer Stack drawer cleanly.
  view.rerender(
    <GeeLayerStackHud
      workspaceId="manual"
      swipeLeftLayer={leftLayer}
      swipeRightLayer={rightLayer}
      swipePosition={50}
      onClearSwipe={() => {}}
      suppressExpandedStack={true}
      hideFloatingStack={true}
      hasExternalTopRightToolbar={true}
    />,
  );
  const shiftedCorridor = view.getByTestId("scene-swipe-status-bar").parentElement as HTMLElement;
  assert.equal(shiftedCorridor.className.includes("top-24"), true);
  assert.equal(shiftedCorridor.className.includes("left-[420px]"), true);
});

test("Visual QA R2 Shot 05: SWOT CatalogResultRow renders LakeSP (Unassigned) without literal middot separators on wrapped lines", () => {
  setCurrentLocale("zh-CN");
  const swotScene: CatalogScene = {
    scene_id: "swot-1",
    file_name: "SWOT_L2_HR_LakeSP_Unassigned_060_549_AS_20261222T201503_20261222T202822_PID2_01.zip",
    dataset: "science.swot.l2-hr.hydrology.v1",
    provider: "NASA_PODAAC_CMR",
    platform: "SWOT",
    product_type: "LakeSP (Unassigned)",
    acquisition_datetime: "2026-12-22T20:15:03Z",
    file_size_remote: 66_584_576,
    footprint_bbox: SAMPLE_BBOX,
    native_metadata: {
      subproduct: "LakeSP",
      is_continental_pass: true,
      swot_subproduct: "LakeSP_Unassigned",
      swot_scale_kind: "continental_pass_vector",
    },
  } as unknown as CatalogScene;

  const view = render(
    <CatalogResultRow
      scene={swotScene}
      family="thematic"
      isChecked={false}
      isSelected={false}
      onToggleCheckScene={() => {}}
      onSelectScene={() => {}}
    />,
  );

  const primary = view.getByTestId("row-swot-meta-primary");
  const primaryText = (primary.textContent || "").trim();
  assert.equal(primaryText.includes("2026-12-22 20:15 UTC"), true);
  assert.equal(primaryText.includes("SWOT"), true);
  assert.equal(primaryText.includes("LakeSP (Unassigned)"), true);
  assert.equal(primaryText.includes("·"), false, `Expected no literal middots in wrapped SWOT primary row, got: ${primaryText}`);

  const secondary = view.getByTestId("row-swot-meta-secondary");
  const text = (secondary.textContent || "").trim();
  assert.equal(text.startsWith("·"), false, `Expected no leading middot, got: ${text}`);
  assert.equal(text.includes("·"), false, `Expected no literal middots in SWOT secondary row, got: ${text}`);
  assert.equal(text.includes("MB"), true);
  assert.ok(view.getByTestId("row-swot-scale-badge") !== null);
});

test("Visual QA P1 #5: AgentComposerEyebrow hides steer queue bar while paused awaiting user response", () => {
  setCurrentLocale("zh-CN");
  const steerItems: SteerItem[] = [
    {
      steer_id: "st-1",
      channel: "steer",
      text: "Check orbit direction",
      enqueued_at_ms: 1700000000000,
    },
  ];

  const view = render(
    <AgentComposerEyebrow
      hasBoundAoi={false}
      onOpenMap={() => {}}
      scenesCount={0}
      checkedCount={0}
      onOpenResults={() => {}}
      activeTaskCount={0}
      completedTaskCount={0}
      onOpenTasks={() => {}}
      queuedMessages={[]}
      onSteerQueued={() => {}}
      onEditQueued={() => {}}
      onRemoveQueued={() => {}}
      isRunning={false}
      awaitingUserResponse={true}
      steerQueue={steerItems}
      onEnqueueSteer={() => {}}
    />,
  );

  assert.ok(view.queryByTestId("agent-steer-queue-bar") === null);

  // When no longer awaiting user response and running, steer bar reappears
  view.rerender(
    <AgentComposerEyebrow
      hasBoundAoi={false}
      onOpenMap={() => {}}
      scenesCount={0}
      checkedCount={0}
      onOpenResults={() => {}}
      activeTaskCount={0}
      completedTaskCount={0}
      onOpenTasks={() => {}}
      queuedMessages={[]}
      onSteerQueued={() => {}}
      onEditQueued={() => {}}
      onRemoveQueued={() => {}}
      isRunning={true}
      awaitingUserResponse={false}
      steerQueue={steerItems}
      onEnqueueSteer={() => {}}
    />,
  );

  assert.ok(view.queryByTestId("agent-steer-queue-bar") !== null);
});

test("P2-8, P2-9, P2-11: Trilingual copy alignment and AdminBoundaryModal zero-match placeholder", async () => {
  // P2-8: 90-day boundary cache TTL across zh-CN / en / ja
  assert.equal(zhCN.settings.storage.cache.categories.admin_boundary_cache.description.includes("90 天"), true);
  assert.equal(zhCN.settings.storage.cache.categories.admin_boundary_cache.description.includes("30 天"), false);
  assert.equal(en.settings.storage.cache.categories.admin_boundary_cache.description.includes("90d"), true);
  assert.equal(ja.settings.storage.cache.categories.admin_boundary_cache.description.includes("90日"), true);

  // P2-9: Non-telemetry offline usage summary footer across zh-CN / en / ja
  assert.equal(zhCN.settings.usageStats.shareCardBrandFooter.includes("遥测"), false);
  assert.equal(zhCN.settings.usageStats.shareCardBrandFooter.includes("用量"), true);
  assert.equal(en.settings.usageStats.shareCardBrandFooter.includes("Telemetry"), false);
  assert.equal(en.settings.usageStats.shareCardBrandFooter.includes("Usage"), true);

  // P2-11: L2A spacing & HyP3 button label consistency
  assert.equal(WORKBENCH_LOCALE_TEXT["zh-CN"].sar.s2L2aTitle, "L2A 地表反射率");
  assert.equal(zhCN.panels.hyp3.stagedEmptyDesc.includes("HyP3 云端处理"), true);
  assert.equal(en.panels.hyp3.stagedEmptyDesc.includes("HyP3 Cloud"), true);
  assert.equal(ja.panels.hyp3.stagedEmptyDesc.includes("HyP3 クラウド処理"), true);

  // P2-11: AdminBoundaryModal hides empty-query prompt when zero-match error is displayed
  setCurrentLocale("zh-CN");
  const view = render(
    <AdminBoundaryModal
      open={true}
      onClose={() => {}}
      onSelectBoundary={() => {}}
      services={{
        search: async () => ({ ok: true, results: [] }),
        resolve: async (c) => c,
      }}
    />,
  );

  const input = view.getByPlaceholderText(zhCN.mapWorkbench.admin.placeholder);
  fireEvent.change(input, { target: { value: "不存在的火星区999" } });
  fireEvent.keyDown(input, { key: "Enter" });

  await waitFor(() => {
    assert.ok(view.queryByTestId("admin-modal-no-matches") !== null);
    assert.equal(
      view.getByTestId("admin-modal-candidates").textContent?.includes(zhCN.mapWorkbench.admin.empty),
      false,
    );
  });
});
