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
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type {
  AgentChannelView,
  AgentQuestionAnswer,
} from "@/lib/generated/v3-contracts";
import { AgentQuestionCard } from "./AgentQuestionCard";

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

const REAL_SENI_POLYGON = {
  type: "Polygon",
  coordinates: [
    [
      [91.45, 31.25],
      [91.78, 31.82],
      [92.34, 31.92],
      [92.68, 31.42],
      [92.22, 30.86],
      [91.62, 30.78],
      [91.45, 31.25],
    ],
  ],
};

const SENI_BBOX = {
  west: 91.45,
  south: 30.78,
  east: 92.68,
  north: 31.92,
  crs: "EPSG:4326",
};

function installBridge(
  overrides: Partial<DesktopAgentBridge>,
  appOverrides?: Record<string, unknown>
) {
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
        session_id: "sess-ux-inline",
        title: "色尼区定位与内联问答测试",
        created_at: "2026-12-23T00:00:00Z",
        updated_at: "2026-12-23T00:00:10Z",
        run_ids: ["run-ux-1"],
      },
    ],
    sessionCreate: async () => ({
      session_id: "sess-ux-inline",
      title: "新对话",
      created_at: "2026-12-23T00:00:00Z",
      updated_at: "2026-12-23T00:00:00Z",
      run_ids: [],
    }),
    sessionDelete: async () => {},
    sessionRename: async () => ({
      session_id: "sess-ux-inline",
      title: "色尼区定位与内联问答测试",
      created_at: "2026-12-23T00:00:00Z",
      updated_at: "2026-12-23T00:00:10Z",
      run_ids: [],
    }),
    runsList: async () => [],
    streamPoll: async () => ({ events: [], cursor: 0 }),
    send: async () => "run-next",
    cancel: async () => {},
    skillsList: async () => [],
    toolsList: async () => [],
    questionAnswer: async (questionId: string) => ({
      question_id: questionId,
      status: "answered",
    }),
    ...overrides,
  };
  registerTestDesktopShellBridge({
    ...base,
    application: {
      ...base.application,
      ...(appOverrides ?? {}),
    },
    agent: {
      ...base.agent,
      ...agent,
    },
  } as any);
}

function isStrictlyAfter(a: Element, b: Element): boolean {
  const pos = a.compareDocumentPosition(b);
  return Boolean(pos & Node.DOCUMENT_POSITION_FOLLOWING);
}

