import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import {
  CirclePause,
  Check,
  CircleAlert,
  CircleSlash,
  Loader2,
  Plug,
  ShieldAlert,
  ShieldCheck,
  ShieldQuestion,
  ShieldX,
  SquareTerminal,
  Wrench,
} from "lucide-react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import type {
  StreamConfirmCardItem,
  StreamErrorItem,
  StreamPlanCardItem,
  StreamProgressCardItem,
  StreamToolGroupItem,
} from "../../shell/api/agentStreamLogic";
import { AgentToolGroupCard } from "./AgentToolGroupCard";
import { AgentConfirmCard } from "./AgentConfirmCard";
import { AgentPermissionMenu } from "./AgentPermissionMenu";
import { AgentErrorCard } from "./AgentErrorCard";
import { AgentPlanCard } from "./AgentPlanCard";
import {
  isLocalControlledExecutionTool,
  renderToolSemanticGlyph,
  resolveToolSemanticMeta,
} from "./agent/agentToolSemantics";
import {
  PERMISSION_MODE_ICONS,
  resolveAgentStatusPresentation,
  resolvePlanHeaderStatus,
} from "./agent/agentStatusPresentation";

test.afterEach(() => {
  cleanup();
});

const LONG_COMMAND =
  "managed-gis-process --input /datasets/very-long-scene-name/S1A_IW_SLC__1SDV_20240401T120000_20240401T120030_053111_0662AB/CDATA/scene.safe.tiff --output /results/very-long-output-name/reprojected.tiff";

function progressFor(code: string, status: string): StreamProgressCardItem {
  return {
    kind: "progress_card",
    seq: 2,
    run_id: "run-confirm",
    plan_id: "plan-confirm",
    step_index: 0,
    tool_id: "create_task",
    status,
    code,
  };
}

function confirmItem(): StreamConfirmCardItem {
  return {
    kind: "confirm_card",
    seq: 1,
    run_id: "run-confirm",
    plan_id: "plan-confirm",
    plan_hash: "hash-confirm",
    snapshot: {
      source: "Sentinel-1 SLC",
      range: {
        aoi_name: "测试研究区",
        area_km2: 100,
        time_range: { start: "2024-04-01", end: "2024-04-30" },
        product: "SLC",
      },
      estimated_bytes: 1_000_000,
      output_dir: "/tmp/eostage-test-output",
    },
    approval: { decision: "manual", mode: "confirm_changes", card_reasons: [] },
    auto_executed: false,
  };
}

test("tool and status registries keep identity glyphs separate from lifecycle glyphs", () => {
  assert.equal(renderToolSemanticGlyph("unregistered_tool").type, Wrench);
  assert.equal(renderToolSemanticGlyph("local_raster_inspect").type !== SquareTerminal, true);
  assert.equal(renderToolSemanticGlyph("coordinate_convert").type !== SquareTerminal, true);
  assert.equal(renderToolSemanticGlyph("gis_local_process").type, SquareTerminal);
  assert.equal(renderToolSemanticGlyph("local_command").type, SquareTerminal);
  assert.equal(isLocalControlledExecutionTool("gis_external_execute"), true);
  assert.equal(isLocalControlledExecutionTool("local_raster_inspect"), false);
  assert.equal(resolveToolSemanticMeta("mcp_web_search").icon, Plug);
  assert.equal(resolveToolSemanticMeta("mcp_run_command").icon, Plug);

  assert.equal(resolveAgentStatusPresentation("running").icon, Loader2);
  assert.equal(resolveAgentStatusPresentation("completed").icon, Check);
  assert.equal(resolveAgentStatusPresentation("failed").icon, CircleAlert);
  assert.equal(resolveAgentStatusPresentation("cancelled").icon, CircleSlash);
  assert.equal(resolveAgentStatusPresentation("approved").icon, ShieldCheck);
  assert.equal(resolveAgentStatusPresentation("denied").icon, ShieldX);
  assert.equal(resolveAgentStatusPresentation("approval_pending").icon, ShieldQuestion);
  assert.equal(PERMISSION_MODE_ICONS.confirm_changes, ShieldQuestion);
  assert.equal(PERMISSION_MODE_ICONS.auto_approve, ShieldCheck);
  assert.equal(PERMISSION_MODE_ICONS.full_access, ShieldAlert);
  assert.equal(resolvePlanHeaderStatus(["pending", "done"]), "pending");
  assert.equal(resolvePlanHeaderStatus(["done", "approved"]), "completed");
  assert.equal(resolvePlanHeaderStatus(["done", "failed"]), "failed");
  assert.equal(resolvePlanHeaderStatus(["cancelled", "cancelled"]), "cancelled");
  assert.equal(resolvePlanHeaderStatus(["interrupted", "interrupted"]), "interrupted");
  assert.equal(resolvePlanHeaderStatus(["cancelled", "interrupted"]), "interrupted");
  assert.equal(resolvePlanHeaderStatus(["done", "cancelled"]), "cancelled");
  assert.equal(resolvePlanHeaderStatus(["done", "interrupted"]), "interrupted");
});

