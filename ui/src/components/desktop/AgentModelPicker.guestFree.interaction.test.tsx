import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import type { AgentChannelView, AgentModelSelection } from "@/lib/generated/v3-contracts";
import { __setEOStageAccountTestAdapter } from "@/shell/api/eostageAccount";
import { AgentModelPicker } from "./AgentModelPicker";

const officialLoggedOut: AgentChannelView = {
  id: "eostage-official",
  protocol: "chat_completions",
  base_url: "https://api.eostage.org/eostage/v1/proxy/v1",
  model: "paid-model",
  reasoning_mode: "default",
  models: [
    { id: "paid-model", input_types: ["text"], reasoning_levels: [], is_free: false },
    { id: "free-model", input_types: ["text"], reasoning_levels: [], is_free: true },
  ],
  key_ready: false,
  is_default: true,
};

test.afterEach(() => {
  cleanup();
  __setEOStageAccountTestAdapter(null);
  window.localStorage.clear();
});

test("logged-out persisted paid selection is stale and asks for a switch instead of coercing", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  window.localStorage.setItem(
    "eostage.agent.modelSelection",
    JSON.stringify({ channel_id: "eostage-official", model_id: "paid-model" }),
  );

  const view = render(
    <AgentModelPicker
      channels={[officialLoggedOut]}
      sessionId="guest-free-session"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  // The stale identity stays visible and nothing is silently coerced.
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "paid-model");
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  assert.ok(view.getByTestId("model-picker-model-stale-banner"));
  assert.equal(
    view.getByTestId("model-picker-model-free-model").getAttribute("aria-checked"),
    "false",
  );
  assert.deepEqual(selections, []);

  // Choosing a free model clears the recovery state.
  fireEvent.click(view.getByTestId("model-picker-model-free-model"));
  await waitFor(() => assert.deepEqual(selections, [{
    channel_id: "eostage-official",
    model_id: "free-model",
  }]));
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "free-model");
});

test("logged-out image attachment switches a text-only free badge to a vision free model", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  window.localStorage.setItem(
    "eostage.agent.modelSelection",
    JSON.stringify({ channel_id: "eostage-official", model_id: "free-text" }),
  );
  const view = render(
    <AgentModelPicker
      channels={[{
        ...officialLoggedOut,
        models: [
          { id: "paid-model", input_types: ["text", "image"], reasoning_levels: [], is_free: false },
          { id: "free-text", input_types: ["text"], reasoning_levels: [], is_free: true },
          { id: "free-vision", input_types: ["text", "image"], reasoning_levels: [], is_free: true },
        ],
      }]}
      sessionId="guest-image-session"
      ready={true}
      preferVision={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  await waitFor(() => assert.deepEqual(selections, [{
    channel_id: "eostage-official",
    model_id: "free-vision",
  }]));
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "free-vision");
});

test("logged-out picker hides paid models, defaults to free, and shows all models after login", async () => {
  let syncRequests = 0;
  const selections: Array<AgentModelSelection | null> = [];
  __setEOStageAccountTestAdapter({
    syncModels: async () => {
      syncRequests += 1;
      return [];
    },
  });

  const view = render(
    <AgentModelPicker
      channels={[officialLoggedOut]}
      sessionId="guest-free-session"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "free-model");
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  assert.ok(view.getByTestId("model-picker-free-badge-free-model"));
  assert.equal(view.queryByTestId("model-picker-model-paid-model"), null);
  assert.equal(view.queryByTestId("model-picker-login-badge-paid-model"), null);

  fireEvent.click(view.getByTestId("model-picker-model-free-model"));
  await waitFor(() => assert.deepEqual(selections, [{
    channel_id: "eostage-official",
    model_id: "free-model",
  }]));

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  fireEvent.click(await waitFor(() => view.getByTestId("model-picker-sync-official-btn")));
  await waitFor(() => assert.equal(syncRequests, 1));
  assert.ok(await waitFor(() => view.getByTestId("model-picker-sync-status")));
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));

  view.rerender(
    <AgentModelPicker
      channels={[{ ...officialLoggedOut, key_ready: true }]}
      sessionId="guest-free-session"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-model-paid-model"));
  assert.ok(view.getByTestId("model-picker-model-free-model"));
  fireEvent.click(view.getByTestId("model-picker-model-paid-model"));
  await waitFor(() => assert.deepEqual(selections, [
    { channel_id: "eostage-official", model_id: "free-model" },
    { channel_id: "eostage-official", model_id: "paid-model" },
  ]));
});
