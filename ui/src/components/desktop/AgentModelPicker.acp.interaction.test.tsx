import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import type { AgentChannelView } from "@/lib/generated/v3-contracts";
import type { AcpPickerAdapterItem } from "@/lib/acpConfig";
import { AgentModelPicker } from "./AgentModelPicker";

const officialChannel: AgentChannelView = {
  id: "eostage-official",
  protocol: "chat_completions",
  base_url: "https://api.eostage.org/eostage/v1",
  model: "eo-model",
  models: [{ id: "eo-model", name: "EO Model", input_types: ["text"], reasoning_levels: [] }],
  key_ready: true,
  is_default: true,
};

const geminiAcp: AcpPickerAdapterItem = {
  channelId: "acp:gemini_cli",
  adapterId: "gemini_cli",
  displayName: "Gemini CLI",
  status: "ready",
  protocolVersion: 1,
  executable: "/opt/homebrew/bin/gemini",
  args: ["--acp"],
  enabled: true,
};

test.afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

test("AgentModelPicker keeps top-aligned dual-card geometry while grouping local ACP adapters", async () => {
  let pickedAcp: AcpPickerAdapterItem | null = null;
  const view = render(
    <AgentModelPicker
      channels={[officialChannel]}
      acpAdapters={[geminiAcp]}
      sessionId="acp-picker-test"
      ready={true}
      onAcpAdapterSelect={(adapter) => {
        pickedAcp = adapter;
      }}
    />,
  );

  fireEvent.click(view.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => view.getByTestId("model-picker-active-channel-header"));
  fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
  await waitFor(() => view.getByTestId("model-picker-acp-group"));

  const wrapper = view.getByTestId("model-picker-channels-wrapper");
  assert.ok(wrapper.className.includes("top-0"), "left card wrapper must stay top-aligned");
  assert.ok(wrapper.className.includes("right-full"));
  assert.ok(wrapper.className.includes("pr-2"), "hover bridge must stay intact");

  const channelsList = view.getByTestId("model-picker-channels-list");
  assert.ok(channelsList.className.includes("eo-visible-scrollbar"));
  assert.ok(view.getByTestId("model-picker-native-group-header"));
  assert.ok(view.getByTestId("model-picker-acp-group-header"));

  fireEvent.click(view.getByTestId("model-picker-acp-channel-acp:gemini_cli"));
  assert.equal(pickedAcp?.adapterId, "gemini_cli");
});

test("AgentModelPicker renders ACP detail pane when an ACP adapter is selected and configure link when none exist", async () => {
  let wentToSettings = false;
  const emptyAcpView = render(
    <AgentModelPicker
      channels={[officialChannel]}
      acpAdapters={[]}
      sessionId="acp-empty-test"
      ready={true}
      onGoSettings={() => {
        wentToSettings = true;
      }}
    />,
  );
  fireEvent.click(emptyAcpView.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => emptyAcpView.getByTestId("model-picker-active-channel-header"));
  fireEvent.click(emptyAcpView.getByTestId("model-picker-active-channel-header"));
  const configureBtn = await waitFor(() => emptyAcpView.getByTestId("model-picker-configure-acp-btn"));
  fireEvent.click(configureBtn);
  assert.equal(wentToSettings, true);
  cleanup();

  const selectedView = render(
    <AgentModelPicker
      channels={[officialChannel]}
      acpAdapters={[geminiAcp]}
      selectedAcpAdapter={geminiAcp}
      sessionId="acp-selected-test"
      ready={true}
    />,
  );
  assert.equal(selectedView.getByTestId("agent-model-picker-label").textContent, "Gemini CLI");
  fireEvent.click(selectedView.getByTestId("agent-model-picker-trigger"));
  await waitFor(() => selectedView.getByTestId("model-picker-acp-detail-pane"));
});

test("[E2E Visual P1 #1] AgentModelPicker suppresses official Free badge and sets ACP title when local ACP adapter is selected", () => {
  const freeOfficialChannel: AgentChannelView = {
    id: "eostage-official",
    protocol: "chat_completions",
    base_url: "https://api.eostage.org/eostage/v1",
    model: "eo-free-model",
    models: [
      {
        id: "eo-free-model",
        name: "EO Free Model",
        input_types: ["text"],
        reasoning_levels: [],
        is_free: true,
      },
    ],
    key_ready: true,
    is_default: true,
  };
  const codexAcp: AcpPickerAdapterItem = {
    channelId: "acp:codex_cli",
    adapterId: "codex_cli",
    displayName: "Codex CLI",
    status: "ready",
    protocolVersion: 1,
    executable: "/opt/homebrew/bin/codex-acp",
    args: [],
    enabled: true,
  };

  const view = render(
    <AgentModelPicker
      channels={[freeOfficialChannel]}
      acpAdapters={[codexAcp]}
      selectedAcpAdapter={codexAcp}
      sessionId="acp-suppress-free-test"
      ready={true}
    />,
  );

  const trigger = view.getByTestId("agent-model-picker-trigger");
  assert.equal(view.getByTestId("agent-model-picker-label").textContent, "Codex CLI");
  assert.equal(view.queryByTestId("agent-model-picker-free-badge"), null, "official Free badge must be hidden when ACP adapter is active");
  assert.equal(trigger.textContent?.includes("Free"), false, "trigger pill must never display Free for local ACP adapter");
  assert.equal(view.getByTestId("agent-model-picker-acp-badge").textContent, "ACP");

  const title = trigger.getAttribute("title") ?? "";
  assert.ok(title.includes("Codex CLI"), `expected ACP adapter name in title, got ${title}`);
  assert.ok(title.includes("ACP"), `expected ACP label in title, got ${title}`);
  assert.equal(title.includes("eo-free-model"), false, `title must not leak native model id, got ${title}`);
});

