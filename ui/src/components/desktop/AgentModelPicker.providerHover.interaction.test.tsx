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

test("hovering trigger button, group headers, or model rows never opens or switches anything (100% click-only)", async () => {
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

  fireEvent.mouseEnter(view.getByTestId("model-picker-group-custom-provider"));
  fireEvent.mouseLeave(view.getByTestId("model-picker-group-custom-provider"));
  fireEvent.mouseEnter(view.getByTestId("model-picker-model-custom-model"));
  fireEvent.mouseLeave(view.getByTestId("model-picker-model-custom-model"));

  assert.deepEqual(selections, []);
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, longFreeModelId);
  assert.ok(view.getByTestId("agent-model-picker-popover"));
});

test("clicking trigger opens a single grouped card with all enabled providers, content-fitting max-h-[280px], and no separate channel subpage", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="single-grouped-card"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("agent-model-picker-popover"));

  assert.ok(view.getByTestId("model-picker-card"));
  assert.ok(view.getByTestId("model-picker-models-pane"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null, "channels subpage/sidecar must not exist");
  assert.equal(view.queryByTestId("model-picker-active-channel-header"), null, "separate channel switcher header must not exist");

  const list = view.getByTestId("model-picker-models-list");
  assert.ok(list.className.includes("max-h-[280px]"));
  assert.ok(list.className.includes("overflow-y-auto"));
  assert.ok(list.className.includes("eo-visible-scrollbar"));
  assert.equal(list.className.includes("h-[240px]"), false);
  assert.equal(list.className.includes("h-[276px]"), false);

  assert.ok(view.getByTestId("model-picker-group-eostage-official"));
  assert.ok(view.getByTestId("model-picker-group-custom-provider"));
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
});

test("search filters across model IDs, model names, and provider display names across all enabled groups", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel, thirdChannel]}
      sessionId="cross-provider-search"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const search = await waitFor(() => view.getByTestId("model-picker-search-input") as HTMLInputElement);

  // Match by model ID across non-default provider
  fireEvent.change(search, { target: { value: "third-model" } });
  assert.ok(view.getByTestId("model-picker-group-custom-provider-two"));
  assert.ok(view.getByTestId("model-picker-model-third-model"));
  assert.equal(view.queryByTestId("model-picker-group-eostage-official"), null);
  assert.equal(view.queryByTestId("model-picker-group-custom-provider"), null);

  // Match by model display name
  fireEvent.change(search, { target: { value: "Reasoning Model" } });
  assert.ok(view.getByTestId("model-picker-group-custom-provider"));
  assert.ok(view.getByTestId("model-picker-model-custom-model"));
  assert.equal(view.queryByTestId("model-picker-group-eostage-official"), null);

  // Match by provider display name includes all models of that provider
  fireEvent.change(search, { target: { value: "EOStage" } });
  assert.ok(view.getByTestId("model-picker-group-eostage-official"));
  assert.ok(view.getByTestId(`model-picker-model-${longFreeModelId}`));
  assert.ok(view.getByTestId("model-picker-model-short-free-model"));
  assert.equal(view.queryByTestId("model-picker-group-custom-provider"), null);

  // Clear button restores all groups
  fireEvent.click(view.getByRole("button", { name: "清空搜索" }));
  assert.equal(search.value, "");
  assert.ok(view.getByTestId("model-picker-group-eostage-official"));
  assert.ok(view.getByTestId("model-picker-group-custom-provider"));
  assert.ok(view.getByTestId("model-picker-group-custom-provider-two"));
});

test("duplicate model IDs across two providers render and select cleanly without key collision", async () => {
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

  const rows = view.getAllByTestId(`model-picker-model-${sharedModelId}`);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].getAttribute("data-channel-id"), "provider-a");
  assert.equal(rows[1].getAttribute("data-channel-id"), "provider-b");
  assert.equal(rows[0].getAttribute("aria-checked"), "true");
  assert.equal(rows[1].getAttribute("aria-checked"), "false");

  // Select the duplicate model under provider-b
  fireEvent.click(rows[1]);
  assert.deepEqual(selections, [{ channel_id: "provider-b", model_id: sharedModelId }]);
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);

  // Reopen and verify provider-b's row is now checked while provider-a's is unchecked
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const reopenedRows = await waitFor(() => view.getAllByTestId(`model-picker-model-${sharedModelId}`));
  assert.equal(reopenedRows[0].getAttribute("aria-checked"), "false");
  assert.equal(reopenedRows[1].getAttribute("aria-checked"), "true");
});

