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
import { CHANNEL_PREFERENCES_CHANGED_EVENT } from "@/lib/channelPreferences";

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
    assert.ok(view.getByTestId("floating-agent-model-pill").querySelector('[data-testid="agent-model-picker-free-badge"]') !== null);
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

test("FloatingAgentDialog guards CJK IME Enter composition and forwards structured insar_context", async () => {
  const sentCalls: Array<{
    sid: string;
    text: string;
    source: string | null;
    modelId: string | null;
    insar: unknown;
  }> = [];
  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeReadyCustomChannel()],
    sessionsCreate: async () => ({ session_id: "sess-ime-1", ephemeral: true }),
    send: async (sid, text, ctx) => {
      sentCalls.push({
        sid,
        text,
        source: ctx?.source ?? null,
        modelId: ctx?.model?.model_id ?? null,
        insar: ctx?.insar_context,
      });
      return `run-${sentCalls.length}`;
    },
    streamPoll: async () => ({
      cursor: sentCalls.length * 10,
      events: [
        {
          seq: sentCalls.length * 2 - 1,
          kind: "message",
          payload: { run_id: `run-${sentCalls.length}`, role: "user", text: sentCalls[sentCalls.length - 1]?.text ?? "" },
        } as AgentStreamEvent,
        {
          seq: sentCalls.length * 2,
          kind: "conclusion",
          payload: { run_id: `run-${sentCalls.length}`, text: "Done", claims: [] },
        } as AgentStreamEvent,
      ],
    }),
    runCancel: async () => ({ cancelled: true }),
  };

  const snapshot = {
    schema_version: 3,
    captured_at: "2026-03-01T00:00:00Z",
    workflow: { stage: "pairing" },
    readiness: { ready: true },
    staged: { scenes: 8, pairs: 14 },
  };

  const view = render(
    React.createElement(FloatingAgentDialog, {
      moduleTitle: "InSAR Insight",
      contextBadge: "01 · Pairing",
      insarContext: snapshot,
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

    // Subsequent plain Enter submits with the structured snapshot, not a text prefix
    fireEvent.keyDown(textarea, { key: "Enter" });
    await waitFor(() => {
      assert.equal(sentCalls.length, 1);
    });
    assert.equal(sentCalls[0].text, "检查基线连通性");
    assert.equal(sentCalls[0].source, "insar_floating");
    assert.deepEqual(sentCalls[0].insar, snapshot);
    assert.equal(sentCalls[0].modelId, "demo-chat-model");
    assert.equal(view.getByTestId("floating-agent-msg-user").textContent, "检查基线连通性");
    assert.ok(!view.container.textContent?.includes("Staged Scenes"));

    // Context badge stays a static chip while the snapshot keeps traveling on later turns
    const contextPill = view.getByTestId("floating-agent-context-pill");
    assert.equal(contextPill.getAttribute("aria-pressed"), null);

    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-send-btn") !== null);
    });
    fireEvent.change(textarea, { target: { value: "Plain follow-up question" } });
    fireEvent.keyDown(textarea, { key: "Enter" });
    await waitFor(() => {
      assert.equal(sentCalls.length, 2);
    });
    assert.equal(sentCalls[1].text, "Plain follow-up question");
    assert.equal(sentCalls[1].source, "insar_floating");
    assert.deepEqual(sentCalls[1].insar, snapshot);
    assert.deepEqual(
      view.getAllByTestId("floating-agent-msg-user").map((el) => el.textContent),
      ["检查基线连通性", "Plain follow-up question"],
    );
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
    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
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

test("FloatingAgentDialog cancels orphaned backend run if Stop is clicked before bridge.send resolves", async () => {
  const cancelledRuns: string[] = [];
  let resolveDeferredSend!: (runId: string) => void;

  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeReadyCustomChannel()],
    sessionsCreate: async () => ({ session_id: "sess-orphan-1" }),
    send: async () =>
      await new Promise<string>((resolve) => {
        resolveDeferredSend = resolve;
      }),
    streamPoll: async () => ({ cursor: 0, events: [] }),
    runCancel: async (runId) => {
      cancelledRuns.push(runId);
      return { cancelled: true };
    },
  };

  const view = render(
    React.createElement(FloatingAgentDialog, {
      moduleTitle: "InSAR Companion",
      contextBadge: "04 · MintPy",
      contextPayload: "Active Step: 04",
      quickPrompts: ["Run diagnostics"],
      open: true,
      hideTrigger: true,
      agentBridgeOverride: bridge,
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-model-pill") !== null);
    });

    // Submit prompt while send() remains pending (activeRunId is still null)
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null);
    });

    // Click Stop BEFORE bridge.send resolves
    fireEvent.click(view.getByTestId("floating-agent-stop-btn"));
    assert.deepEqual(cancelledRuns, []);
    assert.ok(view.queryByTestId("floating-agent-send-btn") !== null);

    // Once bridge.send finally resolves with a runId, runCancel MUST be invoked immediately
    await act(async () => {
      resolveDeferredSend("run-late-777");
      await Promise.resolve();
      await Promise.resolve();
    });

    await waitFor(() => {
      assert.deepEqual(cancelledRuns, ["run-late-777"]);
    });
    assert.ok(view.queryByTestId("floating-agent-stop-btn") === null);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("FloatingAgentDialog awaits in-flight first-turn sessionsCreate + send before handing off sessionId to full Agent", async () => {
  let resolveCreate!: (val: { session_id: string }) => void;
  let resolveSend!: (runId: string) => void;
  const openedSessionIds: Array<string | null | undefined> = [];

  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeReadyCustomChannel()],
    sessionsCreate: async () =>
      await new Promise((resolve) => {
        resolveCreate = resolve;
      }),
    send: async () =>
      await new Promise<string>((resolve) => {
        resolveSend = resolve;
      }),
    streamPoll: async () => ({ cursor: 0, events: [] }),
    runCancel: async () => ({ cancelled: true }),
  };

  const view = render(
    React.createElement(FloatingAgentDialog, {
      moduleTitle: "InSAR Companion",
      contextBadge: "03 · Stack",
      contextPayload: "Active Step: 03",
      quickPrompts: ["Inspect stack"],
      open: true,
      hideTrigger: true,
      agentBridgeOverride: bridge,
      onOpenFullAgent: (sid) => {
        openedSessionIds.push(sid);
      },
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-model-pill") !== null);
    });

    // Start first turn (sessionsCreate is deferred)
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null);
    });

    // Immediately click "Open in Full Agent Workbench" while boot is in-flight
    const handoffBtn = view.getByTestId("floating-agent-continue-btn") as HTMLButtonElement;
    fireEvent.click(handoffBtn);
    assert.equal(openedSessionIds.length, 0);
    assert.equal(handoffBtn.disabled, true);

    // Resolve sessionsCreate -> still waits for send() so prompt isn't dropped
    await act(async () => {
      resolveCreate({ session_id: "sess-boot-99" });
      await Promise.resolve();
    });
    assert.equal(openedSessionIds.length, 0);

    // Resolve send() -> now handoff fires with the real sessionId
    await act(async () => {
      resolveSend("run-boot-1");
      await Promise.resolve();
      await Promise.resolve();
    });

    await waitFor(() => {
      assert.deepEqual(openedSessionIds, ["sess-boot-99"]);
    });
  } finally {
    view.unmount();
    cleanup();
  }
});

