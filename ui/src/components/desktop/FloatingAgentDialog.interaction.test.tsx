import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import {
  FloatingAgentDialog,
  type FloatingAgentBridgeSlice,
} from "./FloatingAgentDialog";
import type { AgentChannelView, AgentStreamEvent } from "@/shell/api/agentBridgeTypes";

function makeGuestFreeChannel(): AgentChannelView {
  return {
    id: "eostage-official",
    display_name: "EOStage Official",
    protocol: "openai_chat_completions",
    base_url: "https://api.eostage.org/v1",
    model: "eostage-free-mini",
    models: [
      {
        id: "eostage-free-mini",
        name: "EOStage Free Mini",
        is_free: true,
        input_types: ["text"],
        reasoning_levels: [],
      },
      {
        id: "eostage-pro",
        name: "EOStage Pro",
        is_free: false,
        input_types: ["text"],
        reasoning_levels: [],
      },
    ],
    key_ready: false,
    is_default: true,
  };
}

function makeReadyCustomChannel(): AgentChannelView {
  return {
    id: "custom-openai",
    display_name: "Custom",
    protocol: "openai_chat_completions",
    base_url: "https://example.invalid/v1",
    model: "demo-chat-model",
    models: [
      {
        id: "demo-chat-model",
        input_types: ["text"],
        reasoning_levels: [],
      },
    ],
    key_ready: true,
    is_default: true,
  };
}

