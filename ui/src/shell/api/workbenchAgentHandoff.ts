/**
 * Explicit, isolated two-way handoff model between Manual Map Workbench and Agent Chat/Map.
 *
 * The composer never carries a scene-list attachment. An explicit click asks the
 * backend to clone the complete frozen Manual Workbench batch into the target
 * Agent session; this snapshot only owns the pending chip and reverse-sync data.
 */

import type { Bbox, SceneRow } from "../../lib/bridge.ts";
import type { RowTaskState } from "./types.ts";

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
  sourceBatchId?: string | null;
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
    rowStates?: Map<string, RowTaskState>;
    batchTotalCount?: number;
    batches?: Array<{
      batchId: string;
      resourceId: string | null;
      revision: number;
      scenes: SceneRow[];
      rowStates?: Map<string, RowTaskState>;
      totalCount?: number;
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
    rowStates?: Map<string, RowTaskState>;
    totalCount?: number;
  } | null;
  resolvedResourceId: string | null;
  resolvedBatchId: string | null;
  resolvedBatchRevision: number;
  resolvedBatchTotalCount: number;
  resolvedRowStates: Map<string, RowTaskState>;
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
    (sid ? ws?.batchId : draft.sourceBatchId?.trim() || null) ??
    null;
  const syncedScenes =
    resolvedBatchEntry?.scenes ?? (sid ? (ws?.scenes ?? []) : (draft.scenes ?? []));
  const rawTotal =
    resolvedBatchEntry?.totalCount ??
    (sid ? ws?.batchTotalCount : draft.batchTotalCount) ??
    syncedScenes.length;
  const resolvedBatchTotalCount =
    typeof rawTotal === "number" && Number.isFinite(rawTotal) && rawTotal >= syncedScenes.length
      ? Math.floor(rawTotal)
      : syncedScenes.length;
  const resolvedBatchRevision =
    typeof resolvedBatchEntry?.revision === "number" && Number.isFinite(resolvedBatchEntry.revision)
      ? resolvedBatchEntry.revision
      : 0;
  const resolvedRowStates = new Map<string, RowTaskState>(
    resolvedBatchEntry?.rowStates ?? (sid ? ws?.rowStates : undefined) ?? []
  );
  return {
    targetAoi,
    targetGeo,
    targetLabel,
    resolvedBatchEntry,
    resolvedResourceId,
    resolvedBatchId,
    resolvedBatchRevision,
    resolvedBatchTotalCount,
    resolvedRowStates,
    syncedScenes,
  };
}

/**
 * Unwraps Feature/FeatureCollection payloads to a Polygon/MultiPolygon suitable
 * for authoritative `setWorkingAoi` persistence, falling back to a rectangular
 * Polygon derived from `bbox`.
 */
export function normalizeReverseSyncPolygonGeometry(
  geometry: Record<string, unknown> | null | undefined,
  bbox: Bbox | null | undefined
): Record<string, unknown> | null {
  const unwrap = (raw: unknown): Record<string, unknown> | null => {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
    const obj = raw as Record<string, unknown>;
    if (obj.type === "Polygon" || obj.type === "MultiPolygon") {
      return cloneGeometry(obj);
    }
    if (obj.type === "Feature") {
      return unwrap(obj.geometry);
    }
    if (obj.type === "FeatureCollection" && Array.isArray(obj.features) && obj.features.length > 0) {
      return unwrap((obj.features[0] as Record<string, unknown> | undefined)?.geometry ?? obj.features[0]);
    }
    return null;
  };
  const unwrapped = unwrap(geometry);
  if (unwrapped) return unwrapped;
  const validBbox = cloneBbox(bbox);
  if (!validBbox || validBbox.east <= validBbox.west || validBbox.north <= validBbox.south) {
    return null;
  }
  return {
    type: "Polygon",
    coordinates: [[
      [validBbox.west, validBbox.south],
      [validBbox.east, validBbox.south],
      [validBbox.east, validBbox.north],
      [validBbox.west, validBbox.north],
      [validBbox.west, validBbox.south],
    ]],
  };
}