test("FloatingAgentDialog scopes Escape away from external modals / defaultPrevented and restores focus to trigger", async () => {
  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeReadyCustomChannel()],
    sessionsCreate: async () => ({ session_id: "sess-esc-1" }),
    send: async () => "run-esc-1",
    streamPoll: async () => ({ cursor: 0, events: [] }),
    runCancel: async () => ({ cancelled: true }),
  };

  function EscapeHarness() {
    const [open, setOpen] = React.useState(true);
    const [externalModalOpen, setExternalModalOpen] = React.useState(true);
    const triggerRef = React.useRef<HTMLButtonElement | null>(null);
    return React.createElement(
      "div",
      null,
      React.createElement(
        "button",
        {
          ref: triggerRef,
          type: "button",
          "data-testid": "external-trigger-btn",
          onClick: () => setOpen((v) => !v),
        },
        "Toggle",
      ),
      externalModalOpen
        ? React.createElement(
            "div",
            { role: "dialog", "aria-modal": "true", "data-testid": "external-modal" },
            React.createElement(
              "button",
              {
                type: "button",
                "data-testid": "close-external-modal",
                onClick: () => setExternalModalOpen(false),
              },
              "Close modal",
            ),
          )
        : null,
      React.createElement(FloatingAgentDialog, {
        moduleTitle: "InSAR Companion",
        contextBadge: "01 · Pairing",
        contextPayload: "Active Step: 01",
        quickPrompts: ["Prompt"],
        open,
        onOpenChange: setOpen,
        hideTrigger: true,
        triggerRef,
        agentBridgeOverride: bridge,
      }),
    );
  }

  const view = render(React.createElement(EscapeHarness));
  try {
    // 1. External aria-modal dialog is open -> Escape must NOT close FloatingAgentDialog
    fireEvent.keyDown(window, { key: "Escape" });
    assert.ok(view.queryByTestId("floating-agent-dialog") !== null);

    // Close external modal
    fireEvent.click(view.getByTestId("close-external-modal"));
    assert.ok(view.queryByTestId("external-modal") === null);

    // 2. defaultPrevented Escape must NOT close FloatingAgentDialog
    const preventedEv = new window.KeyboardEvent("keydown", { key: "Escape", cancelable: true });
    preventedEv.preventDefault();
    window.dispatchEvent(preventedEv);
    assert.ok(view.queryByTestId("floating-agent-dialog") !== null);

    // 3. Focus inside FloatingAgentDialog + normal Escape closes it and restores trigger focus
    const textarea = view.getByTestId("floating-agent-input") as HTMLTextAreaElement;
    textarea.focus();
    fireEvent.keyDown(textarea, { key: "Escape" });

    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-dialog") === null);
    });
    assert.ok(document.activeElement === view.getByTestId("external-trigger-btn"));
  } finally {
    view.unmount();
    cleanup();
  }
});

