import assert from "node:assert/strict";
import test from "node:test";
import {
  ThreadStateLedger,
  applyCacheMetadata,
  decideSnapshotApplication,
  reconcileStreamEventsWithLedger,
  type LedgerMessageRecord,
  type SessionThreadState,
  type VanishRecoveryReport,
} from "./threadStateLedger.ts";

function makeMsg(
  id: string,
  sessionId = "s1",
  overrides: Partial<LedgerMessageRecord> = {}
): LedgerMessageRecord {
  return {
    id,
    sessionId,
    role: "assistant",
    payload: { text: id },
    ...overrides,
  };
}

function makeThread(
  sessionId: string,
  messages: LedgerMessageRecord[],
  overrides: Partial<SessionThreadState> = {}
): SessionThreadState {
  return {
    sessionId,
    isGenerating: false,
    lastSeq: messages.length,
    truncateEpoch: 0,
    abortGeneration: 0,
    activeRunId: null,
    messages,
    ...overrides,
  };
}

test("T01: metadata patch updating isGenerating never mutates live messages", () => {
  const liveMsg = makeMsg("m1", "s1", { role: "user", payload: { text: "hello" } });
  const prev = makeThread("s1", [liveMsg], { isGenerating: false });
  const decision = decideSnapshotApplication(
    prev,
    makeThread("s1", [], { isGenerating: true }),
    undefined,
    100,
    { isGenuineFetch: false }
  );
  assert.equal(decision, "cache-metadata");
  const patched = applyCacheMetadata(prev, { isGenerating: true, title: "Updated" });
  assert.equal(patched.isGenerating, true);
  assert.equal(patched.title, "Updated");
  assert.deepEqual(patched.messages, [liveMsg]);
});

test("T02: stale non-fetch snapshot without live state is blocked", () => {
  const decision = decideSnapshotApplication(
    makeThread("s1", []),
    makeThread("s1", [makeMsg("old-1")]),
    undefined,
    100,
    { isGenuineFetch: false, isNewChatHandshake: false }
  );
  assert.equal(decision, "block");
});

test("T03: initial empty state accepts first genuine fetch snapshot", () => {
  const ledger = new ThreadStateLedger(() => 1000);
  const snap = makeThread("s1", [makeMsg("m1", "s1", { seq: 1 })], {
    __fetchRequestedAt: 500,
  });
  assert.equal(decideSnapshotApplication(null, snap, 500, 100), "reconcile");
  const res = ledger.reconcileSnapshot(null, snap, {
    requestedAt: 500,
    entryFenceMs: 100,
  });
  assert.equal(res.blocked, false);
  assert.equal(res.thread.messages.length, 1);
  assert.equal(res.thread.messages[0].id, "m1");
});

test("T04: rejects fetchRequestedAt <= entryFenceMs", () => {
  const prev = makeThread("s1", [makeMsg("m1")]);
  const snap = makeThread("s1", [makeMsg("m2")], { __fetchRequestedAt: 200 });
  assert.equal(decideSnapshotApplication(prev, snap, 200, 200), "block");
  assert.equal(decideSnapshotApplication(prev, snap, 199, 200), "block");

  const ledger = new ThreadStateLedger(() => 500);
  const res = ledger.reconcileSnapshot(prev, snap, {
    requestedAt: 190,
    entryFenceMs: 200,
  });
  assert.equal(res.blocked, true);
  assert.equal(res.thread.messages[0].id, "m1");
});

test("T05: rejects mismatched sessionId snapshot in decideSnapshotApplication", () => {
  const prev = makeThread("s1", [makeMsg("m1", "s1")]);
  const other = makeThread("s2", [makeMsg("m2", "s2")], { __fetchRequestedAt: 500 });
  assert.equal(decideSnapshotApplication(prev, other, 500, 100), "block");
});