/** Computes an EPSG:4326 bounding box directly from Polygon/MultiPolygon coordinate rings. */
export function computeBboxFromPolygonGeometry(
  geometry: Record<string, unknown> | null | undefined
): Bbox | null {
  const unwrapped = normalizeReverseSyncPolygonGeometry(geometry, null);
  if (!unwrapped) return null;
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  const visit = (node: unknown) => {
    if (!Array.isArray(node)) return;
    if (
      node.length >= 2 &&
      typeof node[0] === "number" &&
      typeof node[1] === "number" &&
      Number.isFinite(node[0]) &&
      Number.isFinite(node[1])
    ) {
      const lng = node[0];
      const lat = node[1];
      if (lng < west) west = lng;
      if (lat < south) south = lat;
      if (lng > east) east = lng;
      if (lat > north) north = lat;
      return;
    }
    for (const child of node) visit(child);
  };
  visit(unwrapped.coordinates);
  if (![west, south, east, north].every(Number.isFinite)) return null;
  if (east <= west || north <= south) return null;
  return { west, south, east, north, crs: "EPSG:4326" };
}

/** Computes a valid EPSG:4326 union bbox covering the synced AOI and scene extents. */
export function computeBboxUnionForSync(
  aoi: Bbox | null | undefined,
  scenes: readonly SceneRow[]
): Bbox | null {
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  const include = (candidate: Bbox | null | undefined) => {
    const b = cloneBbox(candidate);
    if (!b || b.east < b.west || b.north < b.south) return;
    if (b.west < west) west = b.west;
    if (b.south < south) south = b.south;
    if (b.east > east) east = b.east;
    if (b.north > north) north = b.north;
  };
  include(aoi);
  for (const scene of scenes) {
    include(scene.footprint_bbox);
  }
  if (![west, south, east, north].every(Number.isFinite)) return null;
  return { west, south, east, north, crs: "EPSG:4326" };
}

const NISAR_PRODUCT_LEVEL_TOKENS = new Set([
  "RSLC",
  "GSLC",
  "GCOV",
  "GUNW",
  "GOFF",
  "SME2",
]);

function extractNisarLevelFromProductType(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const upper = raw.trim().toUpperCase();
  if (NISAR_PRODUCT_LEVEL_TOKENS.has(upper)) return upper;
  for (const token of NISAR_PRODUCT_LEVEL_TOKENS) {
    if (
      upper.endsWith(`_${token}`) ||
      upper.endsWith(`-${token}`) ||
      upper.includes(`_${token}_`)
    ) {
      return token;
    }
  }
  return null;
}

/** Infers consistent search parameters (product level/type and date span) from synced scenes. */
export function inferSearchParamsFromSyncedScenes(
  resourceId: string | null | undefined,
  scenes: readonly SceneRow[]
): {
  productType: string | null;
  nisarProductLevel: string | null;
  startDate: string | null;
  endDate: string | null;
} {
  if (!scenes.length) {
    return { productType: null, nisarProductLevel: null, startDate: null, endDate: null };
  }
  const isNisar =
    typeof resourceId === "string" && resourceId.startsWith("science.nisar.");
  let minDate: string | null = null;
  let maxDate: string | null = null;
  const rawProductTypes = new Set<string>();
  const nisarLevels = new Set<string>();

  for (const scene of scenes) {
    const dt = typeof scene.acquisition_datetime === "string" ? scene.acquisition_datetime.trim() : "";
    const isoDayMatch = dt.match(/^(\d{4}-\d{2}-\d{2})/);
    if (isoDayMatch) {
      const day = isoDayMatch[1];
      if (!minDate || day < minDate) minDate = day;
      if (!maxDate || day > maxDate) maxDate = day;
    }
    const pt = typeof scene.product_type === "string" ? scene.product_type.trim() : "";
    if (pt) {
      rawProductTypes.add(pt);
      if (isNisar) {
        const lvl = extractNisarLevelFromProductType(pt);
        if (lvl) nisarLevels.add(lvl);
      }
    }
  }

  const nisarProductLevel =
    isNisar && nisarLevels.size === 1 ? Array.from(nisarLevels)[0] : null;
  const productType =
    nisarProductLevel ??
    (rawProductTypes.size === 1 ? Array.from(rawProductTypes)[0] : null);

  return {
    productType,
    nisarProductLevel,
    startDate: minDate,
    endDate: maxDate,
  };
}
