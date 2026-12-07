import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { FloatingAgentDialog, type FloatingAgentBridgeSlice } from "./FloatingAgentDialog";
import type { AgentChannelView, AgentDisabledItems } from "@/shell/api/agentBridgeTypes";
import { notifyChannelsChanged, subscribeChannelsChanged } from "@/shell/api/agentChannelsEvents";
import { persistProviderEnabled } from "@/lib/channelPreferences";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "@/lib/desktopShellBridge";

const channel: AgentChannelView = {
  id: "custom-openai", display_name: "Custom", protocol: "openai_chat_completions",
  base_url: "https://example.invalid/v1", model: "demo-chat-model",
  models: [{ id: "demo-chat-model", input_types: ["text"], reasoning_levels: [] }],
  key_ready: true, is_default: true,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

const emptyDisabled: AgentDisabledItems = {
  disabled_providers: [], disabled_models: [], disabled_skills: [],
};

const props = {
  moduleTitle: "InSAR Companion", contextBadge: "04 · MintPy", contextPayload: "Active Step: 04",
  quickPrompts: ["Check"], open: true, hideTrigger: true,
};

test("probe revokes ready synchronously so a quick prompt cannot send during refresh", async () => {
  const refresh = deferred<AgentChannelView[]>();
  let channelsCalls = 0;
  let sendCalls = 0;
  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: async () => {
      channelsCalls += 1;
      return channelsCalls === 1 ? [channel] : await refresh.promise;
    },
    disabledItemsGet: async () => emptyDisabled,
    sessionsCreate: async () => ({ session_id: "s" }),
    send: async () => { sendCalls += 1; return "r"; },
    streamPoll: async () => ({ cursor: 0, events: [] }),
    runCancel: async () => ({ cancelled: true }),
  };
  const view = render(React.createElement(FloatingAgentDialog, { ...props, agentBridgeOverride: bridge }));
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill")));
    fireEvent.change(view.getByTestId("floating-agent-input"), { target: { value: "Question" } });
    const quickPrompt = view.getByTestId("floating-agent-quick-prompt-0") as HTMLButtonElement;
    await act(async () => {
      window.dispatchEvent(new window.CustomEvent("eostage:channel-preferences-changed"));
      // Same tick, before React commits the disabled prop: the readiness ref must still block send.
      quickPrompt.click();
    });
    assert.equal(sendCalls, 0);
    assert.equal(quickPrompt.disabled, true);
    assert.equal((view.getByTestId("floating-agent-send-btn") as HTMLButtonElement).disabled, true);
    assert.equal((view.getByTestId("floating-agent-input") as HTMLTextAreaElement).disabled, true);
    await act(async () => { refresh.resolve([]); });
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-no-model-banner")));
  } finally {
    view.unmount();
    cleanup();
  }
});

test("channels and disabled probes run in parallel, stale responses lose, and settings notify after backend sync", async () => {
  window.localStorage.clear();
  const channelProbes: Array<ReturnType<typeof deferred<AgentChannelView[]>>> = [];
  const disabledProbes: Array<ReturnType<typeof deferred<AgentDisabledItems>>> = [];
  const bridge: FloatingAgentBridgeSlice = {
    channelsGet: () => {
      const probe = deferred<AgentChannelView[]>();
      channelProbes.push(probe);
      return probe.promise;
    },
    disabledItemsGet: () => {
      const probe = deferred<AgentDisabledItems>();
      disabledProbes.push(probe);
      return probe.promise;
    },
    sessionsCreate: async () => ({ session_id: "s" }),
    send: async () => "r",
    streamPoll: async () => ({ cursor: 0, events: [] }),
    runCancel: async () => ({ cancelled: true }),
  };
  const backendSet = deferred<AgentDisabledItems>();
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: { disabledItemsSet: () => backendSet.promise },
  } as unknown as DesktopShellBridge);
  const view = render(React.createElement(FloatingAgentDialog, { ...props, agentBridgeOverride: bridge }));
  try {
    await waitFor(() => {
      assert.equal(channelProbes.length, 1);
      assert.equal(disabledProbes.length, 1, "disabled probe starts before channels resolves");
    });
    await act(async () => { disabledProbes[0].resolve(emptyDisabled); });
    assert.equal(view.queryByTestId("floating-agent-model-pill"), null);
    await act(async () => { channelProbes[0].resolve([channel]); });
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill")));

    const unsubscribe = subscribeChannelsChanged(() => {});
    await act(async () => { notifyChannelsChanged(); });
    await act(async () => {
      window.dispatchEvent(new window.CustomEvent("eostage-host:agent:channels-updated"));
    });
    assert.equal(channelProbes.length, 3);
    assert.equal(disabledProbes.length, 3);
    await act(async () => {
      channelProbes[2].resolve([channel]);
      disabledProbes[2].resolve(emptyDisabled);
    });
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill")));
    await act(async () => {
      channelProbes[1].resolve([channel]);
      disabledProbes[1].resolve({ ...emptyDisabled, disabled_providers: [channel.id] });
    });
    assert.ok(view.queryByTestId("floating-agent-model-pill"), "stale disabled response must be discarded");
    unsubscribe();

    const persistence = persistProviderEnabled(channel.id, false);
    await waitFor(() => assert.equal(channelProbes.length, 4));
    assert.equal(disabledProbes.length, 4, "optimistic preference event starts the return-chain probe");
    await act(async () => { backendSet.resolve({ ...emptyDisabled, disabled_providers: [channel.id] }); });
    await persistence;
    await waitFor(() => assert.equal(channelProbes.length, 5, "backend completion emits the final channel refresh"));
    await act(async () => {
      channelProbes[4].resolve([channel]);
      disabledProbes[4].resolve({ ...emptyDisabled, disabled_providers: [channel.id] });
    });
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-no-model-banner")));
  } finally {
    clearTestDesktopShellBridge();
    window.localStorage.clear();
    view.unmount();
    cleanup();
  }
});
