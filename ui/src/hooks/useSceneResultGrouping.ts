/**
 * Shared SSOT result grouping hook for both `ManualWorkbench` and `DesktopAgentWorkbench` /
 * `AgentUnifiedResultsDeck`.
 *
 * Owns grouping mode (`flat` / `frame` / `track`), collapsed group keys, group-level map
 * visibility (`Eye` / `Solo`), auto-clamping on capability changes, visibility reset on scope
 * changes or new searches, and auto-expansion when a scene is selected/located.
 */

import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { useI18n } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import {
  getResultBatchViewStateStoreVersion,
  peekResultBatchViewState,
  setResultBatchCollapsedKeys,
  setResultBatchGroupMapVisibility,
  setResultBatchGroupMode,
  subscribeResultBatchViewState,
} from "@/lib/resultBatchViewStateStore";
import {
  EMPTY_GROUP_MAP_VISIBILITY,
  countHiddenGroupsOnMap,
  filterStackScenesByVisibleMap,
  filterVisibleScenesForMap,
  groupScenesByMode,
  resolveSceneMapIdentity,
  sceneGroupKeyForMode,
  toggleGroupMapSolo,
  toggleGroupMapVisibility,
  type GroupMapVisibilityState,
  type ResultGroupingMode,
  type SceneStackGroup,
} from "@/shell/api/resultGrouping";

export interface UseSceneResultGroupingOptions {
  /**
   * Optional canonical batch identifier backing grouping mode and collapsed group keys
   * in the shared SSOT `resultBatchViewStateStore` so switching datasets or syncing across
   * Agent split-screen and Map Workbench never resets `"同轨"` or collapsed track groups.
   */
  batchId?: string | null;
  /** Sorted scenes used to build collapsible groups in the result list. */
  scenes: readonly SceneRow[];
  /** Base scenes rendered on the map before group-level Eye/Solo filtering. Defaults to `scenes`. */
  mapBaseScenes?: readonly SceneRow[];
  supportsStackGrouping: boolean;
  supportsTrackGrouping: boolean;
  /** Key whose change resets group-level Eye/Solo map visibility (e.g. source/batch/filter/session). */
  visibilityResetKey?: string;
  /** When transitioning from false to true, resets group-level Eye/Solo map visibility. */
  isSearching?: boolean;
  /** Scene ID whose enclosing group should automatically expand when selected/located. */
  autoExpandSceneId?: string | null;
  /** Optional sequence counter so re-locating the same scene also re-expands its group. */
  autoExpandSeq?: number;
}

export interface SceneResultGroupingState {
  groupingMode: ResultGroupingMode;
  setGroupingMode: (mode: ResultGroupingMode) => void;
  effectiveGroupingMode: ResultGroupingMode;
  supportsStackGrouping: boolean;
  supportsTrackGrouping: boolean;
  groups: SceneStackGroup[] | null;
  activeGroupKeys: string[];
  collapsedKeys: Set<string>;
  toggleGroupCollapse: (groupKey: string) => void;
  canToggleAllGroups: boolean;
  allGroupsCollapsed: boolean;
  handleToggleAllGroups: (overrideGroupKeys?: readonly string[]) => void;
  toggleAllGroupsTitle: string;
  groupMapVisibility: GroupMapVisibilityState;
  hiddenMapGroupCount: number;
  soloGroup: SceneStackGroup | null;
  mapVisibleScenes: SceneRow[];
  visibleMapSceneIdSet: Set<string>;
  filterVisibleStackScenes: (stack: readonly SceneRow[]) => SceneRow[];
  handleToggleGroupMapVisibility: (groupKey: string, overrideGroupKeys?: readonly string[]) => void;
  handleToggleGroupMapSolo: (groupKey: string) => void;
  handleRestoreAllMapGroups: () => void;
}

