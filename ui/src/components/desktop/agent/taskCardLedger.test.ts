import assert from "node:assert/strict";
import test from "node:test";
import { classifyStreamEvents } from "../../../shell/api/agentStreamLogic.ts";
import type { AgentStreamEvent } from "../../../lib/generated/v3-contracts.ts";
import {
  buildSessionTaskCardLedger,
  getTaskCardOwner,
  resolveTurnTaskCardOwners,
} from "./taskCardLedger.ts";

function makeConfirmEvent(
  seq: number,
  runId: string,
  planId: string
): AgentStreamEvent {
  return {
    seq,
    kind: "confirm_card",
    payload: {
      run_id: runId,
      plan_id: planId,
      auto_executed: false,
      snapshot: {
        source: "cdse",
        result_count: 1,
        estimated_bytes: 512 * 1024 * 1024,
        output_dir: "/tmp/eostage",
        range: { start: "2026-01-01", end: "2026-02-01" },
      },
    },
  } as unknown as AgentStreamEvent;
}

function makeProgressEvent(
  seq: number,
  runId: string,
  planId: string,
  opts: { code?: string; status?: string; created_task_ids?: string[] }
): AgentStreamEvent {
  return {
    seq,
    kind: "progress_card",
    payload: {
      run_id: runId,
      plan_id: planId,
      ...(opts.code ? { code: opts.code } : {}),
      ...(opts.status ? { status: opts.status } : {}),
      ...(opts.created_task_ids ? { created_task_ids: opts.created_task_ids } : {}),
    },
  } as unknown as AgentStreamEvent;
}

function makeConclusionEvent(
  seq: number,
  runId: string,
  taskIds: string[]
): AgentStreamEvent {
  return {
    seq,
    kind: "conclusion",
    payload: {
      run_id: runId,
      text: "Conclusion text",
      claims: [
        {
          statement: "Tasks referenced",
          verified: true,
          refs: taskIds.map((id) => ({ kind: "task", id, label: `Task ${id}` })),
        },
      ],
    },
  } as unknown as AgentStreamEvent;
}

function createdTaskMap(items: ReturnType<typeof classifyStreamEvents>): Map<string, string[]> {
  const map = new Map<string, string[]>();
  for (const item of items) {
    if (
      item.kind === "progress_card" &&
      item.plan_id &&
      Array.isArray(item.created_task_ids)
    ) {
      const list = map.get(item.plan_id) ?? [];
      for (const tid of item.created_task_ids) {
        if (typeof tid === "string" && !list.includes(tid)) list.push(tid);
      }
      map.set(item.plan_id, list);
    }
  }
  return map;
}

test("T21: single-owner arbitration gives confirm_card sole ownership when both cards reference same task_id", () => {
  const ownership = resolveTurnTaskCardOwners({
    runId: "run-1",
    confirmApprovedTaskIds: ["task-alpha"],
    conclusionReferencedTaskIds: ["task-alpha"],
  });
  assert.equal(getTaskCardOwner(ownership, "run-1", "task-alpha"), "confirm_card");
});

test("T22: conclusion_card owns task_id when no approved confirm_card exists in turn", () => {
  const ownership = resolveTurnTaskCardOwners({
    runId: "run-2",
    confirmApprovedTaskIds: [],
    conclusionReferencedTaskIds: ["task-orphan"],
  });
  assert.equal(getTaskCardOwner(ownership, "run-2", "task-orphan"), "conclusion_card");
});

test("T23: cross-turn dedup assigns previously rendered task_id to jobs_drawer_only", () => {
  const earlier = new Set(["task-alpha"]);
  const ownership = resolveTurnTaskCardOwners({
    runId: "run-3",
    confirmApprovedTaskIds: ["task-alpha"],
    conclusionReferencedTaskIds: ["task-alpha", "task-beta"],
    previouslyRenderedTaskIdsInEarlierTurns: earlier,
  });
  assert.equal(getTaskCardOwner(ownership, "run-3", "task-alpha"), "jobs_drawer_only");
  assert.equal(getTaskCardOwner(ownership, "run-3", "task-beta"), "conclusion_card");
});

test("T24: real classifyStreamEvents approved confirm_card owns task_1 and suppresses conclusion duplicate while task_2 stays visible", () => {
  const items = classifyStreamEvents([
    makeConfirmEvent(1, "run-1", "plan-1"),
    makeProgressEvent(2, "run-1", "plan-1", {
      code: "plan_approved",
      status: "approved",
      created_task_ids: ["task-1"],
    }),
    makeConclusionEvent(3, "run-1", ["task-1", "task-2"]),
  ]);

  const confirmIdx = items.findIndex((i) => i.kind === "confirm_card");
  const conclusionIdx = items.findIndex((i) => i.kind === "conclusion");
  assert.ok(confirmIdx >= 0 && conclusionIdx >= 0);

  const ledger = buildSessionTaskCardLedger(items, createdTaskMap(items), {
    knownTaskIds: new Set(["task-1", "task-2"]),
  });

  assert.equal(ledger.confirmOwnedTaskIdsByPlan.get("plan-1")?.has("task-1"), true);
  assert.equal(ledger.suppressedTaskIdsByConfirmIdx.get(confirmIdx), undefined);
  assert.equal(ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx)?.has("task-1"), true);
  assert.equal(ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx)?.has("task-2"), false);
});

