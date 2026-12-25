/**
 * agentWorkTimeline.interaction.test.tsx
 * Interaction tests for EOStage's native minimalist chronological Agent work-detail timeline:
 * 1. Elapsed working time header ONLY (ZH & EN), zero noisy step counters;
 * 2. Single-column 1px vertical guide rail interleaving reasoning + tool calls in chronological order;
 * 3. Expand/collapse for reasoning prose, tool inspect details, file reads, and multi-subagent summary;
 * 4. Calm live-status footer row shown while running and hidden cleanly once completed.
 */

import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { useState } from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import {
  I18nProvider,
  LOCALE_STORAGE_KEY,
  setCurrentLocale,
  type Locale,
} from "@/i18n";

function setLocale(locale: Locale) {
  setCurrentLocale(locale);
  if (typeof window !== "undefined") {
    window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
  }
}
import type { StreamToolGroupItem } from "@/shell/api/agentStreamLogic";
import {
  AgentThinkingCard,
  TurnLiveStatusFooter,
  UnifiedTurnProcessHeader,
} from "./AgentThinkingCard";
import { AgentToolGroupCard } from "../AgentToolGroupCard";

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  if (typeof window.requestAnimationFrame === "undefined") {
    window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 16) as unknown as number;
  }
  if (typeof window.cancelAnimationFrame === "undefined") {
    window.cancelAnimationFrame = (id) => clearTimeout(id as unknown as number);
  }
}

test.afterEach(() => {
  cleanup();
  setLocale("zh-CN");
});

test("1. Top header renders ONLY elapsed working time (ZH & EN) with zero step counts", () => {
  // ZH: minutes + seconds and seconds-only
  setLocale("zh-CN");
  const zhMinView = render(
    <I18nProvider>
      <UnifiedTurnProcessHeader
        turnKey="t-zh-min"
        isActive={false}
        isExpanded={false}
        onToggle={() => {}}
        durationMs={80_000}
        toolStepCount={5}
        latestActionSummary="读取了 S1A_dem.tif"
      />
    </I18nProvider>
  );
  const zhMinElapsed = zhMinView.getByTestId("agent-turn-elapsed-header").textContent || "";
  const zhMinHeader = zhMinView.getByTestId("agent-turn-process-header").textContent || "";
  assert.strictEqual(zhMinElapsed, "已工作 1 分 20 秒");
  assert.ok(!zhMinHeader.includes("步"), `ZH header must not contain step counters, got: ${zhMinHeader}`);
  assert.ok(zhMinView.getByTestId("agent-turn-summary-label").textContent?.includes("读取了 S1A_dem.tif"));
  cleanup();

  const zhSecView = render(
    <I18nProvider>
      <UnifiedTurnProcessHeader
        turnKey="t-zh-sec"
        isActive={false}
        isExpanded={false}
        onToggle={() => {}}
        durationMs={24_000}
        toolStepCount={3}
        latestActionSummary="检索卫星影像"
      />
    </I18nProvider>
  );
  assert.strictEqual(zhSecView.getByTestId("agent-turn-elapsed-header").textContent, "已工作 24 秒");
  assert.ok(!(zhSecView.getByTestId("agent-turn-process-header").textContent || "").includes("步"));
  cleanup();

  // EN: minutes + seconds and seconds-only
  setLocale("en");
  const enMinView = render(
    <I18nProvider>
      <UnifiedTurnProcessHeader
        turnKey="t-en-min"
        isActive={false}
        isExpanded={false}
        onToggle={() => {}}
        durationMs={80_000}
        toolStepCount={5}
        latestActionSummary="Read S1A_dem.tif"
      />
    </I18nProvider>
  );
  const enMinElapsed = enMinView.getByTestId("agent-turn-elapsed-header").textContent || "";
  const enMinHeader = enMinView.getByTestId("agent-turn-process-header").textContent || "";
  assert.strictEqual(enMinElapsed, "Worked 1m 20s");
  assert.ok(
    !/steps?/i.test(enMinHeader),
    `EN header must not contain step counters, got: ${enMinHeader}`
  );
  cleanup();

  const enSecView = render(
    <I18nProvider>
      <UnifiedTurnProcessHeader
        turnKey="t-en-sec"
        isActive={false}
        isExpanded={false}
        onToggle={() => {}}
        durationMs={24_000}
        toolStepCount={2}
        latestActionSummary="Search imagery"
      />
    </I18nProvider>
  );
  assert.strictEqual(enSecView.getByTestId("agent-turn-elapsed-header").textContent, "Worked 24s");
  assert.ok(!/steps?/i.test(enSecView.getByTestId("agent-turn-process-header").textContent || ""));
});

