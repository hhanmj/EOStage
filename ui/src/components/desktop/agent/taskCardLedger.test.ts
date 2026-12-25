import assert from "node:assert/strict";
import test from "node:test";
import {
  buildSessionTaskCardLedger,
  getTaskCardOwner,
  resolveTurnTaskCardOwners,
} from "./taskCardLedger.ts";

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

test("T24: buildSessionTaskCardLedger suppresses duplicate task card in conclusion of same turn", () => {
  const items = [
    { kind: "confirm_card", run_id: "run-1", plan_id: "plan-1", state: "approved" },
    {
      kind: "conclusion",
      run_id: "run-1",
      claims: [{ refs: [{ kind: "task", id: "task-1" }, { kind: "task", id: "task-2" }] }],
    },
  ];
  const created = new Map<string, string[]>([["plan-1", ["task-1"]]]);
  const ledger = buildSessionTaskCardLedger(items, created);

  assert.equal(ledger.confirmOwnedTaskIdsByPlan.get("plan-1")?.has("task-1"), true);
  assert.equal(ledger.suppressedTaskIdsByConfirmIdx.get(0), undefined);
  assert.equal(ledger.suppressedTaskIdsByConclusionIdx.get(1)?.has("task-1"), true);
  assert.equal(ledger.suppressedTaskIdsByConclusionIdx.get(1)?.has("task-2"), false);
});

test("T25: rejected/expired/superseded confirm_card does not suppress conclusion task card", () => {
  const items = [
    { kind: "confirm_card", run_id: "run-1", plan_id: "plan-old", state: "rejected" },
    {
      kind: "conclusion",
      run_id: "run-1",
      claims: [{ refs: [{ kind: "task", id: "task-1" }] }],
    },
  ];
  const created = new Map<string, string[]>([["plan-old", ["task-1"]]]);
  const ledger = buildSessionTaskCardLedger(items, created);

  assert.equal(ledger.suppressedTaskIdsByConclusionIdx.get(1), undefined);
});

test("T26: multiple turns and duplicate confirm cards never mount the same task_id twice", () => {
  const items = [
    { kind: "confirm_card", run_id: "run-1", plan_id: "plan-1", state: "approved" },
    { kind: "confirm_card", run_id: "run-1", plan_id: "plan-2", state: "approved" },
    {
      kind: "conclusion",
      run_id: "run-2",
      claims: [{ refs: [{ kind: "task", id: "task-shared" }] }],
    },
  ];
  const created = new Map<string, string[]>([
    ["plan-1", ["task-shared"]],
    ["plan-2", ["task-shared"]],
  ]);
  const ledger = buildSessionTaskCardLedger(items, created);

  assert.equal(ledger.suppressedTaskIdsByConfirmIdx.get(0), undefined);
  assert.equal(ledger.suppressedTaskIdsByConfirmIdx.get(1)?.has("task-shared"), true);
  assert.equal(ledger.suppressedTaskIdsByConclusionIdx.get(2)?.has("task-shared"), true);
});
