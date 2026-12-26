import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "../../../i18n/index.ts";
import { resetWorkspaceComputeMockState } from "../../../lib/workspaceComputeBridge.ts";
import { AgentComposerEyebrow } from "./AgentComposerEyebrow.tsx";
import { AgentContextHud } from "../AgentContextHud.tsx";
import type { CompactionStatusEvent, SteerItem } from "../../../shell/api/workspaceComputeTypes.ts";

test.afterEach(() => {
  cleanup();
  resetWorkspaceComputeMockState();
});

test("AgentComposerEyebrow exposes all 3 steer channels (steer/aside/follow_up), withdraws, and clears", async () => {
  const enqueued: Array<{ channel: string; text: string }> = [];
  const withdrawn: string[] = [];
  let cleared = false;

  const steerItems: SteerItem[] = [
    {
      steer_id: "st-1",
      channel: "steer",
      text: "Focus on Sentinel-1 ascending track",
      enqueued_at_ms: 1700000000000,
    },
  ];

  const { getByTestId } = render(
    <I18nProvider>
      <AgentComposerEyebrow
        hasBoundAoi={false}
        onOpenMap={() => {}}
        scenesCount={0}
        checkedCount={0}
        onOpenResults={() => {}}
        activeTaskCount={0}
        completedTaskCount={0}
        onOpenTasks={() => {}}
        queuedMessages={[]}
        onSteerQueued={() => {}}
        onEditQueued={() => {}}
        onRemoveQueued={() => {}}
        isRunning={true}
        steerQueue={steerItems}
        onEnqueueSteer={async (channel, text) => {
          enqueued.push({ channel, text });
        }}
        onWithdrawSteer={async (steerId) => {
          withdrawn.push(steerId);
        }}
        onClearSteerQueue={async () => {
          cleared = true;
        }}
      />
    </I18nProvider>,
  );

  assert.ok(getByTestId("agent-steer-queue-bar"));
  assert.ok(getByTestId("agent-steer-queued-count"));
  assert.ok(getByTestId("btn-steer-channel-steer"));
  assert.ok(getByTestId("btn-steer-channel-aside"));
  assert.ok(getByTestId("btn-steer-channel-follow_up"));

  // Direct select aside channel
  fireEvent.click(getByTestId("btn-steer-channel-aside"));
  fireEvent.change(getByTestId("input-steer-queue"), {
    target: { value: "Keep EPSG:32648 projection" },
  });
  fireEvent.click(getByTestId("btn-submit-steer-queue"));

  await waitFor(() => {
    assert.equal(enqueued.length, 1);
    assert.equal(enqueued[0].channel, "aside");
    assert.equal(enqueued[0].text, "Keep EPSG:32648 projection");
  });

  // Cycle from aside -> follow_up via toggle button
  fireEvent.click(getByTestId("btn-toggle-steer-channel"));
  fireEvent.change(getByTestId("input-steer-queue"), {
    target: { value: "Export GeoTIFF after masking" },
  });
  fireEvent.click(getByTestId("btn-submit-steer-queue"));

  await waitFor(() => {
    assert.equal(enqueued.length, 2);
    assert.equal(enqueued[1].channel, "follow_up");
    assert.equal(enqueued[1].text, "Export GeoTIFF after masking");
  });

  fireEvent.click(getByTestId("btn-withdraw-steer-st-1"));
  assert.deepEqual(withdrawn, ["st-1"]);

  fireEvent.click(getByTestId("btn-clear-steer-queue"));
  assert.equal(cleared, true);
});

test("AgentContextHud displays compaction details and supports Pinned Session Constraints per sessionId", async () => {
  const compaction: CompactionStatusEvent = {
    phase: "completed",
    before_tokens: 88000,
    after_tokens: 21000,
    compacted_turns: 6,
    preserved_aoi: true,
    preserved_constraints_count: 2,
    preserved_mounts_count: 1,
    error_code: null,
  };

  const { getByTestId, queryAllByTestId, rerender } = render(
    <I18nProvider>
      <AgentContextHud sessionId="sess-1" compactionStatus={compaction} />
    </I18nProvider>,
  );

  const indicator = getByTestId("agent-compaction-indicator");
  assert.ok(indicator);
  fireEvent.click(indicator);

  await waitFor(() => {
    const details = getByTestId("agent-compaction-details");
    assert.ok(details.textContent?.includes("6"));
    assert.ok(getByTestId("agent-pinned-constraints-section"));
  });

  fireEvent.change(getByTestId("input-pinned-constraint"), {
    target: { value: "Preserve nodata=-9999 on all GeoTIFF exports" },
  });
  fireEvent.click(getByTestId("btn-add-pinned-constraint"));

  await waitFor(() => {
    const items = queryAllByTestId("agent-pinned-constraint-item");
    assert.equal(items.length, 1);
    assert.ok(items[0].textContent?.includes("Preserve nodata=-9999"));
  });

  // Switching sessionId must isolate constraints
  rerender(
    <I18nProvider>
      <AgentContextHud sessionId="sess-2" compactionStatus={compaction} />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.equal(queryAllByTestId("agent-pinned-constraint-item").length, 0);
  });
});