test("T06: previously applied fetchStamp downgrades to cache-metadata", () => {
  const prev = makeThread("s1", [makeMsg("m1")]);
  const snap = makeThread("s1", [makeMsg("m1")], { __fetchRequestedAt: 500 });
  assert.equal(
    decideSnapshotApplication(prev, snap, 500, 100, { lastAppliedFetchStamp: 500 }),
    "cache-metadata"
  );
  assert.equal(
    decideSnapshotApplication(prev, snap, 450, 100, { lastAppliedFetchStamp: 500 }),
    "cache-metadata"
  );
});

test("T07-T10: new-chat handshake exemption is one-shot and isolated per session", () => {
  const ledger = new ThreadStateLedger(() => 1000);
  assert.equal(ledger.claimNewChatHandshake("new-a"), true);
  assert.equal(ledger.claimNewChatHandshake("new-a"), false);
  assert.equal(ledger.claimNewChatHandshake("new-b"), true);

  const decision = decideSnapshotApplication(
    makeThread("new-a", []),
    makeThread("new-a", []),
    undefined,
    100,
    { isGenuineFetch: false, isNewChatHandshake: true }
  );
  assert.equal(decision, "cache-metadata");

  // Real message arrival releases handshake for session c
  ledger.reconcileSnapshot(
    null,
    makeThread("new-c", [makeMsg("real-1", "new-c")], { __fetchRequestedAt: 300 }),
    { requestedAt: 300, entryFenceMs: 100 }
  );
  assert.equal(ledger.claimNewChatHandshake("new-c"), false);
});

test("T11: liveWriteTime > requestedAt keeps live message in relative position", () => {
  const ledger = new ThreadStateLedger(() => 1000);
  const u1 = makeMsg("u1", "s1", { role: "user" });
  const liveU2 = makeMsg("u2", "s1", { role: "user" });
  const a1 = makeMsg("a1", "s1", { role: "assistant" });
  ledger.markLiveWrite("u1", 100, "s1");
  ledger.markLiveWrite("u2", 600, "s1");
  ledger.markLiveWrite("a1", 100, "s1");

  const prev = makeThread("s1", [u1, liveU2, a1]);
  const snap = makeThread("s1", [u1, a1], { __fetchRequestedAt: 500 });
  const res = ledger.reconcileSnapshot(prev, snap, {
    requestedAt: 500,
    entryFenceMs: 50,
    nowMs: 700,
  });
  assert.deepEqual(
    res.thread.messages.map((m) => m.id),
    ["u1", "u2", "a1"]
  );
  assert.deepEqual(res.recoveredIds, []);
});

test("T12: overlapping ID preserves newer live copy and stable slotId", () => {
  const ledger = new ThreadStateLedger(() => 1000);
  const liveCopy = makeMsg("a1", "s1", {
    slotId: "slot-1",
    payload: { text: "streaming latest" },
  });
  ledger.markLiveWrite("a1", 800, "s1");
  const prev = makeThread("s1", [liveCopy]);
  const olderSnap = makeThread(
    "s1",
    [makeMsg("a1", "s1", { payload: { text: "older db row" } })],
    { __fetchRequestedAt: 500 }
  );

  const res = ledger.reconcileSnapshot(prev, olderSnap, {
    requestedAt: 500,
    entryFenceMs: 100,
    nowMs: 900,
  });
  assert.deepEqual(res.thread.messages[0].payload, { text: "streaming latest" });
  assert.equal(res.thread.messages[0].slotId, "slot-1");

  // Newer authoritative snapshot replaces content while inheriting slotId
  const newerSnap = makeThread(
    "s1",
    [makeMsg("a1", "s1", { payload: { text: "final server copy" } })],
    { __fetchRequestedAt: 950 }
  );
  const res2 = ledger.reconcileSnapshot(res.thread, newerSnap, {
    requestedAt: 950,
    entryFenceMs: 100,
    nowMs: 1000,
  });
  assert.deepEqual(res2.thread.messages[0].payload, { text: "final server copy" });
  assert.equal(res2.thread.messages[0].slotId, "slot-1");
});

