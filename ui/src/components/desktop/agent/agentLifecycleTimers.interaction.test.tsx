/**
 * agentLifecycleTimers.interaction.test.tsx
 * 验证双层计时器严格收敛、挂起暂停、点击停止即时冻结，以及内层思考 <= 外层已工作数学不变量。
 */

import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "../../../test-utils/workbenchDesktopBridge";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView, AgentStreamEvent } from "@/lib/generated/v3-contracts";
import {
  AgentThinkingCard,
  UnifiedTurnProcessHeader,
  clampThinkingDurationMs,
  computeEffectiveWorkElapsedMs,
} from "./AgentThinkingCard";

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
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;

const hooks = registerHooks({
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
          loader: url.endsWith(".ts") ? "ts" : "tsx",
          format: "esm",
          jsx: "automatic",
        }).code,
      };
    }
    return nextLoad(url, context);
  },
});

const {
  DesktopAgentWorkbench,
  reconcileParkedClockLedger,
  computePausedOverlapMs,
  loadParkedClockCache,
  saveParkedClockCache,
  clearParkedClockCache,
} = await import("../DesktopAgentWorkbench");
hooks.deregister();

const defaultChannel: AgentChannelView = {
  id: "main",
  protocol: "chat_completions",
  base_url: "https://example.invalid/v1",
  model: "deepseek-reasoner",
  reasoning_mode: "default",
  models: [
    {
      id: "deepseek-reasoner",
      name: "DeepSeek R1",
      context_window: 65536,
      input_types: ["text"],
      reasoning_levels: [],
    },
  ],
  key_ready: true,
  is_default: true,
};

function installBridge(overrides: Partial<DesktopAgentBridge>) {
  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    channelsGet: async () => [defaultChannel],
    channelsModels: async () => ["deepseek-reasoner"],
    channelsProbeDraft: async () => ({
      result: { ok: true, code: null, status: null, model_count: 1 },
      models: ["deepseek-reasoner"],
    }),
    channelsSave: async () => [defaultChannel],
    sessionsList: async () => [
      {
        session_id: "sess-timer",
        title: "双层计时器验证",
        created_at: "2026-12-21T00:00:00.000Z",
        updated_at: "2026-12-21T00:00:10.000Z",
        run_ids: ["run-timer"],
      },
    ],
    sessionNew: async () => "sess-timer",
    streamPoll: async () => ({ events: [], cursor: 0 }),
    runsList: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
    ...overrides,
  } as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });
}

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
});

test("纯函数：挂起暂停扣除发呆时间、取消冻结静止、内层严格不超过外层", () => {
  // 活跃 4s
  assert.equal(
    computeEffectiveWorkElapsedMs({
      startedAtMs: 10_000,
      nowMs: 14_000,
    }),
    4_000
  );
  // 第 4s 进入挂起，等到第 60s 仍然静止在 4s
  assert.equal(
    computeEffectiveWorkElapsedMs({
      startedAtMs: 10_000,
      nowMs: 70_000,
      pauseStartedAtMs: 14_000,
    }),
    4_000
  );
  // 挂起 56s 后恢复并再工作 3s（共到 73s），有效工作时长 = 4s + 3s = 7s
  assert.equal(
    computeEffectiveWorkElapsedMs({
      startedAtMs: 10_000,
      nowMs: 73_000,
      pausedAccumMs: 56_000,
      pauseStartedAtMs: null,
    }),
    7_000
  );
  // 点击停止冻结在 71.5s，后续墙钟前进到 90s 仍冻结在 5.5s
  assert.equal(
    computeEffectiveWorkElapsedMs({
      startedAtMs: 10_000,
      nowMs: 90_000,
      pausedAccumMs: 56_000,
      frozenAtMs: 71_500,
    }),
    5_500
  );
  // 内层思考严格受外层上界钳制
  assert.equal(clampThinkingDurationMs(8_500, 5_500), 5_500);
  assert.equal(clampThinkingDurationMs(3_200, 5_500), 3_200);
});

