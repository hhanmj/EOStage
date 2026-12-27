import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import { registerHooks } from "node:module";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../../../lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../../test-utils/workbenchDesktopBridge";
import { clearAgentSessionWorkspaceCache } from "../../../shell/api/agentSessionWorkspace";
import type { Bbox, SceneRow } from "../../../lib/bridge";
import { AgentConfirmCard } from "../AgentConfirmCard";
import { AgentConclusionCard } from "../AgentConclusionCard";
import { AgentComposer } from "../AgentComposer";
import { AgentContextHud } from "../AgentContextHud";
import { AgentModelPicker } from "../AgentModelPicker";
import { SettingsModal } from "../../SettingsModal";
import { I18nProvider } from "../../../i18n";
import {
  getPerformanceAndUsagePrefs,
  getPerformanceOnlyPrefs,
  setPerformanceOnlyPrefs,
} from "../../../lib/performanceAndUsagePrefs";
import { buildSessionTaskCardLedger } from "./taskCardLedger";
import { MESSAGES } from "../../../i18n/locales";
import { REGISTERED_AGENT_TOOLS } from "../../../lib/agentRegisteredTools";
import {
  classifyStreamEvents,
  type StreamConfirmCardItem,
  type StreamConclusionItem,
  type StreamProgressCardItem,
} from "../../../shell/api/agentStreamLogic";
import { findTerminalProgressForPlan } from "../../../shell/api/agentConversationLogic";
import type { ApplicationTask } from "../../../shell/api/types";
import type { AgentChannelView, AgentStreamEvent } from "../../../lib/generated/v3-contracts";

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  if (typeof window.requestAnimationFrame === "undefined") {
    window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 16) as any;
  }
  if (typeof window.cancelAnimationFrame === "undefined") {
    window.cancelAnimationFrame = (id) => clearTimeout(id as any);
  }
}

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${fs.readFileSync(fileURLToPath(url), "utf8")}`;

const desktopModuleHooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopAgentWorkbench.tsx") ||
      url.endsWith("/WorkbenchMap.tsx")
    ) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), {
          loader: "tsx",
          format: "esm",
          jsx: "automatic",
        }).code,
      };
    }
    return nextLoad(url, context);
  },
});

const { DesktopAgentWorkbench } = await import("../DesktopAgentWorkbench");
const { WorkbenchMap } = await import("../../WorkbenchMap");
desktopModuleHooks.deregister();

test.afterEach(() => {
  cleanup();
});

const SAMPLE_TASK: ApplicationTask = {
  task_id: "task-overlay-polish-001",
  revision: 1,
  category: "scene_download",
  name: "Sentinel-1 IW SLC Batch",
  status: "running",
  done_bytes: 256 * 1024 * 1024,
  total_bytes: 1024 * 1024 * 1024,
};

function readWorkbenchSource(): string {
  return fs.readFileSync(
    path.resolve(process.cwd(), "src/components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8"
  );
}

test("(a) scroll-to-bottom button docks at composer top-right gutter with message list clearance and crisp right-edge timeline ticks", () => {
  const src = readWorkbenchSource();

  // Scroll-to-bottom button is docked outside the centered message text flow
  assert.match(src, /data-testid="agent-scroll-bottom-dock"/);
  assert.match(src, /data-position="composer-top-right"/);
  assert.match(src, /-top-10 right-4 z-20/);
  assert.equal(
    src.includes("bottom-3 left-1/2 -translate-x-1/2"),
    false,
    "scroll-to-bottom button must not float centered over message prose"
  );

  // Message stream container preserves generous bottom and right padding
  assert.match(src, /max-w-\[760px\] mx-auto pl-6 pr-8 pt-6 pb-16/);

  // Right-edge timeline ticks cap rendered anchors (.slice(-16)) and stay overflow-visible so right-full hover/focus labels are never clipped
  assert.match(src, /timelineAnchors[\s\S]*?\.slice\(-16\)/);
  assert.match(
    src,
    /data-testid="eo-timeline-ticks"[\s\S]*?right-2 top-1\/2 -translate-y-1\/2 z-10 flex max-h-\[calc\(100%-5\.5rem\)\] overflow-visible flex-col items-end gap-2 py-2\.5/
  );
  assert.match(src, /data-testid="eo-timeline-tick"[\s\S]*?hover:bg-sp-hover\/60/);
});

test("(b) split-map moves locate-extent and sync-to-workbench actions into top toolbar with coordinated z-index and i18n", () => {
  const src = readWorkbenchSource();

  // Split-map top action strip holds fit-bounds & sync-to-workbench buttons strictly below map-layers-popover backdrop (z-[640])
  assert.match(src, /data-testid="agent-map-top-toolbar"/);
  assert.match(src, /data-testid="agent-map-top-toolbar"[\s\S]*?top-12 right-3 z-\[635\]/);
  assert.match(src, /data-testid="agent-map-top-toolbar"[\s\S]*?data-testid="btn-agent-fit-bounds"/);
  assert.match(src, /data-testid="agent-map-top-toolbar"[\s\S]*?data-testid="btn-sync-agent-to-workbench"/);
  assert.match(src, /t\("agent\.workbench\.syncToMapWorkbench"\)/);
  assert.match(src, /t\("agent\.workbench\.mapProvenanceLayers"/);
  assert.match(src, /t\("agent\.workbench\.mapProvenanceStudyArea"\)/);

  // Agent split-map WorkbenchMap coordinates external top-right toolbar and drops stale verticalTopRightControls/topControls
  const mapBlockMatch = src.match(/<WorkbenchMap[\s\S]*?key="agent-map-unified"[\s\S]*?\/>/);
  assert.ok(mapBlockMatch, "agent-map-unified WorkbenchMap block must exist");
  assert.equal(
    mapBlockMatch[0].includes("topControls="),
    false,
    "agent-map-unified must not pass action pills into bottom-left dock via topControls"
  );
  assert.equal(
    mapBlockMatch[0].includes("verticalTopRightControls"),
    false,
    "agent-map-unified must not pass stale verticalTopRightControls"
  );
  assert.ok(
    mapBlockMatch[0].includes("hasExternalTopRightToolbar="),
    "agent-map-unified must pass hasExternalTopRightToolbar to shift internal map overlays cleanly"
  );
});

test("(c) AgentModelPicker widens model name container to 220px-260px with clean ellipsis and full model tooltip", async () => {
  const longPreviewModel = "neohorse-1.5-flash-preview";
  const secondPreviewModel = "xing4.1-preview";
  const channel: AgentChannelView = {
    id: "channel-preview",
    name: "Preview Channel",
    provider: "openai_compat",
    model: longPreviewModel,
    models: [
      { id: longPreviewModel, name: longPreviewModel },
      { id: secondPreviewModel, name: secondPreviewModel },
    ],
    is_default: true,
    enabled: true,
    key_ready: true,
  } as unknown as AgentChannelView;

  const compactView = render(
    <AgentModelPicker
      channels={[channel]}
      sessionId="overlay-polish-compact"
      ready={true}
      compact={true}
    />
  );

  const compactTrigger = compactView.getByTestId("agent-model-picker-trigger");
  const compactContainerClass = compactTrigger.parentElement?.className || "";
  assert.ok(compactContainerClass.includes("min-w-[96px]"));
  assert.ok(compactContainerClass.includes("max-w-[220px]"));
  assert.ok(compactContainerClass.includes("max-w-[260px]"));
  assert.equal(compactContainerClass.includes("max-w-[104px]"), false);

  const compactLabel = compactView.getByTestId("agent-model-picker-label");
  assert.equal(compactLabel.textContent, longPreviewModel);
  assert.ok(compactLabel.className.includes("truncate"));
  assert.equal(compactLabel.getAttribute("title"), longPreviewModel);
  assert.ok((compactTrigger.getAttribute("title") || "").includes(longPreviewModel));

  // Switch to second model and verify full tooltip updates cleanly
  fireEvent.click(compactTrigger);
  fireEvent.click(compactView.getByRole("menuitemradio", { name: secondPreviewModel }));
  const updatedLabel = compactView.getByTestId("agent-model-picker-label");
  assert.equal(updatedLabel.textContent, secondPreviewModel);
  assert.equal(updatedLabel.getAttribute("title"), secondPreviewModel);
  assert.ok((compactView.getByTestId("agent-model-picker-trigger").getAttribute("title") || "").includes(secondPreviewModel));
});

test("(d) same-task_id AgentTaskCard deduplicates across confirm card + subsequent assistant reply even across runs or partial plan maps", () => {
  const crossRunEvents: AgentStreamEvent[] = [
    {
      seq: 1,
      kind: "confirm_card",
      payload: {
        run_id: "run-confirm-1",
        plan_id: "plan-confirm-1",
        auto_executed: false,
        snapshot: {
          source: "cdse",
          result_count: 2,
          estimated_bytes: 1024 * 1024 * 1024,
          output_dir: "/tmp/eostage",
          range: { start: "2026-01-01", end: "2026-02-01" },
        },
      },
    },
    {
      seq: 2,
      kind: "progress_card",
      payload: {
        run_id: "run-confirm-1",
        plan_id: "plan-confirm-1",
        code: "plan_approved",
        status: "approved",
        created_task_ids: ["task-overlay-polish-001"],
      },
    },
    {
      seq: 3,
      kind: "conclusion",
      payload: {
        run_id: "run-reply-2",
        text: "下载任务已启动，可在任务卡片中查看实时进度。",
        claims: [
          {
            statement: "任务已创建",
            verified: true,
            refs: [{ kind: "task", id: " task-overlay-polish-001 ", label: "Sentinel-1 IW SLC Batch" }],
          },
        ],
      },
    },
  ] as unknown as AgentStreamEvent[];

  const items = classifyStreamEvents(crossRunEvents);
  const confirmIdx = items.findIndex((i) => i.kind === "confirm_card");
  const conclusionIdx = items.findIndex((i) => i.kind === "conclusion");
  const confirmItem = items[confirmIdx] as StreamConfirmCardItem;
  const conclusionItem = items[conclusionIdx] as StreamConclusionItem;
  const progressItem = findTerminalProgressForPlan(
    items.slice(confirmIdx + 1),
    confirmItem.plan_id
  ) as StreamProgressCardItem | null;

  // Even if createdTaskIdsByPlan is empty, ledger merges subsequentProgress.created_task_ids
  const ledger = buildSessionTaskCardLedger(items, new Map(), {
    knownTaskIds: new Set(["task-overlay-polish-001"]),
  });

  const view = render(
    <div>
      <AgentConfirmCard
        item={confirmItem}
        subsequentProgress={progressItem}
        createdTaskIds={[]}
        suppressedTaskIds={ledger.suppressedTaskIdsByConfirmIdx.get(confirmIdx)}
        agentTasks={[SAMPLE_TASK]}
      />
      <AgentConclusionCard
        item={conclusionItem}
        suppressedTaskIds={ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx)}
        agentTasks={[SAMPLE_TASK]}
      />
    </div>
  );

  assert.equal(
    view.getAllByLabelText("任务卡").length,
    1,
    "visible thread must mount exactly 1 AgentTaskCard per task_id"
  );
  assert.ok(
    ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx)?.has("task-overlay-polish-001"),
    "subsequent conclusion card must suppress task_id already owned by confirm card"
  );
});

test("(d2) AgentConclusionCard owning a whitespace-padded task ref renders exactly 1 visible AgentTaskCard (no zero-card blackhole)", () => {
  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      kind: "confirm_card",
      payload: {
        run_id: "run-pending-1",
        plan_id: "plan-pending-1",
        auto_executed: false,
        snapshot: {
          source: "cdse",
          result_count: 1,
          estimated_bytes: 512 * 1024 * 1024,
          output_dir: "/tmp/eostage",
          range: { start: "2026-01-01", end: "2026-02-01" },
        },
      },
    },
    {
      seq: 2,
      kind: "conclusion",
      payload: {
        run_id: "run-pending-1",
        text: "已有后台任务在运行中。",
        claims: [
          {
            statement: "后台任务正在下载",
            verified: true,
            refs: [{ kind: "task", id: "  task-overlay-polish-001  ", label: "task-overlay-polish-001" }],
          },
        ],
      },
    },
  ] as unknown as AgentStreamEvent[];

  const items = classifyStreamEvents(events);
  const confirmIdx = items.findIndex((i) => i.kind === "confirm_card");
  const conclusionIdx = items.findIndex((i) => i.kind === "conclusion");
  const confirmItem = items[confirmIdx] as StreamConfirmCardItem;
  const conclusionItem = items[conclusionIdx] as StreamConclusionItem;

  const ledger = buildSessionTaskCardLedger(items, new Map(), {
    knownTaskIds: new Set(["task-overlay-polish-001"]),
  });

  const view = render(
    <div>
      <AgentConfirmCard
        item={confirmItem}
        subsequentProgress={null}
        createdTaskIds={[]}
        suppressedTaskIds={ledger.suppressedTaskIdsByConfirmIdx.get(confirmIdx)}
        agentTasks={[SAMPLE_TASK]}
      />
      <AgentConclusionCard
        item={conclusionItem}
        suppressedTaskIds={ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx)}
        agentTasks={[SAMPLE_TASK]}
      />
    </div>
  );

  assert.equal(
    view.getAllByLabelText("任务卡").length,
    1,
    "conclusion card owning a whitespace-padded task ref must still render 1 visible AgentTaskCard"
  );
  assert.equal(
    ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx)?.has("task-overlay-polish-001") ?? false,
    false,
    "pending confirm card must not steal ownership from conclusion card"
  );
});

test("(e) zero banned footprint wording regression across Agent UI locales, panels.map, and tool metadata", () => {
  const zhAgentSerialized = JSON.stringify(MESSAGES["zh-CN"].agent);
  assert.equal(/脚印|足迹/.test(zhAgentSerialized), false, "zh-CN agent locale must not contain 足迹/脚印");

  const zhPanelsMapSerialized = JSON.stringify(MESSAGES["zh-CN"].panels.map);
  assert.equal(/脚印|足迹/.test(zhPanelsMapSerialized), false, "zh-CN panels.map must not contain 足迹/脚印");

  const toolsSerialized = JSON.stringify(REGISTERED_AGENT_TOOLS);
  assert.equal(/脚印|足迹/.test(toolsSerialized), false, "REGISTERED_AGENT_TOOLS must not contain 足迹/脚印");

  const syncedLegend = MESSAGES["zh-CN"].panels.map.layerManagerLegendAgentSynced;
  assert.equal(/脚印|足迹/.test(syncedLegend), false, "layerManagerLegendAgentSynced must use 范围 instead of 足迹");
  assert.ok(syncedLegend.includes("范围"));
});

test("(f) compact-only HUD removes pro mode + Settings toggle, coerces legacy localStorage pro safely, and keeps narrow composer right cluster flex-nowrap", () => {
  // 1. Legacy "pro" values persisted in localStorage silently coerce to "minimal" without throwing
  window.localStorage.setItem("eo-hud-mode", "pro");
  window.localStorage.setItem("eostage.performanceUsage.v1", JSON.stringify({ hudMode: "pro" }));
  window.localStorage.setItem("eostage.perfUsagePrefs.v1", JSON.stringify({ hudMode: "pro" }));
  assert.equal(getPerformanceAndUsagePrefs().hudMode, "minimal");
  assert.equal(getPerformanceOnlyPrefs().hudMode, "minimal");
  setPerformanceOnlyPrefs({ hudMode: "pro" as any });
  assert.equal(getPerformanceOnlyPrefs().hudMode, "minimal");

  // 2. AgentContextHud renders ONLY minimal circular context ring; hover/click opens full breakdown without mode switcher
  const hudView = render(
    <I18nProvider>
      <AgentContextHud
        modelLabel="neohorse-1.5-flash-preview"
        runs={[
          {
            run_id: "run-compact-only-1",
            status: "completed",
            started_at: "2026-12-27T00:00:00Z",
            ended_at: "2026-12-27T00:00:03Z",
            usage_total: { prompt: 48200, completion: 1200, total: 49400 },
          },
        ]}
        events={[]}
      />
    </I18nProvider>
  );
  assert.equal(hudView.getByTestId("agent-context-hud").getAttribute("data-hud-mode"), "minimal");
  assert.equal(hudView.queryByTestId("pulse-pill-activity"), null);
  assert.equal(hudView.queryByTestId("pulse-pill-usage"), null);
  const ringBtn = hudView.getByTestId("pulse-pill-context");
  assert.equal((ringBtn.textContent || "").trim(), "");
  assert.equal((ringBtn.getAttribute("title") || "").includes("右键"), false);

  fireEvent.contextMenu(ringBtn);
  assert.equal(hudView.queryByTestId("pulse-pill-activity"), null);
  assert.equal(hudView.queryByTestId("pulse-pill-usage"), null);

  fireEvent.mouseEnter(ringBtn);
  const popover = hudView.getByTestId("pulse-panel-context");
  assert.ok((popover.textContent || "").includes("上下文容量"));
  assert.equal(hudView.queryByTestId("pulse-mode-toggle"), null);
  assert.equal(hudView.queryByTestId("pulse-mode-btn-pro"), null);
  cleanup();

  // 3. SettingsModal General tab removes the Performance & Usage section completely (zero empty shell)
  const settingsView = render(
    <I18nProvider>
      <SettingsModal open={true} onClose={() => {}} />
    </I18nProvider>
  );
  assert.equal(settingsView.queryByTestId("performance-usage-settings-tab"), null);
  assert.equal(settingsView.queryByTestId("perf-hud-mode-pro"), null);
  assert.equal((settingsView.container.textContent || "").includes("设置底栏监控展示方式"), false);
  cleanup();

  // 4. Narrow-split AgentComposer right cluster stays flex-nowrap + min-w-0 so [↑] never drops onto an orphan Row 3
  const channel: AgentChannelView = {
    id: "channel-narrow",
    name: "Narrow Channel",
    provider: "openai_compat",
    model: "neohorse-1.5-flash-preview",
    models: [{ id: "neohorse-1.5-flash-preview", name: "neohorse-1.5-flash-preview", is_free: true }],
    is_default: true,
    enabled: true,
    key_ready: true,
  } as unknown as AgentChannelView;

  const composerView = render(
    <I18nProvider>
      <AgentComposer
        compact={true}
        value="test"
        onInputChange={() => {}}
        onSubmit={() => {}}
        channelReadiness={{ ready: true, disabled: false, reason_zh: null }}
        channels={[channel]}
        sessionId="narrow-split-composer"
        contextRuns={[]}
        contextEvents={[]}
        permissionView={null}
        permissionStatus="ready"
        onPermissionSelect={() => {}}
        onPermissionSetGlobal={() => {}}
      />
    </I18nProvider>
  );
  const rightCluster = composerView.getByTestId("agent-composer-right-cluster");
  assert.ok(rightCluster.className.includes("flex-nowrap"));
  assert.ok(rightCluster.className.includes("min-w-0"));
  assert.equal(rightCluster.className.includes("flex-wrap"), false);
  assert.ok(rightCluster.contains(composerView.getByTestId("pulse-pill-context")));
  assert.ok(rightCluster.contains(composerView.getByTestId("agent-model-picker-trigger")));
  assert.ok(rightCluster.contains(composerView.getByTestId("agent-send-btn")));
  assert.equal(composerView.queryByTestId("pulse-pill-activity"), null);
  assert.equal(composerView.queryByTestId("pulse-pill-usage"), null);
});

test("(g) split-map bottom dock capsule uses asymmetric legend/globe clearance, hides during AOI vertex editing, and drops redundant downloading text", () => {
  const src = readWorkbenchSource();
  const mapSrc = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/WorkbenchMap.tsx"),
    "utf8"
  );

  // Safe non-overlapping slot sits cleanly above bottom-3 (h-7 = 40px) with >= 8px clearance (bottom-12 = 48px),
  // asymmetric left clearance (pl-[176px] clearing closed map-dock-legend up to 168px + 8px gap),
  // and mode-aware right clearance (pr-4 in 2D, pr-14 in 3D clearing globe-camera-dock)
  assert.match(
    src,
    /effectiveScenes\.length > 0 && dockMode === "collapsed" && !splitMapEditingVertices[\s\S]*?data-testid="agent-map-bottom-dock-slot"[\s\S]*?pointer-events-none absolute inset-x-0 bottom-12 z-\[635\] flex justify-center pl-\[176px\][\s\S]*?splitMapGlobeMode \? "pr-14" : "pr-4"/
  );
  assert.equal(
    /data-testid="agent-map-bottom-dock-slot"[\s\S]{0,200}\bpx-24\b/.test(src),
    false,
    "agent-map-bottom-dock-slot must not use symmetric px-24 which collides with map-dock-legend on narrow splits"
  );
  assert.match(
    src,
    /data-testid="agent-map-bottom-dock"[\s\S]*?pointer-events-auto flex min-w-0 max-w-full items-center gap-2 rounded-full border border-sp-line bg-sp-surface\/95/
  );
  assert.match(src, /onEditingVerticesChange=\{setSplitMapEditingVertices\}/);
  assert.match(mapSrc, /onEditingVerticesChange\?: \(editing: boolean\) => void;/);
  // Old overlapping bottom-8 anchor & redundant downloading pill are gone
  assert.equal(
    /data-testid="agent-map-bottom-dock"[\s\S]{0,160}bottom-8/.test(src),
    false,
    "agent-map-bottom-dock must not use bottom-8 which overlaps bottom-3 coordinate/scale bars"
  );
  assert.equal(
    src.includes("activeDownloadingBadge"),
    false,
    "split-map bottom capsule must not render redundant activeDownloadingBadge text"
  );
  assert.equal(
    MESSAGES["zh-CN"].agent.multiBatch.expandSplitList,
    "展开清单"
  );
});

test("(h) split-map bottom dock switches 2D/3D right inset dynamically, hides while AOI vertex editing is active, and cleans up editing state on unmount", async () => {
  clearAgentSessionWorkspaceCache();
  registerTestDesktopShellBridge(createWorkbenchTestDesktopShellBridge());

  const testAoi: Bbox = {
    west: 117.0,
    south: 31.5,
    east: 117.6,
    north: 32.1,
    crs: "EPSG:4326",
  };
  const testScenes: SceneRow[] = [
    {
      scene_id: "S1A_IW_SLC__1SDV_20260101T000000_OVERLAY_TEST",
      source: "asf",
      product_type: "SLC",
      acquisition_time: "2026-01-01T00:00:00Z",
      bbox: testAoi,
    } as SceneRow,
  ];

  try {
    // 1. Controlled 2D -> 3D -> 2D clearance switch + real AOI vertex editing suppression
    const view = render(
      <I18nProvider>
        <DesktopAgentWorkbench
          openSessionId="sess-overlay-dock-clearance"
          workbenchAoi={testAoi}
          aoiLabel="Test AOI"
          scenes={testScenes}
          batchTotalCount={1}
          panelOpen={true}
          mapGlobeMode={false}
        />
      </I18nProvider>
    );

    const slot2d = await waitFor(() => view.getByTestId("agent-map-bottom-dock-slot"));
    assert.ok(slot2d.className.includes("pl-[176px]"));
    assert.ok(slot2d.className.includes("pr-4"));
    assert.equal(slot2d.className.includes("pr-14"), false);
    assert.equal(slot2d.className.includes("px-24"), false);
    const capsule = view.getByTestId("agent-map-bottom-dock");
    assert.ok(capsule.className.includes("min-w-0"));
    assert.ok(capsule.className.includes("max-w-full"));

    // Switch split map into 3D globe mode -> right inset widens to pr-14 clearing globe-camera-dock
    view.rerender(
      <I18nProvider>
        <DesktopAgentWorkbench
          openSessionId="sess-overlay-dock-clearance"
          workbenchAoi={testAoi}
          aoiLabel="Test AOI"
          scenes={testScenes}
          batchTotalCount={1}
          panelOpen={true}
          mapGlobeMode={true}
        />
      </I18nProvider>
    );
    const slot3d = await waitFor(() => view.getByTestId("agent-map-bottom-dock-slot"));
    assert.ok(slot3d.className.includes("pl-[176px]"));
    assert.ok(slot3d.className.includes("pr-14"));
    assert.equal(slot3d.className.includes("pr-4"), false);
    assert.ok(view.getByTestId("globe-camera-dock"));

    // Enter AOI vertex editing via layer panel -> aoi-vertex-edit-bar appears and bottom dock slot hides
    fireEvent.click(view.getByTestId("map-tool-btn-layers"));
    fireEvent.click(await view.findByTestId("gis-layer-aoi-edit-vertices-btn"));
    await waitFor(() => {
      assert.ok(view.getByTestId("aoi-vertex-edit-bar"));
      assert.equal(view.queryByTestId("agent-map-bottom-dock-slot"), null);
    });

    // Finish vertex editing -> edit bar closes and bottom dock slot reappears cleanly
    fireEvent.click(view.getByTestId("aoi-vertex-edit-done-btn"));
    await waitFor(() => {
      assert.equal(view.queryByTestId("aoi-vertex-edit-bar"), null);
      assert.ok(view.getByTestId("agent-map-bottom-dock-slot"));
    });
    cleanup();

    // 2. Uncontrolled 2D/3D toggle inside DesktopAgentWorkbench updates slot right clearance
    const uncontrolledView = render(
      <I18nProvider>
        <DesktopAgentWorkbench
          openSessionId="sess-overlay-dock-uncontrolled"
          workbenchAoi={testAoi}
          aoiLabel="Test AOI"
          scenes={testScenes}
          batchTotalCount={1}
          panelOpen={true}
        />
      </I18nProvider>
    );
    const initialSlot = await waitFor(() =>
      uncontrolledView.getByTestId("agent-map-bottom-dock-slot")
    );
    assert.ok(initialSlot.className.includes("pr-4"));
    fireEvent.click(uncontrolledView.getByTestId("btn-toggle-map-mode"));
    await waitFor(() => {
      const toggledSlot = uncontrolledView.getByTestId("agent-map-bottom-dock-slot");
      assert.ok(toggledSlot.className.includes("pr-14"));
      assert.equal(toggledSlot.className.includes("pr-4"), false);
    });
    cleanup();

    // 3. WorkbenchMap invokes onEditingVerticesChange(false) on unmount while editing is active
    const editingHistory: boolean[] = [];
    const mapView = render(
      <I18nProvider>
        <WorkbenchMap
          declutter
          chrome="panel"
          aoiBbox={testAoi}
          aoiName="Test AOI"
          layerKey="osm"
          drawMode="rect"
          drawActive={false}
          onLayerChange={() => {}}
          onDrawModeChange={() => {}}
          onDrawActiveChange={() => {}}
          onEditingVerticesChange={(editing) => editingHistory.push(editing)}
          onClearLayers={() => {}}
          onRectDraw={() => {}}
          onPolygonDraw={() => {}}
          onPointDraw={() => {}}
        />
      </I18nProvider>
    );
    fireEvent.click(mapView.getByTestId("map-tool-btn-layers"));
    fireEvent.click(await mapView.findByTestId("gis-layer-aoi-edit-vertices-btn"));
    await waitFor(() => {
      assert.equal(editingHistory.at(-1), true);
    });
    mapView.unmount();
    assert.equal(
      editingHistory.at(-1),
      false,
      "unmounting WorkbenchMap during active vertex editing must reset parent state via onEditingVerticesChange(false)"
    );
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
    clearAgentSessionWorkspaceCache();
  }
});
