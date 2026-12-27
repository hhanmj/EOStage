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
      name: "Official Long Free Model",
      input_types: ["text"],
      reasoning_levels: [{ level: "low", value: "low" }, { level: "high", value: "high" }],
      is_free: true,
    },
    {
      id: "short-free-model",
      name: "Short Free",
      input_types: ["text"],
      reasoning_levels: [],
      is_free: true,
    },
  ],
  key_ready: true,
  is_default: true,
};
const customChannel: AgentChannelView = {
  id: "custom-provider",
  protocol: "chat_completions",
  base_url: "https://provider.example.invalid/v1",
  model: "custom-model",
  models: [
    {
      id: "custom-model",
      name: "Custom Reasoning Model",
      input_types: ["text"],
      reasoning_levels: [{ level: "low", value: "low" }, { level: "high", value: "high" }],
    },
  ],
  key_ready: true,
  is_default: false,
};
const thirdChannel: AgentChannelView = {
  ...customChannel,
  id: "custom-provider-two",
  model: "third-model",
  models: [{ id: "third-model", name: "Third Model", input_types: ["text"], reasoning_levels: [] }],
};

test.afterEach(() => {
  cleanup();
  __setEOStageAccountTestAdapter(null);
  window.localStorage.clear();
});

test("trigger is click-only; wide-mode channel header hover reveals top-aligned channel card with bridge and click-to-pin, while channel/model rows remain click-only", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="no-hover-open"
      ready={true}
      onChange={(sel) => selections.push(sel)}
    />,
  );

  const trigger = view.getByTestId("agent-model-picker-trigger");
  fireEvent.mouseEnter(trigger);
  act(() => trigger.focus());
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "hover/focus must never auto-open the picker");

  fireEvent.click(trigger);
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  const popover = view.getByTestId("agent-model-picker-popover");
  assert.equal(popover.className.includes("items-end"), false, "popover must never use items-end");
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null, "channel pane must stay collapsed on open");

  const headerBtn = view.getByTestId("model-picker-active-channel-header");
  const chevronBefore = headerBtn.querySelector("svg.lucide-chevron-left");
  assert.ok(chevronBefore);
  assert.equal(chevronBefore.getAttribute("class")?.includes("rotate-180"), false, "chevron must point left");

  // Hovering the active channel header in wide mode reveals the top-aligned Channel Card without stealing focus
  const searchInput = view.getByTestId("model-picker-search-input");
  act(() => searchInput.focus());
  fireEvent.mouseEnter(headerBtn);
  await waitFor(() => view.getByTestId("model-picker-channels-pane"));
  assert.equal(document.activeElement, searchInput, "hover-opening channel pane must not steal keyboard focus");

  const wrapper = view.getByTestId("model-picker-channels-wrapper");
  assert.ok(wrapper.className.includes("absolute"));
  assert.ok(wrapper.className.includes("right-full"));
  assert.ok(wrapper.className.includes("top-0"));
  assert.ok(wrapper.className.includes("pr-2"));
  assert.equal(popover.className.includes("items-end"), false, "popover must never use items-end when expanded");
  const chevronOpen = headerBtn.querySelector("svg.lucide-chevron-left");
  assert.ok(chevronOpen);
  assert.equal(chevronOpen.getAttribute("class")?.includes("rotate-180"), false, "chevron must never flip to rotate-180");

  // Moving from header across the 8px bridge into the wrapper keeps the channel pane open
  fireEvent.mouseLeave(headerBtn);
  fireEvent.mouseEnter(wrapper);
  await new Promise((resolve) => setTimeout(resolve, 240));
  assert.ok(view.getByTestId("model-picker-channels-pane"), "entering wrapper/bridge must cancel hover-close timer");

  // Hovering a channel row must NEVER switch the active channel
  const customChannelRow = view.getByTestId("model-picker-channel-custom-provider");
  fireEvent.mouseEnter(customChannelRow);
  fireEvent.mouseLeave(customChannelRow);
  assert.equal(view.queryByTestId("model-picker-model-custom-model"), null, "hovering another channel must not switch models list");
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));

  // Leaving the wrapper closes the hover-opened channel pane after ~180ms
  fireEvent.mouseLeave(wrapper);
  await waitFor(() => assert.equal(view.queryByTestId("model-picker-channels-pane"), null));

  // Clicking a hover-opened header pins it open instead of collapsing
  fireEvent.mouseEnter(headerBtn);
  await waitFor(() => view.getByTestId("model-picker-channels-pane"));
  fireEvent.click(headerBtn);
  fireEvent.mouseLeave(headerBtn);
  await new Promise((resolve) => setTimeout(resolve, 240));
  assert.ok(view.getByTestId("model-picker-channels-pane"), "clicking a hover-opened header must pin it open");

  // Clicking a channel row switches models
  fireEvent.click(view.getByTestId("model-picker-channel-custom-provider"));
  assert.ok(view.getByTestId("model-picker-model-custom-model"), "clicking a channel row must switch models");
  fireEvent.click(view.getByTestId("model-picker-channel-eostage-official"));
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));

  // Hovering a model row never selects it
  fireEvent.mouseEnter(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  fireEvent.mouseLeave(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.deepEqual(selections, []);
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, longFreeModelId);
  assert.ok(view.getByTestId("agent-model-picker-popover"));
});

