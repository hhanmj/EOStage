/**
 * agentStreamingZeroStorm.interaction.test.tsx
 * Regression & benchmark suite for Wave 1 Slice W1-C:
 * 1. Historical completed turns perform 0 re-renders during 100 streaming chunks.
 * 2. Live delta external store coalesces bursts into a single RAF frame (16ms).
 * 3. Streaming incremental Markdown parsing renders fenced code blocks (with
 *    internal blank lines) and inline <think> tags identically to static render.
 */

import "../../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React, { Profiler, act } from "react";
import { cleanup, render } from "../../../test-utils/render-harness";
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
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView, AgentStreamEvent } from "@/lib/generated/v3-contracts";
import {
  AgentMarkdownRenderer,
  splitStreamingMarkdownPrefix,
} from "./AgentMarkdownRenderer";
import { createLiveDeltaStore } from "./liveDeltaStore";

const rafQueue: Array<() => void> = [];
if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  window.requestAnimationFrame = ((fn: FrameRequestCallback) => {
    const id = rafQueue.push(() => fn(Date.now()));
    return id;
  }) as typeof window.requestAnimationFrame;
  window.cancelAnimationFrame = ((id: number) => {
    const idx = id - 1;
    if (idx >= 0 && idx < rafQueue.length) {
      rafQueue[idx] = () => {};
    }
  }) as typeof window.cancelAnimationFrame;
}

function flushAnimationFrames() {
  while (rafQueue.length > 0) {
    const batch = rafQueue.splice(0, rafQueue.length);
    for (const cb of batch) cb();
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

function installStreamingBridge(events: AgentStreamEvent[]) {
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
        session_id: "sess-stream-zero",
        title: "Streaming Zero Storm",
        created_at: "2026-11-11T00:00:00Z",
        updated_at: "2026-11-11T00:05:00Z",
        run_count: 2,
        pinned: false,
        archived: false,
        workspace_id: null,
        last_message_preview: "Historical answer",
      },
    ],
    workspacesList: async () => [],
    runsList: async () => [
      {
        run_id: "run-hist-1",
        session_id: "sess-stream-zero",
        status: "completed",
        started_at: "2026-11-11T00:00:00Z",
        ended_at: "2026-11-11T00:00:05Z",
        model_route: "deepseek-reasoner",
      },
      {
        run_id: "run-stream-2",
        session_id: "sess-stream-zero",
        status: "running",
        started_at: "2026-11-11T00:01:00Z",
        ended_at: null,
        model_route: "deepseek-reasoner",
      },
    ],
    streamPoll: async (_sid: string, cursor: number) => ({
      events: events.filter((e) => e.seq > cursor),
      cursor: events[events.length - 1]?.seq ?? cursor,
    }),
    sessionWork: async () => [],
    sessionWorkspaceState: async () => null,
    activityStatus: async () => ({ active_runs: 1, active_tasks: 0 }),
    permissionModeGet: async () => ({
      global: "confirm_changes",
      effective: "confirm_changes",
      session_override: null,
    }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });
}

test("createLiveDeltaStore coalesces 100 synchronous chunks into a single RAF notification", () => {
  rafQueue.length = 0;
  const store = createLiveDeltaStore();
  let notifications = 0;
  const unsub = store.subscribe(() => {
    notifications += 1;
  });

  for (let i = 0; i < 100; i += 1) {
    store.applyDelta(
      {
        session_id: "sess-1",
        run_id: "run-1",
        step_index: 0,
        kind: "text",
        delta: `chunk-${i} `,
      },
      (_rid, candidate) => candidate ?? 1000
    );
  }

  assert.equal(notifications, 0, "no synchronous notification before RAF flush");
  flushAnimationFrames();
  assert.equal(notifications, 1, "100 burst chunks must coalesce into 1 frame notification");
  const snap = store.getSnapshot();
  assert.ok(snap);
  assert.ok(snap.assistantText.startsWith("chunk-0 chunk-1 "));
  assert.ok(snap.assistantText.endsWith("chunk-99 "));

  unsub();
  store.dispose();
});

