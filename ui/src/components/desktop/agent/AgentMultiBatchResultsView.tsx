/**
 * AgentMultiBatchResultsView.tsx
 * 会话级多数据源结果并存切换条 + 地图/结果清单/下载任务同屏联动视图：
 * - 支持同一会话/同一轮检索出的多个数据源（如 Sentinel-1 + Sentinel-2 + NISAR + Landsat）全部保留；
 * - 默认支持「全部」合并查看，也可一键按单个数据源胶囊筛选并联动地图视野；
 * - 统一接入排序（数据源 / 日期 / 大小）、左图/右图卷帘对比、行内下载任务状态与「在地图工作台打开」。
 */

import React, { useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import {
  CheckSquare,
  ChevronDown,
  Download,
  ExternalLink,
  FolderOpen,
  Layers,
  Maximize2,
  Minimize2,
  Pause,
  Play,
  Square,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import type { SceneRow } from "@/lib/bridge";
import {
  getResultBatchViewStateStoreVersion,
  peekResultBatchViewState,
  setResultBatchScrollTop,
  setResultBatchSort,
  subscribeResultBatchViewState,
} from "@/lib/resultBatchViewStateStore";
import type { ApplicationTask, RowAction, RowTaskState } from "@/shell/api/types";
import {
  canonicalAgentDatasetShortName,
  type AgentSessionBatchEntry,
} from "@/shell/api/agentSessionWorkspace";
import { groupScenesByMode } from "@/shell/api/resultGrouping";
import {
  DEFAULT_SORT_STATE,
  extractSceneMagnitude,
  sortKeysFor,
  sortScenes,
  type SortState,
} from "@/shell/api/resultListLogic";
import {
  defaultSortForDomain,
  hasPositiveRemoteSize,
  resolveEffectiveSortState,
  resolveMixedGroupingCapabilities,
  resolveResultListCapabilities,
  resolveResultListDomain,
} from "@/shell/api/resultListContract";
import { extractCloudCover } from "@/shell/api/rowProjection";
import {
  useSceneResultGrouping,
  type SceneResultGroupingState,
} from "@/hooks/useSceneResultGrouping";
import {
  SceneGroupedResultsList,
  SceneGroupingDock,
  SceneMapHiddenGroupsBanner,
  SceneSortButtons,
  type GroupCheckState,
} from "../SceneResultGrouping";
import { CatalogResultRow } from "../CatalogResultRow";
import { inferResourceIdFromSceneId } from "./AgentMapSceneDrawer";
import { EO_MONOCHROME_ICON_CLASS } from "./agentToolSemantics";

export function resolveAgentBatchShortName(
  batch: Pick<AgentSessionBatchEntry, "batchId" | "resourceId" | "scenes">,
  sourceNames?: Readonly<Record<string, string>>,
  batchLabelsById?: Readonly<Record<string, string>>
): string {
  return canonicalAgentDatasetShortName(
    batch.resourceId,
    batch.scenes,
    sourceNames,
    batchLabelsById?.[batch.batchId] ?? null
  );
}

export interface AgentMultiBatchPillBarProps {
  batches: readonly AgentSessionBatchEntry[];
  activeFilter: "all" | string;
  combinedCount: number;
  sourceNames?: Readonly<Record<string, string>>;
  batchLabelsById?: Readonly<Record<string, string>>;
  onSelectFilter: (filter: "all" | string) => void;
  compact?: boolean;
  className?: string;
}

export function AgentMultiBatchPillBar({
  batches,
  activeFilter,
  combinedCount,
  sourceNames,
  batchLabelsById,
  onSelectFilter,
  compact = false,
  className,
}: AgentMultiBatchPillBarProps) {
  const { t } = useI18n();
  if (batches.length <= 1) return null;

  const isAllActive = activeFilter === "all" || !batches.some((b) => b.batchId === activeFilter);

  return (
    <div
      data-testid="agent-multi-batch-bar"
      role="tablist"
      aria-label={t("agent.multiBatch.datasetTabsAria")}
      className={cn(
        "flex flex-wrap shrink-0 items-center gap-1 select-none",
        compact ? "py-0.5" : "px-3 py-1.5 border-b border-sp-divider bg-sp-surface",
        className
      )}
    >
      <button
        type="button"
        role="tab"
        data-testid="agent-batch-pill-all"
        aria-selected={isAllActive}
        onClick={() => onSelectFilter("all")}
        className={cn(
          "shrink-0 rounded-full px-2.5 py-0.5 text-xs font-medium transition-colors cursor-pointer tabular-nums",
          isAllActive
            ? "bg-sp-text text-sp-surface shadow-xs"
            : "bg-sp-surface-muted text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text border border-sp-line"
        )}
      >
        {t("agent.multiBatch.allDatasets", { count: combinedCount })}
      </button>

      {batches.map((b) => {
        const isSelected = !isAllActive && activeFilter === b.batchId;
        // Agent split-screen renders native solid outlines for every visible source
        // (all sources in "all" mode, or only the selected source in single-source mode;
        // it never renders background dashed overlay layers).
        const isVisibleOnMap = isAllActive || isSelected;
        const count = Math.max(b.totalCount, b.scenes.length);
        const name = resolveAgentBatchShortName(b, sourceNames, batchLabelsById);
        const label = t("agent.multiBatch.datasetCount", { name, count });
        return (
          <button
            key={b.batchId}
            type="button"
            role="tab"
            data-testid={`agent-batch-pill-${b.batchId}`}
            aria-selected={isSelected}
            title={label}
            onClick={() => onSelectFilter(b.batchId)}
            className={cn(
              "inline-flex max-w-full shrink-0 items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium transition-colors cursor-pointer tabular-nums",
              isSelected
                ? "bg-sp-text text-sp-surface shadow-xs"
                : "bg-sp-surface-muted text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text border border-sp-line"
            )}
          >
            <span
              data-testid={`agent-batch-dot-${b.batchId}`}
              data-indicator-kind={isVisibleOnMap ? "active-solid" : "inactive-hidden"}
              className={cn(
                "h-2 w-2 shrink-0 rounded-full",
                isVisibleOnMap
                  ? "bg-current"
                  : "border border-current opacity-45",
              )}
              aria-hidden="true"
            />
            <span className="max-w-[10.5rem] truncate" title={label}>
              {label}
            </span>
          </button>
        );
      })}
    </div>
  );
}

export interface AgentUnifiedResultsDeckProps {
  scenes: SceneRow[];
  totalCount: number | null;
  batches: readonly AgentSessionBatchEntry[];
  activeFilter: "all" | string;
  combinedCount: number;
  sourceNames?: Readonly<Record<string, string>>;
  batchLabelsById?: Readonly<Record<string, string>>;
  onSelectFilter: (filter: "all" | string) => void;
  defaultBatchId?: string | null;
  resolveBatchIdForScene?: (scene: SceneRow) => string | null | undefined;
  rowStates?: Map<string, RowTaskState>;
  tasksById?: Map<string, ApplicationTask>;
  sessionTasks?: ApplicationTask[];
  onTaskAction?: (
    taskId: string,
    revision: number,
    action: "pause" | "resume" | "cancel" | "retry"
  ) => Promise<void>;
  onOpenDownloadCenter?: (taskId?: string) => void;
  selectedSceneId?: string | null;
  locateRequest?: { sceneId: string; seq: number } | null;
  onSelectScene?: (sceneId: string | null) => void;
  onHoverSceneChange?: (sceneId: string | null) => void;
  checkedSceneIds: Set<string>;
  onToggleCheckScene?: (sceneId: string) => void;
  onToggleCheckAll?: () => void;
  onRowAction?: (itemId: string, action: RowAction) => void;
  onPreviewScene?: (scene: SceneRow) => void;
  isPreviewPinnedFor?: (sceneId: string) => boolean;
  onTogglePinPreview?: (scene: SceneRow) => void;
  creatingItemIds: Set<string>;
  onDownloadChecked?: () => void;
  downloadBusy?: boolean;
  onOpenInMapWorkbench?: () => void;
  isFullscreenDock?: boolean;
  onToggleFullscreenDock?: () => void;
  onCollapseSplit?: () => void;
  /** Optional controlled SSOT grouping state owned by `DesktopAgentWorkbench` so map Eye/Solo stays live. */
  grouping?: SceneResultGroupingState;
  /** Optional explicit per-batch view-state key (e.g. isolated `agent-all:<sessionId>` for merged tab). */
  batchViewKey?: string | null;
  /** Optional controlled sort state (`null` means use the active domain default) so sort order survives split-dock collapse/tab switches. */
  sortState?: SortState | null;
  onSortStateChange?: (next: SortState | null) => void;
  className?: string;
}

export function AgentUnifiedResultsDeck({
  scenes,
  totalCount,
  batches,
  activeFilter,
  combinedCount,
  sourceNames,
  batchLabelsById,
  onSelectFilter,
  defaultBatchId,
  resolveBatchIdForScene,
  rowStates,
  tasksById,
  sessionTasks = [],
  onTaskAction,
  onOpenDownloadCenter,
  selectedSceneId,
  locateRequest,
  onSelectScene,
  onHoverSceneChange,
  checkedSceneIds,
  onToggleCheckScene,
  onToggleCheckAll,
  onRowAction,
  onPreviewScene,
  isPreviewPinnedFor,
  onTogglePinPreview,
  creatingItemIds,
  onDownloadChecked,
  downloadBusy = false,
  onOpenInMapWorkbench,
  isFullscreenDock = false,
  onToggleFullscreenDock,
  onCollapseSplit,
  grouping: controlledGrouping,
  batchViewKey: explicitBatchViewKey = null,
  sortState: controlledSortState,
  onSortStateChange,
  className,
}: AgentUnifiedResultsDeckProps) {
  const { t, locale } = useI18n();
  const activeBatchResourceId = useMemo(() => {
    if (activeFilter !== "all") {
      return batches.find((b) => b.batchId === activeFilter)?.resourceId ?? null;
    }
    return batches.length === 1 ? (batches[0].resourceId ?? null) : null;
  }, [activeFilter, batches]);
  const activeDomain = useMemo(
    () => (activeBatchResourceId ? resolveResultListDomain(activeBatchResourceId) : null),
    [activeBatchResourceId]
  );
  const domainDefaultSort = useMemo(
    () => (activeDomain ? defaultSortForDomain(activeDomain) : DEFAULT_SORT_STATE),
    [activeDomain]
  );
  const activeBatchViewKey = useMemo(() => {
    if (explicitBatchViewKey && explicitBatchViewKey.trim().length > 0) {
      return explicitBatchViewKey.trim();
    }
    if (activeFilter !== "all" && batches.some((b) => b.batchId === activeFilter)) {
      return activeFilter;
    }
    if (batches.length === 1) return batches[0].batchId;
    if (batches.length >= 2) {
      return `agent-all:${batches.map((b) => b.batchId).sort().join(",")}`;
    }
    return defaultBatchId?.trim() || "";
  }, [explicitBatchViewKey, activeFilter, batches, defaultBatchId]);
  const viewStoreVersion = useSyncExternalStore(
    subscribeResultBatchViewState,
    getResultBatchViewStateStoreVersion,
    getResultBatchViewStateStoreVersion
  );
  const storedBatchView = useMemo(
    () => (activeBatchViewKey ? peekResultBatchViewState(activeBatchViewKey) : null),
    [activeBatchViewKey, viewStoreVersion]
  );
  const [internalSortState, setInternalSortState] = useState<SortState | null>(null);
  const isControlledSort = onSortStateChange !== undefined;
  const prevControlledSortRef = useRef<SortState | null | undefined>(controlledSortState);
  const prevControlledBatchKeyRef = useRef<string>(activeBatchViewKey);
  const explicitControlledResetRef = useRef(false);
  if (isControlledSort) {
    if (prevControlledBatchKeyRef.current !== activeBatchViewKey) {
      explicitControlledResetRef.current = false;
    } else if (
      prevControlledSortRef.current !== null &&
      prevControlledSortRef.current !== undefined &&
      controlledSortState === null
    ) {
      // Explicit parent reset (e.g. switching sessions sharing a batchId) overrides stored sort.
      explicitControlledResetRef.current = true;
    } else if (controlledSortState !== null && controlledSortState !== undefined) {
      explicitControlledResetRef.current = false;
    }
    prevControlledSortRef.current = controlledSortState;
    prevControlledBatchKeyRef.current = activeBatchViewKey;
  }
  const storedSortFallback: SortState =
    storedBatchView?.sortBy && storedBatchView?.sortDir
      ? { key: storedBatchView.sortBy, dir: storedBatchView.sortDir }
      : domainDefaultSort;
  const sortState: SortState = isControlledSort
    ? (controlledSortState ?? (explicitControlledResetRef.current ? domainDefaultSort : storedSortFallback))
    : (internalSortState ?? storedSortFallback);
  const setSortState = (next: SortState | null) => {
    if (next && activeBatchViewKey) {
      setResultBatchSort(activeBatchViewKey, next.key, next.dir);
    }
    if (isControlledSort) {
      onSortStateChange(next);
    } else {
      setInternalSortState(next);
    }
  };
  const [expandedFailureIds, setExpandedFailureIds] = useState<Set<string>>(new Set());
  const [highlightedLocateId, setHighlightedLocateId] = useState<string | null>(null);
  const resultsScrollRef = useRef<HTMLDivElement | null>(null);
  const restoringScrollRef = useRef(false);
  useLayoutEffect(() => {
    const el = resultsScrollRef.current;
    if (!el) return;
    const targetScroll = activeBatchViewKey
      ? (peekResultBatchViewState(activeBatchViewKey)?.scrollTop ?? 0)
      : 0;
    restoringScrollRef.current = true;
    el.scrollTop = targetScroll;
    const timer = window.setTimeout(() => {
      restoringScrollRef.current = false;
    }, 0);
    return () => {
      window.clearTimeout(timer);
      restoringScrollRef.current = false;
    };
  }, [activeBatchViewKey]);

  const batchResourceById = useMemo(() => {
    const map = new Map<string, string>();
    for (const b of batches) {
      if (b.batchId && b.resourceId) {
        map.set(b.batchId, b.resourceId);
      }
    }
    return map;
  }, [batches]);
  const hasOpticalCloud = useMemo(
    () => scenes.some((sc) => extractCloudCover(sc) !== null),
    [scenes]
  );
  const hasSarOrbitOrFrame = useMemo(
    () =>
      scenes.some(
        (sc) =>
          (typeof sc.relative_orbit === "number" && Number.isFinite(sc.relative_orbit)) ||
          (typeof sc.path === "number" && Number.isFinite(sc.path)) ||
          (typeof sc.frame === "number" && Number.isFinite(sc.frame))
      ),
    [scenes]
  );
  const hasSize = useMemo(
    () => scenes.some(hasPositiveRemoteSize),
    [scenes]
  );
  const hasMagnitude = useMemo(
    () => scenes.some((sc) => extractSceneMagnitude(sc) !== null),
    [scenes]
  );
  const groupingCapabilities = useMemo(() => {
    if (activeBatchResourceId) {
      const caps = resolveResultListCapabilities({
        resourceId: activeBatchResourceId,
        scenes,
      });
      return {
        supportsStackGrouping: caps.supportsStackGrouping,
        supportsTrackGrouping: caps.supportsTrackGrouping,
      };
    }
    return resolveMixedGroupingCapabilities(scenes, (sc) => {
      const scBatchId = resolveBatchIdForScene?.(sc);
      return (
        (scBatchId ? batchResourceById.get(scBatchId) : null) ??
        inferResourceIdFromSceneId(sc.scene_id)
      );
    });
  }, [activeBatchResourceId, scenes, resolveBatchIdForScene, batchResourceById]);
  const { supportsStackGrouping, supportsTrackGrouping } = groupingCapabilities;
  const availableSortKeys = useMemo(
    () =>
      sortKeysFor("mixed", hasOpticalCloud, {
        hasOpticalKeys: hasOpticalCloud,
        hasSarKeys: hasSarOrbitOrFrame,
        hasSourceKey: activeFilter === "all" && batches.length > 1,
        hasSizeKey: scenes.length === 0 || hasSize,
        hasMagnitudeKey: hasMagnitude,
      }),
    [activeFilter, batches.length, hasOpticalCloud, hasSarOrbitOrFrame, hasSize, hasMagnitude, scenes.length, locale]
  );
  const effectiveSort = useMemo<SortState>(
    () => resolveEffectiveSortState(sortState, availableSortKeys, domainDefaultSort),
    [availableSortKeys, sortState, domainDefaultSort]
  );

  const toggleFailureExpand = (id: string) => {
    setExpandedFailureIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const sortedScenes = useMemo(
    () =>
      sortScenes(
        scenes,
        effectiveSort.key,
        effectiveSort.dir,
        (sc) => inferResourceIdFromSceneId(sc.scene_id) || sc.platform || sc.provider || ""
      ),
    [effectiveSort.dir, effectiveSort.key, scenes]
  );

  const internalGrouping = useSceneResultGrouping({
    batchId: controlledGrouping ? null : (activeBatchViewKey || null),
    scenes: controlledGrouping ? [] : sortedScenes,
    mapBaseScenes: controlledGrouping ? [] : scenes,
    supportsStackGrouping: controlledGrouping ? false : supportsStackGrouping,
    supportsTrackGrouping: controlledGrouping ? false : supportsTrackGrouping,
    visibilityResetKey: `${activeFilter}::${defaultBatchId ?? ""}`,
    autoExpandSceneId: controlledGrouping ? null : (locateRequest?.sceneId ?? selectedSceneId ?? null),
    autoExpandSeq: controlledGrouping ? 0 : (locateRequest?.seq ?? 0),
  });
  const grouping = controlledGrouping ?? internalGrouping;

  const effectiveGroups = useMemo(() => {
    if (!controlledGrouping) return internalGrouping.groups;
    return groupScenesByMode(sortedScenes, grouping.effectiveGroupingMode, {
      sortByStackSize: true,
    });
  }, [controlledGrouping, internalGrouping.groups, sortedScenes, grouping.effectiveGroupingMode, locale]);
  const effectiveGroupKeys = useMemo(
    () => (effectiveGroups ? effectiveGroups.map((g) => g.key) : []),
    [effectiveGroups]
  );
  const canToggleAllGroups = Boolean(effectiveGroups && effectiveGroups.length > 1);
  const allGroupsCollapsed = Boolean(
    effectiveGroups &&
      effectiveGroups.length > 1 &&
      effectiveGroups.every((g) => grouping.collapsedKeys.has(g.key))
  );

  useEffect(() => {
    if (!locateRequest?.sceneId) return;
    const targetId = locateRequest.sceneId;
    const inCurrent = scenes.find((s) => s.scene_id === targetId);
    if (!inCurrent && activeFilter !== "all") {
      onSelectFilter("all");
      return;
    }
    setHighlightedLocateId(targetId);
    const clearHighlight = window.setTimeout(() => {
      setHighlightedLocateId((prev) => (prev === targetId ? null : prev));
    }, 1800);
    const scrollTimer = window.setTimeout(() => {
      const container = resultsScrollRef.current;
      if (!container) return;
      const escaped = window.CSS?.escape
        ? window.CSS.escape(targetId)
        : targetId.replaceAll('"', '\\"');
      const el = container.querySelector(`[data-scene-id="${escaped}"]`);
      if (el && typeof (el as HTMLElement).scrollIntoView === "function") {
        const prefersReducedMotion =
          typeof window.matchMedia === "function" &&
          window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        (el as HTMLElement).scrollIntoView({
          block: "nearest",
          behavior: prefersReducedMotion ? "auto" : "smooth",
        });
      }
    }, 50);
    return () => {
      window.clearTimeout(clearHighlight);
      window.clearTimeout(scrollTimer);
    };
  }, [locateRequest?.seq, locateRequest?.sceneId, scenes, activeFilter, onSelectFilter]);

  const activeOrRecentTasks = useMemo(
    () =>
      sessionTasks
        .filter((tk) =>
          ["running", "queued", "paused", "completed"].includes(tk.status)
        )
        .slice(0, 2),
    [sessionTasks]
  );

  const getGroupCheckState = (sceneIds: string[]): GroupCheckState => {
    if (sceneIds.length === 0) return "none";
    let checkedCount = 0;
    for (const id of sceneIds) {
      if (checkedSceneIds.has(id)) checkedCount += 1;
    }
    if (checkedCount === 0) return "none";
    if (checkedCount >= sceneIds.length) return "all";
    return "some";
  };

  return (
    <div
      data-testid="agent-unified-results-deck"
      className={cn(
        "flex flex-col flex-1 min-h-0 w-full overflow-hidden bg-sp-card",
        className
      )}
    >
      {/* 1. 多数据源并存切换胶囊栏（>=2 类数据时呈现「全部 + 各数据源」） */}
      <AgentMultiBatchPillBar
        batches={batches}
        activeFilter={activeFilter}
        combinedCount={combinedCount}
        sourceNames={sourceNames}
        batchLabelsById={batchLabelsById}
        onSelectFilter={onSelectFilter}
      />

      {/* 2. Row 1: 全选 + 计数 + 统一排序 + 右侧动作栏（批量下载 / 同步检索台 / 全屏 / 收起） */}
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b border-sp-divider text-xs text-sp-text-secondary bg-sp-surface-muted shrink-0">
        <div className="flex flex-wrap items-center gap-2 min-w-0">
          <button
            type="button"
            onClick={onToggleCheckAll}
            aria-label={t("agent.workbench.selectAll")}
            className="flex items-center text-sp-text-secondary hover:text-sp-text cursor-pointer transition-colors"
          >
            {scenes.length > 0 && checkedSceneIds.size >= scenes.length ? (
              <CheckSquare className="h-4 w-4 text-sp-text" />
            ) : (
              <Square className="h-4 w-4 text-sp-text-muted" />
            )}
          </button>
          <span className="truncate tabular-nums">
            {t("agent.workbench.resultsCount", { count: scenes.length })}
            {totalCount && totalCount > scenes.length ? ` / ${totalCount}` : ""}
            {checkedSceneIds.size > 0
              ? t("agent.workbench.selectedCount", { count: checkedSceneIds.size })
              : ""}
          </span>

          <div className="inline-flex items-center gap-0.5 pl-1 border-l border-sp-line">
            <SceneSortButtons
              availableSortKeys={availableSortKeys}
              effectiveSort={effectiveSort}
              onChangeSort={setSortState}
            />
          </div>
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          {onDownloadChecked && checkedSceneIds.size > 0 && (
            <button
              type="button"
              data-testid="btn-agent-batch-download"
              onClick={onDownloadChecked}
              disabled={downloadBusy}
              className="inline-flex items-center gap-1 px-2.5 py-1 text-xs font-medium rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink hover:opacity-90 disabled:opacity-50 cursor-pointer transition-colors"
            >
              <Download className="h-3 w-3" />
              <span>{t("agent.workbench.batchDownload")}</span>
            </button>
          )}

          {onOpenInMapWorkbench && (
            <button
              type="button"
              data-testid="btn-open-in-map-workbench"
              onClick={onOpenInMapWorkbench}
              title={t("agent.multiBatch.syncToManualWorkbench")}
              aria-label={t("agent.multiBatch.syncToManualWorkbench")}
              className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <ExternalLink className={cn("h-3.5 w-3.5 shrink-0", EO_MONOCHROME_ICON_CLASS)} />
            </button>
          )}

          {onToggleFullscreenDock && (
            <button
              type="button"
              data-testid="btn-toggle-dock-fullscreen"
              onClick={onToggleFullscreenDock}
              title={
                isFullscreenDock
                  ? t("agent.multiBatch.restoreDockSplit")
                  : t("agent.multiBatch.expandDockFullscreen")
              }
              aria-label={
                isFullscreenDock
                  ? t("agent.multiBatch.restoreDockSplit")
                  : t("agent.multiBatch.expandDockFullscreen")
              }
              className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              {isFullscreenDock ? (
                <Minimize2 className="h-3.5 w-3.5" />
              ) : (
                <Maximize2 className="h-3.5 w-3.5" />
              )}
            </button>
          )}

          {onCollapseSplit && (
            <button
              type="button"
              data-testid="btn-collapse-map-split-dock"
              onClick={onCollapseSplit}
              title={t("agent.multiBatch.collapseSplitList")}
              aria-label={t("agent.multiBatch.collapseSplitList")}
              className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <ChevronDown className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>

      {/* 2b. Row 2: 共享固定三态分组坞（平铺 / 同幅 / 同轨 + 批量折叠按钮，零位移） */}
      {grouping.supportsStackGrouping && (
        <div
          data-testid="result-quick-filter-bar"
          role="group"
          aria-label={t("mapWorkbench.results.groupingModeAria")}
          className="shrink-0 flex flex-wrap items-center gap-1 px-3 py-1.5 bg-sp-surface-muted border-b border-sp-line text-xs select-none"
        >
          <SceneGroupingDock
            effectiveGroupingMode={grouping.effectiveGroupingMode}
            supportsTrackGrouping={grouping.supportsTrackGrouping}
            onChangeMode={grouping.setGroupingMode}
            canToggleAll={canToggleAllGroups}
            allCollapsed={allGroupsCollapsed}
            onToggleAll={() => grouping.handleToggleAllGroups(effectiveGroupKeys)}
          />
        </div>
      )}

      {/* 2c. 组级地图范围隐藏/Solo 提醒横幅 */}
      <SceneMapHiddenGroupsBanner
        hiddenCount={grouping.hiddenMapGroupCount}
        isSolo={Boolean(grouping.soloGroup)}
        onRestoreAll={grouping.handleRestoreAllMapGroups}
      />

      {/* 3. 本会话关联下载任务内联状态条（消除切去「任务与成果」才能看进度的割裂感） */}
      {activeOrRecentTasks.length > 0 && (
        <div
          data-testid="agent-inline-tasks-strip"
          className="flex flex-wrap items-center justify-between gap-2 border-b border-sp-divider bg-sp-surface px-3 py-1.5 text-xs shrink-0"
        >
          <div className="flex flex-wrap items-center gap-2 min-w-0">
            {activeOrRecentTasks.map((tk) => (
              <div
                key={tk.task_id}
                className="inline-flex items-center gap-1.5 rounded-full border border-sp-line bg-sp-surface-muted px-2.5 py-0.5 text-xs"
              >
                <Layers className={cn("h-3 w-3 shrink-0", EO_MONOCHROME_ICON_CLASS)} />
                <span className="max-w-[160px] truncate font-medium text-sp-text">
                  {tk.name || tk.dataset || tk.task_id}
                </span>
                <span className="text-sp-text-muted tabular-nums">
                  {tk.status === "completed"
                    ? t("mapWorkbench.row.completed")
                    : tk.status === "paused"
                      ? t("mapWorkbench.row.paused")
                      : t("agent.multiBatch.taskStatusDownloading")}
                </span>
                {onTaskAction && tk.status === "running" && (
                  <button
                    type="button"
                    title={t("mapWorkbench.row.pause")}
                    aria-label={t("mapWorkbench.row.pause")}
                    onClick={() => void onTaskAction(tk.task_id, tk.revision, "pause")}
                    className="text-sp-text-secondary hover:text-sp-text cursor-pointer"
                  >
                    <Pause className="h-3 w-3" />
                  </button>
                )}
                {onTaskAction && tk.status === "paused" && (
                  <button
                    type="button"
                    title={t("mapWorkbench.row.resume")}
                    aria-label={t("mapWorkbench.row.resume")}
                    onClick={() => void onTaskAction(tk.task_id, tk.revision, "resume")}
                    className="text-sp-text-secondary hover:text-sp-text cursor-pointer"
                  >
                    <Play className="h-3 w-3" />
                  </button>
                )}
                {onOpenDownloadCenter && (
                  <button
                    type="button"
                    title={t("agent.multiBatch.viewTaskDetail")}
                    aria-label={t("agent.multiBatch.viewTaskDetail")}
                    onClick={() => onOpenDownloadCenter(tk.task_id)}
                    className="text-sp-text-secondary hover:text-sp-text cursor-pointer"
                  >
                    <FolderOpen className="h-3 w-3" />
                  </button>
                )}
              </div>
            ))}
          </div>
        </div>
      )}

      {/* 4. 逐景科学结果列表（共享 SSOT 平铺 / 同幅 / 同轨 + Eye / Solo 地图显隐联动） */}
      <div
        ref={resultsScrollRef}
        data-testid="agent-results-scroll-container"
        onScroll={(e) => {
          if (restoringScrollRef.current || !activeBatchViewKey) return;
          setResultBatchScrollTop(activeBatchViewKey, e.currentTarget.scrollTop);
        }}
        className="flex-1 min-h-0 overflow-y-auto flex flex-col"
      >
        <SceneGroupedResultsList
          scenes={sortedScenes}
          groups={effectiveGroups}
          groupingMode={grouping.effectiveGroupingMode}
          collapsedKeys={grouping.collapsedKeys}
          groupMapVisibility={grouping.groupMapVisibility}
          rowStates={rowStates}
          getGroupCheckState={getGroupCheckState}
          onToggleCollapse={grouping.toggleGroupCollapse}
          onToggleGroupCheck={
            onToggleCheckScene
              ? (selectableGroupIds, checkState) => {
                  const allChecked = checkState === "all";
                  for (const id of selectableGroupIds) {
                    const checked = checkedSceneIds.has(id);
                    if (allChecked ? checked : !checked) {
                      onToggleCheckScene(id);
                    }
                  }
                }
              : undefined
          }
          onToggleMapVisibility={(key) =>
            grouping.handleToggleGroupMapVisibility(key, effectiveGroupKeys)
          }
          onToggleMapSolo={grouping.handleToggleGroupMapSolo}
          renderRow={(scene) => {
            const rState = rowStates?.get(scene.scene_id);
            const linkedTask = rState?.task_id ? tasksById?.get(rState.task_id) : undefined;
            const sceneBatchId = resolveBatchIdForScene?.(scene) ?? defaultBatchId ?? undefined;
            const isHighlighted = highlightedLocateId === scene.scene_id;
            return (
              <CatalogResultRow
                key={scene.scene_id}
                scene={scene}
                className={isHighlighted ? "bg-sp-selected/60" : undefined}
                batchId={sceneBatchId}
                rowState={rState}
                task={linkedTask}
                isSelected={selectedSceneId === scene.scene_id}
                isChecked={checkedSceneIds.has(scene.scene_id)}
                isCreating={creatingItemIds.has(scene.scene_id)}
                isFailureExpanded={expandedFailureIds.has(scene.scene_id)}
                onToggleFailureExpand={toggleFailureExpand}
                onSelectScene={(id: string) => onSelectScene?.(id)}
                onHoverChange={onHoverSceneChange}
                onToggleCheckScene={(id: string) => onToggleCheckScene?.(id)}
                onRowAction={(id: string, act: RowAction) => onRowAction?.(id, act)}
                isPreviewPinned={isPreviewPinnedFor?.(scene.scene_id) ?? false}
                onTogglePinPreview={onTogglePinPreview ?? onPreviewScene}
              />
            );
          }}
        />
      </div>
    </div>
  );
}
