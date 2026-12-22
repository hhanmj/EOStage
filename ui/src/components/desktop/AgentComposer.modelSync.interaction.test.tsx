import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { act, waitFor, within } from "@testing-library/react";
import type { AgentChannelView } from "@/lib/generated/v3-contracts";
import { AgentComposer } from "./AgentComposer";
import { syncAgentModelSelection } from "./agentModelSelection";
import {
  GLOBAL_MODEL_SESSION_KEY,
  SESSION_MODEL_SELECTIONS_STORAGE_KEY,
  loadSessionModelSelections,
} from "@/shell/api/agentModelSelectionMemory";

const channels: AgentChannelView[] = [{
  id: "custom-openai",
  protocol: "chat_completions",
  base_url: "https://example.invalid/v1",
  model: "model-a",
  models: [
    { id: "model-a", input_types: ["text"], reasoning_levels: [], context_window: 128000 },
    { id: "model-b", input_types: ["text"], reasoning_levels: [], context_window: 256000 },
  ],
  key_ready: true,
  is_default: true,
}];

function composer(sessionId: string | null) {
  return (
    <AgentComposer
      value=""
      onInputChange={() => {}}
      onSubmit={() => {}}
      channelReadiness={{ ready: true, disabled: false, reason_zh: "" }}
      channels={channels}
      sessionId={sessionId}
      permissionView={null}
      permissionStatus="ready"
      onPermissionSelect={() => {}}
      onPermissionSetGlobal={() => {}}
    />
  );
}

async function openContextHud(view: ReturnType<typeof render>) {
  const scoped = within(view.container);
  fireEvent.click(scoped.getByTestId("pulse-pill-context"));
  await waitFor(() => scoped.getByTestId("pulse-context-model-badge"));
}

test.afterEach(() => {
  cleanup();
  syncAgentModelSelection(null, null);
  window.localStorage.clear();
});

test("external session model sync updates the composer picker and context HUD together", async () => {
  syncAgentModelSelection("model-sync-session", {
    channel_id: "custom-openai",
    model_id: "model-a",
  });
  const view = render(composer("model-sync-session"));
  const draftView = render(composer(null));
  await openContextHud(view);
  await openContextHud(draftView);
  const session = within(view.container);
  assert.equal(session.getByTestId("pulse-context-model-badge").textContent, "model-a");
  assert.ok(session.getByTestId("pulse-context-summary-ratio").textContent?.endsWith("/ 128.0k"));

  await act(async () => {
    syncAgentModelSelection("model-sync-session", {
      channel_id: "custom-openai",
      model_id: "model-b",
    });
  });

  const draft = within(draftView.container);
  await waitFor(() => {
    assert.equal(session.getByTestId("agent-model-picker-label").textContent, "model-b");
    assert.equal(session.getByTestId("pulse-context-model-badge").textContent, "model-b");
    assert.ok(session.getByTestId("pulse-context-summary-ratio").textContent?.endsWith("/ 256.0k"));
    assert.equal(draft.getByTestId("agent-model-picker-label").textContent, "model-b");
    assert.equal(draft.getByTestId("pulse-context-model-badge").textContent, "model-b");
  });
});

test("cross-tab global storage sync updates a draft composer without affecting saved sessions", async () => {
  syncAgentModelSelection(null, { channel_id: "custom-openai", model_id: "model-a" });
  syncAgentModelSelection("model-sync-saved", {
    channel_id: "custom-openai",
    model_id: "model-a",
  });
  const draftView = render(composer(null));
  const savedView = render(composer("model-sync-saved"));
  await openContextHud(draftView);
  await openContextHud(savedView);

  await act(async () => {
    const nextMap = {
      ...loadSessionModelSelections(),
      [GLOBAL_MODEL_SESSION_KEY]: { channel_id: "custom-openai", model_id: "model-b" },
    };
    window.localStorage.setItem(
      SESSION_MODEL_SELECTIONS_STORAGE_KEY,
      JSON.stringify(nextMap),
    );
    window.dispatchEvent(new window.StorageEvent("storage", {
      key: SESSION_MODEL_SELECTIONS_STORAGE_KEY,
      newValue: window.localStorage.getItem(SESSION_MODEL_SELECTIONS_STORAGE_KEY),
    }));
  });

  const draft = within(draftView.container);
  const saved = within(savedView.container);
  await waitFor(() => {
    assert.equal(draft.getByTestId("agent-model-picker-label").textContent, "model-b");
    assert.equal(draft.getByTestId("pulse-context-model-badge").textContent, "model-b");
    assert.equal(saved.getByTestId("agent-model-picker-label").textContent, "model-a");
    assert.equal(saved.getByTestId("pulse-context-model-badge").textContent, "model-a");
  });
});
