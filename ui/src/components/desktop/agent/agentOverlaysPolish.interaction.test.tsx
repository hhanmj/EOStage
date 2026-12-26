import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { AgentConfirmCard } from "../AgentConfirmCard";
import { AgentConclusionCard } from "../AgentConclusionCard";
import { AgentModelPicker } from "../AgentModelPicker";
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

  // Right-edge timeline ticks have crisp spacing, height cap, and hover affordance without crowding text or btn-jump-latest
  assert.match(
    src,
    /data-testid="eo-timeline-ticks"[\s\S]*?right-2 top-1\/2 -translate-y-1\/2 z-10 flex max-h-\[calc\(100%-5\.5rem\)\] overflow-hidden flex-col items-end gap-2 py-2\.5/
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