test("FloatingAgentDialog invalidates pending full-Agent handoff when New Chat or Close happens mid-boot", async () => {
  let resolveCreate!: (val: { session_id: string }) => void;
  const openedSessionIds: Array<string | null | undefined> = [];

  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeReadyCustomChannel()],
    sessionsCreate: async () =>
      await new Promise((resolve) => {
        resolveCreate = resolve;
      }),
    send: async () => "run-should-not-run",
    streamPoll: async () => ({ cursor: 0, events: [] }),
    runCancel: async () => ({ cancelled: true }),
  };

  const view = render(
    React.createElement(FloatingAgentDialog, {
      moduleTitle: "InSAR Companion",
      contextBadge: "03 · Stack",
      contextPayload: "Active Step: 03",
      quickPrompts: ["Inspect stack"],
      open: true,
      hideTrigger: true,
      agentBridgeOverride: bridge,
      onOpenFullAgent: (sid) => {
        openedSessionIds.push(sid);
      },
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-model-pill") !== null);
    });

    // Submit first prompt (sessionsCreate pending) and click Open in Full Agent Workbench
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null);
    });
    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));

    // Click New Chat before sessionsCreate resolves
    fireEvent.click(view.getByTestId("floating-agent-new-btn"));

    // Now resolve the stale sessionsCreate promise
    await act(async () => {
      resolveCreate({ session_id: "sess-stale-reset" });
      await Promise.resolve();
      await Promise.resolve();
    });

    // onOpenFullAgent MUST NOT be called
    assert.equal(openedSessionIds.length, 0);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("FloatingAgentDialog cancels pending full-Agent handoff and keeps visible error when sessionsCreate rejects", async () => {
  let rejectCreate!: (err: Error) => void;
  const openedSessionIds: Array<string | null | undefined> = [];

  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => [makeReadyCustomChannel()],
    sessionsCreate: async () =>
      await new Promise((_, reject) => {
        rejectCreate = reject;
      }),
    send: async () => "run-never",
    streamPoll: async () => ({ cursor: 0, events: [] }),
    runCancel: async () => ({ cancelled: true }),
  };

  const view = render(
    React.createElement(FloatingAgentDialog, {
      moduleTitle: "InSAR Companion",
      contextBadge: "04 · MintPy",
      contextPayload: "Active Step: 04",
      quickPrompts: ["Check tropo"],
      open: true,
      hideTrigger: true,
      agentBridgeOverride: bridge,
      onOpenFullAgent: (sid) => {
        openedSessionIds.push(sid);
      },
    }),
  );

  try {
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-model-pill") !== null);
    });

    // Submit first prompt and click Open in Full Agent Workbench while sessionsCreate is in-flight
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null);
    });
    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));

    // Reject sessionsCreate
    await act(async () => {
      rejectCreate(new Error("Session store unavailable"));
      await Promise.resolve();
      await Promise.resolve();
    });

    // Must NOT navigate away and MUST keep error visible in dialog
    await waitFor(() => {
      assert.ok(view.queryByTestId("floating-agent-msg-error") !== null);
    });
    assert.ok(
      view.getByTestId("floating-agent-msg-error").textContent?.includes("Session store unavailable"),
    );
    assert.equal(openedSessionIds.length, 0);
  } finally {
    view.unmount();
    cleanup();
  }
});
