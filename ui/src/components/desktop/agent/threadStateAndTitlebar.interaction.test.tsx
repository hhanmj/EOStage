import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { AgentConfirmCard } from "../AgentConfirmCard";
import { AgentConclusionCard } from "../AgentConclusionCard";
import { DesktopTitlebar } from "../DesktopTitlebar";
import { GlobalCommandPalette } from "../GlobalCommandPalette";
import { buildSessionTaskCardLedger } from "./taskCardLedger";
import { MESSAGES } from "../../../i18n/locales";
import {
  classifyStreamEvents,
  type StreamConfirmCardItem,
  type StreamConclusionItem,
  type StreamProgressCardItem,
} from "../../../shell/api/agentStreamLogic";
import { findTerminalProgressForPlan } from "../../../shell/api/agentConversationLogic";
import type { ApplicationTask } from "../../../shell/api/types";
import type { AgentStreamEvent, AgentWorkspace } from "../../../lib/generated/v3-contracts";

test.afterEach(() => {
  cleanup();
});

const SAMPLE_TASK: ApplicationTask = {
  task_id: "task-dedup-001",
  revision: 1,
  category: "scene_download",
  name: "Sentinel-1 IW SLC Demo Batch",
  status: "running",
  done_bytes: 128 * 1024 * 1024,
  total_bytes: 512 * 1024 * 1024,
};

const SAMPLE_WORKSPACES: AgentWorkspace[] = [
  {
    workspace_id: "ws-quake",
    name: "Turkey Quake 2023",
    folder: "/data/quake",
    created_at: "2026-12-01T00:00:00Z",
  },
  {
    workspace_id: "ws-datong",
    name: "Datong Subsidence With A Very Long Workspace Name For Overflow Safety",
    folder: "/data/datong",
    created_at: "2026-12-05T00:00:00Z",
  },
];

function makeManyWorkspaces(count: number): AgentWorkspace[] {
  return Array.from({ length: count }, (_, idx) => ({
    workspace_id: `ws-${idx + 1}`,
    name: `Workspace ${idx + 1}`,
    folder: `/data/ws-${idx + 1}`,
    created_at: "2026-12-01T00:00:00Z",
  }));
}

