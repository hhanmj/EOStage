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
import type { ApplicationTask } from "../../../shell/api/types";
import type {
  StreamConfirmCardItem,
  StreamConclusionItem,
  StreamProgressCardItem,
} from "../../../shell/api/agentStreamLogic";
import type { AgentWorkspace } from "../../../lib/generated/v3-contracts";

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
    name: "Datong Subsidence",
    folder: "/data/datong",
    created_at: "2026-12-05T00:00:00Z",
  },
];

test("AgentConfirmCard + AgentConclusionCard render exactly ONE AgentTaskCard per task_id in a turn", () => {
  const confirmItem: StreamConfirmCardItem = {
    kind: "confirm_card",
    seq: 1,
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
    state: "approved",
  } as StreamConfirmCardItem;

  const progressItem: StreamProgressCardItem = {
    kind: "progress_card",
    seq: 2,
    run_id: "run-dedup",
    plan_id: "plan-dedup",
    code: "plan_approved",
    status: "approved",
    created_task_ids: ["task-dedup-001"],
  } as StreamProgressCardItem;

  const conclusionItem: StreamConclusionItem = {
    kind: "conclusion",
    seq: 3,
    run_id: "run-dedup",
    text: "已创建下载任务并开始执行。",
    claims: [
      {
        statement: "任务已加入队列",
        verified: true,
        refs: [{ kind: "task", id: "task-dedup-001", label: "Sentinel-1 IW SLC Demo Batch" }],
      },
    ],
  } as StreamConclusionItem;

  // Baseline without ledger would mount 2 duplicate AgentTaskCards for the same task_id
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

  const created = new Map<string, string[]>([["plan-dedup", ["task-dedup-001"]]]);
  const ledger = buildSessionTaskCardLedger(
    [
      confirmItem as unknown as { kind: string; run_id?: string; plan_id?: string; state?: string },
      conclusionItem as unknown as {
        kind: string;
        run_id?: string;
        claims?: ReadonlyArray<{ refs?: ReadonlyArray<{ kind?: string; id?: string }> }>;
      },
    ],
    created
  );

  const view = render(
    <div>
      <AgentConfirmCard
        item={confirmItem}
        subsequentProgress={progressItem}
        createdTaskIds={["task-dedup-001"]}
        suppressedTaskIds={ledger.suppressedTaskIdsByConfirmIdx.get(0)}
        agentTasks={[SAMPLE_TASK]}
      />
      <AgentConclusionCard
        item={conclusionItem}
        suppressedTaskIds={ledger.suppressedTaskIdsByConclusionIdx.get(1)}
        agentTasks={[SAMPLE_TASK]}
      />
    </div>
  );

  assert.equal(
    view.getAllByLabelText("任务卡").length,
    1,
    "Same task_id in confirm_card and conclusion must render exactly one AgentTaskCard"
  );
});

test("DesktopTitlebar removes duplicate center title, exposes centered Cmd+K bar + <960px collapse + workspace switcher", () => {
  let openedPaletteCount = 0;
  let selectedWs = "";
  let createdWs = false;

  const view = render(
    <DesktopTitlebar
      activeRoute="agent"
      title="智能检索"
      contextSubtitle="Datong Analysis"
      workspaces={SAMPLE_WORKSPACES}
      activeWorkspaceId="ws-datong"
      activeWorkspaceName="Datong Subsidence"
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

  // Center search bar & narrow-window icon fallback exist
  const searchBar = view.getByTestId("titlebar-command-search-bar");
  const searchIcon = view.getByTestId("titlebar-command-search-icon");
  assert.ok(searchBar.className.includes("min-[960px]:flex"));
  assert.ok(searchBar.className.includes("w-[clamp(320px,30vw,420px)]"));
  assert.ok(searchIcon.className.includes("min-[960px]:hidden"));
  assert.equal(searchBar.getAttribute("data-no-drag"), "true");

  // Duplicate center route title is gone
  assert.equal(view.queryByText("智能检索"), null);
  assert.ok(view.getByText("Datong Analysis"));
  assert.ok(view.getByText("Datong Subsidence"));

  fireEvent.click(searchBar);
  fireEvent.click(searchIcon);
  assert.equal(openedPaletteCount, 2);

  // Workspace switcher shows active workspace and quick-switch/create actions
  fireEvent.click(view.getByTestId("titlebar-workspace-switcher"));
  fireEvent.click(view.getByTestId("titlebar-ws-item-ws-quake"));
  assert.equal(selectedWs, "ws-quake");

  fireEvent.click(view.getByTestId("titlebar-workspace-switcher"));
  fireEvent.click(view.getByTestId("titlebar-create-workspace-btn"));
  assert.equal(createdWs, true);
});

test("GlobalCommandPalette supports Workspace switch/create and AOI jump", () => {
  let switchedWs = "";
  let createdWs = false;
  let openedAoi = false;

  const view = render(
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
  );

  fireEvent.click(view.getByTestId("command-palette-tab-workspaces"));
  fireEvent.click(view.getByTestId("command-palette-item-cmd-workspace-ws-quake"));
  assert.equal(switchedWs, "ws-quake");

  fireEvent.click(view.getByTestId("command-palette-item-cmd-workspace-create"));
  assert.equal(createdWs, true);

  fireEvent.click(view.getByTestId("command-palette-tab-workbench"));
  fireEvent.click(view.getByTestId("command-palette-item-cmd-aoi-search"));
  assert.equal(openedAoi, true);
});

test("trilingual i18n parity for new titlebar and commandPalette keys without banned footprint words", () => {
  for (const locale of ["zh-CN", "en", "ja"] as const) {
    const shell = MESSAGES[locale].shell;
    assert.ok(shell.titlebar.commandSearchPlaceholder.trim().length > 0);
    assert.ok(shell.titlebar.commandSearchAria.trim().length > 0);
    assert.ok(shell.titlebar.workspaceSectionLabel.trim().length > 0);
    assert.ok(shell.titlebar.createWorkspace.trim().length > 0);
    assert.ok(shell.commandPalette.tabs.workspaces.trim().length > 0);
    assert.ok(shell.commandPalette.items.aoiJumpTitle.trim().length > 0);
    assert.ok(shell.commandPalette.items.createWorkspaceTitle.trim().length > 0);
  }
  const zhSerialized = JSON.stringify(MESSAGES["zh-CN"].shell.commandPalette);
  assert.equal(/脚印|足迹/.test(zhSerialized), false);
});

test("DesktopAgentWorkbench wires ThreadStateLedger, TaskCardLedger, 150ms scroll guard, and liveDeltaStore.flush()", () => {
  const workbenchSrc = fs.readFileSync(
    path.resolve(process.cwd(), "src/components/desktop/DesktopAgentWorkbench.tsx"),
    "utf8"
  );
  assert.match(workbenchSrc, /ThreadStateLedger/);
  assert.match(workbenchSrc, /buildSessionTaskCardLedger/);
  assert.match(workbenchSrc, /liveDeltaStore\.flush\(\)/);
  assert.match(workbenchSrc, /programmaticScrollUntilRef\.current\s*=\s*Date\.now\(\)\s*\+\s*150/);
  assert.match(workbenchSrc, /pinDisengagedRef\.current\s*=\s*false/);
});
