import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformSync } from "esbuild";
import { registerTestDesktopShellBridge, clearTestDesktopShellBridge } from "@/lib/desktopShellBridge";
import { createWorkbenchTestDesktopShellBridge } from "@/test-utils/workbenchDesktopBridge";
import { persistModelEnabled } from "@/lib/channelPreferences";
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView, AgentSendContext } from "@/lib/generated/v3-contracts";
import { I18nProvider } from "@/i18n";
import { act } from "@testing-library/react";
import { AgentModelPicker } from "./AgentModelPicker";
import {
  saveSessionModelSelection,
  SESSION_MODEL_SELECTIONS_STORAGE_KEY,
} from "@/shell/api/agentModelSelectionMemory";

const officialLoggedOut: AgentChannelView = {
  id: "eostage-official",
  protocol: "chat_completions",
  base_url: "https://api.eostage.org/eostage/v1",
  model: "paid-model",
  models: [
    { id: "paid-model", input_types: ["text"], reasoning_levels: [], is_free: false },
    { id: "free-model", input_types: ["text"], reasoning_levels: [], is_free: true },
  ],
  key_ready: false,
  is_default: true,
};

const officialLoggedIn: AgentChannelView = {
  ...officialLoggedOut,
  key_ready: true,
};

const customChannel: AgentChannelView = {
  id: "custom-provider",
  protocol: "chat_completions",
  base_url: "https://provider.example.invalid/v1",
  model: "custom-model",
  models: [
    {
      id: "custom-model",
      input_types: ["text"],
      reasoning_levels: [{ level: "low", value: "low" }],
    },
    { id: "second-model", input_types: ["text"], reasoning_levels: [] },
    { id: "third-model", input_types: ["text"], reasoning_levels: [] },
  ],
  key_ready: true,
  is_default: false,
};

const zeroFreeOfficial: AgentChannelView = {
  ...officialLoggedOut,
  models: [{ id: "paid-model", input_types: ["text"], reasoning_levels: [], is_free: false }],
};

if (typeof window !== "undefined") {
  Object.assign(window.HTMLElement.prototype, { scrollTo() {} });
  if (typeof window.requestAnimationFrame === "undefined") {
    window.requestAnimationFrame = (fn) => setTimeout(() => fn(Date.now()), 16) as any;
  }
  if (typeof window.cancelAnimationFrame === "undefined") {
    window.cancelAnimationFrame = (id) => clearTimeout(id as any);
  }
}

function zeroRect() {
  return { top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0, x: 0, y: 0, toJSON() {} };
}

function mockPickerLayout(triggerRect: Record<string, number>, chatRect: Record<string, number>) {
  const proto = HTMLElement.prototype as unknown as {
    getBoundingClientRect: () => Record<string, number> & { toJSON(): void };
  };
  proto.getBoundingClientRect = function (this: HTMLElement) {
    if (this.tagName === "SECTION" && this.classList.contains("chat")) return chatRect as never;
    if (this.dataset.testid === "agent-model-picker-trigger") return triggerRect as never;
    return zeroRect() as never;
  };
}

test.afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

test("click-only channel switcher keeps vertical anchor stable with zero jumping and ignores hover", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 900, right: 960, width: 60, height: 26, x: 900, y: 600 },
    { top: 0, bottom: 800, left: 320, right: 1024, width: 704, height: 800, x: 320, y: 0 },
  );
  const view = render(
    <section className="chat">
      <AgentModelPicker
        channels={[officialLoggedOut, customChannel]}
        sessionId="vertical-jump"
        ready={true}
      />
    </section>,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("agent-model-picker-popover"));
  const popover = () => view.getByTestId("agent-model-picker-popover");
  const verticalAnchor = () => {
    const style = popover().style;
    return style.top || style.bottom || "";
  };

  const anchorBefore = verticalAnchor();
  assert.ok(anchorBefore.length > 0, "picker opens with a fixed vertical anchor");
  assert.ok(view.getByTestId("model-picker-models-pane"), "picker opens with single models card");
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null, "channels pane is collapsed by default");
  const modelsList = view.getByTestId("model-picker-models-list");
  assert.ok(modelsList.className.includes("max-h-[216px]"));
  assert.ok(modelsList.className.includes("overflow-y-auto"));
  assert.ok(modelsList.className.includes("eo-visible-scrollbar"));
  assert.equal(modelsList.className.includes("h-[240px]"), false);
  assert.equal(modelsList.className.includes("h-[276px]"), false);

  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  await waitFor(() => view.getByTestId("model-picker-channels-pane"));
  const customChannelBtn = view.getByTestId("model-picker-channel-custom-provider");
  fireEvent.mouseEnter(customChannelBtn);
  assert.ok(view.getByTestId("model-picker-model-free-model"), "hovering another channel never switches models");
  assert.equal(view.queryByTestId("model-picker-model-custom-model"), null);

  fireEvent.click(customChannelBtn);
  assert.ok(view.getByTestId("model-picker-model-custom-model"), "clicking another channel switches models");
  assert.equal(verticalAnchor(), anchorBefore, "switching channels must keep bottom anchor locked");

  const search = view.getByTestId("model-picker-search-input");
  fireEvent.change(search, { target: { value: "custom" } });
  assert.equal(verticalAnchor(), anchorBefore, "filtering search must not move the picker vertically");
  fireEvent.change(search, { target: { value: "" } });
  assert.equal(verticalAnchor(), anchorBefore, "clearing search must not move the picker vertically");
});

test("one provider and two models render in a compact content-hugging single card without blank void", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 900, right: 960, width: 60, height: 26, x: 900, y: 600 },
    { top: 0, bottom: 800, left: 320, right: 1024, width: 704, height: 800, x: 320, y: 0 },
  );
  const screenshotChannel: AgentChannelView = {
    ...officialLoggedIn,
    model: "xing4.1-preview",
    models: [
      {
        id: "xing4.1-preview",
        input_types: ["text", "image"],
        reasoning_levels: [
          { level: "low", value: "low" },
          { level: "medium", value: "medium" },
          { level: "high", value: "high" },
        ],
        is_free: true,
      },
      {
        id: "egg-alpha-004",
        input_types: ["text", "image"],
        reasoning_levels: [],
        is_free: true,
      },
    ],
  };
  const view = render(
    <section className="chat">
      <AgentModelPicker channels={[screenshotChannel]} sessionId="compact-two-models" ready={true} />
    </section>,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));

  const card = view.getByTestId("model-picker-card");
  const modelsList = view.getByTestId("model-picker-models-list");

  assert.ok(card.className.includes("w-[312px]"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.ok(modelsList.className.includes("max-h-[216px]"));
  assert.ok(modelsList.className.includes("overflow-y-auto"));
  assert.ok(modelsList.className.includes("eo-visible-scrollbar"));
  assert.equal(modelsList.className.includes("h-[240px]"), false);
  assert.equal(modelsList.className.includes("h-[276px]"), false);
  assert.ok(view.getByTestId("model-picker-active-channel-header"));
  assert.equal(modelsList.querySelectorAll("[role='menuitemradio']").length, 2);
  assert.ok(view.getByTestId("reasoning-intensity-slider"));

  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const channelsList = await waitFor(() => view.getByTestId("model-picker-channels-list"));
  assert.ok(channelsList.className.includes("max-h-[216px]"));
  assert.ok(channelsList.className.includes("eo-visible-scrollbar"));
  assert.ok(view.getByTestId("model-picker-manage-btn"));
});