test("T13: authoritative omission records pathDropped without VanishGuard alert", () => {
  const reports: VanishRecoveryReport[] = [];
  const ledger = new ThreadStateLedger(() => 1000);
  ledger.markLiveWrite("m1", 100, "s1");
  ledger.markLiveWrite("m2", 100, "s1");
  const prev = makeThread("s1", [makeMsg("m1"), makeMsg("m2")]);
  const snap = makeThread("s1", [makeMsg("m1")], { __fetchRequestedAt: 500 });

  const res = ledger.reconcileSnapshot(prev, snap, {
    requestedAt: 500,
    entryFenceMs: 50,
    nowMs: 600,
    onVanishRecovered: (r) => reports.push(r),
  });
  assert.equal(ledger.isPathDropped("m2", "s1"), true);
  assert.deepEqual(res.droppedIds, ["m2"]);
  assert.deepEqual(reports, []);
});

test("T14: tombstoned messages never resurrect from snapshots", () => {
  const ledger = new ThreadStateLedger(() => 1000);
  ledger.addTombstone("dead-1", "s1");
  const snap = makeThread("s1", [makeMsg("dead-1"), makeMsg("alive-1")], {
    __fetchRequestedAt: 500,
  });
  const res = ledger.reconcileSnapshot(null, snap, {
    requestedAt: 500,
    entryFenceMs: 100,
  });
  assert.deepEqual(
    res.thread.messages.map((m) => m.id),
    ["alive-1"]
  );
});

test("T15: optimisticId exact claim removes placeholder without duplicating user bubble", () => {
  const ledger = new ThreadStateLedger(() => 1000);
  const opt = makeMsg("optimistic-u1", "s1", { role: "user", payload: { text: "hi" } });
  const prev = makeThread("s1", [opt]);
  const steer = makeMsg("u-steer", "s1", { role: "user", payload: { text: "steer" } });
  const real = makeMsg("u-real-1", "s1", {
    role: "user",
    optimisticId: "optimistic-u1",
    payload: { text: "hi" },
  });
  const snap = makeThread("s1", [steer, real], { __fetchRequestedAt: 500 });
  const res = ledger.reconcileSnapshot(prev, snap, {
    requestedAt: 500,
    entryFenceMs: 100,
  });
  assert.deepEqual(
    res.thread.messages.map((m) => m.id),
    ["u-steer", "u-real-1"]
  );
  assert.deepEqual(res.droppedIds, ["optimistic-u1"]);
});

test("T16: slot fallback verifies role match so assistant cannot swallow user bubble", () => {
  const ledger = new ThreadStateLedger(() => 1000);
  const optUser = makeMsg("optimistic-u2", "s1", { role: "user", slotId: "turn-2" });
  const prev = makeThread("s1", [optUser]);
  const asst = makeMsg("a-2", "s1", { role: "assistant", slotId: "turn-2" });
  const snap = makeThread("s1", [asst], { __fetchRequestedAt: 500 });
  const res = ledger.reconcileSnapshot(prev, snap, {
    requestedAt: 500,
    entryFenceMs: 100,
  });
  assert.deepEqual(
    res.thread.messages.map((m) => m.id),
    ["optimistic-u2", "a-2"]
  );
});

test("T17: VanishGuard restores un-dropped live messages within 10min window", () => {
  const reports: VanishRecoveryReport[] = [];
  const ledger = new ThreadStateLedger(() => 2000);
  const m1 = makeMsg("m1");
  const m2 = makeMsg("m2");
  ledger.markLiveWrite("m1", 1500, "s1");
  ledger.markLiveWrite("m2", 1800, "s1");
  const prev = makeThread("s1", [m1, m2]);
  const buggyNext = makeThread("s1", [m1]);

  const committed = ledger.commitThreadTransition(prev, buggyNext, {
    nowMs: 2000,
    onVanishRecovered: (r) => reports.push(r),
  });
  assert.deepEqual(
    committed.thread.messages.map((m) => m.id),
    ["m1", "m2"]
  );
  assert.deepEqual(committed.recoveredIds, ["m2"]);
  assert.equal(reports.length, 1);
  assert.deepEqual(reports[0].recoveredIds, ["m2"]);
});

