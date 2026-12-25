/**
 * taskCardLedger.ts
 * Turn-level single-owner arbitration for `<AgentTaskCard>` rendering.
 *
 * Prevents duplicate task cards for the same `task_id` from mounting in the
 * same turn when both an approved `AgentConfirmCard` and an `AgentConclusionCard`
 * reference the task, and suppresses duplicate full cards across subsequent turns.
 */

export type TaskCardOwner = "confirm_card" | "conclusion_card" | "jobs_drawer_only";

export interface TurnTaskOwnershipMap {
  /** Keyed by `${runId}::${taskId}` -> sole host allowed to mount `<AgentTaskCard>`. */
  ownerByKey: ReadonlyMap<string, TaskCardOwner>;
}

export interface ResolveTurnTaskCardOwnersParams {
  runId: string;
  confirmApprovedTaskIds: readonly string[];
  conclusionReferencedTaskIds: readonly string[];
  previouslyRenderedTaskIdsInEarlierTurns?: ReadonlySet<string>;
}

export function taskOwnerKey(runId: string, taskId: string): string {
  return `${runId}::${taskId}`;
}

/**
 * Resolve the unique rendering owner for every task_id referenced in a turn:
 * 1. If a task_id was already rendered in an earlier turn, mark it `jobs_drawer_only`.
 * 2. Otherwise, when an approved `AgentConfirmCard` owns the task_id in this turn,
 *    assign it exclusively to `confirm_card` so `AgentConclusionCard` never mounts
 *    a duplicate live `<AgentTaskCard>`.
 * 3. Otherwise, when referenced by `AgentConclusionCard`, assign to `conclusion_card`.
 */
export function resolveTurnTaskCardOwners(
  params: ResolveTurnTaskCardOwnersParams
): TurnTaskOwnershipMap {
  const {
    runId,
    confirmApprovedTaskIds,
    conclusionReferencedTaskIds,
    previouslyRenderedTaskIdsInEarlierTurns,
  } = params;

  const ownerByKey = new Map<string, TaskCardOwner>();
  const earlier = previouslyRenderedTaskIdsInEarlierTurns ?? new Set<string>();

  for (const rawId of confirmApprovedTaskIds) {
    const taskId = rawId.trim();
    if (!taskId) continue;
    const key = taskOwnerKey(runId, taskId);
    if (ownerByKey.has(key)) continue;
    ownerByKey.set(key, earlier.has(taskId) ? "jobs_drawer_only" : "confirm_card");
  }

  for (const rawId of conclusionReferencedTaskIds) {
    const taskId = rawId.trim();
    if (!taskId) continue;
    const key = taskOwnerKey(runId, taskId);
    if (ownerByKey.has(key)) continue;
    ownerByKey.set(key, earlier.has(taskId) ? "jobs_drawer_only" : "conclusion_card");
  }

  return { ownerByKey };
}

export function getTaskCardOwner(
  ownership: TurnTaskOwnershipMap,
  runId: string,
  taskId: string
): TaskCardOwner | null {
  return ownership.ownerByKey.get(taskOwnerKey(runId, taskId.trim())) ?? null;
}

export interface StreamItemForTaskLedger {
  kind: string;
  run_id?: string;
  plan_id?: string;
  state?: string;
  claims?: ReadonlyArray<{ refs?: ReadonlyArray<{ kind?: string; id?: string }> }>;
  evidence_refs?: ReadonlyArray<{ kind?: string; id?: string }>;
  [key: string]: unknown;
}

export interface SessionTaskCardLedgerResult {
  /** Task IDs owned exclusively by each confirm_card's `plan_id`. */
  confirmOwnedTaskIdsByPlan: Map<string, Set<string>>;
  /** Task IDs suppressed inside each conclusion card item index. */
  suppressedTaskIdsByConclusionIdx: Map<number, Set<string>>;
  /** Task IDs suppressed inside each confirm card item index (cross-turn dedup). */
  suppressedTaskIdsByConfirmIdx: Map<number, Set<string>>;
}

function extractConclusionTaskIds(item: StreamItemForTaskLedger): string[] {
  const out = new Set<string>();
  const addRefs = (refs: unknown) => {
    if (!Array.isArray(refs)) return;
    for (const r of refs) {
      if (
        r &&
        typeof r === "object" &&
        (r as { kind?: unknown }).kind === "task" &&
        typeof (r as { id?: unknown }).id === "string"
      ) {
        const id = (r as { id: string }).id.trim();
        if (id) out.add(id);
      }
    }
  };
  addRefs(item.evidence_refs);
  addRefs((item as { refs?: unknown }).refs);
  if (Array.isArray(item.claims)) {
    for (const claim of item.claims) {
      addRefs(claim?.refs);
    }
  }
  return Array.from(out);
}

/**
 * Compute single-owner task card assignments across all classified stream items
 * in a session, guaranteeing each task_id mounts at most one `<AgentTaskCard>`.
 */