test("content-hugging panes still respect the available viewport height at both edges", async () => {
  const prevInnerHeight = window.innerHeight;
  Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });
  try {
    mockPickerLayout(
      { top: 70, bottom: 96, left: 700, right: 760, width: 60, height: 26, x: 700, y: 70 },
      { top: 52, bottom: 800, left: 320, right: 1024, width: 704, height: 748, x: 320, y: 52 },
    );
    const topView = render(
      <section className="chat">
        <AgentModelPicker channels={[officialLoggedOut, customChannel]} sessionId="near-top" ready={true} />
      </section>,
    );
    fireEvent.click(topView.getByTestId("agent-model-picker-trigger"));
    await waitFor(() => topView.getByTestId("model-picker-models-pane"));
    const topPopover = topView.getByTestId("agent-model-picker-popover");
    assert.equal(topPopover.getAttribute("data-placement"), "down");
    assert.equal(parseInt(topPopover.style.top, 10), 104);
    assert.ok(
      parseInt(topView.getByTestId("model-picker-card").style.maxHeight, 10) <= 800 - 104 - 12,
      "the picker card must fit below a trigger near the top edge",
    );
    assert.equal(
      topView.getByTestId("model-picker-models-pane").style.maxHeight,
      "",
      "inner models pane must delegate maxHeight clamping to model-picker-card",
    );
    cleanup();

    mockPickerLayout(
      { top: 740, bottom: 766, left: 700, right: 760, width: 60, height: 26, x: 700, y: 740 },
      { top: 52, bottom: 800, left: 320, right: 1024, width: 704, height: 748, x: 320, y: 52 },
    );
    const bottomView = render(
      <section className="chat">
        <AgentModelPicker channels={[officialLoggedOut, customChannel]} sessionId="near-bottom" ready={true} />
      </section>,
    );
    fireEvent.click(bottomView.getByTestId("agent-model-picker-trigger"));
    await waitFor(() => bottomView.getByTestId("model-picker-models-pane"));
    const bottomPopover = bottomView.getByTestId("agent-model-picker-popover");
    assert.equal(bottomPopover.getAttribute("data-placement"), "up");
    assert.ok(
      parseInt(bottomView.getByTestId("model-picker-card").style.maxHeight, 10) <= 740 - 52 - 8,
      "the picker card must fit above a trigger near the bottom edge",
    );
    assert.equal(
      bottomView.getByTestId("model-picker-models-pane").style.maxHeight,
      "",
      "inner models pane must delegate maxHeight clamping to model-picker-card",
    );
  } finally {
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});

test("channel header and switcher deduplicate official badge and keep custom auth badge tight beside truncated name", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 900, right: 960, width: 60, height: 26, x: 900, y: 600 },
    { top: 0, bottom: 800, left: 320, right: 1024, width: 704, height: 800, x: 320, y: 0 },
  );
  const view = render(
    <section className="chat">
      <AgentModelPicker channels={[officialLoggedOut, customChannel]} sessionId="badge-adjacency" ready={true} />
    </section>,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));

  const activeHeader = view.getByTestId("model-picker-active-channel-header");
  const redundantOfficialBadges = Array.from(activeHeader.querySelectorAll("span")).filter(
    (el) => el.textContent?.trim() === "官方",
  );
  assert.equal(redundantOfficialBadges.length, 0, "EOStage 官方 header must not repeat 官方 badge");
  assert.ok(view.getByTestId("model-picker-sync-official-btn"));

  fireEvent.click(activeHeader);
  const customRow = await waitFor(() => view.getByTestId("model-picker-channel-custom-provider"));
  const name = customRow.querySelector("span.truncate") as HTMLElement | null;
  const badge = Array.from(customRow.querySelectorAll("span")).find(
    (el) => el.textContent?.trim() === "API",
  ) as HTMLElement | undefined;
  assert.ok(name, "custom provider channel row renders truncated name");
  assert.ok(badge, "custom provider channel row renders API badge");
  assert.equal(badge.previousElementSibling, name, "badge stays tight to the provider name");
  assert.ok(badge.className.includes("shrink-0"));

  fireEvent.click(customRow);
  assert.equal(view.queryByTestId("model-picker-sync-official-btn"), null);
});

test("the provider row checkmark matches the model actually being sent, including vision routing", async () => {
  const channels: AgentChannelView[] = [{
    ...officialLoggedOut,
    models: [
      { id: "paid-model", input_types: ["text"], reasoning_levels: [], is_free: false },
      { id: "free-text", input_types: ["text"], reasoning_levels: [], is_free: true },
      { id: "free-vision", input_types: ["text", "image"], reasoning_levels: [], is_free: true },
    ],
  }];
  const view = render(
    <AgentModelPicker channels={channels} sessionId="checkmark-truth" ready={true} preferVision={true} />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));

  const visionRow = view.getByTestId("model-picker-model-free-vision");
  const textRow = view.getByTestId("model-picker-model-free-text");
  assert.equal(visionRow.getAttribute("aria-checked"), "true", "the vision-capable free model is the one actually sent");
  assert.equal(textRow.getAttribute("aria-checked"), "false");
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "free-vision");
});

test("hovering the trigger never opens the picker; clicking opens single-card models view without selecting anything", async () => {
  const selections: Array<Record<string, unknown>> = [];
  const view = render(
    <AgentModelPicker
      channels={[officialLoggedOut, customChannel]}
      sessionId="click-only-open"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  fireEvent.mouseEnter(view.getByTestId("agent-model-picker-trigger"));
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "hovering the trigger must never open the popover");

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.deepEqual(selections, [], "opening the picker must never select anything");

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "clicking again toggles the popover closed");
});

test("a stale remembered model keeps its identity and asks for a switch instead of coercing", async () => {
  const selections: Array<Record<string, unknown>> = [];
  saveSessionModelSelection("stale-session", {
    channel_id: "eostage-official",
    model_id: "paid-model",
  });
  const view = render(
    <AgentModelPicker
      channels={[officialLoggedOut]}
      sessionId="stale-session"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "paid-model");
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  assert.ok(view.getByTestId("model-picker-model-stale-banner"), "a clear recovery prompt is shown");
  assert.equal(view.queryByTestId("model-picker-model-free-model").getAttribute("aria-checked"), "false");

  fireEvent.click(view.getByTestId("model-picker-model-free-model"));
  await waitFor(() => assert.deepEqual(selections, [{
    channel_id: "eostage-official",
    model_id: "free-model",
  }]));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "free-model");
});