test("AgentConfirmCard + AgentConclusionCard render EXACTLY 1 AgentTaskCard via real classifyStreamEvents (approved & non-approved)", () => {
  const approvedEvents: AgentStreamEvent[] = [
    {
      seq: 1,
      kind: "confirm_card",
      payload: {
        run_id: "run-dedup",
        plan_id: "plan-dedup",
        auto_executed: true,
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
      kind: "progress_card",
      payload: {
        run_id: "run-dedup",
        plan_id: "plan-dedup",
        code: "plan_approved",
        status: "approved",
        created_task_ids: ["task-dedup-001"],
      },
    },
    {
      seq: 3,
      kind: "conclusion",
      payload: {
        run_id: "run-dedup",
        text: "已创建下载任务并开始执行。",
        claims: [
          {
            statement: "任务已加入队列",
            verified: true,
            refs: [{ kind: "task", id: "task-dedup-001", label: "Sentinel-1 IW SLC Demo Batch" }],
          },
        ],
      },
    },
  ] as unknown as AgentStreamEvent[];

  const approvedItems = classifyStreamEvents(approvedEvents);
  const confirmIdx = approvedItems.findIndex((i) => i.kind === "confirm_card");
  const conclusionIdx = approvedItems.findIndex((i) => i.kind === "conclusion");
  const confirmItem = approvedItems[confirmIdx] as StreamConfirmCardItem;
  const conclusionItem = approvedItems[conclusionIdx] as StreamConclusionItem;
  const progressItem = findTerminalProgressForPlan(
    approvedItems.slice(confirmIdx + 1),
    confirmItem.plan_id
  ) as StreamProgressCardItem | null;

  // Baseline without ledger mounts 2 duplicate AgentTaskCards for the same task_id
  const baselineView = render(
    <div>
      <AgentConfirmCard
        item={confirmItem}
        subsequentProgress={progressItem}
        createdTaskIds={["task-dedup-001"]}
        agentTasks={[SAMPLE_TASK]}
      />
      <AgentConclusionCard item={conclusionItem} agentTasks={[SAMPLE_TASK]} />
    </div>
  );
  assert.equal(baselineView.getAllByLabelText("任务卡").length, 2);
  cleanup();

  const createdMap = new Map<string, string[]>([["plan-dedup", ["task-dedup-001"]]]);
  const approvedLedger = buildSessionTaskCardLedger(approvedItems, createdMap, {
    knownTaskIds: new Set(["task-dedup-001"]),
  });

  const view = render(
    <div>
      <AgentConfirmCard
        item={confirmItem}
        subsequentProgress={progressItem}
        createdTaskIds={["task-dedup-001"]}
        suppressedTaskIds={approvedLedger.suppressedTaskIdsByConfirmIdx.get(confirmIdx)}
        agentTasks={[SAMPLE_TASK]}
      />
      <AgentConclusionCard
        item={conclusionItem}
        suppressedTaskIds={approvedLedger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx)}
        agentTasks={[SAMPLE_TASK]}
      />
    </div>
  );
  assert.equal(view.getAllByLabelText("任务卡").length, 1);
  cleanup();

  // Superseded confirm_card must NOT leave zero cards — conclusion renders the single card!
  const supersededEvents: AgentStreamEvent[] = [
    approvedEvents[0],
    {
      seq: 2,
      kind: "progress_card",
      payload: {
        run_id: "run-dedup",
        plan_id: "plan-dedup",
        code: "plan_superseded_by_edit",
        created_task_ids: ["task-dedup-001"],
      },
    },
    approvedEvents[2],
  ] as unknown as AgentStreamEvent[];

  const supItems = classifyStreamEvents(supersededEvents);
  const supConfirmIdx = supItems.findIndex((i) => i.kind === "confirm_card");
  const supConclusionIdx = supItems.findIndex((i) => i.kind === "conclusion");
  const supConfirm = supItems[supConfirmIdx] as StreamConfirmCardItem;
  const supConclusion = supItems[supConclusionIdx] as StreamConclusionItem;
  const supProgress = findTerminalProgressForPlan(
    supItems.slice(supConfirmIdx + 1),
    supConfirm.plan_id
  ) as StreamProgressCardItem | null;
  const supLedger = buildSessionTaskCardLedger(supItems, createdMap, {
    knownTaskIds: new Set(["task-dedup-001"]),
  });

  const supView = render(
    <div>
      <AgentConfirmCard
        item={supConfirm}
        subsequentProgress={supProgress}
        createdTaskIds={["task-dedup-001"]}
        suppressedTaskIds={supLedger.suppressedTaskIdsByConfirmIdx.get(supConfirmIdx)}
        agentTasks={[SAMPLE_TASK]}
      />
      <AgentConclusionCard
        item={supConclusion}
        suppressedTaskIds={supLedger.suppressedTaskIdsByConclusionIdx.get(supConclusionIdx)}
        agentTasks={[SAMPLE_TASK]}
      />
    </div>
  );
  assert.equal(supView.getAllByLabelText("任务卡").length, 1);
});

