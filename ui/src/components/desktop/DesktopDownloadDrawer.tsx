import { formatTaskEta } from "../../lib/loadingStateMachine.ts";
import { isDemTaskConvertingPhase } from "../../shell/api/accountLogic.ts";
import type { MapWorkspaceId } from "../../lib/mapLayers/unifiedTypes.ts";
import React, { useState, useEffect, useCallback, useMemo, useRef } from "react";
import {
  X,
  Download,
  Play,
  Pause,
  RotateCcw,
  RefreshCw,
  FolderOpen,
  CheckCircle2,
  AlertCircle,
  Clock,
  ArrowDownCircle,
  Loader2,
  Trash2,
  Info,
  ChevronRight,
  ArrowLeft,
  XCircle,
  HardDrive,
  Copy,
  Check,
  Maximize2,
  Search,
  Scissors,
  Combine,
  Wrench,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import type {
  AccountId,
  ApplicationTask,
  TaskLifecycleStatus,
  TaskSceneItem,
  UnifiedTaskItemAction,
} from "@/shell/api/types";
import {
  getAvailableTaskActions,
  isGacosSubmissionConfirmed,
  isGacosWebformTask,
  isTaskFallbackEligible,
  isTaskHistoryRow,
  isTaskInQueue,
  sortTasksByPinAndCreatedAt,
  formatTaskTimestamp,
  taskOutputDir,
  RETRY_FALLBACK_DIALOG_TEXT,
  CLEAR_HISTORY_DIALOG_TEXT,
} from "@/shell/api/taskLogic";
import {
  getDesktopShellBridge,
  type DesktopGacosSubmissionResult,
} from "@/lib/desktopShellBridge";
import {
  exportApplicationDownloadTaskManifestCsv,
  getGacosRequestStatus,
  isTauriDesktopHost,
  loadPaginatedTaskEvents,
  loadApplicationTaskPage,
  openApplicationTaskOutput,
  repairMissingXyzTiles,
  revealLocalFile,
  updateApplicationDownloadTask,
  type TaskEventProjection,
} from "@/lib/bridge";
import { subscribeDesktopHostEvent } from "@/lib/desktopHostEvents";
import { MAX_UI_TASK_PAGE_SIZE } from "@/lib/coreRestoreProjection";
import { isReviewedPublicPreviewUrl } from "@/lib/catalogPreview";
import { hasPendingNisarRecovery } from "@/lib/sourceOperationCoordination";
import { FrozenProductPreview } from "@/components/FrozenProductPreview";
import {
  buildTaskManifestCsvContent,
  buildTaskManifestCsvFileName,
  classifyDetailTaskKind,
  computeTaskDetailDeliveredBytes,
  demDeliverableRoleI18nKey,
  extractDemDeliverables,
  extractPathBasename,
  resolveDetailItemDisplayLabel,
  extractSnapshotItemQuicklookUrl,
  formatAcquisitionTimestamp,
  formatTaskBbox,
  formatTaskDuration,
  hasPreviewableQuicklook,
  hasSupportedCatalogSourceBatch,
  isDemRawDownloadOnly,
  middleTruncateFilename,
  resolveDeliveredFilePath,
  resolveTaskDetailProviderLabel,
} from "./taskDetailLogic.ts";
import { formatBytes, truncateMiddle } from "@/shell/api/rowProjection";
import { formatReadableSceneId, taskPageToSceneItems } from "@/shell/api/sceneProgress";
import { failureReasonLine, taskCardSizeLine, pauseReasonLine } from "@/shell/api/taskCardLogic";
import { explainActionError } from "@/shell/api/errorExplanations";
import { resolveAccountActionFromError } from "@/shell/api/opticalCreateError";
import {
  detectMissingComponentsFromError,
  type RequiredRuntimeComponentId,
  type RuntimeComponentPromptReason,
} from "@/lib/runtimeComponentRequirement";
import { openTaskOutputErrorText, resolveTaskActionErrorText } from "@/shell/api/taskActionFlow";
import { resolveDownloadDrawerEscapeAction } from "@/shell/api/drawerEscapeLogic";
import { isSettingsModalOpen } from "@/shell/api/settingsModalLayer";
import {
  getTaskFallbackRequestGate,
  markTaskFallbackRequestUncertain,
  reconcileTaskFallbackRequestSnapshot,
  settleTaskFallbackRequest,
  startTaskFallbackRequest,
  subscribeTaskFallbackRequestGate,
  clearTaskFallbackRequest,
  type TaskFallbackRequestGate,
} from "@/shell/api/taskFallbackRequestGate";
import {
  getTasks,
  taskAction,
  retryTaskFallback,
  clearTaskHistory,
  openOutputDirectory,
  isFixtureBackend,
  createTaskActionRunner,
} from "@/shell/api";
import { EmptyState } from "@/components/ui/EmptyState";
import { EmptyStateIcon } from "@/components/ui/EmptyStateVisuals";
import { useTaskEta } from "@/hooks/useLoadingPrimitives";
import {
  effectiveGroupStatus,
  groupOrbitCompanionTasks,
  isOrbitTaskRecord,
  type OrbitTaskGroup,
} from "@/shell/api/orbitChildRows";
import { TaskArtifactsVerificationPanel } from "./TaskArtifactsVerificationPanel.tsx";
import { BurstLocal2SafeActionBar } from "./BurstLocal2SafeActionBar.tsx";
import { orbitItemAction } from "@/shell/api/orbitItemAction";
import type { OrbitRowAction } from "@/shell/api/orbitChildRows";
import { DownloadFilterBar, taskDataTypeKey } from "./DownloadFilterBar.tsx";
import {
  computePartialPausedBadge,
  isSentinel1BurstTask,
  nisarTaskHierarchyMeta,
  normalizeTaskDisplayName,
  normalizeTaskProviderLabel,
  taskDataTypeLabel,
  taskMatchesStatusFilter,
  taskScienceParamSummary,
  extractAllowlistedMultiframeCode,
  taskMultiframeSynthesisSummary,
  extractS1SafeDeliverables,
  taskStitchMeta,
  type DownloadStatusFilter,
  type TaskEventLike,
} from "./downloadFilterLogic.ts";
import { classifyTaskDomain, extractItemMetadataBadges } from "./taskTaxonomy.ts";
import { DownloadTaskRow } from "./DownloadTaskRow.tsx";
import { TaskSourceBatchPanel } from "@/components/TaskSourceBatchPanel";
import type { DownloadLayout } from "@/lib/generated/v3-contracts";
import { useVirtualList } from "@/lib/useVirtualList";
import { useSharedSecondNow } from "@/lib/sharedSecondTicker";
import {
  formatTileEtaSeconds,
  formatTileSpeed,
  resolveTileProgressViewModel,
  seedXyzTileProgress,
  useXyzTileProgress,
} from "@/lib/xyzTileProgressStore";
import {
  PREPARATION_MANUAL_DISMISS_AFTER_MS,
  reconcilePendingPreparations,
  shouldReconcilePendingPreparation,
  upsertFailedPendingPreparation,
  type DesktopPendingDownloadPreparation,
  type DownloadTaskItem,
  type TaskOutputRef,
} from "@/lib/pendingDownloadPreparations";

export {
  PREPARATION_MANUAL_DISMISS_AFTER_MS,
  reconcilePendingPreparations,
  shouldReconcilePendingPreparation,
  upsertFailedPendingPreparation,
  type DesktopPendingDownloadPreparation,
  type DownloadTaskItem,
  type TaskOutputRef,
};

export interface DesktopDownloadDrawerProps {
  open: boolean;
  onClose?: () => void;
  // 外部可透传或由内部从 C1 API 自动加载
  tasks?: ApplicationTask[];
  onOpenFolder?: (task: TaskOutputRef) => void | Promise<void>;
  onTaskAction?: (
    taskId: string,
    revision: number,
    action: "pause" | "resume" | "retry" | "cancel"
  ) => Promise<void>;
  // 用于 harness 演示模式注入场景参数
  harnessData?: ApplicationTask[];
  variant?: "drawer" | "page";
  /** 打开时直接进入该任务详情；nonce 变化即为一次新请求 */
  focusTaskRequest?: { taskId: string; nonce: number } | null;
  /** 消费掉 focusTaskRequest 后通知宿主清理，避免下次常规打开抽屉被旧通知劫持 */
  onConsumeFocusTask?: (nonce: number) => void;
  onHistoricalMutationApplied?: () => void | Promise<void>;
  newTaskPolicy?: { concurrency: number; layout: DownloadLayout } | null;
  defaultOutputRoot?: string | null;
  pendingPreparations?: readonly DesktopPendingDownloadPreparation[];
  onDismissPreparation?: (id: string) => void;
  onConfigureAccount?: (accountId?: AccountId) => void;
  onInstallRuntimeComponents?: (
    missing: RequiredRuntimeComponentId[],
    reason: RuntimeComponentPromptReason
  ) => void;
  /** 抽屉右上角「进入完整下载中心」入口；未提供时不渲染。 */
  onOpenFullPage?: () => void;
  /** 空态主操作：跳转到地图工作台；未提供时不渲染跳转按钮。 */
  onNavigateToWorkbench?: () => void;
  /** 当前地图工作区（manual 或当前 Agent 分屏），「加载至地图」写入该工作区。 */
  mapWorkspaceId?: MapWorkspaceId;
}

function getOptionalApplicationBridge() {
  try {
    return getDesktopShellBridge()?.application ?? null;
  } catch {
    return null;
  }
}

function getOptionalUnifiedBridge() {
  return getOptionalApplicationBridge()?.unified ?? null;
}

/**
 * 判断错误对象是否为确定性的 TypedError（携带显式非传输超时错误码），
 * 这类错误保证未在服务端发起或污染异步执行，可直接呈现明确原因而无需包裹「结果未能确认」兜底提示。
 */
function isDeterministicTypedError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const code = (err as { code?: unknown }).code;
  if (typeof code !== "string" || code.trim().length === 0) return false;
  if (code.includes("TIMEOUT") || code.includes("UNKNOWN")) return false;
  return true;
}

const EMPTY_COMPANIONS: ApplicationTask[] = [];

