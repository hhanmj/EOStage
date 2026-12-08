import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { FloatingAgentDialog, type FloatingAgentBridgeSlice } from "./FloatingAgentDialog";
import type { AgentChannelView, AgentStreamEvent } from "@/shell/api/agentBridgeTypes";
import { notifyChannelsChanged } from "@/shell/api/agentChannelsEvents";
import { CHANNEL_PREFERENCES_CHANGED_EVENT } from "@/lib/channelPreferences";

const readyChannel: AgentChannelView = {
  id: "custom-openai", display_name: "Custom", protocol: "openai_chat_completions",
  base_url: "https://example.invalid/v1", model: "demo-chat-model",
  models: [{ id: "demo-chat-model", input_types: ["text"], reasoning_levels: [] }],
  key_ready: true, is_default: true,
};

function makeBridge(overrides: Partial<FloatingAgentBridgeSlice> = {}): FloatingAgentBridgeSlice {
  return {
    channelsGet: async () => [readyChannel],
    sessionsCreate: async () => ({ session_id: "s" }),
    send: async () => "r",
    streamPoll: async () => ({ cursor: 0, events: [] }),
    runCancel: async () => ({ cancelled: true }),
    ...overrides,
  };
}

const baseProps = {
  moduleTitle: "InSAR Companion", contextBadge: "04 · MintPy", contextPayload: "Active Step: 04",
  quickPrompts: ["Check"], open: true, hideTrigger: true,
};

test("assistant and streaming Markdown reuse the renderer without a card and confine wide blocks", async () => {
  let resolvePoll!: (value: { cursor: number; events: AgentStreamEvent[] }) => void;
  let pollStarted = false;
  const bridge = makeBridge({
    send: async () => "run-markdown",
    streamPoll: async () => {
      pollStarted = true;
      return await new Promise((resolve) => { resolvePoll = resolve; });
    },
  });
  const view = render(React.createElement(FloatingAgentDialog, { ...baseProps, agentBridgeOverride: bridge }));
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill")));
    fireEvent.change(view.getByTestId("floating-agent-input"), { target: { value: "Show diagnostics" } });
    fireEvent.click(view.getByTestId("floating-agent-send-btn"));
    await waitFor(() => assert.equal(pollStarted, true));
    await act(async () => {
      window.dispatchEvent(new window.CustomEvent("eostage-host:agent:live-delta", {
        detail: { session_id: "s", run_id: "run-markdown", kind: "text", delta: "**Streaming**" },
      }));
    });
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-streaming-msg")));
    const streaming = view.getByTestId("floating-agent-streaming-msg");
    const streamingMarkdown = streaming.querySelector('[data-testid="agent-markdown-renderer"]');
    assert.ok(streamingMarkdown);
    assert.ok(streamingMarkdown.className.includes("text-[13px]"));
    assert.ok(!streaming.className.includes("border"));
    await act(async () => {
      resolvePoll({ cursor: 2, events: [{ seq: 1, kind: "conclusion", payload: {
        run_id: "run-markdown",
        text: "| Name | Value |\n| --- | --- |\n| baseline | 14 |\n\n```ts\nconst baseline = 14;\n```",
        claims: [],
      } } as AgentStreamEvent] });
    });
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant")));
    const assistant = view.getByTestId("floating-agent-msg-assistant");
    assert.ok(assistant.querySelector('[data-testid="agent-markdown-renderer"]'));
    assert.ok(!assistant.className.includes("border"));
    assert.ok(assistant.querySelector('[data-testid="md-table-scroll-box"]')?.className.includes("overflow-x-auto"));
    assert.ok(assistant.querySelector("pre")?.className.includes("overflow-x-auto"));
    assert.ok(assistant.className.includes("min-w-0"));
  } finally {
    view.unmount();
    cleanup();
  }
});

