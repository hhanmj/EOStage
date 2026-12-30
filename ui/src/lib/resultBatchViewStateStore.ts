/**
 * Single Source of Truth (SSOT) store for per-batch result-list view state and
 * shared multi-source batch color palette across:
 * - Map Workbench (`ManualWorkbench`)
 * - Agent Split-Screen & Results Deck (`DesktopAgentWorkbench` / `AgentUnifiedResultsDeck`)
 *
 * Bounded by an LRU cap (`MAX_RESULT_BATCH_VIEW_STATES = 64`) so switching datasets
 * or navigating across surfaces never resets grouping mode, collapsed track groups,
 * sort order, checked scenes, filter text, or scroll position — while preventing
 * unbounded memory growth.
 */

import type { ResultGroupingMode } from "../shell/api/resultGrouping.ts";
import type { SortKey } from "../shell/api/resultListLogic.ts";

export const MAX_RESULT_BATCH_VIEW_STATES = 64;

/**
 * Shared non-active overlay palette used identically by:
 * - Map Workbench non-active background capsules (`ManualWorkbench`)
 * - Background dashed map overlays and bottom-left dashed legend swatches (`WorkbenchMap`)
 *
 * Strictly excludes Ascending blue (`#2563eb` / `#3b82f6`), Descending orange
 * (`#ea580c` / `#f97316`), Optical purple (`#8b5cf6` / `#7c3aed`), and General
 * cyan (`#22d3ee`) while maintaining >= 3.0:1 WCAG contrast on both dark/satellite
 * (`#1e1e1e`, `#2b2b2b`, `#1c3124`, `#0b1d26`) and light (`#f8fafc`, `#eaeaea`)
 * basemaps, with high pairwise CIE76 perceptual separation (>= 35 deltaE).
 */
export const MULTI_SOURCE_BATCH_COLORS = [
  "#737e8c", // cool scientific slate
  "#059669", // emerald
  "#e11d74", // rose-magenta
  "#9c7d1c", // ochre-gold
  "#5d8f1d", // olive-lime
  "#c06860", // terracotta-coral
] as const;

export function getMultiSourceBatchColor(index: number): string {
  const len = MULTI_SOURCE_BATCH_COLORS.length;
  const safeIdx = ((Math.trunc(index) % len) + len) % len;
  return MULTI_SOURCE_BATCH_COLORS[safeIdx];
}

/**
 * Pick the first palette color not currently used by any existing batch capsule.
 * Prevents duplicate colors when an earlier capsule is deleted and a new batch is added.
 */
export function pickNextMultiSourceBatchColor(usedColors: Iterable<string>): string {
  const used = new Set<string>();
  let count = 0;
  for (const color of usedColors) {
    const normalized = color.trim().toLowerCase();
    if (normalized) used.add(normalized);
    count += 1;
  }
  for (const candidate of MULTI_SOURCE_BATCH_COLORS) {
    if (!used.has(candidate.toLowerCase())) {
      return candidate;
    }
  }
  return getMultiSourceBatchColor(count);
}

export interface ResultBatchViewState {
  groupMode: ResultGroupingMode;
  sortBy?: SortKey;
  sortDir?: "asc" | "desc";
  collapsedGroupKeys: string[];
  hiddenGroupKeys?: string[];
  soloGroupKey?: string | null;
  filterText?: string;
  scrollTop?: number;
  checkedSceneIds: string[];
  /** Explicit flag indicating the user toggled collapse/expand for this batch. */
  userToggledGroups?: boolean;
}

export interface ResultBatchViewStatePatch {
  groupMode?: ResultGroupingMode;
  sortBy?: SortKey;
  sortDir?: "asc" | "desc";
  collapsedGroupKeys?: readonly string[];
  hiddenGroupKeys?: readonly string[];
  soloGroupKey?: string | null;
  filterText?: string;
  scrollTop?: number;
  checkedSceneIds?: readonly string[];
  userToggledGroups?: boolean;
}

const DEFAULT_VIEW_STATE: ResultBatchViewState = {
  groupMode: "flat",
  collapsedGroupKeys: [],
  checkedSceneIds: [],
};

function normalizeBatchId(batchId: string | null | undefined): string {
  return typeof batchId === "string" ? batchId.trim() : "";
}