export function DesktopDownloadDrawer({
  open,
  onClose = () => {},
  tasks: propTasks,
  onOpenFolder = openOutputDirectory,
  onTaskAction,
  harnessData,
  variant = "drawer",
  focusTaskRequest = null,
  onConsumeFocusTask,
  onHistoricalMutationApplied,
  newTaskPolicy = null,
  defaultOutputRoot = null,
  pendingPreparations = [],
  onDismissPreparation,
  onConfigureAccount,
  onInstallRuntimeComponents,
  onOpenFullPage,
  onNavigateToWorkbench,
  mapWorkspaceId = "manual",
}: DesktopDownloadDrawerProps) {
  const { t } = useI18n();
  const isPage = variant === "page";
  const [internalTasks, setInternalTasks] = useState<ApplicationTask[]>([]);
  const [selectedTaskDetail, setSelectedTaskDetail] = useState<ApplicationTask | null>(null);
  const retryingPreparationIdsRef = useRef(new Set<string>());
  const [retryingPreparationIds, setRetryingPreparationIds] = useState<Set<string>>(new Set());
  const hasPreparingCards = pendingPreparations.some((item) => item.status === "preparing");
  const prepNowMs = useSharedSecondNow((isPage || open) && hasPreparingCards);

  // 对话框状态
  const [fallbackConfirmTask, setFallbackConfirmTask] = useState<ApplicationTask | null>(null);
  const [fallbackGate, setFallbackGate] = useState<TaskFallbackRequestGate | null>(null);
  const [fallbackDeterministicError, setFallbackDeterministicError] = useState<string | null>(null);
  const [fallbackEligibility, setFallbackEligibility] = useState<Record<string, boolean>>({});
  const [showClearHistoryConfirm, setShowClearHistoryConfirm] = useState(false);
  const fallbackPresentationEpochRef = useRef(0);
  const fallbackDialogTaskRef = useRef<ApplicationTask | null>(null);
  const suppressGateClearCloseRef = useRef(false);

  const retryPreparation = async (preparation: DesktopPendingDownloadPreparation) => {
    if (!preparation.onRetry || retryingPreparationIdsRef.current.has(preparation.id)) return;
    retryingPreparationIdsRef.current.add(preparation.id);
    setRetryingPreparationIds(new Set(retryingPreparationIdsRef.current));
    try {
      await preparation.onRetry();
    } finally {
      retryingPreparationIdsRef.current.delete(preparation.id);
      setRetryingPreparationIds(new Set(retryingPreparationIdsRef.current));
    }
  };

  const fallbackLoading = fallbackGate?.pending ?? false;
  const fallbackError = fallbackGate?.error ?? null;
  const fallbackUncertain = fallbackGate?.uncertain ?? false;

  const resetFallbackState = useCallback(() => {
    fallbackPresentationEpochRef.current += 1;
    // 只关闭展示。已发出的服务端请求不能由前端撤销，gate 必须跨关闭/重开保留。
    fallbackDialogTaskRef.current = null;
    setFallbackConfirmTask(null);
    setFallbackGate(null);
    setFallbackDeterministicError(null);
  }, []);

  const openFallback = useCallback((task: ApplicationTask) => {
    fallbackPresentationEpochRef.current += 1;
    fallbackDialogTaskRef.current = task;
    setFallbackConfirmTask(task);
    setFallbackGate(getTaskFallbackRequestGate(task.task_id, task.revision));
    setFallbackDeterministicError(null);
  }, []);

  // 加载数据
  const reloadTasks = useCallback(async () => {
    if (harnessData) {
      setInternalTasks(harnessData);
      return;
    }
    if (propTasks) {
      setInternalTasks(propTasks);
      return;
    }
    try {
      const data = await getTasks();
      setInternalTasks(data);
    } catch {
      // 保持空态
    }
  }, [harnessData, propTasks]);

  useEffect(() => {
    if (open) {
      void reloadTasks();
    } else {
      setSelectedTaskDetail(null);
      resetFallbackState();
      setShowClearHistoryConfirm(false);
    }
  }, [open, reloadTasks, resetFallbackState]);

  const panelElementRef = useRef<HTMLDivElement | null>(null);
  const previousActiveElementRef = useRef<HTMLElement | null>(null);
  // Capture trigger focus synchronously before commit/autoFocus when mounted already open (e.g. first lazy open).
  const initialFocusCapturedRef = useRef(false);
  if (!initialFocusCapturedRef.current) {
    initialFocusCapturedRef.current = true;
    if (open && !isPage && typeof document !== "undefined" && document.activeElement instanceof HTMLElement) {
      previousActiveElementRef.current = document.activeElement;
    }
  }
  const prevOpenRef = useRef(open);

  const returnFocus = useCallback(() => {
    if (previousActiveElementRef.current && typeof previousActiveElementRef.current.focus === "function") {
      previousActiveElementRef.current.focus();
      previousActiveElementRef.current = null;
    }
  }, []);

  // 焦点管理：仅在 open 从 false 跳变为 true 时捕获当前 activeElement；在 open 变为 false 时归还焦点
  useEffect(() => {
    if (isPage) return;
    if (open && !prevOpenRef.current) {
      if (typeof document !== "undefined" && document.activeElement instanceof HTMLElement) {
        const active = document.activeElement;
        if (!panelElementRef.current?.contains(active)) {
          previousActiveElementRef.current = active;
        }
      }
    } else if (!open && prevOpenRef.current) {
      returnFocus();
    }
    prevOpenRef.current = open;
  }, [open, isPage, returnFocus]);

  // 组件卸载时若持有未归还焦点，执行归还
  useEffect(() => {
    return () => {
      if (!isPage) {
        returnFocus();
      }
    };
  }, [isPage, returnFocus]);

  // 键盘 Escape 支持关闭模态子对话框与抽屉本身（严格优先级：兜底确认 -> 清除历史确认 -> 任务详情 -> 抽屉本身）
  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        // 偏好设置压在抽屉之上、或上层已消费该 Esc 时，抽屉不响应
        if (e.defaultPrevented || e.isComposing || isSettingsModalOpen()) return;
        const action = resolveDownloadDrawerEscapeAction({
          hasFallbackConfirm: Boolean(fallbackConfirmTask),
          hasClearHistoryConfirm: Boolean(showClearHistoryConfirm),
          hasSelectedTaskDetail: Boolean(selectedTaskDetail),
        });
        switch (action) {
          case "close_fallback":
            resetFallbackState();
            break;
          case "close_clear_history":
            setShowClearHistoryConfirm(false);
            break;
          case "close_task_detail":
            setSelectedTaskDetail(null);
            break;
          case "close_drawer":
            if (!isPage) {
              onClose();
            }
            break;
        }
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [
    open,
    fallbackConfirmTask,
    showClearHistoryConfirm,
    selectedTaskDetail,
    resetFallbackState,
    onClose,
  ]);

  const allTasks = harnessData || propTasks || internalTasks;

  const appliedFocusNonceRef = useRef<number | null>(null);
  useEffect(() => {
    if (!open || !focusTaskRequest || appliedFocusNonceRef.current === focusTaskRequest.nonce) return;
    const target = allTasks.find((task) => task.task_id === focusTaskRequest.taskId);
    if (!target) return;
    appliedFocusNonceRef.current = focusTaskRequest.nonce;
    setSelectedTaskDetail(target);
    onConsumeFocusTask?.(focusTaskRequest.nonce);
  }, [open, focusTaskRequest, allTasks, onConsumeFocusTask]);
  const latestTasks = useRef(allTasks);
  latestTasks.current = allTasks;
  fallbackDialogTaskRef.current = fallbackConfirmTask;

  const fallbackTaskIsCurrent = (task = fallbackConfirmTask) => {
    if (!task) return false;
    const current = (latestTasks.current || allTasks).find((entry) => entry.task_id === task.task_id);
    return task.status === "failed" && current?.task_id === task.task_id && current.status === task.status && Number.isInteger(current.revision) && current.revision >= 0 && current.revision === task.revision;
  };

  const fallbackDiffOutcome = useMemo(() => {
    if (!fallbackConfirmTask || !fallbackGate || !fallbackGate.outcome?.needs_user_confirmation) {
      return null;
    }
    if (fallbackGate.taskId !== fallbackConfirmTask.task_id) {
      return null;
    }
    if (fallbackGate.taskRevision !== fallbackConfirmTask.revision) {
      return null;
    }

    // 第二步（pending 或 uncertain）：仅在当前快照仍是同任务同修订的失败任务时保留已确认差异。
    // 快照已变化时 gate 仍保留以防重复发送，但旧差异不得继续展示或确认。
    if (fallbackGate.step === "second") {
      const currentTask = (latestTasks.current || allTasks).find((t) => t.task_id === fallbackConfirmTask.task_id);
      if (!currentTask || currentTask.status !== "failed" || currentTask.revision !== fallbackConfirmTask.revision) {
        return null;
      }
      const outcomeTask = fallbackGate.outcome.task;
      if (
        !outcomeTask ||
        outcomeTask.task_id !== fallbackConfirmTask.task_id ||
        outcomeTask.revision !== fallbackConfirmTask.revision
      ) {
        return null;
      }
      return fallbackGate.outcome;
    }

    // 第一步：必须为已结清状态且快照未发生跨修订/状态变更（防 stale diff 呈现与确认）
    if (fallbackGate.step === "first") {
      if (fallbackGate.pending || fallbackGate.uncertain) {
        return null;
      }
      const currentTask = (latestTasks.current || allTasks).find((t) => t.task_id === fallbackConfirmTask.task_id);
      if (!currentTask || currentTask.status !== "failed" || currentTask.revision !== fallbackConfirmTask.revision) {
        return null;
      }
      const outcomeTask = fallbackGate.outcome.task;
      if (
        !outcomeTask ||
        outcomeTask.task_id !== fallbackConfirmTask.task_id ||
        outcomeTask.revision !== fallbackConfirmTask.revision
      ) {
        return null;
      }
      return fallbackGate.outcome;
    }

    return null;
  }, [fallbackConfirmTask, fallbackGate, allTasks]);

  const isStaleConfirmTask = Boolean(
    fallbackConfirmTask && !fallbackTaskIsCurrent(fallbackConfirmTask)
  );

  const displayFallbackError = fallbackError || fallbackDeterministicError || (
    isStaleConfirmTask && !fallbackLoading && !fallbackUncertain
      ? t("downloads.drawer.staleTask")
      : null
  );

  useEffect(() => {
    const taskId = fallbackConfirmTask?.task_id;
    if (!taskId) return;
    return subscribeTaskFallbackRequestGate((changedTaskId, gate) => {
      if (changedTaskId !== taskId || fallbackDialogTaskRef.current?.task_id !== changedTaskId) return;
      setFallbackGate(gate);
      if (!gate && !suppressGateClearCloseRef.current) {
        fallbackDialogTaskRef.current = null;
        setFallbackConfirmTask(null);
      }
    });
  }, [fallbackConfirmTask?.task_id]);

  const handleDeterministicFallbackError = useCallback(
    (
      requestGate: NonNullable<ReturnType<typeof startTaskFallbackRequest>>,
      detail: string,
    ) => {
      suppressGateClearCloseRef.current = true;
      try {
        clearTaskFallbackRequest(requestGate);
      } finally {
        suppressGateClearCloseRef.current = false;
      }
      setFallbackGate(null);
      setFallbackDeterministicError(detail);
    },
    [],
  );

  useEffect(() => {
    const task = fallbackDialogTaskRef.current;
    if (!task) return;
    const current = latestTasks.current.find((entry) => entry.task_id === task.task_id) ?? null;
    const gate = reconcileTaskFallbackRequestSnapshot(
      task.task_id,
      current ? { revision: current.revision, status: current.status } : null,
    );
    setFallbackGate(gate);
  }, [allTasks]);

  const fallbackHashLaunchRef = useRef<string | null>(null);
  useEffect(() => {
    if (typeof window === "undefined") return;
    if (!open) {
      fallbackHashLaunchRef.current = null;
      return;
    }
    const hash = window.location.hash;
    if (hash.includes("dialog=retry-fallback") || hash.includes("retry-fallback")) {
      if (fallbackHashLaunchRef.current === hash) return;
      const failed = allTasks.find((t) => t.status === "failed") || allTasks[0];
      if (failed) {
        fallbackHashLaunchRef.current = hash;
        openFallback(failed);
      }
    } else if (hash.includes("dialog=clear-history") || hash.includes("clear-history")) {
      setShowClearHistoryConfirm(true);
    } else if (hash.includes("scroll=history") || hash.includes("scroll=cancelled")) {
      const el = document.getElementById("download-drawer-history-section");
      if (el) el.scrollIntoView({ behavior: "instant" as any, block: "start" });
    }
  }, [open, allTasks, openFallback]);

  // Every task (including companion precise orbit tasks) renders independently across queue vs history.
  const groupedAllTasks = useMemo(() => groupOrbitCompanionTasks(allTasks), [allTasks]);

  const { queue, history } = useMemo(() => {
    const queueGroups: OrbitTaskGroup[] = [];
    const historyGroups: OrbitTaskGroup[] = [];
    for (const group of groupedAllTasks) {
      const groupStatus = effectiveGroupStatus(group);
      if (isTaskHistoryRow({ ...group.task, status: groupStatus })) {
        historyGroups.push(group);
      } else {
        queueGroups.push(group);
      }
    }
    return { queue: queueGroups, history: historyGroups };
  }, [groupedAllTasks]);

  const [typeFilter, setTypeFilter] = useState<string>("all");
  const [statusFilter, setStatusFilter] = useState<DownloadStatusFilter>("all");

  const availableTypeKeys = useMemo(
    () => new Set(groupedAllTasks.map((entry) => taskDataTypeKey(entry.task))),
    [groupedAllTasks]
  );
  const effectiveTypeFilter =
    typeFilter !== "all" && availableTypeKeys.size >= 2 && availableTypeKeys.has(typeFilter)
      ? typeFilter
      : "all";

  useEffect(() => {
    if (typeFilter !== effectiveTypeFilter) {
      setTypeFilter(effectiveTypeFilter);
    }
  }, [typeFilter, effectiveTypeFilter]);

  useEffect(() => {
    if (groupedAllTasks.length === 0 && statusFilter !== "all") {
      setStatusFilter("all");
    }
  }, [groupedAllTasks.length, statusFilter]);
  const [prioritizedTaskIds, setPrioritizedTaskIds] = useState<string[]>(() => {
    if (typeof window === "undefined") return [];
    try {
      const raw = window.localStorage.getItem("eostage.downloadPriorityTaskIds.v1");
      const parsed = raw ? JSON.parse(raw) : [];
      return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === "string") : [];
    } catch {
      return [];
    }
  });

  const activeQueueTaskIds = useMemo(
    () =>
      new Set(
        allTasks
          .filter((t) => isTaskInQueue(t.status) && !isTaskHistoryRow(t))
          .map((t) => t.task_id)
      ),
    [allTasks]
  );

  // Completed/terminal/history tasks never keep queue pin priority.
  useEffect(() => {
    if (allTasks.length === 0) return;
    setPrioritizedTaskIds((prev) => {
      const pruned = prev.filter((id) => activeQueueTaskIds.has(id));
      if (pruned.length === prev.length) return prev;
      if (typeof window !== "undefined") {
        try {
          window.localStorage.setItem("eostage.downloadPriorityTaskIds.v1", JSON.stringify(pruned));
        } catch {
          // ignore storage quota errors
        }
      }
      return pruned;
    });
  }, [allTasks.length, activeQueueTaskIds]);

  const toggleTaskPriority = useCallback(
    async (taskId: string) => {
      const target = allTasks.find((t) => t.task_id === taskId);
      if (target && (!isTaskInQueue(target.status) || isTaskHistoryRow(target))) {
        setPrioritizedTaskIds((prev) => prev.filter((id) => id !== taskId));
        return;
      }
      const wasHigh = prioritizedTaskIds.includes(taskId);
      const next = wasHigh
        ? prioritizedTaskIds.filter((id) => id !== taskId)
        : [taskId, ...prioritizedTaskIds.filter((id) => id !== taskId)];
      setPrioritizedTaskIds(next);
      if (typeof window !== "undefined") {
        try {
          window.localStorage.setItem("eostage.downloadPriorityTaskIds.v1", JSON.stringify(next));
        } catch {
          // ignore storage quota errors
        }
      }
      const unified = getOptionalUnifiedBridge();
      if (unified?.taskSetPinned) {
        try {
          const persisted = await unified.taskSetPinned(taskId, !wasHigh);
          if (Array.isArray(persisted)) {
            setPrioritizedTaskIds(persisted);
            if (typeof window !== "undefined") {
              try {
                window.localStorage.setItem("eostage.downloadPriorityTaskIds.v1", JSON.stringify(persisted));
              } catch {
                // ignore storage quota errors
              }
            }
          }
        } catch {
          // 保持乐观本地置顶状态
        }
      }
      if (!wasHigh) {
        const target = allTasks.find((t) => t.task_id === taskId);
        if (target && target.status === "paused") {
          await handleResume(taskId);
        }
      }
    },
    [prioritizedTaskIds, allTasks]
  );

  // 打开抽屉/页面时从 Store 同步置顶列表，并对失败任务查询重检兜底资格
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    const unified = getOptionalUnifiedBridge();
    if (unified?.listPinnedTasks) {
      void unified
        .listPinnedTasks()
        .then((pins) => {
          if (cancelled || !Array.isArray(pins)) return;
          const sanitizedPins =
            allTasks.length > 0 ? pins.filter((id) => activeQueueTaskIds.has(id)) : pins;
          setPrioritizedTaskIds(sanitizedPins);
          if (typeof window !== "undefined") {
            try {
              window.localStorage.setItem("eostage.downloadPriorityTaskIds.v1", JSON.stringify(sanitizedPins));
            } catch {
              // ignore storage quota errors
            }
          }
        })
        .catch(() => {});
    }
    return () => {
      cancelled = true;
    };
  }, [open]);

  const failedTaskIdsKey = useMemo(
    () =>
      allTasks
        .filter((t) => t.status === "failed")
        .map((t) => t.task_id)
        .join("|"),
    [allTasks]
  );

  useEffect(() => {
    if (!open || !failedTaskIdsKey) {
      return;
    }
    let cancelled = false;
    const unified = getOptionalUnifiedBridge();
    if (!unified?.taskRetryFallbackEligibility) return;
    const ids = failedTaskIdsKey.split("|").filter(Boolean);
    void unified
      .taskRetryFallbackEligibility(ids)
      .then((map) => {
        if (cancelled || !map || typeof map !== "object") return;
        setFallbackEligibility((prev) => ({ ...prev, ...map }));
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [open, failedTaskIdsKey]);

  const filterAndSortTaskGroups = useCallback(
    (source: OrbitTaskGroup[], applyPinSort: boolean) => {
      const grouped = source.filter(
        (group) =>
          (effectiveTypeFilter === "all" || taskDataTypeKey(group.task) === effectiveTypeFilter) &&
          taskMatchesStatusFilter(effectiveGroupStatus(group), statusFilter)
      );
      const byTaskId = new Map(grouped.map((group) => [group.task.task_id, group]));
      const orderedTasks = sortTasksByPinAndCreatedAt(
        grouped.map((group) => group.task),
        applyPinSort ? prioritizedTaskIds : []
      );
      return orderedTasks
        .map((task) => byTaskId.get(task.task_id))
        .filter((group): group is NonNullable<typeof group> => Boolean(group));
    },
    [effectiveTypeFilter, statusFilter, prioritizedTaskIds]
  );

  const queueRows = useMemo(
    () => filterAndSortTaskGroups(queue, true),
    [filterAndSortTaskGroups, queue]
  );

  const historyRows = useMemo(
    () => filterAndSortTaskGroups(history, false),
    [filterAndSortTaskGroups, history]
  );
  const [orbitAnnouncement, setOrbitAnnouncement] = useState("");

  const actionRunner = useMemo(
    () =>
      createTaskActionRunner({
        taskAction: async (taskId, revision, action) => {
          if (
            onTaskAction &&
            (action === "pause" || action === "resume" || action === "retry" || action === "cancel")
          ) {
            await onTaskAction(taskId, revision, action);
            return;
          }
          await taskAction(taskId, revision, action);
        },
        fetchTasks: getTasks,
      }),
    [onTaskAction]
  );

  // Keep stable refs for row action callbacks so 1s prepNowMs ticks never invalidate DownloadTaskRow React.memo.
  const reloadTasksRef = useRef(reloadTasks);
  reloadTasksRef.current = reloadTasks;
  const onHistoricalMutationAppliedRef = useRef(onHistoricalMutationApplied);
  onHistoricalMutationAppliedRef.current = onHistoricalMutationApplied;
  const selectedTaskDetailRef = useRef(selectedTaskDetail);
  selectedTaskDetailRef.current = selectedTaskDetail;
  const tRef = useRef(t);
  tRef.current = t;

  // 任务动作触发：统一经 taskActionRunner 执行（使用最新修订号，遇冲突自动刷新重试一次）
  const handlePause = useCallback(async (taskId: string) => {
    const task = latestTasks.current.find((t) => t.task_id === taskId);
    await actionRunner.run(taskId, "pause", task?.revision);
    await reloadTasksRef.current();
    await onHistoricalMutationAppliedRef.current?.();
  }, [actionRunner]);

  const handleResume = useCallback(async (taskId: string) => {
    const task = latestTasks.current.find((t) => t.task_id === taskId);
    await actionRunner.run(taskId, "resume", task?.revision);
    await reloadTasksRef.current();
    await onHistoricalMutationAppliedRef.current?.();
  }, [actionRunner]);

  const handleRetry = useCallback(async (taskId: string) => {
    const task = latestTasks.current.find((t) => t.task_id === taskId);
    await actionRunner.run(taskId, "retry", task?.revision);
    await reloadTasksRef.current();
    await onHistoricalMutationAppliedRef.current?.();
  }, [actionRunner]);

  const handleCancel = useCallback(async (taskId: string) => {
    const task = latestTasks.current.find((t) => t.task_id === taskId);
    await actionRunner.run(taskId, "cancel", task?.revision);
    await reloadTasksRef.current();
    await onHistoricalMutationAppliedRef.current?.();
  }, [actionRunner]);

  const handleOrbitAction = useCallback(async (task: ApplicationTask, item: Parameters<typeof orbitItemAction>[1], action: OrbitRowAction) => {
    await orbitItemAction(task, item, action);
    await reloadTasksRef.current();
    await onHistoricalMutationAppliedRef.current?.();
  }, []);

  const handleItemAction = useCallback(async (
    task: ApplicationTask,
    item: TaskSceneItem,
    action: UnifiedTaskItemAction
  ) => {
    if (!item.item_id) throw new Error(tRef.current("downloads.drawer.missingItemIdError"));
    const unified = getOptionalUnifiedBridge();
    if (unified?.taskItemAction) {
      await unified.taskItemAction(task.task_id, task.revision, item.item_id, action);
    } else {
      const kind =
        action === "pause"
          ? "pause_items"
          : action === "resume"
            ? "resume_items"
            : action === "cancel"
              ? "cancel_items"
              : "retry_items";
      const result = await updateApplicationDownloadTask({
        task_id: task.task_id,
        expected_revision: task.revision,
        command: { kind, item_ids: [item.item_id] },
        event_id: `scene-item-${action}-${globalThis.crypto.randomUUID()}`,
        occurred_at: new Date().toISOString(),
      });
      if (!result.ok) {
        throw Object.assign(new Error(result.error), {
          code: result.code,
          message_zh: result.error,
        });
      }
    }
    await reloadTasksRef.current();
    await onHistoricalMutationAppliedRef.current?.();
  }, []);

  const handleDeleteHistoryTask = useCallback(async (taskId: string) => {
    const appBridge = getOptionalApplicationBridge();
    if (appBridge?.unified?.taskDeleteHistory) {
      await appBridge.unified.taskDeleteHistory(taskId);
    } else if (appBridge?.deleteDownloadHistory) {
      await appBridge.deleteDownloadHistory({
        task_id: taskId,
        deleted_at: new Date().toISOString(),
      });
    } else {
      throw new Error(tRef.current("downloads.drawer.deleteHistoryItemUnsupportedError"));
    }
    if (selectedTaskDetailRef.current?.task_id === taskId) {
      setSelectedTaskDetail(null);
    }
    setInternalTasks((prev) => prev.filter((t) => t.task_id !== taskId));
    await reloadTasksRef.current();
    await onHistoricalMutationAppliedRef.current?.();
  }, []);

  const repairingTaskIdsRef = useRef<Set<string>>(new Set());
  const handleRepairMissingTiles = useCallback(async (taskId: string) => {
    if (repairingTaskIdsRef.current.has(taskId)) return;
    repairingTaskIdsRef.current.add(taskId);
    try {
      const resp = await repairMissingXyzTiles(taskId);
      if (resp?.progress) {
        seedXyzTileProgress(resp.progress);
      }
      await reloadTasksRef.current();
    } finally {
      repairingTaskIdsRef.current.delete(taskId);
    }
  }, []);

  const rowDispatchRef = useRef({
    toggleTaskPriority,
    handlePause,
    handleResume,
    handleRetry,
    handleRepairMissingTiles,
    openFallback,
    handleCancel,
    handleDeleteHistoryTask,
  });
  rowDispatchRef.current = {
    toggleTaskPriority,
    handlePause,
    handleResume,
    handleRetry,
    handleRepairMissingTiles,
    openFallback,
    handleCancel,
    handleDeleteHistoryTask,
  };

  type CachedRowHandlers = {
    onTogglePriority: () => Promise<void>;
    onPause: () => Promise<void>;
    onResume: () => Promise<void>;
    onRetry: () => Promise<void>;
    onRepairMissingTiles: () => Promise<void>;
    onRetryFallback: () => void;
    onViewDetails: () => void;
    onCancel: () => Promise<void>;
    onDeleteHistory: () => Promise<void>;
  };
  const rowHandlersCacheRef = useRef<Map<string, CachedRowHandlers>>(new Map());
  const getRowHandlers = useCallback((taskId: string): CachedRowHandlers => {
    let cached = rowHandlersCacheRef.current.get(taskId);
    if (!cached) {
      cached = {
        onTogglePriority: () => rowDispatchRef.current.toggleTaskPriority(taskId),
        onPause: () => rowDispatchRef.current.handlePause(taskId),
        onResume: () => rowDispatchRef.current.handleResume(taskId),
        onRetry: () => rowDispatchRef.current.handleRetry(taskId),
        onRepairMissingTiles: () => rowDispatchRef.current.handleRepairMissingTiles(taskId),
        onRetryFallback: () => {
          const target = latestTasks.current.find((t) => t.task_id === taskId);
          if (target) rowDispatchRef.current.openFallback(target);
        },
        onViewDetails: () => {
          const target = latestTasks.current.find((t) => t.task_id === taskId);
          if (target) setSelectedTaskDetail(target);
        },
        onCancel: () => rowDispatchRef.current.handleCancel(taskId),
        onDeleteHistory: () => rowDispatchRef.current.handleDeleteHistoryTask(taskId),
      };
      rowHandlersCacheRef.current.set(taskId, cached);
    }
    return cached;
  }, []);

  useEffect(() => {
    const cache = rowHandlersCacheRef.current;
    if (cache.size <= allTasks.length + 32) return;
    const activeIds = new Set(allTasks.map((t) => t.task_id));
    for (const id of cache.keys()) {
      if (!activeIds.has(id)) {
        cache.delete(id);
      }
    }
  }, [allTasks]);

  const handleFirstStepRetryFallback = async () => {
    if (!fallbackConfirmTask || fallbackLoading || fallbackUncertain) return;
    const requestTask = fallbackConfirmTask;
    if (!fallbackTaskIsCurrent(requestTask)) return;
    setFallbackDeterministicError(null);
    const startedEpoch = fallbackPresentationEpochRef.current;
    const requestGate = startTaskFallbackRequest({
      taskId: requestTask.task_id,
      taskRevision: requestTask.revision,
      step: "first",
    });
    if (!requestGate) return;
    setFallbackGate(requestGate);
    try {
      const outcome = await retryTaskFallback(requestTask.task_id, null);
      const snapshotEntry = latestTasks.current.find((t) => t.task_id === requestTask.task_id) ?? null;
      const snapshotMatchesAnchor = snapshotEntry !== null
        && snapshotEntry.revision === requestTask.revision
        && snapshotEntry.status === "failed";
      const dialogShowsThisTask = fallbackDialogTaskRef.current?.task_id === requestTask.task_id;
      const presentationReopened = dialogShowsThisTask && fallbackPresentationEpochRef.current !== startedEpoch;

      const validBatch = typeof outcome?.refreshed_batch_id === "string" && Boolean(outcome.refreshed_batch_id.trim());
      const validTask = outcome?.task?.task_id === requestTask.task_id && outcome.task.created === false &&
        Number.isInteger(outcome.task.revision) && outcome.task.revision >= requestTask.revision &&
        (outcome.needs_user_confirmation
          ? outcome.task.status === "failed" && outcome.task.revision === requestTask.revision
          : outcome.task.status !== "failed" && outcome.task.revision > requestTask.revision);
      const contractValid = Boolean(outcome && validBatch && validTask && typeof outcome.needs_user_confirmation === "boolean");

      const message = t("downloads.fallback.taskMismatch");

      if (!contractValid || !snapshotMatchesAnchor) {
        markTaskFallbackRequestUncertain(requestGate, message, { dropOutcome: false });
        return;
      }

      if (outcome.needs_user_confirmation === true) {
        settleTaskFallbackRequest(requestGate, outcome);
        return;
      }

      if (presentationReopened) {
        markTaskFallbackRequestUncertain(requestGate, message, { dropOutcome: true });
        return;
      }

      settleTaskFallbackRequest(requestGate, outcome);
      clearTaskFallbackRequest(requestGate);
      await reloadTasks();
    } catch (err: any) {
      const detail = err?.message_zh || err?.message || t("downloads.fallback.retryFailed");
      if (isDeterministicTypedError(err)) {
        handleDeterministicFallbackError(requestGate, detail);
        return;
      }
      const message = t("downloads.fallback.uncertainDetail", { detail });
      markTaskFallbackRequestUncertain(requestGate, message);
    }
  };

  const handleSecondStepConfirm = async () => {
    if (!fallbackConfirmTask || !fallbackDiffOutcome || fallbackLoading || fallbackUncertain) return;
    const requestTask = fallbackConfirmTask;
    const requestedBatchId = fallbackDiffOutcome.refreshed_batch_id;
    if (!fallbackTaskIsCurrent(requestTask)) return;
    setFallbackDeterministicError(null);
    const startedEpoch = fallbackPresentationEpochRef.current;
    const requestGate = startTaskFallbackRequest({
      taskId: requestTask.task_id,
      taskRevision: requestTask.revision,
      step: "second",
      outcome: fallbackDiffOutcome,
    });
    if (!requestGate) return;
    setFallbackGate(requestGate);
    try {
      const outcome = await retryTaskFallback(requestTask.task_id, requestedBatchId);
      const snapshotEntry = latestTasks.current.find((t) => t.task_id === requestTask.task_id) ?? null;
      const snapshotMatchesAnchor = snapshotEntry !== null
        && snapshotEntry.revision === requestTask.revision
        && snapshotEntry.status === "failed";
      const dialogShowsThisTask = fallbackDialogTaskRef.current?.task_id === requestTask.task_id;
      const presentationReopened = dialogShowsThisTask && fallbackPresentationEpochRef.current !== startedEpoch;

      const validTask = outcome?.task?.task_id === requestTask.task_id && outcome.task.created === false &&
        outcome.needs_user_confirmation === false && outcome.refreshed_batch_id === requestedBatchId &&
        Number.isInteger(outcome.task.revision) && outcome.task.revision > requestTask.revision &&
        outcome.task.status !== "failed";
      const contractValid = Boolean(validTask);

      const message = t("downloads.fallback.confirmationMismatch");

      if (!contractValid || !snapshotMatchesAnchor) {
        markTaskFallbackRequestUncertain(requestGate, message, { dropOutcome: false });
        return;
      }

      if (presentationReopened) {
        markTaskFallbackRequestUncertain(requestGate, message, { dropOutcome: true });
        return;
      }

      clearTaskFallbackRequest(requestGate);
      await reloadTasks();
    } catch (err: any) {
      const detail = err?.message_zh || err?.message || t("downloads.fallback.rebuildFailed");
      if (isDeterministicTypedError(err)) {
        handleDeterministicFallbackError(requestGate, detail);
        return;
      }
      const message = t("downloads.fallback.uncertainDetail", { detail });
      markTaskFallbackRequestUncertain(requestGate, message);
    }
  };

  const handleConfirmClearHistory = async () => {
    try {
      await clearTaskHistory();
      if (
        selectedTaskDetail &&
        history.some(
          (g) =>
            g.task.task_id === selectedTaskDetail.task_id ||
            g.companions.some((c) => c.task_id === selectedTaskDetail.task_id)
        )
      ) {
        setSelectedTaskDetail(null);
      }
      await reloadTasks();
      await onHistoricalMutationApplied?.();
    } finally {
      setShowClearHistoryConfirm(false);
    }
  };

  if (!open) return null;

  const isEmptyCenter =
    !selectedTaskDetail && groupedAllTasks.length === 0 && pendingPreparations.length === 0;
  const isFilteredEmptyAll =
    groupedAllTasks.length > 0 &&
    queueRows.length === 0 &&
    historyRows.length === 0 &&
    (effectiveTypeFilter !== "all" || statusFilter !== "all");

  const panelBody = (
    <div
      ref={panelElementRef}
      tabIndex={-1}
      className={cn(
        "flex h-full flex-col relative outline-none",
        isPage
          ? "w-full bg-sp-surface text-sp-text"
          : "w-[460px] max-w-[95vw] bg-sp-canvas shadow-modal border-l border-sp-line"
      )}
      onClick={isPage ? undefined : (e) => e.stopPropagation()}
    >
        <div aria-live="polite" className="sr-only">{orbitAnnouncement}</div>
        {/* 抽屉 / 页面头部（EOStage Compact Header + Segmented Filter） */}
        <div
          data-testid={isPage ? "download-center-tour-anchor" : undefined}
          className="flex shrink-0 flex-col gap-3 border-b border-sp-line bg-sp-canvas px-6 py-3"
        >
          <div className="flex items-center justify-between max-w-5xl w-full mx-auto">
            <div className="flex items-center gap-3 min-w-0">
              {selectedTaskDetail ? (
                <button
                  type="button"
                  onClick={() => setSelectedTaskDetail(null)}
                  className="flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp"
                  aria-label={t("downloads.drawer.backToTasks")}
                >
                  <ArrowLeft className="h-4 w-4" />
                </button>
              ) : (
                <Download className="h-4 w-4 text-sp-text-secondary shrink-0" aria-hidden="true" />
              )}
              <h2 className="text-[14px] font-semibold text-sp-text tracking-tight truncate">
                {t(selectedTaskDetail ? "downloads.drawer.detailTitle" : "downloads.drawer.title")}
              </h2>
              {!selectedTaskDetail && (
                <span className="rounded-full border border-sp-line bg-sp-card px-2 py-1 font-mono text-xs font-semibold text-sp-text-secondary shrink-0">
                  {t("downloads.drawer.taskCount", { total: groupedAllTasks.length })}
                </span>
              )}
            </div>

            {!isPage && (
              <div className="flex items-center gap-1 shrink-0">
              {onOpenFullPage && (
                <button
                  type="button"
                  data-testid="download-drawer-open-full-page-btn"
                  onClick={onOpenFullPage}
                  className="flex h-7 items-center gap-1 rounded-sp-sm px-2 text-[13px] text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text active:scale-95 transition-[colors,transform] duration-fast ease-sp cursor-pointer"
                  aria-label={t("downloads.drawer.openFullPage")}
                  title={t("downloads.drawer.openFullPage")}
                >
                  <Maximize2 className="h-3.5 w-3.5" />
                  <span>{t("downloads.drawer.openFullPageShort")}</span>
                </button>
              )}
              <button
                autoFocus
                type="button"
                onClick={onClose}
                className="flex h-7 w-7 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer"
                aria-label={t("downloads.drawer.closeDrawer")}
                title={t("downloads.drawer.closeDrawerHint")}
              >
                <X className="h-4 w-4" />
              </button>
              </div>
            )}
          </div>
        </div>

        {/* 内容区：列表视图 vs 详情二级视图 */}
        <div
          className={cn(
            "flex-1 overflow-y-auto sp-scroll-gutter px-6 py-5",
            isEmptyCenter && "flex flex-col"
          )}
        >
          <div
            className={cn(
              "max-w-5xl w-full mx-auto",
              isEmptyCenter ? "flex-1 flex flex-col items-center justify-center" : "space-y-6"
            )}
          >
          {!selectedTaskDetail && groupedAllTasks.length > 0 && (
            <div className="w-full space-y-2">
              <DownloadFilterBar
                tasks={allTasks}
                selectedType={effectiveTypeFilter}
                onSelectType={setTypeFilter}
                selectedStatus={statusFilter}
                onSelectStatus={setStatusFilter}
              />
            </div>
          )}
          {selectedTaskDetail && !allTasks.some((task) => task.task_id === selectedTaskDetail.task_id) ? (
            <div role="status" className="space-y-3 text-sm text-sp-text-secondary">
              <p>{t("downloads.drawer.missingTask")}</p>
              <button type="button" onClick={() => setSelectedTaskDetail(null)} className="rounded-sp-sm px-2 py-1 text-sp-accent-strong hover:bg-sp-hover">{t("downloads.drawer.backToList")}</button>
            </div>
          ) : selectedTaskDetail ? (
            /* 任务详情二级视图（同一信息只在这一处详细展示） */
            <TaskDetailView
              key={selectedTaskDetail.task_id}
              task={allTasks.find((task) => task.task_id === selectedTaskDetail.task_id)!}
              parentTask={(() => {
                const detailTask = allTasks.find((task) => task.task_id === selectedTaskDetail.task_id);
                return detailTask?.source_task_id
                  ? allTasks.find((candidate) => candidate.task_id === detailTask.source_task_id) ?? null
                  : null;
              })()}
              showTimestamps={isPage}
              onOpenFolder={onOpenFolder}
              onResume={() => handleResume(selectedTaskDetail.task_id)}
              onRepairMissingTiles={() => handleRepairMissingTiles(selectedTaskDetail.task_id)}
              onConfigureAccount={onConfigureAccount}
              onInstallRuntimeComponents={onInstallRuntimeComponents}
              newTaskPolicy={newTaskPolicy}
              defaultOutputRoot={defaultOutputRoot}
              onHistoricalMutationApplied={async () => {
                await reloadTasks();
                if (onHistoricalMutationApplied) {
                  await onHistoricalMutationApplied();
                }
              }}
            />
          ) : isEmptyCenter ? (
            <div
              data-testid="download-center-empty-state"
              className="sp-empty-enter flex w-full max-w-md flex-col items-center justify-center rounded-card border border-sp-line bg-sp-card/40 px-8 py-10 text-center"
            >
              <div className="mb-4 flex h-11 w-11 items-center justify-center rounded-card border border-sp-line bg-sp-surface-muted text-sp-text-muted">
                <Download className="h-5 w-5" aria-hidden="true" />
              </div>
              <h3 className="text-[15px] font-semibold tracking-tight text-sp-text">
                {t("downloads.drawer.emptyCenterTitle")}
              </h3>
              <p className="mt-2 max-w-sm text-[13px] leading-relaxed text-sp-text-muted">
                {t("downloads.drawer.emptyCenterDescription")}
              </p>
              {onNavigateToWorkbench && (
                <div className="mt-5">
                  <button
                    type="button"
                    data-testid="download-center-empty-cta"
                    onClick={onNavigateToWorkbench}
                    className="eo-settings-btn-secondary"
                  >
                    <span>{t("downloads.drawer.goToWorkbench")}</span>
                    <ChevronRight className="h-3.5 w-3.5 text-sp-text-muted" aria-hidden="true" />
                  </button>
                </div>
              )}
            </div>
          ) : (
            <>
              {/* 分区 1：执行队列 */}
              {(statusFilter === "all" ||
                statusFilter === "active" ||
                statusFilter === "paused" ||
                queueRows.length > 0 ||
                pendingPreparations.length > 0) && (
              <section className="space-y-3">
                <div className="flex items-center justify-between px-1">
                  <div className="flex items-center gap-2 text-xs font-bold text-sp-text">
                    <span>{t("downloads.drawer.queue")}</span>
                    <span className="text-xs font-mono text-sp-text-muted">
                      ({queueRows.length + pendingPreparations.length})
                    </span>
                  </div>
                </div>

                {queueRows.length === 0 && pendingPreparations.length === 0 ? (
                  (queue.length > 0 || isFilteredEmptyAll) && (effectiveTypeFilter !== "all" || statusFilter !== "all") ? (
                    <EmptyState
                      kind="no-results"
                      size="card"
                      visual={<EmptyStateIcon name="filter" size={22} />}
                      title={t("downloads.drawer.noFilteredTasks")}
                      primaryAction={{
                        label: t("downloads.drawer.clearFilters"),
                        onClick: () => {
                          setTypeFilter("all");
                          setStatusFilter("all");
                        },
                      }}
                    />
                  ) : (
                    <EmptyState
                      kind="all-done"
                      size="card"
                      visual={<EmptyStateIcon name="inbox" size={22} neutral />}
                      title={t("downloads.drawer.emptyQueueTitle")}
                    />
                  )
                ) : (
                  <div className="space-y-2">
                    {pendingPreparations.map((prep) => (
                      <div
                        key={prep.id}
                        data-download-preparation-card={prep.id}
                        className="rounded-card border border-sp-line bg-sp-card px-4 py-2 space-y-1"
                      >
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-2 min-w-0 flex-1">
                            {prep.status === "preparing" ? (
                              <Loader2 className="h-4 w-4 text-sp-accent animate-spin shrink-0" />
                            ) : (
                              <AlertCircle className="h-4 w-4 text-sp-danger-text shrink-0" />
                            )}
                            <span
                              className="text-sm font-semibold text-sp-text truncate"
                              title={prep.title}
                            >
                              {prep.title}
                            </span>
                          </div>
                          {prep.status === "preparing" ? (
                            <div className="flex items-center gap-1 shrink-0">
                              <span className="rounded-full border border-sp-line bg-sp-surface px-2 py-1 text-xs font-semibold text-sp-text shrink-0 whitespace-nowrap">
                                {t("mapWorkbench.desktop.creatingTaskGeneric")}
                              </span>
                              {onDismissPreparation &&
                                typeof prep.createdAtMs === "number" &&
                                prepNowMs - prep.createdAtMs >= PREPARATION_MANUAL_DISMISS_AFTER_MS && (
                                  <button
                                    type="button"
                                    data-testid="prep-preparing-dismiss-btn"
                                    aria-label={t("mapWorkbench.results.close")}
                                    title={t("mapWorkbench.results.close")}
                                    onClick={() => onDismissPreparation(prep.id)}
                                    className="rounded-sp-sm p-1 text-sp-text-muted hover:bg-sp-hover hover:text-sp-text"
                                  >
                                    <X className="h-3.5 w-3.5" />
                                  </button>
                                )}
                            </div>
                          ) : (
                            <div className="flex items-center gap-1 shrink-0">
                              {prep.onRetry && (
                                <button
                                  type="button"
                                  data-testid="prep-retry-btn"
                                  disabled={retryingPreparationIds.has(prep.id)}
                                  onClick={() => void retryPreparation(prep)}
                                  className="rounded-sp-sm px-2 py-1 text-[13px] font-semibold text-sp-accent-strong hover:bg-sp-hover disabled:opacity-50 disabled:cursor-not-allowed"
                                >
                                  {t("downloads.task.retry")}
                                </button>
                              )}
                              <button
                                type="button"
                                onClick={() => onDismissPreparation?.(prep.id)}
                                className="rounded-sp-sm px-2 py-1 text-[13px] text-sp-text-muted hover:bg-sp-hover hover:text-sp-text"
                              >
                                {t("mapWorkbench.results.close")}
                              </button>
                            </div>
                          )}
                        </div>
                        <div className="flex items-center justify-between gap-2 text-xs text-sp-text-muted">
                          <span>
                            {prep.status === "preparing" && prep.phase === "committing"
                              ? t("downloads.drawer.prepCommitting", { prepared: prep.count, total: prep.count })
                              : prep.status === "preparing" && typeof prep.preparedCount === "number"
                              ? t("downloads.drawer.prepPreparing", { prepared: prep.preparedCount, total: prep.count })
                              : t("downloads.drawer.prepPendingCount", { count: prep.count })}
                          </span>
                          <span className="font-mono truncate max-w-[260px]" title={prep.outputRoot}>
                            {prep.outputRoot}
                          </span>
                        </div>
                        {prep.status === "preparing" && prep.count > 0 && typeof prep.preparedCount === "number" && (
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-sp-surface-muted">
                            <div
                              className="h-full rounded-full bg-sp-accent transition-[width] duration-200 ease-out"
                              style={{
                                width: `${Math.min(100, Math.max(4, Math.round((prep.preparedCount / prep.count) * 100)))}%`,
                              }}
                            />
                          </div>
                        )}
                        {prep.status === "failed" && prep.error && (() => {
                          const missingRuntimeComponents = onInstallRuntimeComponents
                            ? detectMissingComponentsFromError(prep.error, { sourceDatumOrDataset: prep.title })
                            : [];
                          return (
                            <div role="alert" className="rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text space-y-2">
                              <p className="break-words">{prep.error}</p>
                              {(missingRuntimeComponents.length > 0 || (prep.actionAccountId && onConfigureAccount)) && (
                                <div className="flex flex-wrap items-center gap-2">
                                  {missingRuntimeComponents.length > 0 && onInstallRuntimeComponents && (
                                    <button
                                      type="button"
                                      data-testid="prep-install-runtime-btn"
                                      onClick={() => onInstallRuntimeComponents(missingRuntimeComponents, "failed_task")}
                                      className="inline-flex h-sp-control items-center px-3 rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-[13px] font-semibold hover:opacity-90 cursor-pointer transition-colors duration-fast ease-sp"
                                    >
                                      {t("shell.runtimeComponentPrompt.installBtn")}
                                    </button>
                                  )}
                                  {prep.actionAccountId && onConfigureAccount && (
                                    <button
                                      type="button"
                                      data-testid="prep-configure-account-btn"
                                      onClick={() => onConfigureAccount(prep.actionAccountId ?? undefined)}
                                      className="inline-flex h-sp-control items-center px-3 rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-[13px] font-semibold hover:opacity-90 cursor-pointer transition-colors duration-fast ease-sp"
                                    >
                                      {prep.actionLabel || t("accounts.loginCard.openSettings")}
                                    </button>
                                  )}
                                </div>
                              )}
                            </div>
                          );
                        })()}
                      </div>
                    ))}
                    {queueRows.map(({ task }) => {
                      const isHighPriority = prioritizedTaskIds.includes(task.task_id);
                      const rowHandlers = getRowHandlers(task.task_id);
                      return (
                        <DownloadTaskRow
                          key={task.task_id}
                          task={task}
                          mapWorkspaceId={mapWorkspaceId}
                          compact={!isPage}
                          canRetryFallback={isTaskFallbackEligible(task, fallbackEligibility)}
                          companions={EMPTY_COMPANIONS}
                          independentOrbit={isOrbitTaskRecord(task)}
                          priority={isHighPriority ? "high" : "normal"}
                          onTogglePriority={isPage ? rowHandlers.onTogglePriority : undefined}
                          onPause={rowHandlers.onPause}
                          onResume={rowHandlers.onResume}
                          onRetry={rowHandlers.onRetry}
                          onRepairMissingTiles={rowHandlers.onRepairMissingTiles}
                          onRetryFallback={rowHandlers.onRetryFallback}
                          onViewDetails={rowHandlers.onViewDetails}
                          onOpenFolder={onOpenFolder}
                          onCancel={rowHandlers.onCancel}
                          onItemAction={isPage ? handleItemAction : undefined}
                          onOrbitAction={handleOrbitAction}
                          onOrbitAnnouncement={setOrbitAnnouncement}
                          onConfigureAccount={onConfigureAccount}
                          onInstallRuntimeComponents={onInstallRuntimeComponents}
                        />
                      );
                    })}
                  </div>
                )}
              </section>
              )}

              {/* 分区 2：历史记录 */}
              {(statusFilter === "all" ||
                statusFilter === "completed" ||
                statusFilter === "failed" ||
                historyRows.length > 0) && (
              <section id="download-drawer-history-section" className="space-y-3 pt-4">
                <div className="flex items-center justify-between px-1">
                  <div className="flex items-center gap-2 text-xs font-bold text-sp-text">
                    <span>{t("downloads.drawer.history")}</span>
                    <span className="text-xs font-mono text-sp-text-muted">
                      ({historyRows.length})
                    </span>
                  </div>

                  {history.length > 0 && (
                    <button
                      type="button"
                      onClick={() => setShowClearHistoryConfirm(true)}
                      className="flex h-7 shrink-0 items-center gap-1 whitespace-nowrap px-3 rounded-sp-sm text-[13px] font-semibold text-sp-text-muted hover:text-sp-danger-text hover:bg-sp-danger-bg transition-colors duration-fast ease-sp"
                      aria-label={t("downloads.drawer.clearHistoryAria")}
                    >
                      <Trash2 className="h-3 w-3" />
                      {t("downloads.drawer.clearHistory")}
                    </button>
                  )}
                </div>

                {historyRows.length === 0 ? (
                  (history.length > 0 || isFilteredEmptyAll) && (effectiveTypeFilter !== "all" || statusFilter !== "all") ? (
                    <EmptyState
                      kind="no-results"
                      size="card"
                      visual={<EmptyStateIcon name="filter" size={22} />}
                      title={t("downloads.drawer.noFilteredHistory")}
                      primaryAction={{
                        label: t("downloads.drawer.clearFilters"),
                        onClick: () => {
                          setTypeFilter("all");
                          setStatusFilter("all");
                        },
                      }}
                    />
                  ) : (
                    <EmptyState
                      kind="all-done"
                      size="card"
                      visual={<EmptyStateIcon name="archive" size={22} neutral />}
                      title={t("downloads.drawer.emptyHistoryTitle")}
                    />
                  )
                ) : (
                  <div className="space-y-1">
                    {historyRows.map(({ task }) => {
                      const rowHandlers = getRowHandlers(task.task_id);
                      return (
                        <div key={task.task_id} id={`task-card-${task.task_id}`} data-task-status={task.status}>
                          <DownloadTaskRow
                            task={task}
                            mapWorkspaceId={mapWorkspaceId}
                            compact={!isPage}
                            canRetryFallback={isTaskFallbackEligible(task, fallbackEligibility)}
                            companions={EMPTY_COMPANIONS}
                            independentOrbit={isOrbitTaskRecord(task)}
                            priority="normal"
                            onTogglePriority={undefined}
                            onPause={rowHandlers.onPause}
                            onResume={rowHandlers.onResume}
                            onRetry={rowHandlers.onRetry}
                            onRepairMissingTiles={rowHandlers.onRepairMissingTiles}
                            onRetryFallback={rowHandlers.onRetryFallback}
                            onViewDetails={rowHandlers.onViewDetails}
                            onOpenFolder={onOpenFolder}
                            onCancel={rowHandlers.onCancel}
                            onDeleteHistory={isPage ? rowHandlers.onDeleteHistory : undefined}
                            onItemAction={isPage ? handleItemAction : undefined}
                            onOrbitAction={handleOrbitAction}
                            onOrbitAnnouncement={setOrbitAnnouncement}
                            onConfigureAccount={onConfigureAccount}
                            onInstallRuntimeComponents={onInstallRuntimeComponents}
                          />
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>
              )}
            </>
          )}
          </div>
        </div>

        {/* 对话框 1-A：「重新检索后重试」第一步确认对话框 */}
        {fallbackConfirmTask && !fallbackDiffOutcome && (
          <div
            role="alertdialog"
            aria-modal="true"
            aria-label={RETRY_FALLBACK_DIALOG_TEXT.title}
            className="absolute inset-0 z-50 flex items-center justify-center p-4 bg-black/20"
            onClick={resetFallbackState}
          >
            <div
              className="w-full max-w-sm rounded-modal bg-sp-surface p-5 shadow-modal border border-sp-line space-y-4"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="flex items-center gap-2 text-sp-warning-text font-bold text-sm">
                <AlertCircle className="h-4 w-4 shrink-0" />
                <h3>{RETRY_FALLBACK_DIALOG_TEXT.title}</h3>
              </div>

              <div className="space-y-2 text-xs text-sp-text leading-relaxed">
                <p>
                  {t("downloads.fallback.description")}
                </p>
                <p className="text-sp-text-muted">
                  {t("downloads.fallback.differenceNote")}
                </p>
                <div className="rounded-sp-sm bg-sp-warning-bg p-2 text-xs text-sp-warning-text">
                  {t("downloads.fallback.warning")}
                </div>
              </div>

              {fallbackLoading && <p role="status" className="text-xs text-sp-text-muted">{t("downloads.fallback.pending")}</p>}
              {displayFallbackError && (
                <div className="rounded-sp-sm bg-sp-danger-bg p-2 text-xs text-sp-danger-text">
                  {displayFallbackError}
                </div>
              )}

              <div className="flex items-center justify-end gap-2 pt-2 border-t border-sp-divider">
                <button
                  type="button"
                  disabled={fallbackLoading}
                  onClick={resetFallbackState}
                  className="flex h-sp-control items-center px-3 rounded-sp-sm text-[13px] font-semibold text-sp-text border border-sp-line hover:bg-sp-hover transition-colors duration-fast ease-sp disabled:opacity-50"
                >
                  {RETRY_FALLBACK_DIALOG_TEXT.cancelText}
                </button>
                <button
                  type="button"
                  disabled={fallbackLoading || fallbackUncertain || isStaleConfirmTask}
                  onClick={() => void handleFirstStepRetryFallback()}
                  className="flex h-sp-control items-center gap-2 px-3 rounded-sp-sm text-[13px] font-semibold bg-sp-accent-fill text-sp-accent-ink enabled:hover:opacity-90 transition-opacity duration-fast ease-sp disabled:opacity-50"
                >
                  {fallbackLoading && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  <span>{RETRY_FALLBACK_DIALOG_TEXT.confirmText}</span>
                </button>
              </div>
            </div>
          </div>
        )}

        {/* 对话框 1-B：「重新检索后重试」第二步差异确认对话框 */}
        {fallbackConfirmTask && fallbackDiffOutcome && (
          <div
            role="alertdialog"
            aria-modal="true"
            aria-label={t("downloads.fallback.differenceTitle")}
            className="absolute inset-0 z-50 flex items-center justify-center p-4 bg-black/20"
            onClick={resetFallbackState}
          >
            <div
              className="w-full max-w-md rounded-modal bg-sp-surface p-5 shadow-modal border border-sp-line space-y-4"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="flex items-center gap-2 text-sp-warning-text font-bold text-sm">
                <AlertCircle className="h-4 w-4 shrink-0" />
                <h3>{t("downloads.fallback.differenceTitle")}</h3>
              </div>

              <div className="space-y-3 text-xs text-sp-text leading-relaxed">
                <p className="text-sp-text-muted">
                  {t("downloads.fallback.differenceDescription")}
                </p>

                {fallbackDiffOutcome.missing_product_ids.length === 0 &&
                fallbackDiffOutcome.added_product_ids.length === 0 ? (
                  <div className="rounded-sp-sm bg-sp-hover p-3 text-xs text-sp-text-muted text-center">
                    {t("downloads.fallback.noChanges")}
                  </div>
                ) : (
                  <div className="space-y-3 max-h-56 overflow-y-auto pr-1">
                    {fallbackDiffOutcome.missing_product_ids.length > 0 && (
                      <div className="space-y-2 rounded-sp-sm bg-sp-danger-bg/40 p-3 border border-sp-danger-text/20">
                        <div className="font-semibold text-sp-danger-text text-xs flex items-center justify-between">
                          <span>{t("downloads.fallback.missingProducts", { amount: fallbackDiffOutcome.missing_product_ids.length })}</span>
                        </div>
                        <ul className="space-y-1 font-mono text-xs text-sp-danger-text/90">
                          {fallbackDiffOutcome.missing_product_ids.map((id) => (
                            <li key={id} title={id} className="truncate">
                              · {truncateMiddle(id, 20, 14)}
                            </li>
                          ))}
                        </ul>
                      </div>
                    )}

                    {fallbackDiffOutcome.added_product_ids.length > 0 && (
                      <div className="space-y-2 rounded-sp-sm bg-sp-warning-bg/40 p-3 border border-sp-warning-text/20">
                        <div className="font-semibold text-sp-warning-text text-xs flex items-center justify-between">
                          <span>{t("downloads.fallback.addedProducts", { amount: fallbackDiffOutcome.added_product_ids.length })}</span>
                        </div>
                        <ul className="space-y-1 font-mono text-xs text-sp-warning-text/90">
                          {fallbackDiffOutcome.added_product_ids.map((id) => (
                            <li key={id} title={id} className="truncate">
                              · {truncateMiddle(id, 20, 14)}
                            </li>
                          ))}
                        </ul>
                      </div>
                    )}
                  </div>
                )}

                <div className="rounded-sp-sm bg-sp-warning-bg p-2 text-xs text-sp-warning-text">
                  {t("downloads.fallback.confirmWarning")}
                </div>
              </div>

              {fallbackLoading && <p role="status" className="text-xs text-sp-text-muted">{t("downloads.fallback.pending")}</p>}
              {displayFallbackError && (
                <div className="rounded-sp-sm bg-sp-danger-bg p-2 text-xs text-sp-danger-text">
                  {displayFallbackError}
                </div>
              )}

              <div className="flex items-center justify-end gap-2 pt-2 border-t border-sp-divider">
                <button
                  type="button"
                  disabled={fallbackLoading}
                  onClick={resetFallbackState}
                  className="flex h-sp-control items-center px-3 rounded-sp-sm text-[13px] font-semibold text-sp-text border border-sp-line hover:bg-sp-hover transition-colors duration-fast ease-sp disabled:opacity-50"
                >
{t("downloads.task.cancel")}
                </button>
                <button
                  type="button"
                  disabled={fallbackLoading || fallbackUncertain || isStaleConfirmTask}
                  onClick={() => void handleSecondStepConfirm()}
                  className="flex h-sp-control items-center gap-2 px-3 rounded-sp-sm text-[13px] font-semibold bg-sp-accent-fill text-sp-accent-ink enabled:hover:opacity-90 transition-opacity duration-fast ease-sp disabled:opacity-50"
                >
                  {fallbackLoading && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  <span>{t("downloads.fallback.confirmRebuild")}</span>
                </button>
              </div>
            </div>
          </div>
        )}

        {/* 对话框 2：「清除历史」确认对话框 */}
        {showClearHistoryConfirm && (
          <div
            role="alertdialog"
            aria-modal="true"
            aria-label={CLEAR_HISTORY_DIALOG_TEXT.title}
            className="absolute inset-0 z-50 flex items-center justify-center p-4 bg-black/20"
            onClick={() => setShowClearHistoryConfirm(false)}
          >
            <div
              className="w-full max-w-sm rounded-modal bg-sp-surface p-5 shadow-modal border border-sp-line space-y-4"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="flex items-center gap-2 text-sp-danger-text font-bold text-sm">
                <Trash2 className="h-4 w-4 shrink-0" />
                <h3>{CLEAR_HISTORY_DIALOG_TEXT.title}</h3>
              </div>

              <div className="space-y-1 text-xs text-sp-text leading-relaxed">
                <p>{CLEAR_HISTORY_DIALOG_TEXT.content}</p>
              </div>

              <div className="flex items-center justify-end gap-2 pt-2 border-t border-sp-divider">
                <button
                  type="button"
                  onClick={() => setShowClearHistoryConfirm(false)}
                  className="flex h-sp-control items-center px-3 rounded-sp-sm text-[13px] font-semibold text-sp-text border border-sp-line hover:bg-sp-hover transition-colors duration-fast ease-sp"
                >
                  {CLEAR_HISTORY_DIALOG_TEXT.cancelText}
                </button>
                <button
                  type="button"
                  onClick={() => void handleConfirmClearHistory()}
                  className="flex h-sp-control items-center px-3 rounded-sp-sm text-[13px] font-semibold bg-sp-danger-bg text-sp-danger-text border border-sp-danger-text/30 hover:bg-sp-danger-bg/80 transition-colors duration-fast ease-sp"
                >
                  {CLEAR_HISTORY_DIALOG_TEXT.confirmText}
                </button>
              </div>
            </div>
          </div>
        )}
    </div>
  );

  if (isPage) {
    return panelBody;
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("downloads.drawer.title")}
      className="fixed inset-0 z-[2500] flex justify-end bg-black/20"
      onClick={onClose}
    >
      {panelBody}
    </div>
  );
}

/**
 * 统一任务卡组件（统一用于影像下载与 DEM 转换）
 */
export interface TaskCardProps {
  task: ApplicationTask;
  compact?: boolean;
  canRetryFallback?: boolean;
  companions?: ApplicationTask[];
  independentOrbit?: boolean;
  priority?: "high" | "normal";
  onTogglePriority?: () => void | Promise<void>;
  onPause?: () => void | Promise<void>;
  onResume?: () => void | Promise<void>;
  onRetry?: () => void | Promise<void>;
  onRepairMissingTiles?: () => void | Promise<void>;
  onRetryFallback?: () => void | Promise<void>;
  onViewDetails?: () => void;
  onOpenFolder?: (task: TaskOutputRef) => void | Promise<void>;
  onCancel?: () => void | Promise<void>;
  onDeleteHistory?: () => void | Promise<void>;
  onItemAction?: (
    task: ApplicationTask,
    item: TaskSceneItem,
    action: UnifiedTaskItemAction
  ) => Promise<void>;
  onOrbitAction?: typeof orbitItemAction;
  onOrbitAnnouncement?: (message: string) => void;
  onConfigureAccount?: (accountId?: AccountId) => void;
  onInstallRuntimeComponents?: (
    missing: RequiredRuntimeComponentId[],
    reason: RuntimeComponentPromptReason
  ) => void;
  /** 当前地图工作区；「加载至地图」必须写入用户正在查看的地图。 */
  mapWorkspaceId?: MapWorkspaceId;
}

export function TaskCard({
  task,
  onPause,
  onResume,
  onRetry,
  onRepairMissingTiles,
  onRetryFallback,
  onViewDetails,
  onOpenFolder,
  onCancel,
  onConfigureAccount,
  onInstallRuntimeComponents,
}: TaskCardProps) {
  const { t, locale } = useI18n();
  const [actionError, setActionError] = useState<string | null>(null);
  const repairBusyRef = useRef(false);
  const [repairBusy, setRepairBusy] = useState(false);
  const eta = useTaskEta(task);
  const liveTileProgress = useXyzTileProgress(task.task_id);
  const tileProgressVm = useMemo(
    () => resolveTileProgressViewModel(liveTileProgress, task.status),
    [liveTileProgress, task.status],
  );

  useEffect(() => {
    setActionError(null);
    repairBusyRef.current = false;
    setRepairBusy(false);
  }, [task.task_id]);

  const handleRepairClick = async () => {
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

  const runAction = async (fn?: () => void | Promise<void>) => {
    if (!fn) return;
    setActionError(null);
    try {
      await fn();
    } catch (err: unknown) {
      setActionError(resolveTaskActionErrorText(err, t("downloads.task.actionFailed")));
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

  // 字节未上报（归档历史）时不画由 0 字节算出的确定进度
  const hasTotalBytes =
    typeof task.total_bytes === "number" && task.total_bytes > 0 && task.bytes_reported !== false;
  const percent = hasTotalBytes
    ? Math.min(100, Math.round((task.done_bytes / task.total_bytes!) * 100))
    : null;

  const outputDir = taskOutputDir(task);
  const actions = getAvailableTaskActions(task.status, outputDir !== null);
  const partialPausedBadge = isGacosWebformTask(task)
    ? null
    : computePartialPausedBadge(task);

  return (
    <div className="eo-settings-card transition-colors duration-fast ease-sp">
      <div className="eo-settings-card-content px-4 py-3 space-y-3">
        {/* 头部：类别徽章 + 标题 + 状态徽章 */}
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0 flex-1">
            {(() => {
              const nisarMeta = nisarTaskHierarchyMeta(task);
              const compactTypeLabel = taskDataTypeLabel(taskDataTypeKey(task));
              return (
                <div className="flex items-center gap-2 mb-1 flex-wrap">
                  {/* 类别徽章：遵守基线，中性灰阶，颜色只表示状态 */}
                  <span className="rounded-sp-sm border border-sp-line bg-sp-canvas px-2 py-1 text-xs font-semibold text-sp-text-secondary shrink-0">
                    {t(task.category === "dem_convert" ? "downloads.task.demConvert" : "downloads.task.sceneDownload")}
                  </span>
                  {nisarMeta ? (
                    <>
                      {nisarMeta.attributeLabel && (
                        <span className="rounded-sp-sm bg-sp-surface-muted px-2 py-1 text-xs text-sp-text-secondary shrink-0">
                          {nisarMeta.attributeLabel}
                        </span>
                      )}
                      {nisarMeta.isSubset && (
                        <span className="inline-flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2 py-1 text-xs text-sp-text-secondary shrink-0">
                          <Scissors className="-rotate-45 h-3 w-3 shrink-0" />
                          <span>{t("downloads.row.rangeSubsetBadge")}</span>
                        </span>
                      )}
                    </>
                  ) : (
                    <span className="font-mono text-xs text-sp-text-muted truncate">
                      {(normalizeTaskProviderLabel(task.provider, task) || t("downloads.task.unknownSource"))} · {compactTypeLabel}
                    </span>
                  )}
                </div>
              );
            })()}

            <h3
              className="text-sm font-semibold text-sp-text truncate cursor-default"
              title={normalizeTaskDisplayName(task)}
            >
              {normalizeTaskDisplayName(task)}
            </h3>
          </div>

          {/* 状态徽章：彩色只表示状态 */}
          <div className="flex items-center gap-2 shrink-0 flex-wrap justify-end">
            <StatusBadge
              status={task.status}
              category={task.category}
              converting={isDemTaskConvertingPhase(task)}
            />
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
          </div>
        </div>

        {/* 进度条：只有真实总量已知时才显示确定进度条；否则用不定进度 */}
        <div className="w-full h-1.5 rounded-full bg-sp-surface-muted overflow-hidden">
          {task.status === "completed" ? (
            <div className="h-full w-full bg-sp-success-text rounded-full" />
          ) : tileProgressVm ? (
            tileProgressVm.isIndeterminate ? (
              <div className="h-full w-1/3 bg-sp-accent-fill rounded-full progress-indeterminate-bar" />
            ) : (
              <div
                className="h-full bg-sp-accent-fill rounded-full transition-[width] duration-base ease-sp"
                style={{ width: `${tileProgressVm.percent ?? 0}%` }}
              />
            )
          ) : hasTotalBytes && percent !== null ? (
            <div
              className="h-full bg-sp-accent-fill rounded-full transition-[width] duration-base ease-sp"
              style={{ width: `${percent}%` }}
            />
          ) : task.status === "running" ? (
            /* 不定进度 (indeterminate) */
            <div className="h-full w-1/3 bg-sp-accent-fill rounded-full progress-indeterminate-bar" />
          ) : null}
        </div>

        {/* 磁盘空间不足已暂停提示行 */}
        {(() => {
          const pauseLine = pauseReasonLine(task.pause_reason);
          if (!pauseLine) return null;
          return (
            <div className="flex items-center gap-2 text-xs text-sp-warning-text">
              <HardDrive className="h-3.5 w-3.5 shrink-0" />
              <span>{pauseLine}</span>
            </div>
          );
        })()}

        {/* 操作失败提示行 */}
        {actionError && (
          <div role="alert" className="rounded-sp-sm bg-sp-danger-bg p-2 text-xs text-sp-danger-text">
            {actionError}
            <button type="button" aria-label={t("downloads.task.dismissError")} onClick={() => setActionError(null)} className="ml-2 text-[13px]">{t("downloads.task.close")}</button>
          </div>
        )}

        {/* 失败时的简短提示 */}
        {task.status === "failed" && task.error && (() => {
          const errorCode =
            (typeof task.error === "object" ? task.error?.code : undefined) ??
            task.failure?.codes?.[0];
          const errorMessage = typeof task.error === "string" ? task.error : task.error?.message_zh;
          const accountAction = resolveAccountActionFromError(
            {
              code: errorCode,
              needs_account: typeof task.error === "object" ? task.error?.needs_account : undefined,
              message_zh: errorMessage,
              error: task.provider || task.source_provider_id || task.dataset,
            },
            task.dataset || task.provider || task.source_provider_id,
          );
          const missingRuntimeComponents = onInstallRuntimeComponents
            ? detectMissingComponentsFromError(
                {
                  code: errorCode,
                  message_zh: errorMessage,
                  detail: task.failure,
                  error: task.error,
                },
                { sourceDatumOrDataset: task.dataset || task.name },
              )
            : [];
          return (
            <div className="rounded-sp-sm bg-sp-danger-bg p-2 text-xs text-sp-danger-text space-y-2">
              <div className="break-words">
                {typeof task.error === "string" ? task.error : task.error.message_zh}
              </div>
              {(missingRuntimeComponents.length > 0 || (accountAction.actionAccountId && onConfigureAccount)) && (
                <div className="flex flex-wrap items-center gap-2">
                  {missingRuntimeComponents.length > 0 && onInstallRuntimeComponents && (
                    <button
                      type="button"
                      data-testid="task-install-runtime-btn"
                      onClick={() => onInstallRuntimeComponents(missingRuntimeComponents, "failed_task")}
                      className="inline-flex h-sp-control items-center px-3 rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-[13px] font-semibold hover:opacity-90 cursor-pointer transition-colors duration-fast ease-sp"
                    >
                      {t("shell.runtimeComponentPrompt.installBtn")}
                    </button>
                  )}
                  {accountAction.actionAccountId && onConfigureAccount && (
                    <button
                      type="button"
                      data-testid="task-configure-account-btn"
                      onClick={() => onConfigureAccount(accountAction.actionAccountId ?? undefined)}
                      className="inline-flex h-sp-control items-center px-3 rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-[13px] font-semibold hover:opacity-90 cursor-pointer transition-colors duration-fast ease-sp"
                    >
                      {accountAction.actionLabel || t("accounts.loginCard.openSettings")}
                    </button>
                  )}
                </div>
              )}
            </div>
          );
        })()}
      </div>

      {/* Concentric Beard：左侧吞吐速度与大小，右侧操作按钮组 */}
      <div className="eo-settings-card-beard flex-wrap gap-2">
        <div className="flex items-center gap-3 text-xs text-sp-text-muted font-mono tabular-nums flex-wrap">
          {tileProgressVm ? (
            (() => {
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
              const showPhaseBadge =
                tileProgressVm.effectivePhase === "planning" ||
                tileProgressVm.effectivePhase === "repairing_missing" ||
                tileProgressVm.effectivePhase === "rectifying" ||
                tileProgressVm.effectivePhase === "stitching" ||
                tileProgressVm.effectivePhase === "building_overviews" ||
                tileProgressVm.effectivePhase === "packaging" ||
                tileProgressVm.effectivePhase === "finalizing";
              const phaseLabel = t(phaseKeyMap[tileProgressVm.effectivePhase]);
              const phaseText =
                tileProgressVm.stageTotal !== null &&
                tileProgressVm.stageTotal > 0 &&
                tileProgressVm.stageDone !== null
                  ? t("downloads.row.tileStageProgress", {
                      phase: phaseLabel,
                      done: tileProgressVm.stageDone.toLocaleString(),
                      total: tileProgressVm.stageTotal.toLocaleString(),
                    })
                  : phaseLabel;
              const isActiveTileTransfer =
                task.status === "running" &&
                (tileProgressVm.effectivePhase === "downloading" ||
                  tileProgressVm.effectivePhase === "repairing_missing");
              return (
                <>
                  {showPhaseBadge && (
                    <>
                      <span data-testid="task-card-tile-phase">{phaseText}</span>
                      <span>·</span>
                    </>
                  )}
                  <span data-testid="task-card-tile-progress">
                    {tileProgressVm.percent !== null && tileProgressVm.effectivePhase !== "completed"
                      ? t("downloads.row.tileCountProgress", {
                          done: tileProgressVm.doneTiles.toLocaleString(),
                          total: tileProgressVm.totalTiles.toLocaleString(),
                          percent: tileProgressVm.percent.toFixed(1),
                        })
                      : t("downloads.row.tileCountPlain", {
                          done: tileProgressVm.doneTiles.toLocaleString(),
                          total: tileProgressVm.totalTiles.toLocaleString(),
                        })}
                  </span>
                  {tileProgressVm.cachedTiles > 0 && (
                    <>
                      <span>·</span>
                      <span>
                        {t("downloads.row.tileCachedBadge", {
                          count: tileProgressVm.cachedTiles.toLocaleString(),
                        })}
                      </span>
                    </>
                  )}
                  {tileProgressVm.repairedTiles > 0 && (
                    <>
                      <span>·</span>
                      <span>
                        {t("downloads.row.tileRepairedBadge", {
                          count: tileProgressVm.repairedTiles.toLocaleString(),
                        })}
                      </span>
                    </>
                  )}
                  {tileProgressVm.failedTiles > 0 && (
                    <>
                      <span>·</span>
                      <span>
                        {t("downloads.row.tileFailedBadge", {
                          count: tileProgressVm.failedTiles.toLocaleString(),
                        })}
                      </span>
                    </>
                  )}
                  {(task.status === "completed" || tileProgressVm.effectivePhase === "completed") ? (
                    (() => {
                      const completedNetBytes =
                        typeof task.network_bytes_received === "number" &&
                        task.network_bytes_received > 0
                          ? task.network_bytes_received
                          : tileProgressVm.bytesDownloaded;
                      return (
                        <>
                          {typeof task.done_bytes === "number" && task.done_bytes > 0 && (
                            <>
                              <span>·</span>
                              <span data-testid="task-card-delivered-size">
                                {formatBytes(task.done_bytes)}
                              </span>
                            </>
                          )}
                          {completedNetBytes > 0 && (
                            <>
                              <span>·</span>
                              <span data-testid="task-card-network-received">
                                {t("downloads.row.networkReceived", {
                                  bytes: formatBytes(completedNetBytes),
                                })}
                              </span>
                            </>
                          )}
                        </>
                      );
                    })()
                  ) : (
                    tileProgressVm.bytesDownloaded > 0 && (
                      <>
                        <span>·</span>
                        <span>{formatBytes(tileProgressVm.bytesDownloaded)}</span>
                      </>
                    )
                  )}
                  <span>·</span>
                  <span className="inline-block min-w-[9ch] tabular-nums">
                    {isActiveTileTransfer
                      ? formatTileSpeed(tileProgressVm.speedBps)
                      : task.status === "paused"
                        ? "0 B/s"
                        : task.status === "completed"
                          ? t("downloads.status.completed")
                          : task.status === "cancelled"
                            ? t("downloads.status.cancelled")
                            : task.status === "failed"
                              ? t("downloads.task.interruptedFailure")
                              : t("downloads.task.waiting")}
                  </span>
                  {isActiveTileTransfer &&
                    formatTileEtaSeconds(tileProgressVm.etaSeconds, locale) && (
                      <>
                        <span>·</span>
                        <span data-testid="task-card-eta" className="inline-block min-w-[7ch] tabular-nums">
                          {formatTileEtaSeconds(tileProgressVm.etaSeconds, locale)}
                        </span>
                      </>
                    )}
                </>
              );
            })()
          ) : (
            <>
              <span>{taskCardSizeLine(task, formatBytes)}</span>
              <span>·</span>
              <span className="inline-block min-w-[9ch] tabular-nums">
                {task.status === "running"
                  ? (task.speed_formatted ? task.speed_formatted : t("downloads.task.transferring"))
                  : task.status === "paused"
                    ? t("downloads.status.paused")
                    : task.status === "failed"
                      ? t("downloads.task.interruptedFailure")
                      : task.status === "completed"
                        ? t("downloads.status.completed")
                        : task.status === "cancelled"
                          ? t("downloads.status.cancelled")
                          : task.status === "interrupted"
                            ? t("downloads.status.interrupted")
                            : t("downloads.task.waiting")}
              </span>
              {task.status === "running" && eta.kind !== "hidden" && (
                <>
                  <span>·</span>
                  <span data-testid="task-card-eta" className="inline-block min-w-[7ch] tabular-nums">{formatTaskEta(eta)}</span>
                </>
              )}
            </>
          )}
        </div>

        {/* 操作按钮组：严格由 pure 映射派生 */}
        <div className="flex items-center justify-end gap-2 flex-wrap">
          {actions.includes("cancel") && onCancel && (
            <button
              type="button"
              onClick={() => void runAction(onCancel)}
              className="eo-settings-btn-secondary h-7 px-3"
              aria-label={t("downloads.task.cancelTask")}
            >
              <X className="h-3.5 w-3.5" />
              {t("downloads.task.cancel")}
            </button>
          )}
          {actions.includes("pause") && (
            <button
              type="button"
              onClick={() => void runAction(onPause)}
              className="eo-settings-btn-secondary h-7 px-3"
              aria-label={t("downloads.task.pauseTask")}
              title={t("downloads.task.pauseTask")}
            >
              <Pause className="h-3.5 w-3.5" />
              {t("downloads.task.pause")}
            </button>
          )}

          {actions.includes("resume") && (
            <button
              type="button"
              onClick={() => void runAction(onResume)}
              className="eo-settings-btn-primary h-7 px-3"
              aria-label={t("downloads.task.resumeTask")}
              title={t("downloads.task.resumeTask")}
            >
              <Play className="h-3.5 w-3.5" />
              {t("downloads.task.resume")}
            </button>
          )}

          {(task.status === "paused" || task.status === "failed") &&
            tileProgressVm &&
            tileProgressVm.failedTiles > 0 && (
              <button
                type="button"
                data-testid="task-repair-missing-tiles-btn"
                disabled={repairBusy}
                onClick={() => void handleRepairClick()}
                className="flex h-7 items-center gap-1 rounded-sp-sm px-3 text-[13px] font-semibold text-sp-accent border border-sp-accent/40 hover:bg-sp-accent/10 disabled:opacity-50 disabled:cursor-not-allowed transition-colors duration-fast ease-sp cursor-pointer"
                aria-label={t("downloads.row.repairMissingTilesAria")}
                title={t("downloads.row.repairMissingTilesAria")}
              >
                <Wrench className="h-3.5 w-3.5" />
                <span>{t("downloads.row.repairMissingTilesBtn")}</span>
              </button>
            )}

          {actions.includes("retry") && (
            <button
              type="button"
              onClick={() => void runAction(onRetry)}
              className="flex h-7 items-center gap-1 rounded-sp-sm px-3 text-[13px] font-semibold text-sp-warning-text border border-sp-warning-text/30 hover:bg-sp-warning-bg transition-colors duration-fast ease-sp"
              aria-label={t("downloads.task.normalRetry")}
            >
              <RotateCcw className="h-3.5 w-3.5" />
              {t("downloads.task.retry")}
            </button>
          )}

          {actions.includes("retry_fallback") && (
            <button
              type="button"
              onClick={() => void runAction(onRetryFallback)}
              className="flex h-7 items-center gap-1 rounded-sp-sm px-3 text-[13px] font-semibold text-sp-warning-text border border-sp-warning-text/30 hover:bg-sp-warning-bg transition-colors duration-fast ease-sp"
              aria-label={t("downloads.task.retryFallback")}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>{t("downloads.task.retryFallback")}</span>
            </button>
          )}

          {actions.includes("details") && (
            <button
              type="button"
              onClick={onViewDetails}
              className="flex h-7 items-center gap-1 rounded-sp-sm px-2 text-[13px] font-semibold text-sp-text-muted hover:text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp"
              aria-label={t("downloads.task.viewDetails")}
            >
              <Info className="h-3.5 w-3.5" />
              {t("downloads.task.details")}
            </button>
          )}

          {/* 有保存目录就能打开（队列中的进行中/暂停任务与历史任务都一样，L4 r10 P2-2） */}
          {actions.includes("open_folder") && outputDir !== null && onOpenFolder && (
            <button
              type="button"
              onClick={() => {
                void openFolder(onOpenFolder);
              }}
              className="flex h-7 items-center gap-1 rounded-sp-sm px-2 text-[13px] font-semibold text-sp-text-muted hover:text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp"
              aria-label={t("downloads.task.openFolderAria")}
              title={isFixtureBackend() ? t("downloads.task.fixtureFolderHint") : outputDir}
            >
              <FolderOpen className="h-3.5 w-3.5" />
              {t("downloads.task.openFolder")}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * 状态徽章：颜色只表示状态
 */
export function StatusBadge({
  status,
  category,
  finalizing = false,
  converting,
}: {
  status: TaskLifecycleStatus;
  category?: string;
  finalizing?: boolean;
  converting?: boolean;
}) {
  const { t } = useI18n();
  switch (status) {
    case "running":
      return (
        <span className="rounded-full bg-sp-selected px-2 py-1 text-xs font-semibold text-sp-accent-strong shrink-0 flex items-center gap-1">
          {t(
            category === "dem_convert"
              ? converting === false
                ? "downloads.status.downloading"
                : "downloads.status.converting"
              : finalizing
                ? "downloads.status.verifying"
                : "downloads.status.downloading",
          )}
        </span>
      );
    case "completed":
      return (
        <span className="rounded-full bg-sp-success-bg px-2 py-1 text-xs font-semibold text-sp-success-text shrink-0 flex items-center gap-1">
          <CheckCircle2 className="h-3 w-3" />
{t("downloads.status.completed")}
        </span>
      );
    case "paused":
      return (
        <span className="rounded-full bg-sp-warning-bg px-2 py-1 text-xs font-semibold text-sp-warning-text shrink-0 flex items-center gap-1">
          <Pause className="h-3 w-3" />
{t("downloads.status.paused")}
        </span>
      );
    case "failed":
      return (
        <span className="rounded-full bg-sp-danger-bg px-2 py-1 text-xs font-semibold text-sp-danger-text shrink-0 flex items-center gap-1">
          <AlertCircle className="h-3 w-3" />
{t("downloads.status.failed")}
        </span>
      );
    case "queued":
      return (
        <span className="rounded-full bg-sp-surface-muted px-2 py-1 text-xs font-semibold text-sp-text-secondary shrink-0 flex items-center gap-1">
          <Clock className="h-3 w-3" />
{t("downloads.status.queued")}
        </span>
      );
    case "cancelled":
      return (
        <span className="rounded-full bg-sp-surface-muted px-2 py-1 text-xs font-semibold text-sp-text-muted shrink-0 flex items-center gap-1">
          <XCircle className="h-3 w-3" />
{t("downloads.status.cancelled")}
        </span>
      );
    case "interrupted":
      return (
        <span className="rounded-full bg-sp-surface-muted px-2 py-1 text-xs font-semibold text-sp-text-muted shrink-0 flex items-center gap-1">
          <XCircle className="h-3 w-3" />
{t("downloads.status.interrupted")}
        </span>
      );
    default:
      return null;
  }
}

/**
 * 任务详情二级视图（按任务类型定制展示：GACOS / 精密轨道 / DEM / SAR与光学影像）
 */
export function TaskDetailView({
  task,
  parentTask = null,
  showTimestamps = false,
  onBack,
  onOpenFolder,
  onResume,
  onRepairMissingTiles,
  onConfigureAccount,
  onInstallRuntimeComponents,
  onHistoricalMutationApplied,
  newTaskPolicy,
  defaultOutputRoot,
}: {
  task: ApplicationTask;
  parentTask?: ApplicationTask | null;
  showTimestamps?: boolean;
  onBack?: () => void;
  onOpenFolder?: (task: TaskOutputRef) => void | Promise<void>;
  onResume?: () => void | Promise<void>;
  onRepairMissingTiles?: () => void | Promise<void>;
  onConfigureAccount?: (accountId?: AccountId) => void;
  onInstallRuntimeComponents?: (
    missing: RequiredRuntimeComponentId[],
    reason: RuntimeComponentPromptReason
  ) => void;
  onHistoricalMutationApplied?: () => void | Promise<void>;
  newTaskPolicy?: { concurrency: number; layout: DownloadLayout } | null;
  defaultOutputRoot?: string | null;
}) {
  const { t } = useI18n();
  const [actionError, setActionError] = useState<string | null>(null);
  const detailRepairBusyRef = useRef(false);
  const [detailRepairBusy, setDetailRepairBusy] = useState(false);
  const liveDetailTileProgress = useXyzTileProgress(task.task_id);
  const detailTileProgressVm = useMemo(
    () => resolveTileProgressViewModel(liveDetailTileProgress, task.status),
    [liveDetailTileProgress, task.status],
  );
  useEffect(() => {
    detailRepairBusyRef.current = false;
    setDetailRepairBusy(false);
  }, [task.task_id]);
  const outputDir = taskOutputDir(task);
  const [techOpen, setTechOpen] = useState(false);
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const [pathCopyState, setPathCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const [copiedSafePath, setCopiedSafePath] = useState<string | null>(null);
  const [taskPage, setTaskPage] = useState<
    Extract<Awaited<ReturnType<typeof loadApplicationTaskPage>>, { ok: true }>["page"] | null
  >(null);
  const [pageLoading, setPageLoading] = useState(false);
  const [pageRefreshError, setPageRefreshError] = useState<{
    taskId: string;
    revision: number;
    message: string;
  } | null>(null);
  const [gacosRefreshError, setGacosRefreshError] = useState<{
    taskId: string;
    revision: number;
    message: string;
  } | null>(null);
  const [pageRetryVersion, setPageRetryVersion] = useState(0);
  const [events, setEvents] = useState<TaskEventProjection[]>([]);
  const [synthesisEvents, setSynthesisEvents] = useState<TaskEventProjection[]>([]);
  const liveSynthSeqRef = useRef(1_000_000_000);
  const [liveSynthesisEvents, setLiveSynthesisEvents] = useState<TaskEventLike[]>([]);
  const [gacosStatus, setGacosStatus] = useState<Extract<DesktopGacosSubmissionResult, { ok: true }> | null>(null);
  const [previewItem, setPreviewItem] = useState<{ itemId: string; title: string; url: string | null } | null>(null);
  const [itemQuery, setItemQuery] = useState("");
  const [itemStatusFilter, setItemStatusFilter] = useState<"all" | "completed" | "failed">("all");
  const [copiedItemKey, setCopiedItemKey] = useState<string | null>(null);
  const [csvExporting, setCsvExporting] = useState(false);
  const [csvExportFeedback, setCsvExportFeedback] = useState<
    | { kind: "success"; outputPath: string; directory: string }
    | { kind: "error"; message: string }
    | null
  >(null);
  const activeTaskEpochRef = useRef(0);

  const detailKind = useMemo(() => classifyDetailTaskKind(task), [task]);
  const isGacos = detailKind === "gacos";
  const isCurrentPageError =
    pageRefreshError?.taskId === task.task_id && pageRefreshError.revision === task.revision;
  const isCurrentGacosError =
    gacosRefreshError?.taskId === task.task_id && gacosRefreshError.revision === task.revision;
  const effectiveGacosStatus =
    gacosStatus && !isCurrentPageError && !isCurrentGacosError ? gacosStatus : null;
  const gacosLatestRecord = effectiveGacosStatus?.records?.[effectiveGacosStatus.records.length - 1] ?? null;
  const gacosExplicitlyRejected = Boolean(
    effectiveGacosStatus &&
      !effectiveGacosStatus.application_completed &&
      (gacosLatestRecord?.state === "rejected" || effectiveGacosStatus.task_status === "failed")
  );
  const gacosUncertain = Boolean(
    effectiveGacosStatus &&
      !effectiveGacosStatus.application_completed &&
      !gacosExplicitlyRejected
  );
  const isGacosSubmitted = isGacosSubmissionConfirmed(task, effectiveGacosStatus);
  const supportsSourceBatch = useMemo(() => hasSupportedCatalogSourceBatch(task), [task]);
  const pendingNisarRecovery = hasPendingNisarRecovery(task.task_id);
  const displayTitle = normalizeTaskDisplayName(task);
  const providerLabel = normalizeTaskProviderLabel(task.provider, task);
  const durationLabel = formatTaskDuration(task.created_at, task.updated_at);

  const copyText = async (value: string, setter: (state: "idle" | "copied" | "failed") => void) => {
    try {
      const clipboard = typeof navigator !== "undefined" ? navigator.clipboard : undefined;
      if (!clipboard || typeof clipboard.writeText !== "function") throw new Error("clipboard unavailable");
      await clipboard.writeText(value);
      setter("copied");
    } catch {
      setter("failed");
    }
  };

  useEffect(() => {
    if (copyState === "idle") return;
    const timer = window.setTimeout(() => setCopyState("idle"), 3000);
    return () => window.clearTimeout(timer);
  }, [copyState, task.task_id]);

  useEffect(() => {
    if (pathCopyState === "idle") return;
    const timer = window.setTimeout(() => setPathCopyState("idle"), 3000);
    return () => window.clearTimeout(timer);
  }, [pathCopyState, task.task_id]);

  useEffect(() => {
    setActionError(null);
    setCopyState("idle");
    setPathCopyState("idle");
    setPreviewItem(null);
    setCsvExporting(false);
    setCsvExportFeedback(null);
  }, [task.task_id]);

  const retryDetailPage = () => {
    setPageRefreshError(null);
    setGacosRefreshError(null);
    if (!taskPage || taskPage.task_id !== task.task_id || taskPage.revision !== task.revision) {
      setPageLoading(true);
    }
    setPageRetryVersion((current) => current + 1);
  };
  const prevDetailTaskIdRef = useRef<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    activeTaskEpochRef.current += 1;
    const isSameTask = prevDetailTaskIdRef.current === task.task_id;
    prevDetailTaskIdRef.current = task.task_id;
    setCsvExporting(false);
    if (!isSameTask) {
      setTaskPage(null);
      setPageRefreshError(null);
      setGacosRefreshError(null);
      setEvents([]);
      setSynthesisEvents([]);
      setGacosStatus(null);
      setPageLoading(true);
    }

    const loadDetails = async () => {
      try {
        const bridgeApp = getOptionalApplicationBridge();
        if (bridgeApp?.taskPage) {
          const pageRes = await loadApplicationTaskPage({
            task_id: task.task_id,
            expected_revision: task.revision,
            page_index: 0,
            page_size: MAX_UI_TASK_PAGE_SIZE,
          });
          if (cancelled) return;
          if (!pageRes.ok) {
            if (detailKind === "gacos") setGacosStatus(null);
            setPageRefreshError({
              taskId: task.task_id,
              revision: task.revision,
              message:
                typeof pageRes.error === "string" && pageRes.error.trim().length > 0
                  ? pageRes.error.trim()
                  : resolveTaskActionErrorText(pageRes.error, t("downloads.detail.refreshFailed")),
            });
          } else if (
            pageRes.page.task_id !== task.task_id ||
            pageRes.page.revision !== task.revision
          ) {
            if (detailKind === "gacos") setGacosStatus(null);
            setPageRefreshError({
              taskId: task.task_id,
              revision: task.revision,
              message: t("downloads.detail.refreshFailed"),
            });
          } else {
            setPageRefreshError(null);
            setTaskPage(pageRes.page);
          }
        }
      } catch {
        if (!cancelled) {
          if (detailKind === "gacos") setGacosStatus(null);
          setPageRefreshError({
            taskId: task.task_id,
            revision: task.revision,
            message: t("downloads.detail.refreshFailed"),
          });
        }
      } finally {
        if (!cancelled) setPageLoading(false);
      }

      try {
        const bridgeApp = getOptionalApplicationBridge();
        if (bridgeApp?.taskEventPage) {
          const eventRes = await loadPaginatedTaskEvents({
            task_id: task.task_id,
            expected_revision: task.revision,
            page_size: 50,
            isCancelled: () => cancelled,
          });
          if (!cancelled && eventRes.ok) {
            setEvents(eventRes.feedItems);
            setSynthesisEvents(eventRes.allItems);
          } else if (!cancelled && eventRes.allItems.length > 0) {
            setSynthesisEvents(eventRes.allItems);
          }
        }
      } catch {
        // Ignore unavailable event page.
      }

      if (detailKind === "gacos") {
        try {
          const bridgeApp = getOptionalApplicationBridge();
          const statusRes = bridgeApp?.gacosRequestStatus
            ? await bridgeApp.gacosRequestStatus(task.task_id)
            : isTauriDesktopHost()
              ? await getGacosRequestStatus(task.task_id)
              : null;
          if (cancelled || !statusRes) return;
          if (!statusRes.ok) {
            setGacosStatus(null);
            const rawErr = (statusRes as { error?: unknown }).error;
            setGacosRefreshError({
              taskId: task.task_id,
              revision: task.revision,
              message:
                typeof rawErr === "string" && rawErr.trim().length > 0
                  ? rawErr.trim()
                  : resolveTaskActionErrorText(rawErr, t("downloads.detail.refreshFailed")),
            });
          } else {
            setGacosRefreshError(null);
            setGacosStatus(statusRes as Extract<DesktopGacosSubmissionResult, { ok: true }>);
          }
        } catch {
          if (!cancelled) {
            setGacosStatus(null);
            setGacosRefreshError({
              taskId: task.task_id,
              revision: task.revision,
              message: t("downloads.detail.refreshFailed"),
            });
          }
        }
      }
    };

    void loadDetails();
    return () => {
      cancelled = true;
      activeTaskEpochRef.current += 1;
      setCsvExporting(false);
    };
  }, [task.task_id, task.revision, detailKind, pageRetryVersion, t]);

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

  const handleResumeClick = async () => {
    if (!onResume) return;
    setActionError(null);
    try {
      await onResume();
    } catch (err: unknown) {
      setActionError(resolveTaskActionErrorText(err, t("downloads.task.actionFailed")));
    }
  };

  const handleDetailRepairMissingClick = async () => {
    if (detailRepairBusyRef.current) return;
    detailRepairBusyRef.current = true;
    setDetailRepairBusy(true);
    setActionError(null);
    try {
      if (onRepairMissingTiles) {
        await onRepairMissingTiles();
      } else {
        const resp = await repairMissingXyzTiles(task.task_id);
        if (resp?.progress) seedXyzTileProgress(resp.progress);
      }
    } catch (err: unknown) {
      setActionError(resolveTaskActionErrorText(err, t("downloads.task.actionFailed")));
    } finally {
      detailRepairBusyRef.current = false;
      setDetailRepairBusy(false);
    }
  };

  const handleOpenFolderClick = async () => {
    if (!onOpenFolder) return;
    setActionError(null);
    try {
      await onOpenFolder({ task_id: task.task_id, revision: task.revision });
    } catch (err: unknown) {
      setActionError(openTaskOutputErrorText(err, t("downloads.task.open")));
    }
  };

  const hasStalePageAfterError = Boolean(
    taskPage &&
      isCurrentPageError &&
      (taskPage.task_id !== task.task_id || taskPage.revision !== task.revision),
  );
  const effectiveTaskPage =
    taskPage && taskPage.task_id === task.task_id && !hasStalePageAfterError
      ? taskPage
      : null;
  const pageItems = effectiveTaskPage?.items ?? [];
  const totalItemCount = effectiveTaskPage?.total_count ?? task.items_count ?? task.scene_items?.length ?? task.scene_ids?.length ?? pageItems.length;
  const isPageTruncated = Boolean(effectiveTaskPage && effectiveTaskPage.total_count > pageItems.length);
  const partialPausedBadge = useMemo(() => {
    if (isGacos) return null;
    const mappedSceneItems = effectiveTaskPage ? taskPageToSceneItems(effectiveTaskPage) : null;
    const isDetailBurst = isSentinel1BurstTask(task, mappedSceneItems ?? task.scene_items ?? undefined);
    const loadedItems = isDetailBurst && mappedSceneItems ? mappedSceneItems : pageItems;
    return computePartialPausedBadge(task, loadedItems, {
      isPageTruncated,
      isBurstTask: isDetailBurst,
    });
  }, [isGacos, effectiveTaskPage, task, pageItems, isPageTruncated]);
  const activeDetailErrorMessage =
    (isCurrentPageError && pageRefreshError?.message) ||
    (isCurrentGacosError && gacosRefreshError?.message) ||
    null;
  const detailRefreshErrorBanner = activeDetailErrorMessage ? (
    <div
      role="alert"
      data-testid="detail-page-refresh-error"
      className="flex items-center justify-between gap-2 rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
    >
      <span className="truncate">{activeDetailErrorMessage}</span>
      <button
        type="button"
        data-testid="detail-page-retry-btn"
        onClick={retryDetailPage}
        className="shrink-0 inline-flex items-center gap-1 rounded-sp-sm px-2 py-1 font-semibold text-sp-accent-strong hover:bg-sp-surface cursor-pointer"
      >
        <RefreshCw aria-hidden className="h-3 w-3" />
        <span>{t("downloads.row.retryRefresh")}</span>
      </button>
    </div>
  ) : null;

  const itemCounts = useMemo(() => {
    if (isGacos) {
      if (effectiveGacosStatus) {
        const total = Math.max(effectiveGacosStatus.request_groups.length, totalItemCount);
        const completed = effectiveGacosStatus.submitted_count;
        const failed = effectiveGacosStatus.records.filter((r) => r.state === "rejected").length;
        return { completed, failed, skipped: 0, total };
      }
      const total = totalItemCount;
      return {
        completed: isGacosSubmitted ? total : (task.completed_items_count ?? 0),
        failed: task.failed_items_count ?? 0,
        skipped: 0,
        total,
      };
    }
    if (pageItems.length > 0 && !isPageTruncated) {
      let completed = 0;
      let failed = 0;
      let skipped = 0;
      for (const entry of pageItems) {
        if (entry.status === "completed") completed += 1;
        else if (entry.status === "skipped") skipped += 1;
        else if (entry.status === "failed" || entry.status === "cancelled" || entry.status === "interrupted") failed += 1;
      }
      return {
        completed,
        failed,
        skipped,
        total: totalItemCount,
      };
    }
    const completed = task.completed_items_count ?? (task.status === "completed" ? totalItemCount : 0);
    const failed = task.failed_items_count ?? 0;
    return { completed, failed, skipped: 0, total: totalItemCount };
  }, [isGacos, effectiveGacosStatus, isGacosSubmitted, pageItems, isPageTruncated, totalItemCount, task]);

  const totalDeliveredBytes = useMemo(
    () => computeTaskDetailDeliveredBytes(task, detailKind, pageItems),
    [task, detailKind, pageItems],
  );

  const showNetworkBytes =
    detailKind === "dem" ||
    task.task_type === "nisar_subset" ||
    typeof task.network_bytes_received === "number" ||
    typeof effectiveTaskPage?.network_bytes_received === "number";
  const effectiveNetworkBytes =
    typeof effectiveTaskPage?.network_bytes_received === "number"
      ? effectiveTaskPage.network_bytes_received
      : typeof task.network_bytes_received === "number"
        ? task.network_bytes_received
        : null;

  const effectiveBbox = useMemo(() => {
    if (task.bbox) return task.bbox;
    const gacosBbox = effectiveGacosStatus?.request_groups?.[0]?.bbox;
    if (gacosBbox) return gacosBbox;
    const aoi = task.frozen_search_params?.aoi as Record<string, unknown> | null | undefined;
    if (aoi && typeof aoi.west === "number" && typeof aoi.south === "number" && typeof aoi.east === "number" && typeof aoi.north === "number") {
      return [aoi.west, aoi.south, aoi.east, aoi.north] as [number, number, number, number];
    }
    return null;
  }, [task.bbox, task.frozen_search_params, effectiveGacosStatus]);
  const bboxLabel = formatTaskBbox(effectiveBbox);

  const domainLabel = t(classifyTaskDomain(task).labelKey);
  const allPageHierarchyItems = pageItems.map((entry) => ({
    item_id: entry.item.item_id,
    display_name: entry.item.display_name,
    destination: entry.destination,
    metadata: entry.item.metadata,
    payload: entry.item.payload,
  }));
  const detailNisarMeta = nisarTaskHierarchyMeta(task, allPageHierarchyItems, {
    loadedCount: allPageHierarchyItems.length,
    totalCount: effectiveTaskPage?.total_count ?? task.items_count ?? null,
  });
  const detailEventLikes: readonly TaskEventLike[] = useMemo(
    () => [
      ...synthesisEvents.map((ev) => ({
        sequence: ev.sequence,
        item_label: ev.item_label,
        event_kind: ev.event_kind,
        code: ev.code,
        message_zh: ev.message_zh,
      })),
      ...liveSynthesisEvents,
    ],
    [synthesisEvents, liveSynthesisEvents],
  );
  const detailSynthesis = useMemo(
    () => taskMultiframeSynthesisSummary(task, allPageHierarchyItems, detailEventLikes),
    [task, allPageHierarchyItems, detailEventLikes],
  );
  const detailFallbackMeta = detailSynthesis.fallbackMeta;
  const detailStitchMeta =
    detailFallbackMeta && !detailSynthesis.hasAnyCompleted
      ? null
      : taskStitchMeta(task, allPageHierarchyItems, detailEventLikes);
  const detailStitchModeLabel = detailStitchMeta
    ? detailStitchMeta.mode === "s1_burst_safe"
      ? t("downloads.detail.stitchS1BurstSafeMode")
      : detailStitchMeta.mode === "rslc_concat"
        ? t("downloads.detail.stitchRslcConcatMode")
        : t("downloads.detail.stitchL2MosaicMode")
    : null;
  const s1SafeDeliverables = useMemo(
    () => extractS1SafeDeliverables(pageItems),
    [pageItems],
  );
  const detailStitchFrameSummary = detailStitchMeta
    ? (() => {
        const parts: string[] = [];
        if (detailStitchMeta.frameSpan) {
          parts.push(
            detailStitchMeta.constituentFrames.length > 0
              ? `${detailStitchMeta.frameSpan} (${detailStitchMeta.constituentFrames.join(", ")})`
              : detailStitchMeta.frameSpan,
          );
        } else if (detailStitchMeta.constituentFrames.length > 0) {
          parts.push(detailStitchMeta.constituentFrames.join(", "));
        } else if (detailStitchMeta.frameCount !== null) {
          parts.push(t("downloads.detail.stitchFrameCount", { count: detailStitchMeta.frameCount }));
        }
        if (
          detailStitchMeta.sceneCount !== null &&
          detailStitchMeta.sceneCount !== detailStitchMeta.frameCount
        ) {
          parts.push(t("downloads.detail.stitchSceneCount", { count: detailStitchMeta.sceneCount }));
        }
        return parts.length > 0 ? parts.join(" · ") : null;
      })()
    : null;
  const firstPageMetadata = pageItems[0]?.item.metadata ?? null;
  const detailSubsetPlanSummary = taskScienceParamSummary(task, {
    items: allPageHierarchyItems,
    envelope:
      firstPageMetadata && typeof firstPageMetadata === "object"
        ? (firstPageMetadata as Record<string, unknown>).nisar_subset_prepared_intent_v2_envelope
        : null,
    metadata: firstPageMetadata,
  });
  const resolvedProviderLabel = resolveTaskDetailProviderLabel(
    task,
    detailKind,
    t("downloads.detail.unknown"),
    t("downloads.row.unknownChannel"),
  );

  const hasFailedPageItems = useMemo(
    () => pageItems.some((e) => e.status === "failed"),
    [pageItems],
  );

  const filteredPageItems = useMemo(() => {
    const q = itemQuery.trim().toLowerCase();
    return pageItems.filter((entry) => {
      if (itemStatusFilter === "completed" && entry.status !== "completed") {
        return false;
      }
      if (itemStatusFilter === "failed" && entry.status !== "failed") {
        return false;
      }
      if (!q) return true;
      const deliveredPath = resolveDeliveredFilePath(entry, outputDir);
      const { readableSceneName, fileLabel } = resolveDetailItemDisplayLabel(entry, deliveredPath);
      const label = (extractPathBasename(deliveredPath) ?? entry.item.display_name ?? entry.item.item_id).toLowerCase();
      return (
        label.includes(q) ||
        fileLabel.toLowerCase().includes(q) ||
        readableSceneName.toLowerCase().includes(q) ||
        entry.item.item_id.toLowerCase().includes(q)
      );
    });
  }, [pageItems, itemQuery, itemStatusFilter, outputDir]);

  const orbitDetailScrollRef = useRef<HTMLDivElement | null>(null);
  const [orbitDetailScrollEl, setOrbitDetailScrollEl] = useState<HTMLDivElement | null>(null);
  const setOrbitDetailScrollRef = useCallback((el: HTMLDivElement | null) => {
    orbitDetailScrollRef.current = el;
    setOrbitDetailScrollEl((prev) => (prev === el ? prev : el));
  }, []);
  const imageryDetailScrollRef = useRef<HTMLDivElement | null>(null);
  const [imageryDetailScrollEl, setImageryDetailScrollEl] = useState<HTMLDivElement | null>(null);
  const setImageryDetailScrollRef = useCallback((el: HTMLDivElement | null) => {
    imageryDetailScrollRef.current = el;
    setImageryDetailScrollEl((prev) => (prev === el ? prev : el));
  }, []);
  const imageryFallbackScrollRef = useRef<HTMLDivElement | null>(null);
  const [imageryFallbackScrollEl, setImageryFallbackScrollEl] = useState<HTMLDivElement | null>(null);
  const setImageryFallbackScrollRef = useCallback((el: HTMLDivElement | null) => {
    imageryFallbackScrollRef.current = el;
    setImageryFallbackScrollEl((prev) => (prev === el ? prev : el));
  }, []);

  const orbitDetailVirtualList = useVirtualList({
    count: detailKind === "orbit" ? pageItems.length : 0,
    getScrollElement: () => orbitDetailScrollRef.current,
    scrollElement: orbitDetailScrollEl,
    estimateSize: useCallback(() => 64, []),
    getItemKey: useCallback((index: number) => pageItems[index]?.item.item_id ?? index, [pageItems]),
    overscan: 6,
    gap: 8,
    fallbackViewportHeight: 288,
  });

  const imageryDetailVirtualList = useVirtualList({
    count: detailKind === "imagery" ? filteredPageItems.length : 0,
    getScrollElement: () => imageryDetailScrollRef.current,
    scrollElement: imageryDetailScrollEl,
    estimateSize: useCallback(() => 84, []),
    getItemKey: useCallback(
      (index: number) => filteredPageItems[index]?.item.item_id ?? index,
      [filteredPageItems],
    ),
    overscan: 6,
    gap: 8,
    fallbackViewportHeight: 320,
  });

  const imageryFallbackSceneItemsCount =
    detailKind === "imagery" && pageItems.length === 0 && !isCurrentPageError && task.scene_items
      ? task.scene_items.length
      : 0;
  const imageryFallbackSceneItemsVirtualList = useVirtualList({
    count: imageryFallbackSceneItemsCount,
    getScrollElement: () => imageryFallbackScrollRef.current,
    scrollElement: imageryFallbackScrollEl,
    estimateSize: useCallback(() => 64, []),
    getItemKey: useCallback(
      (index: number) => task.scene_items?.[index]?.item_id ?? task.scene_items?.[index]?.scene_id ?? index,
      [task.scene_items],
    ),
    overscan: 6,
    gap: 8,
    fallbackViewportHeight: 288,
  });

  const loadAllTaskItems = async (
    errorFallback: string,
  ): Promise<
    | { ok: true; items: NonNullable<typeof taskPage>["items"] }
    | { ok: false; cancelled: boolean; error: string }
  > => {
    const requestEpoch = activeTaskEpochRef.current;
    const targetTaskId = task.task_id;
    const targetRevision = task.revision;

    const hasValidPage0 =
      taskPage !== null &&
      taskPage.task_id === targetTaskId &&
      taskPage.revision === targetRevision &&
      taskPage.page_index === 0;
    if (hasValidPage0 && taskPage.total_count <= taskPage.items.length) {
      return { ok: true, items: taskPage.items };
    }

    const collected =
      hasValidPage0 && taskPage.page_size === MAX_UI_TASK_PAGE_SIZE ? [...taskPage.items] : [];
    let pageIndex = collected.length > 0 ? 1 : 0;
    let expectedTotal: number | null = hasValidPage0 ? taskPage.total_count : null;
    const maxPagesGuard = 1000;

    while ((expectedTotal === null || collected.length < expectedTotal) && pageIndex < maxPagesGuard) {
      if (activeTaskEpochRef.current !== requestEpoch) {
        return { ok: false, cancelled: true, error: "" };
      }
      const pageRes = await loadApplicationTaskPage({
        task_id: targetTaskId,
        expected_revision: targetRevision,
        page_index: pageIndex,
        page_size: MAX_UI_TASK_PAGE_SIZE,
      });
      if (activeTaskEpochRef.current !== requestEpoch) {
        return { ok: false, cancelled: true, error: "" };
      }
      if (!pageRes.ok) {
        const messageZh =
          "message_zh" in pageRes && typeof pageRes.message_zh === "string"
            ? pageRes.message_zh.trim()
            : "";
        const error =
          messageZh ||
          (pageRes.context ? `${errorFallback} (${pageRes.context})` : pageRes.error || errorFallback);
        return { ok: false, cancelled: false, error };
      }
      if (pageRes.page.revision !== targetRevision) {
        return { ok: false, cancelled: false, error: errorFallback };
      }
      if (expectedTotal === null) {
        expectedTotal = pageRes.page.total_count;
      } else if (pageRes.page.total_count !== expectedTotal) {
        return { ok: false, cancelled: false, error: errorFallback };
      }
      if (pageRes.page.items.length === 0) {
        break;
      }
      collected.push(...pageRes.page.items);
      pageIndex += 1;
    }

    // Fail closed if pagination hit maxPagesGuard or received fewer items than total_count.
    if (expectedTotal === null || collected.length < expectedTotal) {
      return { ok: false, cancelled: false, error: errorFallback };
    }
    return { ok: true, items: collected };
  };

  const handleCopySingleItem = async (key: string, value: string) => {
    try {
      const clipboard = typeof navigator !== "undefined" ? navigator.clipboard : undefined;
      if (!clipboard || typeof clipboard.writeText !== "function") return;
      await clipboard.writeText(value);
      setCopiedItemKey(key);
      window.setTimeout(() => setCopiedItemKey((cur) => (cur === key ? null : cur)), 1800);
    } catch {
      // Ignore clipboard failure
    }
  };

  const handleExportCsv = async () => {
    if (pageItems.length === 0 || csvExporting) return;
    const requestEpoch = activeTaskEpochRef.current;
    setCsvExporting(true);
    setCsvExportFeedback(null);
    try {
      const allRes = await loadAllTaskItems(t("downloads.detail.exportCsvFailed"));
      if (activeTaskEpochRef.current !== requestEpoch) return;
      if (!allRes.ok) {
        if (!allRes.cancelled) {
          setCsvExportFeedback({
            kind: "error",
            message: allRes.error || t("downloads.detail.exportCsvFailed"),
          });
        }
        return;
      }

      const csvContent = buildTaskManifestCsvContent(allRes.items, outputDir);
      const suggestedFileName = buildTaskManifestCsvFileName(task.task_id);

      if (isTauriDesktopHost()) {
        const result = await exportApplicationDownloadTaskManifestCsv({
          task_id: task.task_id,
          csv_content: csvContent,
          suggested_file_name: suggestedFileName,
        });
        if (activeTaskEpochRef.current !== requestEpoch) return;
        if (result.ok) {
          setCsvExportFeedback({
            kind: "success",
            outputPath: result.output_path,
            directory: result.directory,
          });
        } else {
          const messageZh =
            "message_zh" in result && typeof result.message_zh === "string" && result.message_zh.trim()
              ? result.message_zh.trim()
              : null;
          const message =
            messageZh ||
            (result.context
              ? `${t("downloads.detail.exportCsvFailed")} (${result.context})`
              : result.error || t("downloads.detail.exportCsvFailed"));
          setCsvExportFeedback({ kind: "error", message });
        }
        return;
      }

      if (typeof document === "undefined") return;
      const blob = new Blob([`\uFEFF${csvContent}`], { type: "text/csv;charset=utf-8;" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = suggestedFileName;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(url);
    } catch (err: unknown) {
      if (activeTaskEpochRef.current === requestEpoch) {
        const message =
          err instanceof Error && err.message ? err.message : t("downloads.detail.exportCsvFailed");
        setCsvExportFeedback({ kind: "error", message });
      }
    } finally {
      if (activeTaskEpochRef.current === requestEpoch) {
        setCsvExporting(false);
      }
    }
  };

  const demRawDownloadOnly = useMemo(
    () => (detailKind === "dem" ? isDemRawDownloadOnly(task, pageItems) : false),
    [detailKind, task, pageItems],
  );
  const taskTypeLabelKey =
    detailKind === "gacos"
      ? "downloads.detail.gacosTask"
      : detailKind === "orbit"
        ? "downloads.detail.orbitTask"
        : detailKind === "dem"
          ? demRawDownloadOnly
            ? "downloads.detail.demDownloadTask"
            : "downloads.detail.demTask"
          : "downloads.detail.sceneTask";

  const gacosMeta = useMemo(() => {
    const firstItem = pageItems[0]?.item;
    const meta = (firstItem?.metadata ?? {}) as Record<string, unknown>;
    const payload = (firstItem?.payload ?? {}) as Record<string, unknown>;
    const firstGroup = effectiveGacosStatus?.request_groups?.[0];
    const utcFromGroup =
      firstGroup && typeof firstGroup.hour === "number" && typeof firstGroup.minute === "number"
        ? `${String(firstGroup.hour).padStart(2, "0")}:${String(firstGroup.minute).padStart(2, "0")} UTC`
        : typeof payload.hour === "number" && typeof payload.minute === "number"
          ? `${String(payload.hour).padStart(2, "0")}:${String(payload.minute).padStart(2, "0")} UTC`
          : null;
    const utcRaw = utcFromGroup ?? (typeof meta.utc === "string" ? meta.utc : typeof payload.utc === "string" ? payload.utc : null);
    const rawOutputFormat =
      typeof payload.output_format === "string"
        ? payload.output_format
        : typeof meta.format === "string"
          ? meta.format
          : typeof payload.format === "string"
            ? payload.format
            : typeof meta.product_format === "string"
              ? meta.product_format
              : firstItem || effectiveGacosStatus
                ? "GeoTIFF"
                : null;
    const formatRaw =
      rawOutputFormat === "binary"
        ? "Binary (.ztd)"
        : rawOutputFormat === "geotiff"
          ? "GeoTIFF"
          : rawOutputFormat;
    const groups = effectiveGacosStatus?.request_groups ?? [];
    const payloadDates = pageItems.flatMap((entry) => {
      const p = (entry.item.payload ?? {}) as Record<string, unknown>;
      return Array.isArray(p.dates)
        ? p.dates.filter((d): d is string => typeof d === "string" && d.trim().length > 0)
        : [];
    });
    const dates: string[] =
      groups.length > 0
        ? Array.from(new Set(groups.flatMap((g) => g.dates)))
        : payloadDates.length > 0
          ? Array.from(new Set(payloadDates))
          : (task.scene_ids ?? []).filter((id) => !/^GACOS\s*请求\s*\d+$/i.test(id));
    return { utc: utcRaw, format: formatRaw, dates, groups };
  }, [pageItems, effectiveGacosStatus, task.scene_ids]);

  const localizedItemStatus = (rawStatus: string): string => {
    switch (rawStatus.trim().toLowerCase()) {
      case "completed":
      case "succeeded":
        return t("downloads.status.completed");
      case "active":
      case "running":
      case "downloading":
        return t("downloads.status.downloading");
      case "paused":
        return t("downloads.status.paused");
      case "failed":
      case "error":
        return t("downloads.status.failed");
      case "queued":
      case "waiting":
      case "pending":
        return t("downloads.status.queued");
      case "cancelled":
        return t("downloads.status.cancelled");
      case "interrupted":
        return t("downloads.status.interrupted");
      default:
        return rawStatus;
    }
  };

  const localizedEventKind = (kind: string): string => {
    switch (kind) {
      case "started":
      case "resumed":
      case "running":
        return t("downloads.status.downloading");
      case "paused":
        return t("downloads.status.paused");
      case "completed":
        return t("downloads.status.completed");
      case "failed":
        return t("downloads.status.failed");
      case "cancelled":
        return t("downloads.status.cancelled");
      case "queued":
        return t("downloads.status.queued");
      default:
        return kind;
    }
  };

  return (
    <div className="space-y-4" data-testid="task-detail-view" data-detail-kind={detailKind}>
      <div className="flex items-center justify-between">
        {onBack ? (
          <button
            type="button"
            onClick={onBack}
            className="flex h-7 items-center gap-1 rounded-sp-sm px-2 text-[13px] font-semibold text-sp-text-secondary hover:bg-sp-hover cursor-pointer"
          >
            <ArrowLeft className="h-3.5 w-3.5" />
            {t("downloads.drawer.backToList")}
          </button>
        ) : (
          <div />
        )}
        {isGacos ? (
          gacosExplicitlyRejected ? (
            <span
              data-testid="gacos-rejected-badge"
              className="inline-flex h-7 items-center gap-1 rounded-sp-pill bg-sp-danger-bg px-2 text-xs font-semibold text-sp-danger-text"
            >
              {t("downloads.detail.gacosRejected")}
            </span>
          ) : gacosUncertain ? (
            <span
              data-testid="gacos-uncertain-badge"
              className="inline-flex h-7 items-center gap-1 rounded-sp-pill bg-sp-warning-bg px-2 text-xs font-semibold text-sp-warning-text"
            >
              {t("downloads.detail.gacosUncertain")}
            </span>
          ) : isGacosSubmitted ? (
            <span
              data-testid="gacos-submitted-badge"
              className="inline-flex h-7 items-center gap-1 rounded-sp-pill bg-sp-success-bg px-2 text-xs font-semibold text-sp-success-text"
            >
              {t("shell.titlebar.taskStatus.gacosSubmitted")}
            </span>
          ) : (
            <StatusBadge
              status={task.status}
              category={task.category}
              converting={isDemTaskConvertingPhase(task)}
            />
          )
        ) : (
          <div className="flex items-center gap-2 shrink-0 flex-wrap justify-end">
            <StatusBadge
              status={task.status}
              category={task.category}
              converting={isDemTaskConvertingPhase(task)}
            />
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
          </div>
        )}
      </div>

      {/* 磁盘空间不足已暂停提示行 */}
      {(() => {
        const pauseLine = pauseReasonLine(task.pause_reason);
        if (!pauseLine) return null;
        return (
          <div className="flex items-center gap-2 text-xs text-sp-warning-text px-1">
            <HardDrive className="h-3.5 w-3.5 shrink-0" />
            <span>{pauseLine}</span>
          </div>
        );
      })()}

      {/* 操作失败提示行 */}
      {actionError && (
        <div role="alert" className="rounded-sp-sm bg-sp-danger-bg p-2 text-xs text-sp-danger-text">
          {actionError}
          <button type="button" aria-label={t("downloads.task.dismissError")} onClick={() => setActionError(null)} className="ml-2">{t("downloads.task.close")}</button>
        </div>
      )}

      {/* 统一顶部概览卡 */}
      <div className="rounded-card bg-sp-surface p-4 shadow-card border border-sp-line space-y-3">
        <div>
          <div className="text-xs text-sp-text-muted mb-1">{t("downloads.detail.taskName")}</div>
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-sm font-bold text-sp-text">{displayTitle}</span>
            {detailNisarMeta?.attributeLabel && (
              <span
                data-testid="detail-nisar-attribute-badge"
                className="inline-flex items-center shrink-0 rounded-sp-sm bg-sp-surface-muted px-2 py-1 text-xs font-semibold text-sp-text-secondary"
              >
                {detailNisarMeta.attributeLabel}
              </span>
            )}
            {detailNisarMeta?.isSubset && (
              <span
                data-testid="detail-subset-scissors-badge"
                className="inline-flex items-center gap-1 shrink-0 rounded-sp-sm border border-sp-line bg-transparent px-2 py-1 text-xs text-sp-text-secondary"
              >
                <Scissors className="-rotate-45 h-3 w-3 shrink-0" />
                <span>{t("downloads.row.rangeSubsetBadge")}</span>
              </span>
            )}
            {detailStitchMeta && detailStitchModeLabel && (
              <span
                data-testid="detail-stitch-badge"
                data-stitch-mode={detailStitchMeta.mode}
                className="inline-flex items-center gap-1 shrink-0 rounded-sp-sm border border-sp-line bg-transparent px-2 py-1 text-xs text-sp-text-secondary"
              >
                <Combine className="h-3 w-3 shrink-0" />
                <span>{detailStitchModeLabel}</span>
              </span>
            )}
          </div>
          {detailSubsetPlanSummary && (
            <div
              data-testid="detail-nisar-subset-summary"
              className="text-xs text-sp-text-muted mt-1"
            >
              {detailSubsetPlanSummary}
            </div>
          )}
        </div>

        <div className="grid grid-cols-2 sm:grid-cols-3 gap-3 pt-2 border-t border-sp-divider">
          <div>
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.dataDomain")}</div>
            <div className="text-xs font-semibold text-sp-text mt-1">
              {domainLabel}
            </div>
          </div>
          <div>
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.taskType")}</div>
            <div className="text-xs font-semibold text-sp-text mt-1">
              {t(taskTypeLabelKey)}
            </div>
          </div>
          <div>
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.provider")}</div>
            <div className="text-xs font-semibold text-sp-text mt-1">
              {resolvedProviderLabel}
            </div>
          </div>
          {detailStitchMeta && detailStitchModeLabel && (
            <div data-testid="detail-stitch-mode-field">
              <div className="text-xs text-sp-text-muted">{t("downloads.detail.stitchModeLabel")}</div>
              <div className="text-xs font-semibold text-sp-text mt-1">
                {detailStitchFrameSummary
                  ? `${detailStitchModeLabel} · ${detailStitchFrameSummary}`
                  : detailStitchModeLabel}
              </div>
            </div>
          )}
          <div>
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.itemCounts")}</div>
            <div
              data-testid="detail-item-counts"
              className="text-xs font-semibold text-sp-text mt-1 tabular-nums flex flex-wrap items-center gap-x-1 gap-y-1"
            >
              {t("downloads.detail.itemCountsSummary", {
                completed: itemCounts.completed,
                failed: itemCounts.failed,
                skipped: itemCounts.skipped,
                total: itemCounts.total,
              })
                .split(/\s*·\s*/)
                .map((segment, segIdx) => (
                  <React.Fragment key={segIdx}>
                    {segIdx > 0 && (
                      <span aria-hidden="true" className="text-sp-text-muted">·</span>
                    )}
                    <span className="whitespace-nowrap">{segment}</span>
                  </React.Fragment>
                ))}
            </div>
          </div>
          {!isGacos && (
            <div>
              <div className="text-xs text-sp-text-muted">{t("downloads.detail.deliveredSize")}</div>
              <div className="text-xs font-semibold text-sp-text mt-1 font-mono tabular-nums">
                {totalDeliveredBytes !== null ? formatBytes(totalDeliveredBytes) : "—"}
              </div>
            </div>
          )}
          {showNetworkBytes && (
            <div>
              <div className="text-xs text-sp-text-muted">{t("downloads.detail.networkBytes")}</div>
              <div className="text-xs font-semibold text-sp-text mt-1 font-mono tabular-nums">
                {effectiveNetworkBytes !== null ? formatBytes(effectiveNetworkBytes) : "—"}
              </div>
            </div>
          )}
          {durationLabel && (
            <div>
              <div className="text-xs text-sp-text-muted">{t("downloads.detail.duration")}</div>
              <div className="text-xs font-semibold text-sp-text mt-1 font-mono tabular-nums">
                {durationLabel}
              </div>
            </div>
          )}
        </div>

        {bboxLabel && (
          <div className="pt-2 border-t border-sp-divider">
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.aoiBbox")}</div>
            <div className="text-xs font-mono tabular-nums text-sp-text-secondary mt-1">
              {bboxLabel}
            </div>
          </div>
        )}

        {(task.created_at || task.updated_at) && (showTimestamps || isTaskHistoryRow(task)) && (
          <div className="pt-2 border-t border-sp-divider text-xs text-sp-text-muted flex flex-wrap justify-between gap-2 font-mono tabular-nums">
            {task.created_at && (
              <span>
                {t("downloads.drawer.createdAtLabel", { time: formatTaskTimestamp(task.created_at) ?? task.created_at })}
              </span>
            )}
            {task.updated_at && (
              <span>
                {isTaskHistoryRow(task) ? t("downloads.drawer.endedAtLabel") : t("downloads.drawer.updatedAtLabel")}{" "}
                {formatTaskTimestamp(task.updated_at) ?? task.updated_at}
              </span>
            )}
          </div>
        )}

        {/* 本地输出目录（仅本地文件任务展示） vs GACOS 邮件异步交付 */}
        {isGacos ? (
          <div
            data-testid="gacos-email-delivery-card"
            className="pt-2 border-t border-sp-divider space-y-1"
          >
            {gacosExplicitlyRejected || gacosUncertain ? (
              <>
                <div className={cn("text-xs font-semibold", gacosExplicitlyRejected ? "text-sp-danger-text" : "text-sp-warning-text")}>
                  {gacosExplicitlyRejected ? t("downloads.detail.gacosRejected") : t("downloads.detail.gacosUncertain")}
                </div>
                <p className="text-xs text-sp-text-secondary leading-relaxed">
                  {effectiveGacosStatus?.message || gacosLatestRecord?.reason_code || ""}
                </p>
              </>
            ) : (
              <>
                <div className="text-xs font-semibold text-sp-text">{t("downloads.detail.emailDeliveryTitle")}</div>
                <p className="text-xs text-sp-text-secondary leading-relaxed">
                  {t("downloads.detail.emailDeliveryDesc")}
                </p>
              </>
            )}
          </div>
        ) : (
          (outputDir !== null || s1SafeDeliverables.length > 0) && (() => {
            const singleSafe = s1SafeDeliverables.length === 1 ? s1SafeDeliverables[0] : null;
            const displayDirPath = singleSafe ? singleSafe.path : (outputDir ?? s1SafeDeliverables[0]!.path);
            return (
              <div
                data-testid="detail-output-dir-section"
                className="pt-2 border-t border-sp-divider space-y-2"
              >
                <div>
                  <div className="text-xs text-sp-text-muted">{t("downloads.detail.outputDir")}</div>
                  <div className="flex items-center justify-between gap-2 mt-1">
                    <div className="min-w-0 flex-1 space-y-1">
                      <span
                        data-testid="detail-output-dir-path"
                        className="block text-xs font-mono text-sp-text-secondary truncate"
                        title={displayDirPath}
                      >
                        {displayDirPath}
                      </span>
                      {singleSafe && (
                        <div
                          data-testid="detail-s1-safe-subtitle"
                          className="text-xs text-sp-text-muted truncate"
                        >
                          ESA .SAFE ·{" "}
                          {t("downloads.detail.s1SafeBurstSummary", {
                            bursts: singleSafe.burst_count,
                            subswaths: singleSafe.subswaths.join("/") || "IW",
                            polarizations: singleSafe.polarizations.join("/") || "VV",
                          })}
                        </div>
                      )}
                    </div>
                    <div className="flex items-center gap-1 shrink-0">
                      <button
                        type="button"
                        data-testid="detail-output-dir-copy-path"
                        onClick={() => void copyText(displayDirPath, setPathCopyState)}
                        aria-label={t(pathCopyState === "copied" ? "downloads.detail.copied" : pathCopyState === "failed" ? "downloads.detail.copyFailed" : "downloads.detail.copyPath")}
                        className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[13px] font-semibold text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer"
                        title={t("downloads.detail.copyPath")}
                      >
                        {pathCopyState === "copied" ? <Check className="h-3.5 w-3.5 text-sp-success-text" /> : <Copy className="h-3.5 w-3.5" />}
                        <span>{t(pathCopyState === "copied" ? "downloads.detail.copied" : pathCopyState === "failed" ? "downloads.detail.copyFailed" : "downloads.detail.copyPath")}</span>
                      </button>
                      {onOpenFolder && (
                        <button
                          type="button"
                          data-testid="detail-output-dir-open-folder"
                          onClick={() => {
                            if (singleSafe) {
                              void (async () => {
                                if (isTauriDesktopHost()) {
                                  const res = await revealLocalFile(singleSafe.path).catch(() => ({ ok: false }));
                                  if (res.ok) return;
                                }
                                await handleOpenFolderClick();
                              })();
                            } else {
                              void handleOpenFolderClick();
                            }
                          }}
                          aria-label={t("downloads.task.open")}
                          className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[13px] font-semibold text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer"
                          title={
                            singleSafe
                              ? singleSafe.path
                              : isFixtureBackend()
                                ? t("downloads.task.fixtureFolderHint")
                                : t("downloads.task.openFolder")
                          }
                        >
                          <FolderOpen className="h-3.5 w-3.5" />
                          <span>{t("downloads.task.open")}</span>
                        </button>
                      )}
                    </div>
                  </div>
                </div>
                {s1SafeDeliverables.length > 1 && (
                  <div
                    data-testid="detail-s1-safe-multi-list"
                    className="space-y-2 pt-1"
                  >
                    {s1SafeDeliverables.map((deliverable) => {
                      const dirName = extractPathBasename(deliverable.path) ?? deliverable.path;
                      const isCopied = copiedSafePath === deliverable.path;
                      return (
                        <div
                          key={deliverable.path}
                          data-testid="detail-s1-safe-deliverable-row"
                          className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs"
                        >
                          <div className="min-w-0 flex-1 space-y-1">
                            <div className="font-mono text-sp-text truncate" title={deliverable.path}>
                              {dirName}
                            </div>
                            <div className="text-xs text-sp-text-muted truncate">
                              ESA .SAFE ·{" "}
                              {t("downloads.detail.s1SafeBurstSummary", {
                                bursts: deliverable.burst_count,
                                subswaths: deliverable.subswaths.join("/") || "IW",
                                polarizations: deliverable.polarizations.join("/") || "VV",
                              })}
                            </div>
                          </div>
                          <div className="flex items-center gap-1 shrink-0">
                            <button
                              type="button"
                              data-testid="detail-s1-safe-copy-path"
                              onClick={() => {
                                void navigator.clipboard?.writeText(deliverable.path).then(() => {
                                  setCopiedSafePath(deliverable.path);
                                  window.setTimeout(() => {
                                    setCopiedSafePath((cur) => (cur === deliverable.path ? null : cur));
                                  }, 2000);
                                }).catch(() => {});
                              }}
                              aria-label={isCopied ? t("downloads.detail.s1SafeCopied") : t("downloads.detail.s1SafeCopyPath")}
                              title={isCopied ? t("downloads.detail.s1SafeCopied") : t("downloads.detail.s1SafeCopyPath")}
                              className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer"
                            >
                              {isCopied ? <Check className="h-3.5 w-3.5 text-sp-success-text" /> : <Copy className="h-3.5 w-3.5" />}
                            </button>
                            {onOpenFolder && (
                              <button
                                type="button"
                                data-testid="detail-s1-safe-reveal-folder"
                                onClick={() => {
                                  void (async () => {
                                    if (isTauriDesktopHost()) {
                                      const res = await revealLocalFile(deliverable.path).catch(() => ({ ok: false }));
                                      if (res.ok) return;
                                    }
                                    await handleOpenFolderClick();
                                  })();
                                }}
                                aria-label={t("downloads.task.open")}
                                title={deliverable.path}
                                className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer"
                              >
                                <FolderOpen className="h-3.5 w-3.5" />
                              </button>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })()
        )}

        {/* 技术信息：任务标识只在排查问题时需要，默认收起 */}
        <div className="pt-2 border-t border-sp-divider">
          <button
            type="button"
            aria-expanded={techOpen}
            onClick={() => setTechOpen((v) => !v)}
            className="flex items-center gap-1 text-[13px] text-sp-text-muted hover:text-sp-text cursor-pointer transition-colors duration-fast ease-sp"
          >
            <ChevronRight
              className={cn("h-3 w-3 transition-transform duration-fast ease-sp", techOpen && "rotate-90")}
            />
            {t("downloads.detail.technicalInfo")}
          </button>
          {techOpen && (
            <div className="mt-2 pl-4">
              <div className="text-xs text-sp-text-muted">{t("downloads.detail.taskId")}</div>
              <div className="flex items-start justify-between gap-2 mt-1">
                <span className="text-xs font-mono text-sp-text-secondary break-all select-text">{task.task_id}</span>
                <button
                  type="button"
                  aria-label={t("downloads.detail.copyTaskId")}
                  title={t("downloads.detail.copyTaskId")}
                  onClick={() => void copyText(task.task_id, setCopyState)}
                  className="flex h-7 shrink-0 items-center gap-1 px-2 rounded-sp-sm text-[13px] font-semibold text-sp-text-muted hover:text-sp-text hover:bg-sp-hover transition-colors duration-fast ease-sp"
                >
                  <Copy className="h-3 w-3" />
                  {t(copyState === "copied" ? "downloads.detail.copied" : copyState === "failed" ? "downloads.detail.copyFailed" : "downloads.detail.copy")}
                </button>
              </div>
            </div>
          )}
        </div>

        {detailFallbackMeta && (
          <div
            data-testid="detail-stitch-fallback-note"
            className="pt-2 border-t border-sp-divider"
          >
            <div className="rounded-sp-sm border border-sp-line bg-sp-warning-bg p-3 text-xs text-sp-warning-text leading-relaxed">
              <div className="font-semibold">
                {t("downloads.detail.stitchFallbackTitle")}
              </div>
              <div className="mt-1 text-sp-text-secondary">
                {t("downloads.detail.stitchFallbackHint")}
              </div>
              {detailFallbackMeta.reason && (
                <div className="mt-1 font-mono text-xs text-sp-text-muted break-words">
                  {t("downloads.detail.stitchFallbackReasonLabel", {
                    reason: detailFallbackMeta.reason,
                  })}
                </div>
              )}
            </div>
          </div>
        )}

        <BurstLocal2SafeActionBar task={task} />

        {task.status === "failed" && (() => {
          const reason = failureReasonLine(task);
          const accountAction = resolveAccountActionFromError(
            {
              code: typeof task.error === "object" && task.error ? task.error.code : undefined,
              needs_account: typeof task.error === "object" && task.error ? task.error.needs_account : undefined,
              primary: reason.primary,
              secondary: reason.secondary,
              message_zh: typeof task.error === "string" ? task.error : task.error?.message_zh,
            },
            task.dataset || task.provider || task.source_provider_id,
          );
          const missingRuntimeComponents = onInstallRuntimeComponents
            ? detectMissingComponentsFromError(
                {
                  code:
                    (typeof task.error === "object" ? task.error?.code : undefined) ??
                    task.failure?.codes?.[0],
                  primary: reason.primary,
                  secondary: reason.secondary,
                  message_zh: typeof task.error === "string" ? task.error : task.error?.message_zh,
                  detail: task.failure,
                  error: task.error,
                },
                { sourceDatumOrDataset: task.dataset || task.name },
              )
            : [];
          return (
            <div className="pt-2 border-t border-sp-divider">
              <div className="text-xs font-semibold text-sp-danger-text mb-1">
                {t("downloads.detail.failureReason")}
              </div>
              <div className="rounded-sp-sm bg-sp-danger-bg p-3 text-xs text-sp-danger-text leading-relaxed">
                <div>{reason.primary}</div>
                {reason.secondary && (
                  <div className="mt-1 text-xs opacity-90">{reason.secondary}</div>
                )}
                {(missingRuntimeComponents.length > 0 || (accountAction.actionAccountId && onConfigureAccount)) && (
                  <div className="mt-2 flex flex-wrap items-center gap-2">
                    {missingRuntimeComponents.length > 0 && onInstallRuntimeComponents && (
                      <button
                        type="button"
                        data-testid="task-install-runtime-btn"
                        onClick={() => onInstallRuntimeComponents(missingRuntimeComponents, "failed_task")}
                        className="inline-flex h-sp-control items-center px-3 rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-[13px] font-semibold hover:opacity-90 cursor-pointer transition-colors duration-fast ease-sp"
                      >
                        {t("shell.runtimeComponentPrompt.installBtn")}
                      </button>
                    )}
                    {accountAction.actionAccountId && onConfigureAccount && (
                      <button
                        type="button"
                        data-testid="task-configure-account-btn"
                        onClick={() => onConfigureAccount(accountAction.actionAccountId ?? undefined)}
                        className="inline-flex h-sp-control items-center px-3 rounded-sp-sm bg-sp-accent-fill text-sp-accent-ink text-[13px] font-semibold hover:opacity-90 cursor-pointer transition-colors duration-fast ease-sp"
                      >
                        {accountAction.actionLabel || t("accounts.loginCard.openSettings")}
                      </button>
                    )}
                  </div>
                )}
              </div>
            </div>
          );
        })()}

        {(() => {
          const showDetailResume = task.status === "paused" && !isGacos && Boolean(onResume);
          const showDetailRepair =
            (task.status === "paused" || task.status === "failed") &&
            !isGacos &&
            Boolean(detailTileProgressVm && detailTileProgressVm.failedTiles > 0);
          if (!showDetailResume && !showDetailRepair) return null;
          return (
            <div className="pt-2 border-t border-sp-divider flex items-center justify-end gap-2 flex-wrap">
              {showDetailRepair && (
                <button
                  type="button"
                  data-testid="task-repair-missing-tiles-btn"
                  disabled={detailRepairBusy}
                  onClick={() => void handleDetailRepairMissingClick()}
                  className="flex h-sp-control items-center gap-2 rounded-sp-sm px-3 text-[13px] font-semibold text-sp-accent border border-sp-accent/40 hover:bg-sp-accent/10 disabled:opacity-50 disabled:cursor-not-allowed transition-colors duration-fast ease-sp cursor-pointer"
                  aria-label={t("downloads.row.repairMissingTilesAria")}
                  title={t("downloads.row.repairMissingTilesAria")}
                >
                  <Wrench className="h-3.5 w-3.5" />
                  <span>{t("downloads.row.repairMissingTilesBtn")}</span>
                </button>
              )}
              {showDetailResume && (
                <button
                  type="button"
                  onClick={handleResumeClick}
                  className="flex h-sp-control items-center gap-2 rounded-sp-sm px-3 text-[13px] font-semibold text-sp-accent-strong border border-sp-line hover:bg-sp-hover transition-colors duration-fast ease-sp cursor-pointer"
                  aria-label={t("downloads.task.resumeTask")}
                  title={t("downloads.task.resumeTask")}
                >
                  <Play className="h-3.5 w-3.5" />
                  <span>{t("downloads.task.resume")}</span>
                </button>
              )}
            </div>
          );
        })()}
      </div>

      {/* 按任务类型定制主体内容 */}
      {detailKind === "gacos" && (
        <section
          data-testid="detail-section-gacos"
          className="rounded-card bg-sp-surface p-4 shadow-card border border-sp-line space-y-3"
        >
          <div className="text-xs font-semibold text-sp-text">{t("downloads.detail.gacosSectionTitle")}</div>
          {detailRefreshErrorBanner}
          {(gacosMeta.utc || gacosMeta.format) && (
            <div className="grid grid-cols-2 gap-3 text-xs">
              {gacosMeta.utc && (
                <div>
                  <div className="text-sp-text-muted">{t("downloads.detail.gacosUtcTime")}</div>
                  <div className="font-mono font-semibold text-sp-text mt-1">{gacosMeta.utc}</div>
                </div>
              )}
              {gacosMeta.format && (
                <div>
                  <div className="text-sp-text-muted">{t("downloads.detail.gacosFormat")}</div>
                  <div className="font-mono font-semibold text-sp-text mt-1">{gacosMeta.format}</div>
                </div>
              )}
            </div>
          )}
          {gacosMeta.groups.length > 1 ? (
            <div className="space-y-2">
              {gacosMeta.groups.map((group) => (
                <div key={group.item_id} className="rounded-sp-sm border border-sp-line bg-sp-canvas p-2 space-y-2">
                  <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-sp-text-muted font-mono">
                    <span>{String(group.hour).padStart(2, "0")}:{String(group.minute).padStart(2, "0")} UTC</span>
                    <span>{formatTaskBbox(group.bbox)}</span>
                  </div>
                  <div className="flex flex-wrap gap-2">
                    {group.dates.map((d, idx) => (
                      <span
                        key={`${group.item_id}-${d}-${idx}`}
                        className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 font-mono text-xs text-sp-text-secondary"
                      >
                        {d}
                      </span>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          ) : gacosMeta.dates.length > 0 && (
            <div>
              <div className="text-xs text-sp-text-muted mb-2">
                {t("downloads.detail.gacosDates", { count: gacosMeta.dates.length })}
              </div>
              <div className="max-h-40 overflow-y-auto flex flex-wrap gap-2 rounded-sp-sm bg-sp-canvas p-2">
                {gacosMeta.dates.map((d, idx) => (
                  <span
                    key={`${d}-${idx}`}
                    className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 font-mono text-xs text-sp-text-secondary"
                  >
                    {d}
                  </span>
                ))}
              </div>
            </div>
          )}
          {effectiveGacosStatus && effectiveGacosStatus.records.length > 0 && (
            <div>
              <div className="text-xs text-sp-text-muted mb-2">
                {t("downloads.detail.gacosAttempts", { count: effectiveGacosStatus.records.length })}
              </div>
              <div className="space-y-2">
                {effectiveGacosStatus.records.map((rec) => {
                  const stateLabel =
                    rec.state === "submitted"
                      ? t("shell.titlebar.taskStatus.gacosSubmitted")
                      : rec.state === "rejected"
                        ? t("downloads.detail.gacosRejected")
                        : rec.state === "submission_uncertain" || rec.state === "manual_verification_required"
                          ? t("downloads.detail.gacosUncertain")
                          : t("downloads.detail.gacosPending");
                  return (
                    <div
                      key={rec.attempt_id}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs"
                    >
                      <span className="font-mono text-sp-text">
                        #{rec.attempt_number + 1} · {stateLabel}
                        {rec.reason_code ? ` (${rec.reason_code})` : ""}
                      </span>
                      <span className="font-mono text-sp-text-muted tabular-nums">
                        {rec.http_status ? `HTTP ${rec.http_status} · ` : ""}
                        {formatTaskTimestamp(rec.updated_at) ?? rec.updated_at}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </section>
      )}

      {detailKind === "orbit" && (
        <section
          data-testid="detail-section-orbit"
          className="rounded-card bg-sp-surface p-4 shadow-card border border-sp-line space-y-3"
        >
          <div className="flex items-center justify-between gap-2">
            <div className="text-xs font-semibold text-sp-text">
              {t("downloads.detail.orbitSectionTitle", {
                count: totalItemCount,
              })}
            </div>
            {isPageTruncated && (
              <span className="text-xs text-sp-text-muted">
                {t("downloads.detail.showingFirstNOfTotal", { shown: pageItems.length, total: totalItemCount })}
              </span>
            )}
          </div>
          {(parentTask || task.source_task_id) && (
            <div className="rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs">
              <span className="text-sp-text-muted">{t("downloads.detail.orbitParentTask")}: </span>
              <span className="font-semibold text-sp-text">
                {parentTask ? normalizeTaskDisplayName(parentTask) : task.source_task_id}
              </span>
            </div>
          )}
          {detailRefreshErrorBanner}
          {pageLoading && pageItems.length === 0 ? (
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.loadingDetails")}</div>
          ) : pageItems.length > 0 ? (
            <div ref={setOrbitDetailScrollRef} className="max-h-72 overflow-y-auto">
              <div style={{ height: orbitDetailVirtualList.totalSize, position: "relative", width: "100%" }}>
                {orbitDetailVirtualList.virtualItems.map((vItem) => {
                  const entry = pageItems[vItem.index];
                  if (!entry) return null;
                  const deliveredOrbitPath = resolveDeliveredFilePath(entry, outputDir);
                  const eofName =
                    extractPathBasename(deliveredOrbitPath) ??
                    entry.orbit_recheck?.expected_file_name ??
                    entry.item.display_name;
                  const orbitType =
                    entry.orbit_recheck?.orbit_type ??
                    (deliveredOrbitPath?.includes("RESORB")
                      ? "RESORB"
                      : deliveredOrbitPath?.includes("POEORB")
                        ? "POEORB"
                        : null);
                  return (
                    <div
                      key={entry.item.item_id}
                      ref={(el) => orbitDetailVirtualList.measureElement(vItem.index, el)}
                      style={{
                        position: "absolute",
                        top: 0,
                        left: 0,
                        width: "100%",
                        transform: `translateY(${vItem.start}px)`,
                      }}
                      className="rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs space-y-1"
                    >
                      <div className="flex items-center justify-between gap-2 min-w-0">
                        <span className="font-mono font-semibold text-sp-text truncate" title={eofName}>
                          {eofName}
                        </span>
                        <div className="flex items-center gap-2 shrink-0">
                          {orbitType && (
                            <span className="rounded-sp-sm bg-sp-surface-muted px-2 py-1 font-mono text-xs text-sp-text-secondary">
                              {orbitType}
                            </span>
                          )}
                          <span className="text-sp-text-muted">{localizedItemStatus(entry.status)}</span>
                        </div>
                      </div>
                      <div className="flex flex-wrap items-center justify-between gap-2 text-sp-text-muted">
                        <span className="truncate font-mono">
                          {formatAcquisitionTimestamp(entry.item.acquisition_datetime) || entry.item.display_name}
                        </span>
                        <span className="font-mono tabular-nums shrink-0">
                          {entry.total_bytes
                            ? `${formatBytes(entry.bytes_completed)} / ${formatBytes(entry.total_bytes)}`
                            : formatBytes(entry.bytes_completed)}
                        </span>
                      </div>
                      {entry.failure?.reason_zh && (
                        <div className="text-sp-danger-text">{entry.failure.reason_zh}</div>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          ) : !isCurrentPageError && ((task.scene_items && task.scene_items.length > 0) || (task.scene_ids && task.scene_ids.length > 0)) ? (
            <div className="space-y-2 max-h-72 overflow-y-auto">
              {(task.scene_items && task.scene_items.length > 0
                ? task.scene_items.map((item) => ({
                    key: item.item_id ?? item.scene_id,
                    name: extractPathBasename(item.destination) ?? item.orbit_recheck?.expected_file_name ?? item.scene_id,
                    scene: item.scene_id,
                    status: item.status,
                    bytes: item.done_bytes,
                    total: item.total_bytes ?? null,
                    error: item.failure?.reason_zh ?? null,
                  }))
                : (task.scene_ids ?? []).map((id) => ({
                    key: id,
                    name: id,
                    scene: id,
                    status: task.status,
                    bytes: 0,
                    total: null,
                    error: null,
                  }))
              ).map((row) => (
                <div key={row.key} className="rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs space-y-1">
                  <div className="flex items-center justify-between gap-2 min-w-0">
                    <span className="font-mono font-semibold text-sp-text truncate">{row.name}</span>
                    <span className="text-sp-text-muted shrink-0">{localizedItemStatus(row.status)}</span>
                  </div>
                  <div className="flex items-center justify-between gap-2 text-sp-text-muted">
                    <span className="truncate font-mono">{row.scene}</span>
                    {row.bytes > 0 && (
                      <span className="font-mono tabular-nums shrink-0">
                        {row.total ? `${formatBytes(row.bytes)} / ${formatBytes(row.total)}` : formatBytes(row.bytes)}
                      </span>
                    )}
                  </div>
                  {row.error && <div className="text-sp-danger-text">{row.error}</div>}
                </div>
              ))}
            </div>
          ) : (
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.orbitEmpty")}</div>
          )}
        </section>
      )}

      {detailKind === "dem" && (
        <section
          data-testid="detail-section-dem"
          className="rounded-card bg-sp-surface p-4 shadow-card border border-sp-line space-y-3"
        >
          <div className="flex items-center justify-between gap-2">
            <div className="text-xs font-semibold text-sp-text">
              {t("downloads.detail.demSectionTitle", { count: totalItemCount })}
            </div>
            {isPageTruncated && (
              <span className="text-xs text-sp-text-muted">
                {t("downloads.detail.showingFirstNOfTotal", { shown: pageItems.length, total: totalItemCount })}
              </span>
            )}
          </div>
          {(task.dataset || task.source_provider_id) && (
            <div className="text-xs">
              <span className="text-sp-text-muted">{t("downloads.detail.demDataset")}: </span>
              <span className="font-semibold text-sp-text">{displayTitle}</span>
            </div>
          )}
          {detailRefreshErrorBanner}
          {pageLoading && pageItems.length === 0 ? (
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.loadingDetails")}</div>
          ) : pageItems.length > 0 ? (
            <div className="space-y-2">
              {pageItems.map((entry) => {
                const deliveredDemPath = resolveDeliveredFilePath(entry, outputDir);
                const deliverables = extractDemDeliverables({
                  metadata: (entry.item as { metadata?: Record<string, unknown> | null }).metadata,
                  destination: deliveredDemPath,
                  bytes_completed: entry.bytes_completed,
                });
                if (deliverables.length > 0) {
                  return (
                    <div
                      key={entry.item.item_id}
                      data-testid="detail-dem-deliverables"
                      className="space-y-2"
                    >
                      {deliverables.length > 1 && (
                        <div className="text-xs text-sp-text-muted">
                          {t("downloads.detail.demDeliverablesCount", { count: deliverables.length })}
                        </div>
                      )}
                      {deliverables.map((deliverable) => {
                        const roleKey = demDeliverableRoleI18nKey(deliverable.role);
                        const roleLabel = roleKey ? t(roleKey as MessageKey) : deliverable.role;
                        const fileName = extractPathBasename(deliverable.path) ?? deliverable.path;
                        return (
                          <div
                            key={`${entry.item.item_id}:${deliverable.role}:${deliverable.path}`}
                            data-testid={`detail-dem-deliverable-${deliverable.role}`}
                            className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs"
                          >
                            <div className="flex items-center gap-2 min-w-0 flex-1">
                              <span className="shrink-0 rounded-sp-xs bg-sp-surface-muted px-2 py-1 text-xs font-semibold text-sp-text-secondary">
                                {roleLabel}
                              </span>
                              <span
                                className="font-mono text-sp-text truncate"
                                title={deliverable.path}
                              >
                                {middleTruncateFilename(fileName)}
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
                                      await handleOpenFolderClick();
                                    })();
                                  }}
                                  aria-label={t("downloads.detail.locateFile")}
                                  title={deliverable.path}
                                  className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                                >
                                  <FolderOpen className="h-3.5 w-3.5" />
                                </button>
                              )}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  );
                }
                const fileName = extractPathBasename(deliveredDemPath) ?? entry.item.display_name;
                return (
                  <div
                    key={entry.item.item_id}
                    className="flex items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs"
                  >
                    <span className="font-mono text-sp-text truncate" title={deliveredDemPath ?? fileName}>
                      {middleTruncateFilename(fileName)}
                    </span>
                    <span className="font-mono tabular-nums text-sp-text-muted shrink-0">
                      {formatBytes(entry.bytes_completed)}
                    </span>
                  </div>
                );
              })}
            </div>
          ) : task.scene_ids && task.scene_ids.length > 0 ? (
            <div className="space-y-2 max-h-64 overflow-y-auto">
              {task.scene_ids.map((id) => (
                <div
                  key={id}
                  className="rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 font-mono text-xs text-sp-text truncate"
                >
                  {id}
                </div>
              ))}
            </div>
          ) : (
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.demEmpty")}</div>
          )}
        </section>
      )}

      {detailKind === "imagery" && (
        <>
          <section
            data-testid="detail-section-imagery"
            className="rounded-card bg-sp-surface p-4 shadow-card border border-sp-line space-y-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <div className="text-xs font-semibold text-sp-text">
                  {t("downloads.detail.imagerySectionTitle", {
                    count: totalItemCount,
                  })}
                </div>
                {isPageTruncated && (
                  <span className="text-xs text-sp-text-muted">
                    {t("downloads.detail.showingFirstNOfTotal", { shown: pageItems.length, total: totalItemCount })}
                  </span>
                )}
              </div>
              {pageItems.length > 0 && (
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    data-testid="imagery-export-csv-btn"
                    disabled={pageItems.length === 0 || csvExporting}
                    aria-busy={csvExporting}
                    onClick={() => void handleExportCsv()}
                    className={cn(
                      "inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-canvas px-2 text-[13px] font-semibold",
                      pageItems.length === 0 || csvExporting
                        ? "text-sp-text-muted opacity-50 cursor-not-allowed"
                        : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer",
                    )}
                  >
                    {csvExporting ? <Loader2 className="h-3 w-3 animate-spin" /> : <Download className="h-3 w-3" />}
                    <span>{t("downloads.detail.exportCsv")}</span>
                  </button>
                </div>
              )}
            </div>
            {csvExportFeedback?.kind === "success" && (
              <div
                data-testid="imagery-csv-export-success"
                role="status"
                className="flex flex-wrap items-center justify-between gap-2 rounded-sp-sm border border-sp-line bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text"
              >
                <span className="truncate font-mono" title={csvExportFeedback.outputPath}>
                  {t("downloads.detail.exportCsvSuccess", { path: csvExportFeedback.outputPath })}
                </span>
                {(onOpenFolder || isTauriDesktopHost()) && (
                  <button
                    type="button"
                    data-testid="imagery-csv-export-open-folder-btn"
                    onClick={() => {
                      if (onOpenFolder) {
                        void handleOpenFolderClick();
                      } else {
                        void openApplicationTaskOutput({
                          task_id: task.task_id,
                          expected_revision: task.revision,
                        });
                      }
                    }}
                    className="inline-flex h-6 shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-[13px] font-semibold text-sp-accent-strong hover:bg-sp-hover cursor-pointer"
                  >
                    <FolderOpen className="h-3 w-3" />
                    <span>{t("downloads.detail.openFolder")}</span>
                  </button>
                )}
              </div>
            )}
            {csvExportFeedback?.kind === "error" && (
              <div
                data-testid="imagery-csv-export-error"
                role="alert"
                className="flex items-center justify-between gap-2 rounded-sp-sm bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
              >
                <span>{csvExportFeedback.message}</span>
                <button
                  type="button"
                  onClick={() => setCsvExportFeedback(null)}
                  className="shrink-0 text-[13px] font-semibold hover:underline cursor-pointer"
                >
                  {t("downloads.task.close")}
                </button>
              </div>
            )}
            {(pageItems.length > 1 || hasFailedPageItems) && (
              <div className="flex flex-wrap items-center gap-2">
                {pageItems.length > 1 && (
                  <div className="relative flex-1 min-w-[180px]">
                    <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-sp-text-muted" />
                    <input
                      type="text"
                      value={itemQuery}
                      onChange={(e) => setItemQuery(e.target.value)}
                      placeholder={t("downloads.detail.filterItemsPlaceholder")}
                      data-testid="imagery-list-search-input"
                      className="h-7 w-full rounded-sp-sm border border-sp-line bg-sp-canvas pl-8 pr-2 text-[13px] text-sp-text placeholder:text-sp-text-muted focus:border-sp-accent focus:outline-none"
                    />
                  </div>
                )}
                {hasFailedPageItems && (
                  <div className="flex items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-canvas p-1 text-xs">
                    {(["all", "completed", "failed"] as const).map((st) => (
                      <button
                        key={st}
                        type="button"
                        onClick={() => setItemStatusFilter(st)}
                        className={cn(
                          "rounded-sp-sm px-2 py-1 text-[13px] font-semibold cursor-pointer",
                          itemStatusFilter === st
                            ? "bg-sp-surface text-sp-text shadow-xs"
                            : "text-sp-text-muted hover:text-sp-text",
                        )}
                      >
                        {t(
                          st === "all"
                            ? "downloads.detail.statusAll"
                            : st === "completed"
                              ? "downloads.detail.statusCompleted"
                              : "downloads.detail.statusFailed",
                        )}
                      </button>
                    ))}
                  </div>
                )}
              </div>
            )}
            {previewItem && (
              task.batch_id ? (
                <div className="h-[360px] min-w-0 overflow-hidden rounded-sp-sm border border-sp-line">
                  <FrozenProductPreview
                    batchId={task.batch_id}
                    itemId={previewItem.itemId}
                    productLabel={previewItem.title}
                    onClose={() => setPreviewItem(null)}
                  />
                </div>
              ) : (
                <div className="rounded-sp-sm border border-sp-line bg-sp-canvas p-3 space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-semibold text-sp-text truncate">{previewItem.title}</span>
                    <button
                      type="button"
                      onClick={() => setPreviewItem(null)}
                      className="text-[13px] text-sp-text-secondary hover:text-sp-text cursor-pointer"
                    >
                      {t("downloads.detail.closePreview")}
                    </button>
                  </div>
                  {previewItem.url && isReviewedPublicPreviewUrl(previewItem.url) ? (
                    <img
                      src={previewItem.url}
                      alt={previewItem.title}
                      className="max-h-64 w-full rounded-sp-sm object-contain bg-sp-surface-muted"
                    />
                  ) : (
                    <div className="text-xs text-sp-text-muted">{t("downloads.detail.previewRequiresDesktop")}</div>
                  )}
                </div>
              )
            )}
            {detailRefreshErrorBanner}
            {pageLoading && pageItems.length === 0 ? (
              <div className="text-xs text-sp-text-muted">{t("downloads.detail.loadingDetails")}</div>
            ) : pageItems.length > 0 ? (
              filteredPageItems.length > 0 ? (
                <div ref={setImageryDetailScrollRef} className="max-h-80 overflow-y-auto">
                  <div style={{ height: imageryDetailVirtualList.totalSize, position: "relative", width: "100%" }}>
                  {imageryDetailVirtualList.virtualItems.map((vItem) => {
                    const entry = filteredPageItems[vItem.index];
                    if (!entry) return null;
                    const canPreview = hasPreviewableQuicklook(entry.item);
                    const quicklookUrl = extractSnapshotItemQuicklookUrl(entry.item);
                    const deliveredFilePath = resolveDeliveredFilePath(entry, outputDir);
                    const { readableSceneName, fileLabel, assetBasename } = resolveDetailItemDisplayLabel(
                      entry,
                      deliveredFilePath,
                    );
                    const metaBadges = extractItemMetadataBadges(entry.item);
                    const itemCopyPathKey = `path:${entry.item.item_id}`;
                    const startedLabel = formatTaskTimestamp(entry.started_at);
                    const finishedLabel = formatTaskTimestamp(entry.finished_at);
                    return (
                      <div
                        key={entry.item.item_id}
                        ref={(el) => imageryDetailVirtualList.measureElement(vItem.index, el)}
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          width: "100%",
                          transform: `translateY(${vItem.start}px)`,
                        }}
                        className="rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs space-y-2"
                      >
                        <div className="flex items-center justify-between gap-2 min-w-0">
                          <div className="flex items-center gap-2 min-w-0 flex-1">
                            <span className="font-mono font-semibold text-sp-text truncate" title={deliveredFilePath ?? readableSceneName}>
                              {fileLabel}
                            </span>
                            {assetBasename && (
                              <span
                                data-testid={`burst-detail-basename-${entry.item.item_id}`}
                                className="shrink-0 rounded-sp-xs border border-sp-line bg-sp-surface-muted px-2 py-0 font-mono text-xs leading-5 text-sp-text-muted whitespace-nowrap"
                              >
                                {assetBasename}
                              </span>
                            )}
                          </div>
                          <div className="flex items-center gap-1 shrink-0">
                            {canPreview && (
                              <button
                                type="button"
                                onClick={() =>
                                  setPreviewItem({
                                    itemId: entry.item.item_id,
                                    title: readableSceneName,
                                    url: quicklookUrl,
                                  })
                                }
                                className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 text-[13px] font-semibold text-sp-accent-strong hover:bg-sp-hover cursor-pointer"
                              >
                                {t("downloads.detail.previewQuicklook")}
                              </button>
                            )}
                            <span className="rounded-sp-sm bg-sp-surface-muted px-2 py-1 text-xs font-semibold text-sp-text-secondary">
                              {localizedItemStatus(entry.status)}
                            </span>
                            {deliveredFilePath && (
                              <div className="flex items-center gap-1">
                                <button
                                  type="button"
                                  data-testid={`imagery-copy-path-btn-${entry.item.item_id}`}
                                  onClick={() => void handleCopySingleItem(itemCopyPathKey, deliveredFilePath)}
                                  aria-label={copiedItemKey === itemCopyPathKey ? t("downloads.detail.copied") : t("downloads.detail.copyFilePath")}
                                  title={copiedItemKey === itemCopyPathKey ? t("downloads.detail.copied") : t("downloads.detail.copyFilePath")}
                                  className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer"
                                >
                                  {copiedItemKey === itemCopyPathKey ? (
                                    <Check className="h-3.5 w-3.5 text-sp-success-text" />
                                  ) : (
                                    <Copy className="h-3.5 w-3.5" />
                                  )}
                                </button>
                                {(onOpenFolder || isTauriDesktopHost()) && (
                                  <button
                                    type="button"
                                    data-testid={`imagery-locate-file-btn-${entry.item.item_id}`}
                                    onClick={() => {
                                      void (async () => {
                                        if (isTauriDesktopHost()) {
                                          const res = await revealLocalFile(deliveredFilePath).catch(() => ({ ok: false }));
                                          if (res.ok) return;
                                        }
                                        await handleOpenFolderClick();
                                      })();
                                    }}
                                    aria-label={t("downloads.detail.locateFile")}
                                    title={t("downloads.detail.locateFile")}
                                    className="inline-flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-muted hover:bg-sp-hover hover:text-sp-text transition-colors duration-fast ease-sp cursor-pointer"
                                  >
                                    <FolderOpen className="h-3.5 w-3.5" />
                                  </button>
                                )}
                              </div>
                            )}
                          </div>
                        </div>
                        <div className="flex flex-wrap items-center justify-between gap-2 text-sp-text-muted">
                          <div className="flex flex-wrap items-center gap-2 min-w-0">
                            <span className="truncate font-mono">
                              {formatAcquisitionTimestamp(entry.item.acquisition_datetime) ||
                                normalizeTaskProviderLabel(entry.item.provider_id, task) ||
                                resolvedProviderLabel}
                            </span>
                            {metaBadges.map((badge) => (
                              <span
                                key={badge}
                                className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-1 font-mono text-xs text-sp-text-secondary"
                              >
                                {badge}
                              </span>
                            ))}
                          </div>
                          <span className="font-mono tabular-nums shrink-0">
                            {entry.total_bytes
                              ? `${formatBytes(entry.bytes_completed)} / ${formatBytes(entry.total_bytes)}`
                              : formatBytes(entry.bytes_completed)}
                          </span>
                        </div>
                        {(startedLabel || finishedLabel) && (
                          <div
                            data-testid={`imagery-item-timestamps-${entry.item.item_id}`}
                            className="flex flex-wrap items-center gap-3 text-xs font-mono tabular-nums text-sp-text-muted"
                          >
                            {startedLabel && (
                              <span>{t("downloads.detail.itemStartedAt", { time: startedLabel })}</span>
                            )}
                            {finishedLabel && (
                              <span>{t("downloads.detail.itemFinishedAt", { time: finishedLabel })}</span>
                            )}
                          </div>
                        )}
                        {entry.failure?.reason_zh && (
                          <div className="text-sp-danger-text">{entry.failure.reason_zh}</div>
                        )}
                      </div>
                    );
                  })}
                  </div>
                </div>
              ) : (
                <div className="text-xs text-sp-text-muted">{t("downloads.detail.noMatchingItems")}</div>
              )
            ) : !isCurrentPageError && task.scene_items && task.scene_items.length > 0 ? (
              <div ref={setImageryFallbackScrollRef} className="max-h-72 overflow-y-auto">
                <div style={{ height: imageryFallbackSceneItemsVirtualList.totalSize, position: "relative", width: "100%" }}>
                  {imageryFallbackSceneItemsVirtualList.virtualItems.map((vItem) => {
                    const item = task.scene_items![vItem.index];
                    if (!item) return null;
                    return (
                      <div
                        key={item.item_id ?? item.scene_id}
                        ref={(el) => imageryFallbackSceneItemsVirtualList.measureElement(vItem.index, el)}
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          width: "100%",
                          transform: `translateY(${vItem.start}px)`,
                        }}
                        className="rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs space-y-1"
                      >
                        <div className="flex items-center justify-between gap-2 min-w-0">
                          <span className="font-mono font-semibold text-sp-text truncate">{item.scene_id}</span>
                          <span className="text-sp-text-muted shrink-0">{localizedItemStatus(item.status)}</span>
                        </div>
                        <div className="flex items-center justify-between gap-2 text-sp-text-muted font-mono tabular-nums">
                          <span>{item.total_bytes ? `${formatBytes(item.done_bytes)} / ${formatBytes(item.total_bytes)}` : formatBytes(item.done_bytes)}</span>
                        </div>
                        {item.failure?.reason_zh && <div className="text-sp-danger-text">{item.failure.reason_zh}</div>}
                      </div>
                    );
                  })}
                </div>
              </div>
            ) : !isCurrentPageError && task.scene_ids && task.scene_ids.length > 0 ? (
              <div className="max-h-48 overflow-y-auto space-y-1 rounded-sp-sm bg-sp-canvas p-2 font-mono text-xs text-sp-text-secondary">
                {task.scene_ids.map((id, idx) => {
                  const readableId = formatReadableSceneId(id) || id;
                  return (
                  <div key={idx} className="truncate" title={readableId}>
                    {readableId}
                  </div>
                  );
                })}
              </div>
            ) : (
              <div className="text-xs text-sp-text-muted">{t("downloads.detail.imageryEmpty")}</div>
            )}
          </section>

          {(supportsSourceBatch || pendingNisarRecovery) && (
            <details
              data-testid="source-batch-details"
              open={pendingNisarRecovery || undefined}
              className="rounded-card bg-sp-surface p-4 shadow-card border border-sp-line"
            >
              <summary className="cursor-pointer select-none text-xs font-semibold text-sp-text">
                {t("downloads.detail.sourceBatchSectionTitle")}
              </summary>
              <div className="mt-3 pt-3 border-t border-sp-divider">
                <TaskSourceBatchPanel
                  taskId={task.task_id}
                  taskTitle={task.name}
                  taskStatus={task.status}
                  taskCategory={task.category}
                  datasetLabel={task.dataset}
                  sourceProviderId={task.source_provider_id}
                  taskType={task.task_type}
                  outputDir={outputDir}
                  defaultOutputRoot={defaultOutputRoot}
                  newTaskPolicyReady={Boolean(newTaskPolicy)}
                  newTaskConcurrency={newTaskPolicy?.concurrency}
                  newTaskDownloadLayout={newTaskPolicy?.layout}
                  onHistoricalMutationApplied={onHistoricalMutationApplied}
                  compact={true}
                />
              </div>
            </details>
          )}
        </>
      )}

      {/* 底部默认折叠的执行事件日志 */}
      <details
        data-testid="task-events-details"
        className="rounded-card bg-sp-surface p-4 shadow-card border border-sp-line"
      >
        <summary className="cursor-pointer select-none text-xs font-semibold text-sp-text">
          {t("downloads.detail.eventLogTitle", { count: events.length })}
        </summary>
        <div className="mt-3 pt-3 border-t border-sp-divider">
          {events.length === 0 ? (
            <div className="text-xs text-sp-text-muted">{t("downloads.detail.eventLogEmpty")}</div>
          ) : (
            <div className="max-h-60 overflow-y-auto space-y-2">
              {events.map((ev) => (
                <div
                  key={ev.sequence}
                  className="rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2 text-xs space-y-1"
                >
                  <div className="flex items-center justify-between gap-2 text-sp-text-muted">
                    <span className="font-mono">#{ev.sequence} · {localizedEventKind(ev.event_kind)}</span>
                    <span className="font-mono tabular-nums">{formatTaskTimestamp(ev.occurred_at) ?? ev.occurred_at}</span>
                  </div>
                  <div className="text-sp-text">
                    {ev.item_label ? <span className="font-mono font-semibold mr-2">{ev.item_label}:</span> : null}
                    {ev.message_zh}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      </details>
    </div>
  );
}