test("组件级：外层非活跃时内层强制停表，且 displayedThinkingMs <= displayedWorkMs", async () => {
  const startMs = Date.now() - 2_000;
  const view = render(
    <div>
      <UnifiedTurnProcessHeader
        turnKey="turn-0"
        isActive={false}
        isExpanded={true}
        onToggle={() => {}}
        startedAtMs={startMs}
        durationMs={2_000}
        toolStepCount={1}
      />
      <AgentThinkingCard
        status="thinking"
        thinkingText="测试未闭合思考"
        startedAtMs={startMs - 5_000}
        durationMs={6_500}
        outerActive={false}
        maxDurationMs={2_000}
        embeddedInTurn={true}
      />
    </div>
  );

  const outer = view.getByTestId("agent-turn-process-toggle");
  const inner = view.getByTestId("agent-thinking-card");

  assert.equal(outer.getAttribute("data-turn-active"), "false");
  assert.equal(inner.getAttribute("data-thinking-status"), "done");

  const outerMs0 = Number(outer.getAttribute("data-work-ms"));
  const innerMs0 = Number(inner.getAttribute("data-thinking-ms"));
  assert.ok(innerMs0 <= outerMs0, `内层思考 ${innerMs0}ms 不得超过外层已工作 ${outerMs0}ms`);

  // 等待 300ms 验证双层计时器均完全静止
  await new Promise((r) => setTimeout(r, 300));
  assert.equal(Number(outer.getAttribute("data-work-ms")), outerMs0);
  assert.equal(Number(inner.getAttribute("data-thinking-ms")), innerMs0);
});

test("工作台交互：等待确认卡挂起态暂停外层活跃读秒", async () => {
  const startedIso = new Date(Date.now() - 3_000).toISOString();
  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      ts: startedIso,
      kind: "message",
      payload: { run_id: "run-parked", role: "user", text: "下载这批影像", context: null },
    },
    {
      seq: 2,
      ts: startedIso,
      kind: "thinking",
      payload: {
        run_id: "run-parked",
        step_index: 0,
        status: "done",
        text: "先整理下载方案。",
        started_at_ms: Date.now() - 3_000,
        thinking_ms: 1_200,
      },
    },
    {
      seq: 3,
      ts: startedIso,
      kind: "confirm_card",
      payload: {
        run_id: "run-parked",
        plan_id: "plan-1",
        plan_hash: "hash-1",
        approval: { decision: "manual", mode: "confirm_changes", reasons: ["download"] },
        auto_executed: false,
        snapshot: {
          source: "asf",
          source_display_name_zh: "ASF",
          scene_count: 2,
          estimated_bytes: 1024,
        },
      },
    },
  ];

  installBridge({
    streamPoll: async (_sid, cursor) =>
      cursor === 0 ? { events, cursor: 3 } : { events: [], cursor: 3 },
    runsList: async () => [
      {
        run_id: "run-parked",
        session_id: "sess-timer",
        status: "running",
        started_at: startedIso,
        ended_at: null,
      },
    ],
  });

  const view = render(<DesktopAgentWorkbench openSessionId="sess-timer" />);
  const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));

  await waitFor(() => {
    assert.equal(toggle.getAttribute("data-turn-paused"), "true");
    assert.equal(toggle.getAttribute("data-turn-active"), "false");
  });

  // 等待挂起起点 effect 落稳后采样，再等待 300ms 验证外层计时器完全静止
  await new Promise((r) => setTimeout(r, 50));
  const msBefore = Number(toggle.getAttribute("data-work-ms"));
  await new Promise((r) => setTimeout(r, 300));
  const msAfter = Number(toggle.getAttribute("data-work-ms"));
  assert.equal(msAfter, msBefore, "挂起等待确认期间外层计时器必须静止");
});