test("official group header omits redundant 官方 badge when name already contains it and retains compact sync button", async () => {
  const view = render(
    <AgentModelPicker
      channels={[officialChannel, customChannel]}
      sessionId="official-badge-dedup"
      ready={true}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const officialGroup = await waitFor(() => view.getByTestId("model-picker-group-eostage-official"));
  const customGroup = view.getByTestId("model-picker-group-custom-provider");

  const officialHeader = officialGroup.firstElementChild as HTMLElement;
  assert.ok(officialHeader.textContent?.includes("EOStage 官方"));
  const officialBadgeSpans = Array.from(officialHeader.querySelectorAll("span")).filter(
    (span) => span.textContent?.trim() === "官方",
  );
  assert.equal(officialBadgeSpans.length, 0, "EOStage 官方 must not repeat a redundant [官方] badge");
  assert.ok(officialHeader.querySelector('[data-testid="model-picker-sync-official-btn"]'));

  const customHeader = customGroup.firstElementChild as HTMLElement;
  assert.ok(customHeader.textContent?.includes("custom-provider"));
  assert.ok(customHeader.textContent?.includes("API"));
  assert.equal(customHeader.querySelector('[data-testid="model-picker-sync-official-btn"]'), null);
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

test("keyboard navigation moves across grouped models, Enter selects, and Escape closes and returns focus to trigger", async () => {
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
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-third-model"));

  fireEvent.keyDown(document, { key: "ArrowUp" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-custom-model"));

  // Escape closes popover immediately and restores focus to trigger
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  assert.equal(document.activeElement, trigger);
  assert.deepEqual(selections, []);

  // Reopen, navigate to custom-model, and select with Enter
  fireEvent.click(trigger);
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  act(() => trigger.focus());
  fireEvent.keyDown(document, { key: "End" });
  fireEvent.keyDown(document, { key: "ArrowUp" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-custom-model"));
  await user.keyboard("{Enter}");
  await waitFor(() =>
    assert.deepEqual(selections, [{ channel_id: "custom-provider", model_id: "custom-model" }]),
  );
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  assert.equal(document.activeElement, trigger);
});

test("eostage:agent-open-model-picker opens the grouped picker and focuses trigger for immediate ArrowDown navigation", async () => {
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
  fireEvent.change(search, { target: { value: "custom" } });

  // Home and End must remain owned by the search input cursor
  fireEvent.keyDown(document, { key: "Home" });
  assert.equal(document.activeElement, search, "Home must stay inside search input");
  fireEvent.keyDown(document, { key: "End" });
  assert.equal(document.activeElement, search, "End must stay inside search input");

  // ArrowUp from search input jumps to the last filtered model
  fireEvent.keyDown(document, { key: "ArrowUp" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-third-model"));

  // Focus back to search input, then ArrowDown -> Enter selects the first filtered model
  act(() => search.focus());
  fireEvent.keyDown(document, { key: "ArrowDown" });
  assert.equal(document.activeElement, view.getByTestId("model-picker-model-custom-model"));
  await user.keyboard("{Enter}");
  await waitFor(() =>
    assert.deepEqual(selections, [{ channel_id: "custom-provider", model_id: "custom-model" }]),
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
  const group = await waitFor(() => view.getByTestId("model-picker-group-eostage-plan"));
  const header = group.firstElementChild as HTMLElement;
  assert.ok(header.querySelector('[data-testid="model-picker-sync-official-btn"]'));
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
  let cardHeight = 420;
  let listHeight = 280;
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

    // 1. Opens "down" when spaceAbove (250) < desiredHeight (420) < spaceBelow (444)
    fireEvent.click(trigger);
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-popover").getAttribute("data-placement"), "down"),
    );
    assert.equal(parseInt(view.getByTestId("model-picker-card").style.maxHeight, 10), 444);

    // 2. Typing a search narrows the list height to 220 (< spaceAbove 250), but resizing must preserve "down"
    const search = view.getByTestId("model-picker-search-input");
    fireEvent.change(search, { target: { value: "third" } });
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

    // Close resets popoverLayout; enlarging viewport and reopening must pick "down" (460px) using unclamped desiredHeight (420px)
    fireEvent.click(trigger);
    assert.equal(view.queryByTestId("agent-model-picker-popover"), null);

    viewportHeight = 806;
    triggerTop = 320; // spaceAbove = 260, spaceBelow = 806 - 346 - 20 = 440
    // Keep cardHeight = 240, listHeight = 100, listScrollHeight = 460 so desiredHeight = (240 - 100) + 280 = 420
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

    // Official sync populates more models -> listScrollHeight grows to 460 -> desiredHeight = 140 + 280 = 420 > 280 -> recalculates to "down"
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