test("an empty guest free catalog shows guidance instead of stale Free badges or fake models", async () => {
  const view = render(
    <AgentModelPicker channels={[zeroFreeOfficial]} sessionId="empty-free-catalog" ready={false} />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-empty-free-catalog"));
  const empty = view.getByTestId("model-picker-empty-free-catalog");
  assert.ok(empty.textContent?.includes("免费"), "the empty state names the missing free models");
  assert.ok(empty.textContent?.includes("登录"), "the empty state offers login guidance");
  assert.ok(empty.textContent?.includes("设置"), "the empty state offers channel configuration guidance");
  assert.equal(view.queryByTestId("model-picker-model-paid-model"), null, "no fake selectable model");
  assert.equal(view.queryByTestId("agent-model-picker-free-badge"), null, "no stale Free badge");
});

test("each conversation restores its own model and a new conversation inherits the global default", async () => {
  saveSessionModelSelection("session-one", {
    channel_id: "eostage-official",
    model_id: "free-model",
  });
  saveSessionModelSelection("session-two", {
    channel_id: "custom-provider",
    model_id: "custom-model",
  });
  saveSessionModelSelection(null, {
    channel_id: "eostage-official",
    model_id: "free-model",
  });

  const view = render(
    <AgentModelPicker channels={[officialLoggedOut, customChannel]} sessionId="session-one" ready={true} />,
  );
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "free-model");

  view.rerender(
    <AgentModelPicker channels={[officialLoggedOut, customChannel]} sessionId="session-two" ready={true} />,
  );
  assert.equal(
    view.getByTestId("agent-model-picker-label").textContent,
    "custom-model",
    "an old conversation restores its own model",
  );

  view.rerender(
    <AgentModelPicker channels={[officialLoggedOut, customChannel]} sessionId="session-new" ready={true} />,
  );
  assert.equal(
    view.getByTestId("agent-model-picker-label").textContent,
    "free-model",
    "a conversation without its own entry inherits the global default",
  );
});

test("changing the current conversation never overwrites another conversation's stored model", async () => {
  saveSessionModelSelection("session-one", {
    channel_id: "eostage-official",
    model_id: "free-model",
  });
  saveSessionModelSelection("session-two", {
    channel_id: "custom-provider",
    model_id: "custom-model",
  });

  const view = render(
    <AgentModelPicker channels={[officialLoggedIn, customChannel]} sessionId="session-one" ready={true} />,
  );
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  fireEvent.click(view.getByTestId("model-picker-model-paid-model"));

  const stored = JSON.parse(
    window.localStorage.getItem(SESSION_MODEL_SELECTIONS_STORAGE_KEY) ?? "{}",
  ) as Record<string, { channel_id: string; model_id: string }>;
  assert.deepEqual(stored["session-one"], { channel_id: "eostage-official", model_id: "paid-model" });
  assert.deepEqual(stored["session-two"], { channel_id: "custom-provider", model_id: "custom-model" });
});

// ---------------------------------------------------------------------------
// Workbench-level per-conversation restore (the owner's exact scenario).
// ---------------------------------------------------------------------------

const workbenchChannels: AgentChannelView[] = [
  {
    id: "openai-codex-oauth",
    protocol: "responses",
    base_url: "https://chatgpt.com/backend-api/codex",
    model: "gpt-6.2-sol",
    reasoning_mode: "default",
    models: [
      { id: "gpt-6.2-sol", name: "GPT-6.2 Sol", input_types: ["text"] },
      { id: "gpt-6.2-astra", name: "GPT-6.2 Astra", input_types: ["text"] },
    ],
    key_ready: true,
    is_default: true,
  },
  {
    id: "tokenh",
    protocol: "responses",
    base_url: "https://tokenh.example.invalid/v1",
    model: "neohorse-1.5-flash-preview",
    reasoning_mode: "default",
    models: [
      { id: "neohorse-1.5-flash-preview", name: "neohorse-1.5-flash-preview", input_types: ["text"] },
    ],
    key_ready: true,
    is_default: false,
  },
];

test("switching back to an old conversation restores its model instead of the latest choice", async () => {
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx")
      ) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), {
            loader: url.endsWith(".ts") ? "ts" : "tsx",
            format: "esm",
            jsx: "automatic",
          }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench");
  hooks.deregister();

  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    channelsGet: async () => workbenchChannels,
    channelsModels: async () => ["gpt-6.2-sol", "neohorse-1.5-flash-preview"],
    channelsProbeDraft: async () => ({ result: { ok: true, code: null, status: 200, model_count: 1 }, models: [] }),
    channelsSave: async () => workbenchChannels,
    sessionsList: async () => [
      {
        session_id: "sess-old",
        title: "旧会话",
        created_at: "2026-11-19T00:00:00Z",
        updated_at: "2026-11-19T00:00:00Z",
        run_ids: [],
      },
    ],
    sessionsCreate: async () => ({
      session_id: "sess-new",
      title: "hi",
      created_at: "2026-11-19T01:00:00Z",
      updated_at: "2026-11-19T01:00:00Z",
      run_ids: [],
    }),
    sessionsSend: async () => ({ run_id: "run-1", queued: false }),
    send: async () => "run-1",
    streamPoll: async () => ({ events: [], cursor: 0 }),
    runsList: async () => [],
    sessionWork: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });

  function Harness() {
    const [openSessionId, setOpenSessionId] = React.useState<string | null>("sess-old");
    const [newChatNonce, setNewChatNonce] = React.useState(0);
    return (
      <div>
        <button
          type="button"
          data-testid="harness-new-chat-btn"
          onClick={() => {
            setOpenSessionId(null);
            setNewChatNonce((n) => n + 1);
          }}
        >
          新对话
        </button>
        <button
          type="button"
          data-testid="harness-open-old-btn"
          onClick={() => setOpenSessionId("sess-old")}
        >
          打开旧会话
        </button>
        <DesktopAgentWorkbench openSessionId={openSessionId} newChatNonce={newChatNonce} />
      </div>
    );
  }

  try {
    const view = render(
      <I18nProvider>
        <Harness />
      </I18nProvider>,
    );

    await waitFor(() => assert.ok(view.getByTestId("agent-model-picker-trigger")));

    // In the old conversation, open the channel switcher, pick tokenh, and choose its model.
    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    fireEvent.click(await waitFor(() => view.getByTestId("model-picker-active-channel-header")));
    fireEvent.click(await waitFor(() => view.getByTestId("model-picker-channel-tokenh")));
    const tokenhModel = await waitFor(() => view.getByTestId("model-picker-model-neohorse-1.5-flash-preview"));
    fireEvent.click(tokenhModel);
    await waitFor(() =>
      assert.equal(
        view.getByTestId("agent-model-picker-label").textContent,
        "neohorse-1.5-flash-preview",
      ),
    );

    // Start a new conversation: it inherits the current choice.
    fireEvent.click(view.getByTestId("harness-new-chat-btn"));
    await waitFor(() =>
      assert.equal(
        view.getByTestId("agent-model-picker-label").textContent,
        "neohorse-1.5-flash-preview",
      ),
    );

    // In the new conversation, switch back to openai-codex-oauth and pick a different model.
    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    fireEvent.click(await waitFor(() => view.getByTestId("model-picker-active-channel-header")));
    fireEvent.click(await waitFor(() => view.getByTestId("model-picker-channel-openai-codex-oauth")));
    const astraModel = await waitFor(() => view.getByTestId("model-picker-model-gpt-6.2-astra"));
    fireEvent.click(astraModel);
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "gpt-6.2-astra"),
    );

    // Switching back to the old conversation must restore ITS model.
    fireEvent.click(view.getByTestId("harness-open-old-btn"));
    await waitFor(() =>
      assert.equal(
        view.getByTestId("agent-model-picker-label").textContent,
        "neohorse-1.5-flash-preview",
        "an old conversation must not inherit the latest conversation's choice",
      ),
    );
  } finally {
    clearTestDesktopShellBridge();
  }
});

