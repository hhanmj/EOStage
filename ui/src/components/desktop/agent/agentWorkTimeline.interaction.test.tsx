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
import React, { act, useState } from "react";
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
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import type { StreamItem, StreamToolGroupItem } from "@/shell/api/agentStreamLogic";
import { resolveAgentToolDisplayName } from "@/shell/api/agentLogic";
import {
  AgentThinkingCard,
  TurnLiveStatusFooter,
  UnifiedTurnProcessHeader,
} from "./AgentThinkingCard";
import { createLiveDeltaStore } from "./liveDeltaStore";
import {
  AgentToolGroupCard,
  computeSubagentGroupWallClockMs,
} from "../AgentToolGroupCard";

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;

const desktopWorkbenchHooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url.endsWith("/DesktopAgentWorkbench.tsx") || url.endsWith("/WorkbenchMap.tsx")) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), {
          loader: url.endsWith(".ts") ? "ts" : "tsx",
          format: "esm",
          jsx: "automatic",
        }).code,
      };
    }
    return nextLoad(url, context);
  },
});

const { ActiveEmbeddedLiveDeltaLeaf, TurnWorkProcessTree } = await import(
  "../DesktopAgentWorkbench"
);
desktopWorkbenchHooks.deregister();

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
  assert.ok(
    (subagentToggle.textContent || "").includes("23 秒"),
    `Parallel subagents must use wall-clock span (23 秒), got: ${subagentToggle.textContent}`
  );
  assert.ok(!(subagentToggle.textContent || "").includes("46 秒"));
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

test("5. [P1-1] Historical reloaded turn with old startedAtMs and durationMs=0 never explodes to hours/days and never ticks", async () => {
  setLocale("zh-CN");
  const dayAgoMs = Date.now() - 86_400_000;

  const zhView = render(
    <I18nProvider>
      <div>
        <UnifiedTurnProcessHeader
          turnKey="t-historical-zh"
          isActive={false}
          isExpanded={false}
          onToggle={() => {}}
          startedAtMs={dayAgoMs}
          durationMs={0}
          toolStepCount={2}
          latestActionSummary="查询开放地理数据"
        />
        <AgentThinkingCard
          status="done"
          thinkingText="Historical reasoning trace without persisted duration."
          startedAtMs={dayAgoMs}
          outerActive={false}
          embeddedInTurn
        />
      </div>
    </I18nProvider>
  );

  const elapsedNode = zhView.getByTestId("agent-turn-elapsed-header");
  const initialText = elapsedNode.textContent || "";
  assert.strictEqual(initialText, "已工作 1 秒");
  assert.strictEqual(elapsedNode.getAttribute("data-work-ms"), "0");
  assert.ok(!initialText.includes("小时"), `Historical reload must not show hours, got: ${initialText}`);
  assert.ok(!initialText.includes("分"), `Historical reload must not show minutes, got: ${initialText}`);

  const thinkCard = zhView.getByTestId("agent-thinking-card");
  assert.strictEqual(thinkCard.getAttribute("data-thinking-ms"), "0");

  // Wait > 350ms to confirm no interval tick mutates elapsed time
  await new Promise((resolve) => setTimeout(resolve, 350));
  assert.strictEqual(elapsedNode.textContent, "已工作 1 秒");
  assert.strictEqual(elapsedNode.getAttribute("data-work-ms"), "0");
  cleanup();

  setLocale("en");
  const enView = render(
    <I18nProvider>
      <UnifiedTurnProcessHeader
        turnKey="t-historical-en"
        isActive={false}
        isExpanded={false}
        onToggle={() => {}}
        startedAtMs={dayAgoMs}
        durationMs={0}
        toolStepCount={1}
        latestActionSummary="Query open geodata"
      />
    </I18nProvider>
  );
  const enText = enView.getByTestId("agent-turn-elapsed-header").textContent || "";
  assert.strictEqual(enText, "Worked 1s");
  assert.ok(!/\d+h|\d+m/.test(enText), `Historical EN reload must not show hours/minutes, got: ${enText}`);
});