test("T18: VanishGuard ignores tombstones, pending replacements, and slot replacements", () => {
  const reports: VanishRecoveryReport[] = [];
  const ledger = new ThreadStateLedger(() => 2000);
  const mTomb = makeMsg("m-tomb");
  const mPending = makeMsg("m-pending");
  const mSlot = makeMsg("m-slot-old", "s1", { slotId: "slot-a", role: "assistant" });
  ledger.markLiveWrite("m-tomb", 1900, "s1");
  ledger.markLiveWrite("m-pending", 1900, "s1");
  ledger.markLiveWrite("m-slot-old", 1900, "s1");
  ledger.addTombstone("m-tomb", "s1");
  ledger.markPendingReplacement("m-pending", 1900, "s1");

  const prev = makeThread("s1", [mTomb, mPending, mSlot]);
  const next = makeThread("s1", [
    makeMsg("m-slot-new", "s1", { slotId: "slot-a", role: "assistant" }),
  ]);

  const committed = ledger.commitThreadTransition(prev, next, {
    nowMs: 2000,
    onVanishRecovered: (r) => reports.push(r),
  });
  assert.deepEqual(committed.recoveredIds, []);
  assert.deepEqual(reports, []);

  // After clearing pending replacement, dropping it triggers VanishGuard
  ledger.clearPendingReplacement("m-pending", "s1");
  const nextMissing = makeThread("s1", []);
  const lost = ledger.findIllegitimatelyLostMessages(makeThread("s1", [mPending]), nextMissing, 2100);
  assert.deepEqual(
    lost.map((m) => m.id),
    ["m-pending"]
  );
});

test("T19: abort_generation fence blocks stale post-cancel snapshots", () => {
  const ledger = new ThreadStateLedger(() => 5000);
  ledger.bumpAbortGeneration("s1", 2);
  const prev = makeThread("s1", [makeMsg("cancelled-msg")], { abortGeneration: 2 });
  const stale = makeThread("s1", [makeMsg("running-msg")], {
    abortGeneration: 1,
    __fetchRequestedAt: 4000,
  });
  const res = ledger.reconcileSnapshot(prev, stale, {
    requestedAt: 4000,
    entryFenceMs: 100,
    ledgerMeta: { abort_generation: 1 },
  });
  assert.equal(res.blocked, true);
  assert.equal(res.thread.messages[0].id, "cancelled-msg");
});

test("T20: reconcileStreamEventsWithLedger handles optional SessionLedgerMeta and absent fallback", () => {
  const ledger = new ThreadStateLedger(() => 3000);
  const ev1 = { seq: 1, kind: "message", payload: { role: "user", text: "q" } };
  const ev2 = { seq: 2, kind: "message", payload: { role: "assistant", text: "a" } };
  const evTomb = { seq: 3, kind: "tool_round", payload: { id: "tool-tomb" } };

  // Absent ledgerMeta fallback works cleanly
  const r1 = reconcileStreamEventsWithLedger(ledger, "s1", [], [ev1, ev2], {
    requestedAt: 1000,
    entryFenceMs: 100,
    mode: "full",
    ledgerMeta: undefined,
  });
  assert.equal(r1.blocked, false);
  assert.equal(r1.events.length, 2);

  // Present ledgerMeta filters tombstoned IDs and honors server_snapshot_at_ms
  const r2 = reconcileStreamEventsWithLedger(ledger, "s1", r1.events, [ev1, ev2, evTomb], {
    requestedAt: 1050,
    entryFenceMs: 100,
    mode: "incremental",
    ledgerMeta: {
      server_snapshot_at_ms: 2500,
      abort_generation: 1,
      tombstoned_ids: ["tool-tomb"],
    },
  });
  assert.equal(r2.blocked, false);
  assert.equal(r2.events.length, 2);
  assert.equal(ledger.getAbortGeneration("s1"), 1);

  // Older abort_generation is blocked
  const r3 = reconcileStreamEventsWithLedger(ledger, "s1", r2.events, [ev1], {
    requestedAt: 2600,
    entryFenceMs: 100,
    mode: "incremental",
    ledgerMeta: { abort_generation: 0 },
  });
  assert.equal(r3.blocked, true);
  assert.equal(r3.events.length, 2);
});