test("FloatingAgentDialog recognizes guest free official models as ready and blocks when unconfigured", async () => {
  let settingsOpened = 0;
  const guestBridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeGuestFreeChannel()],
    sessionsCreate: async () => ({ session_id: "sess-guest-1" }),
    send: async () => "run-guest-1",
    streamPoll: async () => ({
      cursor: 2,
      events: [
        {
          seq: 1,
          kind: "conclusion",
          payload: { run_id: "run-guest-1", text: "Guest model reply ok", claims: [] },
        } as AgentStreamEvent,
      ],
    }),
    runCancel: async () => ({ cancelled: true }),
  };

  const view = render(
    React.createElement(FloatingAgentDialog, {
      moduleTitle: "InSAR Companion",
      contextBadge: "04 · MintPy",
      contextPayload: "Active Step: 04 MintPy",
      quickPrompts: ["Prompt A", "Prompt B", "Prompt C"],
      open: true,
      hideTrigger: true,
      agentBridgeOverride: guestBridge,
      onOpenModelSettings: () => {
        settingsOpened += 1;
      },
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-model-pill") !== null);
    });
    assert.ok(
      view.getByTestId("floating-agent-model-pill").textContent?.includes("eostage-free-mini"),
    );
    assert.ok(view.queryByTestId("floating-agent-free-badge") !== null);
    assert.ok(view.queryByTestId("floating-agent-no-model-banner") === null);

    // Clicking quick prompt sends through guest free model cleanly
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-msg-assistant") !== null);
    });
    assert.ok(
      view.getByTestId("floating-agent-msg-assistant").textContent?.includes("Guest model reply ok"),
    );

    // Re-render with genuinely unconfigured channels
    const emptyBridge: FloatingAgentBridgeSlice = {
      ...guestBridge,
      channelsGet: async () => [],
    };
    view.rerender(
      React.createElement(FloatingAgentDialog, {
        moduleTitle: "InSAR Companion",
        contextBadge: "04 · MintPy",
        contextPayload: "Active Step: 04 MintPy",
        quickPrompts: ["Prompt A"],
        open: true,
        hideTrigger: true,
        agentBridgeOverride: emptyBridge,
        onOpenModelSettings: () => {
          settingsOpened += 1;
        },
      }),
    );

    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-no-model-banner") !== null);
    });
    fireEvent.click(view.getByTestId("floating-agent-model-settings-btn"));
    assert.equal(settingsOpened, 1);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("FloatingAgentDialog guards CJK IME Enter composition and toggles context payload injection", async () => {
  const sentCalls: Array<{ sid: string; text: string; source: string | null }> = [];
  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeReadyCustomChannel()],
    sessionsCreate: async () => ({ session_id: "sess-ime-1" }),
    send: async (sid, text, ctx) => {
      sentCalls.push({ sid, text, source: ctx?.source ?? null });
      return `run-${sentCalls.length}`;
    },
    streamPoll: async () => ({
      cursor: 10,
      events: [
        {
          seq: sentCalls.length,
          kind: "conclusion",
          payload: { run_id: `run-${sentCalls.length}`, text: "Done", claims: [] },
        } as AgentStreamEvent,
      ],
    }),
    runCancel: async () => ({ cancelled: true }),
  };

  const view = render(
    React.createElement(FloatingAgentDialog, {
      moduleTitle: "InSAR Companion",
      contextBadge: "01 · Pairing",
      contextPayload: "Staged Scenes: 8, Active Pairs: 14",
      quickPrompts: ["Check baseline"],
      open: true,
      hideTrigger: true,
      agentBridgeOverride: bridge,
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-model-pill") !== null);
    });

    const textarea = view.getByTestId("floating-agent-input") as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "检查基线连通性" } });

    // During active IME composition, Enter must NOT submit
    fireEvent.compositionStart(textarea);
    fireEvent.keyDown(textarea, { key: "Enter", keyCode: 229 });
    assert.equal(sentCalls.length, 0);

    // Immediately after compositionEnd (WebKit synchronous Enter quirk), first Enter is guarded
    fireEvent.compositionEnd(textarea);
    fireEvent.keyDown(textarea, { key: "Enter" });
    assert.equal(sentCalls.length, 0);

    // Shift+Enter must NOT submit
    fireEvent.keyDown(textarea, { key: "Enter", shiftKey: true });
    assert.equal(sentCalls.length, 0);

    // Subsequent plain Enter submits with context attached
    fireEvent.keyDown(textarea, { key: "Enter" });
    await waitFor(() => {
      assert.equal(sentCalls.length, 1);
    });
    assert.ok(sentCalls[0].text.includes("[01 · Pairing]"));
    assert.ok(sentCalls[0].text.includes("Staged Scenes: 8, Active Pairs: 14"));
    assert.ok(sentCalls[0].text.includes("检查基线连通性"));
    assert.equal(sentCalls[0].source, "insar:01 · Pairing");

    // Wait for first run to settle before detaching context and sending second turn
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-send-btn") !== null);
    });

    const contextPill = view.getByTestId("floating-agent-context-pill");
    assert.equal(contextPill.getAttribute("aria-pressed"), "true");
    fireEvent.click(contextPill);
    assert.equal(contextPill.getAttribute("aria-pressed"), "false");

    fireEvent.change(textarea, { target: { value: "Plain follow-up question" } });
    fireEvent.keyDown(textarea, { key: "Enter" });
    await waitFor(() => {
      assert.equal(sentCalls.length, 2);
    });
    assert.equal(sentCalls[1].text, "Plain follow-up question");
    assert.equal(sentCalls[1].source, null);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("FloatingAgentDialog supports stop button runCancel, New Chat generation isolation, Escape close, and full Agent handoff", async () => {
  const cancelledRuns: string[] = [];
  let openedFullSid: string | null | undefined = undefined;
  let openState = true;
  let resolveSlowPoll: ((val: { cursor: number; events: AgentStreamEvent[] }) => void) | null =
    null;

  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeReadyCustomChannel()],
    sessionsCreate: async () => ({ session_id: "sess-handoff-42" }),
    send: async () => "run-stream-99",
    streamPoll: async () =>
      await new Promise((resolve) => {
        resolveSlowPoll = resolve;
      }),
    runCancel: async (runId) => {
      cancelledRuns.push(runId);
      return { cancelled: true };
    },
  };

  const view = render(
    React.createElement(FloatingAgentDialog, {
      moduleTitle: "InSAR Companion",
      contextBadge: "05 · Velocity",
      contextPayload: "Results: ready",
      quickPrompts: ["Analyze subsidence"],
      open: openState,
      onOpenChange: (next) => {
        openState = next;
      },
      hideTrigger: true,
      agentBridgeOverride: bridge,
      onOpenFullAgent: (sid) => {
        openedFullSid = sid;
      },
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-model-pill") !== null);
    });

    // Send a message that stays streaming on streamPoll
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null);
    });

    // Handoff to full Agent workbench passes exact session_id
    fireEvent.click(view.getByTestId("floating-agent-open-full-btn"));
    assert.equal(openedFullSid, "sess-handoff-42");

    // Clicking Stop cancels active run via runCancel
    fireEvent.click(view.getByTestId("floating-agent-stop-btn"));
    await waitFor(() => {
      assert.deepEqual(cancelledRuns, ["run-stream-99"]);
    });

    // Clicking New Chat clears conversation and discards any late stale poll resolution
    fireEvent.click(view.getByTestId("floating-agent-new-btn"));
    assert.ok(view.queryByTestId("floating-agent-empty-state") !== null);

    await act(async () => {
      resolveSlowPoll?.({
        cursor: 99,
        events: [
          {
            seq: 99,
            kind: "conclusion",
            payload: { run_id: "run-stream-99", text: "STALE_LEAK_TEXT", claims: [] },
          } as AgentStreamEvent,
        ],
      });
      await Promise.resolve();
    });
    assert.ok(view.queryByTestId("floating-agent-msg-assistant") === null);
    assert.ok(!view.container.textContent?.includes("STALE_LEAK_TEXT"));

    // Escape closes the floating window
    fireEvent.keyDown(window, { key: "Escape" });
    assert.equal(openState, false);
  } finally {
    view.unmount();
    cleanup();
  }
});
