import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "../../../i18n/index.ts";
import { AgentComposerEyebrow } from "./AgentComposerEyebrow.tsx";
import { AgentContextHud } from "../AgentContextHud.tsx";
import type { CompactionStatusEvent, SteerItem } from "../../../shell/api/workspaceComputeTypes.ts";

test.afterEach(() => {
  cleanup();
});

test("AgentComposerEyebrow queues mid-turn steer, toggles channel, withdraws, and clears", async () => {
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

  fireEvent.click(getByTestId("btn-toggle-steer-channel"));
  fireEvent.change(getByTestId("input-steer-queue"), {
    target: { value: "Export GeoTIFF after masking" },
  });
  fireEvent.click(getByTestId("btn-submit-steer-queue"));

  await waitFor(() => {
    assert.equal(enqueued.length, 1);
    assert.equal(enqueued[0].channel, "follow_up");
    assert.equal(enqueued[0].text, "Export GeoTIFF after masking");
  });

  fireEvent.click(getByTestId("btn-withdraw-steer-st-1"));
  assert.deepEqual(withdrawn, ["st-1"]);

  fireEvent.click(getByTestId("btn-clear-steer-queue"));
  assert.equal(cleared, true);
});

test("AgentContextHud displays compact pinned-context compaction indicator and preservation details", async () => {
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

  const { getByTestId } = render(
    <I18nProvider>
      <AgentContextHud compactionStatus={compaction} />
    </I18nProvider>,
  );

  const indicator = getByTestId("agent-compaction-indicator");
  assert.ok(indicator);
  fireEvent.click(indicator);

  await waitFor(() => {
    const details = getByTestId("agent-compaction-details");
    assert.ok(details.textContent?.includes("6"));
  });
});