export function useSceneResultGrouping({
  batchId = null,
  scenes,
  mapBaseScenes,
  supportsStackGrouping,
  supportsTrackGrouping,
  visibilityResetKey = "",
  isSearching = false,
  autoExpandSceneId = null,
  autoExpandSeq = 0,
}: UseSceneResultGroupingOptions): SceneResultGroupingState {
  const { t, locale } = useI18n();
  const normalizedBatchId = typeof batchId === "string" ? batchId.trim() : "";
  const storeVersion = useSyncExternalStore(
    subscribeResultBatchViewState,
    getResultBatchViewStateStoreVersion,
    getResultBatchViewStateStoreVersion
  );

  const [localGroupingMode, setLocalGroupingMode] = useState<ResultGroupingMode>("flat");
  const [localCollapsedKeys, setLocalCollapsedKeys] = useState<Set<string>>(() => new Set());
  const [localGroupMapVisibility, setLocalGroupMapVisibility] = useState<GroupMapVisibilityState>(
    EMPTY_GROUP_MAP_VISIBILITY
  );

  const storedBatchState = useMemo(
    () => (normalizedBatchId ? peekResultBatchViewState(normalizedBatchId) : null),
    [normalizedBatchId, storeVersion]
  );

  const groupingMode: ResultGroupingMode = normalizedBatchId
    ? (storedBatchState?.groupMode ?? "flat")
    : localGroupingMode;

  const collapsedKeysSig = normalizedBatchId
    ? (storedBatchState?.collapsedGroupKeys.join("\0") ?? "")
    : "";
  const collapsedKeys = useMemo(
    () =>
      normalizedBatchId
        ? new Set(storedBatchState?.collapsedGroupKeys ?? [])
        : localCollapsedKeys,
    [normalizedBatchId, collapsedKeysSig, localCollapsedKeys]
  );

  const hiddenGroupKeysSig = normalizedBatchId
    ? (storedBatchState?.hiddenGroupKeys?.join("\0") ?? "")
    : "";
  const storedSoloGroupKey = normalizedBatchId ? (storedBatchState?.soloGroupKey ?? null) : null;
  const groupMapVisibility = useMemo<GroupMapVisibilityState>(
    () =>
      normalizedBatchId
        ? {
            hiddenGroupKeys: new Set(storedBatchState?.hiddenGroupKeys ?? []),
            soloGroupKey: storedSoloGroupKey,
          }
        : localGroupMapVisibility,
    [normalizedBatchId, hiddenGroupKeysSig, storedSoloGroupKey, localGroupMapVisibility]
  );

  const setGroupingMode = useCallback(
    (mode: ResultGroupingMode) => {
      if (normalizedBatchId) {
        setResultBatchGroupMode(normalizedBatchId, mode);
        return;
      }
      setLocalGroupingMode(mode);
    },
    [normalizedBatchId]
  );

  const effectiveGroupingMode: ResultGroupingMode = !supportsStackGrouping
    ? "flat"
    : groupingMode === "track" && !supportsTrackGrouping
      ? "frame"
      : groupingMode;

  const groups = useMemo(
    () => groupScenesByMode(scenes, effectiveGroupingMode, { sortByStackSize: true }),
    [effectiveGroupingMode, scenes, locale]
  );

  const activeGroupKeys = useMemo(
    () => (groups ? groups.map((g) => g.key) : []),
    [groups]
  );

  const hasOrphanedSoloKey = Boolean(
    groups !== null &&
      groups.length > 0 &&
      groupMapVisibility.soloGroupKey !== null &&
      !groups.some((g) => g.key === groupMapVisibility.soloGroupKey)
  );

  const effectiveGroupMapVisibility = useMemo<GroupMapVisibilityState>(
    () =>
      hasOrphanedSoloKey
        ? { hiddenGroupKeys: groupMapVisibility.hiddenGroupKeys, soloGroupKey: null }
        : groupMapVisibility,
    [hasOrphanedSoloKey, groupMapVisibility]
  );

  const hiddenMapGroupCount = useMemo(
    () => (groups ? countHiddenGroupsOnMap(effectiveGroupMapVisibility, activeGroupKeys) : 0),
    [groups, effectiveGroupMapVisibility, activeGroupKeys]
  );

  const soloGroup = useMemo(
    () =>
      effectiveGroupMapVisibility.soloGroupKey && groups
        ? groups.find((g) => g.key === effectiveGroupMapVisibility.soloGroupKey) ?? null
        : null,
    [effectiveGroupMapVisibility.soloGroupKey, groups]
  );

  const baseForMap = mapBaseScenes ?? scenes;
  const mapVisibleScenes = useMemo(
    () => filterVisibleScenesForMap(baseForMap, effectiveGroupingMode, effectiveGroupMapVisibility),
    [baseForMap, effectiveGroupingMode, effectiveGroupMapVisibility]
  );

  const visibleMapSceneIdSet = useMemo(
    () => new Set(mapVisibleScenes.map((s) => resolveSceneMapIdentity(s))),
    [mapVisibleScenes]
  );

  const filterVisibleStackScenes = useCallback(
    (stack: readonly SceneRow[]) => filterStackScenesByVisibleMap(stack, visibleMapSceneIdSet),
    [visibleMapSceneIdSet]
  );

  const toggleGroupCollapse = useCallback(
    (groupKey: string) => {
      if (normalizedBatchId) {
        const current = peekResultBatchViewState(normalizedBatchId);
        const next = new Set(current?.collapsedGroupKeys ?? []);
        if (next.has(groupKey)) next.delete(groupKey);
        else next.add(groupKey);
        setResultBatchCollapsedKeys(normalizedBatchId, next, true);
        return;
      }
      setLocalCollapsedKeys((prev) => {
        const next = new Set(prev);
        if (next.has(groupKey)) next.delete(groupKey);
        else next.add(groupKey);
        return next;
      });
    },
    [normalizedBatchId]
  );

  const canToggleAllGroups = Boolean(groups && groups.length > 1);
  const allGroupsCollapsed = Boolean(
    groups && groups.length > 1 && groups.every((g) => collapsedKeys.has(g.key))
  );

  const handleToggleAllGroups = useCallback(
    (overrideGroupKeys?: readonly string[]) => {
      const keys = overrideGroupKeys ?? activeGroupKeys;
      if (keys.length <= 1) return;
      if (normalizedBatchId) {
        const current = peekResultBatchViewState(normalizedBatchId);
        const prev = new Set(current?.collapsedGroupKeys ?? []);
        const allCollapsed = keys.every((k) => prev.has(k));
        setResultBatchCollapsedKeys(
          normalizedBatchId,
          allCollapsed ? [] : keys,
          true
        );
        return;
      }
      setLocalCollapsedKeys((prev) => {
        const allCollapsed = keys.every((k) => prev.has(k));
        if (allCollapsed) return new Set();
        return new Set(keys);
      });
    },
    [activeGroupKeys, normalizedBatchId]
  );

  const toggleAllGroupsTitle = !canToggleAllGroups
    ? t("mapWorkbench.results.collapseAllDisabledTitle")
    : allGroupsCollapsed
      ? t("mapWorkbench.results.expandAllGroups")
      : t("mapWorkbench.results.collapseAllGroups");

  const handleToggleGroupMapVisibility = useCallback(
    (groupKey: string, overrideGroupKeys?: readonly string[]) => {
      const keys = overrideGroupKeys ?? activeGroupKeys;
      if (normalizedBatchId) {
        const current = peekResultBatchViewState(normalizedBatchId);
        const prev: GroupMapVisibilityState = {
          hiddenGroupKeys: new Set(current?.hiddenGroupKeys ?? []),
          soloGroupKey: current?.soloGroupKey ?? null,
        };
        setResultBatchGroupMapVisibility(
          normalizedBatchId,
          toggleGroupMapVisibility(prev, groupKey, keys)
        );
        return;
      }
      setLocalGroupMapVisibility((prev) => toggleGroupMapVisibility(prev, groupKey, keys));
    },
    [activeGroupKeys, normalizedBatchId]
  );

  const handleToggleGroupMapSolo = useCallback(
    (groupKey: string) => {
      if (normalizedBatchId) {
        const current = peekResultBatchViewState(normalizedBatchId);
        const prev: GroupMapVisibilityState = {
          hiddenGroupKeys: new Set(current?.hiddenGroupKeys ?? []),
          soloGroupKey: current?.soloGroupKey ?? null,
        };
        setResultBatchGroupMapVisibility(normalizedBatchId, toggleGroupMapSolo(prev, groupKey));
        return;
      }
      setLocalGroupMapVisibility((prev) => toggleGroupMapSolo(prev, groupKey));
    },
    [normalizedBatchId]
  );

  const handleRestoreAllMapGroups = useCallback(() => {
    if (normalizedBatchId) {
      setResultBatchGroupMapVisibility(normalizedBatchId, EMPTY_GROUP_MAP_VISIBILITY);
      return;
    }
    setLocalGroupMapVisibility(EMPTY_GROUP_MAP_VISIBILITY);
  }, [normalizedBatchId]);

  useEffect(() => {
    // Only clamp local (unbacked) mode; batch-backed mode preserves the user's saved
    // preference per batchId so switching away to a non-track dataset and back never
    // permanently overwrites "track" or "frame".
    if (normalizedBatchId) return;
    if (!supportsStackGrouping && localGroupingMode !== "flat") {
      setLocalGroupingMode("flat");
    } else if (!supportsTrackGrouping && localGroupingMode === "track") {
      setLocalGroupingMode("frame");
    }
  }, [normalizedBatchId, supportsStackGrouping, supportsTrackGrouping, localGroupingMode]);

  useEffect(() => {
    if (!hasOrphanedSoloKey) return;
    if (normalizedBatchId) {
      const current = peekResultBatchViewState(normalizedBatchId);
      setResultBatchGroupMapVisibility(normalizedBatchId, {
        hiddenGroupKeys: current?.hiddenGroupKeys ?? [],
        soloGroupKey: null,
      });
      return;
    }
    setLocalGroupMapVisibility(EMPTY_GROUP_MAP_VISIBILITY);
  }, [hasOrphanedSoloKey, normalizedBatchId]);

  const prevVisibilityScopeRef = useRef<{ batchId: string; resetKey: string }>({
    batchId: normalizedBatchId,
    resetKey: visibilityResetKey,
  });
  useEffect(() => {
    const prev = prevVisibilityScopeRef.current;
    prevVisibilityScopeRef.current = {
      batchId: normalizedBatchId,
      resetKey: visibilityResetKey,
    };
    if (!normalizedBatchId) {
      if (prev.resetKey !== visibilityResetKey) {
        setLocalGroupMapVisibility(EMPTY_GROUP_MAP_VISIBILITY);
        setLocalCollapsedKeys(new Set());
      }
      return;
    }
    // Preserve persisted per-orbit Eye/Solo visibility across batch/capsule switches;
    // only reset when visibilityResetKey changes within the same batch.
    if (prev.batchId === normalizedBatchId && prev.resetKey !== visibilityResetKey) {
      setResultBatchGroupMapVisibility(normalizedBatchId, EMPTY_GROUP_MAP_VISIBILITY);
    }
  }, [visibilityResetKey, normalizedBatchId]);

  const prevModeScopeRef = useRef<{ batchId: string; mode: ResultGroupingMode }>({
    batchId: normalizedBatchId,
    mode: effectiveGroupingMode,
  });
  useEffect(() => {
    const prev = prevModeScopeRef.current;
    prevModeScopeRef.current = {
      batchId: normalizedBatchId,
      mode: effectiveGroupingMode,
    };
    if (prev.mode === effectiveGroupingMode) return;
    if (!normalizedBatchId) {
      setLocalGroupMapVisibility(EMPTY_GROUP_MAP_VISIBILITY);
      return;
    }
    // Only reset persisted visibility when the user switches grouping mode within the
    // SAME batch (never when switching capsules whose saved grouping modes differ).
    if (prev.batchId === normalizedBatchId) {
      setResultBatchGroupMapVisibility(normalizedBatchId, EMPTY_GROUP_MAP_VISIBILITY);
    }
  }, [effectiveGroupingMode, normalizedBatchId]);

  const prevSearchingRef = useRef(Boolean(isSearching));
  useEffect(() => {
    const nowSearching = Boolean(isSearching);
    if (!prevSearchingRef.current && nowSearching) {
      if (normalizedBatchId) {
        setResultBatchGroupMapVisibility(normalizedBatchId, EMPTY_GROUP_MAP_VISIBILITY);
      } else {
        setLocalGroupMapVisibility(EMPTY_GROUP_MAP_VISIBILITY);
      }
    }
    prevSearchingRef.current = nowSearching;
  }, [isSearching, normalizedBatchId]);

  useEffect(() => {
    if (!autoExpandSceneId || effectiveGroupingMode === "flat") return;
    const match = scenes.find((s) => s.scene_id === autoExpandSceneId);
    if (!match) return;
    const targetKey = sceneGroupKeyForMode(match, effectiveGroupingMode);
    if (normalizedBatchId) {
      const current = peekResultBatchViewState(normalizedBatchId);
      if (!current?.collapsedGroupKeys.includes(targetKey)) return;
      const next = current.collapsedGroupKeys.filter((k) => k !== targetKey);
      setResultBatchCollapsedKeys(normalizedBatchId, next, true);
      return;
    }
    setLocalCollapsedKeys((prev) => {
      if (!prev.has(targetKey)) return prev;
      const next = new Set(prev);
      next.delete(targetKey);
      return next;
    });
  }, [autoExpandSceneId, autoExpandSeq, effectiveGroupingMode, scenes, normalizedBatchId]);

  return {
    groupingMode,
    setGroupingMode,
    effectiveGroupingMode,
    supportsStackGrouping,
    supportsTrackGrouping,
    groups,
    activeGroupKeys,
    collapsedKeys,
    toggleGroupCollapse,
    canToggleAllGroups,
    allGroupsCollapsed,
    handleToggleAllGroups,
    toggleAllGroupsTitle,
    groupMapVisibility: effectiveGroupMapVisibility,
    hiddenMapGroupCount,
    soloGroup,
    mapVisibleScenes,
    visibleMapSceneIdSet,
    filterVisibleStackScenes,
    handleToggleGroupMapVisibility,
    handleToggleGroupMapSolo,
    handleRestoreAllMapGroups,
  };
}
