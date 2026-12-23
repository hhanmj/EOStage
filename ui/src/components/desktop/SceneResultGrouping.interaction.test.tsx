import "../../test-utils/setup-dom.ts";
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import React, { useState } from "react";
import { cleanup, fireEvent, render, within } from "@testing-library/react";
import { I18nProvider, useI18n } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import { groupScenesByMode } from "@/shell/api/resultGrouping";
import { useSceneResultGrouping } from "@/hooks/useSceneResultGrouping";
import { AgentUnifiedResultsDeck } from "./agent/AgentMultiBatchResultsView";
import type { AgentSessionBatchEntry } from "@/shell/api/agentSessionWorkspace";

const SAR_SCENES: SceneRow[] = [
  {
    scene_id: "s1-t113-f19-a",
    file_name: "S1A_IW_SLC__1SDV_20261201T100000_001.zip",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "ASCENDING",
    relative_orbit: 113,
    path: 113,
    frame: 19,
    acquisition_datetime: "2026-12-01T10:00:00Z",
    absolute_orbit: 56001,
    has_url: true,
    file_size_remote: 4_100_000_000,
    footprint_bbox: { west: 117.0, south: 31.5, east: 117.5, north: 32.0 },
  },
  {
    scene_id: "s1-t113-f19-b",
    file_name: "S1A_IW_SLC__1SDV_20261213T100000_002.zip",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "ASCENDING",
    relative_orbit: 113,
    path: 113,
    frame: 19,
    acquisition_datetime: "2026-12-13T10:00:00Z",
    absolute_orbit: 56176,
    has_url: true,
    file_size_remote: 4_200_000_000,
    footprint_bbox: { west: 117.0, south: 31.5, east: 117.5, north: 32.0 },
  },
  {
    scene_id: "s1-t113-f20",
    file_name: "S1A_IW_SLC__1SDV_20261213T100030_003.zip",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "ASCENDING",
    relative_orbit: 113,
    path: 113,
    frame: 20,
    acquisition_datetime: "2026-12-13T10:00:30Z",
    absolute_orbit: 56176,
    has_url: true,
    file_size_remote: 4_000_000_000,
    footprint_bbox: { west: 117.0, south: 32.0, east: 117.5, north: 32.5 },
  },
  {
    scene_id: "s1-t40-f10",
    file_name: "S1B_IW_SLC__1SDV_20261205T220000_004.zip",
    platform: "Sentinel-1B",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    orbit_direction: "DESCENDING",
    relative_orbit: 40,
    path: 40,
    frame: 10,
    acquisition_datetime: "2026-12-05T22:00:00Z",
    absolute_orbit: 56050,
    has_url: true,
    file_size_remote: 3_900_000_000,
    footprint_bbox: { west: 116.8, south: 31.4, east: 117.3, north: 31.9 },
  },
];

function LocaleSwitcher() {
  const { setLocale } = useI18n();
  return (
    <div>
      <button type="button" data-testid="switch-locale-zh-CN" onClick={() => setLocale("zh-CN")}>
        zh
      </button>
      <button type="button" data-testid="switch-locale-en" onClick={() => setLocale("en")}>
        en
      </button>
      <button type="button" data-testid="switch-locale-ja" onClick={() => setLocale("ja")}>
        ja
      </button>
    </div>
  );
}

