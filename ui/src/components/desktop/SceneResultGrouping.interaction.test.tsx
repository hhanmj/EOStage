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

import type { ApplicationTask, RowTaskState } from "@/shell/api/types";
import type { SortState } from "@/shell/api/resultListLogic";

test.afterEach(() => {
  cleanup();
});

function assertZeroCjkInDom(root: HTMLElement, contextLabel: string) {
  const cjk = /[\u4e00-\u9fff]/;
  const text = root.textContent ?? "";
  assert.equal(cjk.test(text), false, `${contextLabel}: leaked CJK in textContent: ${text}`);
  const elements = [root, ...Array.from(root.querySelectorAll("*"))];
  for (const el of elements) {
    for (const attr of ["title", "aria-label", "placeholder"]) {
      const val = el.getAttribute(attr);
      if (val) {
        assert.equal(cjk.test(val), false, `${contextLabel}: leaked CJK in ${attr}="${val}"`);
      }
    }
  }
}

test("SSOT structural anti-drift: Map Workbench and Agent Result List share grouping components", () => {
  const manualPath = path.resolve("src/components/desktop/ManualWorkbench.tsx");
  const agentDeckPath = path.resolve("src/components/desktop/agent/AgentMultiBatchResultsView.tsx");
  const agentWbPath = path.resolve("src/components/desktop/DesktopAgentWorkbench.tsx");
  const desktopWbPath = path.resolve("src/components/desktop/DesktopWorkbench.tsx");
  const mapLinkPath = path.resolve("src/shell/api/mapLinkLogic.ts");

  const manualSrc = fs.readFileSync(manualPath, "utf8");
  const agentDeckSrc = fs.readFileSync(agentDeckPath, "utf8");
  const agentWbSrc = fs.readFileSync(agentWbPath, "utf8");
  const desktopWbSrc = fs.readFileSync(desktopWbPath, "utf8");
  const mapLinkSrc = fs.readFileSync(mapLinkPath, "utf8");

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
  assert.ok(
    agentWbSrc.includes("activeSessionId || \"draft\""),
    "DesktopAgentWorkbench visibilityResetKey must bind to activeSessionId, not stale openSessionId"
  );
  assert.ok(
    agentWbSrc.includes("useState<SortState | null>(null)"),
    "DesktopAgentWorkbench must keep lifted sortState nullable so domain defaults apply on mount"
  );
  assert.ok(
    agentWbSrc.includes("agentGrouping.mapVisibleScenes.length > 0"),
    "btn-agent-fit-bounds must fit agentGrouping.mapVisibleScenes when non-empty"
  );
  assert.ok(
    desktopWbSrc.includes("if (!isRowSelectable(ws?.rowStates?.get(sceneId), owner.scene)) return;"),
    "DesktopWorkbench Agent single-row toggle must guard with isRowSelectable"
  );
  const opticalStackStart = mapLinkSrc.indexOf("function describeOpticalStack(");
  assert.ok(opticalStackStart > 0, "mapLinkLogic.ts must define describeOpticalStack");
  const opticalStackSlice = mapLinkSrc.slice(opticalStackStart, opticalStackStart + 600);
  assert.equal(
    opticalStackSlice.includes("MGRS 图幅"),
    false,
    "describeOpticalStack must use i18n instead of hardcoded MGRS 图幅"
  );
  assert.equal(
    opticalStackSlice.includes("WRS-2 条带"),
    false,
    "describeOpticalStack must use i18n instead of hardcoded WRS-2 条带"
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

test("Optical Frame mode headers and Agent toolbar emit zero CJK in en locale", () => {
  const s2Scene: SceneRow = {
    scene_id: "S2A_MSIL2A_20261201T030000_N0511_R032_T50SNA_20261201T050000",
    file_name: "S2A_MSIL2A_20261201T030000_N0511_R032_T50SNA_20261201T050000.SAFE",
    platform: "Sentinel-2A",
    product_type: "L2A",
    beam_mode: "",
    polarization: "",
    orbit_direction: "",
    relative_orbit: 32,
    path: null,
    frame: null,
    acquisition_datetime: "2026-12-01T03:00:00Z",
    absolute_orbit: null,
    has_url: true,
    file_size_remote: 800_000_000,
    native_metadata: { properties: { "eo:cloud_cover": 5.2, "sat:relative_orbit": 32 } },
  };
  const landsatScene: SceneRow = {
    scene_id: "LC08_L2SP_121034_20261202_20261205_02_T1",
    file_name: "LC08_L2SP_121034_20261202_20261205_02_T1",
    platform: "Landsat-8",
    product_type: "L2SP",
    beam_mode: "",
    polarization: "",
    orbit_direction: "",
    relative_orbit: null,
    path: null,
    frame: null,
    acquisition_datetime: "2026-12-02T02:30:00Z",
    absolute_orbit: null,
    has_url: true,
    file_size_remote: 950_000_000,
    native_metadata: { wrs_path: 121, wrs_row: 34, "eo:cloud_cover": 3.1 },
  };
  const batches: AgentSessionBatchEntry[] = [
    {
      batchId: "b-s2",
      resourceId: "science.sentinel-2.l2a.v1",
      revision: 1,
      totalCount: 1,
      scenes: [s2Scene],
      rowStates: new Map(),
      updatedAtMs: 1,
    },
    {
      batchId: "b-ls",
      resourceId: "science.landsat.c2-l2.v1",
      revision: 1,
      totalCount: 1,
      scenes: [landsatScene],
      rowStates: new Map(),
      updatedAtMs: 2,
    },
  ];
  const sampleTask: ApplicationTask = {
    task_id: "tk-en-1",
    name: "Optical Batch",
    dataset: "Sentinel-2 L2A",
    status: "running",
    revision: 1,
    total_items: 1,
    completed_items: 0,
    failed_items: 0,
    progress_percent: 45,
    output_dir: "",
  } as unknown as ApplicationTask;

  const view = render(
    <I18nProvider>
      <LocaleSwitcher />
      <AgentUnifiedResultsDeck
        scenes={[s2Scene, landsatScene]}
        totalCount={2}
        batches={batches}
        activeFilter="all"
        combinedCount={2}
        sessionTasks={[sampleTask]}
        onTaskAction={async () => {}}
        onOpenDownloadCenter={() => {}}
        onSelectFilter={() => {}}
        onOpenInMapWorkbench={() => {}}
        onToggleFullscreenDock={() => {}}
        onCollapseSplit={() => {}}
        checkedSceneIds={new Set()}
        creatingItemIds={new Set()}
      />
    </I18nProvider>
  );

  fireEvent.click(view.getByTestId("switch-locale-en"));
  fireEvent.click(view.getByTestId("grouping-mode-frame"));

  const deck = view.getByTestId("agent-unified-results-deck");
  assert.ok(/MGRS Tile T?50SNA/.test(deck.textContent ?? ""), `Expected MGRS Tile in: ${deck.textContent}`);
  assert.ok((deck.textContent ?? "").includes("WRS-2 Path/Row 121 / 034"), `Expected WRS-2 Path/Row in: ${deck.textContent}`);
  assertZeroCjkInDom(deck, "AgentUnifiedResultsDeck optical Frame mode (en)");
  // Also verify ja locale renders Japanese optical Frame headers
  fireEvent.click(view.getByTestId("switch-locale-ja"));
  assert.ok(/MGRS タイル T?50SNA/.test(deck.textContent ?? ""), `Expected Japanese MGRS Tile in: ${deck.textContent}`);
  assert.ok((deck.textContent ?? "").includes("WRS-2 パス/ロウ 121 / 034"), `Expected Japanese WRS-2 Path/Row in: ${deck.textContent}`);
  // Switch back to zh-CN so subsequent tests start at default locale
  fireEvent.click(view.getByTestId("switch-locale-zh-CN"));
  cleanup();
});

test("Group checkbox filters out completed/non-downloadable rows, toggles tri-state cleanly, and disables when 0 selectable", () => {
  const nonDownloadableScene: SceneRow = {
    ...SAR_SCENES[1],
    scene_id: "s1-t113-f19-locked",
    native_metadata: { downloadable: false },
  };
  const allScenes: SceneRow[] = [
    SAR_SCENES[0], // selectable
    SAR_SCENES[2], // selectable
    nonDownloadableScene, // disabled via downloadable: false
    SAR_SCENES[3], // completed in Track 40 (only row in group -> 0 selectable)
  ];
  const rowStates = new Map<string, RowTaskState>([
    [
      SAR_SCENES[3].scene_id,
      {
        item_id: SAR_SCENES[3].scene_id,
        task_status: "completed",
        task_id: "tk-done",
        progress_percent: 100,
      } as RowTaskState,
    ],
  ]);
  const batches: AgentSessionBatchEntry[] = [
    {
      batchId: "b-s1",
      resourceId: "sar.sentinel1.slc.v1",
      revision: 1,
      totalCount: allScenes.length,
      scenes: allScenes,
      rowStates,
      updatedAtMs: 1,
    },
  ];

  function MixedHarness() {
    const [checkedIds, setCheckedIds] = useState<Set<string>>(() => new Set());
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
        <div data-testid="probe-checked-ids">{Array.from(checkedIds).sort().join(",")}</div>
        <AgentUnifiedResultsDeck
          scenes={allScenes}
          totalCount={allScenes.length}
          batches={batches}
          activeFilter="b-s1"
          combinedCount={allScenes.length}
          rowStates={rowStates}
          onSelectFilter={() => {}}
          checkedSceneIds={checkedIds}
          onToggleCheckScene={toggleCheck}
          creatingItemIds={new Set()}
        />
      </>
    );
  }

  const view = render(
    <I18nProvider>
      <MixedHarness />
    </I18nProvider>
  );

  fireEvent.click(view.getByTestId("grouping-mode-track"));
  const trackGroups = groupScenesByMode(allScenes, "track", { sortByStackSize: true })!;
  const t113Key = trackGroups[0].key;
  const t40Key = trackGroups[1].key;

  const t113Checkbox = view.getByTestId(`group-select-checkbox-${t113Key}`) as HTMLButtonElement;
  const t40Checkbox = view.getByTestId(`group-select-checkbox-${t40Key}`) as HTMLButtonElement;

  assert.equal(t113Checkbox.disabled, false);
  assert.equal(t40Checkbox.disabled, true, "Track 40 has 0 selectable rows so checkbox must be disabled");

  // Click Track 113 checkbox -> selects only the 2 selectable rows (skips downloadable: false)
  fireEvent.click(t113Checkbox);
  assert.equal(
    view.getByTestId("probe-checked-ids").textContent,
    "s1-t113-f19-a,s1-t113-f20"
  );
  assert.equal(
    t113Checkbox.getAttribute("aria-checked"),
    "true",
    "tri-state reaches 'all' over selectable IDs"
  );

  // Click again -> cleanly unchecks the 2 selectable rows
  fireEvent.click(t113Checkbox);
  assert.equal(view.getByTestId("probe-checked-ids").textContent, "");
  assert.equal(t113Checkbox.getAttribute("aria-checked"), "false");
  cleanup();
});

test("visibilityResetKey resets active Solo and Collapse, and orphaned soloGroupKey cannot blank map footprints", () => {
  const otherTrackScenes: SceneRow[] = [
    {
      ...SAR_SCENES[3],
      scene_id: "s1-t99-f5",
      relative_orbit: 99,
      path: 99,
      frame: 5,
    },
  ];
  const batchesA: AgentSessionBatchEntry[] = [
    {
      batchId: "b-a",
      resourceId: "sar.sentinel1.slc.v1",
      revision: 1,
      totalCount: SAR_SCENES.length,
      scenes: SAR_SCENES,
      rowStates: new Map(),
      updatedAtMs: 1,
    },
  ];

  function ResetHarness() {
    const [resetKey, setResetKey] = useState("sess-a");
    const [activeScenes, setActiveScenes] = useState<SceneRow[]>(SAR_SCENES);
    const grouping = useSceneResultGrouping({
      scenes: activeScenes,
      supportsStackGrouping: true,
      supportsTrackGrouping: true,
      visibilityResetKey: resetKey,
    });
    return (
      <>
        <button type="button" data-testid="btn-switch-session" onClick={() => setResetKey("sess-b")}>
          switch
        </button>
        <button
          type="button"
          data-testid="btn-swap-scenes-same-key"
          onClick={() => setActiveScenes(otherTrackScenes)}
        >
          swap
        </button>
        <div data-testid="probe-map-visible-count">{grouping.mapVisibleScenes.length}</div>
        <div data-testid="probe-collapsed-count">{grouping.collapsedKeys.size}</div>
        <AgentUnifiedResultsDeck
          scenes={activeScenes}
          totalCount={activeScenes.length}
          batches={batchesA}
          activeFilter="b-a"
          combinedCount={activeScenes.length}
          onSelectFilter={() => {}}
          checkedSceneIds={new Set()}
          creatingItemIds={new Set()}
          grouping={grouping}
        />
      </>
    );
  }

  const view = render(
    <I18nProvider>
      <ResetHarness />
    </I18nProvider>
  );

  fireEvent.click(view.getByTestId("grouping-mode-track"));
  const trackGroups = groupScenesByMode(SAR_SCENES, "track", { sortByStackSize: true })!;
  const t113Key = trackGroups[0].key;

  // Activate Solo + Collapse
  fireEvent.click(view.getByTestId(`group-map-solo-${t113Key}`));
  fireEvent.click(view.getByTestId("toggle-all-stack-groups-btn"));
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "3");
  assert.equal(view.getByTestId("probe-collapsed-count").textContent, "2");

  // Changing visibilityResetKey clears BOTH Solo and Collapse
  fireEvent.click(view.getByTestId("btn-switch-session"));
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "4");
  assert.equal(view.getByTestId("probe-collapsed-count").textContent, "0");
  assert.equal(view.queryByTestId("map-hidden-groups-banner"), null);

  // Re-activate Solo on Track 113, then swap scenes under the SAME visibilityResetKey:
  // orphaned soloGroupKey must auto-clear and NEVER blank the map to 0 footprints
  fireEvent.click(view.getByTestId(`group-map-solo-${t113Key}`));
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "3");
  fireEvent.click(view.getByTestId("btn-swap-scenes-same-key"));
  assert.equal(view.getByTestId("probe-map-visible-count").textContent, "1");
  assert.equal(view.queryByTestId("map-hidden-groups-banner"), null);
  cleanup();
});

