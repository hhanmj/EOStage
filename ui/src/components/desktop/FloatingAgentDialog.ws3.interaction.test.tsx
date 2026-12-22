import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import {
  FloatingAgentDialog,
  setFloatingAgentBootWaitTimeoutForTest,
  type FloatingAgentBridgeSlice,
} from "./FloatingAgentDialog";
import type { AgentChannelView, AgentStreamEvent } from "@/shell/api/agentBridgeTypes";
import { CHANNEL_PREFERENCES_CHANGED_EVENT } from "@/lib/channelPreferences";
import {
  buildInsarLiveContextSnapshot,
  type InsarLiveContextInput,
} from "@/lib/insarLiveContext";
import { syncAgentModelSelection } from "./AgentModelPicker";
import {
  GLOBAL_MODEL_SESSION_KEY,
  LEGACY_MODEL_SELECTION_STORAGE_KEY,
  SESSION_MODEL_SELECTIONS_STORAGE_KEY,
  loadSessionModelSelections,
} from "@/shell/api/agentModelSelectionMemory";

function clearModelSelectionStorage() {
  window.localStorage.removeItem(SESSION_MODEL_SELECTIONS_STORAGE_KEY);
  window.localStorage.removeItem(LEGACY_MODEL_SELECTION_STORAGE_KEY);
}

function makeSnapshot(overrides: Partial<InsarLiveContextInput> = {}) {
  return buildInsarLiveContextSnapshot({
    capturedAt: "2026-03-01T00:00:00Z",
    activeModule: "04",
    stageLabel: "MintPy inversion",
    earthdataReady: true,
    earthdataStatus: "ready",
    mintpyReady: true,
    mintpyVersion: "mintpy-1.5",
    sceneCount: 8,
    pairCount: 14,
    stackReady: true,
    recentErrors: [],
    ...overrides,
  });
}

const snapshot = makeSnapshot();