test("工作台交互：点击停止按钮立即冻结双层计时器且不等待后端 RPC 返回", async () => {
  const startedMs = Date.now() - 2_500;
  const startedIso = new Date(startedMs).toISOString();
  const cancelCalls: string[] = [];
  let resolveCancel!: (v: boolean) => void;
  const pendingCancel = new Promise<boolean>((resolve) => {
    resolveCancel = resolve;
  });

  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      ts: startedIso,
      kind: "message",
      payload: { run_id: "run-stop-freeze", role: "user", text: "检索并分析", context: null },
    },
    {
      seq: 2,
      ts: startedIso,
      kind: "thinking",
      payload: {
        run_id: "run-stop-freeze",
        step_index: 0,
        status: "thinking",
        text: "持续推理中...",
        started_at_ms: startedMs,
      },
    },
  ];

  installBridge({
    streamPoll: async (_sid, cursor) =>
      cursor === 0 ? { events, cursor: 2 } : { events: [], cursor: 2 },
    runsList: async () => [
      {
        run_id: "run-stop-freeze",
        session_id: "sess-timer",
        status: "running",
        started_at: startedIso,
        ended_at: null,
      },
    ],
    runCancel: async (runId: string) => {
      cancelCalls.push(runId);
      return pendingCancel;
    },
  });

  const view = render(<DesktopAgentWorkbench openSessionId="sess-timer" />);
  const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
  await waitFor(() => assert.equal(toggle.getAttribute("data-turn-active"), "true"));

  const stopBtn = view
    .getAllByTestId("agent-send-btn")
    .find((b) => b.getAttribute("data-action-mode") === "stop");
  assert.ok(stopBtn, "运行中应显示停止按钮");

  fireEvent.click(stopBtn as HTMLElement);

  // 即使 runCancel 尚未 resolve，前端必须立刻进入冻结态
  await waitFor(() => {
    assert.equal(toggle.getAttribute("data-turn-cancelling"), "true");
    assert.equal(toggle.getAttribute("data-turn-active"), "false");
  });
  assert.deepEqual(cancelCalls, ["run-stop-freeze"]);

  const frozenWorkMs = Number(toggle.getAttribute("data-work-ms"));
  const innerCard = view.getByTestId("agent-thinking-card");
  assert.equal(innerCard.getAttribute("data-thinking-status"), "done");
  const frozenThinkingMs = Number(innerCard.getAttribute("data-thinking-ms"));
  assert.ok(
    frozenThinkingMs <= frozenWorkMs,
    `冻结态内层思考 ${frozenThinkingMs}ms 不得超过外层已工作 ${frozenWorkMs}ms`
  );

  await new Promise((r) => setTimeout(r, 300));
  assert.equal(Number(toggle.getAttribute("data-work-ms")), frozenWorkMs);
  assert.equal(Number(innerCard.getAttribute("data-thinking-ms")), frozenThinkingMs);

  resolveCancel(true);
});

test("组件级回归：挂起恢复后后续步骤思考块拥有自身 startedAtMs，不得误扣历史 pausedAccumMs 卡死 0.0 秒", () => {
  const now = Date.now();
  // 整轮 55s 前开始：Step 0 思考 2s -> 确认卡挂起 50s -> 恢复后 Step 1 思考了 3s
  const turnStartMs = now - 55_000;
  const step1StartMs = now - 3_000;
  const outerWorkClock = {
    startedAtMs: turnStartMs,
    pausedAccumMs: 50_000,
    pauseStartedAtMs: null,
    frozenAtMs: null,
  };

  const view = render(
    <div>
      <AgentThinkingCard
        status="thinking"
        thinkingText="恢复后的 Step 1 思考"
        startedAtMs={step1StartMs}
        outerActive={true}
        outerWorkClock={outerWorkClock}
        embeddedInTurn={true}
      />
      <AgentThinkingCard
        status="thinking"
        thinkingText="复用整轮起点的占位思考"
        startedAtMs={turnStartMs}
        outerActive={true}
        outerWorkClock={outerWorkClock}
        embeddedInTurn={true}
      />
    </div>
  );

  const cards = view.getAllByTestId("agent-thinking-card");
  assert.equal(cards.length, 2);

  // Step 1 自身耗时约 3_000ms，绝不能因为扣掉 50_000ms 而卡死在 0ms
  const step1Ms = Number(cards[0].getAttribute("data-thinking-ms"));
  assert.ok(
    step1Ms >= 2_500 && step1Ms <= 5_500,
    `恢复后 Step 1 思考耗时应约为 3000ms 且 <= 外层有效 5000ms，实际 ${step1Ms}ms`
  );

  // 复用整轮起点的占位卡仍需扣除 50_000ms 暂停时长，约为 5_000ms
  const fallbackMs = Number(cards[1].getAttribute("data-thinking-ms"));
  assert.ok(
    fallbackMs >= 4_500 && fallbackMs <= 5_500,
    `复用整轮起点的占位卡应扣除 50000ms 暂停，实际 ${fallbackMs}ms`
  );
});

