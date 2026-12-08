/**
 * agentTurnCoalesce.interaction.test.tsx
 * Item 29 回归：多步工具调用回合的中间过渡回复必须折入「轮次工作过程时间线」，
 * 折叠态外层只保留唯一最终回答 + 唯一 [复制]/[重试] 操作栏，展开态仍可逐条查看
 * 中间步骤正文、推理与工具调用。
 */

import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { act } from "react";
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
import { emitLocalDesktopHostEvent } from "@/lib/desktopHostEvents";
import { setWorkStepsPrefs } from "@/lib/performanceAndUsagePrefs";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView, AgentStreamEvent } from "@/lib/generated/v3-contracts";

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
    if (
      specifier === "react-leaflet" ||
      specifier === "@/components/map/leafletBindings" ||
      specifier.includes("leafletBindings")
    ) {
      return {
        url: new URL("../../../../tests/reactLeafletBoundaryStub.tsx", import.meta.url).href,
        shortCircuit: true,
      };
    }
    if (specifier === "leaflet") {
      return {
        url: new URL("../../../../tests/leafletBoundaryStub.ts", import.meta.url).href,
        shortCircuit: true,
      };
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (
      url.endsWith("/DesktopAgentWorkbench.tsx") ||
      url.endsWith("/WorkbenchMap.tsx") ||
      url.endsWith("/reactLeafletBoundaryStub.tsx") ||
      url.endsWith("/leafletBoundaryStub.ts")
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
        session_id: "sess-coalesce",
        title: "多步工具调用回归",
        created_at: "2026-11-11T00:00:00Z",
        updated_at: "2026-11-11T00:00:30Z",
        run_ids: ["run-1"],
      },
    ],
    sessionNew: async () => "sess-coalesce",
    streamPoll: async () => ({ events: [], cursor: 0 }),
    runsList: async () => [
      {
        run_id: "run-1",
        session_id: "sess-coalesce",
        status: "completed",
        started_at: "2026-11-11T00:00:00Z",
        ended_at: "2026-11-11T00:00:26Z",
      },
    ],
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
  // 复位工作步骤设置到「全部回复」，确保测试覆盖 owner 反馈的默认（非 final）场景。
  setWorkStepsPrefs({
    stepDetailMode: "concise",
    collapseTiming: "completion",
    foldedReplies: "all",
  });
});

/**
 * 复刻 owner 截图：一次用户提问 + 3 次 workbench_page 工具调用，
 * 工具前有 2 段「推理 + 过渡正文」中间回复，最后是唯一最终回答。
 */
function buildMultiStepEvents(): AgentStreamEvent[] {
  return [
    {
      seq: 1,
      ts: "2026-11-11T00:00:01Z",
      kind: "message",
      payload: {
        run_id: "run-1",
        role: "user",
        text: "请连续分页查看当前检索批次的每一页，然后把结果汇总给我",
        context: null,
      },
    },
    // 第 1 步：推理 + 过渡正文（调用工具前）
    {
      seq: 2,
      ts: "2026-11-11T00:00:02Z",
      kind: "message",
      payload: {
        run_id: "run-1",
        role: "assistant",
        text: "我来读取当前对话工作台里的检索批次信息。",
        thinking_text: "先打开工作台页面读取批次信息。",
        thinking_ms: 300,
        context: null,
      },
    },
    {
      seq: 3,
      ts: "2026-11-11T00:00:03Z",
      kind: "tool_round",
      payload: {
        run_id: "run-1",
        call_id: "call-1",
        tool_id: "workbench_page",
        status: "done",
        duration_ms: 800,
        result_count: 100,
      },
    },
    // 第 2 步：推理 + 过渡正文（调用工具前）
    {
      seq: 4,
      ts: "2026-11-11T00:00:05Z",
      kind: "message",
      payload: {
        run_id: "run-1",
        role: "assistant",
        text: "第一页返回了 100 景，我继续查看后面的页面。",
        thinking_text: "第一页返回了 100 景，继续翻页。",
        thinking_ms: 1100,
        context: null,
      },
    },
    {
      seq: 5,
      ts: "2026-11-11T00:00:06Z",
      kind: "tool_round",
      payload: {
        run_id: "run-1",
        call_id: "call-2",
        tool_id: "workbench_page",
        status: "done",
        duration_ms: 700,
        result_count: 100,
      },
    },
    {
      seq: 6,
      ts: "2026-11-11T00:00:07Z",
      kind: "tool_round",
      payload: {
        run_id: "run-1",
        call_id: "call-3",
        tool_id: "workbench_page",
        status: "done",
        duration_ms: 600,
        result_count: 100,
      },
    },
    // 唯一最终回答
    {
      seq: 7,
      ts: "2026-11-11T00:00:08Z",
      kind: "conclusion",
      payload: {
        run_id: "run-1",
        text: "三页共检索到 **300 景** 影像，已整理成下表。",
        claims: [],
      },
    },
  ];
}