test("6. [P1-2] EN/JA locales never leak hardcoded Simplified Chinese or raw snake_case tool IDs", () => {
  const toolIds = [
    "goal_manifest",
    "toolset_activate",
    "open_geodata_query",
    "geo_compute",
    "invoke_subagent",
    "read_file",
    "skill_read_resource",
  ];

  for (const loc of ["zh-CN", "en", "ja"] as const) {
    setLocale(loc);
    for (const id of toolIds) {
      const name = resolveAgentToolDisplayName(id);
      assert.notStrictEqual(name, id, `${id} must not leak raw snake_case in ${loc}`);
      assert.ok(!name.includes("_"), `${id} display name must not contain underscores in ${loc}: ${name}`);
    }
  }

  const sampleGroup: StreamToolGroupItem = {
    kind: "tool_group",
    seq: 1,
    run_id: "run-i18n",
    status: "running",
    rounds: [
      {
        run_id: "run-i18n",
        call_id: "call-geo-1",
        tool_id: "open_geodata_query",
        status: "running",
        input_summary: "dataset=copernicus_dem",
        output_summary: "Found 4 DEM tiles",
      } as any,
    ],
  };

  // EN check
  setLocale("en");
  const enView = render(
    <I18nProvider>
      <AgentToolGroupCard item={sampleGroup} defaultExpanded />
    </I18nProvider>
  );
  const enCardText = enView.getByTestId("agent-tool-group-card").textContent || "";
  assert.ok(enCardText.includes("Running: Query open geodata"), `Expected EN running hint, got: ${enCardText}`);
  assert.ok(!enCardText.includes("正在执行"));
  assert.ok(!enCardText.includes("查询开放地理"));
  fireEvent.click(enView.getByTestId("agent-tool-row-trigger"));
  const enDrawer = enView.getByTestId("agent-tool-row-detail-drawer").textContent || "";
  assert.ok(enDrawer.includes("Input:"), `Expected EN Input label, got: ${enDrawer}`);
  assert.ok(enDrawer.includes("Output:"), `Expected EN Output label, got: ${enDrawer}`);
  assert.ok(!enDrawer.includes("传入参数") && !enDrawer.includes("返回结果"));
  cleanup();

  // JA check
  setLocale("ja");
  const jaView = render(
    <I18nProvider>
      <AgentToolGroupCard item={sampleGroup} defaultExpanded />
    </I18nProvider>
  );
  const jaCardText = jaView.getByTestId("agent-tool-group-card").textContent || "";
  assert.ok(jaCardText.includes("実行中：オープン地理データを検索"), `Expected JA running hint, got: ${jaCardText}`);
  assert.ok(!jaCardText.includes("正在执行"));
  fireEvent.click(jaView.getByTestId("agent-tool-row-trigger"));
  const jaDrawer = jaView.getByTestId("agent-tool-row-detail-drawer").textContent || "";
  assert.ok(jaDrawer.includes("入力パラメータ："), `Expected JA input label, got: ${jaDrawer}`);
  assert.ok(jaDrawer.includes("実行結果："), `Expected JA output label, got: ${jaDrawer}`);
  assert.ok(!jaDrawer.includes("传入参数") && !jaDrawer.includes("返回结果"));
});

test("7. [P2-1] TurnLiveStatusFooter omits dead chevron when liveReasoningText is empty and suppresses duplicate row when expanded", () => {
  setLocale("zh-CN");

  // Empty liveReasoningText -> calm non-expandable indicator, zero button/chevron
  const emptyView = render(
    <I18nProvider>
      <TurnLiveStatusFooter isActive liveReasoningText="" />
    </I18nProvider>
  );
  const indicator = emptyView.getByTestId("agent-turn-live-status-indicator");
  assert.strictEqual(indicator.textContent, "思考中");
  assert.strictEqual(emptyView.queryByTestId("agent-turn-live-status-toggle"), null);
  assert.strictEqual(indicator.querySelectorAll("svg").length, 1, "Only Brain icon should render without a dead chevron");
  cleanup();

  // Expanded TurnWorkProcessTree with embedded live reasoning suppresses duplicate outer footer
  const dedupeView = render(
    <I18nProvider>
      <TurnWorkProcessTree
        turnKey="t-dedupe"
        isActive
        isExpanded
        onToggle={() => {}}
        startedAtMs={Date.now() - 2000}
        durationMs={0}
        toolStepCount={1}
        runningToolHint={null}
        liveReasoningText="Inspecting track geometry..."
        liveThinkingStatus="thinking"
        hasEmbeddedLiveLeaf
      >
        <AgentThinkingCard
          status="thinking"
          thinkingText="Inspecting track geometry..."
          embeddedInTurn
        />
      </TurnWorkProcessTree>
    </I18nProvider>
  );
  assert.strictEqual(dedupeView.queryByTestId("agent-turn-live-status-footer"), null);
  assert.strictEqual(dedupeView.queryAllByTestId("agent-thinking-card").length, 1);
});