test("default open shows only the right-hand Models Card; clicking channel header expands the left Channel Card with content-fitting max-h-[216px] lists", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="click-expanded-channel-card"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("agent-model-picker-popover"));

  assert.ok(view.getByTestId("model-picker-card"));
  assert.ok(view.getByTestId("model-picker-models-pane"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null, "channel switcher must be collapsed by default");

  const headerBtn = view.getByTestId("model-picker-active-channel-header");
  assert.equal(headerBtn.getAttribute("aria-expanded"), "false");

  const modelsList = view.getByTestId("model-picker-models-list");
  assert.ok(modelsList.className.includes("max-h-[216px]"));
  assert.ok(modelsList.className.includes("overflow-y-auto"));
  assert.ok(modelsList.className.includes("overflow-x-hidden"));
  assert.ok(modelsList.className.includes("eo-visible-scrollbar"));
  assert.equal(modelsList.className.includes("h-[240px]"), false);
  assert.equal(modelsList.className.includes("h-[276px]"), false);

  // Only active channel's models are shown initially
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.ok(view.getByTestId("model-picker-model-short-free-model"));
  assert.equal(view.queryByTestId("model-picker-model-custom-model"), null);

  // Clicking channel header opens the left Channel Switcher card
  fireEvent.click(headerBtn);
  assert.equal(headerBtn.getAttribute("aria-expanded"), "true");
  const channelsPane = await waitFor(() => view.getByTestId("model-picker-channels-pane"));
  assert.ok(channelsPane.className.includes("w-[224px]"));
  const channelsList = view.getByTestId("model-picker-channels-list");
  assert.ok(channelsList.className.includes("max-h-[216px]"));
  assert.ok(channelsList.className.includes("overflow-y-auto"));
  assert.ok(channelsList.className.includes("overflow-x-hidden"));
  assert.ok(channelsList.className.includes("eo-visible-scrollbar"));
  assert.equal(channelsList.className.includes("h-[240px]"), false);
  assert.equal(channelsList.className.includes("h-[276px]"), false);
  assert.ok(view.getByTestId("model-picker-channel-eostage-official"));
  assert.ok(view.getByTestId("model-picker-channel-custom-provider"));
  assert.ok(view.getByTestId("model-picker-manage-btn"));
});

test("clicking a channel switches models list, resets search, and search filters active channel models by ID or name", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel, thirdChannel]}
      sessionId="per-channel-search"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const search = await waitFor(() => view.getByTestId("model-picker-search-input") as HTMLInputElement);

  // Search inside official channel by model ID
  fireEvent.change(search, { target: { value: "short-free" } });
  assert.ok(view.getByTestId("model-picker-model-short-free-model"));
  assert.equal(view.queryByTestId(`model-picker-model-${longFreeModelId}`), null);

  // Search by model display name
  fireEvent.change(search, { target: { value: "Official Long" } });
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.equal(view.queryByTestId("model-picker-model-short-free-model"), null);

  // Clear button restores all models in active channel
  fireEvent.click(view.getByRole("button", { name: "清空搜索" }));
  assert.equal(search.value, "");
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.ok(view.getByTestId("model-picker-model-short-free-model"));

  // Expand channels pane, type a query, then click another channel -> query resets & new channel models appear
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  fireEvent.change(search, { target: { value: "short" } });
  fireEvent.click(view.getByTestId("model-picker-channel-custom-provider"));
  assert.equal(search.value, "");
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
  assert.equal(view.queryByTestId("model-picker-model-short-free-model"), null);
  // In wide mode, both cards remain open so the user can immediately click a model
  assert.ok(view.getByTestId("model-picker-channels-pane"));
  assert.ok(view.getByTestId("model-picker-models-pane"));
});