test("T29: per-session bucket isolation prevents seq:N collisions between Session A and Session B", () => {
  const ledger = new ThreadStateLedger(() => 3000);
  const evA5 = { seq: 5, kind: "message", payload: { role: "assistant", text: "A-5" } };
  const evB5 = { seq: 5, kind: "message", payload: { role: "assistant", text: "B-5" } };

  // Session A explicitly tombstones seq:5
  ledger.addTombstone("seq:5", "sess-A");
  assert.equal(ledger.isTombstoned("seq:5", "sess-A"), true);
  assert.equal(ledger.isTombstoned("seq:5", "sess-B"), false);

  // Session B MUST still accept its own seq:5!
  const resB = reconcileStreamEventsWithLedger(ledger, "sess-B", [], [evB5], {
    requestedAt: 1000,
    entryFenceMs: 100,
    mode: "incremental",
  });
  assert.equal(resB.events.length, 1);

  // Session A MUST continue filtering its tombstoned seq:5
  const resA = reconcileStreamEventsWithLedger(ledger, "sess-A", [], [evA5], {
    requestedAt: 1000,
    entryFenceMs: 100,
    mode: "incremental",
  });
  assert.equal(resA.events.length, 0);
});

test("T30: evictSession removes deleted session state and LRU cap bounds inactive buckets", () => {
  const ledger = new ThreadStateLedger(() => 3000, { maxInactiveBuckets: 3 });
  ledger.recordSessionEntry("s-active");
  ledger.markLiveWrite("seq:1", 1000, "s-active");

  ledger.markLiveWrite("seq:1", 1000, "old-1");
  ledger.markLiveWrite("seq:1", 1000, "old-2");
  ledger.markLiveWrite("seq:1", 1000, "old-3");
  ledger.markLiveWrite("seq:1", 1000, "old-4");

  // Active session + at most 3 inactive buckets remain
  assert.equal(ledger.getSessionBucketCount() <= 4, true);
  assert.equal(ledger.getLiveWriteTime("seq:1", "s-active"), 1000);
  assert.equal(ledger.getLiveWriteTime("seq:1", "old-1"), 0);

  ledger.evictSession("s-active");
  assert.equal(ledger.getLiveWriteTime("seq:1", "s-active"), 0);
});

test("T31: non-empty prevEvents triggers VanishGuard retention while isAuthoritativeReset bypasses it", () => {
  const reports: VanishRecoveryReport[] = [];
  const ledger = new ThreadStateLedger(() => 5000);
  const e1 = { seq: 1, kind: "message", payload: { role: "user", text: "u1" } };
  const e2 = { seq: 2, kind: "message", payload: { role: "assistant", text: "a1" } };

  // Seed live write for e2 AFTER requestedAt (simulating live streaming event not yet in DB snapshot)
  ledger.markLiveWrite("seq:1", 100, "sess-vg");
  ledger.markLiveWrite("seq:2", 4500, "sess-vg");

  // Non-empty prevEvents preserves e2 because liveWriteTime (4500) > requestedAt (2000)
  const rKeep = reconcileStreamEventsWithLedger(ledger, "sess-vg", [e1, e2], [e1], {
    requestedAt: 2000,
    entryFenceMs: 50,
    mode: "full",
    nowMs: 5000,
    onVanishRecovered: (r) => reports.push(r),
  });
  assert.equal(rKeep.events.length, 2);
  assert.deepEqual(reports, []);

  // Explicit authoritative reset (e.g. turn revert/clear) drops e2 cleanly without VanishGuard
  const rReset = reconcileStreamEventsWithLedger(ledger, "sess-vg", [e1, e2], [e1], {
    requestedAt: 6000,
    entryFenceMs: 50,
    mode: "full",
    nowMs: 6500,
    isAuthoritativeReset: true,
    onVanishRecovered: (r) => reports.push(r),
  });
  assert.equal(rReset.events.length, 1);
  assert.deepEqual(reports, []);
});

