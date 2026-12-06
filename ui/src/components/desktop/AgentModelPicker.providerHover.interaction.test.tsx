import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, setupUser } from "../../test-utils/render-harness";
import { act, waitFor } from "@testing-library/react";
import type { AgentChannelView, AgentModelSelection } from "@/lib/generated/v3-contracts";
import { __setEOStageAccountTestAdapter } from "@/shell/api/eostageAccount";
import { AgentModelPicker } from "./AgentModelPicker";

const longFreeModelId = "official-model-with-a-very-long-name-that-must-truncate-before-the-free-badge";
const officialChannel: AgentChannelView = {
  id: "eostage-official",
  protocol: "chat_completions",
  base_url: "https://api.eostage.org/eostage/v1",
  model: longFreeModelId,
  models: [
    {
      id: longFreeModelId,
      input_types: ["text"],
      reasoning_levels: [{ level: "low", value: "low" }, { level: "high", value: "high" }],
      is_free: true,
    },
    { id: "short-free-model", input_types: ["text"], reasoning_levels: [], is_free: true },
  ],
  key_ready: true,
  is_default: true,
};
const customChannel: AgentChannelView = {
  id: "custom-provider",
  protocol: "chat_completions",
  base_url: "https://provider.example.invalid/v1",
  model: "custom-model",
  models: [{
    id: "custom-model",
    input_types: ["text"],
    reasoning_levels: [{ level: "low", value: "low" }, { level: "high", value: "high" }],
  }],
  key_ready: true,
  is_default: false,
};
const thirdChannel: AgentChannelView = {
  ...customChannel,
  id: "custom-provider-two",
  model: "third-model",
  models: [{ id: "third-model", input_types: ["text"], reasoning_levels: [] }],
};

test.afterEach(() => {
  cleanup();
  __setEOStageAccountTestAdapter(null);
  window.localStorage.clear();
});

test("compact picker keeps the Free badge inline inside the truncated name group, separate from the selected checkmark", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel]}
      sessionId="inline-free-badge"
      ready={true}
      compact={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));

  for (const modelId of [longFreeModelId, "short-free-model"]) {
    const row = view.getByTestId(`model-picker-model-${modelId}`);
    const badge = view.getByTestId(`model-picker-free-badge-${modelId}`);
    const nameGroup = badge.parentElement;
    assert.ok(nameGroup);
    assert.ok(nameGroup.className.includes("flex"));
    assert.ok(nameGroup.className.includes("items-center"));
    assert.ok(nameGroup.className.includes("gap-1.5"));
    assert.ok(nameGroup.className.includes("min-w-0"));
    assert.equal(nameGroup.parentElement, row);
    assert.equal(nameGroup.children.length, 2);
    assert.equal(nameGroup.children[0].textContent, modelId);
    assert.ok(nameGroup.children[0].className.includes("truncate"));
    assert.equal(nameGroup.children[1], badge);
    assert.ok(badge.className.includes("shrink-0"));
  }

  const selectedRow = view.getByTestId(`model-picker-model-${longFreeModelId}`);
  const selectedCheck = selectedRow.querySelector("svg.lucide-check");
  assert.ok(selectedCheck);
  assert.equal(selectedRow.children.length, 2);
  assert.equal(selectedRow.children[0].tagName, "SPAN");
  assert.equal(selectedRow.children[1], selectedCheck);
  assert.equal(selectedRow.getAttribute("aria-checked"), "true");
  assert.equal(view.getByTestId("model-picker-model-short-free-model").getAttribute("aria-checked"), "false");
});

test("provider hover immediately previews models without closing or changing the selected model", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="provider-hover-preview"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const officialButton = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
  const customButton = view.getByTestId("model-picker-channel-custom-provider");

  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.equal(view.queryByTestId("model-picker-model-custom-model"), null);
  assert.equal(view.getByTestId(`model-picker-model-${longFreeModelId}`).getAttribute("aria-checked"), "true");

  fireEvent.mouseEnter(customButton);
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
  assert.equal(view.queryByTestId(`model-picker-model-${longFreeModelId}`), null);
  assert.ok(view.getByTestId("agent-model-picker-popover"));
  assert.ok(view.getByTestId("model-picker-channels-pane"));
  assert.equal(customButton.getAttribute("aria-current"), "true");
  assert.equal(officialButton.getAttribute("aria-current"), null);
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, longFreeModelId);
  assert.deepEqual(selections, []);

  const search = view.getByTestId("model-picker-search-input");
  fireEvent.change(search, { target: { value: "custom" } });
  fireEvent.mouseEnter(customButton);
  assert.equal(view.getByTestId("model-picker-search-input"), search);
  assert.equal((search as HTMLInputElement).value, "custom");
});

