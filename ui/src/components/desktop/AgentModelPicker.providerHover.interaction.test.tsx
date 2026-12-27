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

test("hovering trigger button never opens the popover even after 600ms", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="no-hover-open"
      ready={true}
    />,
  );

  const trigger = view.getByTestId("agent-model-picker-trigger");
  fireEvent.mouseEnter(trigger);
  act(() => trigger.focus());
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "hover/focus must never auto-open the picker");
});

test("clicking trigger opens a single card in models view with no dual side-by-side channel pane", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="single-card-default"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const popover = await waitFor(() => view.getByTestId("agent-model-picker-popover"));
  assert.equal(popover.getAttribute("data-picker-view"), "models");
  assert.ok(view.getByTestId("model-picker-card"));
  assert.ok(view.getByTestId("model-picker-models-pane"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null, "channels pane must not auto-open side by side");
  assert.ok(view.getByTestId("model-picker-models-list").className.includes("h-[240px]"));
  assert.equal(view.getByTestId("model-picker-models-list").className.includes("max-h-["), false);
});

test("clicking header channel button switches in-place to channels view; hovering channels never switches; clicking channel returns to models view", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="in-place-channel-switch"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.equal(view.queryByTestId("model-picker-model-custom-model"), null);

  // Explicit click on header channel switcher switches in-place to channels view
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  assert.ok(view.getByTestId("model-picker-channels-pane"));
  assert.equal(view.queryByTestId("model-picker-models-pane"), null);
  assert.ok(view.getByTestId("model-picker-channels-list").className.includes("h-[276px]"));
  assert.equal(view.getByTestId("model-picker-channels-list").className.includes("max-h-["), false);

  // Hovering a channel never switches channels or leaves channels view
  const customButton = view.getByTestId("model-picker-channel-custom-provider");
  fireEvent.mouseEnter(customButton);
  assert.ok(view.getByTestId("model-picker-channels-pane"));
  assert.equal(view.queryByTestId("model-picker-models-pane"), null);
  assert.equal(customButton.getAttribute("aria-current"), null);
  assert.deepEqual(selections, []);

  // Clicking a channel updates the viewed channel and switches back to models view
  fireEvent.click(customButton);
  assert.ok(view.getByTestId("model-picker-models-pane"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
  assert.equal(view.queryByTestId(`model-picker-model-${longFreeModelId}`), null);
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, longFreeModelId);
  assert.deepEqual(selections, []);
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

test("keyboard navigation supports roving channel focus, Enter selection, Escape back to models, and model selection", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const user = setupUser();
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel, thirdChannel]}
      sessionId="keyboard-navigation"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));

  // Open channels view
  await user.click(view.getByTestId("model-picker-active-channel-header"));
  const officialButton = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
  const customButton = view.getByTestId("model-picker-channel-custom-provider");
  const thirdButton = view.getByTestId("model-picker-channel-custom-provider-two");

  assert.equal(officialButton.tabIndex, 0);
  assert.equal(customButton.tabIndex, -1);
  assert.equal(thirdButton.tabIndex, -1);
  act(() => officialButton.focus());

  // Arrow navigation moves focus without switching channels
  fireEvent.keyDown(officialButton, { key: "ArrowDown" });
  assert.equal(document.activeElement, customButton);
  assert.ok(view.getByTestId("model-picker-channels-pane"));

  fireEvent.keyDown(customButton, { key: "End" });
  assert.equal(document.activeElement, thirdButton);

  fireEvent.keyDown(thirdButton, { key: "ArrowUp" });
  assert.equal(document.activeElement, customButton);

  // Escape in channels view returns to models view without closing popover
  fireEvent.keyDown(document, { key: "Escape" });
  assert.ok(view.getByTestId("model-picker-models-pane"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));

  // Re-open channels view, select custom channel with Enter
  await user.click(view.getByTestId("model-picker-active-channel-header"));
  const customButton2 = await waitFor(() => view.getByTestId("model-picker-channel-custom-provider"));
  act(() => customButton2.focus());
  await user.keyboard("{Enter}");
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
  assert.ok(view.getByTestId("agent-model-picker-popover"));
  assert.deepEqual(selections, []);

  // ArrowDown + Enter in models view selects the model and closes popover
  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-custom-model"));
  await user.keyboard("{Enter}");
  await waitFor(() => assert.deepEqual(selections, [{
    channel_id: "custom-provider",
    model_id: "custom-model",
  }]));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
});

