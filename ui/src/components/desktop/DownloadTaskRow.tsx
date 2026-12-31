import { formatTaskEta } from "../../lib/loadingStateMachine.ts";
import { isDemTaskConvertingPhase } from "../../shell/api/accountLogic.ts";
import { emitTopToast } from "../ui/TopCenterToast.tsx";
import React, { useCallback, useState, useEffect, useId, useMemo, useRef } from "react";
import { useVirtualList } from "../../lib/useVirtualList.ts";
import { useSharedSecondNow } from "../../lib/sharedSecondTicker.ts";
import {
  ChevronRight,
  HardDrive,
  X,
  Pause,
  Play,
  RotateCcw,
  RefreshCw,
  Info,
  FolderOpen,
  Scissors,
  Combine,
  ArrowUpToLine,
  Trash2,
  Loader2,
  Layers,
  Wrench,
} from "lucide-react";
import { repairMissingXyzTiles } from "../../lib/bridge.ts";
import { getDesktopShellBridge } from "../../lib/desktopShellBridge.ts";
import { loadLocalGisPathToMapLayer } from "../../lib/localGisDrop.ts";
import { useI18n, type MessageKey } from "../../i18n/index.ts";
import { cn } from "../../lib/utils.ts";
import { MiddleTruncateText } from "../ui/MiddleTruncateText.tsx";
import type {
  ApplicationTask,
  TaskLifecycleStatus,
  TaskSceneItem,
  UnifiedTaskItemAction,
} from "../../shell/api/types.ts";
import { formatBytes } from "../../shell/api/rowProjection.ts";
import { useDelayedFlag, useTaskEta } from "../../hooks/useLoadingPrimitives.ts";
import { useNetworkProxyRetry } from "../../hooks/useNetworkProxyRetry.ts";
import { isFixtureBackend } from "../../shell/api/fixture.ts";
import { openOutputDirectory } from "../../shell/api/index.ts";
import {
  formatTaskTimestamp,
  getAvailableTaskActions,
  isGacosSubmissionConfirmed,
  isGacosWebformTask,
  isTaskFallbackEligible,
  isTaskHistoryRow,
  isTaskInQueue,
  taskOutputDir,
} from "../../shell/api/taskLogic.ts";
import {
  isOrbitTaskRecord,
  orbitFileName,
  type OrbitRowAction,
} from "../../shell/api/orbitChildRows.ts";
import { orbitItemAction } from "../../shell/api/orbitItemAction.ts";
import {
  isDownloadSpeedStale,
  isNisarSubsetTaskLike,
  pauseReasonLine,
  taskBboxCenter,
  resolveTaskEffectiveTotalBytes,
  STALE_SPEED_IDLE_MS,
  taskCardSizeLine,
} from "../../shell/api/taskCardLogic.ts";
import {
  lookupSceneItemSubsetEstimate,
  lookupSubsetSizeEstimate,
} from "../../lib/subsetSizeEstimateRegistry.ts";
import { explainErrorCode } from "../../shell/api/errorExplanations.ts";
import { resolveAccountActionFromError } from "../../shell/api/opticalCreateError.ts";
import { openTaskOutputErrorText, resolveTaskActionErrorText } from "../../shell/api/taskActionFlow.ts";
import { formatReadableSceneId, taskPageToSceneItems } from "../../shell/api/sceneProgress.ts";
import {
  demDeliverableRoleI18nKey,
  extractDemDeliverables,
  extractPathBasename,
  middleTruncateFilename,
} from "./taskDetailLogic.ts";
import {
  isTauriDesktopHost,
  loadPaginatedTaskEvents,
  loadApplicationTaskPage,
  revealLocalFile,
} from "../../lib/bridge.ts";
import { subscribeDesktopHostEvent } from "../../lib/desktopHostEvents.ts";
import {
  detectMissingComponentsFromError,
  type RequiredRuntimeComponentId,
  type RuntimeComponentPromptReason,
} from "../../lib/runtimeComponentRequirement.ts";
import { MAX_UI_TASK_PAGE_SIZE } from "../../lib/coreRestoreProjection.ts";
import {
  StatusBadge,
  type TaskCardProps,
  type TaskOutputRef,
} from "./DesktopDownloadDrawer.tsx";
import {
  burstExtensionSummary,
  computeBurstDisplayCounts,
  computePartialPausedBadge,
  eligibleMemberIdsForAction,
  groupBurstCompanionItems,
  isNisarRadarTask,
  isSentinel1BurstTask,
  nisarTaskHierarchyMeta,
  normalizeTaskDisplayName,
  normalizeTaskProviderLabel,
  shouldHideRedundantDatasetToken,
  taskDataChannelLabel,
  extractAllowlistedMultiframeCode,
  hasCanonicalNisarStitchedOutput,
  taskMultiframeSynthesisSummary,
  taskProductBadgeMeta,
  taskScienceParamSummary,
  taskStitchMeta,
  type NisarHierarchyItemInput,
  type TaskEventLike,
} from "./downloadFilterLogic.ts";
import { OrbitChildRow, OrbitPageMessage } from "./OrbitChildRow.tsx";
import { TaskConflictCleanup } from "./TaskConflictCleanup.tsx";
import { BurstLocal2SafeActionBar } from "./BurstLocal2SafeActionBar.tsx";
import { CompletedTaskRasterProbe } from "./CompletedTaskRasterProbe.tsx";
import { stripInternalDiagnosticSuffix } from "../../shell/api/resultListLogic.ts";
import {
  formatTileEtaSeconds,
  formatTileSpeed,
  resolveTileProgressViewModel,
  seedXyzTileProgress,
  useXyzTileProgress,
} from "../../lib/xyzTileProgressStore.ts";

interface OrbitTaskPage {
  taskId: string;
  revision: number;
  items: TaskSceneItem[];
  failed: boolean;
}

export interface CachedTaskScenePageSnapshot {
  taskId: string;
  revision: number;
  items: TaskSceneItem[];
  hiddenCount: number;
  updatedAtMs: number;
}

interface CachedNisarMetaSnapshot {
  taskId: string;
  revision: number;
  status: TaskLifecycleStatus;
  items: NisarHierarchyItemInput[];
  totalCount: number | null;
  envelope: unknown;
}

interface ScopedTaskSceneCaches {
  scenePages: Map<string, CachedTaskScenePageSnapshot>;
  nisarMetas: Map<string, CachedNisarMetaSnapshot>;
  orbitPages: Map<string, OrbitTaskPage>;
}

const MAX_CACHED_TASK_SCENE_PAGES = 256;
const NO_TASK_SCENE_BRIDGE_SCOPE: unique symbol = Symbol("no-task-scene-bridge");

function createEmptyScopedTaskSceneCaches(): ScopedTaskSceneCaches {
  return {
    scenePages: new Map(),
    nisarMetas: new Map(),
    orbitPages: new Map(),
  };
}

let scopedTaskSceneCacheByBridge = new WeakMap<object, ScopedTaskSceneCaches>();
let fallbackTaskSceneCaches = createEmptyScopedTaskSceneCaches();

function resolveTaskSceneCacheScope(): unknown {
  try {
    return getDesktopShellBridge();
  } catch {
    if (typeof window !== "undefined") {
      const tauriInvoke = (window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } })
        .__TAURI_INTERNALS__?.invoke;
      if (tauriInvoke) return tauriInvoke;
    }
    return NO_TASK_SCENE_BRIDGE_SCOPE;
  }
}

function getScopedTaskSceneCaches(scope: unknown = resolveTaskSceneCacheScope()): ScopedTaskSceneCaches {
  if ((typeof scope === "object" && scope !== null) || typeof scope === "function") {
    const key = scope as object;
    let bucket = scopedTaskSceneCacheByBridge.get(key);
    if (!bucket) {
      bucket = createEmptyScopedTaskSceneCaches();
      scopedTaskSceneCacheByBridge.set(key, bucket);
    }
    return bucket;
  }
  return fallbackTaskSceneCaches;
}

function setBoundedCacheEntry<V>(map: Map<string, V>, key: string, value: V): void {
  if (map.has(key)) {
    map.delete(key);
  }
  map.set(key, value);
  while (map.size > MAX_CACHED_TASK_SCENE_PAGES) {
    const oldestKey = map.keys().next().value;
    if (oldestKey === undefined) break;
    map.delete(oldestKey);
  }
}

function getCachedTaskScenePage(taskId: string): CachedTaskScenePageSnapshot | null {
  const hit = getScopedTaskSceneCaches().scenePages.get(taskId);
  return hit ? { ...hit, items: [...hit.items] } : null;
}

function putCachedTaskScenePage(
  entry: Omit<CachedTaskScenePageSnapshot, "updatedAtMs">,
  scope: unknown = resolveTaskSceneCacheScope(),
): CachedTaskScenePageSnapshot {
  const snapshot: CachedTaskScenePageSnapshot = {
    ...entry,
    items: [...entry.items],
    updatedAtMs: Date.now(),
  };
  if (resolveTaskSceneCacheScope() === scope) {
    setBoundedCacheEntry(getScopedTaskSceneCaches(scope).scenePages, entry.taskId, snapshot);
  }
  return snapshot;
}

function evictStaleCachedTaskScenePage(
  taskId: string,
  failedRevision: number,
  scope: unknown = resolveTaskSceneCacheScope(),
): void {
  if (resolveTaskSceneCacheScope() !== scope) return;
  const map = getScopedTaskSceneCaches(scope).scenePages;
  const existing = map.get(taskId);
  if (existing && existing.revision < failedRevision) {
    map.delete(taskId);
  }
}

function getCachedNisarMeta(taskId: string): CachedNisarMetaSnapshot | null {
  const hit = getScopedTaskSceneCaches().nisarMetas.get(taskId);
  return hit ? { ...hit, items: [...hit.items] } : null;
}

function putCachedNisarMeta(
  entry: CachedNisarMetaSnapshot,
  scope: unknown = resolveTaskSceneCacheScope(),
): void {
  if (resolveTaskSceneCacheScope() !== scope) return;
  setBoundedCacheEntry(getScopedTaskSceneCaches(scope).nisarMetas, entry.taskId, {
    ...entry,
    items: [...entry.items],
  });
}

function getCachedOrbitTaskPages(tasks: ApplicationTask[]): Record<string, OrbitTaskPage> {
  const map = getScopedTaskSceneCaches().orbitPages;
  const hydrated: Record<string, OrbitTaskPage> = {};
  for (const entry of tasks) {
    const cached = map.get(entry.task_id);
    if (cached && !cached.failed && cached.revision >= entry.revision) {
      hydrated[entry.task_id] = { ...cached, items: [...cached.items] };
    }
  }
  return hydrated;
}

export function resetDownloadTaskRowSceneCache(): void {
  scopedTaskSceneCacheByBridge = new WeakMap<object, ScopedTaskSceneCaches>();
  fallbackTaskSceneCaches = createEmptyScopedTaskSceneCaches();
}

export function getDownloadTaskRowSceneCacheSnapshot(
  taskId: string,
): CachedTaskScenePageSnapshot | null {
  return getCachedTaskScenePage(taskId);
}

function useOrbitTaskPages(expanded: boolean, tasks: ApplicationTask[]) {
  const taskSignature = tasks.map((task) => `${task.task_id}:${task.revision}`).join("|");
  const [pages, setPages] = useState<Record<string, OrbitTaskPage>>(() => getCachedOrbitTaskPages(tasks));
  const [retryVersions, setRetryVersions] = useState<Record<string, number>>({});
  const latestTasks = useRef(tasks);
  latestTasks.current = tasks;

  useEffect(() => {
    if (!expanded) return;
    let cancelled = false;
    const scopeAtStart = resolveTaskSceneCacheScope();
    setPages((current) => {
      const validIds = new Set(tasks.map((entry) => entry.task_id));
      let changed = false;
      const next: Record<string, OrbitTaskPage> = {};
      for (const [id, page] of Object.entries(current)) {
        if (validIds.has(id)) next[id] = page;
        else changed = true;
      }
      for (const entry of tasks) {
        if (!next[entry.task_id]) {
          const cached = getScopedTaskSceneCaches(scopeAtStart).orbitPages.get(entry.task_id);
          if (cached && !cached.failed && cached.revision >= entry.revision) {
            next[entry.task_id] = { ...cached, items: [...cached.items] };
            changed = true;
          }
        }
      }
      return changed ? next : current;
    });
    const requests = tasks.map(async (task) => {
      const failed = async () => {
        if (!cancelled) {
          if (resolveTaskSceneCacheScope() === scopeAtStart) {
            getScopedTaskSceneCaches(scopeAtStart).orbitPages.delete(task.task_id);
          }
          setPages((current) => ({
            ...current,
            [task.task_id]: { taskId: task.task_id, revision: task.revision, items: [], failed: true },
          }));
        }
      };
      try {
        const result = await loadApplicationTaskPage({
          task_id: task.task_id,
          expected_revision: task.revision,
          page_index: 0,
          page_size: MAX_UI_TASK_PAGE_SIZE,
        });
        const current = latestTasks.current.find((entry) => entry.task_id === task.task_id);
        if (cancelled || current?.revision !== task.revision) {
          return;
        }
        if (!result.ok || result.page.task_id !== task.task_id) {
          await failed();
          return;
        }
        // Read-only orbit page loads accept monotonic forward snapshots (>=)
        // and silently ignore strictly older stale responses (<) without flashing
        // a false orbit detail error.
        if (result.page.revision < task.revision) {
          return;
        }
        const resolvedRevision = Math.max(task.revision, result.page.revision);
        const nextPage: OrbitTaskPage = {
          taskId: task.task_id,
          revision: resolvedRevision,
          items: taskPageToSceneItems(result.page),
          failed: false,
        };
        if (resolveTaskSceneCacheScope() === scopeAtStart) {
          const prevCached = getScopedTaskSceneCaches(scopeAtStart).orbitPages.get(task.task_id);
          if (!prevCached || prevCached.failed || resolvedRevision >= prevCached.revision) {
            setBoundedCacheEntry(getScopedTaskSceneCaches(scopeAtStart).orbitPages, task.task_id, nextPage);
          }
        }
        setPages((currentPages) => {
          const existing = currentPages[task.task_id];
          if (existing && !existing.failed && existing.revision > nextPage.revision) {
            return currentPages;
          }
          return {
            ...currentPages,
            [task.task_id]: nextPage,
          };
        });
      } catch {
        const current = latestTasks.current.find((entry) => entry.task_id === task.task_id);
        if (!cancelled && current?.revision === task.revision) {
          await failed();
        }
      }
    });
    void Promise.all(requests);
    return () => { cancelled = true; };
  }, [expanded, taskSignature, retryVersions]);

  const retry = (taskId: string) => {
    getScopedTaskSceneCaches().orbitPages.delete(taskId);
    setPages((current) => {
      const next = { ...current };
      delete next[taskId];
      return next;
    });
    setRetryVersions((current) => ({ ...current, [taskId]: (current[taskId] ?? 0) + 1 }));
  };
  return { pages, retry };
}

function sceneStatusWord(status: TaskLifecycleStatus, finalizing = false): MessageKey {
  switch (status) {
    case "completed":
      return "downloads.status.completed";
    case "running":
      return finalizing ? "downloads.status.verifying" : "downloads.status.downloading";
    case "paused":
      return "downloads.status.paused";
    case "failed":
      return "downloads.row.failed";
    case "queued":
      return "downloads.row.waiting";
    case "cancelled":
      return "downloads.status.cancelled";
    case "interrupted":
      return "downloads.status.interrupted";
    default:
      return "downloads.detail.unknown";
  }
}