test("provider click, focus, arrow keys, and Enter preserve preview and explicit model selection", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const user = setupUser();
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="provider-keyboard-preview"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const officialButton = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
  const customButton = view.getByTestId("model-picker-channel-custom-provider");

  await user.click(customButton);
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
  await user.click(officialButton);
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));

  act(() => customButton.focus());
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
  assert.equal(document.activeElement, customButton);
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, longFreeModelId);
  assert.deepEqual(selections, []);

  await user.keyboard("{Enter}");
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
  assert.ok(view.getByTestId("agent-model-picker-popover"));
  assert.deepEqual(selections, []);

  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-custom-model"));
  await user.keyboard("{Enter}");
  await waitFor(() => assert.deepEqual(selections, [{
    channel_id: "custom-provider",
    model_id: "custom-model",
  }]));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
});

test("closed-popover Ctrl+T ignores a dismissed provider hover preview", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="dismissed-hover-shortcut"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const customButton = await waitFor(() => view.getByTestId("model-picker-channel-custom-provider"));
  fireEvent.mouseEnter(customButton);
  assert.ok(view.getByTestId("model-picker-model-custom-model"));

  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  fireEvent.keyDown(document, { key: "t", ctrlKey: true });

  await waitFor(() => assert.deepEqual(selections, [{
    channel_id: "eostage-official",
    model_id: longFreeModelId,
    reasoning_level: "low",
  }]));
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, `${longFreeModelId} · low`);
});

test("provider roving focus supports arrows, Home, End, and Tab directly into the models pane", async () => {
  const user = setupUser();
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel, thirdChannel]}
      sessionId="provider-roving-focus"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const officialButton = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
  const customButton = view.getByTestId("model-picker-channel-custom-provider");
  const thirdButton = view.getByTestId("model-picker-channel-custom-provider-two");

  assert.equal(officialButton.tabIndex, 0);
  assert.equal(customButton.tabIndex, -1);
  assert.equal(thirdButton.tabIndex, -1);
  act(() => officialButton.focus());

  fireEvent.keyDown(officialButton, { key: "ArrowDown" });
  assert.equal(document.activeElement, customButton);
  assert.equal(customButton.tabIndex, 0);
  assert.ok(view.getByTestId("model-picker-model-custom-model"));

  fireEvent.keyDown(customButton, { key: "ArrowDown" });
  assert.equal(document.activeElement, thirdButton);
  assert.ok(view.getByTestId("model-picker-model-third-model"));

  fireEvent.keyDown(thirdButton, { key: "ArrowUp" });
  assert.equal(document.activeElement, customButton);
  assert.ok(view.getByTestId("model-picker-model-custom-model"));

  fireEvent.keyDown(customButton, { key: "Home" });
  assert.equal(document.activeElement, officialButton);
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));

  fireEvent.keyDown(officialButton, { key: "End" });
  assert.equal(document.activeElement, thirdButton);
  assert.ok(view.getByTestId("model-picker-model-third-model"));

  fireEvent.keyDown(thirdButton, { key: "Home" });
  await user.tab();
  assert.equal(document.activeElement, view.getByTestId("model-picker-active-channel-header"));
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.equal(view.queryByTestId("model-picker-model-custom-model"), null);
});

test("clicking or refocusing the viewed provider preserves search and official sync status", async () => {
  __setEOStageAccountTestAdapter({ syncModels: async () => [] });
  const user = setupUser();
  const view = render(
    <AgentModelPicker
      channels={[officialChannel]}
      sessionId="viewed-provider-no-op"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await user.click(view.getByTestId("model-picker-sync-official-btn"));
  await waitFor(() => assert.ok(view.getByTestId("model-picker-sync-status")));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const officialButton = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
  const search = view.getByTestId("model-picker-search-input");
  fireEvent.change(search, { target: { value: "free" } });

  await user.click(officialButton);
  assert.equal((view.getByTestId("model-picker-search-input") as HTMLInputElement).value, "free");
  assert.ok(view.getByTestId("model-picker-sync-status"));

  act(() => officialButton.focus());
  assert.equal((view.getByTestId("model-picker-search-input") as HTMLInputElement).value, "free");
  assert.ok(view.getByTestId("model-picker-sync-status"));
});
