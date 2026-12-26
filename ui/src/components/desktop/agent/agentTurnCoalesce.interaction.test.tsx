/**
 * agentTurnCoalesce.interaction.test.tsx
 * 多步工具调用回合的中间过渡回复必须折入「轮次工作过程时间线」：折叠态外层只保留唯一
 * 最终回答 + 唯一 [复制]/[重试] 操作栏，展开态仍可逐条查看中间步骤正文、推理与工具调用；
 * 「收起后显示的回复」设置为「全部回复」时则逐条展示中间回复，且仍不产生重复操作栏。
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
  // 复位到默认「仅最终回答」，与产品默认一致。
  setWorkStepsPrefs({
    stepDetailMode: "concise",
    collapseTiming: "completion",
    foldedReplies: "final_only",
  });
});

/**
 * 复刻多步工具调用回合：一次用户提问 + 3 次 workbench_page 工具调用，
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

function installHistory(events: AgentStreamEvent[]) {
  installBridge({
    streamPoll: async (_sid, cursor) =>
      cursor === 0
        ? { events, cursor: events.reduce((m, e) => Math.max(m, e.seq ?? 0), 0) }
        : { events: [], cursor: events.reduce((m, e) => Math.max(m, e.seq ?? 0), 0) },
  });
}

const EXPORT_REQUEST = "导出表格并写成文档";
const EXPORT_ADVICE = "文档写入失败，我将重试并改用导出目录。";
const EXPORT_FINAL = "已导出表格并写入文档，共 2 个产物。";

/** Owner 报告的真实双工具导出回合；终态消息与结论可能分别到达。 */
function buildExportTurnEvents(
  finalKinds: Array<"message" | "conclusion"> = ["conclusion"]
): AgentStreamEvent[] {
  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      ts: "2026-11-11T00:00:01Z",
      kind: "message",
      payload: { run_id: "run-1", role: "user", text: EXPORT_REQUEST, context: null },
    },
    {
      seq: 2,
      ts: "2026-11-11T00:00:02Z",
      kind: "message",
      payload: {
        run_id: "run-1",
        role: "assistant",
        text: "我先导出结果表格。",
        thinking_text: "先导出表格。",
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
        tool_id: "export_local_table",
        status: "done",
        duration_ms: 900,
      },
    },
    {
      seq: 4,
      ts: "2026-11-11T00:00:05Z",
      kind: "tool_round",
      payload: {
        run_id: "run-1",
        call_id: "call-2",
        tool_id: "write_local_document",
        status: "failed",
        duration_ms: 700,
      },
    },
    {
      seq: 5,
      ts: "2026-11-11T00:00:06Z",
      kind: "message",
      payload: {
        run_id: "run-1",
        role: "assistant",
        text: EXPORT_ADVICE,
        thinking_text: "写入失败，重试。",
        thinking_ms: 400,
        context: null,
      },
    },
  ];
  finalKinds.forEach((kind, index) => {
    const seq = 6 + index;
    events.push(
      kind === "message"
        ? {
            seq,
            ts: `2026-11-11T00:00:0${6 + index}Z`,
            kind: "message",
            payload: {
              run_id: "run-1",
              role: "assistant",
              text: EXPORT_FINAL,
              thinking_text: "整理产物。",
              thinking_ms: 500,
              context: null,
            },
          }
        : {
            seq,
            ts: `2026-11-11T00:00:0${6 + index}Z`,
            kind: "conclusion",
            payload: { run_id: "run-1", text: EXPORT_FINAL, claims: [] },
          }
    );
  });
  return events;
}

function installExportEvents(events: AgentStreamEvent[]) {
  installBridge({
    streamPoll: async (_sid, cursor) => {
      const top = events.reduce((m, e) => Math.max(m, e.seq ?? 0), 0);
      return cursor === 0 ? { events, cursor: top } : { events: [], cursor: top };
    },
    runsList: async () => [
      {
        run_id: "run-1",
        session_id: "sess-coalesce",
        status: "completed",
        started_at: "2026-11-11T00:00:00Z",
        ended_at: "2026-11-11T00:00:26Z",
        usage_total: { prompt: 1200, completion: 180, total: 1380 },
      },
    ],
  });
}

function installExportTurn(finalKinds: Array<"message" | "conclusion">) {
  installExportEvents(buildExportTurnEvents(finalKinds));
}

/** 混合终态乱序到达：结论先到，随后才补回中间过程和同文 assistant 终稿。 */
function buildEarlyConclusionExportEvents(): AgentStreamEvent[] {
  const events = buildExportTurnEvents(["message"]);
  const earlyConclusion: AgentStreamEvent = {
    seq: 2,
    ts: "2026-11-11T00:00:02Z",
    kind: "conclusion",
    payload: { run_id: "run-1", text: EXPORT_FINAL, claims: [] },
  };
  return [
    events[0],
    earlyConclusion,
    ...events.slice(1).map((event) => ({ ...event, seq: (event.seq ?? 0) + 1 })),
  ];
}

const DISTINCT_CONCLUSION = "导出目录已确认，文档将写入备用位置。";

function buildDistinctMixedExportEvents(): AgentStreamEvent[] {
  return buildExportTurnEvents(["conclusion", "message"]).map((event) =>
    event.kind === "conclusion"
      ? {
          ...event,
          payload: { ...event.payload, text: DISTINCT_CONCLUSION },
        }
      : event
  );
}

function buildLateToolExportEvents(): AgentStreamEvent[] {
  return [
    ...buildExportTurnEvents(["message"]),
    {
      seq: 7,
      ts: "2026-11-11T00:00:08Z",
      kind: "tool_round",
      payload: {
        run_id: "run-1",
        call_id: "call-late",
        tool_id: "export_local_table",
        status: "done",
        duration_ms: 250,
      },
    },
  ];
}