test("duplicate model IDs across two providers switch cleanly via channel card and persist distinct channel_id", async () => {
  const sharedModelId = "gpt-5.4";
  const providerA: AgentChannelView = {
    id: "provider-a",
    protocol: "responses",
    base_url: "https://a.example.invalid/v1",
    model: sharedModelId,
    models: [{ id: sharedModelId, input_types: ["text"], reasoning_levels: [] }],
    key_ready: true,
    is_default: true,
  };
  const providerB: AgentChannelView = {
    id: "provider-b",
    protocol: "responses",
    base_url: "https://b.example.invalid/v1",
    model: sharedModelId,
    models: [{ id: sharedModelId, input_types: ["text"], reasoning_levels: [] }],
    key_ready: true,
    is_default: false,
  };

  const selections: Array<AgentModelSelection | null> = [];
  const view = render(
    <AgentModelPicker
      channels={[providerA, providerB]}
      sessionId="duplicate-model-ids"
      ready={true}
      onChange={(sel) => selections.push(sel)}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));

  const rowA = view.getByTestId(`model-picker-model-${sharedModelId}`);
  assert.equal(rowA.getAttribute("data-channel-id"), "provider-a");
  assert.equal(rowA.getAttribute("aria-checked"), "true");

  // Switch to provider-b via channel switcher
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  fireEvent.click(view.getByTestId("model-picker-channel-provider-b"));
  const rowB = view.getByTestId(`model-picker-model-${sharedModelId}`);
  assert.equal(rowB.getAttribute("data-channel-id"), "provider-b");
  assert.equal(rowB.getAttribute("aria-checked"), "false");

  // Select the duplicate model under provider-b
  fireEvent.click(rowB);
  assert.deepEqual(selections, [{ channel_id: "provider-b", model_id: sharedModelId }]);
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);

  // Reopen and verify provider-b is now active and checked
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const reopenedRow = await waitFor(() => view.getByTestId(`model-picker-model-${sharedModelId}`));
  assert.equal(reopenedRow.getAttribute("data-channel-id"), "provider-b");
  assert.equal(reopenedRow.getAttribute("aria-checked"), "true");
});

test("official channel header omits redundant 官方 badge and retains compact sync button; custom channel shows API badge without sync", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="official-badge-dedup"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const officialHeader = await waitFor(() => view.getByTestId("model-picker-active-channel-header"));

  assert.ok(officialHeader.textContent?.includes("EOStage 官方"));
  const officialBadgeSpans = Array.from(officialHeader.querySelectorAll("span")).filter(
    (span) => span.textContent?.trim() === "官方",
  );
  assert.equal(officialBadgeSpans.length, 0, "EOStage 官方 must not repeat a redundant [官方] badge");
  assert.ok(view.getByTestId("model-picker-sync-official-btn"));

  // Open channel switcher: official row also omits redundant [官方] badge
  fireEvent.click(officialHeader);
  const officialChannelRow = view.getByTestId("model-picker-channel-eostage-official");
  const officialRowBadges = Array.from(officialChannelRow.querySelectorAll("span")).filter(
    (span) => span.textContent?.trim() === "官方",
  );
  assert.equal(officialRowBadges.length, 0, "EOStage 官方 row must not repeat [官方]");

  // Switch to custom channel
  fireEvent.click(view.getByTestId("model-picker-channel-custom-provider"));
  const customHeader = view.getByTestId("model-picker-active-channel-header");
  assert.ok(customHeader.textContent?.includes("custom-provider"));
  assert.ok(customHeader.textContent?.includes("API"));
  assert.equal(view.queryByTestId("model-picker-sync-official-btn"), null);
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

test("keyboard navigation works in both model and channel lists, and two-step Escape closes channel pane first then popover", async () => {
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

  const trigger = view.getByTestId("agent-model-picker-trigger");
  fireEvent.click(trigger);
  await waitFor(() => view.getByTestId("model-picker-models-pane"));

  act(() => trigger.focus());
  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId(`model-picker-model-${longFreeModelId}`));

  fireEvent.keyDown(document, { key: "End" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-short-free-model"));

  // Open channel pane and navigate channel rows
  const headerBtn = view.getByTestId("model-picker-active-channel-header");
  fireEvent.click(headerBtn);
  const firstChannel = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
  act(() => firstChannel.focus());
  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-channel-custom-provider"));

  // First Escape closes ONLY the channel pane and returns focus to channel header
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.ok(view.getByTestId("agent-model-picker-popover"));
  assert.equal(document.activeElement, headerBtn);

  // Second Escape closes the popover and restores focus to trigger
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  assert.equal(document.activeElement, trigger);
  assert.deepEqual(selections, []);

  // Reopen, switch to custom-provider, and select with Enter
  fireEvent.click(trigger);
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  fireEvent.click(view.getByTestId("model-picker-channel-custom-provider"));
  act(() => trigger.focus());
  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-custom-model"));
  await user.keyboard("{Enter}");
  await waitFor(() =>
    assert.deepEqual(selections, [{ channel_id: "custom-provider", model_id: "custom-model" }]),
  );
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  assert.equal(document.activeElement, trigger);
});

test("eostage:agent-open-model-picker opens the models card and focuses trigger for immediate ArrowDown navigation", async () => {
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

  act(() => externalBtn.focus());
  assert.equal(document.activeElement, externalBtn);
  act(() => {
    window.dispatchEvent(new window.CustomEvent("eostage:agent-open-model-picker"));
  });
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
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

    currentTriggerTop = 500;
    const modelsList = view.getByTestId("model-picker-models-list");
    fireEvent.scroll(modelsList);
    assert.equal(
      view.getByTestId("agent-model-picker-popover").style.bottom,
      `${800 - 580 + 8}px`,
      "internal scroll inside menuRef must not reposition the popover",
    );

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

test("typing in search input then ArrowDown -> Enter selects first filtered model while Home/End stay in search input", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const user = setupUser();
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel, thirdChannel]}
      sessionId="search-arrow-select"
      ready={true}
      onChange={(sel) => selections.push(sel)}
    />,
  );

  const trigger = view.getByTestId("agent-model-picker-trigger");
  fireEvent.click(trigger);
  const search = await waitFor(() => view.getByTestId("model-picker-search-input") as HTMLInputElement);

  act(() => search.focus());
  assert.equal(document.activeElement, search);
  fireEvent.change(search, { target: { value: "free" } });

  // Home and End must remain owned by the search input cursor
  fireEvent.keyDown(document, { key: "Home" });
  assert.equal(document.activeElement, search, "Home must stay inside search input");
  fireEvent.keyDown(document, { key: "End" });
  assert.equal(document.activeElement, search, "End must stay inside search input");

  // ArrowUp from search input jumps to the last filtered model
  fireEvent.keyDown(document, { key: "ArrowUp" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-short-free-model"));

  // Focus back to search input, then ArrowDown -> Enter selects the first filtered model
  act(() => search.focus());
  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId(`model-picker-model-${longFreeModelId}`));
  await user.keyboard("{Enter}");
  await waitFor(() =>
    assert.deepEqual(selections, [{ channel_id: "eostage-official", model_id: longFreeModelId }]),
  );
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  assert.equal(document.activeElement, trigger);
});

test("clicking the trigger focuses it automatically for immediate ArrowDown navigation without manual focus", async () => {
  const view = render(
    <div>
      <button type="button" data-testid="other-control">
        Other
      </button>
      <AgentModelPicker
        channels={[officialChannel, customChannel]}
        sessionId="click-immediate-arrowdown"
        ready={true}
      />
    </div>,
  );

  const other = view.getByTestId("other-control");
  const trigger = view.getByTestId("agent-model-picker-trigger");
  act(() => other.focus());
  assert.equal(document.activeElement, other);

  // Mouse click (without manual trigger.focus(), matching macOS WKWebView behavior)
  fireEvent.click(trigger);
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  assert.equal(document.activeElement, trigger, "opening by click must focus trigger for keyboard navigation");

  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId(`model-picker-model-${longFreeModelId}`));
});