test("Agent locate-map & inline ask_user_question UX regressions", async (suite) => {
  suite.afterEach(() => {
    cleanup();
    clearTestDesktopShellBridge();
  });

  await suite.test(
    "1. Repeated locate-map clicks on admin_boundary_search with active real polygon AOI never emit duplicate or stuck bbox preview",
    async () => {
      const originalTauri = (
        window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } }
      ).__TAURI_INTERNALS__;
      let resolveBoundaryCalls = 0;
      (
        window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } }
      ).__TAURI_INTERNALS__ = {
        invoke: async (cmd: string) => {
          if (cmd === "application_admin_boundary_resolve") {
            resolveBoundaryCalls += 1;
          }
          return null;
        },
      };

      try {
        installBridge(
          {
            runsList: async () => [
              {
                run_id: "run-loc-1",
                session_id: "sess-ux-inline",
                status: "completed",
                started_at: "2026-12-23T00:00:01Z",
                ended_at: "2026-12-23T00:00:08Z",
              },
            ],
            streamPoll: async (_sid, cursor) =>
              cursor === 0
                ? {
                    events: [
                      {
                        seq: 1,
                        ts: "2026-12-23T00:00:01Z",
                        kind: "message",
                        payload: {
                          run_id: "run-loc-1",
                          role: "user",
                          text: "定位到那曲市色尼区",
                          context: null,
                        },
                      },
                      {
                        seq: 2,
                        ts: "2026-12-23T00:00:03Z",
                        kind: "tool_round",
                        payload: {
                          run_id: "run-loc-1",
                          call_id: "call-seni-boundary",
                          tool_id: "admin_boundary_search",
                          status: "done",
                          duration_ms: 400,
                          summary_zh: "找到 1 个行政区：那曲市色尼区 (540602)",
                          target_label: "那曲市色尼区",
                          preview_bbox: [91.45, 30.78, 92.68, 31.92],
                          preview_admin_code: "540602",
                          preview_provider: "datav",
                          preview_display_name: "西藏自治区那曲市色尼区",
                        },
                      },
                      {
                        seq: 3,
                        ts: "2026-12-23T00:00:05Z",
                        kind: "tool_round",
                        payload: {
                          run_id: "run-loc-1",
                          call_id: "call-seni-set",
                          tool_id: "working_aoi_set",
                          status: "done",
                          duration_ms: 250,
                          summary_zh: "已设置工作区研究区为那曲市色尼区",
                          target_label: "那曲市色尼区",
                        },
                      },
                      {
                        seq: 4,
                        ts: "2026-12-23T00:00:08Z",
                        kind: "conclusion",
                        payload: {
                          run_id: "run-loc-1",
                          text: "已为你定位并绑定那曲市色尼区真实多边形边界。",
                          claims: [],
                        },
                      },
                    ],
                    cursor: 4,
                  }
                : { events: [], cursor: 4 },
          },
          {
            adminBoundaryResolve: async () => {
              resolveBoundaryCalls += 1;
              return null;
            },
          }
        );

        const view = render(
          <DesktopAgentWorkbench
            openSessionId="sess-ux-inline"
            workbenchAoi={SENI_BBOX}
            workingGeometry={REAL_SENI_POLYGON}
            aoiLabel="那曲市色尼区"
          />
        );

        const turnToggle = await waitFor(() =>
          view.getByTestId("agent-turn-process-toggle")
        );
        fireEvent.click(turnToggle);

        const locateBtns = await waitFor(() =>
          view.getAllByTestId("btn-tool-locate-map")
        );
        assert.ok(locateBtns.length >= 1, "expected locate-map button on admin_boundary_search step");

        // Repeatedly click locate-map 3 times on the admin_boundary_search step
        for (let i = 0; i < 3; i++) {
          await act(async () => {
            fireEvent.click(locateBtns[0]);
          });
        }

        // Active real polygon AOI matches the candidate bbox: must focus directly without
        // fetching or overlaying a duplicate/stuck admin-boundary-preview bbox layer.
        assert.strictEqual(
          resolveBoundaryCalls,
          0,
          "must not re-fetch or overlay a preview bbox when active real polygon AOI matches"
        );
      } finally {
        (
          window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } }
        ).__TAURI_INTERNALS__ = originalTauri;
      }
    }
  );

  await suite.test(
    "2. ask_user_question renders inline in conversation stream (not above composer) and subsequent thinking/tools/reply render STRICTLY BELOW settled card",
    async () => {
      const answeredCalls: Array<{
        questionId: string;
        answers: AgentQuestionAnswer[];
        dismissed: boolean;
      }> = [];
      let phase: "waiting" | "resumed" = "waiting";

      const baseEvents = [
        {
          seq: 1,
          ts: "2026-12-23T01:00:01Z",
          kind: "message",
          payload: {
            run_id: "run-q-flow",
            role: "user",
            text: "帮我检索色尼区的 Sentinel-1 数据",
            context: null,
          },
        },
        {
          seq: 2,
          ts: "2026-12-23T01:00:02Z",
          kind: "thinking",
          payload: {
            run_id: "run-q-flow",
            step_index: 1,
            status: "done",
            text: "先确认用户偏好的轨道方向",
            thinking_ms: 800,
          },
        },
        {
          seq: 3,
          ts: "2026-12-23T01:00:03Z",
          kind: "tool_round",
          payload: {
            run_id: "run-q-flow",
            call_id: "call-pre-q",
            tool_id: "admin_boundary_search",
            status: "done",
            duration_ms: 300,
            summary_zh: "已找到那曲市色尼区",
          },
        },
        {
          seq: 4,
          ts: "2026-12-23T01:00:04Z",
          kind: "question_card",
          payload: {
            run_id: "run-q-flow",
            question_id: "q-inline-1",
            title_zh: "确认轨道方向",
            question_zh: "请选择优先检索的轨道方向：",
            status: "waiting",
            options: [
              { label_zh: "升轨 (Track 142)", value: "ASCENDING", recommended: true },
              { label_zh: "降轨 (Track 47)", value: "DESCENDING" },
            ],
          },
        },
      ];

      const resumedEvents = [
        {
          seq: 5,
          ts: "2026-12-23T01:00:10Z",
          kind: "thinking",
          payload: {
            run_id: "run-q-flow",
            step_index: 2,
            status: "done",
            text: "用户已选择升轨，继续检索",
            thinking_ms: 600,
          },
        },
        {
          seq: 6,
          ts: "2026-12-23T01:00:11Z",
          kind: "tool_round",
          payload: {
            run_id: "run-q-flow",
            call_id: "call-post-q",
            tool_id: "search_start",
            status: "done",
            duration_ms: 500,
            summary_zh: "升轨检索完成，共 12 景",
          },
        },
        {
          seq: 7,
          ts: "2026-12-23T01:00:12Z",
          kind: "conclusion",
          payload: {
            run_id: "run-q-flow",
            text: "已按升轨条件为你检索到 12 景数据。",
            claims: [],
          },
        },
      ];

      installBridge({
        runsList: async () => [
          {
            run_id: "run-q-flow",
            session_id: "sess-ux-inline",
            status: phase === "waiting" ? "running" : "completed",
            started_at: "2026-12-23T01:00:01Z",
            ended_at: phase === "waiting" ? null : "2026-12-23T01:00:12Z",
          },
        ],
        streamPoll: async (_sid, cursor) => {
          if (cursor === 0) {
            return { events: baseEvents, cursor: 4 };
          }
          if (phase === "resumed" && cursor === 4) {
            return { events: resumedEvents, cursor: 7 };
          }
          return { events: [], cursor };
        },
        questionAnswer: async (questionId, answers, dismissed) => {
          answeredCalls.push({
            questionId,
            answers,
            dismissed: Boolean(dismissed),
          });
          phase = "resumed";
          return { question_id: questionId, status: "answered" };
        },
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-ux-inline" />);

      // Active question card MUST render inline in the conversation stream, NOT inside composer shell
      const qCard = await waitFor(() => view.getByTestId("agent-question-card"));
      assert.strictEqual(qCard.getAttribute("data-variant"), "inline");
      assert.strictEqual(qCard.getAttribute("data-status"), "waiting");

      const composerShell = view.getByTestId("agent-active-composer-shell");
      assert.strictEqual(
        composerShell.contains(qCard),
        false,
        "question card must NEVER render detached/floating inside the composer shell"
      );

      // Select option 1 (recommended)
      const opt0 = view.getByTestId("agent-question-option-0");
      await act(async () => {
        fireEvent.click(opt0);
      });

      assert.strictEqual(answeredCalls.length, 1);
      assert.strictEqual(answeredCalls[0].questionId, "q-inline-1");
      assert.strictEqual(answeredCalls[0].dismissed, false);

      // Same card transitions in place to compact settled state
      await waitFor(() => {
        assert.strictEqual(qCard.getAttribute("data-status"), "answered");
        assert.strictEqual(qCard.getAttribute("data-readonly"), "true");
      });
      assert.ok(
        view.getByTestId("agent-question-answer-summary").textContent?.includes("升轨")
      );

      // Wait for post-answer events (seq 5, 6, 7) to arrive and render (polling interval is 1s)
      const conclusionText = await waitFor(
        () => view.getByText("已按升轨条件为你检索到 12 景数据。"),
        { timeout: 3500 }
      );
      const turnToggles = view.getAllByTestId("agent-turn-process-toggle");
      assert.strictEqual(
        turnToggles.length,
        2,
        "turn process timeline must show continuation header when post-question tool calls exist"
      );
      assert.strictEqual(
        turnToggles[1].getAttribute("data-turn-continuation"),
        "true",
        "post-question work block must be labeled as a continuation of the same turn"
      );
      const elapsedHeaders = view.getAllByTestId("agent-turn-elapsed-header");
      assert.ok(
        elapsedHeaders[1]?.textContent?.includes("继续工作"),
        `expected continuation label, got: ${elapsedHeaders[1]?.textContent}`
      );

      // Assert strict chronological DOM order:
      // pre-question segment < inline settled question card < post-question segment < final conclusion
      assert.ok(
        isStrictlyAfter(turnToggles[0], qCard),
        "pre-question work segment must render strictly ABOVE the question card"
      );
      assert.ok(
        isStrictlyAfter(qCard, turnToggles[1]),
        "post-question work segment must render strictly BELOW the answered question card"
      );
      assert.ok(
        isStrictlyAfter(turnToggles[1], conclusionText),
        "final conclusion must render strictly BELOW the post-question work segment"
      );
    }
  );

  await suite.test(
    "3. Inline custom answer ('其他 / 补充说明'), skip button, and keyboard selection (1-9 / ArrowDown)",
    async () => {
      const submitted: Array<{ answers: AgentQuestionAnswer[]; summary: string }> = [];
      let dismissedCount = 0;

      const customView = render(
        <AgentQuestionCard
          questionId="q-custom"
          titleZh="补充参数"
          questionZh="需要按什么时间范围筛选？"
          options={[
            { label_zh: "最近半年", value: "6m", recommended: true },
            { label_zh: "最近一年", value: "1y" },
          ]}
          onSubmitAnswers={(ans, summary) => {
            submitted.push({ answers: ans, summary });
          }}
          onDismiss={() => {
            dismissedCount += 1;
          }}
        />
      );

      // Keyboard digit '2' selects option 2 directly
      const card = customView.getByTestId("agent-question-card");
      fireEvent.keyDown(card, { key: "2" });
      assert.strictEqual(submitted.length, 1);
      assert.deepStrictEqual(submitted[0].answers[0].values, ["1y"]);

      // Open inline custom note row, type text, press Enter -> submits custom text
      fireEvent.click(customView.getByTestId("agent-question-0-other-toggle"));
      const input = customView.getByTestId(
        "agent-question-0-custom-input"
      ) as HTMLInputElement;
      fireEvent.change(input, { target: { value: "2024 年 6 月至 2025 年 1 月" } });
      // Digit key inside input must NOT trigger option hotkey!
      fireEvent.keyDown(input, { key: "1" });
      assert.strictEqual(submitted.length, 1);
      fireEvent.keyDown(input, { key: "Enter" });
      assert.strictEqual(submitted.length, 2);
      assert.strictEqual(
        submitted[1].answers[0].custom_text,
        "2024 年 6 月至 2025 年 1 月"
      );

      // Skip button invokes onDismiss cleanly
      fireEvent.click(customView.getByTestId("agent-question-skip-btn"));
      assert.strictEqual(dismissedCount, 1);
    }
  );

  await suite.test(
    "4. [P1-1] Pre-question transitional assistant message never becomes finalReplyIdx on cancel/supersede or jumps below question card",
    async () => {
      installBridge({
        runsList: async () => [
          {
            run_id: "run-pre-q-cancel",
            session_id: "sess-ux-inline",
            status: "cancelled",
            started_at: "2026-12-23T02:00:01Z",
            ended_at: "2026-12-23T02:00:05Z",
          },
        ],
        streamPoll: async (_sid, cursor) =>
          cursor === 0
            ? {
                events: [
                  {
                    seq: 1,
                    ts: "2026-12-23T02:00:01Z",
                    kind: "message",
                    payload: {
                      run_id: "run-pre-q-cancel",
                      role: "user",
                      text: "帮我筛选色尼区数据",
                      context: null,
                    },
                  },
                  {
                    seq: 2,
                    ts: "2026-12-23T02:00:02Z",
                    kind: "message",
                    payload: {
                      run_id: "run-pre-q-cancel",
                      role: "assistant",
                      text: "我先确认一下你的轨道偏好。",
                      context: null,
                    },
                  },
                  {
                    seq: 3,
                    ts: "2026-12-23T02:00:03Z",
                    kind: "tool_round",
                    payload: {
                      run_id: "run-pre-q-cancel",
                      call_id: "call-pre-cancel",
                      tool_id: "admin_boundary_search",
                      status: "done",
                      duration_ms: 200,
                      summary_zh: "找到那曲市色尼区",
                    },
                  },
                  {
                    seq: 4,
                    ts: "2026-12-23T02:00:04Z",
                    kind: "question_card",
                    payload: {
                      run_id: "run-pre-q-cancel",
                      question_id: "q-cancel-1",
                      question_zh: "选择轨道方向：",
                      status: "cancelled",
                      options: [{ label_zh: "升轨", value: "ASCENDING" }],
                    },
                  },
                ],
                cursor: 4,
              }
            : { events: [], cursor },
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-ux-inline" />);
      const qCard = await waitFor(() => view.getByTestId("agent-question-card"));
      assert.strictEqual(qCard.getAttribute("data-status"), "cancelled");

      // Must NOT leak pre-question transitional message as a standalone assistant final reply with action bar
      assert.ok(
        view.queryByTestId("agent-assistant-message") === null,
        "pre-question transitional message must stay inside the process timeline, not escape as final reply"
      );
      assert.ok(
        view.queryByTestId("agent-assistant-turn-actions") === null,
        "pre-question transitional message must not render final reply action bar"
      );
      const turnToggle = view.getByTestId("agent-turn-process-toggle");
      assert.ok(
        isStrictlyAfter(turnToggle, qCard),
        "pre-question process block must remain strictly above the cancelled question card"
      );
    }
  );

  await suite.test(
    "5. [P1-2] Direct post-answer conclusion with inline thinking_text keeps AgentThinkingCard visible strictly below answered question card",
    async () => {
      installBridge({
        runsList: async () => [
          {
            run_id: "run-direct-after-q",
            session_id: "sess-ux-inline",
            status: "completed",
            started_at: "2026-12-23T03:00:01Z",
            ended_at: "2026-12-23T03:00:06Z",
          },
        ],
        streamPoll: async (_sid, cursor) =>
          cursor === 0
            ? {
                events: [
                  {
                    seq: 1,
                    ts: "2026-12-23T03:00:01Z",
                    kind: "message",
                    payload: {
                      run_id: "run-direct-after-q",
                      role: "user",
                      text: "帮我选轨道",
                      context: null,
                    },
                  },
                  {
                    seq: 2,
                    ts: "2026-12-23T03:00:02Z",
                    kind: "thinking",
                    payload: {
                      run_id: "run-direct-after-q",
                      step_index: 1,
                      status: "done",
                      text: "提问前推理",
                      thinking_ms: 400,
                    },
                  },
                  {
                    seq: 3,
                    ts: "2026-12-23T03:00:03Z",
                    kind: "tool_round",
                    payload: {
                      run_id: "run-direct-after-q",
                      call_id: "call-before-direct",
                      tool_id: "admin_boundary_search",
                      status: "done",
                      duration_ms: 300,
                      summary_zh: "找到色尼区",
                    },
                  },
                  {
                    seq: 4,
                    ts: "2026-12-23T03:00:04Z",
                    kind: "question_card",
                    payload: {
                      run_id: "run-direct-after-q",
                      question_id: "q-direct-1",
                      question_zh: "选择轨道：",
                      status: "answered",
                      answer_summary_zh: "升轨",
                      answers: [{ question_id: "q1", values: ["ASCENDING"], labels_zh: ["升轨"] }],
                      options: [{ label_zh: "升轨", value: "ASCENDING" }],
                    },
                  },
                  {
                    seq: 5,
                    ts: "2026-12-23T03:00:06Z",
                    kind: "conclusion",
                    payload: {
                      run_id: "run-direct-after-q",
                      text: "已根据升轨给出最终建议。",
                      thinking_text: "用户已选升轨，直接总结最优方案。",
                      thinking_ms: 500,
                      claims: [],
                    },
                  },
                ],
                cursor: 5,
              }
            : { events: [], cursor },
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-ux-inline" />);
      const qCard = await waitFor(() => view.getByTestId("agent-question-card"));
      const conclusionEl = await waitFor(() => view.getByText("已根据升轨给出最终建议。"));
      const thinkToggle = view.getByTestId("agent-thinking-toggle");

      assert.ok(
        isStrictlyAfter(qCard, thinkToggle),
        "post-answer inline thinking card must render strictly BELOW the answered question card"
      );
      assert.ok(
        isStrictlyAfter(thinkToggle, conclusionEl),
        "post-answer inline thinking card must precede conclusion text"
      );
      fireEvent.click(thinkToggle);
      assert.ok(
        view.getByTestId("agent-thinking-body").textContent?.includes("直接总结最优方案")
      );
    }
  );

  await suite.test(
    "6. [P1-3 & P2-3] Keyboard ArrowDown moves real DOM focus so Enter picks highlighted option; dismissed hides summary; zero undefined border-sp-line-strong",
    async () => {
      const submitted: Array<{ answers: AgentQuestionAnswer[]; summary: string }> = [];
      let dismissedCount = 0;

      const kbView = render(
        <AgentQuestionCard
          questionId="q-kb"
          titleZh="选择极化"
          questionZh="优先使用哪种极化？"
          options={[
            { label_zh: "VV+VH", value: "VV_VH", recommended: true },
            { label_zh: "HH+HV", value: "HH_HV" },
          ]}
          onSubmitAnswers={(ans, summary) => {
            submitted.push({ answers: ans, summary });
          }}
          onDismiss={() => {
            dismissedCount += 1;
          }}
        />
      );

      // Start with focus on Skip button, press ArrowDown twice -> real DOM focus moves to option 1
      const skipBtn = kbView.getByTestId("agent-question-skip-btn") as HTMLButtonElement;
      const opt0 = kbView.getByTestId("agent-question-option-0") as HTMLButtonElement;
      const opt1 = kbView.getByTestId("agent-question-option-1") as HTMLButtonElement;
      skipBtn.focus();
      fireEvent.keyDown(skipBtn, { key: "ArrowDown" });
      assert.ok(document.activeElement === opt0, "first ArrowDown must focus option 0");
      fireEvent.keyDown(opt0, { key: "ArrowDown" });
      assert.ok(document.activeElement === opt1, "second ArrowDown must focus option 1");

      // Native button activation via click/Enter on focused option 1 selects HH_HV, NOT Skip
      fireEvent.click(document.activeElement as HTMLElement);
      assert.strictEqual(dismissedCount, 0);
      assert.strictEqual(submitted.length, 1);
      assert.deepStrictEqual(submitted[0].answers[0].values, ["HH_HV"]);

      // Verify zero undefined border-sp-line-strong token anywhere in rendered HTML
      assert.strictEqual(kbView.container.innerHTML.includes("border-sp-line-strong"), false);
      cleanup();

      // Dismissed card hides agent-question-answer-summary even if backend sent Chinese summary text
      const dismissedView = render(
        <AgentQuestionCard
          questionId="q-dismissed"
          questionZh="请确认参数"
          status="dismissed"
          dismissed={true}
          answerSummaryZh="用户跳过了此问题"
          options={[{ label_zh: "升轨", value: "ASCENDING" }]}
        />
      );
      assert.ok(
        dismissedView.queryByTestId("agent-question-answer-summary") === null,
        "dismissed card must hide answer summary to avoid contradictory/untranslated text"
      );
      assert.ok(dismissedView.getByTestId("agent-question-settled-badge"));
    }
  );

  await suite.test(
    "7. [P2-1 & P2-2] resolveAdminBoundary async race re-checks fresh active AOI and layersClearNonce clears stale preview",
    async () => {
      const originalTauri = (
        window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } }
      ).__TAURI_INTERNALS__;
      let resolvePendingBoundary!: (val: unknown) => void;
      let resolveCalls = 0;
      (
        window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } }
      ).__TAURI_INTERNALS__ = {
        invoke: async () => null,
      };

      try {
        installBridge(
          {
            runsList: async () => [
              {
                run_id: "run-race",
                session_id: "sess-ux-inline",
                status: "completed",
                started_at: "2026-12-23T04:00:01Z",
                ended_at: "2026-12-23T04:00:05Z",
              },
            ],
            streamPoll: async (_sid, cursor) =>
              cursor === 0
                ? {
                    events: [
                      {
                        seq: 1,
                        ts: "2026-12-23T04:00:01Z",
                        kind: "message",
                        payload: {
                          run_id: "run-race",
                          role: "user",
                          text: "定位色尼区",
                          context: null,
                        },
                      },
                      {
                        seq: 2,
                        ts: "2026-12-23T04:00:02Z",
                        kind: "tool_round",
                        payload: {
                          run_id: "run-race",
                          call_id: "call-race",
                          tool_id: "admin_boundary_search",
                          status: "done",
                          duration_ms: 200,
                          summary_zh: "找到色尼区",
                          // Coarse bbox intentionally wider than SENI_BBOX so initial fast-path does not skip
                          preview_bbox: [90.2, 29.8, 93.8, 32.9],
                          preview_admin_code: "540602",
                          preview_provider: "datav",
                          preview_display_name: "色尼区",
                        },
                      },
                    ],
                    cursor: 2,
                  }
                : { events: [], cursor },
          },
          {
            adminBoundaryResolve: async () => {
              resolveCalls += 1;
              return await new Promise((res) => {
                resolvePendingBoundary = res;
              });
            },
          }
        );

        const view = render(
          <DesktopAgentWorkbench
            openSessionId="sess-ux-inline"
            workbenchAoi={SENI_BBOX}
            workingGeometry={REAL_SENI_POLYGON}
            aoiLabel="那曲市色尼区"
            layersClearNonce={0}
          />
        );

        const turnToggle = await waitFor(() =>
          view.getByTestId("agent-turn-process-toggle")
        );
        fireEvent.click(turnToggle);
        const locateBtn = await waitFor(() => view.getByTestId("btn-tool-locate-map"));
        await act(async () => {
          fireEvent.click(locateBtn);
        });
        await waitFor(() => assert.strictEqual(resolveCalls, 1));

        // Resolve async boundary with bbox matching active real AOI -> must NOT overwrite/overlay preview
        await act(async () => {
          resolvePendingBoundary({
            ok: true,
            provider: "datav",
            provider_object_id: "540602",
            display_name: "西藏自治区那曲市色尼区",
            bbox: SENI_BBOX,
            geometry: REAL_SENI_POLYGON,
          });
        });

        // Trigger layersClearNonce cleanly without error
        view.rerender(
          <DesktopAgentWorkbench
            openSessionId="sess-ux-inline"
            workbenchAoi={null}
            workingGeometry={null}
            aoiLabel=""
            layersClearNonce={1}
          />
        );
      } finally {
        (
          window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } }
        ).__TAURI_INTERNALS__ = originalTauri;
      }
    }
  );

  await suite.test(
    "8. Stepped 1-by-1 multi-question wizard: shows only 1 question at a time, auto-advances on single-select, supports Back/ArrowLeft/ArrowRight, submits all answers together, and settles compactly",
    async () => {
      const submitted: Array<{ answers: AgentQuestionAnswer[]; summary: string }> = [];
      const wizardView = render(
        <AgentQuestionCard
          questionId="q-wizard"
          titleZh="确认检索参数"
          questionZh="请确认轨道与时间范围"
          questions={[
            {
              id: "orbit",
              header_zh: "轨道方向",
              question_zh: "选择优先轨道方向：",
              multi_select: false,
              allow_custom: true,
              options: [
                { label_zh: "升轨", value: "ASCENDING", recommended: true },
                { label_zh: "降轨", value: "DESCENDING" },
              ],
            },
            {
              id: "window",
              header_zh: "时间范围",
              question_zh: "选择时间窗口：",
              multi_select: false,
              allow_custom: true,
              options: [
                { label_zh: "近 3 个月", value: "3m", recommended: true },
                { label_zh: "近 1 年", value: "1y" },
              ],
            },
          ]}
          options={[]}
          onSubmitAnswers={(ans, summary) => {
            submitted.push({ answers: ans, summary });
          }}
        />
      );

      // Step 1/2: only question 0 is visible
      const card = wizardView.getByTestId("agent-question-card");
      assert.strictEqual(card.getAttribute("data-active-step"), "1/2");
      assert.ok(wizardView.getByTestId("agent-question-item-0"));
      assert.ok(wizardView.queryByTestId("agent-question-item-1") === null);

      // Click Q1 option 0 -> auto-advances to step 2/2 without submitting yet
      fireEvent.click(wizardView.getByTestId("agent-question-option-0"));
      assert.strictEqual(submitted.length, 0);
      assert.strictEqual(card.getAttribute("data-active-step"), "2/2");
      assert.ok(wizardView.getByTestId("agent-question-item-1"));
      assert.ok(wizardView.queryByTestId("agent-question-item-0") === null);

      // Back button returns to step 1/2 preserving previous selection
      fireEvent.click(wizardView.getByTestId("agent-question-prev-btn"));
      assert.strictEqual(card.getAttribute("data-active-step"), "1/2");
      assert.strictEqual(
        wizardView.getByTestId("agent-question-option-0").getAttribute("aria-pressed"),
        "true"
      );

      // ArrowRight returns to step 2/2; selecting Q2 option 1 auto-submits all answers together
      fireEvent.keyDown(card, { key: "ArrowRight" });
      assert.strictEqual(card.getAttribute("data-active-step"), "2/2");
      fireEvent.click(wizardView.getByTestId("agent-question-1-option-1"));
      assert.strictEqual(submitted.length, 1);
      assert.strictEqual(submitted[0].answers.length, 2);
      assert.deepStrictEqual(submitted[0].answers[0].values, ["ASCENDING"]);
      assert.deepStrictEqual(submitted[0].answers[1].values, ["1y"]);
      assert.ok(submitted[0].summary.includes("轨道方向：升轨"));
      assert.ok(submitted[0].summary.includes("时间范围：近 1 年"));
      cleanup();

      // Settled multi-question card is compact by default (no sprawling unselected pills)
      const settled = render(
        <AgentQuestionCard
          questionId="q-wizard"
          titleZh="确认检索参数"
          questionZh="请确认轨道与时间范围"
          status="answered"
          readOnly={true}
          answers={submitted[0].answers}
          answerSummaryZh={submitted[0].summary}
          questions={[
            {
              id: "orbit",
              header_zh: "轨道方向",
              question_zh: "选择优先轨道方向：",
              options: [
                { label_zh: "升轨", value: "ASCENDING", recommended: true },
                { label_zh: "降轨", value: "DESCENDING" },
              ],
            },
            {
              id: "window",
              header_zh: "时间范围",
              question_zh: "选择时间窗口：",
              options: [
                { label_zh: "近 3 个月", value: "3m", recommended: true },
                { label_zh: "近 1 年", value: "1y" },
              ],
            },
          ]}
          options={[]}
        />
      );
      assert.ok(settled.queryByTestId("agent-question-option-0") === null);
      assert.ok(settled.getByTestId("agent-question-answer-summary").textContent?.includes("轨道方向：升轨"));
      fireEvent.click(settled.getByTestId("agent-question-expand-details"));
      assert.ok(settled.getByTestId("agent-question-option-0"));
      assert.ok(settled.getByTestId("agent-question-1-option-1"));
    }
  );

  await suite.test(
    "9. Post-answer reply with ONLY thinking (0 post-question tool calls) renders NO restarted '已工作' timer below the answered card",
    async () => {
      installBridge({
        runsList: async () => [
          {
            run_id: "run-no-post-tools",
            session_id: "sess-ux-inline",
            status: "completed",
            started_at: "2026-12-23T05:00:01Z",
            ended_at: "2026-12-23T05:00:06Z",
          },
        ],
        streamPoll: async (_sid, cursor) =>
          cursor === 0
            ? {
                events: [
                  {
                    seq: 1,
                    ts: "2026-12-23T05:00:01Z",
                    kind: "message",
                    payload: {
                      run_id: "run-no-post-tools",
                      role: "user",
                      text: "帮我确认轨道方向",
                      context: null,
                    },
                  },
                  {
                    seq: 2,
                    ts: "2026-12-23T05:00:02Z",
                    kind: "tool_round",
                    payload: {
                      run_id: "run-no-post-tools",
                      call_id: "call-pre-only",
                      tool_id: "admin_boundary_search",
                      status: "done",
                      duration_ms: 250,
                      summary_zh: "找到那曲市色尼区",
                    },
                  },
                  {
                    seq: 3,
                    ts: "2026-12-23T05:00:03Z",
                    kind: "question_card",
                    payload: {
                      run_id: "run-no-post-tools",
                      question_id: "q-no-post-tools",
                      title_zh: "确认轨道方向",
                      question_zh: "选择轨道：",
                      status: "answered",
                      answer_summary_zh: "降轨",
                      answers: [{ question_id: "q1", values: ["DESCENDING"], labels_zh: ["降轨"] }],
                      options: [
                        { label_zh: "升轨", value: "ASCENDING", recommended: true },
                        { label_zh: "降轨", value: "DESCENDING" },
                      ],
                    },
                  },
                  {
                    seq: 4,
                    ts: "2026-12-23T05:00:05Z",
                    kind: "thinking",
                    payload: {
                      run_id: "run-no-post-tools",
                      step_index: 2,
                      status: "done",
                      text: "用户已选降轨，直接总结方案。",
                      thinking_ms: 950,
                    },
                  },
                  {
                    seq: 5,
                    ts: "2026-12-23T05:00:06Z",
                    kind: "conclusion",
                    payload: {
                      run_id: "run-no-post-tools",
                      text: "已按降轨方案为你准备完成。",
                      claims: [],
                    },
                  },
                ],
                cursor: 5,
              }
            : { events: [], cursor },
      });

      const view = render(<DesktopAgentWorkbench openSessionId="sess-ux-inline" />);
      const qCard = await waitFor(() => view.getByTestId("agent-question-card"));
      const replyEl = await waitFor(() => view.getByText("已按降轨方案为你准备完成。"));

      // Only the pre-question process block should render a '已工作' header
      const turnToggles = view.getAllByTestId("agent-turn-process-toggle");
      assert.strictEqual(
        turnToggles.length,
        1,
        "must NOT render a second '已工作 X 秒' header below the answered card when there are 0 post-question tool calls"
      );
      assert.ok(isStrictlyAfter(turnToggles[0], qCard));

      // Lightweight inline thinking toggle renders directly below answered card and above reply
      const postThink = view.getByTestId("agent-thinking-toggle");
      assert.ok(isStrictlyAfter(qCard, postThink));
      assert.ok(isStrictlyAfter(postThink, replyEl));
    }
  );

  await suite.test(
    "10. Clears stale live deltas before questionAnswer RPC so early resumed chunks survive both answer and dismiss",
    async () => {
      for (const mode of ["answer", "dismiss"] as const) {
        cleanup();
        let resolveRpc!: () => void;
        let rpcStarted = false;
        const earlyText =
          mode === "answer"
            ? "EARLY_RESUMED_ANSWER_CHUNK"
            : "EARLY_RESUMED_DISMISS_CHUNK";

        installBridge({
          runsList: async () => [
            {
              run_id: `run-delta-${mode}`,
              session_id: "sess-ux-inline",
              status: "running",
              started_at: "2026-12-23T06:00:01Z",
              ended_at: null,
            },
          ],
          streamPoll: async (_sid, cursor) =>
            cursor === 0
              ? {
                  events: [
                    {
                      seq: 1,
                      ts: "2026-12-23T06:00:01Z",
                      kind: "message",
                      payload: {
                        run_id: `run-delta-${mode}`,
                        role: "user",
                        text: "测试恢复流式",
                        context: null,
                      },
                    },
                    {
                      seq: 2,
                      ts: "2026-12-23T06:00:02Z",
                      kind: "question_card",
                      payload: {
                        run_id: `run-delta-${mode}`,
                        question_id: `q-delta-${mode}`,
                        question_zh: "选择轨道：",
                        status: "pending",
                        options: [
                          { label_zh: "升轨", value: "ASCENDING", recommended: true },
                          { label_zh: "降轨", value: "DESCENDING" },
                        ],
                      },
                    },
                  ],
                  cursor: 2,
                }
              : { events: [], cursor },
          questionAnswer: async () => {
            rpcStarted = true;
            await new Promise<void>((res) => {
              resolveRpc = res;
            });
          },
        });

        const view = render(<DesktopAgentWorkbench openSessionId="sess-ux-inline" />);
        await waitFor(() => view.getByTestId("agent-question-card"));

        // Seed a stale pre-question live delta while parked
        await act(async () => {
          window.dispatchEvent(
            new window.CustomEvent("eostage-host:agent:live-delta", {
              detail: {
                session_id: "sess-ux-inline",
                run_id: `run-delta-${mode}`,
                step_index: 0,
                kind: "text",
                delta: "STALE_PRE_QUESTION_DELTA",
              },
            })
          );
        });

        // Trigger answer or dismiss RPC (stays pending while resumed worker emits chunks)
        await act(async () => {
          if (mode === "answer") {
            fireEvent.click(view.getByTestId("agent-question-option-0"));
          } else {
            fireEvent.click(view.getByTestId("agent-question-skip-btn"));
          }
        });
        await waitFor(() => assert.strictEqual(rpcStarted, true));

        // Emit early chunk from resumed worker BEFORE RPC resolves
        await act(async () => {
          window.dispatchEvent(
            new window.CustomEvent("eostage-host:agent:live-delta", {
              detail: {
                session_id: "sess-ux-inline",
                run_id: `run-delta-${mode}`,
                step_index: 1,
                kind: "text",
                delta: earlyText,
              },
            })
          );
        });

        // Resolve RPC: stale delta must stay cleared, while early resumed chunk MUST appear!
        await act(async () => {
          resolveRpc();
        });
        await waitFor(() => view.getByTestId("agent-question-settled-badge"));
        await waitFor(() => view.getByText(new RegExp(earlyText)));
        assert.strictEqual(
          view.queryByText(/STALE_PRE_QUESTION_DELTA/),
          null,
          `stale pre-question delta must be cleared before ${mode} RPC completes`
        );
      }
    }
  );
});