test("AgentConfirmCard renders generic ACP permission copy and transitions on progress_card resolution", async () => {
  const { AgentConfirmCard } = await import("./AgentConfirmCard");
  const {
    buildAcpPermissionResolutionProgressEvent,
    normalizeAcpPermissionRequestToConfirmCard,
  } = await import("@/shell/api/acpEventBridge");

  const confirmEv = normalizeAcpPermissionRequestToConfirmCard(
    {
      sessionId: "acp-sess-ui",
      requestId: "req-1",
      source: "mcp",
      title: "Execute Python script",
      riskLevel: "high",
      summary: "Run NDVI computation in workspace",
      toolName: "eostage_code_runner_run",
      options: [
        { optionId: "allow-1", name: "Allow once", kind: "allow_once" },
        { optionId: "reject-1", name: "Reject", kind: "reject_once" },
      ],
    },
    "acp-run-ui",
    1,
  );
  const confirmItem = {
    seq: confirmEv.seq,
    ...(confirmEv.payload as Record<string, unknown>),
  } as any;

  let approvedPlanId: string | null = null;
  const view = render(
    <AgentConfirmCard
      item={confirmItem}
      onApprove={(planId) => {
        approvedPlanId = planId;
      }}
    />,
  );

  const card = view.getByTestId("eo-confirm-card");
  assert.ok(card.textContent?.includes("Execute Python script"));
  assert.ok(card.textContent?.includes("Run NDVI computation in workspace"));
  assert.equal(card.textContent?.includes("下载目录"), false);
  assert.equal(card.textContent?.includes("预计大小"), false);

  const approveBtn = Array.from(card.querySelectorAll("button")).find((b) =>
    b.textContent?.includes("批准执行"),
  );
  assert.ok(approveBtn, "ACP confirm card should render generic approve button");
  assert.equal(approveBtn.disabled, false);
  fireEvent.click(approveBtn);
  assert.equal(approvedPlanId, "acp-perm:acp-sess-ui:req-1");

  const approvedProgress = buildAcpPermissionResolutionProgressEvent(
    confirmItem.plan_id,
    "acp-run-ui",
    "approved",
    2,
  );
  view.rerender(
    <AgentConfirmCard
      item={confirmItem}
      subsequentProgress={{ seq: approvedProgress.seq, ...(approvedProgress.payload as any) }}
    />,
  );
  assert.ok(view.getByTestId("agent-confirm-approved-badge"));
});

test("[P2-R2-1] AgentModelPicker clamps left channels pane maxHeight to viewport bottom when side === 'up' with short ACP detail pane", async () => {
  const origInnerWidth = window.innerWidth;
  const origInnerHeight = window.innerHeight;
  Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: 800, configurable: true });

  try {
    const view = render(
      <AgentModelPicker
        channels={[officialChannel]}
        acpAdapters={[geminiAcp]}
        selectedAcpAdapter={geminiAcp}
        sessionId="acp-up-clamp-test"
        ready={true}
      />,
    );

    const trigger = view.getByTestId("agent-model-picker-trigger");
    trigger.getBoundingClientRect = () =>
      ({
        top: 750,
        bottom: 778,
        left: 900,
        right: 1080,
        width: 180,
        height: 28,
        x: 900,
        y: 750,
        toJSON: () => ({}),
      }) as DOMRect;

    fireEvent.click(trigger);
    const card = await waitFor(() => view.getByTestId("model-picker-card"));
    await waitFor(() => view.getByTestId("model-picker-acp-detail-pane"));

    // Simulate a short ACP detail card anchored above the trigger near viewport bottom (top = 616, height = 126)
    const modelsTop = 616;
    card.getBoundingClientRect = () =>
      ({
        top: modelsTop,
        bottom: 742,
        left: 768,
        right: 1080,
        width: 312,
        height: 126,
        x: 768,
        y: modelsTop,
        toJSON: () => ({}),
      }) as DOMRect;

    fireEvent.click(view.getByTestId("model-picker-active-channel-header"));
    const channelsWrapper = await waitFor(() => view.getByTestId("model-picker-channels-wrapper"));
    const channelsPane = await waitFor(() => view.getByTestId("model-picker-channels-pane"));

    assert.ok(channelsWrapper.className.includes("top-0"), "left card must stay top-aligned with right card");
    const parsedMaxHeight = Number.parseFloat(channelsPane.style.maxHeight);
    assert.ok(Number.isFinite(parsedMaxHeight) && parsedMaxHeight > 0, `expected positive maxHeight, got ${channelsPane.style.maxHeight}`);
    const safeMargin = 12;
    assert.ok(
      modelsTop + parsedMaxHeight <= 800 - safeMargin,
      `left card bottom (${modelsTop + parsedMaxHeight}) must not exceed viewport bottom minus safeMargin (${800 - safeMargin})`,
    );
  } finally {
    Object.defineProperty(window, "innerWidth", { value: origInnerWidth, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: origInnerHeight, configurable: true });
  }
});
