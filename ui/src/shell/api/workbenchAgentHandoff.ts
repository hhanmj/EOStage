/**
 * Explicit, isolated two-way handoff model between Manual Map Workbench and Agent Chat/Map.
 *
 * The composer never carries a scene-list attachment. An explicit click asks the
 * backend to clone the complete frozen Manual Workbench batch into the target
 * Agent session; this snapshot only owns the pending chip and reverse-sync data.
 */

import type { Bbox, SceneRow } from "../../lib/bridge.ts";

export interface WorkbenchHandoffSnapshot {
  id: string;
  /** Frozen Manual Workbench batch cloned by the explicit backend command. */
  sourceBatchId: string;
  /** Detached Agent-session batch identity, present after backend import. */
  importedBatchId?: string;
  sourceId: string;
  sourceLabel: string;
  totalCount: number;
  scenes: SceneRow[];
  selectedSceneIds: string[];
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  capturedAtMs: number;
}

export interface ManualWorkbenchHandoffAvailability {
  hasResults: boolean;
  sourceId: string;
  sourceLabel: string;
  loadedCount: number;
  totalCount: number;
  selectedCount: number;
}

export interface CreateWorkbenchHandoffInput {
  sourceBatchId?: string;
  importedBatchId?: string;
  sourceId: string;
  sourceLabel: string;
  scenes: readonly SceneRow[];
  totalCount?: number | null;
  checkedSceneIds?: ReadonlySet<string> | readonly string[] | null;
  workingAoi?: Bbox | null;
  workingGeometry?: Record<string, unknown> | null;
  aoiLabel?: string | null;
  nowMs?: number;
}

function cloneBbox(bbox: Bbox | null | undefined): Bbox | null {
  if (!bbox) return null;
  if (
    !Number.isFinite(bbox.west) ||
    !Number.isFinite(bbox.south) ||
    !Number.isFinite(bbox.east) ||
    !Number.isFinite(bbox.north)
  ) {
    return null;
  }
  return {
    west: bbox.west,
    south: bbox.south,
    east: bbox.east,
    north: bbox.north,
    ...(bbox.crs ? { crs: bbox.crs } : {}),
  };
}

function cloneGeometry(
  geometry: Record<string, unknown> | null | undefined
): Record<string, unknown> | null {
  if (!geometry || typeof geometry !== "object" || Array.isArray(geometry)) return null;
  try {
    return JSON.parse(JSON.stringify(geometry)) as Record<string, unknown>;
  } catch {
    return null;
  }
}

function cloneSceneRow(scene: SceneRow): SceneRow {
  return {
    ...scene,
    footprint_bbox: cloneBbox(scene.footprint_bbox),
    footprint_geojson:
      scene.footprint_geojson && typeof scene.footprint_geojson === "object"
        ? (cloneGeometry(scene.footprint_geojson as Record<string, unknown>) as SceneRow["footprint_geojson"])
        : scene.footprint_geojson,
  };
}

