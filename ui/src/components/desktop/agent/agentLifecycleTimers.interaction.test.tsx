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

const { DesktopAgentWorkbench } = await import("../DesktopAgentWorkbench");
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