test("legacy eostage-plan channel is treated as official and never renders a redundant API badge", async () => {
  const legacyOfficialChannel: AgentChannelView = {
    ...officialChannel,
    id: "eostage-plan",
  };
  const view = render(
    <AgentModelPicker
      channels={[legacyOfficialChannel]}
      sessionId="legacy-official-badge"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const header = await waitFor(() => view.getByTestId("model-picker-active-channel-header"));
  assert.ok(view.getByTestId("model-picker-sync-official-btn"));
  const apiBadges = Array.from(header.querySelectorAll("span")).filter(
    (span) => span.textContent?.trim() === "API",
  );
  assert.equal(apiBadges.length, 0, "legacy eostage-plan must never render an [API] badge");
});

test("popover resets layout on close, uses unclamped desiredHeight on reopen/resize, preserves side during active search, and updates when groups grow", async () => {
  const prevInnerHeight = window.innerHeight;
  const proto = HTMLElement.prototype as unknown as {
    getBoundingClientRect: () => DOMRect;
  };
  const originalGetBoundingClientRect = proto.getBoundingClientRect;
  const originalScrollHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");

  let viewportHeight = 800;
  let triggerTop = 310; // spaceAbove = 310 - 52 - 8 = 250; spaceBelow = 800 - 336 - 12 - 8 = 444
  let cardHeight = 356;
  let listHeight = 216;
  let listScrollHeight = 460;

  const makeRect = (top: number, height: number, left = 700, width = 60): DOMRect =>
    ({
      top,
      bottom: top + height,
      left,
      right: left + width,
      width,
      height,
      x: left,
      y: top,
      toJSON() {},
    }) as DOMRect;

  Object.defineProperty(window, "innerHeight", {
    get: () => viewportHeight,
    configurable: true,
  });
  Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
    get() {
      if ((this as HTMLElement).dataset?.testid === "model-picker-models-list") {
        return listScrollHeight;
      }
      return 0;
    },
    configurable: true,
  });
  proto.getBoundingClientRect = function (this: HTMLElement) {
    if (this.dataset.testid === "agent-model-picker-trigger") {
      return makeRect(triggerTop, 26);
    }
    if (this.dataset.testid === "model-picker-card") {
      return makeRect(0, cardHeight, 448, 312);
    }
    if (this.dataset.testid === "model-picker-models-list") {
      return makeRect(40, listHeight, 448, 312);
    }
    if (this.dataset.testid === "agent-model-picker-popover") {
      return makeRect(0, cardHeight, 448, 312);
    }
    return makeRect(0, 0, 0, 0);
  };

  try {
    const view = render(
      <AgentModelPicker
        channels={[officialChannel, customChannel, thirdChannel]}
        sessionId="dynamic-popover-layout"
        ready={true}
      />,
    );
    const trigger = view.getByTestId("agent-model-picker-trigger");

    // 1. Opens "down" when spaceAbove (250) < desiredHeight (356) < spaceBelow (444)
    fireEvent.click(trigger);
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-popover").getAttribute("data-placement"), "down"),
    );
    assert.equal(parseInt(view.getByTestId("model-picker-card").style.maxHeight, 10), 444);

    // 2. Typing a search narrows the list height to 220 (< spaceAbove 250), but resizing must preserve "down"
    const search = view.getByTestId("model-picker-search-input");
    fireEvent.change(search, { target: { value: "short" } });
    cardHeight = 220;
    listHeight = 80;
    listScrollHeight = 80;
    fireEvent(window, new Event("resize"));
    assert.equal(
      view.getByTestId("agent-model-picker-popover").getAttribute("data-placement"),
      "down",
      "active search must preserve current popover side when active side still fits",
    );

    // 3. If active side can no longer fit during search and opposite side has strictly more space, flip to "up"
    triggerTop = 640; // spaceAbove = 580, spaceBelow = 800 - 666 - 20 = 114 < 220
    fireEvent(window, new Event("resize"));
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-popover").getAttribute("data-placement"), "up"),
    );

    // 4. Simulate cramped short-viewport clamp, close, enlarge viewport, and reopen without stale self-clamping
    fireEvent.change(search, { target: { value: "" } });
    viewportHeight = 400;
    triggerTop = 300; // spaceAbove = 240, spaceBelow = 400 - 326 - 20 = 54 -> clamped up at 240px
    cardHeight = 240;
    listHeight = 100;
    listScrollHeight = 460;
    fireEvent(window, new Event("resize"));
    await waitFor(() =>
      assert.equal(parseInt(view.getByTestId("model-picker-card").style.maxHeight, 10), 240),
    );

    // Close resets popoverLayout; enlarging viewport and reopening must pick "down" (440px) using unclamped desiredHeight (356px)
    fireEvent.click(trigger);
    assert.equal(view.queryByTestId("agent-model-picker-popover"), null);

    viewportHeight = 806;
    triggerTop = 320; // spaceAbove = 260, spaceBelow = 806 - 346 - 20 = 440
    // Keep cardHeight = 240, listHeight = 100, listScrollHeight = 460 so desiredHeight = (240 - 100) + 216 = 356
    fireEvent.click(trigger);
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-popover").getAttribute("data-placement"), "down"),
    );
    assert.equal(parseInt(view.getByTestId("model-picker-card").style.maxHeight, 10), 440);

    // 5. Async catalog growth (groups update while open): starts small fitting "up", then grows to need "down"
    fireEvent.click(trigger);
    triggerTop = 340; // spaceAbove = 280, spaceBelow = 806 - 366 - 20 = 420
    cardHeight = 250;
    listHeight = 110;
    listScrollHeight = 110;
    view.rerender(
      <AgentModelPicker
        channels={[officialChannel]}
        sessionId="dynamic-popover-layout"
        ready={true}
      />,
    );
    fireEvent.click(trigger);
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-popover").getAttribute("data-placement"), "up"),
    );

    // Official sync populates more models -> listScrollHeight grows to 460 -> desiredHeight = 140 + 216 = 356 > 280 -> recalculates to "down"
    listScrollHeight = 460;
    view.rerender(
      <AgentModelPicker
        channels={[officialChannel, customChannel, thirdChannel]}
        sessionId="dynamic-popover-layout"
        ready={true}
      />,
    );
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-popover").getAttribute("data-placement"), "down"),
    );
    assert.equal(parseInt(view.getByTestId("model-picker-card").style.maxHeight, 10), 420);
  } finally {
    proto.getBoundingClientRect = originalGetBoundingClientRect;
    if (originalScrollHeightDesc) {
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", originalScrollHeightDesc);
    } else {
      delete (HTMLElement.prototype as unknown as { scrollHeight?: number }).scrollHeight;
    }
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});