function sceneStatusDotClass(status: TaskLifecycleStatus): string {
  switch (status) {
    case "completed":
      return "bg-sp-success-text";
    case "running":
      return "bg-sp-accent";
    case "paused":
      return "bg-sp-warning-text";
    case "failed":
      return "bg-sp-danger-text";
    default:
      return "bg-sp-text-disabled";
  }
}

function sceneProgressBarFill(status: TaskLifecycleStatus): string {
  switch (status) {
    case "completed":
      return "bg-sp-success-text";
    case "running":
      return "bg-sp-accent";
    case "paused":
      return "bg-sp-warning-text";
    case "failed":
      return "bg-sp-danger-text";
    default:
      return "bg-sp-line";
  }
}

export const DownloadTaskRow = React.memo(function DownloadTaskRow({
  task,
  compact = false,
  canRetryFallback,
  onPause,
  onResume,
  onRetry,
  onRepairMissingTiles,
  onRetryFallback,
  onViewDetails,
  onOpenFolder = openOutputDirectory,
  onCancel,
  onDeleteHistory,
  onItemAction,
  priority = "normal",
  onTogglePriority,
  companions = [],
  independentOrbit = false,
  onOrbitAction = orbitItemAction,
  onOrbitAnnouncement,
  onConfigureAccount,
  onInstallRuntimeComponents,
  mapWorkspaceId = "manual",
}: TaskCardProps) {
  const { t, locale } = useI18n();
  const liveTileProgress = useXyzTileProgress(task.task_id);
  const tileProgressVm = useMemo(
    () => resolveTileProgressViewModel(liveTileProgress, task.status),
    [liveTileProgress, task.status],
  );
  const initialEffectiveTotalBytes = resolveTaskEffectiveTotalBytes(
    isSentinel1BurstTask(task) && !task.card_summary?.is_burst_task
      ? { ...task, dataset: task.dataset || "SLC-BURST" }
      : task,
  );
  const eta = useTaskEta(
    initialEffectiveTotalBytes !== null && !(typeof task.total_bytes === "number" && task.total_bytes > 0)
      ? { ...task, total_bytes: initialEffectiveTotalBytes }
      : task,
  );
  const panelId = useId();
  const [actionError, setActionError] = useState<string | null>(null);
  const [itemBusyKey, setItemBusyKey] = useState<string | null>(null);
  const [loadingMapItemKey, setLoadingMapItemKey] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<boolean>(false);
  const [scenePage, setScenePage] = useState<{
    taskId: string;
    revision: number;
    items: TaskSceneItem[];
    hiddenCount: number;
  } | null>(() => getCachedTaskScenePage(task.task_id));
  const [scenePageError, setScenePageError] = useState<{
    taskId: string;
    revision: number;
    message: string;
  } | null>(null);
  const [scenePageRetryVersion, setScenePageRetryVersion] = useState(0);
  const [expandRevalidateSeq, setExpandRevalidateSeq] = useState(0);

  const failedTaskProxyContext = useMemo(() => {
    if (task.status !== "failed") {
      return { visibleError: "", rawErrorText: "", codes: [] as string[] };
    }
    const directError = task.error
      ? typeof task.error === "string"
        ? task.error.trim()
        : task.error.message_zh?.trim() || ""
      : "";
    const firstFailureCode = task.failure?.codes?.[0] ?? null;
    const summaryError =
      task.failure?.message_zh?.trim() ||
      (firstFailureCode ? explainErrorCode(firstFailureCode) || firstFailureCode : "") ||
      (typeof task.failed_items_count === "number" && task.failed_items_count > 0
        ? t("downloads.row.failedItemsSummary", { count: task.failed_items_count })
        : "");
    const rawCombined = directError || summaryError;
    const visibleError =
      stripInternalDiagnosticSuffix(rawCombined) || rawCombined;
    const codes: string[] = [];
    if (typeof task.error === "object" && task.error?.code) {
      codes.push(task.error.code);
    }
    if (Array.isArray(task.failure?.codes)) {
      for (const c of task.failure.codes) {
        if (c && !codes.includes(c)) codes.push(c);
      }
    }
    return { visibleError, rawErrorText: rawCombined, codes };
  }, [task.status, task.error, task.failure, task.failed_items_count, t]);

  const {
    canSwitchToSystemProxyAndRetry,
    switchingProxy: switchingTaskProxy,
    switchToSystemProxyAndRetry,
  } = useNetworkProxyRetry({
    enabled:
      task.status === "failed" &&
      Boolean(onRetry) &&
      Boolean(failedTaskProxyContext.visibleError || failedTaskProxyContext.codes.length > 0),
    context: {
      providerId: task.source_provider_id || task.provider || null,
      datasetId: task.dataset || task.name || null,
      errorText: failedTaskProxyContext.rawErrorText || failedTaskProxyContext.visibleError,
    },
    codes: failedTaskProxyContext.codes,
    message: failedTaskProxyContext.rawErrorText || failedTaskProxyContext.visibleError,
  });
  const handledExpandRevalidateSeqRef = useRef(0);
  const [settledExpandedPageKey, setSettledExpandedPageKey] = useState<string | null>(() => {
    const cached = getCachedTaskScenePage(task.task_id);
    return cached ? `${cached.taskId}:${cached.revision}` : null;
  });
  const [nisarMetaState, setNisarMetaState] = useState<{
    taskId: string;
    revision: number;
    status: TaskLifecycleStatus;
    items: NisarHierarchyItemInput[];
    totalCount: number | null;
    envelope: unknown;
  } | null>(() => getCachedNisarMeta(task.task_id));
  const latestTaskRef = useRef(task);
  latestTaskRef.current = task;
  const isOrbitTask = isOrbitTaskRecord(task);
  const isIndependentOrbit = independentOrbit || isOrbitTask;
  const orbitTasks = isIndependentOrbit ? [task] : companions;
  const { pages: orbitPages, retry: retryOrbitPage } = useOrbitTaskPages(expanded, orbitTasks);
  const [orbitAction, setOrbitAction] = useState<{ key: string; kind: OrbitRowAction } | null>(null);
  const [orbitActionErrors, setOrbitActionErrors] = useState<Record<string, string>>({});
  const activeTaskSnapshot = task.status === "running" || task.status === "queued" ? task : null;

  useEffect(() => {
    setScenePage((prev) => (prev?.taskId === task.task_id ? prev : getCachedTaskScenePage(task.task_id)));
    setNisarMetaState((prev) => (prev?.taskId === task.task_id ? prev : getCachedNisarMeta(task.task_id)));
    setScenePageError((prev) => (prev?.taskId === task.task_id ? prev : null));
  }, [task.task_id]);

  useEffect(() => {
    setActionError(null);
  }, [task.status, task.revision, task.updated_at]);
  const hasCachedSingleScene =
    scenePage?.taskId === task.task_id &&
    scenePage.revision >= task.revision &&
    scenePage.items.length > 0;
  const hasLoadedNisarMeta =
    nisarMetaState?.taskId === task.task_id &&
    nisarMetaState.revision >= task.revision &&
    nisarMetaState.status === task.status;
  const inlineItems: NisarHierarchyItemInput[] =
    (task as { items?: NisarHierarchyItemInput[] | null }).items ??
    (task.scene_items as NisarHierarchyItemInput[] | undefined) ??
    [];
  const inlineFirstItem: NisarHierarchyItemInput | null = inlineItems[0] ?? null;
  const inlineFirstMetadata = inlineFirstItem?.metadata ?? null;
  const inlineSubsetEnvelope = inlineFirstMetadata?.nisar_subset_prepared_intent_v2_envelope;
  const isNisarTask = isNisarRadarTask(task);
  const initialNisarMeta = isNisarTask ? nisarTaskHierarchyMeta(task, inlineItems) : null;
  const isNisarSubsetTask =
    isNisarTask && (isNisarSubsetTaskLike(task) || initialNisarMeta?.isSubset === true);
  const initialScienceSummary = taskScienceParamSummary(task, {
    items: inlineItems,
    envelope: inlineSubsetEnvelope ?? null,
    metadata: inlineFirstMetadata,
  });
  const hasInlineItemMetadata = inlineItems.some(
    (item) => Boolean(item.metadata && typeof item.metadata === "object" && Object.keys(item.metadata).length > 0),
  );
  const hasCompleteSceneIds =
    (task.items_count ?? 1) > 0 && (task.scene_ids?.length ?? 0) >= (task.items_count ?? 1);
  const hasMissingStoreItems =
    (task.items_count ?? 1) > 0 && inlineItems.length === 0 && (task.scene_ids?.length ?? 0) === 0;
  const hasScenesMissingLocalItems =
    hasMissingStoreItems ||
    (isNisarTask &&
      (task.items_count ?? 1) > 0 &&
      inlineItems.length < (task.items_count ?? 1) &&
      !hasCompleteSceneIds);
  const needsMetadataForCompleteSceneIds =
    hasCompleteSceneIds &&
    !hasInlineItemMetadata &&
    (!initialScienceSummary || (task.items_count ?? 1) > 1 || task.category === "dem_convert");
  const hasInlineCanonicalStitchedOutput = hasCanonicalNisarStitchedOutput(inlineItems);
  const hasInlineItemDestination = inlineItems.some(
    (item) => typeof item.destination === "string" && item.destination.trim().length > 0,
  );
  const needsStitchOutputLoad =
    task.status === "completed" &&
    taskStitchMeta(task, inlineItems) !== null &&
    !hasInlineCanonicalStitchedOutput &&
    !hasInlineItemDestination;
  const hasMaterializedSummary = task.card_summary != null;
  const needNisarMetaAutoLoad =
    !hasMaterializedSummary &&
    (task.category === "scene_download" || task.category === "dem_convert") &&
    !isOrbitTask &&
    !hasCachedSingleScene &&
    !hasLoadedNisarMeta &&
    (hasScenesMissingLocalItems ||
      needsMetadataForCompleteSceneIds ||
      needsStitchOutputLoad ||
      (isNisarTask &&
        (!initialNisarMeta?.band ||
          (!initialNisarMeta?.productType && initialNisarMeta?.productTypes.length === 0) ||
          (isNisarSubsetTask && !inlineSubsetEnvelope && !inlineFirstMetadata))));
  const [settledSingleSceneTaskKey, setSettledSingleSceneTaskKey] = useState<string | null>(null);
  const singleSceneTaskKey = `${task.task_id}:${task.revision}`;
  const isSingleSceneSettled = settledSingleSceneTaskKey === singleSceneTaskKey;
  const needSingleSceneAutoLoad =
    !hasMaterializedSummary &&
    !isIndependentOrbit &&
    task.category === "scene_download" &&
    task.items_count === 1 &&
    !hasCachedSingleScene &&
    (!task.scene_items || task.scene_items.length === 0) &&
    (!task.scene_ids || task.scene_ids.length === 0);
  const showSingleSceneSkeleton = useDelayedFlag(
    needSingleSceneAutoLoad && !isSingleSceneSettled,
    300,
  );
  const needDemDeliverablesAutoLoad =
    !hasMaterializedSummary &&
    task.category === "dem_convert" &&
    task.status === "completed" &&
    !hasCachedSingleScene &&
    (!task.scene_items || task.scene_items.length === 0);

  const needExpandedLoad = expanded && !isIndependentOrbit && !hasCachedSingleScene;
  const isCurrentScenePageError =
    scenePageError?.taskId === task.task_id && scenePageError.revision === task.revision;
  const retryScenePage = () => {
    setScenePageError(null);
    setScenePageRetryVersion((current) => current + 1);
  };
  const isActiveTaskForLiveRefresh =
    task.status === "queued" ||
    task.status === "running" ||
    (task.status as string) === "planning";
  const liveProgressKey = `${task.done_bytes}:${task.network_bytes_received ?? ""}:${task.bytes_per_second ?? ""}:${task.updated_at ?? ""}:${task.completed_items_count ?? ""}:${task.failed_items_count ?? ""}:${task.paused_items_count ?? ""}:${task.skipped_items_count ?? ""}:${task.cancelled_items_count ?? ""}`;
  const liveRefreshInFlightRef = useRef(false);
  const livePendingFollowupRef = useRef(false);
  const liveNextTimerRef = useRef<number | null>(null);
  const liveSessionActiveRef = useRef(false);
  const liveRefreshFnRef = useRef<(() => Promise<void>) | null>(null);
  const liveScheduleFnRef = useRef<((delayMs: number) => void) | null>(null);
  const lastLiveRefreshAtRef = useRef(0);
  const liveRefreshGenRef = useRef(0);
  const prevLiveProgressKeyRef = useRef(liveProgressKey);

  useEffect(() => {
    const needSilentExpandRevalidate =
      expanded &&
      !isIndependentOrbit &&
      expandRevalidateSeq > handledExpandRevalidateSeqRef.current;
    if (
      (!needExpandedLoad &&
        !needSilentExpandRevalidate &&
        !needSingleSceneAutoLoad &&
        !needDemDeliverablesAutoLoad &&
        !needNisarMetaAutoLoad) ||
      isCurrentScenePageError ||
      (task.category !== "scene_download" && task.category !== "dem_convert")
    ) {
      return;
    }
    if (needSilentExpandRevalidate) {
      handledExpandRevalidateSeqRef.current = expandRevalidateSeq;
    }
    let cancelled = false;
    const scopeAtStart = resolveTaskSceneCacheScope();
    const taskId = task.task_id;
    const revision = task.revision;
    const taskStatus = task.status;
    const fetchFullPage =
      needExpandedLoad ||
      needSilentExpandRevalidate ||
      needSingleSceneAutoLoad ||
      needDemDeliverablesAutoLoad ||
      (needNisarMetaAutoLoad && (task.items_count ?? 1) > 1);

    const loadScenePage = async () => {
      const markAttemptedEmpty = () => {
        setNisarMetaState((prev) =>
          prev?.taskId === taskId && prev.revision === revision && prev.status === taskStatus
            ? prev
            : {
                taskId,
                revision,
                status: taskStatus,
                items: [],
                totalCount: null,
                envelope: null,
              },
        );
      };
      const recordSceneError = (message: string) => {
        if (expanded && fetchFullPage) {
          evictStaleCachedTaskScenePage(taskId, revision, scopeAtStart);
          setScenePageError({ taskId, revision, message });
        }
      };
      try {
        const result = await loadApplicationTaskPage({
          task_id: taskId,
          expected_revision: revision,
          page_index: 0,
          page_size: fetchFullPage ? MAX_UI_TASK_PAGE_SIZE : 1,
        });
        const current = latestTaskRef.current;
        if (cancelled || current.task_id !== taskId || current.revision !== revision) return;
        if (!result.ok) {
          markAttemptedEmpty();
          const errText =
            typeof result.error === "string" && result.error.trim().length > 0
              ? result.error.trim()
              : resolveTaskActionErrorText(result.error, t("downloads.row.sceneRefreshFailed"));
          recordSceneError(errText);
          return;
        }
        if (result.page.task_id !== taskId) {
          markAttemptedEmpty();
          recordSceneError(t("downloads.row.sceneRefreshFailed"));
          return;
        }
        // Read-only task detail loads observe the latest SQLite revision; a newer
        // revision is a valid monotonic forward snapshot, while strictly older
        // responses are silently ignored so bursts completing mid-flight never flash
        // a false refresh error banner.
        if (result.page.revision < revision) {
          return;
        }
        const resolvedRevision = result.page.revision;
        const loadedHierarchyItems: NisarHierarchyItemInput[] = result.page.items
          .map((entry) => entry.item
            ? {
                item_id: entry.item.item_id,
                display_name: entry.item.display_name,
                destination: entry.destination ?? null,
                metadata: entry.item.metadata ?? null,
                payload: entry.item.payload ?? null,
              }
            : null)
          .filter((entry): entry is NonNullable<typeof entry> => entry !== null);
        const firstEnvelope = loadedHierarchyItems[0]?.metadata?.nisar_subset_prepared_intent_v2_envelope;
        const nextNisarMeta: CachedNisarMetaSnapshot = {
          taskId,
          revision: resolvedRevision,
          status: taskStatus,
          items: loadedHierarchyItems,
          totalCount: result.page.total_count ?? null,
          envelope: firstEnvelope && typeof firstEnvelope === "object" ? firstEnvelope : null,
        };
        putCachedNisarMeta(nextNisarMeta, scopeAtStart);
        setNisarMetaState((prev) =>
          prev && prev.taskId === taskId && prev.revision > resolvedRevision
            ? prev
            : nextNisarMeta,
        );
        if (fetchFullPage) {
          const mappedItems = taskPageToSceneItems(result.page).map((mapped, index) => {
            const rawItemId = result.page.items[index]?.item?.item_id;
            return rawItemId && !mapped.item_id ? { ...mapped, item_id: rawItemId } : mapped;
          });
          lastLiveRefreshAtRef.current = Date.now();
          const nextScenePage = putCachedTaskScenePage(
            {
              taskId,
              revision: resolvedRevision,
              items: mappedItems,
              hiddenCount: Math.max(0, result.page.total_count - result.page.items.length),
            },
            scopeAtStart,
          );
          setScenePageError((prev) => (prev?.taskId === taskId ? null : prev));
          setScenePage((prev) =>
            prev && prev.taskId === taskId && prev.revision > resolvedRevision
              ? prev
              : nextScenePage,
          );
        }
      } catch {
        const current = latestTaskRef.current;
        if (!cancelled && current.task_id === taskId && current.revision === revision) {
          markAttemptedEmpty();
          recordSceneError(t("downloads.row.sceneRefreshFailed"));
        }
      } finally {
        if (!cancelled) {
          setSettledSingleSceneTaskKey(`${taskId}:${revision}`);
          if (fetchFullPage) {
            setSettledExpandedPageKey(`${taskId}:${revision}`);
          }
        }
      }
    };

    void loadScenePage();
    return () => {
      cancelled = true;
    };
  }, [needExpandedLoad, expandRevalidateSeq, needSingleSceneAutoLoad, needDemDeliverablesAutoLoad, needNisarMetaAutoLoad, isCurrentScenePageError, scenePageRetryVersion, expanded, isIndependentOrbit, task.task_id, task.revision, task.status, task.category, t]);

  // Live child-row progress refresh: byte/planning telemetry advances
  // download_engine_state.revision without bumping task_runtime.revision.
  // Keep session lifecycle decoupled from `liveProgressKey` so rapid telemetry
  // ticks NEVER cancel an in-flight `loadApplicationTaskPage` read.
  useEffect(() => {
    if (
      !expanded ||
      isIndependentOrbit ||
      !isActiveTaskForLiveRefresh ||
      !hasCachedSingleScene ||
      isCurrentScenePageError ||
      (task.category !== "scene_download" && task.category !== "dem_convert")
    ) {
      liveSessionActiveRef.current = false;
      livePendingFollowupRef.current = false;
      liveRefreshFnRef.current = null;
      return;
    }
    let sessionCancelled = false;
    liveSessionActiveRef.current = true;
    const taskId = task.task_id;
    const revision = task.revision;
    const taskStatus = task.status;

    const clearScheduledTimer = () => {
      if (liveNextTimerRef.current !== null) {
        window.clearTimeout(liveNextTimerRef.current);
        liveNextTimerRef.current = null;
      }
    };

    // Single coalesced scheduler shared by telemetry trailing nudges (800ms)
    // and periodic heartbeat refreshes (1000ms), avoiding back-to-back reads.
    const scheduleNext = (delayMs: number) => {
      if (sessionCancelled || !liveSessionActiveRef.current) return;
      clearScheduledTimer();
      liveNextTimerRef.current = window.setTimeout(() => {
        liveNextTimerRef.current = null;
        void refreshExpandedScenePage();
      }, Math.max(50, delayMs));
    };

    const refreshExpandedScenePage = async () => {
      if (sessionCancelled || !liveSessionActiveRef.current) return;
      if (liveRefreshInFlightRef.current) {
        livePendingFollowupRef.current = true;
        return;
      }
      clearScheduledTimer();
      const scopeAtRefresh = resolveTaskSceneCacheScope();
      const gen = ++liveRefreshGenRef.current;
      liveRefreshInFlightRef.current = true;
      livePendingFollowupRef.current = false;
      lastLiveRefreshAtRef.current = Date.now();
      try {
        const result = await loadApplicationTaskPage({
          task_id: taskId,
          expected_revision: revision,
          page_index: 0,
          page_size: MAX_UI_TASK_PAGE_SIZE,
        });
        const current = latestTaskRef.current;
        if (
          sessionCancelled ||
          !liveSessionActiveRef.current ||
          liveRefreshGenRef.current !== gen ||
          current.task_id !== taskId ||
          current.revision !== revision
        ) {
          return;
        }
        if (!result.ok || result.page.task_id !== taskId) {
          evictStaleCachedTaskScenePage(taskId, revision, scopeAtRefresh);
          setScenePageError({
            taskId,
            revision,
            message: !result.ok
              ? (typeof result.error === "string" && result.error.trim().length > 0
                  ? result.error.trim()
                  : resolveTaskActionErrorText(result.error, t("downloads.row.sceneRefreshFailed")))
              : t("downloads.row.sceneRefreshFailed"),
          });
          return;
        }
        if (result.page.revision < revision) {
          return;
        }
        const resolvedRevision = result.page.revision;
        const loadedHierarchyItems: NisarHierarchyItemInput[] = result.page.items
          .map((entry) => entry.item
            ? {
                item_id: entry.item.item_id,
                display_name: entry.item.display_name,
                destination: entry.destination ?? null,
                metadata: entry.item.metadata ?? null,
                payload: entry.item.payload ?? null,
              }
            : null)
          .filter((entry): entry is NonNullable<typeof entry> => entry !== null);
        const firstEnvelope = loadedHierarchyItems[0]?.metadata?.nisar_subset_prepared_intent_v2_envelope;
        const nextNisarMeta: CachedNisarMetaSnapshot = {
          taskId,
          revision: resolvedRevision,
          status: taskStatus,
          items: loadedHierarchyItems,
          totalCount: result.page.total_count ?? null,
          envelope: firstEnvelope && typeof firstEnvelope === "object" ? firstEnvelope : null,
        };
        putCachedNisarMeta(nextNisarMeta, scopeAtRefresh);
        setNisarMetaState((prev) =>
          prev && prev.taskId === taskId && prev.revision > resolvedRevision
            ? prev
            : nextNisarMeta,
        );
        const mappedItems = taskPageToSceneItems(result.page).map((mapped, index) => {
          const rawItemId = result.page.items[index]?.item?.item_id;
          return rawItemId && !mapped.item_id ? { ...mapped, item_id: rawItemId } : mapped;
        });
        const nextScenePage = putCachedTaskScenePage(
          {
            taskId,
            revision: resolvedRevision,
            items: mappedItems,
            hiddenCount: Math.max(0, result.page.total_count - result.page.items.length),
          },
          scopeAtRefresh,
        );
        setScenePageError((prev) => (prev?.taskId === taskId ? null : prev));
        setScenePage((prev) =>
          prev && prev.taskId === taskId && prev.revision > resolvedRevision
            ? prev
            : nextScenePage,
        );
      } catch {
        const current = latestTaskRef.current;
        if (
          !sessionCancelled &&
          liveSessionActiveRef.current &&
          liveRefreshGenRef.current === gen &&
          current.task_id === taskId &&
          current.revision === revision
        ) {
          evictStaleCachedTaskScenePage(taskId, revision, scopeAtRefresh);
          setScenePageError({
            taskId,
            revision,
            message: t("downloads.row.sceneRefreshFailed"),
          });
        }
      } finally {
        if (liveRefreshGenRef.current === gen) {
          liveRefreshInFlightRef.current = false;
          if (!sessionCancelled && liveSessionActiveRef.current) {
            const elapsed = Date.now() - lastLiveRefreshAtRef.current;
            if (livePendingFollowupRef.current) {
              livePendingFollowupRef.current = false;
              scheduleNext(800 - elapsed);
            } else {
              scheduleNext(1000 - elapsed);
            }
          }
        }
      }
    };

    liveRefreshFnRef.current = refreshExpandedScenePage;
    liveScheduleFnRef.current = scheduleNext;
    const initialElapsed = Date.now() - lastLiveRefreshAtRef.current;
    scheduleNext(1000 - initialElapsed);

    return () => {
      sessionCancelled = true;
      liveSessionActiveRef.current = false;
      livePendingFollowupRef.current = false;
      liveRefreshFnRef.current = null;
      liveScheduleFnRef.current = null;
      liveRefreshGenRef.current += 1;
      liveRefreshInFlightRef.current = false;
      clearScheduledTimer();
    };
  }, [
    expanded,
    isActiveTaskForLiveRefresh,
    hasCachedSingleScene,
    isCurrentScenePageError,
    task.task_id,
    task.revision,
    task.status,
    task.category,
    t,
  ]);

  // Telemetry nudge effect: NEVER cancels in-flight reads; marks pendingFollowup
  // when a read is already running or coalesces into the single scheduled timer.
  useEffect(() => {
    const telemetryChanged = prevLiveProgressKeyRef.current !== liveProgressKey;
    prevLiveProgressKeyRef.current = liveProgressKey;
    if (
      !telemetryChanged ||
      !expanded ||
      !isActiveTaskForLiveRefresh ||
      !hasCachedSingleScene ||
      !liveSessionActiveRef.current
    ) {
      return;
    }
    if (liveRefreshInFlightRef.current) {
      livePendingFollowupRef.current = true;
      return;
    }
    const elapsed = Date.now() - lastLiveRefreshAtRef.current;
    if (elapsed >= 800) {
      void liveRefreshFnRef.current?.();
    } else {
      liveScheduleFnRef.current?.(800 - elapsed);
    }
  }, [liveProgressKey, expanded, isActiveTaskForLiveRefresh, hasCachedSingleScene]);

  const currentScenePage =
    scenePage?.taskId === task.task_id &&
    (scenePage.revision >= task.revision ||
      (expanded && !isCurrentScenePageError && scenePage.revision <= task.revision))
      ? scenePage
      : null;
  const rawSceneItems =
    isCurrentScenePageError && scenePage && scenePage.revision < task.revision
      ? undefined
      : (currentScenePage?.items ?? task.scene_items);
  const sceneItems = useMemo(
    () => (rawSceneItems ? groupBurstCompanionItems(rawSceneItems) : rawSceneItems),
    [rawSceneItems]
  );
  const taskEstimatedBytes = lookupSubsetSizeEstimate(task.task_id, task.scene_ids);
  const orbitTaskSignature = orbitTasks.map((entry) => `${entry.task_id}:${entry.revision}`).join("|");

  useEffect(() => {
    setOrbitAction(null);
    setOrbitActionErrors({});
  }, [orbitTaskSignature]);

  const runOrbitAction = async (companion: ApplicationTask, item: TaskSceneItem, kind: OrbitRowAction) => {
    if (orbitAction !== null || !item.item_id) return;
    const key = `orbit:${companion.task_id}:${item.item_id}`;
    setOrbitAction({ key, kind });
    setOrbitActionErrors((current) => ({ ...current, [key]: "" }));
    try {
      await onOrbitAction(companion, item, kind);
      const submittedKey =
        kind === "check"
          ? "downloads.row.orbitCheckSubmitted"
          : kind === "use_resorb"
            ? "downloads.row.orbitResorbSubmitted"
            : kind === "upgrade_poeorb"
              ? "downloads.row.orbitUpgradeSubmitted"
              : "downloads.row.orbitCancelSubmitted";
      onOrbitAnnouncement?.(t(submittedKey));
    } catch (error: unknown) {
      const failedKey =
        kind === "check"
          ? "downloads.row.orbitCheckFailed"
          : kind === "use_resorb"
            ? "downloads.row.orbitResorbFailed"
            : kind === "upgrade_poeorb"
              ? "downloads.row.orbitUpgradeFailed"
              : "downloads.row.orbitCancelFailed";
      setOrbitActionErrors((current) => ({
        ...current,
        [key]: resolveTaskActionErrorText(error, t(failedKey)),
      }));
    } finally {
      setOrbitAction(null);
    }
  };

  const renderOrbitItemRow = (companion: ApplicationTask, item: TaskSceneItem, pageRevision: number, indented: boolean) => {
    const key = `orbit:${companion.task_id}:${item.item_id}`;
    return (
      <OrbitChildRow
        key={key}
        task={companion}
        item={item}
        sourcePaused={!isIndependentOrbit && task.status === "paused"}
        indented={indented}
        revisionChanged={pageRevision !== companion.revision}
        action={orbitAction?.key === key ? orbitAction.kind : null}
        error={orbitActionErrors[key] || null}
        onAction={(target, targetItem, kind) => void runOrbitAction(target, targetItem, kind)}
      />
    );
  };

  const orbitRowsForScene = (sceneId: string) => orbitTasks.flatMap((companion) => {
    const page = orbitPages[companion.task_id];
    if (!page || page.failed || page.taskId !== companion.task_id) return [];
    return page.items
      .filter((item) => item.scene_id === sceneId)
      .map((item) => renderOrbitItemRow(companion, item, page.revision, !isIndependentOrbit));
  });

  const independentOrbitRows = () => {
    const page = orbitPages[task.task_id];
    if (page?.failed) return [];
    if (page && page.taskId === task.task_id) {
      return page.items.map((item) => renderOrbitItemRow(task, item, page.revision, false));
    }
    if (task.scene_items && task.scene_items.length > 0) {
      return task.scene_items.map((item) => renderOrbitItemRow(task, item, task.revision, false));
    }
    return [];
  };

  const orbitPageMessages = () => orbitTasks.map((companion) => {
    const page = orbitPages[companion.task_id];
    if (!page) {
      if (isIndependentOrbit && companion.task_id === task.task_id && task.scene_items && task.scene_items.length > 0) {
        return null;
      }
      return <OrbitPageMessage key={companion.task_id} failed={false} onRetry={() => retryOrbitPage(companion.task_id)} />;
    }
    if (page.failed) {
      return <OrbitPageMessage key={companion.task_id} failed onRetry={() => retryOrbitPage(companion.task_id)} />;
    }
    if (page.items.length === 0) {
      return <div role="listitem" key={companion.task_id} className="px-2 py-1 text-xs text-sp-text-muted">{t("downloads.row.emptyOrbitDetails")}</div>;
    }
    return null;
  });

  const runAction = async (fn?: () => void | Promise<void>) => {
    if (!fn) return;
    setActionError(null);
    try {
      await fn();
    } catch (err: unknown) {
      setActionError(resolveTaskActionErrorText(err, t("downloads.task.actionFailed")));
    }
  };
  const repairBusyRef = useRef(false);
  const [repairBusy, setRepairBusy] = useState(false);
  useEffect(() => {
    repairBusyRef.current = false;
    setRepairBusy(false);
  }, [task.task_id]);
  const handleRepairMissingClick = async () => {
    if (repairBusyRef.current) return;
    repairBusyRef.current = true;
    setRepairBusy(true);
    try {
      await runAction(
        onRepairMissingTiles ??
          (async () => {
            const resp = await repairMissingXyzTiles(task.task_id);
            if (resp?.progress) seedXyzTileProgress(resp.progress);
          }),
      );
    } finally {
      repairBusyRef.current = false;
      setRepairBusy(false);
    }
  };

  const openFolder = async (open: (task: TaskOutputRef) => void | Promise<void>) => {
    setActionError(null);
    try {
      await open({ task_id: task.task_id, revision: task.revision });
    } catch (err: unknown) {
      setActionError(openTaskOutputErrorText(err));
    }
  };

  const runSceneItemAction = async (
    item: TaskSceneItem,
    action: UnifiedTaskItemAction,
    options?: { parentPaused?: boolean },
  ) => {
    const memberIds = eligibleMemberIdsForAction(item, action, options);
    if (!onItemAction || memberIds.length === 0 || itemBusyKey) return;
    const key = `${memberIds[0]}:${action}`;
    setItemBusyKey(key);
    setActionError(null);
    try {
      for (const memberId of memberIds) {
        const memberStatus = item.member_statuses?.[memberId] ?? item.status;
        await onItemAction(
          task,
          memberId === item.item_id
            ? item
            : {
                ...item,
                item_id: memberId,
                status:
                  options?.parentPaused &&
                  (memberStatus === "queued" || memberStatus === "running" || memberStatus === "paused")
                    ? "paused"
                    : memberStatus,
              },
          action,
        );
      }
    } catch (err: unknown) {
      setActionError(resolveTaskActionErrorText(err, t("downloads.task.actionFailed")));
    } finally {
      setItemBusyKey(null);
    }
  };

  const sceneCount =
    task.scene_items?.length || task.scene_ids?.length || task.items_count || 0;
  const hasMultiScene = sceneCount >= 1 || orbitTasks.length > 0 || isIndependentOrbit;
  const [detailsExpanded, setDetailsExpanded] = useState(false);
  const detailExpanded = !compact && (hasMultiScene ? expanded : detailsExpanded);
  const expandLabel = t(detailExpanded
    ? (isIndependentOrbit ? "downloads.row.collapseScenes" : orbitTasks.length > 0 ? "downloads.row.collapseScenesAndCompanions" : "downloads.row.collapseScenes")
    : (isIndependentOrbit ? "downloads.row.expandScenes" : orbitTasks.length > 0 ? "downloads.row.expandScenesAndCompanions" : "downloads.row.expandScenes"));

  const isGacosWebform = isGacosWebformTask(task);
  const isGacosSubmitted = isGacosSubmissionConfirmed(task);
  const isHistoryRow = isTaskHistoryRow(task);
  const currentNisarState =
    nisarMetaState?.taskId === task.task_id && nisarMetaState.revision >= task.revision
      ? nisarMetaState
      : null;
  const currentNisarItems: readonly NisarHierarchyItemInput[] =
    currentNisarState && currentNisarState.items.length > 0
      ? currentNisarState.items
      : sceneItems && sceneItems.length > 0
        ? (sceneItems as readonly NisarHierarchyItemInput[]).map((item, index) => {
            const fallbackMeta =
              (item as { metadata?: Record<string, unknown> | null }).metadata ??
              (item.item_id
                ? inlineItems.find((candidate) => candidate.item_id === item.item_id)?.metadata
                : undefined) ??
              (item.scene_id
                ? inlineItems.find((candidate) => candidate.scene_id === item.scene_id)?.metadata
                : undefined) ??
              inlineItems[index]?.metadata ??
              null;
            return fallbackMeta ? { ...item, metadata: fallbackMeta } : item;
          })
        : inlineItems;
  const isBurstTask = isSentinel1BurstTask(task, currentNisarItems);
  const displayTitle = normalizeTaskDisplayName(task, currentNisarItems);
  const providerLabel = normalizeTaskProviderLabel(task.provider, task);
  const dataChannelLabel = taskDataChannelLabel(task.data_channel);
  const dataChannelKnown = dataChannelLabel !== t("downloads.row.unknownChannel");
  const showDataChannel =
    typeof task.data_channel === "string" && task.data_channel.trim().length > 0;
  const isDem = task.category === "dem_convert";
  const currentNisarTotalCount =
    currentNisarState?.totalCount ??
    (currentScenePage ? currentScenePage.items.length + currentScenePage.hiddenCount : null) ??
    task.items_count ??
    null;
  const currentNisarFirstItem = currentNisarItems[0] ?? null;
  const nisarMeta = nisarTaskHierarchyMeta(task, currentNisarItems, {
    loadedCount: currentNisarItems.length,
    totalCount: currentNisarTotalCount,
  });
  const liveSynthSeqRef = useRef(1_000_000_000);
  const [cooldownUntilMs, setCooldownUntilMs] = useState<number>(0);
  const cooldownNowMs = useSharedSecondNow(isActiveTaskForLiveRefresh && cooldownUntilMs > 0);
  const isBhoonidhiTask = useMemo(() => {
    const providerText = `${task.provider ?? ""} ${task.source_provider_id ?? ""} ${task.dataset ?? ""}`.toLowerCase();
    if (providerText.includes("bhoonidhi") || providerText.includes("isro")) return true;
    if ((task.scene_ids ?? []).some((id) => /^NISAR_S\d*_/i.test(id || ""))) return true;
    return currentNisarItems.some((item) => {
      const meta = item.metadata && typeof item.metadata === "object"
        ? (item.metadata as Record<string, unknown>)
        : null;
      const metaProv = typeof meta?.provider_id === "string" ? meta.provider_id.toLowerCase() : "";
      const metaBand = typeof meta?.band === "string" ? meta.band.toUpperCase() : "";
      return metaProv.includes("bhoonidhi") || metaProv.includes("isro") || metaBand === "S";
    });
  }, [task.provider, task.source_provider_id, task.dataset, task.scene_ids, currentNisarItems]);
  const prevCooldownProgressRef = useRef({
    status: task.status,
    doneBytes: task.done_bytes,
    completedCount: task.completed_items_count ?? 0,
    failedCount: task.failed_items_count ?? 0,
  });
  useEffect(() => {
    const prev = prevCooldownProgressRef.current;
    const next = {
      status: task.status,
      doneBytes: task.done_bytes,
      completedCount: task.completed_items_count ?? 0,
      failedCount: task.failed_items_count ?? 0,
    };
    prevCooldownProgressRef.current = next;
    if (!isActiveTaskForLiveRefresh) {
      setCooldownUntilMs(0);
      return;
    }
    const progressChanged =
      prev.status !== next.status ||
      prev.doneBytes !== next.doneBytes ||
      prev.completedCount !== next.completedCount ||
      prev.failedCount !== next.failedCount;
    const flowing = typeof task.bytes_per_second === "number" && task.bytes_per_second > 0;
    if (progressChanged || flowing) {
      setCooldownUntilMs(0);
    }
  }, [
    isActiveTaskForLiveRefresh,
    task.status,
    task.done_bytes,
    task.bytes_per_second,
    task.completed_items_count,
    task.failed_items_count,
  ]);
  useEffect(() => {
    if (!isActiveTaskForLiveRefresh) {
      setCooldownUntilMs(0);
      return;
    }
    return subscribeDesktopHostEvent<Record<string, unknown>>(
      "download:rate-limit-cooldown",
      (payload) => {
        if (!payload || typeof payload !== "object") return;
        if (typeof payload.task_id === "string" && payload.task_id !== task.task_id) return;
        const evProvider = typeof payload.provider_id === "string" ? payload.provider_id.toLowerCase() : "";
        if (evProvider.includes("bhoonidhi") && !isBhoonidhiTask) return;
        const remSecs =
          typeof payload.remaining_seconds === "number" && Number.isFinite(payload.remaining_seconds)
            ? payload.remaining_seconds
            : 0;
        if (remSecs <= 0) {
          setCooldownUntilMs(0);
          return;
        }
        const untilMs =
          typeof payload.cooldown_until_ms === "number" && payload.cooldown_until_ms > 0
            ? payload.cooldown_until_ms
            : Date.now() + remSecs * 1000;
        setCooldownUntilMs(untilMs);
      },
    );
  }, [isActiveTaskForLiveRefresh, isBhoonidhiTask, task.task_id]);
  useEffect(() => {
    if (!isActiveTaskForLiveRefresh || cooldownUntilMs <= 0) {
      return;
    }
    if (cooldownUntilMs <= cooldownNowMs) {
      setCooldownUntilMs(0);
    }
  }, [isActiveTaskForLiveRefresh, cooldownUntilMs, cooldownNowMs]);
  const cooldownRemainingSecs =
    isActiveTaskForLiveRefresh && cooldownUntilMs > cooldownNowMs
      ? Math.max(1, Math.ceil((cooldownUntilMs - cooldownNowMs) / 1000))
      : 0;
  const rateLimitCooldownLine =
    cooldownRemainingSecs > 0
      ? t(
          isBhoonidhiTask
            ? "downloads.row.rateLimitCooldownIsro"
            : "downloads.row.rateLimitCooldownGeneric",
          { seconds: cooldownRemainingSecs },
        )
      : null;

  const [liveSynthesisEvents, setLiveSynthesisEvents] = useState<TaskEventLike[]>([]);
  const [persistedSynthesisEvents, setPersistedSynthesisEvents] = useState<{
    taskId: string;
    revision: number;
    status: "resolved" | "failed";
    events: TaskEventLike[];
  } | null>(null);
  const badgeMeta = taskProductBadgeMeta(task, currentNisarItems);
  const rowEventLikes: readonly TaskEventLike[] = useMemo(() => {
    const persisted =
      persistedSynthesisEvents?.taskId === task.task_id &&
      persistedSynthesisEvents.revision === task.revision
        ? persistedSynthesisEvents.events
        : [];
    return [...persisted, ...liveSynthesisEvents];
  }, [liveSynthesisEvents, persistedSynthesisEvents, task.task_id, task.revision]);
  const synthesisSummary = useMemo(
    () => taskMultiframeSynthesisSummary(task, currentNisarItems, rowEventLikes),
    [task, currentNisarItems, rowEventLikes],
  );
  const stitchMeta = taskStitchMeta(task, currentNisarItems, rowEventLikes);

  const hasCanonicalStitchedOutput = useMemo(
    () =>
      hasCanonicalNisarStitchedOutput(currentNisarItems) ||
      Boolean(task.card_summary?.stitch_outcome?.has_canonical_output),
    [currentNisarItems, task.card_summary?.stitch_outcome?.has_canonical_output],
  );

  useEffect(() => {
    setLiveSynthesisEvents([]);
    return subscribeDesktopHostEvent<Record<string, unknown>>(
      "nisar:subset-mosaic-done",
      (payload) => {
        if (!payload || typeof payload !== "object") return;
        if (payload.task_id !== task.task_id) return;
        if (payload.warning_kind === "manifest_write_failed") return;
        const rawMode = typeof payload.mode === "string" ? payload.mode : null;
        const rawCode = typeof payload.code === "string" ? payload.code : null;
        const cleanCode = extractAllowlistedMultiframeCode(rawCode);
        const rawGroupId = typeof payload.group_id === "string" ? payload.group_id.trim() : "";
        const isFallback = payload.fallback_separate === true;
        const isOk = !isFallback && payload.ok === true;
        if (!isFallback && !isOk) return;
        liveSynthSeqRef.current += 1;
        setLiveSynthesisEvents((prev) => [
          ...prev,
          {
            sequence: liveSynthSeqRef.current,
            group_id: rawGroupId || null,
            ok: isOk,
            fallback_separate: isFallback,
            event_kind: "updated",
            code: cleanCode,
            payload: {
              mode: rawMode,
              group_id: rawGroupId || null,
              ok: isOk,
              fallback_separate: isFallback,
              ...(cleanCode ? { code: cleanCode } : {}),
            },
          },
        ]);
      },
    );
  }, [task.task_id]);

  // After restart, always verify persisted task_events once for completed
  // stitch-flagged tasks, tasks with canonical _CONCAT/_MOSAIC filenames (a
  // mixed-group task can have both a stitched output and a separate
  // fallback_separate group), and completed multi-scene NISAR tasks whose
  // stitch completion may exist only as a persisted task event.
  const isMultiSceneTask =
    (task.items_count ?? 0) >= 2 ||
    (task.completed_items_count ?? 0) >= 2 ||
    (task.scene_ids?.length ?? 0) >= 2 ||
    currentNisarItems.length >= 2;
  const shouldCheckPersistedFallback =
    !hasMaterializedSummary &&
    task.status === "completed" &&
    (stitchMeta !== null ||
      hasCanonicalStitchedOutput ||
      (isNisarTask && isMultiSceneTask)) &&
    (persistedSynthesisEvents?.taskId !== task.task_id ||
      persistedSynthesisEvents.revision !== task.revision);
  useEffect(() => {
    if (!shouldCheckPersistedFallback) return;
    let cancelled = false;
    const taskId = task.task_id;
    const revision = task.revision;
    void loadPaginatedTaskEvents({
      task_id: taskId,
      expected_revision: revision,
      page_size: 50,
      isCancelled: () => cancelled,
    })
      .then((res) => {
        if (cancelled) return;
        const mapped: TaskEventLike[] = res.allItems.map((ev) => ({
          sequence: ev.sequence,
          item_label: ev.item_label,
          event_kind: ev.event_kind,
          code: ev.code,
          message_zh: ev.message_zh,
        }));
        setPersistedSynthesisEvents({
          taskId,
          revision,
          status: res.fullyResolved ? "resolved" : "failed",
          events: mapped,
        });
      })
      .catch(() => {
        if (!cancelled) {
          setPersistedSynthesisEvents({
            taskId,
            revision,
            status: "failed",
            events: [],
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [shouldCheckPersistedFallback, task.task_id, task.revision]);
  const persistedLookupResolved =
    persistedSynthesisEvents?.taskId === task.task_id &&
    persistedSynthesisEvents.revision === task.revision &&
    persistedSynthesisEvents.status === "resolved";
  const isTerminalStitchTask =
    task.status === "completed" ||
    task.status === "failed" ||
    task.status === "cancelled";
  const csStitch = task.card_summary?.stitch_outcome ?? null;
  const hasFallbackOnly = synthesisSummary.hasAnyFallback && !synthesisSummary.hasAnyCompleted;
  // Fail closed for canonical stitched filenames on completed tasks: never show
  // the stitch icon while fallback verification is pending/failed or if
  // fallback_separate is present without a confirmed stitch completion event.
  const showStitchBadge =
    stitchMeta !== null &&
    !hasFallbackOnly &&
    (task.status === "completed"
      ? (synthesisSummary.hasAnyCompleted && !hasFallbackOnly) ||
        (hasMaterializedSummary &&
          (csStitch?.status === "stitched" || csStitch?.status === "mixed")) ||
        (hasCanonicalStitchedOutput &&
          (persistedLookupResolved ||
            (hasMaterializedSummary && csStitch?.status !== "fallback_separate")) &&
          !synthesisSummary.hasAnyFallback)
      : !isTerminalStitchTask);
  const stitchTooltip = stitchMeta
    ? stitchMeta.mode === "s1_burst_safe"
      ? t("downloads.row.stitchS1BurstSafeTooltip")
      : stitchMeta.mode === "rslc_concat"
        ? t("downloads.row.stitchRslcConcatTooltip")
        : t("downloads.row.stitchL2MosaicTooltip")
    : "";
  const subsetPlanSummary = taskScienceParamSummary(task, {
    items: currentNisarItems,
    envelope: currentNisarState?.envelope ?? inlineSubsetEnvelope ?? null,
    metadata: currentNisarFirstItem?.metadata ?? null,
  });
  const rawDataType =
    isGacosWebform && badgeMeta.label === displayTitle
      ? t("downloads.row.gacosTypeBadge")
      : badgeMeta.label;
  const preliminaryShowProductBadge = Boolean(
    rawDataType &&
      rawDataType !== "—" &&
      rawDataType.toLowerCase() !== displayTitle.toLowerCase() &&
      !(
        displayTitle.toLowerCase().endsWith(` ${rawDataType.toLowerCase()}`) ||
        (isOrbitTask && displayTitle.toUpperCase().includes(rawDataType.toUpperCase()))
      ),
  );
  // Deduplicate redundant trailing product suffix when the product pill already shows it
  // (e.g. "Sentinel-1 SLC" + [SLC] -> "Sentinel-1" + [SLC], "Sentinel-2 L2A" + [L2A] -> "Sentinel-2" + [L2A]).
  const deduplicatedDisplayTitle = (() => {
    if (!preliminaryShowProductBadge || isGacosWebform || isOrbitTask || !rawDataType) return displayTitle;
    const suffix = ` ${rawDataType}`;
    if (
      displayTitle.length > suffix.length &&
      displayTitle.toUpperCase().endsWith(suffix.toUpperCase())
    ) {
      return displayTitle.slice(0, displayTitle.length - suffix.length).trimEnd();
    }
    return displayTitle;
  })();
  // Strip redundant leading title prefix from the product pill
  // (e.g. title "Sentinel-1" + raw badge "Sentinel-1 SLC" -> pill "SLC"; never leave an empty pill).
  const dataType = (() => {
    if (!rawDataType || isGacosWebform || isOrbitTask) return rawDataType;
    const prefix = `${deduplicatedDisplayTitle} `;
    if (
      rawDataType.length > prefix.length &&
      rawDataType.toUpperCase().startsWith(prefix.toUpperCase())
    ) {
      const stripped = rawDataType.slice(prefix.length).trim();
      return stripped || rawDataType;
    }
    return rawDataType;
  })();
  const showProductBadge = Boolean(
    dataType &&
      dataType !== "—" &&
      dataType.toLowerCase() !== deduplicatedDisplayTitle.toLowerCase() &&
      !(
        deduplicatedDisplayTitle.toLowerCase().endsWith(` ${dataType.toLowerCase()}`) ||
        (isOrbitTask && deduplicatedDisplayTitle.toUpperCase().includes(dataType.toUpperCase()))
      ),
  );
  const hideRedundantDemResolutionLine =
    isDem &&
    Boolean(subsetPlanSummary) &&
    /^\d+\s*m$/i.test(subsetPlanSummary!.trim()) &&
    deduplicatedDisplayTitle
      .toLowerCase()
      .replace(/\s+/g, "")
      .includes(subsetPlanSummary!.trim().toLowerCase().replace(/\s+/g, ""));
  const visibleSubsetPlanSummary = hideRedundantDemResolutionLine ? null : subsetPlanSummary;
  const cachedSingleSceneId =
    scenePage?.taskId === task.task_id ? scenePage.items[0]?.scene_id : null;
  const materializedSingleScene =
    !isGacosWebform ? (task.card_summary?.single_scene_name ?? null) : null;
  const orbitItem = isOrbitTask ? orbitPages[task.task_id]?.items[0] ?? task.scene_items?.[0] : null;
  const rawSingleSceneName =
    !isGacosWebform && sceneCount === 1
      ? (orbitItem && orbitFileName(orbitItem)) ||
        materializedSingleScene ||
        sceneItems?.[0]?.scene_id ||
        cachedSingleSceneId ||
        task.scene_ids?.[0] ||
        null
      : null;
  const isXyzTileTask =
    tileProgressVm !== null ||
    (task.dataset || "").trim().toLowerCase() === "xyz_tiles" ||
    (task.source_provider_id || "").trim().toLowerCase() === "open_geodata.xyz_tiles";
  const formattedSingleSceneName = rawSingleSceneName
    ? formatReadableSceneId(rawSingleSceneName)
    : null;
  const singleSceneName =
    isXyzTileTask || (formattedSingleSceneName && formattedSingleSceneName === displayTitle)
      ? null
      : formattedSingleSceneName;

  const effectiveTotalBytes = !isNisarSubsetTask
    ? resolveTaskEffectiveTotalBytes(
        isBurstTask && !task.card_summary?.is_burst_task
          ? { ...task, dataset: task.dataset || "SLC-BURST" }
          : task,
      )
    : typeof task.total_bytes === "number" && task.total_bytes > 0
      ? task.total_bytes
      : null;
  const hasTotalBytes =
    typeof effectiveTotalBytes === "number" &&
    effectiveTotalBytes > 0 &&
    task.bytes_reported !== false;
  const percent = hasTotalBytes
    ? Math.min(100, Math.round((task.done_bytes / effectiveTotalBytes!) * 100))
    : null;
  const runningSceneItems = sceneItems?.filter((item) => item.status === "running") ?? [];
  const hasActiveSpeed =
    typeof task.bytes_per_second === "number" && task.bytes_per_second > 0;
  const currentNetworkBytes =
    typeof task.network_bytes_received === "number" &&
    Number.isFinite(task.network_bytes_received)
      ? Math.max(0, task.network_bytes_received)
      : null;
  const byteProgressRef = useRef<{
    taskId: string;
    doneBytes: number;
    networkBytes: number | null;
    lastAdvanceAtMs: number;
  }>({
    taskId: task.task_id,
    doneBytes: task.done_bytes,
    networkBytes: currentNetworkBytes,
    lastAdvanceAtMs: Date.now(),
  });
  if (byteProgressRef.current.taskId !== task.task_id) {
    byteProgressRef.current = {
      taskId: task.task_id,
      doneBytes: task.done_bytes,
      networkBytes: currentNetworkBytes,
      lastAdvanceAtMs: Date.now(),
    };
  } else if (
    task.done_bytes > byteProgressRef.current.doneBytes ||
    (currentNetworkBytes !== null &&
      (byteProgressRef.current.networkBytes === null ||
        currentNetworkBytes > byteProgressRef.current.networkBytes))
  ) {
    byteProgressRef.current = {
      taskId: task.task_id,
      doneBytes: task.done_bytes,
      networkBytes: currentNetworkBytes,
      lastAdvanceAtMs: Date.now(),
    };
  }
  const [speedCheckNowMs, setSpeedCheckNowMs] = useState<number>(() => Date.now());
  useEffect(() => {
    const nowMs = Date.now();
    setSpeedCheckNowMs(nowMs);
    if (task.status !== "running" || !hasActiveSpeed) {
      return;
    }
    const elapsed = nowMs - byteProgressRef.current.lastAdvanceAtMs;
    const delay = Math.max(50, STALE_SPEED_IDLE_MS - elapsed);
    const timer = window.setTimeout(() => {
      setSpeedCheckNowMs(Date.now());
    }, delay);
    return () => {
      window.clearTimeout(timer);
    };
  }, [task.task_id, task.status, hasActiveSpeed, task.done_bytes, currentNetworkBytes]);

  const speedIsStale = isDownloadSpeedStale({
    isRunning: task.status === "running",
    hasPositiveSpeed: hasActiveSpeed,
    lastByteAdvanceAtMs: byteProgressRef.current.lastAdvanceAtMs,
    nowMs: speedCheckNowMs,
  });
  const effectiveSpeedFormatted = speedIsStale ? undefined : task.speed_formatted;
  const isTerminalTask =
    task.status === "completed" ||
    task.status === "failed" ||
    task.status === "cancelled" ||
    task.status === "interrupted";
  const isPrePlanSubset = isNisarSubsetTask && !hasTotalBytes && !isTerminalTask;
  const allRunningItemsFinalizing =
    runningSceneItems.length > 0 &&
    runningSceneItems.every(
      (item) =>
        typeof item.total_bytes === "number" &&
        item.total_bytes > 0 &&
        item.done_bytes >= item.total_bytes,
    );
  const isTaskFinalizing =
    task.status === "running" &&
    task.category !== "dem_convert" &&
    !hasActiveSpeed &&
    ((hasTotalBytes && task.done_bytes >= effectiveTotalBytes!) || allRunningItemsFinalizing);

  const partialPausedBadge = useMemo(
    () =>
      isGacosWebform
        ? null
        : computePartialPausedBadge(
            task,
            currentScenePage?.items ?? task.scene_items ?? null,
            {
              isPageTruncated: Boolean(currentScenePage && currentScenePage.hiddenCount > 0),
              isBurstTask,
            },
          ),
    [isGacosWebform, task, currentScenePage, isBurstTask],
  );

  const progressFillClass =
    task.status === "completed"
      ? "bg-sp-success-text"
      : task.status === "running"
        ? "bg-sp-accent"
        : task.status === "paused"
          ? "bg-sp-warning-text"
          : task.status === "failed"
            ? "bg-sp-danger-text"
            : "bg-sp-line";

  const outputDir = taskOutputDir(task);
  const replayableSearch =
    typeof canRetryFallback === "boolean"
      ? canRetryFallback
      : isTaskFallbackEligible(task);
  const rawActions = getAvailableTaskActions(
    task.status,
    outputDir !== null && !isGacosWebform,
    replayableSearch,
  );
  const compactAllowed = new Set([
    "pause",
    "resume",
    "cancel",
    "retry",
    "retry_fallback",
    "details",
  ]);
  const scopedActions = compact
    ? rawActions.filter((action) => compactAllowed.has(action))
    : rawActions;
  const filteredActions = isGacosWebform
    ? scopedActions.filter(
        (action) =>
          action !== "pause" &&
          action !== "resume" &&
          action !== "retry" &&
          action !== "retry_fallback" &&
          action !== "open_folder" &&
          !(isHistoryRow && action === "cancel")
      )
    : scopedActions;
  const actions =
    isGacosWebform && !filteredActions.includes("details")
      ? [...filteredActions, "details" as const]
      : filteredActions;

  // 拼接第二行摘要信息
  const line2Parts: Array<{ text: string; isSpeed?: boolean }> = [];
  if (providerLabel && !isDem) line2Parts.push({ text: providerLabel });
  if (task.dataset) {
    const rawDatasetToken = task.dataset.trim();
    const normDataset = rawDatasetToken.toLowerCase().replace(/[\s_-]+/g, "");
    const normTitle = deduplicatedDisplayTitle.toLowerCase().replace(/[\s_-]+/g, "");
    const datasetAlreadyInTitle =
      normDataset.length > 0 && normTitle.includes(normDataset);
    if (
      !shouldHideRedundantDatasetToken(rawDatasetToken) &&
      !datasetAlreadyInTitle &&
      !(isBurstTask && rawDatasetToken.toUpperCase() === "SLC-BURST") &&
      !isOrbitTask
    ) {
      line2Parts.push({ text: rawDatasetToken });
    }
  }
  if (isGacosWebform) {
    if (isGacosSubmitted) {
      line2Parts.push({ text: t("downloads.row.gacosSubmittedEmail") });
    } else if (task.status === "failed") {
      line2Parts.push({ text: t("downloads.row.gacosRequestFailed") });
    } else {
      line2Parts.push({ text: t("downloads.row.gacosPendingSubmission") });
    }
  } else if (tileProgressVm) {
    const phaseKeyMap: Record<typeof tileProgressVm.effectivePhase, MessageKey> = {
      planning: "downloads.row.tilePhasePlanning",
      downloading: "downloads.row.tilePhaseDownloading",
      repairing_missing: "downloads.row.tilePhaseRepairingMissing",
      rectifying: "downloads.row.tilePhaseRectifying",
      stitching: "downloads.row.tilePhaseStitching",
      building_overviews: "downloads.row.tilePhaseBuildingOverviews",
      packaging: "downloads.row.tilePhasePackaging",
      finalizing: "downloads.row.tilePhaseFinalizing",
      completed: "downloads.row.tilePhaseCompleted",
      paused: "downloads.row.tilePhasePaused",
      cancelled: "downloads.row.tilePhaseCancelled",
      failed: "downloads.row.tilePhaseFailed",
    };
    const showPhaseLabel =
      tileProgressVm.effectivePhase === "planning" ||
      tileProgressVm.effectivePhase === "repairing_missing" ||
      tileProgressVm.effectivePhase === "rectifying" ||
      tileProgressVm.effectivePhase === "stitching" ||
      tileProgressVm.effectivePhase === "building_overviews" ||
      tileProgressVm.effectivePhase === "packaging" ||
      tileProgressVm.effectivePhase === "finalizing";
    if (showPhaseLabel) {
      const phaseLabel = t(phaseKeyMap[tileProgressVm.effectivePhase]);
      line2Parts.push({
        text:
          tileProgressVm.stageTotal !== null &&
          tileProgressVm.stageTotal > 0 &&
          tileProgressVm.stageDone !== null
            ? t("downloads.row.tileStageProgress", {
                phase: phaseLabel,
                done: tileProgressVm.stageDone.toLocaleString(),
                total: tileProgressVm.stageTotal.toLocaleString(),
              })
            : phaseLabel,
      });
    }
    const doneFormatted = tileProgressVm.doneTiles.toLocaleString();
    const totalFormatted = tileProgressVm.totalTiles.toLocaleString();
    if (tileProgressVm.percent !== null && tileProgressVm.effectivePhase !== "completed") {
      line2Parts.push({
        text: t("downloads.row.tileCountProgress", {
          done: doneFormatted,
          total: totalFormatted,
          percent: tileProgressVm.percent.toFixed(1),
        }),
      });
    } else {
      line2Parts.push({
        text: t("downloads.row.tileCountPlain", {
          done: doneFormatted,
          total: totalFormatted,
        }),
      });
    }
    if (tileProgressVm.cachedTiles > 0) {
      line2Parts.push({
        text: t("downloads.row.tileCachedBadge", {
          count: tileProgressVm.cachedTiles.toLocaleString(),
        }),
      });
    }
    if (tileProgressVm.repairedTiles > 0) {
      line2Parts.push({
        text: t("downloads.row.tileRepairedBadge", {
          count: tileProgressVm.repairedTiles.toLocaleString(),
        }),
      });
    }
    if (tileProgressVm.failedTiles > 0) {
      line2Parts.push({
        text: t("downloads.row.tileFailedBadge", {
          count: tileProgressVm.failedTiles.toLocaleString(),
        }),
      });
    }
    const isTileTaskCompleted =
      task.status === "completed" || tileProgressVm.effectivePhase === "completed";
    if (isTileTaskCompleted) {
      if (typeof task.done_bytes === "number" && task.done_bytes > 0) {
        line2Parts.push({ text: formatBytes(task.done_bytes) });
      }
      const completedNetBytes =
        typeof task.network_bytes_received === "number" && task.network_bytes_received > 0
          ? task.network_bytes_received
          : tileProgressVm.bytesDownloaded;
      if (completedNetBytes > 0) {
        line2Parts.push({
          text: t("downloads.row.networkReceived", { bytes: formatBytes(completedNetBytes) }),
        });
      }
    } else if (tileProgressVm.bytesDownloaded > 0) {
      line2Parts.push({ text: formatBytes(tileProgressVm.bytesDownloaded) });
    }
    const isActiveTileTransfer =
      task.status === "running" &&
      (tileProgressVm.effectivePhase === "downloading" ||
        tileProgressVm.effectivePhase === "repairing_missing");
    if (isActiveTileTransfer) {
      line2Parts.push({
        text: formatTileSpeed(tileProgressVm.speedBps),
        isSpeed: true,
      });
      const tileEta = formatTileEtaSeconds(tileProgressVm.etaSeconds, locale);
      if (tileEta) {
        line2Parts.push({ text: tileEta });
      }
    } else if (task.status === "paused") {
      line2Parts.push({ text: "0 B/s", isSpeed: true });
    }
  } else {
    if (typeof task.items_count === "number" && task.items_count > 0) {
      const counts = computeBurstDisplayCounts({
        itemsCount: task.items_count,
        completedItemsCount: task.completed_items_count,
        taskStatus: task.status,
        itemsUnit: task.items_unit,
        isOrbitTask,
        isBurstTask,
        rawSceneItems,
        groupedSceneItems: sceneItems,
        hiddenCount: currentScenePage?.hiddenCount ?? 0,
        burstLogicalCount: task.card_summary?.burst_logical_count ?? null,
        burstCompletedCount: task.card_summary?.burst_completed_count ?? null,
      });
      line2Parts.push({
        text:
          counts.unit === "files"
            ? t("downloads.row.fileCount", { done: counts.done, total: counts.total })
            : t("downloads.row.sceneCount", { done: counts.done, total: counts.total }),
      });
    }
    const hasNetworkBytes =
      typeof task.network_bytes_received === "number" || isDem;
    const effectiveSizeTask =
      isNisarSubsetTask && task.status === "completed" && task.done_bytes > 0
        ? { ...task, total_bytes: task.done_bytes }
        : isNisarSubsetTask && !(typeof task.total_bytes === "number" && task.total_bytes > 0)
          ? { ...task, source_total_bytes: null }
          : !isNisarSubsetTask && effectiveTotalBytes !== null && !(typeof task.total_bytes === "number" && task.total_bytes > 0)
            ? { ...task, total_bytes: effectiveTotalBytes }
            : task;
    const sizeText = isPrePlanSubset
      ? taskEstimatedBytes && taskEstimatedBytes > 0
        ? t("shared.taskCard.planningSubsetWithEstimate", {
            total: formatBytes(taskEstimatedBytes),
          })
        : hasNetworkBytes || task.done_bytes === 0
          ? t("shared.taskCard.planningSubset")
          : t("shared.taskCard.planningSubsetBytes", {
              done: formatBytes(task.done_bytes),
            })
      : taskCardSizeLine(effectiveSizeTask, formatBytes);
    const showFinalSize = (!isDem || task.status === "completed") && (!isOrbitTask || hasTotalBytes);
    if (showFinalSize && sizeText) line2Parts.push({ text: sizeText });
    if (hasNetworkBytes) {
      line2Parts.push({
        text: t("downloads.row.networkReceived", {
          bytes: typeof task.network_bytes_received === "number" ? formatBytes(task.network_bytes_received) : "--",
        }),
      });
    }
    if (task.status === "running" && !isTaskFinalizing) {
      line2Parts.push({
        text: t("downloads.row.speed", { speed: effectiveSpeedFormatted ?? "--" }),
        isSpeed: true,
      });
    }
    if (task.status === "running" && !isTaskFinalizing && !isPrePlanSubset && eta.kind !== "hidden") {
      line2Parts.push({ text: formatTaskEta(eta) });
    }
  }

  const createdAtLabel = !compact ? formatTaskTimestamp(task.created_at) : null;
  const completedAtLabel =
    !compact && isHistoryRow
      ? formatTaskTimestamp(task.updated_at)
      : null;

  const pauseLine = pauseReasonLine(task.pause_reason);

  const expandedPanelRef = useRef<HTMLDivElement | null>(null);
  const [expandedPanelEl, setExpandedPanelEl] = useState<HTMLDivElement | null>(null);
  const setExpandedPanelRef = useCallback((el: HTMLDivElement | null) => {
    expandedPanelRef.current = el;
    setExpandedPanelEl((prev) => (prev === el ? prev : el));
  }, []);
  const expandedSceneItemsCount = detailExpanded && sceneItems ? sceneItems.length : 0;
  const expandedSceneIdsCount =
    detailExpanded && (!sceneItems || sceneItems.length === 0) && task.scene_ids
      ? task.scene_ids.length
      : 0;
  const estimateExpandedSceneItemSize = useCallback(
    (index: number) => {
      const item = sceneItems?.[index];
      if (!item) return 32;
      return item.failure?.reason_zh ? 52 : 32;
    },
    [sceneItems],
  );
  const getExpandedSceneItemKey = useCallback(
    (index: number) => {
      const item = sceneItems?.[index];
      if (!item) return index;
      return item.is_burst_asset && item.burst_group_key
        ? `scene:burst:${item.burst_group_key}`
        : `scene:${item.item_id ?? item.scene_id}`;
    },
    [sceneItems],
  );
  const expandedSceneVirtualList = useVirtualList({
    count: expandedSceneItemsCount,
    getScrollElement: () => expandedPanelRef.current,
    scrollElement: expandedPanelEl,
    estimateSize: estimateExpandedSceneItemSize,
    getItemKey: getExpandedSceneItemKey,
    overscan: 6,
    gap: 2,
    fallbackViewportHeight: 256,
  });
  const estimateExpandedSceneIdSize = useCallback(() => 28, []);
  const getExpandedSceneIdKey = useCallback(
    (index: number) => {
      const id = task.scene_ids?.[index];
      return id ? `${id}-${index}` : index;
    },
    [task.scene_ids],
  );
  const expandedSceneIdsVirtualList = useVirtualList({
    count: expandedSceneIdsCount,
    getScrollElement: () => expandedPanelRef.current,
    scrollElement: expandedPanelEl,
    estimateSize: estimateExpandedSceneIdSize,
    getItemKey: getExpandedSceneIdKey,
    overscan: 6,
    gap: 2,
    fallbackViewportHeight: 256,
  });

  return (
    <div
      data-task-id={task.task_id}
      data-task-status={task.status}
      className={cn(
        "flex flex-col",
        task.status === "running"
          ? "eo-concentric-band"
          : "rounded-[10px] border border-sp-line bg-sp-card transition-colors hover:border-[#d4d4d8] dark:hover:border-[#3f3f46]"
      )}
    >
      <div
        className={cn(
          "flex min-h-12 items-center gap-2 px-3.5 py-2.5 transition-colors duration-fast ease-sp",
          task.status === "running" && "eo-concentric-inner"
        )}
      >
        {/* 左侧：完整下载中心显示展开按钮或 16px 占位；右上角轻量弹窗不展开分景细节 */}
        {!compact && (
          (hasMultiScene || !activeTaskSnapshot) ? (
            <button
              type="button"
              onClick={() => {
                if (hasMultiScene) {
                  if (expanded) {
                    setScenePageError(null);
                  } else {
                    const cached = getCachedTaskScenePage(task.task_id);
                    if (
                      cached &&
                      (!scenePage ||
                        scenePage.taskId !== task.task_id ||
                        cached.revision >= scenePage.revision)
                    ) {
                      setScenePage(cached);
                    }
                    const effectiveCached =
                      cached ?? (scenePage?.taskId === task.task_id ? scenePage : null);
                    if (
                      effectiveCached &&
                      effectiveCached.items.length > 0 &&
                      effectiveCached.revision === task.revision
                    ) {
                      setExpandRevalidateSeq((current) => current + 1);
                    }
                  }
                  setExpanded((prev) => !prev);
                } else {
                  setDetailsExpanded((prev) => !prev);
                }
              }}
              aria-label={expandLabel}
              aria-expanded={detailExpanded}
              aria-controls={panelId}
              className="flex h-6 w-4 shrink-0 items-center justify-center text-sp-text-muted hover:text-sp-text cursor-pointer transition-colors"
            >
              <ChevronRight
                className={cn(
                  "h-4 w-4 transition-transform duration-fast",
                  expanded && hasMultiScene && "rotate-90",
                  detailsExpanded && !hasMultiScene && "rotate-90"
                )}
              />
            </button>
          ) : (
            <div className="w-4 shrink-0" />
          )
        )}

        {/* 主栏 */}
        <div className="min-w-0 flex-1 flex flex-col justify-center gap-1">
          {/* 行 1：数据名（长名截断不挤占右侧时间戳）+ 数据类型微标签（透明极简剪刀）+ 优先级 + 创建/结束时间 */}
          <div className="flex items-center justify-between gap-2 min-w-0">
            <div className="flex items-center gap-2 min-w-0 flex-1">
              <span
                className="min-w-0 shrink truncate text-sm font-semibold text-sp-text cursor-default"
                title={singleSceneName ? `${deduplicatedDisplayTitle} · ${singleSceneName}` : deduplicatedDisplayTitle}
              >
                {deduplicatedDisplayTitle}
              </span>
              {nisarMeta ? (
                <>
                  {nisarMeta.attributeLabel && (
                    <span
                      data-testid="nisar-attribute-badge"
                      className="inline-flex items-center shrink-0 rounded-sp-sm bg-sp-surface-muted px-2 py-1 text-xs font-semibold text-sp-text-secondary leading-tight"
                      title={nisarMeta.attributeLabel}
                    >
                      {nisarMeta.attributeLabel}
                    </span>
                  )}
                  {nisarMeta.isSubset && (
                    <span
                      data-testid="subset-scissors-badge"
                      role="img"
                      aria-label={t("downloads.row.rangeSubsetBadge")}
                      title={t("downloads.row.rangeSubsetBadge")}
                      className="inline-flex items-center justify-center shrink-0 border-0 bg-transparent p-0 text-sp-text-secondary"
                    >
                      <Scissors aria-hidden="true" className="-rotate-45 h-3.5 w-3.5 shrink-0" />
                    </span>
                  )}
                </>
              ) : showProductBadge ? (
                <span
                  className="inline-flex items-center gap-1 shrink-0 rounded-sp-sm bg-sp-surface-muted px-2 py-1 text-xs text-sp-text-muted leading-tight"
                  title={badgeMeta.isSubset ? t("downloads.row.subsetAoiDelivery", { label: dataType }) : dataType}
                >
                  <span>{dataType}</span>
                  {badgeMeta.isSubset && (
                    <span
                      data-testid="subset-scissors-badge"
                      role="img"
                      aria-label={t("downloads.row.rangeSubsetBadge")}
                      title={t("downloads.row.rangeSubsetBadge")}
                      className="inline-flex items-center justify-center shrink-0 border-0 bg-transparent p-0 text-sp-text-secondary"
                    >
                      <Scissors aria-hidden="true" className="-rotate-45 h-3.5 w-3.5 shrink-0" />
                    </span>
                  )}
                </span>
              ) : null}
              {showStitchBadge && stitchMeta && (
                <span
                  data-testid="stitch-badge"
                  data-stitch-mode={stitchMeta.mode}
                  role="img"
                  aria-label={stitchTooltip}
                  title={stitchTooltip}
                  className="inline-flex items-center justify-center shrink-0 border-0 bg-transparent p-0 text-sp-text-secondary"
                >
                  <Combine aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
                </span>
              )}
              {showDataChannel && (
                <span
                  data-testid="task-data-channel-badge"
                  title={t("downloads.row.dataChannelTitle")}
                  className={cn(
                    "inline-flex shrink-0 rounded-sp-sm px-1.5 py-0.5 text-xs font-semibold leading-tight",
                    dataChannelKnown
                      ? "bg-sp-success-bg text-sp-success-text"
                      : "bg-sp-surface-muted text-sp-text-muted",
                  )}
                >
                  {dataChannelLabel}
                </span>
              )}
              {isTaskInQueue(task.status) && !isHistoryRow && priority === "high" && (
                <span
                  data-testid="task-priority-badge"
                  className="shrink-0 rounded-sp-sm bg-sp-warning-bg px-1.5 py-0.5 text-xs font-semibold text-sp-warning-text leading-tight"
                >
                  {t("downloads.row.pinnedBadge")}
                </span>
              )}
            </div>
            {!compact && (createdAtLabel || completedAtLabel) && (
              <div
                data-testid="task-header-timestamps"
                className="shrink-0 whitespace-nowrap flex items-center gap-2 text-xs font-mono tabular-nums text-sp-text-muted"
              >
                {createdAtLabel && <span>{t("downloads.row.createdAt", { time: createdAtLabel })}</span>}
                {completedAtLabel && <span>{t("downloads.row.finishedAt", { time: completedAtLabel })}</span>}
              </div>
            )}
          </div>

          {/* 行 1.5：NISAR 子集任务的脱敏计划摘要（频段/极化），可审计 */}
          {visibleSubsetPlanSummary && (
            <div
              data-testid="nisar-subset-plan-summary"
              className="text-xs text-sp-text-muted truncate"
              title={visibleSubsetPlanSummary}
            >
              {visibleSubsetPlanSummary}
            </div>
          )}

          {/* 进度条：跨越主栏宽度 */}
          <div className="w-full h-1 rounded-full bg-sp-line overflow-hidden">
            {task.status === "completed" || isGacosSubmitted ? (
              <div className="h-full w-full bg-sp-success-text rounded-full" />
            ) : tileProgressVm ? (
              tileProgressVm.isIndeterminate ? (
                <div className="h-full w-1/3 bg-sp-accent rounded-full progress-indeterminate-bar" />
              ) : (
                <div
                  className={cn(
                    "h-full rounded-full transition-[width] duration-base ease-sp",
                    progressFillClass
                  )}
                  style={{ width: `${tileProgressVm.percent ?? 0}%` }}
                />
              )
            ) : hasTotalBytes && percent !== null ? (
              <div
                className={cn(
                  "h-full rounded-full transition-[width] duration-base ease-sp",
                  progressFillClass
                )}
                style={{ width: `${percent}%` }}
              />
            ) : task.status === "running" ? (
              <div className="h-full w-1/3 bg-sp-accent rounded-full progress-indeterminate-bar" />
            ) : null}
          </div>

          {/* 单景下载直接回显影像名称（异步加载前预留 18px 占位行） */}
          {singleSceneName ? (
            <div
              data-testid="single-scene-name"
              className="h-[18px] leading-[18px] min-w-0 overflow-hidden font-mono text-xs text-sp-text-secondary"
              title={singleSceneName}
            >
              <MiddleTruncateText text={t(isOrbitTask ? "downloads.row.singleOrbitLabel" : "downloads.row.singleSceneLabel", { name: singleSceneName })} className="w-full max-w-full overflow-hidden" title={singleSceneName} />
            </div>
          ) : needSingleSceneAutoLoad && !isSingleSceneSettled ? (
            <div
              data-testid="single-scene-name-placeholder"
              aria-hidden="true"
              className="h-[18px] flex items-center"
            >
              {showSingleSceneSkeleton ? (
                <div className="h-3 w-48 sp-skeleton rounded-sp-sm" />
              ) : null}
            </div>
          ) : null}

          {/* 完整下载中心专属元信息：保存目录置顶于摘要行之前（GACOS 邮件交付不显示本地目录） */}
          {!compact && !isGacosWebform && outputDir && (
            <div
              data-testid="task-page-metadata"
              className="text-xs font-mono text-sp-text-muted truncate"
              title={outputDir}
            >
              {t("downloads.row.directoryLabel", { path: outputDir })}
            </div>
          )}

          {/* 行 2：规范化 provider · 完成/总 景 · 已传/总量 字节 · 实时速度 */}
          {tileProgressVm ? (() => {
            const tileCounterPart = line2Parts.find((part) =>
              /\d[\d,]*\s*\/\s*\d[\d,]*/.test(part.text),
            );
            const nonCounterParts = tileCounterPart
              ? line2Parts.filter((part) => part !== tileCounterPart)
              : line2Parts;
            const leadingProvider =
              providerLabel && nonCounterParts[0]?.text === providerLabel
                ? nonCounterParts[0]
                : null;
            const trailingParts = leadingProvider
              ? nonCounterParts.slice(1)
              : nonCounterParts;
            return (
              <div
                data-testid="task-summary-line"
                className="flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-xs text-sp-text-muted tabular-nums min-w-0"
              >
                {leadingProvider && (
                  <span className="truncate max-w-full">{leadingProvider.text}</span>
                )}
                {leadingProvider && tileCounterPart && (
                  <span aria-hidden="true" className="text-sp-text-muted">{" · "}</span>
                )}
                {tileCounterPart && (
                  <span
                    data-testid="task-summary-tile-progress"
                    className="shrink-0 whitespace-nowrap font-mono font-medium text-sp-text-secondary tabular-nums"
                  >
                    {tileCounterPart.text}
                  </span>
                )}
                {trailingParts.map((part, idx) => (
                  <React.Fragment key={idx}>
                    {(leadingProvider || tileCounterPart || idx > 0) && (
                      <span aria-hidden="true" className="text-sp-text-muted">{" · "}</span>
                    )}
                    {part.isSpeed ? (
                      <span className="shrink-0 whitespace-nowrap inline-block min-w-[9ch] tabular-nums">
                        {part.text}
                      </span>
                    ) : (
                      <span className="shrink-0 whitespace-nowrap">{part.text}</span>
                    )}
                  </React.Fragment>
                ))}
              </div>
            );
          })() : (
            <div
              data-testid="task-summary-line"
              className="text-xs text-sp-text-muted truncate tabular-nums"
            >
              {line2Parts.map((part, idx) => (
                <React.Fragment key={idx}>
                  {idx > 0 && " · "}
                  {part.isSpeed ? (
                    <span className="inline-block min-w-[9ch] tabular-nums">{part.text}</span>
                  ) : (
                    part.text
                  )}
                </React.Fragment>
              ))}
            </div>
          )}

          {/* 限流冷却提示行（如 ISRO Bhoonidhi HTTP 429 自动退避） */}
          {rateLimitCooldownLine && (
            <div
              data-testid="rate-limit-cooldown-hint"
              className="flex items-center gap-1 text-xs text-sp-warning-text tabular-nums"
            >
              <Info className="h-3 w-3 shrink-0" />
              <span>{rateLimitCooldownLine}</span>
            </div>
          )}

          {/* 磁盘空间不足已暂停提示行 */}
          {pauseLine && (
            <div className="flex items-center gap-1 text-xs text-sp-warning-text">
              <HardDrive className="h-3 w-3 shrink-0" />
              <span>{pauseLine}</span>
            </div>
          )}

          {/* 操作报错提示行 */}
          {actionError && (
            <div role="alert" className="text-xs text-sp-danger-text">
              {actionError}
            </div>
          )}

          {/* 失败时的错误信息提示（兼容 task.error 与 Store 摘要级 task.failure） */}
          {task.status === "failed" && (() => {
            const directError = task.error
              ? typeof task.error === "string"
                ? task.error.trim()
                : task.error.message_zh?.trim() || ""
              : "";
            const firstFailureCode = task.failure?.codes?.[0] ?? null;
            const summaryError =
              task.failure?.message_zh?.trim()
              || (firstFailureCode ? explainErrorCode(firstFailureCode) || firstFailureCode : "")
              || (typeof task.failed_items_count === "number" && task.failed_items_count > 0
                ? t("downloads.row.failedItemsSummary", { count: task.failed_items_count })
                : "");
            const visibleError = stripInternalDiagnosticSuffix(directError || summaryError) || (directError || summaryError);
            const errorCode =
              (typeof task.error === "object" && task.error ? task.error.code : undefined) ??
              task.failure?.codes?.[0];
            const accountAction = resolveAccountActionFromError(
              {
                code: errorCode,
                needs_account: typeof task.error === "object" && task.error ? task.error.needs_account : undefined,
                message_zh: visibleError,
              },
              task.dataset || task.provider || task.source_provider_id,
            );
            const missingRuntimeComponents = onInstallRuntimeComponents
              ? detectMissingComponentsFromError(
                  {
                    code: errorCode,
                    message_zh: visibleError,
                    error: task.error,
                  },
                  { sourceDatumOrDataset: task.dataset || task.name },
                )
              : [];
            return visibleError ? (
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-sp-danger-text">
                <span className="min-w-0 truncate" title={visibleError}>
                  {visibleError}
                </span>
                {canSwitchToSystemProxyAndRetry && onRetry && (
                  <button
                    type="button"
                    data-testid="task-switch-proxy-retry-btn"
                    disabled={switchingTaskProxy}
                    onClick={(e) => {
                      e.stopPropagation();
                      void switchToSystemProxyAndRetry(() => runAction(onRetry));
                    }}
                    className="shrink-0 font-semibold text-sp-accent underline hover:opacity-80 disabled:opacity-50 cursor-pointer"
                  >
                    {t("settings.network.switchChannelToSystemProxyAndRetry")}
                  </button>
                )}
                {missingRuntimeComponents.length > 0 && onInstallRuntimeComponents && (
                  <button
                    type="button"
                    data-testid="task-install-runtime-btn"
                    onClick={(e) => {
                      e.stopPropagation();
                      onInstallRuntimeComponents(missingRuntimeComponents, "failed_task");
                    }}
                    className="shrink-0 font-semibold text-sp-accent underline hover:opacity-80 cursor-pointer"
                  >
                    {t("shell.runtimeComponentPrompt.installBtn")}
                  </button>
                )}
                {accountAction.actionAccountId && onConfigureAccount && (
                  <button
                    type="button"
                    data-testid="task-configure-account-btn"
                    onClick={(e) => {
                      e.stopPropagation();
                      onConfigureAccount(accountAction.actionAccountId ?? undefined);
                    }}
                    className="shrink-0 font-medium text-sp-accent underline hover:opacity-80 cursor-pointer"
                  >
                    {accountAction.actionLabel || t("accounts.loginCard.openSettings")}
                  </button>
                )}
              </div>
            ) : null;
          })()}
        </div>

        {/* 右侧：状态徽章与 28px 图标操作按钮 */}
        <div className="flex items-center gap-1 shrink-0 ml-2">
          {isGacosSubmitted ? (
            <span
              data-testid="gacos-submitted-badge"
              className="inline-flex h-7 items-center gap-1 rounded-sp-pill bg-sp-success-bg px-2 text-xs font-medium text-sp-success-text"
            >
              {t("shell.titlebar.taskStatus.gacosSubmitted")}
            </span>
          ) : (
            <StatusBadge
              status={task.status}
              category={task.category}
              finalizing={isTaskFinalizing}
              converting={isDemTaskConvertingPhase(task, runningSceneItems)}
            />
          )}

          {partialPausedBadge && (
            <span
              data-testid="partial-paused-badge"
              data-unit={partialPausedBadge.unit}
              className="inline-flex h-6 items-center gap-1 rounded-full border border-sp-warning-text/25 bg-sp-warning-bg/70 px-2 text-xs font-semibold text-sp-warning-text whitespace-nowrap shrink-0 tabular-nums"
            >
              <Pause aria-hidden="true" className="h-3 w-3 shrink-0" />
              <span>
                {t(
                  partialPausedBadge.unit === "files"
                    ? "downloads.row.partialPausedFiles"
                    : "downloads.row.partialPausedScenes",
                  { count: partialPausedBadge.count },
                )}
              </span>
            </span>
          )}

          {!compact && isTaskInQueue(task.status) && !isHistoryRow && onTogglePriority && (
              <button
                type="button"
                onClick={() => void runAction(onTogglePriority)}
                aria-pressed={priority === "high"}
                aria-label={t(priority === "high" ? "downloads.row.unpinTaskAria" : "downloads.row.pinTaskAria")}
                title={t(priority === "high" ? "downloads.row.unpinTaskTooltip" : "downloads.row.pinTaskTooltip")}
                className={cn(
                  "sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent",
                  priority === "high"
                    ? "bg-sp-accent/10 text-sp-accent-strong hover:bg-sp-hover"
                    : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
                )}
              >
                <ArrowUpToLine className="h-3.5 w-3.5" />
              </button>
            )}

          {actions.includes("cancel") && onCancel && (
            <button
              type="button"
              onClick={() => void runAction(onCancel)}
              className="sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              aria-label={t("downloads.task.cancelTask")}
              title={t("downloads.task.cancelTask")}
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}

          {actions.includes("pause") && onPause && (
            <button
              type="button"
              onClick={() => void runAction(onPause)}
              className="sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              aria-label={t("downloads.task.pauseTask")}
              title={t("downloads.task.pauseTask")}
            >
              <Pause className="h-3.5 w-3.5" />
            </button>
          )}

          {actions.includes("resume") && onResume && (
            <button
              type="button"
              onClick={() => void runAction(onResume)}
              className="sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-accent-strong hover:bg-sp-hover transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              aria-label={t("downloads.task.resumeTask")}
              title={t("downloads.task.resumeTask")}
            >
              <Play className="h-3.5 w-3.5" />
            </button>
          )}

          {(task.status === "paused" || task.status === "failed") &&
            tileProgressVm &&
            tileProgressVm.failedTiles > 0 && (
              <button
                type="button"
                data-testid="task-repair-missing-tiles-btn"
                disabled={repairBusy}
                onClick={(e) => {
                  e.stopPropagation();
                  void handleRepairMissingClick();
                }}
                className="sp-row-action-btn inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-accent/40 px-2 text-xs font-semibold text-sp-accent hover:bg-sp-accent/10 disabled:opacity-50 disabled:cursor-not-allowed transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent whitespace-nowrap shrink-0"
                aria-label={t("downloads.row.repairMissingTilesAria")}
                title={t("downloads.row.repairMissingTilesAria")}
              >
                <Wrench className="h-3.5 w-3.5 shrink-0" />
                <span>{t("downloads.row.repairMissingTilesBtn")}</span>
              </button>
            )}

          {actions.includes("retry") && onRetry && (
            <button
              type="button"
              onClick={() => void runAction(onRetry)}
              className="sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-warning-text hover:bg-sp-hover transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              aria-label={t("downloads.task.retryTask")}
              title={t("downloads.task.retryTask")}
            >
              <RotateCcw className="h-3.5 w-3.5" />
            </button>
          )}

          {actions.includes("retry_fallback") && onRetryFallback && (
            <button
              type="button"
              onClick={() => void runAction(onRetryFallback)}
              className="sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-warning-text hover:bg-sp-hover transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              aria-label={t("downloads.task.retryFallback")}
              title={t("downloads.task.retryFallback")}
            >
              <RefreshCw className="h-3.5 w-3.5" />
            </button>
          )}

          {actions.includes("details") && onViewDetails && (
            <button
              type="button"
              onClick={onViewDetails}
              className="sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              aria-label={t("downloads.task.viewDetails")}
              title={t("downloads.task.viewDetails")}
            >
              <Info className="h-3.5 w-3.5" />
            </button>
          )}

          {actions.includes("open_folder") && outputDir !== null && onOpenFolder && (
            <button
              type="button"
              onClick={() => void openFolder(onOpenFolder)}
              className="sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              aria-label={t("downloads.task.openFolderAria")}
              title={
                isFixtureBackend()
                  ? t("downloads.task.fixtureFolderHint")
                  : outputDir
              }
            >
              <FolderOpen className="h-3.5 w-3.5" />
            </button>
          )}

          {!compact && isHistoryRow && onDeleteHistory && (
            <button
              type="button"
              data-testid={`delete-history-task-${task.task_id}`}
              onClick={() => void runAction(onDeleteHistory)}
              className="sp-row-action-btn flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-danger-bg hover:text-sp-danger-text transition-colors duration-fast ease-sp cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
              aria-label={t("downloads.row.deleteHistoryRecordAria")}
              title={t("downloads.row.deleteHistoryRecordTooltip")}
            >
              <Trash2 className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>

      {/* 展开的分景进度面板 */}
      {detailExpanded && (
        <div id={panelId} ref={setExpandedPanelRef} role="list" aria-label={t(orbitTasks.length > 0 ? "downloads.row.orbitList" : "downloads.row.sceneList")} className="mt-1 mb-2 ml-6 rounded-[10px] bg-sp-surface-muted/70 p-1.5 max-h-64 overflow-y-auto overflow-x-hidden space-y-0.5">
          <TaskConflictCleanup task={task} expanded={detailExpanded} />
          {isCurrentScenePageError && scenePageError && (
            <div
              role="alert"
              data-testid="scene-page-refresh-error"
              className="flex items-center justify-between gap-2 rounded-sp-sm bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
            >
              <span className="truncate">{scenePageError.message}</span>
              <button
                type="button"
                data-testid="scene-page-retry-btn"
                onClick={retryScenePage}
                className="shrink-0 inline-flex items-center gap-1 rounded-sp-sm px-1.5 py-0.5 font-semibold text-sp-accent-strong hover:bg-sp-surface cursor-pointer"
              >
                <RefreshCw aria-hidden className="h-3 w-3" />
                <span>{t("downloads.row.retryRefresh")}</span>
              </button>
            </div>
          )}
          <BurstLocal2SafeActionBar task={task} compact />
          {!isGacosWebform &&
            task.status === "completed" &&
            outputDir !== null &&
            !String(task.category).includes("orbit") && (() => {
              const center = taskBboxCenter(task.bbox);
              return (
                <CompletedTaskRasterProbe
                  sourcePath={outputDir}
                  defaultLon={center?.lon ?? null}
                  defaultLat={center?.lat ?? null}
                />
              );
            })()}
          {isIndependentOrbit ? (
            <>
              {independentOrbitRows()}
              {orbitPageMessages()}
            </>
          ) : isGacosWebform ? (
            <div
              data-testid="gacos-submitted-summary"
              className="rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-2 text-xs text-sp-text-secondary leading-relaxed"
            >
              {t("downloads.row.gacosSubmittedSummary")}
            </div>
          ) : sceneItems && sceneItems.length > 0 ? (
            <>
              <div
                style={{
                  height: expandedSceneVirtualList.totalSize,
                  position: "relative",
                  width: "100%",
                }}
              >
              {expandedSceneVirtualList.virtualItems.map((vItem) => {
                const sourceItem = sceneItems[vItem.index];
                if (!sourceItem) return null;
                const parentPausedTask = task.status === "paused";
                const parentPaused = parentPausedTask && ["queued", "running", "paused"].includes(sourceItem.status);
                const item = parentPaused ? { ...sourceItem, status: "paused" as const } : sourceItem;
                const rawItemTotal =
                  typeof item.total_bytes === "number" && item.total_bytes > 0
                    ? item.total_bytes
                    : null;
                const itemTotal =
                  isNisarSubsetTask && item.status === "completed" && item.done_bytes > 0
                    ? item.done_bytes
                    : rawItemTotal;
                const isPrePlanSubsetItem =
                  isNisarSubsetTask && itemTotal === null && item.status !== "completed";
                const fallbackItemEst =
                  !isPrePlanSubsetItem && itemTotal === null && item.status !== "completed"
                    ? (lookupSceneItemSubsetEstimate(task.task_id, item.scene_id) ??
                      (taskEstimatedBytes && sceneItems.length > 0
                        ? Math.round(taskEstimatedBytes / sceneItems.length)
                        : null))
                    : null;
                const itemDenominator = itemTotal ?? fallbackItemEst;
                const itemPercent = itemDenominator
                  ? Math.min(itemTotal ? 100 : 99, Math.round((item.done_bytes / itemDenominator) * 100))
                  : item.status === "completed"
                    ? 100
                    : 0;

                const isFinalizingItem =
                  item.status === "running" && itemTotal !== null && item.done_bytes >= itemTotal;

                const rowKey =
                  item.is_burst_asset && item.burst_group_key
                    ? `scene:burst:${item.burst_group_key}`
                    : `scene:${item.item_id ?? item.scene_id}`;
                return (
                  <div
                    key={rowKey}
                    ref={(el) => expandedSceneVirtualList.measureElement(vItem.index, el)}
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      width: "100%",
                      transform: `translateY(${vItem.start}px)`,
                    }}
                  >
                    <div
                      role="listitem"
                      className="sp-row-compact flex flex-col gap-0.5 rounded-sp-sm px-2 py-1 text-xs transition-colors duration-fast ease-sp hover:bg-sp-hover"
                    >
                      <div className="flex min-h-6 items-center gap-2.5 min-w-0">
                        <span
                          className={cn(
                            "h-1.5 w-1.5 rounded-full shrink-0",
                            sceneStatusDotClass(item.status)
                          )}
                        />
                        <MiddleTruncateText
                          text={item.scene_id}
                          className="font-mono text-xs flex-1 min-w-0 max-w-full overflow-hidden text-sp-text"
                        />
                        {(() => {
                          const extSummary = burstExtensionSummary(item.asset_basenames);
                          return extSummary ? (
                            <span
                              data-testid="burst-pair-badge"
                              className="shrink-0 rounded-sp-xs bg-sp-surface px-1.5 py-0.5 font-mono text-xs leading-none text-sp-text-muted border border-sp-line whitespace-nowrap"
                              title={item.asset_basenames?.join(", ")}
                            >
                              {extSummary}
                            </span>
                          ) : null;
                        })()}
                        <div className="w-24 h-1 rounded-full bg-sp-line overflow-hidden shrink-0">
                          {item.status === "running" && !itemDenominator ? (
                            <div
                              data-testid="scene-indeterminate-bar"
                              className="h-full w-1/3 bg-sp-accent rounded-full progress-indeterminate-bar"
                            />
                          ) : (
                            <div
                              className={cn(
                                "h-full rounded-full transition-[width] duration-base",
                                sceneProgressBarFill(item.status)
                              )}
                              style={{ width: `${itemPercent}%` }}
                            />
                          )}
                        </div>
                        <span className="font-mono tabular-nums text-xs text-sp-text-muted shrink-0 text-right w-36 min-w-36 whitespace-nowrap">
                          {itemTotal ? (
                            <>
                              {formatBytes(item.done_bytes)} / {formatBytes(itemTotal)}
                            </>
                          ) : item.status === "completed" ? (
                            formatBytes(item.done_bytes)
                          ) : isPrePlanSubsetItem ? (
                            item.done_bytes > 0
                              ? t("downloads.row.planningMetadataBytes", {
                                  bytes: formatBytes(item.done_bytes),
                                })
                              : t("downloads.row.waitingPlanning")
                          ) : fallbackItemEst ? (
                            <>
                              {item.done_bytes > 0 ? `${formatBytes(item.done_bytes)} / ` : ""}
                              {t("shared.taskCard.estimatedTotal", { total: formatBytes(fallbackItemEst) })}
                            </>
                          ) : (
                            <>
                              {formatBytes(item.done_bytes)} / --
                            </>
                          )}
                        </span>
                        <span className="text-xs text-sp-text-muted shrink-0 w-14 text-right">
                          {isPrePlanSubsetItem && item.status === "running"
                            ? t("downloads.row.planningStatus")
                            : t(sceneStatusWord(item.status, isFinalizingItem))}
                        </span>
                        {!compact &&
                          !isGacosWebform &&
                          !isIndependentOrbit &&
                          !isBurstTask &&
                          item.status === "completed" &&
                          typeof item.destination === "string" &&
                          item.destination.trim().length > 0 && (() => {
                            const destTrimmed = item.destination.trim();
                            const destBase = destTrimmed.split(/[\\/]/).pop() || "";
                            const canLoadToMap =
                              /\.(?:nc|shp|geojson|json|kml|kmz|tif|tiff|img|jp2|zip)$/i.test(destTrimmed) &&
                              !/\.SAFE\.zip$/i.test(destTrimmed) &&
                              !/^S1[ABCD]_IW_/i.test(destBase) &&
                              !/-BURST\b/i.test(destBase) &&
                              !/^S1[ABCD]?_\d+_IW\d_/i.test(destBase) &&
                              !/(?:^|[_-])SLC(?:[_-]|$)/i.test(destBase);
                            return canLoadToMap;
                          })() && (() => {
                            const loadKey = item.item_id || item.scene_id;
                            const isLoadingToMap = loadingMapItemKey === loadKey;
                            const destPath = item.destination!.trim();
                            return (
                              <button
                                type="button"
                                data-testid="scene-load-to-map-btn"
                                disabled={loadingMapItemKey !== null}
                                onClick={() => {
                                  setActionError(null);
                                  setLoadingMapItemKey(loadKey);
                                  void loadLocalGisPathToMapLayer(destPath, { workspaceId: mapWorkspaceId })
                                    .then((res) => {
                                      if (!res.ok) {
                                        setActionError(res.error);
                                        return;
                                      }
                                      const loadedName =
                                        res.layer?.title ||
                                        destPath.split(/[\\/]/).pop() ||
                                        destPath;
                                      const notice = t("downloads.row.loadedToMapNotice", { name: loadedName });
                                      emitTopToast({ text: notice, tone: "success" });
                                    })
                                    .catch((err) => {
                                      setActionError(err instanceof Error ? err.message : String(err));
                                    })
                                    .finally(() => {
                                      setLoadingMapItemKey((cur) => (cur === loadKey ? null : cur));
                                    });
                                }}
                                aria-label={t("downloads.row.loadToMapAria", { scene: item.scene_id })}
                                title={t("downloads.row.loadToMapTooltip")}
                                className="flex h-6 items-center gap-1 rounded-sp-sm px-1.5 text-xs text-sp-accent-strong hover:bg-sp-surface disabled:opacity-50 cursor-pointer shrink-0"
                              >
                                {isLoadingToMap ? (
                                  <Loader2 className="h-3 w-3 animate-spin" />
                                ) : (
                                  <Layers className="h-3 w-3" />
                                )}
                                <span className="hidden sm:inline">{t("downloads.row.loadToMap")}</span>
                              </button>
                            );
                          })()}
                        {!compact &&
                          !isGacosWebform &&
                          !independentOrbit &&
                          Boolean(item.item_id) &&
                          Boolean(onItemAction) && (() => {
                            // Member eligibility decides which control shows: a queued/running
                            // member keeps [pause], otherwise paused members keep [resume], so
                            // [pause] and [resume] never appear together. A paused parent task
                            // never offers [pause] and its non-terminal members resume through
                            // the selective per-item resume path.
                            const pauseIds = eligibleMemberIdsForAction(sourceItem, "pause", {
                              parentPaused: parentPausedTask,
                            });
                            const resumeIds = eligibleMemberIdsForAction(sourceItem, "resume", {
                              parentPaused: parentPausedTask,
                            });
                            const canPauseItem = task.status !== "paused" && pauseIds.length > 0;
                            const canResumeItem = resumeIds.length > 0 && pauseIds.length === 0;
                            const canRetryItem = eligibleMemberIdsForAction(item, "retry").length > 0;
                            const canCancelItem = eligibleMemberIdsForAction(item, "cancel").length > 0;
                            if (!canPauseItem && !canResumeItem && !canRetryItem && !canCancelItem) {
                              return null;
                            }
                            return (
                              <div className="flex items-center gap-0.5 shrink-0">
                                {canPauseItem && (
                                  <button
                                    type="button"
                                    data-testid={`scene-pause-btn-${item.item_id}`}
                                    data-action-scope="scene"
                                    disabled={itemBusyKey !== null}
                                    onClick={() => void runSceneItemAction(sourceItem, "pause", { parentPaused: parentPausedTask })}
                                    aria-label={t("downloads.row.pauseSceneAria", { scene: item.scene_id })}
                                    title={t("downloads.row.pauseSceneTooltip")}
                                    className="inline-flex h-6 items-center gap-1 rounded-full border border-sp-line bg-sp-canvas px-2 text-xs font-medium text-sp-text-muted hover:bg-sp-surface hover:text-sp-text hover:border-sp-text-muted/40 disabled:opacity-50 cursor-pointer whitespace-nowrap shrink-0 transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
                                  >
                                    <Pause aria-hidden="true" className="h-3 w-3 shrink-0" />
                                    <span className="hidden sm:inline">{t("downloads.row.pauseSceneLabel")}</span>
                                  </button>
                                )}
                                {canResumeItem && (
                                  <button
                                    type="button"
                                    data-testid={`scene-resume-btn-${item.item_id}`}
                                    data-action-scope="scene"
                                    disabled={itemBusyKey !== null}
                                    onClick={() => void runSceneItemAction(sourceItem, "resume", { parentPaused: parentPausedTask })}
                                    aria-label={t("downloads.row.resumeSceneAria", { scene: item.scene_id })}
                                    title={t("downloads.row.resumeSceneTooltip")}
                                    className="inline-flex h-6 items-center gap-1 rounded-full border border-sp-accent/35 bg-sp-canvas px-2 text-xs font-medium text-sp-accent-strong hover:bg-sp-surface hover:border-sp-accent/60 disabled:opacity-50 cursor-pointer whitespace-nowrap shrink-0 transition-colors duration-fast ease-sp outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
                                  >
                                    <Play aria-hidden="true" className="h-3 w-3 shrink-0" />
                                    <span className="hidden sm:inline">{t("downloads.row.resumeSceneLabel")}</span>
                                  </button>
                                )}
                                {canRetryItem && (
                                  <button
                                    type="button"
                                    disabled={itemBusyKey !== null}
                                    onClick={() => void runSceneItemAction(item, "retry")}
                                    aria-label={t("downloads.row.retrySceneAria", { scene: item.scene_id })}
                                    title={t("downloads.row.retrySceneTooltip")}
                                    className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-warning-text hover:bg-sp-surface disabled:opacity-50 cursor-pointer"
                                  >
                                    <RotateCcw className="h-3 w-3" />
                                  </button>
                                )}
                                {canCancelItem && (
                                  <button
                                    type="button"
                                    disabled={itemBusyKey !== null}
                                    onClick={() => void runSceneItemAction(sourceItem, "cancel")}
                                    aria-label={t("downloads.row.cancelSceneAria", { scene: item.scene_id })}
                                    title={t("downloads.row.cancelSceneTooltip")}
                                    className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-danger-bg hover:text-sp-danger-text disabled:opacity-50 cursor-pointer"
                                  >
                                    <X className="h-3 w-3" />
                                  </button>
                                )}
                              </div>
                            );
                          })()}
                      </div>
                      {item.failure?.reason_zh && (() => {
                        const cleanReason =
                          stripInternalDiagnosticSuffix(item.failure.reason_zh) ||
                          item.failure.reason_zh;
                        const isFinalizingItem =
                  item.status === "running" && itemTotal !== null && item.done_bytes >= itemTotal;

                return (
                          <div
                            className="pl-4 text-xs text-sp-danger-text truncate"
                            title={cleanReason}
                          >
                            {cleanReason}
                          </div>
                        );
                      })()}
                      {isDem && (() => {
                        const deliverables = extractDemDeliverables(item);
                        if (deliverables.length === 0) return null;
                        const isFinalizingItem =
                  item.status === "running" && itemTotal !== null && item.done_bytes >= itemTotal;

                return (
                          <div
                            data-testid="dem-deliverables-list"
                            className="mt-1 pl-4 flex flex-col gap-1"
                          >
                            {deliverables.map((deliverable) => {
                              const roleKey = demDeliverableRoleI18nKey(deliverable.role);
                              const roleLabel = roleKey ? t(roleKey as MessageKey) : deliverable.role;
                              const baseName = extractPathBasename(deliverable.path) ?? deliverable.path;
                              const isFinalizingItem =
                  item.status === "running" && itemTotal !== null && item.done_bytes >= itemTotal;

                return (
                                <div
                                  key={`${deliverable.role}:${deliverable.path}`}
                                  data-testid={`dem-deliverable-row-${deliverable.role}`}
                                  className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 text-xs"
                                >
                                  <div className="flex items-center gap-2 min-w-0 flex-1">
                                    <span className="shrink-0 rounded-sp-xs bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium text-sp-text-secondary">
                                      {roleLabel}
                                    </span>
                                    <span
                                      className="font-mono text-sp-text truncate"
                                      title={deliverable.path}
                                    >
                                      {middleTruncateFilename(baseName)}
                                    </span>
                                  </div>
                                  <div className="flex items-center gap-2 shrink-0">
                                    <span className="font-mono tabular-nums text-sp-text-muted">
                                      {formatBytes(deliverable.size_bytes)}
                                    </span>
                                    {onOpenFolder && (
                                      <button
                                        type="button"
                                        onClick={() => {
                                          void (async () => {
                                            if (isTauriDesktopHost()) {
                                              const res = await revealLocalFile(deliverable.path).catch(() => ({ ok: false }));
                                              if (res.ok) return;
                                            }
                                            await openFolder(onOpenFolder);
                                          })();
                                        }}
                                        aria-label={t("downloads.detail.locateFile")}
                                        title={deliverable.path}
                                        className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                                      >
                                        <FolderOpen className="h-3 w-3" />
                                      </button>
                                    )}
                                  </div>
                                </div>
                              );
                            })}
                          </div>
                        );
                      })()}
                    </div>
                    {orbitRowsForScene(item.scene_id)}
                  </div>
                );
              })}
              </div>
              {orbitPageMessages()}
              {currentScenePage && currentScenePage.hiddenCount > 0 && (
                <div className="pt-1 px-2 text-xs text-sp-text-muted">
                  {t("downloads.row.hiddenScenes", { amount: currentScenePage.hiddenCount })}
                </div>
              )}
            </>
          ) : isCurrentScenePageError ? (
            orbitPageMessages()
          ) : task.scene_ids && task.scene_ids.length > 0 ? (
            <>
              <div className="text-xs text-sp-text-muted font-semibold pb-1 px-2">
                {t("downloads.row.sceneSummary", {
                  completed: task.completed_items_count ?? 0,
                  failed: task.failed_items_count ?? 0,
                  total: task.items_count || task.scene_ids.length,
                })}
              </div>
              <div
                style={{
                  height: expandedSceneIdsVirtualList.totalSize,
                  position: "relative",
                  width: "100%",
                }}
              >
                {expandedSceneIdsVirtualList.virtualItems.map((vItem) => {
                  const id = task.scene_ids![vItem.index];
                  if (!id) return null;
                  const readableId = formatReadableSceneId(id) || id;
                  return (
                    <div
                      key={vItem.key}
                      style={{
                        position: "absolute",
                        top: 0,
                        left: 0,
                        width: "100%",
                        transform: `translateY(${vItem.start}px)`,
                      }}
                      className="flex h-7 items-center gap-2.5 rounded-sp-sm px-2 text-xs hover:bg-sp-hover transition-colors duration-fast ease-sp"
                    >
                      <span className="h-1.5 w-1.5 rounded-full bg-sp-text-disabled shrink-0" />
                      <MiddleTruncateText
                        text={readableId}
                        className="font-mono text-xs flex-1 min-w-0 max-w-full overflow-hidden text-sp-text"
                      />
                    </div>
                  );
                })}
              </div>
              {orbitPageMessages()}
            </>
          ) : detailExpanded &&
            !isIndependentOrbit &&
            !isGacosWebform &&
            !isCurrentScenePageError &&
            (task.category === "scene_download" || task.category === "dem_convert") &&
            (task.items_count ?? 0) > 0 &&
            needExpandedLoad &&
            settledExpandedPageKey !== `${task.task_id}:${task.revision}` ? (
            <div
              role="status"
              data-testid="scene-page-initial-loading"
              className="flex items-center gap-2 py-2 px-2 text-xs text-sp-text-muted"
            >
              <Loader2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 animate-spin" />
              <span>{t("downloads.detail.loadingDetails")}</span>
            </div>
          ) : detailExpanded ? (
            <div className="py-2 px-2 text-xs text-sp-text-muted">{t("downloads.row.emptyScenes")}</div>
          ) : orbitTasks.length > 0 ? (
            orbitPageMessages()
          ) : (
            <div className="py-2 px-2 text-xs text-sp-text-muted">{t("downloads.row.emptyScenes")}</div>
          )}
        </div>
      )}
    </div>
  );
});
