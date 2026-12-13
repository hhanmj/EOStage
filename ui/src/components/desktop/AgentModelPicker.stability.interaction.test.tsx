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
import type { DesktopAgentBridge } from "@/shell/api/agentBridgeTypes";
import type { AgentChannelView } from "@/lib/generated/v3-contracts";
import { I18nProvider } from "@/i18n";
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

test("opening the provider pane and hovering providers never moves the picker vertically", async () => {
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
  const modelsPaneHeight = () => view.getByTestId("model-picker-models-pane").style.height;

  const anchorBefore = verticalAnchor();
  const heightBefore = modelsPaneHeight();
  assert.ok(anchorBefore.length > 0, "picker opens with a fixed vertical anchor");
  assert.ok(
    view.getByTestId("model-picker-channels-pane"),
    "the provider list opens with the picker",
  );

  assert.equal(verticalAnchor(), anchorBefore, "opening the provider pane must not move the picker vertically");
  assert.equal(modelsPaneHeight(), heightBefore, "provider pane must keep a stable pane height");

  const customButton = view.getByTestId("model-picker-channel-custom-provider");
  fireEvent.mouseEnter(customButton);
  assert.equal(verticalAnchor(), anchorBefore, "hovering a provider must not move the picker vertically");
  assert.equal(modelsPaneHeight(), heightBefore, "hovering a provider must not resize the models pane");
  fireEvent.mouseEnter(view.getByTestId("model-picker-channel-eostage-official"));
  assert.equal(verticalAnchor(), anchorBefore);
  assert.equal(modelsPaneHeight(), heightBefore);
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