test("8. [P2-2] Mixed tool+subagent group collapses contiguous subagents and uses wall-clock span", () => {
  setLocale("zh-CN");

  // Unit check for computeSubagentGroupWallClockMs with overlapping timestamps vs durations-only
  assert.strictEqual(
    computeSubagentGroupWallClockMs([
      { tool_id: "invoke_subagent", duration_ms: 23_000 } as any,
      { tool_id: "invoke_subagent", duration_ms: 23_000 } as any,
    ]),
    23_000
  );
  assert.strictEqual(
    computeSubagentGroupWallClockMs([
      { tool_id: "invoke_subagent", started_at_ms: 10_000, ended_at_ms: 30_000, duration_ms: 20_000 } as any,
      { tool_id: "invoke_subagent", started_at_ms: 15_000, ended_at_ms: 42_000, duration_ms: 27_000 } as any,
    ]),
    32_000
  );

  const mixedGroup: StreamToolGroupItem = {
    kind: "tool_group",
    seq: 10,
    run_id: "run-mixed",
    status: "done",
    rounds: [
      {
        run_id: "run-mixed",
        call_id: "call-read-pre",
        tool_id: "read_file",
        status: "done",
        duration_ms: 100,
        target_label: "/tmp/config.json",
      } as any,
      {
        run_id: "run-mixed",
        call_id: "call-sub-a",
        tool_id: "invoke_subagent",
        status: "done",
        duration_ms: 18_000,
        target_label: "Subagent A",
      } as any,
      {
        run_id: "run-mixed",
        call_id: "call-sub-b",
        tool_id: "invoke_subagent",
        status: "done",
        duration_ms: 22_000,
        target_label: "Subagent B",
      } as any,
      {
        run_id: "run-mixed",
        call_id: "call-geo-post",
        tool_id: "geo_compute",
        status: "done",
        duration_ms: 500,
        output_summary: "Computed stats",
      } as any,
    ],
  };

  const view = render(
    <I18nProvider>
      <AgentToolGroupCard item={mixedGroup} headless />
    </I18nProvider>
  );

  const subagentGroupToggle = view.getByTestId("agent-subagent-group-toggle");
  const summary = subagentGroupToggle.textContent || "";
  assert.ok(summary.includes("已启动 2 个子智能体"), `Expected grouped subagent header, got: ${summary}`);
  assert.ok(summary.includes("2 已完成"));
  assert.ok(summary.includes("22 秒"), `Expected wall-clock max 22 秒 (not 40 秒), got: ${summary}`);
  assert.ok(!summary.includes("40 秒"));

  // Regular tools before and after the subagent group remain visible inline
  const drawerText = view.getByTestId("agent-tool-drawer").textContent || "";
  assert.ok(drawerText.includes("读取了 config.json"));
  assert.ok(drawerText.includes("空间计算与分析"));
  assert.ok(!drawerText.includes("Subagent A"));

  // Expanding reveals both subagent rows
  fireEvent.click(subagentGroupToggle);
  const expandedText = view.getByTestId("agent-tool-drawer").textContent || "";
  assert.ok(expandedText.includes("Subagent A"));
  assert.ok(expandedText.includes("Subagent B"));
});

