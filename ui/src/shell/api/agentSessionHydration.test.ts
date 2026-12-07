import assert from "node:assert/strict";
import test from "node:test";
import {
  createSessionClearGenerations,
  hydrateAgentSessionBatchIfCurrent,
  type AgentBatchPage,
} from "./agentSessionHydration.ts";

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

test("switching from session A to B while A hydration is in flight still persists A without mutating B display state", async () => {
  const clearGenerations = createSessionClearGenerations();
  let activeSessionId = "session-a";
  let displayedWorkspace: { sessionId: string; batchId: string } | null = {
    sessionId: "session-a",
    batchId: "old-a",
  };
  const persistedBySession = new Map<string, { sessionId: string; batchId: string; totalCount: number }>();
  let resolvePageA!: (value: AgentBatchPage) => void;

  const genA = clearGenerations.current("session-a");
  const pendingA = hydrateAgentSessionBatchIfCurrent({
    sessionId: "session-a",
    batchId: "batch-a-new",
    revision: 1,
    resourceId: "science.sentinel-1.standard.v1",
    isCurrent: () => clearGenerations.current("session-a") === genA,
    isActiveSession: () => activeSessionId === "session-a",
    getBatchPage: () => new Promise((resolve) => { resolvePageA = resolve; }),
    upsertBatch: async (sid, entry) => {
      const saved = { sessionId: sid, batchId: entry.batchId, totalCount: entry.totalCount };
      persistedBySession.set(sid, saved);
      return saved;
    },
    onActiveSessionHydrated: (saved) => {
      displayedWorkspace = saved;
    },
  });

  // Switch to session B and even clear session B; session A is NOT cleared.
  activeSessionId = "session-b";
  displayedWorkspace = { sessionId: "session-b", batchId: "batch-b" };
  clearGenerations.bump("session-b");

  resolvePageA(page);
  assert.equal(await pendingA, "hydrated");
  assert.deepEqual(persistedBySession.get("session-a"), {
    sessionId: "session-a",
    batchId: "batch-a-new",
    totalCount: 1,
  });
  assert.deepEqual(displayedWorkspace, {
    sessionId: "session-b",
    batchId: "batch-b",
  });
});

test("explicitly clearing session A while A hydration is in flight discards persistence even after switching to B", async () => {
  const clearGenerations = createSessionClearGenerations();
  let activeSessionId = "session-a";
  const persistedBySession = new Map<string, unknown>();
  let uiUpdates = 0;
  let resolvePageA!: (value: AgentBatchPage) => void;

  const genA = clearGenerations.current("session-a");
  const pendingA = hydrateAgentSessionBatchIfCurrent({
    sessionId: "session-a",
    batchId: "batch-a-cleared",
    revision: 1,
    resourceId: "science.sentinel-1.standard.v1",
    isCurrent: () => clearGenerations.current("session-a") === genA,
    isActiveSession: () => activeSessionId === "session-a",
    getBatchPage: () => new Promise((resolve) => { resolvePageA = resolve; }),
    upsertBatch: async (sid, entry) => {
      persistedBySession.set(sid, entry);
      return entry;
    },
    onActiveSessionHydrated: () => {
      uiUpdates += 1;
    },
  });

  clearGenerations.bump("session-a");
  activeSessionId = "session-b";

  resolvePageA(page);
  assert.equal(await pendingA, "stale");
  assert.equal(persistedBySession.size, 0);
  assert.equal(uiUpdates, 0);
});