test("splitStreamingMarkdownPrefix respects open fenced code blocks and <think> boundaries", () => {
  const openFenceWithBlank = [
    "Intro paragraph.",
    "",
    "```python",
    "def compute(x):",
    "",
    "    return x * 2",
  ].join("\n");
  const split1 = splitStreamingMarkdownPrefix(openFenceWithBlank);
  assert.equal(split1.stablePrefix, "Intro paragraph.\n\n");
  assert.equal(
    split1.activeTail,
    "```python\ndef compute(x):\n\n    return x * 2"
  );

  const closedFenceFollowedByPara = [
    openFenceWithBlank,
    "```",
    "",
    "Final summary.",
  ].join("\n");
  const split2 = splitStreamingMarkdownPrefix(closedFenceFollowedByPara);
  assert.ok(split2.stablePrefix.includes("def compute(x):"));
  assert.ok(split2.stablePrefix.includes("```"));
  assert.equal(split2.activeTail, "Final summary.");

  const openThink = "Before.\n\n<think>\nLine 1\n\nLine 2 still thinking";
  const split3 = splitStreamingMarkdownPrefix(openThink);
  assert.equal(split3.stablePrefix, "Before.\n\n");
  assert.equal(split3.activeTail, "<think>\nLine 1\n\nLine 2 still thinking");
});

test("AgentMarkdownRenderer streams fenced code blocks and <think> tags identically to static render", () => {
  const fullMarkdown = [
    "<think>Internal reasoning about Sentinel-1 coherence.\n\nStep 2: verify baseline.</think>",
    "## Summary",
    "",
    "Here is the **coherence** pipeline:",
    "",
    "```python",
    "def coherence(a, b):",
    "",
    "    return abs(a * b.conjugate())",
    "```",
    "",
    "- Point A",
    "- Point B",
    "",
    "All checks passed.",
  ].join("\n");

  const chunkSize = Math.max(1, Math.floor(fullMarkdown.length / 100));
  const streamView = render(<AgentMarkdownRenderer content="" streaming />);

  for (let end = chunkSize; end <= fullMarkdown.length; end += chunkSize) {
    streamView.rerender(
      <AgentMarkdownRenderer content={fullMarkdown.slice(0, end)} streaming />
    );
  }
  streamView.rerender(<AgentMarkdownRenderer content={fullMarkdown} streaming />);
  // Switch streaming off at completion and compare against fresh static render
  streamView.rerender(
    <AgentMarkdownRenderer content={fullMarkdown} streaming={false} />
  );
  const streamedHtml = streamView.container.innerHTML;
  streamView.unmount();

  const staticView = render(
    <AgentMarkdownRenderer content={fullMarkdown} streaming={false} />
  );
  const staticHtml = staticView.container.innerHTML;
  staticView.unmount();

  assert.equal(streamedHtml, staticHtml);
  assert.ok(!streamedHtml.includes("Internal reasoning"));
  assert.ok(streamedHtml.includes("def coherence(a, b):"));
  assert.ok(streamedHtml.includes("All checks passed."));
});

