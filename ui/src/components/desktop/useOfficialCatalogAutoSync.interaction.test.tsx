import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { __setEOStageAccountTestAdapter } from "@/shell/api/eostageAccount";
import { subscribeChannelsChanged } from "@/shell/api/agentChannelsEvents";
import { useOfficialCatalogAutoSync } from "./useOfficialCatalogAutoSync";

test.afterEach(() => {
  cleanup();
  __setEOStageAccountTestAdapter(null);
  window.localStorage.clear();
});

test("failed startup catalog sync stays retryable and the next public sync succeeds without login", async () => {
  let syncRequests = 0;
  let channelEvents = 0;
  let releaseFirst: (() => void) | undefined;
  __setEOStageAccountTestAdapter({
    status: async () => {
      throw new Error("offline account status must not gate public catalog sync");
    },
    syncModels: async () => {
      syncRequests += 1;
      if (syncRequests === 1) {
        await new Promise<void>((resolve) => {
          releaseFirst = resolve;
        });
        throw new Error("offline");
      }
      return [{ id: "free-model", is_free: true }];
    },
  });
  const unsubscribe = subscribeChannelsChanged(() => {
    channelEvents += 1;
  });

  function Harness() {
    const { sync, syncing } = useOfficialCatalogAutoSync();
    return (
      <>
        <button data-testid="startup-sync" onClick={() => void sync().catch(() => {})}>
          startup
        </button>
        <button data-testid="retry-sync" onClick={() => void sync().catch(() => {})}>
          retry
        </button>
        <span data-testid="sync-state">{syncing ? "syncing" : "idle"}</span>
      </>
    );
  }

  try {
    const view = render(<Harness />);
    fireEvent.click(view.getByTestId("startup-sync"));
    await waitFor(() => assert.equal(syncRequests, 1));
    assert.equal(view.getByTestId("sync-state").textContent, "syncing");
    fireEvent.click(view.getByTestId("retry-sync"));
    assert.equal(syncRequests, 1, "an in-flight request is shared, not latched as success");
    releaseFirst?.();
    await waitFor(() => assert.equal(view.getByTestId("sync-state").textContent, "idle"));
    assert.equal(channelEvents, 0, "failed sync must not announce a refreshed catalog");

    fireEvent.click(view.getByTestId("retry-sync"));
    await waitFor(() => assert.equal(syncRequests, 2));
    await waitFor(() => assert.equal(channelEvents, 1));
    fireEvent.click(view.getByTestId("retry-sync"));
    assert.equal(syncRequests, 2, "successful sync remains latched against duplicate requests");
  } finally {
    releaseFirst?.();
    unsubscribe();
  }
});