// ---------------------------------------------------------------------------
// Review follow-ups: first-visit hydration, disabled-model send boundary,
// preview-independent slider, stale badge suppression, hover timer, bounds.
// ---------------------------------------------------------------------------

const channelA: AgentChannelView = {
  id: "chan-a",
  protocol: "chat_completions",
  base_url: "https://a.example.invalid/v1",
  model: "a1",
  models: [
    { id: "a1", input_types: ["text"], reasoning_levels: [{ level: "low", value: "low" }, { level: "high", value: "high" }] },
  ],
  key_ready: true,
  is_default: true,
};
const channelB: AgentChannelView = {
  id: "chan-b",
  protocol: "chat_completions",
  base_url: "https://b.example.invalid/v1",
  model: "b1",
  models: [
    { id: "b1", input_types: ["text"], reasoning_levels: [{ level: "low", value: "low" }, { level: "high", value: "high" }] },
  ],
  key_ready: true,
  is_default: false,
};

test("first visit to a persisted conversation publishes its stored choice, not an uninitialized null", async () => {
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx")
      ) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), {
            loader: url.endsWith(".ts") ? "ts" : "tsx",
            format: "esm",
            jsx: "automatic",
          }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench");
  hooks.deregister();

  const contexts: Array<{ sid: string; text: string; ctx?: AgentSendContext }> = [];
  let seq = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    channelsGet: async () => [channelA, channelB],
    channelsModels: async () => ["a1", "b1"],
    channelsProbeDraft: async () => ({ result: { ok: true, code: null, status: 200, model_count: 1 }, models: [] }),
    channelsSave: async () => [channelA, channelB],
    sessionsList: async () => [
      { session_id: "sess-one", title: "one", created_at: "2026-11-19T00:00:00Z", updated_at: "2026-11-19T00:00:00Z", run_ids: [] },
      { session_id: "sess-two", title: "two", created_at: "2026-11-19T00:00:00Z", updated_at: "2026-11-19T00:00:00Z", run_ids: [] },
    ],
    sessionsCreate: async () => ({
      session_id: `sess-new-${++seq}`,
      title: "hi",
      created_at: "2026-11-19T01:00:00Z",
      updated_at: "2026-11-19T01:00:00Z",
      run_ids: [],
    }),
    sessionsSend: async (sid: string, text: string, ctx?: AgentSendContext) => {
      contexts.push({ sid, text, ctx });
      return { run_id: `run-${++seq}`, queued: false };
    },
    send: async (sid: string, text: string, ctx?: AgentSendContext) => {
      contexts.push({ sid, text, ctx });
      return `run-${++seq}`;
    },
    streamPoll: async () => ({ events: [], cursor: 0 }),
    runsList: async () => [],
    sessionWork: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });

  try {
    saveSessionModelSelection("sess-one", { channel_id: "chan-a", model_id: "a1", reasoning_level: null });
    saveSessionModelSelection("sess-two", { channel_id: "chan-b", model_id: "b1", reasoning_level: null });

    const view = render(
      <I18nProvider>
        <DesktopAgentWorkbench openSessionId="sess-one" />
      </I18nProvider>,
    );
    await waitFor(() => assert.ok(view.getByTestId("agent-model-picker-trigger")));
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "a1"),
    );

    // First visit to sess-two: its persisted choice must be published and sent.
    view.rerender(
      <I18nProvider>
        <DesktopAgentWorkbench openSessionId="sess-two" />
      </I18nProvider>,
    );
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "b1"),
    );
    const input = view.getByRole("textbox", { name: "科学需求输入框" });
    fireEvent.change(input, { target: { value: "hello from two" } });
    fireEvent.click(view.getByRole("button", { name: "发送" }));
    await waitFor(() => assert.equal(contexts.length, 1));
    assert.deepEqual(contexts[0].ctx?.model, {
      channel_id: "chan-b",
      model_id: "b1",
    }, "the first visit must send the conversation's own persisted model");
    assert.deepEqual(
      JSON.parse(window.localStorage.getItem("eostage.agent.sessionModelSelections.v1") ?? "{}")["sess-two"],
      { channel_id: "chan-b", model_id: "b1", reasoning_level: null },
      "a restore must not overwrite the persisted choice",
    );

    // Remount (restart-like) keeps the same behavior.
    cleanup();
    const remounted = render(
      <I18nProvider>
        <DesktopAgentWorkbench openSessionId="sess-two" />
      </I18nProvider>,
    );
    await waitFor(() =>
      assert.equal(remounted.getByTestId("agent-model-picker-label").textContent, "b1"),
    );
    const input2 = remounted.getByRole("textbox", { name: "科学需求输入框" });
    fireEvent.change(input2, { target: { value: "hello again" } });
    fireEvent.click(remounted.getByRole("button", { name: "发送" }));
    await waitFor(() => assert.equal(contexts.length, 2));
    assert.deepEqual(contexts[1].ctx?.model, { channel_id: "chan-b", model_id: "b1" });

    // A conversation remembering a removed provider is stale: send is blocked.
    saveSessionModelSelection("sess-stale", { channel_id: "gone", model_id: "gone-model" });
    cleanup();
    const staleView = render(
      <I18nProvider>
        <DesktopAgentWorkbench openSessionId="sess-stale" />
      </I18nProvider>,
    );
    await waitFor(() => assert.ok(staleView.getByTestId("agent-model-picker-trigger")));
    await waitFor(() =>
      assert.equal(staleView.getByTestId("agent-model-picker-label").textContent, "gone-model"),
    );
    assert.ok(staleView.getByTestId("composer-model-stale-hint"));
    const staleInput = staleView.getByRole("textbox", { name: "科学需求输入框" });
    fireEvent.change(staleInput, { target: { value: "should not send" } });
    fireEvent.click(staleView.getByRole("button", { name: "发送" }));
    await new Promise((resolve) => setTimeout(resolve, 150));
    assert.equal(contexts.length, 2, "a stale remembered model must never be sent");
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("a disabled remembered free model blocks send until the user switches", async () => {
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx")
      ) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), {
            loader: url.endsWith(".ts") ? "ts" : "tsx",
            format: "esm",
            jsx: "automatic",
          }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench");
  hooks.deregister();

  const guest: AgentChannelView = {
    id: "eostage-official",
    protocol: "chat_completions",
    base_url: "https://api.eostage.org/eostage/v1",
    model: "free1",
    models: [
      { id: "free1", input_types: ["text"], reasoning_levels: [], is_free: true },
      { id: "free2", input_types: ["text"], reasoning_levels: [], is_free: true },
    ],
    key_ready: false,
    is_default: true,
  };
  saveSessionModelSelection("sess-guest", { channel_id: "eostage-official", model_id: "free1", reasoning_level: null });

  const contexts: Array<AgentSendContext | null | undefined> = [];
  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    channelsGet: async () => [guest],
    channelsModels: async () => ["free1", "free2"],
    channelsProbeDraft: async () => ({ result: { ok: true, code: null, status: 200, model_count: 1 }, models: [] }),
    channelsSave: async () => [guest],
    sessionsList: async () => [{ session_id: "sess-guest", title: "guest", created_at: "2026-11-19T00:00:00Z", updated_at: "2026-11-19T00:00:00Z", run_ids: [] }],
    sessionsCreate: async () => ({ session_id: "sess-x", title: "hi", created_at: "2026-11-19T01:00:00Z", updated_at: "2026-11-19T01:00:00Z", run_ids: [] }),
    sessionsSend: async (_sid: string, _text: string, ctx?: AgentSendContext) => {
      contexts.push(ctx ?? null);
      return { run_id: "run-1", queued: false };
    },
    send: async (_sid: string, _text: string, ctx?: AgentSendContext) => {
      contexts.push(ctx ?? null);
      return "run-1";
    },
    streamPoll: async () => ({ events: [], cursor: 0 }),
    runsList: async () => [],
    sessionWork: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });

  try {
    const view = render(
      <I18nProvider>
        <DesktopAgentWorkbench openSessionId="sess-guest" />
      </I18nProvider>,
    );
    await waitFor(() => assert.ok(view.getByTestId("agent-model-picker-trigger")));
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "free1"),
    );

    // Disable free1 through the real preference event.
    await persistModelEnabled("eostage-official", "free1", false);
    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    await waitFor(() => assert.ok(view.getByTestId("model-picker-model-stale-banner")));
    assert.ok(view.getByTestId("composer-model-stale-hint"));
    assert.equal(
      (view.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled,
      true,
      "send must stay disabled while the remembered model is disabled",
    );

    const input = view.getByRole("textbox", { name: "科学需求输入框" });
    fireEvent.change(input, { target: { value: "should not send free1" } });
    fireEvent.click(view.getByRole("button", { name: "发送" }));
    await new Promise((resolve) => setTimeout(resolve, 150));
    assert.equal(contexts.length, 0, "a disabled remembered model must never be sent");

    // Re-enable free1: recovery clears and the remembered model sends again.
    await persistModelEnabled("eostage-official", "free1", true);
    await waitFor(() =>
      assert.equal(view.queryByTestId("model-picker-model-stale-banner"), null),
    );
    fireEvent.change(input, { target: { value: "send after re-enable" } });
    fireEvent.click(view.getByRole("button", { name: "发送" }));
    await waitFor(() => assert.equal(contexts.length, 1));
    assert.deepEqual(contexts[0]?.model, { channel_id: "eostage-official", model_id: "free1" });
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("viewing another channel never takes over the reasoning slider or Ctrl+T", async () => {
  saveSessionModelSelection("slider-session", {
    channel_id: "chan-a",
    model_id: "a1",
    reasoning_level: "high",
  });
  const view = render(
    <AgentModelPicker channels={[channelA, channelB]} sessionId="slider-session" ready={true} />,
  );
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "a1 · high");

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-models-pane"));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const chanBBtn = await waitFor(() => view.getByTestId("model-picker-channel-chan-b"));
  fireEvent.mouseEnter(chanBBtn);
  assert.equal(view.queryByTestId("model-picker-model-b1"), null, "hovering chan-b does not switch");
  fireEvent.click(chanBBtn);
  assert.ok(view.getByTestId("model-picker-model-b1"));
  assert.equal(view.getByTestId("reasoning-intensity-label").textContent, "高", "the slider stays on the selected model");
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "a1 · high");

  fireEvent.keyDown(document, { key: "t", ctrlKey: true });
  await waitFor(() =>
    assert.equal(view.getByTestId("agent-model-picker-label").textContent, "a1 · low"),
  );
});