test("多步工具调用回合中间回复折入工作过程时间线", async (suite) => {
  await suite.test(
    "1. 默认（仅最终回答）折叠态只渲染唯一工作过程开关 + 唯一最终回答 + 唯一操作栏",
    async () => {
      installHistory(buildMultiStepEvents());
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);

      const toggles = await waitFor(() => view.getAllByTestId("agent-turn-process-toggle"));
      assert.equal(toggles.length, 1, "整轮应只有唯一一个工作过程开关");
      const elapsedText = view.getByTestId("agent-turn-elapsed-header").textContent || "";
      assert.ok(elapsedText.includes("已工作"), `顶栏应展示总工作时长，实际：${elapsedText}`);
      assert.ok(!(view.getByTestId("agent-turn-process-header").textContent || "").includes("步"));
      assert.equal(
        toggles[0].getAttribute("aria-expanded"),
        "false",
        "完成后默认折叠工作过程时间线"
      );

      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        1,
        "折叠态外层应只有唯一一个 [复制][重试] 操作栏"
      );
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
      installHistory(buildMultiStepEvents());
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

      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        1,
        "展开工作过程后仍应只有唯一一个最终操作栏"
      );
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
          payload: { run_id: "run-single", role: "user", text: "你好，介绍一下你自己", context: null },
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
    "4. 失败回合点击错误卡真实「重试」按钮可重新发起请求",
    async () => {
      const sendCalls: string[] = [];
      const failedEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-11-11T00:00:01Z",
          kind: "message",
          payload: { run_id: "run-fail", role: "user", text: "帮我检索数据", context: null },
        },
        {
          seq: 2,
          ts: "2026-11-11T00:00:02Z",
          kind: "thinking",
          payload: {
            run_id: "run-fail",
            step_index: 0,
            status: "done",
            text: "先解析研究区。",
            thinking_ms: 400,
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
          cursor === 0 ? { events: failedEvents, cursor: 4 } : { events: [], cursor: 4 },
        runsList: async () => [
          {
            run_id: "run-fail",
            session_id: "sess-coalesce",
            status: "failed",
            started_at: "2026-11-11T00:00:00Z",
            ended_at: "2026-11-11T00:00:05Z",
          },
        ],
        sessionTruncate: (async (_sid: string, beforeSeq: number) => ({
          cursor: Math.max(0, beforeSeq - 1),
          aoi_restored: false,
          workspace_restored: false,
          cancelled_task_ids: [],
        })) as any,
        send: (async (_sid: string, text: string) => {
          sendCalls.push(text);
          return "run-retry";
        }) as any,
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      await waitFor(() =>
        assert.ok(
          (view.container.textContent || "").includes("网络连接中断"),
          "失败回合应显示错误卡信息"
        )
      );
      const retryBtn = await waitFor(() => view.getByTestId("btn-error-retry"));
      fireEvent.click(retryBtn);
      await waitFor(() => assert.equal(sendCalls.length, 1, "点击错误卡重试应重新发起请求"));
      assert.equal(sendCalls[0], "帮我检索数据", "重试应重发原始用户输入");
    }
  );

  await suite.test(
    "5. 运行中点击「停止」可取消，取消后输出干净且可重试恢复",
    async () => {
      const sendCalls: string[] = [];
      const cancelCalls: string[] = [];
      let runStatus = "running";
      let liveEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-11-11T00:00:01Z",
          kind: "message",
          payload: { run_id: "run-live", role: "user", text: "帮我分页查看批次", context: null },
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
            thinking_text: "先读取第一页。",
            thinking_ms: 300,
            context: null,
          },
        },
      ];
      installBridge({
        streamPoll: async (_sid, cursor) => {
          const fresh = liveEvents.filter((e) => (e.seq ?? 0) > cursor);
          const top = liveEvents.reduce((m, e) => Math.max(m, e.seq ?? 0), 0);
          return { events: fresh, cursor: top };
        },
        runsList: async () => [
          {
            run_id: "run-live",
            session_id: "sess-coalesce",
            status: runStatus,
            started_at: "2026-11-11T00:00:01Z",
            ended_at: runStatus === "running" ? null : "2026-11-11T00:00:04Z",
          },
        ],
        runCancel: (async (runId: string) => {
          cancelCalls.push(runId);
          runStatus = "cancelled";
          liveEvents = [
            ...liveEvents,
            {
              seq: 4,
              ts: "2026-11-11T00:00:04Z",
              kind: "error",
              payload: {
                run_id: "run-live",
                code: "cancelled",
                status: "cancelled",
                plan_id: null,
              },
            },
          ];
          return true;
        }) as any,
        sessionTruncate: (async (_sid: string, beforeSeq: number) => ({
          cursor: Math.max(0, beforeSeq - 1),
          aoi_restored: false,
          workspace_restored: false,
          cancelled_task_ids: [],
        })) as any,
        send: (async (_sid: string, text: string) => {
          sendCalls.push(text);
          return "run-recover";
        }) as any,
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      const stopBtn = view
        .getAllByTestId("agent-send-btn")
        .find((b) => b.getAttribute("data-action-mode") === "stop");
      assert.ok(stopBtn, "运行中应出现停止按钮");
      fireEvent.click(stopBtn as HTMLElement);
      await waitFor(() => assert.equal(cancelCalls.length, 1, "点击停止应调用 runCancel"));

      // 模拟宿主推送取消终态，触发一次即时轮询收敛到取消态。
      await act(async () => {
        emitLocalDesktopHostEvent("agent:stream-event", { session_id: "sess-coalesce" });
      });
      const errorCard = await waitFor(() => view.getByTestId("agent-error-card"));
      assert.ok(errorCard.textContent && errorCard.textContent.length > 0, "取消回合应显示终止卡");
      // 输出干净：最多一个助手操作栏（部分正文）+ 取消卡本身不带重复操作栏。
      assert.ok(
        view.queryAllByTestId("agent-assistant-turn-actions").length <= 1,
        "取消回合外层不应出现重复操作栏"
      );
      assert.equal(
        view.queryAllByTestId("agent-intermediate-reply").length,
        0,
        "取消回合折叠态外层不应泄漏中间过渡气泡"
      );

      // 重试恢复：点击部分回复上的重试按钮重新发起。
      const retryBtn = await waitFor(() => view.getByTestId("btn-retry-turn"));
      fireEvent.click(retryBtn);
      await waitFor(() => assert.equal(sendCalls.length, 1, "取消后重试应重新发起请求"));
      assert.equal(sendCalls[0], "帮我分页查看批次");
    }
  );

  await suite.test(
    "6. 混合「步骤0独立思考 + 步骤1独有内联推理」时两者都保留、且重复推理只出现一次",
    async () => {
      const STEP0 = "步骤一：先打开工作台读取批次";
      const STEP1 = "步骤二：继续翻到下一页核对";
      const mixedEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-11-11T00:00:01Z",
          kind: "message",
          payload: { run_id: "run-mix", role: "user", text: "分页查看批次", context: null },
        },
        // 步骤 0：独立思考块（文本 STEP0）
        {
          seq: 2,
          ts: "2026-11-11T00:00:02Z",
          kind: "thinking",
          payload: {
            run_id: "run-mix",
            step_index: 0,
            status: "done",
            text: STEP0,
            thinking_ms: 300,
          },
        },
        // 步骤 0 中间正文：内联推理与独立思考块相同 → 应去重（不重复渲染 STEP0）
        {
          seq: 3,
          ts: "2026-11-11T00:00:03Z",
          kind: "message",
          payload: {
            run_id: "run-mix",
            role: "assistant",
            text: "我来读取批次信息。",
            thinking_text: STEP0,
            thinking_ms: 300,
            context: null,
          },
        },
        {
          seq: 4,
          ts: "2026-11-11T00:00:04Z",
          kind: "tool_round",
          payload: {
            run_id: "run-mix",
            call_id: "call-1",
            tool_id: "workbench_page",
            status: "done",
            duration_ms: 500,
          },
        },
        // 步骤 1 中间正文：独有内联推理 STEP1（无独立思考块）→ 必须保留
        {
          seq: 5,
          ts: "2026-11-11T00:00:05Z",
          kind: "message",
          payload: {
            run_id: "run-mix",
            role: "assistant",
            text: "第一页返回 100 景。",
            thinking_text: STEP1,
            thinking_ms: 900,
            context: null,
          },
        },
        {
          seq: 6,
          ts: "2026-11-11T00:00:06Z",
          kind: "tool_round",
          payload: {
            run_id: "run-mix",
            call_id: "call-2",
            tool_id: "workbench_page",
            status: "done",
            duration_ms: 400,
          },
        },
        {
          seq: 7,
          ts: "2026-11-11T00:00:07Z",
          kind: "conclusion",
          payload: { run_id: "run-mix", text: "汇总完成。", claims: [] },
        },
      ];
      installBridge({
        streamPoll: async (_sid, cursor) =>
          cursor === 0 ? { events: mixedEvents, cursor: 7 } : { events: [], cursor: 7 },
        runsList: async () => [
          {
            run_id: "run-mix",
            session_id: "sess-coalesce",
            status: "completed",
            started_at: "2026-11-11T00:00:00Z",
            ended_at: "2026-11-11T00:00:08Z",
          },
        ],
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      fireEvent.click(toggle);

      // 展开所有思考/推理切换行，露出各自推理正文。
      const thinkToggles = Array.from(
        view.container.querySelectorAll<HTMLElement>('[data-testid="agent-thinking-toggle"]')
      );
      assert.equal(thinkToggles.length, 2, "应恰好有 2 条独立可展开推理行（步骤0独立 + 步骤1内联）");
      for (const t of thinkToggles) fireEvent.click(t);

      await waitFor(() => {
        const text = view.container.textContent || "";
        const countOf = (needle: string) => text.split(needle).length - 1;
        assert.equal(countOf(STEP0), 1, "步骤0推理被独立思考块与内联重复时应只出现一次");
        assert.equal(countOf(STEP1), 1, "步骤1独有的内联推理必须保留且只出现一次");
      });
    }
  );

  await suite.test(
    "7. 实时流式（工具/正文交错）平滑过渡到完成态后仍只有唯一开关与唯一操作栏",
    async () => {
      const STEP1 = "步骤二：读取第二页。";
      let runStatus = "running";
      let liveEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-11-11T00:00:01Z",
          kind: "message",
          payload: { run_id: "run-flow", role: "user", text: "分页查看批次", context: null },
        },
        {
          seq: 2,
          ts: "2026-11-11T00:00:02Z",
          kind: "thinking",
          payload: {
            run_id: "run-flow",
            step_index: 0,
            status: "done",
            text: "步骤一：打开第一页。",
            thinking_ms: 300,
          },
        },
        {
          seq: 3,
          ts: "2026-11-11T00:00:03Z",
          kind: "tool_round",
          payload: {
            run_id: "run-flow",
            call_id: "call-1",
            tool_id: "workbench_page",
            status: "done",
            duration_ms: 500,
          },
        },
      ];
      installBridge({
        streamPoll: async (_sid, cursor) => {
          const fresh = liveEvents.filter((e) => (e.seq ?? 0) > cursor);
          const top = liveEvents.reduce((m, e) => Math.max(m, e.seq ?? 0), 0);
          return { events: fresh, cursor: top };
        },
        runsList: async () => [
          {
            run_id: "run-flow",
            session_id: "sess-coalesce",
            status: runStatus,
            started_at: "2026-11-11T00:00:01Z",
            ended_at: runStatus === "running" ? null : "2026-11-11T00:00:09Z",
          },
        ],
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      // 流式阶段：活动开关，无最终操作栏。
      const activeToggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      assert.equal(activeToggle.getAttribute("data-turn-active"), "true");
      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        0,
        "流式阶段不应出现操作栏"
      );

      // 流式正文增量（工具与正文交错中的正文片段）。
      await act(async () => {
        emitLocalDesktopHostEvent("agent:live-delta", {
          session_id: "sess-coalesce",
          run_id: "run-flow",
          step_index: 1,
          kind: "text",
          delta: "正在读取第二页…",
          started_at_ms: Date.now() - 400,
        });
      });
      await waitFor(
        () =>
          assert.ok(
            (view.queryByTestId("agent-live-delta-preview")?.textContent || "").includes(
              "正在读取第二页"
            ),
            "实时增量正文应显示在流式预览中"
          ),
        { timeout: 3000 }
      );
      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        0,
        "流式阶段不应出现操作栏"
      );

      // 完成：追加中间正文 + 工具 + 最终结论，切换 run 状态为 completed，触发即时轮询。
      liveEvents = [
        ...liveEvents,
        {
          seq: 4,
          ts: "2026-11-11T00:00:05Z",
          kind: "message",
          payload: {
            run_id: "run-flow",
            role: "assistant",
            text: "第一页返回 100 景，继续下一页。",
            thinking_text: STEP1,
            thinking_ms: 700,
            context: null,
          },
        },
        {
          seq: 5,
          ts: "2026-11-11T00:00:06Z",
          kind: "tool_round",
          payload: {
            run_id: "run-flow",
            call_id: "call-2",
            tool_id: "workbench_page",
            status: "done",
            duration_ms: 400,
          },
        },
        {
          seq: 6,
          ts: "2026-11-11T00:00:07Z",
          kind: "conclusion",
          payload: { run_id: "run-flow", text: "两页共 200 景，已汇总。", claims: [] },
        },
      ];
      runStatus = "completed";
      await act(async () => {
        emitLocalDesktopHostEvent("agent:stream-event", { session_id: "sess-coalesce" });
      });

      await waitFor(() =>
        assert.ok(
          (view.container.textContent || "").includes("两页共 200 景"),
          "完成后最终回答应可见"
        )
      );
      const settledToggle = view.getByTestId("agent-turn-process-toggle");
      assert.equal(settledToggle.getAttribute("data-turn-active"), "false");
      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        1,
        "完成后应只有唯一一个最终操作栏"
      );
      assert.equal(
        view.queryAllByTestId("agent-intermediate-reply").length,
        0,
        "完成后折叠态外层不应泄漏中间正文"
      );
      assert.equal(
        view.queryAllByTestId("agent-turn-process-toggle").length,
        1,
        "完成态仍只有唯一一个工作过程开关"
      );
    }
  );

  await suite.test(
    "8. 历史遗留 foldedReplies='all' 自动迁移至单树架构：折叠态绝不外泄中间回复与已思考，展开单树可完整查看",
    async () => {
      setWorkStepsPrefs({
        stepDetailMode: "concise",
        collapseTiming: "completion",
        foldedReplies: "all",
      });
      installHistory(buildMultiStepEvents());
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);

      const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      assert.equal(
        view.queryAllByTestId("agent-assistant-message").length,
        0,
        "单树折叠态外层绝不能泄漏中间回复气泡"
      );
      assert.equal(
        view.queryAllByTestId("agent-thinking-card").length,
        0,
        "单树折叠态外层绝不能泄漏同级 > 已思考 卡片"
      );
      assert.equal(
        view.queryAllByTestId("agent-assistant-turn-actions").length,
        1,
        "外层只能有唯一一个操作栏"
      );

      fireEvent.click(toggle);
      const intermediate = await waitFor(() => view.getAllByTestId("agent-intermediate-reply"));
      assert.equal(intermediate.length, 2, "展开单树后应在树内完整保留 2 段中间说明");
    }
  );

  await suite.test(
    "9. 真实双工具导出回合：过程在前，唯一最终回答、操作栏和用量在后",
    async () => {
      for (const finalKinds of [["message"], ["conclusion"]] as const) {
        installExportTurn([...finalKinds]);
        const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
        const finalNode = await waitFor(() =>
          view.getByText(EXPORT_FINAL, { selector: "[data-testid='agent-markdown-renderer'] *" })
        );
        const toggle = view.getByTestId("agent-turn-process-toggle");
        assert.ok(
          toggle.compareDocumentPosition(finalNode) & Node.DOCUMENT_POSITION_FOLLOWING,
          `${finalKinds[0]} 终态应在工作过程之后`
        );
        assert.match(view.getByTestId("agent-turn-elapsed-header").textContent || "", /已工作 /);
        assert.ok(!(view.getByTestId("agent-turn-process-header").textContent || "").includes("步"));
        assert.equal(view.queryAllByTestId("agent-assistant-turn-actions").length, 1);
        assert.equal(view.queryAllByTestId("btn-turn-usage-icon").length, 1);
        assert.equal(
          (view.container.textContent || "").split(EXPORT_FINAL).length - 1,
          1,
          "最终回答正文只能出现一次"
        );
        cleanup();
      }
    }
  );

  await suite.test(
    "10. 混合 message/conclusion 终态在单树架构下只保留一份终稿和一份结束控件，展开单树可查看中间说明",
    async () => {
      for (const finalKinds of [["message", "conclusion"], ["conclusion", "message"]] as const) {
        installExportTurn([...finalKinds]);
        const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
        await waitFor(() => assert.ok((view.container.textContent || "").includes(EXPORT_FINAL)));
        assert.equal(
          (view.container.textContent || "").split(EXPORT_FINAL).length - 1,
          1,
          `${finalKinds.join("→")} 的重复终稿只能渲染一次`
        );
        assert.equal(
          view.queryAllByTestId("agent-assistant-turn-actions").length,
          1,
          `${finalKinds.join("→")} 只能有一个结束操作栏`
        );
        assert.equal(
          view.queryAllByTestId("btn-turn-usage-icon").length,
          1,
          `${finalKinds.join("→")} 只能有一个用量入口`
        );
        assert.equal(
          view.queryAllByTestId("agent-thinking-card").length,
          0,
          `${finalKinds.join("→")} 折叠态外层不应泄漏任何独立思考头`
        );
        fireEvent.click(view.getByTestId("agent-turn-process-toggle"));
        await waitFor(() =>
          assert.ok(
            (view.container.textContent || "").includes("我先导出结果表格。") &&
              (view.container.textContent || "").includes(EXPORT_ADVICE),
            "展开单树后应能查看中间过渡说明"
          )
        );
        cleanup();
      }
    }
  );

  await suite.test(
    "11. 结论先到、过程与同文终稿后到时仍按过程→终稿渲染且不重复结束控件",
    async () => {
      installExportEvents(buildEarlyConclusionExportEvents());
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      const finalNode = await waitFor(() =>
        view.getByText(EXPORT_FINAL, { selector: "[data-testid='agent-markdown-renderer'] *" })
      );
      const toggle = view.getByTestId("agent-turn-process-toggle");
      assert.ok(
        toggle.compareDocumentPosition(finalNode) & Node.DOCUMENT_POSITION_FOLLOWING,
        "先到的结论不能把工作过程挤到终稿之后"
      );
      assert.equal((view.container.textContent || "").split(EXPORT_FINAL).length - 1, 1);
      assert.equal(view.queryAllByTestId("agent-assistant-turn-actions").length, 1);
      assert.equal(view.queryAllByTestId("btn-turn-usage-icon").length, 1);
    }
  );

  await suite.test(
    "12. 不同正文的混合终态保留早期内容为过程内容，且只有一套结束控件",
    async () => {
      installExportEvents(buildDistinctMixedExportEvents());
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      const finalNode = await waitFor(() =>
        view.getByText(EXPORT_FINAL, { selector: "[data-testid='agent-markdown-renderer'] *" })
      );
      assert.equal(view.queryAllByTestId("agent-assistant-turn-actions").length, 1);
      assert.equal(view.queryAllByTestId("btn-turn-usage-icon").length, 1);
      assert.equal(
        (view.container.textContent || "").includes(DISTINCT_CONCLUSION),
        false,
        "非选中的不同结论应默认折入工作过程"
      );

      fireEvent.click(view.getByTestId("agent-turn-process-toggle"));
      await waitFor(() =>
        assert.ok(
          (view.container.textContent || "").includes(DISTINCT_CONCLUSION),
          "展开工作过程后应保留非选中的不同结论正文"
        )
      );
      assert.equal(view.queryAllByTestId("agent-assistant-turn-actions").length, 1);
      assert.equal(view.queryAllByTestId("btn-turn-usage-icon").length, 1);
      assert.ok(
        view.getByTestId("agent-turn-process-toggle").compareDocumentPosition(finalNode) &
          Node.DOCUMENT_POSITION_FOLLOWING,
        "最终回答应位于完整工作过程之后"
      );
    }
  );

  await suite.test(
    "13. 同文终态去重时保留结论的引用核验元数据",
    async () => {
      const events = buildExportTurnEvents(["conclusion", "message"]).map((event) =>
        event.kind === "conclusion"
          ? {
              ...event,
              payload: {
                ...event.payload,
                claims: [
                  {
                    statement: "已导出 2 个产物。",
                    verified: true,
                    refs: [
                      {
                        kind: "batch",
                        id: "batch-export",
                        label: "导出批次",
                        trace_sequence: 6,
                        response_count: 2,
                      },
                    ],
                  },
                ],
              },
            }
          : event
      );
      installExportEvents(events);
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);

      await waitFor(() => view.getByTestId("eo-conclusion-card"));
      assert.equal(view.queryAllByTestId("eo-conclusion-card").length, 1);
      fireEvent.click(view.getByTestId("btn-turn-citations"));
      const popover = view.getByTestId("turn-citations-popover");
      assert.ok(popover.textContent?.includes("已核验（1 条引用）"));
      assert.ok(popover.textContent?.includes("导出批次"));
    }
  );

  await suite.test(
    "14. 最终回答后到达的迟到工具步骤仍渲染在最终回答之前",
    async () => {
      installExportEvents(buildLateToolExportEvents());
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      const finalNode = await waitFor(() =>
        view.getByText(EXPORT_FINAL, { selector: "[data-testid='agent-markdown-renderer'] *" })
      );
      const toggle = view.getByTestId("agent-turn-process-toggle");
      assert.ok(
        toggle.compareDocumentPosition(finalNode) & Node.DOCUMENT_POSITION_FOLLOWING,
        "迟到工具步骤不能把工作过程开关挤到最终回答之后"
      );
      assert.match(view.getByTestId("agent-turn-elapsed-header").textContent || "", /已工作 /);
      assert.ok(!(view.getByTestId("agent-turn-process-header").textContent || "").includes("步"));
      assert.equal(view.queryAllByTestId("agent-assistant-turn-actions").length, 1);
      assert.equal(view.queryAllByTestId("btn-turn-usage-icon").length, 1);

      fireEvent.click(toggle);
      const toolGroups = view.getAllByTestId("agent-tool-group-card");
      assert.ok(
        toolGroups[toolGroups.length - 1].compareDocumentPosition(finalNode) &
          Node.DOCUMENT_POSITION_FOLLOWING,
        "迟到工具步骤的完整卡片也必须位于最终回答之前"
      );
    }
  );

  await suite.test(
    "15. 终态正文仅空白不同时不合并，保留代码块缩进语义",
    async () => {
      const conclusionText = `${EXPORT_FINAL}\n\n\`\`\`python\nif ready:\n    export()\n\`\`\``;
      const messageText = `${EXPORT_FINAL}\n\n\`\`\`python\nif ready:\n  export()\n\`\`\``;
      const events = buildExportTurnEvents(["conclusion", "message"]).map((event) => {
        if (event.kind === "conclusion") {
          return { ...event, payload: { ...event.payload, text: conclusionText } };
        }
        if (
          event.kind === "message" &&
          event.payload.role === "assistant" &&
          event.payload.text === EXPORT_FINAL
        ) {
          return { ...event, payload: { ...event.payload, text: messageText } };
        }
        return event;
      });
      installExportEvents(events);
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);

      await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      fireEvent.click(view.getByTestId("agent-turn-process-toggle"));
      await waitFor(() =>
        assert.ok((view.container.textContent || "").includes("    export()"))
      );
      assert.ok((view.container.textContent || "").includes("  export()"));
      assert.equal(view.queryAllByTestId("agent-assistant-turn-actions").length, 1);
    }
  );

  await suite.test(
    "16. 不同正文的中间结论仍可访问引用凭据且不重复结束控件",
    async () => {
      const events = buildExportTurnEvents(["conclusion", "message"]).map((event) =>
        event.kind === "conclusion"
          ? {
              ...event,
              payload: {
                ...event.payload,
                text: DISTINCT_CONCLUSION,
                claims: [
                  {
                    statement: "备用目录已确认。",
                    verified: true,
                    refs: [
                      {
                        kind: "batch",
                        id: "batch-fallback",
                        label: "备用目录批次",
                        trace_sequence: 5,
                        response_count: 1,
                      },
                    ],
                  },
                ],
              },
            }
          : event
      );
      installExportEvents(events);
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);

      await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      fireEvent.click(view.getByTestId("agent-turn-process-toggle"));
      await waitFor(() => view.getByTestId("btn-turn-citations"));
      assert.equal(view.queryAllByTestId("agent-assistant-evidence-actions").length, 1);
      assert.equal(view.queryAllByTestId("agent-assistant-turn-actions").length, 1);
      const evidenceActions = view.getByTestId("agent-assistant-evidence-actions");
      assert.equal(evidenceActions.querySelector("[data-testid='btn-copy-assistant-msg']"), null);
      assert.equal(evidenceActions.querySelector("[data-testid='btn-retry-turn']"), null);
      fireEvent.click(view.getByTestId("btn-turn-citations"));
      assert.ok(view.getByTestId("turn-citations-popover").textContent?.includes("备用目录批次"));
    }
  );

  await suite.test(
    "17. 失败或取消终态保持在工作过程树与先前回复之后作为显示边界，工具前口播不逃逸出工作树",
    async () => {
      for (const status of ["failed", "cancelled"] as const) {
        const events: AgentStreamEvent[] = [
          ...buildExportTurnEvents(["message"]),
          {
            seq: 7,
            ts: "2026-11-11T00:00:08Z",
            kind: "error",
            payload: {
              run_id: "run-1",
              code: status === "failed" ? "AGENT_NETWORK_ERROR" : "cancelled",
              status,
              plan_id: null,
              message_zh: status === "failed" ? "网络连接中断" : "已取消",
            },
          },
        ];
        installExportEvents(events);
        const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
        const processBlock = await waitFor(() => view.getByTestId("agent-turn-process-block"));
        const errorCard = await waitFor(() => view.getByTestId("agent-error-card"));
        assert.ok(
          processBlock.compareDocumentPosition(errorCard) & Node.DOCUMENT_POSITION_FOLLOWING,
          `${status} 终态不能移动到工作过程树之前`
        );
        fireEvent.click(view.getByTestId("agent-turn-process-toggle"));
        const replyNode = await waitFor(() => view.getByText("我先导出结果表格。"));
        assert.ok(
          replyNode.compareDocumentPosition(errorCard) & Node.DOCUMENT_POSITION_FOLLOWING,
          `${status} 终态不能移动到树内先前回复之前`
        );
        cleanup();
      }
    }
  );

  await suite.test(
    "18. 折入工作过程的中间结论仍保留自身思考内容",
    async () => {
      const thinkingText = "备用目录结论的独有推理。";
      const events = buildExportTurnEvents(["conclusion", "message"]).map((event) =>
        event.kind === "conclusion"
          ? {
              ...event,
              payload: {
                ...event.payload,
                text: DISTINCT_CONCLUSION,
                thinking_text: thinkingText,
                thinking_ms: 450,
              },
            }
          : event
      );
      installExportEvents(events);
      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);

      await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      fireEvent.click(view.getByTestId("agent-turn-process-toggle"));
      const conclusionCard = await waitFor(() => view.getByTestId("eo-conclusion-card"));
      const thinkingToggle = conclusionCard.querySelector("[data-testid='agent-thinking-toggle']");
      assert.ok(thinkingToggle, "中间结论应保留思考组件");
      fireEvent.click(thinkingToggle as HTMLElement);
      await waitFor(() =>
        assert.ok((conclusionCard.textContent || "").includes(thinkingText))
      );
    }
  );

  await suite.test(
    "19. P1 严格单树架构：多段思考 + 工具前自纠口播 + workspace_sync/goal_manifest 中断事件 + 工具中途报错 100% 严密收纳在单一 TurnWorkProcessTree 内",
    async () => {
      const SELF_CORRECTION = "第一轮检索的结果一半是无关内容，现在直接去读官网页面核实。";
      const FINAL_CLEAN = "根据 NASA JPL 官方核实，NISAR 采用 12 天精确重访周期。";
      const multiThinkEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-12-21T00:00:01Z",
          kind: "message",
          payload: { run_id: "run-p1-tree", role: "user", text: "核实 NISAR 重访周期", context: null },
        },
        {
          seq: 2,
          ts: "2026-12-21T00:00:03Z",
          kind: "thinking",
          payload: {
            run_id: "run-p1-tree",
            step_index: 0,
            status: "done",
            text: "先执行一轮通用联网检索。",
            thinking_ms: 4000,
          },
        },
        {
          seq: 3,
          ts: "2026-12-21T00:00:05Z",
          kind: "tool_round",
          payload: {
            run_id: "run-p1-tree",
            call_id: "call-ws-1",
            tool_id: "web_search",
            status: "done",
            duration_ms: 1200,
          },
        },
        {
          seq: 4,
          ts: "2026-12-21T00:00:06Z",
          kind: "workspace_sync",
          payload: { run_id: "run-p1-tree", action: "noop" },
        },
        {
          seq: 5,
          ts: "2026-12-21T00:00:06Z",
          kind: "goal_manifest",
          payload: { run_id: "run-p1-tree", goals: [] },
        },
        {
          seq: 6,
          ts: "2026-12-21T00:00:07Z",
          kind: "thinking",
          payload: {
            run_id: "run-p1-tree",
            step_index: 1,
            status: "done",
            text: "第一轮摘要混入无关词条，直接精读官网。",
            thinking_ms: 300,
          },
        },
        {
          seq: 7,
          ts: "2026-12-21T00:00:07Z",
          kind: "message",
          payload: {
            run_id: "run-p1-tree",
            role: "assistant",
            text: SELF_CORRECTION,
            context: null,
          },
        },
        {
          seq: 8,
          ts: "2026-12-21T00:00:09Z",
          kind: "tool_round",
          payload: {
            run_id: "run-p1-tree",
            call_id: "call-wf-1",
            tool_id: "web_fetch",
            status: "done",
            duration_ms: 900,
          },
        },
        {
          seq: 9,
          ts: "2026-12-21T00:00:12Z",
          kind: "conclusion",
          payload: {
            run_id: "run-p1-tree",
            text: FINAL_CLEAN,
            thinking_text: "官网参数已确认，输出简洁结论。",
            thinking_ms: 500,
            claims: [],
          },
        },
      ];

      installBridge({
        streamPoll: async (_sid, cursor) =>
          cursor === 0 ? { events: multiThinkEvents, cursor: 9 } : { events: [], cursor: 9 },
        runsList: async () => [
          {
            run_id: "run-p1-tree",
            session_id: "sess-coalesce",
            status: "completed",
            started_at: "2026-12-21T00:00:01Z",
            ended_at: "2026-12-21T00:00:15Z",
          },
        ],
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      const blocks = await waitFor(() => view.getAllByTestId("agent-turn-process-block"));
      assert.equal(blocks.length, 1, "即使夹有 workspace_sync/goal_manifest 也只能生成唯一一个 TurnWorkProcessTree 容器");
      assert.equal(
        view.queryAllByTestId("agent-thinking-card").length,
        0,
        "折叠态外层 DOM 绝不允许出现同级 > 已思考 4.0 秒 / 0.3 秒卡片"
      );
      assert.equal(
        (view.container.textContent || "").includes(SELF_CORRECTION),
        false,
        "折叠态外层绝不能泄漏工具前自纠口播"
      );
      assert.ok((view.container.textContent || "").includes(FINAL_CLEAN));

      // 展开单树后：所有思考卡、工具步骤与中间口播全部严格位于同一个 agent-turn-process-tree-body 子树内
      fireEvent.click(view.getByTestId("agent-turn-process-toggle"));
      const treeBody = await waitFor(() => view.getByTestId("agent-turn-process-tree-body"));
      const allThinkingCards = view.getAllByTestId("agent-thinking-card");
      assert.equal(allThinkingCards.length, 3, "步骤0、步骤1与终稿前推理共 3 段思考全部位于单树内部");
      for (const card of allThinkingCards) {
        assert.equal(treeBody.contains(card), true, "每一张思考卡必须是单树导轨容器的子节点");
        assert.equal(
          (card.textContent || "").includes("已思考"),
          false,
          `树内思考必须采用内嵌样式而非顶层 '已思考'，实际：${card.textContent}`
        );
      }
      assert.equal(treeBody.contains(view.getByTestId("agent-intermediate-reply")), true);
      cleanup();

      // 子场景 B：工具执行后报错/取消且尚无终稿时，工具前过渡口播同样严格留在单树内部，绝不被误判为终稿逃逸
      const abortedMidToolEvents: AgentStreamEvent[] = [
        ...multiThinkEvents.slice(0, 8),
        {
          seq: 9,
          ts: "2026-12-21T00:00:10Z",
          kind: "error",
          payload: {
            run_id: "run-p1-tree",
            code: "cancelled",
            status: "cancelled",
            plan_id: null,
          },
        },
      ];
      installBridge({
        streamPoll: async (_sid, cursor) =>
          cursor === 0 ? { events: abortedMidToolEvents, cursor: 9 } : { events: [], cursor: 9 },
        runsList: async () => [
          {
            run_id: "run-p1-tree",
            session_id: "sess-coalesce",
            status: "cancelled",
            started_at: "2026-12-21T00:00:01Z",
            ended_at: "2026-12-21T00:00:10Z",
          },
        ],
      });
      const cancelledView = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      await waitFor(() => cancelledView.getByTestId("agent-error-card"));
      assert.equal(
        cancelledView.queryAllByTestId("agent-assistant-message").length,
        0,
        "工具中途取消时，工具前过渡语不得被误判为终稿外泄"
      );
      assert.equal(
        cancelledView.queryAllByTestId("agent-thinking-card").length,
        0,
        "工具中途取消折叠态下外层不得泄漏 > 已思考"
      );
    }
  );

  await suite.test(
    "20. 活动多步工具回合手动收起 TurnWorkProcessTree 时，未确认的工具前 liveDelta 流式正文严禁外泄为同级正文",
    async () => {
      const PRE_TOOL_DELTA = "我继续调用第二轮工具核查官网传感器参数…";
      let runStatus = "running";
      let liveEvents: AgentStreamEvent[] = [
        {
          seq: 1,
          ts: "2026-12-21T00:01:01Z",
          kind: "message",
          payload: { run_id: "run-live-fold", role: "user", text: "核实 NISAR 参数", context: null },
        },
        {
          seq: 2,
          ts: "2026-12-21T00:01:02Z",
          kind: "thinking",
          payload: {
            run_id: "run-live-fold",
            step_index: 0,
            status: "done",
            text: "先执行首轮检索。",
            thinking_ms: 400,
          },
        },
        {
          seq: 3,
          ts: "2026-12-21T00:01:03Z",
          kind: "tool_round",
          payload: {
            run_id: "run-live-fold",
            call_id: "call-fold-1",
            tool_id: "web_search",
            status: "done",
            duration_ms: 700,
          },
        },
      ];

      installBridge({
        streamPoll: async (_sid, cursor) => {
          const fresh = liveEvents.filter((e) => (e.seq ?? 0) > cursor);
          const top = liveEvents.reduce((m, e) => Math.max(m, e.seq ?? 0), 0);
          return { events: fresh, cursor: top };
        },
        runsList: async () => [
          {
            run_id: "run-live-fold",
            session_id: "sess-coalesce",
            status: runStatus,
            started_at: "2026-12-21T00:01:01Z",
            ended_at: runStatus === "running" ? null : "2026-12-21T00:01:10Z",
          },
        ],
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-coalesce" />);
      const toggle = await waitFor(() => view.getByTestId("agent-turn-process-toggle"));
      const processBlock = view.getByTestId("agent-turn-process-block");
      assert.equal(toggle.getAttribute("aria-expanded"), "true");

      // 1. User collapses TurnWorkProcessTree during active multi-step run
      fireEvent.click(toggle);
      assert.equal(toggle.getAttribute("aria-expanded"), "false");

      // 2. Unconfirmed pre-tool streaming text arrives via agent:live-delta
      await act(async () => {
        emitLocalDesktopHostEvent("agent:live-delta", {
          session_id: "sess-coalesce",
          run_id: "run-live-fold",
          step_index: 1,
          kind: "text",
          delta: PRE_TOOL_DELTA,
          started_at_ms: Date.now() - 300,
        });
      });

      // Must NOT leak outside agent-turn-process-block as sibling prose!
      assert.equal(
        view.queryByTestId("agent-live-delta-preview"),
        null,
        "工作过程树折叠期间，未确认的工具前流式正文绝不能在树外挂载同级预览"
      );
      assert.equal(
        (view.container.textContent || "").includes(PRE_TOOL_DELTA),
        false,
        "工作过程树折叠期间，未确认的工具前过渡语绝不能闪烁外泄到外层会话流"
      );

      // 3. Expanding TurnWorkProcessTree shows the live pre-tool delta nested strictly INSIDE agent-turn-process-block
      fireEvent.click(toggle);
      const embeddedPreview = await waitFor(() => view.getByTestId("agent-live-delta-preview"));
      assert.equal(
        processBlock.contains(embeddedPreview),
        true,
        "展开工作过程树时，实时流式正文必须严格嵌套在 agent-turn-process-block 内部"
      );
      assert.ok((embeddedPreview.textContent || "").includes(PRE_TOOL_DELTA));

      // 4. Collapsing again hides it cleanly, and final confirmed conclusion renders outside
      fireEvent.click(toggle);
      assert.equal(view.queryByTestId("agent-live-delta-preview"), null);
      liveEvents = [
        ...liveEvents,
        {
          seq: 4,
          ts: "2026-12-21T00:01:09Z",
          kind: "conclusion",
          payload: {
            run_id: "run-live-fold",
            text: "NISAR 重访周期确认为 12 天。",
            claims: [],
          },
        },
      ];
      runStatus = "completed";
      await act(async () => {
        emitLocalDesktopHostEvent("agent:stream-event", { session_id: "sess-coalesce" });
      });
      const finalCard = await waitFor(() => view.getByTestId("eo-conclusion-card"));
      assert.equal(processBlock.contains(finalCard), false);
      assert.ok((finalCard.textContent || "").includes("NISAR 重访周期确认为 12 天。"));
    }
  );
});