/**
 * Surface-namespaced view-state key for Map Workbench so edits or Agent session
 * deletion can never collide across surfaces sharing a raw backend `batchId`.
 */
export function workbenchBatchViewKey(batchId: string | null | undefined): string {
  const key = normalizeBatchId(batchId);
  if (!key) return "";
  if (key.startsWith("workbench:")) return key;
  return `workbench:${key}`;
}

/**
 * Surface-namespaced view-state key for a specific Agent session batch.
 */
export function agentBatchViewKey(
  sessionId: string | null | undefined,
  batchId: string | null | undefined,
): string {
  const key = normalizeBatchId(batchId);
  if (!key) return "";
  if (key.startsWith("agent:") || key.startsWith("agent-all:")) return key;
  const sid = normalizeBatchId(sessionId) || "draft";
  return `agent:${sid}:${key}`;
}

/**
 * Dedicated merged-tab view-state key for an Agent session's "all" tab.
 */
export function agentMergedBatchViewKey(sessionId: string | null | undefined): string {
  const sid = normalizeBatchId(sessionId) || "draft";
  return `agent-all:${sid}`;
}

function dedupeStrings(values: readonly string[] | undefined): string[] {
  if (!values || values.length === 0) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of values) {
    const val = typeof raw === "string" ? raw.trim() : "";
    if (!val || seen.has(val)) continue;
    seen.add(val);
    out.push(val);
  }
  return out;
}

function cloneViewState(state: ResultBatchViewState): ResultBatchViewState {
  return {
    groupMode: state.groupMode,
    ...(state.sortBy !== undefined ? { sortBy: state.sortBy } : {}),
    ...(state.sortDir !== undefined ? { sortDir: state.sortDir } : {}),
    collapsedGroupKeys: [...state.collapsedGroupKeys],
    ...(state.hiddenGroupKeys && state.hiddenGroupKeys.length > 0
      ? { hiddenGroupKeys: [...state.hiddenGroupKeys] }
      : {}),
    ...(state.soloGroupKey ? { soloGroupKey: state.soloGroupKey } : {}),
    ...(state.filterText !== undefined ? { filterText: state.filterText } : {}),
    ...(state.scrollTop !== undefined ? { scrollTop: state.scrollTop } : {}),
    checkedSceneIds: [...state.checkedSceneIds],
    ...(state.userToggledGroups !== undefined ? { userToggledGroups: state.userToggledGroups } : {}),
  };
}

class ResultBatchViewStateStore {
  private readonly entries = new Map<string, ResultBatchViewState>();
  private readonly listeners = new Set<() => void>();
  private version = 0;