function normalizeSelectedIds(
  checkedSceneIds: ReadonlySet<string> | readonly string[] | null | undefined
): string[] {
  if (!checkedSceneIds) return [];
  const raw = Array.isArray(checkedSceneIds)
    ? checkedSceneIds
    : Array.from(checkedSceneIds);
  const seen = new Set<string>();
  const out: string[] = [];
  for (const id of raw) {
    const trimmed = typeof id === "string" ? id.trim() : "";
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

let handoffSeq = 0;

/** Captures a detached snapshot for the pending chip and reverse sync. */
export function createWorkbenchHandoffSnapshot(
  input: CreateWorkbenchHandoffInput
): WorkbenchHandoffSnapshot | null {
  if (!input.scenes || input.scenes.length === 0) return null;
  const nowMs = typeof input.nowMs === "number" && Number.isFinite(input.nowMs) ? input.nowMs : Date.now();
  handoffSeq += 1;
  const clonedScenes = input.scenes.map(cloneSceneRow);
  const loadedCount = clonedScenes.length;
  const rawTotal =
    typeof input.totalCount === "number" && Number.isFinite(input.totalCount) && input.totalCount > 0
      ? Math.floor(input.totalCount)
      : loadedCount;
  const totalCount = Math.max(loadedCount, rawTotal);
  const selectedSceneIds = normalizeSelectedIds(input.checkedSceneIds);

  return {
    id: `wb-handoff-${nowMs.toString(36)}-${handoffSeq}`,
    sourceBatchId: (input.sourceBatchId || "").trim(),
    ...(input.importedBatchId ? { importedBatchId: input.importedBatchId.trim() } : {}),
    sourceId: (input.sourceId || "").trim(),
    sourceLabel: (input.sourceLabel || input.sourceId || "").trim(),
    totalCount,
    scenes: clonedScenes,
    selectedSceneIds,
    workingAoi: cloneBbox(input.workingAoi),
    workingGeometry: cloneGeometry(input.workingGeometry),
    aoiLabel: (input.aoiLabel || "").trim(),
    capturedAtMs: nowMs,
  };
}

/** Lightweight metadata for Entry A/B without leaking scene payloads. */
export function computeManualWorkbenchHandoffAvailability(input: {
  sourceId: string;
  sourceLabel: string;
  loadedCount: number;
  totalCount?: number | null;
  selectedCount?: number | null;
}): ManualWorkbenchHandoffAvailability {
  const loaded = Math.max(0, Math.floor(input.loadedCount || 0));
  const rawTotal =
    typeof input.totalCount === "number" && Number.isFinite(input.totalCount) && input.totalCount > 0
      ? Math.floor(input.totalCount)
      : loaded;
  const totalCount = loaded > 0 ? Math.max(loaded, rawTotal) : 0;
  const selectedCount = loaded > 0 ? Math.max(0, Math.floor(input.selectedCount || 0)) : 0;
  return {
    hasResults: loaded > 0,
    sourceId: (input.sourceId || "").trim(),
    sourceLabel: (input.sourceLabel || input.sourceId || "").trim(),
    loadedCount: loaded,
    totalCount,
    selectedCount,
  };
}

/** Resolves explicit and all-matching Manual Workbench selections to scene IDs. */
export function resolveManualWorkbenchHandoffSelectedSceneIds(input: {
  scenes: readonly SceneRow[];
  checkedSceneIds: ReadonlySet<string> | readonly string[];
  allMatchingSelected: boolean;
  excludedSceneIds: ReadonlySet<string>;
}): string[] {
  if (!input.allMatchingSelected) return normalizeSelectedIds(input.checkedSceneIds);
  return input.scenes
    .filter(
      (scene) =>
        !input.excludedSceneIds.has(scene.scene_id) &&
        !input.excludedSceneIds.has(scene.product_key ?? "")
    )
    .map((scene) => scene.scene_id)
    .filter((id) => id.trim().length > 0);
}

/** Keeps the composer chip aligned with the backend pagination total. */
export function resolveAgentComposerTotalSceneCount(input: {
  effectiveBatchTotalCount?: number | null;
  effectiveScenesLength: number;
}): number {
  const loaded = Math.max(0, Math.floor(input.effectiveScenesLength || 0));
  const total =
    typeof input.effectiveBatchTotalCount === "number" &&
    Number.isFinite(input.effectiveBatchTotalCount) &&
    input.effectiveBatchTotalCount > 0
      ? Math.floor(input.effectiveBatchTotalCount)
      : 0;
  if (loaded === 0 && total === 0) return 0;
  return Math.max(total, loaded);
}

/** Pre-handoff Agent workspace AOI/filter snapshot so Toggle OFF restores prior state cleanly. */
export interface HandoffPreStateSnapshot {
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  activeBatchFilter?: "all" | string;
}

/** `null` scope is a brand-new draft; otherwise the owning Agent session. */
export interface ScopedWorkbenchHandoff {
  scopeSessionId: string | null;
  snapshot: WorkbenchHandoffSnapshot;
  preState?: HandoffPreStateSnapshot;
}

export function resolvePendingWorkbenchHandoffForSession(
  scoped: ScopedWorkbenchHandoff | null,
  activeSessionId: string | null
): WorkbenchHandoffSnapshot | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === activeSessionId ? scoped.snapshot : null;
}

export function dismissScopedWorkbenchHandoff(
  scoped: ScopedWorkbenchHandoff | null,
  expectedSnapshotId?: string
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  if (expectedSnapshotId && scoped.snapshot.id !== expectedSnapshotId) {
    return scoped;
  }
  return null;
}

export function reconcileScopedWorkbenchHandoffOnSessionChange(
  scoped: ScopedWorkbenchHandoff | null,
  nextSessionId: string | null
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === nextSessionId ? scoped : null;
}

export function rebindScopedWorkbenchHandoffOnSessionCreated(
  scoped: ScopedWorkbenchHandoff | null,
  newSessionId: string
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  if (scoped.scopeSessionId === null) {
    return {
      scopeSessionId: newSessionId,
      snapshot: scoped.snapshot,
      ...(scoped.preState ? { preState: scoped.preState } : {}),
    };
  }
  return scoped;
}

export function clearScopedWorkbenchHandoffForSession(
  scoped: ScopedWorkbenchHandoff | null,
  sessionId: string | null
): ScopedWorkbenchHandoff | null {
  if (!scoped) return null;
  return scoped.scopeSessionId === sessionId ? null : scoped;
}

/** Restores a failed queued/steering handoff without replacing a newer one. */
export function restoreScopedWorkbenchHandoffIfEmpty(
  current: ScopedWorkbenchHandoff | null,
  snapshot: WorkbenchHandoffSnapshot,
  activeSessionId: string | null
): ScopedWorkbenchHandoff {
  if (current && current.scopeSessionId === activeSessionId) {
    return current;
  }
  return { scopeSessionId: activeSessionId, snapshot };
}

/**
 * Production-owned lifecycle orchestration for explicit handoffs. All callers
 * use the same semantic operations so generation invalidation and backend
 * mutation ordering cannot drift between New Chat, session switches, clears,
 * and imports.
 */
export interface WorkbenchHandoffOrchestrator {
  newChat(): void;
  switchSession(): void;
  clear<T>(persist: () => Promise<T>): Promise<T>;
  initializeSession<T>(initialize: () => Promise<T>): Promise<T | undefined>;
  activateBatch<T>(activate: () => Promise<T>): Promise<T | undefined>;
  importBatch<T, R>(
    execute: () => Promise<T>,
    commit: (value: T) => R
  ): Promise<R | undefined>;
}

export function createWorkbenchHandoffOrchestrator(): WorkbenchHandoffOrchestrator {
  let generation = 0;
  let queue: Promise<unknown> = Promise.resolve();
  const invalidate = () => {
    generation += 1;
  };
  const enqueue = <T>(task: () => Promise<T>): Promise<T> => {
    const next = queue.then(task, task);
    queue = next.catch(() => {});
    return next;
  };
  const runCurrent = <T>(execute: () => Promise<T>): Promise<T | undefined> => {
    const operationGeneration = ++generation;
    return enqueue(async () => {
      if (generation !== operationGeneration) return undefined;
      const value = await execute();
      return generation === operationGeneration ? value : undefined;
    });
  };
  return {
    newChat: invalidate,
    switchSession: invalidate,
    clear: (persist) => {
      invalidate();
      return enqueue(persist);
    },
    initializeSession: runCurrent,
    activateBatch: runCurrent,
    importBatch: (execute, commit) => {
      const importGeneration = ++generation;
      return enqueue(async () => {
        if (generation !== importGeneration) return undefined;
        const value = await execute();
        if (generation !== importGeneration) return undefined;
        return commit(value);
      });
    },
  };
}

export interface AgentDraftWorkspaceLike {
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  scenes?: SceneRow[];
  batchTotalCount?: number;
  resourceId?: string | null;
}

/** Resolves reverse sync ("同步到地图工作台") from the active session or draft. */
export function resolveAgentReverseSyncFromWorkspace(input: {
  sessionId: string | null;
  sessionWorkspace: {
    workingAoi: Bbox | null;
    workingGeometry: Record<string, unknown> | null;
    aoiLabel: string;
    resourceId: string | null;
    batchId: string | null;
    scenes?: SceneRow[];
    batches?: Array<{
      batchId: string;
      resourceId: string | null;
      revision: number;
      scenes: SceneRow[];
    }>;
  } | null;
  draftWorkspace: AgentDraftWorkspaceLike;
  targetResourceId?: string | null;
  targetBatchId?: string | null;
}): {
  targetAoi: Bbox | null;
  targetGeo: Record<string, unknown> | null;
  targetLabel: string;
  resolvedBatchEntry: {
    batchId: string;
    resourceId: string | null;
    revision: number;
    scenes: SceneRow[];
  } | null;
  resolvedResourceId: string | null;
  resolvedBatchId: string | null;
  syncedScenes: SceneRow[];
} {
  const { sessionId: sid, sessionWorkspace: ws, draftWorkspace: draft, targetResourceId, targetBatchId } = input;
  const targetAoi = sid ? (ws?.workingAoi ?? null) : draft.workingAoi;
  const targetGeo = sid ? (ws?.workingGeometry ?? null) : draft.workingGeometry;
  const targetLabel = sid ? (ws?.aoiLabel ?? "") : draft.aoiLabel;
  const resolvedBatchEntry = targetBatchId
    ? ws?.batches?.find((b) => b.batchId === targetBatchId) ?? null
    : (ws?.batches?.find((b) => b.batchId === ws?.batchId) ?? null);
  const resolvedResourceId =
    targetResourceId ??
    resolvedBatchEntry?.resourceId ??
    (sid ? ws?.resourceId : draft.resourceId) ??
    null;
  const resolvedBatchId =
    targetBatchId ??
    resolvedBatchEntry?.batchId ??
    ws?.batchId ??
    null;
  const syncedScenes =
    resolvedBatchEntry?.scenes ?? (sid ? (ws?.scenes ?? []) : (draft.scenes ?? []));
  return {
    targetAoi,
    targetGeo,
    targetLabel,
    resolvedBatchEntry,
    resolvedResourceId,
    resolvedBatchId,
    syncedScenes,
  };
}