test("T25: pending/rejected/expired/superseded confirm_card NEVER steals ownership from conclusion (zero-card blackhole guard)", () => {
  const scenarios: Array<{ label: string; opts: { code?: string; status?: string; created_task_ids?: string[] } }> = [
    { label: "pending", opts: { status: "pending", created_task_ids: ["task-1"] } },
    { label: "rejected", opts: { code: "plan_rejected", status: "rejected", created_task_ids: ["task-1"] } },
    { label: "expired", opts: { code: "plan_expired", status: "expired", created_task_ids: ["task-1"] } },
    { label: "superseded", opts: { code: "plan_superseded_by_edit", created_task_ids: ["task-1"] } },
  ];

  for (const scenario of scenarios) {
    const items = classifyStreamEvents([
      makeConfirmEvent(1, "run-1", "plan-x"),
      makeProgressEvent(2, "run-1", "plan-x", scenario.opts),
      makeConclusionEvent(3, "run-1", ["task-1"]),
    ]);
    const conclusionIdx = items.findIndex((i) => i.kind === "conclusion");
    const ledger = buildSessionTaskCardLedger(items, createdTaskMap(items), {
      knownTaskIds: new Set(["task-1"]),
    });

    assert.equal(
      ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx),
      undefined,
      `scenario ${scenario.label}: non-approved confirm_card must NOT suppress conclusion task card`
    );
  }
});

test("T26: out-of-order progress_card before confirm_card lets visible conclusion own task_id", () => {
  const items = classifyStreamEvents([
    makeProgressEvent(1, "run-1", "plan-ooo", {
      code: "plan_approved",
      status: "approved",
      created_task_ids: ["task-ooo"],
    }),
    makeConfirmEvent(2, "run-1", "plan-ooo"),
    makeConclusionEvent(3, "run-1", ["task-ooo"]),
  ]);
  const conclusionIdx = items.findIndex((i) => i.kind === "conclusion");
  const ledger = buildSessionTaskCardLedger(items, createdTaskMap(items), {
    knownTaskIds: new Set(["task-ooo"]),
  });
  // Because confirm_card has no *subsequent* progress card, projectConfirmCard stays "pending"
  // so confirm_card renders NO card and conclusion MUST retain ownership.
  assert.equal(ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx), undefined);
});

test("T27: hidden/suppressed conclusion and absent knownTaskIds do NOT steal ownership from later visible card", () => {
  const items = classifyStreamEvents([
    makeConclusionEvent(1, "run-1", ["task-1"]),
    makeConclusionEvent(2, "run-2", ["task-1"]),
  ]);
  const ledgerHidden = buildSessionTaskCardLedger(items, createdTaskMap(items), {
    hiddenIndices: new Set([0]),
    knownTaskIds: new Set(["task-1"]),
  });
  assert.equal(ledgerHidden.suppressedTaskIdsByConclusionIdx.get(1), undefined);

  const ledgerSuppressed = buildSessionTaskCardLedger(items, createdTaskMap(items), {
    suppressedIndices: new Set([0]),
    knownTaskIds: new Set(["task-1"]),
  });
  assert.equal(ledgerSuppressed.suppressedTaskIdsByConclusionIdx.get(1), undefined);

  // If task-1 is absent from agentTasks in an earlier check, conclusion does not claim ownership
  const ledgerUnknown = buildSessionTaskCardLedger(items, createdTaskMap(items), {
    knownTaskIds: new Set(),
  });
  assert.equal(ledgerUnknown.suppressedTaskIdsByConclusionIdx.get(1), undefined);
});

test("T28: multiple approved confirm cards in same run and cross-turn conclusion never duplicate task_id", () => {
  const items = classifyStreamEvents([
    makeConfirmEvent(1, "run-1", "plan-1"),
    makeProgressEvent(2, "run-1", "plan-1", {
      code: "plan_approved",
      status: "approved",
      created_task_ids: ["task-shared"],
    }),
    makeConfirmEvent(3, "run-1", "plan-2"),
    makeProgressEvent(4, "run-1", "plan-2", {
      code: "plan_approved",
      status: "approved",
      created_task_ids: ["task-shared"],
    }),
    makeConclusionEvent(5, "run-2", ["task-shared"]),
  ]);

  const confirmIndices = items
    .map((item, idx) => (item.kind === "confirm_card" ? idx : -1))
    .filter((idx) => idx >= 0);
  const conclusionIdx = items.findIndex((i) => i.kind === "conclusion");
  const ledger = buildSessionTaskCardLedger(items, createdTaskMap(items), {
    knownTaskIds: new Set(["task-shared"]),
  });

  assert.equal(ledger.suppressedTaskIdsByConfirmIdx.get(confirmIndices[0]), undefined);
  assert.equal(ledger.suppressedTaskIdsByConfirmIdx.get(confirmIndices[1])?.has("task-shared"), true);
  assert.equal(ledger.suppressedTaskIdsByConclusionIdx.get(conclusionIdx)?.has("task-shared"), true);
});
