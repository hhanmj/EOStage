import type { SceneRow } from "../../lib/bridge.ts";
import type { RowTaskState } from "./types.ts";

export type AgentBatchPage = {
  rows: Array<{ item_id: string }>;
  scenes: SceneRow[];
  total_count: number;
};

/** Runs one hydration attempt and discards it after an Agent-layer clear. */
export async function hydrateAgentSessionBatchIfCurrent(input: {
  sessionId: string;
  batchId: string;
  revision: number;
  resourceId: string | null;
  overrideTotalCount?: number | null;
  selectThisBatch?: boolean;
  isCurrent: () => boolean;
  getBatchPage: (batchId: string, revision: number, offset: number, limit: number) => Promise<AgentBatchPage>;
  upsertBatch: (sessionId: string, entry: {
    batchId: string;
    resourceId: string | null;
    revision: number;
    scenes: SceneRow[];
    rowStates: Map<string, RowTaskState>;
    totalCount: number;
    selectThisBatch?: boolean;
  }) => Promise<unknown>;
}): Promise<"hydrated" | "stale"> {
  const page = await input.getBatchPage(input.batchId, input.revision, 0, 250);
  if (!input.isCurrent()) return "stale";
  const nextRows = new Map<string, RowTaskState>();
  for (const row of page.rows) nextRows.set(row.item_id, row as RowTaskState);
  const resolvedTotal =
    typeof input.overrideTotalCount === "number" && input.overrideTotalCount > page.total_count
      ? input.overrideTotalCount
      : page.total_count;
  await input.upsertBatch(input.sessionId, {
    batchId: input.batchId,
    resourceId: input.resourceId,
    revision: input.revision,
    scenes: page.scenes,
    rowStates: nextRows,
    totalCount: resolvedTotal,
    selectThisBatch: input.selectThisBatch,
  });
  return input.isCurrent() ? "hydrated" : "stale";
}