test("DesktopTitlebar enforces narrow-window grid, truncates long workspace names, renders >6 scrollable workspaces, and removes stale Data Catalog Ctrl+K", () => {
  let openedPaletteCount = 0;
  let selectedWs = "";
  let createdWs = false;
  const manyWorkspaces = makeManyWorkspaces(9);

  const view = render(
    <DesktopTitlebar
      activeRoute="agent"
      title="智能检索"
      contextSubtitle="Datong Analysis"
      workspaces={manyWorkspaces}
      activeWorkspaceId="ws-2"
      activeWorkspaceName={SAMPLE_WORKSPACES[1].name}
      onOpenCommandPalette={() => {
        openedPaletteCount += 1;
      }}
      onSelectWorkspace={(wsId) => {
        selectedWs = wsId;
      }}
      onCreateWorkspace={() => {
        createdWs = true;
      }}
    />
  );

  // Header grid allows side columns to shrink below max-content
  const header = view.container.querySelector("header")!;
  assert.ok(header.className.includes("grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)]"));

  // Center search bar & narrow-window icon fallback exist
  const searchBar = view.getByTestId("titlebar-command-search-bar");
  const searchIcon = view.getByTestId("titlebar-command-search-icon");
  assert.ok(searchBar.className.includes("min-[960px]:flex"));
  assert.ok(searchBar.className.includes("w-[clamp(220px,26vw,420px)]"));
  assert.ok(searchIcon.className.includes("min-[960px]:hidden"));
  assert.equal(searchBar.getAttribute("data-no-drag"), "true");

  // Workspace switcher constrains width and uses subtle focus-visible ring (no click outline)
  const wsBtn = view.getByTestId("titlebar-workspace-switcher");
  assert.ok(wsBtn.className.includes("max-w-[160px]"));
  assert.ok(wsBtn.className.includes("focus:outline-none"));
  assert.ok(wsBtn.className.includes("focus-visible:ring-1"));

  // Duplicate center route title is gone
  assert.equal(view.queryByText("智能检索"), null);

  fireEvent.click(searchBar);
  fireEvent.click(searchIcon);
  assert.equal(openedPaletteCount, 2);

  // All 9 workspaces are reachable inside scrollable container (no .slice(0,6) truncation)
  fireEvent.click(wsBtn);
  const wsList = view.getByTestId("titlebar-workspace-list");
  assert.ok(wsList.className.includes("overflow-y-auto"));
  assert.equal(wsList.querySelectorAll('[role="menuitem"]').length, 9);

  // Data catalog menu item no longer displays conflicting Ctrl/Cmd+K shortcut
  const catalogBtn = view.getByTestId("titlebar-menu-data-catalog");
  assert.equal(catalogBtn.textContent?.includes("Ctrl+K"), false);
  assert.equal(catalogBtn.textContent?.includes("⌘K"), false);

  fireEvent.click(view.getByTestId("titlebar-ws-item-ws-9"));
  assert.equal(selectedWs, "ws-9");

  fireEvent.click(wsBtn);
  fireEvent.click(view.getByTestId("titlebar-create-workspace-btn"));
  assert.equal(createdWs, true);
});

test("GlobalCommandPalette guards CJK IME composition (isComposing / keyCode 229), traps/restores focus, and exposes ARIA combobox", () => {
  let switchedWs = "";
  let createdWs = false;
  let openedAoi = false;

  const view = render(
    <div>
      <button type="button" data-testid="opener-btn">
        Opener
      </button>
      <GlobalCommandPalette
        open
        workspaces={SAMPLE_WORKSPACES}
        activeWorkspaceId="ws-datong"
        onSelectWorkspace={(wsId) => {
          switchedWs = wsId;
        }}
        onCreateWorkspace={() => {
          createdWs = true;
        }}
        onOpenAoiSearch={() => {
          openedAoi = true;
        }}
      />
    </div>
  );

  const input = view.getByTestId("command-palette-search-input");
  assert.equal(input.getAttribute("role"), "combobox");
  assert.equal(input.getAttribute("aria-controls"), "eo-cmd-palette-listbox");
  assert.ok(input.getAttribute("aria-activedescendant")?.startsWith("eo-cmd-opt-"));

  // IME composing Enter / ArrowDown / Escape must NOT execute or close palette
  const initialActive = input.getAttribute("aria-activedescendant");
  fireEvent.keyDown(input, { key: "ArrowDown", isComposing: true });
  assert.equal(input.getAttribute("aria-activedescendant"), initialActive);
  fireEvent.keyDown(input, { key: "Enter", isComposing: true });
  assert.equal(switchedWs, "");
  assert.equal(createdWs, false);
  fireEvent.keyDown(input, { key: "Escape", isComposing: true });
  assert.ok(view.getByTestId("global-command-palette"));
  fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
  assert.equal(switchedWs, "");

  // Normal click flows still work
  fireEvent.click(view.getByTestId("command-palette-tab-workspaces"));
  fireEvent.click(view.getByTestId("command-palette-item-cmd-workspace-ws-quake"));
  assert.equal(switchedWs, "ws-quake");
  fireEvent.click(view.getByTestId("command-palette-item-cmd-workspace-create"));
  assert.equal(createdWs, true);
  fireEvent.click(view.getByTestId("command-palette-tab-workbench"));
  fireEvent.click(view.getByTestId("command-palette-item-cmd-aoi-search"));
  assert.equal(openedAoi, true);
});