test("T32: monotonic entry fence rejects stale pre-switch stamps without timestamp inflation", () => {
  const ledger = new ThreadStateLedger(() => 1000);
  const preSwitchStamp = ledger.nextMonotonicStamp();
  const fence = ledger.recordSessionEntry("sess-m");
  assert.equal(preSwitchStamp < fence, true);

  const blocked = reconcileStreamEventsWithLedger(
    ledger,
    "sess-m",
    [{ seq: 1, kind: "message", payload: { role: "user", text: "kept" } }],
    [{ seq: 2, kind: "message", payload: { role: "assistant", text: "stale" } }],
    { requestedAt: preSwitchStamp, entryFenceMs: fence, mode: "full" }
  );
  assert.equal(blocked.blocked, true);

  const postSwitchStamp = ledger.nextMonotonicStamp();
  assert.equal(postSwitchStamp > fence, true);
});

test("T33: truncateSessionEventsFrom lets recycled seq >= beforeSeq reconcile in incremental and full modes while blocking stale pre-truncate polls", () => {
  let clockMs = 1_798_180_000_000;
  const ledger = new ThreadStateLedger(() => clockMs);
  const oldEvents = [
    { seq: 1, kind: "message", payload: { role: "user", text: "turn 1" } },
    { seq: 2, kind: "message", payload: { role: "assistant", text: "answer 1" } },
    { seq: 3, kind: "message", payload: { role: "user", text: "turn 2" } },
    { seq: 4, kind: "message", payload: { role: "assistant", text: "answer 2" } },
    { seq: 5, kind: "conclusion", payload: { run_id: "r2", text: "done 2" } },
  ];

  // Initial hydration + in-flight stamp captured BEFORE truncate
  const initialStamp = ledger.nextMonotonicStamp();
  const initialFence = ledger.recordSessionEntry("sess-trunc");
  const loaded = reconcileStreamEventsWithLedger(ledger, "sess-trunc", [], oldEvents, {
    requestedAt: Math.max(initialStamp, initialFence + 1),
    entryFenceMs: initialFence,
    mode: "full",
  });
  assert.equal(loaded.events.length, 5);
  const preTruncateInflightStamp = ledger.nextMonotonicStamp();

  // Truncate at beforeSeq = 3: clears transient state for seq 3,4,5 and advances fence
  const truncateFence = ledger.truncateSessionEventsFrom("sess-trunc", oldEvents, 3);
  assert.equal(ledger.isTombstoned("seq:3", "sess-trunc"), false);
  assert.equal(ledger.getLiveWriteTime("seq:3", "sess-trunc"), 0);
  assert.equal(ledger.getLiveWriteTime("seq:1", "sess-trunc") > 0, true);

  // Stale in-flight pre-truncate poll MUST be blocked
  const stalePoll = reconcileStreamEventsWithLedger(
    ledger,
    "sess-trunc",
    oldEvents.slice(0, 2),
    oldEvents.slice(2),
    {
      requestedAt: preTruncateInflightStamp,
      entryFenceMs: truncateFence,
      mode: "incremental",
    }
  );
  assert.equal(stalePoll.blocked, true);

  // Retried turn re-mints recycled seq 3, 4, 5 — both incremental and full MUST keep all of them!
  const recycledEvents = [
    { seq: 3, kind: "message", payload: { role: "user", text: "turn 2 retry" } },
    { seq: 4, kind: "message", payload: { role: "assistant", text: "answer 2 retry" } },
    { seq: 5, kind: "conclusion", payload: { run_id: "r2-retry", text: "done 2 retry" } },
  ];
  const afterIncremental = reconcileStreamEventsWithLedger(
    ledger,
    "sess-trunc",
    oldEvents.slice(0, 2),
    recycledEvents,
    {
      requestedAt: ledger.nextMonotonicStamp(),
      entryFenceMs: truncateFence,
      mode: "incremental",
    }
  );
  assert.equal(afterIncremental.blocked, false);
  assert.deepEqual(
    afterIncremental.events.map((e) => e.seq),
    [1, 2, 3, 4, 5]
  );

  const afterFull = reconcileStreamEventsWithLedger(
    ledger,
    "sess-trunc",
    afterIncremental.events,
    [...oldEvents.slice(0, 2), ...recycledEvents],
    {
      requestedAt: ledger.nextMonotonicStamp(),
      entryFenceMs: truncateFence,
      mode: "full",
    }
  );
  assert.equal(afterFull.blocked, false);
  assert.deepEqual(
    afterFull.events.map((e) => e.seq),
    [1, 2, 3, 4, 5]
  );
});