test("backend disabled items are read in parallel and all channel events refresh readiness", async () => {
  let disabledProviders: string[] = [];
  let disabledModels: string[] = [];
  let channelsCalls = 0;
  let disabledCalls = 0;
  const bridge = makeBridge({
    channelsGet: async () => { channelsCalls += 1; return [readyChannel]; },
    disabledItemsGet: async () => {
      disabledCalls += 1;
      return { disabled_providers: disabledProviders, disabled_models: disabledModels, disabled_skills: [] };
    },
  });
  const view = render(React.createElement(FloatingAgentDialog, { ...baseProps, agentBridgeOverride: bridge }));
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill")));
    assert.equal(channelsCalls, 1);
    assert.equal(disabledCalls, 1);
    disabledProviders = ["custom-openai"];
    await act(async () => { window.dispatchEvent(new window.CustomEvent(CHANNEL_PREFERENCES_CHANGED_EVENT)); });
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-no-model-banner")));
    assert.equal((view.getByTestId("floating-agent-send-btn") as HTMLButtonElement).disabled, true);
    assert.equal((view.getByTestId("floating-agent-input") as HTMLTextAreaElement).disabled, true);
    disabledProviders = [];
    await act(async () => { notifyChannelsChanged(); });
    await waitFor(() => assert.equal(channelsCalls, 3));
    await act(async () => { window.dispatchEvent(new window.CustomEvent("eostage-host:agent:channels-updated")); });
    await waitFor(() => assert.equal(channelsCalls, 4));
    await act(async () => { window.dispatchEvent(new window.CustomEvent("agent:channels-updated")); });
    await waitFor(() => assert.equal(channelsCalls, 5));
    disabledModels = ["custom-openai::demo-chat-model"];
    await act(async () => { window.dispatchEvent(new window.CustomEvent(CHANNEL_PREFERENCES_CHANGED_EVENT)); });
    await waitFor(() => assert.equal(channelsCalls, 6));
    assert.ok(view.queryByTestId("floating-agent-no-model-banner"));
    assert.equal((view.getByTestId("floating-agent-send-btn") as HTMLButtonElement).disabled, true);
  } finally {
    view.unmount();
    cleanup();
  }
});

test("compact header only truncates the model pill and expanded header wraps it below the title", async () => {
  const view = render(React.createElement(FloatingAgentDialog, {
    ...baseProps, moduleTitle: "InSAR Processing Companion", agentBridgeOverride: makeBridge(),
  }));
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill")));
    const title = view.getByText("InSAR Processing Companion");
    assert.ok(title.className.includes("shrink-0"));
    assert.ok(!title.className.includes("truncate"));
    assert.ok(view.getByTestId("floating-agent-model-pill").className.includes("min-w-[72px]"));
    fireEvent.click(view.getByTestId("floating-agent-expand-btn"));
    assert.ok(view.getByTestId("floating-agent-dialog").className.includes("w-[520px]"));
    assert.ok(view.getByTestId("floating-agent-model-pill").className.includes("w-[calc(100%-1.5rem)]"));
    assert.ok(view.getByTestId("floating-agent-title").className.includes("whitespace-normal"));
  } finally {
    view.unmount();
    cleanup();
  }
});

test("ResizeObserver hides jump button after expansion removes overflow", async () => {
  let resizeCallback: ResizeObserverCallback | null = null;
  const observers: MockResizeObserver[] = [];
  const originalResizeObserver = globalThis.ResizeObserver;
  class MockResizeObserver {
    disconnectCalls = 0;
    constructor(cb: ResizeObserverCallback) { resizeCallback = cb; observers.push(this); }
    observe() {}
    unobserve() {}
    disconnect() { this.disconnectCalls += 1; }
  }
  globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;
  const bridge = makeBridge({
    streamPoll: async () => ({ cursor: 1, events: [{ seq: 1, kind: "conclusion", payload: {
      run_id: "r", text: "A long assistant response\n\n".repeat(100), claims: [],
    } } as AgentStreamEvent] }),
  });
  const view = render(React.createElement(FloatingAgentDialog, { ...baseProps, agentBridgeOverride: bridge }));
  try {
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-model-pill")));
    fireEvent.click(view.getByTestId("floating-agent-quick-prompt-0"));
    await waitFor(() => assert.ok(view.queryByTestId("floating-agent-msg-assistant")));
    const canvas = view.getByTestId("floating-agent-canvas") as HTMLDivElement;
    Object.defineProperty(canvas, "scrollHeight", { configurable: true, value: 1000 });
    Object.defineProperty(canvas, "clientHeight", { configurable: true, value: 400 });
    Object.defineProperty(canvas, "scrollTop", { configurable: true, value: 0 });
    fireEvent.scroll(canvas);
    assert.ok(view.queryByTestId("floating-agent-scroll-bottom-btn"));
    fireEvent.click(view.getByTestId("floating-agent-expand-btn"));
    Object.defineProperty(canvas, "scrollHeight", { configurable: true, value: 400 });
    await act(async () => { resizeCallback?.([], {} as ResizeObserver); });
    assert.equal(view.queryByTestId("floating-agent-scroll-bottom-btn"), null);
    view.unmount();
    assert.ok(observers.length > 0);
    assert.ok(observers.every((observer) => observer.disconnectCalls >= 1), "every observer disconnects on rerender or unmount");
  } finally {
    view.unmount();
    cleanup();
    globalThis.ResizeObserver = originalResizeObserver;
  }
});