test("Item 29 多步工具调用回合中间回复折入工作过程时间线", async (suite) => {
  setWorkStepsPrefs({
    stepDetailMode: "concise",
    collapseTiming: "completion",
    foldedReplies: "all",
  });

  await suite.test(
    "1. 多步工具调用回合折叠态只渲染唯一工作过程开关 + 唯一最终回答 + 唯一操作栏",
    async () => {
      const events = buildMultiStepEvents();
      installBridge({
        streamPoll: async (_sid, cursor) =>
          cursor === 0 ? { events, cursor: events.length } : { events: [], cursor: events.length },
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);

      // 唯一的工作过程开关出现。
      const toggles = await waitFor(() => view.getAllByTestId("agent-turn-process-toggle"));
      assert.equal(toggles.length, 1, "整轮应只有唯一一个工作过程开关");
      const toggleText = toggles[0].textContent || "";
      assert.ok(toggleText.includes("已工作"), `开关应展示总工作时长，实际：${toggleText}`);
      assert.ok(toggleText.includes("3 个步骤"), `开关应展示 3 个工具步骤，实际：${toggleText}`);
      assert.equal(
        toggles[0].getAttribute("aria-expanded"),
        "false",
        "完成后默认折叠工作过程时间线"
      );

      // 折叠态外层只保留唯一一个最终回答的操作栏，且没有中间过渡气泡。
      const actionBars = view.queryAllByTestId("agent-assistant-turn-actions");
      assert.equal(actionBars.length, 1, "折叠态外层应只有唯一一个 [复制][重试] 操作栏");
      assert.equal(
        view.queryAllByTestId("agent-assistant-message").length,
        0,
        "折叠态外层不应把中间过渡正文渲染为独立 assistant 消息气泡"
      );
      assert.equal(
        view.queryAllByTestId("agent-intermediate-reply").length,
        0,
        "折叠态外层不应出现中间过渡正文"
      );

      // 最终回答正文可见，中间过渡正文此时不可见。
      assert.ok(
        (view.container.textContent || "").includes("三页共检索到"),
        "最终回答正文应能在折叠态直接看到"
      );
      assert.ok(
        !(view.container.textContent || "").includes("我来读取当前对话工作台里的检索批次信息。"),
        "折叠态不应在时间线外泄漏中间过渡正文"
      );
      assert.ok(
        !(view.container.textContent || "").includes("第一页返回了 100 景"),
        "折叠态不应在时间线外泄漏第二段中间过渡正文"
      );
    }
  );

  await suite.test(
    "2. 展开工作过程时间线后，按时间顺序可查看每段中间正文与每步推理",
    async () => {
      const events = buildMultiStepEvents();
      installBridge({
        streamPoll: async (_sid, cursor) =>
          cursor === 0 ? { events, cursor: events.length } : { events: [], cursor: events.length },
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      fireEvent.click(toggle);

      const intermediate = await waitFor(() => view.getAllByTestId("agent-intermediate-reply"));
      assert.equal(intermediate.length, 2, "展开后应能看到 2 段中间过渡正文");
      const first = intermediate[0].textContent || "";
      const second = intermediate[1].textContent || "";
      assert.ok(
        first.includes("我来读取当前对话工作台里的检索批次信息。"),
        `第一段中间正文顺序/内容错误：${first}`
      );
      assert.ok(
        second.includes("第一页返回了 100 景"),
        `第二段中间正文顺序/内容错误：${second}`
      );

      // 每段中间正文内的推理默认收起，展开后可见对应推理文本（per-step reasoning）。
      const thinkToggles = Array.from(
        view.container.querySelectorAll<HTMLElement>('[data-testid="agent-thinking-toggle"]')
      );
      assert.ok(thinkToggles.length >= 2, "两段中间正文应各带一条可展开的推理行");
      fireEvent.click(thinkToggles[0]);
      await waitFor(() =>
        assert.ok(
          (view.container.textContent || "").includes("先打开工作台页面读取批次信息"),
          "展开推理后应显示第一段推理正文"
        )
      );

      // 展开后依然只有唯一一个最终操作栏（中间正文不产生重复操作栏）。
      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        1,
        "展开工作过程后仍应只有唯一一个最终操作栏"
      );
      // 工具步骤卡片出现在时间线中。
      assert.ok(
        view.queryAllByTestId("agent-tool-group-card").length >= 1,
        "展开后应能看到工具步骤卡片"
      );
    }
  );

  await suite.test(
    "3. 单步纯文本回复仍保留完整正文与唯一操作栏（不产生工作过程开关）",
    async () => {
      const singleStepEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-11-11T00:00:01Z",
          kind: "message",
          payload: {
            run_id: "run-single",
            role: "user",
            text: "你好，介绍一下你自己",
            context: null,
          },
        },
        {
          seq: 2,
          ts: "2026-11-11T00:00:02Z",
          kind: "conclusion",
          payload: {
            run_id: "run-single",
            text: "我是一个可检索遥感影像的智能助手。",
            claims: [],
          },
        },
      ];
      installBridge({
        streamPoll: async (_sid, cursor) =>
          cursor === 0
            ? { events: singleStepEvents, cursor: singleStepEvents.length }
            : { events: [], cursor: singleStepEvents.length },
        runsList: async () => [
          {
            run_id: "run-single",
            session_id: "sess-coalesce",
            status: "completed",
            started_at: "2026-11-11T00:00:00Z",
            ended_at: "2026-11-11T00:00:02Z",
          },
        ],
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      await waitFor(() =>
        assert.ok(
          (view.container.textContent || "").includes("我是一个可检索遥感影像的智能助手。"),
          "单步回复正文应可见"
        )
      );
      assert.equal(
        view.queryAllByTestId("agent-turn-process-toggle").length,
        0,
        "无工具调用的单步回复不应出现工作过程开关"
      );
      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        1,
        "单步回复应保留唯一操作栏"
      );
      assert.ok(view.queryByTestId("btn-copy-assistant-msg"), "单步回复应有复制按钮");
      assert.ok(view.queryByTestId("btn-retry-turn"), "单步回复应有重试按钮");
    }
  );

  await suite.test(
    "4. 失败/中止回合仍渲染错误卡与重试入口，中间正文不产生重复操作栏",
    async () => {
      const failedEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-11-11T00:00:01Z",
          kind: "message",
          payload: {
            run_id: "run-fail",
            role: "user",
            text: "帮我检索数据",
            context: null,
          },
        },
        {
          seq: 2,
          ts: "2026-11-11T00:00:02Z",
          kind: "message",
          payload: {
            run_id: "run-fail",
            role: "assistant",
            text: "我先解析研究区范围。",
            thinking_text: "解析研究区。",
            thinking_ms: 400,
            context: null,
          },
        },
        {
          seq: 3,
          ts: "2026-11-11T00:00:03Z",
          kind: "tool_round",
          payload: {
            run_id: "run-fail",
            call_id: "call-1",
            tool_id: "workbench_page",
            status: "done",
            duration_ms: 500,
          },
        },
        {
          seq: 4,
          ts: "2026-11-11T00:00:04Z",
          kind: "error",
          payload: {
            run_id: "run-fail",
            code: "AGENT_NETWORK_ERROR",
            status: "failed",
            plan_id: null,
            message_zh: "网络连接中断",
          },
        },
      ];
      installBridge({
        streamPoll: async (_sid, cursor) =>
          cursor === 0
            ? { events: failedEvents, cursor: failedEvents.length }
            : { events: [], cursor: failedEvents.length },
        runsList: async () => [
          {
            run_id: "run-fail",
            session_id: "sess-coalesce",
            status: "failed",
            started_at: "2026-11-11T00:00:00Z",
            ended_at: "2026-11-11T00:00:05Z",
          },
        ],
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      await waitFor(() =>
        assert.ok(
          (view.container.textContent || "").includes("网络连接中断"),
          "失败回合应显示错误卡信息"
        )
      );
      assert.ok(
        view.queryAllByTestId("agent-intermediate-reply").length === 0,
        "失败回合折叠态外层不应出现中间过渡气泡"
      );
      // 重试入口存在（错误卡重试或最终回答重试）。
      assert.ok(
        view.queryAllByTestId("btn-retry-turn").length >= 1 ||
          view.queryAllByTestId("agent-turn-process-toggle").length >= 1,
        "失败回合应提供可重试入口"
      );
    }
  );

  await suite.test(
    "5. 活动流式期间中间步骤正文不遗留孤立的 [复制][重试] 操作栏",
    async () => {
      // run 仍处于 running：思考 + 已落盘的中间过渡正文 + 仍在流式的实时正文。
      const activeEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-11-11T00:00:01Z",
          kind: "message",
          payload: {
            run_id: "run-live",
            role: "user",
            text: "帮我分页查看批次",
            context: null,
          },
        },
        {
          seq: 2,
          ts: "2026-11-11T00:00:02Z",
          kind: "thinking",
          payload: {
            run_id: "run-live",
            step_index: 0,
            status: "done",
            text: "先读取第一页。",
            thinking_ms: 300,
          },
        },
        {
          seq: 3,
          ts: "2026-11-11T00:00:03Z",
          kind: "message",
          payload: {
            run_id: "run-live",
            role: "assistant",
            text: "我来读取第一页批次信息。",
            context: null,
          },
        },
      ];
      installBridge({
        streamPoll: async (_sid, cursor) =>
          cursor === 0
            ? { events: activeEvents, cursor: activeEvents.length }
            : { events: [], cursor: activeEvents.length },
        runsList: async () => [
          {
            run_id: "run-live",
            session_id: "sess-coalesce",
            status: "running",
            started_at: "2026-11-11T00:00:01Z",
            ended_at: null,
          },
        ],
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      // 活动期已落盘的中间步骤正文应折入时间线，不会作为带操作栏的独立气泡。
      const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      assert.equal(toggle.getAttribute("data-turn-active"), "true");
      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        0,
        "活动流式期间不应在中间步骤正文上渲染 [复制][重试] 操作栏"
      );

      // 实时正文增量只以 Markdown 预览呈现，不附带操作栏。
      await act(async () => {
        emitLocalDesktopHostEvent("agent:live-delta", {
          session_id: "sess-coalesce",
          run_id: "run-live",
          step_index: 1,
          kind: "text",
          delta: "正在读取下一页…",
          started_at_ms: Date.now() - 500,
        });
      });
      await waitFor(() =>
        assert.ok(
          (view.queryByTestId("agent-live-delta-preview")?.textContent || "").includes(
            "正在读取下一页"
          ),
          "实时增量正文应显示在流式预览中"
        )
      );
      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        0,
        "实时流式期间同样不应出现孤立的 [复制][重试] 操作栏"
      );
    }
  );
});