test("SSOT structural anti-drift: Map Workbench and Agent Result List share grouping components", () => {
  const manualPath = path.resolve("src/components/desktop/ManualWorkbench.tsx");
  const agentDeckPath = path.resolve("src/components/desktop/agent/AgentMultiBatchResultsView.tsx");
  const agentWbPath = path.resolve("src/components/desktop/DesktopAgentWorkbench.tsx");

  const manualSrc = fs.readFileSync(manualPath, "utf8");
  const agentDeckSrc = fs.readFileSync(agentDeckPath, "utf8");
  const agentWbSrc = fs.readFileSync(agentWbPath, "utf8");

  for (const symbol of [
    "SceneGroupingDock",
    "SceneMapHiddenGroupsBanner",
    "SceneGroupedResultsList",
    "SceneSortButtons",
    "useSceneResultGrouping",
  ]) {
    assert.ok(manualSrc.includes(symbol), `ManualWorkbench must consume shared ${symbol}`);
    assert.ok(agentDeckSrc.includes(symbol), `AgentUnifiedResultsDeck must consume shared ${symbol}`);
  }

  assert.ok(
    agentWbSrc.includes("useSceneResultGrouping"),
    "DesktopAgentWorkbench must own shared useSceneResultGrouping for live map Eye/Solo sync"
  );
  assert.ok(
    agentWbSrc.includes("grouping={agentGrouping}"),
    "DesktopAgentWorkbench must pass controlled grouping state to AgentUnifiedResultsDeck"
  );

  for (const legacyToken of [
    "btn-agent-dock-stack-toggle",
    "agent-dock-stack-group",
    "agent-toggle-all-stack-groups-btn",
    "mapWorkbench.results.groupByFrame",
    "groupScenesByStack(",
  ]) {
    assert.equal(
      agentDeckSrc.includes(legacyToken),
      false,
      `AgentUnifiedResultsDeck must never regress to legacy ${legacyToken}`
    );
    assert.equal(
      agentWbSrc.includes(legacyToken),
      false,
      `DesktopAgentWorkbench must never regress to legacy ${legacyToken}`
    );
  }
  assert.equal(
    manualSrc.includes("groupScenesByStack("),
    false,
    "ManualWorkbench must go through useSceneResultGrouping, not call groupScenesByStack directly"
  );

  // Confirm zh-CN grouping copy strictly uses 「范围」 and never 「脚印」
  const zhMapWb = fs.readFileSync(path.resolve("src/i18n/locales/zh-CN/mapWorkbench.ts"), "utf8");
  assert.equal(zhMapWb.includes("脚印"), false, "zh-CN mapWorkbench copy must never use 脚印");
  assert.ok(zhMapWb.includes("范围"), "zh-CN mapWorkbench copy must use 范围");
});

