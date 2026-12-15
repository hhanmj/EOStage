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
import { act, waitFor } from "@testing-library/react";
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

test("opening the provider pane and hovering providers keeps the anchor while panes hug content", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 700, right: 760, width: 60, height: 26, x: 700, y: 600 },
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
  const modelsPane = () => view.getByTestId("model-picker-models-pane");

  const anchorBefore = verticalAnchor();
  assert.ok(anchorBefore.length > 0, "picker opens with a fixed vertical anchor");
  assert.ok(
    view.getByTestId("model-picker-channels-pane"),
    "the provider list opens with the picker",
  );
  assert.equal(modelsPane().style.height, "", "the models pane must hug its content instead of using a fixed height");
  assert.ok(modelsPane().className.includes("h-auto"));
  assert.ok(modelsPane().className.includes("self-start"));

  assert.equal(verticalAnchor(), anchorBefore, "opening the provider pane must not move the picker vertically");

  const customButton = view.getByTestId("model-picker-channel-custom-provider");
  fireEvent.mouseEnter(customButton);
  assert.equal(verticalAnchor(), anchorBefore, "hovering a provider must not move the picker vertically");
  assert.equal(modelsPane().style.height, "", "hovering a provider must keep the models pane content-sized");
  fireEvent.mouseEnter(view.getByTestId("model-picker-channel-eostage-official"));
  assert.equal(verticalAnchor(), anchorBefore);
  assert.equal(modelsPane().style.height, "");
});

test("one provider and two models produce compact top-aligned panes with no empty void", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 700, right: 760, width: 60, height: 26, x: 700, y: 600 },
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

  const popover = view.getByTestId("agent-model-picker-popover");
  const channelsPane = view.getByTestId("model-picker-channels-pane");
  const modelsPane = view.getByTestId("model-picker-models-pane");
  const channelsList = view.getByTestId("model-picker-channels-list");
  const modelsList = view.getByTestId("model-picker-models-list");

  assert.ok(popover.className.includes("items-start"));
  assert.equal(popover.className.includes("items-stretch"), false);
  for (const pane of [channelsPane, modelsPane]) {
    assert.equal(pane.style.height, "", "neither pane may reserve a fixed-height black void");
    assert.ok(pane.className.includes("h-auto"));
    assert.ok(pane.className.includes("self-start"));
    assert.equal(/\b(?:min-h|h)-\[\d+px\]/.test(pane.className), false);
  }
  assert.ok(channelsList.className.includes("max-h-[300px]"));
  assert.ok(channelsList.className.includes("overflow-y-auto"));
  assert.ok(modelsList.className.includes("max-h-[260px]"));
  assert.ok(modelsList.className.includes("overflow-y-auto"));
  assert.equal(
    modelsList.querySelectorAll("[role='menuitemradio']").length,
    2,
    "both models stay inside the naturally sized list",
  );
  assert.equal(
    channelsPane.lastElementChild,
    view.getByTestId("model-picker-manage-btn").parentElement,
    "the provider footer follows the short provider list directly",
  );
  assert.equal(
    modelsList.nextElementSibling,
    view.getByTestId("reasoning-intensity-slider"),
    "the reasoning footer follows the short model list directly",
  );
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
      parseInt(topView.getByTestId("model-picker-models-pane").style.maxHeight, 10) <= 800 - 104 - 12,
      "the model pane must fit below a trigger near the top edge",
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
      parseInt(bottomView.getByTestId("model-picker-models-pane").style.maxHeight, 10) <= 740 - 52 - 8,
      "the model pane must fit above a trigger near the bottom edge",
    );
  } finally {
    Object.defineProperty(window, "innerHeight", { value: prevInnerHeight, configurable: true });
  }
});