test("a stale identity never inherits another model's Free badge", async () => {
  const guestWithAnotherFree: AgentChannelView = {
    id: "eostage-official",
    protocol: "chat_completions",
    base_url: "https://api.eostage.org/eostage/v1",
    model: "free2",
    models: [
      { id: "free1", input_types: ["text"], reasoning_levels: [], is_free: false },
      { id: "free2", input_types: ["text"], reasoning_levels: [], is_free: true },
    ],
    key_ready: false,
    is_default: true,
  };
  saveSessionModelSelection("stale-free-session", {
    channel_id: "eostage-official",
    model_id: "retired-free",
    reasoning_level: null,
  });
  const staleView = render(
    <AgentModelPicker channels={[guestWithAnotherFree]} sessionId="stale-free-session" ready={true} />,
  );
  assert.equal(staleView.getByTestId("agent-model-picker-label").textContent, "retired-free");
  assert.equal(staleView.queryByTestId("agent-model-picker-free-badge"), null,
    "a stale identity must not show another model's Free badge",
  );
  cleanup();

  // Logged-out paid remembered model: no Free badge either.
  saveSessionModelSelection("paid-session", {
    channel_id: "eostage-official",
    model_id: "paid-model",
    reasoning_level: null,
  });
  const paidView = render(
    <AgentModelPicker
      channels={[guestWithAnotherFree]}
      sessionId="paid-session"
      ready={true}
    />,
  );
  assert.equal(paidView.getByTestId("agent-model-picker-label").textContent, "paid-model");
  assert.equal(paidView.queryByTestId("agent-model-picker-free-badge"), null);
});

test("hover/focus never opens the popover, closeNonce closes it, and Escape closes immediately with focus restore", async () => {
  const view = render(
    <AgentModelPicker channels={[channelA, channelB]} sessionId="click-only-lifecycle" ready={true} />,
  );
  const trigger = view.getByTestId("agent-model-picker-trigger");

  // Hover and focus must never open the popover.
  act(() => trigger.focus());
  fireEvent.mouseEnter(trigger);
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "hover/focus must never open the picker");

  // Clicking opens the picker; closeNonce bump (typing) closes it cleanly.
  fireEvent.click(trigger);
  assert.ok(view.getByTestId("agent-model-picker-popover"));
  view.rerender(
    <AgentModelPicker channels={[channelA, channelB]} sessionId="click-only-lifecycle" ready={true} closeNonce={1} />,
  );
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "closeNonce must close an open picker");

  // Two-step Escape: first closes the expanded channel pane and focuses the channel header; second closes the popover and restores focus to trigger.
  fireEvent.click(trigger);
  assert.ok(view.getByTestId("model-picker-models-pane"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  const channelHeader = view.getByTestId("model-picker-active-channel-header");
  fireEvent.click(channelHeader);
  assert.ok(view.getByTestId("model-picker-channels-pane"));
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.ok(view.getByTestId("agent-model-picker-popover"));
  assert.equal(document.activeElement, channelHeader);
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  assert.equal(document.activeElement, trigger);

  // Rapid open/close does not leave a stale menu.
  fireEvent.click(trigger);
  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.click(trigger);
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
});