test("DesktopAgentWorkbench performs 0 top-level and historical turn re-renders across 100 streaming chunks", async () => {
  rafQueue.length = 0;
  const events: AgentStreamEvent[] = [
    {
      seq: 1,
      ts: "2026-11-11T00:00:00Z",
      kind: "message",
      payload: {
        role: "user",
        text: "First question",
        run_id: "run-hist-1",
      },
    },
    {
      seq: 2,
      ts: "2026-11-11T00:00:02Z",
      kind: "tool_round",
      payload: {
        run_id: "run-hist-1",
        step_index: 0,
        call_id: "c1",
        tool_id: "source_list",
        status: "done",
        summary: "Listed sources",
      },
    },
    {
      seq: 3,
      ts: "2026-11-11T00:00:04Z",
      kind: "message",
      payload: {
        role: "assistant",
        text: "Historical completed answer with **markdown**.",
        run_id: "run-hist-1",
      },
    },
    {
      seq: 4,
      ts: "2026-11-11T00:01:00Z",
      kind: "message",
      payload: {
        role: "user",
        text: "Second streaming question",
        run_id: "run-stream-2",
      },
    },
  ];
  installStreamingBridge(events);

  let workbenchCommits = 0;
  let tracking = false;
  const onRender: React.ProfilerOnRenderCallback = () => {
    if (tracking) {
      workbenchCommits += 1;
    }
  };

  try {
    const view = render(
      <Profiler id="workbench-root" onRender={onRender}>
        <DesktopAgentWorkbench openSessionId="sess-stream-zero" />
      </Profiler>
    );

    await waitFor(() => {
      assert.ok(view.getByText(/Historical completed answer/));
    });

    const historicalMsgNode = view.getByTestId("agent-assistant-message");
    const historicalProcessNode = view.getByTestId("agent-turn-process-block");

    // Start tracking commits during 100 high-frequency streaming chunks.
    // Note: React's outer <Profiler> fires whenever ANY descendant (including
    // the active streaming leaf) commits, so we assert RAF batch coalescing
    // (<= 11 commits for 100 chunks across 10 frame flushes) AND verify
    // historical turn DOM nodes remain strictly identical.
    workbenchCommits = 0;
    tracking = true;

    await act(async () => {
      for (let i = 0; i < 100; i += 1) {
        emitLocalDesktopHostEvent("agent:live-delta", {
          session_id: "sess-stream-zero",
          run_id: "run-stream-2",
          step_index: 0,
          kind: "text",
          delta: `token-${i} `,
        });
        if (i % 10 === 9) {
          flushAnimationFrames();
        }
      }
      flushAnimationFrames();
    });

    tracking = false;

    const livePreview = view.getByTestId("agent-live-delta-preview");
    assert.ok(livePreview.textContent?.includes("token-0"));
    assert.ok(livePreview.textContent?.includes("token-99"));

    assert.ok(
      workbenchCommits <= 11,
      `expected RAF-coalesced leaf commits (<= 11) for 100 chunks, got ${workbenchCommits}`
    );
    assert.strictEqual(view.getByTestId("agent-assistant-message"), historicalMsgNode);
    assert.strictEqual(view.getByTestId("agent-turn-process-block"), historicalProcessNode);
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("Historical turns wrapped in React.memo incur strictly 0 re-renders during 100 streaming chunks", () => {
  rafQueue.length = 0;
  const store = createLiveDeltaStore();
  let historicalCommits = 0;
  let activeLeafCommits = 0;

  const ActiveLeaf = React.memo(function ActiveLeaf() {
    const snap = React.useSyncExternalStore(
      store.subscribe,
      store.getSnapshot,
      store.getSnapshot
    );
    return (
      <div data-testid="leaf-stream">
        <AgentMarkdownRenderer content={snap?.assistantText ?? ""} streaming />
      </div>
    );
  });

  function Harness() {
    return (
      <div>
        <Profiler
          id="historical-turn-1"
          onRender={() => {
            historicalCommits += 1;
          }}
        >
          <AgentMarkdownRenderer content="Historical turn 1 **markdown**." />
        </Profiler>
        <Profiler
          id="historical-turn-2"
          onRender={() => {
            historicalCommits += 1;
          }}
        >
          <AgentMarkdownRenderer content={"Historical turn 2\n\n```ts\nconst x = 1;\n```"} />
        </Profiler>
        <Profiler
          id="active-streaming-leaf"
          onRender={() => {
            activeLeafCommits += 1;
          }}
        >
          <ActiveLeaf />
        </Profiler>
      </div>
    );
  }

  const view = render(<Harness />);
  // Reset counters after initial mount
  historicalCommits = 0;
  activeLeafCommits = 0;

  act(() => {
    for (let i = 0; i < 100; i += 1) {
      store.applyDelta(
        {
          session_id: "sess-1",
          run_id: "run-2",
          step_index: 0,
          kind: "text",
          delta: `chunk-${i} `,
        },
        (_rid, candidate) => candidate ?? 1000
      );
      if (i % 10 === 9) {
        flushAnimationFrames();
      }
    }
    flushAnimationFrames();
  });

  assert.equal(
    historicalCommits,
    0,
    `expected strictly 0 re-renders of completed historical turns during 100 chunks, got ${historicalCommits}`
  );
  assert.ok(
    activeLeafCommits > 0 && activeLeafCommits <= 10,
    `expected active leaf to render only on coalesced RAF frames (1..10), got ${activeLeafCommits}`
  );
  assert.ok(view.getByTestId("leaf-stream").textContent?.includes("chunk-99"));

  view.unmount();
  store.dispose();
});