test("the provider badge stays tight to the name and the checkmark follows it without far-right controls", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 700, right: 760, width: 60, height: 26, x: 700, y: 600 },
    { top: 0, bottom: 800, left: 320, right: 1024, width: 704, height: 800, x: 320, y: 0 },
  );
  const view = render(
    <section className="chat">
      <AgentModelPicker channels={[officialLoggedOut, customChannel]} sessionId="badge-adjacency" ready={true} />
    </section>,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-channels-pane"));
  const row = view.getByTestId("model-picker-channel-eostage-official");
  const nameGroup = row.children[1] as HTMLElement;
  const name = nameGroup.children[0] as HTMLElement;
  const badge = nameGroup.children[1] as HTMLElement;
  assert.equal(nameGroup.tagName, "SPAN");
  assert.equal(name.tagName, "SPAN");
  assert.equal(badge.tagName, "SPAN");
  assert.ok(badge.textContent?.includes("官方"), "provider type badge stays on the provider row");
  assert.equal(badge.previousElementSibling, name, "badge is tight to the provider name");
  assert.ok(badge.className.includes("shrink-0"));
  assert.ok(name.className.includes("truncate"), "the provider name truncates inside the tight group");

  const check = row.querySelector("svg.lucide-check");
  assert.ok(check, "the selected provider row carries a checkmark");
  const checkHost = check?.parentElement as HTMLElement | null;
  assert.ok(checkHost, "the checkmark sits directly on the provider row");
  assert.equal(
    checkHost.children[checkHost.children.length - 1],
    check,
    "the checkmark is the trailing control of the row",
  );
  assert.ok(
    !checkHost.className.includes("ml-auto"),
    "the checkmark must sit right after the badge, not be pushed to the far right",
  );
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

test("hovering the provider control opens the provider list without selecting anything", async () => {
  const selections: Array<Record<string, unknown>> = [];
  const view = render(
    <AgentModelPicker
      channels={[officialLoggedOut, customChannel]}
      sessionId="hover-open-list"
      ready={true}
      onChange={(selection) => selections.push(selection)}
    />,
  );

  fireEvent.mouseEnter(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-channels-pane"));
  assert.ok(view.getByTestId("model-picker-models-pane"));
  assert.ok(view.getByTestId("model-picker-channel-eostage-official"));
  assert.ok(view.getByTestId("model-picker-channel-custom-provider"));
  assert.deepEqual(selections, [], "hovering the trigger must preview, never select");

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "clicking still toggles the popover");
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
      if (
        specifier === "react-leaflet" ||
        specifier === "@/components/map/leafletBindings" ||
        specifier.includes("leafletBindings")
      ) {
        return {
          url: new URL("../../../tests/reactLeafletBoundaryStub.tsx", import.meta.url).href,
          shortCircuit: true,
        };
      }
      if (specifier === "leaflet") {
        return {
          url: new URL("../../../tests/leafletBoundaryStub.ts", import.meta.url).href,
          shortCircuit: true,
        };
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx") ||
        url.endsWith("/reactLeafletBoundaryStub.tsx") ||
        url.endsWith("/leafletBoundaryStub.ts")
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

    // In the old conversation, switch to the tokenh provider model.
    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    const tokenhButton = await waitFor(() => view.getByTestId("model-picker-channel-tokenh"));
    fireEvent.click(tokenhButton);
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

    // In the new conversation, switch to a different model.
    fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
    const codexButton = await waitFor(() => view.getByTestId("model-picker-channel-openai-codex-oauth"));
    fireEvent.click(codexButton);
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
      if (
        specifier === "react-leaflet" ||
        specifier === "@/components/map/leafletBindings" ||
        specifier.includes("leafletBindings")
      ) {
        return {
          url: new URL("../../../tests/reactLeafletBoundaryStub.tsx", import.meta.url).href,
          shortCircuit: true,
        };
      }
      if (specifier === "leaflet") {
        return { url: new URL("../../../tests/leafletBoundaryStub.ts", import.meta.url).href, shortCircuit: true };
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx") ||
        url.endsWith("/reactLeafletBoundaryStub.tsx") ||
        url.endsWith("/leafletBoundaryStub.ts")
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
      if (
        specifier === "react-leaflet" ||
        specifier === "@/components/map/leafletBindings" ||
        specifier.includes("leafletBindings")
      ) {
        return {
          url: new URL("../../../tests/reactLeafletBoundaryStub.tsx", import.meta.url).href,
          shortCircuit: true,
        };
      }
      if (specifier === "leaflet") {
        return { url: new URL("../../../tests/leafletBoundaryStub.ts", import.meta.url).href, shortCircuit: true };
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx") ||
        url.endsWith("/reactLeafletBoundaryStub.tsx") ||
        url.endsWith("/leafletBoundaryStub.ts")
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

test("previewing another provider never takes over the reasoning slider or Ctrl+T", async () => {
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
  const officialButton = await waitFor(() => view.getByTestId("model-picker-channel-chan-b"));
  fireEvent.mouseEnter(officialButton);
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

test("a quick Tab away, hover-then-close, Escape, and rapid open/close never leak the popover", async () => {
  const view = render(
    <AgentModelPicker channels={[channelA, channelB]} sessionId="hover-timer" ready={true} />,
  );
  const trigger = view.getByTestId("agent-model-picker-trigger");
  const other = document.createElement("button");
  document.body.appendChild(other);

  // Quick Tab away before the hover timer fires.
  act(() => trigger.focus());
  fireEvent.mouseEnter(trigger);
  act(() => other.focus());
  await new Promise((resolve) => setTimeout(resolve, 320));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "blur must cancel the hover timer");

  // Hover then a closeNonce bump (typing) cancels the pending open.
  fireEvent.mouseEnter(trigger);
  view.rerender(
    <AgentModelPicker channels={[channelA, channelB]} sessionId="hover-timer" ready={true} closeNonce={1} />,
  );
  await new Promise((resolve) => setTimeout(resolve, 320));
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null, "closeNonce must cancel the hover timer");

  // Escape closes an open picker and a later hover stays closed.
  fireEvent.mouseEnter(trigger);
  await new Promise((resolve) => setTimeout(resolve, 320));
  assert.ok(view.getByTestId("agent-model-picker-popover"));
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  // A fresh hover after Escape legitimately opens again; Escape closes it.
  fireEvent.mouseEnter(trigger);
  await new Promise((resolve) => setTimeout(resolve, 320));
  assert.ok(view.getByTestId("agent-model-picker-popover"), "a fresh hover opens the picker");
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);

  // Rapid open/close does not leave a stale menu.
  fireEvent.click(trigger);
  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.click(trigger);
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(view.queryByTestId("agent-model-picker-popover"), null);
  other.remove();
});

test("a narrow right-side chat pane keeps the picker inside the viewport", async () => {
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
  const channelsPane = view.getByTestId("model-picker-channels-pane");
  const modelsPane = view.getByTestId("model-picker-models-pane");
  // Assert the actual inline pane widths (jsdom measures zero rects).
  const channelsWidth = parseInt(channelsPane.style.width, 10);
  const modelsWidth = parseInt(modelsPane.style.width, 10);
  const gap = channelsPane.nextElementSibling ? 8 : 0;
  assert.ok(left >= 640 + 8, `picker must stay right of the chat pane edge, got left=${left}`);
  assert.ok(
    left + channelsWidth + gap + modelsWidth <= 1024 - 12,
    `picker must fit inside the viewport (left=${left}, channels=${channelsWidth}, models=${modelsWidth})`,
  );
  assert.ok(channelsWidth >= 140 && modelsWidth >= 180, "both panes keep usable widths");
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
  const channelsPane = view.getByTestId("model-picker-channels-pane");
  const modelsPane = view.getByTestId("model-picker-models-pane");
  const channelsWidth = parseInt(channelsPane.style.width, 10);
  const modelsWidth = parseInt(modelsPane.style.width, 10);
  const gap = channelsPane.nextElementSibling ? 8 : 0;
  // The chat pane cannot hold the picker: position viewport-bound (shifted
  // left into the viewport) with the full pane widths, never overflowing.
  assert.ok(left < 800 + 8, `picker must shift viewport-bound, got left=${left}`);
  assert.ok(left >= 12, `picker must stay inside the viewport, got left=${left}`);
  assert.ok(
    left + channelsWidth + gap + modelsWidth <= 1024 - 12,
    `picker must fit inside the viewport (left=${left}, channels=${channelsWidth}, models=${modelsWidth})`,
  );
  assert.ok(modelsWidth >= 280, `the model pane keeps its full width, got ${modelsWidth}`);
});

test("collapsing the provider pane gives the model pane the full width", async () => {
  mockPickerLayout(
    { top: 600, bottom: 626, left: 700, right: 760, width: 60, height: 26, x: 700, y: 600 },
    { top: 0, bottom: 800, left: 320, right: 1024, width: 704, height: 800, x: 320, y: 0 },
  );
  const view = render(
    <section className="chat">
      <AgentModelPicker channels={[channelA, channelB]} sessionId="collapse-width" ready={true} />
    </section>,
  );
  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  const channelsPane = await waitFor(() => view.getByTestId("model-picker-channels-pane"));
  const modelsPane = view.getByTestId("model-picker-models-pane");
  const splitChannels = parseInt(channelsPane.style.width, 10);
  const splitModels = parseInt(modelsPane.style.width, 10);
  assert.ok(splitChannels >= 140 && splitModels >= 180, "both panes keep usable widths while open");

  // Collapse: the model pane must take the full available width, not the
  // width left after subtracting the hidden provider pane.
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const collapsedModels = await waitFor(() =>
    parseInt(view.getByTestId("model-picker-models-pane").style.width, 10),
  );
  assert.ok(
    collapsedModels >= 280 && collapsedModels > splitModels,
    `collapsing must give the model pane its full width (split=${splitModels}, collapsed=${collapsedModels})`,
  );
  assert.equal(view.queryByTestId("model-picker-channels-pane"), null);

  // Expand again restores the split widths.
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  const expandedModels = await waitFor(() =>
    parseInt(view.getByTestId("model-picker-models-pane").style.width, 10),
  );
  assert.ok(expandedModels < collapsedModels, "expanding restores the split model pane width");
  assert.ok(view.getByTestId("model-picker-channels-pane"));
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
      if (
        specifier === "react-leaflet" ||
        specifier === "@/components/map/leafletBindings" ||
        specifier.includes("leafletBindings")
      ) {
        return {
          url: new URL("../../../tests/reactLeafletBoundaryStub.tsx", import.meta.url).href,
          shortCircuit: true,
        };
      }
      if (specifier === "leaflet") {
        return { url: new URL("../../../tests/leafletBoundaryStub.ts", import.meta.url).href, shortCircuit: true };
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (
        url.endsWith("/DesktopAgentWorkbench.tsx") ||
        url.endsWith("/WorkbenchMap.tsx") ||
        url.endsWith("/reactLeafletBoundaryStub.tsx") ||
        url.endsWith("/leafletBoundaryStub.ts")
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