test("工作台回归：时间线内嵌思考卡受外层上界钳制且终态轮次不再注入动态 outerWorkClock", async () => {
  const startMs = Date.now() - 4_000;
  const startedIso = new Date(startMs).toISOString();
  const endedIso = new Date(startMs + 2_000).toISOString();

  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      ts: startedIso,
      kind: "message",
      payload: { run_id: "run-settled", role: "user", text: "分析任务状态", context: null },
    },
    {
      seq: 2,
      ts: startedIso,
      kind: "tool_round",
      payload: {
        run_id: "run-settled",
        call_id: "call-1",
        tool_id: "list_tasks",
        status: "done",
        duration_ms: 800,
        summary_zh: "列出任务",
      },
    },
    {
      seq: 3,
      ts: endedIso,
      kind: "message",
      payload: {
        run_id: "run-settled",
        role: "assistant",
        text: "先看一下中间结果。",
        thinking_text: "中间过渡思考文本",
        thinking_ms: 1_500,
      },
    },
    {
      seq: 4,
      ts: endedIso,
      kind: "conclusion",
      payload: {
        run_id: "run-settled",
        text: "最终结论：任务已完成。",
        thinking_text: "结论阶段内嵌思考文本",
        thinking_ms: 900,
        claims: [],
        verified: true,
      },
    },
  ];

  installBridge({
    streamPoll: async (_sid, cursor) =>
      cursor === 0 ? { events, cursor: 4 } : { events: [], cursor: 4 },
    runsList: async () => [
      {
        run_id: "run-settled",
        session_id: "sess-timer",
        status: "completed",
        started_at: startedIso,
        ended_at: endedIso,
      },
    ],
  });

  const view = render(<DesktopAgentWorkbench openSessionId="sess-timer" />);
  const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));

  // 展开折叠的时间线，验证内嵌的中间过渡思考卡与结论思考卡
  fireEvent.click(toggle);

  const cards = await waitFor(() => {
    const found = view.getAllByTestId("agent-thinking-card");
    assert.ok(found.length >= 2, `期望至少 2 张内嵌思考卡，实际 ${found.length}`);
    return found;
  });

  const outerMs0 = Number(toggle.getAttribute("data-work-ms"));
  assert.ok(
    outerMs0 >= 3_200,
    `外层耗时应计入工具(800ms)+中间思考(1500ms)+结论思考(900ms)=3200ms，实际 ${outerMs0}ms`
  );
  const innerMs0 = cards.map((card) => Number(card.getAttribute("data-thinking-ms")));
  for (const ms of innerMs0) {
    assert.ok(
      ms <= outerMs0,
      `内嵌思考卡耗时 ${ms}ms 不得超过外层已工作 ${outerMs0}ms`
    );
  }

  // 等待 300ms 确认已终态落定的轮次内外数值完全静止不跳变
  await new Promise((r) => setTimeout(r, 300));
  assert.equal(Number(toggle.getAttribute("data-work-ms")), outerMs0);
  const innerMs1 = view
    .getAllByTestId("agent-thinking-card")
    .map((card) => Number(card.getAttribute("data-thinking-ms")));
  assert.deepEqual(innerMs1, innerMs0);
});