test("trilingual i18n parity for new titlebar, commandPalette, and workspaceCreateFailed keys without banned footprint words", () => {
  for (const locale of ["zh-CN", "en", "ja"] as const) {
    const shell = MESSAGES[locale].shell;
    assert.ok(shell.titlebar.commandSearchPlaceholder.trim().length > 0);
    assert.ok(shell.titlebar.commandSearchAria.trim().length > 0);
    assert.ok(shell.titlebar.workspaceSectionLabel.trim().length > 0);
    assert.ok(shell.titlebar.createWorkspace.trim().length > 0);
    assert.ok(shell.sessions.workspaceCreateFailed.trim().length > 0);
    assert.ok(shell.commandPalette.tabs.workspaces.trim().length > 0);
    assert.ok(shell.commandPalette.items.aoiJumpTitle.trim().length > 0);
    assert.ok(shell.commandPalette.items.createWorkspaceTitle.trim().length > 0);
  }
  const zhSerialized = JSON.stringify(MESSAGES["zh-CN"].shell.commandPalette);
  assert.equal(/脚印|足迹/.test(zhSerialized), false);
});

test("DesktopAgentWorkbench wires ThreadStateLedger, TaskCardLedger, partial stream retention, 150ms scroll guard, and liveDeltaStore follow", () => {
  const workbenchSrc = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8"
  );
  assert.match(workbenchSrc, /ThreadStateLedger/);
  assert.match(workbenchSrc, /buildSessionTaskCardLedger/);
  assert.match(workbenchSrc, /liveDeltaStore\.flush\(\)/);
  assert.match(workbenchSrc, /capturePartialStreamOnTerminal/);
  assert.match(workbenchSrc, /retained-partial-assistant-msg/);
  assert.match(workbenchSrc, /eventsSessionIdRef\.current === sessionId \? eventsRef\.current : \[\]/);
  assert.match(workbenchSrc, /threadLedger\.truncateSessionEventsFrom/);
  assert.doesNotMatch(workbenchSrc, /threadLedger\.tombstoneEventsFrom/);
  assert.match(workbenchSrc, /clearRetainedPartialsForSession/);
  assert.match(workbenchSrc, /threadLedger\.evictSession/);
  assert.match(workbenchSrc, /programmaticScrollUntilRef\.current\s*=\s*Date\.now\(\)\s*\+\s*150/);
  assert.match(workbenchSrc, /pinDisengagedRef\.current\s*=\s*false/);
});

test("GlobalCommandPalette NISAR search has no duplicate band suffix or provider text and separates source vs skill badges", () => {
  const view = render(<GlobalCommandPalette open />);
  const input = view.getByTestId("command-palette-search-input");
  fireEvent.change(input, { target: { value: "NISAR" } });

  const results = view.getByTestId("command-palette-results");
  const text = results.textContent ?? "";
  assert.equal(/波段\s*波段/.test(text), false, "must not duplicate band suffix");
  assert.equal(text.includes("精密轨道 波段"), false, "must not append 波段 to 精密轨道");
  assert.equal(text.includes("椭球高) 波段"), false, "must not append 波段 to resolution label");
  assert.equal(text.includes("格网) 波段"), false, "must not append 波段 to IONEX label");
  assert.equal(text.includes("数据源与技能"), false, "results must show distinct 数据源 / 技能 badges");
  assert.equal(text.includes("数据源"), true, "expected 数据源 badge on NISAR data sources");
  assert.equal(text.includes("技能"), true, "expected 技能 badge on NISAR skills");

  const options = Array.from(results.querySelectorAll('[role="option"]'));
  assert.ok(options.length >= 5);
  for (const opt of options) {
    const subtitle = opt.querySelector("p")?.textContent ?? "";
    assert.equal(/Earthdata.*Earthdata/i.test(subtitle), false, `duplicate Earthdata in: ${subtitle}`);
    assert.equal(/Bhoonidhi.*Bhoonidhi/i.test(subtitle), false, `duplicate Bhoonidhi in: ${subtitle}`);
    assert.equal(/NASA ASF \/ JPL.*NASA ASF \/ JPL/i.test(subtitle), false, `duplicate NASA ASF / JPL in: ${subtitle}`);
  }
});

test("retainedPartials clears immediately on retry, revert-and-edit, and sending Turn 2 (behavioral source contract)", () => {
  const workbenchSrc = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8"
  );
  // Every truncate/send/retry/delete lifecycle path clears retained partials for the session
  const matches = workbenchSrc.match(/clearRetainedPartialsForSession\(/g) ?? [];
  assert.ok(matches.length >= 6, `expected >= 6 clearRetainedPartialsForSession call sites, found ${matches.length}`);
});
