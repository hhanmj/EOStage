/**
 * taskCardLedger.ts
 * Turn-level single-owner arbitration for `<AgentTaskCard>` rendering.
 *
 * Prevents duplicate task cards for the same `task_id` from mounting in the
 * same turn when both an approved `AgentConfirmCard` and an `AgentConclusionCard`
 * reference the task, and avoids zero-card blackholes by deriving confirm-card
 * eligibility from the exact same `projectConfirmCard` + visibility logic used
 * at render time.
 */

import type { StreamConfirmCardItem, StreamItem } from "../../../shell/api/agentStreamLogic.ts";
import {
  findTerminalProgressForPlan,
  projectConfirmCard,
  projectEvidence,
} from "../../../shell/api/agentConversationLogic.ts";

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
 * 2. Otherwise, when a visible approved `AgentConfirmCard` owns the task_id in this turn,
 *    assign it exclusively to `confirm_card` so `AgentConclusionCard` never mounts
 *    a duplicate live `<AgentTaskCard>`.
 * 3. Otherwise, when referenced by a visible `AgentConclusionCard` that can render it,
 *    assign to `conclusion_card`.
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

export interface BuildSessionTaskCardLedgerOptions {
  /** Stream item indices omitted from rendering (e.g. duplicate-terminal suppression). */
  suppressedIndices?: ReadonlySet<number>;
  /** Stream item indices hidden inside a collapsed work-process group. */
  hiddenIndices?: ReadonlySet<number>;
  /**
   * Known task IDs currently present in `agentTasks`.
   * Matches `buildTaskCardModels`, which returns no card when a task is absent.
   */
  knownTaskIds?: ReadonlySet<string>;
}

export interface SessionTaskCardLedgerResult {
  /** Task IDs owned exclusively by each confirm_card's `plan_id`. */
  confirmOwnedTaskIdsByPlan: Map<string, Set<string>>;
  /** Task IDs suppressed inside each conclusion card item index. */
  suppressedTaskIdsByConclusionIdx: Map<number, Set<string>>;
  /** Task IDs suppressed inside each confirm card item index (cross-turn / duplicate plan dedup). */
  suppressedTaskIdsByConfirmIdx: Map<number, Set<string>>;
}

function collectConfirmCardTaskIds(
  items: readonly StreamItem[],
  idx: number,
  item: StreamConfirmCardItem,
  createdTaskIdsByPlan: ReadonlyMap<string, readonly string[]>
): { approved: boolean; taskIds: string[] } {
  const subsequentProgress = findTerminalProgressForPlan(items.slice(idx + 1), item.plan_id);
  if (projectConfirmCard(item, subsequentProgress).state !== "approved") {
    return { approved: false, taskIds: [] };
  }
  const seen = new Set<string>();
  const taskIds: string[] = [];
  const appendIds = (source: readonly unknown[] | undefined) => {
    if (!Array.isArray(source)) return;
    for (const raw of source) {
      if (typeof raw !== "string") continue;
      const trimmed = raw.trim();
      if (!trimmed || seen.has(trimmed)) continue;
      seen.add(trimmed);
      taskIds.push(trimmed);
    }
  };
  appendIds(createdTaskIdsByPlan.get(item.plan_id));
  appendIds(subsequentProgress?.created_task_ids);
  return { approved: true, taskIds };
}

/**
 * Compute single-owner task card assignments directly against real
 * `classifyStreamEvents` output (`ReadonlyArray<StreamItem>`).
 *
 * Guarantees:
 * - A `confirm_card` only claims ownership when it is visible and its projected
 *   state (via `projectConfirmCard` + `findTerminalProgressForPlan`) is `"approved"`.
 * - Confirm-card ownership merges both `createdTaskIdsByPlan` and the card's
 *   `subsequentProgress.created_task_ids` (matching `AgentConfirmCard` rendering).
 * - Any `task_id` embedded in a visible approved `confirm_card` is suppressed in
 *   every `conclusion` card across the visible thread (single source of truth).
 * - A `conclusion` only claims ownership when it is visible and `agentTasks`
 *   actually contains the task (when `knownTaskIds` is supplied).
 * - Every task_id mounts at most one `<AgentTaskCard>`, and never zero when a
 *   visible eligible card exists.
 */
export function buildSessionTaskCardLedger(
  items: readonly StreamItem[],
  createdTaskIdsByPlan: ReadonlyMap<string, readonly string[]>,
  options?: BuildSessionTaskCardLedgerOptions
): SessionTaskCardLedgerResult {
  const suppressedIndices = options?.suppressedIndices;
  const hiddenIndices = options?.hiddenIndices;
  const knownTaskIds = options?.knownTaskIds;

  const confirmOwnedTaskIdsByPlan = new Map<string, Set<string>>();
  const suppressedTaskIdsByConclusionIdx = new Map<number, Set<string>>();
  const suppressedTaskIdsByConfirmIdx = new Map<number, Set<string>>();

  const runOrder: string[] = [];
  const confirmItemsByRun = new Map<
    string,
    Array<{ idx: number; item: StreamConfirmCardItem; taskIds: string[] }>
  >();
  const conclusionItemsByRun = new Map<
    string,
    Array<{ idx: number; taskIds: string[] }>
  >();
  const globallyClaimedByConfirm = new Set<string>();

  const ensureRun = (runId: string) => {
    if (!confirmItemsByRun.has(runId)) {
      confirmItemsByRun.set(runId, []);
      conclusionItemsByRun.set(runId, []);
      runOrder.push(runId);
    }
  };

  items.forEach((item, idx) => {
    const isHidden =
      Boolean(suppressedIndices?.has(idx)) || Boolean(hiddenIndices?.has(idx));
    if (isHidden) return;

    const rawRunId =
      "run_id" in item && typeof item.run_id === "string" ? item.run_id.trim() : "";
    const runId = rawRunId || `__orphan_${idx}`;

    if (item.kind === "confirm_card" && item.plan_id) {
      const { approved, taskIds } = collectConfirmCardTaskIds(
        items,
        idx,
        item,
        createdTaskIdsByPlan
      );
      if (!approved) {
        return;
      }
      if (taskIds.length > 0) {
        ensureRun(runId);
        confirmItemsByRun.get(runId)!.push({ idx, item, taskIds });
        for (const taskId of taskIds) {
          globallyClaimedByConfirm.add(taskId);
        }
      }
    } else if (item.kind === "conclusion") {
      const refs = projectEvidence(item).refs;
      const seen = new Set<string>();
      const taskIds: string[] = [];
      for (const ref of refs) {
        if (ref.kind !== "task") continue;
        const id = ref.id.trim();
        if (!id || seen.has(id)) continue;
        if (knownTaskIds && !knownTaskIds.has(id)) continue;
        seen.add(id);
        taskIds.push(id);
      }
      if (taskIds.length > 0) {
        ensureRun(runId);
        conclusionItemsByRun.get(runId)!.push({ idx, taskIds });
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
      const planId = entry.item.plan_id;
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
        if (
          owner === "conclusion_card" &&
          !globallyClaimedByConfirm.has(taskId) &&
          !claimedInThisRunConclusion.has(taskId)
        ) {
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