test("纯函数回归：挂起运行被取消或被新消息替换时必须结算旧 run 的暂停区间", () => {
  const t0 = 1_000_000;
  // 工作 5s 后进入挂起
  const parked = reconcileParkedClockLedger(
    {},
    {
      activeRunId: "run-old",
      activeRunParked: true,
      nowMs: t0 + 5_000,
    }
  );
  assert.equal(parked["run-old"].pausedAccumMs, 0);
  assert.equal(parked["run-old"].pauseStartedAtMs, t0 + 5_000);
  assert.deepEqual(parked["run-old"].intervals, [
    { startMs: t0 + 5_000, endMs: null },
  ]);

  // 场景 1：挂起 120s 后被取消，activeRunId 变为 null
  const afterCancel = reconcileParkedClockLedger(parked, {
    activeRunId: null,
    activeRunParked: false,
    nowMs: t0 + 125_000,
    terminalEndMsByRun: new Map([["run-old", t0 + 125_000]]),
  });
  assert.equal(afterCancel["run-old"].pausedAccumMs, 120_000);
  assert.equal(afterCancel["run-old"].pauseStartedAtMs, null);
  assert.deepEqual(afterCancel["run-old"].intervals, [
    { startMs: t0 + 5_000, endMs: t0 + 125_000 },
  ]);
  const workMsAfterCancel = 125_000 - afterCancel["run-old"].pausedAccumMs;
  assert.equal(workMsAfterCancel, 5_000);

  // 场景 2：挂起 120s 后被新消息替换，activeRunId 切换为 run-new（即使旧 run 尚未返回 ended_at）
  const afterSupersede = reconcileParkedClockLedger(parked, {
    activeRunId: "run-new",
    activeRunParked: false,
    nowMs: t0 + 125_000,
  });
  assert.equal(afterSupersede["run-old"].pausedAccumMs, 120_000);
  assert.equal(afterSupersede["run-old"].pauseStartedAtMs, null);
  assert.deepEqual(afterSupersede["run-old"].intervals, [
    { startMs: t0 + 5_000, endMs: t0 + 125_000 },
  ]);
  const workMsAfterSupersede = 125_000 - afterSupersede["run-old"].pausedAccumMs;
  assert.equal(workMsAfterSupersede, 5_000);
});

test("P1-3: continuation segment pause overlap subtracts only pauses inside the continuation segment", () => {
  let ledger = reconcileParkedClockLedger(
    {},
    { activeRunId: "run-1", activeRunParked: true, nowMs: 2_000 }
  );
  ledger = reconcileParkedClockLedger(ledger, {
    activeRunId: "run-1",
    activeRunParked: false,
    nowMs: 22_000,
  });
  assert.equal(ledger["run-1"].pausedAccumMs, 20_000);

  // Confirm card pause inside continuation [25_000, 70_000]
  ledger = reconcileParkedClockLedger(ledger, {
    activeRunId: "run-1",
    activeRunParked: true,
    nowMs: 25_000,
  });
  ledger = reconcileParkedClockLedger(ledger, {
    activeRunId: "run-1",
    activeRunParked: false,
    nowMs: 70_000,
  });
  assert.equal(ledger["run-1"].pausedAccumMs, 65_000);

  // Continuation [22_000, 72_000] subtracts ONLY 45_000ms (confirm wait), never the 20_000ms question wait
  const overlap = computePausedOverlapMs(ledger["run-1"].intervals, 22_000, 72_000);
  assert.equal(overlap, 45_000);
  assert.equal(72_000 - 22_000 - overlap, 5_000);

  // Live mode (segEndMs === null) excludes still-open pause interval from closed accum
  const openLedger = reconcileParkedClockLedger(ledger, {
    activeRunId: "run-1",
    activeRunParked: true,
    nowMs: 75_000,
  });
  assert.equal(computePausedOverlapMs(openLedger["run-1"].intervals, 22_000, null), 45_000);
});

test("Bonus #6: parkedClockSessionCache persists pause intervals across unmounts and enforces 128-entry cap", () => {
  clearParkedClockCache();
  saveParkedClockCache({
    "run-persist": {
      pausedAccumMs: 12_000,
      pauseStartedAtMs: 50_000,
      intervals: [
        { startMs: 10_000, endMs: 22_000 },
        { startMs: 50_000, endMs: null },
      ],
    },
  });
  const loaded = loadParkedClockCache();
  assert.equal(loaded["run-persist"]?.pausedAccumMs, 12_000);
  assert.equal(loaded["run-persist"]?.pauseStartedAtMs, 50_000);
  assert.equal(loaded["run-persist"]?.intervals?.length, 2);

  // Enforce bounded LRU cap of 128 entries
  const bulk: Record<string, { pausedAccumMs: number; pauseStartedAtMs: null }> = {};
  for (let i = 0; i < 140; i++) {
    bulk[`run-cap-${i}`] = { pausedAccumMs: i, pauseStartedAtMs: null };
  }
  saveParkedClockCache(bulk);
  const capped = loadParkedClockCache();
  assert.equal(Object.keys(capped).length, 128);
  assert.equal(capped["run-persist"], undefined);
  assert.equal(capped["run-cap-139"]?.pausedAccumMs, 139);
  clearParkedClockCache();
});