test("a narrow right-side chat pane keeps the single-card picker inside the viewport", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 940, right: 1000, width: 60, height: 26, x: 940, y: 600 },
    { top: 0, bottom: 800, left: 640, right: 1024, width: 384, height: 800, x: 640, y: 0 },
  );
  const view = render(
    <section className="chat">
      <AgentModelPicker channels={[channelA, channelB]} sessionId="narrow-pane" ready={true} />
    </section>,
  );
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const popover = await waitFor(() => view.getByTestId("agent-model-picker-popover"));
  const left = parseInt(popover.style.left, 10);
  const card = view.getByTestId("model-picker-card");
  const cardWidth = parseInt(card.style.width, 10);
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.ok(left >= 640 + 8, `picker must stay right of the chat pane edge, got left=${left}`);
  assert.ok(
    left + cardWidth <= 1024 - 12,
    `picker must fit inside the viewport (left=${left}, card=${cardWidth})`,
  );
  assert.ok(cardWidth >= 276 && cardWidth <= 312, `single card keeps usable width, got ${cardWidth}`);

  // Narrow split pane switches channels in-place instead of overflowing side-by-side.
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  await waitFor(() => view.getByTestId("model-picker-back-to-models-btn"));
  assert.equal(popover.getAttribute("data-channels-mode"), "in-place");
  fireEvent.click(view.getByTestId("model-picker-channel-chan-b"));
  assert.ok(view.getByTestId("model-picker-model-b1"));
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
});

test("a pane narrower than the minimum picker shifts viewport-bound instead of overflowing", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 940, right: 1000, width: 60, height: 26, x: 940, y: 600 },
    { top: 0, bottom: 800, left: 800, right: 1024, width: 224, height: 800, x: 800, y: 0 },
  );
  const view = render(
    <section className="chat">
      <AgentModelPicker channels={[channelA, channelB]} sessionId="narrower-pane" ready={true} />
    </section>,
  );
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const popover = await waitFor(() => view.getByTestId("agent-model-picker-popover"));
  const left = parseInt(popover.style.left, 10);
  const card = view.getByTestId("model-picker-card");
  const cardWidth = parseInt(card.style.width, 10);
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);
  assert.ok(left < 800 + 8, `picker must shift viewport-bound, got left=${left}`);
  assert.ok(left >= 12, `picker must stay inside the viewport, got left=${left}`);
  assert.ok(
    left + cardWidth <= 1024 - 12,
    `picker must fit inside the viewport (left=${left}, card=${cardWidth})`,
  );
  assert.ok(cardWidth >= 276, `single card keeps its full width, got ${cardWidth}`);
});

test("filtering inside the grouped card preserves identical 312px card width with zero layout shift", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 700, right: 760, width: 60, height: 26, x: 700, y: 600 },
    { top: 0, bottom: 800, left: 320, right: 1024, width: 704, height: 800, x: 320, y: 0 },
  );
  const view = render(
    <section className="chat">
      <AgentModelPicker channels={[channelA, channelB]} sessionId="in-place-width" ready={true} />
    </section>,
  );
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const initialWidth = parseInt((await waitFor(() => view.getByTestId("model-picker-card"))).style.width, 10);
  assert.equal(initialWidth, 312);
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);

  const search = view.getByTestId("model-picker-search-input");
  fireEvent.change(search, { target: { value: "a1" } });
  const filteredWidth = parseInt(view.getByTestId("model-picker-card").style.width, 10);
  assert.equal(filteredWidth, initialWidth, "filtering must keep exact same card width");
  fireEvent.change(search, { target: { value: "" } });
  assert.equal(parseInt(view.getByTestId("model-picker-card").style.width, 10), initialWidth);
});

// ---------------------------------------------------------------------------
// Round-2 regression: composer health must follow the CURRENT session across
// transitions on the same mounted Workbench (no stale lock leaking).
// ---------------------------------------------------------------------------

