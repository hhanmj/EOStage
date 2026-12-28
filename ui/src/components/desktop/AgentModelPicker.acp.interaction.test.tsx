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