  getVersion(): number {
    return this.version;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  private emit(): void {
    this.version += 1;
    for (const listener of this.listeners) {
      try {
        listener();
      } catch {
        // Isolate subscriber errors so sibling surfaces stay consistent.
      }
    }
  }

  private touch(key: string, value: ResultBatchViewState): void {
    this.entries.delete(key);
    this.entries.set(key, value);
    while (this.entries.size > MAX_RESULT_BATCH_VIEW_STATES) {
      const oldestKey = this.entries.keys().next().value;
      if (oldestKey === undefined) break;
      this.entries.delete(oldestKey);
    }
  }

  get(batchId: string | null | undefined): ResultBatchViewState | null {
    const key = normalizeBatchId(batchId);
    if (!key) return null;
    const found = this.entries.get(key);
    if (!found) return null;
    // Promote on read so actively toggled batches remain warm in the LRU window.
    this.entries.delete(key);
    this.entries.set(key, found);
    return cloneViewState(found);
  }

  /** Read without mutating LRU order or triggering listeners (safe inside React render). */
  peek(batchId: string | null | undefined): ResultBatchViewState | null {
    const key = normalizeBatchId(batchId);
    if (!key) return null;
    const found = this.entries.get(key);
    return found ? cloneViewState(found) : null;
  }

  update(batchId: string | null | undefined, patch: ResultBatchViewStatePatch): ResultBatchViewState | null {
    const key = normalizeBatchId(batchId);
    if (!key) return null;
    const prev = this.entries.get(key) ?? cloneViewState(DEFAULT_VIEW_STATE);
    const nextHiddenGroupKeys =
      patch.hiddenGroupKeys !== undefined
        ? dedupeStrings(patch.hiddenGroupKeys)
        : prev.hiddenGroupKeys
          ? [...prev.hiddenGroupKeys]
          : [];
    const nextSoloGroupKey =
      patch.soloGroupKey !== undefined
        ? typeof patch.soloGroupKey === "string" && patch.soloGroupKey.trim().length > 0
          ? patch.soloGroupKey.trim()
          : null
        : (prev.soloGroupKey ?? null);

    const next: ResultBatchViewState = {
      groupMode: patch.groupMode ?? prev.groupMode,
      ...(patch.sortBy !== undefined
        ? { sortBy: patch.sortBy }
        : prev.sortBy !== undefined
          ? { sortBy: prev.sortBy }
          : {}),
      ...(patch.sortDir !== undefined
        ? { sortDir: patch.sortDir }
        : prev.sortDir !== undefined
          ? { sortDir: prev.sortDir }
          : {}),
      collapsedGroupKeys:
        patch.collapsedGroupKeys !== undefined
          ? dedupeStrings(patch.collapsedGroupKeys)
          : [...prev.collapsedGroupKeys],
      ...(nextHiddenGroupKeys.length > 0 ? { hiddenGroupKeys: nextHiddenGroupKeys } : {}),
      ...(nextSoloGroupKey ? { soloGroupKey: nextSoloGroupKey } : {}),
      ...(patch.filterText !== undefined
        ? { filterText: patch.filterText }
        : prev.filterText !== undefined
          ? { filterText: prev.filterText }
          : {}),
      ...(patch.scrollTop !== undefined
        ? { scrollTop: Math.max(0, Number.isFinite(patch.scrollTop) ? patch.scrollTop : 0) }
        : prev.scrollTop !== undefined
          ? { scrollTop: prev.scrollTop }
          : {}),
      checkedSceneIds:
        patch.checkedSceneIds !== undefined
          ? dedupeStrings(patch.checkedSceneIds)
          : [...prev.checkedSceneIds],
      ...(patch.userToggledGroups !== undefined
        ? { userToggledGroups: patch.userToggledGroups }
        : prev.userToggledGroups !== undefined
          ? { userToggledGroups: prev.userToggledGroups }
          : {}),
    };

    const unchanged =
      this.entries.has(key) &&
      prev.groupMode === next.groupMode &&
      prev.sortBy === next.sortBy &&
      prev.sortDir === next.sortDir &&
      prev.filterText === next.filterText &&
      prev.scrollTop === next.scrollTop &&
      prev.userToggledGroups === next.userToggledGroups &&
      (prev.soloGroupKey ?? null) === (next.soloGroupKey ?? null) &&
      arraysEqual(prev.hiddenGroupKeys ?? [], next.hiddenGroupKeys ?? []) &&
      arraysEqual(prev.collapsedGroupKeys, next.collapsedGroupKeys) &&
      arraysEqual(prev.checkedSceneIds, next.checkedSceneIds);

    this.touch(key, next);
    if (!unchanged) {
      this.emit();
    }
    return cloneViewState(next);
  }

  copy(fromBatchId: string | null | undefined, toBatchId: string | null | undefined): ResultBatchViewState | null {
    const fromKey = normalizeBatchId(fromBatchId);
    const toKey = normalizeBatchId(toBatchId);
    if (!fromKey || !toKey) return null;
    if (fromKey === toKey) return this.peek(fromKey);
    const source = this.entries.get(fromKey);
    if (!source) return null;
    const cloned = cloneViewState(source);
    this.touch(toKey, cloned);
    this.emit();
    return cloneViewState(cloned);
  }

  pruneCheckedIds(batchId: string | null | undefined, idsToRemove: readonly string[]): boolean {
    const key = normalizeBatchId(batchId);
    if (!key || idsToRemove.length === 0) return false;
    const prev = this.entries.get(key);
    if (!prev || prev.checkedSceneIds.length === 0) return false;
    const removeSet = new Set(idsToRemove);
    const nextIds = prev.checkedSceneIds.filter((id) => !removeSet.has(id));
    if (nextIds.length === prev.checkedSceneIds.length) return false;
    this.touch(key, { ...prev, checkedSceneIds: nextIds });
    this.emit();
    return true;
  }

  delete(batchId: string | null | undefined): boolean {
    const key = normalizeBatchId(batchId);
    if (!key) return false;
    const removed = this.entries.delete(key);
    if (removed) this.emit();
    return removed;
  }

  deleteByPrefix(prefix: string): number {
    const cleanPrefix = normalizeBatchId(prefix);
    if (!cleanPrefix) return 0;
    let removed = 0;
    for (const key of Array.from(this.entries.keys())) {
      if (key.startsWith(cleanPrefix)) {
        this.entries.delete(key);
        removed += 1;
      }
    }
    if (removed > 0) this.emit();
    return removed;
  }

  size(): number {
    return this.entries.size;
  }

  clear(): void {
    if (this.entries.size === 0) return;
    this.entries.clear();
    this.emit();
  }
}

function arraysEqual(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

const singletonStore = new ResultBatchViewStateStore();

export function getResultBatchViewState(batchId: string | null | undefined): ResultBatchViewState | null {
  return singletonStore.get(batchId);
}

export function peekResultBatchViewState(batchId: string | null | undefined): ResultBatchViewState | null {
  return singletonStore.peek(batchId);
}

export function updateResultBatchViewState(
  batchId: string | null | undefined,
  patch: ResultBatchViewStatePatch,
): ResultBatchViewState | null {
  return singletonStore.update(batchId, patch);
}

export function setResultBatchGroupMode(
  batchId: string | null | undefined,
  groupMode: ResultGroupingMode,
): void {
  singletonStore.update(batchId, { groupMode });
}

export function setResultBatchCollapsedKeys(
  batchId: string | null | undefined,
  collapsedKeys: ReadonlySet<string> | readonly string[],
  userToggledGroups = true,
): void {
  const list = Array.isArray(collapsedKeys) ? collapsedKeys : Array.from(collapsedKeys);
  singletonStore.update(batchId, { collapsedGroupKeys: list, userToggledGroups });
}

export function setResultBatchSort(
  batchId: string | null | undefined,
  sortBy: SortKey,
  sortDir: "asc" | "desc",
): void {
  singletonStore.update(batchId, { sortBy, sortDir });
}

export function setResultBatchCheckedIds(
  batchId: string | null | undefined,
  checkedIds: ReadonlySet<string> | readonly string[],
): void {
  const list = Array.isArray(checkedIds) ? checkedIds : Array.from(checkedIds);
  singletonStore.update(batchId, { checkedSceneIds: list });
}

export function pruneResultBatchCheckedIds(
  batchId: string | null | undefined,
  idsToRemove: readonly string[],
): boolean {
  return singletonStore.pruneCheckedIds(batchId, idsToRemove);
}

export function setResultBatchGroupMapVisibility(
  batchId: string | null | undefined,
  visibility: {
    hiddenGroupKeys: ReadonlySet<string> | readonly string[];
    soloGroupKey: string | null;
  },
): void {
  const hidden = Array.isArray(visibility.hiddenGroupKeys)
    ? visibility.hiddenGroupKeys
    : Array.from(visibility.hiddenGroupKeys);
  singletonStore.update(batchId, {
    hiddenGroupKeys: hidden,
    soloGroupKey: visibility.soloGroupKey ?? null,
  });
}

export function setResultBatchScrollTop(
  batchId: string | null | undefined,
  scrollTop: number,
): void {
  singletonStore.update(batchId, { scrollTop });
}

export function setResultBatchFilterText(
  batchId: string | null | undefined,
  filterText: string,
): void {
  singletonStore.update(batchId, { filterText });
}

export function copyResultBatchViewState(
  fromBatchId: string | null | undefined,
  toBatchId: string | null | undefined,
): ResultBatchViewState | null {
  return singletonStore.copy(fromBatchId, toBatchId);
}

export function removeResultBatchViewState(batchId: string | null | undefined): boolean {
  return singletonStore.delete(batchId);
}

export function removeResultBatchViewStatesByPrefix(prefix: string): number {
  return singletonStore.deleteByPrefix(prefix);
}

export function subscribeResultBatchViewState(listener: () => void): () => void {
  return singletonStore.subscribe(listener);
}

export function getResultBatchViewStateStoreVersion(): number {
  return singletonStore.getVersion();
}

export function getResultBatchViewStateStoreSize(): number {
  return singletonStore.size();
}

export function clearResultBatchViewStateStoreForTest(): void {
  singletonStore.clear();
}