test("closed-popover Ctrl+T ignores a dismissed viewed channel and cycles the selected model", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="dismissed-channel-shortcut"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  fireEvent.click(await waitFor(() => view.getByTestId("model-picker-channel-custom-provider")));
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

test("clicking the already-viewed channel returns to models view preserving search and official sync status", async () => {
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
  const search = view.getByTestId("model-picker-search-input");
  fireEvent.change(search, { target: { value: "free" } });

  await user.click(view.getByTestId("model-picker-active-channel-header"));
  const officialButton = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
  await user.click(officialButton);

  assert.equal((view.getByTestId("model-picker-search-input") as HTMLInputElement).value, "free");
  assert.ok(view.getByTestId("model-picker-sync-status"));
});

test("eostage:agent-open-model-picker resets open channels view to models and focuses trigger for immediate ArrowDown navigation", async () => {
  const view = render(
    <div>
      <button type="button" data-testid="external-switch-model-btn">
        Switch model
      </button>
      <AgentModelPicker
        channels={[officialChannel, customChannel]}
        sessionId="open-event-focus-handoff"
        ready={true}
      />
    </div>,
  );

  const trigger = view.getByTestId("agent-model-picker-trigger");
  const externalBtn = view.getByTestId("external-switch-model-btn");

  // 1) When closed and focus sits on an external button (e.g. composer-switch-model-btn),
  //    dispatching the open event opens in models view, moves focus to triggerRef,
  //    and ArrowDown immediately focuses the first model item.
  act(() => externalBtn.focus());
  assert.equal(document.activeElement, externalBtn);
  act(() => {
    window.dispatchEvent(new window.CustomEvent("eostage:agent-open-model-picker"));
  });
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  assert.equal(document.activeElement, trigger);
  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId(`model-picker-model-${longFreeModelId}`));

  // 2) Switch into channels view, blur focus back to external button, then dispatch again:
  //    must reset in-place to models view and focus triggerRef so ArrowDown works immediately.
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  await waitFor(() => view.getByTestId("model-picker-channels-pane"));
  act(() => externalBtn.focus());
  assert.equal(document.activeElement, externalBtn);

  act(() => {
    window.dispatchEvent(new window.CustomEvent("eostage:agent-open-model-picker"));
  });
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.equal(document.activeElement, trigger);

  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId(`model-picker-model-${longFreeModelId}`));
});

test("ancestor scroll recalculates portaled popover position while internal list scroll is ignored", async () => {
  const prevInnerHeight = window.innerHeight;
  const proto = HTMLElement.prototype as unknown as {
    getBoundingClientRect: () => DOMRect;
  };
  const originalGetBoundingClientRect = proto.getBoundingClientRect;
  let currentTriggerTop = 580;

  Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });
  proto.getBoundingClientRect = function (this: HTMLElement) {
    if (this.dataset.testid === "agent-model-picker-trigger") {
      return {
        top: currentTriggerTop,
        bottom: currentTriggerTop + 26,
        left: 700,
        right: 760,
        width: 60,
        height: 26,
        x: 700,
        y: currentTriggerTop,
        toJSON() {},
      } as DOMRect;
    }
    return {
      top: 0,
      left: 0,
      right: 0,
      bottom: 0,
      width: 0,
      height: 0,
      x: 0,
      y: 0,
      toJSON() {},
    } as DOMRect;
  };

  try {
    const view = render(
      <div data-testid="ancestor-scroll-host" className="overflow-auto">
        <AgentModelPicker
          channels={[officialChannel, customChannel]}
          sessionId="ancestor-scroll-reposition"
          ready={true}
        />
      </div>,
    );

    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    const popover = await waitFor(() => view.getByTestId("agent-model-picker-popover"));
    assert.equal(popover.style.bottom, `${800 - 580 + 8}px`);

    // Simulate trigger moving while an internal list inside menuRef scrolls:
    // internal scroll must be ignored and must not trigger repositioning.
    currentTriggerTop = 500;
    const modelsList = view.getByTestId("model-picker-models-list");
    fireEvent.scroll(modelsList);
    assert.equal(
      view.getByTestId("agent-model-picker-popover").style.bottom,
      `${800 - 580 + 8}px`,
      "internal scroll inside menuRef must not reposition the popover",
    );

    // Ancestor scroll container scrolling must recalculate fixed coordinates.
    const ancestorHost = view.getByTestId("ancestor-scroll-host");
    fireEvent.scroll(ancestorHost);
    await waitFor(() =>
      assert.equal(
        view.getByTestId("agent-model-picker-popover").style.bottom,
        `${800 - 500 + 8}px`,
        "ancestor scroll must recalculate popover fixed coordinates",
      ),
    );
  } finally {
    proto.getBoundingClientRect = originalGetBoundingClientRect;
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});