export function buildSessionTaskCardLedger(
  items: readonly StreamItemForTaskLedger[],
  createdTaskIdsByPlan: ReadonlyMap<string, readonly string[]>
): SessionTaskCardLedgerResult {
  const confirmOwnedTaskIdsByPlan = new Map<string, Set<string>>();
  const suppressedTaskIdsByConclusionIdx = new Map<number, Set<string>>();
  const suppressedTaskIdsByConfirmIdx = new Map<number, Set<string>>();

  const runOrder: string[] = [];
  const confirmItemsByRun = new Map<string, Array<{ idx: number; item: StreamItemForTaskLedger; taskIds: string[] }>>();
  const conclusionItemsByRun = new Map<string, Array<{ idx: number; item: StreamItemForTaskLedger; taskIds: string[] }>>();

  const ensureRun = (runId: string) => {
    if (!confirmItemsByRun.has(runId)) {
      confirmItemsByRun.set(runId, []);
      conclusionItemsByRun.set(runId, []);
      runOrder.push(runId);
    }
  };

  items.forEach((item, idx) => {
    const runId = typeof item.run_id === "string" && item.run_id.trim() ? item.run_id.trim() : `__orphan_${idx}`;
    if (item.kind === "confirm_card" && item.plan_id) {
      const state = typeof item.state === "string" ? item.state : undefined;
      if (state === "rejected" || state === "expired" || state === "superseded") {
        return;
      }
      const taskIds = Array.from(createdTaskIdsByPlan.get(item.plan_id) ?? []).filter(
        (id): id is string => typeof id === "string" && id.trim().length > 0
      );
      if (taskIds.length > 0) {
        ensureRun(runId);
        confirmItemsByRun.get(runId)!.push({ idx, item, taskIds });
      }
    } else if (item.kind === "conclusion") {
      const taskIds = extractConclusionTaskIds(item);
      if (taskIds.length > 0) {
        ensureRun(runId);
        conclusionItemsByRun.get(runId)!.push({ idx, item, taskIds });
      }
    }
  });

  const renderedInEarlierTurns = new Set<string>();

  for (const runId of runOrder) {
    const confirms = confirmItemsByRun.get(runId) ?? [];
    const conclusions = conclusionItemsByRun.get(runId) ?? [];

    const allConfirmTaskIds: string[] = [];
    for (const entry of confirms) {
      allConfirmTaskIds.push(...entry.taskIds);
    }
    const allConclusionTaskIds: string[] = [];
    for (const entry of conclusions) {
      allConclusionTaskIds.push(...entry.taskIds);
    }

    const ownership = resolveTurnTaskCardOwners({
      runId,
      confirmApprovedTaskIds: allConfirmTaskIds,
      conclusionReferencedTaskIds: allConclusionTaskIds,
      previouslyRenderedTaskIdsInEarlierTurns: renderedInEarlierTurns,
    });

    const claimedInThisRunConfirm = new Set<string>();
    for (const entry of confirms) {
      const planId = entry.item.plan_id!;
      const ownedForPlan = confirmOwnedTaskIdsByPlan.get(planId) ?? new Set<string>();
      const suppressedForIdx = new Set<string>();
      for (const taskId of entry.taskIds) {
        const owner = getTaskCardOwner(ownership, runId, taskId);
        if (owner === "confirm_card" && !claimedInThisRunConfirm.has(taskId)) {
          claimedInThisRunConfirm.add(taskId);
          ownedForPlan.add(taskId);
        } else {
          suppressedForIdx.add(taskId);
        }
      }
      confirmOwnedTaskIdsByPlan.set(planId, ownedForPlan);
      if (suppressedForIdx.size > 0) {
        suppressedTaskIdsByConfirmIdx.set(entry.idx, suppressedForIdx);
      }
    }

    const claimedInThisRunConclusion = new Set<string>();
    for (const entry of conclusions) {
      const suppressedForIdx = new Set<string>();
      for (const taskId of entry.taskIds) {
        const owner = getTaskCardOwner(ownership, runId, taskId);
        if (owner === "conclusion_card" && !claimedInThisRunConclusion.has(taskId)) {
          claimedInThisRunConclusion.add(taskId);
        } else {
          suppressedForIdx.add(taskId);
        }
      }
      if (suppressedForIdx.size > 0) {
        suppressedTaskIdsByConclusionIdx.set(entry.idx, suppressedForIdx);
      }
    }

    for (const taskId of claimedInThisRunConfirm) renderedInEarlierTurns.add(taskId);
    for (const taskId of claimedInThisRunConclusion) renderedInEarlierTurns.add(taskId);
  }

  return {
    confirmOwnedTaskIdsByPlan,
    suppressedTaskIdsByConclusionIdx,
    suppressedTaskIdsByConfirmIdx,
  };
}