test("AgentUnifiedResultsDeck switches cleanly across 平铺 / 同幅 / 同轨 matching Map Workbench counts, order, Eye/Solo map filter, and locales", () => {
  const batches: AgentSessionBatchEntry[] = [
    {
      batchId: "b-s1",
      resourceId: "sar.sentinel1.slc.v1",
      revision: 1,
      totalCount: SAR_SCENES.length,
      scenes: SAR_SCENES,
      rowStates: new Map(),
      updatedAtMs: 1,
    },
  ];

  function ControlledHarness() {
    const [checkedIds, setCheckedIds] = useState<Set<string>>(() => new Set());
    const grouping = useSceneResultGrouping({
      scenes: SAR_SCENES,
      supportsStackGrouping: true,
      supportsTrackGrouping: true,
      visibilityResetKey: "b-s1",
    });
    const toggleCheck = (id: string) => {
      setCheckedIds((prev) => {
        const next = new Set(prev);
        if (next.has(id)) next.delete(id);
        else next.add(id);
        return next;
      });
    };
    return (
      <>
        <LocaleSwitcher />
        <div data-testid="probe-map-visible-count">{grouping.mapVisibleScenes.length}</div>
        <AgentUnifiedResultsDeck
          scenes={SAR_SCENES}
          totalCount={SAR_SCENES.length}
          batches={batches}
          activeFilter="b-s1"
          combinedCount={SAR_SCENES.length}
          onSelectFilter={() => {}}
          checkedSceneIds={checkedIds}
          onToggleCheckScene={toggleCheck}
          creatingItemIds={new Set()}
          grouping={grouping}
        />
      </>
    );
  }

  const view = render(
    <I18nProvider>
      <ControlledHarness />
    </I18nProvider>
  );

  // 1. Default flat mode matches Map Workbench dock
  const dock = view.getByTestId("result-grouping-dock");
  const flatBtn = within(dock).getByTestId("grouping-mode-flat");
  const frameBtn = within(dock).getByTestId("grouping-mode-frame");
  const trackBtn = within(dock).getByTestId("grouping-mode-track");
  const collapseAllBtn = within(dock).getByTestId("toggle-all-stack-groups-btn") as HTMLButtonElement;

  assert.equal(flatBtn.textContent, "平铺");
  assert.equal(frameBtn.textContent, "同幅");
  assert.equal(trackBtn.textContent, "同轨");
  assert.equal(flatBtn.getAttribute("aria-pressed"), "true");
  assert.equal(collapseAllBtn.disabled, true);
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "4");
  assert.equal(view.container.querySelectorAll('[data-testid^="sar-stack-group-"]').length, 0);

  // 2. Same-frame mode matches groupScenesByMode counts & order
  fireEvent.click(frameBtn);
  assert.equal(frameBtn.getAttribute("aria-pressed"), "true");
  assert.equal(collapseAllBtn.disabled, false);

  const expectedFrameGroups = groupScenesByMode(SAR_SCENES, "frame", { sortByStackSize: true })!;
  const renderedFrameHeaders = Array.from(
    view.container.querySelectorAll('[data-testid^="sar-stack-group-"]')
  ) as HTMLElement[];
  assert.equal(renderedFrameHeaders.length, expectedFrameGroups.length);
  assert.deepEqual(
    renderedFrameHeaders.map((el) => el.getAttribute("data-testid")!.replace("sar-stack-group-", "")),
    expectedFrameGroups.map((g) => g.key)
  );

  // 3. Same-track mode matches groupScenesByMode counts & order (Track 113 merges F19+F20 -> 3 scenes)
  fireEvent.click(trackBtn);
  assert.equal(trackBtn.getAttribute("aria-pressed"), "true");

  const expectedTrackGroups = groupScenesByMode(SAR_SCENES, "track", { sortByStackSize: true })!;
  const renderedTrackHeaders = Array.from(
    view.container.querySelectorAll('[data-testid^="sar-stack-group-"]')
  ) as HTMLElement[];
  assert.equal(renderedTrackHeaders.length, expectedTrackGroups.length);
  assert.equal(renderedTrackHeaders.length, 2);
  const t113Key = expectedTrackGroups[0].key;
  const t40Key = expectedTrackGroups[1].key;
  assert.equal(
    renderedTrackHeaders[0].getAttribute("data-testid"),
    `sar-stack-group-${t113Key}`
  );
  assert.ok((renderedTrackHeaders[0].textContent ?? "").includes("3 景"));

  // Group checkbox selects all 3 scenes in Track 113
  const t113Checkbox = view.getByTestId(`group-select-checkbox-${t113Key}`);
  fireEvent.click(t113Checkbox);
  assert.equal(t113Checkbox.getAttribute("aria-checked"), "true");

  // Eye hides Track 113 extents (3 scenes) on map -> 1 remains visible, banner uses 「范围」
  fireEvent.click(view.getByTestId(`group-map-eye-${t113Key}`));
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "1");
  assert.equal(
    view.getByTestId(`sar-stack-group-${t113Key}`).getAttribute("data-map-hidden"),
    "true"
  );
  assert.ok(
    (view.getByTestId("map-hidden-groups-banner").textContent ?? "").includes("地图已隐藏 1 组范围")
  );
  assert.ok(view.container.querySelector('[data-scene-id="s1-t113-f19-a"]') !== null);

  // Restore all
  fireEvent.click(view.getByTestId("btn-restore-all-map-groups"));
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "4");
  assert.equal(view.queryByTestId("map-hidden-groups-banner"), null);

  // Solo isolates Track 113 (3 scenes visible, Track 40 hidden)
  fireEvent.click(view.getByTestId(`group-map-solo-${t113Key}`));
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "3");
  assert.equal(
    view.getByTestId(`sar-stack-group-${t113Key}`).getAttribute("data-map-solo"),
    "true"
  );
  assert.equal(
    view.getByTestId(`sar-stack-group-${t40Key}`).getAttribute("data-map-hidden"),
    "true"
  );

  // Collapse-all button collapses and re-expands all groups
  fireEvent.click(collapseAllBtn);
  assert.equal(view.container.querySelector('[data-scene-id="s1-t113-f19-a"]'), null);
  fireEvent.click(collapseAllBtn);
  assert.ok(view.container.querySelector('[data-scene-id="s1-t113-f19-a"]') !== null);

  // Locale parity: EN (zero CJK) & JA
  fireEvent.click(view.getByTestId("switch-locale-en"));
  assert.equal(flatBtn.textContent, "Flat");
  assert.equal(frameBtn.textContent, "Frame");
  assert.equal(trackBtn.textContent, "Track");
  assert.equal(
    /[\u4e00-\u9fff]/.test(view.getByTestId("map-hidden-groups-banner").textContent ?? ""),
    false
  );

  fireEvent.click(view.getByTestId("switch-locale-ja"));
  assert.equal(flatBtn.textContent, "フラット");
  assert.equal(frameBtn.textContent, "同フレーム");
  assert.equal(trackBtn.textContent, "同軌道");

  // Back to flat mode restores all rows without headers
  fireEvent.click(flatBtn);
  assert.equal(collapseAllBtn.disabled, true);
  assert.equal(view.container.querySelectorAll('[data-testid^="sar-stack-group-"]').length, 0);
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "4");
  cleanup();
});