test("narrow in-place mode hands focus to active channel on open and back to channel header on select without dropping to body", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const user = setupUser();
  const prevInnerWidth = window.innerWidth;
  const prevInnerHeight = window.innerHeight;
  const proto = HTMLElement.prototype as unknown as {
    getBoundingClientRect: () => DOMRect;
  };
  const originalGetBoundingClientRect = proto.getBoundingClientRect;

  Object.defineProperty(window, "innerWidth", { value: 1024, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });
  proto.getBoundingClientRect = function (this: HTMLElement) {
    if (this.tagName === "SECTION" && this.classList.contains("chat")) {
      return {
        top: 0,
        bottom: 800,
        left: 640,
        right: 1024,
        width: 384,
        height: 800,
        x: 640,
        y: 0,
        toJSON() {},
      } as DOMRect;
    }
    if (this.dataset.testid === "agent-model-picker-trigger") {
      return {
        top: 600,
        bottom: 626,
        left: 940,
        right: 1000,
        width: 60,
        height: 26,
        x: 940,
        y: 600,
        toJSON() {},
      } as DOMRect;
    }
    return {
      top: 0,
      bottom: 0,
      left: 0,
      right: 0,
      width: 0,
      height: 0,
      x: 0,
      y: 0,
      toJSON() {},
    } as DOMRect;
  };

  try {
    const view = render(
      <section className="chat">
        <AgentModelPicker
          channels={[officialChannel, customChannel, thirdChannel]}
          sessionId="narrow-focus-handoff"
          ready={true}
          onChange={(sel) => selections.push(sel)}
        />
      </section>,
    );

    const trigger = view.getByTestId("agent-model-picker-trigger");
    fireEvent.click(trigger);
    await waitFor(() => view.getByTestId("model-picker-models-pane"));

    // Narrow mode guard: hovering header must NOT open in-place takeover
    const headerBefore = view.getByTestId("model-picker-active-channel-header");
    fireEvent.mouseEnter(headerBefore);
    assert.equal(
      view.queryByTestId("model-picker-channels-pane"),
      null,
      "hovering channel header in narrow mode must not open in-place channel view",
    );

    // Models -> Channels (narrow in-place): focus must move into active channel row, never document.body
    act(() => headerBefore.focus());
    fireEvent.click(headerBefore);
    const officialRow = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
    assert.equal(
      view.getByTestId("agent-model-picker-popover").getAttribute("data-channels-mode"),
      "in-place",
    );
    assert.equal(
      document.activeElement,
      officialRow,
      "opening narrow in-place channels must focus the active channel row",
    );

    // ArrowDown immediately works without manual focus restoration
    fireEvent.keyDown(document, { key: "ArrowDown" });
    const customRow = view.getByTestId("model-picker-channel-custom-provider");
    assert.equal(document.activeElement, customRow);

    // Channels -> Models: selecting a channel returns focus to channelSwitcherRef (never document.body)
    fireEvent.click(customRow);
    const headerAfter = await waitFor(() => view.getByTestId("model-picker-active-channel-header"));
    assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
    assert.equal(
      document.activeElement,
      headerAfter,
      "selecting a channel in narrow in-place mode must restore focus to the channel header",
    );

    // ArrowDown immediately navigates the newly selected channel's models list and Enter picks it
    fireEvent.keyDown(document, { key: "ArrowDown" });
    assert.equal(document.activeElement, view.getByTestId("model-picker-model-custom-model"));
    await user.keyboard("{Enter}");
    await waitFor(() =>
      assert.deepEqual(selections, [{ channel_id: "custom-provider", model_id: "custom-model" }]),
    );
    assert.equal(document.activeElement, trigger);
  } finally {
    proto.getBoundingClientRect = originalGetBoundingClientRect;
    Object.defineProperty(window, "innerWidth", { value: prevInnerWidth, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});

test("wide side-by-side mode focuses active channel on expand, hands focus to models side on select, and supports ArrowRight/ArrowLeft", async () => {
  const selections: Array<AgentModelSelection | null> = [];
  const user = setupUser();
  const prevInnerWidth = window.innerWidth;
  const prevInnerHeight = window.innerHeight;
  const proto = HTMLElement.prototype as unknown as {
    getBoundingClientRect: () => DOMRect;
  };
  const originalGetBoundingClientRect = proto.getBoundingClientRect;

  Object.defineProperty(window, "innerWidth", { value: 1920, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });
  proto.getBoundingClientRect = function (this: HTMLElement) {
    if (this.tagName === "SECTION" && this.classList.contains("chat")) {
      return {
        top: 0,
        bottom: 800,
        left: 240,
        right: 1920,
        width: 1680,
        height: 800,
        x: 240,
        y: 0,
        toJSON() {},
      } as DOMRect;
    }
    if (this.dataset.testid === "agent-model-picker-trigger") {
      return {
        top: 600,
        bottom: 626,
        left: 1328,
        right: 1388,
        width: 60,
        height: 26,
        x: 1328,
        y: 600,
        toJSON() {},
      } as DOMRect;
    }
    return {
      top: 0,
      bottom: 0,
      left: 0,
      right: 0,
      width: 0,
      height: 0,
      x: 0,
      y: 0,
      toJSON() {},
    } as DOMRect;
  };

  try {
    const view = render(
      <section className="chat">
        <AgentModelPicker
          channels={[officialChannel, customChannel, thirdChannel]}
          sessionId="wide-focus-handoff"
          ready={true}
          onChange={(sel) => selections.push(sel)}
        />
      </section>,
    );

    const trigger = view.getByTestId("agent-model-picker-trigger");
    fireEvent.click(trigger);
    await waitFor(() => view.getByTestId("model-picker-models-pane"));

    // Expanding channels in wide side-by-side mode focuses the active channel row automatically
    const headerBtn = view.getByTestId("model-picker-active-channel-header");
    fireEvent.click(headerBtn);
    const officialRow = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
    assert.equal(
      view.getByTestId("agent-model-picker-popover").getAttribute("data-channels-mode"),
      "side-by-side",
    );
    assert.equal(
      document.activeElement,
      officialRow,
      "expanding channels in wide mode must focus the active channel row",
    );

    // ArrowRight jumps from channels-list to active model in models-list; ArrowLeft jumps back to active channel
    fireEvent.keyDown(document, { key: "ArrowRight" });
    assert.equal(
      document.activeElement,
      view.getByTestId(`model-picker-model-${longFreeModelId}`),
      "ArrowRight from channels-list must focus the active/first model item",
    );
    fireEvent.keyDown(document, { key: "ArrowLeft" });
    assert.equal(
      document.activeElement,
      officialRow,
      "ArrowLeft from models-list must focus the active channel item",
    );

    // ArrowLeft/ArrowRight inside search input must stay in search input (not jump to channels-list)
    const searchInput = view.getByTestId("model-picker-search-input");
    act(() => searchInput.focus());
    fireEvent.keyDown(document, { key: "ArrowLeft" });
    assert.equal(document.activeElement, searchInput, "ArrowLeft inside search input must not jump panes");
    fireEvent.keyDown(document, { key: "ArrowRight" });
    assert.equal(document.activeElement, searchInput, "ArrowRight inside search input must not jump panes");

    // Navigate channels with ArrowDown and select custom-provider -> focus hands off to channel header so ArrowDown enters models-list
    act(() => officialRow.focus());
    fireEvent.keyDown(document, { key: "ArrowDown" });
    const customRow = view.getByTestId("model-picker-channel-custom-provider");
    assert.equal(document.activeElement, customRow);
    fireEvent.click(customRow);
    assert.equal(
      document.activeElement,
      headerBtn,
      "selecting a channel in wide mode must hand focus to the channel header",
    );

    fireEvent.keyDown(document, { key: "ArrowDown" });
    assert.equal(document.activeElement, view.getByTestId("model-picker-model-custom-model"));
    await user.keyboard("{Enter}");
    await waitFor(() =>
      assert.deepEqual(selections, [{ channel_id: "custom-provider", model_id: "custom-model" }]),
    );
    assert.equal(document.activeElement, trigger);
  } finally {
    proto.getBoundingClientRect = originalGetBoundingClientRect;
    Object.defineProperty(window, "innerWidth", { value: prevInnerWidth, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});

test("channelsMaxHeight recomputes on search shrinkage without exceeding available viewport space below modelsTop", async () => {
  const prevInnerWidth = window.innerWidth;
  const prevInnerHeight = window.innerHeight;
  const proto = HTMLElement.prototype as { getBoundingClientRect: () => DOMRect };
  const originalGetBoundingClientRect = proto.getBoundingClientRect;
  let cardHeight = 360;
  let cardTop = 372;
  try {
    Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });
    proto.getBoundingClientRect = function (this: HTMLElement) {
      const testId = this.getAttribute?.("data-testid");
      if (testId === "agent-model-picker-trigger") {
        return {
          left: 880,
          right: 1080,
          top: 740,
          bottom: 766,
          width: 200,
          height: 26,
          x: 880,
          y: 740,
          toJSON: () => ({}),
        } as DOMRect;
      }
      if (testId === "model-picker-card") {
        return {
          left: 768,
          right: 1080,
          top: cardTop,
          bottom: cardTop + cardHeight,
          width: 312,
          height: cardHeight,
          x: 768,
          y: cardTop,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return originalGetBoundingClientRect.call(this);
    };

    const view = render(
      <AgentModelPicker
        channels={[officialChannel, customChannel, thirdChannel]}
        sessionId="channels-max-height-shrink"
        ready={true}
      />,
    );

    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    const headerBtn = await waitFor(() => view.getByTestId("model-picker-active-channel-header"));
    fireEvent.click(headerBtn);
    const channelsPane = await waitFor(() => view.getByTestId("model-picker-channels-pane"));
    assert.equal(channelsPane.style.maxHeight, "416px");

    // Simulate search narrowing models list so the bottom-anchored card shrinks and modelsTop drops near the bottom
    cardHeight = 100;
    cardTop = 660; // availableBelowModelsTop = 800 - 660 - 12 = 128 (< 160px!)
    fireEvent.change(view.getByTestId("model-picker-search-input"), { target: { value: "short" } });
    await waitFor(() => {
      assert.equal(
        view.getByTestId("model-picker-channels-pane").style.maxHeight,
        "128px",
        "channelsMaxHeight must shrink synchronously on search and never force 160px past viewport bottom",
      );
    });
  } finally {
    proto.getBoundingClientRect = originalGetBoundingClientRect;
    Object.defineProperty(window, "innerWidth", { value: prevInnerWidth, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});

test("wide-to-narrow resize collapses hover-opened channels without hijacking narrow card, and rescues focus on hover-close & same-tick click", async () => {
  const prevInnerWidth = window.innerWidth;
  const prevInnerHeight = window.innerHeight;
  const proto = HTMLElement.prototype as { getBoundingClientRect: () => DOMRect };
  const originalGetBoundingClientRect = proto.getBoundingClientRect;
  let chatRight = 1280;
  let triggerRight = 1120;
  try {
    Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });
    proto.getBoundingClientRect = function (this: HTMLElement) {
      if (this.matches?.(".agent-empty")) {
        return {
          left: 240,
          right: chatRight,
          top: 0,
          bottom: 800,
          width: chatRight - 240,
          height: 800,
          x: 240,
          y: 0,
          toJSON: () => ({}),
        } as DOMRect;
      }
      if (this.getAttribute?.("data-testid") === "agent-model-picker-trigger") {
        return {
          left: triggerRight - 180,
          right: triggerRight,
          top: 720,
          bottom: 746,
          width: 180,
          height: 26,
          x: triggerRight - 180,
          y: 720,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return originalGetBoundingClientRect.call(this);
    };

    const view = render(
      <div className="agent-empty">
        <AgentModelPicker
          channels={[officialChannel, customChannel]}
          sessionId="hover-resize-and-focus-safety"
          ready={true}
        />
      </div>,
    );

    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    const headerBtn = await waitFor(() => view.getByTestId("model-picker-active-channel-header"));

    // 1. Same-tick mouseEnter + click must pin open rather than toggling closed
    act(() => {
      fireEvent.mouseEnter(headerBtn);
      fireEvent.click(headerBtn);
    });
    await waitFor(() => view.getByTestId("model-picker-channels-pane"));
    fireEvent.mouseLeave(headerBtn);
    await new Promise((resolve) => setTimeout(resolve, 260));
    assert.ok(view.getByTestId("model-picker-channels-pane"), "same-tick enter+click must pin channels open");

    // Click again to close, then hover-open and move focus inside channel wrapper
    fireEvent.click(headerBtn);
    await waitFor(() => assert.equal(view.queryByTestId("model-picker-channels-pane"), null));

    fireEvent.mouseEnter(headerBtn);
    const channelRow = await waitFor(() => view.getByTestId("model-picker-channel-eostage-official"));
    act(() => channelRow.focus());
    assert.equal(document.activeElement, channelRow);
    fireEvent.mouseLeave(headerBtn);
    await waitFor(() => assert.equal(view.queryByTestId("model-picker-channels-pane"), null));
    assert.equal(
      document.activeElement,
      headerBtn,
      "hover-close timeout must rescue focus to channelSwitcherRef instead of dropping to document.body",
    );

    // 2. Hover-open in wide mode, then shrink .agent-empty container (e.g. split map opened) -> must collapse hover preview cleanly
    fireEvent.mouseEnter(headerBtn);
    await waitFor(() => view.getByTestId("model-picker-channels-pane"));
    chatRight = 720; // width = 480 < 544 -> .agent-empty enforces narrow fallback (never overlaps 240px sidebar)
    triggerRight = 700;
    fireEvent(window, new Event("resize"));
    await waitFor(() => {
      assert.equal(
        view.queryByTestId("model-picker-channels-pane"),
        null,
        "wide-to-narrow resize must collapse hover-opened channels instead of hijacking into narrow in-place view",
      );
    });
    assert.ok(view.getByTestId("model-picker-models-pane"));

    // Clicking header in narrow .agent-empty container opens in-place cleanly (proving .agent-empty is respected as chat pane)
    fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
    await waitFor(() =>
      assert.equal(
        view.getByTestId("agent-model-picker-popover").getAttribute("data-channels-mode"),
        "in-place",
      ),
    );
  } finally {
    proto.getBoundingClientRect = originalGetBoundingClientRect;
    Object.defineProperty(window, "innerWidth", { value: prevInnerWidth, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});
