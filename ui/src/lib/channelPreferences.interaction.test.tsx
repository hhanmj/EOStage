import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import {
  CHANNEL_PREFERENCES_CHANGED_EVENT,
  loadAllDisabledModelKeys,
  loadDisabledProviders,
  persistModelEnabled,
  persistProviderEnabled,
} from "./channelPreferences.ts";
import { notifyChannelsChanged, subscribeChannelsChanged } from "@/shell/api/agentChannelsEvents";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "./desktopShellBridge.ts";
import type { DesktopShellBridge } from "./desktopShellBridge.ts";
import type { AgentDisabledItems } from "@/shell/api/agentBridgeTypes";

test("provider and model persistence notify channel listeners only after backend sync completes", async () => {
  window.localStorage.clear();
  const pendingSets: Array<{
    items: AgentDisabledItems;
    resolve: (items: AgentDisabledItems) => void;
  }> = [];
  const preferencesEvents: number[] = [];
  let channelEvents = 0;
  const onPreferences = () => preferencesEvents.push(Date.now());
  const unsubscribeChannels = subscribeChannelsChanged(() => { channelEvents += 1; });
  window.addEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, onPreferences);
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      disabledItemsSet: async (items: AgentDisabledItems) => await new Promise((resolve) => {
        pendingSets.push({ items, resolve });
      }),
    },
  } as unknown as DesktopShellBridge);

  try {
    const providerPromise = persistProviderEnabled("custom", false);
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(pendingSets.length, 1);
    assert.equal(preferencesEvents.length, 1);
    assert.equal(channelEvents, 0, "channel refresh must wait for the backend write");
    assert.deepEqual(pendingSets[0].items.disabled_providers, ["custom"]);
    pendingSets[0].resolve(pendingSets[0].items);
    await providerPromise;
    assert.equal(channelEvents, 1);

    const modelPromise = persistModelEnabled("custom", "demo", false);
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(pendingSets.length, 2);
    assert.equal(channelEvents, 1);
    assert.deepEqual(pendingSets[1].items.disabled_models, ["custom::demo"]);
    pendingSets[1].resolve(pendingSets[1].items);
    await modelPromise;
    assert.equal(channelEvents, 2);
    assert.equal(loadDisabledProviders().custom, true);
    assert.deepEqual(loadAllDisabledModelKeys(), ["custom::demo"]);

    channelEvents = 0;
    notifyChannelsChanged();
    assert.equal(channelEvents, 1);
  } finally {
    unsubscribeChannels();
    window.removeEventListener(CHANNEL_PREFERENCES_CHANGED_EVENT, onPreferences);
    clearTestDesktopShellBridge();
    window.localStorage.clear();
  }
});