async function mountWorkbenchBridge() {
  const scopedSource = (url: string) =>
    `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx")
      ) {
        return {
          format: "module",
          shortCircuit: true,
          source: transformSync(scopedSource(url), {
            loader: url.endsWith(".ts") ? "ts" : "tsx",
            format: "esm",
            jsx: "automatic",
          }).code,
        };
      }
      return nextLoad(url, context);
    },
  });
  const { DesktopAgentWorkbench } = await import("./DesktopAgentWorkbench");
  hooks.deregister();

  const contexts: Array<{ sid: string; text: string; ctx?: AgentSendContext }> = [];
  let seq = 0;
  const base = createWorkbenchTestDesktopShellBridge();
  const agent = {
    channelsGet: async () => [channelA, channelB],
    channelsModels: async () => ["a1", "b1"],
    channelsProbeDraft: async () => ({ result: { ok: true, code: null, status: 200, model_count: 1 }, models: [] }),
    channelsSave: async () => [channelA, channelB],
    sessionsList: async () => [
      { session_id: "sess-stale", title: "stale", created_at: "2026-11-19T00:00:00Z", updated_at: "2026-11-19T00:00:00Z", run_ids: [] },
      { session_id: "sess-default", title: "default", created_at: "2026-11-19T00:00:00Z", updated_at: "2026-11-19T00:00:00Z", run_ids: [] },
      { session_id: "sess-valid", title: "valid", created_at: "2026-11-19T00:00:00Z", updated_at: "2026-11-19T00:00:00Z", run_ids: [] },
    ],
    sessionsCreate: async () => ({
      session_id: `sess-new-${++seq}`,
      title: "hi",
      created_at: "2026-11-19T01:00:00Z",
      updated_at: "2026-11-19T01:00:00Z",
      run_ids: [],
    }),
    sessionsSend: async (sid: string, text: string, ctx?: AgentSendContext) => {
      contexts.push({ sid, text, ctx });
      return { run_id: `run-${++seq}`, queued: false };
    },
    send: async (sid: string, text: string, ctx?: AgentSendContext) => {
      contexts.push({ sid, text, ctx });
      return `run-${++seq}`;
    },
    streamPoll: async () => ({ events: [], cursor: 0 }),
    runsList: async () => [],
    sessionWork: async () => [],
    permissionModeGet: async () => ({
      effective: "confirm_changes",
      session_override: null,
      global_default: "confirm_changes",
    }),
  } as unknown as DesktopAgentBridge;
  registerTestDesktopShellBridge({ ...base, agent });
  return {
    contexts,
    renderSession: (sessionId: string | null) =>
      render(
        <I18nProvider>
          <DesktopAgentWorkbench openSessionId={sessionId} />
        </I18nProvider>,
      ),
    rerenderSession: (view: ReturnType<typeof render>, sessionId: string | null) =>
      view.rerender(
        <I18nProvider>
          <DesktopAgentWorkbench openSessionId={sessionId} />
        </I18nProvider>,
      ),
  };
}

test("a stale session's send lock never leaks into a healthy default conversation", async () => {
  saveSessionModelSelection("sess-stale", { channel_id: "gone", model_id: "gone-model", reasoning_level: null });
  const harness = await mountWorkbenchBridge();
  try {
    const view = harness.renderSession("sess-stale");
    await waitFor(() => assert.ok(view.getByTestId("agent-model-picker-trigger")));
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "gone-model"),
    );
    assert.ok(view.getByTestId("composer-model-stale-hint"), "the stale session warns");
    assert.equal(
      (view.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled,
      true,
      "the stale session cannot send",
    );

    // Same mounted Workbench: switch to a healthy conversation with no stored
    // selection — its backend default must send normally.
    harness.rerenderSession(view, "sess-default");
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "a1"),
    );
    await waitFor(() =>
      assert.equal(
        view.queryByTestId("composer-model-stale-hint"),
        null,
        "the healthy conversation must not inherit the stale session's send lock",
      ),
    );
    const input = view.getByRole("textbox", { name: "科学需求输入框" });
    fireEvent.change(input, { target: { value: "healthy default conversation" } });
    await waitFor(() =>
      assert.equal(
        (view.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled,
        false,
        "the healthy conversation can send",
      ),
    );
    fireEvent.click(view.getByRole("button", { name: "发送" }));
    await waitFor(() => assert.equal(harness.contexts.length, 1));
    assert.equal(harness.contexts[0].ctx?.model, undefined, "the default conversation sends the backend default");
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("switching from a valid conversation to a stale one updates composer health immediately", async () => {
  saveSessionModelSelection("sess-stale", { channel_id: "gone", model_id: "gone-model", reasoning_level: null });
  saveSessionModelSelection("sess-valid", { channel_id: "chan-a", model_id: "a1", reasoning_level: null });
  const harness = await mountWorkbenchBridge();
  try {
    const view = harness.renderSession("sess-valid");
    await waitFor(() => assert.ok(view.getByTestId("agent-model-picker-trigger")));
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "a1"),
    );
    await waitFor(() =>
      assert.equal(
        view.queryByTestId("composer-model-stale-hint"),
        null,
        "the valid session does not warn once channels settle",
      ),
    );

    harness.rerenderSession(view, "sess-stale");
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "gone-model"),
    );
    assert.ok(
      await waitFor(() => view.getByTestId("composer-model-stale-hint")),
      "the stale session must warn immediately on the same mounted Workbench",
    );
    assert.equal(
      (view.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled,
      true,
    );
    const input = view.getByRole("textbox", { name: "科学需求输入框" });
    fireEvent.change(input, { target: { value: "must not send" } });
    fireEvent.click(view.getByRole("button", { name: "发送" }));
    await new Promise((resolve) => setTimeout(resolve, 150));
    assert.equal(harness.contexts.length, 0, "the stale session never sends");
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("switching to a no-entry conversation publishes its backend default and keeps it unpersisted", async () => {
  const guest: AgentChannelView = {
    id: "eostage-official",
    protocol: "chat_completions",
    base_url: "https://api.eostage.org/eostage/v1",
    model: "free1",
    models: [
      { id: "free1", input_types: ["text"], reasoning_levels: [], is_free: true },
      { id: "free2", input_types: ["text"], reasoning_levels: [], is_free: true },
    ],
    key_ready: false,
    is_default: true,
  };
  const custom: AgentChannelView = {
    id: "chan-b",
    protocol: "chat_completions",
    base_url: "https://b.example.invalid/v1",
    model: "b1",
    models: [{ id: "b1", input_types: ["text"], reasoning_levels: [] }],
    key_ready: true,
    is_default: false,
  };
  const selections: Array<AgentModelSelection | null> = [];
  saveSessionModelSelection("sess-explicit", { channel_id: "chan-b", model_id: "b1", reasoning_level: null });
  const view = render(
    <AgentModelPicker
      channels={[guest, custom]}
      sessionId="sess-explicit"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "b1");

  // Switch to a conversation with no stored choice: the picker must publish
  // the resolved backend default so the composer's model/context state follows.
  view.rerender(
    <AgentModelPicker
      channels={[guest, custom]}
      sessionId="sess-noentry"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );
  await waitFor(() =>
    assert.deepEqual(selections, [{ channel_id: "eostage-official", model_id: "free1" }]),
  );
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "free1");
  const stored = JSON.parse(
    window.localStorage.getItem("eostage.agent.sessionModelSelections.v1") ?? "{}",
  ) as Record<string, { channel_id: string; model_id: string } | null>;
  assert.equal(stored["sess-noentry"], undefined, "a healthy default restore must not persist an explicit choice");
});

test("switching from an explicit conversation to a no-entry one updates composer state without persisting", async () => {
  saveSessionModelSelection("sess-valid", { channel_id: "chan-b", model_id: "b1", reasoning_level: null });
  const harness = await mountWorkbenchBridge();
  try {
    const view = harness.renderSession("sess-valid");
    await waitFor(() => assert.ok(view.getByTestId("agent-model-picker-trigger")));
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "b1"),
    );

    // Switch to a conversation with no stored choice: the composer must
    // follow the resolved backend default (not keep b1), and the restore
    // must not persist an explicit selection for it.
    harness.rerenderSession(view, "sess-default");
    await waitFor(() =>
      assert.equal(view.getByTestId("agent-model-picker-label").textContent, "a1"),
    );
    assert.equal(
      view.queryByTestId("composer-model-stale-hint"),
      null,
      "the no-entry conversation is healthy",
    );
    const input = view.getByRole("textbox", { name: "科学需求输入框" });
    fireEvent.change(input, { target: { value: "no-entry conversation send" } });
    fireEvent.click(view.getByRole("button", { name: "发送" }));
    await waitFor(() => assert.equal(harness.contexts.length, 1));
    assert.equal(harness.contexts[0].ctx?.model, undefined, "the backend default applies");
    const stored = JSON.parse(
      window.localStorage.getItem("eostage.agent.sessionModelSelections.v1") ?? "{}",
    ) as Record<string, { channel_id: string; model_id: string } | null>;
    assert.equal(stored["sess-default"], undefined, "a healthy default restore must not persist");
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("580px split-chat pane falls back to in-place with zero Models Card shift; 1920px wide pane opens side-by-side with zero shift", async () => {
  const prevInnerWidth = window.innerWidth;
  const prevInnerHeight = window.innerHeight;
  try {
    // 580px split-chat pane [240, 820] inside 1280px window, trigger right = 753:
    // singleClampedLeft = 753 - 312 = 441; available to the left = 441 - 248 = 193 < 232 -> in-place fallback, 0px shift.
    Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });
    mockPickerLayout(
      { top: 600, bottom: 626, left: 693, right: 753, width: 60, height: 26, x: 693, y: 600 },
      { top: 0, bottom: 800, left: 240, right: 820, width: 580, height: 800, x: 240, y: 0 },
    );
    const splitView = render(
      <section className="chat">
        <AgentModelPicker channels={[channelA, channelB]} sessionId="split-580-zero-shift" ready={true} />
      </section>,
    );
    fireEvent.click(splitView.getByTestId("agent-model-picker-trigger"));
    const splitPopover = await waitFor(() => splitView.getByTestId("agent-model-picker-popover"));
    const splitModelsLeftBefore = parseInt(splitPopover.style.left, 10);
    assert.equal(splitModelsLeftBefore, 441);
    assert.equal(splitPopover.getAttribute("data-channels-mode"), "closed");

    fireEvent.click(splitView.getByTestId("model-picker-active-channel-header"));
    await waitFor(() => splitView.getByTestId("model-picker-back-to-models-btn"));
    assert.equal(splitPopover.getAttribute("data-channels-mode"), "in-place");
    const splitModelsLeftAfter = parseInt(splitPopover.style.left, 10);
    assert.equal(
      splitModelsLeftAfter,
      splitModelsLeftBefore,
      "580px split pane must fall back to in-place with 0px horizontal shift",
    );
    cleanup();

    // 1920px wide pane [240, 1920], trigger right = 1388:
    // singleClampedLeft = 1388 - 312 = 1076; available to the left = 1076 - 248 = 828 >= 232 -> side-by-side, 0px Models Card shift.
    Object.defineProperty(window, "innerWidth", { value: 1920, configurable: true });
    mockPickerLayout(
      { top: 600, bottom: 626, left: 1328, right: 1388, width: 60, height: 26, x: 1328, y: 600 },
      { top: 0, bottom: 800, left: 240, right: 1920, width: 1680, height: 800, x: 240, y: 0 },
    );
    const wideView = render(
      <section className="chat">
        <AgentModelPicker channels={[channelA, channelB]} sessionId="wide-1920-zero-shift" ready={true} />
      </section>,
    );
    fireEvent.click(wideView.getByTestId("agent-model-picker-trigger"));
    const widePopover = await waitFor(() => wideView.getByTestId("agent-model-picker-popover"));
    const wideModelsLeftBefore = parseInt(widePopover.style.left, 10);
    const wideModelsBottomBefore = widePopover.style.bottom;
    assert.equal(wideModelsLeftBefore, 1076);
    assert.equal(widePopover.className.includes("items-end"), false, "popover must never use items-end");

    fireEvent.click(wideView.getByTestId("model-picker-active-channel-header"));
    await waitFor(() => wideView.getByTestId("model-picker-channels-pane"));
    assert.equal(widePopover.getAttribute("data-channels-mode"), "side-by-side");
    assert.equal(widePopover.className.includes("items-end"), false, "popover must never use items-end when side-by-side");
    const wrapper = wideView.getByTestId("model-picker-channels-wrapper");
    assert.ok(wrapper.className.includes("absolute"));
    assert.ok(wrapper.className.includes("right-full"));
    assert.ok(wrapper.className.includes("top-0"));
    assert.ok(wrapper.className.includes("pr-2"));
    const headerChevron = wideView
      .getByTestId("model-picker-active-channel-header")
      .querySelector("svg.lucide-chevron-left");
    assert.ok(headerChevron);
    assert.equal(
      headerChevron.getAttribute("class")?.includes("rotate-180"),
      false,
      "channel header chevron must point left without rotate-180",
    );
    const wideDualLeft = parseInt(widePopover.style.left, 10);
    assert.equal(
      wideDualLeft,
      wideModelsLeftBefore,
      "1920px wide pane must keep popover/Models Card anchored with 0px horizontal shift",
    );
    assert.equal(
      widePopover.style.bottom,
      wideModelsBottomBefore,
      "1920px wide pane must keep popover/Models Card anchored with 0px vertical shift",
    );
  } finally {
    Object.defineProperty(window, "innerWidth", { value: prevInnerWidth, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});

test("centered composer keeps data-placement='down' without vertical side-flip when switching from 8-model channel to 2-model channel", async () => {
  const prevInnerHeight = window.innerHeight;
  const prevInnerWidth = window.innerWidth;
  const proto = HTMLElement.prototype as unknown as {
    getBoundingClientRect: () => DOMRect;
  };
  const originalGetBoundingClientRect = proto.getBoundingClientRect;
  const originalScrollHeightDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");

  const eightModelChannel: AgentChannelView = {
    id: "big-channel",
    protocol: "chat_completions",
    base_url: "https://big.example.invalid/v1",
    model: "big-1",
    models: Array.from({ length: 8 }, (_, idx) => ({
      id: `big-${idx + 1}`,
      input_types: ["text"],
      reasoning_levels: [],
    })),
    key_ready: true,
    is_default: true,
  };
  const twoModelChannel: AgentChannelView = {
    id: "small-channel",
    protocol: "chat_completions",
    base_url: "https://small.example.invalid/v1",
    model: "small-1",
    models: [
      { id: "small-1", input_types: ["text"], reasoning_levels: [] },
      { id: "small-2", input_types: ["text"], reasoning_levels: [] },
    ],
    key_ready: true,
    is_default: false,
  };

  let currentListRows = 8;
  const makeRect = (top: number, height: number, left = 1328, width = 60): DOMRect =>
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

  Object.defineProperty(window, "innerWidth", { value: 1920, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });
  Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
    get() {
      const testid = (this as HTMLElement).dataset?.testid;
      if (testid === "model-picker-models-list") {
        return currentListRows * 34 + 12;
      }
      if (testid === "model-picker-channels-list") {
        return 80;
      }
      return 0;
    },
    configurable: true,
  });
  proto.getBoundingClientRect = function (this: HTMLElement) {
    if (this.tagName === "SECTION" && this.classList.contains("chat")) {
      return makeRect(0, 800, 240, 1680);
    }
    if (this.dataset.testid === "agent-model-picker-trigger") {
      // vh=800, trigger.top=390 -> spaceAbove = 390 - 52 - 8 = 330; spaceBelow = 800 - 416 - 12 - 8 = 364
      return makeRect(390, 26, 1328, 60);
    }
    const listHeight = Math.min(216, currentListRows * 34 + 12);
    const chromeHeight = 147;
    if (this.dataset.testid === "model-picker-card" || this.dataset.testid === "agent-model-picker-popover") {
      return makeRect(0, chromeHeight + listHeight, 1076, 312);
    }
    if (this.dataset.testid === "model-picker-models-list") {
      return makeRect(80, listHeight, 1076, 312);
    }
    if (this.dataset.testid === "model-picker-channels-pane") {
      return makeRect(0, 120, 844, 224);
    }
    if (this.dataset.testid === "model-picker-channels-list") {
      return makeRect(0, 80, 844, 224);
    }
    return makeRect(0, 0, 0, 0);
  };

  try {
    const view = render(
      <section className="chat">
        <AgentModelPicker
          channels={[eightModelChannel, twoModelChannel]}
          sessionId="centered-no-vertical-flip"
          ready={true}
        />
      </section>,
    );

    // 8-model channel desiredHeight = 147 + 216 = 363 > spaceAbove (330), spaceBelow (364) >= 363 -> opens "down"
    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    const popover = await waitFor(() => view.getByTestId("agent-model-picker-popover"));
    assert.equal(popover.getAttribute("data-placement"), "down");

    // Expand channel switcher and click the 2-model channel (desiredHeight = 147 + 80 = 227 <= spaceAbove 330)
    fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
    await waitFor(() => view.getByTestId("model-picker-channel-small-channel"));
    currentListRows = 2;
    fireEvent.click(view.getByTestId("model-picker-channel-small-channel"));
    await waitFor(() => view.getByTestId("model-picker-model-small-1"));
    assert.equal(
      view.getByTestId("agent-model-picker-popover").getAttribute("data-placement"),
      "down",
      "switching from an 8-model channel to a 2-model channel must preserve data-placement='down' without flipping up",
    );
  } finally {
    proto.getBoundingClientRect = originalGetBoundingClientRect;
    if (originalScrollHeightDesc) {
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", originalScrollHeightDesc);
    } else {
      delete (HTMLElement.prototype as unknown as { scrollHeight?: number }).scrollHeight;
    }
    Object.defineProperty(window, "innerWidth", { value: prevInnerWidth, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});