test("plan header reports cancelled and interrupted terminal states instead of pending", () => {
  const base: StreamPlanCardItem = {
    kind: "plan_card",
    seq: 1,
    run_id: "run-plan",
    plan_id: "plan-stop",
    plan_hash: "hash-stop",
    max_tier: 1,
    steps: [{ tool_id: "search_start", label_zh: "检索影像", tier: 1, status: "pending" }],
  };
  const cases = [
    { progressStatus: "cancelled", headerStatus: "cancelled", icon: "circle-slash", label: "已取消" },
    { progressStatus: "interrupted", headerStatus: "interrupted", icon: "circle-pause", label: "已中断" },
  ] as const;

  for (const entry of cases) {
    const view = render(
      <AgentPlanCard item={base} progressStatus={entry.progressStatus} />
    );
    const header = view.getByTestId("eo-plan-card").querySelector("[data-agent-status]");
    assert.equal(header?.getAttribute("data-agent-status"), entry.headerStatus);
    assert.ok(header?.querySelector(`svg.lucide-${entry.icon}`));
    assert.equal(header?.getAttribute("aria-label"), entry.label);
    cleanup();
  }

  // 未受影响的运行态与失败态回归确认
  const running = render(
    <AgentPlanCard item={base} progressStatus="running" />
  );
  assert.equal(
    running.getByTestId("eo-plan-card").querySelector("[data-agent-status]")?.getAttribute("data-agent-status"),
    "running"
  );
});

test("tool rows distinguish generic tools, bounded local commands, and failed state with full-detail access", () => {
  const longToolName = "managed_local_command_with_an_intentionally_long_tool_identifier_for_truncation";
  const item: StreamToolGroupItem = {
    kind: "tool_group",
    seq: 1,
    run_id: "run-tools",
    status: "failed",
    rounds: [
      {
        run_id: "run-tools",
        call_id: "call-generic",
        tool_id: "unregistered_tool",
        status: "done",
        summary_zh: "通用工具已完成",
      },
      {
        run_id: "run-tools",
        call_id: "call-command",
        tool_id: "local_command",
        status: "running",
        input_summary: LONG_COMMAND,
        summary_zh: "正在执行受控命令",
      },
      {
        run_id: "run-tools",
        call_id: "call-failed",
        tool_id: "another_unknown_tool",
        status: "failed",
        summary_zh: "执行失败",
      },
    ],
  };

  const view = render(
    <AgentToolGroupCard
      item={item}
      resolveToolName={(id) => (id === "local_command" ? longToolName : id)}
      isExpanded
      stepDetailMode="concise"
    />
  );

  const rows = view.getAllByTestId("eo-chat-event-item");
  assert.ok(rows[0].querySelector("svg.lucide-wrench"));
  assert.ok(rows[1].querySelector("svg.lucide-square-terminal"));
  assert.equal(rows[1].querySelector("[data-testid='agent-tool-local-scope']")?.textContent, "本机受控执行");
  const commandPreview = rows[1].querySelector("[data-testid='agent-tool-command-preview']");
  assert.ok(commandPreview);
  assert.equal(commandPreview.getAttribute("title"), LONG_COMMAND);
  assert.ok(commandPreview.classList.contains("truncate"));
  const commandTrigger = rows[1].querySelector("[data-testid='agent-tool-row-trigger']");
  assert.ok(commandTrigger);
  assert.match(commandTrigger.getAttribute("aria-label") ?? "", /本机受控执行/);
  assert.match(commandTrigger.getAttribute("aria-label") ?? "", /执行中/);
  assert.equal(view.getByTitle(longToolName).classList.contains("truncate"), true);

  fireEvent.click(commandTrigger);
  const detail = rows[1].querySelector("[data-testid='agent-tool-row-detail-drawer']");
  assert.ok(detail);
  assert.match(detail.textContent ?? "", /managed-gis-process/);
  assert.match(detail.textContent ?? "", /reprojected\.tiff/);

  const failedStatus = rows[2].querySelector("[data-testid='agent-tool-step-status']");
  assert.ok(failedStatus);
  assert.equal(failedStatus.getAttribute("data-agent-status"), "failed");
  assert.ok(failedStatus.querySelector("svg.lucide-circle-alert"));
  assert.equal(failedStatus.getAttribute("aria-label"), "已失败");
});