test("2. Interleaved chronological timeline renders reasoning + file read + command + subagents along 1px rail", () => {
  setLocale("zh-CN");

  const readToolGroup: StreamToolGroupItem = {
    kind: "tool_group",
    seq: 2,
    run_id: "run-timeline",
    status: "done",
    rounds: [
      {
        run_id: "run-timeline",
        call_id: "call-read-1",
        tool_id: "local_raster_inspect",
        status: "done",
        duration_ms: 140,
        target_label: "/data/terrain/alos_dem_30m.tif",
        input_summary: "path=/data/terrain/alos_dem_30m.tif",
        output_summary: "EPSG:4326, 3601x3601 Float32",
      } as any,
    ],
  };

  const cmdToolGroup: StreamToolGroupItem = {
    kind: "tool_group",
    seq: 4,
    run_id: "run-timeline",
    status: "done",
    rounds: [
      {
        run_id: "run-timeline",
        call_id: "call-cmd-1",
        tool_id: "gis_local_process",
        status: "done",
        duration_ms: 1200,
        input_summary: "gdalwarp -t_srs EPSG:3857 alos_dem_30m.tif out.tif",
        output_summary: "Reprojection completed in 1.2s",
      } as any,
    ],
  };

  const subagentGroup: StreamToolGroupItem = {
    kind: "tool_group",
    seq: 5,
    run_id: "run-timeline",
    status: "running",
    rounds: [
      {
        run_id: "run-timeline",
        call_id: "call-sub-1",
        tool_id: "invoke_subagent",
        status: "running",
        duration_ms: 23_000,
        target_label: "Orbit coherence check",
        output_summary: "Checking descending track pairs",
      } as any,
      {
        run_id: "run-timeline",
        call_id: "call-sub-2",
        tool_id: "invoke_subagent",
        status: "running",
        duration_ms: 23_000,
        target_label: "DEM datum verification",
        output_summary: "Validating vertical datum",
      } as any,
    ],
  };

  function TimelineHarness() {
    const [expanded, setExpanded] = useState(true);
    return (
      <I18nProvider>
        <div data-testid="timeline-harness">
          <UnifiedTurnProcessHeader
            turnKey="t-interleave"
            isActive={false}
            isExpanded={expanded}
            onToggle={() => setExpanded((v) => !v)}
            durationMs={46_000}
            toolStepCount={4}
            latestActionSummary="读取了 alos_dem_30m.tif"
          />
          {expanded && (
            <div
              data-testid="agent-turn-process-tree-body"
              className="ml-[6px] border-l border-black/10 dark:border-white/10 pl-3.5 flex flex-col gap-0.5 py-1 w-full"
            >
              <AgentThinkingCard
                status="done"
                thinkingText="First inspect the local DEM projection and nodata metadata."
                durationMs={2000}
                embeddedInTurn
              />
              <AgentToolGroupCard item={readToolGroup} headless />
              <AgentThinkingCard
                status="done"
                thinkingText="Now reproject the raster to match the target grid."
                durationMs={1500}
                embeddedInTurn
              />
              <AgentToolGroupCard item={cmdToolGroup} headless />
              <AgentToolGroupCard item={subagentGroup} headless />
            </div>
          )}
        </div>
      </I18nProvider>
    );
  }

  const view = render(<TimelineHarness />);
  const rail = view.getByTestId("agent-turn-process-tree-body");
  assert.ok(rail.className.includes("border-l"), "Timeline body must render 1px vertical guide rail");

  // Verify chronological interleaving: reasoning -> file_read -> reasoning -> tool -> subagent group
  const nodes = Array.from(
    rail.querySelectorAll<HTMLElement>(
      '[data-timeline-kind="reasoning"], [data-timeline-kind="file_read"], [data-timeline-kind="tool"], [data-testid="agent-subagent-group"]'
    )
  );
  assert.strictEqual(nodes.length, 5);
  assert.strictEqual(nodes[0].getAttribute("data-timeline-kind"), "reasoning");
  assert.strictEqual(nodes[1].getAttribute("data-timeline-kind"), "file_read");
  assert.strictEqual(nodes[2].getAttribute("data-timeline-kind"), "reasoning");
  assert.strictEqual(nodes[3].getAttribute("data-timeline-kind"), "tool");
  assert.strictEqual(nodes[4].getAttribute("data-testid"), "agent-subagent-group");

  // File read renders concise basename summary
  assert.ok(
    (nodes[1].textContent || "").includes("读取了 alos_dem_30m.tif"),
    `File read row should show concise basename, got: ${nodes[1].textContent}`
  );

  // Multi-subagent summary row renders cleanly and expands on click
  const subagentToggle = view.getByTestId("agent-subagent-group-toggle");
  assert.ok(
    (subagentToggle.textContent || "").includes("已启动 2 个子智能体"),
    `Subagent summary should render count, got: ${subagentToggle.textContent}`
  );
  assert.ok((subagentToggle.textContent || "").includes("2 处理中"));
  assert.ok((subagentToggle.textContent || "").includes("46 秒"));
  assert.strictEqual(subagentToggle.getAttribute("aria-expanded"), "false");

  fireEvent.click(subagentToggle);
  assert.strictEqual(subagentToggle.getAttribute("aria-expanded"), "true");
  assert.ok((rail.textContent || "").includes("Orbit coherence check"));
  assert.ok((rail.textContent || "").includes("DEM datum verification"));
});