const readyChannel: AgentChannelView = {
  id: "custom-openai",
  display_name: "Custom",
  protocol: "openai_chat_completions",
  base_url: "https://example.invalid/v1",
  model: "model-a",
  models: [
    { id: "model-a", input_types: ["text"], reasoning_levels: [] },
    { id: "model-b", input_types: ["text"], reasoning_levels: [] },
  ],
  key_ready: true,
  is_default: true,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function conclusionEvent(seq: number, runId: string, text: string): AgentStreamEvent {
  return { seq, kind: "conclusion", payload: { run_id: runId, text, claims: [] } };
}

function userEvent(seq: number, runId: string, text: string): AgentStreamEvent {
  return { seq, kind: "message", payload: { run_id: runId, role: "user", text } };
}

interface BridgeRecorder {
  bridge: FloatingAgentBridgeSlice;
  createCalls: Array<{ title: string | null | undefined; workspace: string | null | undefined; ephemeral: boolean | undefined }>;
  sendCalls: Array<{ sid: string; text: string; source: string | null; modelId: string | null; insar: unknown }>;
  promoteCalls: string[];
  listCalls: Array<{ includeArchived?: boolean; includeEphemeral?: boolean } | undefined>;
  pollCalls: Array<{ sid: string; cursor: number }>;
  order: string[];
}

function makeRecorder(overrides: Partial<FloatingAgentBridgeSlice> = {}): BridgeRecorder {
  const recorder: BridgeRecorder = {
    createCalls: [],
    sendCalls: [],
    promoteCalls: [],
    listCalls: [],
    pollCalls: [],
    order: [],
    bridge: {} as FloatingAgentBridgeSlice,
  };
  recorder.bridge = {
    channelsGet: async () => [readyChannel],
    disabledItemsGet: async () => ({
      disabled_providers: [],
      disabled_models: [],
      disabled_skills: [],
    }),
    sessionsCreate: async (title, workspace, ephemeral) => {
      recorder.createCalls.push({ title, workspace, ephemeral });
      return { session_id: "sess-ephemeral-1", ephemeral: true } as never;
    },
    sessionsPromote: async (sid) => {
      recorder.promoteCalls.push(sid);
      recorder.order.push("promote");
      return { session_id: sid, ephemeral: false } as never;
    },
    sessionsList: async (options) => {
      recorder.listCalls.push(options);
      return [] as never;
    },
    send: async (sid, text, context) => {
      recorder.sendCalls.push({
        sid,
        text,
        source: context?.source ?? null,
        modelId: context?.model?.model_id ?? null,
        insar: context?.insar_context,
      });
      return `run-${recorder.sendCalls.length}`;
    },
    streamPoll: async (sid, cursor) => {
      recorder.pollCalls.push({ sid, cursor });
      const sendCount = recorder.sendCalls.length;
      if (sid === "sess-ephemeral-1" && sendCount > 0 && cursor < sendCount * 10) {
        return {
          cursor: sendCount * 10,
          events: [conclusionEvent(sendCount * 2, `run-${sendCount}`, "Reply ok")],
        };
      }
      return { cursor, events: [] };
    },
    runCancel: async () => true,
    ...overrides,
  };
  return recorder;
}

function baseProps(overrides: Record<string, unknown> = {}) {
  return {
    moduleTitle: "InSAR 知微",
    contextBadge: "04 · MintPy",
    insarContext: snapshot,
    quickPrompts: ["Check baseline"],
    open: true,
    hideTrigger: true,
    ...overrides,
  };
}

test("opening the floating dialog never creates a session and shows the temporary badge", async () => {
  const recorder = makeRecorder();
  const view = render(
    React.createElement(FloatingAgentDialog, { ...baseProps(), agentBridgeOverride: recorder.bridge }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    assert.equal(recorder.createCalls.length, 0, "opening must not call sessionsCreate");
    assert.equal(recorder.sendCalls.length, 0);
    assert.ok(view.queryByTestId("floating-agent-ephemeral-badge") !== null);
    assert.equal((view.getByTestId("floating-agent-save-btn") as HTMLButtonElement).disabled, true);
    assert.equal(view.queryByTestId("floating-agent-history-menu"), null);
    assert.ok(view.queryByTestId("floating-agent-empty-state") !== null);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("first send creates an ephemeral session and carries insar_context plus the selected model", async () => {
  const recorder = makeRecorder();
  const view = render(
    React.createElement(FloatingAgentDialog, { ...baseProps(), agentBridgeOverride: recorder.bridge }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant") !== null));

    assert.equal(recorder.createCalls.length, 1);
    assert.ok(recorder.createCalls[0].title?.startsWith("InSAR 知微"));
    assert.equal(recorder.createCalls[0].workspace, null);
    assert.equal(recorder.createCalls[0].ephemeral, true, "first send must create an ephemeral session");

    assert.equal(recorder.sendCalls.length, 1);
    assert.equal(recorder.sendCalls[0].text, "Check baseline");
    assert.equal(recorder.sendCalls[0].source, "insar_floating");
    assert.equal(recorder.sendCalls[0].modelId, "model-a");
    assert.deepEqual(recorder.sendCalls[0].insar, snapshot);

    // The user bubble only shows the user's own words, never diagnostics.
    const bubble = view.getByTestId("floating-agent-msg-user");
    assert.equal(bubble.textContent, "Check baseline");
    assert.ok(!bubble.textContent?.includes("Staged Scenes"));
    assert.ok(!bubble.textContent?.includes("schema_version"));
    assert.ok(!bubble.textContent?.includes("04 · MintPy"));
    assert.ok(view.queryByTestId("floating-agent-ephemeral-badge") !== null);
    assert.equal((view.getByTestId("floating-agent-save-btn") as HTMLButtonElement).disabled, false);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("completed send restores the ready control and an empty click only focuses the composer", async () => {
  const recorder = makeRecorder();
  const view = render(
    React.createElement(FloatingAgentDialog, { ...baseProps(), agentBridgeOverride: recorder.bridge }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    const input = view.getByTestId("floating-agent-input") as HTMLTextAreaElement;
    fireEvent.change(input, { target: { value: "Check readiness" } });
    fireEvent.click(view.getByTestId("floating-agent-send-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant") !== null));

    const sendButton = view.getByTestId("floating-agent-send-btn") as HTMLButtonElement;
    await waitFor(() => assert.equal(sendButton.disabled, false));
    assert.equal(input.value, "");
    fireEvent.click(sendButton);
    assert.equal(recorder.sendCalls.length, 1, "an empty composer must not resubmit the previous turn");
    assert.equal(document.activeElement, input);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("saving promotes the ephemeral session, clears the temporary badge and refreshes saved history", async () => {
  const recorder = makeRecorder({
    sessionsList: async (options) => {
      recorder.listCalls.push(options);
      return [
        {
          session_id: "sess-ephemeral-1",
          title: "Saved stack",
          created_at: "2026-03-01T00:00:00Z",
          updated_at: "2026-03-02T00:00:00Z",
          run_ids: ["run-1"],
          ephemeral: false,
        },
      ] as never;
    },
  });
  const view = render(
    React.createElement(FloatingAgentDialog, { ...baseProps(), agentBridgeOverride: recorder.bridge }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant") !== null));

    fireEvent.click(view.getByTestId("floating-agent-save-btn"));
    await waitFor(() => assert.deepEqual(recorder.promoteCalls, ["sess-ephemeral-1"]));
    await waitFor(() => assert.equal(view.queryByTestId("floating-agent-ephemeral-badge"), null));
    assert.equal((view.getByTestId("floating-agent-save-btn") as HTMLButtonElement).disabled, true);
    assert.ok(recorder.listCalls.some((options) => options?.includeEphemeral === false));

    fireEvent.click(view.getByTestId("floating-agent-history-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-history-item-0") !== null));
    assert.ok(view.getByTestId("floating-agent-history-item-0").textContent?.includes("Saved stack"));
  } finally {
    view.unmount();
    cleanup();
  }
});

test("continue on an active ephemeral session promotes before opening the workbench", async () => {
  const promoteGate = deferred<unknown>();
  const opened: Array<string | null | undefined> = [];
  const recorder = makeRecorder({
    sessionsPromote: async (sid) => {
      recorder.promoteCalls.push(sid);
      recorder.order.push("promote");
      return (await promoteGate.promise) as never;
    },
  });
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: (sid) => {
        recorder.order.push("open");
        opened.push(sid);
      },
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant") !== null));

    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    assert.deepEqual(recorder.promoteCalls, ["sess-ephemeral-1"]);
    assert.equal(opened.length, 0, "navigation must wait for promotion");
    assert.equal((view.getByTestId("floating-agent-continue-btn") as HTMLButtonElement).disabled, true);

    await act(async () => {
      promoteGate.resolve({ session_id: "sess-ephemeral-1", ephemeral: false });
    });
    await waitFor(() => assert.deepEqual(opened, ["sess-ephemeral-1"]));
    assert.deepEqual(recorder.order, ["promote", "open"]);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("continue on an idle draft opens a fresh workbench session without creating or promoting", async () => {
  const opened: Array<string | null | undefined> = [];
  const recorder = makeRecorder();
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: (sid) => opened.push(sid),
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    await waitFor(() => assert.deepEqual(opened, [null]));
    assert.equal(recorder.createCalls.length, 0);
    assert.equal(recorder.promoteCalls.length, 0);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("saved history lists persisted sessions and replays them from cursor zero as persisted", async () => {
  const opened: Array<string | null | undefined> = [];
  const recorder = makeRecorder({
    sessionsList: async (options) => {
      recorder.listCalls.push(options);
      return [
        {
          session_id: "sess-old",
          title: "Old MintPy stack",
          created_at: "2026-02-01T00:00:00Z",
          updated_at: "2026-02-02T00:00:00Z",
          run_ids: ["run-old"],
          ephemeral: false,
        },
      ] as never;
    },
    streamPoll: async (sid, cursor) => {
      recorder.pollCalls.push({ sid, cursor });
      if (sid === "sess-old" && cursor === 0) {
        return {
          cursor: 7,
          events: [
            userEvent(1, "run-old", "Old question"),
            { seq: 2, kind: "message", payload: { run_id: "run-old", role: "assistant", text: "Old answer" } } as AgentStreamEvent,
            conclusionEvent(3, "run-old", "Old conclusion"),
          ],
        };
      }
      return { cursor, events: [] };
    },
  });
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: (sid) => opened.push(sid),
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-history-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-history-item-0") !== null));
    assert.ok(recorder.listCalls.some((options) => options?.includeEphemeral === false));

    fireEvent.click(view.getByTestId("floating-agent-history-item-0"));
    await waitFor(() => assert.ok(view.queryAllByTestId("floating-agent-msg-assistant").length > 0));

    assert.deepEqual(recorder.pollCalls.at(-1), { sid: "sess-old", cursor: 0 });
    assert.equal(recorder.sendCalls.length, 0, "replay must not send");
    assert.equal(view.getByTestId("floating-agent-msg-user").textContent, "Old question");
    assert.ok(
      view.getAllByTestId("floating-agent-msg-assistant")[0]?.textContent?.includes("Old answer"),
    );
    assert.equal(view.queryByTestId("floating-agent-ephemeral-badge"), null);
    assert.equal((view.getByTestId("floating-agent-save-btn") as HTMLButtonElement).disabled, true);

    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    await waitFor(() => assert.deepEqual(opened, ["sess-old"]));
    assert.equal(recorder.promoteCalls.length, 0, "persisted sessions continue without promoting");
  } finally {
    view.unmount();
    cleanup();
  }
});

test("model switches follow the picker sync event and disabled preferences fall back automatically", async () => {
  let disabledModels: string[] = [];
  let channelsCalls = 0;
  const recorder = makeRecorder({
    channelsGet: async () => {
      channelsCalls += 1;
      return [readyChannel];
    },
    disabledItemsGet: async () => ({
      disabled_providers: [],
      disabled_models: disabledModels,
      disabled_skills: [],
    }),
  });
  const view = render(
    React.createElement(FloatingAgentDialog, { ...baseProps(), agentBridgeOverride: recorder.bridge }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    assert.ok(view.queryByTestId("agent-model-picker-trigger") !== null, "reuses AgentModelPicker");

    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.equal(recorder.sendCalls.length, 1));
    assert.equal(recorder.sendCalls[0].modelId, "model-a");

    await act(async () => {
      window.dispatchEvent(
        new window.CustomEvent("eostage:agent-model-selection-sync", {
          detail: {
            sessionKey: "sess-ephemeral-1",
            selection: { channel_id: "custom-openai", model_id: "model-b" },
          },
        }),
      );
    });
    fireEvent.change(view.getByTestId("floating-agent-input"), { target: { value: "Use model b" } });
    fireEvent.click(view.getByTestId("floating-agent-send-btn"));
    await waitFor(() => assert.equal(recorder.sendCalls.length, 2));
    assert.equal(recorder.sendCalls[1].modelId, "model-b");

    // Backend disablement of model-b must cool the next send down to model-a.
    disabledModels = ["custom-openai::model-b"];
    const callsBefore = channelsCalls;
    await act(async () => {
      window.dispatchEvent(new window.CustomEvent(CHANNEL_PREFERENCES_CHANGED_EVENT));
    });
    await waitFor(() => assert.ok(channelsCalls > callsBefore));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.change(view.getByTestId("floating-agent-input"), { target: { value: "After disable" } });
    fireEvent.click(view.getByTestId("floating-agent-send-btn"));
    await waitFor(() => assert.equal(recorder.sendCalls.length, 3));
    assert.equal(recorder.sendCalls[2].modelId, "model-a", "disabled model must fall back automatically");
  } finally {
    view.unmount();
    cleanup();
  }
});

test("all channels disabled blocks sending and shows the settings banner", async () => {
  let settingsOpened = 0;
  const recorder = makeRecorder({
    disabledItemsGet: async () => ({
      disabled_providers: ["custom-openai"],
      disabled_models: [],
      disabled_skills: [],
    }),
  });
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenModelSettings: () => {
        settingsOpened += 1;
      },
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-no-model-banner") !== null));
    assert.equal(view.queryByTestId("floating-agent-model-pill"), null);
    assert.equal((view.getByTestId("floating-agent-send-btn") as HTMLButtonElement).disabled, true);
    assert.equal((view.getByTestId("floating-agent-input") as HTMLTextAreaElement).disabled, true);
    assert.equal(
      (view.getByTestId("floating-agent-quick-prompt-0") as HTMLButtonElement).disabled,
      true,
    );
    fireEvent.click(view.getByTestId("floating-agent-model-settings-btn"));
    assert.equal(settingsOpened, 1);
    assert.equal(recorder.createCalls.length, 0);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("header keeps four actions with expand demoted, continue primary, and status/error capsule derived from context", async () => {
  const recorder = makeRecorder();
  const errored = {
    ...snapshot,
    readiness: { ...snapshot.readiness, earthdata_ready: false },
    recent_errors: [
      "[01/HYP3_UNAUTHORIZED] newest account failure",
      "[01/HYP3_OLDER] older account failure",
    ],
  };
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      insarContext: errored,
      quickPrompts: ["Check baseline"],
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: () => {},
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    const actions = view.getByTestId("floating-agent-header-actions");
    assert.equal(actions.querySelectorAll("button").length, 4);
    assert.equal(view.getByTestId("floating-agent-expand-btn").getAttribute("data-priority"), "secondary");
    assert.equal(view.getByTestId("floating-agent-continue-btn").getAttribute("data-priority"), "primary");
    assert.ok(view.getByTestId("floating-agent-expand-btn").className.includes("text-sp-text-muted/70"));

    const capsule = view.getByTestId("floating-agent-status-capsule");
    assert.equal(capsule.getAttribute("data-tone"), "warning");
    assert.ok(capsule.textContent?.includes("newest account failure"));
    assert.ok(!capsule.textContent?.includes("older account failure"));
    assert.ok(
      view.getByTestId("floating-agent-quick-prompt-0").textContent?.includes("诊断最近一次报错"),
      "quick prompts react to the latest error",
    );

    fireEvent.click(view.getByTestId("floating-agent-expand-btn"));
    assert.ok(view.getByTestId("floating-agent-dialog").className.includes("w-[520px]"));

    view.rerender(
      React.createElement(FloatingAgentDialog, {
        ...baseProps(),
        insarContext: makeSnapshot({ mintpyReady: false, mintpyVersion: null }),
        quickPrompts: ["Check baseline"],
        agentBridgeOverride: recorder.bridge,
        onOpenFullAgent: () => {},
      }),
    );
    await waitFor(() => {
      assert.equal(view.getByTestId("floating-agent-status-capsule").getAttribute("data-tone"), "warning");
      assert.ok(
        view.getByTestId("floating-agent-quick-prompt-0").textContent?.includes("检查当前步骤缺失的就绪条件"),
        "MintPy not ready must trigger the readiness prompt",
      );
    });

    view.rerender(
      React.createElement(FloatingAgentDialog, {
        ...baseProps(),
        insarContext: snapshot,
        quickPrompts: ["Check baseline"],
        agentBridgeOverride: recorder.bridge,
        onOpenFullAgent: () => {},
      }),
    );
    await waitFor(() =>
      assert.equal(view.getByTestId("floating-agent-status-capsule").getAttribute("data-tone"), "ready"),
    );
    assert.equal(
      view.getByTestId("floating-agent-quick-prompt-0").textContent,
      "Check baseline",
      "ready context falls back to step prompts",
    );
  } finally {
    view.unmount();
    cleanup();
  }
});
function OpenHarness({
  bridge,
  opened,
}: {
  bridge: FloatingAgentBridgeSlice;
  opened: Array<string | null | undefined>;
}) {
  const [open, setOpen] = React.useState(false);
  return React.createElement(
    "div",
    null,
    React.createElement(
      "button",
      { type: "button", "data-testid": "harness-open-btn", onClick: () => setOpen(true) },
      "Open",
    ),
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      open,
      onOpenChange: setOpen,
      agentBridgeOverride: bridge,
      onOpenFullAgent: (sid) => opened.push(sid),
    }),
  );
}

test("saved session model selection wins over the global default for pill and send", async () => {
  const recorder = makeRecorder({
    sessionsList: async (options) => {
      recorder.listCalls.push(options);
      return [
        {
          session_id: "sess-model-a",
          title: "Session A",
          created_at: "2026-02-01T00:00:00Z",
          updated_at: "2026-02-02T00:00:00Z",
          run_ids: [],
          ephemeral: false,
        },
      ] as never;
    },
    streamPoll: async (sid, cursor) => {
      recorder.pollCalls.push({ sid, cursor });
      if (sid === "sess-model-a" && cursor === 0) {
        return { cursor: 1, events: [conclusionEvent(1, "run-old-a", "Session A answer")] };
      }
      const sendCount = recorder.sendCalls.length;
      if (sendCount > 0 && cursor < sendCount * 10) {
        return {
          cursor: sendCount * 10,
          events: [conclusionEvent(sendCount * 2, `run-${sendCount}`, "Reply ok")],
        };
      }
      return { cursor, events: [] };
    },
  });
  syncAgentModelSelection("sess-model-a", {
    channel_id: "custom-openai",
    model_id: "model-a",
  });
  syncAgentModelSelection(null, {
    channel_id: "custom-openai",
    model_id: "model-b",
  });
  const view = render(
    React.createElement(FloatingAgentDialog, { ...baseProps(), agentBridgeOverride: recorder.bridge }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-history-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-history-item-0") !== null));
    fireEvent.click(view.getByTestId("floating-agent-history-item-0"));
    await waitFor(() =>
      assert.ok(view.getByTestId("agent-model-picker-label").textContent?.includes("model-a")),
    );

    fireEvent.change(view.getByTestId("floating-agent-input"), {
      target: { value: "Continue session A" },
    });
    fireEvent.click(view.getByTestId("floating-agent-send-btn"));
    await waitFor(() => assert.equal(recorder.sendCalls.length, 1));
    assert.equal(
      recorder.sendCalls[0].modelId,
      "model-a",
      "send must use the saved session selection shown by the pill, not the global default",
    );
    assert.equal(
      loadSessionModelSelections()[GLOBAL_MODEL_SESSION_KEY]?.model_id,
      "model-b",
      "sending in a saved session must not overwrite the global draft default",
    );
    assert.equal(
      loadSessionModelSelections()["sess-model-a"]?.model_id,
      "model-a",
      "the saved session keeps its own selection entry",
    );
    await waitFor(() =>
      assert.ok(view.getAllByTestId("floating-agent-msg-assistant").length >= 2),
    );

    await act(async () => {
      syncAgentModelSelection("sess-model-a", {
        channel_id: "custom-openai",
        model_id: "model-b",
      });
      syncAgentModelSelection(null, {
        channel_id: "custom-openai",
        model_id: "model-a",
      });
    });
    await waitFor(() =>
      assert.ok(view.getByTestId("agent-model-picker-label").textContent?.includes("model-b")),
    );
    fireEvent.change(view.getByTestId("floating-agent-input"), {
      target: { value: "Use the latest session model" },
    });
    fireEvent.click(view.getByTestId("floating-agent-send-btn"));
    await waitFor(() => assert.equal(recorder.sendCalls.length, 2));
    assert.equal(
      recorder.sendCalls[1].modelId,
      "model-b",
      "a cross-interface session switch must update both pill and the next send",
    );
  } finally {
    view.unmount();
    cleanup();
    syncAgentModelSelection(null, null);
    clearModelSelectionStorage();
  }
});

test("switching interface changes the model persists into pill and send on reopen", async () => {
  const opened: Array<string | null | undefined> = [];
  const recorder = makeRecorder();
  window.localStorage.setItem(
    SESSION_MODEL_SELECTIONS_STORAGE_KEY,
    JSON.stringify({
      [GLOBAL_MODEL_SESSION_KEY]: { channel_id: "custom-openai", model_id: "model-b" },
    }),
  );
  const view = render(React.createElement(OpenHarness, { bridge: recorder.bridge, opened }));
  try {
    fireEvent.click(view.getByTestId("harness-open-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    await waitFor(() =>
      assert.ok(view.getByTestId("agent-model-picker-label").textContent?.includes("model-b")),
    );

    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.equal(recorder.sendCalls.length, 1));
    assert.equal(
      recorder.sendCalls[0].modelId,
      "model-b",
      "send must use the model the reopened pill shows",
    );
  } finally {
    view.unmount();
    cleanup();
    clearModelSelectionStorage();
  }
});

test("switching saved history cancels the live run instead of orphaning it", async () => {
  const cancelledRuns: string[] = [];
  let resolveSlowPoll: ((value: { cursor: number; events: AgentStreamEvent[] }) => void) | null = null;
  const recorder = makeRecorder({
    send: async () => "run-orphan-risk",
    streamPoll: async (sid, cursor) => {
      recorder.pollCalls.push({ sid, cursor });
      if (sid === "sess-saved") {
        return {
          cursor: 3,
          events: [conclusionEvent(1, "run-saved", "Replayed answer")],
        };
      }
      return await new Promise((resolve) => {
        resolveSlowPoll = resolve;
      });
    },
    sessionsList: async (options) => {
      recorder.listCalls.push(options);
      return [
        {
          session_id: "sess-saved",
          title: "Saved thread",
          created_at: "2026-02-01T00:00:00Z",
          updated_at: "2026-02-02T00:00:00Z",
          run_ids: ["run-saved"],
          ephemeral: false,
        },
      ] as never;
    },
    runCancel: async (runId) => {
      cancelledRuns.push(runId);
      return true;
    },
  });
  const view = render(
    React.createElement(FloatingAgentDialog, { ...baseProps(), agentBridgeOverride: recorder.bridge }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null));

    fireEvent.click(view.getByTestId("floating-agent-history-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-history-item-0") !== null));
    fireEvent.click(view.getByTestId("floating-agent-history-item-0"));

    await waitFor(() => assert.deepEqual(cancelledRuns, ["run-orphan-risk"]));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant") !== null));
    assert.ok(
      view.getAllByTestId("floating-agent-msg-assistant")[0]?.textContent?.includes(
        "Replayed answer",
      ),
    );
    assert.equal(view.queryByTestId("floating-agent-stop-btn"), null);
    await act(async () => {
      resolveSlowPoll?.({ cursor: 9, events: [conclusionEvent(9, "run-orphan-risk", "STALE")] });
      await Promise.resolve();
    });
    assert.ok(!view.container.textContent?.includes("STALE"), "stale live poll must be discarded");
  } finally {
    view.unmount();
    cleanup();
  }
});

test("Stop settles the pending boot so Continue never hangs on a stale first send", async () => {
  const opened: Array<string | null | undefined> = [];
  const recorder = makeRecorder({
    sessionsCreate: async () => await new Promise(() => {}),
    send: async () => "run-never",
  });
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: (sid) => opened.push(sid),
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null));
    fireEvent.click(view.getByTestId("floating-agent-stop-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-send-btn") !== null));

    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    await waitFor(() => assert.deepEqual(opened, [null]));
    assert.equal(
      (view.getByTestId("floating-agent-continue-btn") as HTMLButtonElement).disabled,
      false,
      "Continue returns to idle instead of staying busy",
    );
    assert.equal(view.queryByTestId("floating-agent-action-error"), null);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("switching history settles a pending boot instead of letting it swallow Continue", async () => {
  const opened: Array<string | null | undefined> = [];
  let resolveCreate!: (value: { session_id: string; ephemeral: boolean }) => void;
  const recorder = makeRecorder({
    sessionsCreate: async () => await new Promise((resolve) => { resolveCreate = resolve; }),
    sessionsList: async (options) => {
      recorder.listCalls.push(options);
      return [
        {
          session_id: "sess-saved-boot",
          title: "Saved boot thread",
          created_at: "2026-02-01T00:00:00Z",
          updated_at: "2026-02-02T00:00:00Z",
          run_ids: ["run-saved-boot"],
          ephemeral: false,
        },
      ] as never;
    },
    streamPoll: async (sid, cursor) => {
      recorder.pollCalls.push({ sid, cursor });
      if (sid === "sess-saved-boot") {
        return { cursor: 2, events: [conclusionEvent(1, "run-saved-boot", "Boot replaced")] };
      }
      return { cursor, events: [] };
    },
  });
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: (sid) => opened.push(sid),
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null));

    fireEvent.click(view.getByTestId("floating-agent-history-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-history-item-0") !== null));
    fireEvent.click(view.getByTestId("floating-agent-history-item-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant") !== null));

    await act(async () => {
      resolveCreate({ session_id: "sess-stale-boot", ephemeral: true });
      await Promise.resolve();
      await Promise.resolve();
    });

    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    await waitFor(() => assert.deepEqual(opened, ["sess-saved-boot"]));
    assert.equal(recorder.promoteCalls.length, 0);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("Continue recovers from a boot that never resolves with a timeout error and idle retry", async () => {
  const opened: Array<string | null | undefined> = [];
  setFloatingAgentBootWaitTimeoutForTest(60);
  const recorder = makeRecorder({
    sessionsCreate: async () => await new Promise(() => {}),
    send: async () => "run-never",
  });
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: (sid) => opened.push(sid),
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null));

    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-action-error") !== null));
    assert.ok(view.getByTestId("floating-agent-action-error").textContent?.includes("超时"));
    assert.deepEqual(opened, []);
    assert.equal((view.getByTestId("floating-agent-continue-btn") as HTMLButtonElement).disabled, false);

    // The stuck boot was dropped: a second Continue is a plain idle jump.
    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    await waitFor(() => assert.deepEqual(opened, [null]));
  } finally {
    view.unmount();
    cleanup();
    setFloatingAgentBootWaitTimeoutForTest(null);
  }
});

test("promote failure keeps the ephemeral session and Continue retries successfully", async () => {
  const opened: Array<string | null | undefined> = [];
  let promoteAttempts = 0;
  const recorder = makeRecorder({
    sessionsPromote: async (sid) => {
      promoteAttempts += 1;
      recorder.promoteCalls.push(sid);
      if (promoteAttempts === 1) throw new Error("promote boom");
      return { session_id: sid, ephemeral: false } as never;
    },
  });
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: (sid) => opened.push(sid),
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant") !== null));

    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-action-error") !== null));
    assert.ok(view.getByTestId("floating-agent-action-error").textContent?.includes("promote boom"));
    assert.deepEqual(opened, []);
    assert.ok(view.queryByTestId("floating-agent-ephemeral-badge") !== null);
    assert.equal((view.getByTestId("floating-agent-continue-btn") as HTMLButtonElement).disabled, false);

    fireEvent.click(view.getByTestId("floating-agent-continue-btn"));
    await waitFor(() => assert.deepEqual(opened, ["sess-ephemeral-1"]));
    assert.deepEqual(recorder.promoteCalls, ["sess-ephemeral-1", "sess-ephemeral-1"]);
    assert.equal(view.queryByTestId("floating-agent-ephemeral-badge"), null);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("long saved history uses a bounded scroll menu with every entry reachable", async () => {
  const recorder = makeRecorder({
    sessionsList: async (options) => {
      recorder.listCalls.push(options);
      return Array.from({ length: 30 }, (_, index) => ({
        session_id: `sess-${index}`,
        title: `Saved thread ${index}`,
        created_at: "2026-02-01T00:00:00Z",
        updated_at: "2026-02-02T00:00:00Z",
        run_ids: [],
        ephemeral: false,
      })) as never;
    },
  });
  const view = render(
    React.createElement(FloatingAgentDialog, { ...baseProps(), agentBridgeOverride: recorder.bridge }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-history-btn"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-history-item-29") !== null));

    const menu = view.getByTestId("floating-agent-history-menu");
    assert.ok(menu.className.includes("max-h-[calc(100%-4rem)]"));
    assert.ok(view.getByTestId("floating-agent-history-list").className.includes("overflow-y-auto"));
    assert.equal(view.getAllByTestId(/floating-agent-history-item-/).length, 30);

    fireEvent.click(view.getByTestId("floating-agent-expand-btn"));
    assert.ok(menu.className.includes("max-h-[calc(100%-7rem)]"));
    assert.ok(menu.className.includes("top-[92px]"), "expanded menu clears the wrapped model pill");
  } finally {
    view.unmount();
    cleanup();
  }
});

test("New Chat and Escape close cancel the live run through the generation guard", async () => {
  const cancelledRuns: string[] = [];
  let runSeq = 0;
  const recorder = makeRecorder({
    send: async () => `run-live-${(runSeq += 1)}`,
    streamPoll: async () =>
      await new Promise<{ cursor: number; events: AgentStreamEvent[] }>(() => {}),
    runCancel: async (runId) => {
      cancelledRuns.push(runId);
      return true;
    },
  });
  const view = render(
    React.createElement(FloatingAgentDialog, {
      ...baseProps(),
      agentBridgeOverride: recorder.bridge,
      onOpenFullAgent: () => {},
    }),
  );
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill") !== null));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null));

    fireEvent.click(view.getByTestId("floating-agent-new-btn"));
    await waitFor(() => assert.deepEqual(cancelledRuns, ["run-live-1"]));
    assert.ok(view.queryByTestId("floating-agent-empty-state") !== null);

    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-stop-btn") !== null));

    (view.getByTestId("floating-agent-input") as HTMLTextAreaElement).focus();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => assert.deepEqual(cancelledRuns, ["run-live-1", "run-live-2"]));
  } finally {
    view.unmount();
    cleanup();
  }
});
