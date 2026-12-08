import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { FloatingAgentDialog, type FloatingAgentBridgeSlice } from "./FloatingAgentDialog";
import type { AgentChannelView, AgentStreamEvent } from "@/shell/api/agentBridgeTypes";
import { CHANNEL_PREFERENCES_CHANGED_EVENT } from "@/lib/channelPreferences";

const snapshot = {
  schema_version: 3,
  captured_at: "2026-03-01T00:00:00Z",
  workflow: { stage: "pairing" },
  readiness: { ready: true },
  staged: { scenes: 8, pairs: 14 },
  recent_errors: [] as string[],
};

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
            sessionKey: "__global__",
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
  const errored = { ...snapshot, readiness: { ready: false }, recent_errors: ["Baseline network is disconnected"] };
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
    assert.ok(capsule.textContent?.includes("Baseline network is disconnected"));
    assert.ok(
      view.getByTestId("floating-agent-quick-prompt-0").textContent?.includes("诊断最近一次报错"),
      "quick prompts react to the latest error",
    );

    fireEvent.click(view.getByTestId("floating-agent-expand-btn"));
    assert.ok(view.getByTestId("floating-agent-dialog").className.includes("w-[520px]"));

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