test("工作台回归：工作 5s 后挂起 120s 再被取消，完成态工作时长保持约 5s 而非 125s", async () => {
  const t0 = Date.parse("2026-12-21T00:00:00.000Z");
  const startedIso = new Date(t0).toISOString();
  const endedIso = new Date(t0 + 125_000).toISOString();
  const realDateNow = Date.now;
  let virtualNow = t0 + 5_000;
  Date.now = () => virtualNow;

  try {
    let cancelled = false;
    const baseEvents: AgentStreamEvent[] = [
      {
        seq: 1,
        ts: startedIso,
        kind: "message",
        payload: { run_id: "run-park-cancel", role: "user", text: "下载这批影像", context: null },
      },
      {
        seq: 2,
        ts: startedIso,
        kind: "thinking",
        payload: {
          run_id: "run-park-cancel",
          step_index: 0,
          status: "done",
          text: "已整理下载计划。",
          started_at_ms: t0,
          thinking_ms: 1_500,
        },
      },
      {
        seq: 3,
        ts: new Date(t0 + 5_000).toISOString(),
        kind: "confirm_card",
        payload: {
          run_id: "run-park-cancel",
          plan_id: "plan-cancel-1",
          plan_hash: "hash-cancel-1",
          approval: { decision: "manual", mode: "confirm_changes", reasons: ["download"] },
          auto_executed: false,
          snapshot: {
            source: "asf",
            source_display_name_zh: "ASF",
            scene_count: 2,
            estimated_bytes: 1024,
          },
        },
      },
    ];
    const cancelEvent: AgentStreamEvent = {
      seq: 4,
      ts: endedIso,
      kind: "error",
      payload: {
        run_id: "run-park-cancel",
        code: "cancelled",
        status: "cancelled",
        message_zh: "已取消当前运行",
      },
    };

    installBridge({
      streamPoll: async (_sid, cursor) => {
        const all = cancelled ? [...baseEvents, cancelEvent] : baseEvents;
        const fresh = all.filter((e) => e.seq > cursor);
        return { events: fresh, cursor: all[all.length - 1].seq };
      },
      runsList: async () => [
        {
          run_id: "run-park-cancel",
          session_id: "sess-timer",
          status: cancelled ? "cancelled" : "running",
          started_at: startedIso,
          ended_at: cancelled ? endedIso : null,
        },
      ],
    });

    const view = render(<DesktopAgentWorkbench openSessionId="sess-timer" />);
    const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
    await waitFor(() => {
      assert.equal(toggle.getAttribute("data-turn-paused"), "true");
      assert.equal(toggle.getAttribute("data-turn-active"), "false");
    });

    // 挂起等待 120s 后取消该运行
    virtualNow = t0 + 125_000;
    cancelled = true;

    await waitFor(
      () => {
        assert.equal(toggle.getAttribute("data-turn-paused"), "false");
        assert.equal(toggle.getAttribute("data-turn-active"), "false");
        const finalWorkMs = Number(toggle.getAttribute("data-work-ms"));
        assert.ok(
          finalWorkMs >= 4_500 && finalWorkMs <= 6_000,
          `挂起 120s 后取消的完成态工作时长应约为 5000ms（不得包含 120s 发呆），实际 ${finalWorkMs}ms`
        );
      },
      { timeout: 4_000 }
    );
  } finally {
    Date.now = realDateNow;
  }
});