test("T34: nextMonotonicStamp stays in epoch-ms clock domain so VanishGuard and server_snapshot_at_ms work in production", () => {
  const epochMs = 1_798_180_000_000;
  const reports: VanishRecoveryReport[] = [];
  const ledger = new ThreadStateLedger(() => epochMs);

  // Same-millisecond calls remain strictly monotonic in epoch-ms domain
  const s1 = ledger.nextMonotonicStamp();
  const s2 = ledger.nextMonotonicStamp();
  assert.ok(s1 >= epochMs);
  assert.equal(s2, s1 + 1);

  const fence = ledger.recordSessionEntry("sess-epoch");
  const e1 = { seq: 1, kind: "message", payload: { role: "user", text: "u1" } };
  const e2 = { seq: 2, kind: "message", payload: { role: "assistant", text: "a1" } };

  // Seed live write for e1 and e2 with default epoch-ms stamp (no explicit nowMs!)
  const inc = reconcileStreamEventsWithLedger(ledger, "sess-epoch", [], [e1, e2], {
    requestedAt: ledger.nextMonotonicStamp(),
    entryFenceMs: fence,
    mode: "incremental",
    ledgerMeta: { server_snapshot_at_ms: epochMs },
  });
  assert.equal(inc.events.length, 2);

  // Direct transition dropping e2 WITHOUT explicit nowMs MUST trigger VanishGuard recovery!
  const prevState: SessionThreadState = {
    sessionId: "sess-epoch",
    isGenerating: false,
    lastSeq: 2,
    truncateEpoch: 0,
    abortGeneration: 0,
    activeRunId: null,
    messages: [
      makeMsg("seq:1", "sess-epoch", { seq: 1 }),
      makeMsg("seq:2", "sess-epoch", { seq: 2 }),
    ],
  };
  const droppedNext: SessionThreadState = {
    ...prevState,
    messages: [makeMsg("seq:1", "sess-epoch", { seq: 1 })],
  };
  const healed = ledger.commitThreadTransition(prevState, droppedNext, {
    onVanishRecovered: (r) => reports.push(r),
  });
  assert.deepEqual(healed.recoveredIds, ["seq:2"]);
  assert.equal(reports.length, 1);
  assert.deepEqual(
    healed.thread.messages.map((m) => m.id),
    ["seq:1", "seq:2"]
  );
});
