import type { SceneRow } from "../../lib/bridge.ts";
import type { RowTaskState } from "./types.ts";

export type AgentBatchPage = {
  rows: Array<{ item_id: string }>;
  scenes: SceneRow[];
  total_count: number;
};

export function createSessionClearGenerations() {
  const generations = new Map<string, number>();
  return {
    current(sessionId: string): number {
      return generations.get(sessionId) ?? 0;
    },
    bump(sessionId: string): number {
      const next = (generations.get(sessionId) ?? 0) + 1;
      generations.set(sessionId, next);
      return next;
    },
  };
}

/** Runs one hydration attempt and discards it if that session was explicitly cleared. */
export async function hydrateAgentSessionBatchIfCurrent<T = unknown>(input: {
  sessionId: string;
  batchId: string;
  revision: number;
  resourceId: string | null;
  overrideTotalCount?: number | null;
  selectThisBatch?: boolean;
  isCurrent: () => boolean;
  isActiveSession?: () => boolean;
  getBatchPage: (batchId: string, revision: number, offset: number, limit: number) => Promise<AgentBatchPage>;
  upsertBatch: (sessionId: string, entry: {
    batchId: string;
    resourceId: string | null;
    revision: number;
    scenes: SceneRow[];
    rowStates: Map<string, RowTaskState>;
    totalCount: number;
    selectThisBatch?: boolean;
  }) => Promise<T>;
  onActiveSessionHydrated?: (saved: T) => void;
}): Promise<"hydrated" | "stale"> {
  const page = await input.getBatchPage(input.batchId, input.revision, 0, 250);
  if (!input.isCurrent()) return "stale";
  const nextRows = new Map<string, RowTaskState>();
  for (const row of page.rows) nextRows.set(row.item_id, row as RowTaskState);
  const resolvedTotal =
    typeof input.overrideTotalCount === "number" && input.overrideTotalCount > page.total_count
      ? input.overrideTotalCount
      : page.total_count;
  const saved = await input.upsertBatch(input.sessionId, {
    batchId: input.batchId,
    resourceId: input.resourceId,
    revision: input.revision,
    scenes: page.scenes,
    rowStates: nextRows,
    totalCount: resolvedTotal,
    selectThisBatch: input.selectThisBatch,
  });
  if (!input.isCurrent()) return "stale";
  if (input.onActiveSessionHydrated && (input.isActiveSession ? input.isActiveSession() : true)) {
    input.onActiveSessionHydrated(saved);
  }
  return "hydrated";
}