test("工作台回归：工作 5s 后挂起 120s 再被新消息替换，旧轮次工作时长保持约 5s 而非 125s", async () => {
  const t0 = Date.parse("2026-12-21T00:00:00.000Z");
  const startedIso = new Date(t0).toISOString();
  const supersededIso = new Date(t0 + 125_000).toISOString();
  const realDateNow = Date.now;
  let virtualNow = t0 + 5_000;
  Date.now = () => virtualNow;

  try {
    let superseded = false;
    const oldEvents: AgentStreamEvent[] = [
      {
        seq: 1,
        ts: startedIso,
        kind: "message",
        payload: { run_id: "run-park-old", role: "user", text: "下载第一批影像", context: null },
      },
      {
        seq: 2,
        ts: startedIso,
        kind: "thinking",
        payload: {
          run_id: "run-park-old",
          step_index: 0,
          status: "done",
          text: "整理第一批下载方案。",
          started_at_ms: t0,
          thinking_ms: 1_500,
        },
      },
      {
        seq: 3,
        ts: new Date(t0 + 5_000).toISOString(),
        kind: "confirm_card",
        payload: {
          run_id: "run-park-old",
          plan_id: "plan-old-1",
          plan_hash: "hash-old-1",
          approval: { decision: "manual", mode: "confirm_changes", reasons: ["download"] },
          auto_executed: false,
          snapshot: {
            source: "asf",
            source_display_name_zh: "ASF",
            scene_count: 2,
            estimated_bytes: 1024,
          },
        },
      },
    ];
    const newEvents: AgentStreamEvent[] = [
      {
        seq: 4,
        ts: supersededIso,
        kind: "error",
        payload: {
          run_id: "run-park-old",
          code: "cancelled",
          status: "cancelled",
          message_zh: "已被新消息替换",
        },
      },
      {
        seq: 5,
        ts: supersededIso,
        kind: "message",
        payload: { run_id: "run-supersede-new", role: "user", text: "改查另一个区域", context: null },
      },
      {
        seq: 6,
        ts: supersededIso,
        kind: "thinking",
        payload: {
          run_id: "run-supersede-new",
          step_index: 0,
          status: "thinking",
          text: "正在处理新消息...",
          started_at_ms: t0 + 125_000,
        },
      },
    ];

    installBridge({
      streamPoll: async (_sid, cursor) => {
        const all = superseded ? [...oldEvents, ...newEvents] : oldEvents;
        const fresh = all.filter((e) => e.seq > cursor);
        return { events: fresh, cursor: all[all.length - 1].seq };
      },
      runsList: async () =>
        superseded
          ? [
              {
                run_id: "run-park-old",
                session_id: "sess-timer",
                status: "cancelled",
                started_at: startedIso,
                ended_at: supersededIso,
              },
              {
                run_id: "run-supersede-new",
                session_id: "sess-timer",
                status: "running",
                started_at: supersededIso,
                ended_at: null,
              },
            ]
          : [
              {
                run_id: "run-park-old",
                session_id: "sess-timer",
                status: "running",
                started_at: startedIso,
                ended_at: null,
              },
            ],
    });

    const view = render(<DesktopAgentWorkbench openSessionId="sess-timer" />);
    const firstToggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
    await waitFor(() => {
      assert.equal(firstToggle.getAttribute("data-turn-paused"), "true");
      assert.equal(firstToggle.getAttribute("data-turn-active"), "false");
    });

    // 挂起 120s 后新消息到达，activeRunId 切换为 run-supersede-new
    virtualNow = t0 + 125_000;
    superseded = true;

    await waitFor(
      () => {
        const toggles = view.getAllByTestId("agent-turn-process-toggle");
        assert.equal(toggles.length, 2, "应同时渲染旧轮次与新轮次");
        const oldWorkMs = Number(toggles[0].getAttribute("data-work-ms"));
        assert.ok(
          oldWorkMs >= 4_500 && oldWorkMs <= 6_000,
          `挂起 120s 后被新消息替换的旧轮次工作时长应约为 5000ms（不得包含 120s 发呆），实际 ${oldWorkMs}ms`
        );
      },
      { timeout: 4_000 }
    );
  } finally {
    Date.now = realDateNow;
  }
});