test("9. [Codex P2] Expanded active timeline preserves live footer after reasoning finishes (thinkingStatus=done) and suppresses only when a live thinking row is rendered", () => {
  setLocale("zh-CN");
  const store = createLiveDeltaStore();
  const runId = "run-live-transition";
  const sessionId = "sess-live-transition";
  const startedAtMs = Date.now() - 1500;
  const ensureStart = (_rid: string, candidate: number | null) => candidate ?? startedAtMs;

  function renderExpandedTree(classifiedItems: StreamItem[], hasEmbeddedLiveThinking = false) {
    return (
      <I18nProvider>
        <TurnWorkProcessTree
          turnKey="t-live-transition"
          turnRunId={runId}
          activeSessionId={sessionId}
          isActive
          isExpanded
          onToggle={() => {}}
          startedAtMs={startedAtMs}
          durationMs={0}
          toolStepCount={1}
          runningToolHint={null}
          liveDeltaStore={store}
          hasEmbeddedLiveLeaf
          hasEmbeddedLiveThinking={hasEmbeddedLiveThinking}
          classifiedItems={classifiedItems}
        >
          {classifiedItems.map((it, idx) =>
            it.kind === "thinking" ? (
              <AgentThinkingCard
                key={idx}
                status={it.status}
                thinkingText={it.text}
                outerActive
                embeddedInTurn
              />
            ) : null
          )}
          <ActiveEmbeddedLiveDeltaLeaf
            liveDeltaStore={store}
            activeRunId={runId}
            activeSessionId={sessionId}
            activeRunStartedAtMs={startedAtMs}
            classifiedItems={classifiedItems}
            outerActive
            stepDetailMode="concise"
          />
        </TurnWorkProcessTree>
      </I18nProvider>
    );
  }

  try {
    // Phase 1: reasoning is actively streaming (thinkingStatus="thinking") -> embedded live thinking row renders, outer footer suppressed (zero duplicate)
    store.applyDelta(
      {
        session_id: sessionId,
        run_id: runId,
        step_index: 0,
        kind: "thinking",
        delta: "Analyzing ascending Sentinel-1 burst overlap...",
        started_at_ms: startedAtMs,
      },
      ensureStart
    );
    store.flush();

    const view = render(renderExpandedTree([]));
    const liveCard = view.getByTestId("agent-thinking-card");
    assert.strictEqual(liveCard.getAttribute("data-thinking-status"), "thinking");
    assert.strictEqual(
      view.queryByTestId("agent-turn-live-status-footer"),
      null,
      "Footer must be suppressed while an actual live thinking row is rendered"
    );

    // Phase 2: reasoning ends and turn continues streaming text/tools -> reduceLiveDelta retains thinkingText with thinkingStatus="done"
    act(() => {
      store.applyDelta(
        {
          session_id: sessionId,
          run_id: runId,
          step_index: 0,
          kind: "thinking_end",
          duration_ms: 1200,
        },
        ensureStart
      );
      store.applyDelta(
        {
          session_id: sessionId,
          run_id: runId,
          step_index: 0,
          kind: "text",
          delta: "Preparing download plan...",
        },
        ensureStart
      );
      store.flush();
    });

    const doneCard = view.getByTestId("agent-thinking-card");
    assert.strictEqual(doneCard.getAttribute("data-thinking-status"), "done");
    const footerAfterDone = view.getByTestId("agent-turn-live-status-footer");
    assert.ok(footerAfterDone, "Live footer must remain visible after reasoning finishes during an active turn");
    assert.strictEqual(
      view.getByTestId("agent-turn-live-status-toggle").textContent,
      "思考中"
    );

    // Phase 3: ActiveEmbeddedLiveDeltaLeaf suppresses its card because classifiedItems already has the same step as static "done"
    act(() => {
      store.setImmediate({
        sessionId,
        runId,
        stepIndex: 0,
        thinkingStatus: "thinking",
        thinkingText: "Analyzing ascending Sentinel-1 burst overlap...",
        startedAtMs,
        durationMs: null,
        assistantText: "",
      });
    });
    const doneClassifiedItems: StreamItem[] = [
      {
        kind: "thinking",
        seq: 1,
        run_id: runId,
        step_index: 0,
        status: "done",
        text: "Analyzing ascending Sentinel-1 burst overlap...",
        started_at_ms: startedAtMs,
        thinking_ms: 1200,
      },
    ];
    view.rerender(renderExpandedTree(doneClassifiedItems, false));
    assert.strictEqual(view.queryAllByTestId("agent-thinking-card").length, 1);
    assert.strictEqual(
      view.getByTestId("agent-thinking-card").getAttribute("data-thinking-status"),
      "done"
    );
    assert.ok(
      view.getByTestId("agent-turn-live-status-footer"),
      "Live footer must remain visible when embedded leaf suppresses its card and classified item is static done"
    );

    // Phase 4: classifiedItems itself has an active live thinking row -> outer footer suppressed (zero duplicate)
    const liveClassifiedItems: StreamItem[] = [
      {
        kind: "thinking",
        seq: 1,
        run_id: runId,
        step_index: 0,
        status: "thinking",
        text: "Analyzing ascending Sentinel-1 burst overlap...",
        started_at_ms: startedAtMs,
        thinking_ms: null,
      },
    ];
    view.rerender(renderExpandedTree(liveClassifiedItems, true));
    assert.strictEqual(view.queryAllByTestId("agent-thinking-card").length, 1);
    assert.strictEqual(
      view.getByTestId("agent-thinking-card").getAttribute("data-thinking-status"),
      "thinking"
    );
    assert.strictEqual(
      view.queryByTestId("agent-turn-live-status-footer"),
      null,
      "Footer must be suppressed when a classified live thinking row is rendered inside the expanded timeline"
    );
  } finally {
    store.dispose();
  }
});