test("3. Expanding and collapsing reasoning and tool detail rows works cleanly", () => {
  setLocale("en");

  const readToolGroup: StreamToolGroupItem = {
    kind: "tool_group",
    seq: 2,
    run_id: "run-expand",
    status: "done",
    rounds: [
      {
        run_id: "run-expand",
        call_id: "call-read-en",
        tool_id: "local_raster_inspect",
        status: "done",
        duration_ms: 95,
        target_label: "/workspace/scene_01.tif",
        input_summary: "path=/workspace/scene_01.tif",
        output_summary: "CRS=EPSG:32648, bands=3",
      } as any,
    ],
  };

  const view = render(
    <I18nProvider>
      <div>
        <AgentThinkingCard
          status="done"
          thinkingText="Checking CRS alignment across input granules."
          durationMs={1200}
          embeddedInTurn
        />
        <AgentToolGroupCard item={readToolGroup} headless />
      </div>
    </I18nProvider>
  );

  // Reasoning row starts collapsed in concise mode and expands inline on click
  const thinkToggle = view.getByTestId("agent-thinking-toggle");
  assert.strictEqual(thinkToggle.textContent, "Reasoning");
  assert.strictEqual(thinkToggle.getAttribute("aria-expanded"), "false");
  fireEvent.click(thinkToggle);
  assert.strictEqual(thinkToggle.getAttribute("aria-expanded"), "true");
  assert.ok(
    (view.getByTestId("agent-thinking-body").textContent || "").includes(
      "Checking CRS alignment across input granules."
    )
  );
  fireEvent.click(thinkToggle);
  assert.strictEqual(thinkToggle.getAttribute("aria-expanded"), "false");

  // File read row renders EN "Read scene_01.tif" and expands inspect drawer on click
  const toolTrigger = view.getByTestId("agent-tool-row-trigger");
  assert.ok((toolTrigger.textContent || "").includes("Read scene_01.tif"));
  assert.strictEqual(view.queryByTestId("agent-tool-row-detail-drawer"), null);
  fireEvent.click(toolTrigger);
  const drawer = view.getByTestId("agent-tool-row-detail-drawer");
  assert.ok((drawer.textContent || "").includes("CRS=EPSG:32648, bands=3"));
  fireEvent.click(toolTrigger);
  assert.strictEqual(view.queryByTestId("agent-tool-row-detail-drawer"), null);
});

test("4. Calm live-status footer row shows Thinking while active and hides cleanly once completed", () => {
  function LiveFooterHarness() {
    const [active, setActive] = useState(true);
    return (
      <I18nProvider>
        <div>
          <button
            type="button"
            data-testid="complete-turn-btn"
            onClick={() => setActive(false)}
          >
            Complete
          </button>
          <TurnLiveStatusFooter
            isActive={active}
            liveReasoningText="Synthesizing spatial coverage across three ascending tracks."
          />
        </div>
      </I18nProvider>
    );
  }

  // ZH live state
  setLocale("zh-CN");
  const zhView = render(<LiveFooterHarness />);
  const zhFooter = zhView.getByTestId("agent-turn-live-status-footer");
  const zhToggle = zhView.getByTestId("agent-turn-live-status-toggle");
  assert.strictEqual(zhToggle.textContent, "思考中");
  assert.strictEqual(zhView.queryByTestId("agent-turn-live-reasoning-stream"), null);

  // Clicking expands live reasoning stream inline
  fireEvent.click(zhToggle);
  assert.ok(
    (zhView.getByTestId("agent-turn-live-reasoning-stream").textContent || "").includes(
      "Synthesizing spatial coverage"
    )
  );

  // Completing hides the live footer cleanly
  fireEvent.click(zhView.getByTestId("complete-turn-btn"));
  assert.strictEqual(zhView.queryByTestId("agent-turn-live-status-footer"), null);
  assert.strictEqual(zhFooter.isConnected, false);
  cleanup();

  // EN live state
  setLocale("en");
  const enView = render(<LiveFooterHarness />);
  assert.strictEqual(enView.getByTestId("agent-turn-live-status-toggle").textContent, "Thinking");
  fireEvent.click(enView.getByTestId("complete-turn-btn"));
  assert.strictEqual(enView.queryByTestId("agent-turn-live-status-footer"), null);
});
