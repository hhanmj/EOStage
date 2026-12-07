import assert from "node:assert/strict";
import test from "node:test";
import { hydrateAgentSessionBatchIfCurrent, type AgentBatchPage } from "./agentSessionHydration.ts";

const page: AgentBatchPage = {
  rows: [{ item_id: "scene-one" } as any],
  scenes: [{ scene_id: "scene-one" } as any],
  total_count: 1,
};

test("Agent batch hydration is discarded when layers are cleared while getBatchPage is in flight", async () => {
  let current = true;
  let resolvePage!: (value: AgentBatchPage) => void;
  let upserts = 0;
  const pending = hydrateAgentSessionBatchIfCurrent({
    sessionId: "session-one",
    batchId: "batch-one",
    revision: 0,
    resourceId: "science.sentinel-1.standard.v1",
    isCurrent: () => current,
    getBatchPage: () => new Promise((resolve) => { resolvePage = resolve; }),
    upsertBatch: async () => { upserts += 1; },
  });
  current = false;
  resolvePage(page);
  assert.equal(await pending, "stale");
  assert.equal(upserts, 0);
});

test("Agent batch hydration still persists when its generation remains current", async () => {
  let upserts = 0;
  const result = await hydrateAgentSessionBatchIfCurrent({
    sessionId: "session-one",
    batchId: "batch-one",
    revision: 2,
    resourceId: "science.sentinel-1.standard.v1",
    overrideTotalCount: 3,
    isCurrent: () => true,
    getBatchPage: async () => page,
    upsertBatch: async (_sessionId, entry) => {
      upserts += 1;
      assert.equal(entry.totalCount, 3);
      assert.equal(entry.revision, 2);
    },
  });
  assert.equal(result, "hydrated");
  assert.equal(upserts, 1);
});