test("confirmation cards map pending, approved, rejected, expired, and superseded to distinct state badges", () => {
  const cases = [
    { subsequent: null, status: "approval_pending", icon: "shield-question-mark", testId: "agent-confirm-pending-badge" },
    { subsequent: progressFor("plan_approved", "done"), status: "approved", icon: "shield-check", testId: "agent-confirm-approved-badge" },
    { subsequent: progressFor("plan_rejected", "rejected"), status: "rejected", icon: "shield-x", testId: "agent-confirm-rejected-badge" },
    { subsequent: progressFor("plan_expired", "expired"), status: "expired", icon: "shield-minus", testId: "agent-confirm-expired-badge" },
    { subsequent: progressFor("plan_superseded", "superseded"), status: "superseded", icon: "replace", testId: "agent-confirm-superseded-badge" },
  ] as const;

  for (const entry of cases) {
    const view = render(<AgentConfirmCard item={confirmItem()} subsequentProgress={entry.subsequent} />);
    const badge = view.getByTestId(entry.testId);
    assert.equal(badge.getAttribute("data-agent-status"), entry.status);
    assert.ok(badge.querySelector(`svg.lucide-${entry.icon}`));
    cleanup();
  }
});

test("permission control exposes mode-specific icons and current-mode accessible description", () => {
  const view = render(
    <AgentPermissionMenu
      view={{ effective: "confirm_changes", session_override: null, global_default: "confirm_changes" }}
      status="ready"
      onSelect={() => {}}
    />
  );
  const trigger = view.getByRole("button", { name: "权限模式" });
  assert.equal(trigger.getAttribute("data-permission-mode"), "confirm_changes");
  assert.match(trigger.getAttribute("aria-description") ?? "", /变更前确认/);
  assert.ok(trigger.querySelector("svg.lucide-shield-question-mark"));

  fireEvent.click(trigger);
  assert.ok(view.getByTestId("permission-menu-item-confirm_changes").querySelector("svg.lucide-shield-question-mark"));
  assert.ok(view.getByTestId("permission-menu-item-auto_approve").querySelector("svg.lucide-shield-check"));
  assert.ok(view.getByTestId("permission-menu-item-full_access").querySelector("svg.lucide-shield-alert"));
});

test("error cards distinguish failed, cancelled, and forbidden permission states", () => {
  const base: StreamErrorItem = {
    kind: "error",
    seq: 1,
    run_id: "run-error",
    code: "provider_error",
    status: "failed",
    plan_id: null,
  };
  const cases = [
    { item: base, status: "failed", icon: "circle-alert" },
    { item: { ...base, code: "cancelled", status: "cancelled" }, status: "cancelled", icon: "circle-slash" },
    { item: { ...base, code: "plan_refused_forbidden", status: "failed" }, status: "rejected", icon: "shield-x" },
  ] as const;

  for (const entry of cases) {
    const view = render(<AgentErrorCard item={entry.item} />);
    const indicator = view.getByTestId("agent-error-indicator");
    assert.equal(indicator.getAttribute("data-agent-status"), entry.status);
    assert.ok(indicator.querySelector(`svg.lucide-${entry.icon}`));
    assert.ok(indicator.getAttribute("aria-label"));
    cleanup();
  }
});

test("plan header reports pending and failure instead of implying success", () => {
  const base: StreamPlanCardItem = {
    kind: "plan_card",
    seq: 1,
    run_id: "run-plan",
    plan_id: "plan-1",
    plan_hash: "hash-1",
    max_tier: 1,
    steps: [{ tool_id: "search_start", label_zh: "检索影像", tier: 1, status: "pending" }],
  };
  const pending = render(<AgentPlanCard item={base} />);
  const pendingHeader = pending.getByTestId("eo-plan-card").querySelector("[data-agent-status]");
  assert.equal(pendingHeader?.getAttribute("data-agent-status"), "pending");
  cleanup();

  const failed = render(
    <AgentPlanCard
      item={{ ...base, steps: [{ ...base.steps[0], status: "failed" }] }}
    />
  );
  const failedHeader = failed.getByTestId("eo-plan-card").querySelector("[data-agent-status]");
  assert.equal(failedHeader?.getAttribute("data-agent-status"), "failed");
});