test("Controlled lifted sortState opens Keyhole archive with date ascending default and preserves user sort override across remounts", () => {
  const khOld: SceneRow = {
    scene_id: "DZB1211-500060L003001",
    file_name: "DZB1211-500060L003001",
    platform: "KH-9",
    product_type: "Digitized Film",
    beam_mode: "",
    polarization: "",
    orbit_direction: "",
    relative_orbit: null,
    path: null,
    frame: null,
    acquisition_datetime: "1972-06-15T00:00:00Z",
    absolute_orbit: null,
    has_url: true,
    file_size_remote: null,
  };
  const khNew: SceneRow = {
    ...khOld,
    scene_id: "DZB1211-500060L003002",
    file_name: "DZB1211-500060L003002",
    acquisition_datetime: "1978-11-20T00:00:00Z",
  };
  const khScenes = [khNew, khOld];
  const khBatches: AgentSessionBatchEntry[] = [
    {
      batchId: "b-kh",
      resourceId: "science.usgs.declass.v1",
      revision: 1,
      totalCount: 2,
      scenes: khScenes,
      rowStates: new Map(),
      updatedAtMs: 1,
    },
  ];
  const sarBatches: AgentSessionBatchEntry[] = [
    {
      batchId: "b-s1",
      resourceId: "sar.sentinel1.slc.v1",
      revision: 1,
      totalCount: SAR_SCENES.length,
      scenes: SAR_SCENES,
      rowStates: new Map(),
      updatedAtMs: 2,
    },
  ];

  function LiftedSortHarness() {
    const [sortState, setSortState] = useState<SortState | null>(null);
    const [dockOpen, setDockOpen] = useState(true);
    const [sessionId, setSessionId] = useState("sess-kh");
    const [domainMode, setDomainMode] = useState<"keyhole" | "sar">("keyhole");

    const activeBatches = domainMode === "keyhole" ? khBatches : sarBatches;
    const activeScenes = domainMode === "keyhole" ? khScenes : SAR_SCENES;
    const activeFilter = domainMode === "keyhole" ? "b-kh" : "b-s1";

    // Mirror DesktopAgentWorkbench reset key behavior
    const resetKey = `${sessionId}::${domainMode}`;
    const prevResetRef = React.useRef(resetKey);
    React.useEffect(() => {
      if (prevResetRef.current !== resetKey) {
        prevResetRef.current = resetKey;
        setSortState(null);
      }
    }, [resetKey]);

    return (
      <>
        <button type="button" data-testid="btn-toggle-dock" onClick={() => setDockOpen((v) => !v)}>
          toggle
        </button>
        <button type="button" data-testid="btn-switch-domain-sar" onClick={() => setDomainMode("sar")}>
          sar
        </button>
        <button type="button" data-testid="btn-switch-session-kh2" onClick={() => setSessionId("sess-kh-2")}>
          sess2
        </button>
        {dockOpen && (
          <AgentUnifiedResultsDeck
            scenes={activeScenes}
            totalCount={activeScenes.length}
            batches={activeBatches}
            activeFilter={activeFilter}
            combinedCount={activeScenes.length}
            onSelectFilter={() => {}}
            checkedSceneIds={new Set()}
            creatingItemIds={new Set()}
            sortState={sortState}
            onSortStateChange={setSortState}
          />
        )}
      </>
    );
  }

  const rowOrder = (container: HTMLElement) =>
    Array.from(container.querySelectorAll("[data-scene-id]")).map((el) => el.getAttribute("data-scene-id"));

  const view = render(
    <I18nProvider>
      <LiftedSortHarness />
    </I18nProvider>
  );

  // 1. Keyhole archive MUST open with date ascending (1972 before 1978)
  assert.deepEqual(rowOrder(view.container), ["DZB1211-500060L003001", "DZB1211-500060L003002"]);

  // 2. User flips date to descending (1978 before 1972)
  fireEvent.click(view.getByRole("button", { name: /日期/ }));
  assert.deepEqual(rowOrder(view.container), ["DZB1211-500060L003002", "DZB1211-500060L003001"]);

  // 3. Collapse (unmount) & re-expand (remount): user override MUST survive
  fireEvent.click(view.getByTestId("btn-toggle-dock"));
  assert.equal(view.queryByTestId("agent-unified-results-deck"), null);
  fireEvent.click(view.getByTestId("btn-toggle-dock"));
  assert.deepEqual(rowOrder(view.container), ["DZB1211-500060L003002", "DZB1211-500060L003001"]);

  // 4. Switching session resets lifted sortState back to Keyhole ascending default
  fireEvent.click(view.getByTestId("btn-switch-session-kh2"));
  assert.deepEqual(rowOrder(view.container), ["DZB1211-500060L003001", "DZB1211-500060L003002"]);

  // 5. Override Keyhole again, then switch domain to SAR: resets to SAR default (date descending)
  fireEvent.click(view.getByRole("button", { name: /日期/ }));
  assert.deepEqual(rowOrder(view.container), ["DZB1211-500060L003002", "DZB1211-500060L003001"]);
  fireEvent.click(view.getByTestId("btn-switch-domain-sar"));
  assert.equal(rowOrder(view.container)[0], "s1-t113-f20");
  cleanup();
});
